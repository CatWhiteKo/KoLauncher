//! 左栏只管身份，中央试穿，右栏只管外观。以明确的操作值延后提交，避免同一帧混用两个角色。
use super::*;
use crate::design::scene;
use crate::locale::tr;
use dialog::Prompt;

enum Command {
    Switch(Account),
    Login,
    Reauthorize,
    Import,
    Favorite,
    UseOnHome,
    Submit(Action),
    Confirm(Prompt),
    Explain(String),
}

/// 一次确定两个浮栏和试衣台的边界，普通预览与往返动画始终使用同一个目的地。
fn columns(area: Rect) -> (Rect, Rect, Rect) {
    if !scene::active() {
        // 经典布局仍然贴边，保留原来的栏宽、星夜取景和角色中心。
        let left = (area.width() * 0.219).round().clamp(166., 272.);
        let right = (area.width() * 0.335).round().clamp(224., 430.);
        let sidebar = rect(area.left(), area.top(), left, area.height());
        let rack = rect(area.right() - right, area.top(), right, area.height());
        let preview = Rect::from_min_max(sidebar.right_top(), rack.left_bottom());
        return (sidebar, rack, preview);
    }

    // 下载与提示同时展开时只压缩上下留白，仍给账号行、资料操作和衣柜底栏留足高度。
    let gutter = scene::gutter(area);
    let vertical = gutter.min(((area.height() - 288.) * 0.5).max(6.));
    let frame = area.shrink2(vec2(gutter, vertical));
    let gap = (gutter * 0.6).clamp(8., 16.);
    // 以较宽的衣柜为准对称预留舞台。左栏剩余的空间露出风景，不把人物推离首页中轴。
    let limit = (frame.width() - 208.) * 0.5 - gap;
    let right = (area.width() * 0.285).round().clamp(220., 386.).min(limit);
    let left = (area.width() * 0.228).round().clamp(184., 304.).min(right);
    let sidebar = frame.with_max_x(frame.left() + left);
    let rack = frame.with_min_x(frame.right() - right);
    let preview = frame.shrink2(vec2(right + gap, 0.));
    (sidebar, rack, preview)
}

/// 账号标题与首行共用一对纵坐标。浮动衣柜也从这里起排，让分段按钮对齐第一条账号。
fn account_header(area: Rect) -> (f32, f32) {
    if scene::active() && area.height() < 460. {
        (area.top() + 7., area.top() + 47.)
    } else {
        (area.top() + 13., area.top() + 56.)
    }
}

/// 仅在预览上方有状态时单独垫一小块玻璃；英文按实际字宽留白，不把深色字直接印在雪面上。
fn stage_label(ui: &Ui, preview: Rect, label: &str, writing: bool) {
    let size = if writing { 14. } else { 13. };
    let span = ui.painter().layout_no_wrap(label.to_owned(), face(size, writing), TEXT).size().x;
    let width = (span.ceil() + 26.).min(preview.width() - 12.);
    let tag = Rect::from_center_size(preview.center_top() + vec2(0., 20.), vec2(width, 30.));
    scene::panel(ui, tag);
    line(
        ui,
        tag.shrink2(vec2(10., 0.)),
        label,
        size,
        writing,
        if writing { MINT } else { TEXT },
        Align::Center,
    );
}

