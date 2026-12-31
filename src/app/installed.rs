//! 实例内的模组管理。浏览仅依赖本地目录，用户主动检查更新时才向平台请求版本信息。
use super::*;
use super::{
    browser::bytes_text,
    tasks::{Batch, ModChange},
};
use crate::locale::tr;
mod profiles;
mod organization;
mod share;
mod versions;
mod environment;
use packs::managed::labels;
mod timeline;
use packs::{managed::Item, updates::Available};

#[derive(Default)]
pub(crate) struct List {
    // 导入跟随当前实例的本地列表，不跨工作区发布后台选择的文件。
    import: crate::settings::ModImport,
    items: Vec<Item>,
    // 列表与命令面板共享索引规则，翻页和筛选时不再读取 JAR。
    organization: organization::Organization,
    // 设置可能在主模组页隐藏时改变，回来后只重新计算受影响的检查结果。
    hide_conflicts: bool,
    channel: packs::preferences::Channel,
    // 按内容摘要缓存可见行的纹理。启停改名时复用，同名文件被替换时自动换图。
    icons: HashMap<String, TextureHandle>,
    scan: Option<Task<Vec<Item>>>,
    error: String,
    filter: String,
    scope: environment::Filter,
    share: Option<share::Panel>,
    ignore_revision: u64,
    tab: usize,
    // 默认保留扫描器的名称顺序。按体积排序时只调整显示索引，不改动磁盘文件。
    by_size: bool,
    reset: bool,
    // 用真实文件名区分内容相同的两份文件，锚点始终随筛选结果校正。
    selection: Selection,
    // 更新检查按本地摘要归属。不同实例及不同文件内容的结果绝不混用。
    checks: HashMap<String, Result<bool, String>>,
    batch: Option<Task<()>>,
    results: Option<Receiver<(String, Result<bool, String>)>>,
    dialog: Option<Dialog>,
    timeline: Option<timeline::Panel>,
    profiles: Option<profiles::Panel>,
    pub(super) request_profiles: bool,
}

struct Dialog {
    target: Instance,
    item: Item,
    action: Action,
}

enum Action {
    Relations,
    Embedded,
    Delete,
    DeleteMany(Vec<Item>),
    Checking(Option<Task<Available>>),
    Versions(Result<Box<Available>>, versions::Picker),
}

enum Click {
    Relations,
    Embedded,
    Lock,
    Select,
    Toggle,
    Update,
    Delete,
}

#[derive(Default)]
struct Selection {
    files: HashSet<String>,
    anchor: Option<String>,
}

// 未选、部分选中和全部选中使用统一尺寸。点击区域由外层行提供，方便点选文字。
pub(crate) fn checkbox(ui: &Ui, id: Id, center: Pos2, checked: bool, partial: bool, hover: bool) {
    // 选框随文件标识移动。部分选中与全选的切换只替换符号，不触发整行重排。
    let fill = liquid::ease(ui.ctx(), id.with("check-fill"), checked);
    let heat = liquid::ease(ui.ctx(), id.with("check-hover"), hover);
    let area = centered(center, 18. - 6. * fill * (1. - fill));
    let edge = liquid::mix(MUTED, MINT, heat.max(fill));
    // 选中和半选都使用镂空的方格标记，避免小图标被第二层圆形背景吞掉。
    let key = if partial { "box-partial" } else if checked { "box-full" } else { "box-empty" };
    glyph(ui, key, area, edge);
}

impl Selection {
    // Shift 沿当前可见顺序扩选。再次点选同一行可单独取消，不影响其他已选项。
    fn click(&mut self, found: &[&Item], file: String, shift: bool) {
        if shift
            && let Some(start) = found
                .iter()
                .position(|item| self.anchor.as_ref() == Some(&item.file))
            && let Some(end) = found.iter().position(|item| item.file == file)
        {
            self.files.extend(
                found[start.min(end)..=start.max(end)]
                    .iter()
                    .map(|i| i.file.clone()),
            );
            return;
        }
        if !self.files.remove(&file) {
            self.files.insert(file.clone());
        }
        self.anchor = Some(file);
    }

