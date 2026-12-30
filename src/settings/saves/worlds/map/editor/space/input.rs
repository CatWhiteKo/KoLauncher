//! 视口手势按 Blender 的操作分工。左键只执行当前工具，中键导航，弹出菜单时冻结命中位置。
use super::*;
use egui::Key as K;
use std::f32::consts::{FRAC_PI_2, PI};

/// 一次笔划锁在第一次点到的面上。即使新放的方块挡住了原来的面，也不会向镜头方向反复堆叠。
pub(super) struct StrokePlane {
    axis: usize,
    face: i32,
    last: Point,
    target: String,
    place: bool,
}

fn vacant(id: &str) -> bool {
    matches!(
        id,
        "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
    )
}

impl StrokePlane {
    fn start(tool: Instrument, hit: Hit, material: &str) -> Result<Self> {
        let axis = hit
            .normal
            .iter()
            .position(|&n| n != 0)
            .context("请对准一个可见的方块面。")?;
        let place = tool == Instrument::Place;
        let target = if tool == Instrument::Remove {
            "minecraft:air"
        } else {
            material
        };
        ensure!(
            materials::allowed(target) && (!place || !vacant(target)),
            "请先从材料库选择方块。"
        );
        Ok(Self {
            axis,
            face: hit.pos[axis] + i32::from(hit.normal[axis] > 0),
            last: if place { hit.adjacent() } else { hit.pos },
            target: target.to_owned(),
            place,
        })
    }

    /// 与原命中平面求交，再把小范围内的浮点值转换回世界整数坐标，避免远处拖动出现跳格。
    fn intersect(&self, view: &View, cursor: Pos2) -> Option<Point> {
        let (o, d) = view.ray(cursor);
        if d[self.axis].abs() < 0.0001 {
            return None;
        }
        let t = ((self.face - view.min[self.axis]) as f32 - o[self.axis]) / d[self.axis];
        if !(0.025..640.).contains(&t) {
            return None;
        }
        Some(std::array::from_fn(|i| {
            if i == self.axis {
                self.last[i]
            } else {
                view.min[i] + (o[i] + d[i] * t).floor() as i32
            }
        }))
    }

    fn write(&self, scene: &Scene, draft: &mut Draft, point: Point) -> Result<()> {
        ensure!(
            point[1] - scene.base.min[1] < scene.ceiling,
            "落点高于当前剖面，请调高 Y 值或退出剖面。"
        );
        let current = scene.visible(point).context("此处没有可编辑的区段。")?;
        // 放置永远不会覆盖已有方块，刷材质和拆除也不会向空气中添加方块。
        if self.place {
            ensure!(vacant(current), "相邻位置已被占用，请改用涂刷工具。");
        } else if vacant(current) {
            return Ok(());
        }
        draft.put(scene, point, &self.target)
    }

    /// 补齐低帧率下鼠标跨过的格子。用每格中心向镜头做遮挡校验，避免隔墙拆除或涂刷。
    fn drag(&mut self, scene: &Scene, draft: &mut Draft, view: &View, cursor: Pos2) -> Result<()> {
        let Some(next) = self.intersect(view, cursor) else {
            return Ok(());
        };
        if scene.index(next).is_none() {
            return Ok(());
        }
        let delta: Point = std::array::from_fn(|i| next[i] - self.last[i]);
        let steps = delta.into_iter().map(i32::abs).max().unwrap_or(0);
        for n in 1..=steps {
            let point = std::array::from_fn(|i| {
                self.last[i] + (delta[i] as f32 * n as f32 / steps as f32).round() as i32
            });
            let Some(id) = scene.visible(point) else {
                continue;
            };
            if vacant(id) != self.place {
                continue;
            }
            let center = point.map(|x| f64::from(x) + 0.5);
            let Some(pixel) = view.project(center).filter(|p| view.area.contains(*p)) else {
                continue;
            };
            let (eye, dir) = view.ray(pixel);
            if let Some(front) =
                ray::Walk::new(scene, eye, dir).and_then(|mut ray| ray.surface(scene))
                && scene.point(front.local) != point
            {
                // 对每个补间格比较沿同一条射线的深度，斜视墙角时也不能穿过旁边一列的实体。
                let local =
                    std::array::from_fn(|i| (center[i] - f64::from(view.min[i])) as f32 - eye[i]);
                if front.depth + 0.001 < camera::dot(local, dir) {
                    continue;
                }
            }
            self.write(scene, draft, point)?;
        }
        self.last = next;
        Ok(())
    }
}

