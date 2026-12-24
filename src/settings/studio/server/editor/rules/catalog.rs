//! 同一份规则表决定可见工具、查询、设置和自定义输入的参数校验。
use super::GameVersion;
use anyhow::{Context as _, Result, ensure};

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Flag,
    Number(i32, i32),
    Custom,
}
use Kind::{Custom, Flag, Number};

const COUNT: Kind = Number(0, i32::MAX);
pub(super) const REGISTRY: GameVersion = GameVersion(1, 21, 11);
const SERVER_RULES: GameVersion = GameVersion(1, 21, 9);

/// 第一列是分组和图标的稳定标识，第二列是注册表引入前区分大小写的命令字面量。
/// 火焰蔓延开关与半径参数类型不同，分作互斥的两行，不将布尔值转换成距离。
const DEFINITIONS: &[(&str, &str, &str, Kind)] = &[
    ("keep_inventory", "keepInventory", "死亡保留物品", Flag),
    ("immediate_respawn", "doImmediateRespawn", "立即重生", Flag),
    ("show_death_messages", "showDeathMessages", "死亡消息", Flag),
    (
        "natural_health_regeneration",
        "naturalRegeneration",
        "自然恢复生命",
        Flag,
    ),
    ("pvp", "pvp", "玩家互相伤害", Flag),
    ("fall_damage", "fallDamage", "摔落伤害", Flag),
    ("fire_damage", "fireDamage", "火焰伤害", Flag),
    ("drowning_damage", "drowningDamage", "溺水伤害", Flag),
    ("freeze_damage", "freezeDamage", "冰冻伤害", Flag),
    (
        "forgive_dead_players",
        "forgiveDeadPlayers",
        "原谅死亡玩家",
        Flag,
    ),
    ("universal_anger", "universalAnger", "普遍愤怒", Flag),
    ("respawn_radius", "spawnRadius", "重生半径", COUNT),
    (
        "players_sleeping_percentage",
        "playersSleepingPercentage",
        "跳过夜晚所需玩家百分比",
        COUNT,
    ),
    ("advance_time", "doDaylightCycle", "昼夜更替", Flag),
    ("advance_weather", "doWeatherCycle", "天气变化", Flag),
    ("random_tick_speed", "randomTickSpeed", "随机刻速度", COUNT),
    (
        "fire_spread_radius_around_player",
        "",
        "玩家周围火焰蔓延半径",
        Number(-1, i32::MAX),
    ),
    (
        "max_snow_accumulation_height",
        "snowAccumulationHeight",
        "最大积雪层数",
        Number(0, 8),
    ),
    (
        "water_source_conversion",
        "waterSourceConversion",
        "水源再生",
        Flag,
    ),
    (
        "lava_source_conversion",
        "lavaSourceConversion",
        "熔岩源再生",
        Flag,
    ),
    ("spread_vines", "doVinesSpread", "藤蔓蔓延", Flag),
    ("mob_griefing", "mobGriefing", "生物破坏方块", Flag),
    ("mob_drops", "doMobLoot", "生物战利品", Flag),
    ("block_drops", "doTileDrops", "方块掉落", Flag),
    ("entity_drops", "doEntityDrops", "实体掉落", Flag),
    ("spawn_mobs", "doMobSpawning", "生成生物", Flag),
    ("spawn_monsters", "spawnMonsters", "生成怪物", Flag),
    ("spawn_phantoms", "doInsomnia", "生成幻翼", Flag),
    ("spawn_patrols", "doPatrolSpawning", "生成巡逻队", Flag),
    (
        "spawn_wandering_traders",
        "doTraderSpawning",
        "生成流浪商人",
        Flag,
    ),
    ("spawn_wardens", "doWardenSpawning", "生成监守者", Flag),
    ("raids", "disableRaids", "袭击", Flag),
    (
        "max_entity_cramming",
        "maxEntityCramming",
        "实体挤压上限",
        COUNT,
    ),
    ("limited_crafting", "doLimitedCrafting", "限制合成", Flag),
    (
        "reduced_debug_info",
        "reducedDebugInfo",
        "精简调试信息",
        Flag,
    ),
    (
        "show_advancement_messages",
        "announceAdvancements",
        "进度公告",
        Flag,
    ),
    (
        "send_command_feedback",
        "sendCommandFeedback",
        "命令反馈",
        Flag,
    ),
    (
        "command_blocks_work",
        "commandBlocksEnabled",
        "启用命令方块",
        Flag,
    ),
    (
        "command_block_output",
        "commandBlockOutput",
        "命令方块输出",
        Flag,
    ),
    (
        "log_admin_commands",
        "logAdminCommands",
        "记录管理员命令",
        Flag,
    ),
    (
        "max_block_modifications",
        "commandModificationBlockLimit",
        "命令修改方块上限",
        Number(1, i32::MAX),
    ),
    (
        "max_command_sequence_length",
        "maxCommandChainLength",
        "命令序列长度上限",
        COUNT,
    ),
    (
        "max_command_forks",
        "maxCommandForkCount",
        "命令分支上限",
        COUNT,
    ),
    (
        "elytra_movement_check",
        "disableElytraMovementCheck",
        "鞘翅移动检查",
        Flag,
    ),
    (
        "player_movement_check",
        "disablePlayerMovementCheck",
        "玩家移动检查",
        Flag,
    ),
    (
        "players_nether_portal_default_delay",
        "playersNetherPortalDefaultDelay",
        "非创造模式传送门等待刻数",
        COUNT,
    ),
    (
        "players_nether_portal_creative_delay",
        "playersNetherPortalCreativeDelay",
        "创造模式传送门等待刻数",
        COUNT,
    ),
    (
        "ender_pearls_vanish_on_death",
        "enderPearlsVanishOnDeath",
        "死亡后末影珍珠消失",
        Flag,
    ),
    (
        "spectators_generate_chunks",
        "spectatorsGenerateChunks",
        "旁观者生成区块",
        Flag,
    ),
    (
        "spawn_chunk_radius",
        "spawnChunkRadius",
        "出生区块半径",
        Number(0, 32),
    ),
    (
        "projectiles_can_break_blocks",
        "projectilesCanBreakBlocks",
        "弹射物破坏方块",
        Flag,
    ),
    (
        "block_explosion_drop_decay",
        "blockExplosionDropDecay",
        "方块爆炸掉落衰减",
        Flag,
    ),
    (
        "mob_explosion_drop_decay",
        "mobExplosionDropDecay",
        "生物爆炸掉落衰减",
        Flag,
    ),
    (
        "tnt_explosion_drop_decay",
        "tntExplosionDropDecay",
        "TNT爆炸掉落衰减",
        Flag,
    ),
    (
        "global_sound_events",
        "globalSoundEvents",
        "全局音效事件",
        Flag,
    ),
    ("fire_tick", "doFireTick", "火焰蔓延", Flag),
    (
        "allow_fire_ticks_away_from_player",
        "allowFireTicksAwayFromPlayer",
        "远离玩家时火焰蔓延",
        Flag,
    ),
    ("tnt_explodes", "tntExplodes", "TNT爆炸", Flag),
    ("locator_bar", "locatorBar", "玩家定位栏", Flag),
    (
        "spawner_blocks_work",
        "spawnerBlocksEnabled",
        "启用刷怪笼",
        Flag,
    ),
    (
        "allow_entering_nether_using_portals",
        "allowEnteringNetherUsingPortals",
        "允许通过传送门进入下界",
        Flag,
    ),
];

