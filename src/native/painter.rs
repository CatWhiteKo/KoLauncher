//! 在一张可分段复用的位图上直接绘制 egui 网格。使用原有顶点、字形图集、裁切区和透明度，
//! 不需要常驻显卡设备、交换链、上传缓冲及每张纹理的额外副本。
mod damage;
mod raster;
pub(super) mod scenery;
mod transition;
use crate::design::liquid::Transition;
use damage::{Damage, Region};
use transition::Blend;

use anyhow::{Context, Result, ensure};
use egui::{
    ClippedPrimitive, Color32, ColorImage, ImageData, TextureFilter, TextureId, TexturesDelta,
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

// 静止时维持原有的小分段内存预算。连续动画允许一次提交常见尺寸的整帧，
// 大于预算的高分屏仍逐段绘制，不随窗口尺寸无限扩充位图。
const IDLE_BYTES: usize = 512 * 1024;
const MOTION_BYTES: usize = 16 * 1024 * 1024;

/// 根据实际内容无损精简像素，保留透明度的彩色图片与 egui 共享原始数据。
enum Pixels {
    Color(Arc<ColorImage>),
    Mask(Vec<u8>),
    // 大幅不透明背景改存 BGR 三通道，取样时还原固定的不透明度。
    Opaque(Vec<[u8; 3]>),
}

struct Texture {
    size: [usize; 2],
    pixels: Pixels,
    linear: bool,
    // 图片原地更新时纹理 ID 不会改变。用修订号让动画只重画覆盖到的那几块区域。
    revision: u64,
}

/// egui 的白色字形采用预乘形式，每个像素的 R、G、B、A 均等于覆盖度。
/// 整图和增量都核验这一前提，避免将未来可能出现的彩色字形误当作灰度。
fn is_mask(image: &ColorImage) -> bool {
    image.pixels.iter().all(|p| p.to_array() == [p.a(); 4])
}

/// 字形栅格化时适当拉开笔画和空隙的对比，保持边缘抗锯齿及透明、实心两端不变。
/// 编译时生成查找表。仅在接收字体图集时转换一次，不给每一帧的像素采样增加工作量。
const FONT_COVERAGE: [u8; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < table.len() {
        let a = i as f32 / 255.;
        let contrast = a + 1.55 * a * (1. - a) * (a - 0.5);
        table[i] = (contrast * 255. + 0.5) as u8;
        i += 1;
    }
    table
};

/// 字体图集使用 egui 保留的纹理编号。图标、封面等独立纹理保留原始透明度。
fn coverage(id: TextureId, pixel: Color32) -> u8 {
    if id == TextureId::Managed(0) {
        FONT_COVERAGE[pixel.a() as usize]
    } else {
        pixel.a()
    }
}

impl Texture {
    fn update(&mut self, id: TextureId, x: usize, y: usize, patch: &ColorImage) -> Result<()> {
        let [stride, height] = self.size;
        let [w, h] = patch.size;
        ensure!(
            x <= stride && w <= stride - x && y <= height && h <= height - y,
            "纹理增量超出原图范围。"
        );
        // 纯覆盖度增量逐行写入已有缓冲，无需生成另一张等尺寸的彩色图集。
        if let Pixels::Mask(mask) = &mut self.pixels {
            if is_mask(patch) {
                for row in 0..h {
                    let start = (y + row) * stride + x;
                    let source = &patch.pixels[row * w..(row + 1) * w];
                    for (dst, src) in mask[start..start + w].iter_mut().zip(source) {
                        // 新出现的汉字与首帧字形使用同一覆盖度，切页或滚动时字重保持一致。
                        *dst = coverage(id, *src);
                    }
                }
                return Ok(());
            }
            // 首次遇到非等通道增量时无损展开原像素，此后直接更新完整颜色。
            let pixels = mask
                .iter()
                .copied()
                .map(Color32::from_white_alpha)
                .collect();
            self.pixels = Pixels::Color(Arc::new(ColorImage::new(self.size, pixels)));
        }
        // 全景图通常只整幅替换。若后续遇到带透明度的增量，先还原再写入，避免丢失透明像素。
        if let Pixels::Opaque(bgr) = &self.pixels {
            let pixels = bgr
                .iter()
                .map(|&[b, g, r]| Color32::from_rgb(r, g, b))
                .collect();
            self.pixels = Pixels::Color(Arc::new(ColorImage::new(self.size, pixels)));
        }
        let Pixels::Color(image) = &mut self.pixels else {
            unreachable!("紧凑纹理已转换为可写颜色")
        };
        let atlas = Arc::make_mut(image);
        for row in 0..h {
            let start = (y + row) * stride + x;
            atlas.pixels[start..start + w].copy_from_slice(&patch.pixels[row * w..(row + 1) * w]);
        }
        Ok(())
    }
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

    fn present(&self, hwnd: HWND, band: Region, full: bool) -> Result<()> {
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
                if full { band.x as i32 } else { 0 },
                if full { band.y as i32 } else { 0 },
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
    // 显示缓冲和正在切换的画面归同一窗口所有，尺寸变化或最小化立即终止旧过渡。
    retained: bool,
    blend: Option<Blend>,
    damage: Damage,
    textures: HashMap<TextureId, Texture>,
}

impl Painter {
    pub(super) fn invalidate(&mut self) {
        self.damage.invalidate();
    }

    /// 将显示缓冲限制在 4K 级别。更大画布保留分段绘制，不为转场分配无界内存。
    pub(super) fn can_retain(window: &Window) -> bool {
        let size = window.inner_size();
        u64::from(size.width) * u64::from(size.height) <= 4096 * 2160
    }

    /// 从授权页、联机会话或隐藏状态返回时可能还没有同尺寸的旧画面，不能提前承诺播放交叠。
    pub(super) fn has_frame(&self, window: &Window) -> bool {
        let size = window.inner_size();
        self.retained
            && self.surface.as_ref().is_some_and(|surface| {
                surface.width == size.width as usize && surface.height == size.height as usize
            })
    }

    /// 按 egui 的顺序先更新再绘制，最后释放。截图、模组图标等直接共享原始像素。
    pub(super) fn paint(
        &mut self,
        window: &Window,
        primitives: &[ClippedPrimitive],
        textures: TexturesDelta,
        scale: f32,
        continuous: bool,
        retain: bool,
        transition: Option<Transition>,
    ) -> Result<bool> {
        for (id, delta) in textures.set {
            let ImageData::Color(image) = delta.image;
            let linear = delta.options.magnification == TextureFilter::Linear;
            if let Some([x, y]) = delta.pos {
                // 字体通常只增加少数字形，按行拷贝脏矩形，不复制整个图集。
                let entry = self.textures.get_mut(&id).context("找不到待更新的纹理。")?;
                entry.linear = linear;
                entry.revision = entry.revision.wrapping_add(1);
                entry.update(id, x, y, &image)?;
            } else {
                // 整张替换和局部追加都参与脏区判断，防止尺寸相同的两帧动画被当成静止图片。
                let revision = self
                    .textures
                    .get(&id)
                    .map_or(0, |t| t.revision.wrapping_add(1));
                let size = image.size;
                // 字体以及工具栏和设置页中的小型单色 SVG 共用一个覆盖度通道。
                // 逐像素确认四通道完全相同。大图需独占并且完全不透明才去掉 Alpha，避免产生持久副本。
                let small = size[0] <= 128 && size[1] <= 128;
                let pixels = if (id == TextureId::Managed(0) || small) && is_mask(&image) {
                    Pixels::Mask(image.pixels.iter().map(|&p| coverage(id, p)).collect())
                } else if image.pixels.len() >= 256 * 1024
                    && Arc::strong_count(&image) == 1
                    && image.pixels.iter().all(|p| p.a() == 255)
                {
                    Pixels::Opaque(image.pixels.iter().map(|p| [p.b(), p.g(), p.r()]).collect())
                } else {
                    Pixels::Color(image)
                };
                self.textures.insert(
                    id,
                    Texture {
                        size,
                        pixels,
                        linear,
                        revision,
                    },
                );
            }
        }
        let size = window.inner_size();
        let (width, height) = (size.width as usize, size.height as usize);
        // 保留模式下 DIB 同时充当上一帧，不另外缓存 UI 图元。关闭动效后回到小块绘制。
        let visible = !primitives.is_empty() && width != 0 && height != 0;
        let retain = visible && retain;
        // 分段模式允许在空闲时归还大位图。缓存不存在本身不代表屏幕已失效。
        let changed = retain != self.retained
            || (retain
                && self
                    .surface
                    .as_ref()
                    .is_none_or(|s| s.width != width || s.height != height));
        if changed {
            self.blend = None;
            self.surface = None;
            self.retained = retain;
            self.invalidate();
        }
        if !visible {
            // 隐藏和最小化期间释放窗口位图，保留下一次恢复所需的字形和纹理。
            self.surface = None;
            self.invalidate();
        } else if retain {
            let RawWindowHandle::Win32(raw) = window.window_handle()?.as_raw() else {
                anyhow::bail!("未取得 Win32 窗口。");
            };
            let hwnd = raw.hwnd.get() as HWND;
            if self.surface.is_none() {
                self.surface = Some(Surface::new(width, height)?);
            }
            let surface = self.surface.as_mut().expect("窗口位图初始化成功");
            let frame = surface.frame();
            // 先从实际显示的像素提取起点，再把新页面的变化写入目标，不把半透明中间帧写回目标。
            if !changed && let Some(plan) = transition {
                self.blend = Blend::begin(self.blend.take(), frame, width, scale, plan);
            }
            let dirty = self
                .damage
                .update(width, height, scale, primitives, &self.textures);
            for &band in &self.damage.patches {
                let target = match self.blend.as_mut() {
                    Some(blend) => &mut blend.target[..],
                    None => &mut *frame,
                };
                // 栅格器接受以脏区左上角为起点的切片，行距仍然等于整张位图宽度。
                let origin = band.y * width + band.x;
                draw_region(
                    &mut target[origin..],
                    width,
                    band,
                    &self.damage,
                    primitives,
                    scale,
                    &self.textures,
                )?;
            }
            // 即使新页面没有任何图元变化，合成时钟仍需推进。最后一帧逐像素落到目标。
            let mut present = dirty;
            if let Some(blend) = &mut self.blend {
                present = Some(dirty.map_or(blend.area, |r| r.union(blend.area)));
                if !blend.draw(frame, width, dirty) {
                    self.blend = None;
                }
            }
            if let Some(region) = present {
                surface.present(hwnd, region, true)?;
            }
        } else if let Some(region) =
            self.damage
                .update(width, height, scale, primitives, &self.textures)
        {
            // 小范围悬停仍可放入原位图。大范围转场才扩展一次，以减少逐段扫描网格和
            // BitBlt、GdiFlush 的往返，也降低相邻分段在不同刷新周期显示的机会。
            let fit = |bytes: usize| height.min((bytes / size_of::<u32>() / width).max(1));
            let small = fit(IDLE_BYTES);
            let rows = if continuous && region.height > small {
                // 以小位图为单位倍增，跨两块的按钮不必分配整个窗口，拖动时也不用逐行扩容。
                let blocks = region.height.div_ceil(small).next_power_of_two();
                (small * blocks).min(fit(MOTION_BYTES))
            } else {
                small
            };
            // 动画期间即使脏区变小也复用现有位图，最后一帧仍在大缓冲中一次提交。
            if self
                .surface
                .as_ref()
                .is_none_or(|s| s.width != width || s.height < rows)
            {
                self.surface = None;
                self.surface = Some(Surface::new(width, rows)?);
            }
            let surface = self.surface.as_mut().expect("窗口位图初始化成功");
            let rows = surface.height;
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
                draw_region(
                    frame,
                    width,
                    band,
                    &self.damage,
                    primitives,
                    scale,
                    &self.textures,
                )?;
                surface.present(hwnd, band, false)?;
            }
        }
        // 结束动画的最后一次调用可能没有任何脏区，仍要归还临时大位图。
        // GDI 已保留窗口内容，下一次小范围重绘再按需创建，无需强制刷新整页。
        if !retain
            && !continuous
            && self
                .surface
                .as_ref()
                .is_some_and(|s| s.width * s.height > IDLE_BYTES / size_of::<u32>())
        {
            self.surface = None;
        }
        for id in textures.free {
            self.textures.remove(&id);
        }
        Ok(self.blend.is_some())
    }
}

/// 先判断像素量再按需创建绘制线程池，小图标、光标和短条带直接在当前线程完成。
fn workers(area: Region) -> Option<&'static rayon::ThreadPool> {
    (area.width * area.height >= 128 * 1024)
        .then(crate::design::paint_pool)
        .filter(|pool| pool.current_num_threads() > 1)
}

