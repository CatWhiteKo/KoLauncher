//! 实例完整快照。快照内使用独立实例目录，外部 JSON 只作摘要比对，不指示写入路径。
use super::*;
use std::io::{Read, Write};
use tempfile::Builder;
use uuid::Uuid;
use walkdir::WalkDir;
mod doctor;
mod environment;
pub(crate) use environment::restore_environment;
mod protection;
pub(crate) use protection::protect_worlds;
mod recovery;
mod replacement;
use replacement::Original;
pub(crate) mod space;
pub(crate) mod upgrade;
pub(crate) use doctor::{StableRun, StableTest, duplicate_stable, duplicate_test};
pub(super) use recovery::recover;

// 仅自动退出快照可匹配本次正常退出记录。手动快照可能已包含退出后添加的文件。
pub(crate) const GOOD_RUN: &str = "last-good-run.json";

// 目录以空字符串记入清单，普通文件保存 SHA-256，确保空目录也能恢复。
type Tree = BTreeMap<String, String>;
const MAX_INDEX: u64 = 64 * 1024 * 1024;

/// 后台进度直接显示在任务栏和安装明细，不把译文写入快照原因或文件索引。
fn phase(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

// 写清单时借用已有摘要树，读取时拥有自己的树。这样目录移动后可直接用原摘要核实可疑文件。
#[derive(Serialize, Deserialize)]
struct Manifest<Inventory = Tree> {
    id: String,
    // 缺少身份的备份只能恢复为独立副本，绝不能靠旧目录名决定替换哪个实例。
    uuid: Option<String>,
    version: String,
    reason: String,
    created: String,
    tree: Inventory,
}
#[derive(Clone)]
pub(crate) struct Entry {
    pub path: PathBuf,
    pub label: String,
    pub id: String,
    pub uuid: Option<String>,
    pub good_run: Option<String>,
    // 操作只认清单身份与本机目录编号，展示用的译文、版本和目录名均不参与排序。
    pub reason: String,
    pub version: String,
    pub created: jiff::Timestamp,
    pub usage: space::Usage,
    // 即便用户把外部备份放进快照根目录，也不让它占用自动保留名额。
    external: bool,
    directory_id: Option<DirectoryId>,
    fingerprint: Vec<u8>,
}

fn read_entry(path: &Path) -> Result<(Entry, Manifest)> {
    packs::check_local(path)?;
    // 如果系统在移动目录前就拒绝了操作，空记录不得作为可恢复的快照展示。
    ensure!(directory(&path.join("instance")), "快照缺少实例目录。");
    let file = game::checked_path(path, "snapshot.json", false)?;
    let bytes = io::read_limited(&file, MAX_INDEX)?;
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    if let Some(uuid) = &manifest.uuid {
        // 轻量列表只检查身份和清单的一致性，实际恢复前还会重新核对全部内容。
        ensure!(
            identity::valid(uuid)
                && manifest.tree.get(identity::FILE)
                    == Some(&hex::encode(Sha256::digest(uuid.as_bytes()))),
            "快照身份与清单不符。"
        );
    }
    let reason = match manifest.reason.as_str() {
        "恢复前" => crate::locale::tr("恢复前"),
        "环境回退前" if crate::locale::english() => "Before environment rollback",
        "环境回退前" => "环境回退前",
        "手动快照" => crate::locale::tr("手动快照"),
        "整合包更新前" => crate::locale::tr("整合包更新前"),
        "备份" => crate::locale::tr("备份"),
        "切换版本前" => crate::locale::tr("切换版本前"),
        "批量更新模组前" => crate::locale::tr("批量更新模组前"),
        "游戏退出后" => crate::locale::tr("游戏退出后"),
        "降级保护" => crate::locale::tr("降级保护"),
        _ => anyhow::bail!("快照类型无效。"),
    };
    let created = manifest.created.parse::<jiff::Timestamp>()?;
    let label = format!("{created:.0}   ·   {}   ·   {}", manifest.version, reason);
    Ok((
        Entry {
            path: path.to_owned(),
            label,
            reason: reason.to_owned(),
            version: manifest.version.clone(),
            created,
            usage: space::Usage::default(),
            external: manifest.reason == "备份",
            directory_id: identify_directory(path).ok().map(|(_, id)| id),
            // 恢复为新实例时只把原目录名作为标题建议，禁止把内部命名空间写进实例名称。
            id: manifest
                .id
                .rsplit('/')
                .next()
                .unwrap_or(&manifest.id)
                .to_owned(),
            uuid: manifest.uuid.clone(),
            good_run: (manifest.reason == "游戏退出后")
                .then(|| manifest.tree.get(GOOD_RUN).cloned())
                .flatten(),
            fingerprint: Sha256::digest(bytes).to_vec(),
        },
        manifest,
    ))
}
pub(crate) fn entry(path: &Path) -> Result<Entry> {
    Ok(read_entry(path)?.0)
}

pub(crate) fn list(root: &Path, id: &str, job: &Job) -> Result<Vec<Entry>> {
    // 从当前目录反查身份。曾有其他实例使用过相同目录名时仍不会串入其快照。
    let path = folders::resolve(root, id)?;
    let _guard = identify_directory(&path)?;
    let uuid = identity::read(&path)?.context("缺少实例身份，请刷新后再试。")?;
    inventory(root, Some(&uuid), job)
}

/// 备份中心独立遍历历史目录，原实例已移走或改名时也能找到记录。
pub(crate) fn list_all(root: &Path, job: &Job) -> Result<Vec<Entry>> {
    inventory(root, None, job)
}

/// 同卷快照区的枚举、写入、固定和回收共用这项复核，不能把旧同名实例当作受管目录。
fn volume_snapshots(root: &Path, parent: &Path) -> Result<PathBuf> {
    folders::check_root(root, parent)?;
    let home = game::checked_path(parent, folders::SNAPSHOT_STORE, true)?;
    folders::check_store(&home)?;
    Ok(home)
}

// 先按身份筛选，再统计实际文件长度，查看单实例时不遍历其他实例的存档。
fn inventory(root: &Path, uuid: Option<&str>, job: &Job) -> Result<Vec<Entry>> {
    let mut result = Vec::new();
    let mut homes = vec![game::checked_path(root, "snapshots", true)?];
    // 异盘实例替换前的快照保留在同一卷，避免原子移动跨卷失效。
    for parent in folders::roots(root) {
        if directory(&parent) {
            match volume_snapshots(root, &parent) {
                Ok(home) => homes.push(home),
                Err(error) => eprintln!("已跳过 {} 的同卷快照区，{error:#}", parent.display()),
            }
        }
    }
    for home in homes {
        if !home.try_exists()? {
            continue;
        }
        for row in fs::read_dir(home)? {
            job.check()?;
            let path = row?.path();
            if path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("ko-"))
            {
                match entry(&path) {
                    Ok(info) if uuid.is_none() || info.uuid.as_deref() == uuid => result.push(info),
                    Ok(_) => (),
                    Err(error) => eprintln!("无法读取快照 {}，{error:#}", path.display()),
                }
            }
        }
    }
    result.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| b.path.cmp(&a.path)));
    space::measure(&mut result, job)?;
    Ok(result)
}

