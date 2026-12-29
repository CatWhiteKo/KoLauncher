//! Modrinth 独立模组。目录、主文件、必需依赖、冲突都以不可变的项目和发布编号为准。
//! 安装记录只保存复用、版本比对和冲突检查要用的数据，不保存网络地址和作者正文。

use super::{
    Artifact, Kind, Origin, Payload, Plan, Preview, Profile, Project, Query, Release, Source,
    Target, curse, files, modrinth, network, rows, supported_loader, text, valid_text,
};
use crate::job::Job;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};
use url::Url;

/// 模组只接收明确的主 JAR。没有主标记且仅有一个 JAR 时也可无歧义地确定目标。
fn jar(row: &Value) -> Result<&Value> {
    let entries = row["files"]
        .as_array()
        .filter(|files| (1..=64).contains(&files.len()))
        .context("Modrinth 模组没有有效的附件清单。")?;
    let mut primary = None;
    let mut jars = Vec::new();
    for entry in entries {
        ensure!(
            entry.get("primary").is_none_or(Value::is_boolean),
            "模组主文件标记无效。"
        );
        let name = text(&entry["filename"]);
        if !name.to_ascii_lowercase().ends_with(".jar") || name.starts_with('.') {
            ensure!(entry["primary"] != true, "模组主附件不是客户端 JAR。");
            continue;
        }
        if entry["primary"] == true {
            ensure!(
                primary.replace(entry).is_none(),
                "此版本存在多个主模组文件。"
            );
        }
        jars.push(entry);
    }
    if let Some(file) = primary {
        return Ok(file);
    }
    ensure!(jars.len() == 1, "无法确定此版本唯一的主模组文件。");
    Ok(jars[0])
}

fn compatible(row: &Value, mc: &str, loader: &str) -> bool {
    // server_only 仍可运行在单人游戏，只有 dedicated_server_only 被明确排除。
    matches!(text(&row["status"]), "listed" | "archived" | "unlisted")
        && row["environment"] != "dedicated_server_only"
        && rows(&row["game_versions"]).iter().any(|v| v == mc)
        && rows(&row["loaders"]).iter().any(|v| v == loader)
}

/// 单个模组的项目、版本和主文件一并验证，依赖不会继承主模组的附件和哈希。
pub(super) struct Mod {
    pub(super) project: String,
    pub(super) version: String,
    pub(super) file: Artifact,
    pub(super) sha1: Option<String>,
    // 只保存平台可核对的运行侧。后续扫描还会用摘要绑定本次安装的确切文件。
    pub(super) environment: Option<&'static str>,
    pub(super) incompatible: Vec<Value>,
    pub(super) required: Vec<Value>,
}

#[derive(Default)]
pub(super) struct Selection {
    pub(super) items: Vec<Arc<Mod>>,
    pub(super) absent: Vec<String>,
}

impl Mod {
    pub(super) fn parse(row: &Value, mc: &str, loader: &str) -> Result<Self> {
        let project = text(&row["project_id"]);
        let version = text(&row["id"]);
        ensure!(
            modrinth::id(project) && modrinth::id(version) && compatible(row, mc, loader),
            "Modrinth 发布不符合所选游戏版本或加载器。"
        );
        let primary = jar(row)?;
        let mut file = modrinth::attachment(primary)?;
        ensure!(
            curse::safe_name(&file.path, Kind::Mod),
            "Modrinth 模组文件名无效。"
        );
        // 只使用平台为此项目提供的官方 CDN 直链，旧发布的 URL 路径可带原始版本名。
        ensure!(
            matches!(&file.origin, Origin::Remote(urls)
                if urls.len() == 1 && urls[0].path().starts_with(&format!("/data/{project}/"))),
            "模组附件的下载地址不属于当前项目。"
        );
        let sha1 = primary["hashes"]
            .get("sha1")
            .map(|value| files::hash(text(value), 40))
            .transpose()?;
        file.path.insert_str(0, "mods/");
        let mut item = Self {
            project: project.to_owned(),
            version: version.to_owned(),
            file,
            sha1,
            environment: super::jarinfo::Environment::modrinth(row).record(),
            incompatible: Vec::new(),
            required: Vec::new(),
        };
        // 先按统一规则核实声明，再把安装所需的两类关系分开保存；不额外下载可选项和内嵌库。
        for dependency in Self::checked_dependencies(row)? {
            let output = match text(&dependency["dependency_type"]) {
                "required" => &mut item.required,
                "incompatible" => &mut item.incompatible,
                _ => continue,
            };
            let project = &dependency["project_id"];
            let version = &dependency["version_id"];
            output.push(json!({"project_id":project, "version_id":version}));
        }
        // 同一清单里先处理明确版本的约束，防止先查询通用版本时错过只能按编号读取的发布。
        item.required
            .sort_by_key(|relation| relation["version_id"].is_null());
        Ok(item)
    }

