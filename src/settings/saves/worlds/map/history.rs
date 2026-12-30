//! 时间线地图使用两个独立图集和同一台相机。拖动分界线只改变裁剪范围，不重读快照。
use super::super::timeline::{Pair, Reader, Snapshots};
use super::*;

struct Source {
    snapshots: Snapshots,
    // 每一侧独立选择目录布局，支持世界升级前后的两个时间点。
    folders: [[Option<&'static str>; 3]; 2],
    centers: [[f64; 2]; 3],
}

struct FrameData {
    source: Source,
    dimension: Dimension,
    batches: [Batch; 2],
}

impl Source {
    fn open(pair: Pair, job: &Job) -> Result<Self> {
        let mut snapshots = pair.open(job)?;
        let mut folders = [[None; 3]; 2];
        let mut centers = [[0.; 2]; 3];
        snapshots.read(job, |reader| {
            // 只读取快照自己的入口及少量位置表。无出生记录时从真实区块定位，不伪造玩家标记。
            let mut spawn = None;
            for side in 0..2 {
                job.check()?;
                let level = reader.file(side, "level.dat", 32 << 20)?;
                spawn = storage::snapshot_spawn(level, reader.seed())?.or(spawn);
            }
            for dimension in Dimension::ALL {
                let index = dimension as usize;
                let target = if dimension == Dimension::Overworld {
                    spawn.unwrap_or([0., 0.])
                } else {
                    [0., 0.]
                };
                let mut best = None;
                for (side, layouts) in folders.iter_mut().enumerate() {
                    for path in dimension.paths() {
                        job.check()?;
                        let mut nearest = None;
                        for (number, name) in reader.names(side).enumerate() {
                            if number % 512 == 0 {
                                job.check()?;
                            }
                            let Some(leaf) = name
                                .strip_prefix(path)
                                .and_then(|rest| rest.strip_prefix('/'))
                            else {
                                continue;
                            };
                            layouts[index] = Some(path);
                            let Some((rx, rz)) = dimension::region_key(leaf) else {
                                continue;
                            };
                            let dx = f64::from(rx * 512 + 256) - target[0];
                            let dz = f64::from(rz * 512 + 256) - target[1];
                            let distance = dx * dx + dz * dz;
                            if nearest.is_none_or(|(old, _, _)| distance < old) {
                                nearest = Some((distance, rx, rz));
                            }
                        }
                        if let Some((_, rx, rz)) = nearest {
                            let filename = format!("{path}/r.{rx}.{rz}.mca");
                            let mut table = [0; 4096];
                            if reader.range(side, &filename, 0, &mut table).is_err() {
                                // 仅跳过本次自动取景；活动视口会将具体损坏原因标在对应一侧。
                                job.check()?;
                                break;
                            }
                            // 稀疏区域可能只有远离中心的一小块地形，优先让第一屏落在真实数据上。
                            for (slot, entry) in table.chunks_exact(4).enumerate() {
                                if entry == [0; 4] {
                                    continue;
                                }
                                let x = f64::from(rx * 512 + slot as i32 % 32 * 16 + 8);
                                let z = f64::from(rz * 512 + slot as i32 / 32 * 16 + 8);
                                let distance = (x - target[0]).powi(2) + (z - target[1]).powi(2);
                                if best.is_none_or(|(old, _)| distance < old) {
                                    best = Some((distance, [x, z]));
                                }
                            }
                        }
                        if layouts[index].is_some() {
                            break;
                        }
                    }
                }
                centers[index] = best.map_or(target, |(_, point)| point);
            }
            Ok(())
        })?;
        Ok(Self {
            snapshots,
            folders,
            centers,
        })
    }

    /// 读取位置表、扇区头及指定载荷。外部 .mcc 同样只查本侧清单，绝不跨时间点借用。
    fn tile(
        reader: &mut Reader<'_>,
        side: usize,
        folder: Option<&str>,
        key @ (x, z): Key,
        dimension: Dimension,
    ) -> Result<Tile> {
        let Some(folder) = folder else {
            return Ok(Tile::Missing);
        };
        let path = format!("{folder}/r.{}.{}.mca", x.div_euclid(32), z.div_euclid(32));
        let Some(size) = reader.size(side, &path) else {
            return Ok(Tile::Missing);
        };
        let mut table = [0; 4096];
        reader.range(side, &path, 0, &mut table)?;
        let record = storage::Region::read_at(&table, size, key, |offset, bytes| {
            reader.range(side, &path, offset, bytes)
        })?;
        let Some(record) = record else {
            return Ok(Tile::Missing);
        };
        let bytes = record.decode_with(|| {
            reader.file(
                side,
                &format!("{folder}/c.{x}.{z}.mcc"),
                storage::CHUNK_LIMIT,
            )
        })?;
        Ok(Tile::Loaded(terrain::surface(&bytes, key, dimension)?))
    }

    fn batch(mut self, dimension: Dimension, keys: Vec<Key>, job: &Job) -> Result<FrameData> {
        let mut batches = [Vec::new(), Vec::new()];
        let start = Instant::now();
        self.snapshots.read(job, |reader| {
            for key in keys.into_iter().take(96) {
                // 成对交付，避免一侧已完成、另一侧仍空白时让人误以为区块被移除。
                for (side, batch) in batches.iter_mut().enumerate() {
                    job.check()?;
                    let folder = self.folders[side][dimension as usize];
                    let tile = Self::tile(reader, side, folder, key, dimension)
                        .unwrap_or_else(|error| Tile::Failed(format!("{error:#}")));
                    batch.push((key, tile));
                }
                if start.elapsed() >= Duration::from_millis(60) {
                    break;
                }
            }
            Ok(())
        })?;
        Ok(FrameData {
            source: self,
            dimension,
            batches,
        })
    }
}

pub(in crate::settings::saves::worlds) struct Comparison {
    dates: [String; 2],
    opening: Option<Task<Source>>,
    loading: Option<Task<FrameData>>,
    source: Option<Source>,
    error: Option<String>,
    dimension: Dimension,
    cameras: [Camera; 3],
    centers: [[f64; 2]; 3],
    atlases: [atlas::Atlas; 2],
    split: f32,
}

impl Comparison {
    pub(in crate::settings::saves::worlds) fn new(
        ctx: &Context,
        pair: Pair,
        dates: [String; 2],
    ) -> Self {
        let opening = Task::start(
            ctx,
            caption("读取历史地图", "Reading snapshot maps"),
            move |job| Source::open(pair, job),
        );
        Self {
            dates,
            opening: Some(opening),
            loading: None,
            source: None,
            error: None,
            dimension: Dimension::Overworld,
            cameras: Default::default(),
            centers: [[0.; 2]; 3],
            atlases: Default::default(),
            split: 0.5,
        }
    }

    fn receive(&mut self, ctx: &Context) -> Result<()> {
        if let Some(answer) = Task::take(&mut self.opening) {
            let source = answer?;
            self.centers = source.centers;
            self.cameras = source.centers.map(|center| Camera { center, scale: 3. });
            self.source = Some(source);
        }
        if let Some(answer) = Task::take(&mut self.loading) {
            let data = answer?;
            // 切换维度时只收回已验证的清单及块缓存，旧投影的样本不能进入新图集。
            if data.dimension == self.dimension {
                for (atlas, batch) in self.atlases.iter_mut().zip(data.batches) {
                    atlas.accept(ctx, batch);
                }
            }
            self.source = Some(data.source);
        }
        Ok(())
    }

    /// 覆盖时间线正文而不是再套一层弹窗。返回或 Esc 直接释放接收端，取消仍在读取的批次。
    pub(in crate::settings::saves::worlds) fn show(&mut self, ctx: &Context) -> bool {
        if let Err(error) = self.receive(ctx) {
            self.error = Some(format!("{error:#}"));
        }
        let mut back = false;
        let modal = Modal::new(Id::new("timeline-map-comparison")).show(ctx, |ui| {
            let screen = ctx.content_rect();
            let size = vec2(
                (screen.width() - 52.).clamp(240., 1260.),
                (screen.height() - 52.).clamp(154., 840.),
            );
            let (body, _) = ui.allocate_exact_size(size, Sense::hover());
            let top = body.with_max_y(body.top() + 34.);
            let area = body.with_min_y(top.bottom() + 5.);
            back = widgets::tool(
                ui,
                centered(top.left_center() + vec2(16., 0.), 32.),
                "back",
                caption("返回时间线", "Back to timeline"),
                Tone::Tab,
                true,
            );
            let width = (top.width() - 142.).clamp(90., 326.);
            let tabs = rect(top.left() + 36., top.top(), width, top.height());
            if let Some(next) = self.dimension.tabs(ui, tabs) {
                self.dimension = next;
                self.atlases = Default::default();
                ctx.request_repaint();
            }
            if let Some(error) = &self.error {
                let message = caption(
                    "无法读取快照，返回时间线后重试",
                    "Cannot read snapshots. Return to the timeline to retry.",
                );
                line(ui, area, message, 14., false, ERROR, Align::Center);
                ui.interact(area, ui.id().with("snapshot-error"), Sense::hover())
                    .on_hover_text(error);
                return;
            }
            if self.opening.is_some() {
                Spinner::new().paint_at(ui, centered(area.center(), 24.));
                return;
            }
            let camera = &mut self.cameras[self.dimension as usize];
            let button = |offset: f32| centered(top.right_center() - vec2(offset, 0.), 32.);
            view::zoom(ui, area, camera, button(84.), button(50.));
            if widgets::tool(
                ui,
                button(16.),
                "focus",
                caption("回到初始视角", "Reset view"),
                Tone::Tab,
                true,
            ) {
                camera.center = self.centers[self.dimension as usize];
                camera.scale = 3.;
                self.split = 0.5;
            }
            // 状态栏在窄窗没有剩余宽度时收起，时间和错误详情仍由两个独立侧标承载。
            self.draw(
                ui,
                area,
                top.with_min_x(tabs.right() + 8.)
                    .with_max_x(top.right() - 106.),
            );
        });
        back || modal.should_close()
    }

    fn draw(&mut self, ui: &mut Ui, area: Rect, status: Rect) {
        let camera = &mut self.cameras[self.dimension as usize];
        let nav = view::navigate(ui, area, camera);
        let divider = |ratio: f32| area.left() + area.width() * ratio;
        let handle = Rect::from_center_size(
            pos2(divider(self.split), area.center().y),
            vec2(26., area.height()),
        );
        let response = ui
            .interact(
                handle,
                ui.id().with("timeline-split"),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(CursorIcon::ResizeHorizontal)
            .on_hover_text(caption(
                "拖动对比 · 双击居中",
                "Drag to compare · Double-click to center",
            ));
        if response.double_clicked() {
            self.split = 0.5;
        } else if response.dragged()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let margin = 18. / area.width();
            self.split = ((pointer.x - area.left()) / area.width()).clamp(margin, 1. - margin);
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        let split = divider(self.split);
        let visible = camera.visible(area);
        if let Some(source) = self.source.take() {
            let mut pending: Vec<_> = visible
                .iter()
                .copied()
                .filter(|&key| self.atlases.iter().any(|atlas| atlas.get(key).is_none()))
                .collect();
            if pending.is_empty() {
                self.source = Some(source);
            } else {
                camera.nearest(&mut pending);
                let dimension = self.dimension;
                self.loading = Some(Task::start(
                    ui.ctx(),
                    caption("对比地形", "Comparing terrain"),
                    move |job| source.batch(dimension, pending, job),
                ));
            }
        }
        let busy = self.loading.is_some();
        let pointer = nav.hover_pos().unwrap_or(area.center());
        let side = usize::from(pointer.x >= split);
        view::status(
            ui,
            status,
            camera.world(area, pointer),
            &self.atlases[side],
            busy,
            None,
        );
        let ink = Color32::from_rgb(21, 31, 43);
        let painter = ui.painter_at(area);
        painter.rect_filled(area, CORNER_RADIUS, Color32::from_rgb(33, 45, 57));
        for (side, clip) in [area.with_max_x(split), area.with_min_x(split)]
            .into_iter()
            .enumerate()
        {
            // 投影始终使用完整视口，只在最后一步裁剪。分界线上相同坐标的每个像素都严格对齐。
            let atlas = &self.atlases[side];
            atlas.draw(&ui.painter_at(clip), camera, area, &visible);
            let mut loaded = false;
            let mut warning = None;
            for &key in &visible {
                let left = camera
                    .screen(area, [f64::from(key.0 * 16), camera.center[1]])
                    .x;
                if left >= clip.right() || left + (16. * camera.scale) as f32 <= clip.left() {
                    continue;
                }
                match atlas.get(key) {
                    Some(Tile::Loaded(_)) => loaded = true,
                    Some(Tile::Failed(message)) => warning = Some(message),
                    _ => (),
                }
            }
            if clip.width() < 54. {
                continue;
            }
            let width = (clip.width() - 16.).min(206.);
            let start = if side == 0 {
                clip.left() + 8.
            } else {
                clip.right() - width - 8.
            };
            let label = rect(start, area.top() + 8., width, 27.);
            painter.rect_filled(label, 6., ink);
            let color = if side == 0 { AMBER } else { MINT };
            let mut text = label.shrink2(vec2(6., 0.));
            let mut tip = self.dates[side].clone();
            if let Some(message) = warning {
                glyph(
                    ui,
                    "notice",
                    centered(text.left_center() + vec2(8., 0.), 16.),
                    ERROR,
                );
                text.min.x += 20.;
                tip.push_str(&format!("\n{message}"));
            }
            line(ui, text, &self.dates[side], 13., true, color, Align::Center);
            ui.interact(label, ui.id().with(("snapshot-time", side)), Sense::hover())
                .on_hover_text(tip);
            if !loaded && !busy && clip.width() > 106. && clip.height() >= 88. {
                let message = if warning.is_some() {
                    tr("此处地形读取失败")
                } else {
                    tr("此处没有已保存的区块")
                };
                line(
                    ui,
                    clip.shrink2(vec2(14., 0.)).with_min_y(clip.top() + 36.),
                    message,
                    13.,
                    false,
                    Color32::WHITE,
                    Align::Center,
                );
            }
        }
        // 极窄时顶栏只保留导航和缩放。加载指示放到左下角，不能被后画的地形覆盖。
        if busy && status.width() <= 20. {
            Spinner::new().paint_at(ui, centered(area.left_bottom() + vec2(17., -17.), 18.));
        }
        // 引导线与双向 SVG 把手位于两个图层之上，不依赖字体是否包含特殊方向符号。
        painter.vline(split, area.y_range(), Stroke::new(4_f32, ink));
        painter.vline(split, area.y_range(), Stroke::new(1.5_f32, Color32::WHITE));
        let knob = pos2(split, area.center().y);
        painter.circle(knob, 15., ink, Stroke::new(1.5_f32, Color32::WHITE));
        glyph(
            ui,
            "back",
            centered(knob - vec2(5., 0.), 12.),
            Color32::WHITE,
        );
        glyph(
            ui,
            "forward",
            centered(knob + vec2(5., 0.), 12.),
            Color32::WHITE,
        );
    }
}
