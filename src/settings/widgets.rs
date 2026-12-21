//! 设置页公共绘制单元。滚动、文字输入和列表拥有各自的剪裁区与稳定 ID，不因其他窗口重排而串焦点。

use crate::design::{
    self, DIVIDER, HOVER, MINT, MUTED, TEXT, Tone, centered, face, glyph, line, liquid, rect,
};
use egui::*;
use std::hash::Hash;

/// 建立严格受父容器限制的独立区域。子元素即使有很长的文本，也不能撑开整个固定大小的窗口。
pub(super) fn pane(ui: &mut Ui, area: Rect, key: impl Hash) -> Ui {
    let mut body = ui.new_child(
        UiBuilder::new()
            .id_salt(key)
            .max_rect(area)
            .layout(Layout::top_down(Align::Min)),
    );
    body.shrink_clip_rect(area);
    body
}

/// 滚动区保留右边距，滚动条显示时不会与移除、选择控件重叠。
pub(super) fn slot(ui: &mut Ui, height: f32) -> Rect {
    let width = (ui.available_width() - 8.0).max(0.0);
    ui.allocate_exact_size(vec2(width, height), Sense::hover())
        .0
}

/// 游戏、启动器和工具页使用相同的二级导航。尺寸由调用方分配，分隔线在标签下方铺满整行。
pub(super) fn tab(
    ui: &Ui,
    area: Rect,
    icon: &str,
    title: &str,
    selected: bool,
    compact: bool,
) -> bool {
    // 按图标区分交互，即使切换语言，焦点仍留在同一个选项上。
    let response = design::hit(
        ui,
        area,
        ("settings-tab", icon),
        if compact { title } else { "" },
    );
    response
        .widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, title));
    let hover = response.hovered() || response.has_focus();
    let inside = area.shrink2(vec2(2., 4.));
    liquid::hover(ui, response.id, inside, hover && !selected, HOVER);
    if response.has_focus() {
        ui.painter()
            .rect_stroke(inside, 7, Stroke::new(1_f32, MINT), StrokeKind::Inside);
    }
    // 用固定字重测量并居中图文，避免选中时相邻项目跳动。
    let color = if selected {
        MINT
    } else if hover {
        TEXT
    } else {
        MUTED
    };
    let label = if compact {
        0.
    } else {
        ui.painter()
            .layout_no_wrap(title.into(), face(15., true), color)
            .size()
            .x
            .ceil()
    };
    let span = if compact {
        17.
    } else {
        (label + 25.).min(area.width() - 8.)
    };
    let left = area.center().x - span / 2.;
    glyph(
        ui,
        icon,
        centered(pos2(left + 8.5, area.center().y), 17.),
        color,
    );
    if !compact {
        line(
            ui,
            rect(left + 24., area.top(), span - 24., area.height()),
            title,
            15.,
            true,
            color,
            Align::Min,
        );
    }
    // 下划线只标记当前页，键盘激活与鼠标点击走同一条切换路径。
    if selected {
        let bar = rect(left - 2., area.bottom() - 2., span + 4., 3.);
        ui.painter().rect_filled(bar, 2, MINT);
    }
    if !compact && label > span - 24. {
        response.on_hover_text(title).clicked()
    } else {
        response.clicked()
    }
}

/// 等宽栏目沿正文顶部对齐。统一按最长的译文判断是否折叠，避免中英文混排时只剩半个标题。
pub(super) fn tabs(ui: &mut Ui, entries: &[(&str, &str)], current: &mut usize) {
    let row = slot(ui, 46.);
    let width = (row.width() / entries.len() as f32).min(148.);
    let compact = entries.iter().any(|(_, title)| {
        ui.painter()
            .layout_no_wrap((*title).into(), face(15., true), TEXT)
            .size()
            .x
            + 40.
            > width
    });
    ui.painter()
        .hline(row.x_range(), row.bottom(), Stroke::new(1_f32, DIVIDER));
    for (index, &(icon, title)) in entries.iter().enumerate() {
        let area = rect(
            row.left() + index as f32 * width,
            row.top(),
            width,
            row.height(),
        );
        if tab(ui, area, icon, title, *current == index, compact) && *current != index {
            *current = index;
            ui.ctx().request_repaint();
        }
    }
    ui.add_space(6.);
}

/// 统一使用设计模块的 SVG、焦点描边与鼠标提示，禁用时仍可悬浮查看原因。
pub(super) fn tool(
    ui: &mut Ui,
    area: Rect,
    key: &str,
    tip: &str,
    tone: Tone,
    enabled: bool,
) -> bool {
    let mut body = pane(ui, area, (key, tip));
    if !enabled {
        body.disable();
    }
    design::btn(&body, area, key, "", tip, tone)
        .on_disabled_hover_text(tip)
        .clicked()
}

