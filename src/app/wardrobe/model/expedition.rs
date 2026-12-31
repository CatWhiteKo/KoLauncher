//! 首页按取景构造姿态与灯光。与衣柜共用真实皮肤、披风、关节遮挡及采样器，不接管试穿相机。
mod arrival;
mod geometry;
mod ground;
mod idle;
mod lighting;
mod pose;
mod props;
mod snowfield;
mod transition;
mod vanilla;

use super::{
    Camera, Model,
    gait::{Limb, Part, Pose},
    mesh::{self, V},
    sampling,
};
use crate::{
    design::{CharacterScene, Location, texture},
    library::Library,
};
use egui::{
    Color32, ColorImage, CursorIcon, Id, Pos2, Rect, Sense, TextureHandle, TextureOptions, Ui,
    Vec2, pos2, vec2,
};
use ground::Ground;
use image::RgbaImage;
use lighting::Light;
use std::{f32::consts::PI, sync::Arc};
pub(in crate::app) use transition::SceneStep;
use transition::Shot;

type Skin<'a> = (&'a RgbaImage, bool, Option<&'a RgbaImage>);

/// 只有账号外观改变才更换骨架。换景和往返衣柜都接续正在显示的姿态。
#[derive(Default)]
pub(in crate::app) struct Expedition {
    rig: Option<Rig>,
    inventory: vanilla::Inventory,
    // 只在首页与衣柜往返的半秒内保留取景位置和不含人物的背景。
    arrival: Option<arrival::Arrival>,
}

/// 只保存一个起点和一个目标。切往第三处时覆盖旧起点，不形成一串历史骨架。
pub(in crate::app) struct Rig {
    key: u64,
    rest: Shot,
    target: Extent,
    from: Option<(Shot, Extent)>,
    clock: idle::Clock,
    frame: Portrait,
}

/// 昵称、落脚点、默认身高和左右安全距离始终用中立姿态定标，不能跟着每一次呼吸重新排版。
#[derive(Clone, Copy)]
struct Extent {
    crown: f32,
    sole: f32,
    reach: Vec2,
    eyes: Pos2,
}

pub(in crate::app) struct Portrait {
    shot: Shot,
    progress: f32,
    density: f32,
    motion: idle::Motion,
    body: Layer,
    extent: Extent,
    ground: Ground,
    luminous: Option<Pos2>,
    // 先排好实例栏与启动键再知道人物实际位置。下次采样沿用这次排版，不再估算画面中线。
    placement: Option<Projection>,
}

/// 始终复用原来的纹理句柄。原生画笔按修订号更新角色和投影覆盖的区域，不重复注册新纹理。
fn upload(
    ui: &Ui,
    name: &str,
    image: ColorImage,
    previous: Option<&TextureHandle>,
) -> TextureHandle {
    if let Some(previous) = previous {
        let mut handle = previous.clone();
        handle.set(image, TextureOptions::LINEAR);
        handle
    } else {
        ui.ctx().load_texture(name, image, TextureOptions::LINEAR)
    }
}

/// 人物和道具共用这一帧的透明度。轮廓光和命中测试读同一份数据，不必逐帧再次扫描整幅图。
struct Layer {
    picture: TextureHandle,
    alpha: Vec<u8>,
    bounds: Rect,
}

impl Layer {
    fn contains(&self, target: Rect, point: Pos2) -> bool {
        if !target.contains(point) {
            return false;
        }
        let [width, height] = self.picture.size();
        let local = (point - target.min) / target.size();
        let col = ((local.x * width as f32) as usize).min(width - 1);
        let row = ((local.y * height as f32) as usize).min(height - 1);
        // 保留原先 4×4 像素的点击容差，只在有指针时检查对应的小块，镐头和手臂间的空隙不响应。
        let left = col / 4 * 4;
        let top = row / 4 * 4;
        (top..(top + 4).min(height)).any(|line| {
            let start = line * width + left;
            self.alpha[start..start + (width - left).min(4)]
                .iter()
                .any(|&value| value > 80)
        })
    }
}

