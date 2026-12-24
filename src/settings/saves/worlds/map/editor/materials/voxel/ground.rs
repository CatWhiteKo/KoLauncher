//! 自然地表和岩层。先画能在远处辨认的主纹，再加少量细粒，避免整片地面发花。
use super::super::color;
use super::*;

/// 同一层土团共享色相，少量灰褐石屑打破均匀的色块。砂土多露出几粒较大的碎石。
pub(super) fn dirt(base: Color32, coarse: bool) -> Face {
    face(|u, v| {
        let lump = grain((u + v / 3) % 16 / 2, v / 2, 3);
        let sand = grain(u, v, 7);
        match (u, v) {
            (2..=3, 4) | (3, 5) | (11..=12, 1) | (8..=9, 12) | (14, 9) => {
                tone(rgb(0x998779), sand * 2)
            }
            (7..=9, 3) | (8, 2) | (4..=5, 10) | (13, 14..=15) if coarse => {
                tone(rgb(0xafa193), lump + sand)
            }
            (1..=2, 13) | (10..=12, 8) | (5..=6, 6) => tone(base, -28 + sand),
            _ => tone(base, 2 * lump + 2 * sand),
        }
    })
}

/// 交叠的两三片小叶形成草簇，亮叶尖和深叶窝靠在一起；顶面没有整块的外描边。
fn meadow(base: Color32) -> Face {
    let mut pixels = face(|u, v| {
        let tuft = grain((u + v / 4) % 16 / 3, v / 2, 2);
        tone(base, 2 * tuft + grain(u, v, 1))
    });
    // 用局部坐标绕回相邻格，让跨过边界的叶尖和下一个方块接上。
    for (u, v) in [
        (0usize, 1usize),
        (7, 0),
        (12, 4),
        (4, 6),
        (15, 9),
        (8, 11),
        (2, 14),
        (12, 15),
    ] {
        let i = |x: usize, y: usize| ((v + y) % 16) * 16 + (u + x) % 16;
        pixels[i(0, 1)] = tone(base, -26);
        pixels[i(1, 1)] = tone(base, -17);
        pixels[i(2, 0)] = tone(base, 24);
        pixels[i(0, 0)] = tone(base, 12);
    }
    pixels
}

/// 草皮、菌丝和下界菌岩都从顶面向侧边垂落。底面与裸露的土或岩石共用同一份纹理。
pub(super) fn turf(base: Color32, path: &str) -> Texture {
    let nether = matches!(path, "crimson_nylium" | "warped_nylium");
    let bottom = if nether {
        rock(color("minecraft:netherrack"), Pattern::Nether)
    } else {
        dirt(color("minecraft:dirt"), false)
    };
    let mut top = meadow(base);
    // 耕地画平行垄沟，土径磨平，灰化土可见细碎枯叶；菌丝上保留分叉的浅色丝线。
    match path {
        "farmland" => {
            top = face(|u, v| {
                let ridge = [-22, 5, 13, 0][u % 4];
                tone(base, ridge + grain(u, v, 1) * 2)
            })
        }
        "dirt_path" => top = sand(base),
        "podzol" => {
            for (u, v) in [(1usize, 4usize), (5, 12), (7, 1), (9, 7), (12, 10)] {
                for (dx, dy) in [(0usize, 1usize), (1, 0), (2, 0)] {
                    top[(v + dy) * 16 + u + dx] = rgb(0xae6935);
                }
            }
        }
        "mycelium" | "crimson_nylium" | "warped_nylium" => {
            for v in 0..16 {
                let u = [2, 3, 3, 4, 4, 5, 6, 5, 5, 4, 4, 3, 3, 2, 1, 1][v];
                top[v * 16 + u] = tone(base, 35);
                top[v * 16 + (u + 7 + v / 4) % 16] = tone(base, -32);
            }
        }
        _ => {}
    }
    let side = face(|u, v| {
        let depth = match path {
            "farmland" | "dirt_path" => 2,
            _ => [4, 4, 5, 3, 3, 4, 6, 5, 4, 4, 3, 4, 5, 5, 3, 4][u],
        };
        let i = v * 16 + u;
        if v < depth {
            // 只在草沿最后一行压低局部颜色，不给整个侧面乘光照系数。
            if v + 1 == depth {
                tone(top[i], -16)
            } else {
                top[i]
            }
        } else if v == depth {
            tone(bottom[i], -20)
        } else {
            bottom[i]
        }
    });
    layered(top, side, bottom)
}

