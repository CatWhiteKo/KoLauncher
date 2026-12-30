//! 各整合包来源共用的目录、预览和安装入口。
//!
//! 外部页面仅选择项目、版本与目标实例。下载授权、文件摘要及原始清单
//! 始终保留在私有快照里，不交给配置文件、日志或网页处理。

mod archive;
mod catalog_cache;
mod catalog_home;
mod content_home;
mod version_display;
pub(crate) use catalog_cache::{cached_search, cached_versions};
pub(crate) use catalog_home::{has_home_page, home_page};
pub(crate) use version_display::display_versions;
mod curse;
pub mod description;
pub use description::pack_cover;
mod fabric_range;
pub(crate) mod favorites;
mod files;
pub(crate) mod storage;
pub mod filters;
pub(crate) use files::{instance_stem, relative as safe_relative};
// 本地快照与包安装使用同一种文件句柄校验，拒绝链接、远程路径及设备文件。
pub(crate) fn open_local(path: &Path) -> Result<std::fs::File> {
    files::open(path)
}
pub(crate) fn check_local(path: &Path) -> Result<()> {
    files::local_root(path)
}
mod ftb;
mod optional;
mod pack_check;
pub(crate) mod preferences;
pub(crate) use pack_check::pack_updates;
mod install;
mod jarinfo;
mod links;
pub(crate) mod doctor;
pub mod managed;
mod media_versions;
pub(crate) mod migration;
pub(crate) mod room;
pub mod updates;
pub(crate) use install::{publish_initial_runtime, switch_version, update, update_media};
mod mmc_export;
mod mmc_import;
mod platform_export;
pub(crate) use mmc_export::{ExportFile, export_files, export_pack};
pub(crate) use platform_export::{ExportFormat, ExportNeed, ExportRule};
mod modpack_index;
mod modrinth;
pub use curse::search_website;
pub use modrinth::content as search_content;
mod modrinth_media;
mod modrinth_mod;
mod network;
// 原版及加载器与整合包附件共用下载连接上限。
pub(crate) use network::{game_slot, segments};
mod transfer;
mod ticket;
pub(crate) use ticket::Ticket;
pub mod translation;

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

/// 手动导入与在线安装共用文件名比较规则，不因大小写或组合字符不同而绕过冲突检查。
pub(crate) fn local_file_key(name: &str) -> String {
    files::key(name)
}

/// 本地导入只接收普通 JAR 的快照，没有在线来源记录，也不会执行其中的任何代码。
pub(crate) struct LocalJar(files::Identity);

impl LocalJar {
    pub(crate) fn stage(source: &Path, target: &Path, job: &Job) -> Result<Self> {
        use std::io::Write;
        let size = std::fs::symlink_metadata(source)?.len();
        // 复用带大小限制、文件身份检查和取消机制的本地复制流程。关闭写句柄后再解析 ZIP。
        let mut copy = std::fs::File::create_new(target)?;
        files::read(source, size, job, |block| Ok(copy.write_all(block)?))?;
        copy.sync_all()?;
        drop(copy);
        Self::checked(target)
    }

    pub(crate) fn checked(target: &Path) -> Result<Self> {
        let identity = files::identity(target)?;
        ensure!(jarinfo::valid(target), "文件不是可读取的 JAR 压缩包。");
        Ok(Self(identity))
    }

    /// 发布和回退均核对物理文件身份，拒绝接管第三方新建或已修改的同名文件。
    pub(crate) fn move_new(&self, from: &Path, to: &Path) -> Result<()> {
        ensure!(files::identity(from)? == self.0, "模组文件已变化。");
        managed::move_new(from, to)
    }
}

/// 来源由调用方从固定集合中选择，清单不可指定新的接口地址。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
#[derive(serde::Serialize, serde::Deserialize)]
pub enum Source {
    #[default]
    CurseForge,
    Modrinth,
    Ftb,
}

/// 添加实例只使用整合包目录。模组、资源包和光影包需要明确的已有实例作为安装目标。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
#[derive(serde::Serialize, serde::Deserialize)]
pub enum Kind {
    #[default]
    Pack,
    Mod,
    Resource,
    Shader,
}

impl Kind {
    /// 两站实例内的默认排序与本地首页共用，避免把下载榜当作相关性结果。
    pub(crate) fn initial_sort(self, source: Source) -> u32 {
        if self == Self::Mod || source == Source::CurseForge {
            2
        } else {
            0
        }
    }
}

