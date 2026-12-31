//! 添加实例工作区。筛选、键盘定位和实际安装目标各自独立，只有明确点击安装才提交任务。
use super::*;
use crate::locale::tr;
use crate::packs::migration::{Choice, Finder, wording};
use std::rc::Rc;

mod finder;
mod projects;
pub(super) use projects::Draft;

/// 创建向导与替代项目检索共用裁剪和零行距，固定头尾之外的列表才接收滚动事件。
fn pane(ui: &mut Ui, area: Rect, salt: impl std::hash::Hash) -> Ui {
    let mut child = ui.new_child(UiBuilder::new().id_salt(salt).max_rect(area)
        .layout(Layout::top_down(Align::Min)));
    child.shrink_clip_rect(area);
    child.spacing_mut().item_spacing.y = 0.;
    child
}

/// 主导航与来源栏下方的可用区域。宽屏只限制目录行长，详情页保留双栏阅读空间。
pub(super) fn workspace(area: Rect, detail: bool) -> Rect {
    let pad = if area.width() < 760. || area.height() < 610. {
        12.
    } else {
        20.
    };
    let body = Rect::from_min_max(
        area.min + vec2(pad, 100. + pad),
        area.max - Vec2::splat(pad),
    );
    let limit = if detail { 1440. } else { 1160. };
    body.shrink2(vec2(((body.width() - limit) * 0.5).max(0.), 0.))
}

/// 来源页与版本页共享标题基线和工作区留白。左栏保持画布本色，编辑区单独抬高一层。
pub(super) const INSET: Vec2 = vec2(16., 12.);
const SEARCH_Y: f32 = 46.;
const FILTER_Y: f32 = SEARCH_Y + 44.;
const LIST_Y: f32 = FILTER_Y + 46.;

fn heading(ui: &Ui, area: Rect, title: &str) {
    line(
        ui,
        rect(area.left(), area.top(), area.width() - 160., 38.),
        title,
        24.,
        true,
        TEXT,
        Align::Min,
    );
}

/// 勾选与键盘定位分开绘制。只有已确认的选择使用强调色，悬停不会改变当前选择。
pub(super) fn list_row(ui: &Ui, id: Id, row: Rect, selected: bool, hover: bool, focused: bool) {
    // 两层共用同一行的身份，但分别计时，鼠标离开后仍保留键盘选中态。
    row_highlight(ui, id, row, hover || focused, HOVER);
    if scene::active() {
        // 版本列表与首页共用选中语义；按行单独插值，快速按方向键不会给相邻项目重复上色。
        let amount = liquid::ease(ui.ctx(), id.with("chosen"), selected);
        scene::selected(ui, row, amount);
    } else {
        row_highlight(ui, id.with("chosen"), row, selected, SELECTED);
    }
    // 只有键盘焦点再加一圈清晰的外框。
    if focused {
        ui.painter()
            .rect_stroke(row, CORNER_RADIUS, Stroke::new(1_f32, MINT), StrokeKind::Inside);
    }
}

// 与 Mojang 的四种真实版本类型逐一对应，经典版与最早的开发版都归在 old_alpha。
const CHANNELS: [(&str, &str); 4] = [
    ("release", "正式版"),
    ("snapshot", "快照版"),
    ("old_beta", "Beta"),
    ("old_alpha", "Alpha"),
];

/// 版本列表只在界面线程使用。缓存一份当前分组的结果，切换动画每帧只复制引用。
pub(super) struct VersionRows {
    channel: usize,
    filter: String,
    rows: Rc<[Row]>,
}

struct Row {
    id: String,
    detail: String,
    latest: bool,
}

impl Launcher {
    fn version_rows(&mut self) -> Rc<[Row]> {
        let channel = self.catalog.channel;
        if let Some(cache) = &self.catalog.cached
            && cache.channel == channel
            && cache.filter == self.catalog.filter
        {
            return Rc::clone(&cache.rows);
        }
        let kind = CHANNELS[channel].0;
        let filter = self.catalog.filter.trim().to_lowercase();
        let rows: Rc<[Row]> = self
            .catalog
            .items
            .iter()
            .filter(|v| v["type"] == kind)
            .enumerate()
            .filter_map(|(i, v)| {
                let id = v["id"].as_str()?;
                if !id.to_lowercase().contains(&filter) {
                    return None;
                }
                let date = v["releaseTime"]
                    .as_str()
                    .and_then(|s| s.get(..10))
                    .unwrap_or("")
                    .replace('-', ".");
                Some(Row {
                    id: id.into(),
                    detail: date,
                    latest: i == 0 && self.catalog.channel < 2,
                })
            })
            .collect();
        self.catalog.cached = Some(VersionRows {
            channel,
            filter: self.catalog.filter.clone(),
            rows: Rc::clone(&rows),
        });
        rows
    }

