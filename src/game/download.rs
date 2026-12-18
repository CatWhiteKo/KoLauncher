//! 游戏下载的公共传输层。无凭据请求按跳检查目的地，续传只接受与清单精确匹配的区间。

use super::{
    plan::{LIBRARIES, RESOURCES, official, secure},
    valid_sha1,
};
use crate::{
    io::resume::{Part, range_total},
    job::{Job, TrackedFile},
    mmc::Digest,
};
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use reqwest::{Client, StatusCode, header};
use std::{
    cell::Cell,
    io::Write,
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};
use url::Url;

const MIRROR: &str = "bmclapi2.bangbang93.com";

// 在完整窗口内每路不足 64 KiB/s 才考虑换源，避免刚握手或偶尔抖动就切换。
const SAMPLE: Duration = Duration::from_secs(8);
const SLOW_RATE: u64 = 64 * 1024;

/// 原版声音、贴图等资源共享一次安装内的测速结果，不改写玩家下次安装的下载源偏好。
#[derive(Default)]
pub(super) struct AssetRoute {
    official: Cell<bool>,
    next_probe: Cell<Option<Instant>>,
}

impl AssetRoute {
    pub(super) fn prefer_official(&self) -> bool {
        self.official.get()
    }

    fn try_switch(&self, received: u64, remaining: u64, elapsed: Duration) -> bool {
        // 接近完成或本轮传输正常的文件维持原连接，不消耗额外握手时间。
        if remaining < 256 * 1024 || received as f64 >= SLOW_RATE as f64 * elapsed.as_secs_f64() {
            return false;
        }
        if self.prefer_official() {
            return true;
        }
        // 先用一个慢文件尝试官方源。其他请求继续传输，避免一批音乐文件同时切到不可达的节点。
        let now = Instant::now();
        if self.next_probe.get().is_some_and(|next| next > now) {
            return false;
        }
        self.next_probe.set(Some(now + Duration::from_secs(30)));
        true
    }

    pub(super) fn unavailable(&self) {
        // 官方节点也可能不可用，让后续文件恢复使用镜像，短期内不重复测速。
        self.official.set(false);
        self.next_probe
            .set(Some(Instant::now() + Duration::from_secs(30)));
    }
}

/// 只对清单已经核实的原版资源发送续传请求。原镜像响应先释放，换源不额外占用下载名额。
async fn resume_asset(
    client: &Client,
    origin: &Url,
    offset: u64,
    size: u64,
) -> Result<reqwest::Response> {
    ensure!(
        official(origin) && origin.host_str() == Some(RESOURCES) && offset < size,
        "原版资源续传地址无效。"
    );
    let mut request = client
        .get(origin.clone())
        .header(header::ACCEPT_ENCODING, "identity");
    if offset != 0 {
        request = request.header(header::RANGE, format!("bytes={offset}-"));
    }
    // 客户端禁用自动跳转。拒绝区间、地址改变或响应长度不符时，由外层重新下载完整文件。
    let response = timeout(SAMPLE, request.send())
        .await
        .context("等待官方资源续传超时。")?
        .map_err(reqwest::Error::without_url)?;
    let matches = if offset == 0 {
        response.status() == StatusCode::OK
    } else {
        let range = format!("bytes {offset}-{}/{size}", size - 1);
        response.status() == StatusCode::PARTIAL_CONTENT
            && response
                .headers()
                .get(header::CONTENT_RANGE)
                .is_some_and(|value| value == range.as_str())
    };
    ensure!(
        matches
            && response.content_length().is_none_or(|n| n == size - offset)
            && response
                .headers()
                .get(header::CONTENT_ENCODING)
                .is_none_or(|v| v.as_bytes().eq_ignore_ascii_case(b"identity")),
        "官方资源返回的续传区间不匹配。"
    );
    Ok(response)
}

