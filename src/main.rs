// SPDX-FileCopyrightText: 2026 CatWhiteKo
// SPDX-License-Identifier: AGPL-3.0-only
// 软件许可全文见根目录 LICENSE，品牌与视觉素材授权范围见 LICENSING.md。
//! KoLauncher 原生桌面入口。仅在 Windows 隐藏附加控制台，异常仍输出到调用者提供的标准错误流。
#![cfg_attr(windows, windows_subsystem = "windows")]

mod account;
mod app;
mod callback;
mod crash;
mod design;
mod game;
mod global;
mod io;
mod java;
mod job;
mod library;
mod locale;
mod mmc;
#[cfg(windows)]
mod native;
mod notification;
mod rooms;
mod packs;
mod settings;
mod shortcut;
#[cfg(unix)]
#[path = "native/unix_wake.rs"]
mod unix_wake;

use anyhow::Result;
use egui::IconData;
use std::time::Instant;

fn desktop(stage: &mut &'static str) -> Result<()> {
    let start = Instant::now();
    let profile = std::env::args_os().any(|arg| arg == "--profile");
    let instance=shortcut::argument()?;
    // 按安装方式定位实例与配置。目录不可写时报告实际路径，避免生成另一套空库。
    let directory = io::launcher_dir()?;
    let library = match library::Library::open_portable(&directory) {
        Ok(library) => library,
        Err(error) if error.is::<library::DirectoryInUse>() => {
            // 第一个进程可能仍在初始化窗口。只在真正发生锁竞争时短暂等待其注册唤醒入口。
            let root = directory.join("data");
            for _ in 0..40 {
                #[cfg(windows)]
                let sent = native::wake(&root,instance);
                #[cfg(unix)]
                let sent = unix_wake::wake(&root,instance);
                if sent {
                    return Ok(());
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            return Err(error);
        }
        Err(error) => return Err(error),
    };
    // 首帧和托盘共用同一语言，避免启动时短暂显示上一次的界面文本。
    locale::set_language(library.language());
    // 首次启动和唤醒已有窗口共享同一个经过校验的目标槽位。
    if let Some(id)=instance {shortcut::request(id);}
    // 诊断只使用程序内定义的静态阶段名，避免把账号、路径和配置值写进报告。
    *stage = "解析内置图标";
    let icon = image::load_from_memory(include_bytes!("../assets/ko.ico"))?.into_rgba8();
    let (width, height) = icon.dimensions();
    let icon = IconData {
        width,
        height,
        rgba: icon.into_raw(),
    };
    let profile = profile.then_some(start);
    *stage = "创建或运行桌面窗口";
    #[cfg(windows)]
    return native::run(library, icon, profile);
    #[cfg(not(windows))]
    run(library, icon, profile)
}

/// Linux 与 macOS 保留 eframe 的窗口处理、图形后端和资源生命周期。
#[cfg(not(windows))]
fn run(library: library::Library, icon: IconData, profile: Option<Instant>) -> Result<()> {
    let viewport = egui::ViewportBuilder::default()
        .with_title("KoLauncher")
        .with_app_id("kolauncher")
        .with_icon(icon)
        .with_decorations(false)
        .with_resizable(true)
        .with_inner_size(design::INITIAL_WINDOW)
        .with_min_inner_size(design::MIN_WINDOW)
        .with_clamp_size_to_monitor_size(true)
        .with_drag_and_drop(true);
    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        ..Default::default()
    };
    // 创建窗口后再注册字体并初始化页面。实例封面在后台按需读取，首帧不等待网络或扫描游戏资源。
    // 唤醒通道随本次事件循环释放。系统不支持本地套接字时仍允许用户正常启动。
    let mut listener = None;
    // 创建回调只持有外层槽位的借用，回调返回后监听器仍随事件循环存活。
    let wake = &mut listener;
    eframe::run_native(
        "KoLauncher",
        options,
        Box::new(move |cc| {
            design::configure(&cc.egui_ctx);
            match unix_wake::Listener::start(&library, cc.egui_ctx.clone()) {
                Ok(listener) => *wake = Some(listener),
                Err(error) => eprintln!("未能注册重复启动唤醒，{error:#}"),
            }
            Ok(Box::new(app::Launcher::new(
                cc.egui_ctx.clone(),
                library,
                profile,
            )))
        }),
    )
    .map_err(|e| anyhow::anyhow!("无法创建原生窗口，{e}"))
}

fn main() {
    // 在读取配置和创建原生窗口前接管异常。主线程与之后创建的后台线程共用同一套报告规则。
    crash::install();
    // 初始化失败时尚无主窗口，由操作系统提供可关闭的错误提示。
    let mut stage = "打开数据和配置目录";
    if let Err(error) = desktop(&mut stage) {
        // 数据目录可能已被另一个启动器占用。普通的重复启动只保留原有提示，不记为崩溃。
        let mut message = format!("{error:#}");
        if crash::desktop_error(stage, &error) {
            message.push_str("\n\n诊断报告已保存到启动器旁的 data/launcher-crashes 目录。");
        }
        eprintln!("KoLauncher 启动失败，{error:#}");
        rfd::MessageDialog::new()
            .set_title("KoLauncher")
            .set_level(rfd::MessageLevel::Error)
            .set_description(message)
            .show();
        std::process::exit(1);
    }
    // 窗口和实例库正常释放后才交接安装包。交接失败只提示用户，当前版本仍可启动。
    if let Err(error) = settings::online::handoff() {
        eprintln!("启动器更新未完成，{error:#}");
        let title = if locale::english() {
            "KoLauncher could not complete the update."
        } else {
            "启动器未能完成更新。"
        };
        rfd::MessageDialog::new()
            .set_title("KoLauncher")
            .set_level(rfd::MessageLevel::Error)
            .set_description(format!("{title}\n\n{error:#}"))
            .show();
    }
}
