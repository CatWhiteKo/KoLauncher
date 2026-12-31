//! 角色场景是实例库的第二种排版，沿用原来的选中目标、账号中心和启动状态机。
mod backdrop;
mod picker;
mod surround;
mod terrain;

use super::*;
use crate::app::wardrobe::model::SceneStep;
pub(super) use backdrop::Backdrop;
pub(super) use terrain::block;

// 场景中的白字和金色由所有工作区共用，放在照片上的颜色不受表单明暗主题影响。
pub(super) use crate::design::scene::{GOLD, INK, QUIET};
// 相对每个机位的推荐比例双向微调，控件与布局使用相同边界。
const SCALE_LIMIT: i8 = 25;
pub(super) fn glass(red: u8, green: u8, blue: u8, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(red, green, blue, alpha)
}

/// 每处实拍机位分别校准脚下地平面与角色视高。数值按画面比例给出，和系统 DPI 无关。
#[derive(Clone, Copy, Default)]
struct Framing {
    center: f32,
    floor: f32,
    height: f32,
    reach: Vec2,
}

impl Framing {
    fn new(scene: CharacterScene, reach: Vec2, measured: Option<(f32, f32)>) -> Self {
        use CharacterScene::{BuiltIn, Local};
        use Location::*;
        // 中心尽量靠近画面中线。列车和城堡在右，给车头、塔楼多留一点空间。
        let (center, floor, height) = match scene {
            // 俯仰和眼高已标定的镜头由三维投影提供脚底与身高，不再另存一套人物百分比。
            BuiltIn(place @ (Snow | Mesa)) => {
                let Some((floor, height)) = measured else {
                    return Self::default();
                };
                // 雪村留白较多，以机位测出的鞋底为锚点放大角色和灯光，保持脚印与雪道相接。
                // 只改雪村的推荐构图，不挪动工坊相机，也不覆盖用户在滑轨上保存的微调值。
                if place == Snow {
                    (0.5, floor, height * 1.18)
                } else {
                    (0.492, floor, height)
                }
            }
            // 跳跃的高度不算入身高，鞋底离岛面留出一段空隙，影子仍投在草地上。
            BuiltIn(Airship) => (0.465, 0.746, 0.470),
            BuiltIn(Blossom) => (0.493, 0.880, 0.517),
            BuiltIn(Rift) => (0.512, 0.889, 0.517),
            BuiltIn(Castle) => (0.482, 0.860, 0.499),
            BuiltIn(Cape) => (0.481, 0.874, 0.492),
            BuiltIn(Harvest) => (0.500, 0.870, 0.505),
            BuiltIn(Harbor) => (0.496, 0.858, 0.497),
            BuiltIn(Stars) => (0.493, 0.869, 0.524),
            Local(_) => (0.500, 0.850, 0.515),
        };
        Self {
            center,
            floor,
            height,
            reach,
        }
    }

    /// 先求换景时的自然身高，再绕脚下锚点应用用户比例。动画中拖动滑轨也立即生效。
    fn scaled(mut self, scale: i8) -> Self {
        self.height *= 1. + f32::from(scale.clamp(-SCALE_LIMIT, SCALE_LIMIT)) * 0.01;
        self
    }
}

/// 先为标题栏、工具和启动键留位置。角色在常规窗口居中，窄屏时向空白一侧让开实例栏。
struct Layout {
    rail: Rect,
    launch: Rect,
    tools: Rect,
    head: Pos2,
    height: f32,
}

