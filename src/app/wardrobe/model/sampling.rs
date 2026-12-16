//! 角色局部的旋转网格超采样。每个子像素单独判断面覆盖、皮肤纹素和透明外层，
//! 最后才平均预乘颜色。这样头顶轮廓和眼睛、衣领的斜边都能平滑，同时保留像素画的硬边。
use egui::{Color32, ColorImage, Mesh, Pos2, Vec2, epaint::Vertex, vec2};
use rayon::{ThreadPool, prelude::*};

// 每行、每列只取一次样本。固定的错位图案在转身、走动时保持稳定，避免逐帧随机抖动。
const FINE: [usize; 16] = [9, 3, 13, 6, 0, 11, 4, 15, 8, 2, 12, 5, 10, 1, 14, 7];
const LARGE: [usize; 8] = [7, 2, 4, 0, 6, 3, 1, 5];
const ROWS: usize = 12;

struct Triangle {
    // 顶点按物理 Y 排序，三角形的共享边始终按同一方向求交。
    a: Vec2,
    b: Vec2,
    c: Vec2,
    // 正交投影下纹理随屏幕位置线性变化，预先求出沿两个坐标轴的导数。
    uv: Vec2,
    dx: Vec2,
    dy: Vec2,
    light: Color32,
}

impl Triangle {
    fn prepare(mut corners: [Vertex; 3], origin: Pos2, scale: f32, atlas: Vec2) -> Option<Self> {
        corners.sort_unstable_by(|a, b| a.pos.y.total_cmp(&b.pos.y));
        let [a, b, c] = corners.map(|v| (v.pos - origin) * scale);
        let [uv, u1, u2] = corners.map(|v| v.uv.to_vec2() * atlas);
        let ab = b - a;
        let ac = c - a;
        let det = ab.x * ac.y - ab.y * ac.x;
        // 几乎侧对镜头的面可能被切成退化三角形，不让无效导数参与采样。
        if det.abs() < 1.0e-6 {
            return None;
        }
        Some(Self {
            a,
            b,
            c,
            uv,
            dx: ((u1 - uv) * ac.y - (u2 - uv) * ab.y) / det,
            dy: ((u2 - uv) * ab.x - (u1 - uv) * ac.x) / det,
            light: corners[0].color,
        })
    }

    fn paint<const N: usize>(
        &self,
        rows: &mut [Color32],
        y0: usize,
        width: usize,
        atlas: &ColorImage,
        pattern: &[usize; N],
    ) {
        // 每个微小条带独立分配 N 组采样。只遍历当前三角形实际覆盖的扫描线。
        let top = (self.a.y as usize).max(y0);
        let end = (self.c.y.ceil() as usize).min(y0 + rows.len() / (width * N));
        for y in top..end {
            for (i, &j) in pattern.iter().enumerate() {
                let py = y as f32 + (i as f32 + 0.5) / N as f32;
                if py < self.a.y || py >= self.c.y {
                    continue;
                }
                let px = (j as f32 + 0.5) / N as f32;
                let cross = |a: Vec2, b: Vec2| {
                    let x = a.x + (py - a.y) * (b.x - a.x) / (b.y - a.y);
                    ((x - px).ceil() as usize).min(width)
                };
                // 左闭右开，透明帽子和袖口的公共对角线只会混合一次。
                let x1 = cross(self.a, self.c);
                let x2 = if py < self.b.y {
                    cross(self.a, self.b)
                } else {
                    cross(self.b, self.c)
                };
                let (left, right) = (x1.min(x2), x1.max(x2));
                if left >= right {
                    continue;
                }
                let start = ((y - y0) * N + i) * width;
                let line = &mut rows[start + left..start + right];
                let uv =
                    self.uv + self.dy * (py - self.a.y) + self.dx * (left as f32 + px - self.a.x);
                self.span(line, atlas, uv);
            }
        }
    }

