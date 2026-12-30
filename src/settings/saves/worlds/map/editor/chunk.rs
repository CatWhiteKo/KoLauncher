//! 只处理解压后的现代 Java 区块。所有改动先留在内存中，任一区段校验失败都不返回半成品。
use super::*;
use std::collections::{BTreeSet, HashMap, HashSet};

mod palette;
pub(super) mod volume;
use palette::Blocks;

// 与地图读取端的解压上限一致，避免写回一个随后连预览也无法再次打开的区块。
use storage::CHUNK_LIMIT;
const CELLS: usize = 16 * 16 * 16;

/// 预览和落盘共用同一次计算。只计入真实变动和命中的受保护位置。
pub(super) struct Delta {
    pub bytes: Option<Vec<u8>>,
    pub changed: usize,
    pub protected: usize,
}

/// 原始复合按磁盘顺序保留。上下边界可能还有只存光照的区段，不能把它们视为空气。
struct Section<'a> {
    y: i32,
    raw: Tag<'a>,
    states: Option<Tag<'a>>,
}

struct Chunk<'a> {
    root: Tag<'a>,
    sections: Vec<Section<'a>>,
    heightmaps: Option<Tag<'a>>,
    // 三张表的记录都使用世界方块坐标。仅编辑时读取它们，吸管不需要解出保护集合。
    records: [Option<Tag<'a>>; 3],
}

/// 根坐标、方块实体及计划刻坐标都是 TAG_Int。拒绝缺失、重复或会被游戏截断的值。
fn coordinate(value: Option<Tag<'_>>, field: &str) -> Result<i32> {
    let tag = value.with_context(|| format!("缺少坐标字段 {field}。"))?;
    ensure!(tag.kind() == 3, "坐标字段 {field} 不是 TAG_Int。");
    Ok(i32::try_from(tag.number()?)?)
}

/// 区段线性顺序为 YZX。欧几里得余数让 -1 落到局部坐标 15，三轴都遵循同一个规则。
fn index([x, y, z]: [i32; 3]) -> usize {
    (y.rem_euclid(16) * 256 + z.rem_euclid(16) * 16 + x.rem_euclid(16)) as usize
}

impl<'a> Chunk<'a> {
    /// 先验证根、坐标和整段请求范围，再允许读取方块。绝不对缺失的 Y 层补空气或生成新区段。
    fn read(bytes: &'a [u8], key: Key, min_y: i32, max_y: i32) -> Result<Self> {
        // 先限制有符号字节能表示的区段范围，避免极端的输入坐标引发大范围遍历或计数溢出。
        let first = min_y.div_euclid(16);
        let last = max_y.div_euclid(16);
        ensure!(
            min_y <= max_y && i8::try_from(first).is_ok() && i8::try_from(last).is_ok(),
            "Y={min_y} 至 {max_y} 超出区段 Y 可表示的范围。"
        );
        Self::read_sections(bytes, key, &(first..=last).collect())
    }

