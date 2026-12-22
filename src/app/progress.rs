//! 底栏上方的安装明细。步骤和文件独立滚动，不改变实例页高度和取消按钮的位置。
use super::*;
use crate::job::{FileAction, FileProgress, InstallDetails};

const POPUP: &str = "pack-install-details";
const ROW: f32 = 42.;

fn t(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

pub(super) fn source_name(mirror: bool) -> &'static str {
    if mirror {
        "BMCLAPI"
    } else {
        t("官方源", "Official")
    }
}

pub(super) fn close(ctx: &Context) {
    // 只关闭安装明细，后台任务结束时不打断用户正在操作的其他菜单。
    Popup::close_id(ctx, Id::new(POPUP));
}

pub(super) fn size(bytes: u64) -> String {
    // 小型配置文件直接显示字节，不能将几十字节四舍五入成零。
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        browser::bytes_text(bytes)
    }
}

/// 整行与箭头使用同一个命中区域。弹层由当前任务提供快照，关闭后不再复制或排版列表。
pub(super) fn show(
    ui: &Ui,
    area: Rect,
    right: f32,
    job: &Job,
    title: &str,
    parallelism: usize,
) -> (bool, Option<usize>) {
    let target = Rect::from_min_max(area.min + vec2(14., 6.), pos2(right, area.bottom() - 6.));
    let open = Popup::is_id_open(ui.ctx(), Id::new(POPUP));
    let tip = if open {
        t("收起安装明细", "Hide installation details")
    } else {
        t("展开安装明细", "Show installation details")
    };
    let response = hit(ui, target, POPUP, "");
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), tip));
    liquid::hover(
        ui,
        response.id,
        target,
        response.hovered() || response.has_focus(),
        HOVER,
    );
    let popup = Popup::from_toggle_button_response(&response)
        .id(Id::new(POPUP))
        .anchor(area)
        .align(RectAlign::TOP_START)
        .align_alternatives(&[])
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .width(area.width())
        .frame(Frame::NONE);
    // 实时派发并发数与用户设定的上限可能不同，悬停时再展示当前调度值。
    let mut hint = format!("{tip}\n{title}");
    if let Some(slots) = job.game_slots() {
        let label = t("当前并发上限", "Current concurrency limit");
        hint.push_str(&format!("\n{label} {slots}"));
    }
    response.on_hover_text(hint);
    // 面板只回传已确认的变更，统一由主窗口经实例库保存并通知当前下载队列。
    let shown = popup.show(|ui| {
        let details = job.install_details()?;
        let (_, speed) = job.traffic();
        panel(ui, area.width(), &details, parallelism, speed, job.paused())
    });
    (shown.is_some(), shown.and_then(|response| response.inner))
}

