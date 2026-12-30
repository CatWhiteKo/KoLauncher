//! CurseForge 公开目录、文件身份和本地 v1 整合包清单。
//! 目录请求采用官方 v1 接口格式，由网络层选择 MCIM 或官方来源。文件仅使用上游明确给出的地址。

use super::{
    Choice, Kind, Manual, Options, Page, Payload, Plan, Preview, Profile, Project, Query, Release,
    Source, Target, archive::Archive, files, minecraft_version, network, numeric_id, rows,
    supported_loader, text, transfer, valid_text, valid_version,
};
use crate::job::Job;
use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
};
use url::Url;

// 目录搜索已拿到项目图标。只在进程内暂存最近预览过的整合包地址，供详情没有截图
// 或缺少图标字段时使用。地址不会写入实例清单，下载时仍需通过 ForgeCDN 白名单。
static PACK_ICONS: Mutex<VecDeque<(u64, String)>> = Mutex::new(VecDeque::new());

pub(super) fn pack_icon(id: u64) -> Option<String> {
    let icons = PACK_ICONS.lock().expect("整合包图标缓存锁异常");
    icons
        .iter()
        .find(|(key, _)| *key == id)
        .map(|(_, url)| url.clone())
}

pub(super) fn class(kind: Kind) -> u64 {
    match kind {
        Kind::Pack => 4471,
        Kind::Mod => 6,
        Kind::Resource => 12,
        Kind::Shader => 6552,
    }
}

/// 同一加载器在单选参数中使用编号，独立筛选参数则使用官方枚举名称。
fn loader_filter(name: &str) -> Result<(u64, &'static str)> {
    match name {
        "forge" => Ok((1, "Forge")),
        "fabric" => Ok((4, "Fabric")),
        "quilt" => Ok((5, "Quilt")),
        "neoforge" => Ok((6, "NeoForge")),
        _ => bail!("不支持所选模组加载器。"),
    }
}

/// 此处只接受代码中固定的接口路径和已校验的数字编号，用户搜索词统一从查询参数传入。
fn api(path: &str) -> Result<Url> {
    Ok(Url::parse("https://api.curseforge.com/v1/")?.join(path)?)
}

/// 两个来源都要满足 Minecraft 的记录约束。先检查数量和归属，再交给具体目录核对分类或项目。
fn records(response: &mut Value, limit: usize) -> Result<Vec<Value>> {
    let entries = response["data"]
        .as_array_mut()
        .filter(|list| list.len() <= limit)
        .map(std::mem::take)
        .context("CurseForge 返回的目录格式或数量无效。")?;
    let mut seen = HashSet::new();
    for row in &entries {
        ensure!(row["gameId"] == 432, "CurseForge 返回了其他游戏的记录。");
        ensure!(
            seen.insert(numeric_id(&row["id"])?),
            "CurseForge 返回了重复记录。"
        );
    }
    Ok(entries)
}

/// 版本、图库和正文都依据同一份目录快照定位项目。不要把展示名或任意网页地址拼入接口。
fn project_id(project: &Project) -> Result<u64> {
    let id = numeric_id(&project.data["id"])?;
    ensure!(
        project.source == Source::CurseForge && project.id == id.to_string(),
        "CurseForge 项目编号不符。"
    );
    Ok(id)
}

/// 浏览目录时沿用已核对的项目数据，即使没有截图也可以独立加载作者正文。
/// 本地实例只有编号，单独请求图库即可。封面加载不会请求 CFWidget 或解析作者介绍。
pub(super) fn details(project: &Project, job: &Job) -> Result<Arc<Value>> {
    let id = project_id(project)?;
    let data = if project.data.get("gameId").is_some() {
        project.data.clone()
    } else {
        let mut reply = network::curse_api(&api(&format!("mods/{id}"))?, None, job)?;
        Arc::new(reply["data"].take())
    };
    ensure!(
        data["id"] == id && data["gameId"] == 432 && data["classId"] == class(project.kind),
        "CurseForge 项目介绍与当前条目不符。"
    );
    Ok(data)
}

/// CFWidget 同时返回下载链接和版本集合。只反序列化项目身份与作者 HTML，避免把其他字段
/// 带入安装、版本选择、文件校验或官网跳转流程。
#[derive(serde::Deserialize)]
struct WidgetDescription {
    id: u64,
    game: String,
    #[serde(rename = "type")]
    category: String,
    description: String,
}

fn widget_body(data: &[u8], id: u64, kind: Kind) -> Result<String> {
    let item: WidgetDescription =
        serde_json::from_slice(data).context("CFWidget 项目介绍格式无效。")?;
    let category = match kind {
        Kind::Pack => "Modpacks",
        Kind::Mod => "Mods",
        Kind::Resource => "Resource Packs",
        Kind::Shader => "Shaders",
    };
    // 项目名可能改动，使用稳定的数字编号、游戏及分类确认归属，拒绝错误缓存和跨项目跳转。
    ensure!(
        item.id == id && item.game == "minecraft" && item.category == category,
        "CFWidget 返回的项目、游戏或分类与当前选择不符。"
    );
    Ok(item.description)
}

/// 只在用户查看项目时获取完整介绍。已有官方授权时优先使用官方原文；无密钥、空正文或请求
/// 失败时，单独向 CFWidget 请求公开项目数据。两个来源都不参与对方的认证。
pub(super) fn description(project: &Project, job: &Job) -> Result<String> {
    let id = project_id(project)?;
    let url = api(&format!("mods/{id}/description"))?;
    match network::official_api(&url, None, job) {
        Ok(Some(mut reply)) => {
            if let Value::String(body) = reply["data"].take()
                && !body.trim().is_empty()
            {
                return Ok(body);
            }
        }
        Ok(None) => {}
        Err(error) => {
            job.check()?;
            eprintln!("CurseForge 项目 {id} 官方正文暂不可用，尝试 CFWidget。{error:#}");
        }
    }

    // 公开接口按编号查询。复用短时缓存，切换详情无需立刻重新下载全部元数据。
    let url = Url::parse(&format!("https://api.cfwidget.com/{id}"))?;
    network::read_catalog(Source::CurseForge, url, None, job, |data| {
        widget_body(data, id, project.kind)
    })
    .context("读取 CFWidget 项目介绍失败。")
}

