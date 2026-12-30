//! 组件切换向导。两个步骤使用同一个目标 Minecraft 版本，禁止沿用旧版本的加载器构建号。
use super::*;
use crate::packs::migration::wording;

const CHANNELS: [(&str, &str); 4] = [
    ("release", "正式版"),
    ("snapshot", "快照版"),
    ("old_beta", "Beta"),
    ("old_alpha", "Alpha"),
];

struct Build {
    id: String,
    tag: String,
    channel: usize,
}

/// 浏览和确认只保存目标版本，不创建文件。每次进入新列表即释放上一轮任务接收端。
pub(super) struct Picker {
    mc: String,
    select_game: bool,
    from_game: bool,
    channel: usize,
    loader: usize,
    rows: Vec<Build>,
    request: Option<Task<Vec<Build>>>,
    revision: u64,
    error: String,
    query: String,
    reset: bool,
    // 外层表示是否已进入确认页，内层 None 表示用户明确点选了纯原版。
    confirm: Option<Option<LoaderSelection>>,
    optifine: crate::app::OptiFinePicker,
    // 独立迁移入口仅在 Forge 需要先确认可选组件，其他加载器仍直接检查。
    migrating: bool,
    review: Option<migration::Review>,
    pub(super) closed: bool,
}

impl Picker {
    // 仅把游戏版本、加载器和确认页的导航状态交给外层，搜索和版本数据变化不会触发整页切换。
    pub(super) fn step(&self) -> (bool, bool, bool) {
        (self.select_game, self.confirm.is_some(), self.review.is_some())
    }

    pub(super) fn new(
        ctx: &Context,
        item: &Instance,
        select_game: bool,
        lib: &Library,
        migrating: bool,
    ) -> Result<Self> {
        let mut picker = Self {
            mc: item.version.clone(),
            select_game,
            from_game: select_game,
            channel: 0,
            loader: LOADERS
                .iter()
                .position(|kind| kind.id() == item.loader)
                .unwrap_or(0),
            rows: Vec::new(),
            request: None,
            revision: 0,
            error: String::new(),
            query: String::new(),
            reset: true,
            confirm: None,
            optifine: Default::default(),
            migrating,
            review: None,
            closed: false,
        };
        picker.fetch(ctx, lib)?;
        Ok(picker)
    }

    // 组件页与新建实例使用同一份清单，日期和分类只在目录变化时转换一次。
    fn game_rows(entries: Vec<serde_json::Value>) -> Vec<Build> {
        entries
            .into_iter()
            .filter_map(|v| {
                let id = v["id"].as_str()?.to_owned();
                let channel = CHANNELS.iter().position(|(key, _)| v["type"] == *key)?;
                let tag = v["releaseTime"]
                    .as_str()
                    .and_then(|s| s.get(..10))
                    .unwrap_or_default()
                    .to_owned();
                Some(Build { id, channel, tag })
            })
            .collect()
    }

    fn loader_rows(builds: Vec<game::LoaderVersion>) -> Vec<Build> {
        builds
            .into_iter()
            .map(|build| Build {
                id: build.version,
                tag: if build.recommended {
                    tr("推荐")
                } else if build.preview {
                    tr("预览版")
                } else {
                    ""
                }
                .into(),
                channel: 0,
            })
            .collect()
    }

    /// 进入新列表时清理上个游戏的查询和结果。手动刷新保留当前列表，等待网络时仍能点选。
    fn fetch(&mut self, ctx: &Context, lib: &Library) -> Result<()> {
        self.request = None;
        self.query.clear();
        self.rows.clear();
        self.error.clear();
        self.reset = true;
        if self.select_game {
            match game::local_versions(&lib.root) {
                Ok(entries) => self.rows = Self::game_rows(entries),
                Err(error) => eprintln!("读取本地游戏清单失败，{error:#}"),
            }
        } else {
            self.revision = game::catalog::revision();
            if let Some(builds) = game::catalog::loader_builds(&self.mc, LOADERS[self.loader]) {
                self.rows = Self::loader_rows(builds);
                return Ok(());
            }
        }
        self.refresh(ctx, lib)
    }

