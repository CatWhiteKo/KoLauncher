//! 选择模组加载器。弹窗固定用户点选的游戏版本，只有点到明确的安装项才创建下载任务。
use super::*;
use crate::game::{LoaderSelection, LoaderVersion, ModLoader};
use home::loader_title;

/// 加载器各有独立的请求和失败状态。任何来源出错都不影响纯原版和已查到的其他来源。
struct Channel {
    kind: ModLoader,
    request: Option<Task<Vec<LoaderVersion>>>,
    builds: Vec<LoaderVersion>,
    error: Option<String>,
}

impl Channel {
    fn fetch(ctx: &Context, mc: &str, kind: ModLoader) -> Self {
        let game = mc.to_owned();
        let request = Task::start(ctx, "获取加载器版本", move |job| {
            game::loader_versions(&game, kind, job)
        });
        Self {
            kind,
            request: Some(request),
            builds: Vec::new(),
            error: None,
        }
    }

    fn poll(&mut self) {
        if let Some(result) = Task::take(&mut self.request) {
            match result {
                Ok(builds) => self.builds = builds,
                Err(error) => {
                    eprintln!("获取 {} 版本失败，{error:#}", loader_title(self.kind.id()));
                    self.error = Some(format!("{error:#}"));
                }
            }
        }
    }

