//! 游戏偏好的常规页。显示器、输入框和开关都来自同一份生效值，实例仅保存明确覆盖的字段。
use super::*;
use crate::design::{self, SURFACE};
use egui::emath::GuiRounding;

/// 窗口示意图只表示宽高比例，无需读取桌面像素或识别当前显示器。最大化时铺满整块屏幕。
fn monitor(ui: &Ui, area: Rect, value: &Global, maximized: bool) {
    if !ui.is_rect_visible(area) {
        return;
    }
    // 按一整套显示器和支架的尺寸等比缩放，用整数边界保持小尺寸下的边框清晰。
    let scale = (area.width() / 192.).min(area.height() / 132.).min(1.5);
    let center = area
        .center()
        .round_to_pixels(ui.painter().pixels_per_point());
    let part = |x: f32, y: f32, w: f32, h: f32| {
        Rect::from_center_size(center + vec2(x, y) * scale, vec2(w, h) * scale)
            .round_to_pixels(ui.painter().pixels_per_point())
    };
    let frame = part(0., -9., 192., 114.);
    let screen = part(0., -10., 182., 102.);
    let metal = Color32::from_rgb(108, 135, 174);
    let dark = Color32::from_rgb(27, 40, 66);
    let edge = Color32::from_rgb(158, 188, 231);
    let painter = ui.painter();
    // 从后向前绘制银灰支架、底脚和深色屏框。边缘高光在浅色主题上也保留一圈暗线。
    painter.rect_filled(part(0., 54., 22., 17.), 1, metal);
    painter.rect_filled(part(0., 50., 22., 7.), 0, dark);
    painter.rect_filled(part(0., 63., 68., 6.), 2, metal);
    painter.rect_filled(part(0., 61., 64., 2.), 1, edge);
    painter.rect_filled(frame, 6, dark);
    painter.rect_stroke(frame, 6, Stroke::new(1.5_f32, metal), StrokeKind::Inside);
    painter.rect_filled(part(78., 44., 6., 2.), 1, Color32::from_rgb(130, 243, 215));
    painter.rect_filled(screen, 1, Color32::from_rgb(7, 14, 32));

    // 先按窗口宽高比取景，再按原图比例裁景。极端的长条窗口仍有可见宽度，绝不修改输入值。
    let ratio = value.width.max(1) as f32 / value.height.max(1) as f32;
    let preview = if maximized {
        screen
    } else {
        let limit = screen.size() * 0.85;
        let size = vec2(limit.x.min(limit.y * ratio), limit.y.min(limit.x / ratio));
        Rect::from_center_size(screen.center(), size.max(Vec2::splat(2.)))
    };
    let landscape = design::scenery_preview(
        ui,
        if ui.visuals().dark_mode {
            "starlight"
        } else {
            "blossom"
        },
    );
    let span = preview.size() / landscape.size_vec2();
    let uv = Rect::from_center_size(pos2(0.5, 0.5), span / span.max_elem());
    painter.image(landscape.id(), preview, uv, Color32::WHITE);
    // 最大化时不再出现窗口外边框；恢复为窗口模式时仍保留上次输入的宽高。
    if !maximized {
        painter.rect_stroke(preview, 1, Stroke::new(1_f32, edge), StrokeKind::Outside);
    }
}

/// 沿用每个开关自己的键盘标识与状态来源。继承图标在行尾另设热区，不会同时触发开关。
fn toggle(
    ui: &mut Ui,
    row: Rect,
    key: &str,
    title: &str,
    on: Field<'_, bool>,
    enabled: bool,
    tip: &str,
) {
    on.edit(ui, row, title, |ui, area, value| {
        switch(ui, area, key, title, value, enabled, tip);
    });
}

