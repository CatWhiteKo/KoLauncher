//! 登录表单只展示授权入口和用户短码。替换任务时旧通道失效，不能意外切换玩家。
use crate::locale::tr;
use super::*;

/// 各微软账号的进程内会话索引。重启后由后台任务从系统密钥环按需恢复。
#[derive(Default)]
pub(super) struct Sessions(HashMap<String, Player>);

impl Sessions {
    pub(super) fn get(&self, account: &Account) -> Option<&Player> {
        // 官方档案已规范化为小写。日常逐帧检查续期时间时直接借用 UUID，避免分配临时字符串。
        self.0
            .get(&account.uuid)
            .or_else(|| self.0.get(&account.uuid.to_ascii_lowercase()))
            .filter(|player| player.belongs_to(account))
    }

    pub(super) fn remember(&mut self, player: Player) {
        self.0.insert(player.account.uuid.to_ascii_lowercase(), player);
    }

    pub(super) fn remove(&mut self, account: &Account) {
        self.0.remove(&account.uuid.to_ascii_lowercase());
    }
}

/// 只记录当前会话已成功写入的短码，设备长码从未进入此模块。
struct CopiedCode {
    clipboard: arboard::Clipboard,
    code: String,
    #[cfg(windows)]
    sequence: u32,
}

impl CopiedCode {
    fn write(code: &str) -> Option<Self> {
        let mut clipboard = arboard::Clipboard::new().ok()?;
        let writer = clipboard.set();
        // 系统提供相应标志时，避免设备短码进入云剪贴板和历史列表。
        #[cfg(windows)]
        let writer = {
            use arboard::SetExtWindows;
            writer.exclude_from_monitoring()
        };
        #[cfg(target_os = "macos")]
        let writer = {
            use arboard::SetExtApple;
            writer.exclude_from_history()
        };
        writer.text(code).ok()?;
        // 仅写入并读回成功才显示“已复制”。系统正忙时始终可手动输入。
        #[cfg(windows)]
        let sequence =
            unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() };
        if clipboard.get_text().ok()?.as_str() != code {
            return None;
        }
        Some(Self {
            clipboard,
            code: code.to_owned(),
            #[cfg(windows)]
            sequence,
        })
    }
}

impl Drop for CopiedCode {
    fn drop(&mut self) {
        // 授权完成、取消或过期时清理仍属于本次授权的短码。其他程序写入的新内容保持原样。
        #[cfg(windows)]
        if self.sequence == 0
            || self.sequence
                != unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() }
        {
            return;
        }
        if self
            .clipboard
            .get_text()
            .is_ok_and(|text| text == self.code)
        {
            let _ = self.clipboard.clear();
        }
    }
}

#[derive(Default)]
pub(super) struct Login {
    copied: Option<CopiedCode>,
    expected: Option<Account>,
    offline: bool,
    input: String,
    focus: bool,
    task: Option<Task<account::Authorized>>,
    events: Option<Receiver<AuthEvent>>,
    link: Option<(String, String)>,
    device: bool,
    checking: bool,
    error: String,
}

impl Login {
    /// 重新验证已有账号时绑定目标 UUID。启动游戏和账号中心重登共享同一个入口。
    pub fn for_account(account: Account) -> Self {
        Self {
            expected: Some(account),
            ..Self::default()
        }
    }

    pub fn begin(&mut self, ctx: &Context, method: Method, cached: Option<Player>) {
        // 取消已有浏览器监听或设备轮询，按本次点击的方式建立独立验证任务。
        self.stop();
        self.device = matches!(method, Method::Device);
        self.checking = matches!(method, Method::Resume);
        let (send, events) = mpsc::channel();
        let repaint = ctx.clone();
        let expected = self.expected.clone();
        self.events = Some(events);
        self.task = Some(Task::start(ctx, tr("登录微软"), move |job| {
            account::authenticate(
                method,
                expected,
                cached,
                move |event| {
                    let _ = send.send(event);
                    repaint.request_repaint();
                },
                job,
            )
        }));
    }

    fn stop(&mut self) {
        self.task = None;
        self.events = None;
        self.copied = None;
        self.link = None;
        self.checking = false;
        self.error.clear();
    }

    fn open(&mut self) {
        if let Some((link, code)) = &self.link {
            // 只在设备码流复制短码，浏览器授权 URL 不写入剪贴板或错误提示。
            if !code.is_empty() {
                self.copied = None;
                self.copied = CopiedCode::write(code);
            }
            self.error.clear();
            if open::that_detached(link).is_err() {
                self.error = tr("无法打开默认浏览器，请重试。").into()
            }
        }
    }
}