impl Launcher {
    pub(in crate::app) fn wardrobe_view(&mut self, ui: &mut Ui, area: Rect) {
        let Some(user) = self.lib.accounts.first() else {
            return;
        };
        let (sidebar, rack, preview) = columns(area);
        // 背景由父画布持续呈现；只有浮栏、地台和提示跟随转场显隐，不能给共享人物乘上这层透明度。
        let opacity = ui.opacity();
        ui.multiply_opacity(self.sidebar.expedition.stage_opacity());
        let w = &mut self.wardrobe;
        // Esc 已由工作区优先处理。转场中不让尚未接管输入的面板消费 F5 等业务快捷键。
        let shortcuts = ui.is_enabled() && accepts_shortcuts(ui) && !w.confirming() && !w.writing();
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
        let clothes = w.outfits(&mut rack_ui, rack, user);
        let courier = w.courier.as_ref().expect("进入衣柜时装入示例皮肤");
        let p = &w.person;
        // 返回衣柜时直接展示该离线账号的首页选择，不把它伪装成草稿或正版穿戴。
        let selected = p.selected(w.shelf.offline_home(user).unwrap_or(courier));
        let cape = p.cape_pixels(p.cloak.as_deref());
        // 使用衣柜真正选中的外观校对交接。换人或刚同步到新皮肤时直接显示新模型。
        let journey = &mut self.sidebar.expedition;
        let arriving = journey.approaching(ui, &selected.pixels, selected.slim, cape);
        let (destination, controls) = w.stage.show(ui, preview, selected, cape, arriving);
        // 在已选角色获取到纹理之前，标明示例来源，不能把内置角色误作玩家的正版外观。
        if p.worn.is_none() && p.draft.is_none() && !offline && !p.writing {
            if scene::active() {
                stage_label(ui, preview, tr("示例皮肤"), false);
            } else {
                let tip = rect(preview.left() + 14., preview.top() + 14., 82., 26.);
                ui.painter()
                    .rect_filled(tip, CORNER_RADIUS, Color32::from_black_alpha(115));
                line(ui, tip, tr("示例皮肤"), 13., false, Color32::WHITE, Align::Center);
            }
        }
        if let Some(task) = &p.request {
            // 资料同步只占用账号标题下的间隙，避免在全屏场景上横切一条进度轨道。
            let track = if scene::active() {
                let (_, first) = account_header(sidebar);
                rect(sidebar.left() + 14., first - 5., sidebar.width() - 28., 2.)
            } else {
                rect(area.left(), area.top(), area.width(), 2.)
            };
            liquid::progress(
                ui,
                ui.id().with("profile-sync"),
                track,
                None,
                MINT,
            );
            // 正在提交时把动作直接放在顶端，不覆盖玩家手里的预览或表单。
            if p.writing {
                let status = task.job.snapshot().phase;
                if scene::active() {
                    stage_label(ui, preview, &status, true);
                } else {
                    let tag =
                        Rect::from_center_size(preview.center_top() + vec2(0., 30.), vec2(166., 31.));
                    ui.painter().rect_filled(tag, CORNER_RADIUS, SURFACE);
                    line(ui, tag, &status, 14., true, MINT, Align::Center);
                }
            }
        }
        if let Some(destination) = destination {
            // 未应用的试穿从当前样子起步，随转身换回首页外观。已确认的穿戴只需采样一次。
            let (home, equipped) = p.home(&w.shelf, user);
            let home = home.unwrap_or(courier);
            let trial = journey.returning() && (!home.same_style(selected) || p.cloak != p.active_cape);
            let fitting = trial.then(|| w.stage.model.fitting(selected, cape));
            ui.set_opacity(opacity);
            journey.arrive(ui, ui.max_rect(), destination, home, equipped, fitting);
            // 工具条始终在预览最前方；离开舞台时与台座一起淡去，不阻挡首页的手持物。
            ui.multiply_opacity(journey.stage_opacity());
            w.stage.tools(ui, controls);
            ui.set_opacity(opacity);
            return;
        }
        ui.set_opacity(opacity);
        w.stage.tools(ui, controls);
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
                let look = selected.clone();
                let result = w.shelf.favorite(&self.lib.root, &look, true);
                self.report(result);
            }
            Some(Command::UseOnHome) => {
                // 只提交当前角色主动试穿的版本，切换账号的同一帧不转交旧草稿。
                if p.owner.as_ref() == Some(user) && let Some(look) = &p.draft {
                    let result = w.shelf.set_offline_home(&self.lib.root, user, look, courier);
                    // 保存失败由原有提示展示；成功只更新本机显示，不提交任何资料请求。
                    if self.report(result).is_some() {
                        ui.ctx().request_repaint();
                    }
                }
            }
            None => {}
        }
    }
}

