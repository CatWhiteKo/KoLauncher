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
        design::hit(ui, area, ("preference", symbol), detail)
    } else {
        ui.interact(area, ui.id().with(("preference", symbol)), Sense::hover())
            .on_hover_text(detail)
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
        line(ui, secondary, detail, 13.0, false, MUTED, Align::Min);
        let track = rect(area.right() - 48.0, mid - 9.5, 35.0, 19.0);
        design::paint_switch(ui, track, on, enabled);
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
            centered(pos2(area.right() - 24.0, mid), 19.0),
            color,
        );
    }
    enabled && response.clicked()
}
