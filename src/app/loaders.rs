//! 选择模组加载器。创建面板绑定当前游戏版本，只有点到明确的安装项才创建下载任务。
use super::*;
use crate::game::{LoaderSelection, LoaderVersion, ModLoader};
use crate::locale::tr;
use home::loader_title;

/// 加载器各有独立的请求和失败状态。任何来源出错都不影响纯原版和已查到的其他来源。
struct Channel {
    kind: ModLoader,
    revision: u64,
    request: Option<Task<Vec<LoaderVersion>>>,
    builds: Vec<LoaderVersion>,
    error: Option<String>,
}

impl Channel {
    fn fetch(ctx: &Context, mc: &str, kind: ModLoader) -> Self {
        // 先查共享索引。已知不兼容也是有效结果，不为每个游戏版本再发四次网络请求。
        let revision = game::catalog::revision();
        if let Some(builds) = game::catalog::loader_builds(mc, kind) {
            return Self {
                kind,
                revision,
                request: None,
                builds,
                error: None,
            };
        }
        let game = mc.to_owned();
        let request = Task::start(ctx, "获取加载器版本", move |job| {
            game::loader_versions(&game, kind, job)
        });
        Self {
            kind,
            revision,
            request: Some(request),
            builds: Vec::new(),
            error: None,
        }
    }

    fn poll(&mut self, mc: &str) {
        // 只有目录真正换代才重查。用户已选的精确构建由 Picker 独立保存。
        let revision = game::catalog::revision();
        if revision != self.revision {
            self.revision = revision;
            if let Some(builds) = game::catalog::loader_builds(mc, self.kind) {
                self.builds = builds;
                self.error = None;
                self.request = None;
            }
        }
        if let Some(result) = Task::take(&mut self.request) {
            match result {
                Ok(builds) => self.builds = builds,
                Err(error) => {
                    eprintln!("获取 {} 版本失败，{error:#}", loader_title(self.kind.id()));
                    self.error = Some("无法获取加载器版本，请检查网络。".into());
                }
            }
        }
    }

    /// 只从官方清单获得构建号。搜索文字和游戏版本字段都不能替代加载器版本。
    fn choose(&self, build: &LoaderVersion) -> Action {
        Action::Select(Some(LoaderSelection {
            kind: self.kind,
            version: build.version.clone(),
            optifine: None,
        }))
    }
}

/// 创建页只持有一种编辑流程。主导航离开时仍由原有的 loader_picker 清理所有未完成查询。
pub(super) enum Picker {
    Version(Box<Version>),
    Projects(Box<create::Draft>),
}

impl Picker {
    pub(super) fn new(ctx: &Context, mc: &str) -> Self {
        Self::Version(Box::new(Version::new(ctx, mc)))
    }

    pub(super) fn game(&self) -> Option<&Version> {
        match self {
            Self::Version(picker) => Some(picker),
            Self::Projects(_) => None,
        }
    }

    /// 已有原版实例的目录筛选仍只使用加载器，不会进入新建流程。
    pub(super) fn mod_filter(&mut self, ui: &mut Ui, area: Rect) -> Option<String> {
        let Self::Version(picker) = self else { return None };
        picker.mod_filter(ui, area)
    }
}

pub(super) struct Version {
    mc: String,
    // 草稿和本次游戏版本一起保存，切换构建列表、重试查询时都不会丢失。
    instance_name: String,
    channels: [Channel; 4],
    // 选择与安装分开，点选不同构建时只修改草稿，不提前发起下载。空值明确表示纯原版。
    selected: Option<LoaderSelection>,
    optifine: OptiFinePicker,
    // 展开版本号可以查找其他构建。
    detail: Option<usize>,
    filter: String,
    reset: bool,
}

enum Action {
    Select(Option<LoaderSelection>),
    Install,
    Browse(usize),
    Retry(usize),
    Back,
}

pub(super) fn picture(kind: ModLoader) -> &'static str {
    match kind {
        ModLoader::Fabric => "loader-fabric",
        ModLoader::Quilt => "loader-quilt",
        ModLoader::Forge => "loader-forge",
        ModLoader::NeoForge => "loader-neoforge",
    }
}

