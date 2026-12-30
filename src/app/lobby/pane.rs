//! 房间控制区复用现有按钮、开关与 SVG。矮窗先收起插图，主操作和滚动内容分别保留自己的区域。
use super::*;

pub(super) fn heading(ui: &Ui, area: Rect, image: &str, title: &str, detail: &str) -> Rect {
    if area.height() >= 294. {
        let height = (area.height() * 0.31).clamp(100., 184.);
        let cover = area.with_max_y(area.top() + height);
        banner(ui, cover, image, title, detail, 0.);
        area.with_min_y(cover.bottom() + 10.)
    } else if area.height() >= 172. {
        let text = format!("{title}   ·   {detail}");
        let row = area.with_max_y(area.top() + 26.);
        caption(ui, row, &text, TEXT, true);
        area.with_min_y(row.bottom() + 6.)
    } else {
        area
    }
}

pub(super) fn caption(ui: &Ui, area: Rect, text: &str, color: Color32, strong: bool) {
    if middle_line(ui, area, text, 14., strong, color) {
        ui.interact(
            area,
            ui.id()
                .with(("room-caption", area.top().to_bits(), area.left().to_bits())),
            Sense::hover(),
        )
        .on_hover_text(text);
    }
}

pub(super) fn toggle(ui: &Ui, area: Rect, label: &str, tip: &str, enabled: bool) -> bool {
    let response = hit(ui, area, ("room-switch", label), tip);
    let track = Rect::from_center_size(area.left_center() + vec2(19., 0.), vec2(36., 20.));
    paint_switch(ui, response.id, track, enabled, ui.is_enabled());
    line(
        ui,
        area.with_min_x(track.right() + 8.),
        label,
        14.,
        true,
        if enabled { MINT } else { MUTED },
        Align::Min,
    );
    response.clicked()
}

pub(super) fn scroll(
    ui: &mut Ui,
    area: Rect,
    id: impl std::hash::Hash,
    show: impl FnOnce(&mut Ui),
) {
    if !area.is_positive() {
        return;
    }
    let mut body = ui.new_child(UiBuilder::new().id_salt(id).max_rect(area));
    body.set_clip_rect(area.intersect(ui.clip_rect()));
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .max_height(area.height())
        .show(&mut body, |ui| {
            ui.set_width((ui.available_width() - 10.).max(1.));
            show(ui);
        });
}

pub(super) fn progress(ui: &Ui, area: Rect, job: &Job, title: &str) {
    let progress = job.snapshot();
    let phase = if progress.total == 0 {
        title.to_owned()
    } else {
        format!("{title}  ·  {}/{}", progress.done, progress.total)
    };
    let icon = centered(area.left_center() + vec2(16., 0.), 18.);
    glyph(ui, "download", icon, MINT);
    let end = centered(area.right_center() - vec2(18., 0.), 32.);
    caption(
        ui,
        area.with_min_x(icon.right() + 8.)
            .with_max_x(end.left() - 8.),
        &phase,
        TEXT,
        true,
    );
    if job.can_cancel()
        && btn(
            ui,
            end,
            "close",
            "",
            t("取消任务", "Cancel task"),
            Tone::Tab,
        )
        .clicked()
    {
        job.cancel();
    }
    if progress.total > 0 {
        let fraction = (progress.done as f32 / progress.total as f32).clamp(0., 1.);
        let track = area.with_min_y(area.bottom() - 2.);
        ui.painter().rect_filled(track, 1., PANEL);
        ui.painter().rect_filled(
            track.with_max_x(track.left() + track.width() * fraction),
            1.,
            MINT,
        );
    }
}