// 在同一个已验证句柄上计算摘要和复制，拒绝链接与设备文件，绝不截断目标。
fn stream(source: &Path, destination: Option<&Path>, job: &Job) -> Result<String> {
    stream_checked(source, destination, None, job)
}

// 创建测试副本时顺带校验启动扫描保存的 JAR 摘要，防止扫描后同名文件被替换。
fn stream_checked(
    source: &Path,
    destination: Option<&Path>,
    expected_jar: Option<&str>,
    job: &Job,
) -> Result<String> {
    stream_file(&mut packs::open_local(source)?, destination, expected_jar, job)
}

/// 读取与身份检查共用同一个文件句柄，按路径重新打开可能已经不是刚刚检查的文件。
fn stream_file(
    input: &mut File,
    destination: Option<&Path>,
    expected_jar: Option<&str>,
    job: &Job,
) -> Result<String> {
    // 校验启动前扫描的版本时并行计算 JAR 摘要，未要求校验的普通快照不增加哈希开销。
    let mut jar = expected_jar.map(|_| sha1::Sha1::new());
    let digest = stream_blocks(input, destination, job, |block| {
        if let Some(jar) = &mut jar {
            jar.update(block);
        }
    })?;
    if let (Some(expected), Some(actual)) = (expected_jar, jar) {
        ensure!(
            hex::encode(actual.finalize()) == expected,
            "测试模组已发生变化，请重新检查。"
        );
    }
    Ok(digest)
}