impl Launcher {
    pub(super) fn poll_login(&mut self) {
        let Some(login) = &mut self.login else { return };
        while let Some(event) = login.events.as_ref().and_then(|rx| rx.try_recv().ok()) {
            match event {
                AuthEvent::Open { url, code } => {
                    login.link = Some((url, code));
                    login.checking = false;
                    login.open();
                }
                AuthEvent::Checking => {
                    login.copied = None;
                    login.link = None;
                    login.checking = true;
                }
            }
        }
        if let Some(result) = Task::take(&mut login.task) {
            login.stop();
            let launching = login.expected.is_some() && self.authorizing.is_some();
            let warning = result.as_ref().ok().and_then(|auth| auth.warning);
            match result {
                Ok(mut auth) => {
                    let player = &auth.player;
                    // 实例绑定的副账号也缓存自己的会话，但不改变全局账号顺序。
                    let bound = launching && self.lib.accounts.first().is_some_and(|a| {
                        !a.uuid.eq_ignore_ascii_case(&player.account.uuid)
                    });
                    let saved = if bound {
                        self.lib.refresh_bound(&player.account)
                    } else {
                        self.lib.choose(player.account.clone())
                    };
                    match saved {
                        Ok(()) => {
                            self.login = None;
                            self.sessions.remember(player.clone());
                            // 只有当前账号的新登录档案才交给衣柜；启动绑定副账号的实例不改首页角色。
                            let launch = launching.then(|| player.clone());
                            if !bound && auth.has_profile() {
                                // 凭据写入警告由本登录页统一提示，不在衣柜重复展示。
                                auth.warning = None;
                                self.wardrobe.signed_in(&self.ctx, auth);
                            }
                            if let Some(player) = launch {
                                self.launch_verified(player);
                            }
                        }
                        Err(e) => login.error = format!("{e:#}"),
                    }
                }
                Err(e) => {
                    eprintln!("微软登录未完成，{e:#}");
                    login.error = format!("{e:#}");
                }
            }
            if let Some(message) = warning {
                self.warn(tr(message));
            }
        }
    }

