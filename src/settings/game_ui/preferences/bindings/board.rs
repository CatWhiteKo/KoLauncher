//! 共用一套键帽完成占用预览、按键筛选和录入。实体键盘拿不到的左右修饰键、小键盘可以直接点选。
use super::{Chord, Modifier, Risk, Sheet, UNKNOWN, t};
use crate::{
    design::{
        self, AMBER, ERROR, MINT, MUTED, PANEL, TEXT, Tone, centered, glyph, hit, line, rect,
    },
    settings::widgets,
};
use egui::*;

const MAIN: [&str; 6] = [
    "escape f1 f2 f3 f4 f5 f6 f7 f8 f9 f10 f11 f12",
    "grave.accent 1 2 3 4 5 6 7 8 9 0 minus equal backspace",
    "tab q w e r t y u i o p left.bracket right.bracket backslash",
    "caps.lock a s d f g h j k l semicolon apostrophe enter",
    "left.shift z x c v b n m comma period slash right.shift",
    "left.control left.alt space right.alt right.control left up down right",
];
const EXTRA: [&str; 6] = [
    "f13 f14 f15 f16 f17 f18 f19 f20 f21 f22 f23 f24",
    "print.screen scroll.lock pause num.lock keypad.divide keypad.multiply keypad.subtract",
    "insert home page.up keypad.7 keypad.8 keypad.9 keypad.add",
    "delete end page.down keypad.4 keypad.5 keypad.6 keypad.enter",
    "left.win right.win menu keypad.1 keypad.2 keypad.3 keypad.equal",
    "left up down right keypad.0 keypad.decimal",
];

/// 英文键帽与游戏内部名称分离；方向键走原生 SVG，不依赖当前字体包含箭头字符。
fn legend(key: &str) -> (&str, f32) {
    match key {
        "escape" => ("Esc", 1.4),
        "grave.accent" => ("Grv", 1.),
        "minus" => ("-", 1.),
        "equal" => ("=", 1.),
        "backspace" => ("Bksp", 2.),
        "tab" => ("Tab", 1.5),
        "left.bracket" => ("[", 1.),
        "right.bracket" => ("]", 1.),
        "backslash" => ("\\", 1.5),
        "caps.lock" => ("Caps", 1.75),
        "semicolon" => (";", 1.),
        "apostrophe" => ("'", 1.),
        "enter" => ("Enter", 2.25),
        "left.shift" => ("Shift", 2.25),
        "right.shift" => ("Shift", 2.75),
        "comma" => (",", 1.),
        "period" => (".", 1.),
        "slash" => ("/", 1.),
        "left.control" | "right.control" => ("Ctrl", 1.5),
        "left.alt" | "right.alt" => ("Alt", 1.25),
        "space" => ("Space", 5.5),
        "print.screen" => ("PrtSc", 1.),
        "scroll.lock" => ("ScrLk", 1.),
        "num.lock" => ("Num", 1.),
        "page.up" => ("PgUp", 1.),
        "page.down" => ("PgDn", 1.),
        "insert" => ("Ins", 1.),
        "delete" => ("Del", 1.),
        "left.win" => ("L Win", 1.),
        "right.win" => ("R Win", 1.),
        "keypad.divide" => ("Num /", 1.),
        "keypad.multiply" => ("Num *", 1.),
        "keypad.subtract" => ("Num -", 1.),
        "keypad.add" => ("Num +", 1.),
        "keypad.equal" => ("Num =", 1.),
        "keypad.decimal" => ("Num .", 1.),
        "keypad.enter" => ("Enter", 1.),
        key => (key.trim_start_matches("keypad."), 1.),
    }
}

struct Board<'a> {
    sheet: &'a Sheet,
    selected: Option<&'a str>,
    pressed: Option<String>,
}

