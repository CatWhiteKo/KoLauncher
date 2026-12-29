//! Forge 与 NeoForge 的官方安装器、隔离目录和客户端参数。安装前后使用相同的版本约束。
mod libraries;
mod neo;
mod server;
pub(crate) use server::install_forge_server;

use super::{
    LoaderVersion, check_kind, checked_path, download, field, file_sha1,
    launch::{Parts, STACK_SHADOW_PAGES, classpath, native},
    loader::{download_jar, numeric_version},
    matches_file,
    plan::Plan,
    read_limited, required_java, sha1, valid_id,
};
use crate::{
    io::{async_client, check_files, java_command, run, write_atomic, write_json},
    java,
    job::{FileAction, Job},
    mmc,
};
use anyhow::{Context, Result, bail, ensure};
use quick_xml::{Reader, events::Event};
use regex::Regex;
use reqwest::Client;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, LazyLock, RwLock},
    thread,
    time::{Duration, Instant},
};
use tempfile::{Builder, TempDir};
use walkdir::WalkDir;
use zip::ZipArchive;

const FORGE: &str = "https://maven.minecraftforge.net/net/minecraftforge/forge/";
const NEO: &str = "https://maven.neoforged.net/releases/net/neoforged/neoforge/";
const NEO_1201: &str = "https://maven.neoforged.net/releases/net/neoforged/forge/";
const MOD_LAUNCHER: &str = "cpw.mods.modlauncher.Launcher";
const PROMOTIONS: &str =
    "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";
const PROFILE_LIMIT: u64 = 4 * 1024 * 1024;
const JAR_LIMIT: u64 = 256 * 1024 * 1024;
const EXTRA_LIMIT: usize = 1024;

/// 仓库、组件坐标和安装器的文件名前缀必须来自同一处。1.20.1 的 NeoForge 仍以 forge 发布，
/// 但使用 net.neoforged 组和独立的发行源，不能把它替换成同编号的 Minecraft Forge。
#[derive(Clone, Copy)]
struct Repository {
    base: &'static str,
    group: &'static str,
    artifact: &'static str,
}

fn repository(mc: &str, forge: bool) -> Repository {
    match (forge, mc) {
        (true, _) => Repository {
            base: FORGE,
            group: "net.minecraftforge",
            artifact: "forge",
        },
        (false, "1.20.1") => Repository {
            base: NEO_1201,
            group: "net.neoforged",
            artifact: "forge",
        },
        (false, _) => Repository {
            base: NEO,
            group: "net.neoforged",
            artifact: "neoforge",
        },
    }
}

/// 版本会进入 Maven 路径。保留官方测试版后缀，禁止路径分隔符、查询串和额外进程参数。
fn valid_number(value: &str) -> bool {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A[0-9]{1,4}(?:\.[0-9]{1,6}){1,4}(?:-(?:alpha|beta|rc)[0-9]*)?\z")
            .expect("固定 Forge 版本格式")
    });
    VERSION.is_match(value)
}

impl Repository {
    /// 下载和服务端入口必须共用仓库坐标，避免把同编号的两个加载器混用。
    fn coordinate(self, mc: &str, version: &str) -> String {
        if self.artifact == "forge" {
            format!("{mc}-{version}")
        } else {
            version.to_owned()
        }
    }
}

/// Forge 构建包含完整游戏版本和连字符。NeoForge 的前缀按两代官方编号规则精确匹配。
fn build_prefix(mc: &str, repo: Repository) -> Option<String> {
    if !valid_number(mc) || mc.contains('-') {
        // 安装器只支持正式游戏版本，不能把某个快照映射到同名正式版的加载器。
        return None;
    }
    if repo.artifact == "forge" {
        return Some(format!("{mc}-"));
    }
    match numeric_version(mc)?.as_slice() {
        [1, minor] if *minor >= 21 => Some(format!("{minor}.0.")),
        [1, minor, patch] if (*minor, *patch) >= (20, 2) => Some(format!("{minor}.{patch}.")),
        // 年号版的第三段是 Minecraft 热修复号，第四段才是加载器构建号。26.1 不包含 26.1.2。
        [year, update] if *year >= 26 => Some(format!("{year}.{update}.0.")),
        [year, update, patch] if *year >= 26 => Some(format!("{year}.{update}.{patch}.")),
        _ => None,
    }
}

/// 保留 Forge 的自动安装语义。先取官方 recommended，再取 latest，测试版不能自动入选。
async fn forge_preferred(client: &Client, mc: &str) -> Result<Option<String>> {
    let bytes = download::loader(client, PROMOTIONS, PROFILE_LIMIT).await?;
    let body: Value = serde_json::from_slice(&bytes)?;
    preferred(&body, mc)
}

/// 安装从官方请求读取，浏览从快照读取，二者都只认当前游戏的稳定推荐构建。
fn preferred(body: &Value, mc: &str) -> Result<Option<String>> {
    let promos = body["promos"]
        .as_object()
        .context("Forge 推荐版本目录无效。")?;
    Ok(["recommended", "latest"]
        .into_iter()
        .filter_map(|key| promos.get(&format!("{mc}-{key}"))?.as_str())
        .find(|version| valid_number(version) && !version.contains('-'))
        .map(str::to_owned))
}

/// 比较构建号时按十进制分段，避免把 47.4.9 排在 47.4.28 前。同一构建依次为正式版、RC、Beta、Alpha。
const STABLE: u8 = 3;

