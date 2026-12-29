//! 休眠包只负责一棵目录树。调用方独占暂存目录，并负责提交、回滚和失败后的清理。
//!
//! 版本标记、原始总字节数、单个 gzip 成员、前面全部字节的 SHA-256。整数均为小端。
//! 成员从根目录的元数据开始。文件紧跟等长正文，目录紧跟按规范键严格递增的
//! (u16 名长、UTF-8 单段名称、子节点) 序列，以零名长结束。空目录也有独立记录。
//! 摘要用于检测损坏，不证明来源。即使有人重算摘要，也不能让解包器信任其中的路径。
use crate::{job::Job, library::identify_directory, packs};
use anyhow::{Context, Result, ensure};
use flate2::{Compression, bufread::GzDecoder, write::GzEncoder};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

// 本机格式区分权限语义，防止把 Windows 的占位值当成 Unix 的 000 权限。
const MAGIC: &[u8; 8] = if cfg!(windows) {
    b"KOHIBW01"
} else {
    b"KOHIBU01"
};
const BLOCK: usize = 128 * 1024;
// 正文按调用方的 expected 单独限额。另设结构上限，防止零字节文件和深层目录耗尽资源。
const MAX_ENTRIES: usize = 1_000_000;
const MAX_NAMES: usize = 64 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
const MAX_NAME: usize = 255 * 3;

// 归档本身也禁止经由链接、设备名或 NTFS 备用流访问；新包绝不能写到待清理的树内。
fn check_paths(root: &Path, archive: &Path) -> Result<()> {
    packs::check_local(root)?;
    let parent = archive.parent().context("休眠包缺少父目录。")?;
    packs::check_local(parent)?;
    let name = archive
        .file_name()
        .and_then(|s| s.to_str())
        .context("休眠包文件名无效。")?;
    check_name(name)?;
    let (_, id) = identify_directory(root)?;
    for dir in parent.ancestors() {
        ensure!(
            identify_directory(dir)?.1 != id,
            "休眠包不能位于游戏目录内。"
        );
    }
    Ok(())
}

fn check_name(name: &str) -> Result<()> {
    // 在 join 之前校验原始分量，禁止路径分隔符、父级回退、盘符、短名别名和设备名。
    ensure!(
        name.len() <= MAX_NAME && !name.contains('/') && packs::safe_relative(name),
        "无法安全还原文件名 {name:?}。"
    );
    Ok(())
}

#[derive(Default)]
struct Limits {
    entries: usize,
    names: usize,
}

impl Limits {
    // 枚举时立即计费，不能等到整个目录排序完才检查。解包时复用相同限制。
    fn add(&mut self, name: &str, depth: usize) -> Result<String> {
        check_name(name)?;
        self.entries += 1;
        self.names += name.len();
        ensure!(
            depth <= MAX_DEPTH && self.entries <= MAX_ENTRIES && self.names <= MAX_NAMES,
            "休眠目录过深、条目过多或名称总长度超限。"
        );
        Ok(packs::local_file_key(name))
    }
}

// 只对实际传输的压缩字节求摘要。即便遇到长串不产出正文的压缩块也要响应暂停和取消。
struct Checked<'a> {
    file: File,
    hash: Sha256,
    job: &'a Job,
}

impl Read for Checked<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.job.check().map_err(io::Error::other)?;
        let n = self.file.read(buf)?;
        self.hash.update(&buf[..n]);
        Ok(n)
    }
}

impl Write for Checked<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.job.check().map_err(io::Error::other)?;
        let n = self.file.write(buf)?;
        self.hash.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn read_array<const N: usize>(input: &mut dyn Read) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// 验证和还原必须走同一个收尾路径。只有正文、gzip 尾部、摘要和物理 EOF 全部通过才成功。
