//! 全局和实例共用同一套游戏控件。实例只保存玩家明确修改的字段，每帧从最新全局值补齐其余项。
use super::{Dialog, widgets};
use crate::locale::tr;
use crate::{
    design::{
        AMBER, CORNER_RADIUS, DIVIDER, HOVER, MINT, MUTED, PANEL, TEXT, Tone, btn, centered, face, glyph,
        hit, line, liquid, paint_switch, rect, row_highlight,
    },
    global::{Global, NativeLib, NativeOverride, Overrides, Variable, VariableSource},
    job::Task,
    library::Library,
};
use anyhow::{Context as _, Result};
use egui::*;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
enum Section {
    #[default]
    General,
    Tweaks,
    Commands,
    Environment,
}

/// 路径选择器与打开时的目标绑定，切页和切换实例都不能把文件填到另一项。
#[derive(Clone, Copy, PartialEq, Eq)]
enum LibraryKind {
    Glfw,
    OpenAl,
    Sdl,
}

impl LibraryKind {
    fn label(self) -> &'static str {
        match self {
            Self::Glfw => "GLFW",
            Self::OpenAl => "OpenAL",
            Self::Sdl => "SDL",
        }
    }

    fn field(self, options: &mut Global) -> &mut NativeLib {
        match self {
            Self::Glfw => &mut options.glfw,
            Self::OpenAl => &mut options.openal,
            Self::Sdl => &mut options.sdl,
        }
    }

    /// 三个库的启用状态和路径分别继承，不能在选中某个文件时冻结其他库的设置。
    fn local(self, options: &mut Overrides) -> &mut NativeOverride {
        match self {
            Self::Glfw => &mut options.glfw,
            Self::OpenAl => &mut options.openal,
            Self::Sdl => &mut options.sdl,
        }
    }
}

/// 两种窗口分别持有完整的全局草稿和只含独立项的实例草稿。
/// 不按“与全局是否相等”反推继承关系，因而能独立保留 false、空命令及与全局相同的值。
#[derive(Clone, PartialEq, Eq)]
enum Draft {
    Global(Global),
    Instance(Overrides),
}

type LibraryPicker = Option<Task<Option<(LibraryKind, PathBuf)>>>;

pub(super) struct Editor {
    section: Section,
    draft: Draft,
    picker: LibraryPicker,
    pending: bool,
    deadline: Option<Instant>,
}

impl Editor {
    // 首页“游戏窗口”入口定向到常规，保留之前各分区的编辑草稿。
    pub(super) fn show_general(&mut self) {
        self.section = Section::General;
    }

    fn new(lib: &Library, id: &str) -> Self {
        let draft = if id.is_empty() {
            Draft::Global(lib.global().clone())
        } else {
            Draft::Instance(lib.game_overrides(id).cloned().unwrap_or_default())
        };
        Self {
            section: Section::General,
            draft,
            picker: None,
            pending: false,
            deadline: None,
        }
    }

    /// 无效输入或磁盘写入失败时保留草稿，仅在玩家修改、离页或启动时重试。
    pub(super) fn write_failed(&self) -> bool {
        self.pending && self.deadline.is_none()
    }
}

/// 只有此处提交整组偏好。快速键入合并写盘，启动和关闭窗口会同步刷新。
pub(super) fn flush(dialog: &mut Dialog, lib: &mut Library) -> Result<()> {
    let Some(editor) = dialog.game.as_mut().filter(|e| e.pending) else {
        return Ok(());
    };
    editor.deadline = None;
    // 配置层先核对变量名，再提交草稿。将具体行号直接显示在错误栏，方便定位输入框。
    match &editor.draft {
        Draft::Global(value) => lib.set_global(value)?,
        Draft::Instance(local) => lib.set_game_overrides(&dialog.scope, local)?,
    }
    editor.pending = false;
    dialog.error.clear();
    Ok(())
}

pub(super) fn poll_file(dialog: &mut Dialog, lib: &mut Library) -> Result<()> {
    let Some(editor) = dialog.game.as_mut() else {
        return Ok(());
    };
    if let Some(result) = Task::take(&mut editor.picker)
        && let Some((kind, path)) = result?
    {
        let path = path
            .to_str()
            .context("所选库文件路径无法转换为 UTF-8。")?
            .to_owned();
        // 选择按钮只在库已启用时可用。返回的文件只改路径，开关仍可独立跟随全局。
        match &mut editor.draft {
            Draft::Global(value) => kind.field(value).path = path,
            Draft::Instance(local) => kind.local(local).path = Some(path),
        }
        editor.pending = true;
        flush(dialog, lib)?;
    }
    Ok(())
}

