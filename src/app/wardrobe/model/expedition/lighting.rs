//! 角色光照使用相机坐标，而不是人物自身的朝向。转身后迎光面跟着改变，光源仍留在天空或掌心。
use super::*;
use CharacterScene::{BuiltIn, Local};
use Location::*;

/// 相机空间中的方向、颜色和脚下反光。颜色是三个通道各自的能量，不是覆盖皮肤的滤镜。
#[derive(Clone, Copy)]
pub(super) struct Light {
    pub direction: V,
    ambient: V,
    sun: V,
    ground: V,
    rim: V,
    // 主光相反一侧的环境反射，可让背光的肩线从门框、夜空或码头里分离出来。
    bounce: V,
    // 发光道具的真实中心和光色；无手持光源的场景完全跳过这一项。
    pub point: Option<(V, V)>,
}

impl Light {
    pub(super) fn for_scene(scene: CharacterScene) -> Self {
        // 主光方向、阴影中的漫射、直射、地面反射、逆光轮廓。正 Z 指向镜头，负 Y 为上方。
        let (direction, ambient, sun, ground, rim) = match scene {
            // 寒冷蓝色天光保留皮肤纹理；提灯由下方的独立点光源负责。
            BuiltIn(Snow) => (
                V(0.51, -0.81, 0.29),
                V(0.62, 0.71, 0.86),
                V(0.29, 0.35, 0.47),
                V(0.49, 0.61, 0.95),
                V(0.23, 0.42, 0.73),
            ),
            // 西下的太阳掠过矿台，红砂把橙色反射到下颌、袖底与鞋面。
            BuiltIn(Mesa) => (
                V(-0.91, -0.21, 0.36),
                V(0.71, 0.57, 0.52),
                V(0.56, 0.36, 0.21),
                V(1., 0.43, 0.15),
                V(1., 0.57, 0.18),
            ),
            // 云海的散射很强，头顶和侧面接受白光，鞋底只有草地的微弱绿光。
            BuiltIn(Airship) => (
                V(0.41, -0.69, 0.60),
                V(0.73, 0.81, 0.89),
                V(0.52, 0.46, 0.36),
                V(0.57, 0.78, 0.34),
                V(1., 0.91, 0.66),
            ),
            // 水面反光柔和；来自左后方的晚霞主要打亮花枝一侧的轮廓。
            BuiltIn(Blossom) => (
                V(-0.79, -0.34, -0.51),
                V(0.91, 0.77, 0.75),
                V(0.72, 0.42, 0.32),
                V(0.99, 0.50, 0.32),
                V(1., 0.63, 0.44),
            ),
            // 炉火低于人物左肩，传送门在右后方，地砖和剑刃分别反射炉火与门框的紫光。
            BuiltIn(Rift) => (
                V(-0.86, -0.14, 0.48),
                V(0.58, 0.39, 0.58),
                V(0.79, 0.34, 0.09),
                V(1., 0.17, 0.04),
                V(1., 0.34, 0.045),
            ),
            // 花园在树荫里，远处石墙比近处角色亮，肩线留一束斜射过来的金光。
            BuiltIn(Castle) => (
                V(-0.87, -0.41, 0.29),
                V(0.66, 0.76, 0.89),
                V(0.59, 0.43, 0.25),
                V(0.48, 0.61, 0.65),
                V(1., 0.79, 0.41),
            ),
            // 海岬没有手灯。月亮在左上，积雪让背光一侧也保留凉蓝色的细节。
            BuiltIn(Cape) => (
                V(-0.63, -0.58, -0.52),
                V(0.53, 0.67, 0.94),
                V(0.43, 0.64, 0.89),
                V(0.32, 0.68, 1.),
                V(0.56, 0.84, 1.),
            ),
            // 右上方的晨光投射到麦田上，金色土路把下半身的暗部略微托起。
            BuiltIn(Harvest) => (
                V(0.86, -0.48, 0.20),
                V(0.80, 0.79, 0.78),
                V(0.62, 0.54, 0.37),
                V(0.98, 0.71, 0.32),
                V(1., 0.85, 0.43),
            ),
            // 蓝调天光和码头暖灯相向，湿木板反射出船舱的琥珀色。
            BuiltIn(Harbor) => (
                V(0.85, -0.25, 0.46),
                V(0.52, 0.60, 0.76),
                V(0.59, 0.33, 0.13),
                V(0.97, 0.48, 0.21),
                V(1., 0.63, 0.32),
            ),
            // 观星台的月色偏紫，脚边的灵魂灯和掌心的下界之星是两处独立的青光。
            BuiltIn(Stars) => (
                V(-0.55, -0.66, -0.51),
                V(0.62, 0.57, 0.90),
                V(0.54, 0.48, 0.94),
                V(0.13, 0.78, 0.96),
                V(0.78, 0.68, 1.),
            ),
            Local(sample) => {
                // 图片在后台完成分区取样。保留原始明暗，只限制环境色的染色深度以保证皮肤可辨。
                let color = |rgb: [u8; 3]| {
                    let [red, green, blue] = rgb.map(|channel| f32::from(channel) / 255.);
                    V(red, green, blue)
                };
                let sky = color(sample.sky);
                let ground = color(sample.ground);
                let side = (f32::from(sample.side) / 40.).clamp(-1., 1.);
                (
                    V(0.79 * side, -0.72, 0.57),
                    V(0.49, 0.50, 0.55).plus(sky.scale(0.36)),
                    V(0.18, 0.18, 0.18).plus(sky.scale(0.24)),
                    ground,
                    sky.scale(0.73),
                )
            }
        };
        // 熔岩星门的紫色门框与左侧橙色熔岩相对；港湾的蓝天则从暖灯的背面补光。
        let bounce = match scene {
            BuiltIn(Rift) => V(0.66, 0.10, 0.95),
            BuiltIn(Harbor) => V(0.22, 0.39, 0.69),
            BuiltIn(Stars) => V(0.14, 0.46, 0.56),
            _ => ambient.scale(0.24),
        };
        let direction = direction.scale(direction.dot(direction).sqrt().recip());
        Self {
            direction,
            ambient,
            sun,
            ground,
            rim,
            bounce,
            point: None,
        }
    }

