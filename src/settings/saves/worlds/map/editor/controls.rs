//! 选区、材料和落盘操作集中在一个工作区。侧栏独立滚动，地图与底部的提交动作始终留在原位。
use super::*;
use crate::design::{PANEL, SELECTED, SURFACE, face};

// 只有极矮的窗口才需要外层滚动。预留空间由这里统一处理，内层不重复扣除滚动条宽度。
pub(super) fn row(ui: &mut Ui, height: f32) -> Rect {
    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover())
        .0
}

impl Editor {
    /// 根据当前方向的实际操作生成提示和点击行为。磁盘记录只打开预览，不直接执行写入。
    pub(super) fn history_button(
        &mut self,
        ui: &mut Ui,
        cell: Rect,
        map: &mut Panel,
        viewport: Rect,
        redo: bool,
    ) -> bool {
        let step = self.history_step(redo);
        let tip = match (&step, redo) {
            (Some(HistoryStep::Applied(_)), false) => t("撤销上次已应用的编辑", "Undo applied edit"),
            (Some(HistoryStep::Applied(_)), true) => t("重做上次已应用的编辑", "Redo applied edit"),
            (_, false) if self.direct_mode() => t("撤销   Ctrl + Z", "Undo   Ctrl + Z"),
            (_, true) if self.direct_mode() => t("重做   Ctrl + Shift + Z", "Redo   Ctrl + Shift + Z"),
            (_, false) => t("撤销一笔", "Undo stroke"),
            (_, true) => t("重做一笔", "Redo stroke"),
        };
        let icon = if redo { "area-redo" } else { "area-undo" };
        if widgets::tool(ui, cell, icon, tip, Tone::Tab, step.is_some()) {
            match step {
                Some(HistoryStep::Draft) => self.local_step(redo),
                Some(HistoryStep::Applied(plan)) => self.open_history(ui.ctx(), map, viewport, plan),
                None => return false,
            }
            ui.ctx().request_repaint();
            return true;
        }
        false
    }