pub(super) fn show(ui: &mut Ui, area: Rect, lib: &mut Library, dialog: &mut Dialog) -> Result<()> {
    let editor = dialog
        .game
        .get_or_insert_with(|| Editor::new(lib, &dialog.scope));
    let original = editor.draft.clone();
    let previous = editor.section;
    // 四个子页共享固定标签栏，滚动只发生在下面的编辑区。实例继承状态一直留在右端。
    let bar = rect(area.left(), area.top(), area.width(), 42.);
    ui.painter()
        .hline(bar.x_range(), bar.bottom(), Stroke::new(1_f32, DIVIDER));
    let available = if matches!(editor.draft, Draft::Instance(_)) {
        bar.width() - 126.
    } else {
        bar.width()
    };
    let sections = [
        (Section::General, "settings", tr("常规")),
        (Section::Tweaks, "repair", tr("微调")),
        (Section::Commands, "terminal", tr("自定义命令")),
        (Section::Environment, "variable", tr("环境变量")),
    ];
    // 标签区和右侧继承状态独立分配宽度。按实际标题宽度排列，缩放后仍保留可读的栏目名。
    let tabs = sections.map(|(_, icon, title)| (icon, title));
    let index = sections
        .iter()
        .position(|(id, _, _)| *id == previous)
        .expect("当前分区在导航中");
    let strip = bar.with_max_x(bar.left() + available);
    if let Some(next) = widgets::tab_strip(ui, strip, &tabs, index) {
        editor.section = sections[next].0;
    }
    if let Draft::Instance(local) = &mut editor.draft {
        let mode = rect(bar.right() - 117., bar.center().y - 17., 117., 34.);
        if inheritance_menu(ui, mode, local) {
            // 整组复位后忽略之前打开的文件选择器，防止旧路径再次覆盖当前值。
            editor.picker = None;
        }
    }
    let body = Rect::from_min_max(pos2(area.left(), bar.bottom() + 2.), area.max);
    // 内容区保持固定身份，切换分组时只让下方表单入场。滚动位置仍由各分组单独保存。
    let mut pane = widgets::pane(ui, body, "game-options");
    crate::design::liquid::page(&mut pane, "game-section", editor.section);
    pane.spacing_mut().item_spacing.y = 0.;
    // 实例画面中的有效值只用一帧。改动全局时，即便实例正在编辑其他字段也能即时跟随。
    let mut resolved;
    let (value, local) = match &mut editor.draft {
        Draft::Global(value) => (value, None),
        Draft::Instance(local) => {
            resolved = local.effective(lib.global());
            (&mut resolved, Some(local))
        }
    };
    ScrollArea::vertical()
        .id_salt(editor.section)
        .auto_shrink([false, false])
        .show(&mut pane, |ui| match editor.section {
            Section::General => general(ui, value, local, body.height()),
            Section::Tweaks => tweaks(ui, value, local, &mut editor.picker),
            Section::Commands => commands(ui, value, local, &lib.root),
            Section::Environment => environment(ui, value, local, lib.global()),
        });
    let now = Instant::now();
    // 只比较真正要写入磁盘的部分。上游全局值变化不会触发实例写盘。
    let edited = original != editor.draft;
    if edited {
        if editor.write_failed() {
            dialog.error.clear();
        }
        editor.pending = match &editor.draft {
            Draft::Global(value) => value != lib.global(),
            Draft::Instance(local) => lib
                .game_overrides(&dialog.scope)
                .map_or_else(|| local != &Overrides::default(), |saved| saved != local),
        };
        editor.deadline = editor.pending.then_some(now + Duration::from_millis(320));
        ui.ctx().request_repaint();
    }
    if editor.pending
        && (previous != editor.section
            || (edited && !ui.ctx().wants_keyboard_input())
            || editor.deadline.is_some_and(|until| now >= until))
    {
        // 有错误时定位回产生这份草稿的页面，保留输入框和修正入口。
        if let Err(error) = flush(dialog, lib) {
            dialog.game.as_mut().expect("游戏草稿已建立").section = previous;
            return Err(error);
        }
        // 可能先绘制实例窗口，再由全局窗口完成延时写入。下一帧让已打开的实例同步继承值。
        ui.ctx().request_repaint();
    } else if let Some(when) = editor.deadline {
        ui.ctx()
            .request_repaint_after(when.saturating_duration_since(now));
    }
    Ok(())
}

/// 标签栏右侧的状态覆盖四个游戏页签。整组恢复需要先展开菜单，避免一次误点清空命令或变量。
fn inheritance_menu(ui: &Ui, area: Rect, local: &mut Overrides) -> bool {
    if *local == Overrides::default() {
        glyph(
            ui,
            "inherit",
            centered(area.left_center() + vec2(19., 0.), 17.),
            MINT,
        );
        line(
            ui,
            rect(
                area.left() + 35.,
                area.top(),
                area.width() - 35.,
                area.height(),
            ),
            tr("跟随全局"),
            14.,
            false,
            MINT,
            Align::Min,
        );
        ui.interact(area, ui.id().with("all-inherited"), Sense::hover())
            .on_hover_text(tr("直接修改任意一项，即可单独设置此实例"));
        return false;
    }
    let response = btn(
        ui,
        area,
        "reset",
        tr("独立设置"),
        tr("恢复此实例的游戏设置"),
        Tone::Plain,
    );
    let mut reset = false;
    Popup::menu(&response).show(|ui| {
        if ui.button(tr("全部游戏设置恢复跟随全局"))
            .on_hover_text(tr("仅清除此实例在四个游戏页签的独立设置，包括自定义命令和环境变量。保留游戏时长、Java 和 JVM 设置。"))
            .clicked() {
            *local = Overrides::default();
            reset = true;
            ui.close();
        }
    });
    reset
}

