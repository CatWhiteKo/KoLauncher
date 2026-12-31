//! 主页面的公网联机工作区。页面只保留本次选择和临时邀请码，网络会话独立于页面生命周期。
mod environment;
mod host;
mod pane;

use super::*;
use crate::design::scene;
use crate::packs::room::{self, Manifest};
use crate::rooms::{Command as RoomCommand, Guests, Local, Request, Route, Session, State, Ticket, t};
use crate::settings::saves::Quick;
use std::sync::Arc;

/// 实例和服务端分别使用自己的稳定身份。仅显示端口不够，同一端口可能被下一次启动复用。
#[derive(Clone, PartialEq, Eq)]
enum SourceId {
    Game(String, Instant),
    Server(String, Instant),
    Manual,
}

struct SourceRow {
    source: SourceId,
    title: String,
    port: u16,
}

#[derive(Default)]
pub(super) struct Lobby {
    session: Option<Session>,
    // None 为尚未选择。未选择时只预选唯一正在共享的目标，不替用户猜测多个世界中的一个。
    choice: Option<SourceId>,
    sharing: Option<SourceRow>,
    port: String,
    invite: String,
    instance: String,
    // 只缓存当前空闲实例的能力，不缓存房间地址或连接凭证。
    joinable: Option<(Instance, bool)>,
    // 首启可能在版本模板校验后提前返回，没有可读取的运行记录。只记明确不支持的实例和版本。
    unsupported: HashMap<String, String>,
    copied: Option<Instant>,
    failure: String,
    // 授权、手选文件、访客备注及核对结果都属于这一轮房间，绝不写入启动器配置。
    host: host::Panel,
    environment: environment::Panel,
    // 发布可能已经进入不可取消阶段，离房仍须接收结果并刷新库，但不再自动选中它。
    publication: Option<Task<room::Completion>>,
}

impl Lobby {
    pub(super) fn active(&self) -> bool {
        self.session.is_some()
    }

    fn leave(&mut self) {
        // 丢弃句柄即通知后台撤销凭证、断开所有转发。游戏或服务端进程由各自的页面管理。
        self.session = None;
        self.sharing = None;
        self.copied = None;
        self.instance.clear();
        self.joinable = None;
        self.invite.clear();
        self.failure.clear();
        self.host = host::Panel::default();
        self.environment = environment::Panel::default();
        if let Some(job) = self.publish_job() {
            job.cancel();
        }
    }

    /// 与主窗口的缓存清理和关闭等待共用真正的发布任务，扫描与分享不会占用下载缓存。
    pub(super) fn publish_job(&self) -> Option<&Job> {
        self.publication.as_ref().map(|task| &task.job)
    }

    pub(super) fn unsupported_version(&mut self, uuid: String, version: String) {
        // 派发中的选择可能已改变，拒绝结果不能落在当前选中的其他实例上。
        self.unsupported.insert(uuid, version);
        self.joinable = None;
    }

    pub(super) fn invalidate_joinable(&mut self) {
        // 普通启动也可能刚刚写入运行记录。下次展示时重读真实模板，未准备实例仍沿用确证结果。
        self.joinable = None;
        self.environment.invalidate();
    }

    fn can_join(&mut self, item: &Instance, refresh: bool) -> bool {
        // 普通重绘不读磁盘；切换实例或真正点击启动时重读模板，不能以旧能力触发加载前命令。
        if !refresh
            && let Some((previous, supported)) = &self.joinable
            && previous == item
        {
            return *supported;
        }
        let supported = match Quick::multiplayer_support(item) {
            // 首次允许进入准备；已核对过的不支持版本直接提供复制地址，不重复运行加载前命令。
            Ok(None) => self.unsupported.get(&item.uuid) != Some(&item.version),
            // 已准备的实际模板优先于未准备时的判断，普通启动或修复后即可重新启用。
            Ok(Some(supported)) => {
                self.unsupported.remove(&item.uuid);
                supported
            }
            Err(error) => {
                eprintln!("无法检查房间快速加入能力，{error:#}");
                false
            }
        };
        self.joinable = Some((item.clone(), supported));
        supported
    }

    fn start(&mut self, ctx: &Context, request: Request, target: Option<SourceRow>) {
        self.failure.clear();
        match Session::start(ctx, request) {
            Ok(session) => {
                self.session = Some(session);
                self.sharing = target;
                self.invite.clear();
            }
            Err(error) => self.failure = error.to_string(),
        }
        ctx.request_repaint();
    }
}

impl Launcher {
    fn room_sources(&self) -> Vec<SourceRow> {
        let mut rows = Vec::new();
        // 只有已启动的进程能参与自动识别，历史控制台与已退出的实例不产生候选项。
        for item in &self.lib.instances {
            if let Some(play) = self.runs.get(&item.id)
                && !play.finishing()
                && let Some(started) = play.started
                && let Some(port) = self
                    .consoles
                    .get(&item.id)
                    .and_then(|log| log.shared_port())
            {
                rows.push(SourceRow {
                    source: SourceId::Game(item.uuid.clone(), started),
                    title: item.label().to_owned(),
                    port,
                });
            }
        }
        for (id, title, port, started) in self.studio.room_servers(&self.lib) {
            rows.push(SourceRow {
                source: SourceId::Server(id, started),
                title,
                port,
            });
        }
        rows
    }