impl Version {
    fn new(ctx: &Context, mc: &str) -> Self {
        let kinds = [
            ModLoader::Fabric,
            ModLoader::Quilt,
            ModLoader::Forge,
            ModLoader::NeoForge,
        ];
        Self {
            mc: mc.to_owned(),
            instance_name: String::new(),
            channels: kinds.map(|kind| Channel::fetch(ctx, mc, kind)),
            detail: None,
            selected: None,
            optifine: OptiFinePicker::default(),
            filter: String::new(),
            reset: true,
        }
    }

    /// 重复绘制与后台刷新均保留草稿，仅跨游戏版本时重置加载器与请求。
    pub(super) fn version(&self) -> &str {
        &self.mc
    }

    /// 窄窗返回栏、宽窗封面和名称占位共用同一份标题，搜索只定位候选行。
    pub(super) fn game_title(&self) -> String {
        format!("Minecraft {}", self.version())
    }

    pub(super) fn retarget(&mut self, ctx: &Context, mc: &str) {
        if self.mc != mc {
            let name = std::mem::take(&mut self.instance_name);
            *self = Self::new(ctx, mc);
            self.instance_name = name;
        }
    }
    /// 展开构建列表时接管 Ctrl+F 与 Esc。
    pub(super) fn browsing(&self) -> bool {
        self.detail.is_some()
    }

