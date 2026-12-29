//! 规则回显属于一次服务端进程。只认服务端确认的值，页面筛选和控制台日志容量不参与同步。
use super::{Duration, HashMap, Instant, Result, SyncSender, enqueue};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Flag(bool),
    Number(i32),
    Loading,
    Unknown,
}

impl State {
    /// 来自存档和命令回显的值使用完全相同的类型判断。只接受完整的布尔值或 32 位整数。
    pub(super) fn parse(raw: &str) -> Self {
        match raw {
            "true" => Self::Flag(true),
            "false" => Self::Flag(false),
            _ => raw.parse().map_or(Self::Unknown, Self::Number),
        }
    }
}

/// 标准控制台、NeoForge 和管理员操作广播最终都以同一条翻译消息为正文。
/// 从正文开头匹配，拒绝玩家聊天中引用的命令结果，避免用关键词搜索错认状态。
fn feedback(body: &str) -> Option<(&str, State, bool)> {
    // 管理员设置广播只接受单层 [玩家名: 结果]。聊天标记、嵌套前缀及广播中的查询均不可信。
    let broadcast = body.starts_with('[');
    let body = if broadcast {
        let (player, message) = body.strip_prefix('[')?.strip_suffix(']')?.split_once(": ")?;
        if !(1..=16).contains(&player.len())
            || player.eq_ignore_ascii_case("chat")
            || !player.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return None;
        }
        message
    } else {
        body
    };
    let (name, value, query) = if let Some(message) = body.strip_prefix("Gamerule ") {
        if let Some((key, value)) = message.split_once(" is currently set to: ") {
            (key, value, true)
        } else {
            let (key, value) = message.split_once(" is now set to: ")?;
            (key, value, false)
        }
    } else if let Some(message) = body.strip_prefix("游戏规则") {
        let (key, value) = message.split_once("目前为：")?;
        (key, value, true)
    } else {
        let (key, value) = body.strip_prefix("已将游戏规则")?.split_once("设为")?;
        (key, value, false)
    };
    let value = State::parse(value.trim());
    (value != State::Unknown && !(query && broadcast)).then_some((name.trim(), value, query))
}

/// 原版规则在回显中可能省略默认命名空间。其他命名空间和驼峰大小写必须保持原样。
pub(super) fn canonical(key: &str) -> &str {
    key.strip_prefix("minecraft:").unwrap_or(key)
}

#[derive(Default)]
struct Reading {
    confirmed: Option<(State, Instant)>,
    query: Option<Instant>,
    writing: Option<Instant>,
}

#[derive(Default)]
struct Cache {
    items: HashMap<String, Reading>,
    batch: Option<Instant>,
    sent: usize,
}

#[derive(Default)]
pub(super) struct LiveRules(Mutex<Cache>);

impl LiveRules {
    /// 仅拦下由面板发起的自动查询回显。手动查询和所有设置反馈照常进入日志。
    pub(super) fn observe(&self, line: &str) -> bool {
        let Some((key, value, query)) = feedback(line) else {
            return false;
        };
        let mut cache = self.0.lock().expect("游戏规则缓存锁异常");
        let Some(item) = cache.items.get_mut(canonical(key)) else {
            return false;
        };
        let automatic = query
            && item
                .query
                .take()
                .is_some_and(|time| time.elapsed() < Duration::from_secs(8));
        // 旧查询可能先于写命令排队、晚于用户点击到达，不能用它覆盖等候中的设置。
        if !query || item.writing.is_none() {
            item.confirmed = Some((value, Instant::now()));
            item.writing = None;
        }
        automatic
    }

    /// 每次只为看得见的规则补齐缺失或过期的值。一次翻页最多每 200 毫秒发四条，
    /// 让交互命令和停服仍有队列空间；切走页面就没有定时查询任务。
    pub(super) fn read(&self, tx: &SyncSender<String>, key: &str) -> State {
        let mut cache = self.0.lock().expect("游戏规则缓存锁异常");
        let now = Instant::now();
        if cache
            .batch
            .is_none_or(|time| time.elapsed() >= Duration::from_millis(200))
        {
            cache.batch = Some(now);
            cache.sent = 0;
        }
        let id = canonical(key);
        if let Some(item) = cache.items.get_mut(id) {
            // 设置回显丢失时自动发一次只读查询，绝不重发写命令。
            if let Some(time) = item.writing {
                if time.elapsed() < Duration::from_secs(1) {
                    return State::Loading;
                }
                item.writing = None;
                item.query = None;
            }
            if let Some((value, time)) = item.confirmed
                && time.elapsed() < Duration::from_secs(60)
            {
                return value;
            }
            if let Some(time) = item.query {
                // 没有响应时显示未知，延迟重试，避免持续向不支持该规则的核心发送命令。
                if time.elapsed() < Duration::from_secs(8) {
                    return item.confirmed.map_or(State::Loading, |(v, _)| v);
                }
                if time.elapsed() < Duration::from_secs(60) {
                    return State::Unknown;
                }
            }
        }
        if cache.sent >= 4 {
            return cache
                .items
                .get(id)
                .and_then(|item| item.confirmed)
                .map_or(State::Loading, |(v, _)| v);
        }
        // 自动查询遇到背压留待下帧；管道断开不能继续假装正在加载。
        match tx.try_send(format!("gamerule {key}")) {
            Err(std::sync::mpsc::TrySendError::Full(_)) => return State::Loading,
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => return State::Unknown,
            Ok(()) => cache.sent += 1,
        }
        let item = cache.items.entry(id.to_owned()).or_default();
        item.query = Some(now);
        // 周期刷新时暂时保持已确认值，避免编辑中的控件被等待图标替换。
        item.confirmed.map_or(State::Loading, |(value, _)| value)
    }

    /// 入队和标记等待在同一把锁内完成，防止快速回显先于写入标记到达。
    pub(super) fn set(&self, tx: &SyncSender<String>, key: &str, command: String) -> Result<()> {
        let mut cache = self.0.lock().expect("游戏规则缓存锁异常");
        enqueue(tx, command)?;
        let item = cache.items.entry(canonical(key).to_owned()).or_default();
        item.confirmed = None;
        item.writing = Some(Instant::now());
        Ok(())
    }
}
