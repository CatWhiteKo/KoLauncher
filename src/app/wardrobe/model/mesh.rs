//! 在模型空间构造关节和贴图，转到相机坐标后再切分相交面。
//! egui 网格只有二维位置，必须在投影前保留深度，尤其是行走时穿过躯干平面的摆臂和披风。
use super::{Camera, gait::Pose};
use egui::{Color32, Mesh, Pos2, Rect, Vec2, epaint::Vertex, pos2, vec2};
use image::RgbaImage;

/// 单位为皮肤像素。X 向屏幕右，Y 向下，Z 正方向朝向观察者。
#[derive(Clone, Copy)]
pub(super) struct V(pub(super) f32, pub(super) f32, pub(super) f32);

impl V {
    pub(super) fn plus(self, b: Self) -> Self {
        Self(self.0 + b.0, self.1 + b.1, self.2 + b.2)
    }

    fn minus(self, b: Self) -> Self {
        Self(self.0 - b.0, self.1 - b.1, self.2 - b.2)
    }

    fn scale(self, factor: f32) -> Self {
        Self(self.0 * factor, self.1 * factor, self.2 * factor)
    }

    fn dot(self, b: Self) -> f32 {
        self.0 * b.0 + self.1 * b.1 + self.2 * b.2
    }

    fn cross(self, b: Self) -> Self {
        Self(
            self.1 * b.2 - self.2 * b.1,
            self.2 * b.0 - self.0 * b.2,
            self.0 * b.1 - self.1 * b.0,
        )
    }

    /// 先向外张开四肢，再作水平转身和前后摆动。相机也使用同一旋转约定。
    pub(super) fn rotate(self, angles: Self) -> Self {
        let Self(x, y, z) = self;
        let (s, c) = angles.2.sin_cos();
        let (x, y) = (x * c - y * s, x * s + y * c);
        let (s, c) = angles.1.sin_cos();
        let (x, z) = (x * c + z * s, z * c - x * s);
        let (s, c) = angles.0.sin_cos();
        Self(x, y * c - z * s, y * s + z * c)
    }
}

/// 关节在世界空间的位置与部件相对关节的偏移分开记录，头和肢体绕各自的连接点旋转。
struct Part {
    size: V,
    joint: V,
    offset: V,
    rotation: V,
    // 肘或膝以下绕局部 X 轴弯曲，刚性部件将这个角度设为零。
    bend: f32,
}

/// 相机坐标中的多边形保留完整的三维边界。沿其他部件的平面切开时同步插值纹理坐标。
#[derive(Clone, Copy)]
struct Corner {
    point: V,
    uv: Pos2,
}

struct Face {
    points: Vec<Corner>,
    normal: V,
    color: Color32,
}

struct Scene<'a> {
    camera: Camera,
    skin: &'a RgbaImage,
    atlas: Vec2,
    faces: Vec<Face>,
}

