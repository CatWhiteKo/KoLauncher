//! 顶栏固定玩家和搜索。概览直接筛选明细，窄窗自动换列，矮窗把概览一起放进滚动区。
use super::*;
use crate::design::{PANEL, SELECTED, middle_line, search_field};

#[derive(Clone, Copy)]
pub(super) enum Visible {
    Heading(usize, usize, [usize; 3]),
    Record(usize, usize),
    Criterion(usize, usize, usize),
}

impl Panel {
    pub(super) fn toolbar(&mut self, ui: &mut Ui) -> bool {
        let top = widgets::slot(ui, 36.);
        let players = &self.snapshot.catalog.players;
        let busy = self.task.is_some();
        let refresh = tool(ui, top, 0, "refresh", tr("重新读取玩家与统计"), !busy);
        // 单条文件异常不占据正文。图标提示一次列出目录问题和当前玩家的数据缺口。
        let notices = self
            .snapshot
            .catalog
            .warnings
            .iter()
            .chain(&self.snapshot.report.notes)
            .map(String::as_str)
            .collect::<Vec<_>>();
        let mut right = top.right() - 42.;
        if !notices.is_empty() {
            let mark = centered(pos2(right - 14., top.center().y), 28.);
            glyph(ui, "notice", centered(mark.center(), 18.), AMBER);
            ui.interact(mark, ui.id().with("warnings"), Sense::hover())
                .on_hover_text(notices.join("\n"));
            right -= 34.;
        }

        // 玩家标识长短不一，中部省略以便核对前后缀。最窄时保留头像和下拉图标。
        let width = (right - top.left() - 10.).max(0.);
        let player_width = if width < 280. {
            50.
        } else {
            (width * 0.48).min(390.)
        };
        let picker = top.with_max_x(top.left() + player_width);
        let multiple = players.len() > 1;
        let selected = &mut self.snapshot.selected;
        let tip = if multiple {
            if crate::locale::english() {
                format!("Switch player · {} players\n{selected}", players.len())
            } else {
                format!("切换玩家 · 共 {} 人\n{selected}", players.len())
            }
        } else {
            selected.clone()
        };
        ui.painter().rect_filled(picker, CORNER_RADIUS, PANEL);
        let color = if selected.is_empty() { MUTED } else { MINT };
        glyph(
            ui,
            "user",
            centered(picker.left_center() + vec2(17., 0.), 18.),
            color,
        );
        if player_width > 60. {
            let text = picker
                .with_min_x(picker.left() + 33.)
                .with_max_x(picker.right() - if multiple { 30. } else { 9. });
            middle_line(ui, text, selected, 14., false, TEXT);
        }
        if multiple {
            glyph(
                ui,
                "down",
                centered(picker.right_center() - vec2(14., 0.), 14.),
                MUTED,
            );
            let response = hit(ui, picker, "players", &tip);
            if response.clicked() {
                self.player_query.clear();
            }
            let popup_width = (ui.ctx().content_rect().width() - 52.).clamp(150., 378.);
            // 搜索框与统计正文使用独立焦点，菜单中只渲染可见的玩家，避免大世界每帧排版。
            Popup::menu(&response)
                .width(popup_width)
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_width(popup_width);
                    ui.spacing_mut().item_spacing.y = 2.;
                    let field = widgets::slot(ui, 32.);
                    let changed = search_field(
                        ui,
                        field,
                        "player-filter",
                        &mut self.player_query,
                        tr("搜索玩家标识"),
                        false,
                    )
                    .changed();
                    let query = self.player_query.trim().to_lowercase();
                    let shown: Vec<_> = players
                        .iter()
                        .filter(|key| query.is_empty() || key.to_lowercase().contains(&query))
                        .collect();
                    if shown.is_empty() {
                        ui.colored_label(MUTED, tr("没有匹配的玩家"));
                        return;
                    }
                    let mut list = ScrollArea::vertical()
                        .id_salt("players")
                        .max_height((ui.ctx().content_rect().height() * 0.4).min(288.))
                        .min_scrolled_height(32.);
                    if changed {
                        list = list.vertical_scroll_offset(0.);
                    }
                    list.show_rows(ui, 32., shown.len(), |ui, range| {
                        for i in range {
                            let key = shown[i];
                            let row = widgets::slot(ui, 32.);
                            let r = hit(ui, row, ("player", key), key);
                            if key.as_str() == selected.as_str() {
                                ui.painter().rect_filled(row, CORNER_RADIUS, SELECTED);
                                glyph(
                                    ui,
                                    "check",
                                    centered(row.right_center() - vec2(14., 0.), 15.),
                                    MINT,
                                );
                            } else {
                                row_highlight(ui, r.id, row, r.hovered(), HOVER);
                            }
                            let text = row.with_min_x(row.left() + 8.).with_max_x(row.right() - 28.);
                            middle_line(ui, text, key, 14., false, TEXT);
                            if r.clicked() {
                                selected.clone_from(key);
                                ui.close();
                            }
                        }
                    });
                });
        } else if !tip.is_empty() {
            ui.interact(picker, ui.id().with("player-id"), Sense::hover())
                .on_hover_text(tip);
        }

        // 标准搜索控件自带清空和 Ctrl+F，输入变化时实时刷新同一份快照。
        let field = top.with_min_x(picker.right() + 10.).with_max_x(right);
        if search(ui, field, "stats-query", &mut self.query, tr("搜索统计、进度或 ID")).changed() {
            self.reset = true;
        }
        ui.add_space(8.);
        refresh
    }

    pub(super) fn content(&mut self, ui: &mut Ui) {
        let area = ui.available_rect_before_wrap();
        // 目录错误允许原位重试。没有玩家与某位玩家没有可用条目分别展示。
        if self.task.is_some() {
            widgets::progress(
                ui,
                "stats-loading",
                Rect::from_center_size(area.center(), vec2(area.width().min(180.), 4.)),
                None,
            );
            return;
        }
        if let Some(err) = &self.error {
            line(ui, area, err, 14., false, ERROR, Align::Center);
            ui.interact(area, ui.id().with("stats-error"), Sense::hover())
                .on_hover_text(err);
            return;
        }
        if self.snapshot.catalog.players.is_empty() {
            let message = if self.snapshot.catalog.warnings.is_empty() {
                tr("没有找到玩家统计或进度文件")
            } else {
                tr("没有可读取的玩家记录")
            };
            empty(ui, area, "user", message);
            return;
        }

        // 宽窗六列、窄窗三列、极窄窗两列。给明细保留足够高度，否则共用同一个滚动条。
        let columns = if area.width() >= 762. {
            6
        } else if area.width() >= 390. {
            3
        } else {
            2
        };
        let height = (6 / columns) as f32 * 68.;
        let pinned = area.height() >= height + 150.;
        if pinned {
            self.summary(ui, columns);
        }
        let mut scroll = ScrollArea::vertical()
            .id_salt("stats-breakdown")
            .auto_shrink([false, false])
            .min_scrolled_height(1.);
        if self.reset {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        // 视口坐标包含随滚动的概览高度。只绘制相交行，将几万条数据的布局开销限制在一屏。
        scroll.show_viewport(ui, |ui, viewport| {
            if !pinned {
                self.summary(ui, columns);
            }
            if self.reset {
                self.rebuild();
                self.reset = false;
            }
            const STEP: f32 = 39.;
            if self.rows.is_empty() {
                let message = if !self.query.trim().is_empty() {
                    tr("没有匹配的记录")
                } else if self.section.is_some() {
                    tr("该分类没有可用记录")
                } else {
                    tr("该玩家没有可用记录")
                };
                let free = (viewport.height() - if pinned { 0. } else { height }).max(74.);
                let row = widgets::slot(ui, free);
                empty(ui, row, "search", message);
                return;
            }
            let offset = if pinned { 0. } else { height };
            let first = ((viewport.top() - offset) / STEP).floor().max(0.) as usize;
            let end = (((viewport.bottom() - offset) / STEP).ceil() as usize + 1).min(self.rows.len());
            let body = widgets::slot(ui, STEP * self.rows.len() as f32);
            let mut toggle = None;
            for index in first..end {
                let row = rect(body.left(), body.top() + index as f32 * STEP, body.width(), STEP);
                let groups = &self.snapshot.report.groups;
                match self.rows[index] {
                    Visible::Heading(g, count, states) => heading(ui, row, g, &groups[g], count, states),
                    Visible::Record(g, r) => {
                        let open = self.expanded.contains(&(g, r));
                        if record(ui, row, &groups[g], g, r, open) {
                            toggle = Some((g, r));
                        }
                    }
                    Visible::Criterion(g, r, c) => {
                        let (name, time) = &groups[g].rows[r].criteria[c];
                        // 完整条件和时区保留在提示里，窄窗对日期和条件名分别裁切。
                        let right = (row.width() * 0.55).min(206.);
                        let split = row.right() - right;
                        line(
                            ui,
                            row.with_min_x(row.left() + 30.).with_max_x(split - 8.),
                            name,
                            13.,
                            false,
                            MUTED,
                            Align::Min,
                        );
                        line(
                            ui,
                            row.with_min_x(split).with_max_x(row.right() - 8.),
                            time,
                            13.,
                            false,
                            MUTED,
                            Align::Max,
                        );
                        ui.interact(row, ui.id().with(("criterion", g, r, c)), Sense::hover())
                            .on_hover_text(format!("{name}\n{time}"));
                    }
                }
            }
            // 展开和收起只在本行后插入条件，保持用户的当前滚动位置。
            if let Some(key) = toggle {
                if !self.expanded.insert(key) {
                    self.expanded.remove(&key);
                }
                self.rebuild();
                ui.ctx().request_repaint();
            }
        });
    }

    fn summary(&mut self, ui: &mut Ui, columns: usize) {
        for chunk in Section::ALL.chunks(columns) {
            let strip = widgets::slot(ui, 68.);
            let width = (strip.width() + 6.) / columns as f32;
            for (i, &section) in chunk.iter().enumerate() {
                let tile = rect(strip.left() + i as f32 * width, strip.top(), width - 6., 62.);
                let (icon, label, hint) = section.caption();
                let active = self.section == Some(section);
                // 是否缺失取决于原始统计状态，不把翻译后的文字拿来判断业务状态。
                let metric = self.snapshot.report.metrics[section as usize].as_deref();
                let value = metric.unwrap_or(tr("未知"));
                let action = if active {
                    tr("再次点击查看全部")
                } else {
                    tr("点击筛选明细")
                };
                let tip = format!("{hint}\n{label}  {value}\n{action}");
                let button = hit(ui, tile, ("metric", section as usize), &tip);
                let fill = if active {
                    SELECTED
                } else if button.hovered() {
                    HOVER
                } else {
                    PANEL
                };
                ui.painter().rect_filled(tile, CORNER_RADIUS, fill);
                let center = tile.center().x;
                let top = tile.top();
                // 图标与标签按整体居中，数值单独占一行。精确原值可在明细悬浮核对。
                let label_width = ui.painter()
                    .layout_no_wrap(label.to_owned(), crate::design::face(12., false), MUTED)
                    .size().x.ceil().min((tile.width() - 32.).max(1.));
                let start = center - (label_width + 20.) / 2.;
                glyph(ui, icon, centered(pos2(start + 7.5, top + 17.), 15.), MINT);
                line(
                    ui,
                    rect(start + 20., top + 5., label_width, 24.),
                    label,
                    12.,
                    false,
                    MUTED,
                    Align::Center,
                );
                line(
                    ui,
                    tile.shrink2(vec2(5., 0.))
                        .with_min_y(top + 25.)
                        .with_max_y(top + 57.),
                    value,
                    18.,
                    true,
                    if metric.is_none() { MUTED } else { TEXT },
                    Align::Center,
                );
                if active || button.has_focus() {
                    ui.painter().rect_stroke(
                        tile,
                        CORNER_RADIUS,
                        Stroke::new(1_f32, MINT),
                        StrokeKind::Inside,
                    );
                }
                if button.clicked() {
                    self.section = (!active).then_some(section);
                    self.reset = true;
                }
            }
        }
    }

    fn rebuild(&mut self) {
        self.rows.clear();
        let query = self.query.trim().to_lowercase();
        let terms = query.split_whitespace().collect::<Vec<_>>();
        for (g, group) in self.snapshot.report.groups.iter().enumerate() {
            if self.section.is_some_and(|s| s != group.section) {
                continue;
            }
            let start = self.rows.len();
            let mut count = 0;
            let mut states = [0; 3];
            for (r, row) in group.rows.iter().enumerate() {
                if !terms.iter().all(|term| row.search.contains(*term)) {
                    continue;
                }
                // 命中首条时才为分组标题占位，计数不包含展开的条件行。
                if count == 0 {
                    self.rows.push(Visible::Heading(g, 0, states));
                }
                // 仅统计当前命中的进度，状态缺失的记录单独保留，避免与未完成混淆。
                if group.section == Section::Progress {
                    let status = match row.done {
                        Some(true) => 0,
                        Some(false) => 1,
                        None => 2,
                    };
                    states[status] += 1;
                }
                count += 1;
                self.rows.push(Visible::Record(g, r));
                if self.expanded.contains(&(g, r)) {
                    self.rows
                        .extend((0..row.criteria.len()).map(|c| Visible::Criterion(g, r, c)));
                }
            }
            if count > 0 {
                self.rows[start] = Visible::Heading(g, count, states);
            }
        }
    }
}

