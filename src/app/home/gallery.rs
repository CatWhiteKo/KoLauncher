//! 实例详情的风景分配与标题排版。设置页也可以按同一实例身份取景。
use super::*;

// 暖色与冷色交替，实例之间通过不同地标区分。初雪主题将晴空调到第一位。
const SCENES: [&str; 8] = [
    "starlight",
    "valley",
    "sky",
    "blossom",
    "aurora",
    "windmill",
    "mesa",
    "relay",
];

/// 仅在本次打开的库里维护分配，不向 launcher.json 或实例目录写入图片编号。
#[derive(Default)]
pub(in crate::app) struct Scenes {
    revision: Option<u64>,
    slots: HashMap<String, usize>,
}

impl Scenes {
    /// 只在目录重新扫描或移除实例后分配空位。先保留已有 UUID 的画面，随后再分配新实例，
    /// 避免新增一个排在前面的目录后，原有实例的风景全部顺移。
    pub(super) fn sync(&mut self, lib: &Library) {
        let revision = lib.icon_revision();
        if self.revision == Some(revision) && self.slots.len() == lib.instances.len() {
            return;
        }
        let mut old = std::mem::take(&mut self.slots);
        let mut counts = [0usize; SCENES.len()];
        for item in &lib.instances {
            if let Some((uuid, slot)) = old.remove_entry(&item.uuid) {
                counts[slot] += 1;
                self.slots.insert(uuid, slot);
            }
        }
        // 每次选目前使用最少的场景。八张之内不重复，删除旧实例后也能复用空出的风景。
        for item in &lib.instances {
            if !self.slots.contains_key(&item.uuid) {
                let slot = (0..SCENES.len())
                    .min_by_key(|&i| counts[i])
                    .expect("至少有一张内置风景");
                counts[slot] += 1;
                self.slots.insert(item.uuid.clone(), slot);
            }
        }
        self.revision = Some(revision);
    }

    /// 左侧过滤与排序只改变行位置，右侧按 UUID 直接取出同一张画面。
    pub(super) fn slot(&self, item: &Instance) -> usize {
        self.slots[&item.uuid]
    }
}

/// 右侧大封面与实例设置都通过同一入口选择主题，手动选择的图片有更高优先级。
pub(super) fn scenery_key(ui: &Ui, index: usize) -> &'static str {
    if ui.visuals().dark_mode {
        return SCENES[index];
    }
    SCENES[match index {
        0 => 2,
        2 => 0,
        _ => index,
    }]
}

impl Launcher {
    /// 设置页也能从快捷键、命令面板直达，独立同步库内场景，不依赖主页先绘制一帧。
    pub(crate) fn settings_picture(&mut self, ui: &Ui, scope: &str) -> TextureHandle {
        if scope.is_empty() {
            return theme::background(ui, "valley");
        }
        self.sidebar.scenes.sync(&self.lib);
        let Some(item) = self.lib.instance(scope) else {
            return theme::background(ui, "valley");
        };
        self.covers.settings_picture(ui, item).unwrap_or_else(|| {
            let scene = scenery_key(ui, self.sidebar.scenes.slot(item));
            theme::background_for(ui, scene, scene)
        })
    }
}