impl Layout {
    fn new(
        ui: &Ui,
        area: Rect,
        count: usize,
        searching: bool,
        separate_account: bool,
        framing: Framing,
    ) -> Self {
        let width = area.width();
        let height = area.height();
        let inset = (width * 0.021).clamp(13., 46.);
        let bottom = area.bottom() - (height * 0.044).clamp(16., 52.);
        let button = vec2(
            (width * 0.167).clamp(164., 246.),
            (height * 0.081).clamp(46., 74.),
        );
        let corner = pos2(area.right() - (width * 0.028).clamp(16., 60.), bottom);
        let launch = Rect::from_min_max(corner - button, corner);
        let tool = (height * 0.054).clamp(35., 49.);
        let tools = rect(
            area.left() + inset + 4.,
            bottom - (tool + button.y) * 0.5,
            4. * tool + 3. * (tool * 0.23).round(),
            tool,
        );
        // 少量实例居中，超过五个滚动。搜索展开后先使用上下留白，矮窗再缩小滚动视口。
        let step = IndexStyle::Character.step(ui);
        let rail_width = if width < 930. {
            (width * 0.25).clamp(177., 210.)
        } else {
            (width * 0.1885).clamp(210., 295.)
        };
        let top = area.top() + 56.;
        let end = tools.top() - 11.;
        let header = index::scene_header(searching);
        let capacity = (end - top - header).max(1.);
        let wanted = count.clamp(1, 5) as f32;
        let rows = (capacity / step).floor().clamp(1., wanted);
        let band = header + (rows * step).min(capacity);
        // 标题平时按收起高度居中。展开时先向下借空间，避免输入过程中标题和放大镜来回跳动。
        let origin = area.center().y - (index::scene_header(false) + wanted * step) * 0.5;
        let start = origin.clamp(top, (end - band).max(top));
        let rail = rect(area.left() + inset, start, rail_width, band);
        // 先排完实例栏和启动按钮，再按实际道具外沿为人物留出舞台。竖屏优先缩小而不裁人。
        let left = if count == 0 {
            area.left() + inset
        } else {
            rail.right()
        };
        let available = (area.right() - left - 24.).max(72.);
        // 窄高窗先按窗宽限制默认身高，再按当前手持物的左右伸展量让位。无道具时不预留整把剑的宽度。
        let reach = framing.reach;
        let mut size = (height.min(width * 0.86) * framing.height)
            .min(available / (reach.x + reach.y).max(1.));
        let center = |size: f32| {
            (area.left() + width * framing.center)
                .max(left + 12. + size * reach.x)
                .min(area.right() - 12. - size * reach.y)
        };
        let mut floor = area.top() + height * framing.floor;
        // 窄窗中脚尖横向接近启动区时提前、连续地让位。不能在换景跨过边界的一帧突然抬高整个人。
        let distance = launch.left() - 12. - (center(size) + size * 0.23);
        let clearance = SceneStep::ease((distance / 24.).clamp(0., 1.));
        let gap = if separate_account { 52. } else { 12. };
        floor = egui::lerp(floor.min(launch.top() - gap)..=floor, clearance);
        // 头顶昵称牌从标题拖动区域下方开始。极矮窗口优先压缩角色与昵称间距。
        size = size.min((floor - area.top() - 95.).max(48.));
        let head = pos2(center(size), floor - size);
        Self {
            rail,
            launch,
            tools,
            head,
            height: size,
        }
    }

    /// 导入和休眠状态都只有一格，绘制与柔焦从同一个工具栏起点计算。
    fn first_tool(&self) -> Rect {
        self.tools
            .with_max_x(self.tools.left() + self.tools.height())
    }

    /// 启动身份和右下角衬底共用实际标签边界，避免额外留出一块没有内容的暗色区域。
    fn binding(&self) -> Rect {
        rect(
            self.launch.left(),
            self.launch.top() - 40.,
            self.launch.width(),
            30.,
        )
    }

    /// 昵称牌跟随真实账号名测宽，超长时保留首尾。角色与昵称只处理一次打开请求。
    fn nameplate(&self, ui: &Ui, area: Rect, account: &Account) -> bool {
        let title = &account.name;
        let span = ui
            .painter()
            .layout_no_wrap(title.clone(), face(16., true), INK)
            .size()
            .x;
        let available =
            2. * (area.right() - self.head.x - 12.).min(self.head.x - self.rail.right() - 4.);
        let width = (span.ceil() + 55.).min(available.clamp(112., 284.));
        let top = (self.head.y - 34. - (self.height * 0.064).clamp(12., 32.)).max(area.top() + 52.);
        let tag = rect(self.head.x - width * 0.5, top, width, 34.);
        let tip = format!("{} · {}", title, tr("账号中心与角色衣柜"));
        let response = hit(ui, tag, ("player-name", &account.uuid), &tip);
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), title));
        let heat = liquid::ease(
            ui.ctx(),
            response.id.with("hover"),
            response.hovered() || response.has_focus(),
        );
        let base = tag.shrink(liquid::feedback(ui, &response));
        let edge = liquid::mix(glass(169, 211, 255, 87), INK, heat);
        ui.painter().rect(
            base,
            8,
            glass(7, 22, 44, 213),
            Stroke::new(1_f32, edge),
            StrokeKind::Inside,
        );
        let arrow = base.center_bottom();
        ui.painter().add(Shape::convex_polygon(
            vec![
                arrow - vec2(6., 0.),
                arrow + vec2(6., 0.),
                arrow + vec2(0., 6.),
            ],
            glass(7, 22, 44, 213),
            Stroke::NONE,
        ));
        middle_line(
            ui,
            tag.with_min_x(tag.left() + 15.)
                .with_max_x(tag.right() - 34.),
            title,
            16.,
            true,
            INK,
        );
        glyph(
            ui,
            "line-swap",
            centered(tag.right_center() - vec2(21., 0.), 16.),
            INK,
        );
        response.clicked()
    }
}