    /// 锁定的已装版本只需核实依赖，不应因旧附件不再适合新安装而丢失约束。
    pub(super) fn checked_dependencies(row: &Value) -> Result<&[Value]> {
        // 缺失、损坏或超限的清单不能视为空清单，否则会误放行被精确指定的前置。
        let relations = row["dependencies"]
            .as_array()
            .filter(|items| items.len() <= 2048)
            .context("Modrinth 模组依赖清单无效。")?;
        for dependency in relations {
            match text(&dependency["dependency_type"]) {
                "optional" | "embedded" => continue,
                "required" | "incompatible" => {}
                _ => bail!("Modrinth 模组包含未知的依赖类型。"),
            }
            // 项目和版本可以只声明一个；只要提供了编号就必须合法，不能降格为宽松依赖。
            let project = &dependency["project_id"];
            let version = &dependency["version_id"];
            ensure!(
                (project.is_null() || modrinth::id(text(project)))
                    && (version.is_null() || modrinth::id(text(version)))
                    && !(project.is_null() && version.is_null()),
                "模组依赖缺少可核验的项目或版本编号，请在作者介绍中核对。"
            );
        }
        Ok(relations)
    }
}

fn entries<'a>(data: &'a Value, project: &str) -> Result<&'a [Value]> {
    // 大项目可含数千个旧版本。只核对全部记录的项目归属和标识，附件在筛选后再解析。
    let values = data
        .as_array()
        .filter(|rows| rows.len() <= 4096)
        .context("Modrinth 模组版本列表无效或过长。")?;
    let mut seen = HashSet::new();
    for row in values {
        let id = text(&row["id"]);
        ensure!(
            row["project_id"] == project && modrinth::id(id) && seen.insert(id),
            "Modrinth 发布归属错误或版本编号重复。"
        );
    }
    Ok(values)
}

pub(super) fn versions(query: &Query, project: &Project, job: &Job) -> Result<Vec<Release>> {
    // 让平台先筛选目标游戏版本，减小大型模组的返回体。本地仍逐个核对加载器和文件。
    let mc = (!query.mc.is_empty()).then_some(query.mc.as_str());
    let data = modrinth::fetch_project(project, true, mc, job)?;
    releases(query, project, &data, job)
}

/// 目录返回的版本必须同时满足所选实例和加载器；项目级搜索条件不能代替逐个文件筛选。
pub(super) fn releases(
    query: &Query,
    project: &Project,
    data: &Value,
    job: &Job,
) -> Result<Vec<Release>> {
    let mut releases = Vec::new();
    for entry in entries(data, &project.id)? {
        job.check()?;
        if !compatible(entry, &query.mc, &query.loader) || entry["status"] == "unlisted" {
            continue;
        }
        let Ok(primary) = jar(entry) else { continue };
        let mut name = text(&entry["name"]).trim().to_owned();
        let number = text(&entry["version_number"]).trim();
        if name.is_empty() {
            name = number.to_owned();
        } else if valid_text(number, 128) && !name.to_lowercase().contains(&number.to_lowercase()) {
            name.push_str(&format!(" ({number})"));
        }
        if !valid_text(&name, 400) {
            continue;
        }
        let id = text(&entry["id"]);
        let channel = match text(&entry["version_type"]) {
            "release" => 1,
            "beta" => 2,
            "alpha" => 3,
            _ => 0,
        };
        // 展示与安装共用所选发布的快照，确认后不再重新选取“最新”主文件。
        let mut data = entry.clone();
        // 某些发布没有单独标注运行环境，沿用平台项目的两侧声明，不根据模组名称或作者推断。
        if data.get("environment").is_none_or(Value::is_null)
            && let Some(side) = super::jarinfo::Environment::modrinth(&project.data).record()
        {
            data["environment"] = json!(side);
        }
        data["fileName"] = primary["filename"].clone();
        data["fileLength"] = primary["size"].clone();
        data["fileDate"] = entry["date_published"].clone();
        data["releaseType"] = json!(channel);
        releases.push(Release {
            id: id.to_owned(),
            name,
            mc: query.mc.clone(),
            loader: query.loader.clone(),
            website: format!("https://modrinth.com/mod/{}/version/{id}", project.id),
            source: Source::Modrinth,
            project: project.id.clone(),
            data: Arc::new(data),
        });
    }
    Ok(releases)
}

