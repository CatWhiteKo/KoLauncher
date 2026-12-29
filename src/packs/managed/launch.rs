//! 启动诊断只比较启用的顶层 JAR。这里不解析归档、安装来源或依赖，也不提供写操作的凭据。
use super::{files, guarded_dirs, jar_name};
use crate::{
    io,
    io::physical::{Physical, physical},
    job::Job,
    library::{DirectoryId, Instance},
    mmc::Digest,
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

// 只保留最近几套整合包的轻量摘要。超出上限的文件仍参与本次诊断，下次重新计算。
const MAX_INSTANCES: usize = 4;
const MAX_JARS: usize = 4096;
static RECENT: Mutex<VecDeque<Cached>> = Mutex::new(VecDeque::new());

struct Cached {
    path: PathBuf,
    uuid: String,
    directories: Vec<DirectoryId>,
    jars: Arc<HashMap<String, Summary>>,
}

struct Summary {
    stamp: Stamp,
    sha1: String,
}

#[derive(PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    physical: Option<Physical>,
}

impl Stamp {
    fn read(file: &File) -> Result<Self> {
        let meta = file.metadata()?;
        #[cfg(windows)]
        let identity = physical(file);
        #[cfg(unix)]
        let identity = physical(&meta);
        Self::from_meta(&meta, identity)
    }

    fn from_meta(meta: &fs::Metadata, physical: Option<Physical>) -> Result<Self> {
        ensure!(files::ordinary(meta, false), "模组不是普通文件或含链接。");
        ensure!(meta.len() <= files::MAX_FILE, "单个模组超过 2 GiB。");
        Ok(Self {
            size: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
            physical,
        })
    }

    /// 复核较早完成的文件时只查当前路径的属性。原始内容仍只允许从 files::open 验证的句柄读取。
    fn recheck(&self, path: &Path) -> Result<bool> {
        #[cfg(unix)]
        {
            // 不跟随末尾链接；一次 lstat 就能同时检查普通文件、硬链接数、inode 和 ctime。
            let meta = fs::symlink_metadata(path)?;
            Ok(Self::from_meta(&meta, physical(&meta))? == *self)
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
            };
            // 目录枚举不提供完整编号及 ChangeTime。只申请属性访问权，直接检查重解析点自身。
            // 不支持物理编号的卷仍走标准打开流程，以保留路径和硬链接校验。
            let file = if self.physical.is_some() {
                File::options()
                    .access_mode(FILE_READ_ATTRIBUTES)
                    .share_mode(FILE_SHARE_READ)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(path)?
            } else {
                files::open(path)?
            };
            Ok(Self::read(&file)? == *self)
        }
    }

    fn reusable(&self, started: SystemTime) -> bool {
        // 模组诊断和降级保护都要求文件系统提供可信的物理身份及细粒度变更时间。
        self.modified.is_some() && self.physical.as_ref().is_some_and(|info| info.reusable(started))
    }
}

/// 每次都从磁盘确定启用集合，不能从上次清单推断哪些文件仍在或已经改了后缀。
fn enabled_names(mods: &Path, job: &Job) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(mods).context("无法打开实例模组目录。")? {
        job.check()?;
        let entry = entry?;
        let name = entry.file_name();
        if !Path::new(&name)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("jar"))
            || !files::ordinary(&entry.metadata()?, false)
        {
            continue;
        }
        let name = name.to_str().context("模组文件名不是有效的 Unicode。")?;
        if jar_name(name).is_some_and(|(_, enabled)| enabled) {
            names.push(name.to_owned());
        }
    }
    // 文件系统枚举顺序并不固定。排序后才能区分单纯的顺序变化与扫描期间增删、启停。
    names.sort_unstable();
    ensure!(
        names.windows(2).all(|pair| pair[0] != pair[1]),
        "模组目录在枚举期间发生变化。"
    );
    Ok(names)
}

