//! 工作区使用同一套工具物件。待机时展示完整图案，进入控制台或编辑器后缩为横向导航。
use super::*;

pub(super) const BACKUPS: usize = 5;

/// 展开的工具和收起后的页签共用语义图标。线宽、主题和缩放由公共 glyph 统一处理。
fn tool_icon(tab: usize) -> &'static str {
    match tab {
        1 => "line-sliders",
        2 => "line-users",
        3 => "shield",
        4 => "notes",
        BACKUPS => "history",
        _ => unreachable!("未知的服务端工具"),
    }
}

/// 工具次序与编辑器页签一一对应。英文窄屏先缩短文字，悬停与辅助功能始终提供完整名称。
fn tool_name(tab: usize, short: bool) -> &'static str {
    match tab {
        1 if short => t("配置", "Config"),
        1 => t("服务端配置", "Properties"),
        2 => t("白名单", "Whitelist"),
        3 if short => t("管理员", "Ops"),
        3 => t("管理员", "Operators"),
        4 if short => t("规则", "Rules"),
        4 => t("游戏规则", "Game rules"),
        BACKUPS if short => t("备份", "Backups"),
        BACKUPS => t("备份与回档", "Backups"),
        _ => unreachable!("未知的服务端工具"),
    }
}

/// 同一张柔光蒙版随物件着色。悬停时图标向上浮起，投影保留在原位，避免整个操作区跳动。
fn light(ui: &Ui, area: Rect, tint: Color32) {
    let glow = texture(ui.ctx(), "server-item-light", || {
        let mut image = ColorImage::filled([64, 64], Color32::TRANSPARENT);
        for y in 0..64 {
            for x in 0..64 {
                let d = (vec2(x as f32, y as f32) - Vec2::splat(31.5)) / 31.5;
                let opacity = (1. - d.length_sq()).max(0.).powi(2);
                image[(x, y)] = Color32::from_white_alpha((opacity * 255.) as u8);
            }
        }
        image
    });
    ui.painter()
        .image(glow.id(), area, rect(0., 0., 1., 1.), tint);
}

/// 从整块区域计算物件基线，给外侧两个工具保留与中间相同的点击宽度。
pub(super) fn tools(ui: &Ui, area: Rect) -> Option<usize> {
    let mut next = None;
    let width = area.width() / BACKUPS as f32;
    let framed = glass::active();
    if framed {
        // 一条细线分隔开服区和五个工具，不再用五团不同颜色的光晕遮盖同机位背景。
        ui.painter().hline(area.x_range(), area.top(), Stroke::new(1_f32, DIVIDER));
    }
    let label_h = if area.height() > 93. { 28. } else { 23. };
    // 确认栏挤占高度时，玻璃中只显示图标。整格仍可点击，悬停提示和读屏名称不变。
    let named = !framed || area.height() >= 60.;
    let space = if !named { 0. } else if framed { label_h + 3. } else { label_h };
    let size = if framed {
        (area.height() - space - 10.).clamp(18., 32.).min(width * 0.45)
    } else {
        (area.height() - label_h - 11.).min(width * 0.61).clamp(24., 80.)
    };
    let colors = [0x60baff_u32, 0x50dda1, 0xffb640, 0xbb82ff, 0x69dace];
    for (i, rgb) in colors.into_iter().enumerate() {
        let tab = i + 1;
        let cell = rect(
            area.left() + i as f32 * width,
            area.top(),
            width,
            area.height(),
        );
        let name = tool_name(tab, false);
        let r = hit(ui, cell.shrink(2.), ("server-tool", tab), name);
        r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), name));
        let hot = r.hovered() || r.has_focus();
        let lift = liquid::ease(ui.ctx(), r.id.with("lift"), hot);
        let center = cell.center() - vec2(0., space * 0.5);
        let ink = liquid::mix(TEXT, MINT, lift);
        if framed {
            // 仅改变前景和悬停底色，文字、键盘焦点和点击逻辑仍由两种布局共享。
            row_highlight(ui, r.id, cell.shrink(3.), hot, HOVER);
            glyph(ui, tool_icon(tab), centered(center - vec2(0., 2. * lift), size), ink);
        } else {
            let [_, red, green, blue] = rgb.to_be_bytes();
            let color = Color32::from_rgb(red, green, blue);
            let glow = Rect::from_center_size(center, vec2((size * 2.05).min(width), size * 1.35));
            light(ui, glow, color.gamma_multiply(0.16 + 0.17 * lift));

            // 经典封面保留原来的像素物件、投影和浮起幅度。
            let base = center + vec2(0., size * 0.46);
            light(
                ui,
                Rect::from_center_size(base, vec2(size * 1.14, size * 0.21)),
                Color32::from_black_alpha(if ui.visuals().dark_mode { 118 } else { 53 }),
            );
            let art = centered(center - vec2(0., 4. * lift), size);
            if tab == BACKUPS {
                items::symbol(ui, "history", art, Color32::WHITE);
            } else {
                items::draw(ui, art, tab);
            }
        }
        if named {
            let label = rect(
                cell.left() + 2.,
                center.y + size * 0.5 + 3.,
                cell.width() - 4.,
                label_h,
            );
            line(
                ui,
                label,
                tool_name(tab, english() && width < 97.),
                if width < 112. { 14. } else { 16. },
                true,
                ink,
                Align::Center,
            );
        }
        if r.has_focus() {
            ui.painter().rect_stroke(
                cell.shrink(2.),
                CORNER_RADIUS,
                Stroke::new(1.5_f32, MINT),
                StrokeKind::Inside,
            );
        }
        if r.clicked() {
            next = Some(tab);
        }
    }
    next
}

