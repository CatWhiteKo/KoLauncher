//! 实例库的三种密度共用同一套筛选、选中、拖放和快捷键，只有外观和行高不同。
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum IndexStyle {
    Compact,
    Cover,
    Character,
}

/// 高窗加大标题与列表的间距，半屏回到紧凑基线。测量、命中和文字共用同一系数。
pub(super) fn spacing(side: Rect) -> f32 {
    ((side.height() - 560.) / 188.).clamp(0., 1.)
}

/// 悬浮栏的标题和搜索框高度由布局与命中测试共用，窗口缩小时也只裁掉整行。
pub(super) fn scene_header(searching: bool) -> f32 {
    if searching { 86. } else { 45. }
}

impl IndexStyle {
    /// 高度按整格计算，调整窗口时滚动区和拖动落点会一起改变。
    pub(super) fn step(self, ui: &Ui) -> f32 {
        let screen = ui.ctx().content_rect();
        match self {
            Self::Character => (screen.height() * 0.094).round().clamp(58., 78.),
            Self::Cover if screen.width() >= 1100. => {
                (screen.height() * 0.086).round().clamp(INSTANCE_STEP, 74.)
            }
            _ => INSTANCE_STEP,
        }
    }

    /// 图标和交互共用坐标。场景模式窄栏居中展示方块，经典栏仍为下方版本缩写留位。
    pub(super) fn icon(self, row: Rect) -> Rect {
        match self {
            Self::Compact if scene::active() => centered(row.center(), 35.),
            Self::Compact => centered(row.center() - vec2(0., 7.), 30.),
            Self::Character if row.width() < 196. => {
                centered(row.left_center() + vec2(25., 0.), 33.)
            }
            Self::Character => centered(row.left_center() + vec2(31., 0.), 41.),
            Self::Cover if row.width() >= 218. => centered(row.left_center() + vec2(31., 0.), 42.),
            Self::Cover => centered(row.left_center() + vec2(26., 0.), 36.),
        }
    }

    /// 滑动时让底色、描边和金色竖线使用同一份小数坐标。落定后恢复像素对齐的清晰边缘。
    pub(super) fn glide(shape: &mut Shape) {
        match shape {
            Shape::Rect(rect) => rect.round_to_pixels = Some(false),
            Shape::Vec(parts) => parts.iter_mut().for_each(Self::glide),
            _ => (),
        }
    }

    /// 选中底板跟随列表游标移动，而不是跟随鼠标或悬停行。金色竖线和边框始终对齐。
    pub(super) fn selection(self, ui: &Ui, body: Rect) -> (Shape, Shape) {
        if self == Self::Character || scene::active() {
            // 舞台上的实例栏始终使用深景标记，工作区中的玻璃栏按自己的深浅主题切换。
            let light = self != Self::Character && !ui.visuals().dark_mode;
            return scene::marker(body, light, 1.);
        }
        // 常规侧栏沿用主题提供的底色和强调色，浅色界面也有清晰的边界。
        (
            Shape::rect_filled(body, CORNER_RADIUS, SELECTED),
            Shape::rect_stroke(
                body,
                CORNER_RADIUS,
                Stroke::new(1_f32, MINT.gamma_multiply(0.36)),
                StrokeKind::Inside,
            ),
        )
    }
}

