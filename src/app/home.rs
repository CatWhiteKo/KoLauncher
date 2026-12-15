//! 实例库和原版下载共用的画布、工具栏与列表。
use super::*;

pub(super) fn loader_title(value: &str) -> &str {
    match value {
        "fabric" => "Fabric",
        "forge" => "Forge",
        "quilt" => "Quilt",
        "neoforge" => "NeoForge",
        "" => "原版",
        _ => value,
    }
}

struct Row {
    id: String,
    name: String,
    detail: String,
    latest: bool,
    running: Option<&'static str>,
    snapshot: bool,
}

impl Launcher {
    fn rows(&self, catalog: bool) -> Vec<Row> {
        if catalog {
            let kind = if self.catalog.snapshot {
                "snapshot"
            } else {
                "release"
            };
            let filter = self.catalog.filter.trim().to_lowercase();
            self.catalog
                .items
                .iter()
                .filter(|v| v["type"] == kind)
                .enumerate()
                .filter_map(|(i, v)| {
                    let id = v["id"].as_str()?;
                    if !id.to_lowercase().contains(&filter) {
                        return None;
                    }
                    let date = v["releaseTime"]
                        .as_str()
                        .and_then(|s| s.get(..10))
                        .unwrap_or("")
                        .replace('-', ".");
                    Some(Row {
                        id: id.into(),
                        name: id.into(),
                        detail: date,
                        latest: i == 0,
                        running: None,
                        snapshot: self.catalog.snapshot,
                    })
                })
                .collect()
        } else {
            let filter = self.filter.trim().to_lowercase();
            self.lib
                .instances
                .iter()
                .filter(|item| {
                    item.label().to_lowercase().contains(&filter)
                        || item.version.to_lowercase().contains(&filter)
                        || loader_title(&item.loader).to_lowercase().contains(&filter)
                        || item.loader_version.to_lowercase().contains(&filter)
                })
                .map(|item| {
                    // 同一游戏可以安装多种加载器和多个构建，列表中直接区分，避免仅凭同名实例猜测。
                    let loader = format!("{} {}", loader_title(&item.loader), item.loader_version);
                    let loader = loader.trim_end();
                    let detail = if item.name.contains(&item.version) {
                        loader.into()
                    } else {
                        format!("{}  ·  {loader}", item.version)
                    };
                    Row {
                        id: item.id.clone(),
                        name: item.label().to_owned(),
                        detail,
                        latest: false,
                        running: self
                            .runs
                            .get(&item.id)
                            .map(|p| if p.playing { "运行中" } else { "启动中" }),
                        snapshot: false,
                    }
                })
                .collect()
        }
    }

    pub(super) fn home(&mut self, ui: &mut Ui, area: Rect) {
        let catalog = self.page == Page::Vanilla;
        let single = !catalog && self.lib.instances.len() == 1;
        let fresh = !catalog && self.lib.instances.is_empty();
        // 单实例只显示一排快捷目录。多实例与版本列表平分高度，较矮窗口优先保留主操作和来源栏。
        let h = if fresh {
            area.height()
        } else if single {
            area.height() - 100.
        } else {
            (area.height() * 0.5).max(if catalog { 282. } else { 247. })
        };
        let hero = rect(area.left(), area.top(), area.width(), h);
        scene(ui, if catalog { "sky" } else { "valley" }, hero);
        self.drag_region(ui, hero, "hero");
        if single || fresh {
            self.filter.clear();
        }
        let body =
            Rect::from_min_max(hero.left_bottom(), area.right_bottom()).shrink2(vec2(32., 0.));
        let mut enter = false;
        if !fresh && !single {
            enter = self.toolbar(ui, body, catalog);
        }
        let rows = self.rows(catalog);
        let selected = if catalog {
            &self.catalog.selected
        } else {
            &self.current
        };
        let mut index = rows
            .iter()
            .position(|r| r.id == *selected)
            .unwrap_or_default();
        // 只有查询或分组发生变化时才优先跳到完全匹配项，列表中手动点击的其他版本仍可选中。
        if catalog
            && self.catalog.selected.is_empty()
            && let Some(exact) = rows
                .iter()
                .position(|r| r.id.eq_ignore_ascii_case(self.catalog.filter.trim()))
        {
            index = exact;
        }
        if !fresh
            && !single
            && !rows.is_empty()
            && !ui.ctx().wants_keyboard_input()
            && accepts_shortcuts(ui)
            && self.rename.is_none()
            && self.remove.is_none()
            && self.loader_picker.is_none()
            && self.preview.is_none()
            && self.before_download.is_none()
            && self.warnings.is_empty()
            && self.manual.is_empty()
        {
            let movement = ui.input(|i| {
                i.key_pressed(Key::ArrowDown) as i32 - i.key_pressed(Key::ArrowUp) as i32
            });
            if movement != 0 {
                index = index
                    .saturating_add_signed(movement as isize)
                    .min(rows.len() - 1);
                self.catalog.reset_scroll = true;
            }
            enter |= ui.input(|i| i.key_pressed(Key::Enter));
        }
        if !fresh && !single {
            let list = rect(
                body.left(),
                body.top() + 56.,
                body.width(),
                body.height() - 74.,
            );
            if rows.is_empty() {
                let message = if catalog && self.catalog.request.is_some() {
                    "正在获取版本列表…"
                } else if catalog && !self.catalog.error.is_empty() {
                    self.catalog.error.as_str()
                } else if catalog && self.catalog.filter.is_empty() {
                    "暂时没有可用版本"
                } else {
                    "没有匹配的结果"
                };
                let mut nested = ui.new_child(
                    UiBuilder::new()
                        .max_rect(list)
                        .layout(Layout::centered_and_justified(Direction::TopDown)),
                );
                nested.add(Label::new(RichText::new(message).size(15.).color(MUTED)).wrap());
            } else {
                let reset = std::mem::take(&mut self.catalog.reset_scroll);
                let (next, activate) = row_list(ui, list, &rows, index, catalog, reset);
                if next != index {
                    self.leave_transfer();
                }
                index = next;
                enter |= activate;
            }
        }
        if let Some(row) = rows.get(index) {
            if catalog {
                self.catalog.selected = row.id.clone();
            } else if self.current != row.id {
                self.select_instance(&row.id);
            }
        }
        let item = if !catalog {
            rows.get(index)
                .and_then(|r| self.lib.instance(&r.id))
                .cloned()
        } else {
            None
        };
        if single && let Some(instance) = &item {
            self.shortcuts(ui, body, instance);
        }
        self.hero(ui, hero, catalog, fresh, rows.get(index), item, enter);
    }

