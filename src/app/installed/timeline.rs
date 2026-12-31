//! 模组历史和关系图只读当前实例，回退必须明确确认后才能交给独占写入任务。
use super::*;
use crate::{
    locale::english,
    packs::managed::history::{self, Entry},
};

pub(super) struct Panel {
    item: Instance,
    task: Option<Task<Vec<Entry>>>,
    entries: Vec<Entry>,
    error: String,
    selected: Option<usize>,
    filter: String,
}

impl Panel {
    pub(super) fn new(app: &Launcher, item: &Instance) -> Self {
        let root = app.lib.root.clone();
        let target = item.clone();
        let task = Task::start(&app.ctx, "读取模组变更记录", move |job| {
            history::list(&root, &target, job)
        });
        Self {
            item: item.clone(),
            task: Some(task),
            entries: vec![],
            error: String::new(),
            selected: None,
            filter: String::new(),
        }
    }

    pub(super) fn show(&mut self, ctx: &Context, app: &mut Launcher) -> bool {
        if let Some(result) = Task::take(&mut self.task) {
            match result {
                Ok(rows) => self.entries = rows,
                Err(error) => self.error = format!("{error:#}"),
            }
        }
        let mut close = false;
        let en = english();
        let result = dialogs::modal("mod-history").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 76.).clamp(300., 620.));
            dialogs::heading(
                ui,
                "history",
                if en {
                    "Mod history"
                } else {
                    "模组变更历史"
                },
                MINT,
            );
            ui.add(Label::new(self.item.label()).truncate());
            if !self.error.is_empty() {
                ui.colored_label(ERROR, &self.error);
            }
            // 撤销确认与历史列表共享固定标题，切换时不记录条目内容或位置信息。
            liquid::page(ui, "mod-history-view", self.selected.is_some());
            if let Some(index) = self.selected {
                let entry = &self.entries[index];
                ui.separator();
                ui.colored_label(
                    AMBER,
                    if en {
                        "Undo this change only? Dependencies and settings will stay as they are."
                    } else {
                        "仅撤销这项变更？其他依赖与配置将保持现状。"
                    },
                );
                if let Some(current) = &entry.after {
                    ui.add(Label::new(&current.file).wrap());
                }
                if let Some(old) = &entry.before {
                    ui.colored_label(MINT, format!("{}  ·  {}", tr("恢复"), old.file));
                } else {
                    ui.colored_label(AMBER, tr("移到回收站"));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if button(ui, "reset", tr("确定"), true).clicked() {
                        match app.undo_mod(self.item.clone(), entry.clone()) {
                            Ok(()) => close = true,
                            Err(error) => self.error = format!("{error:#}"),
                        }
                    }
                    if button(ui, "", tr("取消"), false).clicked() {
                        self.selected = None;
                    }
                });
                return;
            }
            let (_, field) = ui.allocate_space(vec2(ui.available_width(), 34.));
            search(
                ui,
                field,
                "mod-timeline-filter",
                &mut self.filter,
                if en {
                    "JAR filename"
                } else {
                    "模组文件名"
                },
            );
            let filter = self.filter.trim().to_lowercase();
            let rows = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, v)| {
                    filter.is_empty()
                        || v.before
                            .iter()
                            .chain(&v.after)
                            .any(|i| i.file.to_lowercase().contains(&filter))
                })
                .collect::<Vec<_>>();
            if self.task.is_some() {
                ui.spinner();
            } else if rows.is_empty() {
                ui.colored_label(
                    MUTED,
                    if en {
                        "No changes found"
                    } else {
                        "没有匹配的变更记录"
                    },
                );
            }
            ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 250.).clamp(92., 380.))
                .show_rows(ui, 50., rows.len(), |ui, range| {
                    for i in range {
                        let (index, entry) = rows[i];
                        let (_, row) = ui.allocate_space(vec2(ui.available_width(), 50.));
                        let current = entry
                            .after
                            .as_ref()
                            .or(entry.before.as_ref())
                            .map(|v| v.file.as_str())
                            .unwrap_or_default();
                        let title = rect(row.left(), row.top(), row.width() - 46., 26.);
                        line(ui, title, current, 15., true, TEXT, Align::Min);
                        let at = entry
                            .when
                            .parse::<jiff::Timestamp>()
                            .map(|t| t.strftime("%Y-%m-%d %H:%M:%S UTC").to_string())
                            .unwrap_or_default();
                        let name = if en {
                            match entry.action.as_str() {
                                "更新" => "Update",
                                "启用" => "Enable",
                                "禁用" => "Disable",
                                "安装" => "Install",
                                "导入" => "Import",
                                "回收" => "Recycle",
                                "回退" => "Undo",
                                _ => &entry.action,
                            }
                        } else {
                            &entry.action
                        };
                        line(
                            ui,
                            title.translate(vec2(0., 23.)),
                            &format!("{name}  ·  {at}"),
                            13.,
                            false,
                            MUTED,
                            Align::Min,
                        );
                        ui.interact(title, ui.id().with(index), Sense::hover())
                            .on_hover_text(current);
                        let controls = ui.new_child(UiBuilder::new().id_salt(index).max_rect(row));
                        if btn(
                            &controls,
                            centered(row.right_center() - vec2(18., 0.), 34.),
                            "reset",
                            "",
                            if en {
                                "Undo this change"
                            } else {
                                "撤销这项变更"
                            },
                            Tone::Tab,
                        )
                        .clicked()
                        {
                            self.selected = Some(index);
                        }
                    }
                });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = button(ui, "", tr("关闭"), false).clicked();
            });
        });
        close || result.should_close()
    }
}

