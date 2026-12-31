//! 模组优先的创建向导。浏览、求交、精确构建、依赖复核四步均不写实例，最后一步才交给安装任务。
use super::*;
use crate::packs::migration::{Builds, MAX_PICKS, Matrix, Plan, Request, Status};
use std::sync::Arc;

#[derive(Clone, Default)]
enum Step {
    #[default]
    Choose,
    Selected,
    Pairs(Arc<Matrix>),
    Builds(Arc<Builds>),
    Review(Arc<Builds>, usize, Arc<Plan>),
}

#[derive(Default)]
pub(in crate::app) struct Draft {
    previous: Option<Box<loaders::Version>>,
    finder: Finder,
    selected: Vec<Choice>,
    step: Step,
    task: Option<Task<Step>>,
    // 重新检查期间只保留项目选择和实例名，绝不允许从旧确认页继续提交已撤下的发布。
    restoring: bool,
    filter: String,
    name: String,
    error: String,
}

enum Action {
    Stay,
    Exit,
    Create(Box<Request>),
}

impl Launcher {
    pub(super) fn open_projects(&mut self) {
        // 暂存原版草稿，窄窗尚未选择版本也能创建，不请求任何占位游戏的加载器。
        let previous = match self.loader_picker.take() {
            Some(loaders::Picker::Version(picker)) => Some(picker),
            _ => None,
        };
        self.loader_picker = Some(loaders::Picker::Projects(Box::new(Draft {
            previous,
            ..Default::default()
        })));
        self.leave_transfer();
        self.ctx.request_repaint();
    }

    pub(super) fn project_workspace(&mut self, ui: &mut Ui, area: Rect) {
        let Some(loaders::Picker::Projects(mut draft)) = self.loader_picker.take() else {
            return;
        };
        let mut body = pane(ui, area, "mod-first");
        match draft.show(&mut body, area, self) {
            Action::Exit => {
                self.loader_picker = draft.previous.take().map(loaders::Picker::Version);
                self.catalog.editing = false;
                self.ctx.request_repaint();
                return;
            }
            Action::Create(request) => {
                // 任务未接收时保留完整组合及名称，不能把失败降级成普通的空实例创建。
                let result = self.create_with_mods(request);
                if self.report(result).is_some() {
                    self.catalog.editing = false;
                    self.ctx.request_repaint();
                    return;
                }
            }
            Action::Stay => (),
        }
        self.loader_picker = Some(loaders::Picker::Projects(draft));
    }
}

impl Draft {
    fn go(&mut self, step: Step, ctx: &Context) {
        self.step = step;
        self.error.clear();
        self.filter.clear();
        ctx.request_repaint();
    }

    fn back(&mut self, ctx: &Context) -> Action {
        // 工作线程中只保留只读查询。返回时释放接收端会同步发出取消，不接受上一轮的迟到成功。
        if self.task.take().is_some() || !self.error.is_empty() {
            self.restoring = false;
            self.error.clear();
            ctx.request_repaint();
            return Action::Stay;
        }
        let previous = match &self.step {
            Step::Choose => return Action::Exit,
            Step::Selected | Step::Pairs(_) => Step::Choose,
            Step::Builds(builds) => Step::Pairs(builds.matrix()),
            Step::Review(builds, ..) => Step::Builds(builds.clone()),
        };
        self.go(previous, ctx);
        Action::Stay
    }

    fn start(
        &mut self,
        app: &Launcher,
        title: &str,
        work: impl FnOnce(&Job) -> Result<Step> + Send + 'static,
    ) {
        self.error.clear();
        let job = Job::with_download_settings(
            &app.ctx,
            title,
            app.lib.download_limits(),
            app.lib.download_sources(),
        );
        self.task = Some(Task::spawn(job, work));
        app.ctx.request_repaint();
    }

