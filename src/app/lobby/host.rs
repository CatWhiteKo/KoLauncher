//! 房主只管理启动器连接，不将核对码冒充游戏玩家身份，也不改写游戏白名单。
use super::*;

#[derive(Default)]
pub(super) struct Panel {
    page: usize,
    notes: HashMap<u64, String>,
    copied: Option<(u64, Instant)>,
    pub(super) scan: Option<Task<Manifest>>,
    error: String,
}

impl Launcher {
    pub(super) fn begin_sharing(&mut self, ctx: &Context) {
        // 只在用户读完分享范围并点击后抓取本轮房源。手填端口没有目录授权，不能从端口反查进程。
        let Some(row) = self.lobby.sharing.as_ref() else {
            return;
        };
        let phase = t("读取共享环境", "Reading shared environment");
        self.lobby.host.error.clear();
        self.lobby.host.scan = match &row.source {
            SourceId::Game(uuid, started) => {
                let Some(play) = self.runs.values().find(|play| {
                    play.item.uuid == *uuid && play.started == Some(*started) && !play.finishing()
                }) else {
                    return;
                };
                let item = play.item.clone();
                let root = self.lib.root.clone();
                Some(Task::start(ctx, phase, move |job| {
                    Manifest::from_game(&root, &item, job)
                }))
            }
            SourceId::Server(id, _) => {
                let Some(server) = self.lib.servers().iter().find(|server| &server.id == id) else {
                    return;
                };
                let entry = server.entry.clone();
                Some(Task::start(ctx, phase, move |job| {
                    Manifest::from_server(&entry, job)
                }))
            }
            SourceId::Manual => None,
        };
    }
}

impl Lobby {
    pub(super) fn finish_sharing(&mut self) {
        let cancelled = self
            .host
            .scan
            .as_ref()
            .is_some_and(|scan| scan.job.cancelled());
        let Some(result) = Task::take(&mut self.host.scan) else {
            return;
        };
        if cancelled {
            return;
        }
        match result {
            Ok(snapshot) => {
                if let Some(session) = &self.session {
                    self.host
                        .send(session, RoomCommand::Share(Some(Arc::new(snapshot))));
                }
            }
            Err(error) => {
                // 未识别的核心不退回推测版本，访问失败也不发布空模组表。
                eprintln!("无法生成房间环境，{error:#}");
                self.host.error = t(
                    "无法完整核验环境，仍可正常联机。",
                    "Environment unknown. Play is still available.",
                )
                .into();
            }
        }
    }

