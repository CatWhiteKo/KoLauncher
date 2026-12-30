//! 本机实例对比。路径、身份和操作方向都来自同一份只读计划，界面只能勾选行号。
mod policy;
mod scan;
mod transaction;
mod view;

use super::*;
use crate::{io::physical::file_id, library::DirectoryId, packs::managed};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    time::SystemTime,
};

// 对比只在主动进入工具并请求预览时执行；普通启动路径不读取这些文件。
const MAX_ROWS: usize = 16_384;
const MAX_CHANGES: usize = 1024;
const MAX_FILE: u64 = 2 << 30;
const MAX_BYTES: u64 = 24 << 30;
const MAX_CONFIG: u64 = 1 << 20;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Mod,
    Config,
    Resource,
    Shader,
}

impl Kind {
    const ALL: [Self; 4] = [Self::Mod, Self::Config, Self::Resource, Self::Shader];

    fn folder(self) -> &'static str {
        match self {
            Self::Mod => "mods",
            Self::Config => "config",
            Self::Resource => "resourcepacks",
            Self::Shader => "shaderpacks",
        }
    }

    fn tab(self) -> (&'static str, &'static str) {
        match self {
            Self::Mod => ("mods", t("模组", "Mods")),
            Self::Config => ("settings", t("配置", "Configs")),
            Self::Resource => ("package", t("资源包", "Resources")),
            Self::Shader => ("mountain", t("光影", "Shaders")),
        }
    }
}

// 物理编号绑定预览时的原件；摘要另存，不能靠同长度、同时间的属性替代内容复核。
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    identity: (u64, u128),
    modified: SystemTime,
    bytes: u64,
    readonly: bool,
}

impl Stamp {
    fn read(file: &File) -> Result<Self> {
        let meta = file.metadata()?;
        Ok(Self {
            identity: file_id(file)?,
            modified: meta.modified()?,
            bytes: meta.len(),
            readonly: meta.permissions().readonly(),
        })
    }
}

struct Entry {
    kind: Kind,
    path: String,
    title: String,
    version: String,
    ids: Vec<String>,
    bytes: u64,
    digest: [u8; 32],
    // 文件夹按相对路径和全部成员摘要比较，只展示，不把任意目录树复制进另一实例。
    stamp: Option<Stamp>,
    active: bool,
    locked: bool,
    valid: bool,
}

impl Entry {
    fn name(&self) -> &str {
        self.path.split_once('/').expect("分类目录下的相对路径").1
    }

    // 同一 JAR 的启用、停用名称属于同一个槽位，不能向另一个后缀偷偷写一份。
    fn slot(&self) -> String {
        if self.kind == Kind::Mod {
            let (base, _) = managed::jar_name(self.name()).expect("已核对的模组名");
            return packs::local_file_key(&format!("mods/{base}"));
        }
        packs::local_file_key(&self.path)
    }

    fn destination(&self) -> String {
        // 新增模组一律保持停用，用户在目标实例核对依赖后才能实际加载代码。
        if self.kind == Kind::Mod && self.active {
            format!("{}.disabled", self.path)
        } else {
            self.path.clone()
        }
    }
}

struct Side {
    item: Instance,
    game: DirectoryId,
    entries: Vec<Entry>,
    // 未展示的配置和未知文件仍占用路径。不能把隐私过滤误解成“目标不存在”。
    names: BTreeMap<String, String>,
    directories: BTreeMap<String, DirectoryId>,
    policy: policy::Policy,
    omitted: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Action {
    Add,
    Replace,
    Locked,
    Active,
    Conflict,
    Incompatible,
    Unverified,
    Folder,
    State,
    RightOnly,
    Same,
}

impl Action {
    fn allowed(self) -> bool {
        matches!(self, Self::Add | Self::Replace)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Add => t("新增到目标", "Add to target"),
            Self::Replace => t("备份后替换目标文件", "Replace target file after backup"),
            Self::Locked => t("版本已锁定", "Version locked"),
            Self::Active => t(
                "目标正在使用此文件，请先停用",
                "Disable this file in the target first",
            ),
            Self::Conflict => t("名称、模组 ID 或路径冲突", "Name, mod ID or path conflict"),
            Self::Incompatible => t("游戏版本或加载器不匹配", "Game or loader mismatch"),
            Self::Unverified => t(
                "只读：无法安全核实文件或启用状态",
                "Read-only: unverifiable file or activation state",
            ),
            Self::Folder => t(
                "目录包只对比，不覆盖目录树",
                "Folder packs are compared only",
            ),
            Self::State => t(
                "内容相同，仅名称或状态不同",
                "Same content, different name or state",
            ),
            Self::RightOnly => t("仅目标拥有，保留原件", "Target only; keep as is"),
            Self::Same => t("内容一致", "Identical"),
        }
    }
}

