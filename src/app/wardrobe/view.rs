//! 左栏只管身份，中央试穿，右栏只管外观。以明确的操作值延后提交，避免同一帧混用两个角色。
use super::*;
use crate::locale::tr;
use dialog::Prompt;

enum Command {
    Switch(Account),
    Login,
    Reauthorize,
    Import,
    Favorite,
    Submit(Action),
    Confirm(Prompt),
    Explain(String),
}

impl Launcher {
    pub(in crate::app) fn wardrobe_view(&mut self, ui: &mut Ui, area: Rect) {
        let Some(user) = self.lib.accounts.first() else {
            return;
        };
        // 窄窗口仍给模型和网格各自保留宽度。较宽的窗口把多余空间分配给场景。
        // 最窄布局也要让六个场景工具有足够的命中宽度。左右栏按比例收缩，
        // 进入常规宽度后优先把多余空间留给角色，衣柜自身按内容决定列数。
        let left = (area.width() * 0.219).round().clamp(166., 272.);
        let right = (area.width() * 0.335).round().clamp(224., 430.);
        let sidebar = rect(area.left(), area.top(), left, area.height());
        let rack = rect(area.right() - right, area.top(), right, area.height());
        let preview = Rect::from_min_max(sidebar.right_top(), rack.left_bottom());
        let w = &mut self.wardrobe;
        let shortcuts = accepts_shortcuts(ui) && !w.confirming() && !w.writing();
        if shortcuts && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.close_wardrobe();
            return;
        }
        let mut sidebar_ui = pane(ui, sidebar, "wardrobe-accounts", SURFACE);
        // 账号列表保留选中反馈，换人时同步过渡中间的模型和右侧衣架。
        liquid::page(ui, "wardrobe-account", &user.uuid);
        let mut rack_ui = pane(ui, rack, "wardrobe-rack", BG);
        if w.writing() {
            sidebar_ui.disable();
            rack_ui.disable();
        }
        let pending = self.lib.account_removal_pending(user);
        let mut action = w.accounts(
            &mut sidebar_ui,
            sidebar,
            &self.lib.accounts,
            self.sessions.get(user),
            pending,
        );
        let offline = user.offline();
        if action.is_none()
            && !offline
            && !pending
            && shortcuts
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5))
        {
            action = Some(Command::Submit(Action::Refresh));
        }
        let clothes = w.outfits(&mut rack_ui, rack, offline);
        let courier = w.courier.as_ref().expect("进入衣柜时装入示例皮肤");
        let p = &w.person;
        let cape = p
            .capes
            .iter()
            .find(|c| Some(&c.id) == p.cloak.as_ref())
            .and_then(|c| c.pixels.as_ref());
        w.stage.show(ui, preview, p.selected(courier), cape);
        // 在已选角色获取到纹理之前，标明示例来源，不能把内置角色误作玩家的正版外观。
        if p.worn.is_none() && p.draft.is_none() && !offline && !p.writing {
            let tip = rect(preview.left() + 14., preview.top() + 14., 82., 26.);
            ui.painter()
                .rect_filled(tip, CORNER_RADIUS, Color32::from_black_alpha(115));
            line(ui, tip, tr("示例皮肤"), 13., false, Color32::WHITE, Align::Center);
        }
        if let Some(task) = &p.request {
            liquid::progress(
                ui,
                ui.id().with("profile-sync"),
                rect(area.left(), area.top(), area.width(), 2.),
                None,
                MINT,
            );
            // 正在提交时把动作直接放在顶端，不覆盖玩家手里的预览或表单。
            if p.writing {
                let status = task.job.snapshot().phase;
                let tag =
                    Rect::from_center_size(preview.center_top() + vec2(0., 30.), vec2(166., 31.));
                ui.painter().rect_filled(tag, CORNER_RADIUS, SURFACE);
                line(ui, tag, &status, 14., true, MINT, Align::Center);
            }
        }
        match action.or(clothes) {
            Some(Command::Switch(user)) => self.switch_user(user),
            Some(Command::Login) => self.login = Some(Login::default()),
            Some(Command::Reauthorize) => {
                // 重新授权要求 UUID 与原角色相同，登录其他人需明确走添加账号流程。
                let mut login = Login::for_account(user.clone());
                login.begin(ui.ctx(), Method::Browser, None);
                self.login = Some(login);
            }
            Some(Command::Submit(action)) => self.profile_request(action),
            Some(Command::Confirm(prompt)) => self.wardrobe.person.dialog = Some(prompt),
            Some(Command::Explain(detail)) => self.warn(detail),
            Some(Command::Import) => {
                // 从设置绑定的皮肤目录开始浏览，选择文件仍然不会自动收藏。
                let skins = crate::library::folders::active(&self.lib.root).skins;
                let mut picker = rfd::FileDialog::new();
                if skins.is_dir() {
                    picker = picker.set_directory(skins);
                }
                if let Some(path) = picker
                    .set_title(tr("试穿皮肤"))
                    .add_filter(tr("PNG 皮肤"), &["png"])
                    .pick_file()
                {
                    self.wardrobe_drop(&[path]);
                }
            }
            Some(Command::Favorite) => {
                // 收藏的是眼前的模型和图片，原文件始终只读。
                let look = p.selected(courier).clone();
                let result = w.shelf.favorite(&self.lib.root, &look, true);
                self.report(result);
            }
            None => {}
        }
    }
}

