//! 主题在矢量绘制提交时转换既有色板，照片、皮肤和外部图标不做滤色。
mod wallpaper;

use super::*;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
pub(crate) use wallpaper::{Wallpaper, WallpaperLight};

// 默认窗口在 100% 下沿用原有设计基准，系统 DPI 由 egui 另行叠加。
const BASE_UI_SCALE: f32 = 0.90;

/// 首页布局是全局外观偏好，不随当前实例或账号切换。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub(crate) enum HomeLayout {
    // 新配置、旧配置缺少该字段和还原默认外观时，都使用实例封面。
    #[default]
    Cover,
    // 角色场景以当前账号的角色为画面中心。
    Character,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Look {
    pub palette: u8,
    // 与其他外观项一同读写，缺失时由结构体的 serde(default) 补齐。
    pub home: HomeLayout,
    // 未锁定机位时以全局背景为准；「随页面」下按当前实例切换到同世界的近景。
    pub scene: Option<Location>,
    // 人物比例相对机位的建议值微调，零表示跟随原始构图，不与界面缩放混用。
    pub player_scale: i8,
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

/// 工作区沿用用户选中的主题。只给默认星夜接上人物页的月光白和灯笼金，不替换其它主题的强调色。
fn workspace_colors(index: u8, character: bool) -> Colors {
    let mut colors = palette(index);
    if character {
        if index == 0 {
            // 背景、表单、列表逐级提亮。静态面板保留不透明色，只有明确的场景玻璃层才会引入透明度。
            colors[..7].copy_from_slice(&[
                rgb(0x09172d), rgb(0x12243e), rgb(0x223957), rgb(0x344b67),
                rgb(0x29496e), rgb(0x34577f), scene::GOLD,
            ]);
            colors[8] = rgb(0x293f5c);
            colors[9] = rgb(0x56718f);
            colors[10] = scene::INK;
            colors[11] = scene::INK;
            colors[12] = scene::QUIET;
        }
        if index == 0 || index == SNOW {
            // 浅色系也使用相同的主操作，按钮前景独立于表单文字，不把白字叠到亮金色上。
            colors[14] = scene::SUN;
            colors[15] = rgb(0xffd795);
            colors[16] = rgb(0xf1ad5b);
            colors[17] = scene::HONEY;
        }
    }
    colors
}

/// 将真实主题的侧栏、选中态、内容和启动按钮画成微缩窗口，选择前就能看出各色板的对比度。
pub(crate) fn swatch(ui: &Ui, area: Rect, index: u8) {
    // 色样只随内置色板变化，缓存为小纹理，避免整帧换色时把其他主题再染成当前主题。
    let character = scene::active();
    let preview = texture(ui.ctx(), &format!("theme-sample-{index}-{character}"), || {
        let colors = workspace_colors(index, character);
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
    // 同一帧内测量与绘制读取同一个字号下限。离开该帧即清零，不影响其它窗口或后台工作。
    static BODY_FLOOR: std::cell::Cell<f32> = const { std::cell::Cell::new(0.) };
}

/// 只照顾正文和辅助说明。刻度、小角标等专门设计的微型文字不强行撑大。
pub(super) fn readable_size(size: f32, nominal: f32) -> f32 {
    let floor = BODY_FLOOR.get();
    if nominal >= 14. {
        size.max(floor)
    } else if nominal >= 12. {
        size.max(floor * (11. / 12.))
    } else {
        size
    }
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
    // 作为同一份外观快照的一部分，在下一次开始绘制时才改变所有控件的外形。
    character: bool,
    body_floor: f32,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            current: BASE,
            from: BASE,
            to: BASE,
            start: None,
            initialized: false,
            character: false,
            body_floor: 0.,
        }
    }
}

impl Palette {
    fn select(&mut self, look: &Look, now: f64) {
        // 首帧直接应用已保存的颜色。调节缩放或背景亮度时不重播主题动画。
        self.character = look.home == HomeLayout::Character;
        let target = workspace_colors(look.palette, self.character);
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
        // 小窗优先收紧留白。标准 DPI 下正文至少 12 个物理像素、辅助字至少 11 个；
        // 已由系统 DPI 放大的文字无需补偿，输入框与自绘区使用相同的字号映射。
        let floor = 12. / ctx.pixels_per_point();
        let floor = if floor > 14. { floor } else { 0. };
        scene::begin_pass(self.character);
        BODY_FLOOR.set(floor);
        if self.body_floor != floor {
            self.body_floor = floor;
            ctx.style_mut(|style| {
                style.text_styles.insert(TextStyle::Body, face(14., false));
                style
                    .text_styles
                    .insert(TextStyle::Button, face(14., false));
                style.text_styles.insert(TextStyle::Small, face(12., false));
            });
        }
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
        BODY_FLOOR.set(0.);
        // 离开本轮绘制时立即撤销相机引用，不让另一窗口使用刚才的视口和纹理编号。
        scene::begin_pass(false);
    }

    fn output_hook(&mut self, output: &mut FullOutput) {
        // 默认封面配色无需映射。场景的图元即使封装在转场组合中，也只处理界面颜色。
        if self.current != BASE {
            for clip in &mut output.shapes {
                map_shape(&mut clip.shape, &self.current);
            }
        }
    }
}

/// 单独遍历组合图元。照片、受光角色和已着色图标都是共享网格，不能为映射主题复制全部顶点。
fn map_shape(shape: &mut Shape, colors: &Colors) {
    let apply = |color: &mut Color32| *color = remap(*color, colors);
    match shape {
        Shape::Vec(children) => {
            for child in children {
                map_shape(child, colors);
            }
        }
        Shape::Mesh(_) => (),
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
                let mapped = remap(vertex.color, colors);
                if mapped != vertex.color {
                    text.override_text_color = Some(mapped);
                }
            }
        }
        _ => {
            // 通用变换要求闭包拥有颜色数据，只在确实需要改色的基础图元上复制本帧色板。
            let palette = *colors;
            epaint::shape_transform::adjust_colors(shape, move |color| *color = remap(*color, &palette));
        }
    }
}
#[derive(Clone, Default)]
struct Background {
    mode: u8,
    light: bool,
    // 读压暗值或绘制实例封面时只共享这一组资源，不额外复制或持有柔焦纹理。
    image: Option<Arc<Wallpaper>>,
    dim: u8,
}

