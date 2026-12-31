//! 正交三维预览。角色单独做像素覆盖采样，舞台背景和工具栏仍使用原来的窗口分辨率。
//! 同一份关节姿态用于网格、足底阴影和相机投影，暂停或静止查看细节时复用上一帧。
mod expedition;
mod floor;
mod gait;
mod mesh;
mod sampling;

pub(in crate::app) use expedition::{Expedition, SceneStep};

use egui::{
    Color32, ColorImage, CursorIcon, PointerButton, Pos2, Rect, Sense, TextureHandle,
    TextureOptions, Ui, Vec2, pos2, vec2,
};
use image::RgbaImage;
use std::{
    f32::consts::{FRAC_PI_2, PI, TAU},
    time::Duration,
};

/// 首页和衣柜共用待机节拍。只限制没有交互的呼吸和摆臂，不限制转头、行走或转场。
#[derive(Default)]
struct Cadence {
    last: Option<f64>,
    next: f64,
}

impl Cadence {
    fn sample(&mut self, now: f64, interactive: bool) -> Option<f64> {
        const STEP: f64 = 1. / 60.;
        let elapsed = now - self.last.unwrap_or(now);
        // 暂停后只重建时间基准。不能在切回窗口时把离开的几秒钟一起算进步态。
        if self.last.is_none() || !(0.0..=0.25).contains(&elapsed) {
            self.last = Some(now);
            self.next = now + STEP;
            return None;
        }
        // 同一帧可能重排多次。只有交互动画才在下个待机时刻之前主动采样。
        if elapsed == 0. || (!interactive && now + 0.00025 < self.next) {
            return None;
        }
        self.last = Some(now);
        // 按原定节拍排下一帧，保留早晚几毫秒的余量，避免 144 Hz 连续绘制把待机锁在每三帧一次。
        // 超过整个采样周期就从现在重新计时，不追帧；动作仍以两次真正采样之间的秒数积分。
        self.next = if interactive || now >= self.next + STEP {
            now + STEP
        } else {
            self.next + STEP
        };
        Some(elapsed)
    }

    fn advance(&mut self, ui: &Ui, interactive: bool) -> Option<f64> {
        let (now, predicted) = ui.input(|input| (input.time, input.predicted_dt));
        let elapsed = self.sample(now, interactive);
        if interactive {
            ui.ctx().request_repaint();
        } else {
            // egui 会从重绘延时里扣除一帧预测耗时。补回这部分，不让额外的菜单帧推迟人物更新。
            let remaining = Duration::from_secs_f64((self.next - now).max(0.));
            ui.ctx()
                .request_repaint_after(remaining + Duration::from_secs_f32(predicted));
        }
        elapsed
    }
}

#[test]
fn idle_keeps_time_on_high_refresh_displays() {
    // 模拟每帧都在重绘的页面。待机保持 60 次采样，开始转头后使用全部显示帧，重排不能增加次数。
    for rate in [60, 144, 180] {
        let mut cadence = Cadence::default();
        assert_eq!(cadence.sample(0., false), None);
        let mut idle = 0;
        for frame in 1..=rate {
            let now = f64::from(frame) / f64::from(rate);
            idle += usize::from(cadence.sample(now, false).is_some());
            assert_eq!(cadence.sample(now, false), None);
        }
        assert_eq!(idle, 60);
        for frame in 1..=rate {
            let now = 1. + f64::from(frame) / f64::from(rate);
            assert!(cadence.sample(now, true).is_some());
            assert_eq!(cadence.sample(now, true), None);
        }
        assert_eq!(cadence.sample(5., true), None);
    }
}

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
    cadence: Cadence,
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
        if !animated || ui.input(|input| !input.focused || input.viewport().minimized == Some(true))
        {
            // 取消计时基准，恢复第一帧停在原姿势，不把暂停期间的时间补进步态。
            self.cadence = Cadence::default();
            return;
        }
        // 走跑和收步按显示器节拍更新，待机时不为其他界面控件的动画反复生成模型。
        let moving = pace != Pace::Idle || self.amount > 0.;
        if let Some(elapsed) = self.cadence.advance(ui, moving) {
            let dt = elapsed.min(0.05) as f32;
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
    }
}

/// 仅缓存当前可见的那一帧，切换皮肤、视角或物理像素比例时重新计算。
struct Frame {
    key: u64,
    target: Rect,
    texture: TextureHandle,
}

/// 衣柜决定这一帧的动作和取景。往返都读取同一组结果，不另抄一套栏宽、底座或镜头参数。
pub(super) struct Destination {
    camera: Camera,
    rect: Rect,
    // 放大后的预览可以超出构图框，但仍然只能显示左右栏之间的部分。
    clip: Rect,
    pose: gait::Pose,
}

/// 仅当用户尚未应用试穿外观时借用试衣台图集。姿势、相机和落点仍只有一份。
pub(super) struct Fitting<'a> {
    look: &'a super::Look,
    cape: Option<&'a RgbaImage>,
    atlas: &'a ColorImage,
}

