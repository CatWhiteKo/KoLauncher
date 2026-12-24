//! 原创程序图标。选择器沿用 12×12 图案，选中卡的只读方块可以直接投影已有的 16×16 三维纹理。
//! 这里没有资源包、网络或文件依赖，尺寸变化只会缩放已经生成的图标。

use super::catalog::{Block, Pattern::*};
use crate::design;
use egui::*;

// 固定输出 96 像素，12 格的图案放大四倍，16 格的三维纹理放大三倍。
const N: usize = 12;
const SCALE: usize = 4;
const SIDE: usize = 2 * N * SCALE;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Face {
    Top,
    Left,
    Right,
}

/// 只占用传入矩形的内切正方形，不分配布局空间、不注册点击区。外部可以安全地把它画在按钮中。
pub(super) fn draw(ui: &Ui, area: Rect, block: &Block) {
    if !area.is_positive() || !ui.is_rect_visible(area) {
        return;
    }
    let painter = ui.painter_at(area);
    let width = area.width().min(area.height());
    let stroke = (width / 27.).clamp(1.1, 1.8);
    let size = width - 2. * stroke;
    if size < 2. {
        return;
    }

    // 六个外角沿顺时针排列。空心轮廓和实心纹理共用顶点，切换为空气时图标不会跳动。
    let square = design::centered(area.center(), size);
    let dx = size * 0.5;
    let dy = size * 0.25;
    let center = square.center();
    let corners = [
        center - vec2(0., dx),
        center + vec2(dx, -dy),
        center + vec2(dx, dy),
        center + vec2(0., dx),
        center + vec2(-dx, dy),
        center + vec2(-dx, -dy),
    ];
    if matches!(block.pattern, Air) {
        // 每条棱分别排等长虚线，拐角两端各留一段实线。只画可见三面，缩到 20 像素也不会糊成一团。
        let dashed = |a: Pos2, b: Pos2, ink: Color32| {
            let unit = a.distance(b) / if size < 30. { 1.62 } else { 2.62 };
            painter.extend(Shape::dashed_line(
                &[a, b],
                Stroke::new(stroke, ink),
                unit * 0.62,
                unit * 0.38,
            ));
        };
        for i in 0..6 {
            dashed(corners[i], corners[(i + 1) % 6], design::MUTED);
        }
        for i in [1, 3, 5] {
            dashed(center, corners[i], design::OUTLINE);
        }
        return;
    }

    // 主题只影响轮廓。深色煤块和浅色雪块都有对比边，切换主题无需重建任何材料纹理。
    if !matches!(block.pattern, Sprite) {
        painter.add(Shape::closed_line(
            corners.to_vec(),
            Stroke::new(stroke, design::MUTED.gamma_multiply(0.82)),
        ));
    }
    let texture = design::texture(ui.ctx(), block.artwork, || raster(block));
    painter.image(
        texture.id(),
        square,
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        Color32::WHITE,
    );
}

/// 仅在内置图标缓存未命中时生成一次，不把用户取样得到的任意字符串当成纹理键。
fn raster(block: &Block) -> ColorImage {
    if matches!(block.pattern, Voxel | Sprite) {
        let texture = super::texture(block.id);
        // 花草的顶底面为空。直接放大侧面剪影，保留透明像素，不把它贴到立方体上。
        if matches!(block.pattern, Sprite) {
            let mut image = ColorImage::filled([SIDE, SIDE], Color32::TRANSPARENT);
            for (i, pixel) in image.pixels.iter_mut().enumerate() {
                let u = (i % SIDE) * 16 / SIDE;
                let v = (i / SIDE) * 16 / SIDE;
                *pixel = texture.side[v * 16 + u];
            }
            return image;
        }
        // 原木的顶面直接取年轮，两侧取树皮。明暗仅加在图标上，不改渲染器的原始纹理。
        return project(16, |face, u, v| {
            let plane = if face == Face::Top {
                &texture.top
            } else {
                &texture.side
            };
            shade(face, plane[v * 16 + u])
        });
    }

    // 先算出 432 个纹理格的颜色，避免在输出图像的每个采样点重复生成木纹和矿石斑点。
    let mut faces = [[[Color32::TRANSPARENT; N]; N]; 3];
    for face in [Face::Top, Face::Left, Face::Right] {
        for (y, row) in faces[face as usize].iter_mut().enumerate() {
            for (x, texel) in row.iter_mut().enumerate() {
                *texel = paint(block, face, x, y);
            }
        }
    }

    project(N, |face, u, v| faces[face as usize][v][u])
}

