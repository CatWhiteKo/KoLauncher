//! 主窗口正常退出后将本次验证过的安装包交给安装向导。启动器自身不写入程序目录。
use super::*;
use crate::library::identify_directory;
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

/// Windows 的实例、配置和 Java 均与程序同级，向导沿用运行中的这一份启动器目录。
/// 从便携版切换到系统安装版时先说明数据差异，不擅自移动或合并两个实例库。
pub(super) fn instructions() -> Result<&'static str> {
    if cfg!(windows) {
        Ok(t(
            "安装向导将预填当前目录。保留该目录即可继续使用原有实例和设置。",
            "Keep the current folder in Setup to continue using your instances and settings.",
        ))
    } else if io::system_install(&std::env::current_exe()?) {
        Ok(t(
            "请在系统打开的安装包中完成更新。",
            "Complete the update using the system installer.",
        ))
    } else {
        Ok(t(
            "当前是便携版。安装版使用独立的数据目录，原有实例和设置需要手动迁移。",
            "This portable copy uses a different data folder. Migrate instances and settings manually after installation.",
        ))
    }
}

/// 由 Inno Setup 显示项目自带的安装向导。参数直接传入进程，路径中的空格和中文保持原样。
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
    command.arg(destination);
    Ok(command)
}

/// 只有下载、确认、正常退出三步全部完成后才有交接对象。禁止通过命令行指定安装包。
pub(crate) fn handoff() -> Result<()> {
    let Some(package) = PENDING.lock().expect("更新交接锁异常").take() else {
        return Ok(());
    };
    // 文件名始终从程序支持的平台与已确认版本生成，不从目录枚举结果或发布说明选取。
    ensure!(newer(&package.version)?, "安装包版本必须高于当前版本。");
    let name = filename(&package.version)?;
    let folder = &package.folder;
    let (_directory, identity) = identify_directory(folder)?;
    ensure!(
        identity == package.identity,
        "安装包所在目录已被替换，请重新下载。"
    );
    let path = folder.join(&name);

    // 用户确认前安装包可能已被更改，先复核大小上限，避免退出时读取异常的大文件。
    let metadata = std::fs::symlink_metadata(&path)?;
    ensure!(
        metadata.is_file() && io::regular(&metadata) && (1..=MAX).contains(&metadata.len()),
        "安装包类型或大小异常，请重新下载。"
    );

    // Windows 保持只读共享句柄直至安装向导进程创建，防止复核期间替换可执行文件。
    #[cfg(windows)]
    let _installer = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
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
        let file = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        ensure!(io::regular(&file.metadata()?), "安装包不能是链接。");
        file
    };

    // 等待确认时文件可能发生变化。再次验证签名与整个文件的 SHA-256，失败时禁止启动。
    verify::verify_file(&path, None)?;
    #[cfg(windows)]
    {
        let directory = io::launcher_dir()?;
        setup_command(&path, &directory)?
            .spawn()
            .with_context(|| format!("无法启动安装向导，请检查安装包。\n{}", path.display()))?;
    }
    // macOS 由系统挂载磁盘映像，Linux 由用户默认的包管理器处理。启动器不请求管理员权限。
    #[cfg(not(windows))]
    open::that(&path).with_context(|| {
        format!(
            "系统无法打开安装包，请使用系统安装工具手动安装。\n{}",
            path.display()
        )
    })?;
    Ok(())
}

#[cfg(all(test, windows))]
#[test]
fn installer_command_preserves_directory() -> Result<()> {
    // 只检查构建出的命令，不启动真实安装器或写入注册表。
    let version = Version::new(1, 2, 3);
    let name = filename(&version)?;
    assert_eq!(name, "KoLauncher-1.2.3-Windows-x86_64-Setup.exe");
    let folder = Path::new(r"C:\Downloads\KoLauncher Test");
    let path = folder.join(name);
    let command = setup_command(&path, Path::new(r"D:\游戏 目录\KoLauncher"))?;
    assert_eq!(command.get_program(), path.as_os_str());
    assert_eq!(command.get_current_dir(), Some(folder));
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        [std::ffi::OsStr::new(r"/DIR=D:\游戏 目录\KoLauncher")]
    );
    Ok(())
}