/// 观察者与主光分别观察同一套关节，复用皮肤、披风和一张图集。构图完成后不再保留几何数据。
struct Figure<'a> {
    pose: Pose,
    camera: Camera,
    skin: &'a RgbaImage,
    slim: bool,
    cape: Option<&'a RgbaImage>,
    atlas: &'a ColorImage,
    lens: mesh::Lens,
    held: props::Held,
    // 过渡前半程拿的是原场地的物品，后半程才换成目标场地，地影相机也使用同一透明度。
    held_scene: CharacterScene,
    held_opacity: f32,
}

impl Figure<'_> {
    fn mesh(&self, camera: Camera, lighting: Option<&dyn Fn(V, V) -> Color32>) -> egui::Mesh {
        // 标准相机在 36 格高的画布中恰好按一比一投影，照明和地面也使用同一坐标单位。
        let viewport = Rect::from_center_size(Pos2::ZERO, Vec2::splat(36.));
        // 观察相机使用场景焦距；计算平行光阴影时仍用正交镜头，不重复施加透视。
        let stage = mesh::Stage {
            held: &self.held.faces,
            held_opacity: self.held_opacity,
            lens: if lighting.is_some() {
                self.lens
            } else {
                mesh::Lens::default()
            },
            lighting,
        };
        mesh::build(
            camera,
            viewport,
            &self.pose,
            self.skin,
            self.slim,
            self.cape,
            Some(stage),
        )
    }
}

/// 相同的模型坐标用于手腕、脚底、特效和拾取，画布缩放不会改变它们之间的相对距离。
#[derive(Clone, Copy)]
struct Projection {
    origin: Pos2,
    unit: f32,
}

impl Projection {
    fn project(&self, point: Pos2) -> Pos2 {
        self.origin + point.to_vec2() * self.unit
    }

    fn rect(&self, bounds: Rect) -> Rect {
        Rect::from_min_max(self.project(bounds.min), self.project(bounds.max))
    }
}

/// 先得到模型坐标下的一次采样，再决定仅测量新场地的基准身高，还是作为屏幕上的唯一人物提交。
struct Exposure<'a> {
    figure: Figure<'a>,
    light: Light,
    neck: Pos2,
    scale: f32,
    bounds: Rect,
    image: ColorImage,
}

impl Exposure<'_> {
    /// 只在定标时量一次皮肤的真实边界，透明帽檐、手里高举的道具和局部鞋底不改变镜头。
    fn extent(&self) -> Extent {
        let Self {
            neck,
            bounds,
            scale,
            image,
            ..
        } = self;
        let scale = *scale;
        let size = image.size;
        let opaque = |row: &[Color32]| row.iter().any(|pixel| pixel.a() > 80);
        let mut lines = image.pixels.chunks_exact(size[0]);
        let camera = self.figure.camera;
        let view = |point: V| point.rotate(V(-camera.pitch, camera.yaw, 0.));

        // 探出头顶的物品不计入身高。只在颈线附近量头顶，仍完整保留两侧举起的物品。
        let head = if !self.figure.held.faces.is_empty() {
            let middle = ((neck.x - bounds.left()) * scale) as usize;
            let radius = (5.8 * scale).ceil() as usize;
            let span = middle.saturating_sub(radius)..(middle + radius).min(size[0]);
            lines
                .position(|line| opaque(&line[span.clone()]))
                .unwrap_or(0)
        } else {
            0
        };
        let crown = bounds.top() + head as f32 / scale;
        let sole = bounds.bottom();
        // 为往返摆动留出余量，窄窗下也不会挤动实例列表或让镐头扫过文字。
        let margin = if self.figure.held_scene == CharacterScene::BuiltIn(Location::Snow) {
            2.5
        } else {
            1.5
        };
        let reach = vec2(-bounds.left() + margin, bounds.right() + margin) / (sole - crown);
        // 两眼按皮肤正面眼行的中点取样。固定在原始头部姿势上，避免视线反过来追逐自己的位移。
        let eyes = self
            .figure
            .lens
            .screen(view(self.figure.pose.head.anchor(V(0., -3., 4.))));
        Extent {
            crown,
            sole,
            reach,
            eyes,
        }
    }
}