    /// 框选传入连续区段，直接拆放只要求清单涉及的区段。根、坐标、版本及完整生成检查完全共用。
    fn read_sections(bytes: &'a [u8], key: Key, required: &BTreeSet<i32>) -> Result<Self> {
        let &first = required.first().context("没有指定需要读取的方块区段。")?;
        ensure!(
            required.iter().all(|&y| i8::try_from(y).is_ok()),
            "请求的区段 Y 超出有符号字节范围。"
        );
        ensure!(bytes.len() <= CHUNK_LIMIT, "解压后的区块超过 8 MiB。");
        let root = Tag::root(bytes)?;
        let [
            x,
            z,
            status,
            list,
            level,
            old,
            version,
            bottom,
            maps,
            entities,
            blocks,
            fluids,
        ] = root.map_fields([
            "xPos",
            "zPos",
            "Status",
            "sections",
            "Level",
            "Sections",
            "DataVersion",
            "yPos",
            "Heightmaps",
            "block_entities",
            "block_ticks",
            "fluid_ticks",
        ])?;

        // 现代区块在根下直接保存 sections。21w43a（2844）以前的区块必须由游戏先升级。
        ensure!(
            level.is_none() && old.is_none(),
            "只支持根下有 sections 的现代区块，请先在游戏中完成区块升级。"
        );
        let list = list.context("区块缺少现代 sections，请先在游戏中生成或升级区块。")?;
        if let Some(version) = version {
            ensure!(
                version.kind() == 3 && version.number()? >= 2844,
                "区块 DataVersion 无效或早于现代 sections 格式。"
            );
        }
        ensure!(
            (coordinate(x, "xPos")?, coordinate(z, "zPos")?) == key,
            "区块坐标与区域索引 ({}, {}) 不一致。",
            key.0,
            key.1
        );
        let status = status
            .context("缺少 Status，无法确认区块是否已完整生成。")?
            .text()?;
        ensure!(
            matches!(status.as_str(), "full" | "minecraft:full"),
            "区块尚未完整生成（Status 为 {status}）。"
        );

        if let Some(bottom) = bottom {
            let bottom = coordinate(Some(bottom), "yPos")?;
            ensure!(
                i8::try_from(bottom).is_ok() && first >= bottom,
                "区段 Y={first} 低于区块的有效区段范围，或 yPos 无效。"
            );
        }

        // 不假设区段连续或已排序。重复 Y 会使读取与游戏实际采用的区段产生歧义。
        let mut sections = Vec::new();
        let mut seen = HashSet::new();
        for raw in list.map_records(256)? {
            let [y, states, palette, data, ids] =
                raw.map_fields(["Y", "block_states", "Palette", "BlockStates", "Blocks"])?;
            let y = y.context("区段缺少 Y。")?;
            ensure!(y.kind() == 1, "区段 Y 必须是有符号字节。");
            let y = i32::try_from(y.number()?)?;
            ensure!(seen.insert(y), "区段 Y={y} 重复。");
            ensure!(
                palette.is_none() && data.is_none() && ids.is_none(),
                "区段 Y={y} 含旧版方块数据，请先在游戏中升级区块。"
            );
            if required.contains(&y) {
                ensure!(
                    states.is_some_and(|tag| tag.kind() == 10),
                    "Y={} 至 {} 的区段没有有效的 block_states，无法确定方块。",
                    y * 16,
                    y * 16 + 15
                );
            }
            sections.push(Section { y, raw, states });
        }
        for &y in required {
            ensure!(
                seen.contains(&y),
                "Y={} 至 {} 的区段尚未生成或已缺失。",
                y * 16,
                y * 16 + 15
            );
        }
        Ok(Self {
            root,
            sections,
            heightmaps: maps,
            records: [entities, blocks, fluids],
        })
    }

    /// 保守处理已排定的红石、重力和液体更新。对应格保持原状，三张表连同模组数据均原样保留。
    fn protected(&self, key: Key, bounds: Selection) -> Result<HashSet<[i32; 3]>> {
        let mut positions = HashSet::new();
        let names = ["block_entities", "block_ticks", "fluid_ticks"];
        for (name, list) in names.into_iter().zip(self.records) {
            let Some(list) = list else { continue };
            // 每条记录至少有三个单字符命名的 TAG_Int 和一个 End。按真实字节数约束分配，
            // 防止大量空复合在尚未检查坐标前被展开成远大于区块本身的切片表。
            let records = list
                .map_records(list.payload().len() / 25)
                .with_context(|| format!("{name} 列表格式或长度无效。"))?;
            for record in records {
                let [x, y, z] = record.map_fields(["x", "y", "z"])?;
                let x = coordinate(x, "x")?;
                let y = coordinate(y, "y")?;
                let z = coordinate(z, "z")?;
                ensure!(
                    (x.div_euclid(16), z.div_euclid(16)) == key,
                    "{name} 的位置 ({x}, {y}, {z}) 不属于本区块。"
                );
                // 同一格可同时有实体和多个计划刻。先按世界坐标去重，统计时只计一次。
                let pos = [x, y, z];
                if (0..3).all(|axis| (bounds.min[axis]..=bounds.max[axis]).contains(&pos[axis])) {
                    positions.insert(pos);
                }
            }
        }
        Ok(positions)
    }

