//! 在常见备份目录中只读发现完整世界 ZIP。识别依据是包内唯一的 level.dat，文件名不决定归属。
use super::*;
use crate::packs::safe_relative;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone)]
pub(super) struct External {
    pub path: PathBuf,
    modified: SystemTime,
    bytes: u64,
}

impl External {
    // 外部备份可能在查看期间被模组轮换。解压前后核对目录链、大小及修改时间。
    pub fn check(&self, game: &Path) -> Result<()> {
        let mut root = game.to_owned();
        for part in self
            .path
            .parent()
            .context("备份目录无效。")?
            .strip_prefix(game)?
            .components()
        {
            ensure!(
                matches!(part, std::path::Component::Normal(_)),
                "备份目录无效。"
            );
            root.push(part);
            ensure!(exists(&root, true)?, "备份目录已变化。");
        }
        ensure!(exists(&self.path, false)?, "找不到外部备份。");
        let meta = fs::symlink_metadata(&self.path)?;
        ensure!(
            meta.len() == self.bytes && meta.modified()? == self.modified,
            "外部备份已变化，请刷新。"
        );
        Ok(())
    }
}

fn inspect(path: PathBuf, selected: Option<&Selected>, job: &Job) -> Result<Option<Row>> {
    let meta = fs::symlink_metadata(&path)?;
    ensure!(io::regular(&meta) && meta.is_file(), "备份不是常规文件。");
    let modified = meta.modified()?;
    let mut zip = zip::ZipArchive::new(fs::File::open(&path)?)?;
    ensure!(zip.len() <= 150_000, "ZIP 中的文件过多。");
    let mut level = None;
    let mut folder = String::new();
    // 预览直接遍历中央目录，避免数万个区域文件逐一寻址。恢复前 archive::unzip
    // 仍会独立检查每个成员的原始名称、加密、链接、数量和总字节数。
    for name in zip.file_names() {
        job.check()?;
        if name.ends_with('/') {
            continue;
        }
        ensure!(safe_relative(name), "压缩包成员路径不安全。");
        if name == "level.dat" || name.ends_with("/level.dat") {
            ensure!(level.is_none(), "ZIP 内含多个世界。");
            level = Some(name.to_owned());
            folder = name.rsplit('/').nth(1).unwrap_or_default().to_owned();
        }
    }
    let Some(name) = level else { return Ok(None) };
    let entry = zip.by_name(&name)?;
    ensure!(
        entry.name_raw() == name.as_bytes()
            && !entry.encrypted()
            && !entry.is_symlink()
            && matches!(entry.unix_mode().unwrap_or(0) & 0o170000, 0 | 0o100000),
        "压缩包世界入口不安全。"
    );
    ensure!(entry.size() <= 32 << 20, "level.dat 过大。");
    let mut bytes = Vec::new();
    entry.take((32 << 20) + 1).read_to_end(&mut bytes)?;
    let info = decode_metadata(bytes)?;
    if let Some(target) = selected {
        // 同名不同种子不自动归入某个世界，仍能在实例的全部备份中独立恢复。
        if (target.valid && target.key.seed.zip(info.seed).is_some_and(|(a, b)| a != b))
            || (folder != target.key.folder && (info.name.is_empty() || info.name != target.title))
        {
            return Ok(None);
        }
    }
    let created = i64::try_from(modified.duration_since(UNIX_EPOCH)?.as_millis())?;
    Ok(Some(Row {
        created,
        title: info.name,
        folder,
        version: info.version,
        played: info.time,
        ticks: info.ticks,
        bytes: meta.len(),
        added: None,
        automatic: false,
        pinned: false,
        pinnable: false,
        icon: None,
        picture: Picture::default(),
        source: Source::Zip(External {
            path,
            modified,
            bytes: meta.len(),
        }),
    }))
}

pub(super) fn scan(
    game: &Path,
    selected: Option<&Selected>,
    view: &mut View,
    job: &Job,
) -> Result<()> {
    // 原版、FTB Backups 和 Simple Backups 常见的按日期、世界名分层布局。
    for folder in [
        "backups",
        "simplebackups",
        "ftbbackups",
        "ftbbackups2",
        "backup",
    ] {
        let root = game.join(folder);
        match exists(&root, true) {
            Ok(true) => (),
            Ok(false) => continue,
            Err(e) => {
                view.warn(e);
                continue;
            }
        }
        let walk = walkdir::WalkDir::new(&root)
            .follow_links(false)
            .max_depth(4);
        for item in walk
            .into_iter()
            .filter_entry(|e| fs::symlink_metadata(e.path()).is_ok_and(|m| io::regular(&m)))
        {
            job.check()?;
            let entry = match item {
                Ok(entry) => entry,
                Err(e) => {
                    view.warn(e.into());
                    continue;
                }
            };
            if !entry.file_type().is_file()
                || !entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
            {
                continue;
            }
            job.progress("识别外部世界备份", 0, 0);
            match inspect(entry.path().to_owned(), selected, job) {
                Ok(Some(row)) => view.rows.push(row),
                Ok(None) => (),
                Err(e) => view.warn(e.context(entry.path().display().to_string())),
            }
        }
    }
    job.check()
}
