//! 主列表和目标选择器各自使用有限高度的虚拟滚动区，不依赖 Studio 外层的剩余高度。
use super::*;

impl SortKey {
    fn label(self) -> &'static str {
        match self {
            Self::Recent => text("最近游玩", "Last played"),
            Self::Name => text("世界名称", "World name"),
            Self::Instance => text("所属实例", "Instance"),
            Self::Ticks => text("累计运行时间", "World age"),
            Self::Version => text("存档格式版本", "Data version"),
        }
    }
}

impl Catalog {
    /// 搜索、排序和刷新共用一行。过窄时让搜索框独占首行，避免清空区与工具图标相交。
    pub(super) fn toolbar(&mut self, ui: &mut Ui) -> bool {
        let top = widgets::slot(ui, 34.);
        let stacked = top.width() < 260.;
        let controls = if stacked { widgets::slot(ui, 34.) } else { top };
        let field = if stacked {
            top
        } else {
            top.with_max_x(top.right() - 84.)
        };
        let mut pane = widgets::pane(ui, field, "catalog-search");
        let hint = if field.width() < 242. {
            text("搜索世界", "Search worlds")
        } else {
            text(
                "搜索世界、实例、目录或版本",
                "World, instance, folder or version",
            )
        };
        let mut reset = search(&mut pane, field, "query", &mut self.query, hint).changed();
        let tip = format!("{} · {}", text("排序", "Sort by"), self.order.label());
        let sort = centered(controls.right_center() - vec2(57., 0.), 34.);
        let response = btn(ui, sort, "sort", "", &tip, Tone::Tab);
        Popup::menu(&response).show(|ui| {
            for order in [
                SortKey::Recent,
                SortKey::Name,
                SortKey::Instance,
                SortKey::Ticks,
                SortKey::Version,
            ] {
                if ui
                    .selectable_value(&mut self.order, order, order.label())
                    .clicked()
                {
                    reset = true;
                    ui.close();
                }
            }
        });
        if reset {
            self.filter();
        }
        if tool(
            ui,
            controls,
            0,
            "refresh",
            text("刷新所有世界", "Refresh all worlds"),
            self.loading.is_none() && self.transfer.is_none(),
        ) {
            self.refresh(ui.ctx());
        }
        reset
    }

