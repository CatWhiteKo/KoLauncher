//! 对 egui 已经细分好的三角形做逐行绘制。边缘抗锯齿来自网格携带的透明度，
//! 所有三角形都用包含左上边、排除右下边的规则，避免半透明对角线被重复混合。
use super::{Pixels, Texture, damage::Region};
use egui::{Color32, Mesh, Rect, Vec2, epaint::Vertex};

pub(super) fn bgra(c: Color32) -> u32 {
    let [r, g, b, a] = c.to_array();
    u32::from_le_bytes([b, g, r, a])
}

// 将四个 8 位通道拉开到四个 16 位槽，双线性插值可以一次处理四个独立通道。
const MASK: u64 = 0x00ff_00ff_00ff_00ff;
const ROUND: u64 = 0x0080_0080_0080_0080;
#[inline(always)]
fn expand(c: u32) -> u64 {
    let x = c as u64;
    (x | x << 24) & MASK
}
#[inline(always)]
fn pack(c: u64) -> u32 {
    ((c & 0x00ff00ff) | ((c >> 24) & 0xff00ff00)) as u32
}
#[inline(always)]
fn mix(a: u64, b: u64, t: u64) -> u64 {
    ((a * (256 - t) + b * t + ROUND) >> 8) & MASK
}

#[inline(always)]
fn blend(dst: &mut u32, src: u32) {
    // premultiplied sRGBA 的源覆盖混合。完全不透明的面直接写入，无需读取底色。
    let alpha = src >> 24;
    if alpha == 255 {
        *dst = src;
    } else if src != 0 {
        let weight = (255 - alpha) as u64;
        let base = expand(*dst) * weight + ROUND;
        // 四通道同时除以 255 并取最近整数。加色顶点允许 RGB 大于自身 alpha，需分别饱和。
        let out = expand(src) + (((base + ((base >> 8) & MASK)) >> 8) & MASK);
        let overflow = (out >> 8) & 0x0001_0001_0001_0001;
        *dst = pack(out | (overflow * 255));
    }
}

#[inline(always)]
fn tint(sample: u32, color: u32) -> u32 {
    if color == u32::MAX {
        return sample;
    }
    // 对四个颜色通道分别乘以顶点颜色。字形、图标和带透明度的照片共用这一乘法。
    let a = sample.to_le_bytes();
    let b = color.to_le_bytes();
    u32::from_le_bytes(std::array::from_fn(|i| {
        ((a[i] as u16 * b[i] as u16 + 127) / 255) as u8
    }))
}

/// 将像素读取方式绑定在单个网格上，采样循环中不必反复判断纹理格式。
struct Sampler<F> {
    size: [usize; 2],
    linear: bool,
    read: F,
}

impl<F: Fn(usize) -> u32> Sampler<F> {
    #[inline(always)]
    fn texel(&self, at: Vec2) -> u32 {
        let [w, h] = self.size;
        let read = &self.read;
        if !self.linear {
            let x = ((at.x + 0.5) as usize).min(w - 1);
            let y = ((at.y + 0.5) as usize).min(h - 1);
            return read(y * w + x);
        }
        // egui 以纹素中心为采样点。坐标在边界以外时延用最外一列或一行。
        let x = at.x.clamp(0., (w - 1) as f32);
        let y = at.y.clamp(0., (h - 1) as f32);
        let (ix, iy) = (x as usize, y as usize);
        let (fx, fy) = (
            ((x - ix as f32) * 256. + 0.5) as u64,
            ((y - iy as f32) * 256. + 0.5) as u64,
        );
        let p = iy * w + ix;
        let first = read(p);
        if fx == 0 && fy == 0 {
            return first;
        }
        let dx = usize::from(ix + 1 < w);
        let q = if iy + 1 < h { p + w } else { p };
        let top = mix(expand(first), expand(read(p + dx)), fx);
        let bottom = mix(expand(read(q)), expand(read(q + dx)), fx);
        pack(mix(top, bottom, fy))
    }
}

/// 使用二维仿射平面插值颜色和纹理。导数只按三角形计算一次，跨扫描线直接增量取值。
struct Plane<const N: usize> {
    origin: [f32; N],
    dx: [f32; N],
    dy: [f32; N],
}

impl<const N: usize> Plane<N> {
    fn new(a: [f32; N], b: [f32; N], c: [f32; N], u: Vec2, v: Vec2, inv: f32) -> Self {
        Self {
            origin: a,
            dx: std::array::from_fn(|i| ((b[i] - a[i]) * v.y - (c[i] - a[i]) * u.y) * inv),
            dy: std::array::from_fn(|i| ((c[i] - a[i]) * u.x - (b[i] - a[i]) * v.x) * inv),
        }
    }
    #[inline(always)]
    fn at(&self, x: f32, y: f32) -> [f32; N] {
        std::array::from_fn(|i| self.origin[i] + self.dx[i] * x + self.dy[i] * y)
    }
}

