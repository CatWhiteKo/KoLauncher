//! 仅发送固定文案，避免桌面或锁屏通知泄露本机路径、账号和游戏日志。
use crate::library::Library;

#[derive(Clone, Copy)]
pub(crate) enum Notice {
    Installed,
    Failed,
    Crashed,
}

impl Notice {
    pub(crate) fn send(self, lib: &Library) {
        // 在任务完成时读取最新开关，关闭后不再投递新的系统事件。
        if !lib.notifications() {
            return;
        }
        let text = match (self, crate::locale::english()) {
            (Self::Installed, false) => "安装完成",
            (Self::Installed, true) => "Installation complete",
            (Self::Failed, false) => "安装有失败项，请在启动器中查看详情",
            (Self::Failed, true) => "Installation failed for one or more items",
            (Self::Crashed, false) => "游戏异常退出，请在启动器中查看诊断",
            (Self::Crashed, true) => "Game crashed. Open KoLauncher for details.",
        };
        #[cfg(windows)]
        crate::native::balloon(text, !matches!(self, Self::Installed));
        // 系统命令可能等待通知服务，交给工作线程并回收进程。消息与脚本分开传参。
        #[cfg(unix)]
        std::thread::spawn(move || {
            use std::process::Command;
            #[cfg(target_os = "macos")]
            let result = Command::new("/usr/bin/osascript")
                .args([
                    "-e",
                    "on run argv",
                    "-e",
                    r#"display notification (item 1 of argv) with title "KoLauncher""#,
                    "-e",
                    "end run",
                    text,
                ])
                .status();
            #[cfg(not(target_os = "macos"))]
            let result = Command::new("notify-send")
                .args(["--app-name=KoLauncher", "KoLauncher", text])
                .status();
            if !result.is_ok_and(|status| status.success()) {
                eprintln!("系统通知发送失败，请检查桌面通知服务及权限。");
            }
        });
    }
}