    fn toolbar(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        found: &[&Item],
        can_update: bool,
        by_size: &mut bool,
        share: &mut Option<share::Panel>,
    ) -> Option<Batch> {
        // 搜索或切换分类后移除隐藏项，批量删除绝不能误伤当前列表外的文件。
        // 未勾选时不构造按文件名的临时集合，减少大型整合包滚动时的开销。
        if !self.files.is_empty() || self.anchor.is_some() {
            let visible: HashSet<_> = found.iter().map(|item| &item.file).collect();
            self.files.retain(|file| visible.contains(file));
            if self
                .anchor
                .as_ref()
                .is_some_and(|file| !visible.contains(file))
            {
                self.anchor = None;
            }
        }
        let keys = ui.is_enabled() && accepts_shortcuts(ui) && !ui.ctx().wants_keyboard_input();
        let select_all = keys && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::A));
        let x = area.left();
        let y = area.top();
        let select_width = if self.files.is_empty() {
            (area.width() - 310.).clamp(44., 130.)
        } else {
            // 窄窗缩短计数区，为右边的预设和取消预留独立热区。
            (area.width() - 282.).clamp(44., 152.)
        };
        let control = hit(
            ui,
            rect(x, y, select_width, 36.),
            "select-visible",
            tr("全选当前结果 (Ctrl+A) · 清空选择 (Esc)"),
        );
        if select_all || (control.clicked() && self.files.len() < found.len()) {
            self.files = found.iter().map(|i| i.file.clone()).collect();
            self.anchor = None;
        } else if control.clicked()
            || (keys
                && !self.files.is_empty()
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)))
        {
            *self = Self::default();
        }
        let count = self.files.len();
        let all = count > 0 && count == found.len();
        let label = if count == 0 {
            tr("全选").to_owned()
        } else {
            // 窄窗优先保留选中数和总数，完整含义仍由复选框和悬浮提示提供。
            let counts = format!("{count} / {}", found.len());
            let selected = format!("{} {counts}", tr("已选"));
            if ui.painter().layout_no_wrap(selected.clone(), face(14., false), TEXT).size().x <= select_width - 42. {
                selected
            } else {
                counts
            }
        };
        checkbox(
            ui,
            control.id,
            pos2(x + 21., y + 18.),
            count > 0,
            count > 0 && !all,
            control.hovered(),
        );
        line(
            ui,
            rect(x + 42., y, select_width - 42., 36.),
            &label,
            14.,
            false,
            if count > 0 { MINT } else { MUTED },
            Align::Min,
        );
        control.widget_info(|| {
            WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), all, &label)
        });
        // 分享清单始终紧邻选区，勾选后只分享所选项，未勾选时分享当前可见结果。
        if !found.is_empty() && btn(ui, rect(x + select_width + 2., y + 2., 32., 32.), "share", "",
            if count == 0 { tr("分享筛选结果中的模组清单") } else { tr("分享所选模组清单") }, Tone::Tab).clicked() {
            let rows = found.iter().copied().filter(|item| count == 0 || self.files.contains(&item.file)).cloned().collect();
            *share = Some(share::Panel::new(rows));
        }
        // 混合选择时两个方向都可用，只处理需要变更的文件。
        if count > 0 {
            let start = x + select_width + 40.;
            let step = ((area.right() - start - 124.) / 2.).clamp(36., 80.);
            for (index, enabled, label) in [(0., true, tr("启用")), (1., false, tr("禁用"))] {
                let button = rect(start + index * step, y, step - 5., 36.);
                let mut child = ui.new_child(UiBuilder::new().max_rect(button));
                if !found
                    .iter()
                    .any(|i| self.files.contains(&i.file) && i.enabled != enabled)
                {
                    child.disable();
                }
                if btn(&child, button, "", label, "", Tone::Plain).clicked() {
                    return Some(Batch::Enable(enabled));
                }
            }
            if btn(
                ui,
                rect(start + step * 2., y, 38., 36.),
                "trash",
                "",
                tr("删除所选模组"),
                Tone::Plain,
            )
            .clicked()
            {
                return Some(Batch::Recycle);
            }
        }
        // 多选时只显示当前选项的操作，避免把「全部更新」误解成「更新所选」。
        if count > 0 {
            if btn(
                ui,
                rect(area.right() - 36., y + 2., 34., 32.),
                "close",
                "",
                tr("取消选择 · Esc"),
                Tone::Tab,
            )
            .clicked()
            {
                *self = Self::default();
            }
            return None;
        }
        // 表头与下方版本、体积列对齐。点击大小即可在体积降序与默认名称顺序间切换。
        let right = area.right();
        // 小窗口将版本合并到模组名称下方，留出足够空间区分名称相近的模组。
        if area.width() >= 740. {
            line(
                ui,
                rect(right - 476., y, 104., 36.),
                tr("版本"),
                13.,
                false,
                MUTED,
                Align::Min,
            );
        }
        // 窄窗把文件大小合并到副标题，排序仍可从表头访问，不能与全选区域重叠。
        // 极窄的嵌入窗口在方案按钮左边收紧排序区，两个点击热区始终保持间距。
        let sort_end = if area.width() < 520. { right - 166. } else { right - 256. };
        let sort_left = (right - 356.).max(x + select_width + 38.).max(sort_end - 104.);
        let size = rect(sort_left, y, (sort_end-sort_left).max(1.), 36.);
        let sort = hit(
            ui,
            size,
            "order-size",
            if *by_size {
                tr("恢复名称排序")
            } else {
                tr("按文件大小降序")
            },
        );
        let tint = if *by_size || sort.hovered() {
            MINT
        } else {
            MUTED
        };
        line(ui, size, tr("文件大小"), 13., false, tint, Align::Max);
        if *by_size || sort.hovered() {
            glyph(
                ui,
                "down",
                centered(size.left_center() + vec2(29., 0.), 14.),
                tint,
            );
        }
        if sort.clicked() {
            *by_size = !*by_size;
        }
        // 更新全部模组只在未多选时显示，与当前搜索和筛选范围无关。
        let update = rect(area.right() - 114., y + 2., 108., 32.);
        let mut child = ui.new_child(UiBuilder::new().max_rect(update));
        if !can_update {
            child.disable();
        }
        btn(
            &child,
            update,
            "update",
            if crate::locale::english() { "Preview" } else { "更新预览" },
            tr("更新整个实例的兼容模组，跳过版本锁并保留启用状态"),
            Tone::Active,
        )
        .clicked()
        .then_some(Batch::UpdateAll)
    }
}

impl List {
    /// 命令面板传入磁盘上的完整文件名，保留禁用后缀，清空分类后回到首行。
    pub(super) fn focus_file(&mut self, file: String) {
        self.scope = Default::default();
        self.filter = file;
        self.reset = true;
        self.tab = 0;
    }

    pub(super) fn leave(&mut self) {
        // 离页取消只读操作，已开始的写入由 Launcher 持有直至提交或回退。
        self.selection = Selection::default();
        self.organization.cancel_layers();
        self.scan = None;
        self.batch = None;
        self.results = None;
        self.dialog = None;
        self.timeline = None;
        self.profiles = None;
        self.share = None;
    }

    pub(crate) fn reload(&mut self, ctx: &Context, root: &Path, instance: &Instance) {
        self.start_scan(ctx, root, instance, Vec::new());
    }

    pub(crate) fn after_change(&mut self, ctx: &Context, root: &Path, instance: &Instance) {
        // 一次启停只影响少量文件。保留旧列表供浏览，只重新解析确实发生变化的文件。
        self.start_scan(ctx, root, instance, self.items.clone());
    }

    fn start_scan(&mut self, ctx: &Context, root: &Path, instance: &Instance, previous: Vec<Item>) {
        self.leave();
        self.error.clear();
        let root = root.to_owned();
        let target = instance.target();
        let detect_conflicts = !self.hide_conflicts;
        self.scan = Some(Task::start(ctx, tr("读取模组"), move |job| {
            packs::managed::rescan(&root, &target, &previous, detect_conflicts, job)
        }));
    }

    fn poll(&mut self, app: &mut Launcher) {
        if let Some(result) = Task::take(&mut self.scan) {
            match result {
                Ok(items) => {
                    let present: HashSet<_> = items.iter().map(|i| &i.sha1).collect();
                    self.checks.retain(|hash, _| present.contains(hash));
                    self.icons.retain(|hash, _| present.contains(hash));
                    let labels = labels::Book::read(&app.lib.root);
                    self.organization = organization::Organization::load(&items, app.report(labels));
                    self.items = items;
                }
                Err(e) => {
                    self.items.clear();
                    self.icons.clear();
                    self.error = format!("{e:#}");
                    eprintln!("读取实例模组失败，{}", self.error);
                }
            }
        }
        // 完成信号到达后再清空队列，最后一个文件的结果不能因线程已经退出而丢失。
        let done = Task::take(&mut self.batch);
        if let Some(rx) = &self.results {
            self.checks.extend(rx.try_iter());
        }
        if let Some(result) = done {
            self.results = None;
            app.report(result);
        }
    }

