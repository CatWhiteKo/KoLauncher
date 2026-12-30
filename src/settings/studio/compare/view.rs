//! 同一条虚拟列表绘制左右两端。行号只属于本次计划，换实例、换方向或刷新后都会失效。
use super::*;

fn halves(row: Rect) -> (Rect, Rect) {
    // 中间始终留给换向、状态或勾选框。长文件名只在各自半行的裁剪区内省略。
    (
        row.with_max_x(row.center().x - 23.),
        row.with_min_x(row.center().x + 23.),
    )
}

fn description(item: &Instance) -> String {
    if item.loader.is_empty() {
        format!("{} · {}", item.version, t("原版", "Vanilla"))
    } else {
        format!("{} · {} {}", item.version, item.loader, item.loader_version)
    }
}

fn picker(
    ui: &mut Ui,
    area: Rect,
    lib: &Library,
    source: bool,
    choice: &mut Option<Instance>,
    opposite: Option<&Instance>,
    fixed: bool,
) -> bool {
    let role = if source {
        t("来源", "Source")
    } else {
        t("目标", "Target")
    };
    let label = choice.as_ref().map_or_else(
        || role.to_owned(),
        |item| format!("{role}   ·   {}", description(item)),
    );
    let caption = area.with_max_y(area.top() + 20.);
    line(ui, caption, &label, 13., false, MUTED, Align::Min);
    let value = area.with_min_y(caption.bottom() + 3.);
    let title = choice
        .as_ref()
        .map_or(t("选择实例", "Choose instance"), Instance::label);
    let tip = choice.as_ref().map_or_else(String::new, |item| {
        format!("{}\n{}\n{}", item.label(), item.id, description(item))
    });
    if fixed {
        middle_line(ui, value, title, 16., true, TEXT);
        ui.interact(
            area,
            ui.id().with(("compare-fixed", source)),
            Sense::hover(),
        )
        .on_hover_text(tip);
        return false;
    }
    // 选择器只列已登记且清醒的另一实例；两个同名实例仍可通过库标识和版本辨别。
    let mut pane = widgets::pane(ui, value, ("compare-end", source));
    let mut selected = None;
    combo(("compare-pick", source))
        .width(value.width())
        .truncate()
        .selected_text(title)
        .show_ui(&mut pane, |ui| {
            ui.set_width(value.width());
            for item in lib.instances.iter().filter(|item| {
                !item.sleeping()
                    && !item.uuid.is_empty()
                    && opposite.is_none_or(|other| other.uuid != item.uuid)
            }) {
                let text = format!("{}  ·  {}", item.label(), description(item));
                if ui
                    .add(Button::selectable(choice.as_ref() == Some(item), text).truncate())
                    .on_hover_text(format!(
                        "{}\n{}\n{}",
                        item.label(),
                        item.id,
                        description(item)
                    ))
                    .clicked()
                {
                    selected = Some(item.clone());
                    ui.close();
                }
            }
        })
        .response
        .on_hover_text(tip);
    if selected.is_some() && *choice != selected {
        *choice = selected;
        return true;
    }
    false
}

fn cell(ui: &Ui, area: Rect, entry: Option<&Entry>, pending: Option<&str>, replace: bool) {
    let Some(entry) = entry else {
        if let Some(destination) = pending {
            glyph(
                ui,
                "add",
                centered(area.left_center() + vec2(10., 0.), 15.),
                MINT,
            );
            widgets::path_line(
                ui,
                area.with_min_x(area.left() + 25.),
                destination,
                13.,
                MINT,
            );
        } else {
            line(
                ui,
                area,
                t("缺少", "Missing"),
                13.,
                false,
                MUTED,
                Align::Center,
            );
        }
        return;
    };
    // 首行标题与锁、启用状态共存。窄窗优先给标题和摘要留空间，详情悬停完整显示。
    let top = area.with_max_y(area.center().y);
    let mut end = top.right();
    for (visible, key) in [
        (entry.locked, "mod-lock"),
        (entry.active, "play"),
        (replace, "update"),
    ] {
        if visible && end - top.left() >= 55. {
            glyph(ui, key, centered(pos2(end - 9., top.center().y), 15.), MINT);
            end -= 21.;
        }
    }
    let start = if end - top.left() >= 118. {
        glyph(
            ui,
            entry.kind.tab().0,
            centered(top.left_center() + vec2(9., 0.), 17.),
            MUTED,
        );
        top.left() + 24.
    } else {
        top.left()
    };
    middle_line(
        ui,
        top.with_min_x(start).with_max_x(end),
        &entry.title,
        14.,
        true,
        TEXT,
    );
    // 字节数不会冒充模组版本；摘要始终从完整的本机 SHA-256 截取，可悬停核对全部 64 位。
    let bottom = area.with_min_y(area.center().y);
    let hash_width = (bottom.width() * 0.45).clamp(36., 108.);
    let split = bottom.right() - hash_width;
    let detail = if entry.kind == Kind::Mod {
        if entry.version.is_empty() {
            t("版本未知", "Unknown").to_owned()
        } else {
            entry.version.clone()
        }
    } else {
        size(entry.bytes)
    };
    widgets::path_line(ui, bottom.with_max_x(split - 6.), &detail, 13., MUTED);
    let length = if hash_width > 86. { 6 } else { 4 };
    let hash = hex::encode(&entry.digest[..length]);
    line(
        ui,
        bottom.with_min_x(split),
        &hash,
        12.,
        false,
        if replace { AMBER } else { MUTED },
        Align::Max,
    );
}

