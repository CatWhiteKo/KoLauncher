//! 整合包目录。不同来源保留自己的查询、项目、页码与返回位置，只共享已验证的服务入口。
use super::home::loader_title;
use super::*;

enum Results {
    Projects(packs::Page<packs::Project>),
    Versions(packs::Page<packs::Release>),
}

pub(super) struct Browser {
    query: packs::Query,
    target: String,
    project: Option<packs::Project>,
    reader: article::Reader,
    projects: Option<packs::Page<packs::Project>>,
    versions: Option<packs::Page<packs::Release>>,
    search_offset: usize,
    cursor: Option<usize>,
    project_cursor: Option<usize>,
    version_filter: String,
    pending: Option<Task<Results>>,
    delayed: Option<Instant>,
    error: String,
    reset: bool,
    // 缩略图只驻留在当前页，列表切换后旧下载任务自动取消。
    thumbs: HashMap<String, Option<TextureHandle>>,
    images: HashMap<String, Option<Task<ColorImage>>>,
}

fn source_name(source: Source) -> &'static str {
    match source {
        Source::CurseForge => "CurseForge",
        Source::Modrinth => "Modrinth",
        Source::Ftb => "FTB 官方",
        Source::AtLauncher => "ATLauncher",
    }
}

/// 保留平台的精确计数，按千位分组便于读取，零次和没有统计分别处理。
fn downloads(n: u64) -> String {
    let mut digits = n.to_string();
    let mut i = digits.len();
    while i > 3 {
        i -= 3;
        digits.insert(i, ',');
    }
    format!("{digits} 次下载")
}

pub(super) fn bytes_text(n: u64) -> String {
    if n >= 1024 * 1024 * 1024 {
        format!("{:.2} GiB", n as f64 / 1073741824.)
    } else if n >= 1024 * 1024 {
        format!("{:.1} MiB", n as f64 / 1048576.)
    } else {
        format!("{:.0} KiB", n as f64 / 1024.)
    }
}

impl Browser {
    pub fn new(source: Source) -> Self {
        let query = packs::Query {
            source,
            limit: if source == Source::CurseForge { 30 } else { 20 },
            ..Default::default()
        };
        Self {
            query,
            target: String::new(),
            project: None,
            reader: article::Reader::default(),
            projects: None,
            versions: None,
            search_offset: 0,
            cursor: None,
            project_cursor: None,
            version_filter: String::new(),
            pending: None,
            delayed: None,
            error: String::new(),
            reset: true,
            thumbs: HashMap::new(),
            images: HashMap::new(),
        }
    }

    pub(super) fn targets(&self, id: &str) -> bool {
        self.target == id
    }

    // 实例页从固定目标开始，独立于添加实例页的项目、搜索词与加载器选项。
    pub(super) fn for_instance(source: Source, item: &Instance, loader: &str) -> Self {
        let mut browser = Self::new(source);
        browser.target.clone_from(&item.id);
        browser.query.kind = Kind::Mod;
        browser.query.loader = loader.to_owned();
        browser.query.mc.clone_from(&item.version);
        browser
    }

    pub fn loaded(&self) -> bool {
        self.projects.is_some() || self.pending.is_some() || self.delayed.is_some()
    }

    pub fn leave(&mut self) {
        // 只取消可重建的目录和封面请求。回到来源时继续同一页，安装任务的生命周期由主窗口管理。
        if self.pending.take().is_some() || self.delayed.is_some() {
            self.delayed = Some(Instant::now());
        }
        self.images.clear();
        self.reader.leave();
    }

    fn sync_target(&mut self, lib: &Library) {
        if self.query.kind == Kind::Pack {
            return;
        }
        if lib.instance(&self.target).is_none() {
            self.query.loader.clear();
            self.target = lib.default_instance_id().to_owned();
        }
        self.query.mc = lib
            .instance(&self.target)
            .map(|i| i.version.clone())
            .unwrap_or_default();
        if self.query.kind != Kind::Mod {
            self.query.loader.clear();
        } else if let Some(inst) = lib.instance(&self.target).filter(|i| !i.loader.is_empty()) {
            self.query.loader = inst.loader.clone();
        }
    }

