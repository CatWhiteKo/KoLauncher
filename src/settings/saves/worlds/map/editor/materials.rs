//! 世界编辑器的材料选择器、图标和体素纹理。不持有地图、任务、弹层或存档状态。

mod catalog;
mod icon;
mod voxel;

use self::catalog::Block;
use super::t;
use crate::{design, settings::widgets};
use egui::*;

/// 射线穿过方块时采用的采样方式。此分类与能否写入存档相互独立。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Air,
    Solid,
    Water,
    Glass,
    Leaves,
    Plant,
    Glow,
}

/// 一份不含场景光照的 16×16 体素材质。按 v * 16 + u 取色，侧面的 v = 0 在方块上沿。
/// 水和玻璃使用 Color32 的预乘透明度，树叶和植物只用全透明或不透明像素。
#[derive(Clone)]
pub(super) struct Texture {
    pub top: [Color32; 256],
    pub side: [Color32; 256],
    pub bottom: [Color32; 256],
    pub kind: Kind,
}

/// 在构建区块调色板时按完整注册名调用一次。返回值没有 UI 句柄，可以交给渲染线程持有。
/// 植物只提供侧面剪影，顶底面留空，由渲染器将侧面贴到交叉的双面片上。
pub(super) fn texture(id: &str) -> Texture {
    voxel::build(id)
}

/// 已知方块显示中文名称。吸管可能读到模组方块，找不到时原样借用完整 ID。
pub(super) fn name(id: &str) -> &str {
    catalog::find(id).map_or(id, |block| block.title)
}

/// 地图覆盖层使用材质基色。空气透明，未收录的来源使用中性岩灰。
pub(super) fn color(id: &str) -> Color32 {
    catalog::find(id).unwrap_or(&catalog::UNKNOWN).color
}

/// 写入前按完整注册名校验，不接受缺省命名空间、带属性的字符串或仅供取样的方块。
pub(super) fn allowed(id: &str) -> bool {
    catalog::target(id).is_some()
}

/// 仅绘制图标。即使调用者不断传入不同的未知 ID，缓存也只会多出一个通用图标。
pub(super) fn cube(ui: &Ui, area: Rect, id: &str) {
    icon::draw(ui, area, catalog::find(id).unwrap_or(&catalog::UNKNOWN));
}

/// 搜索只在可写目录内做匹配。英文输入既可以是完整 ID，也可以是用空格分词的材料名。
fn filter(query: &str) -> Vec<&'static Block> {
    let query = query.trim().to_ascii_lowercase().replace('浅', "淡");
    if query.is_empty() || query == "minecraft:" {
        return catalog::choices().collect();
    }
    // 只移除明确的原版命名空间。其他命名空间不会被误当成同名的原版材料。
    let query = query.strip_prefix("minecraft:").unwrap_or(&query);
    let words: Vec<_> = query.split_whitespace().collect();
    let path = words.join("_");
    let mut found: Vec<_> = catalog::choices()
        .filter(|block| {
            let key = &block.id["minecraft:".len()..];
            words.iter().all(|word| {
                key.contains(*word) || block.title.contains(*word) || block.aliases.contains(*word)
            })
        })
        .collect();

    // 完整名称或 ID 优先，其次是前缀，其余保持目录顺序。例如输入 stone 首先得到石头。
    found.sort_by_key(|block| {
        let key = &block.id["minecraft:".len()..];
        if key == path || block.title == query || block.aliases == query {
            0
        } else if key.starts_with(&path) || block.title.starts_with(query) {
            1
        } else {
            2
        }
    });
    found
}

/// 每个面板持有自己的筛选结果和键盘位置。真正的选中项始终以调用者传入的 current 为准。
#[derive(Default)]
pub(super) struct Picker {
    query: String,
    results: Vec<&'static Block>,
    cursor: Option<usize>,
    last_current: Option<&'static str>,
    last_frame: Option<u64>,
    // 上帧的列数、行高、视口高度用于窗口变化时保持浏览位置。
    layout: (usize, f32, f32),
    offset: f32,
    composing: bool,
    keyboard: bool,
}

