//! 游戏下载的公共传输层。无凭据请求按跳检查目的地，续传只接受与清单精确匹配的区间。

use super::{
    DownloadKind,
    network::{self, Concurrency, Observation},
    plan::{LIBRARIES, RESOURCES, official, secure},
    valid_sha1,
};
use crate::{
    io::resume::{Part, range_total},
    job::{Connection, Job, TrackedFile},
    mmc::Digest,
};
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use reqwest::{Client, StatusCode, header};
use std::{
    io::Write,
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};
use url::Url;

const MIRROR: &str = "bmclapi2.bangbang93.com";

// 在完整窗口内每路不足 64 KiB/s 才考虑换源，避免刚握手或偶尔抖动就切换。
const SAMPLE: Duration = Duration::from_secs(3);
const SLOW_RATE: u64 = 2 * 1024 * 1024;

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
    let mut tuning = Concurrency::new(slice, job.game_network_totals());
    let mut observe = tokio::time::interval(Duration::from_secs(2));
    observe.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    struct Reset<'a>(&'a Job);
    impl Drop for Reset<'_> {
        fn drop(&mut self) {
            self.0.set_game_slots(0);
        }
    }
    let _reset = Reset(job);
    loop {
        job.check()?;
        // 调低时留住已下载的数据，仅暂停派发。调高时一次补齐空出的名额，仍遵守各类型的内存上限。
        let maximum = (*limits.borrow_and_update()).min(ceiling);
        let limit = tuning.limit(maximum);
        job.set_game_slots(limit);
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
            _ = observe.tick() => {
                let queued = pending.peek().is_some() || small.peek().is_some();
                let now = Instant::now();
                let totals = job.game_network_totals();
                // 长暂停会使采样窗口失真。主动限速时不比较吞吐，仍处理真实服务端故障。
                if job.paused() {
                    tuning.reset_sample(now, totals);
                } else {
                    tuning.sample(now, totals, maximum, queued && active.len() >= limit && !job.rate_limited());
                }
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
        Some(LIBRARIES | "maven.minecraftforge.net" | "maven.fabricmc.net") => {
            origin.path().strip_prefix('/')
        }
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
    let host = next.host_str().unwrap_or_default();
    let open = open_bmcl_node(host);
    // 开放分发平台的节点可使用自己的 HTTPS 端口。其他域名沿用标准端口的约束。
    if !secure(next)
        && !(open
            && next.scheme() == "https"
            && next.port().is_some_and(|port| port >= 1024)
            && next.username().is_empty()
            && next.password().is_none()
            && next.fragment().is_none())
    {
        return false;
    }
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
    (open || host.starts_with("bmclapi") || host.contains(".bmclapi."))
        && host.matches('.').count() >= 2
        && (next.path() == format!("/download/{hash}")
            || next.path() == format!("/openbmclapi/{}/{hash}", &hash[..2]))
}

fn open_bmcl_node(host: &str) -> bool {
    // 只放行 OpenBMCLAPI 在分发平台域名下签发的节点子域。
    host.strip_suffix(".openbmclapi.933.moe").is_some_and(|id| {
        id.len() == 24
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn manifest_node_hash(origin: &Url, from: &Url, next: &Url) -> Option<String> {
    // 版本总清单没有 Mojang 预发摘要。只从固定镜像入口的首个分发跳转获取摘要，
    // 此摘要只用于确认本次浏览/测速的正文，不能成为安装、缓存或可执行文件的信任依据。
    if origin.as_str() != super::install::MANIFEST || from != &mirror_of(origin).ok()? {
        return None;
    }
    let hash = next.path().rsplit('/').next().filter(|s| valid_sha1(s))?;
    mirror_redirect(next, origin, Some(hash)).then(|| hash.to_owned())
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

impl Source {
    fn mirror(self) -> bool {
        self == Self::Mirror
    }

    fn wait(self, large: bool) -> Duration {
        Duration::from_secs(match self {
            Self::Mirror if large => 18,
            Self::Mirror => 8,
            Self::Official if large => 35,
            Self::Official => 15,
            Self::Loader | Self::LoaderRetry => 30,
        })
    }
}

struct Attempt {
    source: Source,
    kind: Option<DownloadKind>,
    // 一份文件只持有一路连接许可。暂停可撤销许可，但不丢弃已打开的响应、摘要或断点。
    connection: Option<Connection>,
    switch_to: Option<Source>,
    started: Instant,
    bytes: u64,
    previous: Option<(Source, u64)>,
}

/// 只有校验通过的实际网络正文参与近期速度统计。限流、超时与文件缺失分别处理。
async fn observed_transfer(
    client: &Client,
    origin: &Url,
    mut selected: impl std::borrow::BorrowMut<Source>,
    limit: u64,
    expected: Option<&str>,
    sink: &mut impl Write,
    progress: Option<&TrackedFile<'_>>,
    kind: Option<DownloadKind>,
    switch_to: Option<Source>,
    job: Option<&Job>,
    part: Option<&mut Part>,
    exact: bool,
) -> Result<u64> {
    // 同时安装多个实例时，所有游戏文件、模组附件及分段仍共同遵守下载并发数。
    // 排队耗时不参与网络测速，连接释放后由作用域自动归还名额。
    let connection = if let (Some(_), Some(job)) = (kind, job) {
        Some(crate::packs::game_slot(job).await?)
    } else {
        None
    };
    // 加载器等入口仍按值传入来源；需要跟踪低速换源的调用方传入可回写的来源。
    let source = *selected.borrow_mut();
    let mut attempt = Attempt {
        source,
        kind,
        connection,
        switch_to,
        started: Instant::now(),
        bytes: 0,
        previous: None,
    };
    // 主动测速显式跳过近期记录。正常任务遵守同来源刚收到的限流等待时间。
    if let Some(kind) = kind
        && (source.mirror() || !matches!(kind, DownloadKind::Maven))
    {
        // 官方 Maven 文件来自多个独立仓库。某个仓库限流不应拦截另一个仓库的请求。
        network::check_rate_limit(kind, source.mirror())?;
    }
    let result = transfer(
        client,
        origin,
        &mut attempt,
        limit,
        expected,
        sink,
        progress,
        job,
        part,
        exact,
    )
    .await;
    // 换源请求发出前就已更新 source。即使第二站连接失败、没有速度样本，也要回传实际站点。
    *selected.borrow_mut() = attempt.source;
    if let Some(kind) = kind
        && !job.is_some_and(Job::cancelled)
    {
        let outcome = match &result {
            Ok(_) if attempt.bytes != 0 && !job.is_some_and(Job::rate_limited) => {
                Some(Observation::Success(
                    (attempt.bytes as f64 / attempt.started.elapsed().as_secs_f64().max(0.001))
                        as u64,
                ))
            }
            Err(error) => network_failure(error),
            _ => None,
        };
        if let Some(outcome) = outcome {
            if matches!(outcome, Observation::Success(_))
                && let Some((source, speed)) = attempt.previous
            {
                // 只有拼接后的整文件校验通过，才把换源前的样本纳入统计。
                record_outcome(kind, source, Observation::Success(speed), job);
            }
            record_outcome(kind, attempt.source, outcome, job);
        }
    }
    result
}

fn record_outcome(kind: DownloadKind, source: Source, outcome: Observation, job: Option<&Job>) {
    network::record(kind, source.mirror(), outcome);
    if let Some(job) = job {
        match outcome {
            Observation::Throttled(_) => job.game_network_error(true),
            Observation::Timeout => job.game_network_error(false),
            Observation::Success(_) => (),
        }
    }
}

/// 错误页不会作为可执行文件写入。满足条件的大文件可以切换来源并保留断点。
async fn transfer(
    client: &Client,
    origin: &Url,
    attempt: &mut Attempt,
    limit: u64,
    expected: Option<&str>,
    sink: &mut impl Write,
    progress: Option<&TrackedFile<'_>>,
    job: Option<&Job>,
    mut part: Option<&mut Part>,
    exact: bool,
) -> Result<u64> {
    let large = limit >= 1024 * 1024;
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
    // 有独占分片、可信摘要和已知总长度时才主动跨源。未知长度的包仍可在失败后按严格区间恢复。
    let mut alternate = attempt
        .switch_to
        .filter(|_| large && exact && part.is_some() && expected.is_some());
    let mut manifest_hash = None;
    let (mut response, mut length) = request_body(
        client,
        origin,
        attempt.source,
        attempt.connection.as_ref(),
        large,
        limit,
        expected,
        &mut manifest_hash,
        exact,
        &mut offset,
        part.as_deref_mut(),
        progress,
    )
    .await?;
    let mut received = offset;
    let mut reported = Instant::now();
    let trusted_hash = expected.or(manifest_hash.as_deref());
    let mut digest = trusted_hash
        .filter(|_| part.is_none())
        .map(|hash| Digest::new((hash.len() * 4) as u16))
        .transpose()?;
    let mut sample = (Instant::now(), received);
    let mut last_data = sample.0;
    loop {
        // 同一个运行时可能同时挂起多个文件。逐个异步重排，先拿到许可的文件可以独自读完并归还。
        if let Some(slot) = &attempt.connection && slot.ready().await? {
            // 暂停和重新排队不是网络空闲，也不应触发低速探测。保留原字节位置与摘要状态。
            last_data = Instant::now();
            sample = (last_data, received);
            attempt.started = last_data;
            attempt.bytes = 0;
        }
        // 用固定窗口判断低速，收到少量字节不能持续推迟检测。主动限速的任务不会因此换源。
        if let Some(other) = alternate
            && sample.0.elapsed() >= SAMPLE
        {
            let speed = (received - sample.1) as f64 / sample.0.elapsed().as_secs_f64();
            if length - received >= 256 * 1024
                && speed < SLOW_RATE as f64
                && !job.is_some_and(Job::rate_limited)
                && attempt
                    .kind
                    .is_some_and(|kind| network::probe(kind, other.mirror()))
            {
                // 先释放旧响应，再用相同文件句柄请求剩余区间。忽略 Range 的 200 响应会重置该句柄。
                eprintln!("游戏文件持续低速，从第 {received} 字节尝试另一下载源。");
                drop(response);
                offset = received;
                let previous = attempt.source;
                attempt.source = other;
                attempt.started = Instant::now();
                attempt.bytes = 0;
                alternate = None;
                (response, length) = request_body(
                    client,
                    origin,
                    other,
                    attempt.connection.as_ref(),
                    large,
                    limit,
                    expected,
                    &mut None,
                    exact,
                    &mut offset,
                    part.as_deref_mut(),
                    progress,
                )
                .await?;
                if offset == received && received > sample.1 {
                    attempt.previous = Some((previous, speed as u64));
                }
                received = offset;
                last_data = Instant::now();
            }
            sample = (Instant::now(), received);
        }
        let wait = attempt.source.wait(large);
        let stalled = wait.saturating_sub(last_data.elapsed());
        let duration = if alternate.is_some() {
            SAMPLE.saturating_sub(sample.0.elapsed()).min(stalled)
        } else {
            stalled
        };
        // 已挂起的读取再次被唤醒时也要复核许可。失效时不消费正文，重新排队并重置空闲计时。
        let Some(next) = Connection::read(
            attempt.connection.as_ref(),
            timeout(duration, response.chunk()),
        ).await else {
            continue;
        };
        if next.is_err() && alternate.is_some() && last_data.elapsed() < wait {
            continue;
        }
        let Some(chunk) = next
            .context("读取游戏文件超时。")?
            .map_err(reqwest::Error::without_url)?
        else {
            break;
        };
        ensure!(
            chunk.len() as u64 <= length - received,
            "下载内容超出预期大小。"
        );
        if let Some(hasher) = &mut digest {
            hasher.update(&chunk);
        }
        if let Some(job) = job {
            if attempt.kind.is_some() {
                job.game_bytes(chunk.len() as u64);
            }
            job.received(chunk.len() as u64)?;
        }
        if let Some(part) = part.as_deref_mut() {
            part.file.write_all(&chunk).context("无法写入游戏分片。")?;
        } else {
            sink.write_all(&chunk).context("无法写入游戏文件。")?;
        }
        received += chunk.len() as u64;
        attempt.bytes += chunk.len() as u64;
        last_data = Instant::now();
        if let Some(file) = progress
            && reported.elapsed() >= Duration::from_millis(80)
        {
            file.received(received);
            reported = last_data;
        }
    }
    ensure!(
        (!exact && offset == 0) || received == length,
        "下载区间不完整。"
    );
    if let (Some(part), Some(hash), Some(job)) = (part, expected, job) {
        part.file.flush()?;
        if part.digest((hash.len() * 4) as u16, job)?.finish() != hash {
            // 前半段和后半段可能来自不同站点。只有整份文件的可信摘要匹配才允许发布。
            part.reset()?;
            anyhow::bail!("下载文件摘要不一致，已重置断点。");
        }
    }
    if let (Some(validator), Some(hash)) = (digest, trusted_hash)
        && validator.finish() != hash
    {
        if manifest_hash.is_some() {
            return Err(MirrorManifestDigest.into());
        }
        anyhow::bail!("游戏文件 SHA-1 校验失败。");
    }
    Ok(received)
}

/// 首次连接、断点恢复及换源共用同一套跳转和区间规则，不重复实现 Range 检查。
async fn request_body(
    client: &Client,
    origin: &Url,
    source: Source,
    connection: Option<&Connection>,
    large: bool,
    limit: u64,
    expected: Option<&str>,
    manifest_hash: &mut Option<String>,
    exact: bool,
    offset: &mut u64,
    mut part: Option<&mut Part>,
    progress: Option<&TrackedFile<'_>>,
) -> Result<(reqwest::Response, u64)> {
    let mut url = if source.mirror() {
        mirror_of(origin)?
    } else {
        origin.clone()
    };
    let wait = source.wait(large);
    let mut length = limit;
    let mut hops = 0;
    let mut ranged = *offset != 0;
    if let Some(file) = progress {
        file.source(source.mirror(), *offset);
    }
    let response = loop {
        // 摘要复查、重定向或区间回退期间也可能暂停，每次发出请求前都先确认本路仍有许可。
        if let Some(slot) = connection {
            slot.ready().await?;
        }
        let mut request = client
            .get(url.clone())
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::CACHE_CONTROL, "no-store");
        if ranged {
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
            // 先检查完整响应再丢弃断点，错误页或超长响应不应覆盖已收字节。
            ensure!(
                reply
                    .content_length()
                    .is_none_or(|n| if exact { n == limit } else { n <= limit })
                    && reply
                        .headers()
                        .get_all(header::CONTENT_ENCODING)
                        .iter()
                        .all(|v| v.as_bytes().eq_ignore_ascii_case(b"identity")),
                "完整响应的长度或编码与预期不符。"
            );
            // 服务器忽略 Range 时完整响应从头写入，绝不拼接到旧断点之后。
            if *offset != 0 {
                part.as_deref_mut().unwrap().reset()?;
                *offset = 0;
                if let Some(file) = progress {
                    file.source(source.mirror(), *offset);
                }
            }
            break reply;
        }
        if ranged
            && matches!(
                reply.status(),
                StatusCode::PARTIAL_CONTENT | StatusCode::RANGE_NOT_SATISFIABLE
            )
        {
            if let Some(total) = range_total(&reply, *offset, limit, exact) {
                length = total;
                break reply;
            }
            // 只重试一次完整请求。它通过响应头检查之前保留断点，方便再换站恢复。
            ranged = false;
            drop(reply);
            continue;
        }
        let status = reply.status().as_u16();
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            let delay = reply
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .map(Duration::from_secs);
            return Err(DownloadStatus(status, delay).into());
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
            Source::Mirror => {
                if hops == 0 && expected.is_none() && next.host_str() != Some(MIRROR) {
                    *manifest_hash = manifest_node_hash(origin, &url, &next);
                }
                mirror_redirect(&next, origin, expected.or(manifest_hash.as_deref()))
            }
            _ => false,
        };
        ensure!(allowed, "分发节点不符合下载规则。");
        url = next;
        hops += 1;
    };

    // 先核对响应头，实际读取仍逐块计数，服务器无法用分块响应绕过上限。
    ensure!(
        response
            .content_length()
            .is_none_or(|n| n <= length - *offset),
        "文件大小超过预期。"
    );
    Ok((response, length))
}

/// 身份和长度都由安装计划固定，镜像无权改动。清单本身只有官方端点的应答可进入可信缓存。
pub(super) async fn mojang(
    client: &Client,
    url: &Url,
    mut selected: impl std::borrow::BorrowMut<bool>,
    limit: u64,
    sha1: Option<&str>,
    sink: &mut impl Write,
    file: Option<(&TrackedFile<'_>, DownloadKind, bool, bool)>,
    job: &Job,
    part: Option<&mut Part>,
) -> Result<u64> {
    ensure!(
        official(url) && sha1.is_none_or(valid_sha1),
        "游戏资源地址或摘要无效。"
    );
    // 只需指定起点的清单、测速和元数据仍传布尔值，资源下载通过可变引用接收终点。
    let mirror = *selected.borrow_mut();
    let mut source = if mirror {
        Source::Mirror
    } else {
        Source::Official
    };
    let (progress, kind, alternate, exact) = file.map_or(
        (None, None, None, sha1.is_some()),
        |(file, kind, allow_switch, exact)| {
            (
                Some(file),
                Some(kind),
                allow_switch.then_some(if mirror {
                    Source::Official
                } else {
                    Source::Mirror
                }),
                exact,
            )
        },
    );
    let result = observed_transfer(
        client,
        url,
        &mut source,
        limit,
        sha1,
        sink,
        progress,
        kind,
        alternate,
        Some(job),
        part,
        exact,
    )
    .await;
    // 先同步最终来源再原样返回结果，不能用问号提前丢掉失败请求的归属。
    *selected.borrow_mut() = source.mirror();
    result
}

/// 只接受清单中的两个官方 Maven 仓库。要求 URL 与原文完全一致，拒绝解析器会合并的
/// 父目录、反斜线和空白；逐段检查也排除了编码分隔符、查询参数与空路径。
fn neo_maven_origin(address: &str) -> Result<Url> {
    let origin = Url::parse(address)?;
    let path = maven_path(&origin).context("NeoForge 依赖仓库无效。")?;
    ensure!(
        secure(&origin)
            && matches!(origin.host_str(), Some(LIBRARIES | "maven.neoforged.net"))
            && origin.as_str() == address
            && origin.query().is_none()
            && (path.ends_with(".jar") || path.ends_with(".zip"))
            && crate::packs::safe_relative(path)
            && path.split('/').all(super::valid_id),
        "NeoForge 依赖地址或文件类型无效。"
    );
    Ok(origin)
}

/// NeoForge 同一文件的首选源、慢速探测和失败重试必须共享一次访问记录。
struct NeoSources {
    attempts: network::SourceAttempts,
    probe: bool,
}

impl NeoSources {
    fn new(mirror_first: bool, retries: u64) -> Self {
        Self {
            attempts: network::SourceAttempts::new(mirror_first, retries),
            probe: true,
        }
    }

    fn route(&mut self, retry: u64) -> (Source, Option<Source>) {
        // 首次换源不是重试。只有用掉重试额度再访问官方仓库时才强制 HTTP/1.1。
        let source = if self.attempts.mirror {
            Source::Mirror
        } else if retry == 0 {
            Source::Loader
        } else {
            Source::LoaderRetry
        };
        // 首次请求可以试探另一站，之后的切换只能由失败策略决定，不再绕过来源记录。
        let alternate = std::mem::take(&mut self.probe).then_some(if source.mirror() {
            Source::Loader
        } else {
            Source::Mirror
        });
        (source, alternate)
    }

    fn after_failure(&mut self, actual: Source, error: &anyhow::Error) -> Option<u64> {
        // 低速切换可能已经请求过第二站，按最后实际发出请求的来源结算。失败镜像对本件
        // 不再可用，但仍可首次回退官方；仅官方临时故障可在剩余预算内重试。
        self.attempts.record_transfer(actual.mirror());
        self.attempts
            .after_failure(DownloadKind::Maven, !actual.mirror(), error)
    }
}

/// 仅在已启用镜像且已核实官方清单时调用。镜像与原站共用可信摘要、断点和文件进度。
pub(super) async fn neo_maven(
    client: &Client,
    address: &str,
    size: u64,
    sha1: &str,
    progress: Option<&TrackedFile<'_>>,
    job: &Job,
) -> Result<Vec<u8>> {
    let origin = neo_maven_origin(address)?;
    // 单独检查回退资格。镜像支持的 ZIP 不一定允许从原站直接请求，不能借低速探测放宽限制。
    let official = loader_url(&origin);
    let first = network::preferred(DownloadKind::Maven, job.mirror());
    ensure!(job.mirror() && (first || official), "NeoForge 下载来源无效。");
    // 和 Forge 运行库一样限制单件大小。传输层逐块计数、更新 SHA-1 并拒绝超过清单上限的正文。
    ensure!(
        (1..=256 * 1024 * 1024).contains(&size) && valid_sha1(sha1),
        "NeoForge 依赖大小或摘要无效。"
    );
    let mut bytes = Vec::new();
    let mut part = loader_part(sha1, size)?;
    let mut sources = NeoSources::new(first, crate::library::network::retries());
    let mut retry = 0;
    let received = loop {
        // 有断点时沿用持锁分片；没有分片的小文件必须清空上一次未收完的内存正文。
        job.check()?;
        bytes.clear();
        let (mut source, alternate) = sources.route(retry);
        let result = observed_transfer(
            client,
            &origin,
            &mut source,
            size,
            Some(sha1),
            &mut bytes,
            progress,
            Some(DownloadKind::Maven),
            alternate.filter(|_| official),
            Some(job),
            part.as_mut(),
            true,
        )
        .await;
        match result {
            Ok(received) => break received,
            Err(error) => {
                job.check()?;
                if !official {
                    return Err(error);
                }
                let Some(next) = sources.after_failure(source, &error) else {
                    return Err(error).with_context(|| format!("NeoForge 文件下载失败，{address}。"));
                };
                retry = next;
                if let Some(file) = progress {
                    file.received(0);
                }
                // 备用站首访立即进行，额外重试沿用加载器的退避时间。
                if retry == 0 {
                    eprintln!("NeoForge 文件下载失败，改用另一来源，{error:#}");
                } else {
                    eprintln!("NeoForge 文件下载失败，将重试，{error:#}");
                    sleep(Duration::from_millis(600)).await;
                }
            }
        }
    };
    if let Some(part) = part {
        bytes = read_part(part, size, sha1)?;
    }
    // 没有 Content-Length 的分块响应也必须完整，最终写盘及进度完成通知由调用方负责。
    ensure!(received == size, "NeoForge 依赖长度与清单不符。");
    Ok(bytes)
}

/// 保留状态码以便区分临时网关故障和已下架版本，不显示上游的错误正文。
#[derive(Debug)]
struct DownloadStatus(u16, Option<Duration>);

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

pub(super) fn transient(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<DownloadStatus>()
        .is_some_and(|status| matches!(status.0, 408 | 502 | 503 | 504) && status.1.is_none())
        || error.is::<tokio::time::error::Elapsed>()
        || error
            .downcast_ref::<reqwest::Error>()
            .is_some_and(|e| e.is_connect() || e.is_timeout() || e.is_body())
}

#[derive(Debug)]
struct MirrorManifestDigest;

impl std::fmt::Display for MirrorManifestDigest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("镜像清单与分发节点声明的 SHA-1 不一致。")
    }
}

impl std::error::Error for MirrorManifestDigest {}

pub(super) fn retry_mirror_sample(error: &anyhow::Error) -> bool {
    // 重新向镜像入口请求清单时仍验证新的分发摘要。普通游戏文件的摘要不匹配仍立即拒收。
    transient(error) || error.is::<MirrorManifestDigest>()
}

fn network_failure(error: &anyhow::Error) -> Option<Observation> {
    if let Some(DownloadStatus(status, delay)) = error.downcast_ref::<DownloadStatus>()
        && (*status == 429 || matches!(*status, 403 | 503) && delay.is_some())
    {
        return Some(Observation::Throttled(
            delay.unwrap_or(Duration::from_secs(30)),
        ));
    }
    transient(error).then_some(Observation::Timeout)
}

pub(super) fn observe_list(
    mirror: bool,
    result: &Result<Vec<serde_json::Value>>,
    start: Instant,
    bytes: u64,
    job: &Job,
) {
    // 清单必须完成结构校验才记为成功。缺少对象或校验错误也不会误报为网络限流。
    if job.cancelled() {
        return;
    }
    let outcome = match result {
        Ok(_) => Some(Observation::Success(
            (bytes as f64 / start.elapsed().as_secs_f64().max(0.001)) as u64,
        )),
        Err(error) => network_failure(error),
    };
    if let Some(outcome) = outcome {
        network::record(DownloadKind::Manifest, mirror, outcome);
    }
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

/// 加载器元数据和官方安装器有单独的严格大小上限。仅重试临时网络故障，重试时使用 HTTP/1.1。
pub(super) async fn loader(client: &Client, address: &str, limit: u64) -> Result<Vec<u8>> {
    loader_file(client, address, limit, None, None).await
}

/// 仅替换已受信的 Maven 文件下载源，元数据和 SHA-1 均仍来自调用方核实的官方来源。
pub(super) async fn mirror_loader_file(
    client: &Client,
    address: &str,
    limit: u64,
    progress: Option<&TrackedFile<'_>>,
    (job, hash, exact): (&Job, &str, bool),
) -> Result<Vec<u8>> {
    let url = Url::parse(address)?;
    let path = maven_path(&url).context("该加载器依赖没有受支持的镜像。")?;
    ensure!(
        loader_url(&url)
            && url.as_str() == address
            && valid_sha1(hash)
            && (1..=256 * 1024 * 1024).contains(&limit)
            && (path.ends_with(".jar") || path.ends_with(".zip"))
            && crate::packs::safe_relative(path)
            && path.split('/').all(super::valid_id),
        "加载器镜像地址、文件大小或摘要无效。"
    );
    let mut bytes = Vec::new();
    let mut part = loader_part(hash, limit)?;
    let received = observed_transfer(
        client,
        &url,
        Source::Mirror,
        limit,
        Some(hash),
        &mut bytes,
        progress,
        Some(DownloadKind::Maven),
        Some(Source::Loader),
        Some(job),
        part.as_mut(),
        exact,
    )
    .await?;
    ensure!(
        received > 0 && (!exact || received == limit),
        "加载器镜像文件长度不符。"
    );
    if let Some(part) = part {
        bytes = read_part(part, limit, hash)?;
    }
    Ok(bytes)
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
    let retries = crate::library::network::retries();
    for attempt in 0..=retries {
        let source = if attempt == 0 { Source::Loader } else { Source::LoaderRetry };
        let other = trusted.and_then(|(job, hash, exact)| {
            (exact
                && job.mirror()
                && valid_sha1(hash)
                && url.as_str() == address
                && limit <= 256 * 1024 * 1024
                && maven_path(&url).is_some_and(|p| {
                    (p.ends_with(".jar") || p.ends_with(".zip"))
                        && crate::packs::safe_relative(p)
                        && p.split('/').all(super::valid_id)
                }))
            .then_some(Source::Mirror)
        });
        match observed_transfer(
            client,
            &url,
            source,
            limit,
            trusted.map(|t| t.1),
            &mut bytes,
            progress,
            trusted.map(|_| DownloadKind::Maven),
            other,
            trusted.map(|t| t.0),
            part.as_mut(),
            trusted.is_some_and(|t| t.2),
        )
        .await
        {
            Ok(_) => break,
            Err(error) if attempt < retries && transient(&error) => {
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
            observed_transfer(
                &client,
                &url,
                Source::Official,
                3,
                Some(hash),
                &mut std::io::sink(),
                None,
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
fn neo_fallback_never_probes_failed_mirror() {
    // 每个文件只允许一次镜像失败。即使是临时错误，也不能由低速探测绕回同一镜像。
    let temporary = anyhow::Error::from(DownloadStatus(503, None));
    let missing = anyhow::Error::from(DownloadStatus(404, None));
    // 关闭重试仍可首次回退官方，但不会因此多出一次访问镜像的机会。
    let mut once = NeoSources::new(true, 0);
    let (first, _) = once.route(0);
    assert_eq!(once.after_failure(first, &missing), Some(0));
    assert!(matches!(once.route(0), (Source::Loader, None)));
    assert_eq!(once.after_failure(Source::Loader, &temporary), None);
    for error in [&missing, &temporary] {
        let mut sources = NeoSources::new(true, 1);
        assert!(matches!(sources.route(0), (Source::Mirror, Some(Source::Loader))));
        assert_eq!(sources.after_failure(Source::Mirror, error), Some(0));
        assert!(matches!(sources.route(0), (Source::Loader, None)));
        assert_eq!(sources.after_failure(Source::Loader, &temporary), Some(1));
        assert!(matches!(sources.route(1), (Source::LoaderRetry, None)));
        assert_eq!(sources.after_failure(Source::LoaderRetry, &temporary), None);
    }
    // 原站先低速、探测镜像才失败时，两个地址都已访问过。零重试不重复请求任一站点。
    let mut sources = NeoSources::new(false, 0);
    assert!(matches!(sources.route(0), (Source::Loader, Some(Source::Mirror))));
    assert_eq!(sources.after_failure(Source::Mirror, &missing), None);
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
fn invalid_range_preserves_prefix_for_next_source() -> Result<()> {
    use std::net::TcpListener;
    // 首个节点返回错误区间且无法传完整文件。下一连接应继续请求原有断点。
    let dir = tempfile::tempdir()?;
    let hash = "a9993e364706816aba3e25717850c26c9cd0d89d";
    let mut part = Part::open(dir.path(), hash)?;
    part.file.write_all(b"a")?;
    let job = Job::new(&egui::Context::default(), "测试跨源续传");
    let replies: &[&[(&str, &[u8])]] = &[
        &[
            ("bytes=1-", b"HTTP/1.1 206 Partial Content\r\nContent-Length: 2\r\nContent-Range: bytes 0-1/3\r\nConnection: close\r\n\r\naa"),
            ("", b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
        ],
        &[("bytes=1-", b"HTTP/1.1 206 Partial Content\r\nContent-Length: 2\r\nContent-Range: bytes 1-2/3\r\nConnection: close\r\n\r\nbc")],
    ];
    std::thread::scope(|scope| -> Result<()> {
        for (index, replies) in replies.iter().enumerate() {
            let server = TcpListener::bind("127.0.0.1:0")?;
            let url = Url::parse(&format!("http://{}/file", server.local_addr()?))?;
            let peer = scope.spawn(move || -> Result<()> {
                server.set_nonblocking(true)?;
                for (range, response) in *replies {
                    let deadline = Instant::now() + Duration::from_secs(3);
                    let mut socket = loop {
                        match server.accept() {
                            Ok((socket, _)) => break socket,
                            Err(e)
                                if e.kind() == std::io::ErrorKind::WouldBlock
                                    && Instant::now() < deadline =>
                            {
                                std::thread::sleep(Duration::from_millis(5))
                            }
                            Err(e) => return Err(e.into()),
                        }
                    };
                    socket.set_nonblocking(false)?;
                    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
                    let mut actual = String::new();
                    for line in std::io::BufRead::lines(std::io::BufReader::new(&socket)) {
                        let line = line?.to_ascii_lowercase();
                        if line.is_empty() {
                            break;
                        }
                        if let Some(value) = line.strip_prefix("range: ") {
                            actual = value.to_owned();
                        }
                    }
                    assert_eq!(actual, *range);
                    socket.write_all(response)?;
                }
                Ok(())
            });
            let result = crate::io::run(&job, async {
                let client = Client::builder().no_proxy().build()?;
                observed_transfer(
                    &client,
                    &url,
                    Source::Official,
                    3,
                    Some(hash),
                    &mut std::io::sink(),
                    None,
                    None,
                    None,
                    Some(&job),
                    Some(&mut part),
                    true,
                )
                .await
            });
            peer.join().unwrap()?;
            if index == 0 {
                assert!(result.is_err());
                assert_eq!(part.file.as_file().metadata()?.len(), 1);
            } else {
                assert_eq!(result?, 3);
                assert_eq!(part.digest(160, &job)?.finish(), hash);
            }
        }
        Ok(())
    })
}

#[test]
fn open_bmcl_manifest_redirect_keeps_content_identity() -> Result<()> {
    let origin = Url::parse(super::install::MANIFEST)?;
    let first = mirror_of(&origin)?;
    let hash = "25d4dc261aa72ffd55db2ee31a812a27f18a4540";
    let address =
        format!("https://5ef49eb972ffef712f7e5234.openbmclapi.933.moe:4000/download/{hash}");
    let node = Url::parse(&address)?;
    // 只允许已知节点结构及完整摘要。清单首跳可以提供本次浏览的摘要，之后的节点必须沿用。
    assert_eq!(
        manifest_node_hash(&origin, &first, &node).as_deref(),
        Some(hash)
    );
    assert!(manifest_node_hash(&origin, &node, &node).is_none());
    assert!(!mirror_redirect(
        &node,
        &origin,
        Some("0000000000000000000000000000000000000000")
    ));
    for address in [
        address.replace("https://", "http://"),
        address.replace(":4000/", ":22/"),
        address.replace(".933.moe:", ".933.moe.example.net:"),
        address.replace("/download/", "/unexpected/"),
    ] {
        assert!(manifest_node_hash(&origin, &first, &Url::parse(&address)?).is_none());
    }
    assert!(manifest_node_hash(&origin.join("other.json")?, &first, &node).is_none());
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
