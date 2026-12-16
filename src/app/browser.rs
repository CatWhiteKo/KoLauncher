//! 整合包和实例内容共用的目录。各窗口独立保存来源、查询、项目、页码与浏览位置。
mod filters;
mod icons;
use super::home::loader_title;
use super::*;

enum Results {
    Projects(packs::Page<packs::Project>),
    Versions(packs::Page<packs::Release>),
}

// 版本请求和项目核验共用同一轮生命周期。取消、切换或刷新时一起释放两个接收端。
struct Request {
    task: Option<Task<Results>>,
    confirmed: Option<Receiver<packs::Project>>,
}

impl Request {
    fn start(ctx: &Context, query: packs::Query, project: Option<packs::Project>) -> Self {
        // 只有索引项目首次打开时才需要中途通知。普通列表、已确认项目都只接收最终结果。
        let (notify, confirmed) = if project
            .as_ref()
            .is_some_and(packs::Project::needs_confirmation)
        {
            let (sender, receiver) = mpsc::channel();
            (Some((sender, ctx.clone())), Some(receiver))
        } else {
            (None, None)
        };
        let task = Task::start(ctx, "获取目录", move |job| {
            let Some(mut item) = project else {
                return Ok(Results::Projects(packs::search(&query, job)?));
            };
            if let Some((sender, ctx)) = notify {
                // 核对完归属立刻让阅读器拉取正文。当前工作线程同时继续获取版本，无需等界面再发起请求。
                item = item.confirm_source(job)?;
                job.check()?;
                ensure!(sender.send(item.clone()).is_ok(), "项目已关闭。");
                ctx.request_repaint();
            }
            Ok(Results::Versions(packs::versions(&query, &item, job)?))
        });
        Self {
            task: Some(task),
            confirmed,
        }
    }
}

