//! 每个区块只展开一次。缓存只保留真实方块编号、保护坐标和摘要，不保留 NBT 或整张属性表。
use super::*;

/// 单值区段只记一个编号，其余区段按原生 YZX 顺序保存，避免为高空和整层岩石反复分配。
pub(super) struct Band {
    pub base: i32,
    pub ids: Box<[u16]>,
}

impl Band {
    // 与 Blocks::name 使用完全相同的格子下标；单值区段同样是磁盘上实际存在的 4096 格。
    pub fn at(&self, cell: usize) -> u16 {
        self.ids[if self.ids.len() == 1 { 0 } else { cell }]
    }
}

pub(super) struct Column {
    pub bands: Vec<Band>,
    pub names: Vec<String>,
    pub protected: Vec<[i32; 3]>,
    pub fingerprint: [u8; 32],
    pub issue: Option<String>,
    pub cost: usize,
}

/// Chunk::read 要求传入的闭区间全部存在。先用借用切片定位一个真实区段作为校验入口，
/// 不拿窗口上下限强求连续区段，也不对每一个 Y 重新解压、解析根标签或展开调色板。
fn anchor(bytes: &[u8]) -> Result<(i32, i32)> {
    let [sections, bottom] = Tag::root(bytes)?.map_fields(["sections", "yPos"])?;
    let bottom = match bottom {
        Some(tag) => coordinate(Some(tag), "yPos")?,
        None => i32::from(i8::MIN),
    };
    let list = sections.context("缺少现代区块的 sections。")?;
    for entry in list.map_records(256)? {
        let [y, states] = entry.map_fields(["Y", "block_states"])?;
        if states.is_some_and(|tag| tag.kind() == 10) {
            let y = y.context("区段缺少 Y。")?;
            ensure!(y.kind() == 1, "区段 Y 类型异常。");
            let section = i32::try_from(y.number()?)?;
            if section >= bottom {
                return Ok((section * 16, bottom));
            }
        }
    }
    bail!("区块缺少可读取的方块区段。")
}

/// 单个区块里的名称只存一份。同名的不同属性共用显示编号，完整属性仍参与原文摘要。
#[derive(Default)]
struct Dictionary {
    ids: HashMap<String, u16>,
    bytes: usize,
}

impl Dictionary {
    fn intern(&mut self, name: &str) -> Result<u16> {
        if let Some(&id) = self.ids.get(name) {
            return Ok(id);
        }
        // 本地编号从一开始，零用来标记尚未转换的调色板项。给最终名称表预留空气编号。
        ensure!(
            self.ids.len() < MAX_NAMES - 2 && self.bytes + name.len() <= NAME_LIMIT - AIR.len(),
            "区块方块名称过多或过长。"
        );
        let id = (self.ids.len() + 1) as u16;
        self.bytes += name.len();
        self.ids.insert(name.to_owned(), id);
        Ok(id)
    }

    fn band(&mut self, base: i32, blocks: &Blocks<'_>) -> Result<Band> {
        // 单值调色板和只有一个实际使用状态的区段都可以压缩成一个本地编号。
        if blocks.cells.iter().all(|&slot| slot == blocks.cells[0]) {
            let id = self.intern(blocks.name(0))?;
            return Ok(Band {
                base,
                ids: Box::new([id]),
            });
        }
        // 原始索引已经由 Blocks::read 全量校验。每个调色板项只查一次字符串，格子只查整数表。
        let mut slots = [0_u16; CELLS];
        let mut ids = Vec::with_capacity(CELLS);
        for (cell, &slot) in blocks.cells.iter().enumerate() {
            if slots[slot] == 0 {
                slots[slot] = self.intern(blocks.name(cell))?;
            }
            ids.push(slots[slot]);
        }
        Ok(Band {
            base,
            ids: ids.into_boxed_slice(),
        })
    }
}