    pub(in crate::settings) fn show(
        &mut self,
        ui: &mut Ui,
        map: &mut Panel,
        item: &Instance,
        dir: &Path,
        identity: DirectoryId,
        busy: bool,
        edits: &mut Edits,
    ) -> Result<()> {
        let body = ui.available_rect_before_wrap();
        let gap = if body.width() < 740. { 9. } else { 16. };
        let width = (body.width() * 0.305)
            .clamp(246., 338.)
            .min((body.width() - 178.).max(110.));
        let side = body.with_min_x(body.right() - width);
        let terrain = body.with_max_x(side.left() - gap);
        self.frame_blueprint(map, terrain);
        let mut viewport = widgets::pane(ui, terrain, "world-viewport");
        // 读盘期间固定选区和落点，只在底部进度栏保留取消入口。
        if self.blueprint_job().is_some() {
            viewport.disable();
        }
        map.show(&mut viewport, item, dir, identity, Some(self))?;

        // 写入期间只允许操作进度栏。即使主导航因窗口尺寸变化而重排，也不会有第二个提交入口。
        let mut panel = widgets::pane(ui, side, "material-controls");
        let reserved = if self.preview.as_ref().is_some_and(|p| p.plan.protected > 0) {
            96.
        } else if self.preview.is_some() || self.writing() {
            76.
        } else {
            49.
        };
        let footer = side.with_min_y(side.bottom() - reserved);
        let tools = side.with_max_y(footer.top() - 4.);
        let mut pane = widgets::pane(&mut panel, tools, "edit-side");
        if self.writing() || self.blueprint_job().is_some() {
            pane.disable();
        }
        ScrollArea::vertical()
            .id_salt(("world-controls-scroll", self.blueprint_scroll()))
            .auto_shrink([false, false])
            .show(&mut pane, |ui| {
                let compact = tools.height() < 369.;
                let width = tools.width() - if tools.height() < 245. || self.blueprints.is_some() { 10. } else { 0. };
                ui.set_width(width.max(1.));
                ui.spacing_mut().item_spacing.y = 0.;
                if self.history_preview()
                    && let Some(preview) = self.preview.as_mut()
                {
                    preview.history(ui, tools, &mut self.layer);
                    return;
                }
                if self.blueprints.is_some() {
                    if let Err(error) = self.blueprint_controls(ui, tools, map, terrain) {
                        self.fail(error);
                    }
                    return;
                }
                // 两种投影都在同一位置提供蓝图入口，窄窗只占一个 SVG 图标的宽度。
                let mut tabs = row(ui, 34.);
                if self.preview.is_none() {
                    let wide = tabs.width() >= if self.direct_mode() { 302. } else { 226. };
                    let label = if wide { t("蓝图", "Blueprints") } else { "" };
                    let width = if !wide { 32. } else if crate::locale::english() { 102. } else { 72. };
                    let entry = tabs.with_max_x(tabs.left() + width);
                    if btn(
                        ui,
                        entry,
                        "copy",
                        label,
                        t("建筑蓝图 · 收录选区或从蓝图库放置", "Blueprints · Capture or place a build"),
                        Tone::Tool,
                    ).clicked() {
                        self.open_blueprints(ui.ctx());
                        return;
                    }
                    tabs = tabs.with_min_x(entry.right() + 5.);
                }
                // 三维视口左侧工具决定单格或框选。只有在框选时显示填充和替换，避免同一模式有两个入口。
                if self.direct_mode() {
                    self.direct_bar(ui, tabs, map, terrain);
                } else {
                    // 只用历史是否存在决定整组占位。两侧各自选取操作，连续点击时撤销和重做不交换位置。
                    let draft = &self.space.draft;
                    let room = if self.preview.is_none()
                        && (self.history.is_some() || draft.can_undo() || draft.can_redo())
                    {
                        for (redo, offset) in [(false, 47.), (true, 15.)] {
                            let cell = centered(tabs.right_center() - vec2(offset, 0.), 29.);
                            if self.history_button(ui, cell, map, terrain, redo) {
                                return;
                            }
                        }
                        tabs.with_max_x(tabs.right() - 67.)
                    } else {
                        tabs
                    };
                    let tabs =
                        Rect::from_center_size(room.center(), vec2(room.width().min(194.), 34.));
                    let modes = [
                        ("area-fill", t("填充", "Fill")),
                        ("area-swap", t("替换", "Replace")),
                    ];
                    if let Some(index) =
                        widgets::tab_strip(ui, tabs, &modes, usize::from(self.replace))
                        && self.replace != (index == 1)
                    {
                        self.invalidate();
                        self.replace = index == 1;
                        self.sample = None;
                        self.tool = Tool::Select;
                        self.stop_sampling3d();
                        self.focus_field(if self.replace && self.source.is_empty() {
                            Field::Source
                        } else {
                            Field::Target
                        });
                    }
                }
                // 与地图顶边对齐。当前方块和吸管共享一张卡片，材料网格直接跟随聚焦的来源或目标。
                ui.add_space(5.);
                let cards = row(
                    ui,
                    if tools.height() > 510. {
                        79.
                    } else if compact {
                        62.
                    } else {
                        66.
                    },
                );
                self.cards(ui, cards);
                ui.add_space(if compact { 6. } else { 10. });
                // 选区和两行坐标始终在材料库下方可见。矮窗压缩名称行和网格，保留输入空间。
                let selection_height = if compact { 91. } else { 130. };
                let remaining = tools.bottom() - ui.next_widget_position().y;
                let minimum = if self.preview.is_some() { 34. } else { 85. };
                let grid = row(ui, (remaining - selection_height - 10.).max(minimum));
                if let Some(preview) = self.preview.as_mut() {
                    // 回看原图或单个高度只改变显示，不能改变已经核对过的改动。
                    preview.review(ui, grid, &mut self.layer);
                } else {
                    let current = match self.field {
                        Field::Source => self.source.as_str(),
                        Field::Target => self.target.as_str(),
                    };
                    if let Some(id) = self.picker.show(ui, grid, current, self.space.flat) {
                        self.choose(self.field, id);
                    }
                }
                ui.add_space(8.);
                let section = row(ui, selection_height);
                if self.direct_mode() {
                    self.direct_info(ui, section);
                } else {
                    self.selection(ui, section);
                }
            });
        self.footer(&mut panel, footer, map, edits, busy);
        self.message(ui, terrain.with_min_y(terrain.top() + 39.));
        Ok(())
    }