    /// 封面固定游戏版本，下方工具随可用高度调整。
    pub(super) fn editor(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        removing: bool,
        narrow: bool,
    ) -> Option<GameRequest> {
        let ctx = ui.ctx().clone();
        // 外层编辑区标识固定，切换游戏版本时带上封面；窄窗口的版本切换已由上层接管。
        if !narrow {
            liquid::page(ui, "editor-version", &self.mc);
        }
        for channel in &mut self.channels {
            channel.poll(&self.mc);
        }
        // 与实例库共用圆角封面和照片遮罩。给下半部安装表单保留完整行高，宽窗放大插画。
        let short = area.height() < 468.;
        let pad = create::INSET.x;
        let top = area.top() + create::INSET.y;
        let game = self.game_title();
        let mut bounds = area.shrink2(vec2(pad, 0.));
        if short && narrow {
            // 矮窗的版本号已经显示在返回栏里，缩短编辑区顶部留白。
            bounds.min.y = area.top() + 5.;
        } else {
            let h = if short { 38. } else { (area.height() - 430.).clamp(76., 202.) };
            let banner = rect(bounds.left(), top, bounds.width(), h);
            let (title, size, color) = if short {
                (banner, 22., TEXT)
            } else {
                postcard(ui, "sky", banner, None);
                // 标题固定在左下角暗部，保留右上角飞艇的轮廓。
                let inset = (h * 0.13).clamp(12., 22.);
                (banner.shrink(inset).with_min_y(banner.bottom() - inset - 38.), 33., Color32::WHITE)
            };
            if middle_line(ui, title, &game, size, true, color) {
                ui.interact(title, ui.id().with("mc-version"), Sense::hover())
                    .on_hover_text(&game);
            }
            bounds.min.y = banner.bottom() + if short { 8. } else { 14. };
        }
        bounds.max.y -= create::INSET.y;
        let mut pane = ui.new_child(
            UiBuilder::new()
                .id_salt(("instance-editor", &self.mc))
                .max_rect(bounds)
                .layout(Layout::top_down(Align::Min)),
        );
        pane.shrink_clip_rect(bounds);
        pane.spacing_mut().item_spacing.y = 0.;
        // 进入和退出构建选择只更新封面下方的内容，网络返回的构建版本不触发动画。
        liquid::page(&mut pane, "loader-builds", self.detail);
        let action = if let Some(index) = self.detail {
            // 构建选择暂时使用名称与安装按钮的位置，返回后继续编辑。
            let (_, head) = pane.allocate_space(vec2(bounds.width(), 40.));
            let back = centered(head.left_center() + vec2(17., 0.), 34.);
            let kind = self.channels[index].kind;
            glyph(
                &pane,
                picture(kind),
                centered(head.left_center() + vec2(56., 0.), 24.),
                TEXT,
            );
            line(
                &pane,
                rect(
                    head.left() + 78.,
                    head.top(),
                    head.width() - 78.,
                    head.height(),
                ),
                loader_title(kind.id()),
                18.,
                true,
                TEXT,
                Align::Min,
            );
            let close = btn(&pane, back, "back", "", tr("返回加载器列表"), Tone::Tab).clicked()
                || (accepts_shortcuts(&pane)
                    && pane.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)));
            pane.add_space(6.);
            let selection = self.build_list(&mut pane, index, removing);
            if close { Some(Action::Back) } else { selection }
        } else {
            self.options(&mut pane, bounds, &game, removing, narrow)
        }?;
        ctx.request_repaint();
        match action {
            Action::Back => self.detail = None,
            Action::Browse(index) => {
                self.detail = Some(index);
                self.filter.clear();
                self.reset = true;
            }
            Action::Retry(index) => {
                let kind = self.channels[index].kind;
                self.channels[index] = Channel::fetch(&ctx, &self.mc, kind);
            }
            Action::Select(loader) => {
                if self.selected != loader {
                    self.optifine = OptiFinePicker::default();
                }
                self.selected = loader;
                self.detail = None;
            }
            Action::Install => {
                // 提交与标题一致的已选版本；队列接收成功后再由工作区清空草稿。
                return Some(GameRequest::Install {
                    mc: self.version().to_owned(),
                    name: self.instance_name.trim().to_owned(),
                    loader: self.selected.clone().map(|mut loader| {
                        loader.optifine = self.optifine.file();
                        loader
                    }),
                });
            }
        }
        None
    }

    /// 从底部保留安装按钮的高度，名称和加载器独立滚动，短屏也可操作。
    fn options(
        &mut self,
        ui: &mut Ui,
        bounds: Rect,
        game: &str,
        removing: bool,
        narrow: bool,
    ) -> Option<Action> {
        let short = bounds.height() < 358.;
        let h = if short { 38. } else { 46. };
        let action = rect(bounds.left(), bounds.bottom() - h, bounds.width(), h);
        let available = action.top() - bounds.top() - if short { 8. } else { 14. };
        // Forge 选中时在其下方为可选模组保留一行。
        let forge = self.selected.as_ref().filter(|l| l.kind == ModLoader::Forge);
        let rows = if forge.is_some() { 6. } else { 5. };
        let compact = available < 290.;
        let heading = if compact { 28. } else { 40. };
        let preamble = 36. + heading;
        let row_height = ((available - preamble - 2.) / rows).clamp(36., if narrow { 52. } else { 56. });
        let (valid, pending) = ScrollArea::vertical()
            .id_salt("loader-options")
            .max_height(available)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // 仅在确实需要滚动时给滚动条留白，常规高度使名称、列表和安装按钮同宽。
                let reserve = if available < preamble + row_height * rows {
                    6.
                } else {
                    0.
                };
                ui.set_width((ui.available_width() - reserve).max(1.));
                let w = ui.available_width();
                let valid = dialogs::instance_name_field(ui, &mut self.instance_name, game);
                let (_, caption) = ui.allocate_space(vec2(w, heading));
                line(ui, caption, tr("模组加载器"), 14., true, MUTED, Align::Min);
                // 每行只选择一种安装方式，固定位置的安装按钮统一提交名称与版本。
                let (_, first) = ui.allocate_space(vec2(w, row_height));
                let vanilla = hit(ui, first, "vanilla", tr("不安装模组加载器"));
                let plain = self.selected.is_none();
                let active = vanilla.hovered() || vanilla.has_focus();
                paint_row(ui, first, "world", tr("纯原版"), active, true, plain);
                select_icon(ui, first, plain);
                // 先绘制所有行再处理点击，避免交互当帧面板下方出现空白。
                let mut pending = vanilla.clicked().then_some(Action::Select(None));
                for (index, channel) in self.channels.iter().enumerate() {
                    let (_, row) = ui.allocate_space(vec2(w, row_height));
                    let selected = self
                        .selected
                        .as_ref()
                        .filter(|loader| loader.kind == channel.kind);
                    if let Some(action) = channel.row(
                        ui,
                        row,
                        index,
                        removing && game::installer_needs_java(&self.mc, channel.kind.id()),
                        selected,
                    ) {
                        pending = Some(action);
                    }
                    if channel.kind == ModLoader::Forge && let Some(loader) = forge {
                        let (_, row) = ui.allocate_space(vec2(w, row_height));
                        self.optifine.show(ui, row, &self.mc, &loader.version);
                    }
                }
                (valid, pending)
            })
            .inner;
        // 目录刷新后禁止提交已经消失的构建，等待用户明确选择。
        let allowed = valid
            && self.optifine.ready()
            && self.selected.as_ref().is_none_or(|loader| {
                !(removing && game::installer_needs_java(&self.mc, loader.kind.id()))
                    && self.channels.iter().any(|channel| {
                        channel.kind == loader.kind
                            && channel
                                .builds
                                .iter()
                                .any(|build| build.version == loader.version)
                    })
            });
        let mut controls = ui.new_child(UiBuilder::new().max_rect(action).id_salt("install"));
        if !allowed {
            controls.disable();
        }
        let label = self.selected.as_ref().map_or_else(
            || tr("安装原版").to_owned(),
            |loader| {
                let name = if self.optifine.file().is_some() {
                    "Forge + OptiFine"
                } else {
                    loader_title(loader.kind.id())
                };
                if crate::locale::english() {
                    format!("Install {name}")
                } else {
                    format!("安装 {name}")
                }
            },
        );
        if btn(&controls, action, "download", &label, "", Tone::Primary).clicked()
            && pending.is_none()
            && allowed
        {
            return Some(Action::Install);
        }
        pending
    }

    /// 不复用游戏下载页的搜索框或选中行。筛选仅作用于已获得的版本，输入时不重复联网。
    fn build_list(&mut self, ui: &mut Ui, index: usize, removing: bool) -> Option<Action> {
        let channel = &self.channels[index];
        let w = ui.available_width();
        let (_, field) = ui.allocate_space(vec2(w, 36.));
        let edit = search(ui, field, "loader-query", &mut self.filter, tr("筛选版本"));
        let submit =
            edit.lost_focus() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        ui.add_space(10.);
        let (_, list) = ui.allocate_space(vec2(w, ui.available_height().max(1.)));
        let needle = self.filter.trim().to_ascii_lowercase();
        let items: Vec<_> = channel
            .builds
            .iter()
            .filter(|item| needle.is_empty() || item.version.to_ascii_lowercase().contains(&needle))
            .collect();
        if items.is_empty() {
            line(
                ui,
                list,
                tr("没有匹配的版本"),
                15.,
                false,
                MUTED,
                Align::Center,
            );
            return None;
        }
        let blocked = game::installer_needs_java(&self.mc, channel.kind.id()) && removing;
        let mut nested = ui.new_child(
            UiBuilder::new()
                .max_rect(list)
                .id_salt(("loader-builds", channel.kind)),
        );
        nested.set_clip_rect(list.intersect(ui.clip_rect()));
        let mut scroll = ScrollArea::vertical().auto_shrink([false, false]);
        if edit.changed() || std::mem::take(&mut self.reset) {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let mut selected = None;
        // 一次仅绘制可见行。按回车只选中完整匹配的版本，模糊搜索不会默认取第一项。
        scroll.show_rows(&mut nested, 42., items.len(), |ui, range| {
            for i in range {
                let build = items[i];
                let (_, row) = ui.allocate_space(vec2(ui.available_width() - 9., 42.));
                let label = format!("{} {}", loader_title(channel.kind.id()), build.version);
                let area = row.shrink2(vec2(0., 2.));
                let response = if blocked {
                    ui.interact(area, ui.id().with(&build.version), Sense::hover())
                        .on_hover_text(tr("正在移除 Java，请稍后再试"))
                } else {
                    hit(ui, area, &build.version, &label)
                };
                let active = !blocked && (response.hovered() || response.has_focus());
                // 浏览构建时保留当前版本的蓝色侧标，悬停其他版本仅给出轻微底色反馈。
                let checked = self.selected.as_ref().is_some_and(|l| {
                    l.kind == channel.kind && l.version == build.version
                });
                create::list_row(ui, response.id, area, checked, active, response.has_focus());
                line(
                    ui,
                    rect(
                        area.left() + 14.,
                        area.top(),
                        area.width() - 178.,
                        area.height(),
                    ),
                    &build.version,
                    16.,
                    true,
                    if blocked { MUTED } else if checked { MINT } else { TEXT },
                    Align::Min,
                );
                if build.recommended || build.preview {
                    line(
                        ui,
                        rect(area.right() - 157., area.top(), 106., area.height()),
                        if build.recommended {
                            tr("推荐")
                        } else {
                            tr("预览版")
                        },
                        13.,
                        true,
                        if build.recommended { MINT } else { AMBER },
                        Align::Max,
                    );
                }
                if !blocked {
                    // 进入全部构建时仍可辨认当前已选版本。
                    select_icon(ui, area, checked);
                    if response.clicked() {
                        selected = Some(channel.choose(build));
                    }
                }
            }
        });
        if ui.is_enabled()
            && !blocked
            && submit
            && let Some(exact) = items
                .iter()
                .find(|item| item.version.eq_ignore_ascii_case(&needle))
        {
            return Some(channel.choose(exact));
        }
        selected
    }
}

