//! 便携 Java 探测只在设置页使用，不执行扫描到的程序。Windows、Linux 仅遍历本地固定磁盘。
//! 系统目录、其他账号的目录、远程挂载、链接、离线占位符与正在安装的临时目录均剪枝。

use super::Runtime;
use crate::job::Job;

#[cfg(any(windows, target_os = "linux"))]
use super::{
    path_key,
    runtime::{self, JAVA},
};
#[cfg(any(windows, target_os = "linux"))]
use rayon::prelude::*;
#[cfg(any(windows, target_os = "linux"))]
use regex::Regex;
#[cfg(any(windows, target_os = "linux"))]
use std::{
    collections::HashSet,
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    sync::LazyLock,
    thread,
};

/// 同时供自动选择、便携扫描和回收前检查使用，不执行会访问网络映射目标的文件枚举。
#[cfg(windows)]
pub(super) fn fixed_drives() -> Vec<PathBuf> {
    use windows_sys::Win32::{
        Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives},
        System::WindowsProgramming::DRIVE_FIXED,
    };
    // SAFETY: GetLogicalDrives 只返回本机驱动器位图，无输入或输出指针。
    let mask = unsafe { GetLogicalDrives() };
    let mut roots = Vec::new();
    for (index, letter) in ('A'..='Z').enumerate() {
        if mask & (1_u32 << index) == 0 {
            continue;
        }
        let root = format!("{letter}:\\");
        let native: Vec<_> = root.encode_utf16().chain([0]).collect();
        // SAFETY: 使用以 NUL 结尾的 UTF-16 根路径，在调用结束前不释放其缓存。
        if unsafe { GetDriveTypeW(native.as_ptr()) } == DRIVE_FIXED {
            roots.push(PathBuf::from(root));
        }
    }
    roots
}

/// 仅在 release 不包含 OS_ARCH 时查看最多 4 KiB 文件头，读取失败也不能把架构猜成本机值。
#[cfg(any(windows, target_os = "linux"))]
fn binary_arch(path: &Path) -> Option<&'static str> {
    let mut data = Vec::new();
    runtime::open_plain(path)
        .ok()?
        .take(4096)
        .read_to_end(&mut data)
        .ok()?;
    #[cfg(windows)]
    {
        // PE 的偏移字段是小端绝对偏移，先检查边界与签名再读取机器类型。
        if !data.starts_with(b"MZ") {
            return None;
        }
        let offset = u32::from_le_bytes(data.get(60..64)?.try_into().ok()?) as usize;
        let pe = data.get(offset..)?;
        if !pe.starts_with(b"PE\0\0") {
            return None;
        }
        match u16::from_le_bytes(pe.get(4..6)?.try_into().ok()?) {
            0x8664 => Some("x86_64"),
            0x014c => Some("x86"),
            0xaa64 => Some("arm64"),
            _ => None,
        }
    }
    #[cfg(target_os = "linux")]
    {
        // 支持的 ELF 架构均使用小端序；对其他格式不误识别。
        if !data.starts_with(b"\x7fELF") || data.get(5) != Some(&1) {
            return None;
        }
        match u16::from_le_bytes(data.get(18..20)?.try_into().ok()?) {
            62 => Some("x86_64"),
            3 => Some("x86"),
            183 => Some("arm64"),
            _ => None,
        }
    }
}

/// 只读取与 bin 同层的标准 release 信息，不解析变量、插值或脚本。
#[cfg(any(windows, target_os = "linux"))]
fn describe(bin: &Path) -> Option<Runtime> {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A(?:1\.)?([0-9]+)(?:[._+-][A-Za-z0-9._+-]+)?\z").expect("固定 Java 版本正则")
    });
    let java = bin.join(JAVA);
    if !runtime::executable(&java) {
        return None;
    }
    let data = runtime::bounded_text(&bin.parent()?.join("release"), 64 * 1024).ok()?;
    let field = |key: &str| {
        data.lines()
            .find_map(|line| line.strip_prefix(key))
            .and_then(|value| value.strip_prefix('"')?.strip_suffix('"'))
            .filter(|value| {
                !value.is_empty()
                    && value.chars().count() <= 128
                    && !value.contains('"')
                    && !value.contains(char::is_control)
            })
    };
    let version = field("JAVA_VERSION=")?;
    let major = VERSION.captures(version)?[1].parse::<u32>().ok()?;
    if major == 0 {
        return None;
    }
    let path = runtime::canonical(&java)?;
    // 受管构建只能通过完整探测入列。损坏、缺少发布标记或与目录版本不符的安装不能借便携扫描重新出现。
    if runtime::excluded(&path, true) || runtime::managed_entry(&path).is_some() {
        return None;
    }
    let arch = field("OS_ARCH=")
        .map(runtime::architecture)
        .or_else(|| binary_arch(&path).map(str::to_owned))
        .unwrap_or_default();
    Some(Runtime {
        path,
        major,
        version: version.to_owned(),
        vendor: field("IMPLEMENTOR=").unwrap_or_default().to_owned(),
        arch,
        portable: true,
    })
}

/// 分区需先找到上级块设备，非标准挂载点上的移动介质也不应进入扫描。
#[cfg(target_os = "linux")]
fn removable(device: &str) -> bool {
    let Ok(mut path) = fs::canonicalize(Path::new("/sys/dev/block").join(device)) else {
        return false;
    };
    if path.join("partition").exists() {
        path.pop();
    }
    fs::read_to_string(path.join("removable")).is_ok_and(|value| value.trim() == "1")
}

