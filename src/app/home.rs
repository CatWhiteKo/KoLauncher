//! 常驻实例索引、游戏管理区。所有入口按实例标识定位操作目标。
use super::*;
use crate::locale::tr;
mod gallery;
mod java_preview;
mod layout;
mod recent;

/// 只在展示时换算单位，运行中继续按秒累加。很短的游戏不会被四舍五入成从未运行。
fn time_label(seconds: u64, hours_only: bool) -> String {
    // 英文使用紧凑的时长单位，窄侧栏也能同时显示小时与分钟。
    if crate::locale::english() {
        if hours_only {
            return match seconds {
                0 => "0 h".to_owned(),
                1..36 => "< 0.01 h".to_owned(),
                _ => format!("{:.2} h", seconds as f64 / 3600.0),
            };
        }
        return match seconds / 60 {
            0 => format!("{seconds} s"),
            minutes @ 1..60 => format!("{minutes} min"),
            m if m.is_multiple_of(60) => format!("{} h", m / 60),
            m => format!("{} h {} min", m / 60, m % 60),
        };
    }
    if hours_only {
        return match seconds {
            0 => "0 小时".to_owned(),
            1..36 => "< 0.01 小时".to_owned(),
            _ => format!("{:.2} 小时", seconds as f64 / 3600.0),
        };
    }
    let minutes = seconds / 60;
    match minutes {
        0 => format!("{seconds} 秒"),
        1..60 => format!("{minutes} 分钟"),
        _ if minutes.is_multiple_of(60) => format!("{} 小时", minutes / 60),
        _ => format!("{} 小时 {} 分", minutes / 60, minutes % 60),
    }
}

/// 图标与时长共享一个提示，避免在每个实例名称后重复标注单位含义。
fn clock_label(ui: &Ui, area: Rect, id: &str, value: &str, tip: &str, color: Color32) {
    glyph(
        ui,
        "clock",
        centered(area.left_center() + vec2(9., 0.), 16.),
        color,
    );
    line(
        ui,
        rect(
            area.left() + 23.,
            area.top(),
            area.width() - 23.,
            area.height(),
        ),
        value,
        13.,
        false,
        color,
        Align::Min,
    );
    ui.interact(area, ui.id().with(("play-clock", id)), Sense::hover())
        .on_hover_text(tip);
}

pub(super) fn loader_title(value: &str) -> &str {
    match value {
        "fabric" => "Fabric",
        "forge" => "Forge",
        "quilt" => "Quilt",
        "neoforge" => "NeoForge",
        "liteloader" => "LiteLoader",
        "" => tr("原版"),
        _ => value,
    }
}

/// 实例列表每帧只读取这三个展示开关，避免为每一行复制完整命令、路径和环境变量。
struct TimeDisplay {
    show_time: bool,
    show_total: bool,
    hours_only: bool,
}

impl TimeDisplay {
    /// 只有一个实例时总时长就是该实例时长，参数栏和近七天统计共用同一可见性规则。
    fn visible(&self, count: usize) -> bool {
        self.show_time || (self.show_total && count == 1)
    }
}

impl Launcher {
    /// 添加实例的四个来源与项目详情共用固定图标栏，切换来源时正文原点保持不变。
    pub(super) fn compact_index(&self, page: Page, width: f32) -> bool {
        matches!(page, Page::Vanilla | Page::Packs(_))
            || (matches!(page, Page::Mods(_))
                && !theme::room_for_columns(&self.ctx, "mod-index", width, 952.))
    }

    /// 展示选项跟随最新设置。搜索没有匹配项时没有选中实例，汇总恢复使用全局偏好。
    fn time_display(&self, id: Option<&str>) -> TimeDisplay {
        let global = self.lib.global();
        let local = id.and_then(|id| self.lib.game_overrides(id));
        TimeDisplay {
            show_time: local.and_then(|v| v.show_time).unwrap_or(global.show_time),
            show_total: local
                .and_then(|v| v.show_total)
                .unwrap_or(global.show_total),
            hours_only: local
                .and_then(|v| v.hours_only)
                .unwrap_or(global.hours_only),
        }
    }

    /// 上次结算值与当前进程的单调计时合并，未开启记录时只显示已有历史。
    fn seconds(&self, id: &str) -> u64 {
        // 使用与退出结算相同的本局快照和暂停区间，避免暂停时仍累加、退出后数字又回退。
        let live = self
            .runs
            .get(id)
            .and_then(|play| {
                play.playtime
                    .seconds(play.started?.elapsed(), self.lib.activity().paused)
            })
            .unwrap_or_default();
        self.lib.play_seconds(id).saturating_add(live)
    }
}

/// 同一库的搜索、排序与滚动独立于在线版本目录。排序仅影响显示顺序。
#[derive(Default)]
pub(super) struct Sidebar {
    // 编辑框只保存暂未提交的新组名。选中已有分组或账号后立即落盘。
    pub(super) edit: Option<(Instance, bool, String)>,
    // 分组筛选仅作用于当前视图，不改变实例归属，收窄侧栏时仍可访问全库。
    pub(super) group: Option<String>,
    // 仅描述当前帧的筛选结果，不改变磁盘记录的实例。详情页据此避免操作隐藏目标。
    pub(super) filtered_out: bool,
    pub(super) match_count: usize,
    pub(super) updates: Option<super::pack_check::Check>,
    pub(super) reveal: bool,
    // 仅显式浏览实例时延后一次磁盘提交，界面与操作目标在点击当帧即更新。
    pub(super) pending_selection: Option<(String, Instant)>,
    // 框架的双击只比较时间，另外核对上次点击的行，避免跨控件连点误启动。
    pub(super) last_click: Option<(Id, f64)>,
    // 落位只保留实例标识和松手时的几何信息，不复制实例、图标或封面。
    pub(super) landing: Option<Landing>,
    // 自动风景只用于详情和设置，列表始终按紧凑图文行绘制。
    pub(super) scenes: gallery::Scenes,
    // 仅保留当前详情页的一份探测结果，不写回实例配置，也不阻塞每帧绘制。
    pub(super) java_preview: java_preview::Preview,
    // 最近世界只跟随当前实例，离开首页就释放后台任务和缩略图。
    pub(super) recent: recent::Shelf,
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Pin,
    Group,
    Bind,
    Desktop,
    Check,
    Select,
    Launch,
    Trial,
    // 仅切换休眠状态。需要唤醒后进入游戏时仍走 Launch。
    Hibernate,
    // 只由双击编辑触发，不放开休眠期间的普通设置入口。
    WakeAndEdit,
    Stop,
    Mods,
    Settings,
    Folder,
    Logs,
    Icon,
    ResetIcon,
    Rename,
    Repair,
    History,
    Export,
    Remove,
}

impl Action {
    /// 休眠时只保留选择、启动、唤醒和不改动游戏内容的库操作。
    /// 菜单和执行入口共用这份清单，避免 F2 等非菜单入口绕过限制。
    fn available_asleep(self) -> bool {
        matches!(
            self,
            Self::Select
                | Self::Launch
                | Self::Hibernate
                | Self::WakeAndEdit
                | Self::Pin
                | Self::Group
                | Self::Bind
                | Self::Desktop
        )
    }
}

/// 菜单栏、右键菜单和工具栏的更多菜单共用同一组动作及禁用规则。
#[derive(Clone, Copy, PartialEq)]
enum ShelfMenu {
    All,
    More,
    Instance,
    Manage,
    Files,
    Personalize,
    Maintenance,
}

// 图标、编辑标记和点击区域共用坐标。紧凑栏为下方版本号或名称缩写留出空间。
fn icon_rect(row: Rect, compact: bool) -> Rect {
    if compact {
        centered(row.center() - vec2(0., 7.), 30.)
    } else {
        centered(row.left_center() + vec2(26., 0.), 36.)
    }
}

// 排序使用含上下留白的整行高度。预览、滚动和落点均以同一个行距计算。
const INSTANCE_STEP: f32 = 60.;

/// 指针在列表上下内缘时持续滚动。进入边缘越深速度越快，触到首尾后停止请求帧。
fn scroll_while_dragging(
    ui: &Ui,
    list: Rect,
    viewport: Rect,
    pointer: Pos2,
    len: usize,
) {
    let band = (list.height() * 0.15).min(38.).max(1.);
    let distance = (pointer.y - list.top()).min(list.bottom() - pointer.y);
    if distance >= band {
        return;
    }
    let down = pointer.y >= list.center().y;
    let end = len as f32 * INSTANCE_STEP;
    let remaining = if down {
        end - viewport.bottom()
    } else {
        viewport.top()
    };
    if remaining < 0.5 {
        return;
    }
    // 以实际帧间隔推进，不叠加滚动动画。切到低帧率窗口时单次也不会越过整排。
    let dt = ui.input(|i| i.stable_dt).min(0.05);
    let speed = INSTANCE_STEP * 5. * (1. - distance / band).clamp(0., 1.);
    let offset = (dt * speed).min(remaining);
    ui.scroll_with_delta_animation(
        vec2(0., if down { -offset } else { offset }),
        style::ScrollAnimation::none(),
    );
    ui.ctx().request_repaint();
}

/// 同版本的图标栏只保留最具区分度的短名称。仅处理可见行，不为整库构造字符串。
fn compact_label<'a>(item: &'a Instance, instances: &[Instance]) -> std::borrow::Cow<'a, str> {
    use std::borrow::Cow;

    let name = item.label();
    // 同库可能有多个前缀相同的实例（如“星野探险 · 测试服”和“星野探险 · 生存服”）。
    // 找出最长公共前缀，在首个不同字符处截取，按字符计数避免切断 UTF-8 字节。
    let mut shared = None;
    for other in instances {
        if other.version != item.version || other.id == item.id {
            continue;
        }
        // 不同目录也可能完全同名，使用实例库原始序号，避免置顶、切换排序时跳号。
        if other.label() == name {
            let number = instances.iter().take_while(|v| v.id != item.id).count() + 1;
            let first = name.chars().take(1).collect::<String>();
            return Cow::Owned(format!("{first}·{number}"));
        }
        let prefix = name.chars()
            .zip(other.label().chars())
            .take_while(|(a, b)| a == b)
            .count();
        shared = Some(prefix.max(shared.unwrap_or(0)));
    }
    let Some(prefix) = shared else {
        return Cow::Borrowed(&item.version);
    };
    // 短名称整体显示。长名称优先保留三枚汉字或五个西文字符，完整信息仍由悬停展示。
    let tail = name.char_indices()
        .nth(prefix)
        .map(|(i, _)| name[i..].trim_start())
        .filter(|text| !text.is_empty())
        .unwrap_or(name);
    let limit = if tail.is_ascii() { 5 } else { 3 };
    let text = if name.chars().count() <= limit { name } else { tail };
    let end = text.char_indices().nth(limit).map_or(text.len(), |(i, _)| i);
    Cow::Borrowed(text[..end].trim_end())
}

// 独立拖放类型避免与文件导入或安装队列互相接收。
struct Drag {
    uuid: String,
    // 记录按下时的抓取点，越过拖动阈值后也保持鼠标在卡片内的原始位置。
    offset: Vec2,
    size: Vec2,
}

impl Drag {
    /// 拖动和松手共用窗口边缘限制，避免在边缘放手时预览跳回未裁剪的位置。
    fn card(&self, bounds: Rect, pointer: Pos2) -> Rect {
        let size = self.size.min(bounds.size());
        let origin = (pointer - self.offset).clamp(bounds.min, bounds.max - size);
        Rect::from_min_size(origin, size)
    }
}

pub(super) struct Landing {
    uuid: String,
    from: Rect,
    start: f64,
}

impl Landing {
    /// 用绝对时间计算位置，帧率较低时也能按时抵达，后半段逐渐减速。
    fn progress(&self, now: f64) -> f32 {
        let t = ((now - self.start) / 0.18).clamp(0., 1.) as f32;
        1. - (1. - t).powi(3)
    }
}

/// 用固定的列表坐标判断落点，绝不依据正在移动的行反推位置。
/// 邻居的绘制和松手提交共用同一份结果，拖动过程中不写入实例库。
#[derive(Clone, Copy)]
struct Reorder {
    source: usize,
    gap: usize,
    anchor: usize,
    after: bool,
}

impl Reorder {
    fn new(source: usize, pointer_y: f32, items: &[&Instance], lib: &Library) -> Self {
        // 鼠标指向的原始行槽决定目标，列表尾部空白也能放到末尾。
        let position = pointer_y / INSTANCE_STEP;
        let anchor = (position.floor() as usize).min(items.len() - 1);
        let here = lib.placement(items[source]);
        let there = lib.placement(items[anchor]);
        let cross_group = here.pinned != there.pinned || here.group != there.group;
        // 跨组时保留目标行上下半区的区别，允许直接插入新分组之首或之尾。
        let after = if cross_group {
            position >= anchor as f32 + 0.5
        } else {
            anchor > source
        };
        let gap = anchor + usize::from(after) - usize::from(anchor > source);
        Self {
            source,
            gap,
            anchor,
            after,
        }
    }

    fn slot(self, n: usize) -> usize {
        // 从列表中抽出源卡，只有它与目标空位之间的邻居需要让出一格。
        if n == self.source {
            self.gap
        } else if self.source < n && n <= self.gap {
            n - 1
        } else if self.gap <= n && n < self.source {
            n + 1
        } else {
            n
        }
    }
}

impl Launcher {
    /// 从筛选占位返回当前实例。撤销条件、复位选中状态和滚动定位必须发生在同一帧。
    pub(super) fn clear_instance_filters(&mut self) {
        self.filter.clear();
        self.sidebar.group = None;
        self.sidebar.filtered_out = false;
        self.sidebar.reveal = true;
        self.sidebar.last_click = None;
        self.ctx.request_repaint();
    }

