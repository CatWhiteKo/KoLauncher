//! Forge 的 LaunchWrapper 客户端只需要 universal 和普通 Java 依赖。
//! 版本索引与组件描述从 Prism 独立获取，整合包只提供 Minecraft 和 Forge 的精确版本号。
use super::{
    Job, LoaderVersion, MAX_JSON, Parts, async_client, checked_path, dependencies, download, field,
    install_libraries, locked_paths, numeric_version, valid_id, valid_sha1, write_atomic,
    write_json,
};
use crate::io::read_limited;
use anyhow::{Context, Result, ensure};
use reqwest::Client;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, LazyLock, RwLock},
};

const META: &str = "https://meta.prismlauncher.org/v1/net.minecraftforge/";
const FORGE: &str = "https://maven.minecraftforge.net/";
const MOJANG: &str = "https://libraries.minecraft.net/";
const MAIN: &str = "net.minecraft.launchwrapper.Launch";
const UNIVERSAL: &str = "net.minecraftforge:forge:";
const WRAPPER: &str = "net.minecraft:launchwrapper:";

/// 仅选择存在标准 Forge LaunchWrapper 组件的正式版，不将快照和现代安装器混入此流程。
pub fn launchwrapper(mc: &str, loader: &str) -> bool {
    loader == "forge"
        && matches!(
            mc,
            "1.6.1"
                | "1.6.2"
                | "1.6.3"
                | "1.6.4"
                | "1.7.2"
                | "1.7.10"
                | "1.8"
                | "1.8.8"
                | "1.8.9"
                | "1.9"
                | "1.9.4"
                | "1.10"
                | "1.10.2"
                | "1.11"
                | "1.11.2"
                | "1.12"
                | "1.12.1"
                | "1.12.2"
        )
}

/// 1.8 起 FML 更换包名。命令行中的类名始终由本机选择，不接收文件里的任意字符串。
fn tweaker(mc: &str) -> &'static str {
    if mc.starts_with("1.6.") || mc.starts_with("1.7.") {
        "cpw.mods.fml.common.launcher.FMLTweaker"
    } else {
        "net.minecraftforge.fml.common.launcher.FMLTweaker"
    }
}

/// 版本目录和具体组件都必须指向同一个 Minecraft 版本，不能使用模糊版本或其他依赖替代。
fn requires_mc(entry: &Value, mc: &str) -> bool {
    required_mc(entry) == Some(mc)
}

fn required_mc(entry: &Value) -> Option<&str> {
    let [game] = entry["requires"].as_array()?.as_slice() else {
        return None;
    };
    if game["uid"] != "net.minecraft" {
        return None;
    }
    game["equals"].as_str()
}

struct Build {
    row: LoaderVersion,
    digest: [u8; 32],
}

/// 旧版 Maven 目录包含分支后缀，直接使用 Prism 的发布编号才能和 mmc-pack.json 一一对应。
async fn catalog(client: &Client, mc: &str) -> Result<Vec<Build>> {
    let bytes = download::loader(client, &format!("{META}index.json"), MAX_JSON).await?;
    let index: Value = serde_json::from_slice(&bytes)?;
    builds(
        index_rows(&index)?
            .iter()
            .filter(|entry| requires_mc(entry, mc)),
    )
}

/// 展示和安装共用 Prism 组件校验，目录不能指向其他加载器。
fn index_rows(index: &Value) -> Result<&[Value]> {
    ensure!(
        index["formatVersion"] == 1 && index["uid"] == "net.minecraftforge",
        "Prism 的 Forge 版本索引无效。"
    );
    index["versions"]
        .as_array()
        .map(Vec::as_slice)
        .context("Forge 版本索引缺少构建列表。")
}

fn builds<'a>(rows: impl IntoIterator<Item = &'a Value>) -> Result<Vec<Build>> {
    let mut seen = HashSet::new();
    let mut builds = Vec::new();
    for entry in rows {
        // 数字构建号既用于定位组件文档，也会进入 JAR 坐标。禁止重复编号和没有摘要的记录。
        let version = field(entry, "version")?;
        ensure!(
            valid_id(version)
                && numeric_version(version).is_some_and(|v| v.len() == 4)
                && seen.insert(version),
            "Forge 构建号无效或重复。"
        );
        let mut digest = [0; 32];
        hex::decode_to_slice(field(entry, "sha256")?, &mut digest)
            .context("Forge 组件的 SHA-256 无效。")?;
        builds.push(Build {
            row: LoaderVersion {
                version: version.to_owned(),
                recommended: entry["recommended"] == true,
                preview: false,
            },
            digest,
        });
    }
    // 按实际数字降序展示，明确指定版本时仍以完整版本号查找。
    builds.sort_by_cached_key(|item| Reverse(numeric_version(&item.row.version)));
    Ok(builds)
}

