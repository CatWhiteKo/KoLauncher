//! 扫描只读，执行只接收界面确认的清单。文件名用于显示，绝不以文件名判定内容相同。
use crate::{
    game::checked_path,
    job::Job,
    library::{DirectoryId, Instance, identify_directory},
    packs::{check_local, open_local, storage},
};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[cfg(target_os = "linux")]
use super::linux as native;
#[cfg(windows)]
use super::windows as native;

type Digest256 = [u8; 32];

/// 只接纳三个游戏目录顶层的归档文件，连同停用的归档一起统计。目录资源包不递归展开，
/// 防止把其中的脚本、配置或玩家编辑的单个文件误当成启动器可管理的游戏归档。
struct Archive {
    instance: usize,
    game: DirectoryId,
    folder: DirectoryId,
    path: PathBuf,
    bytes: u64,
}

/// 扫描签名与真实打开的文件绑定，提交时同时复核卷、文件编号、时间、大小和摘要。
#[derive(PartialEq, Eq)]
struct Stamp {
    key: (u64, u128),
    modified: SystemTime,
    readonly: bool,
    unit: u64,
}

pub(super) struct Entry {
    archive: Archive,
    stamp: Stamp,
    // 仅有可写且同卷的目标才指向本组中一个已排序的来源。其他文件只参与分析。
    pub(super) source: Option<usize>,
}

impl Entry {
    pub(super) fn path(&self) -> &Path {
        &self.archive.path
    }

    pub(super) fn owner(&self) -> usize {
        self.archive.instance
    }

    // 只计算能完整共享的整块。即便文件系统允许共享文件尾部，也不扩展文件来凑整。
    fn aligned(&self) -> u64 {
        let bytes = self.archive.bytes;
        let unit = self.stamp.unit;
        if unit == 0 { 0 } else { bytes - bytes % unit }
    }
}

pub(super) struct Group {
    digest: Digest256,
    pub(super) entries: Vec<Entry>,
    pub(super) selected: bool,
    pub(super) targets: usize,
    pub(super) savings: u64,
    pub(super) extra: u64,
}

pub(super) struct Plan {
    pub(super) root: PathBuf,
    pub(super) instances: Vec<Instance>,
    pub(super) groups: Vec<Group>,
    pub(super) skipped: usize,
    pub(super) extra: u64,
}

impl Archive {
    /// 在同一组目录句柄仍然有效时打开归档。扫描时记录的游戏目录和分类目录都必须未变。
    fn open(&self, item: &Instance, target: bool) -> Result<File> {
        let parent = self.path.parent().context("归档目录无效。")?;
        let (_game, game) = identify_directory(&item.game_dir())?;
        let (_parent, folder) = identify_directory(parent)?;
        ensure!(
            game == self.game && folder == self.folder,
            "归档目录已变化。"
        );
        if target {
            storage::open_share_target(&self.path)
        } else {
            open_local(&self.path)
        }
    }

    /// 仅从已验证的文件句柄提取身份，拒绝边读边改、路径替换和新增的硬链接。
    fn stamp(&self, file: &File) -> Result<Stamp> {
        storage::verify_archive(file, &self.path)?;
        let meta = file.metadata()?;
        ensure!(meta.len() == self.bytes, "归档大小已变化。");
        #[cfg(windows)]
        let key = native::identity(file)?;
        #[cfg(unix)]
        let key = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), u128::from(meta.ino()))
        };
        ensure!(key.1 != 0, "无法验证归档文件编号。");
        // 不支持原地共享的系统，包括 macOS，仅在扫描清单中展示实际重复量。
        #[cfg(any(windows, target_os = "linux"))]
        let unit = native::unit(file, &self.path).unwrap_or(0);
        #[cfg(not(any(windows, target_os = "linux")))]
        let unit = 0;
        Ok(Stamp {
            key,
            modified: meta.modified()?,
            readonly: meta.permissions().readonly(),
            unit,
        })
    }

    /// 哈希只用于构造预览。分块读取并限制到初始长度，附加写入或截断都使本项失效。
    fn inspect(self, item: &Instance, buffer: &mut [u8], job: &Job) -> Result<(Digest256, Entry)> {
        let mut file = self.open(item, false)?;
        let stamp = self.stamp(&file)?;
        let mut hash = Sha256::new();
        let mut remaining = self.bytes;
        while remaining != 0 {
            job.check()?;
            let n = remaining.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..n])?;
            hash.update(&buffer[..n]);
            remaining -= n as u64;
        }
        ensure!(stamp == self.stamp(&file)?, "读取时归档发生变化。");
        Ok((
            hash.finalize().into(),
            Entry {
                archive: self,
                stamp,
                source: None,
            },
        ))
    }
}

