//! 将试衣台按角色相同的正交投影绘制。水平拖动只转动人物，俯仰和缩放则对整个舞台生效。
use super::{Camera, gait::FLOOR, mesh::V};
use crate::design::scene;
use egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, Ui, vec2};

// 台面和双脚共用步态模块的落地高度，八边形的外接半宽和切角位置沿用同样的模型单位。
const RADIUS: f32 = 9.2;
const CORNER: f32 = 5.4;
const THICKNESS: f32 = 1.32;

/// 水平方向、竖直方向和纵深在屏幕上的单位长度。顶面与立面共享边，避免两个角度分别估计高度。
struct Projection {
    origin: Pos2,
    unit: f32,
    vertical: f32,
    depth: f32,
}

impl Projection {
    fn point(&self, x: f32, down: f32, z: f32) -> Pos2 {
        self.origin + vec2(x * self.unit, down * self.vertical + z * self.depth)
    }

    /// 顺时针走一圈八边形。俯视时看到真实台面，侧视时前后边界自然合并。
    fn lid(&self, painter: &Painter, radius: f32, tint: Color32) {
        let cut = radius * CORNER / RADIUS;
        let points = [
            (-cut, -radius),
            (cut, -radius),
            (radius, -cut),
            (radius, cut),
            (cut, radius),
            (-cut, radius),
            (-radius, cut),
            (-radius, -cut),
        ]
        .map(|(x, z)| self.point(x, 0., z));
        // 场景台面是一层透光玻璃，用一笔细亮边代替多层实心嵌槽。
        let rim = if scene::active() {
            Stroke::new(
                (self.unit * 0.075).clamp(0.7, 1.5),
                scene::QUIET.gamma_multiply(0.62),
            )
        } else {
            Stroke::NONE
        };
        painter.add(Shape::convex_polygon(points.to_vec(), tint, rim));
    }

    /// 三个朝向镜头的立面沿同一条前缘向下延伸，侧切面单独受光。
    fn walls(&self, painter: &Painter) {
        let front = [
            (-RADIUS, CORNER),
            (-CORNER, RADIUS),
            (CORNER, RADIUS),
            (RADIUS, CORNER),
        ];
        // 角色布局收薄底座，仅保留深蓝侧壁和上沿反光；经典布局沿用原有分层金属结构。
        let layers: &[_] = if scene::active() {
            &[
                (THICKNESS, Color32::from_rgb(12, 26, 47)),
                (0.89, Color32::from_rgb(28, 48, 76)),
                (0.20, Color32::from_rgb(92, 119, 153)),
            ]
        } else {
            &[
                (THICKNESS, Color32::from_rgb(21, 22, 41)),
                (1.07, Color32::from_rgb(51, 56, 88)),
                (0.91, Color32::from_rgb(105, 117, 172)),
                (0.74, Color32::from_rgb(41, 44, 72)),
                (0.32, Color32::from_rgb(66, 71, 110)),
                (0.14, Color32::from_rgb(131, 140, 186)),
            ]
        };
        // 从底至顶按前缘画实心条带，上层覆盖相邻边的羽化区，避免抗锯齿缝中透出背景。
        for (edge, endpoints) in front.windows(2).enumerate() {
            let (x0, z0) = endpoints[0];
            let (x1, z1) = endpoints[1];
            for &(drop, color) in layers {
                let points = vec![
                    self.point(x0, 0., z0),
                    self.point(x1, 0., z1),
                    self.point(x1, drop, z1),
                    self.point(x0, drop, z0),
                ];
                let brightness = [1.14_f32, 1., 0.8][edge];
                // 只改变 RGB，避免把角度明暗误作透明度，导致侧壁透出背景。
                let lit = |channel: u8| (channel as f32 * brightness).round() as u8;
                let shade = Color32::from_rgb(lit(color.r()), lit(color.g()), lit(color.b()));
                painter.add(Shape::convex_polygon(points, shade, Stroke::NONE));
            }
        }
        if scene::active() {
            // 台座正面只保留与首页选中条同色的短灯，随镜头一起俯仰，不在人物脚边增加按钮。
            let strip = Rect::from_min_max(
                self.point(-1.85, 0.27, RADIUS),
                self.point(1.85, 0.68, RADIUS),
            );
            painter.rect_filled(strip, (strip.height() * 0.5).max(0.), scene::GOLD);
            return;
        }
        // 黄铜嵌件固定在正面，随侧壁一起压扁。接近垂直俯视时不再留下悬空的方块。
        for x in [-4.72, 4.72] {
            for (half, top, bottom, tint) in [
                (0.32, 0.27, 1.05, Color32::from_rgb(31, 34, 55)),
                (0.235, 0.34, 0.92, Color32::from_rgb(217, 151, 77)),
                (0.235, 0.34, 0.62, Color32::from_rgb(255, 210, 136)),
            ] {
                let slot = Rect::from_min_max(
                    self.point(x - half, top, RADIUS),
                    self.point(x + half, bottom, RADIUS),
                );
                painter.rect_filled(slot, 0, tint);
            }
        }
    }

