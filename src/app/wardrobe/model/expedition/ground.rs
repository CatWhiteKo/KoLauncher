//! 地面和人物使用同一套关节、比例与方向光。投影随姿态更新，鞋底接触点不随上身呼吸移动。
use super::*;
use egui::{Image, Mesh, Shape, epaint::Vertex, lerp};

/// 保存此刻的地表参数而非场景编号。中途再次换景时，可直接从当前颜色、机位和离地量接续。
#[derive(Clone, Copy)]
pub(super) struct Surface {
    tint: [f32; 3],
    strength: f32,
    reflection: f32,
    airborne: f32,
    snow: f32,
    orthographic: f32,
}

impl Surface {
    pub(super) fn for_scene(scene: CharacterScene) -> Self {
        use CharacterScene::{BuiltIn, Local};
        use Location::*;
        // 天光强的场地投影轮廓清楚，树荫、雾气和多重灯光下只留低对比的远影。
        let (tint, strength): ([u8; 3], u8) = match scene {
            BuiltIn(Mesa) => ([58, 20, 30], 141),
            BuiltIn(Airship) => ([22, 47, 65], 138),
            BuiltIn(Blossom) => ([60, 21, 41], 131),
            BuiltIn(Rift) => ([27, 4, 34], 144),
            BuiltIn(Castle) => ([15, 23, 53], 77),
            BuiltIn(Cape) => ([8, 26, 74], 138),
            BuiltIn(Harvest) => ([56, 38, 45], 141),
            BuiltIn(Harbor) => ([28, 17, 42], 84),
            BuiltIn(Stars) => ([14, 7, 56], 123),
            Local(_) => ([15, 19, 30], 87),
            BuiltIn(Snow) => ([7, 22, 62], 115),
        };
        // 雪村和矿场有实拍透视，其余场景额外压缩地面纵深。地表本身不决定手灯是否存在。
        let weight = |place| if scene == BuiltIn(place) { 1. } else { 0. };
        Self {
            tint: tint.map(f32::from),
            strength: f32::from(strength),
            reflection: weight(Harbor),
            airborne: weight(Airship),
            snow: weight(Snow),
            orthographic: 1. - weight(Snow) - weight(Mesa),
        }
    }

    pub(super) fn blend(self, target: Self, amount: f32) -> Self {
        // 父级已按同一时钟缓动。保留浮点精度到绘制时，连续改选也不会逐次舍入色阶。
        let mix = |from: f32, to: f32| lerp(from..=to, amount);
        Self {
            tint: std::array::from_fn(|index| mix(self.tint[index], target.tint[index])),
            strength: mix(self.strength, target.strength),
            reflection: mix(self.reflection, target.reflection),
            airborne: mix(self.airborne, target.airborne),
            snow: mix(self.snow, target.snow),
            orthographic: mix(self.orthographic, target.orthographic),
        }
    }
}

pub(super) struct Ground {
    surface: Surface,
    feet: [Pos2; 2],
    // 保存两脚离地高度，抬起的靴子不能在空气中留下浓黑的接触阴影。
    lift: [f32; 2],
    // 全程只投一份当前骨架的剪影。近场灯光完全接管后不再生成天光贴图。
    cast: Option<Cast>,
    lantern: Option<Lantern>,
}

/// 把静态的雪粒与随灯移动的近场光分开，积雪纹理不能跟着手腕平移。
struct Lantern {
    rest: Pos2,
    spot: Pos2,
    opacity: f32,
}

/// 观察光线而不是拉扁正面头像。即使人物正对镜头、主光来自侧面，也能看到抬膝和前伸手臂的影子。
struct Cast {
    texture: TextureHandle,
    bounds: Rect,
}

