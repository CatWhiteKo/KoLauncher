//! 添加实例工作区。筛选、键盘定位和实际安装目标各自独立，只有明确点击安装才提交任务。
use super::*;
use crate::locale::tr;
use std::rc::Rc;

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

/// 四个目录共享外框、标题、搜索框与筛选栏基线。滚动条只占用内容区右侧留白。
pub(super) const INSET: Vec2 = vec2(16., 12.);
pub(super) const SEARCH_Y: f32 = 46.;
pub(super) const FILTER_Y: f32 = SEARCH_Y + 44.;
pub(super) const LIST_Y: f32 = FILTER_Y + 46.;

pub(super) fn heading(ui: &Ui, area: Rect, title: &str) {
    line(
        ui,
        rect(area.left(), area.top(), area.width() - 160., 38.),
        title,
        22.,
        true,
        TEXT,
        Align::Min,
    );
}

/// 勾选与键盘定位分开绘制。只有已确认的选择使用薄荷色，悬停不会改变当前选择。
pub(super) fn list_row(ui: &Ui, row: Rect, selected: bool, hover: bool, focused: bool) {
    if selected || hover || focused {
        ui.painter()
            .rect_filled(row, 8, if selected { SELECTED } else { HOVER });
    }
    if focused {
        ui.painter()
            .rect_stroke(row, 8, Stroke::new(1_f32, MINT), StrokeKind::Inside);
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
    snapshot: bool,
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
                    snapshot: self.catalog.channel == 1,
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
    fn version_filters(&mut self, ui: &mut Ui, area: Rect) -> Response {
        heading(ui, area, tr("游戏版本"));
        self.catalog_tools(ui, rect(area.left(), area.top(), area.width(), 38.));
        // 编辑加载器构建时 Ctrl+F 优先交给右边的构建筛选，两个输入框仍可直接点选。
        let shortcut = !self
            .loader_picker
            .as_ref()
            .is_some_and(loaders::Picker::browsing)
            || !self.catalog.editing;
        let edit = search_field(
            ui,
            rect(area.left(), area.top() + SEARCH_Y, area.width(), 36.),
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
        ui.painter().rect_filled(tabs, 8, BG);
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
            ACCENT_FILL,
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
        edit
    }

    /// 新建实例始终以右边明确展示的游戏版本为准。切换只替换加载器查询，不提交安装。
    fn target_version(&mut self, id: &str) {
        if let Some(picker) = &mut self.loader_picker {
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
        let edit = self.version_filters(ui, area);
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
        // 首屏按整行均分，底部不再露出半个方块图标；虚拟列表和键盘定位共用步长。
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
        scroll.show_rows(&mut pane, step, rows.len(), |ui, range| {
            for i in range {
                let (_, slot) = ui.allocate_space(vec2(ui.available_width() - 6., step));
                let row = slot.shrink2(vec2(0., 2.));
                let selected = if initial || moved && !narrow {
                    index == i
                } else {
                    previous == Some(i)
                };
                if version_row(ui, row, &rows[i], selected, index == i, narrow) {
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
        let narrow = area.width() < 800.;
        // 单栏布局才需要在版本列表和配置页之间切换，双栏布局由各栏单独处理。
        liquid::page(ui, "create-step", narrow && self.catalog.editing);
        // 整个工作区用一块底板，两栏分别滚动。背景、外边距在切换整合包来源时保持一致。
        let body = workspace(area, false);
        ui.painter().rect_filled(body, 12, SURFACE);
        let mut editor = body;
        let mut ready = true;
        if !narrow || !self.catalog.editing {
            let list = if narrow {
                body
            } else {
                let divider = body.left() + (body.width() * 0.45).round().min(body.width() - 398.);
                ui.painter().vline(
                    divider,
                    body.shrink(12.).y_range(),
                    Stroke::new(1_f32, DIVIDER),
                );
                editor.min.x = divider;
                body.with_max_x(divider)
            };
            ready = self.version_list(ui, list, narrow);
            if narrow {
                return;
            }
        } else {
            let back = rect(body.left() + 10., body.top() + 5., 36., 34.);
            let clicked = btn(ui, back, "back", "", tr("返回游戏版本列表"), Tone::Tab).clicked();
            let browsing = self
                .loader_picker
                .as_ref()
                .is_some_and(loaders::Picker::browsing);
            if clicked
                || (!browsing
                    && self.library_keys(ui)
                    && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)))
            {
                self.catalog.editing = false;
                ui.ctx().request_repaint();
                return;
            }
            line(
                ui,
                rect(back.right() + 6., back.top(), body.width() - 60., 34.),
                tr("创建实例"),
                19.,
                true,
                TEXT,
                Align::Min,
            );
            editor.min.y += 40.;
        }
        if !ready {
            // 筛选后原目标不可见时不允许误装旧版本；清单未加载完成时无需再次显示相同状态。
            let center = editor.center();
            glyph(ui, "world", centered(center - vec2(0., 22.), 56.), TEXT);
            line(
                ui,
                rect(editor.left(), center.y + 18., editor.width(), 30.),
                tr("请在左侧选择游戏版本"),
                15.,
                false,
                MUTED,
                Align::Center,
            );
            return;
        }
        if let Some(picker) = &mut self.loader_picker {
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

/// 日期与操作标识各自有独立的右侧空间，快照和开发版的长标识只在名称区省略。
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
    let hover = response.hovered() || response.has_focus();
    list_row(
        ui,
        row,
        selected,
        hover || (cursor && narrow),
        response.has_focus(),
    );
    let center = row.center().y;
    glyph(
        ui,
        if version.snapshot {
            "snapshot"
        } else {
            "release"
        },
        centered(row.left_center() + vec2(24., 0.), 26.),
        TEXT,
    );
    let end = row.right() - 38.;
    let date = rect(end - 92., row.top(), 92., row.height());
    let start = row.left() + 47.;
    let tag = if version.latest {
        if crate::locale::english() { 54. } else { 42. }
    } else {
        0.
    };
    let title = rect(
        start,
        row.top(),
        date.left() - start - tag - 13.,
        row.height(),
    );
    let span = line(
        ui,
        title,
        &version.id,
        16.,
        true,
        if selected { MINT } else { TEXT },
        Align::Min,
    );
    if version.latest {
        let badge = rect(start + span + 8., center - 10., tag, 20.);
        ui.painter().rect_filled(badge, 5, ACCENT_FILL);
        line(ui, badge, tr("最新"), 12., false, MINT, Align::Center);
    }
    line(ui, date, &version.detail, 14., false, MUTED, Align::Max);
    if selected || narrow || hover {
        glyph(
            ui,
            if selected && !narrow {
                "check"
            } else {
                "forward"
            },
            centered(row.right_center() - vec2(18., 0.), 16.),
            if selected || hover { MINT } else { MUTED },
        );
    }
    if span >= title.width() - 12. {
        response.on_hover_text(&version.id).clicked()
    } else {
        response.clicked()
    }
}
