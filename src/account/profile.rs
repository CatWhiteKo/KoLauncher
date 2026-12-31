//! Java 版账号中心。所有写请求发给当次认证的角色，纹理下载始终不携带玩家令牌。
use super::{Account, MC, Player, Session, Validity, client_id, field, resume, valid_name};
use crate::{io, job::Job};
use anyhow::{Context, Result, bail, ensure};
use jiff::Timestamp;
use reqwest::blocking::{Client, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

mod texture;

/// 预览和收藏完全在本机进行，只有用户明确提交的操作才应构造相应的写请求。
#[derive(Clone)]
pub enum Action {
    // 自动恢复允许命中本地快照；用户按 F5 的 Refresh 始终向官方读取最新资料。
    Restore(Option<Box<Snapshot>>),
    Refresh,
    Upload { png: Vec<u8>, slim: bool },
    Reset,
    Cape(Option<String>),
    Rename(String),
}

impl Action {
    pub fn writing(&self) -> bool {
        !matches!(self, Self::Restore(_) | Self::Refresh)
    }
}

/// 每份档案都附带已核验许可、UUID 与应用注册的会话，禁止序列化或写入日志。
#[derive(Clone)]
pub struct Profile {
    pub player: Player,
    pub skins: Vec<Skin>,
    pub capes: Vec<Cape>,
    pub change: Option<NameChange>,
    // 改名查询或某张纹理下载失败不撤销已成功的操作，也不丢弃其余资料。
    pub warning: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skin {
    pub id: String,
    pub active: bool,
    pub slim: bool,
    pub png: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cape {
    pub id: String,
    pub alias: String,
    pub active: bool,
    pub png: Option<Vec<u8>>,
}

#[derive(Clone, Copy)]
pub struct NameChange {
    pub allowed: bool,
    // 仅依据服务器返回的上次改名时间估算。是否允许改名始终服从服务器的布尔字段。
    pub next: Option<Timestamp>,
}

/// 只保存展示资料和对应的会话时间，不包含访问令牌、刷新凭据、XUID 或许可判定结果。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    account: Account,
    validity: Validity,
    skins: Vec<Skin>,
    capes: Vec<Cape>,
    change: Option<(bool, Option<i64>)>,
}

impl Snapshot {
    pub fn capture(profile: &Profile) -> Self {
        Self {
            account: profile.player.account.clone(),
            validity: profile.player.validity.expect("正版资料缺少会话有效期"),
            skins: profile.skins.clone(),
            capes: profile.capes.clone(),
            change: profile
                .change
                .map(|change| (change.allowed, change.next.map(|time| time.as_second()))),
        }
    }

    fn matches(&self, player: &Player) -> bool {
        // 资料缓存本身不能延长授权。换过票、账号改名或切换应用后都必须读取新档案。
        self.account == player.account
            && Some(self.validity) == player.validity
            && !player.refresh_in().is_zero()
            && self.skins.len() <= 128
            && self.capes.len() <= 128
    }

    fn restore(self, player: Player) -> Profile {
        // 改名资格仅供显示，提交时仍然从官方重新确认。
        Profile {
            player,
            skins: self.skins,
            capes: self.capes,
            change: self.change.map(|(allowed, next)| NameChange {
                allowed,
                next: next.and_then(|seconds| Timestamp::from_second(seconds).ok()),
            }),
            warning: None,
        }
    }
}

/// 此会话没有授权通知接收者，访问令牌过期时仅尝试系统密钥环中的当前应用凭据。
fn session(job: &Job) -> Result<Session<'_>> {
    job.check()?;
    Ok(Session {
        client: io::client()?,
        job,
        notify: None,
    })
}

/// 只允许调用本模块在固定官方域名下构造的请求。禁止转发服务端错误原文、完整 URL 和令牌。
fn api(
    session: &Session<'_>,
    player: &Player,
    request: RequestBuilder,
    label: &str,
    writing: bool,
) -> Result<Value> {
    let request = request.bearer_auth(&player.access_token);
    // 请求发出后中断连接，不能据此判定服务端没有处理。尤其改名操作不能自动补发。
    let (status, body) = if writing {
        session
            .request(request, label)
            .context("无法确认提交结果，请刷新角色资料后再操作。")?
    } else {
        session.request_timed(request, label, Duration::from_secs(10))?
    };
    match status {
        200 => return Ok(body),
        204 if writing => return Ok(Value::Null),
        401 => bail!("Minecraft 授权已过期，请刷新资料。"),
        404 if label == "读取角色" => bail!("请先在 minecraft.net 创建 Java 版角色。"),
        429 => bail!("{label}过于频繁，请稍后重试。"),
        _ => {}
    }
    // 校验和提交之间仍可能有其他玩家抢先使用该昵称，保留服务能确认的具体原因。
    match body["details"]["status"]
        .as_str()
        .or_else(|| body["detail"]["status"].as_str())
    {
        Some("DUPLICATE") => bail!("该玩家名已被使用。"),
        Some("NOT_ALLOWED") => bail!("Minecraft 不允许使用该玩家名。"),
        _ => {}
    }
    match (status, label) {
        (400, "穿戴披风") => bail!("此角色无法穿戴所选披风，请刷新后重试。"),
        (400 | 413 | 415, "上传皮肤") => {
            bail!("Minecraft 未接受这张皮肤，请检查 PNG 和手臂模型。")
        }
        (400, "修改玩家名" | "检查玩家名") => bail!("玩家名不符合 Minecraft 的要求。"),
        (403, "修改玩家名") => bail!("Minecraft 拒绝改名，请刷新后检查改名资格和昵称。"),
        (403, _) => bail!("Minecraft 未允许此账号或应用执行“{label}”（HTTP 403）。"),
        _ => bail!("{label}失败（HTTP {status}）。"),
    }
}

/// 读取已有角色时，一律从当前游戏令牌对应的档案取名，不以输入框或缓存中的旧昵称为准。
fn read_profile(session: &Session<'_>, player: &Player) -> Result<Value> {
    api(
        session,
        player,
        session.client.get(format!("{MC}/minecraft/profile")),
        "读取角色",
        false,
    )
}

fn verify(player: &mut Player, body: &Value) -> Result<()> {
    // 写操作前后都按 UUID 校验归属，同一玩家改名不会创建第二个本地账号。
    let name = field(body, "name")?;
    ensure!(
        field(body, "id")?.eq_ignore_ascii_case(&player.account.uuid) && valid_name(name),
        "服务器返回的角色与当前账号不符，请重新登录。"
    );
    name.clone_into(&mut player.account.name);
    Ok(())
}

fn name_change(session: &Session<'_>, player: &Player) -> Result<NameChange> {
    let data = api(
        session,
        player,
        session
            .client
            .get(format!("{MC}/minecraft/profile/namechange")),
        "查询改名资格",
        false,
    )?;
    let allowed = data["nameChangeAllowed"]
        .as_bool()
        .context("服务器未返回改名资格。")?;
    // Java 版按上次改名起算 30 天。未改过名、服务器不给时间或存在其他限制时不虚构日期。
    let next = data["changedAt"]
        .as_str()
        .and_then(|s| s.parse::<Timestamp>().ok())
        .and_then(|t| t.checked_add(Duration::from_secs(30 * 86_400)).ok())
        .filter(|&t| !allowed && t > Timestamp::now());
    Ok(NameChange { allowed, next })
}

fn validate_new_name(player: &Player, name: &str) -> Result<()> {
    // 输入会成为 URL 单独的一段，先拒绝所有保留字符、空白与非英文字符。
    ensure!(
        valid_name(name),
        "玩家名需为 3–16 位英文字母、数字或下划线。"
    );
    ensure!(
        name != player.account.name,
        "请输入与当前玩家名不同的新名称。"
    );
    Ok(())
}

/// 检查可用性只读不提交。结果仅对调用者持有的原始输入有效，最终仍由改名接口判定。
pub fn check_name(player: &Player, name: &str, job: &Job) -> Result<()> {
    validate_new_name(player, name)?;
    ensure!(
        player.account.client_id == client_id()
            && player.account.valid()
            && !player.access_token.is_empty()
            && player.access_token != "0",
        "请先登录并刷新正版账号。"
    );
    let session = session(job)?;
    let data = api(
        &session,
        player,
        session
            .client
            .get(format!("{MC}/minecraft/profile/name/{name}/available")),
        "检查玩家名",
        false,
    )?;
    match data["status"].as_str() {
        Some("AVAILABLE") => Ok(()),
        Some("DUPLICATE") => bail!("该玩家名已被使用。"),
        Some("NOT_ALLOWED") => bail!("Minecraft 不允许使用该玩家名。"),
        _ => bail!("服务器未确认玩家名是否可用。"),
    }
}

/// 文件上传只传固定文件名、模型和重新编码的像素，不传本地路径或原图中的附加信息。
fn upload(client: &Client, png: &[u8], slim: bool) -> Result<RequestBuilder> {
    let image = texture::clean_png(png, false)?;
    let variant = if slim { "slim" } else { "classic" };
    // 两个表单字段都由程序固定，随机分隔串与二进制图像无关，按 multipart 协议使用 CRLF。
    let boundary = Uuid::new_v4().simple().to_string();
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"variant\"\r\n\r\n{variant}\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"skin.png\"\r\n\
         Content-Type: image/png\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(&image);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Ok(client
        .post(format!("{MC}/minecraft/profile/skins"))
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body))
}

