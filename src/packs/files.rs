//! 整合包的路径、普通文件、摘要及复制规则。文件名在任何系统上一律按相同规则校验。

use crate::{job::Job, mmc::Digest};
use anyhow::{Context, Result, ensure};
use regex::Regex;
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};
use tempfile::NamedTempFile;
use unicode_normalization::UnicodeNormalization;

pub(super) const MIB: u64 = 1024 * 1024;
pub(super) const MAX_FILE: u64 = 2048 * MIB;
pub(super) const MAX_TOTAL: u64 = 24 * 1024 * MIB;
pub(super) const BLOCK: usize = 128 * 1024;

/// 文件比较键只用于冲突检测。实际写入保留原始拼写，避免悄悄修改游戏资源的路径。
pub(super) fn key(value: &str) -> String {
    // 先规范化组合字符，再统一大小写；大写映射会展开 ß 等多字母形式。
    value
        .nfc()
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .nfc()
        .collect()
}

// 实例名称与模组路径共用禁止字符，确保新目录也能通过后续的模组安装检查。
static INVALID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"[\p{Cc}\p{Cf}<>:"\\|?*\x{fffd}]"#).expect("内置路径模式应当有效")
});
/// 只处理实例目录的一个分量，保留显示名称中的中文、内部空格和版本号。
pub(crate) fn instance_stem(title: &str) -> String {
    // 两种路径分隔符和 Java 类路径分隔符都不能进入最终目录名。
    let clean = INVALID
        .replace_all(title.trim(), "_")
        .replace(['/', ';'], "_");
    // 给重名编号留出空间，按字符边界截短特别长的整合包标题。
    let stem = clean[..clean.floor_char_boundary(224)].trim_end_matches([' ', '.']);
    if stem.is_empty() {
        return "_".into();
    }
    // 清洗、截短后再比较保留名。只转义物理目录名，MMC 标题仍保留玩家输入的原文。
    if relative(stem) && !crate::library::folders::reserved(stem) {
        stem.to_owned()
    } else {
        format!("_{stem}_")
    }
}

/// 先校验原始名称，绝不先合并斜线或解析父目录。点文件本身仍可用作模组配置。
pub(crate) fn relative(path: &str) -> bool {
    static DEVICE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\A(?:con|prn|aux|nul|conin\$|conout\$|clock\$|(?:com|lpt)[0-9¹²³]) *(?:\.|\z)",
        )
        .expect("内置设备名模式应当有效")
    });
    static SHORT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A[^. ]{1,6}~[0-9]{1,6}(?:\.[^. ]{1,3})?\z").expect("内置短文件名模式应当有效")
    });
    !path.is_empty()
        && path.encode_utf16().count() <= 1024
        && path.matches('/').count() < 48
        && !INVALID.is_match(path)
        && path.split('/').all(|part| {
            !part.is_empty()
                && part.encode_utf16().count() <= 255
                && !part.ends_with(['.', ' '])
                && !DEVICE.is_match(part)
                && !part.to_ascii_lowercase().ends_with(".lnk")
                && !SHORT.is_match(part)
        })
}

pub(super) fn game_path(path: &str) -> bool {
    // 启动器专用路径、账号、原生库和实例清单不能由外部压缩包写入。
    relative(path)
        && !matches!(
            key(path.split('/').next().unwrap_or_default()).as_str(),
            ".kolauncher"
                | ".minecraft"
                | "instance.cfg"
                | "loader.json"
                | "mmc-pack.json"
                | "launcher.json"
                | "version.json"
                | "launcher_profiles.json"
                | "launcher_accounts.json"
                | "curseforge.json"
                | "modrinth.json"
                | "modrinth-media.json"
                | "modpack.json"
        )
}

/// 摘要只允许明确支持的位数；缓存文件名固定为小写十六进制。
pub(super) fn hash(value: &str, length: usize) -> Result<String> {
    ensure!(
        matches!(length, 40 | 64 | 128)
            && value.len() == length
            && value.bytes().all(|c| c.is_ascii_hexdigit()),
        "文件摘要格式无效。"
    );
    Ok(value.to_ascii_lowercase())
}

pub(super) fn bits(value: &str) -> Result<u16> {
    ensure!(hash(value, value.len())? == value, "文件摘要没有规范化。");
    Ok((value.len() * 4) as u16)
}