impl Camera3 {
    /// 常用轴向正交视图。正面从 +Z 观察，顶视图保持与地图一致的北向。
    pub(super) fn axis(&mut self, axis: usize, negative: bool) {
        (self.yaw, self.pitch) = match axis {
            0 => (if negative { FRAC_PI_2 } else { -FRAC_PI_2 }, 0.),
            1 => (0., if negative { FRAC_PI_2 } else { -FRAC_PI_2 }),
            _ => (if negative { PI } else { 0. }, 0.),
        };
        self.ortho = true;
    }
}

impl Editor {
    pub(super) fn focus3d(&self) -> Option<Selection> {
        if let Some(preview) = &self.preview {
            return Some(preview.plan.brush.bounds);
        }
        if !self.direct_mode() {
            self.bounds()
        } else {
            self.space
                .chosen
                .map(|h| Selection::between(h.pos, h.pos))
                .or_else(|| self.space.draft.bounds())
        }
    }

    pub(super) fn activate(&mut self, tool: Instrument, area: bool) {
        if self.writing() || self.fixed_preview() || self.blueprint_job().is_some() {
            return;
        }
        self.leave_3d();
        self.invalidate();
        // 切回单格、吸管或重新框选时解除蓝图落点，避免同一个点击同时放建筑和操作单格。
        if !area || tool != Instrument::Select || self.placing() {
            self.blueprints = None;
        }
        self.tool = Tool::Select;
        self.space.draft.before = false;
        self.space.area_mode = area;
        self.space.tool = tool;
        // 框选与单点编辑共用材料库。保留之前的来源，但离开替换模式时不能让吸管仍写入来源。
        if !area || !self.replace {
            self.focus_field(Field::Target);
        }
        if area
            && self.three_d()
            && self.corners.is_none()
            && let Some(hit) = self.space.chosen
        {
            self.corners = Some([hit.pos; 2]);
        }
    }

    fn begin3d(&mut self, scene: &Scene, hit: Hit, shift: bool, drag: bool) -> Result<()> {
        if self.preview.is_some() || self.space.draft.before || self.writing() {
            return Ok(());
        }
        if self.placing() {
            // 普通单击贴着命中面放置，Shift 单击对齐命中格本身。这里只设置锚点，不修改草稿。
            self.set_anchor(if shift { hit.pos } else { hit.adjacent() });
            return Ok(());
        }
        if self.space.tool == Instrument::Sample {
            let name = scene
                .visible(hit.pos)
                .context("该位置尚未载入。")?
                .to_owned();
            self.choose(self.field, name);
            if self.space.area_mode {
                self.space.tool = Instrument::Select;
            }
            return Ok(());
        }
        if self.space.area_mode {
            self.invalidate();
            self.select_blueprint_area();
            if shift && let Some(corners) = self.corners.as_mut() {
                corners[1] = hit.pos;
            } else {
                self.corners = Some([hit.pos; 2]);
            }
            self.space.boxing = drag;
        } else if self.space.tool == Instrument::Select {
            self.space.chosen = Some(hit);
            self.error = None;
        } else {
            self.draw_block(scene, hit, self.space.tool, drag)?;
        }
        Ok(())
    }

