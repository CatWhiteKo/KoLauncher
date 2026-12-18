//! 通过独立的版本描述核实 NeoForge 安装器，镜像只提供文件内容。
//! 先将补丁工具和运行依赖放入本轮独占目录，避免官方安装器串行等待同一台慢速服务器。
use super::{
    Client, Context, FileAction, Job, PROFILE_LIMIT, Path, Result, Value, async_client,
    checked_path, download, ensure, field, mmc, write_atomic,
};
use crate::{game::valid_sha1, io::MAX_DOWNLOAD_PARALLELISM};
use std::collections::HashMap;

const META: &str = "https://meta.prismlauncher.org/v1/net.neoforged/";
const MAVEN: &str = "https://maven.neoforged.net/releases/";
const LIBRARIES: &str = "https://libraries.minecraft.net/";

/// 仅采信 Prism 通过 HTTPS 提供的文件摘要和长度。坐标、目标版本和原始 URL 都必须逐项匹配，
/// 不能采用其启动参数、包装器、任意镜像地址或目录路径。
pub(super) async fn installer(
    client: &Client,
    mc: &str,
    version: &str,
    address: &str,
    name: &str,
    job: &Job,
) -> Result<Vec<u8>> {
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
    job.check()?;
    let file = job.track_file(name, size, FileAction::Download);
    let bytes = download::neo_maven(client, address, size, sha1, Some(&file), job).await?;
    file.received(size);
    file.finish();
    Ok(bytes)
}

/// 仅接收有可验证来源的 Maven 工件；内嵌文件及由安装器现场生成的补丁交给安装器自己处理。
struct Library<'a> {
    path: String,
    size: u64,
    sha1: &'a str,
    url: &'a str,
}

fn library(entry: &Value) -> Option<Library<'_>> {
    let artifact = &entry["downloads"]["artifact"];
    let url = artifact["url"].as_str()?;
    let relative = url
        .strip_prefix(MAVEN)
        .or_else(|| url.strip_prefix(LIBRARIES))?;
    // NeoForm 的映射表使用 ZIP，其余坐标仍走启动器已验证的 JAR 规则。
    let coordinate = entry["name"].as_str()?;
    let path = if let Some(base) = coordinate.strip_suffix("@zip") {
        let (jar, _) = mmc::gradle(base).ok()?;
        format!("{}.zip", jar.strip_suffix(".jar")?)
    } else {
        mmc::gradle(coordinate).ok()?.0
    };
    let size = artifact["size"].as_u64()?;
    let sha1 = artifact["sha1"].as_str()?;
    // 单任务为每个文件保留一份正文，过大的可选预取交回官方安装器。
    (relative == path
        && artifact["path"] == path
        && (1..=16 * 1024 * 1024).contains(&size)
        && valid_sha1(sha1))
    .then_some(Library {
        path,
        size,
        sha1,
        url,
    })
}

/// 优先复用已下载的原版库，不用硬链接，以免外部安装器写入时影响共享目录。
async fn prepare_one(
    client: &Client,
    root: &Path,
    work: &Path,
    lib: Library<'_>,
    job: &Job,
) -> Result<()> {
    job.check()?;
    let relative = format!("libraries/{}", lib.path);
    let target = checked_path(work, &relative, false)?;
    let cached = checked_path(root, &relative, false)?;
    if cached.try_exists()? && cached.metadata()?.len() == lib.size {
        let reuse = job.track_file(&lib.path, lib.size, FileAction::Reuse);
        let data = super::read_limited(&cached, lib.size)?;
        // 同一份字节只读一次。大小相同的损坏文件不复用，也不覆盖共享目录。
        if data.len() as u64 == lib.size && super::sha1(&data)? == lib.sha1 {
            write_atomic(&target, &data)?;
            reuse.finish();
            return Ok(());
        }
    }
    let file = job.track_file(&lib.path, lib.size, FileAction::Download);
    match download::neo_maven(client, lib.url, lib.size, lib.sha1, Some(&file), job).await {
        Ok(data) => {
            job.check()?;
            write_atomic(&target, &data)?;
            file.received(lib.size);
            file.finish();
        }
        Err(error) => {
            // 未通过验证时不落任何临时正文，官方安装器会从自身清单重试缺失的这一项。
            job.check()?;
            eprintln!(
                "NeoForge 依赖镜像不可用，交由官方安装器获取 {}，{error:#}",
                lib.path
            );
        }
    }
    Ok(())
}

/// 按路径合并两份清单，避免同时打开相同的目标。复用原版下载队列，下载中调整并发会立即生效。
pub(super) async fn libraries(
    root: &Path,
    work: &Path,
    install: &Value,
    profile: &Value,
    job: &Job,
) -> Result<()> {
    let mut unique: HashMap<String, Library<'_>> = HashMap::new();
    for section in [install, profile] {
        let Some(libs) = section["libraries"].as_array() else {
            continue;
        };
        ensure!(
            libs.len() <= super::EXTRA_LIMIT,
            "NeoForge 的依赖数量异常。"
        );
        for lib in libs.iter().filter_map(library) {
            let key = lib.path.to_ascii_lowercase();
            if let Some(other) = unique.get(&key) {
                ensure!(
                    other.path == lib.path && other.size == lib.size && other.sha1 == lib.sha1,
                    "NeoForge 依赖清单的同名文件不一致。"
                );
            } else {
                unique.insert(key, lib);
            }
        }
    }
    if unique.is_empty() {
        return Ok(());
    }
    let mut libs: Vec<_> = unique.into_values().collect();
    libs.sort_unstable_by_key(|lib| std::cmp::Reverse(lib.size));
    let client = async_client()?;
    let total = libs.len();
    let mut done = 0;
    let phase = "准备 NeoForge 安装和运行依赖";
    job.progress(phase, done, total);
    let tasks = libs
        .into_iter()
        .map(|lib| prepare_one(&client, root, work, lib, job));
    download::queue(job, tasks, [], MAX_DOWNLOAD_PARALLELISM, |()| {
        done += 1;
        job.progress(phase, done, total);
    })
    .await
}
