//! 只为实例替换的两次目录移动记录意图。恢复时不执行外部提供的命令或绝对路径。
use super::*;
use std::sync::{Mutex, MutexGuard};

const JOURNAL: &str = "instance-replacement.json";
// 每个进程已独占自己的数据根，再串行化同进程内不同实例的最终发布，防止互相覆盖日志。
static ACTIVE: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize)]
struct Record {
    id: String,
    // 主实例库切换后不能把旧快照还原到新盘下的同名目录。
    parent: String,
    uuid: String,
    snapshot: String,
    fingerprint: String,
}

pub(super) struct Transaction {
    path: PathBuf,
    _guard: MutexGuard<'static, ()>,
}

impl Transaction {
    fn open(root: &Path) -> Result<Self> {
        let guard = ACTIVE
            .lock()
            .map_err(|_| anyhow::anyhow!("实例替换任务异常中断，请重启启动器。"))?;
        let path = game::checked_path(root, JOURNAL, false)?;
        Ok(Self {
            path,
            _guard: guard,
        })
    }

    fn pending(&self) -> Result<Option<Record>> {
        if !self.path.try_exists()? {
            return Ok(None);
        }
        // 目录名和摘要只占很少空间，不允许以大文件拖慢每次启动。
        Ok(serde_json::from_slice(&io::read_limited(
            &self.path,
            16 * 1024,
        )?)?)
    }

    pub(super) fn finish(self) -> Result<()> {
        // 空记录表示没有未完成的操作，原子替换失败时下次启动仍可根据目标目录判定状态。
        io::write_atomic(&self.path, b"null")
    }
}

/// 在系统回收调用期间保留事务锁，避免检查完日志后另一线程又开始替换实例。
pub(super) fn idle(root: &Path) -> Result<Transaction> {
    let transaction = Transaction::open(root)?;
    ensure!(
        transaction.pending()?.is_none(),
        "实例恢复尚未完成，已暂停快照回收。"
    );
    Ok(transaction)
}

pub(super) fn begin(root: &Path, item: &Instance, destination: &Path) -> Result<Transaction> {
    let transaction = Transaction::open(root)?;
    ensure!(
        transaction.pending()?.is_none(),
        "上次实例替换未完成，请重启启动器核对原实例。"
    );
    let file = game::checked_path(destination, "snapshot.json", false)?;
    let record = Record {
        id: item.id.clone(),
        parent: folders::namespace(folders::parent(root, &item.path)?),
        uuid: item.uuid.clone(),
        snapshot: destination
            .file_name()
            .and_then(|name| name.to_str())
            .context("无法定位快照目录。")?
            .to_owned(),
        fingerprint: hex::encode(Sha256::digest(io::read_limited(&file, MAX_INDEX)?)),
    };
    io::write_atomic(&transaction.path, &serde_json::to_vec(&record)?)?;
    Ok(transaction)
}

pub(in crate::library) fn recover(root: &Path) -> Result<()> {
    let transaction = Transaction::open(root)?;
    let Some(record) = transaction.pending()? else {
        return Ok(());
    };
    ensure!(
        identity::valid(&record.uuid)
            && instance_id(&record.snapshot)
            && record.snapshot.starts_with("ko-"),
        "实例替换日志包含无效路径或身份。"
    );
    // 只允许当前已登记目录，磁盘离线时保留恢复日志，不能回退到另一个同名实例。
    let target = folders::resolve(root, &record.id)?;
    let instances = folders::parent(root, &target)?;
    ensure!(
        record.parent == folders::namespace(instances),
        "实例根目录已更换，原快照已保留。"
    );
    let _parent = identify_directory(instances)?;
    match fs::symlink_metadata(&target) {
        Ok(_) => {
            // 可能已经完成发布，或用户自行放入了同名目录。任何已有目标（包括损坏链接）都不得覆盖。
            if !directory(&target)
                || identity::read(&target).ok().flatten().as_ref() != Some(&record.uuid)
            {
                eprintln!(
                    "实例恢复位置已被占用，请在备份中心核对 {}。",
                    record.snapshot
                );
            }
            return transaction.finish();
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    // 只允许访问真实备份根下的一个快照，分层校验目录避免沿联接跨出数据根。
    let home = replacement_home(root, instances)?;
    let _home = identify_directory(&home)?;
    let snapshot = home.join(record.snapshot);
    let _snapshot = identify_directory(&snapshot)?;
    let (entry, manifest) = read_entry(&snapshot)?;
    ensure!(
        manifest.id == record.id
            && entry.uuid.as_ref() == Some(&record.uuid)
            && hex::encode(entry.fingerprint) == record.fingerprint,
        "中断时的实例快照已变化，已保留原文件。"
    );
    let old = snapshot.join("instance");
    let job = Job::new(&egui::Context::default(), "检查中断前的实例");
    ensure!(
        scan(&old, None, &job)? == manifest.tree
            && Instance::load(old.clone())?.uuid == record.uuid,
        "中断前的实例文件不完整，已保留原快照。"
    );
    // 校验全部通过后直接反向移动，不额外复制存档。即使空间已经耗尽，仍能尝试原路回退。
    io::move_directory(&old, &target).context("无法还原上次中断的实例，原文件仍在快照目录。")?;
    eprintln!("已还原上次中断的实例 {}。", record.id);
    transaction.finish()
}

#[test]
fn interrupted_publish_recovers_original() -> Result<()> {
    // 只模拟移动旧实例之后、发布新目录之前的中断，不改动真实启动器数据。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let path = root.join("instances/demo");
    fs::create_dir_all(path.join(".minecraft/saves/test"))?;
    let world = path.join(".minecraft/saves/test/level.dat");
    fs::write(&world, b"original")?;
    let item = stage_mmc(&path, "demo", &component_index("1.21.1", "", "")?)?;
    let job = Job::new(&egui::Context::default(), "模拟断电");
    let folder = snapshots(root)?.join("ko-interrupted");
    fs::create_dir(&folder)?;
    describe(&folder, &item, "恢复前", &scan(&path, None, &job)?)?;
    let transaction = begin(root, &item, &folder)?;
    io::move_directory(&path, &folder.join("instance"))?;
    drop(transaction);
    let library = Library::open(root.to_owned())?;
    assert_eq!(library.instance("demo").unwrap().uuid, item.uuid);
    assert_eq!(fs::read(world)?, b"original");
    assert!(Transaction::open(root)?.pending()?.is_none());
    Ok(())
}
