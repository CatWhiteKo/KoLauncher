//! 原生界面的公共字体、风景、图标和交互控件。尺寸均以逻辑像素计，在高 DPI 下由渲染器缩放。
use crate::locale::tr;
#[cfg(windows)]
mod fonts;
mod icons;
pub mod liquid;
mod location;
pub(crate) mod scene;
pub(crate) use location::{CharacterScene, Location};
pub(crate) mod theme;
use egui::{
    epaint::{
        text::{LayoutJob, TextWrapping},
    },
    *,
};
use std::sync::Arc;

/// 实例封面、原生转场和角色渲染共用同一组绘制线程，不要求用户先进入衣柜才能并行绘制。
pub(crate) fn paint_pool() -> &'static rayon::ThreadPool {
    static POOL: std::sync::OnceLock<rayon::ThreadPool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        // 不与文件校验共用队列。限制并行度，为窗口输入、下载和正在运行的游戏留出余量。
        let threads = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(6);
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|index| format!("paint-{index}"))
            .build()
            .expect("无法初始化角色绘制线程")
    })
}

// 初始尺寸和系统允许的最小尺寸都以桌面逻辑像素表示，不随应用内的缩放偏好改变。
// 600 宽能进入高 DPI 屏幕的左右分屏，360 高能进入 768 高桌面的上下分屏。
pub(crate) const INITIAL_WINDOW: Vec2 = Vec2::new(1040., 720.);
pub(crate) const MIN_WINDOW: Vec2 = Vec2::new(600., 360.);

/// 所有主题、交互状态和自绘控件共用这一处圆角，逻辑尺寸随界面缩放。
/// egui 将圆角限制为短边的一半，细轨道和短进度段不会出现重叠。
pub const CORNER_RADIUS: CornerRadius = CornerRadius::same(12);

// 桌面层级从底板、侧栏到前景面板逐步提亮，边界和文字分别使用独立色阶。
pub const BG: Color32 = Color32::from_rgb(12, 19, 36);
pub const SURFACE: Color32 = Color32::from_rgb(20, 31, 53);
pub const PANEL: Color32 = Color32::from_rgb(30, 45, 72);
pub const DIVIDER: Color32 = Color32::from_rgb(48, 64, 91);
pub const TEXT: Color32 = Color32::from_rgb(241, 246, 255);
pub const MUTED: Color32 = Color32::from_rgb(173, 190, 216);
pub const ACCENT_TEXT: Color32 = Color32::from_rgb(224, 243, 255);
// 全站交互强调色，实例图标和封面保留原图色彩。
pub const MINT: Color32 = Color32::from_rgb(148, 202, 255);
pub const AMBER: Color32 = Color32::from_rgb(255, 191, 137);
pub const ERROR: Color32 = Color32::from_rgb(255, 146, 141);
pub const OUTLINE: Color32 = Color32::from_rgb(80, 100, 129);
pub const SELECTED: Color32 = Color32::from_rgb(32, 62, 101);
pub const ACCENT_FILL: Color32 = Color32::from_rgb(39, 81, 130);
pub const HOVER: Color32 = Color32::from_rgb(37, 55, 83);
// 跨主题保留图片上方的浅色标注。主按钮拥有独立色阶，不借用提示文字的颜色。
pub const COVER_MUTED: Color32 = Color32::from_rgb(227, 232, 252);
const PRIMARY: Color32 = Color32::from_rgb(255, 191, 120);
const PRIMARY_HOVER: Color32 = Color32::from_rgb(255, 212, 154);
const PRIMARY_DOWN: Color32 = Color32::from_rgb(241, 166, 89);
const PRIMARY_TEXT: Color32 = Color32::from_rgb(38, 29, 38);
const TRACK_OFF: Color32 = Color32::from_rgb(102, 122, 153);

pub fn face(size: f32, bold: bool) -> FontId {
    let nominal = size;
    // 正文、辅助说明和输入框共用字号映射。补偿小字原有的二次压缩，
    // 让 90% 基准下的微软雅黑在标准 DPI 上仍有约 12 像素容纳常用汉字。
    let size = if size <= 12. {
        size * (12.8 / 12.)
    } else if size <= 16. {
        12.8 + (size - 12.) * 0.65
    } else if size <= 18. {
        // 平滑过渡到原有标题字号，保留实例名、标题栏和导航的布局尺寸。
        15.4 + (size - 16.) * 0.45
    } else {
        16.3 + (size - 18.) * 0.64
    };
    FontId::new(
        theme::readable_size(size, nominal),
        if bold {
            FontFamily::Name("KoBold".into())
        } else {
            FontFamily::Proportional
        },
    )
}

pub fn configure(ctx: &Context) {
    liquid::install(ctx);
    // 读取系统字体而不再分发字体文件。西文和中文分别按平台挑选，粗体使用真正的字形。
    let mut fonts = FontDefinitions::default();
    let defaults = fonts.families[&FontFamily::Proportional].clone();
    let mut normal = vec![];
    let mut bold = vec![];
    let mut load = |name: &str, paths: &[&str], scale: f32| -> Option<String> {
        // Windows 上按需映射，FontData 和实际排版器共同引用映射页。其他平台沿用系统字体路径。
        #[cfg(windows)]
        let mut font = paths.iter().find_map(|path| fonts::system_font(path))?;
        #[cfg(not(windows))]
        let mut font =
            FontData::from_owned(paths.iter().find_map(|path| std::fs::read(path).ok())?);
        font.tweak.scale = scale;
        fonts.font_data.insert(name.to_owned(), Arc::new(font));
        Some(name.to_owned())
    };
    #[cfg(windows)]
    {
        normal.extend(load("Segoe", &["segoeui.ttf"], 1.07));
        bold.extend(load("Segoe Bold", &["segoeuib.ttf"], 1.07));
        normal.extend(load("YaHei", &["msyh.ttc", "Deng.ttf"], 1.05));
        bold.extend(load("YaHei Bold", &["msyhbd.ttc", "Dengb.ttf"], 1.05));
    }
    #[cfg(target_os = "macos")]
    {
        normal.extend(load(
            "PingFang",
            &[
                "/System/Library/Fonts/PingFang.ttc",
                "/System/Library/Fonts/STHeiti Light.ttc",
            ],
            1.15,
        ));
        bold.extend(load(
            "Heiti",
            &["/System/Library/Fonts/STHeiti Medium.ttc"],
            1.15,
        ));
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        normal.extend(load(
            "Sans",
            &["/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"],
            1.1,
        ));
        bold.extend(load(
            "Sans Bold",
            &["/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"],
            1.1,
        ));
        normal.extend(load(
            "Noto CJK",
            &[
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            ],
            1.15,
        ));
        bold.extend(load(
            "Noto CJK Bold",
            &[
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
                "/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc",
            ],
            1.15,
        ));
    }
    normal.extend(defaults);
    bold.extend(normal.clone());
    fonts
        .families
        .insert(FontFamily::Proportional, normal.clone());
    fonts
        .families
        .insert(FontFamily::Name("KoBold".into()), bold);
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .extend(normal);
    ctx.set_fonts(fonts);

    // 为标准输入框、菜单、弹层和滚动区指定与插画相同的色系。
    let mut visuals = Visuals::dark();
    visuals.weak_text_color = Some(MUTED);
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.window_stroke = Stroke::new(1.0_f32, OUTLINE);
    // 窗口与弹出菜单使用下投阴影；静态面板只使用明度差，列表滚动不增加阴影绘制开销。
    visuals.window_shadow.offset = [0, 8];
    visuals.window_shadow.blur = 22;
    visuals.window_shadow.spread = 0;
    visuals.popup_shadow.offset = [0, 5];
    visuals.popup_shadow.blur = 14;
    visuals.popup_shadow.spread = 0;
    visuals.window_corner_radius = CORNER_RADIUS;
    visuals.menu_corner_radius = CORNER_RADIUS;
    visuals.faint_bg_color = HOVER;
    visuals.extreme_bg_color = BG;
    // 原生输入、代码片段和文本光标也沿用同一套主题色。
    visuals.code_bg_color = BG;
    visuals.text_cursor.stroke.color = MINT;
    visuals.hyperlink_color = MINT;
    visuals.selection.bg_fill = ACCENT_FILL;
    visuals.selection.stroke = Stroke::new(1.0_f32, MINT);
    visuals.warn_fg_color = AMBER;
    visuals.error_fg_color = ERROR;
    for (widget, bg, fg) in [
        (&mut visuals.widgets.noninteractive, PANEL, TEXT),
        (&mut visuals.widgets.inactive, PANEL, TEXT),
        (&mut visuals.widgets.hovered, HOVER, MINT),
        (&mut visuals.widgets.active, SELECTED, MINT),
        (&mut visuals.widgets.open, SELECTED, MINT),
    ] {
        widget.corner_radius = CORNER_RADIUS;
        widget.bg_fill = bg;
        widget.weak_bg_fill = bg;
        widget.fg_stroke = Stroke::new(1.5_f32, fg);
        widget.bg_stroke = Stroke::new(1.0_f32, OUTLINE);
        widget.expansion = 0.;
    }
    ctx.set_visuals(visuals);
    ctx.style_mut(|style| {
        style.animation_time = liquid::OPEN_TIME;
        style.spacing.item_spacing = vec2(8., 8.);
        style.spacing.button_padding = vec2(10., 6.);
        style.spacing.window_margin = Margin::same(18);
        style.spacing.interact_size.y = 30.;
        style.spacing.scroll.floating = true;
        style.spacing.scroll.bar_width = 7.;
        style
            .text_styles
            .insert(TextStyle::Button, face(14., false));
        style.text_styles.insert(TextStyle::Body, face(14., false));
        style
            .text_styles
            .insert(TextStyle::Heading, face(20., true));
        style.text_styles.insert(TextStyle::Small, face(12., false));
        style.interaction.tooltip_delay = 0.38;
    });
    // DPI 缩放交给系统管理，避免单独缩放文字挤压窗口边距。
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w.max(0.), h.max(0.)))
}
pub fn centered(center: Pos2, size: f32) -> Rect {
    Rect::from_center_size(center, Vec2::splat(size))
}