fn pane(ui: &mut Ui, area: Rect, key: &str, fill: Color32) -> Ui {
    let mut pane = ui.new_child(UiBuilder::new().id_salt(key).max_rect(area));
    pane.shrink_clip_rect(area);
    pane.painter().rect_filled(area, 0, fill);
    pane
}

/// 所有标识都可以直接点击复制。缩略显示时悬浮仍可看到完整内容。
fn identifier(ui: &Ui, area: Rect, label: &str, value: &str) {
    let response = hit(
        ui,
        area,
        ("copy-id", label),
        &format!("{value}\n点击复制 {label}"),
    );
    row_highlight(ui, response.id, area, response.hovered(), HOVER);
    line(
        ui,
        rect(area.left() + 5., area.top(), 36., area.height()),
        label,
        13.,
        true,
        MUTED,
        Align::Min,
    );
    // 身份标识按实际宽度保留首尾，避免先手工截短后又被控件截掉尾号。
    middle_line(
        ui,
        rect(area.left() + 46., area.top(), area.width() - 70., area.height()),
        value,
        13.,
        false,
        TEXT,
    );
    glyph(
        ui,
        "copy",
        centered(area.right_center() - vec2(12., 0.), 15.),
        if response.hovered() { MINT } else { MUTED },
    );
    if response.clicked() {
        ui.ctx().copy_text(value.to_owned());
    }
}

