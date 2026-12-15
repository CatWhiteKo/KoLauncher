//! 设置页公共绘制单元。滚动、文字输入和列表拥有各自的剪裁区与稳定 ID，不因其他窗口重排而串焦点。

use crate::design::{
    self, HOVER, MINT, MUTED, OUTLINE, PANEL, TEXT, Tone, centered, face, glyph, line, rect,
};
use eframe::egui::*;
use std::{hash::Hash, time::Duration};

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
pub(super) fn path_line(ui: &Ui, area: Rect, text: &str, size: f32, color: Color32) {
    if area.width() < 1.0 || !ui.is_rect_visible(area) {
        return;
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
        return;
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
}

/// 当前下载与本地搜索共用同一进度颜色。未知总量只显示滑动短条，不伪造百分比。
pub(super) fn progress(ui: &Ui, area: Rect, ratio: Option<f32>) {
    let painter = ui.painter();
    painter.rect_filled(area, 3, OUTLINE);
    let band = if let Some(value) = ratio {
        rect(
            area.left(),
            area.top(),
            area.width() * value.clamp(0.0, 1.0),
            area.height(),
        )
    } else {
        let time = ui.input(|i| i.time);
        let x = (1.0 - (time * 3.7).cos()) as f32 * 0.5;
        ui.ctx().request_repaint_after(Duration::from_millis(33));
        rect(
            area.left() + area.width() * 0.70 * x,
            area.top(),
            area.width() * 0.30,
            area.height(),
        )
    };
    if band.width() > 0.0 {
        painter.rect_filled(band, 3, MINT);
    }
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
        design::hit(ui, area, ("preference", symbol), detail)
    } else {
        ui.interact(area, ui.id().with(("preference", symbol)), Sense::hover())
            .on_hover_text(detail)
    };
    response.widget_info(|| match toggle {
        Some(on) => WidgetInfo::selected(WidgetType::Checkbox, enabled, on, title),
        None => WidgetInfo::labeled(WidgetType::Button, enabled, title),
    });
    let active = enabled && (response.hovered() || response.has_focus());
    let painter = ui.painter();
    painter.rect(
        area.shrink(1.0),
        12,
        if active {
            HOVER
        } else {
            Color32::from_rgb(26, 50, 62)
        },
        Stroke::new(
            1.0_f32,
            if response.has_focus() {
                MINT
            } else if active {
                Color32::from_rgb(83, 119, 128)
            } else {
                OUTLINE
            },
        ),
        StrokeKind::Inside,
    );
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
        centered(pos2(area.left() + 29.0, mid), 24.0),
        color,
    );
    let x = area.left() + 55.0;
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
        line(ui, secondary, detail, 13.0, false, MUTED, Align::Min);
        let track = rect(area.right() - 59.0, mid - 11.0, 41.0, 22.0);
        painter.rect_filled(
            track,
            11,
            if on {
                MINT
            } else {
                Color32::from_rgb(62, 89, 103)
            },
        );
        painter.circle_filled(
            pos2(track.left() + if on { 30.0 } else { 11.0 }, mid),
            8.0,
            if on { PANEL } else { TEXT },
        );
    } else {
        path_line(
            ui,
            secondary,
            detail,
            13.0,
            if enabled { MUTED } else { color },
        );
        glyph(
            ui,
            "folder",
            centered(pos2(area.right() - 30.0, mid), 22.0),
            color,
        );
    }
    enabled && response.clicked()
}