/// 将模组声明转换为以选中项为中心的有向图。长文件名在节点内省略，悬停仍可核对原文。
pub(super) fn graph(ui: &mut Ui, item: &Item, items: &[Item]) {
    let (left, right) = packs::managed::neighbors(item, items);
    let count = left.len().max(right.len());
    if count == 0 {
        return;
    }
    ScrollArea::vertical()
        .max_height(152.)
        .id_salt("mod-neighbors")
        .show(ui, |ui| {
            let (_, area) = ui.allocate_space(vec2(ui.available_width(), count as f32 * 36.));
            let w = (area.width() - 54.) / 3.;
            let node = |index: usize, col: usize, len: usize| {
                rect(
                    area.left() + col as f32 * (w + 27.),
                    area.center().y + (index as f32 - len as f32 * 0.5) * 36. + 3.,
                    w,
                    30.,
                )
            };
            let central = node(0, 1, 1);
            let draw = |r: Rect, text: &str, highlight: bool| {
                ui.painter()
                    .rect_filled(r, CORNER_RADIUS, if highlight { ACCENT_FILL } else { PANEL });
                line(
                    ui,
                    r.shrink2(vec2(5., 0.)),
                    text,
                    13.,
                    highlight,
                    if highlight { MINT } else { TEXT },
                    Align::Center,
                );
                ui.interact(
                    r,
                    ui.id().with((r.left().to_bits(), r.top().to_bits())),
                    Sense::hover(),
                )
                .on_hover_text(text);
            };
            for (col, group) in [(0, &left), (2, &right)] {
                for (i, name) in group.iter().enumerate() {
                    let child = node(i, col, group.len());
                    let (a, b) = if col == 0 {
                        (child.right_center(), central.left_center())
                    } else {
                        (central.right_center(), child.left_center())
                    };
                    let end = b - vec2(9., 0.);
                    ui.painter()
                        .line_segment([a, end], Stroke::new(1_f32, MUTED));
                    // 保留依赖连线的位置，箭头改用固定大小的像素三角，避免挡住节点名称。
                    glyph(ui, "area-pointer", centered(b - vec2(5., 0.), 11.), MINT);
                    draw(child, name, false);
                }
            }
            draw(central, &item.name, true);
        });
    ui.separator();
}
