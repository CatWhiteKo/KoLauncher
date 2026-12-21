//! 存储统计按逻辑字节计量。只有 pack-cache 顶层、身份固定且摘要匹配的单个普通文件能加入回收清单。
use super::{files, network};
use crate::{
    io,
    job::Job,
    library::{DirectoryId, identify_directory},
};
use anyhow::{Context, Result, ensure};
use std::{fs, path::Path};

struct Candidate {
    name: String,
    size: u64,
    id: files::Identity,
}
#[derive(Default)]
pub(crate) struct Report {
    pub bytes: [u64; 7],
    pub free: u64,
    pub skipped: usize,
    pub eligible: u64,
    folder: Option<DirectoryId>,
    candidates: Vec<Candidate>,
}
impl Report {
    pub fn count(&self) -> usize {
        self.candidates.len()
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
    ensure!(
        files::matches(path, size, name, job)? && files::identity(path)? == id,
        "缓存内容或身份已变化。"
    );
    Ok(Candidate {
        name: name.into(),
        size,
        id,
    })
}

pub(crate) fn scan(root: &Path, java: &Path, job: &Job) -> Result<Report> {
    let mut report = Report {
        free: io::space::available(root)?,
        ..Default::default()
    };
    // 清理权限只交给通过本地目录检查的缓存；其他缓存（目录清单、缩略图）只计量不触碰。
    let cache = root.join("pack-cache");
    if files::local_root(&cache).is_ok() {
        report.folder = identify_directory(&cache).ok().map(|v| v.1);
    }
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
        (5, "snapshots"),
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
        let mut stack = vec![base.clone()];
        while let Some(dir) = stack.pop() {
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
                    stack.push(path);
                    continue;
                }
                if !meta.is_file() {
                    continue;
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
                    report.eligible += item.size;
                    report.candidates.push(item);
                }
            }
        }
    }
    job.check()?;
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
    for (index, entry) in report.candidates.into_iter().enumerate() {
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
    let logs = root.join("instances/a/.minecraft/logs");
    fs::create_dir_all(&logs)?;
    fs::write(logs.join("latest.log"), b"test")?;
    let job = Job::new(&egui::Context::default(), "核验缓存");
    let report = scan(root, &root.join("java"), &job)?;
    assert_eq!(
        (
            report.count(),
            report.eligible,
            report.bytes[3],
            report.bytes[4],
            report.bytes[0]
        ),
        (1, 3, 9, 4, 0)
    );
    fs::write(cache.join(hash), b"xyz")?;
    assert!(inspect(&cache.join(hash), 3, &job).is_err());
    Ok(())
}