    fn check_all(&mut self, ctx: &Context, instance: &Instance) {
        // 使用单一后台线程依次查询，复用连接池；仅传回是否可更新，避免保留整包发布清单。
        let target = instance.target();
        let items = self.items.clone();
        self.checks.clear();
        let (tx, rx) = mpsc::channel();
        self.results = Some(rx);
        packs::refresh();
        let channel = self.channel;
        self.batch = Some(Task::start(ctx, tr("检查模组更新"), move |job| {
            packs::updates::check_many(&items, &target, channel, job, |item, result| {
                let status = result.map_err(|err| format!("{err:#}"));
                let _ = tx.send((item.sha1.clone(), status));
            })
        }));
    }

    /// 只有无内容的工作区才收起筛选和批量操作。筛选结果为空时仍可直接修改搜索词。
    pub(crate) fn empty(&self) -> bool {
        self.items.is_empty() && self.error.is_empty()
    }

    /// 导入结果只在原列表可见且仍允许新增文件时提交，两个来源切换入口都遵循同一互斥条件。
    pub(crate) fn importing(&self) -> bool {
        self.import.pending()
    }

    /// 两种布局均在历史图标之前提供本地导入，已有实例的名称冲突、路径校验沿用同一流程。
    fn import_button(&mut self, app: &mut Launcher, ui: &Ui, area: Rect, instance: &Instance) {
        let can_add = app.instance_access(instance).can_add();
        let result = self.import.show(ui, area, instance, &app.lib.root, can_add);
        if app.report(result) == Some(true) {
            self.after_change(ui.ctx(), &app.lib.root, instance);
            // 在设置中导入成功时，同时通知后台保留的同实例独立列表更新。
            app.refresh_installed(instance);
        }
    }

    /// 本地清单与在线来源共用一个正文边界，标题栏和底部任务栏变化时同步移动。
    fn body(area: Rect, embedded: bool) -> Rect {
        let pad = if embedded { 0. } else if area.width() < 700. { 14. } else { 22. };
        Rect::from_min_max(
            area.min + vec2(pad, if embedded { 0. } else { 114. }),
            area.max - vec2(pad, 12.),
        )
    }

    /// 确认清单为空后，只在操作栏和下载入口后留玻璃；扫描、报错或矮窗口仍使用完整正文。
    pub(super) fn empty_prompt(&self, area: Rect) -> Option<Rect> {
        if self.scan.is_some() || !self.empty() {
            return None;
        }
        // 和实际排版共用正文及工具栏的高度，确保缩放后的两个下载按钮始终在可读区域内。
        let body = Self::body(area, false);
        let free = body.with_min_y(body.top() + 38.);
        (free.height() >= 230. && free.width() >= 366.)
            .then(|| Rect::from_center_size(free.center(), vec2(366., 202.)))
    }

    /// 空目录保留历史、目录和刷新。扫描或读取失败时使用同一个居中区域，
    /// 避免把权限错误误报成未安装，也不让加载器选择先于本地扫描结果出现。
    fn empty_view(
        &mut self,
        app: &mut Launcher,
        ui: &mut Ui,
        body: Rect,
        instance: &Instance,
    ) {
        let tool = |n: f32| rect(body.right() - 36. - n * 40., body.top(), 36., 36.);
        if self.scan.is_none() && self.error.is_empty() && !app.instance_busy(instance) {
            profiles::entry(ui, tool(4.), instance, &self.items, &mut self.profiles);
        }
        self.import_button(app, ui, tool(3.), instance);
        let history = if crate::locale::english() { "Mod history" } else { "模组变更历史" };
        if btn(ui, tool(2.), "history", "", history, Tone::Tab).clicked() {
            self.timeline = Some(timeline::Panel::new(app, instance));
        }
        if btn(ui, tool(1.), "folder", "", tr("打开 mods 目录"), Tone::Tab).clicked() {
            app.folder(&instance.game_dir().join("mods"));
        }
        if self.scan.is_some() {
            liquid::progress(
                ui,
                ui.id().with("mod-scan"),
                Rect::from_center_size(tool(0.).center(), vec2(26., 5.)),
                None,
                MINT,
            );
        } else if btn(ui, tool(0.), "refresh", "", tr("刷新本地模组"), Tone::Tab).clicked() {
            self.reload(&app.ctx, &app.lib.root, instance);
        }

        // 独立页面下方需留出来源按钮，实例设置已经提供导入和下载，不重复放置入口。
        let available = body.with_min_y(body.top() + 38.);
        let mut pane = ui.new_child(UiBuilder::new().max_rect(available).id_salt("empty-mods"));
        pane.shrink_clip_rect(available);
        let (hint, color) = if self.scan.is_some() {
            (tr("正在读取模组…"), MUTED)
        } else if !self.error.is_empty() {
            (self.error.as_str(), ERROR)
        } else {
            // 空目录不保留旧筛选条件，以免下一次首次安装的模组被隐藏。
            self.filter.clear();
            self.tab = 0;
            self.reset = true;
            (tr("此实例尚未安装模组"), TEXT)
        };
        // 为下方来源入口留出独立的纵向空间，使图标、标题与操作整体居中。
        let center = available.center() - vec2(0., 34.);
        if !self.error.is_empty() {
            // 多行错误可以滚动并选中复制，不覆盖下载来源或列表工具栏。
            ScrollArea::vertical().show(&mut pane, |ui| {
                ui.add(Label::new(RichText::new(hint).color(color).size(14.)).wrap().selectable(true));
            });
            return;
        }
        let icon = centered(center - vec2(0., 18.), 60.);
        // 入口已经有面板承托，不在图标下再套一个实心方块。
        if scene::active() {
            glyph(&pane, "mods", icon.shrink(9.), MINT);
        } else {
            pane.painter().rect_filled(icon, CORNER_RADIUS, SELECTED);
            glyph(&pane, "mods", icon.shrink(13.), MINT);
        }
        line(&pane, rect(body.left(), center.y + 22., body.width(), 30.), hint, 18., true, color, Align::Center);
    }

    /// 统一空目录的安装途径。这里只返回用户的意图，页面跳转和查询仍由对应工作区执行。
    pub(crate) fn offer_sources(
        &self,
        ui: &mut Ui,
        area: Rect,
        embedded: bool,
        enabled: bool,
    ) -> Option<Source> {
        if !self.empty() || self.scan.is_some() {
            return None;
        }
        let body = Self::body(area, embedded);
        let center = body.with_min_y(body.top() + 38.).center() + vec2(0., 52.);
        let mut group = ui.new_child(UiBuilder::new().max_rect(body).id_salt("empty-sources"));
        if self.importing() || !enabled {
            group.disable();
        }
        let ui = &group;
        for (side, source, icon, label) in [
            (-1., Source::Modrinth, "mountain", "Modrinth"),
            (1., Source::CurseForge, "package", "CurseForge"),
        ] {
            let slot = Rect::from_center_size(center + vec2(side * 74., 0.), vec2(138., 40.));
            // 两个平台同级，使用相同的次操作外观，避免看起来像已有两个选中项。
            let tone = if scene::active() { Tone::Plain } else { Tone::Active };
            if btn(ui, slot, icon, label, tr("浏览兼容模组"), tone).clicked() {
                return Some(source);
            }
        }
        None
    }