impl Launcher {
    /// 列表与拖动预览共用图标、分组、版本及长名称截断规则，返回是否需要完整名称提示。
    pub(super) fn paint_instance_row(
        &self,
        ui: &Ui,
        row: Rect,
        item: &Instance,
        style: IndexStyle,
        selected: bool,
        active: bool,
    ) -> bool {
        let compact = style == IndexStyle::Compact;
        let scene = style == IndexStyle::Character;
        let placement = self.lib.placement(item);
        let icon = style.icon(row);
        // 个人图片、共享图标和整合包标志都优先于自动分配。屏幕外的虚拟行不发起读取。
        if ui.is_rect_visible(icon) {
            if let Some(texture) = crate::app::cover::instance_icon(ui, &self.lib, item) {
                Image::new((texture.id(), texture.size_vec2()))
                    .fit_to_exact_size(icon.size())
                    .corner_radius(CORNER_RADIUS)
                    .paint_at(ui, icon);
            } else {
                // 封面模式从同一风景的右侧主体取方形缩略图，角色模式则用同一槽位的体素方块。
                let slot = self.sidebar.scenes.slot(item);
                if scene || scene::active() {
                    // 工作区的紧凑索引也用首页的物件，不在同一实例上轮换方块和风景缩略图。
                    character::block(ui, icon, slot);
                } else {
                    let key = gallery::scenery_key(ui, slot);
                    let preview = scenery_preview(ui, key);
                    let span = (preview.aspect_ratio().recip()).min(1.);
                    let start = (0.755 - span * 0.5).clamp(0., 1. - span);
                    Image::new((preview.id(), icon.size()))
                        .uv(rect(start, 0., span, 1.))
                        .corner_radius(CORNER_RADIUS)
                        .paint_at(ui, icon);
                }
            }
        }
        // 行尾空闲时单独显示置顶徽记，避免遮挡风景。窄栏或已有状态时将徽记收回图标内。
        let narrow = row.width() < 218.;
        let status = row.right_center() - vec2(0., if narrow { 10. } else { 0. });
        let end_pin = !compact && !scene && placement.pinned && !active && row.width() >= 196.;
        if end_pin {
            glyph(ui, "line-pin", centered(status - vec2(19., 0.), 18.), MINT);
        } else if placement.pinned {
            let spot = centered(icon.right_top() + vec2(-3., 3.), 14.);
            ui.painter().circle_filled(spot.center(), 8., SURFACE);
            glyph(ui, "line-pin", spot, MINT);
        }
        if item.sleeping() {
            // 休眠状态与编辑角标互斥，紧凑栏的月亮须避开下方版本号。
            let (offset, side) = if compact {
                (vec2(4., 8.5), 16.)
            } else {
                (vec2(5., 4.), 19.)
            };
            gallery::sleep_moon(ui, icon.right_bottom() - offset, side);
        }
        if compact {
            // 60 点的悬浮索引不硬塞被截断的名称。沿用行级提示呈现完整名称、版本和目录。
            if scene::active() {
                return true;
            }
            let caption = compact_label(item, &self.lib.instances);
            line(
                ui,
                rect(row.left(), row.bottom() - 19., row.width(), 17.),
                &caption,
                12.,
                false,
                if selected { MINT } else { MUTED },
                Align::Center,
            );
            return true;
        }
        // 运行状态优先于勾选。即使有占用灯，场景模式左侧的金色指示仍然可见。
        let marked = scene && selected && !active;
        let left = icon.right() + if icon.width() >= 40. { 13. } else { 7. };
        let end = if marked || end_pin {
            35.
        } else if active {
            24.
        } else {
            9.
        };
        let width = row.right() - left - end;
        let spacious = !narrow;
        let title = if scene {
            character::INK
        } else if selected {
            MINT
        } else {
            TEXT
        };
        let subtle = if scene { character::QUIET } else { MUTED };
        let name_size = if !spacious {
            14.
        } else if scene {
            16.5
        } else {
            15.5
        };
        // 窄栏中默认名称已经有版本号，若第一行放不下就把完整版本保留在第二行。
        let name = item.label();
        let short_default =
            width < 122. && name.strip_prefix("Minecraft ") == Some(item.version.as_str());
        let clipped = middle_line(
            ui,
            rect(left, row.center().y - 24., width, 24.),
            if short_default { "Minecraft" } else { name },
            name_size,
            selected || spacious,
            title,
        );
        let label = if item.extra_lite.is_some() {
            "Forge + LiteLoader"
        } else {
            loader_title(&item.loader)
        };
        // 窄窗把行尾标志上移，缩小中点间距，优先保留完整版本和加载器名称。
        let separator = if narrow { " · " } else { "  ·  " };
        let mut details = if !clipped && !short_default && name.contains(&item.version) {
            label.to_owned()
        } else {
            format!("{}{separator}{label}", item.version)
        };
        if !placement.group.is_empty() && self.sidebar.group.is_none() {
            details = format!("{}{separator}{details}", placement.group);
        }
        let detail_width = if narrow {
            row.right() - left - 5.
        } else {
            width
        };
        line(
            ui,
            rect(left, row.center().y + 2., detail_width, 21.),
            &details,
            if spacious { 13. } else { 12. },
            false,
            subtle,
            Align::Min,
        );
        if active {
            let live = self
                .runs
                .get(&item.id)
                .is_some_and(|play| play.started.is_some() && !play.finishing());
            ui.painter().circle_filled(
                status - vec2(14., 0.),
                3.5,
                if live { MINT } else { AMBER },
            );
        } else if marked {
            glyph(
                ui,
                "line-check",
                centered(status - vec2(if narrow { 16. } else { 23. }, 0.), 19.),
                character::GOLD,
            );
        }
        clipped || short_default
    }
}