fn apply(
    session: &Session<'_>,
    player: &Player,
    profile: &Value,
    action: &Action,
) -> Result<Value> {
    // 只按刚刚读回的服务端披风清单和改名资格决定是否可以提交，避免旧快照串号。
    let client = &session.client;
    let capes = format!("{MC}/minecraft/profile/capes/active");
    let (label, request) = match action {
        Action::Upload { png, slim } => ("上传皮肤", upload(client, png, *slim)?),
        Action::Reset => (
            "恢复默认皮肤",
            client.delete(format!("{MC}/minecraft/profile/skins/active")),
        ),
        Action::Cape(None) => ("隐藏披风", client.delete(capes)),
        Action::Cape(Some(id)) => {
            ensure!(
                Uuid::parse_str(id).is_ok()
                    && profile["capes"].as_array().is_some_and(|rows| rows
                        .iter()
                        .any(|cape| cape["id"].as_str() == Some(id.as_str()))),
                "此角色未拥有所选披风。"
            );
            ("穿戴披风", client.put(capes).json(&json!({"capeId": id})))
        }
        Action::Rename(name) => {
            validate_new_name(player, name)?;
            ensure!(
                name_change(session, player)?.allowed,
                "此角色目前不能改名，请刷新改名资格。"
            );
            (
                "修改玩家名",
                client.put(format!("{MC}/minecraft/profile/name/{name}")),
            )
        }
        Action::Restore(_) | Action::Refresh => unreachable!("刷新资料不调用写入接口"),
    };
    // 从发包起就可能修改线上状态。只提交一次，不在网络故障时重放写操作。
    session.job.progress(label, 0, 0);
    session.job.commit()?;
    let result = api(session, player, request, label, true)?;
    // 写接口通常直接返回档案。无内容响应只补读一次，绝不以客户端的预览伪造服务器状态。
    if result.is_null() {
        read_profile(session, player).context("已提交更改，但无法读取最新角色资料，请刷新。")
    } else {
        Ok(result)
    }
}