    pub(crate) fn show(
        &mut self,
        app: &mut Launcher,
        ui: &mut Ui,
        area: Rect,
        instance: &Instance,
        embedded: bool,
    ) {
        let prefs = app.lib.mod_preferences();
        let revision = packs::updates::ignore_revision();
        if self.channel != prefs.channel || self.ignore_revision != revision {
            self.ignore_revision = revision;
            // 已经返回的候选也受渠道限制，切换渠道时不再展示旧版红点或继续接收原查询。
            self.channel = prefs.channel;
            self.batch = None;
            self.results = None;
            self.checks.clear();
        }
        if self.hide_conflicts == prefs.conflicts {
            self.hide_conflicts = !prefs.conflicts;
            self.after_change(ui.ctx(), &app.lib.root, instance);
        }
        self.poll(app);
        let busy = app.transfer.is_some() || app.in_use(&instance.id) || self.scan.is_some();
        // 从命令面板进入时，先等待本次真实列表扫描完成，失败时保留现有错误展示。
        if self.request_profiles && self.scan.is_none() {
            self.request_profiles = false;
            if self.error.is_empty() && !busy {
                self.profiles = Some(profiles::Panel::open(ui.ctx(), instance, &self.items));
            }
        }
        // 独立管理页有标题与来源栏。侧栏内直接从正文第一行开始，窄窗口将搜索移到下一行。
        let body = Self::body(area, embedded);
        let x = body.left();
        let top = body.top();
        let right = body.right();
        let total = self.items.len();
        if total == 0 {
            self.empty_view(app, ui, body, instance);
            return;
        }
        let active = self.items.iter().filter(|i| i.enabled).count();
        let issues = self.items.iter().filter(|i| i.issues > 0).count();
        let locked = self.items.iter().filter(|i| i.locked).count();
        let newer = self
            .items
            .iter()
            .filter(|i| !i.locked && matches!(self.checks.get(&i.sha1), Some(Ok(true))))
            .count();
        // 顶栏固定宽度，异步返回的计数不会推动搜索框或工具按钮。
        let unused=self.organization.unused.len();
        let show_updates = newer > 0 || self.tab == 5 || self.batch.is_some();
        let tabs = if unused>0 || self.tab==6 {7} else if show_updates { 6 } else { 5 };
        let split = right - x < tabs as f32 * 82. + 570.;
        let y = top + if split { 43. } else { 0. };
        let width = if split {
            ((right - x - 8.) / tabs as f32).min(125.)
        } else {
            ((right - x - 574.) / tabs as f32).clamp(82., 106.)
        };
        let end = x + tabs as f32 * width + 8.;
        ui.painter()
            .rect_filled(rect(x, top, end - x, 36.), CORNER_RADIUS, PANEL);
        // 先画整组共用的液态底色，再画各项文字，跨项滑动时不会盖住计数。
        let tab_area = |i: usize| rect(x + 4. + i as f32 * width, top + 3., width - 1., 30.);
        liquid::selection(
            ui,
            ui.id().with(("installed-tabs", &instance.id)),
            tab_area(self.tab),
            ACCENT_FILL,
        );
        for (i, (label, count)) in [
            (tr("全部"), total),
            (tr("已启用"), active),
            (tr("已禁用"), total - active),
            (tr("需检查"), issues),
            (tr("已锁定"), locked),
            (tr("可更新"), newer),
            (if crate::locale::english() {"Unused?"} else {"疑似多余"}, unused),
        ]
        .into_iter()
        .take(tabs)
        .enumerate()
        {
            let tone = if self.tab == i {
                Tone::Selected
            } else {
                Tone::Tab
            };
            // 英文标签与大型整合包的计数可能同时变长，空间不足时将计数移到提示中。
            let full = format!("{label}  {count}");
            let fits = ui.painter().layout_no_wrap(full.clone(), face(14., false), TEXT).size().x <= width - 9.;
            let (text, tip) = if fits { (full.as_str(), "") } else { (label, full.as_str()) };
            if btn(ui, tab_area(i), "", text, tip, tone).clicked() {
                self.tab = i;
                self.reset = true;
            }
        }
        let search_left = if split { x } else { end + 10. };
        // 在最窄的侧栏中将检查更新收成图标，给搜索框留下足够的输入空间。
        let compact = right - search_left < 510.;
        let gap = if compact { 70. } else { 0. };
        let filter_button = rect(right - 374. + gap, y, 32., 36.);
        // 尚在重扫时旧行仅供浏览，不用新实例的作者清单去判定上一轮的文件归属。
        let layer_target = self.scan.is_none().then_some((app.lib.root.as_path(), instance));
        self.organization.filters(ui, filter_button, &mut self.filter, &mut self.reset,
            &mut self.scope, &self.items, layer_target);
        self.reset |= search(
            ui,
            rect(search_left, y, (right - search_left - 380. + gap).max(36.), 36.),
            "local-mods",
            &mut self.filter,
            if crate::locale::english() {"Mods, author, @tag"} else {"模组、拼音、作者、@标签"},
        )
        .changed();
        // 共用一个扳手入口，补齐依赖或在单独副本二分排错，窄窗口跟随搜索栏换行。
        self.import_button(app, ui, rect(right - 326. + gap, y, 36., 36.), instance);
        let history = rect(right - 282. + gap, y, 36., 36.);
        if btn(
            ui,
            history,
            "history",
            "",
            if crate::locale::english() {
                "Mod history"
            } else {
                "模组变更历史"
            },
            Tone::Plain,
        )
        .clicked()
        {
            self.timeline = Some(timeline::Panel::new(app, instance));
        }
        let tools = rect(right - 238. + gap, y, 36., 36.);
        let mut controls = ui.new_child(UiBuilder::new().max_rect(tools));
        if busy
            || active == 0
            || self.batch.is_some()
            || app.doctor.is_some()
            || instance.loader.is_empty()
        {
            controls.disable();
        }
        if btn(
            &controls,
            tools,
            "repair",
            "",
            tr("补齐依赖与二分排错"),
            Tone::Plain,
        )
        .clicked()
        {
            app.open_doctor(instance, &self.items);
        }
        let check = rect(right - 194. + gap, y, 106. - gap, 36.);
        if let Some(task) = &self.batch {
            let progress = task.job.snapshot();
            let tip = if crate::locale::english() {
                format!("Checking {}/{} · Click to stop", progress.done, total)
            } else {
                format!("正在检查 {}/{}，点击停止", progress.done, total)
            };
            if btn(ui, check, "close", if compact { "" } else { tr("停止检查") }, &tip, Tone::Plain).clicked() {
                self.batch = None;
                self.results = None;
            }
            let ratio = progress.done as f32 / total.max(1) as f32;
            // 传入完整轨道，异步批量返回检查结果时由统一进度动画衔接。
            liquid::progress(
                ui,
                ui.id().with("mod-update-progress"),
                rect(x, y + 40., right - x, 2.),
                Some(ratio),
                MINT,
            );
        } else {
            let mut controls = ui.new_child(UiBuilder::new().max_rect(check));
            if busy || locked == total || instance.loader.is_empty() {
                controls.disable();
            }
            if btn(
                &controls,
                check,
                "inspect",
                if compact { "" } else { tr("检查更新") },
                tr("跳过锁定项，未登记的模组按 SHA-1 在 Modrinth 上识别"),
                Tone::Plain,
            )
            .clicked()
            {
                self.check_all(&app.ctx, instance);
            }
        }
        if btn(
            ui,
            rect(right - 80., y, 36., 36.),
            "folder",
            "",
            tr("打开 mods 目录"),
            Tone::Plain,
        )
        .clicked()
        {
            app.folder(&instance.game_dir().join("mods"));
        }
        let refresh = rect(right - 36., y, 36., 36.);
        if self.scan.is_some() {
            // 本地扫描未结束时以往返进度条占据刷新图标位置，完成后恢复原按钮。
            liquid::progress(
                ui,
                ui.id().with("mod-scan"),
                Rect::from_center_size(refresh.center(), vec2(26., 5.)),
                None,
                MINT,
            );
        } else if btn(ui, refresh, "refresh", "", tr("刷新本地模组"), Tone::Plain).clicked() {
            self.reload(&app.ctx, &app.lib.root, instance);
            return;
        }

        let query = self.filter.trim().to_lowercase();
        let mut found: Vec<_> = self
            .items
            .iter()
            .filter(|item| {
                let visible = match self.tab {
                    1 => item.enabled,
                    2 => !item.enabled,
                    3 => item.issues > 0,
                    4 => item.locked,
                    6 => self.organization.unused.contains(&item.file),
                    5 => !item.locked && matches!(self.checks.get(&item.sha1), Some(Ok(true))),
                    _ => true,
                };
                visible && self.scope.matches(item) && self.organization.in_layer(item, self.scope.author)
                    && (query.is_empty()
                        || self.organization.index.get(&item.file).is_some_and(|i| {
                            if let Some(tag) = query.strip_prefix('@') {
                                i.tags.iter().any(|v| v.to_lowercase() == tag)
                            } else {
                                i.search.contains(&query)
                            }
                        })
                        || item.embedded.iter().any(|inner| [&inner.name, &inner.id, &inner.version]
                            .iter().any(|v| v.to_lowercase().contains(&query)))
                        || [&item.name, &item.file, &item.version]
                            .iter()
                            .any(|s| s.to_lowercase().contains(&query))
                        || item
                            .relations
                            .iter()
                            .any(|(_, s)| s.to_lowercase().contains(&query)))
            })
            .collect();
        // 文件列表和批量工具栏共用同一份可见顺序，Shift 连选与实际看到的行一致。
        if self.by_size {
            found.sort_by_key(|i| std::cmp::Reverse(i.size));
        }
        let strip = rect(x, y + 46., right - x, 36.);
        ui.painter().rect_filled(
            strip,
            CORNER_RADIUS,
            if self.selection.files.is_empty() {
                SURFACE
            } else {
                SELECTED
            },
        );
        // 预设只记住平台项目，切换实例后仍需自行选择具体版本。
        if !self.selection.files.is_empty(){
            self.organization.preset(app,ui,strip,&self.selection.files,&found,busy);
        }
        let order = self.by_size;
        let mut bar = ui.new_child(UiBuilder::new().max_rect(strip));
        if busy {
            bar.disable();
        }
        let can_update = self.batch.is_none() && !instance.loader.is_empty() && locked < total;
        // 方案处理整个实例，勾选时和“全部更新”一同隐藏，避免被理解成只保存选中的模组。
        if self.selection.files.is_empty() {
            let width = if strip.width() < 520. { 36. } else { 118. };
            let area = rect(right - 124. - width, strip.top() + 2., width, 32.);
            profiles::entry(&bar, area, instance, &self.items, &mut self.profiles);
        }
        if let Some(action) =
            self.selection
                .toolbar(&mut bar, strip, &found, can_update, &mut self.by_size, &mut self.share)
        {
            let items = if matches!(action, Batch::UpdateAll) {
                self.items.clone()
            } else {
                found
                    .iter()
                    .copied()
                    .filter(|item| self.selection.files.contains(&item.file))
                    .cloned()
                    .collect()
            };
            // 固定用户点击时的目标清单，后续检查结果和筛选变化不能增加待删除的项目。
            if matches!(action, Batch::Recycle) {
                if items.iter().any(|item| item.locked) {
                    app.warn(tr("选择中包含锁定的模组，请先解锁或取消选择。"));
                    return;
                }
                if let Some(first) = items.first() {
                    self.dialog = Some(Dialog {
                        target: instance.clone(),
                        item: first.clone(),
                        action: Action::DeleteMany(items),
                    });
                }
            } else {
                self.batch = None;
                self.results = None;
                let result = app.change_mods(instance, items, action);
                app.report(result);
            }
            return;
        }
        if order != self.by_size {
            self.reset = true;
            ui.ctx().request_repaint();
        }
        let body = rect(x, y + 85., right - x, area.bottom() - y - 97.);
        let mut view = ui.new_child(
            UiBuilder::new()
                .max_rect(body)
                .id_salt(("mod-list", &instance.id)),
        );
        view.set_clip_rect(body.intersect(ui.clip_rect()));
        // 模组分类共用同一列表容器，切换时一起过渡空状态，扫描进度和勾选不参与。
        liquid::page(&mut view, "installed-category", self.tab);
        if found.is_empty() {
            let (hint, color) = if self.scan.is_some() {
                (tr("正在读取模组…"), MUTED)
            } else if self.tab == 3 && query.is_empty() {
                (tr("在已识别的清单中未发现问题"), MUTED)
            } else if self.tab == 4 && query.is_empty() {
                (tr("没有锁定的模组"), MUTED)
            } else if self.tab == 5 && self.batch.is_some() {
                (tr("正在检查模组更新…"), MUTED)
            } else if self.tab == 5 && query.is_empty() {
                (tr("暂无可用更新"), MUTED)
            } else {
                (tr("没有匹配的模组"), MUTED)
            };
            view.centered_and_justified(|ui| {
                ui.add(Label::new(RichText::new(hint).color(color).size(15.)).wrap())
            });
            return;
        }
        // 保留滚动位置。只在条件变化时归顶，切换某一行不应让整个列表跳回开头。
        let mut action = None;
        view.spacing_mut().item_spacing.y = 0.;
        let mut scroll = ScrollArea::vertical().auto_shrink([false, false]);
        if std::mem::take(&mut self.reset) {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        scroll.show_rows(&mut view, 56., found.len(), |ui, range| {
            // 只保留屏幕附近的纹理句柄。快速滚动时，前后相邻行仍可复用，不为整个整合包长期占用纹理。
            let nearby = &found[range.start.saturating_sub(3)..(range.end + 3).min(found.len())];
            self.icons
                .retain(|hash, _| nearby.iter().any(|item| &item.sha1 == hash));
            for i in range {
                let item = found[i];
                // 后台已完成解码和缩放，只有第一次显示的行需要上传纹理。
                if let Some(icon) = &item.icon
                    && !self.icons.contains_key(&item.sha1)
                {
                    let texture =
                        ui.ctx()
                            .load_texture("模组图标", icon.clone(), TextureOptions::LINEAR);
                    self.icons.insert(item.sha1.clone(), texture);
                }
                let (row, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 56.), Sense::hover());
                // 禁用会改动文件后缀。用内容摘要保持控件标识稳定，再用行号区分相同文件的副本。
                // 这里只标记界面状态，批量选择和磁盘操作仍按完整文件名定位。
                let mut child =
                    ui.new_child(UiBuilder::new().max_rect(row).id_salt((&item.sha1, i)));
                if busy {
                    child.disable();
                }
                if let Some(click) = Self::row(
                    &child,
                    row.shrink2(vec2(1., 2.)),
                    item,
                    instance,
                    self.selection.files.contains(&item.file),
                    self.checks.get(&item.sha1),
                    self.icons.get(&item.sha1),
                    &mut self.organization,
                    app,
                ) {
                    action = Some((item.clone(), click));
                }
            }
        });
        let Some((item, click)) = action else { return };
        let action = match click {
            Click::Embedded => Action::Embedded,
            Click::Relations => Action::Relations,
            Click::Lock => {
                self.batch = None;
                self.results = None;
                let result = app.change_mod(instance, item, ModChange::Lock);
                app.report(result);
                return;
            }
            Click::Select => {
                self.selection
                    .click(&found, item.file, ui.input(|i| i.modifiers.shift));
                return;
            }
            Click::Toggle => {
                let result = app.change_mod(instance, item, ModChange::Toggle);
                app.report(result);
                return;
            }
            Click::Delete => Action::Delete,
            Click::Update => {
                if instance.loader.is_empty() {
                    app.warn(tr("原版实例尚未安装模组加载器，请先通过模组下载页添加加载器。"));
                    return;
                }
                if matches!(self.checks.get(&item.sha1), Some(Ok(false) | Err(_))) {
                    // 重试时无视上次的短时缓存，避免提示刷新成功却一直看到旧清单。
                    packs::refresh();
                }
                let local = item.clone();
                let target = instance.target();
                let channel = self.channel;
                Action::Checking(Some(Task::start(&app.ctx, tr("检查版本"), move |job| {
                    packs::updates::check(&local, &target, channel, job)
                })))
            }
        };
        self.dialog = Some(Dialog {
            target: instance.clone(),
            item,
            action,
        });
    }