impl Launcher {
    /// 已有组名直接作为过滤选项；选择只影响索引，不更改实例所属分组或当前启动目标。
    fn group_choices(&mut self, ui: &mut Ui, counts: &std::collections::BTreeMap<String, usize>) {
        ui.set_width(198.);
        ScrollArea::vertical().max_height(240.).show(ui, |ui| {
            let current = &mut self.sidebar.group;
            if ui
                .selectable_label(current.is_none(), tr("我的实例"))
                .clicked()
            {
                *current = None;
                self.sidebar.reveal = true;
                ui.close();
            }
            for (group, count) in counts {
                let name = if group.is_empty() {
                    tr("未分组")
                } else {
                    group
                };
                let label = format!("{name}   {count}");
                if ui
                    .add(Button::selectable(current.as_ref() == Some(group), &label).truncate())
                    .on_hover_text(label)
                    .clicked()
                {
                    *current = Some(group.clone());
                    self.sidebar.reveal = true;
                    ui.close();
                }
            }
        });
    }

    /// 两个首页使用相同的排序编号和实时保存路径，拖动顺序不会被其他排序方式覆盖。
    fn sort_choices(&mut self, ui: &mut Ui) {
        ui.set_min_width(125.);
        for (index, title) in [
            tr("拖动排序"),
            tr("名称"),
            tr("游戏时长"),
            tr("运行中优先"),
            tr("最近游玩"),
        ]
        .into_iter()
        .enumerate()
        {
            if ui
                .selectable_label(self.lib.shelf_sort() == index, title)
                .clicked()
            {
                let result = self.lib.set_sort(index);
                self.report(result);
                self.sidebar.reveal = true;
                ui.close();
            }
        }
    }

