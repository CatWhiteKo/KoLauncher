//! JVM 两块配置独立继承和校验。无效的编辑只保留在当前窗口，其他字段仍可即时保存。

use crate::locale::tr;
use super::{Dialog, widgets};
use crate::{
    design::{
        AMBER, BG, CORNER_RADIUS, ERROR, MINT, MUTED, OUTLINE, PANEL, TEXT, Tone, btn,
        centered, face, glyph, line, liquid, rect,
    },
    java::{self, Jvm, Memory},
    library::Library,
};
use anyhow::{Context as _, Result, ensure};
use egui::*;
use std::time::{Duration, Instant};

// 撤销只属于本次打开的实例编辑器。分别计时，不占用文本框自己的 Ctrl+Z。
const UNDO_WINDOW: Duration = Duration::from_secs(6);

fn t(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

#[derive(Clone, Copy)]
enum Section {
    Memory,
    Arguments,
}

#[derive(Clone, Copy)]
enum Action {
    Pin,
    Inherit,
    Undo,
}

/// 可写入的独立值与未完成的编辑原文必须分开保存，不能把校验失败的文本写回配置。
struct Undo<Value, Editor> {
    until: Instant,
    value: Value,
    editor: Editor,
}

impl<Value: Clone, Editor> Undo<Value, Editor> {
    /// 只在到期时唤醒界面。切到其他页再回来沿用原截止时间，不重新开始计时。
    fn visible(slot: &mut Option<Self>, ctx: &Context) -> bool {
        let Some(item) = slot else { return false };
        let remaining = item.until.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            *slot = None;
            return false;
        }
        ctx.request_repaint_after(remaining);
        true
    }

    /// 所有操作都先提交，再改变撤销记录。失败不消耗撤销机会，也不留下会被自动重试的旧操作。
    fn change(
        slot: &mut Option<Self>,
        action: Action,
        local: &Option<Value>,
        global: &Option<Value>,
        editor: impl FnOnce() -> Editor,
        write: impl FnOnce(Option<Value>) -> Result<()>,
    ) -> Result<Option<Editor>> {
        match action {
            Action::Inherit => {
                // 即便固定的是自动内存或空参数，也要保留显式值；仅 None 表示继承。
                let value = local
                    .as_ref()
                    .context(t("此项已跟随全局。", "Already using global settings."))?
                    .clone();
                write(None)?;
                *slot = Some(Self {
                    until: Instant::now() + UNDO_WINDOW,
                    value,
                    editor: editor(),
                });
            }
            Action::Pin => {
                // 主动固定的是当前全局值，不是上次独立设置。新选择使旧撤销立即失效。
                ensure!(
                    local.is_none(),
                    "{}",
                    t("此项已独立设置。", "Already customized.")
                );
                let value = global
                    .as_ref()
                    .context(t("缺少全局 JVM 设置。", "Global JVM settings are missing."))?;
                write(Some(value.clone()))?;
                *slot = None;
            }
            Action::Undo => {
                // 鼠标按下和松开可能跨过截止时间，提交前再次检查时效和当前来源。
                let item = slot
                    .as_ref()
                    .filter(|item| local.is_none() && Instant::now() < item.until)
                    .context(t(
                        "此项已改变或撤销已过期。",
                        "This setting changed or undo expired.",
                    ))?;
                write(Some(item.value.clone()))?;
                return Ok(slot.take().map(|item| item.editor));
            }
        }
        Ok(None)
    }
}

pub(super) struct Draft {
    // 滑块和精确输入共用这一个草稿，留空即为自动分配。
    allocation: String,
    // 单位属于当前编辑器，磁盘和运行时统一以 MiB 记录。切换显示单位不能改写现有设置。
    use_mib: bool,
    arguments_open: bool,
    arguments: String,
    argument_error: String,
    physical: u32,
    // 两项独立恢复，避免连续操作时后一项覆盖前一项的撤销机会。
    memory_undo: Option<Undo<Memory, (String, bool)>>,
    arguments_undo: Option<Undo<String, String>>,
    // 记录编辑依据的实例原值而非合并后的全局值，以便识别其他入口的写入。
    saved: Jvm,
    // 草稿文本允许不完整。待提交快照只包含已校验的值，空字段仍表示该实例跟随全局。
    pending: Option<Jvm>,
    deadline: Option<Instant>,
}

impl Draft {
    /// 计时结束后仍持有待提交快照，表示上次真正的写入失败，允许用户明确放弃这些修改再关闭。
    pub(super) fn write_failed(&self) -> bool {
        self.pending.is_some() && self.deadline.is_none()
    }

    fn new(saved: &Jvm, global: &Jvm) -> Self {
        let effective = saved.effective(global);
        let memory = effective.memory.unwrap_or_default();
        let arguments = effective.arguments.unwrap_or_default();
        let argument_error = argument_error(&arguments);
        Self {
            allocation: amount(memory.mib, false),
            use_mib: false,
            // 已有启动参数时直接展示，未配置的玩家先看到容量和折叠入口。
            arguments_open: !arguments.is_empty(),
            arguments,
            argument_error,
            physical: java::physical_mib(),
            memory_undo: None,
            arguments_undo: None,
            saved: saved.clone(),
            pending: None,
            deadline: None,
        }
    }

