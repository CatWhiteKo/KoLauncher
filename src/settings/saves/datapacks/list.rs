//! 同一模态窗口承载本地列表、复制来源、在线版本和风险确认，避免多层弹窗遮住目标世界。
use super::*;
use egui::{Key, Response, pos2};

/// 只有可能影响世界数据或覆盖关系的切换需要二次决策。普通开关和顺序操作即时提交。
pub(super) fn needs_confirmation(model: &Model, edit: Edit) -> bool {
    let risky = |i: usize| {
        let row = &model.rows[i];
        !row.warnings.is_empty()
            || row
                .info
                .as_ref()
                .is_ok_and(|info| info.compatible.is_none())
    };
    match edit {
        Edit::Switch(i, false) => model.rows[i]
            .info
            .as_ref()
            .map_or(true, |info| info.terrain),
        Edit::Switch(i, true) => risky(i),
        Edit::Move(a, b) => risky(a) || risky(b),
        Edit::Install(_) => true,
    }
}

/// 工具栏和列表项分配自己的裁剪区。长项目名、版本名与错误说明都不挤占右侧操作位。
fn text_row(
    ui: &Ui,
    row: Rect,
    width: f32,
    title: &str,
    sub: &str,
    color: egui::Color32,
    hint: &str,
) -> Response {
    let text = Rect::from_min_max(
        row.min,
        pos2((row.right() - width).max(row.left()), row.bottom()),
    );
    let r = design::hit(ui, text, "pack-row", hint);
    design::row_highlight(ui, r.id, row, r.hovered(), design::HOVER);
    line(
        ui,
        rect(text.left() + 6., text.top() + 3., text.width() - 12., 25.),
        title,
        15.,
        true,
        TEXT,
        Align::Min,
    );
    line(
        ui,
        rect(text.left() + 6., text.top() + 29., text.width() - 12., 23.),
        sub,
        13.,
        false,
        color,
        Align::Min,
    );
    r
}

fn list(key: impl std::hash::Hash, height: f32) -> ScrollArea {
    ScrollArea::vertical()
        .id_salt(key)
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, false])
}

fn empty(ui: &mut Ui, height: f32, caption: &str) {
    let area = widgets::slot(ui, height);
    super::super::empty(ui, area, "package", caption);
}

fn detail(info: &Info) -> String {
    let status = match info.compatible {
        Some(true) => tr("格式匹配"),
        Some(false) => tr("格式不匹配"),
        None => tr("未核验"),
    };
    let mut value = format!("{status} {} ", info.format);
    if !info.description.is_empty() {
        value.push_str(&format!("  ·   {}", info.description));
    }
    value
}

