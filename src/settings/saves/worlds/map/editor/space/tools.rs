//! 视口左侧只放操作工具。视图开关在顶部，右侧保留方块材料、局部撤销和实际写入范围。
use super::*;
use crate::design::PANEL;

fn keys() -> &'static str {
    t(
        "中键拖动    环绕\nShift + 中键    平移\n滚轮 / Ctrl + 中键    缩放\nAlt + 左键    模拟中键\nAlt + B    水平剖面\n1 / 3 / 7    正视、右视、俯视\nCtrl + 1 / 3 / 7    反向观察\n2 / 4 / 6 / 8    旋转 15°\n5    透视 / 正交      9    翻转\n小键盘句号 / F    聚焦选中\nHome    初始视角\n\nW    选择        B    框选\nP    放置        R    拆除\nC    涂刷        I    吸管\nX / Delete    拆除选中方块\nCtrl + Z    撤销\nCtrl + Shift + Z    重做",
        "MMB    Orbit\nShift + MMB    Pan\nWheel / Ctrl + MMB    Zoom\nAlt + LMB    Emulate MMB\nAlt + B    Section\n1 / 3 / 7    Front, right, top\nCtrl + 1 / 3 / 7    Opposite view\n2 / 4 / 6 / 8    Orbit 15°\n5    Projection    9    Flip\nNumpad . / F    Frame selected\nHome    Reset view\n\nW    Select        B    Box\nP    Place        R    Remove\nC    Paint        I    Sample\nX / Delete    Remove selection\nCtrl + Z    Undo\nCtrl + Shift + Z    Redo",
    )
}

impl Instrument {
    fn details(self, box_mode: bool) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Select if box_mode => (
                "area-select",
                t("框选   B", "Box select   B"),
                t(
                    "拖动或 Shift 单击设置对角",
                    "Drag or Shift-click the opposite corner",
                ),
            ),
            Self::Select => (
                "voxel-pointer",
                t("选择   W", "Select   W"),
                t(
                    "左键选中，双击聚焦",
                    "Click to select, double-click to frame",
                ),
            ),
            Self::Place => (
                "voxel-place",
                t("放置   P", "Place   P"),
                t(
                    "沿选中面放置，拖动可连续铺设",
                    "Click a face or drag to build",
                ),
            ),
            Self::Remove => (
                "voxel-remove",
                t("拆除   R", "Remove   R"),
                t("左键拆除，拖动可连续拆除", "Click or drag to remove"),
            ),
            Self::Paint => (
                "brush",
                t("涂刷   C", "Paint   C"),
                t(
                    "用当前材质涂刷已有方块",
                    "Paint existing blocks with this material",
                ),
            ),
            Self::Sample => (
                "area-pick",
                t("吸管   I", "Sample   I"),
                t("左键吸取方块材质", "Click a block to sample it"),
            ),
        }
    }
}

