//! 编辑器的所有交互都投影到地图本身，选框、缩放中心和高亮纹理共用双精度相机。
use super::*;
use crate::design::face;

const EDGE: Color32 = Color32::from_rgb(129, 235, 246);
const INK: Color32 = Color32::from_rgb(13, 27, 43);

/// 外边线画在最后一格的右下边界。即使仅选一个方块，框也具有一个完整像素单元的宽高。
fn project(camera: &Camera, area: Rect, b: Selection) -> Rect {
    let first = camera.screen(area, [f64::from(b.min[0]), f64::from(b.min[2])]);
    let last = camera.screen(area, [f64::from(b.max[0]) + 1., f64::from(b.max[2]) + 1.]);
    Rect::from_min_max(first, last)
}

fn cell(camera: &Camera, area: Rect, point: Pos2) -> [i32; 2] {
    camera
        .world(area, point)
        .map(|v| v.floor().clamp(-30_000_000., 29_999_999.) as i32)
}

fn handle(frame: Rect, pos: Pos2, scale: f64) -> Option<[bool; 2]> {
    let right = pos.x > frame.center().x;
    let bottom = pos.y > frame.center().y;
    let corner = pos2(
        if right { frame.right() } else { frame.left() },
        if bottom { frame.bottom() } else { frame.top() },
    );
    // 小框的手柄命中半径尽可能收紧，避免点击紧邻方块时意外修改原选区。
    let radius = (scale as f32 * 1.25).clamp(4., 9.);
    (corner.distance(pos) <= radius).then_some([right, bottom])
}

/// 将确认过的范围整体放回视图，给四角手柄及尺寸标签留出外边距。
pub(super) fn fit(camera: &mut Camera, area: Rect, b: Selection) {
    let [w, _, d] = b.size();
    camera.center = [0, 2].map(|axis| (f64::from(b.min[axis]) + f64::from(b.max[axis]) + 1.) * 0.5);
    camera.scale = ((f64::from(area.width()) / w as f64).min(f64::from(area.height()) / d as f64)
        * 0.76)
        .clamp(Camera::min_scale(area), 32.);
}

impl Editor {
    pub(super) fn open_history(
        &mut self,
        ctx: &Context,
        map: &mut Panel,
        viewport: Rect,
        plan: Arc<region::Plan>,
    ) {
        if self.pending_blocks() {
            return;
        }
        self.invalidate();
        self.blueprints = None;
        self.dragging = false;
        self.tool = Tool::Pan;
        let bounds = plan.brush.bounds;
        let area = viewport.with_min_y(viewport.top() + 39.);
        fit(&mut map.camera, area, bounds);
        self.frame_3d(bounds, area);
        if self
            .layer
            .is_some_and(|y| y < bounds.min[1] || y > bounds.max[1])
        {
            self.layer = None;
        }
        self.preview = Some(Preview::new(ctx, plan, self.layer));
        ctx.request_repaint();
    }

