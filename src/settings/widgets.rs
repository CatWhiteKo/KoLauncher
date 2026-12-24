//! 设置页公共绘制单元。滚动、文字输入和列表拥有各自的剪裁区与稳定 ID，不因其他窗口重排而串焦点。

use crate::design::{
    self, CORNER_RADIUS, DIVIDER, HOVER, MINT, MUTED, SELECTED, SURFACE, TEXT, Tone, centered, face,
    glyph, line, liquid, rect,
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

/// 滑块与焦点共用轮廓。42 高的整行保留给鼠标，底色在轨道内四周各退 3 个逻辑像素。
fn tab_surface(area: Rect) -> Rect {
    area.shrink2(vec2(3., 4.))
}

/// 每段只负责自己的命中、焦点与前景，滑块由整条导航在所有文字下方绘制。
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
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), selected, title)
    });
    let inside = tab_surface(area);
    if !inside.is_positive() || !ui.is_rect_visible(area) {
        return response.clicked();
    }
    // 悬停只提亮图文，键盘焦点单独描边。快速横移时不会在滑块两侧留下多个色块。
    let hover = response.hovered() || response.has_focus();
    if response.has_focus() {
        ui.painter().rect_stroke(
            inside,
            CORNER_RADIUS,
            Stroke::new(1_f32, MINT),
            StrokeKind::Inside,
        );
    }
    // 纯文字模式也保留按压反馈，缩放图标时不移动文字或相邻的点击区。
    let amount = liquid::ease(ui.ctx(), response.id.with("tab-selection"), selected);
    let heat = liquid::ease(ui.ctx(), response.id.with("tab-heat"), hover);
    let down = liquid::feedback(ui, &response);
    let color = liquid::mix(liquid::mix(MUTED, TEXT, heat), MINT, amount.max(0.5 * down));
    // 图标宽 17，图文间距 7。以组合的中心为锚点，收起任意一项后另一项仍独立居中。
    let center = area.center();
    if style != TabStyle::Text {
        let shift = if style == TabStyle::Full {
            (label + 7.) * 0.5
        } else {
            0.
        };
        let size = (17. + heat - 2. * down).min(inside.width());
        glyph(ui, icon, centered(center - vec2(shift, 0.), size), color);
    }
    if style != TabStyle::Icon {
        let shift = if style == TabStyle::Full { 12. } else { 0. };
        // 两侧各留一个逻辑像素吸收非整数缩放取整误差，避免完整的英文末字被省略。
        let caption =
            Rect::from_center_size(center + vec2(shift, 0.), vec2(label + 2., area.height()));
        line(ui, caption, title, 15., selected, color, Align::Center);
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
    if N == 0 || !row.is_positive() {
        return None;
    }
    // 先量出两种字重的最大值。英文切换粗体、中文字体回退都不会挤动后续标签。
    let labels = entries.map(|(_, title)| {
        let measure = |bold| {
            ui.painter()
                .layout_no_wrap(title.into(), face(15., bold), TEXT)
                .size()
                .x
        };
        measure(false).max(measure(true)).ceil()
    });
    // 只分配调用方交给标签的宽度。先让出图标及间距，连完整文字也放不下才统一改用图标。
    let spare = (row.width() - labels.iter().sum::<f32>()) / N as f32;
    let style = if spare >= 42. {
        TabStyle::Full
    } else if spare >= 14. {
        TabStyle::Text
    } else {
        TabStyle::Icon
    };
    // 宽窗限制每段的留白，轨道止于最后一段。相邻命中区共享同一个边界，末端不越过继承区。
    let widths = match style {
        TabStyle::Icon => [(row.width() / N as f32).min(68.); N],
        _ => labels.map(|label| label + spare.min(66.)),
    };
    let mut right = row.left();
    let cells = widths.map(|width| {
        let left = right;
        right = (left + width).min(row.right());
        row.with_min_x(left).with_max_x(right)
    });
    // 先画一条连续的浅色轨道，再画唯一的活动底色。跨段滑动时始终从所有图文下方经过。
    let track = row.with_max_x(right).shrink2(vec2(0., 1.));
    ui.painter()
        .rect_filled(track, CORNER_RADIUS, liquid::mix(SURFACE, HOVER, 0.5));
    if let Some(&cell) = cells.get(current) {
        // 只有布局相同才沿用上一次的滑动位置，缩窗或换语言时旧坐标可能已经位于右侧控件内。
        let slide = ui.id().with((
            "settings-segments",
            row.left().to_bits(),
            widths.map(f32::to_bits),
        ));
        liquid::selection(ui, slide, tab_surface(cell), SELECTED);
    }
    // 点击只返回目标，是否切页仍由调用方决定。需要确认放弃编辑的页面也能保留原选中项。
    let mut next = None;
    for (index, &(icon, title)) in entries.iter().enumerate() {
        let selected = current == index;
        if tab(ui, cells[index], icon, title, selected, style, labels[index]) && !selected {
            next = Some(index);
            ui.ctx().request_repaint();
        }
    }
    next
}

