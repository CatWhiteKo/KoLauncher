//! 单格只拥有一个写入入口。开关的整个格子响应同一次点击，数值格把图案点击转为输入焦点。
use super::*;

/// 点击数值规则的图案时选中已有值，直接键入即可替换。点击输入框本身仍按鼠标位置定位光标。
fn select_all(ui: &Ui, response: &Response, len: usize) {
    use egui::text::{CCursor, CCursorRange};
    response.request_focus();
    if let Some(mut state) = TextEdit::load_state(ui.ctx(), response.id) {
        state
            .cursor
            .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(len))));
        state.store(ui.ctx(), response.id);
    }
}

/// 用中心对齐的同一个输入框显示已确认值和编辑草稿。进入停服状态后只保留只读外观。
fn number(
    ui: &mut Ui,
    area: Rect,
    key: &str,
    value: i32,
    editable: bool,
    focus: bool,
    drafts: &mut HashMap<String, String>,
) -> Option<String> {
    let id = ui.id().with("amount");
    let current = value.to_string();
    // 依实际位数调整框宽，确保 i32 最小值也能完整显示；常见短值不铺满整格。
    let mut text = drafts.get(key).cloned().unwrap_or_else(|| current.clone());
    let width = (text.chars().count() as f32 * 8.8 + 16.)
        .clamp(72., 116.)
        .min(area.width());
    let bounds = Rect::from_center_size(area.center(), vec2(width, 30.));
    if !editable {
        ui.painter().rect_filled(bounds, CORNER_RADIUS, PANEL);
        line(ui, bounds, &current, 14., true, MINT, Align::Center);
        return None;
    }
    liquid::field(ui, id, bounds, focus || ui.memory(|m| m.has_focus(id)));
    let inside = bounds.shrink2(vec2(3., 1.));
    let response = ui.place(
        inside,
        TextEdit::singleline(&mut text)
            .id(id)
            .frame(false)
            .margin(Margin::ZERO)
            .font(face(14., true))
            .horizontal_align(Align::Center)
            .vertical_align(Align::Center)
            .min_size(inside.size())
            .desired_width(inside.width())
            .char_limit(12),
    );
    if response.changed() {
        drafts.insert(key.to_owned(), text.clone());
    }
    if focus {
        select_all(ui, &response, text.chars().count());
        return None;
    }
    // 回车或失焦仅提交真正改动的数字。Esc 和清空恢复服务器值，不把空字符串当作零。
    if response.lost_focus() && drafts.contains_key(key) {
        if ui.input(|i| i.key_pressed(Key::Escape)) || text.is_empty() || text == current {
            drafts.remove(key);
        } else {
            return Some(text);
        }
    }
    None
}

