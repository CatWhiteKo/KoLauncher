//! FTB 公开目录与按文件发布的客户端清单。
//!
//! FTB 自有 HTTPS 文件和 CurseForge 双编号引用有明确的边界，后者按项目和文件号核对目录。

use super::{
    Artifact, Content, Kind, Origin, Page, Profile, Project, Query, Release, Source, curse, files,
    minecraft_version, network, rows, supported_loader, text, valid_text, valid_version,
};
use crate::job::Job;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{cmp::Reverse, collections::HashSet, sync::Arc};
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
    checked(network::catalog(Source::Ftb, url, job)?)
}

/// 列表和详情共用状态校验，只有列表能在超时后换用备用索引。
fn checked(result: Value) -> Result<Value> {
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

pub(super) fn search(query: &Query, job: &Job) -> Result<Page<Project>> {
    let term = query.term.trim();
    let mut limit = 100;
    let response = loop {
        // FTB 查询只有上限，没有偏移。恰好填满时扩大范围，避免前端错误地把第一页当作所有项目。
        let mut url = Url::parse(&format!("{BASE}search/{limit}/detailed"))?;
        url.query_pairs_mut()
            .append_pair("term", if term.is_empty() { "*" } else { term });
        let response = checked(network::listing(query, url, job)?)?;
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
        // 项目标签不一定列出全部历史版本。具体客户端版本由发行清单的 targets 决定。
        if !seen.insert(number) {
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
                    name == "minecraft" && profile.mc.is_empty() && minecraft_version(version),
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
            // 保留实际发布时间供主动更新比较，缺少时间时不能用版本名推算新旧。
            data: Arc::new(json!({"loaderVersion":profile.loader_version,"released":item["released"]})),
        };
        items.push((
            item["released"].as_i64().unwrap_or_default(),
            number,
            release,
        ));
    }
    // 降序使用清单发布时间及稳定编号，不猜测版本名称的语义。
    items.sort_by_key(|(date, number, _)| Reverse((*date, *number)));
    ensure!(!items.is_empty(), "此 FTB 项目没有可安装的客户端版本。");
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
                required: item["optional"] != true,
            },
            restricted,
        ));
    }
    let mut urls = Vec::new();
    if !raw.is_empty() {
        urls.push(asset(raw, false).context("FTB 文件的下载地址不受支持。")?);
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

/// 保留 FTB 指定的落盘位置和内容约束。同一份 CurseForge 文件可以对应多个不同位置。
pub(super) struct Link {
    pub(super) path: String,
    pub(super) reference: curse::Reference,
    size: Option<u64>,
    hash: Option<String>,
    restricted: bool,
}

impl Link {
    /// 展开可选列表与正式安装均逐项核对双编号、长度和摘要，不依赖批量响应的次序。
    pub(super) fn bind(&self, file: &curse::File) -> Result<Artifact> {
        ensure!(
            file.id == self.reference.id
                && file.project == self.reference.project
                && self.size.is_none_or(|size| size == file.size)
                && self.hash.as_ref().is_none_or(|h| h.len() != 40 || h == &file.sha1),
            "CurseForge 文件身份与 FTB 清单不符。"
        );
        // 任一来源禁止分发时都不能使用直链，交给统一的手动补齐流程。
        let mut file = file.clone();
        if self.restricted {
            file.download = None;
        }
        // 保留 FTB 强摘要，安装器复制时还会核对官方 SHA-1。
        Ok(Artifact {
            path: self.path.clone(),
            hash: self.hash.clone().unwrap_or_else(|| file.sha1.clone()),
            size: file.size,
            origin: Origin::Curse(file),
        })
    }
}

/// 将直链和待授权引用分开。只解析本行，不在这里发起任何目录或文件请求。
enum Entry {
    Direct(Artifact),
    Linked(Link),
}

fn entry(item: &Value) -> Result<Entry> {
    let path = path(item)?;
    let hash = checksum(item)?;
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
    // 直链必须自带完整身份，双编号引用可由目录补充缺少的长度和摘要。
    Ok(match origin(item)? {
        Pending::Remote(urls) => Entry::Direct(Artifact {
            path,
            hash: hash.context("FTB 直链文件缺少摘要。")?,
            size: size.context("FTB 直链文件缺少大小。")?,
            origin: Origin::Remote(urls),
        }),
        Pending::Curse(reference, restricted) => Entry::Linked(Link {
            path,
            reference,
            size,
            hash,
            restricted,
        }),
    })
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
            // 可选引用不进入必需文件的查询批次。展开前不访问 CurseForge，错误只禁用本行。
            match entry(item) {
                Ok(Entry::Linked(link)) => content.optional.link(link),
                Ok(Entry::Direct(file)) => content.optional.push(text(&item["name"]), Ok(file)),
                Err(error) => content.optional.push(text(&item["name"]), Err(error)),
            }
            continue;
        }
        ensure!(pending.len() < 20_000, "FTB 必需文件超过 20000 项。");
        // 必需文件仍严格检查，保留清单顺序并收集待核验的双编号。
        let file = entry(item)?;
        if let Entry::Linked(link) = &file {
            references.push(link.reference);
        }
        pending.push(file);
    }
    // 必需引用立即核对项目归属和授权，任何缺项均中止预览。
    let verified = curse::bind(&references, Source::Ftb, job)?;
    for file in pending {
        job.check()?;
        content.files.push(match file {
            Entry::Direct(file) => file,
            Entry::Linked(link) => link.bind(
                verified.get(&link.reference.id)
                    .context("缺少已核对的 CurseForge 文件。")?,
            )?,
        });
    }
    ensure!(!content.files.is_empty(), "FTB 清单没有必需的客户端文件。");
    Ok((profile, content))
}