    pub(super) fn poll_room(&mut self, ctx: &Context) {
        // 无论当前工作区是否可见，都接收已提交的独立实例；关闭期间只允许结束原任务。
        if self.closing {
            if let Some(job) = self.lobby.publish_job() { job.cancel(); }
            self.lobby.host.scan = None;
            self.lobby.environment.scan = None;
        }
        self.finish_room_publication();
        let Some(session) = &self.lobby.session else {
            return;
        };
        let state = session.state();
        // 离开工作区后可能完成实例修复，回来时不能仅依赖不含 version.json 的实例摘要。
        if self.page != Page::Rooms {
            self.lobby.joinable = None;
        }
        // 只在有会话时跟踪端点。切页后仍能发现房主离开，避免入口绑定后续重用该端口的进程。
        let gone = self.lobby.sharing.as_ref().is_some_and(|active| {
            active.source != SourceId::Manual
                && !self
                    .room_sources()
                    .iter()
                    .any(|row| row.source == active.source && row.port == active.port)
        });
        let message = match &state {
            State::Failed(error) => Some(error.clone()),
            _ if gone => Some(
                t(
                    "共享的世界已关闭，联机房间已结束。",
                    "The shared world closed. Room ended.",
                )
                .to_owned(),
            ),
            _ => None,
        };
        if let Some(message) = message {
            self.lobby.leave();
            // 账号、衣柜和设置也会覆盖联机页。只有表单实际可见时才由它独自展示断开原因。
            if self.page != Page::Rooms
                || self.login.is_some()
                || self.wardrobe.open
                || self.settings.page_scope().is_some()
            {
                let kind = if matches!(state, State::Failed(_)) {
                    Alert::Disconnected
                } else {
                    Alert::RoomEnded
                };
                self.alert(kind, &message, Duration::from_secs(5));
            }
            self.lobby.failure = message;
            ctx.request_repaint();
        } else {
            if !self.closing {
                match &state {
                    State::Hosting { .. } => self.lobby.finish_sharing(),
                    State::Joined { manifest, .. } => self.poll_environment(ctx, manifest.as_ref()),
                    _ => (),
                }
            }
            ctx.request_repaint_after(Duration::from_millis(
                if matches!(state, State::Connecting | State::Waiting(_) | State::Hosting { .. }) {
                    200
                } else {
                    1000
                },
            ));
        }
    }

    pub(super) fn room_page(&mut self, ui: &mut Ui, canvas: Rect) {
        // 无论从通知还是导航返回，断开原因只保留在联机表单，不重复占用底部提示栏。
        self.alerts.clear_room();
        // 标题栏和底部任务条已从画布中扣除。角色模式只收一次外边距，经典封面保持原取景。
        let area = if scene::active() {
            canvas.shrink(scene::gutter(canvas))
        } else {
            canvas.shrink2(vec2((canvas.width() * 0.024).clamp(14., 34.), 16.))
        };
        let state = self.lobby.session.as_ref().map(Session::state);
        // 入口用 None，连接、待审批、房主、访客只取枚举分支，不把核对码、访客信息或延迟放入动效键。
        // 失败帧不绘制独立页面，等返回入口时再切换一次。
        if !matches!(&state, Some(State::Failed(_))) {
            let view = state.as_ref().map(std::mem::discriminant);
            liquid::page(ui, "room-view", view);
        }
        match state {
            None => {
                let sources = self.room_sources();
                self.lobby.entry(ui, area, sources);
            }
            Some(State::Connecting | State::Waiting(_)) => {
                let hosting = self.lobby.sharing.is_some();
                let waiting = match &state {
                    Some(State::Waiting(code)) => Some(code.as_str()),
                    _ => None,
                };
                let title = if waiting.is_some() {
                    t("等待房主审批", "Waiting for approval")
                } else if hosting {
                    t("正在创建房间", "Creating room")
                } else {
                    t("正在连接房主", "Connecting to host")
                };
                let detail = waiting.map(|code| format!("{}  ·  {code}", t("核对码", "Match code")));
                let subtitle = detail.as_deref().unwrap_or("iroh");
                let (cancel, tone) = if scene::active() {
                    // 等待时沿用入口的中轴和玻璃底，让进度、审批核对码、取消键始终相邻。
                    let size = area.size().min(vec2(408., 230.));
                    let frame = Rect::from_center_size(area.center(), size);
                    scene::panel(ui, frame);
                    let inner = frame.shrink(24.);
                    let cancel = Rect::from_center_size(
                        inner.center_bottom() - vec2(0., 21.),
                        vec2(144., 42.),
                    );
                    scene_intro(ui, inner.with_max_y(cancel.top() - 20.), None, title, subtitle);
                    (cancel, Tone::Plain)
                } else {
                    // 经典模式的取消键仍贴在插画右下角，标题继续为它预留宽度。
                    let image = if hosting { "relay" } else { "starlight" };
                    banner(ui, area, image, title, subtitle, 156.);
                    ui.put(
                        centered(area.center(), 44.),
                        Spinner::new().color(Color32::WHITE),
                    );
                    let center = area.right_bottom() - vec2(90., 48.);
                    (Rect::from_center_size(center, vec2(124., 40.)), Tone::Glass)
                };
                if btn(ui, cancel, "close", t("取消", "Cancel"), "", tone).clicked() {
                    self.lobby.leave();
                }
            }
            Some(State::Hosting { version, guests }) => {
                // 房主切换访客、邀请、环境时不挪动底栏，长列表仍在原滚动区内浏览。
                let area = pane::workspace(ui, area, 388.);
                if self.lobby.hosting(ui, area, &version, &guests) {
                    self.begin_sharing(ui.ctx());
                }
            }
            Some(State::Joined {
                local,
                version,
                route,
                ..
            }) => self.joined(ui, area, local, &version, route),
            Some(State::Failed(_)) => ui.ctx().request_repaint(),
        }
    }
}

