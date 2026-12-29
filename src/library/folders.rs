//! 后台任务只持有数据根目录。实例、受管 Java 和衣柜在启动时绑定，避免中途切换写入目标。
use super::{Library, directory, instance_id};
use crate::{game, io, java, job::Job, packs};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{LazyLock, RwLock},
};

// 这两个直属目录属于整个实例库，不能由某个实例的创建、改名或回收流程接管。
pub(crate) const WORLD_STORE: &str = ".ko-worlds";
pub(super) const SNAPSHOT_STORE: &str = ".ko-snapshots";

/// 所有平台使用相同的保留名，避免在区分大小写的磁盘上创建搬迁后会冲突的实例。
pub(crate) fn reserved(name: &str) -> bool {
    // 普通名称不做 Unicode 归一化；含非 ASCII 字母的点目录沿用安装器的跨平台冲突键。
    if name.is_ascii() {
        name.eq_ignore_ascii_case(WORLD_STORE) || name.eq_ignore_ascii_case(SNAPSHOT_STORE)
    } else {
        name.starts_with('.')
            && matches!(packs::local_file_key(name).as_str(), WORLD_STORE | SNAPSHOT_STORE)
    }
}

pub(crate) fn reserved_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(reserved)
}

/// 系统错误常常只有错误码，而入口校验已带具体文件名。列表和日志只补缺失的路径。
pub(super) fn scan_warning(path: &Path, error: impl std::fmt::Display) -> String {
    let detail = format!("{error:#}");
    let path = path.to_string_lossy();
    if detail.contains(path.as_ref()) {
        detail
    } else {
        format!("{path}：{detail}")
    }
}

/// 不解析清单也不跟随链接。普通同名子目录可能只是实例名，不能让它阻断整个库。
fn marker(folder: &Path, name: &str) -> Result<bool> {
    match fs::symlink_metadata(folder.join(name)) {
        Ok(meta) => Ok(!meta.is_dir() || !io::regular(&meta)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error)
            .with_context(|| format!("无法检查 {} 下的 {name}。", folder.display())),
    }
}

/// 文件夹选择、扫描和写入复核共用边界。不能依赖 ko- 前缀，外部备份可以被任意改名。
pub(crate) fn check_layout(folder: &Path) -> Result<()> {
    for part in folder.ancestors() {
        let Some(name) = part.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        ensure!(
            !reserved(name),
            "不能把内部备份区作为实例库：{}。",
            part.display()
        );
        // 即使用户选中的是备份内的游戏子目录，也不能在原备份中发布新实例。
        if name.eq_ignore_ascii_case("instance")
            && let Some(parent) = part.parent()
        {
            ensure!(
                !marker(parent, "snapshot.json")?,
                "不能在实例备份内设置实例库：{}。",
                parent.display()
            );
        }
    }
    // 先识别外层结构，再允许枚举 instance/。缺少 UUID 或清单无法解析的备份也受保护。
    ensure!(
        !marker(folder, "snapshot.json")?
            || fs::symlink_metadata(folder.join("instance"))
                .is_err_and(|error| error.kind() == ErrorKind::NotFound),
        "不能把实例备份作为实例库，请在备份中心恢复：{}。",
        folder.display()
    );
    ensure!(
        !marker(folder, "mmc-pack.json")?,
        "请选择包含多个实例的上级目录：{}。",
        folder.display()
    );
    Ok(())
}

/// 已有同名实例时双向隔离：既不把它作为实例移动，也不向它写入其他实例的备份。
pub(crate) fn check_store(path: &Path) -> Result<()> {
    for name in [
        "mmc-pack.json",
        "instance.cfg",
        super::identity::FILE,
        "snapshot.json",
    ] {
        ensure!(
            !marker(path, name)?,
            "内部备份区与已有实例或快照冲突，请先核对目录：{}。",
            path.display()
        );
    }
    Ok(())
}

/// 运行时重新校验当前挂载的真实目录，避免已保存路径离线重连后变成备份目录。
pub(super) fn check_root(root: &Path, folder: &Path) -> Result<()> {
    if folder == root.join("instances") {
        ensure!(directory(folder), "实例库不存在或不是普通目录。");
    } else {
        packs::check_local(folder).context("无法访问自定义实例目录。")?;
    }
    check_layout(folder)
}