/// 官网入口沿用当前分类、排序与加载器，所有参数统一编码。
pub fn search_website(params: &Query) -> Result<Url> {
    params.validate()?;
    let sort = match params.sort {
        0 => "relevancy",
        2 => "popularity",
        3 => "latest update",
        4 => "a-z",
        6 => "total downloads",
        11 => "creation date",
        _ => bail!("CurseForge 排序方式无效。"),
    };
    let mut url = Url::parse("https://www.curseforge.com/minecraft/search")?;
    let mut q = url.query_pairs_mut();
    // 侧栏里的资源包和光影包入口沿用同一组筛选参数，分类由页面决定。
    let category = match params.kind {
        Kind::Pack => "modpacks",
        Kind::Resource => "texture-packs",
        Kind::Shader => "shaders",
        Kind::Mod => "mc-mods",
    };
    q.append_pair("class", category)
        .append_pair("page", "1")
        .append_pair("pageSize", "20")
        .append_pair("sortBy", sort);
    if !params.term.trim().is_empty() {
        q.append_pair("search", params.term.trim());
    }
    if !params.mc.is_empty() {
        q.append_pair("version", &params.mc);
    }
    if !params.loader.is_empty() {
        let (id, _) = loader_filter(&params.loader)?;
        q.append_pair("gameVersionTypeId", &id.to_string());
    }
    if !params.filters.categories.is_empty() {
        q.append_pair("categories", &params.filters.categories.join(","));
    }
    drop(q);
    Ok(url)
}

/// 仅在首次选择分类时查询编号。失败不写入缓存，用户刷新时可再次获取。
fn category_ids(slugs: &[&str], job: &Job) -> Result<Vec<u64>> {
    static IDS: std::sync::OnceLock<HashMap<String, u64>> = std::sync::OnceLock::new();
    if IDS.get().is_none() {
        let url = api("categories?gameId=432&classId=4471")?;
        let mut response = network::curse_api(&url, None, job)?;
        let mut ids = HashMap::new();
        for item in records(&mut response, 512)? {
            // 类别接口也可能列出其它资源的分类，仅将整合包及其子分类放入映射。
            if item["classId"] != 4471 && item["parentCategoryId"] != 4471 {
                continue;
            }
            let slug = text(&item["slug"]);
            ensure!(
                valid_text(slug, 128)
                    && ids
                        .insert(slug.to_owned(), numeric_id(&item["id"])?)
                        .is_none(),
                "CurseForge 分类标识无效或重复。"
            );
        }
        ensure!(!ids.is_empty(), "未获取到 CurseForge 整合包分类。");
        let _ = IDS.set(ids);
    }
    let ids = IDS.get().context("未获取到 CurseForge 分类。")?;
    slugs
        .iter()
        .map(|slug| {
            ids.get(*slug)
                .copied()
                .with_context(|| format!("CurseForge 未返回分类 {slug}。"))
        })
        .collect()
}

fn list(params: &Query, project: Option<u64>, job: &Job) -> Result<Page<Value>> {
    ensure!(
        params.offset < 10_000 && (1..=30).contains(&params.limit),
        "超出 CurseForge 分页范围。"
    );
    let limit = params.limit.min(10_000 - params.offset);
    let mut url = if let Some(id) = project {
        api(&format!("mods/{id}/files"))?
    } else {
        api("mods/search")?
    };
    let mut q = url.query_pairs_mut();
    if project.is_none() {
        // 版本页由项目编号确定归属。搜索页必须指定 Minecraft 及当前资源分类。
        ensure!(
            matches!(params.sort, 2 | 3 | 6)
                || params.kind == Kind::Pack && matches!(params.sort, 0 | 4 | 11),
            "CurseForge 排序方式无效。"
        );
        q.append_pair("gameId", "432")
            .append_pair("classId", &class(params.kind).to_string());
        // 相关性沿用官方默认值，名称升序，其余按热度、时间或下载数降序。
        if params.sort != 0 {
            q.append_pair("sortField", &params.sort.to_string())
                .append_pair("sortOrder", if params.sort == 4 { "asc" } else { "desc" });
        }
        if !params.filters.categories.is_empty() {
            let ids = category_ids(&params.filters.categories, job)?;
            if let [id] = ids.as_slice() {
                q.append_pair("categoryId", &id.to_string());
            } else {
                q.append_pair("categoryIds", &serde_json::to_string(&ids)?);
            }
        }
        if !params.term.trim().is_empty() {
            q.append_pair("searchFilter", params.term.trim());
        }
    }
    if !params.mc.is_empty() {
        q.append_pair("gameVersion", &params.mc);
    }
    if !params.loader.is_empty() {
        let (id, name) = loader_filter(&params.loader)?;
        if project.is_none() && params.mc.is_empty() {
            // 搜索只选加载器时需要独立的列表参数，单值参数必须同时指定游戏版本。
            ensure!(
                params.kind == Kind::Pack,
                "按加载器筛选时还需选择游戏版本。"
            );
            q.append_pair("modLoaderTypes", &format!("[{name}]"));
        } else {
            q.append_pair("modLoaderType", &id.to_string());
        }
    }
    q.append_pair("index", &params.offset.to_string())
        .append_pair("pageSize", &limit.to_string());
    drop(q);
    let mut response = network::curse_api(&url, None, job)?;
    let items = records(&mut response, limit)?;
    let total = response["pagination"]["totalCount"]
        .as_u64()
        .unwrap_or((params.offset + items.len()) as u64)
        .min(10_000) as usize;
    Ok(Page { items, total })
}

enum Link {
    Project,
    Version(u64),
    Download(u64),
}

fn website(row: &Value, project: u64, destination: Link) -> String {
    static PATH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A/minecraft/[a-zA-Z0-9_-]+/[a-zA-Z0-9_-]+/?\z")
            .expect("内置 CurseForge 项目页模式应当有效")
    });
    let Some(mut page) = network::address(text(&row["links"]["websiteUrl"])).filter(|url| {
        matches!(
            url.host_str(),
            Some("curseforge.com" | "www.curseforge.com")
        ) && PATH.is_match(url.path())
    }) else {
        return format!("https://www.curseforge.com/projects/{project}");
    };
    // 查看版本详情时只打开文件说明页。进入手动补齐流程后，用户主动点击才打开下载页。
    // 两种链接均由已验证的官方网页产生，不能根据数字编号推导 CDN 地址。
    page.set_query(None);
    let (section, id) = match destination {
        Link::Project => return page.into(),
        Link::Version(id) => ("files", id),
        Link::Download(id) => ("download", id),
    };
    page.set_path(&format!(
        "{}/{section}/{id}",
        page.path().trim_end_matches('/')
    ));
    page.into()
}

