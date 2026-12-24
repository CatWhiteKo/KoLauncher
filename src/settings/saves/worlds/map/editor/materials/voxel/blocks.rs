//! 人工材料。所有砌缝、针脚、切面都直接在 16 格上排布，拼接相邻方块时不重复绘制边线。
use super::*;

/// 同一色卡下用纹路分辨材料。混凝土是低反差哑光面，陶瓦有宽色带，羊毛用交错的短绒。
pub(super) fn fabric(base: Color32, pattern: Pattern) -> Face {
    face(|u, v| {
        let fine = grain(u, v, 3);
        let variation = match pattern {
            Pattern::Wool => {
                // 两行一组，隔组横移半针，形成相互咬合的小弧。浅色羊毛保留线圈底部的暗部。
                let x = (u + 2 * (v / 2)) % 4;
                let yarn = match (x, v % 2) {
                    (0 | 1, 0) => 16,
                    (1 | 2, 1) => -19,
                    _ => 0,
                };
                yarn + grain(u / 2, v / 2, 1) + fine
            }
            Pattern::Terracotta => {
                let band = [0, 1, 1, 2, 1, 1, 0, 0][u / 2];
                grain((u + 3) % 16 / 4, (v + band) % 16 / 4, 6) + fine / 2
            }
            _ => {
                let cast = grain(u / 3, (v + u / 4) / 3, 2);
                fine / 2 + cast / 2
            }
        };
        tone(base, variation)
    })
}

/// 错缝砌筑。红砖用窄浅灰砖缝，下界砖用暗红缝，石砖的高度是普通砖的两倍。
pub(super) fn bricks(base: Color32, pattern: Pattern, clay: bool) -> Face {
    let (width, height) = if matches!(pattern, Pattern::Bricks) {
        (8, 4)
    } else {
        (16, 8)
    };
    face(|u, v| {
        let course = v / height;
        let x = (u + (course % 2) * (width / 2) + 2) % 16;
        let fine = grain(u, v, 4);
        let joint = x % width == 0 || v % height == height - 1;
        let pixel = if joint && clay {
            tone(rgb(0xc2ad96), fine)
        } else if joint {
            tone(base, fine - 36)
        } else {
            let piece = 2 * grain(x / width, course, 7);
            let lip = if v % height == 0 { 13 } else { -2 };
            tone(base, piece + lip + fine)
        };
        // 裂纹从凹缝处分叉，不在每个砖块上重复一条贯穿整面的对角线。
        match pattern {
            Pattern::MossyBricks => ground::moss(pixel, u, v),
            Pattern::CrackedBricks
                if matches!(
                    (u, v),
                    (5, 0..=1)
                        | (6, 2..=3)
                        | (7, 4)
                        | (6, 5..=6)
                        | (8..=9, 3)
                        | (10, 8..=10)
                        | (9, 11)
                        | (8, 12..=13)
                        | (7, 14)
                ) =>
            {
                tone(pixel, -44)
            }
            _ => pixel,
        }
    })
}

/// 区分磨制石板、几何雕纹、四块拼花和珠宝切面。用局部材质反差表示镶边，不改变面的整体亮度。
pub(super) fn cut(base: Color32, pattern: Pattern, lapis: bool) -> Face {
    face(|u, v| {
        let rim = edge(u, v);
        let fine = grain(u, v, 3);
        let high = u == rim || v == rim;
        let depth = match pattern {
            Pattern::Chiseled => {
                let step = u.min(15 - u) + v.min(15 - v);
                match rim {
                    0 | 3 | 6 => -35,
                    1 | 4 => 15,
                    2 if step == 6 || step == 7 => -24,
                    _ => fine,
                }
            }
            Pattern::Tiles => match (u % 8, v % 8) {
                (7, _) | (_, 7) => -33,
                (0, _) | (_, 0) => 19,
                _ => fine + grain(u / 3, v / 3, 1),
            },
            Pattern::Polished if lapis => {
                if matches!((u, v), (4..=5, 3) | (11, 9) | (7, 13)) {
                    return rgb(0xa99659);
                }
                fine + 2 * grain(u / 3, v / 2, 2)
            }
            Pattern::Polished => match rim {
                0 if high => 14,
                0 => -23,
                _ => fine / 2 + grain(u / 4, v / 3, 1),
            },
            // 宝石在同一金属边框内有不同的剖面，绿宝石呈菱形，钻石保留双折边和斜向反光。
            _ if rim == 0 => {
                if high {
                    26
                } else {
                    -48
                }
            }
            Pattern::Emerald => {
                let d = (u * 2).abs_diff(15) + (v * 2).abs_diff(15);
                match d {
                    0..=4 => 40,
                    6..=10 if v < 8 => 22,
                    6..=10 => -19,
                    12 => -46,
                    14 => 14,
                    _ => fine / 2,
                }
            }
            Pattern::Diamond if rim == 1 => {
                if high {
                    -29
                } else {
                    27
                }
            }
            Pattern::Diamond => match u + v {
                8..=10 | 19 => 41,
                11 | 18 => 18,
                23.. => -13,
                _ => -4,
            },
            _ => match u + v {
                5..=7 | 17 => 21,
                8..=11 | 18 => 9,
                20..=23 => -13,
                _ => fine / 3,
            },
        };
        // 亮部向接近白色的反射色靠拢，保留金、铁、钻石本身的饱和度差异。
        if matches!(
            pattern,
            Pattern::Metal | Pattern::Diamond | Pattern::Emerald
        ) && depth > 0
        {
            base.lerp_to_gamma(Color32::WHITE, depth as f32 / 84.)
        } else {
            tone(base, depth)
        }
    })
}

