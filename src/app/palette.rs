//! 命令面板只产生一次导航意图。使用启动器的原有入口提交草稿、校验实例和启动游戏。
use super::*;
use crate::settings::{self, Page as Tab};

fn t(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

enum Command {
    Select(String),
    Start,
    Trial,
    Hibernate,
    Folder,
    Add,
    Packs(Source),
    Settings(bool, Tab),
    Mod(String),
    Profiles,
    Activity,
    Worlds,
    Server,
    Rooms,
    Storage,
}

struct Row {
    icon: &'static str,
    label: String,
    hint: String,
    index: String,
    action: Command,
}

#[derive(Default)]
pub(super) struct Palette {
    target: Option<Instance>,
    // 只为同名实例记录辨识信息，选择行和底部当前目标共用同一份分组与真实路径。
    locations: HashMap<String, String>,
    rows: Vec<Row>,
    query: String,
    // 面板关闭前只向 rows 末尾追加，原始下标就是本次搜索期间稳定的命令身份。
    selected_row: Option<usize>,
    focus: bool,
    composing: bool,
    loading: Option<Task<Vec<(String, String, String)>>>,
    searched: bool,
    failed: bool,
}

impl Palette {
    fn add(&mut self, icon: &'static str, label: &str, hint: &str, action: Command) {
        self.add_indexed(icon, label, hint, "", action);
    }

    // 行尾只显示有助于区分目标的信息。当前实例名、模组别名等隐式关键词仍参与组合搜索。
    fn add_indexed(
        &mut self,
        icon: &'static str,
        label: &str,
        hint: &str,
        keywords: &str,
        action: Command,
    ) {
        let mut index = format!("{label} {hint} {keywords}").to_lowercase();
        // 同名实例既可按分组筛选，也可直接粘贴路径搜索，不改变按标题匹配的优先级。
        if let Command::Select(uuid) = &action
            && let Some(location) = self.locations.get(uuid)
        {
            index.push(' ');
            index.push_str(&location.to_lowercase());
        }
        self.rows.push(Row {
            icon,
            label: label.into(),
            hint: hint.into(),
            index,
            action,
        });
    }

    fn target_for(app: &Launcher) -> Option<&Instance> {
        // 右键打开的实例设置有明确作用域。其他页面只能沿用侧栏可见的选择，不能回退到筛选前的目标。
        let scope = app
            .settings
            .page_scope()
            .filter(|scope| !scope.is_empty())
            .or_else(|| (!app.sidebar.filtered_out).then_some(app.current.as_str()))?;
        app.lib.instance(scope)
    }

    fn new(app: &Launcher) -> Self {
        let target = Self::target_for(app).cloned();
        let mut panel = Self {
            focus: true,
            ..Self::default()
        };
        // 休眠时只提供恢复相关操作，保留启动入口供键盘用户直接唤醒并进入游戏。
        let editable = target.as_ref().filter(|item| !item.sleeping() && !app.history_busy(&item.id));
        if let Some(item) = editable {
            // 常用操作共享底部的作用域，不按字符串相等去重，避免误隐藏同名的文件或来源。
            panel.add_indexed(
                "camera",
                t("截图画廊", "Screenshot gallery"),
                "",
                item.label(),
                Command::Settings(true, Tab::Screenshots),
            );
            panel.add_indexed(
                "folder",
                t("游戏目录", "Game folder"),
                "",
                item.label(),
                Command::Folder,
            );
            if !app.instance_busy(item) && app.transfer.is_none() {
                panel.add_indexed(
                    "mods",
                    t("模组方案", "Mod profiles"),
                    "",
                    item.label(),
                    Command::Profiles,
                );
            }
        }
        if let Some(item) = &target {
            if app.can_launch(item) {
                panel.add_indexed(
                    "play",
                    if item.sleeping() {
                        crate::locale::tr("唤醒并启动")
                    } else {
                        t("启动游戏", "Launch game")
                    },
                    "",
                    item.label(),
                    Command::Start,
                );
                if !item.sleeping() {
                    panel.add_indexed("java", super::trial::title(), "", item.label(), Command::Trial);
                }
            }
            if app.can_hibernate(item) {
                let (icon, label) = if item.sleeping() {
                    ("sunrise", "仅唤醒")
                } else {
                    ("moon", "休眠实例")
                };
                panel.add_indexed(
                    icon,
                    crate::locale::tr(label),
                    "",
                    item.label(),
                    Command::Hibernate,
                );
            }
        }
        panel.add(
            "add",
            t("添加实例", "New instance"),
            "Minecraft",
            Command::Add,
        );
        panel.add(
            "clock",
            t("启动性能分析", "Launch performance"),
            t("本机统计", "Activity"),
            Command::Activity,
        );
        panel.add(
            "folder",
            t("存储空间", "Storage"),
            t("清理缓存", "Recycle cache"),
            Command::Storage,
        );
        panel.add("world-map", t("全部世界", "All worlds"),
            t("存档、地图预览与世界统计", "Saves, map and statistics"), Command::Worlds);
        panel.add("server", t("本地服务端", "Local server"),
            t("管理、创建与启动服务端", "Manage, create and start servers"), Command::Server);
        panel.add("globe", t("邀请码联机", "Multiplayer"),
            t("创建或加入公网房间", "Host or join a room"), Command::Rooms);
        for (source, name) in [
            (Source::Modrinth, "Modrinth"),
            (Source::CurseForge, "CurseForge"),
            (Source::Ftb, "FTB"),
        ] {
            panel.add(
                "package",
                name,
                t("整合包", "Modpacks"),
                Command::Packs(source),
            );
        }
        // 按实际显示名统计重复项，避免为每一行重新遍历全库。即使版本和分组相同，路径也能区分目标。
        let mut counts = HashMap::new();
        for item in &app.lib.instances {
            *counts.entry(item.label()).or_insert(0_usize) += 1;
        }
        for item in &app.lib.instances {
            if counts[item.label()] > 1 {
                let group = &app.lib.placement(item).group;
                let location = if group.is_empty() {
                    item.path.display().to_string()
                } else {
                    format!("{group} · {}", item.path.display())
                };
                panel.locations.insert(item.uuid.clone(), location);
            }
            let detail = format!(
                "{} · {} {}",
                t("实例", "Instance"),
                item.version,
                item.loader
            );
            panel.add(
                "chest",
                item.label(),
                &detail,
                Command::Select(item.uuid.clone()),
            );
        }
        for local in [true, false] {
            if local && editable.is_none() {
                continue;
            }
            for page in settings::pages(local) {
                // 截图画廊已在常用操作中置顶，不再列第二个同目标入口。
                if page == Tab::Screenshots {
                    continue;
                }
                let (icon, label) = page.item();
                let hint = if page == Tab::Servers {
                    t("实例设置 · 局域网", "Instance settings · LAN")
                } else if local {
                    t("实例设置", "Instance settings")
                } else {
                    t("全局设置", "Global settings")
                };
                panel.add(icon, label, hint, Command::Settings(local, page));
            }
        }
        panel.target = target;
        panel
    }

    fn matching_rows(&self) -> Vec<usize> {
        // 只排序视图中的下标，不移动命令本身；异步补入更精确的标题时原有行身份不变。
        let needle = self.query.trim().to_lowercase();
        let mut matches: Vec<_> = self.rows.iter().enumerate()
            .filter(|(_, row)| needle.split_whitespace().all(|word| row.index.contains(word)))
            .map(|(index, _)| index)
            .collect();
        if !needle.is_empty() {
            matches.sort_by_cached_key(|&index| {
                let title = self.rows[index].label.to_lowercase();
                (title != needle, !title.starts_with(&needle), !title.contains(&needle))
            });
        }
        matches
    }

    fn navigate(&mut self, matches: &[usize], up: bool, down: bool) -> usize {
        // 先按原命令恢复在新列表的位置，再处理本帧方向键；回车与高亮始终读取同一个身份。
        let mut position = self.selected_row
            .and_then(|selected| matches.iter().position(|&index| index == selected))
            .unwrap_or(0);
        if up {
            position = position.checked_sub(1).unwrap_or(matches.len().saturating_sub(1));
        }
        if down {
            position = (position + 1) % matches.len().max(1);
        }
        self.selected_row = matches.get(position).copied();
        position
    }

    fn footer(&self, ui: &mut Ui) {
        // 从右向左按实际字宽预留整组按键。窄窗先让出方向键说明，Esc 始终独占最右侧。
        let mut scope = ui.allocate_space(vec2(ui.available_width(), 26.)).1;
        let limit = scope.right() - (scope.width() * 0.55).min(270.);
        for (caption, arrows) in [
            (t("Esc 关闭", "Esc Close"), false),
            (t("Enter 打开", "Enter Open"), false),
            (t("选择", "Select"), true),
        ] {
            let text = ui
                .painter()
                .layout_no_wrap(caption.into(), face(13., false), MUTED);
            let start = scope.right() - text.size().x - if arrows { 32. } else { 0. };
            if start < limit {
                break;
            }
            let position = Align2::RIGHT_CENTER.align_size_within_rect(text.size(), scope);
            ui.painter().galley(position.min, text, MUTED);
            if arrows {
                glyph(
                    ui,
                    "up",
                    centered(pos2(start + 6., scope.center().y), 13.),
                    MUTED,
                );
                glyph(
                    ui,
                    "down",
                    centered(pos2(start + 20., scope.center().y), 13.),
                    MUTED,
                );
            }
            scope.max.x = start - 15.;
        }
        // 异步状态也只占左侧一个图标位，加载失败时仍能看清当前作用域并使用键盘。
        if self.loading.is_some() || self.failed {
            let status = centered(scope.left_center() + vec2(10., 0.), 18.);
            if self.failed {
                glyph(ui, "notice", status, AMBER);
                ui.interact(status, ui.id().with("palette-mod-error"), Sense::hover())
                    .on_hover_text(t("无法读取模组", "Mods unavailable"));
            } else {
                Spinner::new().color(MINT).paint_at(ui, status);
            }
            scope.min.x += 25.;
        }
        if let Some(item) = &self.target {
            // 同名目标保留组名与路径尾段；无论是否省略，都可悬停核对完整作用域。
            let target = match self.locations.get(&item.uuid) {
                Some(location) => format!("{} · {location}", item.label()),
                None => item.label().to_owned(),
            };
            glyph(
                ui,
                "chest",
                centered(scope.left_center() + vec2(10., 0.), 18.),
                MINT,
            );
            middle_line(
                ui,
                scope.with_min_x(scope.left() + 25.),
                &target,
                14.,
                false,
                MINT,
            );
            ui.interact(scope, ui.id().with("palette-scope"), Sense::hover())
                .on_hover_text(format!("{} · {target}", t("当前实例", "Current instance")));
        }
    }

    fn show(&mut self, ctx: &Context, root: &Path) -> (bool, Option<usize>) {
        let mut chosen = None;
        let result = dialogs::modal("command-palette").show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.set_width((screen.width() - 80.).clamp(230., 580.));
            let slot = ui.allocate_space(vec2(ui.available_width(), 38.)).1;
            // 单行输入框会优先处理方向键和回车，先将这三个按键留给结果列表。
            // 输入法选词期间，同帧的回车和上下键属于候选框。提交汉字时不能误启动游戏。
            let mut ime = self.composing;
            ui.input(|i| {
                for event in &i.events {
                    match event {
                        Event::Ime(ImeEvent::Preedit(value)) => {
                            self.composing = !value.is_empty();
                            ime = true;
                        }
                        Event::Ime(ImeEvent::Commit(_)) => {
                            self.composing = false;
                            ime = true;
                        }
                        Event::Ime(ImeEvent::Disabled) => self.composing = false,
                        _ => {}
                    }
                }
            });
            if !ime && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                ui.close();
                return;
            }
            let (up, down, accept) = ui.input_mut(|i| {
                if ime {
                    return (false, false, false);
                }
                (
                    i.consume_key(Modifiers::NONE, Key::ArrowUp),
                    i.consume_key(Modifiers::NONE, Key::ArrowDown),
                    i.consume_key(Modifiers::NONE, Key::Enter),
                )
            });
            let response = search(
                ui,
                slot,
                "palette-filter",
                &mut self.query,
                // 作用域只在底栏出现；没有可读取的实例时也不提示搜索已安装模组。
                if self.target.as_ref().is_some_and(|item| !item.sleeping()) {
                    t(
                        "搜索实例、已安装模组、设置和操作",
                        "Search instances, installed mods, settings and actions",
                    )
                } else {
                    t(
                        "搜索实例、设置和操作",
                        "Search instances, settings and actions",
                    )
                },
            );
            if self.focus {
                response.request_focus();
                self.focus = false;
            }
            if ime && !self.composing && !response.has_focus() {
                response.request_focus();
            }
            if response.changed() {
                // 新查询从最佳匹配重新开始，不能继承上一个搜索词下的选择。
                self.selected_row = None;
            }
            // 只有真正输入搜索词才读取当前实例的模组，离开面板由 Task 自动取消。
            if !self.composing
                && !self.query.trim().is_empty()
                && !self.searched
                && let Some(item) = &self.target
                && !item.sleeping()
            {
                self.searched = true;
                let root = root.to_owned();
                let target = item.target();
                self.loading = Some(Task::start(ctx, "搜索已安装模组", move |job| {
                    packs::managed::search_titles(&root, &target, job)
                }));
            }
            let previous_len = self.rows.len();
            if let Some(result) = Task::take(&mut self.loading) {
                match result {
                    Ok(files) => {
                        for (name, file, search) in files {
                            // 隐藏的作者、拼音、标签只参与匹配，不影响跳转使用的真实文件名。
                            self.add_indexed(
                                "mods",
                                &name,
                                &file,
                                &search,
                                Command::Mod(file.clone()),
                            );
                        }
                    }
                    Err(e) => {
                        self.failed = true;
                        eprintln!("无法读取当前实例模组，{e:#}");
                    }
                }
            }
            let matches = self.matching_rows();
            let cursor = self.navigate(&matches, up, down);
            if accept {
                chosen = self.selected_row;
            }
            let mut height = (screen.height() - 175.).clamp(95., 350.);
            if scene::active() {
                // 首次展开时只展示完整的命令行，避免下一条的图标从底部分隔线上方露出一截。
                let gap = ui.spacing().item_spacing.y;
                let step = 40. + gap;
                height = ((height + gap) / step).floor() * step - gap;
            }
            let mut scroll = ScrollArea::vertical()
                .max_height(height)
                .auto_shrink([false, false]);
            // 虚拟列表的目标行可能尚未绘制，键盘移动时显式更新滚动偏移。
            if up || down || response.changed() || self.rows.len() != previous_len {
                scroll = scroll.vertical_scroll_offset(
                    ((cursor as f32) * (40. + ui.spacing().item_spacing.y) - height * 0.45)
                        .max(0.),
                );
            }
            let list = scroll.show_rows(ui, 40., matches.len(), |ui, range| {
                for pos in range {
                    let index = matches[pos];
                    let row = &self.rows[index];
                    let area = ui.allocate_space(vec2(ui.available_width(), 40.)).1;
                    let location = match &row.action {
                        Command::Select(uuid) => self.locations.get(uuid),
                        _ => None,
                    };
                    let mut tip = row.label.clone();
                    if !row.hint.is_empty() {
                        tip.push_str("  ·  ");
                        tip.push_str(&row.hint);
                    }
                    if let Some(location) = location {
                        tip.push('\n');
                        tip.push_str(location);
                    }
                    let r = hit(
                        ui,
                        area,
                        ("command", index),
                        &tip,
                    );
                    let selected = pos == cursor;
                    // 键盘选中和实例索引使用同一根短线；鼠标只悬停时不抢走键盘游标。
                    if scene::active() {
                        let amount = liquid::ease(ui.ctx(), r.id.with("command-selected"), selected);
                        row_highlight(ui, r.id, area, r.hovered() && !selected, HOVER);
                        scene::selected(ui, area, amount);
                    } else {
                        row_highlight(
                            ui,
                            r.id,
                            area,
                            r.hovered() || selected,
                            if selected { SELECTED } else { HOVER },
                        );
                    }
                    glyph(
                        ui,
                        row.icon,
                        centered(area.left_center() + vec2(20., 0.), 19.),
                        if selected { MINT } else { MUTED },
                    );
                    // 同名时把路径单列在第二行，保留首尾并允许悬停查看全文，不挤占标题和版本的宽度。
                    let split = if row.hint.is_empty() {
                        area.right() - 5.
                    } else {
                        area.left() + area.width() * 0.62
                    };
                    let area = if let Some(location) = location {
                        let path_area = area.with_min_x(area.left() + 40.).with_max_x(area.right() - 10.)
                            .with_min_y(area.top() + 21.);
                        middle_line(ui, path_area, location, 12., false, MUTED);
                        area.with_max_y(path_area.top())
                    } else {
                        area
                    };
                    line(
                        ui,
                        area.with_min_x(area.left() + 40.).with_max_x(split - 5.),
                        &row.label,
                        15.,
                        false,
                        TEXT,
                        Align::Min,
                    );
                    if !row.hint.is_empty() {
                        line(
                            ui,
                            area.with_min_x(split).with_max_x(area.right() - 10.),
                            &row.hint,
                            13.,
                            false,
                            MUTED,
                            Align::Max,
                        );
                    }
                    if r.clicked() {
                        chosen = Some(index);
                    }
                }
            });
            // 空结果沿用列表的高度，输入与清空查询时不把底部按键推到下一行。
            if matches.is_empty() {
                line(
                    ui,
                    list.inner_rect,
                    t("没有匹配项", "No matches"),
                    14.,
                    false,
                    MUTED,
                    Align::Center,
                );
            }
            ui.separator();
            self.footer(ui);
        });
        (result.should_close(), chosen)
    }
}

