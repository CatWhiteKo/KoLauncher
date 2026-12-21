//! 界面目录在本地查询。内置索引和后台更新只用于浏览，安装仍核对各来源的精确版本清单。
use super::{LoaderVersion, MAX_JSON, ModLoader, checked_path, download, forge, loader, valid_id};
use crate::io::{async_client, read_limited, write_atomic};
use anyhow::{Context as _, Result, ensure};
use flate2::read::GzDecoder;
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
    sync::{
        LazyLock, Once, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

// 内置原版取自 Mojang，Forge 来自 Maven 和官方推荐表，早期 Forge 与 NeoForge
// 取自 Prism 组件索引。NeoForge 按 1.20.1 分支拆分并仅保留 Maven 版本字段。
const SOURCES: &[(&str, &str, &[u8])] = &[
    (
        "fabric",
        "https://meta.fabricmc.net/v2/versions/game",
        include_bytes!("../../assets/catalog/fabric.gz"),
    ),
    (
        "fabric-builds",
        "https://meta.fabricmc.net/v2/versions/loader/1.20.1",
        include_bytes!("../../assets/catalog/fabric-builds.gz"),
    ),
    (
        "quilt",
        "https://meta.quiltmc.org/v3/versions/game",
        include_bytes!("../../assets/catalog/quilt.gz"),
    ),
    (
        "quilt-builds",
        "https://meta.quiltmc.org/v3/versions/loader/1.20.1",
        include_bytes!("../../assets/catalog/quilt-builds.gz"),
    ),
    (
        "forge",
        "https://maven.minecraftforge.net/net/minecraftforge/forge/maven-metadata.xml",
        include_bytes!("../../assets/catalog/forge.gz"),
    ),
    (
        "promotions",
        "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json",
        include_bytes!("../../assets/catalog/promotions.gz"),
    ),
    (
        "legacy",
        "https://meta.prismlauncher.org/v1/net.minecraftforge/index.json",
        include_bytes!("../../assets/catalog/legacy.gz"),
    ),
    (
        "neo",
        "https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml",
        include_bytes!("../../assets/catalog/neo.gz"),
    ),
    (
        "neo1201",
        "https://maven.neoforged.net/releases/net/neoforged/forge/maven-metadata.xml",
        include_bytes!("../../assets/catalog/neo1201.gz"),
    ),
];

#[derive(Default)]
struct KnotIndex {
    games: HashMap<&'static str, HashSet<String>>,
    builds: HashMap<&'static str, Vec<LoaderVersion>>,
}
static KNOT: LazyLock<RwLock<KnotIndex>> = LazyLock::new(RwLock::default);
static SEED: Once = Once::new();
static REFRESH: Once = Once::new();
static REVISION: AtomicU64 = AtomicU64::new(0);

/// 读取有大小上限的压缩快照。无论磁盘还是内置数据都按相同结构校验。
pub(super) fn unpack(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut result = Vec::new();
    GzDecoder::new(bytes)
        .take(MAX_JSON + 1)
        .read_to_end(&mut result)?;
    ensure!(result.len() as u64 <= MAX_JSON, "版本目录过大。");
    Ok(result)
}

fn publish(key: &'static str, bytes: &[u8]) -> Result<()> {
    match key {
        "fabric" | "quilt" => {
            #[derive(serde::Deserialize)]
            struct Game {
                version: String,
            }
            let rows: Vec<Game> = serde_json::from_slice(bytes)?;
            let games: HashSet<_> = rows
                .into_iter()
                .map(|row| row.version)
                .filter(|id| valid_id(id))
                .collect();
            ensure!(!games.is_empty(), "加载器支持的游戏列表为空。");
            KNOT.write()
                .expect("加载器索引写锁异常")
                .games
                .insert(key, games);
        }
        "fabric-builds" | "quilt-builds" => {
            // 两家的元数据接口把当前加载器构建与目标游戏映射组合。浏览只取构建与主类，按独立的游戏列表筛选。
            let name = key.strip_suffix("-builds").expect("固定构建来源");
            let builds = loader::browse_knot(name, bytes)?;
            KNOT.write()
                .expect("加载器索引写锁异常")
                .builds
                .insert(name, builds);
        }
        "legacy" => loader::legacy_forge::load_catalog(key, bytes)?,
        // 官方仓库不可达时复用已核对游戏版本的 Prism 索引，不能用未验证的对象覆盖内存。
        "neo" | "neo1201" if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{') => {
            forge::load_prism_catalog(key, bytes)?;
        }
        _ => forge::load_catalog(key, bytes)?,
    }
    REVISION.fetch_add(1, Ordering::Release);
    Ok(())
}

/// 首次浏览只解压一次。后续打开和跨页面切换都读取已经按来源建好的内存索引。
pub(crate) fn revision() -> u64 {
    SEED.call_once(|| {
        for &(key, _, seed) in SOURCES {
            if let Err(error) = unpack(seed).and_then(|bytes| publish(key, &bytes)) {
                eprintln!("内置版本目录 {key} 无法读取，{error:#}");
            }
        }
    });
    REVISION.load(Ordering::Acquire)
}

pub(crate) fn loader_builds(mc: &str, kind: ModLoader) -> Option<Vec<LoaderVersion>> {
    revision();
    if !valid_id(mc) {
        return Some(Vec::new());
    }
    match kind {
        ModLoader::Fabric | ModLoader::Quilt => {
            let state = KNOT.read().expect("加载器索引读锁异常");
            let key = kind.id();
            if !state.games.get(key)?.contains(mc) {
                return Some(Vec::new());
            }
            Some(state.builds.get(key)?.clone())
        }
        ModLoader::Forge if loader::launchwrapper(mc, kind.id()) => {
            loader::legacy_forge::browse(mc)
        }
        ModLoader::Forge | ModLoader::NeoForge => forge::browse(mc, kind == ModLoader::Forge),
    }
}

fn cache_path(root: &Path, key: &str) -> Result<PathBuf> {
    checked_path(root, &format!("cache/loader-catalog/{key}"), false)
}

/// 首次进入版本相关页面时并发更新一次。命中有效缓存则复用，各来源独立完成。
pub(crate) fn warm(root: &Path, ctx: &egui::Context) {
    // 离线测试只读取随程序分发的索引，不启动后台网络任务。
    if cfg!(test) {
        return;
    }
    REFRESH.call_once(|| {
        let root = root.to_owned();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            revision();
            let run = || -> Result<()> {
                let client = async_client()?;
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                // 两个 NeoForge 分支共用一次备用请求，避免弱网下重复传输同一份全量清单。
                let prism = tokio::sync::OnceCell::new();
                runtime.block_on(futures_util::future::join_all(SOURCES.iter().map(
                    |&(key, address, _)| {
                        let (root, ctx, client, prism) = (&root, &ctx, &client, &prism);
                        async move {
                            if let Err(error) =
                                refresh(root, ctx, client, key, address, prism).await
                            {
                                eprintln!("后台更新加载器目录 {key} 失败，{error:#}");
                            }
                        }
                    },
                )));
                Ok(())
            };
            if let Err(error) = run() {
                eprintln!("无法启动加载器目录更新，{error:#}");
            }
        });
    });
}

