//! 固定 1024² 纹理按区块循环复用。每格同时保存完整区块坐标，滑动到同槽新区域时不会误画旧图。
use super::*;
use std::collections::{HashMap, HashSet};
use terrain::{Sample, Surface};

const STRIDE: i32 = 64;

fn slot((x, z): Key) -> Key {
    (x.rem_euclid(STRIDE), z.rem_euclid(STRIDE))
}

#[derive(Default)]
pub(super) struct Atlas {
    cells: HashMap<Key, (Key, Tile)>,
    texture: Option<TextureHandle>,
}

impl Atlas {
    pub fn get(&self, key: Key) -> Option<&Tile> {
        let (world, tile) = self.cells.get(&slot(key))?;
        (*world == key).then_some(tile)
    }

    /// 先把整批地表放入缓存，再更新纹理。新到的北侧和西侧邻居会改变原来边缘的光照。
    pub fn accept(&mut self, ctx: &Context, batch: Batch) {
        let mut dirty = HashSet::new();
        for (key @ (x, z), tile) in batch {
            if matches!(&tile, Tile::Loaded(_)) {
                dirty.extend([key, (x + 1, z), (x, z + 1)]);
            }
            self.cells.insert(slot(key), (key, tile));
        }
        for key in dirty {
            let Some(Tile::Loaded(surface)) = self.get(key) else {
                continue;
            };
            let image = self.shade(key, surface);
            let (x, z) = slot(key);
            let texture = self.texture.get_or_insert_with(|| {
                ctx.load_texture(
                    "主世界地形",
                    ColorImage::filled([1024, 1024], Color32::TRANSPARENT),
                    TextureOptions::NEAREST,
                )
            });
            texture.set_partial(
                [x as usize * 16, z as usize * 16],
                image,
                TextureOptions::NEAREST,
            );
        }
    }

    /// 西北光源。取相邻真实高度差，限制悬崖的最大明暗变化，未知邻居暂按当前位置高度处理。
    fn shade(&self, (x, z): Key, surface: &Surface) -> ColorImage {
        let neighbor = |key| match self.get(key) {
            Some(Tile::Loaded(tile)) => Some(tile.as_ref()),
            _ => None,
        };
        let north = neighbor((x, z - 1));
        let west = neighbor((x - 1, z));
        let mut image = ColorImage::filled([16, 16], Color32::TRANSPARENT);
        for (i, sample) in surface.iter().enumerate() {
            if sample.color == Color32::TRANSPARENT {
                continue;
            }
            let delta = |other: Option<&Sample>| {
                other
                    .filter(|s| s.color != Color32::TRANSPARENT)
                    .map_or(0, |s| (sample.height - s.height).clamp(-3, 3))
            };
            let dz = delta(if i < 16 {
                north.map(|s| &s[i + 240])
            } else {
                Some(&surface[i - 16])
            });
            let dx = delta(if i % 16 == 0 {
                west.map(|s| &s[i + 15])
            } else {
                Some(&surface[i - 1])
            });
            let light = (100 + dz * 12 + dx * 6).clamp(61, 132);
            let channel = |v: u8| (i32::from(v) * light / 100).min(255) as u8;
            let c = sample.color;
            image.pixels[i] = Color32::from_rgb(channel(c.r()), channel(c.g()), channel(c.b()));
        }
        image
    }

    /// 状态栏按鼠标下的实际方块读取海拔，空列不补零。
    pub fn height(&self, x: i32, z: i32) -> Option<i32> {
        let Tile::Loaded(tile) = self.get((x.div_euclid(16), z.div_euclid(16)))? else {
            return None;
        };
        let sample = tile[(z.rem_euclid(16) * 16 + x.rem_euclid(16)) as usize];
        (sample.color != Color32::TRANSPARENT).then_some(sample.height)
    }

    /// 仅拼接已成功读取的地形。相邻矩形共用同一世界坐标投影，避免分数缩放产生缝隙。
    pub fn draw(&self, painter: &Painter, camera: &Camera, area: Rect, visible: &[Key]) {
        let Some(tex) = &self.texture else { return };
        let mut mesh = Mesh::with_texture(tex.id());
        for &key in visible {
            let (x, z) = key;
            if !matches!(self.get(key), Some(Tile::Loaded(_))) {
                continue;
            }
            let (u, v) = slot(key);
            let step = 1.0 / STRIDE as f32;
            let uv = rect(u as f32 * step, v as f32 * step, step, step);
            let min = camera.screen(area, [f64::from(x * 16), f64::from(z * 16)]);
            let max = camera.screen(area, [f64::from(x * 16 + 16), f64::from(z * 16 + 16)]);
            mesh.add_rect_with_uv(Rect::from_min_max(min, max), uv, Color32::WHITE);
        }
        if !mesh.is_empty() {
            painter.add(mesh);
        }
    }
}
