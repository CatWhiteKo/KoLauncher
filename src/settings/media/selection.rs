//! 已安装包的选择和确认。这里只生成任务快照，实际文件操作交给主窗口。
use super::*;
use crate::app::checkbox;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Selection {
    selected: HashSet<usize>,
    anchor: Option<usize>,
    // 弹窗出现时固定待回收清单和跳过数量，确认时不再从当前选择重建。
    pending: Option<(MediaBatch, usize)>,
}

impl Selection {
    /// 按当前引擎的优先级顺序扩选，不直接使用扫描时的文件名顺序。
    pub(super) fn row(&mut self, ui: &Ui, area: Rect, ids: &[usize], pos: usize, entry: &Entry) {
        let index = ids[pos];
        let pick = hit(
            ui,
            area,
            ("select-pack", index),
            &format!(
                "{}\n{}   ·   {}\n选择 · Shift 连选",
                entry.name,
                entry.size(),
                entry.note
            ),
        );
        if pick.clicked() {
            if ui.input(|i| i.modifiers.shift)
                && let Some(start) = ids.iter().position(|&i| Some(i) == self.anchor)
            {
                self.selected.extend(&ids[start.min(pos)..=start.max(pos)]);
            } else {
                if !self.selected.remove(&index) {
                    self.selected.insert(index);
                }
                self.anchor = Some(index);
            }
        }
        let checked = self.selected.contains(&index);
        pick.widget_info(|| {
            WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), checked, &entry.name)
        });
        // 与侧栏复用选中和悬停过渡，按文件身份跟踪，筛选或排序后不会串行。
        design::liquid::rail_item(ui, &pick, area, checked);
        checkbox(
            ui,
            pick.id,
            area.left_center() + vec2(21., 0.),
            checked,
            false,
            pick.hovered(),
        );
    }

    /// 搜索变化后先清除隐藏项，再处理全选和批量操作，防止移走看不见的文件。
    pub(super) fn toolbar(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        ids: &[usize],
        kind: Kind,
        data: &Inventory,
        busy: bool,
    ) -> Option<MediaBatch> {
        if ids.len() < data.rows.len() && (!self.selected.is_empty() || self.anchor.is_some()) {
            let visible: HashSet<_> = ids.iter().copied().collect();
            self.selected.retain(|id| visible.contains(id));
            self.anchor = self.anchor.filter(|id| visible.contains(id));
        }
        let keys = self.pending.is_none()
            && ui.is_enabled()
            && design::accepts_shortcuts(ui)
            && !ui.ctx().wants_keyboard_input();
        let x = area.left();
        let y = area.center().y;
        let toggle = hit(
            ui,
            rect(x, area.top(), 160., area.height()),
            "select-all-packs",
            "全选当前结果 (Ctrl+A) · 清空选择 (Esc)",
        );
        if (keys && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::A)))
            || (toggle.clicked() && self.selected.len() < ids.len())
        {
            self.selected.extend(ids);
            self.anchor = None;
        } else if toggle.clicked()
            || (keys
                && !self.selected.is_empty()
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)))
        {
            self.selected.clear();
            self.anchor = None;
        }
        let count = self.selected.len();
        let all = count > 0 && count == ids.len();
        let label = if count == 0 {
            "全选".to_owned()
        } else {
            format!("已选 {count} / {}", ids.len())
        };
        // 只有从无选择到有选择或清空时才改变工具栏底色，连选时保持稳定。
        let amount = design::liquid::ease(ui.ctx(), toggle.id.with("toolbar"), count > 0);
        ui.painter().rect_filled(
            area,
            CORNER_RADIUS,
            design::liquid::mix(design::SURFACE, design::SELECTED, amount),
        );
        checkbox(
            ui,
            toggle.id,
            pos2(x + 21., y),
            count > 0,
            count > 0 && !all,
            toggle.hovered(),
        );
        line(
            ui,
            rect(x + 42., area.top(), 118., area.height()),
            &label,
            14.,
            false,
            design::liquid::mix(MUTED, MINT, amount),
            Align::Min,
        );
        toggle.widget_info(|| {
            WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), all, &label)
        });

        // 未选择时按整个实例检查更新，选中后只处理勾选项。文件夹和损坏包都不提交。
        let eligible = |(index, entry): &(usize, &Entry)| {
            (count == 0 || self.selected.contains(index)) && entry.can_update()
        };
        let can_update = data.rows.iter().enumerate().any(|pair| eligible(&pair));
        let update = Rect::from_center_size(
            pos2(area.right() - if count == 0 { 60. } else { 142. }, y),
            vec2(108., 32.),
        );
        let mut button = widgets::pane(ui, update, "update-packs");
        if busy || !can_update {
            button.disable();
        }
        if btn(
            &button,
            update,
            "update",
            if count == 0 {
                "全部更新"
            } else {
                "更新所选"
            },
            if count == 0 {
                "更新整个实例的有效 ZIP 包"
            } else {
                "更新所选的有效 ZIP 包，跳过文件夹和无效包"
            },
            Tone::Active,
        )
        .on_disabled_hover_text(if busy {
            "实例正在使用"
        } else {
            "没有可更新的 ZIP 包"
        })
        .clicked()
        {
            let rows = data
                .rows
                .iter()
                .enumerate()
                .filter(eligible)
                .map(|(_, row)| row.clone())
                .collect();
            *self = Self::default();
            return Some(MediaBatch {
                kind,
                updating: true,
                rows,
            });
        }
        if count > 0 {
            // 多引擎共用一个目录。只要任一配置仍在使用，就从待回收清单中排除。
            let removable = ids
                .iter()
                .copied()
                .filter(|id| self.selected.contains(id))
                .map(|id| &data.rows[id])
                .filter(|row| !row.in_use(&data.config));
            let can_remove = removable.clone().next().is_some();
            let tip = if data.problem.is_some() {
                "无法确认启用状态，请先检查配置"
            } else if !can_remove {
                "请先在对应配置中停用所选包"
            } else {
                "删除所选包，跳过仍在使用的包"
            };
            if widgets::tool(
                ui,
                centered(pos2(area.right() - 60., y), 32.),
                "trash",
                tip,
                Tone::Plain,
                !busy && can_remove && data.problem.is_none(),
            ) {
                let rows = removable.cloned().collect();
                self.remove(kind, rows, count);
            }
            if widgets::tool(
                ui,
                centered(pos2(area.right() - 20., y), 32.),
                "close",
                "取消选择 · Esc",
                Tone::Tab,
                true,
            ) {
                *self = Self::default();
            }
        }
        None
    }

    pub(super) fn remove(&mut self, kind: Kind, rows: Vec<Entry>, count: usize) {
        let skipped = count - rows.len();
        self.pending = Some((
            MediaBatch {
                kind,
                updating: false,
                rows,
            },
            skipped,
        ));
    }

    /// 单项和多项共用确认框。长列表独立滚动，文件名压缩显示，悬停时可以核对全名。
    pub(super) fn confirmation(&mut self, ui: &Ui, busy: bool) -> Option<MediaBatch> {
        let (batch, skipped) = self.pending.as_ref()?;
        let mut yes = false;
        let mut cancel = false;
        let modal = Modal::new(ui.id().with("recycle-packs")).show(ui.ctx(), |ui| {
            ui.set_width(390.);
            ui.heading(format!(
                "将 {} 个{}移到回收站？",
                batch.len(),
                batch.kind.title()
            ));
            ui.add_space(8.);
            if *skipped > 0 {
                ui.colored_label(AMBER, format!("另有 {skipped} 个包仍在使用，将自动跳过。"));
            }
            if batch.rows.iter().any(|entry| entry.stamp.folder) {
                ui.colored_label(AMBER, "列表中的文件夹及其所有内容都将一起移动。");
            }
            ScrollArea::vertical()
                .max_height(210.)
                .show_rows(ui, 26., batch.len(), |ui, range| {
                    for i in range {
                        let entry = &batch.rows[i];
                        let row = widgets::slot(ui, 26.);
                        glyph(
                            ui,
                            if entry.stamp.folder {
                                "folder"
                            } else {
                                batch.kind.icon()
                            },
                            centered(row.left_center() + vec2(12., 0.), 17.),
                            MUTED,
                        );
                        widgets::path_line(
                            ui,
                            rect(row.left() + 28., row.top(), row.width() - 28., row.height()),
                            &entry.name,
                            14.,
                            TEXT,
                        );
                        ui.interact(row, ui.id().with(("pack-name", i)), Sense::hover())
                            .on_hover_text(&entry.name);
                    }
                });
            ui.add_space(12.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                yes = ui
                    .add_enabled(!busy, Button::new("移到回收站").fill(ERROR))
                    .clicked();
                cancel = ui.button("取消").clicked();
            });
        });
        if cancel || modal.should_close() {
            self.pending = None;
        } else if yes && !busy {
            return std::mem::take(self).pending.map(|(batch, _)| batch);
        }
        None
    }
}