    fn row(
        ui: &Ui,
        row: Rect,
        item: &Item,
        instance: &Instance,
        selected: bool,
        check: Option<&Result<bool, String>>,
        icon: Option<&TextureHandle>,
        organization:&mut organization::Organization,
        app:&mut Launcher,
    ) -> Option<Click> {
        let y = row.center().y;
        let x = row.left();
        let right = row.right();
        let hovered = ui.is_enabled() && ui.rect_contains_pointer(row);
        // 复用版本目录的高亮过渡，按文件名区分筛选后占用同一位置的条目。
        super::create::list_row(ui, ui.id().with(&item.file), row, selected, hovered, false);
        if !selected && !hovered {
            ui.painter().hline(
                x + 84. ..=right - 12.,
                row.bottom(),
                Stroke::new(1.0_f32, DIVIDER),
            );
        }
        let (symbol, color, source) = match item.source {
            Some(Source::Modrinth) => ("mountain", MINT, "Modrinth"),
            Some(Source::CurseForge) => ("package", AMBER, "CurseForge"),
            _ => ("mods", MUTED, tr("本地模组")),
        };
        // 行首复选框和标题均可多选，右侧操作区保留独立命中范围。
        let pick = hit(
            ui,
            rect(x, row.top(), 42., row.height()),
            "select",
            tr("选择模组 · Shift 连选"),
        );
        checkbox(ui, pick.id, pos2(x + 20., y), selected, false, pick.hovered());
        pick.widget_info(|| {
            WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), selected, &item.name)
        });
        let tile = centered(pos2(x + 56., y), 33.);
        if let Some(texture) = icon {
            // 保持宽高比并居中。禁用状态只降低不透明度，仍能辨认原图。
            let size = texture.size_vec2();
            let scale = tile.width() / size.x.max(size.y);
            let art = Rect::from_center_size(tile.center(), size * scale);
            Image::new((texture.id(), art.size()))
                .corner_radius(CORNER_RADIUS)
                .tint(Color32::from_white_alpha(if item.enabled {
                    255
                } else {
                    115
                }))
                .paint_at(ui, art);
        } else {
            // 未声明图标或图片损坏时沿用来源标志，悬停始终显示平台名称。
            ui.painter().rect_filled(
                tile,
                CORNER_RADIUS,
                if item.enabled {
                    color.gamma_multiply(0.13)
                } else {
                    PANEL
                },
            );
            glyph(
                ui,
                symbol,
                tile.shrink(8.),
                if item.enabled { color } else { MUTED },
            );
        }
        ui.interact(tile, ui.id().with("platform"), Sense::hover())
            .on_hover_text(source);

        // 名称、文件、版本独立截断。顶栏和列表共享右侧坐标，短名称也能垂直比较版本。
        let narrow = row.width() < 738.;
        let compact = row.width() < 604.;
        let reserved = if compact { 342. } else if narrow { 452. } else { 572. };
        let width = (row.width() - reserved).max(1.);
        let tint = if item.enabled { TEXT } else { MUTED };
        line(
            ui,
            rect(x + 84., y - 21., width, 23.),
            organization.index.get(&item.file).map(|v|v.title.as_str()).unwrap_or(&item.name),
            15.,
            true,
            tint,
            Align::Min,
        );
        // 小窗口优先保留名称，版本和体积共用第二行；文件名始终能从整行提示中查看。
        let size = if item.size < 1024 {
            format!("{} B", item.size)
        } else {
            bytes_text(item.size)
        };
        let subtitle = if compact {
            let detail = if item.version.is_empty() { &item.file } else { &item.version };
            format!("{size}   ·   {detail}")
        } else if narrow && !item.version.is_empty() {
            format!("{}   ·   {}", item.version, item.file)
        } else {
            item.file.clone()
        };
        // 环境与内嵌组件只占用副标题开头，标题保留整行宽度，两个小图标与选择区独立命中。
        let (indent, inspect) = environment::badges(ui, item, pos2(x + 84., y + 11.));
        if inspect { return Some(Click::Embedded); }
        line(
            ui,
            rect(x + 84. + indent, y + 1., (width - indent).max(1.), 20.),
            &subtitle,
            13.,
            false,
            MUTED,
            Align::Min,
        );
        let column = rect(right - 476., y - 17., 116., 34.);
        if !narrow && !item.version.is_empty() {
            line(ui, column, &item.version, 14., false, tint, Align::Min);
        }
        let title_click = hit(
            ui,
            rect(x + 79., row.top(), if narrow { width + 10. } else { width + 130. }, row.height() / 2.),
            "details",
            "",
        );
        organization.edit(&title_click,item,app);
        let detail_click = hit(ui, rect(x + 84. + indent, y, (width-indent).max(1.), row.height()/2.), "file-detail", &item.file);
        if pick.clicked() || title_click.clicked() || detail_click.clicked() {
            return Some(Click::Select);
        }
        if !compact {
            line(ui, rect(right - 355., y - 16., 99., 32.), &size, 13., false, MUTED, Align::Max);
        }

        // 平时只留下开关和需要注意的状态。悬停显示整行操作，触屏没有悬停则保留原入口。
        // 所有图标的位置固定，不因移入行、检查结果或版本锁变化挤动名称、大小和版本列。
        let reveal = hovered || ui.input(|i| i.has_touch_screen());
        let detail = item
            .relations
            .first()
            .filter(|r| r.0)
            .map_or(tr("查看依赖与冲突"), |r| r.1.as_str());
        let issue = item.issues > 0;
        if context_icon(
            ui,
            centered(pos2(right - 228., y), 34.),
            if issue { "notice" } else { "relations" },
            detail,
            if issue { Tone::Active } else { Tone::Tab },
            reveal || issue,
        )
        .clicked()
        {
            return Some(Click::Relations);
        }
        if context_icon(
            ui,
            centered(pos2(right - 189., y), 34.),
            if item.locked {
                "mod-lock"
            } else {
                "mod-unlock"
            },
            if item.locked {
                tr("解除版本锁")
            } else {
                tr("锁定当前版本")
            },
            if item.locked { Tone::Active } else { Tone::Tab },
            reveal || item.locked,
        )
        .clicked()
        {
            return Some(Click::Lock);
        }
        // 锁定时保留解锁入口和启停开关，不再显示不可用的更新、删除图标或注册它们的点击区。
        if !item.locked {
            let (key, tip, tone) = match check {
                Some(Ok(true)) => ("update", tr("选择新版或降级"), Tone::Active),
                Some(Ok(false)) => ("check", tr("查看历史版本或恢复已忽略的更新"), Tone::Tab),
                Some(Err(error)) => ("notice", error.as_str(), Tone::Tab),
                None if instance.loader.is_empty() => ("update", tr("需先安装加载器"), Tone::Tab),
                None if item.source.is_none() => {
                    ("update", tr("在 Modrinth 识别文件并选择新旧版本"), Tone::Tab)
                }
                None => ("update", tr("检查更新或选择历史版本"), Tone::Tab),
            };
            if context_icon(
                ui,
                centered(pos2(right - 149., y), 38.),
                key,
                tip,
                tone,
                reveal || matches!(check, Some(Ok(true) | Err(_))),
            )
            .clicked()
            {
                return Some(Click::Update);
            } else if context_icon(
                ui,
                centered(pos2(right - 103., y), 38.),
                "trash",
                tr("删除模组"),
                Tone::Tab,
                reveal,
            )
            .clicked()
            {
                return Some(Click::Delete);
            }
        }
        let track = rect(right - 62., y - 11., 41., 22.);
        let toggle = hit(
            ui,
            track.expand(7.),
            "toggle",
            if item.enabled {
                tr("禁用模组")
            } else {
                tr("启用模组")
            },
        );
        toggle.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::Checkbox,
                ui.is_enabled(),
                item.enabled,
                &item.name,
            )
        });
        // 直接显示重扫确认后的启用状态，避免文件操作失败时误报切换成功。
        paint_switch(ui, toggle.id, track, item.enabled, ui.is_enabled());
        toggle.clicked().then_some(Click::Toggle)
    }
}