impl Scene<'_> {
    fn skin(&mut self, part: Part, inner: [u32; 2], outer: [u32; 2]) {
        // 帽子比头部每侧多半格，衣裤和袖口在基础层之外多四分之一格。
        self.cuboid(&part, inner, 0.);
        let inflate = if part.size.1 == 8. { 0.5 } else { 0.25 };
        self.cuboid(&part, outer, inflate);
    }

    fn cuboid(&mut self, part: &Part, [u, v]: [u32; 2], inflate: f32) {
        let V(w, h, d) = part.size;
        let (width, height, depth) = (w as u32, h as u32, d as u32);
        let camera = V(-self.camera.pitch, self.camera.yaw, 0.);
        let radius = h * 0.5 + inflate;
        // 四个角按后左、后右、前左、前右排列。上下两段共用关节截面，袖口和裤腿没有内盖或裂缝。
        let ring = |row: i32| -> [V; 4] {
            std::array::from_fn(|i| {
                let x = if i & 1 == 0 {
                    -w * 0.5 - inflate
                } else {
                    w * 0.5 + inflate
                };
                let z = if i & 2 == 0 {
                    -d * 0.5 - inflate
                } else {
                    d * 0.5 + inflate
                };
                let point = match row {
                    -1 => V(x, -radius, z),
                    // 转角的平分面与两段侧面相交。弯曲外侧稍微伸展，内侧收短，始终保持截面厚度。
                    0 => V(x, -z * (part.bend * 0.5).tan(), z),
                    _ => V(x, radius, z).rotate(V(part.bend, 0., 0.)),
                };
                point
                    .plus(part.offset)
                    .rotate(part.rotation)
                    .plus(part.joint)
                    .rotate(camera)
            })
        };
        let top = ring(-1);
        let bottom = ring(1);
        let middle = (part.bend.abs() > 0.00001).then(|| ring(0));
        // 原皮肤的四个侧面按身体坐标在中间分开。内外层使用完全相同的关节，不重排或缩放原始图集。
        let row = v + depth;
        for (a, b, x, span) in [
            (0, 2, u, depth),
            (2, 3, u + depth, width),
            (3, 1, u + depth + width, depth),
            (1, 0, u + depth * 2 + width, width),
        ] {
            if let Some(mid) = middle {
                let half = height / 2;
                // 弯曲后肢体的两个侧面成为梯形。按纹素行切出横条，让每条色块的边界都固定在
                // 肢体上，转动时不会因为遮挡切分改变对角线而让条纹在膝盖和手肘上来回游移。
                let step = if a == 0 || a == 3 { 1 } else { half };
                for (start, end, y) in [(&top, &mid, row), (&mid, &bottom, row + half)] {
                    let edge = |i: usize, j: u32| {
                        if j == half {
                            return end[i];
                        }
                        start[i].plus(end[i].minus(start[i]).scale(j as f32 / half as f32))
                    };
                    for j in (0..half).step_by(step as usize) {
                        self.panel(
                            [edge(a, j), edge(b, j), edge(b, j + step), edge(a, j + step)],
                            [x, y + j, span, step],
                            false,
                            inflate,
                        );
                    }
                }
            } else {
                self.panel(
                    [top[a], top[b], bottom[b], bottom[a]],
                    [x, row, span, height],
                    false,
                    inflate,
                );
            }
        }
        // 底面 V 轴与顶面相反，脚尖和下巴处才会和侧面相接。
        self.panel(
            [top[0], top[1], top[3], top[2]],
            [u + depth, v, width, depth],
            false,
            inflate,
        );
        self.panel(
            [bottom[2], bottom[3], bottom[1], bottom[0]],
            [u + depth + width, v, width, depth],
            true,
            inflate,
        );
    }

    fn panel(&mut self, points: [V; 4], [x, y, width, height]: [u32; 4], flip: bool, inflate: f32) {
        // 披风在皮肤图集下方，允许使用等比例高清纹理。
        let scale = if y >= 64 { self.atlas.x / 64. } else { 1. };
        let base = if y >= 64 { 64. } else { 0. };
        // 全透明的帽檐、袖子等不会遮挡任何部件，省去该面的排序及绘制。
        if inflate > 0.
            && !(y..y + height)
                .any(|row| (x..x + width).any(|column| self.skin.get_pixel(column, row)[3] != 0))
        {
            return;
        }
        let [a, b, c, d] = points;
        let normal = b.minus(a).cross(d.minus(a));
        let normal = normal.scale(normal.dot(normal).sqrt().recip());
        // 不透明基础层剔除背面。外层衣物为双面，镂空边缘可以看到另一侧的内壁。
        if normal.2.abs() < 0.0001 || (normal.2 < 0. && inflate == 0.) {
            return;
        }
        let normal = normal.scale(normal.2.signum());
        // 固定在镜头上方的柔光。正面接近纹理原色，侧面和底面保留略冷的环境光。
        let diffuse = normal.dot(V(0.19, -0.57, 0.80)).max(0.);
        let light = (0.67 + 0.36 * diffuse + 0.09 * normal.2).min(1.);
        let color = Color32::from_rgb(
            (255. * light) as u8,
            (251. * light + 4.) as u8,
            (238. * light + 17.) as u8,
        );
        let vertex = |point, x: u32, y: u32| Corner {
            point,
            uv: pos2(
                x as f32 * scale / self.atlas.x,
                (base + (y as f32 - base) * scale) / self.atlas.y,
            ),
        };
        let (y0, y1) = if flip {
            (y + height, y)
        } else {
            (y, y + height)
        };
        self.faces.push(Face {
            normal,
            color,
            points: vec![
                vertex(a, x, y0),
                vertex(b, x + width, y0),
                vertex(c, x + width, y1),
                vertex(d, x, y1),
            ],
        });
    }
}