/// 用单行省略保护图标、右侧信息和点击区的边距。返回实际占用宽度供标签定位。
pub fn line(
    ui: &Ui,
    area: Rect,
    text: &str,
    size: f32,
    bold: bool,
    color: Color32,
    align: Align,
) -> f32 {
    if area.width() < 1. || text.is_empty() {
        return 0.;
    }
    let mut job =
        LayoutJob::simple_singleline(text.replace(['\n', '\r'], " "), face(size, bold), color);
    job.wrap = TextWrapping::truncate_at_width(area.width());
    let galley = ui.painter().layout_job(job);
    let span = galley.size();
    let position = Align2([align, Align::Center]).align_size_within_rect(span, area);
    ui.painter()
        .with_clip_rect(area.intersect(ui.clip_rect()))
        .galley(position.min, galley, color);
    span.x
}

/// 路径和实例名保留首尾两段。用实际字体二分查找能放下的最大字符数，兼顾数字与汉字。
pub fn middle_line(ui: &Ui, area: Rect, text: &str, size: f32, bold: bool, color: Color32) -> bool {
    if area.width() < 1.0 || !ui.is_rect_visible(area) {
        return false;
    }
    let measure = |value: &str| {
        ui.painter()
            .layout_no_wrap(value.to_owned(), face(size, bold), color)
            .size()
            .x
    };
    let fitted = fit_middle(text, area.width(), measure);
    line(ui, area, &fitted, size, bold, color, Align::Min);
    matches!(fitted, std::borrow::Cow::Owned(_))
}

/// 所有实例标题和路径共用相同的宽度策略，完整显示时借用原文，省略时才分配结果。
pub fn fit_middle(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> std::borrow::Cow<'_, str> {
    let count = text.chars().count();
    if count <= 512 && measure(text) <= width {
        return std::borrow::Cow::Borrowed(text);
    }
    let compact = |length: usize| {
        let head: String = text.chars().take(length.div_ceil(2)).collect();
        let tail: Vec<_> = text.chars().rev().take(length / 2).collect();
        let end: String = tail.into_iter().rev().collect();
        format!("{head}…{end}")
    };
    let mut lo = 0;
    let mut hi = count.min(512);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if measure(&compact(mid)) <= width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    std::borrow::Cow::Owned(compact(lo))
}

/// 缓存只包含近期绘制过的内置图标，按帧淘汰已离开的页面，避免遍历过的所有按钮纹理常驻。
#[derive(Clone, Default)]
struct Glyphs {
    checked: u64,
    entries: std::collections::HashMap<Id, (TextureHandle, u64)>,
}

/// 用资源名复用图标、风景缩略图和界面遮罩。调用方只传入数量有上限的内置资源键。
pub(crate) fn texture(
    ctx: &Context,
    name: &str,
    make: impl FnOnce() -> ColorImage,
) -> TextureHandle {
    let cache_id = Id::new("ko-artwork");
    let key = Id::new(name);
    let frame = ctx.cumulative_frame_nr();
    let hit = ctx.data_mut(|data| {
        let cache = data.get_temp_mut_or_default::<Glyphs>(cache_id);
        // 以帧为单位，静止时不主动唤醒。允许短暂离开和过渡动画重复使用同一份图标。
        if frame.saturating_sub(cache.checked) >= 60 {
            cache
                .entries
                .retain(|_, (_, last)| frame.saturating_sub(*last) <= 90);
            cache.checked = frame;
        }
        cache.entries.get_mut(&key).map(|(texture, last)| {
            *last = frame;
            texture.clone()
        })
    });
    if let Some(texture) = hit {
        return texture;
    }
    // 栅格化和上传必须放在数据锁外，避免重入 egui 上下文。
    let texture = ctx.load_texture(name, make(), TextureOptions::LINEAR);
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Glyphs>(cache_id)
            .entries
            .insert(key, (texture.clone(), frame));
    });
    texture
}

