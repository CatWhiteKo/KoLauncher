//! 角色场景的工作区材质。风景只在窗口中取一次景，面板透出的也是它所在位置的同一片光。
use super::*;

// 与首页浮层使用相同的白字、次要文字和金色标记。这里的颜色只放在深色照片上，不随表单反色。
pub(crate) const INK: Color32 = Color32::from_rgb(245, 249, 255);
pub(crate) const QUIET: Color32 = Color32::from_rgb(195, 215, 237);
pub(crate) const GOLD: Color32 = Color32::from_rgb(255, 203, 119);
pub(crate) const SUN: Color32 = Color32::from_rgb(255, 198, 117);
pub(crate) const HONEY: Color32 = Color32::from_rgb(69, 38, 14);
pub(crate) const RADIUS: CornerRadius = CornerRadius::same(16);

/// 只借用本帧的纹理编号和相机映射，不复制照片，也不延长上一场景的显存寿命。
#[derive(Clone, Copy)]
pub(crate) struct Frost {
    pub bounds: Rect,
    pub uv: Rect,
    pub picture: TextureId,
    // 原片大小只供小窗预览取景，不能把已经适配主窗口的超宽投影再压进显示器。
    pub size: Vec2,
    pub soft: TextureId,
    // 超宽屏只拉伸两侧。第一项是投影到窗口的位置，第二项是照片中的原始位置。
    pub columns: [(f32, f32); 8],
    pub opacity: f32,
}

thread_local! {
    // 与主题色板同一周期。所有页面持有同一个布局快照，切换偏好时不会出现半帧新旧混排。
    static ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static BACKDROP: std::cell::Cell<Option<Frost>> = const { std::cell::Cell::new(None) };
}

pub(super) fn begin_pass(enabled: bool) {
    ACTIVE.set(enabled);
    BACKDROP.set(None);
}

pub(crate) fn active() -> bool {
    ACTIVE.get()
}

/// 仅在真实工作区绘制风景后登记，首页、离屏返程取景和独立弹层不创建任何背景副本。
pub(crate) fn mount(frost: Frost) {
    BACKDROP.set(Some(frost));
}

/// 窄窗和矮窗先让出页边距，不挤占表单宽度或缩小按钮热区。
pub(crate) fn gutter(area: Rect) -> f32 {
    (area.width() * 0.02)
        .min(area.height() * 0.033)
        .round()
        .clamp(10., 26.)
}

impl Frost {
    /// 用面板四边在原图中的真实坐标取样。普通窗口只发一个圆角图元，窗口改变大小时不生成位图。
    fn paint(self, ui: &Ui, area: Rect, radius: CornerRadius, texture: TextureId) {
        let top_left = (area.min - self.bounds.min) / self.bounds.size();
        let bottom_right = (area.max - self.bounds.min) / self.bounds.size();
        // 把用户的压暗量乘进这一张图的采样颜色，换景时随照片一起淡出。
        // 已经压暗的全景只从底层透出，不再给它叠一次完整的黑色遮罩。
        let tint = Color32::from_gray(255 - theme::dimming(ui)).gamma_multiply(self.opacity);
        let draw = |clip: Rect, start: f32, end: f32| {
            let crop = Rect::from_min_max(
                self.uv.lerp_inside(vec2(start, top_left.y)),
                self.uv.lerp_inside(vec2(end, bottom_right.y)),
            );
            ui.painter()
                .with_clip_rect(clip)
                .add(epaint::RectShape::filled(area, radius, tint).with_texture(texture, crop));
        };
        if self.columns[1].0 == self.columns[1].1 {
            draw(area, top_left.x, bottom_right.x);
        } else {
            // 每段只裁剪绘制范围，不裁圆角本身。左右延展区仍沿用首页镜头，不会在玻璃边缘错开山脊。
            for pair in self.columns.windows(2) {
                let [(left, from), (right, to)] = [pair[0], pair[1]];
                if right <= top_left.x || left >= bottom_right.x {
                    continue;
                }
                let clip = self
                    .bounds
                    .with_min_x(self.bounds.left() + self.bounds.width() * left)
                    .with_max_x(self.bounds.left() + self.bounds.width() * right);
                let project = |value: f32| from + (value - left) * (to - from) / (right - left);
                draw(clip, project(top_left.x), project(bottom_right.x));
            }
        }
    }
}

/// 设置页显示器展示当前场地，按模拟游戏窗口的实际宽高比居中取景，不引入另一张插画。
pub(crate) fn preview(ui: &Ui, area: Rect) -> bool {
    let Some(frost) = BACKDROP.get() else {
        return false;
    };
    let span = area.size() / frost.size;
    let crop = Rect::from_center_size(pos2(0.5, 0.5), span / span.max_elem());
    ui.painter()
        .image(frost.picture, area, crop, Color32::WHITE);
    true
}

/// 外缘只留一层轮廓。与窗口阴影、弹出菜单分开，滚动或打开下拉框不会透出底下的字。
pub(crate) fn edge(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgba_unmultiplied(186, 216, 255, 58)
    } else {
        Color32::from_white_alpha(188)
    }
}

/// 浮动工作区只在文字后方柔焦，空白仍是原场景。保留用户主题色相，浅色使用独立的乳白衬底。
pub(crate) fn panel(ui: &Ui, area: Rect) {
    if !area.is_positive() || !ui.is_rect_visible(area) {
        return;
    }
    if let Some(frost) = BACKDROP.get() {
        // 留少许原片细节，让轮廓透进玻璃，但不让雪花和灯点与正文抢占焦点。
        let glass = Frost {
            opacity: frost.opacity * 0.89,
            ..frost
        };
        glass.paint(ui, area, RADIUS, glass.soft);
    }
    let dark = ui.visuals().dark_mode;
    let fill = if dark { BG } else { SURFACE };
    ui.painter().rect(
        area,
        RADIUS,
        fill.gamma_multiply(if dark { 0.72 } else { 0.86 }),
        Stroke::new(1_f32, edge(ui)),
        StrokeKind::Inside,
    );
}

