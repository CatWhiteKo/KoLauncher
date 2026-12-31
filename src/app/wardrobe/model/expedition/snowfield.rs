//! 雪面只负责手灯光池和脚印，靴底暗部交由地面统一投影，换景时不叠第二套影子。
use super::*;
use egui::{Image, Shape, Stroke};

// 按格子坐标选取色阶。小块明暗与雪面透视一起变化，静止时不会出现噪点闪烁。
fn grain(column: usize, row: usize) -> f32 {
    let index = (column * 97 + row * 59 + column * row * 13) % 251;
    ((index * index * 113 + index * 71) % 257) as f32 / 128. - 1.
}

/// 沿雪地的透视方向拉长光池。亮度与不透明度分别计算，暖色会与原本的蓝色积雪相加。
fn reflection() -> ColorImage {
    let mut picture = ColorImage::filled([768, 176], Color32::TRANSPARENT);
    for row in 0..176 {
        for col in 0..768 {
            let horizontal = (col as f32 - 384.) / 384.;
            let depth = (row as f32 - 88.) / 88. + horizontal * 0.43;
            // 边沿略有起伏，最亮的雪粒主要落在提灯与支撑脚之间。
            let large = grain(col / 13, row / 5);
            let fine = grain(col / 5, row / 3);
            let sparkle = grain(col / 2, row / 2);
            let ripple = 1. + 0.022 * large + 0.031 * fine + 0.023 * sparkle;
            let ellipse = 1. - horizontal * horizontal - depth * depth;
            let core = 1. - 7. * (horizontal + 0.218).powi(2) - 2.8 * (depth - 0.09).powi(2);
            let spread = (ellipse + 0.021 * large).max(0.).powi(2);
            // 漫反射和雪粒不移动，只保留一部分中心亮度；直射亮斑在绘制时单独跟随灯芯。
            let light = (0.65 * spread + 0.11 * core.max(0.).powi(2)) * ripple;
            let glint = (sparkle - 0.86).max(0.) * spread;
            picture[(col, row)] = Color32::from_rgba_premultiplied(
                (228. * light + 210. * glint) as u8,
                (91. * light + 44. * light * light + 165. * glint) as u8,
                (42. * light + 115. * glint) as u8,
                (113. * light) as u8,
            );
        }
    }
    picture
}

/// 一段向木屋方向渐远的脚印。较远的鞋印更小、更扁，凹陷的背光上沿比迎光下沿深。
pub(super) fn trail(ui: &Ui, heel: Pos2, unit: f32, opacity: f32) {
    let mut center = heel + vec2(2.4, -1.72) * unit;
    let mut stride = unit;
    for index in 0..8 {
        let offset = if index % 2 == 0 {
            vec2(0.54, 0.14)
        } else {
            vec2(-0.54, -0.14)
        };
        // 每一步在雪道上稍有偏移，远处凹痕随积雪的蓝雾逐渐消隐。
        let mark =
            center + (offset + vec2(grain(index, 3) * 0.31, grain(7, index) * 0.16)) * stride;
        // 脚印的亮沿和凹痕一起隐去，距离衰减仍只取决于在雪道上的位置。
        let fade = stride / unit * opacity;
        let top = [
            vec2(-1.1, 0.31),
            vec2(-0.11, -0.38),
            vec2(1.06, -0.28),
            vec2(0.16, 0.43),
        ];
        let shape = |lift: f32, color| {
            let points = top.map(|point| mark + (point + vec2(0., lift)) * stride);
            ui.painter()
                .add(Shape::convex_polygon(points.to_vec(), color, Stroke::NONE));
        };
        shape(
            0.078,
            Color32::from_rgba_unmultiplied(189, 218, 255, (46. * fade) as u8),
        );
        shape(
            0.,
            Color32::from_rgba_unmultiplied(11, 32, 68, (109. * fade) as u8),
        );
        center += vec2(2., -1.04) * stride;
        stride *= 0.85;
    }
}

pub(super) fn draw(
    ui: &Ui,
    foot: Pos2,
    lamp: Pos2,
    offset: Vec2,
    unit: f32,
    shade: &TextureHandle,
    opacity: f32,
) {
    // 光池由灯和靴子共同定位，经过视角压扁后仍沿着画面的雪道向右上方延伸。
    let light = texture(ui.ctx(), "snow-reflection", reflection);
    // 光池偏亮的核心位于中心左侧约六格，正对灯下；渐弱的边缘继续照到迈出的靴子。
    let center = lamp.lerp(foot, 0.76) - vec2(0., 0.8) * unit;
    let area = Rect::from_center_size(center, vec2(58., 15.) * unit);
    // 用顶点颜色同时衰减预乘亮度和覆盖度，整段过渡都复用原来的雪粒贴图。
    ui.painter().image(
        light.id(),
        area,
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        Color32::WHITE.gamma_multiply(opacity),
    );
    // 只有紧贴灯下的直射光随摆动扫过积雪。大范围漫反射不变，原生画笔无需每帧重画整条雪道。
    let bright = center + vec2(-6.3, 1.36) * unit + offset;
    let core = Rect::from_center_size(bright, vec2(22., 7.4) * unit);
    Image::new((shade.id(), core.size()))
        .tint(Color32::from_rgba_premultiplied(63, 47, 14, 26).gamma_multiply(opacity))
        .rotate(-0.11, Vec2::splat(0.5))
        .paint_at(ui, core);
}