pub(super) fn validate(project: &Project, release: &Release) -> Result<()> {
    ensure!(
        project.source == Source::Modrinth
            && project.kind == Kind::Mod
            && release.source == project.source
            && release.project == project.id
            && release.data["project_id"] == project.id
            && release.data["id"] == release.id,
        "所选模组版本与项目不符。"
    );
    Mod::parse(&release.data, &release.mc, &release.loader)?;
    Ok(())
}

pub(super) fn preview(
    root: &Path,
    project: &Project,
    release: &Release,
    target: Option<&Target>,
    loader: &str,
) -> Result<Preview> {
    validate(project, release)?;
    let target = target.context("请选择要安装模组的实例。")?;
    ensure!(
        crate::library::folders::parent(root, &target.path).is_ok()
            && target.mc == release.mc
            && supported_loader(loader)
            && loader == release.loader
            && (target.loader.is_empty() || target.loader == loader),
        "所选实例的游戏版本或加载器已改变，请重新选择模组。"
    );
    Plan {
        source: Some(Source::Modrinth),
        kind: Kind::Mod,
        project: project.id.clone(),
        release: release.id.clone(),
        version: release.name.clone(),
        profile: Profile {
            mc: target.mc.clone(),
            loader: loader.to_owned(),
            loader_version: target.loader_version.clone(),
        },
        payload: Payload::Single {
            target: target.clone(),
            file: release.data.clone(),
        },
    }
    .preview(project.name.clone())
}

/// 只枚举活动实例的一级目录一次。长度只用于缩小范围，实际认领还要校验平台发布的摘要。
struct Local {
    paths: HashMap<u64, Vec<std::path::PathBuf>>,
    choices: HashMap<String, Arc<Mod>>,
}

impl Local {
    fn scan(game: &Path, retiring: &HashSet<&str>, job: &Job) -> Result<Self> {
        let folder = game.join("mods");
        let mut paths = HashMap::<u64, Vec<std::path::PathBuf>>::new();
        if files::exists(&folder, true)? {
            for entry in std::fs::read_dir(folder)? {
                job.check()?;
                let entry = entry?;
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let lower = name.to_ascii_lowercase();
                // 整组原件都将被替换，不能让候选解析器继续复用其中任意一份。
                if retiring.contains(name.as_str())
                    || !entry.file_type()?.is_file()
                    || !files::relative(&name)
                    || !(lower.ends_with(".jar") || lower.ends_with(".jar.disabled"))
                {
                    continue;
                }
                paths
                    .entry(entry.metadata()?.len())
                    .or_default()
                    .push(entry.path());
            }
        }
        Ok(Self {
            paths,
            choices: HashMap::new(),
        })
    }