    /// 同一份下载源偏好用于版本目录和实际安装，刷新时保留已经显示的行和创建草稿。
    fn catalog_tools(&mut self, ui: &mut Ui, area: Rect) {
        let sources = self.lib.download_sources();
        let refresh = centered(area.right_center() - vec2(17., 0.), 34.);
        let mirror = rect(refresh.left() - 122., refresh.top(), 118., 34.);
        let source = btn(
            ui,
            mirror,
            "server",
            sources.summary(),
            tr("下载源"),
            Tone::Tab,
        );
        Popup::menu(&source).show(|ui| {
            for (flag, label) in [
                (true, tr("BMCLAPI 优先，失败回退官方")),
                (false, tr("仅使用官方源")),
            ] {
                let choice = game::DownloadSources::Uniform(flag);
                if ui.selectable_label(choice == sources, label).clicked() {
                    ui.close();
                    if choice != sources {
                        let result = self.lib.set_download_sources(choice);
                        if self.report(result).is_some() {
                            self.leave_transfer();
                            self.fetch();
                        }
                    }
                }
            }
        });
        // 网络请求期间使用原图标的位置显示进度，避免在缓存列表上重复提交刷新。
        if self.catalog.request.is_some() {
            liquid::progress(
                ui,
                ui.id().with("version-refresh"),
                Rect::from_center_size(refresh.center(), vec2(24., 4.)),
                None,
                MINT,
            );
        } else if btn(ui, refresh, "refresh", "", tr("刷新版本"), Tone::Tab).clicked() {
            self.fetch();
        }
    }

    /// 标题、搜索框和四个分组始终可见，列表滚动不会把筛选项带出窗口。
    fn version_filters(&mut self, ui: &mut Ui, area: Rect) -> Option<Response> {
        heading(ui, area, tr("游戏版本"));
        self.catalog_tools(ui, rect(area.left(), area.top(), area.width(), 38.));
        // 独立入口不要求已有实例或已选游戏版本；窄窗同样从版本列表直接进入。
        let tools = rect(area.left(), area.top() + SEARCH_Y, area.width(), 36.);
        let mods = tools.with_min_x(tools.right() - if crate::locale::english() { 116. } else { 108. });
        if btn(ui, mods, "mods", wording("先选模组", "Mods first"),
            wording("按想玩的模组匹配游戏版本与加载器", "Find Minecraft and loader versions for your mods"),
            Tone::Plain).clicked()
        {
            self.open_projects();
            // 当前版本列表还没画完，直接重排到向导，不把半张空面板当成切页起点。
            ui.ctx().request_discard("切换到先选模组向导");
            return None;
        }
        // 编辑加载器构建时 Ctrl+F 优先交给右边的构建筛选，两个输入框仍可直接点选。
        let shortcut = !self
            .loader_picker
            .as_ref()
            .and_then(loaders::Picker::game)
            .is_some_and(loaders::Version::browsing)
            || !self.catalog.editing;
        let edit = search_field(
            ui,
            tools.with_max_x(mods.left() - 8.),
            "version-search",
            &mut self.catalog.filter,
            tr("搜索游戏版本"),
            shortcut,
        );
        if edit.changed() {
            self.catalog.selected.clear();
            self.catalog.reset_scroll = true;
        }
        let tabs = rect(area.left(), area.top() + FILTER_Y, area.width(), 36.);
        // 版本类型是列表筛选条件。仅当前项有滑动底色，和窗口顶部的主导航区分开。
        if scene::active() {
            scene::track(ui, tabs, BG);
        }
        let span = (tabs.width() - 6.) / 4.;
        let tab = |i: usize| {
            rect(
                tabs.left() + 3. + span * i as f32,
                tabs.top() + 3.,
                span,
                30.,
            )
        };
        liquid::selection(
            ui,
            ui.id().with("channels"),
            tab(self.catalog.channel),
            SELECTED,
        );
        for (index, (_, name)) in CHANNELS.into_iter().enumerate() {
            let selected = index == self.catalog.channel;
            let response = btn(
                ui,
                tab(index),
                "",
                tr(name),
                "",
                if selected { Tone::Selected } else { Tone::Tab },
            );
            if response.clicked() && !selected {
                self.leave_transfer();
                self.catalog.channel = index;
                self.catalog.selected.clear();
                self.catalog.reset_scroll = true;
                ui.ctx().request_repaint();
            }
        }
        Some(edit)
    }

