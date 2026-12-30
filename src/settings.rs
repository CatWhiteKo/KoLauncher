//! 主页面的全局与实例设置、独立的 Java 补选。各入口共享一次本机搜索、
//! 每个主版本的在线清单、一个下载任务和一份回收凭据队列，不共享编辑草稿或等待中的回复。

use crate::locale::tr;
pub(crate) mod components;
mod about;
pub(crate) use about::online;
mod frame;
mod behavior;
mod folders;
mod mod_options;
mod network;
mod connectivity;
mod maintenance;
mod game_ui;
pub(crate) use game_ui::{GamePreferences, GameProfile};
mod instance;
mod java_ui;
mod jvm;
mod logs;
mod media;
pub(crate) use media::MediaBatch;
mod mod_import;
// 两个模组入口共用受目录身份校验保护的本地导入流程，内部暂存细节仍由设置模块私有。
pub(crate) use mod_import::Import as ModImport;
mod navigation;
pub(crate) use navigation::pages;
mod notes;
mod source_table;
mod portable;
mod publication;
mod rows;
pub(crate) mod saves;
mod widgets;
pub(crate) mod studio;

use crate::{
    app::Launcher,
    game,
    java::{self, Release, Runtime},
    job::{Job, Task},
    library::{Instance, Library, Removal},
};
use anyhow::{Context as _, Result, ensure};
use egui::{Id, LayerId, Order};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
};

#[derive(Default, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Page {
    Live,
    Version,
    Mods,
    Resources,
    Shaders,
    Notes,
    Worlds,
    Servers,
    Screenshots,
    Logs,
    Game,
    #[default]
    Java,
    Jvm,
    Downloads,
    Behavior,
    Folders,
    ModOptions,
    Network,
    Services,
    Launcher,
    Studio,
    About,
}

/// 安装和打开在线目录由主窗口统一调度，避免绘制期间重入设置或改变所编辑的实例。
pub(crate) enum Command {
    Quick(saves::Quick),
    // 开服请求只在实例世界页提交，绝不经过游戏启动或 Java 参数拼接。
    HostWorld(saves::ServerWorld),
    Media(MediaBatch),
    Version(components::Action),
}

/// 请求和设置分开建模。新游戏或整合包未发布时没有实例标识，不能把它的选择误写成全局配置。
struct Request {
    reply: Sender<java::Resolved>,
    job: Job,
}

#[derive(Default)]
struct Dialog {
    serial: u64,
    scope: String,
    // 仅清单错误时禁用选择。Game(0) 表示推荐版未知，写回实例还是全局始终由 scope 决定。
    requirement: Option<java::Requirement>,
    metadata_error: String,
    request: Option<Request>,
    page: Page,
    // 实例工具只在主页面中初始化，全局与 Java 补选不持有实例资源。
    tools: Option<Box<instance::Tools>>,
    // 首页快捷入口在下一次实际绘制时切页，与窗口内切换共用草稿校验和失败回退。
    requested_page: Option<Page>,
    game: Option<game_ui::Editor>,
    draft: Option<jvm::Draft>,
    downloads: bool,
    // 游戏推荐版仅决定初始下载目录，切换目录不会改变本机选择规则。
    major: u32,
    filter: String,
    manual: bool,
    // 路径被改写后，即使用户再次清空了输入框，原下载也不能替本次补选决定运行时。
    manual_choice: bool,
    focus_path: bool,
    path: String,
    verify: Option<Task<Runtime>>,
    verify_revision: u64,
    picker: Option<Task<Option<PathBuf>>>,
    directory: Option<Task<Option<PathBuf>>>,
    // 与 Java 路径选择分离，校验结果只在发起操作的全局设置窗口显示。
    about: about::About,
    portable: portable::Portable,
    maintenance: maintenance::Panel,
    services: maintenance::Services,
    // 每个设置窗口独立记住启动器子页，离开再返回时继续先前的操作。
    launcher_tab: usize,
    // 拖动期间仅保留当前滑块刻度，松手后一次性写入，避免每一帧都重写启动器配置。
    pending_parallelism: Option<usize>,
    pending_rate: Option<u32>,
    // 测速仅在用户主动操作时开始，关闭设置后丢弃尚未应用的请求。
    speed_test: Option<Task<crate::game::SourceRates>>,
    speed_result: Option<crate::game::SourceRates>,
    error: String,
    reveal: bool,
    closed: bool,
}

impl Dialog {
    /// 打开设置、重读实例或修复清单后统一初始化下载页，不沿用旧版本的构建筛选。
    fn set_requirement(&mut self, result: Result<java::Requirement>) {
        self.filter.clear();
        self.metadata_error.clear();
        self.requirement = match result {
            Ok(requirement) => Some(requirement),
            Err(error) => {
                self.metadata_error = format!("{error:#}");
                None
            }
        };
        // 有推荐版时直接定位到对应目录，否则只展示首个可浏览的目录，不自动下载或写入偏好。
        self.major = match self.requirement {
            Some(java::Requirement::Game(0)) => java::GAME_MAJORS[0],
            Some(requirement) => requirement.major(),
            None => 0,
        };
    }

    fn id(&self) -> Id {
        Id::new(("java-settings", self.serial))
    }

    /// 实例设置和游戏补选都从推荐版开始浏览，允许随后主动改选其他版本。
    fn open_downloads(&mut self) {
        // 全局设置保留上次浏览或体检指定的目录，服务端固定在要求的主版本。
        if let Some(java::Requirement::Game(recommended)) = self.requirement
            && recommended != 0
            && self.major != recommended
        {
            self.major = recommended;
            self.filter.clear();
        }
        // 切换到下载页后不再接收上一次手输路径的核验结果。
        self.verify = None;
        self.error.clear();
        self.downloads = true;
    }

