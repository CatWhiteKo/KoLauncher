//! 服务端工具台的本地编辑区。文件页只处理固定文件名，规则页只向正在运行的进程发送命令。
use super::*;

mod offline;
mod players;
mod properties;
mod properties_text;
mod rules;
mod storage;
pub(super) use storage::invalidate_properties;

/// 离线规则和备份共用 Java 属性解析器，保留真实目录名；未指定时不猜测默认世界。
pub(super) fn world_name(folder: &Path) -> Result<Option<String>> {
    let snapshot = storage::Snapshot::open(folder, "server.properties")?;
    let mut entries = properties_text::scan(snapshot.source())?;
    Ok(entries.remove("level-name").map(|entry| entry.value))
}

#[derive(Default)]
pub(super) struct Editor {
    entry: PathBuf,
    // 同一目录可有多个核心。按需读取一次当前入口，进程版本优先。
    entry_version: OnceLock<Option<GameVersion>>,
    properties: Page<properties::Properties>,
    whitelist: Page<players::Players>,
    operators: Page<players::Players>,
    rules: rules::Rules,
    running: bool,
}

/// 每个文件独立缓存解析结果及输入草稿。一个损坏的名单不会阻断其它页或控制台。
#[derive(Default)]
struct Page<T> {
    document: Option<(storage::Snapshot, T)>,
    failure: Option<String>,
    revision: u64,
    // 记录上次展示时的目录占用，其他入口启动或退出后也要刷新这份文件。
    running: bool,
}

/// 只有真正编辑过且尚未提交的字段阻止自动重读，筛选、焦点和选中行不算草稿。
trait FileModel {
    fn has_draft(&self) -> bool;
}

impl<T: FileModel> Page<T> {
    /// 显式刷新与同目录进程切换都要同时丢弃旧内容、错误和控件撤销栈。
    fn invalidate(&mut self) {
        self.document = None;
        self.failure = None;
        self.revision = self.revision.wrapping_add(1);
    }

