//! 右上角的角色场景选择器。只在打开时请求小图，固定场地不改动全局背景或实例封面。
use super::*;

fn title(place: Option<Location>) -> &'static str {
    use Location::*;
    tr(match place {
        Some(Snow) => "极光雪村",
        Some(Mesa) => "峡谷工坊",
        Some(Airship) => "云海航线",
        Some(Blossom) => "樱花水阁",
        Some(Rift) => "熔岩星门",
        Some(Castle) => "白石王城",
        Some(Cape) => "月光海岬",
        Some(Harvest) => "麦田风车",
        Some(Harbor) => "雨后港湾",
        Some(Stars) => "星夜天文台",
        None => "本机背景",
    })
}

/// 候选图显示相同的近地构图。当前场景用金色勾标记，悬停只提亮边缘，不抢先解码大图。
fn tile(ui: &Ui, area: Rect, place: Location, active: bool, automatic: bool) -> bool {
    let name = title(Some(place));
    // 跟随时也能将当前图固定下来。用悬停提示区分这次操作和已经固定的选中态。
    let tip = match (active, automatic) {
        (true, true) => tr("固定当前场景"),
        (true, false) => "",
        _ => name,
    };
    let response = hit(ui, area, ("scene-option", place), tip);
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::RadioButton, ui.is_enabled(), active, name)
    });
    let heat = liquid::ease(
        ui.ctx(),
        response.id.with("edge"),
        response.hovered() || response.has_focus(),
    );
    let photo = place.plate().thumbnail(ui);
    let tile = area.shrink(liquid::feedback(ui, &response));
    let ratio = tile.aspect_ratio() / photo.aspect_ratio();
    let crop = vec2(ratio.min(1.), ratio.recip().min(1.));
    Image::new((photo.id(), tile.size()))
        .uv(Rect::from_center_size(pos2(0.5, 0.5), crop))
        .corner_radius(8)
        .paint_at(ui, tile);
    let edge = if active {
        Stroke::new(2_f32, GOLD)
    } else {
        Stroke::new(1_f32, Color32::from_white_alpha((40. + 200. * heat) as u8))
    };
    ui.painter().rect_stroke(tile, 8, edge, StrokeKind::Inside);
    if active {
        // 仅角标覆盖图片，不重复写标题。焦点环独立于勾选状态，方向键移动时仍然清楚。
        let mark = tile.right_top() + vec2(-14., 14.);
        ui.painter().circle_filled(mark, 9., GOLD);
        glyph(
            ui,
            "line-check",
            centered(mark, 14.),
            Color32::from_rgb(60, 35, 15),
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            tile.expand(2.),
            9,
            Stroke::new(1_f32, INK),
            StrokeKind::Outside,
        );
    }
    response.clicked()
}

/// 自动取景只有一个入口：随页面时跟随实例；选了全局背景后，点击即可回到那张图。
fn automatic(ui: &Ui, band: Rect, current: Option<Location>, global: bool, active: bool) -> bool {
    let (label, tip) = if global {
        (tr("随全局"), tr("使用全局背景"))
    } else {
        (tr("随实例"), tr("跟随当前实例切换场景"))
    };
    // 窄屏优先保留完整场地名。自动跟随可收成图标，悬停和读屏仍能区分两种跟随方式。
    let measure = |text: &str, size| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), face(size, true), INK)
            .size()
            .x
            .ceil()
    };
    let width = measure(label, 13.) + 36.;
    let compact = measure(title(current), 15.) + width + 6. > band.width();
    let button = band.with_min_x(band.right() - if compact { 32. } else { width });
    let response = hit(ui, button, "scene-auto", tip);
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::RadioButton, ui.is_enabled(), active, tip)
    });
    let color = if active { GOLD } else { QUIET };
    let hover = response.hovered() || response.has_focus();
    let frame = button.shrink(liquid::feedback(ui, &response));
    let fill = color.gamma_multiply(if active { 0.14 } else { 0.07 });
    let edge = color.gamma_multiply(if hover { 0.9 } else { 0.36 });
    ui.painter()
        .rect(frame, 8, fill, Stroke::new(1_f32, edge), StrokeKind::Inside);
    glyph(
        ui,
        "line-swap",
        centered(frame.left_center() + vec2(16., 0.), 14.),
        color,
    );
    if !compact {
        line(
            ui,
            frame.with_min_x(frame.left() + 27.),
            label,
            13.,
            true,
            color,
            Align::Min,
        );
    }
    middle_line(
        ui,
        band.with_max_x(button.left() - 8.),
        title(current),
        15.,
        true,
        INK,
    );
    response.clicked()
}