    /// 从窄栏选择或主动跟随新实例时，保留仍能显示目标的条件，避免用户丢失当前分组。
    pub(super) fn reveal_instance(&mut self, id: &str) {
        let Some(item) = self.lib.instance(id) else { return };
        if self.sidebar.group.as_ref().is_some_and(|group| group != &self.lib.placement(item).group) {
            self.sidebar.group = None;
        }
        if !self.matches_search(item, &self.filter.trim().to_lowercase()) {
            self.filter.clear();
        }
        // 不沿用旧筛选下的不可见状态；新目标的详情在同一帧即可显示。
        self.sidebar.filtered_out = false;
    }

    // 键盘动作只属于最前面的界面，避免弹窗回车触发后台启动。
    pub(super) fn library_keys(&self, ui: &Ui) -> bool {
        !ui.ctx().wants_keyboard_input() && self.library_in_front(ui)
    }

    /// 键盘焦点在实例行时，允许列表处理上下方向键；弹窗和搜索框仍然独占输入。
    fn library_in_front(&self, ui: &Ui) -> bool {
        accepts_shortcuts(ui)
            && ui.is_enabled()
            // 命令面板先接收打开指令、后绘制；同一帧的回车不能穿透到存档或启动键。
            && self.palette.is_none()
            && self.rename.is_none()
            && self.trial.is_none()
            && self.export.is_none()
            && self.history.is_none()
            && self.upgrade.is_none()
            && !self.running_open
            && self.diagnoses.is_empty()
            && self.remove.is_none()
            // 休眠确认框可能还未在本帧绘制，提前拦住后台的回车、F2 和方向键。
            && self.sleep_request.is_none()
            && self.sidebar.edit.is_none()
            && self.sidebar.updates.is_none()
            && self.preview.is_none()
            && self.before_download.is_none()
            && self.warnings.is_empty()
            && self.manual.is_empty()
    }

    /// 双击先按偏好决定是否编辑，休眠状态只决定打开设置前是否需要恢复游戏目录。
    fn double_click_action(&self, item: &Instance) -> Action {
        if !self.lib.behavior().double_click_edit {
            Action::Launch
        } else if item.sleeping() {
            Action::WakeAndEdit
        } else {
            Action::Settings
        }
    }

    fn allowed(&self, item: &Instance, action: Action) -> bool {
        if item.sleeping() && !action.available_asleep() {
            return false;
        }
        match action {
            // 是否占用以及能否单独唤醒都由任务层决定，与自动唤醒启动分别判断。
            Action::Hibernate => self.can_hibernate(item),
            Action::WakeAndEdit => item.sleeping() && self.can_hibernate(item),
            Action::Launch => self.can_launch(item) || self.runs.contains_key(&item.id),
            Action::Trial => self.can_launch(item) && self.login.is_none(),
            Action::Stop => self.runs.get(&item.id).and_then(Play::stop_label).is_some(),
            Action::Mods => self.target_access(&item.id).can_add() && !self.history_busy(&item.id),
            Action::Settings | Action::Folder => !self.history_busy(&item.id),
            Action::Icon | Action::ResetIcon => !self.covers.busy() && !self.history_busy(&item.id),
            Action::Repair => self.can_repair(item),
            Action::Export => self.can_export(item),
            Action::History => self.transfer.is_none() && self.can_move_instance(item),
            Action::Check => self.transfer.is_none() && self.can_move_instance(item),
            Action::Remove | Action::Rename => self.can_move_instance(item),
            _ => true,
        }
    }

    // 右键、快捷键和详情区共用同一组前置条件，始终以触发操作的实例为目标。
    fn perform(&mut self, item: &Instance, action: Action) {
        if !self.allowed(item, action) {
            return;
        }
        // 图标操作始终绑定被点击的行，不切换实例，也不打断正在浏览的目录。
        if !matches!(action, Action::Icon | Action::ResetIcon) {
            self.leave_transfer();
        }
        // 目录、日志和设置都可以在当前页面打开，避免意外清掉正在浏览的模组详情。
        let change = self.current != item.id;
        if matches!(
            action,
            Action::Select | Action::Launch | Action::Trial | Action::Mods | Action::Rename | Action::Remove
        ) && change
        {
            if action == Action::Select && self.page == Page::Library {
                // 方向键连按与鼠标连点只保存最后一次选择，转场结束后再同步磁盘。
                self.current.clone_from(&item.id);
                self.sidebar.pending_selection = Some((
                    item.id.clone(),
                    Instant::now() + Duration::from_millis(300),
                ));
                self.ctx.request_repaint();
            } else {
                self.select_instance(&item.id);
            }
        }
        match action {
            Action::Icon | Action::ResetIcon => {
                self.covers.change_icon(&self.ctx, item, action == Action::ResetIcon);
            }
            Action::Group | Action::Bind => {
                self.sidebar.edit = Some((item.clone(), action == Action::Bind, String::new()))
            }
            Action::Pin => {
                let result = self.lib.place(item, |p| {
                    p.pinned = !p.pinned;
                    p.rank = None;
                });
                self.report(result);
                self.sidebar.reveal = true;
            }
            Action::Trial => self.open_trial(item.clone(), false),
            Action::Desktop => {
                let result = crate::shortcut::create(item);
                if self.report(result).is_some() {
                    // 创建结果与进行中的下载独立显示，不等待底栏空闲。
                    self.alert(
                        Alert::Success,
                        tr("已创建桌面快捷方式"),
                        Duration::from_secs(3),
                    );
                }
            }
            Action::Check => self.check_pack(item),
            // 右键可能操作未选中的行。直接交给业务层确认，不切换当前实例或追加启动。
            Action::Hibernate => self.request_hibernation(item),
            // 复用唤醒的文件互斥与失败处理，不经过启动所需的账号检查。
            Action::WakeAndEdit => {
                let result = self.start_hibernation(item.clone(), tasks::AfterWake::Settings);
                self.report(result);
            }
            // 从模组页点选休眠实例时回到首页，不能借自动跟随选择的路径打开模组。
            Action::Select
                if matches!(self.page, Page::Mods(_))
                    && change
                    && self.allowed(item, Action::Mods) =>
            {
                self.open_mods(item)
            }
            Action::Select => self.switch(Page::Library),
            // 只有明确点击停止才会关闭游戏。双击行或按 Enter 仍然打开当前运行的日志。
            Action::Stop => {
                if let Some(play) = self.runs.get_mut(&item.id) {
                    play.request_stop();
                }
            }
            Action::Launch if self.runs.contains_key(&item.id) => self.open_console(&item.id),
            Action::Launch => {
                self.switch(Page::Library);
                let result = self.start_play(item.clone());
                self.report(result);
            }
            Action::Mods if self.mods.as_ref().is_some_and(|work| work.id == item.id) => {
                self.switch(Page::Mods(None))
            }
            Action::Mods => self.open_mods(item),
            Action::Settings => self.open_settings(&item.id, None),
            Action::Folder => self.folder(&item.game_dir()),
            Action::Logs => self.open_console(&item.id),
            Action::Rename => {
                self.switch(Page::Library);
                self.rename = Some(dialogs::Rename {
                    item: item.clone(),
                    name: item.name.clone(),
                    focus: true,
                    folder: self.lib.behavior().rename != library::preferences::RenameMode::Display,
                });
            }
            Action::Repair => self.download(GameRequest::Repair(item.clone())),
            Action::History => self.open_history(item),
            Action::Export => {
                self.export = Some(export::Draft::new(item, &self.ctx, &self.lib.root))
            }
            Action::Remove => {
                self.switch(Page::Library);
                self.remove = Some(instances::Removal::new(item.clone()));
            }
        }
        self.ctx.request_repaint();
    }

    // 子菜单沿用操作行的图标、文字基线和悬停动画，展开方向交给 egui 按可用空间决定。
    fn shelf_submenu(
        &self,
        ui: &mut Ui,
        item: &Instance,
        menu: ShelfMenu,
        icon: &str,
        title: &str,
    ) -> Option<Action> {
        let (area, response) = ui.allocate_exact_size(vec2(ui.available_width(), 31.), Sense::click());
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        let child = egui::containers::menu::SubMenu::new()
            .show(ui, &response, |ui| self.instance_menu(ui, item, menu));
        // 指针进入下一级后保持父菜单高亮，标出返回路径。
        let active = child.is_some() || response.hovered() || response.has_focus();
        row_highlight(ui, response.id, area, active, HOVER);
        glyph(ui, icon, centered(area.left_center() + vec2(16., 0.), 16.), TEXT);
        line(
            ui,
            rect(area.left() + 34., area.top(), area.width() - 60., 31.),
            title,
            14.,
            false,
            TEXT,
            Align::Min,
        );
        glyph(ui, "forward", centered(area.right_center() - vec2(14., 0.), 14.), MUTED);
        child.and_then(|r| r.inner)
    }

