//! 仅以官方清单中的摘要标识续传分片，不落盘 URL、请求头和凭据。
use crate::{game::checked_path, job::Job, library::identify_directory, mmc::Digest};
use anyhow::{Context, Result, ensure};
use reqwest::{Response, StatusCode, header};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Seek},
    path::Path,
};
use tempfile::{NamedTempFile, TempPath};

/// 保留目录句柄和独占分片，异常中断时在缓存中留下可验证的断点。
pub(crate) struct Part {
    pub file: NamedTempFile,
    _directory: File,
}
impl Part {
    pub fn open(root: &Path, hash: &str) -> Result<Self> {
        ensure!(
            matches!(hash.len(), 40 | 64) && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "续传摘要格式错误。"
        );
        let _root = identify_directory(root)?;
        // 分层创建和验证目录，拒绝从链接或重定向目录打开文件。
        let folder = |base: &Path, name: &str| -> Result<_> {
            let path = checked_path(base, name, true)?;
            match fs::create_dir(&path) {
                Ok(()) => (),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e.into()),
            }
            let (guard, _) = identify_directory(&path)?;
            Ok((path, guard))
        };
        let (cache, _cache) = folder(root, "cache")?;
        let (dir, guard) = folder(&cache, "resume")?;
        let path = checked_path(&dir, &format!("{hash}.part"), false)?;
        let mut options = File::options();
        options.create(true).truncate(false).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
            };
            options
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
        }
        let file = options.open(&path)?;
        let meta = file.metadata()?;
        ensure!(
            super::regular(&meta) && meta.is_file(),
            "续传分片不是普通文件。"
        );
        // 写入前检查硬链接，避免改动其他文件。
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(meta.nlink() == 1, "续传文件存在硬链接。");
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
            };
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: 文件句柄和输出结构体在本次同步调用期间保持有效。
            ensure!(
                unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } != 0
                    && info.nNumberOfLinks == 1,
                "续传文件身份无法核实。"
            );
        }
        file.try_lock().context("此文件正在其他任务中下载。")?;
        let mut file = NamedTempFile::from_parts(file, TempPath::try_from_path(path)?);
        file.disable_cleanup(true);
        Ok(Self {
            file,
            _directory: guard,
        })
    }
    /// 直接从本机文件重新计算断点前的所有字节，再校验后续数据。
    pub fn digest(&mut self, bits: u16, job: &Job) -> Result<Digest> {
        let mut hash = Digest::new(bits)?;
        self.file.rewind()?;
        let size = self.file.as_file().metadata()?.len();
        let mut block = vec![0; 128 * 1024];
        let mut done = 0u64;
        while done < size {
            job.check()?;
            let n = self.file.read(&mut block)?;
            ensure!(n > 0 && n as u64 <= size - done, "续传文件已变化。");
            hash.update(&block[..n]);
            done += n as u64;
        }
        Ok(hash)
    }
    pub fn reset(&mut self) -> Result<()> {
        self.file.as_file().set_len(0)?;
        self.file.rewind()?;
        Ok(())
    }
}
/// 只接受从断点到末尾的完整区间。Java 和部分加载器只声明摘要和容量上限。
pub(crate) fn range_total(response: &Response, start: u64, limit: u64, exact: bool) -> Option<u64> {
    let headers = response.headers();
    if start == 0
        || response.status() != StatusCode::PARTIAL_CONTENT
        || headers.get_all(header::CONTENT_RANGE).iter().count() != 1
        || headers
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .any(|e| !e.as_bytes().eq_ignore_ascii_case(b"identity"))
    {
        return None;
    }
    let raw = headers.get(header::CONTENT_RANGE)?.to_str().ok()?;
    let total = raw.split_once('/')?.1.parse::<u64>().ok()?;
    (total > start
        && total <= limit
        && (!exact || total == limit)
        && raw == format!("bytes {start}-{}/{total}", total - 1)
        && response.content_length().is_none_or(|n| n == total - start))
    .then_some(total)
}