/// 原版文件与加载器共用可调队列。只在存在空闲名额时才开始下一个文件，不提前打开临时文件。
pub(super) async fn queue<T, F: Future<Output = Result<T>>>(
    job: &Job,
    tasks: impl IntoIterator<Item = F>,
    small_files: impl IntoIterator<Item = F>,
    ceiling: usize,
    mut complete: impl FnMut(T),
) -> Result<()> {
    let mut limits = job.download_limits();
    let mut subscribed = true;
    let mut pending = tasks.into_iter().peekable();
    let mut small = small_files.into_iter().peekable();
    let mut small_active = 0;
    let mut active = FuturesUnordered::new();
    let mut slice = Instant::now();
    loop {
        job.check()?;
        // 调低时留住已下载的数据，仅暂停派发。调高时一次补齐空出的名额，仍遵守各类型的内存上限。
        let limit = (*limits.borrow_and_update()).min(ceiling);
        while active.len() < limit {
            // 多路时给小资源留出约四分之一的名额，避免十几首音乐占满整个下载队列。
            // 任一队列用完，另一队列即可用满剩余名额。单路继续按原有的大文件优先顺序下载。
            let take_small =
                (limit > 1 && small_active < (limit / 4).max(1) && small.peek().is_some())
                    || pending.peek().is_none();
            let Some(task) = (if take_small {
                small.next()
            } else {
                pending.next()
            }) else {
                break;
            };
            if take_small {
                small_active += 1;
            }
            active.push(async move { (take_small, task.await) });
        }
        if active.is_empty() {
            return Ok(());
        }
        // 即使所有连接都在等待下一块数据，修改并发也能唤醒调度。固定值的独立任务不反复轮询已关闭的通道。
        tokio::select! {
            update = limits.changed(), if subscribed && (pending.peek().is_some() || small.peek().is_some()) => {
                subscribed = update.is_ok();
            }
            Some((was_small, result)) = active.next() => {
                if was_small {
                    small_active -= 1;
                }
                complete(result?);
                // 大量缓存命中可能连续同步完成，定期让网络、取消和限额通知得到处理。
                if slice.elapsed() >= Duration::from_millis(24) {
                    tokio::task::yield_now().await;
                    slice = Instant::now();
                }
            }
        }
    }
}

/// 两个仓库的 Maven 根目录不同。镜像首跳与教育网分发节点使用同一份相对路径，
/// NeoForge 的 releases 只属于原站，不能带进 BMCLAPI 的坐标目录。
fn maven_path(origin: &Url) -> Option<&str> {
    match origin.host_str() {
        Some(LIBRARIES) => origin.path().strip_prefix('/'),
        Some("maven.neoforged.net") => origin.path().strip_prefix("/releases/"),
        _ => None,
    }
}

/// 镜像 URL 只由已验证的官方地址推导。Maven 组件与哈希资源各自有专用路径前缀。
fn mirror_of(origin: &Url) -> Result<Url> {
    if let Some(path) = maven_path(origin) {
        return Ok(Url::parse(&format!("https://{MIRROR}/maven/{path}"))?);
    }
    let prefix = if origin.host_str() == Some(RESOURCES) {
        "/assets"
    } else {
        ""
    };
    Ok(Url::parse(&format!(
        "https://{MIRROR}{prefix}{}",
        origin.path()
    ))?)
}

/// 允许镜像交给开放节点，但节点路径必须精确指向当前摘要，教育网 Maven 节点必须保持原坐标路径。
fn mirror_redirect(next: &Url, origin: &Url, digest: Option<&str>) -> bool {
    if !secure(next) {
        return false;
    }
    let host = next.host_str().unwrap_or_default();
    if host == MIRROR {
        return true;
    }
    let Some(hash) = digest.filter(|hash| valid_sha1(hash)) else {
        return false;
    };
    if host.ends_with(".edu.cn")
        && let Some(path) = maven_path(origin)
    {
        // 教育网入口可能再次按运营商分发，每一跳都必须指向原始清单中的同一份依赖。
        return next.path() == format!("/bmclapi/{path}");
    }
    (host.starts_with("bmclapi") || host.contains(".bmclapi."))
        && host.matches('.').count() >= 2
        && (next.path() == format!("/download/{hash}")
            || next.path() == format!("/openbmclapi/{}/{hash}", &hash[..2]))
}

