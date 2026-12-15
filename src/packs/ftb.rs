//! FTB 公开目录与按文件发布的客户端清单。
//!
//! FTB 自有 HTTPS 文件和 CurseForge 双编号引用有明确的边界，后者只经目录服务解析。

use super::{
    Artifact, Content, Kind, Origin, Page, Profile, Project, Query, Release, Source, curse, files,
    modern, network, rows, supported_loader, text, valid_text, valid_version,
};
use crate::job::Job;
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::HashSet,
    sync::{Arc, LazyLock},
};
use url::Url;

const BASE: &str = "https://api.feed-the-beast.com/v1/modpacks/public/modpack/";

/// FTB 接口有时把 ID 编码为十进制字符串。拒绝符号、前导零、浮点数与越界编号。
fn id(value: &Value) -> Result<u64> {
    if let Some(name) = value.as_str() {
        let number = name.parse::<u64>().context("FTB 编号无效。")?;
        ensure!(
            name == number.to_string() && (1..=i32::MAX as u64).contains(&number),
            "FTB 编号越界。"
        );
        return Ok(number);
    }
    super::numeric_id(value)
}

fn visible(row: &Value) -> bool {
    row.get("private").is_none_or(|private| private == false) && row["type"] != "archived"
}

fn request(url: Url, job: &Job) -> Result<Value> {
    let result = network::catalog(Source::Ftb, url, job)?;
    ensure!(
        result["status"] == "success",
        "FTB 没有返回有效数据，请稍后重试。"
    );
    Ok(result)
}

fn asset(raw: &str, icon: bool) -> Option<Url> {
    let url = network::address(raw)?;
    let host = url.host_str()?;
    (raw.len() <= 4096
        && url.path().len() > 1
        && (host == "cdn.feed-the-beast.com" || (!icon && host == "files.feed-the-beast.com")))
        .then_some(url)
}

fn obsolete(tags: &[Value]) -> bool {
    static OLD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A1\.(?:[0-9]|1[0-8])(?:\.[0-9]{1,3})?\z")
            .expect("内置游戏版本过滤模式应当有效")
    });
    // 只有全部已识别游戏版本都早于支持范围时才过滤，未标游戏的项目继续看具体发行版。
    let mut found = false;
    for tag in tags {
        let name = text(&tag["name"]);
        if modern(name) {
            return false;
        }
        found |= OLD.is_match(name);
    }
    found
}

pub(super) fn search(query: &Query, job: &Job) -> Result<Page<Project>> {
    let term = query.term.trim();
    let mut limit = 100;
    let response = loop {
        // FTB 查询只有上限，没有偏移。恰好填满时扩大范围，避免前端错误地把第一页当作所有项目。
        let mut url = Url::parse(&format!("{BASE}search/{limit}/detailed"))?;
        url.query_pairs_mut()
            .append_pair("term", if term.is_empty() { "*" } else { term });
        let response = request(url, job)?;
        let packs = response["packs"].as_array().context("FTB 项目列表无效。")?;
        ensure!(
            packs.len() <= limit && response["count"] == packs.len(),
            "FTB 项目列表不完整。"
        );
        if packs.len() < limit {
            break response;
        }
        ensure!(limit < 1600, "FTB 搜索结果过多，请缩小搜索范围。");
        limit *= 2;
    };
    let mut seen = HashSet::new();
    let mut projects = Vec::new();
    for row in rows(&response["packs"]) {
        job.check()?;
        ensure!(row["provider"].is_string(), "FTB 项目来源字段无效。");
        if row["provider"] != "ftb" || !visible(row) {
            continue;
        }
        let number = id(&row["id"])?;
        let tags = rows(&row["tags"]);
        let name = text(&row["name"]).trim();
        ensure!(
            tags.len() <= 128 && valid_text(name, 256),
            "FTB 项目信息无效。"
        );
        if obsolete(tags) || !seen.insert(number) {
            continue;
        }
        let authors = rows(&row["authors"]);
        let art = rows(&row["art"]);
        ensure!(
            authors.len() <= 32 && art.len() <= 64,
            "FTB 作者或封面数量异常。"
        );
        let mut names = Vec::new();
        for item in authors {
            let author = text(&item["name"]).trim();
            if valid_text(author, 128) && !names.contains(&author) {
                names.push(author);
            }
        }
        // 只接受官方方形封面。对外项目地址由核实过的公开编号产生。
        let icon = art
            .iter()
            .filter(|entry| entry["type"] == "square")
            .find_map(|entry| asset(text(&entry["url"]), true))
            .map(String::from)
            .unwrap_or_default();
        let description = text(&row["synopsis"])
            .chars()
            .take(2048)
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        projects.push(Project {
            source: Source::Ftb,
            kind: Kind::Pack,
            id: number.to_string(),
            name: name.to_owned(),
            author: names.join("、"),
            description,
            website: format!("https://www.feed-the-beast.com/modpacks/{number}"),
            icon,
            data: Arc::new(Value::Null),
        });
    }
    Ok(query.page(projects))
}