/// 搜索与版本分页共用一份快照，异步切换来源不改变正在进行的请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub source: Source,
    pub kind: Kind,
    pub term: String,
    pub offset: usize,
    pub limit: usize,
    pub mc: String,
    pub loader: String,
    pub sort: u32,
    // 只有整合包目录使用这些条件。游戏版本与加载器继续和具体发布页共用。
    pub filters: filters::PackFilters,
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
            filters: Default::default(),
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
    /// 默认首页的来源、排序及分页只定义一次，避免本地首屏与实际搜索的分页规则不一致。
    pub(crate) fn packs(source: Source) -> Self {
        Self {
            source,
            kind: Kind::Pack,
            sort: if source == Source::Ftb { 2 } else { 0 },
            limit: if source == Source::CurseForge { 30 } else { 20 },
            ..Default::default()
        }
    }

    fn validate(&self) -> Result<()> {
        self.filters.validate(self.source, self.kind)?;
        let curse = self.source == Source::CurseForge;
        // 目录协议限定了条数、搜索长度和最大偏移，先校验才能参加算术运算。
        let modrinth = self.source == Source::Modrinth;
        ensure!(
            self.kind == Kind::Pack || curse || modrinth,
            "该来源没有独立的资源目录。"
        );
        // Minecraft 版本与加载器标签在部分平台共用一个数组，不能把任意搜索词当作目标版本。
        ensure!(
            self.mc.is_empty() || minecraft_version(&self.mc),
            "请填写完整的 Minecraft 游戏版本号。"
        );
        if modrinth && self.kind == Kind::Mod {
            ensure!(
                !self.mc.is_empty() && supported_loader(&self.loader),
                "请先选择实例及模组加载器。"
            );
        }
        // 资源包和光影按客户端版本筛选。实例的 Fabric 等加载器不能代替 Iris 等光影渲染器。
        if modrinth && matches!(self.kind, Kind::Resource | Kind::Shader) {
            ensure!(
                !self.mc.is_empty() && self.loader.is_empty(),
                "请选择安装资源的实例，资源包与光影包按游戏版本筛选。"
            );
        }
        ensure!(
            (1..=if curse { 30 } else { 100 }).contains(&self.limit)
                && self.offset <= (i32::MAX as usize - self.limit)
                // 只有原站的 CurseForge 页有一万条限制。索引站的整合包分页使用它自己的总数。
                && (!curse || self.offset < 10_000 || modpack_index::eligible(self))
                && self.term.encode_utf16().count() <= if curse { 128 } else { 256 }
                && !self.term.contains(char::is_control),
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
    /// 索引及本地目录只负责定位项目，不能代表作者提供分发许可。进入详情或批量安装时向原平台核对，
    /// 避免搜索一页就要为几十个未选择的项目分别请求详情。
    pub(crate) fn needs_confirmation(&self) -> bool {
        self.source == Source::CurseForge && self.data.get("gameId").is_none()
    }

    pub(crate) fn confirm_source(self, job: &Job) -> Result<Self> {
        if !self.needs_confirmation() {
            return Ok(self);
        }
        let data = curse::details(&self, job)?;
        curse::from_project(Arc::unwrap_or_clone(data), self.kind)
    }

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
    /// 离线快照只有展示字段。下载前要求当前平台返回相同项目的真实发布。
    pub(crate) fn display_only(&self) -> bool {
        self.data["display_only"] == true
    }
    /// 在发起任何下载前校验所选模组或 CurseForge 文件。缺少直链时仍可手动补齐原件，
    /// 只有缺少可靠元数据、文件不属于当前项目或不适用于客户端才阻止继续。
    pub fn validate_file(&self, project: &Project) -> Result<()> {
        ensure!(
            !self.display_only() && !project.needs_confirmation(),
            "请先联网核对项目和版本。"
        );
        if self.source == Source::CurseForge {
            curse::File::from_release(project, self)?;
        } else if self.source == Source::Modrinth && project.kind == Kind::Mod {
            modrinth_mod::validate(project, self)?;
        } else if self.source == Source::Modrinth
            && matches!(project.kind, Kind::Resource | Kind::Shader)
        {
            modrinth_media::validate(project, self)?;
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
            .filter(|v| minecraft_version(v));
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
    pub(crate) preferences: preferences::Preferences,
    pub match_modrinth: bool,
    pub watch_downloads: bool,
    pub directory: PathBuf,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            preferences: preferences::Preferences::default(),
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
    // 使用预览时识别的实际游戏目录，提交前 verify_target 还会核对目录名。
    pub game_folder: &'static str,
    pub mc: String,
    pub loader: String,
    pub loader_version: String,
}

impl Target {
    pub fn game_dir(&self) -> PathBuf {
        self.path.join(self.game_folder)
    }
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
    // 本地 MMC 实例没有在线目录身份，不能显示成平台项目。
    pub source: Option<Source>,
    // 确认框以预览时的运行记录状态判断是否需要 Java，安装前再核对，避免界面逐帧读盘。
    deferred: bool,
    plan: Arc<Plan>,
}

impl Preview {
    /// 仅在双加载器的 MMC 实例上补充第二个版本，其他来源仍只显示主加载器。
    pub fn extra_lite(&self) -> Option<&str> {
        match &self.plan.payload {
            Payload::Mmc(manifest) => manifest.extra_lite.as_deref(),
            _ => None,
        }
    }

    /// 目录导入不会携带玩家存档。显式选择 ZIP 时，作者放在游戏目录的世界可作为整合包内容导入。
    pub fn mmc_folder(&self) -> bool {
        matches!(&self.plan.payload, Payload::Mmc(manifest) if manifest.from_folder())
    }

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

    /// 只有已准备的原版实例首次加装 Forge 系模组才需要立即执行安装器。
    pub fn needs_java(&self) -> bool {
        !self.deferred
            && self.kind == Kind::Mod
            && matches!(&self.plan.payload, Payload::Single { target, .. } if target.loader.is_empty())
            && crate::game::installer_needs_java(&self.plan.profile.mc, &self.plan.profile.loader)
    }
}

/// CurseForge 沿用官方文件号，其他来源按已核验的目标路径和内容生成稳定编号。
#[derive(Clone, Debug)]
pub struct Choice {
    pub id: u64,
    pub name: String,
    pub available: bool,
    // 仅在不可选行悬停时展示原因，队列不会持久化文件路径或错误信息。
    pub reason: String,
}

/// 补齐窗口只显示文件身份和下载页。文件直链及用户本地路径不会随该结构传递。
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
            minecraft_version(&self.mc),
            "整合包没有有效的 Minecraft 游戏版本号。"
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

#[derive(Clone)]
struct Overlay {
    archive: Artifact,
    prefixes: Vec<String>,
}

#[derive(Default)]
struct Content {
    files: Vec<Artifact>,
    overlays: Vec<Overlay>,
    optional: optional::List,
}

/// 预览只保留本次安装需要的信息。
enum Payload {
    Bundle(Content),
    Mmc(mmc_import::Manifest),
    Curse(curse::Manifest),
    Single { target: Target, file: Arc<Value> },
}

struct Plan {
    source: Option<Source>,
    profile: Profile,
    kind: Kind,
    project: String,
    release: String,
    version: String,
    payload: Payload,
}

impl Plan {
    /// 首启可能在预览、下载或确认期间补齐运行记录。只追加文件时允许这一次变化，
    /// 组件版本仍由 verify_target 核对。安装加载器、记录消失均须重新预览。
    fn runtime_matches(&self, was_deferred: bool, deferred: bool) -> bool {
        was_deferred == deferred
            || (was_deferred
                && matches!(&self.payload, Payload::Single { target, .. }
                    if matches!(self.kind, Kind::Resource | Kind::Shader)
                        || (self.kind == Kind::Mod && !target.loader.is_empty())))
    }

    fn preview(self, name: String) -> Result<Preview> {
        let first_mod = matches!(&self.payload, Payload::Single {target,..}
            if self.kind == Kind::Mod && target.loader.is_empty());
        // MMC 的独立游戏组件已按精确 ID 校验，首次准备时还须匹配官方清单。
        // 其他平台的混合标签才需要 minecraft_version 区分游戏、Java 和加载器。
        if !matches!(&self.payload, Payload::Mmc(_)) {
            self.profile.validate(first_mod)?;
        }
        // 构建同一份展示快照和内部安装计划。普通包只统计必装客户端文件。
        let (required, optional) = match &self.payload {
            Payload::Bundle(content) => {
                install::validate(content)?;
                (content.files.len(), content.optional.len())
            }
            Payload::Curse(manifest) => manifest.counts(),
            Payload::Mmc(manifest) => (manifest.count(), 0),
            Payload::Single { .. } => (1, 0),
        };
        // 新建整合包只发布声明式组件。追加内容时继承目标实例的准备状态。
        let deferred = match &self.payload {
            Payload::Single { target, .. } => crate::library::needs_preparation_at(&target.path)?,
            _ => true,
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
            deferred,
            plan: Arc::new(self),
        })
    }
}

/// 只判断版本号格式。项目浏览和本地 ZIP 预览不依赖当前缓存，准备游戏时仍须精确匹配 Mojang 官方清单。
/// CurseForge 的 gameVersions 还包含 Forge、Java、客户端类型等标签，因此不能只判断文件名是否合法。
pub(crate) fn minecraft_version(id: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            // 正式版、候选版和预发布版。部分 1.14 预发布版在官方 ID 中使用空格。
            r"\A(?:1\.(?:0|[1-9][0-9]?)(?:\.[1-9][0-9]{0,2})?(?:-(?:pre|rc)[1-9][0-9]{0,2})?",
            r"|1\.14(?:\.[12])? Pre-Release [1-9][0-9]?",
            // 年号版使用独立的 snapshot、pre 和 rc 序号，常规周快照以单个字母结尾。
            r"|(?:2[6-9]|[3-9][0-9])\.[1-9][0-9]?(?:\.[1-9][0-9]{0,2})?(?:-(?:snapshot|pre|rc)-[1-9][0-9]{0,2})?",
            r"|[1-9][0-9]w(?:0[1-9]|[1-4][0-9]|5[0-3])[a-z]",
            // Alpha、Beta、Classic 和更早的历史客户端保留原始前缀、更新号与修订字母。
            r"|a1\.[0-2]\.[0-9]{1,2}(?:_[0-9]{2}|[ab])?|b1\.[0-8](?:\.[0-9])?(?:_[0-9]{2}|b)?",
            r"|c0\.(?:0\.(?:11|13)a(?:_03)?|30_01c)|inf-20100618|rd-(?:[0-9]{6}|20090515)",
            // 特殊快照的后缀不属于常规版本文法，列出官方名称，避免放宽为任意字母串。
            r"|1\.RV-Pre1|3D Shareware v1\.34|20w14infinite|22w13oneblockatatime",
            r"|23w13a_or_b|24w14potato|25w14craftmine)\z"
        )).expect("内置游戏版本模式应当有效")
    });
    id.len() <= 64 && crate::game::valid_version_id(id) && RE.is_match(id)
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

