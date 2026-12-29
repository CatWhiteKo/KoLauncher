//! 从已打开的句柄确认文件身份，仅在进程内比较，不把卷号或本机文件编号写入实例和快照。
#[cfg(unix)]
use std::fs;
use std::fs::File;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(PartialEq, Eq, Hash)]
pub(crate) struct Physical {
    volume: u64,
    number: u128,
    changed: Duration,
}

/// 改名时变更时间会刷新，但文件编号不变。文件事务只比较身份，摘要复用还需额外检查变更时间。
#[cfg(windows)]
pub(crate) fn file_id(file: &File) -> std::io::Result<(u64, u128)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    // 直接查询已经过路径和链接校验的句柄。保留完整文件编号，避免截断 ReFS 的 128 位编号。
    let mut id = FILE_ID_INFO::default();
    // SAFETY: 句柄仍由 File 持有，输出缓冲区大小与所查询的文件身份信息类一致。
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        ) == 0
    } {
        return Err(std::io::Error::last_os_error());
    }
    Ok((
        id.VolumeSerialNumber,
        u128::from_le_bytes(id.FileId.Identifier),
    ))
}

#[cfg(unix)]
pub(crate) fn file_id(file: &File) -> std::io::Result<(u64, u128)> {
    use std::os::unix::fs::MetadataExt;
    // 设备号与 inode 共同标识同卷重命名前后的文件，不能只比较 inode。
    let meta = file.metadata()?;
    Ok((meta.dev(), u128::from(meta.ino())))
}

#[cfg(windows)]
pub(crate) fn physical(file: &File) -> Option<Physical> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
    };
    let (volume, number) = file_id(file).ok()?;
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: 查询同一文件句柄，独占输出区与 FileBasicInfo 对应的结构体完全匹配。
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&raw mut basic).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        ) == 0
    } {
        return None;
    }
    // ChangeTime 随内容或属性变更而更新，区别于可由复制工具还原的 LastWriteTime。
    // Windows 从 1601 年起计 100 纳秒，转换成与 Unix 相同的时间基准，异常值不参与复用。
    let ticks = basic.ChangeTime.checked_sub(116_444_736_000_000_000)?;
    Some(Physical {
        volume,
        number,
        changed: Duration::from_nanos(u64::try_from(ticks).ok()?.checked_mul(100)?),
    })
}

#[cfg(unix)]
pub(crate) fn physical(meta: &fs::Metadata) -> Option<Physical> {
    use std::os::unix::fs::MetadataExt;
    // 同一路径原地改写并还原 mtime 时，设备号和 inode 不变，仍要比较纳秒级 ctime。
    let nanos = u32::try_from(meta.ctime_nsec()).ok()?;
    (nanos < 1_000_000_000).then_some(Physical {
        volume: meta.dev(),
        number: u128::from(meta.ino()),
        changed: Duration::new(u64::try_from(meta.ctime()).ok()?, nanos),
    })
}

impl Physical {
    /// 缺少文件编号、时间精度不足或刚写入的文件必须重新计算摘要，不按文件名和大小猜测内容。
    pub(crate) fn reusable(&self, started: SystemTime) -> bool {
        self.volume != 0
            && self.number != 0
            && !self.changed.subsec_nanos().is_multiple_of(1_000_000)
            && started
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|now| now.checked_sub(self.changed))
                .is_some_and(|age| age >= Duration::from_secs(1))
    }
}
