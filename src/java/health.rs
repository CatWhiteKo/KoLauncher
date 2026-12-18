//! Java 体检与自动选择分离。失效的显式路径、缺失的已登记版本也要列出，禁止搜索成功掩盖损坏。
use super::{Release, Runtime, discover, path_key, runtime};
use crate::job::Job;
use anyhow::{Result, ensure};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
};

pub(crate) struct Entry {
    pub path: PathBuf,
    pub runtime: Option<Runtime>,
    pub problem: Option<String>,
    pub duplicate: bool,
}

/// 对同代运行时按数值比较补丁。只有已知受管构建才比较构建号，不猜测其他厂商编号。
pub(crate) fn newer(local: &Runtime, release: &Release) -> bool {
    if local.major != release.major || !local.compatible(0) {
        return false;
    }
    let Some(remote) = runtime::Managed::parse(&release.id()) else {
        return false;
    };
    if let Some(version) = runtime::managed_entry(&local.path) {
        return (remote.parts, remote.build) > (version.parts, version.build);
    }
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
        // 有安装凭据的 Java 必须先通过整棵目录树摘要，文件变化时不再执行该程序。
        let checked = (|| -> Result<Runtime> {
            if let Some(managed) = runtime::managed_entry(path)
                && receipts.values().any(|id| id == &managed.id)
            {
                let token = super::installation_receipt(&managed.id, job)?;
                ensure!(
                    receipts.get(&token) == Some(&managed.id),
                    "Java 安装文件与登记摘要不符。"
                );
            }
            super::probe(path, job)
        })();
        let (runtime, problem) = match checked {
            Ok(value) => {
                *copies.entry(key(&value)).or_insert(0usize) += 1;
                (Some(value), None)
            }
            Err(error) => {
                job.check()?;
                (None, Some(format!("{error:#}")))
            }
        };
        rows.push(Entry {
            path: path.clone(),
            runtime,
            problem,
            duplicate: false,
        });
    }
    // 真实路径已去重，版本、架构和供应商一致时标注同版本副本，不自动回收系统 JDK。
    for row in &mut rows {
        row.duplicate = row
            .runtime
            .as_ref()
            .is_some_and(|runtime| copies[&key(runtime)] > 1);
    }
    rows.sort_by_key(|row| (row.problem.is_none(), !row.duplicate));
    Ok(rows)
}
fn key(runtime: &Runtime) -> (String, String, String) {
    (
        runtime.vendor.to_lowercase(),
        runtime.version.clone(),
        runtime.arch.clone(),
    )
}