fn detail(ui: &mut Ui, role: &str, entry: &Entry) {
    ui.label(RichText::new(format!("{role}  ·  {}", entry.path)).strong());
    let mut values = vec![entry.kind.tab().1.to_owned(), size(entry.bytes)];
    if entry.kind == Kind::Mod {
        values.push(if entry.version.is_empty() {
            t("版本未知", "Unknown version").into()
        } else {
            entry.version.clone()
        });
    }
    if entry.locked {
        values.push(t("已锁定", "Locked").into());
    }
    if entry.active {
        values.push(t("已启用或被引用", "Enabled or referenced").into());
    } else if entry.kind == Kind::Mod {
        values.push(t("已停用", "Disabled").into());
    }
    ui.label(values.join("  ·  "));
    if !entry.ids.is_empty() {
        // 多组件归档的全部声明仍用于冲突检查；悬停区只列有限的名称，避免异常声明撑满窗口。
        let mut ids = entry
            .ids
            .iter()
            .take(6)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        if entry.ids.len() > 6 {
            ids.push_str("…");
        }
        ui.add(Label::new(ids).wrap());
    }
    ui.add(
        Label::new(RichText::new(format!("SHA-256  {}", hex::encode(entry.digest))).small()).wrap(),
    );
}

fn draw_row(ui: &mut Ui, plan: &Plan, index: usize, selected: &mut BTreeSet<usize>, review: bool) {
    let row = &plan.rows[index];
    let (left, right) = plan.sides(row);
    let area = widgets::slot(ui, 56.);
    let selectable = row.action.allowed() && !review;
    let sense = if selectable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let key = (
        "compare-row",
        &plan.source.item.uuid,
        &plan.target.item.uuid,
        index,
        review,
    );
    let mut response = ui.interact(area, ui.id().with(key), sense);
    if selectable {
        response = response.on_hover_cursor(CursorIcon::PointingHand);
        if response.clicked() && !selected.remove(&index) {
            selected.insert(index);
        }
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::Checkbox,
                ui.is_enabled(),
                selected.contains(&index),
                &row.search,
            )
        });
    }
    let checked = selected.contains(&index);
    liquid::rail_item(ui, &response, area, checked && !review);
    let (first, second) = halves(area.shrink2(vec2(7., 4.)));
    cell(ui, first, left, None, false);
    let destination = left
        .filter(|_| row.action.allowed())
        .map(Entry::destination);
    cell(
        ui,
        second,
        right,
        destination.as_deref(),
        row.action == Action::Replace,
    );
    // 仅可执行项有复选框；阻止原因占用同一个中间槽，整行均可查看具体原因和真实文件名。
    if selectable {
        crate::app::checkbox(
            ui,
            response.id,
            area.center(),
            checked,
            false,
            response.hovered(),
        );
    } else {
        let (mark, tint) = match row.action {
            Action::Add | Action::Replace => ("forward", MINT),
            Action::Same => ("check", MUTED),
            Action::State => ("both-sides", MUTED),
            Action::RightOnly => ("shield", MUTED),
            Action::Locked => ("mod-lock", AMBER),
            Action::Active => ("play", AMBER),
            Action::Folder => ("folder", MUTED),
            _ => ("notice", AMBER),
        };
        glyph(ui, mark, centered(area.center(), 18.), tint);
    }
    response.on_hover_ui(|ui| {
        ui.set_max_width(380.);
        ui.colored_label(
            if row.action.allowed() { MINT } else { AMBER },
            row.action.label(),
        );
        if let Some(entry) = left {
            detail(ui, t("来源", "Source"), entry);
        }
        if let Some(entry) = right {
            detail(ui, t("目标", "Target"), entry);
        } else if let Some(path) = destination {
            ui.label(format!("{}  ·  {path}", t("目标", "Target")));
        }
    });
}

