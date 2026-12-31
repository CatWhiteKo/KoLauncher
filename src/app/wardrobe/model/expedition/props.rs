//! 手持物在模型空间先与手腕装配，再由人物和灯光相机分别投影，不产生悬浮的屏幕图层。
use super::*;
use Location::*;
use mesh::Quad;
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};
use vanilla::Item;

#[derive(Default)]
pub(super) struct Held {
    pub faces: Vec<Quad>,
    pub emitter: Option<V>,
}

impl Held {
    pub(super) fn mount(
        scene: CharacterScene,
        pose: &Pose,
        slim: bool,
        item: &Item,
        swing: V,
    ) -> Self {
        let CharacterScene::BuiltIn(place) = scene else {
            return Self::default();
        };
        let hand = mesh::grip(pose, slim, place == Harbor);
        // 握点都在各自 16 格模型内部。镐和剑从柄的中段穿过拳心，柄尾仍能在另一侧露出。
        // 后两个角度是绕腕张开和绕柄转动，沿用原版第三人称大小，不受左右手臂粗细影响。
        let (anchor, spread, roll) = match place {
            Snow => (V(8., 0.45, 8.), 0., 0.),
            Mesa => (V(5.80, 11.20, 0.), 0.885, -0.40),
            Rift => (V(3.38, 12.62, 0.), 0.60, -0.63),
            Blossom => (V(7.45, 15., 0.), 0.77, -0.12),
            Harbor => (V(8., 8., 0.), 0., 0.52),
            Stars => (V(8.5, 14.65, 0.), 0.59, -0.40),
            _ => return Self::default(),
        };
        // 有柄物品的轴线在素材中沿着对角线。先把它转到手掌的贯穿轴，再围绕这根轴调手腕角度。
        let diagonal = if matches!(place, Mesa | Rift) {
            -FRAC_PI_4
        } else {
            0.
        };
        let transform = |point: V| {
            let local = point.minus(anchor).scale(item.scale);
            if place == Snow {
                // 先绕灯自身竖轴微转，再绕链顶摆动。握点在所有旋转之后平移，始终扣在掌心里。
                let hanging = local
                    .rotate(V(0., 0.73 + swing.1, 0.))
                    .rotate(V(swing.0, 0., swing.2));
                return hand(V(0., 0.56, 0.)).plus(hanging);
            }
            if place == Harbor {
                // 以掌面而非屏幕为水平面。把指南针底面放在手臂的正 Z 表面，外壳不会斜穿袖子。
                let thickness = item.scale * 0.5;
                return hand(
                    local
                        .rotate(V(0., 0., roll))
                        .plus(V(0., 0.78, 2. + thickness)),
                );
            }
            let mut offset = local
                .rotate(V(-FRAC_PI_2, 0., diagonal))
                .rotate(V(0., -spread, roll));
            if place == Stars {
                // 下界之星的下端略微嵌进手掌，不能浮在手上方。
                offset = offset.plus(V(0., 0.42, 1.78));
            } else if place == Blossom {
                // 树苗只有底部两格为枝干，让根部留在拳内，树冠与脸颊留出空隙。
                offset = offset.plus(V(0., 0.58, 1.15));
            } else {
                offset = offset.plus(V(0., 0.45, 0.));
            }
            hand(offset)
        };
        let faces = item
            .faces
            .iter()
            .map(|face| Quad {
                points: face.points.map(transform),
                uv: face.uv,
            })
            .collect();
        // 灯芯和下界之星的中心与几何共用变换；普通钻石工具只反射场景光，不额外发光。
        let emitter = match place {
            Snow => Some(transform(V(8., 11.5, 8.))),
            Stars => Some(transform(V(8.5, 8.5, 0.))),
            _ => None,
        };
        Self { faces, emitter }
    }

    /// 仅在切换皮肤、披风或物品时追加一次材质。待机时只改变握点和顶点，不重复拷贝图集。
    pub(super) fn append_material(atlas: &mut ColorImage, item: &Item) {
        let width = atlas.width();
        for row in item.material.pixels.chunks_exact(16) {
            atlas.pixels.extend_from_slice(row);
            atlas
                .pixels
                .resize(atlas.pixels.len() + width - 16, Color32::TRANSPARENT);
        }
        atlas.size[1] += 16;
        atlas.source_size.y += 16.;
    }
}

/// 发光中心和照亮皮肤的点光源完全相同。自然光场景不用光斑、粒子或附加的叠色。
pub(super) fn glow(
    ui: &Ui,
    scene: CharacterScene,
    center: Pos2,
    unit: f32,
    brush: &TextureHandle,
    motion: idle::Motion,
    opacity: f32,
) {
    // 收起道具时光晕和每一颗火星都随灯芯减弱，不改变人物及后面控件的绘制透明度。
    let tint = Color32::from_rgba_premultiplied;
    let light = |point, size, color: Color32| {
        ui.painter().image(
            brush.id(),
            Rect::from_center_size(point, Vec2::splat(size * unit)),
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            color.gamma_multiply(opacity),
        );
    };
    use CharacterScene::BuiltIn;
    // 半透明度与能量分开设置，只有提灯和下界之星附近出现火星或星屑。
    let (halo, core, spark) = match scene {
        BuiltIn(Snow) => (
            tint(119, 49, 9, 21),
            tint(200, 96, 13, 40),
            Color32::from_rgb(255, 226, 152),
        ),
        BuiltIn(Stars) => (
            tint(22, 68, 151, 24),
            tint(24, 157, 242, 35),
            Color32::from_rgb(187, 249, 255),
        ),
        _ => return,
    };
    light(center, 22., halo);
    light(center, 11.5, core);
    for (index, (dx, dy, size)) in [
        (-4.9, -3.4, 0.16),
        (-3.3, -4.9, 0.095),
        (3.7, -2.5, 0.105),
        (4.8, 0.82, 0.13),
        (-4.2, 2.8, 0.085),
        (-2.2, 4.35, 0.16),
        (2.8, 5.36, 0.09),
    ]
    .into_iter()
    .enumerate()
    {
        let (drift, intensity) = motion.spark(index);
        let point = center + (vec2(dx, dy) + drift) * unit;
        light(point, size * 10., halo.gamma_multiply(intensity));
        // 星芒与光晕共用投影后的灯芯，提灯往返时不在原位置留下亮点。
        for ratio in [vec2(1., 2.5), vec2(2.5, 1.)] {
            ui.painter().rect_filled(
                Rect::from_center_size(point, ratio * (unit * size)),
                0,
                spark.gamma_multiply(intensity * opacity),
            );
        }
    }
}