    pub(super) fn login_view(&mut self, ui: &mut Ui, area: Rect) {
        // 登录页按内容分栏，窄窗压缩外边距，保留昵称输入和设备码的可用宽度。
        let content = area.with_min_y(area.top() + 52.);
        let inset = (area.width() * 0.019).clamp(12., 24.);
        let panel = if scene::active() {
            // 登录、添加和重验证使用同一块独立玻璃。按内容约束高度，给左侧世界和右侧输入都留足空间。
            let gutter = scene::gutter(content);
            let size = vec2(
                (area.width() * 0.37).clamp(350., 448.),
                (content.height() - 2. * gutter).min(496.),
            );
            let edge = (content.width() - size.x) * 0.12;
            let center = content.right_center() - vec2(size.x * 0.5 + edge, 0.);
            let panel = Rect::from_center_size(center, size);
            scene::panel(ui, panel);
            panel
        } else {
            let width = (area.width() * 0.43).clamp(350., 508.);
            content.with_min_x(content.right() - width)
        };
        let split = panel.left();
        let width = panel.width();
        let art = content.with_max_x(split).shrink2(vec2(inset, inset));
        if !scene::active() {
            ui.painter().rect_filled(content, 0, BG);
            // 竖幅以飞船和小屋为中心裁剪，超宽比例恢复居中取景。外部图片保持用户原始中心。
            let texture = crate::design::theme::background(ui, "starlight");
            let ratio = art.size() / texture.size_vec2();
            let span = ratio / ratio.max_elem();
            let focus = match texture.name().as_str() {
                "sky" => 0.78,
                "starlight" => 0.79,
                "valley" => 0.73,
                _ => 0.5,
            };
            let left = (focus - span.x * 0.5).clamp(0., (1. - span.x).max(0.));
            Image::new((texture.id(), art.size()))
                .uv(rect(left, (1. - span.y) * 0.5, span.x, span.y))
                .corner_radius(CORNER_RADIUS)
                .paint_at(ui, art);
            crate::design::theme::shade(ui, art, CORNER_RADIUS);
        }
        self.drag_region(ui, art, "cover");
        let Some(login) = &mut self.login else { return };
        let verifying = login.expected.is_some();
        let busy = login.task.is_some();
        let back = !self.lib.accounts.is_empty();
        let w = (width - 48.).min(360.);
        let x = panel.center().x - w * 0.5;
        let escape =
            accepts_shortcuts(ui) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        // 验证中先取消任务，离线表单回到方式选择，再次返回才退出账号页。
        if escape && busy {
            login.stop();
            return;
        }
        if escape && login.offline {
            login.offline = false;
            login.error.clear();
            return;
        }
        if back
            && (btn(
                ui,
                rect(split + 16., panel.top() + 14., 34., 34.),
                "back",
                "",
                tr("返回启动器"),
                Tone::Tab,
            )
            .clicked()
                || escape)
        {
            self.login = None;
            if verifying {
                self.authorizing = None;
            }
            return;
        }
        // 将标题、提示与表单整体居中。错误信息使用预留滚动区，最小窗口也能操作底部按钮。
        // 账号切换保持页签不动。仅在错误展开时为详细信息让位，矮窗口收紧图文间距。
        let short = panel.height() < 464.;
        let extra = 54. * liquid::ease(ui.ctx(), ui.id().with("login-error"), !login.error.is_empty());
        let height = if short { 258. } else { 320. };
        let mut y = (panel.center().y - (height + extra) * 0.5)
            .max(panel.top() + if back { 50. } else { 12. });
        let title = if verifying {
            tr("验证微软账号")
        } else if back {
            tr("添加账号")
        } else {
            tr("登录游戏")
        };
        // 狐狸标识和标题沿表单的中心线排列，小窗口内保留全部授权方式。
        let fox = if short { 40. } else { 62. };
        glyph(ui, "fox", rect(panel.center().x - fox * 0.7, y, fox * 1.4, fox), TEXT);
        y += fox + if short { 6. } else { 12. };
        line(ui, rect(x, y, w, 39.), title, if short { 26. } else { 31. }, true, TEXT, Align::Center);
        y += if short { 45. } else { 56. };
        // 两种账号入口始终在相同位置，切换时保留尚未提交的离线昵称。
        if !verifying && !busy {
            let tabs = rect(x, y, w, 36.);
            // 选项轨道压低一层，当前登录方式继续由原有滑块表示。
            scene::track(ui, tabs, BG);
            let slot = |index: usize| {
                rect(
                    x + 3. + (w - 6.) * 0.5 * index as f32,
                    y + 3.,
                    (w - 6.) * 0.5,
                    30.,
                )
            };
            let previous = login.offline;
            liquid::selection(
                ui,
                ui.id().with("account-method"),
                slot(previous as usize),
                ACCENT_FILL,
            );
            for (index, label) in [tr("微软账号"), tr("离线角色")].into_iter().enumerate() {
                let selected = previous == (index == 1);
                if btn(
                    ui,
                    slot(index),
                    "",
                    label,
                    "",
                    if selected { Tone::Selected } else { Tone::Tab },
                )
                .clicked()
                    && !selected
                {
                    login.offline = index == 1;
                    login.focus = login.offline;
                    login.error.clear();
                    ui.ctx().request_repaint();
                }
            }
            y += if short { 43. } else { 52. };
        }
        // 仅让当前表单内容沿同一轨迹交接，旧授权信息不会进入原生转场缓存。
        let state = (login.offline, verifying, busy, login.checking, login.link.is_some(), login.error.is_empty());
        let form = panel.with_min_y(y);
        let mut selected = false;
        liquid::content(ui, "login-method", state, form, |ui| {
            let detail = if login.offline {
                tr("可用于单人游戏和支持离线登录的服务器。")
            } else if login.checking {
                tr("正在准备游戏会话…")
            } else if login.link.is_some() && login.device {
                if login.copied.is_some() {
                    tr("设备码已复制，请在微软验证页粘贴。")
                } else {
                    tr("请点击设备码重试复制，或手动输入。")
                }
            } else if login.link.is_some() {
                tr("请在浏览器中登录，授权后会自动继续。")
            } else if busy && login.device {
                tr("正在获取设备代码…")
            } else if busy {
                tr("正在打开微软登录页…")
            } else {
                tr("请使用拥有 Minecraft Java 版的账号。")
            };
            // 英文授权说明可能跨两行，按真实排版高度给下面的操作让位。
            let explanation = ui.painter().layout(detail.to_owned(), face(14., false), MUTED, w);
            let h = explanation.size().y.max(22.);
            let caption = rect(x, y, w, h);
            let origin = Align2::CENTER_CENTER.align_size_within_rect(explanation.size(), caption).min;
            ui.painter().galley(origin, explanation, MUTED);
            y += h + if short { 8. } else { 15. };
            if busy {
                liquid::progress(
                    ui,
                    ui.id().with("auth-progress"),
                    rect(x, y - 6., w, 3.),
                    None,
                    MINT,
                );
                y += 8.;
            }
            if !login.error.is_empty() {
                let box_ = rect(x, y, w, 44.);
                let mut nested = ui.new_child(UiBuilder::new().max_rect(box_));
                ScrollArea::vertical()
                    .max_height(44.)
                    .show(&mut nested, |ui| {
                        ui.colored_label(ERROR, &login.error);
                    });
                y += 54.;
            }
            if login.offline {
                // 不对输入截断，避免粘贴过长昵称后意外创建同名前缀的角色。
                let area = rect(x, y, w, 40.);
                let id = ui.id().with("local-player");
                liquid::field(ui, id, area, login.focus || ui.memory(|m| m.has_focus(id)));
                let input = ui.place(
                    area,
                    TextEdit::singleline(&mut login.input)
                        .frame(false)
                        .hint_text(tr("玩家名，3–16 位字母、数字或下划线"))
                        .font(face(15., false))
                        .margin(Margin::symmetric(12, 10))
                        .vertical_align(Align::Center)
                        .desired_width(w)
                        .id(id),
                );
                if login.focus {
                    input.request_focus();
                    login.focus = false;
                }
                if input.changed() {
                    login.error.clear();
                }
                y += if short { 48. } else { 54. };
                if btn(ui, rect(x, y, w, 44.), "user", tr("使用此角色"), "", Tone::Primary).clicked()
                    || (input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
                {
                    match Account::local(&login.input).and_then(|user| self.lib.choose(user)) {
                        Ok(()) => {
                            // 先完成本帧图元提交，退出闭包后再释放账号表单。
                            selected = true;
                            return;
                        }
                        Err(e) => {
                            login.error = format!("{e:#}");
                            login.focus = true;
                        }
                    }
                }
                return;
            }
            if let Some((_, code)) = &login.link {
                let left = if code.is_empty() { 0. } else { w * 0.5 };
                if !code.is_empty()
                    && btn(
                        ui,
                        rect(x, y, left - 8., 40.),
                        if login.copied.is_some() {
                            "check"
                        } else {
                            "copy"
                        },
                        code,
                        tr("复制设备代码"),
                        Tone::Plain,
                    )
                    .clicked()
                {
                    login.copied = None;
                    login.copied = CopiedCode::write(code);
                }
                if btn(
                    ui,
                    rect(x + left, y, w - left, 40.),
                    "link",
                    tr("打开浏览器"),
                    "",
                    Tone::Primary,
                )
                .clicked()
                {
                    login.open();
                }
                y += 48.;
            }
            if busy {
                if btn(ui, rect(x, y, w, 40.), "", tr("取消验证"), "", Tone::Plain).clicked() {
                    login.stop();
                }
            } else {
                let retry = verifying && !login.error.is_empty() && self.authorizing.is_some();
                let width = if retry { (w - 8.) * 0.5 } else { w };
                if retry
                    && btn(
                        ui,
                        rect(x, y, width, 44.),
                        "",
                        tr("重试自动登录"),
                        "",
                        Tone::Primary,
                    ).clicked()
                {
                    let cached = login.expected.as_ref().and_then(|a| self.sessions.get(a)).cloned();
                    login.begin(ui.ctx(), Method::Resume, cached);
                }
                if btn(
                    ui,
                    rect(x + w - width, y, width, 44.),
                    if retry { "" } else { "microsoft" },
                    tr("在浏览器中登录"),
                    "",
                    Tone::Login,
                ).clicked() {
                    login.begin(ui.ctx(), Method::Browser, None);
                }
            }
            if !busy || (!login.device && login.link.is_some()) {
                let device = if busy {
                    tr("改用设备码登录")
                } else {
                    tr("使用设备码登录")
                };
                if btn(
                    ui,
                    rect(x, y + if short { 48. } else { 54. }, w, 34.),
                    "",
                    device,
                    tr("在其他设备上验证"),
                    Tone::Link,
                )
                .clicked()
                {
                    login.begin(ui.ctx(), Method::Device, None);
                }
            }
        });
        if selected {
            self.login = None;
        }
    }
}
