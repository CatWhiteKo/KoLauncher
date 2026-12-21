//! 原生界面的公共字体、插画、图标和交互控件。尺寸均以逻辑像素计，在高 DPI 下由渲染器缩放。
use crate::locale::tr;
#[cfg(windows)]
mod fonts;
mod icons;
pub mod liquid;
pub(crate) mod theme;
use egui::{
    epaint::{
        Mesh,
        text::{LayoutJob, TextWrapping},
    },
    *,
};
use std::sync::Arc;

// 桌面层级从底板、侧栏到前景面板逐步提亮，边界和文字分别使用独立色阶。
pub const BG: Color32 = Color32::from_rgb(17, 22, 29);
pub const SURFACE: Color32 = Color32::from_rgb(23, 30, 39);
pub const PANEL: Color32 = Color32::from_rgb(30, 39, 50);
pub const DIVIDER: Color32 = Color32::from_rgb(44, 55, 67);
pub const TEXT: Color32 = Color32::from_rgb(237, 242, 246);
pub const MUTED: Color32 = Color32::from_rgb(161, 177, 193);
pub const MINT: Color32 = Color32::from_rgb(116, 225, 191);
pub const AMBER: Color32 = Color32::from_rgb(255, 194, 113);
pub const ERROR: Color32 = Color32::from_rgb(255, 151, 137);
pub const OUTLINE: Color32 = Color32::from_rgb(61, 76, 91);
pub const SELECTED: Color32 = Color32::from_rgb(31, 61, 62);
pub const ACCENT_FILL: Color32 = Color32::from_rgb(35, 73, 72);
pub const HOVER: Color32 = Color32::from_rgb(38, 50, 64);
const DARK: Color32 = Color32::from_rgb(42, 30, 19);

