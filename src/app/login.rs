//! 登录表单只展示授权入口和用户短码。替换任务时旧通道失效，不能意外切换玩家。
use super::*;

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
    task: Option<Task<Player>>,
    events: Option<Receiver<AuthEvent>>,
    link: Option<(String, String)>,
    device: bool,
    checking: bool,
    error: String,
}

impl Login {
    pub fn for_launch(account: Account) -> Self {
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
        self.task = Some(Task::start(ctx, "登录微软", move |job| {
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
                self.error = "无法打开默认浏览器，请重试。".into()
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
            let verifying = login.expected.is_some();
            match result {
                Ok(player) => match self.lib.choose(player.account.clone()) {
                    Ok(()) => {
                        self.login = None;
                        self.player = Some(player.clone());
                        if verifying {
                            self.launch_verified(player);
                        }
                    }
                    Err(e) => login.error = format!("{e:#}"),
                },
                Err(e) => {
                    eprintln!("微软登录未完成，{e:#}");
                    login.error = format!("{e:#}");
                }
            }
        }
    }

    pub(super) fn login_view(&mut self, ui: &mut Ui, area: Rect) {
        panorama(ui, "valley", area, true);
        self.drag_region(ui, area, "cover");
        let Some(login) = &mut self.login else { return };
        let verifying = login.expected.is_some();
        let busy = login.task.is_some();
        let back = !self.lib.accounts.is_empty();
        let x = area.left() + (area.width() - 322.) / 9.;
        let extra = if back { 52. } else { 0. } + if login.error.is_empty() { 0. } else { 50. };
        let height = if login.offline {
            318.
        } else if verifying && !busy {
            270.
        } else {
            332.
        };
        let mut y = (area.center().y + 19. - (height + extra) * 0.5).max(area.top() + 65.);
        if back {
            if btn(
                ui,
                rect(x, y, 40., 40.),
                "back",
                "",
                "返回启动器",
                Tone::Glass,
            )
            .clicked()
                || (accepts_shortcuts(ui)
                    && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)))
            {
                self.login = None;
                if verifying {
                    self.authorizing = None;
                }
                return;
            }
            y += 52.;
        }
        glyph(ui, "fox", rect(x, y, 84., 60.), TEXT);
        y += 73.;
        let title = if verifying {
            "验证微软账号"
        } else if login.offline {
            "离线登录"
        } else {
            "添加账号"
        };
        line(
            ui,
            rect(x, y, 340., 48.),
            title,
            34.,
            true,
            TEXT,
            Align::Min,
        );
        y += 52.;
        let detail = if login.offline {
            "适用于单人游戏和支持离线登录的服务器。"
        } else if login.checking {
            "正在验证游戏许可…"
        } else if login.link.is_some() && login.device {
            if login.copied.is_some() {
                "设备码已复制，请在微软验证页粘贴。"
            } else {
                "请点击设备码重试复制，或手动输入。"
            }
        } else if login.link.is_some() {
            "请在浏览器中登录，授权后会自动继续。"
        } else if busy && login.device {
            "正在获取设备代码…"
        } else if busy {
            "正在打开微软登录页…"
        } else {
            "使用拥有 Minecraft Java 版的微软账号。"
        };
        line(
            ui,
            rect(x, y, 356., 28.),
            detail,
            15.,
            false,
            Color32::from_rgb(225, 233, 235),
            Align::Min,
        );
        y += 45.;
        if !login.error.is_empty() {
            let box_ = rect(x, y, 340., 44.);
            let mut nested = ui.new_child(UiBuilder::new().max_rect(box_));
            ScrollArea::vertical()
                .max_height(44.)
                .show(&mut nested, |ui| {
                    ui.colored_label(ERROR, &login.error);
                });
            y += 50.;
        }
        if login.offline {
            // 不对输入截断，避免粘贴过长昵称后意外创建同名前缀的角色。
            let input = ui.place(
                rect(x, y, 322., 48.),
                TextEdit::singleline(&mut login.input)
                    .hint_text("玩家名，3–16 位字母、数字或下划线")
                    .font(face(15., false))
                    .margin(Margin::symmetric(12, 10))
                    .vertical_align(Align::Center)
                    .desired_width(322.)
                    .id_source("local-player"),
            );
            if login.focus {
                input.request_focus();
                login.focus = false;
            }
            if input.changed() {
                login.error.clear();
            }
            y += 62.;
            if btn(ui, rect(x, y, 322., 50.), "", "使用此角色", "", Tone::Login).clicked()
                || (input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
            {
                match Account::local(&login.input).and_then(|user| self.lib.choose(user)) {
                    Ok(()) => {
                        self.login = None;
                        self.player = None;
                        return;
                    }
                    Err(e) => {
                        login.error = format!("{e:#}");
                        login.focus = true;
                    }
                }
            }
            if btn(
                ui,
                rect(x, y + 62., 322., 38.),
                "back",
                "返回微软登录",
                "",
                Tone::Link,
            )
            .clicked()
            {
                login.offline = false;
                login.error.clear();
            }
            return;
        }
        if let Some((_, code)) = &login.link {
            let left = if code.is_empty() { 0. } else { 160. };
            if !code.is_empty()
                && btn(
                    ui,
                    rect(x, y, 150., 47.),
                    if login.copied.is_some() {
                        "check"
                    } else {
                        "copy"
                    },
                    code,
                    "复制设备代码",
                    Tone::Glass,
                )
                .clicked()
            {
                login.copied = None;
                login.copied = CopiedCode::write(code);
            }
            if btn(
                ui,
                rect(x + left, y, 322. - left, 47.),
                "link",
                "打开浏览器",
                "",
                Tone::Primary,
            )
            .clicked()
            {
                login.open();
            }
            y += 59.;
        }
        if busy {
            if btn(ui, rect(x, y, 322., 50.), "", "取消验证", "", Tone::Login).clicked() {
                login.stop();
            }
        } else if btn(
            ui,
            rect(x, y, 322., 50.),
            "microsoft",
            "使用微软登录",
            "",
            Tone::Login,
        )
        .clicked()
        {
            login.begin(ui.ctx(), Method::Browser, None);
        }
        if !busy || (!login.device && login.link.is_some()) {
            let device = if busy {
                "改用设备码登录"
            } else {
                "使用设备码登录"
            };
            if btn(
                ui,
                rect(x, y + 61., 322., 38.),
                "",
                device,
                "在其他设备上验证",
                Tone::Link,
            )
            .clicked()
            {
                login.begin(ui.ctx(), Method::Device, None);
            }
        }
        if !busy
            && !verifying
            && btn(
                ui,
                rect(x, y + 111., 322., 48.),
                "user",
                "离线登录",
                "",
                Tone::Glass,
            )
            .clicked()
        {
            login.error.clear();
            login.offline = true;
            login.focus = true;
        }
    }
}
