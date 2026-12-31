//! 无边框主窗口、两级导航、账号入口与后台下载栏。
use super::*;
use crate::locale::tr;

// 添加实例的来源直接显示名称，空间不够时才用图标和悬停提示。
const SOURCES: [(Page, &str, &str); 4] = [
    (Page::Vanilla, "游戏下载", "cube"),
    (Page::Packs(Source::CurseForge), "CurseForge", "package"),
    (Page::Packs(Source::Modrinth), "Modrinth", "mountain"),
    (Page::Packs(Source::Ftb), "FTB 官方", "flame"),
];

// 两种首页共用 52 点的窗口交互带。角色的昵称牌紧贴下缘，不能把拖动区扩展到插画内。
const MAST_HEIGHT: f32 = 52.;
// 场景的明暗来自照片与局部柔焦，这里不用会被主题插件重映射的色值。
const SCENE_INK: Color32 = Color32::from_rgb(245, 248, 255);
// 品牌和运行数量在测量与绘制时必须使用同一字号，否则切换语言后会挤占导航。
const SCENE_TITLE_LEFT: f32 = 61.;
const SCENE_TITLE_SIZE: f32 = 22.;
const BRAND_SIZE: f32 = 20.;
const BRAND_LEFT: f32 = 56.;

/// 按实际字体测量，向上取整给最后一个字形保留完整的绘制空间。
fn mast_width(ui: &Ui, text: &str, size: f32) -> f32 {
    ui.painter()
        .layout_no_wrap(text.into(), face(size, true), TEXT)
        .size()
        .x
        .ceil()
}

/// 标题栏的实际排版。场景用同一组尺寸包住两端的图标，窗口缩放时不单独估算一条渐变带。
struct MastButtons {
    caption: f32,
    mid: f32,
    right: f32,
    space: f32,
    divider: f32,
    gear: Rect,
}

impl MastButtons {
    fn measure(bar: Rect, character: bool) -> Self {
        // 从右边界向左排布。缩窄时先收紧间距，每个操作仍有独立的整格命中区。
        // 经典页沿用原来的 360 点伸缩区间，角色页保留独立的图标间距。
        let range = if character { 500. } else { 360. };
        let density = ((bar.width() - 650.) / range).clamp(0., 1.);
        let caption = if character {
            (33. + 10. * density).round()
        } else {
            (31. + 7. * density).round()
        };
        // 角色参考图的标志和操作比经典页略低。仅移动视觉中线，最下方的命中边界仍在栏内。
        let mid = bar.center().y
            + if character {
                (5. * density).round()
            } else {
                0.
            };
        let right = bar.right() - if character { 10. } else { 12. };
        let space = if character {
            (caption * 0.25).round()
        } else {
            (6. + 7. * density).round()
        };
        let divider = right - 3. * caption - space;
        // 经典齿轮保持固定的 34 点命中区，与账号和分隔线之间使用同一段留白。
        let gear = if character {
            rect(divider - space - caption, mid - 18., caption, 36.)
        } else {
            rect(divider - space - 34., bar.top() + 9., 34., 34.)
        };
        Self {
            caption,
            mid,
            right,
            space,
            divider,
            gear,
        }
    }

    // 换景按钮在联机、服务端之前，既是可点击的第一格，也是右侧柔焦的起点。
    fn scene_picker(&self) -> Rect {
        self.gear.translate(vec2(-3. * self.caption, 0.))
    }
}

/// 字标显示时，计数入口与文字之间保留同一段间距；收起字标后直接接在图标右侧。
fn running_left(title_left: f32, wordmark: Option<f32>) -> f32 {
    title_left + wordmark.map_or(0., |span| span.ceil() + 12.)
}

/// 运行数量与字标可能同时改变。小窗收起字标时，背景也只为图标和还在运行的游戏留出暗部。
fn scene_wordmark(ui: &Ui, bar: Rect, running: f32) -> Option<f32> {
    let span = mast_width(ui, "KoLauncher", SCENE_TITLE_SIZE);
    let end = running_left(bar.left() + SCENE_TITLE_LEFT, Some(span)) + running;
    (end <= bar.center().x - 40.).then_some(span)
}

fn running_width(ui: &Ui, count: Option<&str>) -> f32 {
    count.map_or(0., |number| 40. + mast_width(ui, number, 14.))
}

