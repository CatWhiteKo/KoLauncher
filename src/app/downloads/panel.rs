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
    // 文件和整合包的版本号常在末尾，保留首尾以区分同名任务。
    middle_line(ui, top, title, 15., true, TEXT);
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
    // 阶段、速度和预计时间各有独立空间。暂停后不再用旧流量显示仍在下载的假象。
    let paused = job.paused();
    let phase = if paused { t("已暂停", "Paused") } else { &p.phase };
    let volume = size(downloaded);
    let mut traffic = if paused {
        volume
    } else {
        format!("{volume}   ·   {}/s", size(speed))
    };
    if let Some((done, total)) = p.bytes
        && total > done
        && speed > 0
        && !paused
    {
        let eta = (total - done).div_ceil(speed);
        traffic.push_str(&format!(
            "   ·   {} {}:{:02}",
            t("剩余", "ETA"),
            eta / 60,
            eta % 60
        ));
    }
    // 连接数、写入量等诊断信息保留在悬停详情，长文件名不会挤走关键指标。
    let mut detail = format!("{title}
{phase}
{traffic}");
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
    // 分离控制区和传输区。一个任务使用一条轨道，未知总量仅显示等待动画。
    let actionable = controls && job.can_cancel();
    let (_, area) = ui.allocate_space(vec2(ui.available_width(), 78.));
    let content = area.with_max_x(area.right() - if actionable { 84. } else { 4. })
        .with_min_x(area.left() + 4.);
    let rail = rect(content.left(), content.top() + 36., content.width(), 6.);
    let color = if paused { AMBER } else { MINT };
    let ratio = (p.total > 0).then(|| (p.done as f32 / p.total as f32).clamp(0., 1.));
    let title_box = rect(content.left(), area.top() + 2.,
        content.width() - if ratio.is_some() { 58. } else { 0. }, 28.);
    middle_line(ui, title_box, title, 16., true, TEXT);
    if let Some(value) = ratio {
        // 直到当前阶段的计数达到总量才显示 100%，不用四舍五入提前宣告完成。
        let percent = if p.done >= p.total { 100 } else { ((value * 100.) as u32).min(99) };
        line(ui, rect(content.right() - 52., title_box.top(), 52., 28.),
            &format!("{percent}%"), 15., true, color, Align::Max);
    }
    ui.painter().rect_filled(rail, CORNER_RADIUS, DIVIDER);
    if !paused || ratio.is_some() {
        liquid::progress(ui, ui.id().with(("transfer", title)), rail, ratio, color);
    }
    // 在窄窗口为速度和剩余时间保留右端，阶段名优先从中间折叠。
    let stats = ui.painter().layout_no_wrap(traffic.clone(), face(13., false), MUTED)
        .size().x.ceil().min((content.width() - 74.).max(1.));
    let metrics = rect(content.right() - stats, rail.bottom() + 5., stats, 23.);
    line(ui, metrics, &traffic, 13., false, MUTED, Align::Max);
    middle_line(ui, rect(content.left(), metrics.top(), metrics.left() - content.left() - 12., 23.),
        phase, 13., false, color);
    ui.interact(content, ui.id().with(("transfer-detail", title)), Sense::hover())
        .on_hover_text(detail);
    if actionable {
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
            // 标题栏固定限速与关闭入口。列表按实际任务数扩展，空队列只占一小段居中空间。
            let idle = self.transfer.is_none() && !self.downloads.pending()
                && self.downloads.resolver().is_none();
            let empty = idle && self.downloads.log.history.is_empty();
            let max_width = if empty { 460. } else { 660. };
            ui.set_width((ctx.content_rect().width() - 90.).clamp(300., max_width));
            let (_, header) = ui.allocate_space(vec2(ui.available_width(), 36.));
            let dismiss = centered(header.right_center() - vec2(17., 0.), 34.);
            close = btn(ui, dismiss, "close", "", t("关闭", "Close"), Tone::Tab).clicked();
            let field = rect(dismiss.left() - 154., header.top() + 2., 142., 32.);
            let caption = t("下载限速", "Speed limit");
            let label_width = if header.width() >= 418. { 86. } else { 0. };
            let title = header.with_max_x(field.left() - label_width - 6.);
            line(ui, title, t("下载任务中心", "Downloads"), 21., true, TEXT, Align::Min);
            if label_width > 0. {
                line(ui, rect(field.left() - label_width, header.top(), label_width - 8., 36.),
                    caption, 13., false, MUTED, Align::Max);
            }
            // 数值控件沿用原有拖动及键入操作，点击输入时不需要手动删掉 KiB/s 后缀。
            let mut speed = ui.new_child(UiBuilder::new().max_rect(field).id_salt("rate-limit"));
            speed.spacing_mut().interact_size = field.size();
            speed.put(field, DragValue::new(&mut rate)
                .speed(64.)
                .range(0..=1048576)
                .custom_formatter(|n, _| {
                    if n == 0. { t("不限速", "Unlimited").into() } else { format!("{n:.0} KiB/s") }
                })
                .custom_parser(|text| {
                    let number = text.trim().trim_end_matches("KiB/s").trim();
                    if number == t("不限速", "Unlimited") { Some(0.) } else { number.parse().ok() }
                }))
                .on_hover_text(caption);
            ui.separator();
            if empty {
                // 只在确实没有队列、错误和历史时显示空态，保留限速编辑和 Esc 关闭。
                let (_, body) = ui.allocate_space(vec2(ui.available_width(), 132.));
                let icon = centered(body.center() - vec2(0., 18.), 52.);
                ui.painter().rect_filled(icon, CORNER_RADIUS, SELECTED);
                glyph(ui, "download", icon.shrink(12.), MINT);
                line(ui, body.with_min_y(icon.bottom() + 4.).with_max_y(icon.bottom() + 36.),
                    t("暂无下载任务", "No downloads yet"), 15., false, MUTED, Align::Center);
                return;
            }
            // 限制最长队列高度，短队列不占用多余空间；追加历史时不移动顶部控件。
            ScrollArea::vertical()
                .auto_shrink([false, true])
                .max_height((ctx.content_rect().height() - 166.).clamp(90., 510.))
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
                        if !idle {
                            ui.separator();
                        }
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
