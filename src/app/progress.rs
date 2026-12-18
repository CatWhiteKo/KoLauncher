//! 底栏上方的安装明细。步骤和文件独立滚动，不改变实例页高度和取消按钮的位置。
use super::*;
use crate::job::{FileAction, FileProgress, InstallDetails};

const POPUP: &str = "pack-install-details";
const ROW: f32 = 33.;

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
        "收起安装明细"
    } else {
        "展开安装明细"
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
    response.on_hover_text(format!("{tip}\n{title}"));
    // 面板只回传已确认的变更，统一由主窗口经实例库保存并通知当前下载队列。
    let shown = popup.show(|ui| {
        let details = job.install_details()?;
        panel(ui, area.width(), &details, parallelism)
    });
    (shown.is_some(), shown.and_then(|response| response.inner))
}

fn panel(ui: &mut Ui, width: f32, details: &InstallDetails, parallelism: usize) -> Option<usize> {
    // 最小窗口保留六个完整文件行，并发数超过可视行数时可独立滚动，正文仍保留操作空间。
    let rows = (ui.ctx().content_rect().height() * 0.33 / ROW)
        .floor()
        .clamp(6., 10.);
    let (_, area) = ui.allocate_space(vec2(width, 52. + rows * ROW));
    ui.painter().rect_filled(area, 0, SURFACE);
    ui.painter()
        .hline(area.x_range(), area.top(), Stroke::new(1.0_f32, OUTLINE));
    let body = area.shrink2(vec2(18., 8.));
    let split = area.left() + (width * 0.35).clamp(286., 428.);
    ui.painter()
        .vline(split, body.y_range(), Stroke::new(1.0_f32, DIVIDER));
    let left = Rect::from_min_max(body.min, pos2(split - 12., body.bottom()));
    let right = Rect::from_min_max(pos2(split + 12., body.top()), body.max);

    // 使用同一帧的时间点计算任务总时长和当前步骤时长。历史步骤的耗时在切换时就已固定。
    let now = Instant::now();
    let elapsed = now.duration_since(details.started).as_secs();
    let clock = format!("{:02}:{:02}", elapsed / 60, elapsed % 60);
    let (steps, _) = header(ui, left, "安装步骤", "clock", &clock, "任务总耗时");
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
                "< 0.1 秒".to_owned()
            } else {
                format!("{:.1} 秒", duration.as_secs_f32())
            };
            // 当前步骤放在首位，历史只表示发生过的阶段，不能把换源或等待误标成下载成功。
            let current = i == 0;
            row_highlight(ui, row, current, PANEL);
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

    // 下载时提供实时速度，避免重复底栏上的传输量。转入解压、写入后再汇总本次下载量。
    let (amount, tip) = download_summary(ui, details, now);
    let (files, space) = header(ui, right, "文件明细", "download", &amount, tip);
    // 队列在准备或切换步骤时可能暂时为空，仍允许提前调整下一批文件的并发数。
    let change = parallelism_input(ui, space, details.started, parallelism);
    let active = details.active.len();
    let count = active + details.recent.len();
    if count == 0 {
        line(
            ui,
            files,
            "尚未开始处理文件",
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
            file_row(ui, row, file, i, i < active);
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
                .prefix("并发 ")
                .suffix(if width >= 88. { " 路" } else { "" })
                .update_while_editing(false),
        )
        .on_hover_text(format!(
            "拖动或点击输入 1–{max} 路，同时调整当前下载和全局设置"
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

/// 仅在面板打开时按半秒采样一次。下载重试可能清零单个文件，用饱和减法避免出现负速率。
fn download_summary(ui: &Ui, details: &InstallDetails, now: Instant) -> (String, &'static str) {
    let bytes = details.downloaded();
    let downloading = details
        .active
        .iter()
        .any(|file| file.action == FileAction::Download);
    let rate = ui.data_mut(|data| {
        // 仅复用当前面板的一个采样点，长时间收起或切换任务后重新采样。
        let sample = data.get_temp_mut_or(ui.id().with("download-rate"), (now, bytes, None::<u64>));
        let span = now.duration_since(sample.0);
        if !downloading || sample.0 < details.started || span > Duration::from_secs(2) {
            *sample = (now, bytes, None);
        } else if span >= Duration::from_millis(500) {
            let speed = bytes.saturating_sub(sample.1) as f64 / span.as_secs_f64();
            *sample = (now, bytes, Some(speed.round() as u64));
        }
        sample.2
    });
    if downloading {
        (
            rate.map_or_else(String::new, |speed| format!("{}/s", size(speed))),
            "下载速度",
        )
    } else {
        (
            if bytes > 0 {
                size(bytes)
            } else {
                String::new()
            },
            "本次下载量",
        )
    }
}

/// 标题和汇总固定在滚动区外，返回列表区域和两端文字之间可供操作的区域。
fn header(ui: &Ui, area: Rect, title: &str, icon: &str, value: &str, tip: &str) -> (Rect, Rect) {
    let top = rect(area.left() + 8., area.top(), area.width() - 26., 32.);
    let title_width = line(ui, top, title, 16., true, TEXT, Align::Min);
    let mut space = top.with_min_x(top.left() + title_width + 16.);
    if !value.is_empty() {
        let width = line(ui, top, value, 14., true, MINT, Align::Max);
        let mark = centered(top.right_center() - vec2(width + 16., 0.), 15.);
        space.max.x = mark.left() - 12.;
        glyph(ui, icon, mark, MINT);
        ui.interact(
            Rect::from_min_max(mark.min, top.max),
            ui.id().with(icon),
            Sense::hover(),
        )
        .on_hover_text(tip);
    }
    (
        Rect::from_min_max(area.min + vec2(0., 36.), area.max),
        space,
    )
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
                let (_, row) = ui.allocate_space(vec2(area.width() - 10., ROW));
                paint(ui, row, i);
            }
        });
}

