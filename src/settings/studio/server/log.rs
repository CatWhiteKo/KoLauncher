//! 独立服务端日志只在这里拆一次前缀。正文里的聊天、引述和命令输出不能再被拆成另一条日志。
use super::{GameVersion, OnceLock, room::Listener, rule_state::LiveRules};
use regex::Regex;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// 只保留本轮的两条生命周期证据。EULA 拒绝、端口冲突等也可能返回零，不能只看退出码。
#[derive(Default)]
pub(super) struct Lifecycle {
    ready: AtomicBool,
    stopped: AtomicBool,
    failed: AtomicBool,
}

impl Lifecycle {
    fn observe(&self, body: &str, shutdown: bool) {
        // 必须是独立的 INFO 正文，不能由玩家聊天、命令回显中的任意子串触发。
        static READY: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"^Done \([0-9]+(?:[.,][0-9]+)?s\)!(?: For help, type "help"(?: or "\?")?)?$"#)
                .expect("固定开服完成格式")
        });
        if !shutdown && READY.is_match(body) {
            self.ready.store(true, Ordering::Release);
        } else if matches!(body, "Stopping server" | "Stopping the server") {
            self.stopped.store(true, Ordering::Release);
        }
    }

    pub(super) fn clean(&self, success: bool, forced: bool, requested: bool) -> bool {
        // 支持控制台和其他管理员发起的正常停服；强制结束永远不产生自动快照。
        success && !forced && !self.failed.load(Ordering::Acquire) && self.ready.load(Ordering::Acquire)
            && (requested || self.stopped.load(Ordering::Acquire))
    }
}

#[cfg(test)]
pub(super) fn observe(
    raw: &str,
    version: &OnceLock<Option<GameVersion>>,
    rules: &LiveRules,
    room: &Listener,
) -> bool {
    observe_run(raw, version, rules, room, &Lifecycle::default())
}

pub(super) fn observe_run(
    raw: &str,
    version: &OnceLock<Option<GameVersion>>,
    rules: &LiveRules,
    room: &Listener,
    lifecycle: &Lifecycle,
) -> bool {
    // 识别目标都是短单行。超长、截断及跨行内容只保留在控制台，不从中搜索可信片段。
    if raw.len() > 1024 || raw.contains(['\r', '\n']) {
        return false;
    }
    static COLOR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*m").expect("固定终端配色格式"));
    let clean = COLOR.replace_all(raw, "");
    let line = clean.trim();
    // 部分核心捕获主线程异常后也会打印停服行并正常退出 JVM；明确的崩溃或保存失败优先。
    if line.contains("/ERROR]") || line.contains("/FATAL]") || line.contains(" ERROR]:") {
        static FAILURE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"^(?:(?:\[[^\]\r\n]{1,48}\]\s*)?\[Server (?:thread|Shutdown Thread)/(?:ERROR|FATAL)\](?:\s+\[[^\]\r\n]{1,128}\]|\s+\(Minecraft\))?:?|\[\d{2}:\d{2}:\d{2} ERROR\]:)\s+(?:Encountered an unexpected exception|This crash report has been saved to|Failed to save (?:chunk|level|world)|Couldn't save (?:chunk|level|world))"
            ).expect("固定服务端故障格式")
        });
        if FAILURE.is_match(line) {
            lifecycle.failed.store(true, Ordering::Release);
        }
    }
    // 跳过无关行。以下关键词只用于减小解析开销，不作为消息来源或正文匹配的依据。
    if !["Starting ", "Done (", "Stopping ", "Gamerule ", "游戏规则"]
        .iter()
        .any(|keyword| line.contains(keyword))
    {
        return false;
    }
    // 原版、Fabric 和 Forge 系列的时间、线程、级别、来源必须从行首连续匹配。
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
    // 简短的控制台时间格式及直接输出的正文可用于版本和规则，绝不能获得房源发布权限。
    static SHORT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\[[0-9]{2}:[0-9]{2}:[0-9]{2} INFO\]:\s+(.+)$")
            .expect("固定控制台时间格式")
    });
    let body = if let Some(fields) = LOG.captures(line) {
        let body = fields.get(2).expect("标准日志包含正文").as_str();
        let shutdown = &fields[1] == "Server Shutdown Thread";
        room.observe(body, shutdown);
        lifecycle.observe(body, shutdown);
        if shutdown {
            // 关服线程只能撤下房源，不得确定游戏版本或确认排队中的规则命令。
            return false;
        }
        body
    } else if let Some(fields) = SHORT.captures(line) {
        let body = fields.get(1).expect("简短日志包含正文").as_str();
        lifecycle.observe(body, false);
        body
    } else if !line.starts_with('[') {
        line
    } else {
        return false;
    };
    if version.get().is_none() && let Some(found) = GameVersion::startup(body) {
        let _ = version.set(found);
    }
    rules.observe(body)
}

