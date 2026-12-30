//! 选区、落点和可点击的坐标轴都是视口叠加层。存档光照较暗时仍可辨识当前工具和选中面。
use super::*;
use crate::design::face;

pub(super) const INK: Color32 = Color32::from_rgb(22, 32, 48);
const ICE: Color32 = Color32::from_rgb(102, 244, 226);
const GOLD: Color32 = Color32::from_rgb(255, 177, 68);
const LIGHT: Color32 = Color32::from_rgb(244, 249, 255);
const CUT: Color32 = Color32::from_rgb(255, 106, 108);
const AXES: [Color32; 3] = [
    Color32::from_rgb(255, 111, 128),
    Color32::from_rgb(144, 219, 104),
    Color32::from_rgb(103, 183, 255),
];

/// 在小窗口自动压缩按钮，给底部命中读数留出空间。
pub(super) fn rail(area: Rect) -> Rect {
    let n = ((area.height() - 68.) / 6.).clamp(21., 38.);
    let rows = if area.height() < 196. { 3. } else { 6. };
    rect(
        area.left() + 10.,
        area.top() + 10.,
        n * (6. / rows) + 8.,
        n * rows + 8.,
    )
}

fn compass(area: Rect) -> Rect {
    if area.width() < 225. || area.height() < 160. {
        return Rect::NOTHING;
    }
    let size = if area.width() < 375. || area.height() < 320. {
        72.
    } else {
        92.
    };
    centered(
        area.right_top() + vec2(-size * 0.5 - 11., size * 0.5 + 11.),
        size,
    )
}

pub(super) fn in_widget(area: Rect, p: Pos2) -> bool {
    rail(area).contains(p) || compass(area).contains(p)
}

fn corner(b: Selection, mask: usize) -> [f64; 3] {
    std::array::from_fn(|i| {
        if mask & (1 << i) == 0 {
            f64::from(b.min[i])
        } else {
            f64::from(b.max[i]) + 1.
        }
    })
}

fn edge(p: &Painter, points: [Pos2; 2], width: f32, color: Color32) {
    p.line_segment(
        points,
        Stroke::new(width + 1.8, Color32::from_black_alpha(130)),
    );
    p.line_segment(points, Stroke::new(width, color));
}

/// 只生成长方体的十二条边。世界边界和近裁切面都在投影之前处理。
fn wire(p: &Painter, view: &View, b: Selection, color: Color32, width: f32) {
    for m in 0..8 {
        for bit in [1, 2, 4] {
            if m & bit == 0
                && let Some(segment) = view.segment(corner(b, m), corner(b, m | bit))
            {
                edge(p, segment, width, color);
            }
        }
    }
}

