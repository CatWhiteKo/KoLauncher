//! JVM 两块配置独立继承和校验。无效的编辑只保留在当前窗口，其他字段仍可即时保存。

use super::{Dialog, widgets};
use crate::{
    design::{
        AMBER, BG, DIVIDER, ERROR, MINT, MUTED, OUTLINE, PANEL, SURFACE, TEXT, Tone, btn, centered,
        face, glyph, line, liquid, rect,
    },
    java::{self, Jvm, Memory},
    library::Library,
};
use anyhow::{Context as _, Result, ensure};
use egui::*;
use std::time::{Duration, Instant};

pub(super) struct Draft {
    initial: String,
    maximum: String,
    arguments: String,
    argument_error: String,
    physical: u32,
    // 草稿文本允许不完整。待提交快照只包含已校验的值，空字段仍表示该实例跟随全局。
    pending: Option<Jvm>,
    deadline: Option<Instant>,
}

impl Draft {
    /// 计时结束后仍持有待提交快照，表示上次真正的写入失败，允许用户明确放弃这些修改再关闭。
    pub(super) fn write_failed(&self) -> bool {
        self.pending.is_some() && self.deadline.is_none()
    }

    fn new(effective: &Jvm) -> Self {
        let memory = effective.memory.unwrap_or_default();
        let arguments = effective.arguments.clone().unwrap_or_default();
        let argument_error = argument_error(&arguments);
        Self {
            initial: amount(memory.initial_mib),
            maximum: amount(memory.maximum_mib),
            arguments,
            argument_error,
            physical: java::physical_mib(),
            pending: None,
            deadline: None,
        }
    }

    fn set_memory(&mut self, memory: Memory) {
        self.initial = amount(memory.initial_mib);
        self.maximum = amount(memory.maximum_mib);
    }

    fn set_arguments(&mut self, text: &str) {
        if self.arguments != text {
            self.arguments = text.to_owned();
            self.argument_error = argument_error(text);
        }
    }

    fn memory(&self) -> Result<Memory> {
        let read = |text: &str| -> Result<u32> {
            if text.is_empty() {
                return Ok(0);
            }
            ensure!(
                text.bytes().all(|b| b.is_ascii_digit()),
                "内存必须是非负整数，留空即可自动分配。"
            );
            text.parse::<u32>()
                .map_err(|_| anyhow::anyhow!("内存数值超出支持范围。"))
        };
        let memory = Memory {
            initial_mib: read(&self.initial)?,
            maximum_mib: read(&self.maximum)?,
        };
        memory.validate()?;
        Ok(memory)
    }
}

/// 写入前暂停计时。磁盘暂不可写时保留待提交快照，等下次编辑、切页或启动时重试，避免每帧重写。
pub(super) fn flush(dialog: &mut Dialog, lib: &mut Library) -> Result<()> {
    let Some(draft) = &mut dialog.draft else {
        return Ok(());
    };
    let Some(pending) = &draft.pending else {
        return Ok(());
    };
    draft.deadline = None;
    lib.set_jvm(&dialog.scope, pending).with_context(|| {
        let scope = lib
            .instance(&dialog.scope)
            .map_or("全局", |i| i.name.as_str());
        format!("无法保存「{scope}」的内存与 JVM 设置。")
    })?;
    draft.pending = None;
    dialog.error.clear();
    Ok(())
}

fn argument_error(text: &str) -> String {
    java::parse_arguments(text)
        .err()
        .map(|e| format!("{e}参数未保存。"))
        .unwrap_or_default()
}

/// 自动分配用留空表示，避免把 0 MiB 误当作禁止分配内存。
fn amount(value: u32) -> String {
    if value == 0 {
        String::new()
    } else {
        value.to_string()
    }
}