    /// 只有确认发生方块变化后才重写区段。光会跨区段传播，所以也清除未编辑区段的旧光照。
    fn encode(&self, bytes: &[u8], edits: &[Option<Vec<u8>>]) -> Result<Vec<u8>> {
        ensure!(edits.len() == self.sections.len(), "区段改写数量不一致。");
        let mut list = vec![10]; // TAG_List 的元素类型为 TAG_Compound，元素不带名字。
        list.extend_from_slice(&i32::try_from(self.sections.len())?.to_be_bytes());
        for (section, edit) in self.sections.iter().zip(edits) {
            let mut fields = vec![("BlockLight", None), ("SkyLight", None)];
            if let Some(states) = edit {
                fields.push(("block_states", Some((10, states.as_slice()))));
            }
            let payload = section.raw.rewrite(&fields)?;
            ensure!(
                payload.len() <= CHUNK_LIMIT - list.len(),
                "修改后的区段列表超过 8 MiB。"
            );
            list.extend_from_slice(&payload);
        }

        // 只使原版高度图失效，保留 Heightmaps 中未知的模组字段。游戏加载时补算缺少的图。
        let maps = self
            .heightmaps
            .map(|tag| {
                tag.rewrite(&[
                    ("WORLD_SURFACE", None),
                    ("WORLD_SURFACE_WG", None),
                    ("OCEAN_FLOOR", None),
                    ("OCEAN_FLOOR_WG", None),
                    ("MOTION_BLOCKING", None),
                    ("MOTION_BLOCKING_NO_LEAVES", None),
                ])
            })
            .transpose()?;
        let maps = maps.as_deref().filter(|payload| payload.len() > 1);
        let root = self.root.rewrite(&[
            ("sections", Some((9, &list))),
            ("Heightmaps", maps.map(|payload| (10, payload))),
            ("isLightOn", None),
        ])?;

        // with_root 复用原根名并按完整文件重新解析，验证所有列表长度、嵌套深度及结束标签。
        let out = nbt::with_root(bytes, &root)?;
        ensure!(out.len() <= CHUNK_LIMIT, "修改后的区块超过 8 MiB。");
        Ok(out)
    }

    /// 根解析只能验证 NBT 边界。逐段检查重打包后的位宽、数组长度与索引，拒绝带着坏区段覆盖原区块。
    /// 直接拆放还要逐格核对结果，确保同一批次中的不同目标没有因编号重排而串位。
    fn verify(
        &self,
        changes: Option<&region::ChunkChanges<'_>>,
        brush: Option<&Brush>,
    ) -> Result<()> {
        for section in &self.sections {
            let Some(states) = section.states else {
                continue;
            };
            let blocks = Blocks::read(states)
                .with_context(|| format!("写回校验失败，区段 Y={} 的方块数据无效。", section.y))?;
            if let Some(points) = changes.and_then(|by_y| by_y.get(&section.y)) {
                for &(pos, change) in points {
                    ensure!(
                        blocks.name(index(pos)) == draft_target(pos, change, brush),
                        "方块 {pos:?} 写回校验失败，目标材料不一致。"
                    );
                }
            }
        }
        Ok(())
    }
}

/// 吸管和水平切片共用读取入口，严格要求指定 Y 的区段存在且包含有效的现代调色板。
/// 返回的方块数据只借用原始 NBT，其他区段的切片索引在此处即可释放。
fn layer(bytes: &[u8], key: Key, y: i32) -> Result<Blocks<'_>> {
    let chunk = Chunk::read(bytes, key, y, y)?;
    let states = chunk
        .sections
        .into_iter()
        .find(|section| section.y == y.div_euclid(16))
        .and_then(|section| section.states)
        .with_context(|| format!("Y={y} 没有有效方块区段。"))?;
    Blocks::read(states).with_context(|| format!("无法读取 Y={y} 的方块。"))
}

/// 取真实方块名，不经过地表颜色映射，也不把洞穴空气、流体或模组方块合并成其他名称。
pub(super) fn sample(bytes: &[u8], key: Key, position: [i32; 3]) -> Result<String> {
    let [x, y, z] = position;
    ensure!(
        (x.div_euclid(16), z.div_euclid(16)) == key,
        "取样位置 ({x}, {y}, {z}) 不属于指定区块。"
    );
    let blocks = layer(bytes, key, y)?;
    Ok(blocks.name(index(position)).to_owned())
}

/// 切片展示实际占用情况。只将原版三种空气留空，不能因模组注册名的路径相同而误判。
fn slice_color(id: &str) -> Color32 {
    if matches!(
        id.strip_prefix("minecraft:").unwrap_or(id),
        "air" | "cave_air" | "void_air"
    ) {
        return Color32::TRANSPARENT;
    }

    // 可放置方块与材料选择器保持一致。地表图会忽略火把、玻璃板等，切片中要给它们可见的颜色。
    let color = if materials::allowed(id) {
        materials::color(id)
    } else {
        terrain::paint(id)
    };
    if color.a() == 0 {
        Color32::from_rgb(144, 167, 191)
    } else {
        color
    }
}

