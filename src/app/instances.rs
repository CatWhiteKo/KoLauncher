//! 运行状态、控制台和回收操作以实例目录标识关联，重命名或切换账号不会串到其他进程。
use super::*;
use crate::io::RecycleIssue;
use crate::locale::tr;
use std::sync::Arc;

/// 重试始终沿用确认时的快照。取消、目标变化或回收完成都会一起清除等待状态。
pub(super) struct Removal {
    pub(super) item: Instance,
    stage: RemovalStage,
}

#[derive(Clone, Copy)]
enum RemovalStage {
    Confirm,
    // 给后台读取、系统扫描和资源管理器留出释放句柄的时间，不阻塞界面线程。
    Waiting(Instant),
    Blocked(RecycleIssue),
}

impl Removal {
    pub(super) fn new(item: Instance) -> Self {
        Self {
            item,
            stage: RemovalStage::Confirm,
        }
    }
}

type LogLine = (u64, bool, Arc<str>);

pub(crate) struct LogView {
    pub id: String,
    filter: String,
    // 暂停只冻结读者的快照。后台持续排空管道，避免 Java 因输出过多卡住。
    frozen: Option<(Arc<()>, Vec<LogLine>)>,
    follow: bool,
    // 只过滤展示内容，切换后仍能恢复同一份原始日志。
    issues_only: bool,
}

impl LogView {
    /// 嵌入设置的日志视图跨启动轮次存活；更换进程或其他窗口清空后立即解除旧冻结。
    fn sync_console(&mut self, console: Option<&game::Console>) {
        if self.frozen.as_ref().is_some_and(|(generation, _)| {
            !console.is_some_and(|current| current.owns_snapshot(generation))
        }) {
            self.frozen = None;
            self.follow = true;
        }
    }

    // 暂停和清空依据未筛选的快照；只克隆共享文本引用，后续匹配无需持有控制台锁。
    fn snapshot(&self, console: Option<&game::Console>) -> Vec<LogLine> {
        match &self.frozen {
            Some((_, lines)) => lines.clone(),
            None => console.map(game::Console::lines).unwrap_or_default(),
        }
    }

    // 只有仍在写入且已有输出时才可新建冻结。退出、停录或筛选无命中都不能锁住“继续”。
    fn can_pause_or_resume(&self, lines: &[LogLine], recording: bool, stopped: bool) -> bool {
        self.frozen.is_some() || (recording && !stopped && !lines.is_empty())
    }

    // 两种日志只规范化一次查询词。实时输出还可用标准错误流识别没有级别前缀的异常。
    pub(crate) fn matcher(query: &str, issues: bool) -> impl Fn(&LogLine) -> bool {
        let term = query.trim().to_lowercase();
        move |(_, stderr, text)| {
            (!issues
                || *stderr
                || text.contains("ERROR")
                || text.contains("FATAL")
                || text.contains("WARN"))
                && (term.is_empty() || text.to_lowercase().contains(&term))
        }
    }

    // 单独禁用每个命中区，避免日志为空时连带禁用切换实例、取消启动和停止游戏。
    fn tool(ui: &mut Ui, area: Rect, key: &str, tip: &str, tone: Tone, enabled: bool) -> bool {
        let mut control = ui.new_child(UiBuilder::new().id_salt(("log-tool", key)).max_rect(area));
        if !enabled {
            control.disable();
        }
        btn(&control, area, key, "", tip, tone)
            .on_disabled_hover_text(tip)
            .clicked()
    }

    // 实时与归档共用筛选栏。即使刷新后暂时没有原始行，已有关键词和级别仍可分别清除。
    pub(crate) fn filters(
        ui: &mut Ui,
        area: Rect,
        query: &mut String,
        issues: &mut bool,
        has_lines: bool,
    ) -> bool {
        let warning = area.with_min_x(area.right() - 34.);
        let field = area.with_max_x(warning.left() - 6.);
        let enabled = has_lines || !query.is_empty();
        let mut editor = ui.new_child(UiBuilder::new().id_salt("log-search").max_rect(field));
        if !enabled {
            editor.disable();
        }
        // 禁用时同时停用 Ctrl+F，不能让空日志抢走其他页面的输入焦点。
        let changed = search_field(
            &mut editor,
            field,
            "log-query",
            query,
            tr("筛选日志"),
            enabled,
        )
        .changed();
        if Self::tool(
            ui,
            warning,
            "notice",
            tr("仅显示警告和错误"),
            if *issues { Tone::Active } else { Tone::Plain },
            has_lines || *issues,
        ) {
            *issues = !*issues;
            return true;
        }
        changed
    }

