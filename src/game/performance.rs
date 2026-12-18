//! 仅采样本次启动持有的进程。单调时钟消除系统时间调整的影响，首次采样只报告驻留内存。
use std::{
    process::Child,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Monitor {
    last: Option<Instant>,
    previous_cpu: Option<f64>,
}
impl Monitor {
    /// 外层空值表示尚未到采样期，内层空值表示系统读取失败，旧数值必须撤下。
    pub(super) fn tick(
        &mut self,
        child: &Child,
        now: Instant,
    ) -> Option<Option<(Option<f64>, u64)>> {
        let delta = self.last.map(|at| now.duration_since(at));
        if delta.is_some_and(|t| t < Duration::from_secs(1)) {
            return None;
        }
        self.last = Some(now);
        let Some((seconds, bytes)) = sample(child) else {
            self.previous_cpu = None;
            return Some(None);
        };
        // CPU 按启动器可用的逻辑核心总量折算，避免多线程游戏显示超过 100%。
        let cores = std::thread::available_parallelism().ok();
        let cpu = self.previous_cpu.replace(seconds).and_then(|old| {
            let ratio = (seconds - old) / delta?.as_secs_f64() / cores?.get() as f64;
            Some((ratio * 100.).clamp(0., 100.))
        });
        Some(Some((cpu, bytes)))
    }
}

#[cfg(windows)]
fn sample(child: &Child) -> Option<(f64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::GetProcessTimes,
        },
    };
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    let mut memory = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    memory.cb = size;
    // SAFETY: 两个调用仅读取 Child 借出的有效句柄，输出结构体的大小和生命周期覆盖同步调用。
    unsafe {
        if GetProcessTimes(
            child.as_raw_handle(),
            &mut start,
            &mut end,
            &mut kernel,
            &mut user,
        ) == 0
            || K32GetProcessMemoryInfo(child.as_raw_handle(), &mut memory, size) == 0
        {
            return None;
        }
    }
    // FILETIME 单位为 100ns，工作集已经按字节计量。
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Some((
        (ticks(kernel) + ticks(user)) as f64 / 1e7,
        memory.WorkingSetSize as u64,
    ))
}

#[cfg(target_os = "linux")]
fn sample(child: &Child) -> Option<(f64, u64)> {
    // 命令名允许包含空格和括号，从最后一个右括号之后的第 3 列读到第 24 列。
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", child.id())).ok()?;
    let mut parts = stat.rsplit_once(')')?.1.split_ascii_whitespace();
    let user = parts.nth(11)?.parse::<u64>().ok()?;
    let kernel = parts.next()?.parse::<u64>().ok()?;
    let rss = parts.nth(8)?.parse::<u64>().ok()?;
    // SAFETY: 只读取系统时钟频率和页大小，不传递用户指针。
    let (hz, page) = unsafe {
        (
            libc::sysconf(libc::_SC_CLK_TCK),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    (hz > 0 && page > 0).then(|| ((user + kernel) as f64 / hz as f64, rss * page as u64))
}

#[cfg(target_os = "macos")]
fn sample(child: &Child) -> Option<(f64, u64)> {
    let mut task = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = size_of::<libc::proc_taskinfo>() as i32;
    // SAFETY: 只在系统完整写满任务信息结构体后才读取相应的累计 CPU 时间与驻留字节数。
    unsafe {
        if libc::proc_pidinfo(
            child.id() as i32,
            libc::PROC_PIDTASKINFO,
            0,
            task.as_mut_ptr().cast(),
            size,
        ) != size
        {
            return None;
        }
        let t = task.assume_init();
        let mut base = std::mem::MaybeUninit::<libc::mach_timebase_info_data_t>::uninit();
        if libc::mach_timebase_info(base.as_mut_ptr()) != 0 {
            return None;
        }
        let base = base.assume_init();
        Some((
            (t.pti_total_user + t.pti_total_system) as f64 * base.numer as f64
                / base.denom as f64
                / 1e9,
            t.pti_resident_size,
        ))
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn sample(_: &Child) -> Option<(f64, u64)> {
    None
}
