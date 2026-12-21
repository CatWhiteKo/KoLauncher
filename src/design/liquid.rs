//! 统一实色弹性动效。只改变画笔的颜色和几何形状，控件布局、点击范围和键盘焦点始终保持原位。
use super::*;
use std::collections::HashMap;

mod motion;
mod overlays;
pub(super) const OPEN_TIME: f32 = 0.18;
pub use motion::{content, page, rail, rail_item};

// 导航留出完整的伸长、挤压和回弹时间。
const SLIDE_TIME: f64 = 0.56;

/// 每次动画只保存起点、目标和绝对时间。跨过慢帧时直接采样现在的位置，不补算丢掉的帧。
#[derive(Clone, Copy)]
struct Tween {
    from: f32,
    to: f32,
    start: f64,
    last: u64,
}

#[derive(Clone, Default)]
struct State {
    // 每帧只读取一次辅助功能开关，避免每个按钮都重复访问上下文。
    still: bool,
    now: f64,
    frame: u64,
    moving: bool,
    waiting: bool,
    slow: u8,
    values: HashMap<Id, Tween>,
    slides: HashMap<Id, Slide>,
    pages: HashMap<Id, motion::Page>,
}

fn state<T>(ctx: &Context, f: impl FnOnce(&mut State) -> T) -> T {
    ctx.data_mut(|d| f(d.get_temp_mut_or_default(Id::new("ko-liquid"))))
}

pub(super) fn install(ctx: &Context) {
    // 同一帧若发生浮层尺寸重算，仍使用同一个动画时钟。
    ctx.on_begin_pass(
        "动效时钟",
        Arc::new(|ctx| {
            let still = ctx.data(|d| d.get_temp::<bool>(Id::new("ko-still"))).unwrap_or(false);
            let frame = ctx.cumulative_frame_nr();
            let (now, dt) = ctx.input(|i| (i.time, i.stable_dt));
            state(ctx, |s| {
                // 减少动态效果时立即结束旧过渡，重新启用也不会从半程继续播放。
                if still != s.still {
                    s.values.clear();
                    s.slides.clear();
                    s.pages.clear();
                    s.still = still;
                }
                if frame != s.frame {
                    // 只统计连续动画帧。长时间静置、切换窗口或偶发网络等待不会触发降级。
                    if (s.moving || s.waiting) && dt < 0.20 {
                        if dt > 0.024 {
                            s.slow = (s.slow + 3).min(24);
                        } else if dt < 0.020 {
                            s.slow = s.slow.saturating_sub(1);
                        }
                    }
                    s.frame = frame;
                    s.moving = false;
                    s.waiting = false;
                    // 回收滚出可见区域的条目。数千条版本列表只跟踪当前视口及刚离开的控件。
                    // 翻页可能等待网络响应，页面身份比可见控件多保留一段时间。
                    s.pages.retain(|_, v| frame.saturating_sub(v.last) <= 600);
                    s.values.retain(|_, v| frame.saturating_sub(v.last) <= 2);
                    s.slides.retain(|_, v| frame.saturating_sub(v.last) <= 2);
                }
                s.now = now;
            });
        }),
    );
    overlays::install(ctx);
    ctx.on_end_pass("动效调度", Arc::new(finish));
}

fn smooth(t: f32) -> f32 {
    t * t * (3. - 2. * t)
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0., 1.))
}

enum Timing {
    Ease(f64),
    Press,
}

/// 数值只在变更时重定向，快速移入再移出可从当前位置返回，不跳到关键帧。
fn value(ctx: &Context, id: Id, target: f32, timing: Timing) -> f32 {
    state(ctx, |s| {
        if s.still { return target; }
        let v = s.values.entry(id).or_insert(Tween {
            from: target,
            to: target,
            start: s.now,
            last: s.frame,
        });
        v.last = s.frame;
        if v.from == v.to && v.to == target {
            return target;
        }
        // 先用上一次运动的方向采样，再改变目标。短按松开时也不会切错时间尺度。
        let seconds = match timing {
            Timing::Ease(seconds) => seconds,
            Timing::Press if v.to > 0. => 0.115,
            Timing::Press => 0.44,
        };
        let t = ((s.now - v.start) / seconds).clamp(0., 1.) as f32;
        let u = 1. - t;
        // 按钮释放后略微超过原尺寸再收回。颜色与下载进度仍单调靠近目标。
        let fraction = if matches!(timing, Timing::Press) && v.to == 0. {
            // 与导航共用阻尼模型，短按松开时幅度由实际按下深度决定。
            let release = Spring {
                offset: 1.,
                speed: 0.,
            }
            .at(t * seconds as f32, 11., 20.);
            1. - release.offset * (1. - smooth(((t - 0.8) / 0.2).clamp(0., 1.)))
        } else {
            1. - u * u
        };
        let current = v.from + (v.to - v.from) * fraction;
        if v.to != target {
            v.from = current;
            v.to = target;
            v.start = s.now;
        } else if t >= 1. {
            v.from = v.to;
        }
        s.moving |= v.from != v.to;
        current
    })
}

