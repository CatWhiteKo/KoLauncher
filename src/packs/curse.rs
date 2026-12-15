//! CurseForge 公开目录、文件身份和本地 v1 整合包清单。
//! 客户端只认识项目的 Worker 契约，不需要项目密钥，也不会推导 ForgeCDN 下载地址。

use super::{
    Choice, Kind, Manual, Options, Page, Payload, Plan, Preview, Profile, Project, Query, Release,
    Source, Target, archive::Archive, files, modern, network, numeric_id, rows, supported_loader,
    text, transfer, valid_text, valid_version,
};
use crate::job::Job;
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
};
use url::Url;

fn read_endpoint() -> Result<Url> {
    let fixed = option_env!("KO_CURSEFORGE_PROXY_URL").unwrap_or_default();
    let development = fixed.is_empty();
    let address = if development {
        std::env::var("KO_CURSEFORGE_PROXY_URL")
            .unwrap_or_default()
            .trim()
            .to_owned()
    } else {
        fixed.to_owned()
    };
    ensure!(!address.is_empty(), "此版本尚未接入 CurseForge 在线服务。");
    // 开发环境的原始回环地址可使用明文，其余地址必须是纯 HTTPS 根路径。
    let invalid = "CurseForge 服务地址无效，请检查维护者配置。";
    let (scheme, host) = address.split_once("://").context(invalid)?;
    let authority = host.strip_suffix('/').unwrap_or(host);
    ensure!(
        !authority.is_empty()
            && authority
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b)),
        "{invalid}"
    );
    let mut url = Url::parse(&address).context(invalid)?;
    let local = development
        && scheme == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
        && (authority == "127.0.0.1"
            || authority.starts_with("127.0.0.1:")
            || authority == "[::1]"
            || authority.starts_with("[::1]:"));
    ensure!(
        (scheme == "https" || local)
            && url.host_str().is_some()
            && url.port() != Some(0)
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path() == "/",
        "{invalid}"
    );
    url.set_path("/v1/curseforge/");
    Ok(url)
}

pub(super) fn endpoint() -> Result<Url> {
    // 整个进程固定一次，搜索、获取票据和实际传输不能在不同服务间切换。
    static ENDPOINT: LazyLock<Result<Url, String>> =
        LazyLock::new(|| read_endpoint().map_err(|e| e.to_string()));
    ENDPOINT.clone().map_err(anyhow::Error::msg)
}

fn class(kind: Kind) -> u64 {
    match kind {
        Kind::Pack => 4471,
        Kind::Mod => 6,
        Kind::Resource => 12,
        Kind::Shader => 6552,
    }
}

fn loader_id(name: &str) -> Result<u64> {
    match name {
        "forge" => Ok(1),
        "fabric" => Ok(4),
        "quilt" => Ok(5),
        "neoforge" => Ok(6),
        _ => bail!("不支持所选模组加载器。"),
    }
}

fn query(operation: &str, payload: Value, job: &Job) -> Result<Value> {
    ensure!(
        matches!(operation, "search" | "versions" | "projects" | "files"),
        "不支持该目录操作。"
    );
    let url = endpoint()?.join(operation)?;
    ensure!(
        serde_json::to_vec(&payload)?.len() <= 4096,
        "CurseForge 请求过大。"
    );
    let reply = network::post(url, &payload, 20, job)?;
    let limit = payload["pageSize"].as_u64().unwrap_or(50) as usize;
    let entries = reply["data"]
        .as_array()
        .filter(|list| list.len() <= limit)
        .context("CurseForge 在线服务响应格式无效。")?;
    let mut seen = HashSet::new();
    for row in entries {
        ensure!(
            seen.insert(numeric_id(&row["id"])?),
            "CurseForge 返回了重复记录。"
        );
    }
    Ok(reply)
}

/// 正文不经过分页接口。必须同时匹配项目、Minecraft 和当前分类，失败时版本列表仍可用。
pub(super) fn details(project: &Project, job: &Job) -> Result<Value> {
    let id = numeric_id(&project.data["id"])?;
    ensure!(project.id == id.to_string(), "CurseForge 项目编号不符。");
    let mut response = network::post(
        endpoint()?.join("description")?,
        &json!({"projectId":id}),
        20,
        job,
    )?;
    let data = response["data"].take();
    ensure!(
        data["projectId"] == id
            && data["gameId"] == 432
            && data["classId"] == class(project.kind)
            && data["body"].is_string(),
        "CurseForge 项目介绍与当前条目不符。"
    );
    Ok(data)
}