fn current_background(ui: &Ui) -> Background {
    ui.ctx()
        .data(|data| data.get_temp::<Background>(Id::new("ko-background")))
        .unwrap_or_default()
}

/// 角色场景只取得已加载的本机背景；内置风景和恢复图片期间都不提供受光素材。
pub(crate) fn wallpaper(ui: &Ui) -> Option<Wallpaper> {
    let background = current_background(ui);
    if background.mode != 3 {
        return None;
    }
    background.image.as_deref().cloned()
}

/// 分栏按连续倍率下的净宽判断，绘制仍使用有限的字体档位。展开前多留 8 点，
/// 已经展开时直到内容真的放不下才收起，拖动分屏边界几像素不会反复切换。
pub(crate) fn room_for_columns(ctx: &Context, key: &str, width: f32, required: f32) -> bool {
    let id = Id::new(("column-breakpoint", key));
    ctx.data_mut(|data| {
        let extra = data
            .get_temp::<f32>(Id::new("scale-extra-width"))
            .unwrap_or_default();
        let buffer = match data.get_temp::<bool>(id) {
            Some(true) => 0.,
            Some(false) => 8.,
            None => 4.,
        };
        let fits = width - extra >= required + buffer;
        data.insert_temp(id, fits);
        fits
    })
}

impl Look {
    /// 根据客户区而非显示器分辨率分配空间，拖动分屏线和点击最大化走相同的计算。
    fn window_scale(&self, desktop: Vec2) -> f32 {
        // 面积增长时，一部分空间用于增加可见信息，另一部分用于放大控件。
        // 宽高都翻倍时控件只放大到约 1.41 倍；小于默认窗口时不主动缩小。
        let area = desktop.x * desktop.y / (INITIAL_WINDOW.x * INITIAL_WINDOW.y);
        let growth = area.max(1.).sqrt().sqrt();
        // 这里始终保留连续值。固定高度下拉宽窗口，布局可用宽度只会增加或保持不变。
        let base = (BASE_UI_SCALE * growth).min(1.60);
        let preferred = base * (1. + self.zoom.clamp(-20, 25) as f32 / 100.);
        // 矮窗由页面收紧上下间距，不再为保留 500 点高的留白而把整套控件缩至 72%。
        // 只临时约束当前窗口，放大后仍从个人偏好恢复，不回写设置。
        let fit = (desktop.x / 704.).min(desktop.y / 440.);
        preferred.min(fit.max(0.72))
    }

