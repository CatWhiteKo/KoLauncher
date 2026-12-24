//! Windows 只在本机 ReFS 的整簇范围内克隆。普通 NTFS、未知能力和特殊属性文件均只展示。
use anyhow::{Result, ensure};
use std::{
    ffi::c_void,
    fs::File,
    io::Error,
    os::windows::{fs::MetadataExt, io::AsRawHandle},
    path::{Component, Path, Prefix},
    ptr::null_mut,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_SPARSE_FILE, FILE_ID_INFO,
    FileIdInfo, GetDiskFreeSpaceW, GetFileInformationByHandleEx, GetVolumeInformationByHandleW,
};

/// ReFS 文件编号为 128 位，必须连同卷号比较，不能截成传统的 64 位编号。
pub(super) fn identity(file: &File) -> Result<(u64, u128)> {
    let mut info = FILE_ID_INFO::default();
    // SAFETY: 输出区是按 FILE_ID_INFO 对齐的完整结构，传入句柄的借用覆盖同步调用。
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(Error::last_os_error().into());
    }
    Ok((
        info.VolumeSerialNumber,
        u128::from_le_bytes(info.FileId.Identifier),
    ))
}

/// 先查询文件句柄实际所在卷的能力，再从已经排除联接和挂载点的盘符根取得簇大小。
/// 没有足够证据支持写时复制时，返回零让该文件只参加内容统计。
pub(super) fn unit(file: &File, path: &Path) -> Option<u64> {
    const FILE_SUPPORTS_BLOCK_REFCOUNTING: u32 = 0x0800_0000;
    let attributes = file.metadata().ok()?.file_attributes();
    if attributes
        & (FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_ENCRYPTED | FILE_ATTRIBUTE_SPARSE_FILE)
        != 0
    {
        return None;
    }
    let mut flags = 0;
    let mut name = [0u16; 32];
    // SAFETY: 省略不使用的输出参数，文件系统名称缓冲区的长度按 UTF-16 单元计。
    if unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            name.as_mut_ptr(),
            name.len() as u32,
        )
    } == 0
        || flags & FILE_SUPPORTS_BLOCK_REFCOUNTING == 0
    {
        return None;
    }
    let end = name.iter().position(|&c| c == 0)?;
    if !String::from_utf16(&name[..end])
        .ok()?
        .eq_ignore_ascii_case("ReFS")
    {
        return None;
    }
    let Component::Prefix(prefix) = path.components().next()? else {
        return None;
    };
    let Prefix::Disk(drive) = prefix.kind() else {
        return None;
    };
    let root = [u16::from(drive), 58, 92, 0];
    let (mut sectors, mut bytes, mut free, mut total) = (0, 0, 0, 0);
    // SAFETY: 盘符以 NUL 结束，四个互不重叠的输出值仅在调用成功后使用。
    if unsafe {
        GetDiskFreeSpaceW(
            root.as_ptr(),
            &mut sectors,
            &mut bytes,
            &mut free,
            &mut total,
        )
    } == 0
    {
        return None;
    }
    let cluster = u64::from(sectors) * u64::from(bytes);
    cluster.is_power_of_two().then_some(cluster)
}

// 对应 winioctl.h 的 DUPLICATE_EXTENTS_DATA，仅声明当前使用的同步系统调用。
// 输入使用原生指针和有符号 LARGE_INTEGER 布局，绝不把 Windows 句柄转换成文件路径再打开。
#[repr(C)]
struct DuplicateExtents {
    source: *mut c_void,
    source_offset: i64,
    target_offset: i64,
    length: i64,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn DeviceIoControl(
        device: *mut c_void,
        code: u32,
        input: *const c_void,
        input_len: u32,
        output: *mut c_void,
        output_len: u32,
        returned: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
}

/// 调用方在同一对禁止写共享的句柄上逐字节比较完整文件后才会进入这里。
/// 原地共享已存在的整簇，不调整 EOF，不处理末尾不足一簇的内容，不替换文件或 ACL。
pub(super) fn share(source: &File, target: &File, offset: u64, length: u64) -> Result<u64> {
    // CTL_CODE(FILE_DEVICE_FILE_SYSTEM, 209, METHOD_BUFFERED, FILE_WRITE_DATA)
    const FSCTL_DUPLICATE_EXTENTS_TO_FILE: u32 = 0x0009_8344;
    let request = DuplicateExtents {
        source: source.as_raw_handle(),
        source_offset: offset.try_into()?,
        target_offset: offset.try_into()?,
        length: length.try_into()?,
    };
    ensure!(length > 0 && length < 1 << 32, "ReFS 克隆区间无效。");
    let mut returned = 0;
    // SAFETY: 输入结构和两个已锁定共享模式的文件句柄贯穿同步调用；无输出缓冲和异步回调。
    if unsafe {
        DeviceIoControl(
            target.as_raw_handle(),
            FSCTL_DUPLICATE_EXTENTS_TO_FILE,
            (&raw const request).cast(),
            size_of::<DuplicateExtents>() as u32,
            null_mut(),
            0,
            &mut returned,
            null_mut(),
        )
    } == 0
    {
        return Err(Error::last_os_error().into());
    }
    Ok(length)
}
