//! 自动检查不下载；只有玩家主动选择「安装更新」才能在验签完成后申请正常退出。
use super::{entry, verify, verify::Installer, widgets};
use crate::{
    design::*,
    io,
    job::{Job, Task},
    library::Library,
    locale::english,
};
use anyhow::{Context as _, Result, ensure};
use egui::{Context, Ui, ViewportCommand};
use reqwest::{
    Client, Response, StatusCode,
    header::{ACCEPT_ENCODING, CONTENT_RANGE, HeaderMap, LOCATION, RETRY_AFTER},
};
use semver::Version;
use std::{
    fs::File,
    io::Write,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};
use url::Url;
mod install;
pub(crate) use install::handoff;

const MAX: u64 = 256 * 1024 * 1024;
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const LATEST_API: &str = "https://api.github.com/repos/CatWhiteKo/KoLauncher/releases/latest";
const LATEST_PAGE: &str = "https://github.com/CatWhiteKo/KoLauncher/releases/latest";
const METADATA_TIMEOUT: Duration = Duration::from_secs(15);
// 只在本进程内记住 GitHub 提供的恢复时间，绝不缓存“已是最新版”的结论。
static API_RETRY_AT: AtomicU64 = AtomicU64::new(0);
// 交接只在本进程内保存一次，不接受磁盘上遗留的安装指令。
static PENDING: Mutex<Option<Package>> = Mutex::new(None);
struct Package {
    folder: std::path::PathBuf,
    // 将交接限定在本次创建的目录和平台内，等待退出时不能换成其他文件。
    identity: crate::library::DirectoryId,
    version: Version,
    installer: Installer,
}
#[derive(Clone)]
struct Release {
    version: Version,
    installer: Installer,
    notes: String,
    sums: Vec<u8>,
    sig: Vec<u8>,
    // 发布页跳转只提供版本号，用户选择下载后再从响应中读取实际长度。
    size: Option<u64>,
}
enum Outcome {
    Checked(Option<Release>),
    Downloaded(Package),
}

/// 后台任务本身不掌握退出权限。主动安装和只下载即使收到完全相同的包也必须分别处理。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Request {
    #[default]
    Check,
    Automatic,
    Download,
    Install,
}

pub(crate) enum UpdateEvent {
    Available(String),
    InstallReady,
}

fn t(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}
fn newer(version: &Version) -> Result<bool> {
    ensure!(
        version.pre.is_empty() && version.build.is_empty(),
        "只接受正式版发布。"
    );
    Ok(*version > Version::parse(CURRENT)?)
}

/// 403 可能来自访问策略。只有配额或重试响应头明确指向限流时才提示稍后重试。
fn limited(status: StatusCode, headers: &HeaderMap) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS
        || (status == StatusCode::FORBIDDEN
            && (headers.contains_key(RETRY_AFTER)
                || headers
                    .get("x-ratelimit-remaining")
                    .is_some_and(|v| v == "0")))
}

fn retry_at(headers: &HeaderMap, now: u64) -> Option<u64> {
    // GitHub 的 Retry-After 是相对秒数，配额重置时间则是 Unix 时间戳。
    let seconds = |name: &str| headers.get(name)?.to_str().ok()?.parse::<u64>().ok();
    seconds("retry-after")
        .and_then(|delay| now.checked_add(delay))
        .or_else(|| seconds("x-ratelimit-reset"))
        .filter(|until| *until > now)
}

fn http_error(status: StatusCode, headers: &HeaderMap) -> anyhow::Error {
    let detail = if limited(status, headers) {
        t(
            "GitHub 请求受限，请稍后重试",
            "GitHub rate limit reached. Try again later.",
        )
    } else if status == StatusCode::FORBIDDEN {
        t(
            "GitHub 拒绝访问，请检查网络或代理",
            "GitHub denied access. Check your network or proxy.",
        )
    } else {
        t("GitHub 请求失败", "GitHub request failed")
    };
    anyhow::anyhow!("{detail} (HTTP {})", status.as_u16())
}