/// 两侧共用标题与副标题基线。插画自带左下渐变，提示过长时可悬停查看全文。
fn banner(ui: &Ui, area: Rect, image: &str, title: &str, subtitle: &str, reserve: f32) {
    postcard(ui, image, area, None);
    let margin = (area.width() * 0.052).clamp(16., 34.);
    // 连接中和访客封面右下角另有操作，标题与版本号不能侵入按钮区域。
    let base = area
        .shrink2(vec2(margin, 0.))
        .with_max_x(area.right() - margin - reserve);
    let size = (area.width() * 0.065)
        .clamp(23., 38.)
        .min(area.height() * 0.28);
    let y = area.bottom() - (area.height() * 0.08).clamp(10., 26.) - 24.;
    let heading = rect(base.left(), y - size - 16., base.width(), size + 10.);
    if middle_line(ui, heading, title, size, true, Color32::WHITE) {
        ui.interact(heading, ui.id().with(("room-title", image)), Sense::hover())
            .on_hover_text(title);
    }
    let detail = rect(base.left(), y, base.width(), 24.);
    if middle_line(ui, detail, subtitle, 15., false, COVER_MUTED) {
        ui.interact(detail, ui.id().with(("room-detail", image)), Sense::hover())
            .on_hover_text(subtitle);
    }
}

/// 输入框内部只保留图标和内容。粘贴由原生文本组件处理，邀请码以密文显示避免直播泄露。
fn field(ui: &mut Ui, area: Rect, key: &str, hint: &str, value: &mut String, secret: bool) -> bool {
    let id = ui.id().with(("room-field", key));
    liquid::field(ui, id, area, ui.memory(|m| m.has_focus(id)));
    glyph(
        ui,
        key,
        centered(area.left_center() + vec2(20., 0.), 18.),
        MUTED,
    );
    let inside = area.shrink2(vec2(38., 3.));
    let response = ui.place(
        inside,
        TextEdit::singleline(value)
            .id(id)
            .password(secret)
            .hint_text(hint)
            .char_limit(if secret { 160 } else { 6 })
            .margin(Margin::ZERO)
            .frame(false)
            .vertical_align(Align::Center)
            .desired_width(inside.width()),
    );
    let child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(area));
    if !value.is_empty()
        && btn(
            &child,
            centered(area.right_center() - vec2(19., 0.), 28.),
            "close",
            "",
            t("清空", "Clear"),
            Tone::Tab,
        )
        .clicked()
    {
        value.clear();
        response.request_focus();
    }
    response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}

/// 使用与文本框相同的外观。菜单以稳定身份保存选择，来源消失时不会按旧行号指向新端口。
fn picker<T: PartialEq + Clone>(
    ui: &Ui,
    area: Rect,
    icon: &str,
    prompt: &str,
    options: &[(T, String)],
    selected: &mut Option<T>,
) {
    let response = hit(ui, area, ("room-picker", icon), "");
    let value = options.iter().find(|(id, _)| Some(id) == selected.as_ref());
    liquid::field(
        ui,
        response.id,
        area,
        response.has_focus() || response.hovered(),
    );
    glyph(
        ui,
        icon,
        centered(area.left_center() + vec2(20., 0.), 18.),
        MINT,
    );
    glyph(
        ui,
        "down",
        centered(area.right_center() - vec2(19., 0.), 16.),
        MUTED,
    );
    let label = value.map_or(prompt, |(_, label)| label.as_str());
    let clipped = middle_line(
        ui,
        area.shrink2(vec2(38., 0.)),
        label,
        15.,
        false,
        if value.is_some() { TEXT } else { MUTED },
    );
    Popup::menu(&response).show(|ui| {
        ui.set_width((area.width() - 16.).max(180.));
        ScrollArea::vertical().max_height(218.).show(ui, |ui| {
            for (id, label) in options {
                if ui
                    .add_sized(
                        vec2(ui.available_width(), 32.),
                        Button::selectable(selected.as_ref() == Some(id), label).truncate(),
                    )
                    .on_hover_text(label)
                    .clicked()
                {
                    *selected = Some(id.clone());
                    ui.close();
                }
            }
        });
    });
    if clipped {
        response.on_hover_text(label);
    }
}