/// 安装时基线与文件摘要共用一个已验证的只读句柄，不为模组分层再次扫描整包。
fn stream_blocks(
    input: &mut File,
    destination: Option<&Path>,
    job: &Job,
    mut observe: impl FnMut(&[u8]),
) -> Result<String> {
    let meta = input.metadata()?;
    let mut output = destination.map(File::create_new).transpose()?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 128 * 1024];
    let mut size = 0;
    loop {
        job.check()?;
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        // 持续追加的日志不能让一次复制无限跟读，也不能突破核算时的单文件长度。
        ensure!(count as u64 <= meta.len() - size, "文件在复制期间增长，请重试。");
        hash.update(&buffer[..count]);
        observe(&buffer[..count]);
        if let Some(file) = &mut output {
            file.write_all(&buffer[..count])?;
        }
        size += count as u64;
    }
    ensure!(
        size == meta.len() && input.metadata()?.modified()? == meta.modified()?,
        "文件在复制期间发生变化，请重试。"
    );
    if let Some(file) = output {
        file.set_modified(meta.modified()?)?;
    }
    Ok(hex::encode(hash.finalize()))
}

// 只根据实际遍历到的相对路径构造目标，按跨平台规则拦截大小写和组合字符冲突。
fn scan(source: &Path, dest: Option<&Path>, job: &Job) -> Result<Tree> {
    scan_with(source, dest, job, |_, path, target| stream(path, target, job))
}

/// 普通扫描、保护副本和安装基线共用路径校验，各自只决定如何读取普通文件。
fn scan_with(
    source: &Path,
    dest: Option<&Path>,
    job: &Job,
    mut read: impl FnMut(&str, &Path, Option<&Path>) -> Result<String>,
) -> Result<Tree> {
    let mut tree = Tree::new();
    let progress = if dest.is_some() {
        phase("复制实例文件", "Copying instance files")
    } else {
        phase("核对文件摘要", "Checking file hashes")
    };
    visit_tree(source, progress, job, |key, path, directory| {
        let target = dest.map(|folder| folder.join(&key));
        let value = if directory {
            if let Some(folder) = target {
                fs::create_dir(folder)?;
            }
            String::new()
        } else {
            read(&key, path, target.as_deref())
                .with_context(|| format!("读取或复制 {key} 失败。"))?
        };
        tree.insert(key, value);
        Ok(())
    })?;
    Ok(tree)
}

/// 替换前后都从真实目录枚举；复核时可以逐项消费物理凭据，不必再分配一棵同样大的摘要树。
fn visit_tree(
    source: &Path,
    progress: &str,
    job: &Job,
    mut visit: impl FnMut(String, &Path, bool) -> Result<()>,
) -> Result<()> {
    let _guard = identify_directory(source)?;
    let mut keys = std::collections::HashSet::new();
    let mut budget = MAX_INDEX;
    for row in WalkDir::new(source).follow_root_links(false).min_depth(1) {
        job.check()?;
        let row = row?;
        let meta = fs::symlink_metadata(row.path())?;
        ensure!(
            io::regular(&meta) && (meta.is_file() || meta.is_dir()),
            "实例包含链接或特殊文件，无法备份 {}。",
            row.path().display()
        );
        let relative = row
            .path()
            .strip_prefix(source)?
            .to_str()
            .context("实例包含无法跨平台表示的文件名。")?;
        let key = relative.replace(std::path::MAIN_SEPARATOR, "/");
        // 预览、复制和最终复核共用清单上限。按每项最小 JSON 编码长度提前停止，写入时再核实实际体积。
        let minimum = key.len() as u64 + if meta.is_dir() { 6 } else { 70 };
        budget = budget.checked_sub(minimum).context("实例文件清单过大。")?;
        ensure!(
            packs::safe_relative(&key) && keys.insert(packs::local_file_key(&key)),
            "文件名不安全或有大小写冲突，{}。",
            key
        );
        let path = game::checked_path(source, &key, meta.is_dir())?;
        visit(key, &path, meta.is_dir())?;
        if keys.len() % 64 == 0 {
            job.progress(progress, keys.len(), 0);
        }
    }
    Ok(())
}