/// 松散的沙面以细短的风纹为主，不画石块的硬轮廓。
pub(super) fn sand(base: Color32) -> Face {
    face(|u, v| {
        let drift = (v + [0, 0, 1, 2, 2, 1, 0, 0][u / 2]) % 8;
        let grains = grain(u, v, 5);
        let ridge = match (drift, u) {
            (1, 2..=8) | (5, 10..=13) => 10,
            (2, 3..=7) | (6, 10..=12) => -10,
            _ if grains == -8 => -13,
            _ => 0,
        };
        tone(base, ridge + grains)
    })
}

/// 砂岩端面是被压实的细沙，侧壁保留沉积带。切制版本把天然起伏换成平直的切槽。
pub(super) fn sandstone(base: Color32, cut: bool) -> Texture {
    let cap = sand(base);
    let side = face(|u, v| {
        let strata = if cut {
            match v {
                0 | 13 => 14,
                2 | 15 => -23,
                _ => grain(u / 4, v / 2, 7),
            }
        } else {
            let drift = [0, 1, 1, 0, 0, 1, 2, 2, 1, 1, 0, 0, 0, 1, 1, 0][u];
            match v {
                0..=1 | 14 => 13,
                2 | 15 => -22,
                _ if v == 6 + drift || v == 12 - drift => -17,
                _ if v == 5 + drift => 10,
                _ => grain(u / 3, v / 2, 8),
            }
        };
        tone(base, strata + grain(u, v, 3))
    });
    layered(cap, side, cap)
}

/// 雪不是纯白色，宽而浅的蓝灰雪窝之间散落少量白色晶点，避免阳光照射后整面过曝。
pub(super) fn snow(base: Color32) -> Face {
    face(|u, v| {
        let d = (distance(u, 3) + 2 * distance(v, 4)).min(distance(u, 11) + 2 * distance(v, 11));
        // 让雪窝的中心偏向冰蓝，保留浅色环境中也能看见的层次，散在的结晶仍接近雪白。
        let valley = match d {
            0..=1 => 0.72,
            2..=3 => 0.47,
            4..=5 => 0.19,
            _ => 0.05,
        };
        let shade = base.lerp_to_gamma(rgb(0xa7cde9), valley);
        if matches!((u, v), (8, 2) | (2, 11) | (11, 3) | (14, 8)) {
            Color32::WHITE
        } else {
            tone(shade, grain(u, v, 4) / 2)
        }
    })
}

/// 横向错开的岩片分出层理，微小的色差让大面积墙体不出现强烈的重复格线。
pub(super) fn stone(base: Color32) -> Face {
    face(|u, v| {
        let x = (u + [0, 5, 13, 7, 2, 11, 6, 1][v / 2]) % 16;
        let band = grain(x / 4, v / 2, 5);
        let seam = match (u, v) {
            (1..=4, 4) | (5..=6, 3) | (8..=11, 11) | (12..=14, 12) => -12,
            (2..=4, 5) | (10..=11, 12) => 9,
            _ => 0,
        };
        tone(base, band + grain(u, v, 2) + seam)
    })
}

/// 花岗岩、闪长岩和安山岩中的深色云母与浅色晶体成组出现，和普通石头的层纹分开。
pub(super) fn granite(base: Color32) -> Face {
    face(|u, v| {
        let crystal = grain((u + v / 2) / 2, v / 2, 4);
        let mica = grain(u, v, 7);
        let shift = match mica {
            -8..=-7 => -35,
            6..=7 => 30,
            _ => mica * 2,
        };
        tone(base, 2 * crystal + shift)
    })
}

/// 接缝中的青苔沿着几处潮湿斑块扩散，不把整个表面染成单色。
pub(super) fn moss(color: Color32, u: usize, v: usize) -> Color32 {
    let patch = (distance(u, 4) + distance(v, 13)).min(distance(u, 12) + distance(v, 5));
    let growth = grain(u, v, 1);
    if patch as i32 * 3 + growth < 14 {
        color.lerp_to_gamma(tone(rgb(0x548031), growth * 3), 0.66)
    } else {
        color
    }
}

/// 圆石每个石芯独立着色，细缝分开石块，紧贴石缝的一圈保留较亮的磨损面。
pub(super) fn cobble(base: Color32, mossy: bool) -> Face {
    face(|u, v| {
        let (i, gap) = cell(u, v);
        let shade = match gap {
            0..=2 => -44,
            3..=5 => 15,
            _ => 2 * grain(i, 1, 3),
        };
        let color = tone(base, shade + grain(u, v, 1));
        if mossy { moss(color, u, v) } else { color }
    })
}

