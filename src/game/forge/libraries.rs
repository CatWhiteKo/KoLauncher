//! 为校验通过的 Forge 系安装器预取依赖，保留两家仓库各自的来源约束。
use super::{
    Client, FileAction, Job, Path, Result, Value, async_client, checked_path, download,
    download_jar, ensure, mmc, write_atomic,
};
use crate::{game::valid_sha1, io::MAX_DOWNLOAD_PARALLELISM};
use std::collections::HashMap;

const FORGE: &str = "https://maven.minecraftforge.net/";
const NEOFORGE: &str = "https://maven.neoforged.net/releases/";
const LIBRARIES: &str = "https://libraries.minecraft.net/";

/// 仅接收有可验证来源的 Maven 工件。内嵌文件及现场生成的补丁仍由安装器处理。
struct Library<'a> {
    path: String,
    size: u64,
    sha1: &'a str,
    url: &'a str,
}

fn library(entry: &Value, forge: bool) -> Option<Library<'_>> {
    let artifact = &entry["downloads"]["artifact"];
    let url = artifact["url"].as_str()?;
    let relative = url
        .strip_prefix(if forge { FORGE } else { NEOFORGE })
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
    forge: bool,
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
    // Forge 依赖直接复用经审核的 Maven 传输。NeoForge 沿用独立仓库规则。
    let result = if forge {
        download_jar(
            client,
            lib.url,
            lib.size,
            Some(&file),
            (job, lib.sha1, true),
        )
        .await
    } else if super::super::network::preferred(super::super::DownloadKind::Maven, job.mirror()) {
        download::neo_maven(client, lib.url, lib.size, lib.sha1, Some(&file), job).await
    } else {
        download::loader_file(client, lib.url, lib.size, Some(&file), Some((job, lib.sha1, true))).await
    };
    match result {
        Ok(data) => {
            job.check()?;
            // 官方回退即使未按预期长度返回，也不能把截断的工件交给安装器。
            if data.len() as u64 == lib.size {
                write_atomic(&target, &data)?;
                file.received(lib.size);
                file.finish();
            }
        }
        Err(error) => {
            // 未通过验证时不落任何临时正文，官方安装器会从自身清单重试缺失的这一项。
            job.check()?;
            eprintln!(
                "加载器依赖镜像不可用，交由官方安装器获取 {}，{error:#}",
                lib.path
            );
        }
    }
    Ok(())
}

/// 按路径合并两份清单，避免同时打开相同的目标。复用原版下载队列，下载中调整并发会立即生效。
pub(super) async fn prepare(
    root: &Path,
    work: &Path,
    install: &Value,
    profile: &Value,
    title: &str,
    job: &Job,
) -> Result<()> {
    let forge = title == "Forge";
    let mut unique: HashMap<String, Library<'_>> = HashMap::new();
    for section in [install, profile] {
        let Some(libs) = section["libraries"].as_array() else {
            continue;
        };
        ensure!(libs.len() <= super::EXTRA_LIMIT, "{title} 的依赖数量异常。");
        for lib in libs.iter().filter_map(|entry| library(entry, forge)) {
            let key = lib.path.to_ascii_lowercase();
            if let Some(other) = unique.get(&key) {
                ensure!(
                    other.path == lib.path && other.size == lib.size && other.sha1 == lib.sha1,
                    "{title} 依赖清单的同名文件不一致。"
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
    let phase = format!("准备 {title} 安装和运行依赖");
    job.progress(&phase, done, total);
    let tasks = libs
        .into_iter()
        .map(|lib| prepare_one(&client, root, work, lib, forge, job));
    download::queue(job, tasks, [], MAX_DOWNLOAD_PARALLELISM, |()| {
        done += 1;
        job.progress(&phase, done, total);
    })
    .await
}