/// 放置前用半透明的实际材质显示落点。只画面向观察者的三面，让后面的世界仍然可见。
fn ghost(
    ui: &Ui,
    view: &View,
    point: Point,
    id: &str,
    cache: &mut Option<(String, TextureHandle)>,
) {
    if cache.as_ref().is_none_or(|(last, _)| last != id) {
        let texture = materials::texture(id);
        let pixels = [texture.top, texture.side, texture.bottom].concat();
        let image = ColorImage::new([16, 48], pixels);
        *cache = Some((
            id.to_owned(),
            ui.ctx()
                .load_texture("方块落点", image, TextureOptions::NEAREST),
        ));
    }
    let Some((_, image)) = cache.as_ref() else {
        return;
    };
    let mut mesh = Mesh::with_texture(image.id());
    for axis in 0..3 {
        let eye = view.origin[axis] - (point[axis] - view.min[axis]) as f32;
        let front = if view.parallel.is_some() {
            if view.ahead[axis].abs() < 1e-6 {
                continue;
            }
            view.ahead[axis] < 0.
        } else {
            if (0.0..=1.0).contains(&eye) {
                continue;
            }
            eye > 1.
        };
        // u、v 与射线着色器一致。保持木板纹理朝向，顶面和底面独立读取。
        let row = if axis == 1 {
            if front { 0. } else { 2. }
        } else {
            1.
        };
        let tint = match (axis, front) {
            (1, true) => 255,
            (0, _) => 201,
            (2, _) => 229,
            _ => 165,
        };
        let color = Color32::from_rgba_unmultiplied(tint, tint, tint, 122);
        let start = mesh.vertices.len() as u32;
        let mut visible = true;
        for (u, v) in [(0_f32, 0_f32), (1., 0.), (1., 1.), (0., 1.)] {
            let side = if front { 1. } else { 0. };
            let delta = match axis {
                0 => [side, 1. - v, if front { 1. - u } else { u }],
                1 => [u, side, v],
                _ => [if front { u } else { 1. - u }, 1. - v, side],
            };
            let coord = std::array::from_fn(|i| f64::from(point[i]) + f64::from(delta[i]));
            let Some(pos) = view.project(coord) else {
                visible = false;
                break;
            };
            mesh.vertices.push(epaint::Vertex {
                pos,
                uv: pos2(u, (row + v) / 3.),
                color,
            });
        }
        if visible {
            mesh.add_triangle(start, start + 1, start + 2);
            mesh.add_triangle(start, start + 2, start + 3);
        } else {
            mesh.vertices.truncate(start as usize);
        }
    }
    if !mesh.indices.is_empty() {
        ui.painter_at(view.area).add(mesh);
    }
}

fn highlight(p: &Painter, view: &View, hit: Hit, color: Color32) {
    let Some(axis) = hit.normal.iter().position(|&x| x != 0) else {
        return;
    };
    let mask = usize::from(hit.normal[axis] > 0) << axis;
    let a = 1 << ((axis + 1) % 3);
    let b = 1 << ((axis + 2) % 3);
    let bounds = Selection::between(hit.pos, hit.pos);
    let points = [mask, mask | a, mask | a | b, mask | b].map(|i| corner(bounds, i));
    // 光标面使用真实投影多边形。相机贴近墙时仅画裁切后的轮廓，避免越过近面出现翻转。
    if let [Some(x), Some(y), Some(z), Some(w)] = points.map(|q| view.project(q)) {
        let tint = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 44);
        p.add(Shape::convex_polygon(vec![x, y, z, w], tint, Stroke::NONE));
    }
    for i in 0..4 {
        if let Some(seg) = view.segment(points[i], points[(i + 1) % 4]) {
            edge(p, seg, 1.8, color);
        }
    }
}

fn badge(ui: &Ui, area: Rect, pin: Pos2, text: &str, color: Color32, center: bool) {
    if area.width() < 75. || area.height() < 32. {
        return;
    }
    let label = ui
        .painter()
        .layout_no_wrap(text.to_owned(), face(12.5, true), color);
    let size = vec2((label.size().x + 22.).min(area.width() - 8.), 26.);
    let shift = if center { size.x * 0.5 } else { 0. };
    let at = pos2(
        (pin.x - shift).clamp(area.left() + 4., area.right() - size.x - 4.),
        pin.y.clamp(area.top() + 3., area.bottom() - size.y - 3.),
    );
    let r = Rect::from_min_size(at, size);
    ui.painter_at(area)
        .rect_filled(r, 7., INK.gamma_multiply(0.91));
    if label.size().x > size.x - 16. {
        line(
            ui,
            r.shrink2(vec2(9., 0.)),
            text,
            12.5,
            true,
            color,
            Align::Min,
        );
    } else {
        ui.painter_at(r)
            .galley(r.center() - label.size() * 0.5, label, color);
    }
}

