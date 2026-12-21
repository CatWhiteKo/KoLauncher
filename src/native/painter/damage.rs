//! 应用更新时按屏幕小块找出需要重绘的矩形。只记每块的网格摘要，不保留上一帧的像素或网格。
//! 系统要求重新绘制、DPI 或窗口尺寸变化时重绘全部。纹理更新只影响采样它的网格。
use super::Texture;
use egui::{ClippedPrimitive, Rect, TextureId, epaint::Primitive, util::hash};
use std::collections::HashMap;

const TILE: usize = 96;

#[derive(Clone, Copy)]
pub(super) struct Region {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

#[derive(Default)]
pub(super) struct Damage {
    previous: Vec<u64>,
    next: Vec<u64>,
    dimensions: (usize, usize, f32),
    // 仅记每个网格的纵向覆盖范围，复用摘要遍历的结果，避免逐分段再次扫描无关三角形。
    spans: Vec<std::ops::Range<usize>>,
}

impl Damage {
    pub(super) fn intersects(&self, index: usize, band: Region) -> bool {
        // 若遇到外部绘制回调而提前结束摘要，仍将未知网格交给绘制路径检查。
        self.spans.get(index).is_none_or(|span| {
            !span.is_empty() && span.start < band.y + band.height && band.y < span.end
        })
    }

    /// 系统的无效区域可能来自窗口恢复或桌面合成器，必须无条件重画。
    pub(super) fn invalidate(&mut self) {
        self.previous.clear();
    }

    pub(super) fn update(
        &mut self,
        width: usize,
        height: usize,
        scale: f32,
        primitives: &[ClippedPrimitive],
        textures: &HashMap<TextureId, Texture>,
    ) -> Option<Region> {
        let cols = width.div_ceil(TILE);
        let rows = height.div_ceil(TILE);
        let full = Region {
            x: 0,
            y: 0,
            width,
            height,
        };
        self.next.clear();
        self.next.resize(cols * rows, 0);
        self.spans.clear();
        for primitive in primitives {
            // egui 每次可以合并不同数量的形状，逐个三角形标记能让光标闪烁只更新输入框附近。
            let Primitive::Mesh(mesh) = &primitive.primitive else {
                return Some(full);
            };
            let clip = primitive.clip_rect;
            let coordinates = |p: egui::Pos2| (p.x.to_bits(), p.y.to_bits());
            let group = hash((
                mesh.texture_id,
                textures.get(&mesh.texture_id).map(|t| t.revision),
                coordinates(clip.min),
                coordinates(clip.max),
            ));
            let (mut low, mut high) = (height, 0);
            for triangle in mesh.indices.chunks_exact(3) {
                let a = mesh.vertices[triangle[0] as usize];
                let b = mesh.vertices[triangle[1] as usize];
                let c = mesh.vertices[triangle[2] as usize];
                let bounds =
                    Rect::from_min_max(a.pos.min(b.pos).min(c.pos), a.pos.max(b.pos).max(c.pos))
                        .intersect(clip);
                if !bounds.is_positive() {
                    continue;
                }
                let start = |p: f32| ((p * scale) as usize) / TILE;
                let end = |p: f32| ((p * scale).ceil() as usize).div_ceil(TILE);
                let (x0, x1) = (start(bounds.left()), end(bounds.right()).min(cols));
                let (y0, y1) = (start(bounds.top()), end(bounds.bottom()).min(rows));
                if x0 >= x1 || y0 >= y1 {
                    continue;
                }
                // 取包含完整三角形的网格块边界，跨分段的抗锯齿边缘也会正常绘制。
                low = low.min(y0 * TILE);
                high = high.max(y1 * TILE);
                // 透明对象的混合顺序也参与摘要；仅凭几何位置无法区分文字、颜色或 UV 的变化。
                let vertex = |v: egui::epaint::Vertex| {
                    (coordinates(v.pos), coordinates(v.uv), v.color.to_array())
                };
                let stamp = hash((group, vertex(a), vertex(b), vertex(c)));
                for y in y0..y1 {
                    for cell in &mut self.next[y * cols + x0..y * cols + x1] {
                        *cell = cell.wrapping_mul(0x9e3779b185ebca87).wrapping_add(stamp);
                    }
                }
            }
            self.spans.push(low..high);
        }
        std::mem::swap(&mut self.next, &mut self.previous);
        if self.dimensions != (width, height, scale) || self.next.len() != self.previous.len() {
            self.dimensions = (width, height, scale);
            return Some(full);
        }
        let (mut x0, mut y0, mut x1, mut y1) = (width, height, 0, 0);
        for (i, (old, new)) in self.next.iter().zip(&self.previous).enumerate() {
            if old == new {
                continue;
            }
            let x = (i % cols) * TILE;
            let y = (i / cols) * TILE;
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + TILE);
            y1 = y1.max(y + TILE);
        }
        if x0 >= x1 || y0 >= y1 {
            return None;
        }
        Some(Region {
            x: x0,
            y: y0,
            width: x1.min(width) - x0,
            height: y1.min(height) - y0,
        })
    }
}
