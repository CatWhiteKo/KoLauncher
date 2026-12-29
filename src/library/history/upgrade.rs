//! 基于安装时清单、当前目录与新发行版三份内容生成差异。只有实际扫描的路径才能用于复制。
use super::*;
use std::collections::BTreeSet;
use tempfile::TempDir;
mod curseforge;
mod mods;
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
        self.choices.get(&index).copied()
    }
    pub(crate) fn choose(&mut self, index: usize, remote: bool) {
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
            if remote {
                self.omit.insert(copy.clone());
            } else {
                self.omit.remove(copy);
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
            // 候选包有自己的临时身份，合并只保留本地身份，差异页不展示内部标识变化。
            if local == remote || path == crate::library::identity::FILE || paired.contains(&path)
                || (merge_curse && path == curseforge::FILE)
            {
                continue;
            }
            // 即使旧文件不在原始包内，同 ID 的新文件也不能越过锁或与玩家的副本并存。
            let change = if let Some(target) = plan.replacements.get(&path) {
                // 启用旧件或待复用的停用件任一被锁，都不能通过选择整合包绕开锁定。
                if pins.contains(&mods::lock_key(&path)) || pins.contains(&mods::lock_key(target)) {
                    Change::Locked
                } else {
                    Change::Conflict
                }
            } else if matches!(
                path.as_str(),
                "modpack.json" | "mmc-pack.json" | BASE | "version.json" | "loader.json"
            ) {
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
        // 只有在两侧文件完成取舍、复制并验过摘要后，才根据实际落盘内容重建来源表。
        // 更新后的表也纳入下方整树复查，失败时不会替换原实例。
        if self.merge_curse {
            curseforge::merge(&self, &source, &stage, &mut expected, job)?;
        }
        ensure!(
            scan(&stage, None, job)? == expected,
            "更新暂存目录校验失败。"
        );
        ensure!(
            scan(&item.path, None, job)? == self.before,
            "比较后实例文件已变化，请重新比较。"
        );
        // 只有存档整树逐项相同的受管更新才能延续时间线，普通恢复、另建实例不经过此入口。
        let subtree = ".minecraft/saves/";
        let saves = |path: &str| path.get(..subtree.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(subtree));
        ensure!(
            self.before.iter().filter(|(path, _)| saves(path))
                .eq(expected.iter().filter(|(path, _)| saves(path))),
            "整合包更新不能替换现有存档。"
        );
        crate::settings::saves::continuity::upgrade(&item.game_dir(), &stage.join(item.game_folder), job)?;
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
        let mut writer = zip::ZipWriter::new(fs::File::create(mods.join(format!("A-{release}.jar")))?);
        writer.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
        writer.write_all(&serde_json::to_vec(&json!({"id":"example", "version":release}))?)?;
        drop(writer.finish()?);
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
    plan.choose(index, true);
    plan.apply(root, &item, &job())?;
    assert!(mods.join("A-2.jar").is_file() && !copy.exists() && !mods.join("A-1.jar").exists());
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