/// 只栅格化界面符号。手持物由游戏模型和角色三维网格统一投影。
fn svg(key: &str) -> ColorImage {
    // 首页导航使用统一的线性符号，独立物件和小尺寸像素图继续使用各自的内嵌资源。
    let source=match key {
        name if name.starts_with("line-") => icons::outline(name),
        "ko"=>include_str!("../assets/ko.svg").to_owned(),
        // 主导航有专用的像素图案，其他工具栏仍沿用各自的图标。
        "nav-library"=>include_str!("../assets/nav-library.svg").to_owned(),
        "nav-add"=>include_str!("../assets/nav-add.svg").to_owned(),
        "nav-server"=>include_str!("../assets/nav-server.svg").to_owned(),
        "nav-rooms"=>include_str!("../assets/nav-rooms.svg").to_owned(),
        // 标题栏单独使用像素窗口控件，避免改动其他页面复用的还原、最小化等符号。
        "nav-settings"=>include_str!("../assets/nav-settings.svg").to_owned(),
        "nav-minimize"=>include_str!("../assets/nav-minimize.svg").to_owned(),
        "nav-maximize"=>include_str!("../assets/nav-maximize.svg").to_owned(),
        "nav-restore"=>include_str!("../assets/nav-restore.svg").to_owned(),
        "nav-close"=>include_str!("../assets/nav-close.svg").to_owned(),
        // 加载器图标随程序内嵌，网络断开或版本目录仍在加载时也能立刻识别来源。
        "loader-fabric"=>include_str!("../assets/loader-fabric.svg").to_owned(),
        "loader-quilt"=>include_str!("../assets/loader-quilt.svg").to_owned(),
        "loader-forge"=>include_str!("../assets/loader-forge.svg").to_owned(),
        "loader-neoforge"=>include_str!("../assets/loader-neoforge.svg").to_owned(),
        // 详情操作与设置分区共用同一组彩色物件。使用专用键，其他页面的单色符号不会变样。
        "kit-java"=>include_str!("../assets/kit-java.svg").to_owned(),
        "kit-memory"=>include_str!("../assets/kit-memory.svg").to_owned(),
        "kit-screen"=>include_str!("../assets/kit-screen.svg").to_owned(),
        "kit-mods"=>include_str!("../assets/kit-mods.svg").to_owned(),
        "kit-settings"=>include_str!("../assets/kit-settings.svg").to_owned(),
        "kit-terminal"=>include_str!("../assets/kit-terminal.svg").to_owned(),
        "kit-folder"=>include_str!("../assets/kit-folder.svg").to_owned(),
        "kit-gpu"=>include_str!("../assets/kit-gpu.svg").to_owned(),
        "kit-clock"=>include_str!("../assets/kit-clock.svg").to_owned(),
        "multiply"=>include_str!("../assets/multiply.svg").to_owned(),
        "fox"=>include_str!("../assets/fox.svg").to_owned(),
        "world"=>include_str!("../assets/world.svg").to_owned(),
        "chest"=>include_str!("../assets/chest.svg").to_owned(),
        "camera"=>include_str!("../assets/camera.svg").to_owned(),
        "book"=>include_str!("../assets/book.svg").to_owned(),
        "microsoft"=>r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill='#f35325' d='M2 2h9v9H2z'/><path fill='#81bc06' d='M13 2h9v9h-9z'/><path fill='#05a6f0' d='M2 13h9v9H2z'/><path fill='#ffba08' d='M13 13h9v9h-9z'/></svg>"#.into(),
        "release"|"snapshot"=>block_svg(key=="snapshot"),
        _=>icons::source(key).unwrap_or_else(|| panic!("缺少像素图标：{key}")).to_owned(),
    };
    let tree = resvg::usvg::Tree::from_str(&source, &Default::default()).expect("内置 SVG 无效");
    // 常规 SVG 以三至四倍控件尺寸栅格化，避免为每个 16 像素的按钮常驻一张大图。
    let width = match key {
        "fox" => 224,
        // 首页空存档插画为 32 格，放大预览时也保留山顶、树枝和瀑布的单格高光。
        "world-import" => 128,
        // 轨道和滑钮按各自网格的四倍栅格化，让切角和亮面保持清晰。
        "switch-track" => 80,
        "switch-thumb" | "switch-check" => 48,
        name if name.starts_with("line-") => 96,
        name if name.starts_with("nav-") => 100,
        name if name.starts_with("kit-") => 144,
        "ko" | "world" | "chest" | "camera" | "book" | "microsoft" | "release" | "snapshot" => 120,
        // 16 格画布放大到整数倍再采样，分数缩放时依然能保留一格宽的高光。
        _ => 64,
    };
    let ratio = width as f32 / tree.size().width();
    let height = (tree.size().height() * ratio).round() as u32;
    let mut image = resvg::tiny_skia::Pixmap::new(width, height).expect("无法创建图标画布");
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(ratio, ratio),
        &mut image.as_mut(),
    );
    ColorImage::from_rgba_premultiplied([width as usize, height as usize], image.data())
}

fn block_svg(snapshot: bool) -> String {
    // 版本行的像素方块沿用原生画笔的各个面与高光坐标，正式版和快照采用不同材质。
    let colors = if snapshot {
        [
            "febf62", "d37c32", "a8512a", "f69f42", "ca6829", "ffdf92", "ffe8b3", "af5328",
        ]
    } else {
        [
            // 正式版用雪顶方块呼应星夜山景，冷暖色差让快照版在密集列表里仍容易辨认。
            "cbdcff", "777da8", "4c4e7d", "97aeef", "7689d2", "f2f7ff", "e6edff", "545b89",
        ]
    };
    let mut source = String::from("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 35'>");
    for (path, color) in [
        "M0 9 16 0 32 9 16 18Z",
        "M0 9 16 18 16 35 0 26Z",
        "M16 18 32 9 32 26 16 35Z",
        "M0 9 16 18 16 24 10 21 10 24 5 21 5 17 0 15Z",
        "M16 18 32 9 32 15 28 17 28 20 23 23 23 20 16 24Z",
        "M6 8 13 4 16 6 9 10Z",
        "M16 12 21 9 24 11 19 14Z",
        "M3 21 7 23 7 27 3 25Z",
    ]
    .into_iter()
    .zip(colors)
    {
        source.push_str(&format!("<path d='{path}' fill='#{color}'/>"));
    }
    source.push_str("</svg>");
    source
}

pub fn glyph(ui: &Ui, key: &str, area: Rect, color: Color32) {
    if key.is_empty() || !area.is_positive() || !ui.is_rect_visible(area) || color.a() == 0 {
        return;
    }
    // 相同物件的小图和大图共用缓存。彩色图保留原色，仍接收调用处的禁用和过渡透明度。
    // 角色布局用与场景顶部相同的轮廓线。真实方块、品牌及加载器物件仍然使用原始彩色素材。
    let key = if scene::active() { icons::scene_key(key) } else { icons::canonical(key) };
    let image = texture(ui.ctx(), key, || svg(key));
    let tint = if icons::tinted(key) {
        // 小符号跟随文字颜色，避免浅色主题和主按钮上的勾、箭头丢失对比度。
        theme::resolve(color)
    } else {
        Color32::from_white_alpha(color.a())
    };
    ui.painter()
        .image(image.id(), area, rect(0., 0., 1., 1.), tint);
}

/// 下拉选择沿用原生弹层、键盘与焦点处理，箭头和目录树共用一套像素阶梯。
pub(crate) fn combo(id: impl std::hash::Hash) -> ComboBox {
    ComboBox::from_id_salt(id).icon(|ui, area, style, open| {
        glyph(ui, if open { "up" } else { "down" }, area, style.fg_stroke.color);
    })
}

/// 折叠标题保留原本的展开动画，图标只切换方向，旋转插值不会把方格边缘拉斜。
pub(crate) fn disclosure(title: impl Into<WidgetText>) -> CollapsingHeader {
    CollapsingHeader::new(title).icon(|ui, open, response| {
        let color = ui.style().interact(response).fg_stroke.color;
        glyph(ui, if open >= 0.5 { "down" } else { "tree-right" }, response.rect, color);
    })
}

/// 在原生文本布局中预留图标槽，换行、无文字的选框和整行点击都只生成一条响应。
pub(crate) fn pixel_check<'a>(checked: &'a mut bool, title: impl IntoAtoms<'a>) -> impl Widget + 'a {
    check_state(checked, title, false)
}

