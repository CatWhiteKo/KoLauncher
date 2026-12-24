//! 可滚动列表按可见行创建控件。标题、编辑值和原文均保留各自的剪裁及键盘焦点。
use super::{
    Document, Mode, storage,
    syntax::{Field, Kind},
    widgets,
};
use crate::{
    design::{
        self, BG, CORNER_RADIUS, DIVIDER, HOVER, MINT, MUTED, TEXT, Tone, centered, face, glyph,
        line, rect,
    },
    job::Task,
    library::Instance,
    locale::tr,
    packs::{description::Article, translation},
};
use anyhow::Result;
use egui::*;
use std::path::Path;

pub(super) fn row(
    ui: &mut Ui,
    key: impl std::hash::Hash,
    icon: &str,
    name: &str,
    bytes: u64,
) -> bool {
    let area = widgets::slot(ui, 48.);
    let hit = design::hit(ui, area, key, "");
    design::row_highlight(ui, hit.id, area, hit.hovered() || hit.has_focus(), HOVER);
    glyph(
        ui,
        icon,
        centered(area.left_center() + vec2(20., 0.), 18.),
        MINT,
    );
    glyph(
        ui,
        "tree-right",
        centered(area.right_center() - vec2(14., 0.), 16.),
        MUTED,
    );
    let label = rect(area.left() + 40., area.top(), area.width() - 158., 48.);
    if widgets::path_line(ui, label, name, 15., TEXT) {
        hit.clone().on_hover_text(name);
    }
    let size = if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    };
    line(
        ui,
        rect(area.right() - 112., area.top(), 78., 48.),
        &size,
        13.,
        false,
        MUTED,
        Align::Max,
    );
    hit.clicked()
}

/// 右侧图标统一使用同一行高，窄窗让搜索框和路径优先收缩。
fn action(ui: &mut Ui, area: Rect, n: f32, icon: &str, hint: &str, enabled: bool) -> bool {
    widgets::tool(
        ui,
        centered(area.right_center() - vec2(17. + 39. * n, 0.), 34.),
        icon,
        hint,
        Tone::Plain,
        enabled,
    )
}

