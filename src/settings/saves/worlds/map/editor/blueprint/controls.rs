//! 两种投影共用一个侧栏；长列表和矮窗由外层滚动区裁剪，预览与提交仍固定在编辑器底部。
use super::super::controls::row;
use super::*;
use crate::design::{PANEL, face, middle_line, paint_switch};

fn note(ui: &mut Ui, message: &str, color: Color32) {
    // 操作限制必须在触屏和窄窗也能读到，不能仅藏进悬停提示。
    ui.add_space(7.);
    ui.add(Label::new(RichText::new(message).font(face(12.5, false)).color(color)).wrap());
}

fn name_field(ui: &mut Ui, area: Rect, name: &mut String, id: Id) -> Response {
    ui.place(
        area,
        TextEdit::singleline(name)
            .id(id)
            .font(face(14., false))
            .char_limit(store::NAME_LIMIT)
            .hint_text(t("蓝图名称", "Blueprint name"))
            .desired_width(area.width()),
    )
}

fn dimensions([width, height, depth]: [usize; 3]) -> String {
    format!("{width} × {height} × {depth}")
}

fn summary(entry: &Blueprint) -> String {
    let count = entry.count();
    let skipped = entry.protected + entry.unsupported;
    if crate::locale::english() {
        format!("{count} blocks · {skipped} excluded · {} air", entry.empty)
    } else {
        format!("{count} 格 · 排除 {skipped} 格 · 空气 {} 格", entry.empty)
    }
}

