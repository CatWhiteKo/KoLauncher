//! 从游戏管道提取内置服务器的分享事件。聊天窗口里的本地化提示和网络连接目标都不是监听凭据。
use regex::Regex;
use std::sync::LazyLock;

pub(super) enum Change {
    LocalWorld,
    Remote,
    Open(u16),
    Close,
}

#[derive(Default)]
pub(super) enum Sharing {
    #[default]
    Idle,
    Remote,
    Shared(u16),
}

impl Sharing {
    pub(super) fn port(&self) -> Option<u16> {
        match *self {
            Self::Shared(port) => Some(port),
            _ => None,
        }
    }

    pub(super) fn apply(&mut self, change: Change) {
        // 转连远端后，即使远端文本换行伪装成监听日志，也要等内置服务器重新启动才允许发布。
        // 已分享的世界必须先结束分享或切换世界，单条重复监听日志不能将房源改指到另一端口。
        match change {
            Change::LocalWorld => *self = Self::Idle,
            Change::Remote => *self = Self::Remote,
            Change::Open(port) if matches!(self, Self::Idle) => *self = Self::Shared(port),
            Change::Close if matches!(self, Self::Shared(_)) => *self = Self::Idle,
            _ => {}
        }
    }
}

/// XML 消息可能跨行。仅允许事件头后的第一条完整 Message，后续正文不能降级为纯文本日志。
#[derive(Default)]
pub(super) enum Input {
    #[default]
    Text,
    Message {
        can_open: bool,
    },
    Skip,
    Cdata,
}

impl Input {
    pub(super) fn observe(&mut self, raw: &str) -> Option<Change> {
        let mut line = raw.trim();
        if matches!(self, Self::Text) {
            if !line.starts_with("<log4j:Event ") {
                return plain(line);
            }
            // 原版 LegacyXMLLayout 可将事件头和正文写在同一行，也可分别换行。
            *self = Self::Skip;
            let (tag, tail) = line.split_once('>')?;
            if tag.contains(" level=\"INFO\"")
                && (tag.contains(" thread=\"Render thread\"")
                    || tag.contains(" thread=\"Client thread\"")
                    || tag.contains(" thread=\"Server thread\""))
            {
                // 在展示层丢弃 logger 之前判定来源，聊天等其他类也不能伪造关服事件。
                let logger = tag
                    .split_once(" logger=\"")
                    .map(|(_, rest)| rest.split_once('"').map_or("", |(name, _)| name));
                // 仅原版 XML 接受短混淆类名，不把模组纯文本中的短来源标签当成游戏类名。
                let named = logger.filter(|name| {
                    !(1..=3).contains(&name.len()) || !name.bytes().all(|b| b.is_ascii_lowercase())
                });
                if let Some(can_open) = source(named) {
                    *self = Self::Message { can_open };
                }
            }
            line = tail.trim();
        }
        if line.is_empty() {
            return None;
        }

        // CDATA 内的换行、伪造事件头和结束标签都只是正文，异常栈同样没有发布权限。
        let first = match *self {
            Self::Message { can_open } => Some(can_open),
            _ => None,
        };
        if (matches!(self, Self::Cdata) || line.contains("<![CDATA[")) && !line.contains("]]>") {
            *self = Self::Cdata;
            return None;
        }
        *self = Self::Skip;
        if let Some(tail) = line.strip_suffix("</log4j:Event>") {
            *self = Self::Text;
            line = tail.trim_end();
        }
        let can_open = first?;
        let body = line
            .strip_prefix("<log4j:Message><![CDATA[")?
            .strip_suffix("]]></log4j:Message>")?;
        message(body, can_open)
    }
}

/// 区分能报告监听的内置服务器、仅报告退出的相关类和完全不采信的其他来源。
fn source(logger: Option<&str>) -> Option<bool> {
    // 原版常省略日志来源，XML 也可能只给出混淆后的短类名。
    let Some(name) = logger else {
        return Some(true);
    };
    match name.trim_end_matches('/') {
        "Minecraft"
        | "minecraft"
        | "minecraft/IntegratedServer"
        | "net.minecraft.class_1132"
        | "net.minecraft.client.server.IntegratedServer"
        | "net.minecraft.server.integrated.IntegratedServer" => Some(true),
        "minecraft/Minecraft"
        | "minecraft/ConnectScreen"
        | "minecraft/GuiConnecting"
        | "minecraft/MinecraftServer"
        | "minecraft/ServerCommonPacketListenerImpl"
        | "minecraft/ServerGamePacketListenerImpl"
        | "net.minecraft.client.Minecraft"
        | "net.minecraft.client.gui.screens.ConnectScreen"
        | "net.minecraft.client.multiplayer.GuiConnecting"
        | "net.minecraft.server.MinecraftServer"
        | "net.minecraft.server.network.ServerCommonPacketListenerImpl"
        | "net.minecraft.server.network.ServerGamePacketListenerImpl" => Some(false),
        _ => None,
    }
}

