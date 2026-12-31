//! 首页与账号中心共用一条双向时间线。风景只取景一次，两组控件交接，始终只绘制一副角色骨架。
use super::super::{Destination, Fitting, Motion, sample_frame};
use super::*;
use crate::{app::wardrobe::Look, design::liquid};
use egui::epaint::ClippedShape;

pub(super) struct Arrival {
    start: Rect,
    density: f32,
    controls: Vec<ClippedShape>,
    previous: Option<f64>,
    // 0 始终表示首页，1 始终表示试衣台。中途返回只改变方向，不重置相机和关节。
    returning: bool,
    progress: f32,
    picture: Option<TextureHandle>,
}

impl Arrival {
    /// 从当前页面的端点开始。头一帧仅校准时钟，不把准备另一页的时间计入位移。
    fn new(ui: &Ui, area: Rect, returning: bool) -> Self {
        Self {
            start: area,
            density: ui.pixels_per_point(),
            controls: Vec::new(),
            previous: None,
            returning,
            progress: if returning { 1. } else { 0. },
            picture: None,
        }
    }

    /// 不同动作依次开始、重叠完成，各自的速度在两端归零，停止时无需二次回弹。
    fn curve(&self, begin: f32, end: f32) -> f32 {
        let time = ((self.progress - begin) / (end - begin)).clamp(0., 1.);
        Motion::ease(time).clamp(0., 1.)
    }

    /// 按模型原点插值，不跟踪随手臂改变的外接框。衣柜的缩放和平移已经包含在终点里。
    fn position(&self, area: Rect, placement: Projection, destination: &Destination) -> Projection {
        let travel = self.curve(0., 0.97);
        let relative = (placement.origin - self.start.min) / self.start.size();
        let start = area.lerp_inside(relative);
        let scale = (area.size() / self.start.size()).min_elem();
        let end = destination.camera.center(destination.rect);
        let target_unit = destination.camera.unit(destination.rect);
        Projection {
            origin: start.lerp(end, travel),
            unit: egui::lerp(placement.unit * scale..=target_unit, travel),
        }
    }
}

impl Expedition {
    /// 已在途中就从当前进度折返。连按返回键也不会反复跳到试衣台重新起步。
    pub(in crate::app) fn return_home(&mut self, ui: &Ui, area: Rect) {
        let entry = self
            .arrival
            .get_or_insert_with(|| Arrival::new(ui, area, true));
        entry.returning = true;
        ui.ctx().request_repaint();
    }

    pub(in crate::app) fn returning(&self) -> bool {
        self.arrival.as_ref().is_some_and(|entry| entry.returning)
    }

    /// 正向取点击帧，反向取当前账号的首页。这里不再复制风景，只保留上方控件的可见图元。
    pub(in crate::app) fn record_home(&mut self, ui: &Ui, area: Rect, controls: usize) {
        if ui.style().animation_time <= 0. {
            return;
        }
        let controls = ui.ctx().graphics(|layers| {
            let list = layers.get(ui.layer_id()).expect("角色场景已绘制");
            // 不延长自定义绘制回调的生命周期，控件只保留图形，绝不能再执行交互。
            list.all_entries()
                .skip(controls)
                .filter(|item| !matches!(item.shape, egui::Shape::Noop | egui::Shape::Callback(_)))
                .cloned()
                .collect()
        });
        // 返回时可能刚换过账号、分辨率或缩放比例。只更新首页端的布局，保留已走过的进度。
        let entry = self
            .arrival
            .get_or_insert_with(|| Arrival::new(ui, area, false));
        entry.start = area;
        entry.density = ui.pixels_per_point();
        entry.controls = controls;
    }

    /// 打断可能尚未收尾的原生整页交叠。Esc 在本帧推进之前处理，此时虽已校准时钟，仍处在试衣台端点。
    #[cfg(windows)]
    pub(in crate::app) fn departing(&self) -> bool {
        self.arrival.as_ref().is_some_and(|entry| {
            entry.previous.is_none() || (entry.returning && entry.progress == 1.)
        })
    }

    /// 首页品牌退去后原位显示返回箭头。窗口重排不再回放旧控件时直接显示新标题。
    pub(in crate::app) fn header_opacity(&self) -> f32 {
        self.arrival
            .as_ref()
            .filter(|entry| !entry.controls.is_empty())
            .map_or(1., |entry| entry.curve(0.12, 0.46))
    }

    /// 衣柜玻璃、台座与两页的收光区使用同一曲线，反向移动也不会多出一层旧底图。
    pub(in crate::app) fn stage_opacity(&self) -> f32 {
        self.arrival
            .as_ref()
            .map_or(1., |entry| entry.curve(0.15, 0.70))
    }