impl Launcher {
    pub(super) fn scene_mast(&self, ui: &Ui, area: Rect) -> [Rect; 2] {
        let bar = area.with_max_y(area.top() + MAST_HEIGHT);
        let cells = MastButtons::measure(bar, true);
        let count = (!self.runs.is_empty()).then(|| self.runs.len().to_string());
        let running = running_width(ui, count.as_deref());
        let span = scene_wordmark(ui, bar, running);
        let title_left = bar.left() + SCENE_TITLE_LEFT;
        let end = if running > 0. {
            running_left(title_left, span) + running
        } else {
            title_left + span.unwrap_or(0.)
        };
        [
            bar.with_max_x(end),
            bar.with_min_x(cells.scene_picker().left()),
        ]
    }
}

/// 经典顶栏优先横排，再改为上下排；连短标签都放不下时只保留带提示的图标。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum TabStyle {
    Inline,
    Stacked,
    Icon,
}

/// 主导航按实际图文宽度排版。左右各算一次占用范围，空余部分才用于导航与拖动。
struct MastLayout {
    brand: bool,
    tabs: [Rect; 4],
    style: TabStyle,
    underline_inset: f32,
    account: Rect,
}

impl MastLayout {
    fn measure(
        ui: &Ui,
        bar: Rect,
        names: [&str; 4],
        user: &str,
        run_width: f32,
        account_right: f32,
    ) -> Self {
        let width = bar.width();
        // 头像、昵称两侧间距和下拉箭头都计入账号宽度，不从昵称的可用宽度里借位置。
        let account_fixed = 62.;
        let density = ((width - 650.) / 360.).clamp(0., 1.);
        // 场景模式沿用首页标识的宽度和中线。先实测占位，再决定是否收起字标，不与中间导航相挤。
        let immersive = scene::active();
        let (brand_left, brand_size) = if immersive {
            (SCENE_TITLE_LEFT, SCENE_TITLE_SIZE)
        } else {
            (BRAND_LEFT, BRAND_SIZE)
        };
        let origin = bar.left() + brand_left;
        let offset = MastButtons::measure(bar, immersive).mid - bar.center().y;
        let gutter = (10. + 9. * density).round();
        let budget = account_right - account_fixed - origin - run_width - 2. * gutter;
        // 按当前语言测量横排图文。先收起品牌字样，再压缩长昵称，保留首尾仍放不下时才改为上下排。
        let wordmark = mast_width(ui, "KoLauncher", brand_size) + 12.;
        let nick_min = 44.;
        let preferred_nick = mast_width(ui, user, 14.).min((nick_min + 96. * density).round());
        let horizontal = names.map(|name| mast_width(ui, name, 15.) + 25.);
        let tab_count = names.len() as f32;
        let minimum_padding = tab_count * 18.;
        let minimum = horizontal.iter().sum::<f32>() + minimum_padding;
        let brand = budget >= wordmark + minimum + preferred_nick;
        let room = budget - preferred_nick.min(nick_min);
        let (style, spans) = if room >= minimum {
            (TabStyle::Inline, horizontal)
        } else {
            // 英文长标签、高字号和运行数量可能同时出现；不让文字截断或覆盖相邻命中区。
            let stacked = names.map(|name| mast_width(ui, name, 13.).max(22.));
            if room >= stacked.iter().sum::<f32>() + minimum_padding {
                (TabStyle::Stacked, stacked)
            } else {
                (TabStyle::Icon, [20.; 4])
            }
        };
        // 用最终排布重新分配昵称宽度，叠排省下的空间可用于显示更多字符，账号右边缘保持不动。
        let brand_width = if brand { wordmark } else { 0. };
        let nav_and_nick = budget - brand_width;
        let content = spans.iter().sum::<f32>();
        let nick = preferred_nick.min((nav_and_nick - content - minimum_padding).max(nick_min));
        let account_width = account_fixed + nick;
        let account = rect(
            account_right - account_width,
            bar.top() + 10. + offset,
            account_width,
            32.,
        );
        // 宽屏逐步增加等量内边距和标签间隙，超宽窗口不再拉长点击区。
        let available = nav_and_nick - nick;
        let wide = ((width - 1160.) / 800.).clamp(0., 1.);
        let padding = ((available - content) / tab_count).min(20. + 4. * density + 22. * wide);
        let inset = (2. + 4. * wide).round();
        let total = content + tab_count * padding;
        // 半屏在两组入口之间居中；宽屏逐渐对齐窗口中线，偏移不超过两侧实际剩余的空白。
        let center = (origin + brand_width + run_width + account.left()) * 0.5;
        let slack = ((available - total) * 0.5).max(0.);
        let shift = (bar.center().x - center).clamp(-slack, slack) * density;
        let mut left = (center + shift - total * 0.5).round();
        let stacked = style == TabStyle::Stacked;
        let tabs = spans.map(|span| {
            let w = span + padding;
            let area = rect(
                left + inset,
                bar.top()
                    + if stacked {
                        4. + offset.min(4.)
                    } else {
                        8. + offset
                    },
                w - 2. * inset,
                if stacked { 44. } else { 36. },
            );
            left += w;
            area
        });
        Self {
            brand,
            tabs,
            style,
            // 下划线仅比图文左右各宽两点，不会随超宽窗口的点击间距一起拉长。
            underline_inset: (padding * 0.5 - inset - 2.).max(0.),
            account,
        }
    }
}