struct Row {
    left: Option<usize>,
    right: Option<usize>,
    action: Action,
    search: String,
}

// 同一条目可以有多个顶层声明。只用真实 ID 和基名关联改名文件，不从文件名猜版本。
#[derive(Default)]
struct Matches(BTreeMap<String, Vec<usize>>);

impl Matches {
    fn keys(entry: &Entry) -> impl Iterator<Item = String> + '_ {
        std::iter::once(entry.slot()).chain(entry.ids.iter().map(|id| format!("id:{id}")))
    }

    fn build(side: &Side) -> Self {
        let mut index = Self::default();
        for (position, entry) in side.entries.iter().enumerate() {
            for key in Self::keys(entry) {
                // 只需区分唯一和多义，限制重复 ID 对索引及候选查找的放大。
                let hits = index.0.entry(key).or_default();
                if hits.len() < 2 {
                    hits.push(position);
                }
            }
        }
        index
    }

    fn find(&self, entry: &Entry) -> BTreeSet<usize> {
        Self::keys(entry)
            .filter_map(|key| self.0.get(&key))
            .flatten()
            .copied()
            .collect()
    }
}

struct Plan {
    source: Side,
    target: Side,
    rows: Vec<Row>,
}

impl Plan {
    fn compare(root: &Path, left: Instance, right: Instance, job: &Job) -> Result<Self> {
        // 两个目录名可能属于不同挂载库；UUID、物理目录和 MMC 快照都必须独立且有效。
        ensure!(
            left.uuid != right.uuid && left.path != right.path,
            "{}",
            t("请选择两个不同的实例。", "Choose two distinct instances.")
        );
        let source = scan::inspect(root, left, job)?;
        let target = scan::inspect(root, right, job)?;
        ensure!(
            source.game != target.game,
            "{}",
            t("两个实例共用游戏目录。", "The game folders are identical.")
        );
        let mut plan = Self {
            source,
            target,
            rows: Vec::new(),
        };
        plan.pair(job)?;
        Ok(plan)
    }

    fn pair(&mut self, job: &Job) -> Result<()> {
        let source = Matches::build(&self.source);
        let target = Matches::build(&self.target);
        let mut paired = BTreeSet::new();
        for (position, entry) in self.source.entries.iter().enumerate() {
            job.check()?;
            let candidates = target.find(entry);
            let right = candidates.first().copied().filter(|index| {
                candidates.len() == 1
                    && !paired.contains(index)
                    && source.find(&self.target.entries[*index]).len() == 1
            });
            // 同名启停两份、拆包和合包均不能用单行勾选来授权；保留另一侧独立行供排查。
            let duplicate = source.find(entry).len() != 1
                || (!candidates.is_empty() && right.is_none())
                || right.is_some_and(|index| target.find(&self.target.entries[index]).len() != 1);
            if let Some(index) = right {
                paired.insert(index);
            }
            let other = right.map(|index| &self.target.entries[index]);
            let action = if duplicate {
                Action::Conflict
            } else {
                self.classify(entry, other)
            };
            self.rows.push(Row {
                left: Some(position),
                right,
                action,
                search: String::new(),
            });
        }
        for position in 0..self.target.entries.len() {
            if !paired.contains(&position) {
                self.rows.push(Row {
                    left: None,
                    right: Some(position),
                    action: Action::RightOnly,
                    search: String::new(),
                });
            }
        }
        // 只预计算名称、版本、相对路径和 ID 的检索键。配置正文、账号和绝对路径不进入 UI。
        for row in &mut self.rows {
            job.check()?;
            for entry in row
                .left
                .map(|index| &self.source.entries[index])
                .into_iter()
                .chain(row.right.map(|index| &self.target.entries[index]))
            {
                row.search.push_str(&entry.path);
                row.search.push(' ');
                row.search.push_str(&entry.title);
                row.search.push(' ');
                row.search.push_str(&entry.version);
                for id in &entry.ids {
                    row.search.push(' ');
                    row.search.push_str(id);
                }
                row.search.push('\n');
            }
            row.search = row.search.to_lowercase();
        }
        self.rows.sort_by(|first, second| {
            first
                .action
                .cmp(&second.action)
                .then_with(|| first.search.cmp(&second.search))
        });
        Ok(())
    }

