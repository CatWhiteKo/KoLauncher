//! 独立服务端日志只在这里拆一次前缀。正文里的聊天、引述和命令输出不能再被拆成另一条日志。
use super::{GameVersion, OnceLock, room::Listener, rule_state::LiveRules};
use regex::Regex;
use std::sync::LazyLock;

pub(super) fn observe(
    raw: &str,
    version: &OnceLock<Option<GameVersion>>,
    rules: &LiveRules,
    room: &Listener,
) -> bool {
    // 识别目标都是短单行。超长、截断及跨行内容只保留在控制台，不从中搜索可信片段。
    if raw.len() > 1024 || raw.contains(['\r', '\n']) {
        return false;
    }
    static COLOR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*m").expect("固定终端配色格式"));
    let clean = COLOR.replace_all(raw, "");
    let line = clean.trim();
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
        if shutdown {
            // 关服线程只能撤下房源，不得确定游戏版本或确认排队中的规则命令。
            return false;
        }
        body
    } else if let Some(fields) = SHORT.captures(line) {
        fields.get(1).expect("简短日志包含正文").as_str()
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
