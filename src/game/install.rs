//! 原版版本目录与安装。可信版本列表、单个版本描述和资产索引形成逐层校验链。

use super::{
    MAX_JSON, checked_path, download, field, matches_file,
    plan::{Artifact, Plan, manifest_source},
    read_limited, sha1, valid_id,
};
use crate::{
    io::{async_client, run, write_atomic},
    job::Job,
};
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream};
use reqwest::Client;
use serde_json::Value;
use std::{
    cell::Cell,
    collections::HashSet,
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
use tokio::time::{sleep, timeout};
use url::Url;

const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const PARALLEL: usize = 6;

/// 沿用系统应用缓存位置。Windows 在本机数据目录下使用 cache，其他桌面平台有独立的缓存根目录。
fn list_cache(root: &Path) -> Result<PathBuf> {
    let base = if cfg!(windows) {
        checked_path(root, "cache", true)?
    } else {
        dirs::cache_dir()
            .context("无法获取系统缓存目录。")?
            .join("KoLauncher")
    };
    checked_path(&base, "mojang/version_manifest_v2.json", false)
}

/// 与版本选择页使用同一条日期边界。只取发布日期，不按本机时区换算以免跨天。
fn supported_date(value: &Value) -> bool {
    let Some(day) = value.as_str().and_then(|text| text.get(..10)) else {
        return false;
    };
    // 固定宽度的 ISO 日期才能按字典序比较；预先排除错误分隔符和非 ASCII 字符。
    if day < "2022-06-07"
        || !day.bytes().enumerate().all(|(i, byte)| match i {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
    {
        return false;
    }
    // 验证月、日和闰年。单条无效发布日期仅让该版本不可选，不影响列表中的其余版本。
    let (Ok(year), Ok(date)) = (day[..4].parse::<u32>(), day[8..].parse::<u8>()) else {
        return false;
    };
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let last = match &day[5..7] {
        "02" => 28 + u8::from(leap),
        "04" | "06" | "09" | "11" => 30,
        "01" | "03" | "05" | "07" | "08" | "10" | "12" => 31,
        _ => return false,
    };
    (1..=last).contains(&date)
}

/// 每条记录都要校验官方来源。修复或导入时按确切版本号查找，不能先按选择页的日期筛掉。
fn parse_list(bytes: &[u8]) -> Result<Vec<Value>> {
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

async fn remote_list(root: &Path, client: &Client, mirror: bool, job: &Job) -> Result<Vec<Value>> {
    let mut bytes = Vec::new();
    let url = Url::parse(MANIFEST)?;
    timeout(
        Duration::from_millis(6500),
        download::mojang(client, &url, mirror, MAX_JSON, None, &mut bytes),
    )
    .await
    .context("连接版本目录超时。")??;
    let list = parse_list(&bytes)?;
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

/// 目录请求并发进行，官方先成功时立即结束镜像请求；无法联网时优先浏览可信的本机清单。
pub fn versions(root: &Path, mirror: bool, job: &Job) -> Result<Vec<Value>> {
    let mut list = run(job, async {
        let client = async_client()?;
        job.progress(
            if mirror {
                "BMCLAPI · 核对版本列表"
            } else {
                "官方 · 获取版本列表"
            },
            0,
            0,
        );
        let upstream = remote_list(root, &client, false, job);
        let replica = remote_list(root, &client, true, job);
        tokio::pin!(upstream, replica);
        let mut early = None;
        let official = tokio::select! {
            result = &mut upstream => result,
            result = &mut replica, if mirror => {
                early = Some(result);
                upstream.await
            }
        };
        let reason = match official {
            Ok(list) => return Ok(list),
            Err(reason) => reason,
        };
        job.check()?;
        if let Ok(list) = cached_list(root) {
            eprintln!("Mojang 目录暂不可用，使用本机版本清单，{reason:#}");
            return Ok(list);
        }
        if mirror {
            let result = match early {
                Some(result) => result,
                None => replica.await,
            };
            if let Ok(list) = result {
                eprintln!("仅能浏览镜像版本清单，安装前仍须核对官方摘要，{reason:#}");
                return Ok(list);
            }
        }
        Err(reason).context("无法加载游戏版本列表。")
    })?;
    // 只向选择页提供 1.19 起的现代正式版和快照。历史 ID 可能包含空格，不能参与本地路径生成。
    list.retain(|entry| {
        matches!(entry["type"].as_str(), Some("release" | "snapshot"))
            && supported_date(&entry["releaseTime"])
            && entry["id"].as_str().is_some_and(valid_id)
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
        return serde_json::from_slice(&cached).context("缓存中的游戏元数据无法解析。");
    }

    // 元数据需要在来源切换时清空已下载的半截内容，防止把两个响应拼到一起。
    let mut bytes = Vec::new();
    for via_mirror in [true, false] {
        if via_mirror && !mirror {
            continue;
        }
        job.check()?;
        let label = if via_mirror { "BMCLAPI" } else { "官方" };
        job.progress(&format!("{label} · {phase}"), 0, 0);
        bytes.clear();
        let result = download::mojang(
            client,
            &artifact.url,
            via_mirror,
            limit,
            Some(&artifact.sha1),
            &mut bytes,
        )
        .await;
        match result {
            Ok(size) if expected.is_none_or(|n| n == size) => break,
            Err(error) if via_mirror => eprintln!("BMCLAPI 元数据不可用，改用官方源，{error:#}"),
            Err(error) => return Err(error).with_context(|| format!("{phase}失败。")),
            Ok(_) if via_mirror => eprintln!("BMCLAPI 元数据长度不匹配，改用官方源。"),
            Ok(_) => anyhow::bail!("{phase}失败，文件长度不匹配。"),
        }
    }
    job.check()?;
    let data =
        serde_json::from_slice(&bytes).with_context(|| format!("{phase}失败，JSON 格式无效。"))?;
    write_atomic(&path, &bytes)?;
    Ok(data)
}

/// 单个资源先校验已存在文件，再创建同目录临时文件。失败和取消只丢弃当前未完成的临时副本。
async fn resource(
    client: &Client,
    root: &Path,
    file: &Artifact,
    mirror: bool,
    failures: &Cell<usize>,
    job: &Job,
) -> Result<()> {
    job.check()?;
    let size = file.size.context("游戏文件缺少预期大小。")?;
    let path = checked_path(root, &file.path, false)?;
    if matches_file(&path, size, &file.sha1, job)? {
        return Ok(());
    }
    let parent = path.parent().context("无法定位游戏文件的父目录。")?;
    fs::create_dir_all(parent)?;

    // 镜像连续失效后，本次安装剩余文件直接走官方。官方连接短暂失败时错开重试。
    let via_mirror = || mirror && failures.get() < PARALLEL;
    let first = if via_mirror() { 0 } else { 1 };
    for attempt in first..=3 {
        if attempt > 1 {
            sleep(Duration::from_millis(400 * (attempt - 1))).await;
        }
        job.check()?;
        let from_mirror = attempt % 2 == 0 && via_mirror();
        let mut temp = NamedTempFile::new_in(parent)?;
        let capacity = size.min(super::BLOCK as u64) as usize;
        let mut writer = BufWriter::with_capacity(capacity, temp.as_file_mut());
        let result = download::mojang(
            client,
            &file.url,
            from_mirror,
            size,
            Some(&file.sha1),
            &mut writer,
        )
        .await;
        match result {
            Ok(received) => {
                ensure!(received == size, "游戏文件大小不匹配。");
                writer.flush()?;
                drop(writer);
                job.check()?;
                temp.persist(&path)?;
                if from_mirror && failures.get() < PARALLEL {
                    failures.set(0);
                }
                return Ok(());
            }
            // 本地磁盘写入失败不能通过换源解决，立即上报并保留原文件。
            Err(error) if error.is::<std::io::Error>() || attempt == 3 => return Err(error),
            Err(error) => {
                if from_mirror {
                    failures.set(failures.get() + 1);
                }
                eprintln!("下载 {} 失败，将重试，{error:#}", file.path);
            }
        }
    }
    anyhow::bail!("文件重试次数已用尽。")
}

/// 下载和修复使用同一条路径。调用方完成加载器和整合包文件后再统一发布实例。
pub fn install(root: &Path, entry: &Value, mirror: bool, job: &Job) -> Result<Value> {
    let id = field(entry, "id")?;
    ensure!(
        root.is_absolute() && valid_id(id),
        "游戏安装位置或版本号无效。"
    );
    run(job, async {
        let client = async_client()?;
        let entry = trusted_entry(&client, root, id, job).await?;
        let descriptor = Artifact::metadata(&entry)?;
        let version = json(&client, root, &descriptor, mirror, "获取版本信息", job).await?;
        ensure!(version["id"] == id, "实际游戏版本与所选版本不一致。");
        let mut plan = Plan::parse(&version)?;
        let index = json(&client, root, &plan.index, mirror, "获取资源索引", job).await?;
        plan.add_assets(&index)?;

        // 限制同时打开的连接和临时文件数量，首个失败会终止其他未完成请求。已核验的资源可以复用。
        let total = plan.files.len();
        let failures = Cell::new(0);
        let report = |done| {
            let source = if !mirror || failures.get() >= PARALLEL {
                "官方"
            } else if failures.get() != 0 {
                "BMCLAPI / 官方"
            } else {
                "BMCLAPI"
            };
            job.progress(&format!("{source} · 校验与下载"), done, total);
        };
        report(0);
        let mut tasks = stream::iter(&plan.files)
            .map(|file| {
                let (client, failures) = (&client, &failures);
                async move {
                    resource(client, root, file, mirror, failures, job)
                        .await
                        .with_context(|| format!("无法安装 {}。", file.path))
                }
            })
            .buffer_unordered(PARALLEL);
        let mut done = 0;
        let mut slice = Instant::now();
        while let Some(result) = tasks.next().await {
            result?;
            done += 1;
            report(done);
            // 修复时大量缓存命中会连续同步返回，定期交还事件循环以服务尚在传输的连接。
            if slice.elapsed() >= Duration::from_millis(24) {
                tokio::task::yield_now().await;
                slice = Instant::now();
            }
        }
        job.check()?;
        Ok(version)
    })
}