pub(crate) fn check_state<'a>(checked: &'a mut bool, title: impl IntoAtoms<'a>, partial: bool) -> impl Widget + 'a {
    let mut atoms = title.into_atoms();
    move |ui: &mut Ui| {
        let slot = Id::new("ko-checkbox-icon");
        let size = ui.spacing().icon_width;
        let height = size.max(ui.spacing().interact_size.y);
        let caption = atoms.text().map(String::from).unwrap_or_default();
        atoms.push_left(Atom::custom(slot, vec2(size, height)));
        let mut layout = AtomLayout::new(atoms)
            .min_size(Vec2::splat(height))
            .sense(Sense::click())
            .allocate(ui);
        // 无障碍信息、禁用和键盘触发使用同一响应，状态变化当帧即可被上层保存。
        if layout.response.clicked() {
            *checked = !*checked;
            layout.response.mark_changed();
        }
        layout.response.widget_info(|| {
            if partial {
                WidgetInfo::labeled(WidgetType::Checkbox, ui.is_enabled(), &caption)
            } else {
                WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), *checked, &caption)
            }
        });
        layout.fallback_text_color = ui.style().interact(&layout.response).text_color();
        let painted = layout.paint(ui);
        if let Some(area) = painted.rect(slot) {
            let state = if partial && !painted.response.changed() { "box-partial" }
                else if *checked { "box-full" } else { "box-empty" };
            let active = *checked || partial || painted.response.hovered() || painted.response.has_focus();
            glyph(ui, state, centered(area.center(), size + 2.), if active { MINT } else { MUTED });
        }
        painted.response
    }
}

pub fn portrait(ui: &Ui, area: Rect, uuid: &str) {
    // 小狐狸的围巾按公开 UUID 取色，不需要联网下载皮肤。
    let hue = u16::from_str_radix(uuid.get(..3).unwrap_or(""), 16).unwrap_or_default() % 360;
    let scarf = Color32::from(egui::ecolor::Hsva::new(hue as f32 / 360., 0.59, 0.68, 1.));
    let colors = [
        Color32::from_rgb(223, 118, 54),
        Color32::from_rgb(54, 46, 45),
        Color32::from_rgb(255, 227, 183),
        Color32::WHITE,
        scarf,
        scarf.gamma_multiply(0.75),
    ];
    let step = area.width() / 12.;
    for (y, row) in [
        "aa........aa",
        "aba......aba",
        "abbaaaaaabba",
        "aaaaaaaaaaaa",
        "aaaaccccaaaa",
        "caaccccccaac",
        "ccbdccccdbcc",
        "ccbbccccbbcc",
        "cccccccccccc",
        ".ccccbbcccc.",
        "..eeeeeeee..",
        "...ffffff...",
    ]
    .iter()
    .enumerate()
    {
        for (x, c) in row.bytes().enumerate().filter(|(_, c)| *c != b'.') {
            let cell = rect(
                area.left() + x as f32 * step,
                area.top() + y as f32 * step,
                step + 0.15,
                step + 0.15,
            );
            ui.painter()
                .rect_filled(cell, 0, colors[(c - b'a') as usize]);
        }
    }
}

/// 全幅封面与嵌入式横幅共用裁剪锚点，不重新分配缩放后的纹理。
fn scene_crop(texture: TextureHandle, area: Rect) -> (TextureHandle, Rect) {
    // 使用原图和原构图锚点，窗口越窄越优先保留右侧的主体。裁剪只改变纹理坐标。
    let size = texture.size_vec2();
    let scale = (area.width() / size.x).max(area.height() / size.y);
    let span = area.size() / scale / size;
    // 雪谷在 1016 : 492 时显示完整原片。窄屏逐渐移向狐狸与屋顶，宽屏优先保留山腰和湖面。
    // 判断实际纹理而非请求键，手动指定的全景与照片仍沿用各自的取景规则。
    if texture.name() == "northern-valley" {
        let crop = (Vec2::splat(1.) - span).max(Vec2::ZERO);
        let left = crop.x * (0.5 + ((crop.x - 0.02) * 1.5).clamp(0., 0.235));
        let top = crop.y * (0.5 + (crop.y * 0.4).min(0.18));
        return (texture, rect(left, top, span.x, span.y));
    }
    let left = (0.735 - span.x * 0.735).clamp(0., (1. - span.x).max(0.));
    let top = (1. - span.y) * 0.40;
    (texture, rect(left, top, span.x, span.y))
}

/// 设置页把风景留在右侧，标题所在的左侧与页面底色融为一体。横幅裁剪只改变纹理坐标。
pub(crate) fn settings_banner(ui: &Ui, area: Rect, picture: TextureHandle, reserved: f32) {
    // 不让超宽窗口把山脊和地标裁成一条细线；长标题靠右的部分仍落在实色保护区内。
    let width = (area.width() * 0.80)
        .min(area.height() * 6.8)
        .min((area.width() - reserved).max(0.) * 1.34);
    if width < 1. {
        return;
    }
    let view = area.with_min_x(area.right() - width);
    let (image, uv) = scene_crop(picture, view);
    ui.painter().image(image.id(), view, uv, Color32::WHITE);
    theme::shade(ui, view, CornerRadius::ZERO);

    // 同一张透明度纹理适配所有主题，左边沿和下边沿精确回到画布色，保留右上方地标的亮度。
    let fade = texture(ui.ctx(), "settings-panorama-fade", || {
        let mut mask = ColorImage::filled([128, 64], Color32::TRANSPARENT);
        for y in 0..64 {
            let bottom = (y as f32 / 63.).powf(5.);
            for x in 0..128 {
                let t = (x as f32 / 82.).min(1.);
                let light = t * t * (3. - 2. * t) * (1. - bottom);
                mask[(x, y)] = Color32::from_white_alpha(((1. - light) * 255.).round() as u8);
            }
        }
        mask
    });
    ui.painter()
        .image(fade.id(), view, rect(0., 0., 1., 1.), theme::resolve(BG));
}

/// 首页与独立封面共用取景和异步交叠。返回本帧实际参与绘制的底图，避免遮罩再次查询主题和纹理。
fn panorama(
    ui: &Ui,
    key: &str,
    area: Rect,
    picture: Option<(&TextureHandle, Rect, f32)>,
    corners: CornerRadius,
) -> Option<TextureHandle> {
    let image = |texture: &TextureHandle, uv: Rect, opacity: f32| {
        Image::new((texture.id(), area.size()))
            .uv(uv)
            .corner_radius(corners)
            .tint(Color32::WHITE.gamma_multiply(opacity))
            .paint_at(ui, area);
    };
    // 尚未加载完成时复用全景，获得完整不透明图片后即可跳过底图绘制。
    let scene = if picture.is_none_or(|(_, _, opacity)| opacity < 1.) {
        // 场景键已按当前配色选定，避免初雪主题把所有实例都展开成同一张晴空。
        let (background, uv) = scene_crop(theme::background_for(ui, key, key), area);
        image(&background, uv, 1.);
        Some(background)
    } else {
        None
    };
    if let Some((texture, uv, opacity)) = picture {
        image(texture, uv, opacity);
    }
    theme::shade(ui, area, corners);
    scene
}

/// 封面下沿的渐变和实际工具行共用同一尺寸，不能随窗口比例变化而错位。
pub(crate) fn instance_action_band(height: f32) -> f32 {
    (height * (72. / 492.)).clamp(36., 86.)
}