impl Wardrobe {
    fn accounts(
        &self,
        ui: &mut Ui,
        area: Rect,
        accounts: &[Account],
        player: Option<&Player>,
        pending: bool,
    ) -> Option<Command> {
        let mut out = None;
        let user = &accounts[0];
        let p = &self.person;
        let compact = area.width() < 190.;
        let pad = if compact { 8. } else { 12. };
        let x = area.left() + pad;
        let y = area.top() + 13.;
        let width = area.width() - 2. * pad;
        line(
            ui,
            rect(x + 6., y, width - 44., 32.),
            tr("我的账号"),
            17.,
            true,
            TEXT,
            Align::Min,
        );
        if btn(
            ui,
            rect(x + width - 32., y, 32., 32.),
            "add",
            "",
            tr("添加账号"),
            Tone::Tab,
        )
        .clicked()
        {
            out = Some(Command::Login);
        }
        // 资料钉在底边，列表独立滚动，账号数量增加不会挤走改名和重新登录入口。
        let offline = user.offline();
        let details = if offline { 98. } else { 220. };
        let split = area.bottom() - details;
        let list = rect(x, y + 43., width, split - y - 52.);
        let mut child = ui.new_child(UiBuilder::new().id_salt("users").max_rect(list));
        child.shrink_clip_rect(list);
        ScrollArea::vertical()
            .id_salt(&user.uuid)
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.y = 4.;
                for (index, account) in accounts.iter().enumerate() {
                    let (_, row) = ui.allocate_space(vec2(ui.available_width(), 58.));
                    let active = index == 0;
                    let r = hit(ui, row, ("switch", &account.uuid), &account.name);
                    liquid::rail_item(ui, &r, row, active);
                    // 窄栏用选中底色表示当前账号，收回末尾勾选图标占据的名字空间。
                    let offset = if compact { 44. } else { 51. };
                    self.shelf.portrait(
                        ui,
                        centered(row.left_center() + vec2(offset * 0.5, 0.), 30.),
                        &account.uuid,
                    );
                    let end = if compact { 6. } else { 23. };
                    let name = rect(row.left() + offset, row.top() + 7., row.width() - offset - end, 23.);
                    // 相同前缀的角色名常通过末尾数字区分，与实例列表使用同一种截断策略。
                    middle_line(
                        ui,
                        name,
                        &account.name,
                        15.,
                        true,
                        if active { MINT } else { TEXT },
                    );
                    let sub = name.translate(vec2(0., 21.));
                    let (key, kind) = if account.offline() {
                        ("user", tr("离线角色"))
                    } else {
                        ("microsoft", tr("微软账号"))
                    };
                    glyph(
                        ui,
                        key,
                        centered(sub.left_center() + vec2(6., 0.), 12.),
                        MUTED,
                    );
                    line(
                        ui,
                        sub.with_min_x(sub.left() + 18.),
                        kind,
                        12.,
                        false,
                        MUTED,
                        Align::Min,
                    );
                    if active && !compact {
                        glyph(
                            ui,
                            "check",
                            centered(row.right_center() - vec2(15., 0.), 15.),
                            MINT,
                        );
                    } else if !active && r.clicked() {
                        out = Some(Command::Switch(account.clone()));
                    }
                }
            });
        ui.painter()
            .hline(x..=x + width, split, Stroke::new(1.0_f32, DIVIDER));
        let head = rect(x, split + 11., width, 32.);
        line(
            ui,
            rect(x + 5., head.top(), width - 68., 32.),
            tr("角色资料"),
            15.,
            true,
            TEXT,
            Align::Min,
        );
        let remove = centered(head.right_center() - vec2(15., 0.), 30.);
        if !pending && btn(ui, remove, "signout", "", tr("从本机移除此账号"), Tone::Tab).clicked() {
            out = Some(Command::Confirm(Prompt::Forget));
        }
        if !offline
            && !pending
            && p.request.is_none()
            && btn(
                ui,
                remove.translate(vec2(-32., 0.)),
                "refresh",
                "",
                tr("刷新资料  F5"),
                Tone::Tab,
            )
            .clicked()
        {
            out = Some(Command::Submit(Action::Refresh));
        }
        let mut row = rect(x, head.bottom() + 5., width, 32.);
        identifier(ui, row, "UUID", &user.uuid);
        if offline {
            return out;
        }
        row = row.translate(vec2(0., 32.));
        if pending {
            // 只显示可核对的 UUID 和一次明确的重试操作。重启后也不把半完成的移除显示成已验证或待授权。
            let message = if crate::locale::english() {
                "Account removal incomplete"
            } else {
                "账号移除未完成"
            };
            wrap_note(ui, row.with_max_y(row.bottom() + 24.), message);
            if btn(
                ui,
                row.translate(vec2(0., 64.)),
                "signout",
                tr("重试"),
                tr("从本机移除此账号"),
                Tone::Plain,
            )
            .clicked()
            {
                out = Some(Command::Confirm(Prompt::Forget));
            }
            return out;
        }
        if let Some(player) = player.filter(|v| v.account.uuid == user.uuid) {
            identifier(ui, row, "XUID", &player.xuid);
        }
        row = row.translate(vec2(0., 32.));
        if let Some(detail) = &p.error {
            // 资料或网络错误只重试同步。仅缺少有效授权时才提供手动授权入口。
            let r = hit(ui, row, "sync-error", detail);
            glyph(
                ui,
                "notice",
                centered(row.left_center() + vec2(12., 0.), 16.),
                ERROR,
            );
            line(
                ui,
                rect(x + 28., row.top(), width - 30., 32.),
                detail,
                13.,
                false,
                ERROR,
                Align::Min,
            );
            if r.clicked() {
                out = Some(Command::Explain(detail.clone()));
            }
            if btn(
                ui,
                row.translate(vec2(0., 41.)),
                if p.needs_authorization { "microsoft" } else { "refresh" },
                if p.needs_authorization { tr("授权账号") } else { tr("重试") },
                "",
                Tone::Plain,
            )
            .clicked()
            {
                out = Some(if p.needs_authorization {
                    Command::Reauthorize
                } else {
                    Command::Submit(Action::Refresh)
                });
            }
        } else if let Some(task) = &p.request
            && !p.writing
        {
            line(
                ui,
                row,
                &task.job.snapshot().phase,
                14.,
                false,
                MUTED,
                Align::Center,
            );
        } else if p.verified {
            glyph(
                ui,
                "shield",
                centered(row.left_center() + vec2(13., 0.), 17.),
                MINT,
            );
            line(
                ui,
                rect(x + 29., row.top(), width - 34., 32.),
                tr("Java 版许可已验证"),
                14.,
                false,
                MINT,
                Align::Min,
            );
            row = row.translate(vec2(0., 34.));
            match p.change {
                Some(change) if change.allowed => {
                    if btn(ui, row, "edit", tr("更改玩家名"), "", Tone::Plain).clicked() {
                        out = Some(Command::Confirm(Prompt::Rename(Default::default())));
                    }
                }
                Some(change) => {
                    let text = change
                        .next
                        .map(|next| {
                            let seconds = next.as_second() - jiff::Timestamp::now().as_second();
                            if seconds <= 0 {
                                tr("请刷新改名资格").into()
                            } else if seconds < 86400 {
                                format!("约 {} 小时后可改名", (seconds + 3599) / 3600)
                            } else {
                                format!("约 {} 天后可改名", (seconds + 86399) / 86400)
                            }
                        })
                        .unwrap_or_else(|| tr("暂不可改名").into());
                    glyph(
                        ui,
                        "clock",
                        centered(row.left_center() + vec2(13., 0.), 16.),
                        MUTED,
                    );
                    line(
                        ui,
                        rect(x + 29., row.top(), width - 32., 32.),
                        &text,
                        14.,
                        false,
                        MUTED,
                        Align::Min,
                    );
                    if let Some(next) = change.next {
                        ui.interact(row, ui.id().with("next-rename"), Sense::hover())
                            .on_hover_text(next.strftime("预计 %Y-%m-%d %H:%M UTC").to_string());
                    }
                }
                None => {}
            }
            if let Some(warning) = &p.warning {
                let note = rect(x, row.bottom() + 2., width, 24.);
                line(ui, note, warning, 12., false, AMBER, Align::Min);
                if hit(ui, note, "warning", warning).clicked() {
                    out = Some(Command::Explain(warning.clone()));
                }
            }
        }
        out
    }
}