    /// 新建实例始终以右边明确展示的游戏版本为准。切换只替换加载器查询，不提交安装。
    fn target_version(&mut self, id: &str) {
        if let Some(loaders::Picker::Version(picker)) = &mut self.loader_picker {
            picker.retarget(&self.ctx, id);
        } else {
            self.loader_picker = Some(loaders::Picker::new(&self.ctx, id));
        }
        self.catalog.editing = true;
        self.ctx.request_repaint();
    }

    /// 版本清单沿用虚拟滚动。键盘在搜索框确认只进入配置，不会直接安装。
    fn version_list(&mut self, ui: &mut Ui, panel: Rect, narrow: bool) -> bool {
        let area = panel.shrink2(INSET);
        let Some(edit) = self.version_filters(ui, area) else { return false };
        let rows = self.version_rows();
        let bounds = Rect::from_min_max(area.min + vec2(0., LIST_Y), area.max + vec2(6., 0.));
        if rows.is_empty() {
            // 无匹配时收起安装入口，继续持有原草稿，清除筛选后可恢复。
            let waiting = self.catalog.items.is_empty() && self.catalog.request.is_some();
            let text = if waiting {
                tr("正在获取版本列表…")
            } else if !self.catalog.error.is_empty() {
                &self.catalog.error
            } else if self.catalog.filter.is_empty() {
                tr("暂无可用版本")
            } else {
                tr("没有匹配的版本")
            };
            line(
                ui,
                bounds.shrink(10.),
                text,
                15.,
                false,
                if self.catalog.error.is_empty() {
                    MUTED
                } else {
                    ERROR
                },
                Align::Center,
            );
            self.catalog.editing = false;
            return false;
        }
        // 输入期间先定位匹配项。保留仍可见的已选版本，按回车或单击才丢弃原加载器选择。
        let previous = self
            .loader_picker
            .as_ref()
            .and_then(loaders::Picker::game)
            .and_then(|picker| rows.iter().position(|row| row.id == picker.version()));
        let mut index = rows
            .iter()
            .position(|row| row.id == self.catalog.selected)
            .or_else(|| {
                rows.iter()
                    .position(|row| row.id.eq_ignore_ascii_case(self.catalog.filter.trim()))
            })
            .or(previous)
            .unwrap_or(0);
        let mut activate =
            edit.lost_focus() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        let mut moved = false;
        // 已获得键盘焦点的按钮由 egui 自己处理回车，避免触发两项操作。
        if self.library_keys(ui) && ui.memory(|m| m.focused().is_none()) {
            let step = ui.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::ArrowDown) as isize
                    - i.consume_key(Modifiers::NONE, Key::ArrowUp) as isize
            });
            if step != 0 {
                index = index.saturating_add_signed(step).min(rows.len() - 1);
                self.catalog.reset_scroll = true;
                moved = true;
            }
            activate |= ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        }
        let mut pane = ui.new_child(UiBuilder::new().max_rect(bounds).id_salt("version-list"));
        pane.shrink_clip_rect(bounds);
        // 只过渡版本行，保留上方搜索框焦点和选项卡滑块原有的连续动画。
        liquid::page(&mut pane, "version-channel", self.catalog.channel);
        pane.spacing_mut().item_spacing.y = 0.;
        // 首屏按整行均分，虚拟列表和键盘定位共用步长，避免底部只露出半行文字。
        let target = if panel.height() < 480. { 44. } else { 50. };
        let step = (bounds.height() / (bounds.height() / target).round().max(1.))
            .floor()
            .max(38.);
        let mut scroll = ScrollArea::vertical().auto_shrink([false, false]);
        if std::mem::take(&mut self.catalog.reset_scroll) {
            scroll = scroll.vertical_scroll_offset(
                ((index as f32 + 0.5) * step - bounds.height() * 0.5).max(0.),
            );
        }
        // 新进入工作区或切换分组后先展示该组第一项，搜索过程中避免随每个字符反复重新加载。
        let initial = !narrow
            && (self.loader_picker.is_none()
                || previous.is_none() && self.catalog.filter.trim().is_empty());
        // 搜索框或无焦点时回车作用于索引行；Tab 移到其他控件后，不再给旧索引画目标箭头。
        let enter_on_index = edit.has_focus() || ui.memory(|memory| memory.focused().is_none());
        scroll.show_rows(&mut pane, step, rows.len(), |ui, range| {
            for i in range {
                let (_, slot) = ui.allocate_space(vec2(ui.available_width() - 6., step));
                let row = slot.shrink2(vec2(0., 2.));
                let selected = if initial || moved && !narrow {
                    index == i
                } else {
                    previous == Some(i)
                };
                let cursor = enter_on_index && index == i;
                if version_row(ui, row, &rows[i], selected, cursor, narrow) {
                    index = i;
                    activate = true;
                }
            }
        });
        // 搜索可令当前目标暂时不可见。小窗口回到列表时仍要求点选，避免缩放触发意外跳页。
        if previous.is_none() && !initial {
            self.catalog.editing = false;
        }
        self.catalog.selected.clone_from(&rows[index].id);
        if activate || initial || (moved && !narrow) {
            self.target_version(&rows[index].id);
            return true;
        }
        previous.is_some()
    }

    /// 正常窗口直接并排选版本和配置。单栏模式保留原索引、关键词、列表位置和创建草稿。
    pub(super) fn versions(&mut self, ui: &mut Ui, area: Rect) {
        // 两种创建方式共用同一个工作区。先在分支返回前登记模式，进入向导和返回版本列表都能切页。
        // 普通创建从空选择到已有草稿仍是同一模式，窄窗列表和编辑器之间的切换交给下方步骤处理。
        let projects = matches!(self.loader_picker, Some(loaders::Picker::Projects(_)));
        let body = workspace(area, false);
        liquid::page_in(ui, "create-mode", projects, body);
        if projects {
            let mut content = body;
            if scene::active() {
                // 先选模组的每一步都沿用同一块阅读面，切换匹配列表时不重复叠加模糊。
                scene::panel(ui, body);
                content = body.shrink2(INSET);
            }
            self.project_workspace(ui, content);
            return;
        }
        // 版本列表和配置栏必须同时有足够宽度；缩放换档本身不切换步骤或改变选择。
        let narrow = !theme::room_for_columns(ui.ctx(), "create-version", area.width(), 800.);
        // 单栏布局才需要在版本列表和配置页之间切换，双栏布局由各栏单独处理。
        liquid::page_in(ui, "create-step", narrow && self.catalog.editing, body);
        // 版本清单贴合画布，安装草稿独立占据右侧主面板。窄窗只显示当前步骤。
        let mut editor = body;
        let mut ready = true;
        if !narrow || !self.catalog.editing {
            let list = if narrow {
                body
            } else {
                // 按最小可读宽度分别给搜索框和加载器分配空间，超宽窗口不继续拉长版本行。
                let width = (body.width() * 0.42).round().clamp(344., 448.);
                let gap = if scene::active() { scene::gutter(body).min(18.) } else { 10. };
                editor.min.x = body.left() + width + gap;
                scene::surface(ui, editor);
                body.with_max_x(body.left() + width)
            };
            // 实景下两栏分别柔焦。中间只露出一条原景，避免表单和版本清单互相干扰。
            if scene::active() {
                scene::panel(ui, list);
            }
            ready = self.version_list(ui, list, narrow);
            if narrow || matches!(self.loader_picker, Some(loaders::Picker::Projects(_))) {
                return;
            }
        } else {
            scene::surface(ui, body);
            let back = rect(body.left() + 10., body.top() + 5., 36., 34.);
            let clicked = btn(ui, back, "back", "", tr("返回游戏版本列表"), Tone::Tab).clicked();
            // 单栏只展示已确认的草稿；搜索光标可能停在另一行，不能拿来推断安装目标。
            let Some(loaders::Picker::Version(picker)) = &self.loader_picker else {
                self.catalog.editing = false;
                // 草稿已失效，本轮还没有可显示的编辑器，直接改画可用列表。
                ui.ctx().request_discard("恢复可用的版本列表");
                return;
            };
            if clicked
                || (!picker.browsing()
                    && self.library_keys(ui)
                    && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)))
            {
                self.catalog.editing = false;
                // 返回键只画在编辑器最上方。本次提交改画完整列表，不提交只有箭头的中间帧。
                ui.ctx().request_discard("返回版本列表");
                return;
            }
            // 低矮窗口把封面标题移到返回栏，仍与默认实例名共用同一个已选版本。
            let compact = body.height() - 40. < 468.;
            let title = if compact {
                picker.game_title()
            } else {
                tr("创建实例").to_owned()
            };
            let heading = rect(back.right() + 6., back.top(), body.width() - 68., 34.);
            if middle_line(ui, heading, &title, 21., true, TEXT) {
                ui.interact(heading, ui.id().with("create-title"), Sense::hover())
                    .on_hover_text(title);
            }
            editor.min.y += 40.;
        }
        if !ready {
            // 首次加载时左侧已有等待提示，避免右侧「请选择」在本地快照到达前闪现。
            if self.catalog.items.is_empty() && self.catalog.request.is_some() {
                return;
            }
            // 筛选后原目标不可见时只显示居中的操作提示，不提供旧版本的安装入口。
            line(
                ui,
                editor.shrink2(INSET),
                tr("请在左侧选择游戏版本"),
                15.,
                false,
                MUTED,
                Align::Center,
            );
            return;
        }
        if let Some(loaders::Picker::Version(picker)) = &mut self.loader_picker {
            let mut pane =
                ui.new_child(UiBuilder::new().max_rect(editor).id_salt("instance-editor"));
            pane.shrink_clip_rect(editor);
            if let Some(request) =
                picker.editor(&mut pane, editor, self.settings.removing() && self.lib.behavior().prepare_games, narrow)
            {
                // 成功入队后清空草稿，提交失败则继续保留名称和精确构建供修正。
                let queued = self.queue_game(request);
                if self.report(queued).is_some() {
                    self.loader_picker = None;
                    self.catalog.editing = false;
                }
            }
        }
    }
}

