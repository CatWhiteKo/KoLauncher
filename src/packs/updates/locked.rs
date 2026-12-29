//! 批更新保留的旧模组仍需满足原版的本地及平台精确依赖，手动锁定项还需遵守摘要查询限制。
use super::*;
use crate::packs::jarinfo::Declarations;

/// 分组之前收集所有锁定摘要。未登记的同内容副本即使改名、跨组也不能触发摘要查询。
pub(super) fn protected(items: &[Item]) -> impl Fn(&Item) -> bool + '_ {
    let hashes: HashSet<_> = items
        .iter()
        .filter(|item| item.locked)
        .map(|item| item.sha1.as_str())
        .collect();
    move |item| item.locked || (item.source.is_none() && hashes.contains(item.sha1.as_str()))
}

/// 按扫描时已核实的发布编号读取原版，摘要和长度只用于本地复核，不参与构造请求。
pub(super) fn version_pins(
    project: &str,
    release: &str,
    size: u64,
    sha1: &str,
    fetch: impl FnOnce(Url) -> Result<Value>,
) -> Result<Vec<String>> {
    // 只允许已登记的两个平台编号；记录无效时不能改走摘要识别或查询最新发布。
    ensure!(
        modrinth::id(project) && modrinth::id(release),
        "锁定模组的 Modrinth 安装记录无效。"
    );
    let url = Url::parse(&format!("https://api.modrinth.com/v2/version/{release}"))?;
    let row = fetch(url)?;
    // 项目、版本和实际附件必须同时匹配，不能采信同项目其他版本的依赖清单。
    ensure!(
        row["project_id"] == project && row["id"] == release && same_jar(&row, size, sha1),
        "Modrinth 返回的发布与锁定文件不符。"
    );
    // 先区分合法空清单与缺失、损坏的声明，再沿用批量更新对必需精确版本的筛选规则。
    modrinth_mod::Mod::checked_dependencies(&row)?;
    Ok(pins(&row))
}

/// 本地只识别单一精确要求，不能把通配符、版本范围或多选条件变成版本锁。
fn exact_requirement(range: &Value) -> bool {
    // Fabric / Quilt 的单元素数组与其中的单条声明等价。
    let value = match range.as_array().map(Vec::as_slice) {
        Some([only]) => only,
        Some(_) => return false,
        None => range,
    };
    let raw = text(value).trim();
    // Forge 的闭区间 [版本] 或 [版本,版本] 只允许一个值，实际匹配仍交给加载器规则。
    if let Some(inner) = raw
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        return match inner.split_once(',') {
            Some((lower, upper)) => !lower.trim().is_empty() && lower.trim() == upper.trim(),
            None => !inner.trim().is_empty(),
        };
    }
    // 裸版本和等号版本都必须是单个值；诸如 1.x、>=1.0、~1.2 的范围不能冻结前置。
    let version = raw.strip_prefix('=').unwrap_or(raw);
    !version.is_empty()
        && !version.contains(['*', '<', '>', '=', '~', '^', ',', '[', ']', '(', ')'])
        && !version.contains(char::is_whitespace)
        && !version.split('.').any(|part| matches!(part, "x" | "X"))
}

/// 只在相同组件编号的已装提供者中核对旧版约束。一个 JAR 的主组件、别名与内嵌组件共用同一候选下标。
pub(super) fn local_requirements(
    data: &Declarations,
    providers: &HashMap<&str, Vec<(usize, &str)>>,
) -> Vec<usize> {
    let mut required = Vec::new();
    for rule in &data.rules {
        // 宽松范围、可选项和冲突声明不能冻结更新；精确关系也只保护现在真正匹配的版本。
        if rule.optional || rule.conflict || !exact_requirement(&rule.range) {
            continue;
        }
        if let Some(entries) = providers.get(rule.id.as_str()) {
            for &(index, version) in entries {
                if rule.matches(version) == Some(true) {
                    required.push(index);
                }
            }
        }
    }
    required
}

