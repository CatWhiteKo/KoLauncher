//! 交叉面片用的植物剪影。像素以根部为锚点，空白处不填底色，也不对轮廓做半透明抗锯齿。
use super::*;

/// 花瓣和草叶可以超出局部画布，越界的端点直接剪掉，不会绕到另一侧长出悬空像素。
struct Sprite(Face);

impl Sprite {
    fn dot(&mut self, x: i32, y: i32, color: Color32) {
        if (0..16).contains(&x) && (0..16).contains(&y) {
            self.0[y as usize * 16 + x as usize] = color;
        }
    }

    /// 沿较长的坐标轴逐格落笔。前后两段共用端点，斜向枝叶不会出现断口。
    fn line(&mut self, a: (i32, i32), b: (i32, i32), color: Color32) {
        let dx = b.0 - a.0;
        let dy = b.1 - a.1;
        let steps = dx.abs().max(dy.abs()).max(1);
        for t in 0..=steps {
            let offset = |d: i32| (d * t + d.signum() * (steps / 2)) / steps;
            self.dot(a.0 + offset(dx), a.1 + offset(dy), color);
        }
    }

    /// 花头按中心定位。每种轮廓都有独立的深色瓣根、花心和浅色瓣尖，透明孔隙露出后面的枝叶。
    fn bloom(&mut self, x: i32, y: i32, pattern: &[&str], petal: u32, center: u32) {
        let base = rgb(petal);
        let highlight = base.lerp_to_gamma(rgb(0xfff6e2), 0.39);
        let shadow = base.lerp_to_gamma(rgb(0x3c2039), 0.32);
        for (v, row) in pattern.iter().enumerate() {
            for (u, symbol) in row.bytes().enumerate() {
                let color = match symbol {
                    b'*' => highlight,
                    b'o' => base,
                    b'x' => shadow,
                    b'+' => rgb(center),
                    _ => continue,
                };
                let px = x + u as i32 - row.len() as i32 / 2;
                let py = y + v as i32 - pattern.len() as i32 / 2;
                self.dot(px, py, color);
            }
        }
    }

    /// 一根稍微弯曲的主茎，配两侧错开生长的叶片。最下端贴住方块底边。
    fn stem(&mut self, x: i32, y: i32, base: Color32) {
        self.line((7, 15), (8, 10), tone(base, -18));
        self.line((8, 10), (x, y), base);
        self.line((8, 12), (4, 9), base);
        self.line((6, 11), (3, 9), tone(base, -13));
        self.line((4, 9), (5, 9), tone(base, 33));
        self.line((8, 11), (12, 8), tone(base, 18));
        self.line((10, 10), (12, 9), base);
    }

    /// 两段弯折的草叶按远近叠加。每片叶子具有较宽的根部、单像素叶尖和自身的绿色层次。
    fn grass(&mut self, base: Color32, tall: bool) {
        for (root, tip, height, shift) in [
            (5, 1, 8, -22),
            (10, 14, 7, -16),
            (9, 11, 10, -9),
            (6, 5, 11, 8),
            (4, 3, 6, 16),
            (11, 15, 4, 7),
            (8, 7, 8, 20),
            (7, 3, 4, -3),
            (10, 13, 6, 14),
            (8, 9, 5, -11),
        ] {
            let h = if tall { height * 15 / 11 } else { height };
            let middle = ((root * 2 + tip) / 3, 15 - h / 2);
            self.line((root, 15), middle, tone(base, shift - 19));
            self.line((root + 1, 15), middle, tone(base, shift - 7));
            self.line(middle, (tip, 15 - h), tone(base, shift));
            self.dot(tip, 15 - h, tone(base, shift + 25));
        }
    }

    /// 蕨类用三条羽状叶轴，枯灌木只保留分叉的细枝。
    fn fern(&mut self, dry: bool) {
        let base = if dry { rgb(0xa87c45) } else { rgb(0x4c8c48) };
        for (tip, height) in [(2, 9), (13, 10), (8, 13)] {
            self.line((8, 15), (tip, 15 - height), tone(base, -18));
            let step = if dry { 4 } else { 2 };
            for h in (3..height).step_by(step) {
                let x = 8 + (tip - 8) * h / height;
                let y = 15 - h;
                let span = if h + 3 < height { 3 } else { 1 };
                self.line((x, y), (x - span, y - 1), base);
                self.line((x, y), (x + span, y - 2), tone(base, 18));
            }
        }
    }

