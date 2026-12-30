//! 系统包安装：只有固定的包管理器申请授权，启动器不接触密码或运行提权后的图形界面。
use super::{Installer, t};
#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::{Result, ensure};
use std::process::Command;

const PACMAN: &str = "/usr/bin/pacman";
const DPKG: &str = "/usr/bin/dpkg";
const PKEXEC: &str = "/usr/bin/pkexec";
const SUDO: &str = "/usr/bin/sudo";
const WSL_CONSOLE: &str = "/mnt/c/Windows/System32/cmd.exe";

enum Prompt {
    Desktop,
    Console,
    Terminal(&'static str, &'static [&'static str]),
    Wsl { distribution: String, user: String },
}

fn manager(installer: Installer) -> Result<&'static str> {
    match installer {
        Installer::Pacman => Ok(PACMAN),
        Installer::Deb => Ok(DPKG),
        _ => anyhow::bail!("安装目标不是 Linux 系统包。"),
    }
}

#[cfg(target_os = "linux")]
fn prompt() -> Result<Prompt> {
    use std::{io::IsTerminal, path::Path};

    // 从终端运行时复用原会话，保证没有图形代理的精简系统仍能在原终端授权。
    let sudo = Path::new(SUDO).is_file();
    if sudo && std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
        return Ok(Prompt::Console);
    }
    // 从桌面运行时优先交由 polkit 代理认证，不弹出隐藏的终端密码请求。
    if Path::new(PKEXEC).is_file() {
        return Ok(Prompt::Desktop);
    }
    ensure!(
        sudo,
        t(
            "请先安装 pkexec 或 sudo，或选择仅下载。",
            "Install pkexec or sudo, or download only."
        )
    );
    // 只选能等待实际子进程退出的终端。若终端提前返回，包管理器将无法再打开封存的文件。
    for (program, arguments) in [
        ("/usr/bin/gnome-terminal", &["--wait", "--"][..]),
        ("/usr/bin/konsole", &["--separate", "-e"]),
        ("/usr/bin/xfce4-terminal", &["--disable-server", "-x"]),
        ("/usr/bin/alacritty", &["-e"]),
        ("/usr/bin/xterm", &["-e"]),
    ] {
        if Path::new(program).is_file() {
            return Ok(Prompt::Terminal(program, arguments));
        }
    }
    // WSLg 精简桌面可能没有 Linux 终端。仅回到原发行版和原账号，仍由 sudo 询问授权。
    if let Ok(distribution) = std::env::var("WSL_DISTRO_NAME")
        && ["WSLInterop", "WSLInterop-late"].iter().any(|entry| {
            std::fs::read_to_string(format!("/proc/sys/fs/binfmt_misc/{entry}"))
                .is_ok_and(|info| info.lines().next() == Some("enabled"))
        })
        && Path::new(WSL_CONSOLE).is_file()
        && Path::new("/mnt/c/Windows/System32/wsl.exe").is_file()
    {
        let account = Command::new("/usr/bin/id").arg("-un").output()?;
        ensure!(account.status.success(), "无法确定当前 WSL 账号。");
        let user = std::str::from_utf8(&account.stdout)?.trim().to_owned();
        return Ok(Prompt::Wsl { distribution, user });
    }
    anyhow::bail!(t(
        "未找到图形授权工具。请安装 polkit 桌面代理，或从终端启动后重试。",
        "No authentication dialog is available. Install a polkit agent or run KoLauncher in a terminal."
    ))
}