fn decode<T>(
    archive: &Path,
    job: &Job,
    consume: impl FnOnce(&mut dyn Read, u64) -> Result<T>,
) -> Result<(T, [u8; 32])> {
    let file = packs::open_local(archive)?;
    let before = file.metadata()?;
    let size = before.len().checked_sub(32).context("休眠包被截断。")?;
    let mut checked = Checked {
        file,
        hash: Sha256::new(),
        job,
    };
    // 先隔离尾部摘要，避免解码器预读吞掉它。只允许一个成员，不接受追加数据。
    let mut input = BufReader::with_capacity(BLOCK, (&mut checked).take(size));
    ensure!(
        &read_array::<8>(&mut input)? == MAGIC,
        "休眠包格式或版本错误。"
    );
    let total = u64::from_le_bytes(read_array(&mut input)?);
    let mut gzip = GzDecoder::new(input);
    let value = consume(&mut gzip, total)?;
    ensure!(gzip.read(&mut [0])? == 0, "休眠包包含多余正文。");
    let mut input = gzip.into_inner();
    ensure!(
        input.fill_buf()?.is_empty() && input.get_ref().limit() == 0,
        "休眠包长度异常。"
    );
    drop(input);
    let digest = read_array::<32>(&mut checked.file)?;
    ensure!(
        checked.hash.finalize()[..] == digest,
        "休眠包 SHA-256 校验失败。"
    );
    ensure!(
        checked.file.read(&mut [0])? == 0
            && checked.file.metadata()?.modified()? == before.modified()?,
        "休眠包在读取期间发生变化。"
    );
    job.check()?;
    // 将本次完整读取已经校验的摘要交给时间线，不重新打开归档或再扫描一次压缩文件。
    Ok((value, digest))
}

// 每条记录为类型、相对 Unix 纪元的有符号纳秒、权限和正文长度。目录长度固定为零。
// 不存 atime，读取本身可能改变它。负时间也要精确往返，不能把非法日期默认为当前时间。
#[derive(PartialEq, Eq)]
struct Entry {
    directory: bool,
    modified: SystemTime,
    mode: u32,
    size: u64,
}

impl Entry {
    fn inspect(meta: &Metadata) -> Result<Self> {
        ensure!(
            crate::io::regular(meta) && (meta.is_dir() || meta.is_file()),
            "休眠目录含链接或特殊文件。"
        );
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::MetadataExt;
            // 不把硬链接拆成独立文件，也不从包中恢复提权位或特殊权限位。
            ensure!(meta.is_dir() || meta.nlink() == 1, "休眠目录含硬链接。");
            ensure!(meta.mode() & 0o7000 == 0, "休眠目录含特殊 Unix 权限。");
            meta.mode() & 0o777
        };
        #[cfg(windows)]
        let mode = {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::*;
            // SetFileTime 把全零时间视为保持不变，不能保证还原这个特殊值。
            ensure!(meta.last_write_time() != 0, "Windows 修改时间无法还原。");
            // 不能将加密文件还原成明文，也不让云端占位文件被当成本机完整副本。
            let rejected = FILE_ATTRIBUTE_DEVICE
                | FILE_ATTRIBUTE_OFFLINE
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_ENCRYPTED
                | FILE_ATTRIBUTE_SYSTEM
                | FILE_ATTRIBUTE_HIDDEN
                | FILE_ATTRIBUTE_READONLY;
            ensure!(
                meta.file_attributes() & rejected == 0,
                "休眠目录含无法原样恢复的 Windows 属性。"
            );
            0
        };
        Ok(Self {
            directory: meta.is_dir(),
            modified: meta.modified()?,
            mode,
            size: if meta.is_dir() { 0 } else { meta.len() },
        })
    }

    fn encode(&self) -> [u8; 29] {
        let nanos = match self.modified.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i128,
            Err(e) => -(e.duration().as_nanos() as i128),
        };
        let mut bytes = [0; 29];
        bytes[0] = u8::from(self.directory);
        bytes[1..17].copy_from_slice(&nanos.to_le_bytes());
        bytes[17..21].copy_from_slice(&self.mode.to_le_bytes());
        bytes[21..].copy_from_slice(&self.size.to_le_bytes());
        bytes
    }

    fn read(input: &mut dyn Read) -> Result<Self> {
        let kind = read_array::<1>(input)?[0];
        let nanos = i128::from_le_bytes(read_array(input)?);
        let mode = u32::from_le_bytes(read_array(input)?);
        let size = u64::from_le_bytes(read_array(input)?);
        ensure!(
            kind <= 1 && (kind == 0 || size == 0),
            "休眠条目类型或长度无效。"
        );
        ensure!(
            mode <= 0o777 && (cfg!(unix) || mode == 0),
            "休眠条目权限无效。"
        );
        let magnitude = nanos.unsigned_abs();
        let span = Duration::new(
            u64::try_from(magnitude / 1_000_000_000)?,
            (magnitude % 1_000_000_000) as u32,
        );
        let modified = if nanos < 0 {
            UNIX_EPOCH.checked_sub(span)
        } else {
            UNIX_EPOCH.checked_add(span)
        }
        .context("休眠条目时间越界。")?;
        #[cfg(windows)]
        ensure!(
            nanos % 100 == 0 && nanos > -11_644_473_600_000_000_000,
            "休眠条目时间无法还原。"
        );
        Ok(Self {
            directory: kind == 1,
            modified,
            mode,
            size,
        })
    }
}