    /// 两个方向共用 540 毫秒和相同的缓动曲线。到达端点的当帧直接由真实页面接手。
    pub(in crate::app) fn advance_arrival(&mut self, ui: &Ui, area: Rect, active: bool) -> bool {
        let Some(entry) = &mut self.arrival else {
            return false;
        };
        let (now, focused) = ui.input(|input| {
            (
                input.time,
                input.focused && input.viewport().minimized != Some(true),
            )
        });
        if let Some(previous) = entry.previous.replace(now) {
            // 同一帧重排的时间差为零。偶发慢帧只走一小步，不跳过收手和转身的过程。
            let step = (now - previous).clamp(0., 0.064) as f32 / 0.54;
            entry.progress = if entry.returning {
                (entry.progress - step).max(0.)
            } else {
                (entry.progress + step).min(1.)
            };
        }
        let finished = if entry.returning {
            entry.progress <= 0.
        } else {
            entry.progress >= 1.
        };
        if !active || !focused || ui.style().animation_time <= 0. || finished {
            self.arrival = None;
            return false;
        }
        // 跨屏时不重用旧字形，实时镜头和光区由主画布按新边界绘制，无需再缩放旧照片。
        if !entry.returning && (area != entry.start || ui.pixels_per_point() != entry.density) {
            entry.controls.clear();
        }
        ui.ctx().request_repaint();
        true
    }

    /// 姿态和图集必须来自同一次完整的首页排版，不能只核对昵称。
    fn matches_home(
        &self,
        ui: &Ui,
        skin: &RgbaImage,
        slim: bool,
        cape: Option<&RgbaImage>,
    ) -> bool {
        self.rig.as_ref().is_some_and(|rig| {
            rig.key == Rig::key(ui, skin, slim, cape) && rig.frame.placement.is_some()
        })
    }

    /// 在衣柜停留期间不缓存旧首页。仅在返程起步、跨屏重排或已穿戴外观更新时重新取景。
    pub(in crate::app) fn needs_home(
        &self,
        ui: &Ui,
        area: Rect,
        skin: (&RgbaImage, bool, Option<&RgbaImage>),
    ) -> bool {
        self.arrival.as_ref().is_some_and(|entry| {
            entry.controls.is_empty()
                || entry.start != area
                || entry.density != ui.pixels_per_point()
                || !self.matches_home(ui, skin.0, skin.1, skin.2)
        })
    }

    /// 进场时若异步资料更新，立即把绘制权交还衣柜。返程已按当前账号重新准备首页图集。
    pub(in crate::app::wardrobe) fn approaching(
        &mut self,
        ui: &Ui,
        skin: &RgbaImage,
        slim: bool,
        cape: Option<&RgbaImage>,
    ) -> bool {
        if self.arrival.is_none() {
            return false;
        }
        let valid = self.returning() || self.matches_home(ui, skin, slim, cape);
        if !valid {
            self.arrival = None;
            // 旧画面已撤掉，立即重排一次，使新外观和输入控制权在同一帧归还衣柜。
            ui.ctx().request_discard("角色外观已更新");
        }
        valid
    }