    fn classify(&self, entry: &Entry, other: Option<&Entry>) -> Action {
        if let Some(other) = other
            && entry.digest == other.digest
            && entry.stamp.is_some() == other.stamp.is_some()
        {
            return if entry.path == other.path
                && entry.active == other.active
                && entry.locked == other.locked
            {
                Action::Same
            } else {
                Action::State
            };
        }
        if entry.locked
            || other.is_some_and(|other| other.locked)
            || self.target.policy.locked.contains(&entry.slot())
        {
            return Action::Locked;
        }
        // 配置可能仍引用已移走的包。新增同名 ZIP 也会使它自动启用，按在用文件保护。
        if other.is_some_and(|other| other.active)
            || self.target.policy.active(entry.kind, entry.name())
        {
            return Action::Active;
        }
        if entry.stamp.is_none() || other.is_some_and(|other| other.stamp.is_none()) {
            return Action::Folder;
        }
        if !entry.valid
            || !self.target.policy.known(entry.kind)
            || other.is_some_and(|other| {
                !other.valid || other.stamp.is_some_and(|stamp| stamp.readonly)
            })
        {
            return Action::Unverified;
        }
        let from = &self.source.item;
        let to = &self.target.item;
        if matches!(entry.kind, Kind::Mod | Kind::Config)
            && (from.version != to.version
                || from.loader != to.loader
                || from.extra_lite != to.extra_lite
                || (entry.kind == Kind::Mod && to.loader.is_empty()))
        {
            return Action::Incompatible;
        }
        // 不重命名或移除已存在的另一版本。名称有歧义、目录层次冲突时必须由玩家先处理。
        let destination = entry.destination();
        if !packs::safe_relative(&destination)
            || other.is_some_and(|other| other.path != destination || other.ids != entry.ids)
        {
            return Action::Conflict;
        }
        for (end, _) in destination.match_indices('/') {
            let parent = &destination[..end];
            if self
                .target
                .names
                .contains_key(&packs::local_file_key(parent))
                && !self.target.directories.contains_key(parent)
            {
                return Action::Conflict;
            }
        }
        if other.is_some() {
            Action::Replace
        } else if self
            .target
            .names
            .contains_key(&packs::local_file_key(&destination))
            || self.target.names.contains_key(&entry.slot())
        {
            Action::Conflict
        } else {
            Action::Add
        }
    }

    fn sides(&self, row: &Row) -> (Option<&Entry>, Option<&Entry>) {
        (
            row.left.map(|index| &self.source.entries[index]),
            row.right.map(|index| &self.target.entries[index]),
        )
    }
}

enum Outcome {
    Preview(Plan),
    Synced {
        count: usize,
        created: jiff::Timestamp,
        target: Instance,
        changed: Vec<packs::Kind>,
    },
}

#[derive(Default)]
pub(super) struct Panel {
    source: Option<Instance>,
    target: Option<Instance>,
    plan: Option<Plan>,
    task: Option<Task<Outcome>>,
    selected: BTreeSet<usize>,
    filter: usize,
    query: String,
    identical: bool,
    review: bool,
    receipt: Option<(usize, jiff::Timestamp)>,
}

impl Panel {
    pub(super) fn job(&self) -> Option<&Job> {
        self.task.as_ref().map(|task| &task.job)
    }

    pub(super) fn uses(&self, id: &str) -> bool {
        self.task.is_some()
            && [self.source.as_ref(), self.target.as_ref()]
                .into_iter()
                .flatten()
                .any(|item| item.id == id)
    }

    pub(super) fn poll(&mut self) -> Result<Option<(Instance, Vec<packs::Kind>)>> {
        // 关页后仍由 Studio 取回结果；取消或失败都不重新启用已经消费的勾选。
        let cancelled = self.job().is_some_and(Job::cancelled);
        if let Some(result) = Task::take(&mut self.task) {
            if cancelled {
                return Ok(None);
            }
            match result? {
                Outcome::Preview(plan) => self.plan = Some(plan),
                Outcome::Synced {
                    count,
                    created,
                    target,
                    changed,
                } => {
                    self.receipt = Some((count, created));
                    if !changed.is_empty() {
                        return Ok(Some((target, changed)));
                    }
                }
            }
        }
        Ok(None)
    }
}
