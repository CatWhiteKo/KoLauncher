//! 材料目录。只有可写目录中的条目才会送到选择器，预览目录只供外部的来源图标使用。

use egui::Color32;
use std::{collections::HashMap, sync::LazyLock};

/// 这些样式只描述程序图标的画法，不代表需要写进存档的方块状态。
#[derive(Clone, Copy)]
pub(super) enum Pattern {
    Unlisted,
    // 这些只读预览直接取三维纹理。植物只展示侧面剪影，不加立方体轮廓。
    Voxel,
    Sprite,
    Air,
    Grass,
    Dirt,
    CoarseDirt,
    Stone,
    Granite,
    Polished,
    Cobble,
    MossyCobble,
    Planks,
    Glass,
    Bricks,
    StoneBricks,
    MossyBricks,
    CrackedBricks,
    Chiseled,
    Sand,
    Sandstone,
    CutSandstone,
    Ice,
    Obsidian,
    Nether,
    EndStone,
    Prismarine,
    Tiles,
    Metal,
    Diamond,
    Emerald,
    Ore,
    Concrete,
    Wool,
    Terracotta,
}

use Pattern::*;

/// 名称、覆盖色、纹理和搜索别名跟随同一个条目，避免筛选结果与可写名单分离。
pub(super) struct Block {
    pub(super) id: &'static str,
    pub(super) title: &'static str,
    pub(super) color: Color32,
    pub(super) pattern: Pattern,
    pub(super) artwork: &'static str,
    pub(super) aliases: &'static str,
}

/// 颜色按常见的 RRGGBB 形式录入。空气代表清除，叠加到地图上时不留下实心色块。
const fn color(rgb: u32, pattern: Pattern) -> Color32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    match pattern {
        Air => Color32::TRANSPARENT,
        _ => Color32::from_rgb(r, g, b),
    }
}

// 路径只写一遍，编译期同时生成完整 ID 和专用纹理键。运行时的搜索词、吸管 ID 不参与拼接。
macro_rules! block {
    ($path:expr, $title:expr, $rgb:expr, $pattern:expr $(, $aliases:expr)?) => {
        Block {
            id: concat!("minecraft:", $path),
            title: $title,
            color: color($rgb, $pattern),
            pattern: $pattern,
            artwork: concat!("ko-world-material/", $path),
            aliases: concat!($($aliases)?),
        }
    };
}

