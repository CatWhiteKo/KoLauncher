//! 跨版本迁移分为只读计划与新实例发布。界面只能提交完整计划，不能传入任意下载地址、文件名或目录。
mod catalog;
mod publish;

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
    sync::Mutex,
};

type Key = (Source, String);

#[derive(Clone)]
struct Edge {
    project: String,
    version: String,
}

/// 只保留一个明确发布及其必要关系，避免大整合包将数百份历史版本目录常驻内存。
struct Candidate {
    key: Key,
    version: String,
    file: Artifact,
    sha1: Option<String>,
    needs: Vec<Edge>,
    excludes: Vec<Edge>,
}

impl Candidate {
    fn matches(&self, item: &Item) -> bool {
        self.file.size == item.size && self.sha1.as_deref() == Some(item.sha1.as_str())
    }
}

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

pub(crate) struct Row {
    pub(crate) name: String,
    pub(crate) current: String,
    pub(crate) enabled: bool,
    pub(crate) status: Status,
    // 搜索内容与原安装记录分开，个人别名和标签不发送到任何平台。
    pub(crate) search: String,
    candidate: Option<Candidate>,
    // 存储计划内的下标，避免依赖环导致无限递归。原始文件行始终位于所有新增前置之前。
    required_indices: Vec<usize>,
}

impl Row {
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
                Some(file),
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
            current: item.file.clone(),
            enabled: item.enabled,
            status,
            candidate,
            required_indices: Vec::new(),
        }
    }
}

pub(crate) struct Plan {
    source: Instance,
    // 平台筛选只需通用 Profile，已确认计划则必须保留完整组件选择，尤其是 OptiFine 的精确文件名。
    mc: String,
    loader: LoaderSelection,
    original: Vec<Item>,
    rows: Vec<Row>,
    dependencies: bool,
}

/// 请求包含冻结的目标组件、文件、依赖和新名称。外层任务只负责调度、取消、缺件提示与刷新实例库。
pub(crate) struct Request {
    plan: Plan,
    name: String,
}

impl Plan {
    pub(crate) fn rows(&self) -> &[Row] {
        &self.rows
    }
    pub(crate) fn original_count(&self) -> usize {
        self.original.len()
    }