/// 运行中首项直达实时控制台，停服后首项回到展开的世界。此处只返回跳转目标，
/// 等原页输入框完成这帧的失焦处理后，再由会话切换编辑对象。
pub(super) fn navigation(ui: &mut Ui, current: usize, running: bool) -> Option<usize> {
    let bar = ui
        .allocate_exact_size(vec2(ui.available_width(), 40.), Sense::hover())
        .0;
    let width = bar.width() / (BACKUPS + 1) as f32;
    let short = width < if english() { 118. } else { 99. };
    let with_label = width >= if english() { 95. } else { 74. };
    let mut next = None;
    for tab in 0..=BACKUPS {
        let name = if tab == 0 {
            if running {
                t("控制台", "Console")
            } else {
                t("工作区", "Workspace")
            }
        } else {
            tool_name(tab, false)
        };
        let cell = rect(
            bar.left() + tab as f32 * width,
            bar.top(),
            width,
            bar.height(),
        )
        .shrink2(vec2(2., 0.));
        let selected = current == tab && (tab != 0 || running);
        let response = hit(ui, cell, ("server-nav", tab), name);
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, name)
        });
        if selected && glass::active() {
            // 紧凑页签让当前工具与左侧选服采用同一套玻璃和暖色指示线。
            glass::selected(ui, cell, 1.);
        } else if selected {
            liquid::selection(ui, ui.id().with("server-tools"), cell, SELECTED);
        } else {
            row_highlight(
                ui,
                response.id,
                cell,
                response.hovered() || response.has_focus(),
                HOVER,
            );
        }
        let tint = if selected { MINT } else { TEXT };
        let caption = if tab == 0 {
            name
        } else {
            tool_name(tab, short)
        };
        let text_width = if with_label {
            ui.painter()
                .layout_no_wrap(caption.to_owned(), face(14., true), tint)
                .size()
                .x
        } else {
            0.
        };
        // 提前为左侧选中线留空，不能在切换页签时才收起名称，否则相邻图标会来回跳动。
        let reserved = if glass::active() { 38. } else { 30. };
        let show = with_label && text_width + reserved <= cell.width();
        let at = cell.center() - vec2(if show { text_width * 0.5 + 3. } else { 0. }, 0.);
        if tab == 0 {
            glyph(
                ui,
                if running { "terminal" } else { "back" },
                centered(at, 18.),
                tint,
            );
        } else if glass::active() {
            glyph(ui, tool_icon(tab), centered(at, 19.), tint);
        } else if tab == BACKUPS {
            glyph(ui, "history", centered(at, 19.), tint);
        } else {
            items::draw(ui, centered(at, 23.), tab);
        }
        if show {
            line(
                ui,
                cell.with_min_x(at.x + 16.),
                caption,
                14.,
                true,
                tint,
                Align::Min,
            );
        }
        if !selected && response.clicked() {
            next = Some(tab);
        }
    }
    next
}