/// 绘制图案、名称和唯一的控件。仅返回明确的编辑意图，命令拼装、反向语义及队列写入交给外层。
pub(super) fn draw(
    ui: &mut Ui,
    slot: Rect,
    rule: &Rule,
    key: &str,
    state: State,
    live: bool,
    tip: &str,
    drafts: &mut HashMap<String, String>,
) -> Option<String> {
    let bounds = slot.shrink2(vec2(4., 4.));
    let control = Rect::from_center_size(
        bounds.center_bottom() - vec2(0., 22.),
        vec2(bounds.width() - 4., 32.),
    );
    let label_area = bounds
        .with_min_y(control.top() - 27.)
        .with_max_y(control.top() - 3.);
    let picture = bounds.with_max_y(label_area.top());
    let number_field = matches!(state, State::Number(_));
    let enabled = live && matches!(state, State::Flag(_) | State::Number(_));
    // 数字输入与图案上下分开命中。开关只绘制滑轨，避免子控件和父容器各发送一次。
    let target = if number_field && enabled {
        bounds.with_max_y(control.top())
    } else {
        bounds
    };
    let response = if enabled {
        hit(ui, target, "rule", tip)
    } else {
        ui.interact(target, ui.id().with("rule"), Sense::hover())
            .on_hover_text(tip)
    };
    let hot = response.hovered() || response.has_focus();
    row_highlight(ui, response.id, bounds, hot && enabled, HOVER);
    // 图案按可用高度等比缩放，悬停时只抬起物件，不移动输入框的命中区。
    let lift = liquid::ease(ui.ctx(), response.id.with("lift"), hot && enabled);
    let press = if enabled {
        liquid::feedback(ui, &response)
    } else {
        0.
    };
    let side = (picture.height() - 7.)
        .min(picture.width() - 8.)
        .min(64.)
        .max(1.);
    let center = picture.center() + vec2(0., 2. * (press - lift));
    let icon = if rule.id.is_empty() {
        "custom_rule"
    } else {
        rule.id
    };
    items::rule(ui, icon, centered(center, side));
    line(
        ui,
        label_area.shrink2(vec2(2., 0.)),
        label(rule.id).1,
        14.,
        hot,
        TEXT,
        Align::Center,
    );

    match state {
        State::Flag(on) => {
            response.widget_info(|| {
                WidgetInfo::selected(WidgetType::Checkbox, enabled, on, title(rule))
            });
            let track = Rect::from_center_size(control.center(), vec2(40., 21.));
            paint_switch(ui, response.id, track, on, enabled);
            (enabled && response.clicked()).then(|| (!on).to_string())
        }
        State::Number(value) => {
            number(ui, control, key, value, enabled, response.clicked(), drafts)
        }
        State::Loading => {
            // 等待回显时不允许重复翻转，也不临时显示为“关”。
            items::rule(ui, "waiting_rule", centered(control.center(), 21.));
            None
        }
        State::Unknown => {
            // 没有可信值时用中性占位，避免把无法读取误当成关闭或数值零。
            let track = Rect::from_center_size(control.center(), vec2(36., 18.));
            ui.painter().rect_filled(track, CORNER_RADIUS, PANEL);
            for dx in [-7., 0., 7.] {
                ui.painter()
                    .circle_filled(track.center() + vec2(dx, 0.), 1.8, MUTED);
            }
            None
        }
    }
}

#[test]
fn rule_cell_direct_input() {
    // 用实际 egui 帧模拟一次按下和释放，不创建服务端进程，也不向世界发送任何命令。
    let ctx = Context::default();
    crate::design::configure(&ctx);
    let rules = catalog::catalog(Some(GameVersion(1, 21, 1)));
    let mut drafts = HashMap::new();
    let mut frame = |key: &str, state: State, events: Vec<Event>| {
        let input = RawInput {
            screen_rect: Some(rect(0., 0., 250., 200.)),
            events,
            ..Default::default()
        };
        let mut edits = Vec::new();
        let _ = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let slot = rect(10., 10., 140., 150.);
                let mut cell = widgets::pane(ui, slot, ("rule-cell", key));
                let rule = rules.iter().find(|r| r.key == key).unwrap();
                if let Some(value) = draw(&mut cell, slot, rule, key, state, true, key, &mut drafts)
                {
                    edits.push(value);
                }
            });
        });
        edits
    };
    let pointer = |pressed| {
        let pos = pos2(80., 50.);
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]
    };
    // 首帧注册命中区，随后确认图标单击只产生一次反向设置意图。
    let key = "doMobSpawning";
    let state = State::Flag(true);
    assert!(frame(key, state, vec![]).is_empty());
    assert!(frame(key, state, pointer(true)).is_empty());
    assert_eq!(frame(key, state, pointer(false)), ["false"]);
    // 点图标后直接输入新数值，应替换原数字，且直到回车才提交。
    let key = "randomTickSpeed";
    let state = State::Number(3);
    for events in [
        vec![],
        pointer(true),
        pointer(false),
        vec![Event::Text("12".into())],
    ] {
        assert!(frame(key, state, events).is_empty());
    }
    let enter = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    assert_eq!(frame(key, state, vec![enter]), ["12"]);
}
