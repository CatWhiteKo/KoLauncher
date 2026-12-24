//! 历史版本可能满足游戏版本限制，却不再满足其他模组的最低版本。把实际下载的文件代入依赖图后再发布。
use super::*;
use crate::packs::{jarinfo, managed};

/// 仅修改内存中的候选，不会用模拟出的 Item 进行文件操作。
pub(in crate::packs) fn check_downgrade(
    root: &Path,
    target: &Target,
    old: &Item,
    next: &str,
    stage: &Path,
    pending: &[(String, u64, String)],
    job: &Job,
) -> Result<()> {
    // 重新扫描当前目录，包括锁定、手动导入以及已禁用的模组，避免忽略引用旧文件的项目。
    let mut items = managed::scan(root, target, job)?;
    let slot = items
        .iter()
        .position(|item| item.file == old.file && item.sha1 == old.sha1)
        .context("原模组已改变，请重新选择历史版本。")?;
    let prior: HashSet<_> = items
        .iter()
        .flat_map(|item| {
            item.relations
                .iter()
                .filter(|r| r.0)
                .map(|r| (item.file.clone(), r.1.clone()))
        })
        .collect();
    let mut replaced = false;
    for (relative, _, _) in pending {
        job.check()?;
        let Some(name) = relative.strip_prefix("mods/") else {
            continue;
        };
        // 只读取安装器已经校验的暂存文件。替换项保留原启停状态，新增前置按实际后缀参与分析。
        let file = files::target(stage, relative, false)?;
        let (desc, _) = jarinfo::read(&file, &target.loader, job)?
            .with_context(|| format!("无法读取候选模组 {name}，已停止降级。"))?;
        let mut simulated = old.clone();
        simulated.file = name.into();
        simulated.enabled = !name.ends_with(".disabled");
        simulated.declarations = Arc::new(desc.declarations);
        simulated.embedded = Arc::new(desc.embedded);
        simulated.environment = desc.environment;
        if relative == next {
            ensure!(
                simulated.enabled == old.enabled,
                "降级会改变原模组的启用状态。"
            );
            items[slot] = simulated;
            replaced = true;
        } else {
            items.push(simulated);
        }
    }
    ensure!(replaced, "暂存文件中缺少所选历史版本。");
    jarinfo::analyse(&mut items, target, true, job)?;
    // 只阻止本轮新引入的问题。已存在的无关问题不妨碍用户通过降级修复实例。
    for (i, item) in items.iter().enumerate() {
        let original = if i == slot { &old.file } else { &item.file };
        for (problem, message) in item.relations.iter() {
            ensure!(
                !*problem || prior.contains(&(original.clone(), message.clone())),
                "降级会引入新的依赖问题，已保留原文件。\n{} · {}",
                item.file,
                message
            );
        }
    }
    Ok(())
}