impl Board<'_> {
    fn key(&mut self, ui: &Ui, cell: Rect, base: String, label: &str) {
        let cap = self.sheet.caps.get(&base);
        let mut tip = Chord::parse(&base).label();
        if let Some(cap) = cap {
            tip.push_str(&cap.tip);
            if cap.count > 6 {
                tip.push_str(&format!("\n+{}", cap.count - 6));
            }
        }
        let response = hit(ui, cell, ("keycap", &base), &tip);
        let active = self.selected == Some(base.as_str());
        let color = match cap.map(|value| value.risk) {
            Some(Risk::Duplicate) => ERROR,
            Some(Risk::Possible) => AMBER,
            Some(Risk::None) => MINT,
            None => MUTED,
        };
        // 按键底色区分空闲、已用、重合和未知上下文；描边只标记当前筛选或正在修改的键。
        let heat = design::liquid::ease(
            ui.ctx(),
            response.id,
            response.hovered() || response.has_focus(),
        );
        let fade = if active {
            0.38
        } else if cap.is_some() {
            0.18
        } else {
            0.
        };
        let face = cell.shrink(1.4);
        ui.painter().rect_filled(
            face,
            4.,
            design::liquid::mix(PANEL, color, fade + heat * 0.2),
        );
        if active {
            ui.painter()
                .rect_stroke(face, 4., Stroke::new(1.5_f32, color), StrokeKind::Inside);
        }
        let arrow = match base.as_str() {
            "key.keyboard.left" => Some("back"),
            "key.keyboard.right" => Some("forward"),
            "key.keyboard.up" => Some("up"),
            "key.keyboard.down" => Some("down"),
            _ => None,
        };
        if let Some(icon) = arrow {
            glyph(
                ui,
                icon,
                centered(face.center(), face.width().min(14.)),
                color,
            );
        } else {
            let font = ((face.width() - 2.) / (label.len() as f32 * 0.63)).clamp(9., 13.);
            line(ui, face, label, font, cap.is_some(), color, Align::Center);
        }
        if response.clicked() {
            self.pressed = Some(base);
        }
    }
}

/// 横向按实际宽度缩放，纵向保持六排；短窗由调用处连同动作列表一起滚动。
pub(super) fn draw(
    ui: &mut Ui,
    sheet: &Sheet,
    extra: bool,
    selected: Option<&str>,
) -> Option<String> {
    let height = (ui.available_width() / 20.).clamp(22., 32.);
    let slot = widgets::slot(ui, height * 6.);
    if !ui.is_rect_visible(slot) {
        return None;
    }
    let width = slot.width().min(860.);
    let region = Rect::from_center_size(slot.center(), vec2(width, slot.height()));
    let mouse = region.with_min_x(region.right() - (width * 0.16).clamp(60., 110.));
    let keyboard = region.with_max_x(mouse.left() - 8.);
    let mut board = Board {
        sheet,
        selected,
        pressed: None,
    };
    for (index, keys) in (if extra { EXTRA } else { MAIN }).iter().enumerate() {
        let units: f32 = keys.split_whitespace().map(|key| legend(key).1).sum();
        let mut left = keyboard.left();
        for key in keys.split_whitespace() {
            let (title, weight) = legend(key);
            let size = keyboard.width() * weight / units;
            let cell = rect(left, keyboard.top() + index as f32 * height, size, height);
            board.key(
                ui,
                cell,
                format!("key.keyboard.{key}"),
                &title.to_ascii_uppercase(),
            );
            left += size;
        }
    }
    // 主键在滚轮两侧，侧键沿左边排列；6 至 8 号键也能在不支持额外鼠标事件的平台上绑定。
    ui.painter()
        .rect_filled(mouse, CornerRadius::same(16), design::SURFACE);
    let pad = mouse.shrink(4.);
    let third = pad.width() / 3.;
    for (index, key) in ["left", "middle", "right"].into_iter().enumerate() {
        let cell = rect(
            pad.left() + index as f32 * third,
            pad.top() + 3.,
            third,
            height * 1.85,
        );
        board.key(ui, cell, format!("key.mouse.{key}"), ["1", "3", "2"][index]);
    }
    for index in 0..2 {
        let cell = rect(
            pad.left(),
            pad.top() + height * (2.1 + index as f32 * 1.2),
            third,
            height * 1.2,
        );
        board.key(
            ui,
            cell,
            format!("key.mouse.{}", index + 4),
            ["4", "5"][index],
        );
    }
    let palm = rect(
        pad.left() + third,
        pad.top() + height * 2.2,
        third * 2.,
        height * 2.,
    );
    glyph(
        ui,
        "area-pointer",
        centered(palm.center(), third.min(21.)),
        MUTED,
    );
    for index in 0..3 {
        let cell = rect(
            pad.left() + index as f32 * third,
            pad.bottom() - height - 2.,
            third,
            height,
        );
        board.key(
            ui,
            cell,
            format!("key.mouse.{}", index + 6),
            ["6", "7", "8"][index],
        );
    }
    board.pressed
}