    /// 只从官方清单获得构建号。搜索文字和游戏版本字段都不能替代加载器版本。
    fn install(&self, build: &LoaderVersion) -> Action {
        Action::Install(Some(LoaderSelection {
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
    // 未进入构建列表时点击一行直接安装推荐版。展开版本号可以查找其他构建。
    detail: Option<usize>,
    filter: String,
    reset: bool,
}

enum Action {
    Install(Option<LoaderSelection>),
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
            filter: String::new(),
            reset: true,
        }
    }

    /// 一级列表和二级构建选择保持同一窗口尺寸，标题始终显示本次安装的游戏版本。
    fn contents(&mut self, ui: &mut Ui, removing: bool) -> Option<Action> {
        ui.set_width(442.);
        ui.spacing_mut().item_spacing.y = 0.;
        let (_, head) = ui.allocate_space(vec2(ui.available_width(), 38.));
        let (x, y, w) = (head.left(), head.top(), head.width());
        let (title, offset) = if let Some(index) = self.detail {
            if btn(
                ui,
                rect(x, y, 36., 36.),
                "back",
                "",
                "返回加载器列表",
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
            ("选择模组加载器", 4.)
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
            "取消安装",
            Tone::Tab,
        )
        .clicked()
        {
            return Some(Action::Close);
        }
        ui.add_space(12.);
        // 一级和二级列表共用同一个输入框。名称无效时仍可编辑和退出，禁止点击或回车触发安装。
        let valid = dialogs::instance_name_field(ui, &mut self.instance_name, &game);
        ui.add_space(10.);
        if !valid {
            ui.disable();
        }
        if let Some(index) = self.detail {
            return self.build_list(ui, index, removing);
        }

        // 纯原版不依赖任何额外网络请求，首帧就可点击。全部行有固定位置，避免迟到的版本挤动选项。
        let (_, first) = ui.allocate_space(vec2(w, 60.));
        let vanilla = hit(ui, first, "vanilla", "仅安装原版游戏");
        let active = vanilla.hovered() || vanilla.has_focus();
        paint_row(ui, first, "world", "纯原版", active, true);
        download_icon(ui, first, active);
        if vanilla.clicked() {
            return Some(Action::Install(None));
        }
        for (index, channel) in self.channels.iter().enumerate() {
            let (_, row) = ui.allocate_space(vec2(w, 60.));
            if let Some(action) = channel.row(ui, row, index, removing) {
                return Some(action);
            }
        }
        None
    }

    /// 不复用游戏下载页的搜索框或选中行。筛选仅作用于已获得的版本，输入时不重复联网。
    fn build_list(&mut self, ui: &mut Ui, index: usize, removing: bool) -> Option<Action> {
        let channel = &self.channels[index];
        let w = ui.available_width();
        let (_, field) = ui.allocate_space(vec2(w, 40.));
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
        let (_, list) = ui.allocate_space(vec2(w, 250.));
        let needle = self.filter.trim().to_ascii_lowercase();
        let items: Vec<_> = channel
            .builds
            .iter()
            .filter(|item| needle.is_empty() || item.version.to_ascii_lowercase().contains(&needle))
            .collect();
        if items.is_empty() {
            line(ui, list, "没有匹配的版本", 15., false, MUTED, Align::Center);
            return None;
        }
        let blocked = channel.kind.needs_java() && removing;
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
        // 一次仅绘制可见行。按回车只安装用户已经完整输入的版本，模糊搜索不会默认取第一项。
        scroll.show_rows(&mut nested, 50., items.len(), |ui, range| {
            for i in range {
                let build = items[i];
                let (_, row) = ui.allocate_space(vec2(ui.available_width() - 9., 50.));
                let label = format!("安装 {} {}", loader_title(channel.kind.id()), build.version);
                let area = row.shrink2(vec2(0., 2.));
                let response = if blocked {
                    ui.interact(area, ui.id().with(&build.version), Sense::hover())
                        .on_hover_text("正在移除 Java，请稍后再试")
                } else {
                    hit(ui, area, &build.version, &label)
                };
                let active = !blocked && (response.hovered() || response.has_focus());
                if active {
                    ui.painter().rect_filled(area, 9, SELECTED);
                }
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
                            "推荐"
                        } else {
                            "预览版"
                        },
                        13.,
                        true,
                        if build.recommended { MINT } else { AMBER },
                        Align::Max,
                    );
                }
                if !blocked {
                    download_icon(ui, area, active);
                    if response.clicked() {
                        selected = Some(channel.install(build));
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
            return Some(channel.install(exact));
        }
        selected
    }
}

/// 纹理和字形公用当前 DPI。图标、名称、构建号和下载入口均有自己的固定区域。
fn paint_row(ui: &Ui, row: Rect, image: &str, title: &str, active: bool, enabled: bool) {
    let panel = row.shrink2(vec2(0., 2.));
    if active {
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
            Stroke::new(1.0_f32, OUTLINE),
        );
    }
    glyph(
        ui,
        image,
        centered(row.left_center() + vec2(26., 0.), 32.),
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

fn download_icon(ui: &Ui, row: Rect, active: bool) {
    glyph(
        ui,
        "download",
        centered(row.right_center() - vec2(24., 0.), 21.),
        if active { AMBER } else { MINT },
    );
}

impl Channel {
    fn row(&self, ui: &mut Ui, row: Rect, index: usize, removing: bool) -> Option<Action> {
        let key = self.kind.id();
        let title = loader_title(key);
        let logo = picture(self.kind);
        let right = centered(row.right_center() - vec2(24., 0.), 21.);
        let message = rect(row.right() - 232., row.top(), 182., row.height());
        if self.request.is_some() {
            paint_row(ui, row, logo, title, false, true);
            ui.put(right, Spinner::new().size(17.).color(MINT));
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
            line(ui, message, "获取失败", 14., false, ERROR, Align::Max);
            glyph(ui, "refresh", right, if hover { AMBER } else { TEXT });
            return response.clicked().then_some(Action::Retry(index));
        }
        let blocked = removing && self.kind.needs_java();
        if self.builds.is_empty() || blocked {
            paint_row(ui, row, logo, title, false, false);
            let caption = if self.builds.is_empty() {
                "暂无兼容版本"
            } else {
                "正在移除 Java"
            };
            line(ui, message, caption, 14., false, MUTED, Align::Max);
            return None;
        }
        let recommended = self.builds.iter().find(|build| build.recommended);
        let Some(build) = recommended else {
            // 只有预览版或官方未标注稳定版时不做静默选择，必须先进入版本列表确认具体构建。
            let response = hit(ui, row, ("browse-loader", key), "选择加载器版本");
            let active = response.hovered() || response.has_focus();
            paint_row(ui, row, logo, title, active, true);
            let previews = self.builds.iter().all(|item| item.preview);
            line(
                ui,
                message,
                if previews {
                    "仅预览版"
                } else {
                    "选择版本"
                },
                14.,
                false,
                if previews { AMBER } else { MUTED },
                Align::Max,
            );
            glyph(ui, "forward", right, MINT);
            return response.clicked().then_some(Action::Browse(index));
        };

        // 名称和右端图标安装推荐构建。版本选择区独立命中，查看其他构建不会同时触发下载。
        let selector = rect(row.right() - 245., row.center().y - 17., 196., 34.);
        let left = Rect::from_min_max(row.min, pos2(selector.left() - 3., row.bottom()));
        let tail = Rect::from_min_max(pos2(selector.right() + 3., row.top()), row.max);
        let tip = format!("安装 {title} {}", build.version);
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
        let open = more.hovered() || more.has_focus();
        paint_row(ui, row, logo, title, active, true);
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
            "推荐",
            13.,
            true,
            MINT,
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
            centered(selector.right_center() - vec2(16., 0.), 16.),
            if open { MINT } else { MUTED },
        );
        download_icon(ui, row, active);
        if more.clicked() {
            Some(Action::Browse(index))
        } else if row_action.clicked() || icon_action.clicked() {
            Some(self.install(build))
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
            channel.poll();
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
            Action::Install(loader) => {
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
        let y = area.center().y - 145.;
        line(
            ui,
            rect(x, y, 432., 38.),
            "选择模组加载器",
            20.,
            true,
            TEXT,
            Align::Center,
        );
        for (i, channel) in self.channels.iter_mut().enumerate() {
            channel.poll();
            let row = rect(x, y + 50. + i as f32 * 59., 432., 58.);
            let kind = channel.kind;
            let ready = !channel.builds.is_empty();
            let retry = channel.error.is_some();
            let response = (ready || retry).then(|| {
                hit(
                    ui,
                    row,
                    ("filter", kind.id()),
                    channel.error.as_deref().unwrap_or("浏览兼容模组"),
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
                ui.put(end, Spinner::new().size(17.).color(MINT));
            } else if ready {
                glyph(ui, "forward", end, MINT);
            } else {
                let label = if retry {
                    "重试"
                } else {
                    "暂无兼容版本"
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
