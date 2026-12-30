//! 实时日志、归档和崩溃页共享同一套诊断弹层。只传递不可变目标，操作不依赖当前首页选择。
use super::{
    bundle::{Origin, Preview},
    documents::{self, Document},
    ledger::{self, Event},
    text,
};
use crate::{
    app::{Launcher, dialogs},
    design::{AMBER, BG, CORNER_RADIUS, ERROR, MINT, MUTED, TEXT, button, face, icon},
    job::Task,
    library::Instance,
    locale::{english, tr},
};
use anyhow::ensure;
use egui::*;
use std::{path::PathBuf, time::SystemTime};

#[derive(Clone)]
enum Tool {
    #[cfg(windows)]
    Hang,
    History,
    Reports,
    Bundle,
    Archive(Option<Document>),
}

impl Tool {
    fn title(&self) -> (&'static str, &'static str) {
        match self {
            #[cfg(windows)]
            Self::Hang => ("inspect", text("卡死现场诊断", "Hang diagnostics")),
            Self::History | Self::Reports => ("history", text("崩溃历史", "Crash history")),
            Self::Bundle | Self::Archive(_) => {
                ("package", text("脱敏诊断包预览", "Redacted bundle preview"))
            }
        }
    }

    fn request(self, ctx: &Context, item: &Instance) {
        // 设置页临时借出了 Launcher。沿用帧内请求机制，不把任务句柄或选中的路径序列化到设置。
        ctx.data_mut(|data| {
            data.insert_temp(
                Id::new("local-diagnostic-request"),
                Some((item.clone(), self)),
            )
        });
        ctx.request_repaint();
    }
}

enum Output {
    #[cfg(windows)]
    Threads(Vec<String>),
    History(Vec<Vec<Event>>, usize),
    Preview(Preview),
    Saved(PathBuf),
}

pub(in crate::app) struct Panel {
    item: Instance,
    tool: Tool,
    task: Option<Task<Output>>,
    output: Option<Output>,
    selected: usize,
    error: String,
    dismiss: bool,
}

impl Launcher {
    /// 关窗时仍持有导出与线程采集句柄，直到收到真正结束的通知。已提交的 ZIP 不可强行中断。
    pub(in crate::app) fn diagnostics_busy(&self) -> bool {
        self.diagnostic_panel
            .as_ref()
            .is_some_and(|panel| panel.task.is_some())
    }

    pub(crate) fn request_crash_history(ctx: &Context, item: &Instance) {
        Tool::History.request(ctx, item);
    }

    pub(crate) fn request_archive_bundle(
        ctx: &Context,
        item: &Instance,
        selected: Option<(PathBuf, u64, SystemTime, (u64, u128))>,
    ) {
        // 归档页只交出本轮可见的选中项，读取前在后台重新检查位置、大小和时间。
        Tool::Archive(selected.map(|(path, size, modified, identity)| Document {
            path,
            size,
            modified,
            identity: Some(identity),
            offset: 0,
        }))
        .request(ctx, item);
    }

    pub(in crate::app) fn request_live_bundle(ctx: &Context, item: &Instance) {
        Tool::Bundle.request(ctx, item);
    }

    #[cfg(windows)]
    pub(in crate::app) fn request_thread_samples(ctx: &Context, item: &Instance) {
        Tool::Hang.request(ctx, item);
    }