    pub(super) fn hosting(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        version: &str,
        guests: &Guests,
    ) -> bool {
        let (Some(row), Some(session)) = (&self.sharing, &self.session) else {
            return false;
        };
        let bottom = area.with_min_y(area.bottom() - 42.);
        let end = bottom.with_min_x(bottom.right() - if area.width() < 420. { 46. } else { 150. });
        if btn(
            ui,
            end,
            "stop",
            if end.width() < 60. {
                ""
            } else {
                t("关闭房间", "Close room")
            },
            t(
                "断开所有好友，保留游戏运行",
                "Disconnect friends and keep the game running",
            ),
            Tone::Stop,
        )
        .clicked()
        {
            self.leave();
            return false;
        }
        let invite = bottom.with_max_x(end.left() - 10.);
        if let Some(shared) = guests
            .invites
            .iter()
            .find(|pass| pass.kind == Ticket::Shared)
        {
            // 公共码始终保留在底栏。刷新仅作废旧码，不踢出已经放行的访客。
            let rotate = invite.with_min_x(invite.right() - 42.);
            if btn(
                ui,
                rotate,
                "refresh",
                "",
                t(
                    "撤销公共码并换发，不断开已有连接",
                    "Revoke and replace the shared code",
                ),
                Tone::Plain,
            )
            .clicked()
            {
                self.host.send(session, RoomCommand::Revoke(shared.id));
            }
            self.host.copy(
                ui,
                invite.with_max_x(rotate.left() - 8.),
                shared.id,
                shared.code.as_deref(),
                true,
            );
        }
        let pending = guests
            .peers
            .iter()
            .filter(|peer| peer.remaining.is_some())
            .count();
        let count = guests.peers.len() - pending;
        let title = if crate::locale::english() {
            format!("{count} connected")
        } else {
            format!("{count} 位好友已连接")
        };
        let detail = format!("{}  ·  {}  ·  {}", row.title, row.port, version);
        let content = pane::heading(
            ui,
            area.with_max_y(bottom.top() - 10.),
            "relay",
            &title,
            &detail,
        );
        let tabs = content.with_max_y(content.top() + 36.);
        let width = (tabs.width() - 12.) / 3.;
        let members = if pending == 0 {
            format!("{}  {count}", t("访客", "Guests"))
        } else {
            format!("{}  {pending}", t("待审批", "Pending"))
        };
        let invitations = format!(
            "{}  {}",
            t("独立邀请", "Invites"),
            guests.invites.len().saturating_sub(1)
        );
        let sharing = if guests.shared.is_some() {
            t("分享中", "Shared")
        } else {
            t("环境", "Environment")
        };
        for (index, (icon, label)) in [
            ("user", members.as_str()),
            ("link", invitations.as_str()),
            ("package", sharing),
        ]
        .into_iter()
        .enumerate()
        {
            let tab = rect(
                tabs.left() + (width + 6.) * index as f32,
                tabs.top(),
                width,
                tabs.height(),
            );
            let tone = if self.host.page == index {
                Tone::Active
            } else {
                Tone::Tab
            };
            if btn(ui, tab, icon, label, label, tone).clicked() {
                self.host.page = index;
            }
        }
        let body = content.with_min_y(tabs.bottom() + 6.);
        self.host.notes.retain(|id, _| {
            guests.invites.iter().any(|pass| pass.id == *id)
                || guests.peers.iter().any(|peer| peer.invite == *id)
        });
        let mut share = false;
        // 在固定父级记录选中的分页；下层滚动区仍按页各自记忆位置，访客数量和审批倒计时不触发切页。
        liquid::page(ui, "room-admin-page", self.host.page);
        pane::scroll(ui, body, ("room-admin", self.host.page), |ui| {
            if !self.host.error.is_empty() {
                ui.label(RichText::new(&self.host.error).color(ERROR));
            }
            match self.host.page {
                0 => self.host.members(ui, session, guests),
                1 => self.host.invitations(ui, session, guests),
                _ => {
                    share =
                        self.host
                            .environment(ui, session, guests, row.source != SourceId::Manual)
                }
            }
        });
        share
    }
}

impl Panel {
    fn send(&mut self, session: &Session, command: RoomCommand) {
        self.error = session
            .send(command)
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
    }

    fn copy(&mut self, ui: &Ui, area: Rect, id: u64, code: Option<&str>, primary: bool) {
        let Some(code) = code else {
            if primary {
                line(
                    ui,
                    area,
                    t("正在重连中继…", "Reconnecting…"),
                    14.,
                    true,
                    MUTED,
                    Align::Center,
                );
            }
            return;
        };
        let done = self
            .copied
            .is_some_and(|(last, when)| id == last && when.elapsed() < Duration::from_secs(2));
        let label = if primary {
            t("复制公共邀请码", "Copy shared invite")
        } else {
            ""
        };
        if btn(
            ui,
            area,
            if done { "check" } else { "copy" },
            label,
            t(
                "复制邀请码，仅发送给可信好友",
                "Copy invitation for trusted friends only",
            ),
            if primary { Tone::Primary } else { Tone::Tab },
        )
        .clicked()
        {
            ui.ctx().copy_text(code.to_owned());
            self.copied = Some((id, Instant::now()));
        }
    }