/// 整帧缓存和分段提交共用同一条绘制路径，只绘制脏区内可见的三角形。
fn draw_region(
    frame: &mut [u32],
    width: usize,
    band: Region,
    damage: &Damage,
    primitives: &[ClippedPrimitive],
    scale: f32,
    textures: &HashMap<TextureId, Texture>,
) -> Result<()> {
    use rayon::prelude::*;

    // 封面首帧也能直接并行采样，避免第一次切实例时仍在主线程串行处理整张风景。
    let Some(pool) = workers(band) else {
        return draw_band(frame, width, band, damage, primitives, scale, textures);
    };
    // 分割连续扫描线，保留原始行距和屏幕坐标。同一个像素只属于一个条带，透明叠放顺序不变。
    let rows = band.height.div_ceil(pool.current_num_threads() * 2).max(16);
    let extent = (band.height - 1) * width + band.width;
    pool.install(|| {
        frame[..extent]
            .par_chunks_mut(rows * width)
            .enumerate()
            .try_for_each(|(index, pixels)| {
                let part = Region {
                    y: band.y + index * rows,
                    height: rows.min(band.height - index * rows),
                    ..band
                };
                draw_band(pixels, width, part, damage, primitives, scale, textures)
            })
    })
}

/// 所有分段完成后才把位图交给窗口线程提交，工作线程不访问窗口或 GDI 句柄。
fn draw_band(
    frame: &mut [u32],
    width: usize,
    band: Region,
    damage: &Damage,
    primitives: &[ClippedPrimitive],
    scale: f32,
    textures: &HashMap<TextureId, Texture>,
) -> Result<()> {
    for row in frame.chunks_mut(width).take(band.height) {
        row[..band.width].fill(raster::bgra(crate::design::BG));
    }
    for (index, primitive) in primitives.iter().enumerate() {
        // 使用本帧计算脏区时顺带取得的覆盖范围，跳过当前分段之外的控件。
        if !damage.intersects(index, band) {
            continue;
        }
        let Primitive::Mesh(mesh) = &primitive.primitive else {
            // 仅接受启动器自身提交的风景交叠。人物和交互控件仍按原始顺序画在它上面。
            scenery::paint(primitive, frame, width, band, scale, textures)?;
            continue;
        };
        let texture = textures.get(&mesh.texture_id).context("找不到绘制纹理。")?;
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
    Ok(())
}
