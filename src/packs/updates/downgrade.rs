//! 单独切换与批量连带更新共用反向检查：将所有暂存 JAR 代入同一份实例快照，只验证最终组合。
use super::*;
use crate::packs::{install, jarinfo, managed};

#[derive(Default)]
pub(in crate::packs) struct CheckedPins {
    // 文件名仅为查找入口；命中后还必须同时核对原项目、发布号和实测摘要。
    entries: HashMap<String, (String, String, String, Vec<String>)>,
    // 连续更新独立组时复用未改变的 JAR 描述。每组仍重新枚举目录、校验身份、读取锁和来源记录。
    inventory: Vec<Item>,
}

impl CheckedPins {
    pub(super) fn remember(&mut self, item: &Item, project: &str, release: &str, pins: &[String]) {
        self.entries.insert(item.file.clone(), (
            project.to_owned(), release.to_owned(), item.sha1.clone(), pins.to_vec(),
        ));
    }

    pub(in crate::packs) fn matches(&self, item: &Item, project: &str, version: &str) -> bool {
        self.entries.get(&item.file).is_some_and(|(owner, release, hash, _)| {
            owner == project && release == version && hash == &item.sha1
        })
    }

    pub(super) fn known(&self, item: &Item) -> Option<&[String]> {
        let (project, release, hash, pins) = self.entries.get(&item.file)?;
        (hash == &item.sha1 && (item.source.is_none()
            || (item.source == Some(Source::Modrinth) && project == &item.project && release == &item.release)))
            .then_some(pins)
    }

    pub(super) fn fetch(&mut self, item: &Item, job: &Job) -> Result<Vec<String>> {
        job.check()?;
        job.progress(&format!("核对已装模组的依赖 · {}", item.name), 0, 0);
        let pins = locked::version_pins(&item.project, &item.release, item.size, &item.sha1, |url| {
            network::catalog(Source::Modrinth, url, job)
        }).with_context(|| format!("无法核实 {} 的精确依赖。", item.file))?;
        job.check()?;
        self.remember(item, &item.project, &item.release, &pins);
        Ok(pins)
    }

    /// 只需核实保留的父项。组内原版的精确约束随旧件退出，新版约束由联合解析器核对。
    fn check_platform(
        &mut self,
        target: &Target,
        items: &[Item],
        updates: &[install::Replacement<'_>],
        job: &Job,
    ) -> Result<()> {
        let removed: HashSet<_> = updates.iter()
            .filter(|update| update.plan.source == Some(Source::Modrinth))
            .map(|update| update.installed.as_str()).collect();
        if removed.is_empty() {
            return Ok(());
        }
        let replacing: HashSet<_> = updates.iter().map(|update| update.item.file.as_str()).collect();
        let mut records = None;
        for item in items.iter().filter(|item| !replacing.contains(item.file.as_str())) {
            job.check()?;
            if self.known(item).is_none() && item.source == Some(Source::Modrinth) {
                // 单项更新没有批量目录快照。优先复用已按摘要绑定的安装声明，未知时按发布号查询，
                // 不对未登记或锁定模组发起摘要识别，也不把无法读取的清单解释为无约束。
                if records.is_none() {
                    let bytes = install::record(&target.path.join("modrinth.json"), job)?
                        .context("模组安装记录在依赖检查期间消失。")?;
                    records = Some(serde_json::from_slice::<Value>(&bytes)?);
                }
                let record = &records.as_ref().context("缺少模组来源记录。")?[&item.project];
                if record["versionId"] == item.release
                    && let Some(required) = record["required"].as_array()
                {
                    let mut pins = Vec::new();
                    for edge in required {
                        let project = text(&edge["project_id"]);
                        let version = text(&edge["version_id"]);
                        ensure!(
                            (edge["project_id"].is_null() || modrinth::id(project))
                                && (edge["version_id"].is_null() || modrinth::id(version))
                                && !(project.is_empty() && version.is_empty()),
                            "{} 的依赖安装记录无效。", item.file
                        );
                        if !version.is_empty() {
                            pins.push(version.to_owned());
                        }
                    }
                    self.remember(item, &item.project, &item.release, &pins);
                } else {
                    self.fetch(item, job)?;
                }
            }
            if let Some(required) = self.known(item) {
                for version in required {
                    ensure!(
                        !removed.contains(version.as_str()),
                        "{} 仍精确依赖原发布 {version}，请一起更新相关模组。", item.file
                    );
                }
            }
        }
        Ok(())
    }
}

/// 模拟节点只参与图分析，实际文件操作始终使用调用方传入的不可变扫描快照。
pub(in crate::packs) fn check_replacements(
    root: &Path,
    target: &Target,
    updates: &[install::Replacement<'_>],
    stage: &Path,
    pending: &[(String, u64, String)],
    checked: &mut CheckedPins,
    job: &Job,
) -> Result<()> {
    let mut items = managed::rescan(root, target, &checked.inventory, true, job)?;
    checked.check_platform(target, &items, updates, job)?;
    // 只缓存磁盘上真实存在的状态。失败的模拟或回退不能污染下一独立组的依赖基线。
    checked.inventory.clone_from(&items);
    let slots: HashMap<_, _> = checked.inventory.iter().enumerate()
        .map(|(index, item)| (item.file.as_str(), index)).collect();
    let mut replacements = HashMap::new();
    for update in updates {
        let &slot = slots.get(update.item.file.as_str()).context("原模组已改变，请重新选择。")?;
        ensure!(
            items[slot].sha1 == update.item.sha1 && !items[slot].locked
                && replacements.insert(update.next.as_str(), slot).is_none(),
            "模组已改变、锁定或多个更新目标重名。"
        );
    }
    for (relative, _, _) in pending {
        job.check()?;
        let name = relative.strip_prefix("mods/").context("待更新的模组路径无效。")?;
        let path = files::target(stage, relative, false)?;
        let (desc, _) = jarinfo::read(&path, &target.loader, job)?
            .with_context(|| format!("无法读取候选模组 {name}，已保留原文件。"))?;
        // 主项保留原行及启停状态，新增依赖只追加，避免用新文件名和旧诊断做错误匹配。
        let slot = replacements.remove(relative.as_str());
        let mut simulated = slot.map_or_else(|| updates[0].item.clone(), |index| items[index].clone());
        simulated.file = name.to_owned();
        simulated.enabled = !name.ends_with(".disabled");
        simulated.declarations = Arc::new(desc.declarations);
        simulated.embedded = Arc::new(desc.embedded);
        simulated.environment = desc.environment;
        if let Some(index) = slot {
            ensure!(simulated.enabled == items[index].enabled, "更新会改变原模组的启用状态。");
            items[index] = simulated;
        } else {
            items.push(simulated);
        }
    }
    ensure!(replacements.is_empty(), "暂存目录缺少已确认的更新文件。");
    jarinfo::analyse(&mut items, target, true, job)?;
    // 只阻止新增的缺失、版本不符、重复组件和冲突。与本次变动无关的旧问题不阻断修复。
    for (index, item) in items.iter().enumerate() {
        for issue in item.relations.iter().filter(|(problem, _)| *problem) {
            ensure!(
                checked.inventory.get(index).is_some_and(|old| old.relations.contains(issue)),
                "此版本组合会引入新的依赖问题，已保留原文件。\n{} · {}", item.file, issue.1
            );
        }
    }
    Ok(())
}
