//! 按用户明确授权的单个世界执行 WebDAV 同步。磁盘索引不含地址路径、认证信息和可用于覆盖远端的条件。
mod subscriptions;
use super::*;
use futures_util::{StreamExt, stream};
use reqwest::header::{ETAG, HeaderMap, IF_MATCH};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicUsize, Ordering};

static REVISION: AtomicUsize = AtomicUsize::new(0);
static EDIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
const FILE: &str = "world-sync.json";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rule {
    instance: String,
    world: String,
    generation: String,
    host: String,
    ticket: String,
    // 进程启动即置位，只有本轮直属游戏确认自然退出才解除。断电和崩溃不能由下一次打开菜单洗掉。
    paused: bool,
}

/// 只在启用、检查和提交时短暂读取。用户改动本机 JSON 也无法改变凭据发送目标或伪造远端版本。
#[derive(Serialize, Deserialize)]
struct Access {
    scope: String,
    url: String,
    user: String,
    password: String,
    tag: Option<String>,
    content: Option<[u8; 32]>,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Rules(Vec<Rule>);

/// 只携带本轮的授权编号和确实检查过的版本，不保留登录资料、远端路径或世界内容。
#[derive(Default)]
pub(crate) struct Checked {
    active: Vec<String>,
    verified: Vec<(Rule, Option<String>)>,
}

impl Checked {
    pub(crate) fn is_empty(&self) -> bool {
        self.verified.is_empty()
    }

    /// 即使启动时恰好断网也保护旧远端。只处理本轮开始前处于启用状态的授权，不替旧崩溃解除暂停。
    pub(crate) fn mark(&mut self, root: &Path, running: bool, mut warn: impl FnMut(String)) {
        if self.active.is_empty() {
            return;
        }
        if let Err(error) = self.set_pending(root, running) {
            self.verified.clear();
            self.active.clear();
            eprintln!("更新世界同步保护记录失败：{error:#}");
            warn(
                t(
                    "未能确认存档保护状态，已跳过本局同步。",
                    "Cannot verify world protection. Sync skipped.",
                )
                .into(),
            );
        }
    }

    fn set_pending(&self, root: &Path, running: bool) -> Result<()> {
        let _edit = EDIT.lock().expect("同步设置锁异常");
        let mut rules = Rules::load(root)?;
        let mut changed = 0;
        for rule in &mut rules.0 {
            if self.active.contains(&rule.ticket) {
                ensure!(rule.paused != running, "同步保护状态已变化。");
                rule.paused = running;
                changed += 1;
            }
        }
        ensure!(changed == self.active.len(), "同步授权已变化。");
        rules.save(root)
    }
}

impl Rules {
    fn load(root: &Path) -> Result<Self> {
        let path = game::checked_path(root, FILE, false)?;
        if !saves::exists(&path, false)? {
            return Ok(Self::default());
        }
        let rules: Self = serde_json::from_slice(&io::read_limited(&path, 512 * 1024)?)?;
        ensure!(rules.0.len() <= 256, "自动同步登记过多。");
        let mut worlds = std::collections::BTreeSet::new();
        let mut tickets = std::collections::BTreeSet::new();
        for rule in &rules.0 {
            ensure!(
                valid_id(&rule.ticket)
                    && valid_id(&rule.instance)
                    && worlds.insert((&rule.instance, &rule.world))
                    && tickets.insert(&rule.ticket)
                    && rule.generation.len() == 64
                    && rule.generation.bytes().all(|byte| byte.is_ascii_hexdigit())
                    && !rule.world.contains('/')
                    && packs::safe_relative(&rule.world)
                    && rule.host.len() <= 256
                    && !rule.host.contains(char::is_control),
                "自动同步登记无效，请检查 world-sync.json。"
            );
        }
        Ok(rules)
    }

