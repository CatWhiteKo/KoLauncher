//! 首页只展示最近游玩的世界；完整列表、导入和备份仍由原来的世界管理页处理。
use super::*;
use crate::library::activity::{self, Totals};
use crate::settings::{
    Page as SettingsPage,
    saves::{self, RecentWorld},
    studio::ActivityTarget,
};
use jiff::{Timestamp, civil::Date};

/// 一个实例只保留一次只读查询。任务单独持有目标，随侧栏切换取消，不把列表序号当作启动参数。
#[derive(Default)]
pub(in crate::app) struct Shelf {
    target: Option<Instance>,
    revision: u64,
    // 连续切换或目录占用期间只读取本机统计，不持有旧世界的路径、缩略图或点击目标。
    deferred: bool,
    task: Option<Task<Vec<RecentWorld>>>,
    rows: Vec<WorldTile>,
    error: Option<String>,
    // 周统计只取本机已结算的记录，存档扫描完成前也能在自己的固定区域显示。
    week: Option<Week>,
    // 只在日期可能变化时重新汇总本机统计，不让逐帧渲染重复查询历史。
    minute: i64,
    // 失去焦点后可能在资源管理器或其他启动器中替换了存档，回到前台再读取一次。
    away: bool,
}

impl Shelf {
    fn sync(
        &mut self,
        ctx: &Context,
        item: &Instance,
        lib: &Library,
        show_time: bool,
        deferred: bool,
    ) {
        let revision = lib.icon_revision();
        let focused = ctx.input(|input| input.focused);
        // 失焦时可以继续显示已取得的快照，但新目标和延后的请求要等窗口重新获得焦点才读盘。
        let changed = self.target.as_ref() != Some(item) || self.revision != revision;
        let deferred = deferred || (!focused && (changed || self.deferred));
        // F5、换版或占用状态变化都会使旧结果失效。先释放旧接收端，再决定是否需要读盘。
        if changed || self.deferred != deferred || (self.away && focused) {
            *self = Self {
                target: Some(item.clone()),
                revision,
                deferred,
                ..Default::default()
            };
            // 等选中实例稳定且窗口聚焦后才扫目录；计时摘要不必跟着这段等待消失再出现。
            if !deferred {
                let target = item.clone();
                self.task = Some(Task::start(ctx, "读取最近世界", move |job| {
                    saves::recent_worlds(&target, job)
                }));
            }
        }
        self.away = !focused;
        // 统计来自内存中的本机历史，不等待磁盘扫描，也不因世界数量变化重新查询。
        let minute = Timestamp::now().as_second().div_euclid(60);
        if show_time && self.minute != minute {
            self.minute = minute;
            self.week = Week::read(lib, item).unwrap_or_else(|error| {
                eprintln!("读取本机游玩日期失败，{error:#}");
                None
            });
        }
        // 只在收到结果的这一帧上传缩略图。读取失败不阻止普通启动，也不在每帧重试或弹窗。
        if let Some(result) = Task::take(&mut self.task) {
            let worlds = match result {
                Ok(worlds) => worlds,
                Err(error) => {
                    eprintln!("无法读取实例 {} 的最近世界，{error:#}", item.label());
                    self.error = Some(format!("{error:#}"));
                    return;
                }
            };
            for (index, mut world) in worlds.into_iter().enumerate() {
                let picture = world
                    .icon
                    .take()
                    .map(|pixels| ctx.load_texture("最近世界", pixels, TextureOptions::NEAREST));
                // 新快照即便名称和时间相同，也不继承上次按下的鼠标或键盘焦点。
                let key = Id::new(("recent-world", ctx.cumulative_pass_nr(), index));
                self.rows.push(WorldTile {
                    world,
                    picture,
                    key,
                });
            }
        }
    }
}

/// 数据状态只决定左栏的内容和动作，不再携带任何布局偏好。
pub(super) struct WorldState {
    busy: bool,
    pending: bool,
    show_time: bool,
    hours_only: bool,
}

/// 缩略图、周摘要和分隔线共用左边距。最窄分栏仍给世界名称留足空间。
fn inset(width: f32) -> f32 {
    (width * 0.04).clamp(10., 22.)
}