/// 实例详情的标题换行规则。先按字宽平分，再寻找能放下整个单词的空格。
/// 在 UTF-8 字符边界做二分查找，避免为长整合包名称逐字创建布局。
pub(super) fn title_parts(
    name: &str,
    width: f32,
    size: f32,
    measure: impl Fn(&str) -> f32,
) -> (&str, &str) {
    let total = measure(name);
    if total <= width {
        return ("", name);
    }
    let limit = (total * 0.5 + face(size, true).size * 0.7).min(width);
    let mut low = 0;
    let mut high = name.chars().count();
    while low < high {
        let mid = (low + high).div_ceil(2);
        let end = name.char_indices().nth(mid).map_or(name.len(), |(n, _)| n);
        if measure(&name[..end]) <= limit {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let cut = name.char_indices().nth(low).map_or(name.len(), |(n, _)| n);
    // 中点左右都可能有更合适的词边界。先尝试两行都能完整放下的断点，防止把“整合包”或版本号截成两半。
    let before = name[..cut].rfind(char::is_whitespace);
    let after = name[cut..].find(char::is_whitespace).map(|i| cut + i);
    let mut best = None;
    for gap in [before, after].into_iter().flatten() {
        let first = name[..gap].trim_end();
        let second = name[gap..].trim_start();
        if first.is_empty() || second.is_empty() {
            continue;
        }
        let (a, b) = (measure(first), measure(second));
        if a.max(b) > width {
            continue;
        }
        // 分隔点不宜独自落在行首或行尾。两种排法都可用时，优先让后面的生存服、测试服等后缀独占一行。
        let separator = first.ends_with('·') || second.starts_with('·');
        let score = (a - b).abs() + if separator { width } else { 0. };
        if best.is_none_or(|(current, _, _)| score < current) {
            best = Some((score, first, second));
        }
    }
    if let Some((_, first, second)) = best {
        return (first, second);
    }
    // 连续中文、没有空格的长单词或极长标题按字符宽度断行，末行再由调用处处理中间省略。
    (name[..cut].trim_end(), name[cut..].trim_start())
}

/// 侧栏与封面共用一枚像素月亮。深蓝底隔开明暗不同的实例图片，月牙内缘留出星光。
pub(super) fn sleep_moon(ui: &Ui, center: Pos2, side: f32) {
    let area = centered(center, side);
    if !ui.is_rect_visible(area) {
        return;
    }
    // 每格放大六倍后交给项目的纹理缓存。在线性采样和非整数缩放下仍保留阶梯边缘，
    // 不需要为每个休眠实例逐帧提交几十个独立的像素矩形。
    let moon = texture(ui.ctx(), "home-sleep-moon", || {
        let rows = [
            "............",
            "....ww...s..",
            "...wwy..sws.",
            "..wwy....s..",
            ".wwyy.......",
            ".wwyy.......",
            ".wyyyv......",
            ".vyyyyvw.ww.",
            "..vyyyyyyw..",
            "...vyyyyv...",
            "....vvvv....",
            "............",
        ];
        let mut image = ColorImage::filled([72, 72], Color32::TRANSPARENT);
        for (y, row) in rows.iter().enumerate() {
            for (x, cell) in row.bytes().enumerate() {
                // 左上方的暖白高光过渡到金色月面，底部用蓝紫色与夜空分开。
                let color = match cell {
                    b'w' => Color32::from_rgb(255, 251, 220),
                    b'y' => Color32::from_rgb(255, 216, 126),
                    b'v' => Color32::from_rgb(177, 164, 237),
                    b's' => Color32::from_rgb(157, 229, 255),
                    _ => continue,
                };
                for dy in 0..6 {
                    for dx in 0..6 {
                        image[(x * 6 + dx, y * 6 + dy)] = color;
                    }
                }
            }
        }
        image
    });
    // 角标只绘制，不注册点击区域，保留实例行的右键、双击和拖放。
    ui.painter()
        .circle_filled(center, side * 0.5 + 0.5, Color32::from_rgb(29, 34, 69));
    ui.painter()
        .image(moon.id(), area, rect(0., 0., 1., 1.), Color32::WHITE);
}

/// 休眠状态沿用工具栏的基线。只常显节省量，鼠标悬停时再展开压缩前后的体积。
pub(super) fn sleep_summary(ui: &Ui, area: Rect, item: &Instance, color: Color32) {
    let sizes = item.sleep_sizes();
    let state = tr("已休眠");
    // 完整的压缩包可能比极小的原文件更大。仅展示正的差值，避免下溢或虚报节省量。
    let saved = sizes
        .and_then(|(original, packed)| original.checked_sub(packed))
        .filter(|&bytes| bytes > 0)
        .map(|bytes| format!("{} {}", tr("已节省"), progress::size(bytes)));
    let full = match &saved {
        Some(value) => format!("{state}  ·  {value}"),
        None => state.to_owned(),
    };
    // 窄窗优先省去月亮已经表达的状态，完整数据留在同一条悬停提示中。
    sleep_moon(ui, area.left_center() + vec2(13., 0.), 26.);
    let label = area.with_min_x(area.left() + 36.);
    let width = ui
        .painter()
        .layout_no_wrap(full.clone(), face(15., true), color)
        .size()
        .x;
    let text = if width.ceil() <= label.width() {
        full.as_str()
    } else {
        saved.as_deref().unwrap_or(state)
    };
    let used = line(ui, label, text, 15., true, color, Align::Min);
    // 只在悬停时换算两个体积。没有可读的休眠记录时不生成空提示或猜测容量。
    if let Some((original, packed)) = sizes {
        let bounds = area.with_max_x(label.left() + used);
        let id = ui.id().with(("sleep-summary", &item.uuid));
        ui.interact(bounds, id, Sense::hover()).on_hover_ui(|ui| {
            ui.label(format!("{}  {}", tr("压缩前"), progress::size(original)));
            ui.label(format!("{}  {}", tr("压缩后"), progress::size(packed)));
        });
    }
}

/// 工具停在全景底部。图标、标签一起命中，按压和悬停只移动图标，不让相邻入口跳动。
pub(super) fn tool(ui: &Ui, area: Rect, key: &str, title: &str, text: bool) -> Response {
    let response = hit(ui, area, ("scene-tool", key), if text { "" } else { title });
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), title));
    let hot = response.hovered() || response.has_focus();
    let heat = liquid::ease(ui.ctx(), response.id.with("lift"), hot && ui.is_enabled());
    let down = liquid::feedback(ui, &response);
    if heat > 0. {
        ui.painter().rect_filled(
            area.shrink2(vec2(1., 2.) * down),
            9,
            Color32::from_white_alpha((29. * heat) as u8),
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            area,
            9,
            Stroke::new(1_f32, Color32::WHITE),
            StrokeKind::Inside,
        );
    }
    // 矮窗保持至少一枚完整物品。文字只在量过宽度并确认可以完整容纳时出现。
    let icon = (area.height() * 0.68).clamp(22., 32.);
    let caption = if text {
        ui.painter()
            .layout_no_wrap(title.to_owned(), face(15., true), Color32::WHITE)
            .size()
            .x
            .ceil()
    } else {
        0.
    };
    let gap = if text { 9. } else { 0. };
    let center = area.center() - vec2((caption + gap) * 0.5, 2.5 * heat - down);
    let tint = if ui.is_enabled() {
        Color32::WHITE
    } else {
        Color32::from_gray(180)
    };
    glyph(
        ui,
        key,
        centered(center, icon * (1. + 0.07 * heat - 0.09 * down)),
        tint,
    );
    if text {
        let x = center.x + icon * 0.5 + gap;
        line(
            ui,
            rect(x, area.top(), caption + 1., area.height()),
            title,
            15.,
            true,
            tint,
            Align::Center,
        );
    }
    response
}

