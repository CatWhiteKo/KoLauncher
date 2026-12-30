//! 选择性同步事务。先验证并暂存所选内容，再保存可由实例历史恢复的完整快照。
use super::*;
use crate::settings::publication::Publication;

fn conflict() -> &'static str {
    t(
        "文件、锁或实例已改变，请重新对比。",
        "Files, locks or instances changed. Compare again.",
    )
}

struct Change {
    source: String,
    relative: String,
    staged: PathBuf,
    original: Option<(Stamp, [u8; 32])>,
    incoming: Stamp,
    digest: [u8; 32],
    source_stamp: Stamp,
}

fn verify(path: &Path, stamp: Stamp, digest: [u8; 32], job: &Job) -> Result<()> {
    ensure!(
        scan::stream(path, stamp, std::io::sink(), job)? == digest,
        "{}",
        conflict()
    );
    Ok(())
}

impl Change {
    fn prepare(plan: &Plan, row: &Row, staged: PathBuf, job: &Job) -> Result<Self> {
        let (source, target) = plan.sides(row);
        let source = source.context(conflict())?;
        // 不能把界面的勾选当作写入权限。重新从内部条目推导方向、后缀和受保护状态。
        ensure!(
            row.action.allowed() && plan.classify(source, target) == row.action,
            "{}",
            conflict()
        );
        let relative = source.destination();
        let path = game::checked_path(&plan.source.item.game_dir(), &source.path, false)?;
        let dest = game::checked_path(&plan.target.item.game_dir(), &relative, false)?;
        let source_stamp = source.stamp.context(conflict())?;
        let mut output = File::create_new(&staged)?;
        ensure!(
            scan::stream(&path, source_stamp, &mut output, job)? == source.digest,
            "{}",
            conflict()
        );
        let original = if let Some(previous) = target {
            let stamp = previous.stamp.context(conflict())?;
            verify(&dest, stamp, previous.digest, job)?;
            // 覆盖配置时沿用目标原有访问权限，不把源实例较宽的权限带过来。
            output.set_permissions(packs::open_local(&dest)?.metadata()?.permissions())?;
            Some((stamp, previous.digest))
        } else {
            ensure!(!saves::exists(&dest, false)?, "{}", conflict());
            None
        };
        output.sync_all()?;
        drop(output);
        let incoming = Stamp::read(&packs::open_local(&staged)?)?;
        Ok(Self {
            source: source.path.clone(),
            relative,
            staged,
            original,
            incoming,
            digest: source.digest,
            source_stamp,
        })
    }

    fn verify_backup(&self, archive: &Path, plan: &Plan, job: &Job) -> Result<()> {
        let old = game::checked_path(archive, &self.relative, false)?;
        if let Some((stamp, digest)) = self.original {
            // 快照内是新复制的独立文件，物理编号会变。只接受与原件长度、完整摘要都相同的备份。
            let saved = Stamp::read(&packs::open_local(&old)?)?;
            ensure!(saved.bytes == stamp.bytes, "{}", conflict());
            verify(&old, saved, digest, job)?;
        } else {
            ensure!(!saves::exists(&old, false)?, "{}", conflict());
        }
        // 备份大型世界可能耗时较长。再次核实来源、暂存件和目标原件，再进入短提交段。
        let source = game::checked_path(&plan.source.item.game_dir(), &self.source, false)?;
        verify(&source, self.source_stamp, self.digest, job)?;
        verify(&self.staged, self.incoming, self.digest, job)?;
        let dest = game::checked_path(&plan.target.item.game_dir(), &self.relative, false)?;
        if let Some((stamp, digest)) = self.original {
            verify(&dest, stamp, digest, job)?;
        } else {
            ensure!(!saves::exists(&dest, false)?, "{}", conflict());
        }
        Ok(())
    }
}

#[derive(Default)]
struct Journal<'a> {
    // 每个目标只登记一次，同时保留预览时的文件身份和系统实际移出的原件位置。
    files: Vec<(&'a Change, Publication)>,
    // Windows 上保持所有已确认的父目录打开；其他系统在每次发布前再按路径核对编号。
    parents: BTreeMap<String, File>,
}