/// 长路径按实际字宽从中间省略。先缩减异常长输入，避免用户粘贴的超长文本导致每帧反复排版。
/// 返回是否实际省略了文字，供调用方决定是否需要悬停全文。
pub(super) fn path_line(ui: &Ui, area: Rect, text: &str, size: f32, color: Color32) -> bool {
    if area.width() < 1.0 || !ui.is_rect_visible(area) {
        return false;
    }
    let measure = |value: &str| {
        ui.painter()
            .layout_no_wrap(value.to_owned(), face(size, false), color)
            .size()
            .x
    };
    let count = text.chars().count();
    if count <= 512 && measure(text) <= area.width() {
        line(ui, area, text, size, false, color, Align::Min);
        return false;
    }
    let compact = |length: usize| {
        let head: String = text.chars().take(length.div_ceil(2)).collect();
        let tail: Vec<_> = text.chars().rev().take(length / 2).collect();
        let end: String = tail.into_iter().rev().collect();
        format!("{head}…{end}")
    };
    let mut lo = 0;
    let mut hi = count.min(512);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if measure(&compact(mid)) <= area.width() {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    line(ui, area, &compact(lo), size, false, color, Align::Min);
    true
}

/// Java 的扫描、目录请求与下载各自拥有独立进度，避免切换页面时继承另一个任务的进度。
pub(super) fn progress(ui: &Ui, key: &str, area: Rect, ratio: Option<f32>) {
    ui.painter().rect_filled(area, 3, DIVIDER);
    liquid::progress(ui, ui.id().with(key), area, ratio, MINT);
}

/// CurseForge 开关与目录整行可点。只用固定的右侧操作区绘制开关或文件夹，保留左右边距。
pub(super) fn setting_row(
    ui: &Ui,
    area: Rect,
    symbol: &str,
    title: &str,
    detail: &str,
    toggle: Option<bool>,
    enabled: bool,
) -> bool {
    let response = if enabled {
        design::hit(ui, area, ("preference", symbol), "")
    } else {
        ui.interact(area, ui.id().with(("preference", symbol)), Sense::hover())
    };
    response.widget_info(|| match toggle {
        Some(on) => WidgetInfo::selected(WidgetType::Checkbox, enabled, on, title),
        None => WidgetInfo::labeled(WidgetType::Button, enabled, title),
    });
    // 行与开关均以当前状态立即绘制，不保留滑动中间态。
    let hover = enabled && (response.hovered() || response.has_focus());
    let painter = ui.painter();
    // 同组开关共享背景，仅用一条分隔线区别各项，键盘焦点保留独立轮廓。
    if hover {
        painter.rect_filled(area.shrink(1.0), 8, HOVER);
    } else {
        painter.hline(
            area.left() + 46. ..=area.right() - 8.,
            area.bottom(),
            Stroke::new(1.0_f32, DIVIDER),
        );
    }
    if response.has_focus() {
        painter.rect_stroke(
            area.shrink(1.0),
            8,
            Stroke::new(1.0_f32, MINT),
            StrokeKind::Inside,
        );
    }
    let mid = area.center().y;
    let color = if !enabled {
        MUTED.gamma_multiply(0.65)
    } else if toggle != Some(false) {
        MINT
    } else {
        MUTED
    };
    glyph(
        ui,
        symbol,
        centered(pos2(area.left() + 21.0, mid), 20.0),
        color,
    );
    let x = area.left() + 46.0;
    let w = area.width() - if toggle.is_some() { 130.0 } else { 110.0 };
    line(
        ui,
        rect(x, mid - 25.0, w, 24.0),
        title,
        15.0,
        true,
        if enabled { TEXT } else { MUTED },
        Align::Min,
    );
    let secondary = rect(x, mid + 1.0, w, 22.0);
    if let Some(on) = toggle {
        let width = line(ui, secondary, detail, 13.0, false, MUTED, Align::Min);
        // 仅在说明确实超出可用宽度时补充悬停全文。
        if width + 14. > secondary.width() && response.hovered() {
            response.clone().on_hover_text(detail);
        }
        let track = rect(area.right() - 48.0, mid - 9.5, 35.0, 19.0);
        design::paint_switch(ui, track, on, enabled);
    } else {
        let shortened = path_line(
            ui,
            secondary,
            detail,
            13.0,
            if enabled { MUTED } else { color },
        );
        if shortened {
            response.clone().on_hover_text(detail);
        }
        glyph(
            ui,
            "folder",
            centered(pos2(area.right() - 24.0, mid), 19.0),
            color,
        );
    }
    enabled && response.clicked()
}

/// 按照下载页的行高和边距布局，整行可切换，窄窗口自动提供完整说明。
pub(super) fn toggle(ui: &mut Ui, icon: &str, title: &str, detail: &str, value: &mut bool) {
    let row = slot(ui, 56.);
    if setting_row(ui, row, icon, title, detail, Some(*value), true) {
        *value = !*value;
    }
}