/// 只有尚未创建的默认库可视为空库。用户绑定过的路径消失时必须保留配置并报告。
pub(super) fn read_root(root: &Path, folder: &Path) -> Result<Option<fs::ReadDir>> {
    if folder == root.join("instances")
        && fs::symlink_metadata(folder).is_err_and(|error| error.kind() == ErrorKind::NotFound)
        && active(root).instances.as_os_str().is_empty()
    {
        return Ok(None);
    }
    check_root(root, folder)?;
    Ok(Some(fs::read_dir(folder)?))
}

/// 日常扫描与便携检查只展开普通的直属子目录。发布或移走实例时消失的条目留给下次扫描。
pub(super) fn instance_directory(entry: &fs::DirEntry, path: &Path) -> Result<bool> {
    let meta = match entry.metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    ensure!(io::regular(&meta), "实例库条目为链接或联接，未读取。");
    if reserved_path(path) {
        // 正常内部区和旧同名实例都不能参与身份登记，后者必须明确报告冲突。
        ensure!(meta.is_dir(), "内部备份区不是普通目录。");
        check_store(path)?;
        return Ok(false);
    }
    Ok(meta.is_dir())
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Folders {
    pub instances: PathBuf,
    pub template: PathBuf,
    pub icons: PathBuf,
    pub mods: PathBuf,
    pub java: PathBuf,
    pub skins: PathBuf,
    pub extra: Vec<PathBuf>,
}

// 以每个便携库为边界，避免另一个临时库的同名实例误用本机配置。
static ACTIVE: LazyLock<RwLock<HashMap<PathBuf, Folders>>> = LazyLock::new(Default::default);

pub(crate) fn active(root: &Path) -> Folders {
    ACTIVE
        .read()
        .expect("目录配置读取锁异常")
        .get(root)
        .cloned()
        .unwrap_or_default()
}

impl Folders {
    pub(crate) fn primary(&self, root: &Path) -> PathBuf {
        if self.instances.as_os_str().is_empty() {
            root.join("instances")
        } else {
            self.instances.clone()
        }
    }

    /// 所有实例根必须是互不嵌套的独立目录，不能把某个实例或整个数据目录当作第二个实例库。
    fn validate(&self, root: &Path, previous: Option<&Self>) -> Result<()> {
        // 新选位置必须是有效目录。移除离线磁盘时，其他尚未接回的目录不应阻止用户保存。
        let selected = |path: &Path| {
            previous.is_some_and(|old| {
                ![
                    &old.instances,
                    &old.template,
                    &old.icons,
                    &old.mods,
                    &old.java,
                    &old.skins,
                ]
                .into_iter()
                .chain(old.extra.iter())
                .any(|existing| existing == path)
            })
        };
        let mut seen = Vec::<PathBuf>::new();
        let primary = self.primary(root);
        for path in std::iter::once(&primary).chain(&self.extra) {
            if path != &primary || !self.instances.as_os_str().is_empty() {
                ensure!(
                    path.is_absolute() && path.parent().is_some(),
                    "请选择本机目录。"
                );
                // 新关联立即拒绝不安全的目录。已保存的路径由扫描逐库复核并报告，
                // 否则一个失联或变成备份的目录就会挡住启动，甚至阻止解绑另一个目录。
                if previous.is_some_and(|old| {
                    if path == &primary {
                        self.instances != old.instances
                    } else {
                        !old.extra.contains(path)
                    }
                }) {
                    check_root(root, path)?;
                }
            }
            let key = PathBuf::from(java::path_key(path));
            let data = PathBuf::from(java::path_key(root));
            ensure!(
                !data.starts_with(&key)
                    && (!key.starts_with(&data) || key == data.join("instances")),
                "实例库不能与启动器数据目录重叠。"
            );
            ensure!(
                seen.iter()
                    .all(|old| !old.starts_with(&key) && !key.starts_with(old)),
                "实例目录不能重复或相互包含。"
            );
            seen.push(key);
        }
        // 目录选择器只接收本机已经存在的普通目录，不主动创建或搬迁任何用户文件。
        for path in [
            &self.template,
            &self.icons,
            &self.mods,
            &self.java,
            &self.skins,
        ] {
            if path.as_os_str().is_empty() {
                continue;
            }
            ensure!(
                path.is_absolute() && path.parent().is_some(),
                "请选择本机目录。"
            );
            if selected(path) || path.try_exists()? {
                packs::check_local(path)?;
            }
            let key = PathBuf::from(java::path_key(path));
            ensure!(
                seen.iter()
                    .all(|old| !old.starts_with(&key) && !key.starts_with(old)),
                "公共目录和实例库不能相互包含。"
            );
        }
        Ok(())
    }
}

impl Library {
    /// 只在取得库锁且读完配置后绑定。新的路径选择不会让运行中的游戏、下载和回收任务换盘。
    pub(super) fn bind_folders(&self) -> Result<()> {
        let folders = self.folders();
        folders.validate(&self.root, None)?;
        ACTIVE
            .write()
            .expect("目录配置写入锁异常")
            .insert(self.root.clone(), folders.clone());
        Ok(())
    }

    pub(crate) fn folders(&self) -> &Folders {
        &self.config.folders
    }

    pub(crate) fn set_folders(&mut self, next: Folders) -> Result<()> {
        next.validate(&self.root, Some(self.folders()))?;
        self.edit(|config| config.folders = next.clone())?;
        // 仅由下一次点击触发的只读项目可立即生效。
        let mut map = ACTIVE.write().expect("目录配置写入锁异常");
        let live = map.entry(self.root.clone()).or_default();
        live.template = next.template;
        live.icons = next.icons;
        live.mods = next.mods;
        Ok(())
    }
}

pub(crate) fn instances(root: &Path) -> PathBuf {
    active(root).primary(root)
}

pub(crate) fn roots(root: &Path) -> Vec<PathBuf> {
    let config = active(root);
    let mut list = vec![config.primary(root)];
    list.extend(config.extra);
    list
}

/// 新建只发布到主库。自定义目录失联时拒绝写入，不能在同名路径重建空库。
pub(crate) fn ensure_instances(root: &Path) -> Result<PathBuf> {
    let folder = instances(root);
    if folder == root.join("instances") {
        fs::create_dir_all(&folder)?;
    }
    check_root(root, &folder)?;
    Ok(folder)
}

/// 从被允许的根重新验证实际路径。外部任务不能自行把任意路径当作实例根。
pub(crate) fn parent<'a>(root: &Path, path: &'a Path) -> Result<&'a Path> {
    let folder = path.parent().context("实例目录没有上级目录。")?;
    ensure!(
        roots(root).iter().any(|dir| dir == folder),
        "实例不属于当前实例库。"
    );
    // 不只在列表里隐藏冲突项。旧窗口、恢复日志及直接使用实例路径的操作也必须拒绝。
    ensure!(
        !reserved_path(path),
        "内部备份区不能作为实例操作：{}。",
        path.display()
    );
    check_root(root, folder)?;
    Ok(folder)
}

