//! 新建、迁移及替代共用同一轮选版。只采用玩家选择的项目、平台正式版和实际声明的精确约束。
use super::*;
use std::collections::BTreeMap;

// 约束只来自 Modrinth 的精确发布号。用项目号排序，避免列表顺序和哈希表遍历顺序改变环的处理。
type Pins = BTreeMap<String, String>;
type Found = std::result::Result<Arc<Candidate>, Status>;
const MAX_ADDED: usize = 2048;
const MAX_PASSES: usize = 128;

#[derive(Clone, Hash, PartialEq, Eq)]
enum Lookup {
    Latest(Key),
    Version(Key),
}

/// 缓存仅活到这次复核结束。换构建、重新检查或撤销替代时，不把上轮的网络错误和前置带入新图。
struct Resolver<'a, Fetch> {
    job: &'a Job,
    fetch: Fetch,
    stopped: HashSet<Source>,
    cache: HashMap<Lookup, Found>,
    requests: usize,
    relations: usize,
    work: usize,
}

impl<Fetch: FnMut(&Lookup) -> Result<Option<Candidate>>> Resolver<'_, Fetch> {
    /// 正向展开和遇到冲突时的回环检查共用预算，避免稠密依赖图绕过总工作量限制。
    fn account_work(&mut self, edges: usize) -> Result<()> {
        self.work += 1 + edges;
        ensure!(
            self.work <= MAX_RELATIONS * 32,
            "{}",
            wording(
                "前置约束过于复杂，请精简选择。",
                "Dependency graph too complex. Reduce the selection.",
            )
        );
        Ok(())
    }

    /// 同一发布可能先由项目目录、再由仅带版本号的依赖命中。只计费一次，且两次必须是同一个文件。
    fn remember(&mut self, file: Arc<Candidate>) -> Result<Arc<Candidate>> {
        let identity = Lookup::Version((file.key.0, file.version.clone()));
        if let Some(Ok(prior)) = self.cache.get(&identity) {
            ensure!(
                prior.key == file.key
                    && prior.file.path == file.file.path
                    && prior.file.hash == file.file.hash
                    && prior.file.size == file.file.size,
                "{}",
                wording(
                    "同一发布的项目或附件不一致。",
                    "Conflicting project or file for one release."
                )
            );
            return Ok(prior.clone());
        }
        file.account(&mut self.relations)?;
        self.cache.insert(identity, Ok(file.clone()));
        Ok(file)
    }

    /// 外层错误表示取消、超限或身份异常；平台上的缺项和查询失败保留为具体行状态。
    fn read(&mut self, request: Lookup) -> Result<Found> {
        self.job.check()?;
        if let Some(result) = self.cache.get(&request) {
            return Ok(result.clone());
        }
        let (source, id) = match &request {
            Lookup::Latest(key) | Lookup::Version(key) => key,
        };
        if self.stopped.contains(source) {
            return Ok(Err(Status::Failed(
                wording("平台已限流，请稍后重试。", "Rate limited. Retry later.").into(),
            )));
        }
        // 同时限制失败请求和旧候选被替换后留下的缓存，避免依赖环不断产生新的发布号。
        self.requests += 1;
        ensure!(
            self.requests <= MAX_ADDED * 2,
            "{}",
            wording(
                "需要核对的前置发布过多，请精简选择。",
                "Too many dependency releases. Reduce the selection.",
            )
        );
        self.job.progress(
            &format!("{} · {id}", wording("检查必需前置", "Checking dependency")),
            0,
            0,
        );
        let response = (self.fetch)(&request);
        self.job.check()?;
        let result = match response {
            Ok(Some(file)) => {
                let matches = match &request {
                    Lookup::Latest(key) => &file.key == key,
                    Lookup::Version((site, version)) => {
                        file.key.0 == *site && file.version == *version
                    }
                };
                ensure!(
                    matches,
                    "{}",
                    wording("前置发布身份不符。", "Dependency identity mismatch.")
                );
                Ok(self.remember(Arc::new(file))?)
            }
            Ok(None) => Err(Status::Unavailable),
            Err(error) => {
                if catalog::throttled(&error) {
                    self.stopped.insert(*source);
                }
                eprintln!("核对前置发布 {id} 失败，{error:#}");
                Err(Status::Failed(format!(
                    "{} · {id}",
                    wording("无法核对前置发布", "Cannot verify dependency")
                )))
            }
        };
        self.cache.insert(request, result.clone());
        Ok(result)
    }

    /// 先确认仅给出版本号的依赖属于哪个项目。即使禁止自动新增，也允许核对玩家已经选中的项目。
    fn owner(&mut self, source: Source, edge: &Edge) -> Result<std::result::Result<Key, Status>> {
        if !edge.project.is_empty() {
            return Ok(Ok((source, edge.project.clone())));
        }
        ensure!(
            source == Source::Modrinth && !edge.version.is_empty(),
            "前置缺少可核对的身份。"
        );
        Ok(self
            .read(Lookup::Version((source, edge.version.clone())))?
            .map(|file| file.key.clone()))
    }

    /// 优先使用上轮整图核对的版本；首次遇到的新项目先尝试已知的直接约束，否则查询最新正式版。
    fn dependency(&mut self, key: &Key, pins: &Pins, hints: &Pins) -> Result<Row> {
        let request = match pins.get(&key.1).or_else(|| hints.get(&key.1)) {
            Some(version) if key.0 == Source::Modrinth => Lookup::Version((key.0, version.clone())),
            _ => Lookup::Latest(key.clone()),
        };
        let (candidate, status) = match self.read(request)? {
            Ok(file) if file.key == *key => (Some(file), Status::Dependency),
            Ok(_) => (
                None,
                Status::Blocked(
                    wording(
                        "前置版本归属不符。",
                        "Dependency belongs to another project.",
                    )
                    .into(),
                ),
            ),
            Err(status) => (None, status),
        };
        Ok(Row {
            name: format!("{} · {}", wording("必需前置", "Required"), key.1),
            search: key.1.to_lowercase(),
            current: String::new(),
            enabled: true,
            status,
            project: Some(key.clone()),
            replacement: None,
            candidate,
            preferred: None,
            required_indices: Vec::new(),
        })
    }

    /// 旧候选可能通过下层前置反向要求自身，例如 B2→X→B2。若环外只要求 B1，先试 B1 再重建整图。
    /// 这里只决定下一轮试哪个发布，不放行本轮冲突；B1 若依然引入同一条冲突边，最终仍会阻止安装。
    fn outside_pin<'a>(
        &mut self,
        rows: &[Row],
        child: usize,
        demands: &'a [(usize, String)],
    ) -> Result<Option<&'a String>> {
        let mut seen = HashSet::from([child]);
        let mut stack = vec![child];
        while let Some(index) = stack.pop() {
            self.job.check()?;
            let children = &rows[index].required_indices;
            self.account_work(children.len())?;
            for &next in children {
                if seen.insert(next) {
                    stack.push(next);
                }
            }
        }
        // 每个要求该项目的父项都有一条回来的边，故可从本项目到达的父项必然处于同一个环里。
        let mut outside = demands.iter().filter(|(parent, _)| !seen.contains(parent));
        let Some((_, first)) = outside.next() else {
            return Ok(None);
        };
        Ok(outside
            .all(|(_, version)| version == first)
            .then_some(first))
    }

    /// 每轮从根行重建可达图。临时的版本不符不能提前截断遍历，否则更深层的约束将永远没有机会生效。
    fn pass(&mut self, plan: &mut Plan, roots: &HashMap<Key, usize>, pins: &Pins) -> Result<Pins> {
        let mut positions = roots.clone();
        let mut hints = Pins::new();
        let mut demands = BTreeMap::<usize, Vec<(usize, String)>>::new();
        plan.rows.truncate(plan.roots);
        for (index, row) in plan.rows.iter_mut().enumerate() {
            self.job.check()?;
            row.required_indices.clear();
            // 无可信候选的原件（锁定、缺项、查询失败等）只占位，不允许借精确依赖绕过检查。
            let Some(base) = &row.preferred else { continue };
            let file = if row.enabled
                && base.key.0 == Source::Modrinth
                && let Some(version) = pins.get(&base.key.1)
            {
                // 只有上一轮核实过归属和适配的发布才会被登记为约束。
                self.cache
                    .get(&Lookup::Version((base.key.0, version.clone())))
                    .and_then(|entry| entry.as_ref().ok())
                    .filter(|file| file.key == base.key)
                    .context("缺少已核验的精确候选。")?
                    .clone()
            } else {
                base.clone()
            };
            // 改选发布后重新判定复用资格；替代项目不能借旧文件的身份复制原件。
            row.status = if row.replacement.is_none()
                && plan
                    .original
                    .get(index)
                    .is_some_and(|old| file.matches(old))
            {
                Status::Copy
            } else {
                Status::Download
            };
            row.candidate = Some(file.clone());
            if row.enabled && file.key.0 == Source::Modrinth {
                for edge in &file.needs {
                    if !edge.version.is_empty() && !edge.project.is_empty() {
                        hints
                            .entry(edge.project.clone())
                            .or_insert_with(|| edge.version.clone());
                    }
                }
            }
        }

        // 按下标迭代而不递归。每个项目只入队一次，正常的互相依赖不会重复下载或递归溢出。
        let mut parent = 0;
        while parent < plan.rows.len() {
            self.job.check()?;
            let row = &plan.rows[parent];
            let file = row.candidate.clone().filter(|_| row.enabled);
            if let Some(file) = file {
                self.account_work(file.needs.len())?;
                for edge in &file.needs {
                    self.job.check()?;
                    let key = match self.owner(file.key.0, edge)? {
                        Ok(key) => key,
                        Err(status) => {
                            // 这里只是依赖查询失败，不能把已有根发布标成“无适配”，否则创建页会允许跳过它。
                            if let Status::Failed(reason) = status {
                                plan.rows[parent].status = Status::Failed(reason);
                            } else {
                                plan.rows[parent].block(format!(
                                    "{} · {}",
                                    wording(
                                        "无法核对指定的前置版本",
                                        "Required release unavailable"
                                    ),
                                    edge.version
                                ));
                            }
                            continue;
                        }
                    };
                    let child = if let Some(&index) = positions.get(&key) {
                        index
                    } else {
                        if !plan.dependencies {
                            plan.rows[parent].block(format!(
                                "{} · {}",
                                wording(
                                    "自动安装前置已关闭，缺少",
                                    "Automatic dependencies off. Missing"
                                ),
                                key.1
                            ));
                            continue;
                        }
                        ensure!(
                            plan.rows.len() - plan.roots < MAX_ADDED,
                            "{}",
                            wording(
                                "本次新增的前置模组过多。",
                                "Too many additional dependencies."
                            )
                        );
                        if !edge.version.is_empty() {
                            hints
                                .entry(key.1.clone())
                                .or_insert_with(|| edge.version.clone());
                        }
                        let index = plan.rows.len();
                        plan.rows.push(self.dependency(&key, pins, &hints)?);
                        positions.insert(key.clone(), index);
                        index
                    };
                    // 同一行的旧项目号仅占位。即使替代品也有相同文件名，绝不能为旧项目信任它。
                    let dependency = &plan.rows[child];
                    if dependency
                        .candidate
                        .as_ref()
                        .is_some_and(|other| other.key != key)
                    {
                        plan.rows[parent].block(format!(
                            "{} · {}",
                            wording("替代品不能满足原项目前置", "Original project required"),
                            key.1
                        ));
                        continue;
                    }
                    if !dependency.enabled {
                        let reason = format!(
                            "{} · {}",
                            wording("所需前置已禁用", "Disabled dependency"),
                            dependency.name
                        );
                        plan.rows[parent].block(reason);
                        continue;
                    }
                    if !edge.version.is_empty()
                        && (child >= plan.roots || dependency.candidate.is_some())
                    {
                        // 先收齐所有父项再决定精确发布；只带版本号的关系在此已核对真实归属。
                        demands
                            .entry(child)
                            .or_default()
                            .push((parent, edge.version.clone()));
                    }
                    plan.rows[parent].required_indices.push(child);
                }
            }
            parent += 1;
        }

        // 有冲突时不能随意保留第一个父项；替代本身受影响时也必须阻止确认，而不是悄悄丢掉原模组。
        let mut next = Pins::new();
        for (child, requirements) in demands {
            self.job.check()?;
            let row = &plan.rows[child];
            let key = row
                .candidate
                .as_ref()
                .map(|file| &file.key)
                .or(row.project.as_ref())
                .context("缺少前置项目身份。")?;
            ensure!(key.0 == Source::Modrinth, "精确发布必须来自 Modrinth。");
            let first = &requirements[0].1;
            let conflict = requirements.iter().any(|(_, other)| other != first);
            let proposed = if conflict {
                self.outside_pin(&plan.rows, child, &requirements)?
            } else {
                Some(first)
            };
            if let Some(version) = proposed
                && let Ok(file) = self.read(Lookup::Version((key.0, version.clone())))?
                && file.key == *key
            {
                next.insert(key.1.clone(), version.clone());
                if !conflict {
                    continue;
                }
            }
            let reason = if conflict {
                wording("多个必需版本互相冲突", "Conflicting required releases")
            } else {
                wording("无法核对指定的前置版本", "Required release unavailable")
            };
            let project = key.1.clone();
            if plan.rows[child].replacement.is_some() {
                plan.rows[child].block(format!("{reason} · {project}"));
            }
            for (parent, required) in requirements {
                plan.rows[parent].block(format!("{reason} · {project} {required}"));
            }
        }
        Ok(next)
    }
}

