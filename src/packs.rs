//! 各整合包来源共用的目录、预览和安装入口。
//!
//! 外部页面仅选择项目、版本与目标实例。下载授权、文件摘要及原始清单
//! 始终保留在私有快照里，不交给配置文件、日志或网页处理。

mod archive;
mod atlauncher;
mod curse;
pub mod description;
mod fabric_range;
mod files;
pub(crate) use files::instance_stem;
mod ftb;
mod install;
mod jarinfo;
pub mod managed;
pub mod updates;
pub(crate) use install::update;
mod modrinth;
mod modrinth_mod;
mod network;
mod transfer;

use crate::job::Job;
use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};
use url::Url;

pub use transfer::Manual;

/// 来源由调用方从固定集合中选择，清单不可指定新的接口地址。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Source {
    #[default]
    CurseForge,
    Modrinth,
    Ftb,
    AtLauncher,
}

/// CurseForge 和 Modrinth 提供独立模组目录，FTB 和 ATLauncher 只提供整合包。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Kind {
    #[default]
    Pack,
    Mod,
    Resource,
    Shader,
}

/// 搜索与版本分页共用一份快照，异步切换来源不改变正在进行的请求。
#[derive(Clone, Debug)]
pub struct Query {
    pub source: Source,
    pub kind: Kind,
    pub term: String,
    pub offset: usize,
    pub limit: usize,
    pub mc: String,
    pub loader: String,
    pub sort: u32,
}

impl Default for Query {
    fn default() -> Self {
        // 与目录的默认页长、CurseForge 热度排序保持一致。
        Self {
            source: Source::CurseForge,
            kind: Kind::Pack,
            term: String::new(),
            offset: 0,
            limit: 20,
            mc: String::new(),
            loader: String::new(),
            sort: 2,
        }
    }
}

/// 总数始终针对当前筛选条件计算，不从最后一行推断分页。
#[derive(Clone)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: usize,
}

impl Query {
    fn validate(&self) -> Result<()> {
        let curse = self.source == Source::CurseForge;
        // 目录协议限定了条数、搜索长度和最大偏移，先校验才能参加算术运算。
        let modrinth_mod = self.source == Source::Modrinth && self.kind == Kind::Mod;
        ensure!(
            self.kind == Kind::Pack || curse || modrinth_mod,
            "该来源没有独立的资源目录。"
        );
        if modrinth_mod {
            ensure!(
                modern(&self.mc) && supported_loader(&self.loader),
                "请先选择实例及模组加载器。"
            );
        }
        ensure!(
            (1..=if curse { 30 } else { 100 }).contains(&self.limit)
                && self.offset <= (i32::MAX as usize - self.limit)
                && (!curse || self.offset < 10_000)
                && self.term.encode_utf16().count() <= if curse { 128 } else { 256 }
                && !self.term.contains(char::is_control)
                && self.mc.len() <= 64
                && !self.mc.contains(char::is_control),
            "搜索词过长或分页参数无效。"
        );
        ensure!(
            self.loader.is_empty() || supported_loader(&self.loader),
            "不支持所选加载器。"
        );
        Ok(())
    }

    fn page<T>(&self, rows: Vec<T>) -> Page<T> {
        // 先在完整结果中排序与筛选，再一次切页，避免过滤后漏项。
        Page {
            total: rows.len(),
            items: rows
                .into_iter()
                .skip(self.offset)
                .take(self.limit)
                .collect(),
        }
    }
}

/// 私有数据只供对应平台确认归属使用。UI 复制这一行不会复制整份版本列表。
#[derive(Clone)]
pub struct Project {
    pub source: Source,
    pub kind: Kind,
    pub id: String,
    pub name: String,
    pub author: String,
    pub description: String,
    pub website: String,
    pub icon: String,
    data: Arc<Value>,
}

impl Project {
    /// 没有可靠统计时留空，避免把未知下载数显示为零。
    pub fn downloads(&self) -> Option<u64> {
        self.data["downloadCount"].as_u64()
    }
}

/// 每条版本都绑定来源与项目，防止目录切页后选到另一项目的同名版本。
#[derive(Clone)]
pub struct Release {
    pub id: String,
    pub name: String,
    pub mc: String,
    pub loader: String,
    pub website: String,
    source: Source,
    project: String,
    data: Arc<Value>,
}