/// 游戏版本和加载器构建共用末列。只为已选项画勾，切换选择时右对齐的日期和状态不跳动。
pub(super) fn version_label_area(
    ui: &Ui,
    row: Rect,
    selected: bool,
    detail: &str,
    bold: bool,
    color: Color32,
) -> Rect {
    if selected {
        glyph(ui, "check", centered(row.right_center() - vec2(22., 0.), 17.), MINT);
    }
    // 先按当前字体绘制右侧信息，版本号使用剩余宽度；没有日期或状态时不留空白文字列。
    let content = row.shrink2(vec2(14., 0.)).with_max_x(row.right() - 38.);
    let span = line(ui, content, detail, 13., bold, color, Align::Max);
    if span > 0. {
        content.with_max_x((content.right() - span - 12.).max(content.left()))
    } else {
        content
    }
}

/// 版本类型由上方分组标明，行首直接对齐版本号，最新标记紧跟名称。
fn version_row(
    ui: &Ui,
    row: Rect,
    version: &Row,
    selected: bool,
    cursor: bool,
    narrow: bool,
) -> bool {
    let response = hit(ui, row, ("version", &version.id), "");
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, &version.id)
    });
    // 行自身获得 Tab 焦点时由 egui 处理回车，指示随焦点移动，不改动已选版本和搜索索引。
    let cursor = cursor || response.has_focus();
    list_row(
        ui,
        response.id,
        row,
        selected,
        // 搜索导致原目标暂时不可见时，宽窗也要指明回车将打开哪一行。
        response.hovered() || (cursor && !selected),
        response.has_focus(),
    );
    // 用本地化标签的实际宽度保留间距，长快照名只在版本号一列省略。
    let content = version_label_area(ui, row, selected, &version.detail, false, MUTED);
    let latest = tr("最新");
    let title = if version.latest {
        let width = ui.painter()
            .layout_no_wrap(latest.to_owned(), face(12., false), MUTED)
            .size().x.ceil();
        content.with_max_x((content.right() - width - 8.).max(content.left()))
    } else {
        content
    };
    let span = line(
        ui,
        title,
        &version.id,
        16.,
        selected || version.latest,
        if selected { MINT } else { TEXT },
        Align::Min,
    );
    if version.latest {
        let badge = content.with_min_x(content.left() + span + 8.);
        line(ui, badge, latest, 12., false, if selected { MINT } else { MUTED }, Align::Min);
    }
    // 勾表示已确认的草稿，强调色箭头指向回车目标；单栏鼠标悬停只用次级色提示可进入配置。
    let heat = liquid::ease(ui.ctx(), response.id.with("version-heat"), narrow && response.hovered());
    if !selected && (cursor || heat > 0.) {
        let down = liquid::feedback(ui, &response);
        glyph(
            ui,
            "forward",
            centered(row.right_center() - vec2(22. - 3. * heat, 0.), 16. - 2. * down),
            if cursor {
                MINT
            } else {
                liquid::mix(Color32::TRANSPARENT, MUTED, heat)
            },
        );
    }
    if span >= title.width() - 12. {
        response.on_hover_text(&version.id).clicked()
    } else {
        response.clicked()
    }
}
