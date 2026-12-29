//! Fabric、Quilt 和 LaunchWrapper 直接验证客户端 JAR，需要补丁安装器的 Forge 系列交给 forge 模块。

pub(super) mod legacy_forge;
pub(crate) mod liteloader;
pub use legacy_forge::launchwrapper;

use super::{
    LoaderVersion, MAX_JSON, ModLoader, checked_path, download, field, forge, launch::Parts,
    matches_file, sha1, valid_id, valid_sha1,
};
use crate::{
    io::{async_client, check_files, read_json, run, write_atomic, write_json},
    job::{FileAction, Job, TrackedFile},
    mmc,
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::Client;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

const FABRIC_MAVEN: &str = "https://maven.fabricmc.net/";
const QUILT_MAVEN: &str = "https://maven.quiltmc.org/repository/release/";
const FORGE_MAVEN: &str = "https://maven.minecraftforge.net/";
const MOJANG_MAVEN: &str = "https://libraries.minecraft.net/";
const LIBRARY_LIMIT: u64 = 32 * 1024 * 1024;
const MAX_LIBRARIES: usize = 128;

/// 加载器名称决定元数据地址、主类与 Maven 坐标，整合包无权另指定代码入口。
struct Knot {
    title: &'static str,
    metadata: &'static str,
    main: &'static str,
    coordinate: &'static str,
    require_stable_flag: bool,
}

impl Knot {
    fn from_loader(loader: &str) -> Result<Self> {
        Ok(match loader {
            "fabric" => Self {
                title: "Fabric",
                metadata: "https://meta.fabricmc.net/v2/versions/loader/",
                main: "net.fabricmc.loader.impl.launch.knot.KnotClient",
                coordinate: "net.fabricmc:fabric-loader:",
                require_stable_flag: true,
            },
            "quilt" => Self {
                title: "Quilt",
                metadata: "https://meta.quiltmc.org/v3/versions/loader/",
                main: "org.quiltmc.loader.impl.launch.knot.KnotClient",
                coordinate: "org.quiltmc:quilt-loader:",
                require_stable_flag: false,
            },
            _ => bail!("该模组加载器尚不受支持。"),
        })
    }

    /// 读取指定游戏版本的客户端清单。不存在和暂时连不上要分开处理，后者可在界面重试。
    async fn available(&self, client: &Client, address: &str) -> Result<Vec<LoaderVersion>> {
        let bytes = match download::loader(client, address, MAX_JSON).await {
            Err(error) if download::missing(&error) => return Ok(Vec::new()),
            other => other?,
        };
        let rows: Vec<Value> =
            serde_json::from_slice(&bytes).context("加载器版本列表格式无效。")?;
        self.builds(&rows)
    }

    fn builds(&self, rows: &[Value]) -> Result<Vec<LoaderVersion>> {
        ensure!(rows.len() <= 8192, "加载器版本列表过大。");
        let mut candidates = Vec::new();
        let mut seen = HashSet::new();
        for row in rows {
            // 同一份目录也会列出早期的 LaunchWrapper 和旧 Knot 客户端，当前安装器不接受这些入口。
            let meta = &row["launcherMeta"];
            let loader = &row["loader"];
            let version = field(loader, "version")?;
            if meta["mainClass"]["client"] != self.main
                || !valid_id(version)
                || loader["maven"] != format!("{}{version}", self.coordinate)
            {
                continue;
            }
            let Ok(number) = semver::Version::parse(version) else {
                continue;
            };
            if !seen.insert(version) {
                continue;
            }
            // Fabric 的 stable 是推荐标记，过去的正式构建不会因此全部误标为测试版。
            // Quilt 同一页会混排正式版和 beta，先做语义排序再选最新的正式构建。
            let preview = !number.pre.is_empty();
            let stable = !preview
                && number.build.is_empty()
                && (!self.require_stable_flag || loader["stable"] == true);
            candidates.push((
                number,
                stable,
                LoaderVersion {
                    version: version.to_owned(),
                    recommended: false,
                    preview,
                },
            ));
        }
        candidates.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        if let Some((_, _, first)) = candidates.iter_mut().find(|(_, stable, _)| *stable) {
            first.recommended = true;
        }
        Ok(candidates.into_iter().map(|(_, _, entry)| entry).collect())
    }

    /// 已有原版实例首次添加模组时继续只使用稳定版本。手动安装则始终使用用户点选的精确版本。
    async fn stable(&self, client: &Client, address: &str) -> Result<String> {
        self.available(client, address)
            .await?
            .into_iter()
            .find(|v| v.recommended)
            .map(|v| v.version)
            .context("当前游戏没有可用的稳定版加载器。")
    }
}

/// 浏览索引只保留当前客户端可以处理的构建，复用线上校验和推荐规则。
pub(super) fn browse_knot(key: &str, bytes: &[u8]) -> Result<Vec<LoaderVersion>> {
    let rows: Vec<Value> = serde_json::from_slice(bytes)?;
    let builds = Knot::from_loader(key)?.builds(&rows)?;
    ensure!(!builds.is_empty(), "加载器索引没有可用的客户端构建。");
    Ok(builds)
}

/// 安装时精确查询目标游戏的加载器，不信任仅用于界面浏览的本地索引。
pub fn loader_versions(mc: &str, kind: ModLoader, job: &Job) -> Result<Vec<LoaderVersion>> {
    ensure!(valid_id(mc), "游戏版本号无效。");
    run(job, async {
        let client = async_client()?;
        let result = match kind {
            ModLoader::Fabric | ModLoader::Quilt => {
                let knot = Knot::from_loader(kind.id())?;
                knot.available(&client, &format!("{}{mc}", knot.metadata))
                    .await?
            }
            // 早期 Forge 坐标带有额外分支号，由 Prism 同一份索引提供展示版本和安装依据。
            ModLoader::Forge if launchwrapper(mc, kind.id()) => {
                legacy_forge::versions(&client, mc).await?
            }
            ModLoader::Forge | ModLoader::NeoForge => {
                forge::versions(&client, mc, kind == ModLoader::Forge).await?
            }
        };
        job.check()?;
        ensure!(
            result
                .iter()
                .all(|row| valid_id(&row.version) && !(row.preview && row.recommended)),
            "官方加载器构建信息无效。"
        );
        Ok(result)
    })
}

/// 仅比较十进制点分段，测试版标记和带符号整数都不能参加稳定版自动选择。
pub(super) fn numeric_version(text: &str) -> Option<Vec<u32>> {
    text.split('.')
        .map(|segment| {
            if !segment.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            segment.parse().ok()
        })
        .collect()
}

/// 安装和启动共用同一份选项白名单，避免本机锁定文件被改写成代理、主类或额外类路径。
fn jvm_options(items: Option<&Value>) -> Result<Vec<String>> {
    let mut values = Vec::new();
    if let Some(options) = items {
        for option in options.as_array().context("加载器 JVM 配置无效。")? {
            let arg = option.as_str().context("加载器 JVM 参数不是字符串。")?;
            ensure!(
                matches!(
                    arg,
                    "-XX:+UnlockDiagnosticVMOptions"
                        | "-XX:-UseBASE64Intrinsics"
                        | "-DFabricMcEmu= net.minecraft.client.main.Main "
                ) && !values.iter().any(|s| s == arg),
                "不支持此加载器 JVM 参数。"
            );
            values.push(arg.to_owned());
        }
    }
    Ok(values)
}

fn dependencies(profile: &Value) -> Result<&[Value]> {
    let libraries = profile["libraries"]
        .as_array()
        .context("加载器缺少依赖列表。")?;
    ensure!(
        (1..=MAX_LIBRARIES).contains(&libraries.len()),
        "加载器依赖列表为空或过大。"
    );
    Ok(libraries)
}

/// 按 MMC 坐标解析相对路径。即使坐标字符串不同，最终路径相同也不得重复。
fn dependency_relative(name: &str, seen: &mut HashSet<String>) -> Result<String> {
    ensure!(name.len() <= 360, "加载器依赖坐标过长。");
    let (relative, _) = mmc::gradle(name)?;
    ensure!(
        seen.insert(relative.to_ascii_lowercase()),
        "加载器清单包含重复依赖。"
    );
    Ok(relative)
}

/// 安装和启动使用同一缓存根，实际读写前逐级检查路径，拒绝链接和目录联接。
fn dependency_path(root: &Path, relative: &str) -> Result<PathBuf> {
    checked_path(root, &format!("loader-libraries/{relative}"), false)
}

fn dependency(root: &Path, name: &str, seen: &mut HashSet<String>) -> Result<(PathBuf, String)> {
    let relative = dependency_relative(name, seen)?;
    Ok((dependency_path(root, &relative)?, relative))
}

/// Fabric 和 Quilt 直接在依赖条目中声明摘要，下载地址只能由官方仓库和坐标拼成。
fn knot_source<'a>(lib: &'a Value, name: &str, relative: &str) -> Result<(&'a Value, String)> {
    let source = field(lib, "url")?;
    ensure!(
        matches!(source, FABRIC_MAVEN | QUILT_MAVEN),
        "加载器依赖仓库无效，{name}。"
    );
    Ok((lib, format!("{source}{relative}")))
}