/// 创房和加入共用左栏的尺寸，右栏只做平移，切换房源不改变两边的输入基线。
struct EntryCards {
    cover: Rect,
    input: Rect,
    action: Rect,
    right: Vec2,
    note: Option<Rect>,
}

impl EntryCards {
    /// 两扇工作区直接取用身后的同一幅世界。只平移右栏，输入框和主操作始终成对对齐。
    fn glass(ui: &Ui, area: Rect, failure: &str) -> Self {
        // 限制单栏宽度，宽屏多出的空间留给周围景物。窄屏先收栏间距，不挤压输入内容。
        let gap = (area.width() * 0.022).clamp(14., 28.);
        let width = ((area.width() - gap) * 0.5).min(408.);
        let right = vec2(width + gap, 0.);
        let reserve = if failure.is_empty() { 0. } else { 48. };
        let height = (width * 0.8).min(area.height() - reserve);
        // 失败提示能放在下方时不移动表单；仅在矮窗中把整组向上让出必要空间。
        let top = (area.center().y - height * 0.5).min(area.bottom() - height - reserve);
        let frame = rect(area.center().x - width - gap * 0.5, top, width, height);
        scene::panel(ui, frame);
        scene::panel(ui, frame.translate(right));

        // 从底边向上安排主操作和输入行，给手填端口的返回键保留至少 40 点高度。
        let inset = (height * 0.09).min(((height - 158.) * 0.5).max(8.));
        let inner = frame.shrink2(vec2(width * 0.075, inset));
        let row = (height * 0.15).clamp(40., 48.);
        let spacing = (height * 0.04).clamp(6., 14.);
        let action = inner.with_min_y(inner.bottom() - row);
        let input = action.translate(vec2(0., -row - spacing));
        let cover = inner.with_max_y(input.top() - spacing * 1.6);

        // 错误可来自任意一侧或断开的旧会话。共用一行有保护底的反馈，不把主题色直接画在雪地上。
        let note = (!failure.is_empty()).then(|| {
            let text = ui
                .painter()
                .layout_no_wrap(failure.into(), face(14., false), ERROR);
            let center = pos2(area.center().x, frame.bottom() + 29.);
            let size = vec2((text.size().x + 36.).min(width * 2. + gap), 38.);
            let strip = Rect::from_center_size(center, size);
            scene::panel(ui, strip);
            strip.shrink2(vec2(16., 0.))
        });
        Self {
            cover,
            input,
            action,
            right,
            note,
        }
    }

    fn measure(area: Rect, failed: bool) -> Self {
        // 宽屏留白放在整组外侧，既不把两个入口推到屏幕两端，也不把输入框拉得过长。
        let gap = (area.width() * 0.045).clamp(20., 52.);
        let width = ((area.width() - gap) * 0.5).min(456.);
        let height = (area.height() * 0.12).clamp(40., 48.);
        let notice = if failed { 32. } else { 0. };
        // 先为输入、确认和错误行留足空间；矮窗只压缩上方风景，不缩小端口返回键。
        let controls = height * 2. + 10. + 14.;
        let banner = (width * 0.5)
            .min(224.)
            .min((area.height() - controls - notice).max(0.));
        let group = Rect::from_center_size(
            area.center(),
            vec2(width * 2. + gap, banner + controls + notice),
        );
        let cover = rect(group.left(), group.top(), width, banner);
        let input = rect(group.left(), cover.bottom() + 14., width, height);
        let action = input.translate(vec2(0., height + 10.));
        Self {
            cover,
            input,
            action,
            right: vec2(width + gap, 0.),
            note: failed.then(|| group.with_min_y(action.bottom() + 6.)),
        }
    }
}

#[test]
fn room_entry_cards_center_and_fit() {
    // 分别模拟全屏和带任务条、校验错误的 704×430 窗口，只测量布局，不建立网络会话。
    for (area, failed) in [
        (rect(34., 68., 1852., 936.), false),
        (rect(17., 68., 670., 290.), true),
    ] {
        let cards = EntryCards::measure(area, failed);
        let join = cards.action.translate(cards.right);
        let mut group = cards.cover.union(join);
        assert!(cards.cover.height() <= 224. && cards.input.width() <= 456.);
        assert!(cards.cover.bottom() < cards.input.top());
        assert!(cards.input.bottom() < cards.action.top());
        assert!(cards.action.right() < join.left() && cards.action.height() >= 40.);
        assert_eq!(cards.note.is_some(), failed);
        if let Some(note) = cards.note {
            assert!(note.top() > join.bottom() && note.height() >= 25.);
            group = group.union(note);
        }
        assert!(area.expand(0.01).contains_rect(group));
        assert!((group.center() - area.center()).length() < 0.01);
    }
}

