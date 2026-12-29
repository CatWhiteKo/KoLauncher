//! 主页面的公网联机工作区。页面只保留本次选择和临时邀请码，网络会话独立于页面生命周期。
use super::*;
use crate::rooms::{Local, Request, Route, Session, State, t};
use crate::settings::saves::Quick;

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
    }

    pub(super) fn unsupported_version(&mut self, uuid: String, version: String) {
        // 派发中的选择可能已改变，拒绝结果不能落在当前选中的其他实例上。
        self.unsupported.insert(uuid, version);
        self.joinable = None;
    }

    pub(super) fn invalidate_joinable(&mut self) {
        // 普通启动也可能刚刚写入运行记录。下次展示时重读真实模板，未准备实例仍沿用确证结果。
        self.joinable = None;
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
            if self.page != Page::Rooms {
                self.notice = Some((message.clone(), Instant::now() + Duration::from_secs(5)));
            }
            self.lobby.failure = message;
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(Duration::from_millis(
                if matches!(state, State::Connecting) {
                    200
                } else {
                    1000
                },
            ));
        }
    }

    pub(super) fn room_page(&mut self, ui: &mut Ui, canvas: Rect) {
        let area = canvas.shrink2(vec2((canvas.width() * 0.024).clamp(14., 34.), 16.));
        let state = self.lobby.session.as_ref().map(Session::state);
        match state {
            None => {
                let sources = self.room_sources();
                self.lobby.entry(ui, area, sources);
            }
            Some(State::Connecting) => {
                let hosting = self.lobby.sharing.is_some();
                let title = if hosting {
                    t("正在创建房间", "Creating room")
                } else {
                    t("正在连接房主", "Connecting to host")
                };
                banner(
                    ui,
                    area,
                    if hosting { "relay" } else { "starlight" },
                    title,
                    "iroh",
                    156.,
                );
                ui.put(
                    centered(area.center(), 44.),
                    Spinner::new().color(Color32::WHITE),
                );
                let cancel =
                    Rect::from_center_size(area.right_bottom() - vec2(90., 48.), vec2(124., 40.));
                if btn(ui, cancel, "close", t("取消", "Cancel"), "", Tone::Glass).clicked() {
                    self.lobby.leave();
                }
            }
            Some(State::Hosting {
                code,
                version,
                peers,
            }) => {
                self.lobby
                    .hosting(ui, area, code.as_deref(), &version, &peers);
            }
            Some(State::Joined {
                local,
                version,
                route,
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

/// 错误显示在原操作下方，极窄窗口保留悬停全文；只有输入有误时才占用空间。
fn feedback(ui: &Ui, area: Rect, failure: &str) -> Rect {
    if failure.is_empty() {
        return area;
    }
    let note = rect(area.left(), area.bottom() - 26., area.width(), 26.);
    line(ui, note, failure, 14., false, ERROR, Align::Center);
    ui.interact(note, ui.id().with("room-error"), Sense::hover())
        .on_hover_text(failure);
    area.with_max_y(note.top() - 6.)
}

impl Lobby {
    /// 左侧分享本机世界，右侧使用好友的邀请码。两个操作各有独立的回车路径。
    fn entry(&mut self, ui: &mut Ui, area: Rect, sources: Vec<SourceRow>) {
        let area = feedback(ui, area, &self.failure);
        let gap = (area.width() * 0.018).clamp(12., 24.);
        let w = (area.width() - gap) * 0.5;
        let height = (area.height() * 0.10).clamp(40., 50.);
        let action = rect(area.left(), area.bottom() - height, w, height);
        let input = action.translate(vec2(0., -height - 10.));
        let cover = rect(area.left(), area.top(), w, input.top() - area.top() - 14.);
        let right = vec2(w + gap, 0.);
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
        banner(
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
            0.,
        );
        banner(
            ui,
            cover.translate(right),
            "starlight",
            t("加入房间", "Join a room"),
            t(
                "使用好友分享的 KO1- 邀请码",
                "Use a friend's KO1- invitation",
            ),
            0.,
        );
        let manual_title = t("本机游戏端口", "Local game port");
        let mut submit = false;
        if manual {
            // 没有候选项时仅保留端口输入；有候选项则可以直接切回下拉列表。
            let mut port_area = input;
            if !sources.is_empty() {
                let back = input.with_max_x(input.left() + height);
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

    fn hosting(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        code: Option<&str>,
        version: &str,
        peers: &[Option<Route>],
    ) {
        let Some(row) = &self.sharing else { return };
        let bar = area.with_min_y(area.bottom() - 48.);
        let cover = area.with_max_y(bar.top() - 14.);
        // 显示启动器连接数。游戏中的实际玩家可能更少，绝不把服务器探测连接当作玩家。
        let count = peers.len();
        let title = if crate::locale::english() {
            format!("{count} connected")
        } else {
            format!("{count} 位好友已连接")
        };
        let info = format!("{}  ·  {}  ·  {}", row.title, row.port, version);
        banner(ui, cover, "relay", &title, &info, 0.);
        let direct = peers.iter().flatten().filter(|path| path.direct).count();
        let relay = peers.iter().flatten().count() - direct;
        let status = if count == 0 {
            t("等待好友加入", "Waiting for friends").to_owned()
        } else {
            format!(
                "{} {direct}    {} {relay}",
                t("直连", "Direct"),
                t("中继", "Relay")
            )
        };
        let details = peers
            .iter()
            .enumerate()
            .map(|(index, path)| format!("{}   {}", index + 1, route_text(*path)))
            .collect::<Vec<_>>()
            .join("\n");
        badge(ui, cover, &status, &details);
        // 中继暂时不可达时不提供旧邀请码，已直连的访客可继续使用当前会话。
        let end = bar.with_min_x(bar.right() - 154.);
        let invite = bar.with_max_x(end.left() - 12.);
        if let Some(code) = code {
            self.copy(
                ui,
                invite,
                code,
                t("复制邀请码", "Copy invite code"),
                t(
                    "仅与可信好友分享，关闭房间后失效",
                    "Share only with trusted friends. Expires when the room closes.",
                ),
                Tone::Primary,
            );
        } else {
            line(
                ui,
                invite,
                t("正在重连中继…", "Reconnecting to relay…"),
                16.,
                true,
                MUTED,
                Align::Center,
            );
        }
        if btn(
            ui,
            end,
            "stop",
            t("关闭房间", "Close room"),
            t(
                "断开所有好友，保留游戏运行",
                "Disconnect friends and keep the game running",
            ),
            Tone::Stop,
        )
        .clicked()
        {
            self.leave();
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
        let bar = area.with_min_y(area.bottom() - 46.);
        let cover = area.with_max_y(bar.top() - 14.);
        banner(
            ui,
            cover,
            "starlight",
            t("已连接房主", "Connected to host"),
            version,
            250.,
        );
        badge(ui, cover, &route_text(route), "");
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
                (
                    item.uuid.clone(),
                    format!("{}  ·  {}", item.label(), item.version),
                )
            })
            .collect();
        let mut selected = items
            .iter()
            .find(|item| item.uuid == self.lobby.instance)
            .or_else(|| {
                items
                    .iter()
                    .find(|item| item.id == self.current && item.version == version)
            })
            .or_else(|| items.iter().find(|item| item.version == version))
            .or_else(|| items.iter().find(|item| item.id == self.current))
            .or_else(|| items.first())
            .map(|item| item.uuid.clone());
        let end = bar.with_min_x(bar.right() - 124.);
        let play = bar
            .with_min_x(end.left() - 180.)
            .with_max_x(end.left() - 12.);
        let pick = bar.with_max_x(play.left() - 12.);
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
            picker(
                ui,
                pick,
                "screen",
                t("选择实例", "Choose instance"),
                &options,
                &mut selected,
            );
            self.lobby.instance = selected.unwrap_or_default();
            items
                .into_iter()
                .find(|item| item.uuid == self.lobby.instance)
        };
        // 先检查普通启动互斥。占用期间不读取可能尚在更新的清单，解除占用后重新判断。
        let idle = target.filter(|item| self.can_launch(item));
        if idle.is_none() {
            self.lobby.joinable = None;
        }
        let ready = idle.is_some_and(|item| self.lobby.can_join(item, false));
        let direct = rect(cover.right() - 248., cover.bottom() - 70., 226., 44.);
        let guide = t(
            "复制地址，在游戏内选择「直接连接」",
            "Copy the address for Direct Connection in game",
        );
        let tip = if ready {
            guide.to_owned()
        } else {
            format!("{guide}\n{address}")
        };
        // 无法快速加入时，把唯一的复制入口移到主操作位，地址仍由当前会话实时提供。
        self.lobby.copy(
            ui,
            if ready { direct } else { play },
            &address,
            if ready {
                &address
            } else {
                t("复制地址", "Copy address")
            },
            &tip,
            if ready { Tone::Glass } else { Tone::Primary },
        );
        if ready
            && btn(
                ui,
                play,
                "play",
                t("启动并加入", "Play together"),
                "",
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
            t("离开房间", "Leave"),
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
