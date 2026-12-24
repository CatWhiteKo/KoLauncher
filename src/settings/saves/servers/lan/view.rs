//! 发现视图只处理当前实例，不写入启动器设置。离开时连同本次发现的地址一起释放监听。
use super::*;

impl Servers {
    /// 仅当用户打开了发现视图时接管服务器页。关闭后下一帧直接回到原列表。
    pub(in crate::settings::saves::servers) fn show_lan(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        busy: bool,
        released: bool,
    ) -> Result<bool> {
        // 临时持有当前会话，允许在同一帧通过 Servers 的标准写入流程更新列表。
        let slot = Arc::clone(&self.lan.0);
        let mut active = slot.lock();
        let Some(session) = active.as_mut() else {
            return Ok(false);
        };
        session.pass = ui.ctx().cumulative_pass_nr();

        // 返回和 Esc 都立即释放端口。先消费 Esc，避免外层设置窗口也跟着关闭。
        let top = rect(area.left(), area.top() + 8., area.width(), 34.);
        let back = rect(top.left(), top.top(), 34., 34.);
        if widgets::tool(
            ui,
            back,
            "back",
            "停止发现并返回服务器列表",
            Tone::Tab,
            true,
        ) || (crate::design::accepts_shortcuts(ui)
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)))
        {
            *active = None;
            if released {
                self.reload(item);
            }
            ui.ctx().request_repaint();
            return Ok(true);
        }

        // 手动刷新同时重读磁盘和重新入组。实例解除占用只更新清单，保留仍在广播的世界。
        let restart = tool(
            ui,
            top,
            0,
            "refresh",
            "重新监听局域网并刷新服务器列表",
            true,
        );
        if restart || released {
            self.reload(item);
            session.index(self.state.as_ref());
            if restart {
                session.restart();
            }
        }
        if let Err(err) = session.poll(ui.ctx()) {
            session.fail(err);
        }

        // 标题在两侧等宽操作区之间居中，失败详情悬停仍可读全。
        let heading = rect(top.left() + 40., top.top(), top.width() - 80., top.height());
        line(ui, heading, "局域网世界", 16., true, TEXT, Align::Center);
        ui.painter()
            .hline(area.x_range(), top.bottom() + 9., Stroke::new(1_f32, DIVIDER));
        let body = area.with_min_y(top.bottom() + 12.);
        if !session.error.is_empty() {
            empty(ui, body, "notice", &session.error);
            ui.interact(body, ui.id().with("lan-error"), Sense::hover())
                .on_hover_text(&session.error);
            return Ok(true);
        }
        if session.worlds.is_empty() {
            empty(ui, body, "relations", "正在等待局域网世界广播…");
            return Ok(true);
        }

        // 宽度不足时把操作移到下一行，保留完整的主机和端口。每行 ID 跟随端点，避免过期后误点邻行。
        let mut pane = widgets::pane(ui, body, "lan-worlds");
        let mut selected = None;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(&mut pane, |ui| {
                let narrow = ui.available_width() < if self.multiplayer { 344. } else { 304. };
                for (index, world) in session.worlds.iter().enumerate() {
                    let row = widgets::slot(ui, if narrow { 98. } else { 62. });
                    if !ui.is_rect_visible(row) {
                        continue;
                    }
                    let mut pane = widgets::pane(ui, row, ("lan-world", world.target));
                    let saved = session.saved.get(&world.target.0).copied();
                    if let Some(action) = self.world_row(&mut pane, row, world, saved, busy, narrow)
                    {
                        selected = Some((index, action));
                    }
                }
            });

        // 只处理仍在本轮列表中的显式点击。普通刷新及重复公告都不会触发启动或写入。
        if let Some((index, action)) = selected {
            // 本轮接收在绘制开始前已结束，行号只在当前帧内使用，不跨帧保存选择。
            let world = &session.worlds[index];
            ensure!(
                world.seen.elapsed() < LIFETIME,
                "该世界已停止广播，请刷新后重试。"
            );
            match action {
                Action::Join => {
                    // 先把不可编辑的地址交给启动流程，再关闭监听，避免占用游戏的发现端口。
                    self.quick = Some(Quick::Lan(world.target));
                    *active = None;
                }
                Action::Add => {
                    // 复用已有的文件快照比较、目录身份检查和原子写入，成功后立即更新行尾状态。
                    let edit = self.lan_edit(world, session.saved.get(&world.target.0).copied())?;
                    self.commit(item, Change::Confirm(edit))?;
                    session.index(self.state.as_ref());
                }
            }
            ui.ctx().request_repaint();
        }
        Ok(true)
    }

    /// 游戏可能已经为直连建立了隐藏记录。恢复可见性时保留原有的有效名称和资源包选择。
    fn lan_edit(&self, world: &World, saved: Option<(usize, bool)>) -> Result<Edit> {
        if let Some((index, hidden)) = saved {
            let entry = self
                .state
                .as_ref()
                .and_then(|list| list.entries.get(index))
                .context("服务器列表已变化，请刷新后重试。")?;
            ensure!(hidden && entry.hidden, "该地址已在服务器列表中。");
            // 部分直连记录没有可用名称，恢复时仅为这种记录补上已清理的显示名。
            let name = if entry.name.trim().is_empty() || entry.name.contains(char::is_control) {
                world.title.clone()
            } else {
                entry.name.clone()
            };
            return Ok(Edit::Form {
                index: Some(index),
                name,
                address: entry.address.clone(),
                textures: entry.textures,
                hidden: false,
            });
        }
        // 新条目只写入经清理的单行名称和真实端点。不会自动接受对方提供的资源包。
        Ok(Edit::Form {
            index: None,
            name: world.title.clone(),
            address: world.target.argument()?,
            textures: None,
            hidden: false,
        })
    }

    fn world_row(
        &self,
        ui: &mut Ui,
        row: Rect,
        world: &World,
        saved: Option<(usize, bool)>,
        busy: bool,
        narrow: bool,
    ) -> Option<Action> {
        // 地址独立占据第一行，广播标题只能显示在次要位置，无法挤掉真实主机与游戏端口。
        let columns = if self.multiplayer { 3 } else { 2 };
        let width = if narrow {
            row.width()
        } else {
            row.width() - columns as f32 * 40.
        };
        let info = rect(row.left(), row.top(), width, 60.);
        let address = world.target.0.to_string();
        let copy = hit(
            ui,
            info,
            "copy-address",
            &format!("复制地址  {address}\n{}", world.title),
        );
        row_highlight(ui, copy.id, row, copy.hovered(), HOVER);
        let mut left = info.left() + 6.;
        if info.width() >= 238. {
            glyph(
                ui,
                "screen",
                centered(info.left_center() + vec2(23., 0.), 26.),
                MINT,
            );
            left += 40.;
        }
        let span = info.right() - left - 6.;
        line(
            ui,
            rect(left, info.top() + 5., span, 27.),
            &address,
            15.,
            true,
            TEXT,
            Align::Min,
        );
        line(
            ui,
            rect(left, info.top() + 32., span, 22.),
            &world.title,
            13.,
            false,
            MUTED,
            Align::Min,
        );

        // 操作沿右侧排列。窄窗时独立成行并居中，不让工具覆盖地址文本。
        let tools = if narrow {
            let width = columns as f32 * 40. - 6.;
            rect(row.center().x - width / 2., row.bottom() - 36., width, 34.)
        } else {
            row
        };
        if tool(ui, tools, columns - 1, "copy", "复制服务器地址", true) || copy.clicked() {
            ui.ctx().copy_text(address);
        }

        // 旧版直接提供复制和添加，清单缺失或列表损坏时不阻断仍然可用的操作。
        let added = matches!(saved, Some((_, false)));
        let tip = if added {
            "已在游戏服务器列表中"
        } else if busy {
            "实例正在使用，暂时只能复制地址"
        } else if self.state.is_none() {
            &self.error
        } else if saved.is_some() {
            "在游戏服务器列表中恢复此隐藏地址"
        } else {
            "添加到当前实例的游戏服务器列表"
        };
        let icon = if added { "check" } else { "add" };
        if tool(
            ui,
            tools,
            columns - 2,
            icon,
            tip,
            !added && !busy && self.state.is_some(),
        ) {
            return Some(Action::Add);
        }
        if self.multiplayer {
            let tip = if busy {
                "实例正在使用，暂时无法加入"
            } else {
                tr("快速加入服务器")
            };
            let play = centered(tools.right_center() - vec2(17., 0.), 34.);
            if widgets::tool(ui, play, "play", tip, Tone::Primary, !busy) {
                return Some(Action::Join);
            }
        }
        None
    }
}

enum Action {
    Join,
    Add,
}
