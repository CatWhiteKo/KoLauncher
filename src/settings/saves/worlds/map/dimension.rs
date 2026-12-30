//! 只允许三种原版维度。磁盘、清单和坐标收藏共用同一组受信路径，界面字符串不参与拼接。
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Dimension {
    #[default]
    Overworld,
    Nether,
    End,
}

impl Dimension {
    pub(super) const ALL: [Self; 3] = [Self::Overworld, Self::Nether, Self::End];

    /// 顺序与主世界编辑器及时间线批次计算一致。两种目录同时存在时不合并新旧地形。
    pub(super) fn paths(self) -> [&'static str; 2] {
        match self {
            Self::Overworld => ["dimensions/minecraft/overworld/region", "region"],
            Self::Nether => ["dimensions/minecraft/the_nether/region", "DIM-1/region"],
            Self::End => ["dimensions/minecraft/the_end/region", "DIM1/region"],
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Overworld => caption("主世界", "Overworld"),
            Self::Nether => caption("下界", "Nether"),
            Self::End => caption("末地", "The End"),
        }
    }

    pub(super) fn icon(self) -> &'static str {
        match self {
            Self::Overworld => "world",
            Self::Nether => "flame",
            Self::End => "moon",
        }
    }

    /// 维度导航与工作区标签沿用同一套收缩规则：先去图标，极窄时仅显示图标和提示。
    pub(super) fn tabs(self, ui: &mut Ui, area: Rect) -> Option<Self> {
        let pane = widgets::pane(ui, area, "map-dimension");
        let entries = Self::ALL.map(|dimension| (dimension.icon(), dimension.title()));
        widgets::tab_strip(&pane, area, &entries, self as usize)
            .map(|index| Self::ALL[index])
            .filter(|&next| next != self)
    }

    /// 维度缺省只沿用已存在的主世界语义；未知或模组维度不投影到任一原版地图。
    pub(super) fn matches(self, tag: Option<nbt::Tag<'_>>) -> Result<bool> {
        let Some(tag) = tag else {
            return Ok(self == Self::Overworld);
        };
        if let Ok(number) = tag.number() {
            return Ok(matches!(
                (self, number),
                (Self::Overworld, 0) | (Self::Nether, -1) | (Self::End, 1)
            ));
        }
        let name = tag.text()?;
        let name = name.strip_prefix("minecraft:").unwrap_or(&name);
        Ok(matches!(
            (self, name),
            (Self::Overworld, "overworld") | (Self::Nether, "the_nether") | (Self::End, "the_end")
        ))
    }
}

/// 地表尚未读出时保留二维坐标。地下容器的 Y 来自方块实体，不能拿地表高度替代。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Position {
    pub dimension: Dimension,
    pub x: i32,
    pub y: Option<i32>,
    pub z: i32,
}

impl Position {
    pub(super) fn valid(self) -> bool {
        [self.x, self.z]
            .into_iter()
            .all(|value| (-30_000_000..30_000_000).contains(&value))
            && self.y.is_none_or(|value| (-2048..=2047).contains(&value))
    }

    pub(super) fn center(self) -> [f64; 2] {
        [f64::from(self.x) + 0.5, f64::from(self.z) + 0.5]
    }

    pub(super) fn coordinates(self) -> String {
        match self.y {
            Some(height) => format!("X {}   Y {height}   Z {}", self.x, self.z),
            None => format!("X {}   Z {}", self.x, self.z),
        }
    }
}

/// 文件名只接受规范十进制区域编号，先约束到世界边界再做扇区和区块乘法。
pub(super) fn region_key(name: &str) -> Option<Key> {
    let (rx, rz) = name
        .strip_prefix("r.")?
        .strip_suffix(".mca")?
        .split_once('.')?;
    let coordinate = |value: &str| {
        let number = value.parse::<i32>().ok()?;
        ((-58_594..=58_593).contains(&number) && number.to_string() == value).then_some(number)
    };
    Some((coordinate(rx)?, coordinate(rz)?))
}
