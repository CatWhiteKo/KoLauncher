//! 每个世界的管理窗口只在点开时扫描。异步任务只返回预览或待提交结果，
//! 最终写入依赖世界列表提供的本帧占用状态，关闭窗口即放弃未提交的操作。
mod inspect;
mod transfer;
mod world;

// 世界编辑与数据包提交共用同一套会话锁，其他模块不需要访问数据包的扫描和写入实现。
pub(super) use world::{Session, session};

use super::{exists, nbt, tool, tr, widgets};
use crate::{
    design::{self, AMBER, ERROR, MINT, MUTED, TEXT, line, rect},
    io,
    job::{Job, Task},
    library::{DirectoryId, Instance, identify_directory},
};
use anyhow::{Context as _, Result, bail, ensure};
use egui::{Align, Context, Id, Label, Modal, Rect, RichText, ScrollArea, Ui, vec2};
use inspect::{Format, Info};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use transfer::{Page, Ready, Release, Source};
use world::{Edit, Model};

/// 世界行已分配独立的 34 × 34 操作区。用完整目录作键，排序变化时不会串到另一行。
pub(super) fn entry(
    ui: &mut Ui,
    game: &Path,
    world: &Path,
    identity: DirectoryId,
    busy: bool,
) {
    let id = Id::new(("world-datapacks", game, world));
    let area = ui.max_rect();
    let open = widgets::tool(
        ui,
        area,
        "package",
        tr("管理世界数据包"),
        design::Tone::Tab,
        !busy,
    );
    let ctx = ui.ctx();
    let panel = if open {
        let mut panel = Panel::new(identity);
        panel.refresh(ctx, game, world);
        Some(Arc::new(Mutex::new(panel)))
    } else {
        ctx.data_mut(|data| data.remove_temp::<Option<Arc<Mutex<Panel>>>>(id))
            .flatten()
    };
    if let Some(panel) = panel {
        // 避免持有 egui 的数据锁绘制窗口或丢弃任务，取消任务本身也会请求重绘。
        let keep = {
            let mut state = panel.lock().expect("数据包面板锁异常");
            // 窗口按路径缓存；列表若已换成同名新世界，不能把旧窗口交给新行继续操作。
            state.identity == identity && state.show(ctx, id, game, world, busy)
        };
        if keep {
            ctx.data_mut(|data| data.insert_temp(id, Some(panel)));
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Hash)]
enum View {
    #[default]
    Installed,
    Sources,
    Catalog,
    Versions,
}

enum Output {
    Scan(Arc<Model>),
    Sources(Vec<(String, PathBuf)>),
    Catalog(Page),
    Versions(String, Vec<Release>),
    Preview(Ready),
    Commit(world::Commit),
    Cancel,
}

struct Panel {
    identity: DirectoryId,
    frame: Option<u64>,
    model: Option<Arc<Model>>,
    task: Option<Task<Output>>,
    view: View,
    error: String,
    local: String,
    sources: Vec<(String, PathBuf)>,
    query: String,
    page: Option<Page>,
    project: String,
    choices: Vec<Release>,
    ready: Option<Ready>,
    confirm: Option<Edit>,
}

/// 所有行共用的动作出口。先绘制再调度，避免鼠标事件改变本帧正在迭代的列表。
enum Action {
    Refresh,
    Folder,
    Shared,
    Pick(bool),
    Copy,
    Back,
    Search(String, usize),
    Project(String),
    Versions(String, String),
    Stage(Source),
    Change(Edit),
    Apply(Edit),
}

impl Panel {
    fn new(identity: DirectoryId) -> Self {
        Self {
            identity,
            frame: None,
            model: None,
            task: None,
            view: View::Installed,
            error: String::new(),
            local: String::new(),
            sources: Vec::new(),
            query: String::new(),
            page: None,
            project: String::new(),
            choices: Vec::new(),
            ready: None,
            confirm: None,
        }
    }

    fn refresh(&mut self, ctx: &Context, game: &Path, world: &Path) {
        self.error.clear();
        self.confirm = None;
        self.ready = None;
        self.model = None;
        self.view = View::Installed;
        self.page = None;
        self.choices.clear();
        self.sources.clear();
        let (game, world) = (game.to_owned(), world.to_owned());
        // 首次扫描、手动重试和提交后刷新都必须使用点开这一行时的物理编号。
        let identity = self.identity;
        self.task = Some(Task::start(ctx, tr("读取世界数据包"), move |job| {
            Ok(Output::Scan(Arc::new(world::scan(game, world, identity, job)?)))
        }));
    }

    fn receive(
        &mut self,
        ctx: &Context,
        game: &Path,
        world: &Path,
        busy: bool,
        value: Output,
    ) -> Result<()> {
        match value {
            Output::Scan(model) => self.model = Some(model),
            Output::Sources(rows) => {
                self.sources = rows;
                self.view = View::Sources;
            }
            Output::Catalog(page) => {
                self.page = Some(page);
                self.view = View::Catalog;
            }
            Output::Versions(project, choices) => {
                self.project = project;
                self.choices = choices;
                self.view = View::Versions;
            }
            Output::Preview(ready) => self.ready = Some(ready),
            Output::Commit(change) => {
                ensure!(!busy, "实例正在使用，本次操作未提交。");
                self.model
                    .as_ref()
                    .context("世界已关闭。")?
                    .commit(change)?;
                if self.view != View::Installed {
                    self.local.clear();
                }
                self.refresh(ctx, game, world);
            }
            Output::Cancel => (),
        }
        Ok(())
    }

    fn act(&mut self, ctx: &Context, game: &Path, world: &Path, action: Action) -> Result<()> {
        self.error.clear();
        if matches!(action, Action::Refresh) {
            self.refresh(ctx, game, world);
            return Ok(());
        }
        let model = self.model.clone().context("请先刷新数据包列表。")?;
        let mc = model.target.item.version.clone();
        match action {
            Action::Refresh => unreachable!(),
            Action::Back => {
                if self.ready.take().is_none() && self.confirm.take().is_none() {
                    self.view = if self.view == View::Versions {
                        View::Catalog
                    } else {
                        View::Installed
                    };
                }
            }
            Action::Folder => {
                let _guard = model.target.check()?;
                let path = world.join("datapacks");
                if !exists(&path, true)? {
                    fs::create_dir(&path)?;
                    self.refresh(ctx, game, world);
                }
                open::that_detached(path)?;
            }
            Action::Shared => {
                let _guard = model.target.check()?;
                let path = game.join("datapacks");
                if !exists(&path, true)? {
                    fs::create_dir(&path)?;
                }
                open::that_detached(path)?;
            }
            Action::Pick(folder) => {
                self.task = Some(Task::start(ctx, tr("选择数据包"), move |job| {
                    let picker = rfd::FileDialog::new().set_title(tr("选择数据包"));
                    let path = if folder {
                        picker.pick_folder()
                    } else {
                        picker.add_filter(tr("数据包 ZIP"), &["zip"]).pick_file()
                    };
                    let Some(path) = path else {
                        return Ok(Output::Cancel);
                    };
                    Ok(Output::Preview(transfer::stage(
                        &model,
                        Source::Local(path),
                        job,
                    )?))
                }));
            }
            Action::Copy => {
                self.task = Some(Task::start(ctx, tr("查找可复制的数据包"), move |job| {
                    Ok(Output::Sources(transfer::sources(&model, job)?))
                }));
            }
            Action::Search(term, offset) => {
                self.query = term.clone();
                self.view = View::Catalog;
                self.task = Some(Task::start(ctx, tr("搜索 Modrinth"), move |job| {
                    Ok(Output::Catalog(transfer::search(&mc, term, offset, job)?))
                }));
            }
            Action::Project(id) => {
                // 项目编号在读取目录时限定为八位字母数字，只打开固定站点的项目说明。
                open::that_detached(format!("https://modrinth.com/datapack/{id}"))?;
            }
            Action::Versions(id, title) => {
                self.task = Some(Task::start(ctx, tr("读取适配版本"), move |job| {
                    Ok(Output::Versions(title, transfer::releases(&mc, &id, job)?))
                }));
            }
            Action::Stage(source) => {
                self.task = Some(Task::start(ctx, tr("准备数据包"), move |job| {
                    Ok(Output::Preview(transfer::stage(&model, source, job)?))
                }));
            }
            Action::Change(edit) | Action::Apply(edit) => {
                // 关闭地形包、启用不匹配的包或更改有冲突的顺序前，需要玩家明确知悉影响。
                if matches!(action, Action::Change(_)) && needs_confirmation(&model, edit) {
                    self.confirm = Some(edit);
                    return Ok(());
                }
                self.confirm = None;
                let ready = self.ready.take();
                self.task = Some(Task::start(ctx, tr("核验世界与数据包"), move |job| {
                    Ok(Output::Commit(model.prepare(edit, ready, job)?))
                }));
            }
        }
        Ok(())
    }

    fn report(&mut self, error: anyhow::Error) {
        self.error = format!("{error:#}");
        eprintln!("世界数据包操作失败，{}", self.error);
    }

    fn show(&mut self, ctx: &Context, id: Id, game: &Path, world: &Path, busy: bool) -> bool {
        // 游戏在下载期间启动，立即废弃这一轮结果。再次打开时必须重新读取世界。
        let now = ctx.cumulative_frame_nr();
        if busy
            || self
                .frame
                .replace(now)
                .is_some_and(|last| now.saturating_sub(last) > 1)
        {
            return false;
        }
        if let Some(result) = Task::take(&mut self.task)
            && let Err(error) =
                result.and_then(|output| self.receive(ctx, game, world, busy, output))
        {
            self.report(error);
        }
        let screen = ctx.content_rect();
        let mut action = None;
        let mut close = false;
        let modal = Modal::new(id.with("manager")).show(ctx, |ui| {
            ui.set_width((screen.width() - 50.).clamp(260., 700.));
            ui.spacing_mut().item_spacing.y = 6.;
            let top = widgets::slot(ui, 36.);
            let nested =
                self.view != View::Installed || self.ready.is_some() || self.confirm.is_some();
            let idle = self.task.is_none();
            if nested && tool(ui, top, 1, "back", tr("返回"), idle) {
                action = Some(Action::Back);
            }
            if tool(ui, top, 0, "close", tr("关闭数据包管理"), true) {
                close = true;
            }
            let folder = world.file_name().unwrap_or_default().to_string_lossy();
            // 确认页始终显示即将修改的世界，避免连续复制时把来源误当成目标。
            let title = if self.ready.is_some() || self.confirm.is_some() {
                format!("{}   ·   {folder}", tr("目标世界"))
            } else {
                match self.view {
                    View::Installed => format!("{}   ·   {folder}", tr("数据包")),
                    View::Catalog => "Modrinth".to_owned(),
                    View::Versions => self.project.clone(),
                    View::Sources => tr("从其他世界或共享目录复制").to_owned(),
                }
            };
            let space = if nested { 82. } else { 42. };
            let mut label = top;
            label.max.x -= space;
            line(ui, label, &title, 17., true, TEXT, Align::Min);
            if let Some(model) = &self.model {
                let mut parts = vec![format!("Minecraft {}", model.target.item.version)];
                if let Some(format) = model.format {
                    parts.push(format!("{} {format}", tr("数据包格式")));
                }
                if self.view == View::Installed && !nested {
                    parts.push(format!("{} {} / {}", tr("已启用"), model.active, model.rows.len()));
                }
                ui.colored_label(MUTED, parts.join("   ·   "));
            }
            if let Some(task) = &self.task {
                let progress = task.job.snapshot();
                let row = widgets::slot(ui, 34.);
                let mut text = row;
                text.max.x -= 44.;
                line(ui, text, &progress.phase, 14., false, MINT, Align::Min);
                let ratio =
                    (progress.total > 0).then(|| progress.done as f32 / progress.total as f32);
                widgets::progress(
                    ui,
                    "pack-transfer",
                    rect(text.left(), text.bottom() - 2., text.width(), 3.),
                    ratio,
                );
                if tool(ui, row, 0, "stop", tr("取消操作"), true) {
                    self.task = None;
                }
            }
            if !self.error.is_empty() {
                ui.add(Label::new(RichText::new(&self.error).color(ERROR)).truncate())
                    .on_hover_text(&self.error);
            }
            let Some(model) = self.model.clone() else {
                if idle && design::icon(ui, "refresh", tr("重新读取数据包")).clicked() {
                    action = Some(Action::Refresh);
                }
                return;
            };
            ui.separator();
            let height = (screen.height() - 265.).clamp(95., 419.);
            ui.add_enabled_ui(idle, |ui| {
                if self.confirm.is_some() || self.ready.is_some() {
                    self.preview(ui, &model, height, &mut action);
                } else {
                    match self.view {
                        View::Installed => self.installed(ui, &model, height, &mut action),
                        View::Catalog => self.catalog(ui, height, &mut action),
                        View::Sources | View::Versions => self.choices(ui, height, &mut action),
                    }
                }
            });
        });
        if close || modal.should_close() {
            return false;
        }
        if let Some(action) = action
            && self.task.is_none()
        {
            if let Err(error) = self.act(ctx, game, world, action) {
                self.report(error);
            }
            ctx.request_repaint();
        }
        true
    }
}

mod list;
use list::needs_confirmation;
