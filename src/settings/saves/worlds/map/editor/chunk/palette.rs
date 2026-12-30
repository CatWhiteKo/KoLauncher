//! 一个区段只展开 4096 个索引。原始调色板项一直借用输入切片，不按名称重建方块状态。
use super::*;
use std::collections::BTreeMap;

/// TAG_Compound 的无头载荷。Java 的状态值是 TAG_String，布尔值也要写成文字。
const SNOWY_FALSE: &[u8] = b"\x08\0\x05snowy\0\x05false\0";

/// 框选始终按当前可见的完整注册名匹配，包含该名称的所有属性组合。同名方块不重置属性。
pub(super) fn matches_brush(brush: &Brush, visible: &str) -> bool {
    visible != brush.target
        && brush
            .source
            .as_deref()
            .is_none_or(|source| source == visible)
}

/// 只为父模块已经筛选的安全目标构造新状态。资源名限用 ASCII，字节数即修改版 UTF-8 长度。
pub(super) fn target(name: &str) -> Result<Vec<u8>> {
    let (namespace, path) = name.split_once(':').context("目标方块缺少命名空间。")?;
    let valid =
        |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-' | b'.');
    ensure!(
        !namespace.is_empty()
            && namespace.bytes().all(valid)
            && !path.is_empty()
            && path.bytes().all(|c| valid(c) || c == b'/'),
        "目标方块的资源名无效。"
    );
    let len = u16::try_from(name.len()).context("目标方块名称过长。")?;
    let mut out = b"\x08\0\x04Name".to_vec();
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(name.as_bytes());

    // 不从现有同名草方块复制属性，防止把 snowy=true 扩散到新填充的格子。
    if name == "minecraft:grass_block" {
        out.extend_from_slice(b"\x0a\0\x0aProperties");
        out.extend_from_slice(SNOWY_FALSE);
    }
    out.push(0); // 结束整个调色板项，内部的 Properties 已有自己的 End。
    Ok(out)
}

/// 多值调色板每格至少四位。只在长度已验证为 1..=4096 时调用，位宽最大为 12。
fn bits(count: usize) -> usize {
    (usize::BITS - (count - 1).leading_zeros()).max(4) as usize
}

/// 解包只接受现代 padded long。一个索引绝不跨两个 long，每个 long 最高处的剩余位跳过。
fn unpack(count: usize, data: Option<Tag<'_>>) -> Result<Vec<usize>> {
    let mut cells = vec![0; CELLS];
    let data = data.map(|tag| tag.map_array(12)).transpose()?;
    // 单值区段通常没有 data。若确实给出了非空数组，也必须逐项证明所有索引都是零。
    if count == 1 && data.is_none_or(|bytes| bytes.is_empty()) {
        return Ok(cells);
    }
    let data = data.context("多值调色板缺少 block_states.data。")?;
    let width = bits(count);
    let per_word = 64 / width;
    let words = CELLS.div_ceil(per_word);
    ensure!(
        data.len() == words * 8,
        "方块索引长度无效，{count} 个状态应有 {words} 个 long，实际为 {}。",
        data.len() / 8
    );

    // NBT 的字节序为大端，单个 long 内按低位到高位读取。末组只读剩余的真实格子。
    let mask = (1_u64 << width) - 1;
    for (group, raw) in cells.chunks_mut(per_word).zip(data.chunks_exact(8)) {
        let mut word = u64::from_be_bytes(raw.try_into()?);
        for cell in group {
            let index = (word & mask) as usize;
            ensure!(index < count, "方块索引 {index} 超出调色板范围。");
            *cell = index;
            word >>= width;
        }
    }
    Ok(cells)
}

/// 按最终调色板长度重打包，处理 16→17 等位宽变化。只有一个状态时省略整个 data 标签。
fn pack(cells: &[usize], count: usize) -> Result<Option<Vec<u8>>> {
    ensure!(
        cells.len() == CELLS && (1..=CELLS).contains(&count),
        "区段或调色板长度无效。"
    );
    ensure!(
        cells.iter().all(|&index| index < count),
        "重排后的方块索引越界。"
    );
    if count == 1 {
        return Ok(None);
    }
    let width = bits(count);
    let per_word = 64 / width;
    let words = CELLS.div_ceil(per_word);
    let mut data = Vec::with_capacity(4 + words * 8);
    data.extend_from_slice(&i32::try_from(words)?.to_be_bytes());
    for group in cells.chunks(per_word) {
        // 逆序移入，组内首项落到最低位。每组从零开始，末组和每个 long 的高位自然补零。
        let mut word = 0_u64;
        for &index in group.iter().rev() {
            word = (word << width) | index as u64;
        }
        data.extend_from_slice(&word.to_be_bytes());
    }
    Ok(Some(data))
}

