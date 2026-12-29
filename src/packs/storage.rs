//! 存储统计按逻辑字节计量。只有 pack-cache 顶层、身份固定且摘要匹配的单个普通文件能加入回收清单。
use super::{files, network};
use crate::{
    io,
    job::Job,
    library::{DirectoryId, Instance, identify_directory},
};
use anyhow::{Context, Result, ensure};
use std::{collections::HashMap, fs, path::Path, time::SystemTime};

// 仅归类实例游戏目录的直接子目录。其余文件记入末项，存档深处的同名目录不会被重复统计。
const FOLDERS: [&str; 8] = [
    "mods",
    "saves",
    "resourcepacks",
    "shaderpacks",
    "screenshots",
    "logs",
    "crash-reports",
    "config",
];
const OTHER: usize = FOLDERS.len();
// 默认快照与异盘实例库中的同卷快照共用存储概览的同一栏。
const SNAPSHOTS: usize = 5;

/// 仅在确认去重后请求目标的写权限。Windows 块克隆本身不会比对内容，
/// 因此必须从复核到提交一直禁止其他写入与改名，不能复用允许共享写入的续传句柄。
pub(crate) fn open_share_target(path: &Path) -> Result<fs::File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        ensure!(
            files::ordinary(&fs::symlink_metadata(path)?, false),
            "去重目标不是本机普通文件。"
        );
        // 只打开既有文件，不创建、不截断。再用实际句柄核实路径和硬链接数。
        let file = fs::File::options()
            .read(true)
            .write(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        verify_archive(&file, path)?;
        Ok(file)
    }
    // Linux 由内核在同一次调用中完成比较和去重，其余系统不授予写权限。
    #[cfg(target_os = "linux")]
    {
        files::open_checked(path, true)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    anyhow::bail!("此平台仅支持分析，无法共享 {}。", path.display())
}

/// 这里仅复用断点校验的元数据检查，不打开新写句柄，也不对文件执行续传。
pub(crate) fn verify_archive(file: &fs::File, path: &Path) -> Result<()> {
    files::verify_partial(file, path)
}

pub(crate) struct Usage {
    pub item: Instance,
    pub total: u64,
    pub parts: [u64; OTHER + 1],
}

impl Usage {
    /// 重新核对实例身份与游戏目录。目录入口只允许打开已知位置，统计结果不授予任何写权限。
    pub fn open(&self, root: &Path, part: usize) -> Result<()> {
        let current = self.item.read_target(root)?;
        ensure!(
            self.item.same_directory(&current) && self.item.game_dir() == current.game_dir(),
            "实例目录已变化，请重新统计。"
        );
        let folder = if let Some(name) = FOLDERS.get(part) {
            crate::game::checked_path(&current.game_dir(), name, true)?
        } else {
            current.path
        };
        let _guard = identify_directory(&folder)?;
        open::that_detached(folder).context("无法打开实例目录。")
    }
}

/// 时间依据文件修改时间，既不推测下载日期，也不把最近启动游戏当作缓存访问记录。
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Scope {
    #[default]
    All,
    Large,
    Month,
    Quarter,
}

struct Candidate {
    name: String,
    size: u64,
    id: files::Identity,
    days: Option<u64>,
}
#[derive(Default)]
pub(crate) struct Report {
    pub bytes: [u64; 7],
    pub free: u64,
    pub skipped: usize,
    pub eligible: u64,
    pub instances: Vec<Usage>,
    folder: Option<DirectoryId>,
    candidates: Vec<Candidate>,
    scope: Scope,
    preview: Vec<usize>,
}
impl Report {
    pub fn count(&self) -> usize {
        self.preview.len()
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// 筛选、显示和最终回收引用同一份扫描快照，不把确认时新出现的文件加入计划。
    pub fn select(&mut self, scope: Scope) {
        self.scope = scope;
        self.preview.clear();
        self.eligible = 0;
        for (index, file) in self.candidates.iter().enumerate() {
            let selected = match scope {
                Scope::All => true,
                Scope::Large => file.size >= 100 * 1024 * 1024,
                Scope::Month => file.days.is_some_and(|days| days >= 30),
                Scope::Quarter => file.days.is_some_and(|days| days >= 90),
            };
            if selected {
                self.preview.push(index);
                self.eligible = self.eligible.saturating_add(file.size);
            }
        }
    }

    pub fn preview(&self, index: usize) -> (&str, u64, Option<u64>) {
        let file = &self.candidates[self.preview[index]];
        (&file.name, file.size, file.days)
    }
}

/// 只读取名称规范的文件，用两次身份检查夹住整个哈希计算，拒绝链接、替换和并发写入。
fn inspect(path: &Path, size: u64, job: &Job) -> Result<Candidate> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("缓存文件名无效。")?;
    files::bits(name)?;
    let id = files::identity(path)?;
    let days = fs::symlink_metadata(path)?
        .modified()
        .ok()
        .and_then(|date| SystemTime::now().duration_since(date).ok())
        .map(|age| age.as_secs() / 86_400);
    ensure!(
        files::matches(path, size, name, job)? && files::identity(path)? == id,
        "缓存内容或身份已变化。"
    );
    Ok(Candidate {
        name: name.into(),
        size,
        id,
        days,
    })
}