/// 经典首页将原来的全景直接铺到操作行，主题压暗、异步交叠与自选图裁剪仍由同一套绘制负责。
pub(crate) fn instance_landscape(
    ui: &Ui,
    key: &str,
    area: Rect,
    picture: Option<(&TextureHandle, Rect, f32)>,
) {
    let scene = panorama(ui, key, area, picture, CornerRadius::ZERO);
    // 按真实图源选择文字保护强度。仅当自动雪谷确实在画面里时才放开左侧山脊的亮度；
    // 用户照片渐入期间同步增强对比度，不能在最后一帧突然切换整幅遮罩。
    let protect = if ui.visuals().dark_mode
        && scene.is_some_and(|image| image.name() == "northern-valley")
    {
        picture.map_or(0., |(_, _, amount)| amount)
    } else {
        1.
    };
    let background = theme::resolve(BG);
    let shadow = if background == BG { Color32::from_rgb(8, 17, 40) } else { background };
    // 各渐变只需每个色标两枚顶点。直接按当前主题与画布尺寸插值，不生成逐像素遮罩或重复解码。
    let mut mesh = epaint::Mesh::default();
    let mut gradient = |bounds: Rect, horizontal: bool, tint: Color32, stops: &[(f32, f32)]| {
        for (index, &(position, alpha)) in stops.iter().enumerate() {
            let start = mesh.vertices.len() as u32;
            let color = tint.gamma_multiply(alpha);
            if horizontal {
                let left = bounds.left() + bounds.width() * position;
                mesh.colored_vertex(pos2(left, bounds.top()), color);
                mesh.colored_vertex(pos2(left, bounds.bottom()), color);
            } else {
                let top = bounds.top() + bounds.height() * position;
                mesh.colored_vertex(pos2(bounds.left(), top), color);
                mesh.colored_vertex(pos2(bounds.right(), top), color);
            }
            if index > 0 {
                mesh.add_triangle(start - 2, start - 1, start);
                mesh.add_triangle(start, start - 1, start + 1);
            }
        }
    };
    // 左边保留山谷纵深，右半不盖住极光和屋灯。明亮照片与浅色主题在标题后保留更多底色。
    gradient(area, true, shadow, &[
        (0., 0.72 + 0.16 * protect),
        (0.34, 0.24 + 0.48 * protect),
        (0.60, 0.36 * protect),
        (0.78, 0.),
    ]);
    // 下沿先柔和收起雪地，再在操作行后补足对比度。最后一行精确回到画布色，不留横向接缝。
    gradient(area, false, background, &[(0.69, 0.), (0.81, 0.227), (0.94, 0.90), (1., 1.)]);
    let band = instance_action_band(area.height());
    let actions = area.with_min_y(area.bottom() - band);
    gradient(actions, false, background, &[(0., 0.), (0.40, 0.79), (0.96, 1.), (1., 1.)]);
    ui.painter().add(Shape::mesh(mesh));
}

/// 联机和服务端页的嵌入风景仍从右上方延伸到画布，左侧及底边与周围实色背景相接。
pub(crate) fn home_landscape(
    ui: &Ui,
    key: &str,
    area: Rect,
    picture: Option<(&TextureHandle, Rect, f32)>,
) {
    // 自选图、整合包和内置风景使用同一幅遮罩。窗口变化时只改变绘制位置，不再解码或逐帧生成渐变。
    panorama(ui, key, area, picture, CornerRadius::ZERO);
    let fade = texture(ui.ctx(), "home-landscape-fade", || {
        let mut mask = ColorImage::filled([192, 112], Color32::TRANSPARENT);
        // 两端斜率为零，实色区和透图区的连接处不留下笔直的接缝。
        let smooth = |value: f32| {
            let unit = value.clamp(0., 1.);
            unit * unit * (3. - 2. * unit)
        };
        for row in 0..112 {
            let height = row as f32 / 111.;
            // 上半段保留天空和建筑，越靠近下方操作区越早收起左侧亮部。
            for column in 0..192 {
                let width = column as f32 / 191.;
                let side = smooth((width - 0.10 - 0.12 * height) / 0.55);
                // 窄窗口的更多菜单会移到山脚，提前淡出这一带；最右侧仍能看见远处的水面。
                let reach = smooth((width - 0.56) / 0.40);
                let bottom = 1. - smooth((height - 0.33 - 0.15 * reach) / (0.56 - 0.04 * reach));
                let alpha = (255. * (1. - side * bottom)).round() as u8;
                mask[(column, row)] = Color32::from_white_alpha(alpha);
            }
        }
        mask
    });
    // 纹理只存透明度，实际底色跟随主题动画。浅色主题和高亮自选图也不需要黑色标题底板。
    ui.painter()
        .image(fade.id(), area, rect(0., 0., 1., 1.), theme::resolve(BG));
}

/// 联机和版本页的独立封面仍使用四角圆框与深色文字保护层。
pub fn postcard(ui: &Ui, key: &str, area: Rect, picture: Option<(&TextureHandle, Rect, f32)>) {
    panorama(ui, key, area, picture, CORNER_RADIUS);
    postcard_shade(ui, area);
}

/// 同一套文字保护既可覆盖传统封面，也可压住玻璃窗内透出的真实场景。
fn postcard_shade(ui: &Ui, area: Rect) {
    // 左下角保证标题可读，保留上部天空和右侧主体的颜色。遮罩只生成一次，缩放时复用。
    let shade = texture(ui.ctx(), "postcard-shade", || {
        let mut mask = ColorImage::filled([64, 96], Color32::TRANSPARENT);
        for y in 0..96 {
            let height = y as f32 / 95.;
            let base = 0.07 + 0.84 * height.powf(3.4);
            for x in 0..64 {
                let left = (1. - x as f32 / 63.).powi(2);
                let alpha = base + (1. - base) * left * (0.22 + 0.58 * height);
                mask[(x, y)] = Color32::from_rgba_unmultiplied(5, 12, 30, (255. * alpha) as u8);
            }
        }
        mask
    });
    Image::new((shade.id(), area.size()))
        .corner_radius(CORNER_RADIUS)
        .paint_at(ui, area);
}

/// 角色场景与实例封面各用独立机位的游戏实拍图，复用相同的解码与纹理缓存。
pub fn scenery(ui: &Ui, key: &str) -> TextureHandle {
    cached_scenery(ui, key, |small| panorama_pixels(Location::cover_bytes(key, false), small))
}

/// 已显示的两张风景用于折返，另设一个尚未上传的候选槽，快速扫过实例列表不会排队解码整座库。
#[derive(Clone, Default)]
struct Scenery {
    small: bool,
    recent: Vec<TextureHandle>,
    pending: Option<PendingPhoto>,
}

#[derive(Clone)]
struct PendingPhoto {
    key: &'static str,
    camera: Option<Location>,
    pixels: Arc<std::sync::OnceLock<Arc<ColorImage>>>,
}

/// 预取与正式显示使用同一套物理像素阈值和回差，跨屏时立即放弃不再匹配的候选照片。
fn scenery_cache<T>(ui: &Ui, visit: impl FnOnce(&mut Scenery) -> T) -> T {
    let ctx = ui.ctx();
    let pixels = ctx.content_rect().size() * ctx.pixels_per_point();
    ctx.data_mut(|data| {
        let cache = data.get_temp_mut_or_default::<Scenery>(Id::new("current-scene"));
        let small = pixels.x <= if cache.small { 1240. } else { 1120. }
            && pixels.y <= if cache.small { 870. } else { 790. };
        if cache.small != small {
            cache.recent.clear();
            cache.pending = None;
            cache.small = small;
        }
        visit(cache)
    })
}

