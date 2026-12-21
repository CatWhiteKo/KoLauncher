//! 任务控制集中在一个滚动面板，窄窗口保留图标和悬停提示。行操作在列表绘制结束后提交。
use super::*;
use progress::size;
fn t(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}
fn action(ui: &Ui, row: Rect, index: usize, key: &str, tip: &str) -> bool {
    let area = centered(row.right_center() - vec2(17. + index as f32 * 34., 0.), 30.);
    btn(
        ui,
        area,
        key,
        "",
        tip,
        if key == "close" {
            Tone::Stop
        } else {
            Tone::Tab
        },
    )
    .clicked()
}
fn row(ui: &mut Ui, title: &str, detail: &str, color: Color32, buttons: usize) -> Rect {
    let (_, area) = ui.allocate_space(vec2(ui.available_width(), 54.));
    let width = (area.width() - 34. * buttons as f32 - 12.).max(1.);
    let top = rect(area.left() + 4., area.top() + 3., width, 23.);
    line(ui, top, title, 15., true, TEXT, Align::Min);
    line(
        ui,
        top.translate(vec2(0., 22.)),
        detail,
        13.,
        false,
        color,
        Align::Min,
    );
    ui.interact(
        Rect::from_min_size(top.min, vec2(width, 44.)),
        ui.next_auto_id(),
        Sense::hover(),
    )
    .on_hover_text(format!("{title} · {detail}"));
    area
}
fn live(ui: &mut Ui, job: &Job, title: &str, controls: bool) {
    let p = job.snapshot();
    let (downloaded, speed) = job.traffic();
    let phase = if job.paused() {
        t("已暂停", "Paused")
    } else {
        &p.phase
    };
    let mut detail = format!(
        "{phase}   ·   {} /s   ·   {}",
        size(speed),
        size(downloaded)
    );
    if let Some((done, total)) = p.bytes
        && total > done
        && speed > 0
        && !job.paused()
    {
        let eta = (total - done).div_ceil(speed);
        detail.push_str(&format!(
            "   ·   {} {}:{:02}",
            t("剩余", "ETA"),
            eta / 60,
            eta % 60
        ));
    }
    if let Some(files) = job.install_details() {
        if let Some(slots) = job.game_slots() {
            detail.push_str(&format!("   ·   {} {slots}", t("并发上限", "Concurrency")));
        }
        // 汇总实际连接，不用全局偏好推断这一批正在从哪边下载。
        let mut current = [0usize; 2];
        let mut switched = 0;
        for source in files.active.iter().filter_map(|file| file.source) {
            current[usize::from(source.mirror)] += 1;
            switched += usize::from(source.previous.is_some());
        }
        for mirror in [true, false] {
            let count = current[usize::from(mirror)];
            if count > 0 {
                detail.push_str(&format!(
                    "   ·   {} ×{count}",
                    progress::source_name(mirror)
                ));
            }
        }
        if switched > 0 {
            detail.push_str(&format!("   ·   {} {switched}", t("已换源", "Switched")));
        }
        detail.push_str(&format!(
            "   ·   {} {}",
            t("写入", "Written"),
            size(files.written)
        ));
    }
    let area = row(ui, title, &detail, MINT, 2);
    if p.total > 0 {
        let ratio = (p.done as f32 / p.total as f32).clamp(0., 1.);
        let rail = rect(area.left(), area.bottom() - 3., area.width(), 3.);
        ui.painter().rect_filled(rail, 2, DIVIDER);
        ui.painter().rect_filled(
            rect(rail.left(), rail.top(), ratio * rail.width(), 3.),
            2,
            MINT,
        );
    }
    if controls && job.can_cancel() {
        let (key, tip) = if job.paused() {
            ("play", t("继续", "Resume"))
        } else {
            ("pause", t("暂停", "Pause"))
        };
        if action(ui, area, 1, key, tip) {
            job.pause(!job.paused());
        }
        if action(ui, area, 0, "close", t("取消任务", "Cancel task")) {
            job.cancel();
        }
    }
    ui.ctx().request_repaint_after(Duration::from_millis(400));
}
enum Action {
    Toggle(usize),
    Move(usize, usize),
    Cancel(usize),
    Retry(usize, Option<usize>),
}
impl Launcher {
    pub(in crate::app) fn download_center(&mut self, ctx: &Context) {
        let mut change = None;
        let mut close = false;
        let mut rate = self.downloads.rate;
        let modal = dialogs::modal("downloads-center").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 90.).clamp(300., 630.));
            dialogs::heading(ui, "download", t("下载任务中心", "Downloads"), MINT);
            ui.horizontal_wrapped(|ui| {
                ui.label(t("下载限速", "Speed limit"));
                ui.add(
                    DragValue::new(&mut rate)
                        .speed(64.)
                        .range(0..=1048576)
                        .custom_formatter(|n, _| {
                            if n == 0. {
                                t("不限速", "Unlimited").into()
                            } else {
                                format!("{n:.0} KiB/s")
                            }
                        }),
                );
            });
            ui.separator();
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .max_height((ctx.content_rect().height() - 244.).clamp(90., 480.))
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 10.).max(1.));
                    if let Some(err) = &self.downloads.fault {
                        ui.colored_label(ERROR, err);
                    }
                    if let Some(task) = &self.transfer {
                        live(
                            ui,
                            task.job(),
                            &task.title,
                            self.downloads.active() && self.downloads.resolver().is_none(),
                        );
                    } else if let Some(job) = self.downloads.resolver() {
                        live(
                            ui,
                            job,
                            &self.downloads.log.active.as_ref().unwrap().title,
                            true,
                        );
                    } else if !self.downloads.pending() {
                        ui.colored_label(MUTED, t("没有等待中的任务", "Queue is empty"));
                    }
                    // 每个后台任务独立显示速度、进度和暂停/取消操作，不复用前台控件编号。
                    for (index, task) in self.downloads.running().enumerate() {
                        ui.push_id(("parallel", index), |ui| {
                            live(ui, task.job(), &task.title, true)
                        });
                    }
                    let waiting = &self.downloads.log.waiting;
                    for (i, item) in waiting.iter().enumerate() {
                        ui.push_id(("queue", i), |ui| {
                            let area = row(
                                ui,
                                &item.title,
                                if item.held {
                                    t(
                                        "等待继续 · 请先核对已安装内容",
                                        "Paused · Check installed content before resuming",
                                    )
                                } else {
                                    t("排队中", "Queued")
                                },
                                if item.held { AMBER } else { MUTED },
                                4,
                            );
                            if i > 0 && action(ui, area, 3, "up", t("上移", "Move up")) {
                                change = Some(Action::Move(i, i - 1));
                            }
                            if i + 1 < waiting.len()
                                && action(ui, area, 2, "down", t("下移", "Move down"))
                            {
                                change = Some(Action::Move(i, i + 1));
                            }
                            let (key, tip) = if item.held {
                                ("play", t("继续", "Resume"))
                            } else {
                                ("pause", t("暂停排队", "Hold"))
                            };
                            if action(ui, area, 1, key, tip) {
                                change = Some(Action::Toggle(i));
                            }
                            if action(ui, area, 0, "close", t("取消任务", "Cancel task")) {
                                change = Some(Action::Cancel(i));
                            }
                        });
                    }
                    if !self.downloads.log.history.is_empty() {
                        ui.separator();
                        ui.strong(t("下载历史", "History"));
                    }
                    for (i, item) in self.downloads.log.history.iter().enumerate() {
                        ui.push_id(("history", i), |ui| {
                            let (status, color) = match item.result {
                                Outcome::Failed => (t("失败", "Failed"), ERROR),
                                Outcome::Success => (t("完成", "Completed"), MINT),
                                Outcome::Cancelled => (t("已取消", "Cancelled"), MUTED),
                            };
                            let time = item.when.get(..19).unwrap_or(&item.when).replace('T', " ");
                            let area = row(
                                ui,
                                &item.title,
                                &format!("{status}   ·   {}   ·   {time} UTC", size(item.received)),
                                color,
                                1,
                            );
                            if let Some(request) = &item.retry {
                                if action(
                                    ui,
                                    area,
                                    0,
                                    "reset",
                                    t("重试未完成项目", "Retry unfinished items"),
                                ) {
                                    change = Some(Action::Retry(i, None));
                                }
                                if let Request::Batch { files, .. } = request
                                    && files.len() > 1
                                {
                                    ui.collapsing(t("逐项重试", "Retry individually"), |ui| {
                                        for (j, file) in files.iter().enumerate() {
                                            ui.push_id(j, |ui| {
                                                let area = row(ui, &file.name, &file.id, MUTED, 1);
                                                if action(
                                                    ui,
                                                    area,
                                                    0,
                                                    "reset",
                                                    t("仅重试此项目", "Retry this item"),
                                                ) {
                                                    change = Some(Action::Retry(i, Some(j)));
                                                }
                                            });
                                        }
                                    });
                                }
                            }
                        });
                    }
                });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = button(ui, "", t("关闭", "Close"), false).clicked();
            });
        });
        if close || modal.should_close() {
            self.downloads.open = false;
        }
        if rate != self.downloads.rate || change.is_some() {
            self.downloads.rate = rate;
            let log = &mut self.downloads.log;
            match change {
                Some(Action::Toggle(i)) => log.waiting[i].held = !log.waiting[i].held,
                Some(Action::Cancel(i)) => {
                    let entry = log.waiting.remove(i);
                    self.downloads.completed(entry, Outcome::Cancelled, 0);
                }
                Some(Action::Move(i, j)) => log.waiting.swap(i, j),
                Some(Action::Retry(i, one)) => {
                    let mut title = log.history[i].title.clone();
                    let mut request = log.history[i].retry.clone().unwrap();
                    if let (Some(index), Request::Batch { files, .. }) = (one, &mut request) {
                        let file = files.remove(index);
                        title = file.name.clone();
                        *files = vec![file];
                    }
                    let result = self.downloads.enqueue(&self.lib.root, title, request);
                    self.report(result);
                }
                None => (),
            }
            self.save_downloads();
            ctx.request_repaint();
        }
    }
}