    fn toolbar(&mut self, ui: &mut Ui, area: Rect, catalog: bool) -> bool {
        let (x, y, right) = (area.left(), area.top() + 6., area.right());
        if catalog {
            ui.painter()
                .rect_filled(rect(x, y, 176., 40.), 11, Color32::from_rgb(25, 46, 58));
            for (i, name) in ["正式版", "快照版"].into_iter().enumerate() {
                let checked = self.catalog.snapshot == (i == 1);
                if btn(
                    ui,
                    rect(x + 4. + 85. * i as f32, y + 4., 83., 32.),
                    "",
                    name,
                    "",
                    if checked { Tone::Active } else { Tone::Tab },
                )
                .clicked()
                    && !checked
                {
                    self.leave_transfer();
                    self.catalog.snapshot = i == 1;
                    self.catalog.selected.clear();
                    self.catalog.reset_scroll = true;
                }
            }
            let mirror = self.lib.mirror();
            let select = btn(
                ui,
                rect(right - 170., y + 1., 122., 38.),
                "server",
                if mirror { "BMCLAPI" } else { "官方源" },
                "下载源",
                Tone::Plain,
            );
            Popup::menu(&select).show(|ui| {
                for (flag, label) in [
                    (true, "BMCLAPI 优先，失败回退官方"),
                    (false, "仅使用官方源"),
                ] {
                    if ui.selectable_label(mirror == flag, label).clicked() {
                        ui.close();
                        if flag != mirror {
                            let result = self.lib.set_mirror(flag);
                            if self.report(result).is_some() {
                                self.leave_transfer();
                                self.fetch();
                            }
                        }
                    }
                }
            });
        } else {
            line(
                ui,
                rect(x + 1., y, 200., 40.),
                "我的实例",
                20.,
                true,
                TEXT,
                Align::Min,
            );
        }
        let end = right - if catalog { 180. } else { 48. };
        let width = (end - x - 200.).clamp(154., 225.);
        let search_rect = rect(end - width, y + 1., width, 38.);
        let input = if catalog {
            search(
                ui,
                search_rect,
                "version-search",
                &mut self.catalog.filter,
                "搜索版本",
            )
        } else {
            search(
                ui,
                search_rect,
                "library-search",
                &mut self.filter,
                "搜索实例",
            )
        };
        if input.changed() {
            self.leave_transfer();
            if catalog {
                self.catalog.selected.clear();
            } else if self.filter.is_empty() {
                // 搜索期间选中的第一条结果没有写入配置，清空后恢复原来的实例。
                self.current = self.lib.default_instance_id().to_owned();
            }
            self.catalog.reset_scroll = true;
        }
        if btn(
            ui,
            rect(right - 38., y + 1., 38., 38.),
            "refresh",
            "",
            "刷新列表",
            Tone::Plain,
        )
        .clicked()
        {
            self.leave_transfer();
            if catalog {
                self.fetch();
            } else {
                let result = self.lib.scan();
                if self.report(result).is_some() {
                    self.instances_changed();
                }
            }
        }
        input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
    }