impl Plan {
    /// 仅此处接入真实目录。精确发布不信任父项给出的文件地址，始终核对发布号、项目、分类、游戏和加载器。
    pub(super) fn expand(
        &mut self,
        profile: &Profile,
        positions: &HashMap<Key, usize>,
        stopped: HashSet<Source>,
        job: &Job,
    ) -> Result<()> {
        self.resolve_with(positions, stopped, job, |request| match request {
            Lookup::Latest(key) => catalog::latest(profile, key, None, job),
            Lookup::Version((Source::Modrinth, version)) => catalog::exact(
                profile,
                &Edge {
                    project: String::new(),
                    version: version.clone(),
                },
                job,
            )
            .map(Some),
            Lookup::Version(_) => anyhow::bail!("不支持该来源的精确前置。"),
        })
    }

    fn resolve_with(
        &mut self,
        positions: &HashMap<Key, usize>,
        stopped: HashSet<Source>,
        job: &Job,
        fetch: impl FnMut(&Lookup) -> Result<Option<Candidate>>,
    ) -> Result<()> {
        let mut resolver = Resolver {
            job,
            fetch,
            stopped,
            cache: HashMap::new(),
            requests: 0,
            relations: 0,
            work: 0,
        };
        for row in self.rows.iter_mut().take(self.roots) {
            job.check()?;
            // 重选或撤销替代时先恢复每个根项目的默认发布，不能沿用上一张图强制选中的旧版本。
            if let Some(file) = row.preferred.take().or_else(|| row.candidate.clone()) {
                ensure!(
                    !resolver
                        .cache
                        .contains_key(&Lookup::Version((file.key.0, file.version.clone()))),
                    "{}",
                    wording(
                        "多个项目声明了同一发布号。",
                        "Multiple projects claim the same release ID."
                    )
                );
                row.preferred = Some(resolver.remember(file)?);
            }
        }
        // 状态包含完整的项目→发布映射，而非曾处理过的项目集合。上游换版后允许下游再次调整或解除约束。
        let mut pins = Pins::new();
        let mut seen = HashSet::new();
        let mut stored = 0usize;
        let mut single = false;
        for _ in 0..MAX_PASSES {
            job.check()?;
            stored += pins.len();
            ensure!(
                stored <= MAX_RELATIONS * 4,
                "{}",
                wording(
                    "精确依赖状态过多，请精简选择。",
                    "Too many pinned releases. Reduce the selection.",
                )
            );
            ensure!(
                seen.insert(pins.clone()),
                "{}",
                wording(
                    "精确版本要求循环冲突，请调整模组。",
                    "Conflicting circular release requirements. Adjust the mods.",
                )
            );
            let next = resolver.pass(self, positions, &pins)?;
            if pins == next {
                // 稳定后只保留真正改选过的迁移根候选，供下一次更换或撤销替代时恢复。
                for row in self.rows.iter_mut().take(self.roots) {
                    if row
                        .preferred
                        .as_ref()
                        .zip(row.candidate.as_ref())
                        .is_some_and(|(base, selected)| Arc::ptr_eq(base, selected))
                    {
                        row.preferred = None;
                    }
                }
                job.check()?;
                return Ok(());
            }
            // 同步更新在互相指定版本时可能左右振荡。此时按稳定项目顺序逐项更新，再次重复才报环。
            if !single && seen.contains(&next) {
                single = true;
                seen.clear();
                seen.insert(pins.clone());
            }
            if single {
                if let Some((project, version)) = next
                    .iter()
                    .find(|(key, value)| pins.get(*key) != Some(*value))
                {
                    pins.insert(project.clone(), version.clone());
                } else if let Some(key) = pins.keys().find(|key| !next.contains_key(*key)).cloned()
                {
                    pins.remove(&key);
                }
            } else {
                pins = next;
            }
        }
        anyhow::bail!(
            "{}",
            wording(
                "精确依赖调整次数过多，请精简选择。",
                "Too many dependency revisions. Reduce the selection.",
            )
        )
    }