    pub(crate) fn request(self, name: String) -> Box<Request> {
        Box::new(Request { plan: self, name })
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
        job.progress("核对目标加载器构建", 0, 0);
        ensure!(
            game::loader_versions(&profile.mc, loader.kind, job)?
                .iter()
                .any(|v| v.version == profile.loader_version),
            "所选加载器构建不适用于目标 Minecraft 版本，请刷新后重选。"
        );
        let mut original = managed::rescan(root, &item.target(), &[], false, job)?;
        // 计划不绘制缩略图和原实例诊断详情，尽早归还像素内存；保留文件身份和声明供发布时复核。
        for entry in &mut original {
            entry.icon = None;
            entry.relations = Default::default();
        }
        job.progress("识别模组来源", 0, original.len());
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
        let completed = Mutex::new(0usize);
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
                    match identity {
                        _ if old.locked => (),
                        Ok(None) => row.status = Status::Unknown,
                        Err(error) => row = Row::resolved(old, Err(error)),
                        Ok(Some(key)) if repeated.contains(&key) => {
                            row.status = Status::Blocked(
                                "同一项目有多个原文件，无法确定应保留哪一份。".into(),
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
                    row.name = display.title;
                    row.search = format!("{} {}", display.search, row.filename().to_lowercase());
                    let mut done = completed.lock().expect("迁移进度锁异常");
                    *done += 1;
                    job.progress(&format!("检查适配 · {}", old.name), *done, original.len());
                    Ok(row)
                })
                .collect::<Result<Vec<_>>>()
        })?;
        let mut plan = Self {
            source: item,
            mc,
            loader,
            original,
            rows,
            dependencies,
        };
        plan.expand(
            &profile,
            &mut positions,
            stopped.into_inner().expect("限流状态锁异常"),
            job,
        )?;
        plan.reconcile(job)?;
        job.check()?;
        Ok(plan)
    }

    /// 沿目标发布的必需关系扩展，新前置与原项目共用一张表。一个前置被多个模组需要时只下载一次。
    fn expand(
        &mut self,
        profile: &Profile,
        positions: &mut HashMap<Key, usize>,
        mut stopped: HashSet<Source>,
        job: &Job,
    ) -> Result<()> {
        let mut index = 0;
        let mut edges = 0usize;
        while index < self.rows.len() {
            job.check()?;
            let parent = index;
            index += 1;
            let row = &self.rows[parent];
            // 禁用的文件在新实例里仍为禁用。不允许其前置和冲突关系影响当前启用的模组。
            let Some(candidate) = row.candidate.as_ref().filter(|_| row.enabled) else {
                continue;
            };
            let source = candidate.key.0;
            let needs = candidate.needs.clone();
            edges += needs.len() + candidate.excludes.len();
            ensure!(edges <= 65536, "迁移计划包含过多依赖关系。");
            for edge in needs {
                job.check()?;
                let mut key = (source, edge.project.clone());
                let mut fixed = None;
                // 仅指定版本而未给项目号的关系先按唯一发布号定位，仍需复核版本所属项目。
                if key.1.is_empty() {
                    if let Some(c) = self
                        .rows
                        .iter()
                        .filter_map(|r| r.candidate.as_ref())
                        .find(|c| c.key.0 == source && c.version == edge.version)
                    {
                        key = c.key.clone();
                    } else if stopped.contains(&source) || !self.dependencies {
                        self.rows[parent]
                            .block(format!("无法补齐指定的前置版本 {}。", edge.version));
                        break;
                    } else {
                        match catalog::exact(profile, &edge, job) {
                            Ok(c) => {
                                key = c.key.clone();
                                fixed = Some(c);
                            }
                            Err(error) => {
                                if catalog::throttled(&error) {
                                    stopped.insert(source);
                                }
                                self.rows[parent].status = Status::Failed(format!(
                                    "核对前置 {} 失败，{error:#}",
                                    edge.version
                                ));
                                break;
                            }
                        }
                    }
                }
                let child = if let Some(&child) = positions.get(&key) {
                    child
                } else {
                    if !self.dependencies {
                        self.rows[parent]
                            .block(format!("缺少前置 {}，自动安装前置已关闭。", key.1));
                        break;
                    }
                    ensure!(
                        self.rows.len() - self.original.len() < 2048,
                        "本次新增的前置模组过多。"
                    );
                    job.progress(&format!("检查必需前置 · {}", key.1), 0, 0);

                    let result = if let Some(c) = fixed {
                        Ok(Some(c))
                    } else if stopped.contains(&source) {
                        Err(anyhow::anyhow!("平台已限流，请稍后重新检查。"))
                    } else if !edge.version.is_empty() {
                        catalog::exact(profile, &edge, job).map(Some)
                    } else {
                        catalog::latest(profile, &key, None, job)
                    };
                    job.check()?;
                    let (status, candidate) = match result {
                        Ok(Some(c)) => (Status::Dependency, Some(c)),
                        Ok(None) => (Status::Unavailable, None),
                        Err(error) => {
                            if catalog::throttled(&error) {
                                stopped.insert(source);
                            }
                            eprintln!("迁移前置查询失败，{}，{error:#}", key.1);
                            (Status::Failed(format!("{error:#}")), None)
                        }
                    };
                    let child = self.rows.len();
                    positions.insert(key.clone(), child);
                    self.rows.push(Row {
                        name: format!("必需前置 · {}", key.1),
                        search: format!(
                            "{} {}",
                            key.1,
                            candidate.as_ref().map_or("", |c| c.file.path.as_str())
                        )
                        .to_lowercase(),
                        current: String::new(),
                        enabled: true,
                        status,
                        candidate,
                        required_indices: Vec::new(),
                    });
                    child
                };
                // 不用“最新”覆盖精确依赖，也不在确认前擅自替换已选的不同发布。
                let dep = &self.rows[child];
                if !dep.enabled
                    || (!edge.version.is_empty()
                        && dep
                            .candidate
                            .as_ref()
                            .is_some_and(|c| c.version != edge.version))
                {
                    let reason = if !dep.enabled {
                        format!("需要的前置 {} 已禁用。", dep.name)
                    } else {
                        format!(
                            "需要 {} 的指定版本 {}，与计划不符。",
                            dep.name, edge.version
                        )
                    };
                    self.rows[parent].block(reason);
                    break;
                }
                self.rows[parent].required_indices.push(child);
            }
        }
        Ok(())
    }

    /// 按文件系统比较键识别重名，再检查跨项目冲突和传递依赖。结果不依赖文件遍历或并行返回次序。
    fn reconcile(&mut self, job: &Job) -> Result<()> {
        let mut names = HashMap::new();
        let mut projects = HashMap::new();
        let mut versions = HashMap::new();
        let mut blockers = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let Some(c) = &row.candidate else { continue };
            if let Some(other) = names.insert(files::key(&c.file.path), i) {
                blockers.push((i, other, "目标文件重名"));
            }
            if row.enabled && row.status.included() {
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
                    blockers.push((i, other, "平台声明不兼容"));
                }
            }
        }
        for (a, b, reason) in blockers {
            let left = self.rows[a].name.clone();
            let right = self.rows[b].name.clone();
            self.rows[a].block(format!("{reason} · {right}"));
            self.rows[b].block(format!("{reason} · {left}"));
        }
        // 从不能安装的节点反向传播，不让依赖缺失的上层项目以成功状态进入计划。
        let mut reverse = vec![Vec::new(); self.rows.len()];
        let mut stack = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            if !row.status.included() {
                stack.push(i);
            }
            for &child in &row.required_indices {
                reverse[child].push(i);
            }
        }
        while let Some(i) = stack.pop() {
            for &parent in &reverse[i] {
                if self.rows[parent].status.included() {
                    let reason = format!("必需前置 {} 无法迁移。", self.rows[i].name);
                    self.rows[parent].block(reason);
                    stack.push(parent);
                }
            }
        }
        // 只保留从可迁移原项目仍可达的新增文件，避免因上游项目被阻止而安装多余前置。
        let mut reached = HashSet::new();
        stack.extend((0..self.original.len()).filter(|&i| self.rows[i].status.included()));
        while let Some(i) = stack.pop() {
            if reached.insert(i) {
                stack.extend(self.rows[i].required_indices.iter().copied());
            }
        }
        for (i, row) in self.rows.iter_mut().enumerate().skip(self.original.len()) {
            if !reached.contains(&i) {
                row.block("所需的上层项目未加入本次迁移。".into());
            }
        }
        Ok(())
    }
}