    /// 在绘制前同步文件状态。返回值只表示是否需要提示用户保留已过期的草稿。
    fn reconcile(&mut self, refresh: bool, running_dirs: &[library::DirectoryId]) -> bool {
        if refresh {
            // 用户显式选择重读时，即使上一次打开失败，也要允许重新加载。
            self.invalidate();
        } else if let Some((snapshot, model)) = &self.document {
            // 占用状态只能反映当前帧；即使本页错过了整个运行期，停服通知仍会推进修订号。
            let stale = snapshot.stale();
            if stale || snapshot.in_use(running_dirs) != self.running {
                // 草稿与原文必须一起保留。只有快照过期才显示冲突，单纯启动不代表文件已被修改。
                if model.has_draft() {
                    return stale;
                }
                // 干净页面直接重读，同时隔离旧撤销栈。
                self.invalidate();
            }
        }
        false
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        folder: &Path,
        name: &'static str,
        running_dirs: &[library::DirectoryId],
        parse: impl FnOnce(&str) -> Result<T>,
        draw: impl FnOnce(&mut Ui, Rect, &mut storage::Snapshot, &mut T) -> Result<()>,
    ) {
        // 文件操作、运行限制与本页筛选共享一行，矮窗口不额外占用标题和说明行。
        let mut bar = row(ui, 34.);
        let reload = format!(
            "{name}\n{}",
            t(
                "重新读取并放弃本页未写入的输入",
                "Reload and discard pending input"
            )
        );
        let refresh = widgets::tool(
            ui,
            take_right(&mut bar, 34.),
            "refresh",
            &reload,
            Tone::Tab,
            true,
        );
        if self.reconcile(refresh, running_dirs) && self.failure.is_none() {
            // 停服不保证文件一定被改写，提示快照失效而不推断写入来源；提交时仍会拒绝旧版本。
            let warning = t(
                "文件快照已过期。请先复制未提交的输入，再重新读取。",
                "This file snapshot is out of date. Copy pending edits before reloading.",
            );
            ui.add(Label::new(RichText::new(warning).color(AMBER)).wrap());
        }
        if self.document.is_none() && self.failure.is_none() {
            let loaded = storage::Snapshot::open(folder, name).and_then(|snapshot| {
                let model = parse(snapshot.source())?;
                Ok((snapshot, model))
            });
            match loaded {
                Ok(doc) => self.document = Some(doc),
                Err(error) => self.failure = Some(format!("{name} · {error:#}")),
            }
        }
        // 先取到当前文件的物理目录，再绘制只读提示。停服正在保存时仍计作占用。
        self.running = self
            .document
            .as_ref()
            .is_some_and(|(snapshot, _)| snapshot.in_use(running_dirs));
        if self.running {
            let (symbol, title, tip) = if name == "server.properties" {
                (
                    "reset",
                    t("重启生效", "Restart required"),
                    t("配置更改在重启后生效", "Restart to apply property changes"),
                )
            } else {
                (
                    "mod-lock",
                    t("只读", "Read only"),
                    t("停服后可编辑名单", "Stop the server to edit this list"),
                )
            };
            // 与刷新按钮等高，窄屏仅留带提示的状态图标，正文控件的禁用状态仍然可见。
            let width = if bar.width() >= 840. {
                widgets::choice_size(ui, title, false).0 + 14.
            } else {
                30.
            };
            let status = take_right(&mut bar, width);
            glyph(
                ui,
                symbol,
                centered(status.left_center() + vec2(15., 0.), 17.),
                AMBER,
            );
            line(
                ui,
                status.with_min_x(status.left() + 30.),
                title,
                13.,
                false,
                MUTED,
                Align::Min,
            );
            ui.interact(status, ui.id().with("server-file-state"), Sense::hover())
                .on_hover_text(tip);
        }
        // 错误留在文件页内，重绘时不重复请求磁盘，也不让异常跳过下方控制台。
        if let Some(message) = &self.failure {
            ui.add(
                Label::new(RichText::new(message).color(ERROR))
                    .wrap()
                    .selectable(true),
            );
        }
        if let Some((snapshot, model)) = &mut self.document {
            let result = ui
                .push_id(self.revision, |ui| draw(ui, bar, snapshot, model))
                .inner;
            if let Err(error) = result {
                self.failure = Some(format!("{name} · {error:#}"));
                ui.ctx().request_repaint();
            } else if !snapshot.failed {
                self.failure = None;
            }
        }
    }
}

impl Editor {
    /// 服务端接管名单后只释放同一物理目录的快照，其他目录的待编辑内容不受影响。
    pub(super) fn invalidate_rosters(&mut self, directory: library::DirectoryId) {
        for page in [&mut self.whitelist, &mut self.operators] {
            if page
                .document
                .as_ref()
                .is_some_and(|(snapshot, _)| snapshot.in_use(&[directory]))
            {
                page.invalidate();
            }
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        entry: &Path,
        process: Option<&Running>,
        tab: usize,
        running_dirs: &[library::DirectoryId],
    ) -> Result<()> {
        // 隔离不同服务端的输入、索引和命令，绝不把上一目录中的草稿带到新目录。
        let folder = server_root(entry)?;
        let running = process.is_some();
        if self.entry != entry {
            *self = Self {
                entry: entry.to_owned(),
                ..Self::default()
            };
        }
        if self.running != running {
            // 进程启动和退出都可能重写三个文件。切换状态时重新读取服务端实际落盘结果。
            self.properties = Page::default();
            self.whitelist = Page::default();
            self.operators = Page::default();
            self.rules = rules::Rules::default();
            self.running = running;
        }
        // 已识别但无法解析的快照不能退回另一个版本的指令集。
        let game_version = || {
            process
                .and_then(|p| p.version.get())
                .copied()
                .unwrap_or_else(|| {
                    *self
                        .entry_version
                        .get_or_init(|| detect::game_version(entry))
                })
        };
        ui.push_id(("local-server-editor", entry, running), |ui| {
            // 标签由外层与控制台共用，文件内容仍按服务端、运行状态和标签隔离。
            ui.spacing_mut().item_spacing.y = 6.;
            ui.push_id(tab, |ui| match tab {
                0 => {
                    self.properties.show(
                        ui,
                        folder,
                        "server.properties",
                        running_dirs,
                        properties::Properties::parse,
                        |ui, bar, file, model| model.show(ui, bar, file, game_version()),
                    );
                }
                1 | 2 => {
                    // 运行中的玩家名单由游戏维护，避免磁盘内容与内存权限不同步。
                    let ops = tab == 2;
                    let (page, name) = if ops {
                        (&mut self.operators, "ops.json")
                    } else {
                        (&mut self.whitelist, "whitelist.json")
                    };
                    page.show(
                        ui,
                        folder,
                        name,
                        running_dirs,
                        |text| players::Players::parse(text, ops),
                        |ui, bar, file, model| model.show(ui, bar, file, running_dirs),
                    );
                }
                _ => {
                    self.rules.show(ui, folder, process, game_version());
                }
            });
        });
        Ok(())
    }
}

/// 使用外层已经留好滚动条边距的正文宽度，避免重复缩窄表格。
fn row(ui: &mut Ui, height: f32) -> Rect {
    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover())
        .0
}