    pub(super) fn draw_block(
        &mut self,
        scene: &Scene,
        hit: Hit,
        tool: Instrument,
        drag: bool,
    ) -> Result<()> {
        ensure!(!scene.stale, "存档已改变，请撤回旧草稿后重新取样。");
        let stroke = StrokePlane::start(tool, hit, &self.target)?;
        stroke.write(scene, &mut self.space.draft, stroke.last)?;
        self.invalidate();
        self.space.chosen = if tool == Instrument::Remove {
            None
        } else {
            Some(Hit {
                pos: stroke.last,
                ..hit
            })
        };
        if drag {
            self.space.stroke = Some(stroke);
        } else {
            self.space.draft.finish();
        }
        Ok(())
    }

    pub(in crate::settings::saves::worlds::map::editor) fn local_step(&mut self, redo: bool) {
        self.leave_3d();
        self.invalidate();
        self.space.chosen = None;
        if redo {
            self.space.draft.redo();
        } else {
            self.space.draft.undo();
        }
    }

    /// 只在视口可接受键盘时取键。材料搜索、数字输入和弹出菜单保留原有快捷键。
    fn shortcuts3d(
        &mut self,
        ui: &Ui,
        area: Rect,
        camera: &mut Camera3,
        scene: &Scene,
        hover: Option<Hit>,
        map: &mut Panel,
    ) -> Result<()> {
        if !crate::design::accepts_shortcuts(ui) || ui.ctx().wants_keyboard_input() {
            return Ok(());
        }
        let Some((key, m)) = ui.input(|i| {
            i.events.iter().find_map(|ev| match ev {
                Event::Key {
                    key,
                    physical_key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } => {
                    // Num Lock 关闭时小键盘可能同时上报 Home、End 或 Delete。
                    // 优先按数字键的物理位置导航，避免小键盘句号误触拆除。
                    let key = match physical_key {
                        Some(
                            k @ (K::Num1
                            | K::Num2
                            | K::Num3
                            | K::Num4
                            | K::Num5
                            | K::Num6
                            | K::Num7
                            | K::Num8
                            | K::Num9),
                        ) => *k,
                        None if *key == K::Delete => K::Period,
                        _ => *key,
                    };
                    Some((key, *modifiers))
                }
                _ => None,
            })
        }) else {
            return Ok(());
        };
        let ctrl = m.command || m.ctrl;
        if m.alt {
            if key == K::B && !ctrl {
                self.section_toggle(camera);
                ui.ctx().request_repaint();
            }
            return Ok(());
        }
        // 数字行与小键盘同义，紧凑键盘不需要额外的模拟设置。
        match key {
            K::Num1 => camera.axis(2, ctrl),
            K::Num3 => camera.axis(0, ctrl),
            K::Num7 => camera.axis(1, ctrl),
            K::Num5 if !ctrl => camera.ortho = !camera.ortho,
            K::Num9 => {
                camera.yaw += PI;
                camera.pitch = -camera.pitch;
            }
            K::Num2 | K::Num4 | K::Num6 | K::Num8 if !ctrl => {
                let amount = 15_f32.to_radians() / 0.008;
                camera.orbit(match key {
                    K::Num4 => vec2(amount, 0.),
                    K::Num6 => vec2(-amount, 0.),
                    K::Num8 => vec2(0., amount),
                    _ => vec2(0., -amount),
                });
            }
            K::Home => {
                if let Some(pos) = self.space.home {
                    *camera = Camera3::home(pos);
                    self.layer = None;
                }
            }
            K::Period | K::F if !ctrl => {
                if let Some(selection) = self
                    .focus3d()
                    .or_else(|| hover.map(|h| Selection::between(h.pos, h.pos)))
                {
                    camera.focus(selection, area);
                }
            }
            _ if self.preview.is_some() || self.space.stroke.is_some() || self.space.boxing => {
                return Ok(());
            }
            K::Z | K::Y if ctrl => {
                let redo = key == K::Y || m.shift;
                // 与按钮共用同方向的草稿优先级；键盘路径还需同步本帧借出的三维相机。
                match self.history_step(redo) {
                    Some(HistoryStep::Draft) => self.local_step(redo),
                    Some(HistoryStep::Applied(plan)) => {
                        let bounds = plan.brush.bounds;
                        self.open_history(ui.ctx(), map, area, plan);
                        camera.focus(bounds, area);
                    }
                    None => (),
                }
            }
            _ if ctrl || m.shift => return Ok(()),
            K::W => self.activate(Instrument::Select, false),
            K::B => self.activate(Instrument::Select, true),
            K::P => self.activate(Instrument::Place, false),
            K::R => self.activate(Instrument::Remove, false),
            K::C => self.activate(Instrument::Paint, false),
            K::I => self.activate(Instrument::Sample, self.space.area_mode),
            K::X | K::Delete if self.direct_mode() && !self.space.draft.before => {
                if let Some(hit) = self.space.chosen {
                    self.draw_block(scene, hit, Instrument::Remove, false)?;
                }
            }
            _ => return Ok(()),
        }
        ui.ctx().request_repaint();
        Ok(())
    }

