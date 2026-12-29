//! 只跟踪实例库的直接子目录及 MMC 入口。存档、日志、模组和下载暂存区都不参与轮询。
use super::{Instance, Library, directory, folders};
use crate::{io, job::Task};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

#[derive(Clone, PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
}

impl Stamp {
    fn read(path: &Path) -> Result<Option<Self>> {
        // 文件可能正在复制或已经被移走。下一次检查仍会重新读取它的大小和修改时间。
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("无法检查 {}。", path.display()));
            }
        };
        ensure!(
            meta.is_file() && io::regular(&meta),
            "不是普通文件：{}。",
            path.display()
        );
        Ok(Some(Self {
            size: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
        }))
    }
}

// 同一父目录下按路径排列即为按实例标识排列，文件系统的枚举顺序变化不会触发刷新。
// 只比较两种游戏目录的存在性。外部复制可能先写完清单再创建 minecraft，
// 游戏运行时频繁更新的日志和存档不应触发重新扫描或让详情页失去选择。
type EntryStamp = ([Stamp; 2], [bool; 2], Option<Stamp>, Option<Stamp>);

#[derive(Clone, Default, PartialEq, Eq)]
struct Files {
    entries: BTreeMap<PathBuf, EntryStamp>,
    // 只有轮询本身可观察到的错误参与比较；顺序稳定，权限恢复或重新挂载空库也能清除提示。
    warnings: BTreeSet<String>,
}

fn inspect(root: &Path) -> Files {
    let mut files = Files::default();
    for dir in folders::roots(root) {
        // 在枚举前重新识别备份结构，旧配置或重连的磁盘也不能暴露快照中的 instance/。
        let entries = match folders::read_root(root, &dir) {
            Ok(Some(entries)) => entries,
            Ok(None) => continue,
            Err(error) => {
                files.warnings.insert(folders::scan_warning(&dir, error));
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    files.warnings.insert(folders::scan_warning(&dir, error));
                    continue;
                }
            };
            let path = entry.path();
            match inspect_entry(&entry, &path) {
                Ok(Some(stamp)) => {
                    files.entries.insert(path, stamp);
                }
                Ok(None) => (),
                Err(error) => {
                    files.warnings.insert(folders::scan_warning(&path, error));
                }
            }
        }
    }
    files
}

fn inspect_entry(entry: &fs::DirEntry, path: &Path) -> Result<Option<EntryStamp>> {
    if !folders::instance_directory(entry, path)? {
        return Ok(None);
    }
    // 两份入口文件都到位才交给 MMC 校验，避免把正在复制的空目录展示成实例。
    let Some(pack) = Stamp::read(&path.join("mmc-pack.json"))? else {
        return Ok(None);
    };
    let Some(config) = Stamp::read(&path.join("instance.cfg"))? else {
        return Ok(None);
    };
    let games = [".minecraft", "minecraft"].map(|name| directory(&path.join(name)));
    let marker = Stamp::read(&path.join(super::identity::FILE))?;
    // 休眠包损坏时仍须保留实例入口，由休眠模块显示损坏状态，不能当成身份登记失败。
    let home = path.join(super::hibernate::HOME);
    let sleep = if directory(&home) {
        Stamp::read(&home.join("info.json")).ok().flatten()
    } else {
        None
    };
    Ok(Some(([pack, config], games, marker, sleep)))
}

struct Scan {
    files: Files,
    instances: Vec<Instance>,
    warnings: Vec<String>,
}

fn load(root: &Path, files: Files) -> Scan {
    let mut warnings: Vec<_> = files.warnings.iter().cloned().collect();
    let mut instances = Vec::new();
    for path in files.entries.keys() {
        // 先核对当前父目录与实际路径，再读取入口。解析异常只排除当前实例，不丢弃同库其他项。
        let result = folders::key(root, path).and_then(|id| {
            ensure!(directory(path), "实例目录已移走或不是普通目录。");
            let mut instance = Instance::load(path.clone())?;
            instance.id = id;
            Ok(instance)
        });
        match result {
            Ok(instance) => instances.push(instance),
            Err(error) => warnings.push(folders::scan_warning(path, error)),
        }
    }
    Scan {
        files,
        instances,
        warnings,
    }
}

#[derive(Default)]
pub(super) struct Index {
    files: Files,
    revision: u64,
    warnings: Vec<String>,
    pending: Option<Task<Scan>>,
}

impl Index {
    pub(super) fn forget(&mut self, path: &Path) {
        // 回收站已确认移动。丢弃移动前的在途结果，防止下一帧把实例加回来。
        self.pending = None;
        self.files.entries.remove(path);
    }
}