/// 各加载器独立审核来源，共用同一批次的路径去重、并发下载和锁定顺序。
async fn install_libraries<'a>(
    client: &Client,
    root: &Path,
    libs: &'a [Value],
    source: fn(&'a Value, &str, &str) -> Result<(&'a Value, String)>,
    phase: &str,
    job: &Job,
) -> Result<Vec<Value>> {
    // 先检查整份清单。此时仅构造任务，确保两个坐标不会同时写入同一个目标文件。
    let mut seen = HashSet::new();
    let mut pending = Vec::with_capacity(libs.len());
    for (index, lib) in libs.iter().enumerate() {
        job.check()?;
        let name = field(lib, "name")?;
        let (path, relative) = dependency(root, name, &mut seen)?;
        let (artifact, url) = source(lib, name, &relative)?;
        pending.push(async move {
            job.check()?;
            install_jar(client, name, artifact, &path, &url, job)
                .await
                .map(|record| (index, record))
                .with_context(|| format!("无法安装加载器依赖 {name}。"))
        });
    }

    // 每个 JAR 在内存中最多接收 32 MiB 正文，在用户设定的并发数内最多开六路。
    job.progress(phase, 0, libs.len());
    let mut locked = vec![Value::Null; libs.len()];
    let mut finished = 0;
    download::queue(job, pending, [], 6, |(index, record)| {
        // 出错即丢弃其余请求。进度只统计已核验并落盘或复用的文件，类路径仍按清单顺序排列。
        locked[index] = record;
        finished += 1;
        job.progress(phase, finished, libs.len());
    })
    .await?;
    Ok(locked)
}