pub fn face(size: f32, bold: bool) -> FontId {
    // 各处测量和实际排版共用字号映射。保留 12 号辅助文字下限，避免系统缩放后再次压缩。
    let size = if size <= 12. {
        size
    } else if size <= 16. {
        12. + (size - 12.) * 0.5
    } else if size <= 18. {
        size - 2.
    } else {
        16. + (size - 18.) * 0.55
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
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.menu_corner_radius = CornerRadius::same(10);
    visuals.faint_bg_color = HOVER;
    visuals.extreme_bg_color = BG;
    visuals.hyperlink_color = MINT;
    visuals.selection.bg_fill = Color32::from_rgb(40, 96, 86);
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
        widget.corner_radius = CornerRadius::same(8);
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
            "85d87c", "a97451", "785039", "58ae61", "358755", "b2ed92", "b2ed92", "875638",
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
        color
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

/// 首页、登录页和默认实例封面共用同一套构图和渐变，避免窗口缩放时画面偏移。
pub fn scene(ui: &Ui, key: &str, area: Rect) {
    // 使用原图和原构图锚点，窗口越窄越优先保留右侧的主体。裁剪只改变纹理坐标。
    let texture = theme::background(ui, key);
    let size = texture.size_vec2();
    let scale = (area.width() / size.x).max(area.height() / size.y);
    let span = area.size() / scale / size;
    let left = (0.678 - span.x * 0.735).clamp(0., (1. - span.x).max(0.));
    let top = (1. - span.y) * 0.52;
    ui.painter().image(
        texture.id(),
        area,
        rect(left, top, span.x, span.y),
        Color32::WHITE,
    );
    panorama_shade(ui, area);
}

/// 角色预览与实例封面共享同一份山谷纹理，各自为不同宽高比选择画面和光照。
pub fn scenery(ui: &Ui, key: &str) -> TextureHandle {
    // 按窗口实际像素切换分辨率。同一窗口里只保留一幅全景，缩放时留出回差防止边界反复解码。
    let ctx = ui.ctx();
    let id = Id::new("current-scene");
    let previous = ctx.data(|d| d.get_temp::<(bool, TextureHandle)>(id));
    let pixels = ctx.content_rect().size() * ctx.pixels_per_point();
    let was_small = previous.as_ref().is_some_and(|v| v.0);
    let small = pixels.x <= if was_small { 1240. } else { 1120. }
        && pixels.y <= if was_small { 870. } else { 790. };
    if let Some((old, handle)) = previous
        && old == small
        && handle.name() == key
    {
        return handle;
    }
    let data: &[u8] = match key {
        "sky" => include_bytes!("../assets/sky.png"),
        _ => include_bytes!("../assets/valley.png"),
    };
    let texture = ctx.load_texture(key, panorama_pixels(data, small), TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, (small, texture.clone())));
    texture
}

/// 两张内置 PNG 均为无透明度的 RGB8。全尺寸只分配最终像素，常规窗口按 2×2 区域平均以抑制锯齿。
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

/// 本地照片与内置插画使用相同的标题对比度，覆盖层只绘制少量顶点。
pub fn panorama_shade(ui: &Ui, area: Rect) {
    theme::shade(ui, area);
    // 三组渐变分别保护标题、窗口栏和画布接缝，不遮暗右侧灯光和天空。
    let shade = |vertical: bool, a: f32, b: f32, col: [u8; 3], alpha: u8, beta: u8| {
        let mut mesh = Mesh::default();
        let from = Color32::from_rgba_unmultiplied(col[0], col[1], col[2], alpha);
        let to = Color32::from_rgba_unmultiplied(col[0], col[1], col[2], beta);
        let band = if vertical {
            rect(area.left(), area.top() + a, area.width(), b - a)
        } else {
            rect(area.left() + a, area.top(), b - a, area.height())
        };
        mesh.colored_vertex(band.left_top(), from);
        mesh.colored_vertex(band.right_top(), if vertical { from } else { to });
        mesh.colored_vertex(band.right_bottom(), to);
        mesh.colored_vertex(band.left_bottom(), if vertical { to } else { from });
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        ui.painter().add(Shape::mesh(mesh));
    };
    let w = area.width();
    let h = area.height();
    // 相邻渐变段共用端点透明度，保证标题侧和底部过渡连续。
    let (near, far) = (164, 46);
    shade(false, 0., w * 0.27, [7, 22, 32], 229, near);
    shade(false, w * 0.27, w * 0.53, [8, 24, 36], near, far);
    shade(false, w * 0.53, w * 0.77, [9, 25, 36], far, 0);
    let top = (h * 0.5).min(154.);
    shade(true, 0., top * 0.43, [7, 20, 31], 208, 138);
    shade(true, top * 0.43, top, [7, 20, 31], 138, 0);
    let edge = (h * 0.31).min(165.);
    let mid = 117;
    shade(true, h - edge, h - edge * 0.5, [17, 22, 29], 0, mid);
    shade(true, h - edge * 0.5, h, [17, 22, 29], mid, 255);
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Plain,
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

/// 列表项直接绘制当帧底色，滚动、筛选或改变选择时无需记录上一行的视觉状态。
pub fn row_highlight(ui: &Ui, area: Rect, active: bool, color: Color32) {
    if active && ui.is_rect_visible(area) {
        ui.painter().rect_filled(area, 10, color);
    }
}

/// 所有设置和模组开关共用静态绘制，滑块始终在当前状态对应的端点。
pub fn paint_switch(ui: &Ui, track: Rect, on: bool, enabled: bool) {
    if !ui.is_rect_visible(track) {
        return;
    }
    let alpha = if enabled { 1. } else { 0.5 };
    let r = track.height() * 0.5;
    let (fill, knob, x) = if on {
        (MINT, PANEL, track.right() - r)
    } else {
        (Color32::from_rgb(62, 89, 103), TEXT, track.left() + r)
    };
    ui.painter()
        .rect_filled(track, r, fill.gamma_multiply(alpha));
    ui.painter().circle_filled(
        pos2(x, track.center().y),
        (r - 3.).max(1.),
        knob.gamma_multiply(alpha),
    );
}

fn render_button(ui: &Ui, r: &Response, key: &str, text: &str, tone: Tone) {
    let area = r.rect;
    if !ui.is_rect_visible(area) {
        return;
    }
    // 保持排版宽度和命中范围恒定，动画只影响表面和图标，避免文字在按压时换行。
    let heat = liquid::ease(ui.ctx(), r.id.with("heat"), r.hovered() || r.has_focus());
    let down = liquid::press(ui.ctx(), r.id, r.is_pointer_button_down_on());
    // 按压时略微压扁，松开回弹不超过一像素，避免挤到相邻按钮。
    let surface = area.shrink2(vec2(2.2, 2.6) * down);
    let soft = Color32::from_rgba_unmultiplied(240, 250, 255, 22).gamma_multiply(heat);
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
                Color32::from_rgb(148, 166, 169)
            } else {
                liquid::mix(
                    tint(AMBER, Color32::from_rgb(255, 218, 155)),
                    Color32::from_rgb(238, 183, 106),
                    down,
                )
            },
            DARK,
            false,
        ),
        Tone::Login => (
            tint(
                Color32::from_rgb(248, 251, 250),
                Color32::from_rgb(223, 235, 233),
            ),
            PANEL,
            false,
        ),
        Tone::Glass => (
            tint(Color32::from_rgba_unmultiplied(18, 25, 33, 225), HOVER),
            TEXT,
            true,
        ),
        Tone::Plain => (tint(PANEL, HOVER), TEXT, true),
        Tone::Active => (ACCENT_FILL, Color32::from_rgb(187, 244, 226), false),
        Tone::Selected => (
            Color32::TRANSPARENT,
            Color32::from_rgb(187, 244, 226),
            false,
        ),
        Tone::Quit => (
            Color32::from_rgb(187, 63, 61).gamma_multiply(heat),
            TEXT,
            false,
        ),
        Tone::Link => (soft, MINT, false),
        Tone::NavOn => (Color32::TRANSPARENT, MINT, false),
        _ => (soft, TEXT, false),
    };
    let radius = if area.height() >= 42. { 9. } else { 7. };
    let stroke = if r.has_focus() {
        Stroke::new(1.5_f32, MINT)
    } else if outline {
        Stroke::new(
            1.0_f32,
            if tone == Tone::Glass {
                Color32::from_rgba_unmultiplied(235, 249, 255, (70. + heat * 56.) as u8)
            } else {
                tint(OUTLINE, Color32::from_rgb(82, 120, 132))
            },
        )
    } else {
        Stroke::NONE
    };
    ui.painter().rect(
        surface,
        radius + heat * 1.5 + down * 2.,
        bg,
        stroke,
        StrokeKind::Inside,
    );
    let nav = matches!(tone, Tone::Nav | Tone::NavOn);
    let large = area.height() >= 45. && !nav;
    let size = if large {
        16.
    } else if nav || matches!(tone, Tone::Primary | Tone::Stop) {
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
    let center = area.center();
    let start = center.x - (label.size().x + icon_size + gap) * 0.5;
    if icon_size > 0. {
        glyph(
            ui,
            key,
            centered(
                pos2(start + icon_size * 0.5, center.y - heat + down),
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
    if !value.is_empty() {
        let clear = centered(area.right_center() - vec2(17., 0.), 26.);
        let r = hit(ui, clear, (id, "clear"), tr("清空"));
        glyph(
            ui,
            "close",
            centered(clear.center(), 16.),
            liquid::mix(
                MUTED,
                TEXT,
                liquid::ease(ui.ctx(), r.id.with("clear"), r.hovered()),
            ),
        );
        if r.clicked() {
            value.clear();
            response.mark_changed();
            response.request_focus();
        }
    }
    response
}
