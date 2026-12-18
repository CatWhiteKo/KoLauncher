//! 启动器进程的本地诊断。与 Minecraft 的崩溃报告分开保存，不接收游戏输出或用户配置。
use crate::{game, io, library};
use anyhow::Result;
use std::{
    backtrace::Backtrace,
    fs::{self, File},
    io::Write,
    panic,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::SystemTime,
};

/// 设置页查询时不创建目录。沿便携目录逐级核对，拒绝符号链接和 Windows 目录联接。
pub(crate) fn directory() -> Result<PathBuf> {
    game::checked_path(&io::launcher_dir()?, "data/launcher-crashes", true)
}

/// 启动失败时数据目录可能尚未建立。只在合法的便携根目录下写入，不回退到临时目录。
fn create(filename: &str) -> Result<File> {
    let dir = directory()?;
    let data = dir
        .parent()
        .ok_or_else(|| anyhow::anyhow!("无法定位数据目录。"))?;
    fs::create_dir_all(data)?;
    // 保留父目录与目标目录句柄。Windows 在整个写入文件的打开阶段禁止目录被替换。
    let (_parent, _) = library::identify_directory(data)?;
    fs::create_dir_all(&dir)?;
    let (folder, _) = library::identify_directory(&dir)?;
    #[cfg(windows)]
    {
        // create_new 同时检查重名和已有链接，绝不截断旧报告或链接目标。
        let _guard = folder;
        Ok(File::create_new(dir.join(filename))?)
    }
    #[cfg(unix)]
    {
        use std::os::fd::{AsRawFd, FromRawFd};
        // Unix 可以改名已打开的目录，以刚核验的句柄为基准创建仅本人可读写的报告。
        let name = std::ffi::CString::new(filename)?;
        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: 目录句柄和单段文件名在调用期间有效，成功返回的描述符只由 File 接管一次。
        let fd = unsafe {
            libc::openat(
                folder.as_raw_fd(),
                name.as_ptr(),
                flags,
                0o600 as libc::c_int,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

/// 堆栈文本可能包含机器路径、地址和外部组件信息。只提取已解析的本程序符号，不写原始帧。
fn frame(line: &str) -> Option<&str> {
    // 只解析以帧序号开头的符号行，排除含有项目名的本机构建路径和调试器附加信息。
    let (number, symbol) = line.trim_start().split_once(':')?;
    number.parse::<usize>().ok()?;
    let symbol = symbol
        .trim_start()
        .trim_start_matches('<')
        .strip_prefix("kolauncher::")?;
    let name = symbol
        .split(|c: char| !(c.is_ascii_alphanumeric() || "_:{}".contains(c)))
        .next()?;
    (!name.is_empty() && !name.starts_with("crash::")).then_some(name)
}

/// 先写可用的基本信息。发行版可能没有调试符号，即使无法解析堆栈仍有源码位置可查。
fn save(failure: &str, detail: &str, trace: &Backtrace) -> Result<()> {
    let time = jiff::Timestamp::try_from(SystemTime::now())?;
    let mut report = create(&format!(
        "{}-{}.txt",
        time.as_nanosecond(),
        std::process::id()
    ))?;
    writeln!(report, "KoLauncher {}", env!("CARGO_PKG_VERSION"))?;
    writeln!(report, "UTC 时间：{time}")?;
    writeln!(
        report,
        "系统：{} / {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )?;
    writeln!(report, "异常：{failure}\n{detail}")?;
    // 用有限数量的调用帧定位业务入口。敏感的 panic 消息、错误原文和线程名称均不参与格式化。
    for (index, symbol) in trace
        .to_string()
        .lines()
        .filter_map(frame)
        .take(24)
        .enumerate()
    {
        writeln!(report, "#{index} kolauncher::{symbol}")?;
    }
    Ok(())
}

/// 程序入口最先安装。错误路径不获取应用锁、不弹窗、不联网，写入失败时仍交给原来的钩子。
pub(crate) fn install() {
    static WRITING: AtomicBool = AtomicBool::new(false);
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        // 多线程同时异常时优先保留首个现场，其他线程不排队等待报告写入。
        if !WRITING.swap(true, Ordering::AcqRel) {
            let location = info.location().map_or_else(
                || "源码位置未知".to_owned(),
                |site| {
                    // 编译器提供的源文件名也可能是绝对路径，同时处理两种系统的分隔符。
                    let file = site.file().rsplit(['/', '\\']).next().unwrap_or_default();
                    format!("源码位置：{file}:{}:{}", site.line(), site.column())
                },
            );
            if save("Rust panic", &location, &Backtrace::force_capture()).is_err() {
                let _ = writeln!(std::io::stderr(), "KoLauncher 无法写入本地崩溃报告。");
            }
            WRITING.store(false, Ordering::Release);
        }
        previous(info);
    }));
}

/// 返回错误的启动失败不会触发 panic。仅记录固定阶段名称、标准错误分类和已有的脱敏栈帧。
pub(crate) fn desktop_error(stage: &'static str, error: &anyhow::Error) -> bool {
    if error.is::<crate::library::DirectoryInUse>() {
        return false;
    }
    let detail = if let Some(io) = error.downcast_ref::<std::io::Error>() {
        format!(
            "文件或系统错误：{:?}，系统代码：{:?}",
            io.kind(),
            io.raw_os_error()
        )
    } else if let Some(json) = error.downcast_ref::<serde_json::Error>() {
        format!(
            "JSON 错误：{:?}，行 {}，列 {}",
            json.classify(),
            json.line(),
            json.column()
        )
    } else {
        "错误原文可能包含个人信息，仅在本机错误提示中显示。".to_owned()
    };
    save(stage, &detail, error.backtrace()).is_ok()
}
