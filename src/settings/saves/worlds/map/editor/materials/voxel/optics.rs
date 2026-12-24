//! 透明表面和发光材质。只绘制材料内在的色差，不叠加环境色、光晕、面朝向或场景阴影。
use super::*;

/// 普通玻璃的中间近乎透明，染色玻璃保留明显的色相，遮光玻璃更浓。细框始终比中心实。
pub(super) fn glass(base: Color32, stained: bool, tinted: bool) -> Texture {
    let clear = rgb(0xe9faff);
    let center = if tinted {
        152
    } else if stained {
        93
    } else {
        29
    };
    let pixels = face(|u, v| {
        let rim = edge(u, v);
        // 跨两三个像素的错断斜纹与图标中的反光一致。角点单独点亮，避免密排时像实心白色栅栏。
        let reflection = matches!(
            (u + v, u),
            (6..=7, 2..=5)
                | (9, 3..=5)
                | (11, 7..=8)
                | (19, 9..=11)
                | (22..=23, 10..=13)
                | (25, 12..=13)
        );
        let (color, alpha) = if rim == 0 {
            let corner = (u == 0 || u == 15) && (v == 0 || v == 15);
            if corner {
                (base.lerp_to_gamma(clear, 0.58), 214)
            } else if matches!(u + v, 2..=4 | 12..=14 | 18..=20 | 25..=26) {
                (base.lerp_to_gamma(clear, 0.27), 175)
            } else {
                (base.lerp_to_gamma(rgb(0x395c73), 0.35), 162)
            }
        } else if reflection {
            (
                base.lerp_to_gamma(clear, if stained { 0.49 } else { 0.83 }),
                center + 76,
            )
        } else if rim == 1 {
            (base.lerp_to_gamma(clear, 0.17), center + 17)
        } else {
            (base, center)
        };
        // Color32 存储预乘值。先完成混色再设置透明度，防止镜面亮线出现脏边。
        color.gamma_multiply_u8(alpha)
    });
    uniform(Kind::Glass, pixels)
}

/// 三种冰使用同一套斜向冰晶和分叉裂痕。普通冰、霜冰允许透视，浮冰和蓝冰仍为实心材质。
pub(super) fn ice(base: Color32, transparent: bool, frosted: bool) -> Texture {
    let pixels = face(|u, v| {
        let band = (u + v) % 16;
        let crack = matches!(
            (u, v),
            (1, 10..=12)
                | (2, 9)
                | (3, 8..=9)
                | (4, 7)
                | (5, 6)
                | (6, 5)
                | (4..=5, 10)
                | (6, 11..=12)
                | (7, 13)
                | (12, 12..=15)
                | (13, 11)
        );
        let frost = (crack && frosted) || (edge(u, v) == 0 && grain(u, v, 2) < -3);
        let (light, alpha) = if frost {
            (0.75, 214)
        } else if band < 3 || (band == 6 && u > 4) {
            (0.40, 177)
        } else if crack || (band == 12 && v < 11) {
            (0.23, 159)
        } else {
            (0.03, 134)
        };
        let color = tone(base, grain(u / 2, v / 2, 1) + grain(u, v, 7) / 2);
        let color = color.lerp_to_gamma(rgb(0xeafaff), light);
        if transparent {
            color.gamma_multiply_u8(alpha)
        } else {
            color
        }
    });
    uniform(
        if transparent {
            Kind::Glass
        } else {
            Kind::Solid
        },
        pixels,
    )
}

