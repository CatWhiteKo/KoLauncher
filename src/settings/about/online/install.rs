//! 只在窗口正常退出后复核本次下载，交给固定的系统安装工具，不依赖默认文件关联。
use super::*;
use crate::library::identify_directory;
#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(any(target_os = "macos", test))]
mod macos;
#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;

/// 优先使用用户的下载目录。没有配置该目录的桌面环境使用启动器自己的数据根目录。
pub(super) fn download_directory() -> Result<PathBuf> {
    if let Some(path) = dirs::download_dir().filter(|p| p.is_absolute() && p.is_dir()) {
        return Ok(path);
    }
    io::launcher_dir()
}

/// 在用户点击前说明真实的系统操作。归档版的数据路径不同，不能让安装看起来会自动迁移。
pub(super) fn instructions(installer: Installer) -> Result<String> {
    let mut message = match installer {
        Installer::Setup => t(
            "验证通过后将退出，在当前目录更新并重新打开启动器。",
            "After verification, Setup will update this folder and reopen KoLauncher.",
        ),
        Installer::Pacman => t(
            "验证通过后将退出，请授权 pacman 安装本次更新。",
            "After verification, KoLauncher will close. Authorize pacman to install the update.",
        ),
        Installer::Deb => t(
            "验证通过后将退出，请授权 dpkg 安装本次更新。",
            "After verification, KoLauncher will close. Authorize dpkg to install the update.",
        ),
        Installer::Dmg => t(
            "验证通过后将退出并打开 Finder。将 KoLauncher.app 拖入「应用程序」，选择「替换」。",
            "After verification, KoLauncher will close and open Finder. Drag KoLauncher.app to Applications and choose Replace.",
        ),
    }.to_owned();
    if installer != Installer::Setup && !io::system_install(&std::env::current_exe()?) {
        message.push_str(t(
            "\n当前为便携版。安装版使用独立数据目录，实例和设置需手动迁移。",
            "\nThis is a portable copy. Migrate instances and settings to the installed version separately.",
        ));
    }
    Ok(message)
}

/// 下载前先确认本机有可用的安装和认证入口，退出时重新检查，不保存外部命令。
pub(super) fn available(installer: Installer) -> Result<()> {
    ensure!(
        installer == Installer::current()?,
        "安装目标已变化，请重新检查更新。"
    );
    #[cfg(target_os = "linux")]
    linux::available(installer)?;
    Ok(())
}

/// 只显示 Inno Setup 进度和真正的错误，不自动重启系统，也不关闭其他应用。
#[cfg(windows)]
fn setup_command(path: &Path, directory: &Path) -> Result<std::process::Command> {
    ensure!(
        path.is_absolute() && directory.is_absolute(),
        "安装路径必须是绝对路径。"
    );
    let mut destination = std::ffi::OsString::from("/DIR=");
    destination.push(directory);
    let mut command = std::process::Command::new(path);
    command.current_dir(path.parent().context("无法定位安装包目录。")?);
    command
        .args([
            "/SP-",
            "/SILENT",
            "/NORESTART",
            "/NOCLOSEAPPLICATIONS",
            "/NORESTARTAPPLICATIONS",
            "/KOUPDATE=1",
        ])
        .arg(destination);
    Ok(command)
}

/// 只接收当前进程授权并验证过的包。禁止通过命令行或上次残留文件触发安装。
pub(crate) fn handoff() -> Result<()> {
    let Some(package) = PENDING.lock().expect("更新交接锁异常").take() else {
        return Ok(());
    };
    install_package(&package).with_context(|| {
        format!(
            "{} {}",
            t("更新目录：", "Update folder:"),
            package.folder.display()
        )
    })
}

fn install_package(package: &Package) -> Result<()> {
    // 文件名始终从程序支持的平台与已确认版本生成，不从目录枚举结果或发布说明选取。
    ensure!(newer(&package.version)?, "安装包版本必须高于当前版本。");
    available(package.installer)?;
    let name = package.installer.filename(&package.version);
    let folder = &package.folder;
    let (_directory, identity) = identify_directory(folder)?;
    ensure!(
        identity == package.identity,
        "安装包所在目录已被替换，请重新下载。"
    );
    let path = folder.join(&name);

    // 下载后文件可能已变化，先复核大小上限，避免退出时读取异常的大文件。
    let file = verify::open_package(&path)?;
    let original = file.metadata()?;
    ensure!(
        (1..=MAX).contains(&original.len()),
        "安装包类型或大小异常，请重新下载。"
    );

    // Linux 在请求系统授权前把有限的安装内容封存。之后的摘要和包管理器都读同一个不可变文件。
    #[cfg(target_os = "linux")]
    let file = linux::snapshot(file)?;
    verify::verify_file(&path, None, &file)?;

    #[cfg(windows)]
    {
        // 安装器目录仅应包含本次下载的三个文件，避免加载随后放入的额外动态库。
        for entry in std::fs::read_dir(folder)? {
            let item = entry?.file_name();
            ensure!(
                item == std::ffi::OsStr::new(&name)
                    || item == "SHA256SUMS"
                    || item == "SHA256SUMS.sig",
                "安装包目录中出现额外文件，请重新下载。"
            );
        }
        let directory = io::launcher_dir()?;
        setup_command(&path, &directory)?
            .spawn()
            .with_context(|| format!("无法启动安装向导，请检查安装包。\n{}", path.display()))?;
    }
    #[cfg(target_os = "linux")]
    linux::install(&file, package.installer, &package.version)?;
    #[cfg(target_os = "macos")]
    macos::install(&path, &package.version, &original)?;
    Ok(())
}

#[cfg(all(test, windows))]
#[test]
fn installer_command_preserves_directory() -> Result<()> {
    // 只检查构建出的命令，不启动真实安装器或写入注册表。
    let version = Version::new(1, 2, 3);
    let name = Installer::current()?.filename(&version);
    assert_eq!(name, "KoLauncher-1.2.3-Windows-x86_64-Setup.exe");
    let folder = Path::new(r"C:\Downloads\KoLauncher Test");
    let path = folder.join(name);
    let command = setup_command(&path, Path::new(r"D:\游戏 目录\KoLauncher"))?;
    assert_eq!(command.get_program(), path.as_os_str());
    assert_eq!(command.get_current_dir(), Some(folder));
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        [
            "/SP-",
            "/SILENT",
            "/NORESTART",
            "/NOCLOSEAPPLICATIONS",
            "/NORESTARTAPPLICATIONS",
            "/KOUPDATE=1",
            r"/DIR=D:\游戏 目录\KoLauncher",
        ]
        .map(std::ffi::OsStr::new)
    );
    assert!(setup_command(&path, Path::new("relative")).is_err());
    Ok(())
}
