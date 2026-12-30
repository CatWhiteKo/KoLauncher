//! 三维工作区共用存档身份、材质库与提交事务。镜头只影响可见窗口，方块草稿始终使用世界绝对坐标。
use super::*;
use camera::{Camera3, View};
use chunk::volume;
use draft::{Draft, Point};
use ray::Hit;
use scene::Scene;

mod camera;
mod draft;
mod draw;
mod input;
mod ray;
mod render;
mod scene;
mod tools;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Instrument {
    #[default]
    Select,
    Place,
    Remove,
    Paint,
    Sample,
}

#[derive(Default)]
pub(super) struct Space {
    pub flat: bool,
    pub area_mode: bool,
    pub draft: Draft,
    // 俯视图只在笔划或查看高度变化后更新草稿掩码。
    pub projection: Option<(u64, Option<i32>, Selection, TextureHandle)>,
    camera: Option<Camera3>,
    scene: Option<Scene>,
    home: Option<Point>,
    request: Option<Task<Scene>>,
    requested: Option<Point>,
    load_error: Option<String>,
    render: render::Render,
    // 浮动落点只保留当前手持方块的一张纹理，不给每个悬停格子新建纹理。
    ghost: Option<(String, TextureHandle)>,
    tool: Instrument,
    chosen: Option<Hit>,
    context: Option<Hit>,
    stroke: Option<input::StrokePlane>,
    boxing: bool,
    // 记录上次离开三维视图时的地图中心。在俯视图没有移动过，就原样恢复之前的角度和距离。
    last_map: Option<[f64; 2]>,
    last_level: Option<i32>,
}

impl Space {
    pub(super) fn release(&mut self) {
        self.request = None;
        self.scene = None;
        self.requested = None;
        self.load_error = None;
        self.render.reset();
        self.stroke = None;
        self.boxing = false;
        self.context = None;
    }

    pub(super) fn pause_load(&mut self) {
        // 未完成的请求没有交付窗口。恢复同一视角时允许重新排队，不能误报已经读取过。
        if self.request.take().is_some() {
            self.requested = None;
        }
    }

    pub(super) fn written(&mut self) {
        self.draft = Draft::default();
        self.projection = None;
        self.chosen = None;
    }

    pub(super) fn choose(&mut self, target: &str) {
        self.draft.before = false;
        if target == "minecraft:air" {
            self.tool = Instrument::Remove;
        } else if !matches!(self.tool, Instrument::Paint) {
            self.tool = Instrument::Place;
        }
    }

    fn request(&mut self, ctx: &Context, map: &Panel, initial: Option<Point>, layer: Option<i32>) {
        let (Some(world), Some(marks)) = (map.world.clone(), map.marks.as_ref()) else {
            return;
        };
        let region = marks.region;
        let center = initial
            .map(|p| [p[0], p[2]])
            .unwrap_or_else(|| map.camera.center.map(|v| v.floor() as i32));
        let height = initial.map(|p| p[1]).or(layer);
        self.requested = initial;
        self.load_error = None;
        self.request = Some(Task::start(ctx, "读取三维地形", move |job| {
            // 区块解码、材质生成和第一遍照明都在后台完成，主线程只交换完整场景。
            let base = volume::load(&world, region, center, height, job)?;
            job.check()?;
            Scene::new(base)
        }));
    }