/// 悬浮图标不引入额外说明文字；鼠标提示、读屏名称和键盘焦点使用同一个响应对象。
pub(super) fn tool(ui: &Ui, area: Rect, key: &str, tip: &str, boxed: bool) -> Response {
    let response = hit(ui, area, ("character-tool", key), tip);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), tip));
    let heat = liquid::ease(
        ui.ctx(),
        response.id.with("hover"),
        response.hovered() || response.has_focus(),
    );
    let down = liquid::feedback(ui, &response);
    if boxed || heat > 0. {
        let base = if boxed { 31. } else { 0. };
        let edge = if response.has_focus() {
            INK
        } else {
            glass(210, 231, 255, (base * 1.3 + 54. * heat) as u8)
        };
        ui.painter().rect(
            area.shrink(down),
            10,
            glass(139, 188, 240, (base + 44. * heat) as u8),
            Stroke::new(1_f32, edge),
            StrokeKind::Inside,
        );
    }
    let size = if boxed { area.width() * 0.5 } else { 20. };
    glyph(ui, key, centered(area.center(), size + heat - down), INK);
    response
}

/// 角色页的主操作使用单色暖金底。悬停和按下只改变明度，不挪动图标、文字或命中框。
pub(super) fn launch(ui: &Ui, area: Rect, key: &str, text: &str, tip: &str) -> Response {
    let response = hit(ui, area, ("character-launch", key, text), tip);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), text));
    let heat = liquid::ease(
        ui.ctx(),
        response.id.with("hover"),
        response.hovered() || response.has_focus(),
    );
    // 不叠加厚底、投影和高光纹理。关闭动效后仍用即时变色反馈鼠标按下的状态。
    let press = if ui.style().animation_time > 0. {
        liquid::feedback(ui, &response)
    } else if response.enabled() && response.is_pointer_button_down_on() {
        1.
    } else {
        0.
    };
    let base = scene::SUN;
    let hover = liquid::mix(base, Color32::from_rgb(255, 215, 149), heat);
    let fill = liquid::mix(hover, Color32::from_rgb(241, 173, 91), press);
    ui.painter().rect_filled(area, 11, fill);
    if response.has_focus() {
        ui.painter().rect_stroke(
            area.expand(3.),
            14,
            Stroke::new(2_f32, INK),
            StrokeKind::Outside,
        );
    }
    // 英文或唤醒动作较长时先缩小字号，再收起装饰图标，不把完整操作名称挤出按钮。
    let dark = scene::HONEY;
    let mut size = (area.height() * 0.34).clamp(16., 23.);
    let measure = |size| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), face(size, true), dark)
            .size()
            .x
    };
    let width = (area.width() - 24.).max(1.);
    if measure(size) + size + 11. > width {
        size = size.min(17.);
    }
    let span = measure(size).ceil();
    let key = if key == "play" { "line-play" } else { key };
    let mut label = area.shrink2(vec2(10., 0.));
    if !key.is_empty() && span + size + 10. <= width {
        let start = area.center().x - (span + size + 10.) * 0.5;
        glyph(
            ui,
            key,
            centered(pos2(start + size * 0.5, area.center().y), size + 2.),
            dark,
        );
        label = rect(start + size + 10., area.top(), span + 1., area.height());
    }
    line(ui, label, text, size, true, dark, Align::Center);
    response
}

impl Launcher {
    /// 左下角工具沿用右键菜单的动作和休眠限制。更多菜单额外提供实时日志，不重复其他三个图标。
    fn character_tools(&mut self, ui: &mut Ui, area: Rect, item: &Instance) {
        let size = area.height();
        let step = (area.width() - size) / 3.;
        let position = |index| rect(area.left() + step * index, area.top(), size, size);
        if !item.sleeping() {
            for (index, (action, icon, title)) in [
                (Action::Mods, "line-mods", tr("模组管理")),
                (Action::Folder, "line-folder", tr("游戏目录")),
                (Action::Settings, "line-sliders", tr("实例设置")),
            ]
            .into_iter()
            .enumerate()
            {
                let button = position(index as f32);
                let mut slot = ui.new_child(UiBuilder::new().id_salt(icon).max_rect(button));
                if !self.allowed(item, action) {
                    slot.disable();
                }
                let response = tool(&slot, button, icon, title, true);
                // 整张首页只用于返程取景时，不要把临时禁用误报为实例正忙。
                if ui.is_enabled()
                    && response
                        .on_disabled_hover_text(tr("实例或相关任务正在使用中"))
                        .clicked()
                {
                    self.perform(item, action);
                }
            }
        }
        let more = position(if item.sleeping() { 0. } else { 3. });
        let response = tool(ui, more, "line-more", tr("更多实例操作"), true);
        if !ui.is_enabled() {
            return;
        }
        Popup::menu(&response).show(|ui| {
            if let Some(action) = self.instance_menu(ui, item, ShelfMenu::More) {
                self.perform(item, action);
            }
        });
    }

