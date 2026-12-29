//! 先按项目和发布号联合选版，再生成预览。这里只选择平台已经验证的发布，不从 JAR 版本字符串猜测附件。
use super::*;

#[derive(Default)]
pub(super) struct Catalog {
    // 即使项目没有候选、已锁定或只有被忽略的更新，它仍占据当前版本，不能当作新依赖安装。
    installed: HashMap<String, String>,
    owners: HashMap<String, String>,
}

// 每行第 0 种状态为保留原件，随后按发布日期从新到旧。None 表示该发布的要求无法满足。
type Requirement = (usize, usize);
type Domain = Vec<Option<Vec<Requirement>>>;

impl Catalog {
    pub(super) fn new(items: &[Item]) -> Self {
        let mut catalog = Self::default();
        for item in items.iter().filter(|item| item.source == Some(Source::Modrinth)) {
            catalog.installed.insert(item.project.clone(), item.release.clone());
            catalog.owners.insert(item.release.clone(), item.project.clone());
        }
        catalog
    }

    pub(super) fn register(&mut self, project: &str, current: &mut Installed) -> Result<()> {
        self.installed.insert(project.to_owned(), current.id.clone());
        for version in current.versions.drain(..) {
            ensure!(
                self.owners.insert(version, project.to_owned()).is_none_or(|old| old == project),
                "不同 Modrinth 项目声明了相同的发布编号。"
            );
        }
        Ok(())
    }

    // 仅含版本号且未出现在目录里的边可能指向锁定项目。必须先核对归属，不能擅自追加一份 JAR。
    fn owner(&mut self, edge: &Value, target: &Target, job: &Job) -> Result<String> {
        let version = text(&edge["version_id"]);
        let project = text(&edge["project_id"]);
        if let Some(owner) = self.owners.get(version) {
            ensure!(project.is_empty() || owner == project, "指定发布 {version} 与项目不符。");
            return Ok(owner.clone());
        }
        if !project.is_empty() {
            return Ok(project.to_owned());
        }
        let profile = crate::packs::Profile {
            mc: target.mc.clone(),
            loader: target.loader.clone(),
            loader_version: target.loader_version.clone(),
        };
        let owner = modrinth_mod::pinned(version, &profile, job)?.project;
        self.owners.insert(version.to_owned(), owner.clone());
        Ok(owner)
    }

