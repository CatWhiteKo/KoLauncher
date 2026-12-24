//! 路径只来自本次扫描。编辑器不接受任意绝对路径，历史记录也不能指定恢复目的地。
use super::syntax::Format;
use crate::{
    io,
    job::Job,
    library::{Instance, identify_directory},
};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
};

// 原文编辑器需要同时持有撤销栈、语法树和排版结果，超出限制时不截断文件。
pub(super) const LIMIT: usize = 1024 * 1024;

pub(super) struct Entry {
    pub path: PathBuf,
    pub label: String,
    pub bytes: u64,
}

pub(super) struct Version {
    pub label: String,
    pub bytes: u64,
    name: String,
    digest: String,
}

/// 游戏目录和所有中间层逐级打开。Windows 持有这些句柄直到读写完成，阻止目录被换成联接。
fn parents(item: &Instance, path: &Path) -> Result<Vec<File>> {
    ensure!(Format::of(path).is_some(), "不支持此配置格式。");
    let mut handles = Vec::new();
    let mut dir = item.game_dir();
    handles.push(identify_directory(&dir)?.0);
    dir.push("config");
    handles.push(identify_directory(&dir)?.0);
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        ensure!(matches!(part, Component::Normal(_)), "配置路径无效。");
        #[cfg(windows)]
        ensure!(
            !part.as_os_str().to_string_lossy().contains(':'),
            "配置路径无效。"
        );
        dir.push(part);
        if parts.peek().is_some() {
            handles.push(identify_directory(&dir)?.0);
        }
    }
    Ok(handles)
}

/// 只枚举文件名和大小；被选中的文件才读取正文，搜索路径不会触发全盘内容索引。
pub(super) fn scan(item: &Instance, job: &Job) -> Result<Vec<Entry>> {
    let _guard = item.cover_guard()?;
    let game = item.game_dir();
    let _game = identify_directory(&game)?;
    let root = game.join("config");
    if !root.try_exists()? {
        return Ok(Vec::new());
    }
    let _root = identify_directory(&root)?;
    let mut entries = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(folder) = pending.pop() {
        job.check()?;
        let dir = root.join(&folder);
        let _dir = identify_directory(&dir)?;
        for child in fs::read_dir(dir)? {
            job.check()?;
            let child = child?;
            let path = folder.join(child.file_name());
            let Some(label) = path.to_str().filter(|s| !s.contains(char::is_control)) else {
                continue;
            };
            let meta = fs::symlink_metadata(child.path())?;
            if !io::regular(&meta) {
                continue;
            }
            if meta.is_dir() && path.components().count() < 32 {
                pending.push(path);
            } else if meta.is_file() && Format::of(&path).is_some() {
                entries.push(Entry {
                    label: label.replace(std::path::MAIN_SEPARATOR, "/"),
                    path,
                    bytes: meta.len(),
                });
            }
        }
    }
    entries.sort_by_cached_key(|e| e.label.to_lowercase());
    Ok(entries)
}

/// 打开最后一级时也禁止跟随链接，再用实际句柄核对文件类型，避免检查与读取之间被替换。
fn read_bytes(path: &Path) -> Result<Vec<u8>> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(io::regular(&meta) && meta.is_file(), "配置必须是普通文件。");
    ensure!(meta.len() <= LIMIT as u64, "此文件超过 1 MiB，已禁止编辑。");
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT, "读取时文件已超出限制。");
    Ok(bytes)
}

pub(super) fn read(item: &Instance, relative: &Path) -> Result<String> {
    let _guard = item.cover_guard()?;
    let _chain = parents(item, relative)?;
    decode(read_bytes(&item.game_dir().join("config").join(relative))?)
}

fn decode(bytes: Vec<u8>) -> Result<String> {
    ensure!(!bytes.contains(&0), "文件含零字节，无法作为文本编辑。");
    String::from_utf8(bytes).context("配置不是 UTF-8 文本，已禁止改写。")
}

/// 历史放在游戏和实例之外，避免模组扫描到副本，也避免打包实例时意外附带旧凭据。
/// 目录键同时绑定实例身份、游戏目录名及相对路径，不以配置里的文字拼接目录。
fn archive(
    root: &Path,
    item: &Instance,
    relative: &Path,
    create: bool,
) -> Result<Option<(PathBuf, Vec<File>)>> {
    let mut handles = vec![identify_directory(root)?.0];
    let mut hash = Sha256::new();
    hash.update(item.uuid.as_bytes());
    hash.update([0]);
    hash.update(
        item.game_dir()
            .strip_prefix(&item.path)?
            .join("config")
            .join(relative)
            .as_os_str()
            .as_encoded_bytes(),
    );
    let mut dir = root.to_owned();
    for name in ["config-history", &hex::encode(hash.finalize())] {
        dir.push(name);
        match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if !create {
                    return Ok(None);
                }
                fs::create_dir(&dir)?;
            }
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
        handles.push(identify_directory(&dir)?.0);
    }
    Ok(Some((dir, handles)))
}

