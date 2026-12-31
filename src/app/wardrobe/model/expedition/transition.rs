//! 首页只在一个机位上绘制一副骨架。换景起点取已经显示的关节和受光，终点仍在继续呼吸。
use super::*;

/// 照片、构图和角色共用一次计时。背景与相机使用三次缓动，肢体在同一段时间内分别起落。
#[derive(Clone, Copy)]
pub(in crate::app) struct SceneStep {
    pub(in crate::app) scene: CharacterScene,
    pub(in crate::app) amount: f32,
    pub(super) progress: f32,
    pub(super) changed: bool,
}

impl SceneStep {
    /// 所有共享曝光和构图都在两端静止。重新定向时，用同一曲线还原上次已经显示的比例。
    pub(in crate::app) fn ease(time: f32) -> f32 {
        time * time * (3. - 2. * time)
    }

    pub(in crate::app) fn new(scene: CharacterScene, progress: f32, changed: bool) -> Self {
        Self {
            scene,
            amount: Self::ease(progress),
            progress,
            changed,
        }
    }

    /// 物品只在自己所在的半段出现。更换图集时两边透明度都为零，手背不会突然换色。
    fn fade(self, begin: f32, end: f32) -> f32 {
        Self::ease(((self.progress - begin) / (end - begin)).clamp(0., 1.))
    }
}

/// 物品网格和图集必须一起交接。只保留正在使用的组合，不复制动画帧或每帧重新拼合皮肤。
pub(super) struct Kit {
    pub(super) scene: CharacterScene,
    pub(super) item: Option<Arc<vanilla::Item>>,
    pub(super) atlas: ColorImage,
}

/// 描述一次可再次取景的三维状态，不包含已栅格化的人物图片或任何更早的动画起点。
#[derive(Clone)]
pub(super) struct Shot {
    pub(super) pose: Pose,
    pub(super) camera: Camera,
    pub(super) lens: mesh::Lens,
    pub(super) light: Light,
    pub(super) surface: ground::Surface,
    pub(super) kit: Arc<Kit>,
    pub(super) opacity: f32,
    swing: V,
}

impl Shot {
    /// 每个场地只装配一次基准姿态，尺寸测量也只用这一帧，不受指针、呼吸和当前收手程度影响。
    pub(super) fn new(
        scene: CharacterScene,
        skin: &RgbaImage,
        cape: Option<&RgbaImage>,
        item: Option<Arc<vanilla::Item>>,
    ) -> Self {
        let (pose, camera) = pose::build(scene, skin, item.is_some());
        // 取双脚贴地的一侧作为测量零点。模型以皮肤像素为单位，实拍距离以游戏方块为单位。
        let perspective = |elevation: f32, distance: f32, fov: f32| {
            let units = 32. / 1.875;
            let floor = pose.feet[0].1.max(pose.feet[1].1);
            let eye = V(0., floor - elevation * units, distance * units);
            mesh::Lens::perspective(eye.rotate(V(-camera.pitch, 0., 0.)), fov)
        };
        let lens = match scene {
            // 雪道眼高 72.77，双层积雪表面 71.25。落脚点位于新铺的两排灌木之间。
            CharacterScene::BuiltIn(Location::Snow) => perspective(1.52, 4.9, 57.),
            // 矿场眼高 97.67，红沙平台顶面 96。按灯柱和轨道标定视场，让前脚落在轨道近侧。
            CharacterScene::BuiltIn(Location::Mesa) => perspective(1.67, 4.15, 65.),
            _ => mesh::Lens::default(),
        };
        // 把物品材质合并到图集末尾。后续摆动只改变模型坐标，不读盘、不重新解码。
        let mut atlas = Model::atlas_pixels(skin, cape);
        if let Some(item) = &item {
            props::Held::append_material(&mut atlas, item);
        }
        Self {
            pose,
            camera,
            lens,
            light: Light::for_scene(scene),
            surface: ground::Surface::for_scene(scene),
            opacity: if item.is_some() { 1. } else { 0. },
            kit: Arc::new(Kit { scene, item, atlas }),
            swing: V(0., 0., 0.),
        }
    }

    /// 待机时钟不随切景归零。新场地仍响应鼠标，灯链沿原周期摆动，而非从正中重新起摆。
    pub(super) fn animate(&self, motion: idle::Motion) -> Self {
        let mut live = self.clone();
        live.swing = motion.pose(&mut live.pose, self.kit.scene, self.kit.item.is_some());
        live
    }

    /// 中途改选时，起点可能是淡到一半的道具。若改回同一件，就从当前亮度恢复，不先收空手。
    pub(super) fn blend(&self, mut target: Self, step: SceneStep, skin: &RgbaImage) -> Self {
        let amount = step.amount;
        target.pose = self.pose.transition(target.pose, step.progress, skin);
        // 首页各机位都在正面小于半圈的范围内，转动和焦距与背景共用同一进度。
        target.camera.yaw = egui::lerp(self.camera.yaw..=target.camera.yaw, amount);
        target.camera.pitch = egui::lerp(self.camera.pitch..=target.camera.pitch, amount);
        target.lens = self.lens.blend(target.lens, amount);
        target.light = self.light.blend(target.light, amount);
        target.surface = self.surface.blend(target.surface, amount);
        if self.kit.scene == target.kit.scene
            && self.kit.item.is_some()
            && target.kit.item.is_some()
        {
            target.opacity = egui::lerp(self.opacity..=1., amount);
        } else if step.progress < 0.48 {
            target.kit = self.kit.clone();
            target.opacity = self.opacity * (1. - step.fade(0.02, 0.48));
        } else {
            target.opacity *= step.fade(0.48, 0.94);
        }
        target
    }

    /// 首页和转入账号中心都以当前握点装配道具。全透明时仍保留图集末尾的 UV 行。
    pub(super) fn mount(&self, pose: &Pose, slim: bool, swing: f32) -> props::Held {
        self.kit
            .item
            .as_ref()
            .map_or_else(props::Held::default, |item| {
                props::Held::mount(self.kit.scene, pose, slim, item, self.swing.scale(swing))
            })
    }
}

impl Extent {
    /// 仅插值两端的中立身高与眼位。抬手经过头顶时镜头不会忽远忽近，鼠标方向也不会突变。
    pub(super) fn blend(self, target: Self, amount: f32) -> Self {
        Self {
            crown: egui::lerp(self.crown..=target.crown, amount),
            sole: egui::lerp(self.sole..=target.sole, amount),
            eyes: self.eyes.lerp(target.eyes, amount),
            reach: self.reach + (target.reach - self.reach) * amount,
        }
    }
}
