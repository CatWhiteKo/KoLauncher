//! 启动按钮的快速进入菜单。只有当前选择稳定后才读取本地版本清单。
use super::*;
use crate::settings::saves::{self, Quick};

type Entries = Vec<(String, Quick, bool)>;

#[derive(Default)]
pub(super) struct Menu {
    item: Option<Instance>,
    due: Option<Instant>,
    checking: Option<Task<(bool, bool)>>,
    supported: bool,
    reading: Option<Task<Entries>>,
    entries: Option<Result<Entries>>,
}

impl Menu {
    /// 切换实例时直接丢弃上次的接收端，延迟结果不能进入新菜单。
    pub(super) fn available(&mut self, ctx: &Context, item: &Instance) -> bool {
        if self.item.as_ref() != Some(item) {
            *self = Self {
                item: Some(item.clone()),
                due: Some(Instant::now() + Duration::from_millis(220)),
                ..Default::default()
            };
        }
        if let Some(due) = self.due {
            let wait = due.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                ctx.request_repaint_after(wait);
                return false;
            }
            self.due = None;
            let target = item.clone();
            self.checking = Some(Task::start(ctx, "检查快速进入支持", move |_| {
                saves::supported(&target)
            }));
        }
        if let Some(result) = Task::take(&mut self.checking) {
            match result {
                Ok((single, multi)) => self.supported = single || multi,
                Err(e) => eprintln!("无法确认快速进入支持，{e:#}"),
            }
        }
        self.supported
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
    ) -> Option<Option<Quick>> {
        let en = crate::locale::english();
        let arrow = btn(
            ui,
            area,
            "down",
            "",
            if en { "Quick Play" } else { "快速进入" },
            Tone::Primary,
        );
        let mut choice = None;
        let shown = Popup::menu(&arrow).show(|ui| {
            ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(190., 330.));
            if let Some(result) = Task::take(&mut self.reading) {
                self.entries = Some(result);
            }
            match &self.entries {
                None => {
                    if self.reading.is_none() {
                        let target = item.clone();
                        self.reading = Some(Task::start(
                            ui.ctx(),
                            "读取快速进入列表",
                            move |job| saves::destinations(&target, job),
                        ));
                    }
                    ui.spinner();
                }
                Some(Err(e)) => {
                    ui.colored_label(ERROR, e.to_string());
                }
                Some(Ok(entries)) => {
                    if entries.is_empty() {
                        ui.label(if en {
                            "No worlds or saved servers"
                        } else {
                            "还没有世界或已保存的服务器"
                        });
                    }
                    // 限制列表高度，长名称仅在悬停时显示全文；普通启动一直留在底部。
                    ScrollArea::vertical()
                        .max_height((ui.ctx().content_rect().height() * 0.45).min(300.))
                        .id_salt(("quick-play-targets", &item.uuid))
                        .show_rows(ui, 32., entries.len(), |ui, range| {
                            // 只绘制可见行，存档和服务器列表很长时也不重复排版整份清单。
                            for index in range {
                                let (title, target, played) = &entries[index];
                                let server = matches!(target, Quick::Server(..));
                                let recent = index == 0 && *played;
                                let label = if recent {
                                    format!(
                                        "{}  ·  {title}",
                                        if en { "Continue" } else { "继续游玩" }
                                    )
                                } else {
                                    title.clone()
                                };
                                let row = ui.allocate_space(vec2(ui.available_width(), 32.)).1;
                                let r = hit(ui, row, ("quick", index), &label);
                                row_highlight(ui, r.id, row, r.hovered() || r.has_focus(), HOVER);
                                let ink = if recent { MINT } else { TEXT };
                                glyph(
                                    ui,
                                    if server { "server" } else { "world" },
                                    centered(row.left_center() + vec2(16., 0.), 18.),
                                    ink,
                                );
                                line(
                                    ui,
                                    row.with_min_x(row.left() + 34.)
                                        .with_max_x(row.right() - 6.),
                                    &label,
                                    14.,
                                    recent,
                                    ink,
                                    Align::Min,
                                );
                                if r.clicked() {
                                    choice = Some(Some(target.clone()));
                                    ui.close();
                                }
                            }
                        });
                }
            }
            ui.separator();
            if ui
                .button(if en {
                    "Launch normally"
                } else {
                    "正常启动"
                })
                .clicked()
            {
                choice = Some(None);
                ui.close();
            }
        });
        if shown.is_none() {
            self.reading = None;
            self.entries = None;
        }
        choice
    }
}
