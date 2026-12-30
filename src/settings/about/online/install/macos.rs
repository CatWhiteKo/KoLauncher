//! 只在 Finder 中选中安装版应用，拖入「应用程序」及确认替换均由用户完成。
use super::super::t;
use anyhow::{Context, Result, ensure};
use quick_xml::{Reader, escape::unescape, events::Event};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

const HDIUTIL: &str = "/usr/bin/hdiutil";

fn attach_command(image: &Path, requested: &Path) -> Command {
    let mut command = Command::new(HDIUTIL);
    command
        .args(["attach", "-readonly", "-noautoopen", "-plist"])
        .arg("-mountpoint")
        .arg(requested)
        .arg(image);
    command
}

fn reveal_command(app: &Path) -> Command {
    let mut command = Command::new("/usr/bin/open");
    command.arg("-R").arg(app);
    command
}

/// 只认本次 attach 返回的 system-entities。已挂载的映像可能沿用原路径，不能猜测卷名。
fn mount_point(plist: &[u8]) -> Result<PathBuf> {
    let invalid = t(
        "无法确定安装映像的唯一挂载位置，请推出该映像后重试。",
        "Could not identify a single installer volume. Eject the image and try again.",
    );
    let mut reader = Reader::from_str(std::str::from_utf8(plist)?);
    let mut depth = 0usize;
    let mut key = String::new();
    let mut point = None;
    loop {
        match reader.read_event()? {
            Event::Start(tag) => match (depth, tag.name().as_ref()) {
                (0, b"plist") | (1, b"dict") | (3, b"dict") => depth += 1,
                (2, b"key") | (4, b"key") => key = reader.read_text(tag.name())?.into_owned(),
                (2, b"array") if key == "system-entities" => depth += 1,
                (4, b"string") if key == "mount-point" => {
                    let raw = reader.read_text(tag.name())?;
                    let path = unescape(&raw)?;
                    let name = path.strip_prefix("/Volumes/").context(invalid)?;
                    ensure!(
                        point.is_none()
                            && !matches!(name, "" | "." | "..")
                            && !name.contains('/')
                            && !name.contains(char::is_control),
                        invalid
                    );
                    point = Some(PathBuf::from(path.into_owned()));
                }
                _ => {
                    reader.read_to_end(tag.name())?;
                }
            },
            Event::End(_) => depth = depth.checked_sub(1).context(invalid)?,
            Event::Eof => break,
            _ => {}
        }
    }
    ensure!(depth == 0, invalid);
    point.context(invalid)
}

#[cfg(target_os = "macos")]
fn run(command: &mut Command) -> Result<Vec<u8>> {
    use std::{
        io::Read,
        process::Stdio,
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    const LIMIT: u64 = 64 * 1024;
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().expect("已配置系统工具输出管道");
    let (sender, receiver) = mpsc::channel();
    // 同时排空管道和等待进程，避免退出时被写满的管道或继承管道的子进程阻塞。
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = stdout.take(LIMIT + 1).read_to_end(&mut bytes);
        let _ = sender.send(read.map(|_| bytes));
    });
    loop {
        if let Some(status) = child.try_wait()? {
            let tool = Path::new(command.get_program()).display();
            ensure!(status.success(), "{tool}: {status}");
            let remaining = deadline.saturating_duration_since(Instant::now());
            let output = receiver.recv_timeout(remaining)??;
            ensure!(
                output.len() as u64 <= LIMIT,
                t("系统工具输出过长。", "System tool output too large.")
            );
            return Ok(output);
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            anyhow::bail!(t("等待系统工具超时。", "The system tool timed out."));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(target_os = "macos")]
fn reveal(root: &Path, handle: &std::fs::File, version: &semver::Version) -> Result<()> {
    use std::{fs, os::fd::AsRawFd};

    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // 已存在的挂载不一定采用本次请求的只读选项，须通过目录句柄核对实际挂载状态。
    if unsafe { libc::fstatfs(handle.as_raw_fd(), info.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let info = unsafe { info.assume_init() };
    let mounted = info.f_mntonname.map(|byte| byte as u8);
    ensure!(
        info.f_flags & libc::MNT_RDONLY as u32 != 0
            && mounted.split(|byte| *byte == 0).next() == Some(root.as_os_str().as_encoded_bytes()),
        t(
            "请推出该映像后重试只读挂载。",
            "Eject the image and retry the read-only mount."
        )
    );

    let app = root.join("KoLauncher.app");
    let executable = app.join("Contents/MacOS/KoLauncher");
    let marker = app.join("Contents/Resources/KoLauncher.installed");
    let expected = format!("{version}\n");
    ensure!(
        app.symlink_metadata()?.is_dir()
            && executable.symlink_metadata()?.is_file()
            && fs::read_link(root.join("Applications"))? == Path::new("/Applications")
            && crate::io::read_limited(&marker, expected.len() as u64)? == expected.as_bytes(),
        t(
            "安装映像的内容或版本不符，请重新下载。",
            "Unexpected installer contents or version. Download the update again."
        )
    );
    // 官方 DMG 的应用由打包流程签署。复核包内所有资源的完整性，但不替用户绕过系统安全检查。
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&app))
    .context(t(
        "应用签名验证失败，请重新下载。",
        "App signature verification failed. Download again.",
    ))?;
    run(&mut reveal_command(&app)).context(t(
        "Finder 无法显示 KoLauncher.app，请重新打开磁盘映像。",
        "Finder could not reveal KoLauncher.app. Reopen the disk image.",
    ))?;
    Ok(())
}

/// hdiutil 接收文件名而不是 Rust 文件句柄。挂载前后都必须仍是参与验签的那份映像。
#[cfg(target_os = "macos")]
fn check_image(path: &Path, original: &std::fs::Metadata) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let current = path.symlink_metadata()?;
    // 系统挂载器可以写入校验缓存等扩展属性，不能用仅因属性改变就更新的 ctime 判断文件内容。
    ensure!(
        current.is_file()
            && current.dev() == original.dev()
            && current.ino() == original.ino()
            && current.len() == original.len()
            && current.mtime() == original.mtime()
            && current.mtime_nsec() == original.mtime_nsec(),
        t(
            "安装映像在验证后发生变化，请重新下载。",
            "The installer image changed. Download again."
        )
    );
    Ok(())
}

