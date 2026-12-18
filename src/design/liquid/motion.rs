//! 页面只跟踪当前身份，动画只处理本次绘制的图元，避免重排和重复执行控件事件。
use super::*;
use egui::{epaint::ClippedShape, layers::ShapeIdx};
use std::hash::Hash;

#[derive(Clone)]
pub(super) struct Page {
    key: Id,
    start: f64,
    pub(super) last: u64,
}

/// 一个内容区只保留一次进入时间。首次绘制交给外层窗口，快速往返也只播放一次过渡。
fn arrival(ui: &Ui, slot: &'static str, key: impl Hash, seconds: f64) -> f32 {
    let slot = ui.id().with(("content", slot));
    let key = Id::new(key);
    state(ui.ctx(), |s| {
        if s.still {
            return 1.;
        }
        let page = s.pages.entry(slot).or_insert(Page {
            key,
            start: f64::NEG_INFINITY,
            last: s.frame,
        });
        if page.key != key {
            page.key = key;
            // 连续按方向键时沿用尚未结束的淡入，避免每次选中下一行都把正文压暗。
            if s.now - page.start >= seconds {
                page.start = s.now;
            }
        }
        page.last = s.frame;
        let t = ((s.now - page.start) / seconds).clamp(0., 1.) as f32;
        s.moving |= t < 1.;
        1. - (1. - t).powi(3)
    })
}

/// 二级页只淡入自己的正文，标题、筛选和父级导航保持稳定。
pub fn page(ui: &mut Ui, slot: &'static str, key: impl Hash) {
    let t = arrival(ui, slot, key, 0.18);
    ui.multiply_opacity(0.56 + 0.44 * t);
}

/// 只平移绘制位置。文字直接调整起点，避免平移时复制和缩放整套字形网格。
pub(super) fn shift(item: &mut ClippedShape, delta: Vec2, bounds: Rect) {
    item.clip_rect = item.clip_rect.translate(delta).intersect(bounds);
    match &mut item.shape {
        Shape::Text(text) => text.pos += delta,
        shape => shape.translate(delta),
    }
}

/// 一级正文在原位排版并轻微上浮。单独记录图层内的范围，避免带动侧栏、弹窗和窗口按钮。
pub fn content<R>(
    ui: &mut Ui,
    slot: &'static str,
    key: impl Hash,
    bounds: Rect,
    draw: impl FnOnce(&mut Ui) -> R,
) -> R {
    let t = arrival(ui, slot, key, 0.22);
    let layer = ui.layer_id();
    let opacity = ui.opacity();
    let start = if t < 1. {
        ui.multiply_opacity(0.60 + 0.40 * t);
        Some(
            ui.ctx()
                .graphics(|g| g.get(layer).map_or(0, |list| list.next_idx().0)),
        )
    } else {
        None
    };
    let output = draw(ui);
    ui.set_opacity(opacity);
    // 按下鼠标后立即对齐控件，拖动滚动条或滑块时不产生相对位移。
    let dy = (6. * (1. - t)).round();
    if let Some(start) = start
        && dy > 0.
        && !ui.input(|i| i.pointer.any_down())
    {
        let clip = ui.clip_rect().intersect(bounds);
        ui.ctx().graphics_mut(|g| {
            if let Some(list) = g.get_mut(layer) {
                for i in start..list.next_idx().0 {
                    list.mutate_shape(ShapeIdx(i), |item| shift(item, vec2(0., dy), clip));
                }
            }
        });
    }
    output
}

/// 宽栏按目标宽度排版，只让可见边界滑动。调整窗口尺寸时跟随实际宽度，不追逐每个像素。
pub fn rail(ui: &Ui, slot: &'static str, wide: Rect, compact: bool) -> Rect {
    let open = ease(ui.ctx(), ui.id().with(slot), !compact);
    // 保留目标边缘的小数坐标，避免高 DPI 下出现一条未覆盖的像素缝。
    wide.with_max_x(egui::lerp(wide.left() + 60. ..=wide.right(), open))
}

/// 侧栏用稳定控件 ID 跟踪选中和悬停，换序、滚动或切换窗口后不会把颜色套到另一行。
pub fn rail_item(ui: &Ui, response: &Response, row: Rect, selected: bool) -> f32 {
    let hover = response.hovered() || response.has_focus();
    super::hover(ui, response.id, row, hover && !selected, HOVER);
    let amount = ease(ui.ctx(), response.id.with("selected"), selected);
    if amount > 0. {
        ui.painter().rect_filled(
            row.shrink2(vec2(6., 1.) * (1. - amount)),
            9,
            SELECTED.gamma_multiply(amount),
        );
    }
    amount
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transition_frames_and_reduced_motion() {
        // 以真实帧推进页面、侧栏和模态框，核对进出动画及最终绘制结果，无需打开系统窗口。
        let ctx = Context::default();
        install(&ctx);
        let frame = |time: f64, compact: bool, open: bool| {
            let input = RawInput {
                time: Some(time),
                screen_rect: Some(rect(0., 0., 800., 600.)),
                ..Default::default()
            };
            let mut width = 0.;
            let mut opacity = 0.;
            let output = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    width = rail(ui, "test-rail", rect(0., 0., 220., 600.), compact).width();
                    page(ui, "test-page", compact);
                    opacity = ui.opacity();
                });
                if open {
                    Modal::new(Id::new("test-dialog")).show(ctx, |ui| {
                        ui.label("overlay");
                    });
                }
            });
            let text = output.shapes.iter().find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == "overlay" => Some((t.pos.y, t.opacity_factor)),
                _ => None,
            });
            (width, opacity, text)
        };
        // 快速反向时从当前宽度继续；关闭后的画面逐步变淡，结束后不残留文字。
        assert_eq!(frame(0., false, false), (220., 1., None));
        assert!(frame(0.1, true, true).1 < 1.);
        let (width, _, entering) = frame(0.14, true, true);
        assert!(width > 60. && width < 220.);
        assert_eq!(frame(0.14, false, true).0, width);
        let (wide, opacity, normal) = frame(0.4, false, true);
        assert_eq!((wide, opacity), (220., 1.));
        assert!(entering.unwrap().0 > normal.unwrap().0);
        frame(0.42, false, false);
        let leaving = frame(0.48, false, false).2.unwrap();
        assert!(leaving.0 > normal.unwrap().0 && leaving.1 < normal.unwrap().1);
        assert_eq!(frame(0.6, false, false).2, None);
        // 已打开的窗口也要响应开关。下一次切换直接使用目标宽度，关闭不再回放。
        frame(0.7, false, true);
        theme::Look {
            still: true,
            ..Default::default()
        }
        .apply(&ctx, None);
        assert_eq!(ctx.style().animation_time, 0.);
        assert_eq!(frame(0.72, true, false), (60., 1., None));
    }
}