    pub(super) fn choose(
        mut self,
        pending: &mut Vec<Pending<'_>>,
        summary: &mut Summary,
        target: &Target,
        job: &Job,
    ) -> Result<()> {
        // 只索引允许自动更新的发布。即使两份发布展示同一版本名，也绝不相互替代。
        let mut projects = HashMap::new();
        let mut releases = HashMap::new();
        for (index, candidate) in pending.iter().enumerate() {
            if candidate.project.source != Source::Modrinth {
                continue;
            }
            projects.insert(candidate.project.id.as_str(), index);
            releases.insert(candidate.installed.id.as_str(), (index, 0));
            for (offset, release) in candidate.choices().enumerate() {
                releases.insert(release.id.as_str(), (index, offset + 1));
            }
        }
        // 尚未安装的项目也只能有一个精确发布。用额外的只读变量表示这些前置，不给它们替换许可。
        let mut external = HashMap::<String, (usize, HashMap<String, usize>)>::new();
        let mut domains = Vec::with_capacity(pending.len());
        for candidate in pending.iter() {
            job.check()?;
            let old = candidate.holds.iter().map(|&child| (child, 0)).collect();
            let mut domain = vec![Some(old)];
            for release in candidate.choices() {
                job.check()?;
                let mut requirements = Vec::new();
                let mut possible = true;
                for edge in rows(&release.data["dependencies"]).iter().filter(|edge| {
                    release.source == Source::Modrinth && edge["dependency_type"] == "required"
                        && !edge["version_id"].is_null()
                }) {
                    let version = text(&edge["version_id"]);
                    let project = match self.owner(edge, target, job) {
                        Ok(project) => project,
                        Err(error) if limited(&error) => return Err(error),
                        Err(error) => {
                            job.check()?;
                            eprintln!("无法核实发布 {} 的精确前置：{error:#}", release.id);
                            possible = false;
                            break;
                        }
                    };
                    if let Some(&child) = projects.get(project.as_str()) {
                        // 目标版本不在渠道内或已被忽略时，本候选不能临时改选最新版。
                        let Some(&(provider, choice)) = releases.get(version) else {
                            possible = false;
                            break;
                        };
                        if provider != child || (candidate.item.enabled && !pending[child].item.enabled) {
                            possible = false;
                            break;
                        }
                        requirements.push((child, choice));
                    } else if let Some(current) = self.installed.get(&project) {
                        if current != version {
                            possible = false;
                            break;
                        }
                    } else {
                        let next = pending.len() + external.len();
                        let (variable, versions) = external.entry(project).or_insert_with(|| (next, HashMap::new()));
                        let offset = versions.len();
                        let choice = *versions.entry(version.to_owned()).or_insert(offset);
                        requirements.push((*variable, choice));
                    }
                }
                domain.push(possible.then_some(requirements));
            }
            domains.push(domain);
        }

        // 所有发布的直接要求都已核实，再剔除间接失效的备选，避免它们把独立更新拖进失败组。
        let (mut links, can_retain) = candidate_links(&mut domains, job)?;
        // 先决定主项，精确约束会立即传播到它的全部前置；旧版保护也参与分区，不能跨区留下半条链。
        let priority = order(&links);
        // 某个新版可能要求环中另一项目维持当前发布。即使后者先被枚举，也要允许回溯到原件，
        // 并沿其旧版依赖继续冻结；仍有可行新版且不受保护的项目不能被求解器擅自放弃。
        let selectable: Vec<_> = can_retain.iter().map(|&retain| !retain).collect();
        let must_update = locked::effective(&selectable, |index| &pending[index].holds);
        let mut assignment = vec![None; pending.len() + external.len()];
        for (index, candidate) in pending.iter().enumerate() {
            // 剪枝已传递完整的旧版保护链，直接固定原件，避免不同组回溯时重复展开它。
            if domains[index].len() == 1 {
                assignment[index] = Some(0);
                continue;
            }
            // 已固定的旧前置始终满足保护条件，不再通过它合并其他主项。
            links[index].extend(
                candidate.holds.iter().copied().filter(|&child| domains[child].len() > 1),
            );
        }
        let mut keep = vec![false; pending.len()];
        for group in components(&links, priority.into_iter().rev()) {
            if !solve_group(&group, &domains, &must_update, &mut assignment, job)? {
                for index in group {
                    summary.failed.push(format!(
                        "{} · 无法在当前渠道和版本锁限制下满足精确依赖，已保留原组合。",
                        pending[index].item.file
                    ));
                }
                continue;
            }
            for index in group {
                let choice = assignment[index].context("联合选版缺少目标发布。")?;
                if choice == 0 {
                    summary.skipped += 1;
                    continue;
                }
                keep[index] = true;
                if choice > 1 {
                    pending[index].release = pending[index].alternatives.swap_remove(choice - 2);
                }
                pending[index].alternatives = Vec::new();
                // 反向联动：取消 B2 也应取消依赖 B2 的 A2，不能在确认后改装 B3 或偷换 B1。
                for &(child, version) in domains[index][choice].as_deref().unwrap_or_default() {
                    if child < pending.len() && version != 0 && child != index {
                        pending[child].holds.push(index);
                    }
                }
            }
        }
        locked::retain(pending, &keep);
        Ok(())
    }
}

impl Pending<'_> {
    fn choices(&self) -> impl Iterator<Item = &Release> {
        std::iter::once(&self.release).chain(&self.alternatives)
    }
}