fn panel(
    ui: &mut Ui,
    width: f32,
    details: &InstallDetails,
    parallelism: usize,
    speed: u64,
    paused: bool,
) -> Option<usize> {
    // 最小窗口保留六个完整文件行，并发数超过可视行数时可独立滚动，正文仍保留操作空间。
    let rows = (ui.ctx().content_rect().height() * 0.33 / ROW)
        .floor()
        .clamp(6., 10.);
    let (_, area) = ui.allocate_space(vec2(width, 52. + rows * ROW));
    ui.painter().rect_filled(area, 0, SURFACE);
    ui.painter()
        .hline(area.x_range(), area.top(), Stroke::new(1.0_f32, OUTLINE));
    let body = area.shrink2(vec2(18., 8.));
    let split = area.left() + (width * 0.35).min(428.);
    ui.painter()
        .vline(split, body.y_range(), Stroke::new(1.0_f32, DIVIDER));
    let left = Rect::from_min_max(body.min, pos2(split - 12., body.bottom()));
    let right = Rect::from_min_max(pos2(split + 12., body.top()), body.max);

    // 使用同一帧的时间点计算任务总时长和当前步骤时长。历史步骤的耗时在切换时就已固定。
    let now = Instant::now();
    let elapsed = now.duration_since(details.started).as_secs();
    let clock = format!("{:02}:{:02}", elapsed / 60, elapsed % 60);
    let (steps, _) = header(
        ui,
        left,
        t("安装步骤", "Installation steps"),
        "clock",
        &clock,
        t("任务总耗时", "Elapsed time"),
    );
    list(
        ui,
        steps,
        ("steps", details.started),
        details.steps.len(),
        |ui, row, i| {
            let (name, start) = &details.steps[i];
            let end = if i == 0 { now } else { details.steps[i - 1].1 };
            let duration = end.duration_since(*start);
            let time = if duration.as_secs() >= 60 {
                format!("{}:{:02}", duration.as_secs() / 60, duration.as_secs() % 60)
            } else if duration < Duration::from_millis(100) {
                t("< 0.1 秒", "< 0.1 s").to_owned()
            } else {
                format!("{:.1} {}", duration.as_secs_f32(), t("秒", "s"))
            };
            // 当前步骤放在首位，历史只表示发生过的阶段，不能把换源或等待误标成下载成功。
            let current = i == 0;
            row_highlight(ui, ui.id().with(("step", start)), row, current, PANEL);
            let color = if current { AMBER } else { MUTED };
            let dot = row.left_center() + vec2(16., 0.);
            ui.painter()
                .circle_filled(dot, if current { 4. } else { 2.5 }, color);
            let title = rect(row.left() + 30., row.top(), row.width() - 106., ROW);
            if line(
                ui,
                title,
                name,
                14.,
                current,
                if current { TEXT } else { MUTED },
                Align::Min,
            ) >= title.width() - 3.
            {
                ui.interact(title, ui.id().with(i), Sense::hover())
                    .on_hover_text(name.as_ref());
            }
            line(
                ui,
                rect(row.right() - 72., row.top(), 64., ROW),
                &time,
                13.,
                false,
                color,
                Align::Max,
            );
        },
    );

    // 标题显示任务的实际网络流量速率，各行独立显示当前文件的速度，断点不会被计为新增流量。
    let (amount, tip) = download_summary(details, speed, paused);
    let (files, space) = header(ui, right, t("文件明细", "Files"), "download", &amount, tip);
    // 队列在准备或切换步骤时可能暂时为空，仍允许提前调整下一批文件的并发数。
    let change = parallelism_input(ui, space, details.started, parallelism);
    let active = details.active.len();
    let count = active + details.recent.len();
    if count == 0 {
        line(
            ui,
            files,
            t("尚未开始处理文件", "No files started"),
            14.,
            false,
            MUTED,
            Align::Center,
        );
        return change;
    }
    list(
        ui,
        files,
        ("files", details.started),
        count,
        |ui, row, i| {
            let file = if i < active {
                &details.active[i]
            } else {
                &details.recent[i - active]
            };
            file_row(ui, row, file, i, i < active, paused, now);
        },
    );
    change
}

/// 并发数直接在标题栏里拖动或点击输入。草稿只属于当前安装，其他时间直接读取全局设置。
fn parallelism_input(ui: &mut Ui, space: Rect, started: Instant, saved: usize) -> Option<usize> {
    // 紧贴标题放置，速度变化时保持鼠标命中位置固定。窄窗口省略单位，给右侧速度留足空间。
    let width = space.width().min(96.);
    if width < 66. {
        return None;
    }
    let area = rect(space.left(), space.center().y - 13., width, 26.);
    let key = ui.id().with(("download-parallelism", started));
    let mut field = ui.new_child(UiBuilder::new().id_salt(key).max_rect(area));
    field.shrink_clip_rect(area);
    field.spacing_mut().interact_size = area.size();
    field.spacing_mut().button_padding = vec2(6., 3.);

    // 键盘输入交给 DragValue 在回车或失焦时提交，Esc 放弃编辑，范围与全局滑块一致。
    let mut value = ui
        .data_mut(|data| data.remove_temp::<usize>(key))
        .unwrap_or(saved);
    let max = crate::io::MAX_DOWNLOAD_PARALLELISM;
    let response = field
        .put(
            area,
            DragValue::new(&mut value)
                .range(1..=max)
                .prefix(t("并发 ", "Lanes "))
                .suffix(if width >= 88. { t(" 路", "") } else { "" })
                .update_while_editing(false),
        )
        .on_hover_text(format!(
            "{} 1–{max}",
            t(
                "拖动或点击调整当前任务和全局并发数",
                "Drag or click to set task and global concurrency"
            )
        ));

    // 拖动期间只显示预览值，松手后一次性提交。中途收起明细时不提交遗留的草稿。
    if response.dragged() {
        ui.data_mut(|data| data.insert_temp(key, value));
        return None;
    }
    (value != saved && (response.changed() || response.drag_stopped() || response.lost_focus()))
        .then_some(value)
}

