//! 地图的工具与标记复用启动器已有的图标。定位只移动视角，不改动世界和玩家记录。
use super::*;

fn label(name: &str, [x, z]: [f64; 2]) -> String {
    format!("{name}  ·  X {}   Z {}", x.floor() as i32, z.floor() as i32)
}

/// 在窄窗中先收紧工具间距，剩余宽度交给可截断的坐标栏。
pub(super) fn controls(
    ui: &mut Ui,
    bar: Rect,
    area: Rect,
    marks: Option<&Landmarks>,
    camera: &mut Camera,
) -> (Rect, bool) {
    let step = (bar.width() / 5.).min(38.);
    let target = |i: usize| {
        centered(
            bar.right_center() - vec2(step * (i as f32 + 0.5), 0.),
            (step - 2.).min(34.),
        )
    };
    for (i, icon, name, point, unavailable) in [
        (
            4,
            "pushpin",
            tr("出生点"),
            marks.and_then(|points| points.spawn),
            marks.map_or(tr("出生点"), |points| points.spawn_note.as_str()),
        ),
        (
            3,
            "user",
            tr("玩家位置"),
            marks.and_then(|points| points.player),
            marks.map_or(tr("玩家位置"), |points| points.player_note.as_str()),
        ),
    ] {
        let tip = point.map_or_else(|| unavailable.to_owned(), |p| label(name, p));
        if widgets::tool(ui, target(i), icon, &tip, Tone::Tab, point.is_some())
            && let Some(point) = point
        {
            camera.center = point;
        }
    }
    zoom(ui, area, camera, target(2), target(1));
    let reset = widgets::tool(ui, target(0), "refresh", tr("重新读取地图"), Tone::Tab, true);
    (bar.with_max_x(bar.right() - step * 5. - 4.), reset)
}

/// 历史对照和当前地图的倍率范围一致，按钮只围绕实际地图的中心缩放。
pub(super) fn zoom(ui: &mut Ui, area: Rect, camera: &mut Camera, out: Rect, inside: Rect) {
    camera.scale = camera.scale.max(Camera::min_scale(area));
    if widgets::tool(
        ui,
        out,
        "partial",
        tr("缩小"),
        Tone::Tab,
        camera.scale > Camera::min_scale(area),
    ) {
        camera.zoom(area, area.center(), 0.5);
    }
    if widgets::tool(ui, inside, "add", tr("放大"), Tone::Tab, camera.scale < 32.) {
        camera.zoom(area, area.center(), 2.);
    }
}

pub(super) fn navigate(ui: &mut Ui, area: Rect, camera: &mut Camera) -> Response {
    let response = ui.interact(
        area,
        ui.id().with("terrain-camera"),
        Sense::click_and_drag(),
    );
    let hover = response.hover_pos();
    if response.dragged() {
        let delta = response.drag_delta();
        camera.center[0] -= f64::from(delta.x) / camera.scale;
        camera.center[1] -= f64::from(delta.y) / camera.scale;
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if let Some(pointer) = hover {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
        // 消费地图内的滚轮增量，避免弹窗后方页面同时滚动。双击按指针位置放大一级。
        let scroll = ui.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta.y));
        let factor = if response.double_clicked() {
            2.
        } else {
            (f64::from(scroll) * 0.006).exp()
        };
        if factor != 1. {
            camera.zoom(area, pointer, factor);
        }
    }
    response
}

/// 无鼠标时显示视口中心。过窄时保留完整悬浮提示，异步进度与损坏区块提示各占独立位置。
pub(super) fn status(
    ui: &Ui,
    mut bar: Rect,
    point: [f64; 2],
    atlas: &atlas::Atlas,
    busy: bool,
    warning: Option<&str>,
) {
    if let Some(reason) = warning && bar.width() >= 22. {
        let spot = centered(bar.left_center() + vec2(11., 0.), 20.);
        glyph(ui, "notice", spot, AMBER);
        ui.interact(spot, ui.id().with("map-warning"), Sense::hover())
            .on_hover_text(reason);
        bar.min.x += 26.;
    }
    if busy && bar.width() > 20. {
        Spinner::new().paint_at(ui, centered(bar.left_center() + vec2(10., 0.), 16.));
        bar.min.x += 24.;
    }
    if bar.width() < 8. {
        return;
    }
    let [x, z] = point.map(|v| v.floor() as i32);
    let coords = match atlas.height(x, z) {
        Some(y) => format!("X {x}    Y {y}    Z {z}"),
        None => format!("X {x}    Z {z}"),
    };
    line(ui, bar, &coords, 13., false, TEXT, Align::Min);
    ui.interact(bar, ui.id().with("map-coordinates"), Sense::hover())
        .on_hover_text(format!("{coords}\n{}", tr("拖动平移，滚轮缩放，双击放大")));
}