// 常用方块放在首屏，后续按同类工艺相邻排列。所有条目都用现代 Java 版的完整注册名。
// 唯一需要写入属性的目标是草方块，写入端应为它添加 Properties.snowy = "false"。
const BASIC: &[Block] = &[
    block!("air", "空气", 0x000000, Air, "清除 擦除 橡皮 eraser clear"),
    block!("stone", "石头", 0x86898a, Stone, "石块"),
    block!("dirt", "泥土", 0x906748, Dirt),
    block!("grass_block", "草方块", 0x89b459, Grass, "草地 草皮"),
    block!("cobblestone", "圆石", 0x808184, Cobble, "鹅卵石"),
    block!("oak_planks", "橡木木板", 0xb18b54, Planks, "橡木板"),
    block!("glass", "玻璃", 0xa8dce7, Glass),
    block!("bricks", "红砖块", 0xa35b49, Bricks, "砖块 brick block"),
    block!("stone_bricks", "石砖", 0x818185, StoneBricks),
    block!("sandstone", "砂岩", 0xe5d59e, Sandstone, "沙岩"),
    block!("smooth_stone", "平滑石头", 0xa6a6a5, Polished),
    block!(
        "quartz_block",
        "石英块",
        0xe8e3da,
        Polished,
        "block of quartz"
    ),
    // 六种木板共用板缝和木纹，深色木材也保留足够的明度差。
    block!("spruce_planks", "云杉木板", 0x82613d, Planks),
    block!("birch_planks", "白桦木板", 0xd5c28c, Planks),
    block!("jungle_planks", "丛林木板", 0xb4835e, Planks),
    block!("acacia_planks", "金合欢木板", 0xba6039, Planks),
    block!(
        "dark_oak_planks",
        "深色橡木木板",
        0x533821,
        Planks,
        "深色橡木板"
    ),
    // 泥土、岩石及对应的磨制变种。这里的雪块是完整方块，不是带层数的积雪。
    block!("coarse_dirt", "砂土", 0x816148, CoarseDirt, "沙土 粗泥土"),
    block!("clay", "黏土块", 0x9facbb, Concrete, "粘土 clay block"),
    block!("snow_block", "雪块", 0xeaf5fc, Concrete),
    block!("packed_ice", "浮冰", 0x9acfee, Ice, "压实冰"),
    block!("blue_ice", "蓝冰", 0x69a1e8, Ice),
    block!("granite", "花岗岩", 0x9f705d, Granite),
    block!("polished_granite", "磨制花岗岩", 0xa77562, Polished),
    block!("diorite", "闪长岩", 0xcacac2, Granite),
    block!("polished_diorite", "磨制闪长岩", 0xc9c9c8, Polished),
    block!("andesite", "安山岩", 0x898b89, Granite),
    block!("polished_andesite", "磨制安山岩", 0x929491, Polished),
    block!("mossy_cobblestone", "苔石", 0x6d795e, MossyCobble, "苔圆石"),
    block!("mossy_stone_bricks", "苔石砖", 0x748260, MossyBricks),
    block!("cracked_stone_bricks", "裂纹石砖", 0x777778, CrackedBricks),
    block!(
        "chiseled_stone_bricks",
        "錾制石砖",
        0x868683,
        Chiseled,
        "雕纹石砖"
    ),
    // 砂岩可以独立悬空。重力作用下会下落的沙子只放进下方的来源目录。
    block!(
        "cut_sandstone",
        "切制砂岩",
        0xe2ce92,
        CutSandstone,
        "切制沙岩"
    ),
    block!(
        "smooth_sandstone",
        "平滑砂岩",
        0xe8d8a6,
        Terracotta,
        "平滑沙岩"
    ),
    block!("red_sandstone", "红砂岩", 0xc06b40, Sandstone, "红沙岩"),
    block!(
        "cut_red_sandstone",
        "切制红砂岩",
        0xbd6631,
        CutSandstone,
        "切制红沙岩"
    ),
    block!(
        "smooth_red_sandstone",
        "平滑红砂岩",
        0xc87338,
        Terracotta,
        "平滑红沙岩"
    ),
    block!(
        "terracotta",
        "陶瓦",
        0xa65e43,
        Terracotta,
        "硬化黏土 hardened clay"
    ),
    block!(
        "smooth_quartz",
        "平滑石英块",
        0xf2ede5,
        Terracotta,
        "smooth quartz block"
    ),
    block!("chiseled_quartz_block", "錾制石英块", 0xe5dfd5, Chiseled),
    block!("prismarine", "海晶石", 0x58a195, Prismarine),
    block!("prismarine_bricks", "海晶石砖", 0x65b2a2, Tiles),
    block!("dark_prismarine", "暗海晶石", 0x365e51, Tiles),
    block!("obsidian", "黑曜石", 0x393544, Obsidian),
    block!("netherrack", "下界岩", 0x803736, Nether, "地狱岩"),
    block!("nether_bricks", "下界砖块", 0x402329, Bricks, "地狱砖"),
    block!(
        "red_nether_bricks",
        "红色下界砖块",
        0x742828,
        Bricks,
        "红地狱砖"
    ),
    block!("end_stone", "末地石", 0xe1dfab, EndStone, "末地岩"),
    block!("end_stone_bricks", "末地石砖", 0xd9d8a1, StoneBricks),
    block!("purpur_block", "紫珀块", 0xad7bad, Tiles),
    // 储存块与原矿分开。矿石的颜色同时作为预览图标里矿脉的色相。
    block!("gold_block", "金块", 0xf2c839, Metal, "block of gold 黄金"),
    block!("iron_block", "铁块", 0xd9dbdb, Metal, "block of iron"),
    block!(
        "diamond_block",
        "钻石块",
        0x46d9cd,
        Diamond,
        "block of diamond"
    ),
    block!(
        "emerald_block",
        "绿宝石块",
        0x31c66a,
        Emerald,
        "block of emerald"
    ),
    block!(
        "lapis_block",
        "青金石块",
        0x244fa1,
        Polished,
        "block of lapis lazuli"
    ),
    block!(
        "coal_block",
        "煤炭块",
        0x323337,
        Cobble,
        "block of coal 煤块"
    ),
    block!("gold_ore", "金矿石", 0xe9bb52, Ore),
    block!("iron_ore", "铁矿石", 0xd2a087, Ore),
    block!("diamond_ore", "钻石矿石", 0x57e1dc, Ore),
    block!("emerald_ore", "绿宝石矿石", 0x34cd68, Ore),
    block!("lapis_ore", "青金石矿石", 0x345dbc, Ore, "lapis lazuli ore"),
    block!("coal_ore", "煤矿石", 0x292a2c, Ore, "煤炭矿石"),
    block!(
        "nether_quartz_ore",
        "下界石英矿石",
        0xf1e2d7,
        Ore,
        "地狱石英矿石"
    ),
];