fn build_key(raw: &str, prefix: &str, forge: bool) -> Option<(Vec<u32>, u8, u32, String)> {
    let tail = raw.strip_prefix(prefix)?;
    let version = if forge { tail } else { raw };
    if !valid_number(version) {
        // 例如 26.1.0.0-alpha.1+snapshot-1 只适用于特定快照，不能显示在正式游戏版本下。
        return None;
    }
    let (base, suffix) = version.split_once('-').unwrap_or((version, ""));
    if !forge && tail.split('-').next()?.contains('.') {
        return None;
    }
    let split = suffix
        .find(|c: char| c.is_ascii_digit())
        .unwrap_or(suffix.len());
    let (label, number) = suffix.split_at(split);
    let stage = match label {
        "" => STABLE,
        "rc" => 2,
        "beta" => 1,
        "alpha" => 0,
        _ => return None,
    };
    let rank = if number.is_empty() {
        0
    } else {
        number.parse().ok()?
    };
    Some((numeric_version(base)?, stage, rank, version.to_owned()))
}

/// 只读取目标 Maven 组件的 metadata/versioning/versions/version。错误页或截断的 XML 不能视为无可用版本。
fn read_catalog(xml: &[u8], repo: Repository, mut visit: impl FnMut(&str)) -> Result<()> {
    let mut reader = Reader::from_str(std::str::from_utf8(xml)?);
    let (mut group_ok, mut artifact_ok, mut has_builds) = (false, false, false);
    let mut depth = 0usize;
    loop {
        match reader.read_event()? {
            Event::Start(tag) => match (depth, tag.name().as_ref()) {
                (0, b"metadata") | (1, b"versioning") | (2, b"versions") => depth += 1,
                (1, b"groupId") => group_ok = reader.read_text(tag.name())?.trim() == repo.group,
                (1, b"artifactId") => {
                    artifact_ok = reader.read_text(tag.name())?.trim() == repo.artifact
                }
                (3, b"version") => {
                    let value = reader.read_text(tag.name())?;
                    has_builds |= !value.trim().is_empty();
                    visit(value.trim());
                }
                _ => {
                    // latest 和 release 指向整个 Maven 项目，可能属于另一个游戏版本，不能用于推荐。
                    reader.read_to_end(tag.name())?;
                }
            },
            Event::End(_) => {
                depth = depth.checked_sub(1).context("加载器版本目录结构无效。")?;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    ensure!(
        depth == 0 && group_ok && artifact_ok && has_builds,
        "加载器版本目录不完整或组件不匹配。"
    );
    Ok(())
}

type BuildKey = (Vec<u32>, u8, u32, String);

/// 按构建号与预览阶段排序去重。推荐标志在查询时单独添加，推荐表更新无需重新解析 XML。
fn sorted_builds(builds: BTreeSet<BuildKey>) -> Vec<LoaderVersion> {
    builds
        .into_iter()
        .rev()
        .map(|(_, stage, _, version)| LoaderVersion {
            version,
            recommended: false,
            preview: stage != STABLE,
        })
        .collect()
}

/// 仅对需要下载并核验的目标前缀做筛选，安装不读取浏览缓存。
fn catalog(xml: &[u8], prefix: &str, repo: Repository) -> Result<Vec<LoaderVersion>> {
    let mut builds = BTreeSet::new();
    read_catalog(xml, repo, |raw| {
        if let Some(key) = build_key(raw, prefix, repo.artifact == "forge") {
            builds.insert(key);
        }
    })?;
    Ok(sorted_builds(builds))
}

/// 三个仓库各自按完整的 Maven 游戏前缀分组。共享构建切片使读锁只覆盖一次查表。
type BrowseIndex = HashMap<String, Arc<[LoaderVersion]>>;
#[derive(Default)]
struct Catalogs {
    repositories: HashMap<&'static str, BrowseIndex>,
    promotions: Value,
}
static CATALOGS: LazyLock<RwLock<Catalogs>> = LazyLock::new(RwLock::default);

/// 先在锁外构建整份快照，校验通过才换入对应仓库，某一源失败不影响其他源。
pub(super) fn load_catalog(key: &str, bytes: &[u8]) -> Result<()> {
    let repo = match key {
        "forge" => repository("", true),
        "neo" => repository("", false),
        "neo1201" => repository("1.20.1", false),
        "promotions" => {
            let body: Value = serde_json::from_slice(bytes)?;
            ensure!(
                body["promos"]
                    .as_object()
                    .is_some_and(|map| !map.is_empty()),
                "Forge 推荐版本目录无效。"
            );
            CATALOGS.write().expect("Forge 索引写锁异常").promotions = body;
            return Ok(());
        }
        _ => bail!("未知的 Forge 版本来源。"),
    };
    let forge = repo.artifact == "forge";
    let mut groups: HashMap<String, BTreeSet<BuildKey>> = HashMap::new();
    read_catalog(bytes, repo, |raw| {
        // Forge 保留游戏号后的连字符，NeoForge 截到构建号之前，保留热修复号和分隔点。
        let boundary = if forge { raw.find('-') } else { raw.rfind('.') };
        let Some(end) = boundary else { return };
        let prefix = &raw[..=end];
        if let Some(build) = build_key(raw, prefix, forge) {
            groups.entry(prefix.to_owned()).or_default().insert(build);
        }
    })?;
    publish_groups(repo, groups)
}

/// Maven 暂不可达时按 Prism 声明的游戏版本精确分组。只取构建号，忽略所有安装参数和下载地址。
pub(super) fn load_prism_catalog(key: &str, bytes: &[u8]) -> Result<()> {
    let index: Value = serde_json::from_slice(bytes)?;
    ensure!(
        index["uid"] == "net.neoforged" && index["formatVersion"] == 1,
        "NeoForge 组件标识无效。"
    );
    let old_branch = key == "neo1201";
    let repo = repository(if old_branch { "1.20.1" } else { "" }, false);
    let mut groups: HashMap<String, BTreeSet<BuildKey>> = HashMap::new();
    for row in index["versions"]
        .as_array()
        .context("缺少 NeoForge 构建目录。")?
    {
        let Some([game]) = row["requires"].as_array().map(Vec::as_slice) else {
            continue;
        };
        let Some(mc) = game["equals"].as_str() else {
            continue;
        };
        if game["uid"] != "net.minecraft" || (mc == "1.20.1") != old_branch {
            continue;
        }
        let Some(prefix) = build_prefix(mc, repo) else {
            continue;
        };
        let raw = field(row, "version")?;
        // 1.20.1 的 Maven 坐标在构建号前额外包含游戏版本。
        let full = if old_branch && !raw.starts_with(&prefix) {
            format!("{prefix}{raw}")
        } else {
            raw.to_owned()
        };
        if let Some(build) = build_key(&full, &prefix, old_branch) {
            groups.entry(prefix).or_default().insert(build);
        }
    }
    publish_groups(repo, groups)
}

fn publish_groups(repo: Repository, groups: HashMap<String, BTreeSet<BuildKey>>) -> Result<()> {
    ensure!(!groups.is_empty(), "加载器索引没有可用构建。");
    let index = groups
        .into_iter()
        .map(|(prefix, builds)| (prefix, Arc::from(sorted_builds(builds))))
        .collect();
    let old = CATALOGS
        .write()
        .expect("Forge 索引写锁异常")
        .repositories
        .insert(repo.base, index);
    // 批量释放旧切片也放在锁外，避免阻塞用户切换版本。
    drop(old);
    Ok(())
}

/// 当前仓库尚未就绪返回 None，已知不适用或没有匹配构建返回空列表。
pub(super) fn browse(mc: &str, forge: bool) -> Option<Vec<LoaderVersion>> {
    let repo = repository(mc, forge);
    let Some(prefix) = build_prefix(mc, repo) else {
        return Some(Vec::new());
    };
    let (rows, wanted) = {
        let state = CATALOGS.read().expect("Forge 索引读锁异常");
        let rows = state.repositories.get(repo.base)?.get(&prefix).cloned();
        let wanted = if forge {
            preferred(&state.promotions, mc).ok().flatten()
        } else {
            None
        };
        (rows, wanted)
    };
    let mut list = rows.as_deref().unwrap_or_default().to_vec();
    mark_preferred(&mut list, wanted.as_deref());
    Some(list)
}

/// 推荐表可能先于 Maven 更新，只有已发布且稳定的构建才可标为推荐。
fn mark_preferred(list: &mut [LoaderVersion], wanted: Option<&str>) {
    let selected = wanted
        .and_then(|version| {
            list.iter()
                .position(|row| !row.preview && row.version == version)
        })
        .or_else(|| list.iter().position(|row| !row.preview));
    if let Some(index) = selected {
        list[index].recommended = true;
    }
}

/// 空集合表示该游戏没有兼容构建，网络和清单错误由调用者展示。仅含测试版时必须等待用户主动选择。
pub(super) async fn versions(client: &Client, mc: &str, forge: bool) -> Result<Vec<LoaderVersion>> {
    let repo = repository(mc, forge);
    let Some(prefix) = build_prefix(mc, repo) else {
        return Ok(Vec::new());
    };
    let xml = download::loader(
        client,
        &format!("{}maven-metadata.xml", repo.base),
        PROFILE_LIMIT,
    )
    .await?;
    let mut list = catalog(&xml, &prefix, repo)?;
    if list.iter().any(|item| !item.preview) {
        // 官方推荐也必须出现在当前游戏版本的构建目录里，推荐记录滞后时再取最高稳定版。
        let preferred = if forge {
            forge_preferred(client, mc).await?
        } else {
            None
        };
        mark_preferred(&mut list, preferred.as_deref());
    }
    Ok(list)
}

/// 整合包明确指定版本时不会进入自动选择。Forge 继续只查官方推荐接口，NeoForge 共用可选列表。
async fn recommended(client: &Client, mc: &str, forge: bool) -> Result<String> {
    if forge {
        return forge_preferred(client, mc)
            .await?
            .context("没有适用于当前游戏版本的 Forge 稳定版。");
    }
    versions(client, mc, false)
        .await?
        .into_iter()
        .find(|item| item.recommended)
        .map(|item| item.version)
        .context("没有适用于当前游戏版本的 NeoForge 稳定版。")
}

/// 只读取已验摘要安装器根目录的固定清单，不把任意 ZIP 路径展开到磁盘。
fn installer_file(bytes: &[u8], name: &str) -> Result<Vec<u8>> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).context("无法打开 Forge 安装器。")?;
    let entry = archive
        .by_name(name)
        .with_context(|| format!("加载器安装器缺少 {name}。"))?;
    let size = entry.size();
    ensure!(
        entry.is_file() && (1..=PROFILE_LIMIT).contains(&size),
        "安装器内配置异常。"
    );
    let mut raw = Vec::with_capacity(size as usize);
    entry.take(size + 1).read_to_end(&mut raw)?;
    ensure!(raw.len() as u64 == size, "安装器内配置长度不符。");
    Ok(raw)
}

/// JSON 和服务端启动参数都只从通过整包校验的安装器中读取。
fn installer_profile(bytes: &[u8], name: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&installer_file(bytes, name)?)?)
}

