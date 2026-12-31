//! 首页只展示最近游玩的世界；完整列表、导入和备份仍由原来的世界管理页处理。
use super::*;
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
    // 连续切换或目录占用期间不持有旧世界的路径、缩略图或点击目标。
    deferred: bool,
    task: Option<Task<Vec<RecentWorld>>>,
    rows: Vec<WorldTile>,
    error: Option<String>,
    // 失去焦点后可能在资源管理器或其他启动器中替换了存档，回到前台再读取一次。
    away: bool,
}

impl Shelf {
    fn sync(
        &mut self,
        ctx: &Context,
        item: &Instance,
        lib: &Library,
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
            // 等选中实例稳定且窗口聚焦后才扫目录，游玩统计由侧栏独立维护。
            if !deferred {
                let target = item.clone();
                self.task = Some(Task::start(ctx, "读取最近世界", move |job| {
                    saves::recent_worlds(&target, job)
                }));
            }
        }
        self.away = !focused;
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
}

/// 空入口与单个世界使用相同版式。使用两道分隔线之间的实际净高决定是否能放大缩略图。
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

#[test]
fn world_shelf_preserves_world_and_folder_targets() {
    // 周图移交常驻侧栏后，各种存档数量都独占相同的列表区域，不应在底部遗留统计占位。
    for (width, height) in [(872., 748.), (620., 704.), (1584., 998.), (504., 388.)] {
        let canvas = rect(220., 52., width, height);
        for footer in [0., crate::app::alerts::MAX_FOOTER] {
            let visible = canvas.with_max_y(canvas.bottom() - footer);
            let view = layout::Layout::measure(visible, canvas.bottom(), false);
            let links = view.details();
            let (header, space) = gallery::section(links.worlds);
            assert_eq!(RowStyle::measure(space, 0), RowStyle::measure(space, 1));
            assert_eq!(space.bottom(), links.worlds.bottom());
            assert!(header.height() >= 24. && header.bottom() < space.top());
            assert!(!space.intersects(links.shortcuts) && !space.intersects(links.environment));
            // 不按效果图的示例数量截去第三个真实世界，最矮窗口仍有独立点击区域。
            assert_eq!(RowStyle::measure(space, 3), RowStyle::List);
            assert!(space.height() >= 3. * 24.);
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
    /// 常规窗口沿同一基线排名称、模式和时间；窄列有足够行高时才把说明移到第二行。
    fn captions(&self, ui: &Ui, text: Rect, single: bool, summary: &str, ink: Color32) {
        let measure = |label: &str, font, bold| {
            ui.painter().layout_no_wrap(label.into(), face(font, bold), MUTED).size().x.ceil()
        };
        if text.height() < 46. || (!self.time.is_empty() && text.width() >= 196.) {
            // 时间靠右贴齐，保留至少一半宽度给世界名称；极窄列的完整时间仍在提示中。
            let mut name = text;
            let stamp = measure(self.time, 13., false);
            if stamp > 0. && stamp <= text.width() * 0.48 {
                let right = text.with_min_x(text.right() - stamp);
                line(ui, right, self.time, 13., false, MUTED, Align::Max);
                name.max.x = right.left() - 12.;
            }
            // 模式跟在实际名称后，不强制单独居中一列。仅为能完整放下的模式预留位置。
            let detail = measure(self.detail, 13., false);
            if detail > 0. && detail + 13. <= name.width() * 0.43 {
                name.max.x -= detail + 13.;
                let used = measure(self.title, 15., true).min(name.width());
                let mode = text.with_min_x(name.left() + used + 13.);
                line(ui, mode.with_max_x(mode.left() + detail), self.detail, 13., false, MUTED, Align::Min);
            }
            middle_line(ui, name, self.title, 15., true, ink);
            return;
        }

        // 单个世界或导入入口使用相同的位置。两行仍不够时优先显示游玩时间和完整的动作提示。
        let note = if !self.time.is_empty() && measure(summary, 13., false) > text.width() {
            self.time
        } else {
            summary
        };
        let font = if single && text.width() >= 152. { 17. } else { 15. };
        if note.is_empty() {
            middle_line(ui, text, self.title, font, true, ink);
        } else {
            let name = rect(text.left(), text.center().y - 22., text.width(), 23.);
            let info = rect(text.left(), name.bottom(), text.width(), 21.);
            middle_line(ui, name, self.title, font, true, ink);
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
        let zone = row.expand2(vec2(5., if row.height() >= 44. { -2. } else { 0. }));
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

        // 有存档原图时用 65 : 38 的横向取景，空岛和方块占位仍按正方形显示。
        let side = if featured {
            (row.height() - 78.).min(88.)
        } else if single {
            (row.height() * 0.64).min(row.width() * 0.18).min(64.)
        } else {
            (row.height() * (38. / 52.)).clamp(18., 52.).min(row.width() * 0.18)
        };
        // 混合有图与无图的列表也预留相同列宽，缺图时只在列内居中绘制方形标志。
        let width = if !single || (self.picture.is_some() && !featured) {
            (side * (65. / 38.)).min(row.width() * 0.23)
        } else {
            side
        };
        let center = if featured {
            row.center() - vec2(0., 28.)
        } else {
            row.left_center() + vec2(width * 0.5, 0.)
        };
        let icon = Rect::from_center_size(center + vec2(0., down - 2. * heat), vec2(width, side));
        if let Some(image) = self.picture {
            // 只改变纹理坐标，既不拉伸原存档图标，也不为缺图世界填入无关风景。
            let span = icon.size() / image.size_vec2();
            let uv = Rect::from_center_size(pos2(0.5, 0.5), span / span.max_elem());
            Image::new((image.id(), icon.size()))
                .uv(uv)
                .corner_radius(5)
                .paint_at(ui, icon);
        } else {
            glyph(ui, self.fallback, centered(icon.center(), side), TEXT);
        }

        // 播放和前进标记共享尾部对齐线。只有确实可以快速启动时才使用播放图标和强调底色。
        let play = self.action == Some("play");
        let radius = (row.height() * 0.20).clamp(8., 12.);
        let marker = if featured {
            icon.right_bottom() - vec2(5., 7.)
        } else {
            row.right_center() - vec2(radius, 0.)
        };
        let text = row
            .with_min_x(icon.right() + 13.)
            .with_max_x(marker.x - radius - 10.);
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
            if (play && hot) || featured {
                ui.painter()
                    .circle_filled(marker, radius, if play { SELECTED } else { PANEL });
            }
            let size = (radius * 1.45).min(16.) + heat * 2.;
            glyph(
                ui,
                if play { "line-play" } else { symbol },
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
        // 行内优先展示游戏模式；没有模式才用版本补位。已有模式时，版本保留在完整提示里。
        let detail = match world.mode {
            Some(mode) => tr(mode),
            None => world.version.as_str(),
        };
        let (action, label) = match (&world.quick, launchable) {
            (Some(_), true) => (Some("play"), tr("直接进入世界")),
            (None, _) => (Some("forward"), tr("管理存档")),
            (Some(_), false) => (None, tr("实例或相关任务正在使用中")),
        };
        let full;
        let tip = if world.mode.is_some() && !world.version.is_empty() {
            full = format!("Minecraft {}\n{label}", world.version);
            full.as_str()
        } else {
            label
        };
        WorldRow {
            key: self.key,
            picture: self.picture.as_ref(),
            fallback: "world",
            title: &world.title,
            detail,
            time: &time,
            tip,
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
    ) -> Option<WorldState> {
        // 快速切换时只读取最终停下的实例。游戏或文件任务占用时不与写入方抢读，退出后再取新快照。
        if self.closing
            || self.hidden_for_games
            || ui.input(|input| input.viewport().minimized == Some(true))
        {
            self.sidebar.recent = Shelf::default();
            return None;
        }
        let busy = self.instance_busy(item);
        // 文件操作的确认框出现后取消尚未完成的查询，已有的纯内存快照可以继续作为弹窗背景。
        let moving = self.rename.is_some() || self.remove.is_some() || self.sleep_request.is_some();
        let shelf = &mut self.sidebar.recent;
        let deferred = busy
            || self.sidebar.pending_selection.is_some()
            || (moving && (shelf.deferred || shelf.task.is_some() || shelf.target.is_none()));
        shelf.sync(ui.ctx(), item, &self.lib, deferred);
        // 静置时只更新真实世界的相对时间。失焦时无需唤醒窗口，重新激活后会重读存档。
        if !shelf.away && !shelf.rows.is_empty() {
            ui.ctx().request_repaint_after(Duration::from_secs(60));
        }
        // 不保留上个实例的几何或可操作对象；过渡期间只展示当前请求的状态。
        let pending = !busy && (shelf.deferred || shelf.task.is_some());
        Some(WorldState { busy, pending })
    }

    pub(super) fn recent_worlds(
        &mut self,
        ui: &mut Ui,
        layout: &layout::Details,
        item: &Instance,
        state: WorldState,
    ) {
        let shelf = &self.sidebar.recent;
        let (header, body) = gallery::section(layout.worlds);
        // 标题和目录独立于存档查询；即使还没有返回第一条记录，仍可查看全部存档。
        let folder = centered(
            header.right_center() - vec2(18., 0.),
            header.height().clamp(24., 36.),
        );
        let title = header.with_max_x(folder.left() - 26.);
        let width = line(ui, title, tr("最近世界"), 18., true, TEXT, Align::Min);
        let arrow = centered(title.left_center() + vec2(width + 12., 0.), 16.);
        let heading = title.with_max_x(arrow.right() + 4.);
        let manage = hit(ui, heading, "all-worlds", tr("管理存档"));
        let hot = manage.hovered() || manage.has_focus();
        glyph(ui, "line-right", arrow, if hot { MINT } else { MUTED });
        if manage.clicked() {
            self.open_settings(&item.id, Some(SettingsPage::Worlds));
            return;
        }
        // 目录入口随栏目悬停、键盘聚焦或触屏出现，仍与标题进入管理页的热区分离。
        let visible = ui.rect_contains_pointer(layout.worlds) || ui.input(|input| input.has_touch_screen());
        if context_icon(ui, folder, "line-folder", tr("打开存档目录"), Tone::Tab, visible).clicked() {
            self.instance_directory(item, "saves");
            return;
        }

        // 整列交给当前实例的实际快照，不重复绘制左栏的日期与累计时长。
        let count = shelf.rows.len();
        let style = RowStyle::measure(body, count);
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
            let narrow = body.width() < if crate::locale::english() { 350. } else { 224. };
            let (title, detail) = if state.pending {
                (tr("正在读取…"), "")
            } else if shelf.error.is_some() {
                (tr("无法读取存档"), tr("管理存档"))
            } else if state.busy {
                (tr("管理存档"), tr("实例或相关任务正在使用中"))
            } else if narrow {
                // 面板很窄时只保留完整动作名，避免出现两个都读不全的省略号。
                (tr("导入世界"), if body.width() < 224. { "" } else { tr("支持文件夹和 ZIP") })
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
        }
    }
}
