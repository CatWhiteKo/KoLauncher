//! 两个本地模组列表共用同一个方案面板。保存和切换始终覆盖整个实例，不受搜索词和分页影响。
use super::*;
use crate::locale::english;
use packs::managed::profiles::{Book, Edit, Preview};

fn label(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}

pub(super) struct Panel {
    target: Instance,
    loading: Option<Task<Book>>,
    book: Option<Book>,
    checking: Option<Task<Preview>>,
    plan: Option<Preview>,
    name: String,
    rename: Option<String>,
    confirm: Option<(String, bool)>,
    error: String,
}

pub(super) fn entry(
    ui: &Ui,
    area: Rect,
    item: &Instance,
    items: &[Item],
    panel: &mut Option<Panel>,
) {
    let name = label("模组方案", "Profiles");
    let compact = area.width() < 80.;
    if btn(
        ui,
        area,
        "settings",
        if compact { "" } else { name },
        if compact { name } else { "" },
        Tone::Tab,
    )
    .clicked()
    {
        *panel = Some(Panel::open(ui.ctx(), item, items));
    }
}

impl Panel {
    // 工具栏与命令面板共用同一份扫描结果，不从局部搜索结果构建方案。
    pub(super) fn open(ctx: &Context, item: &Instance, items: &[Item]) -> Self {
        let target = item.clone();
        let rows = items.to_owned();
        let loading = Task::start(ctx, "读取模组方案", move |_| {
            Book::load(&target, &rows)
        });
        Self {
            target: item.clone(),
            loading: Some(loading),
            book: None,
            checking: None,
            plan: None,
            name: String::new(),
            rename: None,
            confirm: None,
            error: String::new(),
        }
    }
}

// 选择方案只触发后台预览。真正的文件提交必须经过第二页的确认。
enum Choice {
    Preview(Option<String>),
    Edit(Edit),
    Apply,
    Close,
}