    pub(in crate::app) fn show_diagnostic_tools(&mut self, ctx: &Context) {
        let request = ctx
            .data_mut(|data| {
                data.remove_temp::<Option<(Instance, Tool)>>(Id::new("local-diagnostic-request"))
            })
            .flatten();
        if self.closing {
            if let Some(mut panel) = self.diagnostic_panel.take()
                && let Some(task) = &panel.task
            {
                task.job.cancel();
                let cancelled = task.job.cancelled();
                match Task::take(&mut panel.task) {
                    None => self.diagnostic_panel = Some(panel),
                    Some(Err(error)) if !cancelled => {
                        self.closing = false;
                        self.warn(error);
                    }
                    _ => {}
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(60));
            }
            return;
        }
        if let Some((item, tool)) = request {
            // 若并行实例的崩溃弹窗抢占了当前采集，保留它的后续操作；不取消或覆盖正在发布的包。
            if self.diagnostic_panel.is_some() {
                ctx.data_mut(|data| {
                    data.insert_temp(Id::new("local-diagnostic-request"), Some((item, tool)))
                });
            } else {
                if self.lib.instance(&item.id) != Some(&item) {
                    self.warn(text(
                        "实例已改变，请重新选择。",
                        "Instance changed. Select it again.",
                    ));
                    return;
                }
                let mut panel = Panel {
                    item,
                    tool,
                    task: None,
                    output: None,
                    selected: 0,
                    error: String::new(),
                    dismiss: false,
                };
                panel.start(self, ctx);
                self.diagnostic_panel = Some(panel);
                // 刚收起的崩溃弹窗可能仍持有这帧点击；下帧再显示新弹层。
                ctx.request_repaint();
                return;
            }
        }
        let Some(mut panel) = self.diagnostic_panel.take() else {
            return;
        };
        if self.lib.instance(&panel.item.id) != Some(&panel.item)
            && !matches!(panel.output, Some(Output::Saved(_)))
        {
            // 实例变化时不再展示旧预览。已交给系统发布的 ZIP 仍要等到真正结束，不能遗失回执。
            if let Some(task) = &panel.task {
                task.job.cancel();
                let cancelled = task.job.cancelled();
                match Task::take(&mut panel.task) {
                    None => {
                        self.diagnostic_panel = Some(panel);
                        ctx.request_repaint_after(std::time::Duration::from_millis(60));
                        return;
                    }
                    Some(Ok(saved @ Output::Saved(_))) => panel.output = Some(saved),
                    Some(Err(error)) if !cancelled => {
                        self.warn(error);
                        return;
                    }
                    _ => {}
                }
            }
            if !matches!(panel.output, Some(Output::Saved(_))) {
                self.warn(text(
                    "实例已变化，已关闭旧诊断。",
                    "Instance changed. The previous diagnostics were closed.",
                ));
                return;
            }
        }
        // 登录和高优先级提示不与诊断争抢输入；已收到的工作结果随原实例等待。
        if self.login.is_some()
            || self.trial.is_some()
            || !self.warnings.is_empty()
            || !self.diagnoses.is_empty()
            || !self.checks.is_empty()
        {
            self.diagnostic_panel = Some(panel);
            return;
        }
        if !panel.show(self, ctx) {
            self.diagnostic_panel = Some(panel);
        }
    }
}

impl Panel {
    fn start(&mut self, app: &Launcher, ctx: &Context) {
        self.error.clear();
        self.output = None;
        self.selected = 0;
        let item = self.item.clone();
        let root = app.lib.root.clone();
        let title = self.tool.title().1;
        match &self.tool {
            #[cfg(windows)]
            Tool::Hang => {
                // 选中实例、任务快照和真实控制台须属于同一次直属启动。绝不按进程名或窗口标题猜 PID。
                let target = app
                    .runs
                    .get(&item.id)
                    .filter(|play| {
                        play.item == item
                            && play.started.is_some()
                            && !play.finishing()
                            && play.options.wrapper.trim().is_empty()
                    })
                    .and_then(|play| play.runtime.as_ref())
                    .and_then(|runtime| {
                        super::hang::Target::managed(
                            app.consoles.get(&item.id)?,
                            runtime.path.clone(),
                        )
                    });
                let Some(target) = target else {
                    self.error = text(
                        "需要本轮直接受管的 Java 进程。",
                        "A directly managed JVM from this launch is required.",
                    )
                    .into();
                    return;
                };
                self.task = Some(Task::start(ctx, title, move |job| {
                    target.collect(&item, &root, job).map(Output::Threads)
                }));
            }
            Tool::History | Tool::Reports => {
                let reports = matches!(self.tool, Tool::Reports);
                self.task = Some(Task::start(ctx, title, move |job| {
                    job.check()?;
                    ensure!(
                        item.read_target(&root)? == item,
                        "{}",
                        text("实例已变化。", "Instance changed.")
                    );
                    let (events, skipped) = if reports {
                        documents::historical(&item, job)?
                    } else {
                        (ledger::read(&item)?, 0)
                    };
                    job.check()?;
                    let _guard = item.cover_guard()?;
                    ensure!(
                        item.read_target(&root)? == item,
                        "{}",
                        text("实例已变化。", "Instance changed.")
                    );
                    Ok(Output::History(ledger::groups(events), skipped))
                }));
            }
            Tool::Bundle | Tool::Archive(_) => {
                let origin = if let Tool::Archive(selected) = &self.tool {
                    Origin::Archive(selected.clone())
                } else if let Some(report) = app
                    .saved_reports
                    .get(&item.id)
                    .filter(|report| report.item == item)
                {
                    Origin::Crash(
                        report.incident.event.clone(),
                        report.sources.clone(),
                        app.consoles.get(&item.id).cloned(),
                    )
                } else if let Some(play) = app.runs.get(&item.id).filter(|play| play.item == item)
                    && let Some(console) = app.consoles.get(&item.id)
                {
                    let java = play
                        .runtime
                        .as_ref()
                        .map(|runtime| runtime.version.clone())
                        .unwrap_or_default();
                    Origin::Live(java, console.clone())
                } else {
                    // 只有实例编号还相同而没有本轮任务或报告时，不能把保留的旧控制台归给新目录。
                    Origin::Archive(None)
                };
                self.task = Some(Task::start(ctx, title, move |job| {
                    Preview::build(&root, &item, origin, job).map(Output::Preview)
                }));
            }
        }
    }

