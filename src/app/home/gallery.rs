//! 实例详情的风景分配与标题排版。设置页也可以按同一实例身份取景。
use super::*;

// 同一 UUID 始终分配到同一世界，封面和角色场景分别选择远景与近景机位。
const SCENES: &[Location] = Location::ALL;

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
        // 每次选目前使用最少的场景。用完一轮才重复，删除旧实例后也能复用空出的风景。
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

/// 首页风景与实例设置都通过同一入口选择主题，手动选择的图片有更高优先级。
pub(super) fn scenery_key(ui: &Ui, index: usize) -> &'static str {
    location(ui, index).cover()
}

/// 初雪主题仍将晴空调到首位。手动固定某张照片时不会经过这个分配逻辑。
pub(super) fn location(ui: &Ui, index: usize) -> Location {
    match (ui.visuals().dark_mode, SCENES[index]) {
        (false, Location::Snow) => Location::Airship,
        (false, Location::Airship) => Location::Snow,
        (_, place) => place,
    }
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

/// 英文单词、加载器和带点的版本号都作为一个单元；中文可以逐字折行。
/// 换行与省略共用同一份边界规则，避免第二行又把刚保住的版本号截断。
fn title_edges(name: &str) -> Vec<usize> {
    let mut edges = vec![0];
    let mut previous = false;
    for (index, letter) in name.char_indices() {
        let word = letter.is_ascii_alphanumeric() || matches!(letter, '.' | '_' | '+');
        if index > 0 && !(word && previous) {
            edges.push(index);
        }
        previous = word;
    }
    edges.push(name.len());
    edges
}

/// 独立的分隔符可由换行或省略号代替，不让一条横线单独悬在上一行末尾。
fn separator(letter: char) -> bool {
    letter.is_whitespace() || matches!(letter, '·' | '-' | '—' | '–' | '|' | '｜' | ':' | '：')
}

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
    // 先按真实字宽平分，在单词边界二分查找，避免按名称长度逐字创建文字布局。
    let limit = (total * 0.5 + face(size, true).size * 0.7).min(width);
    let edges = title_edges(name);
    let index = edges.partition_point(|&end| measure(&name[..end]) <= limit);
    let cut = edges[index.saturating_sub(1)];
    let before = name[..cut].rfind(separator);
    let after = name[cut..].find(separator).map(|next| next + cut);
    let mut best = None;
    // 优先空格、破折号等自然分隔，再考虑连续中文。首行必须完整，只有末行可以省略。
    for gap in [before, after, Some(cut), edges.get(index).copied()]
        .into_iter()
        .flatten()
    {
        let first = name[..gap].trim_end_matches(separator);
        let second = name[gap..].trim_start_matches(separator);
        if first.is_empty() || second.is_empty() {
            continue;
        }
        let left = measure(first);
        if left > width {
            continue;
        }
        let right = measure(second);
        let split_word = first.len() + second.len() == name.len();
        let score = (left - right).abs()
            + if split_word { width * 0.30 } else { 0. }
            + if right > width { width } else { 0. };
        if best.is_none_or(|(previous, _, _)| score < previous) {
            best = Some((score, first, second));
        }
    }
    best.map_or(("", name), |(_, first, second)| (first, second))
}

