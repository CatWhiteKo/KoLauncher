//! 正交三维预览。角色单独做像素覆盖采样，舞台背景和工具栏仍使用原来的窗口分辨率。
//! 同一份关节姿态用于网格、足底阴影和相机投影，暂停或静止查看细节时复用上一帧。
mod floor;
mod gait;
mod mesh;
mod sampling;

use egui::{
    Color32, ColorImage, CursorIcon, PointerButton, Pos2, Rect, Sense, TextureHandle,
    TextureOptions, Ui, Vec2, pos2, vec2,
};
use image::RgbaImage;
use rayon::{ThreadPool, ThreadPoolBuilder};
use std::{
    f32::consts::{FRAC_PI_2, PI, TAU},
    time::Duration,
};

/// 相机保留玩家的视角。水平角为零时正对角色，俯角为正时可见头顶。
#[derive(Clone, Copy)]
struct Camera {
    yaw: f32,
    pitch: f32,
    zoom: f32,
    // 平移以模型像素计量，窗口缩放或移动到另一块显示器后仍对准同一处细节。
    pan: Vec2,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            yaw: 0.37,
            pitch: 0.14,
            zoom: 1.,
            pan: Vec2::ZERO,
        }
    }
}

impl Camera {
    // 模型单位与皮肤像素一致，站立时沿用原本的构图。
    const BASE_WIDTH: f32 = 21.;

    fn unit(self, rect: Rect) -> f32 {
        // 角色基础高度为 32 格，给头部外层、俯视可见的顶面和两侧摆臂留出空间。
        (rect.width() / Self::BASE_WIDTH).min(rect.height() / 36.) * self.zoom
    }

    fn center(self, rect: Rect) -> Pos2 {
        rect.center() + self.pan * self.unit(rect)
    }

    fn control(&mut self, ui: &mut Ui, viewport: Rect, rect: Rect) {
        // 预留跑步空间时，鼠标交互仍覆盖整个原始预览区，拖动的角速度也保持不变。
        let response = ui.interact(
            viewport,
            ui.id().with("wardrobe-model"),
            Sense::click_and_drag(),
        );
        let dragging = response.dragged();
        if response.double_clicked() {
            *self = Self::default();
        } else if response.dragged_by(PointerButton::Primary) {
            // 水平转一圈允许连续越过背面，纵向停在头顶和脚底，避免视角翻转。
            let delta =
                response.drag_delta() * (PI / viewport.width().min(viewport.height()).max(1.));
            self.yaw = (self.yaw + delta.x).rem_euclid(TAU);
            self.pitch = (self.pitch + delta.y).clamp(-FRAC_PI_2, FRAC_PI_2);
        } else if response.dragged_by(PointerButton::Secondary) {
            let offset = response.drag_delta() / self.unit(rect);
            self.pan += offset;
        } else if response.hovered() {
            // 只消费预览区的纵向滚动量，焦点下方的纹素在缩放前后尽量停在同一屏幕坐标。
            let dy = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
            if dy != 0. {
                let cursor = response.hover_pos().unwrap_or_else(|| rect.center()) - rect.center();
                let old = self.unit(rect);
                self.zoom = (self.zoom * (dy * 0.0045).exp()).clamp(0.65, 3.5);
                let factor = self.unit(rect).recip() - old.recip();
                self.pan += cursor * factor;
            }
        }
        // 缩小至全身时自动收回偏移。放大后允许把头和脚分别移到视口中心附近。
        let limit = vec2(8., 16.) * (1. - self.zoom.recip()).max(0.);
        self.pan = self.pan.clamp(-limit, limit);
        response.on_hover_and_drag_cursor(if dragging {
            CursorIcon::Grabbing
        } else {
            CursorIcon::Grab
        });
    }
}

/// 站立、行走和跑步互斥，暂停只影响时间推进，不改变选中的动作。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Pace {
    #[default]
    Idle,
    Walk,
    Run,
}

/// 呼吸按实际秒数计时，脚步单独保存左右脚的周期，变速时不会把已经走过的时间重新换算。
#[derive(Default)]
struct Motion {
    previous: Option<f64>,
    time: f32,
    phase: f32,
    // 两个独立的过渡量让角色能从站立直接起跑，也能在跑动中减速到行走。
    amount: f32,
    running: f32,
}

impl Motion {
    /// 五次平滑插值使起步、变速和收步两端的速度、加速度都回到零。
    fn ease(t: f32) -> f32 {
        t * t * t * (10. + t * (-15. + 6. * t))
    }

