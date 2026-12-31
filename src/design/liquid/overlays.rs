//! 窗口、确认框和菜单统一在绘制完成后处理。关闭只回放最后一帧图元，不再执行窗口逻辑。
use super::*;
use egui::{
    emath::GuiRounding,
    epaint::{ClippedShape, textures::TextureManager},
    layers::ShapeIdx,
};

// 缩短菜单进入和离开的位移，靠近窗口底边的最后一项不会长时间滑出可见区。
const TRAVEL: f32 = 6.;

/// 每层至多保留一帧。纹理仍由业务持有，回放时重新确认纹理是否可用。
struct Overlay {
    opened: f64,
    closed: Option<f64>,
    // 入场起点与缓存图元已经偏移的距离分开保存，浮层半途关闭又打开时使用上帧的实际位置。
    distance: f32,
    shift: f32,
    last: Vec<ClippedShape>,
}

#[derive(Default)]
struct Overlays {
    layers: HashMap<LayerId, Overlay>,
    viewport: Option<(Rect, f32)>,
}

pub(super) fn install(ctx: &Context) {
    // 每个上下文独立持有缓存，统一交给现有的动效调度器请求下一帧。
    let overlays = Arc::new(epaint::mutex::Mutex::new(Overlays::default()));
    ctx.on_end_pass("浮层进出", Arc::new(move |ctx| overlays.lock().paint(ctx)));
}

/// 文字只调透明度，保留共享字形。已经释放的图片和自定义渲染回调不参与退场。
fn fade(shape: &mut Shape, alpha: f32, textures: &TextureManager) {
    match shape {
        Shape::Text(text) => text.opacity_factor *= alpha,
        Shape::Vec(group) => {
            for child in group {
                fade(child, alpha, textures);
            }
        }
        Shape::Callback(_) => *shape = Shape::Noop,
        _ if shape.texture_id() != TextureId::default()
            && textures.meta(shape.texture_id()).is_none() =>
        {
            *shape = Shape::Noop;
        }
        _ => epaint::shape_transform::adjust_colors(shape, move |color| {
            if *color != Color32::PLACEHOLDER {
                *color = color.gamma_multiply(alpha);
            }
        }),
    }
}

/// 共享元素转场只重绘不可交互的旧控件。沿用弹层的纹理检查，避免重放已释放的图标。
pub(crate) fn replay(ui: &Ui, items: &[ClippedShape], opacity: f32) {
    let alpha = opacity * ui.opacity();
    if items.is_empty() || alpha <= 0. {
        return;
    }
    let layer = ui.layer_id();
    let clip = ui.clip_rect();
    let manager = ui.ctx().tex_manager();
    ui.ctx().graphics_mut(|graphics| {
        let list = graphics.entry(layer);
        let textures = manager.read();
        // 批量写入同一图层，无需为每个图标重新加锁。文字仍共用已经排版好的字形。
        for mut item in items.iter().cloned() {
            fade(&mut item.shape, alpha, &textures);
            list.add(item.clip_rect.intersect(clip), item.shape);
        }
    });
}

/// 遮罩铺满视口，只变明暗。对话框与其内部裁剪区同步移动，避免文字被输入框裁掉。
fn offset(item: &mut ClippedShape, dy: f32, screen: Rect) {
    if dy != 0. && !matches!(&item.shape, Shape::Rect(r) if r.rect.contains_rect(screen)) {
        motion::shift(item, vec2(0., dy), screen);
    }
}

