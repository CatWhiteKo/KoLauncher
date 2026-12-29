//! 实例休眠只替换游戏子目录。实例本身不移动，封面、索引、账号绑定和快捷方式沿用原身份。
//! 发布顺序保证任意一步中断时，原目录或已校验的压缩包至少有一份留在磁盘上。
mod codec;

use super::*;
use crate::settings::saves::continuity;
use std::io::ErrorKind;

pub(super) const HOME: &str = ".ko-sleep";
const DATA: &str = "game.ko";
const INFO: &str = "info.json";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Record {
    // 文件名只用两种已知拼写，不把来自磁盘的任意路径传给文件操作。
    dotted: bool,
    original: u64,
    packed: u64,
    // 清单大小以实际读取长度为准，不接受归档自行声明的数字。
    #[serde(skip)]
    index_size: u64,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum State {
    Ready(Record),
    // 清单损坏时仍保留实例列表入口，同时禁止把它当成首次启动的空实例。
    Damaged,
}

impl State {
    pub(super) fn folder(&self) -> &'static str {
        match self {
            Self::Ready(record) if !record.dotted => "minecraft",
            _ => ".minecraft",
        }
    }
}

impl Instance {
    pub(crate) fn sleeping(&self) -> bool {
        self.sleep.is_some()
    }

    pub(crate) fn sleep_sizes(&self) -> Option<(u64, u64)> {
        match self.sleep.as_ref()? {
            State::Ready(record) => Some((
                record.original,
                record.packed.saturating_add(record.index_size),
            )),
            State::Damaged => None,
        }
    }
}

/// 只有明确不存在才允许按普通目录访问，断链或权限不足时不能新建空世界。
pub(crate) fn present(path: &Path) -> bool {
    !matches!(fs::symlink_metadata(path.join(HOME)), Err(e) if e.kind() == ErrorKind::NotFound)
}

/// 列表扫描只读固定的小文件，压缩包再大也不展开。预览数字不参与判断文件是否可信。
fn record(home: &Path) -> Result<Record> {
    let _guard = identify_directory(home)?;
    let bytes = io::read_limited(&home.join(INFO), 1024)?;
    let mut info: Record = serde_json::from_slice(&bytes)?;
    info.index_size = bytes.len() as u64;
    let data = fs::symlink_metadata(home.join(DATA))?;
    ensure!(
        io::regular(&data) && data.is_file() && data.len() == info.packed,
        "休眠包大小不符。"
    );
    Ok(info)
}

pub(super) fn inspect(path: &Path) -> Option<State> {
    if !present(path) {
        return None;
    }
    Some(match record(&path.join(HOME)) {
        Ok(info) => State::Ready(info),
        Err(error) => {
            eprintln!("休眠包无法读取，{}，{error:#}", path.display());
            State::Damaged
        }
    })
}

/// 保留实例与实例库的目录句柄，防止后台工作结束时把结果发布给另一个同名实例。
fn check(root: &Path, item: &Instance) -> Result<()> {
    ensure!(
        identity::valid(&item.uuid) && item.read_target(root)? == *item,
        "实例目录或配置已改变，请刷新后重试。"
    );
    Ok(())
}

/// 用同卷随机目录隔离原件。只有经过校验的内容才能进入自动清理范围。
fn stage(item: &Instance) -> Result<tempfile::TempDir> {
    Ok(tempfile::Builder::new()
        .prefix(".ko-tmp-")
        .tempdir_in(&item.path)?)
}