    /// 返回前在独立图层排一次真实首页。沿用实例栏的滚动位置，但不接收点击、滚轮或快捷键。
    pub(in crate::app) fn prepare_home_return(&mut self, ui: &mut Ui, area: Rect) {
        let Some(account) = self.lib.accounts.first() else {
            return;
        };
        let skin = self.wardrobe.home_skin(account);
        if !self.sidebar.expedition.needs_home(ui, area, skin) {
            return;
        }
        // 取景与正在显示的账号页分层，透明顶栏也用独立的控件标识，不占用真正的返回按钮。
        let layer = LayerId::new(Order::Background, ui.id().with("return-home"));
        let mut home = ui.new_child(
            UiBuilder::new()
                .id_salt("workspace")
                .layer_id(layer)
                .max_rect(area)
                .disabled(),
        );
        home.shrink_clip_rect(area);
        home.set_opacity(1.);
        if let Some(controls) = self.character_home(&mut home, area) {
            self.mast(&mut home, area, area, area.left(), None, true);
            self.sidebar.expedition.record_home(&home, area, controls);
        }
        // 图元只交给共享角色按进度重放，不能再由窗口在账号页上方整层叠画一次。
        ui.ctx()
            .graphics_mut(|layers| *layers.entry(layer) = Default::default());
    }

