//! 用同一张白名单驱动来源提取、字段展示和最终写入，避免预览之外的内容进入实例。
use super::t;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Group {
    Control,
    Video,
    Sound,
    Interface,
    Keys,
    ModKeys,
}

impl Group {
    /// 模组键位单列，方便玩家在跨整合包提取时只选择原版键位。
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Control => t("操作", "Controls"),
            Self::Video => t("视频", "Video"),
            Self::Sound => t("声音", "Sound"),
            Self::Interface => t("界面与辅助功能", "Interface & accessibility"),
            Self::Keys => t("原版键位", "Vanilla keys"),
            Self::ModKeys => t("模组键位", "Mod keys"),
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Toggle,
    Number,
    Language,
    Binding,
}

#[derive(Clone, Copy)]
pub(super) struct Field<'a> {
    pub group: Group,
    pub title: &'a str,
    kind: Kind,
}

/// 不使用前缀通配声音或画面字段，设备路径、服务器、版本和资源包都不属于可继承偏好。
pub(super) fn field(key: &str) -> Option<Field<'_>> {
    use Group::*;
    use Kind::*;
    let (group, title, kind) = match key {
        "mouseSensitivity" => (Control, "鼠标灵敏度", Number),
        "mouseWheelSensitivity" => (Control, "滚轮灵敏度", Number),
        "invertYMouse" => (Control, "反转鼠标纵轴", Toggle),
        "rawMouseInput" => (Control, "原始鼠标输入", Toggle),
        "discrete_mouse_scroll" => (Control, "离散滚动", Toggle),
        "autoJump" => (Control, "自动跳跃", Toggle),
        "toggleCrouch" => (Control, "切换潜行", Toggle),
        "toggleSprint" => (Control, "切换疾跑", Toggle),
        "touchscreen" => (Control, "触摸屏模式", Toggle),
        "renderDistance" => (Video, "渲染距离", Number),
        "simulationDistance" => (Video, "模拟距离", Number),
        "maxFps" => (Video, "帧率上限", Number),
        "enableVsync" => (Video, "垂直同步", Toggle),
        "gamma" => (Video, "亮度", Number),
        "entityDistanceScaling" => (Video, "实体距离倍率", Number),
        "bobView" => (Video, "视角摇晃", Toggle),
        "entityShadows" => (Video, "实体阴影", Toggle),
        "particles" => (Video, "粒子效果", Number),
        "mipmapLevels" => (Video, "多级渐远纹理", Number),
        "biomeBlendRadius" => (Video, "生物群系过渡半径", Number),
        "soundCategory_master" => (Sound, "主音量", Number),
        "soundCategory_music" => (Sound, "音乐", Number),
        "soundCategory_record" => (Sound, "唱片与音符盒", Number),
        "soundCategory_weather" => (Sound, "天气", Number),
        "soundCategory_block" => (Sound, "方块", Number),
        "soundCategory_hostile" => (Sound, "敌对生物", Number),
        "soundCategory_neutral" => (Sound, "友好生物", Number),
        "soundCategory_player" => (Sound, "玩家", Number),
        "soundCategory_ambient" => (Sound, "环境音", Number),
        "soundCategory_voice" => (Sound, "语音", Number),
        "lang" => (Interface, "语言", Language),
        "guiScale" => (Interface, "界面缩放", Number),
        "fov" => (Interface, "视场角", Number),
        "fovEffectScale" => (Interface, "视场角变化幅度", Number),
        "screenEffectScale" => (Interface, "屏幕效果强度", Number),
        "darknessEffectScale" => (Interface, "黑暗效果强度", Number),
        "damageTiltStrength" => (Interface, "受伤倾斜幅度", Number),
        "showSubtitles" => (Interface, "显示字幕", Toggle),
        "forceUnicodeFont" => (Interface, "强制 Unicode 字体", Toggle),
        "highContrast" => (Interface, "高对比度", Toggle),
        "chatOpacity" => (Interface, "聊天透明度", Number),
        "chatScale" => (Interface, "聊天缩放", Number),
        "chatWidth" => (Interface, "聊天宽度", Number),
        "chatHeightFocused" => (Interface, "聊天高度（展开）", Number),
        "chatHeightUnfocused" => (Interface, "聊天高度（收起）", Number),
        "chatLineSpacing" => (Interface, "聊天行距", Number),
        "textBackgroundOpacity" => (Interface, "文字背景透明度", Number),
        "advancedItemTooltips" => (Interface, "高级物品提示", Toggle),
        "key_key.attack" => (Keys, t("攻击 / 破坏", "Attack / Destroy"), Binding),
        "key_key.use" => (Keys, t("使用 / 放置", "Use item / Place block"), Binding),
        "key_key.forward" => (Keys, t("前进", "Move forward"), Binding),
        "key_key.back" => (Keys, t("后退", "Move backward"), Binding),
        "key_key.left" => (Keys, t("向左", "Strafe left"), Binding),
        "key_key.right" => (Keys, t("向右", "Strafe right"), Binding),
        "key_key.jump" => (Keys, t("跳跃", "Jump"), Binding),
        "key_key.sneak" => (Keys, t("潜行", "Sneak"), Binding),
        "key_key.sprint" => (Keys, t("疾跑", "Sprint"), Binding),
        "key_key.inventory" => (Keys, t("物品栏", "Inventory"), Binding),
        "key_key.drop" => (Keys, t("丢弃物品", "Drop item"), Binding),
        "key_key.swapOffhand" => (Keys, t("交换副手物品", "Swap with offhand"), Binding),
        "key_key.pickItem" => (Keys, t("选取方块", "Pick block"), Binding),
        "key_key.chat" => (Keys, t("聊天", "Open chat"), Binding),
        "key_key.command" => (Keys, t("输入命令", "Enter command"), Binding),
        "key_key.playerlist" => (Keys, t("玩家列表", "Player list"), Binding),
        "key_key.togglePerspective" => (Keys, t("切换视角", "Toggle perspective"), Binding),
        "key_key.screenshot" => (Keys, t("截图", "Screenshot"), Binding),
        "key_key.fullscreen" => (Keys, t("切换全屏", "Toggle fullscreen"), Binding),
        "key_key.advancements" => (Keys, t("进度", "Advancements"), Binding),
        "key_key.socialInteractions" => (Keys, t("社交屏幕", "Social interactions"), Binding),
        "key_key.smoothCamera" => (Keys, t("平滑视角", "Smooth camera"), Binding),
        "key_key.spectatorOutlines" => (Keys, t("旁观者高亮", "Spectator outlines"), Binding),
        "key_key.saveToolbarActivator" => (Keys, t("保存工具栏", "Save hotbar"), Binding),
        "key_key.loadToolbarActivator" => (Keys, t("加载工具栏", "Load hotbar"), Binding),
        "key_key.hotbar.1" | "key_key.hotbar.2" | "key_key.hotbar.3" | "key_key.hotbar.4"
        | "key_key.hotbar.5" | "key_key.hotbar.6" | "key_key.hotbar.7" | "key_key.hotbar.8"
        | "key_key.hotbar.9" => (Keys, &key["key_key.".len()..], Binding),
        // 只接受形如键位标识的其他键。实际应用还要求目标 options.txt 里出现同名键位。
        _ => {
            let id = key.strip_prefix("key_")?;
            if id.is_empty()
                || id.len() > 256
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            {
                return None;
            }
            (ModKeys, id, Binding)
        }
    };
    // 原版动作已在白名单内双语命名；模组没有可核实的译名，始终展示配置原始标识。
    let title = if crate::locale::english() && group != Keys {
        key.strip_prefix("key_key.")
            .or_else(|| key.strip_prefix("key_"))
            .unwrap_or(key)
    } else {
        title
    };
    Some(Field { group, title, kind })
}

