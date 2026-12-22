//! 设置页公共绘制单元。滚动、文字输入和列表拥有各自的剪裁区与稳定 ID，不因其他窗口重排而串焦点。

use crate::design::{
    self, CORNER_RADIUS, DIVIDER, HOVER, MINT, MUTED, TEXT, Tone, centered, face, glyph, line,
    liquid, rect,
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

/// 两种语言共用同一套收缩顺序。优先保留完整文字，最窄时才使用图标和悬停提示。
#[derive(Clone, Copy, PartialEq, Eq)]
enum TabStyle {
    Full,
    Text,
    Icon,
}

/// 游戏、启动器和工具页使用相同的二级导航。按最宽字重排版，避免切换时相邻标签跳动。
fn tab(
    ui: &Ui,
    area: Rect,
    icon: &str,
    title: &str,
    selected: bool,
    style: TabStyle,
    label: f32,
) -> bool {
    // 按图标区分交互，即使切换语言，焦点仍留在同一个选项上。
    let response = design::hit(
        ui,
        area,
        ("settings-tab", icon),
        if style == TabStyle::Icon { title } else { "" },
    );
    response
        .widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, title));
    let hover = response.hovered() || response.has_focus();
    let inside = area.shrink2(vec2(2., 4.));
    liquid::hover(ui, response.id, inside, hover && !selected, HOVER);
    if response.has_focus() {
        ui.painter()
            .rect_stroke(inside, CORNER_RADIUS, Stroke::new(1_f32, MINT), StrokeKind::Inside);
    }
    // 图标、文字和滑动标记共用选中状态。测量在分配尺寸时完成，过渡期间无需重复测量。
    let amount = liquid::ease(ui.ctx(), response.id.with("tab-selection"), selected);
    let heat = liquid::ease(ui.ctx(), response.id.with("tab-heat"), hover);
    let down = liquid::feedback(ui, &response);
    let color = liquid::mix(liquid::mix(MUTED, TEXT, heat), MINT, amount);
    let span = match style {
        TabStyle::Full => label + 25.,
        TabStyle::Text => label,
        TabStyle::Icon => 17.,
    };
    let left = area.center().x - span / 2.;
    if style != TabStyle::Text {
        glyph(
            ui,
            icon,
            centered(
                pos2(left + 8.5, area.center().y),
                17. + 1.5 * heat - 2. * down,
            ),
            color,
        );
    }
    if style != TabStyle::Icon {
        let offset = if style == TabStyle::Full { 24. } else { 0. };
        line(
            ui,
            rect(left + offset, area.top(), span - offset + 1., area.height()),
            title,
            15.,
            selected,
            color,
            Align::Center,
        );
    }
    // 下划线只标记当前页，键盘激活与鼠标点击走同一条切换路径。
    if selected {
        let bar = rect(left - 2., area.bottom() - 3., span + 4., 3.);
        liquid::selection(ui, ui.id().with("settings-underline"), bar, MINT);
    }
    response.clicked()
}

/// 根据译文总宽度均分多余空间。短标题让位给长标题，窄窗也能认出每个子页。
pub(super) fn tab_strip<const N: usize>(
    ui: &Ui,
    row: Rect,
    entries: &[(&str, &str); N],
    current: usize,
) -> Option<usize> {
    let labels = entries.map(|(_, title)| {
        ui.painter()
            .layout_no_wrap(title.into(), face(15., true), TEXT)
            .size()
            .x
            .ceil()
    });
    let spare = (row.width() - labels.iter().sum::<f32>()) / N as f32;
    let style = if spare >= 41. {
        TabStyle::Full
    } else if spare >= 16. {
        TabStyle::Text
    } else {
        TabStyle::Icon
    };
    // 整帧只绘制一条指示线。所有标签均按切换前的选中位置绘制，最后一起提交新位置。
    let mut left = row.left();
    let mut next = None;
    for (index, &(icon, title)) in entries.iter().enumerate() {
        let label = labels[index];
        let width = if style == TabStyle::Icon {
            (row.width() / N as f32).min(68.)
        } else {
            label + spare.min(66.)
        };
        let area = rect(left, row.top(), width, row.height());
        if tab(ui, area, icon, title, current == index, style, label) && current != index {
            next = Some(index);
            ui.ctx().request_repaint();
        }
        left += width;
    }
    next
}

/// 通用二级导航占用正文整行。游戏偏好需要在右边保留独立设置区，直接复用上方布局。
pub(super) fn tabs<const N: usize>(ui: &mut Ui, entries: &[(&str, &str); N], current: &mut usize) {
    let row = slot(ui, 42.);
    ui.painter()
        .hline(row.x_range(), row.bottom(), Stroke::new(1_f32, DIVIDER));
    if let Some(index) = tab_strip(ui, row, entries, *current) {
        *current = index;
    }
    ui.add_space(6.);
}

/// 返回单选项的总宽和色样占位，供外观页提前判断整行是否放得下。
pub(super) fn choice_size(ui: &Ui, title: &str, swatch: bool) -> (f32, f32) {
    // 主题色样需要完整放下五个名称和还原图标。压缩左右空白，保留与其他单选项相同的高度。
    let (lead, pad) = if swatch { (17., 16.) } else { (0., 24.) };
    let width = ui
        .painter()
        .layout_no_wrap(title.into(), face(14., true), TEXT)
        .size()
        .x
        .ceil()
        + lead
        + pad;
    (width, lead)
}

