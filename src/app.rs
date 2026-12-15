//! 原生桌面上的交互和任务协调。页面只决定本次选择，后台线程不读取可变的界面状态。
mod article;
mod browser;
mod dialogs;
mod home;
mod installed;
mod instances;
mod loaders;
mod login;
mod mods;
mod tasks;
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
use eframe::egui::*;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant},
};

use browser::Browser;
use login::Login;
use tasks::{Confirmation, GameRequest, Hooks, Play, Prompt, Transfer};

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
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
    request: Option<Task<Vec<Value>>>,
    selected: String,
    snapshot: bool,
    filter: String,
    error: String,
    reset_scroll: bool,
}

pub struct Launcher {
    ctx: Context,
    lib: Library,
    page: Page,
    current: String,
    filter: String,
    catalog: Catalog,
    sources: HashMap<Source, Browser>,
    // 选择框独占本轮版本查询。关闭时直接丢弃，不能影响已开始的下载任务。
    loader_picker: Option<loaders::Picker>,
    login: Option<Login>,
    player: Option<Player>,
    // 只有登录界面独占授权流程。获得身份后，每个实例分别持有进程任务和内存输出。
    authorizing: Option<Play>,
    runs: HashMap<String, Play>,
    consoles: HashMap<String, game::Console>,
    log_view: Option<instances::LogView>,
    remove: Option<Instance>,
    mods: Option<mods::Workspace>,
    minimized_for_games: bool,
    transfer: Option<Transfer>,
    settings: Settings,
    hooks: Hooks,
    events: Receiver<Prompt>,
    manual: VecDeque<packs::Manual>,
    // 在线 ZIP 的首次确认发生在下载之前，内容确认只在取得并验证清单后出现。
    before_download: Option<(packs::Project, packs::Release)>,
    preview: Option<Confirmation>,
    rename: Option<(Instance, String, bool)>,
    warnings: VecDeque<String>,
    notice: Option<(String, Instant)>,
    closing: bool,
    profile: Option<Instant>,
}

