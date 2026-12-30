//! 普通地图浏览器。切换维度时销毁旧图集和接收端，只保留各自相机，写入层不能看到这些只读区域。
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Drawer {
    Items,
    Places,
}

#[derive(Default)]
pub(super) struct Explorer {
    dimension: Dimension,
    nether: Camera,
    end: Camera,
    locating: Option<Task<Landmarks>>,
    marks: Option<Landmarks>,
    initial: bool,
    loading: Option<Task<Batch>>,
    atlas: atlas::Atlas,
    error: Option<String>,
    drawer: Option<Drawer>,
    warehouse: items::Warehouse,
    places: places::Places,
    focused: Option<Position>,
    active: bool,
}

fn point_at(dimension: Dimension, atlas: &atlas::Atlas, point: [f64; 2]) -> Position {
    let [x, z] = point.map(|value| value.floor() as i32);
    Position {
        dimension,
        x,
        z,
        y: atlas.height(x, z),
    }
}

impl Explorer {
    pub(super) fn discard_terrain(&mut self) {
        self.locating = None;
        self.marks = None;
        self.loading = None;
        self.atlas = atlas::Atlas::default();
        self.error = None;
    }

    pub(super) fn pause(&mut self) {
        if !self.active {
            return;
        }
        // 编辑预览可能马上申请世界锁。退出浏览模式立刻取消所有扫描并释放内存中的仓库索引。
        self.active = false;
        self.discard_terrain();
        self.places.refresh();
        self.warehouse = items::Warehouse::default();
        self.dimension = Dimension::Overworld;
        self.drawer = None;
        self.focused = None;
    }

    fn switch(&mut self, dimension: Dimension) {
        if dimension == self.dimension {
            return;
        }
        self.discard_terrain();
        self.dimension = dimension;
        self.focused = None;
        // 用户尚未定位到新维度，不能把旧维度输入框里的坐标直接保存到新维度。
        if self.drawer == Some(Drawer::Places) {
            self.drawer = None;
        }
    }

    fn jump(&mut self, point: Position, main: &mut Camera, compact: bool) {
        self.switch(point.dimension);
        let camera = match point.dimension {
            Dimension::Overworld => main,
            Dimension::Nether => &mut self.nether,
            Dimension::End => &mut self.end,
        };
        camera.center = point.center();
        camera.scale = camera.scale.max(6.);
        self.initial = false;
        self.focused = Some(point);
        if compact {
            self.drawer = None;
        }
    }

    fn receive(&mut self, ctx: &Context, world: &WorldRef, main: &mut Camera) -> Result<()> {
        let dimension = self.dimension;
        let camera = match dimension {
            Dimension::Overworld => main,
            Dimension::Nether => &mut self.nether,
            Dimension::End => &mut self.end,
        };
        if self.marks.is_none() && self.locating.is_none() && self.error.is_none() {
            let world = world.clone();
            self.initial = camera.scale == 0.;
            if self.initial {
                camera.scale = 3.;
            }
            self.locating = Some(Task::start(ctx, dimension.title(), move |job| {
                job.check()?;
                storage::locate(&world, dimension)
            }));
        }
        if let Some(answer) = Task::take(&mut self.locating) {
            let marks = answer?;
            if self.initial {
                // 只有首次访问才自动聚焦玩家或出生点；用户主动选择的收藏、仓库位置优先。
                camera.center = marks.player.or(marks.spawn).unwrap_or([0., 0.]);
            }
            self.marks = Some(marks);
        }
        if let Some(answer) = Task::take(&mut self.loading) {
            self.atlas.accept(ctx, answer?);
        }
        Ok(())
    }