    /// 扫描仅报告当前实例。复制进入提交阶段后隐藏取消入口，不提前释放使用标记。
    pub(super) fn status(&mut self, ui: &mut Ui) {
        if let Some(job) = self
            .job()
            .or_else(|| self.loading.as_ref().map(|task| &task.job))
        {
            let progress = job.snapshot();
            let area = widgets::slot(ui, 34.);
            let cancel = self.transfer.is_some() && job.can_cancel();
            if cancel && tool(ui, area, 0, "close", text("取消复制", "Cancel copy"), true) {
                job.cancel();
            }
            let width = area.width() - if cancel { 42. } else { 0. };
            let label = if progress.total > 0 {
                format!(
                    "{} / {}   ·   {}",
                    progress.done, progress.total, progress.phase
                )
            } else {
                progress.phase
            };
            line(
                ui,
                rect(area.left(), area.top(), width, 25.),
                &label,
                13.,
                false,
                MUTED,
                Align::Min,
            );
            let ratio = (progress.total > 0).then(|| progress.done as f32 / progress.total as f32);
            widgets::progress(
                ui,
                "catalog-progress",
                rect(area.left(), area.bottom() - 4., width, 4.),
                ratio,
            );
        } else if let Some((at, message)) = &self.notice {
            // 成功消息只短暂给出实际发布名称，方便找到自动编号的副本。
            let remaining = Duration::from_secs(5).saturating_sub(at.elapsed());
            if !remaining.is_zero() {
                ui.add(Label::new(RichText::new(message).color(MINT)).truncate())
                    .on_hover_text(message);
                ui.ctx().request_repaint_after(remaining);
            }
        }

        // 异常按实例合并到一个可展开的入口，长路径和错误详情仅在需要时占用空间。
        if !self.index.warnings.is_empty() && self.loading.is_none() {
            let label = format!(
                "{} · {}",
                text("未能读取的实例", "Unreadable instances"),
                self.index.warnings.len()
            );
            crate::design::disclosure(RichText::new(label).color(AMBER)).show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("catalog-errors")
                    .max_height(108.)
                    .show(ui, |ui| {
                        for warning in &self.index.warnings {
                            ui.add(Label::new(warning).wrap().selectable(true));
                        }
                    });
            });
        }
    }

    pub(super) fn list(&mut self, ui: &mut Ui, reset: bool) -> Result<()> {
        if self.visible.is_empty() {
            if self.loading.is_none() {
                let area = widgets::slot(ui, 110.);
                let caption = if self.items.is_empty() {
                    text("还没有实例", "No instances yet")
                } else if self.index.rows.is_empty() {
                    text("没有找到世界", "No worlds found")
                } else {
                    text("没有匹配的世界", "No matching worlds")
                };
                empty(ui, area, "world", caption);
            }
            return Ok(());
        }

        // 使用父页面的实际剪裁高度；ScrollArea 内 available_height 可能是无限大。
        let limit = (ui.clip_rect().height() - 56.).clamp(104., 720.);
        let stacked = ui.available_width() < 470.;
        let height = if stacked { 104. } else { 66. };
        let mut scroll = ScrollArea::vertical()
            .id_salt("catalog-worlds")
            .max_height(limit)
            .auto_shrink([false, true]);
        if reset {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let mut locate = None;
        let mut pictures = Vec::new();
        let occupied = self.busy || self.transfer.is_some() || self.loading.is_some();
        let can_choose = self.index.sites.len() > 1;
        scroll.show_rows(ui, height, self.visible.len(), |ui, range| {
            for i in range {
                let index = self.visible[i];
                let row = &mut self.index.rows[index];
                let site = &self.index.sites[row.site];
                let item = &site.item;
                let world = &row.world;
                let area = widgets::slot(ui, height);
                let mut pane = widgets::pane(ui, area, ("world", &item.uuid, &world.dir));
                let ui = &mut pane;
                let width = area.width() - if stacked { 0. } else { 164. };
                let body = rect(area.left(), area.top(), width, 66.);
                let tools = if stacked {
                    let width = area.width().min(160.);
                    rect(
                        area.center().x - width / 2.,
                        area.bottom() - 36.,
                        width,
                        36.,
                    )
                } else {
                    area
                };
                // 点击信息区打开地图，行尾统计图标直达同一浮窗的统计标签。
                if row.picture.is_none() && body.width() >= 158. {
                    pictures.push(index);
                }
                let hover = describe(ui, body, site, world, row.picture.as_mut(), self.order);
                // 四枚图标在窄窗居中均分，图标的命中范围不能超出当行或遮住相邻操作。
                let mut action = |column: usize, key: &str, tip: &str, enabled: bool| {
                    if !stacked {
                        return tool(ui, tools, column, key, tip, enabled);
                    }
                    let cell = tools.width() / 4.;
                    let center = tools.right_center() - vec2((column as f32 + 0.5) * cell, 0.);
                    widgets::tool(
                        ui,
                        centered(center, cell.min(34.)),
                        key,
                        tip,
                        Tone::Tab,
                        enabled,
                    )
                };
                if hover.clicked() {
                    self.inspector = Some(Inspector::new(item, world, false));
                }
                // 全部世界直接沿用被点击行的真实实例，不能依赖主页面当前选择。
                if action(3, "world-edit", text("世界编辑器", "World editor"), world.error.is_none()) {
                    self.inspector = Some(Inspector::edit(item, world));
                }
                if action(2, "world-stats", text("世界统计", "World statistics"), true) {
                    self.inspector = Some(Inspector::new(item, world, true));
                }
                let tip = if world.error.is_some() {
                    text("存档信息损坏，无法复制", "Cannot copy an unreadable world")
                } else if !can_choose {
                    text("没有其他可用实例", "No other instance available")
                } else if occupied {
                    text(
                        "请等待游戏或任务结束",
                        "Wait for the game or task to finish",
                    )
                } else {
                    text("复制到其他实例", "Copy to another instance")
                };
                if action(
                    1,
                    "copy",
                    tip,
                    !occupied && can_choose && world.error.is_none(),
                ) {
                    self.target_query.clear();
                    self.picker = Some(index);
                }
                if action(
                    0,
                    "folder",
                    text("打开世界文件夹", "Open world folder"),
                    true,
                ) {
                    locate = Some(index);
                }
            }
        });
        self.load_pictures(ui.ctx(), pictures);
        // 在循环外处理可能失败的系统操作，持有核对后的目录句柄直到发出打开请求。
        if let Some(index) = locate {
            let row = &self.index.rows[index];
            let _handles = self.index.sites[row.site].world(&row.world.dir, row.world.identity)?;
            open::that_detached(&row.world.dir).context("无法打开世界目录。")?;
        }
        Ok(())
    }

    pub(super) fn choose_target(&mut self, ui: &mut Ui) {
        let Some(index) = self.picker else { return };
        let row = &self.index.rows[index];
        let source = &self.index.sites[row.site].item;
        let mut selected = None;
        let modal = Modal::new(ui.id().with(("copy-world", &row.world.dir))).show(ui.ctx(), |ui| {
            // 选中目标行即开始复制，不预选实例，避免误把上次使用的位置当成本次目标。
            let screen = ui.ctx().content_rect();
            ui.set_width((screen.width() - 64.).clamp(160., 460.));
            ui.spacing_mut().item_spacing.y = 7.;
            let header = widgets::slot(ui, 34.);
            let title = format!("{} · {}", text("复制到", "Copy to"), row.world.title);
            let name = header.with_max_x(header.right() - 44.);
            line(ui, name, &title, 16., true, TEXT, Align::Min);
            ui.interact(name, ui.id().with("source"), Sense::hover())
                .on_hover_text(format!("{}\n{}", source.label(), row.world.dir.display()));
            if tool(ui, header, 0, "close", tr("关闭"), true) {
                ui.close();
            }
            let field = widgets::slot(ui, 34.);
            let mut pane = widgets::pane(ui, field, "find-target");
            let changed = search(
                &mut pane,
                field,
                "target",
                &mut self.target_query,
                text("搜索目标实例或版本", "Instance or version"),
            )
            .changed();
            let query = self.target_query.to_lowercase();
            let targets: Vec<_> = self
                .index
                .sites
                .iter()
                .enumerate()
                .filter(|(_, site)| {
                    site.item.uuid != source.uuid
                        && query
                            .split_whitespace()
                            .all(|word| site.search.contains(word))
                })
                .collect();
            if targets.is_empty() {
                ui.colored_label(MUTED, text("没有匹配的实例", "No matching instances"));
                return;
            }
            let mut scroll = ScrollArea::vertical()
                .id_salt("copy-targets")
                .min_scrolled_height(54.)
                .max_height((screen.height() - 160.).clamp(54., 360.));
            if changed {
                scroll = scroll.vertical_scroll_offset(0.);
            }
            scroll.show_rows(ui, 54., targets.len(), |ui, range| {
                for i in range {
                    let (number, site) = targets[i];
                    let item = &site.item;
                    let area = widgets::slot(ui, 54.);
                    let tip = format!(
                        "{}\n{}",
                        item.label(),
                        item.game_dir().join("saves").display()
                    );
                    let response = hit(ui, area, ("target", &item.id), &tip);
                    row_highlight(ui, response.id, area, response.hovered(), HOVER);
                    let left = area.left() + 8.;
                    let width = area.width() - 48.;
                    line(
                        ui,
                        rect(left, area.top() + 2., width, 25.),
                        item.label(),
                        15.,
                        true,
                        TEXT,
                        Align::Min,
                    );
                    // 显示游戏版本及实际目录，方便区分不同实例库中同名、同版本的目标。
                    let detail = format!(
                        "{} {}   ·   {}",
                        item.version,
                        item.loader,
                        item.path.display()
                    );
                    widgets::path_line(
                        ui,
                        rect(left, area.top() + 27., width, 22.),
                        &detail,
                        12.,
                        MUTED,
                    );
                    glyph(
                        ui,
                        "copy",
                        centered(area.right_center() - vec2(18., 0.), 18.),
                        MINT,
                    );
                    if response.clicked() {
                        selected = Some(number);
                    }
                }
            });
        });
        if let Some(target) = selected {
            self.picker = None;
            self.start_copy(ui.ctx(), index, target);
        } else if modal.should_close() {
            self.picker = None;
        }
    }
}