impl Shelf {
    fn browse(&mut self, ui: &mut Ui) -> Result<()> {
        let Some(library) = &self.library else {
            return Ok(());
        };
        if library.entries.is_empty() {
            // 空库只展示实际入口提示，不创建示例数据或默认名称。
            let art = row(ui, 59.);
            glyph(ui, "copy", centered(art.center(), 35.), MUTED);
            note(
                ui,
                t(
                    "在「收录」中框选建筑。蓝图库保存在本机，可在其他世界中放置。",
                    "Capture a selection to reuse it in other worlds on this device.",
                ),
                MUTED,
            );
            return Ok(());
        }
        // 筛选不改变原列表下标，改名与移除始终绑定未经筛选的快照。
        let filter = row(ui, 34.);
        search(
            ui,
            filter,
            "blueprint-query",
            &mut self.query,
            t("搜索蓝图", "Search blueprints"),
        );
        if self.query.len() > 256 {
            self.query = self.query.chars().take(64).collect();
        }
        let query = crate::packs::local_file_key(self.query.trim());
        let mut selected = None;
        let mut action = None;
        let mut matched = 0;
        ui.add_space(5.);
        for (index, entry) in library.entries.iter().enumerate() {
            if !crate::packs::local_file_key(&entry.name).contains(&query) {
                continue;
            }
            matched += 1;
            let area = row(ui, 55.).shrink2(vec2(0., 2.));
            let mut panel = widgets::pane(ui, area, ("blueprint-entry", &entry.name));
            let ui = &mut panel;
            let rename = ui.id().with("rename");
            let size = (area.width() / 5.).min(28.);
            let right = centered(area.right_center() - vec2(size * 0.5, 0.), size);
            let edit = right.translate(vec2(-size - 2., 0.));
            let title = area.with_max_x(edit.left() - 3.);
            // 每行原位改名，回车或离开输入框提交；取消操作不修改内存库或磁盘快照。
            if let Some(RowEdit::Rename(which, name, focus)) = &mut self.edit
                && *which == index
            {
                let field = area.with_max_x(right.left() - 5.).shrink2(vec2(1., 8.));
                let input = name_field(ui, field, name, rename);
                if std::mem::take(focus) {
                    input.request_focus();
                }
                // 输入框可能在鼠标按下时就丢失焦点，取消按钮却在抬起时才触发；不能抢先提交。
                let cancelling = ui.input(|state| {
                    state
                        .pointer
                        .press_origin()
                        .is_some_and(|point| right.contains(point))
                });
                if widgets::tool(
                    ui,
                    right,
                    "close",
                    t("取消改名", "Cancel rename"),
                    Tone::Tab,
                    true,
                ) || cancelling
                    || ui.input(|input| input.key_pressed(egui::Key::Escape))
                {
                    self.edit = None;
                } else if input.lost_focus() {
                    if name.trim() != entry.name {
                        action = Some(RowEdit::Rename(index, name.clone(), false));
                    }
                    self.edit = None;
                }
                continue;
            }
            if matches!(self.edit, Some(RowEdit::Remove(which)) if which == index) {
                // 只移除库中的记录，并将完整名称保留在确认操作的悬停提示里。
                let tip = format!(
                    "{}\n{}",
                    entry.name,
                    t("只移除蓝图，不更改世界", "Remove from library only")
                );
                let confirm = area.with_max_x(right.left() - 5.).shrink2(vec2(1., 6.));
                if btn(
                    ui,
                    confirm,
                    "trash",
                    t("确认移除蓝图", "Confirm removal"),
                    &tip,
                    Tone::Plain,
                )
                .clicked()
                {
                    action = self.edit.take();
                } else if widgets::tool(ui, right, "close", tr("取消"), Tone::Tab, true) {
                    self.edit = None;
                }
                continue;
            }
            if !ui.is_rect_visible(area) {
                continue;
            }
            let label = format!("{}\n{}", entry.name, summary(entry));
            let response = hit(ui, title, "use-blueprint", &label);
            row_highlight(ui, response.id, area, response.hovered(), HOVER);
            let text = if title.width() >= 127. {
                // 标识取自蓝图自己的第一种普通材料，而不是未知状态或来源存档的图标。
                let cube = centered(title.left_center() + vec2(20., 0.), 32.);
                materials::cube(ui, cube, &entry.palette[0]);
                title.with_min_x(cube.right() + 6.)
            } else {
                title.with_min_x(title.left() + 3.)
            };
            middle_line(
                ui,
                text.with_max_y(text.center().y),
                &entry.name,
                14.,
                true,
                TEXT,
            );
            line(
                ui,
                text.with_min_y(text.center().y),
                &dimensions(entry.size.map(usize::from)),
                12.,
                false,
                if entry.protected + entry.unsupported == 0 {
                    MUTED
                } else {
                    AMBER
                },
                Align::Min,
            );
            if response.clicked() {
                selected = Some(entry.clone());
            }
            if widgets::tool(
                ui,
                edit,
                "edit",
                t("重命名蓝图", "Rename blueprint"),
                Tone::Tab,
                true,
            ) {
                self.edit = Some(RowEdit::Rename(index, entry.name.clone(), true));
                ui.ctx().request_repaint();
            }
            if widgets::tool(
                ui,
                right,
                "trash",
                t("从蓝图库移除", "Remove from library"),
                Tone::Tab,
                true,
            ) {
                self.edit = Some(RowEdit::Remove(index));
            }
        }
        if matched == 0 {
            note(ui, t("没有匹配的蓝图", "No matching blueprints"), MUTED);
        }
        // 同一帧结束编辑并点击另一项时，先提交原行，防止落点带上过时的名称或下标。
        if let Some(edit) = action {
            self.manage(ui.ctx(), edit)?;
        } else if let Some(entry) = selected {
            self.place(ui.ctx(), &entry);
            ui.ctx().request_repaint();
        }
        Ok(())
    }
}