    fn compare(&mut self, app: &mut Launcher) {
        // 重新检查只凭稳定的游戏、加载器和构建号恢复选择；目录排序与矩阵下标在两次查询间都可能变化。
        let restore = if let Step::Review(builds, index, _) = &self.step {
            let (mc, kind) = builds.pair();
            Some((mc.to_owned(), kind, builds.entries[*index].version.clone()))
        } else {
            None
        };
        if matches!(self.step, Step::Pairs(_) | Step::Review(..)) {
            // 先释放旧图和安装计划。失败或取消后仍保留勾选与名称，但只能重新匹配，不能提交过期快照。
            self.go(Step::Choose, &app.ctx);
        }
        // 只复制官方目录中的版本号，搜索关键字、别名、安装路径与收藏分组都不参与请求。
        let games = app
            .catalog
            .items
            .iter()
            .filter_map(|entry| entry["id"].as_str())
            .take(4097)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if games.is_empty() {
            if app.catalog.request.is_none() {
                app.fetch();
            }
            self.error = wording(
                "正在读取 Minecraft 版本目录，请稍后重试。",
                "Loading Minecraft versions. Retry shortly.",
            )
            .into();
            return;
        }
        let selected = self.selected.clone();
        self.finder.cancel_pending();
        self.restoring = restore.is_some();
        let dependencies = app.lib.mod_preferences().dependencies;
        self.start(
            app,
            wording("核对正式版", "Verifying releases"),
            move |job| {
                // 两个刷新入口都必须重新读取全部根项目发布，不能只清空网络缓存再复用旧候选。
                let matrix = Arc::new(Matrix::compute(selected, games, job)?);
                job.check()?;
                let Some((mc, kind, version)) = restore else {
                    return Ok(Step::Pairs(matrix));
                };
                let Some(target) = matrix.locate(&mc, kind) else {
                    return Ok(Step::Pairs(matrix));
                };
                // 只为原组合重新请求官方构建。任何一层消失都退回该层等待选择，不自动改装推荐版。
                job.progress(
                    wording("核对原加载器构建", "Checking the selected build"),
                    0,
                    0,
                );
                let builds = Arc::new(matrix.builds(target, job)?);
                job.check()?;
                if builds.entries.is_empty() {
                    return Ok(Step::Pairs(matrix));
                }
                let Some(index) = builds.locate(&version) else {
                    return Ok(Step::Builds(builds));
                };
                Self::review_step(builds, index, dependencies, job)
            },
        );
    }

    /// 初次选择与刷新恢复走同一条复核路径，构建、文件与依赖始终来自同一轮快照。
    fn review_step(
        builds: Arc<Builds>,
        index: usize,
        dependencies: bool,
        job: &Job,
    ) -> Result<Step> {
        job.check()?;
        job.progress(
            wording("复核前置与冲突", "Checking dependencies and conflicts"),
            0,
            0,
        );
        let plan = builds.review(index, dependencies, job)?;
        Ok(Step::Review(builds, index, Arc::new(plan)))
    }

    fn review(&mut self, app: &Launcher, builds: Arc<Builds>, index: usize) {
        let dependencies = app.lib.mod_preferences().dependencies;
        self.start(
            app,
            wording("复核前置与冲突", "Checking dependencies and conflicts"),
            move |job| Self::review_step(builds, index, dependencies, job),
        );
    }