    fn save(&self, root: &Path) -> Result<()> {
        let bytes = serde_json::to_vec(self)?;
        ensure!(
            bytes.len() <= 512 * 1024 && self.0.len() <= 256,
            "自动同步登记过多。"
        );
        io::write_atomic(&game::checked_path(root, FILE, false)?, &bytes)?;
        REVISION.fetch_add(1, Ordering::Release);
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|value| {
        value.get_version_num() == 4
            && value.get_variant() == uuid::Variant::RFC4122
            && value.to_string() == id
    })
}

impl Rule {
    fn keyring(&self) -> Result<keyring::Entry> {
        // 稳定索引便于迁移后撤销原凭据。根目录授权在读取时独立验证，移走目录不等于获准继续上传。
        let key = hex::encode(Sha256::digest(serde_json::to_vec(&(
            &self.ticket,
            &self.instance,
            &self.generation,
            &self.world,
            &self.host,
        ))?));
        keyring::Entry::new("KoLauncher-WorldSync", &key)
            .map_err(|_| anyhow::anyhow!("无法打开系统密钥环。"))
    }

    fn access(&self, root: &Path) -> Result<Access> {
        let bytes = self
            .keyring()?
            .get_secret()
            .map_err(|_| anyhow::anyhow!("无法读取自动同步凭据。"))?;
        let access: Access = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("自动同步凭据无法解析。"))?;
        ensure!(
            access.scope == scope(root)?,
            "数据目录已移动，请停用后重新授权。"
        );
        let url = checked_url(&access.url, &access.user, &access.password)?;
        ensure!(
            url.host_str() == Some(&self.host)
                && access.tag.as_ref().is_none_or(|tag| valid_tag(tag))
                && access.content.is_some() == access.tag.is_some(),
            "存档同步授权不完整。"
        );
        Ok(access)
    }

    fn store(&self, root: &Path, access: &Access) -> Result<()> {
        ensure!(access.scope == scope(root)?, "同步数据目录已变化。");
        self.keyring()?
            .set_secret(&serde_json::to_vec(access)?)
            .map_err(|_| anyhow::anyhow!("请解锁系统密钥环后再启用自动同步。"))
    }

    fn revoke(&self) -> Result<()> {
        match self.keyring()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(anyhow::anyhow!(
                "无法移除同步凭据，请解锁系统密钥环后重试。"
            )),
        }
    }

    /// 本地文件可能被迁移、同步工具或另一台启动器替换。缺失、同名新档都不沿用旧权限。
    fn check(&self, item: &Instance) -> Result<(PathBuf, File, File)> {
        ensure!(self.instance == item.uuid, "同步实例已变化。");
        let game = item.game_dir();
        let path = game::checked_path(&game, &format!("saves/{}", self.world), true)?;
        let saves_handle = identify_directory(&game.join("saves"))?.0;
        let directory = identify_directory(&path)?.0;
        ensure!(
            saves::sync_identity(&game, &path, &directory)? == self.generation,
            "世界已被替换，请重新授权同步。"
        );
        Ok((path, saves_handle, directory))
    }
}

fn scope(root: &Path) -> Result<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(
        &root.canonicalize()?,
    )?)))
}

pub(super) fn checked_url(raw: &str, user: &str, password: &str) -> Result<Url> {
    let url =
        Url::parse(raw.trim()).map_err(|_| anyhow::anyhow!("请填写有效的 HTTPS WebDAV 地址。"))?;
    ensure!(
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.query().is_none()
            && url.path().ends_with(".zip"),
        "请填写无账号或查询参数的 HTTPS .zip 地址。"
    );
    ensure!(
        !user.contains(':')
            && !user.contains(char::is_control)
            && (!user.is_empty() || password.is_empty()),
        "请检查 WebDAV 用户名。"
    );
    Ok(url)
}

fn valid_tag(tag: &str) -> bool {
    // 只允许单个带双引号的强实体标签。不能拼进第二个条件、星号或弱验证器。
    (2..=512).contains(&tag.len())
        && tag.starts_with('"')
        && tag.ends_with('"')
        && tag.as_bytes()[1..tag.len() - 1]
            .iter()
            .all(|&byte| matches!(byte, 0x21 | 0x23..=0x7e))
}

