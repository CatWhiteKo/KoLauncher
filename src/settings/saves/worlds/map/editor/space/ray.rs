//! 体素 DDA 按实际穿过的格子迭代。画面和点击都使用同一条射线，包括透明纹理的镂空部分。
use super::*;
use camera::{V, View};
use materials::Kind;
use scene::Scene;

#[derive(Clone, Copy, Debug)]
pub(super) struct Hit {
    pub pos: [i32; 3],
    pub normal: [i32; 3],
}

impl Hit {
    pub fn adjacent(self) -> [i32; 3] {
        std::array::from_fn(|i| self.pos[i] + self.normal[i])
    }
}

pub(super) struct Surface {
    pub local: [i32; 3],
    pub axis: usize,
    pub sign: i32,
    pub depth: f32,
    pub point: V,
    pub id: u16,
    pub pixel: Color32,
    pub side: usize,
}

impl Surface {
    pub fn hit(&self, scene: &Scene) -> Hit {
        let mut normal = [0; 3];
        normal[self.axis] = self.sign;
        Hit {
            pos: scene.point(self.local),
            normal,
        }
    }
}

pub(super) fn pick(scene: &Scene, view: &View, screen: Pos2) -> Option<Hit> {
    let (o, d) = view.ray(screen);
    let mut ray = Walk::new(scene, o, d)?;
    ray.surface(scene).map(|s| s.hit(scene))
}

pub(super) struct Walk {
    eye: V,
    dir: V,
    cell: [i32; 3],
    step: [i32; 3],
    edge: V,
    delta: V,
    depth: f32,
    last: f32,
    axis: usize,
    previous: u16,
}

impl Walk {
    /// 先与已加载窗口做射线和包围盒求交。正交相机及缩远后的透视相机都允许从窗口之外观察。
    #[inline]
    pub fn new(scene: &Scene, o: V, d: V) -> Option<Self> {
        if scene.upper == 0 {
            return None;
        }
        let mut first = 0.025_f32;
        let mut last = f32::INFINITY;
        let mut axis = 3;
        let mut step = [1; 3];
        let mut delta = [f32::INFINITY; 3];
        // 从实际最高表面开始走格子。天空和被截掉的层不再消耗射线步数。
        let limits = [scene.dims[0], scene.upper, scene.dims[2]];
        for i in 0..3 {
            let size = limits[i] as f32;
            if d[i].abs() < 1e-6 {
                if o[i] < 0. || o[i] >= size {
                    return None;
                }
                continue;
            }
            if d[i] < 0. {
                step[i] = -1;
            }
            let inv = d[i].recip();
            delta[i] = inv.abs();
            let a = -o[i] * inv;
            let b = (size - o[i]) * inv;
            let start = a.min(b);
            if start > first {
                first = start;
                axis = i;
            }
            last = last.min(a.max(b));
        }
        if first >= last {
            return None;
        }
        let mut edge = [f32::INFINITY; 3];
        let mut cell = [0; 3];
        for i in 0..3 {
            let here = o[i] + d[i] * first;
            cell[i] = (here.floor() as i32).clamp(0, limits[i] - 1);
            if delta[i].is_finite() {
                let boundary = cell[i] + i32::from(step[i] > 0);
                edge[i] = first + (boundary as f32 - here).abs() * delta[i];
            }
        }
        Some(Self {
            eye: o,
            dir: d,
            cell,
            step,
            edge,
            delta,
            depth: first,
            last,
            axis,
            previous: 0,
        })
    }

    #[inline(always)]
    fn next_axis(&self) -> usize {
        let xy = if self.edge[0] < self.edge[1] { 0 } else { 1 };
        if self.edge[xy] < self.edge[2] { xy } else { 2 }
    }

    /// 薄草和花使用两个交叉平面。计算两次真实交点，选择离相机最近且不是透明像素的点。
    fn plant(&self, scene: &Scene, id: u16, end: f32) -> Option<(f32, Color32)> {
        let x = self.eye[0] - self.cell[0] as f32;
        let z = self.eye[2] - self.cell[2] as f32;
        let mut nearest = None;
        for (num, den) in [
            (z - x, self.dir[0] - self.dir[2]),
            (1. - x - z, self.dir[0] + self.dir[2]),
        ] {
            if den.abs() < 1e-6 {
                continue;
            }
            let t = num / den;
            if t < self.depth || t > end || nearest.is_some_and(|(old, _)| t >= old) {
                continue;
            }
            let u = x + self.dir[0] * t;
            let v = 1. - (self.eye[1] + self.dir[1] * t - self.cell[1] as f32);
            let c = scene.skins[id as usize].tex.side[texel(u, v)];
            if c.a() > 0 {
                nearest = Some((t, c));
            }
        }
        nearest
    }

    /// 找到下一层可见表面后保留遍历进度，水与玻璃可继续向后取样，不重复穿过前面的空格。
    #[inline]
    pub fn surface(&mut self, scene: &Scene) -> Option<Surface> {
        while self.depth < self.last {
            let local = self.cell;
            let index = scene.local_index(local)?;
            let id = scene.voxels[index];
            let kind = scene.kinds[id as usize];
            let next = self.next_axis();
            let mut result = None;
            let axis = self.axis;
            if id != 0
                && axis < 3
                && kind != Kind::Air
                && !(id == self.previous && matches!(kind, Kind::Glass | Kind::Water))
            {
                let sign = -self.step[axis];
                if kind == Kind::Plant {
                    if let Some((depth, pixel)) = self.plant(scene, id, self.edge[next]) {
                        result = Some(Surface {
                            local,
                            axis,
                            sign,
                            depth,
                            point: camera::add(self.eye, self.dir, depth),
                            id,
                            pixel,
                            side: 1,
                        });
                    }
                } else {
                    let point = camera::add(self.eye, self.dir, self.depth);
                    let [x, y, z] = std::array::from_fn(|i| point[i] - local[i] as f32);
                    // 顶、底和四个侧面按各自切线方向取样，木纹和砖缝保持竖直。
                    let (u, v, side) = match axis {
                        0 => (if sign < 0 { z } else { 1. - z }, 1. - y, 1),
                        1 => (x, z, if sign > 0 { 0 } else { 2 }),
                        _ => (if sign > 0 { x } else { 1. - x }, 1. - y, 1),
                    };
                    let tex = &scene.skins[id as usize].tex;
                    let face = match side {
                        0 => &tex.top,
                        1 => &tex.side,
                        _ => &tex.bottom,
                    };
                    let pixel = face[texel(u, v)];
                    if pixel.a() > 0 {
                        result = Some(Surface {
                            local,
                            axis,
                            sign,
                            depth: self.depth,
                            point,
                            id,
                            pixel,
                            side,
                        });
                    }
                }
            }
            self.previous = id;
            self.depth = self.edge[next];
            self.axis = next;
            // 射线恰好穿过棱角时让所有重合轴一起前进，跳过接触长度为零的格子。
            // 仅比较几个浮点最小刻度。保留 next_axis 给出的固定法线，避免沿边移动时来回抖动。
            let equal = self.depth + 2. * f32::EPSILON * self.depth;
            for i in 0..3 {
                if self.edge[i] <= equal {
                    self.edge[i] += self.delta[i];
                    self.cell[i] += self.step[i];
                }
            }
            if result.is_some() {
                return result;
            }
        }
        None
    }
}

#[inline(always)]
fn texel(u: f32, v: f32) -> usize {
    let x = ((u * 16.) as usize).min(15);
    let y = ((v * 16.) as usize).min(15);
    y * 16 + x
}
