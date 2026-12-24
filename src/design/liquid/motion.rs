//! 页面只跟踪当前身份，动画只处理本次绘制的图元，避免重排和重复执行控件事件。
use super::*;
use egui::{emath::GuiRounding, epaint::ClippedShape, layers::ShapeIdx};
use std::hash::Hash;

#[derive(Clone)]
pub(super) struct Page {
    key: Id,
    start: f64,
    anchored: bool,
    pub(super) last: u64,
}

/// 原生端拿到的是需要替换的区域和动效参数，没有上一页的业务对象或交互事件。
#[cfg(windows)]
#[derive(Clone, Copy)]
pub(crate) struct Transition {
    pub area: Rect,
    pub seconds: f32,
    pub lift: f32,
    pub(crate) priority: u8,
}

/// 在 egui 多轮布局之前清空一次请求，重算时保留第一轮检测到的页面变化。
#[cfg(windows)]
pub(crate) fn begin_frame(ctx: &Context, enabled: bool) {
    state(ctx, |s| {
        s.composite = enabled;
        s.pending = None;
    });
}

#[cfg(windows)]
pub(crate) fn take_transition(ctx: &Context) -> Option<Transition> {
    state(ctx, |s| s.pending.take())
}

/// 封面加载与实例原位交叠共用时钟。只有本帧确实提交了原位交叠时，才省略重复淡入。
pub fn blending_instance(ctx: &Context) -> bool {
    #[cfg(windows)]
    {
        state(ctx, |s| s.pending.is_some_and(|plan| plan.lift == 0.))
    }
    #[cfg(not(windows))]
    {
        let _ = ctx;
        false
    }
}

/// 初次打开只让主工作区进入。允许原生绘制器复用上一页时，目标页始终按最终位置和颜色排版。
fn arrival(ui: &Ui, slot: &'static str, key: impl Hash, seconds: f64, bounds: Rect) -> (f32, bool) {
    // 进入与返回共用同一份页面状态，方向只作用于本次原生合成，不参与内容身份计算。
    let returning = slot == "workspace-back";
    let slot = if returning { "workspace" } else { slot };
    let startup = slot == "workspace";
    // 一级切换覆盖侧栏，但窗口标题栏、常驻导航、下载底栏始终直接响应。子页只替换自己的正文。
    let area = bounds.intersect(ui.clip_rect());
    let inline = ui.layer_id().order == Order::Background && area.is_positive();
    let use_frames = inline
        && matches!(
            slot,
            "workspace"
                | "instance-detail"
                | "settings-content"
                | "version-channel"
                | "browser-project"
                | "browser-pagination"
                | "installed-category"
                | "launcher-section"
                | "game-section"
                | "studio-section"
                | "media-source"
                | "mod-source"
                | "component-step"
                | "create-step"
                | "loader-builds"
                | "about-document"
        );
    #[cfg(windows)]
    let request = match slot {
        "workspace" => Transition {
            area,
            // 全页只做短距离移动，防止宽侧栏切换时上下位移与横向宽度变化抢夺注意力。
            seconds: 0.26,
            lift: if returning { -8. } else { 10. },
            priority: 3,
        },
        // 实例复用同一个管理界面，原位交叠能保持相同像素清晰，标题另有短距离入场。
        "instance-detail" => Transition {
            area,
            seconds: INSTANCE_TIME,
            lift: 0.,
            priority: 2,
        },
        "settings-content" => Transition {
            area,
            seconds: 0.22,
            lift: 8.,
            priority: 2,
        },
        _ => Transition {
            area,
            seconds: 0.18,
            lift: 5.,
            priority: 1,
        },
    };
    let anchored = ui.opacity() < 1. || ui.input(|i| i.pointer.any_down());
    // 当前实例被移走时，旧封面可能仍包含刚刚失效的确认框。不要再把这一帧合成回来。
    let details = slot == "instance-detail";
    let slot = ui.id().with(("content", slot));
    let key = Id::new(key);
    state(ui.ctx(), |s| {
        if s.still {
            return (1., false);
        }
        let page = s.pages.entry(slot).or_insert(Page {
            key,
            start: if startup && s.frame == 0 {
                s.now
            } else {
                f64::NEG_INFINITY
            },
            anchored: false,
            last: s.frame,
        });
        if page.key != key {
            page.key = key;
            if details && s.invalid_instance {
                page.start = f64::NEG_INFINITY;
            } else if s.composite && use_frames {
                // 同一帧只提交最高层的一次切换，避免新页面里的标签页触发第二轮过渡。
                #[cfg(windows)]
                if s.pending.is_none_or(|p| p.priority < request.priority) {
                    s.pending = Some(request);
                }
                page.start = f64::NEG_INFINITY;
            } else if s.now - page.start >= seconds {
                // 连续按方向键时沿用尚未结束的淡入，避免每次选中下一行都把正文压暗。
                page.start = s.now;
                page.anchored = false;
            }
        }
        // 一旦进入拖动或按压，本次过渡只继续淡入。松手时不再跳回半途的位移。
        page.anchored |= anchored;
        page.last = s.frame;
        let t = ((s.now - page.start) / seconds).clamp(0., 1.) as f32;
        s.moving |= t < 1.;
        // 快速显现后柔和减速。用同一进度驱动亮度和位移，避免接近结束时突然停住。
        (1. - (1. - t).powi(2) * (1. + 0.35 * t), !page.anchored)
    })
}

