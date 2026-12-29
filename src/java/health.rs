//! Java 体检与自动选择分离。失效的显式路径、缺失的已登记版本也要列出，禁止搜索成功掩盖损坏。
use super::{Release, Runtime, discover, path_key, runtime};
use crate::job::Job;
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
};

pub(crate) struct Entry {
    pub path: PathBuf,
    pub status: Status,
    pub duplicate: bool,
}

/// 只有真实探测成功才能产出 Runtime。复制安装目录可能改变文件身份，不能据此断言 JVM 已损坏。
pub(crate) enum Status {
    Probed(Runtime),
    Unverified {
        major: u32,
        build: String,
        reason: String,
    },
    Failed(String),
}

impl Entry {
    /// 来源未核实的构建只允许按静态发行信息查询清单，不参与可用性、架构或重复安装判断。
    pub(crate) fn update_major(&self) -> Option<u32> {
        match &self.status {
            Status::Probed(runtime) if runtime.compatible(0) => Some(runtime.major),
            Status::Unverified { major, .. } => Some(*major),
            _ => None,
        }
    }
}

/// 对同代运行时按数值比较补丁。只有已知受管构建才比较构建号，不猜测其他厂商编号。
pub(crate) fn newer(entry: &Entry, release: &Release) -> bool {
    if entry.update_major() != Some(release.major) {
        return false;
    }
    let Some(remote) = runtime::Managed::parse(&release.id()) else {
        return false;
    };
    if let Some(version) = runtime::managed_entry(&entry.path) {
        return (remote.parts, remote.build) > (version.parts, version.build);
    }
    // 外部 JVM 没有受管构建号，只使用进程实际报告的版本。
    let Status::Probed(local) = &entry.status else {
        return false;
    };
    let label = local
        .version
        .strip_prefix("1.")
        .unwrap_or(&local.version)
        .split(['+', '-'])
        .next()
        .unwrap_or_default()
        .replace('_', ".");
    runtime::version_parts(&label).is_some_and(|parts| remote.parts > parts)
}

/// 未登记、无法读取和摘要不符都不能授权体检执行受管程序；这里只复核，绝不签发新凭据。
fn verify_source(id: &str, receipts: &BTreeMap<String, String>, job: &Job) -> Result<()> {
    ensure!(
        receipts.values().any(|registered| registered == id),
        "未登记此构建的 Java 安装凭据。"
    );
    let token = super::installation_receipt(id, job)?;
    ensure!(
        receipts.get(&token).is_some_and(|registered| registered == id),
        "Java 安装文件与登记摘要不符。"
    );
    Ok(())
}

fn inspect(path: &Path, receipts: &BTreeMap<String, String>, job: &Job) -> Result<Status> {
    // 失效的显式路径也在列表中。重新解析时若指向另一入口，不允许沿新目标绕开受管路径核验。
    let entry = runtime::candidate(path, true).context("找不到 Java 入口。")?;
    ensure!(path_key(&entry) == path_key(path), "Java 入口已发生变化。");
    if let Some(version) = runtime::managed_entry(&entry)
        && let Err(error) = verify_source(&version.id, receipts, job)
    {
        job.check()?;
        // 只读检查入口、发布标记及 release。确实缺失或版本不符仍报告异常，绝不回退执行来判断。
        ensure!(
            runtime::is_installed(&version.id),
            "Java 目录、发行标记或实际版本不符。"
        );
        return Ok(Status::Unverified {
            major: version.parts[0],
            build: version.id,
            reason: format!("{error:#}"),
        });
    }
    // 直接探测刚刚核对过的候选，保留构建锁、发布标记和 JVM 自报信息的全部校验。
    runtime::probe_candidate(&entry, job).map(Status::Probed)
}

pub(crate) fn scan(
    saved: Vec<PathBuf>,
    receipts: BTreeMap<String, String>,
    job: &Job,
) -> Result<Vec<Entry>> {
    let mut paths = discover::candidates(&saved, true, &mut HashSet::new(), job);
    // 常规搜索会过滤消失的路径。保留这些配置供用户定位，绝不改写原来的 Java 选择。
    paths.extend(
        saved
            .into_iter()
            .filter(|path| runtime::candidate(path, true).is_none()),
    );
    paths.extend(receipts.values().filter_map(|id| super::managed_path(id)));
    paths.sort_by_cached_key(|path| path_key(path));
    paths.dedup_by_key(|path| path_key(path));
    let mut rows = Vec::new();
    let mut copies = HashMap::new();
    for (i, path) in paths.iter().enumerate() {
        job.check()?;
        job.progress("正在核验 Java", i, paths.len());
        let status = match inspect(path, &receipts, job) {
            Ok(status) => status,
            Err(error) => {
                job.check()?;
                Status::Failed(format!("{error:#}"))
            }
        };
        if let Status::Probed(runtime) = &status {
            *copies.entry(key(runtime)).or_insert(0usize) += 1;
        }
        rows.push(Entry {
            path: path.clone(),
            status,
            duplicate: false,
        });
    }
    // 真实路径已去重，版本、架构和供应商一致时标注同版本副本，不自动回收系统 JDK。
    for row in &mut rows {
        if let Status::Probed(runtime) = &row.status {
            row.duplicate = copies[&key(runtime)] > 1;
        }
    }
    rows.sort_by_key(|row| (matches!(&row.status, Status::Probed(_)), !row.duplicate));
    Ok(rows)
}
fn key(runtime: &Runtime) -> (String, String, String) {
    (
        runtime.vendor.to_lowercase(),
        runtime.version.clone(),
        runtime.arch.clone(),
    )
}