impl Overlays {
    fn paint(&mut self, ctx: &Context) {
        // egui 的测量帧没有提交给渲染器，不能用来覆盖最后一次可见内容。
        if ctx.will_discard() {
            return;
        }
        // 外部移走实例时，丢弃这一帧失效的退场快照。仍在绘制的浮层继续保留。
        let (now, still, current_only, invalidated) = state(ctx, |s| {
            (
                s.now,
                s.still,
                s.current_only,
                std::mem::take(&mut s.invalid_instance),
            )
        });
        let screen = ctx.content_rect();
        let viewport = (screen, ctx.pixels_per_point());
        let resized = self
            .viewport
            .replace(viewport)
            .is_some_and(|v| v != viewport);
        if still || ctx.input(|i| i.viewport().minimized == Some(true)) {
            self.layers.clear();
            return;
        }
        // 仅处理由 Area 管理的浮层，避开主画布、拖动预览和鼠标提示。
        let layers = ctx.memory(|m| m.areas().visible_layer_ids());
        let manager = ctx.tex_manager();
        let pressed = ctx.input(|i| i.pointer.any_down());
        let mut moving = false;
        ctx.graphics_mut(|graphics| {
            let mut opened = false;
            for id in layers {
                if !matches!(id.order, Order::Middle | Order::Foreground) {
                    continue;
                }
                let Some(list) = graphics.get_mut(id).filter(|list| !list.is_empty()) else {
                    continue;
                };
                // 原生浮层已按样式淡入，只附加一次位移。拖动窗口时及时对齐鼠标。
                let layer = self.layers.entry(id).or_insert_with(|| {
                    opened = true;
                    Overlay {
                        opened: now,
                        closed: None,
                        distance: TRAVEL,
                        shift: 0.,
                        last: Vec::new(),
                    }
                });
                if layer.closed.take().is_some() {
                    layer.opened = now;
                    opened = true;
                }
                if pressed || resized {
                    layer.opened = f64::NEG_INFINITY;
                }
                let remaining = (1. - (now - layer.opened) / OPEN_TIME as f64).clamp(0., 1.) as f32;
                // 位移与 egui 自身的二次淡入共享节奏，避免文字先停住再等待背景完全显现。
                let dy = (layer.distance * remaining.powi(2)).round_to_pixels(viewport.1);
                layer.shift = dy;
                if dy > 0. {
                    moving = true;
                    for i in 0..list.next_idx().0 {
                        list.mutate_shape(ShapeIdx(i), |item| offset(item, dy, screen));
                    }
                }
                // 复用图元数组，极长列表跳过退场缓存，限制额外开销。
                layer.last.clear();
                // 含临时凭证的界面仍有正常入场反馈，但离开时不再保留任何旧字形和图像。
                if !current_only && list.next_idx().0 <= 4096 {
                    layer.last.extend(
                        list.all_entries()
                            .filter(|item| !matches!(item.shape, Shape::Noop | Shape::Callback(_)))
                            .cloned(),
                    );
                }
            }
            // 原生窗口关闭后已没有可交互控件，只向原图层追加最后一帧的淡出画面。
            // 新窗口出现或视口变化时立即释放旧画面，避免两个遮罩叠加。
            self.layers.retain(|id, layer| {
                if graphics.get(*id).is_some_and(|list| !list.is_empty()) {
                    return true;
                }
                if current_only || invalidated || opened || resized || layer.last.is_empty() {
                    return false;
                }
                let start = *layer.closed.get_or_insert(now);
                let t = ((now - start) / 0.12).clamp(0., 1.) as f32;
                if t >= 1. {
                    return false;
                }
                // 缓存中的位置可能仍在入场途中，只走完剩余距离。若下一帧重新打开，
                // 从当前物理像素继续返回，避免先跳回完整入场高度再落下。
                let travel = smooth(t);
                let dy = ((TRAVEL - layer.shift) * travel).round_to_pixels(viewport.1);
                layer.distance = layer.shift + dy;
                let list = graphics.entry(*id);
                let textures = manager.read();
                for mut item in layer.last.iter().cloned() {
                    fade(&mut item.shape, 1. - travel, &textures);
                    offset(&mut item, dy, screen);
                    list.add(item.clip_rect, item.shape);
                }
                moving = true;
                true
            });
        });
        if moving {
            state(ctx, |s| s.moving = true);
        }
    }
}