type BrowseIndex = HashMap<String, Arc<[LoaderVersion]>>;
static BROWSE: LazyLock<RwLock<Option<BrowseIndex>>> = LazyLock::new(RwLock::default);

/// 一次扫描全量索引，把支持的 LaunchWrapper 构建按精确游戏版本分组。
pub(in crate::game) fn load_catalog(key: &str, bytes: &[u8]) -> Result<()> {
    ensure!(key == "legacy", "未知的早期 Forge 版本来源。");
    let index: Value = serde_json::from_slice(bytes)?;
    let mut groups: HashMap<&str, Vec<&Value>> = HashMap::new();
    for entry in index_rows(&index)? {
        if let Some(mc) = required_mc(entry)
            && launchwrapper(mc, "forge")
        {
            groups.entry(mc).or_default().push(entry);
        }
    }
    ensure!(!groups.is_empty(), "Prism 的 Forge 版本索引没有兼容构建。");
    let mut snapshot = HashMap::with_capacity(groups.len());
    for (mc, entries) in groups {
        // 校验构建号和摘要后只保存展示字段，安装仍从线上索引重新核验文档。
        let rows: Arc<[LoaderVersion]> =
            builds(entries)?.into_iter().map(|item| item.row).collect();
        snapshot.insert(mc.to_owned(), rows);
    }
    let old = BROWSE
        .write()
        .expect("早期 Forge 索引写锁异常")
        .replace(snapshot);
    drop(old);
    Ok(())
}

/// 从已解析快照取值。复制列表时已释放锁，后台可随时换入新索引。
pub(in crate::game) fn browse(mc: &str) -> Option<Vec<LoaderVersion>> {
    let rows = BROWSE
        .read()
        .expect("早期 Forge 索引读锁异常")
        .as_ref()?
        .get(mc)
        .cloned();
    Some(rows.as_deref().unwrap_or_default().to_vec())
}

pub(super) async fn versions(client: &Client, mc: &str) -> Result<Vec<LoaderVersion>> {
    Ok(catalog(client, mc)
        .await?
        .into_iter()
        .map(|build| build.row)
        .collect())
}

/// 同一校验同时用于远程组件和本地锁。必须恰有一个对应构建的 universal，以及一个 LaunchWrapper。
fn client_libraries<'a>(profile: &'a Value, mc: &str, version: &str) -> Result<&'a [Value]> {
    let libs = dependencies(profile)?;
    let exact = format!("{mc}-{version}");
    let (mut forge, mut wrapper) = (false, false);
    for lib in libs {
        let name = field(lib, "name")?;
        if let Some(id) = name.strip_prefix(UNIVERSAL) {
            // 1.7.10 等分支可能重复附加游戏版本，1.7.2 还使用了 mc172 后缀。
            let build = id
                .strip_suffix(":universal")
                .context("Forge 依赖不是 universal 客户端。")?;
            ensure!(
                !forge
                    && (build == exact
                        || build == format!("{exact}-{mc}")
                        || (mc == "1.7.2" && build == format!("{exact}-mc172"))),
                "Forge 客户端与游戏版本或指定构建号不匹配。"
            );
            forge = true;
        } else if let Some(id) = name.strip_prefix(WRAPPER) {
            ensure!(
                !wrapper && matches!(numeric_version(id).as_deref(), Some([1, 0..=12])),
                "LaunchWrapper 版本无效或重复。"
            );
            wrapper = true;
        }
    }
    ensure!(forge && wrapper, "Forge 组件缺少客户端或 LaunchWrapper。");
    Ok(libs)
}