    /// 混合光源而不是已经上色的皮肤。主光沿单位球面转动，左右换边时阴影不会突然加速或熄灭。
    pub(super) fn blend(self, target: Self, amount: f32) -> Self {
        let mix = |from: V, to: V| from.plus(to.minus(from).scale(amount));
        let angle = self.direction.dot(target.direction).clamp(-1., 1.).acos();
        // 所有机位的天光均来自上半球。近平行时用线性近似，避免除以接近零的正弦。
        let direction = if angle < 0.01 {
            mix(self.direction, target.direction)
        } else {
            let turn = angle * amount;
            self.direction
                .scale((angle - turn).sin())
                .plus(target.direction.scale(turn.sin()))
        };
        Self {
            direction: direction.scale(direction.dot(direction).sqrt().recip()),
            ambient: mix(self.ambient, target.ambient),
            sun: mix(self.sun, target.sun),
            ground: mix(self.ground, target.ground),
            rim: mix(self.rim, target.rim),
            bounce: mix(self.bounce, target.bounce),
            point: None,
        }
    }

    /// 点光不在两处场地之间飞行。先把道具挂到本帧手腕，再由真正可见的灯芯决定照射位置与能量。
    pub(super) fn with_emitter(
        mut self,
        scene: CharacterScene,
        emitter: Option<V>,
        opacity: f32,
    ) -> Self {
        self.point = match (scene, emitter) {
            (BuiltIn(Snow), Some(source)) => Some((source, V(1.12, 0.55, 0.12).scale(opacity))),
            (BuiltIn(Stars), Some(source)) => Some((source, V(0.17, 0.66, 1.05).scale(opacity))),
            _ => None,
        };
        self
    }

    /// 每个面只计算一次漫反射。内层、透明帽檐、披风都与姿势共用真实顶点坐标。
    pub(super) fn surface(&self, normal: V, center: V) -> Color32 {
        let sky = (-normal.1).max(0.);
        let direct = normal.dot(self.direction).max(0.);
        let below = normal.1.max(0.) * 0.30 + 0.075 * ((center.1 + 3.) / 18.).clamp(0., 1.);
        let mut tint = self
            .ambient
            .scale(0.64 + 0.36 * normal.2 + 0.26 * sky)
            .plus(self.sun.scale(direct))
            .plus(self.ground.scale(below));
        // 在背光侧面反射附近环境的色彩，朝向镜头的平面仍保留皮肤本身的色相。
        let back = (-normal.0 * self.direction.0).max(0.);
        tint = tint.plus(self.bounce.scale(back * 0.36));
        if let Some((source, color)) = self.point {
            // 手臂靠近光源时会挡住背光面。距离平方衰减使亮部集中在握持位置附近。
            let toward = source.minus(center);
            let squared = toward.dot(toward).max(1.);
            let amount = normal.dot(toward).max(0.) / squared.sqrt() / (1. + squared / 130.);
            tint = tint.plus(color.scale(amount));
        }
        // 压缩高亮能量，防止晴天和灯下三通道同时截到白色而失去颜色层次。
        let channel = |level: f32| {
            let excess = (level - 0.84).max(0.);
            (255. * (level.min(0.84) + excess / (1. + excess / 0.16))) as u8
        };
        Color32::from_rgb(channel(tint.0), channel(tint.1), channel(tint.2))
    }