#[cfg(test)]
#[test]
fn compact_create_title_uses_picked_version() -> Result<()> {
    // 离线构造已选择 1.20.1 的面板，不在布局测试中请求加载器目录。
    let temp = tempfile::tempdir()?;
    let ctx = Context::default();
    configure(&ctx);
    let mut app = Launcher::new(ctx.clone(), Library::open(temp.path().to_owned())?, None);
    app.loader_picker = Some(Picker::Version(Box::new(Version {
        mc: "1.20.1".into(),
        instance_name: "我的实例".into(),
        channels: [
            ModLoader::Fabric,
            ModLoader::Quilt,
            ModLoader::Forge,
            ModLoader::NeoForge,
        ]
        .map(|kind| Channel {
            kind,
            revision: game::catalog::revision(),
            request: None,
            builds: Vec::new(),
            error: None,
        }),
        selected: None,
        optifine: OptiFinePicker::default(),
        detail: None,
        filter: String::new(),
        reset: true,
    })));
    // 精确搜索仅将光标移到 1.20，未点击或按回车前不应切换安装目标。
    app.catalog.editing = true;
    app.catalog.filter = "1.20".into();
    app.catalog.items = vec![
        json!({"id":"1.20.1","type":"release"}),
        json!({"id":"1.20","type":"release"}),
    ];
    let draw = |app: &mut Launcher, width: f32| {
        let screen = rect(0., 0., width, 430.);
        ctx.run(
            RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| app.versions(ui, screen.with_min_x(60.)));
            },
        )
    };
    let _ = draw(&mut app, 1080.);
    assert_eq!(app.catalog.selected, "1.20");
    // 缩至单栏后检查实际绘制的标题，避免仅测试格式化函数而漏掉错误的数据来源。
    let output = draw(&mut app, 704.);
    assert!(output.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Text(text) if text.galley.text() == "Minecraft 1.20.1")
    }));
    Ok(())
}