    /// 目录内部的返回只释放浏览状态。顶栏箭头和 Esc 共用层级，下载任务不受影响。
    fn back_to_mod_list(&mut self) -> bool {
        self.page == Page::Mods
            && self.tools.as_mut().is_some_and(|tools| tools.back_config() || tools.mod_catalog.take().is_some())
    }

    /// 按离开前的栏目保存，确保返回、切换实例和侧栏跳转使用相同的校验规则。
    fn flush_page(&mut self, page: Page, lib: &mut Library) -> Result<()> {
        // 顶栏返回、快捷跳转和诊断恢复也可能关闭整个实例页，不能绕过世界编辑器的草稿保护。
        ensure!(
            !self.tools.as_ref().is_some_and(|tools| tools.pending_blocks()),
            "请先应用方块修改，或在世界编辑器中放弃草稿。"
        );
        match page {
            // 未通过语法校验的原文仍属于编辑器，切页时不能直接释放草稿。
            Page::Mods => self.tools.as_ref().map_or(Ok(()),|tools|tools.guard_config()),
            Page::Jvm => jvm::flush(self, lib),
            Page::Game => game_ui::flush(self, lib),
            Page::Notes => notes::flush(self, lib),
            _ => Ok(()),
        }
    }

    fn waiting(&self) -> bool {
        self.request
            .as_ref()
            .is_some_and(|request| !request.job.cancelled())
    }

    /// 返回完整快照和选择来源。任务将在使用前复核快照，取消或跨窗口复用不能更改偏好。
    fn respond(&mut self, runtime: Runtime, explicit: bool) {
        if let Some(request) = self.request.take()
            && !request.job.cancelled()
        {
            let _ = request.reply.send(java::Resolved { runtime, explicit });
        }
        self.closed = true;
    }

    fn clear_input(&mut self) {
        self.verify = None;
        self.picker = None;
        self.manual = self.request.is_some();
        self.focus_path = false;
        self.path.clear();
        self.error.clear();
    }
}

/// 下载由设置发起时，关窗后仍可写回原范围。补选发起的下载只能完成仍在等待的那一次请求。
enum Destination {
    Scope(crate::library::JavaScope),
    Request { serial: u64, scope: String },
}

/// 后台文件操作成功与偏好保存是两个阶段。保存暂时失败时，只重试已经取得的原始凭据或回收结果。
enum JavaWrite {
    Register { receipt: String, id: String },
    FinishRemoval { moved: bool, plan: Removal },
}

/// 常规探测与便携扫描各有进度和代数。补选已查过自动候选，只需补充只读扫描。
/// 此时打开普通设置可以补上常规探测，多个窗口共享已启动的任务，不重复遍历磁盘。
struct Search {
    task: Option<Task<()>>,
    found: Receiver<Runtime>,
    revision: u64,
}

impl Search {
    fn start(ctx: &egui::Context, revision: u64, paths: Option<Vec<PathBuf>>) -> Self {
        let (send, found) = mpsc::channel();
        let wake = ctx.clone();
        let task = Some(Task::start(ctx, "正在查找 Java", move |job| {
            // 首个程序就绪就唤醒界面，不等最慢的 JVM 或磁盘遍历结束。
            let emit = |runtime| {
                if send.send(runtime).is_ok() {
                    wake.request_repaint();
                }
            };
            if let Some(paths) = paths {
                java::discover(&paths, job, emit)
            } else {
                java::discover_portable(job, emit)
            }
        }));
        Self {
            task,
            found,
            revision,
        }
    }

    fn running(&self) -> bool {
        self.task.is_some()
    }
}

#[derive(Default)]
struct Catalog {
    entries: Vec<Release>,
    loading: Option<Task<Vec<Release>>>,
    error: String,
    loaded: bool,
}

impl Catalog {
    fn poll(&mut self) {
        let Some(result) = Task::take(&mut self.loading) else {
            return;
        };
        // 分页失败保留上一次完整清单。服务端有效的空数组则真正清空旧结果。
        match result {
            Ok(entries) => {
                self.entries = entries;
                self.loaded = true;
            }
            Err(error) => {
                eprintln!("Java 清单查询失败，{error:#}");
                self.error = format!("{error:#}");
            }
        }
    }
}

/// 本机程序按版本数值、受管构建和真实路径稳定排序，显示和交互均使用相同的键。
struct Choice {
    key: String,
    runtime: Runtime,
    managed: Option<String>,
    version: Vec<u32>,
    build: u32,
}

impl Choice {
    fn new(runtime: Runtime) -> Self {
        let key = java::path_key(&runtime.path);
        let managed = if runtime.portable {
            None
        } else {
            runtime.managed_id()
        };
        // 补丁段和构建号分别排序。不能把 21.0.1+12 的构建号误作高于 21.0.1.1 的第四段补丁。
        let label = managed.as_deref().unwrap_or(&runtime.version);
        let version = label
            .strip_prefix("1.")
            .unwrap_or(label)
            .split(['-', '+'])
            .next()
            .unwrap_or_default()
            .split(['.', '_'])
            .map_while(|part| part.parse().ok())
            .collect();
        let build = label
            .split_once('+')
            .and_then(|(_, n)| n.split('-').next()?.parse().ok())
            .unwrap_or(0);
        Self {
            key,
            runtime,
            managed,
            version,
            build,
        }
    }

    fn title(&self) -> &str {
        self.managed.as_deref().unwrap_or(&self.runtime.version)
    }
}

