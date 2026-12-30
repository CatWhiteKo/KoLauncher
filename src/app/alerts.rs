//! 短提示与下载行各自占位。只在消息真正可读时计时，不弹窗、抢焦点或替用户切页。
use super::*;

/// 两行都展开时，下载行 44、提示行 36。首页用同一上限预留空间，避免提示进出改变列数。
pub(in crate::app) const MAX_FOOTER: f32 = 80.;
const ALERT_HEIGHT: f32 = 36.;
// 单条成功回执展示 3～4 秒，连续完成时最多保留约 16 秒的回执，不限制故障提示。
const MAX_SUCCESSES: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Alert {
    Success,
    Update,
    Warning,
    PageFailure,
    RoomEnded,
    Disconnected,
}

impl Alert {
    fn room(self) -> bool {
        matches!(self, Self::RoomEnded | Self::Disconnected)
    }

    // 断线优先，其次是操作未完成的提示；同一优先级按到达顺序阅读。
    fn priority(self) -> u8 {
        match self {
            Self::Disconnected => 2,
            Self::PageFailure | Self::RoomEnded | Self::Warning => 1,
            Self::Success | Self::Update => 0,
        }
    }

    fn appearance(self) -> (&'static str, Color32) {
        match self {
            Self::Success => ("check", MINT),
            Self::Update => ("update", MINT),
            Self::Warning | Self::PageFailure => ("notice", AMBER),
            Self::RoomEnded => ("nav-rooms", AMBER),
            Self::Disconnected => ("signal", ERROR),
        }
    }
}

struct Message {
    kind: Alert,
    text: String,
    remaining: Duration,
    visible_since: Option<Instant>,
}

impl Message {
    // 只扣除相邻可见帧间的时间。遮挡、最小化、悬停和被高优先级消息打断都暂停倒计时。
    fn tick(&mut self, now: Instant, readable: bool) {
        let previous = self.visible_since.take();
        if readable {
            if let Some(start) = previous {
                self.remaining = self
                    .remaining
                    .saturating_sub(now.saturating_duration_since(start));
            }
            self.visible_since = Some(now);
        }
    }
}

#[derive(Default)]
pub(super) struct Queue(VecDeque<Message>);

impl Queue {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[cfg(test)]
    pub(super) fn contains(&self, kind: Alert, text: &str) -> bool {
        self.0
            .iter()
            .any(|message| message.kind == kind && message.text == text)
    }

    pub(super) fn clear_room(&mut self) {
        self.0.retain(|message| !message.kind.room());
    }

    fn push(&mut self, kind: Alert, text: String, remaining: Duration) {
        if kind == Alert::Success {
            // 相同成功回执原位合并，既不打乱同帧的其他结果，也不反复重置已开始的倒计时。
            let mut successes = self
                .0
                .iter()
                .enumerate()
                .filter(|(_, message)| message.kind == Alert::Success);
            if successes.clone().any(|(_, message)| message.text == text) {
                return;
            }
            // 首条成功可能正在阅读或被错误暂时打断；满额时只替换它之后最早排队的成功项。
            if successes.clone().count() >= MAX_SUCCESSES
                && let Some((index, _)) = successes.nth(1)
            {
                self.0.remove(index);
            }
        } else {
            // 连续重试只刷新同一提示；新房间状态取代旧状态，不影响其他错误。
            self.0.retain(|message| {
                !(message.kind == kind && message.text == text
                    || kind.room() && message.kind.room())
            });
        }
        // 高优先级提示插到前面时暂停原队首；同级包含同帧到达的消息均按顺序显示。
        let position = self
            .0
            .iter()
            .position(|message| message.kind.priority() < kind.priority())
            .unwrap_or(self.0.len());
        if position == 0
            && let Some(previous) = self.0.front_mut()
        {
            previous.visible_since = None;
        }
        self.0.insert(
            position,
            Message {
                kind,
                text,
                remaining,
                visible_since: None,
            },
        );
    }
}

impl Launcher {
    pub(super) fn alert(&mut self, kind: Alert, text: impl Into<String>, duration: Duration) {
        self.alerts.push(kind, text.into(), duration);
        self.ctx.request_repaint();
    }

    pub(super) fn footer_layout(
        &mut self,
        ui: &Ui,
        screen: Rect,
    ) -> (Rect, Option<Rect>, Option<Rect>) {
        let ctx = ui.ctx();
        let has_download = self.has_download_bar();
        if !has_download {
            self.downloads.clear_bar_selection(ctx);
        }
        let download = liquid::ease(ctx, ui.id().with("status-bar"), has_download);
        let alert = liquid::ease(ctx, ui.id().with("alert-bar"), !self.alerts.is_empty());
        let scale = ctx.pixels_per_point();
        let snap = |value: f32| (value * scale).round() / scale;
        // 双行时只压缩下载行的留白，仍容纳 36 像素操作区；提示放在展开的文件明细下方。
        let alert_top = screen.bottom() - snap(ALERT_HEIGHT * alert);
        let height = 56. + (MAX_FOOTER - ALERT_HEIGHT - 56.) * alert;
        // 合计后只做一次像素取整，避免两行分别向上取整让内容区再少一个像素。
        let top = screen.bottom() - snap(ALERT_HEIGHT * alert + height * download);
        let bar = (top < alert_top).then(|| rect(screen.left(), top, screen.width(), height));
        let note = (alert_top < screen.bottom())
            .then(|| rect(screen.left(), alert_top, screen.width(), ALERT_HEIGHT));
        (screen.with_max_y(top), bar, note)
    }