    fn show(&mut self, ui: &mut Ui, area: Rect, app: &mut Launcher) -> Action {
        if let Some(result) = Task::take(&mut self.task) {
            let restoring = std::mem::take(&mut self.restoring);
            match result {
                Ok(step) => {
                    // 使用已有提示通道，不挤占窄窗列表。成功恢复时不追加任何确认。
                    if restoring {
                        match &step {
                            Step::Pairs(_) => app.warn(wording(
                                "原组合已不可用，请重新选择。",
                                "The previous combination is unavailable. Choose another.",
                            )),
                            Step::Builds(_) => app.warn(wording(
                                "原构建已不可用，请重新选择。",
                                "The previous build is unavailable. Choose another.",
                            )),
                            _ => (),
                        }
                    }
                    self.go(step, ui.ctx());
                }
                Err(error) => {
                    eprintln!("匹配模组组合失败，{error:#}");
                    self.error = error.to_string();
                }
            }
        }
        let wide = theme::room_for_columns(ui.ctx(), "project-panes", area.width(), 760.);
        let current = self.step.clone();
        let (title, page) = match &current {
            Step::Choose => (wording("先选模组", "Choose mods").into(), 0),
            Step::Selected => (wording("已选模组", "Selected mods").into(), 1),
            Step::Pairs(matrix) => {
                let full = matrix
                    .targets
                    .iter()
                    .take_while(|target| target.missing.is_empty())
                    .count();
                (
                    format!(
                        "{}  ·  {} {full}",
                        wording("适配组合", "Combinations"),
                        wording("全适配", "All mods")
                    ),
                    2,
                )
            }
            Step::Builds(builds) => {
                let (mc, kind) = builds.pair();
                (
                    format!(
                        "{mc}  ·  {}  ·  {}",
                        home::loader_title(kind.id()),
                        wording("选择构建", "Choose build")
                    ),
                    3,
                )
            }
            Step::Review(builds, index, _) => {
                let (mc, kind) = builds.pair();
                (
                    format!(
                        "{mc}  ·  {} {}",
                        home::loader_title(kind.id()),
                        builds.entries[*index].version
                    ),
                    4,
                )
            }
        };
        // 只在实际步骤改变时切页；同一步的检查、取消、进度更新和复核重试都不重播。
        liquid::page(ui, "mod-first-step", page);
        let head = area.with_max_y(area.top() + 38.);
        let back = centered(head.left_center() + vec2(17., 0.), 34.);
        let (icon, tip) = if self.task.is_some() {
            ("close", wording("取消检查  Esc", "Cancel check  Esc"))
        } else {
            ("back", wording("返回上一步  Esc", "Back  Esc"))
        };
        if btn(ui, back, icon, "", tip, Tone::Tab).clicked()
            || (accepts_shortcuts(ui)
                && !ui.ctx().wants_keyboard_input()
                && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)))
        {
            // 返回会提前结束本轮界面，先让父级收妥草稿，再在同一次提交里完整绘制目标步骤。
            ui.ctx().request_discard("返回创建向导的上一步");
            return self.back(ui.ctx());
        }
        let mut caption = head.with_min_x(back.right() + 8.);
        let body = area.with_min_y(head.bottom() + 8.);
        if let Some(task) = &self.task {
            let status = task.job.snapshot();
            let bar = Rect::from_center_size(
                body.center() + vec2(0., 18.),
                vec2(body.width().min(360.), 4.),
            );
            let ratio = (status.total > 0).then(|| status.done as f32 / status.total as f32);
            liquid::progress(ui, ui.id().with("project-progress"), bar, ratio, MINT);
            let phase = if status.total > 0 {
                format!("{}   {}/{}", status.phase, status.done, status.total)
            } else {
                status.phase
            };
            line(
                ui,
                bar.expand2(vec2(0., 15.)).translate(vec2(0., -28.)),
                &phase,
                14.,
                false,
                MUTED,
                Align::Center,
            );
            line(ui, caption, &title, 20., true, TEXT, Align::Min);
            return Action::Stay;
        }
        if !self.error.is_empty() {
            // 查询失败只覆盖正文，返回原步骤后可以修改选择；完整上下文只写后台日志。
            line(ui, caption, &title, 20., true, TEXT, Align::Min);
            line(ui, body, &self.error, 14., false, ERROR, Align::Center);
            ui.interact(body, ui.id().with("mod-first-error"), Sense::hover())
                .on_hover_text(&self.error);
            return Action::Stay;
        }
        if !wide && matches!(current, Step::Choose) {
            // 单栏的已选清单独占一页，即使在不同来源之间多次切换也可直接撤选。
            let picked = head.with_min_x(head.right() - 112.);
            caption.max.x = picked.left() - 6.;
            if btn(
                ui,
                picked,
                "box-full",
                &format!("{} {}", wording("已选", "Picked"), self.selected.len()),
                wording("查看已选模组", "Show selected mods"),
                Tone::Plain,
            )
            .clicked()
            {
                self.go(Step::Selected, ui.ctx());
                // 标题和清单必须来自同一步，不能让新清单先显示在旧标题下。
                ui.ctx().request_discard("进入已选模组清单");
                return Action::Stay;
            }
        } else if matches!(current, Step::Pairs(_) | Step::Review(..)) {
            let refresh = centered(head.right_center() - vec2(17., 0.), 34.);
            caption.max.x = refresh.left() - 6.;
            if btn(
                ui,
                refresh,
                "refresh",
                "",
                wording("重新检查", "Recheck"),
                Tone::Tab,
            )
            .clicked()
            {
                packs::refresh();
                self.compare(app);
                // 这轮没有再画匹配表，从完整旧页直接交给检查进度。
                ui.ctx().request_discard("重排模组匹配进度");
                return Action::Stay;
            }
        }
        if middle_line(ui, caption, &title, 20., true, TEXT) {
            ui.interact(caption, ui.id().with("combo-title"), Sense::hover())
                .on_hover_text(title);
        }
        match current {
            Step::Choose | Step::Selected => self.choose(ui, body, app, wide),
            Step::Pairs(matrix) => self.pairs(ui, body, app, matrix),
            Step::Builds(builds) => self.build_list(ui, body, app, builds),
            Step::Review(builds, _, plan) => return self.summary(ui, body, app, &builds, plan),
        }
        Action::Stay
    }

    fn choose(&mut self, ui: &mut Ui, area: Rect, app: &mut Launcher, wide: bool) {
        let selected_page = matches!(self.step, Step::Selected);
        let split = wide && !selected_page;
        let mut panel = area;
        if split {
            panel.min.x = area.right() - (area.width() * 0.39).clamp(302., 434.);
            // 角色页外层已有完整玻璃，已选区只加一层轻薄的明度差。
            let fill = if scene::active() { PANEL.gamma_multiply(0.48) } else { SURFACE };
            ui.painter().rect_filled(panel, CORNER_RADIUS, fill);
            panel = panel.shrink2(INSET);
        }
        let next = panel.with_min_y(panel.bottom() - 38.);
        let mut list = panel.with_max_y(next.top() - 8.);
        if !selected_page {
            let search = if split {
                area.with_max_x(panel.left() - INSET.x - 16.)
            } else {
                list
            };
            if let Some(choice) = self.finder.show(ui, search, &app.lib, &self.selected, None) {
                if let Some(index) = self.selected.iter().position(|other| choice.same(other)) {
                    self.selected.remove(index);
                } else if self.selected.len() < MAX_PICKS {
                    self.selected.push(choice);
                } else {
                    self.error = format!("{} {MAX_PICKS}", wording("最多选择", "Selection limit:"));
                }
                ui.ctx().request_repaint();
            }
        }
        if split || selected_page {
            if split {
                let top = list.with_max_y(list.top() + 34.);
                let count = format!(
                    "{}   {} / {MAX_PICKS}",
                    wording("已选模组", "Selected mods"),
                    self.selected.len()
                );
                line(ui, top, &count, 16., true, TEXT, Align::Min);
                list.min.y += 40.;
            }
            self.chosen_rows(ui, list);
        }
        let mut control = pane(ui, next, "compare-projects");
        if self.selected.is_empty() {
            control.disable();
        }
        if btn(
            &control,
            next,
            "relations",
            wording("匹配版本和加载器", "Find versions and loaders"),
            wording("仅检查客户端正式版", "Check client releases only"),
            Tone::Primary,
        )
        .clicked()
        {
            self.compare(app);
        }
    }

    fn chosen_rows(&mut self, ui: &mut Ui, area: Rect) {
        if self.selected.is_empty() {
            line(
                ui,
                area,
                wording(
                    "从收藏或平台选择模组",
                    "Choose favorites or search a platform",
                ),
                14.,
                false,
                MUTED,
                Align::Center,
            );
            return;
        }
        let mut list = pane(ui, area, "chosen-mods");
        let mut remove = None;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(&mut list, 50., self.selected.len(), |ui, range| {
                for index in range {
                    let choice = &self.selected[index];
                    let (_, row) = ui.allocate_space(vec2(ui.available_width() - 8., 50.));
                    let (image, site) = finder::platform(choice.source);
                    let tip = format!("{} · {}", wording("移出选择", "Remove"), choice.name);
                    let response = hit(ui, row, ("unpick", choice.source, &choice.id), &tip);
                    list_row(
                        ui,
                        response.id,
                        row,
                        false,
                        response.hovered(),
                        response.has_focus(),
                    );
                    glyph(
                        ui,
                        image,
                        centered(row.left_center() + vec2(17., 0.), 20.),
                        TEXT,
                    );
                    let name = rect(row.left() + 35., row.top() + 2., row.width() - 70., 24.);
                    middle_line(ui, name, &choice.name, 14., true, TEXT);
                    line(
                        ui,
                        name.translate(vec2(0., 21.)),
                        &format!("{site} · {}", choice.id),
                        12.,
                        false,
                        MUTED,
                        Align::Min,
                    );
                    glyph(
                        ui,
                        "close",
                        centered(row.right_center() - vec2(16., 0.), 15.),
                        MUTED,
                    );
                    if response.clicked() {
                        remove = Some(index);
                    }
                }
            });
        if let Some(index) = remove {
            self.selected.remove(index);
            ui.ctx().request_repaint();
        }
    }

    /// 两个只读筛选列表共用独立的虚拟滚动区。输入只匹配已取得的数据，不按字符发起请求。
    fn filtered(&mut self, ui: &mut Ui, body: Rect, hint: &str) -> (Ui, ScrollArea, String) {
        let edit = search(
            ui,
            body.with_max_y(body.top() + 36.),
            "combo-filter",
            &mut self.filter,
            hint,
        );
        if self.filter.len() > 512 {
            self.filter.clear();
        }
        let list = pane(ui, body.with_min_y(body.top() + 43.), ("combo-rows", hint));
        let mut scroll = ScrollArea::vertical().auto_shrink([false, false]);
        if edit.changed() {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        (list, scroll, self.filter.trim().to_ascii_lowercase())
    }

    fn pairs(&mut self, ui: &mut Ui, area: Rect, app: &Launcher, matrix: Arc<Matrix>) {
        if matrix.targets.is_empty() {
            line(
                ui,
                area,
                wording(
                    "没有可核验的正式版组合，请返回调整模组。",
                    "No supported releases. Adjust the selection.",
                ),
                14.,
                false,
                AMBER,
                Align::Center,
            );
            return;
        }
        let (mut list, scroll, term) = self.filtered(
            ui,
            area,
            wording("筛选 Minecraft 版本或加载器", "Filter Minecraft or loader"),
        );
        let choices: Vec<_> = matrix
            .targets
            .iter()
            .enumerate()
            .filter(|(_, target)| {
                term.is_empty()
                    || target.mc.to_ascii_lowercase().contains(&term)
                    || target.kind.id().contains(&term)
            })
            .collect();
        if choices.is_empty() {
            line(
                ui,
                list.max_rect(),
                tr("没有匹配的版本"),
                14.,
                false,
                MUTED,
                Align::Center,
            );
            return;
        }
        let mut picked = None;
        scroll.show_rows(&mut list, 57., choices.len(), |ui, range| {
            for index in range {
                let (position, target) = choices[index];
                let count = self.selected.len();
                let all = target.missing.is_empty();
                let tint = if all { MINT } else { AMBER };
                let title = format!(
                    "{}   ·   {}",
                    target.mc,
                    home::loader_title(target.kind.id())
                );
                // 每项缺失明确列名；可见区域不足时悬浮展示全表，后续复核仍逐项列出跳过项。
                let detail = if all {
                    wording("全部有适配正式版", "All mods have releases").to_owned()
                } else {
                    let names = target
                        .missing
                        .iter()
                        .map(|&index| self.selected[index].name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("{}  {names}", wording("缺少", "Missing:"))
                };
                let (_, slot) = ui.allocate_space(vec2(ui.available_width() - 8., 57.));
                let row = slot.shrink2(vec2(0., 2.));
                let response = hit(
                    ui,
                    row,
                    ("combo", &target.mc, target.kind),
                    &format!("{title}\n{detail}"),
                );
                list_row(
                    ui,
                    response.id,
                    row,
                    false,
                    response.hovered(),
                    response.has_focus(),
                );
                glyph(
                    ui,
                    loaders::picture(target.kind),
                    centered(row.left_center() + vec2(22., 0.), 25.),
                    TEXT,
                );
                let text = rect(row.left() + 47., row.top() + 2., row.width() - 145., 24.);
                middle_line(ui, text, &title, 16., true, TEXT);
                line(
                    ui,
                    text.translate(vec2(0., 23.)),
                    &detail,
                    13.,
                    false,
                    tint,
                    Align::Min,
                );
                let badge = row
                    .with_min_x(row.right() - 90.)
                    .with_max_x(row.right() - 34.);
                line(
                    ui,
                    badge,
                    &format!("{}/{count}", count - target.missing.len()),
                    14.,
                    true,
                    tint,
                    Align::Max,
                );
                glyph(
                    ui,
                    "forward",
                    centered(row.right_center() - vec2(15., 0.), 15.),
                    MUTED,
                );
                if response.clicked() {
                    picked = Some(position);
                }
            }
        });
        if let Some(position) = picked {
            self.start(
                app,
                wording("查询加载器构建", "Loading builds"),
                move |job| {
                    let builds = matrix.builds(position, job)?;
                    anyhow::ensure!(
                        !builds.entries.is_empty(),
                        "{}",
                        wording("没有可用加载器构建。", "No available loader build.")
                    );
                    Ok(Step::Builds(Arc::new(builds)))
                },
            );
        }
    }

    fn build_list(&mut self, ui: &mut Ui, area: Rect, app: &Launcher, builds: Arc<Builds>) {
        let (mut list, scroll, term) = self.filtered(ui, area, tr("筛选版本"));
        let choices: Vec<_> = builds
            .entries
            .iter()
            .enumerate()
            .filter(|(_, build)| {
                term.is_empty() || build.version.to_ascii_lowercase().contains(&term)
            })
            .collect();
        if choices.is_empty() {
            line(
                ui,
                list.max_rect(),
                tr("没有匹配的版本"),
                14.,
                false,
                MUTED,
                Align::Center,
            );
            return;
        }
        let mut picked = None;
        scroll.show_rows(&mut list, 43., choices.len(), |ui, range| {
            for index in range {
                let (position, build) = choices[index];
                let (_, slot) = ui.allocate_space(vec2(ui.available_width() - 8., 43.));
                let row = slot.shrink2(vec2(0., 2.));
                let response = hit(ui, row, ("mod-combo-build", &build.version), &build.version);
                list_row(
                    ui,
                    response.id,
                    row,
                    false,
                    response.hovered(),
                    response.has_focus(),
                );
                middle_line(
                    ui,
                    row.shrink2(vec2(12., 0.)).with_max_x(row.right() - 152.),
                    &build.version,
                    15.,
                    true,
                    TEXT,
                );
                if build.recommended || build.preview {
                    let tag = if build.recommended {
                        tr("推荐")
                    } else {
                        tr("预览版")
                    };
                    let tint = if build.recommended { MINT } else { AMBER };
                    line(
                        ui,
                        row.with_min_x(row.right() - 145.)
                            .with_max_x(row.right() - 35.),
                        tag,
                        13.,
                        true,
                        tint,
                        Align::Max,
                    );
                }
                glyph(
                    ui,
                    "forward",
                    centered(row.right_center() - vec2(15., 0.), 15.),
                    MUTED,
                );
                if response.clicked() {
                    picked = Some(position);
                }
            }
        });
        // 推荐标记只辅助选择，不自动跳过用户对具体构建、预览版的确认。
        if let Some(index) = picked {
            self.review(app, builds, index);
        }
    }

    fn summary(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        app: &Launcher,
        builds: &Builds,
        plan: Arc<Plan>,
    ) -> Action {
        let (mc, kind) = builds.pair();
        let roots = plan.original_count();
        let ready = plan.rows()[..roots]
            .iter()
            .filter(|row| row.status.included())
            .count();
        let added = plan.rows()[roots..]
            .iter()
            .filter(|row| row.status.included())
            .count();
        let busy = app.downloads_busy()
            || (app.lib.behavior().prepare_games
                && app.settings.removing()
                && game::installer_needs_java(mc, kind.id()));
        let changed = plan.dependencies() != app.lib.mod_preferences().dependencies;
        let summary = if changed {
            wording(
                "前置偏好已变，请重新检查。",
                "Dependency setting changed. Recheck.",
            )
            .to_owned()
        } else if busy {
            wording("请等待当前任务完成。", "Wait for the current task.").to_owned()
        } else if !plan.ready() {
            wording(
                "前置或冲突未解决，请调整选择。",
                "Resolve conflicts or missing dependencies.",
            )
            .to_owned()
        } else if crate::locale::english() {
            format!(
                "{ready}/{roots} mods  ·  {added} required  ·  {} skipped",
                roots - ready
            )
        } else {
            format!(
                "适配 {ready}/{roots}  ·  必需前置 {added}  ·  跳过 {}",
                roots - ready
            )
        };
        let note = area.with_max_y(area.top() + 28.);
        let tint = if ready < roots || busy || changed {
            AMBER
        } else {
            MINT
        };
        line(ui, note, &summary, 14., true, tint, Align::Min);
        ui.interact(note, ui.id().with("combo-notice"), Sense::hover())
            .on_hover_text(&summary);
        // 名称输入和操作按钮固定在底部。仅名称无效时额外留一行解释，表格保持独立滚动。
        let default = format!("Minecraft {mc} {}", home::loader_title(kind.id()));
        let valid = Instance::creation_name(&self.name, &default).is_ok();
        let bottom = area.with_min_y(area.bottom() - if valid { 38. } else { 62. });
        let action = rect(bottom.right() - 142., bottom.top(), 142., 36.);
        let mut name = pane(
            ui,
            bottom.with_max_x(action.left() - 10.),
            "mod-instance-name",
        );
        let mut valid = dialogs::instance_name_field(&mut name, &mut self.name, &default);
        // 极长粘贴最多保留一个超限字符，仍明确判为无效，不能静默裁成可提交的新名称。
        if self.name.len() > 1024 {
            self.name = self.name.chars().take(65).collect();
            valid = false;
        }
        let mut submit = pane(ui, action, "mod-submit");
        if !valid || busy || changed || !plan.ready() {
            submit.disable();
        }
        if btn(
            &submit,
            action,
            "download",
            wording("创建实例", "Create"),
            &summary,
            Tone::Primary,
        )
        .clicked()
            && let Ok(name) = Instance::creation_name(&self.name, &default)
        {
            return Action::Create(plan.request(name.to_owned()));
        }
        let viewport = area
            .with_min_y(note.bottom() + 4.)
            .with_max_y(bottom.top() - 7.);
        if !viewport.is_positive() {
            return Action::Stay;
        }
        let mut list = pane(ui, viewport, "mod-plan");
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(&mut list, 53., plan.rows().len(), |ui, range| {
                for index in range {
                    let item = &plan.rows()[index];
                    let (label, tint, detail) = match &item.status {
                        Status::Dependency => {
                            (wording("必需前置", "Required"), MINT, item.filename())
                        }
                        Status::Unavailable => (
                            wording("跳过", "Skipped"),
                            AMBER,
                            wording("无适配正式版", "No compatible release"),
                        ),
                        Status::Blocked(reason) | Status::Failed(reason) => {
                            (wording("受阻", "Blocked"), ERROR, reason.as_str())
                        }
                        _ => (wording("安装", "Install"), MINT, item.filename()),
                    };
                    let (_, row) = ui.allocate_space(vec2(ui.available_width() - 8., 53.));
                    let icon = item
                        .source()
                        .map_or("mods", |source| finder::platform(source).0);
                    glyph(
                        ui,
                        icon,
                        centered(row.left_center() + vec2(18., 0.), 20.),
                        TEXT,
                    );
                    let title = rect(row.left() + 38., row.top() + 3., row.width() - 138., 23.);
                    middle_line(ui, title, &item.name, 15., true, TEXT);
                    middle_line(
                        ui,
                        title.translate(vec2(0., 21.)),
                        detail,
                        13.,
                        false,
                        MUTED,
                    );
                    line(
                        ui,
                        row.with_min_x(row.right() - 92.).shrink2(vec2(5., 0.)),
                        label,
                        13.,
                        true,
                        tint,
                        Align::Max,
                    );
                    let response = ui
                        .interact(row, ui.id().with(("mod-file", index)), Sense::hover())
                        .on_hover_text(format!("{}\n{detail}", item.name));
                    row_highlight(
                        ui,
                        response.id,
                        row,
                        response.hovered(),
                        HOVER.gamma_multiply(0.25),
                    );
                }
            });
        Action::Stay
    }
}