    fn menu3d(
        &mut self,
        resp: &Response,
        camera: &mut Camera3,
        scene: &Scene,
        area: Rect,
        hover: Option<Hit>,
    ) -> Result<()> {
        if resp.secondary_clicked() {
            self.space.context = hover;
        }
        let hit = self.space.context;
        let mut action = None;
        // 右键只打开操作菜单。菜单展开后指针可以自由移动，动作仍绑定第一次命中的方块。
        resp.context_menu(|ui| {
            let Some(hit) = hit else {
                if ui.button(t("回到初始视角", "Reset view")).clicked() {
                    if let Some(p) = self.space.home {
                        *camera = Camera3::home(p);
                        self.layer = None;
                    }
                    ui.close();
                }
                return;
            };
            let Some(id) = scene.visible(hit.pos) else {
                return;
            };
            ui.set_min_width(147.);
            ui.label(RichText::new(materials::name(id)).color(MUTED));
            ui.separator();
            let edit = self.preview.is_none() && !self.space.draft.before && !self.placing();
            let direct = self.direct_mode() && edit;
            let brush = materials::allowed(&self.target) && !vacant(&self.target);
            let options = [
                (t("聚焦此方块", "Frame block"), true),
                (t("选中", "Select"), direct),
                (t("吸取材质", "Sample block"), edit),
                (t("沿此面放置", "Place on face"), direct && brush),
                (t("涂刷此方块", "Paint block"), direct && brush),
                (t("拆除此方块", "Remove block"), direct),
                (t("设为选区起点", "Set corner A"), edit),
                (
                    t("设为选区终点", "Set corner B"),
                    edit && self.corners.is_some(),
                ),
                (t("设为替换来源", "Use as source"), edit),
            ];
            for (i, (title, ok)) in options.into_iter().enumerate() {
                if (i == 1 || (3..=5).contains(&i)) && !direct || i > 0 && !edit {
                    continue;
                }
                if i == 6 {
                    ui.separator();
                }
                if ui.add_enabled(ok, Button::new(title)).clicked() {
                    action = Some(i);
                    ui.close();
                }
            }
        });
        if let (Some(i), Some(hit)) = (action, hit) {
            match i {
                0 => camera.focus(Selection::between(hit.pos, hit.pos), area),
                1 => {
                    self.activate(Instrument::Select, false);
                    self.space.chosen = Some(hit);
                }
                2 | 8 => {
                    self.blueprints = None;
                    if i == 8 {
                        self.replace = true;
                        self.activate(Instrument::Select, true);
                        self.focus_field(Field::Source);
                    }
                    if let Some(id) = scene.visible(hit.pos) {
                        self.choose(self.field, id.to_owned());
                    }
                    if self.space.area_mode {
                        self.space.tool = Instrument::Select;
                    }
                }
                3..=5 => self.draw_block(
                    scene,
                    hit,
                    [Instrument::Place, Instrument::Paint, Instrument::Remove][i - 3],
                    false,
                )?,
                _ => {
                    self.activate(Instrument::Select, true);
                    self.select_blueprint_area();
                    self.corners.get_or_insert([hit.pos; 2])[i - 6] = hit.pos;
                }
            }
            resp.ctx.request_repaint();
        }
        Ok(())
    }