/// 先按文件大小分桶。每个名称都来自枚举结果并通过游戏路径校验，不信任文件扩展名以外的路径信息。
fn collect(
    root: &Path,
    item: &Instance,
    instance: usize,
    by_size: &mut BTreeMap<u64, Vec<Archive>>,
    skipped: &mut usize,
    job: &Job,
) -> Result<()> {
    check_local(&item.path)?;
    let _guard = item.cover_guard()?;
    ensure!(item.read_target(root)? == *item, "实例已发生变化。");
    let base = item.game_dir();
    // 缺失目录属于正常情况。只查询目录项本身，不能为检查存在性而先解引用外部链接。
    if fs::symlink_metadata(&base).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        return Ok(());
    }
    let (_game, game) = identify_directory(&base)?;
    for name in ["mods", "resourcepacks", "shaderpacks"] {
        job.check()?;
        let dir = base.join(name);
        if fs::symlink_metadata(&dir).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            continue;
        }
        if check_local(&dir).is_err() {
            *skipped += 1;
            continue;
        }
        let Ok((_parent, folder)) = identify_directory(&dir) else {
            *skipped += 1;
            continue;
        };
        let Ok(children) = fs::read_dir(&dir) else {
            *skipped += 1;
            continue;
        };
        for entry in children {
            job.check()?;
            let Ok(entry) = entry else {
                *skipped += 1;
                continue;
            };
            let filename = entry.file_name();
            let Some(filename) = filename.to_str() else {
                *skipped += 1;
                continue;
            };
            let lower = filename.to_ascii_lowercase();
            let enabled_name = lower.strip_suffix(".disabled").unwrap_or(&lower);
            if !enabled_name.ends_with(if name == "mods" { ".jar" } else { ".zip" }) {
                continue;
            }
            let Ok(path) = checked_path(&dir, filename, false) else {
                *skipped += 1;
                continue;
            };
            let Ok(meta) = fs::symlink_metadata(&path) else {
                *skipped += 1;
                continue;
            };
            let bytes = meta.len();
            if bytes > 0 && meta.is_file() && crate::io::regular(&meta) {
                by_size.entry(bytes).or_default().push(Archive {
                    instance,
                    game,
                    folder,
                    path,
                    bytes,
                });
            }
        }
    }
    Ok(())
}

pub(super) fn scan(root: PathBuf, instances: Vec<Instance>, job: &Job) -> Result<Plan> {
    let mut by_size = BTreeMap::new();
    let mut skipped = 0;
    for (index, item) in instances.iter().enumerate() {
        job.progress("检查归档目录", index, instances.len());
        if let Err(error) = collect(&root, item, index, &mut by_size, &mut skipped, job) {
            job.check()?;
            eprintln!("跳过实例 {} 的重复分析：{error:#}", item.path.display());
            skipped += 1;
        }
    }

    // 大小唯一的归档无需打开。缓冲区由后台线程复用，不把大型资源包整体载入内存。
    by_size.retain(|_, bucket| bucket.len() > 1);
    let total = by_size.values().map(Vec::len).sum();
    let mut seen = HashSet::new();
    let mut groups = Vec::new();
    let mut buffer = vec![0; 256 * 1024];
    let mut done = 0;
    for (bytes, bucket) in by_size {
        let mut hashes = BTreeMap::<Digest256, Vec<Entry>>::new();
        for archive in bucket {
            job.check()?;
            job.progress("核对重复归档", done, total);
            done += 1;
            let item = &instances[archive.instance];
            match archive.inspect(item, &mut buffer, job) {
                Ok((hash, entry)) if seen.insert(entry.stamp.key) => {
                    hashes.entry(hash).or_default().push(entry);
                }
                // 同一物理文件不重复计量。异常单项不妨碍其他实例的分析，取消则立即退出。
                Ok(_) => skipped += 1,
                Err(error) => {
                    job.check()?;
                    eprintln!("跳过实例 {} 中的归档：{error:#}", item.path.display());
                    skipped += 1;
                }
            }
        }
        for (digest, mut entries) in hashes {
            if entries.len() < 2 {
                continue;
            }
            // 以同卷、同块大小为界，优先从只读文件取源。每个分区都至少保留一个来源，
            // 跨卷仍展示重复量，但绝不把无法共享的副本加入可节省空间。
            entries.sort_by(|a, b| {
                let key = |e: &Entry| (e.stamp.key.0, e.stamp.unit, !e.stamp.readonly);
                key(a).cmp(&key(b)).then_with(|| a.path().cmp(b.path()))
            });
            let mut first = 0;
            let mut savings = 0u64;
            for index in 1..entries.len() {
                let src = &entries[first].stamp;
                let dest = &entries[index].stamp;
                if src.key.0 != dest.key.0 || src.unit != dest.unit {
                    first = index;
                } else if !dest.readonly && entries[index].aligned() > 0 {
                    savings = savings.saturating_add(entries[index].aligned());
                    entries[index].source = Some(first);
                }
            }

            let extra = bytes.saturating_mul((entries.len() - 1) as u64);
            let targets = entries.iter().filter(|e| e.source.is_some()).count();
            groups.push(Group {
                digest,
                entries,
                selected: targets > 0,
                targets,
                savings,
                extra,
            });
        }
    }
    job.check()?;
    groups.sort_by_key(|g| std::cmp::Reverse((g.savings, g.extra)));
    let extra = groups.iter().fold(0u64, |n, g| n.saturating_add(g.extra));
    Ok(Plan {
        root,
        instances,
        groups,
        skipped,
        extra,
    })
}

