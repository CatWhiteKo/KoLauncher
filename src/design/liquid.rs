//! 统一实色弹性动效。只改变画笔的颜色和几何形状，控件布局、点击范围和键盘焦点始终保持原位。
use super::*;
use std::collections::HashMap;

mod motion;
mod overlays;
// 悬停先有反馈，开关的位移略长。标题、侧栏和原生封面交叠共用同一段节拍。
pub(super) const OPEN_TIME: f32 = 0.18;
pub(super) const INSTANCE_TIME: f32 = 0.23;
pub(crate) use motion::{Passage, page_in};
#[cfg(windows)]
pub(crate) use motion::{Transition, begin_frame, take_transition};
pub use motion::{blending_instance, content, page, rail, rail_item};
pub(crate) use overlays::replay;

// 导航留出完整的伸长、挤压和回弹时间。
const SLIDE_TIME: f64 = 0.32;

/// 每次动画保存起点、起始速度、目标和绝对时间。跨过慢帧时直接采样当前位置，不补算丢掉的帧。
#[derive(Clone, Copy)]
struct Tween {
    from: f32,
    speed: f32,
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
    // 任务进度独立保存，用户切换减少动态效果时仍然从当前显示值继续推进。
    levels: HashMap<Id, Tween>,
    pressures: HashMap<Id, Pressure>,
    slides: HashMap<Id, Slide>,
    pages: HashMap<Id, motion::Page>,
    // 一次窗口提交可能包含多轮布局。只让这次切换最外层的页面参与动画，子级同步到最终身份。
    page_priority: u8,
    // 有短码或临时凭证的画面仅允许绘制当帧前景，不能留给下一页或浮层退场回放。
    current_only: bool,
    // 实例失效时仅到下一次实际提交为止，不回放已关闭的旧确认框和详情。
    invalid_instance: bool,
    // 只有原生绘制器能提供上一帧时才接管整页过渡。其他平台和测试继续使用图元动画。
    composite: bool,
    #[cfg(windows)]
    pending: Option<Transition>,
}

fn state<T>(ctx: &Context, f: impl FnOnce(&mut State) -> T) -> T {
    ctx.data_mut(|d| f(d.get_temp_mut_or_default(Id::new("ko-liquid"))))
}

/// 页签可在同一帧的第二轮排版中进入授权或联机状态，及时撤回第一轮的合成请求。
pub(crate) fn prevent_replay(ctx: &Context) {
    state(ctx, |motion| {
        motion.current_only = true;
        motion.composite = false;
        #[cfg(windows)]
        {
            motion.pending = None;
        }
    });
}

/// 仅原生画笔保留完整画面时，才让静止机位也复用不含人物的底片。
pub(crate) fn compositing(ctx: &Context) -> bool {
    state(ctx, |motion| motion.composite)
}

#[cfg(windows)]
pub(crate) fn can_replay(ctx: &Context) -> bool {
    state(ctx, |motion| !motion.current_only)
}

/// 目录已被移走或替换，旧弹窗和大封面不再代表可操作的对象。
/// 这里仅标记失效，等真实绘制完成再消费，避免中途的测量帧提前复位。
pub(crate) fn invalidate_instance_frame(ctx: &Context) {
    state(ctx, |s| s.invalid_instance = true);
}

