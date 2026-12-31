//! 原生桌面上的交互和任务协调。页面只决定本次选择，后台线程不读取可变的界面状态。
mod article;
mod alerts;
mod browser;
mod cover;
mod create;
mod diagnose;
mod running;
mod lobby;
mod dialogs;
mod export;
mod home;
mod palette;
mod pack_check;
mod history;
mod install_cart;
mod installed;
mod mod_doctor;
mod instances;
mod loaders;
mod optifine;
pub(crate) use optifine::OptiFinePicker;
mod login;
mod mods;
mod preflight;
mod update_review;
mod progress;
mod tasks;
mod trial;
mod downloads;
pub(crate) use downloads::MAX_DOWNLOAD_RATE;
mod wardrobe;
mod window;

use crate::{
    account::{self, Account, AuthEvent, Method, Player},
    design::*,
    game, java,
    job::{Job, Task},
    library::{self, Instance, Library},
    packs::{self, Kind, Source},
    settings::Settings,
};
use anyhow::{Context as _, Result, ensure};
use egui::*;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant},
};

pub(crate) use browser::Browser;
use alerts::Alert;
pub(crate) use mods::ModCatalog;
use login::{Login, Sessions};
use tasks::{Confirmation, GameRequest, Hooks, Play, Prompt, Transfer};
pub(crate) use tasks::ServerJava;
// 实例侧栏和独立窗口共用相同的日志与模组管理组件，各自保留筛选和滚动位置。
pub(crate) use installed::List as ModList;
pub(crate) use installed::checkbox;
pub(crate) use instances::LogView;

/// 游戏启动和运行期间只允许新增文件。其他写入任务仍独占目标实例。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum InstanceAccess {
    Editable,
    AddOnly,
    ReadOnly,
}

impl InstanceAccess {
    pub(crate) fn can_add(self) -> bool {
        self != Self::ReadOnly
    }

    pub(crate) fn busy(self) -> bool {
        self != Self::Editable
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug, Hash)]
enum Page {
    Library,
    // 服务端拥有自己的管理列表，切换这页不会改变当前游戏实例。
    Servers,
    // 公网联机独占主画布。离开此页不销毁当前会话。
    Rooms,
    Vanilla,
    Packs(Source),
    // None 为本地模组列表，Some 为对应下载目录。
    Mods(Option<Source>),
}

#[derive(Default)]
struct Catalog {
    items: Vec<Value>,
    cached: Option<create::VersionRows>,
    // 与本轮刷新绑定的本地快照。切换下载源时连同旧请求一起替换，避免迟到的结果串入新目录。
    snapshot: Option<Receiver<Vec<Value>>>,
    request: Option<Task<Vec<Value>>>,
    // 仅用于键盘定位，安装目标始终由创建面板持有。
    selected: String,
    // 窄屏选择版本后才显示创建面板。返回列表不清空正在编辑的名称和构建。
    editing: bool,
    // 顺序与版本目录顶部的四个分组一致。仅控制展示，不改变用户选中版本的实际标识。
    channel: usize,
    filter: String,
    error: String,
    reset_scroll: bool,
}

pub struct Launcher {
    ctx: Context,
    pub(crate) lib: Library,
    page: Page,
    current: String,
    filter: String,
    sidebar: home::Sidebar,
    covers: cover::Covers,
    catalog: Catalog,
    sources: HashMap<Source, Browser>,
    // 收藏跨来源共享，搜索和快速启动各自持有短生命周期的只读查询。
    favorites: packs::favorites::Shelf,
    palette: Option<palette::Palette>,
    // 选择框独占本轮版本查询。关闭时直接丢弃，不能影响已开始的下载任务。
    loader_picker: Option<loaders::Picker>,
    login: Option<Login>,
    sessions: Sessions,
    // 账号中心覆盖当前工作区，返回时保留原页面、搜索词、滚动位置和任务。
    wardrobe: wardrobe::Wardrobe,
    // 只有登录界面独占授权流程。获得身份后，每个实例分别持有进程任务和内存输出。
    authorizing: Option<Play>,
    runs: HashMap<String, Play>,
    // 是否随最后一个游戏退出按真实进程结束时刻确定，不按各自备份任务的完成顺序确定。
    auto_exit: tasks::AutoExit,
    // 并行运行的游戏可独立退出。按完成顺序展示诊断，保留每次崩溃的实例身份。
    diagnoses: VecDeque<diagnose::Report>,
    // 关闭诊断不等于放弃排查，随对应控制台保留到该实例下次启动。
    saved_reports: HashMap<String, diagnose::Report>,
    // 手动现场采集、故障历史和脱敏导出共用独立弹层，始终绑定用户发起请求时的实例。
    diagnostic_panel: Option<diagnose::Panel>,
    review: Option<update_review::Review>,
    checks: VecDeque<preflight::Question>,
    running_open: bool,
    downloads: downloads::Queue,
    consoles: HashMap<String, game::Console>,
    log_view: Option<instances::LogView>,
    remove: Option<instances::Removal>,
    // 休眠确认只绑定点击时的目标，切换列表后也不会误压缩其它实例。
    sleep_request: Option<Instance>,
    // 导出对话框只持有本次实例和表单草稿，确认保存位置后才会启动后台任务。
    export: Option<export::Draft>,
    // 文件操作绑定发起时的实例，避免切换选中项后误覆盖其他存档。
    history: Option<history::Dialog>,
    // 历史弹窗只负责展示；主程序持续持有已确认的固定、取消固定和回收操作。
    history_change: Option<Task<history::Change>>,
    doctor: Option<mod_doctor::Dialog>,
    // 确认差异前只保留临时目录，取消不会碰到已安装实例。
    upgrade: Option<Box<library::history::upgrade::Plan>>,
    mods: Option<mods::Workspace>,
    // 本次会话按实例、游戏版本、加载器和类别保留草稿，两个下载来源共用同一份选择。
    carts: HashMap<install_cart::CartKey, install_cart::Cart>,
    // 记录点击时的完整范围，归还设置管理器后提交，不从届时的页面推断目标。
    pending_cart: Option<install_cart::CartKey>,
    minimized_for_games: bool,
    // 与玩家手动最小化分开跟踪，只有启动器自己隐藏的窗口才需要在进程结束后重新显示。
    hidden_for_games: bool,
    transfer: Option<Transfer>,
    // 服务端与文件任务跟随启动器，关掉全局设置后仍可接收退出和发布结果。
    pub(crate) updater: crate::settings::online::Updater,
    pub(crate) studio: crate::settings::studio::Studio,
    lobby: lobby::Lobby,
    settings: Settings,
    hooks: Hooks,
    events: Receiver<Prompt>,
    manual: VecDeque<packs::Manual>,
    // 在线 ZIP 的首次确认发生在下载之前，内容确认只在取得并验证清单后出现。
    before_download: Option<(packs::Project, packs::Release)>,
    preview: Option<Confirmation>,
    rename: Option<dialogs::Rename>,
    // 临时启动没有配置写入入口。实例被替换时，连同未完成的 Java 探测一起丢弃。
    trial: Option<trial::Draft>,
    warnings: VecDeque<String>,
    // 同帧完成的任务分别入队，成功回执与错误提示共用独立于下载行的展示区。
    alerts: alerts::Queue,
    closing: bool,
    draft_exit: dialogs::DraftExit,
    profile: Option<Instant>,
}