fn summarize(path: &Path, previous: Option<&Summary>, job: &Job) -> Result<Summary> {
    // 复用摘要也必须先打开当前普通文件，不能只按路径和长度命中已被替换的 JAR。
    let mut file = files::open(path)?;
    let stamp = Stamp::read(&file)?;
    if let Some(previous) = previous.filter(|entry| entry.stamp == stamp) {
        return Ok(Summary {
            stamp,
            sha1: previous.sha1.clone(),
        });
    }

    // 只读一次原始字节。沿用分块取消和严格长度检查，不打开 ZIP，更不递归读取嵌套模组。
    let mut digest = Digest::new(160)?;
    files::stream(&mut file, stamp.size, job, |block| {
        digest.update(block);
        Ok(())
    })?;
    ensure!(Stamp::read(&file)? == stamp, "模组在计算摘要期间发生变化。");
    Ok(Summary {
        stamp,
        sha1: digest.finish(),
    })
}

pub(crate) fn launch_inventory(
    root: &Path,
    item: &Instance,
    job: &Job,
) -> Result<BTreeMap<String, String>> {
    job.check()?;
    // 先逐级固定所属库、实例、游戏目录和 mods；再核对实例的 UUID、实际目录及 MMC 配置。
    let target = item.target();
    let location = guarded_dirs(root, &target)?;
    ensure!(
        !item.sleeping() && item.read_target(root)? == *item,
        "启动诊断的实例已变化或已休眠。"
    );
    // 首次运行可能连游戏目录都还没有。只有明确不存在才是空清单，权限错误和链接必须上报。
    let Some(mods) = location.mods.as_deref() else {
        // 只有两次观察都确认同一级目录缺失时，才提交空表。不能漏掉此时刚发布的模组目录。
        ensure!(
            guarded_dirs(root, &target)?.ids == location.ids,
            "实例目录在启动检查期间发生变化。"
        );
        job.check()?;
        RECENT
            .lock()
            .expect("模组诊断缓存锁异常")
            .retain(|row| row.path != item.path);
        return Ok(BTreeMap::new());
    };

    // 所有文件共享这一份目录身份。只在取出不可变快照时持锁，校验期间不阻塞其他实例。
    let started = SystemTime::now();
    let previous = RECENT
        .lock()
        .expect("模组诊断缓存锁异常")
        .iter()
        .find(|row| {
            row.path == item.path && row.uuid == item.uuid && row.directories == location.ids
        })
        .map(|row| Arc::clone(&row.jars));
    let names = enabled_names(mods, job)?;
    let summaries = io::check_files(&names, "读取实例模组", job, |name| {
        let cached = previous.as_ref().and_then(|jars| jars.get(name));
        summarize(&mods.join(name), cached, job).with_context(|| format!("无法核验模组 {name}。"))
    })?;

    // 较早完成的文件可能在其他模组仍在计算时被改写。重查名称和物理属性，不重复读取内容。
    let mut enabled = BTreeMap::new();
    let mut reusable = HashMap::new();
    for (name, summary) in names.iter().zip(summaries) {
        job.check()?;
        ensure!(
            summary.stamp.recheck(&mods.join(name))?,
            "模组 {name} 在启动检查期间发生变化。"
        );
        enabled.insert(name.clone(), summary.sha1.clone());
        if reusable.len() < MAX_JARS && summary.stamp.reusable(started) {
            reusable.insert(name.clone(), summary);
        }
    }
    // 扫描中目录消失、被替换或组件变动均不能提交部分结果，也不能以零模组覆盖原有诊断基线。
    ensure!(
        enabled_names(mods, job)? == names,
        "启用的模组在启动检查期间发生变化。"
    );
    ensure!(
        guarded_dirs(root, &target)?.ids == location.ids && item.read_target(root)? == *item,
        "启动诊断的实例或目录已变化。"
    );
    job.check()?;
    let mut recent = RECENT.lock().expect("模组诊断缓存锁异常");
    recent.retain(|row| row.path != item.path);
    if !reusable.is_empty() {
        recent.push_front(Cached {
            path: item.path.clone(),
            uuid: item.uuid.clone(),
            directories: location.ids,
            jars: Arc::new(reusable),
        });
        recent.truncate(MAX_INSTANCES);
    }
    Ok(enabled)
}
