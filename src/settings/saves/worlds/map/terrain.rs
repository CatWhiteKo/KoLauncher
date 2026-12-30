//! 一个区块只保留 16×16 个地表样本。方块、实体和光照数组都随本次解压缓冲释放。
use super::*;
use nbt::Tag;

#[derive(Clone, Copy, Default)]
pub(super) struct Sample {
    pub height: i32,
    pub color: Color32,
}

pub(super) type Surface = [Sample; 256];

// 透明代表继续向下寻找地面。水面单独处理，以水下可见深度调节颜色。
const WATER: Color32 = Color32::from_rgb(65, 148, 202);
const AIR: Color32 = Color32::TRANSPARENT;

/// 原版染料的常用建筑材料共用基础色。先匹配带下划线的复合色名。
fn dyed(name: &str) -> Option<[u8; 3]> {
    for (prefix, rgb) in [
        ("light_blue_", [92, 182, 218]),
        ("light_gray_", [165, 166, 157]),
        ("white_", [231, 231, 222]),
        ("orange_", [218, 122, 51]),
        ("magenta_", [184, 83, 173]),
        ("yellow_", [236, 191, 60]),
        ("lime_", [133, 188, 64]),
        ("pink_", [226, 146, 166]),
        ("gray_", [80, 85, 88]),
        ("cyan_", [45, 144, 149]),
        ("purple_", [133, 74, 173]),
        ("blue_", [64, 80, 155]),
        ("brown_", [125, 85, 58]),
        ("green_", [93, 122, 52]),
        ("red_", [168, 61, 50]),
        ("black_", [39, 39, 45]),
    ] {
        if name.starts_with(prefix) {
            return Some(rgb);
        }
    }
    None
}