/// 只准备内置图片，不碰实例文件、用户壁纸或网络。预取和正式命中同一个槽时至多解码一次。
pub(crate) fn prepare_scenery(ui: &Ui, place: Location, character: bool, selected: bool) {
    let key = if character {
        place.plate().key
    } else {
        place.cover()
    };
    let request = scenery_cache(ui, |cache| {
        if cache.recent.iter().any(|texture| texture.name() == key)
            || cache.pending.as_ref().is_some_and(|photo| {
                photo.key == key || (!selected && photo.pixels.get().is_none())
            })
        {
            return None;
        }
        // 直接点选可以替换仍在排队的悬停预测。队列只持弱引用，过期的请求轮到时直接跳过。
        let pixels = Arc::new(std::sync::OnceLock::new());
        let request = Arc::downgrade(&pixels);
        cache.pending = Some(PendingPhoto {
            key,
            camera: character.then_some(place),
            pixels,
        });
        Some((cache.small, request))
    });
    if let Some((small, pixels)) = request {
        // 只把像素送回缓存，不从工作线程调用界面或触发一次无意义的刷新。
        paint_pool().spawn(move || {
            let Some(pixels) = pixels.upgrade() else {
                return;
            };
            pixels.get_or_init(|| {
                Arc::new(if character {
                    place.plate().pixels(small)
                } else {
                    panorama_pixels(Location::cover_bytes(key, false), small)
                })
            });
        });
    }
}

fn cached_scenery(ui: &Ui, key: &str, make: impl FnOnce(bool) -> ColorImage) -> TextureHandle {
    let (cached, pending, small) = scenery_cache(ui, |cache| {
        let cached = cache
            .recent
            .iter()
            .position(|image| image.name() == key)
            .map(|index| {
                cache.recent.swap(0, index);
                cache.recent[0].clone()
            });
        let pending = cache
            .pending
            .as_ref()
            .filter(|photo| photo.key == key)
            .cloned();
        if pending
            .as_ref()
            .is_some_and(|photo| photo.pixels.get().is_some())
        {
            cache.pending = None;
        }
        (cached, pending, cache.small)
    });
    if let Some(handle) = cached {
        return handle;
    }
    // 快速连选时只在新图尚未显现的交叠初段借用同一机位的预览，绝不在窗口线程等待解码。
    // 预览不进入高清缓存；原片就绪后直接接手当前进度，不再次播放切换或重新计算人物动作。
    let pixels = if let Some(photo) = pending {
        let Some(pixels) = photo.pixels.get() else {
            ui.ctx().request_repaint();
            return match photo.camera {
                Some(place) => place.plate().thumbnail(ui),
                None => scenery_preview(ui, key),
            };
        };
        pixels.clone()
    } else {
        Arc::new(make(small))
    };
    let texture = ui.ctx().load_texture(key, pixels, TextureOptions::LINEAR);
    scenery_cache(ui, |cache| {
        cache.recent.truncate(1);
        cache.recent.insert(0, texture.clone());
    });
    texture
}

/// 选服与游戏窗口比例预览共用小图，不挤占正文两张大图的缓存位。离开页面后随普通图标一起回收。
pub(crate) fn scenery_preview(ui: &Ui, key: &str) -> TextureHandle {
    texture(ui.ctx(), &format!("scene-preview-{key}"), || {
        panorama_pixels(Location::cover_bytes(key, true), false)
    })
}

/// 内置全景 PNG 均为无透明度的 RGB8。全尺寸只分配最终像素，常规窗口按 2×2 区域平均以抑制锯齿。
fn panorama_pixels(data: &[u8], small: bool) -> ColorImage {
    let mut reader = png::Decoder::new(std::io::Cursor::new(data))
        .read_info()
        .expect("无法读取内置风景");
    let info = reader.info();
    assert!(
        !info.interlaced
            && reader.output_color_type() == (png::ColorType::Rgb, png::BitDepth::Eight)
    );
    let (width, height) = (info.width as usize, info.height as usize);
    let step = if small { 2 } else { 1 };
    let size = [width.div_ceil(step), height.div_ceil(step)];
    let mut pixels = Vec::with_capacity(size[0] * size[1]);
    let mut first = Vec::with_capacity(width * 3);
    for y in (0..height).step_by(step) {
        let row = reader
            .next_row()
            .expect("解码内置风景失败")
            .expect("内置风景缺少像素行");
        if !small {
            pixels.extend(
                row.data()
                    .chunks_exact(3)
                    .map(|p| Color32::from_rgb(p[0], p[1], p[2])),
            );
            continue;
        }
        // 仅保留上一条扫描线。原图宽高为奇数时复制最后一个像素，避免右下角访问越界。
        first.clear();
        first.extend_from_slice(row.data());
        let second = reader.next_row().expect("解码内置风景失败");
        let second = if y + 1 == height {
            &first[..]
        } else {
            second.as_ref().expect("内置风景缺少像素行").data()
        };
        for (a, b) in first.chunks(6).zip(second.chunks(6)) {
            let next = a.len() - 3;
            let mean = |i: usize| {
                ((a[i] as u16 + a[next + i] as u16 + b[i] as u16 + b[next + i] as u16 + 2) / 4)
                    as u8
            };
            pixels.push(Color32::from_rgb(mean(0), mean(1), mean(2)));
        }
    }
    ColorImage::new(size, pixels)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Plain,
    // 封面下的工具栏共用一条分隔线，只有悬停或键盘聚焦时显示按钮轮廓。
    Tool,
    Primary,
    // 游戏停止操作在封面和深色日志栏上都要与启动、暂停日志有明显区别。
    Stop,
    Glass,
    Login,
    Link,
    Tab,
    Active,
    // 该分组在文字下方共用一块滑动底色，按钮本身只画前景。
    Selected,
    Caption,
    Quit,
}

