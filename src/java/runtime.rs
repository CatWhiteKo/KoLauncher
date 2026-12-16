//! Java 路径、构建身份与短时探测。四组信息分别来自固定目录名、发行标记、release 和 JVM 自报。
//! 对启动器管理的构建，这四组信息须互相吻合；系统 Java 则只按实际可执行文件识别。

use super::{Runtime, path_key};
use crate::{io::java_command, job::Job};
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use std::{
    collections::HashMap,
    env,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::{Arc, LazyLock, Mutex, OnceLock, RwLock, mpsc},
    thread,
    time::{Duration, Instant},
};

pub(super) const JAVA: &str = if cfg!(windows) { "java.exe" } else { "java" };
pub(super) const MARKER: &str = ".kolauncher-java";
pub(super) const OWNER: &str = ".kolauncher-install";

/// 将常见 CPU 别名统一到候选列表与兼容性判断共用的写法。未知架构仅展示，绝不猜测。
pub(super) fn architecture(value: &str) -> String {
    let cpu = value.to_ascii_lowercase();
    match cpu.as_str() {
        "amd64" | "x64" => "x86_64".into(),
        "aarch64" => "arm64".into(),
        "i386" | "i486" | "i586" | "i686" => "x86".into(),
        _ => cpu,
    }
}

/// 程序旁固定的 java 目录。macOS 的二进制在应用包内，安装目录应与 .app 平级。
pub(super) fn root() -> Option<&'static Path> {
    static ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
    ROOT.get_or_init(|| {
        let executable = env::current_exe().ok()?;
        let directory = executable.parent().filter(|path| path.is_absolute())?;
        #[cfg(target_os = "macos")]
        let directory = if directory.ends_with("Contents/MacOS")
            && directory
                .parent()?
                .parent()?
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            directory.ancestors().nth(3)?
        } else {
            directory
        };
        Some(directory.join("java"))
    })
    .as_deref()
}

/// 同一构建可以并行探测；回收时独占它的写锁。锁表的互斥量不跨文件访问或进程等待。
pub(super) fn installation_lock(id: &str) -> Arc<RwLock<()>> {
    static LOCKS: LazyLock<Mutex<HashMap<String, Arc<RwLock<()>>>>> =
        LazyLock::new(Default::default);
    let mut locks = LOCKS.lock().expect("Java 构建锁表意外中止");
    Arc::clone(locks.entry(id.to_owned()).or_default())
}

/// 版本的数值部分仅用于排序与核对，不改动原始目录名。只允许完整的非负十进制版本段。
pub(super) fn version_parts(raw: &str) -> Option<Vec<u32>> {
    let mut parts = Vec::new();
    for part in raw.split('.') {
        let n = part.parse::<u32>().ok()?;
        if parts.len() >= 16 || n > i32::MAX as u32 || n.to_string() != part {
            return None;
        }
        parts.push(n);
    }
    while parts.len() > 1 && parts.last() == Some(&0) {
        parts.pop();
    }
    Some(parts)
}

#[derive(Debug)]
pub(super) struct Managed {
    pub id: String,
    pub parts: Vec<u32>,
    pub build: u32,
}

impl Managed {
    /// 构建 ID 同时用于目录拼接与回收，所以拒绝前导零、空白、额外后缀和路径分隔符。
    pub fn parse(id: &str) -> Option<Self> {
        let (number, build_text) = id.split_once('+')?;
        let parts = version_parts(number)?;
        let build = build_text.parse::<u32>().ok()?;
        if parts[0] < super::MIN_MAJOR
            || build == 0
            || build > i32::MAX as u32
            || build.to_string() != build_text
        {
            return None;
        }
        Some(Self {
            id: id.to_owned(),
            parts,
            build,
        })
    }

    pub fn home(&self) -> Option<PathBuf> {
        Some(root()?.join(&self.id))
    }

    pub fn entry(&self) -> Option<PathBuf> {
        Some(self.home()?.join("bin").join(JAVA))
    }