/// 空入口与单个世界使用相同版式。按窗口容纳周图后的保底高度选择方向，而不是按本周是否游玩。
#[derive(Clone, Copy, Debug, PartialEq)]
enum RowStyle {
    List,
    Single,
    Featured,
}

impl RowStyle {
    fn measure(space: Rect, count: usize) -> Self {
        if count > 1 {
            Self::List
        } else if space.height() >= 156. && space.width() >= 440. {
            Self::Featured
        } else {
            Self::Single
        }
    }
}

/// 只查当前实例 UUID 的七个本地日期。按已有统计的退出日汇总，不把尚未结算的游戏分摊到各天。
struct Week {
    days: [(Date, Totals); 7],
    total: Totals,
    peak: u64,
}

impl Week {
    // 日期的点击范围比可见柱子宽。即使窗口很宽，七个日期也不拉伸到整列。
    const MIN_STEP: f32 = 24.;
    const ROW_WIDTH: f32 = 328.;
    const MAX_WIDTH: f32 = 408.;
    const HEIGHT: f32 = 48.;

    fn read(lib: &Library, item: &Instance) -> Result<Option<Self>> {
        let mut date = activity::today()?;
        let mut days = [(date, Totals::default()); 7];
        let mut total = Totals::default();
        let mut peak = 0_u64;
        // 从今天向前推，跨月和跨年均由本地日期处理；同一实例换版后的多条记录仍属于同一天。
        for (day, daily) in days.iter_mut().rev() {
            *day = date;
            if let Some(versions) = lib
                .activity()
                .days
                .get(&date.to_string())
                .and_then(|ids| ids.get(&item.uuid))
            {
                for record in versions.values() {
                    daily.merge(*record);
                }
                // 周时长和启动次数只合并这七天的结算记录，与上方包含实时计时的实例总时长分开。
                total.merge(*daily);
                peak = peak.max(daily.seconds);
            }
            date = date.yesterday()?;
        }
        Ok((peak > 0).then_some(Self { days, total, peak }))
    }

    /// 将周图固定在世界区的底边。只有存档自身无法容纳时才让出统计，不把工具挤到别处。
    fn place(body: &mut Rect, rows: usize) -> Option<Rect> {
        let width = (body.width() - 2. * inset(body.width())).min(Self::MAX_WIDTH);
        // 窄栏把摘要放在日期上方。每一天仍保留整块可点击区域，不把热区缩到细柱大小。
        let height = if width >= Self::ROW_WIDTH {
            Self::HEIGHT
        } else {
            Self::HEIGHT + 24.
        };
        // 高度临界时优先收紧统计两侧的留白，保留两行完整的存档说明。
        let pad = (body.height() * 0.064)
            .min((body.height() - height - 46.) * 0.5)
            .clamp(6., 20.);
        let graph = rect(
            body.center().x - width * 0.5,
            body.bottom() - pad - height,
            width,
            height,
        );
        let bottom = graph.top() - pad;
        // 空态和单个存档共享相同的缩略图及两行文字预算。多存档至少保留每行的可读高度。
        let minimum = (rows as f32 * 36.).max(46.);
        if width < Self::MIN_STEP * 7. || bottom - body.top() < minimum {
            return None;
        }
        body.max.y = bottom;
        Some(graph)
    }

    fn launches(starts: u64) -> String {
        match (crate::locale::english(), starts) {
            (true, 1) => "1 launch".to_owned(),
            (true, count) => format!("{count} launches"),
            (false, count) => format!("{count} 次启动"),
        }
    }