/// 行内单选控件。用实际字宽参与自动换行，主题可额外传入色样，其他选项不留图标空位。
pub(super) fn choice<T: PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    value: T,
    title: &str,
    swatch: Option<Color32>,
) -> Response {
    let (width, lead) = choice_size(ui, title, swatch.is_some());
    let (area, mut response) = ui.allocate_exact_size(vec2(width, 34.), Sense::click());
    response = response.on_hover_cursor(CursorIcon::PointingHand);
    // 保留原生单选的 clicked / changed 区别，重复点选时不会重置已加载的数据。
    let mut selected = *current == value;
    if response.clicked() && !selected {
        selected = true;
        *current = value;
        response.mark_changed();
        ui.ctx().request_repaint();
    }
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            title,
        )
    });
    if !ui.is_rect_visible(area) {
        return response;
    }
    // 描边只用于键盘焦点，选中底色和按压反馈各自插值，快速改变选项时可直接反向。
    let amount = liquid::ease(ui.ctx(), response.id.with("choice"), selected);
    let down = liquid::feedback(ui, &response);
    let hover = response.hovered() || response.has_focus();
    let surface = area.shrink(1.5 * down);
    liquid::hover(ui, response.id, surface, hover && !selected, HOVER);
    if amount > 0. {
        ui.painter().rect_filled(
            surface.shrink2(vec2(3., 1.) * (1. - amount)),
            CORNER_RADIUS,
            design::ACCENT_FILL.gamma_multiply(amount),
        );
    }
    if response.has_focus() {
        ui.painter()
            .rect_stroke(surface, CORNER_RADIUS, Stroke::new(1_f32, MINT), StrokeKind::Inside);
    }
    if let Some(color) = swatch {
        // 初雪的白色色样在近白背景上也需要清晰的轮廓，其他色板沿用同一条细线。
        let center = area.left_center() + vec2(13., 0.);
        let radius = 5. + amount;
        ui.painter().circle_filled(center, radius, color);
        ui.painter().circle_stroke(center, radius, Stroke::new(1_f32, design::OUTLINE));
    }
    line(
        ui,
        area.with_min_x(area.left() + lead),
        title,
        14.,
        true,
        liquid::mix(TEXT, design::ACCENT_TEXT, amount),
        Align::Center,
    );
    response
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
    design::middle_line(ui, area, text, size, false, color)
}

/// Java 的扫描、目录请求与下载各自拥有独立进度，避免切换页面时继承另一个任务的进度。
pub(super) fn progress(ui: &Ui, key: &str, area: Rect, ratio: Option<f32>) {
    ui.painter().rect_filled(area, CORNER_RADIUS, DIVIDER);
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
    // 先登记点击，再跳过不可见行的动画计算。实际值由调用方写入，失败时不会显示未保存的状态。
    if !ui.is_rect_visible(area) {
        return enabled && response.clicked();
    }
    let hover = enabled && (response.hovered() || response.has_focus());
    let painter = ui.painter();
    let heat = liquid::ease(ui.ctx(), response.id.with("heat"), hover);
    let amount = liquid::ease(ui.ctx(), response.id.with("symbol"), toggle.unwrap_or(true));
    let down = liquid::feedback(ui, &response);
    // 分隔线与悬停底色交替淡入，指针划过多个开关时保持每行高度不变。
    if heat > 0. {
        painter.rect_filled(area.shrink(1.), CORNER_RADIUS, HOVER.gamma_multiply(heat));
    }
    painter.hline(
        area.left() + 46. ..=area.right() - 8.,
        area.bottom(),
        Stroke::new(1.0_f32, DIVIDER.gamma_multiply(1. - heat)),
    );
    if response.has_focus() {
        painter.rect_stroke(
            area.shrink(1.0),
            CORNER_RADIUS,
            Stroke::new(1.0_f32, MINT),
            StrokeKind::Inside,
        );
    }
    let mid = area.center().y;
    let color = if !enabled {
        MUTED.gamma_multiply(0.65)
    } else {
        liquid::mix(MUTED, MINT, amount)
    };
    glyph(
        ui,
        symbol,
        centered(pos2(area.left() + 21.0, mid), 20. + 1.5 * heat - 2. * down),
        color,
    );
    let x = area.left() + 46.0;
    let w = area.width() - if toggle.is_some() { 108. } else { 96. };
    line(
        ui,
        rect(x, mid - 23., w, 24.),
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
        design::paint_switch(ui, response.id, track, on, enabled);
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
    // 点击提交后下一帧才有新的开关值，键盘操作和减少动效模式同样需要刷新。
    let clicked = enabled && response.clicked();
    if clicked {
        ui.ctx().request_repaint();
    }
    clicked
}

/// 按照下载页的行高和边距布局，整行可切换，窄窗口自动提供完整说明。
pub(super) fn toggle(ui: &mut Ui, icon: &str, title: &str, detail: &str, value: &mut bool) {
    let row = slot(ui, 56.);
    if setting_row(ui, row, icon, title, detail, Some(*value), true) {
        *value = !*value;
    }
}