pub(super) fn strong_tag(headers: &HeaderMap) -> Option<String> {
    let mut tags = headers.get_all(ETAG).iter();
    let tag = tags.next()?.to_str().ok()?;
    (tags.next().is_none() && valid_tag(tag)).then(|| tag.to_owned())
}

/// 按已排序的相对路径、长度和内容摘要比对，避免时间戳变化和压缩器差异造成重复上传。
fn digest(files: &Index) -> [u8; 32] {
    let mut hash = Sha256::new();
    for (name, (size, value)) in files {
        hash.update((name.len() as u64).to_be_bytes());
        hash.update(name.as_bytes());
        hash.update(size.to_be_bytes());
        hash.update(value);
    }
    hash.finalize().into()
}

pub(super) fn enable(root: &Path, plan: Plan, job: &Job) -> Result<State> {
    let Endpoint::Dav {
        url,
        user,
        password,
    } = plan.source
    else {
        anyhow::bail!("请选择 WebDAV。")
    };
    ensure!(
        !plan.local.is_empty()
            && (plan.remote.is_empty() || (plan.local == plan.remote && plan.tag.is_some())),
        "请先对齐两端世界。"
    );
    let item = &plan.item;
    let _scope = saves::guard(item)?;
    let game = item.game_dir();
    let path = game::checked_path(&game, &format!("saves/{}", plan.name), true)?;
    let _saves = identify_directory(&game.join("saves"))?;
    let (directory, identity) = identify_directory(&path)?;
    ensure!(
        Some(identity) == plan.directory,
        "预览后的世界已被替换，请重新对比。"
    );
    let session = saves::ServerSession::open(&path)?;
    ensure!(
        item.read_target(root)? == *item && local(item, &plan.name, job)? == plan.local,
        "预览后本地世界已变化。"
    );
    let mut rule = Rule {
        instance: item.uuid.clone(),
        generation: saves::sync_identity(&game, &path, &directory)?,
        world: plan.name,
        host: url.host_str().context("需要 WebDAV 主机名。")?.to_owned(),
        ticket: uuid::Uuid::new_v4().to_string(),
        paused: false,
    };
    let access = Access {
        scope: scope(root)?,
        url: url.to_string(),
        user,
        password,
        tag: plan.tag,
        content: (!plan.remote.is_empty()).then(|| digest(&plan.remote)),
    };
    let _edit = EDIT.lock().expect("同步设置锁异常");
    let mut rules = Rules::load(root)?;
    if let Some(previous) = plan.subscription {
        // 只接受用户从已登记目标发起的重新对比。普通输入框即使填了同名世界也不能替换原授权。
        rule.ticket = previous.ticket.clone();
        rule.paused = previous.paused;
        ensure!(
            rule == previous
                && rules.0.contains(&previous)
                && previous.access(root)?.url == access.url,
            "同步身份已变化，请重新预览。"
        );
        session.check(&path)?;
        job.commit()?;
        previous.store(root, &access)?;
        if previous.paused {
            let current = rules
                .0
                .iter_mut()
                .find(|entry| **entry == previous)
                .context("原授权已失效。")?;
            current.paused = false;
            rules.save(root)?;
        }
        return Ok(State::Complete(
            t("已重新核对自动同步版本", "Sync baseline verified").into(),
        ));
    }
    ensure!(
        !rules
            .0
            .iter()
            .any(|other| other.instance == rule.instance && other.world == rule.world),
        "此世界已有同步目标，请先停用原目标。"
    );
    session.check(&path)?;
    job.commit()?;
    rule.store(root, &access)?;
    rules.0.push(rule.clone());
    if let Err(error) = rules.save(root) {
        rule.revoke()?;
        return Err(error);
    }
    Ok(State::Complete(
        t("已启用正常退出后自动同步", "Sync on normal exit enabled").into(),
    ))
}

/// 只在明确的初次空目标或已知强版本上运行。404 不能被解释为准许重建用户删除的远端文件。
fn unchanged(expected: Option<&str>, status: StatusCode, headers: &HeaderMap) -> bool {
    match expected {
        None => status == StatusCode::NOT_FOUND,
        Some(tag) => status == StatusCode::OK && strong_tag(headers).as_deref() == Some(tag),
    }
}

