//! ATLauncher 只使用公开目录核对用户手中已有的客户端实例。
//! 公开 API 的服务端压缩包、模组 URL、启动命令、账号与第三方目录均不作为导入来源。

use super::{
    Artifact, Content, Kind, Origin, Page, Profile, Project, Query, Release, Source, files,
    fixed_version, minecraft_version, network, numeric_id, rows, supported_loader, text,
    valid_text, valid_version,
};
use crate::{job::Job, mmc::Digest};
use anyhow::{Context, Result, bail, ensure};
use regex::{Regex, bytes::Regex as ByteRegex};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::HashSet,
    fs,
    path::Path,
    sync::{Arc, LazyLock},
};
use url::Url;

const BASE: &str = "https://api.atlauncher.com/v1/";

fn safe_name(name: &str) -> bool {
    (1..=128).contains(&name.len()) && name.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn request(path: &str, job: &Job) -> Result<Value> {
    let mut result = network::catalog(
        Source::AtLauncher,
        Url::parse(&format!("{BASE}{path}"))?,
        job,
    )?;
    match result["code"].as_u64() {
        Some(200) if result["error"] == false => Ok(result["data"].take()),
        Some(404) => bail!("ATLauncher 找不到该公开项目或版本，请刷新目录。"),
        Some(429) => bail!("ATLauncher 请求过于频繁，请稍后再试。"),
        _ => bail!("ATLauncher 接口返回错误或响应格式无效。"),
    }
}

fn releases(project: &str, number: u64, list: &Value, job: &Job) -> Result<Vec<Release>> {
    let entries = list
        .as_array()
        .filter(|items| items.len() <= 4096)
        .context("ATLauncher 项目版本无效或超过 4096 项。")?;
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for item in entries {
        job.check()?;
        let mc = text(&item["minecraft"]);
        ensure!(
            !mc.is_empty() && mc.len() <= 64,
            "ATLauncher 游戏版本无效。"
        );
        if !minecraft_version(mc) {
            continue;
        }
        let version = text(&item["version"]);
        let published = item["published"]
            .as_u64()
            .filter(|n| *n > 0)
            .context("ATLauncher 没有提供有效发布时间。")?;
        ensure!(
            valid_version(version) && seen.insert(version),
            "ATLauncher 发布版本无效或重复。"
        );
        // 公开目录未提供加载器类型或客户端文件，不以服务端数据推断客户端安装方式。
        result.push(Release {
            id: version.to_owned(),
            name: version.to_owned(),
            mc: mc.to_owned(),
            loader: String::new(),
            source: Source::AtLauncher,
            project: project.to_owned(),
            website: format!("https://atlauncher.com/pack/{project}"),
            data: Arc::new(json!({ "packId":number, "published":published })),
        });
    }
    result.sort_by_key(|item| Reverse(item.data["published"].as_u64()));
    Ok(result)
}

pub(super) fn search(query: &Query, job: &Job) -> Result<Page<Project>> {
    let revision = network::revision();
    let data = request("packs/full/public", job)?;
    let projects = data
        .as_array()
        .filter(|items| items.len() <= 4096)
        .context("ATLauncher 公开目录无效或过长。")?;
    let terms: Vec<_> = query
        .term
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let mut seen = HashSet::new();
    let mut numbers = HashSet::new();
    let mut matches = Vec::new();
    let mut total = 0;
    for row in projects {
        job.check()?;
        let project = text(&row["safeName"]);
        let number = numeric_id(&row["id"])?;
        let name = text(&row["name"]);
        let description = text(&row["description"]);
        total += rows(&row["versions"]).len();
        ensure!(
            row["type"] == "public"
                && safe_name(project)
                && seen.insert(project)
                && numbers.insert(number)
                && valid_text(name, 256)
                && description.encode_utf16().count() <= 16384
                && total <= 100_000,
            "ATLauncher 公开目录包含异常或重复项目。"
        );
        let tags = format!("{project} {name} {description}").to_lowercase();
        if !terms.iter().all(|word| tags.contains(word)) {
            continue;
        }
        let entries = releases(project, number, &row["versions"], job)?;
        let Some(latest) = entries.first() else {
            continue;
        };
        let published = latest.data["published"].as_u64();
        // 只保留公开版本的必要字段。网页以项目名定位，不传递任何外部图片或资源地址。
        let versions: Vec<_> = entries
            .iter()
            .map(|entry| {
                json!({
                    "version":entry.id, "minecraft":entry.mc, "published":entry.data["published"],
                })
            })
            .collect();
        let item = Project {
            source: Source::AtLauncher,
            kind: Kind::Pack,
            id: project.to_owned(),
            name: name.to_owned(),
            author: String::new(),
            icon: String::new(),
            description: description.split_whitespace().collect::<Vec<_>>().join(" "),
            website: format!("https://atlauncher.com/pack/{project}"),
            // 列表压缩空白，正文另保留原始换行与作者明确提供的支持入口。
            data: Arc::new(
                json!({ "packId":number, "versions":versions, "revision":revision,
                "description":description, "websiteURL":row["websiteURL"],
                "supportURL":row["supportURL"], "discordInviteURL":row["discordInviteURL"] }),
            ),
        };
        matches.push((published, item));
    }
    matches.sort_by_key(|(published, _)| Reverse(*published));
    Ok(query.page(matches.into_iter().map(|(_, item)| item).collect()))
}

pub(super) fn details(project: &Project, job: &Job) -> Result<Arc<Value>> {
    ensure!(safe_name(&project.id), "ATLauncher 项目标识无效。");
    let number = numeric_id(&project.data["packId"])?;
    if project.data["revision"] == network::revision() {
        return Ok(project.data.clone());
    }
    // 版本页主动刷新时不能继续使用项目卡片里的旧快照，改为读取该公开项目的最新详情。
    let fresh = request(&format!("pack/{}", project.id), job)?;
    ensure!(
        fresh["safeName"] == project.id && fresh["id"] == number && fresh["type"] == "public",
        "ATLauncher 更新后的项目信息与选择不一致。"
    );
    Ok(Arc::new(fresh))
}

pub(super) fn versions(project: &Project, job: &Job) -> Result<Vec<Release>> {
    let data = details(project, job)?;
    let number = numeric_id(&project.data["packId"])?;
    releases(&project.id, number, &data["versions"], job)
}

fn identity(instance: &Value, project: &Project, release: &Release) -> Result<Profile> {
    let launcher = &instance["launcher"];
    ensure!(
        launcher.is_object()
            && launcher.get("isPlayable").is_none_or(|flag| flag == true)
            && launcher.get("isDev").is_none_or(|flag| flag == false)
            && launcher
                .get("vanillaInstance")
                .is_none_or(|flag| flag == false),
        "请选择已安装完成的 ATLauncher 正式整合包实例。"
    );
    // 其他平台通过 ATLauncher 安装的实例仍需从对应平台导入。
    for field in [
        "curseForgeManifest",
        "curseForgeProject",
        "curseForgeFile",
        "multiMCManifest",
        "modrinthManifest",
        "modrinthProject",
        "modrinthVersion",
        "ftbPackManifest",
        "ftbPackVersionManifest",
        "technicModpack",
    ] {
        ensure!(
            launcher[field].is_null(),
            "此实例来自其他平台，请选择 ATLauncher 原生整合包。"
        );
    }
    let name = text(&launcher["pack"]);
    let safe: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
    // 用户可自行重命名实例，安装身份只由官方项目、发布、游戏和加载器记录共同决定。
    ensure!(
        valid_text(name, 256)
            && safe == project.id
            && launcher["packId"] == project.data["packId"]
            && launcher["packId"] == release.data["packId"]
            && launcher["version"] == release.id
            && instance["id"] == release.mc,
        "本地项目编号、整合包发布或 Minecraft 版本与选择不一致。"
    );
    let mut profile = Profile {
        mc: release.mc.clone(),
        ..Profile::default()
    };
    let loader = &launcher["loaderVersion"];
    if !loader.is_null() {
        profile.loader = text(&loader["type"]).to_ascii_lowercase();
        profile.loader_version = text(&loader["version"]).to_owned();
        ensure!(
            supported_loader(&profile.loader) && fixed_version(&profile.loader_version),
            "实例加载器不受支持或没有精确版本。"
        );
    }
    profile.validate(false)?;
    Ok(profile)
}

pub(super) fn game_root(name: &str) -> bool {
    // 仅进入游戏加载的内容目录。存档、运行时、账号和整个启动器安装根不在范围内。
    matches!(
        name,
        "mods"
            | "config"
            | "oresources"
            | "resourcepacks"
            | "shaderpacks"
            | "datapacks"
            | "resources"
            | "scripts"
            | "defaultconfigs"
            | "kubejs"
            | "global_packs"
            | "global_data_packs"
            | "global_resource_packs"
            | "openloader"
            | "patchouli_books"
            | "modpack_defaults"
            | "crafttweaker"
            | "groovyscript"
            | "coremods"
    )
}

pub(super) fn excluded(key: &str) -> bool {
    static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"(?:\A|[._-])(?:accounts?|credentials?|auth(?:entication)?|oauth|sessions?|identity|profiles?|",
        r"(?:access|refresh|client|auth|id)?[_-]?tokens?|secrets?|passwords?|api[_-]?keys?|private[_-]?keys?|",
        r"launch(?:er)?|(?:user[_-]?)?(?:java|jvm|minecraft)[_-]?(?:args|arguments)|usernames?|uuids?|xuid)(?:[._-]|\z)"
    )).expect("内置私有文件模式应当有效")
    });
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"\.(?:disabled|bak|old|tmp|part|lock|log|exe|dll|com|bat|cmd|ps1|vbs|sh|command|app|so|dylib|",
        r"lnk|url|args|vmoptions|key|pem|pfx|p12|jks|keystore|db|sqlite|sqlite3)\z"
    )).expect("内置排除后缀模式应当有效")
    });
    // 模组文件名里可能含 auth 或 profile。正常 JAR / ZIP 不因包含这些单词而被移除。
    key.split('/').any(|part| {
        part.starts_with('.')
            || part.ends_with('~')
            || part.contains(".log.")
            || part.starts_with("hs_err_pid")
            || SUFFIX.is_match(part)
            || (!part.ends_with(".jar") && !part.ends_with(".zip") && PRIVATE.is_match(part))
            || matches!(
                part,
                "saves"
                    | "world"
                    | "worlds"
                    | "region"
                    | "playerdata"
                    | "players"
                    | "stats"
                    | "screenshots"
                    | "backups"
                    | "backup"
                    | "logs"
                    | "log"
                    | "chatlogs"
                    | "chat-history.txt"
                    | "crash-reports"
                    | "cache"
                    | "caches"
                    | "disabledmods"
                    | "natives"
                    | "profilekeys"
                    | "skins"
                    | "realms"
                    | "journeymap"
                    | "xaerowaypoints"
                    | "accounts"
                    | "account"
                    | "auth"
                    | "authme"
                    | "ias"
                    | "essential"
                    | "oauth"
                    | "sessions"
                    | "identity"
                    | "ias.json"
                    | "authme.json"
                    | "essential.json"
                    | "in-game-account-switcher"
                    | "profilekeys.json"
                    | "instance.json"
                    | "instance.cfg"
                    | "mmc-pack.json"
                    | "version.json"
                    | "loader.json"
                    | "memorysettings.json"
                    | "options.txt"
                    | "optionsof.txt"
                    | "servers.dat"
                    | "servers.dat_old"
                    | "level.dat"
                    | "level.dat_old"
                    | "session.lock"
                    | "usercache.json"
                    | "usernamecache.json"
                    | "whitelist.json"
                    | "ops.json"
                    | "server.properties"
                    | "thumbs.db"
                    | "desktop.ini"
            )
    })
}