    /// 先摆放七天合计，返回剩下的日期区域。短摘要不会把柱子撑成宽色块。
    fn summary(&self, ui: &Ui, area: Rect, hours_only: bool) -> Rect {
        let title = tr("近 7 天");
        let time = time_label(self.total.seconds, hours_only);
        let count = Self::launches(self.total.starts);
        let summary = format!("{time} · {count}");
        // 按字体测量摘要本身，但不让时长、启动次数的位数改变七个日期的位置。
        let measured = ui
            .painter()
            .layout_no_wrap(summary.clone(), face(13., false), MUTED)
            .size()
            .x
            .ceil();
        let beside = area.width() >= Self::ROW_WIDTH;
        let (labels, graph) = if beside {
            let span = (area.width() - 172.).clamp(Self::MIN_STEP * 7., 34. * 7.);
            let graph = area.with_min_x(area.right() - span);
            (area.with_max_x(graph.left() - 16.), graph)
        } else {
            // 窄窗横排标题与摘要，给下方每一天保留与常规窗口相同的点击高度。
            (area, area.with_min_y(area.bottom() - Self::HEIGHT))
        };
        let heading = labels.with_max_y(labels.top() + 22.);
        let used = line(ui, heading, title, 15., true, TEXT, Align::Min);
        let (info, align) = if beside {
            (labels.with_min_y(labels.center().y), Align::Min)
        } else {
            (heading.with_min_x(heading.left() + used + 8.), Align::Max)
        };
        if measured <= info.width() {
            line(ui, info, &summary, 13., false, MUTED, align);
        } else {
            // 横排时可将次数挪到标题旁；极窄的区域优先保留时长，悬停仍能读到完整摘要。
            if beside {
                let rest = heading.with_min_x(heading.left() + used + 8.);
                let width = ui
                    .painter()
                    .layout_no_wrap(count.clone(), face(13., false), MUTED)
                    .size()
                    .x;
                if width <= rest.width() {
                    line(ui, rest, &count, 13., false, MUTED, Align::Max);
                }
            }
            line(ui, info, &time, 13., false, MUTED, align);
            ui.interact(info, ui.id().with("week-summary"), Sense::hover())
                .on_hover_text(summary);
        }
        graph
    }

    fn draw(&self, ui: &Ui, area: Rect, hours_only: bool) -> Option<Date> {
        let graph = self.summary(ui, area, hours_only);
        let step = graph.width() / self.days.len() as f32;
        let labels = if !crate::locale::english() {
            ["一", "二", "三", "四", "五", "六", "日"]
        } else if step < 32. {
            ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]
        } else {
            ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        };
        let mut selected = None;
        for (index, (date, value)) in self.days.iter().enumerate() {
            let slot = rect(
                graph.left() + step * index as f32,
                graph.top(),
                step,
                graph.height(),
            );
            // 以日期而不是列号作为点击目标，午夜换日时不能误打开相邻月份。
            let response = hit(ui, slot, ("activity", date), "");
            let active = response.hovered() || response.has_focus();
            let action = tr("查看游玩日历");
            response.widget_info(|| {
                WidgetInfo::labeled(
                    WidgetType::Button,
                    ui.is_enabled(),
                    format!("{date}  {action}"),
                )
            });
            if response.clicked() {
                selected = Some(*date);
            }
            // 短柱仅负责表现比例，日期与柱间留白仍属于同一个鼠标和键盘目标。
            let bottom = slot.bottom() - 22.;
            let bar = rect(
                slot.center().x - 5.,
                slot.top() + 2.,
                10.,
                bottom - slot.top() - 2.,
            );
            // 轨道比工作区底色深浅相差一级，空白日期不补虚假的游玩时长。
            ui.painter()
                .rect_filled(bar, 3, if active { DIVIDER } else { PANEL });
            if value.seconds > 0 {
                let ratio = value.seconds as f32 / self.peak as f32;
                let fill = bar.with_min_y(bottom - (bar.height() * ratio).max(2.));
                let tint = if active { AMBER } else { MINT };
                ui.painter().rect_filled(fill, 3, tint);
            }
            let day = labels[date.weekday().to_monday_zero_offset() as usize];
            let ink = if active {
                TEXT
            } else if index == 6 {
                MINT
            } else {
                MUTED
            };
            line(
                ui,
                slot.with_min_y(bottom + 2.),
                day,
                13.,
                false,
                ink,
                Align::Center,
            );
            if response.hovered() {
                let time = if value.starts == 0 {
                    tr("未记录").to_owned()
                } else {
                    format!(
                        "{}  ·  {}",
                        time_label(value.seconds, hours_only),
                        Self::launches(value.starts)
                    )
                };
                response.on_hover_text(format!("{date}  ·  {time}\n{action}"));
            }
        }
        selected
    }
}