/// 只为已核实覆盖的 Maven 仓库尝试镜像。摘要必须先由官方清单、同坐标的官方仓库或可信组件描述提供。
pub(super) async fn download_jar(
    client: &Client,
    url: &str,
    limit: u64,
    progress: Option<&TrackedFile<'_>>,
    trusted: (&Job, &str, bool),
) -> Result<Vec<u8>> {
    let job = trusted.0;
    // Quilt 自有仓库的抽样坐标未被镜像覆盖。其 Fabric 仓库依赖仍按 Fabric 坐标分流。
    if super::network::preferred(super::DownloadKind::Maven, job.mirror())
        && [FABRIC_MAVEN, FORGE_MAVEN, MOJANG_MAVEN]
            .into_iter()
            .any(|base| url.starts_with(base))
    {
        match download::mirror_loader_file(client, url, limit, progress, trusted).await {
            Ok(bytes) => return Ok(bytes),
            Err(error) => {
                job.check()?;
                // 保留同一明细项，官方传输会独立报告来源和字节数。
                if let Some(file) = progress {
                    file.received(0);
                }
                eprintln!("加载器文件镜像不可用，改用官方仓库，{error:#}");
            }
        }
    }
    download::loader_file(client, url, limit, progress, Some(trusted)).await
}

/// 调用方已用对应加载器的仓库白名单和 Maven 坐标构造地址，下载和本地复用共用相同的校验。
async fn install_jar(
    client: &Client,
    name: &str,
    lib: &Value,
    path: &Path,
    url: &str,
    job: &Job,
) -> Result<Value> {
    let hash = match lib["sha1"].as_str().filter(|s| !s.is_empty()) {
        Some(value) => value.to_ascii_lowercase(),
        None => download::maven_sha1(client, url).await?,
    };
    let expected = lib
        .get("size")
        .map(|n| n.as_u64().context("加载器文件大小无效。"))
        .transpose()?;
    ensure!(
        valid_sha1(&hash) && expected.is_none_or(|n| (1..=LIBRARY_LIMIT).contains(&n)),
        "加载器文件大小或摘要无效。"
    );
    // 只显示由坐标生成的 JAR 名称，避免把仓库地址或用户本机目录带进明细。
    let filename = path
        .file_name()
        .and_then(|part| part.to_str())
        .unwrap_or(name);
    let existing = expected.or_else(|| fs::metadata(path).ok().map(|meta| meta.len()));
    let size = if let Some(size) = existing.filter(|n| (1..=LIBRARY_LIMIT).contains(n))
        && matches_file(path, size, &hash, job)?
    {
        job.track_file(filename, size, FileAction::Reuse).finish();
        size
    } else {
        // 未声明大小时只显示已接收的字节，安全上限不能作为传输总量。
        let progress = job.track_file(filename, expected.unwrap_or(0), FileAction::Download);
        let bytes = download_jar(
            client,
            url,
            expected.unwrap_or(LIBRARY_LIMIT),
            job.tracks_install().then_some(&progress),
            (job, &hash, expected.is_some()),
        )
        .await?;
        let size = bytes.len() as u64;
        ensure!(
            bytes.starts_with(b"PK") && expected.is_none_or(|n| size == n) && sha1(&bytes)? == hash,
            "加载器依赖校验失败，{name}。"
        );
        job.check()?;
        write_atomic(path, &bytes)?;
        // 没有预期大小时，用最终核验的实际长度补齐最后一次采样后的字节。
        if expected.is_none() {
            progress.received(size);
        }
        progress.finish();
        size
    };
    Ok(json!({"name":name, "sha1":hash, "size":size}))
}