    pub(crate) fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            filter: String::new(),
            frozen: None,
            follow: true,
            issues_only: false,
        }
    }
}

#[test]
fn log_pause_requires_output_but_resume_survives_filter_and_exit() {
    // 未启动、等待首行、已结束及达到上限时都没有可暂停的新输出。
    let mut view = LogView::new("demo");
    let console = game::Console::default();
    assert!(!view.can_pause_or_resume(&view.snapshot(None), false, false));
    assert!(!view.can_pause_or_resume(&view.snapshot(Some(&console)), true, false));
    console.push("first", false);
    let raw = view.snapshot(Some(&console));
    assert!(view.can_pause_or_resume(&raw, true, false));
    assert!(!view.can_pause_or_resume(&raw, false, false));
    assert!(!view.can_pause_or_resume(&raw, true, true));

    // 暂停后即使没有匹配行、后台也已退出，仍可解除冻结以查看最后一次输出。
    view.frozen = Some(console.freeze());
    view.filter = "last".into();
    console.push("last", false);
    let frozen = view.snapshot(Some(&console));
    assert!(!frozen.iter().any(LogView::matcher(&view.filter, false)));
    assert!(view.can_pause_or_resume(&frozen, false, true));
    // 清筛选恢复冻结行，解除冻结才会收到后台追加的尾行。
    view.filter.clear();
    assert!(frozen.iter().any(LogView::matcher(&view.filter, false)));
    view.frozen = None;
    assert_eq!(view.snapshot(Some(&console)).len(), 2);
}

#[test]
fn frozen_log_never_follows_another_run() {
    // 暂停期间继续输出不会改变快照；其他窗口清空缓冲后，旧行立即失效。
    let mut view = LogView::new("demo");
    let console = game::Console::default();
    console.push("first", false);
    view.frozen = Some(console.freeze());
    view.follow = false;
    console.push("second", false);
    view.sync_console(Some(&console));
    assert_eq!(view.frozen.as_ref().unwrap().1.len(), 1);
    console.clear();
    view.sync_console(Some(&console));
    assert!(view.frozen.is_none() && view.follow);

    // 同一实例重新启动也必须恢复跟随，即使新控制台尚未产生第一条输出。
    view.frozen = Some(console.freeze());
    view.follow = false;
    view.sync_console(Some(&game::Console::default()));
    assert!(view.frozen.is_none() && view.follow);
}

