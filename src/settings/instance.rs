//! 实例设置页独立管理功能侧栏、列表、筛选条件和后台任务，切换主界面实例不会改变操作目标。
mod config;
use super::{Command, Dialog, Page, components, logs, media, notes, saves, widgets};
use crate::locale::tr;
use crate::{
    app::{Browser, Launcher, LogView, ModCatalog, ModList},
    design::{ACCENT_FILL, BG, CORNER_RADIUS, MUTED, Tone, btn, line, liquid, rect},
    library::Instance,
    packs::{Kind, Source},
};
use anyhow::{Context as _, Result};
use egui::*;

pub(super) struct Tools {
    target: Instance,
    pub components: components::Components,
    pub mods: Option<ModList>,
    // 模组下载只接管当前栏目的正文，主窗口的模组管理页与当前选择保持原样。
    pub mod_catalog: Option<(Source, ModCatalog)>,
    // 配置与模组在线目录互斥，打开配置不丢弃已安装清单和筛选状态。
    config: Option<config::Editor>,
    live: Option<LogView>,
    history: logs::Archive,
    pub notes: Option<notes::Notes>,
    pub media: media::Media,
    // 资源包和光影包只保留一份可见的在线目录。切换来源或离开页面即释放缩略图及查询任务。
    pub catalog: Option<Box<Browser>>,
    saves: saves::Saves,
}

impl Tools {
    pub(super) fn pending_blocks(&self) -> bool {
        self.saves.pending_blocks()
    }

    /// 列表按需加载。这里只保存窗口打开时的目录身份，游戏版本始终取最新的实例记录。
    pub(super) fn new(item: &Instance) -> Self {
        Self {
            target: item.clone(),
            components: Default::default(),
            mods: None,
            mod_catalog: None,
            config: None,
            live: None,
            history: Default::default(),
            notes: None,
            media: Default::default(),
            catalog: None,
            saves: Default::default(),
        }
    }
    pub(super) fn targets(&self, item: &Instance) -> bool {
        self.target.same_directory(item)
    }
}

/// 侧栏和首页快捷入口共用切换后的清理逻辑，目录状态只属于当前资源类型。
impl Tools {
    /// 顶栏返回和编辑器自己的返回按钮共用层级，先退出预览和文件，最后回到已安装。
    pub(super) fn back_config(&mut self) -> bool {
        let Some(editor) = &mut self.config else {
            return false;
        };
        if editor.back() {
            self.config = None;
        }
        true
    }

    /// 离页时不猜测尚未完成的数字或原文，要求用户先修正、应用或明确放弃。
    pub(super) fn guard_config(&self) -> Result<()> {
        if let Some(editor) = &self.config {
            editor.guard()?;
        }
        Ok(())
    }

    pub(super) fn enter(&mut self, next: Page) {
        self.catalog = None;
        // 离开模组栏目释放未完成的目录查询，已提交的安装任务仍由主窗口负责。
        if next != Page::Mods {
            self.mod_catalog = None;
            if self.guard_config().is_ok() {
                self.config = None;
            }
        }
        // 重返目录时发现游戏刚写入的日志，沿用上次的文件选择和搜索词。
        if next == Page::Logs {
            self.history.invalidate();
        }
    }
}

/// 依据正文标题栏的实际可用宽度折叠来源文字，避免挤占左侧标题或目录按钮。
pub(super) fn media_width(top: Rect) -> f32 {
    if top.width() < 650. { 138. } else { 348. }
}

/// 资源包与光影包共享来源栏，返回已安装列表和切换平台均由当前栏目处理。
fn sources(ui: &Ui, top: Rect, selected: Option<Source>) -> Option<Source> {
    let width = media_width(top);
    let track = rect(top.right() - 58. - width, top.center().y - 19., width, 38.);
    ui.painter().rect_filled(track, CORNER_RADIUS, BG);
    let slot = |i: usize| {
        let w = (track.width() - 6.) / 3.;
        rect(track.left() + 3. + w * i as f32, track.top() + 3., w, 32.)
    };
    let tabs = [
        (None, "folder", tr("已安装"), tr("查看本地文件")),
        (
            Some(Source::Modrinth),
            "mountain",
            "Modrinth",
            tr("从 Modrinth 直接下载并安装"),
        ),
        (
            Some(Source::CurseForge),
            "package",
            "CurseForge",
            tr("从 CurseForge 直接下载并安装"),
        ),
    ];
    if let Some(i) = tabs.iter().position(|(s, ..)| *s == selected) {
        liquid::selection(ui, ui.id().with("media-sources"), slot(i), ACCENT_FILL);
    }
    for (i, (source, icon, label, hint)) in tabs.into_iter().enumerate() {
        let active = source == selected;
        if btn(
            ui,
            slot(i),
            icon,
            if width < 200. { "" } else { label },
            hint,
            if active { Tone::Selected } else { Tone::Tab },
        )
        .clicked()
            && !active
        {
            ui.ctx().request_repaint();
            return source;
        }
    }
    selected
}