/// 继承中的链条只作轻量提示。改动后用高亮回转箭头标出可以逐项恢复的位置。
/// 图标始终保留独立的点击区域，按下时不会顺带切换旁边的游戏选项。
fn source_icon(ui: &Ui, area: Rect, title: &str, independent: bool) -> bool {
    let (icon, tip) = if independent {
        ("reset", format!("「{title}」已独立设置，点击恢复跟随全局"))
    } else {
        ("inherit", format!("「{title}」跟随全局，点击固定当前值"))
    };
    let r = hit(ui, area, ("game-source", title), &tip);
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, tip.as_str()));
    let hover = r.hovered() || r.has_focus();
    row_highlight(ui, r.id, area, hover, HOVER);
    // 固定图标的命中区域，只缩放内部图形，恢复继承时也能连续过渡。
    let amount = liquid::ease(ui.ctx(), r.id.with("override"), independent || hover);
    let color = liquid::mix(MUTED.gamma_multiply(0.72), MINT, amount);
    glyph(
        ui,
        icon,
        centered(area.center(), 16. + 2. * amount),
        color,
    );
    r.clicked()
}

/// 字段同时绑定当前显示值与实例中的对应覆盖项。全局窗口只绘制原控件，不占用图标列。
/// 玩家直接改动时自动独立；即使没有改动，也可点击链条固定与当前全局相同的值。
struct Field<'a, T> {
    value: &'a mut T,
    local: Option<&'a mut Option<T>>,
}

impl<T: Clone + PartialEq> Field<'_, T> {
    fn edit(
        self,
        ui: &mut Ui,
        mut area: Rect,
        title: &str,
        draw: impl FnOnce(&mut Ui, Rect, &mut T),
    ) {
        let Some(local) = self.local else {
            draw(ui, area, self.value);
            return;
        };
        let icon = centered(area.right_center() - vec2(16., 0.), 30.);
        area.max.x -= 37.;
        let before = self.value.clone();
        draw(ui, area, self.value);
        if before != *self.value {
            *local = Some(self.value.clone());
        }
        if source_icon(ui, icon, title, local.is_some()) {
            *local = local.is_none().then(|| self.value.clone());
        }
    }
}

/// 同一字段名分别定位有效值与可选覆盖值，避免将一个选项的修改写入另一个设置。
macro_rules! field {
    ($value:ident, $local:ident, $name:ident) => {
        Field {
            value: &mut $value.$name,
            local: $local.as_deref_mut().map(|overrides| &mut overrides.$name),
        }
    };
}

/// 使用绘制时的系统粗体测量标题，兼顾中文、英文及不同系统字体的字宽差异。
fn label_width(ui: &Ui, text: &str, size: f32) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), face(size, true), TEXT)
        .size()
        .x
        .ceil()
}

/// 组标题与其下的开关、编辑框共用起始边距。右侧为动作或提示留出的空间由调用处决定。
fn group(ui: &Ui, row: Rect, icon: &str, title: &str) {
    glyph(
        ui,
        icon,
        centered(row.left_center() + vec2(11., 0.), 18.),
        MINT,
    );
    line(
        ui,
        rect(row.left() + 28., row.top(), row.width() - 28., row.height()),
        title,
        16.,
        true,
        TEXT,
        Align::Min,
    );
}

/// 安全提示和功能说明随可用宽度换行，实际占用的高度参与滚动范围计算。
fn note(ui: &mut Ui, text: &str) {
    let width = (ui.available_width() - 20.).max(1.);
    let galley = ui
        .painter()
        .layout(text.to_owned(), face(13., false), MUTED, width);
    let row = widgets::slot(ui, galley.size().y + 8.);
    ui.painter().galley(row.min + vec2(6., 4.), galley, MUTED);
}

fn divider(ui: &mut Ui, gap: f32) {
    let row = widgets::slot(ui, gap);
    ui.painter()
        .hline(row.x_range(), row.center().y, Stroke::new(1.0_f32, DIVIDER));
}