/// 用户主动刷新时放弃短期目录缓存，已校验的文件缓存不受影响。
pub fn refresh() {
    network::refresh();
    catalog_cache::clear();
}

/// 在后台加载已经核对来源的项目缩略图。尺寸和解码限制由显示端继续检查。
pub fn icon(project: &Project, job: &Job) -> Result<Vec<u8>> {
    network::icon(project, job)
}

/// 搜索公开项目，禁止将某一来源的附加条件带到别的平台。
pub fn search(root: &Path, query: &Query, job: &Job) -> Result<Page<Project>> {
    job.check()?;
    query.validate()?;
    let revision = network::revision();
    if let Some(page) = cached_search(query) {
        return Ok(page);
    }
    let page = fetch_projects(query, job)?;
    job.check()?;
    catalog_cache::remember(query, &page, revision);
    // 只保存无搜索词、无筛选的常用推荐页，写入失败不影响本次浏览。
    let saved = if query.kind == Kind::Pack {
        catalog_home::save(root, query, &page, revision, job)
    } else {
        content_home::save(root, query, &page, revision, job)
    };
    if let Err(error) = saved {
        eprintln!("保存推荐页失败，{error:#}");
    }
    Ok(page)
}

/// 不同来源对于相同关键词的排序和总数可能不同，选定完整一页后才交给列表缓存。
fn fetch_projects(query: &Query, job: &Job) -> Result<Page<Project>> {
    let platform = || match query.source {
        Source::CurseForge => curse::search(query, job),
        Source::Modrinth => modrinth::search(query, job),
        Source::Ftb => ftb::search(query, job),
    };
    // 原平台独有的筛选和排序必须留在原平台，不能为了返回列表悄悄忽略用户条件。
    if !modpack_index::eligible(query) {
        let page = platform()?;
        job.check()?;
        return Ok(page);
    }
    let index = || modpack_index::search(query, job);
    // CurseForge 的一般浏览优先用索引。Modrinth 保留站内相关性，FTB 优先采用官方的可见项目集合。
    let prefer_index = query.source == Source::CurseForge;
    let first = if prefer_index { index() } else { platform() };
    job.check()?;
    // 一个页面只接受一个来源的完整顺序和总数。页码超过原站上限时不能切回原站。
    if first
        .as_ref()
        .is_ok_and(|p| !p.items.is_empty() || p.total > 0)
        || query.source == Source::CurseForge && query.offset >= 10_000
    {
        return first;
    }
    if let Err(error) = &first {
        eprintln!(
            "{:?} 整合包列表首选来源暂不可用，尝试备用来源。{error:#}",
            query.source
        );
    }
    let other = if prefer_index { platform() } else { index() };
    job.check()?;
    match (first, other) {
        (_, Ok(page)) | (Ok(page), Err(_)) => Ok(page),
        (Err(first), Err(second)) => Err(second.context(format!(
            "整合包列表两个来源均不可用，首选来源报错 {first:#}"
        ))),
    }
}

