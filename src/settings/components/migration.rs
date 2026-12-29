//! 每次检查只绑定一组 Minecraft 版本与精确加载器构建。离开预览立即取消任务，结果不会串到下一次选择。
use super::*;
use crate::packs::migration::{Plan, Row, Status};

pub(super) struct Review {
    mc: String,
    loader: LoaderSelection,
    task: Option<Task<Plan>>,
    plan: Option<Plan>,
    error: String,
    tab: usize,
    query: String,
    draft: String,
    default_name: String,
}

impl Review {
    pub(super) fn start(
        ctx: &Context,
        item: &Instance,
        lib: &Library,
        mc: &str,
        loader: &LoaderSelection,
    ) -> Self {
        // 默认名在输入框展示，用户可直接覆盖。过长时改用与新建原版一致的简短标题。
        let label = loader_label(loader.kind.id()).0;
        let mut default_name = format!("{} · {mc} {label}", item.name);
        if Instance::validate_name(&default_name).is_err() {
            default_name = format!("Minecraft {mc} {label}");
        }
        let mut state = Self {
            mc: mc.into(),
            loader: loader.clone(),
            task: None,
            plan: None,
            error: String::new(),
            tab: 0,
            query: String::new(),
            draft: String::new(),
            default_name,
        };
        state.refresh(ctx, item, lib);
        state
    }