/// 从右端预留一定宽度和间隔，剩余空间始终留给会伸缩的搜索和标题。
fn take_right(bar: &mut Rect, width: f32) -> Rect {
    let area = bar.with_min_x(bar.right() - width);
    bar.max.x = area.left() - 5.;
    area
}

/// 标签与控件等高对齐。多行描述、非法值和验证错误按真实控件高度扩展，不覆盖下一行。
fn field<R>(ui: &mut Ui, label: &str, tip: &str, draw: impl FnOnce(&mut Ui) -> R) -> R {
    let space = ui.available_rect_before_wrap();
    let width = space.width();
    // 玩家 UUID 采用短标签列，优先保证长标识在中等窗口也能看全。
    let split = match tip {
        "name" | "uuid" => (width * 0.25).min(132.),
        "namespace:rule" | "gamerule" => (width * 0.28).min(128.),
        _ => (width * 0.43).min(224.),
    };
    let title = rect(space.left() + 5., space.top(), split - 15., 34.);
    let value = space.with_min_x(space.left() + split);
    let mut cell = ui.new_child(
        UiBuilder::new()
            .id_salt(("value", tip))
            .max_rect(value)
            .layout(Layout::top_down(Align::Min)),
    );
    cell.shrink_clip_rect(
        ui.clip_rect()
            .with_min_x(value.left().max(ui.clip_rect().left()) - 1.)
            .with_max_x(value.right() + 1.),
    );
    cell.set_width(value.width());
    let result = draw(&mut cell);
    let height = cell.min_rect().height().max(34.);
    let span = rect(space.left(), space.top(), width, height);
    ui.advance_cursor_after_rect(span);
    let caption = if label == tip {
        tip.to_owned()
    } else {
        format!("{label}\n{tip}")
    };
    let hover = ui
        .interact(title, ui.id().with(("hint", tip)), Sense::hover())
        .on_hover_text(caption);
    middle_line(
        ui,
        title,
        label,
        14.,
        false,
        if hover.hovered() { MINT } else { TEXT },
    );
    result
}

