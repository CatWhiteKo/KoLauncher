//! 在一张可分段复用的位图上直接绘制 egui 网格。使用原有顶点、字形图集、裁切区和透明度，
//! 不需要常驻显卡设备、交换链、上传缓冲及每张纹理的额外副本。
mod damage;
mod raster;
use damage::{Damage, Region};

use anyhow::{Context, Result, ensure};
use egui::{
    ClippedPrimitive, ColorImage, ImageData, TextureFilter, TextureId, TexturesDelta,
    epaint::Primitive,
};
use std::{
    collections::HashMap,
    ptr::{self, NonNull},
    sync::Arc,
};
use windows_sys::Win32::{Foundation::HWND, Graphics::Gdi::*};
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};

struct Texture {
    pixels: Arc<ColorImage>,
    linear: bool,
    // 图片原地更新时纹理 ID 不会改变。用修订号让动画只重画覆盖到的那几块区域。
    revision: u64,
}

/// 按客户区宽度创建一张自上而下的 DIB，高度按绘制分段计算。其像素同时是绘制区和 GDI 的源位图。
struct Surface {
    width: usize,
    height: usize,
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    pixels: NonNull<u32>,
}

impl Surface {
    fn new(width: usize, height: usize) -> Result<Self> {
        // 尺寸来自系统客户区，先验证整数和切片表示范围，零尺寸窗口在调用侧跳过。
        ensure!(
            width <= i32::MAX as usize
                && height <= i32::MAX as usize
                && width
                    .checked_mul(height)
                    .is_some_and(|n| n > 0 && n <= isize::MAX as usize / 4),
            "无效的绘制尺寸。"
        );
        let format = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: DIB 每行宽度恰好为 4 * width，句柄和像素始终由同一个窗口线程使用。
        // 失败路径释放已创建的对象，成功后交给 Drop 恢复原始 GDI 选择并释放。
        unsafe {
            let dc = CreateCompatibleDC(ptr::null_mut());
            ensure!(!dc.is_null(), "无法创建窗口绘制环境。");
            let mut address = ptr::null_mut();
            let bitmap = CreateDIBSection(
                dc,
                &format,
                DIB_RGB_COLORS,
                &mut address,
                ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || address.is_null() {
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                DeleteDC(dc);
                anyhow::bail!("无法为 {width} × {height} 的窗口分配绘制位图。");
            }
            let previous = SelectObject(dc, bitmap);
            if previous.is_null() {
                DeleteObject(bitmap);
                DeleteDC(dc);
                anyhow::bail!("无法绑定窗口位图。");
            }
            // 初始化全部像素，包括 Windows 刚分配的未初始化内存，之后才可交给 Rust 切片。
            ptr::write_bytes(address, 0, width * height * 4);
            Ok(Self {
                width,
                height,
                dc,
                bitmap,
                previous,
                pixels: NonNull::new_unchecked(address.cast()),
            })
        }
    }

    fn frame(&mut self) -> &mut [u32] {
        // SAFETY: 位图的实际行跨度和总字节数已在创建时固定，上一次 BitBlt 已经同步完成。
        unsafe { std::slice::from_raw_parts_mut(self.pixels.as_ptr(), self.width * self.height) }
    }

    fn present(&self, hwnd: HWND, band: Region) -> Result<()> {
        // SAFETY: HWND 来自本帧仍存活的 winit 窗口。只借用客户区 DC，同一线程取得并归还。
        // GdiFlush 保证下一帧写入 DIB 之前，异步位块复制已经读完本帧内容。
        unsafe {
            let dst = GetDC(hwnd);
            ensure!(!dst.is_null(), "无法获取窗口绘制目标。");
            let drawn = BitBlt(
                dst,
                band.x as i32,
                band.y as i32,
                band.width as i32,
                band.height as i32,
                self.dc,
                0,
                0,
                SRCCOPY,
            );
            let flushed = GdiFlush();
            ReleaseDC(hwnd, dst);
            ensure!(drawn != 0 && flushed != 0, "窗口位图提交失败。");
        }
        Ok(())
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: 每个对象只有一个所有者，必须先将位图从设备环境中移出再删除。
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

#[derive(Default)]
pub(super) struct Painter {
    surface: Option<Surface>,
    damage: Damage,
    textures: HashMap<TextureId, Texture>,
}

impl Painter {
    pub(super) fn invalidate(&mut self) {
        self.damage.invalidate();
    }

    /// 按 egui 的顺序先更新再绘制，最后释放。截图、模组图标等直接共享原始像素。
    pub(super) fn paint(
        &mut self,
        window: &Window,
        primitives: &[ClippedPrimitive],
        textures: TexturesDelta,
        scale: f32,
    ) -> Result<()> {
        for (id, delta) in textures.set {
            let ImageData::Color(image) = delta.image;
            let linear = delta.options.magnification == TextureFilter::Linear;
            if let Some([x, y]) = delta.pos {
                // 字体通常只增加少数字形，按行拷贝脏矩形，不复制整个图集。
                let entry = self.textures.get_mut(&id).context("找不到待更新的纹理。")?;
                entry.linear = linear;
                entry.revision = entry.revision.wrapping_add(1);
                let atlas = Arc::make_mut(&mut entry.pixels);
                let [w, h] = image.size;
                let stride = atlas.width();
                ensure!(
                    x + w <= stride && y + h <= atlas.height(),
                    "纹理增量超出原图范围。"
                );
                for row in 0..h {
                    let start = (y + row) * stride + x;
                    atlas.pixels[start..start + w]
                        .copy_from_slice(&image.pixels[row * w..row * w + w]);
                }
            } else {
                // 整张替换和局部追加都参与脏区判断，防止尺寸相同的两帧动画被当成静止图片。
                let revision = self
                    .textures
                    .get(&id)
                    .map_or(0, |t| t.revision.wrapping_add(1));
                self.textures.insert(
                    id,
                    Texture {
                        pixels: image,
                        linear,
                        revision,
                    },
                );
            }
        }
        let size = window.inner_size();
        let (width, height) = (size.width as usize, size.height as usize);
        if primitives.is_empty() || width == 0 || height == 0 {
            // 隐藏和最小化期间释放窗口位图，保留下一次恢复所需的字形和纹理。
            self.surface = None;
            self.invalidate();
        } else if let Some(region) =
            self.damage
                .update(width, height, scale, primitives, &self.textures)
        {
            // 常规窗口一次绘制，最大化和高 DPI 窗口分段复用至多 3 MiB 的位图。
            // 分段只改变目标位置，不降低渲染分辨率或重采样已经画好的文字。
            let rows = height.min((768 * 1024 / width).max(1));
            if self
                .surface
                .as_ref()
                .is_none_or(|s| s.width != width || s.height != rows)
            {
                self.surface = None;
                self.surface = Some(Surface::new(width, rows)?);
            }
            let surface = self.surface.as_mut().expect("窗口位图初始化成功");
            let RawWindowHandle::Win32(raw) = window.window_handle()?.as_raw() else {
                anyhow::bail!("未取得 Win32 窗口。");
            };
            let hwnd = raw.hwnd.get() as HWND;
            for y in (region.y..region.y + region.height).step_by(rows) {
                let band = Region {
                    y,
                    height: rows.min(region.y + region.height - y),
                    ..region
                };
                let frame = surface.frame();
                for row in frame.chunks_exact_mut(width).take(band.height) {
                    row[..band.width].fill(raster::bgra(crate::design::BG));
                }
                for primitive in primitives {
                    let Primitive::Mesh(mesh) = &primitive.primitive else {
                        anyhow::bail!("窗口绘制不支持外部图形回调。");
                    };
                    let texture = self
                        .textures
                        .get(&mesh.texture_id)
                        .context("找不到绘制纹理。")?;
                    raster::draw(
                        frame,
                        width,
                        band,
                        primitive.clip_rect,
                        scale,
                        texture,
                        mesh,
                    );
                }
                surface.present(hwnd, band)?;
            }
        }
        for id in textures.free {
            self.textures.remove(&id);
        }
        Ok(())
    }
}