impl Cast {
    fn new(
        ui: &Ui,
        figure: &Figure<'_>,
        sun: V,
        floor: f32,
        surface: Surface,
        previous: Option<&TextureHandle>,
    ) -> Self {
        let camera = figure.camera;
        // 从主光看向角色。地平线附近的光源限制投影长度，以免画到实拍地面以外的天空或立墙。
        let slope = vec2(-sun.0, -sun.2) * (0.55 / (-sun.1).max(0.48));
        let turn = slope.x.atan2(-slope.y);
        let pitch = 1_f32.atan2(slope.length());
        let source = Camera {
            yaw: camera.yaw + turn,
            pitch,
            ..camera
        };
        // 正交端原本在模糊后沿纵深压扁贴图，透视端则在模糊前逐顶点投影。
        // 把纵向压缩连续分摊到采样前后，镜头深度趋零时不再切换整套坐标系或模糊半径。
        let (rise, level) = camera.pitch.sin_cos();
        let height = floor * level;
        let extra = 0.106 * surface.orthographic;
        let squash = lerp(1.0..=rise, surface.orthographic) + extra;
        let project = |point: Pos2| {
            // 先按人物镜头投影，再去掉地面基线和稍后要施加的压缩。正交端恰好还原原始纵深。
            let ground = V(
                point.x,
                height + point.y * rise,
                point.y * level - floor * rise,
            );
            let screen = figure.lens.screen(ground);
            pos2(screen.x, (screen.y - height + point.y * extra) / squash)
        };
        let mut shadow = figure.mesh(source, None);
        let (right, forward) = turn.sin_cos();
        let (elevation, horizon) = pitch.sin_cos();
        // 将每条平行光线与脚下的水平面相交，再撤销光源的水平旋转，得到地面的横向、纵深坐标。
        for vertex in &mut shadow.vertices {
            let across = vertex.pos.x;
            let depth = (vertex.pos.y - floor * horizon) / elevation;
            vertex.pos = project(pos2(
                across * forward - depth * right,
                across * right + depth * forward,
            ));
        }
        // 衰减方向与剪影共用同一张采样平面，不能在镜头切换时另换一条明暗分界线。
        let origin = project(Pos2::ZERO);
        let slope = (project((slope * 32.).to_pos2()) - origin) / 32.;
        // 按皮肤真实透明度渲染俯视剪影。四边留出模糊半径，不让头顶或靴尖的半影被纹理边界截平。
        let scale = 5.;
        let blur = lerp(1.8..=5.2, surface.airborne);
        let mut bounds = shadow.calc_bounds().expand(blur * 3. / scale);
        let span = (bounds.size() * scale).ceil();
        bounds.max = bounds.min + span / scale;
        let size = [span.x as usize, span.y as usize];
        let pixels = sampling::render(&shadow, figure.atlas, bounds.min, scale, size, true, None);
        let mask = image::GrayImage::from_fn(size[0] as u32, size[1] as u32, |column, row| {
            image::Luma([pixels[(column as usize, row as usize)].a()])
        });
        let soft = image::imageops::blur(&mask, blur);
        // 离靴底越远，散射进来的天光越多，投影逐渐变浅。起跳时整片半影都会变宽。
        let image = ColorImage::new(
            size,
            soft.iter()
                .enumerate()
                .map(|(index, alpha)| {
                    let point = bounds.min
                        + vec2((index % size[0]) as f32, (index / size[0]) as f32) / scale;
                    let distance = (point - origin).dot(slope) / slope.length_sq().max(0.01);
                    let opacity = 1. - 0.52 * (distance / 32.).clamp(0., 1.);
                    Color32::from_white_alpha((f32::from(*alpha) * opacity).round() as u8)
                })
                .collect(),
        );
        let texture = upload(ui, "scene-cast", image, previous);
        // 恢复地面基线，以双靴的平均纵深为正交修正的支点；实拍端只还原刚才减去的高度。
        let depth = figure
            .pose
            .feet
            .map(|foot| foot.rotate(V(0., camera.yaw, 0.)).2);
        let middle = (depth[0] + depth[1]) * 0.5;
        let baseline = height - middle * extra;
        bounds.min.y = baseline + bounds.min.y * squash;
        bounds.max.y = baseline + bounds.max.y * squash;
        Self { texture, bounds }
    }
}

impl Ground {
    pub(super) fn new(
        ui: &Ui,
        surface: Surface,
        figure: &Figure<'_>,
        sun: V,
        previous: Option<&Self>,
    ) -> Self {
        // 用最低的实际鞋底定标，腾跃时连续拉开地面和双靴的距离，半影也随同一高度变软。
        let pose = &figure.pose;
        let camera = figure.camera;
        let floor = pose.feet[0].1.max(pose.feet[1].1) + 5.8 * surface.airborne;
        let lift = pose.feet.map(|foot| floor - foot.1);
        // 沿重力将两只鞋和灯芯投到同一个地平面，再经过实拍镜头，不能直接用悬空灯的屏幕横坐标。
        let land = |point: V| {
            let ground = V(point.0, floor, point.2).rotate(V(-camera.pitch, camera.yaw, 0.));
            figure.lens.screen(ground)
        };
        let feet = pose.feet.map(land);
        // 只认当前手里的灯芯，不能把下界之星或尚未装配的雪村道具当成灯笼。
        // 道具已经独立淡入淡出，不再乘一次换景进度，否则灯还在手里时光池就会提前熄灭。
        let opacity = figure.held_opacity.clamp(0., 1.);
        let lantern = if figure.held_scene == CharacterScene::BuiltIn(Location::Snow)
            && opacity > 0.
            && let Some(point) = figure.held.emitter
        {
            let spot = land(point);
            let rest = if let Some(old) = previous
                && let Some(lamp) = &old.lantern
            {
                if surface.snow == 1.
                    && old.surface.snow == 1.
                    && opacity == 1.
                    && lamp.opacity == 1.
                {
                    // 机位与握点都稳定后才固定漫反射，避免原版资源晚到时把光池留在抬手途中的位置。
                    lamp.rest
                } else {
                    // 换景时基准跟随新投影，只携带之前的摆动余量，避免把半途的灯位锁在雪面上。
                    spot - (lamp.spot - lamp.rest) * (opacity / lamp.opacity).min(1.)
                }
            } else {
                spot
            };
            Some(Lantern {
                rest,
                spot,
                opacity,
            })
        } else {
            None
        };
        // 只复用纹理槽，不复用上一机位的轮廓。灯笼全亮时跳过整次剪影采样及模糊。
        let sky = 1. - lantern.as_ref().map_or(0., |lamp| lamp.opacity);
        let cast = (surface.strength * sky >= 0.5).then(|| {
            let texture = previous
                .and_then(|old| old.cast.as_ref())
                .map(|cast| &cast.texture);
            Cast::new(ui, figure, sun, floor, surface, texture)
        });
        Self {
            surface,
            feet,
            lift,
            cast,
            lantern,
        }
    }