/// 入口和房间内沿用同一组标识：向外开放世界、与好友会合。经典模式仍使用对应的实拍封面。
fn room_icon(image: &str) -> &'static str {
    if image == "relay" {
        "line-globe"
    } else {
        "line-users"
    }
}

/// 将标题、步骤提示和状态图标排在同一条中轴上。连接时用真实进度环替代入口标识。
fn scene_intro(ui: &Ui, area: Rect, icon: Option<&str>, title: &str, subtitle: &str) {
    // 先保留两行文字的基线。紧凑窗口按实际字宽收小英文提示，不改变端口或邀请码的内容。
    let detail = area.with_min_y(area.bottom() - 23.);
    let measured = ui
        .painter()
        .layout_no_wrap(subtitle.into(), face(15., false), MUTED);
    let size = (15. * (detail.width() - 2.) / measured.size().x.max(1.)).clamp(13., 15.);
    line(ui, detail, subtitle, size, false, MUTED, Align::Center);
    if measured.size().x * size / 15. > detail.width() {
        ui.interact(detail, ui.id().with(("room-step", icon)), Sense::hover())
            .on_hover_text(subtitle);
    }

    // 标题与操作区之间的距离由两栏共享；极矮时先让出图标，不让文字压住输入行。
    let font = (area.width() * 0.082).clamp(22., 28.).min((area.height() - 30.).max(16.));
    let heading = area.with_max_y(detail.top() - 4.);
    let heading = heading.with_min_y((heading.bottom() - font - 10.).max(area.top()));
    line(ui, heading, title, font, true, TEXT, Align::Center);
    let mark = area.with_max_y(heading.top() - 6.);
    if mark.height() >= 22. {
        let bounds = centered(mark.center(), mark.height().min(48.));
        if let Some(key) = icon {
            glyph(ui, key, bounds, MINT);
        } else {
            Spinner::new().color(MINT).paint_at(ui, bounds);
        }
    }
}

/// 角色模式只画工作区内的线图与说明；经典入口仍由右上角插画过渡到左下方文字。
fn entry_cover(ui: &Ui, area: Rect, image: &str, title: &str, subtitle: &str) {
    if scene::active() {
        scene_intro(ui, area, Some(room_icon(image)), title, subtitle);
        return;
    }
    // 矮窗同步收窄取景，避免切掉屋顶；左侧和下侧复用首页的主题渐隐。
    let height = area.height() - 12.;
    let width = (area.width() * 0.92).min(height * 2.45);
    if height >= 64. {
        let view = rect(area.right() - width, area.top(), width, height);
        home_landscape(ui, image, view, None);

        // 卡片不像首页那样贴住窗口上沿和右沿。两栏共用一份透明度纹理，收柔这两条悬空的边。
        let edge = texture(ui.ctx(), "room-entry-edge", || {
            let mut mask = ColorImage::filled([96, 64], Color32::TRANSPARENT);
            let smooth = |distance: f32| {
                let unit = distance.min(1.);
                unit * unit * (3. - 2. * unit)
            };
            for row in 0..64 {
                let top = smooth(row as f32 / 12.);
                for column in 0..96 {
                    let side = smooth((95 - column) as f32 / 17.);
                    let alpha = (255. * (1. - top * side)).round() as u8;
                    mask[(column, row)] = Color32::from_white_alpha(alpha);
                }
            }
            mask
        });
        // 矩形填色由主题色板统一映射，切换初雪时不会留下深色边框。
        ui.painter().add(
            epaint::RectShape::filled(view, 0, BG).with_texture(edge.id(), rect(0., 0., 1., 1.)),
        );
    }
    // 提示下沉到封面最淡处；仅在文字被省略时提供完整悬停说明。
    let size = (area.width() * 0.082).clamp(25., 37.);
    let detail = area.with_min_y(area.bottom() - 24.);
    let heading = rect(
        area.left(),
        detail.top() - size - 10.,
        area.width(),
        size + 8.,
    );
    line(ui, heading, title, size, true, TEXT, Align::Min);
    if middle_line(ui, detail, subtitle, 15., false, MUTED) {
        ui.interact(
            detail,
            ui.id().with(("room-entry-detail", image)),
            Sense::hover(),
        )
        .on_hover_text(subtitle);
    }
}