impl Panel {
    pub(super) fn show(&mut self, ctx: &Context, app: &mut Launcher, items: &[Item]) -> bool {
        if app.lib.instance(&self.target.id) != Some(&self.target) {
            app.warn("实例已变化，请重新打开模组方案。");
            return true;
        }
        if let Some(result) = Task::take(&mut self.loading) {
            match result {
                Ok(book) => {
                    self.book = Some(book);
                    self.name.clear();
                    self.rename = None;
                    self.confirm = None;
                }
                Err(error) => self.error = format!("{error:#}"),
            }
        }
        if let Some(result) = Task::take(&mut self.checking) {
            match result {
                Ok(plan) => self.plan = Some(plan),
                Err(error) => self.error = format!("{error:#}"),
            }
        }
        let mut choice = None;
        let writing = self.loading.is_some() && self.book.is_some();
        let modal = dialogs::modal("mod-profiles").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 76.).clamp(320., 600.));
            dialogs::heading(ui, "settings", label("模组方案", "Mod profiles"), MINT);
            let active = items.iter().filter(|v| v.enabled).count();
            let title = format!(
                "{}   ·   {} {active} / {}",
                self.target.label(),
                tr("已启用"),
                items.len()
            );
            ui.add(Label::new(title).truncate());
            if !self.error.is_empty() {
                ui.colored_label(ERROR, &self.error);
            }
            ui.separator();
            // 列表、方案预览和编辑确认共用同一标题。后台检查或写入不重新触发切页。
            liquid::page(ui, "mod-profile-view", (self.plan.is_some(), self.confirm.is_some()));
            let height = (ctx.content_rect().height() - 280.).clamp(90., 350.);
            if self.loading.is_some() || self.checking.is_some() {
                liquid::waiting(ui);
                if !writing && button(ui, "", tr("取消"), false).clicked() {
                    choice = Some(Choice::Close);
                }
            } else if let Some(plan) = &self.plan {
                let (apply, back) = preview(ui, plan, height);
                if apply {
                    choice = Some(Choice::Apply);
                } else if back {
                    self.plan = None;
                }
            } else if self.confirm.is_some() {
                choice = self.confirm_edit(ui);
            } else if self.book.is_some() {
                choice = self.list(ui, height);
            } else if button(ui, "", tr("关闭"), false).clicked() {
                choice = Some(Choice::Close);
            }
        });
        if modal.should_close() && !writing {
            return true;
        }
        let Some(choice) = choice else {
            return false;
        };
        if matches!(choice, Choice::Close) {
            return true;
        }
        if app.instance_busy(&self.target) {
            self.error = label(
                "请等待当前实例空闲。",
                "Wait for this instance to become idle.",
            )
            .into();
            return false;
        }
        self.error.clear();
        let target = self.target.clone();
        match choice {
            Choice::Preview(name) => {
                let book = self.book.as_ref().expect("已载入方案").clone();
                let rows = items.to_owned();
                self.checking = Some(Task::start(ctx, "检查模组方案", move |job| {
                    book.preview(&target, name, rows, job)
                }));
            }
            Choice::Edit(edit) => {
                let mut book = self.book.as_ref().expect("已载入方案").clone();
                self.loading = Some(Task::start(ctx, "更新模组方案", move |job| {
                    job.commit()?;
                    book.edit(&target, edit)?;
                    Ok(book)
                }));
            }
            Choice::Apply => {
                let plan = self.plan.take().expect("已完成方案预览");
                match app.apply_mod_profile(target, plan) {
                    Ok(()) => return true,
                    Err(error) => self.error = format!("{error:#}"),
                }
            }
            Choice::Close => return true,
        }
        false
    }

    fn confirm_edit(&mut self, ui: &mut Ui) -> Option<Choice> {
        let (name, remove) = self.confirm.as_ref()?;
        let text = if *remove {
            label(
                "移除此方案？已安装的模组和当前启用状态不会改变。",
                "Remove this profile? Installed files and enabled mods will stay unchanged.",
            )
        } else {
            label(
                "用当前启用的组合覆盖此方案？",
                "Replace this profile with the currently enabled mods?",
            )
        };
        ui.add(Label::new(name.as_str()).truncate());
        ui.colored_label(AMBER, text);
        let (apply, cancel) = ui
            .with_layout(Layout::right_to_left(Align::Center), |ui| {
                let key = if *remove { "trash" } else { "check" };
                (
                    button(ui, key, tr("确定"), true).clicked(),
                    button(ui, "", tr("取消"), false).clicked(),
                )
            })
            .inner;
        if apply {
            return Some(Choice::Edit(if *remove {
                Edit::Remove(name.clone())
            } else {
                Edit::Replace(name.clone())
            }));
        }
        if cancel {
            self.confirm = None;
            self.error.clear();
        }
        None
    }

    fn list(&mut self, ui: &mut Ui, height: f32) -> Option<Choice> {
        let mut choice = None;
        let book = self.book.as_ref().expect("已载入方案");
        // 组合的名称和实例路径互不关联。重命名复用同一输入框，避免双份草稿。
        let mut rename = None;
        ui.horizontal(|ui| {
            let editing = self.rename.is_some();
            let hint = if editing {
                label("新名称", "New name")
            } else {
                label("为当前组合命名", "Name the current selection")
            };
            let width = (ui.available_width() - 160.).max(100.);
            let field = ui.add_sized(
                [width, 34.],
                TextEdit::singleline(&mut self.name)
                    .char_limit(32)
                    .hint_text(hint),
            );
            let name = self.name.trim();
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let valid = !name.is_empty() && self.rename.as_deref() != Some(name);
            let text = if editing {
                label("改名", "Rename")
            } else {
                label("新建方案", "Create")
            };
            let create = ui
                .add_enabled_ui(valid, |ui| {
                    button(ui, if editing { "check" } else { "add" }, text, true)
                })
                .inner;
            if valid && (enter || create.clicked()) {
                choice = Some(Choice::Edit(match &self.rename {
                    Some(old) => Edit::Rename(old.clone(), name.to_owned()),
                    None => Edit::Create(name.to_owned()),
                }));
            }
            if editing && icon(ui, "close", tr("取消")).clicked() {
                self.rename = None;
                self.name.clear();
                self.error.clear();
            }
        });
        let rows: Vec<_> = book.entries().collect();
        if rows.is_empty() {
            ui.colored_label(
                MUTED,
                label(
                    "在模组列表调整启用状态后，可以新建多个组合。",
                    "Set up enabled mods in the list, then create a profile for each combination.",
                ),
            );
        }
        ScrollArea::vertical()
            .max_height(height)
            .show_rows(ui, 48., rows.len(), |ui, range| {
                for index in range {
                    let (name, count, current) = rows[index];
                    let (_, row) = ui.allocate_space(vec2(ui.available_width(), 48.));
                    let controls =
                        ui.new_child(UiBuilder::new().max_rect(row).id_salt(("profile", name)));
                    let main = row.with_max_x(row.right() - 116.);
                    let key = if current { "check" } else { "forward" };
                    let text = format!("{name}    ·    {count}");
                    let tone = if current { Tone::Active } else { Tone::Tab };
                    let tip = if current {
                        label("当前组合", "Current selection")
                    } else {
                        label("预览切换", "Preview changes")
                    };
                    if btn(
                        &controls,
                        main,
                        key,
                        &text,
                        &format!("{name}  ·  {tip}"),
                        tone,
                    )
                    .clicked()
                        && !current
                    {
                        choice = Some(Choice::Preview(Some(name.to_owned())));
                    }
                    let tool = |n: f32, key, tip| {
                        btn(
                            &controls,
                            centered(row.right_center() - vec2(18. + n * 38., 0.), 34.),
                            key,
                            "",
                            tip,
                            Tone::Tab,
                        )
                        .clicked()
                    };
                    if tool(2., "edit", label("重命名", "Rename")) {
                        rename = Some(name.to_owned());
                    }
                    if !current
                        && tool(
                            1.,
                            "refresh",
                            label("用当前组合覆盖", "Replace with current selection"),
                        )
                    {
                        self.confirm = Some((name.to_owned(), false));
                    }
                    if tool(0., "trash", label("移除方案", "Remove profile")) {
                        self.confirm = Some((name.to_owned(), true));
                    }
                }
            });
        if let Some(name) = rename {
            self.name.clone_from(&name);
            self.rename = Some(name);
            self.error.clear();
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if button(ui, "", tr("关闭"), false).clicked() {
                choice = Some(Choice::Close);
            }
            if book.can_undo()
                && button(
                    ui,
                    "reset",
                    label("撤回上次切换", "Undo last switch"),
                    false,
                )
                .clicked()
            {
                choice = Some(Choice::Preview(None));
            }
        });
        choice
    }
}