/// 两个标记接近时将徽标分置左右，细线末端始终落在真实位置。所有装饰都裁切到地图内部。
pub(super) fn overlay(
    ui: &mut Ui,
    area: Rect,
    camera: &Camera,
    marks: &Landmarks,
    hover: Option<Pos2>,
    empty: bool,
    warning: Option<&str>,
) {
    let mut layer = widgets::pane(ui, area, "map-overlay");
    let ui = &mut layer;
    let painter = ui.painter();
    if area.height() < 36. {
        return;
    }
    let spawn = marks.spawn.map(|p| camera.screen(area, p));
    let player = marks.player.map(|p| camera.screen(area, p));
    // 只要两枚徽标可能相碰，就绕共同中点分开；整体约束中点，贴边时也不压在一起。
    let pair = spawn.zip(player).filter(|(a, b)| {
        area.contains(*a) && area.contains(*b) && (a.x - b.x).abs() < 34. && (a.y - b.y).abs() < 86.
    });
    for (symbol, name, pos, tint, side) in [
        ("pushpin", tr("出生点"), marks.spawn, AMBER, -1.),
        ("user", tr("玩家位置"), marks.player, MINT, 1.),
    ] {
        let Some(pos) = pos else { continue };
        let pin = camera.screen(area, pos);
        if !area.contains(pin) {
            continue;
        }
        let dx = if let Some((a, b)) = pair {
            let middle = ((a.x + b.x) * 0.5).clamp(area.left() + 34., area.right() - 34.);
            middle - pin.x + if a.x > b.x { -side } else { side } * 18.
        } else {
            0.
        };
        let dy = if pin.y < area.top() + 43. { 26. } else { -26. };
        let badge = (pin + vec2(dx, dy)).clamp(area.shrink(15.).min, area.shrink(15.).max);
        let ink = Color32::from_rgb(21, 31, 43);
        painter.line_segment([pin, badge], Stroke::new(3.5_f32, ink));
        painter.line_segment([pin, badge], Stroke::new(1.6_f32, tint));
        painter.circle(pin, 3.5, tint, Stroke::new(1.5_f32, ink));
        painter.circle(badge, 13., ink, Stroke::new(1.6_f32, tint));
        glyph(ui, symbol, centered(badge, 17.), tint);
        if hover.is_some_and(|p| p.distance(badge) < 15.) {
            ui.interact(centered(badge, 30.), ui.id().with(symbol), Sense::hover())
                .on_hover_text(label(name, pos));
        }
    }

    // 比例尺采用二的幂次，长度随连续缩放实时变化。矮窗将空间优先留给地形。
    if empty {
        let caption = if warning.is_some() {
            tr("此处地形读取失败")
        } else {
            tr("此处没有已保存的区块")
        };
        let y = if area.height() > 124. {
            area.center().y + 23.
        } else {
            area.bottom() - 27.
        };
        line(
            ui,
            rect(area.left(), y, area.width(), 24.),
            caption,
            13.,
            false,
            Color32::WHITE,
            Align::Center,
        );
    } else if area.height() >= 110. && area.width() >= 210. {
        let blocks = 2_f64.powf((80. / camera.scale).log2().floor()).max(1.);
        let width = (blocks * camera.scale) as f32;
        // 英文单位更长，给比例尺留出完整的数字和单位，避免与右侧边缘重叠。
        let (unit, reserve) = if crate::locale::english() {
            (if blocks == 1. { "block" } else { "blocks" }, 102.)
        } else {
            ("格", 67.)
        };
        let panel = rect(area.left() + 10., area.bottom() - 36., width + reserve, 26.);
        painter.rect_filled(panel, 6., Color32::from_black_alpha(162));
        let start = panel.left_center() + vec2(9., 0.);
        let end = start + vec2(width, 0.);
        let stroke = Stroke::new(1.5_f32, Color32::WHITE);
        painter.line_segment([start, end], stroke);
        for p in [start, end] {
            painter.line_segment([p - vec2(0., 4.), p + vec2(0., 4.)], stroke);
        }
        line(
            ui,
            panel.with_min_x(end.x + 7.),
            &format!("{blocks:.0} {unit}"),
            12.,
            false,
            Color32::WHITE,
            Align::Min,
        );
    }
}