impl Panel {
    fn reset(&mut self) {
        self.plan = None;
        self.selected.clear();
        self.receipt = None;
        self.filter = 0;
        self.query.clear();
        self.review = false;
        self.identical = false;
    }

    fn choose(&mut self, ui: &mut Ui, lib: &Library) {
        if self.task.is_none() {
            // 不让重名的替换实例继承旧授权；即使 ID 未改，只要组件、目录、休眠或 UUID 改变就清空预览。
            let stale = |item: &Instance| item.sleeping() || lib.instance(&item.id) != Some(item);
            if self.source.as_ref().is_some_and(stale) || self.target.as_ref().is_some_and(stale) {
                self.source = None;
                self.target = None;
                self.reset();
            }
            if self.source.is_none() && self.target.is_none() {
                self.source = lib
                    .instance(lib.default_instance_id())
                    .filter(|item| !item.sleeping() && !item.uuid.is_empty())
                    .cloned();
            }
        }
        let area = widgets::slot(ui, 56.);
        let fixed = self.review || self.task.is_some();
        let (left, right) = halves(area);
        let picked_left = picker(
            ui,
            left,
            lib,
            true,
            &mut self.source,
            self.target.as_ref(),
            fixed,
        );
        let picked_right = picker(
            ui,
            right,
            lib,
            false,
            &mut self.target,
            self.source.as_ref(),
            fixed,
        );
        let swap = centered(area.center() + vec2(0., 10.), 34.);
        if fixed {
            glyph(ui, "forward", centered(swap.center(), 18.), MINT);
        } else if widgets::tool(
            ui,
            swap,
            "area-swap",
            t("交换来源和目标", "Swap source and target"),
            Tone::Tab,
            self.source.is_some() && self.target.is_some(),
        ) {
            std::mem::swap(&mut self.source, &mut self.target);
            self.reset();
        } else if picked_left || picked_right {
            self.reset();
        }
    }

    fn start(&mut self, ctx: &Context, lib: &Library) {
        let (Some(source), Some(target)) = (self.source.clone(), self.target.clone()) else {
            return;
        };
        let root = lib.root.clone();
        self.reset();
        self.task = Some(Task::start(
            ctx,
            t("读取两端实例", "Reading both instances"),
            move |job| Plan::compare(&root, source, target, job).map(Outcome::Preview),
        ));
    }

    fn filtered(&self, plan: &Plan) -> Vec<usize> {
        // 核对阶段忽略搜索条件，完整列出跨分类勾选的全部项目，杜绝提交不可见的隐藏选择。
        if self.review {
            return self.selected.iter().copied().collect();
        }
        let query = self.query.trim().to_lowercase();
        let category = self
            .filter
            .checked_sub(1)
            .and_then(|index| Kind::ALL.get(index));
        plan.rows
            .iter()
            .enumerate()
            .filter_map(|(position, row)| {
                if (!self.identical && row.action == Action::Same) || !row.search.contains(&query) {
                    return None;
                }
                let (left, right) = plan.sides(row);
                let entry = left.or(right)?;
                category
                    .is_none_or(|kind| *kind == entry.kind)
                    .then_some(position)
            })
            .collect()
    }

    fn filters(&mut self, ui: &mut Ui) -> bool {
        let tabs = [
            ("grid", t("全部", "All")),
            Kind::Mod.tab(),
            Kind::Config.tab(),
            Kind::Resource.tab(),
            Kind::Shader.tab(),
        ];
        widgets::tabs(ui, &tabs, &mut self.filter);
        let row = widgets::slot(ui, 34.);
        let refresh = centered(row.right_center() - vec2(17., 0.), 34.);
        let reveal = refresh.translate(vec2(-40., 0.));
        let field = row.with_max_x(reveal.left() - 8.);
        search(
            ui,
            field,
            "compare-filter",
            &mut self.query,
            t("搜索名称、版本或路径", "Search name, version or path"),
        );
        self.query.truncate(self.query.floor_char_boundary(256));
        let toggle = if self.identical {
            t("仅差异", "Differences only")
        } else {
            t("显示相同项", "Include identical items")
        };
        if btn(
            ui,
            reveal,
            "area-eye",
            "",
            toggle,
            if self.identical {
                Tone::Active
            } else {
                Tone::Tab
            },
        )
        .clicked()
        {
            self.identical = !self.identical;
        }
        widgets::tool(
            ui,
            refresh,
            "refresh",
            t("重新对比", "Refresh comparison"),
            Tone::Tab,
            true,
        )
    }