    fn export(&mut self, app: &Launcher, ctx: &Context) {
        let Some(Output::Preview(preview)) = &self.output else {
            return;
        };
        // 先由玩家逐项预览，再打开本地选择器。选择期间不持有目录锁，也不提前生成 ZIP。
        let title = text("导出脱敏诊断包", "Export redacted diagnostics");
        let Some(mut path) = rfd::FileDialog::new()
            .set_title(title)
            .set_file_name("KoLauncher-diagnostics.zip")
            .add_filter("ZIP", &["zip"])
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("zip");
        }
        let preview = preview.clone();
        let root = app.lib.root.clone();
        let item = self.item.clone();
        self.error.clear();
        self.task = Some(Task::start(ctx, title, move |job| {
            preview.export(&root, &item, path.clone(), job)?;
            Ok(Output::Saved(path))
        }));
    }

    fn show(&mut self, app: &Launcher, ctx: &Context) -> bool {
        if let Some(result) = Task::take(&mut self.task) {
            if self.dismiss {
                return true;
            }
            match result {
                Ok(output) => self.output = Some(output),
                Err(error) => {
                    eprintln!("本地诊断任务失败，{error:#}");
                    // 完整错误链只给本地日志，界面不回显底层路径或操作系统附带的原始文本。
                    let message = error.to_string();
                    self.error = if english()
                        && message
                            .chars()
                            .any(|character| ('\u{4e00}'..='\u{9fff}').contains(&character))
                    {
                        "Could not verify the instance, local files or destination. Refresh and try again.".into()
                    } else {
                        message
                    };
                }
            }
        }
        let (symbol, title) = self.tool.title();
        let mut close = false;
        let mut restart = false;
        let mut export = false;
        let dialog = dialogs::modal("diagnostic-tools").show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.set_width((screen.width() - 62.).clamp(245., 665.));
            dialogs::heading(
                ui,
                symbol,
                &format!("{title}  ·  {}", self.item.label()),
                MINT,
            );
            if let Some(task) = &self.task {
                let progress = task.job.snapshot();
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.add(Label::new(&progress.phase).truncate());
                    if progress.total != 0 {
                        ui.label(format!("{} / {}", progress.done, progress.total));
                    }
                });
                if task.job.can_cancel() {
                    close = button(ui, "close", tr("取消任务"), false).clicked();
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            // 限制滚动内容的可用高度，底部操作始终留在可见范围内；窄窗的选项和按钮可换行。
            let height = (screen.height() - 162.).clamp(96., 465.);
            let top = ui.cursor().top();
            if !self.error.is_empty() {
                ScrollArea::vertical()
                    .id_salt("diagnostic-error")
                    .max_height(48.)
                    .show(ui, |ui| {
                        ui.add(
                            Label::new(RichText::new(&self.error).color(ERROR))
                                .wrap()
                                .selectable(true),
                        );
                    });
            }
            if matches!(self.tool, Tool::History | Tool::Reports) {
                ui.horizontal_wrapped(|ui| {
                    let reports = matches!(self.tool, Tool::Reports);
                    if ui
                        .selectable_label(
                            !reports,
                            text("启动记录 · 64 次内", "Launches · up to 64"),
                        )
                        .clicked()
                        && reports
                    {
                        self.tool = Tool::History;
                        restart = true;
                    }
                    if ui
                        .selectable_label(reports, text("磁盘报告 · 24 份内", "Reports · up to 24"))
                        .clicked()
                        && !reports
                    {
                        self.tool = Tool::Reports;
                        restart = true;
                    }
                });
            }
            match &mut self.output {
                #[cfg(windows)]
                Some(Output::Threads(lines)) => {
                    show_lines(ui, "thread-rows", lines, height);
                }
                Some(Output::History(groups, skipped)) => {
                    let remaining = (height - (ui.cursor().top() - top)).max(50.);
                    ScrollArea::vertical()
                        .id_salt((
                            "fault-groups",
                            &self.item.uuid,
                            matches!(self.tool, Tool::Reports),
                        ))
                        .max_height(remaining)
                        .show(ui, |ui| history(ui, groups, *skipped));
                }
                Some(Output::Preview(preview)) => {
                    let remaining = (height - (ui.cursor().top() - top)).max(75.);
                    preview_body(ui, preview, &mut self.selected, remaining);
                }
                Some(Output::Saved(path)) => {
                    ui.horizontal(|ui| {
                        if icon(ui, "folder", text("打开导出目录", "Open export folder")).clicked()
                            && let Some(parent) = path.parent()
                            && let Err(error) = open::that_detached(parent)
                        {
                            self.error = error.to_string();
                        }
                        ui.add(
                            Label::new(path.display().to_string())
                                .truncate()
                                .selectable(true),
                        )
                        .on_hover_text(path.display().to_string());
                    });
                }
                None => (),
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if let Some(Output::Preview(preview)) = &self.output {
                    export = ui
                        .add_enabled_ui(preview.parts.iter().any(|part| part.included), |ui| {
                            button(ui, "download", text("导出 ZIP…", "Export ZIP…"), true).clicked()
                        })
                        .inner;
                }
                if !matches!(self.output, Some(Output::Saved(_))) {
                    restart |= icon(ui, "refresh", text("重新采集", "Collect again")).clicked();
                }
                close = icon(ui, "close", tr("关闭")).clicked();
            });
        });
        if close || dialog.should_close() {
            if let Some(task) = &self.task {
                // 提交阶段无法撤销，等待真实发布结果；可取消的采集先回收辅助工具，再允许新任务。
                if task.job.can_cancel() {
                    task.job.cancel();
                    self.dismiss = task.job.cancelled();
                }
                return false;
            }
            return true;
        }
        if restart {
            self.start(app, ctx);
        }
        if export {
            self.export(app, ctx);
        }
        false
    }
}