/// 两种描述均只接受 Forge 与 Mojang 仓库。完整下载记录还需逐字匹配由坐标推导的路径。
fn source<'a>(lib: &'a Value, name: &str, relative: &str) -> Result<(&'a Value, String)> {
    let (artifact, url) = if let Some(downloads) = lib.get("downloads") {
        let file = &downloads["artifact"];
        let url = field(file, "url")?;
        ensure!(
            file["path"] == relative
                && valid_sha1(field(file, "sha1")?)
                && file["size"].is_u64()
                && (url == format!("{FORGE}{relative}") || url == format!("{MOJANG}{relative}")),
            "Forge 客户端依赖的来源、路径或摘要无效，{name}。"
        );
        (file, url.to_owned())
    } else {
        // 旧描述省略仓库表示 Mojang，省略摘要则由 install_jar 从同一坐标请求 .sha1。
        let base = match lib.get("url") {
            None => MOJANG,
            Some(value) => value.as_str().context("Forge 依赖仓库格式错误。")?,
        };
        ensure!(matches!(base, FORGE | MOJANG), "不允许的 Forge 依赖仓库。");
        // 部分 1.8.9 清单仍沿用旧组名，Forge 仓库只在 modules 下提供这两个版本及其摘要。
        // 保留原坐标作为本地锁和类路径，仅修正已知缺失的远端路径。
        let url = match (base, name) {
            (FORGE, "org.scala-lang:scala-parser-combinators_2.11:1.0.1"
                | "org.scala-lang:scala-xml_2.11:1.0.2") => {
                format!("{FORGE}{}", relative.replacen("org/scala-lang/", "org/scala-lang/modules/", 1))
            }
            _ => format!("{base}{relative}"),
        };
        (lib, url)
    };
    ensure!(
        (!name.starts_with(UNIVERSAL) || url.starts_with(FORGE))
            && (!name.starts_with(WRAPPER) || url.starts_with(MOJANG)),
        "Forge 客户端或 LaunchWrapper 的来源与坐标不符。"
    );
    Ok((artifact, url))
}

/// 描述与索引绑定。主类和 tweaker 只作一致性判断，不会按远端内容拼接 JVM 参数或执行脚本。
fn profile(bytes: &[u8], mc: &str, build: &Build) -> Result<Value> {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    ensure!(
        digest == build.digest,
        "Prism 的 Forge 组件 SHA-256 校验失败。"
    );
    let doc: Value = serde_json::from_slice(bytes)?;
    ensure!(
        doc["formatVersion"] == 1
            && doc["uid"] == "net.minecraftforge"
            && doc["version"] == build.row.version
            && requires_mc(&doc, mc)
            && doc["mainClass"] == MAIN
            && doc["+tweakers"] == json!([tweaker(mc)]),
        "Forge 组件版本、客户端入口或启动参数与当前游戏不匹配。"
    );
    Ok(doc)
}

pub(super) async fn prepare(
    root: &Path,
    config: &Path,
    mc: &str,
    version: &str,
    job: &Job,
) -> Result<()> {
    job.progress("核对 Forge 客户端版本", 0, 0);
    let client = async_client()?;
    // 只有自动安装才取推荐构建，整合包和修复指定的版本即使缺失也不替换为其他版本。
    let build = catalog(&client, mc)
        .await?
        .into_iter()
        .find(|item| {
            if version.is_empty() {
                item.row.recommended
            } else {
                item.row.version == version
            }
        })
        .with_context(|| format!("没有找到适用于 Minecraft {mc} 的 Forge {version} 客户端。"))?;
    let version = &build.row.version;
    let cache = checked_path(
        root,
        &format!("cache/prism/net.minecraftforge/{version}.json"),
        false,
    )?;
    // 本地缓存也必须匹配本次索引提供的原始字节摘要，损坏时仅重取同一版本。
    let doc = if let Ok(raw) = read_limited(&cache, MAX_JSON)
        && let Ok(doc) = profile(&raw, mc, &build)
    {
        doc
    } else {
        let raw = download::loader(&client, &format!("{META}{version}.json"), MAX_JSON).await?;
        let doc = profile(&raw, mc, &build)?;
        job.check()?;
        write_atomic(&cache, &raw)?;
        doc
    };

    // 保留 Forge 专用的来源检查，交给共用队列并行下载并恢复原始类路径顺序。
    let libs = client_libraries(&doc, mc, version)?;
    let phase = format!("安装 Forge {version}");
    let locked = install_libraries(&client, root, libs, source, &phase, job).await?;
    // 只有所有 JAR 都通过校验才提交锁。锁中没有仓库链接、启动参数或可运行命令。
    job.check()?;
    write_json(
        config,
        &json!({
            "loader":"forge", "version":version, "minecraft":mc, "libraries":locked
        }),
    )
}