/// 附加目录使用稳定且不暴露本机路径的命名空间。分隔符不可能出现在单个真实文件名中。
pub(super) fn namespace(parent: &Path) -> String {
    hex::encode(Sha256::digest(java::path_key(parent).as_bytes()))
}

/// 目录扫描和运行记录复核都从实际父目录计算前缀，绝不从已有标识中复制前缀。
pub(super) fn attached_key(parent: &Path, name: &str) -> String {
    format!("{}/{name}", namespace(parent))
}

pub(crate) fn key(root: &Path, path: &Path) -> Result<String> {
    let parent = parent(root, path)?;
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .filter(|name| instance_id(name))
        .context("实例目录名无效。")?;
    if parent == instances(root) {
        Ok(name.to_owned())
    } else {
        Ok(attached_key(parent, name))
    }
}

/// 回收、快照和恢复均从受信任的目录列表反查目标，绝不把序列化的标识直接作为相对路径。
pub(crate) fn resolve(root: &Path, id: &str) -> Result<PathBuf> {
    let (folder, name) = if let Some((prefix, name)) = id.split_once('/') {
        let folder = active(root)
            .extra
            .into_iter()
            .find(|p| namespace(p) == prefix)
            .context("原实例目录不在当前库中。")?;
        (folder, name)
    } else {
        (instances(root), id)
    };
    ensure!(instance_id(name), "实例标识无效。");
    let path = folder.join(name);
    ensure!(key(root, &path)? == id, "实例目录映射已变化。");
    Ok(path)
}

