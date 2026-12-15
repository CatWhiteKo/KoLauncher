//! 受管 Java 的来源凭据。只有本轮从官方归档解出的内容可签发，扫描和手动选择不会补签。
//! 外部配置只登记整棵树的单个摘要，不提供任何可编辑的待删除路径清单。

use super::{
    path_key,
    runtime::{self, Managed, OWNER},
};
use crate::job::Job;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

// 归档最多 20,000 项与 1 GiB 真实内容，另为目录根、SHA-256 标记和随机安装标记留出额度。
const MAX_ENTRIES: usize = 20_000 + 3;
const MAX_CONTENT: u64 = 1024 * 1024 * 1024 + 64 + 32;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Node {
    volume: u64,
    index: u64,
    created: u64,
    modified: u64,
    attributes: u32,
    size: u64,
    directory: bool,
}

#[cfg(windows)]
fn identify(file: &File) -> Result<Node> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_READONLY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: 句柄由 file 所有，整个调用期间有效；输出参数指向独占且类型匹配的结构体。
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error()).context("无法读取 Java 文件身份。");
    }
    let attrs = info.dwFileAttributes;
    let join = |hi: u32, lo: u32| ((hi as u64) << 32) | lo as u64;
    let directory = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
    let index = join(info.nFileIndexHigh, info.nFileIndexLow);
    // 拒绝重解析点、离线占位符和多重硬链接，避免一份文件拥有多个外部可修改入口。
    ensure!(
        attrs & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE | FILE_ATTRIBUTE_OFFLINE)
            == 0
            && index != 0
            && (directory || info.nNumberOfLinks == 1),
        "Java 安装中存在重定向或文件身份异常。"
    );
    Ok(Node {
        directory,
        volume: info.dwVolumeSerialNumber as u64,
        index,
        created: join(
            info.ftCreationTime.dwHighDateTime,
            info.ftCreationTime.dwLowDateTime,
        ),
        modified: join(
            info.ftLastWriteTime.dwHighDateTime,
            info.ftLastWriteTime.dwLowDateTime,
        ),
        attributes: attrs
            & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_READONLY),
        size: if directory {
            0
        } else {
            join(info.nFileSizeHigh, info.nFileSizeLow)
        },
    })
}

#[cfg(unix)]
fn identify(file: &File) -> Result<Node> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    ensure!(
        meta.ino() != 0 && (meta.is_dir() || (meta.is_file() && meta.nlink() == 1)),
        "Java 安装中存在特殊文件或硬链接。"
    );
    // 同盘发布保留设备、inode 和常规文件时间；macOS 另有可核验的创建时间。
    #[cfg(target_os = "macos")]
    let created = meta
        .created()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos() as u64;
    #[cfg(not(target_os = "macos"))]
    let created = 0;
    Ok(Node {
        volume: meta.dev(),
        index: meta.ino(),
        created,
        modified: (meta.mtime() as u64)
            .wrapping_mul(1_000_000_000)
            .wrapping_add(meta.mtime_nsec() as u64),
        attributes: meta.mode() & 0o7777,
        size: if meta.is_dir() { 0 } else { meta.len() },
        directory: meta.is_dir(),
    })
}

/// 获取文件系统身份时始终打开当前条目自身。Windows 枚举期间不共享删除权限；Unix 禁止沿最终链接打开。
fn inspect(path: &Path) -> Result<(File, Node)> {
    let meta = path.symlink_metadata()?;
    ensure!(
        runtime::plain(&meta) && (meta.is_dir() || meta.is_file()),
        "Java 安装包含非常规文件。"
    );
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        options
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let directory = if meta.is_dir() { libc::O_DIRECTORY } else { 0 };
        options
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | directory);
    }
    let handle = options.open(path)?;
    let node = identify(&handle)?;
    ensure!(
        node.directory == meta.is_dir(),
        "Java 安装条目在检查期间发生变化。"
    );
    Ok((handle, node))
}

type Tree = BTreeMap<String, Node>;

