//! 把固定机位上的原图、柔焦和边缘收光烘成不含人物的底片。转场期间只混合相同坐标的颜色。
use super::{Region, Texture, raster, transition};
use anyhow::{Context, Result};
use egui::{
    ClippedPrimitive, Mesh, Rect, Shape, TextureId,
    epaint::{PaintCallback, Primitive},
};
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
};

// 以连续扫描线为单位填充缓存。不同工作线程即使分到同一条带的两端，也只会生成一次。
const ROWS: usize = 48;

pub(crate) struct Plate {
    // 底片重建时分配新序号。不能用内存地址代替，分配器可能复用刚释放的旧图地址。
    revision: u64,
    width: usize,
    height: usize,
    scale: f32,
    layers: Vec<Arc<Mesh>>,
    bands: Vec<OnceLock<Box<[u32]>>>,
}

/// 每帧只引用这次换景还看得见的底片，不在原生画笔里留下相册或历史帧。
struct Exposure {
    layers: Vec<(Arc<Plate>, u32)>,
    stamp: u64,
}

/// 交叠比例未变时只重绘人物和控件，不在每次呼吸时把整幅风景标记为脏区。
pub(super) fn stamp(callback: &PaintCallback) -> Option<u64> {
    callback
        .callback
        .downcast_ref::<Exposure>()
        .map(|frame| frame.stamp)
}

impl Plate {
    pub(crate) fn new(area: Rect, scale: f32, layers: Vec<Shape>) -> Arc<Self> {
        // 由同一个窗口裁切框建立物理像素网格，不缩小原图，也不改变超宽屏两侧的投影。
        let width = (area.right() * scale).round() as usize;
        let height = (area.bottom() * scale).round() as usize;
        let layers = layers
            .into_iter()
            .map(|shape| {
                let Shape::Mesh(mesh) = shape else {
                    unreachable!("场景底片只包含照片与柔焦网格")
                };
                mesh
            })
            .collect();
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Arc::new(Self {
            revision: NEXT.fetch_add(1, Ordering::Relaxed),
            width,
            height,
            scale,
            layers,
            bands: (0..height.div_ceil(ROWS))
                .map(|_| OnceLock::new())
                .collect(),
        })
    }

    pub(crate) fn compose(area: Rect, layers: Vec<(Arc<Self>, f32)>) -> Shape {
        // 把最终份额换成从底到顶的覆盖率。首层总是不透明；其余层共用页面动画的定点插值。
        let mut total = 0.;
        let mut stamp = 0;
        let mut stack = Vec::with_capacity(layers.len());
        for (plate, share) in layers {
            total += share;
            let weight = (share / total * 256.).round() as u32;
            // 只把真正会改变屏幕颜色的定点权重写入摘要，两次采样相同时沿用上一帧。
            stamp = egui::util::hash((stamp, plate.revision, weight));
            stack.push((plate, weight));
        }
        Shape::Callback(PaintCallback {
            rect: area,
            callback: Arc::new(Exposure {
                layers: stack,
                stamp,
            }),
        })
    }

    fn band(&self, index: usize, textures: &HashMap<TextureId, Texture>) -> &[u32] {
        self.bands[index].get_or_init(|| {
            // 只在首次用到时执行双线性采样。后续每帧复用同一份原始清晰度的 BGRA 像素。
            let top = index * ROWS;
            let band = Region {
                x: 0,
                y: top,
                width: self.width,
                height: ROWS.min(self.height - top),
            };
            let mut pixels = vec![0; band.width * band.height];
            for mesh in &self.layers {
                raster::draw(
                    &mut pixels,
                    self.width,
                    band,
                    Rect::EVERYTHING,
                    self.scale,
                    &textures[&mesh.texture_id],
                    mesh,
                );
            }
            pixels.into_boxed_slice()
        })
    }
}