fn file_row(ui: &Ui, row: Rect, file: &FileProgress, index: usize, active: bool) {
    // 实时记录与完成记录共用列宽。长文件名保留末尾的构建号，悬浮可核对完整相对路径。
    let (icon, status) = match (file.action, active) {
        (FileAction::Download, true) => ("download", ""),
        (FileAction::Reuse | FileAction::Verify, true) => ("inspect", "校验中"),
        (FileAction::Write, true) => ("folder", "写入中"),
        (FileAction::Extract, true) => ("package", "解压中"),
        (FileAction::Download, false) => ("check", "已下载"),
        (FileAction::Reuse, false) => ("check", "已复用"),
        (FileAction::Verify, false) => ("check", "已校验"),
        (FileAction::Write, false) => ("check", "已写入"),
        (FileAction::Extract, false) => ("check", "已解压"),
    };
    let hover = ui.interact(row, ui.id().with(index), Sense::hover());
    row_highlight(ui, row, hover.hovered(), HOVER);
    hover.on_hover_text(file.path.as_ref());
    glyph(
        ui,
        icon,
        centered(row.left_center() + vec2(15., 0.), 16.),
        if active { AMBER } else { MINT },
    );
    let name = file.path.rsplit('/').next().unwrap_or(&file.path);
    let title = rect(row.left() + 30., row.top(), row.width() - 196., ROW);
    let visible = browser::release_title(ui, name, title.width());
    line(
        ui,
        title,
        &visible,
        15.,
        active,
        if active { TEXT } else { MUTED },
        Align::Min,
    );

    // 未知总量的依赖只显示实收值。能确定分母的下载用同一条细轨道表示各自的真实进度。
    let value = if active && file.action == FileAction::Download {
        if file.size > 0 {
            let bar = rect(title.left(), row.bottom() - 3., row.width() - 38., 2.);
            ui.painter().rect_filled(bar, 1, OUTLINE);
            let ratio = (file.received as f32 / file.size as f32).clamp(0., 1.);
            ui.painter()
                .rect_filled(bar.with_max_x(bar.left() + bar.width() * ratio), 1, AMBER);
            format!("{} / {}", size(file.received), size(file.size))
        } else {
            size(file.received)
        }
    } else {
        line(
            ui,
            rect(row.right() - 155., row.top(), 68., ROW),
            status,
            13.,
            false,
            MUTED,
            Align::Max,
        );
        size(file.size)
    };
    line(
        ui,
        rect(row.right() - 160., row.top(), 152., ROW),
        &value,
        13.,
        false,
        if active { TEXT } else { MUTED },
        Align::Max,
    );
}
