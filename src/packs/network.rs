//! 所有目录和文件传输都经过这里。工作线程复用 HTTPS 客户端，认证头由各来源独立附加。
mod curseforge;
mod partial;
pub(crate) mod segments;
pub(super) use curseforge::{authorized, curse_api, file_source, official_api};
pub(crate) use segments::game_slot;

use super::{Artifact, Origin, Project, Source, files};
use crate::{
    io::MAX_DOWNLOAD_PARALLELISM,
    job::{Connection, FileAction, Job},
    library::network::{Network, retries},
    mmc::Digest,
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Response, header};
use serde_json::Value;
use std::{
    collections::VecDeque,
    fmt,
    future::Future,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
use tokio::runtime::{Builder, Runtime};
use url::Url;

const METADATA_LIMIT: usize = 24 * 1024 * 1024;
const API_LIMIT: usize = 4 * 1024 * 1024;
const ICON_LIMIT: usize = 2 * 1024 * 1024;
// 只为频繁切换的目录页暂存最多 2 MiB 原始响应。大清单仍按原有限额校验、解析，但不驻留。
const CACHE_LIMIT: usize = 2 * 1024 * 1024;
// 缩略图与目录分开计量，连续翻页加载封面不会把刚读过的版本清单挤出缓存。
const ICON_CACHE_LIMIT: usize = 8 * 1024 * 1024;
const INDEX_HOST: &str = "www.modpackindex.com";
const VIDEO_COVER_HOST: &str = "i.ytimg.com";

// 后台任务通常只存活到本次翻页、解码或下载结束。所有任务共用长期存活的网络运行时，
// 这样切换页面不会销毁连接池，上一页的 TLS 连接还可继续承载同站点的 HTTP/2 请求。
// 创建客户端时不附加凭据。目录密钥仍只加到单独的官方请求，不会随连接转发。
static NETWORK: LazyLock<Result<Runtime>> = LazyLock::new(|| {
    Ok(Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("ko-pack-io")
        .enable_all()
        .build()?)
});

// 已在传输中的连接保持有效，新请求使用与当前代理及超时设置匹配的连接池。
type Pool = Mutex<Option<(Network, Client)>>;
fn pooled(pool: &Pool, large: bool) -> Result<Client> {
    let mut slot = pool.lock().expect("网络连接池锁异常");
    let current = Network::current();
    if let Some((settings, client)) = &*slot
        && settings == &current
    {
        return Ok(client.clone());
    }
    let client = crate::io::configured_client(&current, large)?;
    *slot = Some((current, client.clone()));
    Ok(client)
}

fn file_client(size: u64) -> Result<Client> {
    static LARGE: Pool = Mutex::new(None);
    if size >= files::MIB {
        return pooled(&LARGE, true);
    }
    static POOLS: [Pool; 4] = [const { Mutex::new(None) }; 4];
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let pool = &POOLS[NEXT.fetch_add(1, Ordering::Relaxed) % POOLS.len()];
    pooled(pool, false)
}

/// 同步工作线程仅等待自己的请求。套接字始终由公共运行时驱动，图片解码、哈希与磁盘写入
/// 仍然在调用线程执行；取消一个任务只丢弃它的请求，不影响其他页面和正在安装的文件。
pub(super) fn run<T, F: Future<Output = Result<T>>>(
    job: &Job,
    request: impl FnOnce(Client) -> F,
) -> Result<T> {
    job.check()?;
    ensure!(
        tokio::runtime::Handle::try_current().is_err(),
        "整合包网络请求不能嵌套执行。"
    );
    static CATALOG: Pool = Mutex::new(None);
    let runtime = NETWORK
        .as_ref()
        .map_err(|e| anyhow::anyhow!("初始化整合包网络失败。{e:#}"))?;
    runtime.block_on(async {
        let client = pooled(&CATALOG, false)?;
        tokio::select! {
            value = request(client) => value,
            error = async {
                loop {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    if let Err(error) = job.check() {
                        break error;
                    }
                }
            } => Err(error),
        }
    })
}

struct Cached {
    url: Url,
    time: Instant,
    data: Arc<[u8]>,
}

#[derive(Default)]
struct Metadata<const BUDGET: usize> {
    entries: VecDeque<Cached>,
    bytes: usize,
    revision: u64,
}

static CACHE: LazyLock<Mutex<Metadata<CACHE_LIMIT>>> = LazyLock::new(Mutex::default);
static ICONS: LazyLock<Mutex<Metadata<ICON_CACHE_LIMIT>>> = LazyLock::new(Mutex::default);

pub(super) fn revision() -> u64 {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).revision
}

pub(super) fn refresh() {
    // 主动刷新会废弃已发出但未完成的旧响应，不让其回填刚清空的缓存。
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).clear();
    ICONS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

impl<const BUDGET: usize> Metadata<BUDGET> {
    fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
        self.revision = self.revision.wrapping_add(1);
    }

    fn get(&mut self, url: &Url) -> Option<Arc<[u8]>> {
        // 按插入时间淘汰，目录最多缓存三分钟，内存中不长期保留来源数据。
        while self
            .entries
            .front()
            .is_some_and(|item| item.time.elapsed() >= Duration::from_secs(180))
        {
            self.evict();
        }
        self.entries
            .iter()
            .rev()
            .find(|item| item.url == *url)
            .map(|item| item.data.clone())
    }

    fn evict(&mut self) {
        if let Some(item) = self.entries.pop_front() {
            self.bytes -= item.data.len();
        }
    }

    fn insert(&mut self, url: Url, data: Arc<[u8]>, revision: u64) {
        if self.revision != revision || data.len() > BUDGET {
            return;
        }
        // 同时完成的相同请求只存一份，不重复消耗内存预算。
        if self.get(&url).is_some() {
            return;
        }
        while self.bytes + data.len() > BUDGET || self.entries.len() >= 128 {
            self.evict();
        }
        self.bytes += data.len();
        self.entries.push_back(Cached {
            url,
            time: Instant::now(),
            data,
        });
    }
}