/// 通用二级导航占用正文整行。游戏偏好需要在右边保留独立设置区，直接复用上方布局。
pub(super) fn tabs<const N: usize>(ui: &mut Ui, entries: &[(&str, &str); N], current: &mut usize) {
    // 轨道自身已经区分导航与正文，沿用原行高和下方间距，不再补画横线。
    let row = slot(ui, 42.);
    if let Some(index) = tab_strip(ui, row, entries, *current) {
        *current = index;
    }
    ui.add_space(6.);
}

/// 按实际粗体宽度分配单选区。主题选项多一幅微缩窗口，普通选项维持原来的一行。
pub(super) fn choice_size(ui: &Ui, title: &str, swatch: bool) -> (f32, f32) {
    let label = ui
        .painter()
        .layout_no_wrap(title.into(), face(14., true), TEXT)
        .size()
        .x
        .ceil();
    if swatch {
        ((label + 16.).max(82.), 96.)
    } else {
        (label + 24., 34.)
    }
}

/// 行内单选控件。用实际字宽参与自动换行，主题可额外传入色样，其他选项不留图标空位。
pub(super) fn choice<T: PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    value: T,
    title: &str,
    swatch: Option<u8>,
) -> Response {
    let (width, height) = choice_size(ui, title, swatch.is_some());
    let width = if swatch.is_some() {
        ui.available_width()
    } else {
        width
    };
    let (area, mut response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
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
        ui.painter().rect_stroke(
            surface,
            CORNER_RADIUS,
            Stroke::new(1_f32, MINT),
            StrokeKind::Inside,
        );
    }
    let text_area = if let Some(index) = swatch {
        // 缩略图和下方名称共用一次命中。大窗口居中展示，小窗口按比例缩小。
        let width = (surface.width() - 12.).clamp(1., 116.);
        let middle = surface.center() - vec2(0., 13.);
        let preview = Rect::from_center_size(middle, vec2(width, width * 0.5));
        design::theme::swatch(ui, preview, index);
        area.with_min_y(area.bottom() - 29.)
    } else {
        area
    };
    line(
        ui,
        text_area,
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

/// 开关、目录和日志行数共用图标与标题列。只绘制装饰图标，不为它另建点击区域。
pub(super) fn setting_icon(
    ui: &Ui,
    row: Rect,
    control: Rect,
    symbol: &str,
    size: f32,
    color: Color32,
) -> Rect {
    // 先给右侧控件留出净距，极窄时把图标列还给文字，控件大小始终不变。
    let text = row.with_max_x(control.left() - 14.);
    if text.width() < 120. {
        return text.with_min_x(row.left() + 10.);
    }
    let center = row.left_center() + vec2(21., 0.);
    glyph(ui, symbol, centered(center, size), color);
    text.with_min_x(row.left() + 46.)
}

/// 整行只触发一次切换或目录选择，末端的重置、移除和重启提示由调用方独立分配。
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
    // 只提交点击，实际值由调用方保存。键盘操作和减少动效模式也需要下一帧显示保存后的状态。
    let clicked = enabled && response.clicked();
    if clicked {
        ui.ctx().request_repaint();
    }
    if !ui.is_rect_visible(area) {
        return clicked;
    }
    // 开启状态只在图标和开关上保留主题色，目录行没有开关状态。静止时整页共用正文底色。
    let hover = enabled && (response.hovered() || response.has_focus());
    let painter = ui.painter();
    let heat = liquid::ease(ui.ctx(), response.id.with("heat"), hover);
    let amount = liquid::ease(ui.ctx(), response.id.with("symbol"), toggle == Some(true));
    let down = liquid::feedback(ui, &response);
    let surface = area.shrink2(vec2(0., 1.));
    if heat > 0. {
        let fill = liquid::mix(HOVER, SELECTED, 0.4 * amount + 0.4 * down);
        painter.rect_filled(surface, CORNER_RADIUS, fill.gamma_multiply(0.72 * heat));
    }
    if enabled && response.has_focus() {
        painter.rect_stroke(
            surface,
            CORNER_RADIUS,
            Stroke::new(1_f32, MINT),
            StrokeKind::Inside,
        );
    }
    // 保留原有开关、文件夹的尺寸与位置，两行文字从控件左侧反推可用宽度。
    let mid = area.center().y;
    let control = if toggle.is_some() {
        rect(area.right() - 48., mid - 9.5, 35., 19.)
    } else {
        centered(area.right_center() - vec2(24., 0.), 19.)
    };
    let secondary = if enabled {
        MUTED
    } else {
        MUTED.gamma_multiply(0.7)
    };
    let tint = if enabled {
        let idle = if toggle.is_some() { 0.82 * amount } else { 0.35 };
        liquid::mix(MUTED, MINT, idle + 0.4 * heat)
    } else {
        secondary
    };
    let text = setting_icon(ui, area, control, symbol, 20. + heat - 2. * down, tint);
    // 细线从文字列开始，悬停时让位给底色。无说明时标题回到整行中心。
    if text.width() > 0. && heat < 1. {
        painter.hline(
            text.left()..=area.right() - 13.,
            area.bottom() - 0.5,
            Stroke::new(1_f32, DIVIDER.gamma_multiply(0.45 * (1. - heat))),
        );
    }
    let heading = if detail.is_empty() {
        text
    } else {
        rect(text.left(), mid - 21., text.width(), 22.)
    };
    line(
        ui,
        heading,
        title,
        15.,
        true,
        if enabled { TEXT } else { MUTED },
        Align::Min,
    );
    // 普通说明从末尾省略，路径保留首尾并直接使用路径绘制函数返回的截短状态。
    let caption = rect(text.left(), mid + 1., text.width(), 20.);
    let short_path = if let Some(on) = toggle {
        line(ui, caption, detail, 13., false, secondary, Align::Min);
        design::paint_switch(ui, response.id, control, on, enabled);
        false
    } else {
        let color = if enabled {
            liquid::mix(MUTED, MINT, heat)
        } else {
            secondary
        };
        glyph(ui, "folder", control, color);
        path_line(ui, caption, detail, 13., secondary)
    };
    // 仅在鼠标所在行核对完整字宽。标题与说明同时截短时合并提示，不重复可见的内容。
    if response.hovered() {
        let clipped = |value: &str, size, bold| {
            painter
                .layout_no_wrap(value.to_owned(), face(size, bold), TEXT)
                .size()
                .x
                > text.width()
        };
        let short_title = clipped(title, 15., true);
        let short_detail = short_path || (toggle.is_some() && clipped(detail, 13., false));
        if short_title && short_detail {
            response.on_hover_text(format!("{title}\n{detail}"));
        } else if short_title || short_detail {
            response.on_hover_text(if short_title { title } else { detail });
        }
    }
    clicked
}

/// 保持 56 高的完整命中区，单次激活只修改调用方持有的值，交由所在页面统一保存。
pub(super) fn toggle(ui: &mut Ui, icon: &str, title: &str, detail: &str, value: &mut bool) {
    let row = slot(ui, 56.);
    if setting_row(ui, row, icon, title, detail, Some(*value), true) {
        *value = !*value;
    }
}
