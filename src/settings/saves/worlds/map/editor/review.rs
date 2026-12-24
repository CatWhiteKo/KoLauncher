//! 预览沿用已计算的命中数据。切换原图和改动无需读盘，也不会改变最终提交的范围。
use super::*;
use crate::design::{ACCENT_FILL, PANEL, face};

impl Preview {
    pub(super) fn new(ctx: &Context, plan: Arc<region::Plan>, layer: Option<i32>) -> Self {
        let footprint =
            ctx.load_texture("选区方块改动", plan.image(layer), TextureOptions::NEAREST);
        Self {
            plan,
            footprint,
            layer,
            original: false,
        }
    }

    /// 撤销与重做只允许复核原来的选区。草稿坐标和材料留在编辑器中，返回时仍可继续调整。
    pub(super) fn history(&mut self, ui: &mut Ui, area: Rect, layer: &mut Option<i32>) {
        let restore = self.plan.action == Action::Undo;
        let brush = &self.plan.brush;
        let head = area.with_max_y(area.top() + 34.);
        let direct = self.plan.direct.is_some();
        let caption = if direct {
            if restore {
                t("撤销上次方块编辑", "Undo block edits")
            } else {
                t("重做上次方块编辑", "Redo block edits")
            }
        } else {
            match (restore, brush.source.is_some()) {
                (true, true) => t("撤销上次替换", "Undo replacement"),
                (true, false) => t("撤销上次填充", "Undo fill"),
                (false, true) => t("重做上次替换", "Redo replacement"),
                (false, false) => t("重做上次填充", "Redo fill"),
            }
        };
        glyph(
            ui,
            if restore { "area-undo" } else { "area-redo" },
            centered(head.left_center() + vec2(14., 0.), 21.),
            MINT,
        );
        line(
            ui,
            head.with_min_x(head.left() + 33.),
            caption,
            16.,
            true,
            TEXT,
            Align::Min,
        );
        let compact = area.height() < 350.;
        let height = if compact { 62. } else { 87. };
        let card = rect(area.left(), head.bottom() + 5., area.width(), height);
        ui.painter().rect_filled(card, CORNER_RADIUS, PANEL);
        let block = centered(card.left_center() + vec2(height * 0.5, 0.), height - 17.);
        if brush.target.is_empty() {
            glyph(ui, "world-edit", block.shrink(5.), MINT);
        } else {
            materials::cube(ui, block, &brush.target);
        }
        let text = card
            .with_min_x(block.right() + 8.)
            .with_max_x(card.right() - 8.);
        line(
            ui,
            text.with_max_y(text.center().y),
            if restore {
                t("上次放置", "Previously placed")
            } else {
                t("重新放置", "Place again")
            },
            12.,
            false,
            MUTED,
            Align::Min,
        );
        line(
            ui,
            text.with_min_y(text.center().y),
            if brush.target.is_empty() {
                t("多种方块", "Mixed blocks")
            } else {
                materials::name(&brush.target)
            },
            15.,
            true,
            TEXT,
            Align::Min,
        );
        if !brush.target.is_empty() {
            ui.interact(card, ui.id().with("old-operation"), Sense::hover())
                .on_hover_text(&brush.target);
        }

        // 这里读取前一次确认的范围，不能误用用户后来拖出的新选区。
        let b = brush.bounds;
        let bounds = area.with_min_y(area.bottom() - if compact { 74. } else { 98. });
        ui.painter().rect_filled(bounds, CORNER_RADIUS, PANEL);
        let third = (bounds.width() - 16.) / 3.;
        for (axis, label) in ["X", "Y", "Z"].into_iter().enumerate() {
            let column = rect(
                bounds.left() + 8. + axis as f32 * third,
                bounds.top() + 4.,
                third,
                bounds.height() - 8.,
            );
            let step = column.height() / 3.;
            for (n, value) in [
                label.to_owned(),
                b.min[axis].to_string(),
                b.max[axis].to_string(),
            ]
            .iter()
            .enumerate()
            {
                let cell = rect(column.left(), column.top() + n as f32 * step, third, step);
                line(
                    ui,
                    cell,
                    value,
                    13.,
                    n == 0,
                    if n == 0 { MINT } else { TEXT },
                    Align::Center,
                );
            }
        }
        self.review(
            ui,
            area.with_min_y(card.bottom() + 9.)
                .with_max_y(bounds.top() - 8.),
            layer,
        );
    }