/// 拖动只缩放已缓存的角色、道具和接触阴影，不改变界面的 DPI 或游戏内的身高。
fn size_slider(ui: &Ui, area: Rect, value: &mut i8) -> bool {
    let label = tr("人物大小");
    let hint = tr("拖动调整人物大小，双击还原");
    let icon = centered(area.left_center() + vec2(9., 0.), 18.);
    glyph(ui, "line-height", icon, QUIET);
    ui.interact(icon, ui.id().with("scale-label"), Sense::hover())
        .on_hover_text(label);

    // 同一个热区接收点按、双击与拖拽。原生只接收拖拽的滑块收不到双击，还原不再依赖拖动速度。
    let bar = area
        .with_min_x(area.left() + 23.)
        .with_max_x(area.right() - 48.);
    let rail = bar.shrink2(vec2(8., 0.)).x_range();
    let mut response = ui
        .interact(bar, ui.id().with("player-scale"), Sense::click_and_drag())
        .on_hover_cursor(CursorIcon::ResizeHorizontal)
        .on_hover_text(hint);
    let before = *value;
    let held =
        response.is_pointer_button_down_on() && ui.input(|input| input.pointer.primary_down());
    let limit = f32::from(SCALE_LIMIT);
    // egui 的双击计时跨控件共享。必须两次都点在这条滑轨的相邻位置，快速展开面板后点滑轨仍能调节。
    let reset = response.clicked_by(PointerButton::Primary)
        && response.interact_pointer_pos().is_some_and(|pos| {
            let now = ui.input(|input| input.time);
            let (delay, distance) = ui.ctx().options(|opts| {
                (
                    opts.input_options.max_double_click_delay,
                    opts.input_options.max_click_dist,
                )
            });
            let key = response.id.with("last-scale-click");
            ui.ctx().data_mut(|data| {
                let previous = data.get_temp::<(f64, Pos2)>(key);
                let twice = previous.is_some_and(|(time, point)| {
                    now > time && now - time <= delay && point.distance(pos) <= distance
                });
                if twice {
                    data.remove::<(f64, Pos2)>(key);
                } else {
                    data.insert_temp(key, (now, pos));
                }
                twice
            })
        });
    if reset {
        *value = 0;
    } else if (held || response.drag_stopped() || response.clicked())
        && let Some(pointer) = response.interact_pointer_pos()
    {
        // 超出滑轨仍跟随按下时的指针，松手时把最后一个位置限制在允许范围内。
        *value = egui::remap_clamp(pointer.x, rail, -limit..=limit).round() as i8;
    } else if response.has_focus() {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                EventFilter {
                    horizontal_arrows: true,
                    ..Default::default()
                },
            );
        });
        ui.input_mut(|input| {
            if input.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                *value = (*value - 1).max(-SCALE_LIMIT);
            } else if input.consume_key(Modifiers::NONE, Key::ArrowRight) {
                *value = (*value + 1).min(SCALE_LIMIT);
            }
        });
    }
    if *value != before {
        response.mark_changed();
    }
    response.widget_info(|| WidgetInfo::slider(ui.is_enabled(), 100. + f64::from(*value), label));

    // 中点短刻度表示当前机位的推荐身高。滑轨和金色的圆钮保持独立于全局主题的对比度。
    let painter = ui.painter();
    let center = bar.center().y;
    let knob = pos2(egui::remap(f32::from(*value), -limit..=limit, rail), center);
    painter.hline(rail, center, Stroke::new(4_f32, glass(104, 135, 170, 165)));
    painter.hline(rail.min..=knob.x, center, Stroke::new(4_f32, GOLD));
    painter.vline(
        bar.center().x,
        center - 4. ..=center + 4.,
        Stroke::new(1.5_f32, QUIET),
    );
    let active = held || response.hovered() || response.has_focus();
    painter.circle_filled(knob, if active { 7.5 } else { 6.5 }, GOLD);
    if response.has_focus() {
        painter.circle_stroke(knob, 10., Stroke::new(1.5_f32, INK));
    }
    let percent = format!("{}%", 100 + *value);
    line(
        ui,
        area.with_min_x(bar.right()),
        &percent,
        14.,
        false,
        INK,
        Align::Max,
    );
    held
}