impl Release {
    /// 在发起任何下载前校验所选模组或 CurseForge 文件。缺票据仍可能由手动提供原件补齐，
    /// 只有缺少可靠元数据、文件不属于当前项目或不适用于客户端才阻止继续。
    pub fn validate_file(&self, project: &Project) -> Result<()> {
        if self.source == Source::CurseForge {
            curse::File::from_release(project, self)?;
        } else if self.source == Source::Modrinth && project.kind == Kind::Mod {
            modrinth_mod::validate(project, self)?;
        }
        Ok(())
    }

    /// 下载确认优先展示上游真实文件名。未提供该字段的平台沿用已核对的发布名称。
    pub fn file_name(&self) -> &str {
        self.data["fileName"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(&self.name)
    }

    /// 只有精确到单个文件的记录才给出下载大小。
    pub fn size(&self) -> Option<u64> {
        self.data["fileLength"].as_u64()
    }

    /// 多版本发行物没有唯一的安装用版本号。行内列出来源给出的实际标签，不能猜一个写入实例。
    pub fn game_label(&self) -> String {
        if !self.mc.is_empty() {
            return self.mc.clone();
        }
        let field = if self.source == Source::CurseForge {
            "gameVersions"
        } else {
            "game_versions"
        };
        let mut games = rows(&self.data[field])
            .iter()
            .map(text)
            .filter(|v| modern(v));
        let labels = games.by_ref().take(3).collect::<Vec<_>>().join(" / ");
        if games.next().is_some() {
            format!("{labels}…")
        } else {
            labels
        }
    }

    pub fn channel(&self) -> &'static str {
        match self.data["releaseType"].as_u64() {
            Some(1) => "正式版",
            Some(2) => "测试版",
            Some(3) => "预览版",
            _ => "",
        }
    }

    pub fn date(&self) -> &str {
        // 只展示 ISO 日期部分，异常文本不直接拼入版本行。
        text(&self.data["fileDate"])
            .get(..10)
            .filter(|part| part.bytes().all(|c| c.is_ascii_digit() || c == b'-'))
            .unwrap_or("")
    }
}

/// 仅全局设置控制同文件查询及本机目录监听。空路径表示系统下载目录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub match_modrinth: bool,
    pub watch_downloads: bool,
    pub directory: PathBuf,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            match_modrinth: true,
            watch_downloads: true,
            directory: PathBuf::new(),
        }
    }
}

/// 实例路径指向 instance.cfg 所在目录。单独安装资源时不接受整合包改变实例的原加载器。
#[derive(Clone, Debug)]
pub struct Target {
    pub path: PathBuf,
    pub mc: String,
    pub loader: String,
    pub loader_version: String,
}

/// 只将展示所需的字段公开；确认安装继续使用预览时锁定的原始文件和加载器版本。
#[derive(Clone)]
pub struct Preview {
    pub name: String,
    // 用户选择的本地实例名与项目原名分开，不能改写平台查询或来源记录。
    pub instance_name: String,
    pub version: String,
    pub mc: String,
    pub loader: String,
    pub loader_version: String,
    pub required: usize,
    pub optional: usize,
    pub kind: Kind,
    pub source: Source,
    plan: Arc<Plan>,
}

impl Preview {
    /// 只为新建整合包实例应用自定义名称。单独安装模组等资源时沿用项目名。
    pub fn install_title(&self) -> Result<&str> {
        if self.kind == Kind::Pack {
            crate::library::Instance::creation_name(&self.instance_name, &self.name)
        } else {
            Ok(&self.name)
        }
    }

    /// 只统计已解析的覆盖包，避免把纯配置整合包显示成空包。
    pub fn overlays(&self) -> usize {
        match &self.plan.payload {
            Payload::Bundle(bundle) => bundle.overlays.len(),
            _ => 0,
        }
    }