impl Panel {
    pub(super) fn installed(
        &mut self,
        ui: &mut Ui,
        model: &Model,
        height: f32,
        action: &mut Option<Action>,
    ) {
        // 工具条窄时把搜索框独占一行，始终保留所有数据来源与刷新入口。
        let narrow = ui.available_width() < 405.;
        let bar = widgets::slot(ui, 34.);
        let mut field = bar;
        if !narrow {
            field.max.x -= 205.;
        }
        design::search(
            ui,
            field,
            "filter-datapacks",
            &mut self.local,
            tr("搜索文件、描述或命名空间"),
        );
        let buttons = if narrow { widgets::slot(ui, 34.) } else { bar };
        if tool(ui, buttons, 4, "upload", tr("从 ZIP 导入"), true) {
            *action = Some(Action::Pick(false));
        }
        if tool(ui, buttons, 3, "copy", tr("从其他世界或实例共享目录复制"), true) {
            *action = Some(Action::Copy);
        }
        if tool(ui, buttons, 2, "globe", tr("从 Modrinth 下载"), true) {
            *action = Some(Action::Search(self.query.clone(), 0));
        }
        if tool(ui, buttons, 1, "folder", tr("打开世界的数据包目录"), true) {
            *action = Some(Action::Folder);
        }
        if tool(ui, buttons, 0, "refresh", tr("重新读取世界与数据包"), true) {
            *action = Some(Action::Refresh);
        }
        if !model.notice.is_empty() {
            ui.add(Label::new(RichText::new(&model.notice).color(AMBER)).truncate())
                .on_hover_text(&model.notice);
        }
        let query = self.local.trim().to_lowercase();
        let visible: Vec<_> = model
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                query.is_empty()
                    || row.name.to_lowercase().contains(&query)
                    || row.info.as_ref().is_ok_and(|info| {
                        info.description.to_lowercase().contains(&query)
                            || info.namespaces.iter().any(|s| s.contains(&query))
                    })
            })
            .collect();
        let height = if narrow { height - 40. } else { height };
        if visible.is_empty() {
            empty(
                ui,
                height,
                if query.is_empty() {
                    tr("此世界还没有本地数据包")
                } else {
                    tr("没有匹配的数据包")
                },
            );
            return;
        }
        list("installed", height).show_rows(ui, 56., visible.len(), |ui, range| {
            for i in range {
                let (index, row) = visible[i];
                let area = widgets::slot(ui, 56.);
                let mut child = widgets::pane(ui, area, ("datapack", &row.name));
                let ui = &mut child;
                let active = row.enabled == Some(true);
                let can_enable = row.info.is_ok();
                let status = match row.enabled {
                    Some(true) => format!("{} {}", tr("优先级"), index + 1),
                    Some(false) => tr("已停用").to_owned(),
                    None => tr("待游戏识别").to_owned(),
                };
                let detail = match &row.info {
                    Ok(info) => detail(info),
                    Err(_) => tr("无法验证数据包").to_owned(),
                };
                let caption = row.warnings.first().unwrap_or(&detail);
                let hint = format!("{}\n{}\n{}", row.name, detail, row.warnings.join("\n"));
                let color = if row.info.is_err() {
                    ERROR
                } else if !row.warnings.is_empty() {
                    AMBER
                } else if active {
                    MINT
                } else {
                    MUTED
                };
                let reorder = active && model.active > 1 && query.is_empty();
                let width = if reorder {
                    132.
                } else if row.enabled.is_none() {
                    92.
                } else {
                    52.
                };
                let response = text_row(
                    ui,
                    area,
                    width,
                    &row.name,
                    &format!("{status}   ·   {caption}"),
                    color,
                    hint.trim(),
                );
                // 点击标题或开关切换同一状态。未记录的文件另给明确停用入口，以免下次自动加载。
                let switch =
                    Rect::from_center_size(area.right_center() - vec2(24., 0.), vec2(36., 20.));
                let can_toggle = active || can_enable;
                let tip = if active {
                    tr("停用数据包")
                } else if can_enable {
                    tr("启用并设为最高优先级")
                } else {
                    tr("数据包无效")
                };
                let toggle = design::hit(ui, switch.expand(5.), "enabled", tip);
                design::paint_switch(ui, toggle.id, switch, active, can_toggle && ui.is_enabled());
                if (response.clicked() || toggle.clicked()) && can_toggle {
                    *action = Some(Action::Change(Edit::Switch(index, !active)));
                }
                let mut controls = area;
                controls.max.x -= 50.;
                if row.enabled.is_none()
                    && tool(
                        ui,
                        controls,
                        0,
                        "unwear",
                        tr("明确停用，避免下次自动加载"),
                        true,
                    )
                {
                    *action = Some(Action::Change(Edit::Switch(index, false)));
                }
                if reorder {
                    if tool(
                        ui,
                        controls,
                        1,
                        "up",
                        tr("提高优先级，晚于下方数据包加载"),
                        index > 0,
                    ) {
                        *action = Some(Action::Change(Edit::Move(index, index - 1)));
                    }
                    if tool(
                        ui,
                        controls,
                        0,
                        "down",
                        tr("降低优先级"),
                        index + 1 < model.active,
                    ) {
                        *action = Some(Action::Change(Edit::Move(index, index + 1)));
                    }
                }
            }
        });
    }

    pub(super) fn catalog(&mut self, ui: &mut Ui, height: f32, action: &mut Option<Action>) {
        let bar = widgets::slot(ui, 34.);
        let mut field = bar;
        field.max.x -= 124.;
        let search = design::search(
            ui,
            field,
            "search-modrinth-data",
            &mut self.query,
            tr("搜索 Modrinth 数据包"),
        );
        if tool(ui, bar, 2, "search", tr("搜索适配版本"), true)
            || (search.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
        {
            *action = Some(Action::Search(self.query.clone(), 0));
        }
        let Some(page) = &self.page else {
            return;
        };
        if tool(ui, bar, 1, "back", tr("上一页"), page.offset > 0) {
            *action = Some(Action::Search(
                page.term.clone(),
                page.offset.saturating_sub(transfer::PAGE),
            ));
        }
        let next = page.offset.saturating_add(transfer::PAGE);
        if tool(ui, bar, 0, "forward", tr("下一页"), next < page.total_hits) {
            *action = Some(Action::Search(page.term.clone(), next));
        }
        if page.hits.is_empty() {
            empty(ui, height, tr("未找到适配的数据包"));
            return;
        }
        list(("modrinth", &page.term, page.offset), height).show_rows(
            ui,
            56.,
            page.hits.len(),
            |ui, range| {
                for i in range {
                    let project = &page.hits[i];
                    let area = widgets::slot(ui, 56.);
                    let mut child = widgets::pane(ui, area, ("project", &project.project_id));
                    let r = text_row(
                        &child,
                        area,
                        85.,
                        &project.title,
                        &project.description,
                        MUTED,
                        &format!(
                            "{}\n{}\n{}",
                            project.title, project.author, project.description
                        ),
                    );
                    if tool(
                        &mut child,
                        area,
                        1,
                        "open",
                        tr("在 Modrinth 查看说明和依赖"),
                        true,
                    ) {
                        *action = Some(Action::Project(project.project_id.clone()));
                    }
                    if tool(&mut child, area, 0, "forward", tr("选择数据包版本"), true) || r.clicked()
                    {
                        *action = Some(Action::Versions(
                            project.project_id.clone(),
                            project.title.clone(),
                        ));
                    }
                }
            },
        );
    }

    pub(super) fn choices(&self, ui: &mut Ui, height: f32, action: &mut Option<Action>) {
        let local = self.view == View::Sources;
        if local {
            let bar = widgets::slot(ui, 34.);
            let mut label = bar;
            label.max.x -= 122.;
            line(
                ui,
                label,
                tr("实例共享目录   ·   datapacks"),
                13.,
                false,
                MUTED,
                Align::Min,
            );
            if tool(ui, bar, 2, "refresh", tr("刷新复制来源"), true) {
                *action = Some(Action::Copy);
            }
            if tool(ui, bar, 1, "folderAdd", tr("选择本地数据包文件夹"), true) {
                *action = Some(Action::Pick(true));
            }
            if tool(
                ui,
                bar,
                0,
                "folder",
                tr("打开实例共享目录，放入供各世界复制的数据包"),
                true,
            ) {
                *action = Some(Action::Shared);
            }
        }
        let count = if local {
            self.sources.len()
        } else {
            self.choices.len()
        };
        if count == 0 {
            empty(ui, height, tr("没有可复制的数据包"));
            return;
        }
        list((self.view, &self.project), height).show_rows(ui, 56., count, |ui, range| {
            for i in range {
                let area = widgets::slot(ui, 56.);
                let mut child = widgets::pane(ui, area, ("choice", i));
                if local {
                    let (source, path) = &self.sources[i];
                    let title = path.file_name().unwrap_or_default().to_string_lossy();
                    let r = text_row(
                        &child,
                        area,
                        45.,
                        &title,
                        source,
                        MUTED,
                        &path.display().to_string(),
                    );
                    if tool(&mut child, area, 0, "copy", tr("复制到此世界"), true) || r.clicked()
                    {
                        *action = Some(Action::Stage(Source::Local(path.clone())));
                    }
                } else {
                    let release = &self.choices[i];
                    let mut detail = format!(
                        "{}   ·   {:.1} MiB",
                        release.title,
                        release.file.size as f64 / 1048576.
                    );
                    if release.required > 0 {
                        // 数量属于版本元数据，只切换说明文字，版本标题与文件名沿用平台原文。
                        if crate::locale::english() {
                            detail.push_str(&format!("   ·   Required dependencies: {}", release.required));
                        } else {
                            detail.push_str(&format!("   ·   {} 项必需依赖", release.required));
                        }
                    }
                    let r = text_row(
                        &child,
                        area,
                        45.,
                        &release.file.filename,
                        &detail,
                        MUTED,
                        &release.file.filename,
                    );
                    if tool(&mut child, area, 0, "download", tr("下载并校验 ZIP"), true) || r.clicked()
                    {
                        *action = Some(Action::Stage(Source::Remote(release.clone())));
                    }
                }
            }
        });
    }

    /// 安装确认前列出格式、同名资源、地形风险和平台依赖。允许先停用安装以留出检查时间。
    pub(super) fn preview(
        &self,
        ui: &mut Ui,
        model: &Model,
        height: f32,
        action: &mut Option<Action>,
    ) {
        let mut accept = None;
        let mut caption = tr("继续");
        list("preview", height).show(ui, |ui| {
            if let Some(ready) = &self.ready {
                ui.strong(&ready.name);
                ui.label(detail(&ready.info));
                if ready.required > 0 {
                    ui.colored_label(
                        AMBER,
                        if crate::locale::english() {
                            format!("Required dependencies: {}. Install separately.", ready.required)
                        } else {
                            format!("此版本声明了 {} 项必需依赖，需另行安装。", ready.required)
                        },
                    );
                }
                for warning in &ready.warnings {
                    ui.colored_label(AMBER, warning);
                }
                accept = Some(Edit::Install(true));
                caption = tr("安装并启用");
            } else if let Some(edit) = self.confirm {
                let (index, other) = match edit {
                    Edit::Switch(i, on) => {
                        caption = if on { tr("确认启用") } else { tr("确认停用") };
                        (i, None)
                    }
                    Edit::Move(i, j) => {
                        caption = tr("确认调整顺序");
                        (i, Some(j))
                    }
                    Edit::Install(_) => return,
                };
                for i in std::iter::once(index).chain(other) {
                    let row = &model.rows[i];
                    ui.strong(&row.name);
                    if let Ok(info) = &row.info {
                        ui.label(detail(info));
                    }
                    for warning in &row.warnings {
                        ui.colored_label(AMBER, warning);
                    }
                }
                accept = Some(edit);
            }
        });
        ui.horizontal_wrapped(|ui| {
            if let Some(edit) = accept
                && design::button(ui, "check", caption, true).clicked()
            {
                *action = Some(Action::Apply(edit));
            }
            if self.ready.is_some() && design::button(ui, "pause", tr("安装并停用"), false).clicked()
            {
                *action = Some(Action::Apply(Edit::Install(false)));
            }
        });
    }
}
