//! 整合包筛选的公开标识与中文标签。两站独立维护分类，避免将中文显示名传给目录接口。
use super::{Kind, Source, modrinth};
use anyhow::{Result, ensure};

pub type Tag = (&'static str, &'static str);
// 官方 categoryIds 参数的单次上限，界面与构造请求时使用同一约束。
pub const CURSE_CATEGORY_LIMIT: usize = 10;

/// CurseForge 网站使用分类短名，在线服务通过官方分类目录将它们转换成数字编号。
pub fn categories(source: Source) -> &'static [Tag] {
    match source {
        Source::Modrinth => &[
            ("adventure", "冒险"),
            ("challenging", "挑战"),
            ("combat", "战斗"),
            ("kitchen-sink", "大杂烩"),
            ("lightweight", "轻量"),
            ("magic", "魔法"),
            ("multiplayer", "多人游戏"),
            ("optimization", "性能优化"),
            ("quests", "任务"),
            ("technology", "科技"),
        ],
        Source::CurseForge => &[
            ("adventure-and-rpg", "冒险与角色扮演"),
            ("combat-pvp", "战斗与 PvP"),
            ("expert", "专家"),
            ("exploration", "探索"),
            ("extra-large", "超大型"),
            ("ftb-official-pack", "FTB 官方"),
            ("hardcore", "极限生存"),
            ("horror", "恐怖"),
            ("magic", "魔法"),
            ("map-based", "地图驱动"),
            ("mini-game", "小游戏"),
            ("multiplayer", "多人游戏"),
            ("quests", "任务"),
            ("rlcraft", "RLCraft"),
            ("sci-fi", "科幻"),
            ("skyblock", "空岛"),
            ("small-light", "小型与轻量"),
            ("tech", "科技"),
            ("vanilla", "原版增强"),
        ],
        _ => &[],
    }
}

/// 这些声明由作者提供。排除时使用官方索引的字段，不在标题或介绍里猜测。
pub const EXCLUSIONS: &[Tag] = &[
    ("ai_content", "AI 生成内容"),
    ("ai_functionality", "生成式 AI 功能"),
    ("advertisements", "广告"),
    ("epilepsy_triggers", "光敏刺激"),
    ("system_interactions", "外部系统交互"),
    ("telemetry", "遥测"),
    ("paid_features", "付费功能"),
    ("archived", "已归档"),
];

/// 0 表示平台相关性排序；其余值在 CurseForge 上直接对应官方排序编号。
pub fn sorts(source: Source) -> &'static [(u32, &'static str)] {
    match source {
        Source::Modrinth => &[
            (0, "相关性"),
            (6, "最多下载"),
            (7, "最多关注"),
            (11, "最新发布"),
            (3, "最近更新"),
        ],
        Source::CurseForge => &[
            (0, "相关性"),
            (2, "最受欢迎"),
            (3, "最近更新"),
            (11, "最新创建"),
            (6, "最多下载"),
            (4, "名称 A–Z"),
        ],
        _ => &[],
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackFilters {
    pub categories: Vec<&'static str>,
    pub client: bool,
    pub server: bool,
    pub open_source: bool,
    pub exclude: Vec<&'static str>,
    // 使用不可变项目 ID 筛选，标题仅用于展示被选中的内容。
    pub included: Vec<(String, String)>,
}

impl PackFilters {
    pub fn extras(&self) -> usize {
        self.client as usize
            + self.server as usize
            + self.open_source as usize
            + self.exclude.len()
            + self.included.len()
    }

    pub(super) fn validate(&self, source: Source, kind: Kind) -> Result<()> {
        // 查询快照切换页面或来源后仍会进入后台，再检查一次来源与条件是否一致。
        let allowed = categories(source);
        ensure!(
            source != Source::CurseForge || self.categories.len() <= CURSE_CATEGORY_LIMIT,
            "CurseForge 每次最多选择 10 个分类。"
        );
        ensure!(
            self.categories
                .iter()
                .all(|value| allowed.iter().any(|(key, _)| key == value))
                && (self.categories.is_empty() || kind == Kind::Pack)
                && (self.extras() == 0 || (source == Source::Modrinth && kind == Kind::Pack))
                && self
                    .exclude
                    .iter()
                    .all(|value| EXCLUSIONS.iter().any(|(key, _)| key == value))
                && self.included.iter().all(|(id, _)| modrinth::id(id)),
            "整合包筛选条件与当前来源不符。"
        );
        Ok(())
    }
}
