//! 世界和服务器使用游戏原本的数据文件，不在启动器配置中维护第二份列表。
pub(super) mod archive;
mod nbt;
mod servers;
mod quick;
pub(crate) use quick::Quick;
use crate::locale::tr;
mod worlds;
pub(crate) use worlds::downgrade_risks;

use super::widgets;
use crate::{
    design::{
        AMBER, CORNER_RADIUS, DIVIDER, ERROR, HOVER, MINT, MUTED, TEXT, Tone, btn, centered, glyph,
        hit, line, rect, row_highlight, search,
    },
    io,
    job::{Job, Task},
    library::{Instance, identify_directory},
};
use anyhow::{Context as _, Result, ensure};
use egui::*;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// 跨设备同步只接受可读取的世界，复用同一套 NBT 解码与解压上限。
pub(super) fn validate_world(path: &Path) -> Result<()> {
    worlds::metadata(path).map(|_| ())
}

/// 两页各自持有查询、滚动位置和后台任务，不跨实例复用选择或图标。
#[derive(Default)]
pub(super) struct Saves {
    worlds: worlds::Worlds,
    servers: servers::Servers,
}

impl Saves {
    // 设置窗口完成本帧编辑后，主窗口接收一次性的目标并负责完整启动流程。
    pub(super) fn take_quick(&mut self)->Option<Quick>{self.worlds.quick.take().or_else(||self.servers.quick.take())}
    pub(super) fn worlds(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        busy: bool,
    ) -> Result<()> {
        self.worlds.show(ui, area, item, busy)
    }
    pub(super) fn servers(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        busy: bool,
    ) -> Result<()> {
        self.servers.show(ui, area, item, busy)
    }
}

/// 读写前重新核对打开时的实例身份，在整个操作内持有上级目录句柄。
pub(super) fn guard(item: &Instance) -> Result<(fs::File, fs::File, fs::File)> {
    let (base, instance) = item.cover_guard()?;
    let (game, _) = identify_directory(&item.game_dir())?;
    Ok((base, instance, game))
}

/// 缺失可以是首次运行，拒绝把符号链接、无权限或损坏的文件视为新数据。
pub(super) fn exists(path: &Path, dir: bool) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                io::regular(&meta) && if dir { meta.is_dir() } else { meta.is_file() },
                "路径不是普通{}，请检查 {}。",
                if dir { "目录" } else { "文件" },
                path.display()
            );
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

/// 搜索框和右侧操作列按可用宽度分配。滚动列表单独裁切，不会遮住工具栏。
fn bar(ui: &mut Ui, area: Rect, query: &mut String, hint: &str, buttons: usize) -> (Rect, Rect) {
    let top = rect(area.left(), area.top() + 8., area.width(), 34.);
    let mut field = top;
    field.max.x -= (buttons as f32) * 40. + 8.;
    search(ui, field, hint, query, hint);
    ui.painter().hline(
        area.x_range(),
        top.bottom() + 9.,
        Stroke::new(1.0_f32, DIVIDER),
    );
    let mut body = area;
    body.min.y = top.bottom() + 12.;
    (top, body)
}

/// 便于每行按照相同的右对齐网格安排管理操作，点击目标与文本区域互不重叠。
fn tool(ui: &mut Ui, row: Rect, column: usize, icon: &str, tip: &str, enabled: bool) -> bool {
    let center = row.right_center() - vec2(17. + column as f32 * 40., 0.);
    widgets::tool(ui, centered(center, 34.), icon, tip, Tone::Tab, enabled)
}

fn empty(ui: &Ui, area: Rect, icon: &str, caption: &str) {
    glyph(
        ui,
        icon,
        centered(area.center() - vec2(0., 19.), 34.),
        MUTED,
    );
    line(
        ui,
        rect(area.left(), area.center().y + 8., area.width(), 26.),
        caption,
        14.,
        false,
        MUTED,
        Align::Center,
    );
}

/// 图片不可信。只解码可见行的有限大小 PNG，源图异常时仍能管理该条目。
#[derive(Default)]
struct Picture {
    texture: Option<TextureHandle>,
    tried: bool,
}
impl Picture {
    fn show(
        &mut self,
        ui: &Ui,
        area: Rect,
        fallback: &str,
        bytes: impl FnOnce() -> Option<Vec<u8>>,
    ) {
        if !self.tried {
            self.tried = true;
            if let Some(data) = bytes()
                && data.starts_with(b"\x89PNG\r\n\x1a\n")
                && let Ok(img) = io::decode_image(&data, true)
            {
                let img = img.thumbnail(80, 80).to_rgba8();
                let size = [img.width() as usize, img.height() as usize];
                self.texture = Some(ui.ctx().load_texture(
                    "列表图标",
                    ColorImage::from_rgba_unmultiplied(size, &img),
                    TextureOptions::NEAREST,
                ));
            }
        }
        if let Some(handle) = &self.texture {
            // 世界与服务器图标沿用实例列表的裁切尺寸，保留原纹理的像素采样方式。
            Image::new((handle.id(), area.size()))
                .corner_radius(CORNER_RADIUS)
                .paint_at(ui, area);
        } else {
            glyph(ui, fallback, area, MINT);
        }
    }
}

/// 首页与设置页共用真实客户端清单。分别识别单人和多人参数，支持只有其中一项的模板。
pub(crate) fn supported(item: &Instance) -> Result<(bool, bool)> {
    if item.needs_preparation()? {
        return Ok((false, false));
    }
    let metadata = item.metadata()?;
    Ok((
        quick::supports(&metadata, "--quickPlaySingleplayer"),
        quick::supports(&metadata, "--quickPlayMultiplayer"),
    ))
}

/// 展开菜单时才读取世界与已保存服务器；一侧文件损坏时另一侧仍可用。这里不连接任何服务器。
pub(crate) fn destinations(item: &Instance, job: &Job) -> Result<Vec<(String, Quick, bool)>> {
    let _guard = guard(item)?;
    let (single, multi) = supported(item)?;
    let mut rows = Vec::new();
    let mut error = None;
    if single {
        match worlds::recent(item, job) {
            Ok(worlds) => rows = worlds,
            Err(e) => error = Some(e),
        }
    }
    job.check()?;
    if multi {
        match servers::read(item).and_then(|data| nbt::List::parse(data.as_deref())) {
            Ok(list) => {
                for (index, server) in list.entries.into_iter().enumerate() {
                    if quick::endpoint(&server.address).is_err() {
                        continue;
                    }
                    // 与游戏一致，隐藏地址的服务器只展示名称。
                    let title = if server.hidden { server.name }
                        else { format!("{} · {}", server.name, server.address) };
                    rows.push((title, Quick::Server(index, server.address), false));
                }
            }
            Err(e) => error = Some(e),
        }
    }
    if let Some(e) = error {
        if rows.is_empty() { return Err(e); }
        eprintln!("部分快速进入目标不可用，{e:#}");
    }
    Ok(rows)
}