    // 常用动作排在上半部，回收实例放在单独的危险操作区，仍需原有二次确认。
    fn instance_menu(&self, ui: &mut Ui, item: &Instance, menu: ShelfMenu) -> Option<Action> {
        ui.set_width(218.);
        ui.spacing_mut().item_spacing.y = 2.;
        // 休眠与普通实例共用菜单顺序，明确区分启动和仅恢复文件两个操作。
        let sleeping = item.sleeping();
        let launch = if sleeping {
            tr("唤醒并启动")
        } else {
            tr("启动游戏")
        };
        let hibernate = if sleeping {
            (Action::Hibernate, "sunrise", tr("仅唤醒"))
        } else {
            (Action::Hibernate, "moon", tr("休眠实例"))
        };
        let mut result = None;
        for (op, key, name) in [
            (Action::Launch, "play", launch),
            (Action::Trial, "java", super::trial::title()),
            hibernate,
            (Action::Mods, "mods", tr("模组管理")),
            (Action::Settings, "settings", tr("实例设置")),
            (Action::Logs, "terminal", tr("实时日志")),
            (Action::Folder, "folder", tr("打开游戏目录")),
            (Action::Rename, "edit", tr("重命名")),
            (Action::Icon, "photo", tr("更换实例图标")),
            (Action::ResetIcon, "reset", tr("恢复默认图标")),
            (
                Action::Pin,
                "pushpin",
                if self.lib.placement(item).pinned {
                    tr("取消置顶")
                } else {
                    tr("置顶实例")
                },
            ),
            (Action::Group, "folderAdd", tr("移到分组")),
            (Action::Bind, "user", tr("绑定账号")),
            (Action::Desktop, "screen", tr("创建桌面快捷方式")),
            (Action::Check, "update", tr("检查整合包更新")),
            (Action::Repair, "repair", tr("校验并修复")),
            (Action::History, "history", tr("实例历史")),
            (Action::Export, "upload", tr("导出整合包")),
            (Action::Remove, "trash", tr("删除实例")),
        ] {
            // 普通实例仍将个性化和维护分组，休眠与启动一样在首层直达。
            let quick = matches!(
                op,
                Action::Launch | Action::Mods | Action::Settings | Action::Logs | Action::Folder
            );
            let personalize = matches!(
                op,
                Action::Icon | Action::ResetIcon | Action::Group | Action::Bind | Action::Desktop
            );
            let maintain = matches!(
                op,
                Action::Trial | Action::Check | Action::Repair | Action::History | Action::Export
            );
            let visible = match menu {
                // 休眠后把剩余操作平铺到首层，避免空子菜单。“更多”旁已有启动按钮。
                ShelfMenu::All | ShelfMenu::More | ShelfMenu::Instance if sleeping => {
                    op.available_asleep() && !(menu == ShelfMenu::More && op == Action::Launch)
                }
                ShelfMenu::All | ShelfMenu::More => {
                    (menu == ShelfMenu::All && quick)
                        || matches!(
                            op,
                            Action::Hibernate | Action::Rename | Action::Pin | Action::Remove
                        )
                }
                ShelfMenu::Personalize => personalize,
                ShelfMenu::Maintenance => maintain,
                // 菜单栏本身已经分组，保留原有直达路径。
                ShelfMenu::Instance => {
                    personalize
                        || matches!(
                            op,
                            Action::Launch
                                | Action::Trial
                                | Action::Hibernate
                                | Action::Settings
                                | Action::Rename
                                | Action::Pin
                                | Action::Remove
                        )
                }
                ShelfMenu::Manage => matches!(
                    op,
                    Action::Mods | Action::Check | Action::Repair | Action::History
                ),
                ShelfMenu::Files => matches!(op, Action::Logs | Action::Folder | Action::Export),
            };
            if !visible {
                continue;
            }
            // 仅在显示图标菜单时查询自定义图片状态，默认图标不提供还原操作。
            if op == Action::ResetIcon && !super::cover::custom_icon(ui.ctx(), item) {
                continue;
            }
            if op == Action::Remove && matches!(menu, ShelfMenu::All | ShelfMenu::More) {
                for (group, glyph, title) in [
                    (ShelfMenu::Personalize, "photo", tr("个性化")),
                    (ShelfMenu::Maintenance, "repair", tr("实例管理")),
                ] {
                    if let Some(action) = self.shelf_submenu(ui, item, group, glyph, title) {
                        ui.close();
                        return Some(action);
                    }
                }
            }
            if op == Action::Remove
                || (menu == ShelfMenu::All && op == Action::Rename)
                || (sleeping && op == Action::Pin)
            {
                ui.separator();
            }
            // 用停止替换运行实例的启动项，仍保留下方独立的日志入口。
            let (op, key, name) = if op == Action::Launch
                && let Some(play) = self.runs.get(&item.id)
            {
                let Some(label) = play.stop_label() else {
                    continue;
                };
                (Action::Stop, "stop", label)
            } else {
                (op, key, name)
            };
            let allowed = self.allowed(item, op);
            let (area, r) = ui.allocate_exact_size(
                vec2(ui.available_width(), 31.),
                if allowed {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            let focus = allowed && (r.hovered() || r.has_focus());
            let danger = matches!(op, Action::Remove | Action::Stop);
            row_highlight(
                ui,
                r.id,
                area,
                focus,
                if danger {
                    ERROR.gamma_multiply(0.13)
                } else {
                    HOVER
                },
            );
            let color = if !allowed {
                MUTED.gamma_multiply(0.6)
            } else if danger {
                ERROR
            } else {
                TEXT
            };
            glyph(
                ui,
                key,
                centered(area.left_center() + vec2(16., 0.), 16.),
                color,
            );
            line(
                ui,
                rect(area.left() + 34., area.top(), area.width() - 38., 31.),
                name,
                14.,
                false,
                color,
                Align::Min,
            );
            if op == Action::Rename {
                line(ui, area.shrink(9.), "F2", 12., false, MUTED, Align::Max);
            }
            // 右键菜单只介绍导出范围，格式和分享注意事项集中到下一步。
            let r = if allowed && op == Action::Export {
                r.on_hover_text(tr("自选文件和文件夹，存档与设置默认不勾选。"))
            } else {
                r
            };
            if !allowed {
                r.on_hover_text(tr("实例或相关任务正在使用中"));
            } else if r.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                result = Some(op);
                ui.close();
            }
        }
        result
    }

    /// 空库的 F5 和索引刷新共用同一条路径，识别到第一个目录时即恢复侧栏和封面。
    fn refresh_instances(&mut self, ctx: &Context) {
        let result = self.lib.scan();
        if self.report(result).is_some() {
            self.instances_changed();
            self.covers.refresh();
            super::cover::refresh_previews(ctx);
            self.sidebar.reveal = true;
        }
    }

    /// 常驻索引与右侧工作区在同一帧完成选择，切换后所有动作立即引用新目标。
    pub(super) fn library_layout(&mut self, ui: &mut Ui, area: Rect) -> (Rect, f32) {
        if self.library_keys(ui) && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::N)) {
            self.switch(Page::Vanilla);
        }
        // 只有真正空库的首页让出整条索引，搜索零结果仍要保留原输入框、分组和清空动作。
        if self.page == Page::Library && self.lib.instances.is_empty() {
            if self.library_keys(ui) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)) {
                self.refresh_instances(ui.ctx());
            }
            if self.lib.instances.is_empty() {
                self.sidebar.filtered_out = false;
                self.sidebar.match_count = 0;
                self.sidebar.group = None;
                self.sidebar.last_click = None;
                return (area, area.left());
            }
        }
        // 浏览详情时把实例名称占用的空间交给正文。返回目录后沿用原筛选和选中项。
        let compact = self.compact_index(self.page, area.width());
        let width = if area.width() < 952. {
            // 放大界面后依然保留搜索与分组，优先让出正文的操作空间。
            (218. - (790. - area.width()) * 0.21).clamp(185., 218.)
        } else {
            // 全屏时给长实例名多留几列字符。超过常规窗口后侧栏只吸收新增宽度的一小部分。
            let limit = (306. + (area.width() - 1248.).max(0.) * 0.05).min(348.);
            (area.width() * 0.245).min(area.width() - 730.).min(limit)
        };
        // 动画边界独立于目标排版，收起时图标立刻可用，展开时按边界逐步露出完整名称。
        let wide = rect(area.left(), area.top() + 52., width, area.height() - 52.);
        let visible = liquid::rail(ui, "library-rail", wide, compact);
        let side = if compact {
            wide.with_max_x(wide.left() + 60.)
        } else {
            wide
        };
        ui.painter().rect_filled(visible, 0, SURFACE);
        ui.painter().vline(
            visible.right() - 0.5,
            visible.y_range(),
            Stroke::new(1.0_f32, DIVIDER),
        );
        let mut pane = ui.new_child(UiBuilder::new().id_salt("instance-sidebar").max_rect(side));
        pane.shrink_clip_rect(side.intersect(visible));
        self.instance_index(&mut pane, side, compact);
        (area.with_min_x(side.right()), visible.right())
    }

    /// 列表和拖动预览共用图标、分组、版本及长名称截断规则，返回值表示是否需要完整名称提示。
    fn paint_instance_row(
        &self,
        ui: &Ui,
        row: Rect,
        item: &Instance,
        compact: bool,
        selected: bool,
        active: bool,
    ) -> bool {
        let placement = self.lib.placement(item);
        let icon = icon_rect(row, compact);
        // 自定义图片与项目图标共用侧栏纹理。无可用图片时用加载器标志保证每行都可辨认。
        // 虚拟列表保留的屏幕外行只参与布局，不为不可见图标发起请求。
        if ui.is_rect_visible(icon)
            && let Some(texture) = super::cover::instance_icon(ui, &self.lib, item)
        {
            Image::new((texture.id(), texture.size_vec2()))
                .fit_to_exact_size(icon.size())
                .corner_radius(CORNER_RADIUS)
                .paint_at(ui, icon);
        } else {
            glyph(
                ui,
                match item.loader.as_str() {
                    "forge" => "loader-forge",
                    "liteloader" => "mods",
                    "neoforge" => "loader-neoforge",
                    "quilt" => "loader-quilt",
                    "fabric" => "loader-fabric",
                    _ => "release",
                },
                icon,
                TEXT,
            );
        }
        if placement.pinned {
            // 将置顶标记向图标内收，避免碰到右边的名称或窄栏边缘。
            let spot = centered(icon.right_top() + vec2(-3., 3.), 14.);
            ui.painter().circle_filled(spot.center(), 8., SURFACE);
            glyph(ui, "pushpin", spot, MINT);
        }
        // 右上角留给置顶标记，月亮占用休眠时闲置的编辑角标位置。
        // 窄栏将月亮上移，给下方的版本号留出空隙。拖动预览也复用相同位置。
        if item.sleeping() {
            let (offset, side) = if compact {
                (vec2(4., 8.5), 16.)
            } else {
                (vec2(5., 4.), 19.)
            };
            gallery::sleep_moon(ui, icon.right_bottom() - offset, side);
        }
        if compact {
            // 版本唯一时仍显示版本，有冲突时改用可区分的实例简称。
            let caption = compact_label(item, &self.lib.instances);
            line(
                ui,
                rect(row.left(), row.bottom() - 19., row.width(), 17.),
                &caption,
                12.,
                false,
                if selected { MINT } else { MUTED },
                Align::Center,
            );
            true
        } else {
            let left = row.left() + 51.;
            let width = row.right() - left - 24.;
            // 同前缀的测试服、生存服常靠最后几字区分。保留两端，版本被截断时移到第二行。
            let name = item.label();
            let short_default = width < 122. && name.strip_prefix("Minecraft ") == Some(item.version.as_str());
            let clipped = middle_line(
                ui,
                rect(left, row.top() + 7., width, 21.),
                if short_default { "Minecraft" } else { name },
                14.,
                selected,
                if selected { MINT } else { TEXT },
            );
            let label = if item.extra_lite.is_some() {
                "Forge + LiteLoader"
            } else {
                loader_title(&item.loader)
            };
            let details = if !clipped && !short_default && name.contains(&item.version) {
                label.to_owned()
            } else {
                format!("{}  ·  {}", item.version, label)
            };
            let details = if placement.group.is_empty() || self.sidebar.group.is_some() {
                details
            } else {
                format!("{}  ·  {}", placement.group, details)
            };
            line(
                ui,
                rect(left, row.top() + 28., width, 20.),
                &details,
                12.,
                false,
                MUTED,
                Align::Min,
            );
            if active {
                // 保留原来的单点状态位置，区分游戏已启动与其他占用。
                let live = self.runs.get(&item.id)
                    .is_some_and(|play| play.started.is_some() && !play.finishing());
                ui.painter().circle_filled(row.right_center() - vec2(14., 0.), 3.5,
                    if live { MINT } else { AMBER });
            } else if selected {
                glyph(
                    ui,
                    "forward",
                    centered(row.right_center() - vec2(14., 0.), 14.),
                    MINT,
                );
            }
            clipped || short_default
        }
    }

    /// 拖动与落位共用同一张卡片，松手后沿两个轴靠近空位，同时恢复列表的颜色和透明度。
    fn drag_preview(&self, ui: &mut Ui, item: &Instance, card: Rect, progress: f32) {
        // 使用不可交互的提示层，解除滚动区的裁剪，跨过侧栏边界时也能显示完整预览。
        let layer = LayerId::new(Order::Tooltip, ui.id().with("instance-drag-preview"));
        let mut preview = ui.new_child(UiBuilder::new().layer_id(layer).max_rect(card));
        preview.set_clip_rect(ui.ctx().content_rect());
        // 仅淡化跟随鼠标的整张卡片，图标、文字和背景一起透出下方实例。
        // 列表中的目标空位独立绘制，不受预览透明度影响。
        preview.multiply_opacity(0.60 + 0.40 * progress);
        let selected = item.id == self.current;
        let destination = if selected {
            SELECTED
        } else {
            Color32::TRANSPARENT
        };

        // 阴影也会覆盖卡片内部，减弱它以免叠加后遮暗目标行。
        let shadow = epaint::Shadow {
            offset: [0, 3],
            blur: 12,
            spread: 0,
            color: Color32::from_black_alpha(42).gamma_multiply(1. - progress),
        };
        preview.painter().add(shadow.as_shape(card, CORNER_RADIUS));
        preview.painter().rect(
            card,
            CORNER_RADIUS,
            liquid::mix(PANEL, destination, progress),
            Stroke::new(1_f32, OUTLINE.gamma_multiply(1. - progress)),
            StrokeKind::Inside,
        );
        self.paint_instance_row(
            &preview,
            card,
            item,
            false,
            selected && progress > 0.45,
            self.in_use(&item.id),
        );
    }

    /// 宽栏筛选和窄栏切回实例库时使用完全一致的匹配规则。
    fn matches_search(&self, item: &Instance, needle: &str) -> bool {
        needle.is_empty()
            || item.label().to_lowercase().contains(needle)
            || self.lib.placement(item).group.to_lowercase().contains(needle)
            || item.version.to_lowercase().contains(needle)
            || loader_title(&item.loader).to_lowercase().contains(needle)
            || item.loader_version.to_lowercase().contains(needle)
    }

    fn instance_index(&mut self, ui: &mut Ui, side: Rect, compact: bool) {
        let (x, y, w) = (side.left() + 14., side.top() + 13., side.width() - 28.);
        let library = self.page == Page::Library;
        let keys = library && self.library_keys(ui);
        // 窄窗缩小标题栏图标的横向间隔，仍给排序和刷新留出独立命中区域。
        let tool = if w < 178. { 26. } else { 30. };
        let (list, submit, groups) = if compact {
            (side.shrink2(vec2(6., 10.)), false, false)
        } else {
            // 分组标题直接展开选择器，切换后继续使用同一套搜索、快捷键和排序。
            let mut counts = std::collections::BTreeMap::new();
            for item in &self.lib.instances {
                *counts
                    .entry(self.lib.placement(item).group.as_str())
                    .or_insert(0usize) += 1;
            }
            if self
                .sidebar
                .group
                .as_deref()
                .is_some_and(|g| !counts.contains_key(g))
            {
                self.sidebar.group = None;
            }
            let groups = counts.keys().any(|g| !g.is_empty());
            let group_name = |g: &str| {
                if g.is_empty() {
                    tr("未分组").to_owned()
                } else {
                    g.to_owned()
                }
            };
            let caption = self.sidebar.group.as_deref().map_or_else(
                || format!("{}   {}", tr("我的实例"), self.lib.instances.len()),
                |g| format!("{}   {}", group_name(g), counts[g]),
            );
            if groups {
                let zone = rect(x, y, w - 2. * tool - 6., 30.);
                let pick = hit(ui, zone, "choose-group", &caption);
                glyph(
                    ui,
                    "down",
                    centered(zone.right_center() - vec2(9., 0.), 15.),
                    if self.sidebar.group.is_some() {
                        MINT
                    } else {
                        MUTED
                    },
                );
                Popup::menu(&pick).show(|ui| {
                    ui.set_width(198.);
                    ScrollArea::vertical().max_height(240.).show(ui, |ui| {
                        if ui
                            .selectable_label(self.sidebar.group.is_none(), tr("我的实例"))
                            .clicked()
                        {
                            self.sidebar.group = None;
                            self.sidebar.reveal = true;
                            ui.close();
                        }
                        for (&group, count) in &counts {
                            let label = format!("{}   {}", group_name(group), count);
                            if ui
                                .add(
                                    Button::selectable(
                                        self.sidebar.group.as_deref() == Some(group),
                                        &label,
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(label)
                                .clicked()
                            {
                                self.sidebar.group = Some(group.to_owned());
                                self.sidebar.reveal = true;
                                ui.close();
                            }
                        }
                    });
                });
            }
            let sort = btn(
                ui,
                rect(x + w - 2. * tool - 2., y, tool, 30.),
                "sort",
                "",
                tr("排序"),
                Tone::Tab,
            );
            Popup::menu(&sort).show(|ui| {
                ui.set_min_width(125.);
                for (n, title) in [
                    tr("拖动排序"),
                    tr("名称"),
                    tr("游戏时长"),
                    tr("运行中优先"),
                    tr("最近游玩"),
                ]
                .into_iter()
                .enumerate()
                {
                    if ui
                        .selectable_label(self.lib.shelf_sort() == n, title)
                        .clicked()
                    {
                        let result = self.lib.set_sort(n);
                        self.report(result);
                        self.sidebar.reveal = true;
                        ui.close();
                    }
                }
            });
            if btn(
                ui,
                rect(x + w - tool, y, tool, 30.),
                "refresh",
                "",
                tr("刷新实例  F5"),
                Tone::Tab,
            )
            .clicked()
                || (keys && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)))
            {
                self.refresh_instances(ui.ctx());
            }
            // 英文和最小窗口的字号下限都会改变提示长度，按输入框真正的文字空间选用短提示。
            let hint = tr("搜索实例、版本");
            let hint_width = ui
                .painter()
                .layout_no_wrap(hint.into(), face(14., false), MUTED)
                .size()
                .x;
            let edit = search_field(
                ui,
                rect(x, y + 39., w, 34.),
                "library-search",
                &mut self.filter,
                if hint_width + 72. > w {
                    tr("搜索")
                } else {
                    hint
                },
                library,
            );
            if edit.changed() {
                self.sidebar.reveal = true;
                // 搜索结果换行后不再把上一次点选计入当前行的双击。
                self.sidebar.last_click = None;
            }
            let submit = edit.lost_focus()
                && accepts_shortcuts(ui)
                && ui.input(|i| i.key_pressed(Key::Enter));
            let display = self.time_display(Some(&self.current));
            // 只有产生游玩记录时才占用列表底部的空间，避免新实例库重复显示零秒。
            let total = if display.show_total && self.lib.instances.len() > 1 {
                self.lib.instances.iter().fold(0_u64, |n, v| n.saturating_add(self.seconds(&v.id)))
            } else {
                0
            };
            let footer = if total > 0 { 48. } else { 10. };
            let list = Rect::from_min_max(
                pos2(x - 4., y + 85.),
                pos2(x + w + 4., side.bottom() - footer),
            );
            if total > 0 {
                ui.painter()
                    .hline(x..=x + w, list.bottom() + 2., Stroke::new(1.0_f32, DIVIDER));
                clock_label(
                    ui,
                    rect(x + 4., list.bottom() + 3., w - 8., 43.),
                    "",
                    &format!("{}   {}", tr("总时长"), time_label(total, display.hours_only)),
                    tr("所有实例的游戏总时长"),
                    MUTED,
                );
            }
            (list, submit, groups)
        };
        // 筛选只改变可见行。真正选中或双击后才切换实例，不让搜索隐式改动启动目标。
        let needle = if compact {
            String::new()
        } else {
            self.filter.trim().to_lowercase()
        };
        // 先应用分组，再统计当前组内的匹配数。一次遍历即可同时得到分子和分母。
        self.sidebar.scenes.sync(&self.lib);
        let mut eligible = 0;
        let mut items: Vec<_> = self
            .lib
            .instances
            .iter()
            .filter(|v| {
                if !compact && self.sidebar.group.as_ref()
                    .is_some_and(|group| group != &self.lib.placement(v).group)
                {
                    return false;
                }
                eligible += 1;
                self.matches_search(v, &needle)
            })
            .collect();
        if !compact {
            // 搜索框处理完当前按键后再绘制标题，避免匹配数滞后一帧。先给数量留位，
            // 长组名只在剩余空间内截断，右侧箭头、排序和刷新按钮的位置保持固定。
            let title = match self.sidebar.group.as_deref() {
                None => tr("我的实例"),
                Some("") => tr("未分组"),
                Some(group) => group,
            };
            let count = if needle.is_empty() {
                eligible.to_string()
            } else {
                format!("{}/{eligible}", items.len())
            };
            let max = w - 2. * tool - if groups { 28. } else { 9. };
            let gap = if w < 178. { 4. } else { 7. };
            let count_width = ui.painter().layout_no_wrap(count.clone(), face(12., false), MUTED)
                .size().x.ceil().min(max);
            let title_size = if w < 178. { 14. } else { 15. };
            let available = max - count_width - gap;
            // 搜索时分数和大库数量需要更多空间。默认组可简写，用户的分组名称始终保留原文。
            let title = if self.sidebar.group.is_none()
                && ui.painter().layout_no_wrap(title.to_owned(), face(title_size, true), TEXT)
                    .size().x.ceil() > available
            {
                tr("全部")
            } else {
                title
            };
            let span = line(
                ui,
                rect(x + 2., y, available, 30.),
                title,
                title_size,
                true,
                TEXT,
                Align::Min,
            );
            line(
                ui,
                rect(x + 2. + (span + gap).min(max - count_width), y, count_width, 30.),
                &count,
                12.,
                false,
                if needle.is_empty() { MUTED } else { MINT },
                Align::Min,
            );
        }
        match self.lib.shelf_sort() {
            1 => items.sort_by_cached_key(|v| v.label().to_lowercase()),
            2 => items.sort_by_cached_key(|v| std::cmp::Reverse(self.seconds(&v.id))),
            3 => items.sort_by_key(|v| !self.in_use(&v.id)),
            4 => items.sort_by_key(|v| std::cmp::Reverse(self.lib.placement(v).played)),
            _ => items.sort_by_key(|v| self.lib.placement(v).rank.unwrap_or(usize::MAX)),
        }
        // 稳定分区保留组内排序；最近游玩及运行中优先按全库展示，置顶始终优先。
        items.sort_by_key(|v| {
            let p = self.lib.placement(v);
            (
                !p.pinned,
                if matches!(self.lib.shelf_sort(), 3 | 4) {
                    ""
                } else {
                    p.group.as_str()
                },
            )
        });
        // 先更新被筛掉的状态，再处理零结果。空库仍由首页提供新建入口。
        let index = items.iter().position(|v| v.id == self.current);
        self.sidebar.match_count = items.len();
        self.sidebar.filtered_out = !compact && !self.lib.instances.is_empty() && index.is_none();
        if items.is_empty() {
            // 左侧已显示匹配数，空结果说明只在主区出现一次。切勿对隐藏的旧目标响应回车。
            self.sidebar.last_click = None;
            return;
        }
        let mut chosen = None;
        if submit {
            // 输入框回车仅确认选择；若当前项仍可见，保持详情和选中行一致。
            chosen = Some((index.unwrap_or(0), Action::Select));
        }
        // Tab 聚焦到另一行后，方向键从该行继续移动，回车先确认选择。
        let shelf_id = ui.id();
        let row_id = |item: &Instance| shelf_id.with(("instance", &item.uuid));
        let focus = ui.memory(|m| m.focused()).and_then(|id| {
            items.iter().position(|item| row_id(item) == id)
        });
        let card_keys = library && focus.is_some() && self.library_in_front(ui);
        if (keys || card_keys) && !submit {
            let origin = focus.or(index);
            let delta = ui.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::ArrowDown) as i32
                    - i.consume_key(Modifiers::NONE, Key::ArrowUp) as i32
            });
            if delta != 0 {
                let next = origin.map_or(0, |n| {
                    n.saturating_add_signed(delta as isize).min(items.len() - 1)
                });
                // 方向键只在目标即将越过可视边缘时滚动，焦点同步到目标行。
                ui.memory_mut(|m| {
                    m.move_focus(FocusDirection::None);
                    if focus.is_some() {
                        m.request_focus(row_id(items[next]));
                    }
                });
                chosen = Some((next, Action::Select));
            } else if let Some(n) = origin {
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F2)) {
                    chosen = Some((n, Action::Rename));
                } else if ui.input(|i| i.events.iter().any(|e| matches!(e,
                    Event::Key { key: Key::Enter, pressed: true, repeat: false, .. }
                ))) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    // 长按搜索确认键产生的重复按键不能继续触发启动。
                    chosen = Some((n, if index == Some(n) { Action::Launch } else { Action::Select }));
                }
            } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                chosen = Some((0, Action::Select));
            }
        }
        let mut nested = ui.new_child(UiBuilder::new().max_rect(list).id_salt("index-rows"));
        nested.spacing_mut().item_spacing.y = 0.;
        let mut scroll = ScrollArea::vertical()
            .animated(ui.style().animation_time > 0.)
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.sidebar.reveal) {
            let target = chosen.map(|(n, _)| n).or(index).unwrap_or(0);
            scroll = scroll.vertical_scroll_offset(
                ((target as f32 + 0.5) * INSTANCE_STEP - list.height() * 0.5).max(0.),
            );
        }
        let mut last_click = None;
        let mut dropped = None;
        let drag = !compact && needle.is_empty() && self.lib.shelf_sort() == 0;
        // 窗口缩放、筛选或下一次按下时终止前一次落位，防止旧浮层遮挡新的交互。
        let now = ui.input(|i| i.time);
        let animate = drag && ui.style().animation_time > 0.;
        if !animate
            || ui.input(|i| i.pointer.any_pressed())
            || self
                .sidebar
                .landing
                .as_ref()
                .is_some_and(|v| v.progress(now) >= 1.)
        {
            self.sidebar.landing = None;
        }
        // 动画状态在本帧绘制结束后归还，绘制单行时仍可只读访问整个启动器。
        let mut landing_state = self.sidebar.landing.take();
        let mut landing_card = None;
        scroll.show_viewport(&mut nested, |ui, viewport| {
            // 滚动高度只取决于实例数量。动画期间保留上下各一行，避免滑入视野的卡片被提前裁掉。
            ui.set_height(items.len() as f32 * INSTANCE_STEP);
            let first = (viewport.top() / INSTANCE_STEP).floor() as usize;
            let end = (viewport.bottom() / INSTANCE_STEP).ceil() as usize + 1;
            let area = ui.max_rect();
            let row_at = |slot: f32| {
                rect(
                    area.left(),
                    area.top() + slot * INSTANCE_STEP,
                    area.width(),
                    INSTANCE_STEP,
                )
                .shrink2(vec2(1., 2.))
            };
            // 键盘连续选择时只补足不可见的距离，目标行可以尚未进入虚拟列表的绘制范围。
            if let Some((n, Action::Select)) = chosen {
                ui.scroll_to_rect(row_at(n as f32), None);
            }


            // 在画第一行前识别本帧刚开始的拖动，向上和向下让位同时响应。
            // 读取按下时实际显示的行矩形，上一段动画尚未结束时也能从正确的抓取点开始。
            if drag
                && let Some(started) = ui.ctx().drag_started_id()
                && let Some(item) = items.iter().find(|item| row_id(item) == started)
                && let Some(r) = ui.ctx().read_response(started)
                && r.drag_started_by(PointerButton::Primary)
                && let Some(origin) = ui.input(|i| i.pointer.press_origin())
            {
                r.dnd_set_drag_payload(Drag {
                    uuid: item.uuid.clone(),
                    offset: origin - r.rect.min,
                    size: r.rect.size(),
                });
            }

            let released = ui.input(|i| i.pointer.primary_released());
            let plan = if drag
                && let Some(payload) = DragAndDrop::payload::<Drag>(ui.ctx())
                && let Some(source) = items.iter().position(|item| item.uuid == payload.uuid)
                && let Some(pointer) = ui.ctx().pointer_interact_pos()
            {
                // 指针移出列表时空位回到原处，仍只显示一张跟随鼠标的卡片。
                let pointer_y = if ui.rect_contains_pointer(list) {
                    if !released && ui.input(|i| i.pointer.primary_down()) {
                        scroll_while_dragging(ui, list, viewport, pointer, items.len());
                    }
                    // 内容顶部已经包含滚动位移。抓取偏移和窗口边缘裁剪只影响预览，不能改变分组或置顶目标。
                    pointer.y - area.top()
                } else {
                    (source as f32 + 0.5) * INSTANCE_STEP
                };
                let plan = Reorder::new(source, pointer_y, &items, &self.lib);
                if released {
                    // 排序当帧提交，后续仅做视觉过渡。横向拖动后落回原位也能平滑归位。
                    if animate && ui.rect_contains_pointer(list) {
                        landing_state = Some(Landing {
                            uuid: payload.uuid.clone(),
                            from: payload.card(ui.ctx().content_rect(), pointer),
                            start: now,
                        });
                    }
                    // 松在原位、按 Esc 或拖出列表都不会改变顺序。
                    if plan.anchor != source {
                        dropped =
                            Some((payload.uuid.clone(), items[plan.anchor].clone(), plan.after));
                    }
                    ui.ctx().request_repaint();
                } else {
                    // 在内容下方标出整格空位，移动中的邻居与半透明预览都不会被插入线穿过。
                    ui.painter().rect(
                        row_at(plan.gap as f32),
                        CORNER_RADIUS,
                        MINT.gamma_multiply(0.055),
                        Stroke::new(1_f32, MINT.gamma_multiply(0.38)),
                        StrokeKind::Inside,
                    );
                }
                Some(plan)
            } else {
                None
            };
            // 将底色与竖线预留在所有文字和图标后方，滑过相邻行时不会盖住内容。
            let plate = ui.painter().add(Shape::Noop);
            let indicator = ui.painter().add(Shape::Noop);
            let sorting = plan.is_some() || landing_state.is_some();
            let cursor = index.map(|n| {
                liquid::instance_cursor(ui, row_id(items[n]), n, sorting)
            });
            for n in first.saturating_sub(1)..end.min(items.len()) {
                let item = items[n];
                let target = plan.map_or(n, |p| p.slot(n));
                let source = plan.is_some_and(|p| p.source == n);
                // 位移绑定实例 UUID，选中底色、图标、名称和命中矩形始终一起移动。
                let slot = if source {
                    target as f32
                } else if drag {
                    liquid::reorder_row(ui.ctx(), row_id(item), n, target)
                } else {
                    n as f32
                };
                let row = row_at(slot);
                let placement = self.lib.placement(item);
                let r = ui
                    .interact(
                        row,
                        row_id(item),
                        if drag {
                            Sense::click_and_drag()
                        } else {
                            Sense::click()
                        },
                    )
                    // 悬停时统一提示可点击，只有真正拖动排序时才切换为抓取光标。
                    .on_hover_cursor(CursorIcon::PointingHand);
                r.widget_info(|| WidgetInfo::selected(
                    WidgetType::SelectableLabel, ui.is_enabled(), index == Some(n), item.label()
                ));
                // 松手当帧用预计算的空位，下一帧按 UUID 跟随重排后的真实行，避免原地闪出第二张卡片。
                if let Some(landing) = &landing_state
                    && landing.uuid == item.uuid
                {
                    let progress = landing.progress(now);
                    let card = Rect::from_min_max(
                        landing.from.min.lerp(row.min, progress),
                        landing.from.max.lerp(row.max, progress),
                    );
                    landing_card = Some((item, card, progress));
                    continue;
                }
                // 拖动中的原卡只保留拖动事件，画面交给跟随鼠标的预览。
                if source && !released {
                    continue;
                }
                let selected = index == Some(n);
                let active = self.in_use(&item.id);
                // 悬停和按压以真实行作为命中区域，选中底色独立移动，快速折返时也只显示一块。
                let press = vec2(2., 1.5) * liquid::feedback(ui, &r);
                let hover = !selected && (r.hovered() || r.has_focus());
                liquid::hover(ui, r.id, row.shrink2(press), hover, HOVER);
                if selected && let Some(position) = cursor {
                    // 拖动时交给行自身的让位动画，避免与选中动画叠加。
                    let body = if sorting || slot != n as f32 { row } else { row_at(position) };
                    ui.painter().set(
                        plate,
                        Shape::rect_filled(body.shrink2(press), CORNER_RADIUS, SELECTED),
                    );
                    // 移动轮廓和底板完全重合，避免单边标识遮住窄栏的实例图标。
                    ui.painter().set(indicator, Shape::rect_stroke(
                        body.shrink2(press), CORNER_RADIUS,
                        Stroke::new(1_f32, MINT.gamma_multiply(0.36)), StrokeKind::Inside,
                    ));
                }
                let truncated = self.paint_instance_row(ui, row, item, compact, selected, active);
                // 点击图标主体与点击实例名行为一致。选中行悬停时仅右下角的小标可编辑，
                // 不额外注册覆盖整行的按钮，保留由图标起拖、右键菜单及双击操作。
                let icon = icon_rect(row, compact);
                let badge = centered(icon.right_bottom() - vec2(4., 4.), 20.);
                let editable = selected && !compact && plan.is_none() && self.allowed(item, Action::Icon);
                let on_badge = editable && r.hover_pos().is_some_and(|p| badge.contains(p));
                let heat = liquid::ease(ui.ctx(), r.id.with("edit-icon"), editable && r.hovered());
                let focus = liquid::ease(ui.ctx(), r.id.with("edit-focus"), on_badge);
                if self.covers.saving_icon && self.covers.saving(item) {
                    ui.painter().rect_filled(icon, CORNER_RADIUS, Color32::from_black_alpha(145));
                    liquid::progress(
                        ui,
                        r.id.with("save-icon"),
                        Rect::from_center_size(icon.center(), vec2(22., 3.)),
                        None,
                        Color32::WHITE,
                    );
                } else if selected && !compact && !item.sleeping() && heat > 0. {
                    // 固定命中区域，只对底色、标记透明度和图形大小做轻微过渡。
                    let center = badge.center();
                    ui.painter().circle_filled(center, 11., SELECTED.gamma_multiply(heat));
                    ui.painter().circle_filled(
                        center,
                        8. + heat + focus,
                        liquid::mix(PANEL, ACCENT_FILL, focus).gamma_multiply(heat),
                    );
                    glyph(
                        ui,
                        "edit",
                        centered(center, 10. + heat + focus),
                        MINT.gamma_multiply(heat),
                    );
                }
                if r.clicked() && editable && heat > 0.
                    && r.interact_pointer_pos().is_some_and(|p| badge.contains(p))
                {
                    chosen = Some((n, Action::Icon));
                } else if r.clicked() {
                    let now = ui.input(|i| i.time);
                    let same_row = self.sidebar.last_click.is_some_and(|(id, at)| {
                        id == r.id
                            && now - at
                                <= ui.ctx().options(|o| o.input_options.max_double_click_delay)
                    });
                    // 只有实例库中同一行的连续两次点击可以启动，管理页不会因切换实例意外运行游戏。
                    let double = library && selected && same_row && r.double_clicked();
                    last_click = if library && !double {
                        Some((r.id, now))
                    } else {
                        None
                    };
                    // 单击只选择实例；双击的后续动作与回车、启动按钮相互独立。
                    chosen = Some((n, if double { self.double_click_action(item) } else { Action::Select }));
                }
                r.context_menu(|ui| {
                    if let Some(op) = self.instance_menu(ui, item, ShelfMenu::All) {
                        chosen = Some((n, op));
                    }
                });
                // 多库中的实例可能完全同名，悬停时用实际路径区分，不展示内部目录标识。
                let show_path = !self.lib.folders().extra.is_empty() || item.id.contains('/');
                if on_badge {
                    r.on_hover_text(tr("更换实例图标"));
                } else if truncated
                    || item.sleeping()
                    || active
                    || !placement.group.is_empty()
                    || placement.played.is_some()
                    || show_path
                {
                    let path = if show_path {
                        format!("\n{}", item.path.display())
                    } else {
                        String::new()
                    };
                    // 占用不一定代表游戏进程已经启动，悬停提示与行尾状态灯保持一致。
                    let status = match self.runs.get(&item.id) {
                        Some(play) => play.label(),
                        None if active => tr("实例或相关任务正在使用中"),
                        None if item.sleeping() => tr("已休眠"),
                        None => "",
                    };
                    let played = placement
                        .played
                        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
                        .map(|t| {
                            format!("\n{}  {}", tr("最近游玩"), t.strftime("%Y-%m-%d %H:%M UTC"))
                        })
                        .unwrap_or_default();
                    r.on_hover_text(format!(
                        "{}  {}\n{}  {}  {}{}{}",
                        item.label(),
                        placement.group,
                        item.version,
                        loader_title(&item.loader),
                        status,
                        played,
                        path
                    ));
                }
            }
        });
        self.sidebar.landing = landing_state;
        // 从拖放载荷找回实例，原行滚出可见范围时仍能跟随。松开或按 Esc 后立即移除预览。
        if drag
            && let Some(source) = DragAndDrop::payload::<Drag>(ui.ctx())
            && ui.input(|i| i.pointer.primary_down())
            && let Some(pointer) = ui.ctx().pointer_interact_pos()
            && let Some(item) = items.iter().find(|item| item.uuid == source.uuid)
        {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            self.drag_preview(ui, item, source.card(ui.ctx().content_rect(), pointer), 0.);
        } else if let Some((item, card, progress)) = landing_card {
            // 归位时恢复正常光标，不再读取鼠标位置；仅在动画未结束时请求下一帧。
            self.drag_preview(ui, item, card, progress);
            ui.ctx().request_repaint();
        }
        if ui.input(|i| i.pointer.any_click()) {
            self.sidebar.last_click = last_click;
        }
        if let Some((from, to, after)) = dropped {
            let result = self.lib.reorder(&from, &to, after);
            if self.report(result).is_none() {
                self.sidebar.landing = None;
            }
        } else if let Some((n, op)) = chosen {
            let item = items[n].clone();
            // 这里的对象一定来自可见结果。点击、键盘确认等动作同帧就让详情显示新目标。
            if matches!(
                op,
                Action::Select | Action::Launch | Action::Trial | Action::Mods | Action::Rename | Action::Remove
            ) && self.allowed(&item, op)
            {
                // 窄栏始终展示全库。主动点选时仅撤销会遮住目标的条件，保留仍适用的筛选。
                if compact {
                    self.reveal_instance(&item.id);
                }
                self.sidebar.filtered_out = false;
            }
            self.perform(&item, op);
        }
    }

    pub(super) fn home(&mut self, ui: &mut Ui, area: Rect) {
        // 排版使用扣除顶栏、实例索引和任务条后的真实可用区域。
        let canvas = area.with_min_y(area.top() + 52.);
        let item = self.lib.instance(&self.current);
        let layout = layout::Layout::measure(
            canvas,
            ui.ctx().content_rect().bottom(),
            item.is_some_and(Instance::sleeping),
        );
        let layout::Layout {
            view,
            landscape,
            heading,
            launch,
            tools,
            ..
        } = layout;
        // 搜索不改变原选择。空库或目标被隐藏时，不保留可点击的世界或任何启动入口。
        let Some(item) = item.filter(|_| !self.sidebar.filtered_out).cloned() else {
            self.sidebar.recent = Default::default();
            home_landscape(ui, gallery::scenery_key(ui, 0), landscape, None);
            let center = canvas.center();
            if self.lib.instances.is_empty() {
                let title = rect(view.left(), center.y - 61., view.width(), 43.);
                line(
                    ui,
                    title,
                    tr("创建第一个实例"),
                    36.,
                    true,
                    TEXT,
                    Align::Center,
                );
                // 两个创建来源作为一组居中，英文名称也保留完整的内边距。
                let add = rect(center.x - 164., center.y + 8., 158., 42.);
                if btn(ui, add, "add", tr("添加实例"), "", Tone::Primary).clicked() {
                    self.switch(Page::Vanilla);
                }
                let import = add.translate(vec2(170., 0.));
                if btn(
                    ui,
                    import,
                    "folderAdd",
                    tr("导入实例"),
                    tr("选择 .zip、.mrpack 或 MMC 实例配置，也可直接拖入实例目录"),
                    Tone::Plain,
                )
                .clicked()
                {
                    self.choose_pack();
                }
            } else {
                // 未选中可见行时只提示下一步，不再提供另一个同时清掉分组与关键词的按钮。
                let (icon, label) = if self.sidebar.match_count > 0 {
                    ("back", tr("选择左侧实例"))
                } else {
                    ("search", tr("没有匹配的实例"))
                };
                glyph(ui, icon, centered(center - vec2(0., 20.), 36.), MINT);
                let title = rect(view.left(), center.y + 8., view.width(), 34.);
                line(ui, title, label, 22., true, MUTED, Align::Center);
            }
            return;
        };
        // 整组命中区绑定实例和本轮目录快照。鼠标按下后即使同名目录被换入，松开也不会操作新实例。
        let target = Id::new(("home-instance", &item.uuid, self.lib.icon_revision()));
        self.instance_cover(ui, heading, landscape, &item, target);
        let mut surface = ui.new_child(
            UiBuilder::new()
                .id_salt(target)
                .max_rect(view.with_min_y(launch.top())),
        );
        let ui = &mut surface;
        self.launch_button(ui, launch, &item);
        self.instance_tools(ui, tools, &item);
        if item.sleeping() {
            self.sidebar.recent = Default::default();
            return;
        }

        // 不同排布共用同一组操作和焦点标识。分屏只改变区域，不切换实例或重置查询。
        let display = self.time_display(Some(&item.id));
        let Some(world_state) = self.prepare_worlds(ui, &item, &display) else {
            return;
        };
        let mut details = ui.new_child(
            UiBuilder::new()
                .id_salt(("instance-links", &item.uuid))
                .max_rect(view.with_min_y(tools.bottom())),
        );
        // 替换文件期间冻结所有会进入配置或打开目录的入口，不能把操作交给正在移动的目录。
        if self.history_busy(&item.id) {
            details.disable();
        }
        let links = self.environment(&mut details, &layout, &item, &display);
        self.recent_worlds(&mut details, &links, &item, world_state);
        self.shortcuts(&mut details, &links, &item);
    }

    /// 图文工具栏和可选的分组菜单共用独立一行，切换显示方式不移动启动键。
    fn instance_tools(&mut self, ui: &mut Ui, tools: Rect, item: &Instance) {
        let sleeping = item.sleeping();
        if self.lib.behavior().menu_bar {
            // 使用菜单自身的焦点顺序和弹出逻辑，休眠摘要只占菜单右侧的剩余位置。
            let mut bar = ui.new_child(
                UiBuilder::new()
                    .id_salt("instance-menu-bar")
                    .max_rect(tools.shrink2(vec2(0., (tools.height() - 36.) * 0.5))),
            );
            bar.spacing_mut().interact_size.y = 32.;
            let english = crate::locale::english();
            egui::MenuBar::new().ui(&mut bar, |ui| {
                for (group, zh, en) in [
                    (ShelfMenu::Instance, "实例", "Instance"),
                    (ShelfMenu::Manage, "管理", "Manage"),
                    (ShelfMenu::Files, "文件", "Files"),
                ] {
                    // 休眠后所有可用动作都在“实例”中，跳过空的管理、文件菜单。
                    if sleeping && group != ShelfMenu::Instance {
                        continue;
                    }
                    ui.menu_button(if english { en } else { zh }, |ui| {
                        if let Some(action) = self.instance_menu(ui, item, group) {
                            self.perform(item, action);
                        }
                    });
                }
                if sleeping {
                    let start = ui.available_rect_before_wrap().left() + 12.;
                    gallery::sleep_summary(ui, tools.with_min_x(start), item, TEXT);
                }
            });
            return;
        }

        // 四个同级操作等宽平分整行；最右侧为独立的更多菜单，分隔线和间隙不属于任何按钮。
        let gap = (tools.width() * 0.012).clamp(4., 14.);
        let more = tools.with_min_x(tools.right() - tools.height());
        let actions = tools.with_max_x(more.left() - gap * 2.);
        if sleeping {
            gallery::sleep_summary(ui, actions, item, TEXT);
        } else {
            self.instance_actions(ui, actions, item, gap);
            let divider = tools.shrink2(vec2(0., tools.height() * 0.28));
            ui.painter().vline(
                more.left() - gap,
                divider.y_range(),
                Stroke::new(1_f32, DIVIDER),
            );
        }
        // 按从左到右的顺序注册焦点。菜单仍使用原有的权限判断、快捷键和弹出逻辑。
        let extra = gallery::tool(ui, more, "more", "", tr("更多实例操作"));
        Popup::menu(&extra).show(|ui| {
            if let Some(action) = self.instance_menu(ui, item, ShelfMenu::More) {
                self.perform(item, action);
            }
        });
    }

    /// 四个主工具始终同时显示图标和操作名。最小窗口也保留各自的整块点击区。
    fn instance_actions(&mut self, ui: &mut Ui, area: Rect, item: &Instance, gap: f32) {
        let actions = [
            (Action::Mods, "kit-mods", tr("模组管理")),
            (Action::Settings, "kit-settings", tr("实例设置")),
            (Action::Logs, "kit-terminal", tr("实时日志")),
            (Action::Folder, "kit-folder", tr("游戏目录")),
        ];
        let step = (area.width() + gap) / actions.len() as f32;
        let english = crate::locale::english();
        for (index, (action, key, title)) in actions.into_iter().enumerate() {
            let zone = rect(
                area.left() + step * index as f32,
                area.top(),
                step - gap,
                area.height(),
            );
            let mut child = ui.new_child(
                UiBuilder::new()
                    .id_salt(("instance-action", &item.uuid, key))
                    .max_rect(zone),
            );
            if !self.allowed(item, action) {
                child.disable();
            }
            // 只给英文长标题提供备选短名，是否需要缩短由工具栏按照字体实际宽度判断。
            let short = match action {
                Action::Settings if english => "Settings",
                Action::Folder if english => "Folder",
                _ => title,
            };
            let response = gallery::tool(&child, zone, key, short, title);
            if !child.is_enabled() {
                let reason = if self.history_busy(&item.id) {
                    tr("实例或相关任务正在使用中")
                } else {
                    tr("请先关闭正在运行的实例")
                };
                response.on_disabled_hover_text(format!("{title}\n{reason}"));
            } else if response.clicked() {
                self.perform(item, action);
            }
        }
    }

    fn instance_cover(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        landscape: Rect,
        item: &Instance,
        target: Id,
    ) {
        // 裁剪范围只取决于窗口，切换长短标题、改名或异步加载整合包徽标都不移动地标。
        let mut cover = ui.new_child(
            UiBuilder::new()
                .id_salt(target.with("cover"))
                .max_rect(landscape),
        );
        if self.history_busy(&item.id) {
            cover.disable();
        }
        let side = (landscape.height() * 0.34).min(110.);
        let badge = centered(
            landscape.right_center() + vec2(-side * 0.74 - 10., 8.),
            side,
        );
        let scene = gallery::scenery_key(ui, self.sidebar.scenes.slot(item));
        self.covers.show(&mut cover, landscape, item, badge, scene);

        // 文字落在画面最淡的左半区，使用当前主题正文色，不在自选图片上另铺一层黑框。
        let left = area.left();
        let span = area.width() * 0.48;
        let name = item.label();
        let base = (area.width() * 0.068)
            .min(area.height() * 0.38)
            .round()
            .clamp(29., 56.);
        // 改名可能移动实例目录。休眠时不显示编辑入口，宽度全部留给名称。
        let rename = self.allowed(item, Action::Rename);
        let space = if rename { span - 34. } else { span };
        let text_width = |value: &str, size| {
            ui.painter()
                .layout_no_wrap(value.to_owned(), face(size, true), TEXT)
                .size()
                .x
                .ceil()
        };
        // 三档字号内优先保留完整单词和版本号。若所有档位都放不下，则最大限度保留标题首尾。
        let available = area.height() - 34.;
        let mut chosen = None;
        for factor in [1., 0.89, 0.79] {
            let size = (base * factor).max(22.).round();
            let height = (face(size, true).size * 1.32).ceil();
            // 矮窗中即使标题只有两个字，也必须给副标题和启动按钮之间留出完整间距。
            if height + 30. > area.height() && factor != 0.79 {
                continue;
            }
            let measure = |value: &str| text_width(value, size);
            let (first, last) = if 2. * height <= available {
                gallery::title_parts(name, space, size, measure)
            } else {
                ("", name)
            };
            // 无空格的中文正常按字断行，带空格的名称在下一档仍有机会找到完整词界。
            if measure(last) <= space {
                let natural = first.is_empty()
                    || !name.contains(char::is_whitespace)
                    || first.len() + last.len() < name.len();
                if chosen.is_none() || natural {
                    chosen = Some((size, height, first, last));
                }
                if natural {
                    break;
                }
            } else if chosen.is_none() && factor == 0.79 {
                chosen = Some((size, height, first, last));
            }
        }
        let (size, row_h, head, last) = chosen.expect("至少有一档标题字号");
        let measure = |value: &str| text_width(value, size);
        // 名称和版本作为一个整体靠近主操作。限制额外间距，避免全屏和休眠时标题远离启动键。
        let fitted = gallery::title_tail(last, space, measure);
        let rows = if head.is_empty() { 1. } else { 2. };
        let height = row_h * rows + 28.;
        let room = (area.height() - height).max(0.);
        let last_y = area.top() + room - (room * 0.22).min(22.) + row_h * (rows - 1.);
        let title = rect(left, last_y, space, row_h);
        let bounds = title.with_min_y(last_y - row_h * (rows - 1.));
        let head_width = measure(head);
        // 动画使用稳定的工作区时钟，改名等命中区才跟随目标切换；快速来回切换也保留标题渐入。
        liquid::content(ui, "instance-title", &item.uuid, area, |ui| {
            let ui = &mut ui.new_child(
                UiBuilder::new()
                    .id_salt(target.with("title"))
                    .max_rect(area),
            );
            if !head.is_empty() {
                let first = title.translate(vec2(0., -row_h));
                line(ui, first, head, size, true, TEXT, Align::Min);
            }
            let width = line(ui, title, &fitted, size, true, TEXT, Align::Min);
            let used = bounds.with_max_x(left + width.max(head_width));
            ui.interact(used, ui.id().with("full-title"), Sense::hover())
                .on_hover_text(name);
            let edit = rect(left + width + 5., title.center().y - 14., 28., 28.);
            if rename && btn(ui, edit, "edit", "", tr("重命名  F2"), Tone::Tab).clicked() {
                self.perform(item, Action::Rename);
            }
            // 名称已经显示完整版本时，信息行不再重复；悬停仍保留完整组件信息。
            let meta = rect(left, title.bottom() + 5., span, 23.);
            gallery::edition(
                ui,
                meta,
                item,
                gallery::shows_version(&fitted, &item.version)
                    || gallery::shows_version(head, &item.version),
            );
        });
        // 独立绑定的玩家与顶栏全局账号可能不同。封面上显示实际启动身份并直接提供重新选择入口。
        if !self.lib.placement(item).follows_current_account() {
            // 失效绑定与尚未完成的账号移除需要不同处理。短标签被截断时，悬浮仍能查看完整原因。
            let problem;
            let (icon, label, tip) = match self.lib.launch_account(item) {
                Ok(user) => ("user", user.name.as_str(), tr("绑定账号")),
                Err(error) => {
                    problem = error.to_string();
                    ("notice", problem.as_str(), problem.as_str())
                }
            };
            let width = (landscape.width() * 0.48)
                .min(180.)
                .min(landscape.right() - area.left() - span - 104.);
            let chip = rect(
                landscape.right() - 90. - width,
                landscape.top() + 13.,
                width,
                30.,
            );
            if btn(&cover, chip, icon, label, tip, Tone::Glass).clicked() {
                self.perform(item, Action::Bind);
            }
        }
    }

    /// 主操作跟随实例的真实状态。准备、运行、停止和唤醒复用同一块固定命中区。
    fn launch_button(&mut self, ui: &mut Ui, launch: Rect, item: &Instance) {
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(launch)
                .id_salt(("launch-instance", &item.id)),
        );
        if let Some(label) = self.runs.get(&item.id).and_then(Play::stop_label) {
            if btn(&child, launch, "stop", label, "", Tone::Stop).clicked() {
                self.perform(item, Action::Stop);
            }
            return;
        }
        // 启动准备、等待退出和退出后命令期间，主入口显示进度并允许查看实时日志。
        let (key, text, tip) = if let Some(play) = self.runs.get(&item.id) {
            ("terminal", play.label(), tr("查看实时日志"))
        } else if item.sleeping() {
            // 账号类型仍由启动流程处理。离线账号也要明确提示会先唤醒再进入游戏。
            ("play", tr("唤醒并启动"), tr("唤醒并启动  Enter"))
        } else if self.lib.launch_account(item).is_ok_and(Account::offline) {
            ("play", tr("离线启动"), tr("启动游戏  Enter"))
        } else {
            ("play", tr("启动游戏"), tr("启动游戏  Enter"))
        };
        if !self.allowed(item, Action::Launch) {
            child.disable();
        }
        // 英文离线文案较宽，优先保留完整动作名，再决定是否能同时显示播放图标。
        let mut main_key = key;
        let mut main_text = text;
        if key == "play" {
            let font = if launch.height() >= 52. && launch.width() >= 154. {
                19.
            } else {
                16.
            };
            let measured = ui
                .painter()
                .layout_no_wrap(text.into(), face(font, true), TEXT)
                .size()
                .x;
            if measured + 37. > launch.width() {
                main_key = "";
            }
            // 休眠时不能缩成普通 Play，否则会丢失即将唤醒的提示。
            if measured + 8. > launch.width() && crate::locale::english() && !item.sleeping() {
                main_key = "play";
                main_text = "Play";
            }
        }
        if btn(&child, launch, main_key, main_text, tip, Tone::Primary)
            .on_disabled_hover_text(tr("实例或相关任务正在使用中"))
            .clicked()
        {
            self.perform(item, Action::Launch);
        }
    }

    fn environment(
        &mut self,
        ui: &mut Ui,
        layout: &layout::Layout,
        item: &Instance,
        display: &TimeDisplay,
    ) -> layout::Details {
        // 显示实际选用的 Java 版本，悬停时可核对供应商和完整路径。
        let (runtime, java_tip) = self.java_summary(item);
        // 未指定内存时明确显示自动分配。读取失败保留进入修正页面的入口。
        // 临时启动时与 Java 一样显示本轮实际堆上限，不把常规偏好误标为正在使用。
        let heap = match self.runs.get(&item.id).and_then(Play::trial_memory).map_or_else(
            || self.lib.jvm(&item.id).and_then(|j| self.lib.jvm("").map(|global| j.effective(&global).memory.unwrap_or_default())),
            Ok,
        ) {
            Ok(memory) => match memory.mib {
                0 => tr("自动分配").to_owned(),
                n if n % 1024 == 0 => format!("{} GiB", n / 1024),
                n => format!("{n} MiB"),
            },
            Err(_) => tr("检查配置").to_owned(),
        };
        let global = self.lib.global();
        let local = self.lib.game_overrides(&item.id);
        let screen = if local.and_then(|o| o.maximize).unwrap_or(global.maximize) {
            tr("最大化").into()
        } else {
            format!(
                "{} × {}",
                local.and_then(|o| o.width).unwrap_or(global.width),
                local.and_then(|o| o.height).unwrap_or(global.height)
            )
        };
        use crate::settings::Page as SettingsPage;
        // 游戏时长沿用实例与全局显示偏好。没有产生记录的实例不占用一个零秒栏目。
        let seconds = self.seconds(&item.id);
        let timed = seconds > 0 && display.visible(self.lib.instances.len());
        let playtime = time_label(seconds, display.hours_only);
        let fields = [
            ("kit-java", "Java", runtime.as_str(), SettingsPage::Java),
            (
                "kit-memory",
                tr("内存分配"),
                heap.as_str(),
                SettingsPage::Jvm,
            ),
            (
                "kit-screen",
                tr("游戏窗口"),
                screen.as_str(),
                SettingsPage::Game,
            ),
            (
                "clock",
                tr("游戏时长"),
                playtime.as_str(),
                SettingsPage::Studio,
            ),
        ];
        // 只测实际出现的项。按中英文的真实字宽给图标、内边距和间隔留位；
        // 单个过长的 Java 构建号仍用中间省略，不允许它无限制地撑开所有列。
        let count = if timed { 4 } else { 3 };
        let measure = |text: &str, size, bold| {
            ui.painter().layout_no_wrap(text.into(), face(size, bold), TEXT).size().x.ceil()
        };
        let label = fields[..count].iter().map(|(_, title, value, _)| {
            measure(title, 13., false).max(measure(value, 14., true))
        }).fold(0_f32, f32::max);
        let links = layout.details(count, (label + 66.).clamp(154., 194.));
        let area = links.environment;
        let columns = links.fields;
        ui.painter().rect_filled(area, CORNER_RADIUS, SURFACE);
        let rows = count / columns;
        let width = area.width() / columns as f32;
        let height = area.height() / rows as f32;
        let padding = (width * 0.078).clamp(8., 26.);
        let side = (width * 0.174).min(height * 0.43).clamp(20., 34.);
        // 窄高窗口为第四项预留了两行高度，只有三项时把图标、标题和数值依次居中。
        let wide = height >= 62. && width >= 154. && !(columns == 3 && height >= 120.);
        // 列分隔线避开行间留白，行分隔线两端内收。点击热区不会跨过这些边界。
        for row in 1..rows {
            ui.painter().hline(
                area.shrink2(vec2(padding, 0.)).x_range(),
                area.top() + height * row as f32,
                Stroke::new(1_f32, DIVIDER),
            );
        }
        for (index, (key, title, value, page)) in fields.into_iter().take(count).enumerate() {
            let column = index % columns;
            let cell = rect(
                area.left() + width * column as f32,
                area.top() + height * (index / columns) as f32,
                width,
                height,
            );
            if column > 0 {
                let span = cell.shrink2(vec2(0., height * 0.26));
                ui.painter()
                    .vline(cell.left(), span.y_range(), Stroke::new(1_f32, DIVIDER));
            }
            let info = if index == 0 { java_tip.as_str() } else { value };
            let tip = format!("{title}  {info}");
            let zone = cell.shrink(4.);
            let response = hit(ui, zone, ("runtime", key), &tip);
            response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), &tip));
            let active = response.hovered() || response.has_focus();
            let heat = liquid::ease(ui.ctx(), response.id.with("config"), active);
            let down = liquid::feedback(ui, &response);
            row_highlight(ui, response.id, zone.shrink(down), active, HOVER);

            // 单列时图标与参数名靠左，数值靠右；四项面板和横条共享图文布局。
            let (center, label, align) = if columns == 1 {
                let inner = cell.shrink2(vec2(padding, 0.));
                let caption = inner
                    .with_min_x(inner.left() + side + 12.)
                    .with_max_x(inner.center().x);
                line(ui, caption, title, 14., false, MUTED, Align::Min);
                let value = inner.with_min_x(caption.right() + 6.);
                (
                    inner.left_center() + vec2(side * 0.5, 0.),
                    value,
                    Align::Max,
                )
            } else if wide {
                // 限制图文组的最大跨度，宽屏下整组居中，数值变化不会带着图标左右跳动。
                let span = (width - 2. * padding).min(180.);
                let inner = Rect::from_center_size(cell.center(), vec2(span, height));
                let text = inner.with_min_x(inner.left() + side + (padding * 0.62).clamp(7., 14.));
                let heading = rect(text.left(), text.center().y - 23., text.width(), 20.);
                line(ui, heading, title, 13., false, MUTED, Align::Min);
                let value = rect(text.left(), text.center().y, text.width(), 23.);
                (
                    inner.left_center() + vec2(side * 0.5, 0.),
                    value,
                    Align::Min,
                )
            } else if height >= 98. {
                // 横向分屏时每一格可能窄而高。把标题放在图标与数值之间，利用高度而非拉成三行。
                let center = cell.center() - vec2(0., 24.);
                let caption = rect(cell.left() + 4., cell.center().y - 4., width - 8., 20.);
                line(ui, caption, title, 13., false, MUTED, Align::Center);
                let value = caption.translate(vec2(0., 22.));
                (center, value, Align::Center)
            } else {
                // 窄列让数值独占一行，避免图标挤掉窗口宽高或时长。
                let center = cell.center() - vec2(0., 11.);
                let value = rect(
                    cell.left() + 4.,
                    cell.center().y + side * 0.5 - 10.,
                    width - 8.,
                    21.,
                );
                (center, value, Align::Center)
            };
            let icon = centered(
                center + vec2(0., -2. * heat + down),
                side * (1. + 0.055 * heat - 0.07 * down),
            );
            glyph(ui, key, icon, TEXT);
            let ink = liquid::mix(TEXT, MINT, heat);
            // 只有版本构建号过长才省略中段，完整运行时与路径仍由同一入口的提示提供。
            let size = if (wide || columns == 1) && measure(value, 17., true) <= label.width() {
                17.
            } else {
                14.
            };
            let fitted = fit_middle(value, label.width(), |part| measure(part, size, true));
            line(ui, label, &fitted, size, true, ink, align);
            if response.clicked() {
                if page == SettingsPage::Studio {
                    // 时长直达当前实例的本月日历，不跳到与时长无关的启动性能图。
                    self.play_calendar(item, None);
                } else {
                    self.open_settings(&item.id, Some(page));
                }
            }
        }
        links
    }

    pub(super) fn folder(&mut self, path: &Path) {
        let result = std::fs::create_dir_all(path).and_then(|()| open::that_detached(path));
        if let Err(error) = result {
            self.warn(format!("无法打开目录，{error}"));
        }
    }

    /// 首页直达目录前重核实例和每一级路径，不能让同名替换或目录联接把创建操作带到实例外。
    fn instance_directory(&mut self, item: &Instance, folder: &str) {
        let open = || -> Result<()> {
            let _guard = item.cover_guard()?;
            let path = game::checked_path(&item.game_dir(), folder, true)?;
            if !path.try_exists()? {
                // 游戏和文件任务占用期间只打开已有目录，不抢先创建正在恢复的路径。
                ensure!(!self.instance_busy(item), tr("实例或相关任务正在使用中"));
                std::fs::create_dir_all(&path)?;
            }
            open::that_detached(path).context("无法打开目录。")
        };
        let result = open();
        self.report(result);
    }

    fn shortcuts(&mut self, ui: &mut Ui, links: &layout::Details, item: &Instance) {
        use crate::settings::Page as SettingsPage;
        // 管理页和物理目录不是同一个操作。仅有确定目录的入口提供右键直达，历史页继续走维护权限检查。
        #[derive(Clone, Copy)]
        enum Destination {
            Manage(SettingsPage, Option<&'static str>),
            Directory(&'static str),
            History,
        }
        let shortcuts = [
            (
                "server",
                tr("服务器"),
                "Servers",
                Destination::Manage(SettingsPage::Servers, None),
            ),
            (
                "chest",
                tr("资源包"),
                "Packs",
                Destination::Manage(SettingsPage::Resources, Some("resourcepacks")),
            ),
            (
                "prism",
                tr("光影包"),
                "Shaders",
                Destination::Manage(SettingsPage::Shaders, Some("shaderpacks")),
            ),
            (
                "camera",
                tr("截图"),
                "Gallery",
                Destination::Manage(SettingsPage::Screenshots, Some("screenshots")),
            ),
            (
                "book",
                tr("日志目录"),
                "Logs",
                Destination::Directory("logs"),
            ),
            ("history", tr("实例历史"), "History", Destination::History),
        ];
        let (header, body) = gallery::workspace(ui, links.shortcuts);
        line(ui, header, tr("常用工具"), 19., true, TEXT, Align::Min);
        // 矮而宽的栏目用一排六项，优先保住工具名称。常规窗口和窄栏仍用两排三项。
        let columns = links.columns;
        // 外沿只留一圈呼吸空间，六个入口共享底色；矮屏先让出留白，不裁掉工具名称。
        let inset = ((body.height() - 124.) * 0.12).clamp(0., 10.);
        let body = body.shrink2(vec2(4., inset));
        let size = body.size() / vec2(columns as f32, (shortcuts.len() / columns) as f32);
        let labeled = size.y >= 62.;
        let side = if labeled {
            (size.y * 0.43).clamp(26., 44.)
        } else {
            (size.y * 0.62).min(34.)
        };
        for (index, (key, title, short, destination)) in shortcuts.into_iter().enumerate() {
            // 矮窗只保留图标，按钮区域大小不随名称长短改变。目录快捷方式在提示里列出实际目标。
            let offset = vec2((index % columns) as f32, (index / columns) as f32) * size;
            let zone = Rect::from_min_size(body.min + offset, size).shrink(2.);
            let mut child = ui.new_child(UiBuilder::new().id_salt(key).max_rect(zone));
            if matches!(destination, Destination::History) && !self.allowed(item, Action::History) {
                child.disable();
            }
            let tip = match destination {
                Destination::Directory(dir) => {
                    format!("{title}\n{}", item.game_dir().join(dir).display())
                }
                Destination::Manage(_, Some(_)) => format!("{title} · {}", tr("右键打开目录")),
                _ => title.to_owned(),
            };
            let response = hit(&child, zone, "shortcut", &tip);
            response
                .widget_info(|| WidgetInfo::labeled(WidgetType::Button, child.is_enabled(), title));
            let active = child.is_enabled() && (response.hovered() || response.has_focus());
            let heat = liquid::ease(child.ctx(), response.id.with("shortcut"), active);
            let down = liquid::feedback(&child, &response);
            row_highlight(&child, response.id, zone.shrink(down), active, HOVER);
            let center = zone.center() - vec2(0., if labeled { 12. } else { 0. });
            // 图标围绕同一条基线轻微上浮，文字留在原位，键盘聚焦时同样高亮。
            let icon = centered(
                center + vec2(0., -2.5 * heat + down),
                side * (1. + 0.07 * heat - 0.10 * down),
            );
            glyph(&child, key, icon, TEXT);
            if labeled {
                let caption = rect(zone.left(), center.y + side * 0.5 + 4., zone.width(), 20.);
                let ink = liquid::mix(TEXT, MINT, heat);
                // 英文资源包和截图的全称在窄列会被截掉，优先使用同义短名，提示仍展示完整名称。
                let name = if crate::locale::english() && caption.width() < 105. {
                    short
                } else {
                    title
                };
                line(&child, caption, name, 15., false, ink, Align::Center);
            }
            if !child.is_enabled() {
                response
                    .on_disabled_hover_text(format!("{title}\n{}", tr("实例或相关任务正在使用中")));
            } else if response.secondary_clicked()
                && let Destination::Manage(_, Some(dir)) = destination
            {
                self.instance_directory(item, dir);
            } else if response.clicked() {
                match destination {
                    Destination::Manage(page, _) => self.open_settings(&item.id, Some(page)),
                    Destination::Directory(dir) => self.instance_directory(item, dir),
                    Destination::History => self.perform(item, Action::History),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sidebar_fixture(root: &Path) -> Result<Launcher> {
        // 用独立离线库走真实命中流程，避免点击测试修改本机账号、设置和实例。
        let mut lib = Library::open(root.to_owned())?;
        lib.accounts.push(Account::local("Player")?);
        for (name, version) in [("原版存档", "1.20.1"), ("模组测试", "1.21.1")] {
            let folder = root.join("instances").join(name);
            std::fs::create_dir_all(folder.join(".minecraft"))?;
            crate::io::write_json(&folder.join("version.json"), &json!({"id":version}))?;
            library::stage_instance(&folder, name, version)?;
        }
        lib.scan()?;
        let ctx = Context::default();
        configure(&ctx);
        Ok(Launcher::new(ctx, lib, None))
    }

    #[test]
    fn hibernate_home_and_wake_only() -> Result<()> {
        // 在独立测试库走任务接入、首页绘制与仅唤醒，不调用游戏进程或登录服务。
        let temp = tempfile::tempdir()?;
        let mut app = sidebar_fixture(temp.path())?;
        app.select_instance("原版存档");
        let ctx = app.ctx.clone();
        let item = app.lib.instance(&app.current).unwrap().clone();
        std::fs::write(item.game_dir().join("options.txt"), vec![b'a'; 4096])?;
        let wait = |app: &mut Launcher| -> Result<()> {
            let deadline = Instant::now() + Duration::from_secs(10);
            while app.transfer.is_some() {
                ensure!(Instant::now() < deadline, "休眠测试任务未按时结束。");
                app.poll_tasks();
                std::thread::sleep(Duration::from_millis(5));
            }
            ensure!(app.warnings.is_empty(), "休眠异常：{:?}", app.warnings);
            Ok(())
        };
        app.perform(&item, Action::Hibernate);
        ensure!(app.sleep_request.as_ref() == Some(&item) && app.transfer.is_none(), "未等待用户确认。");
        let target = app.sleep_request.take().unwrap();
        app.start_hibernation(target, tasks::AfterWake::None)?;
        wait(&mut app)?;
        let asleep = app.lib.instance(&app.current).unwrap().clone();
        assert!(asleep.sleeping() && app.allowed(&asleep, Action::Launch));
        assert!(!app.allowed(&asleep, Action::Mods) && !app.allowed(&asleep, Action::Settings));
        // 默认双击仍指向启动；只核对动作，不创建游戏进程。
        assert!(app.double_click_action(&asleep) == Action::Launch);
        let input = RawInput { screen_rect: Some(rect(0., 0., 790., 560.)), ..Default::default() };
        let frame = ctx.run(input, |ctx| app.frame(ctx));
        assert!(frame.shapes.iter().any(|s| {
            matches!(&s.shape, Shape::Text(t) if t.galley.text() == tr("唤醒并启动"))
        }));
        app.perform(&asleep, Action::Hibernate);
        wait(&mut app)?;
        assert!(app.lib.instance(&app.current) == Some(&item) && app.runs.is_empty());
        assert!(app.settings.page_scope().is_none());

        // 开启双击编辑后，普通实例直接进设置；休眠实例必须先还原，且不依赖任何账号。
        let mut behavior = app.lib.behavior();
        behavior.double_click_edit = true;
        app.lib.set_behavior(behavior)?;
        app.lib.accounts.clear();
        assert!(app.double_click_action(&item) == Action::Settings);
        app.start_hibernation(item.clone(), tasks::AfterWake::None)?;
        wait(&mut app)?;
        let asleep = app.lib.instance(&item.id).unwrap().clone();
        let action = app.double_click_action(&asleep);
        assert!(action == Action::WakeAndEdit);
        app.perform(&asleep, action);

        // 在主线程接收完成通知前切换选中行，设置仍须指向双击时的目标。
        app.select_instance("模组测试");
        wait(&mut app)?;
        assert_eq!(app.settings.page_scope(), Some(item.id.as_str()));
        assert!(app.authorizing.is_none() && app.runs.is_empty());
        Ok(())
    }

    #[test]
    fn palette_uses_selected_instance() -> Result<()> {
        // 使用离线临时实例验证命令面板焦点和按键导航落在当前选择的实例。
        let tmp = tempfile::tempdir()?;
        let mut app = sidebar_fixture(tmp.path())?;
        app.select_instance("模组测试");
        let item = app.lib.instance(&app.current).unwrap().clone();
        let ctx = app.ctx.clone();
        let key = |key, modifiers| Event::Key {
            key, physical_key: None, pressed:true, repeat:false, modifiers,
        };
        let frame = |app: &mut Launcher, events| {
            let input = RawInput { screen_rect: Some(rect(0.,0.,850.,580.)), events, ..Default::default() };
            let _ = ctx.run(input, |ctx| app.frame(ctx));
        };
        frame(&mut app,vec![key(Key::K,Modifiers::COMMAND)]);
        assert!(app.palette.is_some());
        frame(&mut app,vec![]);
        frame(&mut app,vec![key(Key::Enter,Modifiers::NONE)]);
        assert!(app.palette.is_none());
        assert_eq!(app.settings.page_scope(),Some(item.id.as_str()));
        assert!(app.runs.is_empty());
        Ok(())
    }

    #[test]
    fn filtered_instance_never_exposes_actions() -> Result<()> {
        // 直接检查绘制出的操作，覆盖有结果、零结果、撤销筛选三种状态，不启动真实游戏。
        let tmp = tempfile::tempdir()?;
        let mut app = sidebar_fixture(tmp.path())?;
        app.select_instance("原版存档");
        let ctx = app.ctx.clone();
        let has_launch = |app: &mut Launcher| {
            let input = RawInput {
                screen_rect: Some(rect(0., 0., 790., 560.)),
                ..Default::default()
            };
            let frame = ctx.run(input, |ctx| app.frame(ctx));
            let count = |label: &str| {
                frame.shapes.iter().filter(|shape| {
                    matches!(&shape.shape, Shape::Text(text) if text.galley.text() == label)
                }).count()
            };
            // 同一帧只允许一个空结果提示，清空只来自左侧搜索框，不在正文另设入口。
            assert_eq!(
                count(tr("没有匹配的实例")),
                usize::from(app.sidebar.match_count == 0)
            );
            assert_eq!(count(tr("清除筛选")), 0);
            count(tr("离线启动")) > 0
        };
        app.filter = "模组".into();
        assert!(!has_launch(&mut app));
        assert_eq!(app.sidebar.match_count, 1);
        app.filter = "无匹配项".into();
        assert!(!has_launch(&mut app));
        assert_eq!(app.sidebar.match_count, 0);
        app.clear_instance_filters();
        assert!(has_launch(&mut app));
        assert_eq!(app.current, "原版存档");
        // 主动跟随目标时仅清除遮住它的分组，匹配目标的搜索条件仍保留。
        app.sidebar.group = Some("工作组".into());
        // 两份测试实例都使用原版加载器，按唯一的游戏版本区分它们。
        app.filter = "1.20.1".into();
        app.reveal_instance("原版存档");
        assert!(app.sidebar.group.is_none());
        assert_eq!(app.filter, "1.20.1");
        app.reveal_instance("模组测试");
        assert!(app.filter.is_empty());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn instance_switch_keeps_controls_still_and_reverses() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut app = sidebar_fixture(tmp.path())?;
        let ctx = app.ctx.clone();
        let first = app.lib.instances[0].clone();
        let second = app.lib.instances[1].clone();
        app.select_instance(&first.id);
        // 复用实际的列表和工作区布局，取侧栏唯一选中块的位置以及交给画笔的转场请求。
        let frame = |app: &mut Launcher, time| {
            liquid::begin_frame(&ctx, true);
            let output = ctx.run(RawInput {
                time: Some(time),
                screen_rect: Some(rect(0., 0., 1040., 720.)),
                ..Default::default()
            }, |ctx| app.frame(ctx));
            let marker = output.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Rect(r) if r.fill == SELECTED && r.rect.left() < 30. => Some(r.rect.top()),
                _ => None,
            });
            (marker.unwrap(), liquid::take_transition(&ctx))
        };
        frame(&mut app, 0.);
        let start = frame(&mut app, 1.).0;
        app.perform(&second, Action::Select);
        let (from, plan) = frame(&mut app, 1.01);
        let plan = plan.unwrap();
        assert_eq!(plan.lift, 0.);
        assert!(plan.area.left() > 200. && plan.area.top() >= 52.);
        assert_eq!(start, from);
        let halfway = frame(&mut app, 1.09).0;
        assert!(halfway > start && halfway < start + INSTANCE_STEP);
        // 同一时刻折返不会改变选中块的位置，短暂浏览也不会覆盖已保存的选择。
        app.perform(&first, Action::Select);
        assert_eq!(frame(&mut app, 1.09).0, halfway);
        assert_eq!(frame(&mut app, 1.4).0, start);
        assert_eq!(app.lib.last(), first.id);
        app.perform(&second, Action::Select);
        app.sidebar.pending_selection.as_mut().unwrap().1 = Instant::now();
        frame(&mut app, 1.5);
        assert_eq!(app.lib.last(), second.id);
        Ok(())
    }

    #[test]
    fn cross_group_drop_uses_pointer() -> Result<()> {
        // 在原有离线侧栏中补足三组，只有首行置顶，用真实拖放事件同时验证分组、置顶和插入方向。
        let temp = tempfile::tempdir()?;
        let mut app = sidebar_fixture(temp.path())?;
        let third = temp.path().join("instances/第三行");
        std::fs::create_dir_all(third.join(".minecraft"))?;
        library::stage_mmc(&third, "第三行", &library::component_index("1.21.1", "", "")?)?;
        app.lib.scan()?;
        for (id, group) in [("原版存档", "A"), ("模组测试", "B"), ("第三行", "C")] {
            let item = app.lib.instance(id).unwrap().clone();
            app.lib.place(&item, |placement| {
                placement.group = group.into();
                placement.pinned = group == "A";
            })?;
        }
        let ctx = app.ctx.clone();
        let mut frame = |pos: Pos2, pressed: Option<bool>| {
            let mut events = vec![Event::PointerMoved(pos)];
            if let Some(pressed) = pressed {
                events.push(Event::PointerButton {
                    pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
                });
            }
            let input = RawInput { screen_rect: Some(rect(0., 0., 790., 560.)), events, ..Default::default() };
            let _ = ctx.run(input, |ctx| app.frame(ctx));
        };
        // 首行槽从 150 开始；抓住 C 顶部 10 像素处，放在 A 下半区，浮卡中心此时已落到 B。
        let start = pos2(160., 150. + 2. * INSTANCE_STEP + 10.);
        let end = pos2(160., 150. + 50.);
        frame(start, None);
        frame(start, Some(true));
        frame(end, None);
        frame(end, Some(false));
        let placement = app.lib.placement(app.lib.instance("第三行").unwrap());
        assert_eq!(placement.group, "A");
        assert!(placement.pinned && placement.rank == Some(1));
        Ok(())
    }

    #[test]
    fn instance_drag_preview_follows_pointer() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut app = sidebar_fixture(tmp.path())?;
        let ctx = app.ctx.clone();
        let source = app.lib.instances[0].clone();
        let neighbor = app.lib.instances[1].label().to_owned();
        let mut positions = Vec::new();
        let mut travel = Vec::new();
        // 从行右侧按下，验证松手时仍保持抓取位置，随后平滑滑向空位。
        let mut frame = |pos: Pos2, pressed: Option<bool>| {
            let mut events = vec![Event::PointerMoved(pos)];
            if let Some(pressed) = pressed {
                events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
            let input = RawInput {
                screen_rect: Some(rect(0., 0., 790., 560.)),
                events,
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| app.frame(ctx));
            // 窄窗封面标题从约 239 像素处开始，可能与侧栏同名。按实际行标题字号区分，
            // 拖动卡片越出侧栏边界后仍应计入，重复绘制的原行也不能漏掉。
            let row_title = |text: &epaint::TextShape| {
                text.galley.job.sections.first().is_some_and(|section| {
                    section.format.font_id.size == face(14., false).size
                })
            };
            // 从真实画面读取相邻实例的标题位置，验证经过中间帧且松手后不会跳回旧位置。
            let y = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Text(text) if text.galley.text() == neighbor && row_title(text) => {
                        Some(text.pos.y)
                    }
                    _ => None,
                })
                .expect("邻居行保持可见");
            positions.push(y);
            let titles: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(text)
                        if text.galley.text() == source.label() && row_title(text) =>
                    {
                        Some(text.pos)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(titles.len(), 1, "落位期间只显示一张实例卡片");
            travel.push(titles[0]);
            output.shapes.iter().find_map(|shape| match &shape.shape {
                // 同时检查底色和边框的透明度，避免只淡化原地占位行。
                Shape::Rect(r)
                    if r.fill == PANEL.gamma_multiply(0.60)
                        && r.stroke.color == OUTLINE.gamma_multiply(0.60)
                        && r.rect.height() == 56.
                        && r.rect.width() > 150. =>
                {
                    Some(r.rect.min)
                }
                _ => None,
            })
        };
        let start = pos2(160., 180.);
        assert!(frame(start, None).is_none());
        assert!(frame(start, Some(true)).is_none());
        let a = frame(pos2(160., 236.), None).expect("拖动时显示实例预览");
        let end = pos2(180., 254.);
        let b = frame(end, None).expect("移到下一行仍应显示预览");
        assert!((a.x - 11.).abs() < 2. && (a.y - 208.).abs() < 2.);
        assert_eq!(b - a, vec2(20., 18.));
        assert_eq!(frame(end, Some(false)), Some(b));
        for _ in 0..12 {
            frame(end, None);
        }
        // 松手后即使鼠标不再移动，卡片也会自行减速，且重排当帧位置连续。
        assert_eq!(travel[3], travel[4]);
        let last = *travel.last().unwrap();
        assert!(
            last.x < travel[6].x && travel[6].x < travel[4].x,
            "{travel:?}"
        );
        assert!((last - travel[0] - vec2(0., INSTANCE_STEP)).length() < 1.);
        let original = positions[0];
        let final_y = original - INSTANCE_STEP;
        assert!(
            positions[3] < original && positions[3] > final_y,
            "{positions:?}"
        );
        assert!(
            positions.windows(2).all(|pair| pair[1] <= pair[0]),
            "{positions:?}"
        );
        assert!(
            (positions.last().unwrap() - final_y).abs() < 1.,
            "{positions:?}"
        );
        // 预览层不能拦截下方目标行的松手事件。
        assert_eq!(app.lib.placement(&source).rank, Some(1));
        Ok(())
    }

    #[test]
    fn compact_sidebar_keeps_instance_target() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut app = sidebar_fixture(tmp.path())?;
        let ctx = app.ctx.clone();
        app.select_instance("原版存档");
        app.catalog.items = vec![json!({"id":"1.21.1","type":"release"})];
        let frame = |app: &mut Launcher, click: Option<Pos2>| {
            let mut input = RawInput {
                screen_rect: Some(rect(0., 0., 790., 560.)),
                ..Default::default()
            };
            if let Some(pos) = click {
                input.events.push(Event::PointerMoved(pos));
                for pressed in [true, false] {
                    input.events.push(Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    });
                }
            }
            let output = ctx.run(input, |ctx| app.frame(ctx));
            output
                .shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    Shape::Text(t) => Some((
                        t.galley.text().to_owned(),
                        t.visual_bounding_rect().center(),
                    )),
                    _ => None,
                })
                .collect::<HashMap<_, _>>()
        };
        // 限定点击真实文字中心，避免测试在控件挤出屏幕或标题被意外截断时继续通过。
        frame(&mut app, None);
        // 点击标题栏齿轮，验证全局设置复用主画布，返回后恢复首页。
        frame(&mut app, Some(pos2(628., 26.)));
        let global = frame(&mut app, None);
        assert_eq!(app.settings.page_scope(), Some(""));
        assert!(global.contains_key("全局设置") && global.contains_key("游戏偏好"));
        assert!(!global.contains_key("模组管理"));
        assert!(ctx.memory(|m| {
            !m.layer_ids()
                .any(|layer| layer.order == Order::Middle && m.areas().is_visible(&layer))
        }));
        frame(&mut app, Some(pos2(29., 26.)));
        let first = frame(&mut app, None);
        // 从首页进入设置后，主画布只显示设置栏目，不应留下被遮挡的实例库按钮或独立窗口。
        frame(&mut app, Some(first["实例设置"]));
        let settings = frame(&mut app, None);
        assert_eq!(app.settings.page_scope(), Some("原版存档"));
        assert!(settings.contains_key("游戏偏好") && !settings.contains_key("模组管理"));
        assert!(ctx.memory(|m| {
            !m.layer_ids()
                .any(|layer| layer.order == Order::Middle && m.areas().is_visible(&layer))
        }));
        // 原版实例在设置内选加载器。仅验证导航，不选择加载器或提交安装。
        frame(&mut app, Some(settings["模组"]));
        // 首次打开时目录由后台扫描，等待真实入口出现，避免机器负载影响点击时机。
        let sources = |app: &mut Launcher| {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let output = frame(app, None);
                if output.contains_key("Modrinth") || Instant::now() >= deadline {
                    break output;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let local = sources(&mut app);
        frame(&mut app, Some(local["Modrinth"]));
        let online = frame(&mut app, None);
        assert!(online.contains_key("选择模组加载器") && online.contains_key("实例设置"));
        assert_eq!(app.page, Page::Library);
        assert!(app.mods.is_none());
        frame(&mut app, Some(pos2(29., 26.)));
        let installed = sources(&mut app);
        assert!(installed.contains_key("Modrinth"));
        assert_eq!(app.settings.page_scope(), Some("原版存档"));
        // 点击主标题栏返回，原选择与首页操作区应一起恢复。
        frame(&mut app, Some(pos2(29., 26.)));
        assert_eq!(app.settings.page_scope(), None);
        assert_eq!(app.current, "原版存档");
        let home = frame(&mut app, None);
        // 运行配置应直接定位内存编辑区，按 Esc 只退出设置，不能触发实例库的其他操作。
        frame(&mut app, Some(home["内存分配"]));
        let memory = frame(&mut app, None);
        assert!(memory.contains_key("内存与 JVM") && !memory.contains_key("游戏偏好"));
        let escape = Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let input = RawInput {
            screen_rect: Some(rect(0., 0., 790., 560.)),
            events: vec![escape],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.frame(ctx));
        assert_eq!(app.settings.page_scope(), None);
        let home = frame(&mut app, None);
        frame(&mut app, Some(home["模组管理"]));
        assert_eq!(app.page, Page::Mods(None));
        let mods = frame(&mut app, None);
        let target = mods["1.21.1"];
        assert!(target.x < 60.);
        frame(&mut app, Some(target));
        assert_eq!(app.current, "模组测试");
        assert!(app.runs.is_empty() && app.authorizing.is_none());
        assert_eq!(app.mods.as_ref().map(|w| w.id.as_str()), Some("模组测试"));
        let tools = frame(&mut app, None);
        frame(&mut app, Some(tools["添加实例"]));
        let catalog = frame(&mut app, None);
        assert_eq!(app.page, Page::Vanilla);
        assert!(catalog.contains_key("导入实例") && catalog.contains_key("正式版"));
        // 点击版本进入窄屏第二步，选中加载器只更新面板，不能启动下载或改动原实例。
        frame(&mut app, Some(catalog["1.21.1"]));
        let editor = frame(&mut app, None);
        assert!(editor.contains_key("安装原版"));
        frame(&mut app, Some(editor["Fabric"]));
        let selected = frame(&mut app, None);
        assert!(selected.contains_key("安装 Fabric"));
        assert!(!app.downloads.pending() && app.transfer.is_none());
        assert_eq!(app.current, "模组测试");
        Ok(())
    }
}
