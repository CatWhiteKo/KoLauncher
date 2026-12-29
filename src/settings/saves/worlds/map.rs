//! 主世界地图与编辑器共享相机。切换高度时只淘汰地形缓存和在途读取，写入独立管理。
use super::*;
use storage::{Landmarks, WorldRef};

mod atlas;
mod editor;
pub(in crate::settings) use editor::{Editor, Edits};
mod lz4;
mod storage;
mod terrain;
mod view;

type Key = (i32, i32);
type Batch = Vec<(Key, Tile)>;

enum Tile {
    Loaded(Box<terrain::Surface>),
    Missing,
    Failed(String),
}

#[derive(Default)]
pub(in crate::settings) struct Panel {
    world: Option<WorldRef>,
    locating: Option<Task<Landmarks>>,
    marks: Option<Landmarks>,
    loading: Option<Task<Batch>>,
    atlas: atlas::Atlas,
    camera: Camera,
    layer: Option<i32>,
}

#[derive(Default)]
struct Camera {
    // 在世界边界附近 f32 已无法区分相邻方块，先用双精度减去视口中心再投影。
    center: [f64; 2],
    scale: f64,
}

impl Camera {
    fn screen(&self, area: Rect, point: [f64; 2]) -> Pos2 {
        let x = (point[0] - self.center[0]) * self.scale;
        let z = (point[1] - self.center[1]) * self.scale;
        area.center() + vec2(x as f32, z as f32)
    }

    fn world(&self, area: Rect, point: Pos2) -> [f64; 2] {
        let offset = point - area.center();
        [
            self.center[0] + f64::from(offset.x) / self.scale,
            self.center[1] + f64::from(offset.y) / self.scale,
        ]
    }

    fn min_scale(area: Rect) -> f64 {
        // 任一方向最多 60 个完整区块，首尾两块即使只露出一列也不会覆盖同一纹理槽。
        (f64::from(area.width().max(area.height())) / 960.).max(0.5)
    }

    fn zoom(&mut self, area: Rect, anchor: Pos2, factor: f64) {
        // 缩放前后将光标所指的同一世界坐标放回光标下。
        let before = self.world(area, anchor);
        self.scale = (self.scale * factor).clamp(Self::min_scale(area), 32.);
        let after = self.world(area, anchor);
        for i in 0..2 {
            self.center[i] += before[i] - after[i];
        }
    }

    fn visible(&mut self, area: Rect) -> Vec<Key> {
        // 限制无限拖拽造成的整数溢出，仍允许查看边界处最后一个区块。
        for value in &mut self.center {
            *value = value.clamp(-30_000_000., 30_000_000.);
        }
        let first = self.world(area, area.min).map(|v| (v / 16.).floor() as i32);
        let end = self.world(area, area.max).map(|v| (v / 16.).ceil() as i32);
        let mut keys = Vec::new();
        for z in first[1]..end[1] {
            for x in first[0]..end[0] {
                keys.push((x, z));
            }
        }
        keys
    }
}

impl Panel {
    // 只失效与地形关联的数据，保留视角、世界绑定和已经验证过的定位点。
    fn clear_tiles(&mut self) {
        self.loading = None;
        self.atlas = atlas::Atlas::default();
    }