/// 配置始终保存在游戏目录上一级，不允许覆盖目录中的文件充当加载器锁定信息。
pub(super) fn config_path(game_dir: &Path) -> Result<PathBuf> {
    let instance = game_dir.parent().context("无法定位实例目录。")?;
    // 兼容 MultiMC 和 Prism 的两种目录名，始终从已审核的实例根重新拼接。
    let folder = mmc::pack::game_folder(instance)?;
    ensure!(
        checked_path(instance, folder, true)? == game_dir,
        "游戏目录已改变。"
    );
    checked_path(instance, "loader.json", false)
}

/// 运行补丁安装器时返回独占运行目录，调用方在提交实例后才可 keep。
/// 直接使用 JAR 的加载器按坐标共享依赖缓存，不转移任何目录的所有权。
pub fn prepare_loader(
    root: &Path,
    game_dir: &Path,
    mc: &str,
    loader: &str,
    version: &str,
    java: Option<&crate::java::Runtime>,
    job: &Job,
) -> Result<Option<TempDir>> {
    let config = config_path(game_dir)?;
    ensure!(
        root.is_absolute() && valid_id(mc) && (version.is_empty() || valid_id(version)),
        "加载器安装位置或版本格式无效。"
    );
    if loader == "liteloader" {
        // LiteLoader 单独运行时，依赖由固定的官方构建决定，本地清单只保存版本和坐标。
        liteloader::libraries(root, mc, version, job, true)?;
        let libraries = lite_components(mc, version)?;
        job.check()?;
        write_json(
            &config,
            &json!({
                "minecraft":mc, "loader":loader, "version":version, "libraries":libraries
            }),
        )?;
        return Ok(None);
    }
    if launchwrapper(mc, loader) {
        // 由已验证的 universal 包和固定 FMLTweaker 启动，无须在准备阶段执行 Java。
        run(job, legacy_forge::prepare(root, &config, mc, version, job))?;
        return Ok(None);
    }
    if matches!(loader, "forge" | "neoforge") {
        let java = java.context("安装 Forge 或 NeoForge 需要先选择兼容的 Java。")?;
        return forge::prepare(root, &config, mc, loader, version, java, job).map(Some);
    }
    let knot = Knot::from_loader(loader)?;
    run(job, async {
        let client = async_client()?;
        job.progress(&format!("获取 {} 加载器配置", knot.title), 0, 0);
        let base = format!("{}{mc}", knot.metadata);
        let resolved = if version.is_empty() {
            knot.stable(&client, &base).await?
        } else {
            version.to_owned()
        };
        let url = format!("{base}/{resolved}/profile/json");
        let bytes = download::loader(&client, &url, MAX_JSON).await?;
        let profile: Value = serde_json::from_slice(&bytes)?;
        ensure!(
            profile["inheritsFrom"] == mc
                && profile["mainClass"] == knot.main
                && profile["arguments"]
                    .get("game")
                    .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty)),
            "{} 客户端配置与当前游戏版本不兼容。",
            knot.title
        );
        let jvm = jvm_options(profile["arguments"].get("jvm"))?;
        let libs = dependencies(&profile)?;
        let required = format!("{}{resolved}", knot.coordinate);
        ensure!(
            libs.iter().any(|lib| lib["name"] == required),
            "加载器清单缺少指定版本的客户端。"
        );

        // 依赖全部安装后仅锁定坐标、散列与实测大小，绝不保存远端可变地址。
        let phase = format!("安装 {} {resolved}", knot.title);
        let locked = install_libraries(&client, root, libs, knot_source, &phase, job).await?;
        job.check()?;
        write_json(
            &config,
            &json!({
                "loader":loader, "version":resolved, "minecraft":mc, "libraries":locked, "jvm":jvm
            }),
        )?;
        Ok(None)
    })
}