/// 整行支持键盘与鼠标操作。禁用时只响应悬浮提示，仍可查看依赖关系。
fn switch(
    ui: &Ui,
    row: Rect,
    key: impl std::hash::Hash,
    title: &str,
    on: &mut bool,
    enabled: bool,
    tip: &str,
) {
    let response = if enabled {
        hit(ui, row, key, tip)
    } else {
        ui.interact(row, ui.id().with(key), Sense::hover())
            .on_hover_text(tip)
    };
    if enabled && response.clicked() {
        *on = !*on;
    }
    // 环境变量行只绘制开关，辅助功能仍需要对应的名称和切换后的状态。
    let label = if title.is_empty() { tip } else { title };
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, *on, label));
    // 滚出视口的变量行仅保留交互信息，跳过绘制。
    if !ui.is_rect_visible(row) {
        return;
    }
    row_highlight(
        ui,
        response.id,
        row.shrink2(vec2(0., 1.)),
        enabled && (response.hovered() || response.has_focus()),
        HOVER,
    );
    let text = if enabled {
        TEXT
    } else {
        MUTED.gamma_multiply(0.65)
    };
    if !title.is_empty() {
        line(
            ui,
            rect(row.left() + 10., row.top(), row.width() - 70., row.height()),
            title,
            14.,
            false,
            text,
            Align::Min,
        );
    }
    let track = Rect::from_center_size(row.right_center() - vec2(27., 0.), vec2(35., 19.));
    paint_switch(ui, response.id, track, *on, enabled);
}

/// 使用数值控件原有的拖动微调与点击输入，受约束的整数直接进入本机窗口参数。
fn dimension(ui: &mut Ui, field: Rect, value: Field<'_, u16>, name: &str) {
    value.edit(ui, field, name, |ui, area, number| {
        let mut pane = widgets::pane(ui, area, name);
        // 数字控件自带文字内边距。按 28 像素行框收紧上下留白，保留完整的圆角描边。
        pane.spacing_mut().button_padding.y = 2.;
        pane.spacing_mut().interact_size = area.size();
        pane.put(area, DragValue::new(number).range(1..=u16::MAX).speed(1.0))
            .on_hover_text(format!("{name}，点击输入或左右拖动"));
    });
}

