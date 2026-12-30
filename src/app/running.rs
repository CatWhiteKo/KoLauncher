//! 当前启动器管理的运行实例。运行、准备、退出后处理共享同一张状态表，不重复轮询系统进程。
use super::*;
use crate::locale::tr;

impl Launcher {
    pub(super) fn running_dialog(&mut self, ctx: &Context) {
        // 按实例名稳定排序，后台任务结束时其他行仍绑定原标识，不按可见行号发送停止请求。
        let mut ids: Vec<_> = self.runs.keys().cloned().collect();
        ids.sort();
        let mut logs = None;
        let mut close = false;
        let dialog = dialogs::modal("running-games").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 80.).clamp(280., 480.));
            dialogs::heading(ui, "screen", tr("运行中的实例"), MINT);
            ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 194.).clamp(80., 364.))
                .show(ui, |ui| {
                    for id in &ids {
                        let Some(play) = self.runs.get_mut(id) else {
                            continue;
                        };
                        ui.push_id(id, |ui| {
                            let (_, row) = ui.allocate_space(vec2(
                                ui.available_width(),
                                // 给实际渲染器单独留一行，窄窗口也不会与日志和停止图标重叠。
                                if play.started.is_some() { 104. } else { 58. },
                            ));
                            let width = (row.width() - 94.).max(1.);
                            let name = play.item.label();
                            let title = rect(row.left() + 5., row.top() + 4., width, 25.);
                            middle_line(ui, title, name, 16., true, TEXT);
                            ui.interact(title, ui.id().with("name"), Sense::hover())
                                .on_hover_text(name);
                            // 游戏时间从 Java 进程就绪起算，不计入准备和退出命令。
                            let mut status = play.label().to_owned();
                            if let Some(start) = play.started {
                                // 进程读数与计时都按实例绑定；包装器可能派生 JVM，避免把包装器负载当成游戏。
                                let en = crate::locale::english();
                                let console = self.consoles.get(id);
                                let metrics =
                                    match console.and_then(game::Console::usage) {
                                        Some((cpu, bytes)) => format!(
                                            "CPU  {}     ·     {}  {} MiB",
                                            cpu.map_or_else(|| "…".into(), |v| format!("{v:.1}%")),
                                            if en { "RAM" } else { "内存" },
                                            bytes >> 20
                                        ),
                                        None if !play.options.wrapper.trim().is_empty() => if en {
                                            "Wrapped process · time only"
                                        } else {
                                            "包装器启动，仅统计时长"
                                        }
                                        .into(),
                                        None => if en {
                                            "Waiting for process metrics…"
                                        } else {
                                            "等待进程读数…"
                                        }
                                        .into(),
                                    };
                                let usage = rect(title.left(), title.bottom() + 22., width, 21.);
                                line(ui, usage, &metrics, 13., false, MINT, Align::Min);
                                ui.interact(usage, ui.id().with("usage"), Sense::hover())
                                    .on_hover_text(format!(
                                        "{metrics}
{}",
                                        if en {
                                            "CPU across available cores · resident memory"
                                        } else {
                                            "CPU 按可用逻辑核心总量折算，内存为进程驻留集"
                                        }
                                    ));
                                // 只显示本次进程的渲染器。偏好和硬件清单都不能用于填补缺失的日志。
                                let renderer = console.and_then(game::Console::renderer);
                                let name = renderer.as_deref().unwrap_or(if en { "Unknown" } else { "未知" });
                                let gpu = rect(title.left(), usage.bottom(), width, 21.);
                                let label = format!("GPU  {name}");
                                middle_line(ui, gpu, &label, 13., false, if renderer.is_some() { MINT } else { MUTED });
                                // 长型号保留首尾并提供完整悬浮文本，说明当前读数的来源或缺失原因。
                                let source = match (renderer.is_some(), en) {
                                    (true, true) => "OpenGL renderer reported by this game",
                                    (true, false) => "本次游戏日志报告的 OpenGL 渲染器",
                                    (false, true) => "No confirmed renderer in this game's output",
                                    (false, false) => "本次游戏输出尚未提供可确认的渲染器",
                                };
                                ui.interact(gpu, ui.id().with("renderer"), Sense::hover())
                                    .on_hover_text(format!("{label}\n{source}"));
                                let seconds = start.elapsed().as_secs();
                                status.push_str(&format!(
                                    "   ·   {:02}:{:02}:{:02}",
                                    seconds / 3600,
                                    seconds / 60 % 60,
                                    seconds % 60
                                ));
                            }
                            line(
                                ui,
                                rect(title.left(), title.bottom(), width, 21.),
                                &status,
                                13.,
                                false,
                                MUTED,
                                Align::Min,
                            );
                            let stop = centered(row.right_center() - vec2(19., 0.), 34.);
                            let console = stop.translate(vec2(-40., 0.));
                            if btn(ui, console, "terminal", "", tr("实时日志"), Tone::Tab).clicked()
                            {
                                logs = Some(id.clone());
                            }
                            // 沿用游戏窗口的正常停止、超时和强制确认策略。准备期只能撤销任务。
                            if let Some(label) = play.stop_label() {
                                if btn(ui, stop, "stop", "", label, Tone::Stop).clicked() {
                                    play.request_stop();
                                }
                            } else if play.can_cancel() && (!play.finishing() || play.syncing()) {
                                if btn(ui, stop, "close", "", tr("取消"), Tone::Tab).clicked() {
                                    play.cancel();
                                }
                            } else {
                                glyph(ui, "clock", centered(stop.center(), 17.), MUTED);
                            }
                            ui.painter().hline(
                                row.x_range(),
                                row.bottom(),
                                Stroke::new(1_f32, DIVIDER),
                            );
                        });
                    }
                });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = button(ui, "", tr("关闭"), false).clicked();
            });
        });
        if close || dialog.should_close() || logs.is_some() {
            self.running_open = false;
            if let Some(id) = logs {
                self.open_console(&id);
            }
            ctx.request_repaint();
        }
    }
}