#[test]
fn weekly_strip_preserves_world_and_folder_targets() {
    // 用户默认窗口、竖分屏、全屏和最小尺寸均用同一套标题与目录热区。
    for (width, height) in [(872., 748.), (620., 704.), (1584., 998.), (504., 388.)] {
        let canvas = rect(220., 52., width, height);
        for footer in [0., crate::app::alerts::MAX_FOOTER] {
            let visible = canvas.with_max_y(canvas.bottom() - footer);
            let view = layout::Layout::measure(visible, canvas.bottom(), false);
            let links = view.details(4, 166.);
            let (header, space) = gallery::section(links.worlds);
            let mut empty = space;
            let strip = Week::place(&mut empty, 0);
            let mut single = space;
            assert_eq!(strip, Week::place(&mut single, 1));
            assert_eq!(empty, single);
            assert_eq!(RowStyle::measure(empty, 0), RowStyle::measure(single, 1));
            // 日历对齐底部；有多个世界时，只有放不下完整列表才可省去日历。
            for count in 0..=3 {
                let mut list = space;
                if let Some(graph) = Week::place(&mut list, count) {
                    assert_eq!(Some(graph), strip);
                    assert!(space.contains_rect(graph) && list.bottom() < graph.top());
                    assert!(!header.intersects(graph) && !links.shortcuts.intersects(graph));
                    assert!(graph.height() <= Week::HEIGHT + 24.);
                } else {
                    assert_eq!(list, space);
                    assert!(
                        width != 872. || footer != 0.,
                        "默认窗口须能同时显示三条存档和周图"
                    );
                }
                assert!(list.height() >= count as f32 * 24.);
            }
        }
    }
}

/// 相对时间按实际经过时长计算，不把 UTC 的午夜当作本地换日。未来时间只展示原始日期。
fn last_played(played: i64, now: i64) -> String {
    let elapsed = now.saturating_sub(played);
    let english = crate::locale::english();
    let (value, unit, short) = match elapsed {
        0..60_000 => return tr("刚刚").to_owned(),
        60_000..3_600_000 => (elapsed / 60_000, "分钟", "min"),
        3_600_000..86_400_000 => (elapsed / 3_600_000, "小时", "h"),
        86_400_000..604_800_000 => (elapsed / 86_400_000, "天", "d"),
        _ => {
            return Timestamp::from_millisecond(played)
                .map(|stamp| stamp.strftime("%Y-%m-%d UTC").to_string())
                .unwrap_or_default();
        }
    };
    if english {
        format!("{value} {short} ago")
    } else {
        format!("{value} {unit}前")
    }
}

// 一个交互对象只对应本轮快照中的一个世界。图标在后台解码，主线程只持有纹理。
struct WorldTile {
    key: Id,
    world: RecentWorld,
    picture: Option<TextureHandle>,
}

/// 存档与导入入口共用一套图文定位。图标、标题、辅助信息和尾部动作各占自己的区域，
/// 数据返回时只替换内容，不把“导入”或正在读取的占位当成可启动的存档。
struct WorldRow<'a> {
    key: Id,
    picture: Option<&'a TextureHandle>,
    fallback: &'static str,
    title: &'a str,
    detail: &'a str,
    time: &'a str,
    tip: &'a str,
    action: Option<&'static str>,
}

