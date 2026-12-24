//! 只跟踪实例库的直接子目录及 MMC 入口。存档、日志、模组和下载暂存区都不参与轮询。
use super::{Instance, Library, directory, folders};
use crate::{io, job::Task};
use anyhow::{Result, ensure};
use std::{
    collections::BTreeMap,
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
    fn read(path: &Path) -> Option<Self> {
        // 文件可能正在复制或已经被移走。下一次检查仍会重新读取它的大小和修改时间。
        let meta = fs::symlink_metadata(path).ok()?;
        (meta.is_file() && io::regular(&meta)).then(|| Self {
            size: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
        })
    }
}

// 同一父目录下按路径排列即为按实例标识排列，文件系统的枚举顺序变化不会触发刷新。
// 只比较两种游戏目录的存在性。外部复制可能先写完清单再创建 minecraft，
// 游戏运行时频繁更新的日志和存档不应触发重新扫描或让详情页失去选择。
type Files = BTreeMap<PathBuf, ([Stamp; 2], [bool; 2], Option<Stamp>, Option<Stamp>)>;

fn inspect(root: &Path) -> Result<Files> {
    let mut files = Files::new();
    for dir in folders::roots(root) {
        // 只展开已登记的目录，磁盘离线不能导致其他库的扫描结果丢失。
        if dir != root.join("instances") && crate::packs::check_local(&dir).is_err() {
            continue;
        }
        inspect_folder(&dir, &mut files)?;
    }
    Ok(files)
}

fn inspect_folder(dir: &Path, files: &mut Files) -> Result<()> {
    // 首次安装前目录可以不存在，整个目录被移走时也应立即回到空库。
    let meta = match fs::symlink_metadata(&dir) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    ensure!(meta.is_dir() && io::regular(&meta), "实例根目录无效。");
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        // 安装发布或移走实例时，刚枚举到的目录可能已不在原处。
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if !meta.is_dir() || !io::regular(&meta) {
            continue;
        }
        // 两份入口文件都到位才交给 MMC 校验，避免把正在复制的空目录展示成实例。
        let path = entry.path();
        if let Some(pack) = Stamp::read(&path.join("mmc-pack.json"))
            && let Some(config) = Stamp::read(&path.join("instance.cfg"))
        {
            let folders = [".minecraft", "minecraft"].map(|name| directory(&path.join(name)));
            // 只增加一个小文件的属性检查，替换身份或删除标识也需要及时重新核对实例。
            let marker = Stamp::read(&path.join(super::identity::FILE));
            // 只轮询小清单。实际压缩内容在休眠和唤醒任务里流式校验。
            let sleep = Stamp::read(&path.join(super::hibernate::HOME).join("info.json"));
            files.insert(path, ([pack, config], folders, marker, sleep));
        }
    }
    Ok(())
}

fn load(root: &Path, files: &Files) -> Vec<Instance> {
    // 手动刷新与后台更新共用同一套入口校验。解析期间目录被替换时不跟随新的目录联接。
    files
        .keys()
        .filter(|path| directory(path))
        .filter_map(|path| match Instance::load(path.clone()) {
            Ok(mut instance) => {
                // 同名的外部实例使用带目录命名空间的标识，显示名称仍来自 MMC。
                instance.id = folders::key(root, path).ok()?;
                Some(instance)
            }
            Err(error) => {
                eprintln!("略过无效实例，{error:#}");
                None
            }
        })
        .collect()
}

#[derive(Default)]
pub(super) struct Index {
    files: Files,
    revision: u64,
    pending: Option<Task<(Files, Vec<Instance>)>>,
}

impl Index {
    pub(super) fn forget(&mut self, path: &Path) {
        // 回收站已确认移动。丢弃移动前的在途结果，防止下一帧把实例加回来。
        self.pending = None;
        self.files.remove(path);
    }
}

impl Library {
    /// 刷新时使侧栏重新检查自定义图标，无需每次绘制都访问磁盘。
    pub(crate) fn icon_revision(&self) -> u64 {
        self.index.revision
    }

    pub fn scan(&mut self) -> Result<()> {
        // 安装、导入、改名和手动刷新立即读取最新目录，同时废弃旧快照上的后台任务。
        let files = inspect(&self.root)?;
        let mut instances = load(&self.root, &files);
        self.bind_identities(&mut instances)?;
        self.instances = instances;
        self.index = Index {
            files,
            revision: self.index.revision.wrapping_add(1),
            pending: None,
        };
        Ok(())
    }

    pub fn poll_instances(&mut self, ctx: &egui::Context) -> bool {
        // 只在主线程一次性交换完整列表。后台任务结束时会唤醒闲置窗口，无需定时重绘。
        let mut changed = false;
        if let Some(result) = Task::take(&mut self.index.pending) {
            match result {
                Ok((files, mut instances)) => {
                    // 配置与实例列表同时发布；磁盘状态变化时丢弃旧扫描结果，下一次轮询重新核对。
                    if let Err(error) = self.bind_identities(&mut instances) {
                        eprintln!("无法更新实例身份，{error:#}");
                        return false;
                    }
                    changed = self.instances != instances;
                    self.instances = instances;
                    self.index.files = files;
                    self.index.revision = self.index.revision.wrapping_add(1);
                }
                Err(error) => eprintln!("检查实例目录的任务异常结束，{error:#}"),
            }
        }
        if self.index.pending.is_none() {
            let root = self.root.clone();
            let previous = self.index.files.clone();
            self.index.pending = Some(Task::start(ctx, "检查实例目录", move |job| {
                let mut failed = false;
                loop {
                    std::thread::sleep(Duration::from_millis(500));
                    job.check()?;
                    // 平时只读取文件属性，目录发生变化时才解析组件和名称。
                    let files = match inspect(&root) {
                        Ok(files) => files,
                        Err(error) => {
                            // 目录暂时不可读时保留原列表。同一次故障只记录一次，后台继续等待恢复。
                            if !failed {
                                eprintln!("暂时无法检查实例目录，{error:#}");
                            }
                            failed = true;
                            continue;
                        }
                    };
                    failed = false;
                    if files != previous {
                        job.check()?;
                        let instances = load(&root, &files);
                        return Ok((files, instances));
                    }
                }
            }));
        }
        changed
    }
}