/// 使用数值控件原有的拖动微调与点击输入，受约束的整数直接进入本机窗口参数。
fn dimension(ui: &mut Ui, field: Rect, value: Field<'_, u16>, name: &str) {
    value.edit(ui, field, name, |ui, area, number| {
        let mut pane = widgets::pane(ui, area, name);
        // 数字控件自带文字内边距。按 28 像素行框收紧上下留白，保留完整的圆角描边。
        pane.spacing_mut().button_padding.y = 2.;
        pane.spacing_mut().interact_size = area.size();
        pane.put(area, DragValue::new(number).range(1..=u16::MAX).speed(1.0))
            .on_hover_text(format!("{name}，点击输入或左右拖动"));
    });
}

/// 游戏窗口和开关共用一个区域，较窄的视口优先保证尺寸输入和继承操作完整可见。
fn window(ui: &mut Ui, value: &mut Global, mut local: Option<&mut Overrides>, h: f32) {
    // 确保两组输入框与各自的继承热区都能放下。先收起预览，文字仍过长时再把标题换到上一行。
    let title = tr("游戏窗口");
    let extra = if local.is_some() { 37. } else { 0. };
    let required = 243. + 2. * extra + label_width(ui, title, 17.) + 16.;
    let width = ui.available_width() - 8.;
    let inset = if width < 590. { 6. } else { 12. };
    let room = width - inset * 2.;
    let preview_width = (room - required - 14.).min(room * 0.31).min(300.);
    let stacked = room < required;
    let header = if stacked { 32. } else { 0. };
    let frame = widgets::slot(ui, h * 4. + 16. + header);
    ui.painter().rect_filled(frame, CORNER_RADIUS, SURFACE);
    let mut fields = frame.shrink2(vec2(inset, 8.));
    let preview = if preview_width >= 116. {
        let monitor = fields.with_max_x(fields.left() + preview_width);
        fields.min.x = monitor.right() + 14.;
        ui.painter().vline(
            monitor.right() + 5.,
            monitor.shrink2(vec2(0., 8.)).y_range(),
            Stroke::new(1_f32, DIVIDER),
        );
        Some(monitor.shrink2(vec2(10., 6.)))
    } else {
        None
    };
    let line_height = if stacked { header } else { h };
    let heading = rect(
        fields.left() + 10.,
        fields.top(),
        fields.width() - 12.,
        line_height,
    );
    line(ui, heading, title, 17., true, TEXT, Align::Min);

    // 输入框与下方开关共享右边界，分隔符使用图标，缩放和中英文切换不影响数值编辑。
    fields.min.y += header;
    let row = |i: f32| rect(fields.left(), fields.top() + i * h, fields.width(), h);
    let field = row(0.);
    let right = field.right();
    let y = field.center().y - 14.;
    dimension(
        ui,
        rect(right - 225. - 2. * extra, y, 77. + extra, 28.),
        field!(value, local, width),
        tr("宽度（像素）"),
    );
    // 两个数值框之间净距为 32，乘号按 16 格原图居中，不复用任何窗口操作图标。
    glyph(
        ui,
        "multiply",
        centered(pos2(right - 132. - extra, y + 14.), 16.),
        MUTED,
    );
    dimension(
        ui,
        rect(right - 116. - extra, y, 77. + extra, 28.),
        field!(value, local, height),
        tr("高度（像素）"),
    );
    line(
        ui,
        rect(right - 33., y, 27., 28.),
        "px",
        13.,
        false,
        MUTED,
        Align::Center,
    );

    // 依赖原生桌面能力的选项按平台开放，无法识别窗口时不把进程创建当作窗口出现。
    let available = !cfg!(target_os = "linux") || std::env::var_os("DISPLAY").is_some();
    let can_maximize = available && !cfg!(target_os = "macos");
    toggle(
        ui,
        row(1.),
        "maximize",
        tr("启动时最大化游戏窗口"),
        field!(value, local, maximize),
        can_maximize,
        if cfg!(target_os = "macos") {
            tr("macOS 不支持自动最大化")
        } else if cfg!(target_os = "linux") {
            tr("需要 X11 或 XWayland")
        } else {
            tr("还原后使用上方窗口大小")
        },
    );
    toggle(
        ui,
        row(2.),
        "hide-launcher",
        tr("游戏窗口出现时隐藏启动器"),
        field!(value, local, hide_launcher),
        available,
        if cfg!(target_os = "linux") {
            tr("需要 X11 或 XWayland")
        } else {
            tr("游戏结束后恢复启动器")
        },
    );
    toggle(
        ui,
        row(3.),
        "quit-launcher",
        tr("游戏关闭时退出启动器"),
        field!(value, local, quit_launcher),
        true,
        tr("最后一个游戏正常结束并完成退出后命令后自动退出，崩溃时保留诊断"),
    );
    // 绘图放在数值和开关处理之后，让拖动和最大化在同一帧反映到左侧画面。
    if let Some(area) = preview {
        monitor(ui, area, value, can_maximize && value.maximize);
    }
}