/// 按实际引入或移除规则的版本筛选，避免向 1.21.1 发送只存在于配置文件中的三项。
fn available(id: &str, version: GameVersion) -> bool {
    let since = match id {
        "raids" => GameVersion(1, 14, 3),
        "immediate_respawn"
        | "spawn_phantoms"
        | "spawn_patrols"
        | "spawn_wandering_traders"
        | "fall_damage"
        | "fire_damage"
        | "drowning_damage" => GameVersion(1, 15, 0),
        "forgive_dead_players" | "universal_anger" => GameVersion(1, 16, 0),
        "freeze_damage" | "players_sleeping_percentage" => GameVersion(1, 17, 0),
        "spawn_wardens" => GameVersion(1, 19, 0),
        "water_source_conversion"
        | "lava_source_conversion"
        | "max_snow_accumulation_height"
        | "block_explosion_drop_decay"
        | "mob_explosion_drop_decay"
        | "tnt_explosion_drop_decay"
        | "global_sound_events" => GameVersion(1, 19, 3),
        "spread_vines" | "max_block_modifications" => GameVersion(1, 19, 4),
        "max_command_forks"
        | "players_nether_portal_default_delay"
        | "players_nether_portal_creative_delay"
        | "projectiles_can_break_blocks"
        | "ender_pearls_vanish_on_death" => GameVersion(1, 20, 3),
        "spawn_chunk_radius" => return (GameVersion(1, 20, 5)..SERVER_RULES).contains(&version),
        "player_movement_check" => GameVersion(1, 21, 2),
        "tnt_explodes" => GameVersion(1, 21, 5),
        "locator_bar" => GameVersion(1, 21, 6),
        "pvp"
        | "spawn_monsters"
        | "command_blocks_work"
        | "spawner_blocks_work"
        | "allow_entering_nether_using_portals" => SERVER_RULES,
        "fire_tick" => return version < REGISTRY,
        "allow_fire_ticks_away_from_player" => {
            return (GameVersion(1, 21, 5)..REGISTRY).contains(&version);
        }
        "fire_spread_radius_around_player" => REGISTRY,
        _ => GameVersion(1, 13, 0),
    };
    version >= since
}