    #[allow(clippy::too_many_arguments)]
    fn hero(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        catalog: bool,
        fresh: bool,
        row: Option<&Row>,
        item: Option<Instance>,
        enter: bool,
    ) {
        let x = area.left() + 44.;
        let top = if catalog { 123. } else { 77. };
        let y = area.top() + top + ((area.height() - top - 24. - 146.) * 0.5).max(0.);
        let span = (area.width() * 0.535).clamp(340., 880.);
        let (name, detail, command, icon, enabled) = if fresh {
            (
                "创建第一个实例",
                "Minecraft Java 版".to_owned(),
                "添加实例",
                "add",
                true,
            )
        } else if catalog {
            (
                row.map_or("Minecraft", |r| r.name.as_str()),
                "Minecraft Java 版".to_owned(),
                "安装游戏",
                "download",
                row.is_some() && self.transfer.is_none(),
            )
        } else if let Some(inst) = &item {
            let mut detail = if inst.name.contains(&inst.version) {
                "Java 版".to_owned()
            } else {
                format!("Minecraft   /   {}", inst.version)
            };
            if !inst.loader.is_empty() {
                detail.push_str(&format!(
                    "   /   {} {}",
                    loader_title(&inst.loader),
                    inst.loader_version
                ));
            }
            let command = if let Some(play) = self.runs.get(&inst.id) {
                play.label()
            } else if self.lib.accounts.first().is_some_and(Account::offline) {
                "离线启动"
            } else {
                "启动游戏"
            };
            (inst.label(), detail, command, "play", self.can_launch(inst))
        } else {
            ("Minecraft", "Java 版".to_owned(), "启动游戏", "play", false)
        };
        for (key, box_, value, size, color) in [
            (
                "detail",
                rect(x, y, span, 23.),
                detail.as_str(),
                14.,
                Color32::from_rgb(225, 233, 235),
            ),
            (
                "title",
                rect(x, y + 26., span, 53.),
                name,
                38.,
                Color32::WHITE,
            ),
        ] {
            let width = line(ui, box_, value, size, true, color, Align::Min);
            if width >= span - 20. {
                ui.interact(box_, ui.id().with(key), Sense::hover())
                    .on_hover_text(value);
            }
        }
        let buttons = y + 97.;
        let mut controls = ui.new_child(UiBuilder::new().max_rect(area).id_salt("actions"));
        if !enabled {
            controls.disable();
        }
        let action = btn(
            &controls,
            rect(x, buttons, 158., 49.),
            icon,
            command,
            "",
            Tone::Primary,
        );
        // 运行期间主按钮改为状态指示，终端图标是唯一日志入口，双击或回车同样可查看。
        if enter && let Some(inst) = item.as_ref().filter(|i| self.runs.contains_key(&i.id)) {
            self.open_console(&inst.id);
        } else if enabled && (action.clicked() || enter) {
            if fresh {
                self.switch(Page::Vanilla);
            } else if let Some(row) = row.filter(|_| catalog) {
                // 主按钮、回车和双击同走选择窗口。此时只请求兼容列表，尚未创建实例。
                self.loader_picker = Some(loaders::Picker::new(&self.ctx, &row.id));
            } else if let Some(inst) = &item {
                let result = self.start_play(inst.clone());
                self.report(result);
            }
        }
        if let Some(inst) = item {
            for (n, (key, tip)) in [
                ("mods", "管理与下载模组"),
                ("terminal", "实时日志"),
                ("settings", "实例设置"),
                ("folder", "打开游戏目录"),
                ("edit", "重命名实例"),
                ("repair", "校验并修复游戏文件"),
                ("trash", "删除实例"),
            ]
            .into_iter()
            .enumerate()
            {
                let box_ = rect(x + 167. + n as f32 * 56., buttons + 1., 47., 47.);
                let mut controls =
                    ui.new_child(UiBuilder::new().max_rect(box_).id_salt(("tool", key)));
                if (key == "repair" && !self.can_repair(&inst))
                    || (matches!(key, "trash" | "edit") && !self.can_move_instance(&inst))
                    || (key == "mods" && self.in_use(&inst.id))
                {
                    controls.disable();
                }
                if !btn(&controls, box_, key, "", tip, Tone::Glass).clicked() {
                    continue;
                }
                self.leave_transfer();
                match key {
                    "mods" => self.open_mods(&inst),
                    "terminal" => self.open_console(&inst.id),
                    "trash" => self.remove = Some(inst.clone()),
                    "settings" => self.open_settings(&inst.id),
                    "folder" => self.folder(&inst.game_dir()),
                    "edit" => self.rename = Some((inst.clone(), inst.name.clone(), true)),
                    "repair" => self.download(GameRequest::Repair(inst.clone())),
                    _ => unreachable!(),
                }
            }
        }
    }

