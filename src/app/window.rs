//! 无边框主窗口、两级导航、账号入口与后台下载栏。
use super::*;
use crate::locale::tr;

// 各个来源沿用相同的中性色图标，强调色只用于当前来源。
const SOURCES: [(Page, &str, &str); 4] = [
    (Page::Vanilla, "游戏下载", "cube"),
    (Page::Packs(Source::CurseForge), "CurseForge", "package"),
    (Page::Packs(Source::Modrinth), "Modrinth", "mountain"),
    (Page::Packs(Source::Ftb), "FTB 官方", "flame"),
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

    pub(super) fn mast(
        &mut self,
        ui: &mut Ui,
        body: Rect,
        workspace: Rect,
        visible_left: f32,
        settings: Option<&str>,
    ) {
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
        let center = self.login.is_none() && self.wardrobe.open && settings.is_none();
        // 返回按钮与标题沿用主窗口基线，账号中心打开期间不重复显示当前角色。
        if center || settings.is_some() {
            let back = rect(x + 12., y + 9., 34., 34.);
            if center && self.wardrobe.writing() {
                // 写请求可能已在服务端生效，等待结果期间不让用户误以为返回可以撤销操作。
                glyph(ui, "back", centered(back.center(), 17.), OUTLINE);
                ui.interact(back, ui.id().with("profile-writing"), Sense::hover())
                    .on_hover_text(tr("正在同步，请稍候"));
            } else if btn(ui, back, "back", "", tr("返回上一页  Esc"), Tone::Tab).clicked() {
                if settings.is_some() {
                    // 先由编辑器接收本帧输入，返回前再补交尚未失焦的内容。
                    let result = self.settings.back(&mut self.lib);
                    self.report(result);
                    ui.ctx().request_repaint();
                } else {
                    self.close_wardrobe();
                }
            }
        } else {
            glyph(ui, "ko", rect(x + 19., y + 12., 28., 28.), TEXT);
        }
        // 标题按实际语言测宽，实例名使用剩余空间，始终避开右侧的窗口控制按钮。
        let title = match settings {
            Some("") => tr("全局设置"),
            Some(_) => tr("实例设置"),
            None if center => tr("账号中心"),
            None => "KoLauncher",
        };
        // 先为右侧头像、设置和窗口控制留出固定空间。窄窗只隐藏品牌文字，保留标志和下载入口。
        let main = self.login.is_none() && !center && settings.is_none();
        let small = main && body.width() < 712.;
        let span = if small {
            0.
        } else {
            line(ui, rect(x + 56., y, 200., 52.), title, 18., true, TEXT, Align::Min)
        };
        // 名称跟随绑定目录，右键编辑其他实例时不读取实例库的当前选择。
        if let Some(item) = settings.and_then(|id| self.lib.instance(id)) {
            let name = item.label();
            let divider = x + 56. + span + 16.;
            ui.painter().vline(divider, y + 17. ..=y + 35., Stroke::new(1_f32, OUTLINE));
            let left = divider + 16.;
            let label = rect(left, y, right - 126. - left, 52.);
            if middle_line(ui, label, name, 15., true, MINT) {
                ui.interact(label, ui.id().with("instance-name"), Sense::hover())
                    .on_hover_text(name);
            }
        }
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
        if self.login.is_some() || center || settings.is_some() {
            return;
        }
        // 下载中心始终可达，缩短标题预留区，运行入口在窄窗口仅保留图标。
        // 两侧采用同样的安全距离。按实际可用宽度切换文字，不用裁剪后的按钮充当导航。
        let download_x = x + if small { 56. } else { 162. };
        let running_x = download_x + 38.;
        let end = right - 167. - 6.;
        let safe_left = running_x + 42.;
        let safe_right = end - 40. - 12.;
        let labels = safe_right - safe_left >= 218.;
        let step = if labels { 108. } else { 56. };
        // 可用空间足够时保留两项文字。若右边头像逼近，整组平移到最近的安全位置。
        let half = step + 1.;
        let center_x = bar.center().x.min(safe_right - half).max(safe_left + half);
        let navigation = Rect::from_center_size(pos2(center_x, bar.center().y), vec2(half * 2., 40.));
        let active = self.downloads.pending() || self.transfer.is_some();
        if btn(
            ui,
            rect(download_x, y + 9., 34., 34.),
            "download",
            "",
            if crate::locale::english() {
                "Download center"
            } else {
                "下载任务中心"
            },
            if active { Tone::Active } else { Tone::Tab },
        )
        .clicked()
        {
            self.downloads.open = true;
            self.ctx.request_repaint();
        }
        // 标题右侧与居中导航之间单独保留运行入口，不挤占昵称与窗口控制区。
        if self.runs.is_empty() {
            self.running_open = false;
        } else {
            let space = navigation.left() - running_x - 8.;
            let count = self.runs.len().to_string();
            if btn(
                ui,
                rect(running_x, y + 9., space.clamp(34., 76.), 34.),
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
                self.open_settings("", None);
            }
            // 账号入口与主导航等高，给设置按钮和导航右边缘各留一段独立间距。
            let available = (end - navigation.right() - 12.).min(200.);
            self.account_entry(ui, pos2(end, bar.center().y), available, &account);
            // 主导航仅含实例和添加两条路径，返回实例库不会重新扫描磁盘。
            let library = matches!(self.page, Page::Library | Page::Mods(_));
            let start = navigation.left() + 3.;
            // 顶部只保留一个选中底板，去掉双层边框；导航移动不改变两侧命中位置。
            liquid::selection(
                ui,
                ui.id().with("main-navigation"),
                rect(start + if library { 0. } else { step }, y + 8., step - 4., 36.),
                SELECTED,
            );
            for (index, (page, key, title)) in [
                (Page::Library, "grid", tr("实例库")),
                (Page::Vanilla, "add", tr("添加实例")),
            ]
            .into_iter()
            .enumerate()
            {
                let target = rect(start + index as f32 * step, y + 8., step - 4., 36.);
                if btn(
                    ui,
                    target,
                    key,
                    if labels { title } else { "" },
                    if labels { "" } else { title },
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
        // 只有第二层来源栏跟随侧栏裁剪，窗口标题和全局按钮始终占满原宽度。
        let original_clip = ui.clip_rect();
        ui.shrink_clip_rect(body.with_min_x(visible_left));
        if let Page::Mods(source) = self.page {
            self.mod_sources(ui, workspace, source);
        } else if self.page != Page::Library {
            // 在线来源与本地导入属于同一层级，所有添加页面都可直接选择本地文件。
            let strip = rect(workspace.left(), y + 52., workspace.width(), 48.);
            ui.painter().rect_filled(strip, 0, SURFACE);
            ui.painter().hline(
                strip.x_range(),
                strip.bottom() - 0.5,
                Stroke::new(1_f32, DIVIDER),
            );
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
                Tone::Plain,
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
                ((available - labels.iter().sum::<f32>()) / SOURCES.len() as f32).min(56.);
            let compact = spacing < 32.;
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
                // 标记滑动时联动图标明暗与按压深度，字符基线始终对齐。
                let amount = liquid::ease(ui.ctx(), response.id.with("source"), selected);
                let heat = liquid::ease(ui.ctx(), response.id.with("heat"), hover);
                let press = liquid::feedback(ui, &response);
                let color = liquid::mix(liquid::mix(MUTED, TEXT, heat), MINT, amount);
                let span = if compact { 18. } else { label + 26. };
                let left = area.center().x - span * 0.5;
                if selected {
                    liquid::selection(
                        ui,
                        ui.id().with("pack-source"),
                        rect(left - 2., strip.bottom() - 3., span + 4., 3.),
                        MINT,
                    );
                }
                glyph(
                    ui,
                    icon,
                    centered(pos2(left + 9., area.center().y), 18. + heat - press * 2.),
                    color,
                );
                if !compact {
                    line(
                        ui,
                        rect(left + 25., strip.top(), label + 2., strip.height()),
                        title,
                        15.,
                        true,
                        color,
                        Align::Min,
                    );
                }
                if response.clicked() && !selected {
                    self.switch(page);
                }
                x += width;
            }
        }
        ui.set_clip_rect(original_clip);
    }

    fn account_entry(&mut self, ui: &mut Ui, end: Pos2, available: f32, account: &Account) {
        // 按实际绘制的粗体测量昵称。头像占 40 像素的方形区域，昵称右侧固定保留 12 像素。
        const HEAD: f32 = 40.;
        const PADDING: f32 = 12.;
        let name_width = ui.painter()
            .layout_no_wrap(account.name.clone(), face(14., true), TEXT)
            .size()
            .x
            .ceil();
        let room = available - HEAD - PADDING;
        let show_name = room >= name_width.min(48.);
        let width = if show_name {
            HEAD + name_width.min(room) + PADDING
        } else {
            HEAD
        };
        let area = rect(end.x - width, end.y - HEAD * 0.5, width, HEAD);
        // 整块背景共用同一个命中区域，截断或隐藏昵称时悬停仍然能查看全名。
        let response = hit(
            ui,
            area,
            "account",
            &format!("{} · {}", account.name, tr("账号中心与角色衣柜")),
        );
        // 常态也显示底色。悬停与键盘焦点渐变到主题强调色，按下只收缩外观，保持命中范围稳定。
        let heat = liquid::ease(
            ui.ctx(),
            response.id.with("heat"),
            response.hovered() || response.has_focus(),
        );
        let down = liquid::feedback(ui, &response);
        let edge = if response.has_focus() {
            MINT
        } else {
            liquid::mix(DIVIDER, OUTLINE, heat)
        };
        ui.painter().rect(
            area.shrink2(vec2(1.5, 1.) * down),
            CORNER_RADIUS,
            liquid::mix(PANEL, SELECTED, heat),
            Stroke::new(1_f32, edge),
            StrokeKind::Inside,
        );
        // 窄窗只保留居中的头像，展开后头像与昵称之间保持 8 像素间距。
        self.wardrobe.portrait(
            ui,
            centered(area.left_center() + vec2(HEAD * 0.5, 0.), 24. - 3. * down),
            &account.uuid,
        );
        if show_name {
            line(
                ui,
                rect(area.left() + HEAD, area.top(), width - HEAD - PADDING, HEAD),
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
                if crate::locale::english() {
                    "Paused"
                } else {
                    "已暂停"
                }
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
                .rect_filled(bar, CORNER_RADIUS, OUTLINE);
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