/// 给存档中常见的墙、楼梯和半砖沿用母材。此处只选贴图，不推断台阶形状、朝向或含水状态。
pub(super) fn extra(path: &str) -> Option<Texture> {
    let material = ["_slab", "_stairs", "_wall"]
        .iter()
        .find_map(|suffix| path.strip_suffix(*suffix))
        .unwrap_or(path);
    if material != path {
        // 台阶和墙的 ID 有时采用单数，先对齐母材路径。只在预生成该 ID 时查一次目录。
        let parent = match material {
            "brick" => "bricks",
            "stone_brick" => "stone_bricks",
            "mossy_stone_brick" => "mossy_stone_bricks",
            "end_stone_brick" => "end_stone_bricks",
            "nether_brick" => "nether_bricks",
            "red_nether_brick" => "red_nether_bricks",
            "prismarine_brick" => "prismarine_bricks",
            "quartz" => "quartz_block",
            "purpur" => "purpur_block",
            _ => material,
        };
        if let Some(block) = catalog::choices().find(|block| {
            block.id.strip_prefix("minecraft:") == Some(parent)
                && !matches!(block.pattern, Pattern::Air | Pattern::Glass)
        }) {
            return Some(super::material(block));
        }
    }
    let (base, pattern) = match material {
        "cracked_nether_bricks" => (0x402329, Pattern::CrackedBricks),
        "quartz_bricks" => (0xe8e3da, Pattern::StoneBricks),
        "deepslate_bricks" | "deepslate_brick" => (0x494950, Pattern::StoneBricks),
        "cracked_deepslate_bricks" => (0x494950, Pattern::CrackedBricks),
        "deepslate_tiles" | "deepslate_tile" | "cracked_deepslate_tiles" => {
            (0x37373f, Pattern::Bricks)
        }
        "polished_blackstone_bricks" | "polished_blackstone_brick" => {
            (0x39363e, Pattern::StoneBricks)
        }
        "cracked_polished_blackstone_bricks" => (0x39363e, Pattern::CrackedBricks),
        "tuff_bricks" | "tuff_brick" => (0x676d61, Pattern::StoneBricks),
        "mud_bricks" | "mud_brick" => (0x956f52, Pattern::StoneBricks),
        "resin_bricks" | "resin_brick" => (0xc55f25, Pattern::Bricks),
        "chiseled_deepslate" | "chiseled_polished_blackstone" => (0x46454b, Pattern::Chiseled),
        "chiseled_sandstone" => (0xe1d198, Pattern::Chiseled),
        "chiseled_red_sandstone" => (0xbe6734, Pattern::Chiseled),
        "polished_deepslate" | "polished_blackstone" => (0x48494f, Pattern::Polished),
        "redstone_block" => (0xb5261e, Pattern::Metal),
        "netherite_block" => (0x49444b, Pattern::Metal),
        "amethyst_block" | "budding_amethyst" => (0x986bc8, Pattern::Diamond),
        "raw_iron_block" | "raw_gold_block" | "raw_copper_block" => {
            let color = match material {
                "raw_iron_block" => 0xd3aa91,
                "raw_gold_block" => 0xedb638,
                _ => 0xb57351,
            };
            return Some(solid(ground::cobble(rgb(color), false)));
        }
        _ => return copper(material),
    };
    let pixels = match pattern {
        Pattern::Bricks | Pattern::StoneBricks | Pattern::CrackedBricks | Pattern::MossyBricks => {
            bricks(rgb(base), pattern, false)
        }
        _ => cut(rgb(base), pattern, false),
    };
    Some(solid(pixels))
}

/// 铜块的锈蚀从边缝连成小片，切制铜保留四块拼花。涂蜡只影响游戏逻辑，不改变颜色。
fn copper(material: &str) -> Option<Texture> {
    let path = material.strip_prefix("waxed_").unwrap_or(material);
    let (base, oxide) = match path {
        "copper_block" | "cut_copper" => (0xc17550, 0),
        "exposed_copper" | "exposed_cut_copper" => (0xa67a61, 1),
        "weathered_copper" | "weathered_cut_copper" => (0x689a77, 2),
        "oxidized_copper" | "oxidized_cut_copper" => (0x4da492, 3),
        _ => return None,
    };
    let pattern = if path.ends_with("cut_copper") {
        Pattern::Tiles
    } else {
        Pattern::Metal
    };
    let mut pixels = cut(rgb(base), pattern, false);
    if oxide > 0 {
        for (i, pixel) in pixels.iter_mut().enumerate() {
            let u = i % 16;
            let v = i / 16;
            if grain(u / 3, v / 2, 3) + grain(u, v, 4) / 2 < 3 * oxide - 6 {
                *pixel = pixel.lerp_to_gamma(rgb(0x449782), 0.55);
            }
        }
    }
    Some(solid(pixels))
}