impl Editor {
    pub(super) fn toolbar3d(
        &mut self,
        ui: &mut Ui,
        bar: Rect,
        area: Rect,
        camera: &mut Camera3,
        scene: &Scene,
    ) -> bool {
        // 先给导航图标和高度输入留位，宽度不够时只缩短投影标题，保证按钮各自独立。
        let start = bar.left();
        let size =
            ((bar.width() - if self.layer.is_some() { 83. } else { 12. }) / 7.).clamp(19., 33.);
        let text_width = if crate::locale::english() { 151. } else { 88. };
        let wide = bar.width() >= text_width + 6. * size + 98.;
        let anchor = bar.right_center() - vec2(size * 0.5, 0.);
        let slot = |n: f32| centered(anchor - vec2(n * (size + 2.), 0.), size);
        let label = if camera.ortho {
            t("正交", "Orthographic")
        } else {
            t("透视", "Perspective")
        };
        let icon = if camera.ortho {
            "voxel-ortho"
        } else {
            "voxel-perspective"
        };
        let switch = rect(
            start,
            bar.top(),
            if wide { text_width } else { size },
            bar.height(),
        );
        if btn(
            ui,
            switch,
            icon,
            if wide { label } else { "" },
            t("切换透视 / 正交   5", "Toggle projection   5"),
            Tone::Tool,
        )
        .clicked()
        {
            camera.ortho = !camera.ortho;
        }
        let slice = rect(switch.right() + 3., bar.center().y - size * 0.5, size, size);
        if widgets::tool(
            ui,
            slice,
            "nested",
            t(
                "水平剖面 · 隐藏上方的方块   Alt + B",
                "Section · Hide blocks above a height   Alt + B",
            ),
            if self.layer.is_some() {
                Tone::Active
            } else {
                Tone::Tab
            },
            true,
        ) {
            self.section_toggle(camera);
        }
        // 复用地图的查看高度。截面只影响三维画布，不改选区和已核对的清单。
        let room = (slot(4.).left() - slice.right() - 5.).min(79.);
        if let Some(y) = self.layer.as_mut()
            && room > 46.
        {
            let field = rect(slice.right() + 3., bar.top() + 2., room, bar.height() - 4.);
            let mut panel = widgets::pane(ui, field, "cut-height");
            panel.spacing_mut().interact_size = field.size();
            panel
                .add_sized(
                    field.size(),
                    DragValue::new(y)
                        .speed(0.2)
                        .prefix("Y ")
                        .range(-2048..=2047),
                )
                .on_hover_text(t(
                    "拖动或输入最高可见层",
                    "Drag or type the highest visible layer",
                ));
        }
        // 工具条只展示一份视图状态。没有警告时空出的区域留给呼吸空间。
        let refresh = widgets::tool(
            ui,
            slot(0.),
            "refresh",
            t("重新读取附近区块", "Reload nearby chunks"),
            Tone::Tab,
            true,
        );
        if widgets::tool(
            ui,
            slot(1.),
            "reset",
            t("初始视角   Home", "Reset view   Home"),
            Tone::Tab,
            self.space.home.is_some(),
        ) && let Some(home) = self.space.home
        {
            *camera = Camera3::home(home);
            self.layer = None;
        }
        let focus = self.focus3d();
        if widgets::tool(
            ui,
            slot(2.),
            "focus",
            t(
                "聚焦选中   小键盘句号 / F",
                "Frame selection   Numpad . / F",
            ),
            Tone::Tab,
            focus.is_some(),
        ) && let Some(bounds) = focus
        {
            camera.focus(bounds, area);
        }
        let help = slot(3.);
        glyph(ui, "voxel-shortcuts", help.shrink(size * 0.20), MUTED);
        ui.interact(help, ui.id().with("voxel-keymap"), Sense::hover())
            .on_hover_text(keys());
        let note = slot(4.);
        if self.space.request.is_some() {
            Spinner::new().paint_at(ui, note.shrink(size * 0.22));
        } else if let Some(warning) = self
            .space
            .load_error
            .as_ref()
            .or(scene.base.warning.as_ref())
        {
            glyph(ui, "notice", note.shrink(size * 0.20), AMBER);
            ui.interact(note, ui.id().with("voxel-issues"), Sense::hover())
                .on_hover_text(warning);
        }
        refresh
    }

    pub(super) fn rail3d(&mut self, ui: &mut Ui, area: Rect) {
        if self.preview.is_some() || area.height() < 100. {
            return;
        }
        let rail = draw::rail(area);
        let p = ui.painter_at(area);
        p.rect(
            rail,
            11.,
            draw::INK.gamma_multiply(0.94),
            Stroke::new(1_f32, Color32::from_white_alpha(55)),
            StrokeKind::Inside,
        );
        let rows = if area.height() < 196. { 3 } else { 6 };
        let size = (rail.height() - 8.) / rows as f32;
        let tools = [
            (Instrument::Select, false),
            (Instrument::Select, true),
            (Instrument::Place, false),
            (Instrument::Remove, false),
            (Instrument::Paint, false),
            (Instrument::Sample, self.space.area_mode),
        ];
        for (i, (tool, range)) in tools.into_iter().enumerate() {
            let active = self.space.tool == tool && self.space.area_mode == range;
            let item = rect(
                rail.left() + 4. + (i / rows) as f32 * size,
                rail.top() + 4. + (i % rows) as f32 * size,
                size,
                size,
            )
            .shrink(1.);
            let (icon, label, hint) = tool.details(range);
            let response = hit(ui, item, ("voxel-tool", icon), &format!("{label}\n{hint}"));
            if active {
                p.rect_filled(item, 7., Color32::from_rgb(121, 231, 207));
            } else if response.hovered() {
                p.rect_filled(item, 7., Color32::from_white_alpha(38));
            }
            let color = if active { draw::INK } else { Color32::WHITE };
            glyph(
                ui,
                icon,
                centered(item.center(), (size * 0.61).clamp(14., 22.)),
                color,
            );
            if response.clicked() {
                self.activate(tool, range);
            }
        }
    }