/// 同名状态可能带不同的朝向、含水状态或模组字段。旧项身份始终由原始索引决定。
struct State<'a> {
    name: String,
    raw: Tag<'a>,
    properties: Option<Tag<'a>>,
}

impl State<'_> {
    /// 带私有字段的状态只供原有方块引用。既不能丢掉原始载荷，也不能把额外数据复制给新方块。
    fn plain(&self) -> Result<bool> {
        Ok(self
            .raw
            .entries()?
            .iter()
            .all(|(key, _)| matches!(*key, b"Name" | b"Properties")))
    }

    /// 框选和直接放置共用同一条属性规则。只有默认状态且没有私有字段时才能作为新方块的模板。
    fn reusable(&self) -> Result<bool> {
        let properties = self.properties.map(Tag::payload);
        let default = if self.name == "minecraft:grass_block" {
            properties == Some(SNOWY_FALSE)
        } else {
            properties.is_none_or(|payload| payload == [0])
        };
        Ok(default && self.plain()?)
    }
}

pub(super) struct Blocks<'a> {
    palette: Vec<State<'a>>,
    // 只向本区块改写器开放索引。每格最多访问一次，提交前统一解析临时的追加编号。
    pub(super) cells: Vec<usize>,
}

impl<'a> Blocks<'a> {
    /// 只支持和地图读取器相同的 Name / Properties 复合调色板，不推断其他磁盘格式。
    pub(super) fn read(states: Tag<'a>) -> Result<Self> {
        let [palette, data] = states.map_fields(["palette", "data"])?;
        let records = palette
            .context("区段缺少 block_states.palette。")?
            .map_records(CELLS)
            .context("需要由 Name 复合项组成的现代方块调色板。")?;
        ensure!(!records.is_empty(), "区段的方块调色板为空。");
        let mut palette = Vec::with_capacity(records.len());
        for raw in records {
            let [name, properties] = raw.map_fields(["Name", "Properties"])?;
            let name = name.context("方块调色板项缺少 Name。")?.text()?;
            ensure!(!name.is_empty(), "方块调色板项的 Name 为空。");
            ensure!(
                properties.is_none_or(|tag| tag.kind() == 10),
                "方块 {name} 的 Properties 不是复合标签。"
            );
            palette.push(State {
                name,
                raw,
                properties,
            });
        }
        // 即使只改一格，也先检查区段内所有原始索引，不能把选区外的损坏状态静默改成空气。
        let cells = unpack(palette.len(), data)?;
        Ok(Self { palette, cells })
    }

    pub(super) fn name(&self, cell: usize) -> &str {
        &self.palette[self.cells[cell]].name
    }

    /// 蓝图只能携带能无损重建的普通方块。逐状态检查一次，不能因同名而放过其他朝向或私有字段。
    pub(super) fn blueprint_states(&self) -> Result<Vec<bool>> {
        self.palette
            .iter()
            .map(|state| {
                // 三种空气都只作为空位，不进入蓝图调色板。未知注册名绝不按路径猜测原版材料。
                let known = materials::allowed(&state.name)
                    || matches!(state.name.as_str(), "minecraft:cave_air" | "minecraft:void_air");
                Ok(known && state.reusable()?)
            })
            .collect()
    }

    /// 按名称选择全部源状态，同名目标连同它的现有属性原样跳过。
    /// 只有目标属性与默认状态完全一致才复用原编号，否则先使用调色板末尾的临时编号。
    pub(super) fn plan(&self, brush: &Brush) -> Result<(Vec<bool>, usize)> {
        let mut matches = Vec::with_capacity(self.palette.len());
        let mut replacement = self.palette.len();
        for (index, state) in self.palette.iter().enumerate() {
            let same = state.name == brush.target;
            matches.push(matches_brush(brush, &state.name));
            if same && replacement == self.palette.len() && state.reusable()? {
                replacement = index;
            }
        }
        Ok((matches, replacement))
    }

    /// 保留单目标入口。原有状态可复用时，未被任何格子引用的备用目标不会写入调色板。
    pub(super) fn encode(self, states: Tag<'_>, target: &[u8]) -> Result<Vec<u8>> {
        self.encode_many(states, &[target])
    }