    /// 在布局前统一转换窗口与同帧输入，不用上一帧的全屏矩形绘制刚刚吸附的窗口。
    pub(crate) fn fit_window(&self, ctx: &Context, input: &mut RawInput) {
        let Some(screen) = input.screen_rect.filter(Rect::is_positive) else {
            // 最小化时没有有效客户区，保留恢复前的倍率。
            return;
        };
        // 原始矩形已扣除系统 DPI 和旧的应用倍率。只还原后者，避免跨屏时重复放大。
        let previous = ctx.zoom_factor();
        let desktop = (screen.size() * previous).round();
        let ideal = self.window_scale(desktop);
        // 相对用户的原始百分比向下取档，防止逐像素拖动反复栅格化字体。
        // 将这一档暂时多出的宽度从分栏预算扣除，跨过下一档时就不会突然少掉一列。
        let step = (1. + self.zoom.clamp(-20, 25) as f32 / 100.) / 80.;
        let scale = ((ideal / step + 0.0001).floor() * step).min(ideal);
        let extra = desktop.x / scale - desktop.x / ideal;
        ctx.data_mut(|data| data.insert_temp(Id::new("scale-extra-width"), extra));
        if previous == scale {
            return;
        }
        // 在 egui 开始本帧之前更新倍率。视口坐标、绘制范围和已入队的点击必须同步变换。
        let ratio = previous / scale;
        let transform = emath::TSTransform::from_scaling(ratio);
        ctx.options_mut(|options| options.zoom_factor = scale);
        input.screen_rect = Some(transform * screen);
        if let Some(viewport) = input.viewports.get_mut(&input.viewport_id) {
            viewport.inner_rect = viewport.inner_rect.map(|bounds| transform * bounds);
            viewport.outer_rect = viewport.outer_rect.map(|bounds| transform * bounds);
            viewport.monitor_size = viewport.monitor_size.map(|size| size * ratio);
        }
        // 触摸与鼠标共用同一命中区。只换算以逻辑像素为单位的滚动，不改变行数或页数。
        for event in &mut input.events {
            match event {
                Event::PointerMoved(pos)
                | Event::PointerButton { pos, .. }
                | Event::Touch { pos, .. } => {
                    *pos = transform * *pos;
                }
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta,
                    ..
                } => *delta *= ratio,
                _ => {}
            }
        }
    }

    pub(crate) fn apply(&self, ctx: &Context, image: Option<Wallpaper>) {
        // 纹理由启动器后台解码后单次上传。主题插件不持有窗口上下文，避免引用循环。
        let now = ctx.input(|i| i.time);
        ctx.plugin_or_default::<Palette>().lock().select(self, now);
        ctx.data_mut(|d| {
            d.insert_temp(
                Id::new("ko-background"),
                Background {
                    mode: self.backdrop,
                    light: self.palette == SNOW,
                    // 只有本机模式能持有图片；切换背景时原图、柔焦图和受光数据一起退出缓存。
                    image: image.filter(|_| self.backdrop == 3).map(Arc::new),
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
            // 弹层仍完整遮挡下面的文字。只对齐工作台圆角与轮廓，不给菜单再叠一张壁纸。
            let floating = self.home == HomeLayout::Character;
            visuals.window_corner_radius = if floating { scene::RADIUS } else { CORNER_RADIUS };
            let edge = if floating { OUTLINE.gamma_multiply(0.64) } else { OUTLINE };
            visuals.window_stroke = Stroke::new(1_f32, edge);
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
        // 创建窗口时还没有客户区尺寸。运行中只请求下一帧，由输入阶段按最新窗口统一换算。
        if ctx.cumulative_pass_nr() == 0 {
            ctx.options_mut(|options| options.zoom_factor = self.window_scale(INITIAL_WINDOW));
        }
        ctx.request_repaint();
    }
}
pub(crate) fn background(ui: &Ui, key: &str) -> TextureHandle {
    background_for(ui, key, "sky")
}

/// 实例封面和设置页已经选好浅色、深色下的具体世界。手动设置的全景或自选图片仍具有更高优先级。
pub(crate) fn background_for(ui: &Ui, key: &str, light: &str) -> TextureHandle {
    let bg = current_background(ui);
    match bg.mode {
        1 => scenery(ui, "valley"),
        2 => scenery(ui, "sky"),
        3 => bg
            .image
            .map(|image| image.picture.clone())
            .unwrap_or_else(|| scenery(ui, key)),
        // 仅在自动背景下跟随主题，用户指定的全景和图片始终优先。
        _ if bg.light => scenery(ui, light),
        _ => scenery(ui, key),
    }
}
/// 主画布的遮罩与玻璃层的纹理乘色使用同一档亮度，避免打开设置时重复压暗。
pub(super) fn dimming(ui: &Ui) -> u8 {
    (u16::from(current_background(ui).dim) * 255 / 100) as u8
}

pub(crate) fn shade(ui: &Ui, area: Rect, radius: CornerRadius) {
    // 额外遮罩叠在固定的标题保护层之前，亮色照片也能看清启动入口。
    let alpha = dimming(ui);
    if alpha > 0 {
        ui.painter().rect_filled(area, radius, Color32::from_black_alpha(alpha));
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
        input.screen_rect = Some(Rect::from_min_size(
            Pos2::ZERO,
            INITIAL_WINDOW / ctx.zoom_factor(),
        ));
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(1.5);
        look.fit_window(&ctx, &mut input);
        let frame = ctx.run(input, |_| {});
        assert!((frame.pixels_per_point - expected * 1.5).abs() < 0.0001);
        assert_eq!(look.zoom, offset);
    }
}

#[test]
fn snapping_preserves_pointer_and_restores_zoom() {
    // 用同一上下文在全屏、左右分屏和最小窗口之间切换，验证不会把上一次的倍率再次乘进去。
    let ctx = Context::default();
    let look = Look {
        zoom: 25,
        ..Default::default()
    };
    let full = vec2(2560., 1392.);
    let half = vec2(1280., 1392.);
    assert!(look.window_scale(full) > look.window_scale(half));
    for desktop in [INITIAL_WINDOW, full, half, MIN_WINDOW, INITIAL_WINDOW] {
        let screen = Rect::from_min_size(Pos2::ZERO, desktop / ctx.zoom_factor());
        let mut input = RawInput {
            screen_rect: Some(screen),
            events: vec![Event::PointerMoved(screen.center())],
            ..Default::default()
        };
        look.fit_window(&ctx, &mut input);
        let scaled = input.screen_rect.unwrap();
        // 画布覆盖原客户区，鼠标仍落在同一物理位置，连续重绘不应引起倍率振荡。
        assert!((scaled.size() * ctx.zoom_factor() - desktop).length() < 0.01);
        assert!(scaled.width() >= 703. && scaled.height() >= 439.);
        if desktop == MIN_WINDOW {
            // 最小窗口不再为了保留大窗口的纵向间距把整页缩到 0.72 倍。
            assert!(ctx.zoom_factor() >= 0.80);
        }
        assert!(matches!(input.events[0], Event::PointerMoved(pos) if pos == scaled.center()));
        look.fit_window(&ctx, &mut input);
        assert_eq!(input.screen_rect, Some(scaled));
    }
    assert_eq!(ctx.zoom_factor(), 1.125);
    assert_eq!(look.zoom, 25);
}

#[test]
fn growing_window_never_collapses_columns() {
    // 通过真实输入阶段连续跨过原来会反向折叠的三处倍率档位，创建页再扣掉固定实例栏。
    let ctx = Context::default();
    let look = Look::default();
    for (key, height, inset, required) in [
        ("settings", 1020., 0., 926.),
        ("create-version", 1000., 60., 800.),
        ("mod-index", 1000., 0., 952.),
    ] {
        let mut expanded = false;
        for width in 750..=960 {
            let size = vec2(width as f32, height) / ctx.zoom_factor();
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            };
            look.fit_window(&ctx, &mut input);
            let available = input.screen_rect.unwrap().width() - inset;
            let fits = room_for_columns(&ctx, key, available, required);
            assert!(!expanded || fits, "{key}: {width}");
            assert!(!fits || available >= required);
            expanded = fits;
        }
        assert!(expanded);
    }
}
