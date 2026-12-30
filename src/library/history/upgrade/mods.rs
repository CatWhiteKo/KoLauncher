//! 升级只按真实 JAR 的顶层声明关联改名文件，别名、内嵌库和文件名里的版本号均不参与。
use super::*;

/// 区分启停后缀，返回不带禁用后缀的原始拼写。只处理模组管理页实际枚举的第一层。
pub(super) fn jar(path: &str) -> Option<(&str, bool)> {
    let name = path.strip_prefix(".minecraft/mods/")?;
    if name.contains('/') {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let disabled = lower.ends_with(".jar.disabled");
    if !disabled && !lower.ends_with(".jar") {
        return None;
    }
    let active = if disabled {
        &path[..path.len() - ".disabled".len()]
    } else {
        path
    };
    Some((active, disabled))
}

/// 锁表按启用时的基名保存；比较键只能用于查重，不能拿来访问磁盘。
pub(super) fn lock_key(path: &str) -> String {
    packs::local_file_key(jar(path).map_or(path, |(active, _)| active))
}

/// 改名配对只分析差异项，不能证明所有手动选择拼出的组合有效。发布前再按目标加载器核对实际启用层。
pub(super) fn validate(stage: &Path, expected: &Tree, job: &Job) -> Result<()> {
    let target = Instance::load(stage.to_owned())?;
    let mut owners = BTreeMap::new();
    for (path, digest) in expected {
        job.check()?;
        if digest.is_empty() || !matches!(jar(path), Some((_, false))) {
            continue;
        }
        // 只认加载器读到的真实主 ID；停用副本、别名和嵌套库不占据独立启用名额。
        let file = game::checked_path(stage, path, false)?;
        for id in packs::managed::mod_ids(&file, &target.loader) {
            if let Some(other) = owners.insert(id.clone(), path.as_str()) {
                ensure!(other == path.as_str(),
                    "模组 {id} 将同时启用两份：{other}、{path}。请先核对扩展或禁用其中一份。");
            }
        }
    }
    Ok(())
}

/// 只在独立候选目录内改名，同时修正待复查的扫描树，原实例与作者清单均不动。
fn disable(next: &Instance, incoming: &mut Tree, active: &str, disabled: &str) -> Result<()> {
    ensure!(
        !incoming.contains_key(disabled) && packs::safe_relative(disabled),
        "无法保留禁用状态，候选模组路径无效或重复：{disabled}。"
    );
    let from = game::checked_path(&next.path, active, false)?;
    let to = game::checked_path(&next.path, disabled, false)?;
    packs::managed::move_new(&from, &to)?;
    let hash = incoming.remove(active).context("候选模组已改变。")?;
    incoming.insert(disabled.to_owned(), hash);
    Ok(())
}

#[derive(Default)]
pub(super) struct Matches {
    pub replacements: BTreeMap<String, String>,
    // 新版路径 → 与新版逐字节相同的本地停用件。只在玩家采用新版时将其合并为一份启用文件。
    pub reactivate: BTreeMap<String, String>,
}

pub(super) fn reconcile(
    item: &Instance,
    next: &Instance,
    before: &Tree,
    base: &mut Tree,
    incoming: &mut Tree,
    pins: &BTreeSet<String>,
    job: &Job,
) -> Result<Matches> {
    // 在移动任何候选前读完两侧的主 ID。停用副本与新版恰好同名，也不能先于启用项认领新版。
    let mut enabled = Vec::new();
    let mut inactive = Vec::new();
    let mut active_ids = BTreeSet::new();
    for (path, digest) in before {
        job.check()?;
        let Some((active, disabled)) = jar(path) else {
            continue;
        };
        if digest.is_empty() {
            continue;
        }
        let file = game::checked_path(&item.path, path, false)?;
        let ids = packs::managed::mod_ids(&file, &item.loader);
        if disabled {
            inactive.push((path, digest, active, ids));
        } else {
            active_ids.extend(ids.iter().cloned());
            enabled.push((path, digest, ids));
        }
    }
    let mut candidates = BTreeMap::new();
    let mut active_targets = BTreeSet::new();
    for (path, digest) in incoming.iter() {
        job.check()?;
        // 同路径同摘要的启用件已经计入本地索引，不会成为改名目标，无需再解析一次。
        if digest.is_empty()
            || before.get(path) == Some(digest)
            || !matches!(jar(path), Some((_, false)))
        {
            continue;
        }
        let file = game::checked_path(&next.path, path, false)?;
        for id in packs::managed::mod_ids(&file, &next.loader) {
            if active_ids.contains(&id) {
                active_targets.insert(path.clone());
            }
            if let Some(other) = candidates.insert(id.clone(), path.clone()) {
                ensure!(
                    other == *path,
                    "新版整合包重复提供模组 {id}：{other}、{path}。"
                );
            }
        }
    }

    // 同名但没有启用主 ID 的文件仍按原路径继承禁用状态，包含无法解析声明的旧 JAR。
    let mut result = Matches::default();
    let mut renamed = Vec::new();
    for (path, digest, active, ids) in inactive {
        job.check()?;
        if base.contains_key(active) || incoming.contains_key(active) {
            ensure!(
                !before.contains_key(active),
                "本地同时存在启用和禁用文件，请先处理 {active}。"
            );
        }
        if active_targets.contains(active) {
            // 不能把不同内容的私人副本当作新版启用，也不能同时留下同基名的启停两份文件。
            ensure!(
                incoming.get(active) == Some(digest) && !incoming.contains_key(path),
                "新版模组 {active} 与本地停用副本 {path} 不同，请先移走或改名保留该副本。"
            );
            result.reactivate.insert(active.to_owned(), path.clone());
            continue;
        }
        if let Some(hash) = base.remove(active) {
            base.insert(path.clone(), hash);
        }
        if incoming.contains_key(active) {
            disable(next, incoming, active, path)?;
        } else if !incoming.contains_key(path) {
            renamed.push((path, digest, ids));
        }
    }

    // 已随同名项停用的候选不再参与改名匹配，也不再读取已经移动的 JAR。
    candidates.retain(|_, path| incoming.contains_key(path.as_str()));

    // 原包未改动且未锁定的启用文件会按原清单正常移除或替换，不应要求逐项确认。
    // 本地新增项、被单独更新过的文件和版本锁则必须参与跨文件名比对。
    let mut claimed = BTreeSet::new();
    for (path, digest, ids) in enabled.into_iter().chain(renamed) {
        job.check()?;
        let disabled = matches!(jar(path), Some((_, true)));
        let locked = pins.contains(&lock_key(path));
        let pristine = base.get(path) == Some(digest) && !locked;
        let automatic = !disabled && pristine && incoming.get(path) != Some(digest);
        let mut matches = BTreeSet::new();
        for id in ids {
            let Some(target) = candidates.get(&id) else {
                continue;
            };
            if disabled && active_targets.contains(target) && !locked {
                continue;
            }
            if target != path {
                matches.insert(target);
            }
        }
        // 即使旧启用件完全原装，借用玩家留存的同名副本也要让玩家明确选择保留本地或启用新版。
        let reactivate = matches.iter().any(|target| result.reactivate.contains_key(*target));
        if automatic && !reactivate {
            continue;
        }
        let Some(&target) = matches.first() else {
            continue;
        };
        // 拆包、并包或目标另有占位时，不能用一次确认代替对多个本地原件的授权。
        ensure!(
            matches.len() == 1
                && claimed.insert(target)
                && !incoming.contains_key(path)
                && !before.contains_key(target),
            "模组 ID 对应多个文件，无法安全替换 {path} 与 {target}，请先核对重复模组。"
        );
        // 改名升级沿用原来的禁用状态；有本地分歧时仍需用户选择，不能自动删除旧件。
        let destination = if disabled {
            let inactive = format!("{target}.disabled");
            ensure!(
                !before.contains_key(&inactive),
                "本地已有禁用文件 {inactive}。"
            );
            disable(next, incoming, target, &inactive)?;
            inactive
        } else {
            target.clone()
        };
        if reactivate || !pristine || base.contains_key(&destination) {
            result.replacements.insert(path.clone(), destination);
        }
    }
    Ok(result)
}