    fn members(&mut self, ui: &mut Ui, session: &Session, guests: &Guests) {
        let (_, bar) = ui.allocate_space(vec2(ui.available_width(), 34.));
        if pane::toggle(
            ui,
            bar,
            t("新访客需审批", "Approve new guests"),
            t(
                "来访者可在等待页看到临时核对码，批准前不转发游戏连接",
                "Compare the guest’s code before allowing game traffic",
            ),
            guests.approval,
        ) {
            self.send(session, RoomCommand::Approval(!guests.approval));
        }
        if guests.peers.is_empty() {
            let (_, row) = ui.allocate_space(vec2(ui.available_width(), 38.));
            line(
                ui,
                row,
                t("等待好友加入", "Waiting for friends"),
                14.,
                false,
                MUTED,
                Align::Center,
            );
        }
        // 审批在前，行 ID 使用不可复用的连接编号。断线或排序变化不会把点击交给下一位玩家。
        let mut peers: Vec<_> = guests.peers.iter().collect();
        peers.sort_by_key(|peer| peer.remaining.is_none());
        for peer in peers {
            let (_, row) = ui.allocate_space(vec2(ui.available_width(), 42.));
            let controls = ui.new_child(UiBuilder::new().id_salt(("guest", peer.id)).max_rect(row));
            let pending = peer.remaining.is_some();
            let action = centered(row.right_center() - vec2(18., 0.), 34.);
            let end = if pending {
                action.left() - 44.
            } else {
                action.left() - 8.
            };
            let label = self
                .notes
                .get(&peer.invite)
                .filter(|name| !name.trim().is_empty())
                .map(|name| format!("{name}  ·  {}", peer.label))
                .unwrap_or_else(|| format!("{}  ·  #{}", peer.label, peer.invite));
            let left = row.with_max_x(end - (row.width() * 0.35).clamp(90., 170.));
            pane::caption(
                &controls,
                left,
                &label,
                if pending { AMBER } else { TEXT },
                true,
            );
            let state = row.with_min_x(left.right() + 6.).with_max_x(end);
            let detail = peer
                .remaining
                .map(|seconds| format!("{seconds} s"))
                .unwrap_or_else(|| route_text(peer.route));
            line(ui, state, &detail, 13., false, MUTED, Align::Max);
            if pending {
                if btn(
                    &controls,
                    action.translate(vec2(-40., 0.)),
                    "check",
                    "",
                    t("允许此连接", "Approve connection"),
                    Tone::Primary,
                )
                .clicked()
                {
                    self.send(session, RoomCommand::Decide(peer.id, true));
                }
                if btn(
                    &controls,
                    action,
                    "close",
                    "",
                    t("拒绝此连接", "Decline connection"),
                    Tone::Tab,
                )
                .clicked()
                {
                    self.send(session, RoomCommand::Decide(peer.id, false));
                }
            } else if btn(
                &controls,
                action,
                "signout",
                "",
                t("断开这位访客，不撤销邀请码", "Disconnect this guest only"),
                Tone::Tab,
            )
            .clicked()
            {
                self.send(session, RoomCommand::Disconnect(peer.id));
            }
        }
    }