/// 只读目标高度的 16×16 个方块，即使遇到空气也不向下穿透。每列的高度均为原始世界坐标。
pub(super) fn slice(bytes: &[u8], key: Key, y: i32) -> Result<Box<terrain::Surface>> {
    let blocks = layer(bytes, key, y)?;
    // YZX 布局中同一水平层的 256 格连续排列，列号正好等于 z * 16 + x。
    let first = index([0, y, 0]);
    let mut colors = HashMap::new();
    let surface = std::array::from_fn(|column| {
        // 按切片中实际出现的名称缓存颜色，同一方块的多个属性组合只查一次材料表。
        let id = blocks.name(first + column);
        let color = *colors.entry(id).or_insert_with(|| slice_color(id));
        terrain::Sample { height: y, color }
    });
    Ok(Box::new(surface))
}

/// 将跨区块的闭区间裁到当前区块。
/// 先确认区块号能还原成 i32 世界坐标，再算末端坐标。
fn clip(bounds: &mut Selection, axis: usize, chunk: i32) -> Result<()> {
    let start = chunk
        .checked_mul(16)
        .context("区块坐标超出方块坐标范围。")?;
    // start 为 16 的整倍数，最大值为 i32::MAX - 15。
    bounds.min[axis] = bounds.min[axis].max(start);
    bounds.max[axis] = bounds.max[axis].min(start + 15);
    ensure!(
        bounds.min[axis] <= bounds.max[axis],
        "选区与指定区块没有交集。"
    );
    Ok(())
}

/// 私有状态、未知方块和保护记录只传递类别，防止箱子内容、指令、模组数据等离开区块解码层。
pub(super) enum BlueprintCell<'a> {
    Protected,
    Unsupported,
    Air(&'a str),
    Solid(&'a str),
}

/// 采集和放置复核共用严格的现代区块解析，绝不以地表颜色、图标或三维窗口的缺省编号推测存档。
pub(super) fn visit_blueprint(
    bytes: &[u8],
    key: Key,
    mut bounds: Selection,
    job: &Job,
    mut visit: impl FnMut([i32; 3], BlueprintCell<'_>) -> Result<()>,
) -> Result<()> {
    // 先裁剪水平交集；缺失区段、重复字段和未生成区块均中止整次操作，不自动补空气。
    clip(&mut bounds, 0, key.0)?;
    clip(&mut bounds, 2, key.1)?;
    let chunk = Chunk::read(bytes, key, bounds.min[1], bounds.max[1])?;
    // 通用读取器只在版本存在时校验其类型和下限。蓝图跨世界复建前还必须确认版本确实存在。
    // 若现代区段混入旧版保护表，不能把未被 protected 解析的实体或计划刻当成可覆盖的普通格。
    let [version, legacy @ ..] = chunk.root.map_fields([
        "DataVersion",
        "TileEntities",
        "TileTicks",
        "LiquidTicks",
        "ToBeTicked",
        "LiquidsToBeTicked",
    ])?;
    ensure!(
        version.is_some() && legacy.iter().all(Option::is_none),
        t(
            "区块缺少版本或混有旧版实体、计划刻，已阻止蓝图操作。",
            "Missing chunk version or legacy entity/tick data. Blueprint operation blocked.",
        )
    );
    let protected = chunk.protected(key, bounds)?;
    for section in &chunk.sections {
        let base = section.y * 16;
        let first = bounds.min[1].max(base);
        let last = bounds.max[1].min(base + 15);
        if first > last {
            continue;
        }
        job.check()?;
        let blocks = Blocks::read(section.states.context(t(
            "蓝图范围内缺少方块状态。",
            "Missing block states in the blueprint area.",
        ))?)?;
        let ordinary = blocks.blueprint_states()?;
        // 保护表优先于名称和状态；即使原文写的是空气或石头，也不能覆盖该位置的实体或计划刻。
        for height in first..=last {
            for depth in bounds.min[2]..=bounds.max[2] {
                for column in bounds.min[0]..=bounds.max[0] {
                    let point = [column, height, depth];
                    let slot = index(point);
                    let cell = if protected.contains(&point) {
                        BlueprintCell::Protected
                    } else if !ordinary[blocks.cells[slot]] {
                        BlueprintCell::Unsupported
                    } else {
                        match blocks.name(slot) {
                            name @ ("minecraft:air" | "minecraft:cave_air" | "minecraft:void_air") => {
                                BlueprintCell::Air(name)
                            }
                            name => BlueprintCell::Solid(name),
                        }
                    };
                    visit(point, cell)?;
                }
            }
        }
    }
    Ok(())
}

/// 对选区内的方块执行填充或按名称替换。未命中的属性、受保护的位置和选区之外的状态都不变。
pub(super) fn apply(
    bytes: &[u8],
    key: Key,
    brush: &Brush,
    mut mark: impl FnMut([i32; 3], bool),
) -> Result<Delta> {
    let mut bounds = brush.bounds;
    clip(&mut bounds, 0, key.0)?;
    clip(&mut bounds, 2, key.1)?;
    let [x0, y0, z0] = bounds.min;
    let [x1, y1, z1] = bounds.max;
    let chunk = Chunk::read(bytes, key, y0, y1)?;
    let protected = chunk.protected(key, bounds)?;
    let target = palette::target(&brush.target)?;
    let mut delta = Delta {
        bytes: None,
        changed: 0,
        protected: 0,
    };

    // 暂存各区段改写后的 block_states，直到确认有变化才重建外层 NBT 和清理派生缓存。
    let mut edits = Vec::with_capacity(chunk.sections.len());
    for section in &chunk.sections {
        let base = section.y * 16;
        let low = y0.max(base);
        let high = y1.min(base + 15);
        if low > high {
            edits.push(None);
            continue;
        }
        let states = section.states.context("选区缺少方块区段。")?;
        let mut blocks = Blocks::read(states)
            .with_context(|| format!("Y={base} 至 {} 的方块数据无效。", base + 15))?;
        let before = delta.changed;
        // 每种状态仅比较一次资源名。选择结果仍按原调色板索引记录，不合并同名状态。
        let (matches, replacement) = blocks.plan(brush)?;
        for y in low..=high {
            for z in z0..=z1 {
                for x in x0..=x1 {
                    let pos = [x, y, z];
                    let cell = index(pos);
                    let slot = &mut blocks.cells[cell];
                    if !matches[*slot] {
                        continue;
                    }
                    if protected.contains(&pos) {
                        delta.protected += 1;
                        mark(pos, true);
                        continue;
                    }
                    *slot = replacement;
                    delta.changed += 1;
                    mark(pos, false);
                }
            }
        }
        edits.push(if delta.changed == before {
            None
        } else {
            Some(blocks.encode(states, &target)?)
        });
    }
    if delta.changed != 0 {
        let out = chunk.encode(bytes, &edits)?;
        Chunk::read(&out, key, y0, y1)?.verify(None, None)?;
        delta.bytes = Some(out);
    }
    Ok(delta)
}

/// 先以草稿目标作为可见方块，再按用户原始框选判断。输出校验也要对照这个最终名称。
fn draft_target<'a>(
    pos: [i32; 3],
    change: &'a region::Change,
    brush: Option<&'a Brush>,
) -> &'a str {
    if let Some(brush) = brush
        && (0..3).all(|i| (brush.bounds.min[i]..=brush.bounds.max[i]).contains(&pos[i]))
        && palette::matches_brush(brush, &change.target)
    {
        return &brush.target;
    }
    &change.target
}

