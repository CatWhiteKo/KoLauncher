//! 每个本地服务端独立持有控制台视图。暂停只冻结可见快照，后台继续排空进程管道。
use super::*;
use std::sync::Arc;

// 行号来自共享日志，原始文本已经过脱敏。界面不保存命令历史，也不另外写出日志文件。
type Line = (u64, bool, Arc<str>);

#[derive(Default)]
pub(super) struct View {
    input: String,
    filter: String,
    issues: bool,
    frozen: Option<Vec<Line>>,
    follow: bool,
    copied: Option<Instant>,
}

fn severity(error: bool, line: &str) -> Color32 {
    // Brigadier 的解析错误和定位箭头通常走 INFO，筛选错误时要保留两行上下文。
    let body = line.split_once("]: ").map_or(line, |(_, text)| text);
    let rejected = body.ends_with("<--[HERE]")
        || matches!(
            body,
            "Incorrect argument for command"
                | "Unknown or incomplete command, see below for error"
                | "Unknown command"
                | "Expected whitespace to end one argument, but found trailing data"
        );
    if error || rejected || line.contains("ERROR") || line.contains("FATAL") {
        ERROR
    } else if line.contains("WARN") {
        AMBER
    } else {
        TEXT
    }
}

/// 只对形如 [时:分:秒] [线程/级别]: 正文 的可见行分色。保留原字符串及标点，
/// 文字选择、查找和复制看到的内容完全相同，非标准核心的日志直接使用原样文本。
fn formatted(text: &str, color: Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let mut append = |part: &str, ink| {
        job.append(part, 0., TextFormat::simple(face(14., false), ink));
    };
    let mut rest = text;
    // 首段必须是完整的时间前缀，避免把聊天消息或异常堆栈中的括号误当成日志元信息。
    if let Some(prefix) = text.get(..11)
        && prefix.as_bytes().iter().enumerate().all(|(i, &b)| match i {
            0 => b == b'[',
            3 | 6 => b == b':',
            9 => b == b']',
            10 => b == b' ',
            _ => b.is_ascii_digit(),
        })
    {
        append(prefix, MUTED);
        rest = &text[prefix.len()..];
        if rest.starts_with('[')
            && let Some(stop) = rest.find("]: ")
        {
            let (source, body) = rest.split_at(stop + 3);
            append(source, if color == TEXT { MINT } else { color });
            rest = body;
        }
    }
    append(rest, color);
    job
}

impl View {
    /// 退出后解除暂停，确保看得见最后的退出信息。没有成功发送的命令不带到下一次运行。
    pub(super) fn finish(&mut self) {
        self.input.clear();
        self.frozen = None;
        self.follow = true;
    }

    /// 不输出虚构的开服进度。进程尚未写出首行时，仅显示等待状态。
    fn placeholder(ui: &Ui, area: Rect, working: bool) {
        let center = area.center();
        let text = if working {
            t("等待服务端输出", "Waiting for server output")
        } else {
            t("没有匹配的日志", "No matching log lines")
        };
        let mut label = area.shrink2(vec2(12., 0.));
        if area.height() > 80. {
            glyph(
                ui,
                if working { "terminal" } else { "search" },
                centered(center - vec2(0., 17.), 24.),
                MUTED,
            );
            label = label.with_min_y(center.y + 4.).with_max_y(center.y + 30.);
        }
        line(ui, label, text, 14., false, MUTED, Align::Center);
        ui.interact(label, ui.id().with("console-help"), Sense::hover())
            .on_hover_text(text);
    }

    /// 命令栏始终留在滚动区外。回车与纸飞机共用同一条验证和发送路径。
    fn command(&mut self, ui: &mut Ui, area: Rect, process: &mut Running) -> Result<()> {
        // 新进程复用同一个登记标识，但不能通过撤销栈找回上个进程尚未提交的命令。
        let mut body = widgets::pane(ui, area, ("server-command", process.started));
        let id = body.id().with("command");
        let focus = body.memory(|m| m.has_focus(id));
        liquid::field(&body, id, area, focus);
        glyph(
            &body,
            "terminal",
            centered(area.left_center() + vec2(22., 0.), 19.),
            MINT,
        );
        let field = area.shrink2(vec2(42., 3.));
        // 单行输入框会将粘贴的换行改为空格，必须在控件改写原文之前识别多条命令。
        let rejected = focus
            && body.input_mut(|input| {
                let before = input.events.len();
                input.events.retain(|event| {
                    !matches!(event, egui::Event::Paste(text)
                if text.contains(['\n', '\r', '\0']))
                });
                before != input.events.len()
            });
        let entry = body.place(
            field,
            TextEdit::singleline(&mut self.input)
                .id(id)
                .margin(Margin::ZERO)
                .frame(false)
                .vertical_align(Align::Center)
                .desired_width(field.width())
                // 多留一位用于检测截断，绝不执行长命令的前半段。
                .char_limit(2049)
                .hint_text(t("输入服务端命令", "Enter a server command")),
        );
        let send = widgets::tool(
            &mut body,
            centered(area.right_center() - vec2(22., 0.), 34.),
            "send",
            t("发送命令  Enter", "Send command  Enter"),
            Tone::Tab,
            !self.input.trim().is_empty(),
        );
        let enter = entry.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        ensure!(!rejected, "一次只能粘贴一条命令。");
        if send || enter {
            if !self.input.trim().is_empty() {
                ensure!(
                    !self.input.contains(['\n', '\r', '\0']),
                    "一次只能执行一条命令。"
                );
                ensure!(
                    self.input.chars().count() <= 2048,
                    "命令不能超过 2048 个字符。"
                );
                process.submit(self.input.trim().to_owned())?;
                self.input.clear();
                // 未暂停时主动跟随执行结果，避免滚动在旧日志处误以为命令无响应。
                self.follow = self.frozen.is_none();
            }
            entry.request_focus();
        }
        Ok(())
    }