    /// 局部历史与上一次已经落盘的撤销互斥。先撤回未提交的笔划，再允许进入磁盘历史。
    pub(in crate::settings::saves::worlds::map::editor) fn direct_bar(
        &mut self,
        ui: &mut Ui,
        row: Rect,
        map: &mut Panel,
        viewport: Rect,
    ) {
        let local = self.space.draft.can_undo() || self.space.draft.can_redo();
        let plan = if !local { self.history.clone() } else { None };
        let size = (row.width() * 0.16).min(31.);
        let place = |n: f32| {
            centered(
                row.right_center() - vec2(size * 0.5 + n * (size + 2.), 0.),
                size,
            )
        };
        let count = self.space.draft.changes.len();
        let label = if count == 0 {
            t("方块编辑", "Blocks").to_string()
        } else if crate::locale::english() {
            format!("{count} edits")
        } else {
            format!("已改 {count} 格")
        };
        let title = row.with_max_x(place(3.).left() - 4.);
        line(
            ui,
            title,
            &label,
            14.,
            true,
            if count == 0 { TEXT } else { MINT },
            Align::Min,
        );
        if count > 0 {
            let chunks = self.space.draft.chunks();
            ui.interact(title, ui.id().with("draft-count"), Sense::hover())
                .on_hover_text(if crate::locale::english() {
                    format!("{count} blocks in {chunks} chunks")
                } else {
                    format!("共 {count} 格，涉及 {chunks} 个区块")
                });
        }
        for (redo, n) in [(false, 3.), (true, 2.)] {
            let historic = plan
                .as_ref()
                .is_some_and(|plan| (plan.action == Action::Redo) == redo);
            let enabled = historic
                || if redo {
                    self.space.draft.can_redo()
                } else {
                    self.space.draft.can_undo()
                };
            let tip = match (historic, redo) {
                (true, false) => t("撤销上次已应用的编辑", "Undo applied edit"),
                (true, true) => t("重做上次已应用的编辑", "Redo applied edit"),
                (_, false) => t("撤销   Ctrl + Z", "Undo   Ctrl + Z"),
                (_, true) => t("重做   Ctrl + Shift + Z", "Redo   Ctrl + Shift + Z"),
            };
            if widgets::tool(
                ui,
                place(n),
                if redo { "area-redo" } else { "area-undo" },
                tip,
                Tone::Tab,
                enabled,
            ) {
                if let Some(p) = plan.clone() {
                    self.open_history(ui.ctx(), map, viewport, p);
                } else {
                    self.local_step(redo);
                }
            }
        }
        if widgets::tool(
            ui,
            place(1.),
            "area-eye",
            t("对照原始地形", "Compare with original"),
            if self.space.draft.before {
                Tone::Active
            } else {
                Tone::Tab
            },
            count > 0,
        ) {
            self.space.draft.before = !self.space.draft.before;
        }
        if widgets::tool(
            ui,
            place(0.),
            "trash",
            t("清空本次草稿，可撤销", "Clear draft (undoable)"),
            Tone::Tab,
            count > 0,
        ) {
            self.space.draft.clear();
            self.space.chosen = None;
            self.invalidate();
        }
    }