impl Picker {
    /// 只有本面板的搜索框或网格已经取得焦点时才处理按键。Esc 和关闭行为留给上层。
    fn key(&mut self, ui: &Ui, editing: bool, in_grid: bool) -> Option<Key> {
        if !editing {
            self.composing = false;
        }
        if !ui.is_enabled() || (!editing && !in_grid) {
            return None;
        }
        ui.input_mut(|input| {
            if !input.focused {
                return None;
            }
            // 中文输入法提交候选和 Enter 可能发生在同一帧。先记住本帧是否参与了组词，
            // 再更新跨帧状态，以免把确认汉字的回车当成对首个搜索结果的确认。
            let mut ime = self.composing;
            if editing {
                for event in &input.events {
                    match event {
                        Event::Ime(ImeEvent::Preedit(text)) => {
                            self.composing = !text.is_empty();
                            ime = true;
                        }
                        Event::Ime(ImeEvent::Commit(_)) => {
                            self.composing = false;
                            ime = true;
                        }
                        Event::Ime(ImeEvent::Disabled) => self.composing = false,
                        _ => {}
                    }
                }
            }
            // 单行编辑器默认会在回车时交出焦点。这里先接收回车，空结果或组词时继续输入。
            let enter = input.consume_key(Modifiers::NONE, Key::Enter);
            if ime {
                return None;
            }
            if enter {
                return Some(Key::Enter);
            }
            // 搜索框保留空格和左右移动光标的原生行为。进入网格后，方向键才用于二维定位。
            let keys: &[Key] = if editing {
                &[Key::ArrowDown]
            } else {
                &[
                    Key::ArrowLeft,
                    Key::ArrowRight,
                    Key::ArrowUp,
                    Key::ArrowDown,
                    Key::Home,
                    Key::End,
                    Key::PageUp,
                    Key::PageDown,
                    Key::Space,
                ]
            };
            keys.iter()
                .copied()
                .find(|&k| input.consume_key(Modifiers::NONE, k))
        })
    }