pub fn ease(ctx: &Context, id: Id, on: bool) -> f32 {
    value(ctx, id, if on { 1. } else { 0. }, Timing::Ease(0.22))
}

/// 拖动排序只对让位行建立动画。用列表中的绝对行号插值，松手后排序写入，
/// 即使原始行号已经改变，目标行号仍一致，剩下的移动能自然结束。
pub fn reorder_row(ctx: &Context, id: Id, home: usize, target: usize) -> f32 {
    let key = id.with("reorder-row");
    let (home, target) = (home as f32, target as f32);
    let moving = state(ctx, |s| {
        if s.still {
            return false;
        }
        // 初次跨过此行，从它所在的位置出发。未参与拖动的行不为筛选和刷新播放动画。
        if home != target {
            s.values.entry(key).or_insert(Tween {
                from: home,
                to: home,
                start: s.now,
                last: s.frame,
            });
            return true;
        }
        if s.values.get(&key).is_some_and(|v| v.from != v.to || v.to != home) {
            return true;
        }
        s.values.remove(&key);
        false
    });
    if moving {
        // 沿用统一的动画时钟和减少动效设置。方向改变时从当前画面继续，避免跳回起点。
        value(ctx, key, target, Timing::Ease(0.16))
    } else {
        target
    }
}

/// 导航与快捷入口的悬停底色从中心展开，列表行使用独立的静态绘制。
pub fn hover(ui: &Ui, id: Id, area: Rect, active: bool, color: Color32) {
    if !ui.is_rect_visible(area) {
        return;
    }
    let t = ease(
        ui.ctx(),
        id.with("control-hover"),
        active && ui.is_enabled(),
    );
    if t > 0. {
        ui.painter().rect_filled(
            area.shrink2(vec2(7., 2.) * (1. - t)),
            10,
            color.gamma_multiply(t),
        );
    }
}

/// 弹簧的偏移和速度用逻辑像素及秒表示。切换目标时可以继承手感，无需从零加速。
#[derive(Clone, Copy, Default)]
struct Spring {
    offset: f32,
    speed: f32,
}

impl Spring {
    // 直接求欠阻尼弹簧在指定时刻的状态。即使中途跳过多帧，也只做一次计算。
    fn at(self, seconds: f32, decay: f32, frequency: f32) -> Self {
        let (sin, cos) = (seconds * frequency).sin_cos();
        let envelope = (-decay * seconds).exp();
        let b = (self.speed + decay * self.offset) / frequency;
        let offset = envelope * (self.offset * cos + b * sin);
        let speed = envelope * frequency * (b * cos - self.offset * sin) - decay * offset;
        Self { offset, speed }
    }
}

// 导航的位置、原始宽度和额外拉伸量彼此独立。宽度变化不会拖动相邻文字。
#[derive(Clone, Copy)]
struct Slide {
    to: Rect,
    bounds: Rect,
    position: Spring,
    width: Spring,
    stretch: Spring,
    start: f64,
    last: u64,
}

impl Slide {
    fn resting(area: Rect, frame: u64) -> Self {
        Self {
            to: area,
            bounds: area,
            position: Spring::default(),
            width: Spring::default(),
            stretch: Spring::default(),
            start: f64::NEG_INFINITY,
            last: frame,
        }
    }

    fn sample(&self, now: f64) -> (Rect, Spring, Spring, Spring) {
        let elapsed = (now - self.start).max(0.);
        if elapsed >= SLIDE_TIME {
            return (
                self.to,
                Spring::default(),
                Spring::default(),
                Spring::default(),
            );
        }
        let t = elapsed as f32;
        let position = self.position.at(t, 12., 12.);
        let width = self.width.at(t, 14., 10.);
        let stretch = self.stretch.at(t, 7.4, 17.);
        // 平动先落定，形变稍后回弹。横向拉开时降低高度，压缩时略微增高。
        // 去掉最后几帧的小数像素残差，让静止后的边缘精确贴合目标。
        let fade = 1. - smooth(((t - 0.41) / (SLIDE_TIME as f32 - 0.41)).clamp(0., 1.));
        let base = (self.to.width() + width.offset * fade).max(1.);
        let strain = (stretch.offset * fade / base).clamp(-0.18, 0.52);
        let w = (base * (1. + strain)).min(self.bounds.width());
        let h = self.to.height();
        let height = (h / (1. + strain * 0.6)).min(h + 3.);
        // 外侧边缘始终在当前分组内。到达边界后由宽高体现回弹，不把图形裁平。
        let center = self.to.center().x + position.offset * fade;
        let left = (center - w * 0.5)
            .max(self.bounds.left())
            .min(self.bounds.right() - w);
        let body = rect(left, self.to.center().y - height * 0.5, w, height);
        (body, position, width, stretch)
    }