    pub(super) fn show(&mut self, ui: &mut Ui, body: Rect, world: &WorldRef, main: &mut Camera) {
        self.active = true;
        self.places.poll(ui.ctx(), world);
        if let Err(error) = self.receive(ui.ctx(), world, main) {
            // 单个维度缺失不能挡住另两个维度，更不能把错误带进编辑器的全局错误页。
            self.error = Some(format!("{error:#}"));
        }
        if body.height() < 78. || body.width() < 220. {
            return;
        }
        let top = body.with_max_y(body.top() + 34.);
        let content = body.with_min_y(top.bottom() + 5.);
        let step = ((body.width() - 8.) / 10.).min(38.);
        let width = (body.width() - 7. * step - 8.).min(326.);
        let tabs = top.with_max_x(top.left() + width);
        if let Some(next) = self.dimension.tabs(ui, tabs) {
            self.switch(next);
            ui.ctx().request_repaint();
            return;
        }
        let camera = match self.dimension {
            Dimension::Overworld => &mut *main,
            Dimension::Nether => &mut self.nether,
            Dimension::End => &mut self.end,
        };
        // 工具列先分配固定命中框，坐标占用剩余空间；真正狭窄时把坐标移进画布。
        let button = |slot: f32| {
            centered(
                tabs.right_center() + vec2(4. + step * slot, 0.),
                (step - 2.).min(34.),
            )
        };
        for (drawer, slot, icon, tip) in [
            (
                Drawer::Items,
                0.5,
                "chest",
                caption("查找箱子和木桶里的物品", "Search chests and barrels"),
            ),
            (
                Drawer::Places,
                1.5,
                "favorite",
                caption(
                    "坐标收藏与定位 · 右键选点",
                    "Saved locations · Right-click to pick a point",
                ),
            ),
        ] {
            let active = self.drawer == Some(drawer);
            let area = button(slot);
            if widgets::tool(
                ui,
                area,
                icon,
                tip,
                if active { Tone::Active } else { Tone::Tab },
                true,
            ) {
                self.drawer = (!active).then_some(drawer);
                if self.drawer != Some(Drawer::Items) {
                    self.warehouse.cancel();
                }
                match self.drawer {
                    Some(Drawer::Items) => {
                        self.warehouse
                            .open(ui.ctx(), world, self.dimension, camera.center)
                    }
                    Some(Drawer::Places) => {
                        let center = self
                            .focused
                            .filter(|point| point.center() == camera.center)
                            .unwrap_or_else(|| {
                                point_at(self.dimension, &self.atlas, camera.center)
                            });
                        self.places.target(center);
                    }
                    None => (),
                }
                ui.ctx().request_repaint();
            }
            if drawer == Drawer::Places && self.places.failed() {
                ui.painter()
                    .circle_filled(area.right_top() + vec2(-4., 4.), 3., ERROR);
            }
        }
        let compact = content.width() < 512.;
        let side_width = if compact {
            content.width()
        } else {
            (content.width() * 0.36).clamp(242., 338.)
        };
        let side = content.with_min_x(content.right() - side_width);
        let area = if self.drawer.is_some() && !compact {
            content.with_max_x(side.left() - 8.)
        } else {
            content
        };
        let tools = top.with_min_x(tabs.right() + 8. + step * 2.);
        let (mut status, refresh) = view::controls(ui, tools, area, self.marks.as_ref(), camera);
        if refresh {
            self.discard_terrain();
            self.places.refresh();
            self.warehouse = items::Warehouse::default();
            self.drawer = None;
            self.focused = None;
            ui.ctx().request_repaint();
            return;
        }
        if let Some(drawer) = self.drawer {
            ui.painter()
                .rect_filled(side, CORNER_RADIUS, crate::design::PANEL);
            let mut panel = widgets::pane(ui, side.shrink(7.), "explorer-side");
            panel.spacing_mut().item_spacing.y = 3.;
            let jump = match drawer {
                Drawer::Items => self.warehouse.show(
                    &mut panel,
                    world,
                    self.dimension,
                    camera.center,
                    self.focused,
                ),
                Drawer::Places => self.places.show(&mut panel, world, self.dimension),
            };
            if let Some(point) = jump {
                self.jump(point, main, compact);
                ui.ctx().request_repaint();
                return;
            }
            if compact {
                return;
            }
        }
        let painter = ui.painter_at(area);
        painter.rect_filled(area, CORNER_RADIUS, Color32::from_rgb(33, 45, 57));
        if let Some(error) = &self.error {
            let fallback = caption(
                "无可用地形，悬停查看详情",
                "Terrain unavailable. Hover for details.",
            );
            let text = if crate::locale::english() {
                fallback
            } else {
                error
            };
            line(
                ui,
                area.shrink(8.),
                text,
                13.,
                false,
                Color32::WHITE,
                Align::Center,
            );
            ui.interact(area, ui.id().with("dimension-error"), Sense::hover())
                .on_hover_text(error);
            return;
        }
        let Some(marks) = &self.marks else {
            Spinner::new().paint_at(ui, centered(area.center(), 24.));
            return;
        };
        let nav = view::navigate(ui, area, camera);
        let hover = nav.hover_pos();
        let visible = camera.visible(area);
        let mut pending = Vec::new();
        let mut loaded = false;
        let mut warning = None;
        for &key in &visible {
            match self.atlas.get(key) {
                None => pending.push(key),
                Some(Tile::Loaded(_)) => loaded = true,
                Some(Tile::Failed(reason)) => warning = Some(reason.as_str()),
                Some(Tile::Missing) => (),
            }
        }
        if self.loading.is_none() && !pending.is_empty() {
            camera.nearest(&mut pending);
            let world = world.clone();
            let dimension = self.dimension;
            let region = marks.region;
            self.loading = Some(Task::start(ui.ctx(), dimension.title(), move |job| {
                storage::batch(&world, dimension, region, pending, None, job)
            }));
        }
        self.atlas.draw(&painter, camera, area, &visible);
        let busy = self.loading.is_some();
        let point = camera.world(area, hover.unwrap_or(area.center()));
        if nav.secondary_clicked() && hover.is_some() {
            let target = point_at(self.dimension, &self.atlas, point);
            if target.valid() {
                self.warehouse.cancel();
                self.places.target(target);
                self.drawer = Some(Drawer::Places);
                self.focused = Some(target);
                // 侧栏展开后画布会缩窄，把刚点选的方块带到新视口中心，避免它被抽屉盖住。
                camera.center = target.center();
                ui.ctx().request_repaint();
                return;
            }
        }
        view::overlay(ui, area, camera, marks, hover, !loaded && !busy, warning);
        self.places.draw(ui, area, camera, self.dimension, hover);
        if let Some(target) = self.focused {
            focus(ui, area, camera, target);
        }
        if status.width() < 146. {
            status = rect(
                area.left() + 7.,
                area.top() + 7.,
                (area.width() - 14.).min(258.),
                26.,
            );
            painter.rect_filled(status, 6., crate::design::PANEL);
            status = status.shrink2(vec2(6., 0.));
        }
        if self.dimension != Dimension::Overworld {
            let lock = centered(status.left_center() + vec2(9., 0.), 17.);
            glyph(ui, "mod-lock", lock, MUTED);
            ui.interact(lock, ui.id().with("readonly-dimension"), Sense::hover())
                .on_hover_text(caption(
                    "此维度只读，编辑器始终打开主世界",
                    "Read-only. The editor always opens the Overworld.",
                ));
            status.min.x += 22.;
        }
        view::status(ui, status, point, &self.atlas, busy, warning);
    }
}