    fn set_memory(&mut self, memory: Memory) {
        self.allocation = amount(memory.mib, self.use_mib);
    }

    fn set_arguments(&mut self, text: &str) {
        if self.arguments != text {
            self.arguments = text.to_owned();
            self.argument_error = argument_error(text);
        }
    }

    /// 仅消除已经持久化的改动。另一项仍在键入时，沿用它原来的保存时刻。
    fn accept(&mut self, saved: Jvm) {
        self.saved = saved;
        if self.pending.as_ref() == Some(&self.saved) {
            self.pending = None;
            self.deadline = None;
        }
    }

    /// 从其他入口写入的字段优先。若同一项还存在不同的待写值，保留草稿并交给原有失败恢复入口。
    fn observe(&mut self, current: &Jvm) -> Result<()> {
        if self.saved == *current {
            return Ok(());
        }
        let memory = self.saved.memory != current.memory;
        let arguments = self.saved.arguments != current.arguments;
        if let Some(pending) = &mut self.pending {
            let conflict =
                (memory && pending.memory != self.saved.memory && pending.memory != current.memory)
                    || (arguments
                        && pending.arguments != self.saved.arguments
                        && pending.arguments != current.arguments);
            if conflict {
                self.deadline = None;
                anyhow::bail!("{}", changed_message());
            }
            // 只更新外部改动过的字段，避免待保存的另一项把它覆盖回旧值。
            if memory {
                pending.memory = current.memory;
            }
            if arguments {
                pending.arguments.clone_from(&current.arguments);
            }
        }
        if memory {
            self.memory_undo = None;
            self.set_memory(current.memory.unwrap_or_default());
        }
        if arguments {
            self.arguments_undo = None;
            self.set_arguments(current.arguments.as_deref().unwrap_or_default());
        }
        self.accept(current.clone());
        Ok(())
    }

    /// 继承操作只改一个字段。原文、单位和校验提示在写入成功后同步，未触及的编辑器保持原样。
    fn change_source(
        &mut self,
        section: Section,
        action: Action,
        global: &Jvm,
        write: impl FnOnce(&Jvm) -> Result<()>,
    ) -> Result<()> {
        let local = self.pending.as_ref().unwrap_or(&self.saved);
        let mut next = self.saved.clone();
        match section {
            Section::Memory => {
                let restored = Undo::change(
                    &mut self.memory_undo,
                    action,
                    &local.memory,
                    &global.memory,
                    || (self.allocation.clone(), self.use_mib),
                    |value| {
                        next.memory = value;
                        write(&next)
                    },
                )?;
                if let Some(pending) = &mut self.pending {
                    pending.memory = next.memory;
                }
                if let Some((text, use_mib)) = restored {
                    self.use_mib = use_mib;
                    self.allocation = text;
                } else {
                    self.set_memory(global.memory.unwrap_or_default());
                }
            }
            Section::Arguments => {
                let restored = Undo::change(
                    &mut self.arguments_undo,
                    action,
                    &local.arguments,
                    &global.arguments,
                    || self.arguments.clone(),
                    |value| {
                        next.arguments = value;
                        write(&next)
                    },
                )?;
                if let Some(pending) = &mut self.pending {
                    pending.arguments.clone_from(&next.arguments);
                }
                // 撤销时重新校验原文，已有错误继续可见，但只将此前的有效参数交给配置层。
                self.set_arguments(
                    restored
                        .as_deref()
                        .or(global.arguments.as_deref())
                        .unwrap_or_default(),
                );
                if matches!(action, Action::Pin) {
                    self.arguments_open = true;
                }
            }
        }
        self.accept(next);
        Ok(())
    }

    fn memory(&self) -> Result<Memory> {
        // 接受小数 GiB 或整数 MiB。排除符号、非有限值、科学计数法和第二个小数点。
        if self.allocation.is_empty() {
            return Ok(Memory::default());
        }
        let text = self.allocation.as_str();
        let mib = if self.use_mib {
            ensure!(text.bytes().all(|b| b.is_ascii_digit()), "MiB 必须是非负整数。");
            text.parse::<u32>().context("内存数值超出支持范围。")?
        } else {
            ensure!(
                text.bytes().all(|b| b.is_ascii_digit() || b == b'.'),
                "请输入 GiB 数值，例如 4 或 4.5。"
            );
            // 对齐 JVM 的整数 MiB 精度。拒绝会意外归零的微小数值，避免切成自动分配。
            let size = text.parse::<f64>().context("请输入有效的 GiB 数值。")?;
            let rounded = (size * 1024.).round();
            ensure!(size == 0. || rounded >= 1., "内存至少为 1 MiB。");
            ensure!(rounded <= i32::MAX as f64, "内存数值超出支持范围。");
            rounded as u32
        };
        let memory = Memory { mib };
        memory.validate()?;
        Ok(memory)
    }
}

fn changed_message() -> &'static str {
    t(
        "内存或 JVM 参数已在其他位置修改，请重新读取后再调整。",
        "Memory or JVM arguments changed elsewhere. Reload before editing.",
    )
}