    /// 允许 25.0.0 与 25 这种省略尾零的等价写法。版本后若声明构建号，也必须一致。
    pub fn matches(&self, value: &str) -> bool {
        // Azul 清单与受管目录使用 8.0.442+6，而 Java 8 的 release、java.version、
        // java.runtime.version 使用 1.8.0_442 或 1.8.0_442-b06。只在读取发行信息时转换，
        // 目录、安装锁、摘要凭据和回收仍然使用同一个严格的数字 ID。
        if self.parts[0] == 8 && value.starts_with("1.8.") {
            static LEGACY: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r"\A1\.8\.0_([0-9]+)(?:-b([0-9]+))?\z").expect("固定 Java 8 版本正则")
            });
            let Some(fields) = LEGACY.captures(value) else {
                return false;
            };
            return self.parts.len() == 3
                && self.parts[1] == 0
                && fields[1].parse::<u32>().ok() == Some(self.parts[2])
                && fields
                    .get(2)
                    .is_none_or(|build| build.as_str().parse::<u32>().ok() == Some(self.build));
        }
        static FORMAT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\A([0-9]+(?:\.[0-9]+)*)(?:\+([0-9]+)(?:-[A-Za-z0-9][A-Za-z0-9_.-]*)?)?\z")
                .expect("固定 Java 版本正则")
        });
        let Some(captures) = FORMAT.captures(value) else {
            return false;
        };
        version_parts(&captures[1]).as_ref() == Some(&self.parts)
            && captures
                .get(2)
                .is_none_or(|s| s.as_str().parse::<u32>().ok() == Some(self.build))
    }
}

/// 显示、启动与回收都只从经过约束的 ID 推导固定入口，绝不从配置恢复任意待移动路径。
pub fn managed_path(id: &str) -> Option<PathBuf> {
    Managed::parse(id)?.entry()
}

/// 同一份构建核验规则覆盖归档发布、再次启动和回收凭据检查。只用内存数据，不执行真实 JVM。
#[cfg(test)]
#[test]
fn java_builds_match_launcher_and_jvm_formats() {
    let legacy = Managed::parse("8.0.442+6").expect("Java 8 清单标识");
    assert!(legacy.matches("1.8.0_442"));
    assert!(legacy.matches("1.8.0_442-b06"));
    assert!(!legacy.matches("1.8.0_442-b07"));
    assert!(!legacy.matches("1.8.0_432-b06"));
    assert!(!legacy.matches("1.8.0_442-ea-b06"));
    assert!(Managed::parse("1.8.0_442-b06").is_none());
    assert!(Managed::parse("7.0.1+1").is_none());
    let modular = Managed::parse("16.0.2+7").expect("Java 16 清单标识");
    assert!(modular.matches("16.0.2+7"));
    assert!(!modular.matches("1.8.0_442-b06"));
}

pub(super) fn managed_entry(path: &Path) -> Option<Managed> {
    let id = path.parent()?.parent()?.file_name()?.to_str()?;
    let version = Managed::parse(id)?;
    (path_key(path) == path_key(&version.entry()?)).then_some(version)
}

/// 除符号链接外，Windows 联接、重解析点、离线占位符和设备也不能视为本地普通条目。
pub(super) fn plain(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        if meta.file_attributes()
            & (FILE_ATTRIBUTE_DEVICE | FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_REPARSE_POINT)
            != 0
        {
            return false;
        }
    }
    !meta.is_symlink()
}

pub(super) fn plain_dir(path: &Path) -> bool {
    path.is_absolute()
        && path
            .symlink_metadata()
            .is_ok_and(|m| plain(&m) && m.is_dir())
}

pub(super) fn executable(path: &Path) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    plain(&meta) && meta.is_file() && meta.len() > 0
}

/// 打开前排除设备，打开时禁止跟随最终链接，再对句柄复核一次，防止被换入联接或特殊文件。
pub(super) fn open_plain(path: &Path) -> Result<File> {
    let meta = path.symlink_metadata()?;
    ensure!(plain(&meta) && meta.is_file(), "Java 文件不是普通文件。");
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(
        plain(&meta) && meta.is_file(),
        "Java 文件在打开时发生变化。"
    );
    Ok(file)
}

/// 固定上限读取发布标记和 release，额外读取一个字节区分到达文件尾和超限截断。
pub(super) fn bounded_text(path: &Path, limit: u64) -> Result<String> {
    let mut text = String::new();
    open_plain(path)?
        .take(limit + 1)
        .read_to_string(&mut text)?;
    ensure!(
        (text.len() as u64) <= limit && !text.contains('\0'),
        "Java 文件格式异常。"
    );
    Ok(text)
}