/// 末行过长时先给首尾各留约一半，再将尾词剩下的空间还给前缀。
pub(super) fn title_tail(
    name: &str,
    width: f32,
    measure: impl Fn(&str) -> f32,
) -> std::borrow::Cow<'_, str> {
    if measure(name) <= width {
        return std::borrow::Cow::Borrowed(name);
    }
    let edges = title_edges(name);
    let limit = (width - measure("…")).max(0.);
    let half = edges.partition_point(|&end| measure(&name[..end]) <= limit * 0.52);
    // 第一个词超过半行时仍尽量保留；仅当单个词就已超宽才需要通用字符级省略。
    let first = &name[..edges[half.saturating_sub(1).max(1)]];
    if measure(first) > limit {
        return fit_middle(name, width, measure);
    }
    let prefix = first.trim_end_matches(separator);
    let start = edges.partition_point(|&at| {
        at < prefix.len() || measure(&format!("{prefix}…{}", &name[at..])) > width
    });
    let suffix = name[edges[start.min(edges.len() - 1)]..].trim_start_matches(separator);
    let end = edges.partition_point(|&at| {
        at + suffix.len() < name.len() && measure(&format!("{}…{suffix}", &name[..at])) <= width
    });
    let prefix = name[..edges[end.saturating_sub(1)]].trim_end_matches(separator);
    std::borrow::Cow::Owned(format!("{prefix}…{suffix}"))
}

/// 不能把 1.21.10 或 1.21.1.2 当作标题中已经完整展示的 1.21.1。
pub(super) fn shows_version(text: &str, version: &str) -> bool {
    let digit = |letter: char| letter.is_ascii_digit() || letter == '.';
    !version.is_empty()
        && text.match_indices(version).any(|(at, _)| {
            !text[..at].ends_with(digit) && !text[at + version.len()..].starts_with(digit)
        })
}

#[test]
fn title_keeps_versions_and_loaders_whole() {
    // 故意把行宽放在小数点和加载器名称中间，验证末行省略和副标题判断采用完整版本。
    let measure = |text: &str| text.chars().count() as f32;
    let name = "The Pixelmon Modpack - 1.21.1 宝可梦整合包 生存存档·特别版";
    let (first, second) = title_parts(name, 24., 32., measure);
    assert_eq!(first, "The Pixelmon Modpack");
    assert!(second.starts_with("1.21.1"));
    let tail = title_tail("1.21.1 NeoForge 宝可梦整合包 生存存档·特别版", 16., measure);
    assert!(measure(&tail) <= 16. && shows_version(&tail, "1.21.1"));
    assert!(!tail.contains("Neo") || tail.contains("NeoForge"));
    assert!(!shows_version("MC 1.21.10", "1.21.1"));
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

/// 图标从各自分栏的起点排起，首项与封面标题对齐。窄窗和单图标按钮保持居中。
pub(super) fn tool(ui: &Ui, area: Rect, key: &str, short: &str, title: &str) -> Response {
    let response = hit(ui, area, ("scene-tool", key), "");
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), title));
    let hot = ui.is_enabled() && (response.hovered() || response.has_focus());
    let heat = liquid::ease(ui.ctx(), response.id.with("lift"), hot);
    let down = liquid::feedback(ui, &response);
    row_highlight(ui, response.id, area.shrink(down), hot, HOVER);
    if response.has_focus() {
        ui.painter().rect_stroke(
            area,
            CORNER_RADIUS,
            Stroke::new(1_f32, MINT),
            StrokeKind::Inside,
        );
    }
    // 窄窗先缩小图文间距和图标，给四字标题保留稳定宽度。更多菜单没有文字，图标仍居中。
    let compact = area.width() < 124. && !short.is_empty();
    let side = if short.is_empty() {
        23.
    } else if compact {
        20.
    } else {
        (area.height() * 0.42).clamp(22., 27.)
    };
    let ink = liquid::mix(TEXT, MINT, heat);
    let mut center = area.center();
    let mut needs_tip = short.is_empty();
    if !short.is_empty() {
        // 先排完整名称，给两侧各留四个点。仅当文字确实放不下时才使用短名。
        let gap = if compact { 6. } else { 12. };
        let font = if compact { 14. } else { 16. };
        let layout = |text: &str| {
            ui.painter()
                .layout_no_wrap(text.into(), face(font, true), ink)
        };
        let mut label = layout(title);
        if short != title && side + gap + label.size().x + 8. > area.width() {
            label = layout(short);
            needs_tip = true;
        }
        // 实测字体仍放不下时改为整格单图标，不让过长的英文把图标推到相邻热区。
        if side + gap + label.size().x + 4. <= area.width() {
            center.x = if compact {
                center.x - (gap + label.size().x) * 0.5
            } else {
                area.left() + 3. + side * 0.5
            };
            let origin = pos2(center.x + side * 0.5 + gap, center.y - label.size().y * 0.5);
            ui.painter().with_clip_rect(area.intersect(ui.clip_rect())).galley(origin, label, ink);
        } else {
            needs_tip = true;
        }
    }
    // 图标只在自己的位置浮动，文字基线和相邻按钮不会跟着按压或悬停移动。
    center.y += down - 2.5 * heat;
    let size = side * (1. + heat * 0.07 - down * 0.09);
    glyph(ui, key, centered(center, size), ink);
    if needs_tip {
        response.on_hover_text(title)
    } else {
        response
    }
}

