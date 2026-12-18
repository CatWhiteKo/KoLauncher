//! 世界归档只在独立暂存目录中解压或复制。等主线程重新核对实例使用状态后，才发布到 saves。
use super::*;
use crate::packs::{instance_stem, safe_relative};
use anyhow::bail;
use std::io::{Read, Write};
use tempfile::{NamedTempFile, TempDir};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const MAX_FILES: usize = 150_000;
const MAX_BYTES: u64 = 64 * 1024 * 1024 * 1024;

/// 所有目标按原名新建。即使系统忽略大小写或折叠 Unicode 形式，也不会覆盖前一个文件。
fn copy(
    input: &mut impl Read,
    output: &mut impl Write,
    expected: u64,
    remaining: &mut u64,
    job: &Job,
) -> Result<()> {
    ensure!(expected <= *remaining, "世界体积超过 64 GiB。");
    let mut buffer = [0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        job.check()?;
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        done += n as u64;
        ensure!(done <= expected, "复制过程中世界文件大小发生变化。");
        output.write_all(&buffer[..n])?;
    }
    ensure!(done == expected, "世界文件未完整复制。");
    *remaining -= done;
    Ok(())
}

fn create(root: &Path, name: &str) -> Result<fs::File> {
    ensure!(safe_relative(name), "世界内含不安全的文件名。");
    let path = root.join(name);
    fs::create_dir_all(path.parent().context("世界目录无效。")?)?;
    Ok(fs::File::create_new(path)?)
}

/// 仅接受常规文件和目录。跳过 session.lock，玩家导入后由游戏重新获取会话锁。
pub(in crate::settings) fn visit(
    root: &Path,
    job: &Job,
    mut accept: impl FnMut(&str, &mut fs::File, u64) -> Result<()>,
) -> Result<()> {
    let (_guard, _) = identify_directory(root)?;
    // 选择器可能在屏幕上停留很久。重新确认目录内仍有世界入口，不能把空目录当作成功备份。
    ensure!(
        exists(&root.join("level.dat"), false)?,
        "请选择含有 level.dat 的世界目录。"
    );
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(root).follow_links(false).min_depth(1) {
        job.check()?;
        let entry = entry?;
        let info = fs::symlink_metadata(entry.path())?;
        ensure!(
            io::regular(&info) && (info.is_dir() || info.is_file()),
            "世界中有链接或非常规文件，已停止复制。"
        );
        if info.is_dir() {
            continue;
        }
        let path = entry.into_path();
        let name = path
            .strip_prefix(root)?
            .to_str()
            .context("存档文件名不是 UTF-8。")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        ensure!(safe_relative(&name), "存档文件名无效，无法安全复制。");
        if name != "session.lock" {
            ensure!(files.len() < MAX_FILES, "存档文件数量过多。");
            files.push((path, name, info.len()));
        }
    }
    let total = files.len();
    for (i, (path, name, size)) in files.into_iter().enumerate() {
        job.check()?;
        ensure!(exists(&path, false)?, "世界文件已变化。");
        let mut file = fs::File::open(path)?;
        accept(&name, &mut file, size)?;
        job.progress("复制世界文件", i + 1, total);
    }
    Ok(())
}