fn keyboard(key: Key) -> Option<String> {
    // egui 的逻辑键可能已被布局或 Shift 变换；调用处优先传物理键，不能确定的键不猜测。
    let name = match key {
        Key::ArrowLeft => "left",
        Key::ArrowRight => "right",
        Key::ArrowUp => "up",
        Key::ArrowDown => "down",
        Key::PageUp => "page.up",
        Key::PageDown => "page.down",
        Key::Backtick => "grave.accent",
        Key::OpenBracket => "left.bracket",
        Key::CloseBracket => "right.bracket",
        Key::Quote => "apostrophe",
        Key::Equals => "equal",
        Key::Tab
        | Key::Backspace
        | Key::Enter
        | Key::Space
        | Key::Insert
        | Key::Delete
        | Key::Home
        | Key::End
        | Key::Comma
        | Key::Backslash
        | Key::Slash
        | Key::Minus
        | Key::Period
        | Key::Semicolon => key.name(),
        _ if (Key::A..=Key::Z).contains(&key)
            || (Key::Num0..=Key::Num9).contains(&key)
            || (Key::F1..=Key::F25).contains(&key) =>
        {
            key.name()
        }
        _ => return None,
    };
    Some(format!("key.keyboard.{}", name.to_ascii_lowercase()))
}

#[derive(Default)]
pub(super) struct Capture {
    pub(super) index: usize,
    modifier: Modifier,
    extra: bool,
    warning: Option<String>,
}

impl Capture {
    pub(super) fn new(index: usize, extra: bool) -> Self {
        Self {
            index,
            extra,
            ..Self::default()
        }
    }

    fn accept(&mut self, base: String, held: Modifiers, chords: bool) -> Option<Chord> {
        let count = usize::from(held.ctrl) + usize::from(held.alt) + usize::from(held.shift);
        if count > 1 || held.mac_cmd {
            self.warning = Some(t("一次只能使用一个修饰键。", "Use just one modifier.").to_owned());
            return None;
        }
        let modifier = if held.ctrl {
            Modifier::Ctrl
        } else if held.shift {
            Modifier::Shift
        } else if held.alt {
            Modifier::Alt
        } else {
            self.modifier
        };
        let chord = Chord { base, modifier };
        if let Err(error) = chord.encode("", chords) {
            self.warning = Some(error.to_string());
            return None;
        }
        Some(chord)
    }