/// 两棵已扫描的真实文件树共同构造新实例。来源选择只返回根目录，不接受外部清单指定目标路径。
fn materialize<'root>(
    stage: &Path,
    expected: &Tree,
    source: impl Fn(&str) -> &'root Path,
    job: &Job,
) -> Result<()> {
    // 两边单独合法的名字合并后仍可能互为大小写别名、父目录或同名文件，写入之前先整体检查。
    let mut names = BTreeSet::new();
    let mut bytes = 0u64;
    for (key, digest) in expected {
        job.check()?;
        ensure!(
            packs::safe_relative(key) && names.insert(packs::local_file_key(key))
                && key.rsplit_once('/').is_none_or(|(parent, _)| {
                    expected.get(parent).is_some_and(String::is_empty)
                }),
            "合并后存在文件名或目录冲突：{key}。"
        );
        if !digest.is_empty() {
            let path = game::checked_path(source(key), key, false)?;
            bytes = bytes.checked_add(fs::metadata(path)?.len()).context("目标实例过大。")?;
        }
    }
    io::space::require(stage, bytes)?;
    // 有序树保证父目录先于子项创建。每个普通文件独占新建，同时校验复制时读取到的字节。
    for (index, (key, digest)) in expected.iter().enumerate() {
        job.check()?;
        if index % 64 == 0 {
            job.progress(phase("准备实例文件", "Preparing instance files"), index, expected.len());
        }
        let target = game::checked_path(stage, key, digest.is_empty())?;
        if digest.is_empty() {
            fs::create_dir(target)?;
        } else {
            let file = game::checked_path(source(key), key, false)?;
            // 两种合并都只从当前实例复制存档。Unix 读会话文件前也要排除同进程已持有的记录锁。
            #[cfg(unix)]
            let _reservation = replacement::reserve_read(key, &file)?;
            ensure!(stream(&file, Some(&target), job)? == *digest, "文件已变化，{key}。");
        }
    }
    Ok(())
}

/// 实例跨卷时，将需原地替换的旧目录保存在其同卷快照区，恢复日志同样通过该函数定位。
fn replacement_home(root: &Path, parent: &Path) -> Result<PathBuf> {
    if identify_directory(root)?.1.volume == identify_directory(parent)?.1.volume {
        game::checked_path(root, "snapshots", true)
    } else {
        volume_snapshots(root, parent)
    }
}

fn snapshots(root: &Path) -> Result<PathBuf> {
    let home = game::checked_path(root, "snapshots", true)?;
    fs::create_dir_all(&home)?;
    identify_directory(&home)?;
    Ok(home)
}