/// 在后台任务中同步资料或提交一次更改。读取和写入都要求核验过游戏许可的当前应用会话。
pub fn run(
    account: Account,
    mut cached: Option<Player>,
    action: Action,
    job: &Job,
) -> Result<Profile> {
    if !account.valid() || account.client_id != client_id() {
        return Err(super::AuthorizationRequired.into());
    }
    // 先在后台恢复本地会话和对应的资料。命中时不构造 HTTP 客户端，也不查询许可或下载图片。
    let action = match action {
        Action::Restore(Some(snapshot)) => {
            job.check()?;
            cached = super::reusable(&account, cached, |player| !player.refresh_in().is_zero())?;
            if let Some(player) = cached.as_ref()
                && snapshot.matches(player)
            {
                job.check()?;
                return Ok(snapshot.restore(player.clone()));
            }
            Action::Refresh
        }
        other => other,
    };
    job.progress("验证游戏许可", 0, 0);
    let session = session(job)?;
    let auth = resume(&account, cached, job, Some(&session))?;
    complete(session, auth, action)
}

/// 登录流程已完成许可与角色检查，直接补齐改名资格和外观，不再执行一次自动登录。
pub fn from_login(auth: super::Authorized, job: &Job) -> Result<Profile> {
    complete(session(job)?, auth, Action::Refresh)
}

fn complete(session: Session<'_>, auth: super::Authorized, action: Action) -> Result<Profile> {
    let job = session.job;
    let mut player = auth.player;
    // 静默续期已读过最新档案；复用内存会话时另行查询一次，保证写请求前校验令牌归属。
    job.progress("读取角色", 0, 0);
    let mut body = match auth.profile {
        Some(v) => v,
        None => read_profile(&session, &player)?,
    };
    verify(&mut player, &body)?;
    if action.writing() {
        body = apply(&session, &player, &body, &action)?;
        verify(&mut player, &body).context("提交后无法核对最新角色资料，请刷新。")?;
        if let Action::Rename(name) = &action {
            ensure!(
                &player.account.name == name,
                "服务器尚未返回新玩家名，请刷新后核对。"
            );
        }
    }
    // 改名资格与纹理读取相互独立，同时查询避免逐项等待超时。只有资料查询任务接收令牌。
    job.progress("读取皮肤和披风", 0, 0);
    let client = &session.client;
    let mut warnings = auth
        .warning
        .into_iter()
        .map(|message| crate::locale::tr(message).to_owned())
        .collect::<Vec<_>>();
    let (change, textures) = rayon::join(
        || {
            let quiet = Session {
                client: client.clone(),
                job,
                notify: None,
            };
            name_change(&quiet, &player)
        },
        || texture::load(client, &body, job, &mut warnings),
    );
    job.check()?;
    let (skins, capes) = textures?;
    // 独立信息读取失败时保留已核实的正版会话，并明确指出缺失项。回显只用服务端结果。
    let change = match change {
        Ok(change) => Some(change),
        Err(error) => {
            warnings.push(error.to_string());
            None
        }
    };
    match &action {
        Action::Cape(id) if capes.iter().find(|c| c.active).map(|c| &c.id) != id.as_ref() => {
            warnings.push("服务器尚未返回所选披风状态，请稍后刷新。".into());
        }
        Action::Upload { slim, .. } if !skins.iter().any(|s| s.active && s.slim == *slim) => {
            warnings.push("服务器尚未返回所选皮肤模型，请稍后刷新。".into());
        }
        _ => {}
    }
    Ok(Profile {
        player,
        skins,
        capes,
        change,
        warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
    })
}
