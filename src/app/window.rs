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

/// 主导航按实际图文宽度排版。左右各算一次占用范围，空余部分才用于导航与拖动。
struct MastLayout {
    brand: bool,
    running: Rect,
    tabs: [Rect; 4],
    stacked: bool,
    account: Rect,
    gear: Rect,
    divider: f32,
    caption: f32,
}

impl MastLayout {
    fn measure(ui: &Ui, bar: Rect, names: [&str; 4], user: &str, count: usize) -> Self {
        let width = bar.width();
        let measure = |text: &str, size| {
            ui.painter()
                .layout_no_wrap(text.into(), face(size, true), TEXT)
                .size()
                .x
                .ceil()
        };
        // 窄窗口逐步收紧操作间距。设置和窗口按钮分组，中间留一段能拖动窗口的空白。
        let density = ((width - 650.) / 360.).clamp(0., 1.);
        let caption = (31. + 7. * density).round();
        let space = (6. + 7. * density).round();
        let divider = bar.right() - 12. - 3. * caption - space;
        let gear = rect(divider - space - 34., bar.top() + 9., 34., 34.);
        // 先扣除标志、运行数量、头像和导航两端的拖动留白，剩余宽度由品牌、导航和昵称共享。
        let run_width = if count == 0 {
            0.
        } else {
            40. + measure(&count.to_string(), 14.)
        };
        let origin = bar.left() + 56.;
        let account_right = gear.left() - space;
        let budget = account_right - 48. - origin - run_width - 2. * (space + 6.);
        // 按当前语言测量横排图文。先收起品牌字样，再压缩长昵称，保留首尾仍放不下时才改为上下排。
        let wordmark = measure("KoLauncher", 18.) + 12.;
        let nick_min = 44.;
        let preferred_nick = measure(user, 14.).min((nick_min + 96. * density).round());
        let horizontal = names.map(|name| measure(name, 15.) + 27.);
        let tab_count = names.len() as f32;
        let minimum_padding = tab_count * 18.;
        let minimum = horizontal.iter().sum::<f32>() + minimum_padding;
        let brand = budget >= wordmark + minimum + preferred_nick;
        let stacked = budget < minimum + preferred_nick.min(nick_min);
        let spans = if stacked {
            names.map(|name| measure(name, 13.).max(22.))
        } else {
            horizontal
        };
        // 用最终排布重新分配昵称宽度，叠排省下的空间可用于显示更多字符，账号右边缘保持不动。
        let brand_width = if brand { wordmark } else { 0. };
        let running = rect(origin + brand_width, bar.top() + 10., run_width, 32.);
        let nav_and_nick = budget - brand_width;
        let content = spans.iter().sum::<f32>();
        let nick = preferred_nick.min((nav_and_nick - content - minimum_padding).max(nick_min));
        let account = rect(account_right - 48. - nick, bar.top() + 8., 48. + nick, 36.);
        // 宽屏逐步增加等量内边距和标签间隙，超宽窗口不再拉长点击区。
        let available = nav_and_nick - nick;
        let wide = ((width - 1160.) / 800.).clamp(0., 1.);
        let padding = ((available - content) / tab_count).min(30. + 6. * density + 24. * wide);
        let inset = (2. + 4. * wide).round();
        let total = content + tab_count * padding;
        // 半屏在两组入口之间居中；宽屏逐渐对齐窗口中线，偏移不超过两侧实际剩余的空白。
        let center = (running.right() + account.left()) * 0.5;
        let slack = ((available - total) * 0.5).max(0.);
        let shift = (bar.center().x - center).clamp(-slack, slack) * (wide * 2.).min(1.);
        let mut left = (center + shift - total * 0.5).round();
        let tabs = spans.map(|span| {
            let w = span + padding;
            let area = rect(
                left + inset,
                bar.top() + if stacked { 4. } else { 8. },
                w - 2. * inset,
                if stacked { 44. } else { 36. },
            );
            left += w;
            area
        });
        Self {
            brand,
            running,
            tabs,
            stacked,
            account,
            gear,
            divider,
            caption,
        }
    }
}

