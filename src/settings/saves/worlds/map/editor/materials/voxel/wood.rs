//! 木材和树冠。横截面、竖向树皮、横向木板使用各自的纹理方向，底面不额外压暗。
use super::*;

/// 四层木板的端缝依次错开。每一层保留连续的横向纤维，木节打断纤维但不截断板缝。
pub(super) fn planks(base: Color32) -> Face {
    face(|u, v| {
        let row = v / 4;
        let x = (u + [2, 10, 6, 13][row]) % 16;
        let roughness = grain(u, v, 1);
        let board = [-4, 5, 1, -2][row];
        let depth = match (x, v % 4) {
            (_, 3) => -46,
            (0, _) => -36,
            (1..=6 | 11..=15, 0) => 16,
            (8..=9, 1) if row == 0 || row == 3 => -28,
            (7..=10, 2) if row == 0 || row == 3 => 10,
            (2..=5, 2) | (11..=13, 1) => -15,
            _ => grain(x / 5, row, 2),
        };
        tone(base, depth + board + roughness / 2)
    })
}

/// 树皮与心材的配色分开。金合欢的灰皮、白桦的白皮和樱花的暗紫树皮不会被端面颜色覆盖。
fn timber(species: &str) -> Option<(Color32, Color32)> {
    let (bark, core) = match species {
        "oak" => (0x705336, 0xb18b54),
        "dark_oak" => (0x45301e, 0x664529),
        "spruce" => (0x503a29, 0x896742),
        "birch" => (0xdcd9c9, 0xd5c28c),
        "jungle" => (0x6e633d, 0xb4835e),
        "acacia" => (0x71695e, 0xba6039),
        "mangrove" => (0x57463d, 0x913f39),
        "cherry" => (0x503342, 0xdda89d),
        "pale_oak" => (0x635e5a, 0xd6cfc0),
        "crimson" => (0x552338, 0x863c5b),
        "warped" => (0x235453, 0x36817b),
        "bamboo" => (0x8b9d47, 0xc9b45e),
        _ => return None,
    };
    Some((rgb(bark), rgb(core)))
}

/// 端面画近方形的年轮。用两条坐标轴中的较大值确定主半径，在角上逐渐圆过渡。
fn rings(bark: Color32, core: Color32, stripped: bool) -> Face {
    face(|u, v| {
        let fine = grain(u, v, 2);
        if edge(u, v) == 0 && !stripped {
            return tone(bark, fine * 2);
        }
        let dx = (2 * u).abs_diff(15);
        let dy = (2 * v).abs_diff(15);
        let radius = dx.max(dy) + dx.min(dy) / 3;
        let shade = match (u, v) {
            // 两道细小的放射状裂口只出现在外层，不截断髓芯。
            (2..=4, 10) | (5, 9) | (11, 2..=3) => -32,
            _ => match radius {
                0..=2 => -28,
                4..=5 | 9..=10 | 14 => -23,
                6 | 11 | 15 => 15,
                _ => 3,
            },
        };
        tone(core, shade + fine)
    })
}

/// 纵向纤维在上下边界用同一组偏移。树干叠高以后树皮仍连续，树结只占局部区域。
fn bark(species: &str, base: Color32, stripped: bool) -> Face {
    let birch = !stripped && species == "birch";
    let cherry = !stripped && species == "cherry";
    let fungus = !stripped && matches!(species, "crimson" | "warped");
    face(|u, v| {
        let x = (u + [0, 0, 1, 1, 0, 0, 0, 0][v / 2]) % 16;
        let fine = grain(u, v, 5);
        let stripe = [
            -30, 5, 16, -7, -18, 12, 8, -24, -5, 11, 18, 2, -28, 9, 12, -4,
        ][x];
        let fiber = grain(u, v / 5, 4);
        if stripped {
            return tone(base, stripe / 3 + fiber + fine / 2);
        }
        if birch || cherry {
            // 白桦有深色横裂，樱花则有浅红色皮孔。两者都弱化普通树干的竖沟。
            let scar = matches!(
                (u, v),
                (1..=4, 2)
                    | (4..=5, 3)
                    | (10..=14, 5)
                    | (9..=11, 6)
                    | (3..=7, 9)
                    | (2..=3, 10)
                    | (0..=1, 13)
                    | (13..=15, 13)
                    | (7..=8, 15)
            );
            if scar {
                return tone(if birch { rgb(0x504b45) } else { rgb(0x965f69) }, fine);
            }
            return tone(base, stripe / 4 + fiber + fine);
        }
        if fungus && matches!(x, 2 | 7 | 12) && fiber > -4 {
            return tone(
                if species == "warped" {
                    rgb(0x24a89e)
                } else {
                    rgb(0xb83e52)
                },
                fine,
            );
        }
        let knot = u.abs_diff(9) * 2 + v.abs_diff(11);
        let shade = match knot {
            0..=1 => -32,
            2..=3 => 16,
            _ => stripe + fiber * 2,
        };
        tone(base, shade + fine)
    })
}

