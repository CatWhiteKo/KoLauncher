//! 为校验通过的 Forge 系安装器预取依赖，保留两家仓库各自的来源约束。
use super::{
    Client, FileAction, Job, Path, Result, Value, async_client, checked_path, download,
    download_jar, ensure, mmc, write_atomic,
};
use crate::{game::valid_sha1, io::MAX_DOWNLOAD_PARALLELISM};
use std::{collections::HashMap, fs};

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

/// 与启动阶段使用同一条规则，只接受已发布的运行目录，不读取正在安装的暂存目录。
pub(super) fn runtime_name(name: &str) -> bool {
    name.strip_prefix("ko-")
        .is_some_and(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// 每次安装只枚举一次运行目录的第一层。优先检查包含同一构建的目录，再看近期的相邻版本。
fn previous_runtimes(root: &Path, profile: &Value) -> Vec<String> {
    let Ok(base) = checked_path(root, "forge", true) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(base) else {
        return Vec::new();
    };
    // 只使用安装器中通过坐标检查的主库路径作为排序依据，文件内容仍需逐个校验。
    let marker = profile["libraries"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|entry| {
            let lib = library(entry, false)?;
            lib.path
                .starts_with("net/neoforged/neoforge/")
                .then_some(lib.path)
        });
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !runtime_name(&name) {
            continue;
        }
        let prefix = format!("forge/{name}/libraries");
        let Ok(dir) = checked_path(root, &prefix, true) else {
            continue;
        };
        let Ok(meta) = dir.metadata() else { continue };
        let same = marker
            .as_ref()
            .is_some_and(|path| checked_path(&dir, path, false).is_ok_and(|file| file.is_file()));
        candidates.push((same, meta.modified().ok(), prefix));
    }
    // 限制每个缺失文件的探测次数，避免实例很多时在机械盘上反复遍历整个库。
    candidates.sort_unstable_by(|a, b| b.cmp(a));
    candidates
        .into_iter()
        .take(3)
        .map(|(_, _, prefix)| prefix)
        .collect()
}

/// 原版库和已安装实例都只读一次正文。缓存消失、内容损坏或目录被替换时跳过该候选。
fn verified_copy(root: &Path, relative: &str, lib: &Library<'_>) -> Option<Vec<u8>> {
    let path = checked_path(root, relative, false).ok()?;
    if path.metadata().ok()?.len() != lib.size {
        return None;
    }
    let data = super::read_limited(&path, lib.size).ok()?;
    (data.len() as u64 == lib.size && super::sha1(&data).ok()? == lib.sha1).then_some(data)
}

/// 优先复用已下载的原版库，不用硬链接，以免外部安装器写入时影响共享目录。
async fn prepare_one(
    client: &Client,
    root: &Path,
    work: &Path,
    previous: &[String],
    lib: Library<'_>,
    forge: bool,
    job: &Job,
) -> Result<()> {
    job.check()?;
    let relative = format!("libraries/{}", lib.path);
    let target = checked_path(work, &relative, false)?;
    // 先检查共享库，再按本次安装清单限定的相对路径查找。绝不复制旧实例的补丁或配置。
    let cached = verified_copy(root, &relative, &lib).or_else(|| {
        previous
            .iter()
            .find_map(|base| verified_copy(root, &format!("{base}/{}", lib.path), &lib))
    });
    if let Some(data) = cached {
        job.check()?;
        write_atomic(&target, &data)?;
        job.track_file(&lib.path, lib.size, FileAction::Reuse)
            .finish();
        return Ok(());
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
    } else {
        super::neo::download_verified(client, lib.url, lib.size, lib.sha1, Some(&file), job).await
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
                "加载器依赖预取失败，交由官方安装器获取 {}，{error:#}",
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
    // 只为 NeoForge 查找旧运行库，客户端和独立服务端共用相同的只读候选列表。
    let previous = if forge {
        Vec::new()
    } else {
        previous_runtimes(root, profile)
    };
    let total = libs.len();
    let mut done = 0;
    let phase = format!("准备 {title} 安装和运行依赖");
    job.progress(&phase, done, total);
    let tasks = libs
        .into_iter()
        .map(|lib| prepare_one(&client, root, work, &previous, lib, forge, job));
    download::queue(job, tasks, [], MAX_DOWNLOAD_PARALLELISM, |()| {
        done += 1;
        job.progress(&phase, done, total);
    })
    .await
}

#[test]
fn neo_reuse_checks_content_and_isolates_installs() -> Result<()> {
    // 构造等长的损坏共享库和正确的历史副本，确保不会凭大小直接复用。
    let root = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    let hash = super::sha1(b"abc")?;
    let path = "net/neoforged/neoforge/1.0/neoforge-1.0-universal.jar";
    let entry = serde_json::json!({
        "name": "net.neoforged:neoforge:1.0:universal",
        "downloads": {"artifact": {"path": path, "size": 3, "sha1": hash,
            "url": format!("{NEOFORGE}{path}")}}
    });
    let profile = serde_json::json!({"libraries": [entry]});
    let old = root.path().join("forge/ko-abc123/libraries").join(path);
    write_atomic(&old, b"abc")?;
    write_atomic(&root.path().join("libraries").join(path), b"bad")?;
    let job = Job::new(&egui::Context::default(), "核对 NeoForge 本地复用");
    crate::io::run(
        &job,
        prepare(
            root.path(),
            work.path(),
            &profile,
            &profile,
            "NeoForge",
            &job,
        ),
    )?;
    // 安装器在暂存区改写文件时，不能通过硬链接影响原实例。
    let copy = work.path().join("libraries").join(path);
    assert_eq!(fs::read(&copy)?, b"abc");
    fs::write(copy, b"xyz")?;
    assert_eq!(fs::read(old)?, b"abc");
    // 验证安装器命中、长度错误、等长损坏三种分支，所有样本仅存在于临时目录。
    use super::neo::{cache_installer, cached_installer};
    cache_installer(root.path(), &hash, b"abc")?;
    assert_eq!(
        cached_installer(root.path(), None, &hash)?,
        Some(b"abc".to_vec())
    );
    assert!(cached_installer(root.path(), Some(4), &hash)?.is_none());
    cache_installer(root.path(), &hash, b"bad")?;
    assert!(cached_installer(root.path(), Some(3), &hash)?.is_none());
    Ok(())
}