impl Launcher {
    pub(super) fn mod_dialog_active(&self) -> bool {
        // 目标不可见时连同历史与确认弹层一起暂停，不为隐藏的模组列表处理额外输入。
        !self.sidebar.filtered_out && self.mods.as_ref().is_some_and(|w| {
            w.installed.dialog.is_some()
                || w.installed.share.is_some()
                || w.installed.timeline.is_some()
                || w.installed.profiles.is_some()
        })
    }

    pub(super) fn mod_dialog(&mut self, ctx: &Context) {
        let Some(mut work) = self.mods.take() else {
            return;
        };
        self.mod_dialog_for(ctx, &mut work.installed);
        self.mods = Some(work);
    }

    /// 操作确认与更新候选绑定最初点击时的列表，不能误写主窗口当前选中的另一实例。
    pub(crate) fn mod_dialog_for(&mut self, ctx: &Context, list: &mut List) {
        if let Some(mut panel) = list.share.take() {
            if panel.show(ctx) { list.share = Some(panel); }
            return;
        }
        if let Some(mut panel) = list.profiles.take() {
            if !panel.show(ctx, self, &list.items) {
                list.profiles = Some(panel);
            }
            return;
        }
        if let Some(mut panel) = list.timeline.take() {
            if !panel.show(ctx, self) {
                list.timeline = Some(panel);
            }
            return;
        }
        let Some(mut d) = list.dialog.take() else {
            return;
        };
        if self.lib.instance(&d.target.id) != Some(&d.target) {
            self.warn(tr("实例已变化，请重新选择模组。"));
            return;
        }
        // 每次点击更新都重新绑定当前文件快照，避免使用批量检查后已失效的下载地址。
        if let Action::Checking(task) = &mut d.action
            && let Some(result) = Task::take(task)
        {
            list.checks.insert(
                d.item.sha1.clone(),
                result
                    .as_ref()
                    .map(Available::has_update)
                    .map_err(|e| format!("{e:#}")),
            );
            d.action = Action::Versions(result.map(Box::new), Default::default());
        }
        let mut choice = None;
        let mut close = false;
        let deleting = matches!(d.action, Action::Delete | Action::DeleteMany(_));
        let mut bulk_delete = false;
        let modal = dialogs::modal("manage-mod").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 76.).clamp(272., if deleting {418.} else {510.}));
            // 用实际消耗的高度扣除标题、文件名和关系图，给英文说明和底部操作保留空间。
            let content_top = ui.cursor().top();
            ui.horizontal(|ui| {
                let (area, _) = ui.allocate_exact_size(Vec2::splat(24.), Sense::hover());
                glyph(
                    ui,
                    if deleting {
                        "trash"
                    } else if matches!(d.action, Action::Embedded) {
                        "nested"
                    } else if matches!(d.action, Action::Relations) {
                        "relations"
                    } else {
                        "update"
                    },
                    area,
                    if deleting { ERROR } else { MINT },
                );
                ui.label(
                    RichText::new(match &d.action {
                        Action::Embedded => format!("{}  {}", tr("内嵌模组"), d.item.embedded.len()),
                        Action::Relations => tr("依赖与冲突").to_owned(),
                        Action::DeleteMany(items) if crate::locale::english() => {
                            if items.len() == 1 {
                                tr("删除模组").to_owned()
                            } else {
                                format!("Remove {} mods", items.len())
                            }
                        }
                        Action::DeleteMany(items) => format!("删除 {} 个模组", items.len()),
                        Action::Delete => tr("删除模组").to_owned(),
                        _ => tr("选择模组版本").to_owned(),
                    })
                    .font(face(19., true)),
                );
            });
            ui.add_space(5.);
            if let Action::DeleteMany(items) = &d.action {
                // 确认前可逐项核对完整文件名，列表再长也保留底部操作区。
                ui.add(Label::new(RichText::new(&d.target.name).font(face(16., true))).truncate())
                    .on_hover_text(&d.target.name);
                ScrollArea::vertical()
                    .id_salt("recycle-list")
                    .max_height((ctx.content_rect().height() - 310.).clamp(48., 208.))
                    .show_rows(ui, 22., items.len(), |ui, range| {
                        for index in range {
                            let name = &items[index].file;
                            ui.add_sized(
                                [ui.available_width(), 22.],
                                Label::new(RichText::new(name).color(MUTED)).truncate(),
                            )
                            .on_hover_text(name);
                        }
                    });
            } else {
                let title = format!("{}   ·   {}", d.target.name, d.item.name);
                ui.add(Label::new(RichText::new(&title).font(face(16., true))).truncate())
                    .on_hover_text(title);
                ui.add(Label::new(RichText::new(&d.item.file).color(MUTED)).truncate())
                    .on_hover_text(&d.item.file);
            }
            ui.add_space(8.);
            match &mut d.action {
                Action::Embedded => environment::details(ui, &d.item),
                Action::Relations => {
                    timeline::graph(ui, &d.item, &list.items);
                    // 只显示静态声明，动态加载条件仍由游戏实际判断。
                    if d.item.relations.is_empty() {
                        ui.colored_label(MUTED, tr("没有可识别的依赖声明。"));
                    } else {
                        let used = ui.cursor().top() - content_top;
                        ScrollArea::vertical()
                            .min_scrolled_height(36.)
                            .max_height((ctx.content_rect().height() - used - 154.).clamp(36., 246.))
                            .id_salt("mod-relations")
                            .show(ui, |ui| {
                                for (issue, detail) in d.item.relations.iter() {
                                    ui.add(
                                        Label::new(RichText::new(detail).color(if *issue {
                                            AMBER
                                        } else {
                                            TEXT
                                        }))
                                        .wrap()
                                        .selectable(true),
                                    );
                                    ui.add_space(3.);
                                }
                            });
                    }
                    ui.colored_label(
                        MUTED,
                        tr("仅检查可识别的静态声明，实际加载结果以加载器为准。"),
                    );
                }
                Action::DeleteMany(items) => list.organization.impact(ui,&list.items,items),
                Action::Delete => list.organization.impact(ui,&list.items,std::slice::from_ref(&d.item)),
                Action::Checking(_) => {
                    ui.horizontal(|ui| {
                        liquid::waiting(ui);
                        ui.label(tr("正在获取兼容版本…"));
                    });
                }
                Action::Versions(Err(e), _) => {
                    ui.add(
                        Label::new(RichText::new(format!("{e:#}")).color(ERROR))
                            .wrap()
                            .selectable(true),
                    );
                }
                Action::Versions(Ok(available), picker) => {
                    choice = picker.show(ui, self, &d.target, &d.item, available);
                    if list.ignore_revision != packs::updates::ignore_revision() {
                        // 单项操作保持其他行的检查结果，只丢弃还在按旧偏好执行的后台查询。
                        list.ignore_revision = packs::updates::ignore_revision();
                        list.batch = None;
                        list.results = None;
                        list.checks.insert(d.item.sha1.clone(), Ok(available.has_update()));
                    }
                }
            }
            ui.add_space(12.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if deleting && button(ui, "trash", tr("移到回收站"), false).clicked() {
                    if matches!(d.action, Action::DeleteMany(_)) {
                        bulk_delete = true;
                    } else {
                        choice = Some(ModChange::Recycle);
                    }
                }
                close = button(ui, "", if deleting { tr("取消") } else { tr("关闭") }, false).clicked();
            });
        });
        if close || modal.should_close() {
            return;
        }
        if bulk_delete && let Action::DeleteMany(items) = d.action {
            list.batch = None;
            list.results = None;
            let result = self.change_mods(&d.target, items, Batch::Recycle);
            self.report(result);
        } else if let Some(change) = choice {
            let result = self.change_mod(&d.target, d.item, change);
            self.report(result);
        } else {
            list.dialog = Some(d);
        }
    }
}