/// 对同一个实例的登记共享一次短超时，不把多个离线世界的等待相加。失败只阻止本局上传。
pub(crate) fn before(
    root: &Path,
    item: &Instance,
    direct: bool,
    job: &Job,
    mut warn: impl FnMut(String),
) -> Checked {
    let mut checked = Checked::default();
    let Ok(rules) = Rules::load(root) else {
        warn(
            t(
                "无法核对自动同步登记，已跳过本次同步。",
                "Could not read sync registrations. Sync skipped.",
            )
            .into(),
        );
        return checked;
    };
    let mut rules: Vec<_> = rules
        .0
        .into_iter()
        .filter(|rule| rule.instance == item.uuid)
        .collect();
    if rules.iter().any(|rule| rule.paused) {
        warn(
            t(
                "上次未确认游戏正常退出，相关世界的自动同步已暂停。请在存档同步中重新核对。",
                "Clean exit not confirmed. Review paused worlds in World sync before resuming.",
            )
            .into(),
        );
        rules.retain(|rule| !rule.paused);
    }
    if rules.is_empty() || job.cancelled() {
        return checked;
    }
    checked.active = rules.iter().map(|rule| rule.ticket.clone()).collect();
    if !direct {
        warn(
            t(
                "无法从包装器核实游戏退出状态，存档同步将暂停。",
                "A wrapper cannot confirm a clean game exit. World sync will pause.",
            )
            .into(),
        );
        return checked;
    }
    job.progress(t("检查存档同步状态", "Checking world sync"), 0, rules.len());
    let mut outstanding: std::collections::BTreeSet<_> =
        rules.iter().map(|rule| rule.world.clone()).collect();
    let timeout = crate::library::network::bounded(Duration::from_secs(5));
    let result = io::run(job, async {
        // 保持实例目录句柄，逐个核对授权；临时凭据在单次请求结束时立即释放。
        let _scope = saves::guard(item)?;
        ensure!(item.read_target(root)? == *item, "同步实例已变化。");
        let client = io::async_client()?;
        let requests = stream::iter(rules)
            .map(|rule| {
                let client = &client;
                async move {
                    let result: Result<_> = async {
                        job.check()?;
                        let _world = rule.check(item)?;
                        let access = rule.access(root)?;
                        let request = client
                            .head(&access.url)
                            .header(reqwest::header::ACCEPT_ENCODING, "identity")
                            .header(reqwest::header::CACHE_CONTROL, "no-cache")
                            .timeout(timeout);
                        let request = if access.user.is_empty() {
                            request
                        } else {
                            request.basic_auth(&access.user, Some(&access.password))
                        };
                        let _connection = packs::game_slot(job).await?;
                        let response = request
                            .send()
                            .await
                            .map_err(|_| anyhow::anyhow!("WebDAV 连接失败。"))?;
                        Ok((
                            unchanged(access.tag.as_deref(), response.status(), response.headers()),
                            access.tag,
                        ))
                    }
                    .await;
                    (rule, result)
                }
            })
            .buffer_unordered(4);
        futures_util::pin_mut!(requests);
        let deadline = tokio::time::Instant::now() + timeout;
        while let Ok(Some((rule, status))) =
            tokio::time::timeout_at(deadline, requests.next()).await
        {
            if let Ok((true, tag)) = status {
                outstanding.remove(&rule.world);
                checked.verified.push((rule, tag));
            }
        }
        Ok(())
    });
    if !job.cancelled() && (result.is_err() || !outstanding.is_empty()) {
        let names = outstanding
            .into_iter()
            .take(3)
            .collect::<Vec<_>>()
            .join(" / ");
        warn(format!(
            "{} · {names}",
            t(
                "世界或远端版本变化，或无法核验。本次不上传这些世界，可在工具 → 存档同步对比。",
                "World or remote version changed or unavailable. Upload skipped. Review in Tools → World sync."
            )
        ));
    }
    checked
}