fn describe(folder: &Path, item: &Instance, reason: &str, tree: &Tree) -> Result<PathBuf> {
    let now = jiff::Timestamp::now();
    let version = if tree.contains_key("modpack.json") {
        let doc = io::read_json(&item.path.join("modpack.json")).ok();
        doc.as_ref()
            .and_then(|v| v["version"].as_str())
            .filter(|s| !s.is_empty())
            .map(|s| format!("{} / {s}", item.version))
            .unwrap_or_else(|| item.version.clone())
    } else {
        item.version.clone()
    };
    let data = Manifest {
        id: item.id.clone(),
        uuid: Some(item.uuid.clone()),
        version,
        reason: reason.into(),
        // 保留亚秒精度，避免同一秒内的两次快照因随机目录名而颠倒先后。
        created: now.to_string(),
        tree,
    };
    let bytes = serde_json::to_vec(&data)?;
    ensure!(bytes.len() as u64 <= MAX_INDEX, "实例文件清单过大。");
    io::write_atomic(&folder.join("snapshot.json"), &bytes)?;
    // 降级保护按 UUID 快速定位，启动时无需反序列化其他实例和其他类型的所有清单。
    // 普通备份保留可读名称，快照列表仍从清单读取标题和关联身份。
    let stem = if reason == "降级保护" {
        protection::stem(item)
    } else {
        packs::instance_stem(item.id.rsplit('/').next().unwrap_or(&item.id))
            .chars()
            .take(36)
            .collect::<String>()
    };
    Ok(PathBuf::from(format!(
        "ko-{stem}-{}-{}",
        now.as_second(),
        Uuid::new_v4().simple()
    )))
}

fn verify(root: &Path, item: &Instance) -> Result<()> {
    ensure!(
        identity::valid(&item.uuid)
            && item.directory_id.is_some()
            && item.read_target(root)? == *item,
        "实例已移动或更改，请刷新后再试。"
    );
    Ok(())
}

pub(crate) fn save(
    root: &Path,
    item: &Instance,
    external: Option<&Path>,
    job: &Job,
) -> Result<PathBuf> {
    let reason = if external.is_some() {
        "备份"
    } else {
        "手动快照"
    };
    save_to(root, item, external, reason, true, job)
}

/// 保护性快照只是外层任务的一步，保存后主任务仍需响应取消并自行进入提交阶段。
pub(crate) fn save_reason(
    root: &Path,
    item: &Instance,
    reason: &str,
    job: &Job,
) -> Result<PathBuf> {
    ensure!(
        matches!(
            reason,
            "切换版本前" | "批量更新模组前" | "游戏退出后" | "降级保护"
        ),
        "自动快照原因无效。"
    );
    save_to(root, item, None, reason, false, job)
}

/// 实例外部备份和世界 ZIP 共用目标边界。调用方持有返回的目录链直到发布完成。
pub(crate) fn guard_backup_destination(folder: &Path) -> Result<Vec<(File, DirectoryId)>> {
    ensure!(folder.is_absolute(), "备份目标必须是绝对路径。");
    // 从卷根逐层打开，先确认父目录不是联接，再访问下一层；Windows 上持有句柄同时阻止改名。
    let ancestors: Vec<_> = folder.ancestors().collect();
    let mut guards = Vec::with_capacity(ancestors.len());
    for ancestor in ancestors.into_iter().rev() {
        guards.push(identify_directory(ancestor)?);
        // 按结构识别被改名的快照。即使清单损坏，也不能在其内容树内创建暂存文件或发布新备份。
        ensure!(
            !ancestor.join("snapshot.json").try_exists()?
                || !ancestor.join("instance").try_exists()?,
            "不能在已有实例备份内创建备份，请另选目录：{}。",
            ancestor.display()
        );
    }
    Ok(guards)
}