// 附加变化标记只用于两轮扫描之间的核对，不把本机文件编号写进包内。
// 这样即使覆盖后刻意设回 mtime，文件替换或元数据变更仍有机会被发现。
#[cfg(unix)]
fn stamp(file: &File, hash: &mut Sha256, device: &mut Option<u64>) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    ensure!(
        *device.get_or_insert(meta.dev()) == meta.dev(),
        "休眠目录跨越了文件系统。"
    );
    // 包内没有资源分叉、扩展 ACL 等额外字段。只查询属性列表所需的字节数，不读取属性值。
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: 查询时长度为零，系统不写入空指针，句柄在调用期间保持打开。
        #[cfg(target_os = "macos")]
        let count = unsafe { libc::flistxattr(file.as_raw_fd(), std::ptr::null_mut(), 0, 0) };
        #[cfg(target_os = "linux")]
        let count = unsafe { libc::flistxattr(file.as_raw_fd(), std::ptr::null_mut(), 0) };
        if count < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::ENOTSUP) {
                return Err(err).context("无法核实文件扩展属性。");
            }
        }
        ensure!(count <= 0, "休眠目录含无法原样恢复的扩展属性。");
    }
    hash.update(meta.ino().to_le_bytes());
    hash.update(meta.ctime().to_le_bytes());
    hash.update(meta.ctime_nsec().to_le_bytes());
    Ok(())
}

#[cfg(windows)]
fn stamp(file: &File, hash: &mut Sha256, _: &mut Option<u64>) -> Result<()> {
    use std::{mem::size_of, os::windows::io::AsRawHandle};
    use windows_sys::Win32::{
        Foundation::ERROR_HANDLE_EOF,
        Storage::FileSystem::{
            FILE_BASIC_INFO, FileBasicInfo, FileStreamInfo, GetFileInformationByHandleEx,
        },
    };
    let handle = file.as_raw_handle();
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: 使用仍由 File 持有的句柄，输出缓冲区与 FileBasicInfo 要求的结构和大小一致。
    if unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            (&raw mut info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error()).context("无法检查文件变更时间。");
    }
    hash.update(info.CreationTime.to_le_bytes());
    hash.update(info.ChangeTime.to_le_bytes());

    // FILE_STREAM_INFO 是变长数组。只需容纳一个默认流，更多流或缓冲区不足都不能安全休眠。
    // 通过句柄读取，避免检查同名路径时实际指向了别的文件。目录通常没有任何数据流。
    #[repr(C)]
    #[derive(Default)]
    struct Stream {
        next: u32,
        length: u32,
        size: i64,
        allocation: i64,
        name: [u16; 16],
    }
    let mut stream = Stream::default();
    // SAFETY: Stream 按 C 布局提供固定字段及足够存放 ::$DATA 的对齐尾缓冲，不使用越界偏移。
    if unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileStreamInfo,
            (&raw mut stream).cast(),
            size_of::<Stream>() as u32,
        )
    } == 0
    {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) {
            return Ok(());
        }
        return Err(error).context("无法排除额外的 Windows 数据流。");
    }
    // 部分文件系统用成功且空列表表示目录无流。
    if stream.next == 0 && stream.length == 0 && file.metadata()?.is_dir() {
        return Ok(());
    }
    ensure!(
        stream.next == 0
            && stream.length == 14
            && stream.name[..7]
                .iter()
                .copied()
                .eq("::$DATA".encode_utf16()),
        "休眠目录含无法原样恢复的 Windows 备用数据流。"
    );
    Ok(())
}