/// 按实际方块名归类。草、叶和水采用固定底色，不依赖客户端资源包或本地游戏进程。
pub(super) fn paint(id: &str) -> Color32 {
    let name = id.split_once(':').map_or(id, |(_, key)| key);
    let rgb = match name {
        "air" | "void_air" | "cave_air" | "structure_void" | "light" | "barrier" | "glass"
        | "glass_pane" | "vine" | "tripwire" | "torch" | "wall_torch" | "short_grass" | "grass"
        | "tall_grass" | "fern" | "large_fern" | "dead_bush" => return AIR,
        "water" | "flowing_water" | "bubble_column" | "kelp" | "kelp_plant" | "seagrass"
        | "tall_seagrass" => return WATER,
        "lava" | "flowing_lava" | "fire" | "magma_block" => [242, 101, 30],
        "grass_block" => [137, 180, 89],
        "moss_block" | "moss_carpet" | "lily_pad" | "cactus" => [96, 144, 62],
        "dirt_path" | "grass_path" => [184, 152, 90],
        "podzol" | "farmland" | "muddy_mangrove_roots" => [118, 83, 53],
        "mycelium" => [143, 120, 140],
        "mud" | "soul_soil" | "soul_sand" => [92, 76, 71],
        "clay" => [159, 172, 187],
        "gravel" => [149, 144, 136],
        "snow" | "snow_block" | "powder_snow" => [240, 249, 253],
        "ice" | "frosted_ice" | "packed_ice" => [154, 207, 239],
        "blue_ice" => [105, 161, 232],
        "sand" | "sandstone" | "end_stone" => [229, 213, 158],
        "red_sand" | "red_sandstone" | "terracotta" => [192, 107, 64],
        "bedrock" | "obsidian" | "crying_obsidian" => [57, 53, 68],
        "netherrack" | "nether_wart_block" => [128, 55, 54],
        "crimson_nylium" | "crimson_stem" => [149, 40, 61],
        "warped_nylium" | "warped_wart_block" | "warped_stem" => [36, 135, 129],
        "nether_bricks" | "nether_brick_fence" => [62, 34, 41],
        "glowstone" | "shroomlight" => [247, 182, 91],
        "purpur_block" | "purpur_pillar" | "chorus_plant" | "chorus_flower" => [159, 113, 161],
        "granite" => [159, 112, 93],
        "diorite" | "calcite" | "quartz_block" => [202, 202, 194],
        "wheat" | "hay_block" | "gold_block" => [221, 184, 67],
        "bricks" | "brick_slab" | "brick_stairs" => [163, 91, 73],
        "pumpkin" | "carved_pumpkin" => [213, 130, 37],
        "bamboo" | "sugar_cane" => [149, 185, 73],
        _ if name.ends_with("leaves") => match name {
            "spruce_leaves" => [46, 103, 81],
            "birch_leaves" => [115, 157, 71],
            "cherry_leaves" => [231, 162, 184],
            "dark_oak_leaves" => [50, 99, 46],
            "pale_oak_leaves" => [142, 154, 137],
            "jungle_leaves" => [49, 132, 58],
            _ => [73, 133, 61],
        },
        _ if name.contains("dirt") => [144, 103, 72],
        _ if name.contains("sandstone") => [216, 198, 148],
        _ if name.contains("deepslate")
            || name.contains("basalt")
            || name.contains("blackstone") =>
        {
            [77, 78, 85]
        }
        _ if name.contains("prismarine") || name.contains("oxidized_copper") => [88, 161, 149],
        _ if name.contains("tuff") => [113, 119, 106],
        _ if name.contains("birch") => [207, 188, 136],
        _ if name.contains("dark_oak") || name.contains("spruce") => [103, 76, 46],
        _ if name.contains("cherry") => [218, 169, 157],
        _ if name.contains("acacia") || name.contains("mangrove") => [166, 88, 58],
        _ if name.contains("log")
            || name.contains("wood")
            || name.contains("planks")
            || name.starts_with("oak_") =>
        {
            [169, 135, 83]
        }
        // 未知模组实心块使用中性岩灰，避免穿透到下方洞穴。
        _ => dyed(name).unwrap_or([134, 137, 138]),
    };
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

/// 早期 Anvil 用 Blocks 存低八位，Add 每半字节存高四位。未知扩展编号不能截成原版 ID。
fn numeric(id: u16) -> Color32 {
    paint(match id {
        0 | 20 | 31 | 32 | 50 | 102 | 106 => "air",
        2 => "grass_block",
        3 => "dirt",
        5 | 17 | 162 => "oak_log",
        8 | 9 => "water",
        10 | 11 => "lava",
        12 | 24 => "sand",
        13 => "gravel",
        18 | 161 => "oak_leaves",
        45 => "bricks",
        49 | 7 => "obsidian",
        59 | 170 => "wheat",
        60 => "farmland",
        78 | 80 => "snow",
        79 | 174 => "ice",
        81 | 111 => "cactus",
        82 => "clay",
        83 => "sugar_cane",
        86 => "pumpkin",
        87 => "netherrack",
        88 => "soul_sand",
        110 => "mycelium",
        121 => "end_stone",
        159 | 172 | 179 => "terracotta",
        168 => "prismarine",
        208 => "dirt_path",
        _ => "stone",
    })
}

// 基岩与黑曜石共用地图颜色。单独保留方块身份，不能根据像素颜色判断是否应穿过下界顶层。
#[derive(Clone, Copy)]
struct SurfaceBlock {
    color: Color32,
    bedrock: bool,
}

enum Blocks<'a> {
    Numeric(&'a [u8], Option<&'a [u8]>),
    Uniform(SurfaceBlock),
    Indexed {
        palette: Vec<SurfaceBlock>,
        words: Vec<u64>,
        bits: usize,
        padded: bool,
    },
}