    fn selection(&mut self, ui: &mut Ui, visible: &[usize]) {
        let Some(plan) = &self.plan else { return };
        let available: Vec<_> = visible
            .iter()
            .copied()
            .filter(|index| plan.rows[*index].action.allowed())
            .collect();
        let count = available
            .iter()
            .filter(|index| self.selected.contains(*index))
            .count();
        let all = count > 0 && count == available.len();
        let row = widgets::slot(ui, 34.);
        let right = row.with_min_x(row.right() - 130.);
        let target = row.with_max_x(right.left() - 8.);
        let toggle = hit(
            ui,
            target,
            "compare-select-all",
            t(
                "全选或取消当前筛选中可同步的文件",
                "Toggle all eligible files in these results",
            ),
        );
        if toggle.clicked() {
            for index in &available {
                if all {
                    self.selected.remove(index);
                } else {
                    self.selected.insert(*index);
                }
            }
        }
        crate::app::checkbox(
            ui,
            toggle.id,
            target.left_center() + vec2(15., 0.),
            count > 0,
            count > 0 && !all,
            toggle.hovered(),
        );
        let caption = format!(
            "{} / {}  ·  {} {}",
            count,
            available.len(),
            visible.len(),
            t("项", "shown")
        );
        line(
            ui,
            target.with_min_x(target.left() + 33.),
            &caption,
            13.,
            false,
            MUTED,
            Align::Min,
        );
        let mut submit = widgets::pane(ui, right, "compare-next");
        if self.selected.is_empty() || self.selected.len() > MAX_CHANGES {
            submit.disable();
        }
        let label = format!("{} ({})", t("核对", "Review"), self.selected.len());
        if btn(&submit, right, "forward", &label, "", Tone::Active)
            .on_disabled_hover_text(t("请勾选 1 至 1024 项。", "Select 1 to 1,024 items."))
            .clicked()
        {
            self.review = true;
        }
        let omitted = plan.source.omitted + plan.target.omitted;
        if omitted > 0 {
            hint(
                ui,
                format!(
                    "{} {omitted}",
                    t(
                        "已跳过私密、过大或不支持的配置：",
                        "Private, large or unsupported configs skipped:"
                    )
                ),
            );
        }
    }

    fn confirm(&mut self, ui: &mut Ui, busy: bool) -> bool {
        let Some(plan) = &self.plan else { return false };
        let mut replaced = 0;
        let mut bytes = 0;
        let mut mods = false;
        for index in &self.selected {
            let row = &plan.rows[*index];
            replaced += usize::from(row.action == Action::Replace);
            if let Some(entry) = plan.sides(row).0 {
                bytes += entry.bytes;
                mods |= entry.kind == Kind::Mod;
            }
        }
        let added = self.selected.len() - replaced;
        let mut submit = false;
        ui.horizontal_wrapped(|ui| {
            if icon(ui, "back", t("返回勾选", "Back to selection")).clicked() {
                self.review = false;
            }
            ui.label(format!(
                "{} {added}   ·   {} {replaced}   ·   {}",
                t("新增", "Add"),
                t("替换", "Replace"),
                size(bytes)
            ));
            ui.add_enabled_ui(!busy && self.review, |ui| {
                submit = button(ui, "shield", t("备份并同步", "Back up and sync"), true).clicked();
            });
        });
        if busy {
            ui.colored_label(
                AMBER,
                t(
                    "请先退出游戏并等待文件任务完成。",
                    "Exit the game and wait for file operations to finish.",
                ),
            );
        }
        if mods {
            hint(
                ui,
                t(
                    "模组以停用状态写入。请核对来源和依赖后再启用。",
                    "Mods will be disabled. Verify their source and dependencies before enabling.",
                ),
            );
        }
        hint(
            ui,
            t(
                "先为目标创建完整快照。可从目标实例历史还原，未选中的文件不变。",
                "A full snapshot is saved in the target’s history first. Unselected files stay unchanged.",
            ),
        );
        submit && !busy
    }

