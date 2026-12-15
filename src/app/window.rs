//! 无边框主窗口、两级导航、账号菜单与后台下载栏。
use super::*;

const SOURCES: [(Page, &str, &str, Color32); 5] = [
    (
        Page::Vanilla,
        "游戏下载",
        "cube",
        Color32::from_rgb(255, 218, 152),
    ),
    (
        Page::Packs(Source::CurseForge),
        "CurseForge",
        "package",
        Color32::from_rgb(255, 172, 133),
    ),
    (
        Page::Packs(Source::Modrinth),
        "Modrinth",
        "mountain",
        Color32::from_rgb(123, 227, 171),
    ),
    (
        Page::Packs(Source::Ftb),
        "FTB 官方",
        "flame",
        Color32::from_rgb(255, 192, 105),
    ),
    (
        Page::Packs(Source::AtLauncher),
        "ATLauncher",
        "server",
        Color32::from_rgb(151, 197, 255),
    ),
];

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

    pub(super) fn mast(&mut self, ui: &mut Ui, body: Rect) {
        let x = body.left();
        let y = body.top();
        let right = body.right() - 12.;
        let large = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        self.drag_region(ui, rect(x, y, body.width(), 64.), "mast");
        glyph(ui, "ko", rect(x + 25., y + 15., 34., 34.), TEXT);
        line(
            ui,
            rect(x + 68., y + 10., 145., 44.),
            "KoLauncher",
            20.,
            true,
            TEXT,
            Align::Min,
        );
        for (index, (key, tip, command)) in [
            ("minimize", "最小化", ViewportCommand::Minimized(true)),
            (
                if large { "restore" } else { "maximize" },
                if large { "还原" } else { "最大化" },
                ViewportCommand::Maximized(!large),
            ),
            ("exit", "关闭", ViewportCommand::Close),
        ]
        .into_iter()
        .enumerate()
        {
            let box_ = rect(right - (3 - index) as f32 * 38., y + 15., 38., 34.);
            if btn(
                ui,
                box_,
                key,
                "",
                tip,
                if index == 2 {
                    Tone::Quit
                } else {
                    Tone::Caption
                },
            )
            .clicked()
            {
                ui.ctx().send_viewport_cmd(command);
            }
        }
        if self.login.is_some() {
            return;
        }
        let account = self.lib.accounts.first().cloned();
        if let Some(account) = account {
            let gear = rect(right - 173., y + 13., 38., 38.);
            ui.painter().rect_filled(
                rect(right - 126., y + 22., 1., 20.),
                0,
                Color32::from_white_alpha(50),
            );
            let tip = self.settings.hint();
            let r = hit(ui, gear, "global-settings", &tip);
            if r.hovered() {
                ui.painter()
                    .rect_filled(gear, 10, Color32::from_white_alpha(22));
            }
            glyph(
                ui,
                "gear",
                centered(gear.center(), 20.),
                if self.settings.active() { AMBER } else { TEXT },
            );
            if r.clicked() {
                self.open_settings("");
            }
            // 窄屏先省略昵称，保留可用头像与导航的间距，鼠标悬浮始终可见完整账号。
            let available = (gear.left() - body.center().x - 191.).min(184.);
            let width = if available >= 65. {
                52. + available.min(
                    ui.painter()
                        .layout_no_wrap(account.name.clone(), face(14., true), TEXT)
                        .size()
                        .x
                        + 6.,
                )
            } else {
                44.
            };
            let profile = rect(gear.left() - width - 5., y + 12., width, 40.);
            self.account_menu(ui, profile, &account);
            if self.page != Page::Library || !self.lib.instances.is_empty() {
                let start = (body.center().x - 114.).min(profile.left() - 236.);
                for (i, (page, key, title)) in [
                    (Page::Library, "grid", "实例库"),
                    (Page::Vanilla, "add", "添加实例"),
                ]
                .into_iter()
                .enumerate()
                {
                    let active = (page == Page::Library)
                        == matches!(self.page, Page::Library | Page::Mods(_));
                    let area = rect(start + i as f32 * 116., y + 8., 111., 48.);
                    if btn(
                        ui,
                        area,
                        key,
                        title,
                        "",
                        if active { Tone::NavOn } else { Tone::Nav },
                    )
                    .clicked()
                    {
                        self.switch(page);
                    }
                }
            }
        }
        if let Page::Mods(source) = self.page {
            self.mod_sources(ui, body, source);
        } else if self.page != Page::Library {
            // 次级来源只出现一次，按实际文字宽度布局并整体居中。
            let widths = SOURCES.map(|(_, text, _, _)| {
                ui.painter()
                    .layout_no_wrap(text.into(), face(14., false), TEXT)
                    .size()
                    .x
                    + 52.
            });
            let width = widths.iter().sum::<f32>() + 22.;
            let bar = rect(body.center().x - width * 0.5, y + 66., width, 45.);
            ui.painter().rect(
                bar,
                13,
                Color32::from_rgba_unmultiplied(14, 34, 45, 242),
                Stroke::new(1.0_f32, OUTLINE),
                StrokeKind::Inside,
            );
            let mut x = bar.left() + 5.;
            for ((page, text, key, color), w) in SOURCES.into_iter().zip(widths) {
                let area = rect(x, bar.top() + 5., w, 35.);
                let active = page == self.page;
                let r = hit(ui, area, ("source", text), text);
                if active || r.hovered() {
                    ui.painter().rect_filled(
                        area,
                        8,
                        if active {
                            Color32::from_rgb(40, 82, 87)
                        } else {
                            HOVER
                        },
                    );
                }
                glyph(
                    ui,
                    key,
                    centered(area.left_center() + vec2(22., 0.), 17.),
                    color,
                );
                line(
                    ui,
                    rect(x + 38., area.top(), w - 43., 35.),
                    text,
                    14.,
                    false,
                    if active { MINT } else { TEXT },
                    Align::Min,
                );
                if r.clicked() {
                    self.switch(page)
                }
                x += w + 3.;
            }
        }
    }

    fn account_menu(&mut self, ui: &mut Ui, area: Rect, account: &Account) {
        let response = hit(
            ui,
            area,
            "account",
            &format!("{} · 切换或添加账号", account.name),
        );
        if response.hovered() {
            ui.painter()
                .rect_filled(area, 10, Color32::from_white_alpha(22));
        }
        portrait(
            ui,
            centered(area.left_center() + vec2(22., 0.), 28.),
            &account.uuid,
        );
        if area.width() > 60. {
            line(
                ui,
                rect(
                    area.left() + 44.,
                    area.top(),
                    area.width() - 49.,
                    area.height(),
                ),
                &account.name,
                14.,
                true,
                TEXT,
                Align::Min,
            );
        }
        Popup::menu(&response).show(|ui| {
            ui.set_width(268.);
            let mut choice = None;
            ScrollArea::vertical().max_height(270.).show(ui, |ui| {
                for (index, user) in self.lib.accounts.iter().enumerate() {
                    let (area, r) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 40.), Sense::click());
                    if r.hovered() {
                        ui.painter().rect_filled(area, 8, HOVER);
                    }
                    let image = centered(area.left_center() + vec2(20., 0.), 22.);
                    if index == 0 {
                        glyph(ui, "check", image, MINT)
                    } else {
                        portrait(ui, image, &user.uuid)
                    }
                    line(
                        ui,
                        rect(area.left() + 42., area.top(), area.width() - 91., 40.),
                        &user.name,
                        14.,
                        false,
                        TEXT,
                        Align::Min,
                    );
                    line(
                        ui,
                        rect(area.right() - 46., area.top(), 36., 40.),
                        if user.offline() { "离线" } else { "微软" },
                        13.,
                        false,
                        MUTED,
                        Align::Max,
                    );
                    if r.on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(&user.name)
                        .clicked()
                    {
                        choice = Some(user.clone());
                        ui.close();
                    }
                }
            });
            if let Some(selected) = choice
                && selected != *account
            {
                self.leave_transfer();
                let result = self.lib.choose(selected);
                if self.report(result).is_some() {
                    self.player = None;
                }
            }
            ui.separator();
            let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.), Sense::hover());
            if btn(ui, area, "add", "添加账号", "", Tone::Link).clicked() {
                self.leave_transfer();
                self.login = Some(Login::default());
                ui.close();
            }
        });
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

    pub(super) fn status_bar(&mut self, ui: &Ui, area: Rect) {
        ui.painter()
            .rect_filled(area, 0, Color32::from_rgb(23, 44, 56));
        ui.painter()
            .hline(area.x_range(), area.top(), Stroke::new(1.0_f32, OUTLINE));
        let point = area.left_center();
        if let Some(t) = &self.transfer {
            let job = t.job();
            let progress = job.snapshot();
            let phase = if job.cancelled() {
                "正在取消"
            } else {
                &progress.phase
            };
            let text = format!("{}   ·   {phase}", t.title);
            glyph(ui, "download", centered(point + vec2(40., 0.), 21.), AMBER);
            let span = area.width() * 0.51;
            let label = rect(point.x + 64., area.top(), span - 76., area.height());
            line(ui, label, &text, 14., true, TEXT, Align::Min);
            ui.interact(label, ui.id().with("transfer"), Sense::hover())
                .on_hover_text(text);
            let right = area.right() - 26.;
            if job.can_cancel()
                && btn(
                    ui,
                    centered(pos2(right - 18., point.y), 36.),
                    "close",
                    "",
                    "取消当前任务",
                    Tone::Tab,
                )
                .clicked()
            {
                job.cancel();
            }
            let value = if progress.total == 0 {
                None
            } else {
                Some((progress.done as f32 / progress.total as f32).clamp(0., 1.))
            };
            let bar = rect(
                point.x + span,
                point.y - 3.,
                right - point.x - span - 140.,
                6.,
            );
            ui.painter()
                .rect_filled(bar, 3, Color32::from_white_alpha(55));
            let (offset, width) = if let Some(f) = value {
                (0., f)
            } else {
                let t = ui.input(|i| i.time) as f32;
                ui.ctx().request_repaint_after(Duration::from_millis(30));
                (0.36 + 0.36 * (t * 2.5).sin(), 0.28)
            };
            ui.painter().rect_filled(
                rect(
                    bar.left() + bar.width() * offset,
                    bar.top(),
                    bar.width() * width,
                    6.,
                ),
                3,
                AMBER,
            );
            if let Some(f) = value {
                let count = if progress.total > 100_000 {
                    format!("{:.0}%", 100. * f)
                } else {
                    format!("{} / {}", progress.done, progress.total)
                };
                line(
                    ui,
                    rect(bar.right() + 5., area.top(), 92., area.height()),
                    &count,
                    13.,
                    false,
                    MUTED,
                    Align::Center,
                );
            }
        } else if let Some((notice, _)) = &self.notice {
            glyph(ui, "check", centered(point + vec2(40., 0.), 21.), MINT);
            line(
                ui,
                rect(point.x + 64., area.top(), area.width() - 96., area.height()),
                notice,
                14.,
                true,
                TEXT,
                Align::Min,
            );
        }
    }
}