/// 带悬浮说明的命中区域。调用方给出稳定的语义标识，避免按钮位置改变后沿用另一个动作的点击。
pub fn hit(ui: &Ui, area: Rect, key: impl std::hash::Hash, tip: &str) -> Response {
    let r = ui
        .interact(area, ui.id().with(key), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if tip.is_empty() {
        r
    } else {
        r.on_hover_text(tip)
    }
}

/// 用行本身的标识保存悬停进度，滚动时不会把上一行的高亮带给新条目。
pub fn row_highlight(ui: &Ui, id: Id, area: Rect, active: bool, color: Color32) {
    if !ui.is_rect_visible(area) {
        return;
    }
    let t = liquid::ease(ui.ctx(), id.with("row-highlight"), active);
    if t > 0. {
        ui.painter().rect_filled(area, CORNER_RADIUS, color.gamma_multiply(t));
    }
}

/// 统一绘制像素开关。各页面继续使用自己的命中范围、快捷键和已提交的状态。
pub fn paint_switch(ui: &Ui, id: Id, track: Rect, on: bool, enabled: bool) {
    use egui::emath::GuiRounding;

    if !track.is_positive() || !ui.is_rect_visible(track) {
        return;
    }
    // 点击范围仍由页面分配。图形缩到原有范围内，窄列表和游戏规则卡片共用一套比例。
    let scale = ui.painter().pixels_per_point();
    let side = (track.height() * 0.95).round_to_pixels(scale);
    let width = track.width().round_to_pixels(scale);
    let origin = (track.center() - vec2(width, side) * 0.5).round_to_pixels(scale);
    let t = liquid::switch_progress(ui.ctx(), id.with("switch"), on);
    let alpha = if enabled { 1. } else { 0.5 };

    if scene::active() {
        // 浮层里的开关采用平整的胶囊和圆形滑钮，跟随原有弹性动画，禁用和点击区域不变。
        let bounds = Rect::from_min_size(origin, vec2(width, side));
        let radius = side * 0.5;
        let surface = liquid::mix(OUTLINE, MINT, t);
        ui.painter().rect_filled(bounds, radius, surface.gamma_multiply(alpha));
        let thumb = pos2(origin.x + radius + (width - side) * t, bounds.center().y);
        // 暖金轨道用深色滑钮，浅色主题的靛蓝轨道用白色滑钮，开关位置也提供独立的状态信息。
        let ink = if ui.visuals().dark_mode { liquid::mix(TEXT, BG, t) } else { Color32::WHITE };
        ui.painter().circle_filled(thumb, (radius - 2.).max(1.), ink.gamma_multiply(alpha));
        return;
    }

    // 用滑钮中心确定轨道中线，避免连续多行或不同缩放下轨道高度相差一个像素。
    let margin = (side * 0.10).round_to_pixels(scale);
    let top = (side * 0.24).round_to_pixels(scale);
    let rail = Rect::from_min_size(
        origin + vec2(margin, top),
        vec2(width - 2. * margin, side - 2. * top),
    );
    // 轨道表达状态，降低它和正面的亮度相似度，避免开关开启时轮廓融在一起。
    let rail_color = liquid::mix(OUTLINE, MINT, t * 0.42);
    glyph(ui, "switch-track", rail, rail_color.gamma_multiply(alpha));

    // 关闭时使用冷灰石块，开启时点亮正面。初雪主题用深蓝衬托白勾。
    let stone = liquid::mix(TRACK_OFF, MUTED, 0.65);
    let lift = if ui.visuals().dark_mode { 0.14 } else { 0. };
    let light = liquid::mix(MINT, Color32::WHITE, lift);
    let offset = ((width - side) * t).round_to_pixels(scale);
    let thumb = Rect::from_min_size(origin + vec2(offset, 0.), Vec2::splat(side));
    let color = stone.lerp_to_gamma(light, t).gamma_multiply(alpha);
    glyph(ui, "switch-thumb", thumb, color);

    // 勾与滑钮共用同一像素网格，右半程逐渐显现。只靠位置和形状也能辨认状态。
    let reveal = ((t - 0.5) * 2.).max(0.);
    let ink = theme::resolve(BG).gamma_multiply(alpha * reveal);
    glyph(ui, "switch-check", thumb, ink);
}

fn render_button(ui: &Ui, r: &Response, key: &str, text: &str, tone: Tone) {
    let area = r.rect;
    if !ui.is_rect_visible(area) {
        return;
    }
    // 保持排版宽度和命中范围恒定，动画只影响表面和图标，避免文字在按压时换行。
    let heat = liquid::ease(ui.ctx(), r.id.with("heat"), r.hovered() || r.has_focus());
    let down = liquid::feedback(ui, r);
    // 按压时略微压扁，松开回弹不超过一像素，避免挤到相邻按钮。
    let surface = area.shrink2(vec2(2.2, 2.6) * down);
    // 灰阶悬停层使用纯黑或纯白，避免低透明度预乘时与面板颜色混淆。
    let soft = if ui.visuals().dark_mode {
        Color32::from_white_alpha((22. * heat) as u8)
    } else {
        Color32::from_black_alpha((16. * heat) as u8)
    };
    let tint = |a, b| liquid::mix(a, b, heat);
    let (bg, fg, outline) = match tone {
        Tone::Stop => (
            tint(
                Color32::from_rgb(148, 48, 50),
                Color32::from_rgb(178, 62, 61),
            ),
            Color32::WHITE,
            false,
        ),
        Tone::Primary => (
            if !ui.is_enabled() {
                Color32::from_rgb(147, 149, 173)
            } else {
                liquid::mix(tint(PRIMARY, PRIMARY_HOVER), PRIMARY_DOWN, down)
            },
            PRIMARY_TEXT,
            false,
        ),
        // 浅色登录页使用深靛墨色，四方标志保留原色，按钮与白底表单保持鲜明对比。
        Tone::Login if !ui.visuals().dark_mode => (
            tint(Color32::from_rgb(23, 41, 79), Color32::from_rgb(35, 63, 121)),
            Color32::WHITE,
            false,
        ),
        Tone::Login => (
            tint(
                Color32::from_rgb(248, 249, 255),
                Color32::from_rgb(225, 228, 251),
            ),
            // 微软登录按钮始终为浅色，前景也保持固定墨色。
            Color32::from_rgb(26, 31, 54),
            true,
        ),
        // 照片上的次操作保持深色玻璃，浅色工作区也不让背景高光穿透白字。
        Tone::Glass if scene::active() => (
            tint(Color32::from_rgba_unmultiplied(8, 24, 46, 193), Color32::from_rgb(38, 64, 94)),
            scene::INK,
            true,
        ),
        Tone::Glass => (
            tint(
                Color32::from_rgba_unmultiplied(17, 18, 37, 186),
                Color32::from_rgb(42, 46, 74),
            ),
            Color32::WHITE,
            true,
        ),
        // 表单仅让次操作略微透光，悬停时加深底色；菜单、下拉列表等遮挡层仍然是实色。
        Tone::Plain if scene::active() => (tint(PANEL, HOVER).gamma_multiply(0.70 + heat * 0.25), TEXT, true),
        Tone::Plain => (tint(PANEL, HOVER), TEXT, true),
        Tone::Tool => (tint(SURFACE, SELECTED), tint(TEXT, MINT), false),
        Tone::Active | Tone::Selected | Tone::Tab => {
            // 启用状态有自己的底色，分段导航则由外层滑块绘制底色。两者共享文字的过渡。
            let selected = liquid::ease(ui.ctx(), r.id.with("tab"), tone != Tone::Tab);
            let active = liquid::ease(ui.ctx(), r.id.with("active"), tone == Tone::Active);
            let base = soft.gamma_multiply(1. - selected);
            // 自带滑动底板的分段用主题强调色，与衣柜、设置和来源选择器一致。
            // 独立的启用按钮保留实色底和对应前景，不能把普通操作也误画成分段。
            let ink = if scene::active() && tone != Tone::Active { MINT } else { ACCENT_TEXT };
            (
                liquid::mix(base, ACCENT_FILL, active),
                liquid::mix(TEXT, ink, selected),
                false,
            )
        }
        Tone::Quit => (
            Color32::from_rgb(187, 63, 61).gamma_multiply(heat),
            tint(TEXT, Color32::WHITE),
            false,
        ),
        Tone::Link => (soft, MINT, false),
        _ => (soft, TEXT, false),
    };
    let stroke = if r.has_focus() {
        Stroke::new(1.5_f32, MINT)
    } else if outline {
        Stroke::new(
            1.0_f32,
            if tone == Tone::Glass {
                Color32::from_rgba_unmultiplied(235, 249, 255, (70. + heat * 56.) as u8)
            } else if tone == Tone::Plain && scene::active() {
                let edge = if ui.visuals().dark_mode { scene::edge(ui) } else { OUTLINE.gamma_multiply(0.65) };
                tint(edge, OUTLINE)
            } else {
                if ui.visuals().dark_mode { tint(DIVIDER, OUTLINE) } else { tint(OUTLINE, MINT) }
            },
        )
    } else {
        Stroke::NONE
    };
    // 悬停、按压与回弹只改变表面大小和颜色，焦点描边始终跟随同一条圆角轮廓。
    ui.painter().rect(surface, CORNER_RADIUS, bg, stroke, StrokeKind::Inside);
    let large = area.height() >= 45.;
    let size = if area.height() >= 52. && area.width() >= 154. && tone == Tone::Primary {
        // 为主要启动操作保留更醒目的字号，其他紧凑工具条维持正文尺寸。
        19.
    } else if large {
        16.
    } else if matches!(tone, Tone::Primary | Tone::Stop) {
        15.
    } else {
        14.
    };
    let font = face(
        size,
        matches!(tone, Tone::Primary | Tone::Stop | Tone::Login),
    );
    let icon_size = if key.is_empty() {
        0.
    } else if key == "microsoft" {
        23.
    } else if key.starts_with("nav-") {
        // 像素齿轮和窗口按钮共用 20 格画布，状态变化只调整位置和底板。
        20.
    } else if large && !text.is_empty() {
        21.
    } else {
        17.
    };
    let gap = if !text.is_empty() && !key.is_empty() {
        8.
    } else {
        0.
    };
    let mut label = LayoutJob::simple_singleline(text.to_owned(), font, fg);
    label.wrap = TextWrapping::truncate_at_width((area.width() - icon_size - gap - 8.).max(1.));
    let label = ui.painter().layout_job(label);
    let center = area.center() + vec2(0., down);
    let start = center.x - (label.size().x + icon_size + gap) * 0.5;
    if icon_size > 0. {
        glyph(
            ui,
            key,
            centered(
                pos2(start + icon_size * 0.5, center.y - heat),
                if key.starts_with("nav-") {
                    icon_size
                } else {
                    icon_size * (1. + heat * 0.09 - down * 0.18)
                },
            ),
            fg,
        );
    }
    if !text.is_empty() {
        ui.painter().galley(
            pos2(start + icon_size + gap, center.y - label.size().y * 0.5),
            label,
            fg,
        );
    }
}

/// 让普通按钮与按需显示的图标共用命中区、键盘焦点、读屏名称和提示。
fn button_response(ui: &Ui, area: Rect, key: &str, text: &str, tip: &str) -> Response {
    let response = hit(ui, area, (key, text, tip), tip);
    response.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            ui.is_enabled(),
            if text.is_empty() { tip } else { text },
        )
    });
    response
}