fn general(ui: &mut Ui, value: &mut Global, mut local: Option<&mut Overrides>, height: f32) {
    // 按最长组名和两组尺寸控件计算分栏所需的最小宽度。实例的宽、高各自保留一个继承图标。
    let instance = local.is_some();
    let extra = if instance { 37. } else { 0. };
    let column = [tr("游戏窗口"), tr("控制台"), tr("游戏时长")]
        .map(|title| label_width(ui, title, 16.) + 42.)
        .into_iter()
        .fold(132., f32::max);
    let needed = 243. + 2. * extra + label_width(ui, tr("窗口大小"), 15.) + 16.;
    // 扣除右侧滚动条的预留空间后决定是否分栏，与实际的设置行宽度保持一致。
    let usable = ui.available_width() - 8.;
    let column = column.max((usable * 0.22).min(190.));
    let stacked = usable < column + needed;
    // 窄窗口把三个组名放到各自的设置行上方，输入框保持可完整编辑五位数的宽度。
    let heading = if stacked { 31. } else { 0. };
    // 三组开关在矮窗口中压缩组间留白，保证输入框和继承图标始终有独立高度。
    let short = height < 460.;
    let inset = if short { 3. } else { 6. };
    let gap = if short { 9. } else { 14. };
    let overhead = 2. * gap + 3. * (heading + inset * 2.) + 12.;
    let h = ((height - overhead) / 11.).clamp(32., 44.).floor();
    let body = |mut row: Rect| {
        if !stacked {
            row.min.x += column;
        }
        row
    };
    // 仅在可交互的字段列绘制连续底板，组名保留在左侧。空间不足时标题换到该组上方。
    let first_row = |ui: &mut Ui, icon: &str, title: &str, count: usize| {
        if stacked {
            let title_row = widgets::slot(ui, heading);
            group(ui, title_row, icon, title);
        }
        ui.add_space(inset);
        let row = widgets::slot(ui, h);
        if !stacked {
            group(ui, rect(row.left(), row.top(), column - 8., h), icon, title);
        }
        // 底板与字段使用同一组坐标，滚动时依靠视口统一裁剪。
        let field = body(row);
        let panel = rect(
            field.left(),
            field.top() - inset,
            field.width(),
            h * count as f32 + 2. * inset,
        );
        ui.painter().rect_filled(panel, CORNER_RADIUS, PANEL);
        field
    };
    ui.add_space(8.);
    let field = first_row(ui, "screen", tr("游戏窗口"), 4);
    line(
        ui,
        rect(
            field.left() + 10.,
            field.top(),
            field.width() - 243. - 2. * extra,
            h,
        ),
        tr("窗口大小"),
        14.,
        false,
        TEXT,
        Align::Min,
    );
    let right = field.right();
    let y = field.center().y - 14.;
    dimension(
        ui,
        rect(right - 225. - 2. * extra, y, 77. + extra, 28.),
        field!(value, local, width),
        tr("宽度（像素）"),
    );
    glyph(
        ui,
        "exit",
        centered(pos2(right - 132. - extra, y + 14.), 14.),
        MUTED,
    );
    dimension(
        ui,
        rect(right - 116. - extra, y, 77. + extra, 28.),
        field!(value, local, height),
        tr("高度（像素）"),
    );
    line(
        ui,
        rect(right - 33., y, 27., 28.),
        "px",
        13.,
        false,
        MUTED,
        Align::Center,
    );

    // 依赖原生桌面能力的选项按平台开放，无法识别窗口时不把进程创建当作窗口出现。
    let available = !cfg!(target_os = "linux") || std::env::var_os("DISPLAY").is_some();
    let toggle =
        |ui: &mut Ui, key: &str, title: &str, on: Field<'_, bool>, enabled: bool, tip: &str| {
            let row = body(widgets::slot(ui, h));
            on.edit(ui, row, title, |ui, area, on| {
                switch(ui, area, key, title, on, enabled, tip)
            });
        };
    toggle(
        ui,
        "maximize",
        tr("启动时最大化游戏窗口"),
        field!(value, local, maximize),
        available && !cfg!(target_os = "macos"),
        if cfg!(target_os = "macos") {
            tr("macOS 不支持自动最大化")
        } else if cfg!(target_os = "linux") {
            tr("需要 X11 或 XWayland")
        } else {
            tr("还原后使用上方窗口大小")
        },
    );
    toggle(
        ui,
        "hide-launcher",
        tr("游戏窗口出现时隐藏启动器"),
        field!(value, local, hide_launcher),
        available,
        if cfg!(target_os = "linux") {
            tr("需要 X11 或 XWayland")
        } else {
            tr("游戏结束后恢复启动器")
        },
    );
    toggle(
        ui,
        "quit-launcher",
        tr("游戏关闭时退出启动器"),
        field!(value, local, quit_launcher),
        true,
        tr("最后一个游戏正常结束并完成退出后命令后自动退出，崩溃时保留诊断"),
    );
    ui.add_space(inset + gap);
    let row = first_row(ui, "terminal", tr("控制台"), 3);
    let title = tr("游戏启动时显示控制台");
    field!(value, local, show_console).edit(ui, row, title, |ui, area, on| {
        switch(
            ui,
            area,
            "console",
            title,
            on,
            true,
            tr("自动打开该实例的实时日志"),
        );
    });
    toggle(
        ui,
        "crash",
        tr("游戏崩溃时显示控制台"),
        field!(value, local, crash_console),
        true,
        tr("崩溃时优先保留诊断日志"),
    );
    toggle(
        ui,
        "close-log",
        tr("游戏退出时隐藏控制台"),
        field!(value, local, hide_console),
        true,
        tr("只关闭对应实例的日志窗口"),
    );
    ui.add_space(inset + gap);
    let row = first_row(ui, "clock", tr("游戏时长"), 4);
    let title = if instance {
        tr("显示此实例的游戏时长")
    } else {
        tr("显示单个实例的游戏时长")
    };
    field!(value, local, show_time).edit(ui, row, title, |ui, area, on| {
        switch(ui, area, "show-time", title, on, true, "");
    });
    toggle(
        ui,
        "record",
        if instance {
            tr("记录此实例的游戏时长")
        } else {
            tr("记录每个实例的游戏时长")
        },
        field!(value, local, record_time),
        true,
        tr("关闭后保留已有记录，下次启动起生效"),
    );
    toggle(
        ui,
        "total",
        tr("显示所有实例的总时长"),
        field!(value, local, show_total),
        true,
        if instance {
            tr("选中此实例时，显示整个实例库的总时长")
        } else {
            tr("包含实例库中的所有实例")
        },
    );
    toggle(
        ui,
        "hours",
        tr("始终以小时为单位显示"),
        field!(value, local, hours_only),
        value.show_time || value.show_total,
        tr("小时数保留两位小数"),
    );
    ui.add_space(inset + 4.);
}

/// 单行输入使用稳定的局部标识，路径和命令过长时在文本框内横向滚动。
fn input(
    ui: &mut Ui,
    area: Rect,
    key: impl std::hash::Hash,
    text: &mut String,
    hint: &str,
    enabled: bool,
) -> Response {
    let mut pane = widgets::pane(ui, area, key);
    if !enabled {
        pane.disable();
    }
    pane.put(
        area,
        TextEdit::singleline(text)
            .id(pane.id().with("edit"))
            .font(face(14., false))
            .margin(Margin::symmetric(10, 6))
            .desired_width((area.width() - 20.).max(1.))
            .min_size(area.size())
            .hint_text(hint),
    )
}

