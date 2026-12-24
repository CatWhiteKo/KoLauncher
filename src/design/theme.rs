//! 主题在矢量绘制提交时转换既有色板，照片、皮肤和外部图标不做滤色。
use super::*;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

// 设计基准独立于个性化设置。界面显示 100% 时使用原尺寸的 90%，系统 DPI 由 egui 另行叠加。
const BASE_UI_SCALE: f32 = 0.90;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Look {
    pub palette: u8,
    pub backdrop: u8,
    pub image: Option<PathBuf>,
    // 只保存相对设计基准的百分比偏移，默认 0 对应设置页的 100%。
    pub zoom: i16,
    pub dim: u8,
    pub still: bool,
}
// 色板下标与保存的用户选择保持一致。主操作色与警告色拆开，浅色界面用靛蓝实底承托白字。
const SNOW: u8 = 4;
type Colors = [Color32; 19];
const BASE: Colors = [
    BG,
    SURFACE,
    PANEL,
    DIVIDER,
    SELECTED,
    ACCENT_FILL,
    MINT,
    AMBER,
    HOVER,
    OUTLINE,
    ACCENT_TEXT,
    TEXT,
    MUTED,
    ERROR,
    PRIMARY,
    PRIMARY_HOVER,
    PRIMARY_DOWN,
    PRIMARY_TEXT,
    TRACK_OFF,
];