impl WorldRow<'_> {
    /// 三条记录或矮窗口使用一行：左侧名称、右侧模式和时间。空间不足时依次省略模式、时间。
    fn captions(&self, ui: &Ui, text: Rect, single: bool, summary: &str, ink: Color32) {
        let measure = |label: &str| {
            ui.painter()
                .layout_no_wrap(label.into(), face(13., false), MUTED)
                .size()
                .x
                .ceil()
        };
        if text.height() < 46. {
            let mut name = text;
            let budget = text.width() * 0.55;
            let stamp = if measure(summary) <= budget {
                summary
            } else {
                self.time
            };
            let width = measure(stamp);
            if width > 0. && width <= budget {
                let right = text.with_min_x(text.right() - width);
                line(ui, right, stamp, 13., false, MUTED, Align::Max);
                name.max.x = right.left() - 12.;
            }
            middle_line(ui, name, self.title, 15., true, ink);
            return;
        }

        // 普通窗口把模式、版本和时间合并在第二行。宽屏单独右对齐时间，不随名称长度跳动。
        let mut label = text;
        let note = if text.width() >= 300. && !self.time.is_empty() && !self.detail.is_empty() {
            let right = text.with_min_x(text.right() - 124.);
            line(ui, right, self.time, 13., false, MUTED, Align::Max);
            label.max.x = right.left() - 12.;
            self.detail
        } else if !self.time.is_empty() && measure(summary) > text.width() {
            self.time
        } else {
            summary
        };
        // 读取中只有一行提示，其余状态沿用同一条文字基线，完整名称仍可在悬停时查看。
        let size = if label.width() < 152. {
            16.
        } else if single {
            18.
        } else {
            17.
        };
        if note.is_empty() {
            middle_line(ui, label, self.title, size, true, ink);
        } else {
            let name = rect(label.left(), label.center().y - 22., label.width(), 23.);
            let info = rect(label.left(), name.bottom(), label.width(), 21.);
            middle_line(ui, name, self.title, size, true, ink);
            line(ui, info, note, 13., false, MUTED, Align::Min);
        }
    }

    fn draw(&self, ui: &Ui, area: Rect, style: RowStyle) -> Response {
        // 大屏将单个缩略图和名称居中；普通窗口固定左图右文。空白边缘不扩大点击范围。
        let featured = style == RowStyle::Featured;
        let single = style != RowStyle::List;
        let limit = if featured {
            vec2(380., 190.)
        } else {
            vec2(area.width(), 116.)
        };
        let row = Rect::from_center_size(area.center(), area.size().min(limit));
        let zone = row.shrink2(vec2(4., if row.height() >= 44. { 3. } else { 0. }));
        // 保留完整详情供悬停和无障碍提示使用，不能把紧凑列表里截断的文字当作记录本身。
        let combined;
        let summary = if self.time.is_empty() {
            self.detail
        } else if self.detail.is_empty() {
            self.time
        } else {
            combined = format!("{}  ·  {}", self.detail, self.time);
            &combined
        };
        let description;
        let tip = if self.time.is_empty() {
            self.tip
        } else {
            description = format!("{}\n{summary}\n{}", self.title, self.tip);
            &description
        };
        // 不可进入的世界与正在读取的占位只提供提示，不能在松开鼠标后突然变成另一种动作。
        let enabled = ui.is_enabled() && self.action.is_some();
        let response = if enabled {
            hit(ui, zone, self.key, tip)
        } else {
            ui.interact(zone, ui.id().with(self.key), Sense::hover())
                .on_hover_text(tip)
        };
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, tip));
        let hot = enabled && (response.hovered() || response.has_focus());
        let down = liquid::feedback(ui, &response);
        let heat = liquid::ease(ui.ctx(), response.id.with("enter"), hot);
        row_highlight(ui, response.id, zone.shrink(down), hot, HOVER);

        // 存档优先使用自己的缩略图。窄列等比例缩小方块和空岛，给英文动作名称留出空间。
        let side = if featured {
            (row.height() - 78.).min(88.)
        } else if single {
            (row.height() * 0.64).min(row.width() * 0.18).min(64.)
        } else {
            (row.height() * 0.70).clamp(20., 48.)
        };
        let margin = inset(row.width());
        let center = if featured {
            row.center() - vec2(0., 28.)
        } else {
            row.left_center() + vec2(margin + side * 0.5, 0.)
        };
        let icon = centered(center + vec2(0., down - 2. * heat), side);
        if let Some(image) = self.picture {
            Image::new((image.id(), icon.size()))
                .corner_radius(6)
                .paint_at(ui, icon);
        } else {
            glyph(ui, self.fallback, icon, TEXT);
        }

        // 播放和前进标记共享尾部对齐线。只有确实可以快速启动时才使用播放图标和强调底色。
        let play = self.action == Some("play");
        let radius = (row.height() * 0.23).min(row.width() * 0.05).clamp(9., 17.);
        let marker = if featured {
            icon.right_bottom() - vec2(5., 7.)
        } else {
            row.right_center() - vec2(margin + radius, 0.)
        };
        let text = row
            .with_min_x(icon.right() + 12.)
            .with_max_x(marker.x - radius - 6.);
        let ink = liquid::mix(TEXT, MINT, heat);
        if featured {
            let name = rect(row.left(), center.y + side * 0.5 + 8., row.width(), 24.);
            line(ui, name, self.title, 18., true, ink, Align::Center);
            let info = rect(name.left(), name.bottom() + 2., name.width(), 21.);
            line(ui, info, summary, 13., false, MUTED, Align::Center);
        } else {
            self.captions(ui, text, single, summary, ink);
        }
        if let Some(symbol) = self.action {
            if featured {
                ui.painter().circle_filled(marker, radius + 3., SURFACE);
            }
            if play || featured {
                ui.painter()
                    .circle_filled(marker, radius, if play { SELECTED } else { PANEL });
            }
            let size = (radius * 1.35).min(18.) + heat * 2.;
            glyph(
                ui,
                symbol,
                centered(marker, size),
                if play || hot { MINT } else { MUTED },
            );
        }
        response
    }
}