fn authentication(prompt: &Prompt) -> Result<Command> {
    let command = match prompt {
        Prompt::Desktop => {
            let mut command = Command::new(PKEXEC);
            command.arg("--disable-internal-agent");
            command
        }
        Prompt::Console => {
            let mut command = Command::new(SUDO);
            command.arg("--");
            command
        }
        Prompt::Terminal(program, arguments) => {
            let mut command = Command::new(program);
            command.args(*arguments).args([SUDO, "--"]);
            command
        }
        Prompt::Wsl { distribution, user } => {
            // start /wait 只负责分配控制台。禁止选项、命令分隔、变量展开和转义字符；
            // 下载路径、版本、发布说明均不进入命令行，文件参数只由进程号和描述符构成。
            for value in [distribution, user] {
                ensure!(
                    value
                        .as_bytes()
                        .first()
                        .is_some_and(u8::is_ascii_alphanumeric)
                        && value
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)),
                    t(
                        "无法安全打开此 WSL 会话，请从终端启动后重试。",
                        "Unable to open this WSL session safely. Run KoLauncher in a terminal."
                    )
                );
            }
            let mut command = Command::new(WSL_CONSOLE);
            command.current_dir("/mnt/c/Windows/System32").args([
                "/d",
                "/v:off",
                "/c",
                "start",
                "/wait",
                r"C:\Windows\System32\wsl.exe",
                "--distribution",
                distribution,
                "--user",
                user,
                "--exec",
                SUDO,
                "--",
            ]);
            command
        }
    };
    Ok(command)
}

fn command(installer: Installer, prompt: &Prompt, process: u32, fd: i32) -> Result<Command> {
    let mut command = authentication(prompt)?;
    // 只更新这个本地包，不刷新整个系统，不关闭原生签名检查或强制覆盖冲突文件。
    command.arg(manager(installer)?);
    if installer == Installer::Pacman {
        command.args(["-U", "--needed"]);
        // 图形代理没有标准输入；终端模式保留 pacman 对交易内容的最后一次展示和确认。
        if matches!(prompt, Prompt::Desktop) {
            command.arg("--noconfirm");
        }
        command.arg("--");
    } else {
        command.args(["--refuse-downgrade", "--install", "--"]);
    }
    command.arg(format!("/proc/{process}/fd/{fd}"));
    Ok(command)
}

#[cfg(target_os = "linux")]
pub(super) fn available(installer: Installer) -> Result<()> {
    let program = manager(installer)?;
    ensure!(
        std::path::Path::new(program).is_file(),
        "{} {program}",
        t("未找到系统包管理器：", "Missing package manager:")
    );
    // 此处只检查参数和授权入口，不提前请求权限。
    authentication(&prompt()?)?;
    Ok(())
}

/// 独立文件描述符在授权前封存，之后即使原下载文件被改写也不会改变安装内容。
#[cfg(target_os = "linux")]
pub(super) fn snapshot(source: std::fs::File) -> Result<std::fs::File> {
    use std::{
        fs::File,
        io::{Read, Seek},
        os::fd::FromRawFd,
    };

    // SAFETY: 名称是静态的 NUL 结尾字符串。新建的描述符仅在成功后交给一个 File 管理。
    let fd = unsafe {
        libc::memfd_create(
            c"kolauncher-update".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()).context("无法创建安装包快照。");
    }
    let mut file = unsafe { File::from_raw_fd(fd) };
    let size = source.metadata()?.len();
    let copied = std::io::copy(&mut source.take(super::MAX + 1), &mut file)?;
    ensure!(
        copied == size && (1..=super::MAX).contains(&copied),
        "安装包大小发生变化。"
    );
    // SAFETY: fd 始终由上面的 file 持有；封存后禁止扩大、截短、写入或改变封印。
    let seals = libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_WRITE | libc::F_SEAL_SEAL;
    if unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, seals) } != 0 {
        return Err(std::io::Error::last_os_error()).context("无法保护安装包快照。");
    }
    file.rewind()?;
    Ok(file)
}

#[cfg(target_os = "linux")]
fn installed_version(installer: Installer, name: &str) -> Result<Option<String>> {
    // 查询本机包数据库而非当前可执行文件：下载期间可能已由另一位管理员更新。
    let mut query = if installer == Installer::Pacman {
        let mut query = Command::new(PACMAN);
        query.args(["-Q", name]);
        query
    } else {
        let mut query = Command::new("/usr/bin/dpkg-query");
        query.args(["-W", "-f=${Status} ${Version}", name]);
        query
    };
    let output = query.env("LC_ALL", "C").output()?;
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    ensure!(output.status.success(), "无法查询系统安装记录：{name}");
    let record = std::str::from_utf8(&output.stdout)?.trim();
    let version = if installer == Installer::Pacman {
        record
            .strip_prefix(name)
            .and_then(|tail| tail.strip_prefix(' '))
    } else {
        // 已锁定的库仍可提供依赖，但不主动覆盖被管理员锁定的启动器。
        record.strip_prefix("install ok installed ").or_else(|| {
            record
                .strip_prefix("hold ok installed ")
                .filter(|_| name != "kolauncher")
        })
    }
    .with_context(|| format!("系统安装状态异常：{name}"))?;
    Ok(Some(version.to_owned()))
}