impl<'a> Blocks<'a> {
    fn read(section: Tag<'a>) -> Result<Option<Self>> {
        let [states, old_names, old_data, ids, add] =
            section.map_fields(["block_states", "Palette", "BlockStates", "Blocks", "Add"])?;
        // 1.18 起名称和索引装进 block_states。仅照明区段没有方块数据。
        let (names, data) = if let Some(states) = states {
            let [names, data] = states.map_fields(["palette", "data"])?;
            (names.context("区段缺少调色板。")?, data)
        } else if let Some(names) = old_names {
            (names, old_data)
        } else if let Some(ids) = ids {
            let low = ids.map_array(7)?;
            let high = add.map(|t| t.map_array(7)).transpose()?;
            ensure!(
                low.len() == 4096 && high.is_none_or(|a| a.len() == 2048),
                "方块编号长度无效。"
            );
            return Ok(Some(Self::Numeric(low, high)));
        } else {
            ensure!(old_data.is_none(), "区段缺少 Palette。");
            return Ok(None);
        };

        // 名称只解码一次，逐格查询时直接使用颜色表。
        let mut palette = Vec::new();
        for record in names.map_records(4096)? {
            let id = record.get("Name")?.context("调色板缺少名称。")?.text()?;
            // 显示可以复用同名材质的配色，但其他命名空间的同名方块不代表原版基岩。
            palette.push(SurfaceBlock {
                color: paint(&id),
                bedrock: matches!(id.as_str(), "minecraft:bedrock" | "bedrock"),
            });
        }
        ensure!(!palette.is_empty(), "区段调色板为空。");
        if palette.len() == 1 {
            return Ok(Some(Self::Uniform(palette[0])));
        }

        // 每个索引至少四位。1.16 前连续跨 long，之后每个 long 末尾的零头直接跳过。
        // 用精确字数识别布局，兼容同一世界中尚未升级的区块；两者等长时读取方式等价。
        let bits = (usize::BITS - (palette.len() - 1).leading_zeros()).max(4) as usize;
        let bytes = data.context("区段缺少方块索引。")?.map_array(12)?;
        let padded = bytes.len() == 4096_usize.div_ceil(64 / bits) * 8;
        ensure!(
            padded || bytes.len() == 4096 * bits / 8,
            "方块索引长度异常。"
        );
        let words = bytes
            .chunks_exact(8)
            .map(|s| u64::from_be_bytes(s.try_into().expect("已按八字节分组")))
            .collect();
        Ok(Some(Self::Indexed {
            palette,
            words,
            bits,
            padded,
        }))
    }

    fn at(&self, i: usize) -> Result<SurfaceBlock> {
        match self {
            Self::Uniform(block) => Ok(*block),
            Self::Numeric(low, high) => {
                let extra = high.map_or(0, |a| (a[i / 2] >> (4 * (i % 2))) & 15);
                // 先合并高位再判断，扩展编号的低八位也可能恰好是 7。
                let id = u16::from(low[i]) | (u16::from(extra) << 8);
                Ok(SurfaceBlock {
                    color: numeric(id),
                    bedrock: id == 7,
                })
            }
            Self::Indexed {
                words,
                palette,
                bits,
                padded,
            } => {
                let bits = *bits;
                let per_word = 64 / bits;
                let (word, shift) = if *padded {
                    (i / per_word, i % per_word * bits)
                } else {
                    (i * bits / 64, i * bits % 64)
                };
                // NBT 数字是大端字节序，但 long 内部先使用最低有效位。
                let mut index = words[word] >> shift;
                if shift + bits > 64 {
                    index |= words[word + 1] << (64 - shift);
                }
                palette
                    .get(index as usize & ((1 << bits) - 1))
                    .copied()
                    .context("方块索引越界。")
            }
        }
    }
}

/// 逐列从高往低找首个有颜色的方块。水面记录真实高度，最多再向下看十二格。
pub(super) fn decode(bytes: &[u8], key: Key) -> Result<Box<Surface>> {
    columns(bytes, key, false)
}

/// 下界地表是顶层基岩之下第一个开放空间的地面。主世界与末地仍取露天地表。
pub(super) fn surface(bytes: &[u8], key: Key, dimension: Dimension) -> Result<Box<Surface>> {
    if dimension == Dimension::Nether {
        columns(bytes, key, true)
    } else {
        decode(bytes, key)
    }
}

