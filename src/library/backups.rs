//! 三种自动快照均由用户主动开启。沿用配置事务，写入失败不更新运行中的开关。
use super::*;

/// 同一个实例只能选择一种上限。容量使用整数 MiB，计算时按字节精确比较。
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Limit {
    Count(u64),
    MiB(u64),
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Retention {
    pub enabled: bool,
    pub limit: Limit,
}

impl Retention {
    // 数值无效或配置损坏时拒绝运行，绝不把读写失败解释为零配额。
    fn validate(self) -> Result<()> {
        match self.limit {
            Limit::Count(n) => ensure!(n > 0, "请输入正整数份数。"),
            Limit::MiB(n) => ensure!(n > 0 && n <= u64::MAX >> 20, "快照容量超出范围。"),
        }
        Ok(())
    }

    pub(crate) fn exceeded(self, count: usize, bytes: u64) -> bool {
        match self.limit {
            Limit::Count(n) => count as u64 > n,
            Limit::MiB(n) => bytes > (n << 20),
        }
    }
}

// 退出、升级等工作线程只持有数据根。策略独立于实例内容，不随恢复回滚或随整合包导入。
fn policy_path(root: &Path, uuid: &str) -> Result<PathBuf> {
    ensure!(identity::valid(uuid), "实例身份无效，无法管理保留策略。");
    game::checked_path(root, &format!("snapshot-retention/{uuid}.json"), false)
}

pub(crate) fn retention(root: &Path, uuid: &str) -> Result<Option<Retention>> {
    let path = policy_path(root, uuid)?;
    // 从未配置过时没有配额，也不会在读取时生成文件或开启自动回收。
    if !path.try_exists()? {
        return Ok(None);
    }
    let policy: Retention = serde_json::from_slice(&io::read_limited(&path, 4096)?)?;
    policy.validate()?;
    Ok(Some(policy))
}

pub(super) fn write_retention(root: &Path, uuid: &str, policy: Retention) -> Result<()> {
    // 与快照发布分离，策略写入本身不会回收任何已存在的快照。
    policy.validate()?;
    io::write_atomic(&policy_path(root, uuid)?, &serde_json::to_vec(&policy)?)
}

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