impl<'a> Journal<'a> {
    fn destination(&mut self, side: &mut Side, relative: &str) -> Result<PathBuf> {
        let game = side.item.game_dir();
        for (end, _) in relative.match_indices('/') {
            let parent = &relative[..end];
            let path = game::checked_path(&game, parent, true)?;
            if let Some(identity) = side.directories.get(parent) {
                let (handle, current) = identify_directory(&path)?;
                ensure!(*identity == current, "{}", conflict());
                self.parents.entry(parent.to_owned()).or_insert(handle);
            } else {
                // 缺失目录一层一层独占新建。外部抢占即失败，绝不递归进入新出现的目录或联接。
                let key = packs::local_file_key(parent);
                ensure!(!side.names.contains_key(&key), "{}", conflict());
                fs::create_dir(&path)?;
                let (handle, identity) = identify_directory(&path)?;
                side.directories.insert(parent.to_owned(), identity);
                side.names.insert(key, parent.to_owned());
                self.parents.insert(parent.to_owned(), handle);
            }
        }
        game::checked_path(&game, relative, false)
    }

    fn publish(
        &mut self,
        side: &mut Side,
        changes: &'a [Change],
        root: &Path,
        job: &Job,
    ) -> Result<()> {
        for (index, change) in changes.iter().enumerate() {
            job.progress(
                t("发布所选文件", "Publishing selected files"),
                index,
                changes.len(),
            );
            ensure!(
                identify_directory(&side.item.game_dir())?.1 == side.game,
                "{}",
                conflict()
            );
            let dest = self.destination(side, &change.relative)?;
            ensure!(
                Stamp::read(&packs::open_local(&change.staged)?)? == change.incoming,
                "{}",
                conflict()
            );
            if let Some((stamp, _)) = change.original {
                ensure!(
                    Stamp::read(&packs::open_local(&dest)?)? == stamp,
                    "{}",
                    conflict()
                );
            }

            // 替换时先交换再复核原件。即使大文件需要较久才能验完，也不会让游戏路径暂时消失。
            let mut file = Publication::new(&dest, &change.staged);
            let result = file.apply(change.original.is_some());
            if result.is_ok() || file.original().is_some() {
                // 先记录再检查返回值，不能遗漏系统仅移出原件的异常状态。
                self.files.push((change, file));
            }
            result?;
            let (_, published) = self.files.last().context(conflict())?;
            if let Some((stamp, digest)) = change.original {
                verify(
                    published.original().context(conflict())?,
                    stamp,
                    digest,
                    job,
                )?;
            }
            ensure!(
                Stamp::read(&packs::open_local(&dest)?)? == change.incoming,
                "{}",
                conflict()
            );
            side.names.insert(
                packs::local_file_key(&change.relative),
                change.relative.clone(),
            );
        }
        // 最后一次比较目录占位和启用策略，捕捉批量发布期间新增的别名、启用文件或锁。
        scan::recheck(root, side, false, job)?;
        for (change, file) in &self.files {
            ensure!(
                Stamp::read(&packs::open_local(file.target())?)? == change.incoming,
                "{}",
                conflict()
            );
            if let Some((stamp, _)) = change.original {
                let path = file.original().context(conflict())?;
                ensure!(
                    Stamp::read(&packs::open_local(path)?)? == stamp,
                    "{}",
                    conflict()
                );
            }
        }
        Ok(())
    }