/// 先从官方仓库取得摘要，再按所选 Maven 来源下载。整合包只能提供版本号。
async fn maven_installer(
    client: &Client,
    neo_root: Option<&Path>,
    address: &str,
    name: &str,
    integrity: Option<(u64, String)>,
    job: &Job,
) -> Result<Vec<u8>> {
    // NeoForge 的体积和摘要来自已经核对坐标的 Prism 记录，两种传输方式共用同一文件进度项。
    let (size, expected) = if let Some((size, hash)) = integrity {
        (Some(size), hash)
    } else {
        (None, download::maven_sha1(client, address).await?)
    };
    // 先从可信来源取得本次摘要，再检查本机安装器。不同构建即使文件名相同也不能混用。
    if let Some(root) = neo_root {
        match neo::cached_installer(root, size, &expected) {
            Ok(Some(bytes)) => {
                job.check()?;
                job.track_file(name, bytes.len() as u64, FileAction::Reuse)
                    .finish();
                return Ok(bytes);
            }
            Ok(None) => (),
            Err(error) => eprintln!("无法读取 NeoForge 安装器缓存，将重新下载，{error:#}"),
        }
    }
    let progress = job.track_file(name, size.unwrap_or(0), FileAction::Download);
    let tracked = job.tracks_install().then_some(&progress);
    let installer = if let Some(size) = size {
        neo::download_verified(client, address, size, &expected, tracked, job).await?
    } else {
        download_jar(
            client,
            address,
            64 * 1024 * 1024,
            tracked,
            (job, &expected, false),
        )
        .await?
    };
    ensure!(
        size.is_none_or(|n| installer.len() as u64 == n) && sha1(&installer)? == expected,
        "加载器安装器大小或 SHA-1 校验失败。"
    );
    // 缓存只用于下一次安装。空间不足或缓存目录不可用时仍可使用本次校验通过的正文。
    job.check()?;
    if let Some(root) = neo_root
        && let Err(error) = neo::cache_installer(root, &expected, &installer)
    {
        eprintln!("无法缓存 NeoForge 安装器，{error:#}");
    }
    progress.received(installer.len() as u64);
    progress.finish();
    Ok(installer)
}