    pub fn fetch(&mut self, ctx: &Context, lib: &Library) {
        self.delayed = None;
        self.cursor = None;
        self.error.clear();
        self.pending = None;
        self.sync_target(lib);
        // 筛选条件变化时先撤下不再匹配的行和分页。即使稍后因未选择实例或加载器而提前退出，
        // 也不保留上一次有效查询的下载入口，避免出现错误提示下仍能翻页的情况。
        let project = self.project.clone();
        self.reset = true;
        if let Some(item) = &project {
            self.versions = None;
            self.images.retain(|key, _| key == &item.id);
        } else {
            self.projects = None;
            self.thumbs.clear();
            self.images.clear();
        }
        let mut query = self.query.clone();
        query.term = query.term.trim().to_owned();
        query.mc = query.mc.trim().to_owned();
        if query.kind != Kind::Pack && self.target.is_empty() {
            self.error = "请先安装一个游戏实例。".into();
            return;
        }
        if query.kind == Kind::Mod && query.loader.is_empty() {
            self.error = "为目标实例选择模组加载器，再浏览兼容模组。".into();
            return;
        }
        if query.source == Source::CurseForge && !query.loader.is_empty() && query.mc.is_empty() {
            self.error = "请填写要筛选的游戏版本。".into();
            return;
        }
        // 版本页的筛选从空白开始，避免用项目标题误筛选具体发布版本。
        if project.is_some() {
            query.term = self.version_filter.trim().to_owned();
        }
        self.pending = Some(Task::start(ctx, "获取目录", move |job| match project {
            Some(item) => Ok(Results::Versions(packs::versions(&query, &item, job)?)),
            None => Ok(Results::Projects(packs::search(&query, job)?)),
        }));
    }

    fn poll(&mut self, ctx: &Context, lib: &Library) {
        if let Some(when) = self.delayed {
            if Instant::now() >= when {
                self.fetch(ctx, lib)
            } else {
                ctx.request_repaint_after(when.saturating_duration_since(Instant::now()));
            }
        }
        if let Some(result) = Task::take(&mut self.pending) {
            // 刷新期间作者可能撤下了版本。原页码已不存在时回到最后一页，避免空白且无法返回。
            let total = match &result {
                Ok(Results::Projects(page)) => Some(page.total),
                Ok(Results::Versions(page)) => Some(page.total),
                Err(_) => None,
            };
            if let Some(total) = total
                && self.query.offset > 0
                && self.query.offset >= total
            {
                self.query.offset = total.saturating_sub(1) / self.query.limit * self.query.limit;
                self.fetch(ctx, lib);
                return;
            }
            match result {
                Ok(Results::Projects(list)) => self.projects = Some(list),
                Ok(Results::Versions(list)) => self.versions = Some(list),
                Err(e) => {
                    self.error = format!("{e:#}");
                    eprintln!("项目目录，{}", self.error);
                }
            }
        }
        // 每轮最多四个受限下载。即使上游图片损坏，项目行也保留可点击的默认图标。
        self.images.retain(|key, task| {
            let Some(result) = Task::take(task) else {
                return true;
            };
            self.thumbs.insert(
                key.clone(),
                result
                    .ok()
                    .map(|image| ctx.load_texture(key, image, TextureOptions::LINEAR)),
            );
            false
        });
        if let Some(page) = &self.projects {
            for item in &page.items {
                if self.images.len() >= 4 {
                    break;
                }
                // 打开项目时仅补取当前头像，其他缩略图留到返回结果页再加载。
                if self.project.as_ref().is_some_and(|p| p.id != item.id)
                    || item.icon.is_empty()
                    || self.thumbs.contains_key(&item.id)
                    || self.images.contains_key(&item.id)
                {
                    continue;
                }
                let project = item.clone();
                self.images.insert(
                    item.id.clone(),
                    Some(Task::start(ctx, "读取封面", move |job| {
                        let data = packs::icon(&project, job)?;
                        article::decode(&data, true, job)
                    })),
                );
            }
        }
    }

