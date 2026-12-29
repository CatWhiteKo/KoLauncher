//! 本机文件读写、网络和子进程的公共约束。
mod recycle;
pub(crate) mod physical;
pub(crate) mod space;
pub(crate) mod resume;
use crate::library::network::{Network, Mode};
use anyhow::{Context, Result, ensure};
pub(crate) use recycle::{RecycleIssue, recycle};
use reqwest::{Client, blocking, redirect::Policy};
use serde_json::Value;
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub const MAX_CONFIG: u64 = 8 * 1024 * 1024;
// 每路下载都会占用线程和文件句柄，限制同时传输的请求数量。
pub const MAX_DOWNLOAD_PARALLELISM: usize = 32;
// 首次使用、配置缺少并发数及恢复默认时均使用 32 路，已保存的用户选择保持不变。
pub const DEFAULT_DOWNLOAD_PARALLELISM: usize = MAX_DOWNLOAD_PARALLELISM;
const USER_AGENT: &str = concat!(
    "KoLauncher/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/CatWhiteKo/KoLauncher)"
);

/// DEB 和 pacman 包由系统安装到固定路径。DMG 内的应用有随包签名的标识，移动后仍沿用用户目录。
/// 便携版没有这个标识，依旧可以把整个实例库随应用一起移动。
pub(crate) fn system_install(executable: &Path) -> bool {
    if cfg!(target_os = "linux") {
        return executable == Path::new("/usr/bin/kolauncher");
    }
    cfg!(target_os = "macos")
        && executable.ends_with("Contents/MacOS/KoLauncher")
        && executable.ancestors().nth(2).is_some_and(|contents| {
            contents.join("Resources/KoLauncher.installed").is_file()
        })
}

/// 从实际程序定位数据根目录，快捷方式的起始目录不会改变数据位置。
pub(crate) fn launcher_dir() -> Result<PathBuf> {
    let executable = std::env::current_exe().context("无法获取启动器程序路径。")?;
    // 系统目录可能只读或由多名用户共享。每个账号独立存放实例、配置和 Java。
    if system_install(&executable) {
        return Ok(dirs::data_local_dir()
            .filter(|path| path.is_absolute())
            .context("无法确定当前用户的应用数据目录。")?
            .join("KoLauncher"));
    }
    let directory = executable
        .parent()
        .filter(|path| path.is_absolute())
        .context("无法确定启动器所在目录。")?;
    // macOS 的可执行文件位于应用包内部，用户数据与 .app 平级，避免写入签名包。
    #[cfg(target_os = "macos")]
    if directory.ends_with("Contents/MacOS")
        && let Some(bundle) = directory.ancestors().nth(2)
        && bundle
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    {
        return Ok(bundle
            .parent()
            .context("无法确定应用包所在目录。")?
            .to_owned());
    }
    Ok(directory.to_owned())
}

pub fn regular(meta: &fs::Metadata) -> bool {
    // Windows 的目录联接同样可能跨出用户指定的位置，不能只检查符号链接类型。
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return false;
        }
    }
    !meta.is_symlink()
}

/// 模组清单、原版文件和加载器共用同一组校验线程。始终按输入顺序返回，不能按完成顺序重排类路径。
pub(crate) fn check_files<Item: Sync, Output: Send>(
    files: &[Item],
    phase: &str,
    job: &crate::job::Job,
    check: impl Fn(&Item) -> Result<Output> + Sync,
) -> Result<Vec<Output>> {
    use rayon::prelude::*;
    use std::sync::{LazyLock, Mutex};

    // 并发数独立于网络下载上限。多开时只由一个批次借用线程池，避免一个暂停任务堵住其他实例。
    static WORKERS: LazyLock<Option<Mutex<rayon::ThreadPool>>> = LazyLock::new(|| {
        let count = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(4);
        if count == 1 {
            return None;
        }
        rayon::ThreadPoolBuilder::new()
            .num_threads(count)
            .thread_name(|index| format!("ko-file-check-{index}"))
            .build()
            .inspect_err(|error| eprintln!("无法创建文件校验线程池，改用顺序校验：{error}"))
            .map(Mutex::new)
            .ok()
    });

    job.check()?;
    let total = files.len();
    job.progress(phase, 0, total);
    // 只在报告进度时短暂串行，磁盘访问和摘要计算均在锁外；大包不必为每个小文件重绘。
    let completed = Mutex::new(0usize);
    let interval = total.div_ceil(100).max(1);
    let verify = |item: &Item| {
        job.check()?;
        let value = check(item)?;
        let mut done = completed.lock().expect("文件校验进度锁异常");
        *done += 1;
        if *done == total || done.is_multiple_of(interval) {
            job.progress(phase, *done, total);
        }
        Ok(value)
    };
    // 只有一个文件、线程不可用或其他任务已占用线程池时，直接由当前后台任务执行相同的检查。
    let checked = if total > 1
        && let Some(workers) = WORKERS.as_ref()
        && let Ok(pool) = workers.try_lock()
    {
        pool.install(|| files.par_iter().map(&verify).collect::<Result<Vec<_>>>())
    } else {
        files.iter().map(verify).collect()
    };
    job.check()?;
    checked
}

pub fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    // 同时限制元数据与实际读取长度，以防文件在读取期间被换成超大文件。
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        regular(&meta) && meta.is_file() && meta.len() <= limit,
        "文件类型或大小异常。"
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "读取内容超过大小上限。");
    Ok(bytes)
}