impl Shot {
    /// 先求当前三维握点和法线光照。每一帧只生成一套可见网格，旧人物不作为透明贴图叠在上面。
    fn project<'a>(&'a self, ui: &Ui, skin: Skin<'a>, density: f32) -> Exposure<'a> {
        let (skin, slim, cape) = skin;
        let (camera, lens) = (self.camera, self.lens);
        let view = |point: V| point.rotate(V(-camera.pitch, camera.yaw, 0.));
        let held = self.mount(&self.pose, slim, 1.);
        let light = self
            .light
            .with_emitter(self.kit.scene, held.emitter.map(view), self.opacity);
        let lighting = |normal, center| light.surface(normal, center);
        let figure = Figure {
            pose: self.pose,
            camera,
            skin,
            slim,
            cape,
            atlas: &self.kit.atlas,
            lens,
            held,
            held_scene: self.kit.scene,
            held_opacity: self.opacity,
        };
        let mesh = figure.mesh(camera, Some(&lighting));
        // 颈根与真实轮廓共用当前镜头，避免在透视镜头和正交镜头之间换景时边光错位。
        let neck = lens.screen(view(figure.pose.head.joint));
        let mut bounds = mesh.calc_bounds().expand(0.08);
        // 外接框跟着手臂改变，但采样原点始终落在同一张像素网格上。这样静止的裤腿和鞋不会闪动。
        let max_size = ui.input(|input| input.max_texture_side) as f32 - 2.;
        let scale = (max_size / bounds.width().max(bounds.height())).min(density);
        let start = (bounds.min.to_vec2() * scale).floor();
        let end = (bounds.max.to_vec2() * scale).ceil();
        bounds.min = (start / scale).to_pos2();
        let pixels = end - start;
        let size = [pixels.x as usize, pixels.y as usize];
        let mut image = sampling::render(
            &mesh,
            figure.atlas,
            bounds.min,
            scale,
            size,
            true,
            Some(crate::design::paint_pool()),
        );
        // 物品正在淡入时，半透明的镐头可能高于帽檐。保留它最淡的边缘，不用点击阈值把整段突然裁掉。
        let threshold = if self.opacity > 0. && self.opacity < 1. {
            0
        } else {
            80
        };
        let opaque = |row: &[Color32]| row.iter().any(|pixel| pixel.a() > threshold);
        let mut lines = image.pixels.chunks_exact(size[0]);
        let first = lines.clone().position(opaque).unwrap_or(0);
        let last = lines.rposition(opaque).unwrap_or(size[1] - 1);

        bounds.min.y += first as f32 / scale;
        image.pixels.truncate((last + 1) * size[0]);
        image.pixels.drain(..first * size[0]);
        let rows = last + 1 - first;
        image.size[1] = rows;
        image.source_size.y = rows as f32;
        bounds.max = bounds.min + vec2(size[0] as f32, rows as f32) / scale;
        Exposure {
            figure,
            light,
            neck,
            scale,
            bounds,
            image,
        }
    }

    /// 只对最终可见姿态补齐边光、地影和点击轮廓，基准取景从不占用第二个屏幕纹理槽。
    fn render(
        &self,
        ui: &Ui,
        skin: Skin<'_>,
        density: f32,
        motion: idle::Motion,
        step: SceneStep,
        replacing: Option<(Extent, &Portrait)>,
    ) -> Portrait {
        let exposure = self.project(ui, skin, density);
        let extent = replacing.map_or_else(|| exposure.extent(), |(extent, _)| extent);
        let previous = replacing.map(|(_, frame)| frame);
        let Exposure {
            figure,
            mut light,
            neck,
            scale,
            bounds,
            mut image,
        } = exposure;
        // 面照明使用真实三维距离，轮廓、光晕和落地光池才换算到透视投影后的位置。
        let luminous = light.point.as_mut().map(|(source, _)| {
            let display = self.lens.screen(*source);
            *source = V(display.x, display.y, source.2);
            display
        });
        // 轮廓光只读当前角色的覆盖度，地面投影只读三维骨架。两者可同时计算，不降低采样精度。
        let (alpha, ground) = crate::design::paint_pool().join(
            || {
                let alpha: Vec<_> = image.pixels.iter().map(|pixel| pixel.a()).collect();
                light.finish(&mut image, &alpha, bounds, scale, neck, 1.);
                alpha
            },
            || {
                Ground::new(
                    ui,
                    self.surface,
                    &figure,
                    light.direction,
                    previous.map(|old| &old.ground),
                )
            },
        );
        // 两项工作都完成后才交出这一帧，让握点、手灯、地影与点击轮廓属于同一时刻。
        let picture = upload(
            ui,
            "home-player",
            image,
            previous.map(|old| &old.body.picture),
        );
        Portrait {
            shot: self.clone(),
            progress: step.progress,
            density,
            motion,
            body: Layer {
                picture,
                alpha,
                bounds,
            },
            extent,
            ground,
            luminous,
            placement: None,
        }
    }
}