fn tweaks(
    ui: &mut Ui,
    value: &mut Global,
    mut local: Option<&mut Overrides>,
    picker: &mut LibraryPicker,
) {
    // 实验性标记属于旧版服务。让它与组名分居标题行两侧，英文长标题也不会覆盖开关。
    ui.add_space(12.);
    let header = widgets::slot(ui, 30.);
    group(ui, header, "globe", tr("旧版服务"));
    line(
        ui,
        header.shrink2(vec2(10., 0.)),
        tr("实验性"),
        13.,
        true,
        AMBER,
        Align::Max,
    );
    let field = widgets::slot(ui, 38.);
    let title = tr("模拟旧版在线服务");
    field!(value, local, legacy_online).edit(ui, field, title, |ui, area, on| {
        switch(
            ui,
            area,
            "legacy",
            title,
            on,
            true,
            tr("只应用于使用早期在线服务的客户端"),
        );
    });
    note(
        ui,
        tr("首次使用会下载 LegacyFix，用于旧版皮肤、披风和服务器登录。"),
    );
    divider(ui, 22.);
    let header = widgets::slot(ui, 30.);
    group(ui, header, "cube", tr("本地库"));
    note(ui, tr("路径留空时优先查找系统库，找不到时使用游戏附带的库"));
    ui.add_space(4.);

    // 文件按钮和可编辑路径共用同一个字段。取消选择时保留原路径，没有额外的保存按钮。
    let suffix = if cfg!(windows) {
        "dll"
    } else if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    for kind in [LibraryKind::Glfw, LibraryKind::OpenAl, LibraryKind::Sdl] {
        let label = kind.label();
        let library = kind.field(value);
        let mut preference = local.as_deref_mut().map(|options| kind.local(options));
        let title = format!("{} {label}", tr("使用系统"));
        // 路径编辑框与库开关对齐，共享整行宽度，末端留给选择器和单项继承按钮。
        let control = widgets::slot(ui, 38.);
        field!(library, preference, enabled).edit(ui, control, &title, |ui, area, on| {
            switch(
                ui,
                area,
                label,
                &title,
                on,
                true,
                tr("关闭时使用游戏附带的库"),
            );
        });
        let entry = widgets::slot(ui, 42.);
        let field = rect(
            control.left() + 10.,
            entry.top() + 2.,
            control.width() - 10.,
            35.,
        );
        let hint = if cfg!(windows) {
            match kind {
                LibraryKind::Glfw => "glfw3.dll",
                LibraryKind::OpenAl => "OpenAL32.dll",
                LibraryKind::Sdl => "SDL3.dll",
            }
        } else if cfg!(target_os = "macos") {
            match kind {
                LibraryKind::Glfw => "libglfw.dylib",
                LibraryKind::OpenAl => "libopenal.dylib",
                LibraryKind::Sdl => "libSDL3.dylib",
            }
        } else {
            match kind {
                LibraryKind::Glfw => "libglfw.so",
                LibraryKind::OpenAl => "libopenal.so",
                LibraryKind::Sdl => "libSDL3.so",
            }
        };
        // 库路径与右侧的文件选择器共享一个继承按钮。关闭库之后也允许单独恢复路径。
        let enabled = library.enabled;
        field!(library, preference, path).edit(
            ui,
            field,
            &format!("{label} {}", tr("库路径")),
            |ui, area, path| {
                let mut text = area;
                text.max.x -= 46.;
                input(ui, text, ("library", label), path, hint, enabled);
                let choose = centered(area.right_center() - vec2(25., 0.), 33.);
                if widgets::tool(
                    ui,
                    choose,
                    "folder",
                    &format!("选择 {label} 库文件"),
                    Tone::Tab,
                    enabled && picker.is_none(),
                ) {
                    *picker = Some(Task::start(ui.ctx(), tr("选择本地库"), move |job| {
                        let path = rfd::FileDialog::new()
                            .set_title(format!("选择 {label} 库"))
                            .add_filter(tr("动态库"), &[suffix])
                            .add_filter(tr("所有文件"), &["*"])
                            .pick_file();
                        job.check()?;
                        Ok(path.map(|path| (kind, path)))
                    }));
                }
            },
        );
        ui.add_space(12.);
    }
}

