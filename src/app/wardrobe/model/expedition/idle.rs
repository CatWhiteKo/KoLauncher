//! 场景待机只推进看得见的时间。呼吸、视线、握点和灯摆取自同一瞬间，不追赶后台积压的帧。
use super::super::Cadence;
use super::{CharacterScene, Location, Pose, Ui, V};
use std::f32::consts::TAU;

/// 只记录真正出过画的时间。一次布局可能重入，额外的输入事件不能让人物加速。
#[derive(Default)]
pub(super) struct Clock {
    cadence: Cadence,
    elapsed: f64,
    // 按屏幕方向保留平滑后的视线偏移，两轴各自限制在 -1 到 1，零点对应原始待机姿态。
    follow: egui::Vec2,
}

impl Clock {
    /// 双眼中心来自上一帧的稳定投影，与窗口指针同为屏幕逻辑坐标，不从本帧转头结果反推。
    pub(super) fn advance(&mut self, ui: &Ui, eyes: Option<egui::Pos2>, changing: bool) -> bool {
        let (focused, viewport, pointer) = ui.input(|input| {
            (
                input.focused && input.viewport().minimized != Some(true),
                input.viewport_rect(),
                input.pointer.hover_pos(),
            )
        });
        // 失焦、最小化、模态弹窗和减少动态效果都不续约。恢复时沿用原姿态，不补播中间动作。
        if !focused
            || !ui.is_visible()
            || !ui.is_enabled()
            || ui.style().animation_time <= 0.
            || ui.memory(|memory| memory.top_modal_layer().is_some())
        {
            self.cadence = Cadence::default();
            return false;
        }
        // 跟随整个窗口内的指针。人物眼位附近留出三个逻辑点的静区，离开窗口后逐渐回正。
        let offset = pointer
            .filter(|point| viewport.contains(*point))
            .zip(eyes)
            .map_or(egui::Vec2::ZERO, |(point, center)| point - center);
        let axis = |distance: f32, span: f32| {
            let travel = (distance.abs() - 3.).max(0.);
            (travel / (span / 3.).max(120.)).tanh().copysign(distance)
        };
        let target = egui::vec2(
            axis(offset.x, viewport.width()),
            axis(offset.y, viewport.height()),
        );
        // 剩余角度不足约 0.05 度时回到待机节拍，避免指数逼近让高刷重绘永远不停。
        let tracking = (target - self.follow).length_sq() > 0.004 * 0.004;
        let Some(delta) = self.cadence.advance(ui, changing || tracking) else {
            return false;
        };
        // 运动按秒而非帧数积分；换景、转头和灯摆始终来自同一次采样。
        self.elapsed += delta;
        let blend = (1. - (-delta / 0.18).exp()) as f32;
        self.follow += (target - self.follow) * blend;
        true
    }