/// 一张平滑衰减的白色光斑可同时表示落雪上的投影、反光与空气中的灯晕。
fn falloff(ui: &Ui) -> TextureHandle {
    texture(ui.ctx(), "scene-falloff", || {
        let side = 160;
        let mut image = ColorImage::filled([side, side], Color32::TRANSPARENT);
        for row in 0..side {
            for col in 0..side {
                let point = (vec2(col as f32, row as f32) + Vec2::splat(0.5)) / (side as f32 * 0.5)
                    - Vec2::splat(1.);
                let alpha = (1. - point.length_sq()).max(0.).powi(3);
                image[(col, row)] = Color32::from_white_alpha((255. * alpha).round() as u8);
            }
        }
        image
    })
}

impl Rig {
    /// 进衣柜时也按实际像素校对身份。若资料刚刷新，不能再把旧皮肤图集套在新骨架上。
    fn key(ui: &Ui, skin: &RgbaImage, slim: bool, cape: Option<&RgbaImage>) -> u64 {
        egui::util::hash((
            skin.as_raw(),
            slim,
            cape.map(RgbaImage::as_raw),
            ui.style().animation_time <= 0.,
        ))
    }

    /// 窗口布局以新机位的完整取景为终点，不根据还在运动的手臂和镜头重复标定。
    pub(in crate::app) fn framing(&self, crop: Rect) -> Option<(f32, f32)> {
        self.rest
            .lens
            .framing(self.target.crown, self.target.sole, crop)
    }

    /// 两侧伸展量同时计入皮肤外层、披风和目标道具；首页按实际过渡进度向这里让位。
    pub(in crate::app) fn reach(&self) -> Vec2 {
        self.target.reach
    }

    /// 昵称牌和人物共用换景中的头顶和身高。返回取景时只定位，不注册第二个人物点击区。
    pub(in crate::app) fn place(&mut self, top: Pos2, height: f32) -> &Portrait {
        let frame = &mut self.frame;
        let unit = height / (frame.extent.sole - frame.extent.crown);
        frame.placement = Some(Projection {
            origin: top - vec2(0., frame.extent.crown * unit),
            unit,
        });
        frame
    }
}

impl Portrait {
    /// 首页和转场的首帧显示完全相同的图像，单独回放时不注册第二个点击区域。
    fn draw(&self, ui: &Ui, stage: Projection) -> Rect {
        let target = stage.rect(self.body.bounds);
        let falloff = falloff(ui);
        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1., 1.));
        // 只有投影和空气散射在角色之外。手掌、衣袖、柄尾和镐头已经逐面完成深度裁切。
        self.ground.paint(ui, &stage, self, &falloff);
        if let Some(point) = self.luminous {
            props::glow(
                ui,
                self.shot.kit.scene,
                stage.project(point),
                stage.unit,
                &falloff,
                self.motion,
                self.shot.opacity,
            );
        }
        ui.painter()
            .image(self.body.picture.id(), target, uv, Color32::WHITE);
        target
    }

    pub(in crate::app) fn paint(&self, ui: &Ui, id: Id) -> bool {
        let target = self.draw(ui, self.placement.expect("已完成场景人物排版"));
        // 换景中人物仍属于同一账号，按下和松开之间即使越过了道具交接点也沿用这个热区。
        let response = ui.interact(
            target,
            id,
            Sense::click() - Sense::focusable_noninteractive(),
        );
        let inside = |point| self.body.contains(target, point);
        if response.hover_pos().is_some_and(inside) {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        response.clicked()
            && response.interact_pointer_pos().is_some_and(inside)
            && ui.input(|input| input.pointer.press_origin().is_none_or(inside))
    }
}