    fn restore(&self, root: &Path, side: &Side, job: &Job) -> Result<()> {
        ensure!(
            scan::guard(root, &side.item)?.2 == side.game,
            "{}",
            conflict()
        );
        let mut failure = None;
        for (change, file) in self.files.iter().rev() {
            // 仅回收本轮发布且内容未变的文件；某一项被外部占用也继续回退其他项。
            let restore = || -> Result<()> {
                for (end, _) in change.relative.match_indices('/') {
                    let parent = &change.relative[..end];
                    let dir = game::checked_path(&side.item.game_dir(), parent, true)?;
                    ensure!(
                        side.directories.get(parent) == Some(&identify_directory(&dir)?.1),
                        "{}",
                        conflict()
                    );
                }
                ensure!(
                    game::checked_path(&side.item.game_dir(), &change.relative, false)?
                        == file.target(),
                    "{}",
                    conflict()
                );
                file.restore(
                    |path| {
                        let (stamp, digest) = change.original.context(conflict())?;
                        verify(path, stamp, digest, job)
                    },
                    |path| verify(path, change.incoming, change.digest, job),
                )
            };
            if let Err(error) = restore() {
                failure = Some(error);
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(())
    }
}

pub(super) fn execute(
    root: &Path,
    mut plan: Plan,
    selected: BTreeSet<usize>,
    job: &Job,
) -> Result<Outcome> {
    ensure!(
        !selected.is_empty()
            && selected.len() <= MAX_CHANGES
            && plan.source.item.uuid != plan.target.item.uuid
            && plan.source.game != plan.target.game,
        "{}",
        conflict()
    );
    let _root = identify_directory(root)?;
    let _source = scan::guard(root, &plan.source.item)?;
    let _target = scan::guard(root, &plan.target.item)?;
    ensure!(
        _source.2 == plan.source.game && _target.2 == plan.target.game,
        "{}",
        conflict()
    );
    let mut bytes = 0u64;
    let mut kinds = BTreeSet::new();
    let mut destinations = BTreeSet::new();
    for index in &selected {
        let row = plan.rows.get(*index).context(conflict())?;
        let entry = plan.sides(row).0.context(conflict())?;
        ensure!(
            row.action.allowed()
                && destinations.insert(packs::local_file_key(&entry.destination())),
            "{}",
            conflict()
        );
        bytes = bytes.checked_add(entry.bytes).context(conflict())?;
        kinds.insert(entry.kind);
    }
    let mods = kinds.contains(&Kind::Mod);

    // 同卷独占暂存区不在游戏或实例目录下，备份不会混入临时副本，跨卷来源也能安全发布。
    let parent = library::folders::parent(root, &plan.target.item.path)?;
    io::space::require(parent, bytes)?;
    let stage = tempfile::Builder::new()
        .prefix(".ko-compare-")
        .tempdir_in(parent)?;
    let _stage = identify_directory(stage.path())?;
    let mut changes = Vec::with_capacity(selected.len());
    for (number, index) in selected.iter().enumerate() {
        job.check()?;
        job.progress(
            t("复核并暂存所选文件", "Checking and staging files"),
            number,
            selected.len(),
        );
        let path = stage.path().join(format!("next-{number}"));
        changes.push(Change::prepare(&plan, &plan.rows[*index], path, job)?);
    }
    // 锁或启停发生变化时在创建备份之前拒绝，避免生成用户并未实际使用的多余历史。
    scan::recheck(root, &plan.source, false, job)?;
    scan::recheck(root, &plan.target, mods, job)?;

    // 快照使用独立提交许可，主任务在快照发布后仍然可取消。复用实例历史的校验、空间和保留策略。
    let backup_job = job.batch_item(1, 2, t("备份目标实例", "Backing up target"));
    let saved = library::history::save(root, &plan.target.item, None, &backup_job)?;
    job.check()?;
    let _snapshot = identify_directory(&saved)?;
    let receipt = library::history::entry(&saved)?;
    ensure!(
        receipt.uuid.as_ref() == Some(&plan.target.item.uuid),
        "{}",
        conflict()
    );
    let payload = game::checked_path(&saved, "instance", true)?;
    let _payload = identify_directory(&payload)?;
    let game = plan.target.item.game_dir();
    let archive = payload.join(game.strip_prefix(&plan.target.item.path)?);
    let _archive = identify_directory(&archive)?;
    for (index, change) in changes.iter().enumerate() {
        job.progress(
            t("核对备份与原件", "Verifying backup and originals"),
            index,
            changes.len(),
        );
        change.verify_backup(&archive, &plan, job)?;
    }
    scan::recheck(root, &plan.source, false, job)?;
    scan::recheck(root, &plan.target, mods, job)?;

    // commit 与用户取消互斥。不可打断区只发布已审核的文件，不替换实例目录、UUID、选项或安装记录。
    let _policies = plan.target.policy.hold(&plan.target.item, &kinds)?;
    job.commit()?;
    let mut journal = Journal::default();
    if let Err(error) = journal.publish(&mut plan.target, &changes, root, job) {
        if let Err(rollback) = journal.restore(root, &plan.target, job) {
            // 外部写入阻碍回退时，绝不让临时目录析构带走旧件；保留恢复位置和完整实例快照。
            let recovery = stage.keep();
            return Err(error).context(format!(
                "{} {} · {rollback:#}",
                t(
                    "回退受阻，请从实例历史恢复。原件保留在",
                    "Rollback blocked. Restore from history. Originals kept at"
                ),
                recovery.display()
            ));
        }
        return Err(error).context(t(
            "同步未完成，已撤回本次文件更改。",
            "Sync failed. File changes rolled back.",
        ));
    }
    // 回执带上提交时的身份，不从可能已经切换过的下拉框重新获取；按类型精确刷新缓存。
    let changed = kinds
        .into_iter()
        .filter_map(|kind| match kind {
            Kind::Mod => Some(packs::Kind::Mod),
            Kind::Resource => Some(packs::Kind::Resource),
            Kind::Shader => Some(packs::Kind::Shader),
            Kind::Config => None,
        })
        .collect();
    Ok(Outcome::Synced {
        count: changes.len(),
        created: receipt.created,
        target: plan.target.item,
        changed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // 仅在临时库中生成两个没有账号、网络依赖或运行时的 MMC 实例。
    fn pair(root: &Path) -> Result<(Instance, Instance)> {
        let index = library::component_index("1.21.1", "fabric", "0.16.0")?;
        let make = |name: &str| -> Result<Instance> {
            let path = root.join("instances").join(name);
            fs::create_dir_all(path.join(".minecraft/config"))?;
            fs::create_dir_all(path.join(".minecraft/mods"))?;
            library::stage_mmc(&path, name, &index)
        };
        Ok((make("left")?, make("right")?))
    }

    fn job() -> Job {
        Job::new(&Context::default(), "实例对比")
    }

    fn jar(item: &Instance, file: &str, id: &str, version: &str) -> Result<()> {
        // 真实声明与文件名有意不同，确保按主 ID 配对，而不是删掉版本数字后猜测。
        let path = item.game_dir().join("mods").join(file);
        let mut writer = zip::ZipWriter::new(File::create_new(path)?);
        writer.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
        writer.write_all(&serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1, "id": id, "name": id, "version": version
        }))?)?;
        writer.finish()?;
        Ok(())
    }

    #[test]
    fn comparison_pairs_mod_ids_and_reserves_active_files() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let (source, target) = pair(root)?;
        jar(&source, "next.jar", "same", "2.0")?;
        jar(&target, "local.jar", "same", "1.0")?;
        jar(&source, "locked.jar", "pinned", "1.0")?;
        io::write_json(
            &target.path.join("mod-locks.json"),
            &serde_json::json!({"LOCKED.jar": "a".repeat(40)}),
        )?;
        // 即使包文件暂时缺失，已有选项引用仍然不能让同步悄悄启用新包。
        for (folder, name, member, body) in [
            (
                "resourcepacks",
                "Pack.zip",
                "pack.mcmeta",
                r#"{"pack":{"pack_format":34}}"#,
            ),
            (
                "shaderpacks",
                "云.zip",
                "shaders/test.fsh",
                "void main() {}",
            ),
        ] {
            let directory = source.game_dir().join(folder);
            fs::create_dir(&directory)?;
            let mut writer = zip::ZipWriter::new(File::create_new(directory.join(name))?);
            writer.start_file(member, zip::write::SimpleFileOptions::default())?;
            writer.write_all(body.as_bytes())?;
            writer.finish()?;
        }
        fs::write(
            target.game_dir().join("options.txt"),
            r#"resourcePacks:["file/Pack.zip"]"#,
        )?;
        fs::write(
            target.game_dir().join("config/iris.properties"),
            r"shaderPack=\u4e91.zip",
        )?;
        let plan = Plan::compare(root, source, target, &job())?;
        assert_eq!(
            plan.rows
                .iter()
                .filter(|row| row.action == Action::Active)
                .count(),
            3
        );
        let active = plan
            .rows
            .iter()
            .find(|row| row.action == Action::Active && row.right.is_some())
            .context("未识别已启用的目标模组")?;
        let (next, previous) = plan.sides(active);
        let next = next.unwrap();
        let previous = previous.unwrap();
        assert_eq!((&*next.version, &*previous.version), ("2.0", "1.0"));
        assert_ne!(next.digest, previous.digest);
        assert!(plan.rows.iter().any(|row| row.action == Action::Locked));
        assert!(plan.target.policy.active(Kind::Resource, "pack.zip"));
        assert!(plan.target.policy.active(Kind::Shader, "云.zip"));
        assert!(plan.rows.iter().all(|row| !row.action.allowed()));
        Ok(())
    }

