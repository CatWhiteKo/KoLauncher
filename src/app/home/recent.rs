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
    task: Option<Task<Vec<RecentWorld>>>,
    rows: Vec<WorldTile>,
    error: Option<String>,
    // 仅在世界较少且确实有本地游玩记录时用空余位置展示近七天，不写入另一份统计。
    week: Option<Week>,
    // 只在日期可能变化时重新汇总本机统计，不让逐帧渲染重复查询历史。
    minute: i64,
    // 失去焦点后可能在资源管理器或其他启动器中替换了存档，回到前台再读取一次。
    away: bool,
}

impl Shelf {
    fn sync(&mut self, ctx: &Context, item: &Instance, lib: &Library, show_time: bool) {
        let revision = lib.icon_revision();
        let focused = ctx.input(|input| input.focused);
        // F5、换版、同名目录重新放入都会使旧结果失效；先释放旧接收端，再提交新的磁盘查询。
        if self.target.as_ref() != Some(item) || self.revision != revision || (self.away && focused)
        {
            *self = Self::default();
            if !focused {
                return;
            }
            let target = item.clone();
            *self = Self {
                target: Some(item.clone()),
                revision,
                task: Some(Task::start(ctx, "读取最近世界", move |job| {
                    saves::recent_worlds(&target, job)
                })),
                ..Default::default()
            };
        }
        self.away = !focused;
        // 只在收到结果的这一帧上传缩略图。读取失败不阻止普通启动，也不在每帧重试或弹窗。
        let minute = Timestamp::now().as_second().div_euclid(60);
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
        } else if self.week.is_none() || self.minute == minute {
            return;
        }
        if show_time && self.rows.len() <= 1 {
            self.minute = minute;
            self.week = Week::read(lib, item).unwrap_or_else(|error| {
                eprintln!("读取本机游玩日期失败，{error:#}");
                None
            });
        }
    }
}

/// 先确认世界和统计是否实际可见，再安排下半区；同一帧不重复扫描或读取显示偏好。
pub(super) struct WorldState {
    pub compact: bool,
    busy: bool,
    pending: bool,
    show_time: bool,
    hours_only: bool,
}

/// 只查当前实例 UUID 的七个本地日期。按已有统计的退出日汇总，不把尚未结算的游戏分摊到各天。
struct Week {
    days: [(Date, Totals); 7],
    starts: u64,
    peak: u64,
}

impl Week {
    fn read(lib: &Library, item: &Instance) -> Result<Option<Self>> {
        let mut date = activity::today()?;
        let mut days = [(date, Totals::default()); 7];
        let mut starts = 0_u64;
        let mut peak = 0_u64;
        // 从今天向前推，跨月和跨年均由本地日期处理；同一实例换版后的多条记录仍属于同一天。
        for (day, total) in days.iter_mut().rev() {
            *day = date;
            if let Some(versions) = lib
                .activity()
                .days
                .get(&date.to_string())
                .and_then(|ids| ids.get(&item.uuid))
            {
                for record in versions.values() {
                    total.merge(*record);
                }
                starts = starts.saturating_add(total.starts);
                peak = peak.max(total.seconds);
            }
            date = date.yesterday()?;
        }
        Ok((peak > 0).then_some(Self { days, starts, peak }))
    }

    fn draw(&self, ui: &Ui, area: Rect, hours_only: bool) -> Option<Date> {
        let english = crate::locale::english();
        let labels = if english {
            ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        } else {
            ["一", "二", "三", "四", "五", "六", "日"]
        };
        let total = match (english, self.starts) {
            (true, 1) => "1 launch".to_owned(),
            (true, count) => format!("{count} launches"),
            (false, count) => format!("{count} 次启动"),
        };
        // 标题和次数只占一行。静置时没有持续动画，悬停每个日期才显示精确时长。
        let header = area.with_max_y(area.top() + 24.);
        let width = line(ui, header, tr("近 7 天"), 15., true, TEXT, Align::Min);
        let count = header.with_min_x(header.left() + width + 10.);
        line(ui, count, &total, 13., false, MUTED, Align::Max);
        let graph = area.with_min_y(header.bottom() + 8.);
        let step = graph.width() / self.days.len() as f32;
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
            let bottom = slot.bottom() - 25.;
            let bar = slot.with_max_y(bottom).shrink2(vec2(step * 0.22, 0.));
            // 无记录的日期只绘制底轨，有记录的日期按本周峰值等比例显示，不凭空补齐时长。
            ui.painter()
                .rect_filled(bar, 4, if active { HOVER } else { SURFACE });
            if value.seconds > 0 {
                let ratio = value.seconds as f32 / self.peak as f32;
                let fill = bar.with_min_y(bottom - (bar.height() * ratio).max(1.));
                let tint = if active { AMBER } else { MINT };
                ui.painter().rect_filled(fill, 4, tint);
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
                slot.with_min_y(bottom + 4.),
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
                    time_label(value.seconds, hours_only)
                };
                response.on_hover_text(format!("{date}  ·  {time}\n{action}"));
            }
        }
        selected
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