fn sleep(root: &Path, item: &Instance, job: &Job) -> Result<()> {
    let game = item.game_dir();
    let (guard, original_id) =
        identify_directory(&game).context("尚无可压缩的游戏目录，请先启动一次实例。")?;
    let tmp = stage(item)?;
    let data = tmp.path().join(DATA);
    // 整个压缩过程只读原件。压缩不划算时丢弃临时包，避免反而增加占用。
    let original = codec::pack(&game, &data, job)?;
    let packed = fs::metadata(&data)?.len();
    let mut info = Record {
        dotted: item.game_folder == ".minecraft",
        original,
        packed,
        index_size: 0,
    };
    let bytes = serde_json::to_vec(&info)?;
    info.index_size = bytes.len() as u64;
    ensure!(
        packed.saturating_add(bytes.len() as u64) < original,
        "压缩后无法节省空间，已保留原实例。"
    );
    io::write_atomic(&tmp.path().join(INFO), &bytes)?;
    // 先完整回读，写盘损坏、压缩期间新增的文件或取消操作都不会改变原目录。
    let verified = codec::verify(&game, &data, job)?;
    check(root, item)?;
    ensure!(
        identify_directory(&game)?.1 == original_id,
        "游戏目录已被替换。"
    );
    let home = item.path.join(HOME);
    let retired = stage(item)?;
    let archive_id = identify_directory(tmp.path())?.1;
    // 暂存记录不改动原世界的授权。只有本次已核验的归档连同原目录一起发布后才可衔接。
    continuity::suspend(&game, tmp.path(), &verified, job)?;
    job.commit()?;
    job.progress("提交休眠包", 0, 0);
    // 先发布再移走原目录。断电留下两份时，唤醒会核对内容，绝不覆盖另一份。
    io::move_directory(tmp.path(), &home)?;
    let old_stage = tmp.keep();
    // 在接收原件之前就解除临时目录的析构清理。异常中断也不能触发自动删除。
    let retired = retired.keep();
    let moved = retired.join("original");
    drop(guard);
    if let Err(error) = io::move_directory(&game, &moved) {
        // 改名被外部程序占用时，撤回刚发布的包，原目录从未离开原位。
        discard(&home, archive_id, &old_stage)?;
        fs::remove_dir(&retired)?;
        return Err(error).context("游戏目录正被占用，休眠已取消。");
    }
    // 验证期间保持归档目录与压缩文件的只读句柄，直到释放原件。
    let verified = (|| -> Result<_> {
        let (dir, id) = identify_directory(&home)?;
        ensure!(id == archive_id, "休眠包已被替换。");
        let handles = (
            dir,
            packs::open_local(&home.join(DATA))?,
            packs::open_local(&home.join(INFO))?,
        );
        ensure!(
            identify_directory(&moved)?.1 == original_id,
            "休眠过程中目录已被替换。"
        );
        // 再核对已脱离游戏路径的原件，捕捉首次校验过后、目录改名前的最后写入。
        codec::verify(&moved, &home.join(DATA), job)?;
        ensure!(
            record(&home)? == info && identify_directory(&moved)?.1 == original_id,
            "休眠包或原目录已变化。"
        );
        Ok(handles)
    })();
    if let Err(error) = verified {
        io::move_directory(&moved, &game).with_context(|| {
            format!("校验失败且原位置被占用，原文件保留在 {}。", moved.display())
        })?;
        discard(&home, archive_id, &old_stage)?;
        fs::remove_dir(&retired)?;
        return Err(error).context("休眠校验失败，原游戏目录已还原。");
    }
    // 仅释放本次同卷移入、身份与内容均已复核的原件，不递归清理实例目录。
    job.progress("释放已归档的空间", 0, 0);
    fs::remove_dir_all(&moved).with_context(|| {
        format!(
            "休眠包已生成，部分原文件仍被占用，保留在 {}。",
            moved.display()
        )
    })?;
    fs::remove_dir(retired)?;
    drop(verified);
    Ok(())
}

/// 唤醒后只清理本次已核对的两个归档文件。额外的用户文件和同名替换目录不会被递归删除。
fn discard(home: &Path, expected: DirectoryId, dest: &Path) -> Result<()> {
    ensure!(
        identify_directory(home)?.1 == expected,
        "休眠目录已变化，已保留压缩包。"
    );
    io::move_directory(home, dest)?;
    let guard = identify_directory(dest)?;
    ensure!(guard.1 == expected, "休眠目录已被替换。");
    fs::remove_file(dest.join(DATA))?;
    fs::remove_file(dest.join(INFO))?;
    drop(guard);
    fs::remove_dir(dest).with_context(|| format!("额外的文件保留在 {}。", dest.display()))
}