/// 上层只需要区分暂时故障、资源失效和限流，不返回错误响应正文或包含令牌的地址。
#[derive(Debug)]
pub(super) struct Failure {
    pub(super) status: u16,
    pub(super) after: Option<u64>,
    temporary: bool,
}

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.status {
            0 => formatter.write_str("无法连接下载服务或连接已中断，请检查网络。"),
            200 => formatter.write_str("服务返回了网页或错误信息，未取得文件。"),
            300..=399 => formatter.write_str("服务返回了不允许的重定向。"),
            400 | 413 | 422 => formatter.write_str("查询参数或文件编号无效。"),
            401 | 403 => formatter.write_str("服务未开放访问或授权已失效。"),
            404 => formatter.write_str("未找到对应的项目或文件。"),
            408 | 504 => formatter.write_str("服务响应超时，请稍后重试。"),
            410 => formatter.write_str("文件已失效，请重新选择。"),
            429 => formatter.write_str("请求过于频繁，请稍后重试。"),
            503 => formatter.write_str("服务暂不可用，请检查配置或稍后重试。"),
            status => write!(formatter, "来源请求失败（HTTP {status}）。"),
        }
    }
}

impl std::error::Error for Failure {}

impl From<reqwest::Error> for Failure {
    fn from(error: reqwest::Error) -> Self {
        // 不复制 reqwest 错误对象，避免地址中的签名参数出现在日志里。
        Self {
            status: if error.is_timeout() { 408 } else { 0 },
            after: None,
            temporary: error.is_timeout() || error.is_connect() || error.is_body(),
        }
    }
}

pub(super) fn transient(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Failure>().is_some_and(|f| f.temporary)
}

pub(super) fn wait(job: &Job, duration: Duration) -> Result<()> {
    let start = Instant::now();
    while start.elapsed() < duration {
        job.check()?;
        std::thread::sleep(
            duration
                .saturating_sub(start.elapsed())
                .min(Duration::from_millis(60)),
        );
    }
    job.check()
}

fn status(response: &Response) -> Result<()> {
    let status = response.status().as_u16();
    if status == 200 {
        return Ok(());
    }
    let after = response
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| (1..=60).contains(seconds));
    Err(Failure {
        status,
        after,
        temporary: matches!(status, 408 | 502 | 503 | 504),
    }
    .into())
}

fn mime(response: &Response) -> &str {
    response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
}

pub(super) fn secure(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some()
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.as_str().len() <= 8192
}

/// 严格检查 URL 原文，避免反斜线、空账户信息或控制字符被解析器转换后放行。
pub(super) fn address(raw: &str) -> Option<Url> {
    if raw.len() > 8192 || raw.contains('\\') || raw.contains(char::is_control) || raw != raw.trim()
    {
        return None;
    }
    let (scheme, rest) = raw.split_once("://")?;
    let authority = rest.split('/').next()?;
    if !scheme.eq_ignore_ascii_case("https")
        || authority.is_empty()
        || !authority
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-:".contains(&c))
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    secure(&url).then_some(url)
}

#[derive(Clone, Copy)]
enum Purpose {
    // 目录调用允许区分正常请求及备用路径的超时，文件和图片沿用各自的独立限制。
    Catalog { seconds: u64 },
    File(u64),
    Icon,
    Illustration,
}

fn allowed(source: Source, purpose: Purpose, url: &Url) -> bool {
    if !secure(url) {
        return false;
    }
    let host = url.host_str().unwrap_or_default();
    // API、缩略图和文件各自使用完整域名白名单。ForgeCDN 图片不能充当游戏文件直链。
    match (purpose, source) {
        // 聚合服务仅能访问公开的整合包列表，不作为图片代理、安装来源或版本接口。
        (Purpose::Catalog { .. }, _) if host == INDEX_HOST => url.path() == "/api/v1/modpacks",
        (Purpose::Catalog { .. }, Source::Modrinth) => host == "api.modrinth.com",
        (Purpose::Catalog { .. }, Source::Ftb) => host == "api.feed-the-beast.com",
        // CFWidget 只从公开的数字项目编号读取正文。它与带密钥的官方请求、镜像下载完全分开。
        // 每次重定向也要核对路径，不能把查询参数、作者链接或文件地址带到其他请求中。
        (Purpose::Catalog { .. }, Source::CurseForge) => {
            let id = &url.path()[1..];
            host == "api.cfwidget.com"
                && url.query().is_none()
                && id.bytes().all(|c| c.is_ascii_digit())
                && id.parse::<i32>().is_ok_and(|n| n > 0)
        }
        (Purpose::File(_), Source::Modrinth) => matches!(
            host,
            "cdn.modrinth.com"
                | "github.com"
                | "raw.githubusercontent.com"
                | "objects.githubusercontent.com"
                | "release-assets.githubusercontent.com"
                | "gitlab.com"
        ),
        (Purpose::File(_), Source::Ftb) => matches!(
            host,
            "cdn.feed-the-beast.com"
                | "files.feed-the-beast.com"
                | "api.feed-the-beast.com"
                | "dist.modpacks.ch"
        ),
        // 部分整合包用 BisectHosting 的横幅作为章节标题。仅开放作者配图所在的静态目录，
        // 不让同站购买页、跳转页或其他资源进入图片加载器。
        (Purpose::Illustration, Source::CurseForge)
            if matches!(
                host,
                "bisecthosting.com" | "www.bisecthosting.com" | "cdn.ko-fi.com"
            ) =>
        {
            let prefix = if host == "cdn.ko-fi.com" {
                "/cdn/"
            } else {
                "/images/"
            };
            url.path().starts_with(prefix)
                && url.path().rsplit_once('.').is_some_and(|(_, ext)| {
                    matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "png" | "jpg" | "jpeg" | "webp" | "gif"
                    )
                })
        }
        // 视频封面使用和插图相同的解码、大小及重定向检查，禁止在此通道加载播放器本身。
        (Purpose::Illustration, _) if host == VIDEO_COVER_HOST => {
            url.path().starts_with("/vi/") && url.path().ends_with(".jpg") && url.query().is_none()
        }
        // 只接受作者已提供的哔哩哔哩视频封面，避免额外请求视频信息接口或加载用户空间内容。
        (Purpose::Illustration, _)
            if matches!(host, "i0.hdslb.com" | "i1.hdslb.com" | "i2.hdslb.com") =>
        {
            url.path().starts_with("/bfs/archive/")
                && url.path().rsplit_once('.').is_some_and(|(_, ext)| {
                    matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "jpeg" | "jpg" | "png" | "webp"
                    )
                })
        }
        // 项目正文只能自动读取公开静态图床，不能把任意地址、文件分发或代理端点当作图片。
        (Purpose::Illustration, _) => {
            matches!(
                host,
                "cdn.modrinth.com"
                    | "cdn-raw.modrinth.com"
                    | "cdn.feed-the-beast.com"
                    | "i.imgur.com"
                    | "raw.githubusercontent.com"
                    | "media.githubusercontent.com"
                    | "user-images.githubusercontent.com"
                    | "private-user-images.githubusercontent.com"
            ) || host.ends_with(".forgecdn.net")
        }
        (Purpose::Icon, Source::Modrinth) => host == "cdn.modrinth.com",
        (Purpose::Icon, Source::Ftb) => {
            host == "cdn.feed-the-beast.com" || host.ends_with(".forgecdn.net")
        }
        (Purpose::Icon, Source::CurseForge) => host.ends_with(".forgecdn.net"),
        // CurseForge 文件由独立的下载通道校验，通用请求不得直接访问。
        (Purpose::File(_), Source::CurseForge) => false,
    }
}