pub(super) fn paint(
    primitive: &ClippedPrimitive,
    frame: &mut [u32],
    width: usize,
    band: Region,
    scale: f32,
    textures: &HashMap<TextureId, Texture>,
) -> Result<()> {
    let Primitive::Callback(callback) = &primitive.primitive else {
        unreachable!("只有自定义绘制进入风景合成")
    };
    let exposure = callback
        .callback
        .downcast_ref::<Exposure>()
        .context("窗口绘制不支持外部图形回调。")?;
    // 即使客户端在排版后被系统缩放，也只写入三者交集：当前可见区、本次绘制条带和已取景底片。
    let clip = primitive.clip_rect.intersect(callback.rect);
    let pixel = |value: f32| (value * scale).round() as usize;
    let left = pixel(clip.left()).max(band.x);
    let top = pixel(clip.top()).max(band.y);
    for (plate, weight) in &exposure.layers {
        let right = pixel(clip.right())
            .min(band.x + band.width)
            .min(plate.width);
        let bottom = pixel(clip.bottom())
            .min(band.y + band.height)
            .min(plate.height);
        if left >= right || top >= bottom || *weight == 0 {
            continue;
        }
        // 先校验纹理再进入条带生成；句柄由当前场景持有，整帧绘制完毕后才会释放。
        anyhow::ensure!(
            plate
                .layers
                .iter()
                .all(|mesh| textures.contains_key(&mesh.texture_id)),
            "找不到换景所需的风景纹理。"
        );
        for index in top / ROWS..bottom.div_ceil(ROWS) {
            let source = plate.band(index, textures);
            let base = index * ROWS;
            for row in top.max(base)..bottom.min(base + ROWS) {
                let start = (row - base) * plate.width + left;
                let origin = (row - band.y) * width + (left - band.x);
                let line = &source[start..start + right - left];
                let output = &mut frame[origin..origin + right - left];
                if *weight == 256 {
                    output.copy_from_slice(line);
                } else {
                    for (dest, &color) in output.iter_mut().zip(line) {
                        *dest = transition::mix(*dest, color, *weight);
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::painter::{Pixels, damage::Damage};
    use egui::{Color32, ColorImage};

    #[test]
    fn scene_frame_reuses_pixels_and_clips_across_bands() -> Result<()> {
        // 用两张单色底片隔离人物和文字，验证跨过条带边界时没有错行、二次叠色或窗口外写入。
        let width = 8;
        let height = ROWS + 4;
        let bounds = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width as f32, height as f32));
        let mut textures = HashMap::new();
        let mut build = |index, color| {
            let id = TextureId::Managed(index);
            textures.insert(
                id,
                Texture {
                    size: [1, 1],
                    pixels: Pixels::Color(Arc::new(ColorImage::filled([1, 1], color))),
                    linear: true,
                    revision: 0,
                },
            );
            let mesh = Shape::image(
                id,
                bounds,
                Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                Color32::WHITE,
            );
            Plate::new(bounds, 1., vec![mesh])
        };
        let left = build(1, Color32::BLACK);
        let right = build(2, Color32::WHITE);
        let compose = |amount| {
            let Shape::Callback(callback) = Plate::compose(
                bounds,
                vec![(left.clone(), 1. - amount), (right.clone(), amount)],
            ) else {
                unreachable!()
            };
            [ClippedPrimitive {
                clip_rect: bounds.shrink(1.),
                primitive: Primitive::Callback(callback),
            }]
        };
        // 同一底片同一权重不应产生整屏重绘；只有颜色真正改变时才重新合成。
        let mut damage = Damage::default();
        let first = compose(0.5);
        let area = damage.update(width, height, 1., &first, &textures).unwrap();
        assert!(
            damage
                .update(width, height, 1., &compose(0.5), &textures)
                .is_none()
        );
        assert!(
            damage
                .update(width, height, 1., &compose(0.75), &textures)
                .is_some()
        );
        let mut pixels = vec![0; width * height];
        paint(&first[0], &mut pixels, width, area, 1., &textures)?;
        for (index, pixel) in pixels.into_iter().enumerate() {
            let inside = (1..width - 1).contains(&(index % width))
                && (1..height - 1).contains(&(index / width));
            assert_eq!(pixel, if inside { 0xff80_8080 } else { 0 });
        }
        Ok(())
    }
}