fn rgb(value: u32) -> Color32 {
    let [_, r, g, b] = value.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

fn palette(index: u8) -> Colors {
    let mut colors = BASE;
    let accents = match index {
        1 => [
            0x0c1925, 0x122535, 0x183245, 0x254559, 0x143e54, 0x185574, 0x82dbff, 0xc4dcff,
            0x204256, 0x425e76, 0xc5eeff,
        ],
        2 => [
            0x211921, 0x2b202e, 0x372a3a, 0x4b3648, 0x543548, 0x683f5a, 0xffb2cf, 0xffce92,
            0x483244, 0x704d66, 0xffdaed,
        ],
        3 => [
            0x090810, 0x141121, 0x201b31, 0x423855, 0x402f61, 0x553d7d, 0xd3acff, 0xffd993,
            0x342947, 0x695882, 0xf0ddff,
        ],
        // 画布、侧栏和前景控件均保留独立亮度，浅色边线区分白底输入框与弹层。
        SNOW => {
            return [
                // 雪色以白底承托操作和表单，背景为浅蓝灰。轮廓色独立于分隔线，避免白色输入区消失。
                0xedf2fa, 0xffffff, 0xf3f6fc, 0xd4deec, 0xd9e9ff, 0xcde1ff, 0x174ec2, 0x904409,
                0xe5effc, 0x93a7c4, 0x123c95, 0x14233f, 0x49607e, 0xb42a46, 0x2256d9, 0x1949c5,
                0x153ca1, 0xffffff, 0x687e9d,
            ]
            .map(rgb);
        }
        _ => return colors,
    };
    colors[..accents.len()].copy_from_slice(&accents.map(rgb));
    // 深色主题主按钮沿用各自的暖色或冰蓝色，并由基础色推导悬停和按下状态。
    colors[14] = colors[7];
    colors[15] = colors[14].lerp_to_gamma(Color32::WHITE, 0.25);
    colors[16] = colors[14].lerp_to_gamma(PRIMARY_TEXT, 0.12);
    colors
}

/// 将真实主题的侧栏、选中态、内容和启动按钮画成微缩窗口，选择前就能看出各色板的对比度。
pub(crate) fn swatch(ui: &Ui, area: Rect, index: u8) {
    // 色样只随内置色板变化，缓存为小纹理，避免整帧换色时把其他主题再染成当前主题。
    let preview = texture(ui.ctx(), &format!("theme-sample-{index}"), || {
        let colors = palette(index);
        let mut sample = ColorImage::filled([144, 72], colors[0]);
        let mut fill = |x, y, w, h, color: usize| {
            for row in y..y + h {
                for col in x..x + w {
                    sample[(col, row)] = colors[color];
                }
            }
        };
        // 标题栏和左栏同色，列表中的当前行使用实际选中色和强调色。
        fill(0, 0, 144, 11, 1);
        fill(0, 11, 38, 61, 1);
        fill(5, 16, 28, 11, 4);
        fill(8, 20, 15, 3, 6);
        fill(8, 34, 21, 3, 9);
        fill(8, 47, 15, 3, 9);
        fill(8, 60, 19, 3, 9);
        // 用阶梯山峰显示前景层次，右下角保留该主题真正的主操作色。
        fill(45, 17, 92, 34, 2);
        for (i, h) in [4, 7, 13, 10, 6, 11, 18, 24, 18, 14, 7, 11, 9]
            .into_iter()
            .enumerate()
        {
            fill(46 + i * 7, 51 - h, 7, h, 5);
        }
        fill(61, 23, 7, 7, 6);
        fill(45, 58, 32, 4, 12);
        fill(101, 55, 36, 11, 14);
        sample
    });
    Image::new((preview.id(), area.size()))
        .corner_radius(6)
        .paint_at(ui, area);
    ui.painter()
        .rect_stroke(area, 6, Stroke::new(1_f32, OUTLINE), StrokeKind::Inside);
}

// 同一帧的悬停、开关和单色图标使用同一份只读色板，避免每个控件反复访问上下文锁。
// 色板由当前上下文在 begin_pass 提供，在 end_pass 归还，不在窗口间共享用户设置。
thread_local! {
    static FRAME: std::cell::Cell<Option<Colors>> = const { std::cell::Cell::new(None) };
}

pub(super) fn resolve(color: Color32) -> Color32 {
    FRAME.with(|frame| frame.get().map_or(color, |colors| remap(color, &colors)))
}

fn remap(color: Color32, colors: &Colors) -> Color32 {
    // 绝大多数图元为不透明色，直接匹配即可。跳过图片的白色乘数和字形占位符。
    let alpha = color.a();
    if alpha == 255 {
        return BASE
            .iter()
            .position(|&entry| entry == color)
            .map_or(color, |i| colors[i]);
    }
    if alpha == 0
        || color == Color32::PLACEHOLDER
        || color.r() == color.g() && color.g() == color.b()
    {
        return color;
    }
    // egui 会在提交前预乘浮层与悬停透明度。按相同透明度比较色板，容许一次取整误差，
    // 避免浅色浮层在进入、退出时短暂恢复深色。外部图片和角色网格不参与转换。
    for (i, &base) in BASE.iter().enumerate() {
        let candidate = base.gamma_multiply_u8(alpha);
        if candidate.r().abs_diff(color.r()) <= 1
            && candidate.g().abs_diff(color.g()) <= 1
            && candidate.b().abs_diff(color.b()) <= 1
        {
            return colors[i].gamma_multiply_u8(alpha);
        }
    }
    color
}

struct Palette {
    current: Colors,
    from: Colors,
    to: Colors,
    start: Option<f64>,
    initialized: bool,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            current: BASE,
            from: BASE,
            to: BASE,
            start: None,
            initialized: false,
        }
    }
}

impl Palette {
    fn select(&mut self, look: &Look, now: f64) {
        // 首帧直接应用已保存的颜色。调节缩放或背景亮度时不重播主题动画。
        let target = palette(look.palette);
        if !self.initialized || look.still {
            self.current = target;
            self.start = None;
        } else if self.to != target {
            self.from = self.current;
            self.start = Some(now);
        }
        self.initialized = true;
        self.to = target;
    }
}