/// 纹理和字形公用当前 DPI。图标、名称、构建号和下载入口均有自己的固定区域。
fn paint_row(
    ui: &Ui,
    row: Rect,
    image: &str,
    title: &str,
    hover: bool,
    enabled: bool,
    selected: bool,
) {
    // 选择使用与版本、整合包相同的底色，鼠标停留仅表示可点击。
    create::list_row(
        ui,
        ui.id().with(("loader", image, title)),
        row.shrink2(vec2(0., 2.)),
        selected,
        enabled && hover,
        false,
    );
    glyph(
        ui,
        image,
        centered(row.left_center() + vec2(25., 0.), 26.),
        if enabled { Color32::WHITE } else { MUTED },
    );
    line(
        ui,
        rect(row.left() + 47., row.top(), 90., row.height()),
        title,
        16.,
        true,
        if selected {
            MINT
        } else if enabled {
            TEXT
        } else {
            MUTED
        },
        Align::Min,
    );
}

// 单选的空槽与选中勾号使用同一套像素图，整行保持原有点击范围。
fn select_icon(ui: &Ui, row: Rect, selected: bool) {
    let center = row.right_center() - vec2(22., 0.);
    if selected {
        glyph(ui, "check", centered(center, 17.), MINT);
    } else {
        glyph(ui, "choice", centered(center, 15.), MUTED);
    }
}