/// 把下界的孔隙、黑曜石的紫色断口、末地石的浅色小坑和海晶石的青蓝晶簇分开处理。
pub(super) fn rock(base: Color32, pattern: Pattern) -> Face {
    face(|u, v| {
        // 水平偏移在上下边界归零，两块拼接后晶簇的轮廓仍然连续。
        let (index, gap) = cell(u + [0, 0, 1, 2, 2, 1, 1, 0][v / 2], v);
        let fine = grain(u, v, 2);
        let patch = grain(index, 2, 6);
        match pattern {
            Pattern::Obsidian => {
                let vein = gap <= 3 && (index == 3 || index == 6 || index == 10);
                tone(if vein { rgb(0x614a89) } else { base }, patch + fine)
            }
            Pattern::EndStone => {
                let pit = matches!(
                    (u, v),
                    (3..=4, 2) | (4, 3) | (11..=13, 7) | (12, 8) | (1, 9) | (6..=7, 13) | (14, 14)
                );
                tone(base, if pit { -34 + fine } else { patch + fine })
            }
            Pattern::Prismarine => {
                let hue = if index % 3 == 0 { rgb(0x477b95) } else { base };
                tone(hue, if gap < 3 { -18 } else { patch * 2 } + fine)
            }
            _ => {
                let pore = if gap < 4 { -24 } else { 5 };
                tone(base, pore + patch * 3 + fine * 2)
            }
        }
    })
}

/// 先画底岩，再嵌入几组带浅色断口和深色包边的矿脉，保留大部分原岩，避免和储存块混淆。
pub(super) fn ore(mineral: Color32, nether: bool, deep: bool) -> Face {
    let mut pixels = if nether {
        rock(color("minecraft:netherrack"), Pattern::Nether)
    } else {
        stone(if deep { rgb(0x4a4b52) } else { rgb(0x808084) })
    };
    // 每组的首行和末行各收窄一格，零散的小晶粒则接在矿脉旁边。
    for (u, v, w) in [
        (2usize, 2usize, 3usize),
        (10, 3, 4),
        (6, 7, 3),
        (2, 12, 2),
        (11, 11, 3),
    ] {
        for y in 0..3 {
            for x in 0..w {
                if (x == 0 && y == 0) || (x + 1 == w && y == 2) {
                    continue;
                }
                let shift = match (x, y) {
                    (1, 0) => 43,
                    (_, 2) => -28,
                    _ => 2 * grain(x + u, y + v, 3),
                };
                pixels[(v + y) * 16 + u + x] = tone(mineral, shift);
            }
        }
    }
    for (u, v) in [(6usize, 1usize), (9, 5), (4, 9), (14, 10), (8, 14)] {
        pixels[v * 16 + u] = tone(mineral, -12);
    }
    pixels
}