    /// 只有首次部署 Forge 系加载器才执行安装器，给已有实例追加普通内容无需再次探测 Java。
    pub fn needs_java(&self) -> bool {
        matches!(self.plan.profile.loader.as_str(), "forge" | "neoforge")
            && match &self.plan.payload {
                Payload::Single { target, .. } => {
                    self.kind == Kind::Mod && target.loader.is_empty()
                }
                _ => true,
            }
    }

    /// 在确认页就能判断本轮选择是否需要目录服务。仅有 overrides 的本地包不依赖 Worker。
    pub fn requires_proxy(&self, selected: &[u64]) -> bool {
        match &self.plan.payload {
            Payload::Curse(manifest) => manifest.requires_proxy(selected),
            Payload::Bundle(content) => content
                .files
                .iter()
                .any(|item| matches!(item.origin, Origin::Curse(_))),
            Payload::Single { .. } => self.plan.source == Source::CurseForge,
        }
    }
}

/// 可选项使用清单中精确的文件号。已下架项仍可显示，但不可勾选。
#[derive(Clone, Debug)]
pub struct Choice {
    pub id: u64,
    pub name: String,
    pub available: bool,
}

/// 补齐窗口只显示文件身份和下载页。服务票据及用户本地路径不会随该结构传递。
#[derive(Clone, Debug)]
pub struct Missing {
    pub name: String,
    pub sha1: String,
    pub size: u64,
    pub website: String,
}

#[derive(Clone, PartialEq, Eq, Default)]
struct Profile {
    mc: String,
    loader: String,
    loader_version: String,
}

impl Profile {
    fn validate(&self, first_mod: bool) -> Result<()> {
        // 只有为原版添加第一个模组时，加载器版本才允许由官方目录自动选择。
        ensure!(
            modern(&self.mc),
            "整合包没有有效的 Minecraft 1.19 或更新版本。"
        );
        if self.loader.is_empty() {
            ensure!(
                self.loader_version.is_empty(),
                "没有加载器却声明了加载器版本。"
            );
        } else {
            ensure!(
                supported_loader(&self.loader)
                    && (valid_version(&self.loader_version)
                        || (first_mod && self.loader_version.is_empty())),
                "整合包加载器不受支持或缺少精确版本。"
            );
        }
        Ok(())
    }
}

/// 有明确摘要的本地来源、下载来源和按双编号核对的授权来源分开保存。
#[derive(Clone)]
enum Origin {
    Local(PathBuf),
    Remote(Vec<Url>),
    Curse(curse::File),
}

#[derive(Clone)]
struct Artifact {
    path: String,
    hash: String,
    size: u64,
    origin: Origin,
}

struct Overlay {
    archive: Artifact,
    prefixes: Vec<String>,
}

#[derive(Default)]
struct Content {
    files: Vec<Artifact>,
    overlays: Vec<Overlay>,
    optional: usize,
}

/// 预览只保留本次安装需要的信息。ATLauncher 不保存账号、启动参数或完整实例记录。
enum Payload {
    Bundle(Content),
    Curse(curse::Manifest),
    Single { target: Target, file: Arc<Value> },
}

struct Plan {
    source: Source,
    profile: Profile,
    kind: Kind,
    project: String,
    release: String,
    version: String,
    payload: Payload,
}

impl Plan {
    fn preview(self, name: String) -> Result<Preview> {
        let first_mod = matches!(&self.payload, Payload::Single {target,..}
            if self.kind == Kind::Mod && target.loader.is_empty());
        self.profile.validate(first_mod)?;
        // 构建同一份展示快照和内部安装计划。普通包只统计必装客户端文件。
        let (required, optional) = match &self.payload {
            Payload::Bundle(content) => {
                install::validate(content)?;
                (content.files.len(), content.optional)
            }
            Payload::Curse(manifest) => manifest.counts(),
            Payload::Single { .. } => (1, 0),
        };
        Ok(Preview {
            name,
            instance_name: String::new(),
            version: self.version.clone(),
            mc: self.profile.mc.clone(),
            loader: self.profile.loader.clone(),
            loader_version: self.profile.loader_version.clone(),
            required,
            optional,
            source: self.source,
            kind: self.kind,
            plan: Arc::new(self),
        })
    }
}

