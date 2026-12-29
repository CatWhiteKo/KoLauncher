//! 后台任务只持有数据根目录。实例、受管 Java 和衣柜在启动时绑定，避免中途切换写入目标。
use super::{Library, directory, instance_id};
use crate::{game, io, java, job::Job, packs};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{LazyLock, RwLock},
};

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
            if path != &root.join("instances") || !self.instances.as_os_str().is_empty() {
                ensure!(
                    path.is_absolute() && path.parent().is_some(),
                    "请选择本机目录。"
                );
                if selected(path) || path.try_exists()? {
                    packs::check_local(path)?;
                    ensure!(
                        !path.join("mmc-pack.json").exists(),
                        "请选择包含多个实例的上级目录。"
                    );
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
        ensure!(directory(&folder), "实例库不允许使用目录联接。");
    } else {
        packs::check_local(&folder).context("无法访问自定义实例目录。")?;
    }
    Ok(folder)
}

/// 从被允许的根重新验证实际路径。外部任务不能自行把任意路径当作实例根。
pub(crate) fn parent<'a>(root: &Path, path: &'a Path) -> Result<&'a Path> {
    let folder = path.parent().context("实例目录没有上级目录。")?;
    ensure!(
        roots(root).iter().any(|dir| dir == folder),
        "实例不属于当前实例库。"
    );
    if folder != root.join("instances") {
        packs::check_local(folder)?;
    } else {
        ensure!(directory(folder), "实例根目录无效。");
    }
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