/// 整个 ZIP 只导入一个世界，允许 level.dat 位于根目录或独立子目录。拒绝嵌套路径穿越和特殊文件。
pub(in crate::settings) fn unzip(path: &Path, root: &Path, job: &Job) -> Result<()> {
    ensure!(exists(path, false)?, "找不到世界压缩包。");
    let mut archive = ZipArchive::new(fs::File::open(path)?).context("无效的 ZIP 压缩包。")?;
    let count = archive.len();
    ensure!(count <= MAX_FILES, "ZIP 中的文件过多。");
    let mut folder = None;
    for i in 0..count {
        job.check()?;
        let entry = archive.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let name =
            std::str::from_utf8(entry.name_raw()).context("请使用 UTF-8 编码的世界压缩包。")?;
        let mode = entry.unix_mode().unwrap_or(0) & 0o170000;
        ensure!(
            safe_relative(name)
                && matches!(mode, 0 | 0o100000)
                && !entry.is_symlink()
                && !entry.encrypted(),
            "ZIP 包含不安全的文件或链接。"
        );
        if name == "level.dat" || name.ends_with("/level.dat") {
            ensure!(folder.is_none(), "压缩包里有多个世界，请选择单个世界导入。");
            folder = Some(name[..name.len() - "level.dat".len()].to_owned());
        }
    }
    let prefix = folder.context("压缩包内没有找到 level.dat。")?;
    let mut remaining = MAX_BYTES;
    for i in 0..count {
        job.check()?;
        let mut entry = archive.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let name = std::str::from_utf8(entry.name_raw())?;
        let Some(relative) = name.strip_prefix(&prefix) else {
            continue;
        };
        if relative == "session.lock" {
            continue;
        }
        let mut out = create(root, relative)?;
        let size = entry.size();
        copy(&mut entry, &mut out, size, &mut remaining, job)?;
        job.progress("解压世界文件", i + 1, count);
    }
    Ok(())
}

pub(in crate::settings) enum Transfer {
    Import(TempDir, String),
    Backup(NamedTempFile, PathBuf),
}

pub(super) fn import(item: &Instance, zip: bool, job: &Job) -> Result<Option<Transfer>> {
    let picker = rfd::FileDialog::new().set_title("导入世界");
    let path = if zip {
        picker.add_filter("世界压缩包", &["zip"]).pick_file()
    } else {
        picker.pick_folder()
    };
    let Some(path) = path else { return Ok(None) };
    stage_world(item, &path, zip, None, job)
}

/// 制作副本和外部导入共用路径校验、容量限制和无覆盖发布。保留原世界内部的名称及其他 NBT 数据。
pub(super) fn duplicate(
    item: &Instance,
    world: &Path,
    id: crate::library::DirectoryId,
    job: &Job,
) -> Result<Option<Transfer>> {
    let _guard = guard(item)?;
    let _saves = identify_directory(&item.game_dir().join("saves"))?;
    let (_source, current) = identify_directory(world)?;
    ensure!(current == id, "世界目录已变化，请刷新后再复制。");
    let name = world
        .file_name()
        .context("世界目录无效。")?
        .to_string_lossy();
    stage_world(item, world, false, Some(format!("{name} - 副本")), job)
}

fn stage_world(
    item: &Instance,
    path: &Path,
    zip: bool,
    copy_name: Option<String>,
    job: &Job,
) -> Result<Option<Transfer>> {
    job.check()?;
    let _guard = guard(item)?;
    // 暂存与正式存档位于同一磁盘，未验证完成的世界不会出现在游戏存档列表中。
    let stage = tempfile::Builder::new()
        .prefix(".ko-world-")
        .tempdir_in(&item.path)?;
    if zip {
        unzip(path, stage.path(), job)?;
    } else {
        ensure!(
            !stage
                .path()
                .canonicalize()?
                .starts_with(path.canonicalize()?),
            "请选择单个世界目录。"
        );
        let mut remaining = MAX_BYTES;
        visit(path, job, |name, input, size| {
            let mut out = create(stage.path(), name)?;
            copy(input, &mut out, size, &mut remaining, job)
        })?;
    }
    job.check()?;
    let info = worlds::metadata(stage.path()).context("无法识别导入的世界数据。")?;
    let title = if let Some(name) = copy_name {
        name
    } else if info.name.is_empty() {
        path.file_stem()
            .context("世界没有目录名称。")?
            .to_string_lossy()
            .into_owned()
    } else {
        info.name
    };
    Ok(Some(Transfer::Import(stage, instance_stem(&title))))
}