    fn load(&mut self, ctx: &Context, map: &Panel, layer: Option<i32>, writing: bool) {
        if let Some(result) = Task::take(&mut self.request) {
            match result {
                Ok(scene) => {
                    if self.camera.is_none() {
                        let mut focus = scene.base.focus;
                        if let Some(y) = layer {
                            focus[1] = y;
                        }
                        self.camera = Some(Camera3::home(focus));
                        self.home = Some(focus);
                    }
                    self.render.reset();
                    self.scene = Some(scene);
                    self.load_error = None;
                }
                Err(error) => {
                    eprintln!("三维地形读取失败，{error:#}");
                    self.load_error = Some(format!("{error:#}"));
                }
            }
        }
        if writing || self.request.is_some() {
            return;
        }
        let at = self.camera.map(|c| c.block());
        // 加载窗口移动到下一区域之前保留旧图。中间的多次平移只会排队一次最新位置。
        let needs = match (&self.scene, at) {
            (Some(scene), Some(p)) => (0..3).any(|axis| {
                let mid = scene.base.min[axis] + scene.dims[axis] / 2;
                (mid - p[axis]).abs() > if axis == 1 { 28 } else { 33 }
            }),
            _ => true,
        };
        if needs
            && (self.load_error.is_none()
                || at
                    .zip(self.requested)
                    .is_some_and(|(p, old)| (0..3).any(|axis| (p[axis] - old[axis]).abs() >= 16)))
        {
            // 接近合法纵向坐标极值时窗口只能单侧延伸，同一中心不能每帧重发相同请求。
            if self.scene.is_none() || self.requested != at {
                self.request(ctx, map, at, layer);
            }
        }
    }
}

impl Editor {
    pub(in crate::settings::saves::worlds::map) fn three_d(&self) -> bool {
        !self.space.flat
    }

    pub(super) fn direct_mode(&self) -> bool {
        self.three_d() && !self.space.area_mode
    }

    /// 打开蓝图沿用已有框选入口，保留之前选好的单格作为可扩展的 A 点。
    pub(super) fn select_box_tool(&mut self) {
        self.activate(Instrument::Select, true);
    }

    /// 手输远处落点后镜头会先平移、再异步换窗。旧场景还在屏幕上时不能直接应用新蓝图。
    pub(super) fn blueprint_view_ready(&self) -> bool {
        !self.blueprint_preview()
            || !self.three_d()
            || (self.space.request.is_none()
                && self.space.load_error.is_none()
                && self.space.scene.as_ref().is_some_and(|scene| !scene.stale))
    }

    pub(in crate::settings) fn pending_blocks(&self) -> bool {
        !self.space.draft.empty()
    }

    pub(in crate::settings) fn leave_3d(&mut self) {
        self.space.stroke = None;
        self.space.boxing = false;
        self.space.draft.finish();
    }

    /// 后台任务结束后只释放磁盘派生的内容。收尾中的笔划仍可撤销，原区块指纹不可重写，
    /// 新场景加载后由 Scene::sync 核对可见草稿，提交前仍会逐格核对全部改动。
    pub(in crate::settings::saves::worlds) fn refresh_world(&mut self, map: &mut Panel) {
        if self.writing() {
            // 已交给写入任务的计划只能由 poll 接收，不能把刷新误当作取消或成功。
            return;
        }
        self.leave_3d();
        self.dragging = false;
        self.sample = None;
        if self.preview.is_some() || self.calculating.is_some() {
            self.invalidate();
        }
        // 目录重新认领前取消旧目标的蓝图取样，已加入的方块仍留在原窗口草稿中。
        self.blueprints = None;
        self.space.release();
        self.space.chosen = None;
        self.space.draft.before = false;
        self.space.projection = None;
        // 重新定位区域目录和玩家标记，同时保留俯视图中心与缩放，三维镜头由 Space 持有。
        let camera = std::mem::take(&mut map.camera);
        *map = Panel {
            camera,
            ..Panel::default()
        };
    }

    /// 「地图预览」独立浏览时记住旧中心。用户找到了另一处建筑就从那里继续，原来的草稿仍按世界坐标保存。
    pub(in crate::settings) fn change_page(&mut self, map: &Panel, editing: bool) {
        self.leave_3d();
        if self.blueprints.is_some() {
            self.invalidate();
            self.blueprints = None;
        }
        self.dismiss_tool();
        if !self.three_d() {
            return;
        }
        if !editing {
            self.space.last_map = Some(map.camera.center);
            self.space.pause_load();
        } else if self
            .space
            .last_map
            .is_some_and(|last| last != map.camera.center)
        {
            self.space.release();
            self.space.camera = None;
            self.space.home = None;
            self.space.chosen = None;
        }
    }