    fn invitations(&mut self, ui: &mut Ui, session: &Session, guests: &Guests) {
        let (_, bar) = ui.allocate_space(vec2(ui.available_width(), 36.));
        let mut controls = ui.new_child(UiBuilder::new().id_salt("issue").max_rect(bar));
        if guests.invites.len() >= crate::rooms::MAX_INVITES {
            controls.disable();
        }
        let half = (bar.width() - 8.) / 2.;
        if btn(
            &controls,
            bar.with_max_x(bar.left() + half),
            "add",
            t("独立邀请码", "New invite"),
            t(
                "创建可单独撤销的重复使用码",
                "Reusable, independently revocable code",
            ),
            Tone::Plain,
        )
        .clicked()
        {
            self.send(session, RoomCommand::Issue(Ticket::Personal));
        }
        if btn(
            &controls,
            bar.with_min_x(bar.right() - half),
            "shield",
            t("一次性邀请", "Single use"),
            t("第一位访客获准后失效", "Expires on first approval"),
            Tone::Plain,
        )
        .clicked()
        {
            self.send(session, RoomCommand::Issue(Ticket::Once));
        }
        for pass in guests
            .invites
            .iter()
            .rev()
            .filter(|pass| pass.kind != Ticket::Shared)
        {
            let (_, row) = ui.allocate_space(vec2(ui.available_width(), 40.));
            let mut controls =
                ui.new_child(UiBuilder::new().id_salt(("ticket", pass.id)).max_rect(row));
            let kind = if pass.kind == Ticket::Once {
                t("一次", "Once")
            } else {
                t("独立", "Reusable")
            };
            let title = format!("#{}   {kind}", pass.id);
            let label = row.with_max_x(row.left() + 116.);
            pane::caption(&controls, label, &title, MINT, true);
            let revoke = centered(row.right_center() - vec2(18., 0.), 34.);
            let copy = revoke.translate(vec2(-40., 0.));
            let edit = row
                .with_min_x(label.right() + 4.)
                .with_max_x(copy.left() - 8.)
                .shrink2(vec2(0., 4.));
            if edit.width() > 48. {
                let note = self.notes.entry(pass.id).or_default();
                controls.place(
                    edit,
                    TextEdit::singleline(note)
                        .hint_text(t("本机备注", "Private note"))
                        .desired_width(edit.width())
                        .char_limit(40)
                        .vertical_align(Align::Center),
                );
            }
            self.copy(&controls, copy, pass.id, pass.code.as_deref(), false);
            if btn(
                &controls,
                revoke,
                "trash",
                "",
                t(
                    "撤销此邀请及待审请求",
                    "Revoke this invitation and pending requests",
                ),
                Tone::Tab,
            )
            .clicked()
            {
                self.send(session, RoomCommand::Revoke(pass.id));
            }
        }
    }

    fn environment(
        &mut self,
        ui: &mut Ui,
        session: &Session,
        guests: &Guests,
        managed: bool,
    ) -> bool {
        if !managed {
            ui.label(t(
                "手动端口没有可核验的环境，好友仍可直接连接。",
                "Manual port: environment unknown. Direct play is available.",
            ));
            return false;
        }
        if let Some(scan) = &self.scan {
            let (_, row) = ui.allocate_space(vec2(ui.available_width(), 38.));
            pane::progress(ui, row, &scan.job, t("读取共享环境", "Reading environment"));
            return false;
        }
        if let Some(count) = guests.shared {
            let (_, row) = ui.allocate_space(vec2(ui.available_width(), 38.));
            let action = row.with_min_x(row.right() - 166.);
            let text = format!("{}  ·  {count}", t("已分享模组快照", "Shared mods"));
            pane::caption(ui, row.with_max_x(action.left() - 8.), &text, MINT, true);
            if btn(
                ui,
                action,
                "stop",
                t("停止分享", "Stop sharing"),
                t(
                    "撤回当前与后续连接的清单，不能收回已复制的信息",
                    "Withdraw the list; already copied information cannot be recalled",
                ),
                Tone::Plain,
            )
            .clicked()
            {
                self.send(session, RoomCommand::Share(None));
            }
            return false;
        }
        // 在显式操作前不读取任何模组。用户可按本轮邀请范围判断是否愿意提供这些元数据。
        ui.label(t(
            "向本房间已获准的访客分享游戏版本、加载器和当前启用的模组快照（声明、平台编号、大小与摘要）。不发送原件、路径或配置。",
            "Share game, loader and enabled mods (metadata, platform IDs, sizes and hashes) with admitted guests. No files, paths or settings."
        ));
        let (_, row) = ui.allocate_space(vec2(ui.available_width(), 38.));
        btn(
            ui,
            row,
            "share",
            t("同意并分享环境", "Share environment"),
            "",
            Tone::Primary,
        )
        .clicked()
    }
}