impl Expedition {
    /// 首次启动前延迟准备的版本可能刚刚写入客户端资源，此时空缓存也要重新检查。
    pub(in crate::app) fn client_prepared(&mut self) {
        self.inventory.invalidate();
    }

    /// 在背景时钟起步之前接收原版模型。晚到的物品也能从当前空手动作衔接，不整帧替换人物。
    pub(in crate::app) fn equip(
        &mut self,
        ui: &Ui,
        scene: CharacterScene,
        library: &Library,
        current: &str,
    ) -> bool {
        !library.accounts.is_empty() && self.inventory.update(ui.ctx(), library, current, scene)
    }

    /// 离开首页且没有共享转场时，不保留半途的物品或姿态。已稳定的骨架仍能供返程直接使用。
    pub(in crate::app) fn leave_scene(&mut self) {
        if self.rig.as_ref().is_some_and(|rig| rig.from.is_some()) {
            self.rig = None;
        }
    }

    /// 人物只接收背景给出的这一帧进度。窗口发生重排时不会二次推进时间，也不再访问实例目录。
    pub(in crate::app) fn prepare(&mut self, ui: &Ui, skin: Skin<'_>, step: SceneStep) -> &mut Rig {
        let (pixels, slim, cape) = skin;
        let key = Rig::key(ui, pixels, slim, cape);
        // 按屏幕实际能显示的高度给采样密度分档，避免小窗口也在每一帧绘制千像素高的人物。
        let screen = ui.ctx().content_rect();
        let height = screen.height().min(screen.width() * 0.86) * ui.pixels_per_point();
        let density = ((height / 124.).ceil() * 2.).clamp(10., 32.);
        let changed = step.changed
            || self
                .rig
                .as_ref()
                .is_some_and(|rig| rig.rest.kit.scene != step.scene);
        if self.rig.as_ref().is_none_or(|rig| rig.key != key) || (changed && step.progress >= 1.) {
            // 第一次出画、换皮肤或关闭动画时直接生成中立帧，绝不拿上个账号的骨架当作起点。
            let rest = Shot::new(step.scene, pixels, cape, self.inventory.get(step.scene));
            let clock = idle::Clock::default();
            let frame = rest.render(ui, skin, density, clock.sample(), step, None);
            self.rig = Some(Rig {
                key,
                rest,
                target: frame.extent,
                from: None,
                clock,
                frame,
            });
        } else if changed && let Some(rig) = &mut self.rig {
            // 冻结用户刚看到的关节、握点和光照，包括上次尚未走完的中间态。旧画面仍是第零帧。
            rig.from = Some((rig.frame.shot.clone(), rig.frame.extent));
            rig.frame.progress = 0.;
            rig.rest = Shot::new(step.scene, pixels, cape, self.inventory.get(step.scene));
            // 在第一帧测量终点，但不上传它、不覆盖当前纹理；后续每帧只投影一次实际姿态。
            rig.target = rig.rest.project(ui, skin, density).extent();
        }

        let rig = self.rig.as_mut().expect("首页角色已完成装配");
        let frame = &rig.frame;
        let eyes = frame
            .placement
            .map(|stage| stage.project(frame.extent.eyes));
        let advance = rig.clock.advance(ui, eyes, rig.from.is_some());
        let moving = rig.from.is_some() && frame.progress != step.progress;
        // 换景优先使用背景给出的进度；同一时间戳重排时复用刚才的网格结果。
        if moving || frame.density != density || (advance && rig.from.is_none()) {
            let motion = rig.clock.sample();
            let live = rig.rest.animate(motion);
            let (shot, extent) = match &rig.from {
                Some((from, extent)) if step.progress < 1. => (
                    from.blend(live, step, pixels),
                    extent.blend(rig.target, step.amount),
                ),
                _ => (live, rig.target),
            };
            rig.frame = shot.render(ui, skin, density, motion, step, Some((extent, frame)));
        }
        // 落地帧已显示目标场地当前的待机姿势，之后只保留这一个场地的图集。
        if step.progress >= 1. {
            rig.from = None;
        }
        rig
    }
}