impl WorldTile {
    /// 只展示真实的模式、版本和时间。是否支持快速进入由这份快照决定，不能在启动被占用时改变语义。
    fn draw(&self, ui: &Ui, area: Rect, style: RowStyle, now: i64, launchable: bool) -> Response {
        let world = &self.world;
        let time = last_played(world.played, now);
        let detail = [world.mode.map(tr).unwrap_or_default(), &world.version]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("  ·  ");
        let (action, label) = match (&world.quick, launchable) {
            (Some(_), true) => (Some("play"), tr("直接进入世界")),
            (None, _) => (Some("forward"), tr("管理存档")),
            (Some(_), false) => (None, tr("实例或相关任务正在使用中")),
        };
        WorldRow {
            key: self.key,
            picture: self.picture.as_ref(),
            fallback: "world",
            title: &world.title,
            detail: &detail,
            time: &time,
            tip: label,
            action,
        }
        .draw(ui, area, style)
    }
}

impl Launcher {
    /// 总时长与柱状图都沿用工具台的记录，按实例 UUID 过滤，并定位到对应月份。
    pub(super) fn play_calendar(&mut self, item: &Instance, date: Option<Date>) {
        self.studio
            .open_activity(&item.uuid, ActivityTarget::Calendar(date));
        self.open_settings("", Some(SettingsPage::Studio));
    }

    pub(super) fn prepare_worlds(
        &mut self,
        ui: &Ui,
        item: &Instance,
        display: &TimeDisplay,
    ) -> Option<WorldState> {
        // 快速切换时只读取最终停下的实例。游戏或文件任务占用时不与写入方抢读，退出后再取新快照。
        if self.closing
            || self.hidden_for_games
            || ui.input(|input| input.viewport().minimized == Some(true))
        {
            self.sidebar.recent = Shelf::default();
            return None;
        }
        let show_time = display.visible(self.lib.instances.len());
        let busy = self.instance_busy(item);
        // 文件操作的确认框出现后取消尚未完成的查询，已有的纯内存快照可以继续作为弹窗背景。
        let moving = self.rename.is_some() || self.remove.is_some() || self.sleep_request.is_some();
        let shelf = &mut self.sidebar.recent;
        let deferred = busy
            || self.sidebar.pending_selection.is_some()
            || (moving && (shelf.deferred || shelf.task.is_some() || shelf.target.is_none()));
        shelf.sync(ui.ctx(), item, &self.lib, show_time, deferred);
        // 静置时也更新“几分钟前”和跨日柱状图。失焦时无需唤醒窗口，重新激活后会重读存档。
        if !shelf.away && (!shelf.rows.is_empty() || shelf.week.is_some()) {
            ui.ctx().request_repaint_after(Duration::from_secs(60));
        }
        // 不保留上个实例的几何或可操作对象；过渡期间只展示当前请求的状态。
        let pending = !busy && (shelf.deferred || shelf.task.is_some());
        Some(WorldState {
            busy,
            pending,
            show_time,
            hours_only: display.hours_only,
        })
    }