    /// 切换投影时沿用原始世界位置。地图和三维控件分别只占据当前启用的视角。
    pub(in crate::settings) fn views(&mut self, ui: &mut Ui, area: Rect, map: &mut Panel) {
        let entries = [("cube", "3D"), ("world-map", t("俯视", "Map"))];
        let mut pane = widgets::pane(ui, area, "world-projection");
        if self.writing() {
            pane.disable();
        }
        if let Some(index) =
            widgets::tab_strip(&mut pane, area, &entries, usize::from(self.space.flat))
            && self.space.flat != (index == 1)
        {
            // 投影切换只影响显示，两种视图都能核对并继续使用同一份草稿。
            self.space.draft.before = false;
            self.leave_3d();
            self.sample = None;
            // 跨投影复核时只移动视角，不能让一次普通点击误退出已经算好的蓝图计划。
            self.tool = if self.fixed_preview() { Tool::Pan } else { Tool::Select };
            self.dragging = false;
            self.space.flat = index == 1;
            if self.space.flat {
                if let Some(camera) = self.space.camera {
                    map.camera.center = [camera.center[0], camera.center[2]];
                    self.space.last_map = Some(map.camera.center);
                }
                self.space.pause_load();
                if self.space.area_mode {
                    self.space.tool = Instrument::Select;
                }
            } else {
                // 从俯视图带回选区和对应的模式，来源吸管不能落进单格工具。
                if self.corners.is_some()
                    || self.blueprints.is_some()
                    || self.preview.is_some()
                    || self.calculating.is_some()
                    || self.field == Field::Source
                {
                    self.space.area_mode = true;
                    self.space.tool = Instrument::Select;
                }
                if self.space.last_map != Some(map.camera.center)
                    || self.layer != self.space.last_level
                {
                    self.space.release();
                    self.space.camera = None;
                    self.space.home = None;
                }
            }
            ui.ctx().request_repaint();
        }
    }

    fn section_toggle(&mut self, camera: &Camera3) {
        self.layer = if self.layer.is_some() {
            None
        } else {
            Some(self.focus3d().map_or(camera.block()[1], |b| b.max[1]))
        };
    }

    pub(super) fn sampling3d(&self) -> bool {
        self.space.tool == Instrument::Sample
    }

    pub(super) fn toggle_sampling3d(&mut self, on: bool) {
        self.invalidate();
        self.space.tool = if on {
            Instrument::Sample
        } else {
            Instrument::Select
        };
    }

    pub(super) fn stop_sampling3d(&mut self) {
        if self.sampling3d() {
            self.space.tool = Instrument::Select;
        }
    }

    pub(super) fn cancel_3d_tool(&mut self) -> bool {
        if self.space.stroke.take().is_some() {
            self.space.draft.cancel_stroke();
            return true;
        }
        if self.space.boxing {
            self.space.boxing = false;
            return true;
        }
        if self.space.draft.before {
            self.space.draft.before = false;
            return true;
        }
        if self.preview.is_none() && self.space.tool != Instrument::Select {
            self.space.tool = Instrument::Select;
            return true;
        }
        false
    }

    pub(super) fn frame_3d(&mut self, bounds: Selection, area: Rect) {
        if self.three_d() {
            let mut camera = self
                .space
                .camera
                .unwrap_or_else(|| Camera3::home(bounds.min));
            camera.focus(bounds, area);
            self.space.camera = Some(camera);
            self.space.chosen = None;
        }
    }