    pub(super) fn focus_field(&mut self, field: Field) {
        if self.field != field {
            self.field = field;
            self.picker = materials::Picker::default();
        }
    }

    fn cards(&mut self, ui: &mut Ui, row: Rect) {
        if !self.replace || self.direct_mode() {
            self.material(ui, row, Field::Target);
            return;
        }
        // 选择来源及目标时沿用同一材料网格。只有两侧都能放置时才允许交换。
        let gap = if row.width() >= 275. { 17. } else { 5. };
        self.material(ui, row.with_max_x(row.center().x - gap), Field::Source);
        self.material(ui, row.with_min_x(row.center().x + gap), Field::Target);
        if gap > 10. {
            let valid = materials::allowed(&self.source) && materials::allowed(&self.target);
            if widgets::tool(
                ui,
                centered(row.center(), 30.),
                "area-swap",
                t("交换方块", "Swap blocks"),
                Tone::Tab,
                valid,
            ) {
                self.invalidate();
                self.sample = None;
                self.tool = Tool::Select;
                std::mem::swap(&mut self.source, &mut self.target);
            }
        }
    }

    /// 长模组名只压缩文字本身，吸管始终占据独立命中范围。完整注册名留在悬停提示中。
    fn material(&mut self, ui: &mut Ui, area: Rect, field: Field) {
        let source = field == Field::Source;
        let id = if source {
            self.source.as_str()
        } else {
            self.target.as_str()
        };
        let label = if source {
            t("原方块", "From")
        } else {
            t("目标方块", "To")
        };
        let name = if id.is_empty() {
            t("选择方块", "Choose")
        } else if crate::locale::english() {
            id.strip_prefix("minecraft:").unwrap_or(id)
        } else {
            materials::name(id)
        };
        let active = self.field == field;
        let sampling = if self.three_d() {
            self.sampling3d() && self.field == field
        } else {
            self.tool == Tool::Sample(field)
        };
        let mut pane = widgets::pane(ui, area, field);
        let ui = &mut pane;
        let wide = area.width() >= 190.;
        let pick = centered(
            if wide {
                area.right_center() - vec2(23., 0.)
            } else {
                area.right_top() + vec2(-17., 17.)
            },
            30.,
        );
        // 单格模式的吸管归左侧工具栏，替换模式保留两张材质卡各自的取样位置。
        let standalone = self.direct_mode();
        let pick = if standalone {
            centered(area.right_center(), 0.)
        } else {
            pick
        };
        let surface = if wide {
            area.with_max_x(pick.left() - 3.)
        } else {
            area.with_min_y(pick.bottom())
        };
        let tip = if id.is_empty() {
            label.to_string()
        } else {
            format!("{name}\n{id}")
        };
        let action = hit(ui, surface, "material-card", &tip);
        let painter = ui.painter();
        let fill = if active {
            SELECTED
        } else if action.hovered() {
            HOVER
        } else {
            PANEL
        };
        let border = if sampling {
            AMBER
        } else if active {
            MINT
        } else {
            DIVIDER
        };
        painter.rect(
            area.shrink(0.7),
            CORNER_RADIUS,
            fill,
            Stroke::new(if active { 1.4_f32 } else { 1. }, border),
            StrokeKind::Inside,
        );

        let size = if wide {
            (area.height() - 16.).min(56.)
        } else {
            (area.height() - 33.).min(38.)
        };
        let block = if wide {
            centered(area.left_center() + vec2(size * 0.5 + 11., 0.), size)
        } else {
            centered(
                area.left_bottom() + vec2(size * 0.5 + 7., -size * 0.5 - 6.),
                size,
            )
        };
        if id.is_empty() {
            glyph(
                ui,
                "cube",
                block.shrink(size * 0.1),
                if active { MINT } else { MUTED },
            );
        } else {
            materials::cube(ui, block, id);
        }
        let title = if wide {
            rect(
                block.right() + 11.,
                area.center().y - 23.,
                pick.left() - block.right() - 14.,
                20.,
            )
        } else {
            rect(
                area.left() + 11.,
                area.top() + 4.,
                pick.left() - area.left() - 11.,
                24.,
            )
        };
        line(
            ui,
            title,
            label,
            12.,
            false,
            if active { MINT } else { MUTED },
            Align::Min,
        );
        let value = if wide {
            title.translate(vec2(0., 23.)).expand2(vec2(0., 2.))
        } else {
            rect(
                block.right() + 4.,
                block.top(),
                area.right() - block.right() - 10.,
                block.height(),
            )
        };
        line(
            ui,
            value,
            name,
            if wide { 16. } else { 13. },
            true,
            TEXT,
            Align::Min,
        );
        if action.clicked() {
            // 在确认页点击任一材料直接回到相应的选材状态，绝不让已过期的预览继续提交。
            if self.preview.is_some() {
                self.invalidate();
            }
            self.sample = None;
            self.tool = Tool::Select;
            self.focus_field(field);
            self.stop_sampling3d();
        }
        if standalone {
            return;
        }
        let tip = if source {
            t("从地图取原方块", "Sample source")
        } else {
            t("从地图取目标方块", "Sample target")
        };
        if widgets::tool(
            ui,
            pick,
            "area-pick",
            tip,
            if sampling { Tone::Active } else { Tone::Tab },
            true,
        ) {
            self.focus_field(field);
            self.sample = None;
            if self.three_d() {
                self.toggle_sampling3d(!sampling);
                return;
            }
            self.tool = if sampling {
                Tool::Select
            } else {
                Tool::Sample(field)
            };
        }
    }