/// 将检查时的版本原封不动地交给服务器裁决。包括上传途中另一台设备抢先更新的情况。
fn condition(tag: Option<&str>) -> Result<(reqwest::header::HeaderName, &str)> {
    if let Some(tag) = tag {
        ensure!(valid_tag(tag), "远端版本无效。");
        Ok((IF_MATCH, tag))
    } else {
        Ok((IF_NONE_MATCH, "*"))
    }
}

fn upload(root: &Path, item: &Instance, rule: &Rule, tag: Option<&str>, job: &Job) -> Result<()> {
    // 仅允许沿用启动前核对的那一次授权；游戏中停用、重绑、目录换代都会使本局检查失效。
    let _scope = saves::guard(item)?;
    ensure!(
        item.read_target(root)? == *item && Rules::load(root)?.0.contains(rule),
        "同步登记已变化。"
    );
    let (path, _saves, _world) = rule.check(item)?;
    let session = saves::ServerSession::open(&path)?;
    let mut access = rule.access(root)?;
    ensure!(access.tag.as_deref() == tag, "同步版本已变化。");
    job.progress(t("核对存档变化", "Checking world changes"), 0, 0);
    let files = local(item, &rule.world, job)?;
    ensure!(!files.is_empty(), "本机世界不存在。");
    let content = digest(&files);
    if access.content == Some(content) {
        return Ok(());
    }
    // 只为真正变化的世界分配压缩空间。压缩同时重新计算摘要，拒绝传送两次读取间变化的文件。
    io::space::require(&item.path, files.values().map(|row| row.0).sum())?;
    let mut file = NamedTempFile::new_in(&item.path)?;
    let mut zip = ZipWriter::new(file.as_file_mut());
    job.progress(t("准备同步副本", "Preparing sync copy"), 0, 0);
    ensure!(
        index(&path, Some(&mut zip), job)? == files,
        "世界内容已变化。"
    );
    zip.finish()?;
    file.as_file().sync_all()?;
    let endpoint = Endpoint::Dav {
        url: checked_url(&access.url, &access.user, &access.password)?,
        user: access.user.clone(),
        password: access.password.clone(),
    };
    let (header, expected) = condition(tag)?;
    let request = endpoint
        .upload_request("", &file, job)?
        .header(header, expected);
    let _connection = io::run(job, packs::game_slot(job))?;
    {
        // 仅在最后复核和本地状态切换期间加锁；不要让慢速上传阻塞其他世界的授权管理。
        let _edit = EDIT.lock().expect("同步设置锁异常");
        session.check(&path)?;
        rule.check(item)?;
        ensure!(
            item.read_target(root)? == *item
                && Rules::load(root)?.0.contains(rule)
                && rule.access(root)?.tag == access.tag,
            "同步登记已变化。"
        );
        job.commit()?;
    }
    let response = request
        .send()
        .map_err(|_| anyhow::anyhow!("WebDAV 上传未确认。"))?;
    ensure!(
        matches!(
            response.status(),
            StatusCode::OK | StatusCode::CREATED | StatusCode::NO_CONTENT
        ),
        "云端未接受此版本。"
    );
    // 服务器不提供可靠新版本时不猜测成功基线，下次始终要求重新核实。
    let next = strong_tag(response.headers()).context("上传后未收到强 ETag。")?;
    ensure!(Some(&next) != access.tag.as_ref(), "远端版本未更新。");
    let _edit = EDIT.lock().expect("同步设置锁异常");
    ensure!(
        Rules::load(root)?.0.contains(rule) && rule.access(root)?.tag == access.tag,
        "同步授权已更新。"
    );
    access.tag = Some(next);
    access.content = Some(content);
    rule.store(root, &access)
}

