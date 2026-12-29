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

pub(super) fn reconcile(
    item: &Instance,
    next: &Instance,
    before: &Tree,
    base: &mut Tree,
    incoming: &mut Tree,
    pins: &BTreeSet<String>,
    job: &Job,
) -> Result<BTreeMap<String, String>> {
    // 先处理同名禁用项，即使 JAR 没有可解析的声明，也能保留玩家的开关状态。
    let mut inactive = Vec::new();
    for (path, digest) in before {
        job.check()?;
        let Some((active, true)) = jar(path) else {
            continue;
        };
        if digest.is_empty() {
            continue;
        }
        if base.contains_key(active) || incoming.contains_key(active) {
            ensure!(
                !before.contains_key(active),
                "本地同时存在启用和禁用文件，请先处理 {active}。"
            );
        }
        if let Some(hash) = base.remove(active) {
            base.insert(path.clone(), hash);
        }
        if incoming.contains_key(active) {
            disable(next, incoming, active, path)?;
        } else if !incoming.contains_key(path) {
            inactive.push((path, digest));
        }
    }

    // 仅索引本次会引入的启用文件。相同文件中的多个顶层 ID 可以指向同一个目标。
    let mut candidates = BTreeMap::new();
    for (path, digest) in incoming.iter() {
        job.check()?;
        if digest.is_empty()
            || before.get(path) == Some(digest)
            || !matches!(jar(path), Some((_, false)))
        {
            continue;
        }
        let file = game::checked_path(&next.path, path, false)?;
        for id in packs::managed::mod_ids(&file, &next.loader) {
            if let Some(other) = candidates.insert(id.clone(), path.clone()) {
                ensure!(
                    other == *path,
                    "新版整合包重复提供模组 {id}：{other}、{path}。"
                );
            }
        }
    }
    let mut replacements = BTreeMap::new();
    if candidates.is_empty() {
        return Ok(replacements);
    }

    // 原包未改动且未锁定的启用文件会按原清单正常移除或替换，不应要求逐项确认。
    // 本地新增项、被单独更新过的文件和版本锁则必须参与跨文件名比对。
    let mut claimed = BTreeSet::new();
    let mut active_targets = BTreeSet::new();
    let check_inactive = !inactive.is_empty();
    // 先匹配启用项，再处理没有同名候选的停用项。玩家另存的停用版本不能反过来禁用正常升级的模组。
    let enabled = before
        .iter()
        .filter(|(path, digest)| !digest.is_empty() && matches!(jar(path), Some((_, false))));
    for (path, digest) in enabled.chain(inactive) {
        job.check()?;
        let disabled = matches!(jar(path), Some((_, true)));
        let locked = pins.contains(&lock_key(path));
        let pristine = base.get(path) == Some(digest) && !locked;
        let automatic = !disabled && pristine && incoming.get(path) != Some(digest);
        if automatic && !check_inactive {
            continue;
        }
        let file = game::checked_path(&item.path, path, false)?;
        let mut matches = BTreeSet::new();
        for id in packs::managed::mod_ids(&file, &item.loader) {
            let Some(target) = candidates.get(&id) else {
                continue;
            };
            if !disabled {
                active_targets.insert(target);
            } else if active_targets.contains(target) && !locked {
                continue;
            }
            if target != path {
                matches.insert(target);
            }
        }
        if automatic {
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
        if !pristine || base.contains_key(&destination) {
            replacements.insert(path.clone(), destination);
        }
    }
    Ok(replacements)
}
