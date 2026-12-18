//! 设置窗口的一级导航。两个作用域共享三个运行偏好，实例工具和全局服务分别列出。
use super::{Dialog, Page, widgets};
use crate::{
    design::{
        self, BG, DIVIDER, MINT, MUTED, SELECTED, TEXT, centered, face, glyph, line, liquid,
        rect,
    },
    locale::tr,
};
use egui::*;

// 只维护一份页面顺序，行图标、悬停提示和当前页标题均取自同一页面。
const GAME: &[Page] = &[Page::Game, Page::Java, Page::Jvm];
const GLOBAL: &[&[Page]] = &[
    GAME,
    &[Page::Downloads, Page::Launcher, Page::Studio],
    &[Page::About],
];
const INSTANCE: &[&[Page]] = &[
    &[
        Page::Live,
        Page::Version,
        Page::Mods,
        Page::Resources,
        Page::Shaders,
    ],
    &[
        Page::Notes,
        Page::Worlds,
        Page::Servers,
        Page::Screenshots,
        Page::Logs,
    ],
    GAME,
];

impl Page {
    fn item(self) -> (&'static str, &'static str) {
        let (icon, name) = match self {
            Self::Game => ("screen", "游戏"),
            Self::Java => ("java", "Java"),
            Self::Jvm => ("memory", "内存与 JVM"),
            Self::Downloads => ("download", "下载"),
            Self::Launcher => ("gear", "启动器"),
            Self::Studio => ("grid", "工具"),
            Self::About => ("shield", "关于"),
            Self::Live => ("terminal", "Minecraft 日志"),
            Self::Version => ("release", "版本"),
            Self::Mods => ("mods", "Mod"),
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
            Self::Downloads => tr("下载与网络"),
            Self::Launcher => tr("启动器设置"),
            Self::Studio => tr("工具箱"),
            Self::About => tr("关于 KoLauncher"),
            _ => self.item().1,
        }
    }
}

/// 在底部空白中绘制阶梯状山脊和松林。所有颜色跟随主题，独立于首页的全景图缓存。
fn valley(ui: &Ui, rail: Rect, free: f32) {
    let unit = (rail.width() / 42.).floor();
    if unit < 3. || free < unit * 25. {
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
        block(i as i32 * 4, 0, 4, h / 2, BG);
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
    // 当前页的短标记与选中底色一起收展，滚动时跟随真实行坐标。
    let amount = liquid::rail_item(ui, &response, row, selected);
    if amount > 0. {
        let mark = Rect::from_center_size(row.left_center() + vec2(1.5, 0.), vec2(3., 16. * amount));
        ui.painter().rect_filled(mark, 2, MINT.gamma_multiply(amount));
    }
    if response.has_focus() {
        ui.painter()
            .rect_stroke(row, 8, Stroke::new(1_f32, MINT), StrokeKind::Inside);
    }
    let center = if compact {
        row.center()
    } else {
        row.left_center() + vec2(22., 0.)
    };
    glyph(
        ui,
        icon,
        centered(center, 18.),
        if selected {
            MINT
        } else if hover {
            TEXT
        } else {
            MUTED
        },
    );
    if !compact {
        let text = rect(row.left() + 41., row.top(), row.width() - 46., row.height());
        line(
            ui,
            text,
            label,
            15.,
            selected,
            if selected { MINT } else { TEXT },
            Align::Min,
        );
        if response.hovered()
            && ui
                .painter()
                .layout_no_wrap(label.into(), face(15., selected), TEXT)
                .size()
                .x
                > text.width()
        {
            return response.on_hover_text(label).clicked() && !selected;
        }
    }
    response.clicked() && !selected
}

/// 侧栏占满窗口高度。空间有限时先收起文字，再让导航独立滚动，正文始终拥有固定的编辑宽度。
pub(super) fn sidebar(
    ui: &mut Ui,
    body: &mut Rect,
    dialog: &mut Dialog,
    title: &str,
    identity: &str,
) -> bool {
    let compact = body.width() < 790.;
    // 以目标宽度布局，图标和文字按滑动边界裁剪。不同设置窗口各自保持进度。
    let width = (body.width() * 0.198).clamp(174., 192.);
    let wide = rect(body.left(), body.top(), width, body.height());
    let visible = liquid::rail(ui, "settings-rail", wide, compact);
    let rail = if compact { wide.with_max_x(wide.left() + 60.) } else { wide };
    body.min.x = rail.right();
    let clip = ui.clip_rect();
    ui.painter().rect_filled(
        visible,
        CornerRadius {
            nw: 11,
            sw: 11,
            ..Default::default()
        },
        BG,
    );
    ui.painter()
        .vline(visible.right(), visible.y_range(), Stroke::new(1_f32, DIVIDER));
    ui.shrink_clip_rect(visible.intersect(rail));
    let global = dialog.scope.is_empty();
    let groups = if global { GLOBAL } else { INSTANCE };
    let header = if rail.height() < 500. { 56. } else { 72. };
    let mid = rail.top() + header / 2.;
    let mark = centered(pos2(rail.left() + 30., mid), 28.);
    glyph(ui, if global { "ko" } else { "world" }, mark, TEXT);
    let id = ui.id().with("settings-scope");
    if compact {
        ui.interact(mark, id, Sense::hover())
            .on_hover_text(format!("{title} · {identity}"));
    } else {
        let left = rail.left() + 52.;
        let width = rail.right() - left - 10.;
        line(
            ui,
            rect(left, mid - 22., width, 24.),
            title,
            17.,
            true,
            TEXT,
            Align::Min,
        );
        let name = rect(left, mid + 2., width, 20.);
        if widgets::path_line(ui, name, identity, 13., if global { MUTED } else { MINT }) {
            ui.interact(name, id, Sense::hover())
                .on_hover_text(identity);
        }
    }
    // 每组共用相同的行距。仅当总高度超过视口时才需要滚动条。
    let mut list = rail.shrink2(vec2(7., 6.));
    list.min.y = rail.top() + header;
    let gap = if rail.height() < 540. { 10. } else { 18. };
    let count = groups.iter().map(|group| group.len()).sum::<usize>() as f32;
    let space = gap * (groups.len() - 1) as f32;
    // 窄屏的图标行可以更紧凑，在 125% 缩放的最小窗口也能直接看到 Java 和内存入口。
    let minimum = if compact && !global { 26. } else { 32. };
    let step = ((list.height() - space) / count).clamp(minimum, if global { 48. } else { 42. });
    let free = list.height() - count * step - space;
    if global {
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
                if i > 0 {
                    let (r, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), gap), Sense::hover());
                    ui.painter().hline(
                        r.shrink2(vec2(9., 0.)).x_range(),
                        r.center().y,
                        Stroke::new(1_f32, DIVIDER),
                    );
                }
                for &page in *group {
                    let (r, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), step), Sense::hover());
                    if entry(ui, r.shrink2(vec2(2., 2.)), page, dialog.page, compact) {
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
    compact
}