/// 时间只用于显示和排序。加载版本时重新核对摘要，绝不将临时文件当成历史。
pub(super) fn history(root: &Path, item: &Instance, relative: &Path) -> Result<Vec<Version>> {
    let _guard = item.cover_guard()?;
    let Some((dir, _handles)) = archive(root, item, relative, false)? else {
        return Ok(Vec::new());
    };
    let mut rows = vec![];
    for child in fs::read_dir(dir)? {
        let child = child?;
        let Ok(name) = child.file_name().into_string() else {
            continue;
        };
        let Some((when, digest)) = name.strip_suffix(".bak").and_then(|s| s.split_once('-')) else {
            continue;
        };
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let Some(time) = when
            .parse()
            .ok()
            .and_then(|ms| Timestamp::from_millisecond(ms).ok())
        else {
            continue;
        };
        let meta = fs::symlink_metadata(child.path())?;
        if meta.is_file() && io::regular(&meta) {
            rows.push(Version {
                label: time.strftime("%Y-%m-%d %H:%M:%S UTC").to_string(),
                bytes: meta.len(),
                digest: digest.to_owned(),
                name,
            });
        }
    }
    rows.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(rows)
}

pub(super) fn preview(
    root: &Path,
    item: &Instance,
    relative: &Path,
    version: &Version,
) -> Result<String> {
    let _guard = item.cover_guard()?;
    let (dir, _handles) = archive(root, item, relative, false)?.context("历史目录已移走。")?;
    let bytes = read_bytes(&dir.join(&version.name))?;
    ensure!(
        hex::encode(Sha256::digest(&bytes)) == version.digest,
        "历史记录内容已改变，无法还原。"
    );
    decode(bytes)
}

/// 先在同目录写完候选文件，再保存原件，最后一刻复核磁盘内容。每个环节失败均保留原件。
pub(super) fn replace(
    root: &Path,
    item: &Instance,
    relative: &Path,
    original: &str,
    next: &str,
) -> Result<()> {
    ensure!(
        next.len() <= LIMIT && !next.contains('\0'),
        "配置超过 1 MiB 或含零字节。"
    );
    let _guard = item.cover_guard()?;
    // 组件或游戏目录在外部被切换时，旧页面必须重新打开，不能复用上一份草稿。
    let current = item.read_target(root)?;
    ensure!(
        current.same_directory(item) && current.game_dir() == item.game_dir(),
        "实例目录已改变，请重新打开配置。"
    );
    let _chain = parents(item, relative)?;
    let target = item.game_dir().join("config").join(relative);
    let verify = || -> Result<fs::Permissions> {
        let meta = fs::symlink_metadata(&target)?;
        ensure!(
            meta.is_file() && io::regular(&meta) && !meta.permissions().readonly(),
            "配置已只读或被替换。"
        );
        ensure!(
            read_bytes(&target)? == original.as_bytes(),
            "其他程序已改动配置。请复制草稿后重新读取，避免覆盖外部修改。"
        );
        Ok(meta.permissions())
    };
    let permissions = verify()?;
    let mut temp = tempfile::NamedTempFile::new_in(target.parent().context("配置目录不存在。")?)?;
    temp.write_all(next.as_bytes())?;
    temp.as_file().set_permissions(permissions)?;
    temp.as_file().sync_all()?;

    // 原文按字节备份，包括 BOM、注释、空行与换行风格。恢复本身也经过同一备份流程。
    let (dir, _history) = archive(root, item, relative, true)?.context("历史目录不可用。")?;
    let digest = hex::encode(Sha256::digest(original.as_bytes()));
    let name = format!("{}-{digest}.bak", Timestamp::now().as_millisecond());
    let mut snapshot = tempfile::NamedTempFile::new_in(&dir)?;
    snapshot.write_all(original.as_bytes())?;
    snapshot.as_file().sync_all()?;
    snapshot
        .persist_noclobber(dir.join(name))
        .context("无法建立历史，已取消修改。")?;

    // 备份期间可能发生外部保存，不能仅凭最初的检查直接发布临时文件。
    let _recheck = parents(item, relative)?;
    verify()?;
    temp.persist(&target).context("无法原子替换配置文件。")?;
    Ok(())
}