/// 用相机基向量投影六根轴。后方的小圆先画，重合时单击前方轴可翻转到背面。
pub(super) fn gizmo(ui: &mut Ui, area: Rect, camera: &mut Camera3) {
    let square = compass(area);
    if !square.is_positive() {
        return;
    }
    let p = ui.painter_at(square);
    let view = camera.view(area, [0; 3]);
    let center = square.center();
    let length = square.width() * 0.5 - 11.;
    let mut points = Vec::with_capacity(6);
    for (i, color) in AXES.into_iter().enumerate() {
        for neg in [false, true] {
            let sign = if neg { -1. } else { 1. };
            let end = center + vec2(view.right[i], -view.up[i]) * length * sign;
            points.push((-sign * view.ahead[i], i, neg, end, color));
        }
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    let r = ui.interact(square, ui.id().with("xyz-compass"), Sense::click_and_drag());
    // 方向轴本身支持左键环绕，触控板也能绕过场景中的拆放工具安全转动。
    if r.dragged() {
        camera.orbit(r.drag_delta());
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        ui.ctx().request_repaint();
    }
    let active = r
        .hover_pos()
        .and_then(|pos| points.iter().rev().find(|x| x.3.distance(pos) < 11.));
    if r.hovered() {
        p.circle_filled(center, square.width() * 0.5, INK.gamma_multiply(0.43));
    }
    for &(_, _, neg, to, c) in &points {
        p.line_segment(
            [center, to],
            Stroke::new(3.5_f32, Color32::from_black_alpha(100)),
        );
        p.line_segment(
            [center, to],
            Stroke::new(1.9_f32, if neg { c.gamma_multiply(0.75) } else { c }),
        );
    }
    for &(depth, i, neg, to, c) in &points {
        let hot = active.is_some_and(|a| a.1 == i && a.2 == neg);
        let radius = if neg { 6.2 } else { 9. };
        p.circle(
            to,
            radius,
            if neg { INK } else { c },
            (
                if hot { 2.0 } else { 1.4 },
                if hot {
                    LIGHT
                } else if neg {
                    c
                } else {
                    INK
                },
            ),
        );
        if !neg {
            p.text(
                to,
                Align2::CENTER_CENTER,
                ["X", "Y", "Z"][i],
                face(11., true),
                INK,
            );
        }
        if hot && !r.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            if r.clicked() {
                let flip = depth > 0.9999 || ui.input(|s| s.modifiers.ctrl);
                camera.axis(i, neg ^ flip);
                ui.ctx().request_repaint();
            }
        }
    }
    r.on_hover_text(t(
        "拖动环绕，单击坐标轴对齐视图，再次单击翻转",
        "Drag to orbit. Click an axis to align, click again to flip",
    ));
}