fn history(ui: &mut Ui, groups: &[Vec<Event>], skipped: usize) {
    if skipped != 0 {
        ui.colored_label(
            AMBER,
            format!(
                "{}  {skipped}",
                text("跳过不可验证的文件", "Unverified files skipped")
            ),
        );
    }
    if groups.is_empty() {
        ui.colored_label(MUTED, text("没有可归类的记录。", "No records to group."));
    }
    for (index, group) in groups.iter().enumerate() {
        let latest = &group[0];
        let first = group.last().expect("每组至少一项");
        let label = latest.signature.as_ref().map_or_else(
            || text("未识别 · 不合并", "Unidentified · separate event").to_owned(),
            |signature| format!("{}  ·  {}", signature.label, signature.short()),
        );
        ui.push_id((index, latest.at), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(label);
                ui.colored_label(
                    if group.len() > 1 { AMBER } else { MUTED },
                    format!("× {}", group.len()),
                );
            });
            if group.len() > 1 {
                ui.add(
                    Label::new(
                        RichText::new(format!(
                            "{}  {}   →   {}",
                            text("首次至最近", "First to latest"),
                            first.time(),
                            latest.time()
                        ))
                        .color(MUTED),
                    )
                    .wrap(),
                );
            }
            for (position, entry) in group.iter().enumerate() {
                let code = entry
                    .code
                    .map(|value| format!("  ·  {} {value}", text("退出码", "Exit code")))
                    .unwrap_or_default();
                ui.add(
                    Label::new(format!("{}{code}", entry.time()))
                        .wrap()
                        .selectable(true),
                );
                let environment = entry.environment.description();
                if !environment.is_empty() {
                    ui.add(Label::new(RichText::new(environment).color(MUTED)).wrap());
                }
                if let Some(older) = group.get(position + 1) {
                    for change in entry.environment.changes(&older.environment) {
                        ui.add(Label::new(RichText::new(change).color(AMBER)).wrap());
                    }
                }
            }
            ui.separator();
        });
    }
}