pub(super) struct Rule {
    pub id: &'static str,
    pub zh: &'static str,
    pub kind: Kind,
    pub key: String,
    pub inverted: bool,
}

/// 仅在版本变化时生成一次。未识别的核心可手动输入规则，不推测它支持哪套预设。
pub(super) fn catalog(version: Option<GameVersion>) -> Vec<Rule> {
    let mut rules = Vec::new();
    if let Some(version) = version {
        for &(id, literal, zh, kind) in DEFINITIONS {
            if !available(id, version) {
                continue;
            }
            let registry = version >= REGISTRY;
            let key = if registry {
                format!("minecraft:{id}")
            } else {
                literal.to_owned()
            };
            // 注册表引入前，除出生区块半径外，这些参数由 Brigadier 按有符号整数解析。
            let kind = match kind {
                Number(..) if !registry && id != "spawn_chunk_radius" => Number(i32::MIN, i32::MAX),
                other => other,
            };
            rules.push(Rule {
                id,
                zh,
                kind,
                key,
                inverted: !registry && literal.starts_with("disable"),
            });
        }
    }
    // 自定义入口始终在末尾，不为它构造虚假的命令名。
    rules.push(Rule {
        id: "",
        zh: "自定义规则",
        kind: Custom,
        key: String::new(),
        inverted: false,
    });
    rules
}

/// 保留模组字面量的大小写。新注册表要求小写路径，旧版允许驼峰式名称。
fn custom_kind(rules: &[Rule], version: Option<GameVersion>, name: &str) -> Result<Kind> {
    let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
    let registry = version.is_some_and(|v| v >= REGISTRY);
    let segment = |s: &str| {
        !matches!(s, "" | "." | "..")
            && s.bytes().all(|c| {
                c.is_ascii_lowercase()
                    || (!registry && c.is_ascii_uppercase())
                    || c.is_ascii_digit()
                    || matches!(c, b'_' | b'-' | b'.')
            })
    };
    ensure!(
        name.len() <= 160 && segment(namespace) && path.split('/').all(segment),
        "请输入有效的规则 ID。"
    );
    // 精确输入的字面量按原义发送，包括 disableRaids。注册表允许省略原版命名空间。
    if let Some(rule) = rules.iter().find(|rule| {
        rule.key == name || (registry && rule.key.strip_prefix("minecraft:") == Some(name))
    }) {
        return Ok(rule.kind);
    }
    // 拦截跨版本误用已知的原版键。显式指定的模组命名空间不受原版字典限制。
    if version.is_some()
        && namespace == "minecraft"
        && let Some(&(id, _, _, _)) = DEFINITIONS
            .iter()
            .find(|&&(id, literal, _, _)| path == id || path == literal)
    {
        if let Some(rule) = rules.iter().find(|r| r.id == id) {
            anyhow::bail!("当前版本请使用 {}。", rule.key);
        }
        anyhow::bail!("当前版本不支持此游戏规则。");
    }
    Ok(Custom)
}

/// 预设和自定义规则共用参数校验。查询只发送规则名，不附带编辑框中的草稿。
pub(super) fn command(
    rules: &[Rule],
    version: Option<GameVersion>,
    selected: usize,
    custom: &str,
    value: Option<&str>,
) -> Result<String> {
    let rule = &rules[selected];
    let (name, kind) = if matches!(rule.kind, Custom) {
        (custom, custom_kind(rules, version, custom)?)
    } else {
        (rule.key.as_str(), rule.kind)
    };
    let Some(raw) = value else {
        return Ok(format!("gamerule {name}"));
    };
    // 输入框比允许长度多留一位，粘贴超长数字时不能把截断的前缀当成完整值。
    ensure!(raw.len() <= 11, "规则值过长。");
    let value = if matches!(raw, "true" | "false") {
        ensure!(!matches!(kind, Number(..)), "该规则需要整数。");
        // 面板表达“开启袭击”等正向意图，只有旧版预设对应的禁用规则需要取反。
        match (rule.inverted, raw) {
            (true, "true") => "false",
            (true, "false") => "true",
            _ => raw,
        }
    } else {
        ensure!(!matches!(kind, Flag), "该规则只接受 true 或 false。");
        ensure!(
            raw.strip_prefix('-')
                .unwrap_or(raw)
                .bytes()
                .all(|c| c.is_ascii_digit()),
            "值只能是 true、false 或十进制整数。"
        );
        let number = raw.parse::<i32>().context("请输入有效的 32 位整数。")?;
        if let Number(min, max) = kind {
            ensure!((min..=max).contains(&number), "整数范围为 {min} 至 {max}。");
        }
        raw
    };
    Ok(format!("gamerule {name} {value}"))
}
