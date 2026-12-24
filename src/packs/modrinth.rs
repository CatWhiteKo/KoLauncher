//! Modrinth v2 项目、版本与客户端整合包清单。

use super::{
    Artifact, Content, Kind, Origin, Overlay, Page, Payload, Plan, Preview, Profile, Project,
    Query, Release, Source, archive::Archive, files, fixed_version, minecraft_version, network,
    rows, supported_loader, text, valid_text,
};
use crate::job::Job;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path, sync::Arc};
use url::Url;

pub(super) fn id(value: &str) -> bool {
    value.len() == 8 && value.bytes().all(|c| c.is_ascii_alphanumeric())
}

/// 搜索、项目正文和版本链接必须对应同一类别，资源包或光影包不能被当作整合包。
pub(super) fn category(kind: Kind) -> &'static str {
    match kind {
        Kind::Pack => "modpack",
        Kind::Mod => "mod",
        Kind::Resource => "resourcepack",
        Kind::Shader => "shader",
    }
}

fn file_url(raw: &str, manifest: bool) -> Option<Url> {
    // 主包、图标仅允许官方 CDN。清单条目可以明确声明 GitHub 或 GitLab 上的附件。
    let url = network::address(raw)?;
    let host = url.host_str()?;
    (raw.len() <= 4096
        && url.path().len() > 1
        && (host == "cdn.modrinth.com"
            || (manifest
                && matches!(
                    host,
                    "github.com" | "raw.githubusercontent.com" | "gitlab.com"
                ))))
    .then_some(url)
}

fn checksum(hashes: &Value, manifest: bool) -> Result<String> {
    // v1 清单两个摘要都必须合法。项目附件优先 SHA-512，损坏的强摘要不能退回弱摘要。
    let strong = (manifest || hashes.get("sha512").is_some())
        .then(|| files::hash(text(&hashes["sha512"]), 128))
        .transpose()?;
    let sha1 = (manifest || hashes.get("sha1").is_some())
        .then(|| files::hash(text(&hashes["sha1"]), 40))
        .transpose()?;
    strong.or(sha1).context("Modrinth 附件缺少可用摘要。")
}

pub(super) fn attachment(item: &Value) -> Result<Artifact> {
    let path = text(&item["filename"]);
    let size = item["size"]
        .as_u64()
        .context("Modrinth 附件没有提供大小。")?;
    let url =
        file_url(text(&item["url"]), false).context("Modrinth 附件没有有效的官方下载地址。")?;
    ensure!(
        !path.contains('/') && files::game_path(path) && (1..=files::MAX_FILE).contains(&size),
        "Modrinth 附件名称或大小无效。"
    );
    Ok(Artifact {
        path: path.to_owned(),
        hash: checksum(&item["hashes"], false)?,
        size,
        origin: Origin::Remote(vec![url]),
    })
}

fn package(items: &[Value]) -> Option<&Value> {
    // 无主标记时保留 API 原始顺序；多个主包不能自动决定应装哪一个。
    let mut chosen = None;
    let mut primary = false;
    for item in items {
        if !text(&item["filename"])
            .to_ascii_lowercase()
            .ends_with(".mrpack")
        {
            continue;
        }
        let selected = match item.get("primary") {
            Some(value) => value.as_bool()?,
            None => false,
        };
        if primary && selected {
            return None;
        }
        if chosen.is_none() || selected {
            chosen = Some(item);
        }
        primary |= selected;
    }
    chosen
}