/// 仅向指定的加载器仓库请求资源。Prism 提供 Forge 系描述文件，Mojang 提供客户端库和摘要。
fn loader_url(url: &Url) -> bool {
    secure(url)
        && url.query().is_none()
        && match url.host_str() {
            // 只允许固定组件下的单层 JSON 文件，不能由整合包选择其他组件、脚本或跳转地址。
            Some("meta.prismlauncher.org") => url
                .path()
                .strip_prefix("/v1/net.minecraftforge/")
                .or_else(|| url.path().strip_prefix("/v1/net.neoforged/"))
                .and_then(|name| name.strip_suffix(".json"))
                .is_some_and(super::valid_id),
            // 旧版 LiteLoader 只接受逐个固定的官方归档与 ASM 地址，不能开放整个构建服务器。
            _ if super::liteloader::allowed_url(url.as_str()) => true,
            Some(LIBRARIES) => url.path().ends_with(".jar") || url.path().ends_with(".jar.sha1"),
            Some(
                "meta.fabricmc.net"
                | "maven.fabricmc.net"
                | "meta.quiltmc.org"
                | "maven.quiltmc.org"
                | "files.minecraftforge.net"
                | "maven.minecraftforge.net"
                | "maven.neoforged.net",
            ) => true,
            _ => false,
        }
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Official,
    Mirror,
    Loader,
    LoaderRetry,
}