fn wake(root: &Path, item: &Instance, job: &Job) -> Result<()> {
    let (size, _) = item
        .sleep_sizes()
        .context("休眠包缺失或损坏，已保留原文件，请检查 .ko-sleep。")?;
    let home = item.path.join(HOME);
    let (guard, archive_id) = identify_directory(&home)?;
    let data = home.join(DATA);
    let game = item.game_dir();
    let other = item.path.join(if item.game_folder == "minecraft" {
        ".minecraft"
    } else {
        "minecraft"
    });
    ensure!(
        !other.try_exists()?,
        "发现另一套游戏目录，已保留休眠包，请先检查实例。"
    );
    let tmp = stage(item)?;
    let restored = tmp.path().join("restored");
    let verified = if game.try_exists()? {
        // 上次发布后意外退出时，两份必须完全一致才允许收尾。玩家新放入的内容一律保留。
        let _current = identify_directory(&game)?;
        let verified = codec::verify(&game, &data, job).context("已有游戏目录与休眠包不一致，未覆盖任何文件。")?;
        check(root, item)?;
        job.commit()?;
        verified
    } else {
        io::space::require(&item.path, size)?;
        fs::create_dir(&restored)?;
        codec::unpack(&data, &restored, size, job)?;
        // 复读解压到磁盘的文件，校验通过才一次性发布到原游戏目录。
        let verified = codec::verify(&restored, &data, job)?;
        check(root, item)?;
        ensure!(!other.try_exists()?, "游戏目录已改变，唤醒已取消。");
        job.commit()?;
        job.progress("恢复游戏目录", 0, 0);
        io::move_directory(&restored, &game).context("游戏目录被占用，休眠包已保留。")?;
        verified
    };
    // 原件与归档均在时才续接批次。发布记录失败时保留两份，允许下次安全重试。
    continuity::resume(&game, &guard, &verified, job)?;
    // 发布成功才撤下休眠标识。异常退出留在原位置的两份数据可再次通过上面的核对。
    drop(guard);
    let cleared = tmp.keep();
    fs::remove_dir(&cleared)?;
    discard(&home, archive_id, &cleared)
}

pub(crate) fn change(root: &Path, item: &Instance, job: &Job) -> Result<()> {
    let _guards = item.cover_guard()?;
    check(root, item)?;
    if item.sleeping() {
        wake(root, item, job)
    } else {
        sleep(root, item, job)
    }
}

#[test]
fn hibernate_round_trip_and_protect_conflicts() -> Result<()> {
    // 仅操作临时实例，覆盖真实索引、非点号游戏目录、冲突保护和恢复后的实例身份。
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let mut lib = Library::open(root.to_owned())?;
    let path = root.join("instances/休眠验证");
    let game = path.join("minecraft");
    fs::create_dir_all(path.join(".minecraft"))?;
    io::write_json(&path.join("version.json"), &json!({"id":"1.21.1"}))?;
    stage_instance(&path, "休眠验证", "1.21.1")?;
    io::move_directory(&path.join(".minecraft"), &game)?;
    fs::create_dir_all(game.join("saves/存档"))?;
    fs::create_dir(game.join("mods"))?;
    let file = game.join("saves/存档/level.dat");
    let bytes = vec![73; 200_000];
    fs::write(&file, &bytes)?;
    lib.scan()?;
    let first = lib.instances[0].clone();
    let job = || Job::new(&egui::Context::default(), "验证休眠");
    change(root, &first, &job())?;
    lib.scan()?;
    let asleep = lib.instances[0].clone();
    assert!(asleep.sleeping() && !game.exists() && asleep.game_dir() == game);
    assert!(asleep.same_directory(&first) && asleep.sleep_sizes().unwrap().0 == bytes.len() as u64);
    // 模拟外部程序在休眠期间重新创建同名目录，不允许覆盖它或丢弃归档。
    fs::create_dir(&game)?;
    fs::write(game.join("external"), b"keep")?;
    assert!(change(root, &asleep, &job()).is_err());
    assert_eq!(fs::read(game.join("external"))?, b"keep");
    io::move_directory(&game, &root.join("conflict"))?;
    change(root, &asleep, &job())?;
    lib.scan()?;
    assert!(lib.instances[0] == first && !present(&path));
    assert!(game.join("mods").is_dir());
    assert_eq!(fs::read(file)?, bytes);
    Ok(())
}