    pub(super) fn paint(
        &self,
        ui: &Ui,
        stage: &Projection,
        portrait: &Portrait,
        falloff: &TextureHandle,
    ) {
        let unit = stage.unit;
        let feet = self.feet.map(|point| stage.project(point));
        if self.surface.reflection > 0. {
            // 港湾只反射此刻的人物，沿鞋底向下消散。中途换景也不会留下上一套姿态的倒影。
            let target = stage.rect(portrait.body.bounds);
            let mut reflection = Mesh::with_texture(portrait.body.picture.id());
            let bottom = feet[0].y.max(feet[1].y) - unit * 0.16;
            for (row, alpha) in [(0., 91.), (0.09, 40.), (0.28, 0.)] {
                let alpha = (alpha * self.surface.reflection).round() as u8;
                for across in [0., 1.] {
                    reflection.vertices.push(Vertex {
                        pos: pos2(
                            egui::lerp(target.x_range(), across),
                            bottom + row * target.height() * 0.82,
                        ),
                        uv: pos2(across, 1. - row),
                        color: Color32::from_white_alpha(alpha),
                    });
                }
            }
            reflection.add_triangle(0, 1, 2);
            reflection.add_triangle(1, 3, 2);
            reflection.add_triangle(2, 3, 4);
            reflection.add_triangle(3, 5, 4);
            ui.painter().add(Shape::mesh(reflection));
        }
        // 雪粒和脚印先落在地表，再由同一套接触阴影覆盖。灯笼缺失时天光接管全部投影。
        let light = if let Some(lamp) = &self.lantern {
            snowfield::draw(
                ui,
                feet[0],
                stage.project(lamp.rest),
                (lamp.spot - lamp.rest) * unit,
                unit,
                falloff,
                lamp.opacity,
            );
            // 脚印不能比雪面先出现，也不能在灯笼退场后单独留在其他地表。
            snowfield::trail(ui, feet[1], unit, self.surface.snow.min(lamp.opacity));
            lamp.opacity
        } else {
            0.
        };
        let [red, green, blue] = self.surface.tint.map(|channel| channel.round() as u8);
        let shade =
            |alpha: f32| Color32::from_rgba_unmultiplied(red, green, blue, alpha.round() as u8);
        if let Some(cast) = &self.cast {
            // 天光远影与灯光互补；手持物自身的透明度已由网格处理，不再单独叠画道具。
            ui.painter().image(
                cast.texture.id(),
                stage.rect(cast.bounds),
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                shade(self.surface.strength * (1. - light)),
            );
        }

        // 两种照明都只用五块软影。直接移动、拉长并转动同一块，避免交叉淡化两套鞋影时出现重边。
        let spot = |(start, size, alpha): (Pos2, Vec2, f32),
                    (end, extent, angle, opacity): (Pos2, Vec2, f32, f32)| {
            let center = start.lerp(end, light);
            let size = size * (1. - light) + extent * light;
            let area = Rect::from_center_size(center, size * unit);
            Image::new((falloff.id(), area.size()))
                .tint(shade(lerp(alpha..=opacity, light)))
                .rotate(angle * light, Vec2::splat(0.5))
                .paint_at(ui, area);
        };
        // 天光下按各自离地量减淡，腾跃时中央半影也连续变浅，不在某一高度突然换色。
        let center = feet[0].lerp(feet[1], 0.5);
        let softness = lerp(131.0..=85., self.surface.airborne);
        let [front, back] = feet.map(|foot| foot - vec2(0., 0.10) * unit);
        let [support, raised] = self.lift.map(|lift| 1. / (1. + lift * lift));
        // 提灯下前脚承重，后脚抬起。中央软影和后脚宽影分别拉成两条沿雪道方向的长影。
        let near = feet[0] + vec2(-0.18, 0.22) * unit;
        let far = feet[1] + vec2(0.25, 0.32) * unit;
        spot(
            (center, vec2(22., 5.2), softness),
            (near + vec2(6.2, -1.2) * unit, vec2(27., 3.65), -0.195, 156.),
        );
        spot(
            (back, vec2(13., 2.8), raised * 171.),
            (far + vec2(4., -0.72) * unit, vec2(23., 3.6), -0.18, 112.),
        );
        spot(
            (back, vec2(10., 1.46), raised * 240.),
            (far, vec2(11., 2.4), -0.05, 112.),
        );
        spot(
            (front, vec2(13., 2.8), support * 171.),
            (near, vec2(13.8, 2.05), 0.075, 208.),
        );
        spot(
            (front, vec2(10., 1.46), support * 240.),
            (near, vec2(10.8, 1.22), 0.098, 238.),
        );
    }
}