/// 所有条件在远端分页前生效。组间取交集，同组的多个运行环境取并集。
fn search_url(query: &Query, category: &str) -> Result<Url> {
    let mut url = Url::parse("https://api.modrinth.com/v2/search")?;
    let term = query.term.trim();
    {
        // 模组与整合包共用官方搜索，版本和加载器分别放入独立条件组，要求同时满足。
        // 专用服务端版本不可装入客户端，支持单人模式的服务端逻辑模组仍然保留。
        let mut facets = vec![
            vec![format!("project_type:{category}")],
            vec!["environment!=dedicated_server_only".to_owned()],
        ];
        if !query.mc.is_empty() {
            facets.push(vec![format!("versions:{}", query.mc)]);
        }
        if !query.loader.is_empty() {
            facets.push(vec![format!("categories:{}", query.loader)]);
        }
        let filters = &query.filters;
        for key in &filters.categories {
            facets.push(vec![format!("categories:{key}")]);
        }
        // 只查询所选项目被打包的整合包，忽略仅标记为冲突的依赖关系。
        for (id, _) in &filters.included {
            facets.push(vec![format!("embedded_dependency_project_ids:{id}")]);
        }
        if filters.open_source {
            facets.push(vec!["open_source:true".into()]);
        }
        for key in &filters.exclude {
            facets.push(vec![format!("disclosure_types!={key}")]);
        }
        // 同时勾选两端时要求两者均可使用。安装器仍只处理可供客户端安装的文件。
        for (enabled, extra) in [
            (
                filters.client,
                [
                    "client_only",
                    "client_only_server_optional",
                    "singleplayer_only",
                ],
            ),
            (
                filters.server,
                [
                    "server_only",
                    "server_only_client_optional",
                    "client_only_server_optional",
                ],
            ),
        ] {
            if enabled {
                facets.push(
                    [
                        "client_and_server",
                        "client_or_server",
                        "client_or_server_prefers_both",
                    ]
                    .into_iter()
                    .chain(extra)
                    .map(|value| format!("environment:{value}"))
                    .collect(),
                );
            }
        }
        let mut params = url.query_pairs_mut();
        params.append_pair("facets", &serde_json::to_string(&facets)?);
        if !term.is_empty() {
            params.append_pair("query", term);
        }
        params
            .append_pair(
                "index",
                match query.sort {
                    0 => "relevance",
                    2 if term.is_empty() => "downloads",
                    2 => "relevance",
                    3 => "updated",
                    6 => "downloads",
                    7 => "follows",
                    11 => "newest",
                    _ => bail!("Modrinth 排序方式无效。"),
                },
            )
            .append_pair("offset", &query.offset.to_string())
            .append_pair("limit", &query.limit.to_string());
    }
    Ok(url)
}

#[test]
fn pack_filters_keep_search_and_pagination() -> Result<()> {
    // 两个平台共用搜索条件，但分类、排序和包含项目的参数按各自协议编码。
    let mut query = Query {
        source: Source::Modrinth,
        term: "A & B".into(),
        offset: 20,
        mc: "1.21.1".into(),
        loader: "fabric".into(),
        sort: 7,
        ..Default::default()
    };
    query.filters.categories.push("optimization");
    query
        .filters
        .included
        .push(("AANobbMI".into(), "Sodium".into()));
    query.filters.open_source = true;
    query.filters.exclude.push("advertisements");
    query.validate()?;
    let url = search_url(&query, "modpack")?;
    let args: std::collections::HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(args["index"], "follows");
    assert_eq!(args["offset"], "20");
    assert_eq!(args["query"], "A & B");
    let values: Vec<Vec<String>> = serde_json::from_str(&args["facets"])?;
    for facet in [
        "versions:1.21.1",
        "categories:fabric",
        "categories:optimization",
        "embedded_dependency_project_ids:AANobbMI",
        "open_source:true",
        "disclosure_types!=advertisements",
    ] {
        assert!(values.contains(&vec![facet.to_owned()]));
    }
    query.source = Source::CurseForge;
    assert!(query.validate().is_err());
    query.filters = Default::default();
    query.filters.categories = vec!["magic", "tech"];
    query.sort = 3;
    let url = super::search_website(&query)?;
    let args: std::collections::HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(args["gameVersionTypeId"], "4");
    assert_eq!(args["categories"], "magic,tech");
    assert_eq!(args["sortBy"], "latest update");
    assert_eq!(args["search"], "A & B");
    Ok(())
}