    /// 一次处理一个区段内所有已核验的最终改动。草稿和框选共用原调色板，临时的中间状态不会写入。
    pub(super) fn encode_sparse(
        mut self,
        states: Tag<'_>,
        changes: &[(usize, &str)],
    ) -> Result<Vec<u8>> {
        ensure!(
            !changes.is_empty() && changes.len() <= CELLS,
            "区段拆放数量无效。"
        );

        // 先按目标去重，只扫描一次旧调色板。按资源名排序使同一批目标的追加顺序固定。
        let mut slots = BTreeMap::new();
        for &(_, name) in changes {
            slots.insert(name, None);
        }
        for (index, state) in self.palette.iter().enumerate() {
            if let Some(slot) = slots.get_mut(state.name.as_str())
                && slot.is_none()
                && state.reusable()?
            {
                *slot = Some(index);
            }
        }

        // 找不到可复用状态的每种材料只编码一次，草方块同样显式写入 snowy=false。
        let mut additions = Vec::new();
        for (&name, slot) in &mut slots {
            if slot.is_none() {
                *slot = Some(self.palette.len() + additions.len());
                additions.push(target(name)?);
            }
        }
        // 只改显式列出的索引。多个位置互换材料时不按刚写入的名称再次匹配。
        for &(cell, name) in changes {
            let index = slots
                .get(name)
                .copied()
                .flatten()
                .context("目标方块没有调色板编号。")?;
            *self.cells.get_mut(cell).context("拆放位置超出区段范围。")? = index;
        }
        self.encode_many(states, &additions)
    }

    /// 先统计最终引用，再决定是否需要压缩旧调色板。临时编号可以超过 4095，实际写出不能超过。
    fn encode_many(mut self, states: Tag<'_>, additions: &[impl AsRef<[u8]>]) -> Result<Vec<u8>> {
        let next = self.palette.len();
        let mut used = vec![false; next + additions.len()];
        for &index in &self.cells {
            *used.get_mut(index).context("临时方块索引越界。")? = true;
        }
        let uniform = self.cells.iter().all(|&index| index == self.cells[0]);
        let added = used[next..].iter().filter(|&&value| value).count();
        let compact = uniform || next + added > CELLS;

        // 按旧编号建立一一映射，禁止仅按 Name 合并属性不同的条目。列表头预留四字节计数。
        let mut remap = vec![0; used.len()];
        let mut palette = vec![10, 0, 0, 0, 0];
        let mut count = 0;
        for (old, state) in self.palette.iter().enumerate() {
            if compact && !used[old] && state.plain()? {
                continue;
            }
            remap[old] = count;
            count += 1;
            palette.extend_from_slice(state.raw.payload());
        }
        // 仅在区段变成单值或超过容量时回收普通旧项。扩展字段必须保留，容量仍不足则拒绝整批。
        ensure!(
            count + added <= CELLS,
            "方块调色板已满，无法在保留模组字段的同时添加目标状态。"
        );
        for (offset, entry) in additions.iter().enumerate() {
            let temporary = next + offset;
            if used[temporary] {
                remap[temporary] = count;
                count += 1;
                palette.extend_from_slice(entry.as_ref());
            }
        }
        palette[1..5].copy_from_slice(&i32::try_from(count)?.to_be_bytes());
        for cell in &mut self.cells {
            *cell = remap[*cell];
        }

        // 按最终位宽生成长整型数组，只替换 palette、data，其他 block_states 子字段不动。
        let data = pack(&self.cells, count)?;
        states.rewrite(&[
            ("palette", Some((9, &palette))),
            ("data", data.as_deref().map(|payload| (12, payload))),
        ])
    }
}

#[test]
fn padded_palette_at_negative_corner() -> Result<()> {
    // 第 17 个状态需要五位，每个 long 只能放十二格。跨过分组边界，并覆盖末尾不足一组的情况。
    let mut cells = vec![0; CELLS];
    cells[11] = 15;
    cells[12] = 16;
    cells[index([-1; 3])] = 16;
    let data = pack(&cells, 17)?.context("多值区段应有索引。")?;
    assert_eq!(data.len(), 4 + 342 * 8);
    assert_eq!(&data[4..12], &(15_u64 << 55).to_be_bytes());
    assert_eq!(&data[12..20], &16_u64.to_be_bytes());
    assert_eq!(&data[data.len() - 8..], &(16_u64 << 15).to_be_bytes());

    // 在内存中加上完整的 TAG_Long_Array 头，并经正式 NBT 读取路径还原。
    let mut bytes = b"\x0a\0\0\x0c\0\x04data".to_vec();
    bytes.extend_from_slice(&data);
    bytes.push(0);
    assert_eq!(unpack(17, Tag::root(&bytes)?.get("data")?)?, cells);
    Ok(())
}