    fn refresh(&mut self, ctx: &Context, item: &Instance, lib: &Library) {
        let root = lib.root.clone();
        let source = item.clone();
        let dependencies = lib.mod_preferences().dependencies;
        let mc = self.mc.clone();
        let loader = self.loader.clone();
        self.plan = None;
        self.error.clear();
        self.tab = 0;
        // 使用主库的下载来源与并发设置，识别和解析在工作线程完成，不在绘制期间遍历 JAR。
        let job = Job::with_download_settings(
            ctx,
            "检查模组迁移",
            lib.download_limits(),
            lib.download_sources(),
        );
        self.task = Some(Task::spawn(job, move |job| {
            Plan::check(&root, source, mc, loader, dependencies, job)
        }));
        ctx.request_repaint();
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        head: Rect,
        item: &Instance,
        busy: bool,
        lib: &Library,
    ) -> Option<Action> {
        if let Some(result) = Task::take(&mut self.task) {
            match result {
                Ok(plan) => self.plan = Some(plan),
                Err(error) => {
                    eprintln!("检查模组迁移失败，{error:#}");
                    self.error = format!("{error:#}");
                }
            }
        }
        // 目标版本与构建一直可见。长构建号从中间省略，悬停可核对完整值。
        let label = loader_label(self.loader.kind.id()).0;
        let mut target = format!("{}  ·  {label} {}", self.mc, self.loader.version);
        // 额外组件不是原实例的迁移行，直接在目标构建旁展示官网文件名，刷新也沿用同一选择。
        if let Some(file) = &self.loader.optifine {
            target.push_str(&format!("  ·  {file}"));
        }
        let field = rect(
            head.left() + 170.,
            head.top(),
            (head.width() - 214.).max(0.),
            head.height(),
        );
        if widgets::path_line(ui, field, &target, 14., MINT) {
            ui.interact(field, ui.id().with("migration-target"), Sense::hover())
                .on_hover_text(&target);
        }
        if widgets::tool(
            ui,
            centered(head.right_center() - vec2(17., 0.), 33.),
            "refresh",
            "重新检查模组适配",
            Tone::Tab,
            self.task.is_none() && !busy,
        ) {
            // 手动重查时废弃短时目录结果，保留已校验的下载缓存。
            crate::packs::refresh();
            self.refresh(ui.ctx(), item, lib);
        }
        if let Some(task) = &self.task {
            let progress = task.job.snapshot();
            let area = ui.available_rect_before_wrap();
            let width = (area.width() - 32.).clamp(0., 360.);
            let bar = Rect::from_center_size(area.center() + vec2(0., 15.), vec2(width, 4.));
            let ratio = (progress.total > 0).then(|| progress.done as f32 / progress.total as f32);
            widgets::progress(ui, "migration-progress", bar, ratio);
            let phase = if progress.total > 0 {
                format!("{}   {}/{}", progress.phase, progress.done, progress.total)
            } else {
                progress.phase
            };
            line(
                ui,
                rect(bar.left(), bar.top() - 42., width, 34.),
                &phase,
                14.,
                false,
                MUTED,
                Align::Center,
            );
            return None;
        }
        let Some(plan) = &self.plan else {
            let area = ui.available_rect_before_wrap().shrink(12.);
            line(ui, area, &self.error, 14., false, ERROR, Align::Center);
            ui.interact(area, ui.id().with("migration-error"), Sense::hover())
                .on_hover_text(&self.error);
            return None;
        };
        if plan.original_count() == 0 {
            line(
                ui,
                ui.available_rect_before_wrap(),
                "原实例中没有可检查的模组文件",
                15.,
                false,
                MUTED,
                Align::Center,
            );
            return None;
        }

        // 分母只统计原文件。新前置单列，防止安装数量被误当成适配百分比。
        let total = plan.original_count();
        let ready = plan.rows()[..total]
            .iter()
            .filter(|r| r.status.included())
            .count();
        let added = plan.rows()[total..]
            .iter()
            .filter(|r| r.status.included())
            .count();
        let skipped = plan.rows().len() - ready - added;
        let previous = self.tab;
        widgets::tabs(
            ui,
            &[
                ("mods", "全部"),
                ("check", &format!("可迁移 {ready}/{total}")),
                ("add", &format!("新增前置 {added}")),
                ("notice", &format!("未纳入 {skipped}")),
            ],
            &mut self.tab,
        );

        // 名称、别名、中文拼音、标签、作者和新旧文件名均在本地匹配，不会触发第二次联网。
        let search = widgets::slot(ui, 33.);
        let changed = design::search(
            ui,
            search,
            "migration-search",
            &mut self.query,
            "搜索模组、标签或文件名",
        )
        .changed();
        let query = self.query.trim().to_lowercase();
        ui.add_space(5.);
        // 底部操作区固定，不随列表长度滚动。输入框、说明和操作按钮各有独立裁剪范围。
        let remaining = ui.available_rect_before_wrap();
        let footer = rect(
            remaining.left(),
            remaining.bottom() - 79.,
            (remaining.width() - 8.).max(0.),
            79.,
        );
        let list_area =
            Rect::from_min_max(remaining.min, pos2(remaining.right(), footer.top() - 6.));
        if list_area.is_positive() {
            let mut list = widgets::pane(ui, list_area, "migration-files");
            list.spacing_mut().item_spacing.y = 0.;
            let shown: Vec<_> = plan
                .rows()
                .iter()
                .enumerate()
                .filter(|(_, row)| query.is_empty() || row.search.contains(&query))
                .filter(|(i, row)| match self.tab {
                    1 => *i < total && row.status.included(),
                    2 => *i >= total && row.status.included(),
                    3 => !row.status.included(),
                    _ => true,
                })
                .collect();
            if shown.is_empty() {
                line(
                    &list,
                    list_area,
                    if query.is_empty() {
                        "此分类下没有模组"
                    } else {
                        "没有匹配的模组"
                    },
                    14.,
                    false,
                    MUTED,
                    Align::Center,
                );
            } else {
                let mut scroll = ScrollArea::vertical()
                    .id_salt("migration-results")
                    .auto_shrink([false, false]);
                if previous != self.tab || changed {
                    scroll = scroll.vertical_scroll_offset(0.);
                }
                scroll.show_rows(&mut list, 55., shown.len(), |ui, range| {
                    for i in range {
                        let (id, row) = shown[i];
                        result_row(ui, id, row);
                    }
                });
            }
        }
        ui.painter()
            .hline(footer.x_range(), footer.top(), Stroke::new(1_f32, DIVIDER));
        let action = rect(footer.right() - 144., footer.bottom() - 41., 144., 37.);
        let input = rect(
            footer.left(),
            action.top(),
            (action.left() - footer.left() - 12.).max(0.),
            action.height(),
        );
        let id = ui.id().with("migration-instance-name");
        let heat = design::liquid::field(ui, id, input, ui.memory(|m| m.has_focus(id)));
        glyph(
            ui,
            "edit",
            centered(input.left_center() + vec2(19., -heat), 17.),
            design::liquid::mix(MUTED, MINT, heat),
        );
        let edit = Rect::from_min_max(input.min + vec2(34., 2.), input.max - vec2(10., 2.));
        ui.place(
            edit,
            TextEdit::singleline(&mut self.draft)
                .id(id)
                .font(design::face(14., false))
                .hint_text(self.default_name.as_str())
                .frame(false)
                .margin(Margin::ZERO)
                .vertical_align(Align::Center)
                .desired_width(edit.width()),
        )
        .on_hover_text("新实例名称，留空使用提示中的名称");
        let title = Instance::creation_name(&self.draft, &self.default_name);
        let (note, tint) = match &title {
            Err(error) => (error.to_string(), ERROR),
            Ok(_) if ready == 0 => (
                "没有可迁移的模组，请返回选择其他版本或加载器。".into(),
                AMBER,
            ),
            Ok(_) => (
                format!(
                    "仅迁移适配的正式版 · 跳过 {} 个原文件 · 不复制存档或配置",
                    total - ready
                ),
                if ready < total { AMBER } else { MUTED },
            ),
        };
        let info = rect(footer.left(), footer.top() + 2., footer.width(), 31.);
        line(ui, info, &note, 13., false, tint, Align::Min);
        ui.interact(info, id.with("summary"), Sense::hover())
            .on_hover_text(format!(
                "{note}\n平台标记的适配不能保证组合可运行。新实例首次启动时准备游戏和加载器。"
            ));
        let mut submit = widgets::pane(ui, action, "migration-submit");
        if busy || ready == 0 || title.is_err() {
            submit.disable();
        }
        if btn(
            &submit,
            action,
            "copy",
            "创建新实例",
            "按完整计划迁移，筛选仅影响显示。原实例保持不变。",
            Tone::Primary,
        )
        .clicked()
        {
            let name = title.ok()?.to_owned();
            return Some(Action::Migrate(self.plan.take()?.request(name)));
        }
        None
    }
}