    /// 以四肢和披风整轮动作的旋转直径留出宽度，避免每次摆臂都改变镜头大小。
    /// 站立、行走和跑步间平滑过渡，宽窗口仍由原来的高度决定缩放。
    fn framing(&self, viewport: Rect, cape: bool) -> Rect {
        let range = if cape { 24.0..=30.0 } else { 23.0..=27.0 };
        let moving = egui::lerp(range, Self::ease(self.running));
        let span = egui::lerp(Camera::BASE_WIDTH..=moving, Self::ease(self.amount));
        let size = vec2(
            viewport.width() * Camera::BASE_WIDTH / span,
            viewport.height(),
        );
        Rect::from_center_size(viewport.center(), size)
    }

    fn advance(&mut self, ui: &Ui, pace: Pace, animated: bool) {
        if !animated {
            // 取消计时基准，恢复第一帧停在原姿势，不把暂停期间的时间补进步态。
            self.previous = None;
            return;
        }
        let now = ui.input(|i| i.time);
        if let Some(last) = self.previous.replace(now) {
            // 恢复窗口或切回衣柜时避免一次跨过好几步。起步和停步共用进度，途中切换也不会跳帧。
            let dt = (now - last).clamp(0., 0.05) as f32;
            self.time += dt;
            let change = if pace == Pace::Idle {
                -dt / 0.56
            } else {
                dt / 0.48
            };
            self.amount = (self.amount + change).clamp(0., 1.);
            // 每轮包括左右各一步。以这一帧首尾的平均步频推进，走跑互切时脚的位置保持连续。
            let before = Self::ease(self.running);
            let acceleration = if pace == Pace::Run {
                dt / 0.46
            } else {
                -dt / 0.5
            };
            self.running = (self.running + acceleration).clamp(0., 1.);
            let speed = 0.5 * (before + Self::ease(self.running));
            let frequency = (1. - speed) / 1.23 + speed / 0.74;
            self.phase = (self.phase + dt * frequency).fract();
        }
        // 待机只有呼吸与轻微摆臂，走跑和收步期间提高更新频率。
        let interval = if pace != Pace::Idle || self.amount > 0. {
            16
        } else {
            33
        };
        ui.ctx()
            .request_repaint_after(Duration::from_millis(interval));
    }
}

/// 仅缓存当前可见的那一帧，切换皮肤、视角或物理像素比例时重新计算。
struct Frame {
    key: u64,
    target: Rect,
    texture: TextureHandle,
}

#[derive(Default)]
pub(super) struct Model {
    camera: Camera,
    motion: Motion,
    atlas: Option<(u64, ColorImage)>,
    frame: Option<Frame>,
    pool: Option<ThreadPool>,
}

impl Model {
    /// 手动旋转和双击复位也会改变朝向，工具栏直接依据相机判断下次要转向哪一面。
    pub(super) fn showing_back(&self) -> bool {
        self.camera.yaw.cos() < 0.
    }

    pub(super) fn reset(&mut self) {
        self.camera = Camera::default();
    }

    pub(super) fn back(&mut self) {
        // 看披风时正对大图案，只保留少量侧面和肩部厚度。
        self.camera = Camera {
            yaw: PI + 0.17,
            pitch: 0.08,
            ..Camera::default()
        };
    }

