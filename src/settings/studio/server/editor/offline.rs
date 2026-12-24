//! 停服后只读获取世界最近一次落盘的规则，不发送命令，也不维护额外的状态副本。
use super::{properties_text, storage};
use crate::{library::identify_directory, packs, settings::saves};
use anyhow::{Context as _, Result, ensure};
use std::{collections::HashMap, path::Path};

pub(super) fn read(folder: &Path) -> Result<HashMap<String, String>> {
    // 从读取配置到读完存档始终持有服务端目录句柄，避免中途切换到同名目录。
    let _server = identify_directory(folder).context("无法打开服务端目录。")?;
    let snapshot = storage::Snapshot::open(folder, "server.properties")?;

    // 复用编辑器的 Java 属性解析，正确处理续行和 Unicode 转义。缺少配置时不猜世界名。
    let entries = properties_text::scan(snapshot.source())?;
    let name = &entries
        .get("level-name")
        .context("server.properties 缺少 level-name。")?
        .value;

    // 与配置页保持相同的单目录名限制，先校验解码后的值，再拼接到服务端根目录。
    ensure!(
        packs::safe_relative(name) && !name.contains(['/', '\\']),
        "level-name 必须是单个有效的世界目录名。"
    );
    saves::world_game_rules(&folder.join(name))
}