async fn get(client: Client, source: Source, purpose: Purpose, mut url: Url) -> Result<Response> {
    for _ in 0..=4 {
        ensure!(
            allowed(source, purpose, &url),
            "整合包来源没有允许该下载地址。"
        );
        let request = client.get(url.clone());
        let request = match purpose {
            // 版本历史和正文可由客户端自动协商 gzip，接收时仍逐块核对解压后的大小。
            Purpose::Catalog { seconds } => request.timeout(crate::library::network::bounded(
                Duration::from_secs(seconds),
            )),
            // 需要校验长度和摘要的文件必须以原始字节传输。大文件只受连接和连续读超时限制。
            Purpose::File(offset) => partial::request(request, offset),
            // 视频缩略图很小，站点不可达时尽快使用本地预览样式，播放入口始终可用。
            Purpose::Illustration if url.host_str() == Some(VIDEO_COVER_HOST) => request
                .header(header::ACCEPT_ENCODING, "identity")
                .timeout(crate::library::network::bounded(Duration::from_secs(5))),
            Purpose::Icon | Purpose::Illustration => request
                .header(header::ACCEPT_ENCODING, "identity")
                .timeout(crate::library::network::bounded(Duration::from_secs(20))),
        };
        let response = request.send().await.map_err(Failure::from)?;
        if !response.status().is_redirection() {
            // 下载的 206 和 416 需要结合已保存的长度判断，目录仍只接受正常完整响应。
            if !matches!(purpose, Purpose::File(_)) {
                status(&response)?;
            }
            return Ok(response);
        }
        // 每个跳转都从当前合法地址解析，下一轮发出请求前重新验证协议和域名。
        let location = response
            .headers()
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .context("整合包重定向地址无效。")?;
        ensure!(
            !location.contains('\\') && !location.contains(char::is_control),
            "重定向地址格式无效。"
        );
        let next = url.join(location).context("整合包重定向地址无效。")?;
        // 不允许把目录请求在聚合站与其他站点间重定向。来源切换必须经过各自的查询构造和校验。
        ensure!(
            url.host_str() != Some(INDEX_HOST) && next.host_str() != Some(INDEX_HOST),
            "索引站返回了意外跳转。"
        );
        url = next;
    }
    bail!("整合包重定向次数过多。")
}

async fn bytes(mut response: Response, limit: usize, job: &Job) -> Result<Vec<u8>> {
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size <= limit as u64),
        "整合包响应过大。"
    );
    let mut result = Vec::new();
    while let Some(block) = response.chunk().await.map_err(Failure::from)? {
        job.check()?;
        ensure!(
            block.len() <= limit - result.len(),
            "整合包响应超过允许的大小。"
        );
        result.extend_from_slice(&block);
    }
    ensure!(!result.is_empty(), "来源没有返回任何内容。");
    Ok(result)
}

pub(super) fn catalog(source: Source, url: Url, job: &Job) -> Result<Value> {
    catalog_with_alternate(source, url, None, job)
}

/// 目录有等价备选时，避免首选站长时间无响应后再原样等待第二遍。
/// 站内独有筛选、超出原站分页上限及最后一个候选仍保留原来的等待时间。
pub(super) fn listing(query: &super::Query, url: Url, job: &Job) -> Result<Value> {
    let index = url.host_str() == Some(INDEX_HOST);
    let fallback = super::modpack_index::eligible(query)
        && match query.source {
            Source::CurseForge => index && query.offset < 10_000,
            Source::Modrinth | Source::Ftb => !index,
        };
    read_catalog_with_policy(query.source, url, None, fallback, job, |data| {
        serde_json::from_slice(data).context("来源返回的整合包列表不是有效 JSON。")
    })
}

/// 仅在来源明确提供同一资源的两种寻址方式时，才给第二次尝试换地址。
/// 缓存始终使用不变的项目编号，调用方解析正文或版本时仍须核对返回的归属。
pub(super) fn catalog_with_alternate(
    source: Source,
    url: Url,
    alternate: Option<Url>,
    job: &Job,
) -> Result<Value> {
    read_catalog(source, url, alternate, job, |data| {
        serde_json::from_slice(data).context("来源返回的清单不是有效 JSON。")
    })
}