/// CurseForge 自行分页，其余来源先取得该项目的完整版本数组，随后本地筛选。
pub fn versions(root: &Path, query: &Query, project: &Project, job: &Job) -> Result<Page<Release>> {
    query.validate()?;
    job.check()?;
    ensure!(
        query.source == project.source && query.kind == project.kind,
        "项目与当前来源不匹配。"
    );
    let revision = network::revision();
    if let Some(page) = cached_versions(query, project) {
        return Ok(page);
    }
    let page = fetch_versions(query, project, job)?;
    job.check()?;
    catalog_cache::remember_versions(query, project, &page, revision);
    if project.kind == Kind::Pack
        && revision == network::revision()
        && let Err(error) = version_display::save(root, query, project, &page, revision, job)
    {
        eprintln!("保存版本展示列表失败，{error:#}");
    }
    Ok(page)
}

/// 仅缓存已完成筛选和分页的版本。安装时的依赖与授权查询不复用展示快照。
fn fetch_versions(query: &Query, project: &Project, job: &Job) -> Result<Page<Release>> {
    let mut releases = match project.source {
        Source::CurseForge => return curse::versions(query, project, job),
        Source::Modrinth if project.kind == Kind::Mod => {
            modrinth_mod::versions(query, project, job)?
        }
        Source::Modrinth => modrinth::versions(query, project, job)?,
        Source::Ftb => ftb::versions(project, job)?,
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

/// 批量勾选项目时只自动选择兼容的正式版。用户从详情页指定版本时仍沿用原有的精确发布快照。
pub(crate) fn latest_compatible_release(
    project: &Project,
    mc: &str,
    loader: &str,
    job: &Job,
) -> Result<Release> {
    job.check()?;
    ensure!(
        matches!(project.kind, Kind::Mod | Kind::Resource | Kind::Shader)
            && matches!(project.source, Source::Modrinth | Source::CurseForge),
        "请选择 Modrinth 或 CurseForge 的模组、资源包或光影包。"
    );
    ensure!(minecraft_version(mc), "请先选择有效的游戏版本。");
    // 模组必须绑定实例加载器。资源包与光影包只按游戏版本筛选，渲染器标签由用户自行核对。
    let is_mod = project.kind == Kind::Mod;
    if is_mod {
        ensure!(supported_loader(loader), "请先选择实例的模组加载器。");
    } else {
        ensure!(loader.is_empty(), "资源包和光影包不支持按模组加载器筛选。");
    }
    // 搜索词、页码与排序属于项目列表，不得影响对应项目的版本查询。
    let mut query = Query {
        source: project.source,
        kind: project.kind,
        mc: mc.to_owned(),
        loader: loader.to_owned(),
        limit: 30,
        ..Query::default()
    };
    let mut latest: Option<(jiff::Timestamp, Release)> = None;
    loop {
        job.check()?;
        // 每次翻页都检查偏移量，避免上游返回异常总数时继续请求超出平台限制的页码。
        query.validate()?;
        // Modrinth 一次返回全部发布，直接使用筛选后的完整数组，避免在本地分页时重复解析。
        // CurseForge 则按上游页长前进，服务端包和无效文件被剔除后，不能按剩余行数推算偏移。
        let (items, total) = if project.source == Source::Modrinth {
            // 模组保留 JAR 和依赖信息，媒体查询按游戏版本缩小范围并绑定唯一的主 ZIP。
            let items = if is_mod {
                modrinth_mod::versions(&query, project, job)
            } else {
                modrinth::versions(&query, project, job)
            }
            .context("无法获取 Modrinth 版本，请稍后重试。")?;
            (items, None)
        } else {
            let page = curse::versions(&query, project, job)
                .context("无法获取 CurseForge 版本，请稍后重试。")?;
            (page.items, Some(page.total))
        };
        for release in items {
            job.check()?;
            // 两个平台的发布渠道都已归一化。排除归档、未公开、渠道未知以及标签不匹配的文件。
            if release.data["releaseType"] != 1
                || release.mc != mc
                // CurseForge 的游戏版本标签可能混有加载器标记，媒体安装不应据此排除 ZIP。
                || (is_mod && release.loader != loader)
                || (project.source == Source::Modrinth && release.data["status"] != "listed")
                || (project.source == Source::CurseForge
                    && !curse::compatible(&release.data, mc, loader))
            {
                continue;
            }
            // 使用完整时间戳比较，不能仅凭首行、文件编号或日期中的年月日判断最新版本。
            let Ok(published) = text(&release.data["fileDate"]).parse::<jiff::Timestamp>() else {
                continue;
            };
            if latest.as_ref().is_some_and(|(date, _)| *date >= published) {
                continue;
            }
            // 沿用手选版本的项目归属、附件、文件名及摘要校验，保留受限文件的手动补齐流程。
            if release.validate_file(project).is_ok() {
                latest = Some((published, release));
            }
        }
        query.offset += query.limit;
        if total.is_none_or(|count| query.offset >= count) {
            break;
        }
    }
    job.check()?;
    latest
        .map(|(_, release)| release)
        .context("没有可自动安装的兼容正式版，请在项目详情中手动选择版本。")
}

/// 本地只读预览。先检查 ZIP 一次，再交给唯一匹配的清单解析器，在线来源不能借此改变安装格式。
pub fn local_pack(path: &Path, job: &Job) -> Result<Preview> {
    job.check()?;
    job.progress("读取整合包", 0, 0);
    if path.is_dir() {
        return mmc_import::directory(path, job);
    }
    if path
        .file_name()
        .is_some_and(|name| name == "instance.cfg" || name == "mmc-pack.json")
    {
        return mmc_import::directory(path.parent().context("无法定位来源实例。")?, job);
    }
    let extension = path.extension().unwrap_or_default();
    let mrpack = extension.eq_ignore_ascii_case("mrpack");
    ensure!(
        mrpack || extension.eq_ignore_ascii_case("zip"),
        "请选择 .zip 或 .mrpack 整合包、MMC 实例目录或其中的 instance.cfg、mmc-pack.json。"
    );
    let archive = archive::Archive::open(path, None, job)?;
    // 有些浏览器把 .mrpack 保存为 ZIP。只认根目录的精确清单，拒绝包含多种入口的混合包。
    let has_index = archive
        .paths()
        .any(|(name, dir)| !dir && name == "modrinth.index.json");
    if mrpack || has_index {
        ensure!(
            has_index,
            "所选 .mrpack 根目录缺少 modrinth.index.json，请检查文件是否完整。"
        );
        ensure!(
            !archive.paths().any(|(name, dir)| !dir
                && (name == "manifest.json"
                    || name == "mmc-pack.json"
                    || name.ends_with("/mmc-pack.json"))),
            "整合包包含多种格式的清单，请核对来源。"
        );
        return modrinth::local(path, archive, job);
    }
    if let Some(prefix) = mmc_import::prefix(&archive)? {
        return mmc_import::zip(path, archive, &prefix, job);
    }
    curse::read_pack(path, archive, None, job)
}

/// 预览与安装均在工作线程中运行。需要用户补齐时，prompt 只负责转发请求，
/// 当前线程继续核对目录与用户提供的文件，直到全部匹配或任务取消。
#[allow(clippy::too_many_arguments)]
pub fn preview(
    root: &Path,
    project: &Project,
    release: &Release,
    target: Option<&Target>,
    loader: &str,
    options: &Options,
    prompt: &dyn Fn(Manual),
    job: &Job,
) -> Result<Preview> {
    job.check()?;
    ensure!(
        !release.display_only()
            && !project.needs_confirmation()
            && project.source == release.source
            && project.id == release.project,
        "所选版本和整合包项目不一致。"
    );
    // 在访问平台和下载文件前核对安装范围。无目标的添加实例流程只能接收整合包。
    ensure!(
        (project.kind == Kind::Pack) == target.is_none(),
        "添加实例只能安装整合包。请在已有实例中安装模组、资源包或光影包。"
    );
    job.progress("核对安装清单", 0, 0);
    let (profile, content) = match project.source {
        Source::CurseForge => {
            return curse::preview(root, project, release, target, loader, options, prompt, job);
        }
        Source::Modrinth if project.kind == Kind::Mod => {
            return modrinth_mod::preview(root, project, release, target, loader);
        }
        Source::Modrinth if matches!(project.kind, Kind::Resource | Kind::Shader) => {
            return modrinth_media::preview(root, project, release, target);
        }
        Source::Modrinth => return modrinth::resolve(root, project, release, job),
        Source::Ftb => ftb::resolve(project, release, job)?,
    };
    job.check()?;
    Plan {
        source: Some(project.source),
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
        // 普通整合包只在展开或后台恢复勾选时核对 FTB 的可选跨平台引用。
        Payload::Bundle(content) => content.optional.choices(&preview.plan, &content.files, job),
        _ => Ok(Vec::new()),
    }
}

/// 整合包只安装内容并记录精确组件版本。向已准备实例添加单独的内容时，调用方提供其运行清单，
/// 仅需要立即安装补丁加载器的操作才先补选 Java。成功时返回新实例或原目标的目录。
#[allow(clippy::too_many_arguments)]
pub fn install(
    root: &Path,
    preview: &Preview,
    selected: &[u64],
    vanilla: Option<&Value>,
    java: Option<&crate::java::Runtime>,
    options: &Options,
    prompt: &dyn Fn(Manual),
    job: &Job,
) -> Result<PathBuf> {
    job.check()?;
    let plan = &preview.plan;
    ensure!(
        plan.runtime_matches(preview.deferred, vanilla.is_none())
            && vanilla.is_none_or(|metadata| metadata["id"] == plan.profile.mc),
        "目标实例的运行记录已改变，请重新选择。"
    );
    install::run(
        root, None, preview, selected, vanilla, java, options, prompt, job,
    )
}

/// 只按平台核验过的项目编号匹配安装目标，不使用标题或文件名推断项目归属。
impl Preview {
    pub(crate) fn matches_pack(&self, record: &Value) -> bool {
        let source = match self.source {
            Some(Source::CurseForge) => "curseforge",
            Some(Source::Modrinth) => "modrinth",
            Some(Source::Ftb) => "ftb",
            None => return false,
        };
        self.kind == Kind::Pack
            && !self.plan.project.is_empty()
            && record["source"] == source
            && record["project"].as_str() == Some(self.plan.project.as_str())
            && record["release"].as_str() != Some(self.plan.release.as_str())
    }
}

/// 更新沿用安装阶段的平台校验、下载缓存与手动补齐机制，跳过新建实例的最终发布步骤。
pub(crate) fn stage_upgrade(
    root: &Path,
    destination: &Path,
    preview: &Preview,
    selected: &[u64],
    options: &Options,
    prompt: &dyn Fn(Manual),
    job: &Job,
) -> Result<()> {
    ensure!(
        preview.kind == Kind::Pack
            && preview.source.is_some()
            && !matches!(preview.plan.payload, Payload::Single { .. }),
        "请选择在线整合包。"
    );
    install::run(
        root,
        Some(destination),
        preview,
        selected,
        None,
        None,
        options,
        prompt,
        job,
    )?;
    Ok(())
}

/// 只为离线批量安装测试生成精确的发布快照和内容缓存，不访问在线服务。
#[cfg(test)]
pub(crate) fn cached_test_project(
    root: &Path,
    index: usize,
    kind: Kind,
) -> Result<(Project, Release)> {
    use serde_json::json;
    use sha2::{Digest, Sha512};
    let id = format!("Project{index}");
    let version = format!("Version{index}");
    // 使用真实 ZIP 结构走完整的资源校验和发布流程，文件只存在于临时实例。
    let (file, bytes) = if kind == Kind::Mod {
        (
            format!("test{index}.jar"),
            format!("test content {index}").into_bytes(),
        )
    } else {
        use std::io::{Cursor, Write};
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let member = if kind == Kind::Shader {
            "shaders/test.fsh"
        } else {
            "pack.mcmeta"
        };
        zip.start_file(member, zip::write::SimpleFileOptions::default())?;
        zip.write_all(
            json!({"pack":{"description":index,"pack_format":34}})
                .to_string()
                .as_bytes(),
        )?;
        (format!("test{index}.zip"), zip.finish()?.into_inner())
    };
    let hash = hex::encode(Sha512::digest(&bytes));
    std::fs::write(files::cached(root, &hash)?, &bytes)?;
    let project = Project {
        source: Source::Modrinth,
        kind,
        id: id.clone(),
        name: id.clone(),
        author: String::new(),
        description: String::new(),
        website: String::new(),
        icon: String::new(),
        data: Arc::new(json!({})),
    };
    let query = Query {
        source: project.source,
        kind: project.kind,
        mc: "1.21.1".into(),
        loader: if kind == Kind::Mod {
            "fabric".into()
        } else {
            String::new()
        },
        ..Query::default()
    };
    let rows = json!([{
        "id":version,"project_id":id,"name":file,"game_versions":["1.21.1"],"loaders":["fabric"],
        "version_type":"release","status":"listed","dependencies":[],
        "files":[{"primary":true,"size":bytes.len(),"filename":file,"hashes":{"sha512":hash},
        "url":format!("https://cdn.modrinth.com/data/{id}/versions/{version}/{file}")}]
    }]);
    let job = Job::new(&egui::Context::default(), "读取本地测试版本");
    let release = if kind == Kind::Mod {
        modrinth_mod::releases(&query, &project, &rows, &job)?.pop()
    } else {
        modrinth_media::release(&query, &project, &rows[0], file)
    }
    .context("测试版本缺失")?;
    Ok((project, release))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, io::Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn historical_minecraft_ids_and_curse_tags() {
        // 这些格式均来自官方版本目录，特别保留空格、下划线和特殊快照后缀。
        for id in [
            "rd-132211",
            "c0.0.13a_03",
            "inf-20100618",
            "a1.2.2b",
            "b1.7.3",
            "1.0",
            "1.7.10",
            "1.12.2",
            "1.14 Pre-Release 5",
            "3D Shareware v1.34",
            "20w14infinite",
            "23w13a_or_b",
            "26w14a",
            "26.4.1-rc-3",
        ] {
            assert!(minecraft_version(id), "{id}");
        }
        // CurseForge 的其他标签和带路径的伪造版本即便出现在原始数组，也不能成为游戏版本。
        for tag in [
            "Forge",
            "Fabric",
            "Java 8",
            "Client",
            "1.12.x",
            "../1.8.9",
            "26w14fake",
        ] {
            assert!(!minecraft_version(tag), "{tag}");
            assert!(!curse::compatible(&json!({"gameVersions": [tag]}), tag, ""));
        }
    }

    /// 只依赖临时目录和 MMC 校验器，不连接线上目录，也不读写用户的游戏文件。
    #[test]
    fn local_pack_install_and_traversal() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let root = sandbox.path().canonicalize()?;
        let job = Job::new(&egui::Context::default(), "读取本地整合包");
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
                "minecraft":{"version":"1.21.1","modLoaders":[{"id":"forge-52.0.1","primary":true}]},
            });
            zip.write_all(&serde_json::to_vec(&manifest)?)?;
            zip.finish()?;
            Ok(path)
        };
        // 所有外部路径在预览阶段拒绝，不能把实例外的文件误当成配置。
        let unsafe_path = make_pack("invalid.zip", "overrides/../escaped.txt")?;
        assert!(local_pack(&unsafe_path, &job).is_err());
        let path = make_pack("pack.zip", "overrides/config/本机设置.cfg")?;
        let mut pack = local_pack(&path, &job)?;
        // 本地实例名独立于来源标题，留空仍沿用包名。
        assert_eq!(pack.install_title()?, pack.name);
        pack.instance_name = "整合包 · 单人存档".into();
        assert!(!pack.needs_java());
        // 使用这份纯本地清单同时验证安装明细，无需请求任何在线文件。
        job.record_install();
        let instance = install(
            &root,
            &pack,
            &[],
            None,
            None,
            &Options::default(),
            &|_| panic!("不含网络引用的本地包不能请求手动补齐"),
            &job,
        )?;
        // 完成后只应登记实际解压的游戏文件，不能把清单或解压字节计入下载量。
        let details = job.install_details().unwrap();
        assert!(details.active.is_empty() && details.downloaded() == 0);
        assert_eq!(details.recent.len(), 1);
        assert_eq!(details.recent[0].path.as_ref(), "config/本机设置.cfg");
        assert!(details.recent[0].action == crate::job::FileAction::Extract);
        assert!(
            details
                .steps
                .iter()
                .any(|(name, _)| name.as_ref() == "解压整合包文件")
        );
        // 验证目标路径、文件内容和原件，避免只验证预览而漏掉提交阶段。
        assert_eq!(instance.parent(), Some(root.join("instances").as_path()));
        assert_eq!(instance.file_name().unwrap(), "整合包 · 单人存档");
        assert_eq!(pack.name, "本机整合包");
        assert_eq!(
            fs::read(instance.join(".minecraft/config/本机设置.cfg"))?,
            b"preview=true"
        );
        assert!(path.is_file() && !instance.join("escaped.txt").exists());
        // 通过真正的实例库重新打开，覆盖中文路径、改名、离线身份与偏好持久化。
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
        // 即便包指定了需要 Java 的 Forge，离线安装也只登记精确组件，首启前可以管理内容。
        assert_eq!(loaded.version, "1.21.1");
        assert_eq!(loaded.loader, "forge");
        assert_eq!(loaded.loader_version, "52.0.1");
        assert!(loaded.needs_preparation()?);
        assert!(loaded.content_metadata(&root)?.is_none());
        assert!(!instance.join("version.json").exists() && !instance.join("loader.json").exists());
        install::verify_target(&root, &loaded.target())?;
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