impl Placement {
    fn controls(&mut self, ui: &mut Ui, three_d: bool, compact: bool) -> bool {
        let mut changed = false;
        // 整个卡片按实际宽高比缩放俯视缩略图；极窄侧栏改为上下排列，名称另占一行。
        let narrow = ui.available_width() < 193.;
        let card = row(
            ui,
            if narrow {
                110.
            } else if compact {
                68.
            } else {
                88.
            },
        );
        ui.painter().rect_filled(card, CORNER_RADIUS, PANEL);
        let tile = if narrow {
            centered(card.center_top() + vec2(0., 30.), 49.)
        } else {
            centered(
                card.left_center() + vec2(card.height() * 0.5, 0.),
                card.height() - 16.,
            )
        };
        let [width, _, depth] = self.pattern.size;
        let ratio = tile.width() / width.max(depth) as f32;
        let image = Rect::from_center_size(tile.center(), vec2(width as f32, depth as f32) * ratio);
        ui.painter()
            .image(self.top.id(), image, rect(0., 0., 1., 1.), Color32::WHITE);
        let text = if narrow {
            card.with_min_y(tile.bottom() + 3.)
        } else {
            card.with_min_x(tile.right() + 5.)
                .with_max_x(card.right() - 4.)
        };
        let entry = &self.pattern.source;
        let count = entry.count();
        let blocks = if crate::locale::english() {
            format!("{count} blocks")
        } else {
            format!("{count} 格")
        };
        line(
            ui,
            text.with_max_y(text.center().y),
            &dimensions(self.pattern.size),
            13.,
            true,
            TEXT,
            Align::Center,
        );
        line(
            ui,
            text.with_min_y(text.center().y),
            &blocks,
            13.,
            false,
            MINT,
            Align::Center,
        );
        ui.interact(card, ui.id().with("blueprint-details"), Sense::hover())
            .on_hover_text(summary(entry));

        // 明示实际排除的数量和类别，既不把受保护格当作空气，也不让透明格清除目标世界。
        let protected = entry.protected;
        let unsupported = entry.unsupported;
        if protected + unsupported > 0 {
            let message = if crate::locale::english() {
                format!("Excluded: {protected} protected, {unsupported} complex or unsupported.")
            } else {
                format!("已排除受保护 {protected} 格、复杂或不支持 {unsupported} 格。")
            };
            note(ui, &message, AMBER);
        }
        ui.add_space(7.);
        let strip = row(ui, 33.);
        let rotate = strip.with_max_x(strip.center().x - 3.);
        let mirror = strip.with_min_x(strip.center().x + 3.);
        let mut transform = self.transform;
        if btn(
            ui,
            rotate,
            "turn",
            &format!("{}°", u16::from(transform.turns) * 90),
            t("俯视顺时针旋转 90°", "Rotate 90° clockwise from above"),
            Tone::Plain,
        )
        .clicked()
        {
            transform.turns = (transform.turns + 1) % 4;
        }
        if btn(
            ui,
            mirror,
            "area-swap",
            if narrow {
                "X"
            } else {
                t("镜像 X", "Mirror X")
            },
            t(
                "沿原蓝图 X 方向镜像后再旋转",
                "Flip the original X axis before rotating",
            ),
            if transform.mirror {
                Tone::Active
            } else {
                Tone::Plain
            },
        )
        .clicked()
        {
            transform.mirror = !transform.mirror;
        }
        if transform != self.transform {
            self.turn(transform);
            changed = true;
        }

        // 默认仅写空气。覆盖普通方块必须显式开启，复杂方块和既有草稿始终阻止整次放置。
        ui.add_space(5.);
        let option = row(ui, 35.);
        let toggle = hit(
            ui,
            option,
            "replace-ordinary",
            t(
                "只允许覆盖材料库内的默认状态，不能覆盖方块实体、计划更新或草稿",
                "Only replace default catalog blocks. Block entities, ticks and drafts remain protected.",
            ),
        );
        if toggle.clicked() {
            self.replace = !self.replace;
            changed = true;
        }
        let track = Rect::from_center_size(option.right_center() - vec2(20., 0.), vec2(35., 19.));
        paint_switch(ui, toggle.id, track, self.replace, ui.is_enabled());
        line(
            ui,
            option.with_max_x(track.left() - 5.),
            t("覆盖普通方块", "Replace ordinary blocks"),
            13.,
            true,
            if self.replace { AMBER } else { TEXT },
            Align::Min,
        );

        if let Some(point) = &mut self.anchor {
            // 锚点是变换后包围盒的西北底角。输入框既接受拖动微调，也可点击后精确键入。
            let origin = row(ui, 24.);
            line(
                ui,
                origin,
                t("西北底角", "NW bottom corner"),
                12.,
                false,
                MUTED,
                Align::Center,
            );
            let fields = row(ui, 32.);
            let unit = (fields.width() - 8.) / 3.;
            for (axis, value) in point.iter_mut().enumerate() {
                let label = ["X", "Y", "Z"][axis];
                let area = rect(
                    fields.left() + (unit + 4.) * axis as f32,
                    fields.top(),
                    unit,
                    fields.height(),
                );
                let mut panel = widgets::pane(ui, area, ("blueprint-anchor", axis));
                panel.spacing_mut().interact_size = area.size();
                panel.spacing_mut().button_padding = vec2(1., 2.);
                panel.style_mut().override_font_id = Some(face(12., false));
                let range = if axis == 1 {
                    -2048..=2047
                } else {
                    -30_000_000..=29_999_999
                };
                let tip = format!("{label}  {value}");
                changed |= panel
                    .add_sized(
                        area.size(),
                        DragValue::new(value)
                            .range(range)
                            .speed(0.25)
                            .prefix(format!("{label} ")),
                    )
                    .on_hover_text(tip)
                    .changed();
            }
        } else {
            note(
                ui,
                if three_d {
                    t(
                        "单击方块面设置西北底角，Shift 单击对齐方块本身。",
                        "Click a face to set the NW bottom corner. Shift-click to use the block itself.",
                    )
                } else {
                    t(
                        "单击地表上方或当前切片设置西北底角。Shift 单击对齐地表。",
                        "Click to anchor above the surface or at the slice. Shift-click to use surface height.",
                    )
                },
                MINT,
            );
        }
        note(
            ui,
            t(
                "空气与排除格不改变目标。",
                "Air and excluded cells leave the world intact.",
            ),
            MUTED,
        );
        changed
    }
}

