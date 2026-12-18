//! 仅在本机按退出日、实例和实际游戏版本累计。避免记录玩家名、服务器、退出命令或逐次时间戳。
use super::*;
use jiff::civil::Date;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub look: crate::design::theme::Look,
    pub paused: bool,
    // 日期作为首层键，按月查询不需要遍历更早的历史。
    pub days: BTreeMap<String, BTreeMap<String, BTreeMap<String, Totals>>>,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub(crate) struct Totals {
    pub seconds: u64,
    pub starts: u64,
    pub crashes: u64,
}
impl Totals {
    // 磁盘数据也经过饱和运算，异常大计数不会绕回零。
    pub fn merge(&mut self, other: Self) {
        self.seconds = self.seconds.saturating_add(other.seconds);
        self.starts = self.starts.saturating_add(other.starts);
        self.crashes = self.crashes.saturating_add(other.crashes);
    }
}
impl Preferences {
    pub(super) fn add(&mut self, item: &Instance, day: String, seconds: u64, crashed: bool) {
        // 以稳定 UUID 关联改名后的实例。不同客户端版本分别累计，秒数为零也算一次实际进程。
        let count = self
            .days
            .entry(day)
            .or_default()
            .entry(item.uuid.clone())
            .or_default()
            .entry(item.version.clone())
            .or_default();
        count.merge(Totals {
            seconds,
            starts: 1,
            crashes: u64::from(crashed),
        });
    }
}
impl Library {
    pub(crate) fn activity(&self) -> &Preferences {
        &self.config.activity
    }
    pub(crate) fn change_activity(&mut self, change: impl FnOnce(&mut Preferences)) -> Result<()> {
        // 通过现有磁盘变更检查和原子写入提交，不覆盖同时发生的其他设置修改。
        self.edit(|c| change(&mut c.activity))
    }
}

/// 使用操作系统当天的日期，不把 UTC 零点当作本地换日，也不依赖在线时区库。
#[cfg(windows)]
pub(crate) fn today() -> Result<Date> {
    let mut local = windows_sys::Win32::Foundation::SYSTEMTIME::default();
    // SAFETY: local 是调用期间有效的独占输出缓冲区。
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut local) };
    Ok(Date::new(
        local.wYear as i16,
        local.wMonth as i8,
        local.wDay as i8,
    )?)
}
#[cfg(unix)]
pub(crate) fn today() -> Result<Date> {
    let timestamp = jiff::Timestamp::now().as_second() as libc::time_t;
    let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: 使用线程安全的系统接口，成功后才读取已初始化的日期。
    let data = unsafe { libc::localtime_r(&timestamp, local.as_mut_ptr()).as_ref() }
        .context("无法读取本地日期。")?;
    Ok(Date::new(
        (data.tm_year + 1900) as i16,
        (data.tm_mon + 1) as i8,
        data.tm_mday as i8,
    )?)
}