enum Pass<'a> {
    Scan,
    Pack(&'a mut dyn Write),
    Verify(&'a mut dyn Read),
}

struct Walk<'a> {
    pass: Pass<'a>,
    job: &'a Job,
    limits: Limits,
    hash: Sha256,
    device: Option<u64>,
    pending: usize,
    done: u64,
    total: u64,
    buffer: Vec<u8>,
    compare: Vec<u8>,
}

impl Walk<'_> {
    // 由本机目录生成唯一的记录序列。验证时不使用包中的文件名或长度寻址源文件，
    // 而是按当前源树重新生成每个字节，新增、缺失、改名和空目录都会造成不一致。
    fn record(&mut self, bytes: &[u8]) -> Result<()> {
        self.hash.update(bytes);
        if let Pass::Pack(out) = &mut self.pass {
            out.write_all(bytes)?;
        } else if let Pass::Verify(input) = &mut self.pass {
            let actual = &mut self.compare[..bytes.len()];
            input.read_exact(actual)?;
            ensure!(
                actual == bytes,
                "目录结构、文件长度、权限或修改时间已变化。"
            );
        }
        Ok(())
    }

    fn visit(&mut self, path: &Path, depth: usize) -> Result<()> {
        self.job.check()?;
        let entry = Entry::inspect(&path.symlink_metadata()?)?;
        ensure!(depth != 0 || entry.directory, "休眠源必须是目录。");
        // 持有目录句柄直到所有子节点检查完毕。普通文件也只读同一个已核验、禁止跟随链接的句柄。
        let mut file = if entry.directory {
            identify_directory(path)?.0
        } else {
            packs::open_local(path)?
        };
        ensure!(
            Entry::inspect(&file.metadata()?)? == entry,
            "打开休眠条目时源已变化。"
        );
        stamp(&file, &mut self.hash, &mut self.device)?;
        self.record(&entry.encode())?;
        if entry.directory {
            let mut names = BTreeMap::new();
            for child in fs::read_dir(path)? {
                self.job.check()?;
                let name = child?
                    .file_name()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("文件名不是有效的 Unicode。"))?;
                let key = self.limits.add(&name, depth + 1)?;
                // 额外约束沿途尚未消费的排序表，避免单个巨大目录使每项的分配开销累积过大。
                // 每项为两个字符串的实际容量，另计树节点、字符串头和分配器的预留空间。
                self.pending += key.capacity() + name.capacity() + 128;
                ensure!(self.pending <= 32 * 1024 * 1024, "同层待排序文件名过多。");
                ensure!(
                    names.insert(key, name).is_none(),
                    "同一目录存在大小写或规范化后重名的条目。"
                );
            }
            // 枚举顺序由文件系统决定，排序后逐个释放。只保留当前路径上尚未处理的同级名称。
            for (key, name) in names {
                self.pending -= key.capacity() + name.capacity() + 128;
                self.record(&(name.len() as u16).to_le_bytes())?;
                self.record(name.as_bytes())?;
                let child = path.join(name);
                self.visit(&child, depth + 1)
                    .with_context(|| format!("检查 {} 失败。", child.display()))?;
            }
            self.record(&0u16.to_le_bytes())?;
        } else {
            self.contents(&mut file, entry.size)?;
        }
        ensure!(
            Entry::inspect(&file.metadata()?)? == entry
                && Entry::inspect(&path.symlink_metadata()?)? == entry,
            "休眠期间源条目已变化。"
        );
        Ok(())
    }

    fn contents(&mut self, file: &mut File, size: u64) -> Result<()> {
        let end = self.done.checked_add(size).context("休眠文件总量溢出。")?;
        if matches!(self.pass, Pass::Scan) {
            self.done = end;
            return Ok(());
        }
        ensure!(end <= self.total, "源文件总量超过休眠包记录。");
        // 使用预先检查过的长度分块，文件缩短时 read_exact 报错，增长时下方再探测一个字节。
        while self.done < end {
            self.job.check()?;
            let n = (end - self.done).min(BLOCK as u64) as usize;
            let buf = &mut self.buffer[..n];
            file.read_exact(buf)?;
            let phase = match &mut self.pass {
                Pass::Pack(output) => {
                    output.write_all(buf)?;
                    "压缩休眠文件"
                }
                Pass::Verify(input) => {
                    input.read_exact(&mut self.compare[..n])?;
                    ensure!(buf[..] == self.compare[..n], "休眠包与源文件内容不一致。");
                    "校验休眠文件"
                }
                Pass::Scan => unreachable!(),
            };
            self.done += n as u64;
            self.job.download_progress(phase, self.done, self.total);
        }
        ensure!(file.read(&mut [0])? == 0, "读取期间源文件增长。");
        Ok(())
    }
}

