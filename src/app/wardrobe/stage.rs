//! 试衣台与首页共用场景中轴。背景与工具条不参与旋转，地台和投影仍跟随模型镜头。
use crate::design::scene;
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

/// 经典封面布局独有的星夜取景和渐变照明，角色模式不读取这张图。
fn classic_backdrop(ui: &Ui, area: Rect, plain: bool) {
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
    let night = scenery(ui, "starlight");
    let size = night.size_vec2();
    let span = area.size() / (area.width() / size.x).max(area.height() / size.y) / size;
    // 方形月亮落在角色肩侧，窄窗口不把光源放在脸部的正后方。
    let x = (0.461 - span.x * 0.83).clamp(0., (1. - span.x).max(0.));
    let crop = rect(x, (1. - span.y) * 0.48, span.x, span.y);
    ui.painter()
        .image(night.id(), area, crop, Color32::from_rgb(197, 213, 226));
    let shade = |a| Color32::from_rgba_unmultiplied(16, 17, 27, a);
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
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        look: &Look,
        cape: Option<&RgbaImage>,
        arriving: bool,
    ) -> (Option<model::Destination>, Rect) {
        let mut preview = ui.new_child(UiBuilder::new().id_salt("wardrobe-scene").max_rect(area));
        preview.shrink_clip_rect(area);
        let height = area.height();
        let (bounds, controls) = if scene::active() {
            // 两端已有页边距，玻璃条与浮栏底边对齐。窄窗把中间全部宽度留给六个按钮。
            let bar = (height * 0.08).clamp(46., 52.);
            let controls = Rect::from_center_size(
                area.center_bottom() - vec2(0., bar * 0.5),
                vec2(area.width().min(296.), bar),
            );
            // 默认不再绘制局部风景或压暗渐变，交给父级全屏场景统一取景和收光。
            // 只有核对皮肤颜色时才铺无色偏的纯灰底，放大平移也不会把模型画到灰底之外。
            if self.plain {
                let board = area.with_max_y(controls.top() - 8.);
                let grey = if ui.visuals().dark_mode { 94 } else { 184 };
                preview.shrink_clip_rect(board);
                preview.painter().rect(
                    board,
                    16,
                    Color32::from_gray(grey),
                    Stroke::new(1_f32, TEXT.gamma_multiply(0.24)),
                    StrokeKind::Inside,
                );
            }
            // 头顶给示例和提交标签留位，脚下为台座厚度留白。换底时不重新构图或移动角色。
            let bounds = area
                .with_min_y(area.top() + (height * 0.08).max(38.))
                .with_max_y(controls.top() - height * 0.055)
                .shrink2(vec2(8., 0.));
            (bounds, controls)
        } else {
            // 经典布局沿用原有的星夜、模型占比与悬浮条位置。
            classic_backdrop(&preview, area, self.plain);
            let controls = Rect::from_center_size(
                pos2(area.center().x, area.bottom() - (height * 0.075).clamp(35., 59.)),
                vec2((area.width() - 16.).clamp(0., 256.), 42.),
            );
            let bounds = Rect::from_min_max(
                area.left_top() + vec2(9., height * 0.071),
                pos2(area.right() - 9., controls.top() - height * 0.072),
            );
            (bounds, controls)
        };
        // 模型内部统一采样一次步态与相机，脚底、地台和投影不会使用不同帧的坐标。
        let destination = self.model.show(
            &mut preview,
            bounds,
            &look.pixels,
            look.slim,
            cape,
            self.pace,
            !self.paused,
            arriving,
        );
        // 正常预览与共享转场都在人物之后画动作条，避免放大时人物突然盖住原来可见的按钮。
        (destination, controls)
    }

    pub(super) fn tools(&mut self, ui: &Ui, controls: Rect) {
        // 动作条放在人物前方，直接继承往返转场传入的不透明度，亮色主题的图标也有玻璃保护。
        let floating = scene::active();
        if floating {
            scene::panel(ui, controls);
        } else {
            ui.painter().rect(
                controls,
                CORNER_RADIUS,
                PANEL.gamma_multiply(0.94),
                Stroke::new(1_f32, OUTLINE),
                StrokeKind::Inside,
            );
        }
        // 左半区选择动作和暂停，右半区调整镜头与背景。中间留出分隔线，窄视口等距收拢。
        let center = controls.center();
        let divider = if floating { TEXT.gamma_multiply(0.20) } else { OUTLINE };
        ui.painter().line_segment(
            [center - vec2(0., 9.), center + vec2(0., 9.)],
            Stroke::new(1_f32, divider),
        );
        let spacing = ((controls.width() - 16.) / 6.).max(0.);
        let side = spacing.min(if floating { controls.height() - 10. } else { 32. });
        let walking = self.pace == Pace::Walk;
        let running = self.pace == Pace::Run;
        // 角色模式下高亮表示正在检查纯色底；提示直接说明下一次点击的结果，不把当前场景写成山谷。
        let background = if !floating {
            tr("切换山谷或纯色背景")
        } else if crate::locale::english() {
            if self.plain { "Restore scene background" } else { "Use neutral background" }
        } else if self.plain {
            "恢复场景背景"
        } else {
            "切换为中性背景"
        };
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
                floating && self.paused,
            ),
            ("turn", tr("查看正面或背面"), false),
            ("focus", tr("复位视角 · 拖动旋转，滚轮缩放，右键平移"), false),
            ("mountain", background, if floating { self.plain } else { !self.plain }),
        ]
        .into_iter()
        .enumerate()
        {
            let group = if index < 3 { -4. } else { 4. };
            let x = (index as f32 - 2.5) * spacing + group;
            let slot = centered(center + vec2(x, 0.), side);
            // 按槽位保存启用反馈，播放与暂停换图标时不闪烁。内衬稍小于热区，窄窗也不粘连。
            if floating {
                let amount = liquid::ease(ui.ctx(), ui.id().with(("wardrobe-tool", index)), on);
                if amount > 0. {
                    ui.painter().rect_filled(
                        slot.shrink(1.),
                        CORNER_RADIUS,
                        MINT.gamma_multiply(0.15 * amount),
                    );
                }
            }
            let tone = match (on, floating) {
                (false, _) => Tone::Tab,
                (true, true) => Tone::Link,
                (true, false) => Tone::Active,
            };
            if btn(ui, slot, key, "", tip, tone).clicked() {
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