    /// 在固定矩形内显示材料库。点选或键盘确认时返回完整 ID；未确认、没有匹配项时返回 None。
    /// 返回的草方块仍为 minecraft:grass_block，snowy=false 由写入调色板的代码负责。
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        current: &str,
        focus_search: bool,
    ) -> Option<String> {
        // 过渡动画中父容器可能短暂收缩，先保证搜索框的两个内嵌图标与网格不会重叠。
        if area.width() < 96. || area.height() < 82. || !ui.is_rect_visible(area) {
            return None;
        }
        let mut panel = widgets::pane(ui, area, "world-material-picker");
        let ui = &mut panel;
        let field = area.with_max_y(area.top() + 34.);
        let caption = area.with_min_y(area.bottom() - 26.);
        let compact = area.height() < 139.;
        let grid = area.with_min_y(field.bottom() + 5.).with_max_y(if compact {
            area.bottom()
        } else {
            caption.top() - 3.
        });

        // 重开时恢复当前材料所在行。独立焦点和滚动 ID 都从父容器派生，不按搜索词创建新状态。
        let frame = ui.ctx().cumulative_frame_nr();
        let first = self.last_frame.is_none();
        let opening = self
            .last_frame
            .replace(frame)
            .is_none_or(|f| frame.saturating_sub(f) > 1);
        if opening {
            self.keyboard = false;
            self.composing = false;
        }
        let edit_id = ui.id().with("material-search");
        let grid_id = ui.id().with("material-cells");
        let focus = ui.memory(|m| m.focused());
        let editing = focus == Some(edit_id);
        let key = self.key(ui, editing, focus == Some(grid_id));
        let search = design::search(
            ui,
            field,
            "material-search",
            &mut self.query,
            if area.width() < 275. {
                t("搜索名称或 ID", "Find block or ID")
            } else {
                t("搜索中文名、英文名或方块 ID", "Find block by name or ID")
            },
        );
        // 三维工作区的快捷键由视口接收，只有俯视图打开时主动聚焦搜索框。
        if focus_search && opening && ui.is_enabled() && design::accepts_shortcuts(ui) {
            search.request_focus();
        }

        // 只在输入变化时重建列表。清空搜索恢复调用方的选择，普通搜索则优先定位最精确的命中。
        let changed = search.changed();
        if first || changed {
            self.results = filter(&self.query);
        }
        let selected = catalog::target(current).map(|block| block.id);
        let reset = opening || changed || selected != self.last_current;
        self.last_current = selected;
        if reset {
            let filtering = !self.query.trim().is_empty() && !self.results.is_empty();
            self.cursor = if changed && filtering {
                Some(0)
            } else {
                self.results
                    .iter()
                    .position(|block| Some(block.id) == selected)
                    .or(filtering.then_some(0))
            };
        }
        if self.results.is_empty() {
            // 空状态占据整个结果区，移除旧材料的名称和命中范围，回车也不会返回输入字符串。
            design::line(
                ui,
                area.with_min_y(grid.top()),
                t("没有匹配的材料", "No matching blocks"),
                14.,
                false,
                design::MUTED,
                Align::Center,
            );
            return None;
        }

        // 为浮动滚动条单独预留一列窄边距。列宽由可用宽度均分，行高尽量让视口容纳整行图标。
        let gutter = ui.spacing().scroll.bar_width + 5.;
        let columns = ((grid.width() - gutter) / if compact { 46. } else { 51. })
            .floor()
            .max(1.) as usize;
        let page = (grid.height() / 55.).round().max(1.);
        // 单行和双行也必须完整展示，避免少量空间差异把上下两行都切掉半格。
        let pitch = (grid.height() / page).clamp(39., 82.).floor();
        let rows = self.results.len().div_ceil(columns);
        let (old_columns, old_pitch, _) = self.layout;
        let reflow = self.layout != (columns, pitch, grid.height());
        self.layout = (columns, pitch, grid.height());

        // 整个网格只占一个 Tab 停靠点。方向键的目标即使尚未进入虚拟列表，也能先算出索引。
        let navigation = ui.interact(grid, grid_id, Sense::focusable_noninteractive());
        let accept = matches!(key, Some(Key::Enter | Key::Space));
        let moving = key.is_some() && !accept;
        let last = self.results.len() - 1;
        if navigation.gained_focus() && self.cursor.is_none() {
            self.cursor = Some(0);
        }
        if moving {
            // egui 在帧开始时已根据方向键计算过焦点方向，这里接管后不再跳到面板外的控件。
            ui.memory_mut(|m| m.move_focus(FocusDirection::None));
            let at = self.cursor.unwrap_or(0);
            let step = (grid.height() / pitch).floor().max(1.) as usize * columns;
            if key == Some(Key::ArrowUp) && at < columns {
                search.request_focus();
            } else {
                if !navigation.has_focus() {
                    navigation.request_focus();
                }
                self.cursor = Some(match key {
                    // 搜索框按下键时先进入已定位的结果，不跳过首行；短尾行最多移到最后一个方块。
                    Some(Key::ArrowDown) if editing => at,
                    Some(Key::ArrowDown) if at / columns < last / columns => {
                        (at + columns).min(last)
                    }
                    Some(Key::ArrowUp) => at.saturating_sub(columns),
                    Some(Key::ArrowLeft) => at.saturating_sub(1),
                    Some(Key::ArrowRight) => (at + 1).min(last),
                    Some(Key::Home) => 0,
                    Some(Key::End) => last,
                    Some(Key::PageUp) => at.saturating_sub(step),
                    Some(Key::PageDown) => (at + step).min(last),
                    _ => at,
                });
            }
        }
        // 键盘移动后，静止在原处的鼠标不应抢回预览；鼠标再次移动或滚动时才恢复悬停。
        if ui.input(|i| i.pointer.delta() != Vec2::ZERO || i.raw_scroll_delta.y != 0.) {
            self.keyboard = false;
        }
        let reveal = moving || navigation.gained_focus();
        if changed || reveal {
            self.keyboard = true;
        }
        let active = self.keyboard && (navigation.has_focus() || search.has_focus());
        let mut preview = self.cursor.map(|index| self.results[index]);
        if let Some(block) = preview {
            navigation.widget_info(|| {
                WidgetInfo::selected(
                    WidgetType::SelectableLabel,
                    ui.is_enabled(),
                    block.id == current,
                    block.title,
                )
            });
        }

        // 重新筛选时回到首项，打开已有选择时将它居中。普通键盘移动只滚过刚好露出目标所需的距离。
        let mut list = widgets::pane(ui, grid, "material-viewport");
        list.spacing_mut().item_spacing.y = 0.;
        let mut scroll = ScrollArea::vertical()
            .id_salt("material-scroll")
            .auto_shrink([false, false])
            .min_scrolled_height(1.)
            .max_height(grid.height());
        let limit = (rows as f32 * pitch - grid.height()).max(0.);
        if reset || reflow || reveal || self.offset > limit {
            let top = (self.cursor.unwrap_or(0) / columns) as f32 * pitch;
            let offset = if reset {
                top - ((page - 1.) * 0.5).floor() * pitch
            } else if reveal || active {
                self.offset.min(top).max(top + pitch - grid.height())
            } else if reflow && old_pitch > 0. {
                // 用先前首行材料的索引换算新行号，同时保留行内比例。手动滚动后缩放不会跳回选中块。
                let row = self.offset / old_pitch;
                let first_item = row.floor() as usize * old_columns;
                ((first_item / columns) as f32 + row.fract()) * pitch
            } else {
                self.offset
            };
            scroll = scroll.vertical_scroll_offset(offset.clamp(0., limit));
        }

        // 仅为可见行注册交互和生成纹理。命中 ID 跟随方块，不会把筛选前的按下传给另一种材料。
        let mut clicked = None;
        let mut pointing = false;
        let output = scroll.show_rows(&mut list, pitch, rows, |ui, visible| {
            let width = (ui.available_width() - gutter).max(1.);
            let cell = width / columns as f32;
            for row in visible {
                let row_area = ui.allocate_exact_size(vec2(width, pitch), Sense::hover()).0;
                for column in 0..columns {
                    let index = row * columns + column;
                    let Some(&block) = self.results.get(index) else {
                        break;
                    };
                    let area = design::rect(
                        row_area.left() + column as f32 * cell,
                        row_area.top(),
                        cell,
                        pitch,
                    )
                    .shrink(2.);
                    if !ui.is_rect_visible(area) {
                        continue;
                    }
                    let focused = active && self.cursor == Some(index);
                    let response = tile(ui, area, block, block.id == current, focused, active);
                    if response.hovered() && !active {
                        preview = Some(block);
                        pointing = true;
                        if compact {
                            response.clone().on_hover_text(format!(
                                "{}
{}",
                                block.title, block.id
                            ));
                        }
                    }
                    if response.clicked() {
                        clicked = Some(block);
                    }
                }
            }
        });
        self.offset = output.state.offset.y;

        // 只有悬停或使用键盘检索时显示候选详情，离开时不重复展示已选材料。
        if !compact {
            if let Some(block) = clicked.or(preview)
                && (pointing || active)
            {
                caption_line(ui, caption, block);
            } else {
                let count = self.results.len();
                let text = if crate::locale::english() {
                    format!("{count} blocks")
                } else {
                    format!("{count} 种方块")
                };
                design::line(ui, caption, &text, 12., false, design::MUTED, Align::Center);
            }
        }
        // 不将搜索字符串作为候选。即使再次点中当前材料，也把确认动作交给上层处理。
        clicked
            .or(if accept { preview } else { None })
            .map(|block| block.id.to_owned())
    }
}

