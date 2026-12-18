//! 退出后由旧程序的私有副本接手，重新验签，按发布脚本的清单逐项更换。所有备份同卷保留。
use super::*;
use crate::library::identify_directory;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    process::Command,
    sync::Once,
    thread,
    time::Instant,
};

const PREFIX: &str = ".ko-update-";
const HELPER: &str = "--ko-apply-release";
const FIRST: &str = "--ko-first-frame";
const EXE: &str = if cfg!(windows) {
    "KoLauncher.exe"
} else if cfg!(target_os = "macos") {
    "KoLauncher.app/Contents/MacOS/KoLauncher"
} else {
    "kolauncher"
};
const RUNNER: &str = if cfg!(windows) {
    "ko-apply.exe"
} else {
    "ko-apply"
};

pub(super) fn layout(base: &Path) -> Result<()> {
    ensure!(
        base.join(EXE).canonicalize().ok() == Some(std::env::current_exe()?.canonicalize()?),
        "请恢复官方程序名与目录结构后更新。"
    );
    Ok(())
}
fn runtime(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    cfg!(windows)
        && lower.ends_with(".dll")
        && ["vcruntime", "msvcp1", "concrt1", "vccorlib", "vcomp1"]
            .iter()
            .any(|p| lower.starts_with(p))
}
fn regular(path: &Path) -> Result<()> {
    let info = fs::symlink_metadata(path)?;
    ensure!(
        info.is_file() && io::regular(&info),
        "更新目标不是普通文件。"
    );
    Ok(())
}
/// 副本用独占创建，遇到被占用的名称直接失败，避免覆盖原始文件或跟随已有链接。
fn copy_new(from: &Path, to: &Path) -> Result<()> {
    regular(from)?;
    let mut input = File::open(from)?;
    let mut output = File::create_new(to)?;
    let metadata = input.metadata()?;
    ensure!(
        std::io::copy(&mut input, &mut output)? == metadata.len(),
        "无法完整复制更新工具。"
    );
    #[cfg(unix)]
    output.set_permissions(metadata.permissions())?;
    output.sync_all()?;
    Ok(())
}
/// 只将本次明确确认的安装任务交给副本，交接路径从当前程序推导，命令行不接受目标路径。
pub(crate) fn handoff() -> Result<()> {
    let Some(package) = PENDING.lock().expect("更新交接锁异常").take() else {
        return Ok(());
    };
    let base = io::launcher_dir()?;
    layout(&base)?;
    let folder = package.folder.path();
    ensure!(folder.parent() == Some(base.as_path()), "更新目录已变化。");
    let _guard = identify_directory(folder)?;
    let helper = folder.join(RUNNER);
    copy_new(&std::env::current_exe()?, &helper)?;
    // Windows 便携发行包可能自带 VC 运行库，辅助进程也需要本地副本。
    #[cfg(windows)]
    for entry in fs::read_dir(&base)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(runtime) {
            copy_new(&entry.path(), &folder.join(entry.file_name()))?;
        }
    }
    Command::new(&helper)
        .current_dir(folder)
        .arg(HELPER)
        .arg(package.version.to_string())
        .spawn()
        .context("无法启动更新进程，旧版保持不变。")?;
    // 副本运行及回退所需的文件必须在父进程退出后继续存在。
    let _ = package.folder.keep();
    Ok(())
}
fn folder_name(s: &str) -> bool {
    s.strip_prefix(PREFIX).is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_alphanumeric())
    })
}
/// 新程序首帧到达才写入本次交接专用的空文件。路径只能是同级临时目录内唯一的随机标识。
pub(crate) fn ready() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if !restarting() {
            return;
        }
        let signal = || -> Result<()> {
            let mut args = std::env::args_os().skip(2);
            let name = args
                .next()
                .and_then(|v| v.into_string().ok())
                .filter(|v| folder_name(v))
                .context("更新标识无效。")?;
            let id = args
                .next()
                .and_then(|v| v.into_string().ok())
                .context("启动标识无效。")?;
            let dir = io::launcher_dir()?.join(name);
            let _guard = identify_directory(&dir)?;
            File::create_new(dir.join(uuid::Uuid::parse_str(&id)?.to_string()))?;
            Ok(())
        };
        if let Err(error) = signal() {
            eprintln!("无法报告启动完成，{error:#}");
        }
    });
}
pub(crate) fn restarting() -> bool {
    std::env::args_os().nth(1).is_some_and(|arg| arg == FIRST)
}