    /// 轮廓采样只读原始透明度，允许多个条带同时合成颜色，不会读到其他条带正在写入的光晕。
    pub(super) fn finish(
        &self,
        image: &mut ColorImage,
        coverage: &[u8],
        area: Rect,
        scale: f32,
        neck: Pos2,
        strength: f32,
    ) {
        use rayon::prelude::*;
        let [width, height] = image.size;
        let fine = (scale * 0.077).round().max(1.);
        let soft = (scale * 0.28).round().max(2.);
        let wide = (scale * 0.68).round().max(3.);
        // 日光和环境反射在画面内是平行光，按帧计算六个取样偏移。只有近距离的灯光需要逐像素求方向。
        let sun = vec2(self.direction.0, self.direction.1).normalized();
        let reflected = vec2(-sun.x, -0.2).normalized();
        let step = |offset: Vec2| (offset.x.round() as isize, offset.y.round() as isize);
        let direct = [fine, soft, wide].map(|radius| step(sun * radius));
        let back = [fine, soft, wide].map(|radius| step(reflected * radius));
        let illuminate = |(row, line): (usize, &mut [Color32])| {
            // 下缘离地很近时逐渐收掉轮廓光，避免鞋底和地面间出现一道白边。
            let vertical = area.top() + (row as f32 + 0.5) / scale;
            let contact = ((area.bottom() - vertical) / 1.4).clamp(0., 1.);
            for (col, pixel) in line.iter_mut().enumerate() {
                let color = *pixel;
                if color.a() == 0 {
                    continue;
                }
                let point = pos2(area.left() + (col as f32 + 0.5) / scale, vertical);
                let edge = |(horizontal, vertical): (isize, isize)| {
                    let across = col.wrapping_add_signed(horizontal);
                    let down = row.wrapping_add_signed(vertical);
                    if across >= width || down >= height {
                        1.
                    } else {
                        1. - f32::from(coverage[down * width + across]) / 255.
                    }
                };
                let rim = edge(direct[0]) * 0.50 + edge(direct[1]) * 0.27 + edge(direct[2]) * 0.12;
                let opposite = edge(back[0]) * 0.42 + edge(back[1]) * 0.21 + edge(back[2]) * 0.12;
                let mut spill = self
                    .rim
                    .scale(rim * contact)
                    .plus(self.bounce.scale(opposite * contact));
                let mut gain = V(1., 1., 1.);
                if let Some((source, tint)) = self.point {
                    // 发光物的距离在相机空间计算，近侧袖口接受彩色边光，面部接受柔和的反射。
                    let offset = pos2(source.0, source.1) - point;
                    let toward = offset.normalized();
                    let near = 1. / (1. + offset.length_sq() / 88.);
                    let side = (0.60 + 0.12 * point.x * source.0.signum()).clamp(0.1, 1.);
                    let glow = near * side;
                    let lit = edge(step(toward * fine)) * 0.59
                        + edge(step(toward * soft)) * 0.38
                        + edge(step(toward * wide)) * 0.23;
                    spill =
                        spill.plus(tint.scale(
                            lit * contact * (0.29 * side + 0.95 * glow) + 0.16 * glow * glow,
                        ));
                    gain = gain.plus(tint.scale(0.58 * glow));
                }
                // 颈部遮光跟随真实的颈部投影，腿间和下摆附近保留柔和的环境遮蔽。
                let collar = (1. - (point.y - neck.y - 0.92).abs() / 1.42).max(0.)
                    * (4.85 - (point.x - neck.x).abs()).clamp(0., 1.);
                let gap =
                    (1. - point.x.abs() / 2.4).max(0.) * (1. - (point.y - 6.4).abs() / 3.8).max(0.);
                let light = 0.975 - 0.26 * collar - 0.22 * gap;
                let bounce = ((point.y - 6.) / 10.).clamp(0., 1.);
                // 极薄的空气散射抬起皮肤暗部，靴子则更接近地面的颜色。
                spill = spill
                    .plus(self.ambient.scale(0.027))
                    .plus(self.ground.scale(0.044 * bounce));
                let alpha = f32::from(color.a());
                let channel = |base: u8, exposure: f32, extra: f32| {
                    (f32::from(base) * light * exposure + alpha * extra).min(alpha) as u8
                };
                let lit = Color32::from_rgba_premultiplied(
                    channel(color.r(), gain.0, spill.0),
                    channel(color.g(), gain.1, spill.1),
                    channel(color.b(), gain.2, spill.2),
                    color.a(),
                );
                // 舞台柔光渐强时同步撤掉场景轮廓光，手灯不会在已经换景后留下一圈亮边。
                *pixel = if strength >= 1. {
                    lit
                } else {
                    color.lerp_to_gamma(lit, strength)
                };
            }
        };
        // 与网格超采样共用受限线程池，一批连续处理多行，避免为每条扫描线创建工作任务。
        crate::design::paint_pool().install(|| {
            image
                .pixels
                .par_chunks_mut(width)
                .enumerate()
                .with_min_len(12)
                .for_each(illuminate);
        });
    }
}