    pub(super) fn review(&mut self, ui: &mut Ui, area: Rect, layer: &mut Option<i32>) {
        let controls = Rect::from_center_size(
            area.center_top() + vec2(0., 17.),
            vec2(area.width().min(194.), 34.),
        );
        let entries = [
            ("area-eye", t("原图", "Before")),
            ("world-edit", t("改动", "Changes")),
        ];
        if let Some(index) = widgets::tab_strip(ui, controls, &entries, usize::from(!self.original))
        {
            self.original = index == 0;
            ui.ctx().request_repaint();
        }
        let body = area.with_min_y(controls.bottom() + 7.);
        if body.height() < 60. {
            return;
        }
        let painter = ui.painter_at(body);
        painter.rect_filled(body, CORNER_RADIUS, PANEL);
        let inner = body.shrink2(vec2(12., 7.));
        let levels = &self.plan.mask.counts;
        let bounds = self.plan.brush.bounds;
        let [w, _, d] = bounds.size();
        let cells = (w * d) as f32;
        let header = inner.with_max_y(inner.top() + 24.);
        if levels.len() == 1 || body.height() < 92. {
            // 单层用一条占比展示命中、保护和原样保留的部分，避免只有一根柱子的空图。
            let total = bounds.volume() as f32;
            let changed = self.plan.changed as f32 / total;
            let protected = self.plan.protected as f32 / total;
            let title = if crate::locale::english() {
                format!("Affected  {:.1}%", changed * 100.)
            } else {
                format!("选区命中率    {:.1}%", changed * 100.)
            };
            if body.height() >= 135. {
                // 背景环代表未改动的格子，蓝色和橙色分别对应应用和跳过的比例。
                let center = inner.center();
                let radius = (inner.height() * 0.5 - 11.).min(69.);
                painter.circle_stroke(center, radius, Stroke::new(10_f32, DIVIDER));
                for (start, length, color) in [(0., changed, MINT), (changed, protected, AMBER)] {
                    if length <= 0. {
                        continue;
                    }
                    let segments = (length * 128.).ceil().max(2.) as usize;
                    let points = (0..=segments)
                        .map(|i| {
                            let angle = (start + length * i as f32 / segments as f32 - 0.25)
                                * std::f32::consts::TAU;
                            center + Vec2::angled(angle) * radius
                        })
                        .collect();
                    painter.add(Shape::line(points, Stroke::new(10_f32, color)));
                }
                painter.text(
                    center - vec2(0., 8.),
                    Align2::CENTER_CENTER,
                    format!("{:.1}%", changed * 100.),
                    face(if radius < 50. { 18. } else { 23. }, true),
                    TEXT,
                );
                painter.text(
                    center + vec2(0., 13.),
                    Align2::CENTER_CENTER,
                    t("命中率", "Affected"),
                    face(12., false),
                    MUTED,
                );
            } else {
                line(ui, header, &title, 13., true, TEXT, Align::Min);
                let bar = inner
                    .with_min_y(header.bottom() + 5.)
                    .with_max_y(header.bottom() + 13.);
                painter.rect_filled(bar, 4., DIVIDER);
                let part = |x: f32| bar.left() + x * bar.width();
                if changed > 0. {
                    painter.rect_filled(bar.with_max_x(part(changed)), 3., MINT);
                }
                if protected > 0. {
                    painter.rect_filled(
                        bar.with_min_x(part(changed))
                            .with_max_x(part(changed + protected)),
                        3.,
                        AMBER,
                    );
                }
            }
            return;
        }

        // 折算到实际可用像素。高选区每列采用该组的最高命中数，让单层细小改动仍然可见。
        let graph = inner
            .with_min_y(header.bottom() + 5.)
            .with_max_y(inner.bottom() - 22.);
        let columns = levels
            .len()
            .min((graph.width() / 4.).floor().max(1.) as usize);
        let step = graph.width() / columns as f32;
        let response = ui
            .interact(graph, ui.id().with("layer-graph"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(t("点击查看该层的实际改动", "Click to inspect a slice"));
        let hovered = response
            .hover_pos()
            .or_else(|| response.interact_pointer_pos())
            .map(|p| {
                let column = (((p.x - graph.left()) / step).max(0.) as usize).min(columns - 1);
                let start = column * levels.len() / columns;
                let end = (column + 1) * levels.len() / columns;
                (start..end).max_by_key(|&i| levels[i]).unwrap_or(start)
            });
        if (response.clicked() || response.dragged())
            && let Some(i) = hovered
        {
            *layer = Some(bounds.min[1] + i as i32);
            self.original = false;
            ui.ctx().request_repaint();
        }
        let selected = hovered.or_else(|| {
            layer
                .and_then(|y| usize::try_from(y - bounds.min[1]).ok())
                .filter(|i| *i < levels.len())
        });
        let label = if let Some(i) = selected {
            let y = bounds.min[1] + i as i32;
            if crate::locale::english() {
                format!("Y {y}    ·    {} blocks", levels[i])
            } else {
                format!("Y {y}    ·    改动 {} 格", levels[i])
            }
        } else {
            t("各高度的改动", "Changes by height").to_owned()
        };
        line(ui, header, &label, 13., true, TEXT, Align::Min);
        for i in 0..columns {
            let range = i * levels.len() / columns..(i + 1) * levels.len() / columns;
            let active = selected.is_some_and(|i| range.contains(&i));
            let value = levels[range].iter().max().copied().unwrap_or(0);
            let bar = rect(
                graph.left() + step * i as f32,
                graph.top(),
                step,
                graph.height(),
            )
            .shrink2(vec2((step * 0.1).clamp(0.5, 3.), 0.));
            painter.rect_filled(bar, 3., if active { ACCENT_FILL } else { DIVIDER });
            if value > 0 {
                let height = (value as f32 / cells * bar.height()).max(2.);
                painter.rect_filled(
                    bar.with_min_y(bar.bottom() - height),
                    3.,
                    if active { AMBER } else { MINT },
                );
            }
        }
        let axis = inner.with_min_y(graph.bottom() + 2.);
        for (y, align) in [(bounds.min[1], Align::Min), (bounds.max[1], Align::Max)] {
            line(ui, axis, &format!("Y {y}"), 12., false, MUTED, align);
        }
    }
}