/// 除签名文件名外还核对包内身份，防止发行时错误归档另一个项目或版本。
#[cfg(target_os = "linux")]
fn inspect(installer: Installer, target: &str, package: &str) -> Result<()> {
    let invalid = t(
        "安装包内部名称或版本不匹配。",
        "Unexpected package name or version.",
    );
    if installer == Installer::Pacman {
        let info = Command::new(PACMAN).args(["-Qp", "--", package]).output()?;
        ensure!(
            info.status.success()
                && std::str::from_utf8(&info.stdout)?.trim() == format!("kolauncher {target}"),
            invalid
        );
        return Ok(());
    }

    // dpkg 在解包之后才配置依赖。预先按官方 DEB 的直接依赖和最低版本检查，缺项不触碰原安装。
    let info = Command::new("/usr/bin/dpkg-deb")
        .args([
            "--show",
            "--showformat=${Package} ${Version} ${Architecture}\n${Pre-Depends}\n${Depends}",
            package,
        ])
        .output()?;
    let mut lines = std::str::from_utf8(&info.stdout)?.lines();
    ensure!(
        info.status.success()
            && lines.next() == Some(format!("kolauncher {target} amd64").as_str()),
        invalid
    );
    for entry in lines
        .flat_map(|line| line.split(','))
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
    {
        let (name, minimum) = match entry.split_once(" (>= ") {
            Some((name, version)) => (name, Some(version.strip_suffix(')').context(invalid)?)),
            None => (entry, None),
        };
        // 不自行推断未知的替代依赖或架构组合，留给系统软件中心处理。
        ensure!(
            name.starts_with(|ch: char| ch.is_ascii_alphanumeric())
                && name
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || b"+.-".contains(&ch)),
            invalid
        );
        let actual = installed_version(installer, name)?;
        let satisfied = match (actual, minimum) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(version), Some(required)) => Command::new(DPKG)
                .args(["--compare-versions", &version, "ge", required])
                .status()?
                .success(),
        };
        ensure!(
            satisfied,
            "{} {entry}",
            t(
                "请先通过系统包管理器满足依赖：",
                "Install the required dependency first:"
            )
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn install(
    file: &std::fs::File,
    installer: Installer,
    version: &semver::Version,
) -> Result<()> {
    use std::os::fd::AsRawFd;

    let system = crate::io::system_install(&std::env::current_exe()?);
    let installed = installed_version(installer, "kolauncher")?;
    ensure!(
        !system || installed.is_some(),
        "未在包管理器中找到当前安装的 KoLauncher。"
    );
    let target = if installer == Installer::Pacman {
        let target = format!("{version}-1");
        if let Some(current) = installed {
            // --needed 只跳过相同版本，额外比较 Arch 的 epoch 和 pkgrel，拒绝覆盖更高的系统版本。
            let compare = Command::new("/usr/bin/vercmp")
                .arg(current)
                .arg(&target)
                .output()?;
            ensure!(
                compare.status.success()
                    && std::str::from_utf8(&compare.stdout)?
                        .trim()
                        .parse::<i32>()?
                        < 0,
                t(
                    "系统中的 KoLauncher 已是相同或更高版本。",
                    "The installed KoLauncher is already up to date."
                )
            );
        }
        target
    } else {
        version.to_string()
    };

    inspect(
        installer,
        &target,
        &format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd()),
    )?;
    // 主进程持有快照直到包管理器退出。取消授权后不再尝试另一种提权途径。
    let session = prompt()?;
    let mut install = command(installer, &session, std::process::id(), file.as_raw_fd())?;
    if matches!(session, Prompt::Desktop) {
        let output = install.output().context("无法启动 polkit 系统授权。")?;
        match output.status.code() {
            Some(126) => anyhow::bail!(t(
                "已取消安装授权。",
                "Installation authorization cancelled."
            )),
            Some(127) => anyhow::bail!(t(
                "未获得系统授权。请检查 polkit 代理和权限，或从终端运行 KoLauncher 后重试。",
                "Authorization failed. Check polkit or run KoLauncher in a terminal and retry."
            )),
            _ => (),
        }
        if !output.status.success() {
            let detail: String = String::from_utf8_lossy(&output.stderr)
                .trim()
                .chars()
                .take(600)
                .collect();
            anyhow::bail!(
                "{} ({})\n{detail}",
                t("系统包安装失败", "Package installation failed"),
                output.status
            );
        }
    } else {
        let status = install.status().context("无法打开系统授权终端。")?;
        ensure!(
            status.success(),
            "{} ({status})",
            t("安装已取消或失败", "Installation cancelled or failed")
        );
    }
    // 某些终端只能报告窗口是否正常关闭，必须看到包数据库已提交目标版本才允许重新启动。
    ensure!(
        installed_version(installer, "kolauncher")?.as_deref() == Some(target.as_str()),
        t(
            "未检测到目标版本，请检查系统包管理器。",
            "Update not confirmed. Check the system package manager."
        )
    );
    if system {
        // 重启从普通用户的启动器发起，绝不让提权后的包管理器启动桌面进程。
        Command::new("/usr/bin/kolauncher").spawn().context(t(
            "更新已安装，请手动重新打开 KoLauncher。",
            "Update installed. Please reopen KoLauncher manually.",
        ))?;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn package_manager_receives_only_the_sealed_file() -> Result<()> {
    use std::ffi::OsStr;
    let install = command(Installer::Pacman, &Prompt::Desktop, 901, 7)?;
    assert_eq!(install.get_program(), PKEXEC);
    assert_eq!(
        install.get_args().collect::<Vec<_>>(),
        [
            "--disable-internal-agent",
            PACMAN,
            "-U",
            "--needed",
            "--noconfirm",
            "--",
            "/proc/901/fd/7"
        ]
        .map(OsStr::new)
    );
    let console = command(Installer::Deb, &Prompt::Console, 901, 8)?;
    assert_eq!(console.get_program(), SUDO);
    assert_eq!(
        console.get_args().collect::<Vec<_>>(),
        [
            "--",
            DPKG,
            "--refuse-downgrade",
            "--install",
            "--",
            "/proc/901/fd/8"
        ]
        .map(OsStr::new)
    );
    let terminal = Prompt::Terminal("/usr/bin/gnome-terminal", &["--wait", "--"]);
    let command_line = command(Installer::Pacman, &terminal, 901, 9)?;
    assert_eq!(command_line.get_args().nth(2), Some(OsStr::new(SUDO)));
    assert!(!command_line.get_args().any(|arg| arg == "--noconfirm"));
    assert!(command(Installer::Dmg, &Prompt::Desktop, 901, 7).is_err());
    Ok(())
}

#[cfg(test)]
#[test]
fn wsl_console_rejects_command_characters() -> Result<()> {
    let wsl = |name: &str| Prompt::Wsl {
        distribution: name.to_owned(),
        user: "player".to_owned(),
    };
    let command_line = command(Installer::Pacman, &wsl("archlinux"), 901, 7)?;
    assert_eq!(command_line.get_program(), WSL_CONSOLE);
    assert_eq!(
        command_line.get_args().last(),
        Some(std::ffi::OsStr::new("/proc/901/fd/7"))
    );
    for invalid in [
        "-d",
        "arch&other",
        "%COMSPEC%",
        "A|B",
        "A\nB",
        "test > file",
    ] {
        assert!(command(Installer::Pacman, &wsl(invalid), 901, 7).is_err());
    }
    Ok(())
}