    pub(super) fn recent_worlds(
        &mut self,
        ui: &mut Ui,
        layout: &layout::Details,
        item: &Instance,
        state: WorldState,
    ) {
        let shelf = &self.sidebar.recent;
        let (header, panel) = gallery::workspace(ui, layout.worlds);
        // 标题和目录独立于存档查询；即使还没有返回第一条记录，仍可查看全部存档。
        let folder = centered(
            header.right_center() - vec2(18., 0.),
            header.height().clamp(24., 36.),
        );
        let title = header.with_max_x(folder.left() - 26.);
        let width = line(ui, title, tr("最近世界"), 19., true, TEXT, Align::Min);
        let arrow = centered(title.left_center() + vec2(width + 12., 0.), 16.);
        let heading = title.with_max_x(arrow.right() + 4.);
        let manage = hit(ui, heading, "all-worlds", tr("管理存档"));
        let hot = manage.hovered() || manage.has_focus();
        glyph(ui, "tree-right", arrow, if hot { MINT } else { MUTED });
        if manage.clicked() {
            self.open_settings(&item.id, Some(SettingsPage::Worlds));
            return;
        }
        // 存档文件夹仍可直接打开，与查看世界、备份的管理页分开。
        if btn(ui, folder, "folder", "", tr("打开存档目录"), Tone::Tab).clicked() {
            self.instance_directory(item, "saves");
            return;
        }

        // 先按完整内容测量，避免第一次产生统计后横排突然变成竖排，或者反过来。
        let count = shelf.rows.len();
        let mut body = panel;
        let graph = Week::place(&mut body, count);
        let style = RowStyle::measure(body, count);
        let activity = shelf.week.as_ref().filter(|_| state.show_time).zip(graph);
        if activity.is_some() {
            // 分隔线止于内容内边距，下面的全部可见柱子和星期都属于各自日期的点击区。
            let span = body.shrink2(vec2(inset(body.width()), 0.));
            ui.painter()
                .hline(span.x_range(), body.bottom(), Stroke::new(1_f32, DIVIDER));
        } else {
            // 没有记录或已关闭统计时，内容在整个区域内居中，不绘制空图或占位分隔线。
            body = panel;
        }
        // 只在用户明确点击某个世界时传递它的物理身份；普通启动键、回车和双击不会自动选档。
        let launchable = self.can_launch(item);
        let mut selected = None;
        let now = Timestamp::now().as_millisecond();
        for (index, tile) in shelf.rows.iter().enumerate() {
            let height = body.height() / count as f32;
            let row = rect(
                body.left(),
                body.top() + index as f32 * height,
                body.width(),
                height,
            );
            if tile.draw(ui, row, style, now, launchable).clicked() {
                selected = Some(&tile.world);
            }
        }
        if shelf.rows.is_empty() {
            // 缺失游玩时间或存档损坏也可能造成空结果，不宣称目录为空。占用和读取失败各自给出真实状态。
            let narrow = crate::locale::english() && body.width() < 350.;
            let (title, detail) = if state.pending {
                (tr("正在读取…"), "")
            } else if shelf.error.is_some() {
                (tr("无法读取存档"), tr("管理存档"))
            } else if state.busy {
                (tr("管理存档"), tr("实例或相关任务正在使用中"))
            } else if narrow {
                // 长英文动作在半屏使用短名，不允许截成缺少动词或目标的半句话。
                (tr("导入世界"), tr("支持文件夹和 ZIP"))
            } else {
                (tr("导入与管理存档"), tr("支持文件夹和 ZIP"))
            };
            let entry = WorldRow {
                key: Id::new("world-manager"),
                picture: None,
                fallback: "world-import",
                title,
                detail,
                time: "",
                tip: shelf.error.as_deref().unwrap_or(title),
                action: (!state.pending).then_some("forward"),
            };
            if entry.draw(ui, body, style).clicked() {
                self.open_settings(&item.id, Some(SettingsPage::Worlds));
                return;
            }
        } else if let Some(world) = selected
            && self.library_in_front(ui)
        {
            match world.quick.clone() {
                Some(quick) => {
                    let result = self.start_target(item.clone(), Some(quick));
                    self.report(result);
                }
                None => self.open_settings(&item.id, Some(SettingsPage::Worlds)),
            }
            return;
        }
        if let Some((week, graph)) = activity
            && let Some(date) = week.draw(ui, graph, state.hours_only)
        {
            self.play_calendar(item, Some(date));
        }
    }
}