// 一行色卡生成四个系列，保证同一色系的中英文名称始终一致。
// 网格先陈列整组混凝土，再排羊毛、陶瓦和玻璃，便于在同种材料内连续挑色。
macro_rules! palette {
    ($(($dye:literal, $zh:literal, $solid:literal, $wool:literal, $clay:literal)),+ $(,)?) => {
        &[
            // 正式名称保留“色”字，也支持搜索“蓝羊毛”“红玻璃”等常用简称。
            $(block!(
                concat!($dye, "_concrete"), concat!($zh, "色混凝土"),
                $solid, Concrete, concat!($zh, "混凝土")
            )),+,
            $(block!(
                concat!($dye, "_wool"), concat!($zh, "色羊毛"),
                $wool, Wool, concat!($zh, "羊毛")
            )),+,
            $(block!(
                concat!($dye, "_terracotta"), concat!($zh, "色陶瓦"),
                $clay, Terracotta, concat!($zh, "陶瓦")
            )),+,
            $(block!(
                concat!($dye, "_stained_glass"), concat!($zh, "色染色玻璃"),
                $wool, Glass, concat!($zh, "玻璃 ", $zh, "色玻璃")
            )),+,
        ]
    };
}

// 每一列是该材料独立的覆盖色。羊毛偏亮，陶瓦偏暖，玻璃用图标中的半透明面表现通透感。
const DYED: &[Block] = palette![
    ("white", "白", 0xe4e7ea, 0xf1f1eb, 0xd2b2a2),
    ("light_gray", "淡灰", 0x858682, 0xa5a69d, 0x887168),
    ("gray", "灰", 0x41464a, 0x555b60, 0x413631),
    ("black", "黑", 0x202129, 0x2e2c33, 0x2a1c18),
    ("brown", "棕", 0x71472c, 0x865737, 0x56372a),
    ("red", "红", 0xb2322c, 0xc23f36, 0x9f4534),
    ("orange", "橙", 0xe36819, 0xf18a34, 0xa35427),
    ("yellow", "黄", 0xf2bf26, 0xffda52, 0xbb8527),
    ("lime", "黄绿", 0x66af22, 0x8fca41, 0x687734),
    ("green", "绿", 0x4d6827, 0x678438, 0x50552c),
    ("cyan", "青", 0x19888d, 0x309ca1, 0x565c5d),
    ("light_blue", "淡蓝", 0x319fd7, 0x61c3eb, 0x736e8b),
    ("blue", "蓝", 0x343c9a, 0x464fa9, 0x4b3c5e),
    ("purple", "紫", 0x7928ab, 0x9344c0, 0x794557),
    ("magenta", "品红", 0xb634ae, 0xcd5ac2, 0x98596e),
    ("pink", "粉红", 0xe5789f, 0xf6a4bd, 0xa94f52),
];