/// 只有正常退出、本机保护完成后的调用才会到达这里。某个世界失败不妨碍其余已授权世界。
pub(crate) fn after(root: &Path, item: &Instance, checked: Checked, job: &Job) -> Vec<String> {
    let mut notices = Vec::new();
    let count = checked.verified.len();
    for (index, (rule, tag)) in checked.verified.into_iter().enumerate() {
        if job.cancelled() {
            break;
        }
        let child = job.batch_item(index + 1, count, &rule.world);
        if upload(root, item, &rule, tag.as_deref(), &child).is_err() && !job.cancelled() {
            // 不拼接传输层错误，避免 WebDAV 地址、账号或签名信息进入控制台和诊断包。
            notices.push(format!("{} · {}", rule.world, t(
                "未确认存档同步。本机进度已保留，请在工具 → 存档同步核对两端。",
                "Sync unconfirmed. Local progress was kept. Review both copies in Tools → World sync.")));
        }
    }
    notices
}

#[test]
fn auto_sync_never_overwrites_changed_remote() -> Result<()> {
    // 用纯请求条件模拟两台设备竞争，不访问外网、真实密钥环或玩家目录。
    let mut headers = HeaderMap::new();
    let first = "\"first\"";
    let changed = "\"second\"";
    assert!(unchanged(None, StatusCode::NOT_FOUND, &headers));
    assert!(!unchanged(Some(first), StatusCode::NOT_FOUND, &headers));
    assert!(!unchanged(Some(first), StatusCode::OK, &headers));
    headers.insert(ETAG, first.parse()?);
    assert!(unchanged(Some(first), StatusCode::OK, &headers));
    assert!(!unchanged(None, StatusCode::OK, &headers));
    assert!(!unchanged(Some(changed), StatusCode::OK, &headers));
    headers.append(ETAG, changed.parse()?);
    assert!(!unchanged(Some(first), StatusCode::OK, &headers));
    assert_eq!(condition(None)?, (IF_NONE_MATCH, "*"));
    assert_eq!(condition(Some(first))?, (IF_MATCH, first));
    for invalid in ["", "*", "W/\"old\"", "\"one\", \"two\"", "\"a\"\n\"b\""] {
        assert!(condition(Some(invalid)).is_err());
    }
    assert!(checked_url("https://example.invalid/world.zip", "player", "secret").is_ok());
    assert!(checked_url("https://player@example.invalid/world.zip", "", "").is_err());
    assert!(checked_url("http://example.invalid/world.zip", "", "").is_err());
    Ok(())
}

#[test]
fn auto_sync_requires_confirmed_exit_and_original_ticket() -> Result<()> {
    // 只有本轮启动时正常的登记可以解除保护；模拟崩溃后再开菜单、游戏中撤销并重绑两种情况。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let dir = root.join("instances/local");
    fs::create_dir_all(dir.join(".minecraft"))?;
    library::stage_mmc(&dir, "local", &library::component_index("1.21.1", "", "")?)?;
    let lib = Library::open(root.to_owned())?;
    let item = lib.instance("local").context("测试实例未登记。")?;
    let rule = Rule {
        instance: item.uuid.clone(),
        world: "One".into(),
        generation: "0".repeat(64),
        host: "example.invalid".into(),
        ticket: uuid::Uuid::new_v4().to_string(),
        paused: false,
    };
    Rules(vec![rule.clone()]).save(root)?;
    let checked = Checked {
        active: vec![rule.ticket.clone()],
        verified: vec![],
    };
    checked.set_pending(root, true)?;
    let job = Job::new(&Context::default(), "核对上次退出");
    let mut notices = Vec::new();
    let next = before(root, item, true, &job, |note| notices.push(note));
    assert!(next.active.is_empty() && next.is_empty() && !notices.is_empty());
    assert!(Rules::load(root)?.0[0].paused);
    checked.set_pending(root, false)?;
    assert!(!Rules::load(root)?.0[0].paused);
    let replacement = Rule {
        ticket: uuid::Uuid::new_v4().to_string(),
        paused: true,
        ..rule
    };
    Rules(vec![replacement]).save(root)?;
    assert!(checked.set_pending(root, false).is_err());
    assert!(Rules::load(root)?.0[0].paused);
    Ok(())
}