/// 先按游戏版本重建官方坐标。NeoForge 优先用 Prism 核对镜像用的大小与摘要。
async fn fetch(
    root: &Path,
    mc: &str,
    loader: &str,
    version: &str,
    job: &Job,
) -> Result<(String, Vec<u8>, Value)> {
    let client = async_client()?;
    let forge = loader == "forge";
    let version = if version.is_empty() {
        recommended(&client, mc, forge).await?
    } else {
        version.to_owned()
    };
    ensure!(valid_number(&version), "加载器版本格式无效。");
    // MMC 组件只保存构建号。访问仓库时才补回属于 Maven 工件的游戏版本前缀。
    let repo = repository(mc, forge);
    let coordinate = repo.coordinate(mc, &version);
    let name = format!("{}-{coordinate}-installer.jar", repo.artifact);
    let address = format!("{}{coordinate}/{name}", repo.base);
    let integrity = if job.mirror() && !forge && repo.artifact == "neoforge" {
        match neo::installer_integrity(&client, mc, &version, &address).await {
            Ok(value) => Some(value),
            Err(error) => {
                job.check()?;
                eprintln!("无法核对 Prism 安装器摘要，改用官方仓库，{error:#}");
                None
            }
        }
    } else {
        None
    };
    let installer = maven_installer(
        &client, (!forge).then_some(root), &address, &name, integrity, job,
    )
    .await?;
    let profile = installer_profile(&installer, "version.json")?;
    Ok((version, installer, profile))
}

