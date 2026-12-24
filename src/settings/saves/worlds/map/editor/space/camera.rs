//! 相机、选框与光标拾取共用同一套透视和正交投影。世界坐标用 f64，相对当前加载窗口的小坐标才转换成 f32。
use super::*;

pub(super) type V = [f32; 3];

#[inline(always)]
pub(super) fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline(always)]
pub(super) fn add(a: V, b: V, t: f32) -> V {
    [a[0] + t * b[0], a[1] + t * b[1], a[2] + t * b[2]]
}

#[inline(always)]
pub(super) fn unit(v: V) -> V {
    let scale = dot(v, v).sqrt().max(1e-6).recip();
    v.map(|n| n * scale)
}

/// 与场景坐标保持一致，Y 向上，俯视图北方为 -Z。相机环绕一个明确的三维焦点，缩放不会穿越该焦点。
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Camera3 {
    pub center: [f64; 3],
    pub distance: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub ortho: bool,
}

impl Camera3 {
    pub fn home(focus: [i32; 3]) -> Self {
        Self {
            center: focus.map(|v| f64::from(v) + 0.5),
            distance: 21.,
            yaw: -0.58,
            pitch: -0.52,
            ortho: false,
        }
    }

    pub fn orbit(&mut self, delta: Vec2) {
        self.yaw = (self.yaw + delta.x * 0.008).rem_euclid(std::f32::consts::TAU);
        // 上下限包含精确的顶、底视图。右方向仅由 yaw 决定，因此垂直观看也不会产生奇点。
        self.pitch = (self.pitch - delta.y * 0.008)
            .clamp(-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2);
    }

    pub fn focus(&mut self, bounds: Selection, area: Rect) {
        self.center = std::array::from_fn(|i| {
            (f64::from(bounds.min[i]) + f64::from(bounds.max[i]) + 1.) * 0.5
        });
        let edges = bounds.size().map(|n| n as f32);
        let extent = dot(edges, edges).sqrt();
        self.distance = (extent * 1.28 * (area.height() / area.width()).max(1.)).clamp(4.8, 108.);
    }

    // 拖动一像素时移动的世界距离由焦点深度决定，远近视角下抓取注视平面的手感保持一致。
    pub fn pan(&mut self, delta: Vec2, area: Rect) {
        let view = self.view(area, [0; 3]);
        let factor = self.distance / view.focal;
        for i in 0..3 {
            self.center[i] += f64::from((-delta.x * view.right[i] + delta.y * view.up[i]) * factor);
        }
        self.constrain();
    }

    pub fn zoom(&mut self, factor: f32, anchor: Pos2, area: Rect) {
        let old = self.distance;
        self.distance = (old * factor).clamp(1.2, 108.);
        // 滚轮缩放时固定光标下的焦平面点，正交视图也使用相同的锚点。
        self.pan((anchor - area.center()) * (1. - old / self.distance), area);
    }

    fn constrain(&mut self) {
        for axis in [0, 2] {
            self.center[axis] = self.center[axis].clamp(-29_999_999.999, 29_999_999.999);
        }
        self.center[1] = self.center[1].clamp(-2047.999, 2047.999);
    }

    pub fn block(&self) -> [i32; 3] {
        self.center.map(|v| v.floor() as i32)
    }

    pub fn view(&self, area: Rect, min: [i32; 3]) -> View {
        let (s, c) = self.yaw.sin_cos();
        let (v, h) = self.pitch.sin_cos();
        let ahead = [s * h, v, -c * h];
        let focal = 0.5 * area.height() / 32_f32.to_radians().tan();
        let relative: V = std::array::from_fn(|i| (self.center[i] - f64::from(min[i])) as f32);
        View {
            // 正交缩放只改变平行光束的间距。从窗口包围球外出发，放大时不会越过屋顶而点到室内。
            origin: add(
                relative,
                ahead,
                if self.ortho { -256. } else { -self.distance },
            ),
            ahead,
            right: [c, 0., s],
            up: [-s * v, h, c * v],
            area,
            focal,
            min,
            parallel: self.ortho.then_some(self.distance),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct View {
    pub origin: V,
    pub ahead: V,
    pub right: V,
    pub up: V,
    pub area: Rect,
    pub focal: f32,
    pub min: [i32; 3],
    pub parallel: Option<f32>,
}

impl View {
    #[inline(always)]
    pub fn ray(&self, screen: Pos2) -> (V, V) {
        let offset = (screen - self.area.center()) / self.focal;
        let lateral = add(self.right.map(|v| v * offset.x), self.up, -offset.y);
        if let Some(distance) = self.parallel {
            (add(self.origin, lateral, distance), self.ahead)
        } else {
            (self.origin, unit(add(self.ahead, lateral, 1.)))
        }
    }

    /// 投影前先变到相机空间，后续近面裁切也在这里进行，线段穿过眼睛时不会覆盖整个画面。
    fn relative(&self, point: [f64; 3]) -> V {
        let delta =
            std::array::from_fn(|i| (point[i] - f64::from(self.min[i])) as f32 - self.origin[i]);
        [
            dot(delta, self.right),
            dot(delta, self.up),
            dot(delta, self.ahead),
        ]
    }

    fn screen(&self, point: V) -> Pos2 {
        self.area.center()
            + vec2(point[0], -point[1]) * (self.focal / self.parallel.unwrap_or(point[2]))
    }

    pub fn project(&self, point: [f64; 3]) -> Option<Pos2> {
        let p = self.relative(point);
        (p[2] >= 0.035).then(|| self.screen(p))
    }

    pub fn segment(&self, a: [f64; 3], b: [f64; 3]) -> Option<[Pos2; 2]> {
        let mut p = self.relative(a);
        let mut q = self.relative(b);
        if p[2] > q[2] {
            std::mem::swap(&mut p, &mut q);
        }
        let near = 0.035;
        if q[2] <= near {
            return None;
        }
        if p[2] < near {
            let t = (near - p[2]) / (q[2] - p[2]);
            p = [p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t, near];
        }
        // 用参数区间直接裁到视口边缘。远处框选即使横跨世界边界也只产生有限长的网格。
        let a = self.screen(p);
        let delta = self.screen(q) - a;
        let mut start = 0_f32;
        let mut end = 1_f32;
        for (v, d, lo, hi) in [
            (a.x, delta.x, self.area.left(), self.area.right()),
            (a.y, delta.y, self.area.top(), self.area.bottom()),
        ] {
            if d.abs() < 0.0001 {
                if v < lo || v > hi {
                    return None;
                }
            } else {
                let l = (lo - v) / d;
                let r = (hi - v) / d;
                start = start.max(l.min(r));
                end = end.min(l.max(r));
            }
        }
        (start < end).then_some([a + delta * start, a + delta * end])
    }
}