/// 两种分辨率共用同一组投影边界。每个输出像素只写一次，半透明玻璃的棱也不会被反复混合。
fn project(n: usize, sample: impl Fn(Face, usize, usize) -> Color32) -> ColorImage {
    // 原点位于上顶点，横轴向右、纵轴向下。以像素中心采样，左右两半的覆盖范围完全对称。
    let n = n as f32;
    let scale = SIDE as f32 / (2. * n);
    let mut image = ColorImage::filled([SIDE, SIDE], Color32::TRANSPARENT);
    for (index, dest) in image.pixels.iter_mut().enumerate() {
        let x = ((index % SIDE) as f32 + 0.5) / scale - n;
        let y = ((index / SIDE) as f32 + 0.5) / scale;
        let slope = x.abs() * 0.5;
        let ridge = n - slope;
        if y < slope || y >= ridge + n {
            continue;
        }
        // 顶面沿两条斜轴展开，侧面从顶面下缘向下展开。相邻侧面在正中共用同一条竖棱。
        let (face, u, v) = if y < ridge {
            (Face::Top, y + x * 0.5, y - x * 0.5)
        } else if x < 0. {
            (Face::Left, x + n, y - ridge)
        } else {
            (Face::Right, x, y - ridge)
        };
        *dest = sample(face, u as usize, v as usize);
    }
    image
}

/// 按坐标生成固定的明暗差。图标用种子区分三个面，体素用它错开不同大小的颗粒，重绘时纹理不闪烁。
pub(super) fn grain(x: usize, y: usize, seed: usize) -> i32 {
    let n = 173 * x + 487 * y + 83 * seed + 17;
    let mixed = (n ^ (n >> 4)) * 137;
    ((mixed ^ (mixed >> 8)) & 15) as i32 - 8
}

/// 小幅加减明度保留材料的主色相，使用有符号中间值避免深色负溢出和浅色回绕。
pub(super) fn tone(base: Color32, delta: i32) -> Color32 {
    let channel = |v: u8| (i32::from(v) + delta).clamp(0, 255) as u8;
    Color32::from_rgb(channel(base.r()), channel(base.g()), channel(base.b()))
}

/// 每块圆石用一个字母标记，点表示凹缝。跨行比较相邻区域可以只在石头的上缘留下亮边。
const RUBBLE: [[u8; N]; N] = [
    *b"aaa.bbbb.ccc",
    *b"aaa.bbbb.ccc",
    *b"aa..bbb..ccc",
    *b"..dd...ee...",
    *b"dddd.eeeee.f",
    *b"dddd.eeeee.f",
    *b"...dd.eee.ff",
    *b"ggg...hh....",
    *b"gggg.hhhh.ii",
    *b"gggg.hhhh.ii",
    *b".ggg..hh.iii",
    *b"....jj......",
];

fn cobble(base: Color32, x: usize, y: usize, fine: i32) -> Color32 {
    let stone = RUBBLE[y][x];
    let above = RUBBLE[(y + N - 1) % N][x];
    let shade = if stone == b'.' {
        -47
    } else if stone != above {
        29
    } else {
        (i32::from(stone) % 5 - 2) * 7
    };
    tone(base, shade + fine)
}

/// 普通石材有横向层理，矿石在同一底岩上叠加成簇的晶粒。
fn rock(base: Color32, x: usize, y: usize, fine: i32) -> Color32 {
    let band = grain((x + y / 3) / 3, y / 2, 5);
    tone(base, 2 * band + fine)
}

fn ore(block: &Block, x: usize, y: usize, fine: i32) -> Color32 {
    // 偏移后的三簇矿脉各有一处亮点和一段背光边，远看也能区分纯矿物块与矿石。
    let crystal = matches!(
        (x, y),
        (1..=3, 2..=3)
            | (3..=4, 4)
            | (7..=9, 1..=2)
            | (8..=10, 3)
            | (5..=7, 7..=9)
            | (4, 8..=9)
            | (1..=2, 10)
            | (10, 6..=7)
    );
    if crystal {
        return tone(block.color, if y % 3 == 1 { 42 } else { 2 * fine });
    }
    let stone = if block.id == "minecraft:nether_quartz_ore" {
        Color32::from_rgb(121, 54, 51)
    } else {
        Color32::from_rgb(123, 123, 126)
    };
    rock(stone, x, y, fine)
}

/// 交错铺设木板，深色纵缝标出短边，横缝下方留一行浅色刨面，中间插入短木纹和木节。
fn planks(base: Color32, x: usize, y: usize, fine: i32) -> Color32 {
    let course = y / 4;
    let u = (x + [2, 8, 5][course]) % N;
    let depth = match (u, y % 4) {
        (_, 3) => -51,
        (0, _) => -38,
        (1..=4, 0) | (9..=11, 0) => 24,
        (6..=7, 1) | (3..=5, 2) => -21,
        _ => 3 * grain(u / 4, course, 3),
    };
    tone(base, depth + fine)
}