impl Plugin for Palette {
    fn debug_name(&self) -> &'static str {
        "KoLauncher palette"
    }

    fn on_begin_pass(&mut self, ctx: &Context) {
        // 在本帧创建图元前完成插值，避免图标与文字颜色相差一帧。
        if let Some(start) = self.start {
            let t = ((ctx.input(|i| i.time) - start) / 0.28).clamp(0., 1.) as f32;
            if t >= 1. {
                self.current = self.to;
                self.start = None;
            } else {
                let amount = t * t * (3. - 2. * t);
                // 深浅切换时让文字在画布明暗交界处快速变换，缩短前景与底色接近的时间。
                let invert = (self.from[0].intensity() - self.to[0].intensity()).abs() > 0.45;
                self.current = std::array::from_fn(|i| {
                    let ratio = if invert && matches!(i, 6 | 7 | 10..=13 | 17) {
                        ((amount - 0.4) * 5.).clamp(0., 1.)
                    } else {
                        amount
                    };
                    self.from[i].lerp_to_gamma(self.to[i], ratio)
                });
                ctx.request_repaint();
            }
        }
        FRAME.with(|frame| frame.set((self.current != BASE).then_some(self.current)));
    }

    fn on_end_pass(&mut self, _: &Context) {
        FRAME.with(|frame| frame.set(None));
    }

    fn output_hook(&mut self, output: &mut FullOutput) {
        // 主题在提交前统一映射，默认星夜不访问任何图元。
        let colors = self.current;
        if colors == BASE {
            return;
        }
        let apply = move |c: &mut Color32| *c = remap(*c, &colors);
        for clip in &mut output.shapes {
            match &mut clip.shape {
                // 单色文本只覆写画笔，避免每帧复制字体网格。读取实际顶点保留控件与页面的透明度。
                Shape::Text(text)
                    if text.galley.job.sections.len() == 1
                        && text.galley.job.sections[0].format.background
                            == Color32::TRANSPARENT =>
                {
                    apply(&mut text.underline.color);
                    apply(&mut text.fallback_color);
                    if let Some(color) = &mut text.override_text_color {
                        apply(color);
                    } else if let Some(vertex) = text.galley.rows.iter().find_map(|row| {
                        let visuals = &row.visuals;
                        visuals.mesh.vertices.get(visuals.glyph_vertex_range.start)
                    }) {
                        let mapped = remap(vertex.color, &colors);
                        if mapped != vertex.color {
                            text.override_text_color = Some(mapped);
                        }
                    }
                }
                // 网格包括照片、人物、纯色 SVG 与渐变。单色图标已在 glyph 中设置了着色值。
                Shape::Mesh(_) => (),
                _ => epaint::shape_transform::adjust_colors(&mut clip.shape, apply),
            }
        }
    }
}
#[derive(Clone, Default)]
struct Background {
    mode: u8,
    light: bool,
    image: Option<TextureHandle>,
    dim: u8,
}
impl Look {
    pub(crate) fn apply(&self, ctx: &Context, image: Option<TextureHandle>) {
        // 纹理由启动器后台解码后单次上传。主题插件不持有窗口上下文，避免引用循环。
        let now = ctx.input(|i| i.time);
        ctx.plugin_or_default::<Palette>().lock().select(self, now);
        ctx.data_mut(|d| {
            d.insert_temp(
                Id::new("ko-background"),
                Background {
                    mode: self.backdrop,
                    light: self.palette == SNOW,
                    image,
                    dim: self.dim.min(80),
                },
            );
            d.insert_temp(Id::new("ko-still"), self.still);
        });
        // 不让系统主题通知覆盖用户选择。切换 egui 的明暗样式时，保留本应用的控件间距、
        // 字号和基础颜色，避免首次得到系统浅色偏好后换回 egui 的默认布局。
        let light = self.palette == SNOW;
        let mode = if light { Theme::Light } else { Theme::Dark };
        if ctx.theme() != mode {
            ctx.set_style_of(mode, ctx.style());
        }
        ctx.set_theme(mode);
        // egui 自带的窗口、菜单与折叠控件也遵守同一个辅助功能开关。
        ctx.style_mut(|style| {
            style.animation_time = if self.still { 0. } else { liquid::OPEN_TIME };
            // 原生弹出层的阴影在白色画布上要更轻，文字、边线与交互色仍由统一色板接管。
            let visuals = &mut style.visuals;
            visuals.dark_mode = !light;
            // 小字号的笔画间隙往往不足一像素。浅色主题按真实覆盖度绘制深色文字，
            // 深色主题仅轻微提亮边缘，避免默认的强增亮把相邻横竖笔画连成一片。
            visuals.text_alpha_from_coverage = if light {
                epaint::AlphaFromCoverage::Linear
            } else {
                epaint::AlphaFromCoverage::Gamma(0.85)
            };
            let shadow = Color32::from_black_alpha(if light { 32 } else { 92 });
            visuals.window_shadow.color = shadow;
            visuals.popup_shadow.color = shadow;
        });
        // 每次从保存的百分比重新计算，切换主题、背景或动效时不会重复缩小。
        let scale = BASE_UI_SCALE * (1. + self.zoom.clamp(-20, 25) as f32 / 100.);
        if ctx.cumulative_pass_nr() == 0 {
            // 首帧还没有可用于换算的上一帧尺寸，在读取窗口与鼠标坐标前直接初始化比例。
            ctx.options_mut(|options| options.zoom_factor = scale);
        } else {
            // 运行中沿用 egui 的帧间缩放，让绘制、弹窗与点击区域在同一帧切换。
            ctx.set_zoom_factor(scale);
        }
        ctx.request_repaint();
    }
}
pub(crate) fn background(ui: &Ui, key: &str) -> TextureHandle {
    background_for(ui, key, "sky")
}