impl Channel {
    fn row(
        &self,
        ui: &mut Ui,
        row: Rect,
        index: usize,
        blocked: bool,
        selected: Option<&LoaderSelection>,
    ) -> Option<Action> {
        let key = self.kind.id();
        let title = loader_title(key);
        let logo = picture(self.kind);
        let right = centered(row.right_center() - vec2(24., 0.), 21.);
        let message = rect(
            row.left() + 132.,
            row.top(),
            row.width() - 180.,
            row.height(),
        );
        if self.request.is_some() {
            paint_row(ui, row, logo, title, false, true, false);
            // 只在原操作图标位置显示等待进度条，多个源并行请求时共用刷新节奏。
            liquid::progress(
                ui,
                ui.id().with(("loader-request", key)),
                Rect::from_center_size(right.center(), vec2(26., 5.)),
                None,
                MINT,
            );
            return None;
        }
        if let Some(reason) = &self.error {
            // 只重试这一行。长错误放到悬浮提示，其他按钮和正文不会被挤出窗口。
            let response = hit(
                ui,
                row,
                ("retry-loader", key),
                &format!("点击重试\n{reason}"),
            );
            let hover = response.hovered() || response.has_focus();
            paint_row(ui, row, logo, title, hover, true, false);
            line(ui, message, tr("获取失败"), 14., false, ERROR, Align::Max);
            glyph(ui, "refresh", right, if hover { AMBER } else { TEXT });
            return response.clicked().then_some(Action::Retry(index));
        }
        if self.builds.is_empty() || blocked {
            paint_row(ui, row, logo, title, false, false, false);
            let caption = if self.builds.is_empty() {
                tr("暂无兼容版本")
            } else {
                tr("正在移除 Java")
            };
            line(ui, message, caption, 14., false, MUTED, Align::Max);
            return None;
        }
        // 已明确选择的版本优先，避免从二级列表返回后被推荐构建覆盖。
        let recommended = match selected {
            Some(loader) => self
                .builds
                .iter()
                .find(|build| build.version == loader.version),
            None => self.builds.iter().find(|build| build.recommended),
        };
        let Some(build) = recommended else {
            // 只有预览版或官方未标注稳定版时不做静默选择，必须先进入版本列表确认具体构建。
            let response = hit(ui, row, ("browse-loader", key), tr("选择加载器版本"));
            let active = response.hovered() || response.has_focus();
            paint_row(ui, row, logo, title, active, true, false);
            let previews = self.builds.iter().all(|item| item.preview);
            line(
                ui,
                message,
                if previews {
                    tr("仅预览版")
                } else {
                    tr("选择版本")
                },
                14.,
                false,
                if previews { AMBER } else { MUTED },
                Align::Max,
            );
            glyph(ui, "forward", right, MINT);
            return response.clicked().then_some(Action::Browse(index));
        };

        // 名称和右端单选圈选择当前构建。版本选择区独立命中，查看其他构建不会改变草稿。
        // 保留图标、加载器名称和单选圈，中间宽度按面板动态分配。
        let width = (row.width() - 184.).clamp(146., 218.);
        let h = (row.height() - 6.).min(34.);
        let selector = rect(row.right() - width - 49., row.center().y - h * 0.5, width, h);
        let left = Rect::from_min_max(row.min, pos2(selector.left() - 3., row.bottom()));
        let tail = Rect::from_min_max(pos2(selector.right() + 3., row.top()), row.max);
        let badge = if build.recommended {
            tr("推荐")
        } else if build.preview {
            tr("预览")
        } else {
            tr("指定")
        };
        let tip = format!("{title} {} · {badge}", build.version);
        let row_action = hit(ui, left, ("recommended-loader", key), &tip);
        let icon_action = hit(ui, tail, ("install-loader", key), &tip);
        let more = hit(
            ui,
            selector,
            ("loader-builds", key),
            &format!("{badge} {} · {}", build.version, tr("选择加载器版本")),
        );
        let active = row_action.hovered()
            || row_action.has_focus()
            || icon_action.hovered()
            || icon_action.has_focus();
        // 推荐构建与版本下拉各自响应焦点，不改变两者的命中边界。
        let open = more.hovered() || more.has_focus();
        paint_row(ui, row, logo, title, active, true, selected.is_some());
        // 推荐状态和版本号放进同一块选择区域，避免把推荐构建误读为推荐某种加载器。
        // 控件保持原有命中范围，悬停只加强底色，键盘焦点有额外描边。
        let heat = liquid::ease(ui.ctx(), more.id.with("build-hover"), open);
        // 默认收起下拉框底色，只在悬停和聚焦时显示，箭头始终指出可展开的区域。
        let surface = liquid::mix(Color32::TRANSPARENT, PANEL, heat);
        ui.painter().rect(
            selector,
            CORNER_RADIUS,
            surface,
            if more.has_focus() { Stroke::new(1_f32, MINT) } else { Stroke::NONE },
            StrokeKind::Inside,
        );
        // 推荐词在英文界面较宽。只在标签和版本都放得下时并排显示，避免截断构建号。
        let measure = |text: &str, bold: bool| {
            ui.painter()
                .layout_no_wrap(text.to_owned(), face(14., bold), TEXT)
                .size()
                .x
                .ceil()
        };
        let badge_width = measure(badge, true) + 10.;
        let label_width = selector.width() - 42.;
        let offset = if badge_width + measure(&build.version, false) <= label_width {
            line(
                ui,
                rect(
                    selector.left() + 11.,
                    selector.top(),
                    badge_width,
                    selector.height(),
                ),
                badge,
                13.,
                true,
                if build.preview { AMBER } else { MUTED },
                Align::Min,
            );
            badge_width
        } else {
            0.
        };
        line(
            ui,
            rect(
                selector.left() + 11. + offset,
                selector.top(),
                label_width - offset,
                selector.height(),
            ),
            &build.version,
            14.,
            false,
            TEXT,
            Align::Max,
        );
        glyph(
            ui,
            "down",
            centered(selector.right_center() + vec2(-16., heat * 2.), 16.),
            liquid::mix(MUTED, MINT, heat),
        );
        select_icon(ui, row, selected.is_some());
        if more.clicked() {
            Some(Action::Browse(index))
        } else if row_action.clicked() || icon_action.clicked() {
            Some(self.choose(build))
        } else {
            None
        }
    }
}