fn preview_body(ui: &mut Ui, preview: &mut Preview, selected: &mut usize, height: f32) {
    let top = ui.cursor().top();
    // 选中标签只负责查看；文件名前的复选图标控制是否随包导出，未选项仍可查看和重新加入。
    let part = &preview.parts[*selected];
    let title = format!("{}  ·  {}", part.label, part.name);
    ui.horizontal_wrapped(|ui| {
        ComboBox::from_id_salt("preview-file")
            .width((ui.available_width() - 48.).clamp(122., 310.))
            .selected_text(title)
            .show_ui(ui, |ui| {
                for (index, part) in preview.parts.iter().enumerate() {
                    let caption = if part.included {
                        part.label.to_owned()
                    } else {
                        format!("{} · {}", part.label, text("已排除", "excluded"))
                    };
                    ui.selectable_value(selected, index, caption);
                }
            });
        let part = &mut preview.parts[*selected];
        if icon(
            ui,
            if part.included {
                "box-full"
            } else {
                "box-empty"
            },
            text("包含在 ZIP 中", "Include in ZIP"),
        )
        .clicked()
        {
            part.included = !part.included;
        }
    });
    let hint = text(
        "仅导出勾选的预览文本。日志保留结构化事件和调用栈，省略聊天、参数及自由消息。",
        "Only checked preview text is exported. Logs keep structured events and stack frames, not chats, arguments or free text.",
    );
    ScrollArea::vertical()
        .id_salt("bundle-notes")
        .max_height((height * 0.28).clamp(27., 80.))
        .show(ui, |ui| {
            ui.add(Label::new(RichText::new(hint).color(MUTED)).wrap());
            for note in &preview.notes {
                ui.add(Label::new(RichText::new(note).color(AMBER)).wrap());
            }
        });
    let part = &preview.parts[*selected];
    let remaining = (height - (ui.cursor().top() - top)).max(42.);
    show_lines(ui, part.name, &part.rows, remaining);
}

fn show_lines(ui: &mut Ui, key: &str, rows: &[String], height: f32) {
    // 只绘制可见行，横向滚动保留方法名和缩进，复制看到的内容即为实际导出文本。
    Frame::new()
        .fill(BG)
        .corner_radius(CORNER_RADIUS)
        .inner_margin(6)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.;
            ui.spacing_mut().interact_size.y = 20.;
            ScrollArea::both()
                .id_salt(("diagnostic-rows", key))
                .max_height((height - 12.).max(30.))
                .auto_shrink([false, false])
                .show_rows(ui, 20., rows.len(), |ui, range| {
                    for index in range {
                        let row = &rows[index];
                        let color = if row.contains("BLOCKED") || row.contains("ERROR") {
                            AMBER
                        } else {
                            TEXT
                        };
                        ui.horizontal(|ui| {
                            ui.set_height(20.);
                            ui.add(
                                Label::new(RichText::new(row).font(face(13., false)).color(color))
                                    .extend()
                                    .selectable(true),
                            );
                        });
                    }
                });
        });
}