    pub(in crate::settings::saves::worlds::map::editor) fn direct_info(
        &self,
        ui: &mut Ui,
        area: Rect,
    ) {
        ui.painter().rect_filled(area, CORNER_RADIUS, PANEL);
        let card = area.shrink2(vec2(11., 8.));
        let (icon, title, hint) = self.space.tool.details(false);
        let chosen = self
            .space
            .chosen
            .and_then(|hit| Some((hit.pos, self.space.scene.as_ref()?.visible(hit.pos)?)));
        let top = card.with_max_y(card.top() + card.height() * 0.49);
        let size = (top.height() - 1.).min(46.);
        let art = centered(top.left_center() + vec2(size * 0.5, 0.), size);
        let text = top.with_min_x(art.right() + 10.);
        if let Some(([x, y, z], id)) = chosen {
            materials::cube(ui, art, id);
            let name = if crate::locale::english() {
                id.strip_prefix("minecraft:").unwrap_or(id)
            } else {
                materials::name(id)
            };
            line(
                ui,
                text.with_max_y(text.center().y),
                name,
                14.,
                true,
                TEXT,
                Align::Min,
            );
            line(
                ui,
                text.with_min_y(text.center().y),
                &format!("X  {x}     Y  {y}     Z  {z}"),
                12.,
                false,
                MUTED,
                Align::Min,
            );
            ui.interact(top, ui.id().with("selected-block"), Sense::hover())
                .on_hover_text(format!("{id}\nX  {x}     Y  {y}     Z  {z}"));
        } else {
            glyph(ui, icon, art.shrink(size * 0.16), MINT);
            line(
                ui,
                text.with_max_y(text.center().y),
                title,
                14.,
                true,
                TEXT,
                Align::Min,
            );
            line(
                ui,
                text.with_min_y(text.center().y),
                hint,
                12.5,
                false,
                MUTED,
                Align::Min,
            );
        }
        let help = card.with_min_y(top.bottom() + 4.);
        ui.painter()
            .hline(help.x_range(), help.top(), Stroke::new(1_f32, DIVIDER));
        let shortcuts = [
            (t("环绕", "Orbit"), t("中键", "MMB")),
            (t("平移", "Pan"), t("Shift + 中键", "Shift + MMB")),
            (t("缩放", "Zoom"), t("滚轮", "Wheel")),
        ];
        for (i, (name, key)) in shortcuts.into_iter().enumerate() {
            let unit = help.width() / 3.5;
            let col = match i {
                0 => help.with_max_x(help.left() + unit),
                1 => help.shrink2(vec2(unit, 0.)),
                _ => help.with_min_x(help.right() - unit),
            };
            line(
                ui,
                col.with_max_y(col.center().y + 2.),
                key,
                12.,
                true,
                TEXT,
                Align::Center,
            );
            line(
                ui,
                col.with_min_y(col.center().y + 1.),
                name,
                11.5,
                false,
                MUTED,
                Align::Center,
            );
        }
        ui.interact(help, ui.id().with("navigation-keys"), Sense::hover())
            .on_hover_text(keys());
    }

    pub(in crate::settings::saves::worlds::map::editor) fn direct_footer(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        map: &mut Panel,
        edits: &mut Edits,
        busy: bool,
    ) {
        let mut button = widgets::pane(ui, area, "commit-voxels");
        let reason = if busy || edits.job().is_some() {
            Some(t(
                "请等待游戏或实例任务结束",
                "Wait for the game or task to finish",
            ))
        } else if self.space.draft.empty() {
            Some(t(
                "先在左侧工具栏选择放置、拆除或涂刷",
                "Choose Place, Remove or Paint on the left",
            ))
        } else if self.space.draft.before {
            Some(t("请先退出原图对照", "Leave original view first"))
        } else if self.space.scene.as_ref().is_none_or(|s| s.stale) {
            Some(t("请先核对当前区块", "Review the current chunks first"))
        } else {
            None
        };
        if reason.is_some() {
            button.disable();
        }
        let tip = reason.unwrap_or_else(|| {
            t(
                "在时间线备份世界，再写入全部方块改动",
                "Back up the world, then apply all edits",
            )
        });
        if btn(
            &button,
            area,
            "check",
            t("备份并应用", "Back up & apply"),
            tip,
            if button.is_enabled() {
                Tone::Primary
            } else {
                Tone::Plain
            },
        )
        .on_disabled_hover_text(tip)
        .clicked()
            && let Err(error) = self.commit_direct(ui.ctx(), map, edits)
        {
            self.fail(error);
        }
    }
}