    pub(in crate::settings) fn show(
        &mut self,
        ui: &mut Ui,
        item: &Instance,
        dir: &Path,
        identity: crate::library::DirectoryId,
        mut editor: Option<&mut Editor>,
    ) -> Result<()> {
        // 在真正显示时才读取出生点。所有检查和磁盘操作进入后台，UI 只保留已绑定的目标。
        if let Some(world) = &self.world {
            ensure!(
                world.dir == dir && world.identity == identity && world.item.same_directory(item),
                "地图目标已变化，请重新打开。"
            );
        } else {
            let world = WorldRef {
                item: item.clone(),
                dir: dir.to_owned(),
                identity,
            };
            self.world = Some(world.clone());
            self.locating = Some(Task::start(ui.ctx(), "定位主世界", move |job| {
                job.check()?;
                storage::locate(&world)
            }));
        }
        let (body, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        if let Some(outcome) = Task::take(&mut self.locating) {
            let marks = outcome?;
            // 原点仅作为无任何标记时的浏览中心，不生成虚构的出生点或玩家图标。
            // 首次定位才跳转到玩家位置；后台刷新沿用正在编辑的视角。
            if self.camera.scale == 0. {
                self.camera.center = marks.player.or(marks.spawn).unwrap_or([0., 0.]);
                self.camera.scale = 3.;
            }
            self.marks = Some(marks);
        }
        if self.marks.is_none() {
            Spinner::new().paint_at(ui, centered(body.center(), 24.));
            return Ok(());
        }
        // 三维编辑器直接取三维区块数据，同一时刻只保留一个活跃的地图读取任务。
        if let Some(editor) = editor.as_deref_mut()
            && editor.three_d()
        {
            self.loading = None;
            if body.height() >= 86. && body.width() >= 115. {
                editor.viewport3d(ui, body, self);
            }
            return Ok(());
        }
        // 地表纹理与水平切片不能互用。切换时撤销原批次，旧高度的数据无法写回新图层。
        let layer = editor.as_ref().and_then(|editor| editor.layer());
        if self.layer != layer {
            self.layer = layer;
            self.clear_tiles();
        }
        if let Some(outcome) = Task::take(&mut self.loading) {
            self.atlas.accept(ui.ctx(), outcome?);
        }

        // 顶部独立预留一行操作区，滚轮和拖动始终只由地图本身接收。
        if body.height() < 48. || body.width() < 120. {
            return Ok(());
        }
        let toolbar = body.with_max_y(body.top() + 34.);
        let area = body.with_min_y(toolbar.bottom() + 5.);
        let marks = self.marks.as_ref().context("缺少地形坐标。")?;
        let (status, refresh) = if let Some(editor) = editor.as_deref_mut() {
            (
                toolbar,
                editor.toolbar(ui, toolbar, area, &mut self.camera, &self.atlas),
            )
        } else {
            view::controls(ui, toolbar, area, marks, &mut self.camera)
        };
        if refresh {
            *self = Self::default();
            ui.ctx().request_repaint();
            return Ok(());
        }
        // 工具栏改动高度的这一帧不接收地图点击，防止使用旧地表样本。
        let hover = if let Some(editor) = editor.as_deref_mut() {
            if editor.layer() != layer {
                ui.ctx().request_repaint();
                None
            } else {
                editor.navigate(
                    ui,
                    area,
                    &mut self.camera,
                    &self.atlas,
                    self.world.as_ref().context("地图尚未绑定。")?,
                    marks.region,
                )
            }
        } else {
            view::navigate(ui, area, &mut self.camera)
        };
        let visible = self.camera.visible(area);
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

        // 上一批完成之后才按最新视口派发任务，快速平移不会积累已经过时的读取请求。
        let frozen = editor.as_ref().is_some_and(|e| e.writing());
        if self.loading.is_none() && !pending.is_empty() && !frozen {
            let [cx, cz] = self.camera.center;
            pending.sort_unstable_by_key(|&(x, z)| {
                let dx = f64::from(x * 16 + 8) - cx;
                let dz = f64::from(z * 16 + 8) - cz;
                (dx * dx + dz * dz) as i64
            });
            pending.truncate(96);
            let world = self.world.clone().context("地图尚未绑定。")?;
            let region = marks.region;
            self.loading = Some(Task::start(ui.ctx(), "读取地形", move |job| {
                storage::batch(&world, region, pending, layer, job)
            }));
        }
        let painter = ui.painter_at(area);
        painter.rect_filled(area, CORNER_RADIUS, Color32::from_rgb(33, 45, 57));
        self.atlas.draw(&painter, &self.camera, area, &visible);
        let busy = self.loading.is_some();
        let point = self.camera.world(area, hover.unwrap_or(area.center()));
        if let Some(editor) = editor {
            editor.overlay(
                ui,
                area,
                &self.camera,
                &self.atlas,
                hover,
                busy,
                !loaded,
                warning,
            );
            return Ok(());
        }
        view::status(ui, status, point, &self.atlas, busy, warning);
        view::overlay(
            ui,
            area,
            &self.camera,
            marks,
            hover,
            !loaded && !busy,
            warning,
        );
        Ok(())
    }
}