    /// 主要手势始终保留在最左侧。缩窗时先把次要工具收起，再将图层标签压成图标。
    pub(in crate::settings::saves::worlds::map) fn toolbar(
        &mut self,
        ui: &mut Ui,
        bar: Rect,
        area: Rect,
        camera: &mut Camera,
        atlas: &atlas::Atlas,
    ) -> bool {
        let mut pane = widgets::pane(ui, bar, "edit-tools");
        if self.writing() {
            pane.disable();
        }
        let ui = &mut pane;
        camera.scale = camera.scale.max(Camera::min_scale(area));
        let wide = bar.width() >= 480.;
        let step: f32 = if wide { 36. } else { 30. };
        let left = |i: f32| {
            centered(
                bar.left_center() + vec2(step * (i + 0.5), 0.),
                (step - 2.).min(34.),
            )
        };
        let right = |i: f32| {
            centered(
                bar.right_center() - vec2(step * (i + 0.5), 0.),
                (step - 2.).min(34.),
            )
        };
        let tone = |active| if active { Tone::Active } else { Tone::Tab };
        for (i, tool, icon, tip) in [
            (
                0.,
                Tool::Select,
                "area-select",
                t(
                    "框选方块 · 拖动四角调整范围",
                    "Select · Drag corners to resize",
                ),
            ),
            (
                1.,
                Tool::Pan,
                "area-move",
                t(
                    "平移地图 · 也可按住右键拖动",
                    "Pan · Or drag with the right mouse button",
                ),
            ),
        ] {
            if widgets::tool(
                ui,
                left(i),
                icon,
                tip,
                tone(self.tool == tool),
                tool != Tool::Select || !self.fixed_preview(),
            ) {
                self.tool = tool;
                self.dragging = false;
            }
        }
        let mut count = 2.;
        if bar.width() >= 370. {
            if widgets::tool(
                ui,
                left(count),
                "area-frame",
                t("居中并缩放到选区", "Fit selection"),
                Tone::Tab,
                self.bounds().is_some(),
            ) && let Some(b) = self.bounds()
            {
                fit(camera, area, b);
            }
            count += 1.;
        }
        if wide {
            if widgets::tool(
                ui,
                left(count),
                "grid",
                t("显示区块网格", "Chunk grid"),
                tone(self.grid),
                true,
            ) {
                self.grid = !self.grid;
            }
            count += 1.;
        }

        // 切片首次取值优先来自选区，其次使用可见地形高度，不假定世界的地平线或维度上限。
        let center = camera.center.map(|v| v.floor() as i32);
        let altitude = self
            .layer
            .or_else(|| self.bounds().map(|bounds| bounds.min[1]))
            .or_else(|| self.active_y(atlas, center[0], center[1]))
            .or_else(|| {
                let key = (center[0].div_euclid(16), center[1].div_euclid(16));
                if let Some(Tile::Loaded(tile)) = atlas.get(key) {
                    tile.iter()
                        .find(|s| s.color != Color32::TRANSPARENT)
                        .map(|s| s.height)
                } else {
                    None
                }
            });
        let zoom = bar.width() >= 420.;
        let end = if zoom { 3. } else { 1. };
        let mut layers = bar
            .with_min_x(bar.left() + count * step + 6.)
            .with_max_x(bar.right() - end * step - 6.);
        if layers.width() >= 62. {
            let limit = if self.layer.is_some() { 240. } else { 158. };
            layers = Rect::from_center_size(layers.center(), vec2(layers.width().min(limit), 34.));
            let tabs = if self.layer.is_some() {
                layers.with_max_x(layers.right() - 76.)
            } else {
                layers
            };
            let entries = [
                ("mountain", t("地表", "Surface")),
                ("nested", t("切片", "Slice")),
            ];
            if let Some(index) =
                widgets::tab_strip(ui, tabs, &entries, usize::from(self.layer.is_some()))
            {
                if index == 0 {
                    self.layer = None;
                } else if altitude.is_some() {
                    self.layer = altitude;
                } else {
                    self.error =
                        Some(t("请先定位到有地形的区块。", "Locate a loaded chunk first.").into());
                }
            }
            if let Some(y) = self.layer.as_mut()
                && tabs.right() < layers.right()
            {
                let field = layers.with_min_x(tabs.right() + 5.).shrink2(vec2(0., 2.));
                let mut slot = widgets::pane(ui, field, "slice-height");
                slot.spacing_mut().interact_size = field.size();
                slot.add_sized(
                    field.size(),
                    DragValue::new(y)
                        .speed(0.25)
                        .prefix("Y ")
                        .range(-2048..=2047),
                )
                .on_hover_text(t(
                    "拖动或点击输入查看高度，选区范围不变",
                    "View height · The selection stays unchanged",
                ));
            }
        }
        if zoom {
            if widgets::tool(
                ui,
                right(2.),
                "partial",
                t("缩小", "Zoom out"),
                Tone::Tab,
                camera.scale > Camera::min_scale(area),
            ) {
                camera.zoom(area, area.center(), 0.5);
            }
            if widgets::tool(
                ui,
                right(1.),
                "add",
                t("放大", "Zoom in"),
                Tone::Tab,
                camera.scale < 32.,
            ) {
                camera.zoom(area, area.center(), 2.);
            }
        }
        if widgets::tool(
            ui,
            right(0.),
            "refresh",
            t("重新读取地图", "Reload terrain"),
            Tone::Tab,
            true,
        ) {
            self.invalidate();
            self.sample = None;
            self.dragging = false;
            self.space.release();
            return true;
        }
        false
    }