/// 两种安装都校验安装包身份。服务端启动依据官方服务端文件，无需依赖某个客户端主类名。
fn check_identity(profile: &Value, mc: &str, loader: &str, version: &str) -> Result<()> {
    // 1.20.1 的 NeoForge 使用 Forge 风格的客户端 ID，锁中的加载器类型则始终保持 neoforge。
    let expected = match (loader, mc) {
        ("forge", _) | ("neoforge", "1.20.1") => format!("{mc}-forge-{version}"),
        ("neoforge", _) => format!("neoforge-{version}"),
        _ => bail!("加载器名称无效。"),
    };
    // 两家 1.20.1 客户端的 ID 和入口可能相同。以独立的 FancyModLoader 工件核对来源，
    // 确保被改过加载器标识的本地锁既不能冒充 Forge，也不能冒充 NeoForge。
    if mc == "1.20.1" {
        let neo = profile["libraries"]
            .as_array()
            .context("缺少加载器依赖清单。")?
            .iter()
            .any(|lib| {
                lib["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("net.neoforged.fancymodloader:loader:"))
            });
        ensure!(
            neo == (loader == "neoforge"),
            "1.20.1 的加载器组件与客户端依赖不一致。"
        );
    }
    ensure!(
        valid_number(mc)
            && valid_number(version)
            && profile["id"] == expected
            && profile["inheritsFrom"] == mc,
        "安装器版本与当前游戏或加载器不一致。"
    );
    Ok(())
}

/// 客户端安装和启动保留原有主类、依赖和参数约束。
fn check_entry<'a>(profile: &'a Value, mc: &str, loader: &str, version: &str) -> Result<&'a str> {
    check_identity(profile, mc, loader, version)?;
    let main = field(profile, "mainClass")?;
    // 只有 1.13 至 1.16 的 Forge 使用独立 ModLauncher。要求官方客户端和 ModLauncher 同时在清单内，
    // 后续仍会按各自的 Maven 路径、字节数及 SHA-1 校验，不能仅凭一个可伪造的主类名放行。
    if main == MOD_LAUNCHER {
        let libs = profile["libraries"]
            .as_array()
            .context("缺少 Forge 客户端依赖。")?;
        let client = format!("net.minecraftforge:forge:{mc}-{version}");
        ensure!(
            loader == "forge"
                && matches!(
                    numeric_version(mc).as_deref(),
                    Some([1, 13..=16] | [1, 13..=16, _])
                )
                && libs.iter().any(|lib| lib["name"] == client)
                && libs.iter().any(|lib| lib["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("cpw.mods:modlauncher:"))),
            "Forge 客户端或 ModLauncher 依赖不匹配。"
        );
        modlauncher_jvm(&profile["arguments"])?;
        game_arguments(&profile["arguments"], mc, version, true)?;
    }
    ensure!(
        main == MOD_LAUNCHER
            || main == "cpw.mods.bootstraplauncher.BootstrapLauncher"
            || (loader == "forge" && main == "net.minecraftforge.bootstrap.ForgeBootstrap")
            || (loader == "neoforge"
                && mc != "1.20.1"
                && main == "net.neoforged.fml.startup.Client"),
        "加载器版本、客户端入口与当前游戏不匹配。"
    );
    Ok(main)
}

/// 重新探测并核对已确认的程序，而不是重新选版。下载期间更换入口或原地升级均须重新选择。
fn run_installer(
    selected: &java::Runtime,
    recommended: u32,
    work: &Path,
    server: Option<&Path>,
    job: &Job,
) -> Result<()> {
    let runtime = java::probe(&selected.path, job)?;
    ensure!(
        runtime == *selected && runtime.compatible(selected.major),
        "所选 Java {} 已变化或不可用，请重新选择。",
        selected.major
    );
    job.check()?;
    let mut command = java_command(&runtime.path);
    for variable in ["HOME", "APPDATA", "LOCALAPPDATA", "USERPROFILE"] {
        command.env(variable, work);
    }
    command
        .current_dir(work)
        .arg("-Djava.awt.headless=true")
        .arg(format!("-Duser.home={}", native(work)?))
        .stdin(Stdio::null());
    if let Some(target) = server {
        // 服务端任务的临时目录只承载安装器、临时文件和诊断输出，发布目录不带这些私有文件。
        server::configure(&mut command, work)?;
        command
            .args(["-jar", "installer.jar", "--installServer"])
            .arg(target);
    } else {
        command
            .args(["-jar", "installer.jar", "--installClient"])
            .arg(work)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    }
    let mut child = command
        .spawn()
        .context("无法启动加载器安装程序，请检查 Java 设置。")?;

    // 官方安装器负责生成补丁。取消时只终止此次任务创建的进程，待其退出后再释放临时目录。
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                // 取消不作为失败。只有安装器实际报错才提示核对版本，正常结束不打断后续启动。
                job.check()?;
                if status.success() {
                    return Ok(());
                }
                if server.is_some() {
                    bail!("服务端安装器退出（{status}）。{}", server::diagnostic(work));
                }
                if runtime.major != recommended {
                    bail!(
                        "官方加载器安装失败（{status}）。本次选用 Java {}，游戏推荐 Java {recommended}。请核对 Java 版本和 Maven 站点连接。",
                        runtime.major
                    );
                }
                bail!("官方加载器安装失败（{status}），请检查 Java 和 Maven 站点连接。");
            }
            Ok(None) => {}
            Err(reason) => {
                // 无法确认进程状态时也先回收自己的安装器，防止它继续写入即将释放的临时目录。
                let _ = child.kill();
                let _ = child.wait();
                return Err(reason).context("读取加载器安装进程状态失败。");
            }
        }
        if job.cancelled() || start.elapsed() >= Duration::from_secs(20 * 60) {
            child.kill()?;
            child.wait()?;
            job.check()?;
            bail!("加载器安装超时。");
        }
        thread::sleep(Duration::from_millis(120));
    }
}