/// 标题优先，空间足够时才把当前排序对应的时间或格式放在右列。完整信息始终可悬停查看。
fn describe(
    ui: &Ui,
    area: Rect,
    site: &Site,
    world: &World,
    picture: Option<&mut Picture>,
    order: SortKey,
) -> Response {
    // 与实例内的列表同步切换模式名，实例名与存档原文不参与翻译。
    let subtitle = world.subtitle();
    let detail = if subtitle.is_empty() {
        site.item.label().to_owned()
    } else {
        format!("{}   ·   {subtitle}", site.item.label())
    };
    let metric = match order {
        SortKey::Ticks => world.info.ticks.map(|ticks| {
            let minutes = ticks / 1200;
            format!("{} h {:02} min", minutes / 60, minutes % 60)
        }),
        SortKey::Version => world
            .info
            .data_version
            .map(|version| format!("DataVersion {version}")),
        _ => None,
    };
    let mut tip = format!("{}\n{}\n{}", world.title, detail, world.dir.display());
    if let Some(value) = &metric {
        tip.push('\n');
        tip.push_str(value);
    }
    for value in [Some(world.date.as_str()), world.error.as_deref()]
        .into_iter()
        .flatten()
    {
        if !value.is_empty() {
            tip.push('\n');
            tip.push_str(value);
        }
    }
    tip.push('\n');
    tip.push_str(text("查看地图", "View map"));
    let response = hit(ui, area, "map", &tip);
    row_highlight(ui, response.id, area, response.hovered(), HOVER);
    // 这一帧只绘制就绪纹理或占位图，不在 Studio 的绘制线程同步访问各个磁盘。
    if area.width() >= 158. {
        let tile = centered(area.left_center() + vec2(28., 0.), 42.);
        if let Some(picture) = picture {
            picture.show(ui, tile, "world", || None);
        } else {
            glyph(ui, "world", tile, MINT);
        }
        // 全局和实例世界列表使用同一种悬停反馈，保留标题右侧空间给实际操作。
        if response.hovered() || response.has_focus() {
            ui.painter()
                .rect_filled(tile, CORNER_RADIUS, Color32::from_black_alpha(150));
            glyph(ui, "world-map", tile.shrink(10.), Color32::WHITE);
        }
    }
    let left = area.left() + if area.width() >= 158. { 62. } else { 6. };
    let width = area.right() - left - 8.;
    let value = metric.as_deref().unwrap_or(&world.date);
    let reserved = if width >= 300. && !value.is_empty() {
        162.
    } else {
        0.
    };
    line(
        ui,
        rect(left, area.top() + 6., width - reserved, 27.),
        &world.title,
        15.,
        true,
        TEXT,
        Align::Min,
    );
    if reserved > 0. {
        line(
            ui,
            rect(left + width - reserved, area.top() + 6., reserved, 27.),
            value,
            12.,
            false,
            MUTED,
            Align::Max,
        );
    }
    let color = if world.error.is_some() { ERROR } else { MUTED };
    line(
        ui,
        rect(left, area.top() + 33., width, 23.),
        &detail,
        13.,
        false,
        color,
        Align::Min,
    );
    response
}