fn columns(bytes: &[u8], key: Key, nether: bool) -> Result<Box<Surface>> {
    let root = Tag::root(bytes)?;
    let level = root.get("Level")?.unwrap_or(root);
    let [x, z, recent, early] = level.map_fields(["xPos", "zPos", "sections", "Sections"])?;
    for (pos, expected) in [(x, key.0), (z, key.1)] {
        if let Some(pos) = pos {
            ensure!(
                pos.number()? == i64::from(expected),
                "区块坐标和区域索引不一致。"
            );
        }
    }

    // 区段 Y 是有符号值，零以下的洞穴和低洼地同样参与地表计算。
    let mut sections = Vec::new();
    for section in recent
        .or(early)
        .context("区块没有地形区段。")?
        .map_records(256)?
    {
        let y = section.get("Y")?.context("区段缺少高度。")?.number()?;
        sections.push((i16::try_from(y)?, section));
    }
    sections.sort_unstable_by_key(|(y, _)| std::cmp::Reverse(*y));
    let mut samples = Box::new([Sample::default(); 256]);
    let mut depth = [0_u8; 256];
    let mut done = [false; 256];
    let mut remaining = 256;
    // 只在确实读到顶层基岩时才穿过天花板；没有封顶的自定义下界仍能看到正常地面。
    let mut covered = [false; 256];
    let mut previous = None;
    for (y, section) in sections {
        if nether && y > 7 {
            continue;
        }
        if nether && previous.is_some_and(|above: i16| above.checked_sub(1) != Some(y)) {
            // 省略的整段空气也会结束顶层连续的实心岩层。
            covered.fill(false);
        }
        previous = Some(y);
        let Some(blocks) = Blocks::read(section)? else {
            covered.fill(false);
            continue;
        };
        if matches!(&blocks, Blocks::Uniform(block) if block.color == AIR) {
            covered.fill(false);
            continue;
        }
        for column in 0..256 {
            if done[column] {
                continue;
            }
            // Java 区段的线性下标为 YZX，横向 X 变化最快。
            for local in (0..16).rev() {
                let SurfaceBlock { color, bedrock } = blocks.at(local * 256 + column)?;
                if nether {
                    if y == 7 && local == 15 && bedrock {
                        covered[column] = true;
                    }
                    if covered[column] {
                        covered[column] = color != AIR;
                        continue;
                    }
                }
                if color == AIR && depth[column] == 0 {
                    continue;
                }
                if depth[column] == 0 {
                    samples[column] = Sample {
                        height: i32::from(y) * 16 + local as i32,
                        color,
                    };
                }
                if color == WATER {
                    depth[column] += 1;
                    if depth[column] < 12 {
                        continue;
                    }
                }
                done[column] = true;
                remaining -= 1;
                break;
            }
        }
        if remaining == 0 {
            break;
        }
    }
    for (sample, d) in samples.iter_mut().zip(depth) {
        if d > 0 {
            sample.color = Color32::from_rgb(68 - d * 3, 159 - d * 6, 210 - d * 4);
        }
    }
    Ok(samples)
}

#[test]
fn world_preview_negative_y() -> Result<()> {
    // 在内存中构造一个只有一层石头区段的 Java 区块，区段 Y=-1，顶面应恰好在 -1。
    let mut chunk = b"\x0a\0\0\x09\0\x08sections\x0a\0\0\0\x01".to_vec();
    chunk.extend_from_slice(b"\x01\0\x01Y\xff\x0a\0\x0cblock_states");
    chunk.extend_from_slice(b"\x09\0\x07palette\x0a\0\0\0\x01");
    chunk.extend_from_slice(b"\x08\0\x04Name\0\x0fminecraft:stone\0\0\0\0");
    let surface = decode(&chunk, (0, 0))?;
    assert!(
        surface
            .iter()
            .all(|s| s.height == -1 && s.color == paint("minecraft:stone"))
    );
    // 截断的区块不能被当成已成功读取的地形。
    assert!(decode(&chunk[..chunk.len() - 2], (0, 0)).is_err());
    Ok(())
}

#[test]
fn nether_preview_looks_below_the_roof() -> Result<()> {
    // 同一份区块在主世界仍应显示顶层，在下界则穿过连续屋顶和空气，落到真正的洞穴地面。
    let mut chunk = b"\x0a\0\0\x09\0\x08Sections\x0a\0\0\0\x01".to_vec();
    chunk.extend_from_slice(b"\x01\0\x01Y\x07\x07\0\x06Blocks\0\0\x10\0");
    let mut blocks = [0; 4096];
    blocks[15 * 256..].fill(7);
    // 第一列人为放置与基岩同色的黑曜石；它仍是可见建筑，不能被当成屋顶过滤。
    blocks[15 * 256] = 49;
    blocks[14 * 256..15 * 256].fill(87);
    blocks[4 * 256..5 * 256].fill(87);
    chunk.extend_from_slice(&blocks);
    chunk.extend_from_slice(&[0, 0]);
    assert_eq!(surface(&chunk, (0, 0), Dimension::Overworld)?[0].height, 127);
    let lower = surface(&chunk, (0, 0), Dimension::Nether)?;
    assert_eq!(lower[0].height, 127);
    assert!(lower[1..].iter().all(|sample| sample.height == 116 && sample.color == paint("netherrack")));
    Ok(())
}