// 原版实例第一次安装模组时先验证目标游戏版本有哪些可用加载器。
// 此处只决定目录筛选，不在浏览期间改写实例或创建新实例。
impl Version {
    pub(super) fn mod_filter(&mut self, ui: &mut Ui, area: Rect) -> Option<String> {
        // 独立页面和设置面板共享此处。按可用宽高压缩行距，适配放大界面和底栏任务。
        let width = (area.width() - 16.).min(432.);
        let step = ((area.height() - 48.) / self.channels.len() as f32).clamp(38., 51.);
        let x = area.center().x - width * 0.5;
        let y = area.center().y - (44. + self.channels.len() as f32 * step) * 0.5;
        line(
            ui,
            rect(x, y, width, 38.),
            tr("选择模组加载器"),
            20.,
            true,
            TEXT,
            Align::Center,
        );
        for (i, channel) in self.channels.iter_mut().enumerate() {
            channel.poll(&self.mc);
            let row = rect(x, y + 44. + i as f32 * step, width, step - 1.);
            let kind = channel.kind;
            let ready = !channel.builds.is_empty();
            let retry = channel.error.is_some();
            let response = (ready || retry).then(|| {
                hit(
                    ui,
                    row,
                    ("filter", kind.id()),
                    channel.error.as_deref().unwrap_or(tr("浏览兼容模组")),
                )
            });
            let active = response
                .as_ref()
                .is_some_and(|r| r.hovered() || r.has_focus());
            paint_row(
                ui,
                row,
                picture(kind),
                loader_title(kind.id()),
                active,
                ready || retry,
                false,
            );
            let end = centered(row.right_center() - vec2(24., 0.), 20.);
            if channel.request.is_some() {
                // 加载器筛选与安装列表保持相同的等待提示和占位。
                liquid::progress(
                    ui,
                    ui.id().with(("filter-request", kind)),
                    Rect::from_center_size(end.center(), vec2(26., 5.)),
                    None,
                    MINT,
                );
            } else if ready {
                glyph(ui, "forward", end, MINT);
            } else {
                let label = if retry {
                    tr("重试")
                } else {
                    tr("暂无兼容版本")
                };
                line(
                    ui,
                    rect(row.right() - 210., row.top(), 160., row.height()),
                    label,
                    14.,
                    false,
                    if retry { ERROR } else { MUTED },
                    Align::Max,
                );
                if retry {
                    glyph(ui, "refresh", end, TEXT);
                }
            }
            if response.is_some_and(|r| r.clicked()) {
                if retry {
                    *channel = Channel::fetch(ui.ctx(), &self.mc, kind);
                } else {
                    return Some(kind.id().to_owned());
                }
            }
        }
        None
    }
}