/// 为长提示按实际字体宽度分行，行与行共用中心轴，防止翻译吞掉最后几个单词。
fn wrap_note(ui: &Ui, area: Rect, message: &str) {
    let mut job = egui::epaint::text::LayoutJob::simple(
        message.to_owned(), face(14., false), MUTED, area.width(),
    );
    job.halign = Align::Center;
    let galley = ui.painter().layout_job(job);
    let pos = area.center() - vec2(0., galley.size().y * 0.5);
    ui.painter().with_clip_rect(ui.clip_rect().intersect(area)).galley(pos, galley, MUTED);
}

/// 分段控件保留同一个点击区域，动画只移动背景。两组选择分别使用独立标识。
fn pair(
    ui: &Ui,
    area: Rect,
    key: &str,
    choices: [(&str, &str, &str); 2],
    value: bool,
) -> Option<bool> {
    ui.painter().rect_filled(area, CORNER_RADIUS, PANEL);
    let slot = |index: usize| {
        let width = (area.width() - 6.) * 0.5;
        rect(
            area.left() + 3. + index as f32 * width,
            area.top() + 3.,
            width,
            area.height() - 6.,
        )
    };
    liquid::selection(ui, ui.id().with(key), slot(value as usize), ACCENT_FILL);
    let mut result = None;
    for (i, (icon, title, tip)) in choices.into_iter().enumerate() {
        let active = i == value as usize;
        if btn(
            ui,
            slot(i),
            icon,
            title,
            tip,
            if active { Tone::Selected } else { Tone::Tab },
        )
        .clicked()
            && !active
        {
            result = Some(i == 1);
        }
    }
    result
}

