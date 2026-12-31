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

/// 只用页面层级决定节奏和覆盖关系。实例封面的原位叠化与工作区返回是两种不同的交接。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Passage {
    Workspace { returning: bool },
    Settings,
    Instance,
    Tab,
}

impl Passage {
    /// 同一次操作同时改变工作区和页签时，只播放外层，避免新正文又被压暗一次。
    fn priority(self) -> u8 {
        match self {
            Self::Workspace { .. } => 3,
            Self::Settings | Self::Instance => 2,
            Self::Tab => 1,
        }
    }

    /// 原生交叠和只画新页面的路径共用节奏。小范围的标签切换更快，连续浏览时不用等整页落定。
    pub(crate) fn seconds(self) -> f32 {
        match self {
            Self::Workspace { .. } => 0.29,
            Self::Settings => 0.23,
            Self::Instance => INSTANCE_TIME,
            Self::Tab => 0.18,
        }
    }

    /// 首尾两行的启动时间差占总时长的比例，负值代表从下向上交接。这里没有任何像素位移。
    #[cfg(windows)]
    pub(crate) fn stagger(self) -> f32 {
        match self {
            Self::Workspace { returning: false } => 0.38,
            Self::Workspace { returning: true } => -0.38,
            Self::Settings => 0.28,
            Self::Tab => 0.18,
            Self::Instance => 0.,
        }
    }
}

/// 原生端只接收需要替换的区域和节奏，不持有上一页的业务对象或交互事件。
#[cfg(windows)]
#[derive(Clone, Copy)]
pub(crate) struct Transition {
    pub area: Rect,
    pub passage: Passage,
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
        state(ctx, |s| {
            s.pending
                .is_some_and(|plan| plan.passage == Passage::Instance)
        })
    }
    #[cfg(not(windows))]
    {
        let _ = ctx;
        false
    }
}

/// 初次打开只让主工作区进入。允许原生绘制器复用上一页时，目标页始终按最终位置和颜色排版。
fn arrival(ui: &Ui, slot: &'static str, key: impl Hash, bounds: Rect) -> (f32, bool) {
    // 进入与返回共用同一份页面状态，方向只作用于本次原生合成，不参与内容身份计算。
    let returning = slot == "workspace-back";
    // 共享角色转场有自己的入场和返程，不能再叠一层含人物的原生交接。
    let shared_actor = slot == "workspace-character";
    let slot = if returning || shared_actor {
        "workspace"
    } else {
        slot
    };
    let passage = match slot {
        "workspace" => Passage::Workspace { returning },
        "settings-content" => Passage::Settings,
        "instance-detail" | "instance-title" => Passage::Instance,
        _ => Passage::Tab,
    };
    let seconds = passage.seconds() as f64;
    // 只有主画布中的可见区域能借用上一帧；授权表单、独立窗口和含临时数据的子页只绘制当前内容。
    let area = bounds.intersect(ui.clip_rect());
    let inline = ui.layer_id().order == Order::Background && area.is_positive();
    let use_frames = inline
        && matches!(
            slot,
            "workspace"
                | "instance-detail"
                | "settings-content"
                | "java-list"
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
                | "create-mode"
                | "create-step"
                | "mod-first-step"
                | "wardrobe-outfits"
                | "loader-builds"
                | "about-document"
        );
    let anchored = ui.opacity() < 1. || ui.input(|input| input.pointer.any_down());
    let details = slot == "instance-detail";
    let startup = slot == "workspace";
    let slot = ui.id().with(("content", slot));
    let key = Id::new(key);
    state(ui.ctx(), |s| {
        // 同帧可能重排过一次，上一轮申请的整页合成也不能带到共享角色的画面中。
        #[cfg(windows)]
        if shared_actor {
            s.pending = None;
        }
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
        let changed = page.key != key;
        page.key = key;
        page.last = s.frame;
        // 多轮布局只认层级最高的变化。随父页面出现的子页仍要登记新身份，下一帧不能再补播。
        let nested = inline && s.page_priority > passage.priority();
        if inline && (changed || shared_actor) {
            s.page_priority = s.page_priority.max(passage.priority());
        }
        // 移走实例时旧确认框已经失效；共享人物的姿势、浮栏和灯光则全部交给人物自己的时间线。
        if shared_actor || nested || (details && s.invalid_instance) {
            page.start = f64::NEG_INFINITY;
        } else if changed {
            if s.composite && use_frames {
                // 同一帧只提交最高层的一次切换，避免新页面里的标签页触发第二轮过渡。
                #[cfg(windows)]
                if s.pending
                    .is_none_or(|plan| plan.passage.priority() < passage.priority())
                {
                    s.pending = Some(Transition { area, passage });
                }
                page.start = f64::NEG_INFINITY;
            } else if s.now - page.start >= seconds {
                // 从静止状态进入新页时播放完整淡入。
                page.start = s.now;
                page.anchored = false;
            } else if passage != Passage::Instance {
                // 快速换页时保留已经亮起的一部分，但至少给新内容留下四分之三的入场时间。
                // 连按方向键不会反复从最低透明度开始，临近结束才切换也不会瞬间跳到终点。
                page.start = page.start.max(s.now - seconds * 0.25);
            }
        }
        // 只有经典实例标题仍可微移。一旦按下鼠标，松手也不再跳回半途的位置。
        page.anchored |= anchored;
        let t = ((s.now - page.start) / seconds).clamp(0., 1.) as f32;
        s.moving |= t < 1.;
        (1. - (1. - t).powi(2) * (1. + 0.35 * t), !page.anchored)
    })
}