    /// 地表视图对一列内的草稿作汇总。光标定位到该列最高的修改，切片则始终使用明确输入的高度。
    fn active_y(&self, atlas: &atlas::Atlas, x: i32, z: i32) -> Option<i32> {
        if let Some(y) = self.layer {
            return Some(y);
        }
        if !self.history_preview() && self.preview.as_ref().is_none_or(|p| !p.original) {
            // 草稿以 X、Y、Z 排序，只扫描指定 X，由高到低选出 Z 对应的第一格。
            // 蓝图预览还没有并入草稿，坐标读数要跟随计划中刚出现的屋顶，而不是旧地表。
            let visible = self.preview.as_ref()
                .filter(|_| self.blueprint_preview())
                .and_then(|preview| preview.plan.direct.as_deref())
                .unwrap_or(&self.space.draft.changes);
            let column = visible.range([x, i32::MIN, i32::MIN]..=[x, i32::MAX, i32::MAX]);
            if let Some((&pos, _)) = column.rev().find(|(pos, _)| pos[2] == z) {
                return Some(pos[1]);
            }
        }
        atlas.height(x, z)
    }

    /// 鼠标按下时绑定真实的起始格。角点拖动只修改水平范围，不覆盖用户已经指定的两个高度。
    fn begin(
        &mut self,
        camera: &Camera,
        area: Rect,
        atlas: &atlas::Atlas,
        point: Pos2,
        resize: bool,
        extend: bool,
    ) {
        self.invalidate();
        self.drag_offset = [0; 2];
        let [x, z] = cell(camera, area, point);
        if self.placing() {
            // 地表单击与三维点上表面一致；切片直接使用当前 Y，Shift 则明确指向地表自身。
            self.dragging = false;
            if let Some(height) = self.active_y(atlas, x, z) {
                let offset = i32::from(self.layer.is_none() && !extend);
                self.set_anchor([x, height.saturating_add(offset), z]);
            } else {
                self.error = Some(t("请点击已加载的地表或切换到切片。", "Pick loaded terrain or use a slice.").into());
            }
            return;
        }
        self.select_blueprint_area();
        if let Some(mut corners) = self.corners {
            let bounds = Selection::between(corners[0], corners[1]);
            if resize
                && let Some([right, bottom]) =
                    handle(project(camera, area, bounds), point, camera.scale)
            {
                for (axis, positive) in [(0, right), (2, bottom)] {
                    corners[0][axis] = if positive {
                        bounds.min[axis]
                    } else {
                        bounds.max[axis]
                    };
                    corners[1][axis] = if positive {
                        bounds.max[axis]
                    } else {
                        bounds.min[axis]
                    };
                }
                // 右、下边线位于闭区间外一格。记录抓取偏移，沿一个方向拖动时另一轴不能跳动。
                self.drag_offset = [corners[1][0] - x, corners[1][2] - z];
                self.corners = Some(corners);
                self.dragging = true;
                return;
            }
            if extend {
                corners[1][0] = x;
                corners[1][2] = z;
                self.corners = Some(corners);
                self.dragging = true;
                return;
            }
        }
        let Some(y) = self.active_y(atlas, x, z) else {
            self.error = Some(
                t(
                    "起点没有可见地表，请在已加载的地形上框选或切到指定高度。",
                    "No surface here. Select loaded terrain or use a slice.",
                )
                .to_owned(),
            );
            self.dragging = false;
            return;
        };
        self.corners = Some([[x, y, z]; 2]);
        self.dragging = true;
    }