impl Column {
    pub fn decode(bytes: &[u8], key: Key, mode: Decode<'_>) -> Result<Self> {
        ensure!(bytes.len() <= CHUNK_LIMIT, "区块解压后超过 8 MiB。");
        let (y, bottom) = anchor(bytes)?;
        // 坐标、Status、DataVersion、区段重复和新旧格式混用均按实际编辑器的规则判定。
        let chunk = Chunk::read(bytes, key, y, y)?;
        let (job, bounds) = match mode {
            Decode::Preview(bounds) => (None, bounds),
            Decode::Load(job) => {
                let x = key.0.checked_mul(16).context("区块 X 超出范围。")?;
                let z = key.1.checked_mul(16).context("区块 Z 超出范围。")?;
                let bounds = Selection {
                    min: [x, MIN_Y, z],
                    max: [x + 15, MAX_Y, z + 15],
                };
                (Some(job), bounds)
            }
        };
        // 实体或计划刻记录损坏时不能断言哪些格子安全，整个区块保持不可用。
        if let Some(job) = job {
            job.check()?;
        }
        let protected: Vec<_> = chunk.protected(key, bounds)?.into_iter().collect();
        let mut dictionary = Dictionary::default();
        let mut bands = Vec::new();
        let mut issue = None;
        for section in chunk.sections {
            if let Some(job) = job {
                job.check()?;
            }
            // 没有 block_states 的光照区段和 yPos 以下的区段都不具备可编辑的格子。
            let Some(states) = section.states else {
                continue;
            };
            let base = section.y * 16;
            if section.y < bottom || base > bounds.max[1] || base + 15 < bounds.min[1] {
                continue;
            }
            // 单个坏调色板只留下对应区段的空洞，其他有效区段仍可用于定位和显示。
            let blocks = match Blocks::read(states) {
                Ok(blocks) => blocks,
                Err(error) => {
                    issue
                        .get_or_insert_with(|| short(&format!("区段 Y={} · {error:#}", section.y)));
                    continue;
                }
            };
            bands.push(dictionary.band(base, &blocks)?);
        }
        // 预览替换后若该高度不再有区段，应清空旧格子。整列加载则必须至少有一个有效区段。
        ensure!(
            job.is_none() || !bands.is_empty(),
            "{}",
            issue.as_deref().unwrap_or("区块没有有效方块数据。")
        );
        // 文件不保证区段排列顺序。自顶向下扫描时一旦命中地表，就不用继续找同一列的低层。
        bands.sort_unstable_by_key(|band| std::cmp::Reverse(band.base));
        let mut names = vec![String::new(); dictionary.ids.len() + 1];
        for (name, id) in dictionary.ids {
            names[usize::from(id)] = name;
        }
        // 缓存和在途批次分别按实际分配量限额，包括名字、区段、保护表和异常摘要。
        let cost = std::mem::size_of::<Self>()
            + names.capacity() * std::mem::size_of::<String>()
            + names.iter().map(String::capacity).sum::<usize>()
            + bands.capacity() * std::mem::size_of::<Band>()
            + bands.iter().map(|band| band.ids.len() * 2).sum::<usize>()
            + protected.capacity() * std::mem::size_of::<[i32; 3]>()
            + issue.as_ref().map_or(0, String::capacity);
        Ok(Self {
            bands,
            names,
            protected,
            // 必须包含根名、未知标签以及窗口之外的所有区段，不能用压缩记录或可见格子的摘要替代。
            fingerprint: region::digest(bytes),
            issue,
            cost,
        })
    }

    /// 从距离中心最近的有效列选取地表。沿用二维地图对草、玻璃、水面的判断，但不改变方块 ID。
    pub fn nearest(
        &self,
        key: Key,
        center: [i32; 2],
        range: [i32; 2],
        best: &mut Option<(i32, [i32; 3])>,
    ) {
        // 没有普通地表但存在玻璃等方块时保留真实的最高非空气位置，不穿透到未读空间。
        let visibility: Vec<_> = self
            .names
            .iter()
            .map(|id| {
                if matches!(
                    id.strip_prefix("minecraft:").unwrap_or(id),
                    "air" | "cave_air" | "void_air"
                ) {
                    0
                } else if terrain::paint(id).a() == 0 {
                    1
                } else {
                    2
                }
            })
            .collect();
        for col in 0..256 {
            let x = key.0 * 16 + (col % 16) as i32;
            let z = key.1 * 16 + (col / 16) as i32;
            let distance = (x - center[0]).pow(2) + (z - center[1]).pow(2);
            if best.is_some_and(|(d, _)| distance >= d) {
                continue;
            }
            let mut fallback = None;
            'bands: for band in &self.bands {
                let low = band.base.max(range[0]);
                let high = (band.base + 15).min(range[1]);
                if low > high {
                    continue;
                }
                // 单值区段只查看最高一格，混合区段逐列按 YZX 的 256 格步长查找。
                let low = if band.ids.len() == 1 { high } else { low };
                for y in (low..=high).rev() {
                    let id = band.at((y - band.base) as usize * 256 + col);
                    match visibility[usize::from(id)] {
                        0 => continue,
                        1 => {
                            fallback.get_or_insert(y);
                        }
                        _ => {
                            fallback = Some(y);
                            break 'bands;
                        }
                    }
                }
            }
            if let Some(y) = fallback {
                *best = Some((distance, [x, y, z]));
                if distance == 0 {
                    return;
                }
            }
        }
    }
}