    pub(super) fn selection(&mut self, ui: &mut Ui, area: Rect) {
        // 尚未框选时给出手势引导，不用假坐标占据输入框，也不预设会写入的范围。
        let painter = ui.painter();
        let compact = area.height() < 114.;
        painter.rect_filled(area, CORNER_RADIUS, PANEL);
        let Some(mut points) = self.corners else {
            let band = area.shrink2(vec2(10., 6.));
            glyph(
                ui,
                "area-select",
                centered(
                    band.center_top() + vec2(0., if compact { 15. } else { 25. }),
                    if compact { 23. } else { 34. },
                ),
                MINT,
            );
            line(
                ui,
                rect(
                    band.left(),
                    band.top() + if compact { 28. } else { 49. },
                    band.width(),
                    25.,
                ),
                if self.three_d() {
                    t("在方块表面拖出选区", "Drag across blocks")
                } else {
                    t("在地图上拖出选区", "Drag to select blocks")
                },
                15.,
                true,
                TEXT,
                Align::Center,
            );
            line(
                ui,
                rect(
                    band.left(),
                    band.top() + if compact { 52. } else { 78. },
                    band.width(),
                    23.,
                ),
                if self.three_d() {
                    t(
                        "Shift 单击另一角   ·   W 返回单选",
                        "Shift-click corner  ·  W to select",
                    )
                } else {
                    t(
                        "右键平移   ·   滚轮缩放",
                        "Right-drag to pan · Scroll to zoom",
                    )
                },
                12.,
                false,
                MUTED,
                Align::Center,
            );
            return;
        };
        let bounds = Selection::between(points[0], points[1]);
        let top = area.shrink2(vec2(9., 4.)).with_max_y(area.top() + 36.);
        let clear = if compact {
            centered(area.left_top() + vec2(16., 13.), 22.)
        } else {
            centered(top.right_center() - vec2(11., 0.), 27.)
        };
        if !compact {
            let volume = bounds.volume();
            let limit = bounds.chunks().err();
            let title = if crate::locale::english() {
                format!("{volume} blocks")
            } else {
                format!("选区   {volume} 格")
            };
            line(
                ui,
                top.with_max_x(clear.left() - 4.),
                &title,
                14.,
                true,
                if limit.is_some() { AMBER } else { TEXT },
                Align::Min,
            );
            if let Some(error) = limit {
                ui.interact(
                    top.with_max_x(clear.left()),
                    ui.id().with("bounds"),
                    Sense::hover(),
                )
                .on_hover_text(error.to_string());
            }
        }
        if widgets::tool(
            ui,
            clear,
            "close",
            t("取消选区", "Clear selection"),
            Tone::Tab,
            true,
        ) {
            self.corners = None;
            self.invalidate();
            return;
        }

        // 紧凑的两行坐标与地图上的四个水平手柄共用一份数据。拖动数字微调，点击直接键入。
        let left = area.left() + 28.;
        let gap = 4.;
        let width = (area.right() - left - 8. - gap * 2.) / 3.;
        for (axis, label) in ["X", "Y", "Z"].into_iter().enumerate() {
            let x = left + (width + gap) * axis as f32;
            line(
                ui,
                rect(x, area.top() + if compact { 2. } else { 31. }, width, 22.),
                label,
                12.,
                true,
                if axis == 1 { MINT } else { MUTED },
                Align::Center,
            );
        }
        let mut changed = false;
        for (i, point) in points.iter_mut().enumerate() {
            let y = area.top()
                + if compact {
                    24. + i as f32 * 32.
                } else {
                    55. + i as f32 * 35.
                };
            line(
                ui,
                rect(area.left() + 3., y, 25., 30.),
                if i == 0 { "A" } else { "B" },
                13.,
                true,
                MUTED,
                Align::Center,
            );
            for (axis, value) in point.iter_mut().enumerate() {
                let pos = rect(
                    left + (width + gap) * axis as f32,
                    y,
                    width,
                    if compact { 28. } else { 30. },
                );
                let mut cell = widgets::pane(ui, pos, ("corner", i, axis));
                cell.spacing_mut().interact_size = pos.size();
                cell.spacing_mut().button_padding = vec2(1., 3.);
                cell.style_mut().override_font_id =
                    Some(face(if width < 80. { 12. } else { 13. }, false));
                let range = if axis == 1 {
                    -2048..=2047
                } else {
                    -30_000_000..=29_999_999
                };
                let info = format!(
                    "{} · {}  {}",
                    if i == 0 { "A" } else { "B" },
                    ["X", "Y", "Z"][axis],
                    value
                );
                let result = cell
                    .add_sized(pos.size(), DragValue::new(value).speed(0.25).range(range))
                    .on_hover_text(info);
                changed |= result.changed();
            }
        }
        if changed {
            self.corners = Some(points);
            self.invalidate();
        }
    }