pub(crate) fn scan(
    root: &Path,
    java: &Path,
    instances: Vec<Instance>,
    job: &Job,
) -> Result<Report> {
    let mut report = Report {
        free: io::space::available(root)?,
        ..Default::default()
    };
    // 清理权限只交给通过本地目录检查的缓存；其他缓存（目录清单、缩略图）只计量不触碰。
    let cache = root.join("pack-cache");
    if files::local_root(&cache).is_ok() {
        report.folder = identify_directory(&cache).ok().map(|v| v.1);
    }
    // 只为启动器已登记的实例展示明细。扫描到的临时目录仍计入总体积，但不能从界面打开。
    let mut known: HashMap<_, _> = instances
        .into_iter()
        .map(|item| (item.path.clone(), item))
        .collect();
    // 统计登记的主库及附加库，回收权限仍只属于 pack-cache。
    let libraries = crate::library::folders::roots(root)
        .into_iter()
        .map(|path| (0, path));
    let shared = [
        (1, "java"),
        (2, "assets"),
        (2, "libraries"),
        (2, "loader-libraries"),
        (2, "versions"),
        (2, "legacyfix"),
        (3, "pack-cache"),
        (3, "cache"),
        (4, "logs"),
        (SNAPSHOTS, "snapshots"),
        (6, "mod-history"),
    ]
    .into_iter()
    .map(|(category, name)| {
        (
            category,
            if category == 1 {
                java.to_owned()
            } else {
                root.join(name)
            },
        )
    });
    for (category, base) in libraries.chain(shared) {
        if fs::symlink_metadata(&base).is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
        {
            continue;
        }
        // 逐层检查再深入，包含联接点的分支不计入已扫描空间，也绝不作为回收候选。
        // 分类随目录一起入栈，异盘快照的整棵子树只遍历一次，内部日志也不再拆回实例日志栏。
        let mut stack = vec![(base.clone(), category, None::<usize>, OTHER)];
        while let Some((dir, category, instance, part)) = stack.pop() {
            job.check()?;
            if !fs::symlink_metadata(&dir).is_ok_and(|m| files::ordinary(&m, true)) {
                report.skipped += 1;
                continue;
            }
            let Ok(entries) = fs::read_dir(&dir) else {
                report.skipped += 1;
                continue;
            };
            for entry in entries {
                job.check()?;
                let Ok(entry) = entry else {
                    report.skipped += 1;
                    continue;
                };
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    report.skipped += 1;
                    continue;
                };
                if !io::regular(&meta) {
                    report.skipped += 1;
                    continue;
                }
                if meta.is_dir() {
                    // 只认实例库直属的保留目录，并沿用备份中心的冲突检查；存档中的同名目录仍属于实例。
                    if category == 0
                        && dir == base
                        && entry.file_name().eq_ignore_ascii_case(".ko-snapshots")
                        && crate::library::folders::check_store(&path).is_ok()
                    {
                        stack.push((path, SNAPSHOTS, None, OTHER));
                        continue;
                    }
                    if category == 0
                        && dir == base
                        && let Some(item) = known.remove(&path)
                    {
                        let index = report.instances.len();
                        report.instances.push(Usage {
                            item,
                            total: 0,
                            parts: [0; OTHER + 1],
                        });
                        stack.push((path, category, Some(index), OTHER));
                    } else {
                        let section = if let Some(index) = instance
                            && part == OTHER
                            && dir.parent() == Some(report.instances[index].item.path.as_path())
                            && dir == report.instances[index].item.game_dir()
                        {
                            path.file_name()
                                .and_then(|name| name.to_str())
                                .and_then(|name| FOLDERS.iter().position(|folder| *folder == name))
                                .unwrap_or(OTHER)
                        } else {
                            part
                        };
                        stack.push((path, category, instance, section));
                    }
                    continue;
                }
                if !meta.is_file() {
                    continue;
                }
                if let Some(index) = instance {
                    let usage = &mut report.instances[index];
                    usage.total = usage.total.saturating_add(meta.len());
                    usage.parts[part] = usage.parts[part].saturating_add(meta.len());
                }
                // 实例日志独立列出，快照中的副本全部归入快照，避免重复计数。
                let index = if category == 0
                    && path
                        .strip_prefix(&base)?
                        .components()
                        .nth(2)
                        .is_some_and(|part| {
                            matches!(part.as_os_str().to_str(), Some("logs" | "crash-reports"))
                        }) {
                    4
                } else {
                    category
                };
                report.bytes[index] = report.bytes[index].saturating_add(meta.len());
                if report.folder.is_some()
                    && dir == cache
                    && let Ok(item) = inspect(&path, meta.len(), job)
                {
                    report.candidates.push(item);
                }
            }
        }
    }
    job.check()?;
    report
        .instances
        .sort_by_key(|item| std::cmp::Reverse(item.total));
    report
        .candidates
        .sort_by_key(|file| std::cmp::Reverse(file.size));
    report.select(Scope::All);
    Ok(report)
}

