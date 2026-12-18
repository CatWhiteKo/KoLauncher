//! 实例完整快照。快照内使用独立实例目录，外部 JSON 只作摘要比对，不指示写入路径。
use super::*;
use std::io::{Read, Write};
use tempfile::Builder;
use uuid::Uuid;
use walkdir::WalkDir;
pub(crate) mod upgrade;

// 目录以空字符串记入清单，普通文件保存 SHA-256，确保空目录也能恢复。
type Tree = BTreeMap<String, String>;
const MAX_INDEX: u64 = 64 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
struct Manifest {
    id: String,
    version: String,
    reason: String,
    created: String,
    tree: Tree,
}
#[derive(Clone)]
pub(crate) struct Entry {
    pub path: PathBuf,
    pub label: String,
    pub id: String,
    fingerprint: Vec<u8>,
}

fn read_entry(path: &Path) -> Result<(Entry, Manifest)> {
    packs::check_local(path)?;
    // 如果系统在移动目录前就拒绝了操作，空记录不得作为可恢复的快照展示。
    ensure!(directory(&path.join("instance")), "快照缺少实例目录。");
    let file = game::checked_path(path, "snapshot.json", false)?;
    let bytes = io::read_limited(&file, MAX_INDEX)?;
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    let reason = match manifest.reason.as_str() {
        "恢复前" => crate::locale::tr("恢复前"),
        "手动快照" => crate::locale::tr("手动快照"),
        "整合包更新前" => crate::locale::tr("整合包更新前"),
        "备份" => crate::locale::tr("备份"),
        _ => anyhow::bail!("快照类型无效。"),
    };
    let label = format!(
        "{}   ·   {}   ·   {}",
        manifest.created, manifest.version, reason
    );
    Ok((
        Entry {
            path: path.to_owned(),
            label,
            id: manifest.id.clone(),
            fingerprint: Sha256::digest(bytes).to_vec(),
        },
        manifest,
    ))
}
pub(crate) fn entry(path: &Path) -> Result<Entry> {
    Ok(read_entry(path)?.0)
}

pub(crate) fn list(root: &Path, id: &str, job: &Job) -> Result<Vec<Entry>> {
    let home = game::checked_path(root, "snapshots", true)?;
    if !home.try_exists()? {
        return Ok(vec![]);
    }
    let mut result = Vec::new();
    for row in fs::read_dir(home)? {
        job.check()?;
        let path = row?.path();
        if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("ko-"))
        {
            match entry(&path) {
                Ok(info) if info.id == id => result.push(info),
                Ok(_) => (),
                Err(error) => eprintln!("无法读取快照 {}，{error:#}", path.display()),
            }
        }
    }
    result.sort_by(|a, b| b.label.cmp(&a.label));
    Ok(result)
}

// 在同一个已验证句柄上计算摘要和复制，拒绝链接与设备文件，绝不截断目标。
fn stream(source: &Path, destination: Option<&Path>, job: &Job) -> Result<String> {
    let mut input = packs::open_local(source)?;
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
        hash.update(&buffer[..count]);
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
    let _guard = identify_directory(source)?;
    let mut tree = Tree::new();
    let mut keys = std::collections::HashSet::new();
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
        ensure!(
            packs::safe_relative(&key) && keys.insert(packs::local_file_key(&key)),
            "文件名不安全或有大小写冲突，{}。",
            key
        );
        let path = game::checked_path(source, &key, meta.is_dir())?;
        let target = dest.map(|d| d.join(&key));
        let value = if meta.is_dir() {
            if let Some(d) = target {
                fs::create_dir(d)?;
            }
            String::new()
        } else {
            stream(&path, target.as_deref(), job)
                .with_context(|| format!("读取或复制 {key} 失败。"))?
        };
        tree.insert(key, value);
        if tree.len() % 64 == 0 {
            job.progress(
                if dest.is_some() {
                    "复制实例文件"
                } else {
                    "核对文件摘要"
                },
                tree.len(),
                0,
            );
        }
    }
    Ok(tree)
}

fn snapshots(root: &Path) -> Result<PathBuf> {
    let home = game::checked_path(root, "snapshots", true)?;
    fs::create_dir_all(&home)?;
    identify_directory(&home)?;
    Ok(home)
}