/// 自动保存与即时继承共用原实例校验。目录被同名替换或配置已改变时，不得把旧编辑写向新目标。
fn persist(
    lib: &mut Library,
    scope: &str,
    tools: Option<&super::instance::Tools>,
    saved: &Jvm,
    next: &Jvm,
) -> Result<()> {
    let _guard = if scope.is_empty() {
        None
    } else {
        // 先比对打开窗口时的目录和 UUID，再锁定实际目录，防止索引尚未刷新时操作同名替身。
        let item = lib
            .instance(scope)
            .filter(|item| tools.is_some_and(|tools| tools.targets(item)))
            .context(t(
                "原实例已移走或替换。",
                "The original instance was moved or replaced.",
            ))?;
        Some(item.cover_guard()?)
    };
    // 先检查进程内的快照，磁盘上 launcher.json 的并发修改仍由 Library 的原子写入流程拦截。
    ensure!(lib.jvm(scope)? == *saved, "{}", changed_message());
    lib.set_jvm(scope, next).with_context(|| {
        let name = lib
            .instance(scope)
            .map_or(tr("全局"), |item| item.name.as_str());
        format!("无法保存「{name}」的内存与 JVM 设置。")
    })
}

/// 写入前暂停计时。磁盘暂不可写时保留待提交快照，等下次编辑、切页或启动时重试，避免每帧重写。
pub(super) fn flush(dialog: &mut Dialog, lib: &mut Library) -> Result<()> {
    let Some(draft) = &mut dialog.draft else {
        return Ok(());
    };
    if draft.pending.is_none() {
        return Ok(());
    }
    draft.deadline = None;
    draft.observe(&lib.jvm(&dialog.scope)?)?;
    if let Some(pending) = &draft.pending {
        persist(
            lib,
            &dialog.scope,
            dialog.tools.as_deref(),
            &draft.saved,
            pending,
        )?;
        draft.saved = draft.pending.take().expect("已保存的 JVM 草稿");
    }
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
fn amount(value: u32, use_mib: bool) -> String {
    if value == 0 {
        String::new()
    } else if use_mib {
        value.to_string()
    } else {
        // GiB 保留四位小数已足以往返到单个 MiB，去除末尾零后常规整档只显示整数。
        format!("{:.4}", value as f64 / 1024.)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

/// 内存和参数使用相同的链条与恢复箭头。标题右侧只写点击后的动作，不再把状态名当作恢复按钮。
fn heading(
    ui: &mut Ui,
    symbol: &str,
    title: &str,
    global: bool,
    follows: bool,
    undo: bool,
    expand: Option<&mut bool>,
) -> Option<Action> {
    let row = widgets::slot(ui, 34.0);
    glyph(
        ui,
        symbol,
        centered(row.left_center() + vec2(16.0, 0.0), 31.0),
        MINT,
    );
    // 按标题实际宽度预留折叠箭头和撤销区。窄窗只收起按钮文字，右侧主操作不随计时跳动。
    let title_width = ui
        .painter()
        .layout_no_wrap(title.to_owned(), face(18., true), TEXT)
        .size()
        .x;
    let compact = row.width() < title_width + 44. + 30. + 9. + 126. + 86.;
    let mode_width = if global {
        0.0
    } else if compact {
        38.0
    } else {
        126.0
    };
    let undo_width = if compact { 36. } else { 80. };
    let mode = rect(row.right() - mode_width, row.top() + 1., mode_width, 32.);
    let restore = rect(mode.left() - 6. - undo_width, mode.top(), undo_width, 32.);
    let x = row.left() + 44.0;
    // 展开与继承分开命中。点击文字、图标或空白均可展开，避免用户为查看参数误改继承。
    let mut label_end = if undo { restore.left() } else { mode.left() } - 9.;
    if let Some(open) = expand {
        let target = row.with_max_x(label_end);
        let r = crate::design::hit(ui, target, "jvm-disclosure", title);
        let heat = liquid::ease(ui.ctx(), r.id.with("hover"), r.hovered() || r.has_focus());
        if r.clicked() {
            *open = !*open;
        }
        glyph(ui, if *open { "up" } else { "down" },
            centered(target.right_center() - vec2(14., 0.), 16. + heat),
            liquid::mix(MUTED, MINT, heat));
        label_end -= 30.;
    }
    line(
        ui,
        rect(x, row.top(), label_end - x, 34.0),
        title,
        18.0,
        true,
        TEXT,
        Align::Min,
    );
    if global {
        return None;
    }
    let (key, caption, tip, action) = if follows {
        (
            "inherit",
            t("改为独立设置", "Customize"),
            t(
                "正跟随全局，固定当前值后可单独调整",
                "Using global settings. Pin the current value to customize it.",
            ),
            Action::Pin,
        )
    } else {
        (
            "reset",
            t("恢复跟随全局", "Use global"),
            t(
                "清除此项独立设置，恢复跟随全局",
                "Clear this override and use the global setting.",
            ),
            Action::Inherit,
        )
    };
    // 两个面板的按钮以字段名区分；键盘聚焦时把整个标题滚入可见区。
    let activate = |area, icon: &str, label: &str, hint: &str, tone| {
        let tip = format!("{title} · {hint}");
        let response = btn(ui, area, icon, if compact { "" } else { label }, &tip, tone);
        if response.gained_focus() {
            ui.scroll_to_rect(row, None);
        }
        response.clicked()
    };
    if activate(mode, key, caption, tip, Tone::Plain) {
        return Some(action);
    }
    if undo
        && activate(
            restore,
            "area-undo",
            t("撤销", "Undo"),
            t(
                "撤销恢复，找回原独立设置",
                "Undo reset and restore the previous override.",
            ),
            Tone::Link,
        )
    {
        return Some(Action::Undo);
    }
    None
}

/// 固定单位切换区，超长数值在输入框内滚动，自动档可以先选择输入单位。
fn amount_field(
    ui: &mut Ui,
    field: Rect,
    draft: &mut Draft,
    follows: bool,
) -> Response {
    let id = ui.id().with("heap-amount");
    let focused = ui.memory(|memory| memory.has_focus(id));
    // 输入焦点只改变描边颜色，避免文字输入时布局移动。
    let focus = liquid::ease(ui.ctx(), id.with("focus"), focused && !follows);
    let edge = liquid::mix(OUTLINE, MINT, focus);
    ui.painter().rect(
        field,
        CORNER_RADIUS,
        if follows { PANEL } else { BG },
        Stroke::new(1.0_f32, edge),
        StrokeKind::Inside,
    );
    // 单位直接显示在输入框尾部。切换前先校验草稿，输入有误时保留文本和单位，供用户修正。
    let unit = rect(field.right() - 58., field.top() + 3., 55., field.height() - 6.);
    let label = if draft.use_mib { "MiB" } else { "GiB" };
    let tip = match (crate::locale::english(), draft.use_mib) {
        (true, true) => "Show GiB",
        (true, false) => "Show exact MiB",
        (false, true) => "以 GiB 显示",
        (false, false) => "切换到精确的 MiB",
    };
    if btn(ui, unit, "", label, tip, Tone::Link).clicked()
        && let Ok(memory) = draft.memory()
    {
        draft.use_mib = !draft.use_mib;
        draft.set_memory(memory);
    }
    let edit = rect(
        field.left() + 13.0,
        field.top() + 3.0,
        field.width() - 75.,
        field.height() - 6.0,
    );
    let response = ui.place(
        edit,
        TextEdit::singleline(&mut draft.allocation)
            .id(id)
            .interactive(!follows)
            .frame(false)
            .font(face(15.0, false))
            .text_color(if follows { MUTED } else { TEXT })
            .margin(Margin::ZERO)
            .vertical_align(Align::Center)
            .desired_width(edit.width())
            .hint_text(if focused { "" } else { tr("自动") }),
    );
    response.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, !follows, tr("内存分配")));
    // 非整数 GiB 通过提示给出真实换算值，保持单一输入来源。
    let response = if !draft.use_mib && let Ok(memory) = draft.memory() && memory.mib > 0 {
        response.on_hover_text(format!("{} MiB", memory.mib))
    } else {
        response.on_hover_text(tr("留空由 JVM 自动分配"))
    };
    if !follows && response.lost_focus() && let Ok(memory) = draft.memory() {
        // 输入结束时与刚提交的整 MiB 值对齐，拖动和键盘微调继续使用同一数值。
        draft.set_memory(memory);
    }
    response
}

const STEP_MIB: u32 = 256;

/// 前两段等宽等量，后续每段容量翻倍。让常用的几个 GiB 在大内存机器上也有足够拖动空间。
struct HeapScale {
    stops: Vec<u32>,
    left: f32,
    span: f32,
}

impl HeapScale {
    fn new(area: Rect, capacity: u32) -> Self {
        // 自动档只表示交由 JVM 决定。末端取本机实际容量，不把硬件保留的内存算进去。
        let mut stops = vec![0];
        let mut mark = if capacity <= 8192 { 1024_u32 } else { 2048_u32 };
        // 容量仅略高于某个整档时，合并最后两格，避免把极短区间放大成整段。
        while mark + mark / 4 < capacity {
            stops.push(mark);
            mark *= 2;
        }
        stops.push(capacity);
        // 端点各留半个标签的空间。每个区间内部仍然按 MiB 等比例细分。
        let left = area.left() + 20.0;
        let span = (area.right() - 36.0 - left) / (stops.len() - 1) as f32;
        Self { stops, left, span }
    }

    /// 手填值可以不是整档，只限制手柄的显示位置，不改变输入框内容。
    fn x(&self, mib: u32) -> f32 {
        let i = self
            .stops
            .partition_point(|&stop| stop < mib)
            .clamp(1, self.stops.len() - 1);
        let (a, b) = (self.stops[i - 1], self.stops[i]);
        let fraction = (mib.min(b) - a) as f32 / (b - a) as f32;
        self.left + (i as f32 - 1.0 + fraction) * self.span
    }

    /// 指针、刻度和手柄共用同一套坐标。端点保留吸附区，不要求精确点中一个像素。
    fn value(&self, x: f32) -> u32 {
        let last = self.stops.len() - 1;
        let position = ((x - self.left) / self.span).clamp(0.0, last as f32);
        let nearest = position.round() as usize;
        if (position - nearest as f32).abs() * self.span <= 4.0_f32.min(self.span * 0.15) {
            return self.stops[nearest];
        }
        let i = position.floor() as usize;
        let (a, b) = (self.stops[i], self.stops[i + 1]);
        let mib = a as f32 + position.fract() * (b - a) as f32;
        ((mib / STEP_MIB as f32).round() as u32 * STEP_MIB).min(b)
    }
}

/// 把容量刻度直接画在轨道下方。窄窗口按间距隐藏部分文字，始终保留自动档和物理容量。
fn memory_slider(ui: &mut Ui, area: Rect, draft: &mut Draft, follows: bool) -> Response {
    let capacity = draft.physical.min(i32::MAX as u32);
    let scale = HeapScale::new(area, capacity);
    let mid = area.top() + 16.0;
    let mut rail = widgets::pane(ui, area, "heap-rail");
    if follows {
        rail.disable();
    }
    let id = rail.id().with("allocation");
    let mut response = rail.interact(area, id, Sense::drag());
    let mut value = draft.memory().map_or(0, |memory| memory.mib);
    let mut next = None;
    let last = scale.stops.len() - 1;
    let stride = (64.0 / scale.span).ceil().max(1.0) as usize;
    let labeled =
        |i: usize| i == 0 || i == last || (i.is_multiple_of(stride) && last - i >= stride);
    // 标签和轨道都支持点选。点文字直接选中标示值，不会因点在文字边缘偏出几档。
    let label_at = |p: Pos2| {
        if p.y < mid + 11.0 || p.y > area.bottom() {
            return None;
        }
        // 只命中实际可见的标签，窄屏中隐藏的刻度不会截走两侧文字的点击。
        (0..=last).find(|&i| labeled(i) && (p.x - scale.x(scale.stops[i])).abs() <= 30.0)
    };
    if response.enabled()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        // 记录按下时手柄与指针的偏移。轻点手柄不会舍入手填值，拖动到原位可恢复原值。
        if response.drag_started() {
            response.request_focus();
            let offset = pointer.x - scale.x(value);
            let grab = (offset.abs() <= 10.0 && (pointer.y - mid).abs() <= 11.0)
                .then_some((offset, value));
            rail.data_mut(|data| data.insert_temp(id, grab));
        }
        let grab = rail
            .data(|data| data.get_temp::<Option<(f32, u32)>>(id))
            .flatten();
        if let Some((offset, original)) = grab {
            if let Some(delta) = response.total_drag_delta() {
                next = Some(if delta.x.abs() < 0.5 {
                    original
                } else {
                    scale.value(pointer.x - offset)
                });
            }
        } else {
            next =
                Some(label_at(pointer).map_or_else(|| scale.value(pointer.x), |i| scale.stops[i]));
        }
    }
    // 键盘保持按 256 MiB 微调，高容量段也能逐档选择。Home 回自动，End 到物理容量。
    if response.enabled() && response.has_focus() {
        rail.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                EventFilter {
                    horizontal_arrows: true,
                    ..Default::default()
                },
            )
        });
        rail.input(|input| {
            let delta = input.num_presses(Key::ArrowRight) as i32
                - input.num_presses(Key::ArrowLeft) as i32;
            if input.key_pressed(Key::Home) {
                next = Some(0);
            } else if input.key_pressed(Key::End) {
                next = Some(capacity);
            } else if delta != 0 {
                next = Some(
                    value
                        .saturating_add_signed(delta * STEP_MIB as i32)
                        .min(capacity),
                );
            }
        });
    }
    if let Some(mib) = next
        && (mib != value || draft.memory().is_err())
    {
        value = mib;
        draft.set_memory(Memory { mib });
        response.mark_changed();
        ui.ctx().request_repaint();
    }
    response.widget_info(|| WidgetInfo::slider(response.enabled(), value as f64, tr("内存分配")));

    // 一条连续的容量轴，自动档为空轨。达到物理容量时手柄与下方的预警使用同一种颜色。
    // 继承时只禁用滑轨的交互层。容量文字仍需可读，不能再叠加整行禁用透明度。
    let display = widgets::pane(ui, area, "heap-scale");
    let painter = display.painter();
    let x = scale.x(value);
    let right = scale.x(capacity);
    let accent = if value >= capacity {
        AMBER
    } else if follows {
        MUTED
    } else {
        MINT
    };
    painter.rect_filled(
        rect(scale.left, mid - 3.0, right - scale.left, 6.0),
        CORNER_RADIUS,
        OUTLINE,
    );
    if x > scale.left {
        painter.rect_filled(rect(scale.left, mid - 3.0, x - scale.left, 6.0), CORNER_RADIUS, accent);
    }
    // 大刻度标记容量分段，细刻度只在有足够间距时出现，避免高容量段挤成一条线。
    let hover = response.hover_pos().and_then(label_at);
    for (i, &mib) in scale.stops.iter().enumerate() {
        let tick = scale.x(mib);
        if i > 0 {
            let start = scale.stops[i - 1];
            let mut step = STEP_MIB;
            while (mib - start) as f32 / step as f32 * 8.0 > scale.span {
                step *= 2;
            }
            for minor in (start + step..mib).step_by(step as usize) {
                let px = scale.x(minor);
                if tick - px >= 6.0 {
                    painter.rect_filled(rect(px - 0.5, mid - 2.0, 1.0, 4.0), 0, BG);
                }
            }
        }
        let color = if hover == Some(i) || mib == value {
            accent
        } else {
            MUTED
        };
        painter.rect_filled(
            rect(tick - 1.0, mid - 5.0, 2.0, 10.0),
            CORNER_RADIUS,
            if mib <= value { accent } else { MUTED },
        );
        if labeled(i) {
            let label = if i == 0 {
                tr("自动").to_owned()
            } else if mib.is_multiple_of(1024) {
                format!("{} GiB", mib / 1024)
            } else {
                format!("{:.1} GiB", mib as f32 / 1024.0)
            };
            line(
                &display,
                rect(tick - 36.0, mid + 10.0, 72.0, 21.0),
                &label,
                13.0,
                false,
                color,
                Align::Center,
            );
        }
    }
    // 只有一个手柄。仅改变悬停和焦点的视觉反馈，拖动时直接跟随当前刻度。
    let center = pos2(x, mid);
    let active = response.has_focus() || response.dragged() || response.hovered();
    let emphasis = liquid::ease(ui.ctx(), id.with("active"), active);
    painter.circle(center, 8.0 + emphasis, accent, Stroke::new(2.0_f32, BG));
    painter.circle_filled(center, 3.0, BG);
    if response.has_focus() {
        painter.circle_stroke(center, 12.0, Stroke::new(1.0_f32, accent));
    }
    let cursor = if hover.is_some() {
        CursorIcon::PointingHand
    } else {
        CursorIcon::ResizeHorizontal
    };
    // 物理容量只在最右刻度显示，悬停时再提示它的含义和精确的 MiB 数。
    if hover == Some(last) {
        response = response
            .on_hover_text_at_pointer(format!("本机物理内存 {capacity} MiB，请为系统预留空间"));
    } else if hover == Some(0) {
        response = response.on_hover_text_at_pointer(tr("由 JVM 自动分配内存"));
    }
    response
        .on_hover_and_drag_cursor(cursor)
        .on_disabled_hover_text(tr("切换为独立设置后可调整内存"))
}

