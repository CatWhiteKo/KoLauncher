//! 桌面和重复启动只交换规范 UUID。任何来自参数或本机唤醒的数据都不能指定路径、命令或玩家身份。
use crate::library::Instance;
use anyhow::{Context, Result, ensure};
use std::{path::Path, sync::Mutex};
use uuid::Uuid;

// 唤醒消息可能在主窗口创建期间抵达。只保留最后一次请求，避免连点重复提交。
static PENDING: Mutex<Option<Uuid>> = Mutex::new(None);
pub(crate) fn request(id: Uuid) -> bool {
    if id.get_version_num() != 4 || id.get_variant() != uuid::Variant::RFC4122 {
        return false;
    }
    *PENDING.lock().expect("快捷方式请求锁异常") = Some(id);
    true
}
pub(crate) fn take() -> Option<Uuid> {
    PENDING.lock().expect("快捷方式请求锁异常").take()
}

pub(crate) fn argument() -> Result<Option<Uuid>> {
    let mut args = std::env::args_os().skip(1);
    let mut target = None;
    while let Some(arg) = args.next() {
        if arg == "--instance" {
            let value = args
                .next()
                .and_then(|arg| arg.into_string().ok())
                .context("缺少实例身份。")?;
            let id = Uuid::parse_str(&value).context("快捷方式的实例身份无效。")?;
            ensure!(
                target.is_none()
                    && value == id.to_string()
                    && id.get_version_num() == 4
                    && id.get_variant() == uuid::Variant::RFC4122,
                "快捷方式的实例身份无效。"
            );
            target = Some(id);
        }
    }
    Ok(target)
}

pub(crate) fn create(item: &Instance) -> Result<()> {
    let _guard = item.cover_guard()?;
    let id = Uuid::parse_str(&item.uuid)?;
    let desktop = dirs::desktop_dir().context("未找到系统桌面目录。")?;
    // 文件名只采纳安全的显示字符，固定前缀避免设备保留名称。临时目录内写完再无覆盖发布。
    let title: String = item
        .label()
        .chars()
        .take(60)
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let temp = tempfile::tempdir_in(&desktop)?;
    let extension = if cfg!(windows) {
        "lnk"
    } else if cfg!(target_os = "macos") {
        "command"
    } else {
        "desktop"
    };
    let path = temp.path().join(format!("instance.{extension}"));
    save(&path, &std::env::current_exe()?, id, &title)?;
    let target = desktop.join(format!(
        "KoLauncher - {title} ({}).{extension}",
        &item.uuid[..8]
    ));
    tempfile::TempPath::try_from_path(path)?
        .persist_noclobber(target)
        .context("无法创建快捷方式，请检查桌面是否已有同名文件。")?;
    Ok(())
}

#[cfg(windows)]
fn save(path: &Path, exe: &Path, id: Uuid, _title: &str) -> Result<()> {
    use windows::{
        Win32::{
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize, IPersistFile,
            },
            UI::Shell::{IShellLinkW, ShellLink},
        },
        core::{HSTRING, Interface},
    };
    // 将 Shell 接口和 COM 初始化限定在同一专用线程。失败退出也由守卫配对释放。
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    std::thread::scope(|s| {
        s.spawn(|| -> Result<()> {
            // SAFETY: 接口和字符串缓冲仅在本线程同步调用期间使用，名称不经过 shell 解析。
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                let _apartment = Apartment;
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                link.SetPath(&HSTRING::from(exe.as_os_str()))?;
                link.SetArguments(&HSTRING::from(format!("--instance {id}")))?;
                link.cast::<IPersistFile>()?
                    .Save(&HSTRING::from(path.as_os_str()), true)?;
            }
            Ok(())
        })
        .join()
        .expect("创建快捷方式线程异常")
    })
}

#[cfg(unix)]
fn save(path: &Path, exe: &Path, id: Uuid, title: &str) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let exe = exe.to_str().context("启动器路径不是有效的 UTF-8。")?;
    ensure!(!exe.contains(char::is_control), "启动器路径含控制字符。");
    // macOS 的 command 和 Linux 桌面文件采用各自的转义规则，始终只把 UUID 作为参数。
    let data = if cfg!(target_os = "macos") {
        format!(
            "#!/bin/sh\nexec '{}' --instance {id}\n",
            exe.replace('\'', "'\\''")
        )
    } else {
        let quoted = exe.replace('\\', "\\\\").replace(['"', '$', '`'], "_");
        ensure!(
            quoted == exe.replace('\\', "\\\\") && !exe.contains(char::from(96)),
            "启动器路径包含桌面文件不支持的字符。"
        );
        format!(
            "[Desktop Entry]\nType=Application\nName=KoLauncher - {title}\nTerminal=false\nExec=\"{}\" --instance {id}\n",
            quoted.replace('\\', "\\\\").replace('%', "%%")
        )
    };
    std::fs::write(path, data)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}