/// 调用完成的逻辑字节包含已经共享的范围。磁盘分配由系统管理，不把它报告成实际释放空间。
#[derive(Default)]
pub(super) struct Outcome {
    pub(super) completed: usize,
    pub(super) bytes: u64,
    pub(super) failed: usize,
    pub(super) first_error: Option<String>,
}

impl Plan {
    /// 勾选变化仅重算组级汇总，预览、确认框和后台进度使用完全相同的选择。
    pub(super) fn selection(&self) -> (usize, u64) {
        self.groups
            .iter()
            .filter(|g| g.selected)
            .fold((0, 0u64), |(count, bytes), group| {
                (count + group.targets, bytes.saturating_add(group.savings))
            })
    }

    /// 始终只遍历用户确认的目标。失败后记录具体文件和原因，同一批其他独立目标仍可处理。
    pub(super) fn apply(self, job: &Job) -> Result<Outcome> {
        let mut outcome = Outcome::default();
        let mut buffers = [vec![0; 256 * 1024], vec![0; 256 * 1024]];
        let (total, _) = self.selection();
        for group in self.groups.iter().filter(|g| g.selected) {
            for target in &group.entries {
                let Some(index) = target.source else { continue };
                let source = &group.entries[index];
                job.check()?;
                job.progress(
                    "复核并共享重复块",
                    outcome.completed + outcome.failed,
                    total,
                );
                match self.share(source, target, group.digest, &mut buffers, job) {
                    Ok(()) => {
                        outcome.completed += 1;
                        outcome.bytes = outcome.bytes.saturating_add(target.aligned());
                    }
                    Err(error) => {
                        job.check()?;
                        let message = format!(
                            "{} → {}\n{error:#}",
                            source.path().display(),
                            target.path().display()
                        );
                        eprintln!("跳过去重：{message}");
                        outcome.failed += 1;
                        outcome.first_error.get_or_insert(message);
                    }
                }
            }
        }
        Ok(outcome)
    }

    fn share(
        &self,
        src: &Entry,
        dest: &Entry,
        digest: Digest256,
        buffers: &mut [Vec<u8>; 2],
        job: &Job,
    ) -> Result<()> {
        // 在请求写权限前固定两个实例的父目录和 UUID，重读组件，排除被移动或被同名替换的实例。
        let left = &self.instances[src.owner()];
        let right = &self.instances[dest.owner()];
        check_local(&left.path)?;
        check_local(&right.path)?;
        let _left_guard = left.cover_guard()?;
        let _right_guard = right.cover_guard()?;
        for item in [left, right] {
            ensure!(item.read_target(&self.root)? == *item, "确认后实例已变化。");
        }
        ensure!(
            src.stamp.key != dest.stamp.key
                && src.stamp.key.0 == dest.stamp.key.0
                && src.archive.bytes == dest.archive.bytes
                && src.stamp.unit == dest.stamp.unit
                && dest.aligned() > 0
                && !dest.stamp.readonly,
            "归档无法安全共享。"
        );

        // 两个打开的句柄贯穿整个操作。Windows 源禁止共享写，目标独占，Linux 最后由内核原子核对。
        let mut source = src.archive.open(left, false)?;
        let mut target = dest.archive.open(right, true)?;
        let verify = |a: &File, b: &File| -> Result<()> {
            ensure!(
                src.archive.stamp(a)? == src.stamp && dest.archive.stamp(b)? == dest.stamp,
                "文件身份、属性或卷能力已变化。"
            );
            Ok(())
        };
        verify(&source, &target)?;
        // 即使两个摘要相同，仍先逐字节复核整个文件和预览摘要，包含不参与克隆的最后一个不足整块的尾部。
        let [a, b] = buffers;
        let mut hash = Sha256::new();
        let mut remaining = src.archive.bytes;
        while remaining > 0 {
            job.check()?;
            let n = remaining.min(a.len() as u64) as usize;
            source.read_exact(&mut a[..n])?;
            target.read_exact(&mut b[..n])?;
            ensure!(a[..n] == b[..n], "文件内容不一致。");
            hash.update(&a[..n]);
            remaining -= n as u64;
        }
        let actual: Digest256 = hash.finalize().into();
        ensure!(actual == digest, "文件内容与预览不符。");
        verify(&source, &target)?;

        // 两个平台都只在原文件内部共享相同区间。中断时已完成部分仍字节相同，无需删除或替换文件。
        #[cfg(any(windows, target_os = "linux"))]
        {
            let mut offset = 0;
            while offset < dest.aligned() {
                job.check()?;
                let length = (dest.aligned() - offset).min(16 * 1024 * 1024);
                ensure!(length % dest.stamp.unit == 0, "文件系统块大小不适用。");
                let n = native::share(&source, &target, offset, length)?;
                ensure!(
                    n > 0 && n <= length && n % dest.stamp.unit == 0,
                    "系统返回的去重范围无效。"
                );
                offset += n;
            }
            Ok(())
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        anyhow::bail!("本平台仅支持重复文件分析。")
    }
}