fn save_to(
    root: &Path,
    item: &Instance,
    external: Option<&Path>,
    reason: &str,
    standalone: bool,
    job: &Job,
) -> Result<PathBuf> {
    let _guard = item.cover_guard()?;
    verify(root, item)?;
    // 在发布完成前持有外部目标及祖先目录句柄，避免 Windows 上校验后目录被移入其他备份。
    let destination_guards;
    let home = if let Some(folder) = external {
        packs::check_local(folder)?;
        destination_guards = guard_backup_destination(folder)?;
        // 不能把工作目录建在任何实例内，包括通过大小写别名选中的目录。
        let instances: Vec<_> = folders::roots(root)
            .into_iter()
            .filter(|folder| directory(folder))
            .map(|folder| identify_directory(&folder).map(|(_, id)| id))
            .collect::<Result<_>>()?;
        ensure!(
            destination_guards.iter().all(|(_, identity)| !instances.contains(identity)),
            "请选择实例库外的备份目录。"
        );
        folder.to_owned()
    } else {
        snapshots(root)?
    };
    let home_guard = identify_directory(&home)?;
    io::space::require_tree(&home, &item.path, job)?;
    let temp = Builder::new().prefix(".ko-save-").tempdir_in(&home)?;
    let pending = identify_directory(temp.path())?;
    let payload = temp.path().join("instance");
    fs::create_dir(&payload)?;
    let copy = identify_directory(&payload)?;
    // 同步前备份、手动备份和保护性快照走同一条路径。复制时同时记录物理凭据并锁住已进入的世界。
    let (original, locks) = Original::copy(item, &payload, job).context(phase(
        "无法安全复制原实例，请确认世界没有被占用。",
        "Cannot safely copy the instance. Check that its worlds are not in use.",
    ))?;
    verify(root, item)?;
    ensure!(scan(&payload, None, job)? == original.tree, "备份写入后校验失败。");
    let destination = home.join(describe(temp.path(), item, reason, &original.tree)?);
    // 副本自洽不代表源树没有迟到的保存。发布前再枚举原目录，只复读无法证明未变化的文件。
    original.verify_source(&item.path, &locks, job).context(phase(
        "无法核实备份源，未发布快照。",
        "Could not verify the backup source. No snapshot was published.",
    ))?;
    if standalone {
        job.commit()?;
    } else {
        job.check()?;
    }
    // Windows 只释放要改名的暂存目录句柄；锁位于源实例，不影响备份目录改名，必须保持到发布完成。
    locks.check(&item.path, job)?;
    verify(root, item)?;
    ensure!(identify_directory(&home)?.1 == home_guard.1
        && identify_directory(temp.path())?.1 == pending.1
        && identify_directory(&payload)?.1 == copy.1
        && identity::read(&payload)?.as_ref() == Some(&item.uuid), "备份目录或身份在发布前发生变化。");
    drop(copy);
    drop(pending);
    io::move_directory(temp.path(), &destination)?;
    drop(locks);
    drop(original);
    // 只在本地快照成功发布后执行保留策略，用户指定的外部备份永远不参与。
    if external.is_none() {
        space::after_publish(root, item, &destination, job);
    }
    Ok(destination)
}

#[test]
fn external_backup_rejects_snapshot_tree() -> Result<()> {
    // 用两次真实的外部备份操作验证边界，所有目录都在测试临时根下。
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("data");
    let instance = root.join("instances/demo");
    let target = temp.path().join("backup");
    fs::create_dir_all(instance.join(".minecraft/saves"))?;
    fs::create_dir(&target)?;
    let item = stage_mmc(&instance, "demo", &component_index("1.21.1", "", "")?)?;
    let job = || Job::new(&egui::Context::default(), "外部目标保护");
    let backup = save(&root, &item, Some(&target), &job())?;
    let original = entry(&backup)?;
    // 必须在创建临时目录之前拒绝，不能只阻止选择最外层目录。
    for folder in [backup.join("instance"), backup.join("instance/.minecraft/saves")] {
        let error = save(&root, &item, Some(&folder), &job()).unwrap_err();
        assert!(error.to_string().contains("已有实例备份"));
    }
    // 两种恢复入口共用的文件树校验仍应成功。
    let _restored = restore_payload(&root, &original, &job())?;
    Ok(())
}

pub(crate) fn duplicate(root: &Path, item: &Instance, name: &str, job: &Job) -> Result<String> {
    duplicate_with(root, item, name, job, |_| Ok(()))
}