/// 不跟随符号链接。Windows 联接、离线占位、需从云端召回的条目也不作为普通文件读取。
pub(super) fn ordinary(meta: &Metadata, directory: bool) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        if meta.file_attributes()
            & (FILE_ATTRIBUTE_REPARSE_POINT
                | FILE_ATTRIBUTE_DEVICE
                | FILE_ATTRIBUTE_OFFLINE
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
            != 0
        {
            return false;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !directory && meta.nlink() != 1 {
            return false;
        }
    }
    !meta.is_symlink()
        && if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        }
}

/// 仅文件不存在时返回 false。访问权限不足或链接等异常不能伪装成可新建的路径。
pub(super) fn exists(path: &Path, directory: bool) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                ordinary(&meta, directory),
                "目标路径包含链接、特殊文件或类型冲突。"
            );
            Ok(true)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).context("无法检查整合包路径。"),
    }
}

pub(super) fn check_dir(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute() && exists(path, true)?,
        "目录不存在或不是本机普通目录。"
    );
    Ok(())
}

pub(super) fn directory(parent: &Path, name: &str) -> Result<PathBuf> {
    // 每次只创建一层。并发工作线程同时创建缓存目录时允许另一线程先完成，随后重新检查类型。
    check_dir(parent)?;
    ensure!(relative(name) && !name.contains('/'), "子目录名称无效。");
    let next = parent.join(name);
    if !exists(&next, true)? {
        match fs::create_dir(&next) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error).context("无法创建整合包目录。"),
        }
    }
    check_dir(&next)?;
    Ok(next)
}

pub(super) fn target(root: &Path, relative: &str, create_parents: bool) -> Result<PathBuf> {
    // 此处限定 root 为当前安装的 .minecraft。先逐级验证目录，再把最终普通文件名拼在末尾。
    ensure!(
        game_path(relative),
        "游戏文件路径无效或属于启动器保留位置。"
    );
    check_dir(root)?;
    let mut current = root.to_owned();
    if let Some((base, name)) = relative.rsplit_once('/') {
        for part in base.split('/') {
            if create_parents {
                current = directory(&current, part)?;
            } else {
                current.push(part);
                ensure!(exists(&current, true)?, "所需游戏子目录不存在。");
            }
        }
        current.push(name);
    } else {
        current.push(relative);
    }
    Ok(current)
}

/// 对用户选择的本机源，先检查全部祖先。禁止远程共享、路径回退或由目录连接间接进入另一处。
pub(super) fn local_root(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute() && path.parent().is_some() && path.components().count() <= 130,
        "请选择本机单个实例的绝对目录。"
    );
    let name = path.to_str().context("本机实例路径不是有效的 Unicode。")?;
    ensure!(
        !name.starts_with("//")
            && !name.contains('\0')
            && !name
                .split(['/', '\\'])
                .any(|part| matches!(part, "." | "..")),
        "实例路径含有网络前缀或目录回退。"
    );
    #[cfg(windows)]
    {
        use std::path::Prefix;
        use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            anyhow::bail!("实例目录缺少本机盘符。")
        };
        let Prefix::Disk(letter) = prefix.kind() else {
            anyhow::bail!("请选择普通本机磁盘路径，不能使用共享或设备路径。")
        };
        let root = [u16::from(letter), 58, 92, 0];
        // SAFETY: root 是本作用域内以 NUL 结束的 UTF-16 盘符根路径，不将指针交给异步调用。
        let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
        ensure!(
            matches!(kind, 2 | 3 | 6),
            "请选择本机可读磁盘上的实例目录。"
        );
    }
    for part in path.components() {
        if let Component::Normal(value) = part {
            let name = value.to_str().context("本机实例目录名无效。")?;
            ensure!(
                !name.contains(':')
                    && !name.ends_with(['.', ' '])
                    && name.encode_utf16().count() <= 255,
                "本机目录含有非法路径段。"
            );
        }
    }
    for directory in path.ancestors() {
        check_dir(directory)?;
    }
    Ok(())
}

#[cfg(windows)]
fn handle_info(
    file: &File,
) -> Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    // 文件打开后以同一个句柄重新核对硬链接数。保持共享只读模式，避免读到拼接后的文件。
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file 的借用覆盖调用，info 指向完整且可写的结构，Win32 不保留这些指针。
    ensure!(
        unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } != 0
            && info.nNumberOfLinks == 1,
        "源文件是硬链接或无法读取文件身份。"
    );
    Ok(info)
}