/// 与原版目录使用同一支持范围，精确的游戏版本还需通过 Mojang 版本清单验证。
fn modern(id: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"\A(?:1\.(?:19|[2-9][0-9])(?:\.[0-9]{1,3})?(?:-(?:pre|rc)[0-9]{1,3})?",
        r"|(?:2[6-9]|[3-9][0-9])\.[0-9]{1,2}(?:\.[0-9]{1,3})?(?:-(?:snapshot|pre|rc)-[0-9]{1,3})?",
        r"|(?:22w(?:2[4-9]|[3-5][0-9])|2[3-5]w[0-5][0-9])[a-z][a-z0-9_]{0,20})\z"
    )).expect("内置游戏版本模式应当有效")
    });
    id.len() <= 64 && RE.is_match(id)
}

fn supported_loader(loader: &str) -> bool {
    matches!(loader, "fabric" | "quilt" | "forge" | "neoforge")
}

fn valid_version(value: &str) -> bool {
    // 固定版本号可进入仓库 URL；不能接受会随发布变化的 latest 或路径分隔符。
    value.len() <= 128
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.+-".contains(&c))
        && !value.ends_with('.')
        && !value.contains("..")
        && !value.eq_ignore_ascii_case("latest")
}

fn fixed_version(value: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A[0-9]+(?:\.[0-9]+)+(?:[-+_][0-9A-Za-z]+(?:[-+_.][0-9A-Za-z]+)*)?\z")
            .expect("内置加载器版本模式应当有效")
    });
    value.len() <= 128 && RE.is_match(value)
}