/// 已配置值与文本输入框左对齐。缺失值保持未配置，不把它显示成已关闭，也不向文件填入猜测值。
fn boolean(ui: &mut Ui, current: Option<bool>, tip: &str) -> Option<bool> {
    if let Some(on) = current {
        let area = row(ui, 34.);
        let target = area.with_max_x(area.left() + 48.);
        let response = hit(ui, target, "boolean", tip);
        response
            .widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), on, tip));
        paint_switch(
            ui,
            response.id,
            Rect::from_center_size(target.center(), vec2(42., 22.)),
            on,
            ui.is_enabled(),
        );
        return response.clicked().then_some(!on);
    }
    // 只有用户明确选择开或关，才从未配置状态转为开关，收起菜单不会触发文件写入。
    let mut selected = None;
    crate::design::combo(("unset-boolean", tip))
        .width(ui.available_width().min(132.))
        .selected_text(RichText::new(t("未配置", "Unset")).color(MUTED))
        .show_ui(ui, |ui| {
            for (value, label) in [(true, t("开启", "On")), (false, t("关闭", "Off"))] {
                if ui.selectable_label(false, label).clicked() {
                    selected = Some(value);
                }
            }
        })
        .response
        .on_hover_text(tip);
    selected
}

/// 在同一个命中区中绘制头像或工具及其短名称。只给当前选择和悬停项上底色，
/// 平时保留图形之间的留白。下方的标记只表示编辑目标，不表示在线或规则开启。
fn tile(
    ui: &Ui,
    bounds: Rect,
    key: impl std::hash::Hash,
    label: &str,
    tip: &str,
    selected: bool,
    picture: impl FnOnce(Pos2, Color32),
) -> Response {
    let area = bounds.shrink2(vec2(2., 1.));
    let response = hit(ui, area, key, tip);
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), selected, tip)
    });
    let hover = response.hovered() || response.has_focus();
    if selected && glass::active() {
        // 名单与服务端画廊共享选中指示，不再同时显示底部标记。
        glass::selected(ui, area, 1.);
    } else if selected {
        ui.painter().rect_filled(area, CORNER_RADIUS, SELECTED);
        let mark = Rect::from_center_size(area.center_bottom() - vec2(0., 2.), vec2(18., 3.));
        ui.painter().rect_filled(mark, 2, MINT);
    }
    row_highlight(ui, response.id, area, hover && !selected, HOVER);
    // 用现有动效时钟处理抬起与按压，跟随用户的减少动态效果设置。
    let lift = liquid::ease(ui.ctx(), response.id.with("lift"), hover);
    let press = liquid::feedback(ui, &response);
    let content = area.with_max_y(area.bottom() - 22.);
    let center = content.center() + vec2(0., 1. - 2. * lift + 2. * press);
    picture(center, if selected { AMBER } else { MINT });
    line(
        ui,
        area.with_min_y(content.bottom() - 3.).shrink2(vec2(4., 3.)),
        label,
        if bounds.height() >= 104. { 15. } else { 13. },
        selected,
        if selected || hover { TEXT } else { MUTED },
        Align::Center,
    );
    response
}

