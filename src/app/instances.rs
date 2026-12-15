//! 运行状态、控制台和回收操作以实例目录标识关联，重命名或切换账号不会串到其他进程。
use super::*;
use std::sync::Arc;

type LogLine = (u64, bool, Arc<str>);

pub(super) struct LogView {
    pub id: String,
    filter: String,
    // 暂停只冻结读者的快照。后台持续排空管道，避免 Java 因输出过多卡住。
    frozen: Option<Vec<LogLine>>,
    follow: bool,
}

impl LogView {
    pub(super) fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            filter: String::new(),
            frozen: None,
            follow: true,
        }
    }
}

impl Launcher {
    pub(super) fn can_move_instance(&self, item: &Instance) -> bool {
        // 改名与回收都会移动目录，不能与运行、校验、安装或仍可能写回的实例偏好并发。
        !self.in_use(&item.id)
            && !self.settings.uses_instance(&item.id)
            && self
                .transfer
                .as_ref()
                .is_none_or(|t| t.target != item.id && t.repair != item.version)
            && self
                .preview
                .as_ref()
                .and_then(|v| v.target.as_ref())
                .is_none_or(|t| t.id != item.id)
    }

    pub(super) fn confirm_removal(&mut self, ctx: &Context) {
        let Some(item) = self.remove.as_ref() else {
            return;
        };
        let mut accept = false;
        let mut cancel = false;
        let dialog = dialogs::modal("remove-instance").show(ctx, |ui| {
            ui.set_width(410.);
            ui.horizontal(|ui| {
                let (area, _) = ui.allocate_exact_size(Vec2::splat(24.), Sense::hover());
                glyph(ui, "trash", area, ERROR);
                ui.label(RichText::new("删除实例").font(face(19., true)));
            });
            ui.add_space(6.);
            // 显示实际路径以区分同名实例。确认只能由明确的回收按钮触发。
            ui.add(Label::new(RichText::new(&item.name).font(face(17., true))).truncate()).on_hover_text(&item.name);
            let path = item.path.display().to_string();
            // 优先显示末级目录，即使父路径很长也能直接核对唯一标识。
            ui.add(Label::new(RichText::new(format!("instances/{}", item.id)).color(MUTED)).truncate()).on_hover_text(path);
            ui.add_space(8.);
            ui.add(Label::new("整个实例目录（包括存档、模组和配置）将移到系统回收站。其他实例和共享游戏文件不受影响。").wrap());
            ui.add_space(12.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                accept = button(ui, "trash", "移到回收站", false).clicked();
                cancel = button(ui, "", "取消", false).clicked();
            });
        });
        if cancel || dialog.should_close() {
            self.remove = None;
        } else if accept && let Some(item) = self.remove.take() {
            if !self.can_move_instance(&item) {
                self.warn("实例正在使用，请先关闭游戏、相关设置或等待安装任务完成。");
                return;
            }
            let result = self.lib.remove_instance(&item);
            // 系统回收成功后，即使偏好文件回写失败也不能继续显示已经不存在的目录。
            if self.lib.instance(&item.id).is_none() {
                self.sources.retain(|_, b| !b.targets(&item.id));
                self.instances_changed();
            }
            self.report(result);
        }
    }

    pub(super) fn open_console(&mut self, id: &str) {
        self.log_view = Some(LogView::new(id));
    }

    pub(super) fn show_console(&mut self, ctx: &Context) {
        let Some(mut view) = self.log_view.take() else {
            return;
        };
        let mut open = true;
        // 非模态浮窗允许用户一边查看输出，一边选择或启动另一个实例。
        Window::new("实时日志")
            .id(Id::new("instance-console"))
            .open(&mut open)
            .collapsible(false)
            .default_size(vec2(730., 405.))
            .min_size(vec2(570., 220.))
            .default_pos(ctx.content_rect().center() - vec2(384., 256.))
            .show(ctx, |ui| {
                self.console_body(ui, &mut view);
            });
        if open {
            self.log_view = Some(view);
        }
    }

    fn console_body(&self, ui: &mut Ui, view: &mut LogView) {
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::hover());
        let x = bar.left();
        let y = bar.top();
        let name = self
            .lib
            .instance(&view.id)
            .map_or(view.id.as_str(), Instance::label);
        // 使用与实例库一致的标题和重名编号，避免重复展示目录名。
        let choice = rect(x, y, 166., 38.);
        let menu = btn(ui, choice, "", "", name, Tone::Plain);
        line(
            ui,
            rect(x + 11., y, 123., 38.),
            name,
            14.,
            true,
            TEXT,
            Align::Min,
        );
        glyph(
            ui,
            "down",
            centered(choice.right_center() - vec2(18., 0.), 16.),
            MUTED,
        );
        Popup::menu(&menu).show(|ui| {
            ui.set_max_width(390.);
            ScrollArea::vertical().max_height(245.).show(ui, |ui| {
                for inst in &self.lib.instances {
                    let label = inst.label();
                    if ui.selectable_label(inst.id == view.id, label).clicked() {
                        *view = LogView::new(&inst.id);
                        ui.close();
                    }
                }
            });
        });
        let run = self.runs.get(&view.id);
        let console = self.consoles.get(&view.id);
        let state = run.map_or(
            if console.is_some() {
                "已结束"
            } else {
                "未启动"
            },
            Play::label,
        );
        line(
            ui,
            rect(x + 172., y, 90., 38.),
            state,
            13.,
            false,
            if run.is_some() { MINT } else { MUTED },
            Align::Center,
        );
        let right = bar.right();
        let mut tools = right - 124.;
        if let Some(play) = run.filter(|p| p.can_cancel()) {
            tools -= 42.;
            if btn(
                ui,
                rect(tools, y, 38., 38.),
                "close",
                "",
                "取消启动",
                Tone::Plain,
            )
            .clicked()
            {
                play.cancel();
            }
        }
        let field = search(
            ui,
            rect(x + 268., y, tools - x - 276., 38.),
            "log-query",
            &mut view.filter,
            "筛选日志",
        );
        view.follow |= field.changed();
        let (key, tip) = if view.frozen.is_some() {
            ("play", "继续显示")
        } else {
            ("pause", "暂停显示")
        };
        if btn(
            ui,
            rect(right - 124., y, 38., 38.),
            key,
            "",
            tip,
            Tone::Plain,
        )
        .clicked()
        {
            if view.frozen.take().is_none() {
                view.frozen = console.map(game::Console::lines);
            } else {
                view.follow = true;
            }
        }
        if btn(
            ui,
            rect(right - 38., y, 38., 38.),
            "trash",
            "",
            "清空内存日志",
            Tone::Plain,
        )
        .clicked()
        {
            if let Some(console) = console {
                console.clear();
            }
            view.frozen = None;
            view.follow = true;
        }
        // 快照只克隆共享文本引用，搜索、复制和排版都在释放后台锁之后执行。
        let mut lines = view
            .frozen
            .as_ref()
            .cloned()
            .unwrap_or_else(|| console.map(game::Console::lines).unwrap_or_default());
        let term = view.filter.trim().to_lowercase();
        if !term.is_empty() {
            lines.retain(|(_, _, value)| value.to_lowercase().contains(&term));
        }
        if btn(
            ui,
            rect(right - 81., y, 38., 38.),
            "copy",
            "",
            "复制筛选结果",
            Tone::Plain,
        )
        .clicked()
            && !lines.is_empty()
        {
            ui.ctx().copy_text(
                lines
                    .iter()
                    .map(|(_, _, s)| s.as_ref())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        ui.add_space(4.);
        Frame::new()
            .fill(BG)
            .corner_radius(8)
            .inner_margin(10)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                if lines.is_empty() {
                    let hint = if term.is_empty() {
                        if console.is_some() {
                            "暂无输出"
                        } else {
                            "启动游戏后，输出会显示在这里"
                        }
                    } else {
                        "没有匹配的日志"
                    };
                    ui.centered_and_justified(|ui| ui.colored_label(MUTED, hint));
                    return;
                }
                // 虚拟滚动只绘制可见行，长行水平查看。用户向上滚动时暂停自动跟随。
                ui.spacing_mut().item_spacing.y = 0.;
                // horizontal 默认会采用按钮的最小高度，必须和虚拟列表的行距一致。
                ui.spacing_mut().interact_size.y = 21.;
                let mut scroll = ScrollArea::both()
                    .id_salt(("log", &view.id))
                    .auto_shrink([false, false])
                    .stick_to_bottom(true);
                if std::mem::take(&mut view.follow) {
                    scroll = scroll.vertical_scroll_offset(
                        (lines.len() as f32 * 21. - ui.available_height()).max(0.),
                    );
                }
                scroll.show_rows(ui, 21., lines.len(), |ui, range| {
                    for i in range {
                        let (n, stderr, text) = &lines[i];
                        let color = if *stderr || text.contains("ERROR") || text.contains("FATAL") {
                            ERROR
                        } else if text.contains("WARN") {
                            AMBER
                        } else {
                            TEXT
                        };
                        ui.push_id(n, |ui| {
                            ui.horizontal(|ui| {
                                ui.set_height(21.);
                                ui.add_sized(
                                    [48., 21.],
                                    Label::new(RichText::new(n.to_string()).size(12.).color(MUTED)),
                                );
                                ui.add(
                                    Label::new(RichText::new(text.as_ref()).size(13.).color(color))
                                        .extend()
                                        .selectable(true),
                                );
                            });
                        });
                    }
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn instance_changes_wake_and_redraw_library() -> Result<()> {
        // 只使用本次测试的临时目录和离线角色。用移出目录模拟外部删除，不调用系统回收站。
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let mut lib = Library::open(root.to_owned())?;
        lib.accounts.push(Account::local("Player")?);
        let ctx = Context::default();
        configure(&ctx);
        let mut app = Launcher::new(ctx.clone(), lib, None);
        let (wake, frames) = mpsc::sync_channel(1);
        ctx.set_request_repaint_callback(move |_| {
            let _ = wake.try_send(());
        });

        // 仅在收到重绘请求时才绘制下一帧，验证窗口闲置时也能更新，并检查实际绘制的名称。
        let render = |app: &mut Launcher, count: usize| -> Result<Vec<String>> {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                frames.recv_timeout(deadline.saturating_duration_since(Instant::now()))?;
                let input = RawInput {
                    screen_rect: Some(rect(0., 0., 1040., 720.)),
                    ..Default::default()
                };
                let output = ctx.run(input, |ctx| app.frame(ctx));
                if app.lib.instances.len() == count {
                    return Ok(output
                        .shapes
                        .into_iter()
                        .filter_map(|s| match s.shape {
                            Shape::Text(text) => Some(text.galley.text().to_owned()),
                            _ => None,
                        })
                        .collect());
                }
                ensure!(Instant::now() < deadline, "实例列表未及时更新。");
            }
        };
        let _ = ctx.run(RawInput::default(), |ctx| app.frame(ctx));
        let folder = root.join("instances");
        for (id, name, count) in [("b", "首个实例", 1), ("a", "新增实例", 2)] {
            // 新目录排在原选择前面，仍应保留原实例的选中状态。
            let path = folder.join(id);
            fs::create_dir_all(path.join(".minecraft"))?;
            crate::io::write_json(&path.join("version.json"), &json!({"id":"1.21.1"}))?;
            library::stage_instance(&path, name, "1.21.1")?;
            assert!(render(&mut app, count)?.iter().any(|text| text == name));
            assert_eq!(app.current, "b");
        }

        // 删除当前项要同步撤掉旧弹窗和搜索条件，移走最后一项则恢复空库入口。
        app.filter = "首个".into();
        app.remove = app.lib.instance("b").cloned();
        fs::rename(folder.join("b"), root.join("moved"))?;
        let single = render(&mut app, 1)?;
        assert_eq!(app.current, "a");
        assert!(app.remove.is_none() && app.filter.is_empty());
        assert!(single.iter().any(|text| text == "新增实例"));
        assert!(!single.iter().any(|text| text == "首个实例"));
        fs::rename(folder, root.join("moved-library"))?;
        let empty = render(&mut app, 0)?;
        assert!(app.current.is_empty());
        assert!(empty.iter().any(|text| text == "创建第一个实例"));
        Ok(())
    }
}
