//! 无边框主窗口、两级导航、账号入口与后台下载栏。
use super::*;
use crate::locale::tr;

const SOURCES: [(Page, &str, &str, Color32); 4] = [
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

    pub(super) fn mast(&mut self, ui: &mut Ui, body: Rect, workspace: Rect) {
        let x = body.left();
        let y = body.top();
        let right = body.right() - 12.;
        let large = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        // 顶栏独立于工作区，所有页面共享拖动范围、账号和窗口控制位置。
        let bar = rect(x, y, body.width(), 52.);
        self.drag_region(ui, bar, "mast");
        ui.painter().rect_filled(bar, 0, SURFACE);
        ui.painter().hline(
            bar.x_range(),
            bar.bottom() - 0.5,
            Stroke::new(1.0_f32, DIVIDER),
        );
        let center = self.login.is_none() && self.wardrobe.open;
        // 返回按钮与标题沿用主窗口基线，账号中心打开期间不重复显示当前角色。
        if center {
            let back = rect(x + 12., y + 9., 34., 34.);
            if self.wardrobe.writing() {
                // 写请求可能已在服务端生效，等待结果期间不让用户误以为返回可以撤销操作。
                glyph(ui, "back", centered(back.center(), 17.), OUTLINE);
                ui.interact(back, ui.id().with("profile-writing"), Sense::hover())
                    .on_hover_text(tr("正在同步，请稍候"));
            } else if btn(ui, back, "back", "", tr("返回上一页  Esc"), Tone::Tab).clicked() {
                self.close_wardrobe();
            }
        } else {
            glyph(ui, "ko", rect(x + 19., y + 12., 28., 28.), TEXT);
        }
        line(
            ui,
            rect(x + 56., y, 105., 52.),
            if center {
                tr("账号中心")
            } else {
                "KoLauncher"
            },
            18.,
            true,
            TEXT,
            Align::Min,
        );
        for (index, (key, tip, command)) in [
            ("minimize", tr("最小化"), ViewportCommand::Minimized(true)),
            (
                if large { "restore" } else { "maximize" },
                if large { tr("还原") } else { tr("最大化") },
                ViewportCommand::Maximized(!large),
            ),
            ("exit", tr("关闭"), ViewportCommand::Close),
        ]
        .into_iter()
        .enumerate()
        {
            let box_ = rect(right - (3 - index) as f32 * 38., y + 10., 38., 32.);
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
        if self.login.is_some() || center {
            return;
        }
        // 下载中心始终可达，缩短标题预留区，运行入口在窄窗口仅保留图标。
        let active = self.downloads.pending() || self.transfer.is_some();
        if btn(ui, rect(x+162.,y+9.,34.,34.), "download", "",
            if crate::locale::english(){"Download center"}else{"下载任务中心"},
            if active {Tone::Active}else{Tone::Tab}).clicked(){
            self.downloads.open=true;
            self.ctx.request_repaint();
        }
        // 标题右侧与居中导航之间单独保留运行入口，不挤占昵称与窗口控制区。
        if self.runs.is_empty() {
            self.running_open = false;
        } else {
            let space = body.center().x - 116. - (x + 200.);
            let count = self.runs.len().to_string();
            if btn(
                ui,
                rect(x + 200., y + 9., space.clamp(34., 76.), 34.),
                "screen",
                if space >= 64. { &count } else { "" },
                tr("运行中的实例"),
                Tone::Active,
            )
            .clicked()
            {
                self.running_open = true;
                ui.ctx().request_repaint();
            }
        }
        let account = self.lib.accounts.first().cloned();
        if let Some(account) = account {
            // 实例设置属于选中项，标题栏齿轮只负责全局默认值。
            let gear = rect(right - 167., y + 9., 34., 34.);
            ui.painter().vline(
                right - 124.,
                y + 17. ..=y + 35.,
                Stroke::new(1.0_f32, OUTLINE),
            );
            let tip = self.settings.hint();
            if btn(
                ui,
                gear,
                "gear",
                "",
                &tip,
                if self.settings.active() {
                    Tone::Active
                } else {
                    Tone::Tab
                },
            )
            .clicked()
            {
                self.open_settings("");
            }
            // 根据昵称实际宽度收紧账号区，窄屏可只展示头像。
            let available = (gear.left() - body.center().x - 130.).min(200.);
            let width = if available >= 75. {
                available.min(
                    56. + ui
                        .painter()
                        .layout_no_wrap(account.name.clone(), face(14., false), TEXT)
                        .size()
                        .x,
                )
            } else {
                38.
            };
            self.account_entry(
                ui,
                rect(gear.left() - width - 6., y + 8., width, 36.),
                &account,
            );
            // 主导航仅含实例和添加两条路径，返回实例库不会重新扫描磁盘。
            let library = matches!(self.page, Page::Library | Page::Mods(_));
            let start = body.center().x - 106.;
            liquid::selection(
                ui,
                ui.id().with("main-navigation"),
                rect(start + if library { 13. } else { 121. }, y + 49., 78., 3.),
                MINT,
            );
            for (index, (page, key, title)) in [
                (Page::Library, "grid", tr("实例库")),
                (Page::Vanilla, "add", tr("添加实例")),
            ]
            .into_iter()
            .enumerate()
            {
                let target = rect(start + index as f32 * 108., y + 5., 104., 42.);
                if btn(
                    ui,
                    target,
                    key,
                    title,
                    "",
                    if (index == 0) == library {
                        Tone::NavOn
                    } else {
                        Tone::Nav
                    },
                )
                .clicked()
                {
                    self.switch(page);
                }
            }
        }
        if let Page::Mods(source) = self.page {
            self.mod_sources(ui, workspace, source);
        } else if self.page != Page::Library {
            // 次级来源只出现一次，按实际文字宽度布局并整体居中。
            let widths = SOURCES.map(|(_, text, _, _)| {
                ui.painter()
                    .layout_no_wrap(tr(text).into(), face(14., false), TEXT)
                    .size()
                    .x
                    + 52.
            });
            // 两端各留 5 点空白，相邻来源之间保留 3 点间距。
            let width = widths.iter().sum::<f32>() + 10. + (SOURCES.len() - 1) as f32 * 3.;
            let strip = rect(workspace.left(), y + 52., workspace.width(), 48.);
            ui.painter().rect_filled(strip, 0, SURFACE);
            ui.painter().hline(
                strip.x_range(),
                strip.bottom() - 0.5,
                Stroke::new(1.0_f32, DIVIDER),
            );
            let bar = Rect::from_center_size(strip.center(), vec2(width, 44.));
            // 先按各来源实际宽度定位选中面，再绘制全部图标文字，跨多项时不会遮住中途标签。
            let current = self.page;
            let mut cursor = bar.left() + 5.;
            for ((page, ..), w) in SOURCES.into_iter().zip(widths) {
                if page == current {
                    liquid::selection(
                        ui,
                        ui.id().with("pack-source"),
                        rect(cursor, bar.top() + 6., w, 32.),
                        ACCENT_FILL,
                    );
                    break;
                }
                cursor += w + 3.;
            }
            let mut x = bar.left() + 5.;
            for ((page, text, key, color), w) in SOURCES.into_iter().zip(widths) {
                // 从同一词条测量和绘制，切换语言时整个导航条重新居中。
                let text = tr(text);
                let area = rect(x, bar.top() + 6., w, 32.);
                let active = page == current;
                let r = hit(ui, area, ("source", text), text);
                liquid::hover(
                    ui,
                    r.id,
                    area,
                    !active && r.hovered(),
                    HOVER.gamma_multiply(0.65),
                );
                let selected = liquid::ease(ui.ctx(), r.id.with("text"), active);
                glyph(
                    ui,
                    key,
                    centered(area.left_center() + vec2(22., 0.), 17.),
                    color,
                );
                line(
                    ui,
                    rect(x + 38., area.top(), w - 43., 32.),
                    text,
                    14.,
                    false,
                    liquid::mix(TEXT, MINT, selected),
                    Align::Min,
                );
                if r.clicked() {
                    self.switch(page)
                }
                x += w + 3.;
            }
        }
    }

    fn account_entry(&mut self, ui: &mut Ui, area: Rect, account: &Account) {
        let response = hit(
            ui,
            area,
            "account",
            &format!("{} · {}", account.name, tr("账号中心与角色衣柜")),
        );
        liquid::hover(
            ui,
            response.id,
            area,
            response.hovered(),
            Color32::from_white_alpha(22),
        );
        self.wardrobe.portrait(
            ui,
            centered(area.left_center() + vec2(19., 0.), 24.),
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

    pub(super) fn status_bar(&mut self, ui: &Ui, area: Rect) {
        ui.painter().rect_filled(area, 0, SURFACE);
        ui.painter()
            .hline(area.x_range(), area.top(), Stroke::new(1.0_f32, OUTLINE));
        let point = area.left_center();
        // 首次启动补齐游戏文件时也允许查看文件速度与进度，沿用同一个并发输入和取消入口。
        if let Some((job, task_title)) = self
            .transfer
            .as_ref()
            .map(|t| (t.job(), t.title.as_str()))
            .or_else(|| self.preparing_game())
        {
            let progress = job.snapshot();
            let phase = if job.cancelled() {
                tr("正在取消")
            } else if job.paused() {
                if crate::locale::english(){"Paused"}else{"已暂停"}
            } else {
                &progress.phase
            };
            let text = format!("{task_title}   ·   {phase}");
            let right = area.right() - 26.;
            // 整合包直接点底栏展开。右边单独给取消按钮留出间距，收起时也不移动它。
            let expandable = job.tracks_install();
            let (expanded, parallelism) = if expandable {
                progress::show(
                    ui,
                    area,
                    right - 44.,
                    job,
                    &text,
                    self.lib.download_parallelism(),
                )
            } else {
                (false, None)
            };
            let key = match (expandable, expanded) {
                (false, _) => "download",
                (true, false) => "up",
                (true, true) => "down",
            };
            glyph(ui, key, centered(point + vec2(40., 0.), 21.), AMBER);
            let span = area.width() * 0.51;
            let label = rect(point.x + 64., area.top(), span - 76., area.height());
            // 展开后当前阶段已在步骤列表置顶，底栏让出空间显示完整的实例名。
            let title = if expanded && !job.cancelled() {
                task_title
            } else {
                &text
            };
            line(ui, label, title, 14., true, TEXT, Align::Min);
            if !expandable {
                ui.interact(label, ui.id().with("transfer"), Sense::hover())
                    .on_hover_text(text);
            }
            if job.can_cancel()
                && btn(
                    ui,
                    centered(pos2(right - 18., point.y), 36.),
                    "close",
                    "",
                    tr("取消当前任务"),
                    Tone::Tab,
                )
                .clicked()
            {
                job.cancel();
            }
            // 按字节传输的阶段单独显示大小，避免把 KiB 当作件数。分母未知时沿用等待动效。
            let (value, count, width) = match progress.bytes {
                Some((done, total)) if total > 0 && expandable => (
                    Some(done as f32 / total as f32),
                    format!("{} / {}", progress::size(done), progress::size(total)),
                    158.,
                ),
                _ if progress.total > 0 => {
                    let ratio = (progress.done as f32 / progress.total as f32).clamp(0., 1.);
                    let count = if progress.total > 100_000 {
                        format!("{:.0}%", 100. * ratio)
                    } else {
                        format!("{} / {}", progress.done, progress.total)
                    };
                    (Some(ratio), count, 92.)
                }
                _ => (None, String::new(), 92.),
            };
            let bar = rect(
                point.x + span,
                point.y - 3.,
                right - point.x - span - width - 48.,
                6.,
            );
            ui.painter()
                .rect_filled(bar, 3, Color32::from_white_alpha(55));
            liquid::progress(ui, ui.id().with("transfer-progress"), bar, value, AMBER);
            if value.is_some() {
                line(
                    ui,
                    rect(bar.right() + 5., area.top(), width, area.height()),
                    &count,
                    13.,
                    false,
                    MUTED,
                    Align::Center,
                );
            }
            // 等底栏读完本帧的任务状态再保存。失败时统一提示，下一帧重新显示已生效的数值。
            if let Some(value) = parallelism {
                let result = self.lib.set_download_parallelism(value);
                self.report(result);
                ui.ctx().request_repaint();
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
