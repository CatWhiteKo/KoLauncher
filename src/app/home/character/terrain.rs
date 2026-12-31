//! 由 12 × 12 个体素色块生成等轴小图标。色块按坐标选色，同一实例反复切换不会闪动。
use super::*;

// 每组保留六种接近的明暗，避免用随机噪点模拟像素材质。
const SNOW: [u32; 6] = [0xfafeff, 0xe1f7ff, 0xc4eafa, 0xebfaff, 0xd3f0ff, 0xffffff];
const SOIL: [u32; 6] = [0x996041, 0xb06c44, 0xa46742, 0xd38c54, 0x865038, 0xb47c4f];
const METAL: [u32; 6] = [0xdc8143, 0xe18544, 0xffad63, 0xed9145, 0xe7894d, 0xf29952];
const GRASS: [u32; 6] = [0x7ec73e, 0xaadd50, 0x83c842, 0x5aab37, 0x91cb3d, 0xb3de56];
const ICE: [u32; 6] = [0x8bc3d3, 0xe1f6fa, 0xb7ddeb, 0x96dbf4, 0x92cbdc, 0xb2e9f6];
const CHERRY: [u32; 6] = [0xf794ae, 0xffbbca, 0xf97995, 0xffe0df, 0xee728d, 0xfda1b3];
const STONE: [u32; 6] = [0x696776, 0x827781, 0x948290, 0x817581, 0x584d5c, 0x776e7a];
const ORE: [u32; 6] = [0xff5246, 0xee241d, 0xff8561, 0xec1d30, 0xca1027, 0xf03a3d];

fn mineral(kind: usize, face: usize, col: usize, row: usize) -> u32 {
    let shade = (col * 37 + row * 53 + face * 73 + col * row * 3) % 23 % 6;
    match kind {
        // 铜块四块板的接缝、铆钉和高光。
        1 => match (col % 6, row % 6) {
            (5, _) | (_, 5) => 0xa35432,
            (0, _) | (_, 0) => 0xffc078,
            (1 | 4, 1 | 4) => 0x974832,
            _ => METAL[shade],
        },
        3 => CHERRY[shade],
        4 if matches!(
            (col, row),
            (6..=8, 2..=3) | (2..=4, 6..=8) | (8..=9, 9..=10)
        ) =>
        {
            ORE[shade]
        }
        4 => STONE[shade],
        _ => {
            // 积雪与草地下沿做不规则起伏，顶面永远只显示表层材质。
            let edge = [3, 4, 3, 3, 5, 4, 3, 2, 3, 4, 4, 3][(col + face * 3) % 12];
            let surface = if kind == 0 { SNOW } else { GRASS };
            let bottom = if kind == 2 { ICE } else { SOIL };
            if face == 0 || row < edge {
                surface[shade]
            } else {
                bottom[shade]
            }
        }
    }
}

fn cube(kind: usize) -> ColorImage {
    // 将输出像素反投影到顶、左、右面，无需在每帧提交数百个小多边形。
    let mut image = ColorImage::filled([156; 2], Color32::TRANSPARENT);
    for row in 0..156 {
        for col in 0..156 {
            let horizontal = (col as f32 + 0.5) / 3. - 26.;
            let vertical = (row as f32 + 0.5) / 3. - 1.;
            let side = horizontal.abs() * 0.5;
            let down = vertical - 24. + side;
            if side >= 12. || vertical < side || down >= 25.44 {
                continue;
            }
            let (face, across, depth, tint, weight) = if down < 0. {
                (
                    0,
                    vertical * 0.5 + horizontal * 0.25,
                    vertical * 0.5 - horizontal * 0.25,
                    Color32::from_rgb(255, 255, 223),
                    0.10,
                )
            } else if horizontal < 0. {
                (
                    1,
                    12. - side,
                    down / 2.12,
                    Color32::from_rgb(57, 27, 33),
                    0.09,
                )
            } else {
                (2, side, down / 2.12, Color32::from_rgb(36, 15, 43), 0.33)
            };
            let [_, red, green, blue] =
                mineral(kind, face, across as usize, depth as usize).to_be_bytes();
            let mut color = Color32::from_rgb(red, green, blue).lerp_to_gamma(tint, weight);
            if down.abs() < 0.4 || (down > 0. && side < 0.22) {
                color = color.lerp_to_gamma(Color32::WHITE, 0.38);
            }
            image[(col, row)] = color;
        }
    }
    image
}

/// 材质槽与自动风景的分配相同，滚动、搜索或重排不会改变已有方块。
pub(in crate::app::home) fn block(ui: &Ui, icon: Rect, slot: usize) {
    let kind = slot % 6;
    let handle = texture(ui.ctx(), &format!("scene-block-{kind}"), || cube(kind));
    ui.painter()
        .image(handle.id(), icon, rect(0., 0., 1., 1.), Color32::WHITE);
}
