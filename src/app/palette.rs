//! 命令面板只产生一次导航意图。使用启动器的原有入口提交草稿、校验实例和启动游戏。
use super::*;
use crate::settings::{self, Page as Tab};

fn t(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

enum Command {
    Select(String),
    Start,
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
    rows: Vec<Row>,
    query: String,
    cursor: usize,
    focus: bool,
    composing: bool,
    loading: Option<Task<Vec<(String, String, String)>>>,
    searched: bool,
    failed: bool,
}

impl Palette {
    fn add(&mut self, icon: &'static str, label: &str, hint: &str, action: Command) {
        self.rows.push(Row {
            icon,
            label: label.into(),
            hint: hint.into(),
            index: format!("{label} {hint}").to_lowercase(),
            action,
        });
    }

    fn new(app: &Launcher) -> Self {
        // 从实例设置打开时采用正在编辑的实例，防止右键进入的目标与主页选中项不同。
        let scope = app
            .settings
            .page_scope()
            .filter(|s| !s.is_empty())
            .unwrap_or(&app.current);
        let target = app.lib.instance(scope).cloned();
        let mut panel = Self {
            focus: true,
            ..Self::default()
        };
        // 休眠时只提供恢复相关操作，保留启动入口供键盘用户直接唤醒并进入游戏。
        let editable = target.as_ref().filter(|item| !item.sleeping() && !app.history_busy(&item.id));
        if let Some(item) = editable {
            panel.add(
                "camera",
                t("截图画廊", "Screenshot gallery"),
                item.label(),
                Command::Settings(true, Tab::Screenshots),
            );
            panel.add(
                "folder",
                t("游戏目录", "Game folder"),
                item.label(),
                Command::Folder,
            );
            if !app.instance_busy(item) && app.transfer.is_none() {
                panel.add(
                    "mods",
                    t("模组方案", "Mod profiles"),
                    item.label(),
                    Command::Profiles,
                );
            }
        }
        if let Some(item) = &target {
            if app.can_launch(item) {
                panel.add(
                    "play",
                    if item.sleeping() { crate::locale::tr("唤醒并启动") } else { t("启动游戏", "Launch game") },
                    item.label(),
                    Command::Start,
                );
            }
            if app.can_hibernate(item) {
                let (icon, label) = if item.sleeping() { ("sunrise", "仅唤醒") } else { ("moon", "休眠实例") };
                panel.add(icon, crate::locale::tr(label), item.label(), Command::Hibernate);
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
        for item in &app.lib.instances {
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
                t(
                    "搜索实例、当前实例模组、设置和操作",
                    "Search instances, installed mods, settings and actions",
                ),
            );
            if self.focus {
                response.request_focus();
                self.focus = false;
            }
            if ime && !self.composing && !response.has_focus() {
                response.request_focus();
            }
            if response.changed() {
                self.cursor = 0;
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
            if let Some(result) = Task::take(&mut self.loading) {
                match result {
                    Ok(files) => {
                        for (name, file, search) in files {
                            self.add("mods", &name, &file, Command::Mod(file.clone()));
                            // 隐藏的作者、拼音、标签只参与匹配，不影响跳转使用的真实文件名。
                            if let Some(row)=self.rows.last_mut(){row.index.push(' ');row.index.push_str(&search);}
                        }
                    }
                    Err(e) => {
                        self.failed = true;
                        eprintln!("无法读取当前实例模组，{e:#}");
                    }
                }
            }
            let needle = self.query.trim().to_lowercase();
            let mut matches: Vec<_> = self
                .rows
                .iter()
                .enumerate()
                .filter(|(_, r)| needle.split_whitespace().all(|s| r.index.contains(s)))
                .collect();
            // 优先命中标题。新增异步结果时保留同名项原顺序。
            if !needle.is_empty() {
                matches.sort_by_cached_key(|(_, r)| {
                    let title = r.label.to_lowercase();
                    (
                        title != needle,
                        !title.starts_with(&needle),
                        !title.contains(&needle),
                    )
                });
            }
            if up {
                self.cursor = self
                    .cursor
                    .checked_sub(1)
                    .unwrap_or(matches.len().saturating_sub(1));
            }
            if down {
                self.cursor = (self.cursor + 1) % matches.len().max(1);
            }
            self.cursor = self.cursor.min(matches.len().saturating_sub(1));
            if accept {
                chosen = matches.get(self.cursor).map(|(i, _)| *i);
            }
            let height = (screen.height() - 175.).clamp(95., 350.);
            let mut scroll = ScrollArea::vertical()
                .max_height(height)
                .auto_shrink([false, false]);
            // 虚拟列表的目标行可能尚未绘制，键盘移动时显式更新滚动偏移。
            if up || down || response.changed() {
                scroll = scroll.vertical_scroll_offset(
                    ((self.cursor as f32) * (40. + ui.spacing().item_spacing.y) - height * 0.45)
                        .max(0.),
                );
            }
            if matches.is_empty() {
                ui.weak(t("没有匹配项", "No matches"));
            }
            scroll.show_rows(ui, 40., matches.len(), |ui, range| {
                for pos in range {
                    let (index, row) = matches[pos];
                    let area = ui.allocate_space(vec2(ui.available_width(), 40.)).1;
                    let r = hit(
                        ui,
                        area,
                        ("command", index),
                        &format!("{}  ·  {}", row.label, row.hint),
                    );
                    let selected = pos == self.cursor;
                    row_highlight(
                        ui,
                        r.id,
                        area,
                        r.hovered() || selected,
                        if selected { SELECTED } else { HOVER },
                    );
                    glyph(
                        ui,
                        row.icon,
                        centered(area.left_center() + vec2(20., 0.), 19.),
                        if selected { MINT } else { MUTED },
                    );
                    let split = area.left() + area.width() * 0.62;
                    line(
                        ui,
                        area.with_min_x(area.left() + 40.).with_max_x(split - 5.),
                        &row.label,
                        15.,
                        false,
                        TEXT,
                        Align::Min,
                    );
                    line(
                        ui,
                        area.with_min_x(split).with_max_x(area.right() - 10.),
                        &row.hint,
                        13.,
                        false,
                        MUTED,
                        Align::Max,
                    );
                    if r.clicked() {
                        chosen = Some(index);
                    }
                }
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if self.loading.is_some() {
                    ui.spinner();
                }
                if self.failed {
                    ui.colored_label(AMBER, t("无法读取模组", "Mods unavailable"));
                }
                if let Some(item) = &self.target {
                    ui.add(Label::new(RichText::new(item.label()).color(MINT)).truncate());
                }
                ui.weak(t(
                    "↑ ↓ 选择    Enter 打开    Esc 关闭",
                    "↑ ↓ Select    Enter Open    Esc Close",
                ));
            });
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
            Command::Settings(local, page) => {
                let id = if local {
                    item()?.id.clone()
                } else {
                    String::new()
                };
                self.open_settings(&id, Some(page));
            }
            Command::Activity => {
                self.studio
                    .open_activity(target.as_ref().map_or("", |i| &i.uuid));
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