/// 两种顶栏返回同一种按钮响应。经典页沿用公共按钮，夜景只替换绘制，不另建一套事件。
fn mast_button(ui: &Ui, area: Rect, key: &str, tip: &str, tone: Tone, character: bool) -> Response {
    if !character {
        return btn(ui, area, key, "", tip, tone);
    }

    // 角色页的图标没有文字，悬停提示和读屏名称都取自同一条翻译。
    let response = hit(ui, area, ("scene-control", key), tip);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), tip));
    let heat = liquid::ease(
        ui.ctx(),
        response.id.with("heat"),
        response.hovered() || response.has_focus(),
    );
    let press = liquid::feedback(ui, &response);
    // 普通操作静止时完全透明；正在运行的入口保留浅底，关闭按钮悬停时仍显示警示红。
    let fill = match tone {
        Tone::Quit => Color32::from_rgb(187, 63, 61).gamma_multiply(heat),
        Tone::Active => Color32::from_white_alpha((26. + 22. * heat) as u8),
        _ => Color32::from_white_alpha((28. * heat) as u8),
    };
    let stroke = if response.has_focus() {
        Stroke::new(1.5_f32, SCENE_INK)
    } else {
        Stroke::NONE
    };
    ui.painter().rect(
        area.shrink(press * 1.5),
        CORNER_RADIUS,
        fill,
        stroke,
        StrokeKind::Inside,
    );
    // 系统按钮的线稿比业务图标略小。运行数量有独立的图文布局，只借用这里的交互底板。
    if !key.is_empty() {
        let size = if matches!(tone, Tone::Caption | Tone::Quit) {
            18.
        } else {
            21.
        };
        let center = area.center() + vec2(0., press - heat);
        glyph(ui, key, centered(center, size), SCENE_INK);
    }
    response
}

/// 运行入口的显示器和计数共用一次命中。用线框代替固定配色的像素图，保证夜景下可辨。
fn running_button(ui: &Ui, area: Rect, count: &str, character: bool) -> bool {
    let response = mast_button(ui, area, "", tr("运行中的实例"), Tone::Active, character);
    let ink = if character { SCENE_INK } else { ACCENT_TEXT };
    // 屏幕外框、支架和底座共用线宽，右侧余量按实际数字宽度分配。
    let stroke = Stroke::new(1.5_f32, ink);
    let center = area.left_center() + vec2(16., 0.);
    let screen = Rect::from_center_size(center - vec2(0., 2.), vec2(16., 11.));
    ui.painter()
        .rect_stroke(screen, 2, stroke, StrokeKind::Middle);
    ui.painter()
        .vline(center.x, screen.bottom()..=center.y + 7., stroke);
    ui.painter()
        .hline(center.x - 4. ..=center.x + 4., center.y + 7., stroke);
    let label = area
        .with_min_x(area.left() + 30.)
        .with_max_x(area.right() - 8.);
    line(ui, label, count, 14., true, ink, Align::Center);
    response.clicked()
}

/// 服务端、联机的活动状态只在图标角上标一次，不占用额外的布局和点击区。
fn live_mark(ui: &Ui, icon: Rect, character: bool) {
    let dot = icon.right_top() + vec2(0., 2.);
    let (edge, fill) = if character {
        (
            Color32::from_rgb(12, 25, 47),
            Color32::from_rgb(132, 218, 255),
        )
    } else {
        (SURFACE, MINT)
    };
    ui.painter().circle_filled(dot, 4.5, edge);
    ui.painter().circle_filled(dot, 3., fill);
}