impl Editor {
    /// 各页单独记忆滚动位置。长库中选到末尾的建筑时，新落点、复核结果仍从顶部开始。
    pub(in crate::settings::saves::worlds::map::editor) fn blueprint_scroll(&self) -> &'static str {
        if self.blueprint_preview() {
            return "review";
        }
        match self.blueprints.as_ref().map(|shelf| &shelf.page) {
            Some(Page::Browse) => "library",
            Some(Page::Capture) => "capture",
            Some(Page::Place(_)) => "placement",
            None => "blocks",
        }
    }

    pub(in crate::settings::saves::worlds::map::editor) fn blueprint_controls(
        &mut self,
        ui: &mut Ui,
        tools: Rect,
        map: &mut Panel,
        viewport: Rect,
    ) -> Result<()> {
        let compact = tools.height() < 360.;
        let three_d = self.three_d();
        if self.blueprint_preview() {
            return self.review_blueprint(ui, tools.height());
        }
        let Some(shelf) = &mut self.blueprints else {
            return Ok(());
        };
        let header = row(ui, 34.);
        let back = centered(header.left_center() + vec2(15., 0.), 30.);
        let body = header.with_min_x(back.right() + 4.);
        if widgets::tool(ui, back, "back", t("返回", "Back"), Tone::Tab, true) {
            self.dismiss_blueprints();
            ui.ctx().request_repaint();
            return Ok(());
        }
        if let Page::Place(place) = &mut shelf.page {
            let name = &place.pattern.source.name;
            middle_line(ui, body, name, 15., true, TEXT);
            ui.interact(body, ui.id().with("place-title"), Sense::hover())
                .on_hover_text(name);
            ui.add_space(5.);
            if place.controls(ui, three_d, compact) {
                self.invalidate();
                ui.ctx().request_repaint();
            }
            return Ok(());
        }

        // 收录和浏览共享顶部导航；留出独立刷新槽，避免切换译文时挤动命中位置。
        let refresh = centered(body.right_center() - vec2(15., 0.), 30.);
        let tabs = body.with_max_x(refresh.left() - 4.);
        let entries = [
            ("nested", t("蓝图库", "Library")),
            ("area-select", t("收录", "Capture")),
        ];
        if let Some(index) = widgets::tab_strip(
            ui,
            tabs,
            &entries,
            usize::from(matches!(shelf.page, Page::Capture)),
        ) {
            shelf.page = if index == 0 {
                Page::Browse
            } else {
                Page::Capture
            };
            shelf.edit = None;
            self.tool = Tool::Select;
            self.error = None;
        }
        if widgets::tool(
            ui,
            refresh,
            "refresh",
            t("刷新蓝图库", "Reload blueprints"),
            Tone::Tab,
            true,
        ) {
            self.error = None;
            shelf.reload(ui.ctx());
            return Ok(());
        }
        if shelf.library.is_none() {
            if shelf.task.is_some() {
                let spot = row(ui, 72.);
                Spinner::new().paint_at(ui, centered(spot.center(), 22.));
            }
            return Ok(());
        }

        // 仍能单步撤销已加入的整栋建筑，或通过原历史预览撤销已完成的事务。
        let draft = &self.space.draft;
        if draft.can_undo() || draft.can_redo() || self.history.is_some() {
            let band = row(ui, 34.);
            let count = draft.changes.len();
            let label = if crate::locale::english() {
                format!("Draft · {count}")
            } else {
                format!("草稿 · {count} 格")
            };
            if count != 0 {
                line(
                    ui,
                    band.with_max_x(band.right() - 66.),
                    &label,
                    13.,
                    true,
                    MINT,
                    Align::Min,
                );
            }
            for (redo, offset) in [(false, 47.), (true, 15.)] {
                if self.history_button(
                    ui,
                    centered(band.right_center() - vec2(offset, 0.), 29.),
                    map,
                    viewport,
                    redo,
                ) {
                    return Ok(());
                }
            }
        }
        ui.add_space(6.);
        let pending = self.pending_blocks();
        let Some(shelf) = &mut self.blueprints else {
            return Ok(());
        };
        if matches!(shelf.page, Page::Browse) {
            shelf.browse(ui)?;
            if matches!(shelf.page, Page::Place(_)) {
                self.tool = Tool::Select;
            }
            return Ok(());
        }
        let field = row(ui, 34.);
        let name_id = ui.id().with("blueprint-name");
        name_field(ui, field, &mut shelf.name, name_id);
        ui.add_space(6.);
        let selection = row(ui, if compact { 91. } else { 130. });
        self.selection(ui, selection);
        if pending {
            note(
                ui,
                t(
                    "只收录存档原文，请先应用或撤销草稿。",
                    "Capture reads the saved world. Apply or undo the draft first.",
                ),
                AMBER,
            );
        } else {
            note(
                ui,
                t(
                    "仅收录材料库中的普通默认状态。跳过空气、方块实体、计划刻、复杂状态及未知方块。",
                    "Default catalog blocks only. Air, block entities, scheduled ticks, complex states and unknown blocks are skipped.",
                ),
                MUTED,
            );
        }
        Ok(())
    }

    fn review_blueprint(&mut self, ui: &mut Ui, available: f32) -> Result<()> {
        let mut used = 0.;
        if let Some(Shelf {
            page: Page::Place(place),
            ready: Some(ready),
            ..
        }) = &self.blueprints
        {
            // 明示本次蓝图新增与覆盖的格数；固定底栏统计的是含先前草稿的整个提交计划。
            let header = row(ui, 28.);
            let name = &place.pattern.source.name;
            middle_line(ui, header, name, 15., true, TEXT);
            ui.interact(header, ui.id().with("review-title"), Sense::hover())
                .on_hover_text(name);
            let replaced = ready.overwritten;
            let added = ready.plan.changed - self.space.draft.changes.len() - replaced;
            let message = if crate::locale::english() {
                format!("{added} new · {replaced} replaced")
            } else {
                format!("新放 {added} 格 · 覆盖 {replaced} 格")
            };
            let counts = row(ui, 25.);
            line(
                ui,
                counts,
                &message,
                13.,
                true,
                if replaced > 0 { AMBER } else { MINT },
                Align::Min,
            );
            ui.interact(counts, ui.id().with("review-counts"), Sense::hover())
                .on_hover_text(message);
            if self.pending_blocks() {
                let existing = self.space.draft.changes.len();
                let message = if crate::locale::english() {
                    format!("Apply also includes {existing} draft blocks.")
                } else {
                    format!("应用时将同时写入已有草稿 {existing} 格。")
                };
                note(ui, &message, AMBER);
            }
            let stage = row(ui, 35.);
            if btn(
                ui,
                stage,
                "voxel-place",
                t("加入草稿", "Add to draft"),
                t(
                    "合为一笔可撤销草稿，稍后一起应用",
                    "Keep as one undoable step and apply later",
                ),
                Tone::Plain,
            )
            .clicked()
            {
                self.stage_blueprint()?;
                ui.ctx().request_repaint();
                return Ok(());
            }
            ui.add_space(7.);
            used = 95.;
        }
        // 保留已有原图对比、逐层分布与切片点击；不从源蓝图重算或替换已生成的补丁。
        let review = row(ui, (available - used - 3.).max(108.));
        if let Some(preview) = self.preview.as_mut() {
            preview.review(ui, review, &mut self.layer);
        }
        Ok(())
    }

    pub(in crate::settings::saves::worlds::map::editor) fn blueprint_footer(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        map: &Panel,
        busy: bool,
    ) -> Result<()> {
        let Some(shelf) = &self.blueprints else {
            return Ok(());
        };
        let Some(library) = &shelf.library else {
            return Ok(());
        };
        let (icon, text, tip, reason) = match &shelf.page {
            Page::Browse if !self.pending_blocks() => return Ok(()),
            Page::Browse => (
                "inspect",
                t("预览草稿", "Review draft"),
                t("核对草稿中的所有方块", "Review all draft blocks"),
                None,
            ),
            Page::Capture => {
                // 没有名称、选区不合法或有未应用草稿时不能收录。不会假定一个高度或自动命名。
                let reason = if self.pending_blocks() {
                    Some(t("请先处理草稿", "Resolve draft first").to_owned())
                } else if let Some(bounds) = self.bounds() {
                    blocks::check_bounds(bounds)
                        .and_then(|()| library.check_name(shelf.name.trim(), None))
                        .err()
                        .map(|error| error.to_string())
                } else {
                    Some(t("请先框选范围", "Select an area first").to_owned())
                };
                (
                    "copy",
                    t("收录选区", "Capture selection"),
                    t(
                        "只读取选中区域，将普通方块存入本机蓝图库",
                        "Read the selection into the local library",
                    ),
                    reason,
                )
            }
            Page::Place(place) => {
                let reason = if let Some(anchor) = place.anchor {
                    blocks::check_bounds(place.pattern.bounds(anchor))
                        .err()
                        .map(|error| error.to_string())
                } else {
                    Some(t("请在画布选择落点", "Pick an anchor").to_owned())
                };
                (
                    "inspect",
                    t("预览放置", "Preview placement"),
                    t(
                        "核对落点、受保护格与现有草稿，不写世界",
                        "Check the target and draft without writing the world",
                    ),
                    reason,
                )
            }
        };
        let reason = if busy {
            Some(t("实例使用中", "Instance busy"))
        } else if map.marks.is_none() {
            Some(t("请等待地图加载", "Wait for the map"))
        } else {
            reason.as_deref()
        };
        let mut button = widgets::pane(ui, area, "blueprint-action");
        if reason.is_some() {
            button.disable();
        }
        let label = reason.unwrap_or(text);
        if btn(
            &button,
            area,
            icon,
            label,
            tip,
            if reason.is_some() {
                Tone::Plain
            } else {
                Tone::Primary
            },
        )
        .on_disabled_hover_text(label)
        .clicked()
        {
            self.prepare_blueprint(ui.ctx(), map)?;
        }
        Ok(())
    }
}