#[test]
fn live_parallelism_drag() -> Result<()> {
    // 不打开桌面窗口，用实际的底栏控件调节正在运行的任务，验证拖动时不写盘，松手后立即共享。
    let ctx = Context::default();
    crate::design::configure(&ctx);
    let temp = tempfile::tempdir()?;
    let mut lib = Library::open(temp.path().to_owned())?;
    let job = Job::with_downloads(&ctx, "校验与下载", lib.download_limits());
    let started = Instant::now();
    let input = |lib: &mut Library, events| -> Result<()> {
        let mut change = None;
        let _ = ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    change = parallelism_input(
                        ui,
                        rect(20., 20., 180., 32.),
                        started,
                        lib.download_parallelism(),
                    );
                });
            },
        );
        if let Some(limit) = change {
            lib.set_download_parallelism(limit)?;
        }
        Ok(())
    };
    let before = job.download_parallelism();
    // 默认已经是 32 路上限，向左拖动才能验证松手后运行中的任务会收到新值。
    assert_eq!(before, 32);
    let from = pos2(60., 36.);
    let to = from - vec2(12., 0.);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    input(&mut lib, vec![])?;
    input(
        &mut lib,
        vec![Event::PointerMoved(from), button(from, true)],
    )?;
    input(&mut lib, vec![Event::PointerMoved(to)])?;
    assert_eq!(job.download_parallelism(), before);
    input(&mut lib, vec![button(to, false)])?;
    assert!(job.download_parallelism() < before);
    assert_eq!(job.download_parallelism(), lib.download_parallelism());
    Ok(())
}

fn download_summary(details: &InstallDetails, speed: u64, paused: bool) -> (String, &'static str) {
    if paused {
        return (String::new(), "");
    }
    if details
        .active
        .iter()
        .any(|file| file.action == FileAction::Download)
    {
        (
            format!("{}/s", size(speed)),
            t("总下载速度", "Total download speed"),
        )
    } else {
        (
            if details.downloaded() > 0 {
                size(details.downloaded())
            } else {
                String::new()
            },
            t("已完成文件的大小", "Size of completed downloads"),
        )
    }
}

/// 标题和汇总固定在滚动区外，返回列表区域和两端文字之间可供操作的区域。
fn header(ui: &Ui, area: Rect, title: &str, icon: &str, value: &str, tip: &str) -> (Rect, Rect) {
    let top = rect(area.left() + 8., area.top(), area.width() - 26., 32.);
    // 先放右侧汇总，标题最多占用剩余宽度。窄窗和英文界面可省略标题，数值保持可辨认。
    let mut gap = top;
    if !value.is_empty() && top.width() >= 52. {
        let value_area = top.with_min_x(top.center().x);
        let width = line(ui, value_area, value, 14., true, MINT, Align::Max);
        let mark = centered(top.right_center() - vec2(width + 14., 0.), 15.);
        gap.max.x = (mark.left() - 12.).max(top.left());
        glyph(ui, icon, mark, MINT);
        ui.interact(
            Rect::from_min_max(mark.min, top.max),
            ui.id().with(icon),
            Sense::hover(),
        )
        .on_hover_text(tip);
    }
    let title_width = line(ui, gap, title, 16., true, TEXT, Align::Min);
    if title_width >= gap.width() - 4. {
        ui.interact(gap, ui.id().with((icon, "title")), Sense::hover())
            .on_hover_text(title);
    }
    gap.min.x = (gap.left() + title_width + 16.).min(gap.right());
    (Rect::from_min_max(area.min + vec2(0., 36.), area.max), gap)
}

fn list(
    ui: &mut Ui,
    area: Rect,
    key: (&str, Instant),
    count: usize,
    mut paint: impl FnMut(&Ui, Rect, usize),
) {
    // 按任务和栏目隔离滚动位置。固定行高并预留浮动滚动条宽度，避免滚动时数字被遮挡。
    let mut list = ui.new_child(UiBuilder::new().id_salt(key).max_rect(area));
    list.shrink_clip_rect(area);
    list.spacing_mut().item_spacing.y = 0.;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(&mut list, ROW, count, |ui, rows| {
            for i in rows {
                let (_, row) = ui.allocate_space(vec2((area.width() - 10.).max(0.), ROW));
                paint(ui, row, i);
            }
        });
}