pub(super) fn install(ctx: &Context) {
    // 同一帧若发生浮层尺寸重算，仍使用同一个动画时钟。
    ctx.on_begin_pass(
        "动效时钟",
        Arc::new(|ctx| {
            let still = ctx
                .data(|d| d.get_temp::<bool>(Id::new("ko-still")))
                .unwrap_or(false);
            let frame = ctx.cumulative_frame_nr();
            let (now, dt) = ctx.input(|i| (i.time, i.stable_dt));
            state(ctx, |s| {
                // 切换偏好时仅重置界面动效，保留下载、安装等任务的进度轨迹。
                if still != s.still {
                    s.values.clear();
                    s.pressures.clear();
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
                    s.page_priority = 0;
                    s.current_only = false;
                    s.moving = false;
                    s.waiting = false;
                    // 回收滚出可见区域的条目。数千条版本列表只跟踪当前视口及刚离开的控件。
                    // 翻页可能等待网络响应，页面身份比可见控件多保留一段时间。
                    s.pages.retain(|_, v| frame.saturating_sub(v.last) <= 600);
                    s.pressures.retain(|_, v| frame.saturating_sub(v.last) <= 2);
                    s.values.retain(|_, v| frame.saturating_sub(v.last) <= 2);
                    s.levels.retain(|_, v| frame.saturating_sub(v.last) <= 2);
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
    // 先解析当前主题，再混合两个端点。否则初雪的白色面板悬停时会短暂闪成深色。
    theme::resolve(a).lerp_to_gamma(theme::resolve(b), t.clamp(0., 1.))
}

impl Tween {
    // 初见控件直接使用真实状态，避免滚动大列表时每一行都从零开始播放。
    fn resting(target: f32, frame: u64) -> Self {
        Self {
            from: target,
            speed: 0.,
            to: target,
            start: f64::NEG_INFINITY,
            last: frame,
        }
    }

    // 三次 Hermite 曲线允许指定起始速度，末端速度始终为零。
    // 直接解析求导，方向反转时不需要从相邻帧的像素差估算速度。
    fn sample(&self, now: f64, duration: f64) -> (f32, f32) {
        let t = ((now - self.start) / duration).clamp(0., 1.) as f32;
        if t >= 1. {
            return (self.to, 0.);
        }
        let u = 1. - t;
        let delta = self.from - self.to;
        let offset = (delta * (1. + 2. * t) + self.speed * duration as f32 * t) * u * u;
        let speed = u * (self.speed * (1. - 3. * t) - 6. * delta * t / duration as f32);
        (self.to + offset, speed)
    }
}

// 控件过渡和任务进度复用同一条速度曲线，只有控件过渡受减少动态效果控制。
enum Track {
    Control,
    Progress,
}

fn value(ctx: &Context, id: Id, target: f32, duration: f64) -> f32 {
    interpolate(ctx, id, target, duration, Track::Control)
}

/// 目标改变时先采样旧轨迹，随后沿用当前位置。静止起步迅速，连续拖动和折返时平顺减速。
fn interpolate(ctx: &Context, id: Id, target: f32, duration: f64, track: Track) -> f32 {
    state(ctx, |s| {
        let tracks = match track {
            Track::Control if s.still => return target,
            Track::Control => &mut s.values,
            Track::Progress => &mut s.levels,
        };
        let v = tracks
            .entry(id)
            .or_insert_with(|| Tween::resting(target, s.frame));
        v.last = s.frame;
        if v.from == v.to && v.to == target {
            return target;
        }
        let (current, speed) = v.sample(s.now, duration);
        if v.to != target {
            // 同向时保留速度并限制在单调区间。反向时仅保留很短的惯性，
            // 让轨迹不穿过上个端点，避免颜色越界、侧栏越过展开宽度。
            let delta = target - current;
            let velocity = delta / duration as f32;
            let limit = if speed * delta < 0. {
                ((v.to - current).abs() * 4. / duration as f32).min(velocity.abs() * 0.45)
            } else {
                velocity.abs() * 3.
            };
            v.speed = if s.now - v.start >= duration {
                velocity * 1.65
            } else {
                speed.clamp(-limit, limit)
            };
            v.from = current;
            v.to = target;
            v.start = s.now;
        } else if s.now - v.start >= duration {
            v.from = v.to;
            v.speed = 0.;
        }
        s.moving |= v.from != v.to;
        current
    })
}

pub fn ease(ctx: &Context, id: Id, on: bool) -> f32 {
    value(ctx, id, if on { 1. } else { 0. }, 0.145).clamp(0., 1.)
}

/// 开关比悬停多保留一小段滑行，开关反向时延续轨道当前位置。
pub(super) fn switch_progress(ctx: &Context, id: Id, on: bool) -> f32 {
    value(ctx, id, if on { 1. } else { 0. }, 0.17).clamp(0., 1.)
}

/// 实例列表共用一块选中底色。沿行号插值，滚动改变坐标原点时仍然跟随列表内容。
pub fn instance_cursor(ui: &Ui, item: Id, index: usize, sorting: bool) -> f32 {
    let key = ui.id().with("instance-cursor");
    let target = index as f32;
    let previous = ui.ctx().data_mut(|data| {
        let previous = data.get_temp::<Id>(key);
        data.insert_temp(key, item);
        previous
    });
    // 筛选、重排只改变同一实例所在的行，不应触发一次跨行选择。远距离跳转也不扫过整份目录。
    state(ui.ctx(), |s| {
        if let Some(tween) = s.values.get(&key)
            && (sorting
                || tween.last + 1 < s.frame
                || (tween.to != target && previous == Some(item))
                || (tween.to - target).abs() > 6.)
        {
            s.values.remove(&key);
        }
    });
    // 复用可折返的速度曲线，连按方向键时从当前显示位置继续。
    value(ui.ctx(), key, target, INSTANCE_TIME as f64)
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
            s.values
                .entry(key)
                .or_insert_with(|| Tween::resting(home, s.frame));
            return true;
        }
        if s.values
            .get(&key)
            .is_some_and(|v| v.from != v.to || v.to != home)
        {
            return true;
        }
        s.values.remove(&key);
        false
    });
    if moving {
        // 沿用统一的动画时钟和减少动效设置。方向改变时从当前画面继续，避免跳回起点。
        value(ctx, key, target, 0.16)
    } else {
        target
    }
}

/// 导航与快捷入口的悬停底色从中心展开，完整命中区始终固定。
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
            area.shrink2(vec2(3., 1.) * (1. - t)),
            CORNER_RADIUS,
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
        // 将同一条弹簧曲线完整压缩至 320 毫秒，并换算速度，保证切换中途折返时位置连续。
        let rate = 0.48 / SLIDE_TIME as f32;
        let t = elapsed as f32 * rate;
        let position = self.position.at(t, 15., 10.);
        let width = self.width.at(t, 17., 11.);
        let mut stretch = self.stretch.at(t, 8.4, 17.);
        // 平动先落定，形变稍后回弹。横向拉开时降低高度，压缩时略微增高。
        // 去掉最后几帧的小数像素残差，让静止后的边缘精确贴合目标。
        let fade = 1. - smooth(((t - 0.34) / (0.48 - 0.34)).clamp(0., 1.));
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
        // 返回屏幕上实际可见的形变，包含限幅和收尾。快速反向时高度也能从原轮廓接续。
        stretch.offset = strain * w / (1. + strain);
        stretch.speed *= fade;
        (body, position, width, stretch)
    }

    fn redirect(&mut self, area: Rect, now: f64) {
        let (body, position, width, stretch) = self.sample(now);
        let distance = area.center().x - body.center().x;
        // 保留上一段的速度和轮廓，快速横跨多个标签时限制惯性，防止突然放大。
        let span = area.width().min(body.width()).max(1.);
        let impulse = (distance.abs() * 7. + position.speed.abs() * 0.16).min(span * 12.5);
        let extra = stretch.offset;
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

/// 导航只绘制一个滑动块。横向分组和细下划线共用弹簧，不需要额外图层和纹理。
pub fn selection(ui: &Ui, id: Id, area: Rect, color: Color32) {
    if !area.is_positive() {
        return;
    }
    let body = state(ui.ctx(), |s| {
        if s.still {
            return area;
        }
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
    // 只变更分段滑块的材质，标题导航的金色短线与进度条不参与换色。
    ui.painter().rect_filled(body, CORNER_RADIUS, scene::segment(color));
}

/// 同一条进度轨道既支持可测量的下载，也支持无总量的等待。只有等待状态持续刷新。
pub fn progress(ui: &Ui, id: Id, area: Rect, ratio: Option<f32>, color: Color32) {
    if !ui.is_rect_visible(area) || area.width() <= 0. {
        return;
    }
    // 确定进度只向真实数值靠近，避免回弹时显示超出实际下载量的进度。
    let (left, span) = if let Some(f) = ratio {
        let level = interpolate(ui.ctx(), id, f.clamp(0., 1.), 0.18, Track::Progress);
        (0., level)
    } else {
        // 等待状态沿轨道往返。中途顺着速度伸展，换向时压缩并回弹，始终保持连续的圆角轮廓。
        let phase = state(ui.ctx(), |s| {
            // 未知总量时必须持续反馈任务仍在运行。由帧末统一调度，避免每条进度重复唤醒。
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
        ui.painter().rect_filled(body, CORNER_RADIUS, color);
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

/// 按下与松手共用同一个弹簧。只为正在交互的按钮保留记录，普通列表行无需分配。
#[derive(Clone, Copy)]
struct Pressure {
    spring: Spring,
    down: bool,
    start: f64,
    last: u64,
}

impl Pressure {
    // 按下时快速贴近表面，松手时允许轻微回弹。低帧率也能直接得到正确的深度和速度。
    fn sample(&self, now: f64) -> Spring {
        let t = (now - self.start).max(0.) as f32;
        let mut point = if self.down {
            self.spring.at(t, 58., 15.)
        } else {
            // 让第一次轻微回弹在约 100 毫秒处结束，之后只收敛残余位移。
            self.spring.at(t, 32., 31.)
        };
        if self.down {
            point.offset += 1.;
        }
        point
    }
}

/// 共用点击反馈。即使按下和松手都落在同一帧，或由键盘触发，也有完整的短按过程。
pub fn feedback(ui: &Ui, response: &Response) -> f32 {
    let down = response.is_pointer_button_down_on() && response.enabled();
    let clicked = response.clicked();
    state(ui.ctx(), |s| {
        if s.still {
            return 0.;
        }
        // 一次点击最少保留 42 毫秒的下压行程，仅延长画面，事件当帧照常执行。
        let id = response.id;
        if !down && !clicked && !s.pressures.contains_key(&id) {
            return 0.;
        }
        let press = s.pressures.entry(id).or_insert(Pressure {
            spring: Spring {
                offset: -1.,
                speed: 0.,
            },
            down: true,
            start: s.now,
            last: s.frame,
        });
        press.last = s.frame;
        let elapsed = s.now - press.start;
        // egui 可能在同一帧重新排版，已经处理过的松手不能再次触发一次按压。
        let next = down
            || if press.down {
                elapsed < 0.042
            } else {
                clicked && elapsed > 0.
            };
        if next != press.down {
            // 新的按压也可以在回弹途中开始，保留残余速度并限制冲量，防止快速连击使图标跳动。
            let mut sample = press.sample(s.now);
            if next {
                sample.offset -= 1.;
            }
            sample.speed = sample.speed.clamp(-8., 8.);
            press.spring = sample;
            press.down = next;
            press.start = s.now;
        }
        // 长按停在端点时不再请求帧，松手后重新启用动画。复位后回收对应记录。
        let duration = if press.down { 0.13 } else { 0.16 };
        if s.now - press.start >= duration {
            if press.down {
                return 1.;
            }
            s.pressures.remove(&id);
            return 0.;
        }
        s.moving = true;
        press.sample(s.now).offset.clamp(-0.14, 1.)
    })
}

/// 悬停提升输入框明度，获得焦点后再加深描边，边框向内扩展不影响编辑区域。
pub fn field(ui: &Ui, id: Id, area: Rect, focused: bool) -> f32 {
    let t = ease(ui.ctx(), id.with("field-focus"), focused);
    let heat = ease(
        ui.ctx(),
        id.with("field-hover"),
        ui.is_enabled() && ui.rect_contains_pointer(area),
    );
    ui.painter().rect(
        area,
        CORNER_RADIUS,
        // 风景上的输入框比普通玻璃更深，键盘焦点仍由独立描边表达。
        mix(BG, PANEL, 0.28 * heat.max(t)).gamma_multiply(if scene::active() { 0.72 } else { 1. }),
        Stroke::new(1.0_f32 + 0.5 * t, mix(OUTLINE, MINT, t.max(0.32 * heat))),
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
    fn progress_ignores_reduced_motion() {
        // 同一时钟下对比普通模式和任务中途切换偏好的画面，覆盖等待和已知总量两种进度。
        let run = |toggle: bool| {
            let ctx = Context::default();
            install(&ctx);
            let frame = |time, level| {
                let output = ctx.run(RawInput { time: Some(time), ..Default::default() }, |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        let track = rect(20., 30., 400., 4.);
                        progress(ui, Id::new("download"), track, Some(level), MINT);
                        progress(ui, Id::new("search"), track.translate(vec2(0., 20.)), None, MINT);
                    });
                });
                output.shapes.into_iter().filter_map(|item| match item.shape {
                    Shape::Rect(bar) if bar.fill == MINT => Some(bar.rect),
                    _ => None,
                }).collect::<Vec<_>>()
            };
            // 下载从四分之一推进到四分之三，插值期间切换开关不能让进度突然跳到终点。
            frame(0., 0.25);
            frame(0.1, 0.75);
            if toggle {
                theme::Look { still: true, ..Default::default() }.apply(&ctx, None);
            }
            let middle = frame(0.15, 0.75);
            assert_eq!(middle.len(), 2);
            assert!(middle[0].width() > 100. && middle[0].width() < 300.);
            let end = frame(0.35, 0.75);
            assert_eq!(end[0].width(), 300.);
            assert_ne!(middle[1], end[1]);
            (middle, end)
        };
        assert_eq!(run(false), run(true));
    }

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
                    // 开关状态立即生效，滑块的过渡由同一时钟驱动。
                    paint_switch(ui, response.id, track, on, true);
                    if response.clicked() {
                        assert!(on && state(ctx, |s| s.moving));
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
        let extended = sample(0.047);
        let squeezed = sample(0.17);
        let bounced = sample(0.286);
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