/// 只对固定的只读发布请求重试；保留限流、权限错误和重定向的原有检查。
async fn release_get(
    client: &Client,
    address: &str,
    job: &Job,
    timeout: Duration,
) -> Result<Response> {
    let mut remaining = crate::library::network::retries();
    loop {
        job.check()?;
        let response = client
            .get(address)
            // 各跳均请求原始字节，确保安装包长度、分段偏移和签名摘要指向同一份内容。
            .header(ACCEPT_ENCODING, "identity")
            .timeout(crate::library::network::bounded(timeout))
            .send()
            .await;
        let temporary = match &response {
            Ok(reply) => {
                matches!(reply.status().as_u16(), 408 | 502 | 503 | 504)
                    && !reply.headers().contains_key(RETRY_AFTER)
            }
            Err(error) => error.is_timeout() || error.is_connect(),
        };
        if !temporary || remaining == 0 {
            return response.map_err(|error| error.without_url()).context(t(
                "无法连接 GitHub，请检查网络或代理",
                "Cannot reach GitHub. Check your network or proxy.",
            ));
        }
        remaining -= 1;
        drop(response);
        // 保留原有退避时长，等待期间由 io::run 响应取消，也让并行的签名请求继续推进。
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
}

/// 不使用发布说明或上游返回的任意链接。仅允许 GitHub 自身及固定的发行资产域名跳转。
async fn fetch(client: &Client, address: &str, job: &Job, timeout: Duration) -> Result<Response> {
    let mut url = Url::parse(address)?;
    for _ in 0..5 {
        job.check()?;
        ensure!(
            url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && matches!(
                    url.host_str(),
                    Some(
                        "api.github.com"
                            | "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                    )
                ),
            "发布下载地址无效。"
        );
        let response = release_get(client, url.as_str(), job, timeout).await?;
        if response.status().is_redirection() {
            url = url.join(
                response
                    .headers()
                    .get(LOCATION)
                    .context("缺少跳转地址。")?
                    .to_str()?,
            )?;
            continue;
        }
        if response.status() != StatusCode::OK {
            return Err(http_error(response.status(), response.headers()));
        }
        return Ok(response);
    }
    anyhow::bail!("发布地址跳转次数过多。")
}
fn asset(version: &Version, name: &str) -> String {
    format!("https://github.com/CatWhiteKo/KoLauncher/releases/download/v{version}/{name}")
}
async fn small(client: &Client, address: &str, limit: usize, job: &Job) -> Result<Vec<u8>> {
    let response = fetch(client, address, job, METADATA_TIMEOUT).await?;
    read_small(response, limit).await
}
async fn read_small(mut response: Response, limit: usize) -> Result<Vec<u8>> {
    // 逐块检查剩余额度后再扩充缓冲区，缺少长度头时也不能无限读取发布元数据。
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(chunk.len() <= limit - data.len(), "发布元数据过大。");
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}
/// 只解读固定仓库正式版入口的第一跳，不跟随返回的地址，也不抓取页面正文。
fn page_version(status: StatusCode, headers: &HeaderMap) -> Result<Version> {
    if !status.is_redirection() {
        ensure!(status != StatusCode::OK, "GitHub 未返回正式版跳转。");
        return Err(http_error(status, headers));
    }
    let location = headers
        .get(LOCATION)
        .context("缺少正式版跳转地址。")?
        .to_str()?;
    let tag = location
        .strip_prefix("https://github.com/CatWhiteKo/KoLauncher/releases/tag/v")
        .or_else(|| location.strip_prefix("/CatWhiteKo/KoLauncher/releases/tag/v"))
        .context("GitHub 正式版跳转地址无效。")?;
    // 严格解析剩余字符，拒绝额外路径、查询参数和片段。正式版限制由两个入口共用。
    Version::parse(tag).context("GitHub 正式版本号无效。")
}

/// 仅在版本查询被拒绝、限流或临时不可用时改查发布页。解析和验签错误不能触发重试。
fn use_page(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT
    ) || status.is_server_error()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example_package(folder: &std::path::Path) -> Result<Package> {
        let (_, identity) = crate::library::identify_directory(folder)?;
        Ok(Package {
            folder: folder.to_owned(),
            identity,
            version: Version::new(100, 0, 0),
            installer: Installer::Setup,
        })
    }

    fn example_release() -> Release {
        Release {
            version: Version::new(100, 0, 0),
            installer: Installer::Setup,
            notes: String::new(),
            sums: vec![],
            sig: vec![],
            size: None,
        }
    }

    #[test]
    fn one_click_requests_install_only_when_idle() -> Result<()> {
        use egui::{CentralPanel, Event, Modifiers, PointerButton, RawInput, Shape};
        // 真实绘制窄窗中的更新区并单击主按钮，只截取选择结果，绝不启动下载。
        let ctx = Context::default();
        configure(&ctx);
        let mut updater = Updater {
            release: Some(example_release()),
            ..Updater::default()
        };
        let mut draw = |busy, events| {
            let input = RawInput {
                screen_rect: Some(rect(0., 0., 370., 340.)),
                events,
                ..Default::default()
            };
            let mut choice = None;
            let frame = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    choice = updater.offer(ui, busy).unwrap();
                });
            });
            (frame, choice)
        };
        for busy in [true, false] {
            let (output, _) = draw(busy, vec![]);
            let pos = output
                .shapes
                .iter()
                .find_map(|item| match &item.shape {
                    Shape::Text(label)
                        if label.galley.text() == t("安装更新", "Install update") =>
                    {
                        Some(label.pos + label.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .context("未绘制安装更新按钮")?;
            let click = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            draw(busy, vec![Event::PointerMoved(pos), click(true)]);
            let (_, action) = draw(busy, vec![click(false)]);
            assert!(action == (!busy).then_some((Installer::Setup, Request::Install)));
        }
        Ok(())
    }

    #[test]
    fn checks_downloads_and_cancelled_exits_never_install() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut updater = Updater {
            request: Request::Automatic,
            ..Updater::default()
        };
        assert!(matches!(
            updater.finish(Ok(Outcome::Checked(Some(example_release()))))?,
            Some(UpdateEvent::Available(_))
        ));
        assert!(!updater.take_confirmation());
        // 下载期间普通关窗与下载完成在同一帧发生，也只能保存文件，不产生安装事件。
        updater.request = Request::Install;
        assert!(!updater.take_confirmation());
        assert!(
            updater
                .finish(Ok(Outcome::Downloaded(example_package(temp.path())?)))?
                .is_none()
        );
        assert!(updater.awaiting_install() && !updater.take_confirmation());
        // 已验证的包可以主动继续安装，但保存设置失败后下一次关窗不能复用之前的授权。
        updater.request_install(&Context::default());
        assert!(updater.take_confirmation());
        assert!(!updater.take_confirmation());
        updater.package = None;
        updater.request = Request::Install;
        assert!(
            updater
                .finish(Err(anyhow::anyhow!("任务已取消。")))?
                .is_none()
        );
        updater.request = Request::Install;
        assert!(updater.finish(Err(anyhow::anyhow!("摘要不符"))).is_err());
        assert!(!updater.awaiting_install() && !updater.take_confirmation());
        Ok(())
    }

    #[test]
    fn verified_install_closes_once_even_outside_about() -> Result<()> {
        use egui::{RawInput, ViewportEvent, ViewportId};
        // 在临时离线库模拟一次后台完成和下一帧的系统关闭事件，不访问发布服务器或启动安装器。
        let temp = tempfile::tempdir()?;
        let ctx = Context::default();
        configure(&ctx);
        let mut library = Library::open(temp.path().to_owned())?;
        library
            .accounts
            .push(crate::account::Account::local("Player")?);
        let mut app = crate::app::Launcher::new(ctx.clone(), library, None);
        let package = example_package(temp.path())?;
        app.updater.request = Request::Install;
        app.updater.task = Some(Task::start(&ctx, "验证交接", move |_| {
            Ok(Outcome::Downloaded(package))
        }));
        let frame = |app: &mut crate::app::Launcher, close: bool| {
            let mut input = RawInput {
                screen_rect: Some(rect(0., 0., 1040., 720.)),
                ..Default::default()
            };
            if close {
                input
                    .viewports
                    .get_mut(&ViewportId::ROOT)
                    .unwrap()
                    .events
                    .push(ViewportEvent::Close);
            }
            let output = ctx.run(input, |ctx| app.frame(ctx));
            output.viewport_output[&ViewportId::ROOT].commands.clone()
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !frame(&mut app, false).contains(&ViewportCommand::Close) {
            ensure!(
                std::time::Instant::now() < deadline && app.updater.downloading(),
                "未收到更新关窗请求。"
            );
        }
        assert!(PENDING.lock().unwrap().is_none());
        let output = frame(&mut app, true);
        assert!(!output.contains(&ViewportCommand::CancelClose));
        let pending = PENDING.lock().unwrap().take().context("未交接安装包")?;
        assert_eq!(pending.folder, temp.path());
        assert!(!app.updater.awaiting_install() && !app.updater.take_confirmation());
        Ok(())
    }

    #[test]
    fn forbidden_uses_only_official_release_redirect() -> Result<()> {
        // 模拟普通拒绝、限流和官方发布页的首跳，不依赖实际匿名配额。
        let mut headers = HeaderMap::new();
        assert!(use_page(StatusCode::FORBIDDEN));
        assert!(use_page(StatusCode::TOO_MANY_REQUESTS));
        assert!(!use_page(StatusCode::NOT_FOUND));
        let denied = http_error(StatusCode::FORBIDDEN, &headers).to_string();
        headers.insert("x-ratelimit-remaining", "0".parse()?);
        headers.insert("x-ratelimit-reset", "150".parse()?);
        assert_eq!(retry_at(&headers, 100), Some(150));
        assert_eq!(retry_at(&headers, 150), None);
        headers.insert(RETRY_AFTER, "30".parse()?);
        assert_eq!(retry_at(&headers, 100), Some(130));
        assert_ne!(
            denied,
            http_error(StatusCode::FORBIDDEN, &headers).to_string()
        );
        headers.insert(
            LOCATION,
            format!("https://github.com/CatWhiteKo/KoLauncher/releases/tag/v{CURRENT}").parse()?,
        );
        assert!(!newer(&page_version(StatusCode::FOUND, &headers)?)?);
        // 非本仓库、额外路径、预发布和构建后缀均不能进入正式版下载流程。
        for link in [
            "https://example.org/CatWhiteKo/KoLauncher/releases/tag/v2.0.0",
            "/other/KoLauncher/releases/tag/v2.0.0",
            "/CatWhiteKo/KoLauncher/releases/tag/v2.0.0/extra",
            "/CatWhiteKo/KoLauncher/releases/tag/v2.0.0-rc.1",
            "/CatWhiteKo/KoLauncher/releases/tag/v2.0.0+build",
        ] {
            headers.insert(LOCATION, link.parse()?);
            assert!(
                page_version(StatusCode::FOUND, &headers)
                    .and_then(|v| newer(&v))
                    .is_err()
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "需要访问 GitHub，仅手动检查正式版查询链路"]
    fn live_release_check() -> Result<()> {
        // 复用启动器的网络栈，只发起检查，不启动下载或安装任务。
        let job = Job::new(&Context::default(), "检查启动器更新");
        match check(&job)? {
            Outcome::Checked(None) => eprintln!("当前版本 {CURRENT} 已是最新版"),
            Outcome::Checked(Some(release)) => eprintln!("已验签新版 {}", release.version),
            Outcome::Downloaded(_) => anyhow::bail!("检查阶段不应下载安装包"),
        }
        Ok(())
    }
}

async fn latest(client: &Client, job: &Job) -> Result<(Version, Option<serde_json::Value>)> {
    // 公共客户端关闭自动跳转，两个请求都只访问编译时固定的 HTTPS 地址。
    let request = |address: &'static str| release_get(client, address, job, METADATA_TIMEOUT);
    job.check()?;
    let now = || UNIX_EPOCH.elapsed().unwrap_or_default().as_secs();
    let primary = if now() < API_RETRY_AT.load(Ordering::Relaxed) {
        anyhow::anyhow!(
            "{}",
            t("GitHub 接口仍在限流", "GitHub API rate limit still active")
        )
    } else {
        match request(LATEST_API).await {
            Ok(response) if response.status() == StatusCode::OK => {
                let data = read_small(response, 1024 * 1024).await?;
                return api_version(&data);
            }
            Ok(response) if !use_page(response.status()) => {
                return Err(http_error(response.status(), response.headers()));
            }
            Ok(response) => {
                if limited(response.status(), response.headers())
                    && let Some(until) = retry_at(response.headers(), now())
                {
                    API_RETRY_AT.store(until, Ordering::Relaxed);
                }
                http_error(response.status(), response.headers())
            }
            Err(error) => error,
        }
    };
    job.check()?;
    job.progress(
        t("正在查询 GitHub 发布页", "Checking GitHub Releases"),
        0,
        0,
    );
    eprintln!("更新接口不可用，改查 GitHub 发布页，{primary:#}");
    // 两个入口都失败时保留首个错误供界面提示，日志同时显示备用入口失败原因。
    let version = request(LATEST_PAGE)
        .await
        .and_then(|response| page_version(response.status(), response.headers()))
        .with_context(|| {
            format!(
                "{primary} · {}",
                t("发布页也不可用", "Releases page unavailable")
            )
        })?;
    Ok((version, None))
}

fn api_version(data: &[u8]) -> Result<(Version, Option<serde_json::Value>)> {
    let doc: serde_json::Value = serde_json::from_slice(data)?;
    ensure!(
        doc["draft"] == false && doc["prerelease"] == false,
        "此版本尚未正式发布。"
    );
    let tag = doc["tag_name"]
        .as_str()
        .and_then(|v| v.strip_prefix('v'))
        .context("缺少正式版本号。")?;
    Ok((Version::parse(tag)?, Some(doc)))
}

fn check(job: &Job) -> Result<Outcome> {
    // 同一检查任务只进入一次运行时，版本查询和签名元数据共用连接池，不占大文件名额。
    io::run(job, check_release(job))
}

async fn check_release(job: &Job) -> Result<Outcome> {
    let client = io::async_client()?;
    // 两个来源只负责选择目标。新版必须通过同一套独立签名检查才能显示下载操作。
    let (version, doc) = latest(&client, job).await?;
    job.check()?;
    if !newer(&version)? {
        return Ok(Outcome::Checked(None));
    }
    let installer = Installer::current()?;
    let name = installer.filename(&version);
    let size = if let Some(doc) = &doc {
        let size = doc["assets"]
            .as_array()
            .and_then(|rows| rows.iter().find(|a| a["name"] == name))
            .and_then(|a| a["size"].as_u64())
            .context("未找到当前平台安装包。")?;
        ensure!((1..=MAX).contains(&size), "安装包大小无效。");
        Some(size)
    } else {
        None
    };
    // 清单与签名互不依赖，并行读取各自限定的字节数。任一失败立即停止另一项请求。
    let sums_url = asset(&version, "SHA256SUMS");
    let sig_url = asset(&version, "SHA256SUMS.sig");
    let (sums, sig) = tokio::try_join!(
        small(&client, &sums_url, 16384, job),
        small(&client, &sig_url, 64, job),
    )?;
    verify::expected(
        &hex::decode(verify::PUBLIC_KEY)?,
        &sums,
        &sig,
        &name,
        installer.suffix(),
    )?;
    // 说明按纯文本显示，不将网页内容解释成操作、路径或可执行命令。
    let notes = doc
        .as_ref()
        .and_then(|value| value["body"].as_str())
        .unwrap_or_default()
        .chars()
        .take(8192)
        .collect();
    Ok(Outcome::Checked(Some(Release {
        version,
        installer,
        notes,
        sums,
        sig,
        size,
    })))
}
fn download(release: Release, job: &Job) -> Result<Outcome> {
    // 由后台任务统一驱动网络请求，分段探测和单路回退都在同一个运行时内完成。
    io::run(job, download_package(release, job))
}

async fn download_package(release: Release, job: &Job) -> Result<Outcome> {
    // 系统安装目录可能只读，下载位置与当前程序目录无关。
    let base = install::download_directory()?;
    ensure!(
        release.installer == Installer::current()? && newer(&release.version)?,
        "安装目标已变化，请重新检查启动器更新。"
    );
    let name = release.installer.filename(&release.version);
    let client = io::async_client()?;
    // 主请求从首次访问到正文接收完毕始终占用一个名额，额外分段由公共下载器按需申请。
    let _slot = crate::packs::game_slot(job).await?;
    let response = fetch(
        &client,
        &asset(&release.version, &name),
        job,
        Duration::from_secs(300),
    )
    .await?;
    // fetch 已限定 HTTP 200，额外拒绝携带区间头的响应，避免把局部内容当作完整安装包。
    ensure!(
        !response.headers().contains_key(CONTENT_RANGE),
        "安装包响应包含异常下载区间。"
    );
    // 备用入口无包大小时要求下载响应提供长度。写入之前统一检查上下限和可用空间。
    let size = release
        .size
        .or(response.content_length())
        .context("无法确认安装包大小。")?;
    ensure!((1..=MAX).contains(&size), "安装包大小无效。");
    ensure!(
        response.content_length().is_none_or(|n| n == size),
        "安装包大小与声明不符。"
    );
    io::space::require(&base, size)?;
    // 每次下载创建独立目录，避免复用同名文件。Unix 上仅允许当前用户进入。
    let prefix = format!("KoLauncher-{}-", release.version);
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let folder = builder
        .prefix(&prefix)
        .tempdir_in(&base)
        .context("无法创建安装包下载目录。")?;
    let (_guard, identity) = crate::library::identify_directory(folder.path())?;
    // 签名清单、原始签名与安装包同目录，先逐块写入再调用离线验签共用的检查器。
    let path = folder.path().join(&name);
    File::create_new(folder.path().join("SHA256SUMS"))?.write_all(&release.sums)?;
    File::create_new(folder.path().join("SHA256SUMS.sig"))?.write_all(&release.sig)?;
    // 同目录暂存便于分段合并，下载中断时不会留下使用正式文件名的残缺安装包。
    let mut file = tempfile::NamedTempFile::new_in(folder.path())?;
    let mut total = 0u64;
    if let Some(parts) =
        crate::packs::segments::prepare(&client, &response, size, file.path(), job).await?
    {
        // 首个完整响应提供前缀，其余区间只累计新收到的字节，合并时不重复计算进度。
        parts
            .write(response, &mut file, size, job, |count: usize| {
                total += count as u64;
                job.download_progress(&name, total, size);
            })
            .await?;
    } else {
        // 无可用分段时直接消费原响应，逐块检查上限后再落盘，不重新发起整包请求。
        let mut response = response;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            job.check()?;
            total += chunk.len() as u64;
            ensure!(total <= size, "安装包超过声明大小。");
            file.write_all(&chunk)?;
            job.download_progress(&name, total, size);
        }
    }
    // 网络接收结束即归还名额，核对传输总量和合并后的实际长度，再按签名清单中的原名验签。
    drop(_slot);
    job.check()?;
    ensure!(
        total == size && file.as_file().metadata()?.len() == size,
        "安装包下载不完整。"
    );
    file.as_file().sync_all()?;
    drop(file.persist_noclobber(&path)?);
    job.progress(t("正在验证安装包", "Verifying installer"), 0, 0);
    verify::check(&path, job)?;
    job.check()?;
    Ok(Outcome::Downloaded(Package {
        // 安装向导和系统包管理器会在主窗口退出后继续读取文件，核验通过才保留下载目录。
        folder: folder.keep(),
        identity,
        version: release.version,
        installer: release.installer,
    }))
}

#[derive(Default)]
pub(crate) struct Updater {
    // 使用单调时钟，避免本机调整系统日期导致反复发起请求。
    last_check: Option<std::time::Instant>,
    task: Option<Task<Outcome>>,
    request: Request,
    release: Option<Release>,
    package: Option<Package>,
    status: String,
    confirmed: bool,
}
impl Updater {
    pub(crate) fn new(ctx: &Context, lib: &Library) -> Self {
        let mut update = Self::default();
        update.schedule(ctx, lib);
        update
    }

    /// 启动时立即检查，之后按配置唤醒；已有更新待确认时不重复请求或覆盖下载。
    pub(crate) fn schedule(&mut self, ctx: &Context, lib: &Library) {
        if cfg!(test)
            || !lib.auto_updates()
            || verify::PUBLIC_KEY.is_empty()
            || self.task.is_some()
            || self.release.is_some()
            || self.package.is_some()
        {
            return;
        }
        let interval =
            std::time::Duration::from_secs(u64::from(lib.behavior().update_hours) * 3600);
        if let Some(left) = self
            .last_check
            .and_then(|last| interval.checked_sub(last.elapsed()))
        {
            ctx.request_repaint_after(left);
            return;
        }
        if Installer::current().is_ok() {
            self.last_check = Some(std::time::Instant::now());
            self.request = Request::Automatic;
            self.task = Some(Task::start(
                ctx,
                t("检查启动器更新", "Checking for updates"),
                check,
            ));
        }
    }
    pub(crate) fn downloading(&self) -> bool {
        matches!(self.request, Request::Download | Request::Install) && self.task.is_some()
    }

    pub(crate) fn awaiting_install(&self) -> bool {
        self.package.is_some()
    }

    pub(crate) fn poll(&mut self) -> Result<Option<UpdateEvent>> {
        let Some(result) = Task::take(&mut self.task) else {
            return Ok(None);
        };
        self.finish(result)
    }

    fn finish(&mut self, result: Result<Outcome>) -> Result<Option<UpdateEvent>> {
        let request = std::mem::take(&mut self.request);
        self.status.clear();
        match result {
            Ok(Outcome::Checked(None)) => self.status = t("已是最新版", "Up to date").into(),
            Ok(Outcome::Checked(Some(release))) => {
                self.release = Some(release);
                if request == Request::Automatic {
                    return Ok(Some(UpdateEvent::Available(
                        t(
                            "发现新版 KoLauncher，请前往全局设置 → 关于",
                            "KoLauncher update available in Settings → About",
                        )
                        .into(),
                    )));
                }
            }
            Ok(Outcome::Downloaded(package)) => {
                self.release = None;
                self.package = Some(package);
                // 只通知一次。此刻若启动器正忙，保留下载结果，不在稍后空闲时突然关闭。
                if request == Request::Install {
                    return Ok(Some(UpdateEvent::InstallReady));
                }
            }
            Err(error) => {
                if error.to_string() == "任务已取消。" {
                    return Ok(None);
                }
                eprintln!("启动器更新，{error:#}");
                self.status = error.to_string();
                if matches!(request, Request::Install | Request::Download) {
                    return Err(error);
                }
            }
        }
        Ok(None)
    }
    /// 在收取任务结果和尝试保存设置之前消费本次关闭意图。普通关窗只能等待下载，不能安装。
    pub(crate) fn take_confirmation(&mut self) -> bool {
        if self.request == Request::Install {
            self.request = Request::Download;
        }
        std::mem::take(&mut self.confirmed)
    }

    pub(crate) fn request_install(&mut self, ctx: &Context) {
        if self.package.is_some() && !self.confirmed {
            self.confirmed = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    pub(crate) fn arm(&mut self) {
        if self.package.is_some() {
            *PENDING.lock().expect("更新交接锁异常") = self.package.take();
        }
    }
    /// 把版本、安装动作和仅下载放在同一区域。占用或错误说明排在动作之后，避免控件跳位。
    fn offer(&mut self, ui: &mut Ui, busy: bool) -> Result<Option<(Installer, Request)>> {
        let (installer, title) = if let Some(package) = &self.package {
            let label = t("签名和摘要已验证", "Signature and digest verified");
            (
                package.installer,
                format!("KoLauncher {}  ·  {label}", package.version),
            )
        } else {
            let release = self.release.as_ref().expect("已检查的正式版");
            let mut title = format!("KoLauncher {CURRENT} → {}", release.version);
            if let Some(size) = release.size {
                title.push_str(&format!("  ·  {:.1} MiB", size as f64 / 1048576.));
            }
            (release.installer, title)
        };
        ui.add_space(8.);
        ui.colored_label(MINT, title);
        ui.add(egui::Label::new(install::instructions(installer)?).wrap());
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            let install = ui
                .add_enabled_ui(!busy && !self.confirmed, |ui| {
                    button(ui, "update", t("安装更新", "Install update"), true)
                })
                .inner;
            if install.clicked() {
                install.surrender_focus();
                action = Some(Request::Install);
            }
            if self.release.is_some() {
                // 单独保存仍可在游戏运行时使用，但该操作从不申请关闭主窗口。
                if icon(
                    ui,
                    "download",
                    t("仅下载并验证安装包", "Download and verify only"),
                )
                .clicked()
                {
                    action = Some(Request::Download);
                }
            } else if !self.confirmed
                && icon(ui, "close", t("稍后手动安装", "Install manually later")).clicked()
            {
                self.package = None;
            }
        });
        if busy {
            ui.colored_label(
                AMBER,
                t(
                    "请先结束游戏、服务端、联机和文件任务，并完成待处理的编辑。",
                    "Finish games, servers, multiplayer, file operations and pending edits first.",
                ),
            );
        }
        if !self.status.is_empty() {
            ui.colored_label(AMBER, &self.status);
        }
        if let Some(package) = &self.package {
            ui.add(
                egui::Label::new(format!(
                    "{}  {}",
                    t("保存位置", "Saved in"),
                    package.folder.display()
                ))
                .wrap()
                .selectable(true),
            );
        } else if let Some(release) = &self.release
            && !release.notes.is_empty()
        {
            ui.add(egui::Label::new(&release.notes).wrap().selectable(true));
        }
        Ok(action.map(|request| (installer, request)))
    }

    pub(super) fn show(&mut self, ui: &mut Ui, lib: &mut Library, busy: bool) -> Result<()> {
        if verify::PUBLIC_KEY.is_empty() || Installer::current().is_err() {
            ui.colored_label(
                AMBER,
                t(
                    "未配置发布公钥或平台不受支持，在线更新已停用。",
                    "Online updates require a release key and a supported platform.",
                ),
            );
            return Ok(());
        }
        let auto = lib.auto_updates();
        let row = widgets::slot(ui, 58.);
        if widgets::setting_row(
            ui,
            row,
            "auto-updates",
            t("启动时检查更新", "Check at startup"),
            t(
                "仅检查正式版，不自动下载或安装。",
                "Checks stable releases without downloading or installing them.",
            ),
            Some(auto),
            true,
        ) {
            lib.set_auto_updates(!auto)?;
            ui.ctx().request_repaint();
        }
        if lib.auto_updates() {
            let mut behavior = lib.behavior();
            ui.horizontal(|ui| {
                // 检查间隔跟随上方开关的标题对齐，数值仍由原输入框编辑。
                ui.add_space(widgets::SETTING_INSET);
                ui.label(t("运行期间每隔", "While running, check every"));
                ui.add(
                    egui::DragValue::new(&mut behavior.update_hours)
                        .range(1..=8760)
                        .suffix(t(" 小时", " h"))
                        .update_while_editing(false),
                );
                if !crate::locale::english() {
                    ui.label("检查一次");
                }
            });
            if behavior != lib.behavior() {
                lib.set_behavior(behavior)?;
                ui.ctx().request_repaint();
            }
        }
        if let Some(task) = &self.task {
            let p = task.job.snapshot();
            let cancel = if self.request == Request::Install {
                t(
                    "验证通过后将自动退出 · 点击取消",
                    "Closes after verification · Click to cancel",
                )
            } else {
                t("点击取消", "Click to cancel")
            };
            if entry(ui, "download", &p.phase, cancel, "close", true) {
                task.job.cancel();
            }
            let area = widgets::slot(ui, 4.);
            widgets::progress(
                ui,
                "self-update",
                area,
                p.bytes
                    .and_then(|(done, total)| (total > 0).then(|| done as f32 / total as f32)),
            );
        } else if self.release.is_some() || self.package.is_some() {
            if let Some((installer, request)) = self.offer(ui, busy)? {
                self.status.clear();
                if request == Request::Install
                    && let Err(error) = install::available(installer)
                {
                    // 缺少授权工具时仍可选择仅下载；不退出、不发起网络请求，也不遗留安装标记。
                    eprintln!("无法启动更新，{error:#}");
                    self.status = error.to_string();
                    ui.ctx().request_repaint();
                    return Ok(());
                }
                if let Some(item) = self.release.clone() {
                    // 保留已验签的发布信息，取消或网络失败可以直接重试同一个版本。
                    self.request = request;
                    self.task = Some(Task::start(
                        ui.ctx(),
                        t("正在下载安装包", "Downloading installer"),
                        move |job| download(item, job),
                    ));
                } else if request == Request::Install {
                    self.request_install(ui.ctx());
                }
            }
        } else if entry(
            ui,
            "inspect",
            t("检查启动器更新", "Check for updates"),
            if self.status.is_empty() {
                CURRENT
            } else {
                &self.status
            },
            "forward",
            true,
        ) {
            self.status.clear();
            self.last_check = Some(std::time::Instant::now());
            self.request = Request::Check;
            self.task = Some(Task::start(
                ui.ctx(),
                t("检查启动器更新", "Checking for updates"),
                check,
            ));
        }
        Ok(())
    }
}