fn targets(values: &Value) -> Result<Profile> {
    let items = rows(values);
    ensure!(
        !items.is_empty() && items.len() <= 32,
        "FTB 游戏或加载器目标列表无效。"
    );
    let mut profile = Profile::default();
    for item in items {
        let name = text(&item["name"]).to_ascii_lowercase();
        let version = text(&item["version"]);
        match text(&item["type"]).to_ascii_lowercase().as_str() {
            "game" => {
                ensure!(
                    name == "minecraft" && profile.mc.is_empty() && modern(version),
                    "FTB 游戏版本不受支持或重复。"
                );
                profile.mc = version.to_owned();
            }
            "modloader" => {
                ensure!(
                    profile.loader.is_empty()
                        && supported_loader(&name)
                        && valid_version(version)
                        && version.as_bytes()[0].is_ascii_digit(),
                    "FTB 加载器或构建号无效。"
                );
                profile.loader = name;
                profile.loader_version = version.to_owned();
            }
            // Java 只由游戏的官方清单决定，不采用包作者给出的命令行或运行时。
            "runtime" => {}
            _ => bail!("FTB 的目标类型不受支持。"),
        }
    }
    profile.validate(false)?;
    Ok(profile)
}

/// FTB 将描述、宣传图和发行信息放在同一份清单中，先校验归属再分别取用。
pub(super) fn details(project: &Project, job: &Job) -> Result<Value> {
    let project_id = id(&json!(project.id))?;
    let data = request(Url::parse(&format!("{BASE}{project_id}"))?, job)?;
    ensure!(
        id(&data["id"])? == project_id && visible(&data),
        "FTB 项目已变更或不可用。"
    );
    Ok(data)
}

pub(super) fn versions(project: &Project, job: &Job) -> Result<Vec<Release>> {
    let data = details(project, job)?;
    let entries = data["versions"]
        .as_array()
        .filter(|rows| rows.len() <= 2000)
        .context("FTB 版本列表无效或超过 2000 项。")?;
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for item in entries {
        job.check()?;
        if !visible(item) {
            continue;
        }
        let number = id(&item["id"])?;
        let name = text(&item["name"]);
        ensure!(
            valid_text(name, 128) && seen.insert(number),
            "FTB 发布名称无效或版本重复。"
        );
        let Ok(profile) = targets(&item["targets"]) else {
            continue;
        };
        let release = Release {
            id: number.to_string(),
            name: name.to_owned(),
            mc: profile.mc,
            loader: profile.loader,
            source: Source::Ftb,
            project: project.id.clone(),
            website: project.website.clone(),
            data: Arc::new(json!({"loaderVersion":profile.loader_version})),
        };
        items.push((
            item["released"].as_i64().unwrap_or_default(),
            number,
            release,
        ));
    }
    // 降序使用清单发布时间及稳定编号，不猜测版本名称的语义。
    items.sort_by_key(|(date, number, _)| Reverse((*date, *number)));
    ensure!(!items.is_empty(), "此 FTB 项目没有受支持的现代客户端版本。");
    Ok(items.into_iter().map(|(_, _, release)| release).collect())
}

fn path(entry: &Value) -> Result<String> {
    let base = entry["path"].as_str().context("FTB 文件目录无效。")?;
    let name = text(&entry["name"]);
    // FTB 以 ./ 为根，目录可能带一个尾斜线。不能先规范化并掩盖中间的非法路径段。
    let base = if base == "." {
        ""
    } else {
        base.strip_prefix("./").unwrap_or(base)
    };
    ensure!(
        !name.is_empty() && !name.contains('/') && !base.starts_with('/') && !base.contains("//"),
        "FTB 文件路径无效。"
    );
    let base = base.strip_suffix('/').unwrap_or(base);
    let path = if base.is_empty() {
        name.to_owned()
    } else {
        format!("{base}/{name}")
    };
    ensure!(files::game_path(&path), "FTB 文件路径不受支持。");
    Ok(path)
}

fn checksum(row: &Value) -> Result<Option<String>> {
    let hashes = &row["hashes"];
    ensure!(
        hashes.is_null() || hashes.is_object(),
        "FTB 文件摘要字段无效。"
    );
    // 按强度选择摘要。存在但格式错误的 SHA-512 / SHA-256 视为完整性问题。
    for (key, length) in [("sha512", 128), ("sha256", 64), ("sha1", 40)] {
        if let Some(value) = hashes.get(key) {
            return Ok(Some(files::hash(text(value), length)?));
        }
    }
    if !row["sha1"].is_null() {
        return Ok(Some(files::hash(text(&row["sha1"]), 40)?));
    }
    Ok(None)
}

enum Pending {
    Remote(Vec<Url>),
    Curse(curse::Reference, bool),
}