/// 只传播必然失效的精确要求。仍有选择的环和共享前置冲突留给组内回溯，不主动放弃可更新项目。
fn prune(domains: &mut [Domain], job: &Job) -> Result<()> {
    let mut dependents = HashMap::<Requirement, Vec<Requirement>>::new();
    let mut remaining = Vec::with_capacity(domains.len());
    let mut blocked = Vec::new();
    for (index, domain) in domains.iter().enumerate() {
        job.check()?;
        // 每个新版失效时只扣减一次，包括建表时已被渠道或版本锁排除的发布。
        remaining.push(domain.len() - 1);
        for (choice, needs) in domain.iter().enumerate().skip(1) {
            let Some(needs) = needs else {
                blocked.push((index, choice));
                continue;
            };
            // 旧版始终存在；外部项目也没有本地候选域，不能把它的第 0 个发布当作原件。
            for &(child, version) in needs {
                if child < domains.len() && version != 0 {
                    dependents.entry((child, version)).or_default().push((index, choice));
                }
            }
        }
    }

    // 非零编号表示该新版已失效，零表示旧主项要求保留本项目原件。每条反向边和旧保护链只展开一次。
    let mut retained = vec![false; domains.len()];
    while let Some((index, choice)) = blocked.pop() {
        job.check()?;
        if choice != 0 {
            // 只淘汰指定了这一发布的上游版本；同一项目的其他版本仍按原下标参与选版。
            for (parent, version) in dependents.remove(&(index, choice)).unwrap_or_default() {
                if domains[parent][version].take().is_some() {
                    blocked.push((parent, version));
                }
            }
            remaining[index] -= 1;
            if remaining[index] != 0 {
                continue;
            }
        }
        if retained[index] {
            continue;
        }
        // 新版耗尽或被旧主项冻结时，先传递原件的全部精确保护，再通知仍要求本项目新版的主项。
        retained[index] = true;
        blocked.extend_from_slice(domains[index][0].as_deref().expect("原件必须有保护清单"));
        for (version, needs) in domains[index].iter_mut().enumerate().skip(1) {
            if needs.take().is_some() {
                blocked.push((index, version));
            }
        }
    }
    // 反向索引用完后才收缩已固定的行，避免无效发布继续消耗组内回溯预算。
    for (domain, fixed) in domains.iter_mut().zip(retained) {
        if fixed {
            domain.truncate(1);
        }
    }
    Ok(())
}

/// 建组和允许保留原件的依据必须来自同一批仍可选的发布，外部前置也不能留下失效的共享边。
fn candidate_links(domains: &mut [Domain], job: &Job) -> Result<(Vec<Vec<usize>>, Vec<bool>)> {
    prune(domains, job)?;
    let mut links = vec![Vec::new(); domains.len()];
    let mut can_retain: Vec<_> = domains.iter().map(|domain| domain.len() == 1).collect();
    let mut owners = HashMap::new();
    for (index, domain) in domains.iter().enumerate() {
        job.check()?;
        for &(child, choice) in domain.iter().skip(1).flatten().flatten() {
            if child < domains.len() {
                // 对已固定项目只可能要求原件，求解时仍核对该要求，但无需据此合并失败域。
                if domains[child].len() > 1 {
                    links[index].push(child);
                    can_retain[child] |= choice == 0;
                }
            } else if let Some(other) = owners.insert(child, index) {
                links[index].push(other);
            }
        }
    }
    Ok((links, can_retain))
}