/// 在执行已下载或已发布的 JVM 之前核实构建身份，重复声明、预发布版本及损坏标记均应拒绝。
pub(super) fn validate_home(home: &Path, version: &Managed) -> Result<String> {
    let bin = home.join("bin");
    ensure!(
        plain_dir(home) && plain_dir(&bin) && executable(&bin.join(JAVA)),
        "Java 入口无效。"
    );
    let marker = bounded_text(&home.join(MARKER), 64)?;
    ensure!(
        marker.len() == 64
            && marker
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "Java 发布标记无效。"
    );
    let release = bounded_text(&home.join("release"), 64 * 1024)?;
    for key in ["JAVA_VERSION=", "JAVA_RUNTIME_VERSION="] {
        let mut values = release.lines().filter_map(|line| line.strip_prefix(key));
        match values.next() {
            None if key == "JAVA_RUNTIME_VERSION=" => continue,
            Some(raw)
                if raw
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .is_some_and(|v| version.matches(v)) => {}
            _ => bail!("Java 发行版本与所选构建不符。"),
        }
        ensure!(values.next().is_none(), "Java 发行版本声明重复。");
    }
    Ok(marker)
}

/// 轻量检查不计算整个目录摘要，只能用于识别安装和自动选择；回收还会进行双快照核验。
pub fn is_installed(id: &str) -> bool {
    let Some(version) = Managed::parse(id) else {
        return false;
    };
    root().is_some_and(|base| plain_dir(base) && validate_home(&base.join(id), &version).is_ok())
}

/// 对用户粘贴的路径允许成对外层引号，拒绝相对路径。逐段处理，避免将空输入解析成工作目录。
pub(super) fn input_path(location: &Path) -> Option<PathBuf> {
    let raw = location.to_str()?.trim();
    let name = raw
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(raw);
    let input = Path::new(name);
    if !input.is_absolute() {
        return None;
    }
    let mut path = PathBuf::new();
    for component in input.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !path.pop() {
                    return None;
                }
            }
            _ => path.push(component),
        }
    }
    Some(path)
}

/// Windows 的 canonicalize 返回扩展路径前缀。普通盘符和 UNC 写回系统惯用形式，便于玩家查看。
pub(super) fn canonical(path: &Path) -> Option<PathBuf> {
    let actual = fs::canonicalize(path).ok()?;
    #[cfg(windows)]
    if let Some(value) = actual.to_str() {
        if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
            return Some(PathBuf::from(format!(r"\\{rest}")));
        }
        if let Some(rest) = value
            .strip_prefix(r"\\?\")
            .filter(|s| s.as_bytes().get(1) == Some(&b':'))
        {
            return Some(PathBuf::from(rest));
        }
    }
    Some(actual)
}

/// 系统源不进入受管目录，明确选择的路径也不得直接执行安装过程中的暂存程序。
pub(super) fn excluded(path: &Path, saved: bool) -> bool {
    let Some(base) = root() else {
        return false;
    };
    let key = path_key(path);
    let parent = path_key(base);
    if key == parent {
        return !saved;
    }
    key.strip_prefix(&parent)
        .and_then(|suffix| suffix.strip_prefix('/'))
        .is_some_and(|sub| !saved || sub.starts_with(".install-"))
}

/// 同时接受 Java 安装根、bin、java 与 Windows 的 javaw；最后一个一律改用同目录控制台入口。
pub(super) fn candidate(location: &Path, saved: bool) -> Option<PathBuf> {
    let mut path = input_path(location)?;
    if excluded(&path, saved) {
        return None;
    }
    if path.is_dir() {
        #[cfg(target_os = "macos")]
        if path.join("Contents/Home/bin/java").is_file() {
            path.push("Contents/Home");
        }
        if !path
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("bin"))
        {
            path.push("bin");
        }
        path.push(JAVA);
    }
    #[cfg(windows)]
    if path.file_name()?.eq_ignore_ascii_case("javaw.exe") {
        path.set_file_name(JAVA);
    }
    let name = path.file_name()?;
    if (cfg!(windows) && !name.eq_ignore_ascii_case(JAVA)) || (!cfg!(windows) && name != JAVA) {
        return None;
    }
    // 受管入口禁止先沿链接跟随到目录外，再绕过发布标记核对。
    if let Some(version) = managed_entry(&path) {
        return version.entry();
    }
    let actual = canonical(&path)?;
    (!excluded(&actual, saved) && executable(&actual)).then_some(actual)
}