/// 目录响应中 latestFiles 会重复携带各版本的依赖和下载地址，不能用于代替用户选择的版本。
fn retain_project(row: &mut Value, display: bool) {
    if let Some(fields) = row.as_object_mut() {
        fields.retain(|key, _| {
            matches!(
                key.as_str(),
                "id" | "gameId" | "classId" | "allowModDistribution" | "links"
            ) || display && matches!(key.as_str(), "downloadCount" | "screenshots" | "logo")
        });
        // 大型清单只用官网地址生成补齐入口，无需为每个项目保留论坛、源码等链接。
        if !display && let Some(links) = fields.get_mut("links").and_then(Value::as_object_mut) {
            links.retain(|name, url| {
                name == "websiteUrl" && url.as_str().is_some_and(|value| value.len() <= 8192)
            });
        }
    }
}

/// 一律按平台项目详情生成同一种快照。索引记录在这里换回站内作者、标题和下载数，
/// 同时丢弃最新文件数组，防止把未选择的发布版当作安装来源。
pub(super) fn from_project(mut row: Value, kind: Kind) -> Result<Project> {
    let project = numeric_id(&row["id"])?;
    let name = text(&row["name"]).trim();
    ensure!(
        row["gameId"] == 432 && row["classId"] == class(kind) && valid_text(name, 256),
        "CurseForge 返回了与所选游戏或分类不一致的项目。"
    );
    let icon = network::address(text(&row["logo"]["thumbnailUrl"]))
        .filter(|url| {
            url.host_str()
                .is_some_and(|host| host.ends_with(".forgecdn.net"))
        })
        .map(String::from)
        .unwrap_or_default();
    let description = text(&row["summary"])
        .chars()
        .take(2048)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // 提取独立的列表文字后，项目数据仅保留详情展示、跳转和下载复核需要的内容。
    let name = name.to_owned();
    let author = text(&row["authors"][0]["name"]).chars().take(128).collect();
    retain_project(&mut row, true);
    Ok(Project {
        source: Source::CurseForge,
        kind,
        id: project.to_string(),
        name,
        author,
        description,
        icon,
        website: website(&row, project, Link::Project),
        data: Arc::new(row),
    })
}

pub(super) fn search(params: &Query, job: &Job) -> Result<Page<Project>> {
    let result = list(params, None, job)?;
    let mut items = Vec::new();
    for row in result.items {
        job.check()?;
        items.push(from_project(row, params.kind)?);
    }
    Ok(Page {
        items,
        total: result.total,
    })
}

pub(super) fn versions(params: &Query, project: &Project, job: &Job) -> Result<Page<Release>> {
    let project_id = project_id(project)?;
    let result = list(params, Some(project_id), job)?;
    let mut items = Vec::new();
    for row in result.items {
        job.check()?;
        let id = numeric_id(&row["id"])?;
        ensure!(
            numeric_id(&row["modId"])? == project_id,
            "CurseForge 文件不属于选中项目。"
        );
        if row["isServerPack"] == true {
            continue;
        }
        let name = [text(&row["displayName"]), text(&row["fileName"])]
            .into_iter()
            .find(|name| valid_text(name, 512))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("文件 {id}"));
        let tags = rows(&row["gameVersions"]);
        let games: Vec<_> = tags
            .iter()
            .map(text)
            .filter(|name| minecraft_version(name))
            .collect();
        let loaders: Vec<_> = tags
            .iter()
            .map(|value| text(value).to_ascii_lowercase())
            .filter(|name| supported_loader(name))
            .collect();
        items.push(Release {
            id: id.to_string(),
            name,
            // 只有来源确实列出该版本时才采用筛选值。仅带加载器或平台标签的文件没有可展示的游戏版本。
            mc: match games.as_slice() {
                [only] => (*only).to_owned(),
                _ if games.contains(&params.mc.as_str()) => params.mc.clone(),
                _ => String::new(),
            },
            loader: if loaders.len() == 1 {
                loaders[0].clone()
            } else {
                params.loader.clone()
            },
            website: website(&project.data, project_id, Link::Version(id)),
            source: Source::CurseForge,
            project: project.id.clone(),
            data: Arc::new(row),
        });
    }
    Ok(Page {
        items,
        total: result.total,
    })
}

/// 文件号、项目号属于两个不同的编号空间，即使数字相同也必须分别核对。
#[derive(Default)]
struct Metadata {
    files: HashMap<u64, File>,
    projects: HashMap<u64, Value>,
}

/// 清单已给出两组编号，可以同时发起查询。两类请求共享三个名额，分批和进度也统一管理。
/// 每个响应仅保留安装需要的字段，避免保留项目下所有历史版本的依赖和下载地址。
fn batches(file_ids: &[u64], project_ids: &[u64], optional: bool, job: &Job) -> Result<Metadata> {
    const LIMIT: usize = 50;
    job.check()?;
    // 先对整份清单去重，防止相同项目或同一 FTB 文件跨批重复请求。
    let unique = |ids: &[u64]| {
        let mut seen = HashSet::new();
        ids.iter()
            .copied()
            .filter(|id| seen.insert(*id))
            .collect::<Vec<_>>()
    };
    let files = unique(file_ids);
    let projects = unique(project_ids);
    let total = files.len() + projects.len();
    if total == 0 {
        return Ok(Metadata::default());
    }
    let phase = match (files.is_empty(), projects.is_empty()) {
        (true, _) => "核对项目分发许可",
        (_, true) => "核对整合包文件",
        _ => "核对文件与分发许可",
    };
    let groups: Vec<_> = files
        .chunks(LIMIT)
        .map(|ids| (false, ids))
        .chain(projects.chunks(LIMIT).map(|ids| (true, ids)))
        .collect();
    let done = Mutex::new(0);
    let fetch = |(projects, group): (bool, &[u64])| -> Result<Metadata> {
        job.check()?;
        let (path, body) = if projects {
            ("mods", json!({"modIds":group}))
        } else {
            ("mods/files", json!({"fileIds":group}))
        };
        let mut response = network::curse_api(&api(path)?, Some(&body), job)?;
        let mut found = Metadata::default();
        for mut row in records(&mut response, group.len())? {
            job.check()?;
            let id = numeric_id(&row["id"])?;
            // records 已拒绝每批内的重复编号。仍按本组核对，禁止拿另一批的响应混入当前查询。
            ensure!(group.contains(&id), "CurseForge 返回了未请求的编号。");
            // 批量核对只保留安装与更新需要的字段，不为每个依赖长期保存项目的全部发行文件。
            if projects {
                retain_project(&mut row, false);
                found.projects.insert(id, row);
            } else {
                // 仅预览可选项时容许缺失文件，必需文件的元数据异常必须中止安装。
                let file = match File::parse(&row) {
                    Ok(file) => file,
                    Err(_) if optional => continue,
                    Err(error) => return Err(error),
                };
                found.files.insert(id, file);
            }
        }
        if groups.len() > 1 {
            // 统计已完成查询的编号，返回先后不影响进度和最后的清单顺序。
            let mut count = done.lock().expect("整合包查询进度锁异常");
            *count += group.len();
            job.progress(phase, *count, total);
        }
        Ok(found)
    };
    if groups.len() == 1 {
        return fetch(groups[0]);
    }
    job.progress(phase, 0, total);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(groups.len().min(3))
        .build()?;
    let responses = pool.install(|| {
        groups
            .par_iter()
            .copied()
            .map(fetch)
            .collect::<Result<Vec<_>>>()
    })?;
    job.check()?;
    let mut result = Metadata::default();
    for response in responses {
        result.files.extend(response.files);
        result.projects.extend(response.projects);
    }
    Ok(result)
}