    fn update_atlas(&mut self, skin: &RgbaImage, cape: Option<&RgbaImage>) -> u64 {
        // 按实际像素判断换装，替换图片后即使复用相同的内存地址也能刷新。
        let key = egui::util::hash((skin.as_raw(), cape.map(RgbaImage::as_raw)));
        if self.atlas.as_ref().is_some_and(|(last, _)| *last == key) {
            return key;
        }
        // 皮肤占据图集左上 64×64，披风保留原始分辨率放在下方。合并后两种材质可以交错绘制。
        let image = if let Some(cape) = cape {
            let mut atlas = RgbaImage::new(cape.width(), 64 + cape.height());
            image::imageops::replace(&mut atlas, skin, 0, 0);
            image::imageops::replace(&mut atlas, cape, 0, 64);
            let size = [atlas.width() as usize, atlas.height() as usize];
            ColorImage::from_rgba_unmultiplied(size, atlas.as_raw())
        } else {
            ColorImage::from_rgba_unmultiplied([64, 64], skin.as_raw())
        };
        self.atlas = Some((key, image));
        key
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        viewport: Rect,
        skin: &RgbaImage,
        slim: bool,
        cape: Option<&RgbaImage>,
        pace: Pace,
        animated: bool,
    ) {
        if !viewport.is_positive() || !ui.is_rect_visible(viewport) {
            return;
        }
        // 先更新步幅与构图，再按相同的物理比例处理输入，地台、阴影和角色共用这一帧的姿态。
        self.motion.advance(ui, pace, animated);
        let rect = self.motion.framing(viewport, cape.is_some());
        self.camera.control(ui, viewport, rect);
        let pose = gait::pose(&self.motion, skin);
        floor::draw(ui, self.camera, rect, pose.feet);

        // 复用已暂停的姿态。窗口位置、裁剪边界、缩放百分比都会影响物理像素对齐。
        let atlas_key = self.update_atlas(skin, cape);
        let clip = ui.clip_rect();
        let ppp = ui.pixels_per_point();
        let key = egui::util::hash((
            atlas_key,
            slim,
            [
                self.camera.yaw,
                self.camera.pitch,
                self.camera.zoom,
                self.camera.pan.x,
                self.camera.pan.y,
                self.motion.time,
                self.motion.phase,
                self.motion.amount,
                self.motion.running,
                rect.min.x,
                rect.min.y,
                rect.max.x,
                rect.max.y,
                clip.min.x,
                clip.min.y,
                clip.max.x,
                clip.max.y,
                ppp,
            ]
            .map(f32::to_bits),
        ));
        if self.frame.as_ref().is_none_or(|frame| frame.key != key) {
            // rect 决定人物的构图，放大后的实际显示范围是整个舞台，仅光栅化仍可见的像素。
            let geometry = mesh::build(self.camera, rect, &pose, skin, slim, cape);
            let bounds = geometry.calc_bounds().intersect(clip);
            if !bounds.is_positive() {
                return;
            }
            // 向外取整使每个采样像素与屏幕物理像素一一对齐，避免拖动时再次取整导致细节跳动。
            let limit = ui.input(|i| i.max_texture_side) as f32 - 2.;
            let scale = ppp.min(limit / bounds.width().max(bounds.height()));
            let start = (bounds.min.to_vec2() * scale).floor();
            let end = (bounds.max.to_vec2() * scale).ceil();
            let size = [(end.x - start.x) as usize, (end.y - start.y) as usize];
            if size.contains(&0) {
                return;
            }
            let target = Rect::from_min_max((start / scale).to_pos2(), (end / scale).to_pos2());
            let (_, atlas) = self.atlas.as_ref().expect("角色图集已准备");
            // 首次进入预览才启动绘制线程。限制并行数，避免后台实例扫描占满全局工作队列时卡住动画。
            let pool = self.pool.get_or_insert_with(|| {
                let threads = std::thread::available_parallelism()
                    .map_or(1, usize::from)
                    .min(6);
                ThreadPoolBuilder::new()
                    .num_threads(threads)
                    .thread_name(|i| format!("wardrobe-{i}"))
                    .build()
                    .expect("无法初始化角色绘制线程")
            });
            // 用固定构图估计开销。按每帧的实际外接矩形选采样数，会在摆臂经过临界宽度时反复切换。
            let extent = (vec2(20., 34.) * self.camera.unit(rect)).min(clip.size()) * scale;
            let large = extent.x * extent.y > 400_000.;
            let image =
                sampling::render(&geometry, atlas, target.min, scale, size, large, Some(pool));
            // 连续动画沿用同一个纹理句柄，窗口只重绘角色所在的区域。
            if let Some(frame) = &mut self.frame {
                frame.texture.set(image, TextureOptions::NEAREST);
                frame.key = key;
                frame.target = target;
            } else {
                let texture =
                    ui.ctx()
                        .load_texture("wardrobe-preview", image, TextureOptions::NEAREST);
                self.frame = Some(Frame {
                    key,
                    target,
                    texture,
                });
            }
        }
        let frame = self.frame.as_ref().expect("角色预览已完成");
        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1., 1.));
        ui.painter()
            .image(frame.texture.id(), frame.target, uv, Color32::WHITE);
    }
}

/// 收藏格复用与大图一致的几何、光照和衣物遮挡，生成后由列表缓存。
pub(super) fn thumbnail(skin: &RgbaImage, slim: bool) -> ColorImage {
    const SIZE: [usize; 2] = [96, 160];
    let rect = Rect::from_min_max(Pos2::ZERO, pos2(SIZE[0] as f32, SIZE[1] as f32));
    let camera = Camera {
        yaw: 0.23,
        pitch: 0.09,
        ..Camera::default()
    };
    let geometry = mesh::build(
        camera,
        rect,
        &gait::pose(&Motion::default(), skin),
        skin,
        slim,
        None,
    );
    let texture = ColorImage::from_rgba_unmultiplied([64, 64], skin.as_raw());
    sampling::render(&geometry, &texture, Pos2::ZERO, 1., SIZE, false, None)
}