/// 二级页只淡入自己的正文，标题、筛选和父级导航保持稳定。
pub fn page(ui: &mut Ui, slot: &'static str, key: impl Hash) {
    // 标签已占用上方布局空间时，从当前光标下方开始合成，保留滑块的独立动画。
    let bounds = ui.available_rect_before_wrap().intersect(ui.max_rect());
    let (t, _) = arrival(ui, slot, key, 0.16, bounds);
    // 已在一级页面的淡入过程中时，避免二级内容再次叠加大幅降亮。
    if t < 1. {
        ui.set_opacity(ui.opacity().min(0.72 + 0.28 * t));
    }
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
    // 没有上一帧缓存时只移动标题，避免相同的工具栏和背景随每次切换反复上下跳动。
    if slot == "instance-detail" && !state(ui.ctx(), |s| s.composite) {
        return draw(ui);
    }
    // 标题只需微移，交叠本身已承担淡入。避免标题重复降低不透明度或比侧栏晚停。
    let title = slot == "instance-title";
    let seconds = if title { INSTANCE_TIME as f64 } else { 0.26 };
    let (t, can_move) = arrival(ui, slot, key, seconds, bounds);
    let opacity = ui.opacity();
    // 一级与嵌套工作区同时切换时只对最外层执行一次变换。位移按物理像素取整，
    // 高 DPI 下仍能利用每个像素，文字和输入框边线始终对齐。
    if t < 1. && !(title && state(ui.ctx(), |s| s.composite)) {
        ui.set_opacity(opacity.min(0.74 + 0.26 * t));
    }
    let lift = if title { 5. } else { 9. };
    let dy = (lift * (1. - t)).round_to_pixels(ui.painter().pixels_per_point());
    let layer = ui.layer_id();
    let start = if can_move && dy > 0. {
        Some(
            ui.ctx()
                .graphics(|g| g.get(layer).map_or(0, |list| list.next_idx().0)),
        )
    } else {
        None
    };
    let output = draw(ui);
    ui.set_opacity(opacity);
    // 仅位移尚未收敛的帧遍历本层图元，剩余淡入由画笔直接处理。
    if let Some(start) = start {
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
    // 原生端将新旧两种侧栏与页面一起合成，不再让正在收窄的空白面板挡住新正文。
    if slot == "library-rail" && state(ui.ctx(), |s| s.composite) {
        return if compact {
            wide.with_max_x(wide.left() + 60.)
        } else {
            wide
        };
    }
    // 其他场景继续沿实际宽度展开，收起途中展开时保留当前位置。
    let open = value(
        ui.ctx(),
        ui.id().with(slot),
        if compact { 0. } else { 1. },
        0.25,
    )
    .clamp(0., 1.);
    // 保留目标边缘的小数坐标，避免高 DPI 下出现一条未覆盖的像素缝。
    wide.with_max_x(egui::lerp(wide.left() + 60. ..=wide.right(), open))
}

/// 侧栏用稳定控件 ID 跟踪选中和悬停，换序、滚动或切换窗口后不会把颜色套到另一行。
pub fn rail_item(ui: &Ui, response: &Response, row: Rect, selected: bool) -> f32 {
    let hover = response.hovered() || response.has_focus();
    // 行内的图标、名称和点击范围保持固定，只压缩底色。拖动时由拖拽预览接管。
    let press = feedback(ui, response);
    let surface = row.shrink2(vec2(2., 1.5) * press);
    super::hover(ui, response.id, surface, hover && !selected, HOVER);
    let amount = ease(ui.ctx(), response.id.with("selected"), selected);
    if amount > 0. {
        ui.painter().rect_filled(
            surface.shrink2(vec2(4., 1.) * (1. - amount)),
            CORNER_RADIUS,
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