/// 在线项目配图和本地模组图标共享格式、尺寸与内存上限。只按实际内容识别格式。
pub fn decode_image(data: &[u8], thumbnail: bool) -> Result<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()?;
    ensure!(
        matches!(
            reader.format(),
            Some(
                image::ImageFormat::Png
                    | image::ImageFormat::Jpeg
                    | image::ImageFormat::WebP
                    | image::ImageFormat::Gif
            )
        ),
        "项目图片格式不支持。"
    );
    let mut limits = image::Limits::default();
    let bound = if thumbnail { 2048 } else { 4096 };
    limits.max_image_width = Some(bound);
    limits.max_image_height = Some(bound);
    limits.max_alloc = Some(if thumbnail { 32 } else { 72 } * 1024 * 1024);
    reader.limits(limits);
    let source = reader.decode()?;
    let (w, h) = (source.width(), source.height());
    ensure!(w > 0 && h > 0, "项目图片尺寸无效。");
    Ok(source)
}

pub fn read_json(path: &Path) -> Result<Value> {
    let bytes =
        read_limited(path, MAX_CONFIG).with_context(|| format!("无法读取 {}", path.display()))?;
    serde_json::from_slice(&bytes)
        .with_context(|| format!("JSON 文件无效，位置为 {}", path.display()))
}

/// 目录发布为单次不覆盖的同盘改名。即使用户在检查后新建了同名空目录，也绝不能被覆盖。
pub fn move_directory(home: &Path, destination: &Path) -> Result<()> {
    #[cfg(windows)]
    let success = {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::MoveFileW;
        let wide = |path: &Path| {
            path.as_os_str()
                .encode_wide()
                .chain([0])
                .collect::<Vec<_>>()
        };
        let from = wide(home);
        let to = wide(destination);
        // SAFETY: 两个 UTF-16 路径都在本函数内生成并追加 NUL，调用期间均有效；MoveFileW 不覆盖既有目录。
        unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) != 0 }
    };
    #[cfg(unix)]
    let success = {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let from = CString::new(home.as_os_str().as_bytes())?;
        let to = CString::new(destination.as_os_str().as_bytes())?;
        #[cfg(target_os = "linux")]
        // SAFETY: 使用两个有效绝对路径和不覆盖标志，不需要目录描述符，不保存指针。
        unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            ) == 0
        }
        #[cfg(target_os = "macos")]
        // SAFETY: CString 保证指针有效且路径不含嵌入零字节，RENAME_EXCL 禁止覆盖既有目标。
        unsafe {
            libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) == 0
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            anyhow::bail!("此系统不支持禁止覆盖的目录移动。");
        }
    };
    if !success {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    // 同目录写临时文件，完成并同步后再替换目标；失败时保留原有文件。
    let parent = path.parent().context("无法定位目标文件夹。")?;
    fs::create_dir_all(parent)?;
    if let Ok(meta) = fs::symlink_metadata(path) {
        ensure!(regular(&meta) && meta.is_file(), "目标不是常规文件。");
    }
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    file.persist(path)
        .with_context(|| format!("无法提交 {}", path.display()))?;
    Ok(())
}

pub fn write_json(path: &Path, value: &Value) -> Result<()> {
    let data = serde_json::to_vec(value)?;
    ensure!(
        data.len() as u64 <= MAX_CONFIG,
        "配置超过 8 MiB，未替换原文件。"
    );
    write_atomic(path, &data)
}

pub fn client() -> Result<blocking::Client> {
    // 登录、目录和下载按任务隔离，禁止自动跟随重定向，避免票据跟随地址转发。
    let settings = Network::current();
    let builder = blocking::Client::builder()
        .user_agent(USER_AGENT)
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10).min(settings.timeout()))
        .timeout(settings.timeout());
    let builder = match settings.proxy()? {
        Some(proxy) => builder.proxy(proxy),
        None if settings.mode == Mode::Direct => builder.no_proxy(),
        None => builder,
    };
    Ok(builder.build()?)
}

pub fn async_client() -> Result<Client> {
    configured_client(&Network::current(), false)
}

/// 大附件使用独立 HTTP/1.1 传输连接，小文件和目录通过 HTTP/2 复用会话。
/// 使用创建连接池时的配置快照，避免配置切换期间旧代理被缓存到新的池中。
pub(crate) fn configured_client(settings: &Network, large: bool) -> Result<Client> {
    // 只限制连接和连续等待时间，大文件持续有进度时不限制总时长。
    // 重试次数由各下载流程统一计数，底层不再附加隐式重试。
    let builder = Client::builder()
        .user_agent(USER_AGENT)
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10).min(settings.timeout()))
        .read_timeout(settings.timeout());
    let builder = match settings.proxy()? {
        Some(proxy) => builder.proxy(proxy),
        None if settings.mode == Mode::Direct => builder.no_proxy(),
        None => builder,
    };
    Ok(if large {
        builder.http1_only().pool_max_idle_per_host(4)
    } else {
        builder.http2_adaptive_window(true)
    }.build()?)
}

pub fn java_command(path: &Path) -> Command {
    // 始终直接启动指定入口，清除可能覆盖用户 JVM 设置的环境参数。
    let mut cmd = Command::new(path);
    for key in [
        "JAVA_TOOL_OPTIONS",
        "_JAVA_OPTIONS",
        "JDK_JAVA_OPTIONS",
        "CLASSPATH",
        "CURSEFORGE_API_KEY",
    ] {
        cmd.env_remove(key);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW，避免探测时反复弹出控制台。
    }
    cmd
}

/// Java 与游戏共用的可取消异步入口。丢弃未完成的网络 Future 即可停止连接和临时文件写入。
pub fn run<T>(
    job: &crate::job::Job,
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    job.check()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::select! {
            biased;
            _ = async {
                while !job.cancelled() {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
            } => anyhow::bail!("任务已取消。"),
            result = work => result,
        }
    })
}
