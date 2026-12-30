//! 只统计明确的首轮事件，不把渲染器初始化或窗口出现当成主菜单加载完成。
use super::{Instant, LazyLock, Regex};
use crate::library::activity::GameMarks;

pub(super) enum Event {
    Resources,
    Menu,
    Local,
    Remote,
    LocalLogin,
    ClientJoin,
    Leave,
}

pub(super) struct Clock {
    started: Instant,
    pub marks: GameMarks,
    // 只统计第一次尝试。中途断线或切换世界不能把第二次的成功套到第一次连接上。
    closed: bool,
}

impl Clock {
    pub fn new(started: Instant) -> Self {
        Self {
            started,
            marks: GameMarks::default(),
            closed: false,
        }
    }

    /// 只对未得到终点的有效样本解析日志。首轮结束后所有游戏输出直接跳过。
    pub fn observe(&mut self, line: &str) {
        if !self.closed
            && let Some(mark) = event(line)
        {
            self.record(mark, Instant::now());
        }
    }

    fn record(&mut self, event: Event, now: Instant) {
        if self.closed {
            return;
        }
        let ms = now.saturating_duration_since(self.started).as_millis() as u64;
        let pending = self.marks.local.or(self.marks.remote).is_some();
        match event {
            Event::Resources if !pending => {
                self.marks.resources.get_or_insert(ms);
            }
            Event::Menu if !pending => {
                self.marks.menu.get_or_insert(ms);
            }
            Event::Local if !pending => self.marks.local = Some(ms),
            Event::Remote if !pending => self.marks.remote = Some(ms),
            Event::LocalLogin if self.marks.local.is_some() => {
                self.marks.joined = Some(ms);
                self.closed = true;
            }
            Event::ClientJoin if pending => {
                self.marks.joined = Some(ms);
                self.closed = true;
            }
            Event::Leave | Event::Menu | Event::Local | Event::Remote if pending => {
                self.closed = true;
            }
            _ => {}
        }
    }
}

/// 先用低开销的关键词过滤，再校验整行的级别、线程和可选来源。普通日志不分配副本。
pub(super) fn event(line: &str) -> Option<Event> {
    if line.len() > 8192 || line.contains("[CHAT]") || !line.contains("thread/INFO]") {
        return None;
    }
    if ![
        "Reloading ResourceManager",
        "main menu",
        "TitleScreen",
        "Starting integrated",
        "Connecting to ",
        "logged in with entity id",
        "Joined world",
        "Stopping server",
        "Disconnected",
        "lost connection",
        "Failed to connect",
        " advancements",
    ]
    .iter()
    .any(|needle| line.contains(needle))
    {
        return None;
    }
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?x)^\s*(?:\[[0-9\p{L}.,\x20/-]{0,24}[0-9]{2}:[0-9]{2}:[0-9]{2}(?:[.,][0-9]+)?\]\s*)?
            \[(Render|Client|Server)\x20thread/INFO\]
            (?:\s+\[(?:minecraft/|net\.minecraft\.)[a-zA-Z0-9_.$/-]{1,128}\]|\s+\(Minecraft\))?
            :?\s+(.+)$",
        )
        .expect("固定的游戏阶段日志前缀")
    });
    let fields = PREFIX.captures(line)?;
    let message = fields.get(2)?.as_str();
    if &fields[1] == "Server" {
        if message.starts_with("Starting integrated minecraft server version ") {
            return Some(Event::Local);
        }
        // 单人首次登入由内置服务器确认。只认服务端的实体登记行，不把聊天中的加入提示算作就绪。
        if message.contains("] logged in with entity id ") && message.contains(" at (") {
            return Some(Event::LocalLogin);
        }
        return (message == "Stopping server" || message.contains(" lost connection:"))
            .then_some(Event::Leave);
    }
    if message.starts_with("Reloading ResourceManager:") {
        Some(Event::Resources)
    } else if matches!(
        message,
        "Opening main menu"
            | "Displaying main menu"
            | "Reached main menu"
            | "Opening screen: net.minecraft.client.gui.screens.TitleScreen"
            | "Screen: TitleScreen"
    ) {
        Some(Event::Menu)
    } else if message.starts_with("Connecting to ") {
        Some(Event::Remote)
    } else if message == "Joined world"
        || message.starts_with("Joined world: ")
        || message
            .strip_prefix("Loaded ")
            .and_then(|tail| tail.strip_suffix(" advancements"))
            .is_some_and(|count| count.parse::<u32>().is_ok())
    {
        // 客户端收到首份进度数据才认定已进入。仅有“正在加入”的消息不算完成。
        Some(Event::ClientJoin)
    } else if message.starts_with("Disconnected") || message.starts_with("Failed to connect") {
        Some(Event::Leave)
    } else {
        None
    }
}

#[test]
fn first_game_milestones_ignore_chat_and_reconnections() {
    use std::time::Duration;
    let now = Instant::now();
    let mut clock = Clock::new(now);
    for (ms, text) in [
        (
            1,
            "[Render thread/INFO]: [CHAT] Connecting to example.org, 25565",
        ),
        (
            2,
            "[12:00:00] [Render thread/INFO]: Reloading ResourceManager: vanilla",
        ),
        (3, "[Render thread/INFO] Displaying main menu"),
        (
            4,
            "[Server thread/INFO] [minecraft/IntegratedServer]: Starting integrated minecraft server version 1.21.1",
        ),
        (
            5,
            "[Server thread/INFO] Player[local:E:1] logged in with entity id 12 at (1, 2, 3)",
        ),
        (6, "[Render thread/INFO] Connecting to example.org, 25565"),
    ] {
        if let Some(mark) = event(text) {
            clock.record(mark, now + Duration::from_millis(ms));
        }
    }
    assert_eq!(
        clock.marks,
        GameMarks {
            resources: Some(2),
            menu: Some(3),
            local: Some(4),
            joined: Some(5),
            remote: None,
        }
    );
    // 重连成功不能把第一次未确认的进世界时间伪造为重连时间。
    let mut clock = Clock::new(now);
    clock.record(Event::Remote, now);
    clock.record(Event::Leave, now);
    clock.record(Event::ClientJoin, now);
    assert_eq!(clock.marks.joined, None);
    let mut remote = Clock::new(now);
    remote.observe("[Render thread/INFO]: Loaded 48 advancements");
    remote.observe("[Render thread/INFO]: Connecting to example.org, 25565");
    remote.observe("[Render thread/INFO]: Joining world: server");
    assert_eq!(remote.marks.joined, None);
    remote.observe("[Render thread/INFO]: Loaded 48 advancements");
    assert!(remote.marks.joined.is_some());
}
