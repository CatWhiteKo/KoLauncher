//! 设置页的一级导航。两个作用域共享三个运行偏好，实例工具和全局服务分别列出。
use super::{Dialog, Page, widgets};
use crate::{
    design::{
        self, SURFACE, CORNER_RADIUS, DIVIDER, MINT, MUTED, SELECTED, TEXT, centered, face, glyph, line,
        liquid, rect, scene,
    },
    locale::tr,
};
use egui::*;

// 只维护一份页面顺序，行图标、悬停提示和当前页标题均取自同一页面。
const GAME: &[Page] = &[Page::Game, Page::Java, Page::Jvm];
const GLOBAL: &[&[Page]] = &[
    GAME,
    &[Page::Behavior, Page::ModOptions, Page::Folders],
    &[Page::Downloads, Page::Network, Page::Services],
    &[Page::Launcher, Page::Studio, Page::About],
];
// 两个作用域让三项常用设置保持在相同位置；实例的实时日志和归档日志放在同一组。
const INSTANCE: &[&[Page]] = &[
    GAME,
    &[Page::Version, Page::Mods, Page::Resources, Page::Shaders],
    &[Page::Worlds, Page::Servers, Page::Screenshots, Page::Notes],
    &[Page::Live, Page::Logs],
];

/// 直接根据组内首项取名，保证侧栏重新排序后标题仍跟着自己的栏目。
fn section(first: Page) -> &'static str {
    let (zh, en) = match first {
        Page::Game => ("游戏运行", "Game runtime"),
        Page::Behavior => ("实例与资源", "Instances & content"),
        Page::Downloads => ("网络与服务", "Connections"),
        Page::Launcher => ("应用", "Application"),
        Page::Version => ("实例内容", "Content"),
        Page::Worlds => ("世界与记录", "Worlds & media"),
        Page::Live => ("日志", "Logs"),
        _ => unreachable!("导航分组缺少标题"),
    };
    if crate::locale::english() { en } else { zh }
}

/// 命令面板沿用真实侧栏顺序与译名，新增设置只需要注册一次。
pub(crate) fn pages(instance: bool) -> impl Iterator<Item = Page> {
    let groups = if instance { INSTANCE } else { GLOBAL };
    groups.iter().flat_map(|group| group.iter().copied())
}

impl Page {
    pub(crate) fn item(self) -> (&'static str, &'static str) {
        let en = crate::locale::english();
        let (icon, name) = match self {
            Self::Behavior => ("settings", if en { "Instances" } else { "实例管理" }),
            Self::Folders => ("folder", if en { "Folders" } else { "公共文件夹" }),
            Self::ModOptions => (
                "mods",
                if en {
                    "Mods & packs"
                } else {
                    "模组与整合包"
                },
            ),
            Self::Services => ("server", if en { "Services" } else { "服务" }),
            Self::Network => (
                "globe",
                if en {
                    "Network & proxy"
                } else {
                    "网络与代理"
                },
            ),
            Self::Game => ("screen", "游戏"),
            Self::Java => ("java", "Java"),
            Self::Jvm => ("memory", "内存与 JVM"),
            Self::Downloads => ("download", "下载"),
            Self::Launcher => ("gear", "启动器"),
            Self::Studio => ("grid", "工具"),
            Self::About => ("shield", "关于"),
            Self::Live => ("terminal", "Minecraft 日志"),
            Self::Version => ("release", "版本"),
            Self::Mods => ("mods", "模组"),
            Self::Resources => ("brush", "资源包"),
            Self::Shaders => ("prism", "光影包"),
            Self::Notes => ("notes", "备注"),
            Self::Worlds => ("world", "世界"),
            Self::Servers => ("server", "服务器"),
            Self::Screenshots => ("photo", "截图"),
            Self::Logs => ("log", "其他日志"),
        };
        (icon, tr(name))
    }

    /// 正文标题明确可修改的范围。实例管理页沿用现有的功能名称。
    pub(super) fn heading(self) -> &'static str {
        match self {
            Self::Game => tr("游戏偏好"),
            Self::Java => tr("Java 运行环境"),
            Self::Downloads => tr("下载"),
            Self::Launcher => tr("启动器设置"),
            Self::Studio => tr("工具箱"),
            Self::About => tr("关于 KoLauncher"),
            _ => self.item().1,
        }
    }
}