#[cfg(target_os = "macos")]
pub(super) fn install(
    path: &Path,
    version: &semver::Version,
    original: &std::fs::Metadata,
) -> Result<()> {
    use crate::library::identify_directory;

    let requested = PathBuf::from(format!("/Volumes/KoLauncher-{}", uuid::Uuid::new_v4()));
    ensure!(
        !requested.try_exists()?,
        t("挂载位置已被占用，请重试。", "Mount point in use. Retry.")
    );
    check_image(path, original)?;
    let output = run(&mut attach_command(path, &requested)).with_context(|| {
        format!(
            "{}\n{}",
            t(
                "无法只读挂载安装映像，请在 Finder 中打开：",
                "Could not mount the installer read-only. Open it in Finder:"
            ),
            path.display()
        )
    })?;
    let root = mount_point(&output)?;
    let (handle, identity) = identify_directory(&root).context(t(
        "无法访问安装映像，请推出后重试。",
        "Could not access the installer volume. Eject it and try again.",
    ))?;
    let result = check_image(path, original).and_then(|()| reveal(&root, &handle, version));
    drop(handle);

    // 成功后保留卷供拖放；失败时仅弹出本次独占且身份未变的挂载，不强制卸载。
    if result.is_err()
        && root == requested
        && identify_directory(&root).is_ok_and(|(_, current)| current == identity)
        && let Err(error) = run(Command::new(HDIUTIL).arg("detach").arg(&root))
    {
        let hint = t(
            "请在 Finder 中手动推出安装映像。",
            "Eject the installer in Finder.",
        );
        return result.context(format!("{hint} {error:#}"));
    }
    result
}

#[cfg(test)]
#[test]
fn attach_read_only_and_reveal_without_launching() {
    use std::ffi::OsStr;
    let image = "/Users/用户/Downloads/Ko Launcher & 'test'.dmg";
    let requested = "/Volumes/KoLauncher-unique";
    let command = attach_command(Path::new(image), Path::new(requested));
    assert_eq!(command.get_program(), HDIUTIL);
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        [
            "attach",
            "-readonly",
            "-noautoopen",
            "-plist",
            "-mountpoint",
            requested,
            image,
        ]
        .map(OsStr::new)
    );
    let app = "/Volumes/KoLauncher 1/KoLauncher.app";
    let reveal = reveal_command(Path::new(app));
    assert_eq!(reveal.get_program(), "/usr/bin/open");
    assert_eq!(
        reveal.get_args().collect::<Vec<_>>(),
        ["-R", app].map(OsStr::new)
    );
}

#[cfg(test)]
#[test]
fn only_one_reported_volume_is_accepted() -> Result<()> {
    let parse = |entities: &str| {
        let plist = format!(
            "<plist><dict><key>system-entities</key><array><dict><key>dev-entry</key><string>/dev/disk4</string></dict>{entities}</array></dict></plist>"
        );
        mount_point(plist.as_bytes())
    };
    let volume = "<dict><key>mount-point</key><string>/Volumes/KoLauncher &amp; 2</string></dict>";
    assert_eq!(parse(volume)?, Path::new("/Volumes/KoLauncher & 2"));
    assert!(parse("").is_err());
    assert!(parse(&volume.repeat(2)).is_err());
    let escape = "<dict><key>mount-point</key><string>/Volumes/../Applications</string></dict>";
    assert!(parse(escape).is_err());
    Ok(())
}
