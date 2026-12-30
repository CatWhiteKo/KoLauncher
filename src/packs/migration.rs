//! 跨版本迁移分为只读计划与新实例发布。界面只能提交完整计划，不能传入任意下载地址、文件名或目录。
mod catalog;
mod discovery;
mod finder;
mod publish;
mod replace;
mod resolve;

pub(crate) use discovery::{Builds, Matrix, MAX_PICKS};
pub(crate) use finder::{Choice, Finder};

use super::{
    Artifact, Kind, Origin, Profile, Source, curse, files,
    managed::{self, Item},
    network,
};
use crate::{
    game::{self, LoaderSelection},
    job::Job,
    library::Instance,
};
use anyhow::{Context, Result, ensure};
use rayon::prelude::*;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex},
};

type Key = (Source, String);

// 并行识别时就要约束常驻关系数，不能等所有项目清单都积存在内存中才检查。
const MAX_RELATIONS: usize = 65_536;

/// 固定提示随界面语言切换，平台项目名、版本号和用户自己的文件名一律保留原文。
pub(crate) fn wording(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

#[derive(Clone)]
struct Edge {
    project: String,
    version: String,
}

/// 只保留一个明确发布及其必要关系，避免大整合包将数百份历史版本目录常驻内存。
#[derive(Clone)]
struct Candidate {
    key: Key,
    version: String,
    file: Artifact,
    sha1: Option<String>,
    // 仅保留平台解析器已识别的运行侧，随精确发布的摘要写入来源记录，供后续本地展示使用。
    environment: Option<&'static str>,
    needs: Vec<Edge>,
    excludes: Vec<Edge>,
}

impl Candidate {
    fn matches(&self, item: &Item) -> bool {
        self.file.size == item.size && self.sha1.as_deref() == Some(item.sha1.as_str())
    }

    fn account(&self, count: &mut usize) -> Result<()> {
        // 禁用项目的关系也会随计划保存，必须计入预算，即使本次不展开其前置。
        *count += self.needs.len() + self.excludes.len();
        ensure!(*count <= MAX_RELATIONS, "{}", wording(
            "所选模组包含过多依赖关系，请减少项目。", "Too many mod dependencies. Select fewer mods.",
        ));
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) enum Status {
    Copy,
    Download,
    Dependency,
    Locked,
    Unknown,
    Unavailable,
    Failed(String),
    Blocked(String),
}

impl Status {
    pub(crate) fn included(&self) -> bool {
        matches!(self, Self::Copy | Self::Download | Self::Dependency)
    }
}

#[derive(Clone)]
pub(crate) struct Row {
    pub(crate) name: String,
    pub(crate) current: String,
    pub(crate) enabled: bool,
    pub(crate) status: Status,
    // 搜索内容与原安装记录分开，个人别名和标签不发送到任何平台。
    pub(crate) search: String,
    // 保留原平台身份。即使玩家选择了替代品，也不能让需要旧项目的其他模组误认前置已满足。
    project: Option<Key>,
    pub(crate) replacement: Option<Choice>,
    // 各轮只共享不可变的已核验发布；精确约束改变候选时，单独保留撤销替代要用的默认发布。
    candidate: Option<Arc<Candidate>>,
    preferred: Option<Arc<Candidate>>,
    // 存储计划内的下标，避免依赖环导致无限递归。原始文件行始终位于所有新增前置之前。
    required_indices: Vec<usize>,
}

impl Row {
    pub(crate) fn source(&self) -> Option<Source> {
        self.candidate.as_ref().map(|file| file.key.0)
            .or_else(|| self.project.as_ref().map(|key| key.0))
    }

    pub(crate) fn filename(&self) -> &str {
        self.candidate
            .as_ref()
            .map_or("", |c| c.file.path.trim_start_matches("mods/"))
    }

    fn block(&mut self, reason: String) {
        if self.status.included() {
            self.status = Status::Blocked(reason);
        }
    }

    fn resolved(item: &Item, result: Result<Option<Candidate>>) -> Self {
        let (status, candidate) = match result {
            _ if item.locked => (Status::Locked, None),
            Ok(Some(file)) => (
                if file.matches(item) {
                    Status::Copy
                } else {
                    Status::Download
                },
                Some(Arc::new(file)),
            ),
            Ok(None) => (Status::Unavailable, None),
            Err(error) => {
                eprintln!("检查模组迁移失败，{}，{error:#}", item.file);
                (Status::Failed(format!("{error:#}")), None)
            }
        };
        Self {
            name: item.name.clone(),
            search: String::new(),
            project: None,
            replacement: None,
            current: item.file.clone(),
            enabled: item.enabled,
            status,
            candidate,
            preferred: None,
            required_indices: Vec::new(),
        }
    }
}

pub(crate) struct Plan {
    // 先选模组时不存在源实例。这里明确区分两条入口，禁止用当前选中实例补齐空来源。
    source: Option<Instance>,
    // 平台筛选只需通用 Profile，已确认计划则必须保留完整组件选择，尤其是 OptiFine 的精确文件名。
    mc: String,
    loader: LoaderSelection,
    original: Arc<[Item]>,
    // 根项目来自玩家选择或源实例；后续插入的前置不参与覆盖率，也不能被当作根项目替换。
    roots: usize,
    rows: Vec<Row>,
    dependencies: bool,
}

/// 请求包含冻结的目标组件、文件、依赖和新名称。外层任务只负责调度、取消、缺件提示与刷新实例库。
pub(crate) struct Request {
    plan: Arc<Plan>,
    name: String,
}

impl Plan {
    pub(crate) fn rows(&self) -> &[Row] {
        &self.rows
    }
    pub(crate) fn original_count(&self) -> usize {
        self.roots
    }

    pub(crate) fn dependencies(&self) -> bool {
        self.dependencies
    }

    pub(crate) fn request(self: Arc<Self>, name: String) -> Box<Request> {
        Box::new(Request { plan: self, name })
    }

    /// 创建时仅允许跳过列表已明确标出的无适配项；迁移时不能静默放弃玩家手选的替代品。
    pub(crate) fn ready(&self) -> bool {
        let roots = &self.rows[..self.roots];
        roots.iter().any(|row| row.status.included())
            && roots.iter().all(|row| {
                row.status.included()
                    || (row.replacement.is_none()
                        && (self.source.is_some() || matches!(row.status, Status::Unavailable)))
            })
    }

    /// 在同一轮中核验原实例、目标加载器、模组归属。手动回退或改选目标时由 Task 取消整轮。
    pub(crate) fn check(
        root: &Path,
        item: Instance,
        mc: String,
        loader: LoaderSelection,
        dependencies: bool,
        job: &Job,
    ) -> Result<Self> {
        ensure!(
            loader.optifine.is_none() || loader.kind == game::ModLoader::Forge,
            "仅 Forge 迁移支持安装 OptiFine。"
        );
        let profile = Profile {
            mc: mc.clone(),
            loader: loader.kind.id().into(),
            loader_version: loader.version.clone(),
        };
        profile.validate(false)?;
        let _guard = item.cover_guard()?;
        ensure!(
            item.read_target(root)? == item,
            "原实例已变化，请重新选择。"
        );
        job.progress(wording("核对目标加载器构建", "Verifying loader build"), 0, 0);
        ensure!(
            game::loader_versions(&profile.mc, loader.kind, job)?
                .iter()
                .any(|v| v.version == profile.loader_version),
            "所选加载器构建不适用于目标 Minecraft 版本，请刷新后重选。"
        );
        let mut original = managed::rescan(root, &item.target(), &[], false, job)?;
        ensure!(original.len() <= 8192, "需要检查的原模组过多。");
        // 计划不绘制缩略图和原实例诊断详情，尽早归还像素内存；保留文件身份和声明供发布时复核。
        for entry in &mut original {
            entry.icon = None;
            entry.relations = Default::default();
        }
        job.progress(wording("识别模组来源", "Identifying mods"), 0, original.len());
        let labels = managed::labels::Book::read(root)?;
        let mut stopped = HashSet::new();
        let identities = catalog::identify(&original, &mut stopped, job)?;
        let registry = catalog::Registry::read(&original, &mut stopped, job)?;
        let mut positions = HashMap::new();
        let mut repeated = HashSet::new();
        for (i, identity) in identities.iter().enumerate() {
            if let Ok(Some(key)) = identity
                && positions.insert(key.clone(), i).is_some()
            {
                repeated.insert(key.clone());
            }
        }
        // 查询并行度受单独上限约束。一个来源限流后只停止该来源，已查到的结果和另一平台仍可用。
        let stopped = Mutex::new(stopped);
        let completed = Mutex::new((0usize, 0usize));
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(job.download_parallelism().clamp(1, 3))
            .build()?;
        let rows = pool.install(|| {
            identities
                .into_par_iter()
                .enumerate()
                .map(|(i, identity)| -> Result<Row> {
                    job.check()?;
                    let old = &original[i];
                    let mut row = Row::resolved(old, Ok(None));
                    let project = identity.as_ref().ok().cloned().flatten();
                    match identity {
                        _ if old.locked => (),
                        Ok(None) => row.status = Status::Unknown,
                        Err(error) => row = Row::resolved(old, Err(error)),
                        Ok(Some(key)) if repeated.contains(&key) => {
                            row.status = Status::Blocked(
                                wording("同一项目有多个原文件，无法确定应保留哪一份。",
                                    "Multiple original files belong to this project.").into(),
                            )
                        }
                        Ok(Some(key)) => {
                            let result = if stopped.lock().expect("限流状态锁异常").contains(&key.0)
                            {
                                Err(anyhow::anyhow!("平台已限流，请稍后重新检查。"))
                            } else {
                                catalog::latest(&profile, &key, Some((old, &registry)), job)
                            };
                            job.check()?;
                            if let Err(error) = &result
                                && catalog::throttled(error)
                            {
                                stopped.lock().expect("限流状态锁异常").insert(key.0);
                            }
                            row = Row::resolved(old, result);
                        }
                    }
                    // 复用已安装列表的中文、拼音、标签与别名索引，将目标文件名也纳入本地筛选。
                    let display = labels.index(old);
                    row.project = project;
                    row.name = display.title;
                    // 文件名随精确约束变化，筛选时只匹配最终候选，不能留下求解前的文件名。
                    row.search = display.search;
                    let mut progress = completed.lock().expect("迁移进度锁异常");
                    if let Some(file) = &row.candidate {
                        file.account(&mut progress.1)?;
                    }
                    progress.0 += 1;
                    job.progress(&format!("{} · {}", wording("检查适配", "Checking"), old.name), progress.0, original.len());
                    Ok(row)
                })
                .collect::<Result<Vec<_>>>()
        })?;
        let mut plan = Self {
            source: Some(item),
            mc,
            loader,
            roots: original.len(),
            original: original.into(),
            rows,
            dependencies,
        };
        plan.expand(
            &profile,
            &positions,
            stopped.into_inner().expect("限流状态锁异常"),
            job,
        )?;
        plan.reconcile(job)?;
        job.check()?;
        Ok(plan)
    }

    /// 先移除已知缺前置的链及其孤立文件，再检查实际会一起安装的项目。不能让已放弃的替代前置误伤独立模组。
    fn reconcile(&mut self, job: &Job) -> Result<()> {
        self.prune(job)?;
        let mut names = HashMap::new();
        let mut digests = HashMap::new();
        let mut owners = HashMap::new();
        let mut projects = HashMap::new();
        let mut versions = HashMap::new();
        let mut blockers = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            job.check()?;
            if !row.status.included() {
                continue;
            }
            let Some(c) = &row.candidate else { continue };
            if let Some(other) = names.insert(files::key(&c.file.path), i) {
                blockers.push((i, other, wording("目标文件重名", "Duplicate filename")));
            }
            // 禁用文件也需要独立的来源记录。不同平台同一附件不可借改名重复安装。
            if let Some(other) = owners.insert(c.key.clone(), i) {
                blockers.push((i, other, wording("重复项目", "Duplicate project")));
            }
            let digest = c.sha1.as_ref().unwrap_or(&c.file.hash);
            if let Some(other) = digests.insert(digest, i) {
                blockers.push((i, other, wording("重复附件", "Duplicate file")));
            }
            if row.enabled {
                projects.insert(c.key.clone(), i);
                versions.insert((c.key.0, c.version.clone()), i);
            }
        }
        for (i, row) in self.rows.iter().enumerate() {
            job.check()?;
            let Some(c) = row
                .candidate
                .as_ref()
                .filter(|_| row.enabled && row.status.included())
            else {
                continue;
            };
            for edge in &c.excludes {
                let other = if edge.project.is_empty() {
                    versions.get(&(c.key.0, edge.version.clone()))
                } else {
                    projects.get(&(c.key.0, edge.project.clone()))
                };
                if let Some(&other) = other
                    && (edge.version.is_empty()
                        || self.rows[other]
                            .candidate
                            .as_ref()
                            .is_some_and(|t| t.version == edge.version))
                {
                    blockers.push((i, other, wording("平台声明不兼容", "Incompatible")));
                }
            }
        }
        for (a, b, reason) in blockers {
            let left = self.rows[a].name.clone();
            let right = self.rows[b].name.clone();
            self.rows[a].block(format!("{reason} · {right}"));
            self.rows[b].block(format!("{reason} · {left}"));
        }
        // 文件重名与硬冲突造成的新阻断还要沿依赖链传播一次。
        self.prune(job)?;
        self.verify_dependencies(job)
    }

    fn prune(&mut self, job: &Job) -> Result<()> {
        // 从不能安装的节点反向传播，不让依赖缺失的上层项目以成功状态进入计划。
        let mut reverse = vec![Vec::new(); self.rows.len()];
        let mut stack = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            job.check()?;
            if !row.status.included() {
                stack.push(i);
            }
            for &child in &row.required_indices {
                reverse[child].push(i);
            }
        }
        while let Some(i) = stack.pop() {
            job.check()?;
            for &parent in &reverse[i] {
                if self.rows[parent].status.included() {
                    let reason = format!("{} · {}", wording("前置不可用", "Dependency unavailable"), self.rows[i].name);
                    self.rows[parent].block(reason);
                    stack.push(parent);
                }
            }
        }
        // 只保留从可迁移原项目仍可达的新增文件，避免因上游项目被阻止而安装多余前置。
        let mut reached = HashSet::new();
        stack.extend((0..self.roots).filter(|&i| self.rows[i].status.included()));
        while let Some(i) = stack.pop() {
            job.check()?;
            if reached.insert(i) {
                stack.extend(self.rows[i].required_indices.iter().copied());
            }
        }
        for (i, row) in self.rows.iter_mut().enumerate().skip(self.roots) {
            if !reached.contains(&i) {
                row.block(wording("上层项目未纳入计划。", "Not required by the final selection.").into());
            }
        }
        Ok(())
    }
}