impl Launcher {
    pub(super) fn open_palette(&mut self) {
        if self.sleep_request.is_some() || self.login.is_some() || self.closing || self.wardrobe.writing() || self.palette.is_some()
        {
            return;
        }
        self.palette = Some(Palette::new(self));
        self.ctx.request_repaint();
    }

    pub(super) fn show_palette(&mut self, ctx: &Context) {
        let Some(mut palette) = self.palette.take() else {
            return;
        };
        if self.login.is_some()
            || self.closing
            || !self.warnings.is_empty()
            || !self.diagnoses.is_empty()
            // 快捷键早于本帧侧栏布局。筛选或扫描使旧目标失效时关闭面板，不把回车转交给其他命令。
            || palette.target.as_ref().is_some_and(|item| Palette::target_for(self) != Some(item))
        {
            return;
        }
        let (close, choice) = palette.show(ctx, &self.lib.root);
        if close {
            return;
        }
        if let Some(index) = choice {
            let command = palette.rows.swap_remove(index).action;
            let result = self.execute_command(command, palette.target);
            self.report(result);
            ctx.request_repaint();
        } else {
            self.palette = Some(palette);
        }
    }

    fn execute_command(&mut self, command: Command, target: Option<Instance>) -> Result<()> {
        // 来自面板的操作和鼠标点击执行同样的身份校验，防止搜索期间目录被移走或替换。
        let item = || {
            target
                .as_ref()
                .filter(|i| self.lib.instance(&i.id) == Some(i))
                .context("实例已变化，请重新搜索。")
        };
        match command {
            Command::Hibernate => self.request_hibernation(item()?),
            Command::Folder => {
                self.folder(&item()?.game_dir());
            }
            Command::Start => {
                self.start_play(item()?.clone())?;
            }
            Command::Trial => self.open_trial(item()?.clone(), false),
            Command::Settings(local, page) => {
                let id = if local {
                    item()?.id.clone()
                } else {
                    String::new()
                };
                self.open_settings(&id, Some(page));
            }
            Command::Activity => {
                self.studio.open_activity(
                    target.as_ref().map_or("", |item| &item.uuid),
                    crate::settings::studio::ActivityTarget::Performance,
                );
                self.open_settings("", Some(Tab::Studio));
            }
            Command::Worlds => {
                self.studio.open_worlds();
                self.open_settings("", Some(Tab::Studio));
            }
            Command::Storage => {
                self.settings.open_storage(&self.ctx, &mut self.lib)?;
            }
            action => {
                let selected = match &action {
                    Command::Select(uuid) => Some(
                        self.lib
                            .instances
                            .iter()
                            .find(|i| &i.uuid == uuid)
                            .context("实例已移除。")?
                            .clone(),
                    ),
                    Command::Mod(_) | Command::Profiles => {
                        let instance = item()?.clone();
                        let access = self.instance_access(&instance);
                        let allowed = match action {
                            Command::Mod(_) => access.can_add(),
                            _ => !access.busy(),
                        };
                        ensure!(
                            allowed && !self.history_busy(&instance.id),
                            "实例正在使用中。"
                        );
                        Some(instance)
                    }
                    _ => None,
                };
                self.settings.leave_page(&mut self.lib)?;
                if self.wardrobe.open {
                    self.close_wardrobe();
                }
                if let Some(item) = selected {
                    self.clear_instance_filters();
                    self.select_instance(&item.id);
                    if matches!(action, Command::Mod(_) | Command::Profiles) {
                        self.open_mods(&item);
                        if let Some(work) = &mut self.mods {
                            if let Command::Mod(file) = action {
                                work.installed.focus_file(file);
                            } else {
                                work.installed.request_profiles = true;
                            }
                        }
                    } else {
                        self.switch(Page::Library);
                    }
                } else if matches!(action, Command::Rooms) {
                    self.switch(Page::Rooms);
                } else if matches!(action, Command::Server) {
                    // 命令面板与主导航进入同一管理页，先提交可能打开的设置草稿。
                    self.switch(Page::Servers);
                } else if let Command::Packs(source) = action {
                    self.switch(Page::Packs(source));
                } else {
                    self.switch(Page::Vanilla);
                }
            }
        }
        Ok(())
    }
}