/// 一整项响应鼠标与键盘操作，图标、文字和在线圆点不单独抢占焦点。
fn main_tab(
    ui: &Ui,
    area: Rect,
    page: Page,
    key: &str,
    name: &str,
    style: TabStyle,
    selected: bool,
    live: bool,
) -> bool {
    let tip = if style == TabStyle::Icon { name } else { "" };
    let response = hit(ui, area, ("main-page", page), tip);
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), selected, name)
    });
    let heat = liquid::ease(
        ui.ctx(),
        response.id.with("heat"),
        response.hovered() || response.has_focus(),
    );
    let on = liquid::ease(ui.ctx(), response.id.with("selected"), selected);
    let press = liquid::feedback(ui, &response);
    // 玻璃导航直接叠在照片上，即使选用初雪表单也不能让文字随之反色。
    let immersive = scene::active();
    let color = if immersive {
        let hover = Color32::from_white_alpha(22);
        liquid::hover(
            ui,
            response.id,
            area,
            !selected && response.hovered(),
            hover,
        );
        liquid::mix(liquid::mix(scene::QUIET, SCENE_INK, heat), scene::GOLD, on)
    } else {
        liquid::mix(liquid::mix(MUTED, TEXT, heat), MINT, on)
    };
    if response.has_focus() {
        ui.painter().rect_stroke(
            area,
            CORNER_RADIUS,
            Stroke::new(1.5_f32, if immersive { SCENE_INK } else { MINT }),
            StrokeKind::Inside,
        );
    }
    // 图文只改变排布，不改变命中区。按下时一起微移，避免图标和文字错位。
    let center = area.center() + vec2(0., press);
    let icon = match style {
        TabStyle::Icon => centered(center, 20.),
        TabStyle::Stacked => {
            let label = Rect::from_center_size(center + vec2(0., 10.), vec2(area.width(), 20.));
            line(ui, label, name, 13., true, color, Align::Center);
            centered(center - vec2(0., 9.), 17.)
        }
        TabStyle::Inline => {
            let span = mast_width(ui, name, 15.);
            let left = (center.x - (span + 25.) * 0.5).round();
            let label = rect(left + 24., center.y - 12., span + 2., 24.);
            line(ui, label, name, 15., true, color, Align::Center);
            rect(left, center.y - 9., 18., 18.)
        }
    };
    glyph(ui, key, icon, color);
    if live && !selected {
        live_mark(ui, icon, immersive);
    }
    response.clicked()
}

impl Launcher {
    pub(super) fn drag_region(&self, ui: &Ui, area: Rect, key: &str) {
        // 先注册插画空白区，再由上层按钮占据各自的命中区域，避免拖动抢走按钮点击。
        let r = ui.interact(area, ui.id().with(("drag", key)), Sense::click_and_drag());
        if r.double_clicked() {
            let large = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::Maximized(!large));
        } else if r.drag_started_by(PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
    }