/// 版本行使用对应的方块与加载器图案。无需同一行反复写 Minecraft，短窗口先保留游戏版本。
pub(super) fn edition(ui: &Ui, area: Rect, item: &Instance, version_visible: bool) {
    let loader = loader_title(&item.loader);
    let key = match item.loader.as_str() {
        "forge" => "loader-forge",
        "neoforge" => "loader-neoforge",
        "fabric" => "loader-fabric",
        "quilt" => "loader-quilt",
        "liteloader" => "mods",
        _ => "release",
    };
    let mut full = format!("{} {}", loader, item.loader_version)
        .trim_end()
        .to_owned();
    if let Some(lite) = &item.extra_lite {
        full.push_str(&format!(" + LiteLoader {lite}"));
    }
    let tooltip = format!("Minecraft {}\n{}", item.version, full);
    ui.interact(area, ui.id().with("mc-detail"), Sense::hover())
        .on_hover_text(tooltip);
    let measure = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.into(), face(14., false), COVER_MUTED)
            .size()
            .x
            .ceil()
    };
    let mut left = area.left();
    let cy = area.center().y;
    // 标题已经完整带出版本号的情况下只显示加载器；原版不重复两个方块。
    if !version_visible {
        let long = format!("Minecraft {}", item.version);
        let reserve = if item.loader.is_empty() { 29. } else { 54. };
        let show_brand = measure(&long) + measure(&full) + reserve <= area.width();
        let version = if show_brand {
            long.as_str()
        } else {
            item.version.as_str()
        };
        let width = measure(version)
            .min((area.width() - measure(loader) - reserve).max(area.width() * 0.42));
        let span = rect(left, area.top(), width, area.height());
        middle_line(ui, span, version, 14., false, COVER_MUTED);
        left += width + 14.;
        // 细竖线不依赖字体中的分隔符宽度，在所有语言中均对齐图标中心。
        ui.painter().vline(
            left,
            cy - 6. ..=cy + 6.,
            Stroke::new(1_f32, Color32::from_white_alpha(95)),
        );
        left += 14.;
    }
    if !item.loader.is_empty() && area.right() - left >= measure(loader) + 26. {
        glyph(ui, key, centered(pos2(left + 9., cy), 18.), Color32::WHITE);
        left += 25.;
    }
    let tail = area.with_min_x(left);
    let label = if measure(&full) <= tail.width() {
        &full
    } else {
        loader
    };
    line(ui, tail, label, 14., false, COVER_MUTED, Align::Min);
}

/// 一组连续的物品格只使用一个底板，分隔线在内侧收口，整格可点击，悬停时物品略微升起。
pub(super) fn tray(ui: &Ui, area: Rect, title: &str, columns: usize) -> Rect {
    let h = (area.height() * 0.215).clamp(27., 39.);
    let header = area.with_max_y(area.top() + h - 3.);
    line(ui, header, title, 17., true, TEXT, Align::Min);
    let body = area.with_min_y(area.top() + h);
    ui.painter().rect_filled(body, CORNER_RADIUS, SURFACE);
    let slots = body.shrink2(vec2(4., 4.));
    if columns > 1 {
        for i in 1..columns {
            let x = slots.left() + slots.width() * i as f32 / columns as f32;
            ui.painter().vline(
                x,
                slots.shrink2(vec2(0., slots.height() * 0.22)).y_range(),
                Stroke::new(1_f32, DIVIDER),
            );
        }
    }
    slots
}