/// 已声明模组加载器的实例必须与锁定文件一致。遇到损坏时中止，避免原版直接打开模组存档。
pub(super) fn apply(
    root: &Path,
    game_dir: &Path,
    metadata: &Value,
    parts: &mut Parts,
    job: &Job,
) -> Result<()> {
    let path = config_path(game_dir)?;
    if metadata.get("koLoader").is_none() && metadata.get("koLoaderVersion").is_none() {
        ensure!(!path.try_exists()?, "实例缺少已安装加载器的组件声明。");
        return Ok(());
    }
    let mc = field(metadata, "id")?;
    let loader = field(metadata, "koLoader")?;
    let version = field(metadata, "koLoaderVersion")?;
    let config = read_json(&path).context("无法读取加载器配置，请修复实例。")?;
    apply_locked(root, mc, loader, version, &config, parts, job)?;
    if let Some(extra) = metadata.get("koLiteLoader") {
        // 上游顺序为 Forge 在前、LiteLoader 在后。只接受同一游戏版本的双 Tweaker 组合。
        ensure!(
            launchwrapper(mc, loader),
            "当前加载器不能与 LiteLoader 联用。"
        );
        let build = extra.as_str().context("LiteLoader 构建号无效。")?;
        apply_lite(root, mc, build, parts, true, job)?;
    }
    Ok(())
}

/// 组件管理页和本地锁均只展示实际校验过的 JAR 坐标，外部清单不能添加额外依赖。
fn lite_components(mc: &str, version: &str) -> Result<Vec<Value>> {
    Ok(liteloader::coordinates(mc, version)?
        .into_iter()
        .map(|name| json!({"name":name}))
        .collect())
}