/// 副本始终放在主库下一层暂存区的子目录中。即使用户手动刷新，未完成的副本也没有库入口。
pub(crate) fn duplicate_with(
    root: &Path,
    item: &Instance,
    name: &str,
    job: &Job,
    prepare: impl FnOnce(&Path) -> Result<()>,
) -> Result<String> {
    Instance::validate_name(name)?;
    let _guard = item.cover_guard()?;
    verify(root, item)?;
    let parent = folders::ensure_instances(root)?;
    io::space::require_tree(&parent, &item.path, job)?;
    let temp = Builder::new().prefix(".ko-copy-").tempdir_in(&parent)?;
    let payload = temp.path().join("instance");
    fs::create_dir(&payload)?;
    scan(&item.path, Some(&payload), job)?;
    verify(root, item)?;
    // 安装和检查均在临时目录完成。任何一步中断都不改变原实例，也不产生可启动的半成品。
    job.check()?;
    prepare(&payload)?;
    job.check()?;
    verify(root, item)?;
    publish_copy(root, &payload, name, job)
}

fn publish_copy(root: &Path, payload: &Path, name: &str, job: &Job) -> Result<String> {
    // 身份只能在完整复制校验后重置。无论是否重名，副本都不会复用源实例的历史或本机设置。
    identity::renew(payload)?;
    let cfg = payload.join("instance.cfg");
    mmc::save_instance(&cfg, Some(&io::read_limited(&cfg, 256 * 1024)?), name)?;
    Instance::load(payload.to_owned())?;
    let parent = folders::ensure_instances(root)?;
    let _guard = identify_directory(&parent)?;
    publish_directory(&parent, payload, name, job)
}

// 替换前先保留当前实例，发布失败时从持久快照目录原路移回，永不把旧实例放进自动清理的目录。
fn replace(
    root: &Path,
    item: &Instance,
    stage: &Path,
    before: Original,
    reason: &str,
    job: &Job,
) -> Result<()> {
    let parent = folders::parent(root, &item.path)?;
    let parent_guard = identify_directory(parent)?;
    let staged = Instance::load(stage.to_owned())?;
    ensure!(
        staged.directory_id.is_some() && staged.uuid == item.uuid,
        "待替换目录的实例身份不符。"
    );
    verify(root, item)?;
    let home = replacement_home(root, parent)?;
    fs::create_dir_all(&home)?;
    let snapshots_guard = identify_directory(&home)?;
    let record = Builder::new().prefix(".ko-previous-").tempdir_in(&home)?;
    let destination = home.join(describe(record.path(), item, reason, &before.tree)?);
    // 完整扫描和暂存都已完成。只在最终交接期间占用 Java 会话，等待提交前仍可取消。
    let locks = before.lock_worlds(&item.path, job).context(phase(
        "无法锁定原世界，请关闭游戏后重试。",
        "Cannot lock the original worlds. Close the game and try again.",
    ))?;
    verify(root, item)?;
    job.commit()?;
    // 先发布清单。即使此后断电，旧数据只可能位于原目录或这个可见的历史目录内。
    io::move_directory(record.path(), &destination)?;
    let destination_guard = identify_directory(&destination)?;
    let old = destination.join("instance");
    // Windows 由目录句柄防改名；Unix 再核对实际路径，避免改名或回退时落入同名替代目录。
    let locations = || -> Result<()> {
        ensure!(identify_directory(parent)?.1 == parent_guard.1
            && identify_directory(&home)?.1 == snapshots_guard.1
            && identify_directory(&destination)?.1 == destination_guard.1, "实例库或快照目录身份已改变。");
        Ok(())
    };
    // 在两次不可分割的改名之间发生断电时，下次启动可据此找到原实例。
    let transaction = recovery::begin(root, item, &destination)?;
    // 等待其他提交或写日志期间目录也可能改变。第一步失败时原件从未移动，可以直接撤销意图。
    let preserve = || -> Result<()> {
        locks.check(&item.path, job)?;
        locations()?;
        verify(root, item)?;
        // Windows 不允许带着禁止删除的子文件句柄移动父目录。移动后必须在新位置重新取得全部锁。
        #[cfg(windows)]
        drop(locks);
        io::move_directory(&item.path, &old)
    };
    if let Err(error) = preserve() {
        transaction.finish()?;
        return Err(error).context("无法保留原实例，请刷新实例并关闭占用文件的程序。");
    }

    // 从这里到第二次改名之间的所有失败必须走同一个回退分支，不能用 ? 提前离开整个事务。
    let original = || -> Result<File> {
        // Unix 改名会刷新被移动目录的 ctime。目录只用卷、目录编号和可用的创建时间，不能套用文件戳。
        locations()?;
        let (handle, id) = identify_directory(&old)?;
        ensure!(Some(id) == item.directory_id && identity::read(&old)?.as_ref() == Some(&item.uuid),
            "原实例目录身份已改变。");
        Ok(handle)
    };
    let publish = (|| -> Result<()> {
        let _original = original()?;
        #[cfg(windows)]
        let locks = before.lock_worlds(&old, job)?;
        // 不信任改名前的一次整树扫描：扫描完某个区块后，外部程序仍可能保存、关闭并释放它。
        before.verify_source(&old, &locks, job)?;
        ensure!(Instance::load(stage.to_owned())? == staged, "待发布实例或组件已变化。");
        // Unix 上目录句柄不能阻止外部改名，实际发布和失败回退均须重认原件，不能接管同名替代品。
        locks.check(&old, job)?;
        drop(original()?);
        io::move_directory(stage, &item.path)
    })();
    if let Err(error) = publish {
        // 只允许把同一物理目录无覆盖地移回去。原路径被占用或回退失败时，持久快照和中断日志都保留。
        original().and_then(|handle| {
            drop(handle);
            io::move_directory(&old, &item.path)
        }).with_context(|| format!("发布和回退均未完成，原实例保存在 {}，请从此处核对。", old.display()))?;
        transaction.finish()?;
        return Err(error).context(phase(
            "发布前复核或目录替换失败，已还原原实例。",
            "Verification or publication failed. The original instance was restored.",
        ));
    }
    // Unix 可带锁完成反向改名；正常发布后在保留策略读取快照之前释放锁，避免误解锁或自阻塞。
    #[cfg(unix)]
    drop(locks);
    drop(before);
    // 必须先结束中断恢复日志，随后才能让保留策略检查旧快照。
    transaction.finish()?;
    space::after_publish(root, item, &destination, job);
    Ok(())
}