/// 不跟随链接且不跨卷。隐藏文件、空目录和发布标记都在清单中，权限不足和缺少条目必须区分。
fn snapshot(home: &Path, volume: u64, job: &Job) -> Result<Tree> {
    let mut tree = Tree::new();
    let mut pending = vec![String::new()];
    let mut bytes = 0_u64;
    while let Some(relative) = pending.pop() {
        job.check()?;
        let path = if relative.is_empty() {
            home.to_owned()
        } else {
            home.join(&relative)
        };
        let (handle, node) = inspect(&path)?;
        ensure!(
            node.volume == volume && (node.directory || !relative.is_empty()),
            "Java 安装跨卷或根目录无效。"
        );
        ensure!(node.size <= MAX_CONTENT - bytes, "Java 安装文件总量过大。");
        bytes += node.size;
        if node.directory {
            // Linux 直接从已核验的文件描述符枚举，Windows 期间持有禁止改名的目录句柄。
            #[cfg(target_os = "linux")]
            let entries = {
                use std::os::fd::AsRawFd;
                fs::read_dir(format!("/proc/self/fd/{}", handle.as_raw_fd()))?
            };
            #[cfg(not(target_os = "linux"))]
            let entries = fs::read_dir(&path)?;
            for entry in entries {
                job.check()?;
                let name = entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("Java 文件名编码无效。"))?;
                ensure!(
                    !name.is_empty()
                        && !name.ends_with(['.', ' '])
                        && !name.contains(['/', '\\', ':', '\u{fffd}']),
                    "Java 文件名无效。"
                );
                let child = if relative.is_empty() {
                    name
                } else {
                    format!("{relative}/{name}")
                };
                ensure!(
                    child.encode_utf16().count() <= 1024
                        && child.matches('/').count() < 48
                        && tree.len() + pending.len() + 1 < MAX_ENTRIES,
                    "Java 安装目录过深或条目过多。"
                );
                pending.push(child);
            }
            ensure!(
                identify(&handle)? == node,
                "Java 目录枚举期间内容发生变化。"
            );
        }
        ensure!(
            tree.insert(relative, node).is_none(),
            "Java 安装目录含重复条目。"
        );
    }
    Ok(tree)
}

/// 长度前缀保证文件名、身份和内容边界唯一，摘要不依赖操作系统遍历顺序。
fn field(sha: &mut Sha256, value: impl AsRef<[u8]>) {
    let bytes = value.as_ref();
    sha.update(bytes.len().to_string());
    sha.update(b":");
    sha.update(bytes);
}

/// 在读取前和读取完毕后核对文件句柄身份，拒绝核验期间换入、改写或另行建立链接的文件。
fn hash_file(
    path: &Path,
    expected: &Node,
    sha: &mut Sha256,
    buffer: &mut [u8],
    job: &Job,
) -> Result<()> {
    let mut file = runtime::open_plain(path)?;
    ensure!(&identify(&file)? == expected, "Java 文件身份已变化。");
    let mut remaining = expected.size;
    while remaining > 0 {
        job.check()?;
        let n = remaining.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..n])?;
        sha.update(&buffer[..n]);
        remaining -= n as u64;
    }
    ensure!(
        &identify(&file)? == expected,
        "Java 文件在读取期间发生变化。"
    );
    Ok(())
}

/// 根目录由签发或复核入口确定，不能使用暂存目录的直接父级，否则发布后身份就会变化。
fn digest(base: &Path, home: &Path, id: &str, job: &Job) -> Result<String> {
    job.check()?;
    let (_base_handle, parent) = inspect(base)?;
    ensure!(parent.directory, "Java 根目录无效。");
    let before = snapshot(home, parent.volume, job)?;
    let mut sha = Sha256::new();
    // 绑定真正的 java 目录和构建 ID，移动整个程序目录仍可核验，复制到另一处则不能继承凭据。
    field(&mut sha, id);
    field(&mut sha, parent.volume.to_string());
    field(&mut sha, parent.index.to_string());
    field(&mut sha, parent.created.to_string());
    let mut keys: Vec<_> = before.keys().collect();
    keys.sort_unstable_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let mut buffer = vec![0_u8; 128 * 1024];
    for key in keys {
        job.check()?;
        let node = &before[key];
        field(&mut sha, key);
        field(&mut sha, if node.directory { "dir" } else { "file" });
        field(&mut sha, node.volume.to_string());
        field(&mut sha, node.index.to_string());
        field(&mut sha, node.created.to_string());
        field(&mut sha, node.attributes.to_string());
        field(&mut sha, node.size.to_string());
        if !node.directory {
            // 目录更新时间会在同盘发布时改变；普通文件则可用更新时间识别后续覆盖。
            field(&mut sha, node.modified.to_string());
            hash_file(&home.join(key), node, &mut sha, &mut buffer, job)?;
        }
    }
    ensure!(
        snapshot(home, parent.volume, job)? == before,
        "Java 安装内容在核验期间发生变化。"
    );
    Ok(hex::encode(sha.finalize()))
}