    fn back(&mut self) {
        self.pending = None;
        self.delayed = None;
        self.error.clear();
        self.project = None;
        self.reader.clear();
        self.versions = None;
        self.cursor = self.project_cursor.take();
        self.query.offset = self.search_offset;
        self.version_filter.clear();
        // 项目页和版本页使用不同的滚动 ID，返回时保留原项目位置。
        self.reset = false;
    }

    fn toolbar(&mut self, ui: &mut Ui, area: Rect, app: &mut Launcher) -> f32 {
        let (x, y, right) = (area.left() + 32., area.top() + 128., area.right() - 32.);
        let source = self.query.source;
        let cf = source == Source::CurseForge;
        let mut refresh = false;
        let mut edited = false;
        // 回车立即使用当前筛选并取消防抖，不能同时激活上一次的查询结果。
        let submit = |edit: &Response| {
            edit.lost_focus()
                && edit
                    .ctx
                    .input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
        };
        let mut next_y = y + 54.;
        if self.project.is_some()
            && (btn(
                ui,
                rect(x, y, 38., 39.),
                "back",
                "",
                "返回项目列表",
                Tone::Plain,
            )
            .clicked()
                || (accepts_shortcuts(ui)
                    && ((cf && ui.input(|i| i.modifiers.command && i.key_pressed(Key::F)))
                        || (!ui.ctx().wants_keyboard_input()
                            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))))))
        {
            self.back();
        }
        if let Some(project) = self.project.as_ref() {
            let at = source == Source::AtLauncher;
            let divider = article::boundary(area);
            let right_start = divider + 16.;
            let left_end = divider - 20.;
            // 项目标识紧贴返回入口。作者与下载次数放在同一行，避免重复占用下方正文。
            let art = rect(x + 50., y - 2., 44., 44.);
            if let Some(Some(texture)) = self.thumbs.get(&project.id) {
                Image::new((texture.id(), art.size()))
                    .corner_radius(9)
                    .paint_at(ui, art);
            } else {
                glyph(ui, "world", art.shrink(4.), TEXT);
            }
            let start = art.right() + 12.;
            let available =
                (left_end - start - if project.website.is_empty() { 0. } else { 47. }).max(1.);
            let downloads = project.downloads().map(downloads).unwrap_or_default();
            let meta = [project.author.as_str(), downloads.as_str()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("   ·   ");
            let name = rect(
                start,
                if meta.is_empty() { y + 6. } else { y - 5. },
                available,
                27.,
            );
            let span = line(ui, name, &project.name, 18., true, TEXT, Align::Min);
            if span >= available - 16. {
                ui.interact(name, ui.id().with("project-name"), Sense::hover())
                    .on_hover_text(&project.name);
            }
            let byline = rect(start, y + 22., available, 20.);
            if line(ui, byline, &meta, 13., false, MUTED, Align::Min) >= available - 14. {
                ui.interact(byline, ui.id().with("project-meta"), Sense::hover())
                    .on_hover_text(&meta);
            }
            if !project.website.is_empty()
                && btn(
                    ui,
                    rect(left_end - 38., y, 38., 39.),
                    "link",
                    "",
                    if at {
                        "打开 ATLauncher 官方项目"
                    } else {
                        "打开项目主页"
                    },
                    Tone::Plain,
                )
                .clicked()
            {
                app.open_site(&project.website);
            }
            // 版本筛选只影响右栏，翻页和按回车不打断左边的阅读进度。
            let end = right - 48.;
            let field_width = (end - right_start - 54.).clamp(146., 245.);
            let heading = if at && end - right_start - field_width > 84. {
                "导入版本"
            } else {
                "版本"
            };
            line(
                ui,
                rect(
                    right_start + 3.,
                    y,
                    end - right_start - 6. - if cf { 0. } else { field_width },
                    39.,
                ),
                heading,
                16.,
                true,
                TEXT,
                Align::Min,
            );
            if !cf {
                let field = search(
                    ui,
                    rect(end - field_width, y, field_width, 39.),
                    "versions",
                    &mut self.version_filter,
                    if at {
                        "筛选本地版本"
                    } else {
                        "筛选版本或加载器"
                    },
                );
                edited = field.changed();
                refresh |= submit(&field);
            }
        } else if cf && !matches!(app.page, Page::Mods(_)) {
            let mut changed = false;
            // 四种分类使用相同的项目入口。切换后重建适用的条件，不把原始筛选带入其他种类。
            ui.painter().rect_filled(rect(x, y, 295., 40.), 11, PANEL);
            for (i, (kind, label)) in [
                (Kind::Pack, "整合包"),
                (Kind::Mod, "模组"),
                (Kind::Resource, "资源包"),
                (Kind::Shader, "光影"),
            ]
            .into_iter()
            .enumerate()
            {
                let active = self.query.kind == kind;
                if btn(
                    ui,
                    rect(x + 4. + 72. * i as f32, y + 4., 71., 32.),
                    "",
                    label,
                    "",
                    if active { Tone::Active } else { Tone::Tab },
                )
                .clicked()
                    && !active
                {
                    self.query.kind = kind;
                    self.query.term.clear();
                    self.query.loader.clear();
                    self.query.mc.clear();
                    self.sync_target(&app.lib);
                    changed = true;
                }
            }
            let field = search(
                ui,
                rect(x + 305., y, right - x - 430., 40.),
                "curse",
                &mut self.query.term,
                "搜索 CurseForge",
            );
            edited = field.changed();
            refresh |= submit(&field);
            if btn(
                ui,
                rect(right - 115., y, 115., 40.),
                "folder",
                "导入 ZIP",
                "导入本地整合包",
                Tone::Plain,
            )
            .clicked()
            {
                app.choose_zip();
            }
            let y = y + 51.;
            next_y += 49.;
            let pack = self.query.kind == Kind::Pack;
            let width = (right - x - 380.).clamp(170., 310.);
            if pack {
                let edit = ui.place(
                    rect(x, y, width, 36.),
                    TextEdit::singleline(&mut self.query.mc)
                        .hint_text("游戏版本，如 1.21.1")
                        .vertical_align(Align::Center)
                        .margin(Margin::symmetric(10, 6))
                        .desired_width(width),
                );
                edited |= edit.changed();
                refresh |= submit(&edit);
            } else {
                let label = app
                    .lib
                    .instance(&self.target)
                    .map_or("安装至实例", Instance::label);
                let pick = btn(
                    ui,
                    rect(x, y, width, 36.),
                    "down",
                    label,
                    "安装至实例",
                    Tone::Plain,
                );
                Popup::menu(&pick).show(|ui| {
                    ui.set_max_width(350.);
                    for item in &app.lib.instances {
                        if ui
                            .selectable_label(self.target == item.id, item.label())
                            .on_hover_text(&item.version)
                            .clicked()
                        {
                            self.target = item.id.clone();
                            self.query.loader.clear();
                            self.sync_target(&app.lib);
                            changed = true;
                            ui.close();
                        }
                    }
                });
            }
            if pack || self.query.kind == Kind::Mod {
                let caption = if self.query.loader.is_empty() {
                    if pack {
                        "全部加载器"
                    } else {
                        "选择加载器"
                    }
                } else {
                    loader_title(&self.query.loader)
                };
                let pick = btn(
                    ui,
                    rect(x + width + 10., y, 148., 36.),
                    "down",
                    caption,
                    "模组加载器",
                    Tone::Plain,
                );
                if pack
                    || app
                        .lib
                        .instance(&self.target)
                        .is_some_and(|i| i.loader.is_empty())
                {
                    Popup::menu(&pick).show(|ui| {
                        for value in ["", "fabric", "quilt", "forge", "neoforge"] {
                            let name = if value.is_empty() {
                                if pack {
                                    "全部加载器"
                                } else {
                                    "选择加载器"
                                }
                            } else {
                                loader_title(value)
                            };
                            if ui
                                .selectable_label(value == self.query.loader, name)
                                .clicked()
                            {
                                self.query.loader = value.to_owned();
                                changed = true;
                                ui.close();
                            }
                        }
                    });
                }
            }
            let sorts = [(2, "热门推荐"), (6, "最多下载"), (3, "最近更新")];
            let label = sorts
                .iter()
                .find(|(id, _)| *id == self.query.sort)
                .map_or("排序", |(_, s)| *s);
            let pick = btn(
                ui,
                rect(right - 178., y, 130., 36.),
                "down",
                label,
                "排序方式",
                Tone::Plain,
            );
            Popup::menu(&pick).show(|ui| {
                for (value, name) in sorts {
                    if ui
                        .selectable_label(self.query.sort == value, name)
                        .clicked()
                    {
                        self.query.sort = value;
                        changed = true;
                        ui.close();
                    }
                }
            });
            if changed {
                self.query.offset = 0;
                refresh = true;
            }
        } else {
            let kind = if self.query.kind == Kind::Mod {
                "模组"
            } else {
                "整合包"
            };
            let placeholder = format!("搜索 {} {kind}", source_name(source));
            let field = search(
                ui,
                rect(x, y, right - x - 48., 39.),
                "project",
                &mut self.query.term,
                &placeholder,
            );
            edited = field.changed();
            refresh |= submit(&field);
        }
        let refresh_y = if cf && self.project.is_none() && !matches!(app.page, Page::Mods(_)) {
            y + 51.
        } else {
            y
        };
        if btn(
            ui,
            rect(right - 38., refresh_y, 38., 38.),
            "refresh",
            "",
            "刷新列表",
            Tone::Plain,
        )
        .clicked()
        {
            packs::refresh();
            self.reader.clear();
            refresh = true;
        }
        if refresh {
            if edited {
                self.query.offset = 0;
            }
            self.fetch(&app.ctx, &app.lib);
        } else if edited {
            app.leave_transfer();
            self.pending = None;
            self.error.clear();
            self.query.offset = 0;
            self.delayed = Some(Instant::now() + Duration::from_millis(380));
            app.ctx.request_repaint_after(Duration::from_millis(380));
        }
        next_y
    }

    pub(super) fn page(&mut self, app: &mut Launcher, ui: &mut Ui, area: Rect) {
        // 加载器可能在此页隐藏时安装完成。目标消失或版本变化后，旧查询和版本行均不可复用。
        if self.query.kind != Kind::Pack {
            let target = app.lib.instance(&self.target);
            let stale = target.map_or_else(
                || !self.target.is_empty() || !app.lib.instances.is_empty(),
                |item| {
                    item.version != self.query.mc
                        || (self.query.kind == Kind::Mod
                            && !item.loader.is_empty()
                            && item.loader != self.query.loader)
                },
            );
            if stale {
                self.back();
                self.query.offset = 0;
                self.fetch(&app.ctx, &app.lib);
            }
        }
        self.poll(&app.ctx, &app.lib);
        let top = self.toolbar(ui, area, app);
        let version = self.project.is_some();
        let left = area.left() + 32.;
        let right = area.right() - 32.;
        let divider = article::boundary(area);
        let x = if version { divider + 16. } else { left };
        let (len, total) = if version {
            self.versions.as_ref().map(|p| (p.items.len(), p.total))
        } else {
            self.projects.as_ref().map(|p| (p.items.len(), p.total))
        }
        .unwrap_or_default();
        let pending = self.pending.is_some() || self.delayed.is_some();
        let footer = if total > self.query.limit || pending {
            60.
        } else {
            16.
        };
        let mut list = rect(x, top, right - x, area.bottom() - top - footer);
        // 初始视口按整行分配高度，避免只露出下一行的文字边缘或半个下载图标。
        let preferred = if version { 58. } else { 78. };
        let minimum = if version { 52. } else { 68. };
        // 在最小窗口中，下载进度条也会占据高度。先限制整行数量，再分配剩余空间。
        let available = (list.height() / minimum).floor().max(1.);
        let count = (list.height() / preferred).round().clamp(1., available);
        let height = (list.height() / count).floor().max(minimum);
        list.max.y = list.min.y + (count * height).min(list.height());
        if let Some(project) = &self.project {
            // 两栏各自裁剪、滚动，右栏即使只有一页或仍在等待网络，也不改变左侧可读高度。
            let reading = rect(
                left,
                top + 2.,
                divider - left - 8.,
                area.bottom() - top - 16.,
            );
            ui.painter().vline(
                divider,
                area.top() + 126. ..=reading.bottom(),
                Stroke::new(1.0_f32, OUTLINE),
            );
            self.reader.show(ui, app, reading, project, pending);
        }
        if pending {
            let t = ui.input(|i| i.time) as f32;
            let offset = 0.4 + 0.4 * (t * 3.0).sin();
            ui.painter().rect_filled(
                rect(
                    list.left() + list.width() * offset,
                    top - 5.,
                    list.width() * 0.2,
                    3.,
                ),
                2,
                MINT,
            );
            app.ctx.request_repaint_after(Duration::from_millis(30));
        }
        let mut nested = ui.new_child(UiBuilder::new().max_rect(list).id_salt((
            "browser",
            self.query.source,
            version,
        )));
        nested.set_clip_rect(list.intersect(ui.clip_rect()));
        nested.spacing_mut().item_spacing.y = 0.;
        let mut selected = None;
        if !self.error.is_empty() || len == 0 {
            let message = if !self.error.is_empty() {
                &self.error
            } else if pending {
                "正在获取目录…"
            } else {
                "没有匹配的结果"
            };
            nested.centered_and_justified(|ui| {
                ui.add(Label::new(RichText::new(message).color(MUTED)).wrap());
            });
        } else {
            let mut scroll = ScrollArea::vertical().auto_shrink([false, false]);
            if std::mem::take(&mut self.reset) {
                scroll = scroll.vertical_scroll_offset(0.);
            }
            // 方向键按整行移动，超出虚拟列表的当前可见范围时再把选中项滚入画面。
            if !pending && accepts_shortcuts(ui) && !ui.ctx().wants_keyboard_input() {
                let step = ui.input(|i| {
                    i.key_pressed(Key::ArrowDown) as isize - i.key_pressed(Key::ArrowUp) as isize
                });
                if step != 0 {
                    let index = self.cursor.map_or(if step < 0 { len - 1 } else { 0 }, |i| {
                        i.saturating_add_signed(step).min(len - 1)
                    });
                    self.cursor = Some(index);
                    scroll = scroll.vertical_scroll_offset(
                        ((index as f32 + 0.5) * height - list.height() * 0.5).max(0.),
                    );
                }
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    selected = self.cursor.filter(|&index| index < len);
                }
            }
            scroll.show_rows(&mut nested, height, len, |ui, range| {
                for index in range {
                    let (area, r) =
                        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
                    let area = area.shrink2(vec2(3., 2.));
                    let active =
                        (r.hovered() || r.has_focus() || self.cursor == Some(index)) && !pending;
                    if active {
                        ui.painter().rect(
                            area,
                            10,
                            HOVER,
                            Stroke::new(1.0_f32, OUTLINE),
                            StrokeKind::Inside,
                        );
                    } else {
                        ui.painter().hline(
                            area.left() + 12. ..=area.right() - 12.,
                            area.bottom(),
                            Stroke::new(1.0_f32, Color32::from_rgb(33, 58, 71)),
                        );
                    }
                    let (title, detail, caption) = if version {
                        let item = &self.versions.as_ref().expect("版本页").items[index];
                        // 分栏后用紧凑的两行呈现版本与兼容信息，右端只保留实际下载或导入动作。
                        let size = item.size().map(bytes_text).unwrap_or_default();
                        let games = item.game_label();
                        let info = [
                            games.as_str(),
                            if item.loader.is_empty() {
                                ""
                            } else {
                                loader_title(&item.loader)
                            },
                            item.channel(),
                            &size,
                        ]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join("   ·   ");
                        (item.name.as_str(), info, item.date().to_owned())
                    } else {
                        let project = &self.projects.as_ref().expect("项目页").items[index];
                        let art = centered(area.left_center() + vec2(37., 0.), 50.);
                        if let Some(Some(texture)) = self.thumbs.get(&project.id) {
                            Image::new((texture.id(), art.size()))
                                .corner_radius(8)
                                .paint_at(ui, art);
                        } else {
                            glyph(ui, "world", art.shrink(6.), TEXT)
                        }
                        let downloads = project.downloads().map(downloads).unwrap_or_default();
                        let caption = [project.author.as_str(), &downloads]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join("  ·  ");
                        (project.name.as_str(), project.description.clone(), caption)
                    };
                    let x = area.left() + if version { 12. } else { 77. };
                    let width = area.right() - x - if version { 44. } else { 54. };
                    // 即使作者没有给出单一兼容版本，发布日期也要留在本行的下半区。
                    let two_lines = !detail.is_empty() || (version && !caption.is_empty());
                    let y = area.center().y - if two_lines { 23. } else { 12. };
                    let cap_width = line(
                        ui,
                        rect(
                            x + width * 0.64,
                            if version { y + 23. } else { y },
                            width * 0.36,
                            24.,
                        ),
                        &caption,
                        13.,
                        false,
                        MUTED,
                        Align::Max,
                    );
                    line(
                        ui,
                        rect(
                            x,
                            y,
                            if version || cap_width == 0. {
                                width
                            } else {
                                width - cap_width - 17.
                            },
                            24.,
                        ),
                        title,
                        if version { 15. } else { 16. },
                        true,
                        TEXT,
                        Align::Min,
                    );
                    line(
                        ui,
                        rect(
                            x,
                            y + 24.,
                            if version && cap_width > 0. {
                                width - cap_width - 10.
                            } else {
                                width
                            },
                            22.,
                        ),
                        &detail,
                        13.,
                        false,
                        MUTED,
                        Align::Min,
                    );
                    let key = if !version {
                        "forward"
                    } else if self.query.source == Source::AtLauncher {
                        "folderAdd"
                    } else {
                        "download"
                    };
                    glyph(
                        ui,
                        key,
                        centered(area.right_center() - vec2(25., 0.), 20.),
                        if active { AMBER } else { MINT },
                    );
                    if pending {
                        continue;
                    }
                    if r.clicked() {
                        selected = Some(index)
                    }
                    // 右键版本行可直接查看该版本的上游说明，不增加常驻操作按钮。
                    if let Some(item) = self
                        .versions
                        .as_ref()
                        .filter(|_| version)
                        .and_then(|v| v.items.get(index))
                        && !item.website.is_empty()
                    {
                        r.context_menu(|ui| {
                            if ui.button("查看版本详情").clicked() {
                                ui.close();
                                app.open_site(&item.website);
                            }
                        });
                    }
                    r.on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(format!("{title}\n{detail}"));
                }
            });
        }
        if total > self.query.limit && !pending {
            let center = list.center().x;
            let y = area.bottom() - 49.;
            let index = self.query.offset / self.query.limit;
            let last = total.div_ceil(self.query.limit);
            line(
                ui,
                rect(center - 52., y, 104., 36.),
                &format!("{} / {last}", index + 1),
                14.,
                false,
                MUTED,
                Align::Center,
            );
            for (valid, x, key, tip, step) in [
                (index > 0, center - 93., "back", "上一页", -1),
                (index + 1 < last, center + 55., "forward", "下一页", 1),
            ] {
                if valid && btn(ui, rect(x, y, 38., 36.), key, "", tip, Tone::Plain).clicked() {
                    self.query.offset = index.saturating_add_signed(step) * self.query.limit;
                    self.fetch(&app.ctx, &app.lib);
                    return;
                }
            }
        }
        let Some(index) = selected else { return };
        app.leave_transfer();
        if let Some(project) = self.project.clone() {
            if app.transfer.is_some() {
                app.warn("请等待当前安装任务完成。");
                return;
            }
            let release = self.versions.as_ref().expect("已显示的版本").items[index].clone();
            // 文件有缺失的元数据时在下载前阻止，受限但可验证的文件仍可进入手动补齐。
            if app.report(release.validate_file(&project)).is_none() {
                return;
            }
            if self.query.source == Source::CurseForge && self.query.kind == Kind::Pack {
                app.before_download = Some((project, release));
                return;
            }
            let target = if self.query.kind == Kind::Pack {
                None
            } else {
                app.lib.instance(&self.target).cloned()
            };
            if self.query.kind == Kind::Mod && self.query.loader.is_empty() {
                app.warn("请返回项目列表，为原版实例选择模组加载器。");
                return;
            }
            let local = if self.query.source == Source::AtLauncher {
                let Some(folder) = rfd::FileDialog::new()
                    .set_title("选择包含 instance.json 的 ATLauncher 实例目录")
                    .pick_folder()
                else {
                    return;
                };
                Some(folder)
            } else {
                None
            };
            app.prepare_pack(project, release, local, target, self.query.loader.clone());
        } else if let Some(project) = self.projects.as_ref().and_then(|p| p.items.get(index)) {
            self.search_offset = self.query.offset;
            self.project_cursor = Some(index);
            self.query.offset = 0;
            self.project = Some(project.clone());
            self.reader.clear();
            self.fetch(&app.ctx, &app.lib);
        }
    }
}