fn file_row(
    ui: &Ui,
    row: Rect,
    file: &FileProgress,
    index: usize,
    active: bool,
    paused: bool,
    now: Instant,
) {
    // 主行显示文件名和大小，下一行保留来源与单文件速率。两端独立裁剪，窄窗口也不会覆盖。
    let (icon, status) = match (file.action, active) {
        (FileAction::Download, true) => ("download", ""),
        (FileAction::Reuse | FileAction::Verify, true) => ("inspect", t("校验中", "Verifying")),
        (FileAction::Write, true) => ("folder", t("写入中", "Writing")),
        (FileAction::Extract, true) => ("package", t("解压中", "Extracting")),
        (FileAction::Download, false) => ("check", t("已下载", "Downloaded")),
        (FileAction::Reuse, false) => ("check", t("已复用", "Reused")),
        (FileAction::Verify, false) => ("check", t("已校验", "Verified")),
        (FileAction::Write, false) => ("check", t("已写入", "Written")),
        (FileAction::Extract, false) => ("check", t("已解压", "Extracted")),
    };
    let hover = ui.interact(row, ui.id().with(index), Sense::hover());
    row_highlight(ui, hover.id, row, hover.hovered(), HOVER);
    glyph(
        ui,
        icon,
        centered(row.left_center() + vec2(15., 0.), 16.),
        if active { AMBER } else { MINT },
    );

    let downloading = active && file.action == FileAction::Download;
    let left = row.left() + 30.;
    let right = row.right() - 8.;
    let width = (right - left).max(0.);
    let value = if downloading && file.size != 0 {
        format!("{} / {}", size(file.received), size(file.size))
    } else {
        size(if downloading {
            file.received
        } else {
            file.size
        })
    };
    let speed = if downloading && !paused {
        file.speed(now)
    } else {
        None
    };
    let rate = speed.map_or_else(String::new, |n| format!("{}/s", size(n)));
    let name = file.path.rsplit('/').next().unwrap_or(&file.path);
    let color = if active { TEXT } else { MUTED };
    let measure = |text: &str, font, color| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), face(font, false), color)
            .size()
            .x
            .ceil()
            + 2.
    };
    let value_width = measure(&value, 13., color).min(width * 0.48);
    let top = row.top()
        + if file.source.is_some() || !status.is_empty() || speed.is_some() {
            1.
        } else {
            9.
        };
    let title = rect(left, top, width - value_width - 10., 23.);
    let visible = browser::release_title(ui, name, title.width());
    line(ui, title, &visible, 15., active, color, Align::Min);
    line(
        ui,
        rect(right - value_width, top, value_width, 23.),
        &value,
        13.,
        false,
        color,
        Align::Max,
    );

    // 速率没有足够样本时继续展示来源，暂停与历史行不显示旧速率。
    let rate_width = if rate.is_empty() {
        0.
    } else {
        measure(&rate, 12., MINT).min(width * 0.42)
    };
    let detail = rect(left, row.top() + 22., width - rate_width - 8., 16.);
    line(
        ui,
        rect(right - rate_width, detail.top(), rate_width, 16.),
        &rate,
        12.,
        false,
        MINT,
        Align::Max,
    );
    let mut tip = Vec::new();
    if downloading && file.size > 0 {
        let bar = rect(left, row.bottom() - 3., width, 2.);
        ui.painter().rect_filled(bar, CORNER_RADIUS, OUTLINE);
        let ratio = (file.received as f32 / file.size as f32).clamp(0., 1.);
        ui.painter()
            .rect_filled(bar.with_max_x(left + width * ratio), CORNER_RADIUS, AMBER);
    }
    if file.path.as_ref() != visible {
        tip.push(file.path.to_string());
    }

    // 分发节点地址不进界面。同一文件实际换源后，用箭头连接前后的来源名称。
    if let Some(route) = file.source {
        let source = source_name(route.mirror);
        let mut source_area = detail;
        if let Some(previous) = route.previous.map(source_name) {
            let before_width = measure(previous, 12., MUTED);
            let arrow = before_width + 20.;
            if source_area.width() >= arrow + measure(source, 12., MUTED) {
                line(
                    ui,
                    detail.with_max_x(left + before_width),
                    previous,
                    12.,
                    false,
                    MUTED,
                    Align::Min,
                );
                glyph(
                    ui,
                    "forward",
                    centered(detail.left_center() + vec2(before_width + 10., 0.), 12.),
                    AMBER,
                );
                source_area.min.x += arrow;
            } else if source_area.width() >= 19. {
                // 只剩一处来源的空间时优先保留当前来源，从图标悬浮可查前一来源。
                let icon_area = centered(detail.left_center() + vec2(7., 0.), 12.);
                glyph(ui, "history", icon_area, AMBER);
                source_area.min.x += 19.;
                let change = if crate::locale::english() {
                    format!("Switched from {previous} to {source}")
                } else {
                    format!("已从 {previous} 切换至 {source}")
                };
                tip.push(change);
            }
        }
        line(ui, source_area, source, 12., false, MUTED, Align::Min);
        if source_area.width() < measure(source, 12., MUTED) {
            tip.push(source.to_owned());
        }
    } else {
        line(ui, detail, status, 12., false, MUTED, Align::Min);
    }
    if !tip.is_empty() {
        hover.on_hover_text(tip.join("\n"));
    }
}