/// 每组只占一块底板。宽窗左右等高；每行独立定位，继承标志与开关始终留在自己的组内。
fn section(
    ui: &Ui,
    area: Rect,
    icon: &str,
    title: &str,
    count: usize,
) -> impl Fn(usize) -> Rect + use<> {
    ui.painter().rect_filled(area, CORNER_RADIUS, SURFACE);
    let head = area.shrink2(vec2(16., 0.)).with_max_y(area.top() + 44.);
    glyph(
        ui,
        icon,
        centered(head.left_center() + vec2(14., 1.), 28.),
        TEXT,
    );
    line(
        ui,
        head.with_min_x(head.left() + 38.),
        title,
        16.,
        true,
        TEXT,
        Align::Min,
    );
    // 上沿隔线以两侧文字基线内收，避免与圆角外轮廓相接。
    ui.painter()
        .hline(head.x_range(), head.bottom(), Stroke::new(1_f32, DIVIDER));
    let rows = area.shrink2(vec2(8., 7.)).with_min_y(head.bottom() + 3.);
    let h = rows.height() / count as f32;
    move |i| rect(rows.left(), rows.top() + i as f32 * h, rows.width(), h)
}

/// 由两个区域真实最长的开关名决定是否并排，切换语言和切换实例时分别计算。
fn controls(ui: &mut Ui, value: &mut Global, mut local: Option<&mut Overrides>, h: f32, gap: f32) {
    let instance = local.is_some();
    let console = [
        tr("游戏启动时显示控制台"),
        tr("游戏崩溃时显示控制台"),
        tr("游戏退出时隐藏控制台"),
    ];
    let time = [
        if instance {
            tr("显示此实例的游戏时长")
        } else {
            tr("显示单个实例的游戏时长")
        },
        if instance {
            tr("记录此实例的游戏时长")
        } else {
            tr("记录每个实例的游戏时长")
        },
        tr("显示所有实例的总时长"),
        tr("始终以小时为单位显示"),
    ];
    let widest = console
        .iter()
        .chain(time.iter())
        .map(|title| label_width(ui, title, 14.))
        .fold(0., f32::max);
    let minimum = widest + 96. + if instance { 37. } else { 0. };
    let height = |rows: f32| 54. + rows * h;
    let (left, right) = if ui.available_width() - 8. >= 2. * minimum + gap {
        let both = widgets::slot(ui, height(4.));
        (
            both.with_max_x(both.center().x - gap * 0.5),
            both.with_min_x(both.center().x + gap * 0.5),
        )
    } else {
        let left = widgets::slot(ui, height(3.));
        ui.add_space(gap);
        (left, widgets::slot(ui, height(4.)))
    };

    // 控制台的三个动作互相独立，保留各自的解释与默认继承关系。
    let row = section(ui, left, "kit-terminal", tr("控制台"), console.len());
    toggle(
        ui,
        row(0),
        "console",
        console[0],
        field!(value, local, show_console),
        true,
        tr("自动打开该实例的实时日志"),
    );
    toggle(
        ui,
        row(1),
        "crash",
        console[1],
        field!(value, local, crash_console),
        true,
        tr("崩溃时优先保留诊断日志"),
    );
    toggle(
        ui,
        row(2),
        "close-log",
        console[2],
        field!(value, local, hide_console),
        true,
        tr("只关闭对应实例的日志窗口"),
    );

    // 总时长与实例时长分别控制，二者都隐藏时保留原有小时显示选项但暂时禁用。
    let row = section(ui, right, "kit-clock", tr("游戏时长"), time.len());
    toggle(
        ui,
        row(0),
        "show-time",
        time[0],
        field!(value, local, show_time),
        true,
        "",
    );
    toggle(
        ui,
        row(1),
        "record",
        time[1],
        field!(value, local, record_time),
        true,
        tr("关闭后保留已有记录，下次启动起生效"),
    );
    toggle(
        ui,
        row(2),
        "total",
        time[2],
        field!(value, local, show_total),
        true,
        if instance {
            tr("选中此实例时，显示整个实例库的总时长")
        } else {
            tr("包含实例库中的所有实例")
        },
    );
    let hours = value.show_time || value.show_total;
    toggle(
        ui,
        row(3),
        "hours",
        time[3],
        field!(value, local, hours_only),
        hours,
        tr("小时数保留两位小数"),
    );
}