    /// 只清当前服务端的内存记录，解除停录和暂停快照；筛选偏好和未发送的命令原样保留。
    fn clear(&mut self, console: &game::Console) {
        console.clear();
        self.frozen = None;
        self.copied = None;
        self.follow = true;
    }

    /// 复制只取当前筛选结果；停录状态直接读后台缓冲区，暂停显示期间也能看到上限提示。
    fn output(&mut self, ui: &mut Ui, area: Rect, console: &game::Console, live: bool) {
        let short = area.height() < 130.;
        let tools = area
            .shrink2(vec2(10., 0.))
            .with_min_y(area.top() + if short { 4. } else { 10. });
        let row = tools.with_max_y(tools.top() + 34.);
        let tool = |n: f32| centered(row.right_center() - vec2(17. + 38. * n, 0.), 34.);
        let warnings = tool(if live { 3. } else { 1. });
        let mut field = row.with_max_x(warnings.left() - 8.);
        let stopped = console.stopped_at_limit();
        if stopped {
            // 停服后也要标明日志不完整。窄窗只留状态图标，避免挤占搜索框的输入区域。
            let width = if english() { 88. } else { 72. };
            let compact = field.width() < width + 100.;
            let status = field.with_min_x(field.right() - if compact { 22. } else { width });
            field.max.x = status.left() - 6.;
            glyph(
                ui,
                "stop",
                centered(status.left_center() + vec2(11., 0.), 15.),
                AMBER,
            );
            if !compact {
                line(
                    ui,
                    status.with_min_x(status.left() + 24.),
                    t("已停录", "Log full"),
                    14.,
                    true,
                    AMBER,
                    Align::Min,
                );
            }
            ui.interact(status, ui.id().with("server-log-full"), Sense::hover())
                .on_hover_text(if live {
                    t("日志已达上限，清空后恢复记录", "Log limit reached. Clear to resume recording.")
                } else {
                    t("日志已达上限，后续输出未记录", "Log limit reached. Later output was not recorded.")
                });
        }
        self.follow |= search_field(
            ui,
            field,
            "server-log-search",
            &mut self.filter,
            t("筛选日志", "Filter logs"),
            true,
        )
        .changed();
        let active = |on| if on { Tone::Active } else { Tone::Tab };
        if btn(
            ui,
            warnings,
            "notice",
            "",
            t("只看警告和错误", "Warnings and errors only"),
            active(self.issues),
        )
        .clicked()
        {
            self.issues = !self.issues;
            self.follow = true;
        }
        if live {
            // 清空先于读取本帧快照，避免已清除的旧行再次显示或仍然可以被复制。
            let tip = if stopped {
                t(
                    "清空全部内存日志并恢复记录",
                    "Clear all in-memory logs and resume recording",
                )
            } else {
                t("清空全部内存日志", "Clear all in-memory logs")
            };
            let tone = if stopped { Tone::Stop } else { Tone::Tab };
            if btn(ui, tool(2.), "trash", "", tip, tone).clicked() {
                self.clear(console);
                ui.ctx().request_repaint();
            }
            let frozen = self.frozen.is_some();
            let (key, label) = if frozen {
                ("play", t("继续显示", "Resume output"))
            } else {
                ("pause", t("暂停显示", "Pause output"))
            };
            if btn(ui, tool(1.), key, "", label, active(frozen)).clicked() {
                // 只有用户明确暂停时才保留额外的有界快照，继续后立即释放引用。
                self.frozen = (!frozen).then(|| console.lines());
                self.follow = frozen;
            }
        }

        // 行文本通过 Arc 与进程共享。只保留符合条件的引用，避免复制每行字符串。
        let snapshot;
        let all = if let Some(saved) = &self.frozen {
            saved
        } else {
            snapshot = console.lines();
            &snapshot
        };
        let needle = self.filter.trim().to_lowercase();
        let selected: Vec<_> = all
            .iter()
            .filter(|(_, err, text)| {
                (!self.issues || severity(*err, text) != TEXT)
                    && (needle.is_empty() || text.to_lowercase().contains(&needle))
            })
            .collect();
        // 完成反馈限时回到复制图标，不在控制台插入系统提示干扰查询。
        let copied = self
            .copied
            .is_some_and(|at| at.elapsed() < Duration::from_millis(1100));
        if widgets::tool(
            ui,
            tool(0.),
            if copied { "check" } else { "copy" },
            t("复制筛选结果", "Copy visible output"),
            Tone::Tab,
            !selected.is_empty(),
        ) {
            ui.ctx().copy_text(
                selected
                    .iter()
                    .map(|(_, _, s)| s.as_ref())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            self.copied = Some(Instant::now());
            ui.ctx().request_repaint_after(Duration::from_millis(1120));
        }
        let body = area.with_min_y(row.bottom() + if short { 4. } else { 10. });
        if body.height() < 15. {
            return;
        }
        if selected.is_empty() {
            Self::placeholder(ui, body, all.is_empty() && live);
            return;
        }
        // 虚拟行距与实际占位保持一致，滚轮向上会暂停自动跟随，回到底部会继续跟随。
        let margin = vec2(12., if short { 2. } else { 6. });
        let mut pane = widgets::pane(ui, body.shrink2(margin), "server-output");
        pane.spacing_mut().item_spacing.y = 0.;
        pane.spacing_mut().interact_size.y = 21.;
        let mut scroll = ScrollArea::both()
            .id_salt("server-lines")
            .stick_to_bottom(true)
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.follow) {
            scroll = scroll.vertical_scroll_offset(
                (selected.len() as f32 * 21. - pane.available_height()).max(0.),
            );
        }
        // 行号栏统一按最后一行的位数分配，正文从固定的左边缘开始，超长行仅扩大横向滚动范围。
        let digits = selected.last().map_or(1, |(n, _, _)| n.to_string().len());
        let gutter = (digits as f32 * 8. + 5.).max(22.);
        scroll.show_rows(&mut pane, 21., selected.len(), |ui, range| {
            for (id, err, text) in &selected[range] {
                // 每行使用独立标识，防止淘汰旧行时把选中的文字错移到下一条日志。
                ui.push_id(id, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_height(21.);
                        let number = ui.allocate_exact_size(vec2(gutter, 21.), Sense::hover()).0;
                        let color = severity(*err, text);
                        line(ui, number, &id.to_string(), 12., false, MUTED, Align::Max);
                        // 警告和错误在行号旁留一条色标，横向长日志也能沿着左边界快速定位。
                        if color != TEXT {
                            ui.painter().rect_filled(
                                rect(number.left(), number.top() + 4., 2., 13.),
                                1,
                                color,
                            );
                        }
                        ui.add(Label::new(formatted(text, color)).extend().selectable(true));
                    });
                });
            }
        });
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        process: Option<&mut Running>,
        console: &game::Console,
    ) -> Result<()> {
        // 进程结束后保留原日志和筛选，仅收回命令输入，等待下一次启动。
        let mut panel = area;
        let live = process.is_some();
        if let Some(process) = process.filter(|proc| !proc.stopping) {
            let command = area.with_min_y((area.bottom() - 43.).max(area.top()));
            self.command(ui, command, process)?;
            panel.max.y = (command.top() - 10.).max(area.top());
        }
        if panel.height() < 1. {
            return Ok(());
        }
        // 日志已有外层玻璃保护，只给可滚动的输出区上一层薄底，命令输入和状态色维持原样。
        ui.painter().rect_filled(panel, CORNER_RADIUS, group_fill(SURFACE));
        let mut output = widgets::pane(ui, panel, "server-console");
        self.output(&mut output, panel, console, live);
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn clear_resumes_full_server_console() {
    let console = game::Console::configured(crate::library::preferences::Behavior {
        console_lines: 1,
        stop_at_limit: true,
        ..Default::default()
    });
    console.push("first", false);
    let mut view = View {
        frozen: Some(console.lines()),
        input: "list".into(),
        ..Default::default()
    };
    // 暂停的是显示，后台继续接收下一行并触发停录；清空必须同时释放快照和写入限制。
    console.push("second", false);
    assert!(console.stopped_at_limit());
    view.clear(&console);
    assert!(view.frozen.is_none() && view.follow);
    assert_eq!(view.input, "list");
    assert!(!console.stopped_at_limit() && console.lines().is_empty());
    console.push("third", false);
    assert_eq!(console.lines()[0].2.as_ref(), "third");
}