    #[test]
    fn selected_sync_rechecks_conflicts_and_keeps_restorable_identity() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let (source, target) = pair(root)?;
        let game = target.game_dir();
        let config = game.join("config/demo.toml");
        fs::write(&config, "level = 1")?;
        fs::write(source.game_dir().join("config/demo.toml"), "level = 2")?;
        fs::write(source.game_dir().join("config/skip.json"), "{}")?;
        fs::write(game.join("config/mine.json"), "{}")?;
        jar(&source, "new.jar", "added", "2.0")?;
        let preview = || Plan::compare(root, source.clone(), target.clone(), &job());
        let picks = |plan: &Plan| {
            plan.rows
                .iter()
                .enumerate()
                .filter_map(|(index, row)| {
                    (row.action.allowed() && !row.search.contains("skip.json")).then_some(index)
                })
                .collect::<BTreeSet<_>>()
        };

        // 同长的外部编辑也要拒绝；预览后新增的版本锁同样不能被旧授权绕过。
        let stale = preview()?;
        let selected = picks(&stale);
        assert_eq!(selected.len(), 2);
        fs::write(&config, "level = 3")?;
        assert!(execute(root, stale, selected, &job()).is_err());
        let stale = preview()?;
        let selected = picks(&stale);
        let locks = target.path.join("mod-locks.json");
        io::write_json(&locks, &serde_json::json!({"new.jar": "b".repeat(40)}))?;
        assert!(execute(root, stale, selected, &job()).is_err());
        assert!(!game.join("mods/new.jar.disabled").exists());
        assert_eq!(fs::read_to_string(&config)?, "level = 3");