/// 模板只向全新的游戏目录补充文件。允许直接放置游戏内容，也接受以 .minecraft 为第一层的模板。
pub(crate) fn apply_template(root: &Path, game_dir: &Path, job: &Job) -> Result<()> {
    let mut template = active(root).template;
    if template.as_os_str().is_empty() {
        template = root.join("instance-template");
        if !template.try_exists()? {
            return Ok(());
        }
    }
    packs::check_local(&template).context("实例模板目录不可用。")?;
    let nested = template.join(".minecraft");
    let base = if nested.try_exists()? {
        nested
    } else {
        template
    };
    packs::check_local(&base)?;
    ensure!(!game_dir.starts_with(&base), "模板不能包含新实例目录。");
    job.progress("应用实例模板", 0, 0);
    for entry in walkdir::WalkDir::new(&base)
        .min_depth(1)
        .follow_links(false)
    {
        job.check()?;
        let entry = entry?;
        let source = entry.path();
        let meta = fs::symlink_metadata(source)?;
        ensure!(
            io::regular(&meta) && (meta.is_dir() || meta.is_file()),
            "模板中不能包含链接或设备。"
        );
        let relative = source
            .strip_prefix(&base)?
            .to_str()
            .context("模板路径编码无效。")?
            .replace('\\', "/");
        let destination = game::checked_path(game_dir, &relative, meta.is_dir())?;
        if meta.is_dir() {
            fs::create_dir_all(&destination)?;
        } else if !destination.try_exists()? {
            // 只允许创建新文件，保留安装器已经生成的内容，不覆盖任何同名文件。
            let mut input = packs::open_local(source)?;
            let mut output = File::create_new(&destination)?;
            std::io::copy(&mut input, &mut output)?;
        }
    }
    Ok(())
}

#[test]
fn external_snapshot_cannot_be_scanned_as_library() -> Result<()> {
    // 用真实备份复现：快照内的实例与原件身份相同，误扫描会触发副本换号并破坏清单。
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("data");
    let original = root.join("instances/demo");
    let external = temp.path().join("external");
    fs::create_dir_all(original.join(".minecraft"))?;
    fs::create_dir(&external)?;
    let pack = super::component_index("1.21.1", "", "")?;
    super::stage_mmc(&original, "demo", &pack)?;
    let mut lib = Library::open(root.clone())?;
    let item = lib.instance("demo").unwrap().clone();
    let job = Job::new(&egui::Context::default(), "外部备份");
    let backup = super::history::save(&root, &item, Some(&external), &job)?;
    for path in [
        backup.clone(),
        backup.join("instance"),
        backup.join("instance/.minecraft"),
    ] {
        let primary = Folders {
            instances: path.clone(),
            ..Folders::default()
        };
        let attached = Folders {
            extra: vec![path],
            ..Folders::default()
        };
        assert!(lib.set_folders(primary).is_err());
        assert!(lib.set_folders(attached).is_err());
    }

    // 先关联合法目录，再在重启前换成改过名的快照，覆盖旧配置和移动磁盘重连的路径。
    let attached = temp.path().join("more");
    fs::create_dir(&attached)?;
    let mut folders = lib.folders().clone();
    folders.extra.push(attached.clone());
    lib.set_folders(folders)?;
    drop(lib);
    fs::rename(&attached, temp.path().join("previous"))?;
    fs::rename(&backup, &attached)?;
    let mut lib = Library::open(root.clone())?;
    lib.scan()?;
    let payload = attached.join("instance");
    assert_eq!(lib.instances.len(), 1);
    assert_eq!(lib.instance("demo").unwrap().uuid, item.uuid);
    assert_eq!(fs::read_to_string(payload.join(super::identity::FILE))?, item.uuid);
    assert!(key(&root, &payload).is_err());
    assert!(lib.instance_scan_warnings().iter().any(|warning| {
        warning.contains(&attached.display().to_string()) && warning.contains("备份")
    }));
    assert_eq!(lib.folders().extra, [attached.clone()]);
    lib.set_folders(Folders::default())?;
    drop(lib);
    let lib = Library::open(root)?;
    assert!(lib.instance_scan_warnings().is_empty());
    assert!(attached.join("snapshot.json").is_file());
    Ok(())
}