/// 一整项响应鼠标与键盘操作，图标、文字和在线圆点不单独抢占焦点。
fn main_tab(
    ui: &Ui,
    area: Rect,
    page: Page,
    key: &str,
    name: &str,
    stacked: bool,
    selected: bool,
    live: bool,
) -> bool {
    let response = hit(ui, area, ("main-page", page), "");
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
    let color = liquid::mix(liquid::mix(MUTED, TEXT, heat), ACCENT_TEXT, on);
    if response.has_focus() {
        ui.painter().rect_stroke(
            area,
            CORNER_RADIUS,
            Stroke::new(1.5_f32, MINT),
            StrokeKind::Inside,
        );
    }
    // 指针按下时统一微移，图标的整数像素边缘不因缩放而模糊。
    let center = area.center() + vec2(0., press);
    let size = if stacked { 13. } else { 15. };
    let span = ui
        .painter()
        .layout_no_wrap(name.into(), face(size, true), TEXT)
        .size()
        .x
        .ceil();
    let (icon, label) = if stacked {
        (
            centered(center - vec2(0., 9.), 17.),
            Rect::from_center_size(center + vec2(0., 10.), vec2(area.width(), 20.)),
        )
    } else {
        let x = (center.x - (span + 27.) * 0.5).round();
        (
            rect(x, center.y - 10., 20., 20.),
            rect(x + 26., center.y - 12., span + 2., 24.),
        )
    };
    glyph(ui, key, icon, Color32::WHITE);
    line(ui, label, name, size, true, color, Align::Center);
    if live && !selected {
        let dot = icon.right_top() + vec2(0., 2.);
        ui.painter().circle_filled(dot, 4.5, SURFACE);
        ui.painter().circle_filled(dot, 3., MINT);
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
            let logo = rect(x + 19., y + 12., 28., 28.);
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
                row_highlight(ui, r.id, r.rect, r.hovered(), HOVER);
                if r.clicked() {
                    self.open_palette();
                }
            }
            glyph(ui, "ko", logo, TEXT);
        }
        // 标题按实际语言测宽，实例名使用剩余空间，始终避开右侧的窗口控制按钮。
        let title = match settings {
            Some("") => tr("全局设置"),
            Some(_) => tr("实例设置"),
            None if center => tr("账号中心"),
            None => "KoLauncher",
        };
        // 先测量整排的内容，再绘制品牌和窗口控制。非主页保留返回按钮与原有标题。
        let pages = [
            (Page::Library, "nav-library", tr("实例库")),
            (Page::Vanilla, "nav-add", tr("添加实例")),
            (Page::Servers, "nav-server", tr("服务端")),
            (
                Page::Rooms,
                "nav-rooms",
                crate::rooms::t("联机", "Multiplayer"),
            ),
        ];
        let main = self.login.is_none() && !center && settings.is_none();
        let layout = self.lib.accounts.first().filter(|_| main).map(|user| {
            MastLayout::measure(
                ui,
                bar,
                pages.map(|(_, _, name)| name),
                &user.name,
                self.runs.len(),
            )
        });
        let caption = layout.as_ref().map_or(38., |plan| plan.caption);
        let small = layout.as_ref().is_some_and(|plan| !plan.brand);
        let span = if small {
            0.
        } else {
            line(
                ui,
                rect(x + 56., y, 200., 52.),
                title,
                18.,
                true,
                TEXT,
                Align::Min,
            )
        };
        // 名称跟随绑定目录，右键编辑其他实例时不读取实例库的当前选择。
        if let Some(item) = settings.and_then(|id| self.lib.instance(id)) {
            let name = item.label();
            let divider = x + 56. + span + 16.;
            ui.painter()
                .vline(divider, y + 17. ..=y + 35., Stroke::new(1_f32, OUTLINE));
            let left = divider + 16.;
            let label = rect(left, y, right - 126. - left, 52.);
            if middle_line(ui, label, name, 15., true, MINT) {
                ui.interact(label, ui.id().with("instance-name"), Sense::hover())
                    .on_hover_text(name);
            }
        }
        for (index, (key, tip, command)) in [
            ("nav-minimize", tr("最小化"), ViewportCommand::Minimized(true)),
            (
                if large { "nav-restore" } else { "nav-maximize" },
                if large { tr("还原") } else { tr("最大化") },
                ViewportCommand::Maximized(!large),
            ),
            ("nav-close", tr("关闭"), ViewportCommand::Close),
        ]
        .into_iter()
        .enumerate()
        {
            let box_ = rect(right - (3 - index) as f32 * caption, y + 10., caption, 32.);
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
        let Some(layout) = layout else { return };
        // 运行中的实例入口始终显示数量，切换页面时不改变位置。
        if self.runs.is_empty() {
            self.running_open = false;
        } else if btn(
            ui,
            layout.running,
            "screen",
            &self.runs.len().to_string(),
            tr("运行中的实例"),
            Tone::Active,
        )
        .clicked()
        {
            self.running_open = true;
            ui.ctx().request_repaint();
        }
        // 账号和设置共用一组，分隔线只隔开窗口操作，保留原有拖动空间。
        ui.painter()
            .vline(layout.divider, y + 17. ..=y + 35., Stroke::new(1_f32, DIVIDER));
        let tip = self.settings.hint();
        if btn(
            ui,
            layout.gear,
            "nav-settings",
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
        if let Some(account) = self.lib.accounts.first().cloned() {
            self.account_entry(ui, layout.account, &account);
        }

        // 模组归入实例库，下载来源归入添加实例。滑动底板跟随各自的实际宽度。
        let active = match self.page {
            Page::Library | Page::Mods(_) => 0,
            Page::Vanilla | Page::Packs(_) => 1,
            Page::Servers => 2,
            Page::Rooms => 3,
        };
        let nav = layout.tabs[0].union(layout.tabs[3]);
        let nav_clip = ui.clip_rect();
        ui.shrink_clip_rect(nav.expand(1.));
        liquid::selection(
            ui,
            ui.id().with((
                "main-navigation",
                nav.left().round() as i32,
                nav.right().round() as i32,
                layout.stacked,
            )),
            layout.tabs[active],
            SELECTED,
        );
        ui.set_clip_rect(nav_clip);
        for (index, (page, key, title)) in pages.into_iter().enumerate() {
            let live = (page == Page::Servers && self.studio.running())
                || (page == Page::Rooms && self.lobby.active());
            if main_tab(
                ui,
                layout.tabs[index],
                page,
                key,
                title,
                layout.stacked,
                index == active,
                live,
            ) {
                self.switch(page);
            }
        }
        // 只有第二层来源栏跟随侧栏裁剪，窗口标题和全局按钮始终占满原宽度。
        let original_clip = ui.clip_rect();
        ui.shrink_clip_rect(body.with_min_x(visible_left));
        if let Page::Mods(source) = self.page {
            self.mod_sources(ui, workspace, source);
        } else if matches!(self.page, Page::Vanilla | Page::Packs(_)) {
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
        // 头像和昵称共用常驻底板，绘制在已有点击区内，保持上一版顶栏的间距与点击范围。
        let heat = liquid::ease(
            ui.ctx(),
            response.id.with("account-hover"),
            response.hovered() || response.has_focus(),
        );
        let down = liquid::feedback(ui, &response);
        // 浅色主题也使用对应的面板和描边色。键盘聚焦时加亮轮廓，按下时轻微内收。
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
        self.wardrobe.portrait(
            ui,
            centered(area.left_center() + vec2(19., 0.), 24. - down * 2.),
            &account.uuid,
        );
        let label = area
            .with_min_x(area.left() + 39.)
            .with_max_x(area.right() - 8.);
        middle_line(ui, label, &account.name, 14., true, TEXT);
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