/// 只检测明确设置了非空值的敏感字段，不提取、打印或保存字段值。
pub(super) fn sensitive(tail: &mut Vec<u8>, block: &[u8]) -> bool {
    static FIELD: LazyLock<ByteRegex> = LazyLock::new(|| {
        ByteRegex::new(concat!(
        r"(?i-u)\b(?:(?:access|client|refresh|auth|id|session)?[_-]?token|client[_-]?secret|api[_-]?key|password|",
        r"selected[_-]?account|user[_-]?name|player[_-]?uuid|xuid|preLaunchCommand|postExitCommand|wrapperCommand|",
        r#"(?:(?:user[_-]?)?(?:java|jvm|minecraft)[_-]?(?:args|arguments))|javaPath)\b["']?\s{0,24}[:=]\s{0,24}"#
    )).expect("内置设置字段模式应当有效")
    });
    tail.extend_from_slice(block);
    let private = FIELD.find_iter(tail).any(|key| {
        let value = &tail[key.end()..];
        if value.is_empty() {
            return false;
        }
        if matches!(value[0], b'"' | b'\'') {
            return value.get(1).is_some_and(|c| !b"\"'\r\n".contains(c));
        }
        if [b"null".as_slice(), b"false", b"true"].iter().any(|word| {
            value
                .get(..word.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(word))
                && value
                    .get(word.len())
                    .is_none_or(|c| !c.is_ascii_alphanumeric() && *c != b'_')
        }) {
            return false;
        }
        !value[0].is_ascii_whitespace() && !b"#;,}]".contains(&value[0])
    });
    // 键名恰好跨块时仍要检测。只保留不超过 128 字节的重叠区，不把整份文件读入内存。
    if tail.len() > 128 {
        tail.drain(..tail.len() - 128);
    }
    private
}