        // 完整提交只改变勾选项。快照按原 UUID 可恢复；目标自有文件和启用状态均不受新增件影响。
        io::write_json(&locks, &serde_json::json!({}))?;
        let plan = preview()?;
        let selected = picks(&plan);
        assert!(matches!(
            execute(root, plan, selected, &job())?,
            Outcome::Synced { count: 2, .. }
        ));
        assert!(target.read_target(root)? == target);
        assert_eq!(fs::read_to_string(&config)?, "level = 2");
        assert!(
            game.join("mods/new.jar.disabled").is_file() && !game.join("mods/new.jar").exists()
        );
        assert!(!game.join("config/skip.json").exists() && game.join("config/mine.json").is_file());
        let snapshots = library::history::list(root, &target.id, &job())?;
        assert_eq!(snapshots.len(), 1);
        library::history::restore(root, &target, &snapshots[0], &job())?;
        assert_eq!(Instance::load(target.path.clone())?.uuid, target.uuid);
        assert_eq!(fs::read_to_string(config)?, "level = 3");
        assert!(!game.join("mods/new.jar.disabled").exists());
        Ok(())
    }

    #[test]
    fn selected_sync_rollback_does_not_claim_external_files() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let (source, target) = pair(root)?;
        let game = target.game_dir();
        fs::write(
            source.game_dir().join("config/first.json"),
            r#"{"value":1}"#,
        )?;
        fs::write(game.join("config/first.json"), r#"{"value":0}"#)?;
        fs::write(source.game_dir().join("config/second.json"), "{}")?;
        let mut plan = Plan::compare(root, source, target, &job())?;
        let stage = tempfile::tempdir_in(root)?;
        let mut changes = Vec::new();
        for action in [Action::Replace, Action::Add] {
            let row = plan
                .rows
                .iter()
                .find(|row| row.action == action)
                .context("未找到测试变更")?;
            changes.push(Change::prepare(
                &plan,
                row,
                stage.path().join(changes.len().to_string()),
                &job(),
            )?);
        }
        // 第一项已替换后，第二项遇到其他程序抢占的目标。反向日志只能撤回第一项的交换。
        fs::write(game.join("config/second.json"), "external")?;
        let mut journal = Journal::default();
        assert!(
            journal
                .publish(&mut plan.target, &changes, root, &job())
                .is_err()
        );
        assert_eq!(journal.files.len(), 1);
        journal.restore(root, &plan.target, &job())?;
        assert_eq!(
            fs::read_to_string(game.join("config/first.json"))?,
            r#"{"value":0}"#
        );
        assert_eq!(
            fs::read_to_string(game.join("config/second.json"))?,
            "external"
        );
        Ok(())
    }
}