impl Lobby {
    /// 左侧分享本机世界，右侧使用好友的邀请码。两个操作各有独立的回车路径。
    fn entry(&mut self, ui: &mut Ui, area: Rect, sources: Vec<SourceRow>) {
        let EntryCards {
            cover,
            input,
            action,
            right,
            note,
        } = if scene::active() {
            EntryCards::glass(ui, area, &self.failure)
        } else {
            EntryCards::measure(area, !self.failure.is_empty())
        };
        // 失败说明紧跟本组操作，宽屏也不必到窗口底部寻找错误原因。
        if let Some(note) = note {
            line(ui, note, &self.failure, 14., false, ERROR, Align::Center);
            ui.interact(note, ui.id().with("room-error"), Sense::hover())
                .on_hover_text(&self.failure);
        }
        // 只自动定位唯一的活跃房源。手动输入期间即使启动了新服务端也不抢走输入焦点。
        if self.choice.as_ref().is_some_and(|id| {
            *id != SourceId::Manual && !sources.iter().any(|row| &row.source == id)
        }) {
            self.choice = None;
        }
        if self.choice.is_none() {
            if !self.port.is_empty() {
                self.choice = Some(SourceId::Manual);
            } else if let [only] = sources.as_slice() {
                self.choice = Some(only.source.clone());
            }
        }
        let manual = sources.is_empty() || self.choice == Some(SourceId::Manual);
        entry_cover(
            ui,
            cover,
            "relay",
            t("创建房间", "Host a room"),
            if sources.is_empty() {
                t(
                    "先对局域网开放，或启动服务端",
                    "Open to LAN or start a server first",
                )
            } else {
                t("选择已开放的世界或服务端", "Choose an open world or server")
            },
        );
        entry_cover(
            ui,
            cover.translate(right),
            "starlight",
            t("加入房间", "Join a room"),
            t(
                "使用好友分享的 KO1- 邀请码",
                "Use a friend's KO1- invitation",
            ),
        );
        let manual_title = t("本机游戏端口", "Local game port");
        let mut submit = false;
        if manual {
            // 没有候选项时仅保留端口输入；有候选项则可以直接切回下拉列表。
            let mut port_area = input;
            if !sources.is_empty() {
                let back = input.with_max_x(input.left() + input.height());
                if btn(
                    ui,
                    back,
                    "back",
                    "",
                    t("选择世界或服务端", "Choose a world or server"),
                    Tone::Plain,
                )
                .clicked()
                {
                    self.choice = None;
                    self.port.clear();
                }
                port_area.set_left(back.right() + 8.);
            }
            submit = field(ui, port_area, "server", manual_title, &mut self.port, false);
        } else {
            let mut options: Vec<_> = sources
                .iter()
                .map(|row| {
                    (
                        row.source.clone(),
                        format!("{}  ·  {}", row.title, row.port),
                    )
                })
                .collect();
            options.push((SourceId::Manual, t("手动输入端口", "Enter a port").into()));
            picker(
                ui,
                input,
                "server",
                t("选择房源", "Select a source"),
                &options,
                &mut self.choice,
            );
        }
        let create = btn(
            ui,
            action,
            "share",
            t("生成邀请码", "Create invite"),
            t("仅与可信好友分享", "Share only with trusted friends"),
            Tone::Primary,
        );
        if submit || create.clicked() {
            // 手填端口在本机校验范围。实际共享前后台还会完成 Java 版状态和 Ping 探测。
            let row = if manual {
                self.port
                    .trim()
                    .parse::<u16>()
                    .ok()
                    .filter(|p| *p != 0)
                    .map(|port| SourceRow {
                        source: SourceId::Manual,
                        title: manual_title.into(),
                        port,
                    })
            } else {
                sources
                    .into_iter()
                    .find(|row| Some(&row.source) == self.choice.as_ref())
            };
            if let Some(row) = row {
                self.start(ui.ctx(), Request::Host(row.port), Some(row));
            } else {
                self.failure = if manual {
                    t(
                        "请输入 1 到 65535 之间的本机游戏端口。",
                        "Enter a game port from 1 to 65535.",
                    )
                } else {
                    t(
                        "请先选择要共享的世界或服务端。",
                        "Select a world or server first.",
                    )
                }
                .into();
            }
        }
        let enter = field(
            ui,
            input.translate(right),
            "shield",
            t("粘贴邀请码", "Paste invite code"),
            &mut self.invite,
            true,
        );
        let join = btn(
            ui,
            action.translate(right),
            "forward",
            t("连接房主", "Connect to host"),
            "",
            Tone::Primary,
        );
        if (enter || join.clicked()) && !self.active() {
            if self.invite.trim().is_empty() {
                self.failure = t("请先粘贴好友发来的邀请码。", "Paste an invitation first.").into();
            } else {
                self.start(ui.ctx(), Request::Join(self.invite.trim().to_owned()), None);
            }
        }
    }

    /// 只有主动点击才把凭证或本地地址写入系统剪贴板，反馈只显示图标，不回显房间密钥。
    fn copy(&mut self, ui: &Ui, area: Rect, value: &str, label: &str, tip: &str, tone: Tone) {
        let done = self
            .copied
            .is_some_and(|time| time.elapsed() < Duration::from_secs(2));
        if btn(
            ui,
            area,
            if done { "check" } else { "copy" },
            label,
            tip,
            tone,
        )
        .clicked()
        {
            ui.ctx().copy_text(value.to_owned());
            self.copied = Some(Instant::now());
            ui.ctx().request_repaint_after(Duration::from_secs(2));
        }
    }

}

/// 路径切换时等待 iroh 给出实际选路，不把未知状态当作中继。
fn route_text(route: Option<Route>) -> String {
    let Some(path) = route else {
        return t("正在选路", "Finding route").into();
    };
    let kind = if path.direct {
        t("直连", "Direct")
    } else {
        t("中继", "Relay")
    };
    format!("{kind}  ·  {} ms", path.ms)
}

