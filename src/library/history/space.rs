//! 完整实例快照的占用、固定与回收。路径只从当前实例库枚举，绝不接受清单指定的目标。
use super::*;
use crate::library::backups::{self, Retention};
use std::sync::{Mutex, MutexGuard};

// 摘要核验可耗时数分钟，单独串行化回收计划。固定与恢复登记只在最后提交时互斥。
static SWEEP: Mutex<()> = Mutex::new(());
static ACTIVE: Mutex<Vec<DirectoryId>> = Mutex::new(Vec::new());
const PIN: &str = "pinned.json";

#[derive(Clone, Default)]
pub(crate) struct Usage {
    // 无法遍历时仍允许查看和恢复，不能把未知的占用计为零参与自动回收。
    pub bytes: Option<u64>,
    pub pinned: bool,
    pub restoring: bool,
    pub latest: bool,
    pub manageable: bool,
}

impl Usage {
    pub fn protected(&self) -> bool {
        !self.manageable || self.pinned || self.restoring || self.latest
    }
}

fn active() -> Result<MutexGuard<'static, Vec<DirectoryId>>> {
    ACTIVE
        .lock()
        .map_err(|_| anyhow::anyhow!("快照操作异常中断，请重启启动器。"))
}

pub(super) struct Restoring(DirectoryId);

pub(super) fn restoring(entry: &Entry) -> Result<Restoring> {
    // 目录编号同时覆盖从外部选择器使用大小写别名重新打开同一份快照的情况。
    let mut busy = active()?;
    let (_, id) = identify_directory(&entry.path)?;
    ensure!(entry.directory_id == Some(id), "待恢复快照目录已变化。");
    busy.push(id);
    Ok(Restoring(id))
}

impl Drop for Restoring {
    fn drop(&mut self) {
        // 每次恢复只释放自己的一次登记，允许多个恢复任务同时读取相同来源。
        if let Ok(mut busy) = active()
            && let Some(i) = busy.iter().position(|id| *id == self.0)
        {
            busy.swap_remove(i);
        }
    }
}

pub(crate) fn set_policy(root: &Path, item: &Instance, policy: Retention) -> Result<()> {
    // 主线程不等待系统回收站或其他长任务，写入失败由界面还原已保存的选项。
    let _guard = ACTIVE
        .try_lock()
        .map_err(|_| anyhow::anyhow!("快照正在使用，请稍后重试。"))?;
    let _instance = item.cover_guard()?;
    backups::write_retention(root, &item.uuid, policy)
}

fn pinned(path: &Path) -> Result<bool> {
    // 固定标识不写入实例或清单，取消固定原子写入 false，不需要删除标识文件。
    let file = game::checked_path(path, PIN, false)?;
    if !file.try_exists()? {
        return Ok(false);
    }
    Ok(serde_json::from_slice(&io::read_limited(&file, 16)?)?)
}

fn size(path: &Path, job: &Job) -> Result<u64> {
    // 统计清单和实例文件的逻辑长度，不跟随符号链接、目录联接或设备文件。
    let mut bytes = 0u64;
    for row in WalkDir::new(path).follow_root_links(false).min_depth(1) {
        job.check()?;
        let row = row?;
        let meta = fs::symlink_metadata(row.path())?;
        ensure!(
            io::regular(&meta) && (meta.is_file() || meta.is_dir()),
            "快照包含特殊文件。"
        );
        // 图钉属于管理标识，切换状态不会改变快照逻辑容量或触发临界值误判。
        if meta.is_file() && !(row.depth() == 1 && row.file_name() == PIN) {
            bytes = bytes.checked_add(meta.len()).context("快照过大。")?;
        }
    }
    Ok(bytes)
}

pub(super) fn measure(entries: &mut [Entry], job: &Job) -> Result<()> {
    let mut newest = BTreeMap::new();
    for item in entries {
        job.check()?;
        // 未登记身份或外部备份只读。时间相同的候选一并保护，禁止按名称猜测先后。
        if !item.external
            && let Some(uuid) = &item.uuid
        {
            item.usage.latest = *newest.entry(uuid.clone()).or_insert(item.created) == item.created;
        }
        match size(&item.path, job) {
            Ok(bytes) => item.usage.bytes = Some(bytes),
            Err(error) => {
                job.check()?;
                eprintln!("无法统计快照 {}，{error:#}", item.path.display());
                continue;
            }
        }
        let Some(id) = item.directory_id else {
            continue;
        };
        item.usage.restoring = active()?.contains(&id);
        match pinned(&item.path) {
            Ok(pin) => {
                item.usage.pinned = pin;
                item.usage.manageable = !item.external && item.uuid.is_some() && managed_name(item);
            }
            Err(error) => eprintln!(
                "快照固定标记无法核对，已保护 {}，{error:#}",
                item.path.display()
            ),
        }
    }
    Ok(())
}

