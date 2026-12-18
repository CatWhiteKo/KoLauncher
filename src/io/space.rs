//! 在目标卷上核对当前用户实际可用的容量，不跨卷借用空间，也不预设保留比例。
use crate::job::Job;
use anyhow::{Context, Result, ensure};
use std::path::Path;

/// 暂存目录可能尚未创建，沿路径向上寻找已有目录，权限错误不能当成路径缺失。
pub(crate) fn available(path: &Path) -> Result<u64> {
    for parent in path.ancestors() {
        if parent.try_exists()? && parent.is_dir() {
            return free(parent)
                .with_context(|| format!("无法查询 {} 的剩余空间。", parent.display()));
        }
    }
    anyhow::bail!("无法定位目标磁盘，{}", path.display())
}

#[cfg(windows)]
fn free(path: &Path) -> Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut bytes = 0;
    // 路径以零终止，输出指针仅在同步调用中使用，第一项已计入用户配额。
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut bytes,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(bytes)
}

#[cfg(unix)]
fn free(path: &Path) -> Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut raw = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // statvfs 仅在返回成功时写好结构体，普通用户可用块数不包含管理者保留块。
    if unsafe { libc::statvfs(name.as_ptr(), raw.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let stat = unsafe { raw.assume_init() };
    Ok((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

/// 按字节判断，避免把刚好差一点的容量四舍五入为可用。
pub(crate) fn require(path: &Path, bytes: u64) -> Result<()> {
    if bytes == 0 {
        return Ok(());
    }
    let free = available(path)?;
    ensure!(
        free >= bytes,
        "磁盘空间不足，{} 需要至少 {} MiB，可用 {} MiB。",
        path.display(),
        bytes.div_ceil(1 << 20),
        free >> 20
    );
    Ok(())
}

/// 完整实例按逻辑长度计入，复制不会保留稀疏文件与硬链接节省的容量。
pub(crate) fn require_tree(destination: &Path, source: &Path, job: &Job) -> Result<()> {
    job.progress("核算磁盘空间", 0, 0);
    let mut total = 0u64;
    for entry in walkdir::WalkDir::new(source).follow_root_links(false) {
        job.check()?;
        let entry = entry?;
        if entry.file_type().is_file() {
            total = total.saturating_add(entry.metadata()?.len());
        }
    }
    require(destination, total)
}

#[test]
fn checks_destination_volume_before_creating_directories() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dest = root.path().join("future/nested");
    require(&dest, 1)?;
    assert!(require(&dest, u64::MAX).is_err());
    assert!(!dest.exists());
    Ok(())
}