    pub(super) fn folder(&mut self, path: &Path) {
        let result = std::fs::create_dir_all(path).and_then(|()| open::that_detached(path));
        if let Err(error) = result {
            self.warn(format!("无法打开目录，{error}"));
        }
    }

    fn shortcuts(&mut self, ui: &Ui, area: Rect, inst: &Instance) {
        // 单实例时不重复列出同一名称，只保留四个最常用的本机路径。
        let width = area.width() / 4.;
        for (index, (key, name, dir)) in [
            ("world", "存档", "saves"),
            ("chest", "资源包", "resourcepacks"),
            ("camera", "截图", "screenshots"),
            ("book", "日志", "logs"),
        ]
        .into_iter()
        .enumerate()
        {
            let center = pos2(
                area.left() + width * (index as f32 + 0.5),
                area.center().y - 6.,
            );
            let box_ = Rect::from_center_size(center, vec2(width - 12., 66.));
            if index != 0 {
                ui.painter().rect_filled(
                    rect(box_.left() - 6., center.y - 14., 1., 29.),
                    0,
                    Color32::from_white_alpha(48),
                );
            }
            let r = hit(ui, box_, ("shortcut", key), &format!("打开{name}目录"));
            if r.hovered() {
                ui.painter().rect_filled(box_, 12, HOVER);
            }
            let text = ui
                .painter()
                .layout_no_wrap(name.into(), face(15., false), TEXT);
            let start = center.x - (50. + text.size().x) * 0.5;
            glyph(ui, key, centered(pos2(start + 18., center.y), 37.), TEXT);
            ui.painter().galley(
                pos2(start + 50., center.y - text.size().y * 0.5),
                text,
                TEXT,
            );
            if r.clicked() {
                self.folder(&inst.game_dir().join(dir));
            }
        }
    }
}

fn row_list(
    ui: &mut Ui,
    area: Rect,
    rows: &[Row],
    index: usize,
    catalog: bool,
    reset: bool,
) -> (usize, bool) {
    let mut result = (index, false);
    let mut list = ui.new_child(
        UiBuilder::new()
            .max_rect(area)
            .id_salt(("game-list", catalog)),
    );
    list.spacing_mut().item_spacing.y = 0.;
    let mut scroll = ScrollArea::vertical().auto_shrink([false, false]);
    if reset {
        scroll =
            scroll.vertical_scroll_offset((index as f32 * 64. - area.height() * 0.5 + 32.).max(0.));
    }
    scroll.show_rows(&mut list, 64., rows.len(), |ui, range| {
        for i in range {
            let row = &rows[i];
            let (box_, r) = ui.allocate_exact_size(vec2(ui.available_width(), 64.), Sense::click());
            let box_ = box_.shrink2(vec2(2., 2.));
            let selected = index == i;
            if selected || r.hovered() {
                ui.painter()
                    .rect_filled(box_, 12, if selected { SELECTED } else { HOVER });
            } else {
                ui.painter().hline(
                    box_.left() + 64. ..=box_.right() - 20.,
                    box_.bottom(),
                    Stroke::new(1.0_f32, Color32::from_white_alpha(18)),
                );
            }
            if selected {
                ui.painter().rect_filled(
                    rect(box_.left() + 1., box_.center().y - 11., 3., 22.),
                    2,
                    MINT,
                );
                glyph(
                    ui,
                    "check",
                    centered(box_.right_center() - vec2(29., 0.), 22.),
                    MINT,
                );
            }
            glyph(
                ui,
                if row.snapshot { "snapshot" } else { "release" },
                rect(box_.left() + 17., box_.center().y - 17., 32., 35.),
                TEXT,
            );
            let start = box_.left() + 67.;
            let width = line(
                ui,
                rect(start, box_.top(), box_.width() - 371., 60.),
                &row.name,
                15.,
                true,
                TEXT,
                Align::Min,
            );
            if row.latest || row.running.is_some() {
                let badge = rect(start + width + 12., box_.center().y - 11., 47., 22.);
                ui.painter()
                    .rect_filled(badge, 6, Color32::from_rgb(48, 89, 88));
                line(
                    ui,
                    badge,
                    row.running.unwrap_or("最新"),
                    12.,
                    false,
                    MINT,
                    Align::Center,
                );
            }
            line(
                ui,
                rect(box_.right() - 230., box_.top(), 165., 60.),
                &row.detail,
                13.,
                false,
                MUTED,
                Align::Max,
            );
            if r.clicked() || r.double_clicked() {
                // 键盘焦点在列表项上时直接启动该项，避免 Enter 只改变选中行。
                let enter = r.has_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                result = (i, r.double_clicked() || enter);
            }
            r.on_hover_cursor(CursorIcon::PointingHand);
        }
    });
    result
}