#[derive(Default)]
struct Inventory {
    required: HashSet<String>,
    inactive: HashSet<String>,
    seen: HashSet<String>,
    count: usize,
    total: u64,
}

impl Inventory {
    fn declarations(&mut self, launcher: &Value, mc: &str, job: &Job) -> Result<()> {
        ensure!(
            launcher
                .get("mods")
                .is_none_or(|items| items.as_array().is_some_and(|v| v.len() <= 20_000))
                && launcher
                    .get("overridePaths")
                    .is_none_or(|items| items.as_array().is_some_and(|v| v.len() <= 50_000)),
            "ATLauncher 模组或配置清单格式无效或过长。"
        );
        // 元数据中的路径只用于核对文件集合，不能直接打开清单指定的位置。
        for item in rows(&launcher["mods"]) {
            job.check()?;
            let kind = text(&item["type"]);
            ensure!(valid_text(kind, 64), "ATLauncher 模组缺少有效文件类型。");
            if matches!(kind, "worlds" | "plugins") {
                continue;
            }
            for key in ["disabled", "wasSelected", "skipped", "optional"] {
                ensure!(
                    item.get(key).is_none_or(Value::is_boolean),
                    "ATLauncher 模组启用状态无效。"
                );
            }
            let disabled = item["disabled"] == true || item["wasSelected"] == false;
            let skipped = item["skipped"] == true;
            ensure!(
                !skipped || disabled || item["optional"] == true,
                "ATLauncher 尚有缺失的必需模组，请先在原启动器完成安装。"
            );
            let folder = if item["path"].is_null() {
                match kind {
                    "mods" | "coremods" => kind.to_owned(),
                    "resourcepack" => "resourcepacks".to_owned(),
                    "shaderpack" => "shaderpacks".to_owned(),
                    "datapack" => "datapacks".to_owned(),
                    "ic2lib" => "mods/ic2".to_owned(),
                    "denlib" => "mods/denlib".to_owned(),
                    "dependency" => format!("mods/{mc}"),
                    _ => String::new(),
                }
            } else {
                let directory = item["path"]
                    .as_str()
                    .context("ATLauncher 模组目录字段无效。")?
                    .replace('\\', "/");
                ensure!(
                    directory.encode_utf16().count() <= 1024,
                    "ATLauncher 模组路径过长。"
                );
                directory.strip_suffix('/').unwrap_or(&directory).to_owned()
            };
            if folder.is_empty() && (disabled || skipped) {
                continue;
            }
            let file = text(&item["file"]);
            let name = format!("{folder}/{file}");
            let key = files::key(&name);
            ensure!(
                !file.contains('/')
                    && files::game_path(&name)
                    && game_root(key.split('/').next().unwrap_or_default()),
                "ATLauncher 模组的相对路径无效或不支持该客户端类型。"
            );
            if disabled || skipped {
                self.inactive.insert(key);
            } else {
                ensure!(!excluded(&key), "必需模组文件和隐私过滤规则冲突。");
                self.required.insert(key);
            }
        }
        ensure!(
            self.required.is_disjoint(&self.inactive),
            "同一个模组同时被标记为启用和停用。"
        );
        for value in rows(&launcher["overridePaths"]) {
            job.check()?;
            let path = text(value).replace('\\', "/");
            ensure!(files::game_path(&path), "ATLauncher 配置路径无效。");
            let key = files::key(&path);
            if game_root(key.split('/').next().unwrap_or_default())
                && !excluded(&key)
                && !self.inactive.contains(&key)
            {
                self.required.insert(key);
            }
        }
        Ok(())
    }

