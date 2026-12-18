//! 山谷试衣台。背景、地台和交互控件不参与角色旋转，脚下投影随视角和缩放移动。
use crate::locale::tr;
use super::*;
use model::Pace;

#[derive(Default)]
pub(super) struct Stage {
    pub model: model::Model,
    pace: Pace,
    paused: bool,
    plain: bool,
}

/// 只覆盖上下两端的照明，人物后方保留山脊和湖面的色彩。
fn light(ui: &Ui, area: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::epaint::Mesh::default();
    mesh.colored_vertex(area.left_top(), top);
    mesh.colored_vertex(area.right_top(), top);
    mesh.colored_vertex(area.right_bottom(), bottom);
    mesh.colored_vertex(area.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(Shape::mesh(mesh));
}

fn scenery_backdrop(ui: &Ui, area: Rect, plain: bool) {
    if plain {
        // 对比模式使用无纹理的中性背景，便于检查深浅两种颜色及透明边缘。
        light(
            ui,
            area,
            Color32::from_rgb(81, 99, 114),
            Color32::from_rgb(36, 45, 59),
        );
        return;
    }
    let valley = scenery(ui, "valley");
    let size = valley.size_vec2();
    let span = area.size() / (area.width() / size.x).max(area.height() / size.y) / size;
    // 方形夕阳落在角色肩侧，窄窗口不把光源放在脸部的正后方。
    let x = (0.427 - span.x * 0.83).clamp(0., (1. - span.x).max(0.));
    let crop = rect(x, (1. - span.y) * 0.48, span.x, span.y);
    ui.painter()
        .image(valley.id(), area, crop, Color32::from_rgb(197, 213, 226));
    let shade = |a| Color32::from_rgba_unmultiplied(11, 27, 40, a);
    let split = area.top() + area.height() * 0.38;
    light(
        ui,
        Rect::from_min_max(area.min, pos2(area.right(), split)),
        shade(104),
        shade(58),
    );
    light(
        ui,
        Rect::from_min_max(pos2(area.left(), split), area.max),
        shade(58),
        BG,
    );
}

impl Stage {
    pub(super) fn show(&mut self, ui: &mut Ui, area: Rect, look: &Look, cape: Option<&RgbaImage>) {
        let mut scene = ui.new_child(UiBuilder::new().id_salt("wardrobe-scene").max_rect(area));
        scene.shrink_clip_rect(area);
        scenery_backdrop(&scene, area, self.plain);
        let height = area.height();
        let controls = Rect::from_center_size(
            pos2(
                area.center().x,
                area.bottom() - (height * 0.075).clamp(35., 59.),
            ),
            vec2((area.width() - 16.).clamp(0., 256.), 42.),
        );
        // 预留台座和底部动作条，缩放超出时仅裁切舞台，不能遮住账号列表或衣柜网格。
        let bounds = Rect::from_min_max(
            area.left_top() + vec2(9., height * 0.071),
            pos2(area.right() - 9., controls.top() - height * 0.072),
        );
        // 模型内部统一采样一次步态与相机，脚底、地台和投影不会使用不同帧的坐标。
        self.model.show(
            &mut scene,
            bounds,
            &look.pixels,
            look.slim,
            cape,
            self.pace,
            !self.paused,
        );

        // 旋转和缩放直接在角色上完成，工具条只放需要单击切换的动作与视角。
        scene.painter().rect(
            controls,
            11,
            Color32::from_rgba_unmultiplied(17, 28, 38, 232),
            Stroke::new(1.0_f32, Color32::from_white_alpha(42)),
            StrokeKind::Inside,
        );
        // 左半区选择动作和暂停，右半区调整镜头与背景。中间留出分隔线，窄视口等距收拢。
        let center = controls.center();
        scene.painter().line_segment(
            [center - vec2(0., 9.), center + vec2(0., 9.)],
            Stroke::new(1.0_f32, Color32::from_white_alpha(43)),
        );
        let spacing = ((controls.width() - 16.) / 6.).max(0.);
        let walking = self.pace == Pace::Walk;
        let running = self.pace == Pace::Run;
        for (index, (key, tip, on)) in [
            ("walk", if walking { tr("站立") } else { tr("行走") }, walking),
            ("run", if running { tr("站立") } else { tr("跑步") }, running),
            (
                if self.paused { "play" } else { "pause" },
                if self.paused {
                    tr("继续动作")
                } else {
                    tr("暂停动作")
                },
                false,
            ),
            ("turn", tr("查看正面或背面"), false),
            ("focus", tr("复位视角 · 拖动旋转，滚轮缩放，右键平移"), false),
            ("mountain", tr("切换山谷或纯色背景"), !self.plain),
        ]
        .into_iter()
        .enumerate()
        {
            let group = if index < 3 { -4. } else { 4. };
            let x = (index as f32 - 2.5) * spacing + group;
            let slot = centered(center + vec2(x, 0.), spacing.min(32.));
            if btn(
                &scene,
                slot,
                key,
                "",
                tip,
                if on { Tone::Active } else { Tone::Tab },
            )
            .clicked()
            {
                match index {
                    0 | 1 => {
                        // 再点已选动作恢复站立，直接切换走跑时保留当前踏步相位。
                        let next = [Pace::Walk, Pace::Run][index];
                        self.pace = if on { Pace::Idle } else { next };
                        self.paused = false;
                    }
                    2 => self.paused = !self.paused,
                    3 => self.face(!self.model.showing_back()),
                    4 => self.face(false),
                    _ => self.plain = !self.plain,
                }
            }
        }
    }

    pub(super) fn face(&mut self, rear: bool) {
        if rear {
            self.model.back();
        } else {
            self.model.reset();
        }
    }
}