pub(super) fn project_batch(ids: &[u64], job: &Job) -> Result<HashMap<u64, Value>> {
    Ok(batches(&[], ids, false, job)?.projects)
}

pub(super) fn safe_name(name: &str, kind: Kind) -> bool {
    let ext = if kind == Kind::Mod { ".jar" } else { ".zip" };
    name.len() > 4
        && name.encode_utf16().count() <= 240
        && !name.starts_with('.')
        && !name.contains('/')
        && files::game_path(name)
        && name.to_ascii_lowercase().ends_with(ext)
}

/// 文件地址仅供当前安装使用。补齐窗口只接收文件名、摘要及经过校验的官网链接。
#[derive(Clone)]
pub(super) struct File {
    pub(super) id: u64,
    pub(super) project: u64,
    pub(super) size: u64,
    pub(super) name: String,
    pub(super) sha1: String,
    pub(super) download: Option<Url>,
    pub(super) website: String,
    pub(super) kind: Option<Kind>,
}

impl File {
    /// 仅已核实项目归属的文件才能写入来源记录。分类和长度用于区分同名、同摘要的资源包与光影包。
    pub(super) fn installed_record(&self, name: &str) -> Result<Value> {
        let kind = self.kind.context("无法确认 CurseForge 项目分类。")?;
        ensure!(kind != Kind::Pack && safe_name(name, kind), "安装记录与资源类别不符。");
        Ok(json!({
            "file": name, "gameId": 432, "classId": class(kind),
            "fileId": self.id, "size": self.size, "sha1": self.sha1
        }))
    }

    /// 确认页与实际下载共享文件验证规则，两次都核对来源、项目、分类和版本编号。
    pub(super) fn from_release(project: &Project, release: &Release) -> Result<Self> {
        let mut file = Self::parse(&release.data)?;
        file.bind_project(&project.data)?;
        ensure!(
            project.source == Source::CurseForge
                && release.source == project.source
                && release.project == project.id
                && file.project.to_string() == project.id
                && file.id.to_string() == release.id
                && file.kind == Some(project.kind),
            "所选 CurseForge 项目与文件不一致。"
        );
        Ok(file)
    }

    fn parse(value: &Value) -> Result<Self> {
        let id = numeric_id(&value["id"])?;
        let project = numeric_id(&value["modId"])?;
        ensure!(
            value["isAvailable"] == true
                && matches!(value["isServerPack"], Value::Bool(false) | Value::Null),
            "此 CurseForge 文件已不可用或不适用于客户端。"
        );
        let size = value["fileLength"]
            .as_u64()
            .filter(|n| (1..=files::MAX_FILE).contains(n))
            .context("CurseForge 文件大小无效。")?;
        let name = text(&value["fileName"]);
        ensure!(
            safe_name(name, Kind::Mod) || safe_name(name, Kind::Resource),
            "CurseForge 文件名无效。"
        );
        let mut sha1 = None;
        for hash in rows(&value["hashes"])
            .iter()
            .filter(|item| item["algo"] == 1)
        {
            let digest = files::hash(text(&hash["value"]), 40)?;
            ensure!(
                sha1.as_ref().is_none_or(|old| old == &digest),
                "CurseForge 文件的 SHA-1 冲突。"
            );
            sha1 = Some(digest);
        }
        // 文件和项目两层都可以限制分发。没有合法直链仍保留摘要，用来核验用户自行取得的文件。
        let download =
            if value["allowModDistribution"].is_null() || value["allowModDistribution"] == true {
                network::file_source(text(&value["downloadUrl"]), id, name)
            } else {
                None
            };
        Ok(Self {
            id,
            project,
            name: name.to_owned(),
            size,
            download,
            sha1: sha1.context("CurseForge 文件缺少有效 SHA-1。")?,
            website: format!("https://www.curseforge.com/projects/{project}"),
            // 只有项目记录能确定分类，文件扩展名不能用来区分资源包和光影。
            kind: None,
        })
    }

    fn bind_distribution(&mut self, row: &Value) -> Result<()> {
        // 即使安装路径由其他来源提供，也必须核对项目归属并遵守作者最近的分发设置。
        ensure!(
            row["id"] == self.project && row["gameId"] == 432,
            "CurseForge 文件与项目归属不匹配。"
        );
        let allowed = &row["allowModDistribution"];
        ensure!(
            allowed.is_boolean() || allowed.is_null(),
            "项目分发许可字段无效。"
        );
        if allowed == false {
            self.download = None;
        }
        self.website = website(row, self.project, Link::Download(self.id));
        Ok(())
    }

