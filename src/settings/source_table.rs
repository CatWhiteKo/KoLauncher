//! 下载设置中的测速入口和只读来源表。测量任务、结果与窗口同寿命，偏好仍由下载页写回。
use super::{Dialog, widgets};
use crate::{
    design::{
        ACCENT_FILL, AMBER, CORNER_RADIUS, DIVIDER, HOVER, MINT, MUTED, PANEL, TEXT, centered,
        glyph, hit, line, liquid, rect,
    },
    game::{self, DownloadKind},
    job::Task,
    library::Library,
    locale::{english, tr},
};
use egui::*;

/// 整行只有一个点击区域。测速时改为只读进度，避免按键连发或双击启动第二个任务。
fn benchmark_row(ui: &mut Ui, dialog: &mut Dialog) {
    let row = widgets::slot(ui, 62.);
    let title = tr("测速并自动选源");
    let busy = dialog.speed_test.is_some();
    let response = if busy {
        ui.interact(row, ui.id().with("benchmark"), Sense::hover())
    } else {
        hit(ui, row, "benchmark", "")
    };
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, !busy, title));
    liquid::hover(ui, response.id, row, !busy && response.hovered(), HOVER);
    if !busy && response.has_focus() {
        ui.painter()
            .rect_stroke(row, CORNER_RADIUS, Stroke::new(1_f32, MINT), StrokeKind::Inside);
    }

    // 标题和说明与上面的并发数对齐。右端信号图标表示发起测速，工作期间显示实际类别序号。
    let mid = row.center().y;
    let end = centered(row.right_center() - vec2(24., 0.), 36.);
    let label = rect(row.left(), mid - 25., row.width() - 62., 24.);
    line(ui, label, title, 18., true, TEXT, Align::Min);
    let detail = label.translate(vec2(0., 25.));
    if let Some(task) = &dialog.speed_test {
        let count = DownloadKind::ALL.len();
        let index = task.job.snapshot().done.min(count - 1);
        line(
            ui,
            detail,
            DownloadKind::ALL[index].label(),
            14.,
            false,
            MUTED,
            Align::Min,
        );
        line(
            ui,
            end,
            &format!("{}/{count}", index + 1),
            16.,
            true,
            MINT,
            Align::Center,
        );
        // 同组两站并发请求，没有可用的字节百分比，只让等待指示条循环。
        let track = rect(label.left(), row.bottom() - 3., row.width() - 8., 3.);
        widgets::progress(ui, "benchmark-wait", track, None);
    } else {
        line(
            ui,
            detail,
            tr("比较四类文件的实际下载速度"),
            13.,
            false,
            MUTED,
            Align::Min,
        );
        ui.painter().rect_filled(end, CORNER_RADIUS, ACCENT_FILL);
        glyph(ui, "signal", centered(end.center(), 20.), MINT);
        if response.clicked() {
            dialog.speed_result = None;
            dialog.speed_test = Some(Task::start(ui.ctx(), title, game::benchmark));
            ui.ctx().request_repaint();
        }
    }
}

/// 同一类别按两站有效速率的较大值缩放。冷却时隐藏过期速度，但仍标记已保存的来源。
fn source_cell(
    ui: &Ui,
    area: Rect,
    active: bool,
    speed: Option<u64>,
    cooling: bool,
    peak: u64,
    tested: bool,
) {
    let color = if active { MINT } else { MUTED };
    let (label, ink) = if cooling {
        (tr("暂缓请求").to_owned(), AMBER)
    } else if let Some(value) = speed {
        // 数字带独立单位，缩窄后也能直接判断量级。轨道只在有实测值时出现。
        let track = rect(
            area.left() + 14.,
            area.bottom() - 5.,
            area.width() - 28.,
            3.,
        );
        ui.painter().rect_filled(track, CORNER_RADIUS, DIVIDER);
        let ratio = value as f32 / peak.max(1) as f32;
        ui.painter().rect_filled(
            track.with_max_x(track.left() + track.width() * ratio),
            CORNER_RADIUS,
            color,
        );
        let kib = value as f64 / 1024.;
        let rate = if kib >= 1024. {
            format!("{:.1} MiB/s", kib / 1024.)
        } else {
            format!("{kib:.1} KiB/s")
        };
        (rate, color)
    } else if tested {
        // 手动任务完成后的缺测代表该站样本失败，不能与尚未测速或实测零速混淆。
        (
            if english() { "Failed" } else { "测速失败" }.to_owned(),
            AMBER,
        )
    } else {
        (String::new(), MUTED)
    };

    // 首次打开时只显示居中的选中标记。出现速度或冷却信息以后，左右各预留相等的图标空间。
    let mut center = area.center();
    if !label.is_empty() {
        let text = area.shrink2(vec2(24., 0.)).translate(vec2(0., -2.));
        let width = line(ui, text, &label, 14., active, ink, Align::Center);
        center = text.center() - vec2(width / 2. + 13., 0.);
    }
    if active {
        glyph(ui, "check", centered(center, 16.), MINT);
    }
}

pub(super) fn show(ui: &mut Ui, lib: &Library, dialog: &mut Dialog) {
    benchmark_row(ui, dialog);
    let sources = lib.download_sources();
    // 近期下载速度仅供参考。主动测速后整表采用同轮样本，失败站点不会混入旧速度。
    let stats = DownloadKind::ALL.map(|kind| {
        [false, true].map(|mirror| {
            let (recent, cooling) = game::network::recent(kind, mirror);
            let speed = dialog
                .speed_result
                .map_or(recent, |rates| rates[kind as usize][usize::from(mirror)]);
            (speed.filter(|_| !cooling), cooling)
        })
    });
    let tested = dialog.speed_result.is_some();
    let caption = if tested {
        tr("手动测速")
    } else if stats.iter().flatten().any(|(speed, _)| speed.is_some()) {
        tr("近期下载速度")
    } else {
        tr("当前下载源")
    };

    // 表头与正文共用相同列宽。按可用宽度保留左边分类名，剩余空间均分给两条测速轨道。
    let header = widgets::slot(ui, 30.);
    let first = (header.width() * 0.32).clamp(154., 206.);
    let column = (header.width() - first) / 2.;
    let name = |row: Rect| rect(row.left() + 10., row.top(), first - 14., row.height());
    let cell = |row: Rect, index: usize| {
        rect(
            row.left() + first + index as f32 * column,
            row.top(),
            column,
            row.height(),
        )
    };
    ui.painter().rect_filled(header, CORNER_RADIUS, PANEL);
    line(ui, name(header), caption, 13., false, MUTED, Align::Min);
    for (index, title) in [tr("官方源"), "BMCLAPI"].into_iter().enumerate() {
        line(
            ui,
            cell(header, index),
            title,
            14.,
            true,
            TEXT,
            Align::Center,
        );
    }
    for (kind, pair) in DownloadKind::ALL.into_iter().zip(stats) {
        let row = widgets::slot(ui, 32.);
        line(ui, name(row), kind.label(), 14., false, TEXT, Align::Min);
        let peak = pair[0].0.max(pair[1].0).unwrap_or_default();
        let current = usize::from(sources.mirror(kind));
        // 悬停区域按文件类别绑定，滚动列表之后仍对应同一项。
        ui.interact(
            cell(row, current),
            ui.id().with(("current-source", kind as usize)),
            Sense::hover(),
        )
        .on_hover_text(tr("当前下载源"));
        for (index, (speed, cooling)) in pair.into_iter().enumerate() {
            source_cell(
                ui,
                cell(row, index),
                index == current,
                speed,
                cooling,
                peak,
                tested,
            );
        }
    }
}