/// 错误页不会作为可执行文件写入。对有清单摘要的资源额外检查镜像持续低速的情况。
async fn transfer(
    client: &Client,
    origin: &Url,
    source: Source,
    limit: u64,
    expected: Option<&str>,
    sink: &mut impl Write,
    progress: Option<&TrackedFile<'_>>,
    asset: Option<&AssetRoute>,
    job: Option<&Job>,
    mut part: Option<&mut Part>,
    exact: bool,
) -> Result<u64> {
    let large = limit >= 1024 * 1024;
    let mut wait = Duration::from_secs(match source {
        Source::Mirror => {
            if large {
                18
            } else {
                8
            }
        }
        Source::Official => {
            if large {
                35
            } else {
                15
            }
        }
        Source::Loader | Source::LoaderRetry => 30,
    });
    let mut url = match source {
        Source::Mirror => mirror_of(origin)?,
        _ => origin.clone(),
    };

    // 客户端禁用自动重定向。仅标准跳转状态可继续，加载器仓库甚至不接受同站跳转。
    let mut offset = 0;
    if let Some(part) = part.as_deref_mut() {
        use std::io::{Seek, SeekFrom};
        let hash = expected.context("续传文件缺少摘要。")?;
        let job = job.context("续传任务不存在。")?;
        offset = part.file.seek(SeekFrom::End(0))?;
        // 正好下载完成后意外退出时，先完整核验再决定是否需要联网。
        if offset > 0
            && offset <= limit
            && (offset == limit || !exact)
            && part.digest((hash.len() * 4) as u16, job)?.finish() == hash
        {
            return Ok(offset);
        }
        if offset >= limit {
            part.reset()?;
            offset = 0;
        }
    }
    let mut length = limit;
    let mut hops = 0;
    let mut response = loop {
        let mut request = client
            .get(url.clone())
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::CACHE_CONTROL, "no-store");
        if offset != 0 {
            request = request.header(header::RANGE, format!("bytes={offset}-"));
        }
        if source == Source::LoaderRetry {
            request = request.version(reqwest::Version::HTTP_11);
        }
        let reply = timeout(wait, request.send())
            .await
            .context("等待下载连接超时。")?
            .map_err(reqwest::Error::without_url)?;
        if reply.status() == StatusCode::OK {
            // 服务器忽略 Range 时完整响应从头写入，绝不拼接到旧断点之后。
            if offset != 0 {
                part.as_deref_mut().unwrap().reset()?;
                offset = 0;
            }
            break reply;
        }
        if offset != 0
            && matches!(
                reply.status(),
                StatusCode::PARTIAL_CONTENT | StatusCode::RANGE_NOT_SATISFIABLE
            )
        {
            if let Some(total) = range_total(&reply, offset, limit, exact) {
                length = total;
                break reply;
            }
            // 错误区间不参与写入。仅在有断点时允许一次无 Range 重试。
            part.as_deref_mut().unwrap().reset()?;
            offset = 0;
            continue;
        }
        let status = reply.status().as_u16();
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Err(DownloadStatus(status).into());
        }
        ensure!(hops < 5, "下载重定向次数超限。");
        let location = reply
            .headers()
            .get(header::LOCATION)
            .context("分发地址为空。")?
            .to_str()?;
        let next = url.join(location)?;
        let allowed = match source {
            Source::Official => next.host_str() == origin.host_str() && official(&next),
            Source::Mirror => mirror_redirect(&next, origin, expected),
            _ => false,
        };
        ensure!(allowed, "分发节点不符合下载规则。");
        url = next;
        hops += 1;
    };

    // 有无 Content-Length 都要累计真实字节数，连分块响应也不能超过上限。
    ensure!(
        response.content_length().is_none_or(|n| n <= limit),
        "文件大小超过预期。"
    );
    let limit = length;
    let mut received = offset;
    if let Some(file) = progress {
        file.received(offset);
    }
    let mut reported = Instant::now();
    // 小文件保持原有流式校验，大文件最后从同一分片句柄核验全部内容。
    let mut digest = expected
        .filter(|_| part.is_none())
        .map(|hash| Digest::new((hash.len() * 4) as u16))
        .transpose()?;
    // 只有首轮镜像资源才允许测速切换，后续重试保留独立的完整下载机会。
    let mut watch = asset.filter(|_| source == Source::Mirror && large);
    let mut sample = (Instant::now(), offset);
    let mut last_data = sample.0;
    let mut probe = None;
    loop {
        // 每次收到小片段也不重置测速窗口，防止少量数据持续抵消读超时。
        if let Some(route) = watch
            && sample.0.elapsed() >= SAMPLE
        {
            let elapsed = sample.0.elapsed();
            let bytes = received - sample.1;
            if route.try_switch(bytes, limit - received, elapsed) {
                let rate = bytes as f64 / elapsed.as_secs_f64();
                eprintln!(
                    "BMCLAPI 资源持续低速（{:.1} KiB/s），从第 {received} 字节切换到官方源。",
                    rate / 1024.
                );
                drop(response);
                let start = Instant::now();
                response = resume_asset(client, origin, received, limit).await?;
                wait = Duration::from_secs(35);
                last_data = Instant::now();
                watch = None;
                probe = Some((route, start, received, rate));
            } else {
                sample = (Instant::now(), received);
            }
        }
        // 连接彻底停住时也能触发测速。对无需测速的文件继续沿用原来的连续读超时。
        let duration = if watch.is_some() {
            SAMPLE
                .saturating_sub(sample.0.elapsed())
                .min(wait.saturating_sub(last_data.elapsed()))
        } else {
            wait
        };
        let next = timeout(duration, response.chunk()).await;
        if next.is_err() && watch.is_some() {
            ensure!(last_data.elapsed() < wait, "读取游戏文件超时。");
            continue;
        }
        let Some(chunk) = next
            .context("读取游戏文件超时。")?
            .map_err(reqwest::Error::without_url)?
        else {
            break;
        };
        last_data = Instant::now();
        ensure!(
            chunk.len() as u64 <= limit - received,
            "下载内容超出预期大小。"
        );
        if let Some(hasher) = &mut digest {
            hasher.update(&chunk);
        }
        if let Some(job) = job {
            job.received(chunk.len() as u64)?;
        }
        if let Some(part) = part.as_deref_mut() {
            part.file.write_all(&chunk).context("无法写入游戏分片。")?;
        } else {
            sink.write_all(&chunk).context("无法写入游戏文件。")?;
        }
        received += chunk.len() as u64;
        if let Some((route, start, offset, old_rate)) = probe
            && received - offset >= 128 * 1024
        {
            // 把建连时间计入比较。确认官方节点更快后，后续资源才直接走官方，已完成的字节不重复计量。
            if (received - offset) as f64 / start.elapsed().as_secs_f64() > old_rate * 1.25 {
                route.official.set(true);
            }
            probe = None;
        }
        // 每块照常写入并计算摘要，跨线程只发送抽样后的累计字节。完成标记留给校验和落盘成功的调用方。
        if let Some(file) = progress
            && received < limit
            && reported.elapsed() >= Duration::from_millis(80)
        {
            file.received(received);
            reported = Instant::now();
        }
    }
    if let (Some(part), Some(hash), Some(job)) = (part, expected, job) {
        ensure!(
            (!exact && offset == 0) || received == limit,
            "下载区间不完整。"
        );
        part.file.flush()?;
        if part.digest((hash.len() * 4) as u16, job)?.finish() != hash {
            // 分片来自不受信任的本机缓存，核验失败后必须从头获取。
            part.reset()?;
            anyhow::bail!("下载文件摘要不一致，已重置断点。");
        }
    }
    if let (Some(validator), Some(sha1)) = (digest, expected) {
        ensure!(validator.finish() == sha1, "游戏文件 SHA-1 校验失败。");
    }
    Ok(received)
}

