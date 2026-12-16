//! KoLauncher 原生桌面入口。仅在 Windows 隐藏附加控制台，异常仍输出到调用者提供的标准错误流。
#![cfg_attr(windows, windows_subsystem = "windows")]

mod account;
mod app;
mod callback;
mod design;
mod game;
mod global;
mod io;
mod java;
mod job;
mod library;
mod mmc;
#[cfg(windows)]
mod native;
mod packs;
mod settings;

use anyhow::{Context, Result};
use egui::IconData;
use std::time::Instant;

fn desktop() -> Result<()> {
    let start = Instant::now();
    let profile = std::env::args_os().any(|arg| arg == "--profile");
    // 只使用本地应用数据目录。根目录不可写或被占用时直接停止，避免覆盖现有数据。
    let root = dirs::data_local_dir()
        .context("无法获取系统应用数据目录。")?
        .join("KoLauncher");
    let library = library::Library::open(root)?;
    let icon = image::load_from_memory(include_bytes!("../assets/ko.ico"))?.into_rgba8();
    let (width, height) = icon.dimensions();
    let icon = IconData {
        width,
        height,
        rgba: icon.into_raw(),
    };
    let profile = profile.then_some(start);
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
        .with_inner_size([1040., 720.])
        .with_min_inner_size([790., 560.])
        .with_clamp_size_to_monitor_size(true)
        .with_drag_and_drop(true);
    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        ..Default::default()
    };
    // 创建窗口后再注册字体并初始化页面。实例封面在后台按需读取，首帧不等待网络或扫描游戏资源。
    eframe::run_native(
        "KoLauncher",
        options,
        Box::new(move |cc| {
            design::configure(&cc.egui_ctx);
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
    // 初始化失败时尚无主窗口，由操作系统提供可关闭的错误提示。
    if let Err(error) = desktop() {
        eprintln!("KoLauncher 启动失败，{error:#}");
        rfd::MessageDialog::new()
            .set_title("KoLauncher")
            .set_level(rfd::MessageLevel::Error)
            .set_description(format!("{error:#}"))
            .show();
        std::process::exit(1);
    }
}