#[derive(Default)]
pub struct Settings {
    dialogs: Vec<Dialog>,
    pub(crate) command: Option<(Instance, Command)>,
    serial: u64,
    choices: Vec<Choice>,
    standard: Option<Search>,
    portable: Option<Search>,
    revision: u64,
    changed_at: HashMap<String, u64>,
    catalogs: BTreeMap<u32, Catalog>,
    download: Option<Task<(Runtime, Option<String>)>>,
    build: String,
    destination: Option<Destination>,
    queue: VecDeque<String>,
    inspection: Option<Task<(String, String, u64)>>,
    verified: HashMap<String, String>,
    confirm: Option<Removal>,
    removal: Option<Task<()>>,
    removing_plan: Option<Removal>,
    pending_write: Option<JavaWrite>,
    // 窗口关闭后仍接收回收结果，避免程序在系统移动文件中途退出。
    cleaning: Option<Task<usize>>,
}

impl Settings {
    /// 首页按此代数失效本机 Java 缓存。切换配置路径不代表磁盘上的运行时发生了变化。
    pub(crate) fn java_revision(&self) -> u64 {
        self.revision
    }

    /// 命令面板跳转复用原设置页面及维护任务，避免新建第二份空间扫描。
    pub(crate) fn open_storage(&mut self, ctx: &egui::Context, lib: &mut Library) -> Result<()> {
        self.open(ctx, lib, "", Some(Page::Launcher))?;
        if let Some(dialog) = self.dialogs.iter_mut().find(|d| d.request.is_none() && !d.closed && d.scope.is_empty()) {
            dialog.launcher_tab = 1;
            dialog.maintenance.open_storage();
        }
        Ok(())
    }

    /// 空标识对应全局设置，非空标识锁定实例。启动时的 Java 补选不占用主页面。
    pub(crate) fn page_scope(&self) -> Option<&str> {
        self.dialogs
            .iter()
            .find(|dialog| !dialog.closed && dialog.request.is_none())
            .map(|dialog| dialog.scope.as_str())
    }

    /// 更新说明和错误已在关于页显示时，不再同时弹出内容相同的底栏提示。
    pub(crate) fn showing_updates(&self) -> bool {
        self.dialogs.iter().any(|dialog| {
            !dialog.closed && dialog.request.is_none() && dialog.page == Page::About
                && dialog.about.showing_updates()
        })
    }

    /// ZIP 发布只与当前实例的一个目录有关。保留正在浏览的项目、Java 草稿及其他实例的列表。
    pub(crate) fn refresh_media(&mut self, id: &str, kind: crate::packs::Kind) {
        for dialog in &mut self.dialogs {
            if dialog.scope == id
                && let Some(tools) = &mut dialog.tools
            {
                tools.media.invalidate(kind);
            }
        }
    }

    /// 各窗口仅持有该实例的扫描缓存。无论操作成功或失败，下次进入 Mod 页都从磁盘重读。
    pub(crate) fn refresh_mods(&mut self, ctx: &egui::Context, lib: &Library, id: &str) {
        let Some(item) = lib.instance(id) else {
            return;
        };
        for dialog in &mut self.dialogs {
            if dialog.scope == id
                && let Some(tools) = &mut dialog.tools
                && let Some(list) = &mut tools.mods
            {
                list.after_change(ctx, &lib.root, item);
            }
        }
    }

    /// 更换原版或加载器后重新读取 Java 推荐版，丢弃旧组件和旧核验结果，保留该实例其他编辑。
    pub(crate) fn refresh_version(&mut self, lib: &Library, id: &str) {
        self.refresh_runtime(lib, id);
        for dialog in &mut self.dialogs {
            if dialog.scope == id
                && dialog.request.is_none()
                && let Some(tools) = &mut dialog.tools
            {
                tools.mods = None;
                tools.media.version_changed();
                tools.catalog = None;
            }
        }
    }

    /// 只有两份运行记录均不存在、且实例身份复核成功时才允许在无推荐版的状态下设置 Java。
    fn instance_requirement(lib: &Library, item: &Instance) -> Result<java::Requirement> {
        match item.content_metadata(&lib.root)? {
            Some(metadata) => game::required_java(&metadata).map(java::Requirement::Game),
            None => Ok(java::Requirement::Game(0)),
        }
    }

    /// 首次启动补齐运行记录时组件选择未变，保留当前下载来源和待发布的本地文件。
    pub(crate) fn refresh_runtime(&mut self, lib: &Library, id: &str) {
        let Some(item) = lib.instance(id) else {
            return;
        };
        for dialog in &mut self.dialogs {
            if dialog.scope != id || dialog.request.is_some() {
                continue;
            }
            if let Some(tools) = &mut dialog.tools {
                tools.components = components::Components::default();
            }
            dialog.clear_input();
            dialog.downloads = false;
            dialog.reveal = true;
            dialog.set_requirement(Self::instance_requirement(lib, item));
        }
    }

    /// 顶栏箭头在模组下载中先退回已安装列表，下一次返回才离开整个设置页。
    pub(crate) fn back(&mut self, lib: &mut Library) -> Result<()> {
        if let Some(page) = self.dialogs.iter_mut().find(|d| d.request.is_none())
            && page.back_to_mod_list()
        {
            return Ok(());
        }
        self.leave_page(lib)
    }

    /// 返回主界面或从诊断跳往另一实例时，先提交原页，写入失败就保留编辑器。
    pub(crate) fn leave_page(&mut self, lib: &mut Library) -> Result<()> {
        if let Some(index) = self.dialogs.iter().position(|d| d.request.is_none()) {
            let dialog = &mut self.dialogs[index];
            if let Err(error) = dialog.flush_page(dialog.page, lib) {
                dialog.error = format!("{error:#}");
                return Err(error);
            }
            // Java 补选和进行中的下载独立于设置页面。
            self.dialogs.remove(index);
        }
        Ok(())
    }