/// 归档必须符合项目维护的发行结构。拒绝额外文件、同名项、链接、绝对路径与父目录。
fn allowed(name: &str) -> bool {
    if !crate::packs::safe_relative(name) {
        return false;
    }
    if cfg!(target_os = "macos") {
        return matches!(
            name,
            "KoLauncher.app/Contents/Info.plist"
                | "KoLauncher.app/Contents/Resources/ko.icns"
                | "KoLauncher.app/Contents/Resources/PRIVACY.md"
                | "KoLauncher.app/Contents/Resources/THIRD_PARTY.md"
                | "KoLauncher.app/Contents/Resources/THIRD_PARTY_NOTICES.txt"
                | "KoLauncher.app/Contents/_CodeSignature/CodeResources"
        ) || name == EXE;
    }
    !name.contains('/')
        && (name == EXE
            || runtime(name)
            || matches!(
                name,
                "PRIVACY.md" | "THIRD_PARTY.md" | "THIRD_PARTY_NOTICES.txt"
            ))
}
struct Payload<'a> {
    root: &'a Path,
    files: Vec<String>,
    size: u64,
}
impl Payload<'_> {
    fn add(&mut self, raw: &str, size: u64, mut source: impl Read) -> Result<()> {
        let name = if cfg!(target_os = "macos") {
            raw
        } else {
            raw.strip_prefix("KoLauncher/")
                .context("无效的发布目录。")?
        };
        ensure!(
            allowed(name)
                && !self
                    .files
                    .iter()
                    .any(|other| other.eq_ignore_ascii_case(name)),
            "发布包有重复或未授权的文件。"
        );
        self.size = self.size.checked_add(size).context("发布包过大。")?;
        ensure!(size > 0 && self.size <= 2 * MAX, "解压大小异常。");
        io::space::require(self.root, size)?;
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().context("无法定位发布目录。")?)?;
        let mut target = File::create_new(&path)?;
        ensure!(
            std::io::copy(&mut source.by_ref().take(size + 1), &mut target)? == size,
            "解压内容不完整。"
        );
        #[cfg(unix)]
        if name == EXE {
            use std::os::unix::fs::PermissionsExt;
            target.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        target.sync_all()?;
        self.files.push(name.to_owned());
        Ok(())
    }
}
fn extract(bytes: &[u8], next: &Path) -> Result<Vec<String>> {
    let mut payload = Payload {
        root: next,
        files: Vec::new(),
        size: 0,
    };
    if cfg!(target_os = "linux") {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(Cursor::new(bytes)));
        for entry in archive.entries()? {
            let member = entry?;
            let kind = member.header().entry_type();
            if kind.is_dir() {
                continue;
            }
            ensure!(kind.is_file(), "不接受链接或特殊文件。");
            let name = member.path()?.into_owned();
            payload.add(
                name.to_str().context("发布包文件名无效。")?,
                member.size(),
                member,
            )?;
        }
    } else {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
        for i in 0..archive.len() {
            let member = archive.by_index(i)?;
            if member.is_dir()
                || (cfg!(target_os = "macos") && member.name().starts_with("__MACOSX/"))
            {
                continue;
            }
            ensure!(
                member.is_file() && !member.is_symlink(),
                "不接受链接或特殊文件。"
            );
            let name = member.name().to_owned();
            payload.add(&name, member.size(), member)?;
        }
    }
    ensure!(
        payload.files.iter().any(|name| name == EXE),
        "发布包缺少启动器程序。"
    );
    if cfg!(target_os = "macos") {
        // 保持应用包原有签名边界，整体切换，避免二进制与 Info.plist 版本混用。
        ensure!(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(next.join("KoLauncher.app"))
                .status()?
                .success(),
            "macOS 应用包签名验证失败。"
        );
        return Ok(vec!["KoLauncher.app".to_owned()]);
    }
    // 先替换依赖和许可文件，最后切换启动器入口。
    payload.files.sort_by_key(|s| s == EXE);
    Ok(payload.files)
}

/// 每个动作后立即登记反向移动。回退时将失败版本放回暂存区，保留用户目录及旧文件。
fn publish(
    base: &Path,
    folder: &Path,
    files: &[String],
    start: impl FnOnce() -> Result<()>,
    before_restore: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let previous = folder.join("previous");
    fs::create_dir(&previous)?;
    let mut moves = Vec::<(PathBuf, PathBuf)>::new();
    let mut relocate = |from: PathBuf, to: PathBuf| -> Result<()> {
        ensure!(
            matches!(fs::symlink_metadata(&to),Err(err) if err.kind()==std::io::ErrorKind::NotFound),
            "更新目标已存在。"
        );
        fs::rename(&from, &to)?;
        moves.push((to, from));
        Ok(())
    };
    let result = (|| -> Result<()> {
        for name in files {
            let target = base.join(name);
            if target.try_exists()? {
                if cfg!(target_os = "macos") && name == "KoLauncher.app" {
                    identify_directory(&target)?;
                } else {
                    regular(&target)?;
                }
                relocate(target.clone(), previous.join(name))?;
            }
            relocate(folder.join("next").join(name), target)?;
        }
        start()
    })();
    if let Err(error) = result {
        // 新版刚退出时，另一启动器有可能已抢先获得锁。此时不能移动正在使用的文件。
        before_restore()
            .with_context(|| format!("无法独占更新目录，保留备份 {}。", previous.display()))?;
        for (from, to) in moves.into_iter().rev() {
            ensure!(
                !to.try_exists()?,
                "回退目标被占用，已保留旧版 {}。",
                previous.display()
            );
            fs::rename(from, to)
                .with_context(|| format!("回退中断，旧版位于 {}，{error:#}", previous.display()))?;
        }
        return Err(error).context("启动器更新失败，已恢复旧版。");
    }
    Ok(())
}