impl Document {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        root: &Path,
        item: &Instance,
        busy: bool,
    ) -> Result<bool> {
        if let Some(result) = Task::take(&mut self.translate) {
            let (note, translated) = result?;
            self.translated.insert(note, translated);
        }
        let tabs = rect(area.left(), area.top(), area.width(), 40.);
        let entries = [
            ("settings", tr("配置项")),
            ("edit", tr("原文")),
            ("history", tr("修改历史")),
        ];
        ui.painter()
            .hline(tabs.x_range(), tabs.bottom(), Stroke::new(1_f32, DIVIDER));
        if let Some(index) = widgets::tab_strip(ui, tabs, &entries, self.mode as usize) {
            self.switch([Mode::Form, Mode::Raw, Mode::History][index], root, item)?;
            return Ok(true);
        }
        let bar = rect(area.left(), tabs.bottom() + 10., area.width(), 36.);
        let body = Rect::from_min_max(pos2(area.left(), bar.bottom() + 9.), area.max);
        // 点击返回或放弃草稿后，第二步确认明确区分继续编辑与重置，避免误触丢失原文。
        if self.confirm_discard {
            notice(ui, bar, tr("放弃当前草稿并重新读取？"));
            if action(ui, bar, 1., "close", tr("继续编辑"), true) {
                self.confirm_discard = false;
            }
            if action(ui, bar, 0., "check", tr("放弃草稿"), true) {
                // 用户已明确放弃，先解除离页阻拦。即使文件刚被移走，重新读取失败也能返回列表。
                self.raw.clone_from(&self.original);
                for field in &mut self.fields {
                    field.edit.clone_from(&field.value);
                }
                self.confirm_discard = false;
                self.generation = rand::random();
                *self = Self::open(item, self.path.clone())?;
                return Ok(true);
            }
            return Ok(false);
        }
        if let Some(index) = self.confirm_translation {
            notice(ui, bar, tr("仅发送以下注释到在线翻译服务？"));
            let note = &self.fields[index].note;
            let mut pane = widgets::pane(ui, body, "translate-preview");
            ScrollArea::vertical().show(&mut pane, |ui| {
                ui.label(note);
            });
            if action(ui, bar, 1., "close", tr("取消"), true) {
                self.confirm_translation = None;
            }
            if action(ui, bar, 0., "translate", tr("翻译这条注释"), true) {
                let note = note.clone();
                self.translate = Some(Task::start(ui.ctx(), "翻译配置注释", move |job| {
                    let article =
                        translation::chinese(Article::default(), note.clone(), 0, job, |_| {})?;
                    let Some(crate::packs::description::Block::Text(text)) = article.blocks.first()
                    else {
                        anyhow::bail!("没有收到译文。");
                    };
                    let translated = text
                        .spans
                        .iter()
                        .map(|s| s.text.as_str())
                        .collect::<String>();
                    Ok((note, translated))
                }));
                self.confirm_translation = None;
            }
            return Ok(false);
        }
        let dirty = self.dirty();
        let mut controls = bar;
        if busy {
            glyph(
                ui,
                "mod-lock",
                centered(bar.right_center() - vec2(16., 0.), 18.),
                MUTED,
            );
            ui.interact(
                centered(bar.right_center() - vec2(16., 0.), 32.),
                ui.id().with("busy"),
                Sense::hover(),
            )
            .on_hover_text(tr("实例正在使用，配置只读"));
            controls.max.x -= 38.;
        }
        // 常规表单失焦或拖动结束即提交；只为未完成的原文、失焦后仍未提交的编辑保留操作。
        if dirty && (self.mode == Mode::Raw || !ui.ctx().wants_keyboard_input()) {
            if action(ui, controls, 1., "reset", tr("放弃草稿"), true) {
                self.confirm_discard = true;
                return Ok(false);
            }
            if action(ui, controls, 0., "check", tr("校验并应用"), !busy) {
                self.commit(root, item, busy)?;
                return Ok(true);
            }
            controls.max.x -= 78.;
        }
        match self.mode {
            Mode::Form => {
                if self.form(ui, controls, body, busy) {
                    self.commit(root, item, busy)?;
                    return Ok(true);
                }
            }
            Mode::Raw => self.source(ui, controls, body, busy),
            Mode::History => return self.timeline(ui, controls, body, root, item, busy),
        }
        Ok(false)
    }

    fn form(&mut self, ui: &mut Ui, bar: Rect, body: Rect, busy: bool) -> bool {
        design::search(
            ui,
            bar,
            "config-field",
            &mut self.search,
            tr("搜索键名、值或注释"),
        );
        let query = self.search.trim().to_lowercase();
        let indices: Vec<_> = self
            .fields
            .iter()
            .enumerate()
            .filter(|(_, f)| {
                query.is_empty()
                    || [&f.key, &f.value, &f.note]
                        .iter()
                        .any(|v| v.to_lowercase().contains(&query))
                    || self
                        .translated
                        .get(&f.note)
                        .is_some_and(|v| v.to_lowercase().contains(&query))
            })
            .map(|(i, _)| i)
            .collect();
        if indices.is_empty() {
            line(
                ui,
                body,
                tr("没有匹配的配置项"),
                15.,
                false,
                MUTED,
                Align::Center,
            );
            return false;
        }
        let mut pane = widgets::pane(ui, body, "fields");
        let mut apply = false;
        ScrollArea::vertical()
            .id_salt(("fields", query))
            .auto_shrink([false, false])
            .show_rows(&mut pane, 60., indices.len(), |ui, range| {
                for i in range {
                    let index = indices[i];
                    let area = widgets::slot(ui, 60.);
                    let mut row = widgets::pane(ui, area, ("field", index));
                    let field = &mut self.fields[index];
                    let translated = self.translated.get(&field.note);
                    let (write, translate) = field_row(
                        &mut row,
                        area,
                        field,
                        translated,
                        busy,
                        self.translate.is_none(),
                    );
                    apply |= write;
                    if translate {
                        self.confirm_translation = Some(index);
                    }
                }
            });
        apply
    }

    fn source(&mut self, ui: &mut Ui, mut bar: Rect, mut body: Rect, busy: bool) {
        // 特殊语法无法生成表单时告知原因，解析错误的正文可能很长，只在悬停时展开。
        if !self.fallback.is_empty() {
            let note = rect(body.left(), body.top(), body.width(), 26.);
            body.min.y += 30.;
            line(ui, note, &self.fallback, 13., false, MUTED, Align::Min);
            ui.interact(note, ui.id().with("fallback"), Sense::hover())
                .on_hover_text(&self.fallback);
        }
        let next = action(ui, bar, 0., "down", tr("下一处"), !self.search.is_empty());
        bar.max.x -= 39.;
        let query = design::search(ui, bar, "config-raw", &mut self.search, tr("查找原文"));
        let find = next
            || query.changed()
            || (query.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
        ui.painter().rect_filled(body, CORNER_RADIUS, BG);
        let mut pane = widgets::pane(ui, body.shrink(10.), "raw");
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(&mut pane, |ui| {
                let id = ui.id().with("config-text");
                let mut original = self.original.as_str();
                let buffer: &mut dyn TextBuffer = if busy && self.raw == self.original {
                    &mut original
                } else {
                    &mut self.raw
                };
                let mut editor = TextEdit::multiline(buffer)
                    .id(id)
                    .code_editor()
                    .frame(false)
                    .font(face(15., false))
                    .text_color(TEXT)
                    .desired_width(ui.available_width())
                    .min_size(vec2(ui.available_width(), (body.height() - 22.).max(36.)));
                if busy {
                    editor = editor.interactive(false);
                }
                let mut output = editor.show(ui);
                if find && !self.search.is_empty() {
                    use egui::text::{CCursor, CCursorRange};
                    // egui 按字符数定位选择，Rust 的 find 使用字节偏移；中文和补充字符都需先转换。
                    let end = output
                        .cursor_range
                        .map_or(0, |c| c.primary.index.max(c.secondary.index));
                    let from = if query.changed() {
                        0
                    } else {
                        self.raw
                            .char_indices()
                            .nth(end)
                            .map_or(self.raw.len(), |(pos, _)| pos)
                    };
                    let hit = self.raw[from..]
                        .find(&self.search)
                        .map(|i| i + from)
                        .or_else(|| self.raw.find(&self.search));
                    if let Some(pos) = hit {
                        let start = CCursor::new(self.raw[..pos].chars().count());
                        let end = CCursor::new(start.index + self.search.chars().count());
                        output
                            .state
                            .cursor
                            .set_char_range(Some(CCursorRange::two(start, end)));
                        output.state.store(ui.ctx(), id);
                        ui.scroll_to_rect(
                            output
                                .galley
                                .pos_from_cursor(start)
                                .translate(output.galley_pos.to_vec2()),
                            Some(Align::Center),
                        );
                        if !query.has_focus() {
                            output.response.request_focus();
                        }
                        ui.ctx().request_repaint();
                    }
                }
            });
    }

    fn timeline(
        &mut self,
        ui: &mut Ui,
        bar: Rect,
        body: Rect,
        root: &Path,
        item: &Instance,
        busy: bool,
    ) -> Result<bool> {
        if let Some((i, text)) = &self.preview {
            notice(ui, bar, &self.versions[*i].label);
            if action(ui, bar, 1., "back", tr("返回历史列表"), true) {
                self.preview = None;
                return Ok(true);
            }
            if action(
                ui,
                bar,
                0.,
                "reset",
                tr("备份现有文件并还原此版本"),
                !busy && text != &self.original,
            ) {
                self.commit(root, item, busy)?;
                return Ok(true);
            }
            let mut pane = widgets::pane(ui, body, ("preview", *i));
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(&mut pane, |ui| {
                    // 只读引用支持选择和复制，不能在还原前悄悄修改备份。
                    let mut content = text.as_str();
                    ui.add(
                        TextEdit::multiline(&mut content)
                            .font(face(15., false))
                            .desired_width(ui.available_width()),
                    );
                });
        } else if self.versions.is_empty() {
            line(
                ui,
                body,
                tr("此配置还没有修改历史"),
                15.,
                false,
                MUTED,
                Align::Center,
            );
        } else {
            let mut chosen = None;
            let mut pane = widgets::pane(ui, Rect::from_min_max(bar.min, body.max), "versions");
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show_rows(&mut pane, 48., self.versions.len(), |ui, range| {
                    for i in range {
                        let version = &self.versions[i];
                        if row(ui, i, "history", &version.label, version.bytes) {
                            chosen = Some(i);
                        }
                    }
                });
            if let Some(i) = chosen {
                let text = storage::preview(root, item, &self.path, &self.versions[i])?;
                self.preview = Some((i, text));
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn notice(ui: &Ui, mut bar: Rect, message: &str) {
    bar.max.x -= 82.;
    if widgets::path_line(ui, bar, message, 14., TEXT) {
        ui.interact(bar, ui.id().with("config-prompt"), Sense::hover())
            .on_hover_text(message);
    }
}

/// 布尔值直接切换，枚举和范围仅使用声明的合法选项。输入文本失焦时统一校验后写盘。
fn field_row(
    ui: &mut Ui,
    area: Rect,
    field: &mut Field,
    translated: Option<&String>,
    busy: bool,
    can_translate: bool,
) -> (bool, bool) {
    let mut right = area.right() - 4.;
    ui.painter()
        .hline(area.x_range(), area.bottom(), Stroke::new(1_f32, DIVIDER));
    if let Some(default) = &field.default {
        let hint = format!("{}  {}", tr("恢复默认值"), default);
        if action(
            ui,
            area,
            0.,
            "reset",
            &hint,
            !busy && default != &field.edit,
        ) {
            field.edit.clone_from(default);
            return (true, false);
        }
        right -= 39.;
    }
    let width = (area.width() * 0.38).clamp(100., 275.);
    let input = rect(right - width, area.center().y - 16., width, 32.);
    let mut label = rect(
        area.left() + 6.,
        area.top() + 4.,
        (input.left() - area.left() - 18.).max(1.),
        52.,
    );
    let mut translate = false;
    if translated.is_none()
        && field.note.chars().any(|c| c.is_ascii_alphabetic())
        && label.width() > 90.
    {
        translate = action(
            ui,
            label,
            0.,
            "translate",
            tr("预览并翻译注释"),
            can_translate,
        );
        label.max.x -= 39.;
    }
    let title = if field.note.is_empty() {
        label
    } else {
        rect(label.left(), label.top(), label.width(), 26.)
    };
    let clipped = design::middle_line(ui, title, &field.key, 15., true, TEXT);
    if !field.note.is_empty() {
        let note = translated.unwrap_or(&field.note);
        line(
            ui,
            rect(label.left(), title.bottom(), label.width(), 24.),
            &note.replace('\n', "  "),
            13.,
            false,
            MUTED,
            Align::Min,
        );
    }
    if clipped || !field.note.is_empty() {
        let mut tip = field.key.clone();
        if let Some(text) = translated {
            tip.push('\n');
            tip.push_str(text);
        }
        if !field.note.is_empty() {
            tip.push('\n');
            tip.push_str(&field.note);
        }
        ui.interact(label, ui.id().with("config-tip"), Sense::hover())
            .on_hover_text(tip);
    }
    let mut edit = widgets::pane(ui, input, "input");
    if busy {
        edit.disable();
    }
    let changed = if field.kind == Kind::Flag {
        let track = rect(input.right() - 44., input.center().y - 10., 38., 20.);
        let hit = design::hit(&edit, track.expand(5.), "toggle", &field.key);
        let on = field.edit == "true";
        design::paint_switch(&edit, hit.id, track, on, !busy);
        if hit.clicked() {
            field.edit = (!on).to_string();
        }
        hit.clicked()
    } else if !field.choices.is_empty() {
        edit.spacing_mut().interact_size.y = 30.;
        let mut changed = false;
        crate::design::combo("choices")
            .width(width)
            .selected_text(&field.edit)
            .truncate()
            .show_ui(&mut edit, |ui| {
                for option in &field.choices {
                    changed |= ui
                        .selectable_value(&mut field.edit, option.clone(), option)
                        .changed();
                }
            });
        changed
    } else if let Some((lo, hi)) = field.bounds
        && let Ok(mut value) = field.edit.parse::<f64>()
        && width >= 158.
    {
        // 拖动只更新当前行，松开指针时生成一份历史，避免一帧一份磁盘快照。
        edit.spacing_mut().slider_width = width - 86.;
        let mut slider = Slider::new(&mut value, lo..=hi).trailing_fill(true);
        if field.kind == Kind::Integer {
            slider = slider.step_by(1.).max_decimals(0);
        }
        let response = edit.put(input, slider);
        if response.changed() {
            field.edit = value.to_string();
        }
        response.drag_stopped() || (response.changed() && !response.dragged())
    } else {
        let response = edit.put(
            input,
            TextEdit::singleline(&mut field.edit)
                .id_salt("scalar")
                .desired_width(width)
                .vertical_align(Align::Center)
                .font(face(15., false)),
        );
        response.lost_focus() && field.edit != field.value
    };
    (changed && !busy, translate)
}