/// 确认后不再枚举目录，任何新文件均不属于本次授权。仅调用系统回收站，无永久删除分支。
pub(crate) fn recycle(root: &Path, report: Report, job: &Job) -> Result<usize> {
    let folder = root.join("pack-cache");
    files::local_root(&folder)?;
    let (_root_guard, _) = identify_directory(root)?;
    let (_guard, key) = identify_directory(&folder)?;
    ensure!(report.folder == Some(key), "缓存目录已变化，请重新扫描。");
    let total = report.count();
    job.commit()?;
    for (index, position) in report.preview.into_iter().enumerate() {
        let entry = &report.candidates[position];
        job.progress("正在复核并回收缓存", index, total);
        let path = folder.join(&entry.name);
        // 共用下载器的单文件占用锁，外部修改则立即停下并报告已完成的数量。
        let _reservation = network::reserve_download(&path, job)?;
        ensure!(
            inspect(&path, entry.size, job)?.id == entry.id
                && identify_directory(&folder)?.1 == key,
            "缓存已变化，已回收 {index} 项，请重新扫描。"
        );
        io::recycle(&path).with_context(|| format!("已回收 {index} 项。"))?;
    }
    Ok(total)
}

#[test]
fn storage_counts_library_snapshots_once() -> Result<()> {
    // 只在临时库复现异盘更新后的目录布局，不需要第二块磁盘或真实实例。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    for (relative, content) in [
        ("snapshots/ko-default/snapshot.json", "ab"),
        ("instances/.ko-snapshots/ko-update/instance/.minecraft/mods/mod.jar", "abc"),
        ("instances/.ko-snapshots/ko-update/logs/latest.log", "abcd"),
        ("instances/current/.minecraft/saves/.ko-snapshots/data", "abcde"),
    ] {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, content)?;
    }
    // 默认与同卷快照合并；只有实例内部同名目录计入实例，快照副本不得单列为日志或回收候选。
    let job = Job::new(&egui::Context::default(), "统计同卷快照");
    let report = scan(root, &root.join("java"), Vec::new(), &job)?;
    assert_eq!(report.bytes, [5, 0, 0, 0, 0, 9, 0]);
    assert_eq!(report.count(), 0);
    Ok(())
}

#[test]
fn storage_only_verifies_top_level_hashes() -> Result<()> {
    // 临时根目录只演练清单和二次核验，不实际调用系统回收站。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let cache = root.join("pack-cache");
    fs::create_dir_all(cache.join("other"))?;
    let hash = "a9993e364706816aba3e25717850c26c9cd0d89d";
    fs::write(cache.join(hash), b"abc")?;
    fs::write(cache.join("other").join(hash), b"abc")?;
    fs::write(cache.join("0".repeat(40)), b"abc")?;
    let instance = root.join("instances/a");
    let logs = instance.join(".minecraft/logs");
    fs::create_dir_all(&logs)?;
    fs::write(logs.join("latest.log"), b"test")?;
    // 同名嵌套目录归入上层存档；即使文件名是有效摘要，也不属于缓存回收候选。
    let nested = instance.join(".minecraft/saves/demo/mods");
    fs::create_dir_all(&nested)?;
    fs::write(nested.join(hash), b"abc")?;
    // 与已安装实例一致，先写入本机版本清单，再发布组件索引。
    io::write_json(&instance.join("version.json"), &serde_json::json!({"id":"1.21.1"}))?;
    crate::library::stage_instance(&instance, "空间统计", "1.21.1")?;
    let item = Instance::load(instance)?;
    let job = Job::new(&egui::Context::default(), "核验缓存");
    let mut report = scan(root, &root.join("java"), vec![item], &job)?;
    let usage = &report.instances[0];
    assert_eq!(&usage.parts[..8], &[0, 3, 0, 0, 0, 4, 0, 0]);
    assert_eq!(usage.total, report.bytes[0] + report.bytes[4]);
    assert_eq!(
        (
            report.count(),
            report.eligible,
            report.bytes[3],
            report.bytes[4]
        ),
        (1, 3, 9, 4)
    );
    // 切换筛选不能让任何摘要不匹配的文件重新进入回收清单。
    report.select(Scope::Large);
    assert_eq!((report.count(), report.eligible), (0, 0));
    report.select(Scope::All);
    assert_eq!(report.preview(0).0, hash);
    fs::write(cache.join(hash), b"xyz")?;
    assert!(inspect(&cache.join(hash), 3, &job).is_err());
    Ok(())
}
