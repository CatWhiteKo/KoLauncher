//! 每次读取重新打开区域和位置表。跨窗口只复用已证明确实相同的区块，不长期占用存档文件。
use super::*;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

// 常规窗口最多 81 个区块。双重上限同时约束高维度存档的大区块和大量单一方块的小区块。
const CACHE_BYTES: usize = 32 * 1024 * 1024;
const CACHE_COUNT: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    directory: DirectoryId,
    key: Key,
    codec: u8,
    // 只用于复用解码结果，交给写入方的指纹始终取自 Column 内的完整未压缩 NBT。
    compressed: [u8; 32],
}

struct Cache {
    entries: VecDeque<(Stamp, Arc<Column>)>,
    bytes: usize,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache {
    entries: VecDeque::new(),
    bytes: 0,
});

fn lookup(stamp: Stamp) -> Option<Arc<Column>> {
    // 不等其他地图任务，未命中时自行解码。锁内只移动少量引用，不读盘、不解析 NBT。
    let mut cache = CACHE.try_lock().ok()?;
    let index = cache.entries.iter().position(|(old, _)| *old == stamp)?;
    let hit = cache.entries.remove(index)?;
    let column = Arc::clone(&hit.1);
    cache.entries.push_back(hit);
    Some(column)
}

fn remember(stamp: Stamp, column: &Arc<Column>) {
    if column.cost > CACHE_BYTES {
        return;
    }
    let Ok(mut cache) = CACHE.try_lock() else {
        return;
    };
    // 并发加载可能在同一次未命中后同时完成，不能把同一列重复计入容量。
    if cache.entries.iter().any(|(old, _)| *old == stamp) {
        return;
    }
    while cache.entries.len() >= CACHE_COUNT || cache.bytes + column.cost > CACHE_BYTES {
        let Some((_, oldest)) = cache.entries.pop_front() else {
            break;
        };
        cache.bytes -= oldest.cost;
    }
    cache.bytes += column.cost;
    cache.entries.push_back((stamp, Arc::clone(column)));
}

pub(super) enum Entry {
    Missing,
    External,
    Ready(Arc<Column>),
}

/// 9×9 的区块窗口最多跨四个区域。缺失和打开失败同样按区域记住，避免重复尝试同一个坏文件。
pub(super) struct Sources<'a> {
    dir: &'a Path,
    directory: DirectoryId,
    files: HashMap<Key, Result<Option<storage::Region>>>,
}

impl<'a> Sources<'a> {
    pub fn new(dir: &'a Path, directory: DirectoryId) -> Self {
        Self {
            dir,
            directory,
            files: HashMap::new(),
        }
    }

    pub fn read(&mut self, key: Key, job: &Job) -> Result<Entry> {
        let area = (key.0.div_euclid(32), key.1.div_euclid(32));
        let file = self
            .files
            .entry(area)
            .or_insert_with(|| storage::Region::load(self.dir, area));
        let record = match file {
            Ok(Some(region)) => region.record(key)?,
            Ok(None) => return Ok(Entry::Missing),
            Err(error) => bail!("区域 ({}, {}) · {error:#}", area.0, area.1),
        };
        let Some(record) = record else {
            return Ok(Entry::Missing);
        };
        // 不能以区域时间戳或长度作为命中依据。同长度原地修改也必须立刻让旧数据失效。
        let stamp = match &record {
            storage::Record::External { .. } => return Ok(Entry::External),
            storage::Record::Inline { codec, input } => Stamp {
                directory: self.directory,
                key,
                codec: *codec,
                compressed: region::digest(input),
            },
        };
        job.check()?;
        if let Some(hit) = lookup(stamp) {
            return Ok(Entry::Ready(hit));
        }
        // 外部引用在上面已经单独返回，这里也不提供任何可供解码器访问 .mcc 的路径。
        let bytes = record.nbt(None)?;
        job.check()?;
        let column = Arc::new(Column::decode(&bytes, key, Decode::Load(job))?);
        job.check()?;
        remember(stamp, &column);
        Ok(Entry::Ready(column))
    }
}
