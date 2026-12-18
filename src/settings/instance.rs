//! 每个实例窗口都有自己的功能侧栏、列表、筛选条件和后台任务，切换主界面实例不会改变操作目标。
use crate::locale::tr;
use super::{Command, Dialog, Page, components, logs, media, mod_import, notes, saves, widgets};
use crate::{
    app::{Browser, Launcher, LogView, ModList},
    design::{
        ACCENT_FILL, BG, DIVIDER, HOVER, MINT, MUTED, TEXT, Tone, btn, centered, glyph, hit, line,
        liquid, rect,
    },
    library::Instance,
    packs::{Kind, Source},
};
use anyhow::{Context as _, Result};
use egui::*;

/// 从上到下沿用玩家熟悉的顺序。设置是一个入口，返回时仍定位到上次打开的偏好标签。
const PAGES: [(Page, &str, &str); 11] = [
    (Page::Live, "terminal", "Minecraft 日志"),
    (Page::Version, "release", "版本"),
    (Page::Mods, "mods", "Mod"),
    (Page::Resources, "brush", "资源包"),
    (Page::Shaders, "prism", "光影包"),
    (Page::Notes, "notes", "备注"),
    (Page::Worlds, "world", "世界"),
    (Page::Servers, "server", "服务器"),
    (Page::Screenshots, "photo", "截图"),
    (Page::Game, "gear", "设置"),
    (Page::Logs, "log", "其他日志"),
];

pub(super) struct Tools {
    target: Instance,
    import: mod_import::Import,
    preference: Option<Page>,
    pub components: components::Components,
    pub mods: Option<ModList>,
    live: Option<LogView>,
    history: logs::Archive,
    pub notes: Option<notes::Notes>,
    pub media: media::Media,
    // 资源包和光影包只保留一份可见的在线目录。切换来源或离开页面即释放缩略图及查询任务。
    pub catalog: Option<Box<Browser>>,
    saves: saves::Saves,
}

impl Tools {
    /// 列表按需加载。这里只保存窗口打开时的目录身份，游戏版本始终取最新的实例记录。
    pub(super) fn new(item: &Instance) -> Self {
        Self {
            target: item.clone(),
            import: Default::default(),
            preference: None,
            components: Default::default(),
            mods: None,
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

/// 固定十一行。最小窗口高度时收紧垂直间隔，分隔处分组留白，选中底色向两侧展开。
pub(super) fn sidebar(ui: &mut Ui, body: &mut Rect, dialog: &mut Dialog) {
    let tools = dialog.tools.as_mut().expect("实例管理窗口有自己的状态");
    // 首页快捷入口也能跳转到偏好页，此时不再持有原先的项目详情。
    if !matches!(dialog.page, Page::Resources | Page::Shaders) {
        tools.catalog = None;
    }
    let width = if body.width() >= 880. { 166. } else { 149. };
    let rail = rect(body.left(), body.top(), width, body.height());
    body.min.x = rail.right();
    ui.painter().rect_filled(
        rail,
        CornerRadius {
            sw: 11,
            ..Default::default()
        },
        BG,
    );
    ui.painter()
        .vline(rail.right(), rail.y_range(), Stroke::new(1_f32, DIVIDER));
    let gap = if rail.height() >= 500. { 10. } else { 6. };
    let step = ((rail.height() - 20. - gap * 2.) / PAGES.len() as f32).min(46.);
    let slot = |i: usize| {
        let groups = (i >= 5) as u8 + (i >= 9) as u8;
        rect(
            rail.left() + 8.,
            rail.top() + 10. + step * i as f32 + gap * f32::from(groups),
            width - 16.,
            step - 4.,
        )
    };
    for i in [5, 9] {
        ui.painter().hline(
            rail.shrink(15.).x_range(),
            slot(i).top() - gap / 2. - 2.,
            Stroke::new(1_f32, DIVIDER),
        );
    }
    let current = if dialog.page.preference() {
        tools.preference = Some(dialog.page);
        Page::Game
    } else {
        dialog.page
    };
    for (i, (page, icon, label)) in PAGES.into_iter().enumerate() {
        let label = tr(label);
        let row = slot(i);
        let response = hit(ui, row, ("instance-section", page), "");
        let selected = page == current;
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, label)
        });
        let hover = response.hovered() || response.has_focus();
        liquid::hover(ui, response.id, row, hover && !selected, HOVER);
        let amount = liquid::ease(ui.ctx(), response.id.with("selected"), selected);
        if amount > 0. {
            ui.painter().rect_filled(
                row.shrink2(vec2(8., 2.) * (1. - amount)),
                9,
                ACCENT_FILL.gamma_multiply(amount),
            );
        }
        let fg = liquid::mix(if hover { TEXT } else { MUTED }, MINT, amount);
        glyph(
            ui,
            icon,
            centered(row.left_center() + vec2(19., 0.), 18.),
            fg,
        );
        line(
            ui,
            rect(row.left() + 36., row.top(), row.width() - 38., row.height()),
            label,
            14.,
            selected,
            if selected { MINT } else { TEXT },
            Align::Min,
        );
        if !selected && response.clicked() {
            tools.catalog = None;
            // 重返目录时发现游戏刚写入的日志，沿用上次的文件选择和搜索词。
            if page == Page::Logs {
                tools.history.invalidate();
            }
            dialog.page = if page == Page::Game {
                tools.preference.unwrap_or(Page::Game)
            } else {
                page
            };
            // 离页时旧错误不应遮住新内容，保存失败由统一的离页检查恢复原页面及警告。
            dialog.error.clear();
            ui.ctx().request_repaint();
        }
    }
}