#[test]
fn reserved_stores_never_become_instance_targets() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let folder = root.join("instances");
    let source = folder.join("demo");
    fs::create_dir_all(source.join(".minecraft"))?;
    let pack = super::component_index("1.21.1", "", "")?;
    super::stage_mmc(&source, "demo", &pack)?;
    let mut lib = Library::open(root.to_owned())?;
    // 目录尚未创建时也必须保留名字；标题和目录转义各自独立，大小写和尾点不能绕过。
    let item = lib.instance("demo").unwrap().clone();
    let renamed = lib.rename_instance(&item, ".KO-Worlds.")?;
    assert_eq!(renamed, "_.KO-Worlds_");
    assert_eq!(lib.instance(&renamed).unwrap().name, ".KO-Worlds.");
    assert_eq!(packs::instance_stem(".Ko-Snapshots"), "_.Ko-Snapshots_");

    // 两个已有同名目录均模拟尚未登记的外部实例，扫描不得写入身份或开放回收入口。
    for name in [WORLD_STORE, SNAPSHOT_STORE] {
        let path = folder.join(name);
        fs::create_dir_all(path.join(".minecraft"))?;
        io::write_json(&path.join("mmc-pack.json"), &pack)?;
        crate::mmc::save_instance(&path.join("instance.cfg"), None, name)?;
    }
    lib.scan()?;
    assert_eq!(lib.instances.len(), 1);
    assert_eq!(lib.instance_scan_warnings().len(), 2);
    for name in [WORLD_STORE, SNAPSHOT_STORE] {
        let path = folder.join(name);
        assert!(!path.join(super::identity::FILE).try_exists()?);
        assert!(check_store(&path).is_err());
        assert!(resolve(root, name).is_err());
        assert!(parent(root, &path).is_err());
    }
    Ok(())
}

#[test]
fn attached_instances_keep_separate_targets() -> Result<()> {
    // 临时库内模拟同名的默认实例和附加实例，不访问玩家当前的库或设置。
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("data");
    let other = temp.path().join("more");
    let first = root.join("instances/demo");
    let second = other.join("demo");
    let pack = super::component_index("1.21.1", "", "")?;
    for path in [&first, &second] {
        fs::create_dir_all(path.join(".minecraft"))?;
        super::stage_mmc(path, "demo", &pack)?;
        // 模拟两个同名实例均已完成首次准备，后续必须各自读取自己的运行清单。
        io::write_json(&path.join("version.json"), &serde_json::json!({
            "id": "1.21.1", "attached": path == &second
        }))?;
    }
    let mut lib = Library::open(root.clone())?;
    let mut folders = lib.folders().clone();
    folders.extra.push(other.clone());
    lib.set_folders(folders.clone())?;
    // 核心路径下次打开时才生效，正在使用的实例不会被换盘。
    assert_eq!(roots(&root).len(), 1);
    drop(lib);
    let mut lib = Library::open(root.clone())?;
    let id = key(&root, &second)?;
    assert_ne!(id, "demo");
    let item = lib.instance(&id).unwrap().clone();
    assert_eq!(item.read_target(&root)?.path, second);
    assert_eq!(lib.instance("demo").unwrap().path, first);
    assert_eq!(lib.instance("demo").unwrap().metadata()?["attached"], false);
    assert_eq!(item.metadata()?["attached"], true);
    // 命名空间与实际父目录必须一致，不能仅按末尾同名目录识别实例。
    let mut wrong = item.clone();
    wrong.id = attached_key(&root.join("instances"), "demo");
    assert!(wrong.metadata().is_err());
    lib.record_play(&item, 37)?;
    assert_eq!(lib.play_seconds("demo"), 0);
    let changed = lib.rename_instance(&item, "changed")?;
    assert_eq!(lib.play_seconds(&changed), 37);
    assert_eq!(resolve(&root, &changed)?, other.join("changed"));
    assert!(first.join("instance.cfg").is_file());
    // 即使名称空间正确，另一启动器更改配置后也不能沿用过期的扫描结果。
    let renamed = lib.instance(&changed).unwrap();
    let cfg = renamed.path.join("instance.cfg");
    crate::mmc::save_instance(&cfg, Some(&fs::read(&cfg)?), "external")?;
    assert!(renamed.metadata().is_err());
    // 只取消关联。再次启动后不可通过历史标识访问外部目录，其原始文件仍然存在。
    folders.extra.clear();
    lib.set_folders(folders)?;
    drop(lib);
    let lib = Library::open(root.clone())?;
    assert!(lib.instance(&changed).is_none());
    assert!(resolve(&root, &changed).is_err());
    assert!(other.join("changed/instance.cfg").is_file());
    Ok(())
}