    /// 只有真实的衣柜视口完成布局，才能得到最终的中心、像素比例、手臂角度与呼吸相位。
    pub(in crate::app::wardrobe) fn arrive(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        destination: Destination,
        home: &Look,
        cape: Option<&RgbaImage>,
        fitting: Option<Fitting<'_>>,
    ) {
        let entry = self.arrival.as_mut().expect("已开始角色转场");
        let rig = self.rig.as_ref().expect("转场期间保留首页骨架");
        let source = &rig.frame;
        let shot = &source.shot;
        let placement = source.placement.expect("首页已完成布局");
        let progress = entry.progress;
        // 旧控件先退去，随后显示账号页。共享的全景、身体、地影和灯光都不在快照中。
        liquid::replay(ui, &entry.controls, 1. - entry.curve(0., 0.30));
        let stage = entry.position(area, placement, &destination);
        if progress == 0. {
            source.draw(ui, stage);
            return;
        }
        // 衣柜和首页的光轴并不相同，沿较短方向旋转，同时将雪村、工坊的透视缓慢收至正交。
        let turn = entry.curve(0.04, 0.93);
        let yaw = (destination.camera.yaw - shot.camera.yaw + PI).rem_euclid(2. * PI) - PI;
        let camera = Camera {
            yaw: shot.camera.yaw + yaw * turn,
            pitch: egui::lerp(shot.camera.pitch..=destination.camera.pitch, turn),
            zoom: 1.,
            pan: Vec2::ZERO,
        };
        let lens = shot.lens.flatten(turn);
        let view = |point: V| point.rotate(V(-camera.pitch, camera.yaw, 0.));
        // 点击时可能正从雪村换到工坊。接过这一帧的真实姿势和道具亮度，不抢先跳到工坊端点。
        let pose = shot.pose.settle(destination.pose, progress, &home.pixels);
        let retract = 1. - entry.curve(0.10, 0.49);
        let gear = shot.opacity * retract;
        let held = shot.mount(&pose, home.slim, retract);
        let mut light = shot
            .light
            .with_emitter(shot.kit.scene, held.emitter.map(view), gear);
        // 先以真实三维法线计算当前朝向的场景光，再逐面换成试衣灯，不对两张人物图做交叉淡化。
        let studio = entry.curve(0.10, 0.79);
        let lighting = |normal, center| {
            light
                .surface(normal, center)
                .lerp_to_gamma(mesh::studio_light(normal), studio)
        };
        let viewport = Rect::from_center_size(stage.origin, Vec2::splat(stage.unit * 36.));
        let dress = |look: &Look, cloak: Option<&RgbaImage>, faces: &[mesh::Quad]| {
            mesh::build(
                camera,
                viewport,
                &pose,
                &look.pixels,
                look.slim,
                cloak,
                Some(mesh::Stage {
                    held: faces,
                    held_opacity: gear,
                    lens,
                    lighting: Some(&lighting),
                }),
            )
        };
        // 只有丢弃试穿时才需要换装，先恢复实际穿戴再拿起道具，手臂宽度和握点始终一致。
        let weight = entry.curve(0.51, 0.98);
        let preview = fitting
            .filter(|_| weight > 0.)
            .map(|trial| (dress(trial.look, trial.cape, &[]), trial.atlas));
        let original;
        let (geometry, atlas, blend) = match &preview {
            Some((model, atlas)) if weight == 1. => (model, *atlas, None),
            _ => {
                original = dress(home, cape, &held.faces);
                let blend = preview
                    .as_ref()
                    .map(|(model, atlas)| (model, *atlas, weight));
                (&original, &shot.kit.atlas, blend)
            }
        };
        // 放大或平移过的角色从试衣台的真实可见范围出发，再随收镜逐步放开左右裁剪。
        // 不让原先被侧栏遮住的肩膀或披风在按下返回时突然盖住账号列表。
        let curtain = entry.curve(0.52, 0.97);
        let clip = Rect::from_min_max(
            area.min.lerp(destination.clip.min, curtain),
            area.max.lerp(destination.clip.max, curtain),
        )
        .intersect(ui.clip_rect());
        let Some((bounds, mut image, pixels)) =
            sample_frame(ui, geometry, atlas, stage.unit, clip, blend)
        else {
            return;
        };

        // 首页的地影随离地淡去。灯芯仍由本帧的链顶和掌心决定，暖光与道具同一时间收起。
        let opacity = ui.opacity();
        let falloff = falloff(ui);
        if progress < 0.42 {
            ui.set_opacity(opacity * (1. - entry.curve(0.03, 0.42)));
            source.ground.paint(ui, &stage, source, &falloff);
        }
        if let Some((point, _)) = &mut light.point {
            let screen = lens.screen(*point);
            *point = V(screen.x, screen.y, point.2);
            ui.set_opacity(opacity);
            props::glow(
                ui,
                shot.kit.scene,
                stage.project(screen),
                stage.unit,
                &falloff,
                source.motion,
                gear,
            );
        }
        ui.set_opacity(opacity);

        // 轮廓光在模型坐标中计算；像素采样沿用试衣台，交接时不更换画面网格。
        if studio < 1. {
            let local = |point: Pos2| ((point - stage.origin) / stage.unit).to_pos2();
            let region = Rect::from_min_max(local(bounds.min), local(bounds.max));
            let alpha: Vec<_> = image.pixels.iter().map(|pixel| pixel.a()).collect();
            light.finish(
                &mut image,
                &alpha,
                region,
                pixels * stage.unit,
                lens.screen(view(pose.head.joint)),
                1. - studio,
            );
        }
        let picture = upload(ui, "wardrobe-arrival", image, entry.picture.as_ref());
        ui.painter().with_clip_rect(clip).image(
            picture.id(),
            bounds,
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            Color32::WHITE,
        );
        entry.picture = Some(picture);
    }
}
