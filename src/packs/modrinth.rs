//! Modrinth v2 项目、版本与客户端整合包清单。

use super::{
    Artifact, Content, Kind, Origin, Overlay, Page, Profile, Project, Query, Release, Source,
    archive::Archive, files, fixed_version, modern, network, rows, supported_loader, text,
    valid_text,
};
use crate::job::Job;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path, sync::Arc};
use url::Url;

pub(super) fn id(value: &str) -> bool {
    value.len() == 8 && value.bytes().all(|c| c.is_ascii_alphanumeric())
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

pub(super) fn search(query: &Query, job: &Job) -> Result<Page<Project>> {
    let mut url = Url::parse("https://api.modrinth.com/v2/search")?;
    let term = query.term.trim();
    let category = if query.kind == Kind::Mod {
        "mod"
    } else {
        "modpack"
    };
    {
        // 模组与整合包共用官方搜索，版本和加载器分别放入独立条件组，要求同时满足。
        // 专用服务端版本不可装入客户端，支持单人模式的服务端逻辑模组仍然保留。
        let mut facets = vec![
            vec![format!("project_type:{category}")],
            vec!["environment!=dedicated_server_only".to_owned()],
        ];
        if query.kind == Kind::Mod {
            facets.push(vec![format!("versions:{}", query.mc)]);
            facets.push(vec![format!("categories:{}", query.loader)]);
        }
        let mut params = url.query_pairs_mut();
        params.append_pair("facets", &serde_json::to_string(&facets)?);
        if !term.is_empty() {
            params.append_pair("query", term);
        }
        params
            .append_pair(
                "index",
                if query.kind == Kind::Mod && query.sort == 3 {
                    "updated"
                } else if term.is_empty() || query.kind == Kind::Mod && query.sort == 6 {
                    "downloads"
                } else {
                    "relevance"
                },
            )
            .append_pair("offset", &query.offset.to_string())
            .append_pair("limit", &query.limit.to_string());
    }
    let value = network::catalog(Source::Modrinth, url, job)?;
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
            // 只保留本页需要的统计，正文和画廊在打开项目时单独读取。
            data: Arc::new(json!({"downloadCount":item["downloads"],"slug":slug})),
        });
    }
    Ok(Page { items, total })
}

/// 优先按项目编号查询。遇到节点暂时无响应时，复用同一次重试机会按官方短名称查询。
pub(super) fn project_data(project: &Project, versions: bool, job: &Job) -> Result<Value> {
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
    let category = if project.kind == Kind::Mod {
        "mod"
    } else {
        "modpack"
    };
    ensure!(
        data["id"] == project.id && data["project_type"] == category,
        "Modrinth 介绍与当前项目不符。"
    );
    Ok(data)
}

pub(super) fn versions(project: &Project, job: &Job) -> Result<Vec<Release>> {
    // 后续逐条比对 project_id，任何一个版本归属不同都不能进入安装页。
    let value = project_data(project, true, job)?;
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
            || package(rows(&entry["files"])).is_none()
        {
            continue;
        }
        let games: Vec<_> = rows(&entry["game_versions"])
            .iter()
            .map(text)
            .filter(|id| modern(id))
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
                "project_id":project.id, "id":version, "fileDate":entry["date_published"] }),
            ),
        });
    }
    ensure!(
        !releases.is_empty(),
        "此项目没有适用于 Minecraft 1.19 起的客户端整合包。"
    );
    Ok(releases)
}

fn dependencies(index: &Value, release: &Release) -> Result<Profile> {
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
    // 以包内唯一组合分别匹配发布页标记，不把未识别的加载器解释为原版。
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
    profile.validate(false)?;
    Ok(profile)
}

fn required(item: &Value) -> Result<Artifact> {
    let path = text(&item["path"]);
    let hash = checksum(&item["hashes"], true)?;
    let size = item["fileSize"]
        .as_u64()
        .filter(|size| *size <= files::MAX_FILE)
        .context("整合包必需文件没有合法的文件大小。")?;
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

pub(super) fn resolve(
    root: &Path,
    project: &Project,
    release: &Release,
    job: &Job,
) -> Result<(Profile, Content)> {
    ensure!(
        release.data["project_id"] == project.id && release.data["id"] == release.id,
        "Modrinth 项目和所选版本不匹配。"
    );
    let attachments = rows(&release.data["files"]);
    let package = attachment(package(attachments).context("所选版本没有唯一的 .mrpack 主文件。")?)?;
    job.progress("核验 Modrinth 整合包", 0, 0);
    let path = network::download(root, Source::Modrinth, &package, job)?;
    let mut zip = Archive::open(&path, Some((&package.hash, package.size)), job)?;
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
    let profile = dependencies(&index, release)?;
    let mut content = Content::default();
    for (i, item) in entries.iter().enumerate() {
        job.check()?;
        // 没有 env 时两端均需安装。不能根据 server 字段反推客户端状态。
        if !item["env"].is_null() {
            match text(&item["env"]["client"]) {
                "unsupported" => continue,
                "optional" => {
                    content.optional += 1;
                    continue;
                }
                "required" => {}
                _ => bail!("清单第 {} 项的客户端要求无效。", i + 1),
            }
        }
        content
            .files
            .push(required(item).with_context(|| format!("Modrinth 清单第 {} 项无效。", i + 1))?);
    }
    for item in attachments {
        // 附加资源包只在发布者明确声明它是必需项时安装，资源包类型单独检查。
        match text(&item["file_type"]) {
            "optional-resource-pack" => content.optional += 1,
            "required-resource-pack" => {
                let mut file = attachment(item)?;
                ensure!(
                    file.path.to_ascii_lowercase().ends_with(".zip"),
                    "Modrinth 资源包不是 ZIP。"
                );
                file.path.insert_str(0, "resourcepacks/");
                content.files.push(file);
            }
            _ => {}
        }
    }
    ensure!(
        content.files.len() <= 10_000,
        "Modrinth 必需文件超过 10000 项。"
    );
    content.overlays.push(Overlay {
        archive: package,
        prefixes,
    });
    Ok((profile, content))
}