/// 设置中的模组来源始终绑定当前对话框实例，不会改写独立模组页的来源和选中项。
fn browse_mods(ctx: &Context, tools: &mut Tools, app: &Launcher, item: &Instance, source: Source) {
    let (current, catalog) = tools.mod_catalog.get_or_insert_with(|| {
        (source, ModCatalog::new(item, true))
    });
    *current = source;
    catalog.select(ctx, &app.lib, item, source);
    ctx.request_repaint();
}

/// 本地文件管理与在线目录共用游戏目标，切换回已安装页即可继续管理本地内容。
pub(super) fn header_action(
    ui: &mut Ui,
    top: Rect,
    app: &mut Launcher,
    dialog: &mut Dialog,
) {
    let kind = match dialog.page {
        Page::Mods => Kind::Mod,
        Page::Resources => Kind::Resource,
        Page::Shaders => Kind::Shader,
        _ => return,
    };
    let Some(item) = app.lib.instance(&dialog.scope).cloned() else {
        return;
    };
    let tools = dialog.tools.as_deref_mut().expect("实例设置持有目录状态");
    if kind != Kind::Mod {
        let selected = tools.catalog.as_ref().map(|b| b.source());
        let source = sources(ui, top, selected);
        if source != selected {
            // 进入在线目录时停止加载本地图片，清单和筛选词继续保留。
            if selected.is_none() {
                tools.media.leave(dialog.page);
            }
            tools.catalog = source.map(|src| {
                Box::new(Browser::media(ui.ctx(), &app.lib, src, &item, kind))
            });
        }
        return;
    }
    // 配置的路径、返回和刷新占用来源栏原有空间，窄窗口也保持完整的操作区。
    if let Some(editor) = &mut tools.config {
        if editor.header(ui, top, &item) {
            tools.back_config();
        }
        return;
    }
    // 空目录的两个来源放在内容区中央，避免在标题栏重复提供同一操作。
    let current = tools.mod_catalog.as_ref().map(|(source, _)| *source);
    let empty = current.is_none() && tools.mods.as_ref().is_none_or(ModList::empty);
    let width = ModCatalog::source_width(top.width());
    let right = top.right() - 16.;
    let track = rect(right - width, top.center().y - 19., width, 38.);
    if !empty {
        let enabled = current.is_some()
            || (app.instance_access(&item).can_add()
                && !tools.mods.as_ref().is_some_and(ModList::importing));
        let next = ModCatalog::sources(ui, track, current, enabled);
        if next != current {
            if let Some(source) = next {
                browse_mods(ui.ctx(), tools, app, &item, source);
            } else {
                // 回到本地清单时重扫原目录，保留滚动位置、搜索与分类。
                tools.mod_catalog = None;
                if let Some(list) = &mut tools.mods {
                    list.reload(ui.ctx(), &app.lib.root, &item);
                }
            }
            return;
        }
    }
    // 设置顶栏已显示实例名，在此显示兼容版本。在线模式复用更换加载器的校验与交互。
    let left = top.left() + 100.;
    let mut end = if empty { right } else { track.left() - 14. };
    if current.is_none() {
        let width = if end - left > 308. { 94. } else { 36. };
        let action = rect(end - width, top.center().y - 18., width, 36.);
        if btn(
            ui,
            action,
            "settings",
            if width > 36. { tr("配置") } else { "" },
            tr("编辑模组配置"),
            Tone::Plain,
        )
        .clicked()
        {
            tools.config = Some(config::Editor::new(ui.ctx(), &item));
            ui.ctx().request_repaint();
            return;
        }
        end = action.left() - 10.;
    }
    let details = rect(left, top.center().y - 19., end - left, 38.);
    if let Some((source, catalog)) = &mut tools.mod_catalog {
        if catalog.details(ui, details, app, &item, Some(*source)) {
            catalog.change_loader(app, &item, *source);
        }
    } else {
        let version = format!("Minecraft {}", item.version);
        line(ui, details, &version, 14., false, MUTED, Align::Max);
    }
}