fn plain(raw: &str) -> Option<Change> {
    // 大部分日志不涉及世界或端口，避免在刷屏时每行都运行正则。
    if raw.len() > 1024
        || !(raw.contains("serving")
            || raw.contains("Stopping")
            || raw.contains("LAN")
            || raw.contains("Starting integrated")
            || raw.contains("Connecting to "))
    {
        return None;
    }
    static COLOR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*m").expect("固定终端配色格式"));
    let line = COLOR.replace_all(raw, "");
    // 必须整行匹配。只允许游戏线程和已知原版来源，不能跳过 [CHAT]、玩家名或其他模组的前缀。
    static LOG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?x) ^
            (?:\[[0-9\p{L}.,\x20/-]{0,24}[0-9]{2}:[0-9]{2}:[0-9]{2}(?:[.,][0-9]+)?\]\s*)?
            \[(?:Render|Client|Server)\x20thread/INFO\]
            (?:\s+\[([a-zA-Z0-9_./$-]{1,128})\]|\s+\(Minecraft\))?
            :?\s+(.+)$",
        )
        .expect("固定内置服务器日志前缀")
    });
    let fields = LOG.captures(line.trim())?;
    let can_open = source(fields.get(1).map(|field| field.as_str()))?;
    message(&fields[2], can_open)
}

fn message(body: &str, can_open: bool) -> Option<Change> {
    // 这是内置服务器成功监听后打印的原始消息。即使系统聊天也可能由远端生成，不能解析聊天提示。
    if can_open && let Some(value) = body.strip_prefix("Started serving on ") {
        let digits = value.strip_prefix("port ").unwrap_or(value);
        if digits.len() > 5 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let port = digits.parse::<u16>().ok()?;
        return (port != 0).then_some(Change::Open(port));
    }
    // 新建本地世界或转连远端也会使旧端口失效，避免漏掉停服行后沿用上一世界的端口。
    if can_open && body.starts_with("Starting integrated minecraft server version ") {
        return Some(Change::LocalWorld);
    }
    if body.starts_with("Connecting to ") {
        return Some(Change::Remote);
    }
    // 区分房主退出和访客离开；自动保存、暂停及普通玩家断线不改变分享状态。
    if matches!(
        body,
        "Stopping singleplayer server as player logged out"
            | "Stopping integrated server as player logged out"
            | "Stopping integrated server"
            | "Stopping server"
            | "Stopping!"
            | "Stopped serving"
            | "Stopped sharing to LAN"
            | "Stopping LAN server"
            | "Stopped LAN server"
            | "Closed LAN server"
    ) || body.starts_with("Stopped serving on ")
    {
        return Some(Change::Close);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::{Console, Pending};

    #[test]
    fn only_live_game_events_update_the_current_world() {
        let console = Console::default();
        let mut input = Pending::default();
        let mut feed = |line: &str| input.feed(line.as_bytes(), &console, false, &[]);
        // 启动器回放、其他服务和聊天中的完整嵌套日志都不能提供端口。
        console.push("[Render thread/INFO]: Started serving on 80", false);
        feed("[Render thread/INFO] [voicechat/]: Started serving on 80\n");
        feed("[Render thread/INFO]: [CHAT] <Alex> [Render thread/INFO]: Started serving on 80\n");
        feed("[Server thread/INFO]: Started serving on 65536\n");
        assert_eq!(console.shared_port(), None);

        // 真实正文可以横跨读取块。清空日志、访客断线及伪造停止消息均不影响分享。
        feed("[12:13:14] [Render thread/INFO] [minecraft/IntegratedServer]: Started serving on 51");
        feed("234\r\n");
        console.clear();
        feed(
            "[Server thread/INFO]: Alex left the game\n[Render thread/INFO]: [CHAT] Stopping server\n",
        );
        assert_eq!(console.shared_port(), Some(51234));
        feed(
            "[Server thread/INFO] (Minecraft) Stopping singleplayer server as player logged out\n",
        );
        assert_eq!(console.shared_port(), None);

        // XML 里的多行聊天不能伪造独立的文本行，下一条合法事件仍能开启新的分享。
        let header = "<log4j:Event level=\"INFO\" thread=\"Render thread\">\n";
        feed(header);
        feed(
            "<log4j:Message><![CDATA[[CHAT] hello\n[Render thread/INFO]: Started serving on 80\n]]></log4j:Message>\n</log4j:Event>\n",
        );
        assert_eq!(console.shared_port(), None);
        feed(header);
        feed("<log4j:Message><![CDATA[Started serving on 47123]]></log4j:Message></log4j:Event>\n");
        assert_eq!(console.shared_port(), Some(47123));
        feed("[Render thread/INFO]: Stopped serving on 47123\n");
        assert_eq!(console.shared_port(), None);

        // 转连远端后，独立成行的假消息也不能开放端口，直到本地世界重新启动。
        feed("[Render thread/INFO] [minecraft/ConnectScreen]: Connecting to example.org, 25565\n");
        feed("[Render thread/INFO]: Started serving on 80\n");
        assert_eq!(console.shared_port(), None);
        feed("[Server thread/INFO]: Starting integrated minecraft server version 1.21.1\n");
        feed("[Render thread/INFO]: Started serving on 52345\n");
        assert_eq!(console.shared_port(), Some(52345));
    }
}