impl Library {
    /// 刷新时使侧栏重新检查自定义图标，无需每次绘制都访问磁盘。
    pub(crate) fn icon_revision(&self) -> u64 {
        self.index.revision
    }

    /// 只展示最近一次已发布扫描的结果。失败项不写回目录配置，仍可在设置中取消关联。
    pub(crate) fn instance_scan_warnings(&self) -> &[String] {
        &self.index.warnings
    }

    fn apply_scan(&mut self, mut scan: Scan) -> Result<bool> {
        // 身份索引或全局配置写入失败仍需整体报错，不能发布与偏好表不一致的半份结果。
        self.bind_identities(&mut scan.instances, &mut scan.warnings)?;
        if scan.warnings != self.index.warnings {
            for warning in &scan.warnings {
                eprintln!("实例扫描已跳过 {warning}");
            }
        }
        let changed = self.instances != scan.instances;
        self.instances = scan.instances;
        self.index = Index {
            files: scan.files,
            warnings: scan.warnings,
            revision: self.index.revision.wrapping_add(1),
            pending: None,
        };
        Ok(changed)
    }

    pub fn scan(&mut self) -> Result<()> {
        // 安装、导入、改名和手动刷新立即重试全部目录，同时废弃旧快照上的后台任务。
        let scan = load(&self.root, inspect(&self.root));
        self.apply_scan(scan)?;
        Ok(())
    }

    pub fn poll_instances(&mut self, ctx: &egui::Context) -> bool {
        // 只在主线程一次性交换完整列表。后台任务结束时会唤醒闲置窗口，无需定时重绘。
        let mut changed = false;
        if let Some(result) = Task::take(&mut self.index.pending) {
            match result.and_then(|scan| self.apply_scan(scan)) {
                Ok(updated) => changed = updated,
                Err(error) => eprintln!("无法更新实例列表，{error:#}"),
            }
        }
        if self.index.pending.is_none() {
            let root = self.root.clone();
            let previous = self.index.files.clone();
            self.index.pending = Some(Task::start(ctx, "检查实例目录", move |job| {
                loop {
                    std::thread::sleep(Duration::from_millis(500));
                    job.check()?;
                    // 平时只读取文件属性，目录发生变化时才解析组件和名称。
                    let files = inspect(&root);
                    if files != previous {
                        job.check()?;
                        return Ok(load(&root, files));
                    }
                }
            }));
        }
        changed
    }
}

#[test]
fn registration_failure_is_local_and_retryable() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let folder = root.join("instances");
    let original = folder.join("original");
    let pack = super::component_index("1.21.1", "", "")?;
    fs::create_dir_all(original.join(".minecraft"))?;
    let item = super::stage_mmc(&original, "original", &pack)?;
    let mut lib = Library::open(root.to_owned())?;
    lib.record_play(&item, 37)?;

    // 一个未登记实例和一个排序在原件之前的重复副本，分别需要首次写入和换号。
    let fresh = folder.join("fresh");
    let copy = folder.join("copy");
    for path in [&fresh, &copy] {
        fs::create_dir_all(path.join(".minecraft"))?;
        io::write_json(&path.join("mmc-pack.json"), &pack)?;
        crate::mmc::save_instance(&path.join("instance.cfg"), None, "demo")?;
    }
    fs::write(copy.join(super::identity::FILE), &item.uuid)?;
    let scan = load(root, inspect(root));
    assert_eq!(scan.instances.len(), 3);
    // 在枚举与登记之间移走目录，跨平台稳定触发单项失败，不依赖管理员能否绕过只读权限。
    fs::rename(&fresh, root.join("fresh"))?;
    fs::rename(&copy, root.join("copy"))?;
    lib.apply_scan(scan)?;
    assert_eq!(lib.instances.len(), 1);
    assert_eq!(lib.instance("original").unwrap().uuid, item.uuid);
    assert_eq!(lib.play_seconds("original"), 37);
    for path in [&fresh, &copy] {
        assert!(lib.instance_scan_warnings().iter().any(|warning| {
            warning.contains(&path.display().to_string())
        }));
    }

    // F5 重新读取已恢复的目录，只给副本和新实例发放各自的身份，并清除上一次的诊断。
    fs::rename(root.join("fresh"), &fresh)?;
    fs::rename(root.join("copy"), &copy)?;
    lib.scan()?;
    assert!(lib.instance_scan_warnings().is_empty());
    assert_eq!(lib.instances.len(), 3);
    assert_eq!(lib.instance("original").unwrap().uuid, item.uuid);
    assert_ne!(lib.instance("copy").unwrap().uuid, item.uuid);
    assert!(super::identity::valid(&lib.instance("fresh").unwrap().uuid));
    assert_eq!(lib.play_seconds("copy"), 0);
    Ok(())
}
