//! 首页的基准姿态。旋转依次表示前摆、转身和外展，最后一个分量为肘或膝相对上段的弯曲。
use super::*;
use CharacterScene::{BuiltIn, Local};
use Location::*;

struct Stance {
    yaw: f32,
    pitch: f32,
    torso: V,
    head: V,
    cape: f32,
    // 先右手、右腿（正面看在画面左侧），再左手、左腿。臂宽由当前皮肤决定。
    arms: [(V, f32); 2],
    legs: [(V, f32); 2],
}

fn stance(scene: CharacterScene) -> Stance {
    match scene {
        // 雪道上前脚着地，右臂提灯探路，另一只手和披风自然后摆。
        BuiltIn(Snow) => Stance {
            yaw: -0.35,
            // 雪道新机位拍摄时镜头上仰 3.55 度，近大远小由透视镜头处理。
            pitch: -3.55_f32.to_radians(),
            torso: V(-0.052, 0.062, 0.039),
            head: V(0.026, -0.025, 0.036),
            cape: -0.44,
            arms: [(V(1.925, 0.157, 0.665), 0.), (V(-0.35, 0.06, -0.19), 0.11)],
            legs: [
                (V(0.40, -0.035, 0.115), -0.315),
                (V(-0.685, 0.08, 0.015), -0.31),
            ],
        },
        // 峡谷站台上提起镐头，肩线向一侧倾斜，重心留在后脚。
        BuiltIn(Mesa) => Stance {
            yaw: -0.43,
            pitch: -2.4_f32.to_radians(),
            torso: V(-0.07, 0.17, 0.066),
            head: V(-0.045, 0.235, 0.058),
            cape: -0.34,
            // 肘部向身侧打开，前臂略微下倾，给镐头和拳下露出的短柄都留下空间。
            arms: [(V(1.10, 0.07, 0.417), 0.305), (V(-0.31, 0.18, -0.22), 0.39)],
            legs: [
                (V(0.28, -0.17, 0.22), -0.27),
                (V(-0.17, 0.07, -0.094), -0.08),
            ],
        },
        // 云海上迎风跃起，双臂张开，前膝抬起，披风被风掀起。
        BuiltIn(Airship) => Stance {
            yaw: 0.39,
            pitch: 0.115,
            torso: V(-0.09, 0.02, -0.115),
            head: V(0.19, -0.105, -0.15),
            cape: -1.04,
            arms: [(V(0.05, 0.09, 1.12), 0.23), (V(0.17, 0.028, -2.43), 0.225)],
            legs: [
                (V(-0.31, -0.095, 0.242), -0.695),
                (V(0.97, 0.028, -0.21), -0.94),
            ],
        },
        // 水阁下收步低头赏樱，抬起前臂让花枝靠近面颊，另一只手略向后。
        BuiltIn(Blossom) => Stance {
            yaw: -0.35,
            pitch: 0.064,
            torso: V(-0.048, -0.12, -0.04),
            head: V(-0.185, -0.185, -0.055),
            cape: -0.18,
            arms: [(V(0.87, 0.03, 0.51), 1.), (V(-0.22, -0.12, -0.15), 0.18)],
            legs: [
                (V(-0.048, -0.055, 0.159), -0.085),
                (V(0.198, 0.07, -0.168), -0.185),
            ],
        },
        // 熔岩门前侧身架剑，前后腿错开、重心下降，空手抬起维持平衡。
        BuiltIn(Rift) => Stance {
            yaw: -0.46,
            pitch: 0.083,
            torso: V(-0.22, -0.14, -0.105),
            head: V(-0.095, 0.146, -0.055),
            cape: -0.73,
            arms: [(V(0.48, -0.18, 0.47), 0.63), (V(-0.14, 0.22, -0.66), 0.40)],
            legs: [
                (V(0.78, -0.14, 0.32), -0.84),
                (V(-0.32, 0.28, -0.30), -0.16),
            ],
        },
        // 城外眺望塔楼，左手举到额前遮阳，头和躯干比手臂少转一点。
        BuiltIn(Castle) => Stance {
            yaw: 0.38,
            pitch: 0.048,
            torso: V(-0.054, 0.08, -0.045),
            head: V(0.16, 0.129, -0.06),
            cape: -0.29,
            arms: [(V(-0.16, 0.07, 0.20), 0.18), (V(2.37, -0.235, -0.09), 0.52)],
            legs: [
                (V(-0.19, -0.08, 0.11), -0.14),
                (V(0.22, 0.13, -0.14), -0.16),
            ],
        },
        // 在海岬迎着月光抬起手，脚尖与脸朝同一侧，围巾和披风朝背风面。
        BuiltIn(Cape) => Stance {
            yaw: -0.46,
            pitch: 0.062,
            torso: V(0.05, -0.23, 0.044),
            head: V(0.38, -0.19, -0.065),
            cape: -0.61,
            arms: [(V(2.31, -0.15, 0.46), 0.23), (V(-0.32, -0.17, -0.14), 0.14)],
            legs: [
                (V(0.16, -0.18, 0.119), -0.12),
                (V(-0.135, 0.04, -0.125), -0.085),
            ],
        },
        // 麦田小径上举起右手打招呼，轻轻侧身，用另一条腿承重。
        BuiltIn(Harvest) => Stance {
            yaw: 0.23,
            pitch: 0.06,
            torso: V(-0.04, -0.085, -0.085),
            head: V(-0.03, -0.31, -0.12),
            cape: -0.31,
            arms: [(V(0.38, -0.22, 2.34), 0.23), (V(0.10, 0.05, -0.25), 0.10)],
            legs: [
                (V(-0.33, -0.13, 0.25), -0.46),
                (V(0.17, 0.07, -0.07), -0.11),
            ],
        },
        // 雨后码头左手捧起罗盘，视线落到指针上，面部也能接到栈桥右侧的灯光。
        BuiltIn(Harbor) => Stance {
            yaw: 0.41,
            pitch: 0.087,
            torso: V(-0.095, 0.092, 0.02),
            head: V(-0.31, 0.19, 0.065),
            cape: -0.28,
            arms: [(V(-0.26, -0.04, 0.21), 0.23), (V(0.59, 0.055, -0.45), 0.58)],
            legs: [
                (V(-0.055, -0.13, 0.112), -0.18),
                (V(0.18, 0.095, -0.124), -0.19),
            ],
        },
        // 观星台上托起下界之星。掌心和发光点跟随肩肘，不钉在画面坐标上。
        BuiltIn(Stars) => Stance {
            yaw: -0.38,
            pitch: 0.075,
            torso: V(0.035, 0.02, 0.07),
            head: V(0.08, -0.22, 0.12),
            cape: -0.40,
            arms: [(V(1.32, -0.02, 0.64), 0.48), (V(-0.18, 0.06, -0.42), 0.21)],
            legs: [
                (V(0.08, -0.14, 0.15), -0.06),
                (V(-0.13, 0.08, -0.10), -0.14),
            ],
        },
        // 本机图片没有预设地标，人物面向主要亮区，不凭色彩猜测天气或加入特定世界的道具。
        Local(sample) => {
            let side = (f32::from(sample.side) / 35.).clamp(-1., 1.);
            // 按天光与地面的亮度差微调视线和摆臂；同为中轴对称的夜景和晴天也不会完全同姿。
            let luma = |[red, green, blue]: [u8; 3]| {
                (0.213 * f32::from(red) + 0.715 * f32::from(green) + 0.072 * f32::from(blue)) / 255.
            };
            let sky = luma(sample.sky);
            let tilt = (sky - luma(sample.ground)).clamp(-0.7, 0.7);
            Stance {
                yaw: 0.37 * side,
                pitch: 0.088,
                torso: V(-0.06 + tilt * 0.05, 0.10 * side, 0.04 * side),
                head: V(0.32 * tilt, 0.18 * side, 0.05 * side),
                cape: -0.22 - 0.20 * sky,
                arms: [
                    (V(0.04 + sky * 0.36, 0., 0.15), 0.13 + sky * 0.30),
                    (V(-0.12 - sky * 0.20, 0., -0.14), 0.16),
                ],
                legs: [
                    (V(-0.08 - sky * 0.16, -0.10, 0.16), -0.12),
                    (V(0.15 + sky * 0.22, 0.10, -0.16), -0.19),
                ],
            }
        }
    }
}

