//! 通过独立的版本描述核实 NeoForge 安装器，镜像只提供文件内容。
use super::{Client, Context, PROFILE_LIMIT, Result, Value, download, ensure, field};
use crate::game::valid_sha1;

const META: &str = "https://meta.prismlauncher.org/v1/net.neoforged/";

/// 仅采信 Prism 通过 HTTPS 提供的文件摘要和长度。坐标、目标版本和原始 URL 都必须逐项匹配，
/// 不能采用其启动参数、包装器、任意镜像地址或目录路径。
pub(super) async fn installer_integrity(
    client: &Client,
    mc: &str,
    version: &str,
    address: &str,
) -> Result<(u64, String)> {
    let metadata =
        download::loader(client, &format!("{META}{version}.json"), PROFILE_LIMIT).await?;
    let doc: Value = serde_json::from_slice(&metadata)?;
    ensure!(
        doc["formatVersion"] == 1 && doc["uid"] == "net.neoforged" && doc["version"] == version
        && doc["requires"].as_array().is_some_and(|list| {
            matches!(list.as_slice(), [game] if game["uid"] == "net.minecraft" && game["equals"] == mc)
        }), "NeoForge 的组件或 Minecraft 版本与预期不符。"
    );
    let coordinate = format!("net.neoforged:neoforge:{version}:installer");
    let mut candidates = doc["mavenFiles"]
        .as_array()
        .context("找不到 NeoForge 安装文件清单。")?
        .iter()
        .filter(|lib| lib["name"] == coordinate);
    let artifact = &candidates
        .next()
        .context("缺少指定版本的 NeoForge 安装器。")?["downloads"]["artifact"];
    let size = artifact["size"]
        .as_u64()
        .context("缺少 NeoForge 安装器长度。")?;
    let sha1 = field(artifact, "sha1")?;
    ensure!(
        candidates.next().is_none()
            && artifact["url"] == address
            && (1..=64 * 1024 * 1024).contains(&size)
            && valid_sha1(sha1),
        "NeoForge 安装器的地址、长度或摘要无效。"
    );
    Ok((size, sha1.to_owned()))
}