    pub(super) fn alert_bar(&mut self, ui: &Ui, area: Rect) {
        let ctx = ui.ctx();
        ui.painter().rect_filled(area, 0, SURFACE);
        ui.painter()
            .hline(area.x_range(), area.top(), Stroke::new(1_f32, DIVIDER));
        let Some(message) = self.alerts.0.front_mut() else {
            return;
        };
        // 更新提示只跳到关于页查看版本，不把点击短提示视为授权安装。
        let update = message.kind == Alert::Update;
        let jump = (message.kind.room() || update)
            && self.login.is_none()
            && !self.wardrobe.open
            && self.settings.page_scope().is_none()
            && !self.closing;
        let row = area.shrink2(vec2(16., 4.));
        let (icon, color) = message.kind.appearance();
        let id = ui.id().with(("short-notice", &message.text));
        let response = if jump {
            let response = hit(ui, row, id, "");
            row_highlight(
                ui,
                response.id,
                row,
                response.hovered() || response.has_focus(),
                HOVER,
            );
            glyph(
                ui,
                "forward",
                centered(row.right_center() - vec2(18., 0.), 16.),
                color,
            );
            response
        } else {
            ui.interact(row, id, Sense::hover())
        };
        glyph(
            ui,
            icon,
            centered(row.left_center() + vec2(24., 0.), 18.),
            color,
        );
        let label = row
            .with_min_x(row.left() + 48.)
            .with_max_x(row.right() - if jump { 36. } else { 8. });
        let width = line(ui, label, &message.text, 14., false, TEXT, Align::Min);
        let clicked = jump && response.clicked();
        let hovered = response.hovered();
        if width >= label.width() - 3. {
            response.on_hover_text(&message.text);
        } else if jump {
            response.on_hover_text(if update {
                crate::locale::tr("关于 KoLauncher")
            } else {
                crate::rooms::t("前往联机", "Open multiplayer")
            });
        }
        // 只检查实际压住提示的浮窗，顶部菜单和其他区域的操作不应拖延倒计时。
        let covered = ctx.memory(|memory| {
            memory.top_modal_layer().is_some()
                || memory.layer_ids().any(|layer| {
                    matches!(layer.order, Order::Middle | Order::Foreground)
                        && memory.areas().is_visible(&layer)
                        && memory
                            .area_rect(layer.id)
                            .is_some_and(|bounds| bounds.intersects(row))
                })
        });
        // 手动还原托管中的窗口后，系统焦点比尚未结算的游戏托管标志更能反映实际可见性。
        let visible = ctx.input(|input| {
            input.viewport().minimized != Some(true)
                && (input.focused || (!self.hidden_for_games && !self.minimized_for_games))
        });
        let readable = visible
            && !hovered
            && !covered
            && !ctx.will_discard()
            && ui.clip_rect().contains_rect(row);
        message.tick(Instant::now(), readable);
        if clicked || message.remaining.is_zero() {
            self.alerts.0.pop_front();
            if clicked && update {
                self.open_settings("", Some(crate::settings::Page::About));
            } else if clicked {
                self.switch(Page::Rooms);
            }
            ctx.request_repaint();
        } else if readable {
            ctx.request_repaint_after(message.remaining);
        }
    }
}

#[test]
fn alerts_wait_for_visible_time_and_prioritize_failures() {
    // 以人工时间点模拟遮挡和切页，不依赖真实睡眠或联网任务。
    let now = Instant::now();
    let seconds = Duration::from_secs;
    let mut queue = Queue::default();
    queue.push(Alert::Success, "已完成".into(), seconds(4));
    queue.push(Alert::PageFailure, "翻页失败".into(), seconds(3));
    let page = queue.0.front_mut().unwrap();
    assert!(page.kind == Alert::PageFailure);
    page.tick(now, false);
    page.tick(now + seconds(10), true);
    page.tick(now + seconds(11), true);
    assert_eq!(page.remaining, seconds(2));

    // 房间断线优先，回到联机页去掉重复通知，再接着显示未读完的翻页错误与成功回执。
    queue.push(Alert::Disconnected, "已断开".into(), seconds(5));
    assert!(queue.0[0].kind == Alert::Disconnected);
    queue.clear_room();
    queue.0[0].tick(now + seconds(20), true);
    assert_eq!(queue.0[0].remaining, seconds(2));
    assert!(queue.0[1].kind == Alert::Success);
}

#[test]
fn success_receipts_coalesce_without_displacing_failures() {
    // 同一帧提交两条不同回执和一条重复回执，首条等待期间不消耗可读时间。
    let mut queue = Queue::default();
    let duration = Duration::from_secs(4);
    queue.push(Alert::Success, "已固定快照".into(), duration);
    queue.push(Alert::Success, "导出完成".into(), duration);
    queue.push(Alert::Success, "已固定快照".into(), duration);
    assert_eq!(queue.0.len(), 2);
    assert_eq!(queue.0[0].text, "已固定快照");
    assert_eq!(queue.0[1].text, "导出完成");
    let now = Instant::now();
    queue.0[0].tick(now, true);
    queue.0[0].tick(now + Duration::from_secs(1), true);

    // 错误打断阅读后再批量完成，保留错误、首条剩余时间和最近成功项。
    queue.push(Alert::PageFailure, "翻页失败".into(), duration);
    for index in 1..=MAX_SUCCESSES {
        queue.push(Alert::Success, format!("安装 {index}"), duration);
    }
    assert_eq!(queue.0.len(), MAX_SUCCESSES + 1);
    assert!(queue.0[0].kind == Alert::PageFailure);
    assert_eq!(queue.0[1].text, "已固定快照");
    assert_eq!(
        queue.0.back().unwrap().text,
        format!("安装 {MAX_SUCCESSES}")
    );
    queue.0[1].tick(now + Duration::from_secs(20), true);
    assert_eq!(queue.0[1].remaining, Duration::from_secs(3));
}