impl Launcher {
    // 组名来自本机所有在库实例，最后一项移出后空组自然消失，无需维护第二份目录。
    pub(super) fn shelf_dialog(&mut self, ctx: &Context) {
        let Some((item, bind, mut draft)) = self.sidebar.edit.take() else {
            return;
        };
        let p = self.lib.placement(&item);
        let mut selected = None;
        let mut cancel = false;
        let dialog = dialogs::modal("instance-placement").show(ctx, |ui| {
            ui.set_width(340.);
            dialogs::heading(
                ui,
                if bind { "user" } else { "folderAdd" },
                &format!(
                    "{}  ·  {}",
                    if bind {
                        tr("绑定账号")
                    } else {
                        tr("移到分组")
                    },
                    item.label()
                ),
                MINT,
            );
            ScrollArea::vertical().max_height(225.).show(ui, |ui| {
                ui.set_min_width(314.);
                if bind {
                    if ui
                        .selectable_label(p.follows_current_account(), tr("跟随当前账号"))
                        .clicked()
                    {
                        selected = Some(String::new());
                    }
                    // 区分必须重绑的失效引用和仍需回到账号中心收尾的凭据移除。
                    if let Err(error) = self.lib.launch_account(&item) {
                        ui.colored_label(AMBER, error.to_string());
                    }
                    for account in &self.lib.accounts {
                        // 待移除条目仍在账号中心供用户重试，但不能作为新绑定的选择。
                        if self.lib.account_removal_pending(account) {
                            continue;
                        }
                        let label = format!(
                            "{}    {}",
                            account.name,
                            if account.offline() {
                                tr("离线账号")
                            } else {
                                "Microsoft"
                            }
                        );
                        if ui
                            .selectable_label(p.bound_to(account), label)
                            .clicked()
                        {
                            selected = Some(account.uuid.clone());
                        }
                    }
                } else {
                    if ui
                        .selectable_label(p.group.is_empty(), tr("未分组"))
                        .clicked()
                    {
                        selected = Some(String::new());
                    }
                    let groups: std::collections::BTreeSet<_> = self
                        .lib
                        .instances
                        .iter()
                        .map(|v| &self.lib.placement(v).group)
                        .filter(|v| !v.is_empty())
                        .collect();
                    for group in groups {
                        if ui
                            .add(Button::selectable(group == &p.group, group).truncate())
                            .on_hover_text(group)
                            .clicked()
                        {
                            selected = Some(group.clone());
                        }
                    }
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                if !bind {
                    let field = ui.add(
                        TextEdit::singleline(&mut draft)
                            .hint_text(tr("新建分组"))
                            .char_limit(32)
                            .desired_width(248.),
                    );
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if (icon(ui, "add", tr("新建分组")).clicked() || enter)
                        && !draft.trim().is_empty()
                    {
                        selected = Some(draft.trim().to_owned());
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    cancel = icon(ui, "close", tr("取消")).clicked();
                });
            });
        });
        if let Some(value) = selected {
            if !bind {
                self.sidebar.group = None;
            }
            let result = self.lib.place(&item, |p| {
                if bind {
                    // 同 UUID 的新条目与“跟随当前账号”都必须由这次明确选择解除失效状态。
                    p.bind_account((!value.is_empty()).then_some(value));
                } else {
                    p.group = value;
                    p.rank = None;
                }
            });
            self.report(result);
            self.sidebar.reveal = true;
        } else if !cancel && !dialog.should_close() {
            self.sidebar.edit = Some((item, bind, draft));
        }
    }

    // 只按启动器已登记的实例身份启动，快捷方式不能指定任意目录或向游戏追加参数。
    pub(super) fn open_shortcut(&mut self, uuid: uuid::Uuid) -> Result<()> {
        let id = uuid.to_string();
        let item = self
            .lib
            .instances
            .iter()
            .find(|v| v.uuid == id)
            .cloned()
            .context(tr("快捷方式指向的实例已不存在。"))?;
        let _guard = item.cover_guard()?;
        ensure!(
            self.login.is_none() && self.authorizing.is_none() && !self.closing,
            tr("请先完成当前登录或启动操作。")
        );
        self.wardrobe.open = false;
        self.filter.clear();
        self.sidebar.group = None;
        self.select_instance(&item.id);
        self.switch(Page::Library);
        self.sidebar.reveal = true;
        if self.runs.contains_key(&item.id) {
            self.open_console(&item.id);
            return Ok(());
        }
        self.start_play(item)
    }

    pub(super) fn can_move_instance(&self, item: &Instance) -> bool {
        self.settings.page_scope() != Some(item.id.as_str()) && self.can_move_after_settings(item)
    }

    /// 只有诊断恢复入口允许在点选后保存并退出普通设置，其余所有占用仍然阻止操作。
    pub(super) fn can_move_after_settings(&self, item: &Instance) -> bool {
        // 改名与回收都会移动目录，不能与运行、校验、安装或仍可能写回的实例偏好并发。
        !self.in_use(&item.id)
            && !self.covers.saving(item)
            && !self.settings.uses_instance_in_background(&item.id)
            && self
                .transfer
                .as_ref()
                .is_none_or(|t| t.target != item.id && t.repair != item.version)
            && self
                .preview
                .as_ref()
                .and_then(|v| v.target.as_ref())
                .is_none_or(|t| t.id != item.id)
    }

    /// 仅唤醒不需要二次操作。休眠会在校验后释放原文件，确认框必须显示真实目标。
    pub(super) fn request_hibernation(&mut self, item: &Instance) {
        if item.sleeping() {
            let result = self.start_hibernation(item.clone(), tasks::AfterWake::None);
            self.report(result);
        } else {
            self.sleep_request = Some(item.clone());
        }
    }

    pub(super) fn confirm_hibernation(&mut self, ctx: &Context) {
        let Some(item) = self.sleep_request.take() else { return };
        let mut confirm = false;
        let mut cancel = false;
        let response = dialogs::modal("hibernate-instance").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 72.).clamp(220., 396.));
            dialogs::heading(ui, "moon", tr("休眠实例"), MINT);
            ui.add(Label::new(RichText::new(item.label()).strong()).truncate())
                .on_hover_text(item.path.display().to_string());
            // 文件系统外部的进程无法由启动器统一加锁。提醒用户先停止其他启动器和同步工具。
            ui.add(Label::new(if crate::locale::english() {
                "Close other programs using this instance. Once verified, the archive replaces the original game folder, including worlds, mods and settings. Launching restores it automatically."
            } else {
                "请先关闭占用此实例的其他程序。压缩包校验通过后将替换原游戏目录，包含存档、模组和配置。下次启动时自动解压。"
            }).wrap());
            ui.add_space(6.);
            ui.with_layout(Layout::right_to_left(Align::Center).with_main_wrap(true), |ui| {
                confirm = button(ui, "moon", tr("休眠实例"), true).clicked();
                cancel = button(ui, "", tr("取消"), false).clicked();
            });
        });
        if confirm {
            let result = self.start_hibernation(item, tasks::AfterWake::None);
            self.report(result);
        } else if !cancel && !response.should_close() {
            self.sleep_request = Some(item);
        }
    }

    pub(super) fn confirm_removal(&mut self, ctx: &Context) {
        let Some(request) = self.remove.as_ref() else {
            return;
        };
        let item = &request.item;
        let stage = request.stage;
        let retry = matches!(stage, RemovalStage::Blocked(_));
        let label = if retry {
            tr("重试")
        } else {
            tr("移到回收站")
        };
        let mut accept = false;
        let mut cancel = false;
        let dialog = dialogs::modal("remove-instance").show(ctx, |ui| {
            ui.set_width(410.);
            dialogs::heading(ui, "trash", tr("删除实例"), ERROR);
            // 名称与目录用于辨认对象，悬停可核对完整路径，同名目录显示实际编号。
            let (_, row) = ui.allocate_space(vec2(ui.available_width(), 54.));
            ui.painter().rect_filled(row, CORNER_RADIUS, PANEL);
            glyph(
                ui,
                "release",
                centered(row.left_center() + vec2(26., 0.), 30.),
                TEXT,
            );
            line(
                ui,
                rect(row.left() + 52., row.top() + 5., row.width() - 62., 23.),
                item.label(),
                16.,
                true,
                TEXT,
                Align::Min,
            );
            line(
                ui,
                rect(row.left() + 52., row.top() + 28., row.width() - 62., 20.),
                &item.path.display().to_string(),
                13.,
                false,
                MUTED,
                Align::Min,
            );
            ui.interact(row, ui.id().with("delete-target"), Sense::hover())
                .on_hover_text(item.path.display().to_string());
            // 失败后在原位置给出下一步，保留目标名称和取消入口，不再叠加第二个提示框。
            match stage {
                RemovalStage::Confirm => {
                    ui.add(Label::new(tr("存档、模组和配置将随整个实例移到系统回收站。其他实例和共享游戏文件不受影响。")).wrap());
                }
                RemovalStage::Waiting(until) => {
                    let remaining = until.saturating_duration_since(Instant::now());
                    accept = remaining.is_zero();
                    ctx.request_repaint_after(remaining);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr("正在重试…"));
                    });
                }
                RemovalStage::Blocked(issue) => {
                    let advice = if issue == RecycleIssue::Access {
                        "无法访问实例。请关闭占用它的程序，并检查文件夹权限。"
                    } else {
                        "实例正在使用中。请关闭游戏和正在使用实例文件的程序。"
                    };
                    ui.add(Label::new(RichText::new(advice).color(AMBER)).wrap());
                    #[cfg(windows)]
                    ui.add(Label::new("重试时，浏览此实例的资源管理器窗口会尝试返回实例库。").wrap());
                }
            }
            ui.add_space(6.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // 等待期间允许取消，但不接受第二次提交。
                if matches!(stage, RemovalStage::Waiting(_)) {
                    cancel = button(ui, "", tr("取消"), false).clicked();
                    return;
                }
                // 危险操作使用独立的红色按钮，保留显式点击和关闭取消语义。
                let width = if retry { 88. } else { 128. };
                let (area, r) = ui.allocate_exact_size(vec2(width, 36.), Sense::click());
                let r = r.on_hover_cursor(CursorIcon::PointingHand);
                r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
                let hover = liquid::ease(ui.ctx(), r.id.with("warning"), r.hovered() || r.has_focus());
                let down = liquid::feedback(ui, &r);
                ui.painter().rect_filled(
                    area.shrink(1.5 * down),
                    CORNER_RADIUS,
                    liquid::mix(Color32::from_rgb(148, 48, 50), Color32::from_rgb(178, 62, 61), hover),
                );
                glyph(
                    ui,
                    "trash",
                    centered(area.left_center() + vec2(22., 0.), 17.),
                    Color32::WHITE,
                );
                line(
                    ui,
                    rect(area.left() + 34., area.top(), width - 42., area.height()),
                    label,
                    14.,
                    true,
                    Color32::WHITE,
                    Align::Center,
                );
                accept = r.clicked();
                cancel = button(ui, "", tr("取消"), false).clicked();
            });
        });
        if cancel || dialog.should_close() {
            self.remove = None;
        } else if accept && let Some(mut request) = self.remove.take() {
            let item = &request.item;
            if !self.can_move_instance(item) || self.lib.instance(&item.id) != Some(item) {
                self.warn("实例正在使用，请先关闭游戏、相关设置或等待安装任务完成。");
                return;
            }
            // 只有用户看到提示并主动重试，才请求资源管理器离开目标目录。
            // 先锁定原目录核对身份，导航完成后释放句柄，再由实例库执行完整的回收校验。
            #[cfg(windows)]
            if retry {
                let navigation = item
                    .cover_guard()
                    .and_then(|_guard| crate::native::explorer::leave_instance(&item.path));
                if let Err(error) = navigation {
                    eprintln!("无法让资源管理器返回实例库，{error:#}");
                }
            }
            let result = self.lib.remove_instance(item);
            // 系统回收成功后，即使偏好文件回写失败也不能继续显示已经不存在的目录。
            if self.lib.instance(&item.id).is_none() {
                self.instances_changed();
            } else if let Err(error) = &result
                && let Some(&issue) = error.downcast_ref::<RecycleIssue>()
                && issue.retryable()
            {
                // 每次明确提交只自动补试一次。持续占用时停在确认框，不会无限循环。
                request.stage = if matches!(stage, RemovalStage::Waiting(_)) {
                    RemovalStage::Blocked(issue)
                } else {
                    let delay = Duration::from_millis(350);
                    ctx.request_repaint_after(delay);
                    RemovalStage::Waiting(Instant::now() + delay)
                };
                self.remove = Some(request);
                return;
            }
            self.report(result);
        }
    }

    pub(super) fn open_console(&mut self, id: &str) {
        self.log_view = Some(LogView::new(id));
        // 已打开的日志窗口可能被设置窗口遮住。切换实例或显示崩溃日志时把同一浮窗移到最上层。
        self.ctx
            .move_to_top(LayerId::new(Order::Middle, Id::new("instance-console")));
    }

    pub(super) fn show_console(&mut self, ctx: &Context) {
        let Some(mut view) = self.log_view.take() else {
            return;
        };
        let mut open = true;
        // 浮窗内容尺寸不含边框和标题栏。先扣掉这些空间，低矮窗口也能同时看到工具栏和正文底部。
        let screen = ctx.content_rect();
        let minimum = vec2(570., 220.);
        let maximum = (screen.size() - vec2(56., 98.)).max(minimum);
        let size = vec2(728., 402.).min(maximum);
        // 非模态浮窗允许用户一边查看输出，一边选择或启动另一个实例。
        Window::new(tr("实时日志"))
            .id(Id::new("instance-console"))
            .open(&mut open)
            .collapsible(false)
            .default_size(size)
            .min_size(minimum)
            .max_size(maximum)
            .default_pos(screen.center() - size * 0.5 - vec2(18., 34.))
            .show(ctx, |ui| {
                self.console_body(ui, &mut view, false);
            });
        if open {
            self.log_view = Some(view);
        }
    }

    pub(crate) fn console_body(&mut self, ui: &mut Ui, view: &mut LogView, pinned: bool) {
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::hover());
        let x = bar.left();
        let y = bar.top();
        let name = self
            .lib
            .instance(&view.id)
            .map_or(view.id.as_str(), Instance::label);
        // 使用与实例库一致的标题和重名编号，避免重复展示目录名。
        // 实例窗口已经固定目标，省去重复的切换菜单，把横向空间交给日志搜索。
        let width = if pinned {
            0.
        } else {
            (bar.width() * 0.29).clamp(154., 270.)
        };
        let choice = rect(x, y, width, 34.);
        if !pinned {
            let menu = btn(ui, choice, "", "", name, Tone::Plain);
            line(
                ui,
                rect(x + 11., y, width - 42., 34.),
                name,
                14.,
                true,
                TEXT,
                Align::Min,
            );
            glyph(
                ui,
                "down",
                centered(choice.right_center() - vec2(18., 0.), 16.),
                MUTED,
            );
            Popup::menu(&menu).show(|ui| {
                ui.set_max_width(390.);
                ScrollArea::vertical().max_height(245.).show(ui, |ui| {
                    for inst in &self.lib.instances {
                        let label = inst.label();
                        if ui
                            .add(Button::selectable(inst.id == view.id, label))
                            .clicked()
                        {
                            *view = LogView::new(&inst.id);
                            ui.close();
                        }
                    }
                });
            });
        }
        // 按日志窗口当前显示的实例取运行任务，切换首页选择不影响本窗口的停止目标。
        let run = self.runs.get_mut(&view.id);
        let console = self.consoles.get(&view.id);
        view.sync_console(console);
        let recording = run.as_ref().is_some_and(|play| !play.finishing());
        // 未启动时只在正文中央提示一次。启动后的阶段信息与日志有无输出分别判断。
        let started = run.is_some() || console.is_some();
        let mut field_left = choice.right() + if pinned { 0. } else { 8. };
        if started {
            let state = run.as_deref().map_or(tr("已结束"), Play::label);
            let status = rect(choice.right() + 4., y, 82., 34.);
            line(
                ui,
                status,
                state,
                13.,
                false,
                if run.is_some() { MINT } else { MUTED },
                Align::Center,
            );
            ui.interact(status, ui.id().with("log-state"), Sense::hover())
                .on_hover_text(state);
            field_left = status.right() + 4.;
        }
        let right = bar.right();
        let mut tools = right - 112.;
        if let Some(play) = run {
            if let Some(tip) = play.stop_label() {
                // 停止游戏和暂停日志分用方块与双竖线，复用准备阶段的取消位置，搜索框宽度保持不变。
                tools -= 38.;
                let control = ui.new_child(UiBuilder::new().id_salt(("log-stop", &view.id)));
                if btn(
                    &control,
                    rect(tools, y, 34., 34.),
                    "stop",
                    "",
                    tip,
                    Tone::Stop,
                )
                .clicked()
                {
                    play.request_stop();
                }
            } else if play.can_cancel() {
                tools -= 38.;
                if btn(
                    ui,
                    rect(tools, y, 34., 34.),
                    "close",
                    "",
                    if play.syncing() {
                        if crate::locale::english() { "Cancel pending world sync" } else { "取消尚未提交的存档同步" }
                    } else if play.finishing() {
                        tr("取消退出后命令")
                    } else {
                        tr("取消启动")
                    },
                    Tone::Plain,
                )
                .clicked()
                {
                    play.cancel();
                }
            }
        }
        // 先确定本帧可用的原始输出，再处理暂停和清空。筛选结果不能反过来影响这些操作。
        let mut lines = view.snapshot(console);
        let mut stopped = console.is_some_and(game::Console::stopped_at_limit);
        let (key, tip) = if view.frozen.is_some() {
            ("play", tr("继续显示"))
        } else {
            ("pause", tr("暂停显示"))
        };
        if LogView::tool(
            ui,
            rect(right - 112., y, 34., 34.),
            key,
            tip,
            if view.frozen.is_some() {
                Tone::Active
            } else {
                Tone::Plain
            },
            view.can_pause_or_resume(&lines, recording, stopped),
        ) {
            if view.frozen.take().is_none() {
                view.frozen = console.map(game::Console::freeze);
            } else {
                view.follow = true;
            }
            // 暂停期间后台可继续写入，恢复当帧的复制和显示都必须使用更新后的同一份内容。
            lines = view.snapshot(console);
        }
        if LogView::tool(
            ui,
            rect(right - 34., y, 34., 34.),
            "trash",
            tr("清空内存日志"),
            Tone::Plain,
            !lines.is_empty() || stopped,
        ) && let Some(console) = console
        {
            // 清空释放上限并使所有旧快照失效；本帧立即撤销旧行的复制与筛选结果。
            console.clear();
            lines.clear();
            stopped = false;
            view.frozen = None;
            view.follow = true;
        }
        let total = lines.len();
        view.follow |= LogView::filters(
            ui,
            rect(field_left, y, tools - field_left - 5., 34.),
            &mut view.filter,
            &mut view.issues_only,
            total > 0,
        );
        // 切换日志目标时只更新下方内容，持续写入的新行不会重播动画。
        liquid::page(ui, "console-instance", &view.id);
        // 关键字与级别筛选可以叠加，复制和显示使用同一结果，暂停期间也能筛查异常。
        if view.issues_only || !view.filter.is_empty() {
            lines.retain(LogView::matcher(&view.filter, view.issues_only));
        }
        if LogView::tool(
            ui,
            rect(right - 73., y, 34., 34.),
            "copy",
            tr("复制筛选结果"),
            Tone::Plain,
            !lines.is_empty(),
        ) {
            ui.ctx().copy_text(
                lines
                    .iter()
                    .map(|(_, _, s)| s.as_ref())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        // 空缓冲不显示“0 行”或占用统计栏，但清空日志后仍可重新打开本轮崩溃诊断。
        let report_available = self
            .saved_reports
            .get(&view.id)
            .is_some_and(|report| self.lib.instance(&view.id) == Some(&report.item));
        // 诊断快捷入口借用状态栏，不缩短关键词输入区；清空、暂停或没有输出时仍能查看历史。
        let diagnostic_item = self.lib.instance(&view.id).filter(|item| !item.sleeping());
        if total > 0 || stopped || report_available || view.frozen.is_some() || diagnostic_item.is_some() {
            let english = crate::locale::english();
            let (_, mut status) = ui.allocate_space(vec2(ui.available_width(), 28.));
            if let Some(item) = diagnostic_item {
                #[cfg(windows)]
                if recording {
                    // 包装器、准备阶段和已退出进程不具备安全采集条件，不能把其他 Java 当作本轮游戏。
                    let managed = self.runs.get(&view.id).is_some_and(|play| {
                        &play.item == item && play.started.is_some() && play.runtime.is_some()
                            && play.options.wrapper.trim().is_empty()
                    }) && console.and_then(game::Console::diagnostic_java).is_some();
                    let tip = match (managed, english) {
                        (true, false) => "卡死现场诊断 · 使用本轮 JDK 采集三次线程快照",
                        (true, true) => "Hang diagnostics · take three thread snapshots with this JDK",
                        (false, false) => "仅可采集本轮直接受管的 Java 进程",
                        (false, true) => "Requires a directly managed JVM from this launch",
                    };
                    if LogView::tool(ui, rect(status.left(), status.top(), 28., 28.), "flame", tip, Tone::Plain, managed) {
                        Launcher::request_thread_samples(ui.ctx(), item);
                    }
                    status.min.x += 33.;
                }
                if LogView::tool(ui, rect(status.left(), status.top(), 28., 28.), "history",
                    if english { "Crash history" } else { "崩溃历史" }, Tone::Plain, true)
                {
                    Launcher::request_crash_history(ui.ctx(), item);
                }
                status.min.x += 33.;
                if LogView::tool(ui, rect(status.left(), status.top(), 28., 28.), "package",
                    if english { "Preview redacted diagnostics" } else { "生成脱敏诊断包预览" }, Tone::Plain, true)
                {
                    Launcher::request_live_bundle(ui.ctx(), item);
                }
                status.min.x += 33.;
            }
            if report_available {
                let tip = if english {
                    "Reopen crash report"
                } else {
                    "重新打开本次崩溃诊断"
                };
                if btn(
                    ui,
                    rect(status.left(), status.top(), 28., 28.),
                    "inspect",
                    "",
                    tip,
                    Tone::Plain,
                )
                .clicked()
                    && let Some(report) = self.saved_reports.remove(&view.id)
                {
                    self.diagnoses.push_back(report);
                    ui.ctx().request_repaint();
                }
                status.min.x += 34.;
            }
            // 达到记录上限和手动暂停是两个独立状态，清空前始终保留停录标识。
            if stopped {
                let badge = rect(status.left(), status.top(), 26., 28.);
                glyph(ui, "stop", centered(badge.center(), 15.), AMBER);
                let tip = match (recording, english) {
                    (true, false) => "日志已达上限，清空后恢复记录",
                    (false, false) => "日志已达上限，后续输出未记录",
                    (true, true) => "Log limit reached. Clear to resume recording.",
                    (false, true) => "Log limit reached. Later output was not recorded.",
                };
                ui.interact(badge, ui.id().with("game-log-full"), Sense::hover())
                    .on_hover_text(tip);
                status.min.x += 30.;
            }
            // 仅筛掉部分行时展示分母，明确“无匹配”并不代表原始日志已被清空。
            if total > 0 {
                let shown = lines.len();
                let count = if shown == total {
                    shown.to_string()
                } else {
                    format!("{shown} / {total}")
                };
                let summary = match (view.frozen.is_some(), english) {
                    (true, false) => format!("已暂停    {count} 行"),
                    (false, false) => format!("{count} 行"),
                    (true, true) => format!("Paused    {count} lines"),
                    (false, true) => format!("{count} lines"),
                };
                line(
                    ui,
                    status.shrink2(vec2(6., 0.)),
                    &summary,
                    13.,
                    false,
                    MUTED,
                    Align::Max,
                );
            }
        }
        Frame::new()
            .fill(BG)
            .corner_radius(CORNER_RADIUS)
            .inner_margin(10)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                if lines.is_empty() {
                    let hint = if total > 0 {
                        tr("没有匹配的日志")
                    } else if started {
                        tr("暂无输出")
                    } else {
                        tr("未启动")
                    };
                    ui.centered_and_justified(|ui| ui.colored_label(MUTED, hint));
                    return;
                }
                // 虚拟滚动只绘制可见行，长行水平查看。用户向上滚动时暂停自动跟随。
                ui.spacing_mut().item_spacing.y = 0.;
                // horizontal 默认会采用按钮的最小高度，必须和虚拟列表的行距一致。
                ui.spacing_mut().interact_size.y = 20.;
                let mut scroll = ScrollArea::both()
                    .id_salt(("log", &view.id))
                    .auto_shrink([false, false])
                    .stick_to_bottom(true);
                if std::mem::take(&mut view.follow) {
                    scroll = scroll.vertical_scroll_offset(
                        (lines.len() as f32 * 20. - ui.available_height()).max(0.),
                    );
                }
                scroll.show_rows(ui, 20., lines.len(), |ui, range| {
                    for i in range {
                        let (n, stderr, text) = &lines[i];
                        let color = if *stderr || text.contains("ERROR") || text.contains("FATAL") {
                            ERROR
                        } else if text.contains("WARN") {
                            AMBER
                        } else {
                            TEXT
                        };
                        ui.push_id(n, |ui| {
                            ui.horizontal(|ui| {
                                ui.set_height(20.);
                                ui.add_sized(
                                    [48., 20.],
                                    Label::new(RichText::new(n.to_string()).size(12.).color(MUTED)),
                                );
                                ui.add(
                                    Label::new(
                                        RichText::new(text.as_ref()).size(12.5).color(color),
                                    )
                                    .extend()
                                    .selectable(true),
                                );
                            });
                        });
                    }
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn instance_changes_wake_and_redraw_library() -> Result<()> {
        // 只使用本次测试的临时目录和离线角色。用移出目录模拟外部删除，不调用系统回收站。
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let mut lib = Library::open(root.to_owned())?;
        lib.accounts.push(Account::local("Player")?);
        let ctx = Context::default();
        configure(&ctx);
        let mut app = Launcher::new(ctx.clone(), lib, None);
        let (wake, frames) = mpsc::sync_channel(1);
        ctx.set_request_repaint_callback(move |_| {
            let _ = wake.try_send(());
        });

        // 仅在收到重绘请求时才绘制下一帧，验证窗口闲置时也能更新，并检查实际绘制的名称。
        let render = |app: &mut Launcher, count: usize| -> Result<Vec<String>> {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                frames.recv_timeout(deadline.saturating_duration_since(Instant::now()))?;
                let input = RawInput {
                    screen_rect: Some(rect(0., 0., 1040., 720.)),
                    ..Default::default()
                };
                let output = ctx.run(input, |ctx| app.frame(ctx));
                if app.lib.instances.len() == count {
                    return Ok(output
                        .shapes
                        .into_iter()
                        .filter_map(|s| match s.shape {
                            Shape::Text(text) => Some(text.galley.text().to_owned()),
                            _ => None,
                        })
                        .collect());
                }
                ensure!(Instant::now() < deadline, "实例列表未及时更新。");
            }
        };
        let _ = ctx.run(RawInput::default(), |ctx| app.frame(ctx));
        let folder = root.join("instances");
        for (id, name, count) in [("b", "首个实例", 1), ("a", "新增实例", 2)] {
            // 新目录排在原选择前面，仍应保留原实例的选中状态。
            let path = folder.join(id);
            fs::create_dir_all(path.join(".minecraft"))?;
            crate::io::write_json(&path.join("version.json"), &json!({"id":"1.21.1"}))?;
            library::stage_instance(&path, name, "1.21.1")?;
            assert!(render(&mut app, count)?.iter().any(|text| text == name));
            assert_eq!(app.current, "b");
        }

        // 删除当前项要同步撤掉旧弹窗和搜索条件，移走最后一项则恢复空库入口。
        app.filter = "首个".into();
        app.remove = app.lib.instance("b").cloned().map(Removal::new);
        fs::rename(folder.join("b"), root.join("moved"))?;
        let single = render(&mut app, 1)?;
        assert_eq!(app.current, "a");
        assert!(app.remove.is_none() && app.filter.is_empty());
        assert!(single.iter().any(|text| text == "新增实例"));
        assert!(!single.iter().any(|text| text == "首个实例"));
        fs::rename(folder, root.join("moved-library"))?;
        let empty = render(&mut app, 0)?;
        assert!(app.current.is_empty());
        assert!(empty.iter().any(|text| text == "创建第一个实例"));
        // 移走最后一个目录后恢复居中的两个入口，空的实例索引不再占用左侧宽度。
        assert!(empty.iter().any(|text| text == "导入实例"));
        assert!(
            !empty
                .iter()
                .any(|text| matches!(text.as_str(), "我的实例" | "搜索实例、版本" | "暂无实例"))
        );
        Ok(())
    }
}
