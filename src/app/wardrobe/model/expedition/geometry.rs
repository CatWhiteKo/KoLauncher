//! 读取游戏的方块面，或将 generated 物品的实心轮廓挤出一格。模型尚未经过手腕和相机变换。
use super::mesh::{Quad, V};
use anyhow::{Result, ensure};
use image::RgbaImage;
use serde::Deserialize;
use std::collections::BTreeMap;

/// 顺序固定，保证同一模型每次构建的分割顺序一致。南面朝向 +Z，模型内部的 Y 轴向下。
#[derive(Clone, Copy, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "lowercase")]
enum Side {
    South,
    North,
    West,
    East,
    Up,
    Down,
}

impl Side {
    /// 四角绕序决定外法线。即便转到侧面，仍能看到镐柄的厚度以及提灯的底面。
    fn face(self, low: V, high: V, uv: [f32; 4]) -> Quad {
        let V(left, top, back) = low;
        let V(right, bottom, front) = high;
        let points = match self {
            Self::South => [
                V(left, top, front),
                V(right, top, front),
                V(right, bottom, front),
                V(left, bottom, front),
            ],
            Self::North => [
                V(right, top, back),
                V(left, top, back),
                V(left, bottom, back),
                V(right, bottom, back),
            ],
            Self::West => [
                V(left, top, back),
                V(left, top, front),
                V(left, bottom, front),
                V(left, bottom, back),
            ],
            Self::East => [
                V(right, top, front),
                V(right, top, back),
                V(right, bottom, back),
                V(right, bottom, front),
            ],
            Self::Up => [
                V(left, top, back),
                V(right, top, back),
                V(right, top, front),
                V(left, top, front),
            ],
            Self::Down => [
                V(left, bottom, front),
                V(right, bottom, front),
                V(right, bottom, back),
                V(left, bottom, back),
            ],
        };
        Quad { points, uv }
    }
}

/// 原版工具没有预制立方体列表。与 generated 模型一样，只为有材质的格子建实体，透明孔洞保持贯通。
pub(super) fn generated(pixels: &RgbaImage) -> Vec<Quad> {
    let solid = |column: i32, row: i32| {
        (0..16).contains(&column)
            && (0..16).contains(&row)
            && pixels.get_pixel(column as u32, row as u32)[3] != 0
    };
    let mut faces = Vec::new();
    for row in 0..16 {
        let top = row as f32;
        let mut column = 0;
        while column < 16 {
            if !solid(column, row) {
                column += 1;
                continue;
            }
            let start = column;
            while solid(column, row) {
                // 只有与透明区域相邻的边才露出侧壁。取边缘纹素中心，避免斜视时采到相邻透明格。
                let across = column as f32;
                let low = V(across, top, -0.5);
                let high = V(across + 1., top + 1., 0.5);
                let border = [across + 0.5, top + 0.5, across + 0.5, top + 0.5];
                if !solid(column, row - 1) {
                    faces.push(Side::Up.face(low, high, border));
                }
                if !solid(column, row + 1) {
                    faces.push(Side::Down.face(low, high, border));
                }
                column += 1;
            }
            // 相邻实心格共用一对正反面和两端封边，不生成内部隔板，也不为透明区铺一张矩形图。
            let left = start as f32;
            let right = column as f32;
            let low = V(left, top, -0.5);
            let high = V(right, top + 1., 0.5);
            faces.push(Side::South.face(low, high, [left, top, right, top + 1.]));
            faces.push(Side::North.face(low, high, [right, top, left, top + 1.]));
            faces.push(Side::West.face(low, high, [left + 0.5, top, left + 0.5, top + 1.]));
            faces.push(Side::East.face(low, high, [right - 0.5, top, right - 0.5, top + 1.]));
        }
    }
    faces
}

/// 提灯使用原版悬挂方块的 elements。灯身、顶盖、两片交叉的挂链都有各自的尺寸和取样范围。
#[derive(Deserialize)]
struct Element {
    from: [f32; 3],
    to: [f32; 3],
    rotation: Option<Rotation>,
    faces: BTreeMap<Side, Material>,
}

#[derive(Deserialize)]
struct Rotation {
    origin: [f32; 3],
    axis: String,
    angle: f32,
}

#[derive(Deserialize)]
struct Material {
    texture: String,
    uv: [f32; 4],
}

pub(super) fn hanging(elements: serde_json::Value) -> Result<Vec<Quad>> {
    let elements: Vec<Element> = serde_json::from_value(elements)?;
    ensure!(
        (1..=16).contains(&elements.len()),
        "悬挂提灯的部件数量异常。"
    );
    let mut faces = Vec::new();
    for part in elements {
        // 方块定义从底部向上计数；只翻转坐标，不翻转游戏给各个面的 UV。
        let valid = |value: f32| (0.0..=16.0).contains(&value);
        ensure!(
            part.from.into_iter().chain(part.to).all(valid),
            "提灯尺寸异常。"
        );
        let low = V(part.from[0], 16. - part.to[1], part.from[2]);
        let high = V(part.to[0], 16. - part.from[1], part.to[2]);
        for (side, material) in part.faces {
            ensure!(
                material.texture == "#lantern" && material.uv.into_iter().all(valid),
                "提灯材质引用异常。"
            );
            let mut face = side.face(low, high, material.uv);
            if let Some(rotation) = &part.rotation {
                // 链条按模板给出的 Y 轴和原点旋转，保留两面的反向纹理，不用扁平的背包图标替换。
                ensure!(
                    rotation.axis == "y"
                        && rotation.origin.into_iter().all(valid)
                        && rotation.angle.abs() <= 45.,
                    "提灯转轴异常。"
                );
                let [east, up, south] = rotation.origin;
                let pivot = V(east, 16. - up, south);
                let turn = V(0., rotation.angle.to_radians(), 0.);
                face.points = face
                    .points
                    .map(|point| point.minus(pivot).rotate(turn).plus(pivot));
            }
            faces.push(face);
        }
    }
    Ok(faces)
}
