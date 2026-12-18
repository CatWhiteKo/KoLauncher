//! 主题在矢量绘制提交时转换既有色板，照片、皮肤和外部图标不做滤色。
use super::*;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Look {
    pub palette: u8,
    pub backdrop: u8,
    pub image: Option<PathBuf>,
    // 保留相对系统 DPI 的百分比偏移，默认使用桌面设置。
    pub zoom: i16,
    pub dim: u8,
    pub still: bool,
}
#[derive(Default)]
struct Palette(u8);
impl Plugin for Palette {
    fn debug_name(&self) -> &'static str {
        "KoLauncher palette"
    }
    fn output_hook(&mut self, output: &mut FullOutput) {
        // 只替换设计规范里的精确色值，保持透明、警报和文字对比度，默认主题零遍历。
        let colors = match self.0 {
            1 => [
                0x0c1925, 0x122535, 0x183245, 0x254559, 0x143e54, 0x185574, 0x82dbff, 0xc4dcff,
                0x204256, 0x425e76, 0xc5eeff,
            ],
            2 => [
                0x211921, 0x2b202e, 0x372a3a, 0x4b3648, 0x543548, 0x683f5a, 0xffb2cf, 0xffce92,
                0x483244, 0x704d66, 0xffdaed,
            ],
            3 => [
                0x080b0c, 0x101514, 0x1b211f, 0x363e3a, 0x204539, 0x265544, 0x98f8ad, 0xffdc76,
                0x293831, 0x51655d, 0xceffd3,
            ],
            _ => return,
        };
        let apply = move |c: &mut Color32| {
            let i = match *c {
                BG => 0,
                SURFACE => 1,
                PANEL => 2,
                DIVIDER => 3,
                SELECTED => 4,
                ACCENT_FILL => 5,
                MINT => 6,
                AMBER => 7,
                HOVER => 8,
                OUTLINE => 9,
                other if other == Color32::from_rgb(187, 244, 226) => 10,
                _ => return,
            };
            let value: u32 = colors[i];
            *c = Color32::from_rgb((value >> 16) as u8, (value >> 8) as u8, value as u8);
        };
        for clip in &mut output.shapes {
            // 普通文本绕过会复制字形网格的颜色转换；只转换需要强调的字形。
            match &clip.shape {
                Shape::Text(t)
                    if !t.galley.job.sections.iter().any(|s| {
                        [MINT, AMBER, Color32::from_rgb(187, 244, 226)].contains(&s.format.color)
                    }) =>
                {
                    continue;
                }
                Shape::Mesh(m) if m.texture_id != TextureId::default() => continue,
                _ => (),
            }
            epaint::shape_transform::adjust_colors(&mut clip.shape, apply);
        }
    }
}
#[derive(Clone, Default)]
struct Background {
    mode: u8,
    image: Option<TextureHandle>,
    dim: u8,
}
impl Look {
    pub(crate) fn apply(&self, ctx: &Context, image: Option<TextureHandle>) {
        // 纹理由启动器后台解码后单次上传。主题插件不持有窗口上下文，避免引用循环。
        ctx.plugin_or_default::<Palette>().lock().0 = self.palette;
        ctx.data_mut(|d| {
            d.insert_temp(
                Id::new("ko-background"),
                Background {
                    mode: self.backdrop,
                    image,
                    dim: self.dim.min(80),
                },
            );
            d.insert_temp(Id::new("ko-still"), self.still);
        });
        // egui 自带的窗口、菜单与折叠控件也遵守同一个辅助功能开关。
        ctx.style_mut(|style| {
            style.animation_time = if self.still { 0. } else { liquid::OPEN_TIME };
        });
        ctx.set_zoom_factor(1. + self.zoom.clamp(-20, 25) as f32 / 100.);
        ctx.request_repaint();
    }
}
pub(super) fn background(ui: &Ui, key: &str) -> TextureHandle {
    let bg = ui
        .ctx()
        .data(|d| d.get_temp::<Background>(Id::new("ko-background")))
        .unwrap_or_default();
    match bg.mode {
        1 => scenery(ui, "valley"),
        2 => scenery(ui, "sky"),
        3 => bg.image.unwrap_or_else(|| scenery(ui, key)),
        _ => scenery(ui, key),
    }
}
pub(super) fn shade(ui: &Ui, area: Rect) {
    // 额外遮罩叠在固定的标题保护层之前，亮色照片也能看清启动入口。
    if let Some(bg) = ui
        .ctx()
        .data(|d| d.get_temp::<Background>(Id::new("ko-background")))
        && bg.dim > 0
    {
        ui.painter().rect_filled(
            area,
            0,
            Color32::from_black_alpha((u16::from(bg.dim) * 255 / 100) as u8),
        );
    }
}