/// 用最终预览而不是搜索过的所有备选版本分组。精确依赖、旧版保护链和本地跨平台版本约束必须同进同退。
pub(super) fn transactions(pending: &[Pending<'_>]) -> Vec<Vec<usize>> {
    // 仅要求项目存在的宽松关系用于排序，不把共用同一通用 API 的所有项目捆进一个失败域。
    let mut links = vec![Vec::new(); pending.len()];
    let mut ordering = dependencies(pending);
    let mut providers = HashMap::<&str, Vec<_>>::new();
    let mut shared = HashMap::new();
    for (index, candidate) in pending.iter().enumerate() {
        links[index].extend_from_slice(&candidate.holds);
        for (id, version) in candidate.item.providers() {
            providers.entry(id).or_default().push((index, version));
        }
        // 新增的精确前置也只能安装一次。共享它的主项同组解析，避免并行要求不同的默认发布。
        if candidate.project.source == Source::Modrinth {
            for version in pins(&candidate.release.data) {
                if let Some(parent) = shared.insert(version, index) {
                    links[index].push(parent);
                }
            }
        }
    }
    for (index, candidate) in pending.iter().enumerate() {
        // 本地精确关系已包含在 holds 中。带上界的范围同样需要联合验证，否则先升前置可能破坏旧主项。
        for rule in &candidate.item.declarations.rules {
            if rule.optional || rule.conflict {
                continue;
            }
            let unbounded = rule.range.as_str().is_some_and(|raw| {
                let range = raw.trim();
                range == "*" || range.ends_with(",)")
                    || (range.starts_with('>') && !range.contains('<'))
            });
            if let Some(entries) = providers.get(rule.id.as_str()) {
                for &(child, version) in entries {
                    if child != index && rule.matches(version) == Some(true) {
                        ordering[index].push(child);
                        if !unbounded {
                            links[index].push(child);
                        }
                    }
                }
            }
        }
    }
    // 先将不可分割的强约束组收缩成一个节点，再按所有成员的宽松依赖决定组间顺序。
    let groups = components(&links, 0..pending.len());
    let mut membership = vec![0; pending.len()];
    for (group, members) in groups.iter().enumerate() {
        for &index in members {
            membership[index] = group;
        }
    }
    let mut edges = vec![Vec::new(); groups.len()];
    for (index, children) in ordering.iter().enumerate() {
        let parent = membership[index];
        for &child in children {
            if parent != membership[child] {
                edges[parent].push(membership[child]);
            }
        }
    }
    order(&edges).into_iter().map(|index| groups[index].clone()).collect()
}

/// 用显式决策栈和撤销日志处理共享前置与环。精确指定的选择不能被后来的默认选择覆盖。
fn solve_group(
    group: &[usize],
    domains: &[Domain],
    must_update: &[bool],
    assignment: &mut [Option<usize>],
    job: &Job,
) -> Result<bool> {
    let mut trail = Vec::new();
    let mut decisions = Vec::new();
    let mut cursor = 0;
    let mut choice = 1;
    // 平台数据不可信，给冲突回溯设置工作上限，每次传播也响应取消。
    let mut remaining = 100_000usize;
    loop {
        job.check()?;
        while cursor < group.len() && assignment[group[cursor]].is_some() {
            cursor += 1;
        }
        if cursor == group.len() {
            return Ok(true);
        }
        let index = group[cursor];
        let checkpoint = trail.len();
        let mut accepted = false;
        let alternatives = domains[index].len();
        while choice < alternatives + usize::from(!must_update[index]) && remaining > 0 {
            remaining -= 1;
            // 已固定的原件无需决策；仍有新版可选时，只在允许保留且新版全部冲突后尝试原件。
            let requested = if choice == alternatives { 0 } else { choice };
            let mut stack = vec![(index, requested)];
            accepted = true;
            while let Some((node, requested)) = stack.pop() {
                job.check()?;
                if let Some(previous) = assignment[node] {
                    if previous != requested {
                        accepted = false;
                        break;
                    }
                    continue;
                }
                trail.push(node);
                assignment[node] = Some(requested);
                if node < domains.len() {
                    let Some(needs) = &domains[node][requested] else {
                        accepted = false;
                        break;
                    };
                    stack.extend_from_slice(needs);
                }
            }
            if accepted {
                decisions.push((cursor, choice, checkpoint));
                cursor += 1;
                choice = 1;
                break;
            }
            for node in trail.drain(checkpoint..) {
                assignment[node] = None;
            }
            choice += 1;
        }
        if !accepted {
            // 原件只在其他发布明确要求时保留。不能为凑出一个部分成功的结果随意舍弃主项。
            let Some((previous, tried, start)) = decisions.pop() else {
                return Ok(false);
            };
            for node in trail.drain(start..) {
                assignment[node] = None;
            }
            cursor = previous;
            choice = tried + 1;
        }
    }
}

/// 按无向连通性隔离失败，组内顺序仍由调用者传入的优先级决定。
pub(super) fn components(edges: &[Vec<usize>], priority: impl Iterator<Item = usize>) -> Vec<Vec<usize>> {
    let mut adjacent = edges.to_vec();
    for (parent, children) in edges.iter().enumerate() {
        for &child in children {
            adjacent[child].push(parent);
        }
    }
    let mut groups = Vec::<Vec<usize>>::new();
    let mut membership = vec![None; edges.len()];
    for index in priority {
        if membership[index].is_none() {
            let mut stack = vec![index];
            let group = groups.len();
            groups.push(Vec::new());
            while let Some(node) = stack.pop() {
                if membership[node].is_none() {
                    membership[node] = Some(group);
                    stack.extend_from_slice(&adjacent[node]);
                }
            }
        }
        groups[membership[index].expect("每个候选均已分组")].push(index);
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impossible_alternative_does_not_hide_independent_update() -> Result<()> {
        let job = Job::new(&egui::Context::default(), "独立更新选版");
        // A3 无依赖，A2 要求 B2。C 锁在 C1，直接检查时要求 C2 的 B2 已记为不可选。
        let mut domains = vec![
            vec![Some(vec![]), Some(vec![]), Some(vec![(1, 1)])],
            vec![Some(vec![]), None],
        ];
        let (links, can_retain) = candidate_links(&mut domains, &job)?;
        // 失效的 A2 不再连组；只有 B 允许保留原件，不能靠放弃 A 来解冲突。
        assert!(domains[0][2].is_none());
        assert!(links.iter().all(Vec::is_empty));
        assert_eq!(can_retain, [false, true]);
        let mut assignment = vec![None; 2];
        for group in components(&links, order(&links).into_iter().rev()) {
            assert!(solve_group(&group, &domains, &[true, false], &mut assignment, &job)?);
        }
        assert_eq!(assignment, [Some(1), Some(0)]);
        Ok(())
    }

    #[test]
    fn retained_chain_prunes_only_blocked_releases() -> Result<()> {
        let job = Job::new(&egui::Context::default(), "保留旧版依赖链");
        // A2 不可用，A1 保护 B1，B1 与 C1 互相保护。即使 B2、C2 自身合法也不能升级。
        let mut domains = vec![
            vec![Some(vec![(1, 0)]), None],
            vec![Some(vec![(2, 0)]), Some(vec![])],
            vec![Some(vec![(1, 0)]), Some(vec![])],
            // D3 要求 C2、E1 和外部发布 0；D2 只要求 C1。E2 精确要求 D2 和外部发布 1。
            vec![Some(vec![]), Some(vec![(2, 1), (4, 0), (5, 0)]), Some(vec![(2, 0)])],
            vec![Some(vec![]), Some(vec![(3, 2), (5, 1)])],
        ];
        let (links, can_retain) = candidate_links(&mut domains, &job)?;
        // 失效的 D3 既不能放宽 E 的更新要求，也不能留下共享外部前置的连边。
        assert!(domains[3][1].is_none());
        assert_eq!(can_retain, [true, true, true, false, false]);
        assert_eq!(links, [vec![], vec![], vec![], vec![], vec![3]]);
        // E2 仍按原下标选中 D2，保留的 B1、C1 不能被反向要求替换。
        let mut assignment = vec![None; 6];
        let must_update = [false, false, false, true, true];
        for group in components(&links, order(&links).into_iter().rev()) {
            assert!(solve_group(&group, &domains, &must_update, &mut assignment, &job)?);
        }
        assert_eq!(assignment, [Some(0), Some(0), Some(0), Some(2), Some(1), Some(1)]);
        Ok(())
    }
}