    /// 录入层只接收获取焦点后的第一枚实体键，鼠标仅在专用区域采样，取消和外部点击绝不变成左键。
    pub(super) fn show(&mut self, parent: &Ui, sheet: &Sheet) -> (bool, Option<Chord>) {
        let row = &sheet.rows[self.index];
        let mut choice = None;
        let mut close = false;
        let modal = Modal::new(parent.id().with("capture-binding")).show(parent.ctx(), |ui| {
            let available = ui.ctx().content_rect().size() - vec2(44., 44.);
            ui.set_width(available.x.min(720.));
            ui.spacing_mut().item_spacing.y = 3.;
            let header = widgets::slot(ui, 32.);
            widgets::path_line(
                ui,
                header.with_max_x(header.right() - 76.),
                &row.title,
                16.,
                TEXT,
            );
            if widgets::tool(
                ui,
                centered(header.right_center() - vec2(52., 0.), 30.),
                "box-empty",
                t("取消分配", "Unbind"),
                Tone::Tab,
                true,
            ) {
                choice = Some(Chord::parse(UNKNOWN));
            }
            close = widgets::tool(
                ui,
                centered(header.right_center() - vec2(16., 0.), 30.),
                "close",
                t("取消 (Esc)", "Cancel (Esc)"),
                Tone::Tab,
                true,
            );
            let pad = widgets::slot(ui, 43.);
            ui.painter().rect_filled(pad, design::CORNER_RADIUS, PANEL);
            let hint = t(
                "按下新键，或在此按鼠标键",
                "Press a key or a mouse button here",
            );
            line(
                ui,
                pad,
                self.warning.as_deref().unwrap_or(hint),
                14.,
                true,
                if self.warning.is_some() { AMBER } else { MINT },
                Align::Center,
            );
            // 只接收最上层模态框的输入，离开窗口立即取消，避免切回时误绑切换窗口的快捷键。
            if ui.memory(|memory| memory.top_modal_layer() == Some(ui.layer_id())) {
                let event = ui.input_mut(|input| {
                    if !input.focused {
                        close = true;
                        return None;
                    }
                    let index = input.events.iter().position(|event| match event {
                        Event::Key {
                            key,
                            pressed: true,
                            repeat: false,
                            ..
                        } => *key != Key::Escape,
                        Event::PointerButton {
                            pos, pressed: true, ..
                        } => pad.contains(*pos),
                        _ => false,
                    })?;
                    Some(input.events.remove(index))
                });
                match event {
                    Some(Event::Key {
                        physical_key,
                        key,
                        modifiers,
                        ..
                    }) => {
                        if let Some(base) = keyboard(physical_key.unwrap_or(key)) {
                            choice = self.accept(base, modifiers, sheet.chords);
                        } else {
                            self.warning =
                                Some(t("请点选下方对应键帽。", "Choose a key below.").to_owned());
                        }
                    }
                    Some(Event::PointerButton {
                        button, modifiers, ..
                    }) => {
                        let key = match button {
                            PointerButton::Primary => "left",
                            PointerButton::Secondary => "right",
                            PointerButton::Middle => "middle",
                            PointerButton::Extra1 => "4",
                            PointerButton::Extra2 => "5",
                        };
                        choice = self.accept(format!("key.mouse.{key}"), modifiers, sheet.chords);
                    }
                    _ => {}
                }
            }
            let tools = widgets::slot(ui, 36.);
            if sheet.chords {
                let entries = [
                    Modifier::Plain,
                    Modifier::Ctrl,
                    Modifier::Shift,
                    Modifier::Alt,
                ];
                ui.scope_builder(
                    UiBuilder::new().max_rect(tools.with_max_x(tools.right() - 40.)),
                    |ui| {
                        ui.horizontal(|ui| {
                            for modifier in entries {
                                if ui
                                    .selectable_value(
                                        &mut self.modifier,
                                        modifier,
                                        modifier.label(),
                                    )
                                    .changed()
                                {
                                    self.warning = None;
                                }
                            }
                        });
                    },
                );
            } else {
                line(
                    ui,
                    tools.with_max_x(tools.right() - 40.),
                    t(
                        "单键 · 左右修饰键请点选",
                        "Single key · click left/right modifiers",
                    ),
                    13.,
                    false,
                    MUTED,
                    Align::Min,
                );
            }
            if layout_tool(ui, tools, self.extra) {
                self.extra = !self.extra;
            }
            ScrollArea::vertical()
                .max_height((available.y - 130.).max(50.))
                .show(ui, |ui| {
                    if let Some(base) = draw(ui, sheet, self.extra, Some(&row.chord.base)) {
                        choice = self.accept(base, Modifiers::NONE, sheet.chords);
                    }
                });
        });
        if close || modal.should_close() {
            (true, None)
        } else {
            (choice.is_some(), choice)
        }
    }
}

pub(super) fn layout_tool(ui: &mut Ui, row: Rect, extra: bool) -> bool {
    widgets::tool(
        ui,
        centered(row.right_center() - vec2(16., 0.), 31.),
        if extra { "voxel-shortcuts" } else { "grid" },
        if extra {
            t("主键盘", "Main keyboard")
        } else {
            t("小键盘与扩展键", "Numpad and extended keys")
        },
        Tone::Tab,
        true,
    )
}