pub(super) fn apply(
    root: &Path,
    mc: &str,
    version: &str,
    config: &Value,
    parts: &mut Parts,
    job: &Job,
) -> Result<()> {
    let libs = client_libraries(config, mc, version)?;
    let mut paths = locked_paths(root, libs, job)?;

    // 以组和组件名识别被 Forge 替换的原版依赖，例如 1.7.10 的 Guava。保留原版客户端本身。
    fn component<'a>(path: &'a Path, base: &Path) -> Option<&'a Path> {
        path.strip_prefix(base).ok()?.parent()?.parent()
    }
    let base = root.join("loader-libraries");
    let vanilla = root.join("libraries");
    let loaded: HashSet<_> = paths.iter().filter_map(|p| component(p, &base)).collect();
    parts
        .classpath
        .retain(|p| component(p, &vanilla).is_none_or(|key| !loaded.contains(key)));
    paths.append(&mut parts.classpath);
    parts.classpath = paths;
    parts.main = MAIN.to_owned();
    parts.game = vec!["--tweakClass".into(), tweaker(mc).to_owned()];
    Ok(())
}

#[test]
fn mmc_launchwrapper_binds_build_tweaker_and_repository() -> Result<()> {
    // 两代 Forge 的 FML 包名、构建后缀和仓库布局不同，测试只在内存中核验清单。
    for (mc, version, branch, package) in [
        ("1.7.10", "10.13.4.1614", "-1.7.10", "cpw.mods"),
        ("1.12.2", "14.23.5.2860", "", "net.minecraftforge"),
    ] {
        let forge = format!("{UNIVERSAL}{mc}-{version}{branch}:universal");
        let relative = crate::mmc::gradle(&forge)?.0;
        // 后期描述直接附带 universal 的下载记录，早期描述只给定 Maven 根地址。
        let universal = if mc == "1.12.2" {
            json!({"name":forge, "downloads":{"artifact":{
                "path":relative, "url":format!("{FORGE}{relative}"), "size":4466148,
                "sha1":"029250575d3aa2cf80b56dffb66238a1eeaea2ac"
            }}})
        } else {
            json!({"name":forge, "url":FORGE})
        };
        let mut doc = json!({
            "formatVersion":1, "uid":"net.minecraftforge", "version":version,
            "requires":[{"uid":"net.minecraft","equals":mc}], "mainClass":MAIN,
            "+tweakers":[format!("{package}.fml.common.launcher.FMLTweaker")],
            "libraries":[universal,{"name":"net.minecraft:launchwrapper:1.12"}]
        });
        let raw = serde_json::to_vec(&doc)?;
        let mut build = Build {
            row: LoaderVersion {
                version: version.into(),
                recommended: false,
                preview: false,
            },
            digest: Sha256::digest(&raw).into(),
        };
        assert!(launchwrapper(mc, "forge"));
        let checked = profile(&raw, mc, &build)?;
        let libs = client_libraries(&checked, mc, version)?;
        assert_eq!(
            source(&libs[0], &forge, &relative)?.1,
            format!("{FORGE}{relative}")
        );
        assert!(client_libraries(&checked, mc, "14.23.5.2859").is_err());
        if mc == "1.12.2" {
            doc["libraries"][0]["downloads"]["artifact"]["url"] = json!("https://example.org/");
        } else {
            doc["libraries"][0]["url"] = json!("https://example.org/");
        }
        assert!(source(&doc["libraries"][0], &forge, &relative).is_err());
        doc["+tweakers"] = json!(["other.Main"]);
        let invalid = serde_json::to_vec(&doc)?;
        assert!(profile(&invalid, mc, &build).is_err());
        build.digest = Sha256::digest(&invalid).into();
        assert!(profile(&invalid, mc, &build).is_err());
    }
    assert!(!launchwrapper("1.20.1", "forge"));
    Ok(())
}