/// 沙子有自己的二维绘制样式，三维生成器也需要从目录读取它的底色。
const SAND: &[Block] = &[
    block!("sand", "沙子", 0xe5d59e, Sand),
    block!("red_sand", "红沙", 0xc06b40, Sand),
];

/// 所有未知 ID 共用一个中性图标，名称由调用处直接借用原始 ID。
pub(super) const UNKNOWN: Block = block!("unknown", "", 0x86898a, Unlisted);

/// 保持目录中的浏览顺序，任何筛选都只从这两个可写分组中取值。
pub(super) fn choices() -> impl Iterator<Item = &'static Block> {
    BASIC.iter().chain(DYED)
}

/// 只建一次精确索引。这里不补命名空间、不转小写、不接受附加状态或自定义路径。
pub(super) fn target(id: &str) -> Option<&'static Block> {
    static INDEX: LazyLock<HashMap<&'static str, &'static Block>> =
        LazyLock::new(|| choices().map(|entry| (entry.id, entry)).collect());
    INDEX.get(id).copied()
}

/// 只有这些条目为三维生成器提供绘制样式。选中卡的只读名称不能抢先匹配树木、流体等专用分支。
pub(super) fn material(id: &str) -> Option<&'static Block> {
    target(id).or_else(|| SAND.iter().find(|entry| entry.id == id))
}

/// 只在展示时查找补充目录。缓存键由 block! 在编译期生成，任意输入不会向索引追加条目。
pub(super) fn find(id: &str) -> Option<&'static Block> {
    static SOURCES: LazyLock<HashMap<&'static str, &'static Block>> = LazyLock::new(|| {
        TREES
            .iter()
            .chain(SOURCE_ONLY)
            .map(|entry| (entry.id, entry))
            .collect()
    });
    material(id).or_else(|| SOURCES.get(id).copied())
}

// 每个树种只登记一次。原木和木头取树皮色，去皮后取心材色，树冠沿用叶色。
// 树种名称分开写，避免把“橡木原木”和“橡树树叶”拼成同一个前缀。
macro_rules! trees {
    ($(($path:literal, $log:literal, $wood:literal, $tree:literal, $bark:literal, $core:literal, $leaf:literal)),+ $(,)?) => {
        &[$(
            block!(concat!($path, "_log"), concat!($log, "原木"), $bark, Voxel),
            block!(concat!("stripped_", $path, "_log"), concat!("去皮", $log, "原木"), $core, Voxel),
            block!(concat!($path, "_wood"), $wood, $bark, Voxel),
            block!(concat!("stripped_", $path, "_wood"), concat!("去皮", $wood), $core, Voxel),
            block!(concat!($path, "_leaves"), concat!($tree, "树叶"), $leaf, Voxel),
        )+]
    };
}

#[rustfmt::skip]
const TREES: &[Block] = trees![
    ("oak", "橡木", "橡木", "橡树", 0x705336, 0xb18b54, 0x49853d),
    ("spruce", "云杉", "云杉木", "云杉", 0x503a29, 0x896742, 0x2e6751),
    ("birch", "白桦", "白桦木", "白桦", 0xdcd9c9, 0xd5c28c, 0x739d47),
    ("jungle", "丛林", "丛林木", "丛林", 0x6e633d, 0xb4835e, 0x31843a),
    ("acacia", "金合欢", "金合欢木", "金合欢", 0x71695e, 0xba6039, 0x829247),
    ("dark_oak", "深色橡木", "深色橡木", "深色橡树", 0x45301e, 0x664529, 0x32632e),
    ("mangrove", "红树", "红树木", "红树", 0x57463d, 0x913f39, 0x477444),
    ("cherry", "樱花", "樱花木", "樱花", 0x503342, 0xdda89d, 0xe7a2b8),
    ("pale_oak", "苍白橡木", "苍白橡木", "苍白橡树", 0x635e5a, 0xd6cfc0, 0x8e9889),
];