/// 构造天然生成、但不在写入目录中的岩石和地表。无法识别的路径交还给后续材质分派。
pub(super) fn extra(path: &str, id: &str) -> Option<Texture> {
    // 深层矿石直接借用目录里的晶体色，只有铜矿和红石矿缺少可写母材，需要单独提供原色。
    let deep = path.starts_with("deepslate_");
    let mineral = match path.strip_prefix("deepslate_").unwrap_or(path) {
        "coal_ore" => Some(color("minecraft:coal_ore")),
        "iron_ore" => Some(color("minecraft:iron_ore")),
        "gold_ore" => Some(color("minecraft:gold_ore")),
        "lapis_ore" => Some(color("minecraft:lapis_ore")),
        "diamond_ore" => Some(color("minecraft:diamond_ore")),
        "emerald_ore" => Some(color("minecraft:emerald_ore")),
        "copper_ore" => Some(rgb(0xc5815a)),
        "redstone_ore" => Some(rgb(0xd13128)),
        _ => None,
    };
    if let Some(crystal) = mineral {
        let mut pixels = ore(crystal, false, deep);
        // 铜矿石常夹有蓝绿色氧化部分，和颜色相近的铁矿石形成区别。
        if path.ends_with("copper_ore") {
            for (u, v) in [(3usize, 3usize), (11, 4), (7, 7), (6, 8), (12, 11), (2, 13)] {
                pixels[v * 16 + u] = rgb(0x57ac91);
            }
        }
        return Some(solid(pixels));
    }
    let base = terrain::paint(id);
    Some(match path {
        "dirt_path" | "farmland" | "podzol" | "mycelium" => turf(base, path),
        "crimson_nylium" => turf(rgb(0x9d303e), path),
        "warped_nylium" => turf(rgb(0x278d84), path),
        "moss_block" | "moss_carpet" => solid(meadow(base)),
        "pale_moss_block" | "pale_moss_carpet" => solid(meadow(rgb(0x909584))),
        "rooted_dirt" | "mud" | "muddy_mangrove_roots" | "soul_soil" => solid(dirt(base, false)),
        "pumpkin" | "carved_pumpkin" | "hay_block" | "cactus" => crop(path, base),
        "melon" => crop(path, rgb(0x8ba13f)),
        "gravel" | "tuff" | "calcite" => solid(granite(base)),
        "dripstone_block" => solid(granite(rgb(0x906f60))),
        "deepslate" | "basalt" | "polished_basalt" => {
            // 深板岩断面横向分层，玄武岩的柱状节理沿高度方向延伸。
            let cap = cobble(base, false);
            let side = face(|u, v| {
                let (x, y) = if path == "deepslate" { (u, v) } else { (v, u) };
                let band = grain(x / 5, y / 2, 1) * 2;
                tone(
                    base,
                    band + grain(x, y, 4) - if y % 4 == 3 { 12 } else { 0 },
                )
            });
            layered(cap, side, cap)
        }
        "cobbled_deepslate" | "blackstone" => solid(cobble(base, false)),
        "bedrock" => solid(face(|u, v| {
            let (i, gap) = cell(u + v / 2, v);
            let band = if gap < 4 { -44 } else { 6 * grain(i, 0, 5) };
            tone(rgb(0x626064), band + 2 * grain(u, v, 3))
        })),
        "soul_sand" => solid(face(|u, v| {
            let (_, gap) = cell(u, v);
            let depth = match gap {
                0..=3 => 13,
                4..=10 => 2,
                _ => -24,
            };
            tone(base, depth + 2 * grain(u, v, 1))
        })),
        "nether_gold_ore" => solid(ore(color("minecraft:gold_ore"), true, false)),
        "crying_obsidian" => solid(rock(rgb(0x473060), Pattern::Obsidian)),
        "nether_wart_block" => solid(rock(rgb(0x8c2029), Pattern::Nether)),
        "warped_wart_block" => solid(rock(rgb(0x237878), Pattern::Nether)),
        "ancient_debris" => {
            let end = face(|u, v| {
                let ring = [15, -24, 1, 21, -20, 10, 18, -18][edge(u, v)];
                tone(rgb(0x7d5749), ring + grain(u, v, 1))
            });
            layered(end, stone(rgb(0x6f4b41)), end)
        }
        _ => return None,
    })
}

/// 农田里常见的整块作物。瓜皮与仙人掌沿高度生长，顶部围绕蒂或髓心展开；干草捆另画两道束带。
fn crop(path: &str, base: Color32) -> Texture {
    let cactus = path == "cactus";
    let hay = path == "hay_block";
    let mut top = face(|u, v| {
        let fine = grain(u, v, 4);
        if hay {
            return tone(base, fine + 2 * grain(u / 2, v / 2, 5));
        }
        if cactus {
            return match edge(u, v) {
                0 => tone(base, -22 + fine),
                1 | 2 => tone(base, 16 + fine),
                _ => tone(rgb(0x9cb852), fine),
            };
        }
        // 瓜皮的纵棱在端部收拢。用到两条对角线的距离控制薄薄的分瓣纹。
        let rib = u.abs_diff(v).min(u.abs_diff(15 - v));
        tone(base, fine + if rib == 0 { -17 } else { 4 })
    });
    let bottom = top;
    if !cactus && !hay {
        for (x, y) in [(7usize, 6usize), (7, 7), (8, 7), (7, 8), (8, 8), (9, 8)] {
            top[y * 16 + x] = tone(rgb(0x73612d), grain(x, y, 2) * 2);
        }
    }
    let side = face(|u, v| {
        let fine = grain(u, v, 3);
        if hay {
            return match v {
                3 | 12 => tone(rgb(0x99402c), fine),
                4 | 13 => tone(rgb(0xb94d30), fine),
                _ => tone(base, 2 * grain(u, v / 7, 2) + fine),
            };
        }
        if cactus
            && matches!(
                (u, v),
                (2, 3) | (7, 6) | (13, 1) | (4, 12) | (11, 10) | (14, 14)
            )
        {
            return rgb(0xc5d191);
        }
        let x = if path == "melon" {
            u + [0, 1, 1, 0][v / 4]
        } else {
            u
        };
        let ridge = [-22, -5, 11, 6][x % 4];
        tone(base, ridge + grain(x, v / 5, 1) + fine)
    });
    layered(top, side, bottom)
}