impl Wardrobe {
    fn outfits(&mut self, ui: &mut Ui, area: Rect, offline: bool) -> Option<Command> {
        let mut out = None;
        let short = area.height() < 460.;
        let pad = if area.width() < 260. { 10. } else if area.width() < 310. { 14. } else { 20. };
        let x = area.left() + pad;
        let width = area.width() - 2. * pad;
        let y = area.top() + if short { 8. } else { 16. };
        line(
            ui,
            rect(x, y, width - 38., 32.),
            tr("角色衣柜"),
            21.,
            true,
            TEXT,
            Align::Min,
        );
        let p = &mut self.person;
        // 恢复默认皮肤需要单独确认，它会改变正版账号，不与预览区的复位视角混用。
        if !p.cape_tab
            && p.can_write()
            && btn(
                ui,
                rect(x + width - 32., y, 32., 32.),
                "reset",
                "",
                tr("恢复正版默认皮肤"),
                Tone::Tab,
            )
            .clicked()
        {
            out = Some(Command::Confirm(Prompt::Reset));
        }
        let tabs = rect(x, y + if short { 36. } else { 46. }, width, 38.);
        if let Some(cape) = pair(
            ui,
            tabs,
            "outfit-type",
            [("shirt", tr("皮肤"), ""), ("cape", tr("披风"), "")],
            p.cape_tab,
        ) {
            p.set_cape_tab(&mut self.stage, cape);
        }
        // 在衣架的固定容器上记录分类，皮肤和披风继续各自保留网格滚动位置。
        liquid::page(ui, "wardrobe-outfits", p.cape_tab);
        let courier = self.courier.as_ref().expect("衣柜已装入示例皮肤");
        // 低高度仅减少分隔留白，手臂模型、收藏和提交仍然固定在底部。
        let footer = area.bottom() - match (p.cape_tab, short) {
            (true, true) => 56.,
            (true, false) => 78.,
            (false, true) => 102.,
            (false, false) => 138.,
        };
        // 读取错误时为提示单独预留一行，不能遮住末行皮肤和滚动条。
        let warning = if self.shelf.unavailable() && !p.cape_tab {
            29.
        } else {
            0.
        };
        let list = rect(
            x,
            tabs.bottom() + 15.,
            width,
            footer - tabs.bottom() - 25. - warning,
        );
        let mut grid = ui.new_child(
            UiBuilder::new()
                .id_salt(("looks", p.cape_tab))
                .max_rect(list),
        );
        grid.shrink_clip_rect(list);
        let items = if p.cape_tab {
            if p.capes.is_empty() {
                let msg = if offline {
                    tr("登录微软账号后可查看披风")
                } else if p.request.is_some() {
                    tr("正在读取披风…")
                } else if p.error.is_some() {
                    tr("请刷新角色资料")
                } else {
                    tr("此角色还没有披风")
                };
                glyph(
                    &grid,
                    "cape",
                    centered(list.center() - vec2(0., 20.), 42.),
                    OUTLINE,
                );
                // 英文披风说明允许换行；以场景图标为中心对齐，窄栏不再截掉操作提示。
                wrap_note(&grid, rect(x, list.center().y + 6., width, 44.), msg);
                return out;
            }
            std::iter::once(Tile::Hidden)
                .chain(p.capes.iter().map(Tile::Cape))
                .collect::<Vec<_>>()
        } else {
            // 身上穿戴、临时导入和收藏可能指向同一张图。按内容合并，保留最有意义的名称。
            let mut items = Vec::new();
            let mut known = HashSet::new();
            // 先为正在穿戴的同图选择收藏模型，再按像素去重，否则收藏项会被穿戴项抢先过滤掉。
            for look in p.worn_tile(&self.shelf).into_iter().chain(std::iter::once(courier)) {
                if known.insert(&look.id) {
                    items.push(Tile::Skin(look));
                }
            }
            // 常用入口固定在第一行，不随收藏数量变化。相同图片以玩家收藏的模型为准。
            items.push(Tile::Import);
            for look in self.shelf.looks.iter().chain(&p.extra).chain(&p.draft) {
                if known.insert(&look.id) {
                    items.push(Tile::Skin(look));
                }
            }
            items
        };

        // 大量收藏时只渲染视口内的行。同一贴图由缩略图缓存复用，不为每项持续播放动作。
        // 以缩略图的最小可辨识宽度决定列数。只有示例和导入时填满两列，
        // 充足空间下最多四列，避免右侧停留一整列空白或窄窗切掉导入文字。
        let capacity = ((width + 9.) / 99.).floor().clamp(2., 4.) as usize;
        let cols = capacity.min(items.len());
        let gap = 9.;
        let cell = (width - (cols - 1) as f32 * gap) / cols as f32;
        let height = (cell * 1.42).clamp(122., 198.).min(list.height().max(100.));
        let mut picked = None;
        grid.spacing_mut().item_spacing.y = gap;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt(&p.owner.as_ref().map(|a| &a.uuid))
            .show_rows(&mut grid, height, items.len().div_ceil(cols), |ui, rows| {
                for row in rows {
                    let (_, strip) = ui.allocate_space(vec2(width, height));
                    for col in 0..cols {
                        let index = row * cols + col;
                        let Some(tile) = items.get(index) else { break };
                        let slot = rect(
                            strip.left() + col as f32 * (cell + gap),
                            strip.top(),
                            cell,
                            height,
                        );
                        if tile.draw(ui, slot, p, courier, &mut self.tiles) {
                            picked = Some(index);
                        }
                    }
                }
            });
        if let Some(index) = picked {
            match items[index] {
                Tile::Skin(look) => p.draft = Some(look.clone()),
                Tile::Cape(cape) => {
                    p.cloak = Some(cape.id.clone());
                    self.stage.face(true);
                }
                Tile::Hidden => {
                    p.cloak = None;
                    self.stage.face(true);
                }
                Tile::Import => out = Some(Command::Import),
            }
        }
        let apply = rect(x, area.bottom() - if short { 48. } else { 60. }, width, 40.);
        if p.cape_tab {
            let different = p.cloak != p.active_cape;
            if different
                && p.can_write()
                && btn(
                    ui,
                    apply,
                    "cape",
                    if p.cloak.is_some() {
                        tr("穿戴披风")
                    } else {
                        tr("隐藏披风")
                    },
                    "",
                    Tone::Primary,
                )
                .clicked()
            {
                out = Some(Command::Submit(Action::Cape(p.cloak.clone())));
            }
            return out;
        }
        ui.painter()
            .hline(x..=x + width, footer, Stroke::new(1.0_f32, DIVIDER));
        let selection = p.selected(courier);
        let builtin = selection.id == courier.id;
        let settings = rect(x, footer + if short { 8. } else { 17. }, width - if builtin { 0. } else { 48. }, 38.);
        if let Some(slim) = pair(
            ui,
            settings,
            "model-width",
            [
                ("", tr("经典"), tr("四像素手臂")),
                ("", tr("纤细"), tr("三像素手臂")),
            ],
            selection.slim,
        ) {
            let mut next = selection.clone();
            next.slim = slim;
            p.draft = Some(next);
        }
        let look = p.selected(courier);
        let favorite = self.shelf.looks.iter().find(|v| v.id == look.id);
        if !builtin {
            let (key, tip) = match favorite {
                Some(entry) if entry.slim != look.slim => {
                    ("favorite", tr("用当前手臂模型更新收藏"))
                }
                Some(_) => ("favorited", tr("取消收藏")),
                None => ("favorite", tr("收藏到本机")),
            };
            let star = centered(pos2(x + width - 18., settings.center().y), 36.);
            if btn(
                ui,
                star,
                key,
                "",
                tip,
                if key == "favorited" {
                    Tone::Active
                } else {
                    Tone::Plain
                },
            )
            .clicked()
            {
                out = Some(if key == "favorited" {
                    Command::Confirm(Prompt::Unstar(look.clone()))
                } else {
                    Command::Favorite
                });
            }
        }
        if self.shelf.unavailable() {
            let warning = rect(x, footer - 27., width, 25.);
            ui.painter().rect_filled(warning, CORNER_RADIUS, PANEL);
            line(
                ui,
                warning,
                tr("本机衣柜读取失败，原文件已保留"),
                13.,
                false,
                ERROR,
                Align::Center,
            );
        }
        if offline {
            // 允许离线收藏和试穿，不把外观写进游戏或伪造正版授权。
            wrap_note(ui, apply, tr("离线角色仅可试穿和收藏"));
        } else if p.can_write()
            && (p.worn.is_some() || p.draft.is_some())
            && !p.equipped(look)
            && btn(
                ui,
                apply,
                "upload",
                tr("穿戴皮肤"),
                tr("将当前皮肤和模型上传到所选正版账号"),
                Tone::Primary,
            )
            .clicked()
        {
            out = Some(Command::Submit(Action::Upload {
                png: look.png.clone(),
                slim: look.slim,
            }));
        }
        out
    }
}