    fn walk(
        &mut self,
        root: &Path,
        folder: &Path,
        profile: &Profile,
        content: &mut Content,
        job: &Job,
    ) -> Result<()> {
        static CONFIG: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"\A(?:config|defaultconfigs|kubejs/config)/.*\.(?:json5?|jsonc|toml|cfg|ini|conf|properties|ya?ml|txt)\z"
        ).expect("内置配置后缀模式应当有效")
        });
        // 先确认目录本身，再逐项枚举。根目录之外的内容不会因清单中出现某个文件名而被递归扫描。
        files::check_dir(folder)?;
        for item in fs::read_dir(folder).context("无法枚举 ATLauncher 游戏内容。")? {
            job.check()?;
            self.count += 1;
            ensure!(
                self.count <= 50_000,
                "ATLauncher 实例的目录项超过 50000 个。"
            );
            let item = item?;
            let source = item.path();
            let relative = source
                .strip_prefix(root)?
                .to_str()
                .context("本机游戏路径无法无损转换为 Unicode。")?;
            #[cfg(windows)]
            let relative = &relative.replace('\\', "/");
            let key = files::key(relative);
            if folder == root && !game_root(&key) {
                continue;
            }
            ensure!(
                files::game_path(relative) && self.seen.insert(key.clone()),
                "ATLauncher 实例存在非法游戏路径或大小写别名。"
            );
            if excluded(&key) || self.inactive.contains(&key) {
                continue;
            }
            let meta = fs::symlink_metadata(&source)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                ensure!(
                    meta.dev() == fs::symlink_metadata(folder)?.dev(),
                    "ATLauncher 实例内部存在其他挂载的文件系统。"
                );
            }
            if meta.is_dir() {
                self.walk(root, &source, profile, content, job)?;
                continue;
            }
            ensure!(
                folder != root && files::exists(&source, false)?,
                "游戏内容目录包含链接或特殊文件。"
            );
            ensure!(
                content.files.len() < 20_000
                    && meta.len() <= files::MAX_FILE
                    && self.total <= files::MAX_TOTAL - meta.len(),
                "ATLauncher 实例超过允许的文件数或大小。"
            );
            ensure!(
                !profile.loader.is_empty()
                    || !(key.starts_with("mods/") || key.starts_with("coremods/"))
                    || !key.ends_with(".jar"),
                "实例包含模组，但没有记录加载器。"
            );
            // 验证文件时同时检查常见文本配置中的账号或启动参数。用户数据既不进计划，也不进下载缓存。
            let mut digest = Digest::new(256)?;
            let mut tail = Vec::new();
            let config = CONFIG.is_match(&key);
            let mut private = false;
            files::read(&source, meta.len(), job, |block| {
                if config && !private {
                    private = sensitive(&mut tail, block);
                }
                digest.update(block);
                Ok(())
            })?;
            if private {
                ensure!(
                    !self.required.contains(&key),
                    "实例声明的配置包含账号信息或启动参数，无法安全导入。"
                );
                continue;
            }
            self.total += meta.len();
            self.required.remove(&key);
            content.files.push(Artifact {
                path: relative.to_owned(),
                hash: digest.finish(),
                size: meta.len(),
                origin: Origin::Local(root.to_owned()),
            });
        }
        Ok(())
    }
}

