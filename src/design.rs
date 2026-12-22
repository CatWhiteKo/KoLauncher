//! 原生界面的公共字体、插画、图标和交互控件。尺寸均以逻辑像素计，在高 DPI 下由渲染器缩放。
use crate::locale::tr;
#[cfg(windows)]
mod fonts;
mod icons;
pub mod liquid;
pub(crate) mod theme;
use egui::{
    epaint::{
        text::{LayoutJob, TextWrapping},
    },
    *,
};
use std::sync::Arc;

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
        size,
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

fn texture(ctx: &Context, name: &str, make: impl FnOnce() -> ColorImage) -> TextureHandle {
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

fn svg(key: &str) -> ColorImage {
    // 原有 SVG 和统一描边路径都用相同渲染器，颜色由绘制时的 tint 控制。
    let source=match key {
        "ko"=>include_str!("../assets/ko.svg").to_owned(),
        // 加载器图标随程序内嵌，网络断开或版本目录仍在加载时也能立刻识别来源。
        "loader-fabric"=>include_str!("../assets/loader-fabric.svg").to_owned(),
        "loader-quilt"=>include_str!("../assets/loader-quilt.svg").to_owned(),
        "loader-forge"=>include_str!("../assets/loader-forge.svg").to_owned(),
        "loader-neoforge"=>include_str!("../assets/loader-neoforge.svg").to_owned(),
        "fox"=>include_str!("../assets/fox.svg").to_owned(),
        "world"=>include_str!("../assets/world.svg").to_owned(),
        "chest"=>include_str!("../assets/chest.svg").to_owned(),
        "camera"=>include_str!("../assets/camera.svg").to_owned(),
        "book"=>include_str!("../assets/book.svg").to_owned(),
        "microsoft"=>r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill='#f35325' d='M2 2h9v9H2z'/><path fill='#81bc06' d='M13 2h9v9h-9z'/><path fill='#05a6f0' d='M2 13h9v9H2z'/><path fill='#ffba08' d='M13 13h9v9h-9z'/></svg>"#.into(),
        "release"|"snapshot"=>block_svg(key=="snapshot"),
        _=>format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'><path d='{}' stroke='white' stroke-width='1.85' stroke-linecap='round' stroke-linejoin='round' fill='{}'/></svg>",
            icons::path(key).expect("缺少已注册的图标"),if matches!(key,"play"|"stop"|"favorited"){"white"}else{"none"}),
    };
    let tree = resvg::usvg::Tree::from_str(&source, &Default::default()).expect("内置 SVG 无效");
    // 常规 SVG 以三至四倍控件尺寸栅格化，避免为每个 16 像素的按钮常驻一张大图。
    let width = match key {
        "fox" => 224,
        "ko" | "world" | "chest" | "camera" | "book" | "microsoft" | "release" | "snapshot" => 120,
        _ => 72,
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
    if key.is_empty() || !ui.is_rect_visible(area) {
        return;
    }
    let image = texture(ui.ctx(), key, || svg(key));
    let tint = if matches!(
        key,
        "ko" | "fox" | "world" | "chest" | "camera" | "book" | "microsoft" | "release" | "snapshot"
    ) {
        Color32::WHITE
    } else {
        // 单色图标在乘入纹理前取得当前主题色，外部照片和皮肤不经过这个分支。
        theme::resolve(color)
    };
    ui.painter()
        .image(image.id(), area, rect(0., 0., 1., 1.), tint);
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
fn scene_crop(ui: &Ui, key: &str, area: Rect) -> (TextureHandle, Rect) {
    // 使用原图和原构图锚点，窗口越窄越优先保留右侧的主体。裁剪只改变纹理坐标。
    let texture = theme::background(ui, key);
    let size = texture.size_vec2();
    let scale = (area.width() / size.x).max(area.height() / size.y);
    let span = area.size() / scale / size;
    let left = (0.735 - span.x * 0.735).clamp(0., (1. - span.x).max(0.));
    let top = (1. - span.y) * 0.40;
    (texture, rect(left, top, span.x, span.y))
}

/// 版本编辑器的横幅四周留白，图像和标题保护色共用圆角，避免矩形遮罩在边角露出。
pub fn scene_banner(ui: &Ui, key: &str, area: Rect) {
    let (texture, uv) = scene_crop(ui, key, area);
    Image::new((texture.id(), area.size()))
        .uv(uv)
        .corner_radius(CORNER_RADIUS)
        .paint_at(ui, area);
    theme::shade(ui, area, CORNER_RADIUS);
    ui.painter().rect_filled(area, CORNER_RADIUS, Color32::from_rgba_unmultiplied(10, 14, 36, 124));
}

/// 实例封面使用圆角图像与同轮廓的暗部遮罩。异步图片只需重新提交纹理，切换时不会抹掉画框。
pub fn postcard(ui: &Ui, key: &str, area: Rect, picture: Option<(&TextureHandle, Rect, f32)>) {
    let image = |texture: &TextureHandle, uv: Rect, opacity: f32| {
        Image::new((texture.id(), area.size())).uv(uv)
            .corner_radius(CORNER_RADIUS)
            .tint(Color32::WHITE.gamma_multiply(opacity))
            .paint_at(ui, area);
    };
    // 尚未加载完成时复用全景，获得完整不透明图片后即可跳过底图绘制。
    if picture.is_none_or(|(_, _, opacity)| opacity < 1.) {
        let (background, uv) = scene_crop(ui, key, area);
        image(&background, uv, 1.);
    }
    if let Some((texture, uv, opacity)) = picture {
        image(texture, uv, opacity);
    }
    theme::shade(ui, area, CORNER_RADIUS);
    // 左下角保证标题可读，保留上部天空和右侧主体的颜色。遮罩只生成一次，缩放时复用。
    let shade = texture(ui.ctx(), "postcard-shade", || {
        let mut mask = ColorImage::filled([64, 96], Color32::TRANSPARENT);
        for y in 0..96 {
            let t = y as f32 / 95.;
            let base = 0.07 + 0.84 * t.powf(3.4);
            for x in 0..64 {
                let left = (1. - x as f32 / 63.).powi(2);
                let alpha = base + (1. - base) * left * (0.22 + 0.58 * t);
                mask[(x, y)] = Color32::from_rgba_unmultiplied(5, 12, 30, (255. * alpha) as u8);
            }
        }
        mask
    });
    image(&shade, Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)), 1.);
}