#[cfg(test)]
#[test]
fn server_backup_requires_clean_shutdown() {
    let lifecycle = Lifecycle::default();
    let version = OnceLock::new();
    let rules = LiveRules::default();
    let room = Listener::default();
    let feed = |line| observe_run(line, &version, &rules, &room, &lifecycle);
    // 零退出码、启动前取消和仿冒的聊天消息都不是成功开服的证据。
    feed("[Server thread/INFO]: <Alex> Done (1.2s)!");
    assert!(!lifecycle.clean(true, false, true));
    feed("[Server thread/INFO]: Done (1.2s)! For help, type \"help\"");
    assert!(lifecycle.clean(true, false, true));
    assert!(!lifecycle.clean(true, false, false));
    feed("[Server Shutdown Thread/INFO]: Stopping server");
    assert!(lifecycle.clean(true, false, false));
    assert!(!lifecycle.clean(false, false, true));
    assert!(!lifecycle.clean(true, true, true));
    feed("[Server thread/ERROR]: Encountered an unexpected exception");
    assert!(!lifecycle.clean(true, false, true));
}

#[cfg(test)]
#[test]
fn server_regression_log_boundaries() {
    use super::rule_state::State;
    // 使用真实待确认的查询，伪造回显不能消费查询，也不能抢占只写一次的版本槽。
    let version = OnceLock::new();
    let rules = LiveRules::default();
    let room = Listener::default();
    let feed = |raw: &str| observe(raw, &version, &rules, &room);
    let (sender, _receiver) = std::sync::mpsc::sync_channel(4);
    assert_eq!(rules.read(&sender, "keepInventory"), State::Loading);
    let prefix = "\x1b[32m[12:34:56] [Server thread/INFO] (Minecraft)\x1b[0m";
    let startup = "Starting minecraft server version 1.21.1";
    let query = "Gamerule keepInventory is currently set to: true";
    for fake in [
        format!("{prefix} <Alex> {prefix}"),
        format!("{prefix} [CHAT]"),
        "[Server thread/INFO] [untrusted/Logger]:".into(),
        "[Server Shutdown Thread/INFO]:".into(),
        "[Render thread/INFO]:".into(),
    ] {
        assert!(!feed(&format!("{fake} {startup}")));
        assert!(!feed(&format!("{fake} {query}")));
    }
    assert!(!feed(&format!("{prefix} [Alex: {query}]")));
    assert!(version.get().is_none());
    assert_eq!(rules.read(&sender, "keepInventory"), State::Loading);
    // 真正的自动查询只消化一次。手动查询和管理员设置仍保留在原始控制台。
    assert!(!feed(&format!("{prefix} {startup}")));
    assert_eq!(version.get(), Some(&Some(GameVersion(1, 21, 1))));
    assert!(feed(&format!("{prefix} {query}\x1b[0m")));
    assert!(!feed(&format!("{prefix} {query}")));
    assert_eq!(rules.read(&sender, "keepInventory"), State::Flag(true));
    assert!(!feed(&format!("{prefix} [Alex: Gamerule keepInventory is now set to: false]")));
    assert_eq!(rules.read(&sender, "keepInventory"), State::Flag(false));
}