fn origin(item: &Value) -> Result<Pending> {
    let curse = &item["curseforge"];
    ensure!(
        curse.is_null() || curse.is_object(),
        "FTB 的 CurseForge 引用格式无效。"
    );
    let mut restricted = false;
    for record in [item, curse] {
        ensure!(
            (record["isAvailable"].is_null() || record["isAvailable"] == true)
                && (record["allowModDistribution"].is_null()
                    || record["allowModDistribution"].is_boolean()),
            "FTB 文件已下架或分发字段无效。"
        );
        restricted |= record["allowModDistribution"] == false;
    }
    ensure!(
        item["url"].is_null() || item["url"].is_string(),
        "FTB 文件地址格式无效。"
    );
    let raw = text(&item["url"]);
    let forge = Url::parse(raw).is_ok_and(|url| {
        url.host_str()
            .is_some_and(|host| host.ends_with(".forgecdn.net"))
    });
    // 受限文件和 ForgeCDN 引用都交回统一的授权确认流程，忽略直链及镜像。
    if restricted || forge || (raw.is_empty() && !curse.is_null()) {
        return Ok(Pending::Curse(
            curse::Reference {
                project: id(&curse["project"])?,
                id: id(&curse["file"])?,
                required: true,
            },
            restricted,
        ));
    }
    let mut urls = Vec::new();
    if !raw.is_empty() {
        urls.push(asset(raw, false).context("FTB 必需文件的下载地址不受支持。")?);
    }
    let mirrors = rows(&item["mirrors"]);
    ensure!(mirrors.len() <= 16, "FTB 文件镜像过多。");
    for item in mirrors {
        if let Some(url) = asset(text(item), false)
            && !urls.contains(&url)
        {
            urls.push(url);
        }
    }
    ensure!(
        !urls.is_empty(),
        "FTB 未提供文件的公开下载地址或 CurseForge 双编号。"
    );
    Ok(Pending::Remote(urls))
}

pub(super) fn resolve(
    project: &Project,
    release: &Release,
    job: &Job,
) -> Result<(Profile, Content)> {
    let project_id = id(&json!(project.id))?;
    let version_id = id(&json!(release.id))?;
    let data = request(
        Url::parse(&format!("{BASE}{project_id}/{version_id}"))?,
        job,
    )?;
    let profile = targets(&data["targets"])?;
    // 列表和安装清单必须描述同一个具体发布，防止刷新后变成另一游戏或加载器版本。
    ensure!(
        id(&data["parent"])? == project_id
            && id(&data["id"])? == version_id
            && visible(&data)
            && data["name"] == release.name
            && profile.mc == release.mc
            && profile.loader == release.loader
            && release.data["loaderVersion"] == profile.loader_version,
        "FTB 版本或加载器信息已改变，请重新选择。"
    );
    let entries = rows(&data["files"]);
    ensure!(
        !entries.is_empty() && entries.len() <= 50_000,
        "FTB 清单为空或文件过多。"
    );
    let mut content = Content::default();
    let mut pending = Vec::new();
    let mut references = Vec::new();
    for item in entries {
        job.check()?;
        for flag in ["serveronly", "clientonly", "optional"] {
            ensure!(
                item.get(flag).is_none_or(Value::is_boolean),
                "FTB 客户端标记格式无效。"
            );
        }
        if item["serveronly"] == true {
            ensure!(
                item["clientonly"] != true,
                "FTB 文件同时标记为客户端和服务端专用。"
            );
            continue;
        }
        if item["optional"] == true {
            content.optional += 1;
            continue;
        }
        ensure!(pending.len() < 20_000, "FTB 必需文件超过 20000 项。");
        let origin = origin(item)?;
        let size = if item["size"].is_null() {
            None
        } else {
            Some(
                item["size"]
                    .as_u64()
                    .filter(|size| *size <= files::MAX_FILE)
                    .context("FTB 文件大小无效。")?,
            )
        };
        if let Pending::Curse(reference, _) = &origin {
            references.push(*reference);
        }
        pending.push((path(item)?, size, checksum(item)?, origin));
    }
    // 双编号按批查询并映射回原始路径，服务返回的数组顺序不能决定文件归属。
    let verified = curse::bind(&references, Source::Ftb, job)?;
    for (path, size, hash, origin) in pending {
        let (origin, size, hash) = match origin {
            Pending::Remote(urls) => (
                Origin::Remote(urls),
                size.context("FTB 直链文件缺少大小。")?,
                hash.context("FTB 直链文件缺少摘要。")?,
            ),
            Pending::Curse(reference, restricted) => {
                let mut file = verified
                    .get(&reference.id)
                    .context("缺少已核对的 CurseForge 文件。")?
                    .clone();
                ensure!(
                    file.project == reference.project
                        && size.is_none_or(|size| size == file.size)
                        && hash
                            .as_ref()
                            .is_none_or(|h| h.len() != 40 || h == &file.sha1),
                    "CurseForge 文件身份与 FTB 清单不符。"
                );
                if restricted {
                    file.ticket.clear();
                }
                // 同时保留强摘要与官方 SHA-1，复制到实例时做双重校验。
                let hash = hash.unwrap_or_else(|| file.sha1.clone());
                let size = file.size;
                (Origin::Curse(file), size, hash)
            }
        };
        content.files.push(Artifact {
            path,
            hash,
            size,
            origin,
        });
    }
    ensure!(!content.files.is_empty(), "FTB 清单没有必需的客户端文件。");
    Ok((profile, content))
}