/// 先构造整套关节，再用同一套相机变换处理皮肤、道具和各自的阴影。
pub(super) fn build(scene: CharacterScene, skin: &RgbaImage, equipped: bool) -> (Pose, Camera) {
    let mut stance = stance(scene);
    if !equipped {
        // 本机没有相应原版模型时让手臂自然放下，不对着空手做提灯、握柄或看表的动作。
        match scene {
            BuiltIn(Snow) => stance.arms[0] = (V(0.5, 0.07, 0.23), 0.25),
            BuiltIn(Mesa | Blossom | Rift) => stance.arms[0] = (V(0.13, 0.05, 0.22), 0.29),
            BuiltIn(Harbor) => stance.arms[1] = (V(0.24, -0.09, -0.23), 0.18),
            BuiltIn(Stars) => stance.arms[0] = (V(0.28, 0., 0.44), 0.20),
            _ => {}
        }
    }
    let camera = Camera {
        yaw: stance.yaw,
        pitch: stance.pitch,
        ..Camera::default()
    };
    let torso = Part {
        joint: V(0., 4., 0.),
        rotation: stance.torso,
    };
    let neck = torso.anchor(V(0., -12., 0.));
    let head = Part {
        joint: neck,
        rotation: stance.head,
    };
    let cape = Part {
        joint: torso.anchor(V(0., -12., -2.35)),
        rotation: V(stance.cape, PI + torso.rotation.1, -torso.rotation.2),
    };
    // 肩点与髋部和躯干保持连接，关节以后再弯曲，避免抬手时袖口或护腿与身体分离。
    let pair = |span: f32, offset: f32, angles: [(V, f32); 2]| {
        std::array::from_fn(|index| Limb {
            joint: torso.anchor(V([-1., 1.][index] * span, offset, 0.)),
            rotation: angles[index].0,
            bend: angles[index].1,
        })
    };
    let arms = pair(5., -10., stance.arms);
    let legs = pair(1.94, -0.16, stance.legs);
    // 鞋底的第二层也会改变实际的接触点。落脚和投影都用当前账号的真实鞋底。
    let feet = [legs[0].contact(skin, 32).0, legs[1].contact(skin, 48).0];
    (
        Pose {
            torso,
            head,
            cape,
            arms,
            legs,
            feet,
        },
        camera,
    )
}