/// 命令在后台直接运行，不把 Shell 语法当作动态模板。单击变量名可复制完整占位符。
fn commands(
    ui: &mut Ui,
    value: &mut Global,
    mut local: Option<&mut Overrides>,
    root: &std::path::Path,
) {
    ui.add_space(12.);
    let mut command_row = |key: &str, title: &str, hint: &str, command: Field<'_, String>| {
        let row = widgets::slot(ui, 46.);
        line(
            ui,
            rect(row.left() + 4., row.top(), 104., row.height()),
            title,
            14.,
            true,
            TEXT,
            Align::Min,
        );
        let field = rect(row.left() + 110., row.top() + 6., row.width() - 114., 34.);
        // 显式清空命令可以在此实例跳过全局脚本。点击还原图标才重新启用继承。
        let overridden = command
            .local
            .as_deref()
            .is_some_and(|custom| custom.is_some());
        command.edit(ui, field, title, |ui, area, text| {
            input(
                ui,
                area,
                key,
                text,
                if overridden {
                    tr("此实例不执行该命令")
                } else {
                    hint
                },
                true,
            )
            .on_hover_text(tr("填写程序路径和参数，含空格的路径用引号括起"));
        });
    };
    command_row(
        "pre-load",
        tr("加载前命令"),
        tr("读取实例元数据之前运行"),
        field!(value, local, pre_load),
    );
    command_row(
        "pre-launch",
        tr("启动前命令"),
        tr("Java 和游戏文件就绪后运行"),
        field!(value, local, pre_launch),
    );
    command_row(
        "wrapper",
        tr("包装器命令"),
        tr("程序及参数后自动追加 Java 路径和游戏参数"),
        field!(value, local, wrapper),
    );
    command_row(
        "post-exit",
        tr("退出后命令"),
        tr("游戏正常退出或崩溃后运行"),
        field!(value, local, post_exit),
    );
    divider(ui, 24.);
    let header = widgets::slot(ui, 34.);
    group(ui, header, "variable", tr("命令变量"));
    let info = rect(
        header.left() + 160.,
        header.top(),
        header.width() - 166.,
        34.,
    );
    line(
        ui,
        info,
        tr("点击变量名复制"),
        13.,
        false,
        MUTED,
        Align::Max,
    );
    // 变量名和说明都用实测宽度选列数，窄屏切为一列，完整保留点击复制的变量名。
    let variables = [
        ("$INST_NAME", tr("实例名称")),
        ("$INST_ID", tr("实例目录名")),
        ("$INST_DIR", tr("实例绝对路径")),
        ("$INST_MC_DIR", tr("游戏绝对路径")),
        ("$INST_JAVA", tr("Java 程序路径")),
        ("$INST_JAVA_ARGS", tr("已脱敏的启动参数")),
    ];
    let name_span = variables
        .iter()
        .map(|(name, _)| label_width(ui, name, 13.))
        .fold(0., f32::max);
    let detail_span = variables
        .iter()
        .map(|(_, detail)| label_width(ui, detail, 13.))
        .fold(0., f32::max);
    let columns = if header.width() >= 2. * (name_span + detail_span + 48.) {
        2
    } else {
        1
    };
    for items in variables.chunks(columns) {
        let row = widgets::slot(ui, 34.);
        let span = row.width() / columns as f32;
        for (index, &(name, detail)) in items.iter().enumerate() {
            let slot = rect(
                row.left() + index as f32 * span,
                row.top(),
                span - 4.,
                row.height(),
            );
            let response = hit(ui, slot, name, tr("复制为独立命令参数"));
            response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name));
            // 图标始终预留位置，悬停或键盘选择时不会挤动说明文字。
            if response.hovered() || response.has_focus() {
                ui.painter().rect_filled(slot, CORNER_RADIUS, HOVER);
                glyph(
                    ui,
                    "copy",
                    centered(slot.right_center() - vec2(13., 0.), 15.),
                    MINT,
                );
            }
            line(
                ui,
                rect(slot.left() + 6., slot.top(), name_span, slot.height()),
                name,
                13.,
                true,
                MINT,
                Align::Min,
            );
            line(
                ui,
                rect(
                    slot.left() + name_span + 16.,
                    slot.top(),
                    slot.width() - name_span - 42.,
                    slot.height(),
                ),
                detail,
                13.,
                false,
                MUTED,
                Align::Min,
            );
            if response.clicked() {
                ui.ctx().copy_text(name.to_owned());
            }
        }
    }
    ui.add_space(10.);
    let path = root.display().to_string();
    note(
        ui,
        tr("加载前仅提供已设的 JVM 参数，Java 路径尚未确定。包装器在游戏目录运行。"),
    );
    let work = widgets::slot(ui, 24.);
    let label = line(
        ui,
        work,
        tr("其余命令的工作目录"),
        13.,
        false,
        MUTED,
        Align::Min,
    );
    if widgets::path_line(
        ui,
        rect(
            work.left() + label + 10.,
            work.top(),
            work.width() - label - 14.,
            24.,
        ),
        &path,
        13.,
        MUTED,
    ) {
        ui.interact(work, ui.id().with("command-root"), Sense::hover())
            .on_hover_text(path);
    }
    ui.add_space(8.);
}