/// 根据实例实际组件选择标志。原版也用正式版方块表示，不从标题猜测加载器。
pub(super) fn edition(ui: &Ui, area: Rect, item: &Instance, version_visible: bool) {
    let loader = loader_title(&item.loader);
    let symbol = match item.loader.as_str() {
        "forge" => "loader-forge",
        "neoforge" => "loader-neoforge",
        "fabric" => "loader-fabric",
        "quilt" => "loader-quilt",
        "liteloader" => "mods",
        _ => "release",
    };
    // 完整的复合加载器和游戏版本始终保留在悬停说明中，短窗口只收起次要文字。
    let mut full = format!("{} {}", loader, item.loader_version).trim_end().to_owned();
    if let Some(lite) = &item.extra_lite {
        full.push_str(&format!(" + LiteLoader {lite}"));
    }
    let tooltip = format!("Minecraft {}\n{}", item.version, full);
    ui.interact(area, ui.id().with("mc-detail"), Sense::hover()).on_hover_text(tooltip);
    let compact = area.width() < 275. || area.height() < 22.;
    let font = if compact { 14. } else { 17. };
    let side = if compact { 16. } else { 19. };
    let gap = if compact { 9. } else { 14. };
    let ink = if ui.visuals().dark_mode { Color32::from_rgb(223, 238, 255) } else { TEXT };
    let measure = |label: &str| {
        ui.painter().layout_no_wrap(label.into(), face(font, false), ink).size().x.ceil()
    };
    let mut left = area.left();
    let center = area.center().y;
    // 标题已含完整游戏版本时只画组件组。否则依次为分隔线、图标和最短加载器名留位。
    if !version_visible {
        let long = format!("Minecraft {}", item.version);
        let reserve = 2. * gap + side + 6.;
        let version = if measure(&long) + reserve + measure(&full) <= area.width() {
            long.as_str()
        } else {
            item.version.as_str()
        };
        let budget = (area.width() - reserve - measure(loader)).max(area.width() * 0.38);
        let width = measure(version).min(budget);
        middle_line(ui, area.with_max_x(left + width), version, font, false, ink);
        left += width + gap;
        ui.painter().vline(
            left,
            center - 7. ..=center + 7.,
            Stroke::new(1_f32, liquid::mix(TEXT, MUTED, 0.5).gamma_multiply(0.55)),
        );
        left += gap;
    }
    glyph(ui, symbol, centered(pos2(left + side * 0.5, center), side), TEXT);
    let tail = area.with_min_x(left + side + 6.);
    let label = if measure(&full) <= tail.width() { &full } else { loader };
    line(ui, tail, label, font, false, ink, Align::Min);
}



/// 世界列表与工具区共用标题和内容基线。最矮的 100 点栏目仍可放下三个 24 点存档。
pub(super) fn section(area: Rect) -> (Rect, Rect) {
    let height = (area.height() * 0.18).clamp(24., 32.);
    let bottom = area.top() + height;
    let gap = (4. + (area.height() - 100.) * 0.20).clamp(3., 16.);
    (area.with_max_y(bottom), area.with_min_y(bottom + gap))
}
