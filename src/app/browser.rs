//! 整合包和实例内容共用的目录。各窗口独立保存来源、查询、项目、页码与浏览位置。
use crate::locale::tr;
mod filters;
mod icons;
mod links;
use super::home::loader_title;
use super::*;

enum Results {
    // 链接任务一次交回完整身份与可选的精确发布，避免先展示未经归属核验的项目。
    Linked(Box<links::Resolved>),
    Projects(packs::Page<packs::Project>),
    Versions(packs::Page<packs::Release>),
}

// 版本请求、展示快照和项目核验共用同一轮生命周期。取消、切换或刷新时一起释放接收端。
struct Request {
    task: Option<Task<Results>>,
    snapshot: Receiver<Results>,
    confirmed: Option<Receiver<packs::Project>>,
    // 只有单纯翻页才携带上一页。新筛选、切换实例或项目时随请求丢弃，不复用过期行。
    previous: Option<PreviousPage>,
}

struct PreviousPage {
    offset: usize,
    cursor: Option<usize>,
    content: Results,
}

/// 只有在线项目目录使用别名。搜索、页预取和官网链接共用同一份有效词，不修改输入框原文。
fn normalize_search(query: &mut packs::Query) {
    query.term = if query.kind == Kind::Mod {
        packs::managed::labels::online(query.term.trim())
    } else {
        query.term.trim().to_owned()
    };
    query.mc = query.mc.trim().to_owned();
}

#[cfg(test)]
#[test]
fn failed_page_keeps_previous_catalog_and_search_terms() -> Result<()> {
    // 注入失败的下一页预取任务，走真实的翻页与结果接收逻辑，不发起联网请求。
    let temp = tempfile::tempdir()?;
    let ctx = Context::default();
    let lib = Library::open(temp.path().to_owned())?;
    let mut browser = Browser::new(Source::Modrinth);
    let (project, _) = packs::cached_test_project(&lib.root, 1, Kind::Pack)?;
    browser.projects = Some(packs::Page { items: vec![project], total: 120 });
    browser.query.offset = 40;
    browser.query.term = "offline-pagination".into();
    browser.cursor = Some(0);
    let mut next = browser.query.clone();
    next.offset = 60;
    browser.ahead = Some((next, Request {
        task: Some(Task::start(&ctx, "离线翻页", |_| anyhow::bail!("离线"))),
        snapshot: mpsc::channel().1,
        confirmed: None,
        previous: None,
    }));
    browser.turn_page(&ctx, &lib, 60);
    let deadline = Instant::now() + Duration::from_secs(5);
    while browser.pending.is_some() {
        ensure!(Instant::now() < deadline, "未收到翻页结果。");
        browser.poll(&ctx, &lib);
        std::thread::yield_now();
    }
    assert!(browser.page_failed && browser.error.is_empty());
    assert_eq!(browser.query.offset, 40);
    assert_eq!(browser.cursor, Some(0));
    assert_eq!(browser.projects.unwrap().items[0].id, "Project1");

    // 只有在线副本采用正式项目名，输入框和本地收藏始终使用原文。
    browser.query.kind = Kind::Mod;
    browser.query.term = " jxdl ".into();
    let mut online = browser.query.clone();
    normalize_search(&mut online);
    assert_eq!(online.term, "Create");
    assert_eq!(browser.query.term, " jxdl ");
    Ok(())
}

impl Request {
    fn start(
        ctx: &Context,
        root: &Path,
        query: packs::Query,
        project: Option<packs::Project>,
    ) -> Self {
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
        let root = root.to_owned();
        let (sender, snapshot) = mpsc::channel();
        let wake = ctx.clone();
        let task = Task::start(ctx, "获取目录", move |job| {
            // 在原请求线程先取一份本地展示页，避免首页预热和界面线程等待磁盘。
            // 收到快照即可浏览，真正的项目授权、附件和下载仍由后续在线请求确认。
            job.check()?;
            // 地址在本地解析。即使解析失败也不走首页快照、关键词搜索或站外索引。
            if project.is_none() && packs::Query::looks_like_link(&query.term) {
                let resolved = query.resolve_link(job)?;
                return Ok(Results::Linked(Box::new(resolved)));
            }
            let cached = match &project {
                Some(item) => packs::display_versions(&root, &query, item).map(Results::Versions),
                None => packs::home_page(&root, &query, job).map(Results::Projects),
            };
            job.check()?;
            if let Some(page) = cached {
                ensure!(sender.send(page).is_ok(), "目录已关闭。");
                wake.request_repaint();
            }
            let Some(item) = project else {
                return Ok(Results::Projects(packs::search(&root, &query, job)?));
            };
            // 文件列表只依赖项目编号，和来源核验并行。两项都成功后才开放下载操作。
            let versions = || packs::versions(&root, &query, &item, job);
            if let Some((sender, ctx)) = notify {
                let (confirmed, page) = rayon::join(
                    || -> Result<()> {
                        let project = item.clone().confirm_source(job)?;
                        job.check()?;
                        ensure!(sender.send(project).is_ok(), "项目已关闭。");
                        ctx.request_repaint();
                        Ok(())
                    },
                    versions,
                );
                confirmed?;
                return Ok(Results::Versions(page?));
            }
            Ok(Results::Versions(versions()?))
        });
        Self {
            task: Some(task),
            snapshot,
            confirmed,
            previous: None,
        }
    }
}

pub(crate) struct Browser {
    query: packs::Query,
    // 临时打开链接时保留原目录，退出详情即恢复原平台、类别与筛选。
    link_origin: Option<packs::Query>,
    // 收藏页独立筛选，返回时恢复进入前的在线目录条件及页码。
    online_query: Option<packs::Query>,
    favorite_revision: u64,
    favorite_group: String,
    group_rename: String,
    renamed: Option<Receiver<String>>,
    // 嵌入实例窗口时，目标和原目录由打开此页的侧栏固定。临时详情不能跟随主画布切换实例。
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
    // 只预读一个悬停候选。点击时接管其版本请求，让正文继续填充共享缓存。
    hover: Option<(String, Instant)>,
    detail: Option<(String, Request)>,
    article_warm: Option<Task<()>>,
    // 预取最多只向前一页，页面切换后可以直接接管已开始的请求。
    ahead: Option<(packs::Query, Request)>,
    // 命中内置或磁盘页时只在后台更新，继续允许点击、键盘操作和翻页。
    updating: bool,
    delayed: Option<Instant>,
    error: String,
    page_failed: bool,
    reset: bool,
    // 仅保留本页主动打开过的已核对项目，原始列表不改写，手动刷新仍可从索引重新核对。
    confirmed: HashMap<String, packs::Project>,
    icons: icons::Icons,
}

fn source_name(source: Source) -> &'static str {
    match source {
        Source::CurseForge => "CurseForge",
        Source::Modrinth => "Modrinth",
        Source::Ftb => tr("FTB 官方"),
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
    if crate::locale::english() {
        format!("{digits} downloads")
    } else {
        format!("{digits} 次下载")
    }
}

