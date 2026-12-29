//! 普通启动只在缺少有效保护或风险世界发生变化时建立整实例快照。手动换版不走此捷径。
use super::*;
use crate::io::physical::{Physical, physical};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::SystemTime,
};

/// 目录名仅用于缩小查找范围，不作为身份或完整性的凭据。改名后也能复用本实例的保护。
pub(super) fn stem(item: &Instance) -> String {
    format!("guard-{}", item.uuid)
}

/// 快照中心的完整列表会统计所有文件的容量。这里只枚举一级目录，按秒筛出最近的一组，
/// 同一秒发布的多个候选再按清单中的高精度时间排序，不能把随机目录后缀当成发布次序。
fn latest(home: &Path, item: &Instance, job: &Job) -> Result<Option<Entry>> {
    let prefix = format!("ko-{}-", stem(item));
    let mut newest = i64::MIN;
    let mut candidates = Vec::new();
    for row in fs::read_dir(home)? {
        job.check()?;
        let row = row?;
        let name = row.file_name();
        let Some((time, suffix)) = name
            .to_str()
            .and_then(|name| name.strip_prefix(&prefix))
            .and_then(|tail| tail.rsplit_once('-'))
        else {
            continue;
        };
        let Ok(time) = time.parse::<i64>() else {
            continue;
        };
        if time < newest || suffix.len() != 32 || Uuid::parse_str(suffix).is_err() {
            continue;
        }
        if time > newest {
            candidates.clear();
            newest = time;
        }
        candidates.push(row.path());
    }
    let mut selected: Option<Entry> = None;
    for path in candidates {
        job.check()?;
        // 个别清单损坏不能让同一秒新建的有效快照一直失效；没有有效候选时重新备份。
        match entry(&path) {
            Ok(info)
                if info.created.as_second() == newest
                    && info.uuid.as_ref() == Some(&item.uuid)
                    && selected
                        .as_ref()
                        .is_none_or(|old| old.created < info.created) =>
            {
                selected = Some(info);
            }
            Ok(_) => (),
            Err(error) => eprintln!("无法读取降级保护清单 {}，{error:#}", path.display()),
        }
    }
    Ok(selected)
}

// 快照恢复要求整个副本都能通过校验。非存档大文件（例如模组）只在进程内记住稳定句柄的摘要，
// 不信任清单自称的摘要，也不将缓存用于新快照写入、恢复、替换或回收。
type FileKey = (Physical, u64, SystemTime, Option<SystemTime>);
static LARGE: LazyLock<Mutex<HashMap<FileKey, String>>> = LazyLock::new(Default::default);

fn file_key(file: &File, started: SystemTime) -> Result<Option<FileKey>> {
    let meta = file.metadata()?;
    // 小文件直接读完；不支持细粒度变更时间的文件系统同样回到完整读取。
    let Ok(modified) = meta.modified() else {
        return Ok(None);
    };
    if meta.len() < 256 * 1024 {
        return Ok(None);
    }
    #[cfg(windows)]
    let identity = physical(file);
    #[cfg(unix)]
    let identity = physical(&meta);
    Ok(identity
        .filter(|id| id.reusable(started))
        .map(|id| (id, meta.len(), modified, meta.created().ok())))
}

fn backup_tree(source: &Path, job: &Job) -> Result<Tree> {
    let started = SystemTime::now();
    scan_with(source, None, job, |key, path, _| {
        // level.dat、区块、玩家数据和世界中的其他内容均按实际字节重新计算，不能只比较文件时间。
        if key.starts_with(".minecraft/saves/") || key.starts_with("minecraft/saves/") {
            return stream(path, None, job);
        }
        let mut file = packs::open_local(path)?;
        let Some(identity) = file_key(&file, started)? else {
            return stream_file(&mut file, None, None, job);
        };
        if let Some(hash) = LARGE
            .lock()
            .expect("保护快照缓存锁异常")
            .get(&identity)
            .cloned()
        {
            return Ok(hash);
        }
        // 哈希计算期间不持有缓存锁。编号或变更时间变化时放弃本轮复用。
        let hash = stream_file(&mut file, None, None, job)?;
        ensure!(
            file_key(&file, started)?.as_ref() == Some(&identity),
            "保护快照文件已变化。"
        );
        let mut cache = LARGE.lock().expect("保护快照缓存锁异常");
        if cache.len() >= 4096 {
            cache.clear();
        }
        cache.insert(identity, hash.clone());
        Ok(hash)
    })
}

fn covered<'a>(
    root: &Path,
    item: &Instance,
    worlds: impl Iterator<Item = (&'a Path, DirectoryId)>,
    job: &Job,
) -> Result<bool> {
    let home = game::checked_path(root, "snapshots", true)?;
    if !home.try_exists()? {
        return Ok(false);
    }
    let _home = identify_directory(&home)?;
    let Some(selected) = latest(&home, item, job)? else {
        return Ok(false);
    };
    // 借用恢复流程的登记，防止保留策略在复核过程中回收这份副本。
    let _busy = space::restoring(&selected)?;
    let (_guard, manifest) = space::recheck(&selected)?;
    ensure!(manifest.reason == "降级保护", "保护快照类型不符。");
    let game = item.game_dir();
    let saves = game::checked_path(&game, "saves", true)?;
    let _saves = identify_directory(&saves)?;
    for (world, expected) in worlds {
        job.check()?;
        let name = world
            .file_name()
            .and_then(|name| name.to_str())
            .context("世界目录名无效。")?;
        let (_world, current) = identify_directory(world)?;
        ensure!(
            world.parent() == Some(&saves) && current == expected && packs::safe_relative(name),
            "存档目录已变化，请重试。"
        );
        // 比较真实目录下的完整文件集合，包括空目录、新增或删除的区域文件。其他正常世界
        // 和运行日志的变化与本次降级风险无关，不触发新的整包复制。
        let prefix = format!("{}/saves/{name}/", item.game_folder);
        let live = scan(world, None, job)?;
        let saved = manifest
            .tree
            .range(prefix.clone()..)
            .take_while(|(path, _)| path.starts_with(&prefix))
            .map(|(path, digest)| (&path[prefix.len()..], digest));
        if !live.contains_key("level.dat")
            || !live
                .iter()
                .map(|(path, hash)| (path.as_str(), hash))
                .eq(saved)
        {
            return Ok(false);
        }
    }
    // 恢复时会核验整个实例，哪怕损坏的只是旧模组也不能把无法恢复的副本视作已保护。
    let payload = game::checked_path(&selected.path, "instance", true)?;
    ensure!(
        backup_tree(&payload, job)? == manifest.tree && Instance::load(payload)?.uuid == item.uuid,
        "降级保护快照不完整。"
    );
    space::recheck(&selected)?;
    Ok(true)
}

pub(crate) fn protect_worlds<'a>(
    root: &Path,
    item: &Instance,
    worlds: impl Iterator<Item = (&'a Path, DirectoryId)>,
    job: &Job,
) -> Result<()> {
    job.check()?;
    let _instance = item.cover_guard()?;
    verify(root, item)?;
    job.progress("核对文件摘要", 0, 0);
    match covered(root, item, worlds, job) {
        Ok(true) => return job.check(),
        Ok(false) => (),
        Err(error) => {
            // 无法证明旧快照可恢复就创建新副本，但不能把取消当成新建快照的请求。
            job.check()?;
            eprintln!("无法复用降级保护快照，将重新备份，{error:#}");
        }
    }
    job.progress("备份可能不兼容的存档", 0, 0);
    save_reason(root, item, "降级保护", job)?;
    Ok(())
}