    fn path(&self, candidate: &Mod, job: &Job) -> Result<Option<&Path>> {
        let Some(paths) = self.paths.get(&candidate.file.size) else {
            return Ok(None);
        };
        for path in paths {
            job.check()?;
            if files::matches(path, candidate.file.size, &candidate.file.hash, job)? {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }

    // 尽可能复用已安装发布，连同该发布自己的依赖一起解析。没有相同项目时使用平台推荐版本。
    fn candidate(
        &mut self,
        project: &str,
        profile: &Profile,
        fallback: Option<&Arc<Mod>>,
        job: &Job,
    ) -> Result<Arc<Mod>> {
        if let Some(value) = self.choices.get(project) {
            return Ok(value.clone());
        }
        ensure!(self.choices.len() < 128, "模组必需依赖超过 128 个项目。");
        job.progress(&format!("解析模组依赖 · {project}"), 0, 0);
        let url = Url::parse(&format!(
            "https://api.modrinth.com/v2/project/{project}/version?include_changelog=false"
        ))?;
        let data = network::catalog(Source::Modrinth, url, job)?;
        let mut best = None;
        let mut rank = 0;
        let mut disabled = None;
        for row in entries(&data, project)? {
            job.check()?;
            if !compatible(row, &profile.mc, &profile.loader) {
                continue;
            }
            let Ok(candidate) = Mod::parse(row, &profile.mc, &profile.loader) else {
                continue;
            };
            if let Some(path) = self.path(&candidate, job)? {
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .context("依赖文件名无效。")?;
                // 用户可能保留多个停用版本，优先找已经启用的版本，不能由目录顺序决定。
                if !curse::safe_name(name, Kind::Mod) {
                    disabled.get_or_insert_with(|| name.to_owned());
                    continue;
                }
                best = Some(candidate);
                disabled = None;
                break;
            }
            let priority = match (text(&row["status"]), text(&row["version_type"])) {
                ("unlisted", _) => 0,
                ("listed", "release") => 4,
                ("listed", "beta") => 3,
                ("listed", _) => 2,
                _ => 1,
            };
            if priority > rank {
                rank = priority;
                best = Some(candidate);
                if rank == 4 && self.paths.is_empty() {
                    break;
                }
            }
        }
        if let Some(name) = disabled {
            bail!("必需依赖 {name} 已禁用或文件名无效，请先在模组管理中检查。");
        }
        // 未公开列出的精确发布可能只能凭版本号获取，不允许其它无关的本地文件阻止安装。
        if best.is_none()
            && let Some(pin) = fallback
        {
            return Ok(pin.clone());
        }
        let chosen = Arc::new(best.with_context(|| {
            format!("必需依赖 {project} 没有适用于当前游戏和加载器的客户端版本。")
        })?);
        self.choices.insert(project.to_owned(), chosen.clone());
        Ok(chosen)
    }

    // 平台的指定文件和模组加载器声明的实际范围可能不同。只有同一项目、同一加载器且双向兼容时
    // 才允许保留其它已安装构建；没有本地文件时仍然使用指定文件，绝不自动替换依赖。
    fn reconcile(
        &mut self,
        root: &Path,
        parent: &Mod,
        pin: Arc<Mod>,
        profile: &Profile,
        job: &Job,
    ) -> Result<Arc<Mod>> {
        if self.paths.is_empty() || parent.project == pin.project {
            return Ok(pin);
        }
        // 已有精确发布时无需访问完整目录。仅禁用的原件由提交前的冲突检查保护。
        if self.path(&pin, job)?.is_some_and(|p| {
            p.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
        }) {
            return Ok(pin);
        }
        let local = self.candidate(&pin.project, profile, Some(&pin), job)?;
        if local.version == pin.version {
            return Ok(pin);
        }
        let Some(path) = self.path(&local, job)? else {
            return Ok(pin);
        };
        let verified = profile.loader == "fabric"
            && self
                .fabric_pair(root, parent, path, job)?
                .is_some_and(|(a, b)| super::fabric_range::compatible(&a, &b, true));
        ensure!(
            verified,
            "{} 指定了依赖 {}，无法确认与本地 {} 兼容。请在模组管理中检查版本。",
            parent.file.path,
            pin.file.path,
            path.file_name().unwrap_or_default().to_string_lossy()
        );
        Ok(local)
    }

    // 父模组原件只下载到已校验的内容缓存，实际提交复用同一份文件，不执行 JAR 内的代码。
    fn fabric_pair(
        &self,
        root: &Path,
        parent: &Mod,
        path: &Path,
        job: &Job,
    ) -> Result<Option<(Value, Value)>> {
        let Some(child) = super::jarinfo::fabric(path) else {
            return Ok(None);
        };
        let parent_path = match self.path(parent, job)? {
            Some(p) => p.to_owned(),
            None => network::download(root, Source::Modrinth, &parent.file, job)?,
        };
        Ok(super::jarinfo::fabric(&parent_path).map(|value| (value, child)))
    }

    // 未锁定具体版本时，平台允许复用同项目的客户端发布，但仍应尊重 JAR 中更严格的要求。
    // 在依赖图稳定后核对所有父项，两个模组共用同一个依赖时，不能只检查最先命中的一条边。
    fn check_ranges(&self, root: &Path, items: &[Arc<Mod>], job: &Job) -> Result<()> {
        let selected: HashMap<_, _> = items
            .iter()
            .skip(1)
            .map(|item| (item.project.as_str(), item))
            .collect();
        for parent in items {
            for relation in &parent.required {
                job.check()?;
                if relation["version_id"].is_null()
                    && let Some(item) = selected.get(text(&relation["project_id"]))
                    && let Some(path) = self.path(item, job)?
                    && let Some((a, b)) = self.fabric_pair(root, parent, path, job)?
                {
                    ensure!(
                        super::fabric_range::compatible(&a, &b, false),
                        "{} 与已安装的依赖 {} 版本要求不符，请先在模组管理中检查更新。",
                        parent.file.path,
                        path.file_name().unwrap_or_default().to_string_lossy()
                    );
                }
            }
        }
        Ok(())
    }
}

pub(super) fn pinned(version: &str, profile: &Profile, job: &Job) -> Result<Mod> {
    ensure!(modrinth::id(version), "指定的依赖版本编号无效。");
    job.progress(&format!("核对指定依赖版本 · {version}"), 0, 0);
    let url = Url::parse(&format!("https://api.modrinth.com/v2/version/{version}"))?;
    let data = network::catalog(Source::Modrinth, url, job)?;
    ensure!(
        data["id"] == version,
        "依赖版本与 Modrinth 返回的文件不符。"
    );
    Mod::parse(&data, &profile.mc, &profile.loader)
        .with_context(|| format!("指定的模组依赖版本 {version} 不可用。"))
}

/// 必需和互斥关系共用同一套发布匹配规则。只给出版本号时，也能从最终清单反查所属项目。
fn matching_project<'a>(
    relation: &Value,
    projects: &HashMap<&'a str, &'a str>,
    versions: &HashMap<&'a str, &'a str>,
) -> Option<&'a str> {
    let project = text(&relation["project_id"]);
    let version = text(&relation["version_id"]);
    if project.is_empty() {
        return versions.get(version).copied();
    }
    let (key, found) = projects.get_key_value(project)?;
    (version.is_empty() || *found == version).then_some(*key)
}