/// 身份和长度都由安装计划固定，镜像无权改动。清单本身只有官方端点的应答可进入可信缓存。
pub(super) async fn mojang(
    client: &Client,
    url: &Url,
    mirror: bool,
    limit: u64,
    sha1: Option<&str>,
    sink: &mut impl Write,
    file: Option<(&TrackedFile<'_>, Option<&AssetRoute>)>,
    job: &Job,
    part: Option<&mut Part>,
) -> Result<u64> {
    ensure!(
        official(url) && sha1.is_none_or(valid_sha1),
        "游戏资源地址或摘要无效。"
    );
    let source = if mirror {
        Source::Mirror
    } else {
        Source::Official
    };
    let (progress, asset) = file.map_or((None, None), |(file, route)| (Some(file), route));
    transfer(
        client,
        url,
        source,
        limit,
        sha1,
        sink,
        progress,
        asset,
        Some(job),
        part,
        true,
    )
    .await
}

/// 只接受清单中的两个官方 Maven 仓库。要求 URL 与原文完全一致，拒绝解析器会合并的
/// 父目录、反斜线和空白；逐段检查也排除了编码分隔符、查询参数与空路径。
fn neo_maven_origin(address: &str) -> Result<Url> {
    let origin = Url::parse(address)?;
    let path = maven_path(&origin).context("NeoForge 依赖仓库无效。")?;
    ensure!(
        secure(&origin)
            && origin.as_str() == address
            && origin.query().is_none()
            && (path.ends_with(".jar") || path.ends_with(".zip"))
            && crate::packs::safe_relative(path)
            && path.split('/').all(super::valid_id),
        "NeoForge 依赖地址或文件类型无效。"
    );
    Ok(origin)
}

/// 调用方仅在玩家启用 BMCLAPI 且已核实官方清单后使用。失败交回调用方决定是否改走原站，
/// 这里绝不向镜像请求校验值，也不放宽原版文件的来源白名单。
pub(super) async fn neo_maven(
    client: &Client,
    address: &str,
    size: u64,
    sha1: &str,
    progress: Option<&TrackedFile<'_>>,
    job: &Job,
) -> Result<Vec<u8>> {
    let origin = neo_maven_origin(address)?;
    // 和 Forge 运行库一样限制单件大小。传输层逐块计数、更新 SHA-1 并拒绝超过清单上限的正文。
    ensure!(
        (1..=256 * 1024 * 1024).contains(&size) && valid_sha1(sha1),
        "NeoForge 依赖大小或摘要无效。"
    );
    let mut bytes = Vec::new();
    let mut part = loader_part(sha1, size)?;
    let received = transfer(
        client,
        &origin,
        Source::Mirror,
        size,
        Some(sha1),
        &mut bytes,
        progress,
        None,
        Some(job),
        part.as_mut(),
        true,
    )
    .await?;
    if let Some(part) = part {
        bytes = read_part(part, size, sha1)?;
    }
    // 没有 Content-Length 的分块响应也必须完整，最终写盘及进度完成通知由调用方负责。
    ensure!(received == size, "NeoForge 依赖长度与清单不符。");
    Ok(bytes)
}

/// 保留状态码以便区分临时网关故障和已下架版本，不显示上游的错误正文。
#[derive(Debug)]
struct DownloadStatus(u16);

impl std::fmt::Display for DownloadStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HTTP {}", self.0)
    }
}

impl std::error::Error for DownloadStatus {}

/// 仅在按游戏版本查询可用构建时，404 表示没有对应的加载器清单。
/// 安装阶段的 404 仍应作为文件缺失上报，不能退回原版继续安装。
pub(super) fn missing(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<DownloadStatus>()
        .is_some_and(|status| status.0 == 404)
}

fn transient(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<DownloadStatus>()
        .is_some_and(|status| matches!(status.0, 408 | 502 | 503 | 504))
        || error.is::<tokio::time::error::Elapsed>()
        || error
            .downcast_ref::<reqwest::Error>()
            .is_some_and(|e| e.is_connect() || e.is_timeout() || e.is_body())
}