fn list(params: &Query, project: Option<u64>, job: &Job) -> Result<Page<Value>> {
    ensure!(
        params.offset < 10_000 && (1..=30).contains(&params.limit),
        "超出 CurseForge 分页范围。"
    );
    let mut payload = json!({
        "index":params.offset,
        "pageSize":params.limit.min(10_000 - params.offset),
    });
    let operation = if let Some(id) = project {
        payload["projectId"] = json!(id);
        "versions"
    } else {
        ensure!(
            matches!(params.sort, 2 | 3 | 6),
            "CurseForge 排序方式无效。"
        );
        payload["classId"] = json!(class(params.kind));
        payload["sortField"] = json!(params.sort);
        if !params.term.trim().is_empty() {
            payload["searchFilter"] = json!(params.term.trim());
        }
        "search"
    };
    if !params.mc.trim().is_empty() {
        payload["gameVersion"] = json!(params.mc.trim());
    }
    if !params.loader.is_empty() {
        ensure!(
            !params.mc.trim().is_empty(),
            "按加载器筛选时还需选择游戏版本。"
        );
        payload["modLoaderType"] = json!(loader_id(&params.loader)?);
    }
    let mut response = query(operation, payload, job)?;
    let items = response["data"]
        .as_array_mut()
        .map(std::mem::take)
        .context("目录结果不是数组。")?;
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

pub(super) fn search(params: &Query, job: &Job) -> Result<Page<Project>> {
    let result = list(params, None, job)?;
    let mut items = Vec::new();
    for row in result.items {
        job.check()?;
        let project = numeric_id(&row["id"])?;
        let name = text(&row["name"]).trim();
        ensure!(
            row["gameId"] == 432 && row["classId"] == class(params.kind) && valid_text(name, 256),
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
        items.push(Project {
            source: Source::CurseForge,
            kind: params.kind,
            id: project.to_string(),
            name: name.to_owned(),
            author: text(&row["authors"][0]["name"]).chars().take(128).collect(),
            description,
            icon,
            website: website(&row, project, Link::Project),
            data: Arc::new(row),
        });
    }
    Ok(Page {
        items,
        total: result.total,
    })
}

pub(super) fn versions(params: &Query, project: &Project, job: &Job) -> Result<Page<Release>> {
    let project_id = numeric_id(&project.data["id"])?;
    ensure!(
        project.id == project_id.to_string(),
        "CurseForge 项目编号无效。"
    );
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
        let games: Vec<_> = tags.iter().map(text).filter(|name| modern(name)).collect();
        let loaders: Vec<_> = tags
            .iter()
            .map(|value| text(value).to_ascii_lowercase())
            .filter(|name| supported_loader(name))
            .collect();
        items.push(Release {
            id: id.to_string(),
            name,
            mc: if games.len() == 1 {
                games[0].to_owned()
            } else {
                params.mc.clone()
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

/// 单次批量查询最多 50 项。返回顺序无关紧要，但绝不接收调用者未要求的项目或文件。
pub(super) fn batch(ids: &[u64], projects: bool, job: &Job) -> Result<HashMap<u64, Value>> {
    let unique: HashSet<_> = ids.iter().copied().collect();
    let mut found = HashMap::new();
    for group in unique.into_iter().collect::<Vec<_>>().chunks(50) {
        job.check()?;
        let response = if projects {
            query("projects", json!({"modIds":group}), job)?
        } else {
            query("files", json!({"fileIds":group}), job)?
        };
        for row in rows(&response["data"]) {
            let id = numeric_id(&row["id"])?;
            ensure!(
                group.contains(&id) && found.insert(id, row.clone()).is_none(),
                "CurseForge 返回了未请求或重复的编号。"
            );
        }
    }
    Ok(found)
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

/// 仅在安装线程内保存票据。避免派生 Debug 或序列化，补齐窗口也只拿到公开元数据。
#[derive(Clone)]
pub(super) struct File {
    pub(super) id: u64,
    pub(super) project: u64,
    pub(super) size: u64,
    pub(super) name: String,
    pub(super) sha1: String,
    pub(super) ticket: String,
    pub(super) website: String,
    pub(super) kind: Option<Kind>,
}

impl File {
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
                && value.get("isServerPack").is_none_or(|flag| flag == false),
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
        let ticket = text(&value["downloadTicket"]);
        ensure!(
            ticket.is_empty()
                || ((64..=3600).contains(&ticket.len())
                    && ticket
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))),
            "CurseForge 下载票据格式无效。"
        );
        Ok(Self {
            id,
            project,
            name: name.to_owned(),
            size,
            ticket: ticket.to_owned(),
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
            self.ticket.clear();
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

    fn same(&self, other: &Self) -> bool {
        self.id == other.id
            && self.project == other.project
            && self.size == other.size
            && self.name == other.name
            && self.sha1 == other.sha1
    }

    pub(super) fn renew_batch(files: &[&Self], job: &Job) -> Result<Vec<Self>> {
        // 同时过期的票据共用一次目录查询，按请求中的文件号而非上游返回顺序配对。
        let ids = files.iter().map(|file| file.id).collect::<Vec<_>>();
        let data = batch(&ids, false, job)?;
        let mut renewed = Vec::with_capacity(files.len());
        for &file in files {
            job.check()?;
            let fresh = Self::parse(data.get(&file.id).context("CurseForge 文件已下架。")?)?;
            // 续签不能改变文件名、归属、长度或摘要。若作者收回授权，必须丢弃旧票据。
            ensure!(file.same(&fresh), "CurseForge 版本信息已改变，请重新选择。");
            renewed.push(Self {
                ticket: fresh.ticket,
                ..file.clone()
            });
        }
        Ok(renewed)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Reference {
    pub(super) project: u64,
    pub(super) id: u64,
    pub(super) required: bool,
}

fn verify_projects(files: &mut [File], source: Source, job: &Job) -> Result<()> {
    let projects = batch(
        &files.iter().map(|file| file.project).collect::<Vec<_>>(),
        true,
        job,
    )?;
    for file in files {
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

pub(super) fn bind(
    references: &[Reference],
    source: Source,
    job: &Job,
) -> Result<HashMap<u64, File>> {
    let mut result = HashMap::new();
    for (i, group) in references.chunks(50).enumerate() {
        job.progress("核对整合包文件", i * 50, references.len());
        let records = batch(
            &group.iter().map(|item| item.id).collect::<Vec<_>>(),
            false,
            job,
        )?;
        let mut items = Vec::new();
        for reference in group {
            let item =
                File::parse(records.get(&reference.id).with_context(|| {
                    format!("缺少可核验的 CurseForge 文件 {}。", reference.id)
                })?)?;
            ensure!(
                item.project == reference.project && item.id == reference.id,
                "CurseForge 项目编号与整合包指定文件不符。"
            );
            items.push(item);
        }
        verify_projects(&mut items, source, job)?;
        for item in items {
            result.insert(item.id, item);
        }
    }
    Ok(result)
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

    pub(super) fn requires_proxy(&self, selected: &[u64]) -> bool {
        !selected.is_empty() || self.references.iter().any(|reference| reference.required)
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
        verify_projects(&mut items, Source::CurseForge, job)?;
        let mut exact = bind(&required, Source::CurseForge, job)?;
        for reference in required {
            items.push(
                exact
                    .remove(&reference.id)
                    .context("缺少整合包所需文件。")?,
            );
        }
        Ok(items)
    }
}

pub(super) fn choices(manifest: &Manifest, job: &Job) -> Result<Vec<Choice>> {
    let selected: Vec<_> = manifest
        .references
        .iter()
        .filter(|item| !item.required)
        .collect();
    let mut available = HashMap::new();
    let mut choices = Vec::new();
    for group in selected.chunks(50) {
        let data = batch(
            &group.iter().map(|item| item.id).collect::<Vec<_>>(),
            false,
            job,
        )?;
        for item in group {
            job.check()?;
            // 不可用文件保持禁用；单个下架的可选项目不阻止必需文件安装。
            let file = data
                .get(&item.id)
                .and_then(|row| File::parse(row).ok())
                .filter(|file| file.project == item.project);
            let name = file
                .as_ref()
                .map(|file| file.name.clone())
                .unwrap_or_else(|| format!("项目 {} · 文件 {}", item.project, item.id));
            choices.push(Choice {
                id: item.id,
                name,
                available: file.is_some(),
            });
            if let Some(file) = file {
                available.insert(item.id, file);
            }
        }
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

pub(super) fn read_pack(path: &Path, expected: Option<(&str, u64)>, job: &Job) -> Result<Preview> {
    let mut archive = Archive::open(path, expected, job)?;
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
        source: Source::CurseForge,
        kind: Kind::Pack,
        profile,
        version: version.to_owned(),
        project: String::new(),
        release: String::new(),
        payload: Payload::Curse(manifest),
    }
    .preview(name.to_owned())
}

pub(super) fn compatible(data: &Value, mc: &str, loader: &str) -> bool {
    let tags = rows(&data["gameVersions"]);
    if !tags.iter().any(|tag| text(tag) == mc) {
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
    let file = File::from_release(project, release)?;
    if project.kind == Kind::Pack {
        // 在线 ZIP 也可能受分发限制。只有核验过的同一文件才能进入本地清单解析流程。
        transfer::obtain(root, std::slice::from_ref(&file), options, prompt, job)?;
        let path = files::cached(root, &file.sha1)?;
        return read_pack(&path, Some((&file.sha1, file.size)), job);
    }
    let target = target.context("请先选择接收文件的实例。")?;
    ensure!(
        target
            .path
            .parent()
            .is_some_and(|parent| parent == root.join("instances")),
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
        source: Source::CurseForge,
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
                    3 if seen.insert(id) => {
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
    verify_projects(&mut files, Source::CurseForge, job)?;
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
