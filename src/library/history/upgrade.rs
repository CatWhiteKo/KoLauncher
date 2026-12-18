//! 基于安装时清单、当前目录与新发行版三份内容生成差异。只有实际扫描的路径才能用于复制。
use super::*;
use std::collections::BTreeSet;
use tempfile::TempDir;
const BASE: &str = "pack-files.json";

pub(crate) fn record(stage: &Path, job: &Job) -> Result<()> {
    job.progress("记录整合包原始文件", 0, 0);
    let mut files = scan(stage, None, job)?;
    files.retain(|name, digest| name.starts_with(".minecraft/") && !digest.is_empty());
    let bytes = serde_json::to_vec(&files)?;
    ensure!(bytes.len() as u64 <= MAX_INDEX, "整合包文件索引过大。");
    io::write_atomic(&stage.join(BASE), &bytes)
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

/// 只改临时包的启停后缀，保留作者原始清单。每次比较重新把旧清单映射到实际文件名。
fn disabled_mods(
    item: &Instance,
    next: &Instance,
    before: &Tree,
    base: &mut Tree,
    incoming: &mut Tree,
    job: &Job,
) -> Result<()> {
    let is_mod = |p: &str| p.starts_with(".minecraft/mods/") && p.ends_with(".jar");
    let mut rename = Vec::new();
    let mut unknown = Vec::new();
    for path in before.keys().filter(|p| p.ends_with(".jar.disabled")) {
        job.check()?;
        let active = path.trim_end_matches(".disabled");
        // 本地自行禁用的模组也可能首次进入新版包，同名时按禁用路径比较内容。
        if !is_mod(active) || (!base.contains_key(active) && !incoming.contains_key(active)) {
            continue;
        }
        ensure!(
            !before.contains_key(active),
            "本地同时存在启用和禁用文件，请先处理 {active}。"
        );
        if let Some(hash) = base.remove(active) {
            base.insert(path.clone(), hash);
        }
        if incoming.contains_key(active) {
            rename.push(active.to_owned());
        } else if !incoming.contains_key(path) {
            unknown.push(path);
        }
    }
    // 同名文件直接映射。改名时只有新旧声明唯一对应才保留禁用状态。
    if !unknown.is_empty() {
        let mut candidates = BTreeMap::<String, Vec<&String>>::new();
        for path in incoming
            .keys()
            .filter(|p| is_mod(p) && !before.contains_key(*p))
        {
            job.check()?;
            for id in
                packs::managed::mod_ids(&game::checked_path(&next.path, path, false)?, &next.loader)
            {
                candidates.entry(id).or_default().push(path);
            }
        }
        for old in unknown {
            job.check()?;
            let ids =
                packs::managed::mod_ids(&game::checked_path(&item.path, old, false)?, &item.loader);
            let matches = ids
                .iter()
                .filter_map(|id| candidates.get(id))
                .flatten()
                .copied()
                .collect::<BTreeSet<_>>();
            ensure!(
                matches.len() <= 1,
                "存在多份提供同一 ID 的新版模组，无法确认 {old} 的禁用状态。"
            );
            if let Some(path) = matches.first() {
                rename.push((*path).clone());
            }
        }
    }
    for path in rename {
        let disabled = format!("{path}.disabled");
        ensure!(
            !incoming.contains_key(&disabled),
            "候选整合包存在同名启用和禁用文件。"
        );
        let from = game::checked_path(&next.path, &path, false)?;
        let to = game::checked_path(&next.path, &disabled, false)?;
        packs::managed::move_new(&from, &to)?;
        let hash = incoming.remove(&path).context("候选模组已改变。")?;
        incoming.insert(disabled, hash);
    }
    Ok(())
}

impl Plan {
    /// None 表示不可编辑；可选行中的未决冲突必须由玩家指定取舍。
    pub(crate) fn choice(&self, index: usize) -> Option<Option<bool>> {
        self.choices.get(&index).copied()
    }
    pub(crate) fn choose(&mut self, index: usize, remote: bool) {
        let Some(state) = self.choices.get_mut(&index) else {
            return;
        };
        *state = Some(remote);
        let (kind, path) = &mut self.changes[index];
        self.use_new.remove(path);
        self.omit.remove(path);
        *kind = if !remote {
            Change::Keep
        } else if self.incoming.contains_key(path) {
            self.use_new.insert(path.clone());
            Change::Update
        } else {
            self.omit.insert(path.clone());
            Change::Remove
        };
        self.blocked = self
            .changes
            .iter()
            .any(|(c, _)| matches!(c, Change::Conflict | Change::Locked));
    }

    pub(crate) fn compare(
        root: &Path,
        item: Instance,
        workspace: TempDir,
        job: &Job,
    ) -> Result<Self> {
        verify(root, &item)?;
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
        let mut base: Tree = serde_json::from_slice(
            &io::read_limited(&baseline, MAX_INDEX)
                .context("未找到原始文件清单，无法安全更新。请安装为新实例。")?,
        )?;
        job.progress("比较当前实例与整合包", 0, 0);
        let before = scan(&item.path, None, job)?;
        let mut incoming = scan(&stage, None, job)?;
        disabled_mods(&item, &next, &before, &mut base, &mut incoming, job)?;
        let pins: BTreeSet<_> = packs::managed::locked_files(&item.path)?
            .into_iter()
            .map(|file| {
                packs::local_file_key(&format!(
                    ".minecraft/mods/{}",
                    file.trim_end_matches(".disabled")
                ))
            })
            .collect();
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
            // 候选包有自己的临时身份，合并只保留本地身份，差异页不展示内部标识变化。
            if local == remote || path == crate::library::identity::FILE {
                continue;
            }
            // 新版组件由平台清单指定。运行时记录必须同时失效，下次启动按新组件重新准备。
            let change = if matches!(
                path.as_str(),
                "modpack.json" | "mmc-pack.json" | BASE | "version.json" | "loader.json"
            ) {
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
            } else if original.is_none() && remote.is_none() {
                // 只存在于玩家目录的文件原样复制，不让未变动的本地锁阻止其他内容升级。
                continue;
            } else if pins.contains(&packs::local_file_key(path.trim_end_matches(".disabled"))) {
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
            match change {
                Change::Add | Change::Update => {
                    plan.use_new.insert(path.clone());
                }
                Change::Remove => {
                    plan.omit.insert(path.clone());
                }
                Change::Locked | Change::Conflict => plan.blocked = true,
                Change::Keep => {}
            }
            plan.changes.push((change, path));
        }
        plan.changes
            .sort_by_key(|(kind, _)| !matches!(kind, Change::Locked | Change::Conflict));
        // 只放行普通文件的分歧。存档、目录冲突及锁定文件从不进入手动覆盖分支。
        for (i, (change, path)) in plan.changes.iter().enumerate() {
            let valid = plan
                .before
                .get(path)
                .into_iter()
                .chain(plan.incoming.get(path))
                .all(|v| !v.is_empty());
            if valid && *change == Change::Conflict && path.starts_with(".minecraft/mods/") {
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
        let mut bytes = 0u64;
        for (key, digest) in &expected {
            job.check()?;
            if !digest.is_empty() {
                let base = if self.use_new.contains(key) {
                    &source
                } else {
                    &item.path
                };
                bytes = bytes
                    .saturating_add(fs::metadata(game::checked_path(base, key, false)?)?.len());
            }
        }
        io::space::require(&stage, bytes)?;
        for (i, (key, digest)) in expected.iter().enumerate() {
            job.check()?;
            let target = game::checked_path(&stage, key, digest.is_empty())?;
            if digest.is_empty() {
                fs::create_dir(target)?;
                continue;
            }
            let base = if self.use_new.contains(key) {
                &source
            } else {
                &item.path
            };
            let file = game::checked_path(base, key, false)?;
            ensure!(
                stream(&file, Some(&target), job)? == *digest,
                "文件已变化，{}。",
                key
            );
            if i % 64 == 0 {
                job.progress("准备更新实例", i, expected.len());
            }
        }
        ensure!(
            scan(&stage, None, job)? == expected,
            "更新暂存目录校验失败。"
        );
        ensure!(
            scan(&item.path, None, job)? == self.before,
            "比较后实例文件已变化，请重新比较。"
        );
        replace(root, item, &stage, self.before, "整合包更新前", job)
    }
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
    preview()?.apply(root, &item, &job())?;
    assert!(!jar.exists());
    assert_eq!(fs::read(&disabled)?, b"2");
    assert_eq!(fs::read(game.join("settings.json"))?, b"custom");
    assert_eq!(fs::read(game.join("mods/local.jar"))?, b"personal");
    assert_eq!(fs::read(game.join("saves/world/level.dat"))?, b"progress");
    let updated = Instance::load(item.path.clone())?;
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