#[derive(PartialEq, Eq)]
struct Snapshot {
    size: u64,
    metadata: [u8; 32],
}

fn walk<'a>(source: &Path, job: &'a Job, pass: Pass<'a>, total: u64) -> Result<Snapshot> {
    let scan = matches!(pass, Pass::Scan);
    let compare = matches!(pass, Pass::Verify(_));
    if scan {
        job.progress("检查休眠目录", 0, 0);
    }
    let mut walk = Walk {
        pass,
        job,
        limits: Limits::default(),
        hash: Sha256::new(),
        device: None,
        pending: 0,
        done: 0,
        total,
        buffer: if scan { Vec::new() } else { vec![0; BLOCK] },
        compare: if compare { vec![0; BLOCK] } else { Vec::new() },
    };
    walk.visit(source, 0)?;
    ensure!(scan || walk.done == total, "休眠包原始总量与源目录不一致。");
    job.check()?;
    Ok(Snapshot {
        size: walk.done,
        metadata: walk.hash.finalize().into(),
    })
}

/// 预扫只读元数据。独占创建新包，显式结束压缩、刷新缓冲、写入摘要并同步落盘。
pub(super) fn pack(source: &Path, archive: &Path, job: &Job) -> Result<u64> {
    job.check()?;
    check_paths(source, archive)?;
    let before = walk(source, job, Pass::Scan, 0)?;
    let file = File::create_new(archive)?;
    let mut output = BufWriter::with_capacity(
        BLOCK,
        Checked {
            file,
            hash: Sha256::new(),
            job,
        },
    );
    output.write_all(MAGIC)?;
    output.write_all(&before.size.to_le_bytes())?;
    let mut gzip = GzEncoder::new(output, Compression::default());
    let written = walk(source, job, Pass::Pack(&mut gzip), before.size)?;
    ensure!(before == written, "压缩期间源目录已变化，请重试。");
    let mut output = gzip.finish()?;
    output.flush()?;
    let checked = output.get_mut();
    let digest = std::mem::take(&mut checked.hash).finalize();
    checked.file.write_all(&digest)?;
    checked.file.sync_all()?;
    // Unix 还需同步新创建的目录项；调用方另行负责发布阶段的目录改名。
    #[cfg(unix)]
    File::open(archive.parent().context("休眠包缺少父目录。")?)?.sync_all()?;
    job.check()?;
    Ok(written.size)
}

/// 先完整解压并与磁盘逐字节比较，再复查先前已比对的条目，缩小长时间验证的变化窗口。
/// 调用方仍需保证实例停用并在清理前禁止其他写入，普通文件系统遍历不能提供原子快照。
pub(super) fn verify(source: &Path, archive: &Path, job: &Job) -> Result<[u8; 32]> {
    job.check()?;
    check_paths(source, archive)?;
    let (verified, digest) = decode(archive, job, |input, total| {
        walk(source, job, Pass::Verify(input), total)
    })?;
    ensure!(
        walk(source, job, Pass::Scan, 0)? == verified,
        "验证期间源目录又发生变化。"
    );

    Ok(digest)
}

// Windows 保留每一级目录的禁止删除共享句柄，直到其所有子项和时间写完。
// 目录需要 FILE_WRITE_ATTRIBUTES 才能设置 mtime，不能直接复用只读检查句柄。
#[cfg(windows)]
fn writable_directory(path: &Path) -> Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES,
    };
    let file = File::options()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)?;
    ensure!(
        Entry::inspect(&file.metadata()?)?.directory,
        "恢复目录类型异常。"
    );
    Ok(file)
}

#[cfg(unix)]
fn writable_directory(path: &Path) -> Result<File> {
    Ok(identify_directory(path)?.0)
}