    pub(super) fn mast(
        &mut self,
        ui: &mut Ui,
        body: Rect,
        workspace: Rect,
        visible_left: f32,
        settings: Option<&str>,
        character: bool,
    ) {
        let x = body.left();
        let y = body.top();
        let large = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        // 只采用调用方在帧开始时锁定的模式。正文打开衣柜或切换页面时，顶栏不提前换样式。
        let bar = rect(x, y, body.width(), MAST_HEIGHT);
        self.drag_region(ui, bar, "mast");
        // 统一顶栏的材质与系统按钮坐标，但只有角色首页把导航收在右上角。
        let immersive = scene::active();
        if !immersive {
            // 经典页独占顶部底色；角色页直接透出场景，连下缘分隔线也不覆盖昵称牌。
            ui.painter().rect_filled(bar, 0, SURFACE);
            ui.painter().hline(
                bar.x_range(),
                bar.bottom() - 0.5,
                Stroke::new(1.0_f32, DIVIDER),
            );
        }

        let cells = MastButtons::measure(bar, immersive);
        let MastButtons {
            caption,
            mid,
            right,
            space,
            divider,
            gear,
        } = cells;
        let center = !character && self.login.is_none() && self.wardrobe.open && settings.is_none();
        let main = character
            || (self.login.is_none()
                && !center
                && settings.is_none()
                && !self.lib.accounts.is_empty());
        let ink = if immersive { SCENE_INK } else { TEXT };
        // 返回箭头与命令面板的标志复用左上角。只保护这一个会换用途的热区，不锁定其他导航和系统按钮。
        let back_tap = ui.id().with("mast-back-tap");
        // 返回按钮与标题沿用主窗口基线，账号中心打开期间不重复显示当前角色。
        if center || settings.is_some() {
            let back = rect(x + if immersive { 16. } else { 12. }, mid - 17., 34., 34.);
            let writing = center && self.wardrobe.writing();
            let clicked = if center && self.sidebar.expedition.returning() {
                // 返程时只保留淡出的箭头，不在即将显现的首页标志上注册隐形返回热区。
                false
            } else if writing {
                // 写请求可能已在服务端生效，等待结果期间不让用户误以为返回可以撤销操作。
                ui.interact(back, ui.id().with("profile-writing"), Sense::hover())
                    .on_hover_text(tr("正在同步，请稍候"));
                false
            } else {
                mast_button(ui, back, "", tr("返回上一页  Esc"), Tone::Tab, immersive).clicked()
            };
            // 返回箭头与其余标题按钮使用相同的细线，等待状态只降低前景亮度。
            let arrow = back.center();
            let stroke = Stroke::new(
                1.6_f32,
                if writing {
                    ink.gamma_multiply(0.45)
                } else {
                    ink
                },
            );
            ui.painter()
                .hline(arrow.x - 7. ..=arrow.x + 7., arrow.y, stroke);
            ui.painter().add(Shape::line(
                vec![
                    arrow - vec2(1., 6.),
                    arrow - vec2(7., 0.),
                    arrow + vec2(-1., 6.),
                ],
                stroke,
            ));
            if clicked {
                // 双击返回时，第二次抬起鼠标可能还看着旧箭头；记录本次返回的最晚交接时刻。
                let duration = liquid::Passage::Workspace { returning: true }.seconds();
                let until = ui.input(|input| input.time) + f64::from(duration);
                ui.data_mut(|data| data.insert_temp(back_tap, until));
                if settings.is_some() {
                    // 先由编辑器接收本帧输入，返回前再补交尚未失焦的内容。
                    let result = self.settings.back(&mut self.lib);
                    self.report(result);
                    ui.ctx().request_repaint();
                } else {
                    self.back_from_wardrobe(ui, body);
                }
            }
        } else {
            // 保留彩色品牌标志和原有命令面板入口。角色页的标志与字标一起稍微放大。
            let logo = if immersive {
                rect(x + 22., mid - 15., 30., 30.)
            } else {
                rect(x + 19., mid - 14., 28., 28.)
            };
            if self.login.is_none() {
                let tip = if crate::locale::english() {
                    "Command palette"
                } else {
                    "命令面板"
                };
                let key = if cfg!(target_os = "macos") {
                    "⌘ K"
                } else {
                    "Ctrl + K"
                };
                let r = hit(ui, logo.expand(5.), "commands", &format!("{tip}  {key}"));
                let hover = if immersive {
                    Color32::from_white_alpha(28)
                } else {
                    HOVER
                };
                row_highlight(ui, r.id, r.rect, r.hovered() || r.has_focus(), hover);
                if r.clicked() {
                    // 只忽略紧接返回的同一串鼠标连击。独立点击和键盘唤起不必等页面动画结束。
                    let until = ui.data(|data| data.get_temp::<f64>(back_tap));
                    let repeated = r.double_clicked() || r.triple_clicked();
                    if !repeated || until.is_none_or(|end| ui.input(|input| input.time) >= end) {
                        self.open_palette();
                    }
                }
            }
            glyph(ui, "ko", logo, ink);
        }
        // 标题按实际语言测宽，实例名使用剩余空间，始终避开右侧的窗口控制按钮。
        let title = match settings {
            Some("") => tr("全局设置"),
            Some(_) => tr("实例设置"),
            None if center => tr("账号中心"),
            None => "KoLauncher",
        };
        // 两种模式共享页面标识、翻译与跳转逻辑。角色页的联机入口使用参考图中的双人轮廓。
        let pages = [
            (Page::Library, "line-library", tr("实例库")),
            (Page::Vanilla, "line-add", tr("添加实例")),
            (Page::Servers, "line-server", tr("服务端")),
            (
                Page::Rooms,
                if immersive {
                    "line-users"
                } else {
                    "line-globe"
                },
                crate::rooms::t("联机", "Multiplayer"),
            ),
        ];
        // 提前为实际运行数量分配宽度，两种布局都把入口放在左侧标志之后，不侵入右侧控件。
        let count = (main && !self.runs.is_empty()).then(|| self.runs.len().to_string());
        let run_width = running_width(ui, count.as_deref());
        let layout = self
            .lib
            .accounts
            .first()
            .filter(|_| main && !character)
            .map(|user| {
                MastLayout::measure(
                    ui,
                    bar,
                    pages.map(|(_, _, name)| name),
                    &user.name,
                    run_width,
                    gear.left() - space,
                )
            });
        // 角色页中线留给正文昵称。若品牌全称会挤进中央区域，仅收起文字，标志仍能打开命令面板。
        let title_left = x + if immersive {
            SCENE_TITLE_LEFT
        } else {
            BRAND_LEFT
        };
        let title_size = if immersive {
            SCENE_TITLE_SIZE
        } else if main {
            BRAND_SIZE
        } else {
            18.
        };
        let small = if character {
            scene_wordmark(ui, bar, run_width).is_none()
        } else {
            layout.as_ref().is_some_and(|plan| !plan.brand)
        };
        let span = if small {
            0.
        } else {
            line(
                ui,
                rect(title_left, mid - 20., 200., 40.),
                title,
                title_size,
                true,
                ink,
                Align::Min,
            )
        };
        // 名称跟随绑定目录，右键编辑其他实例时不读取实例库的当前选择。
        if let Some(item) = settings.and_then(|id| self.lib.instance(id)) {
            let name = item.label();
            let divider = title_left + span + 16.;
            let rule = if immersive {
                Color32::from_white_alpha(74)
            } else {
                OUTLINE
            };
            ui.painter()
                .vline(divider, mid - 9. ..=mid + 9., Stroke::new(1_f32, rule));
            let left = divider + 16.;
            let label = rect(left, mid - 18., right - 3. * caption - 12. - left, 36.);
            let accent = if immersive { scene::GOLD } else { MINT };
            if middle_line(ui, label, name, 15., true, accent) {
                ui.interact(label, ui.id().with("instance-name"), Sense::hover())
                    .on_hover_text(name);
            }
        }
        // 系统按钮只定义一组命令；最大化状态、提示和还原图标始终取自同一帧的视口。
        for (index, (key, tip, command)) in [
            (
                "line-minimize",
                tr("最小化"),
                ViewportCommand::Minimized(true),
            ),
            (
                if large {
                    "line-restore"
                } else {
                    "line-maximize"
                },
                if large { tr("还原") } else { tr("最大化") },
                ViewportCommand::Maximized(!large),
            ),
            ("line-close", tr("关闭"), ViewportCommand::Close),
        ]
        .into_iter()
        .enumerate()
        {
            let area = rect(
                right - (3 - index) as f32 * caption,
                mid - 18.,
                caption,
                36.,
            );
            let tone = if index == 2 {
                Tone::Quit
            } else {
                Tone::Caption
            };
            if mast_button(ui, area, key, tip, tone, immersive).clicked() {
                ui.ctx().send_viewport_cmd(command);
            }
        }
        // 登录、设置和账号中心只需要返回或品牌以及系统窗口操作。
        if !main {
            return;
        }
        // 运行入口与两种首页共用同一个弹层；最后一个进程结束时收起弹层。
        if let Some(count) = count {
            let left = running_left(title_left, (!small).then_some(span));
            let running = rect(left, mid - 16., run_width, 32.);
            if running_button(ui, running, &count, immersive) {
                self.running_open = true;
                ui.ctx().request_repaint();
            }
        } else {
            self.running_open = false;
        }
        // 分隔线只隔开窗口操作；夜景使用半透明白线，不引用可能被浅色主题重新着色的边线。
        let rule = if immersive {
            Color32::from_white_alpha(65)
        } else {
            DIVIDER
        };
        ui.painter()
            .vline(divider, mid - 9. ..=mid + 9., Stroke::new(1_f32, rule));
        let tip = self.settings.hint();
        let tone = if self.settings.active() {
            Tone::Active
        } else {
            Tone::Tab
        };
        if mast_button(ui, gear, "line-settings", &tip, tone, immersive).clicked() {
            self.open_settings("", None);
        }

        // 模组归入实例库，下载来源归入添加实例。离开首页后仍可一步切换工作区和账号。
        let active = match self.page {
            Page::Library | Page::Mods(_) => 0,
            Page::Vanilla | Page::Packs(_) => 1,
            Page::Servers => 2,
            Page::Rooms => 3,
        };
        if let Some(plan) = &layout {
            if let Some(account) = self.lib.accounts.first().cloned() {
                self.account_entry(ui, plan.account, &account);
            }
            // 选中项沿用原有的滑动动画。透明顶栏用悬浮底板，经典顶栏的下划线仍与分隔线齐平。
            let nav = plan.tabs[0].union(plan.tabs[3]);
            let selected = plan.tabs[active].shrink2(vec2(plan.underline_inset, 0.));
            let nav_clip = ui.clip_rect();
            ui.shrink_clip_rect(bar.with_min_x(nav.left()).with_max_x(nav.right()));
            liquid::selection(
                ui,
                ui.id().with((
                    "main-navigation",
                    nav.left().round() as i32,
                    nav.right().round() as i32,
                    plan.style,
                )),
                if immersive {
                    plan.tabs[active]
                } else {
                    rect(selected.left(), bar.bottom() - 3., selected.width(), 6.)
                },
                if immersive {
                    Color32::from_white_alpha(32)
                } else {
                    MINT
                },
            );
            ui.set_clip_rect(nav_clip);
        }

        // 角色页的实例库和添加入口在场景内，不在顶栏注册任何重复的可点击区域。
        let first = if character { 2 } else { 0 };
        for (index, (page, key, title)) in pages.into_iter().enumerate().skip(first) {
            let live = (page == Page::Servers && self.studio.running())
                || (page == Page::Rooms && self.lobby.active());
            let clicked = if let Some(plan) = &layout {
                main_tab(
                    ui,
                    plan.tabs[index],
                    page,
                    key,
                    title,
                    plan.style,
                    index == active,
                    live,
                )
            } else {
                // 服务端和联机紧贴齿轮向左延伸，与系统按钮等距，始终处于 52 点的拖动带内。
                let area = gear.translate(vec2(-((pages.len() - index) as f32) * caption, 0.));
                let response = mast_button(ui, area, key, title, Tone::Tab, character);
                if live {
                    live_mark(ui, centered(area.center(), 21.), true);
                }
                response.clicked()
            };
            if clicked {
                self.switch(page);
            }
        }
        // 换景图标沿用服务端和联机的间距。面板锚定右上角，缩放时留出中央角色的预览空间。
        if character {
            let cell = cells.scene_picker();
            let picker = mast_button(ui, cell, "line-scene", tr("切换角色场景"), Tone::Tab, true);
            // 返程取景只画图标，不打开其他图层，也不消费换景面板的临时缩放值。
            if ui.is_enabled() {
                self.scene_picker(ui, &picker, bar);
            }
            return;
        }
        // 只有第二层来源栏跟随侧栏裁剪，窗口标题和全局按钮始终占满原宽度。
        let original_clip = ui.clip_rect();
        ui.shrink_clip_rect(body.with_min_x(visible_left));
        if let Page::Mods(source) = self.page {
            self.mod_sources(ui, workspace, source);
        } else if matches!(self.page, Page::Vanilla | Page::Packs(_)) {
            // 在线来源与本地导入属于同一层级，所有添加页面都可直接选择本地文件。
            let strip = rect(workspace.left(), bar.bottom(), workspace.width(), 48.);
            // 场景的上沿收光已经覆盖两行导航，不再用第二块实色横条截断天空。
            if !immersive {
                ui.painter().rect_filled(strip, 0, SURFACE);
                ui.painter().hline(
                    strip.x_range(),
                    strip.bottom() - 0.5,
                    Stroke::new(1_f32, DIVIDER),
                );
            }
            let inset = create::workspace(workspace, false).left() - strip.left();
            let import_width = if strip.width() < 620. { 36. } else { 120. };
            let import = rect(
                strip.right() - inset - import_width,
                strip.center().y - 17.,
                import_width,
                34.,
            );
            let import_text = if import_width > 36. {
                tr("导入实例")
            } else {
                ""
            };
            if btn(
                ui,
                import,
                "folderAdd",
                import_text,
                tr("选择 .zip、.mrpack 或 MMC 实例配置，也可直接拖入实例目录"),
                if immersive { Tone::Glass } else { Tone::Plain },
            )
            .clicked()
            {
                self.choose_pack();
            }
            // 窄屏优先压缩来源间距，最长的英文标签也必须停在导入按钮左侧。
            let labels = SOURCES.map(|(_, text, _)| {
                ui.painter()
                    .layout_no_wrap(tr(text).into(), face(15., true), TEXT)
                    .size()
                    .x
                    .ceil()
            });
            let available = import.left() - 10. - strip.left() - inset;
            let spacing =
                ((available - labels.iter().sum::<f32>()) / SOURCES.len() as f32).min(40.);
            let compact = spacing < 16.;
            let mut x = strip.left() + inset;
            for ((page, text, icon), label) in SOURCES.into_iter().zip(labels) {
                let width = if compact {
                    available / SOURCES.len() as f32
                } else {
                    label + spacing
                };
                let area = rect(x, strip.top(), width, strip.height());
                let selected = self.page == page;
                let title = tr(text);
                let response = hit(ui, area, ("source", page), if compact { title } else { "" });
                response.widget_info(|| {
                    WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, title)
                });
                let hover = response.hovered() || response.has_focus();
                liquid::hover(ui, response.id, area.shrink2(vec2(2., 6.)), hover, HOVER);
                // 选中标记只覆盖当前可见的文字或图标，切换页面不改变其余来源的位置。
                let amount = liquid::ease(ui.ctx(), response.id.with("source"), selected);
                let heat = liquid::ease(ui.ctx(), response.id.with("heat"), hover);
                let press = liquid::feedback(ui, &response);
                let (quiet, text, accent) = if immersive {
                    (scene::QUIET, SCENE_INK, scene::GOLD)
                } else {
                    (MUTED, TEXT, MINT)
                };
                let color = liquid::mix(liquid::mix(quiet, text, heat), accent, amount);
                let span = if compact { 18. } else { label };
                let left = area.center().x - span * 0.5;
                if selected {
                    liquid::selection(
                        ui,
                        ui.id().with("pack-source"),
                        rect(left - 2., strip.bottom() - 3., span + 4., 3.),
                        accent,
                    );
                }
                if compact {
                    glyph(
                        ui,
                        icon,
                        centered(area.center(), 18. + heat - press * 2.),
                        color,
                    );
                } else {
                    line(ui, area, title, 15., true, color, Align::Center);
                }
                if response.clicked() && !selected {
                    self.switch(page);
                }
                x += width;
            }
        }
        ui.set_clip_rect(original_clip);
    }

    fn account_entry(&mut self, ui: &Ui, area: Rect, account: &Account) {
        let response = hit(
            ui,
            area,
            "account",
            &format!("{} · {}", account.name, tr("账号中心与角色衣柜")),
        );
        response.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), &account.name)
        });
        // 头像、昵称和下拉箭头共用常驻底板与同一个响应，点击箭头也进入原有的账号中心。
        let heat = liquid::ease(
            ui.ctx(),
            response.id.with("account-hover"),
            response.hovered() || response.has_focus(),
        );
        let down = liquid::feedback(ui, &response);
        // 照片上的账号牌与人物昵称牌使用同一种深色玻璃，独立于正文的明暗主题。
        let (fill, border, text, quiet, focus) = if scene::active() {
            (
                Color32::from_rgba_unmultiplied(17, 37, 63, (159. + heat * 65.) as u8),
                Color32::from_white_alpha((52. + heat * 42.) as u8),
                SCENE_INK,
                scene::QUIET,
                scene::GOLD,
            )
        } else {
            (
                liquid::mix(PANEL, SELECTED, heat),
                liquid::mix(DIVIDER, OUTLINE, heat),
                TEXT,
                MUTED,
                MINT,
            )
        };
        let edge = if response.has_focus() { focus } else { border };
        ui.painter().rect(
            area.shrink2(vec2(1.5, 1.) * down),
            CORNER_RADIUS,
            fill,
            Stroke::new(1_f32, edge),
            StrokeKind::Inside,
        );
        self.wardrobe.portrait(
            ui,
            centered(area.left_center() + vec2(18., 0.), 22. - down * 2.),
            account,
        );
        // 昵称过长只从中间省略，右边始终为线性小箭头留出独立空间。
        let label = area
            .with_min_x(area.left() + 36.)
            .with_max_x(area.right() - 25.);
        middle_line(ui, label, &account.name, 14., true, text);
        let arrow = area.right_center() + vec2(-15., down);
        glyph(
            ui,
            "line-down",
            centered(arrow, 13.),
            liquid::mix(quiet, text, heat),
        );
        // 头像直达账号中心，左栏可直接切换角色或添加账号。
        if response.clicked() {
            self.open_wardrobe();
        }
    }

    pub(super) fn resize_handles(&self, ui: &Ui, screen: Rect) {
        // 主窗口的八个调整区只占用最外侧的像素，最大化时交给系统边界处理。
        if ui.input(|i| i.viewport().maximized == Some(true)) {
            return;
        }
        use ResizeDirection::*;
        let (x, y, w, h) = (screen.left(), screen.top(), screen.width(), screen.height());
        for (i, (area, dir, icon)) in [
            (
                rect(x + 9., y, w - 18., 5.),
                North,
                CursorIcon::ResizeVertical,
            ),
            (
                rect(x + 9., y + h - 5., w - 18., 5.),
                South,
                CursorIcon::ResizeVertical,
            ),
            (
                rect(x, y + 9., 5., h - 18.),
                West,
                CursorIcon::ResizeHorizontal,
            ),
            (
                rect(x + w - 5., y + 9., 5., h - 18.),
                East,
                CursorIcon::ResizeHorizontal,
            ),
            (rect(x, y, 9., 9.), NorthWest, CursorIcon::ResizeNwSe),
            (
                rect(x + w - 9., y, 9., 9.),
                NorthEast,
                CursorIcon::ResizeNeSw,
            ),
            (
                rect(x, y + h - 9., 9., 9.),
                SouthWest,
                CursorIcon::ResizeNeSw,
            ),
            (
                rect(x + w - 9., y + h - 9., 9., 9.),
                SouthEast,
                CursorIcon::ResizeNwSe,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let r = ui
                .interact(area, ui.id().with(("edge", i)), Sense::drag())
                .on_hover_cursor(icon);
            if r.drag_started_by(PointerButton::Primary) {
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::BeginResize(dir));
            }
        }
    }
}