    /// 直接编辑在视口内逐格预览。提交时固定整份草稿，重新核对所有命中区块的原文后走统一备份事务。
    fn commit_direct(&mut self, ctx: &Context, map: &mut Panel, edits: &mut Edits) -> Result<()> {
        ensure!(
            self.direct_mode()
                && !self.writing()
                && self.preview.is_none()
                && self.pending_blocks()
                && !self.space.draft.before
                && self.space.scene.as_ref().is_some_and(|scene| !scene.stale),
            "请先查看待应用的方块。"
        );
        let world = map.world.clone().context("地图尚未绑定。")?;
        let directory = map.marks.as_ref().context("请等待地图加载。")?.region;
        self.leave_3d();
        let changes = Arc::new(self.space.draft.changes.clone());
        self.receipt = Some(edits.run(ctx, world.item.id.clone(), move |job| {
            let plan = Arc::new(region::direct(world, directory, changes, job)?);
            transaction::apply(&plan, job)
        })?);
        self.space.pause_load();
        map.loading = None;
        self.invalidate();
        Ok(())
    }

    pub(in crate::settings::saves::worlds::map) fn viewport3d(
        &mut self,
        ui: &mut Ui,
        body: Rect,
        map: &mut Panel,
    ) {
        let writing = self.writing();
        self.space.load(ui.ctx(), map, self.layer, writing);
        let mut pane = widgets::pane(ui, body, "three-d");
        if writing {
            pane.disable();
        }
        let ui = &mut pane;
        let Some(mut scene) = self.space.scene.take() else {
            if let Some(message) = self.space.load_error.clone() {
                ui.vertical_centered(|ui| {
                    ui.add_space((body.height() * 0.30).max(2.));
                    ui.add(
                        Label::new(RichText::new(message).color(AMBER))
                            .wrap()
                            .selectable(true),
                    );
                    if crate::design::icon(ui, "refresh", tr("刷新")).clicked() {
                        self.space.release();
                        ui.ctx().request_repaint();
                    }
                });
            } else {
                Spinner::new().paint_at(ui, centered(body.center() - vec2(0., 14.), 25.));
                if let Some(req) = &self.space.request {
                    let state = req.job.snapshot();
                    let width = (body.width() * 0.55).min(260.);
                    let bar =
                        Rect::from_center_size(body.center() + vec2(0., 17.), vec2(width, 6.));
                    widgets::progress(
                        ui,
                        "three-d-loader",
                        bar,
                        (state.total > 0).then(|| state.done as f32 / state.total as f32),
                    );
                }
            }
            return;
        };
        let bar = body.with_max_y(body.top() + 34.);
        let area = body.with_min_y(bar.bottom() + 5.);
        let mut camera = self
            .space
            .camera
            .unwrap_or_else(|| Camera3::home(scene.base.focus));
        let refresh = self.toolbar3d(ui, bar, area, &mut camera, &scene);
        // 从高度分布图跳入剖面，或直接输入远处高度时，先把导航焦点移至该层。
        if self.layer != self.space.last_level {
            if let Some(y) = self.layer {
                camera.center[1] = f64::from(y) + 0.5;
            }
            self.space.last_level = self.layer;
            ui.ctx().request_repaint();
        }
        scene.section(self.layer);
        let resp = ui.interact(
            area,
            ui.id().with("block-scene"),
            Sense::click_and_drag() - Sense::focusable_noninteractive(),
        );
        // 框选、快捷键和拖动之后立即重新合成可见材质。同步失败时整笔回退，不让错误留下半截操作。
        let mut hover = None;
        let update = (|| -> Result<()> {
            scene.sync(&mut self.space.draft, self.preview.as_ref())?;
            if !writing && ui.is_enabled() {
                hover = self.navigate3d(ui, &resp, &mut camera, &scene, map)?;
                let changed = scene.sync(&mut self.space.draft, self.preview.as_ref())?;
                // 放下或拆掉一格后，光标和读数立即落到当前表面。相机刚对齐时也按新角度重算。
                if hover.is_some() && (changed || self.space.camera != Some(camera)) {
                    hover = ui
                        .input(|i| i.pointer.hover_pos())
                        .and_then(|pos| ray::pick(&scene, &camera.view(area, scene.base.min), pos));
                }
            }
            Ok(())
        })();
        if let Err(error) = update {
            self.space.stroke = None;
            self.space.draft.cancel_stroke();
            // 预览合成失败时不允许用户提交未看到的改动。保留选区和单格草稿，便于重新计算。
            if self.preview.is_some() {
                self.invalidate();
            }
            self.fail(error);
            ui.ctx().request_repaint();
        }
        self.space.render.draw(ui, area, camera, &scene);
        self.draw3d(ui, &scene, camera.view(area, scene.base.min), hover);
        self.rail3d(ui, area);
        draw::gizmo(ui, area, &mut camera);
        map.camera.center = [camera.center[0], camera.center[2]];
        self.space.camera = Some(camera);
        self.space.scene = Some(scene);
        if refresh {
            self.leave_3d();
            self.space.release();
            map.clear_tiles();
            ui.ctx().request_repaint();
        }
    }
}