fn apply_lite(
    root: &Path,
    mc: &str,
    version: &str,
    parts: &mut Parts,
    alongside_forge: bool,
    job: &Job,
) -> Result<()> {
    let mut paths = liteloader::libraries(root, mc, version, job, false)?;
    // 联用时已有 Forge 的启动入口和 LaunchWrapper，保留优先级并避免重复添加同一文件。
    if alongside_forge {
        ensure!(
            parts.main == "net.minecraft.launchwrapper.Launch",
            "缺少 Forge 的 LaunchWrapper 入口。"
        );
        paths.retain(|path| !parts.classpath.contains(path));
        parts.classpath.extend(paths);
    } else {
        parts.main = "net.minecraft.launchwrapper.Launch".to_owned();
        paths.append(&mut parts.classpath);
        parts.classpath = paths;
    }
    // 使用固定的客户端 Tweaker，不执行整合包给出的类名和启动参数。
    parts.game.extend([
        "--tweakClass".to_owned(),
        "com.mumfrey.liteloader.launch.LiteLoaderTweaker".to_owned(),
    ]);
    Ok(())
}

/// 启动和修复校验同一份锁，修复时使用 MMC 记录的版本，不能从损坏的锁中猜测安装目标。
pub(super) fn apply_locked(
    root: &Path,
    mc: &str,
    loader: &str,
    version: &str,
    config: &Value,
    parts: &mut Parts,
    job: &Job,
) -> Result<()> {
    job.check()?;
    ensure!(
        valid_id(version)
            && config["loader"] == loader
            && config["version"] == version
            && config["minecraft"] == mc,
        "加载器版本与实例不匹配。"
    );
    if loader == "liteloader" {
        ensure!(
            dependencies(config)? == lite_components(mc, version)?,
            "LiteLoader 依赖清单发生变化。"
        );
        return apply_lite(root, mc, version, parts, false, job);
    }
    if launchwrapper(mc, loader) {
        return legacy_forge::apply(root, mc, version, config, parts, job);
    }
    if matches!(loader, "forge" | "neoforge") {
        return forge::apply(root, mc, config, parts, job);
    }
    let knot = Knot::from_loader(loader)?;
    let libs = dependencies(config)?;
    let jvm = jvm_options(config.get("jvm"))?;
    let required = format!("{}{version}", knot.coordinate);
    let mut paths = locked_paths(root, libs, job)?;
    ensure!(
        libs.iter().any(|entry| entry["name"] == required),
        "加载器客户端缺失。"
    );
    // 加载器本体和映射表应位于原版依赖之前，只有已验证的常量主类才可以替换原版入口。
    paths.append(&mut parts.classpath);
    parts.classpath = paths;
    parts.main = knot.main.into();
    parts.jvm = jvm;
    Ok(())
}

/// 启动及修复均重新按坐标定位共享依赖，核验实际长度和散列，不从锁定文件读取绝对路径。
fn locked_paths(root: &Path, libs: &[Value], job: &Job) -> Result<Vec<PathBuf>> {
    // 按锁定顺序统一去重，不让并发任务竞争同一份坐标集合。
    let mut seen = HashSet::with_capacity(libs.len());
    let mut pending = Vec::with_capacity(libs.len());
    for lib in libs {
        job.check()?;
        let name = field(lib, "name")?;
        let relative = dependency_relative(name, &mut seen)?;
        pending.push((name, relative, lib));
    }

    // 路径检查和完整文件散列都在受限并发内进行；返回顺序仍由锁决定，不受完成先后影响。
    check_files(
        &pending,
        "校验加载器依赖",
        job,
        |(name, relative, lib)| {
            let path = dependency_path(root, relative)?;
            let size = lib["size"].as_u64().context("加载器依赖缺少大小。")?;
            ensure!(
                (1..=LIBRARY_LIMIT).contains(&size)
                    && matches_file(&path, size, field(lib, "sha1")?, job)?,
                "加载器依赖缺失或校验失败，{name}。"
            );
            Ok(path)
        },
    )
}