    /// 全局设置和实例设置共用一个主工作区。同一实例的快捷跳转保留原有草稿与栏目状态。
    pub(crate) fn open(
        &mut self,
        ctx: &egui::Context,
        lib: &mut Library,
        id: &str,
        page: Option<Page>,
    ) -> Result<()> {
        // 快捷入口只复用普通设置，启动中的 Java 补选继续独立等待回复。
        if let Some(current) = self
            .dialogs
            .iter_mut()
            .find(|d| d.request.is_none() && d.scope == id && !d.closed)
        {
            if page.is_some() {
                current.requested_page = page;
            }
            ctx.request_repaint();
            return Ok(());
        }
        // 组件损坏时只禁用依赖版本清单的 Java 操作。其余设置及实例目录仍可打开，以便玩家修复。
        let requirement = if id.is_empty() {
            Ok(java::Requirement::Game(0))
        } else {
            let instance = lib.instance(id).context("原实例已不存在。")?;
            Self::instance_requirement(lib, instance)
        };
        // 确认新目标存在后才离开原页，避免诊断中的失效链接清空正在编辑的设置。
        self.leave_page(lib)?;
        self.push(ctx, lib, id, requirement, None, page);
        Ok(())
    }

    /// 补选规则由调用方指定。新游戏安装和服务端都可能没有实例标识，不能据此猜测版本策略。
    pub fn request(
        &mut self,
        ctx: &egui::Context,
        lib: &Library,
        id: &str,
        requirement: java::Requirement,
        reply: Sender<java::Resolved>,
        job: Job,
    ) {
        if !job.cancelled() {
            // 服务端只接收本次选择，不借用同名游戏实例的配置或跨窗口自动回复。
            let scope = match requirement {
                java::Requirement::Game(_) => id,
                java::Requirement::Exact(_) => "",
            };
            self.push(ctx, lib, scope, Ok(requirement), Some(Request { reply, job }), None);
        }
    }

    fn push(
        &mut self,
        ctx: &egui::Context,
        lib: &Library,
        id: &str,
        requirement: Result<java::Requirement>,
        request: Option<Request>,
        requested_page: Option<Page>,
    ) {
        // 实例与全局从相同的游戏页进入。只有启动或安装时的 Java 补选需要直接展示运行时。
        let game = request.is_none();
        self.serial += 1;
        let mut dialog = Dialog {
            serial: self.serial,
            requested_page,
            page: if game { Page::Game } else { Page::Java },
            // 每个窗口锁定真实目录。同名目录被外部替换后，旧的异步文件结果将随窗口一起失效。
            tools: if game && !id.is_empty() {
                lib.instance(id)
                    .map(|item| Box::new(instance::Tools::new(item)))
            } else {
                None
            },
            scope: id.to_owned(),
            manual: request.is_some(),
            focus_path: request.is_some(),
            request,
            reveal: true,
            ..Dialog::default()
        };
        dialog.set_requirement(requirement);
        // 内嵌页沿用主画布的图层，只有独立窗口才参与浮层排序。
        if dialog.request.is_some() {
            // 受管版和系统版已按任务规则查过，只补充尚未探测的便携候选。
            self.start_search(ctx, lib, false);
            ctx.move_to_top(LayerId::new(Order::Middle, dialog.id()));
        }
        self.dialogs.push(dialog);
        ctx.request_repaint();
    }

    fn start_search(&mut self, ctx: &egui::Context, lib: &Library, standard: bool) {
        if self.portable.is_none() {
            self.portable = Some(Search::start(ctx, self.revision, None));
        }
        if standard && self.standard.is_none() {
            self.standard = Some(Search::start(ctx, self.revision, Some(lib.locations())));
        }
    }

    pub fn removing(&self) -> bool {
        self.removal.is_some()
    }

    /// 删除实例前核对所有仍可能读写该实例配置的窗口和任务。全局页、其他实例和只读扫描互不阻塞。
    pub fn uses_instance(&self, id: &str) -> bool {
        (!id.is_empty() && self.page_scope() == Some(id)) || self.uses_instance_in_background(id)
    }

    /// 诊断可先保存并关闭目标的普通设置，但独立补选、下载或待确认的移除仍然占用实例。
    pub(crate) fn uses_instance_in_background(&self, id: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        // 补选关闭或任务取消时不再写回。
        if self.dialogs.iter().any(|dialog| {
            !dialog.closed && dialog.scope == id && dialog.waiting()
        }) {
            return true;
        }
        // 设置窗口关闭后下载仍能完成，不能让它把路径写回已删除的实例。
        if self.download.is_some()
            && match &self.destination {
                Some(Destination::Scope(scope)) => scope.id == id,
                Some(Destination::Request { scope, .. }) => scope == id,
                None => false,
            }
        {
            return true;
        }
        // Java 移除确认包含直接指定和跟随全局的两组实例。连同写入失败后等待重试的快照一起检查。
        let affected = |plan: &Removal| {
            plan.direct
                .iter()
                .chain(&plan.inherited)
                .any(|item| item == id)
        };
        self.confirm.as_ref().is_some_and(affected)
            || self.removing_plan.as_ref().is_some_and(affected)
            || matches!(&self.pending_write, Some(JavaWrite::FinishRemoval { plan, .. }) if affected(plan))
    }

    /// 只暴露网络任务的控制句柄，不把本机 Java 扫描、校验或回收计入带宽分配。
    pub(crate) fn java_downloads(&self) -> impl Iterator<Item = &Job> + Clone {
        self.download.iter().map(|task| &task.job).chain(
            self.catalogs.values().filter_map(|catalog| catalog.loading.as_ref().map(|task| &task.job))
        )
    }