/// 把阻止切换的缺失与摘要变化排在最前面。依赖关系来自静态声明，保留玩家明确确认后继续的选择。
fn preview(ui: &mut Ui, plan: &Preview, height: f32) -> (bool, bool) {
    let name = plan
        .name
        .as_deref()
        .unwrap_or_else(|| label("撤回上次切换", "Undo last switch"));
    ui.add(Label::new(RichText::new(name).strong()).truncate());
    ui.label(format!(
        "{} {}   ·   {} {}",
        tr("启用"),
        plan.enable.len(),
        tr("禁用"),
        plan.disable.len()
    ));
    let groups = [
        (&plan.blocked, ERROR, label("无法切换", "Blocked")),
        (&plan.warnings, AMBER, tr("需检查")),
        (&plan.enable, MINT, tr("启用")),
        (&plan.disable, MUTED, tr("禁用")),
    ];
    // 大型整合包可能一次切换几百项。仅布局可见行，长文件名和完整诊断可以悬停查看。
    let total = groups.iter().map(|(rows, ..)| rows.len()).sum();
    ScrollArea::vertical()
        .id_salt(("profile-preview", &plan.name))
        .max_height(height)
        .show_rows(ui, 26., total, |ui, range| {
            let mut start = 0;
            for (rows, color, title) in groups {
                let end = start + rows.len();
                for i in range.start.max(start)..range.end.min(end) {
                    let text = &rows[i - start];
                    let (_, row) = ui.allocate_space(vec2(ui.available_width(), 26.));
                    line(
                        ui,
                        row.with_max_x(row.left() + 84.),
                        title,
                        14.,
                        true,
                        color,
                        Align::Min,
                    );
                    line(
                        ui,
                        row.with_min_x(row.left() + 90.),
                        text,
                        14.,
                        false,
                        TEXT,
                        Align::Min,
                    );
                    ui.interact(row, ui.id().with(("change", i)), Sense::hover())
                        .on_hover_text(text);
                }
                start = end;
            }
        });
    let action = if plan.warnings.is_empty() {
        label("确认切换", "Apply profile")
    } else {
        label("仍然切换", "Apply anyway")
    };
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let apply = plan.blocked.is_empty() && button(ui, "check", action, true).clicked();
        let back = button(ui, "back", tr("返回"), false).clicked();
        (apply, back)
    })
    .inner
}