fn check_conflicts(
    selection: &mut Selection,
    disabled: &HashSet<String>,
    previous: &Value,
    game: &Path,
    job: &Job,
) -> Result<()> {
    let selected: HashMap<_, _> = selection
        .items
        .iter()
        .map(|item| (item.project.as_str(), item.version.as_str()))
        .collect();
    let versions: HashMap<_, _> = selected.iter().map(|(&k, &v)| (v, k)).collect();
    ensure!(
        versions.len() == selected.len(),
        "多个项目声明了同一 Modrinth 发布编号。"
    );
    let records = previous.as_object().context("Modrinth 安装记录无效。")?;
    let mut installed = HashMap::new();
    let mut by_version = HashMap::new();
    let mut blocked = HashSet::new();
    for (project, old) in records {
        job.check()?;
        let version = text(&old["versionId"]);
        ensure!(
            modrinth::id(project)
                && modrinth::id(version)
                && by_version.insert(version, project.as_str()).is_none(),
            "实例中的 Modrinth 项目或版本记录无效。"
        );
        installed.insert(project.as_str(), version);
        // 反向检查已有模组声明的冲突，防止调换安装顺序绕过不兼容限制。
        if rows(&old["incompatible"])
            .iter()
            .any(|relation| matching_project(relation, &selected, &versions).is_some())
        {
            blocked.insert(project.as_str());
        }
    }
    for item in &selection.items {
        job.check()?;
        // 固定发布会跳过本地前置查找，入选并不等于启用。等依赖图稳定后再检查，避免误判已被换掉的支路。
        // 新增或复用的前置也会被加载；只有本身保持停用的主项不要求其前置立即可用。
        if !disabled.is_empty() && !disabled.contains(&item.project) {
            for relation in &item.required {
                if let Some(project) = matching_project(relation, &selected, &versions) {
                    ensure!(
                        !disabled.contains(project),
                        "模组 {} 的必需前置 {project} 已停用，请先启用该前置。", item.project
                    );
                }
            }
        }
        for relation in &item.incompatible {
            if let Some(project) = matching_project(relation, &selected, &versions) {
                bail!("模组 {} 与本次所需的项目 {project} 不兼容。", item.project);
            }
            if let Some(project) = matching_project(relation, &installed, &by_version) {
                blocked.insert(project);
            }
        }
    }
    let folder = game.join("mods");
    let present = files::exists(&folder, true)?;
    for project in blocked {
        let name = text(&previous[project]["file"]);
        ensure!(
            curse::safe_name(name, Kind::Mod),
            "冲突模组 {project} 的安装记录无效。"
        );
        ensure!(
            !present || !files::exists(&folder.join(name), false)?,
            "模组 {project} 与本次选择不兼容，请先移出 {name}。"
        );
        // 玩家已经移出的旧版本不再阻挡安装，但提交前还要确认它没有重新出现。
        selection.absent.push(format!("mods/{name}"));
    }
    Ok(())
}

