//! 仓库检索只在用户打开抽屉时建立内存索引。既不访问在线资源，也不采集聊天、玩家背包或物品自定义内容。
use super::*;
use crate::settings::saves::datapacks::Session;
use nbt::Tag;
use std::collections::{BTreeMap, HashSet};

mod view;
pub(super) use view::Warehouse;

// 文件枚举、实际解压量、实体数和最终索引分别限额。触及任一预算后明确标记为部分结果。
const MAX_ENTRIES: usize = 32_768;
const MAX_REGIONS: usize = 4_096;
const MAX_CHUNKS: usize = 131_072;
const MAX_EXPANDED: u64 = 8 << 30;
const MAX_ROWS: usize = 32_768;

#[derive(Clone, Copy)]
enum Container {
    Chest,
    Trapped,
    Barrel,
}

impl Container {
    fn read(id: &str) -> Option<Self> {
        // 模组的同名实体可能有另一种槽位语义，只认原版命名空间及已有 Anvil 格式的原版标识。
        match id.strip_prefix("minecraft:").unwrap_or(id) {
            "chest" | "Chest" => Some(Self::Chest),
            "trapped_chest" => Some(Self::Trapped),
            "barrel" => Some(Self::Barrel),
            _ => None,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Chest => caption("箱子", "Chest"),
            Self::Trapped => caption("陷阱箱", "Trapped chest"),
            Self::Barrel => caption("木桶", "Barrel"),
        }
    }
}

#[derive(Default)]
struct Quantity {
    known: u64,
    unknown: bool,
}

impl Quantity {
    /// 数量缺失或无法解释时保留物品及坐标，但绝不偷偷计作一个。混合情况明确区分已知部分。
    fn display(&self) -> String {
        match (self.known, self.unknown) {
            (0, true) => "?".into(),
            (number, true) => format!("{number} + ?"),
            (number, false) => number.to_string(),
        }
    }
}

struct Match {
    position: Position,
    container: Container,
    id: String,
    quantity: Quantity,
}

#[derive(Default)]
struct Index {
    rows: Vec<Match>,
    chunks: usize,
    expanded: u64,
    skipped: usize,
    limited: bool,
}

/// 注册名是检索目标，不是文件路径。先限制原始载荷，再验证 ASCII 标识，拒绝控制字符或格式化文本。
fn identifier(tag: Tag<'_>) -> Result<String> {
    ensure!(tag.payload().len() <= 258, "物品或容器标识过长。");
    let id = tag.text()?;
    ensure!(
        !id.is_empty()
            && id.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':' | b'/')
            }),
        "物品或容器标识无效。"
    );
    Ok(id)
}

fn stack(tag: Tag<'_>) -> Result<(String, Option<u32>, Option<u8>)> {
    let [id, count, previous, slot, new_slot] =
        tag.map_fields(["id", "count", "Count", "Slot", "slot"])?;
    let id = identifier(id.context("物品没有注册名。")?)?;
    ensure!(slot.is_none() || new_slot.is_none(), "物品槽位存在歧义。");
    let slot = slot
        .or(new_slot)
        .map(|value| -> Result<u8> { Ok(u8::try_from(value.number()?)?) })
        .transpose()?;
    // 两种数量字段同时存在时没有可靠的优先级。不能将负数按无符号数解释成巨额库存。
    let amount = match (count, previous) {
        (Some(value), None) | (None, Some(value)) => value
            .number()
            .ok()
            .and_then(|value| u32::try_from(value).ok()),
        _ => None,
    };
    Ok((id, amount, slot))
}

impl Index {
    fn full(&self) -> bool {
        self.rows.len() >= MAX_ROWS || self.chunks >= MAX_CHUNKS || self.expanded >= MAX_EXPANDED
    }