    pub(super) fn navigate3d(
        &mut self,
        ui: &Ui,
        resp: &Response,
        camera: &mut Camera3,
        scene: &Scene,
        map: &mut Panel,
    ) -> Result<Option<Hit>> {
        let area = resp.rect;
        let (mouse, origin, delta, mods, down) = ui.input(|i| {
            (
                i.pointer.hover_pos(),
                i.pointer.press_origin(),
                i.pointer.delta(),
                i.modifiers,
                i.pointer.primary_down(),
            )
        });
        let cursor = mouse.filter(|p| area.contains(*p) && !draw::in_widget(area, *p));
        let navigation = resp.dragged_by(PointerButton::Middle)
            || (mods.alt && resp.dragged_by(PointerButton::Primary));
        // 中键手势由视口独占，侧栏滚动与材料选择不会引发缩放。
        if self.space.stroke.is_none() && !self.space.boxing {
            if navigation {
                if mods.shift {
                    camera.pan(delta, area);
                } else if mods.ctrl || mods.command {
                    camera.zoom((delta.y * 0.01).exp(), area.center(), area);
                } else {
                    camera.orbit(delta);
                }
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            }
            if resp.hovered()
                && let Some(pointer) = cursor
            {
                let scroll = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
                if scroll != 0. {
                    camera.zoom((-scroll * 0.004).exp(), pointer, area);
                }
            }
        }
        let view = camera.view(area, scene.base.min);
        let hover = cursor
            .filter(|_| !navigation && (resp.hovered() || resp.dragged()))
            .and_then(|p| ray::pick(scene, &view, p));
        self.shortcuts3d(ui, area, camera, scene, hover, map)?;
        self.menu3d(resp, camera, scene, area, hover)?;
        if self.preview.is_some() || self.space.draft.before || Popup::is_any_open(ui.ctx()) {
            if !down && (self.space.stroke.is_some() || self.space.boxing) {
                self.leave_3d();
            }
            return Ok(hover);
        }
        if hover.is_some() && !navigation {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }
        if !navigation && !mods.alt {
            if resp.clicked_by(PointerButton::Primary) && cursor.is_some() {
                if let Some(hit) = hover {
                    self.begin3d(scene, hit, mods.shift, false)?;
                    if resp.double_clicked()
                        && self.direct_mode()
                        && self.space.tool == Instrument::Select
                    {
                        camera.focus(Selection::between(hit.pos, hit.pos), area);
                    }
                } else if self.space.tool == Instrument::Select && self.direct_mode() {
                    self.space.chosen = None;
                }
            } else if resp.drag_started_by(PointerButton::Primary)
                && let Some(p) = origin.filter(|p| area.contains(*p) && !draw::in_widget(area, *p))
                && let Some(hit) = ray::pick(scene, &view, p)
            {
                self.begin3d(scene, hit, mods.shift, true)?;
            }
            if self.space.boxing
                && let Some(hit) = hover
                && let Some(corners) = self.corners.as_mut()
            {
                corners[1] = hit.pos;
            }
            if let Some(stroke) = self.space.stroke.as_mut()
                && let Some(p) = cursor
            {
                stroke.drag(scene, &mut self.space.draft, &view, p)?;
            }
        }
        if !down && (self.space.stroke.is_some() || self.space.boxing) {
            self.leave_3d();
        }
        Ok(hover)
    }
}
