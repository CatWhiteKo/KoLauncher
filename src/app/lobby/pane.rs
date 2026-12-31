//! 房间控制区复用现有按钮、开关与 SVG。矮窗先收起插图，主操作和滚动内容分别保留自己的区域。
use super::*;

/// 房主和访客的标题、列表、底部操作共用一块玻璃，滚动内容不会穿过操作区。
pub(super) fn workspace(ui: &Ui, area: Rect, height: f32) -> Rect {
    if !scene::active() {
        return area;
    }
    // 对齐双栏入口的最大跨度。小窗优先收起四周留白，不压缩已有的菜单与按钮热区。
    let frame = Rect::from_center_size(area.center(), area.size().min(vec2(844., height)));
    scene::panel(ui, frame);
    let padding = vec2((frame.width() * 0.032).min(26.), (frame.height() * 0.065).clamp(16., 24.));
    frame.shrink2(padding)
}

/// 房间内将入口标识移到标题左侧，留出纵向空间给访客审批、环境差异及启动操作。
pub(super) fn scene_heading(ui: &Ui, area: Rect, image: &str, title: &str, detail: &str) {
    // 小窗将标题与版本并到一行，保留悬停全文；列表至少还能露出一个完整的操作行。
    let compact = area.height() < 52.;
    let size = if compact { 22. } else { 36. };
    let icon = centered(area.left_center() + vec2(size * 0.5, 0.), size);
    glyph(ui, room_icon(image), icon, MINT);
    let text = area.with_min_x(icon.right() + if compact { 10. } else { 16. });
    if compact {
        caption(ui, text, &format!("{title}   ·   {detail}"), TEXT, true);
        return;
    }

    // 长实例名保留首尾，房主与访客的端口、版本、选路信息仍各占独立一行。
    let heading = rect(text.left(), text.center().y - 29., text.width(), 32.);
    if middle_line(ui, heading, title, 22., true, TEXT) {
        ui.interact(heading, ui.id().with(("room-title", image)), Sense::hover())
            .on_hover_text(title);
    }
    let subtitle = rect(text.left(), heading.bottom() + 2., text.width(), 22.);
    caption(ui, subtitle, detail, MUTED, false);
}

pub(super) fn heading(ui: &Ui, area: Rect, image: &str, title: &str, detail: &str) -> Rect {
    if scene::active() {
        // 先为列表和固定操作行让位，再决定是否展示双行标题。此处不再铺另一张世界封面。
        let height = if area.height() < 232. { 30. } else { 60. };
        let row = area.with_max_y(area.top() + height);
        scene_heading(ui, row, image, title, detail);
        return area.with_min_y(row.bottom() + if height < 60. { 6. } else { 14. });
    }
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