/// 在底部空白中绘制阶梯状山脊和松林。所有颜色跟随主题，独立于首页的全景图缓存。
fn valley(ui: &Ui, rail: Rect, free: f32) {
    // 只使用末项之后的空白。随高度按整像素缩放，常规窗口也能看到山脊，矮窗优先保留导航。
    let unit = (rail.width() / 42.).min(free / 25.).floor();
    if unit < 3. {
        return;
    }
    // 采用整格坐标，左右各留一格以上，避免任何色块越过窗口圆角。
    let base = pos2(rail.center().x - 20. * unit, rail.bottom() - 4. * unit);
    let block = |x: i32, y: i32, width: i32, height: i32, color| {
        let origin = base + vec2(x as f32, -(y + height) as f32) * unit;
        ui.painter().rect_filled(
            Rect::from_min_size(origin, vec2(width as f32, height as f32) * unit),
            0,
            color,
        );
    };
    // 方形落日与云带置于山后，山谷两端逐渐抬升。
    block(25, 11, 5, 5, design::AMBER);
    for (x, y, w) in [(4, 16, 6), (9, 17, 4), (22, 13, 5), (33, 19, 3)] {
        block(x, y, w, 1, DIVIDER);
    }
    for (i, h) in [
        5, 6, 7, 9, 10, 12, 13, 11, 9, 8, 6, 5, 5, 6, 7, 8, 10, 9, 8, 7,
    ]
    .into_iter()
    .enumerate()
    {
        block(i as i32 * 2, 0, 2, h, DIVIDER);
    }
    // 两侧松树遮挡远景，最后以底板色切出近景轮廓。
    for (x, h) in [(3, 13), (8, 10), (15, 7), (32, 9), (36, 12)] {
        block(x, 0, 1, h, SELECTED);
        for i in 1..=3 {
            block(x - i, h - 1 - i * 2, 2 * i + 1, 2, SELECTED);
        }
    }
    for (i, h) in [6, 5, 4, 3, 2, 1, 2, 3, 4, 5].into_iter().enumerate() {
        block(i as i32 * 4, 0, 4, h, SELECTED);
        block(i as i32 * 4, 0, 4, h / 2, SURFACE);
    }
}

/// 每行有稳定的键盘焦点，收起时图标仍保留完整的可访问名称和鼠标提示。
fn entry(ui: &Ui, row: Rect, page: Page, current: Page, compact: bool) -> bool {
    let (icon, label) = page.item();
    let selected = page == current;
    let response = design::hit(
        ui,
        row,
        ("settings-page", page),
        if compact { label } else { "" },
    );
    response
        .widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, label));
    let hover = response.hovered() || response.has_focus();
    // 板外导航始终是白字。当前项用首页同款金色短线和细轮廓；画面再亮也由目录光区承托。
    let immersive = scene::active();
    let heat = liquid::ease(ui.ctx(), response.id.with("entry-heat"), hover);
    let (ink, focus) = if immersive {
        let amount = liquid::ease(ui.ctx(), response.id.with("selected"), selected);
        let base = row.shrink(liquid::feedback(ui, &response));
        liquid::hover(ui, response.id, base, hover && !selected, Color32::from_white_alpha(21));
        if amount > 0. {
            let (plate, edge) = scene::marker(base, false, amount);
            ui.painter().add(plate);
            ui.painter().add(edge);
        }
        (liquid::mix(scene::QUIET, scene::INK, amount.max(heat)), scene::INK)
    } else {
        let amount = liquid::rail_item(ui, &response, row, selected);
        (liquid::mix(liquid::mix(MUTED, TEXT, heat), MINT, amount), MINT)
    };
    if response.has_focus() {
        ui.painter()
            .rect_stroke(row, CORNER_RADIUS, Stroke::new(1_f32, focus), StrokeKind::Inside);
    }
    // 宽栏给每一组留出同一条图标轴。窄栏只收起文字，真实的版本方块和世界缩略图不受导航键影响。
    if compact || immersive {
        let key = match (immersive, page) {
            (true, Page::Version) => "line-cube",
            (true, Page::Worlds) => "line-world",
            _ => icon,
        };
        let center = if compact { row.center() } else { row.left_center() + vec2(23., 0.) };
        let tint = if immersive && selected { scene::GOLD } else { ink };
        glyph(ui, key, centered(center, 18. + 1.5 * heat), tint);
    }
    if !compact {
        let text = if immersive {
            row.with_min_x(row.left() + 43.).with_max_x(row.right() - 8.)
        } else {
            row.shrink2(vec2(12., 0.))
        };
        line(ui, text, label, 15., selected, ink, Align::Min);
        if response.hovered()
            && ui.painter().layout_no_wrap(label.into(), face(15., selected), TEXT).size().x > text.width()
        {
            return response.on_hover_text(label).clicked() && !selected;
        }
    }
    response.clicked() && !selected
}