impl Launcher {
    pub(in crate::app) fn scene_picker(&mut self, ui: &Ui, button: &Response, bar: Rect) {
        // 面板只占右侧，自上而下为当前场地、两列实拍缩略图和人物大小。
        // 矮窗先压缩照片高度，宽度仍足以容纳英文与百分比。
        let screen = ui.ctx().content_rect();
        let free = screen.bottom() - bar.bottom() - 16.;
        let gap = 8.;
        let rows = Location::ALL.len().div_ceil(2) as f32;
        // 竖屏按可用窗宽收窄整列，调节身高时不会像固定 296 点的面板那样遮住半个人。
        let width = (screen.width() * 0.14 - 27.).round().clamp(76., 132.);
        let height = ((free - 104. - (rows - 1.) * gap) / rows)
            .floor()
            .clamp(34., (width / 1.6).round());
        let content = vec2(width * 2. + gap, height * rows + gap * (rows - 1.) + 78.);
        let anchor = bar.with_max_x(bar.right() - 16.);
        let frame = Frame::popup(ui.style())
            .inner_margin(12)
            .corner_radius(15)
            .fill(glass(10, 25, 47, 249))
            .stroke(Stroke::new(1_f32, glass(171, 207, 245, 87)));
        // 关闭弹层或按 Esc 时丢掉未提交的拖动，不在下次打开时覆盖已保存的比例。
        let draft = self.sidebar.player_scale.take();
        Popup::from_toggle_button_response(button)
            .anchor(anchor)
            .align(RectAlign::BOTTOM_END)
            .align_alternatives(&[])
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .width(content.x)
            .frame(frame)
            .show(|ui| {
                let (area, _) = ui.allocate_exact_size(content, Sense::hover());
                let current = self.current_place(ui);
                let look = &self.lib.activity().look;
                let mut choice = look.scene;
                let mut scale = draft
                    .unwrap_or(look.player_scale)
                    .clamp(-SCALE_LIMIT, SCALE_LIMIT);
                let header = area.with_max_y(area.top() + 28.);
                if automatic(ui, header, current, look.backdrop != 0, choice.is_none()) {
                    choice = None;
                    ui.close();
                }
                for (index, &place) in Location::ALL.iter().enumerate() {
                    let left = area.left() + (index % 2) as f32 * (width + gap);
                    let top = header.bottom() + 10. + (index / 2) as f32 * (height + gap);
                    if tile(
                        ui,
                        rect(left, top, width, height),
                        place,
                        current == Some(place),
                        look.scene.is_none(),
                    ) {
                        // 点中自动分配出的当前图也能固定它，之后换实例不会跟着变。
                        choice = Some(place);
                        ui.close();
                    }
                }
                let slider = area.with_min_y(area.bottom() - 30.);
                if size_slider(ui, slider, &mut scale) {
                    // 标题栏绘制在正文之后，数值变化才重排一次，使角色与滑钮在同一帧移动。
                    self.sidebar.player_scale = Some(scale);
                    if draft.unwrap_or(look.player_scale) != scale {
                        ui.ctx().request_discard("更新人物预览比例");
                    }
                } else if choice != look.scene || scale != look.player_scale {
                    // 复用配置的原子写入和失败提示，只改两项角色偏好，保留本机图片与界面缩放。
                    let result = self.lib.change_activity(|prefs| {
                        prefs.look.scene = choice;
                        prefs.look.player_scale = scale;
                    });
                    self.report(result);
                    ui.ctx().request_discard("应用角色场景偏好");
                }
            });
    }
}