fn valid_text(value: &str, limit: usize) -> bool {
    !value.trim().is_empty()
        && value.encode_utf16().count() <= limit
        && !value.contains(char::is_control)
        && !value.contains('\u{fffd}')
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// 只有明确由平台允许的项目编号可以参与 API 路径拼接。
fn numeric_id(value: &Value) -> Result<u64> {
    value
        .as_u64()
        .filter(|id| (1..=i32::MAX as u64).contains(id))
        .context("项目或文件编号无效。")
}

/// 判断构建或当前进程是否配置了可用服务地址。此检查不会发送网络请求。
pub fn proxy_ready() -> bool {
    curse::endpoint().is_ok()
}

/// 用户主动刷新时放弃短期目录缓存，已校验的文件缓存不受影响。
pub fn refresh() {
    network::refresh();
}

/// 在后台加载已经核对来源的项目缩略图。尺寸和解码限制由显示端继续检查。
pub fn icon(project: &Project, job: &Job) -> Result<Vec<u8>> {
    network::icon(project, job)
}

/// 搜索公开项目，禁止将某一来源的附加条件带到别的平台。
pub fn search(query: &Query, job: &Job) -> Result<Page<Project>> {
    job.check()?;
    query.validate()?;
    let result = match query.source {
        Source::CurseForge => curse::search(query, job),
        Source::Modrinth => modrinth::search(query, job),
        Source::Ftb => ftb::search(query, job),
        Source::AtLauncher => atlauncher::search(query, job),
    }?;
    job.check()?;
    Ok(result)
}

/// CurseForge 自行分页，其余来源先取得该项目的完整版本数组，随后本地筛选。
pub fn versions(query: &Query, project: &Project, job: &Job) -> Result<Page<Release>> {
    query.validate()?;
    job.check()?;
    ensure!(
        query.source == project.source && query.kind == project.kind,
        "项目与当前来源不匹配。"
    );
    let mut releases = match project.source {
        Source::CurseForge => return curse::versions(query, project, job),
        Source::Modrinth if project.kind == Kind::Mod => {
            modrinth_mod::versions(query, project, job)?
        }
        Source::Modrinth => modrinth::versions(project, job)?,
        Source::Ftb => ftb::versions(project, job)?,
        Source::AtLauncher => atlauncher::versions(project, job)?,
    };
    let terms: Vec<_> = query
        .term
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    releases.retain(|item| {
        let games = rows(&item.data["game_versions"]);
        let loaders = rows(&item.data["loaders"]);
        // 发布名称和实际文件名经常不同，玩家也可直接粘贴作者给出的 JAR 文件名。
        let tags = format!(
            "{} {} {} {} {}",
            item.name,
            item.id,
            item.mc,
            item.loader,
            item.file_name()
        )
        .to_lowercase();
        terms.iter().all(|word| {
            tags.contains(word)
                || games
                    .iter()
                    .chain(loaders)
                    .any(|value| text(value).to_lowercase().contains(word))
        }) && (query.mc.is_empty()
            || item.mc == query.mc
            || games.iter().any(|game| text(game) == query.mc))
            && (query.loader.is_empty()
                || item.loader == query.loader
                || loaders.iter().any(|loader| text(loader) == query.loader))
    });
    job.check()?;
    Ok(query.page(releases))
}

/// 读取本地 CurseForge ZIP 的清单和目录，不联网，不修改原文件。
pub fn local_zip(path: &Path, job: &Job) -> Result<Preview> {
    job.check()?;
    job.progress("读取整合包", 0, 0);
    curse::read_pack(path, None, job)
}

/// 预览与安装均在工作线程中运行。需要用户补齐时，prompt 只负责转发请求，
/// 当前线程继续核对目录与用户提供的文件，直到全部匹配或任务取消。
#[allow(clippy::too_many_arguments)]
pub fn preview(
    root: &Path,
    project: &Project,
    release: &Release,
    local_at: Option<&Path>,
    target: Option<&Target>,
    loader: &str,
    options: &Options,
    prompt: &dyn Fn(Manual),
    job: &Job,
) -> Result<Preview> {
    job.check()?;
    ensure!(
        project.source == release.source && project.id == release.project,
        "所选版本和整合包项目不一致。"
    );
    job.progress("核对安装清单", 0, 0);
    // 只有 ATLauncher 可从用户选择的实例读取文件；其他平台的清单不能指定本机路径。
    let (profile, content) = match project.source {
        Source::CurseForge => {
            return curse::preview(root, project, release, target, loader, options, prompt, job);
        }
        Source::Modrinth if project.kind == Kind::Mod => {
            return modrinth_mod::preview(root, project, release, target, loader);
        }
        Source::Modrinth => modrinth::resolve(root, project, release, job)?,
        Source::Ftb => ftb::resolve(project, release, job)?,
        Source::AtLauncher => atlauncher::resolve(
            local_at.context("请选择包含 instance.json 的 ATLauncher 实例目录。")?,
            project,
            release,
            job,
        )?,
    };
    job.check()?;
    Plan {
        source: project.source,
        profile,
        kind: Kind::Pack,
        project: project.id.clone(),
        release: release.id.clone(),
        version: release.name.clone(),
        payload: Payload::Bundle(content),
    }
    .preview(project.name.clone())
}

/// 只有展开可选文件时才访问目录服务，含引用的本地包也能离线查看基本信息。
pub fn choices(preview: &Preview, job: &Job) -> Result<Vec<Choice>> {
    job.check()?;
    match &preview.plan.payload {
        Payload::Curse(manifest) => curse::choices(manifest, job),
        _ => Ok(Vec::new()),
    }
}

/// 由调用方先安装与预览相同的原版并补选 Java。返回新实例或原目标的目录，
/// 实例配置和加载器组件均在提交前完成准备。
#[allow(clippy::too_many_arguments)]
pub fn install(
    root: &Path,
    preview: &Preview,
    selected: &[u64],
    vanilla: &Value,
    java: Option<&Path>,
    options: &Options,
    prompt: &dyn Fn(Manual),
    job: &Job,
) -> Result<PathBuf> {
    job.check()?;
    let plan = &preview.plan;
    ensure!(
        vanilla["id"] == plan.profile.mc,
        "原版清单与选定的游戏版本不匹配。"
    );
    ensure!(
        selected.is_empty() || matches!(plan.payload, Payload::Curse(_)),
        "此来源不支持选装文件。"
    );
    install::run(root, preview, selected, vanilla, java, options, prompt, job)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, io::Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    /// 只依赖临时目录和 MMC 校验器，不连接线上目录，也不读写用户的游戏文件。
    #[test]
    fn local_pack_install_and_traversal() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path().canonicalize()?;
        let job = Job::new(&eframe::egui::Context::default(), "读取本地整合包");
        let make_pack = |name: &str, game_path: &str| -> Result<PathBuf> {
            let path = root.join(name);
            let mut zip = ZipWriter::new(fs::File::create(&path)?);
            let opts =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            // 清单放到最后，验证安装不依赖归档的物理顺序。
            zip.start_file(game_path, opts)?;
            zip.write_all(b"preview=true")?;
            zip.start_file("manifest.json", opts)?;
            let manifest = json!({
                "manifestType":"minecraftModpack", "manifestVersion":1,
                "name":"本机整合包", "version":"1", "files":[],
                "minecraft":{"version":"1.21.1","modLoaders":[]},
            });
            zip.write_all(&serde_json::to_vec(&manifest)?)?;
            zip.finish()?;
            Ok(path)
        };
        // 所有外部路径在预览阶段拒绝，不能把实例外的文件误当成配置。
        let unsafe_path = make_pack("invalid.zip", "overrides/../escaped.txt")?;
        assert!(local_zip(&unsafe_path, &job).is_err());
        let path = make_pack("pack.zip", "overrides/config/本机设置.cfg")?;
        let mut pack = local_zip(&path, &job)?;
        // 本地实例名独立于来源标题，留空仍沿用包名。
        assert_eq!(pack.install_title()?, pack.name);
        pack.instance_name = "整合包 · 单人存档".into();
        assert!(!pack.requires_proxy(&[]) && !pack.needs_java());
        let instance = install(
            &root,
            &pack,
            &[],
            &json!({"id":"1.21.1"}),
            None,
            &Options::default(),
            &|_| panic!("不含网络引用的本地包不能请求手动补齐"),
            &job,
        )?;
        // 验证目标路径、文件内容和原件，避免只验证预览而漏掉提交阶段。
        assert_eq!(instance.parent(), Some(root.join("instances").as_path()));
        assert_eq!(instance.file_name().unwrap(), "整合包 · 单人存档");
        assert_eq!(pack.name, "本机整合包");
        assert_eq!(
            fs::read(instance.join(".minecraft/config/本机设置.cfg"))?,
            b"preview=true"
        );
        assert!(path.is_file() && !instance.join("escaped.txt").exists());
        // 通过真正的实例库重新打开，覆盖跨语言中文路径、改名、离线身份与偏好持久化。
        let config = root.join("launcher.json");
        // 在同一临时目录模拟带扩展属性和错误 JVM 字段的配置。修改账号时不能清除其他数据。
        crate::io::write_json(
            &config,
            &json!({
                "accounts":[{"name":"Steve","uuid":"5627dd98e6be3c21b8a8e92344183641","custom":7}],
                "jvm":{"global":{"memory":[]}},
                "unrelated":true
            }),
        )?;
        let mut library = crate::library::Library::open(root.clone())?;
        assert!(library.jvm("").is_err());
        assert_eq!(library.instances.len(), 1);
        let loaded = &library.instances[0];
        assert_eq!(loaded.metadata()?["id"], "1.21.1");
        // 安装和改名都使用实例标题，实际文件与上次选择也要跟随目录移动。
        let loaded = loaded.clone();
        assert_eq!(loaded.id, loaded.name);
        library.set_last(&loaded.id)?;
        let id = library.rename_instance(&loaded, "本机 · 测试")?;
        assert_eq!(id, "本机 · 测试");
        assert!(!instance.exists());
        assert!(
            library
                .instance(&id)
                .unwrap()
                .game_dir()
                .join("config/本机设置.cfg")
                .is_file()
        );
        let player = crate::account::Account::local("Steve")?;
        assert_eq!(player.uuid, "5627dd98e6be3c21b8a8e92344183641");
        library.choose(player)?;
        let saved = crate::io::read_json(&config)?;
        assert_eq!(saved["accounts"][0]["custom"], 7);
        assert_eq!(saved["unrelated"], true);
        assert_eq!(saved["jvm"]["global"]["memory"], json!([]));
        drop(library);
        let library = crate::library::Library::open(root)?;
        assert_eq!(
            library.instance(library.last()).unwrap().name,
            "本机 · 测试"
        );
        assert_eq!(library.accounts[0].name, "Steve");
        Ok(())
    }
}
