//! 三种自动快照均由用户主动开启。沿用配置事务，写入失败不更新运行中的开关。
use super::*;

#[derive(Clone, Copy)]
pub(crate) enum Trigger {
    Change,
    Update,
    Exit,
}
impl Trigger {
    fn key(self) -> &'static str {
        match self {
            Self::Change => "backupBeforeChange",
            Self::Update => "backupBeforeUpdates",
            Self::Exit => "backupAfterExit",
        }
    }
}

#[test]
fn automatic_snapshots_in_empty_library() -> Result<()> {
    // 启用一个开关，验证重启时不会误开其他自动备份，并模拟原实例被移出实例库。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let dir = root.join("instances/demo");
    fs::create_dir_all(dir.join(".minecraft"))?;
    let original = stage_mmc(&dir, "demo", &component_index("1.21.1", "", "")?)?;
    let mut lib = Library::open(root.to_owned())?;
    lib.set_backup(Trigger::Change, true)?;
    let job = Job::new(&egui::Context::default(), "检查自动快照");
    history::save_reason(root, &original, "切换版本前", &job)?;
    assert!(job.can_cancel());
    drop(lib);
    fs::rename(dir, root.join("moved"))?;
    let mut lib = Library::open(root.to_owned())?;
    assert!(lib.instances.is_empty() && lib.backup_enabled(Trigger::Change));
    assert!(!lib.backup_enabled(Trigger::Update) && !lib.backup_enabled(Trigger::Exit));
    let entries = history::list_all(root, &job)?;
    assert_eq!(entries.len(), 1);
    let id = history::restore_as_new(root, &entries[0], "demo", &job)?;
    lib.scan()?;
    assert_ne!(lib.instance(&id).unwrap().uuid, original.uuid);
    Ok(())
}

impl Library {
    pub(crate) fn backup_enabled(&self, trigger: Trigger) -> bool {
        self.config
            .extra
            .get(trigger.key())
            .and_then(Value::as_bool)
            == Some(true)
    }
    pub(crate) fn set_backup(&mut self, trigger: Trigger, enabled: bool) -> Result<()> {
        self.edit(|config| {
            config
                .extra
                .insert(trigger.key().into(), Value::Bool(enabled));
        })
    }
}
