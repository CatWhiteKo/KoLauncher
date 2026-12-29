//! 写入顺序为复核、独占备份、暂存并校验、逐文件原子替换。提交前的任一失败都不改变地形。
use super::*;
use region::{Fingerprint, LIMIT, Plan, Region, SECTOR};
use std::{
    io::Write as _,
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;

/// 优先复用自己的连续扇区。区块变大时再找空洞，避免每次编辑都将整块地形追加到文件末尾。
fn allocate(
    occupied: &mut Vec<bool>,
    previous: std::ops::Range<usize>,
    count: usize,
) -> Result<usize> {
    ensure!(
        !previous.is_empty() && (1..=255).contains(&count),
        "区块占用的扇区数无效。"
    );
    // true 代表已占用。只回收当前槽，其他槽即使也要更新，此时仍不能覆盖。
    occupied[previous.clone()].fill(false);
    let mut start = previous.start;
    if start + count > occupied.len() || occupied[start..start + count].contains(&true) {
        // 遇到已占用扇区就把候选起点移到下一格，末尾空间不足时只追加缺少的部分。
        start = 2;
        for (i, used) in occupied.iter().enumerate().skip(2) {
            if *used {
                start = i + 1;
            }
            if i + 1 == start + count {
                break;
            }
        }
    }
    ensure!(
        start + count <= LIMIT / SECTOR,
        "改动后区域文件超过 256 MiB，请缩小范围。"
    );
    if start + count > occupied.len() {
        occupied.resize(start + count, false);
    }
    occupied[start..start + count].fill(true);
    Ok(start)
}

/// 按预览的压缩负载改写指定槽位，其余区块和时间戳逐字节保留。变长时位置表与数据一起发布。
fn rebuild(bytes: &mut Vec<u8>, area: &Region, job: &Job) -> Result<()> {
    let mut occupied = region::layout(bytes)?;
    let time =
        u32::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?.to_be_bytes();
    for patch in &area.patches {
        job.check()?;
        let slot = patch.slot;
        let previous = region::sectors(bytes, slot)?;
        let count = patch.record.len().div_ceil(SECTOR);
        let start = allocate(&mut occupied, previous, count)?;
        bytes.resize(occupied.len() * SECTOR, 0);
        let data = &mut bytes[start * SECTOR..(start + count) * SECTOR];
        data[..patch.record.len()].copy_from_slice(&patch.record);
        data[patch.record.len()..].fill(0);
        let location = ((start << 8) | count) as u32;
        bytes[slot..slot + 4].copy_from_slice(&location.to_be_bytes());
        bytes[SECTOR + slot..SECTOR + slot + 4].copy_from_slice(&time);
    }
    // 重新沿位置表读取，确认所有记录可定位、可解压，根标签可完整解析。
    region::layout(bytes)?;
    for patch in &area.patches {
        job.check()?;
        let raw = region::unpack(bytes, patch.slot)?;
        Tag::root(&raw)?;
    }
    Ok(())
}

/// 暂存文件位于实例游戏目录，与世界同盘、在 saves 之外。文件落盘和读回均成功才允许替换。
fn stage(
    game: &Path,
    bytes: &[u8],
    permissions: fs::Permissions,
    expected: Fingerprint,
) -> Result<NamedTempFile> {
    let mut temp = tempfile::Builder::new()
        .prefix(".ko-edit-")
        .tempfile_in(game)?;
    temp.write_all(bytes)?;
    temp.as_file().set_permissions(permissions)?;
    temp.as_file().sync_all()?;
    // 已打开的暂存句柄仍持有写权限，Windows 上从同一安全句柄重读，不重新按路径开启。
    use sha2::{Digest, Sha256};
    use std::io::{Seek, SeekFrom};
    temp.seek(SeekFrom::Start(0))?;
    let mut hash = Sha256::new();
    let length = std::io::copy(&mut temp, &mut hash)?;
    ensure!(
        length == bytes.len() as u64 && Fingerprint::from(hash.finalize()) == expected,
        "区域暂存文件读回不一致。"
    );
    Ok(temp)
}

struct Write {
    path: PathBuf,
    before: Fingerprint,
    after: Fingerprint,
    undo: NamedTempFile,
    next: NamedTempFile,
}

/// 每次覆盖都对原文做最后一次比对。外部程序在备份之后改动的内容也绝不能静默覆盖。
fn verify(path: &Path, expected: Fingerprint) -> Result<()> {
    ensure!(
        region::fingerprint(path, LIMIT)? == expected,
        "{} 已改变，请刷新地图后重新预览。",
        path.display()
    );
    Ok(())
}

fn check_world(dir: &Path, plan: &Plan) -> Result<()> {
    let root = &plan.world.dir;
    ensure!(
        identify_directory(root)?.1 == plan.world.identity
            && storage::overworld(root)?.2 == plan.directory
            && identify_directory(dir)?.1 == plan.directory,
        "世界或地形目录已变化，请重新打开。"
    );
    ensure!(
        region::level(root)? == plan.level,
        "世界信息已改变，请刷新地图后重新预览。"
    );
    Ok(())
}

fn check_all(dir: &Path, plan: &Plan, job: &Job) -> Result<()> {
    check_world(dir, plan)?;
    for area in &plan.regions {
        job.check()?;
        verify(&region::path(dir, area.key), area.original)?;
    }
    Ok(())
}

/// 提交失败时，从最后一次替换逆序回退。若文件已被第三方修改，保留其内容并提示从时间线恢复。
fn publish(dir: &Path, plan: &Plan, writes: Vec<Write>, job: &Job) -> Result<()> {
    let mut done = Vec::new();
    let total = writes.len();
    let result = (|| -> Result<()> {
        for (i, write) in writes.into_iter().enumerate() {
            job.progress("写入地形", i, total);
            check_world(dir, plan)?;
            verify(&write.path, write.before)?;
            drop(
                write
                    .next
                    .persist(&write.path)
                    .map_err(|e| e.error)
                    .with_context(|| format!("无法替换区域文件 {}。", write.path.display()))?,
            );
            done.push((write.path.clone(), write.before, write.after, write.undo));
            verify(&write.path, write.after)?;
        }
        job.progress("写入地形", total, total);
        Ok(())
    })();
    if let Err(cause) = result {
        let mut failures = Vec::new();
        for (path, before, after, undo) in done.into_iter().rev() {
            let rollback = (|| -> Result<()> {
                ensure!(
                    identify_directory(dir)?.1 == plan.directory,
                    "地形目录已变化。"
                );
                verify(&path, after)?;
                drop(undo.persist(&path).map_err(|e| e.error)?);
                verify(&path, before)
            })();
            if let Err(error) = rollback {
                failures.push(format!("{}，{error:#}", path.display()));
            }
        }
        if !failures.is_empty() {
            bail!(
                "区域写入异常，部分区域回退失败，请从世界时间线恢复编辑前的备份。{cause:#}\n{}",
                failures.join("\n")
            );
        }
        return Err(cause.context("写入未完成，已回退本次替换。"));
    }
    Ok(())
}

pub(super) fn apply(plan: &Plan, job: &Job) -> Result<Applied> {
    ensure!(
        plan.changed > 0 && plan.chunks > 0,
        "当前预览没有需要写入的方块。"
    );
    storage::checked(&plan.world, |root| {
        let (dir, _handles, id) = storage::overworld(root)?;
        ensure!(id == plan.directory, "地形目录已变化，请重新打开。");
        // 先排除已过时的预览，再申请独占会话并生成可恢复的完整世界快照。
        job.progress("复核选区", 0, plan.regions.len());
        check_all(&dir, plan, job)?;
        let guard = timeline::before_edit(&plan.world.item, root, plan.world.identity, job)?;
        let game = plan.world.item.game_dir();
        check_world(&dir, plan)?;
        let mut writes = Vec::new();
        let mut reverse = plan.reverse();
        for (i, area) in plan.regions.iter().enumerate() {
            job.check()?;
            if area.patches.is_empty() {
                continue;
            }
            job.progress("暂存地形改动", i, plan.regions.len());
            let path = region::path(&dir, area.key);
            let (mut bytes, permissions) = region::read(&path)?;
            ensure!(
                !permissions.readonly() && region::digest(&bytes) == area.original,
                "备份期间区域文件发生变化，请重新预览。"
            );
            // 原始副本单独落盘，回退不需要重新运行编辑器或解压备份库。
            let undo = stage(&game, &bytes, permissions.clone(), area.original)?;
            rebuild(&mut bytes, area, job)?;
            let after = region::digest(&bytes);
            reverse.regions[i].original = after;
            let next = stage(&game, &bytes, permissions, after)?;
            writes.push(Write {
                path,
                before: area.original,
                after,
                undo,
                next,
            });
        }
        check_all(&dir, plan, job)?;
        // 这是唯一的主任务提交点，之后不可取消，直至全部发布或按原文回退结束。
        job.commit()?;
        publish(&dir, plan, writes, job)?;
        // 反向计划仅在所有区域都已安全发布后交回窗口，关闭窗口即释放，长期恢复仍走时间线。
        Ok(Applied {
            reverse: Arc::new(reverse),
            rotation_warning: guard.rotation_warning,
        })
    })
}
