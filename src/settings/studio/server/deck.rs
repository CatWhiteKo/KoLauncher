//! 工作区使用同一套工具物件。待机时展示完整图案，进入控制台或编辑器后缩为横向导航。
use super::*;

pub(super) const BACKUPS: usize = 5;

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
    let label_h = if area.height() > 93. { 28. } else { 23. };
    let size = (area.height() - label_h - 11.)
        .min(width * 0.61)
        .clamp(24., 80.);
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
        let [_, red, green, blue] = rgb.to_be_bytes();
        let color = Color32::from_rgb(red, green, blue);
        let center = cell.center() - vec2(0., label_h * 0.5);
        let glow = Rect::from_center_size(center, vec2((size * 2.05).min(width), size * 1.35));
        light(ui, glow, color.gamma_multiply(0.16 + 0.17 * lift));

        // 物件与文字置于同一命中区，键盘焦点不会落在无法操作的装饰图上。
        let base = center + vec2(0., size * 0.46);
        light(
            ui,
            Rect::from_center_size(base, vec2(size * 1.14, size * 0.21)),
            Color32::from_black_alpha(if ui.visuals().dark_mode { 118 } else { 53 }),
        );
        let art = centered(center - vec2(0., 4. * lift), size);
        if tab == BACKUPS {
            // 展开状态沿用工作区的像素物件，收拢后的导航使用同义的现成 SVG。
            items::symbol(ui, "history", art, Color32::WHITE);
        } else {
            items::draw(ui, art, tab);
        }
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
            liquid::mix(TEXT, MINT, lift),
            Align::Center,
        );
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
        if selected {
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
        let show = with_label && text_width + 30. <= cell.width();
        let at = cell.center() - vec2(if show { text_width * 0.5 + 3. } else { 0. }, 0.);
        if tab == 0 {
            glyph(
                ui,
                if running { "terminal" } else { "back" },
                centered(at, 18.),
                tint,
            );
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