pub(crate) fn restore(root: &Path, item: &Instance, selected: &Entry, job: &Job) -> Result<()> {
    // 保护源目录直到替换、回退和保留策略均结束，错误返回也自动释放。
    let _restoring = space::restoring(selected)?;
    verify(root, item)?;
    ensure!(
        selected.uuid.as_ref() == Some(&item.uuid),
        "备份属于其他实例，请恢复为新实例。"
    );
    let temp = restore_payload(folders::parent(root, &item.path)?, selected, job)?;
    let payload = temp.path().join("instance");
    let before = Original::read(item, job)?;
    replace(root, item, &payload, before, "恢复前", job)
}

/// 备份中心允许在空库里还原。目标目录由新标题分配，完全不使用外部清单中的路径。
pub(crate) fn restore_as_new(
    root: &Path,
    selected: &Entry,
    name: &str,
    job: &Job,
) -> Result<String> {
    Instance::validate_name(name)?;
    // 从备份中心恢复为新实例同样需要保护源快照。
    let _restoring = space::restoring(selected)?;
    let temp = restore_payload(&folders::ensure_instances(root)?, selected, job)?;
    publish_copy(root, &temp.path().join("instance"), name, job)
}

fn restore_payload(root: &Path, selected: &Entry, job: &Job) -> Result<tempfile::TempDir> {
    let (current, manifest) = read_entry(&selected.path)?;
    ensure!(
        current.fingerprint == selected.fingerprint && current.uuid == selected.uuid,
        "快照在确认后已改变。"
    );
    let source = game::checked_path(&selected.path, "instance", true)?;
    io::space::require_tree(root, &source, job)?;
    let temp = Builder::new().prefix(".ko-restore-").tempdir_in(root)?;
    let payload = temp.path().join("instance");
    fs::create_dir(&payload)?;
    ensure!(
        scan(&source, Some(&payload), job)? == manifest.tree
            && scan(&payload, None, job)? == manifest.tree,
        "备份文件与清单不符，已停止恢复。"
    );
    Ok(temp)
}