/// 水平面用错开的短波峰，竖面改用同色的下垂细流。首尾相接的偏移让水面不会显出方块网格。
pub(super) fn water(bubbles: bool) -> Texture {
    let ripple = |u: usize, v: usize| {
        let wave = [0, 0, 0, 1, 1, 2, 2, 2, 1, 1, 0, 0, 1, 1, 1, 0][u];
        let crest = (v + wave) % 16;
        let swell = grain((u + v / 2) / 5, v / 3, 2);
        let (color, alpha) = match (crest, u) {
            (2, 0..=4 | 14..=15) | (7, 6..=11) | (12, 2..=7) | (14, 12..=13) => (0x72c7e3, 139),
            (3, 0..=5 | 14..=15) | (8, 5..=10) | (13, 3..=8) => (0x3385bc, 120),
            (0 | 1 | 6 | 11, _) => (0x469fcd, 121),
            _ => (0x398fc6, 114),
        };
        tone(rgb(color), swell + grain(u, v, 4) / 2).gamma_multiply_u8(alpha)
    };
    let top = face(ripple);
    let side = face(|u, v| {
        if bubbles
            && matches!(
                (u, v),
                (3..=4, 3 | 6) | (2 | 5, 4..=5) | (10, 9 | 11) | (9 | 11, 10) | (7, 14)
            )
        {
            return rgb(0xc6f3ff).gamma_multiply_u8(186);
        }
        ripple(v, u)
    });
    Texture {
        top,
        side,
        bottom: top,
        kind: Kind::Water,
    }
}

/// 岩浆表面由暗橙结皮与金黄热流组成。熔岩块的外壳更厚，只有裂隙透出热色。
fn lava(crust: bool) -> Face {
    face(|u, v| {
        let bend = [0, 1, 1, 2, 2, 1, 0, 0][v / 2];
        let (index, gap) = cell(u + bend, v);
        let color = match (crust, gap) {
            (true, 0..=2) => 0xffb129,
            (true, 3..=6) => 0xda4c15,
            (true, 7..=10) => 0x81311e,
            (true, _) => 0x492327,
            (false, 0..=2) => 0xffcf45,
            (false, 3..=6) => 0xff9920,
            (false, 7..=15) => 0xf67414,
            (false, _) if index % 3 == 0 => 0xde4814,
            (false, _) => 0xeb5914,
        };
        tone(rgb(color), grain(u, v, 8) + grain(index, 1, 4))
    })
}

/// 萤石使用琥珀色晶壳和明亮的奶黄色晶心，菌光体则在暖色组织上分布橘红斑块。
fn crystals(fungus: bool) -> Face {
    face(|u, v| {
        let (i, gap) = cell(u + 6, v + 11);
        let color = match (fungus, gap) {
            (true, 0..=4) => 0xe47540,
            (true, 5..=12) => 0xfba158,
            (true, _) => 0xffce88,
            (false, 0..=2) => 0x925627,
            (false, 3..=6) => 0xda8739,
            (false, 7..=12) => 0xf5b954,
            (false, _) if i % 3 == 0 => 0xffdb81,
            (false, _) => 0xffedaa,
        };
        tone(rgb(color), grain(i, 2, 5) + grain(u, v, 2))
    })
}

/// 发光方块输出不透明原色，只用 Kind::Glow 提示渲染器决定发光方式。
pub(super) fn glow(path: &str) -> Texture {
    let pixels = match path {
        "lava" | "flowing_lava" | "magma_block" => lava(path == "magma_block"),
        "glowstone" | "shroomlight" => crystals(path == "shroomlight"),
        _ => {
            let (rim, core) = match path {
                "verdant_froglight" => (0x91b58e, 0xe2ffce),
                "ochre_froglight" => (0xc19859, 0xffebb0),
                "pearlescent_froglight" => (0xc895b9, 0xffe7f6),
                _ => (0x529283, 0xe6fff8),
            };
            face(|u, v| {
                let t = match edge(u, v) {
                    0 => 0.,
                    1 => 0.36,
                    2 => 0.81,
                    _ => 1.,
                };
                let panes = rgb(rim).lerp_to_gamma(rgb(core), t);
                tone(panes, grain(u / 3, v / 3, 2) + grain(u, v, 4) / 2)
            })
        }
    };
    uniform(Kind::Glow, pixels)
}