    /// 在台面内插值两脚的接触阴影。抬脚时半径逐渐增大，中心变浅，落地时重新收紧。
    fn shadow(&self, painter: &Painter, radius: f32, feet: [V; 2]) {
        let contacts = feet.map(|V(x, y, z)| {
            let height = (FLOOR - y).max(0.);
            (
                x,
                z,
                0.58 / (1. + height * 0.95),
                (7. + height * 2.).recip(),
            )
        });
        // 逐行沿八边形的内壁收窄网格。任意两个顶点之间的线段都在凸台面内，阴影不会滑到立面。
        const N: u32 = 22;
        let mut mesh = Mesh::default();
        mesh.reserve_vertices(((N + 1) * (N + 1)) as usize);
        mesh.reserve_triangles((N * N * 2) as usize);
        let cut = radius * CORNER / RADIUS;
        for row in 0..=N {
            let z = radius * (2. * row as f32 / N as f32 - 1.);
            let width = radius - (z.abs() - cut).max(0.);
            for col in 0..=N {
                let x = width * (2. * col as f32 / N as f32 - 1.);
                // 先计算身体遮住的环境光，再叠加两脚对剩余光照的遮挡。每个点只提交一个透明度。
                let mut alpha = 0.14 * (-(x * x + z * z) / 24.).exp();
                for (cx, cz, weight, falloff) in contacts {
                    let distance_sq = (x - cx).powi(2) + (z - cz).powi(2);
                    alpha += (1. - alpha) * weight * (-distance_sq * falloff).exp();
                }
                // 在内圈边缘前逐渐收至零，跨步到最远处也不会留下截断的深色棱线。
                let edge = ((radius - z.abs()).min(width - x.abs()) / 1.25).clamp(0., 1.);
                let tint = Color32::from_black_alpha((255. * edge * alpha).round() as u8);
                mesh.colored_vertex(self.point(x, 0., z), tint);
                // 相邻三角形共享顶点，保证前后两排阴影连续。
                if row > 0 && col > 0 {
                    let i = row * (N + 1) + col;
                    mesh.add_triangle(i - N - 2, i - N - 1, i);
                    mesh.add_triangle(i - N - 2, i, i - 1);
                }
            }
        }
        painter.add(Shape::mesh(mesh));
    }
}

/// 角色在台上原地转身，固定舞台方位。相机俯仰、平移和缩放同时作用于地台与角色。
pub(super) fn draw(ui: &Ui, camera: Camera, rect: Rect, feet: [V; 2]) {
    let unit = camera.unit(rect);
    let (sin, cos) = camera.pitch.sin_cos();
    let vertical = unit * cos.max(0.);
    let depth = unit * sin;
    let mut floor = Projection {
        origin: camera.center(rect) + vec2(0., FLOOR * vertical),
        unit,
        // 只收窄脚下的侧壁高度，不改变脚跟、接触阴影和相机的真实投影。
        vertical: if scene::active() {
            vertical * 0.52
        } else {
            vertical
        },
        depth,
    };
    // 相机刚越过水平线时固定侧壁上沿，只把底缘向接地点收起，避免脚与底座之间突然出现缝隙。
    // 仰角继续增大时完全让出鞋底，台面和阴影绝不翻到角色前方。
    if depth < 0. {
        let hidden = -depth * RADIUS;
        floor.vertical -= 2. * hidden / THICKNESS;
        floor.depth = 0.;
        if floor.vertical <= 0. {
            return;
        }
    }
    // 放大查看头部时整座地台可能已离开舞台。用舞台的裁剪区判定，不能按默认构图截去边缘。
    let extent = vec2(unit * RADIUS, floor.depth * RADIUS);
    let bounds = Rect::from_min_max(
        floor.origin - extent,
        floor.origin + extent + vec2(0., THICKNESS * floor.vertical),
    );
    if !ui.is_rect_visible(bounds) {
        return;
    }
    // 水平只留侧面，俯视正顶只留台面，避免将接近零面积的多边形交给羽化器。
    let painter = ui.painter();
    if THICKNESS * floor.vertical * ui.pixels_per_point() > 0.5 {
        floor.walls(painter);
    }
    if 2. * RADIUS * floor.depth * ui.pixels_per_point() > 0.5 {
        // 外圈浅色切边与深色嵌槽沿同一平面向内收。投影后近处和远处厚度一致。
        let inner = RADIUS - 0.4;
        if scene::active() {
            // 让雪地或晚霞微微透出台面，鞋底仍贴合同一个阴影平面。
            floor.lid(
                painter,
                RADIUS,
                Color32::from_rgba_unmultiplied(25, 46, 76, 162),
            );
        } else {
            floor.lid(painter, RADIUS, Color32::from_rgb(126, 135, 183));
            floor.lid(painter, RADIUS - 0.16, Color32::from_rgb(54, 59, 94));
            floor.lid(painter, inner, Color32::from_rgb(87, 92, 138));
        }
        // 步态模块给出的是转向前的世界坐标。先转到台面方位，再以脚底高度决定柔化程度。
        floor.shadow(
            painter,
            inner,
            feet.map(|p| p.rotate(V(0., camera.yaw, 0.))),
        );
    }
}
