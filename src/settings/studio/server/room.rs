//! 只根据独立服务端本轮启动的输出发布端口。这里不读配置、不发命令，也不尝试连接。
use regex::Regex;
use std::sync::{LazyLock, Mutex};

#[derive(Default)]
enum State {
    #[default]
    Waiting,
    // 打印监听地址时 Java 还没有绑定套接字，端口可能正被其他程序占用。
    Binding(u16),
    Ready(u16),
    // 启动证据缺失、冲突或已停服时封闭本轮识别，防止运行中玩家的输出补写或改写端口。
    Closed,
}

#[derive(Default)]
pub(super) struct Listener(Mutex<State>);

impl Listener {
    pub(super) fn port(&self) -> Option<u16> {
        match *self.0.lock().expect("服务端监听状态锁异常") {
            State::Ready(port) => Some(port),
            _ => None,
        }
    }

    pub(super) fn observe(&self, raw: &str) {
        // 快速跳过模组输出。只在副本中去掉终端配色，拒绝截断行和带任意前导正文的消息。
        if raw.len() > 1024
            || !(raw.contains("Starting Minecraft server on ")
                || raw.contains("Done (")
                || raw.contains("Stopping server")
                || raw.contains("Stopping the server"))
        {
            return;
        }
        static COLOR: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*m").expect("固定终端配色格式"));
        let line = COLOR.replace_all(raw, "");
        // 原版及 Fabric 可省略来源，Forge 系列可能显示短名或完整类名。
        // 从行首连续验证时间、线程、级别和来源，不能在聊天、命令反馈或其他日志内重新找前缀。
        static LOG: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"(?x) ^
                (?:\[[0-9\p{L}.,\x20/-]{0,24}[0-9]{2}:[0-9]{2}:[0-9]{2}(?:[.,][0-9]+)?\]\s*)?
                \[(Server\x20thread|Server\x20Shutdown\x20Thread)/INFO\]
                (?:\s+\[(?:minecraft(?:/(?:DedicatedServer|MinecraftServer))?
                    |net\.minecraft\.server\.(?:dedicated\.DedicatedServer|MinecraftServer)/?)\]
                    |\s+\(Minecraft\))?
                :?\s+(.+)$",
            )
            .expect("固定服务端日志前缀")
        });
        let Some(fields) = LOG.captures(line.trim()) else {
            return;
        };
        let body = &fields[2];
        // 其他管理员关服时没有本地 stop 请求，必须在进程保存世界期间就停止提供房源。
        if matches!(body, "Stopping server" | "Stopping the server") {
            *self.0.lock().expect("服务端监听状态锁异常") = State::Closed;
            return;
        }
        if &fields[1] != "Server thread" {
            return;
        }

        // 只允许标准的游戏监听地址行和同一轮启动完成行。查询、RCON、语音、管理端口均不参与。
        static DONE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r#"^Done \([0-9]+(?:[.,][0-9]+)?s\)!(?: For help, type "help"(?: or "\?")?)?$"#,
            )
            .expect("固定服务端启动完成格式")
        });
        let mut state = self.0.lock().expect("服务端监听状态锁异常");
        if matches!(*state, State::Ready(_) | State::Closed) {
            return;
        }
        if let Some(address) = body.strip_prefix("Starting Minecraft server on ") {
            *state = match (&*state, local_port(address)) {
                (State::Waiting, Some(port)) => State::Binding(port),
                (State::Binding(old), Some(port)) if *old == port => State::Binding(port),
                _ => State::Closed,
            };
        } else if DONE.is_match(body) {
            *state = match *state {
                State::Binding(port) => State::Ready(port),
                _ => State::Closed,
            };
        }
    }
}

fn local_port(address: &str) -> Option<u16> {
    // 接口只传端口。仅绑定指定网卡的服务器不一定能通过回环访问，同号回环端口可能属于其他服务。
    let (host, digits) = address.rsplit_once(':')?;
    if !matches!(host, "*" | "0.0.0.0" | "127.0.0.1" | "localhost") {
        return None;
    }
    // 端口 0 表示请求系统分配，不能把分配前打印的值提供给联机页。
    if digits.len() > 5 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u16>().ok().filter(|&port| port != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_only_after_startup_and_never_retarget() {
        // 非 IPv4 回环可达的绑定、占位端口和带额外正文的地址都不能用于转发。
        for address in [
            "192.168.1.2:25565",
            "[::1]:25565",
            "*:0",
            "*:65536",
            "*:123 abc",
        ] {
            assert_eq!(local_port(address), None);
        }
        assert_eq!(local_port("0.0.0.0:25565"), Some(25565));
        for prefix in [
            "[12:34:56] [Server thread/INFO]:",
            "\x1b[32m[12:34:56] [Server thread/INFO] [minecraft/DedicatedServer]:\x1b[0m",
            "[23Dec2026 12:34:56.123] [Server thread/INFO] [net.minecraft.server.dedicated.DedicatedServer/]:",
            "[12:34:56] [Server thread/INFO] (Minecraft)",
        ] {
            let room = Listener::default();
            let start = format!("{prefix} Starting Minecraft server on *:25570");
            let done = format!("{prefix} Done (2.425s)! For help, type \"help\"");
            // 包含完整伪造前缀的聊天不能抢先登记，绑定未完成时也不能暴露端口。
            room.observe(&format!(
                "{prefix} <Alex> {prefix} Starting Minecraft server on *:80"
            ));
            room.observe(&start);
            room.observe(&format!("{prefix} [CHAT] {done}"));
            assert_eq!(room.port(), None);
            room.observe(&done);
            room.observe(&format!("{prefix} Starting Minecraft server on *:80"));
            assert_eq!(room.port(), Some(25570));
            // 外部停服后，迟到的管道输出不能重新发布旧房源。
            room.observe("[Server thread/INFO] [minecraft/MinecraftServer]: Stopping server");
            room.observe(&start);
            room.observe(&done);
            assert_eq!(room.port(), None);
        }
    }
}