    /// 下载页和体检共用同一份分页清单，去重之后才为真正发出的请求分配带宽。
    fn load_catalog(&mut self, app: &Launcher, major: u32, refresh: bool) {
        if self.catalogs.get(&major).is_some_and(|catalog| {
            catalog.loading.is_some() || (!refresh && (catalog.loaded || !catalog.error.is_empty()))
        }) {
            return;
        }
        let job = app.download_job("正在获取 Java 版本", self);
        let catalog = self.catalogs.entry(major).or_default();
        catalog.error.clear();
        catalog.loading = Some(Task::spawn(job, move |job| java::releases(major, job)));
    }

    /// 主程序退出前需要等写盘和偏好回写完成。查找及清单任务没有持久化副作用，可直接取消。
    pub fn active(&self) -> bool {
        self.download.is_some() || self.removing() || self.cleaning.is_some()
    }

    /// 遍历所有实例工作区，当前最上方可能是另一个实例的 Java 补选窗口。
    pub(crate) fn pending_blocks(&self) -> bool {
        self.dialogs.iter().any(|dialog| {
            !dialog.closed && dialog.tools.as_ref().is_some_and(|tools| tools.pending_blocks())
        })
    }

    /// 退出前尝试提交所有窗口。各窗口独立处理，无效草稿不覆盖上次保存的值。
    pub fn flush(&mut self, lib: &mut Library) -> Result<()> {
        self.flush_scopes(lib, None)
    }

    /// 启动只读取全局和当前实例。其他实例可以继续编辑未填完整的变量或命令。
    pub fn flush_for_launch(&mut self, lib: &mut Library, id: &str) -> Result<()> {
        self.flush_scopes(lib, Some(id))
    }

    fn flush_scopes(&mut self, lib: &mut Library, target: Option<&str>) -> Result<()> {
        let mut result = Ok(());
        // 先保存全局，使实例变量校验和启动时合并使用同一份最新的全局值。
        for global in [true, false] {
            for dialog in self.dialogs.iter_mut().filter(|dialog| {
                dialog.request.is_none()
                    && dialog.scope.is_empty() == global
                    && (global || target.is_none_or(|id| id == dialog.scope))
            }) {
                let note = if target.is_none() {
                    notes::flush(dialog, lib)
                } else {
                    Ok(())
                };
                // 从其他入口启动游戏或退出启动器，同样检查未写入的配置编辑。
                if let Err(error) = note
                    .and_then(|_| dialog.tools.as_ref().map_or(Ok(()),|tools|tools.guard_config()))
                    .and(game_ui::flush(dialog, lib))
                    .and(jvm::flush(dialog, lib))
                {
                    dialog.error = format!("{error:#}");
                    result = result.and(Err(error));
                }
            }
        }
        result
    }

    pub fn cancel(&mut self) {
        for job in self.java_downloads() {
            job.cancel();
        }
        // 关闭等待期间必须释放 Java 补选通道，但退出保护或更新仍可能失败并撤销关窗。
        // 先保留编辑中的世界，真正退出时由窗口析构统一释放，避免中途返回后只剩空白页。
        self.dialogs.retain(|dialog| {
            dialog.request.is_none() && dialog.tools.as_ref().is_some_and(|tools| tools.pending_blocks())
        });
        self.confirm = None;
        self.cancel_search();
        self.catalogs.clear();
    }

    pub fn hint(&self) -> String {
        if let Some(task) = &self.download {
            let state = task.job.snapshot();
            // 未知总量时只显示阶段。超大文件计算百分比也不能溢出。
            let percent = state
                .done
                .saturating_mul(100)
                .checked_div(state.total)
                .map(|p| format!("  {p}%"))
                .unwrap_or_default();
            let phase = if task.job.cancelled() {
                "正在取消"
            } else {
                &state.phase
            };
            return format!("Java {} · {phase}{percent}", self.build);
        }
        if let Some(plan) = &self.removing_plan {
            return format!("正在移除 Java {}", plan.id);
        }
        tr("全局设置").to_owned()
    }

    fn cancel_search(&mut self) {
        self.standard = None;
        self.portable = None;
        self.inspection = None;
        self.queue.clear();
        self.verified.clear();
        self.choices.clear();
    }

    fn refresh(&mut self, ctx: &egui::Context, lib: &Library) {
        self.cancel_search();
        // 手动重扫使首页缓存失效，但不虚构路径变更；current 仍只淘汰被替换或移除的入口。
        self.revision += 1;
        self.start_search(ctx, lib, true);
    }

    fn checking_paths(&self) -> bool {
        self.standard.as_ref().is_some_and(Search::running)
    }

    fn scanning(&self) -> bool {
        self.checking_paths() || self.portable.as_ref().is_some_and(Search::running)
    }

    fn current(&self, path: &Path, started: u64) -> bool {
        self.changed_at
            .get(&java::path_key(path))
            .is_none_or(|revision| *revision <= started)
            && !self
                .removing_plan
                .as_ref()
                .is_some_and(|p| java::references(path, &p.entry))
    }

    fn changed(&mut self, path: &Path) {
        self.revision += 1;
        let key = java::path_key(path);
        self.choices.retain(|item| item.key != key);
        self.changed_at.insert(key, self.revision);
        // 安装或移除成功后即使维护页不可见，也立即取消基于旧路径和凭据的体检。
        for dialog in &mut self.dialogs {
            dialog.maintenance.sync_java(self.revision);
        }
    }