    #[inline]
    fn span(&self, row: &mut [Color32], atlas: &ColorImage, uv: Vec2) {
        let [width, height] = atlas.size;
        let mut last = usize::MAX;
        let mut color = Color32::TRANSPARENT;
        for (x, dst) in row.iter_mut().enumerate() {
            let at = uv + self.dx * (x as f32);
            let index = (at.y as usize).min(height - 1) * width + (at.x as usize).min(width - 1);
            // 大多数相邻样本仍处于相同的皮肤像素中。只有跨越边界时才重新计算该面的光照。
            if index != last {
                last = index;
                color = atlas.pixels[index] * self.light;
            }
            match color.a() {
                0 => {}
                255 => *dst = color,
                _ => *dst = dst.blend(color),
            }
        }
    }
}

/// 颜色已经按透明度预乘，四个十六位累加槽各自容纳最多 16 个样本，不会向相邻通道进位。
#[inline]
fn resolve<const N: usize>(samples: &[Color32], row: &mut [Color32]) {
    let width = row.len();
    for (x, pixel) in row.iter_mut().enumerate() {
        let mut sum = (N / 2) as u64 * 0x0001_0001_0001_0001;
        for i in 0..N {
            let channels = u32::from_le_bytes(samples[x + i * width].to_array()) as u64;
            sum += (channels | channels << 24) & 0x00ff_00ff_00ff_00ff;
        }
        let avg = sum >> N.trailing_zeros();
        *pixel = Color32::from_rgba_premultiplied(
            avg as u8,
            (avg >> 32) as u8,
            (avg >> 16) as u8,
            (avg >> 48) as u8,
        );
    }
}

/// 将图像横向分成小条带，线程只持有自己条带的采样缓冲，不为放大的整个窗口构造多张大图。
fn rasterize<const N: usize>(
    output: &mut ColorImage,
    atlas: &ColorImage,
    triangles: &[Triangle],
    pattern: &[usize; N],
    pool: Option<&ThreadPool>,
) {
    let width = output.width();
    let block = width * ROWS;
    let draw = |scratch: &mut Vec<Color32>, (band, pixels): (usize, &mut [Color32])| {
        // 每个像素都从全透明开始。按原来的远近顺序绘制，半透明外层才会叠在正确的皮肤上。
        scratch.clear();
        scratch.resize(pixels.len() * N, Color32::TRANSPARENT);
        for tri in triangles {
            tri.paint(scratch, band * ROWS, width, atlas, pattern);
        }
        // 当前条带完成后立即合成，下一条带可复用内存。
        for (samples, row) in scratch
            .chunks_exact(width * N)
            .zip(pixels.chunks_exact_mut(width))
        {
            resolve::<N>(samples, row);
        }
    };
    if let Some(pool) = pool {
        pool.install(|| {
            output
                .pixels
                .par_chunks_mut(block)
                .enumerate()
                .for_each_init(Vec::new, draw)
        });
    } else {
        // 收藏格只有几十像素宽，单线程直接生成，避免小图任务的调度开销。
        let mut scratch = Vec::new();
        for band in output.pixels.chunks_mut(block).enumerate() {
            draw(&mut scratch, band);
        }
    }
}

/// 只处理裁剪后仍在舞台内的角色区域。视口和缩略图共用同一套纹理覆盖规则。
pub(super) fn render(
    mesh: &Mesh,
    atlas: &ColorImage,
    origin: Pos2,
    scale: f32,
    size: [usize; 2],
    large: bool,
    pool: Option<&ThreadPool>,
) -> ColorImage {
    // 进入光栅化之前只转换一次单位，随后直接按屏幕物理像素与皮肤的原始纹素坐标求交。
    let extent = vec2(atlas.width() as f32, atlas.height() as f32);
    let triangles = mesh
        .indices
        .chunks_exact(3)
        .filter_map(|indices| {
            let corners = std::array::from_fn(|i| mesh.vertices[indices[i] as usize]);
            Triangle::prepare(corners, origin, scale, extent)
        })
        .collect::<Vec<_>>();
    let mut image = ColorImage::filled(size, Color32::TRANSPARENT);
    // 普通视口每像素 16 个覆盖样本，大面积近景及高分屏降到 8 个，仍保留物理像素分辨率。
    if large {
        rasterize(&mut image, atlas, &triangles, &LARGE, pool);
    } else {
        rasterize(&mut image, atlas, &triangles, &FINE, pool);
    }
    image
}