    pub(in crate::settings::saves::worlds::map) fn navigate(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        camera: &mut Camera,
        atlas: &atlas::Atlas,
        world: &WorldRef,
        region: DirectoryId,
    ) -> Option<Pos2> {
        let response = ui.interact(area, ui.id().with("block-canvas"), Sense::click_and_drag());
        let hover = response.hover_pos();
        if self.writing() || !ui.is_enabled() {
            return None;
        }
        let primary = PointerButton::Primary;
        let pan = response.dragged_by(PointerButton::Secondary)
            || response.dragged_by(PointerButton::Middle)
            || (self.tool == Tool::Pan && response.dragged_by(primary));
        if pan {
            let delta = response.drag_delta();
            camera.center[0] -= f64::from(delta.x) / camera.scale;
            camera.center[1] -= f64::from(delta.y) / camera.scale;
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            return hover;
        }
        if let Some(pos) = hover {
            let resize = self
                .bounds()
                .and_then(|b| handle(project(camera, area, b), pos, camera.scale));
            ui.ctx().set_cursor_icon(match self.tool {
                Tool::Pan => CursorIcon::Grab,
                Tool::Select if resize.is_some() && !self.placing() => {
                    if resize.is_some_and(|[x, z]| x == z) {
                        CursorIcon::ResizeNwSe
                    } else {
                        CursorIcon::ResizeNeSw
                    }
                }
                _ => CursorIcon::Crosshair,
            });
            let scroll = ui.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta.y));
            if scroll != 0. {
                camera.zoom(area, pos, (f64::from(scroll) * 0.006).exp());
            }
        }
        // 右键轻点退出吸管。普通单击表示一个方块，Shift 点击把已有的 B 点移到光标。
        if response.secondary_clicked() && matches!(self.tool, Tool::Sample(_)) {
            self.tool = Tool::Select;
            return hover;
        }
        if let Some(pos) = response.interact_pointer_pos()
            && response.clicked_by(primary)
        {
            match self.tool {
                Tool::Sample(field) => {
                    let [x, z] = cell(camera, area, pos);
                    if let Some(y) = self.active_y(atlas, x, z) {
                        self.invalidate();
                        // 俯视图也要吸取预备写入的材质，同一格不能显示木板却从磁盘吸出石头。
                        if let Some(change) = self.space.draft.changes.get(&[x, y, z]) {
                            self.choose(field, change.target.clone());
                            return hover;
                        }
                        let world = world.clone();
                        self.sample = Some(Task::start(ui.ctx(), "读取方块", move |job| {
                            job.check()?;
                            let id = region::sample(world, region, [x, y, z])?;
                            Ok((field, id))
                        }));
                        self.tool = Tool::Select;
                    } else {
                        self.error = Some(t("这里没有可见方块。", "No visible block here.").into());
                    }
                }
                Tool::Select => {
                    self.begin(
                        camera,
                        area,
                        atlas,
                        pos,
                        false,
                        ui.input(|i| i.modifiers.shift),
                    );
                    self.dragging = false;
                }
                Tool::Pan => (),
            }
        }
        if self.tool == Tool::Select {
            if response.drag_started_by(primary)
                && let Some(pos) = ui.input(|i| i.pointer.press_origin())
            {
                self.begin(
                    camera,
                    area,
                    atlas,
                    pos,
                    true,
                    ui.input(|i| i.modifiers.shift),
                );
            }
            if self.dragging
                && (response.dragged_by(primary) || response.drag_stopped_by(primary))
                && let Some(pos) = response.interact_pointer_pos()
                && let Some(points) = self.corners.as_mut()
            {
                let [x, z] = cell(
                    camera,
                    area,
                    pos.clamp(area.min, area.max - vec2(0.01, 0.01)),
                );
                points[1][0] = (x + self.drag_offset[0]).clamp(-30_000_000, 29_999_999);
                points[1][2] = (z + self.drag_offset[1]).clamp(-30_000_000, 29_999_999);
            }
        }
        if !ui.input(|i| i.pointer.button_down(primary)) {
            self.dragging = false;
        }
        hover
    }

    /// 编辑器不把出生点徽标压在选区上。坐标和可缩放的格线始终对应光标下的真实方块。
    pub(in crate::settings::saves::worlds::map) fn overlay(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        camera: &Camera,
        atlas: &atlas::Atlas,
        hover: Option<Pos2>,
        busy: bool,
        empty: bool,
        warning: Option<&str>,
    ) {
        let painter = ui.painter_at(area);
        if area.width() < 120. || area.height() < 60. {
            return;
        }
        // 混合改动的包围盒可能远大于当前拖出的选区。按各自的真实坐标投影，绝不将整份草稿拉伸到选框内。
        if let Some(preview) = &self.preview {
            if !preview.original {
                let extent = project(camera, area, preview.plan.brush.bounds);
                painter.image(
                    preview.footprint.id(),
                    extent,
                    rect(0., 0., 1., 1.),
                    Color32::WHITE,
                );
            }
        } else if let Some(bounds) = self.space.draft.bounds() {
            let version = self.space.draft.version;
            if self
                .space
                .projection
                .as_ref()
                .is_none_or(|(v, y, _, _)| *v != version || *y != self.layer)
            {
                let handle = ui.ctx().load_texture(
                    "三维草稿投影",
                    region::changes_image(&self.space.draft.changes, bounds, self.layer),
                    TextureOptions::NEAREST,
                );
                self.space.projection = Some((version, self.layer, bounds, handle));
            }
            if let Some((_, _, b, image)) = &self.space.projection {
                painter.image(
                    image.id(),
                    project(camera, area, *b),
                    rect(0., 0., 1., 1.),
                    Color32::WHITE,
                );
            }
        } else {
            self.space.projection = None;
        }
        // 未核对前只显示半透明的真实材料投影；预览成功后由计划的精确改动取代它。
        if self.preview.is_none()
            && let Some(bounds) = self.placement_bounds(None)
            && let Some(texture) = self.placement_image(ui.ctx())
        {
            painter.image(
                texture,
                project(camera, area, bounds),
                rect(0., 0., 1., 1.),
                Color32::from_white_alpha(175),
            );
        }
        // 放大到一格可分辨时自动显示方块细线，区块粗线由工具栏开关控制。
        if camera.scale >= 9. {
            grid(&painter, camera, area, 1, Color32::from_black_alpha(52));
        }
        if self.grid {
            grid(&painter, camera, area, 16, Color32::from_white_alpha(114));
        }
        let point = hover.unwrap_or(area.center());
        let [x, z] = cell(camera, area, point);
        let y = self.active_y(atlas, x, z);
        if hover.is_some() && self.tool != Tool::Pan && !self.dragging && camera.scale >= 3. {
            let top = camera.screen(area, [f64::from(x), f64::from(z)]);
            let spot = Rect::from_min_size(top, Vec2::splat(camera.scale as f32));
            painter.rect_stroke(spot, 0, Stroke::new(2.5_f32, INK), StrokeKind::Outside);
            painter.rect_stroke(
                spot,
                0,
                Stroke::new(1_f32, Color32::WHITE),
                StrokeKind::Inside,
            );
        }
        if let Some(bounds) = self.bounds() {
            let frame = project(camera, area, bounds);
            if frame.intersects(area) {
                let shade = Color32::from_black_alpha(50);
                let inner = frame.intersect(area);
                for band in [
                    area.with_max_y(inner.top()),
                    area.with_min_y(inner.bottom()),
                    Rect::from_min_max(pos2(area.left(), inner.top()), inner.left_bottom()),
                    Rect::from_min_max(inner.right_top(), pos2(area.right(), inner.bottom())),
                ] {
                    if band.is_positive() {
                        painter.rect_filled(band, 0, shade);
                    }
                }
                if self.preview.is_none() {
                    painter.rect_filled(
                        frame,
                        0,
                        Color32::from_rgba_unmultiplied(104, 229, 246, 48),
                    );
                }
                painter.rect_stroke(frame, 0, Stroke::new(3.6_f32, INK), StrokeKind::Middle);
                painter.rect_stroke(frame, 0, Stroke::new(1.7_f32, EDGE), StrokeKind::Middle);
                if !self.fixed_preview() && !self.placing() {
                    for corner in [frame.min, frame.right_top(), frame.left_bottom(), frame.max] {
                        painter.rect(
                            centered(corner, 8.),
                            2.,
                            Color32::WHITE,
                            Stroke::new(1.4_f32, INK),
                            StrokeKind::Middle,
                        );
                    }
                }
                let [w, h, d] = bounds.size();
                let text = format!("{w} × {h} × {d}");
                let top = if frame.top() > area.top() + 38. {
                    frame.top() - 21.
                } else {
                    frame.bottom() + 21.
                };
                chip(
                    &painter,
                    area,
                    pos2(inner.center().x, top),
                    &text,
                    EDGE,
                    true,
                );
            }
        }
        let message = match self.tool {
            Tool::Sample(Field::Source) => Some(t("点击地图吸取原方块", "Pick the source block")),
            Tool::Sample(Field::Target) => Some(t("点击地图吸取目标方块", "Pick the target block")),
            _ if self
                .layer
                .zip(self.bounds())
                .is_some_and(|(y, b)| y < b.min[1] || y > b.max[1]) =>
            {
                Some(t("当前切片在选区高度之外", "Slice outside selection"))
            }
            _ if empty && !busy => Some(if warning.is_some() {
                t("此处地形读取失败", "Could not read terrain")
            } else {
                t("此处没有已生成区块", "No saved chunks here")
            }),
            _ => None,
        };
        if let Some(message) = message {
            chip(
                &painter,
                area,
                area.center_top() + vec2(0., 27.),
                message,
                Color32::WHITE,
                true,
            );
        }
        let coord = if let Some(height) = y {
            format!("X {x}   Y {height}   Z {z}")
        } else {
            format!("X {x}   Z {z}")
        };
        let label = chip(
            &painter,
            area,
            area.left_bottom() + vec2(9., -22.),
            &coord,
            Color32::WHITE,
            false,
        );
        if busy && area.right() > label.right() + 30. {
            let spot = centered(label.right_center() + vec2(17., 0.), 21.);
            painter.circle_filled(spot.center(), 12., INK);
            Spinner::new().color(EDGE).paint_at(ui, spot.shrink(3.));
        }
        if let Some(note) = warning {
            let spot = centered(area.right_top() + vec2(-21., 21.), 24.);
            painter.circle_filled(spot.center(), 14., INK);
            glyph(ui, "notice", spot.shrink(3.), AMBER);
            ui.interact(spot, ui.id().with("bad-tile"), Sense::hover())
                .on_hover_text(note);
        }
        if area.right() - label.right() > 150. {
            let blocks = (74. / camera.scale).log2().floor().exp2().max(1.);
            let width = (blocks * camera.scale) as f32;
            let box_ = rect(
                area.right() - width - 69.,
                area.bottom() - 35.,
                width + 60.,
                26.,
            );
            painter.rect_filled(box_, 7., Color32::from_black_alpha(170));
            let a = box_.left_center() + vec2(10., 0.);
            let b = a + vec2(width, 0.);
            for segment in [
                [a, b],
                [a - vec2(0., 4.), a + vec2(0., 4.)],
                [b - vec2(0., 4.), b + vec2(0., 4.)],
            ] {
                painter.line_segment(segment, Stroke::new(1.4_f32, Color32::WHITE));
            }
            painter.text(
                b + vec2(7., 0.),
                Align2::LEFT_CENTER,
                format!("{blocks:.0}"),
                face(12., false),
                Color32::WHITE,
            );
        }
    }
}