fn heading(ui: &Ui, row: Rect, index: usize, group: &Group, count: usize, states: [usize; 3]) {
    // 组标题只统计当前可见条目，绝不用已落盘进度数推测游戏中的进度总数。
    let label = format!("{}   ·   {count}", group.title);
    let mut text = row.with_min_x(row.left() + 6.);
    if group.section == Section::Progress {
        // 分段条只描述当前筛选到的存档记录，悬浮给出三个精确数量，不显示游戏完成百分比。
        let span = (row.width() * 0.38).min(210.);
        let track = rect(row.right() - span - 8., row.center().y - 3., span, 6.);
        let mut x = track.left();
        for (n, color) in states.into_iter().zip([MINT, MUTED, AMBER]) {
            if n > 0 {
                let width = span * n as f32 / count as f32;
                ui.painter()
                    .rect_filled(rect(x, track.top(), width, 6.), 1., color);
                x += width;
            }
        }
        text.max.x = track.left() - 12.;
        ui.interact(row, ui.id().with(("progress-count", index)), Sense::hover())
            .on_hover_text(format!(
                "{} · {}\n{} {}    {} {}    {} {}",
                group.title, tr("当前记录"), tr("已完成"), states[0],
                tr("未完成"), states[1], tr("未知"), states[2]
            ));
        line(ui, text, &label, 15., true, MINT, Align::Min);
        return;
    }
    let used = line(ui, text, &label, 15., true, MINT, Align::Min);
    let start = row.left() + used + 20.;
    if start < row.right() - 8. {
        ui.painter()
            .hline(start..=row.right() - 8., row.center().y, Stroke::new(1_f32, DIVIDER));
    }
}

