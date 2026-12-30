//! 每次检查只绑定一组 Minecraft 版本与精确加载器构建。离开预览立即取消任务，结果不会串到下一次选择。
use super::*;
use crate::packs::migration::{Choice, Finder, Plan, Row, Status, wording};
use std::sync::Arc;

pub(super) struct Review {
    mc: String,
    loader: LoaderSelection,
    task: Option<Task<Plan>>,
    plan: Option<Arc<Plan>>,
    // 替代选择只绑定当前只读计划的一行；任务失败或取消时仍可返回上一份有效结果。
    replacing: Option<(usize, Finder)>,
    reveal: Option<usize>,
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
            replacing: None,
            reveal: None,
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
        self.replacing = None;
        self.reveal = None;
        self.error.clear();
        self.tab = 0;
        // 使用主库的下载来源与并发设置，识别和解析在工作线程完成，不在绘制期间遍历 JAR。
        let job = Job::with_download_settings(
            ctx,
            wording("检查模组迁移", "Checking migration"),
            lib.download_limits(),
            lib.download_sources(),
        );
        self.task = Some(Task::spawn(job, move |job| {
            Plan::check(&root, source, mc, loader, dependencies, job)
        }));
        ctx.request_repaint();
    }

    /// 不把原文件名、别名或本地搜索框内容作为平台搜索词。用户在独立选择器内主动查询。
    fn replacement(&mut self, ui: &mut Ui, item: &Instance, busy: bool, lib: &Library) {
        let Some((index, finder)) = &mut self.replacing else { return };
        let index = *index;
        let Some(plan) = self.plan.clone() else { return };
        let row = &plan.rows()[index];
        let top = widgets::slot(ui, 36.);
        let undo = centered(top.right_center() - vec2(17., 0.), 33.);
        let label = format!("{}  ·  {}", wording("选择替代项目", "Replace"), row.name);
        let text = if self.error.is_empty() { &label } else { &self.error };
        let color = if self.error.is_empty() { TEXT } else { ERROR };
        let field = top.with_max_x(undo.left() - 8.);
        if widgets::path_line(ui, field, text, 14., color) {
            ui.interact(field, ui.id().with("replacement-title"), Sense::hover()).on_hover_text(text);
        }
        let reset = row.replacement.is_some() && widgets::tool(
            ui, undo, "reset", wording("撤销替代，重新检查前置", "Undo replacement and recheck"),
            Tone::Tab, !busy,
        );
        // 搜索只缩小候选范围，点击后仍需根据这份目标版本和加载器核对真实发布。
        let mut area = ui.available_rect_before_wrap();
        area.min.y += 4.;
        area.max.x -= 8.;
        let mut body = widgets::pane(ui, area, ("replacement", index));
        if busy {
            body.disable();
        }
        let choice = finder.show(&mut body, area, lib, &[], Some((&self.mc, self.loader.kind.id())));
        if busy || (!reset && choice.is_none()) {
            return;
        }
        finder.cancel_pending();
        let choice: Option<Choice> = if reset { None } else { choice };
        self.error.clear();
        let root = lib.root.clone();
        let source = item.clone();
        let dependencies = lib.mod_preferences().dependencies;
        let job = Job::with_download_settings(
            ui.ctx(), wording("复核替代与前置", "Checking replacement and dependencies"),
            lib.download_limits(), lib.download_sources(),
        );
        self.task = Some(Task::spawn(job, move |job| {
            plan.replace(&root, &source, index, choice, dependencies, job)
        }));
        ui.ctx().request_repaint();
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
                Ok(plan) => {
                    // 替代成功后行可能从“未纳入”移到了“可迁移”，回到全部并定位原行方便复核。
                    if let Some((index, _)) = self.replacing.take() {
                        self.tab = 0;
                        self.query.clear();
                        self.reveal = Some(index);
                    }
                    self.error.clear();
                    self.plan = Some(Arc::new(plan));
                }
                Err(error) => {
                    eprintln!("检查模组迁移失败，{error:#}");
                    self.error = error.to_string();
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
        let tool = centered(head.right_center() - vec2(17., 0.), 33.);
        if self.task.is_some() || self.replacing.is_some() {
            // 替代检索有自己的一层关闭入口；仅取消复核时保留选择器与原计划，未提交任何文件。
            let tip = if self.task.is_some() {
                wording("取消检查", "Cancel check")
            } else {
                wording("返回迁移计划", "Back to migration plan")
            };
            if widgets::tool(ui, tool, "close", tip, Tone::Tab, true) {
                if self.task.take().is_none() {
                    self.replacing = None;
                }
                self.error = if self.plan.is_none() {
                    wording("已取消检查，刷新可重试。", "Check cancelled. Refresh to retry.").into()
                } else { String::new() };
                ui.ctx().request_repaint();
                return None;
            }
        } else if widgets::tool(ui, tool, "refresh",
            wording("重查原模组并清空本次替代选择", "Recheck original mods and reset replacements"), Tone::Tab, !busy)
        {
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
        if self.replacing.is_some() {
            self.replacement(ui, item, busy, lib);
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
                wording("原实例中没有可检查的模组文件", "No mods in this instance"),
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
        let included = format!("{} {ready}/{total}", wording("可迁移", "Ready"));
        let dependencies = format!("{} {added}", wording("新增前置", "Required"));
        let excluded = format!("{} {skipped}", wording("未纳入", "Skipped"));
        let tabs = [
            ("mods", wording("全部", "All")),
            ("check", included.as_str()),
            ("add", dependencies.as_str()),
            ("notice", excluded.as_str()),
        ];
        // 矮窗缩为图标导航，与筛选并排，始终为替代行与实例名称保留可用空间。
        let short = ui.available_height() < 248.;
        let search = if short {
            let track = widgets::slot(ui, 40.);
            let tabs_area = track.with_max_x(track.left() + (track.width() * 0.45).min(178.));
            if let Some(next) = widgets::tab_strip(ui, tabs_area, &tabs, self.tab) {
                self.tab = next;
            }
            track.with_min_x(tabs_area.right() + 8.).shrink2(vec2(0., 3.))
        } else {
            widgets::tabs(ui, &tabs, &mut self.tab);
            widgets::slot(ui, 33.)
        };

        // 名称、别名、中文拼音、标签、作者和新旧文件名均在本地匹配，不会触发第二次联网。
        let changed = design::search(
            ui,
            search,
            "migration-search",
            &mut self.query,
            wording("搜索模组、标签或文件名", "Search mods, tags or files"),
        )
        .changed();
        if self.query.len() > 1024 {
            self.query.clear();
        }
        let query = self.query.trim().to_lowercase();
        ui.add_space(5.);
        // 底部操作区固定，不随列表长度滚动。输入框、说明和操作按钮各有独立裁剪范围。
        let remaining = ui.available_rect_before_wrap();
        let height = if short { 46. } else { 79. };
        let footer = rect(
            remaining.left(),
            remaining.bottom() - height,
            (remaining.width() - 8.).max(0.),
            height,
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
                .filter(|(_, row)| row.matches_query(&query))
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
                        wording("此分类下没有模组", "No mods in this category")
                    } else {
                        wording("没有匹配的模组", "No matching mods")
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
                if let Some(index) = self.reveal.take() {
                    scroll = scroll.vertical_scroll_offset(
                        (55. * (index as f32 + 0.5) - list_area.height() * 0.5).max(0.),
                    );
                } else if previous != self.tab || changed {
                    scroll = scroll.vertical_scroll_offset(0.);
                }
                scroll.show_rows(&mut list, 55., shown.len(), |ui, range| {
                    for i in range {
                        let (id, row) = shown[i];
                        if result_row(ui, id, row, !busy) {
                            self.replacing = Some((id, Finder::default()));
                            self.error.clear();
                            ui.ctx().request_repaint();
                        }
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
                .char_limit(65)
                .font(design::face(14., false))
                .hint_text(self.default_name.as_str())
                .frame(false)
                .margin(Margin::ZERO)
                .vertical_align(Align::Center)
                .desired_width(edit.width()),
        )
        .on_hover_text(wording("新实例名称，留空使用提示中的名称", "Leave blank to use the suggested name"));
        let title = Instance::creation_name(&self.draft, &self.default_name);
        let changed = plan.dependencies() != lib.mod_preferences().dependencies;
        let (note, tint) = match &title {
            Err(error) => (error.to_string(), ERROR),
            Ok(_) if changed => (wording("前置偏好已变化，请重新检查。", "Dependency settings changed. Recheck.").into(), AMBER),
            Ok(_) if !plan.ready() && plan.rows().iter().any(|row| row.replacement.is_some()) => (
                wording("替代项目受阻，请更换或撤销。", "Change or undo blocked replacements.").into(), AMBER,
            ),
            Ok(_) if ready == 0 => (
                wording("没有可迁移的模组，可为暂无适配的项目指定替代。", "No ready mods. Choose replacements for unavailable projects.").into(),
                AMBER,
            ),
            Ok(_) => (
                if crate::locale::english() {
                    format!("Releases only · {} original files skipped · No saves or configs", total - ready)
                } else {
                    format!("仅迁移适配的正式版 · 跳过 {} 个原文件 · 不复制存档或配置", total - ready)
                },
                if ready < total { AMBER } else { MUTED },
            ),
        };
        let tip = format!("{note}\n{}", wording(
            "按整份计划迁移，筛选仅影响显示。原实例保持不变，新实例首启时准备游戏。",
            "Filters only change this view. The original stays intact. Game files are prepared on first launch.",
        ));
        if !short {
            let info = rect(footer.left(), footer.top() + 2., footer.width(), 31.);
            line(ui, info, &note, 13., false, tint, Align::Min);
            ui.interact(info, id.with("summary"), Sense::hover()).on_hover_text(&tip);
        }
        let mut submit = widgets::pane(ui, action, "migration-submit");
        if busy || changed || !plan.ready() || title.is_err() || self.replacing.is_some() {
            submit.disable();
        }
        if btn(
            &submit,
            action,
            "copy",
            wording("创建新实例", "Create new"),
            &tip,
            Tone::Primary,
        )
        .on_disabled_hover_text(&tip)
        .clicked()
        {
            let name = title.ok()?.to_owned();
            return Some(Action::Migrate(self.plan.take()?.request(name)));
        }
        None
    }
}

/// 只有真实无适配的原行和已选替代品可以整行点击。锁定、查询失败及依赖行都保持只读。
fn result_row(ui: &mut Ui, id: usize, row: &Row, editable: bool) -> bool {
    let replaceable = row.replaceable();
    let (label, icon, tint, detail) = match &row.status {
        Status::Copy => (wording("复用原件", "Reuse"), "copy", MINT, row.filename()),
        Status::Download if row.replacement.is_some() =>
            (wording("已替代", "Replaced"), "area-swap", MINT, row.filename()),
        Status::Download => (wording("下载适配版", "Download"), "download", MINT, row.filename()),
        Status::Dependency => (wording("新增前置", "Required"), "add", MINT, row.filename()),
        Status::Locked => (wording("已锁定", "Locked"), "mod-lock", AMBER,
            wording("保持原锁，不迁移此文件", "Locked file excluded")),
        Status::Unknown => (wording("无法识别", "Unknown"), "notice", AMBER,
            wording("Modrinth 未收录此文件的摘要", "No Modrinth match for this file")),
        Status::Unavailable if replaceable => (
            wording("指定替代", "Replace"), "area-swap", MINT,
            wording("暂无适配的正式版", "No compatible release"),
        ),
        Status::Unavailable => (
            wording("暂无适配", "Unavailable"),
            "notice",
            AMBER,
            wording("目标版本与加载器下没有可安装的正式版", "No compatible release"),
        ),
        Status::Failed(reason) => (wording("查询失败", "Failed"), "notice", ERROR, reason.as_str()),
        Status::Blocked(reason) => (wording("无法迁移", "Blocked"), "notice", AMBER, reason.as_str()),
    };
    let area = widgets::slot(ui, 55.);
    let disabled = if row.enabled { "" } else { wording(" · 已禁用", " · Disabled") };
    let mut tip = format!("{}{disabled}", row.name);
    if !row.current.is_empty() {
        tip.push_str(&format!("\n{}  {}", wording("原文件", "Original"), row.current));
    }
    if let Some(choice) = &row.replacement {
        tip.push_str(&format!("\n{}  {} · {:?} · {}", wording("替代项目", "Replacement"),
            choice.name, choice.source, choice.id));
    }
    if !row.filename().is_empty() {
        tip.push_str(&format!("\n{}  {}", wording("目标文件", "Target"), row.filename()));
    }
    if !row.status.included() {
        tip.push_str(&format!("\n{detail}"));
    }
    let hover = if replaceable && editable {
        tip.push_str(wording("\n选择其他项目或撤销替代", "\nChoose a substitute or undo replacement"));
        hit(ui, area, ("migration-replace", id, &row.current), &tip)
    } else {
        ui.interact(area, ui.id().with(("migration-item", id)), Sense::hover()).on_hover_text(tip)
    };
    design::row_highlight(ui, hover.id, area, hover.hovered() || hover.has_focus(), HOVER);
    glyph(
        ui,
        icon,
        centered(area.left_center() + vec2(16., 0.), 17.),
        tint,
    );
    let label_width = (area.width() * 0.3).min(106.);
    let arrow = if replaceable { 23. } else { 0. };
    let body = (area.width() - label_width - 52. - arrow).max(0.);
    let title = rect(area.left() + 35., area.top() + 3., body, 25.);
    // 原名和替代名各有独立的省略范围，不让长项目名盖住替代目标或动作图标。
    let original = format!("{}{disabled}", row.name);
    let color = if row.enabled { TEXT } else { MUTED };
    if let Some(choice) = &row.replacement {
        let split = title.center();
        design::middle_line(ui, title.with_max_x(split.x - 10.), &original, 14., true, color);
        glyph(ui, "forward", centered(split, 13.), MUTED);
        design::middle_line(ui, title.with_min_x(split.x + 10.), &choice.name, 14., true, tint);
    } else {
        design::middle_line(ui, title, &original, 15., true, color);
    }
    let subtitle = rect(title.left(), area.top() + 28., body, 22.);
    if row.status.included() {
        widgets::path_line(ui, subtitle, detail, 13., MUTED);
    } else {
        line(ui, subtitle, detail, 13., false, MUTED, Align::Min);
    }
    line(
        ui,
        rect(
            area.right() - label_width - 8. - arrow,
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
    if replaceable {
        glyph(ui, "forward", centered(area.right_center() - vec2(13., 0.), 15.), tint);
    }
    ui.painter()
        .hline(area.x_range(), area.bottom(), Stroke::new(1_f32, DIVIDER));
    hover.clicked() && editable && replaceable
}