pub(crate) struct Browser {
    query: packs::Query,
    // 嵌入实例窗口时，目标和类别由打开此目录的侧栏页固定，不能跟随主画布上的其他实例。
    embedded: bool,
    filters: filters::Panel,
    target: String,
    project: Option<packs::Project>,
    reader: article::Reader,
    // 栏宽属于当前来源，换项目可沿用拖动后的尺寸。新项目始终能直接看到可下载版本。
    version_width: Option<f32>,
    versions_folded: bool,
    projects: Option<packs::Page<packs::Project>>,
    versions: Option<packs::Page<packs::Release>>,
    search_offset: usize,
    cursor: Option<usize>,
    project_cursor: Option<usize>,
    version_filter: String,
    // 拼音和其他输入法的候选串只交给编辑框，既不进入查询快照，也不带到官网搜索。
    composition: Option<String>,
    pending: Option<Request>,
    delayed: Option<Instant>,
    error: String,
    reset: bool,
    // 仅保留本页主动打开过的已核对项目，原始列表不改写，手动刷新仍可从索引重新核对。
    confirmed: HashMap<String, packs::Project>,
    icons: icons::Icons,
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

/// 发布版本常写在文件名末尾。右栏收窄时先省略扩展名，再从中间缩短，仍能区分相邻的构建。
fn release_title(ui: &Ui, title: &str, width: f32) -> String {
    let measure = |text: &str| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), face(15., true), TEXT)
    };
    let title = title.replace(['\r', '\n'], " ");
    if measure(&title).size().x <= width {
        return title;
    }
    let stem = title
        .rsplit_once('.')
        .filter(|(_, ext)| matches!(ext.to_ascii_lowercase().as_str(), "zip" | "mrpack" | "jar"))
        .map_or(title.as_str(), |(name, _)| name);
    let full = measure(stem);
    if full.size().x <= width {
        return stem.to_owned();
    }
    // 按已排版的字形宽度切分，中文、数字和比例字体共用同一套计算，不在 UTF-8 码点中间截断。
    let Some(row) = full.rows.first() else {
        return title;
    };
    let budget = width - measure("…").size().x - 3.;
    let tail = row
        .glyphs
        .partition_point(|glyph| glyph.pos.x < row.size.x - budget * 0.42);
    let Some(first) = row.glyphs.get(tail) else {
        return title;
    };
    let prefix = budget - (row.size.x - first.pos.x);
    let head =
        row.glyphs[..tail].partition_point(|glyph| glyph.pos.x + glyph.advance_width <= prefix);
    row.glyphs[..head]
        .iter()
        .map(|g| g.chr)
        .chain(std::iter::once('…'))
        .chain(row.glyphs[tail..].iter().map(|g| g.chr))
        .collect()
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
            // 整合包与官网一样默认按相关性排序，实例内的模组目录继续使用原先的顺序。
            sort: if matches!(source, Source::Modrinth | Source::CurseForge) {
                0
            } else {
                2
            },
            limit: if source == Source::CurseForge { 30 } else { 20 },
            ..Default::default()
        };
        Self {
            query,
            embedded: false,
            filters: Default::default(),
            target: String::new(),
            project: None,
            reader: article::Reader::default(),
            version_width: None,
            versions_folded: false,
            projects: None,
            versions: None,
            search_offset: 0,
            cursor: None,
            project_cursor: None,
            version_filter: String::new(),
            composition: None,
            pending: None,
            delayed: None,
            error: String::new(),
            reset: true,
            confirmed: HashMap::new(),
            icons: icons::Icons::default(),
        }
    }

    // 切回实例内已访问的来源前核对兼容条件，避免复用其他游戏版本的下载入口。
    pub(super) fn compatible(&self, item: &Instance, loader: &str) -> bool {
        self.target == item.id && self.query.mc == item.version && self.query.loader == loader
    }

    pub(super) fn targets(&self, id: &str) -> bool {
        self.target == id
    }

    // 实例页从固定目标开始，独立于添加实例页的项目、搜索词与加载器选项。
    pub(super) fn for_instance(source: Source, item: &Instance, loader: &str) -> Self {
        let mut browser = Self::new(source);
        browser.target.clone_from(&item.id);
        browser.query.kind = Kind::Mod;
        browser.query.sort = 2;
        browser.query.loader = loader.to_owned();
        browser.query.mc.clone_from(&item.version);
        browser
    }

    /// 资源包和光影包根据 Minecraft 版本筛选，不能误用实例加载器作为 Modrinth 分类。
    pub(crate) fn media(
        ctx: &Context,
        lib: &Library,
        source: Source,
        item: &Instance,
        kind: Kind,
    ) -> Self {
        debug_assert!(matches!(kind, Kind::Resource | Kind::Shader));
        let mut browser = Self::new(source);
        browser.embedded = true;
        browser.target.clone_from(&item.id);
        browser.query.kind = kind;
        browser.query.sort = if source == Source::CurseForge { 2 } else { 0 };
        browser.fetch(ctx, lib);
        browser
    }

    pub(crate) fn source(&self) -> Source {
        self.query.source
    }

    pub fn loaded(&self) -> bool {
        self.projects.is_some() || self.pending.is_some() || self.delayed.is_some()
    }

    /// 只有添加实例中的整合包详情占用常驻侧栏让出的空间，独立管理窗口保持原布局。
    pub(super) fn pack_detail(&self) -> bool {
        !self.embedded && self.project.as_ref().is_some_and(|p| p.kind == Kind::Pack)
    }

    pub fn leave(&mut self) {
        // 只取消可重建的目录和封面请求。回到来源时继续同一页，安装任务的生命周期由主窗口管理。
        if self.pending.take().is_some() || self.delayed.is_some() {
            self.delayed = Some(Instant::now());
        }
        self.icons
            .pause(self.query.kind == Kind::Pack && self.projects.is_some());
        self.composition = None;
        self.reader.leave();
        // 取消浮层内尚未结束的候选搜索，生效的条件保留在 query 中。
        self.filters = Default::default();
    }

    fn sync_target(&mut self, lib: &Library) {
        if self.query.kind == Kind::Pack {
            return;
        }
        if !self.embedded && lib.instance(&self.target).is_none() {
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
        if project.is_some() {
            self.versions = None;
        } else {
            self.projects = None;
            self.confirmed.clear();
            self.icons.pause(self.query.kind == Kind::Pack);
        }
        let mut query = self.query.clone();
        query.term = query.term.trim().to_owned();
        query.mc = query.mc.trim().to_owned();
        if query.kind != Kind::Pack && lib.instance(&self.target).is_none() {
            self.error = "请先安装一个游戏实例。".into();
            return;
        }
        if query.kind == Kind::Mod && query.loader.is_empty() {
            self.error = "为目标实例选择模组加载器，再浏览兼容模组。".into();
            return;
        }
        if query.kind != Kind::Pack
            && query.source == Source::CurseForge
            && !query.loader.is_empty()
            && query.mc.is_empty()
        {
            self.error = "请填写要筛选的游戏版本。".into();
            return;
        }
        // 版本页的筛选从空白开始，避免用项目标题误筛选具体发布版本。
        if project.is_some() {
            query.term = self.version_filter.trim().to_owned();
        } else if query.kind == Kind::Pack
            && let Some(page) = packs::cached_search(&query)
        {
            // 热页可在同一帧显示，不必先闪过空白等待页。分页和图标回收与在线结果共用同一路径。
            self.receive(ctx, lib, Ok(Results::Projects(page)));
            // 翻页按钮在列表末尾处理，命中缓存时没有后台线程通知下一帧重绘。
            ctx.request_repaint();
            return;
        }
        self.pending = Some(Request::start(ctx, query, project));
    }

    fn receive(&mut self, ctx: &Context, lib: &Library, result: Result<Results>) {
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
            Ok(Results::Projects(list)) => {
                self.icons.retain_page(&list.items);
                self.projects = Some(list);
            }
            Ok(Results::Versions(list)) => self.versions = Some(list),
            Err(e) => {
                self.error = format!("{e:#}");
                eprintln!("项目目录，{}", self.error);
            }
        }
    }

    fn poll(&mut self, ctx: &Context, lib: &Library) {
        if let Some(request) = &mut self.pending {
            // 先读取终态再取中间通知。即使版本命中缓存且同帧返回，也先应用官方项目身份。
            let result = Task::take(&mut request.task);
            if let Some(item) = request.confirmed.as_ref().and_then(|rx| rx.try_recv().ok()) {
                request.confirmed = None;
                self.confirmed.insert(item.id.clone(), item.clone());
                self.project = Some(item);
            }
            if let Some(result) = result {
                self.pending = None;
                self.receive(ctx, lib, result);
            }
        }
        self.icons.poll(ctx);
    }

    /// 虚拟列表滚动到哪一段才下载那一段的图标，进入详情时只补齐当前项目的图标。
    fn load_icons(&mut self, ctx: &Context, visible: std::ops::Range<usize>) {
        let items = if let Some(project) = &self.project {
            std::slice::from_ref(project)
        } else if let Some(page) = &self.projects {
            &page.items[visible]
        } else {
            return;
        };
        self.icons.load(ctx, items);
    }

    fn back(&mut self) {
        self.pending = None;
        self.delayed = None;
        self.error.clear();
        self.project = None;
        self.versions_folded = false;
        self.reader.clear();
        self.versions = None;
        self.cursor = self.project_cursor.take();
        self.query.offset = self.search_offset;
        self.version_filter.clear();
        self.composition = None;
        // 项目页和版本页使用不同的滚动 ID，返回时保留原项目位置。
        self.reset = false;
    }

    /// 整合包使用组合筛选栏。单独的资源和模组只显示该平台实际支持的排序项。
    fn sort_menu(&mut self, ui: &Ui, area: Rect) -> bool {
        let sorts = if self.query.source == Source::Modrinth {
            packs::filters::sorts(Source::Modrinth)
        } else {
            &[(2, "热门推荐"), (6, "最多下载"), (3, "最近更新")][..]
        };
        let label = sorts
            .iter()
            .find(|(id, _)| *id == self.query.sort)
            .map_or("排序", |(_, s)| *s);
        let pick = btn(ui, area, "down", label, "排序方式", Tone::Plain);
        let mut changed = false;
        Popup::menu(&pick).show(|ui| {
            for &(value, name) in sorts {
                if ui
                    .add(Button::selectable(self.query.sort == value, name))
                    .clicked()
                {
                    changed = self.query.sort != value;
                    self.query.sort = value;
                    ui.close();
                }
            }
        });
        changed
    }

    /// 先为右栏选取实际宽度，再把剩余区域全部给正文。只限制本帧显示值，窗口放大时恢复手动栏宽。
    fn divider(&mut self, ui: &Ui, area: Rect) -> f32 {
        if self.embedded {
            return area.center().x;
        }
        if !self.pack_detail() {
            return area.left() + (area.width() * 0.55).clamp(380., 790.);
        }
        if self.versions_folded {
            return area.right() - 30.;
        }
        // 最小窗口也保留标题、翻译进度、项目链接和版本筛选的位置。两栏中间留出独立命中区。
        let max = (area.width() - 410.).max(270.);
        let preferred = self
            .version_width
            .unwrap_or_else(|| (area.width() * 0.34).clamp(282., 440.));
        let position = |width: f32| area.right() - 16. - width.clamp(270., max).round();
        let x = position(preferred);
        let track = rect(x - 6., area.top() + 48., 12., area.height() - 62.);
        let drag = ui
            .interact(track, ui.id().with("pack-split"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::ResizeHorizontal)
            .on_hover_text("拖动调整版本栏宽度，双击恢复自动布局");
        // 拖动基于指针绝对位置，不累加帧间误差。双击后立即按当前窗口重算。
        let x = if drag.double_clicked() {
            self.version_width = None;
            position((area.width() * 0.34).clamp(282., 440.))
        } else if drag.dragged()
            && let Some(pointer) = drag.interact_pointer_pos()
        {
            let width = (area.right() - 16. - pointer.x).clamp(270., max);
            self.version_width = Some(width);
            position(width)
        } else {
            x
        };
        let active = drag.hovered() || drag.dragged();
        let color = if active { MINT } else { DIVIDER };
        ui.painter().vline(
            x,
            track.y_range(),
            Stroke::new(if active { 2.0_f32 } else { 1.0_f32 }, color),
        );
        ui.painter().rect_filled(
            Rect::from_center_size(pos2(x, track.center().y), vec2(4., 36.)),
            2,
            if active { MINT } else { OUTLINE },
        );
        x
    }

    /// 当前页只有一个关键词输入框。分别返回有效文字变化与主动回车，输入法预编辑不触发任一操作。
    fn keyword(&mut self, ui: &mut Ui, area: Rect, key: &str, hint: &str) -> (bool, bool) {
        let value = if self.project.is_some() {
            &mut self.version_filter
        } else {
            &mut self.query.term
        };
        // egui 会把预编辑内容写进 TextEdit 绑定的字符串。输入法提交时可能在同一帧先发空候选，
        // 因此以本帧最后一次候选或提交为准，不把其他输入框的事件应用到当前页。
        let (composing, cancelled) = ui.input(|input| {
            let mut composing = false;
            let mut cancelled = false;
            for event in &input.events {
                match event {
                    Event::Ime(ImeEvent::Preedit(text)) => {
                        composing = true;
                        cancelled = text.is_empty();
                    }
                    Event::Ime(ImeEvent::Commit(_)) => composing = false,
                    Event::Ime(ImeEvent::Disabled) => cancelled = true,
                    _ => {}
                }
            }
            (composing, cancelled)
        });
        // 获得焦点的同一帧也可能收到第一个候选。先交给临时文本，控件绘制后再判断实际焦点。
        if composing && self.composition.is_none() {
            self.composition = Some(value.clone());
        }
        let edit = search(
            ui,
            area,
            key,
            self.composition.as_mut().unwrap_or(&mut *value),
            hint,
        );
        if let Some(draft) = self.composition.take() {
            // 候选期间可以停留任意时长。失焦放弃尚未选定的文字，只有最终编辑结果才更新查询。
            if composing || !edit.changed() {
                if !cancelled && edit.has_focus() {
                    self.composition = Some(draft);
                }
                return (false, false);
            }
            *value = draft;
        }
        // 回车立即使用当前筛选并取消防抖，不能同时激活上一次的查询结果。
        let submit = edit.lost_focus()
            && edit
                .ctx
                .input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        (edit.changed(), submit)
    }

    fn toolbar(&mut self, ui: &mut Ui, area: Rect, divider: f32, app: &mut Launcher) -> f32 {
        let (x, y, right) = (area.left(), area.top(), area.right());
        let source = self.query.source;
        let cf = source == Source::CurseForge;
        let full_catalog = !self.embedded
            && matches!(app.page, Page::Packs(Source::Modrinth | Source::CurseForge));
        let mut refresh = false;
        let mut edited = false;
        let mut next_y = y + 50.;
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
        // 目录页将「官网查看」和刷新并排放置。筛选控件统一按操作区左沿留白，
        // 详情页已有项目主页入口，保留完整的版本栏宽度。
        let show_site = cf && self.project.is_none();
        let actions = right - if show_site { 92. } else { 46. };
        // 列表或版本请求失败时突出当前页面的官网入口，不自动跳转或丢弃筛选。
        let site_tone = if cf && !self.error.is_empty() {
            Tone::Active
        } else {
            Tone::Plain
        };
        if let Some(project) = self.project.as_ref() {
            let at = source == Source::AtLauncher;
            let right_start = divider + 16.;
            let left_end = divider - 20.;
            // 项目标识紧贴返回入口。作者与下载次数放在同一行，避免重复占用下方正文。
            let art = rect(x + 50., y - 2., 44., 44.);
            if let Some(texture) = self.icons.texture(project) {
                Image::new((texture.id(), art.size()))
                    .corner_radius(9)
                    .paint_at(ui, art);
            } else {
                glyph(ui, "world", art.shrink(4.), TEXT);
            }
            let start = art.right() + 12.;
            // 先从右向左留出官网与翻译按钮的实际宽度。进度和重试状态会变宽，
            // 标题与署名始终在按钮前截止，窄窗口中的完整内容由原有悬浮提示提供。
            let mut text_end = left_end;
            if !project.website.is_empty() {
                text_end -= 47.;
            }
            if project.kind == Kind::Pack {
                text_end = self.reader.translation_button(ui, text_end, y) - 9.;
            }
            let available = (text_end - start).max(1.);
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
                    site_tone,
                )
                .clicked()
            {
                app.open_site(&project.website);
            }
            // 收起时只保留标题栏的展开图标。版本请求、筛选、翻页和正文任务都保留在当前来源。
            if self.pack_detail() {
                let (bounds, icon, tip) = if self.versions_folded {
                    (
                        rect(right - 38., y, 38., 39.),
                        "show-versions",
                        "展开版本列表",
                    )
                } else {
                    (
                        rect(divider - 15., y, 30., 39.),
                        "fold-versions",
                        "收起版本列表，展开介绍",
                    )
                };
                if btn(ui, bounds, icon, "", tip, Tone::Tab).clicked() {
                    self.versions_folded = !self.versions_folded;
                    // 收起后筛选框不再接收输入法结束事件，直接丢弃候选，保留已提交的筛选词。
                    self.composition = None;
                    ui.ctx().request_discard("重新分配整合包介绍和版本栏");
                    return next_y;
                }
                if self.versions_folded {
                    return next_y;
                }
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
                (edited, refresh) = self.keyword(
                    ui,
                    rect(end - field_width, y, field_width, 39.),
                    "versions",
                    if at {
                        "筛选本地版本"
                    } else if matches!(self.query.kind, Kind::Resource | Kind::Shader) {
                        "筛选版本"
                    } else {
                        "筛选版本或加载器"
                    },
                );
            }
        } else if full_catalog {
            let mut changed = false;
            // 四种分类使用相同的项目入口。切换后重建适用的条件，不把原始筛选带入其他种类。
            ui.painter().rect_filled(rect(x, y, 295., 36.), 9, PANEL);
            let kinds = [
                (Kind::Pack, "整合包"),
                (Kind::Mod, "模组"),
                (Kind::Resource, "资源包"),
                (Kind::Shader, "光影包"),
            ];
            // 分类共享同一位置动画。先绘制滑动底色，再叠加全部文字。
            let slot = |i: usize| rect(x + 4. + 72. * i as f32, y + 3., 71., 30.);
            if let Some(i) = kinds.iter().position(|(kind, _)| self.query.kind == *kind) {
                liquid::selection(ui, ui.id().with("catalog-kinds"), slot(i), ACCENT_FILL);
            }
            for (i, (kind, label)) in kinds.into_iter().enumerate() {
                let active = self.query.kind == kind;
                if btn(
                    ui,
                    slot(i),
                    "",
                    label,
                    "",
                    if active { Tone::Selected } else { Tone::Tab },
                )
                .clicked()
                    && !active
                {
                    self.query.kind = kind;
                    self.query.filters = Default::default();
                    self.filters = Default::default();
                    self.query.sort = if kind == Kind::Pack || !cf { 0 } else { 2 };
                    self.query.term.clear();
                    self.composition = None;
                    self.query.loader.clear();
                    self.query.mc.clear();
                    // 从整合包切换到独立内容时优先选中当前实例。后续由目标下拉框独立控制。
                    if kind != Kind::Pack && self.target.is_empty() {
                        self.target.clone_from(&app.current);
                    }
                    self.sync_target(&app.lib);
                    changed = true;
                }
            }
            (edited, refresh) = self.keyword(
                ui,
                rect(x + 305., y, right - x - if cf { 430. } else { 305. }, 36.),
                "catalog-search",
                &format!("搜索 {}", source_name(source)),
            );
            if cf
                && btn(
                    ui,
                    rect(right - 115., y, 115., 36.),
                    "folder",
                    "导入实例",
                    "选择整合包 ZIP 或 MMC 实例配置，也可直接拖入实例目录",
                    Tone::Plain,
                )
                .clicked()
            {
                app.choose_pack();
            }
            let y = y + 44.;
            next_y += 43.;
            if self.query.kind != Kind::Pack {
                let width = (actions - x - 334.).clamp(170., 310.);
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
                            .add(Button::selectable(self.target == item.id, item.label()))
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
                if self.query.kind == Kind::Mod {
                    let caption = if self.query.loader.is_empty() {
                        "选择加载器"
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
                    if app
                        .lib
                        .instance(&self.target)
                        .is_some_and(|i| i.loader.is_empty())
                    {
                        Popup::menu(&pick).show(|ui| {
                            for value in ["", "fabric", "quilt", "forge", "neoforge"] {
                                let name = if value.is_empty() {
                                    "选择加载器"
                                } else {
                                    loader_title(value)
                                };
                                if ui
                                    .add(Button::selectable(value == self.query.loader, name))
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
                changed |= self.sort_menu(ui, rect(actions - 132., y, 130., 36.));
            }
            if changed {
                self.query.offset = 0;
                refresh = true;
            }
        } else if self.embedded {
            // 来源和实例已由标题栏标明。搜索、兼容版本和排序共占一行，右边留出操作区。
            let kind = if self.query.kind == Kind::Resource {
                "资源包"
            } else {
                "光影包"
            };
            (edited, refresh) = self.keyword(
                ui,
                rect(x, y, actions - x - 257., 36.),
                "media-search",
                &format!("搜索{kind}"),
            );
            let version = rect(actions - 247., y, 126., 36.);
            let text = format!("Minecraft {}", self.query.mc);
            line(ui, version, &text, 14., false, MUTED, Align::Center);
            ui.interact(version, ui.id().with("media-version"), Sense::hover())
                .on_hover_text(text);
            if self.sort_menu(ui, rect(actions - 111., y, 111., 36.)) {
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
            (edited, refresh) =
                self.keyword(ui, rect(x, y, actions - x, 36.), "project", &placeholder);
        }
        // 两站整合包共用第二行，最右侧的操作区不与排序和重置控件重叠。
        let packs = self.project.is_none()
            && self.query.kind == Kind::Pack
            && matches!(source, Source::CurseForge | Source::Modrinth);
        if packs {
            next_y = y + 91.;
            if self
                .filters
                .show(ui, app, rect(x, y + 44., actions - x, 34.), &mut self.query)
            {
                self.query.offset = 0;
                refresh = true;
            }
        }
        let refresh_y = if full_catalog && self.project.is_none() {
            y + 44.
        } else {
            y
        };
        // 搜索和回车始终留在启动器内，只有主动点击官网图标才打开浏览器。
        if show_site
            && btn(
                ui,
                rect(right - 82., refresh_y, 36., 36.),
                "link",
                "",
                "在官网查看当前筛选结果",
                site_tone,
            )
            .clicked()
        {
            // 只使用公开的版本和分类条件，实例名称、私有版本标记和本地路径都不会传给官网。
            let mut query = self.query.clone();
            if query.kind != Kind::Pack && !packs::minecraft_version(&query.mc) {
                query.mc.clear();
            }
            if let Some(url) = app.report(packs::search_website(&query)) {
                app.open_site(url.as_str());
            }
        }
        if btn(
            ui,
            rect(right - 36., refresh_y, 36., 36.),
            "refresh",
            "",
            "刷新列表",
            Tone::Plain,
        )
        .clicked()
        {
            packs::refresh();
            // 主动刷新必须重新核对索引项目，不能再利用刚才打开过的目录条目和旧图标。
            self.confirmed.clear();
            self.icons.pause(false);
            if let Some(original) = self
                .project_cursor
                .and_then(|index| self.projects.as_ref()?.items.get(index))
                .filter(|item| item.needs_confirmation())
            {
                self.project = Some(original.clone());
            }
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
            let delay = if self.query.kind == Kind::Pack {
                260
            } else {
                380
            };
            self.delayed = Some(Instant::now() + Duration::from_millis(delay));
        }
        next_y
    }

    pub(crate) fn page(&mut self, app: &mut Launcher, ui: &mut Ui, area: Rect) {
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
        // 主窗口预留导航栏，实例窗口传入的已经是正文区。详情页两列共用同一分隔坐标。
        let mut area = if self.embedded {
            area
        } else {
            Rect::from_min_max(area.min + vec2(22., 114.), area.max - vec2(22., 0.))
        };
        // 超宽窗口把图文和列表作为整体居中，阅读模式进一步收束行长。
        if self.pack_detail() {
            let limit = if self.versions_folded { 980. } else { 1440. };
            area = area.shrink2(vec2(((area.width() - limit) * 0.5).max(0.), 0.));
        }
        let folded = self.versions_folded;
        let divider = self.divider(ui, area);
        let top = self.toolbar(ui, area, divider, app);
        if folded != self.versions_folded {
            // 命中发生在旧布局，等同一帧的重排完成再绘制新栏，避免展开时出现负宽版本列表。
            return;
        }
        // 先让输入框消费本帧的按键，再判断防抖时间。继续输入或回车时不会先发出上一轮关键词。
        if self.composition.is_none()
            && let Some(when) = self.delayed
        {
            let now = Instant::now();
            if now >= when {
                self.fetch(&app.ctx, &app.lib);
            } else {
                app.ctx.request_repaint_after(when - now);
            }
        }
        let version = self.project.is_some();
        let left = area.left();
        let right = area.right();
        let pending = self.pending.is_some() || self.delayed.is_some();
        if self.versions_folded
            && let Some(project) = &self.project
        {
            // 收起后释放版本列表的键盘和滚动热区，正文滚动条与标题最右侧的图标对齐。
            let reading = rect(left, top + 2., area.width(), area.bottom() - top - 16.);
            self.reader.show(ui, app, reading, project, pending);
            self.load_icons(ui.ctx(), 0..0);
            return;
        }
        let x = if version { divider + 16. } else { left };
        let (len, total) = if version {
            self.versions.as_ref().map(|p| (p.items.len(), p.total))
        } else {
            self.projects.as_ref().map(|p| (p.items.len(), p.total))
        }
        .unwrap_or_default();
        // 结果数与页码固定在列表底部，翻页请求期间不引起内容区跳动。
        let footer = if total > 0 || pending { 48. } else { 12. };
        ui.painter()
            .hline(x..=right, top - 5., Stroke::new(1.0_f32, DIVIDER));
        let mut list = rect(x, top, right - x, area.bottom() - top - footer);
        // 初始视口按整行分配高度，避免只露出下一行的文字边缘或半个下载图标。
        let preferred = if version { 54. } else { 64. };
        let minimum = if version { 50. } else { 58. };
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
            // 整合包已在分隔处绘制可拖动的把手，其他类型继续使用原来的固定分界线。
            if !self.pack_detail() {
                ui.painter().vline(
                    divider,
                    area.top() - 2. ..=reading.bottom(),
                    Stroke::new(1.0_f32, DIVIDER),
                );
            }
            self.reader.show(ui, app, reading, project, pending);
        }
        if pending {
            // 网络请求没有准确百分比，复用统一的弹性进度及重绘节奏。
            liquid::progress(
                ui,
                ui.id()
                    .with(("catalog-progress", self.query.source, version)),
                rect(list.left(), top - 5., list.width(), 3.),
                None,
                MINT,
            );
        }
        let mut nested = ui.new_child(UiBuilder::new().max_rect(list).id_salt((
            "browser",
            self.query.source,
            version,
        )));
        nested.set_clip_rect(list.intersect(ui.clip_rect()));
        nested.spacing_mut().item_spacing.y = 0.;
        let mut selected = None;
        let mut visible = 0..0;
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
                    // egui 会额外分配边界外的一行。只对真正进入视口的项目测量文字、加载图标。
                    if !ui.is_rect_visible(area) {
                        continue;
                    }
                    if !version {
                        if visible.is_empty() {
                            visible.start = index;
                        }
                        visible.end = index + 1;
                    }
                    let active =
                        (r.hovered() || r.has_focus() || self.cursor == Some(index)) && !pending;
                    // 悬停、焦点和键盘选中直接使用同一套固定底色与边框。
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
                            Stroke::new(1.0_f32, DIVIDER),
                        );
                    }
                    let x = area.left() + if version { 10. } else { 64. };
                    let width = area.right() - x - if version { 44. } else { 54. };
                    let (title, detail, caption, hint) = if version {
                        let item = &self.versions.as_ref().expect("版本页").items[index];
                        // 分栏后用紧凑的两行呈现版本与兼容信息，右端只保留实际下载或导入动作。
                        let size = item.size().map(bytes_text).unwrap_or_default();
                        let games = item.game_label();
                        let mut fields = [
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
                        .collect::<Vec<_>>();
                        // 日期与兼容信息按真实宽度竞争同一行。整项移到悬浮提示，避免显示半个数字或多余分隔点。
                        let mut info = fields.join(" · ");
                        let mut date = item.date().to_owned();
                        let hint = [&item.name, &info, &date]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .map(String::as_str)
                            .collect::<Vec<_>>()
                            .join("\n");
                        let span = |s: &str| {
                            ui.painter()
                                .layout_no_wrap(s.to_owned(), face(13., false), MUTED)
                                .size()
                                .x
                        };
                        let room = if date.is_empty() {
                            width
                        } else {
                            width - span(&date) - 10.
                        };
                        if span(&info) > room && !size.is_empty() && fields.len() > 1 {
                            fields.pop();
                            info = fields.join(" · ");
                        }
                        if span(&info) > room {
                            date.clear();
                        }
                        (release_title(ui, &item.name, width), info, date, hint)
                    } else {
                        let project = &self.projects.as_ref().expect("项目页").items[index];
                        let art = centered(area.left_center() + vec2(30., 0.), 41.);
                        if let Some(texture) = self.icons.texture(project) {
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
                        let hint = format!("{}\n{}", project.name, project.description);
                        (
                            project.name.clone(),
                            project.description.clone(),
                            caption,
                            hint,
                        )
                    };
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
                        &title,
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
                            if ui.add(Button::new("查看版本详情")).clicked() {
                                ui.close();
                                app.open_site(&item.website);
                            }
                        });
                    }
                    r.on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(hint);
                }
            });
        }
        // 页码在翻页时保持对齐；窄版详情靠右排按钮，避免计数覆盖版本页码。
        if total > 0 && !pending {
            let y = area.bottom() - 41.;
            let footer = rect(list.left(), y - 4., list.width(), 40.);
            ui.painter().rect_filled(footer, 7, SURFACE);
            let index = self.query.offset / self.query.limit;
            let last = total.div_ceil(self.query.limit);
            let count = format!("共 {total} {}", if version { "个版本" } else { "项" });
            line(
                ui,
                rect(footer.left() + 12., y, footer.width() - 195., 32.),
                &count,
                13.,
                false,
                MUTED,
                Align::Min,
            );
            if last > 1 {
                let center = footer.right() - 86.;
                line(
                    ui,
                    rect(center - 46., y, 92., 32.),
                    &format!("{} / {last}", index + 1),
                    14.,
                    true,
                    TEXT,
                    Align::Center,
                );
                let keys = accepts_shortcuts(ui) && !ui.ctx().wants_keyboard_input();
                for (valid, x, key, tip, step, shortcut) in [
                    (
                        index > 0,
                        center - 80.,
                        "back",
                        "上一页 · Page Up",
                        -1,
                        Key::PageUp,
                    ),
                    (
                        index + 1 < last,
                        center + 48.,
                        "forward",
                        "下一页 · Page Down",
                        1,
                        Key::PageDown,
                    ),
                ] {
                    let box_ = rect(x, y, 32., 32.);
                    let mut controls = ui.new_child(UiBuilder::new().max_rect(box_));
                    if !valid {
                        controls.disable();
                    }
                    if valid && keys && ui.input_mut(|i| i.consume_key(Modifiers::NONE, shortcut))
                        || btn(&controls, box_, key, "", tip, Tone::Tab).clicked()
                    {
                        self.query.offset = index.saturating_add_signed(step) * self.query.limit;
                        self.fetch(&app.ctx, &app.lib);
                        return;
                    }
                }
            }
        }
        let Some(index) = selected else {
            // 页码和点击处理完才调度当前视口，避免离开列表前又启动一组无用请求。
            // 详情标题的图标不依赖版本结果，可与正文和版本同时加载。
            if version || !pending {
                self.load_icons(ui.ctx(), visible);
            }
            return;
        };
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
            } else if let Some(item) = app
                .lib
                .instance(&self.target)
                .filter(|item| item.version == self.query.mc)
            {
                Some(item.clone())
            } else {
                app.warn("目标实例或游戏版本已改变，请刷新后重新选择。");
                return;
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
            self.project = Some(self.confirmed.get(&project.id).unwrap_or(project).clone());
            self.composition = None;
            self.reader.clear();
            self.fetch(&app.ctx, &app.lib);
        }
    }
}

impl Launcher {
    pub(super) fn choose_pack(&mut self) {
        if self.transfer.is_some() {
            self.warn("请等待当前任务完成。");
            return;
        }
        if let Some(file) = rfd::FileDialog::new()
            .set_title("选择整合包 ZIP、instance.cfg 或 mmc-pack.json")
            .add_filter("整合包与实例配置", &["zip", "cfg", "json"])
            .pick_file()
        {
            self.local_pack(file);
        }
    }

    pub(super) fn pack_page(&mut self, ui: &mut Ui, area: Rect, source: Source) {
        let mut browser = self
            .sources
            .remove(&source)
            .unwrap_or_else(|| Browser::new(source));
        let detail = browser.pack_detail();
        ui.push_id(source, |ui| browser.page(self, ui, area));
        if detail != browser.pack_detail() {
            // 列表进入项目与返回都在同一帧切换实例栏，保留列表滚动位置，避免先画一帧窄版详情。
            ui.ctx().request_discard("切换整合包详情布局");
        }
        self.sources.insert(source, browser);
    }
}