/// 只有实际打开功能时才扫描对应目录，不在所有实例上预读存档或解码截图。
pub(super) fn show(
    ui: &mut Ui,
    area: Rect,
    app: &mut Launcher,
    dialog: &mut Dialog,
    next: &mut Option<(Instance, Command)>,
) -> Result<()> {
    let item = app
        .lib
        .instance(&dialog.scope)
        .context("找不到此实例。")?
        .clone();
    let access = app.instance_access(&item);
    let busy = access.busy();
    let page = dialog.page;
    let mut pane = widgets::pane(ui, area, ("instance-content", page));
    let ui = &mut pane;
    let tools = dialog.tools.as_deref_mut().context("当前窗口没有实例。")?;
    // 各类内容只对更换来源的正文做过渡，切换目录时保持标题与侧栏位置。
    if page == Page::Mods {
        let source = tools.mod_catalog.as_ref().map(|(source, _)| *source);
        liquid::page(ui, "mod-source", (tools.config.is_some(), source));
    } else if matches!(page, Page::Resources | Page::Shaders) {
        let source = tools.catalog.as_ref().map(|catalog| catalog.source());
        liquid::page(ui, "media-source", source);
    }
    match page {
        Page::Live => {
            let view = tools.live.get_or_insert_with(|| LogView::new(&item.id));
            app.console_body(ui, view, true);
        }
        Page::Version => {
            // 用户可以直接从既有实例进入版本管理，不依赖先打开添加实例页。
            crate::game::catalog::warm(&app.lib.root, ui.ctx());
            if let Some(action) = tools.components.show(
                ui,
                area,
                &item,
                busy,
                &app.lib,
            )? {
                *next = Some((item, Command::Version(action)));
            }
        }
        Page::Mods if tools.config.is_some() => {
            let editor = tools.config.as_mut().expect("配置编辑器已打开");
            editor.show(ui, area, &app.lib.root, &item, busy);
        }
        Page::Mods if tools.mod_catalog.is_some() => {
            let (source, catalog) = tools.mod_catalog.as_mut().expect("模组来源已选中");
            catalog.show(app, ui, area, &item, *source);
        }
        Page::Mods => {
            // 复用完整的已安装模组列表与确认流程，避免出现两份更新策略。
            let list = tools.mods.get_or_insert_with(|| {
                let mut list = ModList::default();
                list.reload(ui.ctx(), &app.lib.root, &item);
                list
            });
            list.show(app, ui, area, &item, true);
            app.mod_dialog_for(ui.ctx(), list);
            // 空列表也可直达任一平台。仍由设置容器接管安装与返回，不改变主页面。
            if let Some(source) = list.offer_sources(ui, area, true, access.can_add()) {
                browse_mods(ui.ctx(), tools, app, &item, source);
            }
        }
        Page::Resources | Page::Shaders if tools.catalog.is_some() => {
            let catalog = tools.catalog.as_mut().expect("正在显示在线目录");
            // 让详情页、图片预览先处理返回键。列表页再次按 Esc 回到已安装，保留当前实例窗口。
            ui.push_id(("online", catalog.source()), |ui| {
                catalog.page(app, ui, area)
            });
            if crate::design::accepts_shortcuts(ui)
                && !ui.ctx().wants_keyboard_input()
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
            {
                tools.catalog = None;
                ui.ctx().request_repaint();
            }
        }
        Page::Resources | Page::Shaders => {
            // 文件选择和确认留在当前页面，后台只接收这一刻核对过的清单。
            let request = if page == Page::Resources {
                tools.media.resources(ui, area, &item, access)?
            } else {
                tools.media.shaders(ui, area, &item, access)?
            };
            if let Some(batch) = request {
                *next = Some((item, Command::Media(batch)));
            }
        }
        Page::Screenshots => tools.media.screenshots(ui, area, &item, access)?,
        Page::Notes => notes::show(ui, area, dialog, &app.lib)?,
        Page::Worlds | Page::Servers => {
            if page == Page::Worlds {
                tools.saves.worlds(ui, area, &item, busy, &mut app.studio.edits)?;
            } else {
                tools.saves.servers(ui, area, &item, busy)?;
            }
            if let Some(target) = tools.saves.take_quick() {
                *next = Some((item, Command::Quick(target)));
            }
        }
        Page::Logs => tools.history.show(ui, area, &item)?,
        _ => unreachable!("偏好页由设置框架绘制"),
    }
    Ok(())
}