    /// 藤蔓沿弯曲主轴长出错开的叶对。垂藤从上沿开始，缠绕藤从下向上，连续茎节接到两端。
    fn vine(&mut self, path: &str) {
        let base = match path {
            "weeping_vines" | "weeping_vines_plant" => rgb(0xa53143),
            "twisting_vines" | "twisting_vines_plant" => rgb(0x259586),
            "pale_hanging_moss" => rgb(0x919889),
            "hanging_roots" => rgb(0xa37550),
            _ => rgb(0x548343),
        };
        let rising = path.starts_with("twisting_");
        let continuous = path.ends_with("_plant") || path == "vine";
        for (x, end) in [(3, 10), (8, 15), (13, 12)] {
            let end = if continuous { 15 } else { end };
            for h in 0..=end {
                let u = x + [0, 1, 1, 0, 0, -1, -1, 0][h as usize / 2];
                let v = if rising { 15 - h } else { h };
                self.dot(u, v, tone(base, -16));
                if h % 3 == 1 && h < end {
                    let dx = if (h + x) % 2 == 0 { 1 } else { -1 };
                    let dy = if rising { -1 } else { 1 };
                    self.dot(u + dx, v, tone(base, 18));
                    self.dot(u + dx, v + dy, base);
                    self.dot(u + 2 * dx, v + dy, tone(base, 9));
                }
            }
        }
    }

    /// 甘蔗的节间中空亮边和麦穗的成对籽粒各自独立，避免在农田中只看到一片同色草。
    fn stalks(&mut self, path: &str) {
        let crop = path == "wheat";
        let base = match path {
            "wheat" => rgb(0xdbad49),
            "sugar_cane" => rgb(0x9cbd5b),
            "bamboo" | "bamboo_sapling" => rgb(0x819d40),
            _ => rgb(0x468365),
        };
        for (x, y) in [(2, 5), (5, 2), (8, 4), (11, 1), (14, 6)] {
            if path.starts_with("bamboo") && x != 8 {
                continue;
            }
            // 竹竿、海带茎和甘蔗会竖向堆叠，主茎贯穿到顶边，留出分枝间的空隙。
            let top = if matches!(path, "bamboo" | "kelp_plant" | "sugar_cane") {
                0
            } else {
                y
            };
            self.line((x, 15), (x, top), base);
            self.line((x - 1, 15), (x - 1, top), tone(base, -24));
            for h in (y + 1..15).step_by(if crop { 2 } else { 5 }) {
                if crop {
                    if h < y + 6 {
                        self.line((x - 1, h), (x + 1, h - 1), tone(base, 33));
                    }
                } else {
                    self.line((x - 1, h), (x, h), tone(base, 26));
                    self.line((x, h), (x + 2, h - 2), tone(base, 10));
                }
            }
        }
    }
}

// 小型像素图案只描述局部轮廓，颜色由具体植物提供。圆花、杯形花和星形花各有不同瓣形。
const DAISY: &[&str] = &[
    "..*.*..", ".**o**.", "*o+++o*", ".o+++o.", "*oo+oo*", ".xooox.", "..o.o..",
];
const CUP: &[&str] = &["*..o..*", "*o*o*oo", "oo+oooo", ".oxxoo.", "..xxx.."];
const STAR: &[&str] = &["..*..", ".*o*.", "*o+oo", ".oxo.", "..x.."];
const PUFF: &[&str] = &[
    "..***..", ".**oo*.", "*oo+ooo", "oo+++ox", ".ooooo.", "..xxx..",
];
const TULIP: &[&str] = &["*.*.o", "*o*oo", "*oooo", "ooxox", ".xxx."];
const BUD: &[&str] = &[".*.", "*+o", ".x."];
const BELL: &[&str] = &[".*.", "*oo", "o.x"];
const MUSHROOM: &[&str] = &[
    "...ooo...",
    "..**+oo..",
    ".o+ooo+o.",
    "oooo+oooo",
    "xxxxxxxxx",
];

