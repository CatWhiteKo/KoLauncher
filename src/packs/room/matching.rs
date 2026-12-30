//! 联机匹配是本机、只读的短期快照。只检查同游戏、同加载器候选，绝不为了普通启动全库扫描。
use super::*;
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Difference {
    Missing,
    Changed,
    Extra,
    Unknown,
    Client,
    Server,
    Same,
}

pub(crate) struct Row {
    pub difference: Difference,
    pub host: Option<usize>,
    pub local: String,
}

pub(crate) struct Comparison {
    pub item: Arc<Instance>,
    pub rows: Vec<Row>,
    pub changed: usize,
    pub unknown: usize,
    // 运行侧未知时仍能确认文件是否完全相同，只作为推荐的次级依据，不当作必装条件。
    unmatched_unknown: usize,
}

#[derive(Default)]
pub(crate) struct Matches {
    checked: Vec<Comparison>,
    pub skipped: usize,
    // 文件候选只能来自本轮实际检查过的实例，永远不根据房主提供的名字拼接源路径。
    pub(super) copies: HashMap<String, inventory::Reuse>,
}

fn compare(host: &Manifest, local: &[inventory::Local]) -> Vec<Row> {
    let mut exact = HashMap::new();
    let mut identifiers = HashMap::new();
    for (index, entry) in local.iter().enumerate() {
        exact.insert(entry.module.sha512.as_str(), index);
        if !entry.module.id.is_empty() {
            // 只有唯一的同一声明 ID 才能把缺失和多余合并成一条版本差异。
            identifiers
                .entry(entry.module.id.as_str())
                .and_modify(|value| *value = None)
                .or_insert(Some(index));
        }
    }
    let mut used = HashSet::new();
    let mut rows = Vec::new();
    let wanted: HashSet<_> = host
        .mods
        .iter()
        .map(|entry| entry.sha512.as_str())
        .collect();
    for (index, entry) in host.mods.iter().enumerate() {
        let same = exact.get(entry.sha512.as_str()).copied().filter(|&pos| {
            let other = &local[pos].module;
            other.size == entry.size && other.sha1 == entry.sha1
        });
        let alternative = identifiers
            .get(entry.id.as_str())
            .copied()
            .flatten()
            .filter(|pos| {
                !used.contains(pos) && !wanted.contains(local[*pos].module.sha512.as_str())
            });
        let matched = same.or(alternative);
        if let Some(pos) = matched {
            used.insert(pos);
        }
        let difference = match entry.side {
            Side::Client => Difference::Client,
            Side::Server => Difference::Server,
            Side::Unknown => Difference::Unknown,
            Side::Both if same.is_some() => Difference::Same,
            Side::Both if alternative.is_some() => Difference::Changed,
            Side::Both => Difference::Missing,
        };
        let local = matched
            .map(|pos| {
                let item = &local[pos].module;
                format!("{}  ·  {}", item.label(), &item.sha512[..12])
            })
            .unwrap_or_default();
        rows.push(Row {
            difference,
            host: Some(index),
            local,
        });
    }
    for (_, entry) in local
        .iter()
        .enumerate()
        .filter(|(index, _)| !used.contains(index))
    {
        let difference = match entry.module.side {
            Side::Client => Difference::Client,
            Side::Server => Difference::Server,
            Side::Unknown => Difference::Unknown,
            Side::Both => Difference::Extra,
        };
        rows.push(Row {
            difference,
            host: None,
            local: entry.module.label(),
        });
    }
    rows.sort_by_key(|row| row.difference);
    rows
}

impl Matches {
    pub(crate) fn recommendation(&self) -> Option<&Instance> {
        self.checked.first().map(|entry| entry.item.as_ref())
    }

    pub(crate) fn get(&self, item: &Instance) -> Option<&Comparison> {
        self.checked
            .iter()
            .find(|entry| entry.item.as_ref() == item)
    }

    pub(crate) fn scan(
        root: &Path,
        host: &Manifest,
        mut candidates: Vec<Instance>,
        preferred: &str,
        job: &Job,
    ) -> Result<Self> {
        host.validate()?;
        candidates.retain(|item| {
            !item.sleeping()
                && item.extra_lite.is_none()
                && item.version == host.mc
                && item.loader == host.loader
        });
        // 显式选择优先，其余按加载器构建排序。限制一次自动检查的磁盘工作量，未检查项仍可手动指定。
        candidates.sort_by_key(|item| (item.uuid != preferred, item.loader_version != host.build));
        let mut result = Self::default();
        let mut bytes = 0;
        let needed: HashSet<_> = host
            .mods
            .iter()
            .filter(|entry| entry.relevant())
            .map(|entry| entry.sha512.as_str())
            .collect();
        for (index, item) in candidates.into_iter().enumerate() {
            job.check()?;
            if index >= 16 || bytes >= files::MAX_TOTAL {
                result.skipped += 1;
                continue;
            }
            let local = match inventory::read_instance(root, &item, job) {
                Ok(rows) => rows,
                Err(error) => {
                    job.check()?;
                    eprintln!("联机候选未能完成核验，{error:#}");
                    result.skipped += 1;
                    continue;
                }
            };
            let item = Arc::new(item);
            let rows = compare(host, &local);
            let changed = rows
                .iter()
                .filter(|row| {
                    matches!(
                        row.difference,
                        Difference::Changed | Difference::Missing | Difference::Extra
                    )
                })
                .count();
            let unknown = rows
                .iter()
                .filter(|row| row.difference == Difference::Unknown)
                .count();
            let exact: HashSet<_> = local
                .iter()
                .map(|entry| entry.module.sha512.as_str())
                .collect();
            let unmatched_unknown = rows
                .iter()
                .filter(|row| {
                    row.difference == Difference::Unknown
                        && row
                            .host
                            .is_none_or(|index| !exact.contains(host.mods[index].sha512.as_str()))
                })
                .count();
            result.checked.push(Comparison {
                item: item.clone(),
                rows,
                changed,
                unknown,
                unmatched_unknown,
            });
            for file in local {
                bytes += file.module.size;
                if needed.contains(file.module.sha512.as_str()) {
                    result
                        .copies
                        .entry(file.module.sha512)
                        .or_insert(inventory::Reuse {
                            item: item.clone(),
                            file: file.file,
                            identity: file.identity,
                        });
                }
            }
        }
        // 明确相同的构建优于猜测；再比较真实的模组差异，未知运行侧只作为摘要匹配的参考。
        result.checked.sort_by_key(|entry| {
            (
                entry.item.loader_version != host.build,
                entry.changed,
                entry.unmatched_unknown,
                entry.item.uuid != preferred,
            )
        });
        Ok(result)
    }
}