/// 先为继承状态预留宽度。按钮显示当前状态，悬浮说明提供点击后的行为。
fn heading(
    ui: &mut Ui,
    symbol: &str,
    title: &str,
    detail: &str,
    global: bool,
    follows: bool,
) -> bool {
    let row = widgets::slot(ui, 34.0);
    glyph(
        ui,
        symbol,
        centered(row.left_center() + vec2(12.0, 0.0), 22.0),
        MINT,
    );
    let compact = row.width() < 340.0;
    let mode_width = if global {
        0.0
    } else if compact {
        38.0
    } else {
        118.0
    };
    let x = row.left() + 33.0;
    let title_width = line(
        ui,
        rect(x, row.top(), row.right() - x - mode_width - 9.0, 34.0),
        title,
        18.0,
        true,
        TEXT,
        Align::Min,
    );
    let detail_x = x + title_width + 13.0;
    if row.right() - detail_x - mode_width >= 128.0 {
        line(
            ui,
            rect(
                detail_x,
                row.top(),
                row.right() - detail_x - mode_width - 8.0,
                34.0,
            ),
            detail,
            13.0,
            false,
            MUTED,
            Align::Min,
        );
    }
    if global {
        return false;
    }
    let mode = rect(row.right() - mode_width, row.top() + 1.0, mode_width, 32.0);
    let (key, caption, tip, tone) = if follows {
        (
            "inherit",
            "跟随全局",
            format!("{title}改为独立设置"),
            Tone::Active,
        )
    } else {
        (
            "settings",
            "独立设置",
            format!("{title}恢复跟随全局"),
            Tone::Plain,
        )
    };
    btn(
        ui,
        mode,
        key,
        if compact { "" } else { caption },
        &tip,
        tone,
    )
    .clicked()
}

/// 数值编辑与单位分开。右侧始终为单位保留空间，超长数值只能在输入框内滚动。
fn amount_field(
    ui: &mut Ui,
    area: Rect,
    value: &mut String,
    name: &str,
    flag: &str,
    color: Color32,
    follows: bool,
) -> Response {
    let x = area.left();
    let top = area.top();
    ui.painter()
        .rect_filled(rect(x, top + 7.0, 9.0, 9.0), 2, color);
    line(
        ui,
        rect(x + 16.0, top, area.width() - 16.0, 23.0),
        name,
        14.0,
        true,
        TEXT,
        Align::Min,
    );
    let field = rect(x, area.bottom() - 38.0, area.width(), 38.0);
    let id = ui.id().with(flag);
    let focused = ui.memory(|memory| memory.has_focus(id));
    // 输入焦点只改变描边颜色，避免文字输入时布局移动。
    let focus = liquid::ease(ui.ctx(), id.with("focus"), focused && !follows);
    let edge = liquid::mix(OUTLINE, MINT, focus);
    ui.painter().rect(
        field,
        7,
        if follows { PANEL } else { BG },
        Stroke::new(1.0_f32, edge),
        StrokeKind::Inside,
    );
    let unit = rect(field.right() - 48.0, field.top(), 35.0, field.height());
    line(ui, unit, "MiB", 13.0, false, MUTED, Align::Max);
    let edit = rect(
        x + 13.0,
        field.top() + 3.0,
        field.width() - 64.0,
        field.height() - 6.0,
    );
    let response = ui.place(
        edit,
        TextEdit::singleline(value)
            .id(id)
            .interactive(!follows)
            .frame(false)
            .font(face(15.0, false))
            .text_color(if follows { MUTED } else { TEXT })
            .margin(Margin::ZERO)
            .vertical_align(Align::Center)
            .desired_width(edit.width())
            .hint_text("自动"),
    );
    response.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, !follows, name));
    let response = response.on_hover_text(format!("{flag}，留空由 JVM 自动分配"));
    if !follows
        && response.lost_focus()
        && value.bytes().all(|b| b.is_ascii_digit())
        && let Ok(number) = value.parse::<u32>()
    {
        *value = amount(number);
    }
    response
}

/// 刻度显示用户指定的边界占物理内存的比例，初始和最大值共享同一横轴，超量时封顶并另行告警。
fn scale(ui: &mut Ui, capacity: u32, memory: Memory) {
    if capacity == 0 {
        return;
    }
    let row = widgets::slot(ui, 10.0);
    ui.painter().rect_filled(row, 1, OUTLINE);
    // 两个堆边界各自记录进度，清空输入也传入零值，让指示条回到起点。
    for (key, amount, color) in [
        ("maximum", memory.maximum_mib, AMBER),
        ("initial", memory.initial_mib, MINT),
    ] {
        let ratio = (amount as f32 / capacity as f32).min(1.0);
        liquid::progress(ui, ui.id().with(("heap", key)), row, Some(ratio), color);
    }
    let count = (row.width() / 19.0).floor().max(1.0) as usize;
    for i in 1..count {
        let x = row.left() + row.width() * i as f32 / count as f32;
        ui.painter()
            .rect_filled(rect(x - 1.0, row.top(), 2.0, row.height()), 0, SURFACE);
    }
    ui.interact(row, ui.id().with("jvm-scale"), Sense::hover())
        .on_hover_text("指定堆大小占本机物理内存的比例");
}