/// 网格起点随世界坐标对齐，平移时不跟随窗口边缘滑动。
fn grid(p: &Painter, camera: &Camera, area: Rect, step: i32, color: Color32) {
    let [x, z] = cell(camera, area, area.min).map(|v| v.div_euclid(step) * step);
    let first = camera.screen(area, [f64::from(x), f64::from(z)]);
    let pitch = (camera.scale * f64::from(step)) as f32;
    if pitch < 4. {
        return;
    }
    let stroke = Stroke::new(1_f32, color);
    let mut x = first.x;
    while x <= area.right() {
        p.vline(x, area.y_range(), stroke);
        x += pitch;
    }
    let mut z = first.y;
    while z <= area.bottom() {
        p.hline(area.x_range(), z, stroke);
        z += pitch;
    }
}

/// 文字胶囊保留地图内侧边距。布局先量字宽，世界边界附近的长坐标也不会超出面板。
fn chip(p: &Painter, area: Rect, pos: Pos2, text: &str, color: Color32, center: bool) -> Rect {
    let galley = p.layout_no_wrap(text.to_owned(), face(12., true), color);
    let width = (galley.size().x + 20.).min(area.width() - 16.);
    let x = if center { pos.x - width * 0.5 } else { pos.x };
    let panel = rect(
        x.clamp(
            area.left() + 8.,
            (area.right() - width - 8.).max(area.left() + 8.),
        ),
        pos.y.clamp(area.top() + 21., area.bottom() - 21.) - 13.,
        width,
        26.,
    );
    p.rect_filled(panel, 7., Color32::from_rgba_unmultiplied(10, 24, 42, 225));
    let origin = panel.center() - galley.size() * 0.5;
    p.with_clip_rect(panel).galley(origin, galley, color);
    panel
}