/// 用跨区域、带实体保护的临时存档验证命中、逐格草稿、事务写入与原始区块恢复。
#[cfg(test)]
#[test]
fn world_editor_3d_roundtrip() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let world = checks::world_at(temp.path())?;
    let (dir, _handles, id) = storage::overworld(&world.dir)?;
    for x in [-1, 0] {
        fs::write(region::path(&dir, (x, 0)), checks::terrain_at(x)?)?;
    }
    let ctx = Context::default();
    let job = || Job::new(&ctx, "三维方块测试");
    let start = [-2, -1, 3];
    let volume = volume::load(&world, id, [start[0], start[2]], None, &job())?;
    let mut scene = Scene::new(volume)?;
    let mut editor = Editor::default();
    let area = rect(14., 31., 600., 400.);
    let mut camera = Camera3::home(start);
    let pick = |camera: &Camera3, scene: &Scene| {
        ray::pick(scene, &camera.view(area, scene.base.min), area.center())
    };
    camera.pitch = -1.0;
    assert_eq!(pick(&camera, &scene).map(|h| h.pos), Some(start));
    camera.axis(1, false);
    let hit = pick(&camera, &scene).context("俯视图没有命中地面")?;
    assert_eq!(hit.normal, [0, 1, 0]);
    // 正交放大时观察起点仍在地形外，只有显式启用剖面才允许点到被遮挡的下层。
    camera.distance = 1.5;
    camera.center[1] = -5.5;
    assert_eq!(pick(&camera, &scene).map(|h| h.pos), Some(start));
    scene.section(Some(-2));
    assert_eq!(pick(&camera, &scene).map(|h| h.pos), Some([-2, -2, 3]));
    scene.section(None);
    assert_eq!(hit.adjacent(), [-2, 0, 3]);
    assert!(scene.original([0, -1, 0]).is_err());
    assert!(scene.original([-17, -1, 0]).is_err());
    // 拆掉表面后必须能点到下面的真实方块，接着沿它的上表面放上木板。
    editor.draw_block(&scene, hit, Instrument::Remove, false)?;
    scene.sync(&mut editor.space.draft, None)?;
    let lower = pick(&camera, &scene).context("未命中下层")?;
    assert_eq!(lower.pos, [-2, -2, 3]);
    editor.target = "minecraft:oak_planks".into();
    editor.draw_block(&scene, lower, Instrument::Place, false)?;
    scene.sync(&mut editor.space.draft, None)?;
    assert_eq!(scene.visible(start), Some("minecraft:oak_planks"));
    // 后台刷新释放旧场景，但保留镜头、逐格原文和撤销栈；随后仍能撤销到拆除后的空气。
    let mut map = Panel::default();
    map.camera.center = [12., 34.];
    map.camera.scale = 3.;
    editor.space.camera = Some(camera);
    editor.space.scene = Some(scene);
    editor.refresh_world(&mut map);
    assert!(editor.pending_blocks() && editor.space.scene.is_none());
    assert_eq!(map.camera.center, [12., 34.]);
    assert_eq!(editor.space.camera.unwrap().center, camera.center);
    let mut scene = Scene::new(volume::load(&world, id, [-2, 3], None, &job())?)?;
    scene.sync(&mut editor.space.draft, None)?;
    assert!(!scene.stale && scene.visible(start) == Some("minecraft:oak_planks"));
    let draft = &mut editor.space.draft;
    draft.undo();
    scene.sync(draft, None)?;
    assert_eq!(scene.visible(start), Some("minecraft:air"));
    draft.redo();
    draft.put(&scene, [1, -1, 1], "minecraft:air")?;
    draft.finish();
    let changes = Arc::new(draft.changes.clone());
    let plan = region::direct(world.clone(), id, changes.clone(), &job())?;
    assert_eq!((plan.changed, plan.chunks), (2, 2));
    assert_eq!(plan.mask.state([-1, -1, 2]), 0);
    // 单格草稿与选区相交时，替换匹配画面里的新方块，并将恢复原值的格子从最终计数中剔除。
    let reset = Brush {
        bounds: Selection::between(start, start),
        source: Some("minecraft:oak_planks".into()),
        target: "minecraft:stone".into(),
    };
    let reduced = region::combined(world.clone(), id, reset, changes.clone(), &job())?;
    assert_eq!(
        (reduced.changed, reduced.chunks, reduced.mask.state(start)),
        (1, 1, 0)
    );
    let edit = Brush {
        bounds: Selection::between([-2, -1, 0], [1, -1, 3]),
        source: Some("minecraft:stone".into()),
        target: "minecraft:grass_block".into(),
    };
    let combined = region::combined(world.clone(), id, edit.clone(), changes.clone(), &job())?;
    assert_eq!(combined.request.as_ref(), Some(&edit));
    assert_eq!(
        (combined.changed, combined.protected, combined.chunks),
        (15, 1, 2)
    );
    let mut pending = Preview::new(&ctx, Arc::new(combined), None);
    scene.sync(draft, Some(&pending))?;
    assert_eq!(scene.visible(start), Some("minecraft:oak_planks"));
    assert_eq!(scene.visible([-1, -1, 2]), Some("minecraft:grass_block"));
    assert_eq!(scene.visible([0, -1, 0]), Some("minecraft:stone"));
    pending.original = true;
    scene.sync(draft, Some(&pending))?;
    assert_eq!(scene.visible(start), Some("minecraft:stone"));
    let undo = transaction::apply(&pending.plan, &job())?.reverse;
    assert_eq!(
        region::sample(world.clone(), id, [-1, -1, 2])?,
        "minecraft:grass_block"
    );
    assert_eq!(
        region::sample(world.clone(), id, start)?,
        "minecraft:oak_planks"
    );
    assert_eq!(
        region::sample(world.clone(), id, [1, -1, 1])?,
        "minecraft:air"
    );
    // 相同清单不可重放，提交后读出的三维窗口也必须反映新版本。
    assert!(region::direct(world.clone(), id, changes, &job()).is_err());
    let mut fresh = Scene::new(volume::load(&world, id, [-2, 3], None, &job())?)?;
    assert_eq!(fresh.visible(start), Some("minecraft:oak_planks"));
    fresh.sync(draft, None)?;
    assert!(fresh.stale);
    let preview = Preview::new(&ctx, undo.clone(), None);
    fresh.sync(&mut Draft::default(), Some(&preview))?;
    assert_eq!(fresh.visible(start), Some("minecraft:stone"));
    // 模拟成功应用后再画一笔。撤销这笔之前不能越过草稿，撤销后两个方向应分别命中不同层级。
    editor.space.written();
    editor.history = Some(undo.clone());
    editor.space.draft.put(&fresh, start, "minecraft:air")?;
    editor.space.draft.finish();
    assert!(matches!(editor.history_step(false), Some(HistoryStep::Draft)));
    assert!(editor.history_step(true).is_none());
    editor.local_step(false);
    assert!(!editor.pending_blocks());
    assert!(matches!(editor.history_step(false), Some(HistoryStep::Applied(plan)) if Arc::ptr_eq(&plan, &undo)));
    assert!(matches!(editor.history_step(true), Some(HistoryStep::Draft)));
    transaction::apply(&undo, &job())?;
    assert_eq!(region::sample(world, id, start)?, "minecraft:stone");
    Ok(())
}