/// 直接拆放对每个清单项都有明确的前置条件。任一条件失效，整个区块都不向上层交付补丁。
pub(super) fn direct(
    bytes: &[u8],
    key: Key,
    bounds: Selection,
    changes: &region::ChunkChanges<'_>,
) -> Result<Delta> {
    let delta = edit_draft(bytes, key, bounds, changes, None, |_, _| {})?;
    ensure!(delta.changed > 0, "当前区块没有可提交的拆放记录。");
    Ok(delta)
}

/// 框选与草稿同在一个区块时只写一次。回调中的 Some 是最终材料，None 表示受保护的框选命中。
pub(super) fn combined(
    bytes: &[u8],
    key: Key,
    bounds: Selection,
    changes: &region::ChunkChanges<'_>,
    brush: &Brush,
    mark: impl FnMut([i32; 3], Option<&str>),
) -> Result<Delta> {
    edit_draft(bytes, key, bounds, changes, Some(brush), mark)
}

/// 用原区块核实全部草稿，再按区段收集最终目标。联合包围盒只用于校验坐标和收集保护格。
fn edit_draft(
    bytes: &[u8],
    key: Key,
    bounds: Selection,
    changes: &region::ChunkChanges<'_>,
    brush: Option<&Brush>,
    mut mark: impl FnMut([i32; 3], Option<&str>),
) -> Result<Delta> {
    // 对完整解压 NBT 只计算一次指纹，再与每一项比较。不能只信第一项，清单可能跨多次取样。
    let fingerprint = region::digest(bytes);
    for &(pos, change) in changes.values().flatten() {
        ensure!(
            change.fingerprint == fingerprint,
            "方块 {pos:?} 所在区块的指纹已改变，请刷新三维视图后重新拆放。"
        );
    }

    // 框选要求覆盖的所有区段完整，离散草稿只要求所在区段。两者之间不额外要求生成。
    let mut required: BTreeSet<_> = changes.keys().copied().collect();
    let mut area = brush.map(|brush| brush.bounds);
    if let Some(area) = &mut area {
        clip(area, 0, key.0)?;
        clip(area, 2, key.1)?;
        // 展开闭区间前先限制区段编号，避免异常高度导致无界分配。
        let first = area.min[1].div_euclid(16);
        let last = area.max[1].div_euclid(16);
        ensure!(
            area.min[1] <= area.max[1] && i8::try_from(first).is_ok() && i8::try_from(last).is_ok(),
            "框选高度超出区段坐标范围。"
        );
        required.extend(first..=last);
    }
    let chunk = Chunk::read_sections(bytes, key, &required)?;
    let protected = chunk.protected(key, bounds)?;
    let mut edits = vec![None; chunk.sections.len()];
    let mut delta = Delta {
        bytes: None,
        changed: 0,
        protected: 0,
    };
    for (ordinal, section) in chunk.sections.iter().enumerate() {
        if !required.contains(&section.y) {
            continue;
        }
        let states = section.states.context("编辑位置缺少方块区段。")?;
        let blocks = Blocks::read(states)
            .with_context(|| format!("区段 Y={} 的方块数据无效。", section.y))?;
        let points = changes
            .get(&section.y)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut replacements = Vec::with_capacity(points.len());
        // 即使草稿最终还原，也占住这一格，避免随后按磁盘上的原方块再匹配一遍。
        let mut drafted = [false; CELLS];

        // 世界坐标先核对归属，再计算局部下标，防止相隔 16 格的坐标映射到错误的区段或区块。
        for &(pos @ [x, y, z], change) in points {
            ensure!(
                (x.div_euclid(16), z.div_euclid(16)) == key
                    && y.div_euclid(16) == section.y
                    && (0..3).all(|i| (bounds.min[i]..=bounds.max[i]).contains(&pos[i])),
                "方块 {pos:?} 与拆放计划的区块、区段或范围不一致。"
            );
            let cell = index(pos);
            let original = blocks.name(cell);
            ensure!(
                original == change.original,
                "方块 {pos:?} 的原值与取样记录不符，预期为 {}，当前为 {original}。",
                change.original
            );
            ensure!(
                !protected.contains(&pos),
                "方块 {pos:?} 受保护，存在方块实体或已排定的方块、流体更新，无法拆放。"
            );
            // 在指纹、原值、保护校验全部通过后才能抵消。还原时沿用原索引及其全部属性。
            drafted[cell] = true;
            let target = draft_target(pos, change, brush);
            if target != original {
                replacements.push((cell, target));
                mark(pos, Some(target));
            }
        }

        // 其余格的可见状态就是原状态。只遍历真实框选与本区段的交集，遵循二维框选的保护规则。
        if let (Some(area), Some(brush)) = (area, brush) {
            let base = section.y * 16;
            for y in area.min[1].max(base)..=area.max[1].min(base + 15) {
                for z in area.min[2]..=area.max[2] {
                    for x in area.min[0]..=area.max[0] {
                        let pos = [x, y, z];
                        let cell = index(pos);
                        if drafted[cell] || !palette::matches_brush(brush, blocks.name(cell)) {
                            continue;
                        }
                        if protected.contains(&pos) {
                            delta.protected += 1;
                            mark(pos, None);
                            continue;
                        }
                        replacements.push((cell, brush.target.as_str()));
                        mark(pos, Some(&brush.target));
                    }
                }
            }
        }

        // 只有最终变化的材料才分配编号。每个区段至多重打包一次，未变化的区段沿用原方块载荷。
        if !replacements.is_empty() {
            edits[ordinal] = Some(blocks.encode_sparse(states, &replacements)?);
            delta.changed += replacements.len();
        }
    }

    // 全部抵消时不清理高度图、光照，也不产生压缩补丁。其余区块读回后再逐一核对草稿最终名称。
    if delta.changed != 0 {
        let out = chunk.encode(bytes, &edits)?;
        Chunk::read_sections(&out, key, &required)?.verify(Some(changes), brush)?;
        delta.bytes = Some(out);
    }
    Ok(delta)
}