/// 实例封面和设置页已经选好浅色、深色下的具体世界。手动设置的全景或自选图片仍具有更高优先级。
pub(crate) fn background_for(ui: &Ui, key: &str, light: &str) -> TextureHandle {
    let bg = ui
        .ctx()
        .data(|d| d.get_temp::<Background>(Id::new("ko-background")))
        .unwrap_or_default();
    match bg.mode {
        1 => scenery(ui, "valley"),
        2 => scenery(ui, "sky"),
        3 => bg.image.unwrap_or_else(|| scenery(ui, key)),
        // 仅在自动背景下跟随主题，用户指定的全景和图片始终优先。
        _ if bg.light => scenery(ui, light),
        _ => scenery(ui, key),
    }
}
pub(crate) fn shade(ui: &Ui, area: Rect, radius: CornerRadius) {
    // 额外遮罩叠在固定的标题保护层之前，亮色照片也能看清启动入口。
    if let Some(bg) = ui
        .ctx()
        .data(|d| d.get_temp::<Background>(Id::new("ko-background")))
        && bg.dim > 0
    {
        ui.painter().rect_filled(
            area,
            radius,
            Color32::from_black_alpha((u16::from(bg.dim) * 255 / 100) as u8),
        );
    }
}

#[test]
fn ui_scale_keeps_user_percentage_and_dpi() {
    // 用 150% 的系统缩放验证首次布局及运行时调整，设置值与物理像素比例相互独立。
    let ctx = Context::default();
    let mut look = Look::default();
    assert_eq!(look.zoom, 0);
    for (offset, expected) in [(0, 0.90), (-20, 0.72), (25, 1.125), (0, 0.90)] {
        look.zoom = offset;
        look.apply(&ctx, None);
        let mut input = RawInput::default();
        input.viewports.get_mut(&ViewportId::ROOT).unwrap().native_pixels_per_point = Some(1.5);
        let frame = ctx.run(input, |_| {});
        assert!((frame.pixels_per_point - expected * 1.5).abs() < 0.0001);
        assert_eq!(look.zoom, offset);
    }
}