    /// 两次呼吸、四次提灯往返之间穿插一次短暂的张望，三条曲线首尾都连续。
    pub(super) fn sample(&self) -> Motion {
        let cycle = (self.elapsed / 9.6).fract() as f32 * TAU;
        let enter = (self.elapsed as f32 / 0.55).min(1.);
        Motion {
            cycle,
            follow: self.follow,
            // 首次加载时从原来的定格姿态柔和起步。之后即使循环越过零点也不重新淡入。
            strength: enter * enter * (3. - 2. * enter),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Motion {
    cycle: f32,
    strength: f32,
    follow: egui::Vec2,
}

impl Motion {
    /// 火星在灯芯周围缓慢漂移，明暗错开，避免所有亮点像一块硬板一样跟着灯平移。
    pub(super) fn spark(self, index: usize) -> (egui::Vec2, f32) {
        // 同一个粒子一直使用相同相位，不引入随机的逐帧闪烁。减弱动效时保留原先的静态星芒。
        let phase = index as f32 * 2.4;
        let drift = egui::vec2(
            0.31 * (self.cycle * 2. + phase).sin(),
            0.54 * (self.cycle * 3. - phase).sin(),
        );
        let fade = 0.28 * (1. - (self.cycle * 5. + phase).cos());
        (drift * self.strength, 1. - fade * self.strength)
    }

    /// 在初始姿态上做局部关节变换，不累乘上一帧的旋转。返回灯链相对重力方向的偏转角。
    pub(super) fn pose(self, pose: &mut Pose, scene: CharacterScene, equipped: bool) -> V {
        use CharacterScene::BuiltIn;
        use Location::*;

        let phase = self.cycle;
        let wave = |angle: f32| angle.sin() * self.strength;
        let breath = wave(2. * phase);
        let lean = wave(phase);
        let settle = wave(2. * phase - 0.52);
        let glance = (0.5 - 0.5 * phase.cos()).powi(6) * self.strength;

        // 以髋部为支点微微转身。下半身、鞋底和相机都不参与呼吸，避免迈步姿态在雪面上滑动。
        let torso = &mut pose.torso;
        torso.joint.1 -= 0.085 * breath;
        torso.rotation = torso
            .rotation
            .plus(V(0.017 * breath, 0.031 * lean, 0.016 * lean));
        pose.head.joint = torso.anchor(V(0., -12., 0.));
        // 偶尔看向手中物件或远景。指南针在左手；没有原版资源时不能低头凝视空手。
        let look = match scene {
            BuiltIn(Snow | Blossom | Stars) if equipped => V(-0.095, -0.16, -0.026),
            BuiltIn(Harbor) if equipped => V(-0.064, 0.12, 0.025),
            BuiltIn(Cape | Airship | Castle) => V(0.062, 0.13, 0.024),
            _ => V(0.032, -0.12, -0.018),
        };
        // 正脸朝模型正 Z，绕 X 正转会抬头，绕 Y 正转会向右看；屏幕向下为正，故只反转俯仰。
        let turn = V(
            -self.follow.y * 6_f32.to_radians(),
            self.follow.x * 11_f32.to_radians(),
            0.,
        );
        // 只按跟随幅度收敛头部的自主张望，回正时自然恢复；挥手和提灯仍使用原始张望曲线。
        let tracking = self.follow.x.abs().max(self.follow.y.abs());
        pose.head.rotation = pose
            .head
            .rotation
            .plus(V(0.028 * settle, 0.048 * lean, -0.012 * breath))
            .plus(look.scale(glance * (1. - 0.35 * tracking)))
            .plus(turn);

        // 肩膀跟随胸腔起伏，两臂错开一点相位。握持物稍重，摆幅比空手小。
        for (index, arm) in pose.arms.iter_mut().enumerate() {
            let side = if index == 0 { -1. } else { 1. };
            let holding = equipped && (index == usize::from(scene == BuiltIn(Harbor)));
            let swing = if holding { 0.028 } else { 0.051 };
            arm.joint = torso.anchor(V(side * 5., -10. - 0.12 * breath, 0.));
            arm.rotation = arm.rotation.plus(V(
                swing * wave(2. * phase + side * 0.48),
                0.022 * lean,
                -side * 0.025 * settle,
            ));
        }
        // 麦田里举起的手偶尔轻挥；迎风时披风从肩胛向外扬起，略晚于身体落下。
        if scene == BuiltIn(Harvest) {
            pose.arms[0].rotation.2 += 0.14 * glance * (8. * phase).sin();
        }
        pose.cape.joint = torso.anchor(V(0., -12., -2.35));
        pose.cape.rotation = pose.cape.rotation.plus(V(
            0.046 * settle + 0.014 * wave(5. * phase),
            0.031 * lean,
            -0.016 * lean,
        ));

        // 提灯由右手带动，灯身悬在链下，手腕转向后灯仍顺着惯性走一小段。前后摆幅小于左右摆幅。
        let swing = 4. * phase;
        if equipped && scene == BuiltIn(Snow) {
            pose.arms[0].rotation.2 += 0.061 * wave(swing);
            pose.arms[0].rotation.0 += 0.048 * glance;
        }
        V(
            0.049 * wave(swing - 1.2),
            0.055 * settle,
            0.137 * wave(swing - 0.68) + 0.024 * settle,
        )
    }
}
