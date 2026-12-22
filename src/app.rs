//! 原生桌面上的交互和任务协调。页面只决定本次选择，后台线程不读取可变的界面状态。
mod article;
mod browser;
mod cover;
mod create;
mod diagnose;
mod running;
mod dialogs;
mod export;
mod home;
mod palette;
mod quick_menu;
mod pack_check;
mod history;
mod install_cart;
mod installed;
mod mod_doctor;
mod instances;
mod loaders;
mod login;
mod mods;
mod preflight;
mod progress;
mod tasks;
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
pub(crate) use mods::ModCatalog;
use login::Login;
use tasks::{Confirmation, GameRequest, Hooks, Play, Prompt, Transfer};
// 实例侧栏和独立窗口共用相同的日志与模组管理组件，各自保留筛选和滚动位置。
pub(crate) use installed::List as ModList;
pub(crate) use installed::checkbox;
pub(crate) use instances::LogView;

#[derive(PartialEq, Eq, Clone, Copy, Debug, Hash)]
enum Page {
    Library,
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
    quick_menu: quick_menu::Menu,
    // 选择框独占本轮版本查询。关闭时直接丢弃，不能影响已开始的下载任务。
    loader_picker: Option<loaders::Picker>,
    login: Option<Login>,
    player: Option<Player>,
    // 账号中心覆盖当前工作区，返回时保留原页面、搜索词、滚动位置和任务。
    wardrobe: wardrobe::Wardrobe,
    // 只有登录界面独占授权流程。获得身份后，每个实例分别持有进程任务和内存输出。
    authorizing: Option<Play>,
    runs: HashMap<String, Play>,
    // 并行运行的游戏可独立退出。按完成顺序展示诊断，保留每次崩溃的实例身份。
    diagnoses: VecDeque<diagnose::Report>,
    checks: VecDeque<preflight::Question>,
    running_open: bool,
    downloads: downloads::Queue,
    consoles: HashMap<String, game::Console>,
    log_view: Option<instances::LogView>,
    remove: Option<instances::Removal>,
    // 导出对话框只持有本次实例和表单草稿，确认保存位置后才会启动后台任务。
    export: Option<export::Draft>,
    // 文件操作绑定发起时的实例，避免切换选中项后误覆盖其他存档。
    history: Option<history::Dialog>,
    doctor: Option<mod_doctor::Dialog>,
    // 确认差异前只保留临时目录，取消不会碰到已安装实例。
    upgrade: Option<Box<library::history::upgrade::Plan>>,
    mods: Option<mods::Workspace>,
    // 按实例和内容类型保留选择，不同下载来源共用列表。
    carts: HashMap<(String, Kind), install_cart::Cart>,
    // 点击一键安装后，在同帧归还设置管理器再检查 Java 移除和任务占用。
    pending_cart: Option<(String, Kind)>,
    minimized_for_games: bool,
    // 与玩家手动最小化分开跟踪，只有启动器自己隐藏的窗口才需要在进程结束后重新显示。
    hidden_for_games: bool,
    transfer: Option<Transfer>,
    // 服务端与文件任务跟随启动器，关掉全局设置后仍可接收退出和发布结果。
    pub(crate) updater: crate::settings::online::Updater,
    pub(crate) studio: crate::settings::studio::Studio,
    settings: Settings,
    hooks: Hooks,
    events: Receiver<Prompt>,
    manual: VecDeque<packs::Manual>,
    // 在线 ZIP 的首次确认发生在下载之前，内容确认只在取得并验证清单后出现。
    before_download: Option<(packs::Project, packs::Release)>,
    preview: Option<Confirmation>,
    rename: Option<dialogs::Rename>,
    warnings: VecDeque<String>,
    notice: Option<(String, Instant)>,
    closing: bool,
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
            quick_menu: Default::default(),
            loader_picker: None,
            login,
            player: None,
            wardrobe,
            authorizing: None,
            runs: HashMap::new(),
            diagnoses: VecDeque::new(),
            checks: VecDeque::new(),
            running_open: false,
            downloads,
            consoles: HashMap::new(),
            log_view: None,
            remove: None,
            export: None,
            history: None,
            doctor: None,
            upgrade: None,
            mods: None,
            carts: HashMap::new(),
            pending_cart: None,
            minimized_for_games: false,
            hidden_for_games: false,
            transfer: None,
            studio,
            updater,
            settings: Settings::default(),
            hooks,
            events,
            manual: VecDeque::new(),
            before_download: None,
            preview: None,
            rename: None,
            warnings: VecDeque::new(),
            notice: None,
            closing: false,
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
        if self.compact_index(page, width) != self.compact_index(self.page, width) {
            self.ctx.request_discard("更新实例栏宽度");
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
        if !remaining.is_zero() && !ctx.input(|i| i.viewport().close_requested()) {
            ctx.request_repaint_after(remaining);
            return Ok(());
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
        self.quick_menu = Default::default();
        // 保留仍然有效的选择和搜索。只剩一个实例时清空旧条件，确保唯一的实例可见。
        if self.lib.instances.len() <= 1 {
            self.filter.clear();
        }
        if self.lib.instance(&self.current).is_none() {
            self.current = self.lib.default_instance_id().to_owned();
            self.sidebar.reveal = true;
        }
        // 弹窗持有打开时的实例副本。同名目录被重新放入时也必须重新确认操作。
        let stale = |item: &Instance| self.lib.instance(&item.id) != Some(item);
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
        // 实例已被移走或替换时，不允许用之前填写的信息导出同名的新实例。
        if self.export.as_ref().is_some_and(|draft| stale(&draft.item)) {
            self.export = None;
        }
        if self
            .preview
            .as_ref()
            .and_then(|p| p.target.as_ref())
            .is_some_and(stale)
        {
            self.preview = None;
        }
        // 被移除的实例释放选择和版本快照。同名目录的身份在下一次绘制前由列表复核。
        self.carts
            .retain(|(id, _), _| self.lib.instance(id).is_some());
        // 实例消失后，日志窗口也不能继续显示它的名称或旧输出。游戏进程仍由原任务管理。
        self.consoles
            .retain(|id, _| self.lib.instance(id).is_some());
        if self
            .log_view
            .as_ref()
            .is_some_and(|view| self.lib.instance(&view.id).is_none())
        {
            self.log_view = None;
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

    pub(crate) fn has_status_bar(&self) -> bool {
        self.transfer.is_some()
            || self.downloads.pending()
            || self.notice.is_some()
            || self.preparing_game().is_some()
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

    /// 仅限制当前目标的文件写入。另一个实例正在游戏时，仍允许管理这里的文件。
    pub(crate) fn instance_busy(&self, item: &Instance) -> bool {
        self.in_use(&item.id)
            || self
                .transfer
                .as_ref()
                .is_some_and(|t| t.target == item.id || t.repair == item.version)
            || self
                .preview
                .as_ref()
                .and_then(|v| v.target.as_ref())
                .is_some_and(|t| t.id == item.id)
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
        !self.closing && !self.downloads_busy() && self.runs.is_empty() && self.login.is_none()
            && self.authorizing.is_none() && !self.settings.active() && !self.studio.busy()
            && !self.covers.busy() && !self.wardrobe.writing() && self.doctor.is_none()
    }

    /// 只在首页和主页面设置停稳后交还闲置内存。下载、授权、游戏和文件写入期间不整理。
    #[cfg(windows)]
    pub(crate) fn idle_workspace(&self) -> Option<Id> {
        if self.wardrobe.open || !self.warnings.is_empty() || self.rename.is_some()
            || self.log_view.is_some() || self.has_status_bar() || !self.can_update_launcher()
        {
            return None;
        }
        // 用作用域标记一次页面切换，不因鼠标悬停、选中实例和普通重绘反复回收。
        if let Some(scope) = self.settings.page_scope() {
            Some(Id::new(("settings", scope)))
        } else {
            (self.page == Page::Library).then(|| Id::new("library"))
        }
    }

    // 授权页可能显示短码，切入切出均不将其作为上一页参与合成。
    #[cfg(windows)]
    pub(crate) fn allow_transition(&self) -> bool {
        self.login.is_none() && !self.closing
    }

    pub(crate) fn frame(&mut self, ctx: &Context) {
        self.poll_tasks();
        self.tick_downloads();
        // 定时检查只在启动器运行中生效，退出时不再发起新的网络任务。
        if !self.closing {
            self.updater.schedule(ctx, &self.lib);
        }
        if let Some(message) = self.updater.poll() {
            // 启动时仅提示已验证的新版本，后台检查失败留在关于页供稍后重试。
            let duration = Duration::from_secs(8);
            self.notice = Some((message, Instant::now() + duration));
            ctx.request_repaint_after(duration);
        }
        // 工具页关闭时也要回收进程、刷新导入实例，并解除存档写入互斥。
        match self.studio.poll(ctx, &mut self.lib) {
            Ok(true) => self.instances_changed(),
            Ok(false) => (),
            Err(error) => self.warn(error),
        }
        // 用户在更换图片后可以立即切换实例，保存结果仍由原实例接收。
        if let Err(error) = self.covers.poll(ctx) {
            self.warn(error);
        }
        // 应用内发布会同步替换列表并作废旧任务，再接收外部变动，确保本帧所有页面看到同一份数据。
        // 切换版本可能先发布完整副本，待组件事务结束才让轮询器把副本交给其他操作。
        if !self.transfer.as_ref().is_some_and(|t| !t.repair.is_empty()) && self.lib.poll_instances(ctx) {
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
            }
            self.warn(error);
        } else {
            self.close_request(ctx);
        }
        if !self.closing {
            self.dropped(ctx)
        }
        // 主画布先铺满原画，再绘制导航与标题按钮。任务栏占用独立高度，切页时不会覆盖内容。
        CentralPanel::default()
            .frame(Frame::NONE.fill(BG))
            .show(ctx, |ui| {
                // 在各页面处理键盘之前接管全局快捷键。已有弹层始终优先。
                if accepts_shortcuts(ui) && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::K)) {
                    self.open_palette();
                }
                let screen = ui.max_rect();
                let mut body = screen;
                if self
                    .notice
                    .as_ref()
                    .is_some_and(|(_, until)| Instant::now() >= *until)
                {
                    self.notice = None
                }
                // 底栏出现和收起时工作区跟随可见高度让位，保持文字基线落在物理像素上。
                let status = self.has_status_bar();
                let reveal = liquid::ease(ctx, ui.id().with("status-bar"), status);
                let scale = ctx.pixels_per_point();
                body.max.y -= (56. * reveal * scale).round() / scale;
                if self.closing {
                    ui.disable();
                }
                // 帧开始时锁定页面归属。设置页接管整个工作区，返回后原页面、筛选和滚动位置仍在。
                let scope = self.settings.page_scope()
                    .filter(|_| self.login.is_none())
                    .map(str::to_owned);
                let show_library = self.login.is_none() && !self.wardrobe.open && scope.is_none();
                // 日志复制、快捷启动等入口可能在模组页外切换当前实例。保留新选择，
                // 同时退出旧工作区，绝不将原本选中的批量操作或安装候选移交给另一个实例。
                if show_library && matches!(self.page, Page::Mods(_))
                    && self.mods.as_ref().is_some_and(|work| work.id != self.current)
                {
                    self.switch(Page::Library);
                }
                let (workspace, visible_left) = if show_library {
                    self.library_layout(ui, body)
                } else {
                    (body, body.left())
                };
                // 实例库内部切换由详情区接管，避免整页再次上浮。模组页随实例更换整个目录。
                // 搜索隐藏目标时同时撤掉模组正文与来源栏，仍保留原目录及浏览进度供清除筛选后恢复。
                let target = matches!(self.page, Page::Mods(_))
                    .then_some((&self.current, self.sidebar.filtered_out));
                let page = match &scope {
                    Some(id) => Id::new(("settings", id)),
                    None => Id::new((self.page, target, self.login.is_some(), self.wardrobe.open)),
                };
                // 比较前后两页共用的导航。切换实例时保留列表，切换下载来源时也保留来源栏。
                // 侧栏宽度或页面类型发生变化时，两种布局连同侧栏一起过渡，不露出空白。
                let canvas = body.with_min_y(body.top() + 52.);
                let shared = show_library.then(|| match self.page {
                    Page::Library => "library",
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
                // 退出全屏设置、衣柜，或由二级工作区回到实例库时，让正文从上方轻落。
                // 同层筛选、切换来源或仅调整窗口尺寸不改变转场方向。
                let returning = show_library && previous.is_some_and(|(from, _)| {
                    from.is_none() || (self.page == Page::Library && from != shared)
                });
                let canvas_bounds = if previous == Some(layout) && show_library {
                    let top = if self.page == Page::Library { 52. } else { 100. };
                    workspace.with_min_y(body.top() + top)
                } else {
                    canvas
                };
                let motion = if returning { "workspace-back" } else { "workspace" };
                liquid::content(ui, motion, page, canvas_bounds, |ui| {
                    if self.login.is_some() {
                        self.login_view(ui, body);
                    } else if self.wardrobe.open && scope.is_none() {
                        // 同一窗口只存在一个账号入口，衣柜不接收实例栏的快捷键或滚动事件。
                        let area = Rect::from_min_max(body.min + vec2(0., 52.), body.max);
                        self.wardrobe_view(ui, area);
                    } else if scope.is_none() {
                        let mut content =
                            ui.new_child(UiBuilder::new().id_salt("workspace").max_rect(workspace));
                        // 正文从第一帧就按最终宽度排版，侧栏经过的部分暂不参与绘制或点击。
                        content.shrink_clip_rect(workspace.with_min_x(visible_left.max(workspace.left())));
                        match self.page {
                            Page::Library => {
                                // 只交接右侧实例内容，常驻按钮和相同封面保持在原像素位置。
                                // 仅在详情和筛选占位之间交接一次，继续输入相同状态的查询不重播动画。
                                let id = Id::new((&self.current, self.sidebar.filtered_out));
                                let details = workspace.with_min_y(canvas.top());
                                liquid::content(&mut content, "instance-detail", id, details, |ui| {
                                    self.home(ui, workspace);
                                });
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
                        || self.transfer.as_ref().is_some_and(|t| t.uses_java);
                    let area = body.with_min_y(body.top() + 52.);
                    let mut settings = std::mem::take(&mut self.settings);
                    let canvas = scope.as_ref().map(|_| (ui, area));
                    let result = settings.show(ctx, self, busy, canvas);
                    self.settings = settings;
                    self.report(result);
                });
                self.mast(ui, body, workspace, visible_left, scope.as_deref());
                if body.bottom() < screen.bottom() {
                    // 底栏始终按完整高度绘制，屏幕边界裁去尚未进入的部分，避免控件被纵向压扁。
                    let bar = Rect::from_min_size(body.left_bottom(), vec2(screen.width(), 56.));
                    self.status_bar(ui, bar);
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
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.frame(ctx);
    }

    fn clear_color(&self, _visuals: &Visuals) -> [f32; 4] {
        BG.to_normalized_gamma_f32()
    }
}