/// 共享短时缓存和取消机制。由调用方决定哪些字段需要反序列化，核验成功后再放入缓存。
pub(super) fn read_catalog<T>(
    source: Source,
    url: Url,
    alternate: Option<Url>,
    job: &Job,
    parse: impl Fn(&[u8]) -> Result<T>,
) -> Result<T> {
    read_catalog_with_policy(source, url, alternate, false, job, parse)
}

fn read_catalog_with_policy<T>(
    source: Source,
    url: Url,
    alternate: Option<Url>,
    fallback: bool,
    job: &Job,
    parse: impl Fn(&[u8]) -> Result<T>,
) -> Result<T> {
    job.check()?;
    let indexed = url.host_str() == Some(INDEX_HOST);
    // 专站列表和详情的整体时限分开设置。握手速度不影响已经开始接收的大清单。
    let purpose = Purpose::Catalog {
        // 索引不可达时直接换用原平台，不再对同一公共端点连续重试。
        seconds: if indexed {
            8
        } else if alternate.is_some() {
            36
        } else {
            20
        },
    };
    ensure!(allowed(source, purpose, &url), "目录来源无效。");
    let revision = {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(data) = cache.get(&url) {
            drop(cache);
            return parse(&data);
        }
        cache.revision
    };
    let fetch = |address: Url, has_alternate: bool| {
        run(job, |client| async move {
            let response = get(client, source, purpose, address);
            // 只有在存在备用路径时才提前结束无响应的首轮等待。已开始收取的正文沿用完整传输时限。
            let response = if has_alternate || fallback {
                let header_timeout = if fallback { 5 } else { 8 };
                tokio::time::timeout(Duration::from_secs(header_timeout), response)
                    .await
                    .map_err(|_| Failure {
                        status: 408,
                        after: None,
                        temporary: true,
                    })??
            } else {
                response.await?
            };
            // CFWidget 的响应还含历史版本。正文只读取公开 JSON，不把错误页交给 HTML 排版器。
            if source == Source::CurseForge || indexed {
                ensure!(
                    mime(&response).eq_ignore_ascii_case("application/json"),
                    "项目接口返回的内容类型无效。"
                );
            }
            bytes(response, METADATA_LIMIT, job).await
        })
    };
    // 只重试临时故障。限流、拒绝访问或内容无效时均不切换到第二个地址。
    let mut data = fetch(url.clone(), alternate.is_some());
    for _ in 0..retries() {
        if fallback || indexed || !data.as_ref().is_err_and(transient) {
            break;
        }
        wait(job, Duration::from_millis(600))?;
        data = fetch(alternate.clone().unwrap_or_else(|| url.clone()), false);
    }
    let data = data?;
    let parsed = parse(&data)?;
    job.check()?;
    // Arc<[u8]> 从 Vec 转换时会复制字节。先排除不可缓存的响应，避免大清单解析期间再复制一份。
    if data.len() > CACHE_LIMIT {
        return Ok(parsed);
    }
    let data = Arc::from(data);
    CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(url, data, revision);
    Ok(parsed)
}

/// 图片请求只重试短暂网络故障。格式不符、权限拒绝和超限不应触发重复下载。
fn media(source: Source, purpose: Purpose, url: Url, limit: usize, job: &Job) -> Result<Vec<u8>> {
    let fetch = || {
        run(job, |client| async {
            let response = get(client, source, purpose, url.clone()).await?;
            let kind = mime(&response).to_ascii_lowercase();
            // 部分静态服务器没有提供类型。始终使用受限解码器检查真实签名与像素尺寸。
            ensure!(
                kind.is_empty() || kind.starts_with("image/") || kind == "application/octet-stream",
                "项目图片响应格式不正确。"
            );
            bytes(response, limit, job).await
        })
    };
    let mut data = fetch();
    for _ in 0..retries() {
        if url.host_str() == Some(VIDEO_COVER_HOST) || !data.as_ref().is_err_and(transient) {
            break;
        }
        wait(job, Duration::from_millis(450))?;
        data = fetch();
    }
    data
}

pub(super) fn icon(project: &Project, job: &Job) -> Result<Vec<u8>> {
    job.check()?;
    let url = address(&project.icon).context("缩略图地址无效。")?;
    // 先按本次界面所属平台校验 URL，再查短期缓存。不同项目编号不能作为同一图片的依据。
    ensure!(
        allowed(project.source, Purpose::Icon, &url),
        "缩略图来源无效。"
    );
    let revision = {
        let mut cache = ICONS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(data) = cache.get(&url) {
            drop(cache);
            return Ok(data.to_vec());
        }
        cache.revision
    };
    let data = media(project.source, Purpose::Icon, url.clone(), ICON_LIMIT, job)?;
    job.check()?;
    let bytes = Arc::from(data.as_slice());
    ICONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(url, bytes, revision);
    Ok(data)
}

pub(super) fn illustration_url(source: Source, raw: &str) -> Option<Url> {
    let url = address(raw)?;
    allowed(source, Purpose::Illustration, &url).then_some(url)
}

/// 介绍图片与附件下载完全分离。每次跳转重新检查域名，始终不携带任何票据。
pub(super) fn illustration(source: Source, raw: &str, job: &Job) -> Result<Vec<u8>> {
    let url = illustration_url(source, raw).context("该项目插图来源不可用。")?;
    media(source, Purpose::Illustration, url, 8 * 1024 * 1024, job)
}

