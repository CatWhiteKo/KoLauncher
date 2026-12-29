//! 原版版本目录与安装。可信版本列表、单个版本描述和资产索引形成逐层校验链。

use super::{
    DownloadKind, MAX_JSON, checked_path, download, field, matches_file, network,
    plan::{Artifact, Plan, RESOURCES, manifest_source},
    read_limited, sha1, valid_version_id,
};
use crate::{
    io::{MAX_DOWNLOAD_PARALLELISM, async_client, run, write_atomic},
    job::{FileAction, Job},
};
use anyhow::{Context, Result, ensure};
use reqwest::Client;
use serde_json::Value;
use std::{
    cell::Cell,
    cmp::Reverse,
    collections::HashSet,
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
use tokio::time::{sleep, timeout};
use url::Url;

pub(super) const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
// 连续失败达到上限后，同类后续文件直接走官方，不影响当前文件首次回退官方。
const MIRROR_FAILURE_LIMIT: usize = 6;

/// 版本清单跟随实例库，搬动启动器后仍可使用已校验的离线缓存。
fn list_cache(root: &Path) -> Result<PathBuf> {
    checked_path(root, "cache/mojang/version_manifest_v2.json", false)
}

/// 每条记录都要校验官方来源。修复或导入时按确切版本号查找，保留 Mojang 的原始顺序。
pub(super) fn parse_list(bytes: &[u8]) -> Result<Vec<Value>> {
    let mut data: Value = serde_json::from_slice(bytes).context("无法解析 Mojang 版本清单。")?;
    // 不可信的列表可能返回标量或数组，使用 get_mut 拒绝这些情况，不走 Value 的隐式插入。
    let entries = data
        .get_mut("versions")
        .and_then(Value::as_array_mut)
        .context("版本列表为空。")?;
    ensure!(!entries.is_empty(), "版本列表为空。");
    let mut seen = HashSet::new();
    for entry in entries.iter() {
        let id = field(entry, "id")?;
        manifest_source(entry)?;
        ensure!(seen.insert(id), "版本清单包含重复的版本。");
    }
    Ok(std::mem::take(entries))
}

/// 缓存读取必须重复校验结构，损坏时允许重新向官方获取。
fn cached_list(root: &Path) -> Result<Vec<Value>> {
    let path = list_cache(root)?;
    parse_list(&read_limited(&path, MAX_JSON)?)
}

// 版本目录加载失败时只重试连接故障，校验失败和服务器限流直接上报。
async fn remote_list(root: &Path, client: &Client, mirror: bool, job: &Job) -> Result<Vec<Value>> {
    let mut result = query_list(root, client, mirror, job).await;
    for _ in 0..crate::library::network::retries() {
        if !result.as_ref().is_err_and(download::transient) {
            break;
        }
        sleep(Duration::from_millis(600)).await;
        job.check()?;
        result = query_list(root, client, mirror, job).await;
    }
    result
}

async fn query_list(root: &Path, client: &Client, mirror: bool, job: &Job) -> Result<Vec<Value>> {
    network::check_rate_limit(DownloadKind::Manifest, mirror)?;
    let mut bytes = Vec::new();
    let url = Url::parse(MANIFEST)?;
    let start = Instant::now();
    let result = timeout(
        Duration::from_millis(6500),
        download::mojang(
            client, &url, mirror, MAX_JSON, None, &mut bytes, None, job, None,
        ),
    )
    .await
    .context("连接版本目录超时。")
    .and_then(|value| value)
    .and_then(|_| parse_list(&bytes));
    download::observe_list(mirror, &result, start, bytes.len() as u64, job);
    let list = result?;
    job.check()?;
    // 镜像仅能提供浏览列表。安装时的校验依据必须直接来自官方 HTTPS 或此前验证过的缓存。
    if !mirror {
        let result = list_cache(root).and_then(|path| write_atomic(&path, &bytes));
        if let Err(reason) = result {
            eprintln!("写入 Mojang 版本缓存失败，{reason:#}");
        }
    }
    Ok(list)
}

/// 首次安装也能离线浏览。内置快照只交给界面，不能写入安装校验所用的官方缓存。
pub fn local_versions(root: &Path) -> Result<Vec<Value>> {
    let bundled = || -> Result<Vec<Value>> {
        let bytes = super::catalog::unpack(include_bytes!("../../assets/catalog/mojang.gz"))?;
        visible_versions(parse_list(&bytes)?)
    };
    let Ok(cached) = cached_list(root).and_then(visible_versions) else {
        return bundled();
    };
    // 安装新版启动器后磁盘上可能留着更早的目录，按首项的真实发布时间挑选较新的完整快照。
    let seed = bundled()?;
    let latest = |rows: &[Value]| {
        rows[0]["releaseTime"]
            .as_str()
            .and_then(|v| v.parse::<jiff::Timestamp>().ok())
    };
    Ok(if latest(&cached) >= latest(&seed) {
        cached
    } else {
        seed
    })
}

/// 浏览按所选来源刷新，官方结果可以写入安装缓存。镜像不可用时自动尝试 Mojang。
pub fn versions(root: &Path, mirror: bool, job: &Job) -> Result<Vec<Value>> {
    let list = run(job, async {
        let client = async_client()?;
        let first = network::preferred(DownloadKind::Manifest, mirror);
        let read = async |source: bool| {
            job.check()?;
            job.progress(
                if source {
                    "BMCLAPI · 获取版本列表"
                } else {
                    "官方 · 获取版本列表"
                },
                0,
                0,
            );
            remote_list(root, &client, source, job).await
        };
        match read(first).await {
            Err(error) if mirror && network::alternate_ready(DownloadKind::Manifest, !first) => {
                eprintln!("版本列表暂不可用，将尝试另一来源，{error:#}");
                read(!first).await
            }
            result => result,
        }
        .context("无法加载游戏版本列表。")
    })?;
    visible_versions(list)
}

/// 本地快照与在线目录采用同一套可显示版本规则，分类切换无需等待刷新任务。
fn visible_versions(mut list: Vec<Value>) -> Result<Vec<Value>> {
    list.retain(|entry| {
        matches!(
            entry["type"].as_str(),
            Some("release" | "snapshot" | "old_beta" | "old_alpha")
        ) && entry["id"].as_str().is_some_and(valid_version_id)
    });
    ensure!(!list.is_empty(), "没有适用于当前启动器的游戏版本。");
    Ok(list)
}

/// 调用方只提供版本号。绝不采用界面、整合包或第三方清单传来的原版 URL 和散列。
async fn trusted_entry(client: &Client, root: &Path, id: &str, job: &Job) -> Result<Value> {
    let find = |list: Vec<Value>| list.into_iter().find(|entry| entry["id"] == id);
    if let Some(entry) = cached_list(root).ok().and_then(find) {
        return Ok(entry);
    }
    job.progress("核对 Mojang 官方版本摘要", 0, 0);
    let list = remote_list(root, client, false, job)
        .await
        .with_context(|| format!("无法核对 {id} 的官方版本摘要，请检查网络。"))?;
    find(list).with_context(|| format!("没有找到 {id} 的官方版本，请刷新游戏目录。"))
}

/// 只在内存中解析小型元数据，先比较原始字节的摘要和大小，再落盘。缓存命中时完全不联网。
async fn json(
    client: &Client,
    root: &Path,
    artifact: &Artifact,
    mirror: bool,
    kind: DownloadKind,
    phase: &str,
    job: &Job,
) -> Result<Value> {
    job.check()?;
    let path = checked_path(root, &artifact.path, false)?;
    let expected = artifact.size;
    let limit = expected.unwrap_or(MAX_JSON);
    ensure!(limit <= MAX_JSON, "游戏元数据超过大小上限。");
    if let Ok(cached) = read_limited(&path, limit)
        && expected.is_none_or(|n| cached.len() as u64 == n)
        && sha1(&cached)? == artifact.sha1
    {
        let data = serde_json::from_slice(&cached).context("缓存中的游戏元数据无法解析。")?;
        job.track_file(&artifact.path, cached.len() as u64, FileAction::Reuse)
            .finish();
        return Ok(data);
    }

    // 元数据和大文件一样记录实际来源。换源沿用该明细项，清空上一站的未完成正文。
    job.progress(phase, 0, 0);
    let progress = job.track_file(&artifact.path, expected.unwrap_or(0), FileAction::Download);
    let mut bytes = Vec::new();
    let first = network::preferred(kind, mirror);
    let mut attempts = network::SourceAttempts::new(first, crate::library::network::retries());
    loop {
        // 换源和重试都重新检查取消，并从空缓冲区开始接收，不能拼接两次响应。
        job.check()?;
        bytes.clear();
        let result = download::mojang(
            client,
            &artifact.url,
            attempts.mirror,
            limit,
            Some(&artifact.sha1),
            &mut bytes,
            Some((&progress, kind, false, expected.is_some())),
            job,
            None,
        )
        .await
        .and_then(|size| {
            // 长度不符与摘要不符一样，可以向另一来源核实，但不反复请求同一份错误正文。
            ensure!(expected.is_none_or(|n| n == size), "游戏元数据长度不匹配。");
            Ok(())
        });
        let Err(error) = result else { break };
        job.check()?;
        match attempts.after_failure(kind, mirror, &error) {
            // 备用源尚未访问过，直接切换，不等待同源重试的退避时间。
            Some(0) => eprintln!("游戏元数据下载失败，将尝试另一来源，{error:#}"),
            Some(_) => {
                eprintln!("游戏元数据下载失败，将重试，{error:#}");
                sleep(Duration::from_millis(600)).await;
            }
            None => return Err(error).with_context(|| format!("{phase}失败。")),
        }
    }
    job.check()?;
    let data =
        serde_json::from_slice(&bytes).with_context(|| format!("{phase}失败，JSON 格式无效。"))?;
    write_atomic(&path, &bytes)?;
    progress.received(bytes.len() as u64);
    progress.finish();
    Ok(data)
}

/// 单个资源先校验已存在文件，再创建同目录临时文件。小文件沿用临时文件，大文件中断后保留可校验断点。
async fn resource(
    client: &Client,
    root: &Path,
    file: &Artifact,
    name: &str,
    mirror: bool,
    failures: &Cell<usize>,
    kind: DownloadKind,
    job: &Job,
) -> Result<()> {
    job.check()?;
    let size = file.size.context("游戏文件缺少预期大小。")?;
    let path = checked_path(root, &file.path, false)?;
    // 先核对真实缓存。索引里可能有多个资源名指向同一对象，复用只按去重后的文件记一次。
    if matches_file(&path, size, &file.sha1, job)? {
        job.track_file(name, size, FileAction::Reuse).finish();
        return Ok(());
    }
    if path.try_exists()? {
        crate::io::space::require(&path, size)?;
    }
    let parent = path.parent().context("无法定位游戏文件的父目录。")?;
    fs::create_dir_all(parent)?;

    // 日志配置镜像实测不提供。直接用官方源，也不占用本类镜像的失败计数。
    let via_mirror = || {
        mirror
            && !file.path.starts_with("assets/log_configs/")
            && failures.get() < MIRROR_FAILURE_LIMIT
    };
    // 短期故障和速度只改变本次的首选来源，不修改已保存的偏好。
    let mut allow_probe = via_mirror();
    let first = network::preferred(kind, allow_probe);
    // 共享摘要的大文件使用独占分片。若另一项恰好占用该分片，回退到独立的临时副本。
    let mut part = if size >= 1024 * 1024 {
        match crate::io::resume::Part::open(root, &file.sha1) {
            Ok(value) => Some(value),
            Err(error) => {
                eprintln!("无法使用续传缓存，将完整下载，{error:#}");
                None
            }
        }
    } else {
        None
    };
    let progress = job.track_file(name, size, FileAction::Download);
    let mut attempts = network::SourceAttempts::new(first, crate::library::network::retries());
    let mut retry = 0;
    loop {
        // 首次换源没有退避；再次访问已经尝试过的站点才按重试序号递增等待。
        if retry > 0 {
            sleep(Duration::from_millis(400 * retry)).await;
        }
        job.check()?;
        // 起点由外层选择；传输层若因低速切换，成功和失败都回写最后请求的站点。
        let mut from_mirror = attempts.mirror;
        let mut temp = NamedTempFile::new_in(parent)?;
        let capacity = size.min(super::BLOCK as u64) as usize;
        let mut writer = BufWriter::with_capacity(capacity, temp.as_file_mut());
        let result = download::mojang(
            client,
            &file.url,
            &mut from_mirror,
            size,
            Some(&file.sha1),
            &mut writer,
            // 大文件低速探测只交给首次传输，失败后的来源切换由外层统一决定。
            Some((&progress, kind, std::mem::take(&mut allow_probe), true)),
            job,
            part.as_mut(),
        )
        .await;
        // 在长度校验及错误分流前同步换源，确保重试预算与镜像熔断都按实际站点结算。
        attempts.record_transfer(from_mirror);
        let result = result.and_then(|received| {
            ensure!(received == size, "游戏文件大小不匹配。");
            Ok(())
        });
        match result {
            Ok(()) => {
                writer.flush()?;
                drop(writer);
                job.check()?;
                // 大文件已在缓存中核实，直接同盘原子发布，失败仍保留分片与旧目标。
                let destination = checked_path(root, &file.path, false)?;
                if let Some(part) = part {
                    part.file.persist(destination)?;
                } else {
                    temp.persist(destination)?;
                }
                // 摘要、长度和最终写入都成功后，才允许界面将这份文件计为完成。
                progress.finish();
                if from_mirror && failures.get() < MIRROR_FAILURE_LIMIT {
                    failures.set(0);
                }
                return Ok(());
            }
            Err(error) => {
                // 取消和本地写盘失败均直接退出，不重置进度，也不计入镜像故障。
                job.check()?;
                // 服务端限流由来源冷却时间处理，不能触发整类文件的镜像熔断。
                if from_mirror
                    && !error.is::<std::io::Error>()
                    && network::check_rate_limit(kind, true).is_ok()
                {
                    failures.set(failures.get() + 1);
                }
                // 先更新失败次数再选源，恰好达到上限时只允许转向官方，不再重试镜像。
                let Some(next) = attempts.after_failure(kind, via_mirror(), &error) else {
                    return Err(error);
                };
                progress.received(0);
                retry = next;
                if retry == 0 {
                    eprintln!("下载 {} 失败，将尝试另一来源，{error:#}", file.path);
                } else {
                    eprintln!("下载 {} 失败，将重试，{error:#}", file.path);
                }
            }
        }
    }
}

/// 服务端也需要 Mojang 声明的 Java 主版本和服务端摘要，未启动过的实例不必先下载安装客户端。
pub(super) async fn version_metadata(
    client: &Client,
    root: &Path,
    id: &str,
    job: &Job,
) -> Result<Value> {
    let sources = job.download_sources();
    let entry = trusted_entry(client, root, id, job).await?;
    let descriptor = Artifact::metadata(&entry)?;
    let version = json(
        client,
        root,
        &descriptor,
        sources.mirror(DownloadKind::Client),
        DownloadKind::Client,
        "获取版本信息",
        job,
    )
    .await?;
    ensure!(version["id"] == id, "实际游戏版本与所选版本不一致。");
    Ok(version)
}

/// 按安装器声明的相对位置预置原版服务端。校验、换源和取消与正常资源下载共用同一套传输逻辑。
pub(super) async fn server_jar(
    client: &Client,
    work: &Path,
    metadata: &Value,
    job: &Job,
) -> Result<()> {
    let jar = Artifact::from_json(&metadata["downloads"]["server"], "server.jar".into())?;
    ensure!(
        jar.url.host_str() == Some("piston-data.mojang.com")
            && jar
                .url
                .path()
                .starts_with(&format!("/v1/objects/{}/", jar.sha1)),
        "原版服务端的来源或摘要无效。"
    );
    job.progress("下载原版服务端", 0, 0);
    crate::io::space::require(work, jar.size.context("缺少原版服务端大小。")?)?;
    resource(
        client,
        work,
        &jar,
        "server.jar",
        job.download_sources().mirror(DownloadKind::Client),
        &Cell::new(0),
        DownloadKind::Client,
        job,
    )
    .await
}

/// 下载和修复使用同一条路径。调用方完成加载器和整合包文件后再统一发布实例。
pub fn install(root: &Path, entry: &Value, job: &Job) -> Result<Value> {
    let id = field(entry, "id")?;
    ensure!(
        root.is_absolute() && valid_version_id(id),
        "游戏安装位置或版本号无效。"
    );
    run(job, async {
        let client = async_client()?;
        let sources = job.download_sources();
        let version = version_metadata(&client, root, id, job).await?;
        let plan = Plan::parse(&version)?;
        let index = json(
            &client,
            root,
            &plan.index,
            sources.mirror(DownloadKind::Assets),
            DownloadKind::Assets,
            "获取资源索引",
            job,
        )
        .await?;
        // 只对下载队列排序。优先启动客户端和大资源，让小文件填满其余名额，不改变类路径顺序。
        let assets = Plan::assets(&index)?;
        let mut files: Vec<_> = plan
            .files
            .iter()
            .map(|file| (file, file.path.as_str()))
            .chain(assets.iter().map(|(file, name)| (file, *name)))
            .collect();
        // 只统计还需写入的对象，大小相同但摘要损坏的缓存由下载前的复查补上。
        let mut needed = 0u64;
        for (file, _) in &files {
            job.check()?;
            if let Some(size) = file.size
                && !root
                    .join(&file.path)
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.len() == size)
            {
                needed = needed.saturating_add(size);
            }
        }
        crate::io::space::require(root, needed)?;
        files.sort_unstable_by_key(|(file, _)| Reverse(file.size));

        // 限制同时打开的连接和临时文件数量，首个失败会终止其他未完成请求。已核验的资源可以复用。
        let total = files.len();
        let failures = [const { Cell::new(0) }; 4];
        let report = |done| {
            job.progress(crate::locale::tr("校验与下载"), done, total);
        };
        report(0);
        // 文件按大小降序排列，直接在 1 MiB 边界切分，复用原有清单和去重结果。
        let cut = files.partition_point(|(file, _)| file.size.is_some_and(|n| n >= 1024 * 1024));
        let (large, small) = files.split_at(cut);
        let task = async |(file, name): (&Artifact, &str)| {
            let kind = match file.url.host_str() {
                Some(RESOURCES) => DownloadKind::Assets,
                Some(super::plan::LIBRARIES) => DownloadKind::Maven,
                _ => DownloadKind::Client,
            };
            // 一个类别的镜像连续失败只影响同类文件，避免慢资源禁用正常的依赖库下载。
            let (client, failures) = (&client, &failures[kind as usize]);
            resource(
                client,
                root,
                file,
                name,
                sources.mirror(kind),
                failures,
                kind,
                job,
            )
            .await
            .with_context(|| format!("无法安装 {}。", file.path))
        };
        let mut done = 0;
        download::queue(
            job,
            large.iter().copied().map(task),
            small.iter().copied().map(task),
            MAX_DOWNLOAD_PARALLELISM,
            |()| {
                done += 1;
                report(done);
            },
        )
        .await?;
        job.check()?;
        Ok(version)
    })
}