/// 过渡和正常试穿共用物理像素对齐与同一组采样点。落到地台后不用再切一次清晰度。
fn sample_frame(
    ui: &Ui,
    geometry: &egui::Mesh,
    atlas: &ColorImage,
    unit: f32,
    clip: Rect,
    fitting: Option<(&egui::Mesh, &ColorImage, f32)>,
) -> Option<(Rect, ColorImage, f32)> {
    // 放大时只光栅化可见的像素，移动中的角色使用整个工作区，正常试穿时则只用舞台区。
    let mut bounds = geometry.calc_bounds();
    if let Some((preview, _, _)) = fitting {
        // 纤细臂和经典臂的外沿不同，披风也可能超出身体。必须先对齐两套材质的像素原点。
        bounds = bounds.union(preview.calc_bounds());
    }
    let bounds = bounds.intersect(clip);
    if !bounds.is_positive() {
        return None;
    }
    let limit = ui.input(|input| input.max_texture_side) as f32 - 2.;
    let scale = ui
        .pixels_per_point()
        .min(limit / bounds.width().max(bounds.height()));
    let start = (bounds.min.to_vec2() * scale).floor();
    let end = (bounds.max.to_vec2() * scale).ceil();
    let size = [(end.x - start.x) as usize, (end.y - start.y) as usize];
    if size.contains(&0) {
        return None;
    }
    let target = Rect::from_min_max((start / scale).to_pos2(), (end / scale).to_pos2());
    // 以固定构图判断采样开销，避免手臂每次经过临界位置时反复切换精度。
    let extent = (vec2(20., 34.) * unit).min(clip.size()) * scale;
    let large = extent.x * extent.y > 400_000.;
    let pool = crate::design::paint_pool();
    let render = |model: &egui::Mesh, material: &ColorImage| {
        sampling::render(model, material, target.min, scale, size, large, Some(pool))
    };
    let mut image = render(geometry, atlas);
    if let Some((preview, material, weight)) = fitting {
        // 两种外观共用本帧姿势。换装沿肩膀向靴子扫过，只在交界处柔和混色，不把两张脸叠在一起。
        let trial = render(preview, material);
        let seam = 0.16;
        let edge = (1. - weight) * (1. + seam);
        let rows = image.pixels.chunks_exact_mut(size[0]);
        for (index, (row, cloth)) in rows.zip(trial.pixels.chunks_exact(size[0])).enumerate() {
            let height = (index as f32 + 0.5) / size[1] as f32;
            if height >= edge {
                row.copy_from_slice(cloth);
            } else if height > edge - seam {
                // 过渡带两端速度归零，未经过和已还原的区域均保留原始像素与透明边缘。
                let mix = Motion::ease(1. + (height - edge) / seam);
                for (pixel, color) in row.iter_mut().zip(cloth) {
                    *pixel = pixel.lerp_to_gamma(*color, mix);
                }
            }
        }
    }
    Some((target, image, scale))
}

#[derive(Default)]
pub(super) struct Model {
    camera: Camera,
    motion: Motion,
    atlas: Option<(u64, ColorImage)>,
    frame: Option<Frame>,
}

impl Model {
    /// 保留返程开始时正试穿的材质；复用已经上传过的同一套像素，不为每帧复制高清披风。
    pub(super) fn fitting<'a>(
        &'a mut self,
        look: &'a super::Look,
        cape: Option<&'a RgbaImage>,
    ) -> Fitting<'a> {
        self.update_atlas(&look.pixels, cape);
        let (_, atlas) = self.atlas.as_ref().expect("试穿图集已准备");
        Fitting { look, cape, atlas }
    }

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
        self.atlas = Some((key, Self::atlas_pixels(skin, cape)));
        key
    }

    /// 衣柜与首页使用相同图集布局，动画帧共用已经合并的皮肤和披风。
    fn atlas_pixels(skin: &RgbaImage, cape: Option<&RgbaImage>) -> ColorImage {
        // 皮肤占据图集左上 64×64，披风保留原始分辨率放在下方。合并后两种材质可以交错绘制。
        if let Some(cape) = cape {
            let mut atlas = RgbaImage::new(cape.width(), 64 + cape.height());
            image::imageops::replace(&mut atlas, skin, 0, 0);
            image::imageops::replace(&mut atlas, cape, 0, 64);
            let size = [atlas.width() as usize, atlas.height() as usize];
            ColorImage::from_rgba_unmultiplied(size, atlas.as_raw())
        } else {
            ColorImage::from_rgba_unmultiplied([64, 64], skin.as_raw())
        }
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
        arriving: bool,
    ) -> Option<Destination> {
        if !viewport.is_positive() || !ui.is_rect_visible(viewport) {
            return None;
        }
        // 先更新步幅与构图，再按相同的物理比例处理输入，地台、阴影和角色共用这一帧的姿态。
        self.motion.advance(ui, pace, animated);
        let rect = self.motion.framing(viewport, cape.is_some());
        // 转场期间保留衣柜的真实步态相位，不让本次点击或滚轮改变目的镜头。
        if !arriving {
            self.camera.control(ui, viewport, rect);
        }
        let pose = gait::pose(&self.motion, skin);
        floor::draw(ui, self.camera, rect, pose.feet);
        if arriving {
            // 地台已经就位。只在跨栏的上层绘制一个人，不在终点预先画出第二个静止角色。
            return Some(Destination {
                camera: self.camera,
                rect,
                clip: ui.clip_rect(),
                pose,
            });
        }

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
            let geometry = mesh::build(self.camera, rect, &pose, skin, slim, cape, None);
            let (_, atlas) = self.atlas.as_ref().expect("角色图集已准备");
            let (target, image, _) =
                sample_frame(ui, &geometry, atlas, self.camera.unit(rect), clip, None)?;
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
        None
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
        None,
    );
    let texture = ColorImage::from_rgba_unmultiplied([64, 64], skin.as_raw());
    sampling::render(&geometry, &texture, Pos2::ZERO, 1., SIZE, false, None)
}