fn message(ui: &mut Ui, text: &str, color: Color32) {
    ui.add_space(6.0);
    ui.add(Label::new(RichText::new(text).font(face(13.0, false)).color(color)).wrap());
}

/// 复用上一次落盘值，避免错误的内存草稿挡住参数保存。继承项每帧读最新全局配置，独立项保留光标。
pub(super) fn show(ui: &mut Ui, area: Rect, lib: &mut Library, dialog: &mut Dialog) -> Result<()> {
    let global = dialog.scope.is_empty();
    let original = lib.jvm(&dialog.scope)?;
    let mut local = dialog
        .draft
        .as_ref()
        .and_then(|d| d.pending.clone())
        .unwrap_or_else(|| original.clone());
    let global_config = lib.jvm("")?;
    let effective = local.effective(&global_config);
    let draft = dialog.draft.get_or_insert_with(|| Draft::new(&effective));
    let mut edited = false;
    let mut flush_now = false;
    // 错误固定在正文下方。长文本滚动时仍能看见原因，边输入边校验也不会反复移动编辑器顶部。
    let mut content = area;
    if !draft.argument_error.is_empty() {
        let strip = rect(area.left(), area.bottom() - 32.0, area.width() - 8.0, 32.0);
        glyph(
            ui,
            "notice",
            centered(strip.left_center() + vec2(10.0, 0.0), 18.0),
            ERROR,
        );
        let text = rect(strip.left() + 26.0, strip.top(), strip.width() - 26.0, 32.0);
        line(
            ui,
            text,
            &draft.argument_error,
            13.0,
            false,
            ERROR,
            Align::Min,
        );
        ui.interact(strip, ui.id().with("jvm-argument-error"), Sense::hover())
            .on_hover_text(&draft.argument_error);
        content.max.y -= 32.0;
    }
    let mut body = widgets::pane(ui, content, "jvm-settings");
    ScrollArea::vertical()
        .id_salt("jvm-editor")
        .auto_shrink([false, false])
        .show(&mut body, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(12.0);
            let physical = if draft.physical == 0 {
                String::new()
            } else {
                format!("物理内存 {:.1} GiB", draft.physical as f32 / 1024.0)
            };
            let mut follow_memory = !global && local.memory.is_none();
            if heading(ui, "memory", "内存分配", &physical, global, follow_memory) {
                // 解除继承时从当前生效值开始，恢复继承只移除当前这一项。
                edited = true;
                flush_now = true;
                local.memory = if follow_memory {
                    draft.set_memory(effective.memory.unwrap_or_default());
                    effective.memory
                } else {
                    None
                };
                follow_memory = !follow_memory;
            }
            if follow_memory {
                draft.set_memory(global_config.memory.unwrap_or_default());
            }
            ui.add_space(11.0);
            let fields = widgets::slot(ui, 66.0);
            let gap = if fields.width() >= 410.0 { 18.0 } else { 10.0 };
            let width = (fields.width() - gap) / 2.0;
            let left = rect(fields.left(), fields.top(), width, fields.height());
            let right = rect(fields.right() - width, fields.top(), width, fields.height());
            let first = amount_field(
                ui,
                left,
                &mut draft.initial,
                "初始内存",
                "-Xms",
                MINT,
                follow_memory,
            );
            let second = amount_field(
                ui,
                right,
                &mut draft.maximum,
                "最大内存",
                "-Xmx",
                AMBER,
                follow_memory,
            );
            // 内存上下限是一个整体。新的输入一旦无效，只撤销这组尚未写入的修改，保留参数区的有效编辑。
            let changed = !follow_memory && (first.changed() || second.changed());
            edited |= changed;
            flush_now |= !follow_memory && (first.lost_focus() || second.lost_focus());
            ui.add_space(11.0);
            match draft.memory() {
                Ok(memory) => {
                    scale(ui, draft.physical, memory);
                    if changed {
                        local.memory = Some(memory);
                    }
                    if draft.physical > 0
                        && memory.initial_mib.max(memory.maximum_mib) >= draft.physical
                    {
                        message(
                            ui,
                            "所设内存已达到或超过物理内存，请为系统和其他程序预留空间。",
                            AMBER,
                        );
                    }
                }
                Err(reason) => {
                    if changed {
                        local.memory = original.memory;
                    }
                    scale(ui, draft.physical, Memory::default());
                    message(ui, &format!("{reason}内存设置未保存。"), ERROR);
                }
            }

            ui.add_space(16.0);
            let rule = widgets::slot(ui, 1.0);
            ui.painter().rect_filled(rule, 0, DIVIDER);
            ui.add_space(12.0);
            let mut follow_arguments = !global && local.arguments.is_none();
            if heading(ui, "terminal", "JVM 参数", "", global, follow_arguments) {
                edited = true;
                flush_now = true;
                local.arguments = if follow_arguments {
                    draft.set_arguments(effective.arguments.as_deref().unwrap_or_default());
                    effective.arguments.clone()
                } else {
                    None
                };
                follow_arguments = !follow_arguments;
            }
            if follow_arguments {
                draft.set_arguments(global_config.arguments.as_deref().unwrap_or_default());
            }
            ui.add_space(9.0);
            // 用内容坐标计算剩余高度，避免向下滚动时把偏移量反复加到输入框高度上。
            let offset = ui.next_widget_position().y - ui.max_rect().top();
            let available = (content.height() - offset - 14.0).max(100.0);
            let width = (ui.available_width() - 8.0).max(1.0);
            let id = ui.id().with("extra-jvm-arguments");
            // TextEdit 的最小尺寸包含边距，期望字宽只含正文。把二者分开以对齐上方内存字段。
            let mut editor = |text: &mut dyn TextBuffer| {
                ui.add(
                    TextEdit::multiline(text)
                        .id(id)
                        .font(face(14.0, false))
                        .min_size(vec2(width, available))
                        .margin(Margin::same(12))
                        .text_color(if follow_arguments { MUTED } else { TEXT })
                        .hint_text(if follow_arguments {
                            "全局未添加参数"
                        } else {
                            "用空格或换行分隔参数，例如 -XX:+UseG1GC"
                        })
                        .desired_rows(3)
                        .desired_width((width - 24.0).max(1.0)),
                )
            };
            // 只读时用不可变文本缓冲，仍可选中并复制继承参数；编辑时保留原始引号和换行。
            let response = if follow_arguments {
                let mut readonly = draft.arguments.as_str();
                editor(&mut readonly)
            } else {
                editor(&mut draft.arguments)
            };
            let response = response.on_hover_text("含空格的值用引号括起");
            flush_now |= !follow_arguments && response.lost_focus();
            if !follow_arguments && response.changed() {
                edited = true;
                draft.argument_error = argument_error(&draft.arguments);
                ui.ctx().request_repaint();
                if draft.argument_error.is_empty() {
                    local.arguments = Some(draft.arguments.clone());
                } else {
                    // 例如连打 -Xmx 时，不把上一次分词暂时通过的前缀作为最终参数留在磁盘。
                    local.arguments = original.arguments.clone();
                }
            }
            ui.add_space(12.0);
        });
    // 输入时实时反馈错误，连续按键合并为一次原子保存。空闲时显式预约下一帧，避免须移动鼠标才会落盘。
    let now = Instant::now();
    if edited {
        if draft.write_failed() {
            dialog.error.clear();
        }
        draft.pending = (local != original).then_some(local);
        draft.deadline = draft
            .pending
            .as_ref()
            .map(|_| now + Duration::from_millis(350));
    }
    if flush_now || draft.deadline.is_some_and(|when| when <= now) {
        flush(dialog, lib)?;
    } else if let Some(when) = draft.deadline {
        ui.ctx()
            .request_repaint_after(when.saturating_duration_since(now));
    }
    Ok(())
}