fn record(ui: &Ui, area: Rect, group: &Group, g: usize, r: usize, open: bool) -> bool {
    let row = &group.rows[r];
    let width = area.width();
    let key = ("stat", g, r);
    let response = if row.criteria.is_empty() {
        ui.interact(area, ui.id().with(key), Sense::hover())
            .on_hover_text(&row.tip)
    } else {
        let action = if open { tr("收起条件") } else { tr("查看条件") };
        hit(
            ui,
            area,
            key,
            &format!("{}\n{action} · {}{}", row.tip, row.criteria.len(),
                if crate::locale::english() { "" } else { " 项" }),
        )
    };
    row_highlight(ui, response.id, area, response.hovered(), HOVER);
    let right = area.right() - 9.;
    let mut left = area.left() + 9.;
    let split = right - (width * 0.4).min(144.);
    let mut limit = split - 10.;
    let mut color = TEXT;
    if let Some(n) = row.number {
        // 只在同类别同单位内比较。鼠标悬浮可读原值，小窗口把横条挪到文字下方。
        let narrow = width < 394.;
        let track = if narrow {
            rect(left, area.bottom() - 4., right - left, 3.)
        } else {
            let span = width * 0.29;
            limit -= span + 10.;
            rect(limit + 10., area.center().y - 3., span, 6.)
        };
        ui.painter().rect_filled(track, CORNER_RADIUS, DIVIDER);
        if n > 0 && group.peak > 0 {
            let length = (track.width() * (n as f64 / group.peak as f64) as f32).max(1.);
            ui.painter()
                .rect_filled(track.with_max_x(track.left() + length), CORNER_RADIUS, MINT);
        }
    } else {
        // 图标与状态分开，只有带真实条件的行才提供展开手势。
        if !row.criteria.is_empty() {
            glyph(
                ui,
                if open { "down" } else { "tree-right" },
                centered(pos2(left + 7., area.center().y), 14.),
                MUTED,
            );
        }
        left += 22.;
        color = match row.done {
            Some(true) => MINT,
            Some(false) => MUTED,
            None => AMBER,
        };
    }
    line(
        ui,
        area.with_min_x(left).with_max_x(limit),
        &row.title,
        14.,
        false,
        TEXT,
        Align::Min,
    );
    line(
        ui,
        area.with_min_x(split).with_max_x(right),
        &row.value,
        14.,
        true,
        color,
        Align::Max,
    );
    response.clicked()
}