/// 仅供安装器调用，拒绝给既有目录补签。随机标记用 create_new 创建，包中同名文件会导致失败。
pub(super) fn issue(home: &Path, version: &Managed, checksum: &str, job: &Job) -> Result<String> {
    job.check()?;
    let root = runtime::root().context("无法定位 Java 安装目录。")?;
    let base = runtime::canonical(root).context("无法读取 Java 目录。")?;
    let actual = runtime::canonical(home).context("无法读取 Java 暂存目录。")?;
    let mut parts = actual.strip_prefix(base)?.iter();
    let staging = parts
        .next()
        .and_then(|v| v.to_str())
        .and_then(|v| v.strip_prefix(".install-"));
    ensure!(
        staging
            .is_some_and(|name| name.len() == 6 && name.bytes().all(|b| b.is_ascii_alphanumeric()))
            && parts.next().is_some_and(|name| name == "unpack")
            && runtime::plain_dir(root)
            && runtime::validate_home(home, version)? == checksum,
        "无法确认新安装的 Java 来自本轮暂存目录。"
    );
    let token = Uuid::new_v4().simple().to_string();
    let mut file = File::create_new(home.join(OWNER))?;
    file.write_all(token.as_bytes())?;
    file.sync_all()?;
    drop(file);
    digest(root, home, &version.id, job)
}

/// 回收仅接受程序位置推导的固定绝对路径。拒绝祖先链接、Windows 网络路径与设备路径、短名等别名。
fn checked_home(id: &str) -> Result<PathBuf> {
    let home = Managed::parse(id)
        .and_then(|v| v.home())
        .context("Java 构建标识无效。")?;
    #[cfg(windows)]
    {
        use super::portable::fixed_drives;
        use std::path::{Component, Prefix};
        let Some(Component::Prefix(prefix)) = home.components().next() else {
            anyhow::bail!("Java 安装位置不是本地盘符路径。");
        };
        ensure!(
            // 从扩展长度路径启动时 current_exe 可能带有 Win32 盘符前缀，仍需通过固定卷和规范路径核验。
            matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
                && fixed_drives()
                    .iter()
                    .any(|root| path_key(&home).starts_with(&path_key(root))),
            "仅支持回收本地固定磁盘的 Java。"
        );
    }
    ensure!(
        home.is_absolute()
            && home.ancestors().all(runtime::plain_dir)
            && runtime::canonical(&home).is_some_and(|actual| path_key(&actual) == path_key(&home))
            && runtime::is_installed(id),
        "Java 安装路径或发布标记不符。"
    );
    let token = runtime::bounded_text(&home.join(OWNER), 32)?;
    ensure!(
        token.len() == 32
            && token
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "找不到有效的 Java 安装凭据。"
    );
    Ok(home)
}

/// 只核验，不签发。调用方必须检查配置中已登记的 receipt → id，才可展示回收入口。
pub fn installation_receipt(id: &str, job: &Job) -> Result<String> {
    job.check()?;
    let home = checked_home(id)?;
    let root = runtime::root().context("无法定位 Java 目录。")?;
    digest(root, &home, id, job)
}

/// 仅在用户确认且调用方锁定占用与配置快照后执行。整个目录只能交给系统回收站，失败保留原文件。
pub fn trash_installation(id: &str, receipt: &str, job: &Job) -> Result<()> {
    job.check()?;
    ensure!(receipt.len() == 64, "Java 安装凭据无效。");
    let home = checked_home(id)?;
    let lock = runtime::installation_lock(id);
    let _exclusive = lock.write().expect("Java 构建锁意外中止");
    let before = inspect(&home)?.1;
    ensure!(
        before.directory
            && installation_receipt(id, job)? == receipt
            && checked_home(id)? == home
            && inspect(&home)?.1 == before,
        "Java 安装来源或内容已变化，已保留原文件。"
    );
    // 完整核验可取消。直到实际移动前才与取消竞争提交状态，绝不退回永久删除。
    job.commit()?;
    trash::delete(&home).context("无法移到回收站，请检查目录占用、写入权限和系统回收站。")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 在隔离临时目录模拟两次独立会话。只读写本用例新建的普通文本，不探测本机 Java 或调用回收站。
    #[test]
    fn receipt_survives_publication_and_detects_changes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let id = "21.0.5+11";
        let staged = root.join(".install-test01").join("unpack").join("home");
        fs::create_dir_all(staged.join("bin"))?;
        fs::write(staged.join("bin").join("sample"), b"original")?;
        fs::write(staged.join(OWNER), b"installation")?;
        let receipt = digest(root, &staged, id, &Job::new(&Default::default(), "签发"))?;

        // 仅改变安装目录的相对位置。新会话不复用先前的目录句柄或内存缓存。
        let home = root.join(id);
        fs::rename(&staged, &home)?;
        let next = Job::new(&Default::default(), "复核");
        assert_eq!(receipt, digest(root, &home, id, &next)?);
        // 同长度改写也必须使凭据失效。
        fs::write(home.join("bin").join("sample"), b"modified")?;
        assert_ne!(receipt, digest(root, &home, id, &next)?);
        Ok(())
    }
}