/// 只认列出的原版植物。任意带 flower、grass 等片段的未知 ID 都不会因此失去实心表面。
pub(super) fn sprite(path: &str) -> Option<Face> {
    let mut s = Sprite(EMPTY);
    let green = rgb(0x588e38);
    match path {
        "short_grass" | "grass" | "tall_grass" | "bush" => {
            s.grass(rgb(0x72a448), path == "tall_grass")
        }
        "short_dry_grass" | "tall_dry_grass" => s.grass(rgb(0xc8a35c), path == "tall_dry_grass"),
        "seagrass" | "tall_seagrass" => s.grass(rgb(0x418f66), path == "tall_seagrass"),
        "crimson_roots" => s.grass(rgb(0xb13852), false),
        "warped_roots" | "nether_sprouts" => s.grass(rgb(0x259e91), false),
        "fern" | "large_fern" | "dead_bush" => s.fern(path == "dead_bush"),
        "vine"
        | "weeping_vines"
        | "weeping_vines_plant"
        | "twisting_vines"
        | "twisting_vines_plant"
        | "cave_vines"
        | "cave_vines_plant"
        | "pale_hanging_moss"
        | "hanging_roots" => s.vine(path),
        "sugar_cane" | "bamboo" | "bamboo_sapling" | "wheat" | "kelp" | "kelp_plant" => {
            s.stalks(path)
        }
        "carrots" | "potatoes" | "beetroots" | "sweet_berry_bush" | "nether_wart" => {
            s.grass(
                if path == "nether_wart" {
                    rgb(0x9c2938)
                } else {
                    green
                },
                false,
            );
            let seed = match path {
                "carrots" => 0xef8828,
                "potatoes" => 0xe4c076,
                _ => 0xcc3f50,
            };
            for x in [4, 8, 11] {
                let y = if path == "sweet_berry_bush" {
                    8 + x % 3
                } else {
                    14
                };
                s.bloom(x, y, BUD, seed, seed);
            }
        }
        "brown_mushroom" | "red_mushroom" | "crimson_fungus" | "warped_fungus" => {
            let cap = match path {
                "brown_mushroom" => 0xa57557,
                "warped_fungus" => 0x219187,
                "crimson_fungus" => 0x9c2447,
                _ => 0xce382e,
            };
            s.line((7, 15), (7, 10), rgb(0xb79677));
            s.line((8, 15), (8, 10), rgb(0xe9d6ae));
            s.bloom(8, 9, MUSHROOM, cap, 0xf1d7ac);
        }
        "lily_of_the_valley" | "blue_orchid" | "azure_bluet" | "pink_petals" | "wildflowers" => {
            // 小花成簇生在不同高度，铃兰向下垂，兰花和花丛则散开。
            let (petal, shape) = match path {
                "lily_of_the_valley" => (0xfffcde, BELL),
                "blue_orchid" => (0x4ec5df, STAR),
                "pink_petals" => (0xffbaca, BUD),
                _ => (0xf6f4ec, BUD),
            };
            s.stem(7, 5, green);
            for (x, y) in [(6, 4), (10, 6), (4, 8)] {
                s.line((8, 10), (x, y), green);
                s.bloom(x, y, shape, petal, 0xf5cc67);
            }
        }
        "rose_bush" | "peony" | "lilac" => {
            let (petal, shape) = match path {
                "rose_bush" => (0xd13749, CUP),
                "peony" => (0xf5aec6, PUFF),
                _ => (0xb78bd8, STAR),
            };
            s.stem(8, 3, green);
            for (x, y) in [(4, 8), (8, 3), (11, 10)] {
                s.line((7, 13), (x, y), green);
                s.bloom(x, y, shape, petal, 0xf5be6c);
            }
        }
        "oak_sapling" | "birch_sapling" | "spruce_sapling" | "jungle_sapling"
        | "acacia_sapling" | "dark_oak_sapling" | "cherry_sapling" | "pale_oak_sapling"
        | "mangrove_propagule" => {
            let bud = match path {
                "cherry_sapling" => 0xf2abc1,
                "spruce_sapling" => 0x36745e,
                "pale_oak_sapling" => 0x9b9d8e,
                _ => 0x6f9e3a,
            };
            for (x, y) in [(4, 9), (11, 7), (7, 4)] {
                s.line((7, 15), (x, y), rgb(0x725135));
                s.bloom(x, y, PUFF, bud, bud);
            }
        }
        _ => {
            let (shape, petal, center) = match path {
                "poppy" => (CUP, 0xe43c2f, 0x482632),
                "dandelion" => (PUFF, 0xffce36, 0xe99523),
                "oxeye_daisy" => (DAISY, 0xfff9ef, 0xf1b537),
                "cornflower" => (DAISY, 0x537fdf, 0x363487),
                "allium" => (PUFF, 0xbe7ce6, 0x8345aa),
                "sunflower" => (DAISY, 0xf9be24, 0x79461c),
                "wither_rose" => (CUP, 0x393042, 0x19151a),
                "orange_tulip" => (TULIP, 0xf88928, 0xe46619),
                "pink_tulip" => (TULIP, 0xf49fbb, 0xcf638b),
                "red_tulip" => (TULIP, 0xe13d34, 0xb92132),
                "white_tulip" => (TULIP, 0xf5f2ef, 0xe2c0c9),
                "torchflower" => (CUP, 0xff9625, 0xf8e361),
                "pitcher_plant" | "pitcher_crop" => (TULIP, 0x77b1be, 0x8b579e),
                "open_eyeblossom" => (STAR, 0x777574, 0xff862c),
                "closed_eyeblossom" => (BUD, 0x817d7d, 0x565459),
                _ => return None,
            };
            let y = if path == "sunflower" { 3 } else { 5 };
            s.stem(
                7,
                y,
                if path == "wither_rose" {
                    rgb(0x504938)
                } else {
                    green
                },
            );
            s.bloom(7, y, shape, petal, center);
        }
    }
    Some(s.0)
}