/// 角色预览与实例封面共享同一份夜景纹理，各自为不同宽高比选择画面和光照。
pub fn scenery(ui: &Ui, key: &str) -> TextureHandle {
    // 复用最近两张全景，反复切换实例库和版本页时不再同步解码两张 PNG。
    // DPI 或窗口尺寸越过回差范围时一并释放旧分辨率，避免同一张图保留两种尺寸。
    #[derive(Clone, Default)]
    struct Scenes {
        small: bool,
        recent: Vec<TextureHandle>,
    }
    let ctx = ui.ctx();
    let id = Id::new("current-scene");
    let pixels = ctx.content_rect().size() * ctx.pixels_per_point();
    let was_small = ctx.data_mut(|d| d.get_temp_mut_or_default::<Scenes>(id).small);
    let small = pixels.x <= if was_small { 1240. } else { 1120. }
        && pixels.y <= if was_small { 870. } else { 790. };
    let cached = ctx.data_mut(|d| {
        let cache = d.get_temp_mut_or_default::<Scenes>(id);
        if cache.small != small {
            cache.recent.clear();
            cache.small = small;
        }
        let i = cache.recent.iter().position(|image| image.name() == key)?;
        cache.recent.swap(0, i);
        Some(cache.recent[0].clone())
    });
    if let Some(handle) = cached {
        return handle;
    }
    let data: &[u8] = match key {
        "starlight" => include_bytes!("../assets/starlight.png"),
        "sky" => include_bytes!("../assets/sky.png"),
        _ => include_bytes!("../assets/valley.png"),
    };
    let texture = ctx.load_texture(key, panorama_pixels(data, small), TextureOptions::LINEAR);
    ctx.data_mut(|d| {
        let cache = d.get_temp_mut_or_default::<Scenes>(id);
        cache.recent.truncate(1);
        cache.recent.insert(0, texture.clone());
    });
    texture
}