pub(super) fn post(url: Url, payload: &Value, timeout: u64, job: &Job) -> Result<Value> {
    // 仅由内置来源适配器传入端点，目录查询不传递 Cookie、不跟随跳转、不保存请求正文。
    run(job, |client| async move {
        let response = client
            .post(url)
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::ACCEPT, "application/json")
            .timeout(crate::library::network::bounded(Duration::from_secs(
                timeout,
            )))
            .json(payload)
            .send()
            .await
            .map_err(Failure::from)?;
        status(&response)?;
        ensure!(
            mime(&response).eq_ignore_ascii_case("application/json"),
            "服务返回的响应类型无效。"
        );
        serde_json::from_slice(&bytes(response, API_LIMIT, job).await?)
            .context("服务返回的 JSON 无效。")
    })
}

/// 翻译服务逐个发出数据事件。边接收边解析，长段落无需等待整批生成才收到第一行。
/// 与普通请求共用取消、连接时限和错误处理，不向翻译服务传递安装凭据或目录请求头。
pub(super) async fn translation_events(
    client: &Client,
    payload: &Value,
    job: &Job,
    mut receive: impl FnMut(&str) -> Result<()>,
) -> Result<()> {
    let mut response = client
        .post("https://index-translate.bilibili.com/v1/chat/completions")
        .header(header::ACCEPT, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-store")
        .timeout(crate::library::network::bounded(Duration::from_secs(120)))
        .json(payload)
        .send()
        .await
        .map_err(Failure::from)?;
    status(&response)?;
    ensure!(
        mime(&response).eq_ignore_ascii_case("text/event-stream"),
        "翻译服务未返回事件流。"
    );
    let mut line = Vec::new();
    let mut remaining = API_LIMIT;
    while let Some(chunk) = response.chunk().await.map_err(Failure::from)? {
        job.check()?;
        remaining = remaining
            .checked_sub(chunk.len())
            .context("翻译服务返回的数据过大。")?;
        // 网络分块可能在 UTF-8 字符中间结束，先拼成完整的事件行再解码。心跳注释无需处理。
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            line.extend_from_slice(part);
            ensure!(line.len() <= 128 * 1024, "单条翻译事件过长。");
            if !line.ends_with(b"\n") {
                continue;
            }
            if let Some(data) = std::str::from_utf8(&line)?.strip_prefix("data:") {
                let data = data.trim();
                if data == "[DONE]" {
                    return Ok(());
                }
                if !data.is_empty() {
                    receive(data)?;
                }
            }
            line.clear();
        }
    }
    bail!("翻译服务在结束标记前断开了连接。")
}

async fn save<F: Future<Output = Result<Response>>>(
    range_client: Option<&Client>,
    fetch: impl Fn(u64) -> F,
    destination: &Path,
    expected: &str,
    size: u64,
    job: &Job,
    mut progress: impl FnMut(u64),
) -> Result<()> {
    ensure!(size <= files::MAX_FILE, "下载文件尺寸过大。");
    let mut part = partial::Part::open(destination, expected)?;
    let mut offset = part.offset()?;
    // 上次可能在校验或同盘改名时退出，已经收齐的文件可以在本机复核后直接发布。
    if offset == size && part.valid(size, expected, job)? {
        part.publish(destination, job)?;
        progress(size);
        return Ok(());
    }
    if offset >= size {
        part.reset()?;
        offset = 0;
    }
    loop {
        job.check()?;
        crate::io::space::require(destination, size - offset)?;
        // 缓存路径从校验到发布持续独占，只有真正读取远端内容时才另外申请连接。
        let connection = Connection::acquire(job).await?;
        let response = fetch(offset).await?;
        // 响应头到达前可能已暂停过。先重新取得主许可，再判断是否还有空位可借给分段。
        connection.ready().await?;
        if offset > 0 && crate::io::resume::range_total(&response, offset, size, true).is_none() {
            // 服务忽略 Range 时复用完整响应，区间错位或 416 时再请求一次完整响应。
            let invalid_range = matches!(response.status().as_u16(), 206 | 416);
            if !invalid_range {
                status(&response)?;
            }
            part.reset()?;
            offset = 0;
            if invalid_range {
                continue;
            }
            crate::io::space::require(destination, size)?;
        }
        if offset == 0 {
            status(&response)?;
            ensure!(
                response.content_length().is_none_or(|len| len == size)
                    && !response.headers().contains_key(header::CONTENT_RANGE),
                "下载文件大小或区间与清单不符。"
            );
        } else {
            progress(offset);
        }
        // 界面显示包含旧断点的进度。实际网络字节只在 receive 内计量。
        let mut total = offset;
        let mut reported = Instant::now();
        let mut advance = |count: usize| {
            total += count as u64;
            if total < size && reported.elapsed() >= Duration::from_millis(80) {
                progress(total);
                reported = Instant::now();
            }
        };
        if offset == 0
            && let Some(client) = range_client
            && let Some(parts) =
                segments::prepare(client, &response, size, destination, job).await?
        {
            parts
                .with_primary(connection)
                .write(response, &mut part.file, size, job, advance)
                .await?;
        } else {
            // 已恢复的响应范围相对整文件有偏移，禁止再次按剩余长度计算慢速换源位置。
            receive(
                response,
                Some(connection),
                &mut part.file,
                size - offset,
                false,
                offset == 0 && range_client.is_some(),
                job,
                |block| advance(block.len()),
            )
            .await?;
        }
        ensure!(total == size, "下载文件大小与清单不符。");
        if part.valid(size, expected, job)? {
            part.publish(destination, job)?;
            progress(size);
            return Ok(());
        }
        // 损坏断点最多触发一次整件重取。全量响应仍不符时直接中止，不覆盖现有缓存。
        part.reset()?;
        ensure!(offset > 0, "下载文件摘要校验失败。");
        offset = 0;
        progress(0);
    }
}
/// 主动限速时废弃整个低速窗口。解除后从当前偏移重新计时，不影响真正中断时的断点恢复。
fn slow_sample(
    job: &Job,
    previous: Option<(Instant, u64)>,
    remaining: u64,
    attempts: usize,
) -> Option<(Instant, u64)> {
    if remaining < files::MIB || attempts >= 2 || job.rate_limited() {
        return None;
    }
    Some(previous.unwrap_or_else(|| (Instant::now(), remaining)))
}