    /// 裁剪与冲突传播完成后再比对实际安装行。只读使用本轮快照，绝不在发布阶段另选版本或补查网络。
    pub(super) fn verify_dependencies(&self, job: &Job) -> Result<()> {
        for row in self
            .rows
            .iter()
            .filter(|row| row.enabled && row.status.included())
        {
            job.check()?;
            let file = row
                .candidate
                .as_ref()
                .context("计划缺少已核验的模组发布。")?;
            // 逐条对应原声明，不能只验证下标存在：旧项目号、替代号和另一个平台的同号项目都不能互认。
            let valid = file.needs.len() == row.required_indices.len()
                && file
                    .needs
                    .iter()
                    .zip(&row.required_indices)
                    .all(|(edge, &index)| {
                        self.rows
                            .get(index)
                            .filter(|child| child.enabled && child.status.included())
                            .and_then(|child| child.candidate.as_ref())
                            .is_some_and(|child| {
                                child.key.0 == file.key.0
                                    && (edge.project.is_empty() || child.key.1 == edge.project)
                                    && (edge.version.is_empty() || child.version == edge.version)
                            })
                    });
            ensure!(
                valid,
                "{} · {}",
                wording("必需前置与最终计划不符", "Required dependency mismatch"),
                row.name
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 仅模拟已校验的发布目录，用不同文件名和摘要让真实的冲突检查也参与断言。
    fn release(project: &str, version: &str, needs: &[(&str, &str)]) -> Candidate {
        Candidate {
            key: (Source::Modrinth, project.into()),
            version: version.into(),
            sha1: None,
            environment: None,
            file: Artifact {
                path: format!("mods/{version}.jar"),
                size: 123,
                hash: version.repeat(5),
                origin: Origin::Remote(Vec::new()),
            },
            needs: needs
                .iter()
                .map(|&(project, version)| Edge {
                    project: project.into(),
                    version: version.into(),
                })
                .collect(),
            excludes: Vec::new(),
        }
    }

    fn selection(files: Vec<Candidate>, dependencies: bool) -> Plan {
        Plan {
            source: None,
            original: Arc::from([]),
            mc: "1.21.1".into(),
            dependencies,
            roots: files.len(),
            loader: LoaderSelection {
                kind: game::ModLoader::Fabric,
                version: "0.16.10".into(),
                optifine: None,
            },
            rows: files
                .into_iter()
                .map(|file| Row {
                    name: file.key.1.clone(),
                    current: String::new(),
                    search: String::new(),
                    enabled: true,
                    status: Status::Download,
                    project: Some(file.key.clone()),
                    replacement: None,
                    candidate: Some(Arc::new(file)),
                    preferred: None,
                    required_indices: Vec::new(),
                })
                .collect(),
        }
    }

    fn solve(plan: &mut Plan, catalog: &[Candidate], job: &Job) -> Result<()> {
        let mut positions = HashMap::new();
        for (index, row) in plan.rows[..plan.roots].iter().enumerate() {
            positions.insert(row.project.clone().unwrap(), index);
            if let Some(choice) = &row.replacement {
                positions.insert(choice.key(), index);
            }
        }
        // 同一查询在一轮里只能取一次，即使多个父项反复换版、回指或要求不存在的发布。
        let mut requests = HashSet::new();
        plan.resolve_with(&positions, HashSet::new(), job, |request| {
            assert!(requests.insert(request.clone()));
            Ok(catalog
                .iter()
                .find(|file| match request {
                    Lookup::Latest(key) => &file.key == key,
                    Lookup::Version((source, version)) => {
                        file.key.0 == *source && &file.version == version
                    }
                })
                .cloned())
        })?;
        plan.reconcile(job)
    }

    #[test]
    fn reverse_pins_revisit_and_release_candidates() -> Result<()> {
        let job = Job::new(&egui::Context::default(), "逆序选版");
        // 先遇到 C3 和要求 C2 的 B2；最后的 A 又指定 B1，必须丢弃旧边、再次把 C2 改成 C1。
        let mut plan = selection(
            vec![
                release("C", "C3", &[]),
                release("B", "B2", &[("C", "C2")]),
                release("A", "A1", &[("B", "B1")]),
            ],
            false,
        );
        let catalog = [
            release("C", "C2", &[]),
            release("B", "B1", &[("C", "C1")]),
            release("C", "C1", &[]),
        ];
        solve(&mut plan, &catalog, &job)?;
        assert!(plan.ready() && plan.rows.len() == 3);
        assert_eq!(
            (plan.rows[0].filename(), plan.rows[1].filename()),
            ("C1.jar", "B1.jar")
        );
        // 移除强制 B1 的根后，重新展开应恢复原候选及其关系，而不是把上轮的 C1、B1 当成默认版。
        plan.roots = 2;
        solve(&mut plan, &catalog, &job)?;
        assert_eq!(
            (plan.rows[0].filename(), plan.rows[1].filename()),
            ("C2.jar", "B2.jar")
        );
        assert!(plan.ready());
        Ok(())
    }

    #[test]
    fn replacement_respects_transitive_version_only_pin() -> Result<()> {
        let job = Job::new(&egui::Context::default(), "替代与传递前置");
        let mut plan = selection(
            vec![
                release("A", "A1", &[("D", "")]),
                release("B", "B2", &[("X", "")]),
            ],
            true,
        );
        // B 原先由自动前置 D 仅按发布号要求。提升为手选替代时，不能拿 B2 挤掉 A，也不能重复添加 B。
        let replacement = plan.rows[1].candidate.take();
        plan.rows[1].project = Some((Source::Modrinth, "old".into()));
        plan.rows[1].current = "old.jar".into();
        plan.rows[1].status = Status::Unavailable;
        let catalog = [
            release("D", "D1", &[("", "B1")]),
            release("B", "B1", &[("D", "")]),
            // B2 的旧前置反向指定 B2，换成 B1 后该环应完整消失，不得干扰 D 对 B1 的要求。
            release("X", "X1", &[("B", "B2")]),
        ];
        solve(&mut plan, &catalog, &job)?;
        assert_eq!(plan.rows[3].filename(), "B1.jar");
        plan.rows[1].candidate = replacement;
        plan.rows[1].replacement = Some(Choice {
            source: Source::Modrinth,
            id: "B".into(),
            name: "替代".into(),
        });
        solve(&mut plan, &catalog, &job)?;
        assert!(plan.ready() && plan.rows[0].status.included() && plan.rows[1].replaceable());
        assert_eq!(plan.rows[1].filename(), "B1.jar");
        assert_eq!(plan.rows.len(), 3);
        assert_eq!(plan.rows[2].required_indices, [1]);
        assert_eq!(plan.rows[1].required_indices, [2]);
        // 若环外的 A、D 本身也各自要求不同版本，则任何一方都不能被静默丢弃来放行替代品。
        Arc::make_mut(plan.rows[0].candidate.as_mut().unwrap())
            .needs
            .push(Edge {
                project: "B".into(),
                version: "B2".into(),
            });
        solve(&mut plan, &catalog, &job)?;
        assert!(matches!(plan.rows[1].status, Status::Blocked(_)));
        assert!(!plan.ready() && plan.rows[1].replaceable());
        Ok(())
    }

    #[test]
    fn cyclic_pins_converge_or_stop_without_retrying_forever() -> Result<()> {
        let job = Job::new(&egui::Context::default(), "精确约束环");
        // 两个项目同时切换会在两组不相容的候选间振荡；分步调整后必须满足双向精确约束。
        let mut plan = selection(
            vec![
                release("B", "B2", &[("A", "A1")]),
                release("A", "A2", &[("B", "B1")]),
            ],
            false,
        );
        solve(
            &mut plan,
            &[
                release("A", "A1", &[("B", "B2")]),
                release("B", "B1", &[("A", "A2")]),
            ],
            &job,
        )?;
        assert!(plan.ready());
        assert!(matches!(
            (plan.rows[0].filename(), plan.rows[1].filename()),
            ("B2.jar", "A1.jar") | ("B1.jar", "A2.jar")
        ));
        // 自己要求另一个发布且该发布又要求自己时不存在解；取消后更不应进入查询闭包。
        let mut cycle = selection(vec![release("A", "A2", &[("A", "A1")])], true);
        assert!(solve(&mut cycle, &[release("A", "A1", &[("A", "A2")])], &job).is_err());
        job.cancel();
        assert!(
            cycle
                .resolve_with(&HashMap::new(), HashSet::new(), &job, |_| unreachable!())
                .is_err()
        );
        Ok(())
    }
}