/// 内置全景 PNG 均为无透明度的 RGB8。全尺寸只分配最终像素，常规窗口按 2×2 区域平均以抑制锯齿。
fn panorama_pixels(data: &[u8], small: bool) -> ColorImage {
    let mut reader = png::Decoder::new(std::io::Cursor::new(data))
        .read_info()
        .expect("无法读取内置插画");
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
            .expect("解码插画失败")
            .expect("插画缺少像素行");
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
        let second = reader.next_row().expect("解码插画失败");
        let second = if y + 1 == height {
            &first[..]
        } else {
            second.as_ref().expect("插画缺少像素行").data()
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
    Nav,
    NavOn,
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

/// 轨道和滑块按同一时钟变化，使用已提交的状态，切换失败时不提前展示成功。
pub fn paint_switch(ui: &Ui, id: Id, track: Rect, on: bool, enabled: bool) {
    if !ui.is_rect_visible(track) {
        return;
    }
    let t = liquid::switch_progress(ui.ctx(), id.with("switch"), on);
    let alpha = if enabled { 1. } else { 0.5 };
    let r = track.height() * 0.5;
    let fill = liquid::mix(TRACK_OFF, MINT, t);
    let knob = liquid::mix(Color32::WHITE, PANEL, t);
    // 通过中点时沿运动方向略微拉长，抵达端点时精确恢复为圆形。
    let x = egui::lerp(track.left() + r..=track.right() - r, t);
    let radius = (r - 3.).max(1.);
    let knob_rect = Rect::from_center_size(
        pos2(x, track.center().y),
        vec2(radius * 2. + 12. * t * (1. - t), radius * 2.),
    );
    ui.painter()
        .rect_filled(track, CORNER_RADIUS, fill.gamma_multiply(alpha));
    ui.painter()
        .rect_filled(knob_rect, radius, knob.gamma_multiply(alpha));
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
        Tone::Glass => (
            tint(
                Color32::from_rgba_unmultiplied(17, 18, 37, 186),
                Color32::from_rgb(42, 46, 74),
            ),
            Color32::WHITE,
            true,
        ),
        Tone::Plain => (tint(PANEL, HOVER), TEXT, true),
        Tone::Tool => (tint(SURFACE, SELECTED), tint(TEXT, MINT), false),
        Tone::Active | Tone::Selected | Tone::Tab => {
            // 启用状态有自己的底色，分段导航则由外层滑块绘制底色。两者共享文字的过渡。
            let selected = liquid::ease(ui.ctx(), r.id.with("tab"), tone != Tone::Tab);
            let active = liquid::ease(ui.ctx(), r.id.with("active"), tone == Tone::Active);
            let base = soft.gamma_multiply(1. - selected);
            (
                liquid::mix(base, ACCENT_FILL, active),
                liquid::mix(TEXT, ACCENT_TEXT, selected),
                false,
            )
        }
        Tone::Quit => (
            Color32::from_rgb(187, 63, 61).gamma_multiply(heat),
            tint(TEXT, Color32::WHITE),
            false,
        ),
        Tone::Link => (soft, MINT, false),
        Tone::Nav | Tone::NavOn => {
            // 指示底板横向移动时同步交换两侧前景，快速切换沿用当前颜色。
            let amount = liquid::ease(ui.ctx(), r.id.with("nav"), tone == Tone::NavOn);
            (
                Color32::TRANSPARENT,
                liquid::mix(tint(MUTED, TEXT), ACCENT_TEXT, amount),
                false,
            )
        }
        _ => (soft, TEXT, false),
    };
    let stroke = if r.has_focus() {
        Stroke::new(1.5_f32, MINT)
    } else if outline {
        Stroke::new(
            1.0_f32,
            if tone == Tone::Glass {
                Color32::from_rgba_unmultiplied(235, 249, 255, (70. + heat * 56.) as u8)
            } else {
                if ui.visuals().dark_mode { tint(DIVIDER, OUTLINE) } else { tint(OUTLINE, MINT) }
            },
        )
    } else {
        Stroke::NONE
    };
    // 悬停、按压与回弹只改变表面大小和颜色，焦点描边始终跟随同一条圆角轮廓。
    ui.painter().rect(surface, CORNER_RADIUS, bg, stroke, StrokeKind::Inside);
    let nav = matches!(tone, Tone::Nav | Tone::NavOn);
    let large = area.height() >= 45. && !nav;
    let size = if area.height() >= 52. && area.width() >= 154. && tone == Tone::Primary {
        // 为主要启动操作保留更醒目的字号，其他紧凑工具条维持正文尺寸。
        19.
    } else if large {
        16.
    } else if nav || matches!(tone, Tone::Primary | Tone::Stop) {
        15.
    } else {
        14.
    };
    let font = face(
        size,
        nav || matches!(tone, Tone::Primary | Tone::Stop | Tone::Login),
    );
    let icon_size = if key.is_empty() {
        0.
    } else if key == "microsoft" {
        23.
    } else if matches!(tone, Tone::Caption | Tone::Quit) {
        17.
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
                icon_size * (1. + heat * 0.09 - down * 0.18),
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

pub fn btn(ui: &Ui, area: Rect, key: &str, text: &str, tip: &str, tone: Tone) -> Response {
    let response = hit(ui, area, (key, text, tip), tip);
    response.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            ui.is_enabled(),
            if text.is_empty() { tip } else { text },
        )
    });
    render_button(ui, &response, key, text, tone);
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
    let edit_id = ui.id().with(id);
    let focus = shortcut
        && accepts_shortcuts(ui)
        && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F));
    let focused = focus || ui.memory(|m| m.has_focus(edit_id));
    let heat = liquid::field(ui, edit_id, area, focused);
    glyph(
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
        glyph(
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