// 加载器以经过核验的固定摘要为键，暂存于当前启动器数据目录。
fn loader_part(hash: &str, limit: u64) -> Result<Option<Part>> {
    if limit < 1024 * 1024 {
        return Ok(None);
    }
    let root = crate::io::launcher_dir()?.join("data");
    match Part::open(&root, hash) {
        Ok(value) => Ok(Some(value)),
        Err(error) => {
            eprintln!("无法使用加载器断点，将完整下载，{error:#}");
            Ok(None)
        }
    }
}
// 交给加载器的内存副本再次按原始摘要核验。成功后才允许释放暂存分片。
fn read_part(mut part: Part, limit: u64, hash: &str) -> Result<Vec<u8>> {
    use std::io::{Read, Seek};
    let mut bytes = Vec::new();
    part.file.rewind()?;
    part.file
        .as_file_mut()
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    let mut digest = Digest::new((hash.len() * 4) as u16)?;
    digest.update(&bytes);
    ensure!(
        bytes.len() as u64 <= limit && digest.finish() == hash,
        "加载器文件已变化。"
    );
    part.file.disable_cleanup(false);
    Ok(bytes)
}

/// 加载器元数据和官方安装器有单独的严格大小上限。仅临时网络故障重试一次，第二次使用 HTTP/1.1。
pub(super) async fn loader(client: &Client, address: &str, limit: u64) -> Result<Vec<u8>> {
    loader_file(client, address, limit, None, None).await
}

/// 依赖下载与普通加载器请求共用仓库校验、大小上限和重试规则。元数据请求不登记文件明细。
pub(super) async fn loader_file(
    client: &Client,
    address: &str,
    limit: u64,
    progress: Option<&TrackedFile<'_>>,
    trusted: Option<(&Job, &str, bool)>,
) -> Result<Vec<u8>> {
    let url = Url::parse(address)?;
    ensure!(loader_url(&url) && limit > 0, "加载器仓库或文件大小无效。");
    let mut bytes = Vec::new();
    let mut part = if let Some((_, hash, _)) = trusted {
        loader_part(hash, limit)?
    } else {
        None
    };
    for source in [Source::Loader, Source::LoaderRetry] {
        match transfer(
            client,
            &url,
            source,
            limit,
            trusted.map(|t| t.1),
            &mut bytes,
            progress,
            None,
            trusted.map(|t| t.0),
            part.as_mut(),
            trusted.is_some_and(|t| t.2),
        )
        .await
        {
            Ok(_) => break,
            Err(error) if source == Source::Loader && transient(&error) => {
                // 新连接从头接收，不能把上一份未完成的正文叠加到重试进度。
                bytes.clear();
                if let Some(file) = progress {
                    file.received(0);
                }
                sleep(Duration::from_millis(600)).await;
            }
            Err(error) => {
                return Err(error).with_context(|| format!("加载器下载失败，{address}。"));
            }
        }
    }
    if let (Some(part), Some((_, hash, _))) = (part, trusted) {
        bytes = read_part(part, limit, hash)?;
    }
    ensure!(!bytes.is_empty(), "加载器返回空文件。");
    Ok(bytes)
}

/// Maven 仓库有的只返回散列，有的还附带文件名；只读取第一个完整的十六进制字段。
pub(super) async fn maven_sha1(client: &Client, address: &str) -> Result<String> {
    let bytes = loader(client, &format!("{address}.sha1"), 1024).await?;
    let hash = std::str::from_utf8(&bytes)?
        .split_ascii_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    ensure!(valid_sha1(&hash), "Maven 仓库未提供有效的 SHA-1 摘要。");
    Ok(hash)
}

#[test]
fn game_resume_verifies_saved_prefix_and_range() -> Result<()> {
    use std::net::TcpListener;
    // 仅在临时目录构造原版摘要分片，首次写入后释放句柄模拟重新打开程序。
    let dir = tempfile::tempdir()?;
    let hash = "a9993e364706816aba3e25717850c26c9cd0d89d";
    let job = Job::new(&egui::Context::default(), "测试续传");
    for corrupt in [true, false] {
        let mut part = Part::open(dir.path(), hash)?;
        part.file.write_all(if corrupt { b"z" } else { b"a" })?;
        drop(part);
        let mut reopened = Part::open(dir.path(), hash)?;
        // 本地回环服务只返回剩余区间，验证实际 Range 头以及错误前缀会被拒绝。
        let server = TcpListener::bind("127.0.0.1:0")?;
        let url = Url::parse(&format!("http://{}/test", server.local_addr()?))?;
        let reply = std::thread::spawn(move || -> Result<()> {
            let (mut socket, _) = server.accept()?;
            socket.set_read_timeout(Some(Duration::from_secs(3)))?;
            let mut request = String::new();
            for line in std::io::BufRead::lines(std::io::BufReader::new(&socket)) {
                let line = line?;
                if line.is_empty() {
                    break;
                }
                request.push_str(&line.to_ascii_lowercase());
            }
            assert!(request.contains("range: bytes=1-"));
            socket.write_all(
                b"HTTP/1.1 206 Partial Content\r\nContent-Length: 2\r\nContent-Range: bytes 1-2/3\r\nConnection: close\r\n\r\nbc",
            )?;
            Ok(())
        });
        let result = crate::io::run(&job, async {
            let client = Client::builder().no_proxy().build()?;
            transfer(
                &client,
                &url,
                Source::Official,
                3,
                Some(hash),
                &mut std::io::sink(),
                None,
                None,
                Some(&job),
                Some(&mut reopened),
                true,
            )
            .await
        });
        reply.join().unwrap()?;
        if corrupt {
            assert!(result.is_err());
            assert_eq!(reopened.file.as_file().metadata()?.len(), 0);
        } else {
            assert_eq!(result?, 3);
            let path = dir.path().join("ok.jar");
            drop(reopened.file.persist(&path)?);
            assert_eq!(std::fs::read(path)?, b"abc");
        }
    }
    Ok(())
}

