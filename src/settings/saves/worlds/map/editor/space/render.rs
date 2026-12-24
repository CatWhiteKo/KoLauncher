//! CPU 透视与正交渲染。仅相机、方块或画布尺寸改变时更新纹理，停下后再按设备像素清晰绘制。
use super::*;
use camera::{Camera3, V, View, dot};
use materials::Kind;
use ray::{Surface, Walk};
use rayon::prelude::*;
use scene::Scene;

#[inline(always)]
fn blend(a: V, b: V, t: f32) -> V {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

const HAZE: V = [201., 222., 236.];

/// 背景只提供方位和距离感。地形窗口边缘混入同色雾，不把未生成格子伪装成存档中的地面。
fn sky(d: V) -> V {
    if d[1] < 0. {
        return blend(HAZE, [118., 148., 176.], (-d[1] * 2.).min(1.));
    }
    let grad = (d[1] * 1.36).clamp(0., 1.).sqrt();
    let base = blend(HAZE, [88., 154., 219.], grad);
    let sun = dot(d, [-0.614, 0.694, -0.377]).max(0.);
    let s2 = sun * sun;
    let s8 = (s2 * s2) * (s2 * s2);
    let s16 = s8 * s8;
    blend(
        base,
        [255., 244., 218.],
        (s16 * 0.58 + (s16 - 0.978).max(0.) * 44.).min(1.),
    )
}

#[inline(always)]
fn solid(scene: &Scene, p: [i32; 3]) -> bool {
    if p[1] >= scene.upper {
        return false;
    }
    let Some(i) = scene.local_index(p) else {
        return false;
    };
    matches!(
        scene.kinds[scene.voxels[i] as usize],
        Kind::Solid | Kind::Glow
    )
}

/// 只检测片元所在的角，按距边界的距离衰减遮蔽。两个邻接面相交时避免把拐角加深两遍。
#[inline]
fn ambient(scene: &Scene, s: &Surface, base: [i32; 3]) -> f32 {
    let a = (s.axis + 1) % 3;
    let b = (s.axis + 2) % 3;
    let u = s.point[a] - s.local[a] as f32 - 0.5;
    let v = s.point[b] - s.local[b] as f32 - 0.5;
    let mut left = base;
    let mut right = base;
    left[a] += if u > 0. { 1 } else { -1 };
    right[b] += if v > 0. { 1 } else { -1 };
    let u = (u.abs() * 2.).min(1.);
    let v = (v.abs() * 2.).min(1.);
    let l = solid(scene, left);
    let r = solid(scene, right);
    let mut dark = if l { u * u * 0.155 } else { 0. };
    if r {
        dark += v * v * 0.155;
    }
    if !l && !r && u * v > 0.04 {
        left[b] = right[b];
        if solid(scene, left) {
            dark += u * v * 0.15;
        }
    }
    1. - dark
}

#[inline]
fn shade(
    scene: &Scene,
    s: &Surface,
    pixel_angle: f32,
    parallel: Option<f32>,
    quality: bool,
) -> (V, f32) {
    let kind = scene.kinds[s.id as usize];
    let mut next = s.local;
    next[s.axis] += s.sign;
    let [w, _, d] = scene.dims;
    let x = next[0].clamp(0, w - 1);
    let z = next[2].clamp(0, d - 1);
    let col = (z * w + x) as usize;
    let sample_y = next[1] as f32;
    let covered = (scene.roof[col] as f32 + 1. - sample_y).max(0.);
    let shade = (scene.sunlight[col] + 0.58 - sample_y).clamp(0., 1.);
    let indirect = 0.58 + 0.42 / (1. + covered * 0.25);
    let mut light = match (s.axis, s.sign) {
        (1, 1) => 1.085,
        (1, _) => 0.60,
        (0, -1) => 0.94,
        (0, _) => 0.745,
        (2, -1) => 0.91,
        _ => 0.865,
    };
    if matches!(kind, Kind::Plant | Kind::Water) {
        light = 1.01;
    }
    light *= indirect * (1. - 0.18 * shade);
    // 平行投影下，画面同尺寸的方块必须使用同一级纹理过滤，与射线的出发位置无关。
    let scale = parallel.unwrap_or(s.depth);
    if quality && scale < 42. && matches!(kind, Kind::Solid | Kind::Leaves) {
        light *= ambient(scene, s, next);
    }
    if kind == Kind::Glow {
        light = 1.16;
    }
    let mut color = s.pixel;
    let footprint = (scale * pixel_angle * 16. - 0.55).clamp(0., 1.);
    if footprint > 0. && !matches!(kind, Kind::Plant | Kind::Glass) {
        let avg = scene.skins[s.id as usize].averages[s.side];
        color = color.lerp_to_gamma(avg, footprint * 0.84);
    }
    // egui 的 Color32 已预乘透明度。线性累加时仍按预乘表示，玻璃不会出现黑边。
    let alpha = color.a() as f32 / 255.;
    let mut rgb = [
        color.r() as f32 * light,
        color.g() as f32 * light,
        color.b() as f32 * light,
    ];
    if kind != Kind::Glow {
        let bounced = (1. - indirect + 0.24 * shade) * alpha;
        rgb[1] += 4. * bounced;
        rgb[2] += 13. * bounced;
    }
    let edge = s.point[0]
        .min(w as f32 - s.point[0])
        .min(s.point[2])
        .min(d as f32 - s.point[2]);
    let distance = if parallel.is_some() {
        0.
    } else {
        ((s.depth - 18.) / 88.).clamp(0., 1.)
    };
    let haze = (distance * distance * 0.73 + ((7. - edge) * 0.11).clamp(0., 0.8)).min(0.94);
    (blend(rgb, HAZE.map(|v| v * alpha), haze), alpha)
}

#[inline]
fn trace(scene: &Scene, o: V, d: V, detail: f32, parallel: Option<f32>, quality: bool) -> Color32 {
    let mut rgb = [0.; 3];
    let mut trans = 1_f32;
    if let Some(mut ray) = Walk::new(scene, o, d) {
        for _ in 0..6 {
            let Some(hit) = ray.surface(scene) else {
                break;
            };
            let (color, alpha) = shade(scene, &hit, detail, parallel, quality);
            rgb = camera::add(rgb, color, trans);
            trans *= 1. - alpha;
            if trans < 0.025 {
                break;
            }
        }
    }
    if trans > 0.001 {
        rgb = camera::add(rgb, sky(d), trans);
    }
    Color32::from_rgb(rgb[0] as u8, rgb[1] as u8, rgb[2] as u8)
}

/// 逐行并行，每个任务拥有独立的写入区。渲染分辨率可变，但射线始终由逻辑视口计算。
pub(super) fn frame(scene: &Scene, view: View, [w, h]: [usize; 2], quality: bool) -> ColorImage {
    let mut image = ColorImage::filled([w, h], Color32::BLACK);
    let dx = view.area.width() / w as f32;
    let dy = view.area.height() / h as f32;
    let detail = dx / view.focal;
    image
        .pixels
        .par_chunks_mut(w)
        .enumerate()
        .for_each(|(y, row)| {
            let py = view.area.top() + (y as f32 + 0.5) * dy;
            for (x, pixel) in row.iter_mut().enumerate() {
                let px = view.area.left() + (x as f32 + 0.5) * dx;
                let (origin, dir) = view.ray(pos2(px, py));
                *pixel = trace(scene, origin, dir, detail, view.parallel, quality);
            }
        });
    image
}

#[derive(Default)]
pub(super) struct Render {
    image: Option<TextureHandle>,
    last: Option<(Camera3, u64, Vec2, f32)>,
    // 若系统渲染耗时偏高，下次旋转时减少采样数；停稳后仍绘制清晰帧。
    budget: f32,
    settle: Option<Instant>,
}

impl Render {
    pub fn reset(&mut self) {
        self.last = None;
    }

    pub fn draw(&mut self, ui: &Ui, area: Rect, camera: Camera3, scene: &Scene) {
        let scale = ui.ctx().pixels_per_point();
        let key = (camera, scene.generation, area.size(), scale);
        let changed = self.last != Some(key);
        let now = Instant::now();
        if changed {
            self.last = Some(key);
            self.settle = Some(now + Duration::from_millis(105));
        }
        let settled = self.settle.is_some_and(|until| now >= until);
        if changed || settled {
            let native = area.size() * scale;
            let budget = if settled {
                1_360_000.
            } else if self.budget > 0. {
                self.budget
            } else {
                165_000.
            };
            let ratio = (budget / (native.x * native.y)).sqrt().min(1.);
            let pixels = (native * ratio).round();
            let size = [(pixels.x as usize).max(1), (pixels.y as usize).max(1)];
            let data = frame(scene, camera.view(area, scene.base.min), size, settled);
            let elapsed = now.elapsed().as_secs_f32();
            if !settled {
                let target = (0.014 / elapsed.max(0.001)).clamp(0.55, 1.35)
                    * size[0] as f32
                    * size[1] as f32;
                self.budget = (budget * 0.3 + target * 0.7).clamp(62_000., 275_000.);
            } else {
                self.settle = None;
            }
            let options = TextureOptions::LINEAR;
            if let Some(image) = &mut self.image {
                image.set(data, options);
            } else {
                self.image = Some(ui.ctx().load_texture("三维世界画布", data, options));
            }
        }
        if let Some(until) = self.settle {
            ui.ctx()
                .request_repaint_after(until.saturating_duration_since(Instant::now()));
        }
        if let Some(image) = &self.image {
            ui.painter_at(area)
                .image(image.id(), area, rect(0., 0., 1., 1.), Color32::WHITE);
        }
    }
}
