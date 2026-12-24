//! Linux 只使用 FIDEDUPERANGE。内核会在同一次操作中核对字节并共享相同的区间，
//! 即使其他程序忽略咨询锁并发写入，也不会用源文件覆盖不同的目标数据。
use anyhow::{Result, ensure};
use std::{fs::File, io::Error, os::fd::AsRawFd, path::Path};

/// 只对 Btrfs 和 XFS 生成候选。挂载选项、XFS 的 reflink 特性、权限仍须由内核最终裁定。
pub(super) fn unit(file: &File, _path: &Path) -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: 传入有效描述符和足够大的 statfs 输出区，失败时不读取未初始化的内存。
    if unsafe { libc::fstatfs(file.as_raw_fd(), info.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: fstatfs 已成功填充结构体。文件系统魔数按低 32 位比较，兼顾不同 ABI 的符号扩展。
    let info = unsafe { info.assume_init() };
    if !matches!(info.f_type as u32, 0x9123_683e | 0x5846_5342) {
        return None;
    }
    let block = u64::try_from(info.f_bsize).ok()?;
    block.is_power_of_two().then_some(block)
}

// 对应 linux/fs.h 的 file_dedupe_range。ioctl 编号只包含固定头的长度，
// 用户缓冲区还必须紧跟 dest_count 个 file_dedupe_range_info。
#[repr(C)]
struct Header {
    offset: u64,
    length: u64,
    count: u16,
    reserved1: u16,
    reserved2: u32,
}

#[repr(C)]
struct Request {
    header: Header,
    target_fd: i64,
    target_offset: u64,
    shared: u64,
    status: i32,
    reserved: u32,
}

/// 一次只处理一个目标。系统调用成功不代表目标成功，必须检查状态和实际处理长度。
pub(super) fn share(source: &File, target: &File, offset: u64, length: u64) -> Result<u64> {
    let mut request = Request {
        header: Header {
            offset,
            length,
            count: 1,
            reserved1: 0,
            reserved2: 0,
        },
        target_fd: i64::from(target.as_raw_fd()),
        target_offset: offset,
        shared: 0,
        status: 0,
        reserved: 0,
    };
    // SAFETY: 通过 libc 按当前架构生成 _IOWR 编号。请求包含一个目标的完整输入及输出，
    // 两个文件由调用方持有到 ioctl 返回，所有保留字段为零。
    if unsafe {
        libc::ioctl(
            source.as_raw_fd(),
            libc::_IOWR::<Header>(0x94, 54),
            &raw mut request,
        )
    } < 0
    {
        return Err(Error::last_os_error().into());
    }
    if request.status < 0 {
        return Err(Error::from_raw_os_error(-request.status).into());
    }
    ensure!(request.status == 0, "内核比对时发现内容变化。");
    ensure!(
        (1..=length).contains(&request.shared),
        "内核未返回有效的共享长度。"
    );
    Ok(request.shared)
}