pub(super) fn resolve(
    root: &Path,
    project: &Project,
    release: &Release,
    job: &Job,
) -> Result<(Profile, Content)> {
    // 先按项目号和发布时间验证选择仍在公开目录中，再核对版本详情。绝不使用 serverZipURL。
    ensure!(
        safe_name(&project.id)
            && valid_version(&release.id)
            && minecraft_version(&release.mc)
            && versions(project, job)?
                .iter()
                .any(|entry| entry.id == release.id
                    && entry.mc == release.mc
                    && entry.data == release.data),
        "ATLauncher 所选版本不属于该公开项目。"
    );
    let detail = request(&format!("pack/{}/{}", project.id, release.id), job)?;
    ensure!(
        detail["version"] == release.id
            && detail["minecraftVersion"] == release.mc
            && detail["published"] == release.data["published"],
        "ATLauncher 发布信息已变更，请重新选择。"
    );
    job.progress("核验 ATLauncher 本地实例", 0, 0);
    files::local_root(root)?;
    let metadata = root.join("instance.json");
    let size = fs::symlink_metadata(&metadata)
        .context("请直接选择包含 instance.json 的 ATLauncher 实例目录。")?
        .len();
    ensure!(
        (1..=64 * files::MIB).contains(&size),
        "ATLauncher 实例信息为空或超过 64 MiB。"
    );
    let mut inventory = Inventory::default();
    let (profile, hash) = {
        // 大型原始 JSON 只在核对身份和声明时存在，遍历文件前释放无关信息。
        let mut bytes = Vec::with_capacity(size as usize);
        let mut digest = Digest::new(256)?;
        files::read(&metadata, size, job, |block| {
            digest.update(block);
            bytes.extend_from_slice(block);
            Ok(())
        })?;
        let data: Value =
            serde_json::from_slice(&bytes).context("ATLauncher 实例信息不是有效 JSON。")?;
        let profile = identity(&data, project, release)?;
        inventory.declarations(&data["launcher"], &profile.mc, job)?;
        (profile, digest.finish())
    };
    let mut content = Content::default();
    inventory.walk(root, root, &profile, &mut content, job)?;
    ensure!(
        inventory.required.is_empty(),
        "本地实例缺少 {} 个必需文件，请在 ATLauncher 中修复。",
        inventory.required.len()
    );
    ensure!(
        !content.files.is_empty(),
        "该实例没有可导入的模组、脚本、配置或资源包。"
    );
    ensure!(
        files::matches(&metadata, size, &hash, job)?,
        "本地实例信息已改变，请重新选择。"
    );
    Ok((profile, content))
}