/// 红砖用浅灰砂浆，石砖用深色凹缝。两者的砌层高度和错缝距离都不同。
fn masonry(block: &Block, x: usize, y: usize, fine: i32) -> Color32 {
    let small = matches!(block.pattern, Bricks);
    let (w, h) = if small { (6, 3) } else { (8, 4) };
    let u = x + (y / h % 2) * (w / 2);
    let base = block.color;
    if u % w == 0 || y % h == h - 1 {
        return if block.id == "minecraft:bricks" {
            tone(Color32::from_rgb(200, 182, 159), fine)
        } else {
            tone(base, -39 + fine)
        };
    }
    // 裂纹沿着石砖阶梯状延伸，不改变砖缝的宽度和原本的砌筑方向。
    if matches!(block.pattern, CrackedBricks)
        && matches!(
            (x, y),
            (4, 0..=1) | (5, 2) | (6, 4..=5) | (5, 6) | (2, 8..=10)
        )
    {
        return tone(base, -54);
    }
    let highlight = if y % h == 0 { 13 } else { -3 };
    tone(base, 2 * grain(u / w, y / h, 1) + fine + highlight)
}

/// 玻璃的边缘比中心更实，三面以不同透明度透出底色，短斜线表现反光。
fn glass(base: Color32, face: Face, x: usize, y: usize, edge: usize) -> Color32 {
    let white = Color32::from_rgb(237, 252, 255);
    let shine = matches!((x + y, x), (5..=6, 2..=5) | (8, 3..=6) | (16..=17, 7..=9));
    let (value, opacity) = if edge == 0 {
        if x == 0 || y == 0 {
            (base.lerp_to_gamma(white, 0.54), 250)
        } else {
            (
                base.lerp_to_gamma(Color32::from_rgb(36, 79, 105), 0.46),
                235,
            )
        }
    } else if shine {
        (base.lerp_to_gamma(white, 0.84), 238)
    } else {
        let alpha = match face {
            Face::Top => 115,
            Face::Left => 144,
            Face::Right => 186,
        };
        (base, alpha)
    };
    value.gamma_multiply_u8(opacity)
}

/// 金属块用大块的镜面反射，钻石有双层切边，绿宝石中央嵌一颗菱形晶面。
fn mineral(block: &Block, x: usize, y: usize, edge: usize) -> Color32 {
    let base = block.color;
    let ridge = x == edge || y == edge;
    if edge == 0 {
        return tone(base, if ridge { 37 } else { -60 });
    }
    let reflection = match block.pattern {
        Emerald => {
            // 用半格为单位计算到中心的距离，保证偶数宽度下两侧切面严格对称。
            let distance = (x * 2).abs_diff(N - 1) + (y * 2).abs_diff(N - 1);
            match distance {
                0..=4 => 46,
                6..=8 if y < N / 2 => 24,
                6..=8 => -26,
                10 => -49,
                _ => 0,
            }
        }
        Diamond if edge == 1 => {
            if ridge {
                -30
            } else {
                28
            }
        }
        Diamond => match x + y {
            6..=8 | 14 => 48,
            9..=10 => 21,
            _ => -3,
        },
        _ => match x + y {
            4..=6 | 13 => 27,
            7..=9 => 10,
            16.. => -17,
            _ => 0,
        },
    };
    if reflection > 0 {
        base.lerp_to_gamma(Color32::WHITE, reflection as f32 / 80.)
    } else {
        tone(base, reflection)
    }
}