/// 定位轮廓围住方块中心。标签使用容器或收藏的原始高度，地下目标不会被误标成地表。
fn focus(ui: &mut Ui, area: Rect, camera: &Camera, point: Position) {
    let pixel = camera.screen(area, point.center());
    if !area.contains(pixel) {
        return;
    }
    let layer = widgets::pane(ui, area, "map-focus");
    let ink = Color32::from_rgb(21, 31, 43);
    let marker = centered(pixel, (camera.scale as f32 + 6.).max(22.));
    layer
        .painter()
        .rect_stroke(marker, 4., Stroke::new(4_f32, ink), StrokeKind::Outside);
    layer
        .painter()
        .rect_stroke(marker, 4., Stroke::new(2_f32, AMBER), StrokeKind::Outside);
    if area.height() < 118. {
        return;
    }
    let coords = point.coordinates();
    let width = (coords.len() as f32 * 7.5 + 18.).min(area.width() - 12.);
    let left = (pixel.x - width * 0.5)
        .min(area.right() - width - 6.)
        .max(area.left() + 6.);
    let top = if marker.top() > area.top() + 66. {
        marker.top() - 33.
    } else {
        marker.bottom() + 8.
    };
    let label = rect(left, top, width, 25.);
    if !area.contains_rect(label) {
        return;
    }
    layer.painter().rect_filled(label, 6., ink);
    line(
        &layer,
        label,
        &coords,
        12.,
        true,
        Color32::WHITE,
        Align::Center,
    );
    layer
        .interact(label, layer.id().with("target"), Sense::hover())
        .on_hover_text(coords);
}
