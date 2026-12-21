//! 常驻实例索引、游戏管理区。所有入口按实例标识定位操作目标。
use super::*;
use crate::locale::tr;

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

impl Launcher {
    /// 添加实例的四个来源与项目详情共用固定图标栏，切换来源时正文原点保持不变。
    pub(super) fn compact_index(&self, page: Page, width: f32) -> bool {
        matches!(page, Page::Vanilla | Page::Packs(_))
            || (width < 952. && matches!(page, Page::Mods(_)))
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
        let live = self
            .runs
            .get(id)
            .filter(|p| p.options.record_time)
            .and_then(|p| p.started)
            .map_or(0, |start| start.elapsed().as_secs());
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
    pub(super) updates: Option<super::pack_check::Check>,
    pub(super) reveal: bool,
    // 框架的双击只比较时间，另外核对上次点击的行，避免跨控件连点误启动。
    pub(super) last_click: Option<(Id, f64)>,
    // 落位只保留实例标识和松手时的几何信息，不复制实例、图标或封面。
    pub(super) landing: Option<Landing>,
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
    Stop,
    Mods,
    Settings,
    Folder,
    Logs,
    Rename,
    Repair,
    History,
    Export,
    Remove,
}

/// 菜单栏、右键菜单和工具栏的更多菜单共用同一组动作及禁用规则。
#[derive(Clone, Copy, PartialEq)]
enum ShelfMenu {
    All,
    More,
    Instance,
    Manage,
    Files,
}

// 排序使用含上下留白的整行高度。预览、滚动和落点均以同一个行距计算。
const INSTANCE_STEP: f32 = 60.;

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
    fn new(source: usize, center: f32, items: &[&Instance], lib: &Library) -> Self {
        // 以卡片中心越过原行边界为换位时机。列表尾部空白也能放到末尾。
        let position = center / INSTANCE_STEP;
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
    // 键盘动作只属于最前面的界面，避免弹窗回车触发后台启动。
    pub(super) fn library_keys(&self, ui: &Ui) -> bool {
        accepts_shortcuts(ui)
            && !ui.ctx().wants_keyboard_input()
            && ui.is_enabled()
            && self.rename.is_none()
            && self.export.is_none()
            && self.history.is_none()
            && self.upgrade.is_none()
            && !self.running_open
            && self.diagnoses.is_empty()
            && self.remove.is_none()
            && self.sidebar.edit.is_none()
            && self.sidebar.updates.is_none()
            && self.preview.is_none()
            && self.before_download.is_none()
            && self.warnings.is_empty()
            && self.manual.is_empty()
    }

    fn allowed(&self, item: &Instance, action: Action) -> bool {
        match action {
            Action::Launch => self.can_launch(item) || self.runs.contains_key(&item.id),
            Action::Stop => self.runs.get(&item.id).and_then(Play::stop_label).is_some(),
            Action::Mods => !self.in_use(&item.id) && !self.history_busy(&item.id),
            Action::Settings | Action::Folder => !self.history_busy(&item.id),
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
        self.leave_transfer();
        // 目录、日志和设置都可以在当前页面打开，避免意外清掉正在浏览的模组详情。
        let change = self.current != item.id;
        if matches!(
            action,
            Action::Select | Action::Launch | Action::Mods | Action::Rename | Action::Remove
        ) && change
        {
            self.select_instance(&item.id);
        }
        match action {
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
            Action::Desktop => {
                let result = crate::shortcut::create(item);
                if self.report(result).is_some() {
                    self.notice = Some((
                        tr("已创建桌面快捷方式").into(),
                        Instant::now() + Duration::from_secs(3),
                    ));
                }
            }
            Action::Check => self.check_pack(item),
            Action::Select
                if matches!(self.page, Page::Mods(_)) && change && !self.in_use(&item.id) =>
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

    // 常用动作排在上半部，回收实例放在单独的危险操作区，仍需原有二次确认。
    fn instance_menu(&self, ui: &mut Ui, item: &Instance, menu: ShelfMenu) -> Option<Action> {
        ui.set_width(218.);
        ui.spacing_mut().item_spacing.y = 2.;
        let mut result = None;
        for (op, key, name) in [
            (Action::Launch, "play", tr("启动游戏")),
            (Action::Mods, "mods", tr("模组管理")),
            (Action::Settings, "settings", tr("实例设置")),
            (Action::Logs, "terminal", tr("实时日志")),
            (Action::Folder, "folder", tr("打开游戏目录")),
            (Action::Rename, "edit", tr("重命名")),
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
            // 同一动作只出现一次；“更多”排除工具栏已经直接提供的入口。
            let group = match op {
                Action::Launch
                | Action::Settings
                | Action::Rename
                | Action::Pin
                | Action::Group
                | Action::Bind
                | Action::Desktop
                | Action::Remove => ShelfMenu::Instance,
                Action::Mods | Action::Check | Action::Repair | Action::History => {
                    ShelfMenu::Manage
                }
                _ => ShelfMenu::Files,
            };
            if menu == ShelfMenu::More {
                if matches!(
                    op,
                    Action::Launch
                        | Action::Mods
                        | Action::Settings
                        | Action::Logs
                        | Action::Folder
                ) {
                    continue;
                }
            } else if menu != ShelfMenu::All && menu != group {
                continue;
            }
            if op == Action::Remove || (menu == ShelfMenu::All && op == Action::Rename) {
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
                area,
                focus,
                if danger {
                    Color32::from_rgb(80, 43, 48)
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

    /// 常驻索引与右侧工作区在同一帧完成选择，切换后所有动作立即引用新目标。
    pub(super) fn library_layout(&mut self, ui: &mut Ui, area: Rect) -> (Rect, f32) {
        if self.library_keys(ui) && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::N)) {
            self.switch(Page::Vanilla);
        }
        // 浏览详情时把实例名称占用的空间交给正文。返回目录后沿用原筛选和选中项。
        let compact = self.compact_index(self.page, area.width());
        let width = if area.width() < 952. {
            218.
        } else {
            (area.width() * 0.245).min(area.width() - 730.).min(306.)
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
        let icon = centered(
            if compact {
                row.center() - vec2(0., 6.)
            } else {
                row.left_center() + vec2(26., 0.)
            },
            if compact { 23. } else { 31. },
        );
        // 用户放在图标库中的实例 PNG 优先，同一个纹理也用于跟随鼠标的拖动预览。
        if let Some(texture) = super::cover::instance_icon(ui, &self.lib, item) {
            Image::new((texture.id(), texture.size_vec2()))
                .fit_to_exact_size(icon.size())
                .corner_radius(5)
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
            let spot = centered(icon.right_top(), 14.);
            ui.painter().circle_filled(spot.center(), 8., SURFACE);
            glyph(ui, "pushpin", spot, MINT);
        }
        if compact {
            // 同加载器仍可按版本区分，完整名称与版本在悬停时显示。
            line(
                ui,
                rect(row.left(), row.bottom() - 19., row.width(), 17.),
                &item.version,
                12.,
                false,
                if selected { MINT } else { MUTED },
                Align::Center,
            );
            true
        } else {
            let left = row.left() + 51.;
            let width = row.right() - left - 24.;
            let measured = line(
                ui,
                rect(left, row.top() + 7., width, 21.),
                item.label(),
                14.,
                selected,
                if selected { MINT } else { TEXT },
                Align::Min,
            );
            let label = if item.extra_lite.is_some() {
                "Forge + LiteLoader"
            } else {
                loader_title(&item.loader)
            };
            let details = if item.label().contains(&item.version) {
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
                ui.painter()
                    .circle_filled(row.right_center() - vec2(14., 0.), 3.5, MINT);
            } else if selected {
                glyph(
                    ui,
                    "forward",
                    centered(row.right_center() - vec2(14., 0.), 14.),
                    MINT,
                );
            }
            measured >= width - 5.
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
        preview.painter().add(shadow.as_shape(card, 9));
        preview.painter().rect(
            card,
            9,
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

    fn instance_index(&mut self, ui: &mut Ui, side: Rect, compact: bool) {
        let (x, y, w) = (side.left() + 14., side.top() + 13., side.width() - 28.);
        let library = self.page == Page::Library;
        let keys = library && self.library_keys(ui);
        let (list, submit) = if compact {
            (side.shrink2(vec2(6., 10.)), false)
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
                let zone = rect(x, y, w - 66., 30.);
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
            line(
                ui,
                rect(x + 3., y, w - if groups { 90. } else { 75. }, 30.),
                &caption,
                15.,
                true,
                TEXT,
                Align::Min,
            );
            let sort = btn(
                ui,
                rect(x + w - 62., y, 30., 30.),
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
                rect(x + w - 30., y, 30., 30.),
                "refresh",
                "",
                tr("刷新实例  F5"),
                Tone::Tab,
            )
            .clicked()
                || (keys && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)))
            {
                let result = self.lib.scan();
                if self.report(result).is_some() {
                    self.instances_changed();
                    // 网络恢复后可以直接刷新，已缓存的图片继续从本地读取。
                    self.covers.refresh();
                    self.sidebar.reveal = true;
                }
            }
            let edit = search_field(
                ui,
                rect(x, y + 39., w, 34.),
                "library-search",
                &mut self.filter,
                tr("搜索实例、版本"),
                library,
            );
            if edit.changed() {
                self.sidebar.reveal = true;
            }
            let submit = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let display = self.time_display(Some(&self.current));
            let footer = if display.show_total && self.lib.instances.len() > 1 {
                48.
            } else {
                10.
            };
            let list = Rect::from_min_max(
                pos2(x - 4., y + 85.),
                pos2(x + w + 4., side.bottom() - footer),
            );
            if footer > 10. {
                let sum = self
                    .lib
                    .instances
                    .iter()
                    .fold(0_u64, |n, v| n.saturating_add(self.seconds(&v.id)));
                ui.painter()
                    .hline(x..=x + w, list.bottom() + 2., Stroke::new(1.0_f32, DIVIDER));
                clock_label(
                    ui,
                    rect(x + 4., list.bottom() + 3., w - 8., 43.),
                    "",
                    &format!("{}   {}", tr("总时长"), time_label(sum, display.hours_only)),
                    tr("所有实例的游戏总时长"),
                    MUTED,
                );
            }
            (list, submit)
        };
        // 筛选只改变可见行。真正选中或双击后才切换实例，不让搜索隐式改动启动目标。
        let needle = if compact {
            String::new()
        } else {
            self.filter.trim().to_lowercase()
        };
        let mut items: Vec<_> = self
            .lib
            .instances
            .iter()
            .filter(|v| {
                (compact
                    || self
                        .sidebar
                        .group
                        .as_ref()
                        .is_none_or(|group| group == &self.lib.placement(v).group))
                    && (needle.is_empty()
                        || v.label().to_lowercase().contains(&needle)
                        || self.lib.placement(v).group.to_lowercase().contains(&needle)
                        || v.version.to_lowercase().contains(&needle)
                        || loader_title(&v.loader).to_lowercase().contains(&needle)
                        || v.loader_version.to_lowercase().contains(&needle))
            })
            .collect();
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
        if items.is_empty() {
            if compact {
                return;
            }
            line(
                ui,
                rect(x, list.top() + 12., w, 30.),
                if self.lib.instances.is_empty() {
                    tr("暂无实例")
                } else {
                    tr("没有匹配的实例")
                },
                14.,
                false,
                MUTED,
                Align::Center,
            );
            return;
        }
        let index = items.iter().position(|v| v.id == self.current);
        let mut chosen = None;
        if submit {
            chosen = Some((0, Action::Select));
        }
        if keys && !submit {
            let delta = ui.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::ArrowDown) as i32
                    - i.consume_key(Modifiers::NONE, Key::ArrowUp) as i32
            });
            if delta != 0 {
                let next = index.map_or(0, |n| {
                    n.saturating_add_signed(delta as isize).min(items.len() - 1)
                });
                self.sidebar.reveal = true;
                chosen = Some((next, Action::Select));
            } else if let Some(n) = index {
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F2)) {
                    chosen = Some((n, Action::Rename));
                } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    chosen = Some((n, Action::Launch));
                }
            }
        }
        let mut nested = ui.new_child(UiBuilder::new().max_rect(list).id_salt("index-rows"));
        nested.spacing_mut().item_spacing.y = 0.;
        let mut scroll = ScrollArea::vertical().auto_shrink([false, false]);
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
            let id = ui.id();
            let row_id = |item: &Instance| id.with(("instance", &item.uuid));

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
                let center = if ui.rect_contains_pointer(list) {
                    pointer.y - payload.offset.y + payload.size.y * 0.5 - area.top()
                } else {
                    (source as f32 + 0.5) * INSTANCE_STEP
                };
                let plan = Reorder::new(source, center, &items, &self.lib);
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
                        9,
                        MINT.gamma_multiply(0.055),
                        Stroke::new(1_f32, MINT.gamma_multiply(0.38)),
                        StrokeKind::Inside,
                    );
                }
                Some(plan)
            } else {
                None
            };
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
                // 展开和图标模式共用实例标识，切换时选中底色从当前位置继续变化。
                liquid::rail_item(ui, &r, row, selected);
                let truncated = self.paint_instance_row(ui, row, item, compact, selected, active);
                if r.clicked() {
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
                    chosen = Some((
                        n,
                        if double && self.lib.behavior().double_click_edit {
                            Action::Settings
                        } else if double {
                            Action::Launch
                        } else {
                            Action::Select
                        },
                    ));
                }
                r.context_menu(|ui| {
                    if let Some(op) = self.instance_menu(ui, item, ShelfMenu::All) {
                        chosen = Some((n, op));
                    }
                });
                // 多库中的实例可能完全同名，悬停时用实际路径区分，不展示内部目录标识。
                let show_path = !self.lib.folders().extra.is_empty() || item.id.contains('/');
                if truncated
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
                    let status = self.runs.get(&item.id).map_or("", |p| p.label());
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
            self.perform(&item, op);
        }
    }

    pub(super) fn home(&mut self, ui: &mut Ui, area: Rect) {
        // 顶栏与下载状态栏各自占用固定高度。小窗先压缩风景区，常用动作整行保留。
        let pad = if area.height() < 590. { 16. } else { 22. };
        let view = Rect::from_min_max(area.min + vec2(pad, 52. + pad), area.max - Vec2::splat(pad));
        let Some(item) = self.lib.instance(&self.current).cloned() else {
            scene(ui, "valley", view);
            let x = view.left() + 30.;
            let y = view.center().y - 45.;
            line(
                ui,
                rect(x, y, view.width() - 60., 40.),
                tr("创建第一个实例"),
                30.,
                true,
                TEXT,
                Align::Min,
            );
            if btn(
                ui,
                rect(x, y + 56., 128., 39.),
                "add",
                tr("添加实例"),
                "",
                Tone::Primary,
            )
            .clicked()
            {
                self.switch(Page::Vanilla);
            }
            if btn(
                ui,
                rect(x + 140., y + 56., 116., 39.),
                "folderAdd",
                tr("导入实例"),
                tr("选择 .zip、.mrpack 或 MMC 实例配置，也可直接拖入实例目录"),
                Tone::Glass,
            )
            .clicked()
            {
                self.choose_pack();
            }
            return;
        };
        let tight = view.height() < 500.;
        let bottom = if tight { 178. } else { 218. };
        let controls = if tight { 56. } else { 68. };
        let cover = rect(
            view.left(),
            view.top(),
            view.width(),
            (view.height() - bottom - controls).min(440.),
        );
        self.instance_cover(ui, cover, &item);
        let tools = rect(cover.left(), cover.bottom(), cover.width(), controls);
        if self.lib.behavior().menu_bar {
            // 菜单模式沿用原操作栏高度，按用途分组，键盘导航交给菜单组件。
            let mut bar = ui.new_child(
                UiBuilder::new()
                    .id_salt("instance-menu-bar")
                    .max_rect(tools.shrink2(vec2(0., (tools.height() - 36.) / 2.))),
            );
            bar.spacing_mut().interact_size.y = 32.;
            let english = crate::locale::english();
            egui::MenuBar::new().ui(&mut bar, |ui| {
                for (group, zh, en) in [
                    (ShelfMenu::Instance, "实例", "Instance"),
                    (ShelfMenu::Manage, "管理", "Manage"),
                    (ShelfMenu::Files, "文件", "Files"),
                ] {
                    ui.menu_button(if english { en } else { zh }, |ui| {
                        if let Some(action) = self.instance_menu(ui, &item, group) {
                            self.perform(&item, action);
                        }
                    });
                }
            });
        } else {
            // 模组和实例设置保持在第一层，日志、目录与低频操作不挤占启动按钮。
            let gap = 8.;
            let width = (tools.width() - 36. - gap * 4.) / 4.;
            let h = if tight { 34. } else { 38. };
            let y = tools.center().y - h * 0.5;
            for (n, (op, key, title)) in [
                (Action::Mods, "mods", tr("模组管理")),
                (Action::Settings, "settings", tr("实例设置")),
                (Action::Logs, "terminal", tr("实时日志")),
                (Action::Folder, "folder", tr("游戏目录")),
            ]
            .into_iter()
            .enumerate()
            {
                let zone = rect(tools.left() + (width + gap) * n as f32, y, width, h);
                let mut child = ui.new_child(
                    UiBuilder::new()
                        .id_salt(("instance-action", key))
                        .max_rect(zone),
                );
                if !self.allowed(&item, op) {
                    child.disable();
                }
                if btn(&child, zone, key, title, "", Tone::Plain)
                    .on_disabled_hover_text(tr("请先关闭正在运行的实例"))
                    .clicked()
                {
                    self.perform(&item, op);
                }
            }
            let extra = btn(
                ui,
                rect(view.right() - 36., y, 36., h),
                "more",
                "",
                tr("更多实例操作"),
                Tone::Plain,
            );
            Popup::menu(&extra).show(|ui| {
                if let Some(action) = self.instance_menu(ui, &item, ShelfMenu::More) {
                    self.perform(&item, action);
                }
            });
        }
        // 文件入口与运行配置共用基线，一边直接定位目录，另一边直达设置页。
        let region = rect(view.left(), tools.bottom() + 2., view.width(), bottom - 2.);
        let split = region.center().x;
        let left = rect(
            region.left(),
            region.top(),
            region.width() * 0.5 - 12.,
            region.height(),
        );
        let right = rect(
            split + 12.,
            region.top(),
            region.width() * 0.5 - 12.,
            region.height(),
        );
        // 备份期间保留运行配置的显示，同时冻结能打开实例编辑器的快捷入口。
        let mut preferences = ui.new_child(UiBuilder::new().max_rect(left));
        if self.history_busy(&item.id) {
            preferences.disable();
        }
        self.environment(&mut preferences, left, &item);
        let mut shortcuts = ui.new_child(UiBuilder::new().max_rect(right));
        if self.history_busy(&item.id) {
            shortcuts.disable();
        }
        self.shortcuts(&mut shortcuts, right, &item);
    }

    fn instance_cover(&mut self, ui: &mut Ui, area: Rect, item: &Instance) {
        // 展示真实版本和加载器。长名称在编辑图标前截断，悬停可看全名。
        let mut cover = ui.new_child(UiBuilder::new().max_rect(area));
        if self.history_busy(&item.id) {
            cover.disable();
        }
        self.covers.show(&mut cover, area, item);
        let pad = if area.width() < 600. { 18. } else { 25. };
        let x = area.left() + pad;
        let launch = rect(
            area.right() - pad - 128.,
            area.bottom() - pad - 44.,
            128.,
            44.,
        );
        let span = launch.left() - x - 22.;
        let title = rect(x, area.bottom() - pad - 62., span - 34., 36.);
        let width = line(
            ui,
            title,
            item.label(),
            if area.width() < 600. { 25. } else { 32. },
            true,
            TEXT,
            Align::Min,
        );
        ui.interact(title, ui.id().with("full-title"), Sense::hover())
            .on_hover_text(item.label());
        let edit = rect(x + width + 3., title.center().y - 14., 28., 28.);
        if self.can_move_instance(item)
            && btn(ui, edit, "edit", "", tr("重命名  F2"), Tone::Tab).clicked()
        {
            self.perform(item, Action::Rename);
        }
        let mut label = if item.label().contains(&item.version) {
            format!("{} {}", loader_title(&item.loader), item.loader_version)
        } else {
            format!(
                "Minecraft {}   /   {} {}",
                item.version,
                loader_title(&item.loader),
                item.loader_version
            )
        };
        if let Some(build) = &item.extra_lite {
            label.push_str(&format!(" + LiteLoader {build}"));
        }
        let meta = rect(x, area.bottom() - pad - 21., span, 22.);
        line(
            ui,
            meta,
            &label,
            14.,
            false,
            Color32::from_rgb(211, 225, 231),
            Align::Min,
        );
        ui.interact(meta, ui.id().with("mc-detail"), Sense::hover())
            .on_hover_text(label);
        let display = self.time_display(Some(&item.id));
        if display.show_time || (display.show_total && self.lib.instances.len() == 1) {
            let value = time_label(self.seconds(&item.id), display.hours_only);
            let w = ui
                .painter()
                .layout_no_wrap(value.clone(), face(13., false), TEXT)
                .size()
                .x
                + 43.;
            let chip = rect(area.left() + 16., area.top() + 15., w, 26.);
            ui.painter()
                .rect_filled(chip, 7, Color32::from_black_alpha(150));
            clock_label(
                ui,
                chip.shrink2(vec2(9., 0.)),
                &item.id,
                &value,
                tr("游戏时长"),
                TEXT,
            );
        }
        // 独立绑定的玩家与顶栏全局账号可能不同。封面上显示实际启动身份并直接提供重新选择入口。
        if self.lib.placement(item).account.is_some() {
            let account = self.lib.launch_account(item);
            let label = account
                .as_ref()
                .map_or(tr("绑定账号不可用，请重新绑定。"), |a| {
                    a.name.as_str()
                });
            let width = (area.width() - 300.).clamp(86., 190.);
            let chip = rect(area.right() - 90. - width, area.top() + 13., width, 30.);
            if btn(
                ui,
                chip,
                if account.is_ok() { "user" } else { "notice" },
                label,
                tr("绑定账号"),
                Tone::Glass,
            )
            .clicked()
            {
                self.perform(item, Action::Bind);
            }
        }
        // 复用原启动按钮的尺寸，切换实例或启动状态时不挤压标题。按实例区分点击区域。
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
        } else if self.lib.launch_account(item).is_ok_and(Account::offline) {
            ("play", tr("离线启动"), tr("启动游戏  Enter"))
        } else {
            ("play", tr("启动游戏"), tr("启动游戏  Enter"))
        };
        if !self.allowed(item, Action::Launch) {
            child.disable();
        }
        if btn(&child, launch, key, text, tip, Tone::Primary)
            .on_disabled_hover_text(tr("实例或相关任务正在使用中"))
            .clicked()
        {
            self.perform(item, Action::Launch);
        }
    }

    fn environment(&mut self, ui: &mut Ui, area: Rect, item: &Instance) {
        line(
            ui,
            rect(area.left(), area.top(), area.width(), 30.),
            tr("运行配置"),
            16.,
            true,
            TEXT,
            Align::Min,
        );
        let java = self.lib.preferred(&item.id);
        let path = java.as_deref().map(|p| p.display().to_string());
        let runtime = java
            .as_deref()
            .map(|p| {
                p.parent()
                    .and_then(Path::parent)
                    .and_then(Path::file_name)
                    .and_then(|x| x.to_str())
                    .unwrap_or(tr("指定路径"))
            })
            .unwrap_or(tr("自动选择"));
        // 未指定内存时明确显示自动分配。读取失败保留进入修正页面的入口。
        let heap = match self
            .lib
            .jvm(&item.id)
            .and_then(|j| self.lib.jvm("").map(|global| j.effective(&global)))
        {
            Ok(options) => match options.memory.unwrap_or_default().mib {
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
        let panel = Rect::from_min_max(area.min + vec2(0., 38.), area.max);
        ui.painter().rect_filled(panel, 10, SURFACE);
        let h = panel.height() / 3.;
        for (i, (key, title, text)) in [
            ("java", "Java", runtime),
            ("memory", tr("内存分配"), heap.as_str()),
            ("screen", tr("游戏窗口"), screen.as_str()),
        ]
        .into_iter()
        .enumerate()
        {
            let row = rect(
                panel.left() + 3.,
                panel.top() + i as f32 * h,
                panel.width() - 6.,
                h,
            );
            let tip = if i == 0 {
                path.as_deref().unwrap_or(tr("选择 Java"))
            } else {
                title
            };
            let r = hit(ui, row, ("runtime", key), tip);
            if i > 0 {
                ui.painter().hline(
                    row.left() + 12. ..=row.right() - 12.,
                    row.top(),
                    Stroke::new(1.0_f32, DIVIDER),
                );
            }
            row_highlight(ui, row.shrink(2.), r.hovered() || r.has_focus(), HOVER);
            glyph(
                ui,
                key,
                centered(row.left_center() + vec2(21., 0.), 17.),
                MUTED,
            );
            line(
                ui,
                rect(row.left() + 40., row.top(), 62., h),
                title,
                14.,
                false,
                TEXT,
                Align::Min,
            );
            line(
                ui,
                rect(row.left() + 105., row.top(), row.width() - 138., h),
                text,
                13.,
                false,
                if r.hovered() { MINT } else { MUTED },
                Align::Max,
            );
            glyph(
                ui,
                "forward",
                centered(row.right_center() - vec2(17., 0.), 14.),
                MUTED,
            );
            if r.clicked() {
                use crate::settings::Page as SettingsPage;
                let target = [SettingsPage::Java, SettingsPage::Jvm, SettingsPage::Game][i];
                self.open_settings(&item.id, Some(target));
            }
        }
    }

    pub(super) fn folder(&mut self, path: &Path) {
        let result = std::fs::create_dir_all(path).and_then(|()| open::that_detached(path));
        if let Err(error) = result {
            self.warn(format!("无法打开目录，{error}"));
        }
    }

    fn shortcuts(&mut self, ui: &mut Ui, area: Rect, inst: &Instance) {
        line(
            ui,
            rect(area.left(), area.top(), area.width(), 30.),
            tr("快捷目录"),
            16.,
            true,
            TEXT,
            Align::Min,
        );
        let panel = Rect::from_min_max(area.min + vec2(0., 38.), area.max);
        let size = (panel.size() - Vec2::splat(8.)) * 0.5;
        for (n, (key, title, dir)) in [
            ("world", tr("存档"), "saves"),
            ("chest", tr("资源包"), "resourcepacks"),
            ("camera", tr("截图"), "screenshots"),
            ("book", tr("日志"), "logs"),
        ]
        .into_iter()
        .enumerate()
        {
            let zone = Rect::from_min_size(
                panel.min
                    + vec2(
                        (n % 2) as f32 * (size.x + 8.),
                        (n / 2) as f32 * (size.y + 8.),
                    ),
                size,
            );
            let path = inst.game_dir().join(dir);
            let r = hit(ui, zone, ("shortcut", key), &path.display().to_string());
            let active = r.hovered() || r.has_focus();
            ui.painter()
                .rect_filled(zone, 10, if active { HOVER } else { SURFACE });
            let icon = if size.x < 135. { 26. } else { 33. };
            glyph(
                ui,
                key,
                centered(zone.left_center() + vec2(icon * 0.5 + 13., 0.), icon),
                TEXT,
            );
            line(
                ui,
                rect(
                    zone.left() + icon + 22.,
                    zone.top(),
                    size.x - icon - 28.,
                    size.y,
                ),
                title,
                14.,
                false,
                TEXT,
                Align::Min,
            );
            if active && size.x > 140. {
                glyph(
                    ui,
                    "open",
                    centered(zone.right_top() + vec2(-15., 15.), 14.),
                    MINT,
                );
            }
            if r.clicked() {
                self.folder(&path);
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
            // 从真实画面读取相邻实例的标题位置，验证经过中间帧且松手后不会跳回旧位置。
            let y = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Text(text) if text.galley.text() == neighbor && text.pos.x < 240. => {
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
                        if text.galley.text() == source.label() && text.pos.x < 240. =>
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
        frame(&mut app, Some(settings["Mod"]));
        let local = frame(&mut app, None);
        frame(&mut app, Some(local["下载模组"]));
        let online = frame(&mut app, None);
        assert!(online.contains_key("选择模组加载器") && online.contains_key("实例设置"));
        assert_eq!(app.page, Page::Library);
        assert!(app.mods.is_none());
        frame(&mut app, Some(pos2(29., 26.)));
        let installed = frame(&mut app, None);
        assert!(installed.contains_key("下载模组"));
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