#[cfg(target_os = "linux")]
fn mounts(skip: &mut HashSet<String>) -> bool {
    let Ok(table) = fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    // 直接读取挂载表，避免为了判断远端文件系统而先访问远端。伪文件系统、重复绑定挂载同样排除。
    let mut local_root = false;
    for line in table.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let Some(separator) = fields.iter().position(|field| *field == "-") else {
            continue;
        };
        if separator < 6 || separator + 1 >= fields.len() {
            continue;
        }
        let kind = fields[separator + 1];
        let path = fields[4]
            .replace(r"\040", " ")
            .replace(r"\011", "\t")
            .replace(r"\012", "\n")
            .replace(r"\134", "\\");
        let local = matches!(
            kind,
            "ext2"
                | "ext3"
                | "ext4"
                | "xfs"
                | "btrfs"
                | "zfs"
                | "f2fs"
                | "overlay"
                | "bcachefs"
                | "ntfs3"
        );
        if path == "/" {
            local_root = local && !removable(fields[2]);
        } else if !local || (fields[3] != "/" && kind != "btrfs") || removable(fields[2]) {
            skip.insert(path);
        }
    }
    local_root
}

#[cfg(any(windows, target_os = "linux"))]
struct Scan<'a, F> {
    job: &'a Job,
    emit: &'a F,
    skip: HashSet<String>,
    home: Option<String>,
    temporary: Option<String>,
}

#[cfg(any(windows, target_os = "linux"))]
impl<F: Fn(Runtime) + Sync> Scan<'_, F> {
    /// 每层处理完就关闭枚举句柄。对已知不进入的挂载点不再查询元数据。
    fn children(&self, current: &Path) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        #[cfg(windows)]
        let users = path_key(current).get(2..) == Some("/users");
        #[cfg(target_os = "linux")]
        let users = current == Path::new("/home");
        let Ok(items) = fs::read_dir(current) else {
            return paths;
        };
        for item in items.flatten() {
            if self.job.cancelled() {
                break;
            }
            let Ok(kind) = item.file_type() else { continue };
            if !kind.is_dir() || kind.is_symlink() {
                continue;
            }
            let path = item.path();
            let key = path_key(&path);
            if self.skip.contains(&key)
                || (users && self.home.as_ref() != Some(&key))
                || key.ends_with("/.git")
                || key.ends_with("/node_modules")
                || self
                    .temporary
                    .as_ref()
                    .is_some_and(|prefix| key.starts_with(prefix))
            {
                continue;
            }
            #[cfg(windows)]
            if !item
                .metadata()
                .is_ok_and(|m| runtime::plain(&m) && m.is_dir())
            {
                continue;
            }
            if key.ends_with("/bin")
                && let Some(java) = describe(&path)
                && !self.job.cancelled()
            {
                (self.emit)(java);
            }
            paths.push(path);
        }
        paths
    }

    /// 每个工作线程使用自己的待访问栈，避免深层目录消耗递归调用栈。
    fn branch(&self, root: PathBuf) {
        let mut pending = vec![root];
        while let Some(current) = pending.pop() {
            if self.job.cancelled() {
                break;
            }
            pending.extend(self.children(&current));
        }
    }
}

/// 磁盘扫描仅用于发现候选。降低专用工作线程优先级，让主窗口、启动和下载先使用处理器。
#[cfg(any(windows, target_os = "linux"))]
fn lower_priority() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        // SAFETY: 伪句柄始终表示执行本行代码的扫描线程，不用关闭，不影响同进程的其他线程。
        if unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) } == 0 {
            eprintln!(
                "无法降低 Java 扫描线程优先级，{}",
                std::io::Error::last_os_error()
            );
        }
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: Linux 的 nice 增量只作用于调用线程，不提升权限或调整其他进程的优先级。
        unsafe {
            libc::nice(5);
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub(super) fn scan(job: &Job, emit: &(impl Fn(Runtime) + Sync)) {
    if job.cancelled() {
        return;
    }
    let home = env::home_dir().as_deref().map(path_key);
    let mut skip = HashSet::new();
    #[cfg(windows)]
    let roots = {
        let roots = fixed_drives();
        for root in &roots {
            skip.insert(path_key(&root.join("$Recycle.Bin")));
            skip.insert(path_key(&root.join("System Volume Information")));
        }
        if let Some(system) = env::var_os("SystemRoot") {
            skip.insert(path_key(Path::new(&system)));
        }
        roots
    };
    #[cfg(target_os = "linux")]
    let roots = {
        skip.extend(
            [
                "/dev",
                "/proc",
                "/sys",
                "/run",
                "/media",
                "/tmp",
                "/var/tmp",
                "/var/cache",
                "/var/log",
            ]
            .map(str::to_owned),
        );
        if home.as_deref() != Some("/root") {
            skip.insert("/root".to_owned());
        }
        if !mounts(&mut skip) {
            return;
        }
        vec![PathBuf::from("/")]
    };
    let scan = Scan {
        job,
        emit,
        skip,
        home,
        temporary: runtime::root().map(|path| path_key(&path.join(".install-"))),
    };
    // 仅对浅层目录分发任务，深层遍历不创建海量任务或长期占用全局线程池。
    let limit = thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
        .saturating_sub(2)
        .clamp(1, 8);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(limit)
        .thread_name(|n| format!("java-disk-{n}"))
        .start_handler(|_| lower_priority())
        .build();
    match pool {
        Ok(pool) => pool.install(|| {
            roots
                .into_par_iter()
                .flat_map(|root| scan.children(&root))
                .flat_map(|folder| scan.children(&folder))
                .for_each(|branch| scan.branch(branch));
        }),
        Err(reason) => eprintln!("无法创建便携 Java 搜索线程池（{reason}）"),
    }
}

/// 其他平台只使用系统安装位置与用户明确选择的路径。
#[cfg(not(any(windows, target_os = "linux")))]
pub(super) fn scan(_: &Job, _: &(impl Fn(Runtime) + Sync)) {}