#[test]
fn palette_keeps_selection_when_mod_titles_arrive() {
    // 先用方向键选中第二个实例，再模拟异步模组精确命中插到首位。回车仍应交给该实例。
    let mut panel = Palette { query: "Iris".into(), ..Palette::default() };
    panel.add("chest", "Iris Demo", "", Command::Select("demo".into()));
    panel.add("chest", "Iris Test", "", Command::Select("test".into()));
    let initial = panel.matching_rows();
    assert_eq!(panel.navigate(&initial, false, true), 1);
    panel.add("mods", "Iris", "iris.jar", Command::Mod("iris.jar".into()));
    let updated = panel.matching_rows();
    assert_eq!(panel.navigate(&updated, false, false), 2);
    assert!(matches!(&panel.rows[panel.selected_row.unwrap()].action, Command::Select(id) if id == "test"));
    // 后续方向键从恢复的位置继续移动，越过末尾才回到榜首。
    assert_eq!(panel.navigate(&updated, false, true), 0);
    assert!(matches!(&panel.rows[panel.selected_row.unwrap()].action, Command::Mod(_)));
}

#[test]
fn palette_respects_filters_and_distinguishes_names() -> Result<()> {
    // 两个目录显示同一标题和版本。筛掉当前项后只允许显式选择，不能沿用旧实例执行任何本地命令。
    let temp = tempfile::tempdir()?;
    let pack = library::component_index("1.21.1", "", "")?;
    for name in ["存档甲", "存档乙"] {
        let path = temp.path().join("instances").join(name);
        std::fs::create_dir_all(path.join(".minecraft"))?;
        library::stage_mmc(&path, "生存", &pack)?;
    }
    let mut lib = Library::open(temp.path().to_owned())?;
    lib.accounts.push(Account::local("Player")?);
    let mut app = Launcher::new(Context::default(), lib, None);
    app.select_instance("存档甲");
    app.sidebar.filtered_out = true;
    let mut panel = Palette::new(&app);
    assert!(panel.target.is_none());
    assert!(!panel.rows.iter().any(|row| matches!(row.action,
        Command::Start | Command::Trial | Command::Hibernate | Command::Folder | Command::Profiles | Command::Settings(true, _)
    )));
    let other = app.lib.instance("存档乙").unwrap();
    panel.query = other.path.display().to_string();
    let matches = panel.matching_rows();
    assert_eq!(matches.len(), 1);
    assert!(matches!(&panel.rows[matches[0]].action, Command::Select(uuid) if uuid == &other.uuid));
    // 明确进入另一实例的设置时，该作用域优先于被隐藏的首页选择。
    app.open_settings("存档乙", Some(Tab::Screenshots));
    assert_eq!(Palette::target_for(&app).unwrap().id, "存档乙");
    // 当前实例只在底部标注，但“实例名 + 操作”仍可命中；同名的其他目标仍显示版本与路径。
    let mut panel = Palette::new(&app);
    panel.query = format!("生存 {}", t("游戏目录", "Game folder"));
    let matches = panel.matching_rows();
    assert_eq!(matches.len(), 1);
    let folder = &panel.rows[matches[0]];
    assert!(matches!(folder.action, Command::Folder) && folder.hint.is_empty());
    assert!(
        panel
            .rows
            .iter()
            .any(|row| matches!(&row.action, Command::Select(uuid)
        if !row.hint.is_empty() && panel.locations[uuid].contains("存档甲")))
    );
    Ok(())
}