    /// 按方块实体逐箱合并同一 ID 的多组物品。相邻双箱仍保留两个真实坐标，未生成战利品不做推断。
    fn container(
        &mut self,
        tag: Tag<'_>,
        dimension: Dimension,
        key: Key,
        seen: &mut HashSet<Position>,
    ) -> Result<()> {
        let [id, x, y, z, items, lower] =
            tag.map_fields(["id", "x", "y", "z", "Items", "items"])?;
        let id = identifier(id.context("方块实体缺少标识。")?)?;
        let Some(container) = Container::read(&id) else {
            return Ok(());
        };
        ensure!(items.is_none() || lower.is_none(), "容器包含重复物品列表。");
        let Some(items) = items.or(lower) else {
            return Ok(());
        };
        let coordinate = |tag: Option<Tag<'_>>| -> Result<i32> {
            Ok(i32::try_from(tag.context("容器坐标不全。")?.number()?)?)
        };
        let position = Position {
            dimension,
            x: coordinate(x)?,
            y: Some(coordinate(y)?),
            z: coordinate(z)?,
        };
        ensure!(
            position.valid() && (position.x.div_euclid(16), position.z.div_euclid(16)) == key,
            "容器位置不属于所读取的区块。"
        );
        ensure!(seen.insert(position), "区块中存在重复容器位置。");
        let mut totals = BTreeMap::<String, Quantity>::new();
        let mut slots = HashSet::new();
        for item in items.map_records(256)? {
            let Ok((id, count, slot)) = stack(item) else {
                self.skipped += 1;
                continue;
            };
            // 这三种原版容器每个方块实体各有 27 格。双箱另一半有独立坐标，不能把越界槽计入此箱。
            if slot.is_some_and(|number| number >= 27 || !slots.insert(number)) {
                self.skipped += 1;
                continue;
            }
            if count == Some(0) || matches!(id.as_str(), "minecraft:air" | "air") {
                continue;
            }
            let total = totals.entry(id).or_default();
            if let Some(count) = count {
                total.known += u64::from(count);
            } else {
                total.unknown = true;
            }
        }
        for (id, quantity) in totals {
            if self.rows.len() >= MAX_ROWS {
                self.limited = true;
                break;
            }
            self.rows.push(Match {
                position,
                container,
                id,
                quantity,
            });
        }
        Ok(())
    }

    fn chunk(&mut self, bytes: &[u8], dimension: Dimension, key: Key, job: &Job) -> Result<()> {
        let root = Tag::root(bytes)?;
        let [level, x, z, recent, early] =
            root.map_fields(["Level", "xPos", "zPos", "block_entities", "TileEntities"])?;
        let [x, z, recent, early] = if let Some(level) = level {
            ensure!(
                recent.is_none() && early.is_none(),
                "区块同时包含两组方块实体。"
            );
            level.map_fields(["xPos", "zPos", "block_entities", "TileEntities"])?
        } else {
            [x, z, recent, early]
        };
        for (actual, expected) in [(x, key.0), (z, key.1)] {
            if let Some(actual) = actual {
                ensure!(
                    actual.number()? == i64::from(expected),
                    "区块坐标与区域索引不一致。"
                );
            }
        }
        ensure!(
            recent.is_none() || early.is_none(),
            "区块方块实体列表有歧义。"
        );
        let Some(list) = recent.or(early) else {
            return Ok(());
        };
        let mut seen = HashSet::new();
        for entity in list.map_records(8192)? {
            job.check()?;
            if self.rows.len() >= MAX_ROWS {
                self.limited = true;
                break;
            }
            // 单个损坏实体不阻止同一区块中其他箱子被找到。只报告数量，不把物品明细写入日志。
            if self.container(entity, dimension, key, &mut seen).is_err() {
                self.skipped += 1;
            }
        }
        Ok(())
    }
}

/// 只打开已有本地普通文件。对同一条记录的压缩输入与展开结果分别限长，禁止外部文件名来自 NBT。
fn read_local(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    crate::packs::open_local(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "仓库扫描文件超过读取上限。");
    Ok(bytes)
}

fn read_region(
    index: &mut Index,
    directory: &Path,
    dimension: Dimension,
    (rx, rz): Key,
    job: &Job,
) -> Result<()> {
    let path = directory.join(format!("r.{rx}.{rz}.mca"));
    let file = crate::packs::open_local(&path)?;
    let before = file.metadata()?;
    let expected = io::physical::file_id(&file)?;
    let mut region = storage::Region::from_file(file)?;
    let start = index.rows.len();
    for slot in 0..1024 {
        if !region.occupied(slot) {
            continue;
        }
        job.check()?;
        if index.full() {
            index.limited = true;
            break;
        }
        index.chunks += 1;
        let x = rx * 32 + slot as i32 % 32;
        let z = rz * 32 + slot as i32 / 32;
        let result = region.record((x, z)).and_then(|record| {
            record.context("区域记录缺失。")?.decode_with(|| {
                read_local(
                    &directory.join(format!("c.{x}.{z}.mcc")),
                    storage::CHUNK_LIMIT,
                )
            })
        });
        let Ok(bytes) = result else {
            // 失败的解压也可能已经消耗完整预算，按单区块上限计入，避免大量坏记录绕过总量约束。
            index.expanded += storage::CHUNK_LIMIT as u64;
            index.skipped += 1;
            continue;
        };
        index.expanded += bytes.len() as u64;
        job.check()?;
        if index.chunk(&bytes, dimension, (x, z), job).is_err() {
            job.check()?;
            index.skipped += 1;
        }
    }
    // 区域被外部程序原地重写或同名替换时，不交付任何来自这一文件的旧坐标。
    let unchanged = crate::packs::open_local(&path).and_then(|file| {
        let after = file.metadata()?;
        Ok(expected == io::physical::file_id(&file)?
            && before.len() == after.len()
            && before.modified()? == after.modified()?)
    });
    if !matches!(unchanged, Ok(true)) {
        index.rows.truncate(start);
        anyhow::bail!("扫描期间区域文件发生变化。");
    }
    Ok(())
}

