//! 锁定只禁止替换主模组，不能放弃它对已装 Modrinth 前置的精确要求。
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

/// 按加载器组件编号索引锁定项的必需声明，不把组件编号当作 Modrinth 项目编号。
pub(super) fn local_requirements<'a>(
    declarations: impl IntoIterator<Item = &'a Declarations>,
) -> impl Fn(&str, &str) -> bool + 'a {
    let mut rules = HashMap::<&str, Vec<_>>::new();
    for data in declarations {
        // 同一前置可以被多个锁定项引用；可选、冲突和宽松范围均不构成精确要求。
        for rule in &data.rules {
            if !rule.optional && !rule.conflict && exact_requirement(&rule.range) {
                rules.entry(rule.id.as_str()).or_default().push(rule);
            }
        }
    }
    // 复用加载器的版本比较，避免把显示版本、文件名或平台发布编号代入声明。
    move |id: &str, version: &str| {
        rules.get(id).is_some_and(|entries| {
            entries
                .iter()
                .any(|rule| rule.matches(version) == Some(true))
        })
    }
}

pub(super) fn protect(
    items: &[Item],
    pending: &[Pending<'_>],
    pins_in_use: &mut HashSet<String>,
    job: &Job,
) -> Result<HashSet<String>> {
    // 禁用项也保留约束。没有锁定项或没有更新候选时，不增加任何查询。
    let mut local = HashSet::new();
    let locked = items.iter().filter(|item| item.locked);
    if locked.clone().next().is_none() || pending.is_empty() {
        return Ok(local);
    }
    // 先用本地声明找出已满足精确要求的提供者，包括由候选 JAR 实际加载的内嵌组件。
    let required = local_requirements(locked.clone().map(|item| item.declarations.as_ref()));
    for candidate in pending {
        job.check()?;
        let item = candidate.item;
        if item
            .declarations
            .providers
            .iter()
            .any(|(id, version, _)| required(id, version))
            || item
                .embedded_providers()
                .any(|entry| required(&entry.id, &entry.version))
        {
            // 本地组件可以跨平台组合，不能把 CurseForge 的文件编号混入 Modrinth 的版本集合。
            local.insert(item.file.clone());
        }
    }
    // 已全部保留时无需联网，避免无关的 Modrinth 故障阻挡其他平台的独立更新。
    if pending.iter().all(|row| {
        row.project.source != Source::Modrinth
            || local.contains(&row.item.file)
            || pins_in_use.contains(&row.installed.id)
    }) {
        return Ok(local);
    }
    // 未登记或其他平台的锁定文件只使用本地声明，不向 Modrinth 发送任何识别请求。
    for item in locked.filter(|item| item.source == Some(Source::Modrinth)) {
        job.check()?;
        job.progress(&format!("核对锁定模组的依赖 · {}", item.name), 0, 0);
        let result = version_pins(&item.project, &item.release, item.size, &item.sha1, |url| {
            network::catalog(Source::Modrinth, url, job)
        });
        // 取消、限流、网络错误和响应校验失败均须停止；本地规则不能证明平台没有额外约束。
        job.check()?;
        let pins =
            result.with_context(|| format!("无法核实锁定模组 {} 的精确依赖。", item.file))?;
        pins_in_use.extend(pins);
    }
    Ok(local)
}
