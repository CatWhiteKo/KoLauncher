//! 待机时将开服操作和工具放进世界，运行时收起场景，把高度让给实时日志。切换视图不改变进程。
use super::*;

// 经典大图始终铺有暗色遮罩；角色模式的标题直接位于玻璃上，正文与工具都要跟随明暗主题。
fn header_muted() -> Color32 {
    if glass::active() { MUTED } else { COVER_MUTED }
}

fn header_tool() -> Tone {
    if glass::active() { Tone::Plain } else { Tone::Glass }
}

/// 列表指示灯和工作区文字只读同一份进程状态，不把子进程存在当作已经对外开放端口。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Status {
    Idle,
    Stopped,
    Running,
    Stopping,
    Failed,
    Missing,
    BackingUp,
    Restoring,
}

impl Status {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Idle => t("未启动", "Not started"),
            Self::Stopped => t("已停止", "Stopped"),
            Self::Running => t("运行中", "Running"),
            Self::Stopping => t("停服中", "Stopping"),
            Self::Failed => t("异常退出", "Exited with error"),
            Self::Missing => t("入口不可用", "Entry unavailable"),
            Self::BackingUp => t("备份中", "Backing up"),
            Self::Restoring => t("回档中", "Restoring"),
        }
    }

    /// 停止用空心灯，工作时点亮，异常使用独立的警告图形，状态不只靠颜色区分。
    fn ink(self, on_art: bool) -> Color32 {
        // 玻璃上的状态文字和指示灯用同一色阶，避免浅色主题沿用为深色照片准备的高亮色。
        if !on_art {
            return match self {
                Self::Idle | Self::Stopped => MUTED,
                Self::Running | Self::BackingUp | Self::Restoring => MINT,
                Self::Stopping | Self::Missing => AMBER,
                Self::Failed => ERROR,
            };
        }
        // 图像上的字色固定为浅色，浅色主题也不将状态灯反转成深色。
        match self {
            Self::Idle | Self::Stopped => COVER_MUTED,
            Self::Running => Color32::from_rgb(113, 245, 193),
            Self::BackingUp | Self::Restoring => Color32::from_rgb(160, 215, 255),
            Self::Stopping | Self::Missing => Color32::from_rgb(255, 210, 136),
            Self::Failed => Color32::from_rgb(255, 156, 148),
        }
    }

    pub(super) fn indicator_on_art(self, ui: &Ui, at: Pos2) {
        self.indicator(ui, at, self.ink(true));
    }

    /// 缩略图与工作区共用状态形状，只有承托它的底色不同。
    fn indicator(self, ui: &Ui, at: Pos2, color: Color32) {
        match self {
            Self::Idle | Self::Stopped => {
                glyph(ui, "choice", centered(at, 11.), color);
            }
            Self::Missing | Self::Failed => glyph(ui, "notice", centered(at, 15.), color),
            Self::Stopping | Self::BackingUp | Self::Restoring => glyph(ui, "clock", centered(at, 15.), color),
            Self::Running => {
                ui.painter().circle_filled(at, 5., color);
            }
        }
    }
}

/// 由工作区统一分配大图和横幅的位置，共享文件任务锁与入口校验结果。
struct Header {
    area: Rect,
    expanded: bool,
    locked: bool,
    valid: bool,
    busy: bool,
}

/// 视图与运行状态分开：实时日志和上次输出共用控制台，停服、计时和日志追加都不重播。
#[derive(Hash)]
enum SessionPage {
    Overview,
    Console,
    Tool(usize),
    Missing,
    MissingBackups,
    Backup,
    Restore,
}

impl SessionPage {
    fn enter(self, ui: &mut Ui) {
        // 外层 push_id 已按登记 ID 隔离会话；在标题栏和对应导航之后只淡入本页正文。
        liquid::page(ui, "server-view", self);
    }
}