impl Launcher {
    pub(super) fn choose_zip(&mut self) {
        if self.transfer.is_some() {
            self.warn("请等待当前任务完成。");
            return;
        }
        if let Some(file) = rfd::FileDialog::new()
            .add_filter("CurseForge ZIP", &["zip"])
            .pick_file()
        {
            self.local_zip(file);
        }
    }

    pub(super) fn pack_page(&mut self, ui: &mut Ui, area: Rect, source: Source) {
        if source == Source::CurseForge && !packs::proxy_ready() {
            panorama(ui, "forge", area, true);
            self.drag_region(ui, area, "workshop");
            let x = area.left() + 44.;
            let y = area.center().y - 42.;
            line(
                ui,
                rect(x, y, 420., 53.),
                "导入整合包",
                36.,
                true,
                TEXT,
                Align::Min,
            );
            line(
                ui,
                rect(x, y + 60., 400., 27.),
                "将 CurseForge 导出的 ZIP 拖到窗口中",
                15.,
                false,
                TEXT,
                Align::Min,
            );
            if btn(
                ui,
                rect(x, y + 108., 176., 48.),
                "folder",
                "选择 ZIP 文件",
                "",
                Tone::Primary,
            )
            .clicked()
            {
                self.choose_zip();
            }
            if btn(
                ui,
                rect(x + 186., y + 108., 48., 48.),
                "link",
                "",
                "在浏览器打开 CurseForge",
                Tone::Glass,
            )
            .clicked()
            {
                self.open_site("https://www.curseforge.com/minecraft");
            }
            line(
                ui,
                rect(x, y + 175., area.width() * 0.52, 24.),
                "未配置在线目录，可导入只含本地文件的整合包。",
                13.,
                false,
                TEXT,
                Align::Min,
            );
            return;
        }
        let mut browser = self
            .sources
            .remove(&source)
            .unwrap_or_else(|| Browser::new(source));
        ui.push_id(source, |ui| browser.page(self, ui, area));
        self.sources.insert(source, browser);
    }
}
