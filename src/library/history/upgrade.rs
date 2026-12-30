//! 基于安装时清单、当前目录与新发行版三份内容生成差异。只有实际扫描的路径才能用于复制。
use super::*;
use std::collections::BTreeSet;
use tempfile::TempDir;
mod baseline;
mod config;
mod curseforge;
mod mods;
pub(crate) use baseline::{mod_layers, record, record_archive};
const BASE: &str = "pack-files.json";
const DETAILS: &str = "pack-details.json";

/// 整合包的发布身份、作者基线和运行组件是一个整体。环境回退也必须取自同一份快照。
pub(super) fn managed_file(path: &str) -> bool {
    matches!(path, "modpack.json" | "mmc-pack.json" | BASE | DETAILS | "version.json" | "loader.json")
}

pub(crate) fn identity(item: &Instance) -> Result<Value> {
    let path = game::checked_path(&item.path, "modpack.json", false)?;
    Ok(serde_json::from_slice(&io::read_limited(
        &path,
        64 * 1024,
    )?)?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Add,
    Update,
    Remove,
    Keep,
    Extension,
    Merge,
    Locked,
    Conflict,
}

pub(crate) struct Plan {
    pub item: Instance,
    pub version: String,
    pub changes: Vec<(Change, String)>,
    pub blocked: bool,
    workspace: TempDir,
    before: Tree,
    incoming: Tree,
    // 记录每个路径应当从哪份真实目录读取。旧清单不参与路径拼接。
    use_new: BTreeSet<String>,
    omit: BTreeSet<String>,
    choices: BTreeMap<usize, Option<bool>>,
    // 同一文件只持有一对经过核验的配置原文。最前面的冲突行指向文件内的独立键，不改变整份文件来源。
    merges: BTreeMap<String, config::Merge>,
    key_rows: Vec<usize>,
    // 新版同路径同字节的个人扩展只复用一份，不能因碰巧相同失去下一轮升级时的保护。
    shared_extras: BTreeSet<String>,
    // 改名冲突在预览中只有一行，两份真实路径必须始终作为同一次选择处理。
    replacements: BTreeMap<String, String>,
    // 借用同内容的停用副本时，保留本地这一选项必须同时保留原来的两个版本。
    reactivate: BTreeMap<String, String>,
    // 仅 CurseForge 整合包会生成候选来源表，其他来源不能接管玩家的独立安装记录。
    merge_curse: bool,
}

/// 将用户状态与可替换资源分开。整合包附带的世界不能在更新时写入已有存档目录。
fn personal(path: &str) -> bool {
    let key = packs::local_file_key(path);
    matches!(
        key.strip_prefix(".minecraft/")
            .and_then(|p| p.split('/').next()),
        Some(
            "saves"
                | "screenshots"
                | "logs"
                | "crash-reports"
                | "options.txt"
                | "servers.dat"
                | "servers.dat_old"
                | "stats"
                | "backups"
                | "journeymap"
                | "xaeroworldmap"
                | "xaerominimap"
        )
    )
}

impl Plan {
    /// 界面同时展示本地文件和将要采用的新文件，不让用户凭旧文件名猜测替换目标。
    pub(crate) fn replacement(&self, path: &str) -> Option<&str> {
        self.replacements.get(path).map(String::as_str)
    }

    /// None 表示不可编辑；可选行中的未决冲突必须由玩家指定取舍。
    pub(crate) fn choice(&self, index: usize) -> Option<Option<bool>> {
        if let Some(&field) = self.key_rows.get(index) {
            return Some(self.merges[&self.changes[index].1].conflicts[field].take_pack);
        }
        self.choices.get(&index).copied()
    }

    /// 供预览使用的键名和限长值，不向界面暴露完整配置正文和安装基线。
    pub(crate) fn setting(&self, index: usize) -> Option<(&str, &str, &str)> {
        let &field = self.key_rows.get(index)?;
        let conflict = &self.merges[&self.changes[index].1].conflicts[field];
        Some((&conflict.title, &conflict.local, &conflict.incoming))
    }

    pub(crate) fn merged_keys(&self, path: &str) -> Option<(usize, String)> {
        self.merges.get(path).map(config::Merge::summary)
    }

    fn refresh_blocked(&mut self) {
        self.blocked = self.changes.iter()
            .any(|(kind, _)| matches!(kind, Change::Conflict | Change::Locked));
    }

    pub(crate) fn choose(&mut self, index: usize, remote: bool) {
        if let Some(&field) = self.key_rows.get(index) {
            let (kind, path) = &mut self.changes[index];
            let Some(merge) = self.merges.get_mut(path.as_str()) else { return };
            merge.conflicts[field].take_pack = Some(remote);
            *kind = if remote { Change::Update } else { Change::Keep };
            self.refresh_blocked();
            return;
        }
        let Some(state) = self.choices.get_mut(&index) else {
            return;
        };
        *state = Some(remote);
        let (kind, path) = &mut self.changes[index];
        // 先撤回上一次选择的两端。选择本地时不发布新版，也不移走本地原件。
        let replacement = self.replacements.get(path);
        self.use_new.remove(replacement.unwrap_or(path));
        self.omit.remove(path);
        // 两份本地文件共用同一行选择。反复切换时只在采用新版的一侧合并相同字节。
        if let Some(copy) = replacement.and_then(|target| self.reactivate.get(target)) {
            // 停用副本与候选共用同一个启用基名。选择本地时不仅要保留文件，还要保留下一轮的归属。
            let key = mods::lock_key(copy);
            if remote {
                self.omit.insert(copy.clone());
                self.shared_extras.remove(&key);
            } else {
                self.omit.remove(copy);
                self.shared_extras.insert(key);
            }
        }
        *kind = if !remote {
            Change::Keep
        } else if let Some(next) = replacement {
            // 只有用户明确采用新版，才允许在合并副本中排除改名前的本地文件。
            self.omit.insert(path.clone());
            self.use_new.insert(next.clone());
            Change::Update
        } else if self.incoming.contains_key(path) {
            self.use_new.insert(path.clone());
            Change::Update
        } else {
            self.omit.insert(path.clone());
            Change::Remove
        };
        self.refresh_blocked();
    }

    pub(crate) fn compare(
        root: &Path,
        item: Instance,
        workspace: TempDir,
        job: &Job,
    ) -> Result<Self> {
        verify(root, &item)?;
        let _current = item.cover_guard()?;
        ensure!(
            item.game_folder == ".minecraft",
            "目标实例的游戏目录布局不支持在线更新。"
        );
        let stage = workspace.path().join("candidate");
        let next = Instance::load(stage.clone())?;
        let old = identity(&item)?;
        let new = identity(&next)?;
        ensure!(
            old["project"].as_str().is_some_and(|s| !s.is_empty())
                && old["project"] == new["project"]
                && old["source"] == new["source"]
                && old["release"] != new["release"],
            "整合包项目或发行版不匹配。"
        );
        let baseline = game::checked_path(&item.path, BASE, false)?;
        let bytes = io::read_limited(&baseline, MAX_INDEX)
            .context("未找到原始文件清单，无法安全更新。请安装为新实例。")?;
        let mut base: Tree = serde_json::from_slice(&bytes)?;
        let fingerprint = hex::encode(Sha256::digest(&bytes));
        drop(bytes);
        job.progress(phase("比较当前实例与整合包", "Comparing instance and pack"), 0, 0);
        let before = replacement::scan_live(&item, job)?;
        let mut incoming = scan(&stage, None, job)?;
        ensure!(before.get(BASE) == Some(&fingerprint) && identity(&item)? == old,
            "比较期间整合包清单或来源已改变。");
        // 辅助索引只替换启动器登记过的版本，不能占用玩家自建的同名文件。
        ensure!(!before.contains_key(DETAILS) || base.contains_key(DETAILS),
            "整合包辅助索引位置已被占用，请先核对 pack-details.json。");
        let release = before.get("modpack.json").context("整合包来源已变化。")?;
        // 先区分「从未登记」和「登记过但读不出来」；后一种情况不能只凭作者清单取回个人件的处置权。
        let registered = base.contains_key(DETAILS);
        let details = baseline::details(&item.path, &mut base, Some(release), job)?;
        if registered && details.is_none() {
            // 只撤销本地仍有副本的 JAR 归属，已被玩家删除的原件依然保留基线，防止更新将其自动装回。
            // 同名异内容及同 ID 改名交给冲突选择，同内容重合项则在发布时再次登记为个人扩展。
            let mut present = BTreeSet::new();
            for (path, digest) in &before {
                job.check()?;
                if !digest.is_empty() && mods::jar(path).is_some() {
                    present.insert(mods::lock_key(path));
                }
            }
            base.retain(|path, _| mods::jar(path).is_none() || !present.contains(&mods::lock_key(path)));
        }
        let mut budget = config::Budget::default();
        let pins: BTreeSet<_> = packs::managed::locked_files(&item.path)?
            .into_iter()
            .map(|file| mods::lock_key(&format!(".minecraft/mods/{file}")))
            .collect();
        // 先识别改名和禁用状态，再做路径差异；配对的新路径不能另建一个无条件新增项。
        let mods::Matches { replacements, reactivate } =
            mods::reconcile(&item, &next, &before, &mut base, &mut incoming, &pins, job)?;
        let paired: BTreeSet<_> = replacements.values().chain(reactivate.values()).cloned().collect();
        let merge_curse = new["source"] == "curseforge"
            && (before.contains_key(curseforge::FILE) || incoming.contains_key(curseforge::FILE));
        let mut plan = Self {
            version: new["version"].as_str().unwrap_or(&next.version).to_owned(),
            item,
            workspace,
            before,
            incoming,
            changes: vec![],
            blocked: false,
            use_new: BTreeSet::new(),
            omit: BTreeSet::new(),
            choices: BTreeMap::new(),
            merges: BTreeMap::new(),
            key_rows: Vec::new(),
            shared_extras: BTreeSet::new(),
            replacements,
            reactivate,
            merge_curse,
        };
        let paths: BTreeSet<_> = plan
            .before
            .keys()
            .chain(plan.incoming.keys())
            .chain(base.keys())
            .cloned()
            .collect();
        for path in paths {
            job.check()?;
            let local = plan.before.get(&path);
            let remote = plan.incoming.get(&path);
            let original = base.get(&path);
            // 同内容原本会直接跳过，但个人新增件不能因新版也包含它而在下一次升级时被悄悄移除。
            if local == remote && original != local && local.is_some_and(|hash| !hash.is_empty())
                && mods::jar(&path).is_some() && !paired.contains(&path)
            {
                plan.shared_extras.insert(mods::lock_key(&path));
                plan.changes.push((Change::Extension, path));
                continue;
            }
            // 候选包有自己的临时身份，合并只保留本地身份，差异页不展示内部标识变化。
            if local == remote || path == crate::library::identity::FILE || paired.contains(&path)
                || (merge_curse && path == curseforge::FILE)
            {
                continue;
            }
            // 即使旧文件不在原始包内，同 ID 的新文件也不能越过锁或与玩家的副本并存。
            let mut change = if let Some(target) = plan.replacements.get(&path) {
                // 启用旧件或待复用的停用件任一被锁，都不能通过选择整合包绕开锁定。
                if pins.contains(&mods::lock_key(&path)) || pins.contains(&mods::lock_key(target)) {
                    Change::Locked
                } else {
                    Change::Conflict
                }
            } else if path == DETAILS {
                // 辅助索引和主清单始终成对发布，无须把内部索引当成另一项游戏改动重复展示。
                if remote.is_some() {
                    plan.use_new.insert(path);
                } else {
                    plan.omit.insert(path);
                }
                continue;
            } else if managed_file(&path) {
                // 新版组件由平台清单指定。运行时记录必须同时失效，下次启动按新组件重新准备。
                if remote.is_none() {
                    Change::Remove
                } else if local.is_none() {
                    Change::Add
                } else {
                    Change::Update
                }
            } else if !path.starts_with(".minecraft/") || personal(&path) {
                if remote.is_none() || path == "instance.cfg" {
                    continue;
                }
                Change::Keep
            } else if local.is_some_and(String::is_empty) || remote.is_some_and(String::is_empty) {
                if local.is_some() && remote.is_some() {
                    Change::Conflict
                } else {
                    continue;
                }
            } else if remote.is_none() && original != local && local.is_some() && mods::jar(&path).is_some() {
                // 玩家新增或自行替换的模组不是作者删除清单的一部分。与新版同 ID 的分歧已在前面配对。
                Change::Extension
            } else if original.is_none() && remote.is_none() {
                // 只存在于玩家目录的文件原样复制，不让未变动的本地锁阻止其他内容升级。
                continue;
            } else if pins.contains(&mods::lock_key(&path)) {
                Change::Locked
            } else if original != local {
                // 本地独有或修改过的配置优先保留。模组二进制有分歧时阻止混装两个版本。
                if path.starts_with(".minecraft/mods/") && (remote.is_some() || original.is_some())
                {
                    Change::Conflict
                } else if local.is_some() || remote.is_some() {
                    Change::Keep
                } else {
                    continue;
                }
            } else if local.is_none() {
                Change::Add
            } else if remote.is_none() {
                Change::Remove
            } else {
                Change::Update
            };
            // 仅处理三份都存在且两端确有分歧的普通文件。没有可靠作者键基线时继续默认保留本地。
            if change == Change::Keep && config::supported(&path)
                && let (Some(original), Some(local), Some(remote)) = (original, local, remote)
                && original != remote && !local.is_empty() && !remote.is_empty()
                && let Some(baseline) = details.as_ref().and_then(|data| data.configs.get(&path))
                && let Some(resolution) = config::Merge::prepare(
                    &path, baseline, original, (&plan.item.path, local), (&stage, remote), &mut budget, job,
                )?
            {
                match resolution {
                    // TOML 的节与标量互换时无法把整棵子树拆成独立开关。要求显式决定整份文件，不默认覆盖。
                    config::Resolution::FileConflict => change = Change::Conflict,
                    config::Resolution::Keys(merge) => {
                        // 自动修改合并成一条摘要。同键冲突排在列表头部，不再提供会覆盖所有键的整份开关。
                        if merge.has_automatic() {
                            plan.changes.push((Change::Merge, path.clone()));
                        }
                        plan.merges.insert(path, merge);
                        continue;
                    }
                }
            }
            match change {
                Change::Add | Change::Update => {
                    plan.use_new.insert(path.clone());
                }
                Change::Remove => {
                    plan.omit.insert(path.clone());
                }
                Change::Locked | Change::Conflict => plan.blocked = true,
                Change::Keep | Change::Extension | Change::Merge => {}
            }
            plan.changes.push((change, path));
        }
        plan.changes
            .sort_by_key(|(kind, _)| !matches!(kind, Change::Locked | Change::Conflict));
        // 先一次性合并行，再为普通文件建立索引。每个结构化冲突都必须由玩家自行决定。
        let mut keys = Vec::new();
        for (path, merge) in &plan.merges {
            for field in 0..merge.conflicts.len() {
                plan.key_rows.push(field);
                keys.push((Change::Conflict, path.clone()));
            }
        }
        plan.blocked |= !keys.is_empty();
        plan.changes.splice(..0, keys);
        // 只放行普通文件的分歧。存档、目录冲突及锁定文件从不进入手动覆盖分支。
        for (i, (change, path)) in plan.changes.iter().enumerate().skip(plan.key_rows.len()) {
            let valid = plan
                .before
                .get(path)
                .into_iter()
                .chain(plan.incoming.get(path))
                .all(|v| !v.is_empty());
            if valid && *change == Change::Conflict
                && (path.starts_with(".minecraft/mods/") || config::supported(path))
            {
                plan.choices.insert(i, None);
            } else if valid
                && *change == Change::Keep
                && path.starts_with(".minecraft/config/")
                && plan.incoming.contains_key(path)
            {
                plan.choices.insert(i, Some(false));
            }
        }
        Ok(plan)
    }

    pub(crate) fn apply(self, root: &Path, item: &Instance, job: &Job) -> Result<()> {
        ensure!(
            !self.blocked && *item == self.item,
            "整合包存在冲突或实例已更改。"
        );
        verify(root, item)?;
        let current_guard = item.cover_guard()?;
        let source = self.workspace.path().join("candidate");
        ensure!(
            scan(&source, None, job)? == self.incoming,
            "待安装文件已变化，请重新比较。"
        );
        let stage = self.workspace.path().join("merged");
        // 按最终合并清单核算，移除的旧文件不再占用暂存空间。
        fs::create_dir(&stage)?;
        // 重新构建全新目录，无需在用户目录删除或覆盖任何文件。保留本地独有的目录和文件。
        let mut expected = self.before.clone();
        for path in &self.omit {
            expected.remove(path);
        }
        for path in &self.use_new {
            expected.insert(path.clone(), self.incoming[path].clone());
            let mut parent = path.as_str();
            while let Some((dir, _)) = parent.rsplit_once('/') {
                expected.entry(dir.to_owned()).or_default();
                parent = dir;
            }
        }
        materialize(&stage, &expected, |key| {
            if self.use_new.contains(key) { source.as_path() } else { item.path.as_path() }
        }, job)?;
        // 先复制并核验本地原件，再只在暂存目录套用采纳的键。新作者基线永远保留未混入玩家偏好的状态。
        for (path, merge) in &self.merges {
            job.check()?;
            merge.write(path, &stage, &mut expected)?;
        }
        baseline::retain_personal(&stage, &mut expected, &self.shared_extras, job)?;
        // 只有在两侧文件完成取舍、复制并验过摘要后，才根据实际落盘内容重建来源表。
        // 更新后的表也纳入下方整树复查，失败时不会替换原实例。
        if self.merge_curse {
            curseforge::merge(&self, &source, &stage, &mut expected, job)?;
        }
        // 玩家可以分别保留多项本地分歧，所有选择完成后还需杜绝跨层同 ID 混装。
        mods::validate(&stage, &expected, job)?;
        ensure!(
            scan(&stage, None, job)? == expected,
            "更新暂存目录校验失败。"
        );
        // 只有存档整树逐项相同的受管更新才能延续时间线，普通恢复、另建实例不经过此入口。
        let subtree = ".minecraft/saves/";
        let saves = |path: &str| path.get(..subtree.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(subtree));
        ensure!(
            self.before.iter().filter(|(path, _)| saves(path))
                .eq(expected.iter().filter(|(path, _)| saves(path))),
            "整合包更新不能替换现有存档。"
        );
        // 先释放不再使用的候选清单和配置原文。最后一次原树扫描同时取得移动后的复核凭据。
        drop(expected);
        drop(self.incoming);
        drop(self.merges);
        let original = Original::read(item, job)?;
        ensure!(original.tree == self.before, "比较后实例文件已变化，请重新比较。");
        drop(self.before);
        crate::settings::saves::continuity::upgrade(&item.game_dir(), &stage.join(item.game_folder), job)?;
        // Windows 上的防改名句柄必须在原子移动前释放，替换事务会再次核对目录编号与 UUID。
        drop(current_guard);
        replace(root, item, &stage, original, "整合包更新前", job)
    }
}

#[cfg(test)]
#[test]
fn history_upgrade_merges_config_keys_and_checks_baseline() -> Result<()> {
    // 两份正式发行都经过真实基线登记。包含带点的字面键、嵌套对象、增删、注释和两处独立冲突。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let job = || Job::new(&egui::Context::default(), "核对按键合并");
    let pack = |path: &Path, updated: bool| -> Result<Instance> {
        let config = path.join(".minecraft/config");
        fs::create_dir_all(&config)?;
        let item = stage_mmc(path, "Demo", &component_index("1.21.1", "", "")?)?;
        let release = if updated { "2" } else { "1" };
        io::write_json(&path.join("modpack.json"), &json!({
            "source": "modrinth", "project": "Demo", "release": release
        }))?;
        fs::write(config.join("ui.json"), if updated {
            r#"{"map":{"zoom":1,"side":3,"new":null},"map.zoom":2}"#
        } else {
            r#"{"map":{"zoom":1,"side":1,"old":true},"map.zoom":1}"#
        })?;
        fs::write(config.join("ui.toml"), if updated {
            "[view]\nscale = 1\nsize = 9\nmode = 'next'\n"
        } else {
            "[view]\nscale = 1\nsize = 5\nmode = 'old'\n"
        })?;
        // 旧版的标量被玩家整项删除，而新版改成同名节，叶子集合中不再有可直接比较的旧键。
        fs::write(config.join("shape.toml"), if updated { "[view]\nsize = 2\n" } else { "view = 1\n" })?;
        record(path, &job())?;
        Ok(item)
    };
    let item = pack(&root.join("instances/Demo"), false)?;
    let config = item.game_dir().join("config");
    let local = "\u{feff}# 私人偏好\r\n[view]\r\nscale = 2\r\nsize  = 5  # 注释\r\nmode = 'mine'\r\n";
    fs::write(config.join("ui.toml"), local)?;
    fs::write(config.join("shape.toml"), "mine = true\n")?;
    fs::write(config.join("ui.json"),
        r#"{ "map": { "zoom": 8, "side": 2, "old": true }, "map.zoom": 1, "mine": false }"#)?;
    let preview = || -> Result<Plan> {
        let workspace = Builder::new().tempdir_in(root)?;
        pack(&workspace.path().join("candidate"), true)?;
        Plan::compare(root, item.clone(), workspace, &job())
    };
    // 损坏的辅助索引不能冒充原配置；整份选择默认保留本地，不生成推测出来的合并结果。
    let details = item.path.join(DETAILS);
    let saved = fs::read(&details)?;
    fs::write(&details, b"{}")?;
    let fallback = preview()?;
    assert!(fallback.merges.is_empty());
    assert_eq!(fallback.choices.values().filter(|state| **state == Some(false)).count(), 3);
    drop(fallback);
    fs::write(&details, saved)?;
    let mut plan = preview()?;
    assert!(plan.blocked && plan.key_rows.len() == 2);
    // 结构冲突必须是可操作的整文件选择，不能自动把玩家删掉的 view 以新节形式装回来。
    let shape = plan.changes.iter().position(|(kind, path)|
        *kind == Change::Conflict && path.ends_with("/shape.toml")
    ).context("缺少 TOML 结构冲突。")?;
    assert!(plan.setting(shape).is_none() && plan.choice(shape) == Some(None));
    plan.choose(shape, true);
    assert!(plan.use_new.contains(".minecraft/config/shape.toml"));
    plan.choose(shape, false);
    for index in 0..2 {
        let take = plan.setting(index).context("缺少配置键选择。")?.0 == "map.side";
        plan.choose(index, !take);
        plan.choose(index, take);
        assert_eq!(plan.blocked, index == 0);
    }
    plan.apply(root, &item, &job())?;
    // 手工冲突只影响自己的键，其他修改按三方结果自动取舍。TOML 的 BOM、换行和间距逐字节保留。
    assert_eq!(fs::read_to_string(config.join("ui.toml"))?, local.replace("= 5", "= 9"));
    assert_eq!(fs::read_to_string(config.join("shape.toml"))?, "mine = true\n");
    let result = fs::read_to_string(config.join("ui.json"))?;
    assert!(result.starts_with(r#"{ "map": { "zoom": 8, "side": 3"#));
    assert_eq!(serde_json::from_str::<Value>(&result)?,
        json!({"map":{"zoom":8,"side":3,"new":null},"map.zoom":2,"mine":false}));
    Ok(())
}

#[cfg(test)]
#[test]
fn history_upgrade_and_rollback() -> Result<()> {
    // 只在独立的临时便携目录构造两个发行版，完全离线，不访问真实实例或系统回收站。
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let job = || Job::new(&egui::Context::default(), "实例历史");
    let pack = |dir: &Path, release: &str| -> Result<Instance> {
        let game = dir.join(".minecraft");
        fs::create_dir_all(game.join("mods"))?;
        fs::create_dir_all(game.join("saves/world"))?;
        fs::write(game.join("mods/main.jar"), release)?;
        // 第二版恰好加入玩家原有的同一份扩展，第三版又撤下。归属不能因为内容重叠而转移。
        if release == "2" {
            fs::write(game.join("mods/shared.jar"), b"shared")?;
        }
        fs::write(game.join("saves/world/level.dat"), release)?;
        fs::write(game.join("settings.json"), release)?;
        let item = stage_mmc(dir, "Demo", &component_index("1.21.1", "", "")?)?;
        io::write_json(
            &dir.join("modpack.json"),
            &json!({"source":"modrinth","project":"Demo","release":release,"version":release}),
        )?;
        record(dir, &job())?;
        Ok(item)
    };
    let item = pack(&root.join("instances/Demo"), "1")?;
    let game = item.game_dir();
    fs::write(game.join("settings.json"), b"custom")?;
    fs::write(game.join("mods/local.jar"), b"personal")?;
    fs::write(game.join("mods/shared.jar"), b"shared")?;
    let preview = || -> Result<Plan> {
        let work = Builder::new().tempdir_in(root)?;
        pack(&work.path().join("candidate"), "2")?;
        Plan::compare(root, item.clone(), work, &job())
    };
    // 未经选择的模组分歧不能提交，玩家可在同一份预览里决定取舍。
    let jar = game.join("mods/main.jar");
    fs::write(&jar, b"custom")?;
    let mut conflict = preview()?;
    let row = conflict
        .changes
        .iter()
        .position(|(kind, _)| *kind == Change::Conflict)
        .unwrap();
    assert!(conflict.blocked);
    conflict.choose(row, false);
    assert!(!conflict.blocked && conflict.changes[row].0 == Change::Keep);
    conflict.choose(row, true);
    assert!(conflict.use_new.contains(".minecraft/mods/main.jar"));
    fs::write(&jar, b"1")?;
    // 检查版本锁、过期预览与主动取消都不会发布候选。
    let locks = item.path.join("mod-locks.json");
    io::write_json(
        &locks,
        &json!({"main.jar":"356a192b7913b04c54574d18c28d46e6395428ab"}),
    )?;
    assert!(preview()?.blocked);
    io::write_json(&locks, &json!({}))?;
    let stale = preview()?;
    fs::write(game.join("saves/world/level.dat"), b"progress")?;
    assert!(stale.apply(root, &item, &job()).is_err());
    let cancelled = job();
    cancelled.cancel();
    assert!(preview()?.apply(root, &item, &cancelled).is_err());
    assert_eq!(fs::read(game.join("mods/main.jar"))?, b"1");
    // 新包开始提供同名模组时，已有的本地禁用副本必须产生可见冲突。
    let scratch = Builder::new().tempdir_in(root)?;
    let candidate = scratch.path().join("candidate");
    pack(&candidate, "2")?;
    fs::write(candidate.join(".minecraft/mods/local.jar"), b"new")?;
    let local = game.join("mods/local.jar");
    let inactive = game.join("mods/local.jar.disabled");
    fs::rename(&local, &inactive)?;
    let plan = Plan::compare(root, item.clone(), scratch, &job())?;
    assert!(
        plan.blocked
            && plan
                .changes
                .iter()
                .any(|(kind, path)| *kind == Change::Conflict
                    && path == ".minecraft/mods/local.jar.disabled")
    );
    fs::rename(inactive, local)?;
    // 版本更新会保留存档、玩家配置与本地模组，能够从自动生成的快照回退。
    let disabled = game.join("mods/main.jar.disabled");
    fs::rename(&jar, &disabled)?;
    // 仅禁用不会把原模组移到扩展层。私人文件既可在模组页筛出，也必须在升级预览中明确保留。
    let scanned = packs::managed::scan(root, &item.target(), &job())?;
    let authors = mod_layers(root, &item, &scanned, &job())?.context("作者层不可用。")?;
    assert!(authors.contains("main.jar.disabled") && !authors.contains("local.jar"));
    let plan = preview()?;
    assert!(plan.changes.iter().any(|(kind, path)| *kind == Change::Extension && path.ends_with("/local.jar")));
    plan.apply(root, &item, &job())?;
    assert!(!jar.exists());
    assert_eq!(fs::read(&disabled)?, b"2");
    assert_eq!(fs::read(game.join("settings.json"))?, b"custom");
    assert_eq!(fs::read(game.join("mods/local.jar"))?, b"personal");
    assert_eq!(fs::read(game.join("saves/world/level.dat"))?, b"progress");
    let updated = Instance::load(item.path.clone())?;
    let rows = packs::managed::scan(root, &updated.target(), &job())?;
    assert!(!mod_layers(root, &updated, &rows, &job())?.context("更新后缺少作者层。")?.contains("shared.jar"));
    let work = Builder::new().tempdir_in(root)?;
    pack(&work.path().join("candidate"), "3")?;
    let later = Plan::compare(root, updated.clone(), work, &job())?;
    assert!(later.changes.iter().any(|(kind, path)| *kind == Change::Extension && path.ends_with("/shared.jar")));
    drop(later);
    // 即使绑定过的辅助索引后来损坏，也不得靠相同字节重新认领个人件并随作者撤包移走它。
    let details = updated.path.join(DETAILS);
    let saved_details = fs::read(&details)?;
    fs::write(&details, b"{}")?;
    assert!(mod_layers(root, &updated, &rows, &job()).is_err());
    let work = Builder::new().tempdir_in(root)?;
    pack(&work.path().join("candidate"), "3")?;
    let damaged = Plan::compare(root, updated.clone(), work, &job())?;
    assert!(damaged.changes.iter().any(|(kind, path)|
        *kind == Change::Extension && path == ".minecraft/mods/shared.jar"));
    assert!(!damaged.omit.contains(".minecraft/mods/shared.jar"));
    assert!(damaged.changes.iter().any(|(kind, path)|
        *kind == Change::Conflict && path == ".minecraft/mods/main.jar.disabled"));
    drop(damaged);
    fs::write(&details, saved_details)?;
    let entries = list(root, &item.id, &job())?;
    assert_eq!(entries.len(), 1);
    restore(root, &updated, &entries[0], &job())?;
    assert_eq!(fs::read(&disabled)?, b"1");
    fs::rename(&disabled, &jar)?;
    let previous = Instance::load(item.path.clone())?;
    assert_eq!(duplicate(root, &previous, "Clone", &job())?, "Clone");
    // 模拟备份损坏。完整性检查必须早于任何目录替换。
    let saved = save(root, &previous, None, &job())?;
    let backup = entry(&saved)?;
    fs::write(saved.join("instance/.minecraft/mods/main.jar"), b"corrupt")?;
    assert!(restore(root, &previous, &backup, &job()).is_err());
    verify(root, &previous)?;
    Ok(())
}

#[cfg(test)]
#[test]
fn history_upgrade_active_mod_with_disabled_candidate() -> Result<()> {
    // 旧包提供启用的 A1，玩家另存的 A2 已停用。两侧 A2 使用同一份真实 JAR，排除压缩时间差异。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let job = || Job::new(&egui::Context::default(), "核对同名停用副本");
    let pack = |dir: &Path, release: &str| -> Result<Instance> {
        let mods = dir.join(".minecraft/mods");
        fs::create_dir_all(&mods)?;
        let item = stage_mmc(dir, "Demo", &component_index("1.21.1", "fabric", "0.16.0")?)?;
        io::write_json(&dir.join("modpack.json"), &json!({
            "source":"modrinth", "project":"Demo", "release":release
        }))?;
        // 第三版彻底撤下这个主 ID，不应再移走玩家选择保留的两个本地文件。
        if release != "3" {
            let mut writer = zip::ZipWriter::new(fs::File::create(mods.join(format!("A-{release}.jar")))?);
            writer.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
            writer.write_all(&serde_json::to_vec(&json!({"id":"example", "version":release}))?)?;
            drop(writer.finish()?);
        }
        record(dir, &job())?;
        Ok(item)
    };
    let item = pack(&root.join("instances/Demo"), "1")?;
    let work = Builder::new().tempdir_in(root)?;
    let next = pack(&work.path().join("candidate"), "2")?;
    let mods = item.game_dir().join("mods");
    let copy = mods.join("A-2.jar.disabled");
    fs::copy(next.game_dir().join("mods/A-2.jar"), &copy)?;
    let mut plan = Plan::compare(root, item.clone(), work, &job())?;
    let index = plan.changes.iter().position(|(kind, path)|
        *kind == Change::Conflict && path.ends_with("/A-1.jar")
    ).context("缺少启用版本的升级选择。")?;
    assert_eq!(plan.replacement(&plan.changes[index].1), Some(".minecraft/mods/A-2.jar"));
    // 保留本地时不能自动移除 A1；采用新版后只应有一份 A2，后续仍能正常启停。
    plan.choose(index, true);
    plan.choose(index, false);
    assert!(!plan.omit.contains(".minecraft/mods/A-1.jar"));
    assert!(!plan.omit.contains(".minecraft/mods/A-2.jar.disabled"));
    assert!(!plan.use_new.contains(".minecraft/mods/A-2.jar"));
    let key = mods::lock_key(".minecraft/mods/A-2.jar.disabled");
    assert!(plan.shared_extras.contains(&key));
    plan.choose(index, true);
    assert!(!plan.shared_extras.contains(&key));
    plan.apply(root, &item, &job())?;
    assert!(mods.join("A-2.jar").is_file() && !copy.exists() && !mods.join("A-1.jar").exists());
    // 用另一实例走保留本地分支，跨过真实的发布与重新加载，不能只检查预览内存中的选择状态。
    let keep = pack(&root.join("instances/Keep"), "1")?;
    let kept = keep.game_dir().join("mods");
    let work = Builder::new().tempdir_in(root)?;
    let next = pack(&work.path().join("candidate"), "2")?;
    fs::copy(next.game_dir().join("mods/A-2.jar"), kept.join("A-2.jar.disabled"))?;
    let mut plan = Plan::compare(root, keep.clone(), work, &job())?;
    let index = plan.changes.iter().position(|(kind, path)|
        *kind == Change::Conflict && path.ends_with("/A-1.jar")
    ).context("缺少保留停用副本的选择。")?;
    plan.choose(index, false);
    plan.apply(root, &keep, &job())?;
    let current = Instance::load(keep.path)?;
    let rows = packs::managed::scan(root, &current.target(), &job())?;
    let authors = mod_layers(root, &current, &rows, &job())?.context("缺少模组归属。")?;
    assert!(!authors.contains("A-2.jar.disabled"));
    let work = Builder::new().tempdir_in(root)?;
    pack(&work.path().join("candidate"), "3")?;
    let withdrawal = Plan::compare(root, current.clone(), work, &job())?;
    assert!(withdrawal.changes.iter().any(|(kind, path)|
        *kind == Change::Extension && path.ends_with("/A-2.jar.disabled")));
    withdrawal.apply(root, &current, &job())?;
    assert!(kept.join("A-1.jar").is_file() && kept.join("A-2.jar.disabled").is_file());
    assert!(!kept.join("A-2.jar").exists());
    Ok(())
}

#[cfg(test)]
#[test]
fn history_upgrade_renamed_mod_and_curse_sources() -> Result<()> {
    // 用不同的真实 JAR 文件名和相同的 Fabric 主 ID 验证配对，不依赖线上目录或模拟扫描结果。
    let jar = |id: &str, version: &str| -> Result<Vec<u8>> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
        writer.write_all(&serde_json::to_vec(&json!({"id":id, "version":version}))?)?;
        Ok(writer.finish()?.into_inner())
    };
    let row = |name: &str, id: u64, bytes: &[u8]| {
        json!({"file":name, "fileId":id, "sha1":hex::encode(sha1::Sha1::digest(bytes))})
    };
    let pack = |dir: &Path, release: &str| -> Result<Instance> {
        fs::create_dir_all(dir.join(".minecraft/mods"))?;
        let item = stage_mmc(dir, "Demo", &component_index("1.21.1", "fabric", "0.16.0")?)?;
        io::write_json(&dir.join("modpack.json"), &json!({
            "source":"curseforge", "project":"42", "release":release
        }))?;
        Ok(item)
    };
    let local = jar("example", "1")?;
    let remote = jar("example", "2")?;
    let old_lib = jar("library", "1")?;
    let new_lib = jar("library", "2")?;
    let job = || Job::new(&egui::Context::default(), "核对整合包升级");
    for (take_pack, tracked) in [(false, true), (true, true), (true, false)] {
        // 先记录作者原件，再禁用包内前置并自行安装两个模组，模拟真实的本地差异。
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let item = pack(&root.join("instances/Demo"), "1")?;
        let mods = item.game_dir().join("mods");
        fs::write(mods.join("old-lib.jar"), &old_lib)?;
        fs::write(mods.join("removed.jar"), b"removed")?;
        record(&item.path, &job())?;
        fs::rename(mods.join("old-lib.jar"), mods.join("old-lib.jar.disabled"))?;
        fs::write(mods.join("mine.jar"), &local)?;
        fs::write(mods.join("personal.jar"), b"personal")?;
        let personal = row("personal.jar", 31, b"personal");
        io::write_json(&item.path.join(curseforge::FILE), &json!({
            "1":row("mine.jar", 11, &local), "2":row("old-lib.jar", 21, &old_lib),
            "3":personal, "4":row("removed.jar", 41, b"removed")
        }))?;
        let preview = || -> Result<Plan> {
            let work = Builder::new().tempdir_in(root)?;
            let next = pack(&work.path().join("candidate"), "2")?;
            fs::write(next.game_dir().join("mods/renamed.jar"), &remote)?;
            fs::write(next.game_dir().join("mods/new-lib.jar"), &new_lib)?;
            if tracked {
                io::write_json(&next.path.join(curseforge::FILE), &json!({
                    "1":row("renamed.jar", 12, &remote), "2":row("new-lib.jar", 22, &new_lib)
                }))?;
            }
            record(&next.path, &job())?;
            Plan::compare(root, item.clone(), work, &job())
        };
        // 锁定时没有手动覆盖入口，解锁后同一行可来回切换，不能把新版再列为独立新增。
        let locks = item.path.join("mod-locks.json");
        io::write_json(&locks, &json!({"mine.jar":hex::encode(sha1::Sha1::digest(&local))}))?;
        let locked = preview()?;
        assert!(locked.blocked && locked.changes.iter().enumerate().any(|(index, (kind, path))|
            *kind == Change::Locked && path.ends_with("/mine.jar") && locked.choice(index).is_none()
        ));
        io::write_json(&locks, &json!({}))?;
        let mut plan = preview()?;
        assert!(plan.blocked && !plan.changes.iter().any(|(_, path)| path.ends_with("/renamed.jar")));
        let index = plan.changes.iter().position(|(kind, path)|
            *kind == Change::Conflict && path.ends_with("/mine.jar")
        ).context("没有找到改名冲突。")?;
        plan.choose(index, !take_pack);
        plan.choose(index, take_pack);
        plan.apply(root, &item, &job())?;
        // 验证最终文件和项目号一一对应：不继承已移除的旧记录，也不给未跟踪的新版捏造来源。
        assert_eq!(mods.join("mine.jar").exists(), !take_pack);
        assert_eq!(mods.join("renamed.jar").exists(), take_pack);
        assert_eq!(fs::read(mods.join("new-lib.jar.disabled"))?, new_lib);
        assert!(!mods.join("old-lib.jar.disabled").exists());
        let records = io::read_json(&item.path.join(curseforge::FILE))?;
        assert_eq!(records["3"], personal);
        assert!(records.get("4").is_none());
        if tracked {
            assert_eq!(records["1"], if take_pack { row("renamed.jar", 12, &remote) } else { row("mine.jar", 11, &local) });
            assert_eq!(records["2"]["file"], "new-lib.jar");
            assert_eq!(records["2"]["fileId"], 22);
            assert_eq!(records["2"]["disabled"], true);
        } else {
            assert!(records.get("1").is_none() && records.get("2").is_none());
        }
    }
    Ok(())
}