    fn footer(&mut self, ui: &mut Ui, area: Rect, map: &mut Panel, edits: &mut Edits, busy: bool) {
        // 计算可取消。写入进入原子替换后禁用取消，等待所有区域发布或完成回退。
        let action = area.with_min_y(area.bottom() - 42.);
        let active = if self.writing() {
            edits.job()
        } else {
            self.calculating
                .as_ref()
                .map(|task| &task.job)
                .or_else(|| self.sample.as_ref().map(|task| &task.job))
                .or_else(|| self.blueprint_job())
        };
        if let Some(job) = active {
            let state = job.snapshot();
            let cancel = centered(action.right_center() - vec2(17., 0.), 32.);
            let can = job.can_cancel() && !job.cancelled();
            let bar = action.with_max_x(cancel.left() - 8.);
            let label = if job.cancelled() {
                t("正在取消", "Cancelling")
            } else {
                state.phase.as_str()
            };
            line(
                ui,
                bar.with_max_y(bar.bottom() - 13.),
                label,
                13.,
                true,
                TEXT,
                Align::Min,
            );
            let ratio = (state.total > 0).then(|| state.done as f32 / state.total as f32);
            widgets::progress(
                ui,
                "world-edit",
                bar.with_min_y(bar.bottom() - 9.)
                    .with_max_y(bar.bottom() - 4.),
                ratio,
            );
            if widgets::tool(ui, cancel, "close", t("取消操作", "Cancel"), Tone::Tab, can) {
                job.cancel();
            }
            return;
        }

        if let Some(preview) = &self.preview {
            let plan = &preview.plan;
            let head = area.with_max_y(area.top() + 26.);
            let title = if plan.changed == 0 {
                t("没有匹配的改动", "No changes").to_owned()
            } else if plan.request.is_some() && !crate::locale::english() {
                format!("合计 {} 格    ·    {} 个区块", plan.changed, plan.chunks)
            } else if crate::locale::english() {
                format!("{} blocks  ·  {} chunks", plan.changed, plan.chunks)
            } else {
                format!("将改动 {} 格    ·    {} 个区块", plan.changed, plan.chunks)
            };
            line(
                ui,
                head,
                &title,
                14.,
                true,
                if plan.changed == 0 { MUTED } else { MINT },
                Align::Min,
            );
            if plan.protected > 0 {
                let protected = if crate::locale::english() {
                    format!("Skipped {} protected blocks", plan.protected)
                } else {
                    format!("跳过 {} 个受保护的方块", plan.protected)
                };
                let badge = rect(head.left(), head.bottom(), head.width(), 21.);
                glyph(
                    ui,
                    "shield",
                    centered(badge.left_center() + vec2(9., 0.), 16.),
                    AMBER,
                );
                line(
                    ui,
                    badge.with_min_x(badge.left() + 22.),
                    &protected,
                    12.,
                    false,
                    AMBER,
                    Align::Min,
                );
                ui.interact(badge, ui.id().with("protected-blocks"), Sense::hover())
                    .on_hover_text(t(
                        "橙色列含有方块实体或待执行的方块、流体更新。",
                        "Orange columns contain block entities or scheduled updates.",
                    ));
            }
            let return_ = action.with_max_x(action.left() + 40.);
            if widgets::tool(
                ui,
                return_,
                "back",
                t("返回编辑", "Back to editing"),
                Tone::Plain,
                true,
            ) {
                self.invalidate();
                return;
            }
            let apply = action.with_min_x(return_.right() + 7.);
            let mut button = widgets::pane(ui, apply, "apply-changes");
            let visible = self.blueprint_view_ready();
            if plan.changed == 0 || busy || edits.job().is_some() || !visible {
                button.disable();
            }
            if btn(
                &button,
                apply,
                "shield",
                match plan.action {
                    Action::Change if !visible => t("等待三维地形", "Waiting for terrain"),
                    Action::Change => t("备份并应用", "Back up & apply"),
                    Action::Undo => t("备份并撤销", "Back up & undo"),
                    Action::Redo => t("备份并重做", "Back up & redo"),
                },
                t(
                    "创建世界时间线备份后，写入这次预览的方块",
                    "Create a timeline backup, then apply this preview",
                ),
                Tone::Primary,
            )
            .clicked()
                && let Err(error) = self.commit(ui.ctx(), map, edits)
            {
                self.fail(error);
            }
            return;
        }
        if self.blueprints.is_some() {
            if let Err(error) = self.blueprint_footer(ui, action, map, busy || edits.job().is_some()) {
                self.fail(error);
            }
            return;
        }
        if self.direct_mode() {
            self.direct_footer(ui, action, map, edits, busy);
            return;
        }
        let mut button = widgets::pane(ui, action, "preview-changes");
        let limit = self
            .bounds()
            .and_then(|b| b.chunks().err())
            .map(|e| e.to_string());
        let conflict = self.replace && !self.source.is_empty() && self.source == self.target;
        let tip = if busy || edits.job().is_some() {
            t(
                "请等待游戏或实例任务结束",
                "Wait for the game or task to finish",
            )
        } else if conflict {
            t("原方块与目标方块相同", "Source and target are the same")
        } else if let Some(reason) = &limit {
            reason.as_str()
        } else if self.brush().is_none() {
            t("请先框选范围并选择方块", "Select an area and choose blocks")
        } else if self.pending_blocks() {
            t(
                "在已拆放的方块上计算本次选区，预览全部结果",
                "Apply this selection over the draft and review the combined changes",
            )
        } else {
            t(
                "只计算实际改动，不写入世界",
                "Review changes without writing the world",
            )
        };
        if self.brush().is_none()
            || map.marks.is_none()
            || busy
            || edits.job().is_some()
            || limit.is_some()
        {
            button.disable();
        }
        let text = if busy {
            t("实例使用中", "Instance busy")
        } else if limit.is_some() {
            t("请缩小选区", "Reduce selection")
        } else if conflict {
            t("方块相同", "Same blocks")
        } else if self.pending_blocks() {
            t("预览全部改动", "Review all edits")
        } else {
            t("预览改动", "Preview changes")
        };
        if btn(
            &button,
            action,
            "inspect",
            text,
            tip,
            if button.is_enabled() {
                Tone::Primary
            } else {
                Tone::Plain
            },
        )
        .on_disabled_hover_text(tip)
        .clicked()
            && let Err(error) = self.calculate(ui.ctx(), map)
        {
            self.fail(error);
        }
    }