/// 固定为物理像素的剪裁区，区间右端和下端均不包含在内。
struct Clip {
    left: usize,
    right: usize,
    top: usize,
    bottom: usize,
}
pub(super) fn draw(
    frame: &mut [u32],
    width: usize,
    band: Region,
    clip: Rect,
    scale: f32,
    texture: &Texture,
    mesh: &Mesh,
) {
    // 按相同的屏幕坐标计算共享边，直到写入缓冲时再减去局部区域偏移，防止分块处出现接缝。
    let pixel = |p: f32| (p * scale).round() as usize;
    let clip = Clip {
        left: pixel(clip.left()).max(band.x),
        right: pixel(clip.right()).min(band.x + band.width),
        top: pixel(clip.top()).max(band.y),
        bottom: pixel(clip.bottom()).min(band.y + band.height),
    };
    let size = texture.size;
    if clip.left >= clip.right || clip.top >= clip.bottom || size.contains(&0) {
        return;
    }
    let linear = texture.linear;
    match &texture.pixels {
        Pixels::Color(image) => {
            let sampler = Sampler {
                size,
                linear,
                read: |i: usize| bgra(image.pixels[i]),
            };
            draw_mesh(frame, width, band, clip, scale, sampler, mesh);
        }
        Pixels::Opaque(bgr) => {
            // 在进入网格循环前选择采样器。内层只需补上恒为 255 的 Alpha，不改变双线性插值。
            let sampler = Sampler {
                size,
                linear,
                read: |i: usize| {
                    let [b, g, r] = bgr[i];
                    u32::from_le_bytes([b, g, r, 255])
                },
            };
            draw_mesh(frame, width, band, clip, scale, sampler, mesh);
        }
        Pixels::Mask(mask) => {
            // 覆盖度无损复制到四个通道，线性插值、顶点着色与原有预乘颜色路径完全一致。
            let sampler = Sampler {
                size,
                linear,
                read: |i: usize| u32::from_le_bytes([mask[i]; 4]),
            };
            draw_mesh(frame, width, band, clip, scale, sampler, mesh);
        }
    }
}

fn draw_mesh(
    frame: &mut [u32],
    width: usize,
    band: Region,
    clip: Clip,
    scale: f32,
    texture: Sampler<impl Fn(usize) -> u32>,
    mesh: &Mesh,
) {
    // 通过同一套顶点排序处理两种绕序。共享边始终从上向下求交，浮点舍入结果保持一致。
    for idx in mesh.indices.chunks_exact(3) {
        let mut a = mesh.vertices[idx[0] as usize];
        let mut b = mesh.vertices[idx[1] as usize];
        let mut c = mesh.vertices[idx[2] as usize];
        if a.pos.y > b.pos.y {
            std::mem::swap(&mut a, &mut b);
        }
        if b.pos.y > c.pos.y {
            std::mem::swap(&mut b, &mut c);
        }
        if a.pos.y > b.pos.y {
            std::mem::swap(&mut a, &mut b);
        }
        let [p, q, r] = [a, b, c].map(|v| v.pos.to_vec2() * scale);
        let top = ((p.y - 0.5).ceil() as usize).max(clip.top);
        let bottom = ((r.y - 0.5).ceil() as usize).min(clip.bottom);
        if bottom <= top {
            continue;
        }
        let u = q - p;
        let v = r - p;
        let det = u.x * v.y - u.y * v.x;
        if det.abs() < 1e-7 {
            continue;
        }
        let flat = a.color == b.color && b.color == c.color;
        let white = [a, b, c].iter().all(|v| v.uv == egui::epaint::WHITE_UV)
            && mesh.texture_id == egui::TextureId::Managed(0);
        let color = bgra(a.color);
        if flat && color == 0 {
            continue;
        }
        let col = |vertex: Vertex| bgra(vertex.color).to_le_bytes().map(f32::from);
        let uv = |vertex: Vertex| {
            [
                vertex.uv.x * texture.size[0] as f32 - 0.5,
                vertex.uv.y * texture.size[1] as f32 - 0.5,
            ]
        };
        let inv = det.recip();
        let colors = Plane::new(col(a), col(b), col(c), u, v, inv);
        let coords = Plane::new(uv(a), uv(b), uv(c), u, v, inv);
        for y in top..bottom {
            let center = y as f32 + 0.5;
            let cross = |a: Vec2, b: Vec2| {
                let x = a.x + (center - a.y) * (b.x - a.x) / (b.y - a.y);
                (x - 0.5).ceil() as usize
            };
            let i = cross(p, r);
            let j = if center < q.y {
                cross(p, q)
            } else {
                cross(q, r)
            };
            let start = i.min(j).max(clip.left);
            let end = i.max(j).min(clip.right);
            if start >= end {
                continue;
            }
            let offset = (y - band.y) * width + (start - band.x);
            let row = &mut frame[offset..offset + end - start];
            let x = start as f32 + 0.5 - p.x;
            let dy = center - p.y;
            if white && flat {
                // 大块画布、面板与列表底色占绝大部分像素，让标准库进行连续填充。
                if color >> 24 == 255 {
                    row.fill(color);
                } else {
                    for dst in row {
                        blend(dst, color);
                    }
                }
            } else if white {
                let sample = |i: usize| {
                    u32::from_le_bytes(colors.at(x + i as f32, dy).map(|ch| (ch + 0.5) as u8))
                };
                if colors.dx == [0.; 4] {
                    let value = sample(0);
                    for dst in row {
                        blend(dst, value);
                    }
                } else {
                    for (i, dst) in row.iter_mut().enumerate() {
                        blend(dst, sample(i));
                    }
                }
            } else {
                let base = Vec2::from(coords.at(x, dy));
                let step = Vec2::from(coords.dx);
                // 字体图集和图标的顶点颜色通常固定，水平扫描时只需前进纹理坐标。
                for (i, dst) in row.iter_mut().enumerate() {
                    let t = texture.texel(base + step * i as f32);
                    let shade = if flat {
                        color
                    } else {
                        u32::from_le_bytes(colors.at(x + i as f32, dy).map(|ch| (ch + 0.5) as u8))
                    };
                    blend(dst, tint(t, shade));
                }
            }
        }
    }
}
