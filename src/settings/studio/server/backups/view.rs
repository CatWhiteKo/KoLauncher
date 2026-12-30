//! 默认仅查询当前登记，明确切换来源后才找回同一入口的旧回执。列表绘制不访问归档。
use super::*;

#[derive(Default)]
pub(in crate::settings::studio::server) struct View {
    loading: Option<Task<History>>,
    loaded: Option<Result<History, String>>,
    removed: bool,
}

impl View {
    pub(in crate::settings::studio::server) fn show(
        &mut self,
        ui: &mut Ui,
        lib: &Library,
        server: &Server,
        valid: bool,
        idle: bool,
        configurable: bool,
    ) -> Result<Option<Action>> {
        if let Some(result) = Task::take(&mut self.loading) {
            self.loaded = Some(result.map_err(|error| format!("{error:#}")));
        }
        let mut action = None;
        let top = widgets::slot(ui, 36.);
        let reload = centered(top.right_center() - vec2(17., 0.), 34.);
        let backup = reload.translate(vec2(-40., 0.));
        let refresh = widgets::tool(
            ui,
            reload,
            "refresh",
            t("重新读取备份", "Refresh backups"),
            Tone::Tab,
            self.loading.is_none(),
        );
        let tip = if idle && valid {
            t(
                "手动导出完整 ZIP（包含配置与玩家数据，未加密）",
                "Export a ZIP including settings and player data, without encryption",
            )
        } else {
            t(
                "请先停服并结束文件操作",
                "Stop the server and finish file operations first",
            )
        };
        if !self.removed && widgets::tool(ui, backup, "download", tip, Tone::Plain, idle && valid) {
            action = Some(Action::Backup);
        }
        // 给风险提示单独保留悬停区，不用长说明挤压窄窗下的策略和历史列表。
        let note = centered(top.left_center() + vec2(14., 0.), 26.);
        glyph(ui, "notice", note.shrink(4.), AMBER);
        ui.interact(note, ui.id().with("backup-privacy"), Sense::hover()).on_hover_text(t(
            "仅正常停服后自动备份。ZIP 保存在本机，含玩家档和配置口令，未加密；不会自动删除旧备份。",
            "Clean stops only. Local ZIPs may contain player data and passwords. They are not encrypted or automatically deleted.",
        ));
        // 复用标题行切换历史来源，窄窗优先保留选择器、刷新和导出入口，不增加列表上方的固定高度。
        let right = if self.removed {
            reload.left()
        } else {
            backup.left()
        };
        let scope = top.with_min_x(note.right() + 7.).with_max_x(right - 6.);
        let mut selector = widgets::pane(ui, scope.shrink2(vec2(0., 2.)), "server-receipt-source");
        if self.loading.is_some() {
            selector.disable();
        }
        let current = t("当前登记的备份", "Current backups");
        let previous = t("找回旧登记的备份", "Find earlier backups");
        let explanation = t(
            "只查找启动入口相同的已移除登记。回档仅创建独立副本，不继承旧自动备份设置。",
            "Find removed registrations with the same entry. Restore a separate copy without inheriting the old backup policy.",
        );
        let before = self.removed;
        selector.spacing_mut().interact_size.y = 32.;
        crate::design::combo("registration")
            .width(scope.width().clamp(1., 210.))
            .truncate()
            .selected_text(if self.removed { previous } else { current })
            .show_ui(&mut selector, |ui| {
                ui.selectable_value(&mut self.removed, false, current);
                ui.selectable_value(&mut self.removed, true, previous)
                    .on_hover_text(explanation);
            })
            .response
            .on_hover_text(explanation);
        if before != self.removed {
            // 切换后立刻撤下旧行和策略，禁止把上一页的点击用于另一批回执。
            self.loaded = None;
        }
        if refresh || (self.loading.is_none() && self.loaded.is_none()) {
            let store = Store::new(lib, server);
            let removed = self.removed;
            self.loaded = None;
            self.loading = Some(Task::start(
                ui.ctx(),
                t("读取备份历史", "Reading backup history"),
                move |job| store.list(removed, job),
            ));
        }
        if let Some(task) = &self.loading {
            working(ui, task);
            return Ok(action);
        }
        let history = match self.loaded.as_mut() {
            Some(Ok(history)) => history,
            Some(Err(message)) => {
                ui.add(Label::new(RichText::new(message.as_str()).color(ERROR)).wrap());
                return Ok(action);
            }
            None => return Ok(action),
        };
        if self.removed {
            // 旧登记页完全没有策略编辑入口。完整条件通过悬停展示，最矮窗口仍能操作历史行。
            clipped(
                ui,
                t(
                    "同一入口 · 仅回档副本，不继承策略",
                    "Same entry · Restore a copy without the old policy",
                ),
            );
        } else if let Ok(policy) = &mut history.policy {
            let mut mode = policy.mode;
            // 直接点选策略并原子保存。每日本机换日只看成功的自动回执，不按服务端显示名合并。
            ui.horizontal_wrapped(|ui| {
                if !configurable {
                    ui.disable();
                }
                ui.label(t("自动备份", "Auto backup"))
                    .on_hover_text(t("仅在正常停服后备份", "Only after a clean server stop"));
                for (choice, title, tip) in [
                    (
                        Schedule::Off,
                        t("关闭", "Off"),
                        t("仅手动备份", "Manual backups only"),
                    ),
                    (
                        Schedule::Each,
                        t("每次", "Every stop"),
                        t("每次正常停服", "After every clean stop"),
                    ),
                    (
                        Schedule::Daily,
                        t("每天首次", "Daily"),
                        t("每天首次正常停服", "First clean stop each local day"),
                    ),
                ] {
                    widgets::choice(ui, &mut mode, choice, title, None).on_hover_text(tip);
                }
            });
            if mode != policy.mode {
                *policy = Store::new(lib, server).set_policy(policy, mode)?;
            }
        } else if let Err(error) = &history.policy {
            ui.colored_label(
                ERROR,
                t("无法读取自动备份策略", "Cannot read backup policy"),
            )
            .on_hover_text(error);
        }
        if self.removed && history.invalid != 0 {
            // 无法核验的旧目录不能归属到当前服，也不回显其他服务端的信息。
            let warning = t(
                "已跳过无法核验的旧登记或回执",
                "Skipped unverifiable registrations or receipts",
            );
            ui.add(Label::new(RichText::new(warning).color(AMBER)).truncate())
                .on_hover_text(warning);
        } else if history.invalid != 0 {
            ui.colored_label(
                AMBER,
                format!("{}: {}", t("无效回执", "Invalid receipts"), history.invalid),
            );
        }
        if history.records.is_empty() {
            let body = ui.available_rect_before_wrap();
            let message = if self.removed {
                t(
                    "此入口没有可找回的旧备份",
                    "No earlier backups for this entry",
                )
            } else {
                t("还没有服务端备份", "No server backups yet")
            };
            line(ui, body, message, 14., false, MUTED, Align::Center);
            return Ok(action);
        }
        // 回执里的登记编号与所属目录已在后台核验；同一入口下多次重新导入的结果各自定位原 ZIP。
        let base = lib.root.join("server-backups");
        ScrollArea::vertical()
            .id_salt(("server-backup-history", self.removed))
            .min_scrolled_height(0.)
            .auto_shrink([false, false])
            .show_rows(ui, 56., history.records.len(), |ui, range| -> Result<()> {
                for index in range {
                    let record = &history.records[index];
                    let row = widgets::slot(ui, 56.);
                    let mut body = widgets::pane(ui, row, (&record.server, &record.token));
                    let ui = &mut body;
                    let path = record.path(&base.join(&record.server));
                    let restore = centered(row.right_center() - vec2(18., 0.), 34.);
                    let open = restore.translate(vec2(-40., 0.));
                    let label = row.with_max_x(open.left() - 5.);
                    let response = ui
                        .interact(label, ui.id().with("receipt"), Sense::hover())
                        .on_hover_text(path.display().to_string());
                    row_highlight(ui, response.id, row, response.hovered(), HOVER);
                    let (symbol, source) = if record.external.is_some() {
                        ("download", t("手动", "Manual"))
                    } else {
                        ("automatic", t("自动", "Automatic"))
                    };
                    glyph(
                        ui,
                        symbol,
                        centered(label.left_center() + vec2(14., 0.), 19.),
                        MINT,
                    );
                    let text = label.with_min_x(label.left() + 34.);
                    let stamp = jiff::Timestamp::from_millisecond(record.created)?
                        .strftime("%Y-%m-%d %H:%M:%S UTC")
                        .to_string();
                    middle_line(
                        ui,
                        text.with_max_y(text.center().y),
                        &stamp,
                        14.,
                        true,
                        TEXT,
                    );
                    let detail =
                        format!("{source}  ·  {}  ·  {}", size(record.bytes), record.entry);
                    middle_line(
                        ui,
                        text.with_min_y(text.center().y),
                        &detail,
                        13.,
                        false,
                        MUTED,
                    );
                    if widgets::tool(
                        ui,
                        open,
                        "folder",
                        t("打开备份目录", "Open backup folder"),
                        Tone::Tab,
                        true,
                    ) {
                        let folder = path.parent().context("找不到备份目录。")?;
                        packs::check_local(folder)?;
                        // 历史可能停留很久，打开目录前与回档使用同样的祖先目录链接检查。
                        let _guards = library::history::guard_backup_destination(folder)?;
                        open::that_detached(folder)?;
                    }
                    let tip = if idle {
                        t(
                            "回档到独立目录，不覆盖原服",
                            "Restore to a new folder without replacing the server",
                        )
                    } else {
                        t(
                            "请先停服并结束文件操作",
                            "Stop the server and finish file operations first",
                        )
                    };
                    if widgets::tool(ui, restore, "reset", tip, Tone::Tab, idle) {
                        action = Some(Action::Restore(Box::new(record.clone())));
                    }
                }
                Ok(())
            })
            .inner?;
        Ok(action)
    }
}