/// 单格保持固定命中区，只有图标在按下时轻微缩小。选中用底色和对勾，键盘位置单独描边。
fn tile(
    ui: &Ui,
    area: Rect,
    block: &Block,
    selected: bool,
    focused: bool,
    keyboard: bool,
) -> Response {
    let response = ui
        .interact(
            area,
            ui.id().with(("material", block.id)),
            Sense::click() - Sense::focusable_noninteractive(),
        )
        .on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            block.title,
        )
    });
    let hovered = !keyboard && response.hovered();
    if selected {
        ui.painter()
            .rect_filled(area, design::CORNER_RADIUS, design::ACCENT_FILL);
    } else {
        design::liquid::hover(ui, response.id, area, hovered || focused, design::HOVER);
    }
    if focused {
        ui.painter().rect_stroke(
            area,
            design::CORNER_RADIUS,
            Stroke::new(1.5_f32, design::MINT),
            StrokeKind::Inside,
        );
    }
    let down = design::liquid::feedback(ui, &response);
    let size = (area.width().min(area.height()) - 9. - 3. * down).min(48.);
    icon::draw(ui, design::centered(area.center(), size), block);
    if selected {
        // 利用等轴测方块右上角的透明三角区放置标记，不遮挡材质，也不新增按钮。
        let mark = area.right_top() + vec2(-8., 8.);
        design::glyph(ui, "check", design::centered(mark, 13.), design::MINT);
    }
    response
}

/// 左侧名称按实际字宽排版，右侧 ID 使用剩余空间。极窄时优先保留 ID 首尾以辨认材料。
fn caption_line(ui: &Ui, area: Rect, block: &Block) {
    let area = area.shrink2(vec2(5., 0.));
    let title = area.with_max_x(area.left() + area.width() * 0.44);
    let used = design::line(ui, title, block.title, 14., true, design::TEXT, Align::Min);
    let id = area.with_min_x(area.left() + used + 12.);
    let width = |text: &str| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), design::face(12., false), design::MUTED)
            .size()
            .x
    };
    let text = design::fit_middle(block.id, id.width(), width);
    design::line(ui, id, &text, 12., false, design::MUTED, Align::Max);
}