/// 变量按名称独立继承。只将实际编辑过的行写回实例，其他行仍能接收全局修改。
fn environment(
    ui: &mut Ui,
    value: &mut Global,
    mut local: Option<&mut Overrides>,
    global: &Global,
) {
    // 与生效时共用合并顺序。显示行号会受全局增删影响，绝不能把它直接当作实例行号。
    let sources = local
        .as_deref()
        .map(|overrides| overrides.variable_sources(global));
    ui.add_space(18.);
    let header = widgets::slot(ui, 30.);
    group(ui, header, "variable", tr("自定义变量"));
    let description = rect(
        header.left() + 160.,
        header.top(),
        header.width() - 166.,
        30.,
    );
    line(
        ui,
        description,
        if local.is_some() {
            tr("停用继承的变量仅对此实例生效")
        } else {
            tr("仅传给游戏与自定义命令，不修改系统环境")
        },
        13.,
        false,
        MUTED,
        Align::Max,
    );
    ui.add_space(10.);
    let labels = widgets::slot(ui, 30.);
    let left = labels.left() + 57.;
    let span = (labels.width() - 118.) * 0.38;
    let right = left + span + 10.;
    for (offset, w, title) in [
        (left, span, tr("变量名")),
        (right, labels.right() - right - 45., tr("值")),
    ] {
        line(
            ui,
            rect(offset + 8., labels.top(), w, 30.),
            title,
            13.,
            true,
            MUTED,
            Align::Min,
        );
    }
    let mut remove = None;
    let mut empty = Variable {
        enabled: true,
        name: String::new(),
        value: String::new(),
    };
    let count = value.environment.len();
    let new_index = local
        .as_deref()
        .map_or(count, |overrides| overrides.environment.len());
    for (i, variable) in value
        .environment
        .iter_mut()
        .chain(std::iter::once(&mut empty))
        .enumerate()
    {
        let row = widgets::slot(ui, 43.);
        let blank = i == count;
        let source = sources.as_ref().and_then(|items| items.get(i)).copied();
        let (parent, index) = match source {
            Some(VariableSource::Inherited(g)) => (Some(g), None),
            Some(VariableSource::Replaced(g, own)) => (Some(g), Some(own)),
            Some(VariableSource::Added(own)) => (None, Some(own)),
            None if blank => (None, None),
            None => (None, Some(i)),
        };
        // 同一全局名称从继承切换到独立后，值输入框继续沿用原标识，输入焦点和光标不丢失。
        let key = if let Some(parent) = parent {
            Id::new(("inherited-variable", &global.environment[parent].name))
        } else {
            Id::new(("own-variable", index.unwrap_or(new_index)))
        };
        let original = variable.clone();
        let toggle = rect(row.left(), row.top(), 54., row.height());
        if blank {
            glyph(ui, "add", centered(toggle.center(), 17.), MINT);
        } else {
            let enabled = variable.enabled;
            switch(
                ui,
                toggle,
                ("enable", key),
                "",
                &mut variable.enabled,
                true,
                if enabled {
                    tr("停用变量")
                } else {
                    tr("启用变量")
                },
            );
        }
        let y = row.center().y - 18.;
        let field = rect(left, y, span, 36.);
        // 全局名称负责标识覆盖对象，实例可修改其值和开关。自建行可自由改名；
        // 输入过程暂时与父项同名时沿用本地编号，允许继续输入更长的名称。
        let name_focus = if parent.is_some() && index.is_none() {
            let text = field.shrink2(vec2(10., 0.));
            widgets::path_line(ui, text, &variable.name, 14., MUTED);
            ui.interact(field, ui.id().with(("name", key)), Sense::hover())
                .on_hover_text(format!(
                    "继承全局变量 {}，可直接修改右侧的值",
                    variable.name
                ));
            false
        } else {
            input(
                ui,
                field,
                ("name", index.unwrap_or(new_index)),
                &mut variable.name,
                if blank {
                    tr("添加变量")
                } else {
                    tr("变量名")
                },
                true,
            )
            .gained_focus()
        };
        let content = input(
            ui,
            rect(right, y, row.right() - right - 45., 36.),
            ("value", key),
            &mut variable.value,
            if blank { tr("输入变量值") } else { "" },
            true,
        );
        // 仅在键盘焦点刚移入时滚动到目标，用户随后仍可自由滚动检查其他行。
        if name_focus || content.gained_focus() {
            content.scroll_to_me(None);
        }
        if blank {
            continue;
        }
        let action = centered(row.right_center() - vec2(20., 0.), 33.);
        if let Some(local) = local.as_deref_mut() {
            // 全局行的末列是继承切换。关闭开关会覆盖为停用，点击还原则只移除本地覆盖。
            if parent.is_some() && source_icon(ui, action, &original.name, index.is_some()) {
                if let Some(index) = index {
                    remove = Some(index);
                } else {
                    local.environment.push(original);
                }
                continue;
            }
            if original != *variable {
                if let Some(index) = index {
                    local.environment[index] = variable.clone();
                } else {
                    local.environment.push(variable.clone());
                }
            }
        }
        if parent.is_none()
            && btn(
                ui,
                action,
                "trash",
                "",
                &format!("移除第 {} 行变量", i + 1),
                Tone::Tab,
            )
            .clicked()
        {
            remove = index;
        }
    }
    // 只有编辑过的行进入偏好。清空变量值表示传递空字符串，移除整行才恢复系统默认。
    let rows = if let Some(local) = local {
        &mut local.environment
    } else {
        &mut value.environment
    };
    if let Some(index) = remove {
        rows.remove(index);
    }
    if !empty.name.is_empty() || !empty.value.is_empty() {
        rows.push(empty);
        ui.ctx().request_repaint();
    }
    ui.add_space(10.);
    note(
        ui,
        tr("变量值保存在本机配置文件中，请勿填写密码或访问令牌。"),
    );
    ui.add_space(8.);
}
