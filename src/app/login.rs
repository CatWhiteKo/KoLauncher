//! 登录表单只展示授权入口和用户短码。替换任务时旧通道失效，不能意外切换玩家。
use crate::locale::tr;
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
                // 续期独立绑定的玩家仅刷新该账号，保持当前全局身份和衣柜缓存一致。
                Ok(player) if verifying && self.authorizing.is_some() && self.lib.accounts.first().is_some_and(|a|!a.uuid.eq_ignore_ascii_case(&player.account.uuid)) => {
                    match self.lib.refresh_bound(&player.account){
                        Ok(())=>{self.login=None; self.launch_verified(player);}
                        Err(e)=>login.error=format!("{e:#}"),
                    }
                }
                Ok(player) => match self.lib.choose(player.account.clone()) {
                    Ok(()) => {
                        self.login = None;
                        self.player = Some(player.clone());
                        if self.authorizing.is_none() {
                            // 启动游戏的自动续期已经检查过许可，不需要再次下载完整衣柜。
                            self.wardrobe.logged_in();
                        }
                        // 账号中心也会定向重新验证某个 UUID，只有启动流程具有待执行的游戏任务。
                        if verifying && self.authorizing.is_some() {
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
        // 左侧完整保留山谷插画，账号操作使用实色面板。窗口缩小时优先保证表单宽度。
        let content = Rect::from_min_max(area.min + vec2(0., 52.), area.max);
        let width = (area.width() * 0.42).clamp(378., 488.);
        let split = content.right() - width;
        let art = Rect::from_min_max(content.min, pos2(split, content.bottom()));
        scene(ui, "valley", art);
        self.drag_region(ui, art, "cover");
        let panel = Rect::from_min_max(pos2(split, content.top()), content.max);
        ui.painter().rect_filled(panel, 0, SURFACE);
        ui.painter()
            .vline(split, panel.y_range(), Stroke::new(1.0_f32, DIVIDER));
        let Some(login) = &mut self.login else { return };
        let verifying = login.expected.is_some();
        let busy = login.task.is_some();
        let back = !self.lib.accounts.is_empty();
        let w = (width - 64.).min(338.);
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
        let extra = if login.error.is_empty() { 0. } else { 54. };
        let mut y = (panel.center().y - (274. + extra) * 0.5).max(panel.top() + 54.);
        let title = if verifying {
            tr("验证微软账号")
        } else if back {
            tr("添加账号")
        } else {
            tr("登录游戏")
        };
        glyph(ui, "fox", rect(x, y, 64., 46.), TEXT);
        y += 58.;
        line(ui, rect(x, y, w, 33.), title, 26., true, TEXT, Align::Min);
        y += 40.;
        // 两种账号入口始终在相同位置，切换时保留尚未提交的离线昵称。
        if !verifying && !busy {
            let tabs = rect(x, y, w, 36.);
            ui.painter().rect_filled(tabs, 9, BG);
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
            y += 44.;
        }
        // 切换登录方式或进入授权步骤时过渡表单，保留左侧插画、标题和方式选择栏。
        liquid::page(ui, "login-method", (login.offline, verifying, busy));
        let detail = if login.offline {
            tr("可用于单人游戏和支持离线登录的服务器。")
        } else if login.checking {
            tr("正在验证游戏许可…")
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
        line(
            ui,
            rect(x, y, w, 24.),
            detail,
            15.,
            false,
            MUTED,
            Align::Min,
        );
        y += 33.;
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
            y += 50.;
            if btn(ui, rect(x, y, w, 40.), "", tr("使用此角色"), "", Tone::Primary).clicked()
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
        } else if btn(
            ui,
            rect(x, y, w, 40.),
            "microsoft",
            tr("在浏览器中登录"),
            "",
            Tone::Login,
        )
        .clicked()
        {
            login.begin(ui.ctx(), Method::Browser, None);
        }
        if !busy || (!login.device && login.link.is_some()) {
            let device = if busy {
                tr("改用设备码登录")
            } else {
                tr("使用设备码登录")
            };
            if btn(
                ui,
                rect(x, y + 48., w, 34.),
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
    }
}