#[test]
fn pack_rate_limit_restarts_slow_window() {
    // 直接构造已过期的采样窗口，无需联网或实际等待十二秒。
    let job = Job::new(&egui::Context::default(), "限速采样");
    let old = (Instant::now() - Duration::from_secs(15), 4 * files::MIB);
    job.share_rate(32, 1);
    let limited = slow_sample(&job, Some(old), 3 * files::MIB, 0);
    assert!(limited.is_none());
    job.share_rate(0, 1);
    let resumed = slow_sample(&job, limited, 2 * files::MIB, 0).unwrap();
    assert!(resumed.0 > old.0 && resumed.1 == 2 * files::MIB);
    assert_eq!(slow_sample(&job, Some(resumed), files::MIB, 1), Some(resumed));
}

/// 普通下载和分段下载共用流式写入。只有原始的完整响应可以在首段边界提前结束。
async fn receive(
    mut response: Response,
    connection: Option<Connection>,
    writer: impl Write,
    mut remaining: u64,
    prefix: bool,
    can_resume: bool,
    job: &Job,
    mut received: impl FnMut(&[u8]),
) -> Result<()> {
    // 网络分块可能只有几 KiB，合并小块写盘。每路最多分配一个文件读取块。
    let mut output =
        std::io::BufWriter::with_capacity(files::BLOCK.min(remaining as usize), writer);
    // 对单流大文件按时间窗检查实际吞吐量，持续有零星数据也能识别低速。
    // 单流最多发送两次续传请求。正在并行写入的固定区间和限流后的重试不额外申请连接。
    const SAMPLE: Duration = Duration::from_secs(12);
    let size = remaining;
    let mut sample = None;
    let mut attempts = 0;
    loop {
        job.check()?;
        // 暂停后沿用原响应和缓冲区；恢复只申请本路，不能把等待时间算成网络低速。
        if let Some(slot) = &connection && slot.ready().await? {
            sample = None;
        }
        // 只有可从整件偏移恢复的单流响应才监测低速，分段和断点响应继续按各自范围读取。
        if can_resume {
            sample = slow_sample(job, sample, remaining, attempts);
        }
        if let Some((started, previous)) = sample && started.elapsed() >= SAMPLE {
            let rate = (previous - remaining) as f64 / started.elapsed().as_secs_f64();
            if rate < 64. * 1024.
                && job.download_parallelism() > 1
                && segments::resume(&mut response, size, size - remaining, &mut attempts, job)
                    .await?
            {
                eprintln!(
                    "下载持续低速（{:.1} KiB/s），从 {} 字节继续。",
                    rate / 1024.,
                    size - remaining
                );
            }
            sample = slow_sample(job, None, remaining, attempts);
        }
        // 探测或等待下一块期间也可能暂停。失去许可时保留响应，恢复后重新计时并读取同一位置。
        let read = async {
            if let Some((started, _)) = sample {
                let wait = SAMPLE.saturating_sub(started.elapsed());
                tokio::time::timeout(wait, response.chunk()).await.ok()
            } else {
                Some(response.chunk().await)
            }
        };
        let Some(next) = Connection::read(connection.as_ref(), read).await.flatten() else {
            continue;
        };
        let Some(block) = next.map_err(Failure::from)? else {
            break;
        };
        // 所有分段、重试和备用来源共用同一下载任务的速率预算，只计实际收到的网络字节。
        // 响应挂起时也可能打开限速，甚至在本块等待预算期间又解除。扣除整段本地等待，
        // 避免下一轮已经不限速却把刚才的等待算进网络耗时。
        if let Some((started, _)) = &mut sample {
            let metering = Instant::now();
            job.received(block.len() as u64)?;
            *started += metering.elapsed();
        } else {
            job.received(block.len() as u64)?;
        }
        let count = block.len().min(remaining as usize);
        ensure!(prefix || count == block.len(), "下载内容超过声明的大小。");
        output
            .write_all(&block[..count])
            .context("无法写入整合包下载缓存。")?;
        received(&block[..count]);
        remaining -= count as u64;
        // 首段可能恰好止于网络块中间，超出的字节由后面的请求负责，不能重复写入和计数。
        if prefix && remaining == 0 {
            break;
        }
    }
    ensure!(remaining == 0, "下载内容已被截断。");
    output.flush().context("无法写入整合包下载缓存。")
}