/// 小型悬浮雪岛托住正在操作的对象。岛面和冰晶用主题色逐层铺设，
/// 只为真实的名单条目绘制本地头像，新建位置与规则使用各自的矢量图形。
fn stage(ui: &Ui, area: Rect, player: Option<players::Buddy>, symbol: &str) {
    if !ui.is_rect_visible(area) {
        return;
    }
    // 玻璃工作区已有世界背景。保留可识别名单成员的头像；空位只画对应的线图，不重复绘制雪岛。
    if glass::active() {
        let side = (area.width().min(area.height()) * 0.68).min(96.);
        if let Some(buddy) = player {
            buddy.paint(ui, centered(area.center(), side));
        } else {
            glyph(ui, symbol, centered(area.center(), side.min(34.)), MUTED);
        }
        return;
    }
    // 左侧雪岛按可用短边等比缩放。新建和规则页沿用原有尺寸。
    let limit = if player.is_some() { 7. } else { 6. };
    let unit = (area.width().min(area.height()) / 24.)
        .floor()
        .clamp(2., limit);
    // 十六格头像和下方六格岩层共占二十二格，上下各留一格空隙。
    let lift = if player.is_some() { 0. } else { 2. * unit };
    let origin = pos2(area.center().x.round(), area.center().y.round() - lift);
    let block = |x: f32, y: f32, w: f32, h: f32, color| {
        let at = origin + vec2(x, y) * unit;
        ui.painter()
            .rect_filled(rect(at.x, at.y, w * unit, h * unit), 0, color);
    };
    // 宽窗在伙伴身后延伸出两侧雪坡和小松树。窄窗省略远景，把宽度留给输入框。
    if player.is_some() && area.width() >= 31. * unit && unit >= 5. {
        block(-15., 5., 30., 1., MINT);
        block(-14., 6., 28., 1., ACCENT_FILL);
        block(-12., 7., 24., 1., DIVIDER);
        for (x, y) in [(-12., -1.), (11., -3.)] {
            // 从树干向上叠加两层枝叶，树冠只点一小块积雪。
            block(x, y, 1., 5. - y, ACCENT_FILL);
            block(x - 2., y + 3., 5., 2., SELECTED);
            block(x - 1., y + 1., 3., 2., ACCENT_FILL);
            block(x, y, 1., 1., MINT);
            block(x - 1., y + 3., 2., 1., MINT);
        }
    }
    // 下部三段错落的岩层和垂冰，上方用一条亮边勾出覆盖积雪的台面。
    block(-8., 6., 16., 2., DIVIDER);
    block(-6., 8., 12., 1., DIVIDER);
    block(-4., 9., 7., 1., DIVIDER);
    block(-6., 7., 3., 2., ACCENT_FILL);
    block(1., 7., 4., 2., ACCENT_FILL);
    block(-4., 9., 1., 2., ACCENT_FILL);
    block(4., 8., 1., 2., MINT);
    block(-9., 5., 18., 2., ACCENT_FILL);
    block(-7., 4., 14., 2., SELECTED);
    block(-9., 5., 18., 1., MINT);
    block(-7., 5., 4., 1., ACCENT_TEXT);
    // 两侧的像素星光与中间的主体保持间隔；这里不画状态灯，避免暗示玩家在线。
    let right = if player.is_some() { 9. } else { 8. };
    for (x, y, color) in [(-9., -3., MINT), (right, -6., AMBER)] {
        block(x - 1., y, 3., 1., color);
        block(x, y - 1., 1., 3., color);
    }
    if player.is_none() {
        block(-6., -8., 1., 1., AMBER);
    }
    block(8., 1., 1., 1., MINT);
    if let Some(buddy) = player {
        // 围巾底边恰好落在雪面，完整显示耳尖。
        buddy.paint(ui, centered(origin - vec2(0., 3. * unit), 16. * unit));
    } else {
        let object = centered(origin - vec2(0., unit), 12. * unit);
        // 规则和物件网格使用同一图案，选中后仍能凭图形核对操作目标。
        items::symbol(ui, symbol, object.shrink(unit), MINT);
    }
}

/// 英文界面将原版键名转为易读的词组，精确键仍保留在悬浮提示和搜索中。
fn readable(key: &str) -> String {
    let title = match key {
        "motd" => "Server description",
        "server-ip" => "Bind address",
        "server-port" => "Server port",
        "gamemode" => "Game mode",
        "force-gamemode" => "Force game mode",
        "enable-jmx-monitoring" => "JMX monitoring",
        "online-mode" => "Online authentication",
        "level-name" => "World folder",
        "max-tick-time" => "Tick timeout (ms)",
        "pause-when-empty-seconds" => "Pause when empty (s)",
        "player-idle-timeout" => "Idle timeout (min)",
        "network-compression-threshold" => "Compression threshold (bytes)",
        "entity-broadcast-range-percentage" => "Entity tracking range (%)",
        "resource-pack-sha1" => "Resource pack SHA-1",
        "resource-pack-id" => "Resource pack UUID",
        "white-list" => "Enable whitelist",
        "pvp" => "PvP",
        _ => {
            let mut title = key.replace(['-', '_', '.'], " ").replace("rcon", "RCON");
            if let Some(first) = title.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            return title;
        }
    };
    title.to_owned()
}