impl Launcher {
    pub fn new(ctx: Context, lib: Library, profile: Option<Instant>) -> Self {
        let updater = crate::settings::online::Updater::new(&ctx, &lib);
        let downloads = downloads::Queue::open(&lib.root);
        let studio = crate::settings::studio::Studio::new(&ctx, &lib);
        let current = lib.default_instance_id().to_owned();
        let wardrobe = wardrobe::Wardrobe::new(&ctx, &lib.root);
        let login = lib.accounts.is_empty().then(Login::default);
        let (send, events) = mpsc::channel();
        let hooks = Hooks {
            send,
            ctx: ctx.clone(),
        };
        // 首页只需要实例和用户信息。版本索引及内容快照等到首次进入对应栏目时再加载。
        Self {
            ctx,
            lib,
            page: Page::Library,
            current,
            filter: String::new(),
            sidebar: home::Sidebar {
                reveal: true,
                ..Default::default()
            },
            covers: cover::Covers::default(),
            catalog: Catalog::default(),
            sources: HashMap::new(),
            favorites: Default::default(),
            palette: None,
            loader_picker: None,
            login,
            sessions: Sessions::default(),
            wardrobe,
            authorizing: None,
            runs: HashMap::new(),
            auto_exit: Default::default(),
            diagnoses: VecDeque::new(),
            saved_reports: HashMap::new(),
            diagnostic_panel: None,
            review: None,
            checks: VecDeque::new(),
            running_open: false,
            downloads,
            consoles: HashMap::new(),
            log_view: None,
            remove: None,
            sleep_request: None,
            export: None,
            history: None,
            history_change: None,
            doctor: None,
            upgrade: None,
            mods: None,
            carts: HashMap::new(),
            pending_cart: None,
            minimized_for_games: false,
            hidden_for_games: false,
            transfer: None,
            studio,
            lobby: lobby::Lobby::default(),
            updater,
            settings: Settings::default(),
            hooks,
            events,
            manual: VecDeque::new(),
            before_download: None,
            preview: None,
            rename: None,
            trial: None,
            warnings: VecDeque::new(),
            alerts: alerts::Queue::default(),
            closing: false,
            draft_exit: dialogs::DraftExit::Idle,
            profile,
        }
    }

    fn warn(&mut self, err: impl std::fmt::Display) {
        // 弹窗只取最外层的操作说明。完整错误链仅输出到日志，避免显示系统路径和底层诊断。
        let detail = err.to_string();
        if detail == "任务已取消。" || self.closing {
            return;
        }
        eprintln!("KoLauncher，{err:#}");
        if self.warnings.back() != Some(&detail) {
            self.warnings.push_back(detail);
        }
    }

