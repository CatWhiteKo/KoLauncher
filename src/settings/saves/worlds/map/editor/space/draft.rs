//! 三维操作先作用于内存草稿。一次连续笔划只占一步撤销，最终提交只保留每个坐标最后的结果。
use super::*;
use region::{Change, Changes};
use scene::Scene;
use std::collections::{BTreeMap, VecDeque};

pub(super) type Point = [i32; 3];
type Step = BTreeMap<Point, Option<Change>>;

#[derive(Default)]
pub(in crate::settings::saves::worlds::map::editor) struct Draft {
    pub changes: Changes,
    pub version: u64,
    // 只记录当前可见窗口上次同步之后的坐标，消费后清空。换窗口时仍然以 changes 为准。
    pub touched: Vec<Point>,
    pub before: bool,
    pending: Step,
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    // 用有序边界计数即时检查体积。撤销极值格时边界能立即收回，不需要逐次遍历全部方块。
    axes: [BTreeMap<i32, usize>; 3],
    chunks: BTreeMap<Key, usize>,
}

fn adjust<K: Ord>(items: &mut BTreeMap<K, usize>, key: K, present: bool) {
    if present {
        *items.entry(key).or_default() += 1;
    } else if let Some(count) = items.get_mut(&key) {
        *count -= 1;
        if *count == 0 {
            items.remove(&key);
        }
    }
}

impl Draft {
    pub fn empty(&self) -> bool {
        self.changes.is_empty()
    }
    pub fn dirty(&self) -> bool {
        !self.pending.is_empty()
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty() || self.dirty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn chunks(&self) -> usize {
        self.chunks.len()
    }

    pub fn bounds(&self) -> Option<Selection> {
        let (&point, _) = self.changes.first_key_value()?;
        Some(Selection {
            min: std::array::from_fn(|i| {
                self.axes[i].first_key_value().map_or(point[i], |(&n, _)| n)
            }),
            max: std::array::from_fn(|i| {
                self.axes[i].last_key_value().map_or(point[i], |(&n, _)| n)
            }),
        })
    }

    fn set(&mut self, p: Point, next: Option<Change>) -> Option<Change> {
        let present = next.is_some();
        let previous = match next {
            Some(change) => self.changes.insert(p, change),
            None => self.changes.remove(&p),
        };
        if present != previous.is_some() {
            for (axis, value) in self.axes.iter_mut().zip(p) {
                adjust(axis, value, present);
            }
            adjust(
                &mut self.chunks,
                (p[0].div_euclid(16), p[2].div_euclid(16)),
                present,
            );
        }
        self.touched.push(p);
        self.version = self.version.wrapping_add(1);
        self.before = false;
        previous
    }

    /// 首次落笔时固定原始名称和物理区块指纹。之后的每一次修改都以同一份原文为准。
    pub(super) fn put(&mut self, scene: &Scene, p: Point, target: &str) -> Result<()> {
        ensure!(materials::allowed(target), "请从材料库选择可放置的方块。");
        let (name, fingerprint) = scene.original(p)?;
        if let Some(old) = self.changes.get(&p) {
            ensure!(
                old.fingerprint == fingerprint && old.original == name,
                "该位置的存档已从外部变更，请放弃这次草稿并重新读取。"
            );
            if old.target == target {
                return Ok(());
            }
        } else if name == target {
            return Ok(());
        }
        let next = (target != name).then(|| Change {
            original: name.to_owned(),
            target: target.to_owned(),
            fingerprint,
        });
        if next.is_some() && !self.changes.contains_key(&p) {
            ensure!(
                p[0] >= -30_000_000
                    && p[0] < 30_000_000
                    && p[2] >= -30_000_000
                    && p[2] < 30_000_000,
                "方块超出世界边界。"
            );
            if let Some(b) = self.bounds() {
                let candidate = Selection {
                    min: std::array::from_fn(|i| b.min[i].min(p[i])),
                    max: std::array::from_fn(|i| b.max[i].max(p[i])),
                };
                let [w, _, d] = candidate.size();
                ensure!(
                    w <= 1024 && d <= 1024 && candidate.volume() <= 1_048_576,
                    "这些修改相距过远，请先应用当前草稿。"
                );
            }
            ensure!(
                self.chunks.len() < 256
                    || self
                        .chunks
                        .contains_key(&(p[0].div_euclid(16), p[2].div_euclid(16))),
                "本次改动已涉及 256 个区块，请先应用。"
            );
        }
        let previous = self.set(p, next);
        self.pending.entry(p).or_insert(previous);
        Ok(())
    }

    pub fn finish(&mut self) {
        let mut group = std::mem::take(&mut self.pending);
        // 拖动经过同一格多次时，如果最终回到了原始状态，不留下无效历史。
        group.retain(|p, old| old.as_ref() != self.changes.get(p));
        if group.is_empty() {
            return;
        }
        self.redo.clear();
        self.undo.push_back(group);
        while self.undo.len() > 128 {
            self.undo.pop_front();
        }
    }

    /// 只接收已经过 region::direct 核对的联合预览。先复核旧草稿，全部通过后再一次性落为一笔。
    pub fn add_blueprint(&mut self, combined: &Changes) -> Result<()> {
        ensure!(
            !self.dirty()
                && combined.len() > self.changes.len()
                && self.changes.iter().all(|(point, old)| combined.get(point) == Some(old)),
            t("原草稿已改变，请重新预览。", "The draft changed. Preview again.")
        );
        // 预览已禁止覆盖草稿。同一坐标只会增加一次，撤销时仅移除蓝图的新增格，前面的笔划不动。
        for (&point, change) in combined {
            if !self.changes.contains_key(&point) {
                self.set(point, Some(change.clone()));
                self.pending.insert(point, None);
            }
        }
        self.finish();
        Ok(())
    }

    fn exchange(&mut self, step: Step) -> Step {
        step.into_iter()
            .map(|(p, next)| (p, self.set(p, next)))
            .collect()
    }

    pub fn cancel_stroke(&mut self) {
        let step = std::mem::take(&mut self.pending);
        self.exchange(step);
    }

    pub fn undo(&mut self) {
        self.finish();
        if let Some(step) = self.undo.pop_back() {
            let reverse = self.exchange(step);
            self.redo.push(reverse);
        }
    }

    pub fn redo(&mut self) {
        self.finish();
        if let Some(step) = self.redo.pop() {
            let reverse = self.exchange(step);
            self.undo.push_back(reverse);
        }
    }

    /// 清空草稿也能撤销。这里仅交换内存记录，绝不删除存档或时间线数据。
    pub fn clear(&mut self) {
        self.finish();
        let keys: Vec<_> = self.changes.keys().copied().collect();
        for key in keys {
            let old = self.set(key, None);
            self.pending.insert(key, old);
        }
        self.finish();
    }
}