fn apply() -> Result<()> {
    let exe = std::env::current_exe()?;
    let folder = exe.parent().context("更新目录无效。")?;
    let base = folder.parent().context("启动器目录无效。")?;
    let name = folder
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| folder_name(s))
        .context("请从启动器确认更新。")?;
    ensure!(exe == folder.join(RUNNER), "更新进程路径异常。");
    let version = Version::parse(
        &std::env::args_os()
            .nth(2)
            .and_then(|v| v.into_string().ok())
            .context("版本号无效。")?,
    )?;
    ensure!(newer(&version)?, "拒绝已安装版本或更早版本。");
    let _folder = identify_directory(folder)?;
    let _base = identify_directory(base)?;
    // 辅助进程与原程序版本必须一致，防止遗留目录在后续版本上重新执行更新。
    let original = base.join(EXE);
    regular(&original)?;
    ensure!(
        io::read_limited(&original, MAX)? == io::read_limited(&exe, MAX)?,
        "启动器已被更换，停止更新。"
    );
    // 只解压已验签的内存字节，避免校验后再次打开期间被置换。
    let archive = filename(&version)?;
    let digest = verify::expected(
        &hex::decode(verify::PUBLIC_KEY)?,
        &io::read_limited(&folder.join("SHA256SUMS"), 16384)?,
        &io::read_limited(&folder.join("SHA256SUMS.sig"), 64)?,
        &archive,
        verify::target()?,
    )?;
    let data = io::read_limited(&folder.join(archive), MAX)?;
    ensure!(
        Sha256::digest(&data)[..] == digest,
        "更新包的 SHA-256 不符。"
    );
    let next = folder.join("next");
    fs::create_dir(&next)?;
    let files = extract(&data, &next)?;
    // 原进程释放实例锁后才能开始替换。其他启动器占用时停止，保持玩家数据不变。
    let lock_path = base.join("data/launcher.lock");
    let _data = identify_directory(&base.join("data"))?;
    regular(&lock_path)?;
    let lock = File::options().read(true).write(true).open(lock_path)?;
    lock.try_lock().context("启动器仍被占用。")?;
    let token = uuid::Uuid::new_v4().to_string();
    let marker = folder.join(&token);
    let released = std::cell::Cell::new(false);
    publish(
        base,
        folder,
        &files,
        || {
            lock.unlock()?;
            released.set(true);
            let mut child = Command::new(&original)
                .current_dir(base)
                .args([FIRST, name, &token])
                .spawn()
                .context("新版无法启动。")?;
            let start = Instant::now();
            loop {
                if marker.is_file() {
                    return Ok(());
                }
                if let Some(status) = child.try_wait()? {
                    anyhow::bail!("新版未能完成启动，{status}。");
                }
                // 系统繁忙时保持正在启动的应用继续运行，避免强制结束或改动被占用的文件。
                if start.elapsed() > Duration::from_secs(60) {
                    eprintln!("未收到首帧确认，保留上版备份。");
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(180));
            }
        },
        || {
            if released.get() {
                lock.try_lock().context("启动器目录已被占用。")?;
            }
            Ok(())
        },
    )
}
pub(crate) fn run_helper() -> bool {
    if std::env::args_os().nth(1).is_none_or(|arg| arg != HELPER) {
        return false;
    }
    if let Err(error) = apply() {
        eprintln!("更新启动器失败，{error:#}");
        rfd::MessageDialog::new()
            .set_title("KoLauncher")
            .set_level(rfd::MessageLevel::Error)
            .set_description(format!("{error:#}"))
            .show();
    }
    true
}

#[test]
fn rollback_keeps_user_data() -> Result<()> {
    // 只通过临时文件和失败回调模拟替换，不执行任何真实程序。
    let scratch = tempfile::tempdir()?;
    let root = scratch.path();
    let stage = root.join("stage");
    fs::create_dir_all(stage.join("next"))?;
    fs::create_dir(root.join("data"))?;
    fs::write(root.join("data/user"), b"save")?;
    for file in ["one", "two"] {
        fs::write(root.join(file), b"old")?;
        fs::write(stage.join("next").join(file), b"new")?;
    }
    let result = publish(
        root,
        &stage,
        &["one".into(), "two".into()],
        || anyhow::bail!("模拟启动失败"),
        || Ok(()),
    );
    assert!(result.is_err());
    for file in ["one", "two"] {
        assert_eq!(fs::read(root.join(file))?, b"old");
    }
    assert_eq!(fs::read(root.join("data/user"))?, b"save");
    assert!(
        !allowed("../data/world") && !allowed("config/launcher.json") && !allowed("java/bin/java")
    );
    assert!(allowed(EXE));
    assert!(!newer(&Version::parse(CURRENT)?)?);
    Ok(())
}