#[cfg(windows)]
fn verify_handle(file: &File, path: &Path) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    handle_info(file)?;
    // 系统返回的实际名称必须和选择的路径相同。拒绝通过父目录联接或短文件名间接读取。
    let requested = path
        .to_str()
        .context("文件名不是合法的 Unicode。")?
        .replace('/', "\\");
    let expected = requested.strip_prefix(r"\\?\").unwrap_or(&requested);
    let mut buffer = vec![0u16; expected.encode_utf16().count() + 5];
    // SAFETY: 缓冲区为本次调用独占，长度按 UTF-16 单元提供，并检查包括不足时返回的所需长度。
    let count = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            0,
        )
    } as usize;
    ensure!(
        count > 0 && count < buffer.len(),
        "无法核实文件的实际位置。"
    );
    let actual = String::from_utf16(&buffer[..count])?;
    ensure!(
        actual
            .strip_prefix(r"\\?\")
            .is_some_and(|p| p.to_lowercase() == expected.to_lowercase()),
        "文件实际位置与选择的目录不符。"
    );
    Ok(())
}

/// 同盘改名会保留文件编号和内容修改时间。回退时只接管本轮发布的原文件，
/// 不能误把其他进程在相同位置新建、替换、编辑的文件一起移回临时目录。
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Identity {
    size: u64,
    modified: std::time::SystemTime,
    #[cfg(any(windows, unix))]
    key: (u64, u64),
}

pub(super) fn identity(path: &Path) -> Result<Identity> {
    let file = open(path)?;
    let metadata = file.metadata()?;
    #[cfg(windows)]
    let key = {
        let info = handle_info(&file)?;
        let number = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        (u64::from(info.dwVolumeSerialNumber), number)
    };
    #[cfg(unix)]
    let key = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    };
    Ok(Identity {
        size: metadata.len(),
        modified: metadata.modified()?,
        #[cfg(any(windows, unix))]
        key,
    })
}

/// 所有用于哈希、解压和复制的本地字节都从同一个已验证句柄读取。
pub(super) fn open(path: &Path) -> Result<File> {
    open_checked(path, false)
}

/// 只允许续传模块写已绑定摘要的下载暂存文件。打开后先核实身份和链接数，禁止打开即截断。
pub(super) fn open_checked(path: &Path, writable: bool) -> Result<File> {
    ensure!(path.is_absolute(), "需要本机绝对文件路径。");
    let meta = fs::symlink_metadata(path).context("无法读取本地文件信息。")?;
    ensure!(ordinary(&meta, false), "本地源不是普通文件或含链接。");
    let mut options = OpenOptions::new();
    options.read(true).write(writable);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_READ,
        };
        // 普通读取限制共享模式，续传需要在同一文件上另开分段游标并最终同盘改名。
        if !writable {
            options.share_mode(FILE_SHARE_READ);
        }
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // 不跟随末尾链接，也不因在检查后被换成命名管道而阻塞。
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).context("无法打开待验证的本地文件。")?;
    let current = file.metadata()?;
    ensure!(
        ordinary(&current, false) && meta.len() == current.len(),
        "源文件打开时发生变化。"
    );
    #[cfg(windows)]
    verify_handle(&file, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            current.dev() == meta.dev()
                && current.ino() == meta.ino()
                && fs::canonicalize(path)? == path,
            "文件位置或身份已发生变化。"
        );
    }
    Ok(file)
}

/// 持有续传文件独占锁时只读元数据。保留校验过的目标身份直至发布。
pub(super) fn verify_partial(file: &File, path: &Path) -> Result<()> {
    let current = file.metadata()?;
    let named = fs::symlink_metadata(path)?;
    ensure!(
        ordinary(&current, false) && ordinary(&named, false) && current.len() == named.len(),
        "下载断点已被替换。"
    );
    #[cfg(windows)]
    verify_handle(file, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            current.dev() == named.dev()
                && current.ino() == named.ino()
                && path.canonicalize()? == path,
            "下载断点身份已变化。"
        );
    }
    Ok(())
}

/// 读取受长度约束的流。读取至真实 EOF，长度声明大于或小于实际字节数都会中止。
pub(super) fn stream(
    input: &mut impl Read,
    size: u64,
    job: &Job,
    mut consume: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let mut remaining = size;
    let mut buffer = vec![0; BLOCK];
    loop {
        job.check()?;
        let count = input.read(&mut buffer)?;
        if count == 0 {
            ensure!(remaining == 0, "源内容已被截断。");
            return Ok(());
        }
        ensure!(count as u64 <= remaining, "实际内容超出声明大小。");
        consume(&buffer[..count])?;
        remaining -= count as u64;
    }
}