    fn insert_runtime(&mut self, runtime: Runtime, lib: &Library) {
        let choice = Choice::new(runtime);
        if let Some(index) = self.choices.iter().position(|item| item.key == choice.key) {
            // 不允许只读 release 覆盖已实际执行得到的版本。真实探测可替换先前的便携候选。
            if !self.choices[index].runtime.portable || choice.runtime.portable {
                return;
            }
            self.choices.remove(index);
        }
        if let Some(id) = &choice.managed
            && lib.known(id)
            && !self.verified.contains_key(id)
            && !self.queue.contains(id)
        {
            self.queue.push_back(id.clone());
        }
        self.choices.push(choice);
        self.choices.sort_by(|a, b| {
            b.version
                .cmp(&a.version)
                .then_with(|| b.build.cmp(&a.build))
                .then_with(|| a.key.cmp(&b.key))
        });
    }

    fn poll_search(&mut self, ctx: &egui::Context, lib: &Library) -> Result<()> {
        // 先读取结束通知，再排空本代结果。末项和完成通知即使同帧到达也不会漏掉。
        let mut found = Vec::new();
        let mut status = Ok(());
        for search in [&mut self.standard, &mut self.portable]
            .into_iter()
            .flatten()
        {
            let finished = Task::take(&mut search.task);
            found.extend(
                search
                    .found
                    .try_iter()
                    .map(|entry| (search.revision, entry)),
            );
            if let Some(result) = finished {
                // 单个来源失败也必须保留已经收到的候选，另一个来源仍能继续工作。
                status = status.and(result);
            }
        }
        for (revision, runtime) in found {
            if self.current(&runtime.path, revision) {
                self.insert_runtime(runtime, lib);
            }
        }

        // 每次只读一份整树摘要。未登记、不匹配或无法读取的安装不能获得回收入口。
        if let Some(result) = Task::take(&mut self.inspection) {
            match result {
                Ok((id, receipt, revision))
                    if java::managed_path(&id)
                        .is_some_and(|path| self.current(&path, revision))
                        && lib.removal(&id, &receipt).is_some() =>
                {
                    self.verified.insert(id, receipt);
                }
                Ok(_) => {}
                Err(error) => eprintln!("Java 安装凭据核验失败，{error:#}"),
            }
        }
        if self.inspection.is_none()
            && !self.removing()
            && let Some(id) = self.queue.pop_front()
        {
            // 核验期间若同一路径被移除、重新安装或替换，旧结果不能为新目录开放回收按钮。
            let revision = self.revision;
            self.inspection = Some(Task::start(ctx, "正在核验 Java 来源", move |job| {
                let receipt = java::installation_receipt(&id, job)?;
                Ok((id, receipt, revision))
            }));
        }
        status
    }

    /// 玩家重新选择、修改路径或恢复继承的意图，比早先发起的后台下载优先。
    fn retain_current_choice(&mut self, dialog: &mut Dialog) {
        dialog.manual_choice = true;
        let same = match &self.destination {
            Some(Destination::Scope(scope)) => {
                scope.id == dialog.scope && (dialog.request.is_none() || !scope.id.is_empty())
            }
            Some(Destination::Request { serial, scope }) => {
                *serial == dialog.serial || (!scope.is_empty() && scope == &dialog.scope)
            }
            None => false,
        };
        if same {
            self.destination = None;
        }
    }

    /// 路径输入与文件选择只看实测结果。点击便携候选时还要锁定玩家看到的主版本。
    fn verify(
        &mut self,
        ctx: &egui::Context,
        dialog: &mut Dialog,
        path: PathBuf,
        advertised_major: Option<u32>,
    ) {
        let Some(requirement) = dialog.requirement else { return };
        self.retain_current_choice(dialog);
        dialog.error.clear();
        dialog.verify_revision = self.revision;
        dialog.verify = Some(Task::start(ctx, "正在检查所选 Java", move |job| {
            let runtime = java::probe(&path, job)?;
            // release 只用于列出候选。核对的是玩家点击的便携版本，不是游戏推荐版。
            ensure!(
                advertised_major.is_none_or(|major| major == runtime.major),
                "{}", tr("便携 Java 的实际主版本与列表不符，请重新查找。")
            );
            // 所有入口共用实际运行规则。游戏推荐版不是下限，只有服务端会因指定主版本不同而拒绝。
            if !requirement.accepts(&runtime) {
                if let java::Requirement::Exact(major) = requirement
                    && runtime.major != major
                {
                    if crate::locale::english() {
                        anyhow::bail!("The server requires Java {major}.");
                    }
                    anyhow::bail!("服务端需要 Java {major}。");
                }
                // 路径已通过真实探测，剩余的基础条件与本机列表的禁用原因保持一致。
                let reason = if runtime.major < java::MIN_MAJOR {
                    tr("需要 Java 8 或更高版本")
                } else {
                    tr("处理器架构不匹配")
                };
                anyhow::bail!("{reason}");
            }
            Ok(runtime)
        }));
    }

    fn choose(
        &mut self,
        dialog: &mut Dialog,
        lib: &mut Library,
        runtime: Option<Runtime>,
    ) -> Result<()> {
        self.retain_current_choice(dialog);
        dialog.verify = None;
        if dialog.request.is_some() {
            ensure!(
                dialog.waiting() && !self.removing(),
                "当前补选已结束或 Java 正在移除。"
            );
            // 补选后任务仍可能失败、取消或改在副本中执行，交给任务成功后再写入偏好。
            dialog.respond(runtime.context("需要选择对应的 Java 运行环境。")?, true);
        } else {
            // 普通设置直接保存，传入空值即恢复全局自动匹配或实例继承。
            self.finish_java_write(lib)?;
            lib.set_java(&dialog.scope, runtime.as_ref().map(|selected| selected.path.as_path()))?;
        }
        dialog.clear_input();
        dialog.reveal = true;
        Ok(())
    }