    fn report<T>(&mut self, result: Result<T>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(e) => {
                self.warn(e);
                None
            }
        }
    }

    fn leave_transfer(&mut self) {
        if let Some(transfer) = &mut self.transfer {
            transfer.follow = false;
        }
    }

    fn switch(&mut self, page: Page) {
        // 离页只停止可重新创建的查询，不能中断安装、修复、Java 下载或手动匹配。
        if page == self.page {
            return;
        }
        self.leave_transfer();
        if let Page::Packs(old) = self.page
            && let Some(source) = self.sources.get_mut(&old)
        {
            source.leave();
        }
        if matches!(self.page, Page::Mods(_)) && !matches!(page, Page::Mods(_)) {
            self.mods = None;
        }
        // 实例库与添加实例可能使用不同栏宽，切页当帧重排以保护新页面工具栏。
        let width = self.ctx.content_rect().width();
        if self.compact_index(page, width) != self.compact_index(self.page, width)
            || matches!(page, Page::Servers | Page::Rooms)
            || matches!(self.page, Page::Servers | Page::Rooms)
            // 角色首页没有常驻侧栏，进出时连同标题栏一起重新排版，不能复用上页的点击区。
            || (self.lib.activity().look.home == theme::HomeLayout::Character
                && (page == Page::Library || self.page == Page::Library))
        {
            // 服务端列表独占左侧区域，切换时不能残留旧实例索引的命中区域。
            self.ctx.request_discard("更新工作区侧栏");
        }
        // 合并到正文的创建面板不再是模态窗口，离开时释放它独有的查询与草稿。
        if self.page == Page::Vanilla {
            self.loader_picker = None;
            self.catalog.editing = false;
        }
        self.page = page;
        match page {
            Page::Library => {
                // 从模组或下载页回来时保留实例索引和筛选位置。
                self.sidebar.reveal = true;
            }
            // 回到服务端时保留运行中的进程、控制台和未完成的创建任务。
            Page::Servers => self.studio.reveal_server(),
            Page::Rooms => (),
            Page::Vanilla => {
                // 首次浏览游戏时后台刷新加载器索引，离线时仍可使用内置快照。
                game::catalog::warm(&self.lib.root, &self.ctx);
                // 重新进入版本页时保留分组和缓存，搜索条件只在当前页面内生效。
                self.catalog.filter.clear();
                self.catalog.selected.clear();
                self.catalog.reset_scroll = true;
                if self.catalog.items.is_empty() && self.catalog.request.is_none() {
                    self.fetch()
                }
            }
            Page::Mods(source) => self.load_mod_source(source),
            Page::Packs(source) => {
                // 每个来源首次进入时由自己的目录适配器加载。返回已浏览的页面时复用原有位置。
                let browser = self
                    .sources
                    .entry(source)
                    .or_insert_with(|| Browser::new(source));
                if !browser.loaded() {
                    browser.fetch(&self.ctx, &self.lib)
                }
            }
        }
        self.ctx.request_repaint();
    }

    fn fetch(&mut self) {
        let root = self.lib.root.clone();
        let mirror = self.lib.download_sources().mirror(game::DownloadKind::Manifest);
        self.catalog.error.clear();
        // 首次进入时将读盘、解压内置目录和解析 JSON 一起移出切页帧。已有清单时原地刷新。
        let (send, receive) = mpsc::channel();
        let first = self.catalog.items.is_empty();
        let prepare_editor = self.page == Page::Vanilla;
        self.catalog.snapshot = first.then_some(receive);
        let wake = self.ctx.clone();
        self.catalog.request = Some(Task::start(&self.ctx, "获取版本列表", move |job| {
            if first {
                job.check()?;
                match game::local_versions(&root) {
                    Ok(items) => {
                        // 宽屏首行会自动打开加载器面板。让后台等待共享索引就绪，避免界面线程卡在首次解压锁上。
                        if prepare_editor {
                            game::catalog::revision();
                        }
                        // 立即唤醒界面，离线浏览不必等待网络超时。接收端已换源时停止旧任务。
                        ensure!(send.send(items).is_ok(), "已切换游戏版本目录。");
                        wake.request_repaint();
                    }
                    // 本地快照不可用时仍可通过所选下载源恢复版本清单。
                    Err(error) => eprintln!("无法读取本地游戏目录，{error:#}"),
                }
            }
            job.check()?;
            game::versions(&root, mirror, job)
        }));
    }

    fn select_instance(&mut self, id: &str) {
        // 创建、重命名和启动等操作产生的新目标优先于尚未写入的列表选择。
        self.sidebar.pending_selection = None;
        self.current = id.to_owned();
        // 只有明确选择时才记住实例，单纯输入筛选文字不会改变默认启动目标。
        let result = self.lib.set_last(id);
        self.report(result);
    }

    /// 浏览实例时合并短时间内的多次选择，避免原子写入和磁盘同步阻塞切换首帧。
    fn flush_selection(&mut self, ctx: &Context) -> Result<()> {
        let Some((id, due)) = &self.sidebar.pending_selection else {
            return Ok(());
        };
        // 退出前必须完成最后一次选择。等待期间即使没有其他动画也会按时唤醒。
        let remaining = due.saturating_duration_since(Instant::now());
        if !ctx.input(|input| input.viewport().close_requested()) {
            if !remaining.is_zero() {
                ctx.request_repaint_after(remaining);
                return Ok(());
            }
            // 场景切换可能被衣柜交接暂停或被再次选择打断。等真正落定后再同步刷盘，不用固定时间猜测。
            if self.sidebar.backdrop.changing() {
                ctx.request_repaint();
                return Ok(());
            }
        }
        // 实例已移除、重命名或由其他动作接管时，不把过时标识写回配置。
        let save = *id == self.current && self.lib.instance(id).is_some() && id != self.lib.last();
        self.sidebar.pending_selection = None;
        if save {
            self.lib.set_last(&self.current)?;
        }
        Ok(())
    }

    fn instances_changed(&mut self) {
        // 目录身份变化后立即释放旧诊断计划；重新读取本轮所选实例的多人快速进入能力。
        self.saved_reports.retain(|id, report| self.lib.instance(id) == Some(&report.item));
        self.lobby.invalidate_joinable();
        // 保留仍然有效的选择和搜索。只剩一个实例时清空旧条件，确保唯一的实例可见。
        if self.lib.instances.len() <= 1 {
            self.filter.clear();
        }
        let missing = self.lib.instance(&self.current).is_none();
        let mut invalidated = missing && !self.current.is_empty();
        if missing {
            self.current = self.lib.default_instance_id().to_owned();
            self.sidebar.reveal = true;
        }
        // 弹窗持有打开时的实例副本。同名目录被重新放入时也必须重新确认操作。
        // 同时标记失效的画面，避免数据已经切到新实例，旧的删除确认还在退场。
        let mut stale = |item: &Instance| {
            let changed = self.lib.instance(&item.id) != Some(item);
            invalidated |= changed;
            changed
        };
        if self.sidebar.edit.as_ref().is_some_and(|(item, _, _)| stale(item)) {
            self.sidebar.edit = None;
        }
        if self.sidebar.updates.as_ref().is_some_and(|check| stale(&check.item)) {
            // 检查任务随句柄一起取消，不会将旧整合包的版本列表交给同名新实例。
            self.sidebar.updates = None;
        }
        if self
            .remove
            .as_ref()
            .is_some_and(|request| stale(&request.item))
        {
            self.remove = None;
        }
        if self.rename.as_ref().is_some_and(|draft| stale(&draft.item)) {
            self.rename = None;
        }
        if self.trial.as_ref().is_some_and(|draft| stale(&draft.item)) {
            self.trial = None;
        }
        if self.sleep_request.as_ref().is_some_and(&mut stale) {
            self.sleep_request = None;
        }
        // 实例已被移走或替换时，不允许用之前填写的信息导出同名的新实例。
        if self.export.as_ref().is_some_and(|draft| stale(&draft.item)) {
            self.export = None;
        }
        let preview_stale = self
            .preview
            .as_ref()
            .and_then(|p| p.target.as_ref())
            .is_some_and(&mut stale);
        // 差异计划也持有比较时的实例快照。同名目录重新出现时，旧的暂存文件仍须失效。
        let upgrade_stale = self.upgrade.as_ref().is_some_and(|plan| stale(&plan.item));
        if preview_stale {
            // 目标被移走或替换后，旧预览既不能提交，也不能留下没有工作线程的活动条目。
            self.dismiss_preview(downloads::Outcome::Failed);
        }
        if upgrade_stale && self.take_owned_upgrade().is_some() {
            // 计划已被回收；只有原条目仍占用前台时才写入失败历史。
            self.end_download(downloads::Outcome::Failed);
        }
        if preview_stale || upgrade_stale {
            self.warn("目标实例已变化，请重新选择。");
        }
        // 连同当前没有显示的加载器草稿一起复核，不能让同名重装或换库复用旧选择。
        self.carts.retain(|key, cart| cart.revalidate(key, &self.lib));
        // 实例消失后，日志窗口也不能继续显示它的名称或旧输出。游戏进程仍由原任务管理。
        self.consoles
            .retain(|id, _| self.lib.instance(id).is_some());
        if self
            .log_view
            .as_ref()
            .is_some_and(|view| self.lib.instance(&view.id).is_none())
        {
            self.log_view = None;
            invalidated = true;
        }
        if invalidated {
            // 只处理本轮目录变更中已经消失的目标。正常手动切换仍然使用封面交叠。
            liquid::invalidate_instance_frame(&self.ctx);
            self.sidebar.last_click = None;
            self.sidebar.landing = None;
        }
        // 对话框和工具栏处理点击时，本帧的布局已经确定，下一帧重新计算空库、单实例或列表。
        self.ctx.request_repaint();
    }

    // 所有目录写入入口共用同一判断，避免只禁用右键菜单却仍能通过快捷入口写入。
    fn history_busy(&self, id: &str) -> bool {
        self.transfer.as_ref().is_some_and(|t| t.history && t.target == id)
    }

    /// 首页、右键菜单与诊断共用同一入口，快捷跳转也必须检查目标目录的写入状态。
    fn open_settings(&mut self, id: &str, page: Option<crate::settings::Page>) {
        // 命令面板和诊断页也能打开设置，统一拦截失去游戏目录的目标。
        if self.lib.instance(id).is_some_and(Instance::sleeping) {
            self.warn("请先唤醒实例再打开设置。");
            return;
        }
        if self.history_busy(id) {
            self.warn("正在复制或替换实例，请等任务完成后再打开实例设置。");
            return;
        }
        self.leave_transfer();
        let result = self.settings.open(&self.ctx, &mut self.lib, id, page);
        self.report(result);
    }

    /// 普通安装优先使用底栏。多个实例同时首启时优先显示当前实例，其余实例按标识保持稳定顺序。
    fn preparing_game(&self) -> Option<(&Job, &str)> {
        self.runs
            .iter()
            .filter_map(|(id, play)| {
                play.preparing()
                    .map(|job| (id, job, play.item.name.as_str()))
            })
            .min_by_key(|(id, _, _)| (*id != &self.current, *id))
            .map(|(_, job, name)| (job, name))
    }

    /// 侧栏保持打开时仍须看得到主窗口的单一任务进度和取消入口。
    // 下载、预览与待确认升级可能继续使用缓存中的文件，直到这些流程完结才允许回收。
    pub(crate) fn cache_busy(&self) -> bool {
        self.downloads_busy() || self.closing
    }

    fn has_download_bar(&self) -> bool {
        self.transfer.is_some()
            || self.downloads.pending()
            || self.preparing_game().is_some()
    }

    pub(crate) fn has_status_bar(&self) -> bool {
        self.has_download_bar() || !self.alerts.is_empty()
    }

    /// 侧栏导入本地 JAR 后，同步更新已打开的独立模组管理页，保留原有搜索和筛选。
    pub(crate) fn refresh_installed(&mut self, item: &Instance) {
        if self.page == Page::Mods(None)
            && let Some(work) = &mut self.mods
            && work.id == item.id
        {
            work.installed.after_change(&self.ctx, &self.lib.root, item);
        }
    }

    /// 前台安装、修复或待确认的预览优先于游戏状态，避免本地导入与其同时提交。
    pub(crate) fn instance_access(&self, item: &Instance) -> InstanceAccess {
        if self
            .transfer
            .as_ref()
            .is_some_and(|t| t.target == item.id || t.repair == item.version)
            || self
                .preview
                .as_ref()
                .and_then(|v| v.target.as_ref())
                .is_some_and(|t| t.id == item.id)
        {
            InstanceAccess::ReadOnly
        } else {
            self.target_access(&item.id)
        }
    }

    pub(crate) fn instance_busy(&self, item: &Instance) -> bool {
        self.instance_access(item).busy()
    }

    /// 窗口绘制结束后才能发起下载和版本切换。此时草稿已提交，任务能看到完整的设置状态。
    fn instance_command(&mut self, item: Instance, command: crate::settings::Command) {
        use crate::settings::{Command, components::Action};
        if self.lib.instance(&item.id) != Some(&item)
            || (self.instance_busy(&item) && !matches!(&command, Command::Version(Action::Java)))
        {
            self.warn("目标实例已变化或正在使用，请刷新后重试。");
            return;
        }
        match command {
            Command::HostWorld(world) => {
                // 复用命令入口对完整实例快照和占用状态的检查。只有设置页成功交接才切换主导航。
                if self.closing || self.settings.page_scope() != Some(item.id.as_str()) {
                    return;
                }
                let result = self.studio.host_world(
                    &self.ctx, &mut self.lib, &mut self.settings, item, world,
                );
                if result.is_ok() {
                    self.switch(Page::Servers);
                    self.ctx.request_discard("从世界列表进入开服工作区");
                }
                self.report(result);
            }
            Command::Quick(target)=>{
                self.select_instance(&item.id);
                let result=self.start_target(item,Some(target));
                self.report(result);
            }
            Command::Version(Action::Repair) if !self.can_repair(&item) => {
                self.warn("请先退出使用相同版本的游戏，并等待当前安装任务完成。");
            }
            Command::Version(Action::Change { .. }) if self.transfer.is_some() => {
                self.warn("请等待当前安装任务完成。");
            }
            Command::Version(Action::Migrate(plan)) => {
                let result = self.migrate_mods(item, plan);
                self.report(result);
            }
            Command::Version(Action::Repair) => self.download(GameRequest::Repair(item)),
            Command::Version(Action::Change { mc, loader }) => {
                self.download(GameRequest::Change {
                    inst: item,
                    mc,
                    loader,
                });
            }
            // Java 页在当前工作区直接切换，既不离开实例，也不触发安装。
            Command::Version(Action::Java) => {
                self.open_settings(&item.id, Some(crate::settings::Page::Java));
            }
            Command::Media(batch) => {
                // 窗口提交选择后交给主任务队列，关闭设置不会打断正在进行的文件替换。
                let result = self.change_media(item, batch);
                self.report(result);
            }
        }
    }

    fn open_site(&mut self, address: &str) {
        // 浏览器只接收经来源校验的 HTTPS 官网链接，绝不能把服务器响应当作本机路径。
        let valid = url::Url::parse(address).is_ok_and(|u| {
            u.scheme() == "https"
                && u.host().is_some()
                && u.username().is_empty()
                && u.password().is_none()
                && u.port().is_none()
        });
        if !valid || open::that_detached(address).is_err() {
            self.warn("无法打开项目网页，请检查默认浏览器。");
        }
    }

    // 更新需要独占所有写入任务，设置管理器借出期间由调用页额外复核其 active 状态。
    pub(crate) fn can_update_launcher(&self) -> bool {
        !self.closing && !self.lobby.active() && !self.downloads_busy() && self.runs.is_empty() && self.login.is_none()
            && self.history_change.is_none() && !self.updater.downloading() && !self.pending_blocks()
            && self.authorizing.is_none() && !self.settings.active() && !self.studio.busy()
            && self.diagnostic_panel.is_none() && self.trial.is_none()
            && !self.covers.busy() && !self.favorites.writing() && !self.wardrobe.writing() && self.doctor.is_none()
    }

    pub(crate) fn can_install_update(&self) -> bool {
        self.can_update_launcher() && self.downloads.resolver().is_none() && !self.other_interaction()
    }

    fn can_exit_for_update(&self) -> bool {
        self.can_install_update() && !self.ctx.wants_keyboard_input()
            && self.ctx.input(|input| input.raw.dropped_files.is_empty())
    }

    /// 只在首页和主页面设置停稳后交还闲置内存。下载、授权、游戏和文件写入期间不整理。
    #[cfg(windows)]
    pub(crate) fn idle_workspace(&self) -> Option<Id> {
        if self.wardrobe.open || !self.warnings.is_empty() || self.rename.is_some() || self.trial.is_some()
            || self.log_view.is_some() || self.has_status_bar() || !self.can_update_launcher()
        {
            return None;
        }
        // 用作用域标记一次页面切换，不因鼠标悬停、选中实例和普通重绘反复回收。
        if let Some(scope) = self.settings.page_scope() {
            Some(Id::new(("settings", scope)))
        } else {
            (self.page == Page::Library).then(|| Id::new(("library", self.lib.activity().look.home)))
        }
    }

    // 授权页可能显示短码，切入切出均不将其作为上一页参与合成。
    #[cfg(windows)]
    pub(crate) fn allow_transition(&self) -> bool {
        self.login.is_none() && !self.closing && !self.sidebar.expedition.departing()
    }

    pub(crate) fn frame(&mut self, ctx: &Context) {
        use crate::settings::online::UpdateEvent;

        // 在接收后台结果前锁定关窗原因。即使同帧下载完成或最后一次保存失败，普通退出也不安装。
        let close_requested = ctx.input(|input| input.viewport().close_requested());
        let updating = close_requested && self.updater.take_confirmation();
        self.poll_history_change();
        self.poll_tasks();
        // 离开模组列表后仍接收预设写入结果，防止保存失败只能下次进入收藏页才看到。
        if self.favorites.writing() && let Err(error)=self.favorites.poll(ctx,&self.lib.root) {
            self.warn(error);
        }
        self.tick_downloads();
        // 定时检查只在启动器运行中生效，退出时不再发起新的网络任务。
        if !self.closing {
            self.updater.schedule(ctx, &self.lib);
        }
        let install_ready = match self.updater.poll() {
            Ok(Some(UpdateEvent::Available(message))) => {
                if !self.settings.showing_updates() {
                    self.alert(Alert::Update, message, Duration::from_secs(8));
                }
                false
            }
            Ok(Some(UpdateEvent::InstallReady)) => true,
            Ok(None) => false,
            Err(error) => {
                // 下载失败时不能直接退出，让用户看到原因并自行决定是否重试。
                if self.closing {
                    self.closing = false;
                    self.warn(error);
                } else if !self.settings.showing_updates() {
                    self.alert(Alert::Warning, error.to_string(), Duration::from_secs(8));
                }
                false
            }
        };
        // 工具页关闭时也要回收进程、刷新导入实例，并解除存档写入互斥。
        match self.studio.poll(ctx, &mut self.lib) {
            Ok(true) => self.instances_changed(),
            Ok(false) => (),
            Err(error) => self.warn(error),
        }
        // 比较工具可能在离页后完成。只刷新本批修改的目标列表，不重新扫描整个实例库。
        if let Some((target, changed)) = self.studio.compared.take()
            && self.lib.instance(&target.id) == Some(&target)
        {
            for kind in changed {
                if kind == Kind::Mod {
                    self.settings.refresh_mods(ctx, &self.lib, &target.id);
                    self.refresh_installed(&target);
                    self.lobby.invalidate_joinable();
                } else {
                    self.settings.refresh_media(&target.id, kind);
                }
            }
        }
        // 共享世界停服或玩家返回主菜单时立即撤销邀请，切换页面不影响检测。
        self.poll_room(ctx);
        // 用户在更换图片后可以立即切换实例，保存结果仍由原实例接收。
        if let Err(error) = self.covers.poll(ctx) {
            self.warn(error);
        }
        // 应用内发布会同步替换列表并作废旧任务，再接收外部变动，确保本帧所有页面看到同一份数据。
        // 原地切换与休眠分步写入状态文件，等待事务结束后再把最新状态交给其他操作。
        if !self.transfer.as_ref().is_some_and(|t| !t.repair.is_empty() || t.hibernate) && self.lib.poll_instances(ctx) {
            self.instances_changed();
        }
        self.poll_login();
        // 无账号首次登录时保留指定目标，登录完成后再提交，不在登录期间更换待验证身份。
        if self.login.is_none() && !self.closing && let Some(id)=crate::shortcut::take(){
            let result=self.open_shortcut(id);
            self.report(result);
        }
        self.poll_wardrobe();
        // 关闭事件交给原有退出流程前，先提交列表中最后选中的实例。
        if let Err(error) = self.flush_selection(ctx) {
            if ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.draft_exit = dialogs::DraftExit::Idle;
                self.closing = false;
            }
            self.warn(error);
        } else {
            self.close_request(ctx, updating);
            // 本帧已经确定交接，不再接受拖入、快捷键或队列提交。
            if updating && self.closing {
                return;
            }
            if install_ready && !close_requested && !self.closing {
                if self.can_exit_for_update() {
                    self.updater.request_install(ctx);
                } else if !self.settings.showing_updates() {
                    let message = if crate::locale::english() {
                        "Update verified. Finish current tasks, then install in Settings → About."
                    } else {
                        "更新已验证，当前操作结束后可在全局设置 → 关于继续安装。"
                    };
                    self.alert(Alert::Update, message, Duration::from_secs(8));
                }
            }
        }
        if !self.closing {
            self.dropped(ctx)
        }
        // 主画布先铺满原画，再绘制导航与标题按钮。任务栏占用独立高度，切页时不会覆盖内容。
        CentralPanel::default()
            .frame(Frame::NONE.fill(BG))
            .show(ctx, |ui| {
                // 在各页面处理键盘之前接管全局快捷键。已有弹层始终优先。
                if !self.closing && accepts_shortcuts(ui) && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::K)) {
                    self.open_palette();
                }
                let screen = ui.max_rect();
                // 分别给提示和下载预留真实空间，不在列表、翻页或联机操作上叠加点击区。
                let (body, download_bar, alert_bar) = self.footer_layout(ui, screen);
                if self.closing {
                    ui.disable();
                }
                // 帧开始时锁定页面归属。设置页接管整个工作区，返回后原页面、筛选和滚动位置仍在。
                let scope = self.settings.page_scope()
                    .filter(|_| self.login.is_none())
                    .map(str::to_owned);
                // 先推进往返时间线，再确定导航和正文的归属。落地时人物、透明顶栏和实例栏同帧交接。
                let shared_actor = self.wardrobe_motion(
                    ui, body, self.wardrobe.open && scope.is_none() && self.login.is_none() && !self.closing,
                );
                let show_library = self.login.is_none() && !self.wardrobe.open && scope.is_none();
                // 正在联机时可能展示核对码或房间凭证。与授权和实时控制台一样只淡入当前内容，不缓存旧画面。
                if self.login.is_some() || self.running_open || self.log_view.is_some()
                    || (show_library && self.page == Page::Rooms && self.lobby.active())
                {
                    liquid::prevent_replay(ctx);
                }
                // 日志复制、快捷启动等入口可能在模组页外切换当前实例。保留新选择，
                // 同时退出旧工作区，绝不将原本选中的批量操作或安装候选移交给另一个实例。
                if show_library && matches!(self.page, Page::Mods(_))
                    && self.mods.as_ref().is_some_and(|work| work.id != self.current)
                {
                    self.switch(Page::Library);
                }
                // 布局偏好控制视觉风格，只有实例库才把导航和人物交给首页。其他页面保留各自的快捷键和焦点。
                let immersive = scene::active();
                let character = show_library && self.page == Page::Library && immersive;
                // 离开封面立即释放世界扫描结果。场景页只有角色、实例列表和快捷操作，不在后台读存档。
                if !show_library || self.page != Page::Library || character {
                    self.sidebar.recent = Default::default();
                }
                // 非首页保留同机位取景，但不运行人物动作；回到封面布局后马上释放整套场景资源。
                if immersive && !character {
                    self.workspace_scene(ui, scope.is_some(), shared_actor);
                } else if !immersive {
                    self.sidebar.backdrop = Default::default();
                }
                if !immersive || self.login.is_some() {
                    self.sidebar.expedition = Default::default();
                } else if !character && !shared_actor {
                    self.sidebar.expedition.leave_scene();
                }
                // 角色场景拥有自己的悬浮索引。服务端和联机也使用完整画布，但不接收实例快捷键。
                let (workspace, visible_left) = if show_library && !character
                    && !matches!(self.page, Page::Servers | Page::Rooms)
                {
                    self.library_layout(ui, body)
                } else {
                    (body, body.left())
                };
                // 实例库内部切换由详情区接管，避免整页再次交叠。模组页随实例更换整个目录。
                // 搜索隐藏目标时同时撤掉模组正文与来源栏，仍保留原目录及浏览进度供清除筛选后恢复。
                let target = matches!(self.page, Page::Mods(_))
                    .then_some((&self.current, self.sidebar.filtered_out));
                let page = match &scope {
                    // 在外观页切换布局也交由同一转场合成，不重置子页面和已编辑的内容。
                    Some(id) => Id::new(("settings", id, immersive)),
                    None => Id::new((self.page, target, self.login.is_some(), self.wardrobe.open, character)),
                };
                // 比较前后两页共用的导航。切换实例时保留列表，切换下载来源时也保留来源栏。
                // 侧栏宽度或页面类型发生变化时，两种布局连同侧栏一起过渡，不露出空白。
                let canvas = body.with_min_y(body.top() + 52.);
                let shared = show_library.then(|| match self.page {
                    Page::Library if character => "character",
                    Page::Library => "library",
                    Page::Servers => "servers",
                    Page::Rooms => "rooms",
                    Page::Vanilla | Page::Packs(_) => "downloads",
                    Page::Mods(_) if self.sidebar.filtered_out => "mods-filtered",
                    Page::Mods(_) => "mods",
                });
                let layout = (shared, workspace.left());
                let previous = ui.ctx().data_mut(|data| {
                    let id = Id::new("workspace-navigation");
                    let previous = data.get_temp::<(Option<&'static str>, f32)>(id);
                    data.insert_temp(id, layout);
                    previous
                });
                // 退出全屏设置、衣柜或回到实例库时，按相反顺序交接前景，风景机位始终不变。
                // 同层筛选、切换来源或仅调整窗口尺寸不改变转场方向。
                let returning = show_library && previous.is_some_and(|(from, _)| {
                    from.is_none() || (self.page == Page::Library && from != shared)
                });
                // 同一栏内换来源时保留来源栏。首页、设置、账号与常规导航互换时，透明顶栏也随前景交接。
                // 普通工作区之间仍保留顶栏选中滑块的实时反馈，所有区域都避开下载与通知条。
                let canvas_bounds = if previous == Some(layout) && show_library && !character {
                    let top = if matches!(self.page, Page::Library | Page::Servers | Page::Rooms) { 52. } else { 100. };
                    workspace.with_min_y(workspace.top() + top)
                } else if immersive && (character || !show_library || previous.is_some_and(|(from, _)| {
                    matches!(from, None | Some("character"))
                })) {
                    body
                } else {
                    canvas
                };
                let mut departure = None;
                let motion = if shared_actor {
                    "workspace-character"
                } else if returning {
                    "workspace-back"
                } else {
                    "workspace"
                };
                liquid::content(ui, motion, page, canvas_bounds, |ui| {
                    if self.login.is_some() {
                        self.login_view(ui, body);
                    } else if self.wardrobe.open && scope.is_none() {
                        // 同一窗口只存在一个账号入口，衣柜不接收实例栏的快捷键或滚动事件。
                        let area = Rect::from_min_max(body.min + vec2(0., 52.), body.max);
                        // 后方尚未显现的账号和皮肤按钮不能收到第二次点击，标题栏返回和 Esc 仍然可用。
                        let mut center = ui.new_child(UiBuilder::new().id_salt("wardrobe").max_rect(body));
                        if shared_actor {
                            center.disable();
                            center.set_opacity(ui.opacity());
                        }
                        self.wardrobe_view(&mut center, area);
                    } else if scope.is_none() {
                        let mut content =
                            ui.new_child(UiBuilder::new().id_salt("workspace").max_rect(workspace));
                        // 正文从第一帧就按最终宽度排版，侧栏经过的部分暂不参与绘制或点击。
                        content.shrink_clip_rect(workspace.with_min_x(visible_left.max(workspace.left())));
                        match self.page {
                            Page::Library if character => departure = self.character_home(&mut content, body),
                            Page::Library => {
                                // 只交接右侧实例内容，常驻按钮和相同封面保持在原像素位置。
                                // 仅在详情和筛选占位之间交接一次，继续输入相同状态的查询不重播动画。
                                let id = Id::new((&self.current, self.sidebar.filtered_out));
                                let details = workspace.with_min_y(canvas.top());
                                liquid::content(&mut content, "instance-detail", id, details, |ui| {
                                    self.home(ui, workspace);
                                });
                            }
                            Page::Rooms => self.room_page(&mut content, canvas),
                            Page::Servers => {
                                // 仅主页直接绘制服务端工作区。创建时保护源实例，已开服的目录独立运行。
                                let busy = self.settings.active() || self.authorizing.is_some()
                                    || self.downloads.uses_java() || self.transfer.is_some()
                                    || self.lib.instances.iter().any(|item| self.instance_busy(item));
                                let java = self.server_java();
                                let result = self.studio.servers(&mut content, canvas, &mut self.lib, busy, java);
                                self.report(result);
                            }
                            Page::Vanilla => self.versions(&mut content, workspace),
                            Page::Packs(source) => self.pack_page(&mut content, workspace, source),
                            // 与实例库共用筛选占位，禁止进入不可见实例的本地列表、安装器和在线详情。
                            Page::Mods(_) if self.sidebar.filtered_out => self.home(&mut content, workspace),
                            Page::Mods(source) => self.mods_page(&mut content, workspace, source),
                        }
                    }
                    // 所有页面都要接收 Java 任务结果。全局和实例设置共用标题栏下方的主画布。
                    let busy = self.authorizing.is_some()
                        || self.downloads.uses_java()
                        || !self.runs.is_empty()
                        // 回收确认与列表使用同一占用判断，切走工作区也不能移走服务端正在用的 Java。
                        || self.studio.server_uses_java()
                        || self.transfer.as_ref().is_some_and(|t| t.uses_java);
                    let area = body.with_min_y(body.top() + 52.);
                    let mut settings = std::mem::take(&mut self.settings);
                    // 等待退出时继续收取后台结果，但不再让暂存的世界编辑页接收新笔划和快捷键。
                    let canvas = scope.as_ref().filter(|_| !self.closing).map(|_| (ui, area));
                    let result = settings.show(ctx, self, busy, canvas);
                    self.settings = settings;
                    self.report(result);
                });
                // 账号标题随旧导航退出而显现。不改变系统窗口按钮的命中位置，也不影响下方任务条。
                let opacity = ui.opacity();
                if shared_actor {
                    ui.multiply_opacity(self.sidebar.expedition.header_opacity());
                }
                self.mast(ui, body, workspace, visible_left, scope.as_deref(), character);
                ui.set_opacity(opacity);
                if let Some(tools) = departure && !ctx.will_discard() {
                    self.sidebar.expedition.record_home(ui, body, tools);
                    self.open_wardrobe();
                }
                if let Some(bar) = download_bar {
                    // 动画中的下载行始终以完整高度排版，但尚未露出的按钮不能接收提示行的点击。
                    let mut strip = ui.new_child(UiBuilder::new().id_salt("downloads").max_rect(bar));
                    strip.shrink_clip_rect(bar.with_max_y(alert_bar.map_or(screen.bottom(), |note| note.top())));
                    self.status_bar(&mut strip, bar);
                }
                if let Some(bar) = alert_bar {
                    self.alert_bar(ui, bar);
                }
                self.resize_handles(ui, screen);
            });
        // 同步页不可见时及时释放 WebDAV 的本次凭据与临时预览。
        self.studio.finish_frame();
        self.submit_cart();
        if let Some((item, command)) = self.settings.command.take() {
            self.instance_command(item, command);
        }
        if self.login.is_none() && !self.closing {
            self.show_console(ctx);
        }
        self.show_palette(ctx);
        self.dialogs(ctx);
        self.show_diagnostic_tools(ctx);
        if self.closing
            || self.authorizing.is_some()
            || !self.runs.is_empty()
            || self.transfer.is_some()
            || self.settings.active()
            || self.downloads.parallel()
            || !self.manual.is_empty()
        {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
        if let Some(start) = self.profile.take() {
            eprintln!("首帧绘制 {} ms", start.elapsed().as_millis());
        }
    }
}

#[cfg(not(windows))]
impl eframe::App for Launcher {
    fn raw_input_hook(&mut self, ctx: &Context, input: &mut RawInput) {
        // eframe 与 Windows 原生入口共用同一套分屏比例和输入坐标。
        self.lib.activity().look.fit_window(ctx, input);
    }

    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.frame(ctx);
    }

    fn clear_color(&self, _visuals: &Visuals) -> [f32; 4] {
        BG.to_normalized_gamma_f32()
    }
}