impl Session {
    /// 只使用本次选服核验过的路径；尚未指定与已失效都不能显示为可直接启动。
    pub(super) fn java_ready(&self) -> bool {
        matches!(self.checked_java, Some((_, true)))
    }

    /// 未打开过的条目没有磁盘检查或进程结果。只在当前会话拿到实际结果时才显示失败或停服。
    pub(super) fn status(&self) -> Status {
        if let Some(process) = &self.process {
            if process.stopping {
                Status::Stopping
            } else {
                Status::Running
            }
        } else if self.restoring {
            Status::Restoring
        } else if self.backup.is_some() || self.pending.is_some() {
            Status::BackingUp
        } else if self.checked.as_ref().is_some_and(Result::is_err) {
            Status::Missing
        } else {
            match self.exit_ok {
                Some(true) => Status::Stopped,
                Some(false) => Status::Failed,
                None => Status::Idle,
            }
        }
    }

    /// 启动和退出都有自己的输出视图。仅在停服且没有查看上次输出时展开整幅世界。
    pub(super) fn overview_visible(&self) -> bool {
        self.tab == 0 && self.process.is_none() && !self.show_output
    }

    /// 点击名称或按 F2 原位改名。回车与失焦使用相同的原子写入，Esc 放弃草稿。
    fn name(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        lib: &mut Library,
        server: &Server,
        size: f32,
    ) -> Result<()> {
        if let Some(draft) = &mut self.rename {
            let mut body = widgets::pane(ui, area, "server-rename");
            let r = body.add_sized(
                area.size(),
                TextEdit::singleline(draft)
                    .char_limit(128)
                    .font(face(18., true)),
            );
            if std::mem::take(&mut self.focus_name) {
                r.request_focus();
            } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.rename = None;
            } else if r.lost_focus() {
                let name = draft.trim();
                if !name.is_empty() && name != server.name {
                    lib.rename_server(&server.id, name)?;
                }
                self.rename = None;
                ui.ctx().request_repaint();
            }
            return Ok(());
        }
        // 点击区域到铅笔为止，标题与操作区之间的空白不会误触重命名。
        let ink = if glass::active() { TEXT } else { Color32::WHITE };
        let span = list::server_name(
            ui,
            area.with_max_x(area.right() - 26.),
            &server.name,
            size,
            ink,
            Align::Min,
        );
        let target = area.with_max_x((area.left() + span + 26.).min(area.right()));
        let response = hit(
            ui,
            target,
            "server-rename",
            &format!("{}\n{}", server.name, t("重命名  F2", "Rename  F2")),
        );
        let hover = response.hovered() || response.has_focus();
        glyph(
            ui,
            "edit",
            centered(target.right_center() - vec2(11., 0.), 15.),
            if hover { ink } else { header_muted() },
        );
        if response.clicked()
            || (accepts_shortcuts(ui)
                && (!ui.ctx().wants_keyboard_input() || list::row_focused(ui, server))
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F2)))
        {
            self.rename = Some(server.name.clone());
            self.focus_name = true;
            ui.ctx().request_repaint();
        }
        Ok(())
    }

    /// 状态和运行时长优先。窄窗收起进程号，完整计时信息可悬停查看。目录路径只在文件夹按钮上显示。
    fn status_line(&self, ui: &Ui, area: Rect) {
        let state = self.status();
        let color = state.ink(!glass::active());
        state.indicator(ui, area.left_center() + vec2(8., 0.), color);
        let first = area.with_min_x(area.left() + 21.);
        let span = line(ui, first, state.label(), 15., true, color, Align::Min);
        let mut rest = first.with_min_x(first.left() + span + 16.);
        if let Some(process) = &self.process {
            // 使用当前进程的单调时钟，系统时间调整也不会引发负数或跳变。
            let elapsed = process.started.elapsed().as_secs();
            let clock = format!(
                "{:02}:{:02}:{:02}",
                elapsed / 3600,
                elapsed / 60 % 60,
                elapsed % 60
            );
            let pid = format!("PID {}", process.child.id());
            if rest.width() >= 86. {
                glyph(
                    ui,
                    "clock",
                    centered(rest.left_center() + vec2(8., 0.), 15.),
                    header_muted(),
                );
                rest.min.x += 21.;
                let used = line(ui, rest, &clock, 14., false, header_muted(), Align::Min);
                rest.min.x += used + 15.;
                if rest.width() >= 96. {
                    line(ui, rest, &pid, 14., false, header_muted(), Align::Min);
                }
            }
            ui.interact(area, ui.id().with("process-status"), Sense::hover())
                .on_hover_text(format!("{clock}   {pid}"));
        }
    }

    /// 低频维护命令集中在更多菜单，移除还要在菜单外明确确认。运行中的记录不提供持久化修改。
    fn more(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        backup_allowed: bool,
        enabled: bool,
    ) -> Option<Action> {
        let mut action = None;
        let menu = btn(
            ui,
            area,
            "more",
            "",
            t("更多服务端操作", "More server actions"),
            header_tool(),
        );
        Popup::menu(&menu).show(|ui| {
            ui.set_width(if english() { 192. } else { 164. });
            // 每行都有独立的键盘命中区。菜单关闭后仍由原来的会话接收操作。
            for (icon, label, available, command) in [
                (
                    "history",
                    t("备份服务端", "Back up server"),
                    enabled && backup_allowed,
                    Action::Backup,
                ),
                (
                    "trash",
                    t("从列表移除", "Remove from list"),
                    enabled,
                    Action::Forget,
                ),
            ] {
                let row = ui
                    .allocate_exact_size(vec2(ui.available_width(), 34.), Sense::hover())
                    .0;
                let mut cell = widgets::pane(ui, row, icon);
                if !available {
                    cell.disable();
                }
                let response = hit(&cell, row, icon, "");
                row_highlight(
                    &cell,
                    response.id,
                    row,
                    response.hovered() || response.has_focus(),
                    HOVER,
                );
                let color = if icon == "trash" { ERROR } else { TEXT };
                glyph(
                    &cell,
                    icon,
                    centered(row.left_center() + vec2(18., 0.), 17.),
                    color,
                );
                line(
                    &cell,
                    row.with_min_x(row.left() + 36.),
                    label,
                    14.,
                    false,
                    color,
                    Align::Min,
                );
                if response.clicked() {
                    if matches!(command, Action::Forget) {
                        self.forgetting = true;
                    } else {
                        action = Some(command);
                    }
                    ui.close();
                }
            }
        });
        action
    }

    /// 待机主画面。标题和主操作占左侧暗部，目录和维护命令贴右上角，信标与小屋留在两者之间。
    fn world_title(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        lib: &mut Library,
        server: &Server,
    ) -> Result<Rect> {
        let tight = area.height() < 260.;
        let margin = (area.width() * 0.047).clamp(16., 52.);
        let x = area.left() + margin;
        // 场景右侧保留清晰的景窗。长服名限制在文字保护区，不能侵入右上角的三个热区。
        let width = if glass::active() {
            (area.width() - margin - 150.).min(area.width() * 0.56)
        } else {
            area.width() * 0.49
        };
        let size = (area.width() * 0.05)
            .min(area.height() * 0.139)
            .clamp(23., 43.);
        let button = if tight {
            vec2(if english() { 158. } else { 140. }, 42.)
        } else {
            vec2(if english() { 194. } else { 178. }, 54.)
        };

        // 工件坐标单独显示。普通 JAR 的文件名在启动环境中可见，不重复展示或推测游戏版本。
        let jar = server
            .entry
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("jar"));
        let metadata = !jar && area.height() >= 196.;
        let name_h = size + 11.;
        let info_h = if metadata {
            if tight { 22. } else { 30. }
        } else {
            0.
        };
        let gap = if tight { 11. } else { 22. };
        let body_h = name_h + info_h + gap + button.y;
        let top = area.center().y - body_h * 0.5 + if tight { 9. } else { 2. };
        let title = rect(x, top, width, name_h);
        self.name(ui, title, lib, server, size)?;
        if metadata {
            let coordinate = list::entry_label(&server.entry);
            let meta = rect(x + 1., title.bottom(), width, info_h);
            middle_line(
                ui,
                meta,
                &coordinate,
                if tight { 14. } else { 16. },
                false,
                header_muted(),
            );
            ui.interact(meta, ui.id().with("server-version"), Sense::hover())
                .on_hover_text(coordinate);
        }

        // 景色中使用独立亮色灯号。窄屏减少上侧间距，保留状态、标题和启动之间的空隙。
        let y = (top - if tight { 23. } else { 34. }).max(area.top() + 7.);
        self.status_line(
            ui,
            rect(x, y, (area.width() - margin - 148.).max(104.), 22.),
        );
        let main = Rect::from_min_size(pos2(x, top + name_h + info_h + gap), button);
        if self.java_ready()
            && self.exit_ok.is_none()
            && matches!(&self.checked, Some(Ok(entry)) if entry.eula_missing)
        {
            // 只提示首次启动后需要自行阅读协议。高度不足时将说明收进紧邻主操作的提示图标。
            let text = t(
                "首次启动后，请阅读目录中的 EULA。",
                "Review the EULA in the server folder after first start.",
            );
            if area.bottom() - main.bottom() >= 44.
                && area.width() >= if english() { 735. } else { 602. }
            {
                let hint = rect(x, main.bottom() + 11., area.width() * 0.57, 24.);
                line(ui, hint, text, 13., false, header_muted(), Align::Min);
                ui.interact(hint, ui.id().with("eula-note"), Sense::hover())
                    .on_hover_text(text);
            } else {
                let at = main.right_center() + vec2(21., 0.);
                // 玻璃已有足够对比度，只有直接覆盖照片时才需要局部黑底。
                if !glass::active() {
                    ui.painter().circle_filled(at, 12., Color32::from_black_alpha(122));
                }
                glyph(ui, "notice", centered(at, 17.), header_muted());
                ui.interact(centered(at, 31.), ui.id().with("eula-note"), Sense::hover())
                    .on_hover_text(text);
            }
        }
        Ok(main)
    }

    /// 运行和编辑时把世界收成一条窄横幅，保持服名、进程信息与开停服操作始终可见。
    fn banner_title(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        lib: &mut Library,
        server: &Server,
        output_button: bool,
    ) -> Result<Rect> {
        let running = self.process.is_some();
        // 矮窗在同一条横幅里保留上次输出入口，主操作先收成图标，避免挤掉重命名热区。
        let extra = if output_button { 42. } else { 0. };
        let compact = area.width() - extra < if english() { 500. } else { 454. };
        let width = if compact {
            42.
        } else if english() {
            152.
        } else {
            142.
        };
        let main = Rect::from_center_size(
            area.right_center() - vec2(width * 0.5 + 12., 0.),
            vec2(width, 42.),
        );
        let left = area.left() + if compact { 12. } else { 19. };
        let room = main.left() - left - extra - if running { 60. } else { 102. };
        let title = rect(left, area.center().y - 28., room, 32.);
        self.name(ui, title, lib, server, if room < 226. { 20. } else { 23. })?;
        self.status_line(ui, rect(left, title.bottom(), room, 23.));
        Ok(main)
    }

    /// 两种构图共用同一套目录操作。目录按钮只打开已核验的路径，绝不会执行目录中的脚本。
    fn header(
        &mut self,
        ui: &mut Ui,
        lib: &mut Library,
        server: &Server,
        layout: Header,
    ) -> Result<Option<Action>> {
        let Header {
            area,
            expanded,
            locked,
            valid,
            busy,
        } = layout;
        // 待机时揭开玻璃里的同机位风景，打开控制台或编辑器后让出整段高度给正文。
        // 经典模式仍按完整登记顺序展开左侧同款封面，两个模式不共用图片选择逻辑。
        let framed = glass::active();
        if framed && expanded && area.height() >= 126. {
            glass::outlook(ui, area);
        } else if !framed {
            let index = lib.servers().iter().position(|item| item.id == server.id);
            scene::world(ui, area, !expanded, index);
        }
        // 备份结果和确认栏会压缩待机区。只切换标题排版，不改变当前工具、日志或进程状态。
        let large = expanded && (!framed || area.height() >= 126.);
        let output = expanded && self.exit_ok.is_some();
        let main = if large {
            self.world_title(ui, area, lib, server)?
        } else {
            self.banner_title(ui, area, lib, server, output)?
        };
        let open = if large {
            let pad = if area.height() < 260. { 27. } else { 35. };
            centered(area.right_top() + vec2(-pad - 43., pad), 36.)
        } else {
            centered(main.left_center() - vec2(29., 0.), 36.)
        };
        let folder = server_root(&server.entry);
        let folder_tip = t("打开服务端目录", "Open server folder");
        let tip = folder.as_ref().map_or_else(
            |_| folder_tip.to_owned(),
            |path| format!("{folder_tip}\n{}", path.display()),
        );
        if widgets::tool(ui, open, "folder", &tip, header_tool(), folder.is_ok()) {
            let folder = folder?;
            packs::check_local(folder)?;
            let _guard = identify_directory(folder)?;
            open::that_detached(folder)?;
        }

        // 停服后可从场景查看同一会话的最后一次输出。仅切换视图，不重置过滤或日志缓冲区。
        if output
            && btn(
                ui,
                open.translate(vec2(if large { -43. } else { -84. }, 0.)),
                "terminal",
                "",
                t("查看上次输出", "View last console output"),
                header_tool(),
            )
            .clicked()
        {
            self.show_output = true;
            ui.ctx().request_repaint();
        }
        let mut action = None;
        if self.process.is_none() {
            let more = open.translate(vec2(if large { 43. } else { -42. }, 0.));
            action = self.more(ui, more, valid && !busy, !locked && !self.forgetting);
        }
        Ok(self
            .primary(ui, main, lib, locked, valid)?
            .or(action))
    }

    /// 大场景和紧凑横幅共用启停与修复入口。只改变按钮尺寸，不复制进程判断和停服逻辑。
    fn primary(
        &mut self,
        ui: &mut Ui,
        main: Rect,
        lib: &Library,
        locked: bool,
        valid: bool,
    ) -> Result<Option<Action>> {
        let compact = main.width() < 105.;
        let mut action = None;
        if let Some(process) = &mut self.process {
            // 正常停服先下发保存世界的命令。等待期间只提供需要二次确认的强制结束。
            let (key, label, tip) = if process.stopping {
                (
                    "exit",
                    t("强制结束", "Force stop"),
                    t("强制结束进程", "Force stop process"),
                )
            } else {
                (
                    "stop",
                    t("停止服务端", "Stop server"),
                    t("正常停服并保存世界", "Stop and save worlds"),
                )
            };
            if btn(
                ui,
                main,
                key,
                if compact { "" } else { label },
                tip,
                Tone::Stop,
            )
            .clicked()
            {
                if process.stopping {
                    self.force = !self.force;
                } else {
                    // 管道已断开或队列已满时不伪造“停服中”。保留重试，并开放需要单独确认的强制结束。
                    if process.submit("stop".into()).is_err() {
                        self.force = true;
                        anyhow::bail!("未能发送停服命令，请重试。服务端无响应时可确认强制结束。");
                    }
                    self.force = false;
                }
            }
        } else {
            // 缺少路径或 Java 时，将主操作直接变成对应的修复入口，不让用户点启动后才找设置。
            let (key, label, request) = if !valid {
                ("folderAdd", t("重新定位", "Locate folder"), Action::Locate)
            } else if !self.java_ready() {
                ("java", t("选择 Java", "Choose Java"), Action::Java)
            } else {
                ("play", t("启动服务端", "Start server"), Action::Start)
            };
            let mut control = widgets::pane(ui, main, "start-server");
            // Java 回收不影响定位入口、查看日志和正常停服，只禁止重新占用或绑定运行时。
            let removing = valid && lib.java_removal_pending();
            if locked || self.forgetting || removing {
                control.disable();
            }
            if btn(
                &control,
                main,
                key,
                if compact { "" } else { label },
                label,
                Tone::Primary,
            )
            .on_disabled_hover_text(if removing {
                t("请等待 Java 回收完成", "Wait for Java removal to finish")
            } else {
                t("请先完成当前操作", "Finish the current action first")
            })
            .clicked()
            {
                action = Some(request);
            }
        }
        Ok(action)
    }

    /// 移除只取消登记。强制结束则可能损坏存档，两种操作分别确认，绝不通过同一个按钮提交。
    fn confirmation(&mut self, ui: &mut Ui) -> Result<Option<Action>> {
        let mut action = None;
        if self.forgetting {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    AMBER,
                    t(
                        "只从列表移除，保留目录和存档。",
                        "Files and worlds will be kept.",
                    ),
                );
                if button(ui, "trash", t("移除", "Remove"), false).clicked() {
                    self.forgetting = false;
                    action = Some(Action::Forget);
                }
                if icon(ui, "close", t("取消", "Cancel")).clicked() {
                    self.forgetting = false;
                }
            });
        }
        if self.force
            && let Some(process) = &mut self.process
        {
            ui.horizontal_wrapped(|ui| -> Result<()> {
                ui.colored_label(
                    ERROR,
                    t(
                        "强制结束可能损坏世界。",
                        "Force stopping may corrupt worlds.",
                    ),
                );
                if button(ui, "stop", t("强制结束", "Force stop"), false).clicked() {
                    process.child.kill()?;
                    // 用户确认且系统已接受强制终止，本轮即使恰好返回零也不能自动备份。
                    process.forced = true;
                    self.force = false;
                }
                if icon(ui, "close", t("取消", "Cancel")).clicked() {
                    self.force = false;
                }
                Ok(())
            })
            .inner?;
        }
        Ok(action)
    }

    /// 入口移动或丢失时保留修复、重新检查和旧文件位置，不尝试加载旧目录的配置。
    fn missing(&mut self, ui: &mut Ui, entry: &Path) {
        let area = ui.available_rect_before_wrap();
        // 失效入口仍提供原路径给用户核对。重试只重新校验此条记录，不改写登记信息。
        if !glass::active() {
            ui.painter().rect_filled(area, CORNER_RADIUS, SURFACE);
        }
        let roomy = area.height() > 176.;
        let mid = area.center();
        if roomy {
            // 修复入口在角色模式使用通用线图，不再叠放像素工具插画。
            let center = mid - vec2(0., 63.);
            if glass::active() {
                glyph(ui, "repair", centered(center, 32.), MINT);
            } else {
                items::draw(ui, centered(center, 47.), 1);
            }
        }
        if let Some(Err(error)) = &self.checked {
            let pos = if roomy { mid.y - 34. } else { mid.y - 44. };
            let region = rect(area.left() + 12., pos, area.width() - 24., 26.);
            line(ui, region, error, 15., true, TEXT, Align::Center);
            ui.interact(region, ui.id().with("entry-error"), Sense::hover())
                .on_hover_text(error);
            let path = entry.display().to_string();
            let path_rect = region.translate(vec2(0., 25.));
            let fitted = fit_middle(&path, path_rect.width(), |s| {
                ui.painter()
                    .layout_no_wrap(s.to_owned(), face(13., false), MUTED)
                    .size()
                    .x
            });
            line(ui, path_rect, &fitted, 13., false, MUTED, Align::Center);
            ui.interact(path_rect, ui.id().with("missing-path"), Sense::hover())
                .on_hover_text(path);
        }
        // 原目录丢失时也能查阅回执并恢复副本，不要求先伪造一个可启动入口。
        let tools = mid + vec2(0., if roomy { 49. } else { 28. });
        if btn(ui, centered(tools + vec2(21., 0.), 34.), "history", "",
            t("备份与回档", "Backups"), Tone::Plain).clicked()
        {
            self.tab = deck::BACKUPS;
            ui.ctx().request_repaint();
        }
        if btn(
            ui,
            centered(tools - vec2(21., 0.), 34.),
            "refresh",
            "",
            t("重新检查入口", "Check entry again"),
            Tone::Plain,
        )
        .clicked()
        {
            self.checked = None;
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        lib: &mut Library,
        server: &Server,
        locked: bool,
        busy: bool,
        running_dirs: &[library::DirectoryId],
    ) -> Result<Option<Action>> {
        // 仅在进入服务端或显式重试时检查一次。渲染每一行日志都不会触碰磁盘。
        let running = self.process.is_some();
        if !running {
            let path = server.java_path(lib);
            if self.checked.is_none()
                || self.checked_java.as_ref().map(|(saved, _)| saved.as_path()) != path
            {
                // 全局改选、回收清理和服务端切换都会使旧结论失效；同一帧各处共用一次检查。
                self.checked_java = path.map(|path| (path.to_owned(), usable_java(path)));
            }
        }
        let valid = running
            || self
                .checked
                .get_or_insert_with(|| {
                    validate(&server.entry)
                        .map(|folder| EntryInfo {
                            // 仅明确不存在时才说明首启流程，遇到访问问题不推断用户是否已经阅读过协议。
                            eula_missing: matches!(folder.join("eula.txt").try_exists(), Ok(false)),
                        })
                        .map_err(|e| format!("{e:#}"))
                })
                .is_ok();
        // 确认条和备份结果先占位。缩小时先压缩插图，不让按钮、输入框或命令栏互相覆盖。
        let mut action = self.confirmation(ui)?;
        if let Some(copy) = &self.copy {
            // 备份结果仅留在发起任务的条目里，路径过长时悬停查看，关闭提示不会删除备份。
            let row = ui
                .allocate_exact_size(vec2(ui.available_width(), 32.), Sense::hover())
                .0;
            glyph(
                ui,
                "check",
                centered(row.left_center() + vec2(11., 0.), 17.),
                MINT,
            );
            let label = row
                .with_min_x(row.left() + 28.)
                .with_max_x(row.right() - 40.);
            let path = copy.display().to_string();
            middle_line(ui, label, &path, 14., false, TEXT);
            // 点击结果直接定位 ZIP 所在目录或新恢复的目录，不会执行归档中的入口。
            if hit(ui, label, "backup-result", &path).clicked() {
                let folder = if copy.is_dir() { copy.as_path() } else {
                    copy.parent().context("找不到服务端备份目录。")?
                };
                packs::check_local(folder)?;
                let _folder = identify_directory(folder)?;
                open::that_detached(folder)?;
            }
            if btn(
                ui,
                centered(row.right_center() - vec2(16., 0.), 32.),
                "close",
                "",
                t("关闭备份提示", "Dismiss backup path"),
                Tone::Tab,
            )
            .clicked()
            {
                self.copy = None;
            }
        }
        let expanded = valid && self.backup.is_none() && self.pending.is_none() && self.overview_visible();
        let editable = !locked && !running && !self.forgetting;
        let space = ui.available_rect_before_wrap();
        let (area, deck) = if expanded {
            // 总览的场景和工具盘一起进入；普通工具页则只过渡固定标题与导航下方的正文。
            SessionPage::Overview.enter(ui);
            // 下缘固定两个实际启动参数。物件栏与场景按窗口高度分配余量，保证最小窗口可正常启动。
            let stage = self.environment(ui, lib, server, editable, &mut action);
            // 确认提示和备份路径同时出现时，给紧凑标题留出完整的 64 点，下面仍保留整排工具热区。
            let dock_height = if glass::active() {
                (stage.height() * 0.264).clamp(69., 132.).min((stage.height() - 70.).max(40.))
            } else {
                (stage.height() * 0.264).clamp(69., 153.)
            };
            let deck = stage.with_min_y((stage.bottom() - dock_height).max(stage.top()));
            let gap = (stage.height() * 0.026).clamp(5., 18.);
            (stage.with_max_y((deck.top() - gap).max(stage.top())), deck)
        } else {
            let height = if space.height() < 392. { 64. } else { 83. };
            let banner = ui
                .allocate_exact_size(vec2(space.width(), height), Sense::hover())
                .0;
            (banner, Rect::NOTHING)
        };
        let header = Header {
            area,
            expanded,
            locked,
            valid,
            busy,
        };
        action = self.header(ui, lib, server, header)?.or(action);
        // 任务先于失效入口页展示，原服丢失的情况下回档仍然可以查看进度和取消。
        if let Some(task) = &self.backup {
            let page = if self.restoring { SessionPage::Restore } else { SessionPage::Backup };
            page.enter(ui);
            working(ui, task);
            return Ok(action);
        }
        if let Some(pending) = &self.pending {
            // 自动备份从排队转入执行仍是同一页，不按任务阶段或进度重新入场。
            SessionPage::Backup.enter(ui);
            ui.horizontal(|ui| {
                if pending.job.can_cancel() && icon(ui, "close", t("取消备份", "Cancel backup")).clicked() {
                    pending.job.cancel();
                }
                clipped(ui, &pending.job.snapshot().phase);
            });
            return Ok(action);
        }
        if !valid && self.tab == deck::BACKUPS {
            if icon(ui, "back", t("返回工作区", "Back to workspace")).clicked() {
                self.tab = 0;
            }
            SessionPage::MissingBackups.enter(ui);
            return Ok(self.history.show(ui, lib, server, false, editable && !busy, false)?.or(action));
        }
        if !valid {
            // 失效入口保留实际路径与重试，允许重新选择完整目录或单独更换启动文件。
            let available = self.environment(ui, lib, server, editable, &mut action);
            SessionPage::Missing.enter(ui);
            self.missing(
                &mut widgets::pane(ui, available, "missing-entry"),
                &server.entry,
            );
            return Ok(action);
        }
        if expanded {
            if let Some(tab) = deck::tools(ui, deck) {
                self.tab = tab;
                ui.ctx().request_repaint();
            }
            return Ok(action);
        }

        // 运行中首项是控制台，停服后首项返回世界。使用原页画完点击帧，保证失焦写回原文件。
        let tab = self.tab;
        let next = deck::navigation(ui, tab, running);
        // 按本帧正在绘制的页签入场，不提前消费 next，确保旧输入框先完成失焦写回。
        let page = if tab == 0 { SessionPage::Console } else { SessionPage::Tool(tab) };
        page.enter(ui);
        if tab == 0 {
            self.terminal.show(
                ui,
                ui.available_rect_before_wrap(),
                self.process.as_mut(),
                &self.console,
            )?;
        } else if tab == deck::BACKUPS {
            // 可以在运行中配置下一次正常停服，但文件读写入口必须等 Java 完全退出。
            action = self.history.show(ui, lib, server, true, editable && !busy, !locked)?.or(action);
        } else {
            ScrollArea::vertical()
                .id_salt(("server-editor", tab))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 8.).max(1.));
                    // 两个登记入口可能共用同一目录，备份期间不能通过另一个入口改写配置。
                    if locked && !running {
                        ui.disable();
                    }
                    self.editor.show(
                        ui,
                        &server.entry,
                        self.process.as_ref(),
                        tab - 1,
                        running_dirs,
                    )
                })
                .inner?;
        }
        if let Some(next) = next {
            self.tab = next;
            self.show_output = false;
            ui.ctx().request_repaint();
        }
        Ok(action)
    }
}