    fn bind_project(&mut self, row: &Value) -> Result<()> {
        self.bind_distribution(row)?;
        let kind = match numeric_id(&row["classId"])? {
            4471 => Kind::Pack,
            6 => Kind::Mod,
            12 => Kind::Resource,
            6552 => Kind::Shader,
            _ => bail!("此 CurseForge 项目分类不受支持。"),
        };
        ensure!(
            safe_name(&self.name, kind),
            "CurseForge 文件扩展名与项目分类不符。"
        );
        self.kind = Some(kind);
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Reference {
    pub(super) project: u64,
    pub(super) id: u64,
    pub(super) required: bool,
}

fn verify_projects(
    files: &mut [File],
    projects: &HashMap<u64, Value>,
    source: Source,
    job: &Job,
) -> Result<()> {
    for file in files {
        job.check()?;
        let project = projects
            .get(&file.project)
            .with_context(|| format!("缺少 CurseForge 项目 {} 的有效元数据。", file.project))?;
        if source == Source::Ftb {
            // FTB 清单已给出精确目标路径。数据包等项目无需映射到 CurseForge 浏览页的三类目录。
            // 仍须保留双方给出的编号、长度和摘要，最终复制时复核全部内容。
            file.bind_distribution(project)?;
            continue;
        }
        file.bind_project(project)?;
        ensure!(
            file.kind.is_some_and(|kind| kind != Kind::Pack),
            "不能将另一整合包作为模组或资源安装。"
        );
    }
    Ok(())
}

/// 查询时只发送清单里的数字编号。合并结果前必须验证每个文件确实属于声明的项目，
/// 随后再绑定项目分发许可。两类校验完成以前不能使用下载地址。
fn required_metadata(references: &[Reference], selected: &[File], job: &Job) -> Result<Metadata> {
    let ids: Vec<_> = references.iter().map(|item| item.id).collect();
    let projects: Vec<_> = references
        .iter()
        .map(|item| item.project)
        .chain(selected.iter().map(|item| item.project))
        .collect();
    let result = batches(&ids, &projects, false, job)?;
    for reference in references {
        job.check()?;
        let item = result
            .files
            .get(&reference.id)
            .with_context(|| format!("缺少可核验的 CurseForge 文件 {}。", reference.id))?;
        ensure!(
            item.project == reference.project && item.id == reference.id,
            "CurseForge 项目编号与整合包指定文件不符。"
        );
    }
    Ok(result)
}

pub(super) fn bind(
    references: &[Reference],
    source: Source,
    job: &Job,
) -> Result<HashMap<u64, File>> {
    // FTB 允许一份文件映射到多个路径。相同编号只核对一次，原始每条引用仍会逐条检查。
    let metadata = required_metadata(references, &[], job)?;
    let mut files: Vec<_> = metadata.files.into_values().collect();
    verify_projects(&mut files, &metadata.projects, source, job)?;
    Ok(files.into_iter().map(|file| (file.id, file)).collect())
}

pub(super) struct Manifest {
    pub(super) path: PathBuf,
    pub(super) hash: String,
    pub(super) size: u64,
    pub(super) prefix: String,
    references: Vec<Reference>,
    optional: Mutex<HashMap<u64, File>>,
}

impl Manifest {
    pub(super) fn counts(&self) -> (usize, usize) {
        let required = self
            .references
            .iter()
            .filter(|reference| reference.required)
            .count();
        (required, self.references.len() - required)
    }

    pub(super) fn resolve(&self, selected: &[u64], job: &Job) -> Result<Vec<File>> {
        // 只处理确认页显式勾选的可选项，其余项目不查询、不下载、不进入手动补齐。
        let selected_set: HashSet<u64> = selected.iter().copied().collect();
        let required: Vec<_> = self
            .references
            .iter()
            .copied()
            .filter(|item| item.required)
            .collect();
        let mut items = Vec::new();
        {
            let optional = self.optional.lock().expect("可选项清单锁异常");
            for entry in self
                .references
                .iter()
                .filter(|item| !item.required && selected_set.contains(&item.id))
            {
                let file = optional
                    .get(&entry.id)
                    .context("所选可选文件不可用，请重新选择。")?;
                ensure!(file.project == entry.project, "可选文件与整合包清单不符。");
                items.push(file.clone());
            }
        }
        ensure!(
            items.len() == selected.len(),
            "可选文件重复或不属于本次整合包。"
        );
        // 选装文件沿用确认页核验过的版本，但与必需项一起查询项目当前分类和作者分发许可。
        let mut metadata = required_metadata(&required, &items, job)?;
        for reference in required {
            items.push(
                metadata
                    .files
                    .remove(&reference.id)
                    .context("缺少整合包所需文件。")?,
            );
        }
        verify_projects(&mut items, &metadata.projects, Source::CurseForge, job)?;
        Ok(items)
    }
}

/// 展开时只核对文件元数据。允许缺项或单条下架，提交时再按选中的项目核对分发许可。
pub(super) fn optional_files(ids: &[u64], job: &Job) -> Result<HashMap<u64, File>> {
    Ok(batches(ids, &[], true, job)?.files)
}

pub(super) fn choices(manifest: &Manifest, job: &Job) -> Result<Vec<Choice>> {
    let selected: Vec<_> = manifest
        .references
        .iter()
        .filter(|item| !item.required)
        .collect();
    // 下架或缺少有效摘要的选装文件保持禁用，不阻止必需文件安装。
    let ids: Vec<_> = selected.iter().map(|item| item.id).collect();
    let mut available = optional_files(&ids, job)?;
    let mut choices = Vec::with_capacity(selected.len());
    for item in selected {
        job.check()?;
        if available
            .get(&item.id)
            .is_some_and(|file| file.project != item.project)
        {
            available.remove(&item.id);
        }
        let file = available.get(&item.id);
        let name = file
            .map(|file| file.name.clone())
            .unwrap_or_else(|| format!("项目 {} · 文件 {}", item.project, item.id));
        choices.push(Choice {
            id: item.id,
            name,
            available: file.is_some(),
            reason: if file.is_some() {
                String::new()
            } else {
                "文件已下架或无法核验其来源和摘要。".to_owned()
            },
        });
    }
    job.check()?;
    *manifest.optional.lock().expect("可选项清单锁异常") = available;
    Ok(choices)
}

/// 从根清单解析游戏版本及唯一主加载器，保留预发布后缀和完整构建号。
fn profile(data: &Value) -> Result<Profile> {
    let mut profile = Profile {
        mc: text(&data["version"]).to_owned(),
        ..Profile::default()
    };
    ensure!(
        data.get("modLoaders").is_none_or(Value::is_array),
        "整合包加载器列表无效。"
    );
    let loaders = rows(&data["modLoaders"]);
    for item in loaders {
        ensure!(
            item.as_object().is_some_and(|entry| !entry.is_empty())
                && item.get("primary").is_none_or(Value::is_boolean),
            "整合包加载器信息无效。"
        );
        if loaders.len() > 1 && item["primary"] != true {
            continue;
        }
        ensure!(profile.loader.is_empty(), "整合包指定了多个主加载器。");
        let (name, number) = text(&item["id"])
            .split_once('-')
            .context("整合包加载器缺少固定版本。")?;
        ensure!(
            valid_version(number) && number.as_bytes()[0].is_ascii_digit(),
            "整合包加载器版本无效。"
        );
        profile.loader = name.to_ascii_lowercase();
        profile.loader_version = number.to_owned();
    }
    ensure!(
        loaders.is_empty() || !profile.loader.is_empty(),
        "整合包没有指定主加载器。"
    );
    profile.validate(false)?;
    Ok(profile)
}

pub(super) fn read_pack(
    path: &Path,
    mut archive: Archive,
    origin: Option<&File>,
    job: &Job,
) -> Result<Preview> {
    // 在线安装始终使用同一份已核验文件记录决定摘要和来源，本地 ZIP 不能自报项目编号。
    let data: Value =
        serde_json::from_slice(&archive.member("manifest.json", 4 * files::MIB, job)?)
            .context("CurseForge 清单不是有效的 JSON。")?;
    ensure!(
        data["manifestType"] == "minecraftModpack" && data["manifestVersion"] == 1,
        "需要 CurseForge Minecraft 整合包 v1 清单。"
    );
    let name = text(&data["name"]).trim();
    let version = text(&data["version"]).trim();
    ensure!(
        valid_text(name, 256) && (version.is_empty() || valid_text(version, 128)),
        "整合包名称或版本无效。"
    );
    let profile = profile(&data["minecraft"])?;
    let entries = data["files"]
        .as_array()
        .filter(|items| items.len() <= 10_000)
        .context("整合包文件引用无效或超过 10000 项。")?;
    let mut seen = HashSet::new();
    let mut references = Vec::new();
    for row in entries {
        job.check()?;
        let project = numeric_id(&row["projectID"])?;
        let id = numeric_id(&row["fileID"])?;
        ensure!(
            seen.insert(id) && row.get("required").is_none_or(Value::is_boolean),
            "整合包存在重复文件引用或无效的可选标记。"
        );
        references.push(Reference {
            project,
            id,
            required: row["required"] != false,
        });
    }
    let prefix = match data.get("overrides") {
        Some(value) => value.as_str().context("整合包覆盖目录名称无效。")?,
        None => "overrides",
    };
    let prefix = prefix.strip_suffix('/').unwrap_or(prefix).to_owned();
    ensure!(files::relative(&prefix), "整合包的 overrides 目录无效。");
    archive.audit(std::slice::from_ref(&prefix), job)?;
    let manifest = Manifest {
        path: path.to_owned(),
        size: archive.size,
        hash: archive.hash,
        prefix,
        references,
        optional: Mutex::new(HashMap::new()),
    };
    Plan {
        source: Some(Source::CurseForge),
        kind: Kind::Pack,
        profile,
        version: version.to_owned(),
        // 清单里的 files 只标识依赖项。只有平台核对过的外层 ZIP 才能关联整合包封面。
        project: origin
            .map(|file| file.project.to_string())
            .unwrap_or_default(),
        release: origin.map(|file| file.id.to_string()).unwrap_or_default(),
        payload: Payload::Curse(manifest),
    }
    .preview(name.to_owned())
}

pub(super) fn compatible(data: &Value, mc: &str, loader: &str) -> bool {
    let tags = rows(&data["gameVersions"]);
    if !minecraft_version(mc) || !tags.iter().any(|tag| text(tag) == mc) {
        return false;
    }
    if loader.is_empty() {
        return true;
    }
    // 有明确加载器标注时必须匹配。未标的版本由已带 modLoaderType 的目录查询负责筛选。
    let mut any = false;
    for value in tags {
        let name = text(value).to_ascii_lowercase();
        if supported_loader(&name) {
            if name == loader {
                return true;
            }
            any = true;
        }
    }
    !any
}

#[allow(clippy::too_many_arguments)]
pub(super) fn preview(
    root: &Path,
    project: &Project,
    release: &Release,
    target: Option<&Target>,
    loader: &str,
    options: &Options,
    prompt: &dyn Fn(Manual),
    job: &Job,
) -> Result<Preview> {
    let mut file = File::from_release(project, release)?;
    if project.kind == Kind::Pack {
        // 搜索页可能已经打开很久，下载前再次核对分发设置。后续依赖在解析各批清单时单独复核。
        let path = files::cached(root, &file.sha1)?;
        let lookup = || project_batch(&[file.project], job);
        // 再次预览同一 ZIP 时，读缓存与查询作者最新许可互不依赖。只并行本地校验，
        // 收到项目记录且确认归属和许可前，绝不向文件站发出请求。
        let (projects, cached) = if files::exists(&path, false)? {
            rayon::join(lookup, || files::matches(&path, file.size, &file.sha1, job))
        } else {
            (lookup(), Ok(false))
        };
        let projects = projects?;
        let current = projects
            .get(&file.project)
            .context("未找到所选 CurseForge 整合包。")?;
        file.bind_project(current)?;
        ensure!(
            file.kind == Some(Kind::Pack),
            "所选项目已不属于整合包分类。"
        );
        // 在线 ZIP 也可能受分发限制。只有核验过的同一文件才能进入本地清单解析流程。
        if !cached? {
            transfer::obtain(root, std::slice::from_ref(&file), options, prompt, job)?;
        }
        // 即使刚命中缓存，打开 ZIP 时仍检查完整长度、摘要及同一文件句柄的稳定性。
        let archive = Archive::open(&path, Some((&file.sha1, file.size)), job)?;
        let preview = read_pack(&path, archive, Some(&file), job)?;
        // 文件和清单校验通过后才记住本次选择。锁内仅更新少量字符串，不进行磁盘或联网操作。
        if !project.icon.is_empty() {
            let mut icons = PACK_ICONS.lock().expect("整合包图标缓存锁异常");
            icons.retain(|(key, _)| *key != file.project);
            icons.push_front((file.project, project.icon.clone()));
            icons.truncate(16);
        }
        return Ok(preview);
    }
    let target = target.context("请先选择接收文件的实例。")?;
    ensure!(
        crate::library::folders::parent(root, &target.path).is_ok(),
        "所选实例不属于当前实例库。"
    );
    let mut profile = Profile {
        mc: target.mc.clone(),
        loader: target.loader.clone(),
        loader_version: target.loader_version.clone(),
    };
    let check_loader = if project.kind == Kind::Mod {
        ensure!(
            // 部分文件没有在 gameVersions 里逐一标记加载器，只能使用查询时绑定的筛选条件。
            supported_loader(loader)
                && release.loader == loader
                && (profile.loader.is_empty() || loader == profile.loader),
            "所选加载器与已有实例不匹配。"
        );
        profile.loader = loader.to_owned();
        loader
    } else {
        ""
    };
    ensure!(
        compatible(&release.data, &target.mc, check_loader),
        "所选文件不适用于目标实例的游戏或加载器版本。"
    );
    Plan {
        source: Some(Source::CurseForge),
        profile,
        kind: project.kind,
        project: project.id.clone(),
        release: release.id.clone(),
        version: release.name.clone(),
        payload: Payload::Single {
            target: target.clone(),
            file: release.data.clone(),
        },
    }
    .preview(project.name.clone())
}

/// 依赖可能来自本次下载，也可能已经安装。后者仍须参与最后一次内容与重名复核。
#[derive(Default)]
pub(super) struct Selection {
    pub(super) files: Vec<File>,
    pub(super) reused: Vec<(String, u64, String)>,
    pub(super) absent: Vec<String>,
}

/// 只索引实例 mods 第一层，安装记录、显示名和文件名都不能证明一个 JAR 属于哪个项目。
/// 遇到与官方文件等长的候选时再求摘要，同一文件在本轮所有依赖查询中只计算一次。
struct LocalJar {
    name: String,
    disabled: bool,
    sha1: Option<String>,
}

struct LocalMods {
    folder: PathBuf,
    sizes: HashMap<u64, Vec<LocalJar>>,
}

impl LocalMods {
    fn scan(game: &Path, job: &Job) -> Result<Self> {
        let folder = game.join("mods");
        let mut sizes = HashMap::<u64, Vec<LocalJar>>::new();
        if files::exists(&folder, true)? {
            for entry in std::fs::read_dir(&folder)? {
                job.check()?;
                let entry = entry?;
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let disabled = name.to_ascii_lowercase().ends_with(".jar.disabled");
                let base = if disabled {
                    &name[..name.len() - ".disabled".len()]
                } else {
                    &name
                };
                if !safe_name(base, Kind::Mod) || !entry.file_type()?.is_file() {
                    continue;
                }
                let size = entry.metadata()?.len();
                if (1..=files::MAX_FILE).contains(&size) {
                    sizes.entry(size).or_default().push(LocalJar {
                        name,
                        disabled,
                        sha1: None,
                    });
                }
            }
        }
        Ok(Self { folder, sizes })
    }

    fn installed(
        &mut self,
        file: &File,
        disabled: &mut Option<String>,
        job: &Job,
    ) -> Result<Option<String>> {
        let mut active = None;
        for jar in self.sizes.get_mut(&file.size).into_iter().flatten() {
            job.check()?;
            if jar.sha1.is_none() {
                // digest 会再次核验本机普通文件句柄、长度和读取时的变化，不跟随链接。
                jar.sha1 = Some(files::digest(
                    &self.folder.join(&jar.name),
                    file.size,
                    160,
                    job,
                )?);
            }
            if jar.sha1.as_deref() != Some(file.sha1.as_str()) {
                continue;
            }
            // 先记下禁用项，再检查其他兼容版本是否已有启用的文件。禁用项本身永远不参与复用。
            if jar.disabled {
                disabled.get_or_insert_with(|| jar.name.clone());
                continue;
            }
            ensure!(
                active.is_none(),
                "实例中有多份相同的必需依赖，请先检查 {}。",
                jar.name
            );
            active = Some(jar.name.clone());
        }
        Ok(active)
    }
}

/// CurseForge 只约束必需项目，不指定文件号。先在兼容版本中找本地实际启用的文件；
/// 确认没有后才采用原有的下载优先级。返回完整的官方记录，供下一层必需和冲突关系解析。
fn dependency(
    id: u64,
    profile: &Profile,
    local: &mut LocalMods,
    job: &Job,
    mut fetch: impl FnMut(&Query) -> Result<Page<Value>>,
) -> Result<(Value, Option<String>)> {
    job.progress(&format!("解析必需依赖 · {id}"), 0, 0);
    let mut params = Query {
        kind: Kind::Mod,
        mc: profile.mc.clone(),
        loader: profile.loader.clone(),
        limit: 30,
        ..Query::default()
    };
    let mut chosen = None;
    let mut disabled = None;
    loop {
        // 整页都是服务端包、不可用文件或缺少摘要时，继续查看下一页，不能误报依赖缺失。
        job.check()?;
        let page = fetch(&params)?;
        let count = page.items.len();
        let mut release = None;
        let mut preview = None;
        for row in page.items {
            job.check()?;
            if row["modId"] != id
                || !compatible(&row, &profile.mc, &profile.loader)
                || !safe_name(text(&row["fileName"]), Kind::Mod)
            {
                continue;
            }
            let Ok(file) = File::parse(&row) else {
                continue;
            };
            if let Some(name) = local.installed(&file, &mut disabled, job)? {
                return Ok((row, Some(name)));
            }
            // 记住第一页可用结果中的第一个正式版，否则沿用该页首个可用构建。
            // 后续页面仅用于查找本地旧版，不能悄悄改变缺失依赖的下载选择。
            if row["releaseType"] == 1 {
                release.get_or_insert(row);
            } else {
                preview.get_or_insert(row);
            }
        }
        chosen = chosen.or(release).or(preview);
        params.offset += count;
        if count == 0 || params.offset >= page.total || (chosen.is_some() && local.sizes.is_empty())
        {
            break;
        }
    }
    // 如果只有用户明确禁用的版本，不允许绕过禁用状态再装另一份。
    if let Some(name) = disabled {
        bail!("必需依赖 {name} 已禁用，请先在模组管理中启用。");
    }
    let row =
        chosen.with_context(|| format!("必需依赖 {id} 缺少适配当前游戏和加载器的客户端文件。"))?;
    Ok((row, None))
}

pub(super) fn single(
    game: &Path,
    profile: &Profile,
    kind: Kind,
    row: &Value,
    previous: &Value,
    dependencies: bool,
    job: &Job,
) -> Result<Selection> {
    let mut selection = Selection::default();
    let mut records = vec![row.clone()];
    let mut local = None;
    let mut reused = HashMap::new();
    if kind == Kind::Mod {
        let mut conflicts = HashSet::new();
        let mut seen = HashSet::from([numeric_id(&row["modId"])?]);
        let mut index = 0;
        while index < records.len() {
            job.check()?;
            // 广度优先解析必需依赖，按项目去重，避免循环引用或无界图。
            ensure!(
                records[index]
                    .get("dependencies")
                    .is_none_or(Value::is_array),
                "模组依赖列表格式无效。"
            );
            let mut next = Vec::new();
            for relation in rows(&records[index]["dependencies"]) {
                let id = numeric_id(&relation["modId"])?;
                match numeric_id(&relation["relationType"])? {
                    5 => {
                        conflicts.insert(id);
                    }
                    // 不自动下载前置时仍保留冲突判定和文件来源检查。
                    3 if dependencies && seen.insert(id) => {
                        ensure!(seen.len() <= 128, "模组必需依赖超过 128 个项目。");
                        // 在首次出现必需依赖时才扫描。普通主文件及更新仍走原有的目标和替换许可检查。
                        let mods = match local {
                            Some(ref mut mods) => mods,
                            None => local.insert(LocalMods::scan(game, job)?),
                        };
                        let (record, installed) = dependency(id, profile, mods, job, |params| {
                            list(params, Some(id), job)
                        })?;
                        if let Some(name) = installed {
                            let old = text(&previous[id.to_string()]["file"]);
                            if safe_name(old, Kind::Mod) && files::key(old) != files::key(&name) {
                                // 改名后原位置应为空。不能借复用之名忽略另一份仍在使用或禁用的旧文件。
                                selection.absent.push(format!("mods/{old}"));
                                selection.absent.push(format!("mods/{old}.disabled"));
                            }
                            reused.insert(id, name);
                        }
                        next.push(record);
                    }
                    _ => {}
                }
            }
            records.extend(next);
            index += 1;
        }
        for id in conflicts {
            job.check()?;
            ensure!(
                !seen.contains(&id),
                "该模组与项目 {id} 不兼容，已停止安装。"
            );
            let Some(old) = previous.get(id.to_string()) else {
                continue;
            };
            let name = text(&old["file"]);
            ensure!(safe_name(name, Kind::Mod), "冲突模组 {id} 的安装记录无效。");
            // 玩家按提示移出旧模组后，单独残留的项目记录已经不代表冲突。
            // 仍需阻止同名文件在下载或安装加载器期间重新进入 mods 目录。
            let folder = game.join("mods");
            ensure!(
                !files::exists(&folder, true)? || !files::exists(&folder.join(name), false)?,
                "该模组与项目 {id} 不兼容，请先移出 {name}。"
            );
            selection.absent.push(format!("mods/{name}"));
        }
    }
    // 重新查询作者分发状态，文件所属分类不能在预览与安装之间被替换。
    let mut files = records
        .iter()
        .map(File::parse)
        .collect::<Result<Vec<_>>>()?;
    let ids: Vec<_> = files.iter().map(|file| file.project).collect();
    let projects = project_batch(&ids, job)?;
    verify_projects(&mut files, &projects, Source::CurseForge, job)?;
    ensure!(
        files.iter().all(|file| file.kind == Some(kind)),
        "所选文件或必需依赖的项目分类已改变。"
    );
    for file in files {
        if let Some(name) = reused.remove(&file.project) {
            // 只锁定实际路径和官方摘要，提交前由安装器复查。手工或 Modrinth 安装的 JAR
            // 不追加另一份 CurseForge 来源记录，也不会进入下载或手动补齐队列。
            selection
                .reused
                .push((format!("mods/{name}"), file.size, file.sha1));
        } else {
            selection.files.push(file);
        }
    }
    Ok(selection)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只交付与当前项目对应的作者原文。响应中即使包含其他下载地址也不能成为正文或安装来源。
    #[test]
    fn cfwidget_checks_project_identity() -> Result<()> {
        let mut data = json!({
            "id": 17, "game": "minecraft", "type": "Modpacks",
            "description": "<p>整合包介绍</p>",
            "download": {"url": "https://example.invalid/file.zip"}
        });
        let bytes = serde_json::to_vec(&data)?;
        assert_eq!(widget_body(&bytes, 17, Kind::Pack)?, "<p>整合包介绍</p>");
        assert!(widget_body(&bytes, 18, Kind::Pack).is_err());
        assert!(widget_body(&bytes, 17, Kind::Mod).is_err());
        data["game"] = json!("other");
        assert!(widget_body(&serde_json::to_vec(&data)?, 17, Kind::Pack).is_err());
        Ok(())
    }

    /// 有可核验的元数据不等于允许自动下载。文件和项目任一层拒绝分发时仍要保留补齐信息。
    #[test]
    fn declared_download_only() -> Result<()> {
        let mut row = json!({
            "id": 1234005, "modId": 17, "fileName": "test + 1.jar", "fileLength": 3,
            "isAvailable": true, "isServerPack": null,
            "hashes": [{"algo": 1, "value": "a9993e364706816aba3e25717850c26c9cd0d89d"}],
            "downloadUrl": "https://edge.forgecdn.net/files/1234/5/test%20%2B%201.jar"
        });
        let mut file = File::parse(&row)?;
        assert!(file.download.is_some());
        file.bind_project(
            &json!({"id":17, "gameId":432, "classId":6, "allowModDistribution":false}),
        )?;
        assert!(file.download.is_none());
        assert_eq!(file.sha1, row["hashes"][0]["value"]);
        row["allowModDistribution"] = json!(false);
        assert!(File::parse(&row)?.download.is_none());

        // 即使项目允许分发，缺失地址、不同文件号、不同文件名与仿冒域名也不能参与下载。
        row["allowModDistribution"] = json!(true);
        for url in [
            "",
            "https://edge.forgecdn.net/files/1234/6/test%20%2B%201.jar",
            "https://edge.forgecdn.net/files/1234/5/other.jar",
            "https://edge.forgecdn.net.example.org/files/1234/5/test%20%2B%201.jar",
        ] {
            row["downloadUrl"] = json!(url);
            assert!(File::parse(&row)?.download.is_none());
        }
        Ok(())
    }

    /// 模拟两页官方目录。旧版被手工改名且无安装记录，也要保留它自己的下游依赖。
    #[test]
    fn reuse_renamed_dependency_from_later_page() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let game = sandbox.path().canonicalize()?;
        let mods = game.join("mods");
        std::fs::create_dir(&mods)?;
        let local = mods.join("已安装.jar");
        std::fs::write(&local, b"abc")?;
        let job = Job::new(&Default::default(), "检查依赖");
        let profile = Profile {
            mc: "1.21.1".into(),
            loader: "fabric".into(),
            ..Profile::default()
        };
        let old = json!({
            "id": 10, "modId": 1, "isAvailable": true, "releaseType": 1,
            "fileName": "old.jar", "fileLength": 3, "gameVersions": ["1.21.1", "Fabric"],
            "hashes": [{"algo": 1, "value": "a9993e364706816aba3e25717850c26c9cd0d89d"}],
            "dependencies": [{"modId": 2, "relationType": 3}]
        });
        // 第一页正式版长度相同、摘要不同，另一条摘要相同却不适用当前加载器。
        let mut new = old.clone();
        new["id"] = json!(12);
        new["fileName"] = json!("new.jar");
        new["hashes"][0]["value"] = json!("0".repeat(40));
        new["dependencies"] = json!([]);
        let mut forge = old.clone();
        forge["id"] = json!(11);
        forge["gameVersions"] = json!(["1.21.1", "Forge"]);
        let fetch = |params: &Query| {
            Ok(Page {
                items: if params.offset == 0 {
                    vec![new.clone(), forge.clone()]
                } else {
                    vec![old.clone()]
                },
                total: 3,
            })
        };
        let resolve = || dependency(1, &profile, &mut LocalMods::scan(&game, &job)?, &job, fetch);
        let (row, name) = resolve()?;
        assert_eq!(name.as_deref(), Some("已安装.jar"));
        assert_eq!(row, old);
        // 仅改变启用状态时不能自动补装新版。等长的其他文件也不能冒充已经安装的版本。
        std::fs::rename(&local, mods.join("已安装.jar.disabled"))?;
        assert!(resolve().is_err());
        std::fs::write(mods.join("已安装.jar.disabled"), b"xyz")?;
        assert_eq!(resolve()?, (new, None));
        Ok(())
    }
}