/// 标签已占用上方布局空间时，从当前光标下方开始合成，保留滑块的独立动画。
pub fn page(ui: &mut Ui, slot: &'static str, key: impl Hash) {
    let bounds = ui.available_rect_before_wrap().intersect(ui.max_rect());
    page_in(ui, slot, key, bounds);
}

/// 绝对定位的工具栏不会推进布局光标。由调用方提供正文范围，不能把固定导航一起带入过渡。
pub(crate) fn page_in(ui: &mut Ui, slot: &'static str, key: impl Hash, bounds: Rect) {
    let (progress, _) = arrival(ui, slot, key, bounds);
    // 没有可用的上一帧时，直接从当前背景上显现新内容；父级已在淡入则不重复乘透明度。
    if progress < 1. {
        ui.set_opacity(ui.opacity().min(0.36 + 0.64 * progress));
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

/// 正文按原位排版，先记录父级画笔状态，再在区域结束时恢复，不影响后续绘制的常驻控件。
pub fn content<R>(
    ui: &mut Ui,
    slot: &'static str,
    key: impl Hash,
    bounds: Rect,
    draw: impl FnOnce(&mut Ui) -> R,
) -> R {
    // 没有上一帧缓存时只移动标题，避免相同的工具栏和背景随每次切换反复上下跳动。
    if slot == "instance-detail" && !compositing(ui.ctx()) {
        return draw(ui);
    }
    // 页面和磨砂玻璃始终在最终坐标绘制。仅经典封面标题保留五点以内的入场，不触碰任何风景图元。
    let title = slot == "instance-title";
    let (t, can_move) = arrival(ui, slot, key, bounds);
    let opacity = ui.opacity();
    if t < 1. && !(title && compositing(ui.ctx())) {
        let floor = if title { 0.74 } else { 0.26 };
        ui.set_opacity(opacity.min(egui::lerp(floor..=1., t)));
    }
    // 五点的短行程不能先取整，否则高刷屏也只能看到几个固定位置。
    let dy = if title && can_move { 5. * (1. - t) } else { 0. };
    let layer = ui.layer_id();
    let start = if dy > 0. {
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
        let whole = dy.round_to_pixels(ui.painter().pixels_per_point());
        ui.ctx().graphics_mut(|graphics| {
            if let Some(list) = graphics.get_mut(layer) {
                for index in start..list.next_idx().0 {
                    list.mutate_shape(ShapeIdx(index), |item| {
                        // egui 会吸附整段文字的起点。整数部分移动画笔，余量只写入本次出画的行位置。
                        // 行内字形仍由原布局共享；动画结束后恢复原始像素对齐，不改点击范围。
                        if let Shape::Text(text) = &mut item.shape {
                            text.pos.y += whole;
                            for row in &mut Arc::make_mut(&mut text.galley).rows {
                                row.pos.y += dy - whole;
                            }
                            item.clip_rect = item.clip_rect.translate(vec2(0., dy)).intersect(clip);
                        } else {
                            shift(item, vec2(0., dy), clip);
                        }
                    });
                }
            }
        });
    }
    output
}

/// 宽栏按目标宽度排版，只让可见边界滑动。调整窗口尺寸时跟随实际宽度，不追逐每个像素。
pub fn rail(ui: &Ui, slot: &'static str, wide: Rect, compact: bool) -> Rect {
    // 原生端将新旧两种侧栏与页面一起合成，不再让正在收窄的空白面板挡住新正文。
    if slot == "library-rail" && compositing(ui.ctx()) {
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