/// 发布版本常写在文件名末尾。右栏收窄时先省略扩展名，再从中间缩短，仍能区分相邻的构建。
pub(super) fn release_title(ui: &Ui, title: &str, width: f32) -> String {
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
        // 仅实例内专用目录会覆盖初始的整合包类型。
        let query = packs::Query::packs(source);
        Self {
            query,
            link_origin: None,
            online_query: None,
            favorite_revision: 0,
            favorite_group: String::new(),
            group_rename: String::new(),
            renamed: None,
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
            hover: None,
            detail: None,
            article_warm: None,
            ahead: None,
            updating: false,
            delayed: None,
            error: String::new(),
            page_failed: false,
            reset: true,
            confirmed: HashMap::new(),
            icons: icons::Icons::default(),
        }
    }

    // 切回实例内已访问的来源前核对兼容条件，避免复用其他游戏版本的下载入口。
    pub(super) fn compatible(&self, item: &Instance, loader: &str) -> bool {
        // 从模组目录临时查看资源包时，外层仍以原先选择的模组加载器判断目录是否可复用。
        let catalog = self.link_origin.as_ref().unwrap_or(&self.query);
        self.target == item.id && catalog.mc == item.version && catalog.loader == loader
    }

    // 实例页从固定目标开始，独立于添加实例页的项目、搜索词与加载器选项。
    pub(super) fn for_instance(
        source: Source,
        item: &Instance,
        loader: &str,
        embedded: bool,
    ) -> Self {
        let mut browser = Self::new(source);
        browser.target.clone_from(&item.id);
        browser.embedded = embedded;
        browser.query.kind = Kind::Mod;
        browser.query.sort = Kind::Mod.initial_sort(source);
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
        browser.query.sort = kind.initial_sort(source);
        browser.fetch(ctx, lib);
        browser
    }

    pub(crate) fn source(&self) -> Source {
        self.query.source
    }

    pub fn loaded(&self) -> bool {
        // 链接直接进入详情，没有先前的项目列表，切回同一目录时仍可继续阅读。
        self.project.is_some()
            || self.projects.is_some()
            || self.pending.is_some()
            || self.delayed.is_some()
    }

    /// 只有整合包详情支持折叠版本栏，独立管理窗口保持原布局。
    fn pack_detail(&self) -> bool {
        !self.embedded && self.project.as_ref().is_some_and(|p| p.kind == Kind::Pack)
    }

    pub fn leave(&mut self) {
        self.stop_prefetch();
        // 切站时让已有推荐页的更新继续完成。回来后直接接收结果，不清空列表或重置滚动位置。
        self.ahead = None;
        if !self.updating && let Some(request) = self.pending.take() {
            // 切站时取消未完成翻页，回来仍能阅读原页，不再盲目重试不可达的新页。
            if let Some(previous) = request.previous {
                self.restore_page(previous);
            } else {
                self.delayed = Some(Instant::now());
            }
        } else if self.delayed.is_some() {
            self.delayed = Some(Instant::now());
        }
        // 推荐页的缩略图已有磁盘缓存。离开时释放像素，返回时只恢复可见行。
        // FTB 未使用磁盘缩略图缓存，保留当前页以避免额外网络请求。
        self.icons.pause(self.query.source == Source::Ftb && self.projects.is_some());
        self.composition = None;
        self.reader.leave();
        // 取消浮层内尚未结束的候选搜索，生效的条件保留在 query 中。
        self.filters = Default::default();
    }

    fn sync_target(&mut self, lib: &Library) {
        if self.query.kind == Kind::Pack {
            return;
        }
        // 已有实例的内容目录固定绑定打开时的实例，目标失效后由查询入口提示。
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
        self.updating = false;
        let ahead = self.ahead.take();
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
            self.stop_prefetch();
            self.icons.pause(true);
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
        // 收藏页的搜索词只做本地匹配，只有进入具体项目才发起版本请求。
        if self.online_query.is_some() && project.is_none() {
            return;
        }
        // 在别名转换、预读和缓存查询之前接管链接；固定发布刷新也走同一套精确核验。
        if self.link_request() {
            if matches!(query.kind, Kind::Resource | Kind::Shader)
                && let Some(instance) = lib.instance(&self.target)
            {
                // 媒体目录平时不使用加载器，仅供链接实际指向模组时读取当前实例的真实值。
                query.loader.clone_from(&instance.loader);
            }
            self.pending = Some(Request::start(ctx, &lib.root, query, None));
            return;
        }
        // 版本页的筛选从空白开始，避免用项目标题误筛选具体发布版本。
        if let Some(item) = &project {
            query.term = self.version_filter.trim().to_owned();
            self.hover = None;
            // 只有同一个项目的默认版本页才能接管悬停任务，搜索和翻页始终重新匹配条件。
            let warm = self
                .detail
                .take()
                .filter(|(id, _)| *id == item.id && query.term.is_empty() && query.offset == 0);
            if !item.needs_confirmation()
                && let Some(page) = packs::cached_versions(&query, item)
            {
                self.receive(ctx, lib, Ok(Results::Versions(page)));
                ctx.request_repaint();
                return;
            }
            if let Some((_, request)) = warm {
                self.pending = Some(request);
                self.poll(ctx, lib);
                return;
            }
        } else {
            // 只转换在线模组查询。保持输入框原文、收藏夹筛选和版本号搜索不变。
            normalize_search(&mut query);
            // 内存中的最新结果直接展示。未命中时交给后台按页读取快照并联网核对。
            if let Some(page) = packs::cached_search(&query) {
                self.receive(ctx, lib, Ok(Results::Projects(page)));
                ctx.request_repaint();
                return;
            }
            // 用户在预取完成前翻页时沿用同一任务，不重复发起网络请求。
            if let Some((next, request)) = ahead
                && next == query
            {
                self.pending = Some(request);
                return;
            }
        }
        self.pending = Some(Request::start(ctx, &lib.root, query, project));
    }

    /// 切换目录、筛选或刷新会使旧的悬停目标失效，丢弃任务时也会通知后台取消。
    fn stop_prefetch(&mut self) {
        self.hover = None;
        self.detail = None;
        self.article_warm = None;
    }

    /// 在同一整合包上稳定停留后才读取正文和版本，避免滚动时为每行创建请求。
    fn prefetch(&mut self, ctx: &Context, root: &Path, hovered: Option<usize>) {
        if self.query.kind != Kind::Pack || self.query.source == Source::Ftb {
            return;
        }
        let Some(item) = hovered.and_then(|index| self.projects.as_ref()?.items.get(index)) else {
            self.hover = None;
            return;
        };
        if self.detail.as_ref().is_some_and(|(id, _)| *id == item.id) {
            self.hover = None;
            return;
        }
        let delay = Duration::from_millis(220);
        let Some((_, since)) = self.hover.as_ref().filter(|(id, _)| *id == item.id) else {
            self.hover = Some((item.id.clone(), Instant::now()));
            ctx.request_repaint_after(delay);
            return;
        };
        let remaining = delay.saturating_sub(since.elapsed());
        if !remaining.is_zero() {
            ctx.request_repaint_after(remaining);
            return;
        }
        let project = self.confirmed.get(&item.id).unwrap_or(item).clone();
        self.stop_prefetch();
        let mut query = self.query.clone();
        query.offset = 0;
        query.term.clear();
        query.mc = query.mc.trim().to_owned();
        let request = Request::start(ctx, root, query, Some(project.clone()));
        self.detail = Some((project.id.clone(), request));
        let root = root.to_owned();
        self.article_warm = Some(Task::start(ctx, "预读项目介绍", move |job| {
            packs::description::prefetch_article(&root, &project, job)
        }));
    }

    /// 只为两站目录预取尚无本地结果的下一页。没有递归预取，离开列表时可直接取消。
    fn next_page(&mut self, ctx: &Context, lib: &Library, total: usize) {
        if self.query.source == Source::Ftb {
            return;
        }
        let mut next = self.query.clone();
        next.offset += next.limit;
        normalize_search(&mut next);
        if next.offset >= total
            || packs::cached_search(&next).is_some()
            || packs::has_home_page(&next)
        {
            return;
        }
        let request = Request::start(ctx, &lib.root, next.clone(), None);
        self.ahead = Some((next, request));
    }

    /// 分页只暂存当前显示的一页，不复制整本目录。缓存命中时直接接收新页，网络请求才需要回退。
    fn turn_page(&mut self, ctx: &Context, lib: &Library, offset: usize) {
        let content = if self.project.is_some() {
            self.versions.take().map(Results::Versions)
        } else {
            self.projects.take().map(Results::Projects)
        };
        let previous = content.map(|content| PreviousPage {
            offset: self.query.offset,
            cursor: self.cursor,
            content,
        });
        self.query.offset = offset;
        self.fetch(ctx, lib);
        if let Some(request) = &mut self.pending {
            request.previous = previous;
        }
    }

    fn restore_page(&mut self, previous: PreviousPage) {
        // 回退列表、页码和键盘光标必须同时发生，不能在旧内容上显示新页码。
        self.query.offset = previous.offset;
        self.cursor = previous.cursor;
        self.reset = false;
        self.error.clear();
        match previous.content {
            Results::Projects(page) => {
                self.icons.retain_page(&page.items);
                self.projects = Some(page);
            }
            Results::Versions(page) => self.versions = Some(page),
            Results::Linked(_) => unreachable!("项目链接不参与翻页"),
        }
    }

    fn receive(&mut self, ctx: &Context, lib: &Library, result: Result<Results>) {
        // 离线或返回空页时保留可用列表，不能因为后台刷新失败让已显示的内容消失。
        if std::mem::take(&mut self.updating) {
            match &result {
                Err(error) => {
                    eprintln!("更新目录失败，保留本地列表，{error:#}");
                    return;
                }
                Ok(Results::Projects(page)) if page.items.is_empty() => return,
                _ => {}
            }
        }
        // 刷新期间作者可能撤下了版本。原页码已不存在时回到最后一页，避免空白且无法返回。
        let total = match &result {
            Ok(Results::Linked(_)) => None,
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
            Ok(Results::Linked(resolved)) => self.open_link(ctx, lib, *resolved),
            Ok(Results::Projects(list)) => {
                // 更新排序后按项目编号找回键盘光标，避免回车选中原序号下的其他项目。
                self.cursor = self.cursor.and_then(|i| {
                    let old = self.projects.as_ref()?.items.get(i)?;
                    list.items.iter().position(|item| item.id == old.id)
                });
                self.next_page(ctx, lib, list.total);
                self.icons.retain_page(&list.items);
                self.projects = Some(list);
            }
            Ok(Results::Versions(list)) => {
                // 仅当整个项目确实没有兼容版本时提示；用户主动筛选无命中仍沿用正常的空列表。
                if self.link_origin.is_some() && self.version_filter.trim().is_empty() && list.total == 0 {
                    self.error = "该项目没有符合当前游戏版本和加载器条件的客户端发布。".into();
                }
                self.versions = Some(list);
            }
            Err(e) => {
                eprintln!("项目目录，{e:#}");
                // 链接解析与请求均有面向用户的上下文，保留具体原因，避免把类型错误误报为断网。
                if self.link_request() {
                    self.error = e.to_string();
                    return;
                }
                self.error = if self.project.is_some() {
                    "暂时无法核对版本，请联网后刷新。"
                } else {
                    "暂时无法获取列表，请检查网络后刷新。"
                }
                .into();
            }
        }
    }

    fn poll(&mut self, ctx: &Context, lib: &Library) {
        // 正文落入共享缓存后释放工作句柄，失败时由实际打开详情的请求重试。
        if let Some(Err(error)) = Task::take(&mut self.article_warm) {
            eprintln!("预读项目介绍失败，{error:#}");
        }
        // 按下与释放期间保持行位置，避免在同一次点击中途替换项目。
        // 链接成功会直接改变布局。若本帧正在改词或重新粘贴，先让搜索框撤销旧任务，
        // 也不能把原本点在列表上的释放事件传给刚出现的下载行。
        let linking = self.pending.is_some() && self.link_request();
        let interacting = self.pending.is_some()
            && (self.updating || self.versions.is_some() || linking)
            && ctx.input(|i| {
                i.pointer.any_down() || i.pointer.any_released()
                    || (linking && i.events.iter().any(|e| matches!(
                        e, Event::Paste(_) | Event::Text(_) | Event::Ime(_)
                            | Event::Key { pressed: true, .. }
                    )))
            });
        if interacting {
            ctx.request_repaint_after(Duration::from_millis(60));
        } else if let Some(request) = &mut self.pending {
            // 先读取终态再取中间通知。即使版本命中缓存且同帧返回，也先应用官方项目身份。
            let result = Task::take(&mut request.task);
            // 快照只进入展示层，绝不触发预取或进入已核验的版本缓存。
            // 先应用快照再处理同帧到达的在线结果，离线时保留可浏览内容。
            if let Ok(snapshot) = request.snapshot.try_recv() {
                match snapshot {
                    Results::Linked(_) => unreachable!("链接查询不会发送离线快照"),
                    Results::Projects(page) => {
                        self.icons.retain_page(&page.items);
                        self.projects = Some(page);
                        // 已有该页可用的本地目录，后续联网失败只保留当前快照，不退回更早的一页。
                        request.previous = None;
                        self.updating = true;
                    }
                    Results::Versions(page) => self.versions = Some(page),
                }
            }
            if let Some(item) = request.confirmed.as_ref().and_then(|rx| rx.try_recv().ok()) {
                request.confirmed = None;
                self.confirmed.insert(item.id.clone(), item.clone());
                self.project = Some(item);
            }
            if let Some(result) = result {
                let previous = request.previous.take();
                self.pending = None;
                if let (Err(error), Some(previous)) = (&result, previous) {
                    eprintln!("翻页失败，保留上一页：{error:#}");
                    self.restore_page(previous);
                    self.page_failed = true;
                } else {
                    self.receive(ctx, lib, result);
                }
            }
        }
        self.icons.poll(ctx);
    }

    /// 虚拟列表滚动到哪一段才下载那一段的图标，进入详情时只补齐当前项目的图标。
    fn load_icons(&mut self, ctx: &Context, root: &Path, visible: std::ops::Range<usize>) {
        let items = if let Some(project) = &self.project {
            std::slice::from_ref(project)
        } else if let Some(page) = &self.projects {
            &page.items[visible]
        } else {
            return;
        };
        self.icons.load(ctx, items, root);
    }

    fn back(&mut self) {
        self.stop_prefetch();
        self.pending = None;
        self.delayed = None;
        self.error.clear();
        self.project = None;
        self.versions_folded = false;
        self.reader.clear();
        self.versions = None;
        self.cursor = self.project_cursor.take();
        self.query.offset = self.search_offset;
        // 原查询不包含粘贴的地址，避免按返回键后再次自动打开同一链接。
        if let Some(original) = self.link_origin.take() {
            self.query = original;
        }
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
            .map_or(tr("排序"), |(_, s)| tr(s));
        let pick = btn(ui, area, "down", label, tr("排序方式"), Tone::Plain);
        let mut changed = false;
        Popup::menu(&pick).show(|ui| {
            for &(value, name) in sorts {
                if ui
                    .add(Button::selectable(self.query.sort == value, tr(name)))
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

    /// 折叠时也能计算展开边界，保留用户拖动后的版本栏宽度。
    fn expanded_divider(&self, area: Rect) -> f32 {
        let max = (area.width() - 410.).max(270.);
        let width = self.version_width.unwrap_or_else(|| (area.width() * 0.34).clamp(282., 440.));
        area.right() - 16. - width.clamp(270., max).round()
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
        let position = |width: f32| area.right() - 16. - width.clamp(270., max).round();
        let x = self.expanded_divider(area);
        let track = rect(x - 6., area.top() + 48., 12., area.height() - 62.);
        let drag = ui
            .interact(track, ui.id().with("pack-split"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::ResizeHorizontal)
            .on_hover_text(tr("拖动调整版本栏宽度，双击恢复自动布局"));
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
            CORNER_RADIUS,
            if active { MINT } else { OUTLINE },
        );
        x
    }

    /// 当前页只有一个关键词输入框。分别返回有效文字变化与主动回车，输入法预编辑不触发任一操作。
    fn keyword(&mut self, ui: &mut Ui, area: Rect, key: &str, hint: &str) -> (bool, bool) {
        // 只有在线项目搜索框接受资源链接，收藏搜索和详情中的版本筛选仍按原语义处理。
        let online = self.project.is_none() && self.online_query.is_none();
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
        if online {
            // 用原搜索图标的悬浮说明提示粘贴操作，小窗口无需额外按钮或更长的占位文字。
            let icon = rect(area.left(), area.top(), 32., area.height());
            ui.interact(icon, ui.id().with((key, "link-tip")), Sense::hover())
                .on_hover_text("可粘贴 Modrinth 或 CurseForge 项目、版本或文件链接");
            // 只读取实际改变此控件的粘贴事件。覆盖原关键词，避免拼接后误把地址交给普通搜索。
            if edit.changed() && edit.has_focus()
                && let Some(address) = ui.input(|input| input.events.iter().find_map(|event| {
                    if let Event::Paste(text) = event
                        && packs::Query::looks_like_link(text)
                    {
                        return Some(text.trim().to_owned());
                    }
                    None
                }))
            {
                *value = address;
            }
        }
        // 回车立即使用当前筛选并取消防抖，不能同时激活上一次的查询结果。
        let submit = edit.lost_focus()
            && edit
                .ctx
                .input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        (edit.changed(), submit)
    }

    /// 列表和详情使用同一个星标入口。项目行的勾选、收藏和打开详情拥有独立点击区。
    fn favorite_button(ui: &mut Ui, app: &mut Launcher, bounds: Rect, item: &packs::Project, enabled: bool) {
        let saved = app.favorites.contains(item);
        let (icon, tip) = if saved {
            ("favorited", tr("取消收藏"))
        } else {
            ("favorite", tr("收藏到本机"))
        };
        let mut controls = ui.new_child(UiBuilder::new().max_rect(bounds).id_salt(("favorite", &item.id)));
        if !enabled || !app.favorites.ready() {
            controls.disable();
        }
        let star=btn(&controls, bounds, icon, "", &format!("{tip} · 右键分组"), if saved { Tone::Active } else { Tone::Tab });
        // 星标左键延续原有操作，右键直接管理分组，不在每行增加常驻按钮。
        star.context_menu(|ui|{
            ui.set_width(230.);
            ui.strong(if item.kind==Kind::Mod{"收藏分组与预设"}else{"收藏分组"});
            let key=star.id.with("new-group");
            let mut name=ui.data_mut(|d|d.get_temp::<String>(key).unwrap_or_default());
            ui.horizontal(|ui|{
                let edit=ui.add(TextEdit::singleline(&mut name).desired_width(178.).char_limit(48).hint_text("新分组名称"));
                if (crate::design::icon(ui,"add","加入新分组").clicked() || edit.lost_focus()&&ui.input(|i|i.key_pressed(Key::Enter)))&&!name.trim().is_empty(){
                    app.favorites.assign(&app.ctx,&app.lib.root,item,name.trim().to_owned(),true);
                    name.clear();ui.close();
                }
            });
            ui.data_mut(|d|d.insert_temp(key,name));
            ScrollArea::vertical().max_height(230.).show(ui,|ui|{
                for group in app.favorites.groups(item.kind,None){
                    let mut member=app.favorites.member(item,&group);
                    if ui.add(crate::design::pixel_check(&mut member,&group)).changed(){
                        app.favorites.assign(&app.ctx,&app.lib.root,item,group,member);ui.close();
                    }
                }
            });
        });
        if star.clicked() {
            app.favorites.toggle(&app.ctx, &app.lib.root, item);
        }
    }

    /// 返回只切换目录模式，不改变实例、平台和待安装列表；收藏内不展示无法离线执行的在线筛选。
    fn favorite_toolbar(&mut self, ui: &mut Ui, area: Rect, app: &mut Launcher) -> f32 {
        let (x, y, right) = (area.left(), area.top(), area.right());
        let back = btn(ui, rect(x, y, 36., 36.), "back", "", tr("返回项目列表"), Tone::Tab);
        let english = crate::locale::english();
        // 分组标题本身就是下拉选择器，切换时保持平台和目标实例不变。
        let title=if !self.favorite_group.is_empty(){&self.favorite_group}else if english{"Favorites"}else{"收藏夹"};
        let w=(area.width()*0.31).clamp(90.,186.);
        let switch=btn(ui,rect(x+42.,y,w,36.),"down",title,"切换分组 · 右键项目星标分组",Tone::Active);
        let mut change=None;
        Popup::menu(&switch).show(|ui|{
            ui.set_width(244.);
            if ui.selectable_label(self.favorite_group.is_empty(),"全部收藏").clicked(){change=Some(String::new());ui.close();}
            ScrollArea::vertical().max_height(220.).show(ui,|ui|{
                for name in app.favorites.groups(self.query.kind,Some(self.query.source)){
                    if ui.selectable_label(self.favorite_group==name,&name).clicked(){change=Some(name);ui.close();}
                }
            });
            if !self.favorite_group.is_empty(){
                ui.separator();
                ui.horizontal(|ui|{
                    // 保存过程中不重复提交，也不预先切换到可能已存在的同名分组。
                    if !app.favorites.ready() || self.renamed.is_some() {
                        ui.disable();
                    }
                    let edit=ui.add(TextEdit::singleline(&mut self.group_rename).desired_width(190.).char_limit(48).hint_text("重命名当前分组"));
                    if (crate::design::icon(ui,"check","重命名").clicked()||edit.lost_focus()&&ui.input(|i|i.key_pressed(Key::Enter)))&&!self.group_rename.trim().is_empty(){
                        let name=self.group_rename.trim().to_owned();
                        self.renamed = app.favorites.rename(&app.ctx, &app.lib.root,
                            self.query.kind, self.favorite_group.clone(), name);
                        ui.close();
                    }
                });
            }
        });
        if let Some(name)=change{
            // 用户主动切换分组后，旧操作的回执不得抢回当前选择。
            self.renamed = None;
            self.favorite_group=name;
            self.group_rename.clear();self.query.offset=0;
            self.fetch(&app.ctx,&app.lib);
        }
        let start=x+50.+w;
        let hint = if english { "Search by title, author or ID" } else { "搜索名称、作者或编号" };
        let (edited, submitted) = self.keyword(ui, rect(start, y, right - start - 46., 36.), "favorite-search", hint);
        let refresh = btn(ui, rect(right - 36., y, 36., 36.), "refresh", "", tr("刷新列表"), Tone::Tab);
        if back.clicked() || (accepts_shortcuts(ui) && !ui.ctx().wants_keyboard_input()
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)))
        {
            self.query = self.online_query.take().expect("已保留在线目录条件");
            self.composition = None;
            self.fetch(&app.ctx, &app.lib);
            ui.ctx().request_discard("返回在线资源目录");
        } else if refresh.clicked() {
            app.favorites.reload(&app.ctx, &app.lib.root);
        } else if edited || submitted {
            self.query.offset = 0;
            self.fetch(&app.ctx, &app.lib);
        }
        y + 50.
    }

    fn toolbar(&mut self, ui: &mut Ui, area: Rect, divider: f32, app: &mut Launcher) -> f32 {
        let (x, y, right) = (area.left(), area.top(), area.right());
        let source = self.query.source;
        let cf = source == Source::CurseForge;
        // 添加实例的各个来源都在相同的位置显示标题、搜索和刷新入口。
        let pack_list = self.project.is_none() && self.query.kind == Kind::Pack && !self.embedded;
        let mut refresh = false;
        let mut edited = false;
        let mut next_y = y + 50.;
        if self.project.is_some()
            && (btn(
                ui,
                rect(x, y, 38., 39.),
                "back",
                "",
                tr("返回项目列表"),
                Tone::Plain,
            )
            .clicked()
                || (accepts_shortcuts(ui)
                    && ((cf && ui.input(|i| i.modifiers.command && i.key_pressed(Key::F)))
                        || (!ui.ctx().wants_keyboard_input()
                            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))))))
        {
            let from_link = self.link_origin.is_some();
            self.back();
            if from_link {
                // 平台和类别可能已切换，先重建原目录，再按恢复后的布局绘制工具栏。
                self.fetch(&app.ctx, &app.lib);
                ui.ctx().request_discard("返回链接打开前的目录");
                return next_y;
            }
            // 避免详情的返回按键在同一帧同时命中收藏夹的返回入口。
            if self.online_query.is_some() {
                ui.ctx().request_discard("从项目详情返回收藏夹");
                return next_y;
            }
        }
        if self.project.is_none() && self.online_query.is_some() {
            return self.favorite_toolbar(ui, area, app);
        }
        // 目录页将「官网查看」和刷新并排放置。筛选控件统一按操作区左沿留白，
        // 详情页已有项目主页入口，保留完整的版本栏宽度。
        // 输入地址后腾出官网搜索图标的空间给搜索框，窄窗口中仍能看到更多路径信息。
        let show_site = cf && self.project.is_none() && !self.link_request();
        let actions = right - if show_site { 138. } else { 92. };
        // 列表或版本请求失败时突出当前页面的官网入口，不自动跳转或丢弃筛选。
        let site_tone = if cf && !self.error.is_empty() {
            Tone::Active
        } else {
            Tone::Plain
        };
        if let Some(project) = self.project.as_ref() {
            let right_start = divider + 16.;
            let left_end = divider - 20.;
            // 项目标识紧贴返回入口。作者与下载次数放在同一行，避免重复占用下方正文。
            let art = rect(x + 50., y - 2., 44., 44.);
            if let Some(texture) = self.icons.texture(project) {
                Image::new((texture.id(), art.size()))
                    .corner_radius(CORNER_RADIUS)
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
            // 收窄到无法同时容纳标题时，保留列表星标，避免挤占正文和翻译控件。
            if text_end - start >= 126. {
                Self::favorite_button(ui, app, rect(text_end - 38., y, 38., 39.), project, true);
                text_end -= 47.;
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
            let (homepage_icon, homepage_tip) = self.link_button(project);
            if !project.website.is_empty()
                && btn(
                    ui,
                    rect(left_end - 38., y, 38., 39.),
                    homepage_icon,
                    "",
                    &homepage_tip,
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
                        tr("展开版本列表"),
                    )
                } else {
                    (
                        rect(divider - 15., y, 30., 39.),
                        "fold-versions",
                        tr("收起版本列表，展开介绍"),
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
            // 精确发布复用筛选区的清除图标。短栏只留图标，完整操作含义由悬浮提示提供。
            let pinned = self.link_request();
            let field_width = if pinned {
                42.
            } else if cf {
                0.
            } else {
                (end - right_start - 54.).clamp(0., 245.)
            };
            line(
                ui,
                rect(
                    right_start + 3.,
                    y,
                    (end - right_start - 6. - field_width).max(1.),
                    39.,
                ),
                if pinned { "指定版本" } else { tr("版本") },
                16.,
                true,
                TEXT,
                Align::Min,
            );
            if pinned {
                if btn(
                    ui, rect(end - 36., y, 36., 36.), "close", "",
                    "取消版本限定，显示全部兼容版本", Tone::Plain,
                ).clicked() {
                    // 明确解除指定发布后，刷新和翻页恢复为普通项目版本查询。
                    self.query.term.clear();
                    self.query.offset = 0;
                    refresh = true;
                }
            } else if !cf && field_width >= 80. {
                (edited, refresh) = self.keyword(
                    ui,
                    rect(end - field_width, y, field_width, 39.),
                    "versions",
                    if matches!(self.query.kind, Kind::Resource | Kind::Shader) {
                        tr("筛选版本")
                    } else {
                        tr("筛选版本或加载器")
                    },
                );
            }
        } else if pack_list {
            // 来源栏已有平台名称，查询入口与目录标题共用一行，把首屏高度交给项目插画。
            let title = tr("整合包");
            let title_width = ui.painter()
                .layout_no_wrap(title.into(), face(24., true), TEXT)
                .size().x.ceil();
            line(ui, rect(x, y, title_width, 38.), title, 24., true, TEXT, Align::Min);
            let search_x = x + title_width + 20.;
            (edited, refresh) = self.keyword(
                ui,
                rect(search_x, y + 1., actions - search_x, 36.),
                "catalog-search",
                &format!("{} {} {}", tr("搜索"), source_name(source), title),
            );
            // FTB 只支持关键词查询，不给不支持的筛选项预留空行。
            if source == Source::Ftb {
                next_y = y + 54.;
            } else {
                next_y = y + 100.;
                let filters = rect(x, y + 50., area.width(), 36.);
                if self.filters.show(ui, app, filters, &mut self.query) {
                    self.query.offset = 0;
                    refresh = true;
                }
            }
        } else if self.embedded && self.query.kind != Kind::Mod {
            // 来源和实例已由标题栏标明。搜索、兼容版本和排序共占一行，右边留出操作区。
            let kind = if self.query.kind == Kind::Resource {
                tr("资源包")
            } else {
                tr("光影包")
            };
            // 窄窗口优先留足输入和排序空间，兼容版本仍由实例上下文提供。
            let compact = actions - x < 420.;
            (edited, refresh) = self.keyword(
                ui,
                rect(x, y, actions - x - if compact { 121. } else { 257. }, 36.),
                "media-search",
                &format!("{} {kind}", tr("搜索")),
            );
            if !compact {
                let version = rect(actions - 247., y, 126., 36.);
                let text = format!("Minecraft {}", self.query.mc);
                line(ui, version, &text, 14., false, MUTED, Align::Center);
                ui.interact(version, ui.id().with("media-version"), Sense::hover())
                    .on_hover_text(text);
            }
            if self.sort_menu(ui, rect(actions - 111., y, 111., 36.)) {
                self.query.offset = 0;
                refresh = true;
            }
        } else {
            let kind = if self.query.kind == Kind::Mod {
                tr("模组")
            } else {
                tr("整合包")
            };
            let placeholder = format!("{} {} {kind}", tr("搜索"), source_name(source));
            (edited, refresh) =
                self.keyword(ui, rect(x, y, actions - x, 36.), "project", &placeholder);
        }
        // 目录工具与游戏版本页使用相同的标题基线和无底色图标。
        let refresh_y = if pack_list { y + 1. } else { y };
        let tool = if pack_list { Tone::Tab } else { Tone::Plain };
        if self.project.is_none() {
            let tip = if crate::locale::english() { "Favorites in this catalog" } else { "当前目录的收藏夹" };
            if btn(ui, rect(actions + 10., refresh_y, 36., 36.), "favorite", "", tip, tool).clicked() {
                // 保留当前的游戏兼容范围；收藏内重新选版本，不带入在线关键词、页码或高级筛选。
                self.online_query = Some(self.query.clone());
                self.query.offset = 0;
                self.query.term.clear();
                self.query.filters = Default::default();
                self.composition = None;
                self.filters = Default::default();
                self.fetch(&app.ctx, &app.lib);
                ui.ctx().request_discard("进入资源收藏夹");
                return next_y;
            }
        }
        // 搜索和回车始终留在启动器内，只有主动点击官网图标才打开浏览器。
        if show_site
            // 禁止把地址（包括伪造域名、查询参数和页面片段）当作搜索词发给官网。
            && !packs::Query::looks_like_link(&self.query.term)
            && btn(
                ui,
                rect(right - 82., refresh_y, 36., 36.),
                "link",
                "",
                tr("在官网查看当前筛选结果"),
                if pack_list && self.error.is_empty() {
                    tool
                } else {
                    site_tone
                },
            )
            .clicked()
        {
            // 只使用公开的版本和分类条件，实例名称、私有版本标记和本地路径都不会传给官网。
            let mut query = self.query.clone();
            normalize_search(&mut query);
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
            tr("刷新列表"),
            tool,
        )
        .clicked()
        {
            // 刷新不复用旧的预取任务。
            self.stop_prefetch();
            self.ahead = None;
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
            self.reader.refresh();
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
            self.updating = false;
            self.stop_prefetch();
            self.ahead = None;
            self.error.clear();
            self.query.offset = 0;
            // 粘贴完整地址后直接核对；普通搜索词延续原有防抖，输入法候选仍由页面拦截。
            let delay = if self.link_request() && ui.input(|input| {
                input.events.iter().any(|event| matches!(event, Event::Paste(_)))
            }) {
                0
            } else if self.query.kind == Kind::Pack {
                260
            } else {
                380
            };
            self.delayed = Some(Instant::now() + Duration::from_millis(delay));
        }
        next_y
    }

    pub(crate) fn page(&mut self, app: &mut Launcher, ui: &mut Ui, area: Rect) {
        if let Err(error) = app.favorites.poll(&app.ctx, &app.lib.root) {
            app.warn(error);
        }
        // 共享收藏列表已更新后再切换分组。保存失败时通道没有回执，保留原组及输入草稿。
        if app.favorites.ready() && let Some(receipt) = self.renamed.take()
            && let Ok(group) = receipt.try_recv()
        {
            self.favorite_group = group;
            self.group_rename.clear();
            if self.online_query.is_some() && self.project.is_none() {
                self.query.offset = 0;
                self.projects = None;
            }
        }
        // 加载器可能在此页隐藏时安装完成。目标消失或版本变化后，旧查询和版本行均不可复用。
        if self.query.kind != Kind::Pack {
            let target = app.lib.instance(&self.target);
            let stale = target.map_or_else(
                || self.error.is_empty(),
                |item| {
                    item.version != self.query.mc
                        || (self.query.kind == Kind::Mod
                            && item.loader != self.query.loader
                            // 媒体目录没有手选加载器，临时打开模组后若实例卸载了加载器也要退出详情。
                            && (!item.loader.is_empty() || self.link_origin.as_ref()
                                .is_some_and(|origin| origin.kind != Kind::Mod)))
                },
            );
            if stale {
                self.back();
                self.query.offset = 0;
                self.fetch(&app.ctx, &app.lib);
            }
        }
        self.poll(&app.ctx, &app.lib);
        if std::mem::take(&mut self.page_failed) {
            // 仅用已有的短提示说明回退原因，保留原页的浏览、上一页和重试操作。
            let duration = Duration::from_secs(3);
            let message = if crate::locale::english() {
                "Could not load the requested page. Kept the previous page."
            } else {
                "翻页失败，已保留原页。"
            };
            app.notice = Some((message.into(), Instant::now() + duration));
            app.ctx.request_repaint_after(duration);
        }
        // 进入项目、返回目录或收展版本栏时整体过渡，异步补全封面和介绍不改变页面身份。
        let project_id = self.project.as_ref().map(|p| &p.id);
        liquid::page(ui, "browser-project", (project_id, self.versions_folded, self.online_query.is_some()));
        // 主窗口中的四个添加来源共用外框。嵌入的资源和模组窗口继续由调用方安排外边距。
        let pack = !self.embedded && self.query.kind == Kind::Pack;
        let pack_list = pack && self.project.is_none();
        let area = if self.embedded {
            area
        } else if pack {
            let panel = create::workspace(area, !pack_list);
            // 项目目录和本地版本清单都贴合画布；进入详情时再托起阅读区。
            if !pack_list {
                ui.painter().rect_filled(panel, CORNER_RADIUS, SURFACE);
            }
            let inner = panel.shrink2(create::INSET);
            if self.versions_folded {
                inner.shrink2(vec2(((inner.width() - 980.) * 0.5).max(0.), 0.))
            } else {
                inner
            }
        } else {
            Rect::from_min_max(area.min + vec2(22., 114.), area.max - vec2(22., 0.))
        };
        // 右栏只改变绘制和点击的可见边界，拖动分隔线时仍直接取实际宽度。
        let folded = self.versions_folded;
        let opening = if self.pack_detail() {
            liquid::ease(ui.ctx(), ui.id().with("pack-version-rail"), !folded)
        } else {
            1.
        };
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
        let favorites = self.online_query.is_some() && !version;
        // 只构造当前页所需的展示对象。详情返回、跨窗口取消收藏和本地翻页均从共享集合更新。
        if favorites && self.error.is_empty()
            && (self.projects.is_none() || self.favorite_revision != app.favorites.revision)
        {
            self.cursor = None;
            self.stop_prefetch();
            self.favorite_revision = app.favorites.revision;
            if !self.favorite_group.is_empty() && app.favorites.ready()
                && !app.favorites.groups(self.query.kind,Some(self.query.source)).contains(&self.favorite_group) {
                self.favorite_group.clear();
            }
            let page = app.favorites.page(&mut self.query,&self.favorite_group);
            self.icons.retain_page(&page.items);
            self.projects = Some(page);
        }
        // 两个来源共享勾选。模组需要明确加载器，资源包和光影包只按目标游戏版本匹配。
        let key = (self.target.clone(), self.query.kind);
        let multi = app.lib.instance(&self.target).is_some_and(|item| {
            item.version == self.query.mc
                && match self.query.kind {
                    Kind::Pack => false,
                    Kind::Mod => {
                        !self.query.loader.is_empty()
                            && (item.loader.is_empty() || item.loader == self.query.loader)
                    }
                    Kind::Resource | Kind::Shader => self.query.loader.is_empty(),
                }
        });
        let cart = if multi {
            let item = app.lib.instance(&self.target).expect("已核对目标实例");
            let selection = app.carts.entry(key.clone()).or_default();
            selection.bind(item, &self.query.loader);
            if !version && accepts_shortcuts(ui) && !ui.ctx().wants_keyboard_input() {
                if !selection.items.is_empty()
                    && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
                {
                    selection.clear();
                }
                if let Some(projects) = &self.projects
                    && (self.pending.is_none() || self.updating)
                    && self.delayed.is_none()
                    && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::A))
                {
                    selection.add_page(&projects.items);
                }
            }
            !selection.items.is_empty()
        } else {
            false
        };
        let left = area.left();
        let right = area.right();
        // 本地页已经可以使用，只有尚无匹配内容时才阻挡列表操作。
        let pending = (self.pending.is_some() && !self.updating) || self.delayed.is_some();
        if self.versions_folded
            && let Some(project) = &self.project
        {
            // 收起后释放版本列表的键盘和滚动热区，正文滚动条与标题最右侧的图标对齐。
            let reading = rect(left, top + 2., area.width(), area.bottom() - top - 16.);
            // 右栏已停止接收操作，原先被版本列表占据的范围从左向右展开。
            let old_clip = ui.clip_rect();
            let edge = area.right() - (area.right() - self.expanded_divider(area)) * opening;
            ui.shrink_clip_rect(old_clip.with_max_x(edge));
            self.reader.show(ui, app, reading, project, pending);
            ui.set_clip_rect(old_clip);
            self.load_icons(ui.ctx(), &app.lib.root, 0..0);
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
        let footer = if total > 0 || pending || cart {
            48.
        } else {
            12.
        };
        if !pack_list {
            ui.painter()
                .hline(x..=right, top - 5., Stroke::new(1.0_f32, DIVIDER));
        }
        let mut list = rect(x, top, right - x, area.bottom() - top - footer);
        // 初始视口按整行分配高度，避免只露出下一行的文字边缘或半个下载图标。
        // 矮窗口仍可完整展示多行，宽高充裕时放大整合包封面，来源浏览以项目为视觉主体。
        let spacious = pack_list && list.height() >= 336.;
        let preferred = if version { 54. } else if spacious { 82. } else { 64. };
        let minimum = if version { 50. } else if spacious { 74. } else { 58. };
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
                area.bottom() - top - if cart { 52. } else { 16. },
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
            favorites,
        )));
        // 展开时从右侧露出列表，正文和筛选栏的尺寸在整段过渡中不变。
        let visible = list.with_min_x(list.right() - list.width() * opening);
        nested.set_clip_rect(visible.intersect(ui.clip_rect()));
        // 等新页数据到达再让列表淡入。搜索输入、加载提示和滚动位置不参与页码判断。
        if !pending {
            liquid::page(&mut nested, "browser-pagination", self.query.offset);
        }
        nested.spacing_mut().item_spacing.y = 0.;
        let mut selected = None;
        let mut hovered = None;
        let mut visible = 0..0;
        // 离线时仍能滚动查看版本快照。禁用鼠标、回车和勾选下载，底栏保留联网提示。
        let preview = version
            && self
                .versions
                .as_ref()
                .and_then(|p| p.items.first())
                .is_some_and(packs::Release::display_only);
        let pending = pending || preview;
        if preview {
            let status = if self.error.is_empty() {
                tr("正在核对版本…")
            } else {
                &self.error
            };
            line(
                ui,
                rect(list.left(), area.bottom() - 41., list.width(), 32.),
                status,
                13.,
                false,
                MUTED,
                Align::Center,
            );
        }
        if (!preview && !self.error.is_empty()) || len == 0 {
            let message = if !self.error.is_empty() {
                &self.error
            } else if pending {
                tr("正在获取目录…")
            } else if favorites && self.query.term.trim().is_empty() {
                if crate::locale::english() {
                    "No favorites here yet. Select the star next to a project to save it."
                } else {
                    "当前目录暂无收藏，点击项目旁的星标即可收藏。"
                }
            } else {
                tr("没有匹配的结果")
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
                    // 勾选框和正文分别命中，勾选时不会打开项目或启动单文件安装。
                    let (_, area) = ui.allocate_space(vec2(ui.available_width(), height));
                    let inset = if multi { 36. } else { 0. };
                    // 版本行整行可下载。项目行右侧独立留给星标，不会同时打开详情。
                    let action = if version { 0. } else { 48. };
                    let body = Rect::from_min_max(area.min + vec2(inset, 0.), area.max - vec2(action, 0.));
                    let r = ui.interact(body, ui.id().with(("catalog-row", index)), Sense::click());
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
                    let mut checked = false;
                    let mut check_hover = false;
                    if multi {
                        let selection = app.carts.get_mut(&key).expect("已绑定待安装列表");
                        let (project, release) = if let Some(project) = &self.project {
                            (
                                project,
                                Some(&self.versions.as_ref().expect("版本列表").items[index]),
                            )
                        } else {
                            (
                                &self.projects.as_ref().expect("项目列表").items[index],
                                None,
                            )
                        };
                        let pick = hit(
                            ui,
                            rect(area.left(), area.top(), 33., area.height()),
                            (
                                "pick-project",
                                project.kind,
                                &project.id,
                                release.map(|v| &v.id),
                            ),
                            if version {
                                tr("指定此版本加入待安装列表")
                            } else {
                                tr("选择最新兼容正式版 · Shift 连选 · Ctrl+A 全选本页")
                            },
                        );
                        check_hover = pick.hovered() || pick.has_focus();
                        if !pending
                            && (pick.clicked()
                                || (r.clicked()
                                    && ui.input(|i| i.modifiers.command || i.modifiers.shift)))
                        {
                            if let Some(release) = release {
                                selection.toggle(project, Some(release));
                            } else {
                                selection.select(
                                    &self.projects.as_ref().expect("项目列表").items,
                                    index,
                                    ui.input(|i| i.modifiers.shift),
                                );
                            }
                            ui.ctx().request_repaint();
                        }
                        checked = selection.is_selected(project, release);
                        pick.widget_info(|| {
                            WidgetInfo::selected(
                                WidgetType::Checkbox,
                                !pending,
                                checked,
                                release.map_or(project.name.as_str(), |v| v.name.as_str()),
                            )
                        });
                    }
                    let active =
                        (r.hovered() || r.has_focus() || self.cursor == Some(index)) && !pending;
                    // 同一个键盘焦点和选择动画覆盖整行，勾选区域保留单独的命中范围。
                    create::list_row(
                        ui,
                        r.id,
                        area,
                        if pack { self.cursor == Some(index) && !pending } else { checked },
                        active || check_hover,
                        r.has_focus(),
                    );
                    if (!pack || pack_list) && !(active || checked || check_hover) {
                        ui.painter().hline(
                            area.left() + 12. ..=area.right() - 12.,
                            area.bottom(),
                            Stroke::new(1.0_f32, DIVIDER),
                        );
                    }
                    if multi {
                        installed::checkbox(
                            ui,
                            r.id,
                            area.left_center() + vec2(16.5, 0.),
                            checked,
                            false,
                            check_hover,
                        );
                    }
                    let x = area.left() + inset + if version { 10. } else if spacious { 80. } else { 64. };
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
                        // 图标、标题和描述使用一致的左侧基线，图标不越过行间留白。
                        let side = if spacious { 54. } else { 41. };
                        let art = centered(area.left_center() + vec2(10. + side * 0.5 + inset, 0.), side);
                        if let Some(texture) = self.icons.texture(project) {
                            Image::new((texture.id(), art.size()))
                                .corner_radius(CORNER_RADIUS)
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
                        // 窄目录优先显示作者，避免只露出一半下载量。足够宽时保留完整计数。
                        let caption = if pack
                            && ui
                                .painter()
                                .layout_no_wrap(caption.clone(), face(13., false), MUTED)
                                .size()
                                .x
                                > width * 0.36
                        {
                            project.author.clone()
                        } else {
                            caption
                        };
                        let hint = format!("{}\n{}", project.name, project.description);
                        (
                            if project.kind==Kind::Mod {packs::managed::labels::display(&project.name)}else{project.name.clone()},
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
                        if version { 15. } else if spacious { 19. } else { 16. },
                        true,
                        if pack_list && active { MINT } else { TEXT },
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
                    if !version && !pending && r.hovered() {
                        hovered = Some(index);
                    }
                    if version {
                        let key = if preview { "clock" } else { "download" };
                        let heat = liquid::ease(ui.ctx(), r.id.with("catalog-action"), active);
                        let color = if preview || (pack && !active) {
                            MUTED
                        } else if !pack && active {
                            AMBER
                        } else {
                            MINT
                        };
                        glyph(
                            ui,
                            key,
                            centered(area.right_center() - vec2(25. - 3. * heat, 0.), 20.),
                            color,
                        );
                    } else {
                        let item = &self.projects.as_ref().expect("项目列表").items[index];
                        Self::favorite_button(ui, app, centered(area.right_center() - vec2(25., 0.), 36.), item, !pending);
                    }
                    if pending {
                        continue;
                    }
                    if r.clicked()
                        && !(multi && ui.input(|i| i.modifiers.command || i.modifiers.shift))
                    {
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
                            if ui.add(Button::new(tr("查看版本详情"))).clicked() {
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
            if pack {
                ui.painter()
                    .hline(footer.x_range(), footer.top(), Stroke::new(1_f32, DIVIDER));
            } else {
                ui.painter().rect_filled(footer, CORNER_RADIUS, SURFACE);
            }
            let index = self.query.offset / self.query.limit;
            let last = total.div_ceil(self.query.limit);
            let count = if crate::locale::english() {
                format!("Total: {total}")
            } else {
                format!("共 {total} {}", if version { "个版本" } else { "项" })
            };
            if !cart || version {
                line(
                    ui,
                    rect(footer.left() + 12., y, footer.width() - 195., 32.),
                    &count,
                    13.,
                    false,
                    MUTED,
                    Align::Min,
                );
            }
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
                        tr("上一页 · Page Up"),
                        -1,
                        Key::PageUp,
                    ),
                    (
                        index + 1 < last,
                        center + 48.,
                        "forward",
                        tr("下一页 · Page Down"),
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
                        let offset = index.saturating_add_signed(step) * self.query.limit;
                        self.turn_page(&app.ctx, &app.lib, offset);
                        return;
                    }
                }
            }
        }
        // 固定使用页脚左侧，搜索无结果或正在翻页时也可以安装之前选中的项目。
        if cart {
            let available = if version {
                divider - left - 8.
            } else {
                area.width() - 176.
            };
            app.install_cart_bar(
                &key,
                ui,
                rect(left, area.bottom() - 45., available.min(280.), 40.),
            );
        }
        let Some(index) = selected else {
            if !version && !pending {
                self.prefetch(ui.ctx(), &app.lib.root, hovered);
            }
            // 页码和点击处理完才调度当前视口，避免离开列表前又启动一组无用请求。
            // 详情标题的图标不依赖版本结果，可与正文和版本同时加载。
            if version || !pending {
                self.load_icons(ui.ctx(), &app.lib.root, visible);
            }
            return;
        };
        app.leave_transfer();
        if let Some(project) = self.project.clone() {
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
            app.prepare_pack(project, release, target, self.query.loader.clone());
        } else if let Some(project) = self.projects.as_ref().and_then(|p| p.items.get(index)) {
            // 只保留本次点击所指向的预取，跨项目不会复用正文或版本。
            if self
                .detail
                .as_ref()
                .is_some_and(|(id, _)| *id != project.id)
            {
                self.detail = None;
                self.article_warm = None;
            }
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
            .set_title(tr("选择 .zip、.mrpack、instance.cfg 或 mmc-pack.json"))
            .add_filter(tr("整合包与实例配置"), &["zip", "mrpack", "cfg", "json"])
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
            // 详情和列表使用不同的正文宽度上限，切换当帧重新排版并保留列表滚动位置。
            ui.ctx().request_discard("切换整合包详情布局");
        }
        self.sources.insert(source, browser);
    }
}