    fn start_install(&mut self, app: &Launcher, dialog: &mut Dialog, release: Release) {
        let Some(requirement) = dialog.requirement else { return };
        // 游戏补选与普通设置都允许切换主版本。构建仍须来自当前目录，服务端仍要求精确版本。
        if self.active()
            || release.major != dialog.major
            || !requirement.accepts_major(release.major)
        {
            return;
        }
        dialog.clear_input();
        dialog.downloads = false;
        dialog.manual_choice = false;
        self.build = release.id();
        self.destination = Some(if dialog.request.is_some() {
            Destination::Request {
                serial: dialog.serial,
                scope: dialog.scope.clone(),
            }
        } else {
            // 即使玩家随后关闭设置，写回也只能使用下载开始时的身份和偏好。
            Destination::Scope(crate::library::JavaScope::capture(&app.lib, &dialog.scope))
        });
        // 无论来自全局、实例还是启动补选，都在同一套网络预算下安装指定构建。
        let job = app.download_job("正在准备", self);
        self.download = Some(Task::spawn(job, move |job| java::install(&release, job)));
    }

    /// 任何新的安装或回收之前都要先收尾上一笔，以免覆盖仍待恢复的回收记录。失败后不重复移动文件。
    fn finish_java_write(&mut self, lib: &mut Library) -> Result<()> {
        match &self.pending_write {
            Some(JavaWrite::Register { receipt, id }) => {
                lib.register(receipt.clone(), id.clone())
                    .context("Java 已安装，但无法保存来源凭据。请检查数据目录后刷新本机列表。")?;
                // 重新登记成功后仍要读取整树摘要，不能凭本次写入直接开放回收。
                if (self.standard.is_some() || self.portable.is_some()) && !self.queue.contains(id)
                {
                    self.queue.push_back(id.clone());
                }
            }
            Some(JavaWrite::FinishRemoval { moved, .. }) => {
                lib.finish_removal(*moved)
                    .context("无法写入 Java 回收状态，请检查数据目录后刷新本机列表。")?;
            }
            None => return Ok(()),
        }
        self.pending_write = None;
        Ok(())
    }

    fn poll_install(&mut self, lib: &mut Library) -> Result<()> {
        let cancelled = self
            .download
            .as_ref()
            .is_some_and(|task| task.job.cancelled());
        let Some(result) = Task::take(&mut self.download) else {
            return Ok(());
        };
        let destination = self.destination.take();
        if cancelled {
            return Ok(());
        }
        let (java, receipt) = result.with_context(|| format!("Java {} 安装失败。", self.build))?;
        let id = java
            .managed_id()
            .context("已安装的 Java 入口不属于启动器。")?;
        ensure!(id == self.build, "已发布的 Java 构建不符。");
        self.changed(&java.path);
        self.verified.remove(&id);
        // 保存凭据失败时不会显示回收入口，但已通过真实探测的 Java 仍可使用。
        self.pending_write = receipt.map(|receipt| JavaWrite::Register { receipt, id });
        let mut status = self.finish_java_write(lib);
        self.insert_runtime(java.clone(), lib);
        if let Some(Destination::Scope(scope)) = &destination {
            // 安装期间某个实例可能已经不存在。单个实例写回失败不得阻断其他等待中的启动任务。
            status = status.and(scope.save(lib, &java.path));
        }
        for dialog in &mut self.dialogs {
            if matches!(&destination, Some(Destination::Scope(scope)) if scope.id == dialog.scope) {
                dialog.reveal = true;
            }
            // 先确认请求仍在等待，且玩家没有改选其他路径；按窗口规则核验已安装的实际运行时。
            let Some(requirement) = dialog.requirement else { continue };
            if !dialog.waiting()
                || dialog.manual_choice
                || dialog.verify.is_some()
                || dialog.picker.is_some()
                || !dialog.path.is_empty()
                || !requirement.accepts(&java)
            {
                continue;
            }
            // 本窗口明确选择的构建不必等于游戏推荐版。其他窗口只在恰好装好推荐版时
            // 才能自动回复已有实例，不能替玩家选择其他主版本，也不能串用未绑定实例的请求。
            let requested = matches!(&destination, Some(Destination::Request { serial, .. }) if *serial == dialog.serial);
            if !requested && (dialog.scope.is_empty() || java.major != requirement.major()) {
                continue;
            }
            // 仅发起下载的窗口算主动补选，其他等待者不得把临时命中写成独立偏好。
            dialog.respond(java.clone(), requested);
        }
        status
    }

    fn poll_removal(&mut self, lib: &mut Library) -> Result<()> {
        let Some(result) = Task::take(&mut self.removal) else {
            return Ok(());
        };
        let plan = self
            .removing_plan
            .take()
            .context("缺少正在回收的 Java 快照。")?;
        self.verified.remove(&plan.id);
        if result.is_ok() {
            self.changed(&plan.entry);
        } else {
            self.queue.push_back(plan.id.clone());
        }
        // 即使移动失败也要清理待处理标记，只有成功移动才恢复仍指向该安装的偏好。
        self.pending_write = Some(JavaWrite::FinishRemoval {
            moved: result.is_ok(),
            plan,
        });
        self.finish_java_write(lib).and(result)
    }