/// 数值与手柄在同一水平线上。窄窗口将输入框移到轨道上面，给刻度保留完整宽度。
fn memory_row(ui: &mut Ui, draft: &mut Draft, follows: bool) -> (bool, bool) {
    let has_track = draft.physical > 0 && ui.available_width() >= 196.0;
    let stacked = has_track && ui.available_width() < 530.0;
    let row = widgets::slot(
        ui,
        if stacked {
            99.0
        } else if has_track {
            54.0
        } else {
            38.0
        },
    );
    let mut field = rect(row.left(), row.top(), row.width(), 38.0);
    let mut changed = false;
    let mut flush_now = false;
    if has_track {
        let area = if stacked {
            rect(row.left(), row.bottom() - 51.0, row.width(), 51.0)
        } else {
            field.min.x = row.right() - 164.0;
            rect(
                row.left(),
                row.top() + 3.0,
                field.left() - row.left() - 16.0,
                51.0,
            )
        };
        let slider = memory_slider(ui, area, draft, follows);
        changed = slider.changed();
        flush_now = slider.drag_stopped();
    }
    // 滑轨先处理交互，右侧数值同帧更新。输入失焦和鼠标松开仍沿用原有保存流程。
    let input = amount_field(ui, field, draft, follows);
    (
        !follows && (changed || input.changed()),
        !follows && (flush_now || input.lost_focus()),
    )
}