fn badge(ui: &Ui, cover: Rect, status: &str, details: &str) {
    let width = ui
        .painter()
        .layout_no_wrap(status.into(), face(15., true), Color32::WHITE)
        .size()
        .x
        + 56.;
    let area = rect(
        cover.left() + 18.,
        cover.top() + 18.,
        width.min(cover.width() - 36.),
        36.,
    );
    ui.painter().rect_filled(
        area,
        CORNER_RADIUS,
        Color32::from_rgba_unmultiplied(9, 20, 40, 196),
    );
    glyph(
        ui,
        "signal",
        centered(area.left_center() + vec2(19., 0.), 17.),
        COVER_MUTED,
    );
    line(
        ui,
        area.shrink2(vec2(10., 0.)).with_min_x(area.left() + 36.),
        status,
        15.,
        true,
        Color32::WHITE,
        Align::Min,
    );
    if !details.is_empty() {
        ui.interact(area, ui.id().with("room-paths"), Sense::hover())
            .on_hover_text(details);
    }
}

impl Launcher {
    fn joined(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        local: Local,
        version: &str,
        route: Option<Route>,
    ) {
        // 后台可能在本帧取到快照后断开，失效地址不能继续复制或传入启动参数。
        let Ok(address) = local.address() else {
            ui.ctx().request_repaint();
            return;
        };
        // 没有环境清单时只需要连接摘要和启动栏；有清单时按行给差异列表留空间，超出后继续滚动。
        let height = self
            .lobby
            .environment
            .manifest
            .as_ref()
            .map_or(176., |host| 252. + host.mods.len().clamp(2, 7) as f32 * 44.);
        let area = pane::workspace(ui, area, height);
        let bar = area.with_min_y(area.bottom() - 46.);
        let cover = area.with_max_y(bar.top() - 10.);
        // 优先上次明确选中的实例，其次是与房主版本相同的当前实例。启动前始终由用户确认。
        let items: Vec<_> = self
            .lib
            .instances
            .iter()
            .filter(|item| !item.sleeping())
            .collect();
        let options: Vec<_> = items
            .iter()
            .map(|item| {
                let profile = if item.loader.is_empty() {
                    item.version.clone()
                } else {
                    format!("{}  ·  {} {}", item.version, item.loader, item.loader_version)
                };
                let name = if self.lobby.environment.recommended(item) {
                    format!("{}  ·  {}", t("推荐", "Recommended"), item.label())
                } else { item.label().to_owned() };
                (
                    item.uuid.clone(),
                    format!("{name}  ·  {profile}"),
                )
            })
            .collect();
        let preferred_version = self.lobby.environment.manifest.as_ref()
            .map_or(version, |manifest| manifest.mc.as_str());
        let mut selected = items
            .iter()
            .find(|item| item.uuid == self.lobby.instance)
            .or_else(|| {
                items
                    .iter()
                    .find(|item| item.id == self.current && item.version == preferred_version)
            })
            .or_else(|| items.iter().find(|item| item.version == preferred_version))
            .or_else(|| items.iter().find(|item| item.id == self.current))
            .or_else(|| items.first())
            .map(|item| item.uuid.clone());
        // 即使在最窄的工作区也为实例名称、直连地址和离开按钮分别保留独立点击区。
        let compact = bar.width() < 540.;
        let end = bar.with_min_x(bar.right() - if compact { 46. } else { 114. });
        let play = bar
            .with_min_x(end.left() - if bar.width() < 380. { 54. } else { 156. })
            .with_max_x(end.left() - 8.);
        let direct = bar.with_min_x(play.left() - 54.).with_max_x(play.left() - 8.);
        let pick = bar.with_max_x(direct.left() - 8.);
        let target = if options.is_empty() {
            line(
                ui,
                pick,
                t("请先创建或唤醒实例", "Create or wake an instance first"),
                15.,
                false,
                MUTED,
                Align::Center,
            );
            None
        } else {
            let previous = selected.clone();
            picker(
                ui,
                pick,
                "screen",
                t("选择实例", "Choose instance"),
                &options,
                &mut selected,
            );
            if previous != selected {
                self.lobby.environment.pinned = true;
            }
            self.lobby.instance = selected.unwrap_or_default();
            items
                .into_iter()
                .find(|item| item.uuid == self.lobby.instance)
                .cloned()
        };
        if self.lobby.environment.manifest.is_some() {
            self.room_environment(ui, cover, route, target.as_ref());
        } else {
            // 手动端口、未授权分享和无法识别的房源仍保留原来的快速进入与复制地址。
            let detail = format!("{}   ·   {}", version, t("环境未知", "Environment unknown"));
            let title = t("已连接房主", "Connected to host");
            if scene::active() {
                // 先按实际选路文字预留右侧位置。信号与延迟直接落在玻璃内，不叠旧封面的深色角标。
                let status = route_text(route);
                let width = ui
                    .painter()
                    .layout_no_wrap(status.clone(), face(15., true), TEXT)
                    .size()
                    .x;
                let signal = cover.with_min_x(cover.right() - width.ceil() - 30.);
                let headline = cover.with_max_x(signal.left() - 16.);
                pane::scene_heading(ui, headline, "starlight", title, &detail);
                let icon = centered(signal.left_center() + vec2(10., 0.), 20.);
                glyph(ui, "signal", icon, MINT);
                let label = signal.with_min_x(icon.right() + 6.);
                line(ui, label, &status, 15., true, TEXT, Align::Max);
            } else {
                banner(ui, cover, "starlight", title, &detail, 0.);
                if cover.height() >= 148. {
                    badge(ui, cover, &route_text(route), "");
                }
            }
        }
        // 先检查普通启动互斥。占用期间不读取可能尚在更新的清单，解除占用后重新判断。
        let idle = target.as_ref().filter(|item| self.can_launch(item));
        if idle.is_none() {
            self.lobby.joinable = None;
        }
        let ready = idle.is_some_and(|item| self.lobby.can_join(item, false));
        let guide = t(
            "复制地址，在游戏内选择「直接连接」",
            "Copy the address for Direct Connection in game",
        );
        let tip = format!("{guide}\n{address}");
        // 无法快速加入时，把唯一的复制入口移到主操作位，地址仍由当前会话实时提供。
        self.lobby.copy(
            ui,
            if ready { direct } else { play },
            &address,
            if ready || play.width() < 60. {
                ""
            } else {
                t("复制地址", "Copy address")
            },
            &tip,
            if ready { Tone::Plain } else { Tone::Primary },
        );
        if ready
            && btn(
                ui,
                play,
                "play",
                if play.width() < 60. { "" } else { t("启动并加入", "Play together") },
                t("启动并加入", "Play together"),
                Tone::Primary,
            )
            .clicked()
            && let Some(item) = idle
        {
            if self.lobby.can_join(item, true) {
                let result = self.start_target(item.clone(), Some(Quick::Room(local)));
                self.report(result);
            } else {
                ui.ctx().request_repaint();
            }
        }
        if btn(
            ui,
            end,
            "signout",
            if compact { "" } else { t("离开房间", "Leave") },
            t(
                "断开连接，保留游戏运行",
                "Disconnect and keep the game running",
            ),
            Tone::Plain,
        )
        .clicked()
        {
            self.lobby.leave();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_regression_room_quick_play() -> Result<()> {
        // 不创建真实网络会话，仅模拟实例从待准备变为已准备，随后模板在点击前被替换。
        let temporary = tempfile::tempdir()?;
        let folder = temporary.path().join("instances/room");
        std::fs::create_dir_all(folder.join(".minecraft"))?;
        let index = library::component_index("1.20.1", "", "")?;
        let item = library::stage_mmc(&folder, "room", &index)?;
        let mut lobby = Lobby::default();
        assert_eq!(Quick::multiplayer_support(&item)?, None);
        assert!(lobby.can_join(&item, false));
        // 失败发生在写入版本文件之前。下一次绘制和再次确认都不能重复触发首启准备。
        lobby.unsupported_version(item.uuid.clone(), item.version.clone());
        assert!(!lobby.can_join(&item, false));
        assert!(!lobby.can_join(&item, true));
        let path = folder.join("version.json");
        let supported = json!({
            "id":"1.20.1","arguments":{"game":[{"value":["--quickPlayMultiplayer"]}]}
        });
        crate::io::write_json(&path, &supported)?;
        assert!(lobby.can_join(&item, true));
        let single = json!({
            "id":"1.20.1","arguments":{"game":[{"value":["--quickPlaySingleplayer"]}]}
        });
        crate::io::write_json(&path, &single)?;
        assert!(!lobby.can_join(&item, true));
        assert!(!lobby.can_join(&item, false));
        Ok(())
    }

    #[test]
    fn room_navigation_and_form() -> Result<()> {
        // 使用隔离的离线库检查窄窗口下的顶部入口和双栏表单。绘制页面不能主动访问中继。
        let tmp = tempfile::tempdir()?;
        let mut lib = Library::open(tmp.path().to_owned())?;
        lib.accounts.push(Account::local("Player")?);
        let ctx = Context::default();
        configure(&ctx);
        let mut app = Launcher::new(ctx.clone(), lib, None);
        app.switch(Page::Rooms);
        app.lobby.port = "50001".into();
        app.lobby.invite = "KO1-dummy-test".into();
        for (w, h) in [(790., 560.), (632., 448.)] {
            let frame = ctx.run(
                RawInput {
                    screen_rect: Some(rect(0., 0., w, h)),
                    ..Default::default()
                },
                |ctx| app.frame(ctx),
            );
            let labels: Vec<_> = frame
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(text) => Some(text.galley.text()),
                    _ => None,
                })
                .collect();
            assert!(
                labels.contains(&t("生成邀请码", "Create invite"))
                    && labels.contains(&t("连接房主", "Connect to host")),
                "{labels:?}"
            );
            assert!(!labels.iter().any(|label| label.contains("dummy-test")));
            assert!(!app.lobby.active());
        }
        Ok(())
    }
}