/// 侧栏占满窗口高度。宽度不足时收起文字，高度不足时让导航独立滚动。
pub(super) fn sidebar(ui: &mut Ui, body: &mut Rect, dialog: &mut Dialog) {
    // 展开时给英文粗体标签和两侧热区留足宽度，宽屏下侧栏不跟着窗口无限增长。
    let immersive = scene::active();
    let width = if immersive {
        (body.width() * 0.19).clamp(206., 250.)
    } else {
        (body.width() * 0.18).clamp(196., 248.)
    };
    // 与实例库一样优先给右侧留出 730，放不下完整侧栏时直接沿用 60 宽的图标栏。
    let compact = !design::theme::room_for_columns(ui.ctx(), "settings", body.width(), 196. + 730.);
    // 以目标宽度布局，图标和文字按滑动边界裁剪。不同设置窗口各自保持进度。
    let wide = rect(body.left(), body.top(), width, body.height());
    let visible = liquid::rail(ui, "settings-rail", wide, compact);
    let rail = if compact {
        wide.with_max_x(wide.left() + 60.)
    } else {
        wide
    };
    // 给目录留独立的一道透景间距。只有可用宽度足够时才展开文字，不与右侧表单相压。
    let gap = if immersive { scene::gutter(*body).min(20.) } else { 0. };
    body.min.x = rail.right() + gap;
    let clip = ui.clip_rect();
    // 两种设置都与主标题栏直接相接，无需重复绘制标题、应用标识和窗口圆角。
    let global = dialog.scope.is_empty();
    if !immersive {
        ui.painter().rect_filled(visible, 0, SURFACE);
        ui.painter().vline(
            visible.right(),
            visible.y_range(),
            Stroke::new(1_f32, DIVIDER),
        );
    }
    ui.shrink_clip_rect(visible.intersect(rail));
    let groups = if global { GLOBAL } else { INSTANCE };
    // 每组共用相同的行距。仅当总高度超过视口时才需要滚动条。
    // 横向半屏先收紧上下边距和分隔线，图标栏保持固定热区，展开后两边留白随栏宽增长。
    let short = rail.height() < 500.;
    let side = if immersive {
        0.
    } else if compact {
        7.
    } else {
        (rail.width() * 0.05).round()
    };
    let list = rail.shrink2(vec2(side, if short { 7. } else { 12. }));
    let gap = if short {
        10.
    } else {
        (rail.height() * 0.024).clamp(14., 28.)
    };
    let count = groups.iter().map(|group| group.len()).sum::<usize>() as f32;
    // 组名先于可点击行让出高度。只剩图标时使用分隔线，各组不占用额外的标题行。
    let labels = !compact && list.height() >= count * 34. + groups.len() as f32 * 26.;
    let label_height = (list.height() * 0.044).clamp(26., 34.);
    let space = if labels {
        label_height * groups.len() as f32
    } else {
        gap * (groups.len() - 1) as f32
    };
    // 矮窗优先容纳实例设置的全部 13 项；高窗逐渐放宽行距，剩余空间仍交给底部山景。
    let minimum = if compact { 27. } else { 30. };
    let maximum = (rail.height() * 0.052).clamp(43., 50.);
    let step = ((list.height() - space) / count).clamp(minimum, maximum);
    let free = list.height() - count * step - space;
    if !compact && !immersive {
        valley(ui, rail, free);
    }
    let mut pane = widgets::pane(ui, list, "settings-navigation");
    let mut next = None;
    // 直接从首页进入短窗口底部的偏好时，把选中行滚入视口，后续允许自由滚动。
    let state = pane.id().with("last-visible");
    let reveal = ui.ctx().data_mut(|data| {
        let changed = data.get_temp::<(Page, Vec2)>(state) != Some((dialog.page, list.size()));
        data.insert_temp(state, (dialog.page, list.size()));
        changed
    });
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(&mut pane, |ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            for (i, group) in groups.iter().enumerate() {
                if labels {
                    // 以实际字宽为起点补一段分隔线，英文标题较长时仅保留文字。
                    let (r, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), label_height), Sense::hover(),
                    );
                    let title = section(group[0]);
                    let label = r.shrink2(vec2(14., 0.));
                    let width = ui.painter().layout_no_wrap(title.into(), face(12., true), MUTED).size().x;
                    let quiet = if immersive { scene::QUIET.gamma_multiply(0.84) } else { MUTED };
                    line(ui, label, title, 12., true, quiet, Align::Min);
                    let from = label.left() + width + 10.;
                    if !immersive && from + 12. < label.right() {
                        ui.painter().hline(from..=label.right(), label.center().y, Stroke::new(1_f32, DIVIDER));
                    }
                } else if i > 0 {
                    let (r, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), gap), Sense::hover());
                    ui.painter().hline(
                        r.shrink2(vec2(9., 0.)).x_range(),
                        r.center().y,
                        Stroke::new(1_f32, if immersive { Color32::from_white_alpha(45) } else { DIVIDER }),
                    );
                }
                for &page in *group {
                    let (r, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), step), Sense::hover());
                    // 在小尺寸下尽量利用整行，给键盘焦点和鼠标点击保留连续的命中区。
                    let inset = if step < 34. { 1. } else { 2. };
                    if entry(ui, r.shrink2(vec2(2., inset)), page, dialog.page, compact) {
                        next = Some(page);
                    }
                    if reveal && free < 0. && page == dialog.page {
                        ui.scroll_to_rect(r, None);
                    }
                }
            }
        });
    if let Some(page) = next {
        dialog.page = page;
        dialog.error.clear();
        ui.ctx().request_repaint();
    }
    // 后续标题与内容沿用可见边界，避免在侧栏收起途中覆盖分隔线。
    ui.set_clip_rect(clip.intersect(body.with_min_x(visible.right().max(body.left()))));
}