/// 相交多边形沿分割平面裁成两块。只在跨越平面的边上新增顶点，平面上的点由两块共用。
fn partition(face: Face, normal: V, offset: f32, far: &mut Vec<Face>, near: &mut Vec<Face>) {
    const EPS: f32 = 0.0001;
    let distance = |p: Corner| normal.dot(p.point) - offset;
    if face.points.iter().all(|&p| distance(p) <= EPS) {
        far.push(face);
        return;
    }
    if face.points.iter().all(|&p| distance(p) >= -EPS) {
        near.push(face);
        return;
    }
    let mut behind = Vec::with_capacity(face.points.len() + 1);
    let mut ahead = Vec::with_capacity(face.points.len() + 1);
    let mut from = face.points[face.points.len() - 1];
    let mut start = distance(from);
    for &to in &face.points {
        let end = distance(to);
        // 位置与 UV 共用线段参数，横跨原图的衣领或条纹在切面处保持连续。
        if (start < -EPS && end > EPS) || (start > EPS && end < -EPS) {
            let t = start / (start - end);
            let point = Corner {
                point: from.point.plus(to.point.minus(from.point).scale(t)),
                uv: from.uv.lerp(to.uv, t),
            };
            behind.push(point);
            ahead.push(point);
        }
        if end <= EPS {
            behind.push(to);
        }
        if end >= -EPS {
            ahead.push(to);
        }
        from = to;
        start = end;
    }
    far.push(Face {
        points: behind,
        ..face
    });
    near.push(Face {
        points: ahead,
        ..face
    });
}

/// 二叉空间分割按远到近生成绘制顺序，避免只按部件中心的深度排序导致整条手臂突然穿过衣服。
fn project(mut faces: Vec<Face>, mesh: &mut Mesh, origin: Pos2, unit: f32) {
    let Some(split) = faces.pop() else { return };
    let (mut far, mut near) = (Vec::new(), Vec::new());
    let offset = split.normal.dot(split.points[0].point);
    for face in faces {
        partition(face, split.normal, offset, &mut far, &mut near);
    }
    project(far, mesh, origin, unit);
    // 裁切后仍为凸多边形，第一点与相邻两点组成三角扇，各三角形共享实际顶点。
    let first = mesh.vertices.len() as u32;
    for (index, corner) in split.points.iter().enumerate() {
        let V(x, y, _) = corner.point;
        mesh.vertices.push(Vertex {
            pos: origin + vec2(x, y) * unit,
            uv: corner.uv,
            color: split.color,
        });
        if index >= 2 {
            let current = first + index as u32;
            mesh.add_triangle(first, current - 1, current);
        }
    }
    project(near, mesh, origin, unit);
}

pub(super) fn build(
    camera: Camera,
    rect: Rect,
    pose: &Pose,
    skin: &RgbaImage,
    slim: bool,
    cape: Option<&RgbaImage>,
) -> Mesh {
    let mut scene = Scene {
        camera,
        skin,
        atlas: cape.map_or(vec2(64., 64.), |c| {
            vec2(c.width() as f32, 64. + c.height() as f32)
        }),
        faces: Vec::with_capacity(60),
    };
    if cape.is_some() {
        // 披风沿肩线随躯干扭转，背面图案取自图集的 (1,1)..(11,17)。
        scene.cuboid(
            &Part {
                size: V(10., 16., 1.),
                joint: pose.cape.joint,
                offset: V(0., 8., 0.5),
                rotation: pose.cape.rotation,
                bend: 0.,
            },
            [0, 64],
            0.,
        );
    }
    // 对应实际的右臂、左臂、右腿、左腿 UV；纤细手臂肩点下移半格。
    let arm_width = if slim { 3. } else { 4. };
    for (i, side, arm_uv, sleeve_uv, leg_uv, pants_uv) in [
        (0, -1., [40, 16], [40, 32], [0, 16], [0, 32]),
        (1, 1., [32, 48], [48, 48], [16, 48], [0, 48]),
    ] {
        let arm = &pose.arms[i];
        let leg = &pose.legs[i];
        scene.skin(
            Part {
                size: V(arm_width, 12., 4.),
                joint: arm.joint.plus(V(0., if slim { 0.5 } else { 0. }, 0.)),
                offset: V(side * (arm_width * 0.5 - 1.), 4., 0.),
                rotation: arm.rotation,
                bend: arm.bend,
            },
            arm_uv,
            sleeve_uv,
        );
        scene.skin(
            Part {
                size: V(4., 12., 4.),
                joint: leg.joint,
                offset: V(0., 6., 0.),
                rotation: leg.rotation,
                bend: leg.bend,
            },
            leg_uv,
            pants_uv,
        );
    }
    // 腰是躯干的旋转中心，头部绕移动后的颈部连接点独立保持视线。
    scene.skin(
        Part {
            size: V(8., 12., 4.),
            joint: pose.torso.joint,
            offset: V(0., -6., 0.),
            rotation: pose.torso.rotation,
            bend: 0.,
        },
        [16, 16],
        [16, 32],
    );
    scene.skin(
        Part {
            size: V(8., 8., 8.),
            joint: pose.head.joint,
            offset: V(0., -4., 0.),
            rotation: pose.head.rotation,
            bend: 0.,
        },
        [0, 0],
        [32, 0],
    );
    let mut mesh = Mesh::default();
    project(
        scene.faces,
        &mut mesh,
        camera.center(rect),
        camera.unit(rect),
    );
    mesh
}