// 只有启动器生成的、带时间和随机后缀的直属目录才能成为回收目标。
fn managed_name(item: &Entry) -> bool {
    let Some(name) = item.path.file_name().and_then(|v| v.to_str()) else {
        return false;
    };
    let mut parts = name.rsplitn(3, '-');
    let key = parts.next().unwrap_or_default();
    key.len() == 32
        && Uuid::parse_str(key).is_ok()
        && parts.next().and_then(|v| v.parse::<i64>().ok()) == Some(item.created.as_second())
        && parts.next().is_some_and(|prefix| prefix.starts_with("ko-"))
        && instance_id(name)
}

fn home_guard(root: &Path, entry: &Entry) -> Result<File> {
    // 用户可能在确认框打开期间卸载磁盘或切换实例目录，提交前重新解析受管根。
    let home = entry.path.parent().context("快照父目录无效。")?;
    if home != game::checked_path(root, "snapshots", true)? {
        let parent = home.parent().context("快照库位置无效。")?;
        ensure!(
            folders::roots(root).iter().any(|p| p == parent),
            "快照不在当前实例库。"
        );
        packs::check_local(parent)?;
        ensure!(
            home == game::checked_path(parent, ".ko-snapshots", true)?,
            "不是快照目录。"
        );
    }
    Ok(identify_directory(home)?.0)
}

pub(super) fn recheck(item: &Entry) -> Result<(File, Manifest)> {
    // 不允许将被替换的同名目录、外部备份或清单不匹配的快照当作确认对象。
    let (guard, id) = identify_directory(&item.path)?;
    let (current, manifest) = read_entry(&item.path)?;
    ensure!(
        item.directory_id == Some(id)
            && item.uuid.is_some()
            && item.uuid == current.uuid
            && current.fingerprint == item.fingerprint
            && managed_name(item)
            && manifest.reason != "备份",
        "快照已变化或不是受管快照，请重新打开历史。"
    );
    Ok((guard, manifest))
}

pub(crate) fn toggle_pin(root: &Path, item: &Entry, job: &Job) -> Result<()> {
    let _home = home_guard(root, item)?;
    // 先拿操作锁再打开目标句柄，避免与 Windows 正在回收的目录相互阻塞。
    let _busy = active()?;
    let (_guard, _) = recheck(item)?;
    ensure!(
        pinned(&item.path)? == item.usage.pinned,
        "固定状态已变化，请刷新。"
    );
    job.commit()?;
    let value = !item.usage.pinned;
    io::write_atomic(
        &game::checked_path(&item.path, PIN, false)?,
        &serde_json::to_vec(&value)?,
    )
}

fn verified(item: &Entry, job: &Job) -> Result<File> {
    // 只有内容摘要、实例配置和真实身份全部有效的快照，才能作为另一份快照的保留依据。
    let (guard, manifest) = recheck(item)?;
    let source = game::checked_path(&item.path, "instance", true)?;
    ensure!(
        scan(&source, None, job)? == manifest.tree
            && Some(Instance::load(source)?.uuid) == item.uuid,
        "快照内容与清单不符，已停止回收。"
    );
    Ok(guard)
}