    fn message(&mut self, ui: &mut Ui, area: Rect) {
        // 重要错误直接放在地图内。长路径可悬停查看，关闭错误不会丢弃用户的坐标和材料。
        if let Some(reason) = self.error.as_deref() {
            let width = (area.width() - 24.).clamp(100., 520.);
            let label = ui
                .painter()
                .layout(reason.to_owned(), face(13., false), TEXT, width - 57.);
            let height = (label.size().y + 21.).clamp(42., (area.height() - 28.).max(42.));
            let bubble = Rect::from_center_size(
                area.center_top() + vec2(0., height * 0.5 + 11.),
                vec2(width, height),
            );
            ui.painter().rect(
                bubble,
                CORNER_RADIUS,
                SURFACE,
                Stroke::new(1_f32, AMBER),
                StrokeKind::Inside,
            );
            let content = bubble
                .shrink2(vec2(12., 9.))
                .with_max_x(bubble.right() - 40.);
            ui.painter()
                .with_clip_rect(content)
                .galley(content.min, label, TEXT);
            ui.interact(content, ui.id().with("editor-error"), Sense::hover())
                .on_hover_text(reason);
            if widgets::tool(
                ui,
                centered(bubble.right_top() + vec2(-20., 21.), 29.),
                "close",
                tr("关闭"),
                Tone::Tab,
                true,
            ) {
                self.error = None;
            }
        } else if let Some((_, count)) = self.applied {
            let bubble = Rect::from_center_size(
                area.center_top() + vec2(0., 30.),
                vec2(175_f32.min(area.width() - 15.), 32.),
            );
            let text = if crate::locale::english() {
                format!("{count} blocks changed")
            } else {
                format!("已改动 {count} 格")
            };
            ui.painter().rect_filled(bubble, CORNER_RADIUS, SURFACE);
            line(ui, bubble, &text, 13., true, MINT, Align::Center);
        }
    }
}