fn pane(ui: &mut Ui, area: Rect, key: &str, fill: Color32) -> Ui {
    let mut pane = ui.new_child(UiBuilder::new().id_salt(key).max_rect(area));
    pane.shrink_clip_rect(area);
    // 两栏取同一幅全屏画面对应位置的柔焦层；不要再在玻璃下面铺满不透明底色。
    if scene::active() {
        scene::panel(&pane, area);
    } else {
        pane.painter().rect_filled(area, 0, fill);
    }
    pane
}

/// 所有标识都可以直接点击复制。缩略显示时悬浮仍可看到完整内容。
fn identifier(ui: &Ui, area: Rect, label: &str, value: &str) {
    let tip = if crate::locale::english() {
        format!("{value}\nClick to copy {label}")
    } else {
        format!("{value}\n点击复制 {label}")
    };
    let response = hit(ui, area, ("copy-id", label), &tip);
    // 复制仍命中整行。玻璃上只叠一层轻微明暗变化，键盘焦点与鼠标指向同样可见。
    let hot = response.hovered() || response.has_focus();
    let tint = if scene::active() { TEXT.gamma_multiply(0.07) } else { HOVER };
    row_highlight(ui, response.id, area, hot, tint);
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
        if hot { MINT } else { MUTED },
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
        let floating = scene::active();
        let short = floating && area.height() < 460.;
        let dense = floating && area.height() < 340.;
        let compact = area.width() < 190.;
        let pad = if compact { 8. } else if floating { 14. } else { 12. };
        let x = area.left() + pad;
        let (y, top) = account_header(area);
        let width = area.width() - 2. * pad;
        line(
            ui,
            rect(x + 6., y, width - 44., 32.),
            tr("我的账号"),
            if floating { 19. } else { 17. },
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
        // 最矮窗口同时显示下载和提示时，收紧资料区行距，保证上方至少能完整点按一个账号。
        // 资料区仍钉在底部，滚动账号不会把改名、重新授权或重试移除入口卷出视口。
        let offline = user.offline();
        let details = match (offline, dense) {
            (true, true) => 76.,
            (true, false) => 98.,
            (false, true) => 180.,
            (false, false) => 220.,
        };
        let split = area.bottom() - details;
        let list = rect(x, top, width, split - top - if dense { 6. } else { 9. });
        // 与首页实例条共用高窗舒展、矮窗收紧的比例；行内文字围绕头像中心排布。
        let height = if dense {
            54.
        } else if floating {
            (area.height() * 0.10).round().clamp(58., 68.)
        } else {
            58.
        };
        let mut child = ui.new_child(UiBuilder::new().id_salt("users").max_rect(list));
        child.shrink_clip_rect(list);
        // 仅在最矮的账号列表放开默认滚动高度下限，确保最后一行也能完整滚入裁剪区。
        let scroll = ScrollArea::vertical();
        let scroll = if dense { scroll.min_scrolled_height(1.) } else { scroll };
        scroll
            .id_salt(&user.uuid)
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.y = if floating && !short { 7. } else { 4. };
                for (index, account) in accounts.iter().enumerate() {
                    let (_, row) = ui.allocate_space(vec2(ui.available_width(), height));
                    let active = index == 0;
                    let r = hit(ui, row, ("switch", &account.uuid), &account.name);
                    r.widget_info(|| WidgetInfo::selected(
                        WidgetType::SelectableLabel, ui.is_enabled(), active, &account.name,
                    ));
                    if !active && r.clicked() {
                        out = Some(Command::Switch(account.clone()));
                    }
                    // 保留滚动区中的真实命中和焦点顺序，屏幕外的行无需读取头像或绘制玻璃。
                    if !ui.is_rect_visible(row) {
                        continue;
                    }
                    let narrow = if floating { row.width() < 196. } else { compact };
                    let (offset, side, end) = if floating {
                        // 仅压缩表面，不改变点击区域。选中条、细边与左侧短线复用首页的同一套绘制。
                        let surface = row.shrink2(vec2(2., 1.5) * liquid::feedback(ui, &r));
                        let hot = r.hovered() || r.has_focus();
                        liquid::hover(ui, r.id, surface, hot && !active, TEXT.gamma_multiply(0.08));
                        let amount = liquid::ease(ui.ctx(), r.id.with("selected"), active);
                        scene::selected(ui, surface, amount);
                        if narrow { (50., 31., 8.) } else { (61., 38., 31.) }
                    } else {
                        liquid::rail_item(ui, &r, row, active);
                        if compact { (44., 30., 6.) } else { (51., 30., 23.) }
                    };
                    let face = centered(row.left_center() + vec2(offset * 0.5, 0.), side);
                    self.shelf.portrait(ui, face, account);
                    let name = rect(
                        row.left() + offset,
                        row.center().y - 22.,
                        row.width() - offset - end,
                        23.,
                    );
                    // 相同前缀的角色名常通过末尾数字区分，与实例列表使用同一种截断策略。
                    middle_line(
                        ui,
                        name,
                        &account.name,
                        if floating { 17. } else { 15. },
                        true,
                        if active && !floating { MINT } else { TEXT },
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
                        if floating { 13. } else { 12. },
                        false,
                        MUTED,
                        Align::Min,
                    );
                    // 窄栏由左侧指示条标明选中状态，把勾号的空间让给长名称和英文账号类型。
                    if active && !narrow {
                        let inset = if floating { 20. } else { 15. };
                        glyph(
                            ui,
                            "check",
                            centered(row.right_center() - vec2(inset, 0.), 15.),
                            MINT,
                        );
                    }
                }
            });
        // 分隔线在两侧留出与列表相同的缩进。紧凑模式保留 30 点操作热区，只缩减行间留白。
        let divider = if floating { TEXT.gamma_multiply(0.14) } else { DIVIDER };
        ui.painter().hline(x..=x + width, split, Stroke::new(1_f32, divider));
        let head = rect(
            x,
            split + if dense { 5. } else { 11. },
            width,
            if dense { 30. } else { 32. },
        );
        line(
            ui,
            rect(x + 5., head.top(), width - 68., head.height()),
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
        let step = if dense { 27. } else { 32. };
        let mut row = rect(x, head.bottom() + if dense { 2. } else { 5. }, width, step);
        identifier(ui, row, "UUID", &user.uuid);
        if offline {
            return out;
        }
        row = row.translate(vec2(0., step));
        if pending {
            // 只显示可核对的 UUID 和一次明确的重试操作。重启后也不把半完成的移除显示成已验证或待授权。
            let message = if crate::locale::english() {
                "Account removal incomplete"
            } else {
                "账号移除未完成"
            };
            wrap_note(ui, row.with_max_y(row.bottom() + 24.), message, MUTED);
            if btn(
                ui,
                rect(x, row.top() + 64., width, 32.),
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
        row = row.translate(vec2(0., step));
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
                rect(x + 28., row.top(), width - 30., step),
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
                rect(x, row.bottom() + if dense { 4. } else { 9. }, width, 32.),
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
                rect(x + 29., row.top(), width - 34., step),
                tr("Java 版许可已验证"),
                if floating && compact { 13. } else { 14. },
                false,
                MINT,
                Align::Min,
            );
            // 改名按钮和下面可点击的警告各占一行，不与上方的验证标识共享命中范围。
            row = rect(x, row.bottom() + 2., width, 32.);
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
                                let hours = (seconds + 3599) / 3600;
                                if crate::locale::english() {
                                    format!("Rename in ~{hours} h")
                                } else {
                                    format!("约 {hours} 小时后可改名")
                                }
                            } else {
                                let days = (seconds + 86399) / 86400;
                                if crate::locale::english() {
                                    format!("Rename in ~{days} d")
                                } else {
                                    format!("约 {days} 天后可改名")
                                }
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
                        let format = if crate::locale::english() {
                            "Estimated %Y-%m-%d %H:%M UTC"
                        } else {
                            "预计 %Y-%m-%d %H:%M UTC"
                        };
                        ui.interact(row, ui.id().with("next-rename"), Sense::hover())
                            .on_hover_text(next.strftime(format).to_string());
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
fn wrap_note(ui: &Ui, area: Rect, message: &str, color: Color32) {
    let mut job = egui::epaint::text::LayoutJob::simple(
        message.to_owned(), face(14., false), color, area.width(),
    );
    job.halign = Align::Center;
    let galley = ui.painter().layout_job(job);
    let pos = area.center() - vec2(0., galley.size().y * 0.5);
    ui.painter().with_clip_rect(ui.clip_rect().intersect(area)).galley(pos, galley, color);
}

/// 分段控件保留同一个点击区域，动画只移动背景。两组选择分别使用独立标识。
fn pair(
    ui: &Ui,
    area: Rect,
    key: &str,
    choices: [(&str, &str, &str); 2],
    value: bool,
) -> Option<bool> {
    // 面板已经提供柔焦衬底，分段轨道只加一层薄边。两种主题均由文字色派生明暗层次。
    scene::track(ui, area, PANEL);
    let slot = |index: usize| {
        let width = (area.width() - 6.) * 0.5;
        rect(
            area.left() + 3. + index as f32 * width,
            area.top() + 3.,
            width,
            area.height() - 6.,
        )
    };
    // 保留滑块原有的位移和反向切换反馈，前景按钮只负责图标、文字和键盘焦点。
    liquid::selection(ui, ui.id().with(key), slot(value as usize), ACCENT_FILL);
    let mut result = None;
    for (i, (icon, title, tip)) in choices.into_iter().enumerate() {
        let active = i == value as usize;
        let tone = if active { Tone::Selected } else { Tone::Tab };
        if btn(ui, slot(i), icon, title, tip, tone).clicked() && !active {
            result = Some(i == 1);
        }
    }
    result
}

impl Wardrobe {
    fn outfits(&mut self, ui: &mut Ui, area: Rect, user: &Account) -> Option<Command> {
        let mut out = None;
        let offline = user.offline();
        let floating = scene::active();
        let short = area.height() < 460.;
        let pad = if area.width() < 260. { 10. } else if area.width() < 310. { 14. } else { 20. };
        let x = area.left() + pad;
        let width = area.width() - 2. * pad;
        // 浮栏标题与左侧账号标题共用基线；紧凑时保留右上角重置按钮的完整点击范围。
        let (y, tabs_top) = if floating {
            account_header(area)
        } else if short {
            (area.top() + 8., area.top() + 44.)
        } else {
            (area.top() + 16., area.top() + 62.)
        };
        let inset = if floating { 4. } else { 0. };
        line(
            ui,
            rect(x + inset, y, width - 38. - inset, 32.),
            tr("角色衣柜"),
            if floating { 19. } else { 21. },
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
        let tabs = rect(x, tabs_top, width, 38.);
        if let Some(cape) = pair(
            ui,
            tabs,
            "outfit-type",
            [("shirt", tr("皮肤"), ""), ("cape", tr("披风"), "")],
            p.cape_tab,
        ) {
            p.set_cape_tab(&mut self.stage, cape);
        }
        // 衣架只交接分段按钮下方的网格和操作区，角色、标题和皮肤／披风滑块均不参与。
        liquid::page_in(ui, "wardrobe-outfits", p.cape_tab, area.with_min_y(tabs.bottom()));
        let courier = self.courier.as_ref().expect("衣柜已装入示例皮肤");
        // 衣架、模型宽度和舞台共用同一份离线选择，切换试穿仍只修改草稿。
        let home = self.shelf.offline_home(user);
        let fallback = home.unwrap_or(courier);
        // 低高度仅减少分隔留白，手臂模型、收藏和提交仍然固定在底部。
        let footer = area.bottom() - match (p.cape_tab, short) {
            (true, true) => 56.,
            (true, false) => 78.,
            (false, true) => 102.,
            (false, false) => 138.,
        };
        // 读取错误时不能写入离线首页，直接借用空闲的提交区显示提示，矮窗也能看全首行皮肤。
        // 正版上传仍然可用，警告在网格下方单独占一行，不遮住滚动条或按钮。
        let warning_in_footer = floating && (offline || !p.can_write());
        let warning = if self.shelf.unavailable() && !p.cape_tab && !warning_in_footer {
            29.
        } else {
            0.
        };
        let tight = floating && short;
        let grid_top = tabs.bottom() + if tight { 8. } else { 15. };
        let grid_bottom = footer - warning - if tight { 8. } else { 10. };
        let list = rect(x, grid_top, width, grid_bottom - grid_top);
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
                wrap_note(&grid, rect(x, list.center().y + 6., width, 44.), msg, MUTED);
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
            // 未收藏的首页皮肤也能重新点回；同图已有收藏时保留原有的收藏试穿模型。
            for look in self.shelf.looks.iter().chain(home).chain(&p.extra).chain(&p.draft) {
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
        // 低高度优先完整露出一行，保留图案与名称各自的空间；过多收藏依旧按可见行取图。
        let minimum = if tight { 84. } else { 100. };
        let height = (cell * 1.42).clamp(122., 198.).min(list.height().max(minimum));
        let mut picked = None;
        let selected = p.selected(fallback);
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
                        if tile.draw(ui, slot, p, selected, courier, &mut self.tiles) {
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
        let divider = if floating { TEXT.gamma_multiply(0.14) } else { DIVIDER };
        ui.painter().hline(x..=x + width, footer, Stroke::new(1_f32, divider));
        let selection = p.selected(fallback);
        let builtin = selection.id == courier.id;
        let settings = rect(
            x,
            footer + if short { 8. } else { 17. },
            width - if builtin { 0. } else { 48. },
            38.,
        );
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
        let look = p.selected(fallback);
        let favorite = self.shelf.looks.iter().find(|v| v.id == look.id);
        if !builtin {
            let (key, tip) = match favorite {
                Some(entry) if entry.slim != look.slim => {
                    ("favorite", tr("用当前手臂模型更新收藏"))
                }
                Some(_) => ("favorited", tr("取消收藏")),
                None => ("favorite", tr("收藏到本机")),
            };
            // 收藏与手臂宽度平齐，已收藏用实心强调色图标，不再多铺一块不透明选中底。
            let side = if floating { settings.height() } else { 36. };
            let star = centered(pos2(x + width - side * 0.5, settings.center().y), side);
            let tone = match (floating, key == "favorited") {
                (true, true) => Tone::Link,
                (true, false) => Tone::Tab,
                (false, true) => Tone::Active,
                (false, false) => Tone::Plain,
            };
            if btn(ui, star, key, "", tip, tone).clicked() {
                out = Some(if key == "favorited" {
                    Command::Confirm(Prompt::Unstar(look.clone()))
                } else {
                    Command::Favorite
                });
            }
        }
        if self.shelf.unavailable() {
            let warning = if warning_in_footer { apply } else { rect(x, footer - 27., width, 25.) };
            let message = tr("本机衣柜读取失败，原文件已保留");
            if floating {
                // 窄栏的英文提示可能截断，悬停始终可以核对完整说明。
                ui.interact(warning, ui.id().with("shelf-warning"), Sense::hover())
                    .on_hover_text(message);
            } else {
                ui.painter().rect_filled(warning, CORNER_RADIUS, PANEL);
            }
            if warning_in_footer {
                wrap_note(ui, warning, message, ERROR);
            } else {
                line(ui, warning, message, 13., false, ERROR, Align::Center);
            }
            // 读取失败时不能断言兜底皮肤就是用户的选择，保留试穿，不影响正版上传。
            if offline {
                return out;
            }
        }
        if offline {
            // 当前选择只显示状态，换图或切换手臂模型后才提供本机动作，避免重复写盘。
            let english = crate::locale::english();
            if look.same_style(fallback) {
                let label = if english { "Shown on Home" } else { "已用于首页" };
                line(ui, apply, label, 14., true, MINT, Align::Center);
            } else if btn(
                ui,
                apply,
                "screen",
                if english { "Use on Home" } else { "用于首页" },
                if english {
                    "Only changes this launcher's Home screen, not your in-game skin."
                } else {
                    "仅在本机启动器首页显示，不改变游戏内皮肤。"
                },
                Tone::Primary,
            )
            .clicked()
            {
                out = Some(Command::UseOnHome);
            }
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
        selected: &Look,
        courier: &Look,
        tiles: &mut HashMap<String, TextureHandle>,
    ) -> bool {
        // 描边表示试穿目标，小盾牌只标记服务端正在使用的外观。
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
        // 导入是一次操作而非可穿戴的外观，键盘和读屏沿用整格的同一份响应。
        let import = matches!(self, Self::Import);
        r.widget_info(|| {
            if import {
                WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), name)
            } else {
                WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), active, name)
            }
        });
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
        // 直接在衣柜玻璃上叠薄色，不为每个格子重新采样场景。导入槽留空，避免被当成空白皮肤。
        let floating = scene::active();
        let (base, over, picked, edge, lit) = if floating {
            (
                if import { Color32::TRANSPARENT } else { TEXT.gamma_multiply(0.055) },
                TEXT.gamma_multiply(0.11),
                MINT.gamma_multiply(0.10),
                TEXT.gamma_multiply(if import { 0.24 } else { 0.14 }),
                MUTED.gamma_multiply(0.58),
            )
        } else {
            (if import { BG } else { SURFACE }, HOVER, SELECTED, DIVIDER, OUTLINE)
        };
        // 整圈轮廓标记试穿，左上角仍只留给已穿戴的盾牌，二者可以落在不同卡片上。
        let fill = liquid::mix(liquid::mix(base, over, heat), picked, chosen);
        let focus = if r.has_focus() { 1. } else { chosen };
        let stroke = liquid::mix(liquid::mix(edge, lit, heat), MINT, focus);
        ui.painter().rect(
            area,
            CORNER_RADIUS,
            fill,
            Stroke::new(1. + 0.5 * chosen, stroke),
            StrokeKind::Inside,
        );
        // 矮窗减少缩略图与标签之间的空白，不挤压最后一行名称，也不改变原图宽高比。
        let small = floating && area.height() < 110.;
        let thumb = rect(
            area.left() + 5.,
            area.top() + if small { 5. } else { 7. },
            area.width() - 10.,
            area.height() - if small { 34. } else { 40. },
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
                // 加号只给轻微圆形衬底。悬停时图标与卡片一起响应，拖入和单击仍共用整格。
                let side = if floating && import {
                    ui.painter().circle_filled(
                        thumb.center(),
                        19. + heat,
                        TEXT.gamma_multiply(0.08),
                    );
                    23.
                } else {
                    30.
                };
                let color = if hover || active { MINT } else { MUTED };
                glyph(ui, key, centered(thumb.center(), side + heat * 3. - press * 2.), color);
            }
        }
        if worn {
            glyph(ui, "shield", centered(area.min + vec2(14., 14.), 15.), MINT);
        }
        line(
            ui,
            rect(
                area.left() + 5.,
                area.bottom() - if small { 28. } else { 31. },
                area.width() - 10.,
                24.,
            ),
            name,
            13.,
            active,
            if active {
                MINT
            } else if hover || (floating && !import) {
                TEXT
            } else {
                MUTED
            },
            Align::Center,
        );
        r.clicked()
    }
}