    /// 经典模式常显搜索。场景模式将排序、分组、刷新收到标题菜单，保留搜索和添加两个直接入口。
    pub(super) fn index_controls(
        &mut self,
        ui: &mut Ui,
        side: Rect,
        style: IndexStyle,
        keys: bool,
    ) -> (Rect, bool, bool) {
        if style == IndexStyle::Compact {
            return (side.shrink2(vec2(6., 10.)), false, false);
        }
        let scene = style == IndexStyle::Character;
        // 分组沿用库内的原始拼写，刷新后不再存在的分组不能把整个实例库过滤为空。
        let mut counts = std::collections::BTreeMap::new();
        for item in &self.lib.instances {
            let group = &self.lib.placement(item).group;
            if let Some(count) = counts.get_mut(group) {
                *count += 1;
            } else {
                counts.insert(group.clone(), 1usize);
            }
        }
        if self
            .sidebar
            .group
            .as_ref()
            .is_some_and(|group| !counts.contains_key(group))
        {
            self.sidebar.group = None;
        }
        let groups = counts.keys().any(|group| !group.is_empty());
        let space = spacing(side);
        let inset = 14. + space * 3.;
        let width = side.width() - 2. * inset;
        let tool = if scene {
            34.
        } else if width < 178. {
            26.
        } else {
            30.
        };
        let top = side.top() + if scene { 4. } else { 13. + space * 18. };
        let right = side.right() - if scene { 6. } else { inset };
        let first = rect(right - tool * 2. - 2., top, tool, 30.);
        let second = rect(right - tool, top, tool, 30.);
        let mut refresh = keys && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F5));
        if groups || scene {
            let area = rect(
                side.left() + 10.,
                top,
                first.left() - side.left() - 14.,
                30.,
            );
            let name = match self.sidebar.group.as_deref() {
                None if scene => tr("实例库"),
                None => tr("我的实例"),
                Some("") => tr("未分组"),
                Some(group) => group,
            };
            let pick = hit(
                ui,
                area,
                "choose-group",
                if scene && !groups { tr("排序") } else { name },
            );
            let arrow = groups || pick.hovered() || pick.has_focus();
            if scene {
                line(
                    ui,
                    area.shrink2(vec2(1., 0.)).with_max_x(area.right() - 18.),
                    name,
                    if side.width() >= 216. { 18. } else { 15. },
                    true,
                    character::INK,
                    Align::Min,
                );
            }
            if arrow {
                glyph(
                    ui,
                    "line-down",
                    centered(area.right_center() - vec2(9., 0.), 15.),
                    if scene {
                        character::INK
                    } else if self.sidebar.group.is_some() {
                        MINT
                    } else {
                        MUTED
                    },
                );
            }
            Popup::menu(&pick).show(|ui| {
                if groups {
                    self.group_choices(ui, &counts);
                }
                if scene {
                    if groups {
                        ui.separator();
                    }
                    ui.menu_button(tr("排序"), |ui| self.sort_choices(ui));
                    if ui.button(tr("刷新实例  F5")).clicked() {
                        refresh = true;
                        ui.close();
                    }
                    if ui.button(tr("导入实例")).clicked() {
                        self.choose_pack();
                        ui.close();
                    }
                }
            });
        }
        // 搜索快捷键直接展开输入框，实际消费按键与选中文本仍交由公共搜索组件处理。
        let mut focus = false;
        let was_expanded = self.sidebar.scene_search || !self.filter.is_empty();
        if scene {
            let toggle = character::tool(ui, first, "line-search", tr("搜索实例、版本"), false);
            if toggle.clicked() {
                self.sidebar.scene_search = !self.sidebar.scene_search || !self.filter.is_empty();
                focus = self.sidebar.scene_search;
            }
            if character::tool(ui, second, "line-add", tr("添加实例"), false).clicked() {
                self.switch(Page::Vanilla);
            }
            if self.library_in_front(ui)
                && ui.input(|input| input.modifiers.command && input.key_pressed(Key::F))
            {
                self.sidebar.scene_search = true;
            }
            if (self.sidebar.scene_search || !self.filter.is_empty())
                && self.library_in_front(ui)
                && DragAndDrop::payload::<Drag>(ui.ctx()).is_none()
                && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
            {
                self.filter.clear();
                self.sidebar.reveal = true;
                self.sidebar.scene_search = false;
                self.sidebar.last_click = None;
                ui.memory_mut(|memory| memory.surrender_focus(ui.id().with("library-search")));
            }
        } else {
            let sort = btn(ui, first, "line-sort", "", tr("排序"), Tone::Tab);
            Popup::menu(&sort).show(|ui| self.sort_choices(ui));
            refresh |= btn(
                ui,
                second,
                "line-refresh",
                "",
                tr("刷新实例  F5"),
                Tone::Tab,
            )
            .clicked();
        }
        if refresh {
            self.refresh_instances(ui.ctx());
        }
        let expanded = !scene || self.sidebar.scene_search || !self.filter.is_empty();
        let mut submit = false;
        if expanded {
            let field = if scene {
                rect(side.left() + 2., top + 36., side.width() - 4., 34.)
            } else {
                rect(
                    side.left() + inset,
                    top + 39. + 5. * space,
                    width,
                    34. + 4. * space,
                )
            };
            // 短提示只在完整提示放不下时启用，清空按钮不与文字重叠。
            let hint = tr("搜索实例、版本");
            let span = ui
                .painter()
                .layout_no_wrap(hint.into(), face(14., false), MUTED)
                .size()
                .x;
            let edit = search_field_with_icons(
                ui,
                field,
                "library-search",
                &mut self.filter,
                if span + 72. > field.width() {
                    tr("搜索")
                } else {
                    hint
                },
                self.page == Page::Library && ui.is_enabled(),
                |ui, key, area, color| {
                    glyph(
                        ui,
                        if key == "search" {
                            "line-search"
                        } else {
                            "line-close"
                        },
                        area,
                        color,
                    )
                },
            );
            if focus {
                edit.request_focus();
            }
            if edit.changed() {
                self.sidebar.reveal = true;
                self.sidebar.last_click = None;
            }
            // 返程取景时只复用筛选文本，不接收失焦提交或收起搜索栏。
            submit = ui.is_enabled()
                && edit.lost_focus()
                && accepts_shortcuts(ui)
                && ui.input(|input| input.key_pressed(Key::Enter));
            if scene && ui.is_enabled() && edit.lost_focus() && self.filter.is_empty() && !focus {
                self.sidebar.scene_search = false;
            }
        }
        // 窄窗优先保留能滚动的实例区，角色布局不重复显示封面统计和工具。
        let list = if scene {
            // 搜索框展开、收起会改变可用行数，先交还控制权给外层按新高度重排。
            if was_expanded != (self.sidebar.scene_search || !self.filter.is_empty()) {
                self.sidebar.reveal = true;
                ui.ctx().request_discard("更新场景实例栏高度");
            }
            side.with_min_y(side.top() + scene_header(expanded))
        } else {
            let start = top + 85. + space * 11.;
            let footer = self.usage_footer(ui, side, start, style.step(ui));
            Rect::from_min_max(
                pos2(side.left() + inset - 4., start),
                pos2(side.right() - inset + 4., side.bottom() - footer),
            )
        };
        (list, submit, groups)
    }
}