    fn poll_dialog(
        &mut self,
        ctx: &egui::Context,
        lib: &mut Library,
        dialog: &mut Dialog,
    ) -> Result<()> {
        game_ui::poll_file(dialog, lib)?;
        if let Some(result) = Task::take(&mut dialog.picker)
            && let Some(file) = result?
        {
            dialog.path = file.display().to_string();
            // 用户直接指定程序，没有便携列表声明的主版本，按窗口规则核验真实 JVM。
            self.verify(ctx, dialog, file, None);
        }
        if let Some(result) = Task::take(&mut dialog.directory)
            && let Some(path) = result?
        {
            let mut options = lib.options();
            options.directory = if dirs::download_dir()
                .is_some_and(|d| java::path_key(&d) == java::path_key(&path))
            {
                PathBuf::new()
            } else {
                path
            };
            lib.set_options(&options)?;
            if dialog.page == Page::Folders {
                dialog.error.clear();
            }
        }
        if let Some(result) = Task::take(&mut dialog.verify) {
            let runtime = result?;
            ensure!(
                self.current(&runtime.path, dialog.verify_revision),
                "该 Java 已移除或发生变化，请重新选择。"
            );
            let path = runtime.path.clone();
            // 系统软件可能在设置窗口打开期间原地升级。用户重新指定同一路径后的实测结果优先于旧扫描。
            let key = java::path_key(&path);
            if self
                .choices
                .iter()
                .any(|item| item.key == key && !item.runtime.portable && item.runtime != runtime)
            {
                self.changed(&path);
                if let Some(id) = runtime.managed_id() {
                    self.verified.remove(&id);
                }
            }
            self.insert_runtime(runtime.clone(), lib);
            self.choose(dialog, lib, Some(runtime))?;
        }
        Ok(())
    }

    /// 每帧先接收后台结果，再逐窗展示。在最后一个选择器关闭后停止本机搜索，保留在途下载及回收。
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        app: &mut Launcher,
        busy: bool,
        mut workspace: Option<(&mut egui::Ui, egui::Rect)>,
    ) -> Result<()> {
        let had_page = self.page_scope().is_some();
        self.dialogs.retain(|d| {
            !d.closed
                && (d.scope.is_empty()
                    || app.lib.instance(&d.scope).is_some_and(|item| {
                        d.tools.as_ref().is_none_or(|tools| tools.targets(item))
                    }))
                && (d.request.is_none() || d.waiting())
        });
        // 外部移走或替换目录后立即重排主页面，禁止向同名的新实例写入旧草稿。
        if had_page && self.page_scope().is_none() {
            ctx.request_discard("实例设置目标已变更");
        }
        if let Some(result) = Task::take(&mut self.cleaning) {
            for dialog in &mut self.dialogs {
                dialog.maintenance.finished(result.as_ref().ok().copied());
            }
            result?;
        }
        for catalog in self.catalogs.values_mut() {
            catalog.poll();
        }
        // 后台错误统一留到本帧末尾上报，避免失败帧漏绘整个窗口或吞掉同帧键盘输入。
        let mut status = self
            .poll_removal(&mut app.lib)
            .and(self.poll_install(&mut app.lib));
        if !self.dialogs.is_empty() {
            status = status.and(self.poll_search(ctx, &mut app.lib));
        }

        // 渲染时将窗口列表暂时取出，避免跨窗口共享同一草稿或因一个窗口操作失败丢失其他请求。
        let mut dialogs = std::mem::take(&mut self.dialogs);
        let busy = busy || dialogs.iter().any(Dialog::waiting);
        for (index, dialog) in dialogs.iter_mut().enumerate() {
            if dialog.closed {
                continue;
            }
            if self.active() {
                dialog.downloads = false;
            }
            if let Err(error) = self.poll_dialog(ctx, &mut app.lib, dialog) {
                eprintln!("设置操作失败，{error:#}");
                dialog.error = format!("{error:#}");
            }
            if !dialog.closed {
                let previous = dialog.page;
                // 先记住原页再执行快捷跳转。保存失败时依旧停留在出错的编辑器上。
                if let Some(page) = dialog.requested_page.take() {
                    dialog.page = page;
                    if previous != page {
                        dialog.error.clear();
                    }
                    if page == Page::Game
                        && let Some(editor) = dialog.game.as_mut()
                    {
                        editor.show_general();
                    }
                    if page == Page::Java {
                        dialog.downloads = false;
                        dialog.reveal = true;
                    }
                }
                // 点击入口的当帧仍属于来源页。等主窗口分配好内容区后再绘制，避免两页重叠。
                if dialog.request.is_none() {
                    if let Some((ui, area)) = workspace.take() {
                        self.settings_page(ui, area, app, dialog, busy);
                        // 同帧取走临时请求。页面已关闭、切换目标或已有其他操作时不把请求留到下一帧。
                        if let Some((item, world)) = saves::ServerWorld::take(ctx)
                            && !dialog.closed && dialog.page == Page::Worlds
                            && dialog.scope == item.id && self.command.is_none()
                        {
                            self.command = Some((item, Command::HostWorld(world)));
                        }
                    }
                } else {
                    self.java_window(ctx, app, dialog, index, busy);
                }
                // Esc、关闭按钮及切换页签都可能跳过编辑器的失焦事件，离开前需要主动提交。
                if (dialog.closed || dialog.page != previous)
                    && let Err(error) = dialog.flush_page(previous, &mut app.lib)
                {
                    dialog.closed = false;
                    dialog.page = previous;
                    dialog.error = format!("{error:#}");
                    ctx.request_repaint();
                    status = status.and(Err(error));
                }
                // 侧栏和首页快捷方式都可能切换页面。确认离页成功后再释放旧页的图片。
                if dialog.page != previous
                    && let Some(tools) = &mut dialog.tools
                {
                    tools.media.leave(previous);
                    tools.enter(dialog.page);
                }
            }
        }
        dialogs.retain(|dialog| !dialog.closed);
        self.dialogs = dialogs;
        if self.dialogs.is_empty() {
            self.cancel_search();
            // 搜索和人工核验都已释放，旧任务无法再投递结果，路径修订记录可以安全丢弃。
            self.changed_at.clear();
            self.confirm = None;
        }
        status.and(self.confirm_removal(ctx, &mut app.lib, busy))
    }
}