impl Field<'_> {
    /// 文件既可能来自整合包，也可能被外部编辑。检查原始字符串后原样转移，不转码或猜测默认值。
    pub(super) fn accepts(self, value: &str) -> bool {
        if value.is_empty() || value.len() > 128 || value.chars().any(char::is_control) {
            return false;
        }
        match self.kind {
            Kind::Toggle => matches!(value, "true" | "false"),
            Kind::Number => value.parse::<f64>().is_ok_and(|n| n.is_finite()),
            Kind::Language => value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)),
            Kind::Binding => {
                // Forge 可在按键后附加修饰键，保留原始冒号及后缀，但不接受任意附加行。
                let (key, modifier) = value.split_once(':').unwrap_or((value, ""));
                matches!(modifier, "" | "SHIFT" | "CONTROL" | "ALT" | "NONE")
                    && (key.starts_with("key.keyboard.")
                        || key.starts_with("key.mouse.")
                        || key.starts_with("scancode."))
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            }
        }
    }

    /// 不在缺少相应模组的实例中凭空生成键位，也不把带修饰键的格式写入不支持它的客户端。
    pub(super) fn applicable(self, current: Option<&str>, value: &str, chords: bool) -> bool {
        if matches!(self.kind, Kind::Binding) {
            return match current {
                // 旧行的后缀不能证明当前加载器支持组合键。允许用单键修正旧行，但不把来源的后缀带入原版。
                Some(old) => self.accepts(old) && (chords || !value.contains(':')),
                None => self.group == Group::Keys && !value.contains(':'),
            };
        }
        true
    }
}