    fn redirect(&mut self, area: Rect, now: f64) {
        let (body, position, width, stretch) = self.sample(now);
        let distance = area.center().x - body.center().x;
        // 保留上一段的速度和轮廓，快速横跨多个标签时限制惯性，防止突然放大。
        let span = area.width().min(body.width()).max(1.);
        let impulse = (distance.abs() * 10.5 + position.speed.abs() * 0.22).min(span * 13.5);
        let extra = stretch
            .offset
            .clamp(-body.width() * 0.16, body.width() * 0.34);
        self.position = Spring {
            offset: -distance,
            speed: position.speed.clamp(-span * 5., span * 5.),
        };
        self.width = Spring {
            offset: body.width() - extra - area.width(),
            speed: width.speed,
        };
        self.stretch = Spring {
            offset: extra,
            speed: (stretch.speed + impulse).clamp(-span * 8., span * 14.),
        };
        self.bounds = body.union(area);
        self.to = area;
        self.start = now;
    }
}

/// 导航始终绘制单个实色圆角块。横向分组和细下划线共用弹簧，不需要额外图层和纹理。
pub fn selection(ui: &Ui, id: Id, area: Rect, color: Color32) {
    if !area.is_positive() {
        return;
    }
    let body = state(ui.ctx(), |s| {
        if s.still { return area; }
        let step = s
            .slides
            .entry(id)
            .or_insert_with(|| Slide::resting(area, s.frame));
        if step.to != area {
            // 窗口移动、尺寸变化或重新进入页面时跟随布局，避免从旧位置飞入。
            let layout = (area.center().y - step.to.center().y).abs() > 0.5
                || (area.center().x - step.to.center().x).abs()
                    < area.width().min(step.to.width()) * 0.55
                || s.frame.saturating_sub(step.last) > 1;
            if layout {
                *step = Slide::resting(area, s.frame);
            } else {
                step.redirect(area, s.now);
            }
        }
        step.last = s.frame;
        s.moving |= s.now - step.start < SLIDE_TIME;
        step.sample(s.now).0
    });
    ui.painter().rect_filled(body, body.height() * 0.5, color);
}

/// 同一条进度轨道既支持可测量的下载，也支持无总量的等待。只有等待状态持续刷新。
pub fn progress(ui: &Ui, id: Id, area: Rect, ratio: Option<f32>, color: Color32) {
    if !ui.is_rect_visible(area) || area.width() <= 0. {
        return;
    }
    // 确定进度只向真实数值靠近，避免回弹时显示超出实际下载量的进度。
    let (left, span) = if let Some(f) = ratio {
        (
            0.,
            value(
                ui.ctx(),
                id.with("level"),
                f.clamp(0., 1.),
                Timing::Ease(0.22),
            ),
        )
    } else {
        // 等待状态沿轨道往返。中途顺着速度伸展，换向时压缩并回弹，始终保持连续的圆角轮廓。
        let phase = state(ui.ctx(), |s| {
            s.waiting = true;
            (s.now * 2.55).rem_euclid(std::f64::consts::TAU) as f32
        });
        let (position, speed) = phase.sin_cos();
        let turn = (phase + std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::PI) / 2.55;
        let kick = Spring {
            offset: 0.,
            speed: -1.8,
        }
        .at(turn, 6.8, 18.);
        let span =
            (0.22 + 0.16 * speed * speed + kick.offset).max((area.height() / area.width()).min(1.));
        ((1. - span) * (position + 1.) * 0.5, span)
    };
    if span > 0. {
        let body = rect(
            area.left() + left * area.width(),
            area.top(),
            span * area.width(),
            area.height(),
        );
        ui.painter().rect_filled(body, area.height() * 0.5, color);
    }
}

/// 对话框和短菜单的加载提示只占一行，滚出视口后停止刷新。
pub fn waiting(ui: &mut Ui) {
    let (id, area) = ui.allocate_space(vec2(40., 20.));
    progress(
        ui,
        id,
        Rect::from_center_size(area.center(), vec2(40., 6.)),
        None,
        MINT,
    );
}