    /// 点击或返回取景时只交接控件起点。风景留在同一个镜头里，等标题栏也画好再取控件。
    pub(in crate::app) fn character_home(&mut self, ui: &mut Ui, area: Rect) -> Option<usize> {
        // 场景从窗口顶边铺到任务条上方。记录人物之后的画笔位置，投影、灯光与姿势由骨架接续。
        let mark = |ui: &Ui| {
            ui.ctx().graphics(|layers| {
                layers
                    .get(ui.layer_id())
                    .map_or(0, |list| list.next_idx().0)
            })
        };
        // 无原生前帧时工作区只淡入前景。底片、收光和用户压暗量用独立的全亮度画笔，不能跟着变暗。
        let foreground = ui.opacity();
        ui.set_opacity(1.);
        let background = ui.painter().clone();
        // 和其他页面一样按完整窗口取景。下载条或短提示只遮住底部，不让整片山景被重新缩放。
        let (step, crop) = self.paint_scene(ui, area);
        let surround = background.add(Shape::Noop);
        theme::shade(ui, area, CornerRadius::ZERO);
        ui.set_opacity(foreground);
        // 快捷键也在本帧完整绘制后再离开，避免切页时只剩一帧没有衬底的原片。
        let add = self.library_keys(ui)
            && ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::N));
        if self.lib.instances.is_empty()
            && self.library_keys(ui)
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F5))
        {
            self.refresh_instances(ui.ctx());
        }
        let count = self.lib.instances.len();
        let searching = self.sidebar.scene_search || !self.filter.is_empty();
        let separate = self
            .lib
            .instance(&self.current)
            .is_some_and(|item| self.separate_account(item));
        // 昵称和皮肤从同一个当前账号取得，绝不把试穿草稿或上个账号的披风混进场景。
        let returning = self.sidebar.expedition.returning();
        let player = self.lib.accounts.first().map(|account| {
            let skin = self.wardrobe.home_skin(account);
            let model = self.sidebar.expedition.prepare(ui, skin, step);
            (account, model)
        });
        let scale = self
            .sidebar
            .player_scale
            .unwrap_or(self.lib.activity().look.player_scale);
        let reach = player
            .as_ref()
            .map_or(Vec2::ZERO, |(_, model)| model.reach());
        let measured = player.as_ref().and_then(|(_, model)| model.framing(crop));
        let target = Framing::new(step.scene, reach, measured);
        let framing = self.sidebar.backdrop.framing(target, step.amount);
        let layout = Layout::new(ui, area, count, searching, separate, framing.scaled(scale));
        let entrance = player.and_then(|(account, model)| {
            let id = ui.id().with(("scene-player", &account.uuid));
            let portrait = model.place(layout.head, layout.height);
            let player = !returning && portrait.paint(ui, id);
            let tools = mark(ui);
            let tag = layout.nameplate(ui, area, account);
            // 返程与正常首页共用同一布局，不造一次虚假的点击，也不把昵称牌绘制到角色层。
            if returning {
                return Some(tools);
            }
            // 实例列表可能在点击时要求重排。只跨同一帧、同一账号传递点击意图，旧画笔内容不跨轮保留。
            let clicked = player || tag;
            let requested = if clicked || ui.ctx().current_pass_index() != 0 {
                let frame = ui.ctx().cumulative_frame_nr();
                let request = id.with("enter-wardrobe");
                ui.ctx().data_mut(|data| {
                    if clicked {
                        data.insert_temp(request, frame);
                    }
                    data.get_temp::<u64>(request) == Some(frame)
                })
            } else {
                false
            };
            requested.then_some(tools)
        });
        // 松开鼠标的这一帧也画完整首页。否则实例栏和启动键会先消失一帧，再突然出现在转场里。
        self.character_controls(ui, area, step.scene, &layout, separate);
        // 用本帧最终布局回填边缘柔焦。往返衣柜时只交接几何光区，透明壁纸也不会叠两次。
        let frame = self.scene_surround(ui, area, &layout, searching, separate);
        self.sidebar.backdrop.home = Some(frame);
        let veil = self.sidebar.backdrop.surround(frame, step.amount, None);
        background.set(surround, veil);
        if add {
            self.switch(Page::Vanilla);
            return None;
        }
        entrance
    }

    fn character_controls(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        scene: CharacterScene,
        layout: &Layout,
        separate: bool,
    ) {
        if self.lib.instances.is_empty() {
            // 空库保留角色和账号入口，右下改为添加实例，左下可以直接导入本机实例。
            self.sidebar.filtered_out = false;
            self.sidebar.match_count = 0;
            self.sidebar.group = None;
            self.sidebar.last_click = None;
            if launch(ui, layout.launch, "line-add", tr("添加实例"), "").clicked() {
                self.switch(Page::Vanilla);
            }
            let import = layout.first_tool();
            if tool(ui, import, "line-folder", tr("导入实例"), true).clicked() {
                self.choose_pack();
            }
            return;
        }
        // 行为仍由原来的实例索引处理，包括分组、双击编辑、拖放、F5 和方向键选择。
        let mut pane = ui.new_child(
            UiBuilder::new()
                .id_salt("character-library")
                .max_rect(layout.rail),
        );
        pane.shrink_clip_rect(layout.rail);
        self.instance_index(&mut pane, layout.rail, IndexStyle::Character);
        if self.page != Page::Library {
            return;
        }
        // 列表在人物之后处理输入；自动换景时同一帧重排，避免选中框和画面相差一帧。
        if let CharacterScene::BuiltIn(place) = scene
            && self.current_place(ui) != Some(place)
        {
            ui.ctx().request_discard("跟随当前实例换景");
        }
        let item = self
            .lib
            .instance(&self.current)
            .filter(|_| !self.sidebar.filtered_out);
        let Some(item) = item.cloned() else {
            // 当前项被过滤掉时，先等待显式选择，旧目标不再拥有任何快捷操作或启动热区。
            let hint = if self.sidebar.match_count == 0 {
                tr("没有匹配的实例")
            } else {
                tr("选择左侧实例")
            };
            line(ui, layout.launch, hint, 16., true, INK, Align::Center);
            return;
        };
        // 绑定 UUID 和目录修订号，按下与松开之间重扫目录不会误操作同名实例。
        let id = Id::new(("home-instance", &item.uuid, self.lib.icon_revision()));
        let mut surface = ui.new_child(UiBuilder::new().id_salt(id).max_rect(area));
        self.character_tools(&mut surface, layout.tools, &item);
        // 当前行可在本帧切换。新实例若有不同的绑定状态，重新测量一次，避免旧角色遮挡身份标签。
        let bound = self.separate_account(&item);
        if bound != separate {
            ui.ctx().request_discard("更新启动账号位置");
        }
        if bound {
            self.account_binding(&surface, layout.binding(), &item);
        }
        self.launch_button(&mut surface, layout.launch, &item);
    }
}
