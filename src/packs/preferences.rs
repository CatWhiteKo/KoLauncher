//! 安装开始时复制一次偏好，调整设置不会改变已确认的下载、来源和目标文件。
use serde::{Deserialize, Serialize};

/// 只约束已有模组的更新，独立于新安装时手动选择的发布。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Channel {
    /// 批量更新只接受和旧版一样稳定或更稳定的发布，手选时展示完整兼容列表。
    #[default]
    Installed,
    Release,
    Beta,
    Alpha,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    /// 仅在等待手动补齐时生效，不在后台长期索引用户的下载目录。
    pub scan_subfolders: bool,
    pub move_matched: bool,
    /// 跟踪新安装的来源编号，已有来源记录仍需维护以保证替换和回退正确。
    pub track_metadata: bool,
    pub dependencies: bool,
    pub conflicts: bool,
    pub suggest_upgrade: bool,
    pub channel: Channel,
}

impl Default for Preferences {
    fn default() -> Self {
        // 初次使用时仍只读下载目录第一层、保留下载原件，并沿用现有安装与检查行为。
        Self {
            scan_subfolders: false,
            move_matched: false,
            track_metadata: true,
            dependencies: true,
            conflicts: true,
            suggest_upgrade: true,
            channel: Channel::Installed,
        }
    }
}