/// 按压比悬停更快收缩，松手后再柔和地展开。
pub(super) fn press(ctx: &Context, id: Id, pressed: bool) -> f32 {
    value(
        ctx,
        id.with("pressure"),
        if pressed { 1. } else { 0. },
        Timing::Press,
    )
}

/// 输入框仅通过边框颜色显示焦点。
pub fn field(ui: &Ui, id: Id, area: Rect, focused: bool) -> f32 {
    let t = ease(ui.ctx(), id.with("field-focus"), focused);
    ui.painter().rect(
        area,
        7,
        BG,
        Stroke::new(1.0_f32, mix(OUTLINE, MINT, t)),
        StrokeKind::Inside,
    );
    t
}

fn finish(ctx: &Context) {
    if ctx.input(|i| i.viewport().minimized == Some(true)) {
        return;
    }
    let (compact, moving, waiting) = state(ctx, |s| (s.slow >= 6, s.moving, s.waiting));
    // 一帧只安排一次下一帧，所有过渡结束后由输入或后台消息重新唤醒。
    if moving {
        ctx.request_repaint();
    } else if waiting {
        // 仅等待后台结果时限制刷新频率；有实际交互则交由显示器同步。
        ctx.request_repaint_after(std::time::Duration::from_millis(if compact {
            33
        } else {
            16
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn liquid_motion_settles_after_slow_frames() {
        // 在真实 egui 帧循环中模拟按下、松开和连续慢帧，不依赖显示器和实际墙钟。
        let ctx = Context::default();
        install(&ctx);
        let point = pos2(36., 26.);
        let group = Id::new("group");
        let frame = |time: f64, pressed: Option<bool>, on: bool| {
            let mut input = RawInput {
                time: Some(time),
                screen_rect: Some(rect(0., 0., 790., 560.)),
                ..Default::default()
            };
            if let Some(pressed) = pressed {
                input.events.push(Event::PointerMoved(point));
                input.events.push(Event::PointerButton {
                    pos: point,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
            let output = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let track = rect(16., 16., 40., 20.);
                    let response = ui.interact(track, Id::new("toggle"), Sense::click());
                    // 开关状态立即生效，单独切换时不得启动动画时钟。
                    paint_switch(ui, track, on, true);
                    if response.clicked() {
                        assert!(on && !state(ctx, |s| s.moving));
                    }
                    let x = if on { 290. } else { 12. };
                    selection(ui, group, rect(x, 60., 90., 32.), MINT);
                    progress(
                        ui,
                        Id::new("test-progress"),
                        rect(14., 120., 400., 6.),
                        Some(if on { 1. } else { 0. }),
                        AMBER,
                    );
                });
            });
            // 检查变形过程和恢复后的顶点，防止不合法坐标传入显卡。
            for item in ctx.tessellate(output.shapes, output.pixels_per_point) {
                if let epaint::Primitive::Mesh(mesh) = item.primitive {
                    assert!(mesh.is_valid() && mesh.vertices.iter().all(|v| v.pos.is_finite()));
                }
            }
            output.viewport_output[&ViewportId::ROOT].repaint_delay
        };
        frame(0., None, false);
        frame(0.016, Some(true), false);
        assert!(frame(0.032, Some(false), true).is_zero());

        frame(0.074, None, true);
        frame(0.116, None, true);
        assert!(state(&ctx, |s| s.slow >= 6));
        let slide = state(&ctx, |s| s.slides[&group]);
        // 位置与宽度分开收敛。拉伸、压缩和小幅回弹均不得越过两端。
        let sample = |elapsed| slide.sample(slide.start + elapsed).0;
        let extended = sample(0.07);
        let squeezed = sample(0.25);
        let bounced = sample(0.43);
        assert!(extended.width() > slide.to.width() * 1.3 && extended.height() < slide.to.height());
        assert!(
            squeezed.width() < slide.to.width() * 0.95 && squeezed.height() > slide.to.height()
        );
        assert!(bounced.width() > slide.to.width() && bounced.right() <= slide.to.right() + 0.001);
        // 在运动中折返时轮廓连续，最后准确回到新目标。
        let mut reverse = slide;
        let at = slide.start + 0.13;
        let before = sample(0.13);
        let target = rect(12., 60., 90., 32.);
        reverse.redirect(target, at);
        let after = reverse.sample(at).0;
        assert!(after.min.distance(before.min) < 0.01 && after.max.distance(before.max) < 0.01);
        assert_eq!(reverse.sample(at + SLIDE_TIME + 0.01).0, target);
        // 让慢帧越过结束时刻，再给框架两帧消化既有刷新请求。
        frame(0.62, None, true);
        frame(0.64, None, true);
        assert!(!frame(0.66, None, true).is_zero());
        assert!(state(&ctx, |s| !s.moving));
    }
}