/// 同一材质的三个面采用相同的纹理尺度。只错开横向起点，保持草皮厚度、砌层和木板缝连续。
fn paint(block: &Block, face: Face, x: usize, y: usize) -> Color32 {
    let base = block.color;
    let seed = face as usize;
    let u = (x + seed * 5) % N;
    let fine = grain(x, y, seed);
    let patch = grain(u / 2, y / 2, seed);
    let edge = x.min(y).min(N - 1 - x).min(N - 1 - y);

    // 玻璃单独控制每面的透明度，不套用实心方块的阴影。
    let pixel = match block.pattern {
        // 未收录的方块只画中性棋盘纹，和真实石头分开，避免吸管取样被误认为可写石材。
        Unlisted => tone(base, if (x / 4 + y / 4) % 2 == 0 { 24 } else { -28 }),
        Air | Voxel | Sprite => return Color32::TRANSPARENT,
        Glass => return glass(base, face, x, y, edge),
        Grass if face == Face::Top => tone(base, 3 * patch + fine),
        Grass | Dirt | CoarseDirt => {
            // 草皮沿像素列长短交错，草沿下面压一条阴影，再露出和泥土方块相同的底层。
            let fringe = [3, 4, 4, 3, 5, 3, 3, 4, 5, 4, 3, 3][u];
            let soil = if matches!(block.pattern, Grass) {
                Color32::from_rgb(144, 103, 72)
            } else {
                base
            };
            if matches!(block.pattern, Grass) && y < fringe {
                tone(base, 3 * patch + fine - 8)
            } else if matches!(block.pattern, Grass) && y == fringe {
                tone(soil, -32)
            } else if matches!(block.pattern, CoarseDirt) && patch > 4 {
                tone(Color32::from_rgb(144, 129, 113), fine * 2)
            } else {
                tone(soil, 3 * fine + patch)
            }
        }
        Stone => rock(base, u, y, fine),
        Granite => tone(base, 3 * patch + 4 * fine),
        Polished | CutSandstone => {
            // 磨制面保留一圈倒角。切制砂岩的上下沿较厚，腹部露出浅层沉积线。
            let bevel = if edge == 0 {
                if x == 0 || y == 0 { 18 } else { -31 }
            } else if matches!(block.pattern, CutSandstone) && (y == 2 || y == 9) {
                -18
            } else {
                patch
            };
            tone(base, bevel + fine / 2)
        }
        Cobble | MossyCobble => cobble(base, u, y, fine),
        Planks => planks(base, u, y, fine),
        Bricks | StoneBricks | MossyBricks | CrackedBricks => masonry(block, u, y, fine),
        Chiseled => tone(
            base,
            match edge {
                0 | 3 => -39,
                1 | 4 => 17,
                _ => fine,
            },
        ),
        Sand => tone(base, if fine < -5 { -27 } else { fine * 2 }),
        Sandstone => {
            let layer = match y {
                0 | 1 | 10 => 17,
                2 | 11 => -28,
                _ => 2 * patch,
            };
            tone(base, layer + fine)
        }
        Ice => tone(
            base,
            match u + y {
                4..=5 | 8 | 15..=17 => 36 + fine,
                _ => patch * 2,
            },
        ),
        Obsidian => {
            let vein = Color32::from_rgb(96, 67, 140);
            tone(if patch == 6 { vein } else { base }, fine + 2 * patch)
        }
        Nether => tone(base, 4 * patch + 2 * fine),
        EndStone => tone(base, if patch < -5 { -37 } else { fine + patch }),
        Prismarine => {
            let blue = Color32::from_rgb(69, 119, 148);
            tone(if patch < -2 { blue } else { base }, 2 * patch + fine)
        }
        Tiles => tone(
            base,
            match (x % 6, y % 6) {
                (5, _) | (_, 5) => -37,
                (0, _) | (_, 0) => 22,
                _ => fine + patch,
            },
        ),
        Metal | Diamond | Emerald => mineral(block, x, y, edge),
        Ore => ore(block, u, y, fine),
        Concrete => tone(base, fine / 2 + patch / 2),
        Wool => {
            // 明暗针脚隔行错开，和同色混凝土的细哑光面形成明显区别。
            let stitch = match ((u + y / 2 * 2) % 4, y % 2) {
                (0..=1, 0) => 21,
                (1..=2, 1) => -24,
                _ => 0,
            };
            tone(base, stitch + fine + patch)
        }
        Terracotta => tone(base, grain(u / 4, y / 3, seed) + fine / 2),
    };

    // 苔藓沿不规则斑块附着，保留底下石材的明暗和接缝。最后统一从左上方打光。
    let pixel = if matches!(block.pattern, MossyCobble | MossyBricks) && patch > 1 {
        pixel.lerp_to_gamma(tone(Color32::from_rgb(88, 128, 48), fine * 3), 0.68)
    } else {
        pixel
    };
    shade(face, pixel)
}

/// 以同透明度的白色或黑色调节预乘颜色。原有实心图标的色值不变，树叶镂空和水面保留各自的透明度。
fn shade(face: Face, pixel: Color32) -> Color32 {
    match face {
        Face::Top => pixel.lerp_to_gamma(Color32::from_white_alpha(pixel.a()), 0.12),
        Face::Left => pixel.lerp_to_gamma(Color32::from_black_alpha(pixel.a()), 0.08),
        Face::Right => pixel.lerp_to_gamma(Color32::from_black_alpha(pixel.a()), 0.28),
    }
}