/// 按项目去重并沿必需依赖广度优先遍历。后发现的精确版本优先于未指定版本的依赖，
/// 此时重新构建可达集合，避免把被替换版本独有的依赖一并装入实例。
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve(
    root_dir: &Path,
    roots: &[(&Value, bool)],
    retiring: &HashSet<&str>,
    profile: &Profile,
    game: &Path,
    previous: &Value,
    dependencies: bool,
    job: &Job,
) -> Result<Selection> {
    // 所有已确认的主项在解析第一条边之前就固定。环、共享前置和只写版本号的关系都用同一批快照。
    let mut selected = Vec::with_capacity(roots.len());
    let mut fixed = HashMap::new();
    let mut exact = HashMap::new();
    let mut disabled = HashSet::new();
    for &(row, enabled) in roots {
        job.check()?;
        let item = Arc::new(Mod::parse(row, &profile.mc, &profile.loader)?);
        // 启停状态来自已核验的原件，不从远端文件名推断，也不能为满足依赖自动启用原件。
        if !enabled {
            disabled.insert(item.project.clone());
        }
        ensure!(
            fixed.insert(item.project.clone(), item.clone()).is_none()
                && exact.insert(item.version.clone(), item.clone()).is_none(),
            "本次模组选择包含重复的项目或发布。"
        );
        selected.push(item);
    }
    ensure!(!selected.is_empty(), "缺少选定的 Modrinth 发布。");
    let mut local = Local::scan(game, retiring, job)?;
    let mut pins: HashMap<String, Arc<Mod>> = HashMap::new();
    'resolve: for _ in 0..=128 {
        let mut selection = Selection {
            items: selected.clone(),
            ..Selection::default()
        };
        let mut chosen: HashMap<_, _> = fixed.iter()
            .map(|(project, item)| (project.clone(), item.version.clone()))
            .collect();
        let mut required = fixed.clone();
        let mut index = 0;
        let mut count = 0;
        // 关闭自动前置后只处理明确选择的主项目，仍检查主文件与已安装模组的冲突。
        while dependencies && index < selection.items.len() {
            let current = selection.items[index].clone();
            index += 1;
            count += current.required.len() + current.incompatible.len();
            ensure!(count <= 8192, "模组依赖关系数量过多。");
            for relation in &current.required {
                job.check()?;
                let project = text(&relation["project_id"]);
                let version = text(&relation["version_id"]);
                let item = if !version.is_empty() {
                    // 只缓存本次解析用到的发布，反复约束或循环引用都不会重复发送请求。
                    if let Some(planned) = fixed.get(project) {
                        ensure!(planned.version == version, "项目 {project} 的预览目标不满足精确依赖 {version}。");
                    }
                    if !exact.contains_key(version) {
                        ensure!(exact.len() - fixed.len() < 128, "模组必需依赖超过 128 个版本。");
                        exact.insert(version.to_owned(), Arc::new(pinned(version, profile, job)?));
                    }
                    let item = exact[version].clone();
                    ensure!(
                        project.is_empty() || item.project == project,
                        "指定的依赖版本 {version} 不属于项目 {project}。"
                    );
                    if let Some(planned) = fixed.get(&item.project) {
                        // 连带更新的精确要求优先于旧目录里的文件，不能再走本地宽松兼容替换。
                        ensure!(planned.version == version, "精确前置 {version} 与预览不符。");
                        continue;
                    }
                    let item = local.reconcile(root_dir, &current, item, profile, job)?;
                    ensure!(
                        required
                            .insert(item.project.clone(), item.clone())
                            .is_none_or(|old| old.version == item.version),
                        "项目 {} 被要求安装两个不同的精确版本。",
                        item.project
                    );
                    // 一旦已选的默认版本被精确要求取代，就停止展开旧版本的依赖。
                    // 否则旧依赖的缺失、下架或冲突可能错误地阻挡本来兼容的组合。
                    if chosen
                        .get(&item.project)
                        .is_some_and(|id| *id != item.version)
                    {
                        pins.extend(required);
                        continue 'resolve;
                    }
                    item
                } else if chosen.contains_key(project) {
                    continue;
                } else if let Some(item) = pins.get(project) {
                    item.clone()
                } else {
                    local.candidate(project, profile, None, job)?
                };
                if !chosen.contains_key(&item.project) {
                    ensure!(chosen.len() - fixed.len() < 128, "模组必需依赖超过 128 个项目。");
                    chosen.insert(item.project.clone(), item.version.clone());
                    selection.items.push(item);
                }
            }
        }
        // 若某条精确要求在前一轮已消失，也要取消其影响。循环改变版本的图有明确的终止上限。
        if pins.keys().any(|project| !required.contains_key(project)) {
            pins = required;
            continue;
        }
        check_conflicts(&mut selection, &disabled, previous, game, job)?;
        if profile.loader == "fabric" && !local.paths.is_empty() {
            local.check_ranges(root_dir, &selection.items, job)?;
        }
        return Ok(selection);
    }
    bail!("模组依赖的版本要求彼此循环，无法确定一致的客户端版本。")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        io, library,
        mmc::Digest,
        packs::{self, Options},
    };
    use std::fs;

    /// 在独立临时实例中完整验证筛选、离线缓存、文件复用和同名冲突，不请求在线目录或启动游戏。
    #[test]
    fn install_cached_mod_and_preserve_existing_jar() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path().canonicalize()?;
        let instance = root.join("instances/mod-test");
        let game = instance.join(".minecraft");
        fs::create_dir_all(&game)?;
        let vanilla = json!({"id":"1.21.1"});
        io::write_json(&instance.join("version.json"), &vanilla)?;
        io::write_json(
            &instance.join("loader.json"),
            &json!({"loader":"fabric", "minecraft":"1.21.1", "version":"0.16.14"}),
        )?;
        library::stage_instance(&instance, "测试实例", "1.21.1")?;
        let target = Target {
            game_folder: ".minecraft",
            path: instance.clone(),
            mc: "1.21.1".into(),
            loader: "fabric".into(),
            loader_version: "0.16.14".into(),
        };
        let job = || Job::new(&egui::Context::default(), "安装模组");
        let query = Query {
            kind: Kind::Mod,
            source: Source::Modrinth,
            mc: target.mc.clone(),
            loader: target.loader.clone(),
            ..Query::default()
        };
        let project = Project {
            source: query.source,
            kind: query.kind,
            id: "Project1".into(),
            name: "模组".into(),
            author: String::new(),
            description: String::new(),
            website: String::new(),
            icon: String::new(),
            data: Arc::new(json!({})),
        };
        // 用实际 MMC 算法预置两种摘要。自引用依赖要按项目去重，可选依赖不应触发下载。
        let bytes = b"local mod file";
        let digest = |bits| -> Result<String> {
            let mut digest = Digest::new(bits)?;
            digest.update(bytes);
            Ok(digest.finish())
        };
        let hash = digest(512)?;
        fs::write(files::cached(&root, &hash)?, bytes)?;
        let row = json!({
            "id":"Version1", "project_id":"Project1", "name":"Fabric", "version_number":"1",
            "game_versions":["1.21.1"], "loaders":["fabric"], "version_type":"release",
            "status":"listed", "environment":"client_only",
            "dependencies":[
                {"project_id":"Project1","dependency_type":"required"},
                {"version_id":"Version1","dependency_type":"required"},
                {"project_id":"Project2","dependency_type":"optional"}
            ],
            "files":[{"primary":true, "size":bytes.len(), "filename":"example.jar",
                "hashes":{"sha512":hash, "sha1":digest(160)?},
                "url":"https://cdn.modrinth.com/data/Project1/versions/Version1/example.jar"}]
        });
        let mut forge = row.clone();
        forge["id"] = json!("Version2");
        forge["loaders"] = json!(["forge"]);
        let mut server = row.clone();
        server["id"] = json!("Version3");
        server["environment"] = json!("dedicated_server_only");
        let versions = releases(&query, &project, &json!([forge, server, row]), &job())?;
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].file_name(), "example.jar");
        let plan = preview(&root, &project, &versions[0], Some(&target), &query.loader)?;
        assert!(!plan.needs_java());
        let install = || {
            packs::install(
                &root,
                &plan,
                &[],
                Some(&vanilla),
                None,
                &Options::default(),
                &|_| panic!("Modrinth 不应请求 CurseForge 手动补齐"),
                &job(),
            )
        };
        assert_eq!(install()?, instance);
        let jar = game.join("mods/example.jar");
        assert_eq!(fs::read(&jar)?, bytes);
        let identity = files::identity(&jar)?;
        // 二次安装不能替换已核验的原文件，同名内容变化时安装记录和新内容都要保持原样。
        install()?;
        assert!(identity == files::identity(&jar)?);
        let record = instance.join("modrinth.json");
        let before = fs::read(&record)?;
        fs::write(&jar, b"user content")?;
        assert!(install().is_err());
        assert_eq!(fs::read(&record)?, before);
        assert_eq!(fs::read(&jar)?, b"user content");

        // 恢复测试原件并模拟禁用，普通下载不能把它当成空位再写一份启用版本。
        fs::write(&jar, bytes)?;
        let disabled = game.join("mods/example.jar.disabled");
        fs::rename(&jar, &disabled)?;
        let mut data = io::read_json(&record)?;
        data["Project1"]["disabled"] = json!(true);
        io::write_json(&record, &data)?;
        assert!(install().is_err());
        assert!(!jar.try_exists()?);
        // 玩家改过文件名、平台记录不再能绑定这份文件时，也应通过内容识别禁用副本。
        let renamed = game.join("mods/custom.jar.disabled");
        fs::rename(&disabled, &renamed)?;
        assert!(install().is_err());
        assert!(!jar.try_exists()?);
        fs::rename(renamed, &disabled)?;
        let scan = || -> Result<packs::managed::Item> {
            packs::managed::scan(&root, &target, &job())?
                .into_iter()
                .find(|item| item.project == project.id)
                .context("未能从实际安装记录重新识别模组。")
        };
        let item = scan()?;
        assert!(!item.enabled);
        assert_eq!(item.environment, packs::managed::Environment::Client);
        // 更新也走实际预览与缓存入口，不访问线上目录。覆盖新文件改名及同名替换两种情况。
        let prepare = |id: &str, content: &[u8]| -> Result<Preview> {
            let mut digest = Digest::new(512)?;
            digest.update(content);
            let hash = digest.finish();
            fs::write(files::cached(&root, &hash)?, content)?;
            let mut change = row.clone();
            change["id"] = json!(id);
            change["dependencies"] = json!([]);
            change["files"][0] = json!({
                "primary":true, "size":content.len(), "filename":"upgrade.jar",
                "hashes":{"sha512":hash},
                "url":format!("https://cdn.modrinth.com/data/Project1/versions/{id}/upgrade.jar")
            });
            let versions = releases(&query, &project, &json!([change]), &job())?;
            preview(&root, &project, &versions[0], Some(&target), &target.loader)
        };
        let update = |item: &packs::managed::Item, plan: &Preview| {
            packs::install::update(
                &root,
                item,
                plan,
                Some(&vanilla),
                &Options::default(),
                &|_| panic!("更新缓存文件无需补齐"),
                &job(),
            )
        };
        let upgraded = game.join("mods/upgrade.jar.disabled");
        let active = game.join("mods/upgrade.jar");
        // 升级和降级都读取实际 JAR。构造带声明的归档，不能用任意文本冒充可解析的候选。
        let archive = |manifest: Value, child: Option<Vec<u8>>| -> Result<Vec<u8>> {
            use std::io::{Cursor, Write};
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("fabric.mod.json", opts)?;
            zip.write_all(&serde_json::to_vec(&manifest)?)?;
            if let Some(bytes) = child {
                zip.start_file("nested.jar", opts)?;
                zip.write_all(&bytes)?;
            }
            Ok(zip.finish()?.into_inner())
        };
        let updated = archive(json!({"schemaVersion":1,"id":"outer","version":"4.0.0"}), None)?;
        let next = prepare("Version4", &updated)?;
        // 同名启用文件属于其他项目时不能接管。原件与对方的文件都应留在原位置。
        fs::write(&active, b"another mod")?;
        assert!(update(&item, &next).is_err());
        assert_eq!(fs::read(&disabled)?, bytes);
        assert_eq!(fs::read(&active)?, b"another mod");
        fs::rename(&active, game.join("mods/another.jar"))?;
        update(&item, &next)?;
        assert!(!disabled.try_exists()? && !active.try_exists()?);
        assert_eq!(fs::read(&upgraded)?, updated);
        let replacement = scan()?;
        assert!(!replacement.enabled && replacement.release == "Version4");
        // 失效的扫描项不能继续用；刷新后的新项可以安全地进行同名更新。
        let newer = archive(json!({"schemaVersion":1,"id":"outer","version":"5.0.0"}), None)?;
        let second = prepare("Version5", &newer)?;
        assert!(update(&item, &second).is_err());
        update(&replacement, &second)?;
        assert_eq!(fs::read(&upgraded)?, newer);
        assert_eq!(scan()?.release, "Version5");

        // 用真正的双层 Fabric 归档走降级路径。核对它仍处于禁用状态，且能够找到内嵌前置。
        let inner = archive(json!({"schemaVersion":1,"id":"inner","version":"1.0.0"}),None)?;
        let older = archive(json!({"schemaVersion":1,"id":"outer","version":"1.0.0",
            "environment":"client","jars":[{"file":"nested.jar"}]}),Some(inner))?;
        let prior = prepare("Version3", &older)?;
        packs::switch_version(&root,&scan()?,&prior,Some(&vanilla),&Options::default(),
            &|_| panic!("缓存降级无需补齐"),&job(),true)?;
        let restored = scan()?;
        assert!(!restored.enabled && restored.release == "Version3");
        assert_eq!(restored.environment, packs::managed::Environment::Client);
        assert!(restored.embedded.iter().any(|v| v.id == "inner" && v.path == "nested.jar"));
        assert_eq!(fs::read(game.join("mods/another.jar"))?, b"another mod");
        Ok(())
    }
}