#[cfg(windows)]
fn create_child(_: &File, path: &Path, directory: bool) -> Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    if directory {
        fs::create_dir(path)?;
        writable_directory(path)
    } else {
        // 不覆盖已有文件，不共享写入或删除，打开后继续通过原句柄还原时间。
        Ok(File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?)
    }
}

#[cfg(unix)]
fn create_child(parent: &File, path: &Path, directory: bool) -> Result<File> {
    use std::{
        ffi::CString,
        os::fd::{AsRawFd, FromRawFd},
        os::unix::ffi::OsStrExt,
    };
    // Unix 的打开句柄不能阻止父级改名。只相对已持有的父目录创建一个合法分量，
    // 路径即使被并发替换成指向别处的符号链接，也不能借此把后续文件写出暂存树。
    let name = CString::new(path.file_name().context("缺少恢复文件名。")?.as_bytes())?;
    let dir = parent.as_raw_fd();
    let mut flags = libc::O_CLOEXEC | libc::O_NOFOLLOW;
    if directory {
        // SAFETY: 父目录句柄及以 NUL 结束的单段名字在系统调用期间都有效。
        if unsafe { libc::mkdirat(dir, name.as_ptr(), 0o700) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        flags |= libc::O_DIRECTORY | libc::O_RDONLY;
    } else {
        flags |= libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
    }
    // SAFETY: 只使用上述父目录、有效名称和创建权限。成功后把新描述符唯一地交给 File。
    let fd = unsafe { libc::openat(dir, name.as_ptr(), flags, 0o600 as libc::c_int) };
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

// 先写正文或全部子项，再还原权限和修改时间。目录必须后序处理，否则创建子项会刷新 mtime。
fn restore_meta(file: &File, entry: &Entry) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(entry.mode))?;
    }
    file.set_modified(entry.modified)?;
    // Windows 的目录只申请属性访问权限，不能对该句柄调用 FlushFileBuffers。
    if cfg!(unix) || !entry.directory {
        file.sync_all()?;
    }
    ensure!(
        Entry::inspect(&file.metadata()?)? == *entry,
        "恢复后的文件长度、权限或时间不符。"
    );
    Ok(())
}

struct Restore<'a> {
    input: &'a mut dyn Read,
    job: &'a Job,
    limits: Limits,
    buffer: Vec<u8>,
    total: u64,
    done: u64,
}

impl Restore<'_> {
    fn directory(&mut self, path: &Path, parent: &File, depth: usize) -> Result<()> {
        let mut previous = String::new();
        loop {
            self.job.check()?;
            let len = u16::from_le_bytes(read_array(self.input)?) as usize;
            if len == 0 {
                return Ok(());
            }
            // 不按外来长度分配内存。严格递增的规范键同时排除重名和跨平台别名。
            ensure!(len <= MAX_NAME, "休眠条目名过长。");
            self.input.read_exact(&mut self.buffer[..len])?;
            let name = std::str::from_utf8(&self.buffer[..len])?;
            let key = self.limits.add(name, depth + 1)?;
            ensure!(key > previous, "休眠目录条目重复或顺序错误。");
            previous = key;
            let child = path.join(name);
            let entry = Entry::read(self.input)?;
            ensure!(
                entry.size <= self.total - self.done,
                "休眠文件超过允许的恢复总量。"
            );
            self.child(parent, &child, &entry, depth + 1)
                .with_context(|| format!("无法恢复 {}。", child.display()))?;
        }
    }

    fn child(&mut self, parent: &File, path: &Path, entry: &Entry, depth: usize) -> Result<()> {
        let mut file = create_child(parent, path, entry.directory)?;
        if entry.directory {
            self.directory(path, &file, depth)?;
        } else {
            let mut left = entry.size;
            while left != 0 {
                self.job.check()?;
                let n = left.min(BLOCK as u64) as usize;
                self.input.read_exact(&mut self.buffer[..n])?;
                file.write_all(&self.buffer[..n])?;
                left -= n as u64;
                self.done += n as u64;
                self.job
                    .download_progress("恢复休眠文件", self.done, self.total);
            }
        }
        restore_meta(&file, entry)
    }
}