/// 备份由用户选择目标位置，文件完整同步后再发布。禁止将新 ZIP 放入正在备份的世界内。
pub(super) fn backup(item: &Instance, world: &Path, job: &Job) -> Result<Option<Transfer>> {
    let name = world
        .file_name()
        .context("没有世界名称。")?
        .to_string_lossy();
    let Some(mut path) = rfd::FileDialog::new()
        .set_title("导出世界备份")
        .set_file_name(format!("{name}.zip"))
        .add_filter("世界备份", &["zip"])
        .save_file()
    else {
        return Ok(None);
    };
    if path.extension().is_none() {
        path.set_extension("zip");
    }
    job.check()?;
    let _guard = guard(item)?;
    let _saves = identify_directory(&item.game_dir().join("saves"))?;
    let destination = path.parent().context("备份位置无效。")?;
    ensure!(
        !destination
            .canonicalize()?
            .starts_with(world.canonicalize()?),
        "备份 ZIP 不能放在当前世界目录内。"
    );
    ensure!(!exists(&path, false)?, "目标文件已存在，请选择新的文件名。");
    let mut temp = NamedTempFile::new_in(destination)?;
    let mut writer = ZipWriter::new(temp.as_file_mut());
    let mut remaining = MAX_BYTES;
    visit(world, job, |name, input, size| {
        let options = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .large_file(size > u32::MAX as u64);
        writer.start_file(name, options)?;
        copy(input, &mut writer, size, &mut remaining, job)
    })?;
    writer.finish()?.sync_all()?;
    Ok(Some(Transfer::Backup(temp, path)))
}

impl Transfer {
    /// 只有实例仍处于空闲且指向原目录时才可提交；同名世界追加编号，绝不替换玩家存档。
    pub(in crate::settings) fn finish(self, item: &Instance) -> Result<String> {
        let _guard = guard(item)?;
        match self {
            Self::Backup(temp, path) => {
                temp.persist_noclobber(&path)
                    .context("无法发布备份，目标可能已存在。")?;
                Ok(format!("备份已导出至 {}", path.display()))
            }
            Self::Import(stage, stem) => {
                let folder = item.game_dir().join("saves");
                if !exists(&folder, true)? {
                    fs::create_dir(&folder)?;
                }
                let _folder = identify_directory(&folder)?;
                for i in 1..=9999 {
                    let name = if i == 1 {
                        stem.clone()
                    } else {
                        format!("{stem} ({i})")
                    };
                    let target = folder.join(&name);
                    if target.try_exists()? {
                        continue;
                    }
                    io::move_directory(stage.path(), &target)?;
                    let _ = stage.keep();
                    return Ok(format!("已导入 {name}"));
                }
                bail!("同名世界过多，无法找到可用的目录名。")
            }
        }
    }
}

/// 验证用户连续制作副本时，源世界及已有副本不被覆盖，游戏的会话锁不带入新目录。
#[cfg(test)]
#[test]
fn copy_world_keeps_original_and_previous_copy() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().join("instances/local");
    let saves = dir.join(".minecraft/saves");
    let world = saves.join("One");
    fs::create_dir_all(&world)?;
    let level = b"\x0a\0\0\x0a\0\x04Data\x08\0\x09LevelName\0\x05Earth\0\0";
    fs::write(world.join("level.dat"), level)?;
    fs::write(world.join("session.lock"), b"lock")?;
    io::write_json(&dir.join("version.json"), &serde_json::json!({"id":"1.21"}))?;
    crate::library::stage_instance(&dir, "local", "1.21")?;
    let lib = crate::library::Library::open(temp.path().to_owned())?;
    let item = lib.instance("local").unwrap();
    let id = identify_directory(&world)?.1;
    let job = Job::new(&Context::default(), "复制世界");
    for name in ["One - 副本", "One - 副本 (2)"] {
        duplicate(item, &world, id, &job)?.unwrap().finish(item)?;
        let path = saves.join(name);
        assert_eq!(fs::read(path.join("level.dat"))?, level);
        assert!(!path.join("session.lock").try_exists()?);
    }
    assert_eq!(fs::read(world.join("session.lock"))?, b"lock");
    assert_eq!(fs::read(world.join("level.dat"))?, level);
    Ok(())
}
