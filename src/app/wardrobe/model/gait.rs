//! 衣柜的原地步态。走路经过双脚支撑，跑步经过双脚腾空，两种动作共用落脚点和左右相位。
//! 角度用弧度，长度沿用皮肤像素。正 Z 是角色的前方，正 Y 向下。
use super::{Motion, mesh::V};
use egui::lerp;
use image::RgbaImage;
use std::f32::consts::{PI, TAU};

/// 脚底与地台共用的世界高度，包含鞋子外层向下多出的四分之一格。
pub(super) const FLOOR: f32 = 16.25;
const THIGH: f32 = 6.;
const SHIN: f32 = 6.;
const HALF_FOOT: f32 = 2.;

#[derive(Clone, Copy)]
pub(super) struct Part {
    pub(super) joint: V,
    pub(super) rotation: V,
}

impl Part {
    /// 肩、颈、披风都固定在躯干上，同一次转身里不能分别绕世界原点旋转。
    fn anchor(self, local: V) -> V {
        self.joint.plus(local.rotate(self.rotation))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Limb {
    pub(super) joint: V,
    pub(super) rotation: V,
    // 膝盖向后屈，手肘向前屈，均在上半截肢体的局部坐标系里计算。
    pub(super) bend: f32,
}

impl Limb {
    /// 只让实际绘制的鞋底参与接地。基础层为完整方形，外层可能只画了鞋尖或鞋跟。
    fn contact(self, skin: &RgbaImage, row: u32) -> (V, f32) {
        // 从膝盖旋转到鞋底，求出横向、前后和沿小腿三个方向在竖直轴上的分量。
        let turn = |v: V| v.rotate(V(self.bend, 0., 0.)).rotate(self.rotation);
        let sole = self
            .joint
            .plus(V(0., THIGH, 0.).rotate(self.rotation))
            .plus(turn(V(0., SHIN, 0.)));
        let dx = turn(V(1., 0., 0.)).1;
        let dz = turn(V(0., 0., 1.)).1;
        let mut low = sole.1 + HALF_FOOT * (dx.abs() + dz.abs());
        let outer = sole.1 + 0.25 * turn(V(0., 1., 0.)).1;
        // 外层底面有四行四列，四个侧面的末行也可能单独延伸到鞋底。
        // 只需取每个非透明纹素朝下的一角，无需扫描其它衣物或在旋转时猜测哪只脚着地。
        let visible = |u, v| skin.get_pixel(u, row + v)[3] != 0;
        let mut thickness = 0.;
        let mut include = |x: u32, z: u32| {
            // 腾空时需要一个与鞋底倾角无关的厚度，防止由脚尖切换到脚跟时带动整个身体抖动。
            thickness = 0.25;
            let unit = (HALF_FOOT + 0.25) * 0.5;
            let y = outer + ((x as f32 - 2.) * dx + (z as f32 - 2.) * dz) * unit;
            low = low.max(y);
        };
        for i in 0..4 {
            let x = i + u32::from(dx > 0.);
            let z = i + u32::from(dz > 0.);
            for j in 0..4 {
                if visible(8 + i, j) {
                    include(x, j + u32::from(dz > 0.));
                }
            }
            for (u, x, z) in [(i, 0, z), (4 + i, x, 4), (11 - i, 4, z), (15 - i, x, 0)] {
                if visible(u, 15) {
                    include(x, z);
                }
            }
        }
        // 阴影中心沿用足底中心，浓度则由真实离地距离决定，换脚时不会在鞋尖和鞋跟之间跳动。
        (V(sole.0, low, sole.2), thickness)
    }
}

pub(super) struct Pose {
    pub(super) torso: Part,
    pub(super) head: Part,
    pub(super) arms: [Limb; 2],
    pub(super) legs: [Limb; 2],
    pub(super) feet: [V; 2],
    pub(super) cape: Part,
}

/// 一整轮步态的控制点分别是大腿和小腿相对竖直方向的角度。
/// 两组曲线都以脚掌触地为周期起点，走跑切换时先混合相同阶段的关节角度，再求脚底高度。
fn leg_angles(phase: f32, running: f32) -> [f32; 2] {
    // 步行前七个间隔为支撑期，后五个间隔完成收膝、运腿和伸小腿。
    const WALK: [[f32; 2]; 12] = [
        [0.378, 0.314],
        [0.260, 0.139],
        [0.170, 0.005],
        [0.051, -0.068],
        [-0.087, -0.156],
        [-0.202, -0.249],
        [-0.319, -0.394],
        [-0.337, -0.603],
        [-0.252, -0.881],
        [0.175, -1.022],
        [0.477, -0.626],
        [0.471, 0.235],
    ];
    // 跑步先屈膝吸收冲击，再向后蹬伸。离地后脚跟上收，膝盖向前领跑，最后才把小腿送出。
    // 前四个控制点让支撑脚在台面上近似匀速后移，收腿时的小腿倾角保持在水平线以内。
    const RUN: [[f32; 2]; 12] = [
        [0.320, 0.226],
        [0.715, -0.455],
        [0.555, -0.755],
        [0.013, -0.616],
        [-0.456, -0.550],
        [-0.590, -0.880],
        [-0.540, -1.280],
        [-0.200, -1.580],
        [0.305, -1.450],
        [0.730, -0.980],
        [0.998, -0.275],
        [0.810, 0.277],
    ];
    // 周期三次 B 样条在每个控制点和首尾接缝处都有连续速度与加速度。
    let step = phase * WALK.len() as f32;
    let i = step.floor() as usize;
    let t = step.fract();
    let s = 1. - t;
    let weights = [
        s * s * s,
        4. - 6. * t * t + 3. * t * t * t,
        4. - 6. * s * s + 3. * s * s * s,
        t * t * t,
    ];
    let mut angles = [0.; 2];
    for (n, weight) in weights.into_iter().enumerate() {
        let index = (i + WALK.len() + n - 1) % WALK.len();
        for (joint, value) in angles.iter_mut().enumerate() {
            *value += weight * lerp(WALK[index][joint]..=RUN[index][joint], running) / 6.;
        }
    }
    angles
}

/// 换脚两端的承重变化率都归零，使脚跟接触和脚尖离开时不会突然弹一下。
fn ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// 两脚前后交错，左右步道保持固定。侧移的是骨盆，支撑脚不会跟着左右滑动。
fn lower_body(phase: f32, stride: f32, running: f32, skin: &RgbaImage) -> ([Limb; 2], [V; 2], V) {
    let cycle = phase * TAU;
    let phases = [(phase + 0.5).fract(), phase];
    // 加速后重心更集中在前进方向，髋部向前送出的幅度增大，左右摇摆减小。
    let drive = stride * running;
    let sway = stride * lerp(0.29..=0.16, running) * (cycle - 0.23 + 0.52 * running).sin();
    let pelvis = stride * lerp(0.14..=0.27, running) * (cycle - 0.15 + 0.62 * running).cos();
    let mut legs = std::array::from_fn(|index| {
        let side = [-1., 1.][index];
        let [upper, lower] = leg_angles(phases[index], running);
        let bend = (lower - upper) * stride;
        // 弯膝后腿在局部 Y 轴上的有效长度变短，按实际长度反算大腿外倾。
        let roll = ((sway - side * 0.30 * stride) / (THIGH + SHIN * bend.cos())).asin();
        Limb {
            joint: V(side * 2. + sway, 0., side * pelvis),
            rotation: V(upper * stride, 0., roll),
            bend,
        }
    });
    // 步行换脚时留出双足支撑，开始跑动后，重心在下一只脚接地前就已向前转移。
    let contacts = [legs[0].contact(skin, 32), legs[1].contact(skin, 48)];
    let mut feet = contacts.map(|(point, _)| point);
    let reach = feet.map(|p| p.1);
    let transfer = (phase + 0.125 * drive).fract();
    let right = ease(transfer * 12.) * (1. - ease((transfer - 0.5) * 12.));
    let walk_height = lerp(reach[0]..=reach[1], right);
    // 跑步每轮有两次腾空。躯干的最低点比脚掌着地稍晚，最高点落在两脚都离地的区间。
    // 用实际鞋底厚度确定中性高度，腾空期间的腰高不再由收起的小腿决定。
    let soles = (contacts[0].1 + contacts[1].1) * 0.5;
    let run_height = THIGH + SHIN + soles - 0.23 - 0.67 * (2. * cycle - 1.36).cos();
    let support = lerp(walk_height..=run_height, drive);
    // 每只脚的支撑期从步行的 7/12 缩短至跑步的 28%。加速时先收短支撑，再加大后蹬幅度。
    let walking_stance = 7. / 12.;
    let stance = lerp(walking_stance..=0.28, drive * (1.5 - 0.5 * drive));
    let release = lerp(0.14..=0.08, drive);
    let landing = lerp(0.14..=0.075, drive);
    for (index, leg) in legs.iter_mut().enumerate() {
        let t = phases[index];
        let airborne = ease((t - stance) / release) * ease((1. - t) / landing);
        // 自然屈膝产生主要离地量。起停阶段膝盖尚未完全屈起时，给脚尖留出少量净空。
        // 用平滑最大值衔接两者，避免转为收腿时改变速度；整个支撑期离地量严格为零。
        let natural = support - reach[index];
        let clear = 0.42 * stride;
        let diff = natural - clear;
        let lift = 0.5 * (natural + clear + diff.hypot(0.12 * stride));
        leg.joint.1 = FLOOR - reach[index] - airborne * lift;
        feet[index].1 += leg.joint.1;
    }
    // 腰线略盖住转动的大腿上沿，跑步时屈髋更深，留出额外的接缝余量。
    (
        legs,
        feet,
        V(sway, FLOOR - support + 0.14 * stride + 0.12 * drive, 0.),
    )
}

pub(super) fn pose(motion: &Motion, skin: &RgbaImage) -> Pose {
    // 起停控制动作幅度，走跑过渡控制姿态；暂停时整个身体和披风共用冻结的时间。
    let (time, phase) = (motion.time, motion.phase);
    let stride = Motion::ease(motion.amount);
    let running = Motion::ease(motion.running);
    let drive = stride * running;
    let cycle = phase * TAU;
    let (legs, feet, waist) = lower_body(phase, stride, running, skin);
    let breath = (1.65 * time).sin();
    let beat = cycle + 0.70 * running;
    let turn = stride * (beat - 0.24).cos();
    let lean = stride * (beat - 0.37).sin();
    // 肩膀与骨盆反向旋转。跑步时从腰部前倾，脚掌着地后躯干再略微俯下缓冲冲击。
    let impact = (2. * cycle - 1.63).cos();
    let torso = Part {
        joint: waist,
        rotation: V(
            -0.036 * stride + 0.006 * breath - drive * (0.145 + 0.018 * impact),
            lerp(0.082..=0.15, running) * turn,
            lerp(0.011..=0.026, running) * lean,
        ),
    };
    // 颈根跟随躯干移动，头部只跟随少量肩膀转角，视线保持平稳。
    let head = Part {
        joint: torso.anchor(V(0., -12., 0.)),
        rotation: V(
            0.020 * (1.8 * time).sin() + 0.009 * stride * (2. * cycle - 0.3).sin()
                - drive * (0.038 + 0.009 * impact),
            0.044 * (0.85 * time - 0.75).sin() + 0.014 * turn,
            -0.006 * lean,
        ),
    };
    // 同侧脚迈出时肩膀后撤，手腕比肩晚到，前臂在回摆中逐渐收起。
    let arms = [-1., 1.].map(|side| {
        let swing = side * stride * (beat - 0.29).cos();
        let follow = side * stride * (beat - 0.62).cos();
        let open = 0.077 + 0.014 * breath + 0.012 * swing + 0.027 * drive;
        // 跑步时保持屈肘，向前摆时抬手靠近胸口，向后摆时由上臂带动，前臂稍微打开。
        let shoulder = -0.055 * stride - 0.375 * drive - lerp(0.29..=0.62, running) * swing;
        let elbow = 0.027 + 0.15 * stride + 0.795 * drive - lerp(0.075..=0.21, running) * follow;
        Limb {
            joint: torso.anchor(V(side * 5., -10., 0.)),
            rotation: V(
                shoulder + side * 0.022 * (1.47 * time + 0.6).sin(),
                torso.rotation.1,
                torso.rotation.2 - side * open,
            ),
            bend: elbow,
        }
    });
    // 披风固定在肩胛，受行进气流抬起；每次落脚后下摆稍晚回落。
    let trail = 0.16
        + 0.022 * breath
        + stride * (0.235 + 0.048 * (2. * cycle - 1.1).sin())
        + drive * (0.255 + 0.035 * (2. * cycle - 1.85).sin());
    let cape = Part {
        joint: torso.anchor(V(0., -12., -2.35)),
        rotation: V(
            torso.rotation.0 - trail,
            PI + torso.rotation.1,
            -torso.rotation.2,
        ),
    };
    Pose {
        torso,
        head,
        arms,
        legs,
        feet,
        cape,
    }
}