/// Java 安装器只获得空白启动器档案及本次原版客户端的副本，不能直接改写共享游戏目录。
pub(super) fn prepare(
    root: &Path,
    config: &Path,
    mc: &str,
    loader: &str,
    version: &str,
    java: &java::Runtime,
    job: &Job,
) -> Result<TempDir> {
    ensure!(
        valid_number(mc) && (version.is_empty() || valid_number(version)),
        "Forge 或 NeoForge 版本无效。"
    );
    let instance = config.parent().context("无法定位实例配置目录。")?;
    let bytes = read_limited(
        &checked_path(instance, "version.json", false)?,
        PROFILE_LIMIT,
    )?;
    let vanilla: Value = serde_json::from_slice(&bytes)?;
    ensure!(vanilla["id"] == mc, "加载器与本机游戏版本不一致。");
    let plan = Plan::parse(&vanilla)?;
    let major = required_java(&vanilla)?;
    // 客户端不因版本不同阻止安装；服务端在自己的入口继续精确核对清单版本。
    ensure!(
        !java.portable && java::Requirement::Game(major).accepts(java),
        "所选 Java 不可用，请检查运行时路径和架构。"
    );
    let client_path = format!("versions/{mc}/{mc}.jar");
    let client = plan
        .files
        .iter()
        .find(|file| file.path == client_path)
        .context("找不到原版客户端。")?;
    let size = client.size.context("原版客户端大小无效。")?;
    let source = checked_path(root, &client_path, false)?;
    ensure!(
        source.metadata()?.len() == size,
        "游戏文件缺失或已损坏，请先修复。"
    );

    let title = if loader == "forge" {
        "Forge"
    } else {
        "NeoForge"
    };
    job.progress(&format!("获取 {title} 安装器"), 0, 0);
    let (version, installer, profile) = run(job, fetch(root, mc, loader, version, job))?;
    check_entry(&profile, mc, loader, &version)?;
    job.check()?;

    // 安装器和生成物使用同一磁盘上的独立目录，只有验证通过的依赖目录进入最终运行位置。
    let forge_root = checked_path(root, "forge", true)?;
    fs::create_dir_all(&forge_root)?;
    let staging = Builder::new().prefix(".install-").tempdir_in(&forge_root)?;
    let work = staging.path();
    write_atomic(&work.join("launcher_profiles.json"), br#"{"profiles":{}}"#)?;
    write_atomic(&work.join(format!("versions/{mc}/{mc}.json")), &bytes)?;
    let copy = work.join(&client_path);
    fs::copy(source, &copy)?;
    ensure!(
        matches_file(&copy, size, &client.sha1, job)?,
        "原版客户端校验失败，请修复实例。"
    );
    write_atomic(&work.join("installer.jar"), &installer)?;
    // NeoForge 的官方源也通过并发队列预取。是否允许向镜像发起请求仍由 Maven 偏好决定。
    if loader == "neoforge" || job.mirror() {
        // 两份依赖表均来自刚刚核实的安装器，预下载仅写入本次独占的暂存目录。
        let installation = installer_profile(&installer, "install_profile.json")?;
        run(
            job,
            libraries::prepare(root, work, &installation, &profile, title, job),
        )?;
    }
    drop(installer);
    job.progress(&format!("安装 {title} {version} 并应用客户端补丁"), 0, 0);
    run_installer(java, major, work, None, job)?;

    // 发布前按真正的启动规则验证所有依赖和参数。失败时保留先前的加载器配置。
    job.progress(&format!("校验 {title} 客户端依赖"), 0, 0);
    let output = Builder::new()
        .prefix("ko-")
        .rand_bytes(6)
        .tempdir_in(&forge_root)?;
    let runtime = output
        .path()
        .file_name()
        .and_then(|s| s.to_str())
        .context("无法编码加载器目录名。")?;
    fs::rename(
        checked_path(work, "libraries", true)?,
        output.path().join("libraries"),
    )?;
    let mut lock = json!({"minecraft":mc,"loader":loader,"version":version,"runtime":runtime,"profile":profile});
    let mut parts = Parts::default();
    apply(root, mc, &lock, &mut parts, job)?;
    // 某些版本只在安装阶段生成补丁客户端，运行时由加载器通过 libraryDirectory 查找。
    // 它们未出现在 version.json 的类路径中，应另行记账，不能直接追加到 JVM 类路径。
    lock["generated"] = generated_jars(&output.path().join("libraries"), &parts.classpath, job)?;
    job.check()?;
    write_json(config, &lock)?;
    // 运行时目录是本轮新建的，所有权与外层实例一起提交。旧实例和共享原版目录从不参与回收。
    Ok(output)
}

/// 仅扫描本次通过校验的官方安装器独占目录。不进入游戏实例、模组目录或既有的 Forge 运行目录。
fn generated_jars(base: &Path, declared: &[PathBuf], job: &Job) -> Result<Value> {
    let mut records = Vec::new();
    job.progress("记录加载器补丁文件", 0, 0);
    for item in WalkDir::new(base)
        .follow_root_links(false)
        .sort_by_file_name()
    {
        job.check()?;
        let item = item.context("无法读取加载器安装结果。")?;
        let path = item.path();
        let directory = item.file_type().is_dir();
        check_kind(path, directory)?;
        if directory
            || declared.iter().any(|file| file == path)
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
        {
            continue;
        }
        // 锁定相对于 libraries 的路径。和启动时一样逐级拒绝链接、目录穿越和特殊设备路径。
        let relative = path
            .strip_prefix(base)?
            .to_str()
            .context("加载器补丁路径无法编码。")?;
        let relative = relative.replace(std::path::MAIN_SEPARATOR, "/");
        let size = path.metadata()?.len();
        ensure!(
            records.len() < EXTRA_LIMIT
                && (1..=JAR_LIMIT).contains(&size)
                && checked_path(base, &relative, false)? == path,
            "加载器补丁数量、路径或大小异常。"
        );
        let sha1 = file_sha1(path, size, job)?.context("记录摘要时加载器补丁已变化。")?;
        records.push(json!({"path":relative, "size":size, "sha1":sha1}));
    }
    Ok(Value::Array(records))
}

/// 已经记录补丁的实例必须重验这些文件。没有该记录时仍按官方清单核验，不能把磁盘现状当成可信基线。
fn verify_generated(lock: &Value, base: &Path, job: &Job) -> Result<()> {
    let Some(records) = lock.get("generated") else {
        return Ok(());
    };
    let records = records
        .as_array()
        .filter(|items| items.len() <= EXTRA_LIMIT)
        .context("加载器补丁记录无效。")?;
    // 没有额外补丁时不切换进度阶段。补丁只需核验，不能进入 JVM 类路径。
    if records.is_empty() {
        return Ok(());
    }
    check_files(records, "校验加载器补丁", job, |item| {
        // 每项都从独占目录重新检查路径，并按安装时锁定的长度及摘要核验完整内容。
        let relative = field(item, "path")?;
        let size = item["size"].as_u64().context("加载器补丁缺少长度。")?;
        let path = checked_path(base, relative, false)?;
        ensure!(
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
                && (1..=JAR_LIMIT).contains(&size)
                && matches_file(&path, size, field(item, "sha1")?, job)?,
            "加载器补丁 {relative} 缺失或校验失败，请修复实例。"
        );
        Ok(())
    })?;
    Ok(())
}

/// 恢复官方坐标，按清单顺序返回通过核验的 JAR。不能将未声明的本地文件加入模块路径。
fn dependencies(profile: &Value, base: &Path, job: &Job) -> Result<Vec<PathBuf>> {
    let libs = profile["libraries"]
        .as_array()
        .context("加载器缺少依赖列表。")?;
    ensure!(
        (1..=256).contains(&libs.len()),
        "加载器依赖清单为空或过大。"
    );
    // 先按声明顺序核对坐标与官方路径，并在整个批次中拒绝大小写不同的重复目标。
    let mut seen = HashSet::with_capacity(libs.len());
    let mut pending = Vec::with_capacity(libs.len());
    for library in libs {
        job.check()?;
        let name = field(library, "name")?;
        let (relative, _) = mmc::gradle(name)?;
        let artifact = &library["downloads"]["artifact"];
        ensure!(
            artifact["path"] == relative && seen.insert(relative.to_ascii_lowercase()),
            "加载器依赖缺失或校验失败，{name}。"
        );
        pending.push((name, relative, artifact));
    }

    // 同一任务内并行检查各级目录及文件正文，按输入顺序还原类路径，避免改变模块覆盖关系。
    check_files(
        &pending,
        "校验加载器依赖",
        job,
        |(name, relative, artifact)| {
            let hash = field(artifact, "sha1")?.to_ascii_lowercase();
            let size = artifact["size"]
                .as_u64()
                .context("Forge 依赖缺少文件大小。")?;
            let path = checked_path(base, relative, false)?;
            // 外部安装器自行获取的依赖只记录本机校验结果，不将其重复计入启动器下载量。
            let activity = job.track_file(relative, size, FileAction::Verify);
            ensure!(
                (1..=JAR_LIMIT).contains(&size) && matches_file(&path, size, &hash, job)?,
                "加载器依赖缺失或校验失败，{name}。"
            );
            activity.finish();
            Ok(path)
        },
    )
}

/// 限定为客户端启动目标、游戏版本和加载器信息。游戏账号、令牌以及目录仍由原版参数负责。
fn game_arguments(args: &Value, mc: &str, version: &str, modlauncher: bool) -> Result<Vec<String>> {
    // 以键值对为单位解析，尾部没有配对的参数必须整体拒绝。
    let (pairs, remainder) = args["game"]
        .as_array()
        .context("加载器缺少客户端参数。")?
        .as_chunks::<2>();
    ensure!(
        (1..=16).contains(&pairs.len()) && remainder.is_empty(),
        "加载器游戏参数不完整。"
    );
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for [key, value] in pairs {
        let key = key.as_str().context("加载器参数名无效。")?;
        let value = value.as_str().context("加载器参数值无效。")?;
        let valid = match key {
            // ModLauncher 的客户端目标不能混用 BootstrapLauncher 的目标或任意服务端目标。
            "--launchTarget" if modlauncher => value == "fmlclient",
            "--fml.forgeGroup" if modlauncher => value == "net.minecraftforge",
            "--fml.neoForgeVersion" | "--fml.forgeVersion" => value == version,
            "--fml.fmlVersion" | "--fml.neoFormVersion" | "--fml.mcpVersion" => {
                value.len() <= 96 && valid_id(value)
            }
            "--fml.mcVersion" => value == mc,
            "--fml.forgeGroup" => matches!(value, "net.minecraftforge" | "net.neoforged"),
            "--launchTarget" => matches!(value, "forgeclient" | "forge_client" | "neoforgeclient"),
            _ => false,
        };
        ensure!(
            valid && seen.insert(key),
            "此加载器版本包含尚未支持的游戏参数。"
        );
        result.extend([key.to_owned(), value.to_owned()]);
    }
    if modlauncher {
        let required = [
            "--launchTarget",
            "--fml.forgeVersion",
            "--fml.mcVersion",
            "--fml.forgeGroup",
            "--fml.mcpVersion",
        ];
        ensure!(
            seen.len() == required.len() && required.iter().all(|key| seen.contains(key)),
            "Forge ModLauncher 客户端参数不完整。"
        );
    }
    Ok(result)
}

/// 这个阶段的 Minecraft 使用 Java 8。某些 Forge 清单还附带新版 Java 的模块参数以及忽略
/// 未知选项的开关。只认官方的四种固定字符串，不将这些 Java 8 无需的选项带入实际启动命令。
fn modlauncher_jvm(args: &Value) -> Result<()> {
    let Some(jvm) = args.get("jvm") else {
        return Ok(());
    };
    let flags = jvm.as_array().context("ModLauncher JVM 参数格式无效。")?;
    ensure!(
        flags.len() <= 4
            && flags.iter().all(|flag| matches!(
                flag.as_str(),
                Some(
                    "-XX:+IgnoreUnrecognizedVMOptions"
                        | "--add-exports=java.base/sun.security.util=ALL-UNNAMED"
                        | "--add-exports=jdk.naming.dns/com.sun.jndi.dns=java.naming"
                        | "--add-opens=java.base/java.util.jar=ALL-UNNAMED"
                )
            )),
        "ModLauncher 包含未经支持的 JVM 选项。"
    );
    Ok(())
}

/// 允许官方模块开放列表，拒绝主类、额外代理以及未经校验的类路径。
pub(super) fn jvm_arguments(
    args: &Value,
    mc: &str,
    base: &Path,
    paths: &[PathBuf],
) -> Result<Vec<String>> {
    static NAMES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A-D(?:ignoreList|mergeModules)=[a-zA-Z0-9_.+,-]{1,4096}\z")
            .expect("固定模块名格式")
    });
    let Some(items) = args.get("jvm") else {
        return Ok(Vec::new());
    };
    let list = items.as_array().context("加载器 JVM 参数无效。")?;
    ensure!(list.len() <= 64, "加载器 JVM 参数过多。");
    let mut iter = list.iter();
    let mut result = Vec::new();
    while let Some(item) = iter.next() {
        let key = item
            .as_str()
            .context("加载器 JVM 选项不是字符串。")?
            .replace("${version_name}", mc);
        if matches!(
            key.as_str(),
            "-Djava.net.preferIPv6Addresses=system"
                | "-XX:+UseCompactObjectHeaders"
                | STACK_SHADOW_PAGES
        ) || NAMES.is_match(&key)
        {
            result.push(key);
            continue;
        }
        // NeoForge 1.20.1 以逗号列出插件层和游戏层的 JAR 文件名。每个名称必须精确对应一个
        // 已验证的依赖，不接收额外的绝对路径、目录跳转、通配符或 JVM 参数。
        if let Some(names) = key
            .strip_prefix("-Dfml.pluginLayerLibraries=")
            .or_else(|| key.strip_prefix("-Dfml.gameLayerLibraries="))
        {
            ensure!(
                names.is_empty()
                    || (names.len() <= 4096
                        && names.split(',').all(|name| {
                            valid_id(name)
                                && name.ends_with(".jar")
                                && paths
                                    .iter()
                                    .filter(|path| path.file_name().is_some_and(|n| n == name))
                                    .count()
                                    == 1
                        })),
                "加载器层包含未验证的 JAR 文件。"
            );
            result.push(key);
            continue;
        }
        if key == "-DlibraryDirectory=${library_directory}" {
            result.push(format!("-DlibraryDirectory={}", native(base)?));
            continue;
        }
        let value = iter
            .next()
            .and_then(Value::as_str)
            .context("加载器 JVM 选项缺少参数。")?;
        let argument = match (key.as_str(), value) {
            ("-p" | "--module-path", _) => {
                let mut modules = Vec::new();
                for item in value.split("${classpath_separator}") {
                    // Windows 安装器可能写入本机分隔符。统一成相对路径格式后仍须逐项匹配已校验的 JAR。
                    #[cfg(windows)]
                    let item = item.replace('\\', "/");
                    let relative = item
                        .strip_prefix("${library_directory}/")
                        .context("加载器模块路径无效。")?;
                    let path = checked_path(base, relative, false)?;
                    ensure!(paths.contains(&path), "未找到已验证的模块依赖。");
                    modules.push(path);
                }
                classpath(&modules)?
            }
            (
                "--add-opens",
                "java.base/java.util.jar=cpw.mods.securejarhandler"
                | "java.base/java.lang.invoke=cpw.mods.securejarhandler"
                | "java.base/java.lang.invoke=ALL-UNNAMED",
            )
            | (
                "--add-exports",
                "java.base/sun.security.util=cpw.mods.securejarhandler"
                | "jdk.naming.dns/com.sun.jndi.dns=java.naming",
            )
            | ("--add-modules", "ALL-MODULE-PATH") => value.to_owned(),
            _ => bail!("加载器包含尚未支持的 JVM 参数。"),
        };
        result.extend([key, argument]);
    }
    Ok(result)
}

