//! 批量更新在获取兼容版本后挂起，主线程只处理选项和按需读取的公开日志。
use super::*;
use packs::updates::UpdateRow;

pub(super) struct Review {
    instance: Instance,
    ignored: Vec<bool>,
    rows: Vec<UpdateRow>,
    selected: Vec<bool>,
    skipped: usize,
    failed: Vec<String>,
    reply: Sender<Vec<bool>>,
    job: Job,
    open: Option<usize>,
    log: Option<Task<String>>,
    body: String,
}
/// 取消下载、关闭窗口与点取消都释放独立的应答通道，不触发备份或下载。
pub(super) fn choose(
    hooks: &Hooks,
    job: &Job,
    instance: &Instance,
    rows: Vec<UpdateRow>,
    skipped: usize,
    failed: &[String],
) -> Result<Vec<bool>> {
    let (reply, rx) = mpsc::channel();
    job.progress("等待选择更新项目", 0, 0);
    hooks.send(Prompt::Review(Review {
        instance: instance.clone(),
        ignored: vec![false; rows.len()],
        selected: vec![true; rows.len()],
        rows,
        skipped,
        failed: failed.to_vec(),
        reply,
        job: job.clone(),
        open: None,
        log: None,
        body: String::new(),
    }));
    loop {
        job.check()?;
        match rx.recv_timeout(Duration::from_millis(120)) {
            Ok(flags) => return Ok(flags),
            Err(mpsc::RecvTimeoutError::Disconnected) => anyhow::bail!("任务已取消。"),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
        }
    }
}
impl Launcher {
    pub(super) fn review_dialog(&mut self, ctx: &Context) {
        let Some(mut q) = self.review.take() else {
            return;
        };
        if q.job.cancelled() {
            return;
        }
        if let Some(res) = Task::take(&mut q.log) {
            q.body = res.unwrap_or_else(|e| format!("{e:#}"));
        }
        let mut cancel = false;
        let mut apply = false;
        let result = dialogs::modal("update-review").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 76.).clamp(280., 704.));
            dialogs::heading(ui, "update", "模组更新预览", MINT);
            ui.add(Label::new(&q.instance.name).truncate())
                .on_hover_text(&q.instance.name);
            ui.horizontal_wrapped(|ui| {
                // 全选只操作可更新的项目，不能意外重新启用忽略的发布。
                let mut all = q
                    .selected
                    .iter()
                    .zip(&q.ignored)
                    .all(|(v, skip)| *v || *skip);
                if ui
                    .add_enabled(q.ignored.contains(&false), crate::design::pixel_check(&mut all, "全选"))
                    .changed()
                {
                    for (v, skip) in q.selected.iter_mut().zip(&q.ignored) {
                        *v = all && !*skip;
                    }
                }
                ui.colored_label(MUTED, format!("已跳过 {} 项", q.skipped));
                if !q.failed.is_empty() {
                    ui.colored_label(AMBER, format!("查询失败 {} 项", q.failed.len()));
                }
            });
            ui.separator();
            let allowed = UpdateRow::effective(&q.rows, &q.selected);
            // 将错误、版本和详情放入同一滚动区，窄屏中仍保留取消和提交入口。
            ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 264.).clamp(100., 490.))
                .show(ui, |ui| {
                    for msg in &q.failed {
                        ui.add(Label::new(RichText::new(msg).color(AMBER)).wrap());
                    }
                    for (i, row) in q.rows.iter().enumerate() {
                        ui.push_id(i, |ui| {
                            let show = q.open == Some(i);
                            let mut request = None;
                            ui.horizontal(|ui| {
                                if q.ignored[i] {
                                    ui.add_enabled(false, crate::design::pixel_check(&mut false, ""))
                                        .on_disabled_hover_text("已忽略此版本");
                                } else if q.selected[i] && !allowed[i] {
                                    ui.add_enabled(false, crate::design::pixel_check(&mut false, ""))
                                        .on_disabled_hover_text("未选择的模组仍锁定这个前置版本");
                                } else {
                                    ui.add(crate::design::pixel_check(&mut q.selected[i], ""));
                                }
                                let title = if row.enabled {
                                    row.name.clone()
                                } else {
                                    format!("{} · 已禁用", row.name)
                                };
                                ui.add_sized(
                                    [(ui.available_width() - 92.).max(32.), 26.],
                                    Label::new(RichText::new(&title).strong()).truncate(),
                                )
                                .on_hover_text(title);
                                // 点击立即保存，可在本次预览内恢复。取消更新不会撤销已设置的提醒偏好。
                                let ignore = !q.ignored[i];
                                let (symbol, tip) = if ignore {
                                    ("unwear", "忽略这个版本，后续新版仍提示")
                                } else {
                                    ("restore", "恢复此版本的更新提醒")
                                };
                                if icon(ui, symbol, tip).clicked() {
                                    let result = packs::updates::set_ignored(
                                        &self.lib.root,
                                        &q.instance.target(),
                                        &row.next,
                                        ignore,
                                    );
                                    if self.report(result).is_some() {
                                        q.ignored[i] = ignore;
                                        q.selected[i] = !ignore;
                                    }
                                }
                                if icon(ui, if show { "up" } else { "down" }, "更新日志").clicked()
                                {
                                    q.open = (!show).then_some(i);
                                    q.log = None;
                                    q.body.clear();
                                    if !show {
                                        request = Some(false);
                                    }
                                }
                            });
                            ui.add(
                                Label::new(
                                    RichText::new(format!(
                                        "{}   →   {}",
                                        row.current, row.next.name
                                    ))
                                    .color(MUTED),
                                )
                                .wrap(),
                            );
                            if !row.added.is_empty() {
                                ui.colored_label(
                                    AMBER,
                                    format!("新增必需依赖  {}", row.added.join("、")),
                                );
                            }
                            if !row.removed.is_empty() {
                                ui.colored_label(
                                    MUTED,
                                    format!("不再要求  {}", row.removed.join("、")),
                                );
                            }
                            if show && q.open == Some(i) {
                                ui.horizontal_wrapped(|ui| {
                                    if button(ui, "", "原文", false).clicked() {
                                        request = Some(false);
                                    }
                                    if button(ui, "", "翻译", false)
                                        .on_hover_text("将这份公开日志发送至 Index-Translate")
                                        .clicked()
                                    {
                                        request = Some(true);
                                    }
                                    if q.log.is_some() {
                                        liquid::waiting(ui);
                                    }
                                });
                                ui.add(Label::new(&q.body).wrap().selectable(true));
                            }
                            if let Some(translate) = request {
                                let release = row.next.clone();
                                q.body.clear();
                                q.log = Some(Task::start(ctx, "读取更新日志", move |job| {
                                    packs::updates::changelog(&release, translate, job)
                                }));
                            }
                            ui.separator();
                        });
                    }
                });
            ui.horizontal_wrapped(|ui| {
                cancel = button(ui, "", "取消", false).clicked();
                let effective = UpdateRow::effective(&q.rows, &q.selected);
                let n = effective.iter().filter(|&&v| v).count();
                let held = q.selected.iter().filter(|&&v| v).count() - n;
                if held > 0 {
                    ui.colored_label(AMBER, format!("保留 {held} 个精确前置"));
                }
                ui.add_enabled_ui(n > 0, |ui| {
                    apply = button(ui, "update", &format!("更新所选  {n}"), true).clicked();
                });
            });
        });
        if apply {
            let _ = q.reply.send(q.selected);
        } else if !cancel && !result.should_close() {
            self.review = Some(q);
        }
    }
}