/// 竹块的截面由多根竹管组成，侧面以粗细不同的竹节贯穿整块。
fn bamboo(stripped: bool) -> Texture {
    let base = if stripped {
        rgb(0xd1bb67)
    } else {
        rgb(0x879845)
    };
    let cap = face(|u, v| {
        let shift = match (u % 4, v % 4) {
            (0, _) | (_, 0) => -25,
            (2, 2) => -38,
            _ => 22,
        };
        tone(base, shift + grain(u, v, 2))
    });
    let side = face(|u, v| {
        let joint = (v + [2, 9, 4, 11][u / 4]) % 16;
        let shift = match (u % 4, joint) {
            (0, _) | (_, 0) => -25,
            (1, _) | (_, 1) => 19,
            _ => 0,
        };
        tone(base, shift + grain(u, v, 5))
    });
    layered(cap, side, cap)
}

/// 用一簇簇叶片覆盖暗色枝间，最后再剪去约八个百分点的空隙。透明处不留半透明黑边。
fn leaves(species: &str, base: Color32) -> Texture {
    let mut pixels = face(|u, v| {
        let group = grain((u + v / 4) / 3, v / 3, 6);
        tone(base, -17 + 2 * group + grain(u, v, 2))
    });
    // 每簇的叶脉和叶尖沿同一方向排列。云杉使用较窄的下垂针叶，其他树种有宽叶片。
    for row in 0..5usize {
        for col in 0..4usize {
            let x = (4 * col + [1, 3, 0, 2, 3][row]) % 16;
            let y = (3 * row + (col + row) % 2) % 16;
            let tint = grain(col, row, 2) * 2;
            let mut dot = |dx: usize, dy: usize, shade: i32| {
                let i = ((y + dy) % 16) * 16 + (x + dx) % 16;
                pixels[i] = tone(base, shade + tint);
            };
            dot(1, 0, 24);
            dot(1, 1, 12);
            dot(2, 1, 20);
            dot(2, 2, 4);
            if species == "spruce" {
                dot(0, 2, 7);
                dot(2, 3, 3);
            } else {
                dot(0, 0, 8);
                dot(0, 1, 0);
                dot(3, 2, 16);
                dot(3, 1, 10);
            }
        }
    }
    if matches!(species, "flowering_azalea" | "cherry") {
        let petals = if species == "cherry" {
            rgb(0xffd3dc)
        } else {
            rgb(0xf299c4)
        };
        for (x, y) in [(2usize, 2usize), (10, 4), (6, 10), (12, 13)] {
            let i = y * 16 + x;
            pixels[i] = petals;
            pixels[i + 1] = tone(petals, -17);
            pixels[i + 16] = tone(petals, -31);
        }
    }
    for (x, y) in [
        (5usize, 0usize),
        (12, 1),
        (13, 1),
        (0, 3),
        (7, 3),
        (6, 4),
        (14, 5),
        (3, 6),
        (4, 6),
        (10, 7),
        (1, 8),
        (13, 9),
        (8, 10),
        (9, 10),
        (4, 11),
        (15, 12),
        (2, 13),
        (7, 14),
        (10, 14),
        (14, 15),
    ] {
        pixels[y * 16 + x] = Color32::TRANSPARENT;
    }
    uniform(Kind::Leaves, pixels)
}

/// 只给明确的树种套用树冠镂空或原木截面，不能凭一个后缀让未知实心方块变透明。
pub(super) fn tree(path: &str, id: &str) -> Option<Texture> {
    if let Some(species) = path.strip_suffix("_leaves") {
        let base = match species {
            "oak" | "birch" | "spruce" | "dark_oak" | "jungle" | "cherry" | "pale_oak" => {
                terrain::paint(id)
            }
            "mangrove" => rgb(0x477444),
            "acacia" => rgb(0x829247),
            "azalea" | "flowering_azalea" => rgb(0x639845),
            _ => return None,
        };
        return Some(leaves(species, base));
    }
    if matches!(path, "bamboo_block" | "stripped_bamboo_block") {
        return Some(bamboo(path == "stripped_bamboo_block"));
    }

    // 原木默认竖放，木头和菌核六面都是树皮。仅给明确标为去皮的名称移除外圈硬皮。
    let stripped = path.starts_with("stripped_");
    let path = path.strip_prefix("stripped_").unwrap_or(path);
    let (species, shape) = path.rsplit_once('_')?;
    let (outer, inner) = timber(species)?;
    match shape {
        "log" | "stem" | "wood" | "hyphae" => {
            let side = bark(species, if stripped { inner } else { outer }, stripped);
            if matches!(shape, "wood" | "hyphae") {
                Some(solid(side))
            } else {
                let cap = rings(outer, inner, stripped);
                Some(layered(cap, side, cap))
            }
        }
        "planks" | "stairs" | "slab" | "fence" | "trapdoor" | "door" => Some(solid(planks(inner))),
        _ => None,
    }
}
