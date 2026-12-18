//! 选择模组加载器。弹窗固定用户点选的游戏版本，只有点到明确的安装项才创建下载任务。
use crate::locale::tr;
use super::*;
use crate::game::{LoaderSelection, LoaderVersion, ModLoader};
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
        }))
    }
}

pub(super) struct Picker {
    mc: String,
    // 草稿和本次游戏版本一起保存，切换构建列表、重试查询时都不会丢失。
    instance_name: String,
    channels: [Channel; 4],
    // 选择与安装分开，点选不同构建时只修改草稿，不提前发起下载。空值明确表示纯原版。
    selected: Option<LoaderSelection>,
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
    Close,
}

fn picture(kind: ModLoader) -> &'static str {
    match kind {
        ModLoader::Fabric => "loader-fabric",
        ModLoader::Quilt => "loader-quilt",
        ModLoader::Forge => "loader-forge",
        ModLoader::NeoForge => "loader-neoforge",
    }
}

impl Picker {
    pub(super) fn new(ctx: &Context, mc: &str) -> Self {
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
            filter: String::new(),
            reset: true,
        }
    }

    /// 一级列表和二级构建选择保持同一窗口尺寸，标题始终显示本次安装的游戏版本。
    fn contents(&mut self, ui: &mut Ui, removing: bool) -> Option<Action> {
        ui.set_width(456.);
        ui.spacing_mut().item_spacing.y = 0.;
        let (_, head) = ui.allocate_space(vec2(ui.available_width(), 38.));
        let (x, y, w) = (head.left(), head.top(), head.width());
        let (title, offset) = if let Some(index) = self.detail {
            if btn(
                ui,
                rect(x, y, 36., 36.),
                "back",
                "",
                tr("返回加载器列表"),
                Tone::Tab,
            )
            .clicked()
            {
                return Some(Action::Back);
            }
            let kind = self.channels[index].kind;
            glyph(
                ui,
                picture(kind),
                rect(x + 45., y + 6., 26., 26.),
                Color32::WHITE,
            );
            (loader_title(kind.id()), 80.)
        } else {
            (tr("创建实例"), 4.)
        };
        line(
            ui,
            rect(x + offset, y, 203. - offset, 38.),
            title,
            19.,
            true,
            TEXT,
            Align::Min,
        );
        let game = format!("Minecraft {}", self.mc);
        let area = rect(x + 208., y, w - 256., 38.);
        if line(ui, area, &game, 14., false, MUTED, Align::Max) >= area.width() - 10. {
            ui.interact(area, ui.id().with("mc-version"), Sense::hover())
                .on_hover_text(&game);
        }
        if btn(
            ui,
            rect(head.right() - 34., y + 2., 34., 34.),
            "close",
            "",
            tr("取消安装"),
            Tone::Tab,
        )
        .clicked()
        {
            return Some(Action::Close);
        }
        ui.add_space(8.);
        // 一级和二级列表共用同一个输入框。名称无效时仍可编辑和退出，禁止点击或回车触发安装。
        let valid = dialogs::instance_name_field(ui, &mut self.instance_name, &game);
        ui.add_space(10.);
        if let Some(index) = self.detail {
            return self.build_list(ui, index, removing);
        }

        // 每行只选择一种安装方式，固定位置的安装按钮统一提交名称与版本。
        let (_, first) = ui.allocate_space(vec2(w, 48.));
        let vanilla = hit(ui, first, "vanilla", tr("不安装模组加载器"));
        let plain = self.selected.is_none();
        let active = vanilla.hovered() || vanilla.has_focus() || plain;
        paint_row(ui, first, "world", tr("纯原版"), active, true);
        select_icon(ui, first, plain);
        // 先绘制所有行再处理点击，防止选择瞬间弹窗只剩已经绘制的几行。
        let mut pending = vanilla.clicked().then_some(Action::Select(None));
        for (index, channel) in self.channels.iter().enumerate() {
            let (_, row) = ui.allocate_space(vec2(w, 48.));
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
        }
        // 名称无效时允许继续挑选，只有提交按钮不可用。Java 移除期间依旧禁止安装依赖它的构建。
        ui.add_space(10.);
        let (_, footer) = ui.allocate_space(vec2(w, 48.));
        ui.painter().hline(
            footer.x_range(),
            footer.top(),
            Stroke::new(1.0_f32, DIVIDER),
        );
        let allowed = valid
            && !(removing
                && self
                    .selected
                    .as_ref()
                    .is_some_and(|l| game::installer_needs_java(&self.mc, l.kind.id())));
        let action = rect(footer.right() - 146., footer.top() + 10., 146., 38.);
        let mut controls = ui.new_child(UiBuilder::new().max_rect(action).id_salt("install"));
        if !allowed {
            controls.disable();
        }
        let label = self.selected.as_ref().map_or_else(
            || tr("安装原版").to_owned(),
            |l| format!("安装 {}", loader_title(l.kind.id())),
        );
        // 同一帧内若刚好进行了键盘选择，优先应用选择，避免提交前一个版本。
        if btn(&controls, action, "download", &label, "", Tone::Primary).clicked()
            && pending.is_none()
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
        let edit = search(
            ui,
            field,
            "loader-query",
            &mut self.filter,
            &format!("筛选 {} 个加载器版本", channel.builds.len()),
        );
        let submit =
            edit.lost_focus() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        ui.add_space(10.);
        let (_, list) = ui.allocate_space(vec2(w, 252.));
        let needle = self.filter.trim().to_ascii_lowercase();
        let items: Vec<_> = channel
            .builds
            .iter()
            .filter(|item| needle.is_empty() || item.version.to_ascii_lowercase().contains(&needle))
            .collect();
        if items.is_empty() {
            line(ui, list, tr("没有匹配的版本"), 15., false, MUTED, Align::Center);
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
                let label = format!("选择 {} {}", loader_title(channel.kind.id()), build.version);
                let area = row.shrink2(vec2(0., 2.));
                let response = if blocked {
                    ui.interact(area, ui.id().with(&build.version), Sense::hover())
                        .on_hover_text(tr("正在移除 Java，请稍后再试"))
                } else {
                    hit(ui, area, &build.version, &label)
                };
                let active = !blocked && (response.hovered() || response.has_focus());
                row_highlight(ui, area, active, SELECTED);
                line(
                    ui,
                    rect(
                        area.left() + 14.,
                        area.top(),
                        area.width() - 150.,
                        area.height(),
                    ),
                    &build.version,
                    16.,
                    true,
                    if blocked { MUTED } else { TEXT },
                    Align::Min,
                );
                if build.recommended || build.preview {
                    line(
                        ui,
                        rect(area.right() - 121., area.top(), 65., area.height()),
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
                    let checked = self
                        .selected
                        .as_ref()
                        .is_some_and(|l| l.kind == channel.kind && l.version == build.version);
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

/// 纹理和字形公用当前 DPI。图标、名称、构建号和下载入口均有自己的固定区域。
fn paint_row(ui: &Ui, row: Rect, image: &str, title: &str, active: bool, enabled: bool) {
    let panel = row.shrink2(vec2(0., 2.));
    // 可交互时直接显示高亮，禁用行保留分隔线。
    if enabled && active {
        ui.painter().rect(
            panel,
            10,
            SELECTED,
            Stroke::new(1.0_f32, OUTLINE),
            StrokeKind::Inside,
        );
    } else {
        ui.painter().hline(
            row.left() + 55. ..=row.right() - 12.,
            row.bottom() - 1.,
            Stroke::new(1.0_f32, DIVIDER),
        );
    }
    glyph(
        ui,
        image,
        centered(row.left_center() + vec2(25., 0.), 26.),
        if enabled { Color32::WHITE } else { MUTED },
    );
    line(
        ui,
        rect(row.left() + 55., row.top(), 126., row.height()),
        title,
        16.,
        true,
        if enabled { TEXT } else { MUTED },
        Align::Min,
    );
}

// 静态单选圈，点击整行与点击末端标记行为一致。
fn select_icon(ui: &Ui, row: Rect, selected: bool) {
    let center = row.right_center() - vec2(22., 0.);
    if selected {
        ui.painter().circle_filled(center, 8., MINT);
        glyph(ui, "check", centered(center, 13.), BG);
    } else {
        ui.painter()
            .circle_stroke(center, 7., Stroke::new(1.3_f32, MUTED));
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
        let message = rect(row.right() - 232., row.top(), 182., row.height());
        if self.request.is_some() {
            paint_row(ui, row, logo, title, false, true);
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
            paint_row(ui, row, logo, title, hover, true);
            line(ui, message, tr("获取失败"), 14., false, ERROR, Align::Max);
            glyph(ui, "refresh", right, if hover { AMBER } else { TEXT });
            return response.clicked().then_some(Action::Retry(index));
        }
        if self.builds.is_empty() || blocked {
            paint_row(ui, row, logo, title, false, false);
            let caption = if self.builds.is_empty() {
                tr("暂无兼容版本")
            } else {
                tr("正在移除 Java")
            };
            line(ui, message, caption, 14., false, MUTED, Align::Max);
            return None;
        }
        // 已明确选择的版本优先，避免从二级列表返回后被推荐构建覆盖。
        let recommended = selected
            .and_then(|l| self.builds.iter().find(|build| build.version == l.version))
            .or_else(|| self.builds.iter().find(|build| build.recommended));
        let Some(build) = recommended else {
            // 只有预览版或官方未标注稳定版时不做静默选择，必须先进入版本列表确认具体构建。
            let response = hit(ui, row, ("browse-loader", key), tr("选择加载器版本"));
            let active = response.hovered() || response.has_focus();
            paint_row(ui, row, logo, title, active, true);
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
        let selector = rect(row.right() - 245., row.center().y - 17., 196., 34.);
        let left = Rect::from_min_max(row.min, pos2(selector.left() - 3., row.bottom()));
        let tail = Rect::from_min_max(pos2(selector.right() + 3., row.top()), row.max);
        let tip = format!("选择 {title} {}", build.version);
        let row_action = hit(ui, left, ("recommended-loader", key), &tip);
        let icon_action = hit(ui, tail, ("install-loader", key), &tip);
        let more = hit(
            ui,
            selector,
            ("loader-builds", key),
            &format!("{} · 查看全部版本", build.version),
        );
        let active = row_action.hovered()
            || row_action.has_focus()
            || icon_action.hovered()
            || icon_action.has_focus();
        // 推荐构建与版本下拉各自响应焦点，不改变两者的命中边界。
        let open = more.hovered() || more.has_focus();
        paint_row(ui, row, logo, title, active || selected.is_some(), true);
        ui.painter().rect(
            selector,
            8,
            if open { HOVER } else { BG },
            Stroke::new(1.0_f32, if open { MINT } else { OUTLINE }),
            StrokeKind::Inside,
        );
        line(
            ui,
            rect(
                selector.left() + 11.,
                selector.top(),
                36.,
                selector.height(),
            ),
            if build.recommended {
                tr("推荐")
            } else if build.preview {
                tr("预览")
            } else {
                tr("指定")
            },
            13.,
            true,
            if build.preview { AMBER } else { MINT },
            Align::Min,
        );
        line(
            ui,
            rect(
                selector.left() + 50.,
                selector.top(),
                selector.width() - 81.,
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
            centered(selector.right_center() + vec2(-16., 0.), 16.),
            if open { MINT } else { MUTED },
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

impl Launcher {
    pub(super) fn choose_loader(&mut self, ctx: &Context) {
        let Some(picker) = &mut self.loader_picker else {
            return;
        };
        for channel in &mut picker.channels {
            channel.poll(&picker.mc);
        }
        let dialog = dialogs::modal("choose-mod-loader")
            .show(ctx, |ui| picker.contents(ui, self.settings.removing()));
        // Esc 从构建页退回选择框，再按一次才关闭。点击外部或关闭图标直接取消，不启动任务。
        let action = if dialog.should_close() {
            if picker.detail.is_some() && !dialog.backdrop_response.clicked() {
                Action::Back
            } else {
                Action::Close
            }
        } else if let Some(action) = dialog.inner {
            action
        } else {
            return;
        };
        match action {
            Action::Back => picker.detail = None,
            Action::Browse(index) => {
                picker.detail = Some(index);
                picker.filter.clear();
                picker.reset = true;
            }
            Action::Retry(index) => {
                let kind = picker.channels[index].kind;
                picker.channels[index] = Channel::fetch(ctx, &picker.mc, kind);
            }
            Action::Close => self.loader_picker = None,
            Action::Select(loader) => {
                picker.selected = loader;
                picker.detail = None;
            }
            Action::Install => {
                let loader = picker.selected.take();
                let mc = picker.mc.clone();
                // 点击具体安装项时锁定名称，后续后台下载只读取本次选择。
                let name = picker.instance_name.trim().to_owned();
                self.loader_picker = None;
                self.download(GameRequest::Install { mc, name, loader });
            }
        }
        ctx.request_repaint();
    }
}

// 原版实例第一次安装模组时先验证目标游戏版本有哪些可用加载器。
// 此处只决定目录筛选，不在浏览期间改写实例或创建新实例。
impl Picker {
    pub(super) fn mod_filter(&mut self, ui: &mut Ui, area: Rect) -> Option<String> {
        let x = area.center().x - 216.;
        let y = area.center().y - 126.;
        line(
            ui,
            rect(x, y, 432., 38.),
            tr("选择模组加载器"),
            20.,
            true,
            TEXT,
            Align::Center,
        );
        for (i, channel) in self.channels.iter_mut().enumerate() {
            channel.poll(&self.mc);
            let row = rect(x, y + 44. + i as f32 * 51., 432., 50.);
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