fn scan(world: &WorldRef, first: Dimension, center: [f64; 2], job: &Job) -> Result<Index> {
    job.check()?;
    crate::packs::check_local(&world.dir)?;
    storage::checked(world, |root| {
        // 借用游戏已有的会话锁，不创建 session.lock；缺锁世界在每个区域和交付前复查。
        let session = Session::existing(root)?;
        let check = || -> Result<()> {
            job.check()?;
            if let Some(lock) = &session {
                lock.check(root)
            } else {
                ensure!(
                    !exists(&root.join("session.lock"), false)?,
                    "扫描期间世界已被打开。"
                );
                Ok(())
            }
        };
        let fingerprint = || -> Result<_> {
            Ok(Sha256::digest(read_local(
                &root.join("level.dat"),
                32 << 20,
            )?))
        };
        let before = fingerprint()?;
        let mut index = Index::default();
        let mut directories = Vec::new();
        let mut regions = Vec::new();
        let mut entries = 0;
        let mut dimensions = Dimension::ALL;
        dimensions.swap(0, first as usize);
        'all: for dimension in dimensions {
            check()?;
            let Some(directory) = storage::find_region(root, dimension)? else {
                continue;
            };
            let number = directories.len();
            let files = fs::read_dir(&directory.0)?;
            directories.push((dimension, directory));
            // 枚举只到 region 本层。达到预算时也对已经收集的文件排序，让当前视口附近优先返回。
            for file in files {
                job.check()?;
                if entries >= MAX_ENTRIES || regions.len() >= MAX_REGIONS {
                    index.limited = true;
                    break 'all;
                }
                entries += 1;
                let name = file?.file_name();
                let Some(key) = name.to_str().and_then(dimension::region_key) else {
                    continue;
                };
                let origin = if dimension == first { center } else { [0., 0.] };
                let dx = f64::from(key.0 * 512 + 256) - origin[0];
                let dz = f64::from(key.1 * 512 + 256) - origin[1];
                regions.push((number, (dx * dx + dz * dz) as u64, key));
            }
        }
        regions.sort_unstable();
        let total = regions.len();
        for (done, (number, _, key)) in regions.into_iter().enumerate() {
            check()?;
            if index.full() {
                index.limited = true;
                break;
            }
            let (dimension, (directory, _, _)) = &directories[number];
            job.progress(dimension.title(), done, total);
            if read_region(&mut index, directory, *dimension, key, job).is_err() {
                job.check()?;
                index.skipped += 1;
            }
        }
        // 两次入口内容和每个维度的物理目录都必须一致，否则整个结果作废。
        for (dimension, (_, _handles, expected)) in &directories {
            ensure!(
                storage::find_region(root, *dimension)?
                    .is_some_and(|(_, _, actual)| actual == *expected),
                "仓库扫描期间地形目录发生变化。"
            );
        }
        ensure!(before == fingerprint()?, "仓库扫描期间世界已变化。");
        check()?;
        Ok(index)
    })
}

#[test]
fn warehouse_groups_counts_and_rejects_foreign_positions() -> Result<()> {
    // 构造负区块中的箱子、木桶及一条伪造到相邻区块的记录；两种数量标签应在容器内相加。
    let mut bytes = b"\x0a\0\0\x09\0\x0eblock_entities\x0a\0\0\0\x03".to_vec();
    for (kind, x) in [
        ("minecraft:chest", -1_i32),
        ("minecraft:barrel", -2),
        ("minecraft:chest", 1),
    ] {
        bytes.extend_from_slice(b"\x08\0\x02id");
        bytes.extend_from_slice(&(kind.len() as u16).to_be_bytes());
        bytes.extend_from_slice(kind.as_bytes());
        bytes.extend_from_slice(b"\x03\0\x01x");
        bytes.extend_from_slice(&x.to_be_bytes());
        bytes.extend_from_slice(b"\x03\0\x01y\0\0\0\x40\x03\0\x01z\0\0\0\x10");
        bytes.extend_from_slice(b"\x09\0\x05Items\x0a\0\0\0\x04");
        bytes.extend_from_slice(b"\x08\0\x02id\0\x11minecraft:diamond\x01\0\x05Count\x40\0");
        // 最后一格为 26，紧邻的 27 已越界，不能让异常记录虚增钻石数。
        bytes.extend_from_slice(
            b"\x08\0\x02id\0\x11minecraft:diamond\x03\0\x05count\0\0\0\x03\x01\0\x04Slot\x1a\0",
        );
        bytes.extend_from_slice(
            b"\x08\0\x02id\0\x11minecraft:diamond\x01\0\x05Count\x40\x01\0\x04Slot\x1b\0",
        );
        bytes.extend_from_slice(b"\x08\0\x02id\0\x07mod:ore\0\0");
    }
    bytes.push(0);
    let mut index = Index::default();
    let job = Job::new(&Context::default(), "仓库解析");
    index.chunk(&bytes, Dimension::Nether, (-1, 1), &job)?;
    // 两个本区块容器各跳过一个异常槽，另一个跨区块容器整条跳过。
    assert_eq!((index.rows.len(), index.skipped), (4, 3));
    for row in &index.rows {
        assert_eq!(row.position.dimension, Dimension::Nether);
        assert_eq!(row.position.y, Some(64));
        assert_eq!(
            row.quantity.display(),
            if row.id == "mod:ore" { "?" } else { "67" }
        );
    }
    assert!(matches!(index.rows[0].container, Container::Chest));
    assert!(matches!(index.rows[2].container, Container::Barrel));
    Ok(())
}