/// 仅供选中卡和吸管显示。色值是代表色，图标的实际纹理和透明度来自对应的三维材质。
const SOURCE_ONLY: &[Block] = &[
    block!("cave_air", "洞穴空气", 0x000000, Air),
    block!("void_air", "虚空空气", 0x000000, Air),
    block!("water", "水", 0x4194ca, Voxel),
    block!("bubble_column", "气泡柱", 0x4194ca, Voxel),
    block!("lava", "熔岩", 0xf2651e, Voxel),
    block!("ice", "冰", 0x9acfef, Voxel),
    block!("frosted_ice", "霜冰", 0x9acfef, Voxel),
    block!("snow", "雪", 0xf0f9fd, Voxel),
    block!("powder_snow", "细雪", 0xf0f9fd, Voxel),
    block!("glass_pane", "玻璃板", 0xa8dce7, Voxel),
    block!("tinted_glass", "遮光玻璃", 0x54475e, Voxel),
    // 主世界地表、山体与矿层。
    block!("gravel", "沙砾", 0x959088, Voxel),
    block!("bedrock", "基岩", 0x626064, Voxel),
    block!("dirt_path", "土径", 0xb8985a, Voxel),
    block!("farmland", "耕地", 0x765335, Voxel),
    block!("rooted_dirt", "缠根泥土", 0x906748, Voxel),
    block!("podzol", "灰化土", 0x765335, Voxel),
    block!("mycelium", "菌丝", 0x8f788c, Voxel),
    block!("mud", "泥巴", 0x5c4c47, Voxel),
    block!("moss_block", "苔藓块", 0x60903e, Voxel),
    block!("moss_carpet", "覆地苔藓", 0x60903e, Voxel),
    block!("deepslate", "深板岩", 0x4d4e55, Voxel),
    block!("cobbled_deepslate", "深板岩圆石", 0x4d4e55, Voxel),
    block!("deepslate_bricks", "深板岩砖", 0x494950, Voxel),
    block!("deepslate_tiles", "深板岩瓦", 0x37373f, Voxel),
    block!("tuff", "凝灰岩", 0x71776a, Voxel),
    block!("calcite", "方解石", 0xcacac2, Voxel),
    block!("dripstone_block", "滴水石块", 0x906f60, Voxel),
    block!("copper_ore", "铜矿石", 0xc5815a, Voxel),
    block!("redstone_ore", "红石矿石", 0xd13128, Voxel),
    block!("deepslate_coal_ore", "深层煤矿石", 0x292a2c, Voxel),
    block!("deepslate_iron_ore", "深层铁矿石", 0xd2a087, Voxel),
    block!("deepslate_copper_ore", "深层铜矿石", 0xc5815a, Voxel),
    block!("deepslate_gold_ore", "深层金矿石", 0xe9bb52, Voxel),
    block!("deepslate_redstone_ore", "深层红石矿石", 0xd13128, Voxel),
    block!("deepslate_lapis_ore", "深层青金石矿石", 0x345dbc, Voxel),
    block!("deepslate_diamond_ore", "深层钻石矿石", 0x57e1dc, Voxel),
    block!("deepslate_emerald_ore", "深层绿宝石矿石", 0x34cd68, Voxel),
    block!("amethyst_block", "紫水晶块", 0x986bc8, Voxel),
    block!("copper_block", "铜块", 0xc17550, Voxel),
    block!("redstone_block", "红石块", 0xb5261e, Voxel),
    // 植被和作物。带透明底的面片保留原来的花瓣、叶片和茎秆剪影。
    block!("oak_sapling", "橡树树苗", 0x6f9e3a, Sprite),
    block!("spruce_sapling", "云杉树苗", 0x36745e, Sprite),
    block!("birch_sapling", "白桦树苗", 0x6f9e3a, Sprite),
    block!("jungle_sapling", "丛林树苗", 0x6f9e3a, Sprite),
    block!("acacia_sapling", "金合欢树苗", 0x6f9e3a, Sprite),
    block!("dark_oak_sapling", "深色橡树树苗", 0x6f9e3a, Sprite),
    block!("cherry_sapling", "樱花树苗", 0xf2abc1, Sprite),
    block!("pale_oak_sapling", "苍白橡树树苗", 0x9b9d8e, Sprite),
    block!("mangrove_propagule", "红树胎生苗", 0x6f9e3a, Sprite),
    block!("azalea_leaves", "杜鹃树叶", 0x639845, Voxel),
    block!("flowering_azalea_leaves", "盛开的杜鹃树叶", 0x639845, Voxel),
    block!("cherry_planks", "樱花木板", 0xdda89d, Voxel),
    block!("mangrove_planks", "红树木板", 0x913f39, Voxel),
    block!("pale_oak_planks", "苍白橡木木板", 0xd6cfc0, Voxel),
    block!("bamboo_planks", "竹板", 0xc9b45e, Voxel),
    block!("grass", "草", 0x72a448, Sprite),
    block!("short_grass", "矮草丛", 0x72a448, Sprite),
    block!("tall_grass", "高草丛", 0x72a448, Sprite),
    block!("fern", "蕨", 0x4c8c48, Sprite),
    block!("large_fern", "大型蕨", 0x4c8c48, Sprite),
    block!("dead_bush", "枯萎的灌木", 0xa87c45, Sprite),
    block!("vine", "藤蔓", 0x548343, Sprite),
    block!("poppy", "虞美人", 0xe43c2f, Sprite),
    block!("dandelion", "蒲公英", 0xffce36, Sprite),
    block!("oxeye_daisy", "滨菊", 0xfff9ef, Sprite),
    block!("cornflower", "矢车菊", 0x537fdf, Sprite),
    block!("sunflower", "向日葵", 0xf9be24, Sprite),
    block!("red_mushroom", "红色蘑菇", 0xce382e, Sprite),
    block!("brown_mushroom", "棕色蘑菇", 0xa57557, Sprite),
    block!("seagrass", "海草", 0x418f66, Sprite),
    block!("tall_seagrass", "高海草", 0x418f66, Sprite),
    block!("kelp", "海带", 0x468365, Sprite),
    block!("kelp_plant", "海带植株", 0x468365, Sprite),
    block!("bamboo", "竹子", 0x819d40, Sprite),
    block!("sugar_cane", "甘蔗", 0x9cbd5b, Sprite),
    block!("wheat", "小麦", 0xdbad49, Sprite),
    block!("carrots", "胡萝卜", 0xef8828, Sprite),
    block!("potatoes", "马铃薯", 0xe4c076, Sprite),
    block!("cactus", "仙人掌", 0x60903e, Voxel),
    block!("pumpkin", "南瓜", 0xd58225, Voxel),
    block!("melon", "西瓜", 0x8ba13f, Voxel),
    block!("hay_block", "干草捆", 0xddb843, Voxel),
    // 发光材料和下界常见地貌。
    block!("glowstone", "萤石", 0xf5b954, Voxel),
    block!("sea_lantern", "海晶灯", 0xe6fff8, Voxel),
    block!("shroomlight", "菌光体", 0xfba158, Voxel),
    block!("magma_block", "岩浆块", 0x81311e, Voxel),
    block!("soul_sand", "灵魂沙", 0x5c4c47, Voxel),
    block!("soul_soil", "灵魂土", 0x5c4c47, Voxel),
    block!("blackstone", "黑石", 0x4d4e55, Voxel),
    block!("basalt", "玄武岩", 0x4d4e55, Voxel),
    block!("nether_gold_ore", "下界金矿石", 0xefbd44, Voxel),
    block!("ancient_debris", "远古残骸", 0x6f4b41, Voxel),
    block!("crimson_nylium", "绯红菌岩", 0x9d303e, Voxel),
    block!("warped_nylium", "诡异菌岩", 0x278d84, Voxel),
    block!("crimson_stem", "绯红菌柄", 0x552338, Voxel),
    block!("warped_stem", "诡异菌柄", 0x235453, Voxel),
    block!("crimson_planks", "绯红木板", 0x863c5b, Voxel),
    block!("warped_planks", "诡异木板", 0x36817b, Voxel),
];