/// 比较 Maven 的组名和组件名，忽略末尾的版本目录及文件名。
fn component<'a>(path: &'a Path, root: &Path) -> Option<&'a Path> {
    path.strip_prefix(root).ok()?.parent()?.parent()
}

pub(super) fn apply(
    root: &Path,
    mc: &str,
    lock: &Value,
    parts: &mut Parts,
    job: &Job,
) -> Result<()> {
    let runtime = field(lock, "runtime")?;
    ensure!(libraries::runtime_name(runtime), "加载器运行目录标识无效。");
    let profile = &lock["profile"];
    let version = field(lock, "version")?;
    let main = check_entry(profile, mc, field(lock, "loader")?, version)?;
    let base = checked_path(root, &format!("forge/{runtime}/libraries"), true)?;
    let mut libraries = dependencies(profile, &base, job)?;
    verify_generated(lock, &base, job)?;
    parts.game = game_arguments(&profile["arguments"], mc, version, main == MOD_LAUNCHER)?;
    // 老版 JVM 参数已由 check_entry 按完整字符串核验。Java 8 无需启用模块开放选项。
    parts.jvm = if main == MOD_LAUNCHER {
        Vec::new()
    } else {
        jvm_arguments(&profile["arguments"], mc, &base, &libraries)?
    };

    // 加载器的同名组件优先，移除原版列表中的其他版本，避免模块重复加载。
    let vanilla = root.join("libraries");
    let replacements: HashSet<&Path> = libraries
        .iter()
        .filter_map(|path| component(path, &base))
        .collect();
    parts
        .classpath
        .retain(|path| component(path, &vanilla).is_none_or(|key| !replacements.contains(key)));
    libraries.append(&mut parts.classpath);
    parts.classpath = libraries;
    parts.main = main.to_owned();
    Ok(())
}
