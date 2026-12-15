//! 所有目录和文件传输都经过这里。工作线程复用 HTTPS 客户端，不缓存票据、Cookie 或认证材料。

use super::{Artifact, Origin, Project, Source, files};
use crate::{io::async_client, job::Job, mmc::Digest};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Response, header};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::VecDeque,
    fmt,
    future::Future,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
use tokio::runtime::{Builder, Runtime};
use url::Url;

const METADATA_LIMIT: usize = 24 * 1024 * 1024;
const API_LIMIT: usize = 4 * 1024 * 1024;
const ICON_LIMIT: usize = 2 * 1024 * 1024;
const CACHE_LIMIT: usize = 32 * 1024 * 1024;

// 每个传输线程一套运行时和连接池。任务结束时请求被丢弃，不需要等读超时才能取消。
thread_local! {
    static NETWORK: RefCell<Option<(Runtime, Client)>> = const { RefCell::new(None) };
}

fn run<T, F: Future<Output = Result<T>>>(
    job: &Job,
    request: impl FnOnce(Client) -> F,
) -> Result<T> {
    job.check()?;
    NETWORK.with(|slot| {
        let mut local = slot
            .try_borrow_mut()
            .context("整合包网络请求不能嵌套执行。")?;
        if local.is_none() {
            let runtime = Builder::new_current_thread().enable_all().build()?;
            let client = {
                let _guard = runtime.enter();
                async_client()?
            };
            *local = Some((runtime, client));
        }
        let (runtime, client) = local.as_ref().context("网络线程未能初始化。")?;
        runtime.block_on(async {
            // 与 DNS、连接协商及每次分块读取同时监听取消。释放请求时同步丢弃尚未发布的临时文件。
            tokio::select! {
                value = request(client.clone()) => value,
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
    })
}

struct Cached {
    url: Url,
    time: Instant,
    data: Arc<[u8]>,
}

#[derive(Default)]
struct Metadata {
    entries: VecDeque<Cached>,
    bytes: usize,
    revision: u64,
}

static CACHE: LazyLock<Mutex<Metadata>> = LazyLock::new(Mutex::default);

pub(super) fn revision() -> u64 {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).revision
}

pub(super) fn refresh() {
    // 主动刷新会废弃已发出但未完成的旧响应，不让其回填刚清空的缓存。
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.entries.clear();
    cache.bytes = 0;
    cache.revision = cache.revision.wrapping_add(1);
}

impl Metadata {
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
        if self.revision != revision || data.len() > CACHE_LIMIT {
            return;
        }
        while self.bytes + data.len() > CACHE_LIMIT || self.entries.len() >= 512 {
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

/// 上层只需要区分暂时故障、票据失效和限流，不返回错误响应正文或包含令牌的地址。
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
            300..=399 => formatter.write_str("服务返回了不允许的重定向。"),
            400 | 413 | 422 => formatter.write_str("查询参数或文件编号无效。"),
            401 | 403 => formatter.write_str("服务未开放访问或授权已失效。"),
            404 => formatter.write_str("未找到对应的项目或文件。"),
            408 | 504 => formatter.write_str("服务响应超时，请稍后重试。"),
            410 => formatter.write_str("文件票据已经失效，请重试。"),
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
    File,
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
        (Purpose::Catalog { .. }, Source::Modrinth) => host == "api.modrinth.com",
        (Purpose::Catalog { .. }, Source::Ftb) => host == "api.feed-the-beast.com",
        (Purpose::Catalog { .. }, Source::AtLauncher) => host == "api.atlauncher.com",
        (Purpose::File, Source::Modrinth) => matches!(
            host,
            "cdn.modrinth.com"
                | "github.com"
                | "raw.githubusercontent.com"
                | "objects.githubusercontent.com"
                | "release-assets.githubusercontent.com"
                | "gitlab.com"
        ),
        (Purpose::File, Source::Ftb) => matches!(
            host,
            "cdn.feed-the-beast.com"
                | "files.feed-the-beast.com"
                | "api.feed-the-beast.com"
                | "dist.modpacks.ch"
        ),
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
        (Purpose::Icon, Source::Ftb) => host == "cdn.feed-the-beast.com",
        (Purpose::Icon, Source::CurseForge) => host.ends_with(".forgecdn.net"),
        _ => false,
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
            Purpose::Catalog { seconds } => request.timeout(Duration::from_secs(seconds)),
            // 需要校验长度和摘要的文件必须以原始字节传输。大文件只受连接和连续读超时限制。
            Purpose::File => request.header(header::ACCEPT_ENCODING, "identity"),
            Purpose::Icon | Purpose::Illustration => request
                .header(header::ACCEPT_ENCODING, "identity")
                .timeout(Duration::from_secs(20)),
        };
        let response = request.send().await.map_err(Failure::from)?;
        if !response.status().is_redirection() {
            status(&response)?;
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
        url = url.join(location).context("整合包重定向地址无效。")?;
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

/// 仅在来源明确提供同一资源的两种寻址方式时，才给第二次尝试换地址。
/// 缓存始终使用不变的项目编号，调用方解析正文或版本时仍须核对返回的归属。
pub(super) fn catalog_with_alternate(
    source: Source,
    url: Url,
    alternate: Option<Url>,
    job: &Job,
) -> Result<Value> {
    job.check()?;
    // 有备用地址时，首次等待响应头最多 8 秒，保留更多时间给较慢的完整返回。
    let purpose = Purpose::Catalog {
        seconds: if alternate.is_some() { 36 } else { 20 },
    };
    ensure!(allowed(source, purpose, &url), "目录来源无效。");
    let revision = {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(data) = cache.get(&url) {
            drop(cache);
            return serde_json::from_slice(&data).context("目录缓存的 JSON 无效。");
        }
        cache.revision
    };
    let fetch = |address: Url, has_alternate: bool| {
        run(job, |client| async move {
            let response = get(client, source, purpose, address);
            // 只有在存在备用路径时才提前结束无响应的首轮等待。已开始收取的正文沿用完整传输时限。
            let response = if has_alternate {
                tokio::time::timeout(Duration::from_secs(8), response)
                    .await
                    .map_err(|_| Failure {
                        status: 408,
                        after: None,
                        temporary: true,
                    })??
            } else {
                response.await?
            };
            bytes(response, METADATA_LIMIT, job).await
        })
    };
    // 暂时故障只重试一次，限流、禁止访问或内容无效时均不切换到第二个地址。
    let data = match fetch(url.clone(), alternate.is_some()) {
        Err(error) if transient(&error) => {
            wait(job, Duration::from_millis(600))?;
            fetch(alternate.unwrap_or_else(|| url.clone()), false)?
        }
        result => result?,
    };
    let parsed = serde_json::from_slice(&data).context("来源返回的清单不是有效 JSON。")?;
    job.check()?;
    // 可能是数十 MiB 的公开目录。只在持锁时共享引用，避免大块复制阻塞 UI 的刷新操作。
    let data = Arc::from(data);
    CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(url, data, revision);
    Ok(parsed)
}

/// 图片请求遇到短暂网络故障只重试一次。格式不符、权限拒绝和超限不应触发重复下载。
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
    match fetch() {
        Err(error) if transient(&error) => {
            wait(job, Duration::from_millis(450))?;
            fetch()
        }
        result => result,
    }
}

pub(super) fn icon(project: &Project, job: &Job) -> Result<Vec<u8>> {
    let url = address(&project.icon).context("缩略图地址无效。")?;
    media(project.source, Purpose::Icon, url, ICON_LIMIT, job)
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
    // 仅由内置来源适配器传入端点，目录查询不传递 Cookie、不跟随跳转、不长期存储票据。
    run(job, |client| async move {
        let response = client
            .post(url)
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::ACCEPT, "application/json")
            .timeout(Duration::from_secs(timeout))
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

async fn save(
    mut response: Response,
    destination: &Path,
    expected: &str,
    size: u64,
    job: &Job,
    mut progress: impl FnMut(u64),
) -> Result<()> {
    status(&response)?;
    ensure!(
        size <= files::MAX_FILE && response.content_length().is_none_or(|len| len == size),
        "下载文件大小与清单不符。"
    );
    let mut digest = Digest::new(files::bits(expected)?)?;
    let parent = destination.parent().context("下载缓存目录无效。")?;
    files::check_dir(parent)?;
    let mut temp = NamedTempFile::new_in(parent).context("无法创建整合包缓存。")?;
    let mut total = 0;
    // 只在收到完整数据后替换缓存。任何取消、超长、截断或摘要错误均丢弃未发布的临时内容。
    while let Some(block) = response.chunk().await.map_err(Failure::from)? {
        job.check()?;
        total += block.len() as u64;
        ensure!(total <= size, "下载内容超过清单声明的大小。");
        temp.write_all(&block).context("无法写入整合包下载缓存。")?;
        digest.update(&block);
        progress(total);
    }
    ensure!(
        total == size && digest.finish() == expected,
        "下载文件大小或摘要校验失败。"
    );
    files::publish(temp, destination, true, job)
}

pub(super) fn download(root: &Path, source: Source, file: &Artifact, job: &Job) -> Result<PathBuf> {
    let Origin::Remote(urls) = &file.origin else {
        bail!("该文件没有公开下载地址。")
    };
    let destination = files::cached(root, &file.hash)?;
    if files::matches(&destination, file.size, &file.hash, job)? {
        return Ok(destination);
    }
    ensure!(
        !urls.is_empty() && urls.len() <= 17,
        "整合包文件没有有效下载源。"
    );
    let mut last = None;
    let mut retry = Vec::new();
    // 每个地址独立验证。优先使用作者给出的下一镜像，仅对暂时失败的原始地址重试一次。
    let fetch = |url: &Url| {
        run(job, |client| async {
            let response = get(client, source, Purpose::File, url.clone()).await?;
            save(response, &destination, &file.hash, file.size, job, |_| {}).await
        })
    };
    for url in urls {
        match fetch(url) {
            Ok(()) => return Ok(destination),
            Err(error) => {
                job.check()?;
                if transient(&error) {
                    retry.push(url);
                } else if error.downcast_ref::<Failure>().is_none() {
                    return Err(error);
                }
                last = Some(error);
            }
        }
    }
    if !retry.is_empty() {
        wait(job, Duration::from_millis(600))?;
        for url in retry {
            match fetch(url) {
                Ok(()) => return Ok(destination),
                Err(error) if error.downcast_ref::<Failure>().is_some() => last = Some(error),
                Err(error) => return Err(error),
            }
        }
    }
    Err(last.context("没有可用的整合包镜像。")?)
}

/// 只有此函数会发送短期下载票据。票据始终留在固定 Worker，Modrinth 分支单独创建无凭据的 GET。
pub(super) fn authorized(
    file: &super::curse::File,
    alternate: Option<&Url>,
    destination: &Path,
    job: &Job,
    progress: impl FnMut(u64),
) -> Result<()> {
    run(job, |client| async move {
        let response = if let Some(url) = alternate {
            ensure!(
                secure(url)
                    && url.host_str() == Some("cdn.modrinth.com")
                    && url.path().starts_with("/data/")
                    && !url.path().ends_with('/'),
                "同文件下载地址无效。"
            );
            client
                .get(url.clone())
                .header(header::ACCEPT_ENCODING, "identity")
                .send()
                .await
                .map_err(Failure::from)?
        } else {
            ensure!(!file.ticket.is_empty(), "缺少 CurseForge 文件下载票据。");
            let url = super::curse::endpoint()?.join("download")?;
            let response = client
                .post(url)
                .header(header::ACCEPT_ENCODING, "identity")
                .header(header::CACHE_CONTROL, "no-store")
                .header(header::ACCEPT, "application/octet-stream")
                .json(&json!({
                    "projectId":file.project, "fileId":file.id, "size":file.size,
                    "sha1":file.sha1, "ticket":file.ticket,
                }))
                .send()
                .await
                .map_err(Failure::from)?;
            status(&response)?;
            ensure!(
                mime(&response).eq_ignore_ascii_case("application/octet-stream"),
                "CurseForge 文件响应格式无效。"
            );
            response
        };
        save(response, destination, &file.sha1, file.size, job, progress).await
    })
}