/// 显式路径与自动选择都须经真实探测。明确输入的无效路径会返回可直接展示的原因。
pub fn probe(location: &Path, job: &Job) -> Result<Runtime> {
    job.check()?;
    let path =
        candidate(location, true).context("找不到 Java，请选择安装目录、bin 目录或 Java 程序。")?;
    probe_candidate(&path, job)
}

/// 排队期间路径若被换成别处的链接，按失败处理，不能让该候选获得原位置的优先级。
pub(super) fn probe_candidate(path: &Path, job: &Job) -> Result<Runtime> {
    job.check()?;
    let managed = managed_entry(path);
    let lock = managed.as_ref().map(|v| installation_lock(&v.id));
    let _guard = lock
        .as_ref()
        .map(|lock| lock.read().expect("Java 构建锁意外中止"));
    if let Some(version) = &managed {
        ensure!(
            is_installed(&version.id),
            "Java 目录、发行标记或实际版本不符。"
        );
    } else {
        ensure!(
            canonical(path).is_some_and(|actual| path_key(&actual) == path_key(path))
                && executable(path),
            "Java 入口已发生变化。"
        );
    }
    run_probe(path, managed.as_ref(), job)
}

/// 子进程输出同时汇入一个有上限的管道，边运行边读取，避免长属性列表填满 Windows 的管道缓冲。
fn properties(path: &Path, job: &Job) -> Result<String> {
    const LIMIT: u64 = 1024 * 1024;
    let (reader, writer) = io::pipe()?;
    let (tx, rx) = mpsc::sync_channel(1);
    job.check()?;
    let mut child = java_command(path)
        .args(["-XshowSettings:properties", "-version"])
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .spawn()
        .context("无法启动所选 Java。")?;
    let start = Instant::now();
    thread::spawn(move || {
        let mut data = Vec::new();
        let result = reader.take(LIMIT + 1).read_to_end(&mut data).map(|_| data);
        // 取消或超时时接收者已离开，工作线程只需释放管道和缓冲区。
        let _ = tx.send(result);
    });
    let timeout = Duration::from_secs(5);
    loop {
        // 不等整个五秒再响应取消，且退出路径始终回收探测进程。
        if job.cancelled() || start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            job.check()?;
            bail!("探测 Java 超时。");
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                ensure!(status.success(), "所选 Java 无法正常运行。");
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(40)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error).context("无法读取 Java 进程状态。");
            }
        }
    }
    let data = rx
        .recv_timeout(timeout.saturating_sub(start.elapsed()))
        .context("读取 Java 属性超时。")??;
    ensure!((data.len() as u64) <= LIMIT, "Java 属性输出过长。");
    job.check()?;
    Ok(String::from_utf8_lossy(&data).into_owned())
}

/// 试运行暂存目录和正常探测共用解析。只取指定的属性，不把系统路径、账号或环境变量写入日志。
pub(super) fn run_probe(path: &Path, managed: Option<&Managed>, job: &Job) -> Result<Runtime> {
    let text = properties(path, job)?;
    let property = |key: &str| {
        text.lines()
            .filter_map(|line| line.split_once('='))
            .find(|(name, _)| name.trim() == key)
            .map(|(_, value)| value.trim())
            .unwrap_or_default()
    };
    let spec = property("java.specification.version");
    let major = spec
        .strip_prefix("1.")
        .unwrap_or(spec)
        .parse::<u32>()
        .context("无法识别 Java 主版本。")?;
    let version = property("java.version");
    let runtime = property("java.runtime.version");
    let arch = architecture(property("os.arch"));
    ensure!(major > 0 && !arch.is_empty(), "Java 缺少版本或架构信息。");
    if let Some(expected) = managed {
        ensure!(
            major == expected.parts[0]
                && !version.is_empty()
                && expected.matches(version)
                && (runtime.is_empty() || expected.matches(runtime)),
            "Java 实报的补丁或构建与安装记录不符。"
        );
    }
    Ok(Runtime {
        path: path.to_path_buf(),
        major,
        version: if version.is_empty() { spec } else { version }.to_owned(),
        vendor: property("java.vendor").to_owned(),
        arch,
        portable: false,
    })
}
