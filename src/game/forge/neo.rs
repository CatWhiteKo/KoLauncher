//! 通过独立的版本描述核实 NeoForge 安装器，镜像只提供文件内容。
use super::{Client, Context, Job, PROFILE_LIMIT, Path, Result, Value, download, ensure, field};
use crate::{
    game::{DownloadKind, network, valid_sha1},
    job::TrackedFile,
};

const META: &str = "https://meta.prismlauncher.org/v1/net.neoforged/";

/// 安装器和依赖共用同一条回退路径。仅在已核对长度、摘要且玩家允许镜像时尝试 BMCLAPI。
pub(super) async fn download_verified(
    client: &Client,
    address: &str,
    size: u64,
    hash: &str,
    progress: Option<&TrackedFile<'_>>,
    job: &Job,
) -> Result<Vec<u8>> {
    if network::preferred(DownloadKind::Maven, job.mirror()) {
        match download::neo_maven(client, address, size, hash, progress, job).await {
            Ok(bytes) => return Ok(bytes),
            Err(error) => {
                // 取消任务时不再换源。复用原进度项，原站读取同一摘要的断点后会更新实际偏移。
                job.check()?;
                if let Some(file) = progress {
                    file.received(0);
                }
                eprintln!("NeoForge 镜像不可用，改用官方仓库获取 {address}，{error:#}");
            }
        }
    }
    // 原站仍走启动器的并发、限速、断点和摘要校验，避免推迟到 Java 安装阶段逐个补件。
    download::loader_file(client, address, size, progress, Some((job, hash, true))).await
}

/// 安装器使用已有的按摘要管理的下载缓存，可从存储管理中统一清理。
pub(super) fn cached_installer(
    root: &Path,
    size: Option<u64>,
    hash: &str,
) -> Result<Option<Vec<u8>>> {
    // 只有官方摘要时也限制最大长度。缓存被并行清理或文件损坏时按未命中处理。
    let limit = size.unwrap_or(64 * 1024 * 1024);
    let path = super::checked_path(root, &format!("pack-cache/{hash}"), false)?;
    let Ok(bytes) = super::read_limited(&path, limit) else {
        return Ok(None);
    };
    // 校验将直接交给安装器的内存副本，避免校验后再次打开路径读取到不同内容。
    Ok((!bytes.is_empty()
        && size.is_none_or(|n| n == bytes.len() as u64)
        && super::sha1(&bytes)? == hash)
        .then_some(bytes))
}

/// 仅在完整校验成功后原子发布。同一构建的客户端和服务端共享缓存，不共享安装目录。
pub(super) fn cache_installer(root: &Path, hash: &str, bytes: &[u8]) -> Result<()> {
    let path = super::checked_path(root, &format!("pack-cache/{hash}"), false)?;
    super::write_atomic(&path, bytes)
}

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