/// 结果行只做展示，详细原因与完整文件名在悬停时展现，不要求逐个打开弹窗。
fn result_row(ui: &mut Ui, id: usize, row: &Row) {
    let (label, icon, tint, detail) = match &row.status {
        Status::Copy => ("复用原件", "copy", MINT, row.filename()),
        Status::Download => ("下载适配版", "download", MINT, row.filename()),
        Status::Dependency => ("新增前置", "add", MINT, row.filename()),
        Status::Locked => ("已锁定", "mod-lock", AMBER, "保持原锁，不迁移此文件"),
        Status::Unknown => ("无法识别", "notice", AMBER, "Modrinth 未收录此文件的摘要"),
        Status::Unavailable => (
            "暂无适配",
            "notice",
            AMBER,
            "目标版本与加载器下没有可安装的正式版",
        ),
        Status::Failed(reason) => ("查询失败", "notice", ERROR, reason.as_str()),
        Status::Blocked(reason) => ("无法迁移", "notice", AMBER, reason.as_str()),
    };
    let area = widgets::slot(ui, 55.);
    let disabled = if row.enabled { "" } else { " · 已禁用" };
    let mut tip = format!("{}{disabled}", row.name);
    if !row.current.is_empty() {
        tip.push_str(&format!("\n原文件  {}", row.current));
    }
    if !row.filename().is_empty() {
        tip.push_str(&format!("\n目标文件  {}", row.filename()));
    }
    if !row.status.included() {
        tip.push_str(&format!("\n{detail}"));
    }
    let hover = ui
        .interact(area, ui.id().with(("migration-item", id)), Sense::hover())
        .on_hover_text(tip);
    design::row_highlight(ui, hover.id, area, hover.hovered(), HOVER);
    glyph(
        ui,
        icon,
        centered(area.left_center() + vec2(16., 0.), 17.),
        tint,
    );
    let label_width = (area.width() * 0.3).min(106.);
    let body = (area.width() - label_width - 52.).max(0.);
    let title = rect(area.left() + 35., area.top() + 3., body, 25.);
    line(
        ui,
        title,
        &format!("{}{disabled}", row.name),
        15.,
        true,
        if row.enabled { TEXT } else { MUTED },
        Align::Min,
    );
    let subtitle = rect(title.left(), area.top() + 28., body, 22.);
    if row.status.included() {
        widgets::path_line(ui, subtitle, detail, 13., MUTED);
    } else {
        line(ui, subtitle, detail, 13., false, MUTED, Align::Min);
    }
    line(
        ui,
        rect(
            area.right() - label_width - 8.,
            area.top(),
            label_width,
            55.,
        ),
        label,
        14.,
        false,
        tint,
        Align::Max,
    );
    ui.painter()
        .hline(area.x_range(), area.bottom(), Stroke::new(1_f32, DIVIDER));
}