/// 根据视口调整行距。显卡数量、长说明和窄窗堆叠产生的额外内容由外层滚动区处理。
pub(super) fn show(
    ui: &mut Ui,
    value: &mut Global,
    mut local: Option<&mut Overrides>,
    height: f32,
) {
    let gap = if height < 460. { 10. } else { 14. };
    let overhead = if cfg!(windows) { 216. } else { 92. };
    let h = ((height - overhead) / 8.).clamp(33., 46.).floor();
    window(ui, value, local.as_deref_mut(), h);
    ui.add_space(gap);
    #[cfg(windows)]
    {
        let wrapper = !value.wrapper.trim().is_empty();
        gpu_options(ui, field!(value, local, gpu_preference), wrapper);
        ui.add_space(gap);
    }
    controls(ui, value, local, h, gap);
    ui.add_space(4.);
}

/// Windows 图形偏好可在实例中独立指定为沿用系统，即使全局已经主动选择了高性能。
#[cfg(windows)]
fn gpu_options(ui: &mut Ui, preference: Field<'_, crate::global::GpuPreference>, wrapped: bool) {
    use crate::global::GpuPreference::*;
    let en = crate::locale::english();
    let title = if en { "GPU preference" } else { "显卡偏好" };
    // 明示 Java 路径的共享范围，始终在选择区显示，触控用户也能在操作前看到风险。
    let (effect, restore) = if en {
        (
            "Power saving and high performance temporarily change Windows graphics settings for this Java path. Other apps starting with it may be affected.",
            "The launcher restores the setting after initialization. A crash can leave it in place.",
        )
    } else {
        (
            "节能和高性能会临时修改该 Java 路径的 Windows 图形偏好，影响同时启动的同路径程序。",
            "初始化后还原，启动器异常退出时可能残留。",
        )
    };
    let mut restore = restore.to_owned();
    // 包装器可以自行选择运行时。仍允许保存偏好，提前告知用户何时才会生效。
    if wrapped {
        restore.push_str(if en {
            " A wrapper is active, so this preference will be skipped."
        } else {
            "当前使用包装器，启动时将跳过此偏好。"
        });
    }
    let choices = [
        (
            System,
            if en { "System" } else { "沿用系统" },
            if en {
                "Keep the current Windows setting for Java"
            } else {
                "不更改 Windows 现有的 Java 图形设置"
            },
        ),
        (
            PowerSaving,
            if en { "Power saving" } else { "节能" },
            if en {
                "Request lower power usage on the next launch"
            } else {
                "下次启动时请求低功耗显卡，实际选择由系统和驱动决定"
            },
        ),
        (
            HighPerformance,
            if en { "High performance" } else { "高性能" },
            if en {
                "Request higher performance on the next launch"
            } else {
                "下次启动时请求高性能显卡，实际选择由系统和驱动决定"
            },
        ),
    ];
    // 先量出单选项和标题宽度，再分配行高。实例继承图标独占右侧，文字不侵入其热区。
    let extra = if preference.local.is_some() { 37. } else { 0. };
    let line_width = ui.available_width() - 8.;
    let minimum = label_width(ui, title, 16.) + 66.;
    let controls = choices
        .iter()
        .map(|(_, label, _)| widgets::choice_size(ui, label, false).0)
        .sum::<f32>()
        + extra
        + 20.;
    let stacked = minimum + controls > line_width;
    let indent = if stacked { 0. } else { line_width - controls };
    let available = (line_width - indent - extra - 12.).max(1.);
    let mut x = 0.;
    let mut y = 0.;
    let slots = choices.map(|(_, label, _)| {
        let width = widgets::choice_size(ui, label, false).0;
        if x > 0. && x + width > available {
            x = 0.;
            y += 36.;
        }
        let slot = rect(x, y, width.min(available), 34.);
        x += width + 4.;
        slot
    });
    // 宽窗口左侧显示标题，窄窗口将它移至上方，所有选项和说明都参与外层滚动。
    let row = widgets::slot(ui, y + 42. + if stacked { 31. } else { 0. });
    let header = rect(
        row.left(),
        row.top(),
        if stacked { row.width() } else { indent - 8. },
        if stacked { 31. } else { 42. },
    );
    // 标题与真实适配器型号左对齐，平台选项整组靠右，与上方尺寸输入框保持相同的操作方向。
    glyph(
        ui,
        "kit-gpu",
        centered(header.left_center() + vec2(22., 0.), 32.),
        TEXT,
    );
    line(
        ui,
        header.with_min_x(header.left() + 47.),
        title,
        16.,
        true,
        TEXT,
        Align::Min,
    );
    ui.interact(header, ui.id().with("gpu-title"), Sense::hover())
        .on_hover_text(if en {
            "Check Running instances for the reported renderer"
        } else {
            "可在运行中的实例查看游戏报告的渲染器"
        });
    let area = row.with_min_x(row.left() + indent).with_min_y(if stacked {
        header.bottom()
    } else {
        row.top()
    });
    ui.painter().rect_filled(area, CORNER_RADIUS, PANEL);
    preference.edit(ui, area, title, |ui, field, current| {
        // 每个选项使用稳定标识，重排后焦点和悬浮提示仍对应原来的偏好。
        for ((mode, label, tip), slot) in choices.into_iter().zip(slots) {
            let bounds = slot.translate(field.min.to_vec2() + vec2(6., 4.));
            let mut pane = widgets::pane(ui, bounds, ("gpu-choice", label));
            widgets::choice(&mut pane, current, mode, label, None).on_hover_text(tip);
        }
    });
    // 系统适配器清单与游戏报告的渲染器独立展示，不能从偏好推断本轮游戏实际使用的显卡。
    adapters::show(ui, row.left() + 8., row.width() - 16., en);
    // 按实际列宽换行，既不在页面上重复当前选项，也不添加额外的保存按钮。
    // 两句各自能放下时按语义断行；窄窗、包装器提示或更长的翻译交回排版引擎自动折行。
    let width = (row.width() - 16.).max(1.);
    let font = face(13., false);
    let measure = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.into(), font.clone(), MUTED)
            .size()
            .x
    };
    let (a, b) = (measure(effect), measure(&restore));
    let gap = if a + b > width && a.max(b) <= width {
        "\n"
    } else if en {
        " "
    } else {
        ""
    };
    let notice = format!("{effect}{gap}{restore}");
    let galley = ui.painter().layout(notice, font, MUTED, width);
    let hint = widgets::slot(ui, galley.size().y + 8.);
    ui.painter()
        .galley(pos2(row.left() + 8., hint.top() + 4.), galley, MUTED);
}