/// 在“包含内容”选择器里查找官方项目。与整合包主列表分开请求，不影响主列表页码。
pub fn content(term: &str, job: &Job) -> Result<Vec<(String, String)>> {
    let mut url = Url::parse("https://api.modrinth.com/v2/search")?;
    url.query_pairs_mut()
        .append_pair("query", term.trim())
        .append_pair("facets", r#"[["project_type:mod","project_type:resourcepack","project_type:shader","project_type:datapack"]]"#)
        .append_pair("limit","10");
    let data = network::catalog(Source::Modrinth, url, job)?;
    let hits = data["hits"]
        .as_array()
        .filter(|v| v.len() <= 10)
        .context("Modrinth 内容列表无效。")?;
    Ok(hits
        .iter()
        .filter_map(|hit| {
            let key = text(&hit["project_id"]);
            let title = text(&hit["title"]).trim();
            let author = text(&hit["author"]).trim();
            (id(key) && valid_text(title, 256) && valid_text(author, 128))
                .then(|| (key.to_owned(), format!("{title} · {author}")))
        })
        .collect())
}

pub(super) fn search(query: &Query, job: &Job) -> Result<Page<Project>> {
    let category = category(query.kind);
    let value = network::listing(query, search_url(query, category)?, job)?;
    parse_page(query, &value, job)
}

/// 本地目录也必须通过项目编号、客户端类别、短名称及静态图源检查。
pub(super) fn parse_page(query: &Query, value: &Value, job: &Job) -> Result<Page<Project>> {
    let category = category(query.kind);
    let hits = value["hits"]
        .as_array()
        .context("Modrinth 项目列表无效。")?;
    let total = value["total_hits"]
        .as_u64()
        .filter(|n| *n <= i32::MAX as u64)
        .context("Modrinth 分页总数无效。")? as usize;
    ensure!(
        hits.len() <= query.limit && (hits.is_empty() || total >= query.offset + hits.len()),
        "Modrinth 分页结果与当前条件不符。"
    );
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for item in hits {
        job.check()?;
        // 个别跨分类项目同时出现在光影与资源包结果里。跳过不属于目标分类的行，保留平台分页位置。
        if query.kind != Kind::Pack && item["project_type"] != category {
            continue;
        }
        let project = text(&item["project_id"]);
        let name = text(&item["title"]).trim();
        let author = text(&item["author"]).trim();
        let description = text(&item["description"]);
        ensure!(
            item["project_type"] == category
                && id(project)
                && seen.insert(project)
                && valid_text(name, 256)
                && valid_text(author, 128)
                && description.encode_utf16().count() <= 2048,
            "Modrinth 返回无效、重复或类别不符的项目。"
        );
        // 先确认短名称只能占据一个路径段。所有安装操作始终绑定不可变项目编号。
        let slug = text(&item["slug"]);
        let slug = if !slug.is_empty()
            && slug.len() <= 64
            && !slug.starts_with(['.', '+'])
            && slug
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-.+".contains(&c))
        {
            slug
        } else {
            project
        };
        items.push(Project {
            source: Source::Modrinth,
            kind: query.kind,
            id: project.to_owned(),
            name: name.to_owned(),
            author: author.to_owned(),
            description: description.to_owned(),
            website: format!("https://modrinth.com/{category}/{slug}"),
            icon: file_url(text(&item["icon_url"]), false)
                .map(String::from)
                .unwrap_or_default(),
            // 保留项目声明的运行侧作为版本缺省信息，正文和画廊在打开项目时单独读取。
            data: Arc::new(json!({"downloadCount":item["downloads"],"slug":slug,
                "environment":super::jarinfo::Environment::modrinth(item).record()})),
        });
    }
    Ok(Page { items, total })
}

/// 优先按项目编号查询。遇到节点暂时无响应时，复用同一次重试机会按官方短名称查询。
pub(super) fn project_data(project: &Project, versions: bool, job: &Job) -> Result<Value> {
    fetch_project(project, versions, None, job)
}

/// 安装到指定实例时由服务端先筛选适用版本，避免把项目所有历史附件拉入内存。
/// 两种寻址方式都携带相同的筛选参数，客户端仍须逐个核对版本和项目身份。
pub(super) fn fetch_project(
    project: &Project,
    versions: bool,
    mc: Option<&str>,
    job: &Job,
) -> Result<Value> {
    ensure!(id(&project.id), "Modrinth 项目编号无效。");
    let endpoint = |key: &str| -> Result<Url> {
        let mut url = Url::parse("https://api.modrinth.com/v2/project")?;
        url.path_segments_mut().expect("固定 HTTPS 端点").push(key);
        if versions {
            url.path_segments_mut()
                .expect("固定 HTTPS 端点")
                .push("version");
            url.query_pairs_mut()
                .append_pair("include_changelog", "false");
            if let Some(mc) = mc {
                url.query_pairs_mut()
                    .append_pair("game_versions", &serde_json::to_string(&[mc])?);
            }
        }
        Ok(url)
    };
    let slug = text(&project.data["slug"]);
    let fallback = (!slug.is_empty() && slug != project.id)
        .then(|| endpoint(slug))
        .transpose()?;
    network::catalog_with_alternate(Source::Modrinth, endpoint(&project.id)?, fallback, job)
}

/// 读取作者维护的完整 Markdown 和图库。项目改名、短名称被重新占用时拒绝展示别人的正文。
pub(super) fn details(project: &Project, job: &Job) -> Result<Value> {
    let data = project_data(project, false, job)?;
    let category = category(project.kind);
    ensure!(
        data["id"] == project.id && data["project_type"] == category,
        "Modrinth 介绍与当前项目不符。"
    );
    Ok(data)
}

pub(super) fn versions(query: &Query, project: &Project, job: &Job) -> Result<Vec<Release>> {
    // 后续逐条比对 project_id，任何一个版本归属不同都不能进入安装页。
    let media = matches!(project.kind, Kind::Resource | Kind::Shader);
    let value = fetch_project(project, true, media.then_some(query.mc.as_str()), job)?;
    releases(query, project, &value, job)
}

/// 首次加载与本地校验共用同一份解析规则。整合包读取 mrpack，资源类只接受 ZIP。
fn releases(query: &Query, project: &Project, value: &Value, job: &Job) -> Result<Vec<Release>> {
    let entries = value
        .as_array()
        .filter(|rows| rows.len() <= 4096)
        .context("Modrinth 版本列表无效或超过 4096 项。")?;
    let mut seen = HashSet::new();
    let mut releases = Vec::new();
    for entry in entries {
        job.check()?;
        let version = text(&entry["id"]);
        let mut name = text(&entry["name"]).trim().to_owned();
        let number = text(&entry["version_number"]).trim();
        if name.is_empty() {
            name = number.to_owned();
        } else if valid_text(number, 128) && !name.to_lowercase().contains(&number.to_lowercase()) {
            name.push_str(&format!(" ({number})"));
        }
        ensure!(
            entry["project_id"] == project.id
                && id(version)
                && seen.insert(version)
                && valid_text(&name, 400)
                && entry["game_versions"]
                    .as_array()
                    .is_some_and(|v| v.len() <= 1024)
                && entry["loaders"].as_array().is_some_and(|v| v.len() <= 32)
                && entry["files"].as_array().is_some_and(|v| v.len() <= 64),
            "Modrinth 版本归属、附件或发布信息无效。"
        );
        // 排除专用服务端发行物。相同发布可能标有多个游戏版本，预览时再以包内配置锁定。
        if !matches!(text(&entry["status"]), "" | "listed" | "archived")
            || entry["environment"] == "dedicated_server_only"
        {
            continue;
        }
        // 资源版本绑定目标游戏版本，不能套用模组加载器或 mrpack 的选择规则。
        if matches!(project.kind, Kind::Resource | Kind::Shader) {
            if let Some(row) = super::modrinth_media::release(query, project, entry, name) {
                releases.push(row);
            }
            continue;
        }
        if package(rows(&entry["files"])).is_none() {
            continue;
        }
        let games: Vec<_> = rows(&entry["game_versions"])
            .iter()
            .map(text)
            .filter(|id| minecraft_version(id))
            .collect();
        let loaders: Vec<_> = rows(&entry["loaders"])
            .iter()
            .map(|v| text(v).to_ascii_lowercase())
            .filter(|name| name == "vanilla" || supported_loader(name))
            .collect();
        if games.is_empty() || (loaders.is_empty() && !rows(&entry["loaders"]).is_empty()) {
            continue;
        }
        releases.push(Release {
            id: version.to_owned(),
            name,
            mc: if games.len() == 1 {
                games[0].to_owned()
            } else {
                String::new()
            },
            loader: if loaders.len() == 1 && loaders[0] != "vanilla" {
                loaders[0].clone()
            } else {
                String::new()
            },
            website: format!(
                "https://modrinth.com/modpack/{}/version/{version}",
                project.id
            ),
            source: Source::Modrinth,
            project: project.id.clone(),
            data: Arc::new(
                json!({ "files":entry["files"], "game_versions":games, "loaders":loaders,
                "project_id":project.id, "id":version, "fileDate":entry["date_published"],
                "releaseType":match text(&entry["version_type"]) { "release"=>1,"beta"=>2,"alpha"=>3,_=>0 } }),
            ),
        });
    }
    ensure!(
        project.kind != Kind::Pack || !releases.is_empty(),
        "此项目没有可安装的 Minecraft 客户端整合包。"
    );
    Ok(releases)
}

fn dependencies(index: &Value, release: Option<&Release>) -> Result<Profile> {
    let dependencies = index["dependencies"]
        .as_object()
        .context("整合包缺少依赖配置。")?;
    let mut profile = Profile {
        mc: text(&index["dependencies"]["minecraft"]).to_owned(),
        ..Profile::default()
    };
    for (name, value) in dependencies {
        let loader = match name.as_str() {
            "minecraft" => continue,
            "quilt-loader" => "quilt",
            "fabric-loader" => "fabric",
            "forge" | "neoforge" => name,
            _ => bail!("Modrinth 整合包需要不受支持的游戏依赖。"),
        };
        ensure!(
            profile.loader.is_empty() && fixed_version(text(value)),
            "Modrinth 包声明了多个加载器或没有提供固定构建。"
        );
        profile.loader = loader.to_owned();
        profile.loader_version = text(value).to_owned();
    }
    // 本地清单也必须通过精确游戏和加载器版本校验。仅在线来源额外核对所选发布页的标签。
    profile.validate(false)?;
    let Some(release) = release else {
        return Ok(profile);
    };
    let loader = if profile.loader.is_empty() {
        "vanilla"
    } else {
        &profile.loader
    };
    let loaders = rows(&release.data["loaders"]);
    ensure!(
        rows(&release.data["game_versions"])
            .iter()
            .any(|game| *game == profile.mc)
            && (loaders.is_empty() || loaders.iter().any(|entry| entry == loader)),
        "整合包清单和所选发行版标注的游戏或加载器不一致。"
    );
    Ok(profile)
}

fn manifest_file(item: &Value) -> Result<Artifact> {
    let path = text(&item["path"]);
    let hash = checksum(&item["hashes"], true)?;
    let size = item["fileSize"]
        .as_u64()
        .filter(|size| *size <= files::MAX_FILE)
        .context("整合包文件没有合法的文件大小。")?;
    let downloads = rows(&item["downloads"]);
    ensure!(
        files::game_path(path) && (1..=16).contains(&downloads.len()),
        "整合包文件路径或下载列表无效。"
    );
    // 只保留发布者提供且通过受信任主机检查的镜像，不能自行从文件名构造 URL。
    let mut urls = Vec::new();
    for value in downloads {
        if let Some(url) = file_url(text(value), true)
            && !urls.contains(&url)
        {
            urls.push(url);
        }
    }
    ensure!(!urls.is_empty(), "没有允许的 HTTPS 下载地址。");
    Ok(Artifact {
        path: path.to_owned(),
        hash,
        size,
        origin: Origin::Remote(urls),
    })
}

/// 在线发布附带的必需和可选资源包共用官方 CDN、文件名、大小和摘要校验。
fn resource_pack(item: &Value) -> Result<Artifact> {
    let mut file = attachment(item)?;
    ensure!(
        file.path.to_ascii_lowercase().ends_with(".zip"),
        "Modrinth 资源包不是 ZIP。"
    );
    // 只允许单个附件名，目标目录由启动器指定。
    file.path.insert_str(0, "resourcepacks/");
    Ok(file)
}

pub(super) fn resolve(
    root: &Path,
    project: &Project,
    release: &Release,
    job: &Job,
) -> Result<Preview> {
    ensure!(
        release.data["project_id"] == project.id && release.data["id"] == release.id,
        "Modrinth 项目和所选版本不匹配。"
    );
    let attachments = rows(&release.data["files"]);
    let package = attachment(package(attachments).context("所选版本没有唯一的 .mrpack 主文件。")?)?;
    job.progress("核验 Modrinth 整合包", 0, 0);
    // ZIP 打开时核对发布者声明的完整大小和摘要。已缓存的大包直接在这一步复核，
    // 下载器无需先做一遍相同的全量读取，损坏时仍从原来的受信任地址重新下载。
    let zip = network::download_verified(root, Source::Modrinth, &package, job, |path| {
        Archive::open(path, Some((&package.hash, package.size)), job)
    })?;
    read_pack(zip, package, Some((project, release)), job)
}

/// 本地包只认用户选中的原文件。把预览时计算的 SHA-256 和长度交给覆盖层，安装时重新核验。
pub(super) fn local(path: &Path, zip: Archive, job: &Job) -> Result<Preview> {
    let parent = path.parent().context("无法定位本地整合包目录。")?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("本地整合包文件名无效。")?;
    let package = Artifact {
        path: name.to_owned(),
        hash: zip.hash.clone(),
        size: zip.size,
        origin: Origin::Local(parent.to_owned()),
    };
    read_pack(zip, package, None, job)
}

/// 在线与本地入口共用清单、客户端依赖、下载地址和覆盖目录检查。清单不能声明本机附件路径。
fn read_pack(
    mut zip: Archive,
    package: Artifact,
    origin: Option<(&Project, &Release)>,
    job: &Job,
) -> Result<Preview> {
    let prefixes = vec!["overrides".to_owned(), "client-overrides".to_owned()];
    zip.audit(&prefixes, job)?;
    let data = zip.member("modrinth.index.json", 8 * files::MIB, job)?;
    let index: Value = serde_json::from_slice(&data).context("Modrinth 清单不是有效 JSON。")?;
    let entries = index["files"]
        .as_array()
        .filter(|v| v.len() <= 10_000)
        .context("Modrinth 文件列表无效或超过 10000 项。")?;
    ensure!(
        index["formatVersion"] == 1
            && index["game"] == "minecraft"
            && valid_text(text(&index["name"]), 256)
            && valid_text(text(&index["versionId"]), 256),
        "需要有效的 Minecraft .mrpack v1 清单。"
    );
    let profile = dependencies(&index, origin.map(|(_, release)| release))?;
    let mut content = Content::default();
    for (i, item) in entries.iter().enumerate() {
        job.check()?;
        // 没有 env 时两端均需安装。不能根据 server 字段反推客户端状态。
        if !item["env"].is_null() {
            match text(&item["env"]["client"]) {
                "unsupported" => continue,
                "optional" => {
                    // 未勾选项也先检查路径和下载来源，单项无效只禁用本行。
                    content.optional.push(
                        text(&item["path"]),
                        manifest_file(item),
                    );
                    continue;
                }
                "required" => {}
                _ => bail!("清单第 {} 项的客户端要求无效。", i + 1),
            }
        }
        content
            .files
            .push(manifest_file(item).with_context(|| format!("Modrinth 清单第 {} 项无效。", i + 1))?);
    }
    // 本地清单没有对应的在线发布页，不能根据包名或版本号查找额外附件。
    let attachments = origin
        .map(|(_, release)| rows(&release.data["files"]))
        .unwrap_or_default();
    for item in attachments {
        job.check()?;
        // 发布页附件与清单条目独立，只有明确标记的客户端资源包才参与选择。
        match text(&item["file_type"]) {
            "optional-resource-pack" => content.optional.push(
                text(&item["filename"]),
                resource_pack(item),
            ),
            "required-resource-pack" => content.files.push(resource_pack(item)?),
            _ => {}
        }
    }
    // 必需文件在预览时先检查一次，勾选后的实际数量由安装和更新共用的入口复查。
    ensure!(
        content.files.len() <= 10_000,
        "Modrinth 必需文件超过 10000 项。"
    );
    content.overlays.push(Overlay {
        archive: package,
        prefixes,
    });
    job.check()?;
    // 本地的 versionId 仅用作展示，只有已核对的在线发布才能写入实例的平台项目记录。
    let (name, version, project, release) = match origin {
        Some((project, release)) => (
            project.name.as_str(),
            release.name.as_str(),
            project.id.as_str(),
            release.id.as_str(),
        ),
        None => (
            text(&index["name"]).trim(),
            text(&index["versionId"]).trim(),
            "",
            "",
        ),
    };
    Plan {
        source: Some(Source::Modrinth),
        profile,
        kind: Kind::Pack,
        project: project.to_owned(),
        release: release.to_owned(),
        version: version.to_owned(),
        payload: Payload::Bundle(content),
    }
    .preview(name.to_owned())
}

/// 在独立实例中验证从版本筛选到 ZIP 提交的完整流程。缓存预置本地生成的内容，绝不联网或操作真实存档。
#[cfg(test)]
#[test]
fn modrinth_media_installs_verified_zips() -> Result<()> {
    use crate::{
        io, library,
        mmc::Digest,
        packs::{self, Options, Target},
    };
    use std::{
        fs,
        io::{Cursor, Write},
    };
    use zip::{ZipWriter, write::SimpleFileOptions};

    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let job = || Job::new(&egui::Context::default(), "测试资源安装");
    for (kind, mc, folder, entry, contents) in [
        (
            Kind::Resource,
            "1.21.1",
            "resourcepacks",
            "pack.mcmeta",
            r#"{"pack":{"pack_format":34}}"#,
        ),
        (
            Kind::Shader,
            "1.21.1",
            "shaderpacks",
            "shaders/basic.fsh",
            "void main() {}",
        ),
        (
            Kind::Resource,
            "1.5.2",
            "texturepacks",
            "terrain.png",
            "texture",
        ),
    ] {
        // 三种目标分别使用独立的原版实例，确保光影安装也不会要求安装模组加载器。
        let dir = root.join("instances").join(folder);
        let game = dir.join(".minecraft");
        fs::create_dir_all(&game)?;
        let vanilla = json!({"id":mc});
        io::write_json(&dir.join("version.json"), &vanilla)?;
        library::stage_instance(&dir, folder, mc)?;
        let target = Target {
            game_folder: ".minecraft",
            path: dir.clone(),
            mc: mc.to_owned(),
            loader: String::new(),
            loader_version: String::new(),
        };
        let query = Query {
            source: Source::Modrinth,
            kind,
            mc: mc.to_owned(),
            ..Default::default()
        };
        query.validate()?;
        let project = Project {
            source: query.source,
            kind,
            id: "Project1".into(),
            name: folder.into(),
            author: String::new(),
            description: String::new(),
            website: String::new(),
            icon: String::new(),
            data: Arc::new(Value::Null),
        };
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file(entry, SimpleFileOptions::default())?;
        zip.write_all(contents.as_bytes())?;
        let bytes = zip.finish()?.into_inner();
        let mut digest = Digest::new(512)?;
        digest.update(&bytes);
        let hash = digest.finish();
        fs::write(files::cached(&root, &hash)?, &bytes)?;

        // 伪造一个不兼容的发布和一个非 ZIP 主附件，只允许选择匹配实例的那一个。
        let row = json!({
            "project_id":"Project1","id":"Release1","game_versions":[mc],"name":"Edition","status":"listed",
            "version_type":"release","loaders":["minecraft"],"files":[{"filename":"local.zip","size":bytes.len(),
            "primary":true,"hashes":{"sha512":hash},"url":"https://cdn.modrinth.com/data/Project1/versions/Release1/local.zip"}]
        });
        let mut other = row.clone();
        other["id"] = json!("Release2");
        other["game_versions"] = json!(["1.18"]);
        let mut jar = row.clone();
        jar["id"] = json!("Release3");
        jar["files"][0]["filename"] = json!("wrong.jar");
        let available = releases(&query, &project, &json!([other, jar, row]), &job())?;
        assert_eq!(available.len(), 1);
        assert_eq!(available[0].file_name(), "local.zip");
        let options = Options::default();
        let prompt = |_| panic!("Modrinth 不应请求手动补齐");
        // 添加实例没有目标目录，必须在访问平台之前拒绝单个资源。绑定实例后同一附件可正常安装。
        assert!(
            packs::preview(
                &root,
                &project,
                &available[0],
                None,
                "",
                &options,
                &prompt,
                &job()
            )
            .is_err()
        );
        let plan = packs::preview(
            &root,
            &project,
            &available[0],
            Some(&target),
            "",
            &options,
            &prompt,
            &job(),
        )?;
        assert!(!plan.needs_java());
        let install = || {
            packs::install(
                &root,
                &plan,
                &[],
                Some(&vanilla),
                None,
                &options,
                &prompt,
                &job(),
            )
        };
        assert_eq!(install()?, dir);
        let path = game.join(folder).join("local.zip");
        assert_eq!(fs::read(&path)?, bytes);
        assert!(!game.join("options.txt").exists() && !dir.join("loader.json").exists());
        // 同内容再次安装应复用原文件。玩家改写同名文件后不再接管。
        let identity = files::identity(&path)?;
        install()?;
        assert!(identity == files::identity(&path)?);
        fs::write(&path, b"local changes")?;
        assert!(install().is_err());
        assert_eq!(fs::read(&path)?, b"local changes");
    }
    Ok(())
}