/// 普通整合包和 CurseForge 共用批量调度。结果按完成顺序返回，调用方可携带清单下标还原顺序。
pub(super) fn download_batch<T: Send, R: Send>(
    items: Vec<T>,
    job: &Job,
    fetch: impl Fn(T) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    job.check()?;
    // 单个 ZIP 直接在调用线程执行。文件内部是否分段，等收到首个响应时再按当前设置判断。
    let count = items.len();
    if count <= 1 {
        return items.into_iter().map(fetch).collect();
    }
    thread::scope(|scope| {
        // 每个线程只有一个在途文件，完成通知到达后才能复用。调低时空闲线程阻塞等候，
        // 再调高时优先复用它们。提前退出会关闭所有工作通道，作用域等待在途任务安全收尾。
        let (finished, results) = mpsc::channel();
        let mut workers = Vec::new();
        let mut idle = Vec::new();
        let mut pending = items.into_iter();
        let mut output = Vec::with_capacity(count);
        while output.len() < count {
            job.check()?;
            while workers.len() - idle.len()
                < job.download_parallelism().min(MAX_DOWNLOAD_PARALLELISM)
            {
                let Some(item) = pending.next() else { break };
                let index = if let Some(index) = idle.pop() {
                    index
                } else {
                    // 仅当有待处理文件且并发上调到新高时才新增线程，低并发启动无需预建满额线程。
                    let index = workers.len();
                    let (send, receive) = mpsc::channel::<T>();
                    let notify = finished.clone();
                    let fetch = &fetch;
                    let handle = thread::Builder::new()
                        .name(format!("ko-pack-file-{index}"))
                        .spawn_scoped(scope, move || {
                            for item in receive {
                                if notify.send((index, fetch(item))).is_err() {
                                    break;
                                }
                            }
                        })?;
                    workers.push((send, handle));
                    index
                };
                workers[index]
                    .0
                    .send(item)
                    .map_err(|_| anyhow::anyhow!("文件下载线程已退出。"))?;
            }
            // 即使所有在途连接都在传输大文件，最多等待一个轮询周期就能响应扩容和取消。
            match results.recv_timeout(Duration::from_millis(60)) {
                Ok((index, result)) => {
                    output.push(result?);
                    idle.push(index);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // 工作线程只应在通道关闭后退出，异常中止不能让调度器一直等待缺失的结果。
                    ensure!(
                        workers.iter().all(|(_, handle)| !handle.is_finished()),
                        "文件下载线程异常退出。"
                    );
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => bail!("文件下载队列已关闭。"),
            }
        }
        Ok(output)
    })
}

#[test]
fn parallel_batch_changes_during_download() -> Result<()> {
    // 用通道模拟首个大文件长时间未完成，验证扩容不必等待它结束，缩容也不会强制中断它。
    let (limit, settings) = tokio::sync::watch::channel(1);
    let job = Job::with_downloads(&egui::Context::default(), "调整并发", settings);
    let (started, events) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let resume = Mutex::new(resume);
    let timeout = Duration::from_secs(3);
    let quiet = Duration::from_millis(150);
    thread::scope(|scope| {
        let batch = scope.spawn(|| {
            download_batch(vec![0, 1, 2], &job, |index| {
                if index == 1 {
                    // 第二个文件结束前降回单路，第三个必须等第一个完成后才能启动。
                    limit.send_replace(1);
                }
                started.send(index)?;
                if index == 0 {
                    resume.lock().unwrap().recv_timeout(timeout)?;
                }
                Ok(index)
            })
        });
        assert_eq!(events.recv_timeout(timeout)?, 0);
        assert_eq!(
            events.recv_timeout(quiet),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        limit.send_replace(2);
        assert_eq!(events.recv_timeout(timeout)?, 1);
        assert_eq!(
            events.recv_timeout(quiet),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        release.send(())?;
        assert_eq!(events.recv_timeout(timeout)?, 2);
        // 每个文件恰好调度一次，不依赖工作线程完成先后。
        let mut completed = batch.join().unwrap()?;
        completed.sort_unstable();
        assert_eq!(completed, [0, 1, 2]);
        Ok(())
    })
}

// 登记实际申请路径的子任务，供上层按任务组判断谁挡住了另一项下载。路径对象仍用于精确注销。
struct CacheRequest {
    path: Arc<Path>,
    job: Job,
}

// 缓存路径由根目录及完整摘要组成。路径互斥与连接预算分开，暂停时不得放开断点或缓存的写入权。
struct Downloads {
    active: Vec<CacheRequest>,
    waiting: Vec<CacheRequest>,
}

static DOWNLOADS: Mutex<Downloads> = Mutex::new(Downloads {
    active: Vec::new(),
    waiting: Vec::new(),
});
static AVAILABLE: std::sync::Condvar = std::sync::Condvar::new();

impl Job {
    /// 只供上层派发时判断是否需要优先恢复；不等待缓存、不修改队列，也不申请网络连接。
    pub(crate) fn blocks_download(&self) -> bool {
        // 工作线程正在交接路径时让界面下一帧再查，不在主线程等待锁或猜测阻塞关系。
        let state = match DOWNLOADS.try_lock() {
            Ok(state) => state,
            Err(std::sync::TryLockError::WouldBlock) => return false,
            Err(std::sync::TryLockError::Poisoned(_)) => panic!("下载队列锁异常"),
        };
        if state.waiting.is_empty() {
            return false;
        }
        // 同批子项共享上层名额；已暂停或已取消的其他任务也不构成需要优先解锁的依赖。
        let has_waiter = |owner: &CacheRequest, later: &[CacheRequest]| {
            later.iter().any(|entry| {
                entry.path == owner.path
                    && !entry.job.same_group(self)
                    && !entry.job.paused()
                    && !entry.job.cancelled()
            })
        };
        // 持有者会挡住同一路径上的所有等待者，不能只看全局队列的第一项。
        if state.active.iter().any(|owner| {
            owner.job.same_group(self) && has_waiter(owner, &state.waiting)
        }) {
            return true;
        }
        // 等待登记仅在它是该路径的第一项时才会阻塞后续任务，其他路径穿插排队不影响判断。
        state.waiting.iter().enumerate().any(|(index, entry)| {
            entry.job.same_group(self)
                && !state.waiting[..index].iter().any(|prior| prior.path == entry.path)
                && has_waiter(entry, &state.waiting[index + 1..])
        })
    }
}

pub(super) struct DownloadSlot(Arc<Path>);

impl Drop for DownloadSlot {
    fn drop(&mut self) {
        // 排队中取消、传输失败和提交成功共用退出路径。按对象身份移除自己的登记，
        // 同一文件其他等待者仍可在获准后重新校验缓存，必要时使用自己的授权和镜像。
        let mut state = DOWNLOADS.lock().expect("下载队列锁异常");
        state.active.retain(|entry| !Arc::ptr_eq(&entry.path, &self.0));
        state.waiting.retain(|entry| !Arc::ptr_eq(&entry.path, &self.0));
        if !state.waiting.is_empty() {
            AVAILABLE.notify_all();
        }
    }
}

pub(super) fn reserve_download(destination: &Path, job: &Job) -> Result<DownloadSlot> {
    // 先创建登记再加锁，提前返回时也会先解锁再从队列注销。锁内不做网络或磁盘操作。
    let slot = DownloadSlot(Arc::from(destination));
    loop {
        // 暂停可能长时间停在检查点，避免占着全局队列锁或让暂停的等待者堵住队首。
        job.check()?;
        let mut state = DOWNLOADS.lock().expect("下载队列锁异常");
        if !state
            .waiting
            .iter()
            .any(|entry| Arc::ptr_eq(&entry.path, &slot.0))
        {
            state.waiting.push(CacheRequest {
                path: slot.0.clone(),
                job: job.clone(),
            });
        }
        // 只在同一路径内排队。即使某个等待者刚好在检查点暂停，也不会成为其他文件的队首。
        if !state.active.iter().any(|entry| entry.path == slot.0)
            && let Some(index) = state.waiting.iter().position(|entry| entry.path == slot.0)
            && Arc::ptr_eq(&state.waiting[index].path, &slot.0)
        {
            let entry = state.waiting.remove(index);
            state.active.push(entry);
            return Ok(slot);
        }
        // 等待者定期复查取消和暂停；已取得路径的任务则由 DownloadSlot 析构时统一解锁。
        state = AVAILABLE
            .wait_timeout(state, Duration::from_millis(60))
            .expect("等待下载队列时锁异常")
            .0;
        if job.paused() {
            state.waiting.retain(|entry| !Arc::ptr_eq(&entry.path, &slot.0));
            AVAILABLE.notify_all();
        }
    }
}

fn cache_slot(root: &Path, file: &Artifact, job: &Job) -> Result<(PathBuf, DownloadSlot)> {
    ensure!(
        matches!(&file.origin, Origin::Remote(_)),
        "该文件没有公开下载地址。"
    );
    let destination = files::cached(root, &file.hash)?;
    // 等到前一个写入者提交或失败后再读取，避免多个安装同时请求、替换同一缓存文件。
    let slot = reserve_download(&destination, job)?;
    Ok((destination, slot))
}

pub(super) fn download(root: &Path, source: Source, file: &Artifact, job: &Job) -> Result<PathBuf> {
    let (destination, _slot) = cache_slot(root, file, job)?;
    if !files::matches(&destination, file.size, &file.hash, job)? {
        fetch_file(source, file, &destination, job)?;
    } else {
        // 缓存命中不计入网络流量，只有摘要一致时才标记复用。
        job.track_file(&file.path, file.size, FileAction::Reuse)
            .finish();
    }
    Ok(destination)
}

/// 复制到暂存目录和打开整合包 ZIP 本身就会校验完整长度与摘要。对已有缓存直接在该次
/// 读取中校验，避免预先扫描整份文件。调用方只能在校验成功后使用内容或发布暂存文件。
pub(super) fn download_verified<T>(
    root: &Path,
    source: Source,
    file: &Artifact,
    job: &Job,
    verify: impl Fn(&Path) -> Result<T>,
) -> Result<T> {
    let (destination, _slot) = cache_slot(root, file, job)?;
    if files::exists(&destination, false)?
        && std::fs::symlink_metadata(&destination)?.len() == file.size
    {
        // 复制或打开 ZIP 时才会读完整个缓存。未通过验证的本地副本不会进入完成记录。
        let cached = job.track_file(&file.path, file.size, FileAction::Reuse);
        let result = verify(&destination);
        job.check()?;
        if result.is_ok() {
            cached.finish();
            return result;
        }
        // 只有校验失败才单独复查缓存。摘要正确时保留原始的解压、写盘或第二摘要错误，
        // 不将本地错误当作下载失败重试。损坏的缓存照常从已许可的地址重新取得。
        if files::matches(&destination, file.size, &file.hash, job)? {
            return result;
        }
    }
    fetch_file(source, file, &destination, job)?;
    verify(&destination)
}

/// 调用方已经独占这一缓存位置。镜像切换和重试沿用路径锁，每次实际传输单独申请连接。
fn fetch_file(source: Source, file: &Artifact, destination: &Path, job: &Job) -> Result<()> {
    let Origin::Remote(urls) = &file.origin else {
        bail!("该文件没有公开下载地址。")
    };
    ensure!(
        !urls.is_empty() && urls.len() <= 17,
        "整合包文件没有有效下载源。"
    );
    let mut last = None;
    // 每个地址独立验证。优先使用作者给出的下一镜像，仅重试暂时失败的原始地址。
    let fetch = |url: &Url, split: bool| {
        run(job, |_| async move {
            // 每个镜像从零报告本次传输，沿用 save 的分块节流和最终校验时机。
            let client = file_client(file.size)?;
            let activity = job.track_file(&file.path, file.size, FileAction::Download);
            save(
                split.then_some(&client),
                |offset| get(client.clone(), source, Purpose::File(offset), url.clone()),
                destination,
                &file.hash,
                file.size,
                job,
                |bytes| activity.received(bytes),
            )
            .await?;
            activity.finish();
            Ok(())
        })
    };
    let mut retry: Vec<_> = urls.iter().map(|url| (Instant::now(), url)).collect();
    for attempt in 0..=retries() {
        if retry.is_empty() {
            break;
        }
        // 后续重试仅保留原始请求，不重复建立失败的分段连接。
        retry.sort_by_key(|(ready, _)| *ready);
        for (ready, url) in std::mem::take(&mut retry) {
            wait(job, ready.saturating_duration_since(Instant::now()))?;
            match fetch(url, attempt == 0) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    job.check()?;
                    let Some(failure) = error.downcast_ref::<Failure>() else {
                        return Err(error);
                    };
                    if failure.temporary {
                        retry.push((Instant::now() + Duration::from_millis(600), url));
                    } else if failure.status == 429
                        && let Some(seconds) = failure.after
                    {
                        // 只按来源明确给出的等待时间重试。先试清单的其他镜像，避免把等待叠加到换源耗时上。
                        retry.push((Instant::now() + Duration::from_secs(seconds), url));
                    }
                    last = Some(error);
                }
            }
        }
    }
    Err(last.context("没有可用的整合包镜像。")?)
}