pub fn btn(ui: &Ui, area: Rect, key: &str, text: &str, tip: &str, tone: Tone) -> Response {
    let response = button_response(ui, area, key, text, tip);
    render_button(ui, &response, key, text, tone);
    response
}

/// 次要操作随所属区域显示，但每帧都登记真实按钮。键盘聚焦和拖出按钮前的按压同样可见。
pub(crate) fn context_icon(
    ui: &Ui,
    area: Rect,
    key: &str,
    tip: &str,
    tone: Tone,
    visible: bool,
) -> Response {
    let response = button_response(ui, area, key, "", tip);
    if visible || response.hovered() || response.has_focus() || response.is_pointer_button_down_on() {
        render_button(ui, &response, key, "", tone);
    }
    response
}

// 流式布局中的按钮只分配一次矩形，自动 ID 和键盘焦点均由同一条响应维护。
fn inline_button(
    ui: &mut Ui,
    width: f32,
    key: &str,
    text: &str,
    tip: &str,
    tone: Tone,
) -> Response {
    let (_, response) = ui.allocate_exact_size(vec2(width, 34.), Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            ui.is_enabled(),
            if text.is_empty() { tip } else { text },
        )
    });
    render_button(ui, &response, key, text, tone);
    if tip.is_empty() {
        response
    } else {
        response.on_hover_text(tip)
    }
}

pub fn icon(ui: &mut Ui, key: &str, tip: &str) -> Response {
    inline_button(ui, 34., key, "", tip, Tone::Tab)
}

pub fn button(ui: &mut Ui, key: &str, text: &str, primary: bool) -> Response {
    let width = ui
        .painter()
        .layout_no_wrap(text.to_owned(), face(15., primary), TEXT)
        .size()
        .x
        + if key.is_empty() { 30. } else { 56. };
    inline_button(
        ui,
        width,
        key,
        text,
        "",
        if primary { Tone::Primary } else { Tone::Plain },
    )
}

/// 排除已经隐藏的窗口。弹层可见时下面的页面不得提前消费方向键和查找快捷键。
pub fn accepts_shortcuts(ui: &Ui) -> bool {
    let layer = ui.layer_id();
    !Popup::is_any_open(ui.ctx())
        && ui.memory(|memory| {
            memory.top_modal_layer().is_none_or(|top| top == layer)
                && memory
                    .layer_ids()
                    .filter(|l| l.order == Order::Middle && memory.areas().is_visible(l))
                    .last()
                    .is_none_or(|top| top == layer)
        })
}

/// 标准搜索框：内嵌查找、清空图标，Ctrl+F 在当前页面聚焦并选中已有内容。
pub fn search(ui: &mut Ui, area: Rect, id: &str, value: &mut String, hint: &str) -> Response {
    search_field(ui, area, id, value, hint, true)
}

/// 同屏有两个搜索框时，Ctrl+F 由当前右侧工作区接收。鼠标始终可以直接操作实例筛选。
pub fn search_field(
    ui: &mut Ui,
    area: Rect,
    id: &str,
    value: &mut String,
    hint: &str,
    shortcut: bool,
) -> Response {
    search_field_with_icons(ui, area, id, value, hint, shortcut, glyph)
}

/// 搜索栏只允许调用方替换绘制图案，快捷键、输入焦点和清空行为始终复用同一实现。
pub(crate) fn search_field_with_icons(
    ui: &mut Ui,
    area: Rect,
    id: &str,
    value: &mut String,
    hint: &str,
    shortcut: bool,
    draw: impl Fn(&Ui, &str, Rect, Color32),
) -> Response {
    let edit_id = ui.id().with(id);
    let focus = shortcut
        && accepts_shortcuts(ui)
        && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F));
    let focused = focus || ui.memory(|m| m.has_focus(edit_id));
    let heat = liquid::field(ui, edit_id, area, focused);
    draw(
        ui,
        "search",
        centered(area.left_center() + vec2(19., -heat), 18.),
        liquid::mix(MUTED, MINT, heat),
    );
    let inside = area.shrink2(vec2(34., 2.));
    let mut response = ui.place(
        inside,
        TextEdit::singleline(value)
            .id(edit_id)
            .hint_text(hint)
            .frame(false)
            .margin(Margin::ZERO)
            .vertical_align(Align::Center)
            .desired_width(inside.width()),
    );
    if focus {
        response.request_focus();
        if let Some(mut state) = TextEdit::load_state(ui.ctx(), edit_id) {
            use egui::text::{CCursor, CCursorRange};
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(0),
                CCursor::new(value.chars().count()),
            )));
            state.store(ui.ctx(), edit_id);
        }
    }
    // 文本清空后只让图标退场，立即撤销点击区域，避免再次点击空白处触发清空。
    let present = !value.is_empty();
    let reveal = liquid::ease(ui.ctx(), edit_id.with("has-text"), present);
    if present || reveal > 0. {
        let clear = centered(area.right_center() - vec2(17., 0.), 26.);
        let r = present.then(|| hit(ui, clear, (id, "clear"), tr("清空")));
        let heat = liquid::ease(
            ui.ctx(),
            edit_id.with("clear-heat"),
            r.as_ref().is_some_and(Response::hovered),
        );
        draw(
            ui,
            "close",
            centered(clear.center(), 10. + 6. * reveal + heat),
            liquid::mix(MUTED, TEXT, heat).gamma_multiply(reveal),
        );
        if r.is_some_and(|r| r.clicked()) {
            value.clear();
            response.mark_changed();
            response.request_focus();
        }
    }
    response
}
