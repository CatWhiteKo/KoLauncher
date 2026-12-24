//! 体素纹理入口。沿用材料库的基色和笔触，在 16 格上重新设计图案，不缩放带光照的图标。
//! 所有像素都由方块名和局部坐标决定，不访问世界、磁盘、图形上下文或全局随机数。

mod blocks;
mod ground;
mod optics;
mod plants;
mod wood;

use super::super::super::terrain;
use super::catalog::{self, Block, Pattern};
use super::icon::{grain, tone};
use super::{Kind, Texture};
use egui::Color32;

type Face = [Color32; 256];
const EMPTY: Face = [Color32::TRANSPARENT; 256];

/// 一次生成一个面。第一项是左上角，下一行从索引 16 开始，沿用渲染器的纹理坐标。
fn face(mut pixel: impl FnMut(usize, usize) -> Color32) -> Face {
    std::array::from_fn(|i| pixel(i % 16, i / 16))
}

/// 无方向性的材质只绘制一次，三个面使用完全相同的原色，交给渲染器计算朝向和亮度。
fn uniform(kind: Kind, pixels: Face) -> Texture {
    Texture {
        top: pixels,
        side: pixels,
        bottom: pixels,
        kind,
    }
}

fn solid(pixels: Face) -> Texture {
    uniform(Kind::Solid, pixels)
}

/// 对原木、草方块等需要端面的材料，分开提供表面、侧壁和底面。
fn layered(top: Face, side: Face, bottom: Face) -> Texture {
    Texture {
        top,
        side,
        bottom,
        kind: Kind::Solid,
    }
}