impl WorldTile {
    /// 只显示确实读到的信息，窄窗优先保留最近一次游玩时间，完整名称和游戏版本仍在悬停提示里。
    fn draw(&self, ui: &Ui, area: Rect, featured: bool, now: i64, launchable: bool) -> Response {
        let world = &self.world;
        let time = last_played(world.played, now);
        let metadata = [world.mode.map(tr).unwrap_or_default(), &world.version]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("  ·  ");
        // 宽行会把最近游玩时间单独对齐，窄行与悬停提示则沿用包含时间的完整说明。
        let detail = if metadata.is_empty() {
            time.clone()
        } else if time.is_empty() {
            metadata.clone()
        } else {
            format!("{metadata}  ·  {time}")
        };
        let action = if world.quick.is_none() {
            tr("管理存档")
        } else if launchable {
            tr("直接进入世界")
        } else {
            tr("实例或相关任务正在使用中")
        };
        let tip = format!("{}\n{detail}\n{action}", world.title);
        // 暂不可启动时只说明原因，不显示手形光标、按压反馈，也不把点击改成另一种操作。
        let enabled = ui.is_enabled() && (world.quick.is_none() || launchable);
        let response = if enabled {
            hit(ui, area, self.key, &tip)
        } else {
            ui.interact(area, ui.id().with(self.key), Sense::hover())
                .on_hover_text(&tip)
        };
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, &tip));
        let hot = enabled && (response.hovered() || response.has_focus());
        let down = liquid::feedback(ui, &response);
        let heat = liquid::ease(ui.ctx(), response.id.with("enter"), hot);
        row_highlight(ui, response.id, area.shrink(down), hot, HOVER);

        // 使用世界自己的方形图标，缺图时复用内置方块。交互反馈只改变图标，不让标题左右移动。
        // 只有一个世界且没有统计数据时，独立展示图标、名称与播放标记，不把一行文字横跨整块空白。
        let side = if featured {
            (area.height() * 0.40).min(76.)
        } else {
            (area.height() * 0.71).clamp(22., 49.)
        };
        let center = if featured {
            area.center() - vec2(0., 29.)
        } else {
            area.left_center() + vec2(side * 0.5 + 6., 0.)
        } + vec2(0., down - 2. * heat);
        let icon = centered(center, side);
        if let Some(image) = &self.picture {
            Image::new((image.id(), icon.size()))
                .corner_radius(6)
                .paint_at(ui, icon);
        } else {
            glyph(ui, "world", icon, TEXT);
        }
        let text = area
            .with_min_x(icon.right() + 12.)
            .with_max_x(area.right() - 36.);
        if featured {
            let name = rect(area.left(), icon.bottom() + 8., area.width(), 24.);
            line(ui, name, &world.title, 18., true, TEXT, Align::Center);
            let info = rect(name.left(), name.bottom() + 2., name.width(), 21.);
            line(ui, info, &detail, 13., false, MUTED, Align::Center);
        } else if area.height() >= 46. {
            // 全屏或纵向分屏的世界列表中，时间靠近进入按钮，保留左侧名称与版本的共同起点。
            let (text, label) = if area.width() >= 440. && !metadata.is_empty() && !time.is_empty()
            {
                let stamp = text.with_min_x(text.right() - 124.);
                line(ui, stamp, &time, 14., false, MUTED, Align::Max);
                (text.with_max_x(stamp.left() - 12.), &metadata)
            } else {
                // 窄列优先保留最近一次游玩时间，完整信息仍可通过悬停查看。
                let width = ui
                    .painter()
                    .layout_no_wrap(detail.clone(), face(13., false), MUTED)
                    .size()
                    .x;
                (
                    text,
                    if width <= text.width() {
                        &detail
                    } else {
                        &time
                    },
                )
            };
            let name = rect(text.left(), text.center().y - 22., text.width(), 23.);
            middle_line(ui, name, &world.title, 17., true, TEXT);
            let info = rect(text.left(), text.center().y + 2., text.width(), 20.);
            line(ui, info, label, 13., false, MUTED, Align::Min);
        } else {
            middle_line(ui, text, &world.title, 15., true, TEXT);
        }
        // 播放三角只代表真实的快速启动，未准备的实例和不支持的版本只显示管理入口。
        let (symbol, color) = match (&world.quick, launchable) {
            (Some(_), true) => ("play", MINT),
            (None, _) => ("forward", MUTED),
            (Some(_), false) => return response,
        };
        // 单个大图标的操作标记贴在图的右下角，避免标记悬在空白处或与长标题相撞。
        let arrow = if featured {
            let corner = icon.right_bottom() - vec2(5., 7.);
            ui.painter().circle_filled(corner, 14., BG);
            ui.painter().circle_filled(corner, 11., SURFACE);
            centered(corner, 14. + heat * 2.)
        } else {
            centered(area.right_center() - vec2(17., 0.), 16. + heat * 2.)
        };
        glyph(ui, symbol, arrow, color);
        response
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
        let pending = self.sidebar.pending_selection.is_some()
            || (moving
                && (self.sidebar.recent.task.is_some() || self.sidebar.recent.target.is_none()));
        if busy || pending {
            self.sidebar.recent = Shelf::default();
        } else {
            self.sidebar
                .recent
                .sync(ui.ctx(), item, &self.lib, show_time);
        }
        let shelf = &self.sidebar.recent;
        // 静置时也更新“几分钟前”和跨日柱状图。失焦时无需唤醒窗口，重新激活后会重读存档。
        if !shelf.away && (!shelf.rows.is_empty() || shelf.week.is_some()) {
            ui.ctx().request_repaint_after(Duration::from_secs(60));
        }
        // 同一实例进入启动准备、失焦后重新读取时，不把暂时缺少快照当成删除了全部世界。
        // 只记最后一个实例的几何状态；读到新结果后立刻使用真实条数和统计开关。
        let key = Id::new(&item.uuid);
        let pending = pending || shelf.task.is_some();
        let compact = if busy || pending || shelf.target.is_none() || shelf.error.is_some() {
            self.sidebar
                .world_layout
                .is_some_and(|(id, compact)| id == key && compact)
        } else {
            let compact = shelf.rows.is_empty() && (!show_time || shelf.week.is_none());
            self.sidebar.world_layout = Some((key, compact));
            compact
        };
        Some(WorldState {
            compact,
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
        let area = layout.worlds;
        let shelf = &self.sidebar.recent;
        let (header, mut body) = gallery::section(area);
        let header = if layout.inline_worlds { area } else { header };
        // 空状态只测量一次实际文案。单行布局把目录按钮留在导入动作旁边，不让两者隔着大半个屏幕。
        let label = if !shelf.rows.is_empty() {
            ""
        } else if state.pending {
            tr("正在读取…")
        } else if shelf.error.is_some() {
            tr("无法读取存档")
        } else if state.busy || (area.width() < 265. && crate::locale::english()) {
            tr("管理存档")
        } else {
            tr("导入与管理存档")
        };
        let measure = |text: &str| {
            ui.painter()
                .layout_no_wrap(text.into(), face(16., true), TEXT)
                .size()
                .x
                .ceil()
                + 92.
        };
        let row_width = if label.is_empty() { 0. } else { measure(label) };
        let mut folder_center = header.right_center() - vec2(18., 0.);
        if layout.inline_worlds {
            // 等待读取和文件占用的短文案不改变目录按钮的位置。
            let span = row_width.max(measure(tr("导入与管理存档")));
            let divider = header.left() + span.min(header.width() - 56.) + 10.;
            let ticks = header.shrink2(vec2(0., header.height() * 0.30));
            ui.painter()
                .vline(divider, ticks.y_range(), Stroke::new(1_f32, DIVIDER));
            folder_center.x = divider + 28.;
        }
        let folder = centered(folder_center, header.height().clamp(24., 36.));
        let title = header.with_max_x(folder.left() - 6.);
        let text = if shelf.rows.is_empty() {
            tr("世界")
        } else {
            tr("最近世界")
        };
        if layout.inline_worlds {
            // 单行时入口本身已说明用途，右侧仍是直达文件夹的独立热区，无需再加一层标题。
            body = title;
        } else if shelf.rows.is_empty() {
            line(ui, title, text, 20., true, TEXT, Align::Min);
        } else {
            let width = line(ui, title, text, 20., true, TEXT, Align::Min);
            let arrow = centered(title.left_center() + vec2(width + 15., 0.), 14.);
            glyph(ui, "forward", arrow, MUTED);
            let heading = title.with_max_x(arrow.right() + 5.);
            let manage = hit(ui, heading, "all-worlds", tr("管理存档"));
            if manage.clicked() {
                self.open_settings(&item.id, Some(SettingsPage::Worlds));
                return;
            }
        }
        // 存档文件夹仍可直接打开，与查看世界、备份的管理页分开。
        if btn(ui, folder, "folder", "", tr("打开存档目录"), Tone::Tab).clicked() {
            self.instance_directory(item, "saves");
            return;
        }

        // 仅在一条世界记录和图表都能完整放下时使用下半区，不挤掉可快速进入的世界。
        // 空存档入口可比世界详情更矮，把多出来的高度留给日期标签和柱形，避免半屏只剩空白。
        let empty = shelf.rows.is_empty();
        let minimum = if empty { 132. } else { 164. };
        if state.show_time
            && body.height() >= minimum
            && let Some(week) = &shelf.week
        {
            let (height, gap) = if empty {
                ((body.height() * 0.32).clamp(44., 54.), 8.)
            } else {
                ((body.height() * 0.36).clamp(54., 92.), 14.)
            };
            let graph = body.with_min_y(body.top() + height + gap);
            body.max.y = body.top() + height;
            if let Some(date) = week.draw(ui, graph, state.hours_only) {
                self.play_calendar(item, Some(date));
                return;
            }
        }
        // 只在用户明确点击某个世界时传递它的物理身份；普通启动键、回车和双击不会自动选档。
        let launchable = self.can_launch(item);
        let mut selected = None;
        let now = Timestamp::now().as_millisecond();
        for (index, tile) in shelf.rows.iter().enumerate() {
            let height = body.height() / shelf.rows.len() as f32;
            let mut row = rect(
                body.left(),
                body.top() + index as f32 * height,
                body.width(),
                height,
            );
            // 只在独立展示单个世界时居中放大，宽屏余白不能变成隐形的游戏启动键。
            let featured = shelf.rows.len() == 1 && height >= 135.;
            if featured {
                let size = row.size().min(vec2(348., 182.));
                row = Rect::from_center_size(row.center(), size);
            }
            if tile.draw(ui, row, featured, now, launchable).clicked() {
                selected = Some(&tile.world);
            }
        }
        if shelf.rows.is_empty() {
            // 没有真实游玩时间时不猜最近世界。空库可直接前往世界页导入存档，错误详情仅在悬停时展开。
            let tip = shelf.error.as_deref().unwrap_or_else(|| tr("管理存档"));
            // 没有存档时只给图标、文字和箭头留出一行；空白区域不再是隐形的大按钮。
            let height = body.height().min(64.);
            let top = if layout.inline_worlds {
                body.center().y - height * 0.5
            } else {
                body.top()
            };
            let row = rect(body.left(), top, body.width().min(row_width), height);
            let response = hit(ui, row, "world-manager", tip);
            let active = response.hovered() || response.has_focus();
            row_highlight(ui, response.id, row, active, HOVER);
            let tint = if active { MINT } else { MUTED };
            let side = (row.height() * 0.72).min(42.);
            let icon = centered(row.left_center() + vec2(6. + side * 0.5, 0.), side);
            glyph(ui, "world", icon, TEXT);
            let caption = row
                .with_min_x(icon.right() + 12.)
                .with_max_x(row.right() - 28.);
            let used = line(ui, caption, label, 16., true, tint, Align::Min);
            let arrow = centered(caption.left_center() + vec2(used + 14., 0.), 15.);
            glyph(ui, "forward", arrow, tint);
            if response.clicked() {
                self.open_settings(&item.id, Some(SettingsPage::Worlds));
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
        }
    }
}