/// 本地文件在读取前后都检查属性。调用方可在同一遍扫描中完成摘要、复制或敏感字段检测。
pub(super) fn read(
    path: &Path,
    size: u64,
    job: &Job,
    consume: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    ensure!(size <= MAX_FILE, "单个文件超过 2 GiB。");
    let mut file = open(path)?;
    let before = file.metadata()?;
    ensure!(before.len() == size, "本地文件大小与清单不符。");
    stream(&mut file, size, job, consume)?;
    let after = file.metadata()?;
    ensure!(
        ordinary(&after, false) && after.len() == size && before.modified()? == after.modified()?,
        "本地文件在读取时发生变化。"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let named = fs::symlink_metadata(path)?;
        ensure!(
            after.dev() == named.dev()
                && after.ino() == named.ino()
                && before.ctime() == after.ctime()
                && before.ctime_nsec() == after.ctime_nsec(),
            "本地文件在读取时被替换。"
        );
    }
    Ok(())
}

pub(super) fn digest(path: &Path, size: u64, bits: u16, job: &Job) -> Result<String> {
    let mut digest = Digest::new(bits)?;
    read(path, size, job, |chunk| {
        digest.update(chunk);
        Ok(())
    })?;
    Ok(digest.finish())
}

/// 以摘要作为缓存文件名，大小和算法始终由原清单决定，不接收 URL 的文件名。
pub(super) fn cached(root: &Path, expected: &str) -> Result<PathBuf> {
    bits(expected)?;
    let dir = directory(root, "pack-cache")?;
    let path = dir.join(expected);
    exists(&path, false)?;
    Ok(path)
}

pub(super) fn matches(path: &Path, size: u64, expected: &str, job: &Job) -> Result<bool> {
    if !exists(path, false)? || fs::symlink_metadata(path)?.len() != size {
        return Ok(false);
    }
    Ok(digest(path, size, bits(expected)?, job)? == expected)
}

/// 文件复制只发布已验证的临时文件。FTB 的强摘要与 CurseForge 的 SHA-1 可以同时校验。
pub(super) fn copy_checked(
    source: &Path,
    destination: &Path,
    size: u64,
    expected: &str,
    extra: Option<&str>,
    replace: bool,
    job: &Job,
) -> Result<()> {
    let parent = destination.parent().context("无效的目标目录。")?;
    check_dir(parent)?;
    ensure!(
        !exists(destination, false)? || replace,
        "已存在同名游戏文件，未覆盖。"
    );
    let mut temp = NamedTempFile::new_in(parent).context("无法在目标目录创建临时文件。")?;
    let mut digest = Digest::new(bits(expected)?)?;
    let mut second = extra
        .filter(|value| *value != expected)
        .map(|value| Ok::<_, anyhow::Error>((Digest::new(bits(value)?)?, value)))
        .transpose()?;
    read(source, size, job, |block| {
        temp.write_all(block)?;
        digest.update(block);
        if let Some((other, _)) = &mut second {
            other.update(block);
        }
        Ok(())
    })?;
    ensure!(
        digest.finish() == expected,
        "文件内容与安装清单的摘要不符。"
    );
    if let Some((other, wanted)) = second {
        ensure!(
            other.finish() == wanted,
            "文件内容与来源提供的第二份摘要不符。"
        );
    }
    publish(temp, destination, replace, job)
}

pub(super) fn publish(
    mut temp: NamedTempFile,
    destination: &Path,
    replace: bool,
    job: &Job,
) -> Result<()> {
    // 同盘改名。只有受控下载缓存和本次暂存区的覆盖层可以替换同名文件。
    temp.flush()?;
    job.check()?;
    check_dir(destination.parent().context("无效的目标目录。")?)?;
    ensure!(
        !exists(destination, false)? || replace,
        "目标已被其他文件占用。"
    );
    if replace {
        temp.persist(destination)
            .map_err(|e| e.error)
            .context("无法提交已校验的文件。")?;
    } else {
        temp.persist_noclobber(destination)
            .map_err(|e| e.error)
            .context("无法独占写入游戏文件。")?;
    }
    Ok(())
}
