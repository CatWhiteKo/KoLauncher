//! 首页布局单选行。缩略图只使用当前主题的矢量色块，不读取实例图片或角色资源。
use super::*;
use crate::design::theme::HomeLayout;

const PREVIEW: Vec2 = Vec2::new(64., 40.);
const GAP: f32 = 6.;

pub(super) fn row(ui: &mut Ui, caption_width: f32, title: &str, current: &mut HomeLayout) {
    let options = [
        (HomeLayout::Cover, t("实例封面", "Instance cover")),
        (HomeLayout::Character, t("角色场景", "Character scene")),
    ];
    // 按较长译文的实际字宽和单选项内边距等分两格，切换选中项不改变布局。
    let label_width = options
        .iter()
        .map(|(_, name)| widgets::choice_size(ui, name, false).0)
        .fold(PREVIEW.x + 12., f32::max);
    let inline_width = label_width + PREVIEW.x + 8.;
    let column = caption_width + ui.spacing().item_spacing.x;
    // 与外观其他行一样为滚动条留出 8 点。先把图放到文字上方，再按需将标题移到上一行。
    let available = (ui.available_width() - 8.).max(0.);
    let pair_width = 2. * label_width + GAP;
    let above = available < column + pair_width;
    let offset = if above { 0. } else { column };
    // 若整行也放不下两份完整译文，改为上下两格，不截掉用于区分布局的名称。
    let single = available < pair_width;
    let room = if single {
        available
    } else {
        (available - offset - GAP) * 0.5
    };
    let width = room.min(inline_width);
    let compact = width < inline_width;
    let height = PREVIEW.y + if compact { 34. } else { 12. };
    let group_height = if single { 2. * height + GAP } else { height };
    let area = widgets::slot(ui, group_height + if above { 34. } else { 0. });
    let top = if above {
        area.top()
    } else {
        area.center().y - 17.
    };
    let heading = rect(area.left(), top, caption_width.min(available), 34.);
    let mut label = widgets::pane(ui, heading, "home-layout-title");
    caption(&mut label, heading.width(), title);

    // 整格响应鼠标和键盘，以枚举值而非译文标识焦点。先收齐输入，保证同一帧只有一项选中。
    let mut origin = pos2(area.left() + offset, area.bottom() - group_height);
    let step = if single {
        vec2(0., height + GAP)
    } else {
        vec2(width + GAP, 0.)
    };
    let choices = options.map(|(layout, name)| {
        let cell = Rect::from_min_size(origin, vec2(width, height));
        origin += step;
        let tip = if width < label_width { name } else { "" };
        let mut response = hit(ui, cell, ("home-layout", layout), tip);
        if response.clicked() && *current != layout {
            *current = layout;
            response.mark_changed();
            ui.ctx().request_repaint();
        }
        (layout, name, response)
    });
    // 选中底色在两幅图下方滑动，缩窗重排时不沿旧轨道移动。
    if let Some((_, _, active)) = choices.iter().find(|(layout, ..)| *layout == *current) {
        let track = ui
            .id()
            .with(("home-layout-selection", above, single, width.to_bits()));
        liquid::selection(ui, track, active.rect, ACCENT_FILL);
    }
    for (layout, name, response) in choices {
        let selected = *current == layout;
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::RadioButton, ui.is_enabled(), selected, name)
        });
        let cell = response.rect;
        if !ui.is_rect_visible(cell) {
            continue;
        }
        // 悬停和焦点与选中态分开，键盘移动到未选项时仍能辨认当前偏好。
        liquid::hover(
            ui,
            response.id,
            cell,
            response.hovered() && !selected,
            HOVER,
        );
        if response.has_focus() {
            ui.painter().rect_stroke(
                cell,
                CORNER_RADIUS,
                Stroke::new(1_f32, MINT),
                StrokeKind::Inside,
            );
        }
        // 横排时两图左对齐，窄窗改为图文各自居中；按压只移动示意图，不挤动相邻文字。
        let center = if compact {
            pos2(cell.center().x, cell.top() + 6. + PREVIEW.y * 0.5)
        } else {
            pos2(cell.left() + 10. + PREVIEW.x * 0.5, cell.center().y)
        };
        let preview = Rect::from_center_size(center, PREVIEW);
        let down = liquid::feedback(ui, &response);
        thumbnail(ui, preview.translate(vec2(0., down)), layout);
        let label = if compact {
            cell.shrink2(vec2(4., 0.)).with_min_y(preview.bottom())
        } else {
            cell.with_min_x(preview.right() + 4.)
                .with_max_x(cell.right() - 6.)
        };
        // 微缩布局和其它单选共用强调色，模式切换后无需另存选中状态。
        let accent = if crate::design::scene::active() { MINT } else { ACCENT_TEXT };
        let color = if selected { accent } else { TEXT };
        line(ui, label, name, 14., true, color, Align::Center);
    }
}

/// 两图使用相同的 64 × 40 坐标系，突出实例栏、主视觉与启动按钮的位置差异。
fn thumbnail(ui: &Ui, area: Rect, layout: HomeLayout) {
    let painter = ui.painter();
    painter.rect_filled(area, 5, BG);
    let block = |left, top, width, height, color| {
        let tile = rect(area.left() + left, area.top() + top, width, height);
        painter.rect_filled(tile, 0, color);
    };
    // 封面只占右上区域，角色场景则铺满窗口。阶梯山脊和方月共用主题色。
    let horizon = if layout == HomeLayout::Cover {
        26.
    } else {
        32.
    };
    for (step, height) in [4., 8., 6., 10., 14., 18., 12., 8.].into_iter().enumerate() {
        block(
            30. + step as f32 * 4.,
            horizon - height,
            4.,
            height,
            ACCENT_FILL,
        );
    }
    block(39., 5., 4., 4., MINT);
    match layout {
        HomeLayout::Cover => {
            // 左侧固定实例栏，封面内靠左排列标题和启动键，底部留出两组工具。
            block(2., 4., 12., 32., PANEL);
            block(17., 10., 16., 3., TEXT);
            block(17., 15., 10., 2., MUTED);
            block(17., 20., 11., 5., AMBER);
            block(17., 30., 19., 5., OUTLINE);
            block(40., 30., 20., 5., OUTLINE);
        }
        HomeLayout::Character => {
            // 示意图与角色机位同样保留上方天空，双耳到靴底占画面约一半。
            block(28., 13., 2., 2., AMBER);
            block(34., 13., 2., 2., AMBER);
            block(28., 15., 8., 6., AMBER);
            block(29., 17., 1., 2., BG);
            block(34., 17., 1., 2., BG);
            block(27., 21., 10., 2., MINT);
            block(29., 23., 6., 5., TEXT);
            block(25., 23., 3., 4., MINT);
            block(36., 23., 3., 4., MINT);
            block(28., 28., 3., 6., MINT);
            block(33., 28., 3., 6., MINT);
            block(47., 32., 14., 5., AMBER);
        }
    }
    // 同一列实例在封面中贴靠侧栏，在角色场景中直接浮于背景。
    block(4., 9., 8., 4., MINT);
    block(4., 18., 8., 2., MUTED);
    block(4., 26., 8., 2., MUTED);
    painter.rect_stroke(area, 5, Stroke::new(1_f32, OUTLINE), StrokeKind::Inside);
}