impl Editor {
    pub(super) fn draw3d(&mut self, ui: &Ui, scene: &Scene, view: View, hover: Option<Hit>) {
        let area = view.area;
        let p = ui.painter_at(area);
        let area_mode = !self.direct_mode() || self.history_preview();
        if area_mode && let Some(b) = self.bounds() {
            let color = if self.preview.is_some() { ICE } else { GOLD };
            wire(&p, &view, b, color, 1.85);
            // 标记两角，改动任意坐标后立刻在对应的方块中心跟随。
            if !self.fixed_preview() && !self.placing()
                && let Some(corners) = self.corners
            {
                for (i, point) in corners.iter().enumerate() {
                    if let Some(pin) = view.project(point.map(|n| f64::from(n) + 0.5))
                        && area.shrink(10.).contains(pin)
                    {
                        if i == 1 && corners[0] == corners[1] {
                            continue;
                        }
                        p.circle(pin, 9.5, INK, (1.4, color));
                        p.text(
                            pin,
                            Align2::CENTER_CENTER,
                            ["A", "B"][i],
                            face(11., true),
                            color,
                        );
                    }
                }
            }
            let [w, h, d] = b.size();
            if area.width() > 300. {
                badge(
                    ui,
                    area,
                    area.center_top() + vec2(0., 11.),
                    &format!("{w} × {h} × {d}"),
                    color,
                    true,
                );
            }
        } else if !area_mode
            && let Some(chosen) = self.space.chosen
            && scene.visible(chosen.pos).is_some()
        {
            wire(
                &p,
                &view,
                Selection::between(chosen.pos, chosen.pos),
                GOLD,
                1.85,
            );
        }

        let compare = self.space.draft.before || self.preview.as_ref().is_some_and(|p| p.original);
        if let Some(hit) = hover {
            let editing = !compare && self.preview.is_none();
            let mut color = LIGHT;
            if editing && self.placing() {
                // 虚框仅表示下一次单击的落点，真实方块则在后台校验后用原有三维补丁渲染。
                let anchor = if ui.input(|input| input.modifiers.shift) { hit.pos } else { hit.adjacent() };
                if let Some(bounds) = self.placement_bounds(Some(anchor)) {
                    wire(&p, &view, bounds, ICE, 1.25);
                }
            }
            if editing && self.space.tool == Instrument::Remove {
                color = CUT;
            }
            if editing && self.space.tool == Instrument::Place && self.space.stroke.is_none() {
                let next = hit.adjacent();
                let valid = matches!(
                    scene.visible(next),
                    Some("minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
                ) && scene.original(next).is_ok()
                    && !self.target.is_empty()
                    && self.target != "minecraft:air";
                if valid {
                    ghost(ui, &view, next, &self.target, &mut self.space.ghost);
                }
                color = if valid { ICE } else { CUT };
                wire(&p, &view, Selection::between(next, next), color, 1.45);
            }
            if editing && self.space.tool == Instrument::Paint {
                color = ICE;
            }
            if self.space.stroke.is_none() {
                highlight(&p, &view, hit, color);
            }
            let [x, y, z] = hit.pos;
            let id = scene.visible(hit.pos).unwrap_or("");
            let name = if crate::locale::english() {
                id.strip_prefix("minecraft:").unwrap_or(id)
            } else {
                materials::name(id)
            };
            // 预览中的保护判定优先匹配将要提交的选区掩码，避免把跳过的格子误认为已修改。
            let state = self
                .preview
                .as_ref()
                .map_or(0, |preview| preview.plan.mask.state(hit.pos));
            let protected = state == 2
                || scene
                    .index(hit.pos)
                    .is_some_and(|i| scene.base.protected[i]);
            let text = if protected {
                format!(
                    "{x}   {y}   {z}    ·    {name}    ·    {}",
                    t("受保护", "Protected")
                )
            } else if state == 1
                || self.preview.is_none() && self.space.draft.changes.contains_key(&hit.pos)
            {
                format!(
                    "{x}   {y}   {z}    ·    {name}    ·    {}",
                    t("已改动", "Modified")
                )
            } else {
                format!("{x}   {y}   {z}    ·    {name}")
            };
            // 放置时显示即将写入的相邻格。普通选择已有侧栏读数时不在画布上重复一份。
            if self.space.tool == Instrument::Place && editing && self.space.stroke.is_none() {
                let [x, y, z] = hit.adjacent();
                let target = format!("{}    ·    {x}   {y}   {z}", t("落点", "Target"));
                badge(
                    ui,
                    area,
                    area.left_bottom() + vec2(11., -37.),
                    &target,
                    color,
                    false,
                );
            } else if area_mode || protected || self.space.chosen.is_none_or(|h| h.pos != hit.pos) {
                badge(
                    ui,
                    area,
                    area.left_bottom() + vec2(11., -37.),
                    &text,
                    if protected { GOLD } else { LIGHT },
                    false,
                );
            }
        }
        if compare || scene.stale {
            let text = if scene.stale {
                t("区块已变化", "Chunk changed")
            } else {
                t("原始地形", "Original")
            };
            badge(
                ui,
                area,
                area.center_top() + vec2(0., if area_mode { 45. } else { 11. }),
                text,
                GOLD,
                true,
            );
        }
    }
}