fn describe(folder: &Path, item: &Instance, reason: &str, tree: Tree) -> Result<PathBuf> {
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
        version,
        reason: reason.into(),
        created: format!("{now:.0}"),
        tree,
    };
    let bytes = serde_json::to_vec(&data)?;
    ensure!(bytes.len() as u64 <= MAX_INDEX, "实例文件清单过大。");
    io::write_atomic(&folder.join("snapshot.json"), &bytes)?;
    Ok(PathBuf::from(format!(
        "ko-{}-{}-{}",
        packs::instance_stem(&item.id)
            .chars()
            .take(36)
            .collect::<String>(),
        now.as_second(),
        Uuid::new_v4().simple()
    )))
}

fn verify(root: &Path, item: &Instance) -> Result<()> {
    ensure!(
        item.directory_id.is_some() && item.read_target(root)? == *item,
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
    let _guard = item.cover_guard()?;
    verify(root, item)?;
    let home = if let Some(folder) = external {
        packs::check_local(folder)?;
        // 不能把工作目录建在任何实例内，包括通过大小写别名选中的目录。
        let instances = identify_directory(&root.join("instances"))?.1;
        for p in folder.ancestors() {
            ensure!(
                identify_directory(p)?.1 != instances,
                "请选择实例库外的备份目录。"
            );
        }
        folder.to_owned()
    } else {
        snapshots(root)?
    };
    let temp = Builder::new().prefix(".ko-save-").tempdir_in(&home)?;
    let payload = temp.path().join("instance");
    fs::create_dir(&payload)?;
    let tree = scan(&item.path, Some(&payload), job)?;
    verify(root, item)?;
    ensure!(scan(&payload, None, job)? == tree, "备份写入后校验失败。");
    let destination = home.join(describe(
        temp.path(),
        item,
        if external.is_some() {
            "备份"
        } else {
            "手动快照"
        },
        tree,
    )?);
    job.commit()?;
    io::move_directory(temp.path(), &destination)?;
    Ok(destination)
}

pub(crate) fn duplicate(root: &Path, item: &Instance, name: &str, job: &Job) -> Result<String> {
    Instance::validate_name(name)?;
    let _guard = item.cover_guard()?;
    verify(root, item)?;
    let temp = Builder::new().prefix(".ko-copy-").tempdir_in(root)?;
    let payload = temp.path().join("instance");
    fs::create_dir(&payload)?;
    scan(&item.path, Some(&payload), job)?;
    let cfg = payload.join("instance.cfg");
    mmc::save_instance(&cfg, Some(&io::read_limited(&cfg, 256 * 1024)?), name)?;
    Instance::load(payload.clone())?;
    verify(root, item)?;
    publish_directory(&root.join("instances"), &payload, name, job)
}

// 替换前先保留当前实例，发布失败时从持久快照目录原路移回，永不把旧实例放进自动清理的目录。
fn replace(
    root: &Path,
    item: &Instance,
    stage: &Path,
    before: Tree,
    reason: &str,
    job: &Job,
) -> Result<()> {
    let _parent = identify_directory(&root.join("instances"))?;
    Instance::load(stage.to_owned())?;
    verify(root, item)?;
    let home = snapshots(root)?;
    let record = Builder::new().prefix(".ko-previous-").tempdir_in(&home)?;
    let destination = home.join(describe(record.path(), item, reason, before)?);
    verify(root, item)?;
    job.commit()?;
    // 先发布清单。即使此后断电，旧数据只可能位于原目录或这个可见的历史目录内。
    io::move_directory(record.path(), &destination)?;
    let old = destination.join("instance");
    io::move_directory(&item.path, &old).context("无法保留原实例，请关闭占用文件的程序。")?;
    if let Err(error) = io::move_directory(stage, &item.path) {
        io::move_directory(&old, &item.path)
            .with_context(|| format!("发布失败，原实例保存在 {}，请从此处恢复。", old.display()))?;
        return Err(error).context("发布失败，已还原原实例。");
    }
    Ok(())
}

pub(crate) fn restore(root: &Path, item: &Instance, selected: &Entry, job: &Job) -> Result<()> {
    verify(root, item)?;
    let (current, manifest) = read_entry(&selected.path)?;
    ensure!(
        current.fingerprint == selected.fingerprint,
        "快照在确认后已改变。"
    );
    let source = game::checked_path(&selected.path, "instance", true)?;
    let temp = Builder::new().prefix(".ko-restore-").tempdir_in(root)?;
    let payload = temp.path().join("instance");
    fs::create_dir(&payload)?;
    ensure!(
        scan(&source, Some(&payload), job)? == manifest.tree,
        "备份文件与清单不符，已停止恢复。"
    );
    let before = scan(&item.path, None, job)?;
    replace(root, item, &payload, before, "恢复前", job)
}