impl Launcher {
    pub fn new(ctx: Context, lib: Library, profile: Option<Instant>) -> Self {
        let current = lib.default_instance_id().to_owned();
        let login = lib.accounts.is_empty().then(Login::default);
        let (send, events) = mpsc::channel();
        let hooks = Hooks {
            send,
            ctx: ctx.clone(),
        };
        Self {
            ctx,
            lib,
            page: Page::Library,
            current,
            filter: String::new(),
            catalog: Catalog::default(),
            sources: HashMap::new(),
            loader_picker: None,
            login,
            player: None,
            authorizing: None,
            runs: HashMap::new(),
            consoles: HashMap::new(),
            log_view: None,
            remove: None,
            mods: None,
            minimized_for_games: false,
            transfer: None,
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
        // 取消属于正常操作，不弹出错误。每次仅展示一个可复制的诊断。
        let detail = format!("{err:#}");
        if detail == "任务已取消。" || self.closing {
            return;
        }
        eprintln!("KoLauncher，{detail}");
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
        self.page = page;
        match page {
            Page::Library => {
                self.filter.clear();
                self.current = self.lib.default_instance_id().to_owned();
                self.catalog.reset_scroll = true;
                self.catalog.request = None;
            }
            Page::Vanilla => {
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
                self.catalog.request = None;
                if source != Source::CurseForge || packs::proxy_ready() {
                    let browser = self
                        .sources
                        .entry(source)
                        .or_insert_with(|| Browser::new(source));
                    if !browser.loaded() {
                        browser.fetch(&self.ctx, &self.lib)
                    }
                }
            }
        }
        self.ctx.request_repaint();
    }

    fn fetch(&mut self) {
        let (root, mirror) = (self.lib.root.clone(), self.lib.mirror());
        self.catalog.error.clear();
        self.catalog.request = Some(Task::start(&self.ctx, "获取版本列表", move |job| {
            game::versions(&root, mirror, job)
        }));
    }

    fn select_instance(&mut self, id: &str) {
        self.current = id.to_owned();
        if self.filter.is_empty() {
            let result = self.lib.set_last(id);
            self.report(result);
        }
    }

    fn instances_changed(&mut self) {
        // 保留仍然有效的选择和搜索。只剩一个实例时搜索栏会隐藏，旧条件不能挡住它。
        if self.lib.instances.len() <= 1 {
            self.filter.clear();
        }
        if self.lib.instance(&self.current).is_none() {
            self.current = self.lib.default_instance_id().to_owned();
            if self.page == Page::Library {
                self.catalog.reset_scroll = true;
            }
        }
        // 弹窗持有打开时的实例副本。同名目录被重新放入时也必须重新确认操作。
        let stale = |item: &Instance| self.lib.instance(&item.id) != Some(item);
        if self.remove.as_ref().is_some_and(stale) {
            self.remove = None;
        }
        if self.rename.as_ref().is_some_and(|(item, ..)| stale(item)) {
            self.rename = None;
        }
        if self
            .preview
            .as_ref()
            .and_then(|p| p.target.as_ref())
            .is_some_and(stale)
        {
            self.preview = None;
        }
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

    fn open_settings(&mut self, id: &str) {
        self.leave_transfer();
        let result = self.settings.open(&self.ctx, &self.lib, id);
        self.report(result);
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

    fn frame(&mut self, ctx: &Context) {
        self.poll_tasks();
        // 应用内发布会同步替换列表并作废旧任务，再接收外部变动，确保本帧所有页面看到同一份数据。
        if self.lib.poll_instances(ctx) {
            self.instances_changed();
        }
        self.poll_login();
        self.close_request(ctx);
        if !self.closing {
            self.dropped(ctx)
        }
        // 主画布先铺满原画，再绘制导航与标题按钮。任务栏占用独立高度，切页时不会覆盖内容。
        CentralPanel::default()
            .frame(Frame::NONE.fill(BG))
            .show(ctx, |ui| {
                let screen = ui.max_rect();
                let mut body = screen;
                if self
                    .notice
                    .as_ref()
                    .is_some_and(|(_, until)| Instant::now() >= *until)
                {
                    self.notice = None
                }
                if self.transfer.is_some() || self.notice.is_some() {
                    body.max.y -= 56.;
                }
                if self.closing {
                    ui.disable();
                }
                if self.login.is_some() {
                    self.login_view(ui, body);
                } else {
                    match self.page {
                        Page::Library | Page::Vanilla => self.home(ui, body),
                        Page::Packs(source) => self.pack_page(ui, body, source),
                        Page::Mods(source) => self.mods_page(ui, body, source),
                    }
                }
                self.mast(ui, body);
                if body.bottom() < screen.bottom() {
                    self.status_bar(
                        ui,
                        Rect::from_min_max(body.left_bottom(), screen.right_bottom()),
                    );
                }
                self.resize_handles(ui, screen);
            });
        // 设置窗口的任务寿命独立于窗口。即使窗口已关，仍要接收安装登记和移除完成消息。
        let busy = self.authorizing.is_some()
            || !self.runs.is_empty()
            || self.transfer.as_ref().is_some_and(|t| t.uses_java);
        let result = self.settings.show(ctx, &mut self.lib, busy);
        self.report(result);
        if self.login.is_none() && !self.closing {
            self.show_console(ctx);
        }
        self.dialogs(ctx);
        if self.closing
            || self.authorizing.is_some()
            || !self.runs.is_empty()
            || self.transfer.is_some()
            || self.settings.active()
            || !self.manual.is_empty()
        {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
    }
}

impl eframe::App for Launcher {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.frame(ctx);
        if let Some(start) = self.profile.take() {
            eprintln!("首帧绘制 {} ms", start.elapsed().as_millis());
        }
    }

    fn clear_color(&self, _visuals: &Visuals) -> [f32; 4] {
        BG.to_normalized_gamma_f32()
    }
}