#[test]
fn neo_maven_routes() -> Result<()> {
    // 在本机核对两种官方根目录、分发节点和文件后缀，无需实际连接镜像或下载依赖。
    let hash = "a9993e364706816aba3e25717850c26c9cd0d89d";
    for (base, path) in [
        (
            "https://maven.neoforged.net/releases/",
            "net/neoforged/neoform/1.21/neoform-1.21.zip",
        ),
        (
            "https://libraries.minecraft.net/",
            "org/ow2/asm/asm/9.7/asm-9.7.jar",
        ),
    ] {
        let origin = neo_maven_origin(&format!("{base}{path}"))?;
        assert_eq!(mirror_of(&origin)?.path(), format!("/maven/{path}"));
        for host in ["mirrors.cernet.edu.cn", "chinanet.mirrors.ustc.edu.cn"] {
            let next = Url::parse(&format!("https://{host}/bmclapi/{path}"))?;
            assert!(mirror_redirect(&next, &origin, Some(hash)));
            assert!(!mirror_redirect(
                &next.join("other.jar")?,
                &origin,
                Some(hash)
            ));
        }
        // 不允许路径规范化改变原始坐标，也不能用镜像下载清单或摘要本身。
        for suffix in ["../bad.jar", "%2e%2e/bad.jar", "bad.jar?x", "bad.jar.sha1"] {
            assert!(neo_maven_origin(&format!("{base}{suffix}")).is_err());
        }
    }
    assert!(neo_maven_origin("https://maven.neoforged.net/snapshots/bad.jar").is_err());
    let prism = Url::parse("https://meta.prismlauncher.org/v1/net.neoforged/21.1.1.json")?;
    assert!(loader_url(&prism));
    assert!(!loader_url(&prism.join("sub/21.1.1.json")?));
    Ok(())
}

#[test]
fn parallel_game_changes_during_download() -> Result<()> {
    // 模拟原版资源下载，第一条连接保持等待。此时调高并发必须主动唤醒队列，不能依赖文件结束事件。
    let (limits, settings) = tokio::sync::watch::channel(1);
    let job = Job::with_downloads(&egui::Context::default(), "校验与下载", settings);
    crate::io::run(&job, async {
        let (start, mut events) = tokio::sync::mpsc::unbounded_channel();
        let release = tokio::sync::Notify::new();
        let tasks = (0..3).map(|index| {
            let (start, release, limits) = (&start, &release, &limits);
            async move {
                start.send(index)?;
                if index == 0 {
                    release.notified().await;
                } else if index == 1 {
                    limits.send_replace(1);
                }
                Ok(())
            }
        });
        let download = queue(&job, tasks, [], 6, |_| {});
        let adjust = async {
            assert_eq!(events.recv().await, Some(0));
            assert!(events.try_recv().is_err());
            limits.send_replace(2);
            assert_eq!(events.recv().await, Some(1));
            // 第二个连接结束时已降回单路，必须等第一个完成才允许第三个启动。
            assert!(
                timeout(Duration::from_millis(40), events.recv())
                    .await
                    .is_err()
            );
            release.notify_one();
            assert_eq!(events.recv().await, Some(2));
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(3), async {
            tokio::try_join!(download, adjust)
        })
        .await??;
        Ok(())
    })
}