#[derive(Clone, Copy)]
enum Tile<'a> {
    Skin(&'a Look),
    Cape(&'a Cloak),
    Hidden,
    Import,
}

impl Tile<'_> {
    fn draw(
        &self,
        ui: &Ui,
        area: Rect,
        p: &Person,
        courier: &Look,
        tiles: &mut HashMap<String, TextureHandle>,
    ) -> bool {
        // 描边表示试穿目标，小盾牌只标记服务端正在使用的外观。
        let selected = p.selected(courier);
        let (id, name, active, worn) = match self {
            Self::Skin(look) => (
                look.id.as_str(),
                // 仅本地化启动器自带示例，用户导入和服务器返回的标题原样保留。
                if std::ptr::eq(*look, courier) && crate::locale::english() {
                    "Courier"
                } else {
                    look.name.as_str()
                },
                look.id == selected.id,
                // 当前格显示试穿模型，其他格显示默认选择；只有图像和手臂模型都匹配才标记为已穿戴。
                p.equipped(if look.id == selected.id { selected } else { *look }),
            ),
            Self::Cape(cape) => (
                cape.id.as_str(),
                cape.name.as_str(),
                p.cloak.as_ref() == Some(&cape.id),
                p.active_cape.as_ref() == Some(&cape.id),
            ),
            Self::Hidden => (
                "hide",
                tr("无披风"),
                p.cloak.is_none(),
                p.active_cape.is_none(),
            ),
            Self::Import => ("import", tr("导入皮肤"), false, false),
        };
        let tip = match self {
            Self::Import => tr("选择或拖入 PNG 皮肤试穿"),
            Self::Cape(c) if c.pixels.is_none() => tr("披风图片加载失败，请刷新角色资料"),
            _ => name,
        };
        let r = hit(ui, area, ("tile", id), tip);
        let r = if worn {
            r.on_hover_text(tr("当前穿戴"))
        } else {
            r
        };
        let hover = r.hovered() || r.has_focus();
        // 试穿与悬停独立过渡，按下只改变绘制范围，不移动点击区域和相邻卡片。
        let heat = liquid::ease(ui.ctx(), r.id.with("hover"), hover);
        let chosen = liquid::ease(ui.ctx(), r.id.with("chosen"), active);
        let press = liquid::feedback(ui, &r);
        let area = area.shrink(1.6 * press);
        // 导入槽使用空心轮廓，收藏缩略图使用实底，试穿与已穿戴状态仍可同时辨识。
        let base = if matches!(self, Self::Import) { BG } else { SURFACE };
        let fill = liquid::mix(liquid::mix(base, HOVER, heat), SELECTED, chosen);
        let stroke = liquid::mix(liquid::mix(DIVIDER, OUTLINE, heat), MINT, if r.has_focus() { 1. } else { chosen });
        ui.painter().rect(
            area,
            CORNER_RADIUS,
            fill,
            Stroke::new(1. + 0.5 * chosen, stroke),
            StrokeKind::Inside,
        );
        let thumb = rect(
            area.left() + 5.,
            area.top() + 7.,
            area.width() - 10.,
            area.height() - 40.,
        );
        // 角色比例随可用宽度等比收缩。悬停只轻抬缩略图，名称和点击区域保持不动。
        let h = thumb.height().min(thumb.width() / 0.6);
        let size = vec2(h * 0.6, h);
        let thumb = thumb.translate(vec2(0., -2. * heat + press));
        match self {
            Self::Skin(look) => {
                let slim = if active { selected.slim } else { look.slim };
                let key = format!("{}-{slim}", look.id);
                let tile = tiles.entry(key).or_insert_with(|| {
                    let image = model::thumbnail(&look.pixels, slim);
                    ui.ctx()
                        .load_texture("试穿缩略图", image, TextureOptions::LINEAR)
                });
                ui.painter().image(
                    tile.id(),
                    Rect::from_center_size(thumb.center(), size),
                    rect(0., 0., 1., 1.),
                    Color32::WHITE,
                );
            }
            Self::Cape(cape) if cape.pixels.is_some() => {
                let image = cape.pixels.as_ref().expect("披风纹理已加载");
                let texture = tiles.entry(cape.id.clone()).or_insert_with(|| {
                    let pixels = ColorImage::from_rgba_unmultiplied(
                        [image.width() as usize, image.height() as usize],
                        image,
                    );
                    ui.ctx()
                        .load_texture("披风缩略图", pixels, TextureOptions::NEAREST)
                });
                // 只取展开图朝外的背面图案，保留像素大小与长宽比。
                let uv = rect(1. / 64., 1. / 32., 10. / 64., 16. / 32.);
                let h = thumb.height() * 0.78;
                ui.painter().image(
                    texture.id(),
                    Rect::from_center_size(thumb.center(), vec2(h * 0.625, h)),
                    uv,
                    Color32::WHITE,
                );
            }
            _ => {
                let key = match self {
                    Self::Hidden => "unwear",
                    Self::Import => "add",
                    _ => "cape",
                };
                glyph(
                    ui,
                    key,
                    centered(thumb.center(), 30. + heat * 3. - press * 2.),
                    if hover || active { MINT } else { MUTED },
                );
            }
        }
        if worn {
            glyph(ui, "shield", centered(area.min + vec2(14., 14.), 15.), MINT);
        }
        line(
            ui,
            rect(
                area.left() + 5.,
                area.bottom() - 31.,
                area.width() - 10.,
                24.,
            ),
            name,
            13.,
            active,
            if active {
                MINT
            } else if hover {
                TEXT
            } else {
                MUTED
            },
            Align::Center,
        );
        r.clicked()
    }
}