async fn refresh(
    root: &Path,
    ctx: &egui::Context,
    client: &reqwest::Client,
    key: &'static str,
    address: &str,
    prism: &tokio::sync::OnceCell<Result<Vec<u8>>>,
) -> Result<()> {
    let path = cache_path(root, key);
    if let Ok(path) = &path
        && let Ok(bytes) = read_limited(path, MAX_JSON)
        && publish(key, &bytes).is_ok()
    {
        ctx.request_repaint();
        if std::fs::metadata(path)?
            .modified()
            .ok()
            .and_then(|stamp| SystemTime::now().duration_since(stamp).ok())
            .is_some_and(|age| age < Duration::from_secs(6 * 3600))
        {
            return Ok(());
        }
    }
    // 限制单个源的等待时间，超时不能使可用清单消失，也不把报错放进选择框。
    let primary = fetch(client, address).await.and_then(|bytes| {
        publish(key, &bytes)?;
        Ok(bytes)
    });
    let bytes = match &primary {
        Ok(bytes) => bytes,
        Err(error) if matches!(key, "neo" | "neo1201") => {
            eprintln!("NeoForge 仓库暂不可用，改用 Prism 更新版本列表，{error:#}");
            let bytes = prism
                .get_or_init(|| {
                    fetch(
                        client,
                        "https://meta.prismlauncher.org/v1/net.neoforged/index.json",
                    )
                })
                .await
                .as_ref()
                .map_err(|error| anyhow::anyhow!("Prism 索引不可用，{error:#}"))?;
            publish(key, bytes)?;
            bytes
        }
        Err(_) => return primary.map(|_| ()),
    };
    ctx.request_repaint();
    write_atomic(&path?, bytes)
}

async fn fetch(client: &reqwest::Client, address: &str) -> Result<Vec<u8>> {
    tokio::time::timeout(
        Duration::from_secs(12),
        download::loader(client, address, MAX_JSON),
    )
    .await
    .context("请求版本目录超时。")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_bundled_catalog_without_network() -> Result<()> {
        // 空缓存下覆盖原版、各现代加载器和两条独立的历史版本索引，不启动网络线程。
        let root = tempfile::tempdir()?;
        let start = std::time::Instant::now();
        let vanilla = crate::game::local_versions(root.path())?;
        assert!(vanilla.iter().any(|v| v["id"] == "1.21.1"));
        for (mc, kind) in [
            ("1.21.1", ModLoader::Fabric),
            ("1.21.1", ModLoader::Quilt),
            ("1.21.1", ModLoader::Forge),
            ("1.21.1", ModLoader::NeoForge),
            ("1.20.1", ModLoader::NeoForge),
            ("1.12.2", ModLoader::Forge),
        ] {
            let rows = loader_builds(mc, kind).expect("内置索引应存在");
            assert!(!rows.is_empty(), "{kind:?} {mc} 无可选构建");
        }
        assert!(
            loader_builds("rd-132211", ModLoader::Forge)
                .unwrap()
                .is_empty()
        );
        eprintln!("冷启动本地目录查询耗时 {:?}", start.elapsed());
        Ok(())
    }
}