    pub(in crate::settings::studio) fn show(
        &mut self,
        ui: &mut Ui,
        lib: &Library,
        busy: bool,
    ) -> bool {
        ui.spacing_mut().item_spacing.y = 6.;
        let origin = ui.cursor().top();
        self.choose(ui, lib);
        if let Some(task) = &self.task {
            working(ui, task);
            return false;
        }
        if let Some((count, created)) = self.receipt {
            let mut backups = false;
            ui.horizontal_wrapped(|ui| {
                backups = icon(
                    ui,
                    "history",
                    t("在备份中心恢复为新实例", "Restore as new in Backup center"),
                )
                .clicked();
                ui.colored_label(
                    MINT,
                    format!(
                        "{} {count}  ·  {} {created:.0}",
                        t("已同步", "Synced"),
                        t("同步前快照", "Pre-sync snapshot")
                    ),
                );
            });
            if backups {
                return true;
            }
        }
        if self.plan.is_none() {
            let enough = lib
                .instances
                .iter()
                .filter(|item| !item.sleeping() && !item.uuid.is_empty())
                .take(2)
                .count()
                == 2;
            if !enough {
                hint(
                    ui,
                    t(
                        "需要两个未休眠的实例。",
                        "Two awake instances are required.",
                    ),
                );
            } else {
                ui.add_enabled_ui(self.source.is_some() && self.target.is_some(), |ui| {
                    if button(ui, "inspect", t("对比实例", "Compare instances"), true).clicked()
                    {
                        self.start(ui.ctx(), lib);
                    }
                });
                hint(
                    ui,
                    t(
                        "对比本机模组、可识别配置、资源包和光影。不会显示配置内容。",
                        "Compare local mods, recognized configs, resource packs and shaders. Config values stay private.",
                    ),
                );
            }
            return false;
        }

        // 先显示所有已选项目再允许写入。启动、授权、结束整理和其他文件任务均通过原有占用路由拦截。
        let review = self.review;
        if review {
            if self.confirm(ui, busy)
                && let Some(plan) = self.plan.take()
            {
                let selected = std::mem::take(&mut self.selected);
                let root = lib.root.clone();
                self.review = false;
                self.task = Some(Task::start(
                    ui.ctx(),
                    t("准备同步", "Preparing sync"),
                    move |job| transaction::execute(&root, plan, selected, job),
                ));
                return false;
            }
        } else if self.filters(ui) {
            self.start(ui.ctx(), lib);
            return false;
        }
        let Some(plan) = &self.plan else { return false };
        let visible = self.filtered(plan);
        if !review {
            self.selection(ui, &visible);
        }
        if self.review != review {
            // 外层矮窗滚动条回到方向标题，而不是把刚出现的确认区推到视口上方。
            ui.scroll_to_rect(rect(ui.min_rect().left(), origin, 1., 1.), Some(Align::Min));
            ui.ctx().request_repaint();
            return false;
        }
        let plan = self.plan.as_ref().expect("有效的比较计划");
        if visible.is_empty() {
            if plan.rows.is_empty() {
                hint(
                    ui,
                    t(
                        "两端都没有可比较的文件。",
                        "No comparable files in either instance.",
                    ),
                );
            } else if self.filter == 0 && self.query.trim().is_empty() && !self.identical {
                ui.colored_label(
                    MINT,
                    format!(
                        "{}  ·  {}",
                        t("可比较内容一致", "Compared files match"),
                        plan.rows.len()
                    ),
                );
            } else {
                hint(ui, t("当前筛选没有匹配项。", "No matches for this filter."));
            }
            return false;
        }
        // 保持一套滚动位置，长列表只布局可见行。超矮时由外层工具页滚动，避免挤掉确认操作。
        let max_height = (ui.clip_rect().height() - (ui.cursor().top() - origin) - 8.).max(168.);
        ui.spacing_mut().item_spacing.y = 3.;
        ScrollArea::vertical()
            .id_salt(("comparison", review, self.filter, self.identical))
            .max_height(max_height)
            .auto_shrink([false, true])
            .show_rows(ui, 56., visible.len(), |ui, range| {
                for position in range {
                    draw_row(ui, plan, visible[position], &mut self.selected, review);
                }
            });
        false
    }
}