fn message(ui: &mut Ui, text: &str, color: Color32) {
    ui.add_space(6.0);
    ui.add(Label::new(RichText::new(text).font(face(13.0, false)).color(color)).wrap());
}

/// 复用上一次落盘值，避免错误的内存草稿挡住参数保存。继承项每帧读最新全局配置，独立项保留光标。
pub(super) fn show(ui: &mut Ui, area: Rect, lib: &mut Library, dialog: &mut Dialog) -> Result<()> {
    let global = dialog.scope.is_empty();
    let original = lib.jvm(&dialog.scope)?;
    let global_config = lib.jvm("")?;
    let draft = dialog
        .draft
        .get_or_insert_with(|| Draft::new(&original, &global_config));
    // 每帧先接纳其他入口的新值。冲突时仍展示原草稿，错误栏可按原有流程放弃并重新读取。
    let observed = draft.observe(&original);
    let mut local = draft.pending.clone().unwrap_or_else(|| original.clone());
    let memory_undo = Undo::visible(&mut draft.memory_undo, ui.ctx());
    let arguments_undo = Undo::visible(&mut draft.arguments_undo, ui.ctx());
    let mut change = None;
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
    if observed.is_err() {
        body.disable();
    }
    ScrollArea::vertical()
        .id_salt("jvm-editor")
        .auto_shrink([false, false])
        .show(&mut body, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // 两项可独立继承。分别包住其输入和错误，使收起参数时内存刻度、右侧来源按钮仍然对齐。
            let page_top = ui.max_rect().top();
            let panel = Frame::new()
                // 内存与启动参数和常规页同级，只分组，不再铺一层独立的不透明面板。
                .fill(crate::design::scene::inset(ui))
                .corner_radius(CORNER_RADIUS)
                .inner_margin(Margin {
                    left: 16,
                    right: 8,
                    top: 15,
                    bottom: 15,
                })
                .outer_margin(Margin {
                    right: 8,
                    ..Margin::ZERO
                });
            panel.show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                let follow_memory = !global && local.memory.is_none();
                if let Some(action) = heading(
                    ui,
                    "kit-memory",
                    tr("内存分配"),
                    global,
                    follow_memory,
                    follow_memory && memory_undo,
                    None,
                ) {
                    change = Some((Section::Memory, action));
                }
                if follow_memory {
                    draft.set_memory(global_config.memory.unwrap_or_default());
                }
                ui.add_space(11.0);
                let (changed, commit) = memory_row(ui, draft, follow_memory);
                flush_now |= commit;
                edited |= changed;
                match draft.memory() {
                    Ok(memory) => {
                        if changed {
                            local.memory = Some(memory);
                        }
                        if draft.physical > 0 && memory.mib >= draft.physical {
                            message(
                                ui,
                                tr("所设内存已达到或超过物理内存，请为系统和其他程序预留空间。"),
                                AMBER,
                            );
                        }
                    }
                    Err(reason) => {
                        if changed {
                            local.memory = original.memory;
                        }
                        message(ui, &format!("{reason}内存设置未保存。"), ERROR);
                    }
                }
            });
            ui.add_space(14.);
            panel.show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                let follow_arguments = !global && local.arguments.is_none();
                if let Some(action) = heading(
                    ui,
                    "kit-terminal",
                    tr("JVM 参数"),
                    global,
                    follow_arguments,
                    follow_arguments && arguments_undo,
                    Some(&mut draft.arguments_open),
                ) {
                    change = Some((Section::Arguments, action));
                }
                if follow_arguments {
                    draft.set_arguments(global_config.arguments.as_deref().unwrap_or_default());
                }
                // 折叠只改变可见性，保留未完成的草稿与原有的合并保存时钟。
                let open = draft.arguments_open || !draft.argument_error.is_empty();
                let reveal = liquid::ease(ui.ctx(), ui.id().with("jvm-advanced"), open);
                if reveal <= 0. {
                    return;
                }
                ui.add_space(9.0);
                // 用内容坐标计算剩余高度，避免向下滚动时把偏移量反复加到输入框高度上。
                let offset = ui.next_widget_position().y - page_top;
                let available = (content.height() - offset - 24.0).max(100.0);
                let width = (ui.available_width() - 8.0).max(1.0);
                // 编辑器始终按目标宽度排版，折叠时只改变可见边界，文本不反复断行。
                let id = ui.id().with("extra-jvm-arguments");
                let top = ui.next_widget_position();
                let bounds = Rect::from_min_size(top, vec2(width, available));
                let mut editor_ui = widgets::pane(ui, bounds, "advanced-arguments");
                editor_ui.shrink_clip_rect(bounds.with_max_y(top.y + available * reveal));
                if !open {
                    editor_ui.disable();
                }
                editor_ui.multiply_opacity(reveal);
                ui.add_space(available * reveal);
                // TextEdit 的最小尺寸包含边距，期望字宽只含正文。把二者分开以对齐上方内存字段。
                let mut editor = |text: &mut dyn TextBuffer| {
                    editor_ui.add(
                        TextEdit::multiline(text)
                            .id(id)
                            .font(face(14.0, false))
                            .min_size(vec2(width, available))
                            .margin(Margin::same(12))
                            .text_color(if follow_arguments { MUTED } else { TEXT })
                            .hint_text(if follow_arguments {
                                tr("全局未添加参数")
                            } else {
                                tr("用空格或换行分隔参数，例如 -XX:+UseG1GC")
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
                let response = response.on_hover_text(tr("含空格的值用引号括起"));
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
        });
    observed?;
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
    // 收集完本帧输入再提交，避免丢掉点击恢复时文本框刚收到的最后一个字符。
    if let Some((section, action)) = change {
        draft.change_source(section, action, &global_config, |next| {
            persist(lib, &dialog.scope, dialog.tools.as_deref(), &original, next)
        })?;
        if !draft.write_failed() {
            dialog.error.clear();
        }
        // 切换来源导致的失焦不提前提交另一项；已经到期的普通编辑仍在下方正常写入。
        flush_now = false;
        ui.ctx().request_repaint();
    }
    if flush_now || draft.deadline.is_some_and(|when| when <= now) {
        flush(dialog, lib)?;
    } else if let Some(when) = draft.deadline {
        ui.ctx()
            .request_repaint_after(when.saturating_duration_since(now));
    }
    Ok(())
}

#[test]
fn jvm_undo_preserves_independent_drafts() -> Result<()> {
    // 自动内存与空参数都是显式覆盖。模拟用户输入了一半的 MiB 数值，以及尚在防抖期的参数。
    let global = Jvm {
        memory: Some(Memory { mib: 4096 }),
        arguments: Some("-XX:+UseG1GC".into()),
    };
    let custom = Jvm {
        memory: Some(Memory::default()),
        arguments: Some(String::new()),
    };
    let mut draft = Draft::new(&custom, &global);
    draft.use_mib = true;
    draft.allocation = "12.".into();
    draft.set_arguments("-ea");
    draft.pending = Some(Jvm {
        memory: custom.memory,
        arguments: Some("-ea".into()),
    });
    let deadline = Instant::now() + Duration::from_millis(350);
    draft.deadline = Some(deadline);

    // 恢复内存不应提前保存另一项，连续恢复参数则应记住最新的有效草稿而非空串。
    draft.change_source(Section::Memory, Action::Inherit, &global, |next| {
        assert_eq!(next.arguments, custom.arguments);
        Ok(())
    })?;
    assert_eq!(draft.deadline, Some(deadline));
    draft.change_source(Section::Arguments, Action::Inherit, &global, |_| Ok(()))?;
    assert_eq!(draft.saved, Jvm::default());
    assert!(draft.pending.is_none());

    // 两次撤销各自恢复对应的值；无效文本只回编辑器，不进入待保存配置。
    draft.change_source(Section::Memory, Action::Undo, &global, |_| Ok(()))?;
    assert_eq!(draft.saved.memory, custom.memory);
    assert!(draft.use_mib && draft.memory().is_err());
    assert_eq!(draft.allocation, "12.");
    draft.change_source(Section::Arguments, Action::Undo, &global, |_| Ok(()))?;
    assert_eq!(draft.saved.arguments.as_deref(), Some("-ea"));
    assert_eq!(draft.arguments, "-ea");
    Ok(())
}

#[test]
fn jvm_undo_rejects_stale_actions() -> Result<()> {
    // 原文有未闭合引号时，撤销只提交原来的有效空串，并恢复原文及校验提示。
    let global = Jvm::default().effective(&Jvm::default());
    let mut draft = Draft::new(&global, &global);
    draft.set_arguments("'-ea");
    draft.change_source(Section::Arguments, Action::Inherit, &global, |_| Ok(()))?;
    let mut external = draft.saved.clone();
    external.memory = Some(Memory { mib: 2048 });
    draft.observe(&external)?;
    // 写入失败不能丢掉记录。重试成功也不得撤回另一入口刚修改的内存。
    let failed = draft.change_source(Section::Arguments, Action::Undo, &global, |_| {
        anyhow::bail!("模拟外部写入冲突")
    });
    assert!(failed.is_err() && draft.saved.arguments.is_none());
    draft.change_source(Section::Arguments, Action::Undo, &global, |next| {
        assert_eq!(next.memory, external.memory);
        assert_eq!(next.arguments.as_deref(), Some(""));
        Ok(())
    })?;
    assert_eq!(draft.arguments, "'-ea");
    assert!(!draft.argument_error.is_empty());

    // 同字段被重新指定或时间到期后，旧点击不得再进入写入逻辑。直接替换截止时间，无需等待。
    draft.change_source(Section::Memory, Action::Inherit, &global, |_| Ok(()))?;
    draft.observe(&global)?;
    assert!(
        draft
            .change_source(Section::Memory, Action::Undo, &global, |_| unreachable!())
            .is_err()
    );
    draft.change_source(Section::Memory, Action::Inherit, &global, |_| Ok(()))?;
    draft.memory_undo.as_mut().unwrap().until = Instant::now();
    assert!(
        draft
            .change_source(Section::Memory, Action::Undo, &global, |_| unreachable!())
            .is_err()
    );
    Ok(())
}

#[test]
fn jvm_single_heap_drag() {
    // 在内存里模拟 16 GiB 设备。直接对真实滑轨发送鼠标事件，不读写用户配置。
    let ctx = Context::default();
    let mut draft = Draft::new(&Jvm::default(), &Jvm::default());
    draft.physical = 16384;
    let mut frame = |events, follows| {
        let mut area = Rect::NOTHING;
        let _ = ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(600.0);
                    let row = widgets::slot(ui, 51.0);
                    area = memory_slider(ui, row, &mut draft, follows).rect;
                });
            },
        );
        (area, draft.memory().unwrap())
    };
    let (area, _) = frame(vec![], false);
    let mut drag = |from, to, follows| {
        // 单击继承开关会先绘制切换后的界面，egui 下一帧按这份命中区域分派鼠标按下事件。
        frame(vec![], follows);
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(from), press(from, true)], follows);
        frame(vec![Event::PointerMoved(to)], follows);
        let (_, value) = frame(vec![press(to, false)], follows);
        value.mib
    };
    // 在真实标签上选择 4 GiB，拖到 8 GiB，继承时只读，解除继承后可恢复自动。
    let scale = HeapScale::new(area, 16384);
    let label = pos2(scale.x(4096) + 12.0, area.top() + 36.0);
    let thumb = |value| pos2(scale.x(value), area.top() + 16.0);
    assert_eq!(drag(label, label, false), 4096);
    assert_eq!(drag(thumb(4096), thumb(8192), false), 8192);
    assert_eq!(drag(thumb(8192), thumb(0), true), 8192);
    assert_eq!(drag(thumb(8192), thumb(0), false), 0);
    // 大容量设备的常用档位必须可以往返定位，末端按真实容量截断。
    let large = HeapScale::new(area, 65345);
    for mib in [0, 256, 2048, 4096, 6144, 8192, 16384, 32768, 65345] {
        assert_eq!(large.value(large.x(mib)), mib);
    }
}