/// 只写入调用方新建且独占的空目录。失败可能留下未完成的内容，不能发布或与旧树合并。
pub(super) fn unpack(archive: &Path, dest: &Path, expected: u64, job: &Job) -> Result<()> {
    job.check()?;
    check_paths(dest, archive)?;
    let root = writable_directory(dest)?;
    ensure!(
        fs::read_dir(dest)?.next().transpose()?.is_none(),
        "恢复目标必须是空目录。"
    );
    decode(archive, job, |input, total| {
        ensure!(total == expected, "休眠包总量与休眠记录不符。");
        let entry = Entry::read(input)?;
        ensure!(entry.directory, "休眠包缺少根目录。");
        let mut restore = Restore {
            input,
            job,
            limits: Limits::default(),
            buffer: vec![0; BLOCK],
            total,
            done: 0,
        };
        restore.directory(dest, &root, 0)?;
        ensure!(restore.done == expected, "恢复文件总量不足。");
        restore_meta(&root, &entry)
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_source_changes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let job = Job::new(&egui::Context::default(), "休眠");
        let source = tmp.path().join(".minecraft");
        let dest = tmp.path().join("restored");
        let archive = tmp.path().join("game.ko");
        let file = source.join("世界.dat");
        // 同时覆盖跨块内容、空目录、空文件和非默认权限。回读恢复树也会核对根及子目录的时间。
        fs::create_dir_all(source.join("saves/空"))?;
        fs::create_dir(&dest)?;
        fs::write(source.join("empty"), [])?;
        fs::write(&file, vec![7; BLOCK + 1])?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o751))?;
        }
        let size = pack(&source, &archive, &job)?;
        assert_eq!(size, BLOCK as u64 + 1);
        verify(&source, &archive, &job)?;
        assert!(unpack(&archive, &dest, size - 1, &job).is_err());
        unpack(&archive, &dest, size, &job)?;
        verify(&dest, &archive, &job)?;
        assert!(dest.join("saves/空").is_dir());
        assert!(unpack(&archive, &dest, size, &job).is_err());

        // 先只改时间，再同长度改内容并恢复原时间，保证比较没有只依赖大小或 mtime。
        let time = file.metadata()?.modified()?;
        File::options()
            .write(true)
            .open(&file)?
            .set_modified(UNIX_EPOCH)?;
        assert!(verify(&source, &archive, &job).is_err());
        fs::write(&file, vec![8; BLOCK + 1])?;
        File::options()
            .write(true)
            .open(&file)?
            .set_modified(time)?;
        assert!(verify(&source, &archive, &job).is_err());
        fs::create_dir(dest.join("新增"))?;
        assert!(verify(&dest, &archive, &job).is_err());
        Ok(())
    }

    #[test]
    fn reject_corruption_links_and_escape() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let job = Job::new(&egui::Context::default(), "休眠");
        let source = tmp.path().join("minecraft");
        let archive = tmp.path().join("game.ko");
        fs::create_dir(&source)?;
        // 即使没有文件正文，也必须检查摘要、尾部和每个文件名。
        assert_eq!(pack(&source, &archive, &job)?, 0);
        let mut bytes = fs::read(&archive)?;
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&archive, &bytes)?;
        assert!(verify(&source, &archive, &job).is_err());
        bytes.push(0);
        fs::write(&archive, &bytes)?;
        assert!(unpack(&archive, &source, 0, &job).is_err());

        // 伪造有正确摘要的越界记录，不能让路径检查依赖校验和失败。
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        let entry = Entry::inspect(&source.metadata()?)?;
        gzip.write_all(&entry.encode())?;
        let escape = b"../outside";
        gzip.write_all(&(escape.len() as u16).to_le_bytes())?;
        gzip.write_all(escape)?;
        gzip.write_all(&entry.encode())?;
        gzip.write_all(&[0; 4])?;
        let mut forged = MAGIC.to_vec();
        forged.extend(0u64.to_le_bytes());
        forged.extend(gzip.finish()?);
        forged.extend(Sha256::digest(&forged));
        fs::write(&archive, forged)?;
        assert!(unpack(&archive, &source, 0, &job).is_err());
        assert!(!tmp.path().join("outside").try_exists()?);

        // 硬链接即使只在源树内出现一次，也不能静默复制成独立文件。
        fs::hard_link(&archive, source.join("linked"))?;
        assert!(pack(&source, &tmp.path().join("new.ko"), &job).is_err());
        Ok(())
    }
}