    /// 用户主动刷新时仍可直接核对所选游戏的官方接口。失败时保留本地可浏览的版本。
    fn refresh(&mut self, ctx: &Context, lib: &Library) -> Result<()> {
        self.error.clear();
        if self.select_game {
            let root = lib.root.clone();
            let mirror = lib.download_sources().mirror(game::DownloadKind::Manifest);
            self.request = Some(Task::start(ctx, "查询 Minecraft 版本", move |job| {
                game::versions(&root, mirror, job).map(Self::game_rows)
            }));
        } else if !self.mc.contains(' ') {
            let mc = self.mc.clone();
            let kind = LOADERS[self.loader];
            self.request = Some(Task::start(ctx, "查询加载器构建", move |job| {
                game::loader_versions(&mc, kind, job).map(Self::loader_rows)
            }));
        }
        Ok(())
    }

    fn back(&mut self, ui: &Ui, lib: &Library) -> Result<()> {
        if self.review.take().is_some() {
            // 释放本轮接收端会取消后台请求，重新选择时不会展示上一个加载器的结果。
            if self.migrating && LOADERS[self.loader] != ModLoader::Forge {
                self.confirm = None;
            }
        } else if self.confirm.is_some() {
            self.optifine = Default::default();
            self.confirm = None;
        } else if !self.select_game && self.from_game {
            self.select_game = true;
            self.fetch(ui.ctx(), lib)?;
        } else {
            self.closed = true;
        }
        ui.ctx().request_repaint();
        Ok(())
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        busy: bool,
        lib: &Library,
    ) -> Result<Option<Action>> {
        // 后台索引更新只替换正在浏览的列表，不打断手动刷新、搜索和确认操作。
        if !self.select_game && self.request.is_none() && self.revision != game::catalog::revision()
        {
            self.revision = game::catalog::revision();
            if let Some(builds) = game::catalog::loader_builds(&self.mc, LOADERS[self.loader]) {
                self.rows = Self::loader_rows(builds);
            }
        }
        if let Some(result) = Task::take(&mut self.request) {
            match result {
                Ok(rows) => self.rows = rows,
                Err(err) => {
                    eprintln!("查询组件版本失败，{err:#}");
                    self.error = wording(
                        "无法更新版本，请检查网络后重试。",
                        "Could not refresh versions. Check your connection and try again.",
                    ).into();
                }
            }
        }
        let mut pane = widgets::pane(ui, area, "component-picker");
        let ui = &mut pane;
        ui.spacing_mut().item_spacing.y = 0.;
        let head = widgets::slot(ui, 51.);
        let back = centered(head.left_center() + vec2(17., 0.), 33.);
        // Esc 逐级退出选择流程，避免确认前误关整个实例窗口。
        if btn(ui, back, "back", "", wording("返回上一层  Esc", "Back  Esc"), Tone::Tab).clicked()
            || (design::accepts_shortcuts(ui)
                && !ui.ctx().wants_keyboard_input()
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)))
        {
            self.back(ui, lib)?;
            return Ok(None);
        }
        let title = if self.review.is_some() {
            wording("模组迁移计划", "Migration plan")
        } else if self.migrating && self.select_game {
            wording("迁移到 Minecraft 版本", "Target Minecraft version")
        } else if self.migrating && self.confirm.is_some() {
            wording("确认迁移组件", "Review components")
        } else if self.migrating {
            wording("选择目标加载器", "Target mod loader")
        } else if self.confirm.is_some() {
            wording("确认切换组件", "Review changes")
        } else if self.select_game {
            wording("选择 Minecraft 版本", "Minecraft version")
        } else {
            tr("选择模组加载器")
        };
        line(
            ui,
            rect(head.left() + 44., head.top(), 216., 51.),
            title,
            17.,
            true,
            TEXT,
            Align::Min,
        );
        if let Some(review) = &mut self.review {
            return Ok(review.show(ui, head, item, busy, lib));
        }
        if self.confirm.is_some() {
            return Ok(self.confirmation(ui, item, busy, lib));
        }
        if !self.select_game {
            line(
                ui,
                rect(head.left() + 236., head.top(), head.width() - 280., 51.),
                &format!("Minecraft {}", self.mc),
                14.,
                true,
                MINT,
                Align::Max,
            );
        }
        if btn(
            ui,
            centered(head.right_center() - vec2(17., 0.), 33.),
            "refresh",
            "",
            wording("重新获取版本", "Refresh versions"),
            Tone::Tab,
        )
        .clicked()
        {
            self.refresh(ui.ctx(), lib)?;
        }
        let tabs = widgets::slot(ui, 38.);
        let width = tabs.width() / if self.select_game || self.migrating { 4. } else { 5. };
        let place = |i: usize| rect(tabs.left() + i as f32 * width, tabs.top(), width - 3., 35.);
        for (i, kind) in LOADERS.iter().enumerate() {
            let (title, icon, active) = if self.select_game {
                (tr(CHANNELS[i].1), "", i == self.channel)
            } else {
                let (title, icon) = loader_label(kind.id());
                (title, icon, i == self.loader)
            };
            if btn(
                ui,
                place(i),
                icon,
                title,
                "",
                if active { Tone::Active } else { Tone::Tab },
            )
            .clicked()
                && !active
            {
                if self.select_game {
                    self.channel = i;
                    self.reset = true;
                } else {
                    self.loader = i;
                    self.fetch(ui.ctx(), lib)?;
                }
                ui.ctx().request_repaint();
            }
        }
        // 纯原版与具体构建一样必须进入确认页。如果当前已是同一原版，则不提供无效切换。
        if !self.select_game && !self.migrating {
            let mut plain = widgets::pane(ui, place(4), "choose-vanilla");
            if self.mc == item.version && item.loader.is_empty() {
                plain.disable();
            }
            if btn(
                &plain,
                place(4),
                "release",
                tr("纯原版"),
                wording("不加载模组", "Run without mods"),
                Tone::Tab,
            )
            .clicked()
            {
                self.confirm = Some(None);
                ui.ctx().request_repaint();
            }
        }
        ui.add_space(7.);
        let field = widgets::slot(ui, 35.);
        let hint = if self.select_game {
            tr("搜索游戏版本")
        } else {
            wording("搜索加载器版本", "Search loader versions")
        };
        if design::search(ui, field, "component-version-search", &mut self.query, hint).changed() {
            self.reset = true;
        }
        ui.add_space(11.);
        // 两种列表的标签分别跟踪。切换频道或加载器只更新列表区域，搜索框保持原位。
        if self.select_game {
            design::liquid::page(ui, "component-channel", self.channel);
        } else {
            design::liquid::page(ui, "component-loader", self.loader);
        }
        let query = self.query.trim().to_ascii_lowercase();
        let rows: Vec<_> = self
            .rows
            .iter()
            .filter(|row| {
                (!self.select_game || row.channel == self.channel)
                    && (query.is_empty() || row.id.to_ascii_lowercase().contains(&query))
            })
            .collect();
        if self.request.is_some() && self.rows.is_empty() {
            let bar = widgets::slot(ui, 3.);
            widgets::progress(ui, "component-releases", bar, None);
        } else if rows.is_empty() {
            let text = if !self.error.is_empty() {
                &self.error
            } else if !query.is_empty() || self.select_game {
                tr("没有匹配的版本")
            } else if self.migrating {
                wording("此版本没有可用构建，请选择其他加载器", "No builds available. Choose a different loader.")
            } else {
                wording("此版本没有可用构建，可选择其他加载器或纯原版", "No builds available. Choose another loader or Vanilla.")
            };
            let area = ui.available_rect_before_wrap();
            line(
                ui,
                area,
                text,
                15.,
                false,
                if self.error.is_empty() { MUTED } else { ERROR },
                Align::Center,
            );
            ui.interact(area, ui.id().with("no-builds"), Sense::hover())
                .on_hover_text(text);
        } else {
            let mut list = ScrollArea::vertical()
                .id_salt("component-versions")
                .auto_shrink([false, false]);
            if std::mem::take(&mut self.reset) {
                list = list.vertical_scroll_offset(0.);
            }
            let mut selected = None;
            list.show_rows(ui, 41., rows.len(), |ui, range| {
                for i in range {
                    let build = rows[i];
                    let active = if self.select_game {
                        build.id == item.version
                    } else {
                        self.mc == item.version
                            && LOADERS[self.loader].id() == item.loader
                            && build.id == item.loader_version
                    };
                    let row = widgets::slot(ui, 41.);
                    let r = hit(ui, row, ("build", self.select_game, &build.id), &build.id);
                    design::row_highlight(ui, r.id, row, r.hovered() || r.has_focus(), HOVER);
                    let title = rect(row.left() + 12., row.top(), row.width() - 194., 41.);
                    line(
                        ui,
                        title,
                        &build.id,
                        15.,
                        true,
                        if active { MINT } else { TEXT },
                        Align::Min,
                    );
                    line(
                        ui,
                        rect(row.right() - 174., row.top(), 128., 41.),
                        if active { wording("当前版本", "Current") } else { &build.tag },
                        14.,
                        false,
                        if active { MINT } else { MUTED },
                        Align::Max,
                    );
                    glyph(
                        ui,
                        if active { "check" } else { "forward" },
                        centered(row.right_center() - vec2(19., 0.), 16.),
                        if active { MINT } else { MUTED },
                    );
                    ui.painter()
                        .hline(row.x_range(), row.bottom(), Stroke::new(1.0_f32, DIVIDER));
                    if r.clicked() && (!active || self.select_game) {
                        selected = Some(build.id.clone());
                    }
                }
            });
            if let Some(version) = selected {
                if self.select_game {
                    self.mc = version;
                    self.select_game = false;
                    self.fetch(ui.ctx(), lib)?;
                } else {
                    self.optifine = Default::default();
                    let target = LoaderSelection {
                        kind: LOADERS[self.loader],
                        version,
                        optifine: None,
                    };
                    if self.migrating && target.kind != ModLoader::Forge {
                        self.review = Some(migration::Review::start(
                            ui.ctx(), item, lib, &self.mc, &target,
                        ));
                    }
                    self.confirm = Some(Some(target));
                }
                ui.ctx().request_repaint();
            }
        }
        Ok(None)
    }

    /// 确认页明确展示旧值、新值和受影响范围。下载任务仅由最后一次点击触发。
    fn confirmation(&mut self, ui: &mut Ui, item: &Instance, busy: bool, lib: &Library) -> Option<Action> {
        let target = self.confirm.as_ref()?.as_ref();
        let (kind, version) = target.map_or(("", ""), |loader| {
            (loader.kind.id(), loader.version.as_str())
        });
        let format_loader =
            |id: &str, v: &str| format!("{} {v}", loader_label(id).0).trim_end().to_string();
        let source = format_loader(&item.loader, &item.loader_version);
        let dest = format_loader(kind, version);
        let labels = widgets::slot(ui, 31.);
        let width = (labels.width() - 168.) / 2.;
        let destination = if self.migrating {
            wording("新实例", "New instance")
        } else {
            wording("切换后", "After")
        };
        for (i, title) in [wording("当前", "Current"), destination].into_iter().enumerate() {
            let x = labels.left() + 124. + i as f32 * (width + 36.);
            line(
                ui,
                rect(x, labels.top(), width, 31.),
                title,
                14.,
                false,
                MUTED,
                Align::Min,
            );
        }
        for (title, a, b) in [
            ("Minecraft", item.version.as_str(), self.mc.as_str()),
            (wording("加载器", "Loader"), source.as_str(), dest.as_str()),
        ] {
            let row = widgets::slot(ui, 54.);
            ui.painter()
                .rect_filled(row.shrink2(vec2(0., 2.)), CORNER_RADIUS, PANEL);
            line(
                ui,
                rect(row.left() + 13., row.top(), 111., 54.),
                title,
                15.,
                true,
                TEXT,
                Align::Min,
            );
            for (i, label) in [a, b].into_iter().enumerate() {
                let x = row.left() + 124. + i as f32 * (width + 36.);
                let field = rect(x, row.top(), width, 54.);
                line(
                    ui,
                    field,
                    label,
                    15.,
                    false,
                    if i == 1 && a != b { MINT } else { MUTED },
                    Align::Min,
                );
                ui.interact(field, ui.id().with(("preview", title, i)), Sense::hover())
                    .on_hover_text(label);
            }
            glyph(
                ui,
                "forward",
                centered(pos2(row.left() + 142. + width, row.center().y), 16.),
                MUTED,
            );
        }
        if let Some(loader) = target.filter(|l| l.kind == ModLoader::Forge) {
            let row = widgets::slot(ui, 40.);
            self.optifine.show(ui, row, &self.mc, &loader.version);
        } else {
            ui.add_space(20.);
        }
        // 先处理本帧的勾选和版本切换，再为两种操作生成同一份精确选择，不能使用刚选构建时的空值。
        let selected = target.cloned().map(|mut loader| {
            loader.optifine = self.optifine.file();
            loader
        });
        let remaining = ui.available_rect_before_wrap();
        let area = rect(remaining.right() - 152., remaining.bottom() - 47., 152., 39.);
        if let Some(loader) = &selected {
            // 独立入口只允许创建新实例，不提供原地切换；官网目录尚未返回时不可把已勾选误当未选择。
            let (preview, tone) = if self.migrating {
                (area, Tone::Primary)
            } else {
                let width = (remaining.width() - 164.).clamp(0., 196.);
                (
                    rect(remaining.left(), area.top(), width, area.height()),
                    Tone::Tab,
                )
            };
            let mut controls = widgets::pane(ui, preview, "check-migration");
            if !self.optifine.ready() {
                controls.disable();
            }
            let label = if preview.width() >= 150. {
                wording("检查模组迁移", "Check mods")
            } else {
                ""
            };
            if btn(
                &controls,
                preview,
                "copy",
                label,
                wording(
                    "检查适配并迁移到新实例 · 未登记模组仅向 Modrinth 提交 SHA-1",
                    "Check compatibility in a new instance · Only SHA-1 hashes of untracked mods go to Modrinth",
                ),
                tone,
            )
            .on_disabled_hover_text(wording("请选择可用的 OptiFine 版本或取消勾选。", "Choose an available OptiFine build or uncheck it."))
            .clicked()
            {
                self.review = Some(migration::Review::start(
                    ui.ctx(), item, lib, &self.mc, loader,
                ));
                ui.ctx().request_repaint();
                return None;
            }
        }
        if self.migrating {
            return None;
        }
        // 与切换任务读取同一个自动快照开关。组件清单始终单独备份，不把它当成存档保护。
        // 降级风险由提交后的存档检查判定；选择在副本中切换时不会给原实例再建快照。
        let snapshot = lib.backup_enabled(library::backups::Trigger::Change);
        let (scope, caution) = match (snapshot, crate::locale::english()) {
            (true, false) => (
                "原地切换前将备份组件清单，并创建完整实例快照（含存档）。",
                "快照遵循实例历史的保留策略。请确认模组和存档兼容。",
            ),
            (false, false) => (
                "通常只备份组件清单。触发降级保护时可选完整快照或副本。",
                "模组和存档可能不兼容，请先备份重要世界。",
            ),
            (true, true) => (
                "In-place changes back up components and the full instance, including worlds.",
                "Snapshot retention applies. Check mod and world compatibility.",
            ),
            (false, true) => (
                "Components only, unless downgrade protection prompts for a snapshot or copy.",
                "Mods and worlds may be incompatible. Back up important worlds first.",
            ),
        };
        let note = widgets::slot(ui, 30.);
        glyph(
            ui,
            "notice",
            centered(note.left_center() + vec2(11., 0.), 17.),
            AMBER,
        );
        let tip = widgets::slot(ui, 26.);
        // 保持原有两行高度，不挤占下方操作区；窄窗省略时仍可悬停查看完整说明。
        for (key, row, text, color) in [
            ("backup-scope", note, scope, AMBER),
            ("backup-caution", tip, caution, MUTED),
        ] {
            let field = rect(row.left() + 28., row.top(), row.width() - 30., row.height());
            line(ui, field, text, 14., false, color, Align::Min);
            ui.interact(row, ui.id().with(key), Sense::hover()).on_hover_text(text);
        }
        let mut actions = widgets::pane(ui, area, "confirm-switch");
        if busy || !self.optifine.ready() {
            actions.disable();
        }
        if btn(&actions, area, "download", wording("切换版本", "Switch version"), "", Tone::Primary)
            .on_disabled_hover_text(if !self.optifine.ready() {
                wording("请选择可用的 OptiFine 版本或取消勾选。", "Choose an available OptiFine build or uncheck it.")
            } else {
                wording("请等待游戏或其他安装任务结束", "Wait for the game or installation to finish.")
            })
            .clicked()
        {
            return Some(Action::Change {
                mc: self.mc.clone(),
                loader: selected,
            });
        }
        None
    }
}