/// 未更新的旧文件继续约束它的旧前置。每个候选只从可更新变为保留一次，跨来源链和环都能终止。
pub(super) fn effective<'a>(
    selected: &[bool],
    dependencies: impl Fn(usize) -> &'a [usize],
) -> Vec<bool> {
    let mut keep = selected.to_vec();
    let mut stack: Vec<_> = selected
        .iter()
        .enumerate()
        .filter_map(|(index, &active)| (!active).then_some(index))
        .collect();
    while let Some(parent) = stack.pop() {
        for &child in dependencies(parent) {
            if keep[child] {
                keep[child] = false;
                stack.push(child);
            }
        }
    }
    keep
}

pub(super) fn protect(
    items: &[Item],
    pending: &mut Vec<Pending<'_>>,
    pins_in_use: &HashSet<String>,
    job: &Job,
) -> Result<()> {
    if pending.is_empty() {
        return Ok(());
    }
    // 文件名只用于同一份扫描快照内定位行。平台发布编号与本地组件编号分别建索引，不互相冒认。
    let mut candidates = HashMap::new();
    let mut versions = HashMap::new();
    let mut providers = HashMap::<&str, Vec<_>>::new();
    for (index, candidate) in pending.iter().enumerate() {
        candidates.insert(candidate.item.file.as_str(), index);
        if candidate.project.source == Source::Modrinth {
            versions.insert(candidate.installed.id.as_str(), index);
        }
        for (id, version) in candidate.item.providers() {
            providers.entry(id).or_default().push((index, version));
        }
    }

    let mut selected = vec![true; pending.len()];
    let mut edges = vec![Vec::new(); pending.len()];
    for item in items {
        job.check()?;
        let mut required = local_requirements(&item.declarations, &providers);
        if let Some(&index) = candidates.get(item.file.as_str()) {
            // 可更新主项只有在保留旧版时才施加旧约束。将两种精确关系合并，供预览和最终提交复用。
            required.extend(
                pending[index]
                    .installed
                    .pinned
                    .iter()
                    .filter_map(|id| versions.get(id.as_str()).copied()),
            );
            required.sort_unstable();
            required.dedup();
            edges[index] = required;
        } else {
            // 已最新、被忽略、未识别、查询失败、重复或锁定的文件都会原样留下，禁用项也不例外。
            for index in required {
                selected[index] = false;
            }
        }
    }
    for id in pins_in_use {
        if let Some(&index) = versions.get(id.as_str()) {
            selected[index] = false;
        }
    }
    let mut keep = effective(&selected, |index| edges[index].as_slice());
    // 无剩余 Modrinth 候选时不额外联网。锁定项只按已登记发布号查询，绝不发送摘要进行识别。
    if versions.values().any(|&index| keep[index]) {
        for item in items
            .iter()
            .filter(|item| item.locked && item.source == Some(Source::Modrinth))
        {
            job.check()?;
            job.progress(&format!("核对锁定模组的依赖 · {}", item.name), 0, 0);
            let result = version_pins(&item.project, &item.release, item.size, &item.sha1, |url| {
                network::catalog(Source::Modrinth, url, job)
            });
            // 无法确认锁定文件声明时停止整批，不能把查询失败当作没有精确约束。
            job.check()?;
            let pins =
                result.with_context(|| format!("无法核实锁定模组 {} 的精确依赖。", item.file))?;
            for id in pins {
                if let Some(&index) = versions.get(id.as_str()) {
                    keep[index] = false;
                }
            }
        }
        keep = effective(&keep, |index| edges[index].as_slice());
    }

    // 删除不可选行前先计算新下标。已固定保留的目标不再出现在预览中，不能让旧下标指向其他项目。
    let mut positions = vec![None; pending.len()];
    for (next, index) in (0..pending.len()).filter(|&index| keep[index]).enumerate() {
        positions[index] = Some(next);
    }
    let mut indexed = edges.into_iter().enumerate();
    pending.retain_mut(|candidate| {
        let (index, required) = indexed.next().expect("每个更新候选均有依赖行");
        if !keep[index] {
            return false;
        }
        candidate.old_dependencies = required
            .into_iter()
            .filter_map(|old| positions[old])
            .collect();
        true
    });
    Ok(())
}