/// 玻璃内部只分出一层轻薄的阅读区。经典模式原样返回实色，弹窗继续单独遮住后面的内容。
pub(crate) fn inset(ui: &Ui) -> Color32 {
    if !active() {
        SURFACE
    } else if ui.visuals().dark_mode {
        // 正文旁的分组比大面板略亮，保留灯光透出的冷暖变化。
        Color32::from_white_alpha(13)
    } else {
        Color32::from_white_alpha(130)
    }
}

/// 所有分段选项共用一条薄轨道。选中块单独移动，底线不会因按钮数量而变粗。
pub(crate) fn track(ui: &Ui, area: Rect, classic: Color32) {
    if active() {
        ui.painter().rect(
            area,
            CORNER_RADIUS,
            TEXT.gamma_multiply(0.04),
            Stroke::new(1_f32, TEXT.gamma_multiply(0.14)),
            StrokeKind::Inside,
        );
    } else {
        ui.painter().rect_filled(area, CORNER_RADIUS, classic);
    }
}

/// 滑块和普通单选共享强调色。导航下划线等自有色值直接保留。
pub(crate) fn segment(color: Color32) -> Color32 {
    if active() && (color == SELECTED || color == ACCENT_FILL) {
        MINT.gamma_multiply(0.16)
    } else {
        color
    }
}

/// 版本标题从玻璃中透出正后方的原片。不复制整幅图，也不在同一页使用另一处无关的风景。
pub(crate) fn vista(ui: &Ui, area: Rect) {
    if let Some(frost) = BACKDROP.get() {
        frost.paint(ui, area, CORNER_RADIUS, frost.picture);
    }
    super::postcard_shade(ui, area);
}

/// 服务端待机区的右侧留一扇清晰的景窗。正文仍在左侧，浅色主题也保持自己的前景和底色。
pub(crate) fn outlook(ui: &Ui, area: Rect) {
    let Some(frost) = BACKDROP.get() else {
        return;
    };
    if !area.is_positive() || !ui.is_rect_visible(area) {
        return;
    }
    // 沿用主画布机位而不是再放一张服务端封面，换景过程中随主照片同步退焦。
    frost.paint(ui, area, CORNER_RADIUS, frost.picture);
    let mask = texture(ui.ctx(), "server-scene-outlook", || {
        let mut pixels = ColorImage::filled([96, 64], Color32::TRANSPARENT);
        for row in 0..64 {
            let height = row as f32 / 63.;
            for column in 0..96 {
                // 标题和启动键后方收光，右上角只在目录和更多操作附近恢复一小块遮罩。
                let horizontal = column as f32 / 95.;
                let step = ((horizontal - 0.38) / 0.55).clamp(0., 1.);
                let side = 0.86 - 0.75 * step * step * (3. - 2. * step);
                let controls = 0.66 * horizontal.powi(4) * (1. - height).powi(4);
                let alpha = 1. - (1. - side) * (1. - controls);
                pixels[(column, row)] = Color32::from_white_alpha((255. * alpha).round() as u8);
            }
        }
        pixels
    });
    // 渐变只缓存覆盖度；换主题时按当前色板着色，图片中的方块和光线不会跟着反色。
    let base = if ui.visuals().dark_mode { BG } else { SURFACE };
    Image::new((mask.id(), area.size()))
        .tint(theme::resolve(base).gamma_multiply(frost.opacity))
        .corner_radius(CORNER_RADIUS)
        .paint_at(ui, area);
}

/// 普通页面用原实色底板，角色布局才从同一张场景中取出柔焦。对话框和滚动遮罩不走这条路径。
pub(crate) fn surface(ui: &Ui, area: Rect) {
    if active() {
        panel(ui, area);
    } else {
        ui.painter().rect_filled(area, CORNER_RADIUS, SURFACE);
    }
}

/// 侧栏与首页实例行采用同一种半透明选框。金色短线与边缘相切，不占用文字或图标的排版宽度。
pub(crate) fn marker(area: Rect, light: bool, amount: f32) -> (Shape, Shape) {
    let (fill, edge, accent) = if light {
        (
            Color32::from_rgba_unmultiplied(71, 121, 199, 36),
            Color32::from_rgba_unmultiplied(65, 110, 182, 62),
            MINT,
        )
    } else {
        (
            Color32::from_rgba_unmultiplied(136, 183, 232, 49),
            Color32::from_rgba_unmultiplied(180, 210, 255, 68),
            GOLD,
        )
    };
    let base = Shape::rect_filled(area, CORNER_RADIUS, fill.gamma_multiply(amount));
    let stroke = Shape::rect_stroke(
        area,
        CORNER_RADIUS,
        Stroke::new(1_f32, edge.gamma_multiply(amount)),
        StrokeKind::Inside,
    );
    let height = (area.height() * 0.56).min(32.) * amount;
    let strip = Rect::from_center_size(area.left_center() + vec2(1.5, 0.), vec2(3., height));
    let indicator = Shape::rect_filled(strip, 2, accent.gamma_multiply(amount));
    (base, Shape::Vec(vec![stroke, indicator]))
}

pub(crate) fn selected(ui: &Ui, area: Rect, amount: f32) {
    if amount > 0. && ui.is_rect_visible(area) {
        let (base, edge) = marker(area, !ui.visuals().dark_mode, amount);
        ui.painter().add(base);
        ui.painter().add(edge);
    }
}