/// 色板按 RRGGBB 书写。半透明层只在完成调色后调用一次 gamma_multiply_u8。
const fn rgb(value: u32) -> Color32 {
    let [_, r, g, b] = value.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

/// 到最近边缘的像素距离，用来布置玻璃的细框、矿物块的切面和石板的倒角。
fn edge(u: usize, v: usize) -> usize {
    u.min(v).min(15 - u).min(15 - v)
}

/// 把纹理视为首尾相接的平面。相邻块取样同一条缝的两侧，不会在每个方块边界多出一圈轮廓。
fn distance(a: usize, b: usize) -> usize {
    let d = (a % 16).abs_diff(b % 16);
    d.min(16 - d)
}

/// 十三个错开的晶核构成不规则拼块。两个最近晶核的距离差越小，像素越靠近接缝。
/// 圆石、熔岩和萤石共用这套几何关系，各自决定接缝是凹槽、热流还是矿物外壳。
fn cell(u: usize, v: usize) -> (usize, usize) {
    const CENTERS: [(usize, usize); 13] = [
        (1, 1),
        (6, 2),
        (10, 0),
        (14, 3),
        (3, 5),
        (9, 6),
        (0, 9),
        (5, 10),
        (12, 9),
        (2, 13),
        (8, 13),
        (12, 14),
        (15, 12),
    ];
    let (mut nearest, mut second, mut index) = (usize::MAX, usize::MAX, 0);
    for (i, (x, y)) in CENTERS.into_iter().enumerate() {
        let dx = distance(u, x);
        let dy = distance(v, y);
        let d = dx * dx + dy * dy;
        if d < nearest {
            second = nearest;
            nearest = d;
            index = i;
        } else {
            second = second.min(d);
        }
    }
    (index, second - nearest)
}

/// 地形图允许向下穿透火把、玻璃等方块。未知 ID 的体素仍须可见，不能拿透明的地表色判空气。
fn fallback(id: &str) -> Texture {
    let base = terrain::paint(id);
    let base = if base.a() == 0 {
        catalog::UNKNOWN.color
    } else {
        base
    };
    solid(ground::stone(base))
}

/// 首先限定原版命名空间，再匹配路径。模组即使同名也只能借用地形颜色，不会穿透或自行发光。
pub(super) fn build(id: &str) -> Texture {
    let Some(path) = id.strip_prefix("minecraft:") else {
        return fallback(id);
    };
    if matches!(path, "air" | "cave_air" | "void_air") {
        return uniform(Kind::Air, EMPTY);
    }
    // 复用所有可写方块和仅供预览的沙子。下面补充的存档材质不会进入编辑器的写入白名单。
    if let Some(block) = catalog::material(id) {
        return material(block);
    }

    // 玻璃板只复用目录里确实存在的玻璃色号，不能把其他以 _pane 结尾的方块当成玻璃。
    if let Some(glass) = id.strip_suffix("_pane").and_then(catalog::material)
        && matches!(glass.pattern, Pattern::Glass)
    {
        return optics::glass(glass.color, glass.id != "minecraft:glass", false);
    }
    match path {
        "water" | "flowing_water" | "bubble_column" => optics::water(path == "bubble_column"),
        "lava"
        | "flowing_lava"
        | "magma_block"
        | "glowstone"
        | "sea_lantern"
        | "shroomlight"
        | "ochre_froglight"
        | "verdant_froglight"
        | "pearlescent_froglight" => optics::glow(path),
        "tinted_glass" => optics::glass(rgb(0x54475e), true, true),
        "ice" | "frosted_ice" => optics::ice(terrain::paint(id), true, path == "frosted_ice"),
        "snow" | "powder_snow" => solid(ground::snow(terrain::paint(id))),
        _ => {
            // 仅按 ID 分派一次，避免把字符串判断搬进射线的逐像素采样循环。
            if let Some(side) = plants::sprite(path) {
                return Texture {
                    top: EMPTY,
                    side,
                    bottom: EMPTY,
                    kind: Kind::Plant,
                };
            }
            if let Some(tree) = wood::tree(path, id) {
                return tree;
            }
            if let Some(extra) = ground::extra(path, id) {
                return extra;
            }
            blocks::extra(path).unwrap_or_else(|| fallback(id))
        }
    }
}

/// 逐一覆盖目录中的绘制样式。新增 2D 样式时，穷尽匹配会提醒同步补上体素画法。
fn material(block: &Block) -> Texture {
    use Pattern::*;
    let base = block.color;
    let pattern = block.pattern;
    match pattern {
        // 三种空气已在入口处理。保留通用回退，避免将来新增的未知样式被判为空气。
        Unlisted | Air | Voxel | Sprite => fallback(block.id),
        Grass => ground::turf(base, "grass_block"),
        Dirt | CoarseDirt => solid(ground::dirt(base, matches!(pattern, CoarseDirt))),
        Sand => solid(ground::sand(base)),
        Sandstone | CutSandstone => ground::sandstone(base, matches!(pattern, CutSandstone)),
        Stone => solid(ground::stone(base)),
        Granite => solid(ground::granite(base)),
        Cobble | MossyCobble => solid(ground::cobble(base, matches!(pattern, MossyCobble))),
        EndStone | Nether | Obsidian | Prismarine => solid(ground::rock(base, pattern)),
        Ore => solid(ground::ore(
            base,
            block.id == "minecraft:nether_quartz_ore",
            false,
        )),
        Planks => solid(wood::planks(base)),
        Glass => optics::glass(base, block.id != "minecraft:glass", false),
        Ice => optics::ice(base, false, false),
        Concrete if block.id == "minecraft:snow_block" => solid(ground::snow(base)),
        Concrete | Wool | Terracotta => solid(blocks::fabric(base, pattern)),
        Bricks | StoneBricks | MossyBricks | CrackedBricks => solid(blocks::bricks(
            base,
            pattern,
            block.id == "minecraft:bricks",
        )),
        Chiseled | Tiles | Polished | Metal | Diamond | Emerald => solid(blocks::cut(
            base,
            pattern,
            block.id == "minecraft:lapis_block",
        )),
    }
}