/// 来源栏与标题共用宽度定义，最小窗口下也为长实例名保留独立的裁剪区。
pub(super) const MEDIA_TABS: f32 = 348.;

/// 资源包和光影包在当前窗口内切换来源，两个在线目录都沿用当前实例作为安装目标。
fn media_sources(
    ui: &Ui,
    top: Rect,
    app: &mut Launcher,
    item: &Instance,
    kind: Kind,
    tools: &mut Tools,
) {
    let track = rect(
        top.right() - 92. - MEDIA_TABS,
        top.center().y - 19.,
        MEDIA_TABS,
        38.,
    );
    ui.painter().rect_filled(track, 19, BG);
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
    let selected = tools.catalog.as_ref().map(|b| b.source());
    if let Some(i) = tabs.iter().position(|(s, ..)| *s == selected) {
        liquid::selection(ui, ui.id().with("media-sources"), slot(i), ACCENT_FILL);
    }
    for (i, (source, icon, label, hint)) in tabs.into_iter().enumerate() {
        let active = source == selected;
        if btn(
            ui,
            slot(i),
            icon,
            label,
            hint,
            if active { Tone::Selected } else { Tone::Tab },
        )
        .clicked()
            && !active
        {
            // 进入在线目录时停止加载本地图片，清单和筛选词继续保留。
            if selected.is_none() {
                tools.media.leave(if kind == Kind::Resource {
                    Page::Resources
                } else {
                    Page::Shaders
                });
            }
            // 只在打开来源时发起查询。资源包和光影包按游戏版本过滤，无需先装模组加载器。
            tools.catalog =
                source.map(|src| Box::new(Browser::media(ui.ctx(), &app.lib, src, item, kind)));
            ui.ctx().request_repaint();
        }
    }
}

/// 本地文件管理与在线目录共用游戏目标，切换回已安装页即可继续管理本地内容。
pub(super) fn header_action(
    ui: &Ui,
    top: Rect,
    app: &mut Launcher,
    dialog: &mut Dialog,
    next: &mut Option<(Instance, Command)>,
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
    let tools = dialog.tools.as_deref_mut().expect("实例窗口持有目录状态");
    if kind != Kind::Mod {
        media_sources(ui, top, app, &item, kind, tools);
        return;
    }
    let busy = app.instance_busy(&item);
    let area = rect(top.right() - 202., top.center().y - 17., 116., 34.);
    {
        let icon = centered(area.left_center() - vec2(24., 0.), 34.);
        match tools.import.show(ui, icon, &item, busy) {
            Ok(true) => {
                // 侧栏与独立的模组管理页可能同时打开，同一批导入只发布一次，两处都更新。
                if let Some(list) = &mut tools.mods {
                    list.after_change(ui.ctx(), &app.lib.root, &item);
                }
                app.refresh_installed(&item);
                dialog.error.clear();
            }
            Ok(false) => (),
            Err(error) => {
                dialog.error = format!("{error:#}");
                eprintln!("本地模组导入失败，{}", dialog.error);
                ui.ctx().request_repaint();
            }
        }
    }
    if !busy
        && btn(
            ui,
            area,
            "download",
            tr("下载模组"),
            tr("浏览可下载的项目"),
            Tone::Active,
        )
        .clicked()
    {
        *next = Some((item, Command::DownloadMods));
        dialog.closed = true;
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
    let busy = app.instance_busy(&item);
    let page = dialog.page;
    let mut pane = widgets::pane(ui, area, ("instance-content", page));
    let ui = &mut pane;
    let tools = dialog.tools.as_deref_mut().context("当前窗口没有实例。")?;
    match page {
        Page::Live => {
            let view = tools.live.get_or_insert_with(|| LogView::new(&item.id));
            app.console_body(ui, view, true);
        }
        Page::Version => {
            if let Some(action) = tools
                .components
                .show(ui, area, &item, busy, app.lib.mirror())?
            {
                *next = Some((item, Command::Version(action)));
            }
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
                tools.media.resources(ui, area, &item, busy)?
            } else {
                tools.media.shaders(ui, area, &item, busy)?
            };
            if let Some(batch) = request {
                *next = Some((item, Command::Media(batch)));
            }
        }
        Page::Screenshots => tools.media.screenshots(ui, area, &item, busy)?,
        Page::Notes => notes::show(ui, area, dialog, &app.lib)?,
        Page::Worlds | Page::Servers => {
            if page==Page::Worlds { tools.saves.worlds(ui,area,&item,busy)?; }
            else { tools.saves.servers(ui,area,&item,busy)?; }
            if let Some(target)=tools.saves.take_quick(){ *next=Some((item,Command::Quick(target))); }
        }
        Page::Logs => tools.history.show(ui, area, &item)?,
        _ => unreachable!("偏好页由设置框架绘制"),
    }
    Ok(())
}