fn move_one(
    root: &Path,
    item: &Entry,
    keep: &Entry,
    policy: Option<Retention>,
    job: &Job,
) -> Result<()> {
    let _home = home_guard(root, item)?;
    let guard = verified(item, job)?;
    // 核验大快照期间可能发生换盘或清单替换，最后再核对保留副本与目标的身份和摘要。
    let _keep_home = home_guard(root, keep)?;
    let (_keep_guard, _) = recheck(keep)?;
    ensure!(
        keep.uuid == item.uuid
            && keep.created > item.created
            && keep.directory_id != item.directory_id
            && entry(&item.path)?.fingerprint == item.fingerprint,
        "回收目标或保留副本已变化。"
    );
    // 快照根目录多出的私人文件不属于清单，发现时保留整个目录供用户检查。
    for row in fs::read_dir(&item.path)? {
        let row = row?;
        ensure!(
            matches!(
                row.file_name().to_str(),
                Some("snapshot.json" | "instance" | PIN)
            ),
            "快照目录含额外文件，已停止回收。"
        );
    }
    // 恢复日志尚未收尾时禁止回收。重新读取实时状态，等待校验期间的固定或关闭策略立即生效。
    job.check()?;
    let _journal = recovery::idle(root)?;
    let busy = active()?;
    let id = item.directory_id.context("缺少快照目录编号。")?;
    ensure!(
        !busy.contains(&id) && !pinned(&item.path)?,
        "正在恢复或已固定的快照受保护。"
    );
    if let Some(policy) = policy {
        let uuid = item.uuid.as_deref().context("缺少实例身份。")?;
        ensure!(
            backups::retention(root, uuid)? == Some(policy),
            "保留策略已变化。"
        );
        // 自动保留不能提前提交外层版本切换或模组更新任务。
        ensure!(!job.cancelled(), "任务已取消。");
    } else {
        job.commit()?;
    }
    // Windows 回收前必须先释放目标句柄，父目录与操作锁继续持有到系统返回。
    ensure!(
        identify_directory(&item.path)?.1 == id,
        "快照目录已被替换。"
    );
    drop(guard);
    io::recycle(&item.path)
}

pub(crate) fn recycle(root: &Path, item: &Entry, job: &Job) -> Result<()> {
    let _sweep = SWEEP
        .lock()
        .map_err(|_| anyhow::anyhow!("快照回收异常中断，请重启。"))?;
    let uuid = item.uuid.as_deref().context("缺少实例身份。")?;
    ensure!(!item.usage.protected(), "此快照受保护。");
    // 不能只依赖列表的最新时间。逐一检查更晚的完整快照，损坏的新记录不能挤掉最后一份有效副本。
    for newer in inventory(root, Some(uuid), job)? {
        if newer.created <= item.created {
            break;
        }
        job.check()?;
        match verified(&newer, job) {
            Ok(_keep) => return move_one(root, item, &newer, None, job),
            Err(error) => eprintln!("无法用该快照保障恢复，{}，{error:#}", newer.path.display()),
        }
    }
    job.check()?;
    anyhow::bail!("没有更新且通过完整校验的快照，已保留最新有效副本。")
}

pub(super) fn after_publish(root: &Path, item: &Instance, path: &Path, job: &Job) {
    // 发布已经成功。后续策略失败只记录诊断，不能误报升级失败或尝试回滚已提交的实例。
    if let Err(error) = apply(root, &item.uuid, path, job) {
        eprintln!("实例 {} 的自动快照回收已停止，{error:#}", item.id);
    }
}

fn apply(root: &Path, uuid: &str, published: &Path, job: &Job) -> Result<()> {
    // 没有明确开启时连历史目录也不扫描，更不会因为配置缺失而套用默认份数。
    let Some(policy) = backups::retention(root, uuid)?.filter(|p| p.enabled) else {
        return Ok(());
    };
    let _sweep = SWEEP
        .lock()
        .map_err(|_| anyhow::anyhow!("快照回收异常中断，请重启。"))?;
    let mut entries = inventory(root, Some(uuid), job)?;
    entries.retain(|entry| !entry.external);
    let mut count = entries.len();
    let mut bytes = 0u64;
    for entry in &entries {
        bytes = bytes
            .checked_add(entry.usage.bytes.context("快照占用未知，暂停回收。")?)
            .context("总占用超出范围。")?;
    }
    if !policy.exceeded(count, bytes) {
        return Ok(());
    }
    // 严格以本次新发布且通过校验的副本为界，时钟回拨时不碰同一时刻及之后的快照。
    let fresh = entries
        .iter()
        .find(|e| e.path == published)
        .context("找不到新快照。")?;
    let _keep = verified(fresh, job)?;
    for entry in entries.iter().rev() {
        if !policy.exceeded(count, bytes) {
            break;
        }
        // 保护项仍计入总量。即使只剩保护项也不突破保护，更不会永久删除。
        if entry.created >= fresh.created || entry.usage.protected() {
            continue;
        }
        move_one(root, entry, fresh, Some(policy), job)?;
        count -= 1;
        bytes -= entry.usage.bytes.context("快照占用未知。")?;
    }
    Ok(())
}
