//! 服务端工作区。左侧画廊始终保留选择，右侧在创建、导入和所选服务端的独立会话之间切换。
use super::*;

/// 只展示实际入口包含的信息。保留加载器完整坐标，普通 JAR 不根据文件名猜版本。
pub(super) fn entry_label(entry: &Path) -> String {
    let component = |n| {
        entry
            .ancestors()
            .nth(n)
            .and_then(Path::file_name)
            .and_then(|v| v.to_str())
            .unwrap_or_default()
    };
    if entry
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("jar"))
    {
        return component(0).to_owned();
    }
    let loader = match component(3) {
        "minecraftforge" => "Forge",
        "neoforged" => "NeoForge",
        _ => return component(0).to_owned(),
    };
    // 保留工件的完整坐标。显示区按实际字宽处理省略，窄窗中仍可区分不同游戏版本。
    let version = component(1);
    format!("{loader}  {version}")
}

/// 空库用完整世界承载两个来源。整个工作区继续接收目录和文件拖放，不另设嵌套的投放框。
fn welcome(ui: &mut Ui, area: Rect) -> Option<Action> {
    scene::world(ui, area, false, None);
    let inset = (area.width() * 0.064).clamp(22., 86.);
    let x = area.left() + inset;
    let roomy = area.width() >= if english() { 810. } else { 690. };
    let width = if roomy {
        area.width() * 0.52
    } else {
        area.width() * 0.72
    };
    let tall = area.height() >= 410.;
    let title_size = (area.width() * 0.046).clamp(29., 49.);
    let h = if tall { 52. } else { 45. };
    let gap = if tall { 26. } else { 16. };
    let title = rect(
        x,
        area.center().y - (title_size + gap + h + 44.) * 0.5,
        width,
        title_size + 12.,
    );
    line(
        ui,
        title,
        t("添加服务端", "Add a server"),
        title_size,
        true,
        Color32::WHITE,
        Align::Min,
    );

    // 标题、拖放提示和操作共用左基线，右侧建筑保留完整轮廓。
    let hint = rect(x + 2., title.bottom() + 5., width, 26.);
    let text = t(
        "将服务端文件夹或启动文件拖到这里",
        "Drop a server folder or entry file here",
    );
    line(
        ui,
        hint,
        text,
        if tall { 16. } else { 14. },
        false,
        COVER_MUTED,
        Align::Min,
    );
    ui.interact(hint, ui.id().with("server-drop"), Sense::hover())
        .on_hover_text(text);
    let first = if english() { 212. } else { 170. };
    let second = if english() { 161. } else { 144. };
    let origin = rect(x, hint.bottom() + gap, first, h);
    let label = t("从实例创建", "Create from instance");
    if btn(ui, origin, "add", label, label, Tone::Primary).clicked() {
        return Some(Action::Create);
    }
    // 极窄的内容区让次操作另起一行，避免覆盖右边界或压缩英文标签。
    let browse = if origin.right() + second + 24. < area.right() {
        rect(origin.right() + 12., origin.top(), second, h)
    } else {
        origin.translate(vec2(0., h + 9.))
    };
    let label = t("导入目录", "Import folder");
    if btn(ui, browse, "folderAdd", label, label, Tone::Glass).clicked() {
        return Some(Action::Browse);
    }
    None
}

/// 长服名常用尾号区分。固定保留末尾两字，其余空间仍按启动器的首尾省略规则分配。
pub(super) fn server_name(
    ui: &Ui,
    area: Rect,
    name: &str,
    size: f32,
    color: Color32,
    align: Align,
) -> f32 {
    let measure = |v: &str| {
        ui.painter()
            .layout_no_wrap(v.to_owned(), face(size, true), color)
            .size()
            .x
    };
    if let Some((i, _)) = name.char_indices().rev().nth(1) {
        let (body, tail) = name.split_at(i);
        let room = area.width() - measure(tail);
        if room > size * 2.
            && let std::borrow::Cow::Owned(short) = fit_middle(body, room, measure)
        {
            return line(
                ui,
                area,
                &format!("{short}{tail}"),
                size,
                true,
                color,
                align,
            );
        }
    }
    line(ui, area, name, size, true, color, align)
}

/// 每张封面按登记标识定位焦点，过滤、滚动和改变列数时不会串到其他条目。
fn row_id(server: &Server) -> Id {
    Id::new(("local-server-row", &server.id))
}

pub(super) fn row_focused(ui: &Ui, server: &Server) -> bool {
    ui.memory(|m| m.has_focus(row_id(server)))
}

fn matches_server(server: &Server, needle: &str) -> bool {
    needle.is_empty()
        || server.name.to_lowercase().contains(needle)
        || server
            .entry
            .to_string_lossy()
            .to_lowercase()
            .contains(needle)
        || entry_label(&server.entry).to_lowercase().contains(needle)
}

/// 封面只依赖登记信息与会话快照。完整路径和状态放入悬停说明，滚动时不探测磁盘。
fn card(
    ui: &Ui,
    area: Rect,
    index: usize,
    server: &Server,
    state: Option<&Session>,
    selected: bool,
    compact: bool,
) -> bool {
    let status = state.map_or(details::Status::Idle, Session::status);
    let tip = format!(
        "{}    {}\n{}",
        server.name,
        status.label(),
        server.entry.display()
    );
    let response = ui
        .interact(area, row_id(server), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tip);
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, &server.name)
    });

    // 描边只向预留间距扩出，不随焦点挤压相邻封面。选中用勾区别于悬停，运行灯独立显示。
    let hover = response.hovered() || response.has_focus();
    let lift = liquid::ease(ui.ctx(), response.id.with("server-cover"), hover);
    let cover = area.shrink(2.).translate(vec2(0., -lift));
    scene::thumbnail(ui, cover, index);
    // 只有已实际校验失败的封面才压暗。尚未打开的条目不扫描磁盘，也不按名称猜测能否启动。
    if matches!(status, details::Status::Missing) {
        ui.painter()
            .rect_filled(cover, CORNER_RADIUS, Color32::from_black_alpha(100));
    }
    if selected || lift > 0. {
        let outline = if selected {
            MINT
        } else {
            OUTLINE.gamma_multiply(lift)
        };
        ui.painter().rect_stroke(
            cover.expand(2.),
            CORNER_RADIUS,
            Stroke::new(if selected { 2.0_f32 } else { 1.5 }, outline),
            StrokeKind::Inside,
        );
    }
    let offset = if compact { 13. } else { 17. };
    let badge = |point| {
        ui.painter().circle_filled(
            point,
            if compact { 9. } else { 11. },
            Color32::from_rgba_unmultiplied(6, 16, 38, 205),
        );
    };
    if selected {
        let at = cover.left_top() + vec2(offset, offset);
        badge(at);
        glyph(
            ui,
            "check",
            centered(at, if compact { 13. } else { 15. }),
            Color32::WHITE,
        );
    }
    if !matches!(status, details::Status::Idle | details::Status::Stopped) {
        let at = cover.right_top() + vec2(-offset, offset);
        badge(at);
        status.indicator_on_art(ui, at);
    }
    if !compact {
        let label = cover.with_min_y(cover.bottom() - 36.).shrink2(vec2(8., 0.));
        server_name(
            ui,
            label,
            &server.name,
            if label.width() < 106. { 14. } else { 15. },
            Color32::WHITE,
            Align::Center,
        );
    }
    response.clicked()
}

impl Panel {
    /// 用同一份匹配结果决定左侧封面和右侧当前操作的可见性。筛选不自动改动持久化选择。
    fn gallery(&mut self, ui: &mut Ui, lib: &Library, compact: bool) -> (Option<Action>, bool) {
        let current = lib.selected_server();
        // 日志或配置有自己的搜索框时让它们优先接收查找快捷键，鼠标始终可以操作列表。
        let has_search = current.is_some_and(|server| {
            let visible = matches_server(server, &self.filter.trim().to_lowercase());
            visible
                && self.sessions.get(&server.id).is_some_and(|s| {
                    !matches!(
                        s.status(),
                        details::Status::Missing | details::Status::BackingUp
                    ) && !s.overview_visible()
                })
        });
        let mut submit = false;
        let mut changed = false;
        if !compact {
            let search = ui
                .allocate_exact_size(vec2(ui.available_width(), 36.), Sense::hover())
                .0;
            let r = search_field(
                ui,
                search,
                "local-server-search",
                &mut self.filter,
                t("搜索服务端", "Search servers"),
                !self.creating && self.choices.is_none() && !has_search,
            );
            submit = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            changed = r.changed();
            ui.add_space(6.);
        }
        let needle = if compact {
            String::new()
        } else {
            self.filter.trim().to_lowercase()
        };
        // 保留登记顺序供封面取景。列数由侧栏实际可用空间决定，搜索命中一项时也不让网格跳动。
        let servers: Vec<_> = lib
            .servers()
            .iter()
            .enumerate()
            .filter(|(_, s)| matches_server(s, &needle))
            .collect();
        let index =
            current.and_then(|selected| servers.iter().position(|(_, s)| s.id == selected.id));
        if servers.is_empty() {
            let label = widgets::slot(ui, 32.);
            line(
                ui,
                label,
                t("没有匹配的服务端", "No matches"),
                14.,
                false,
                MUTED,
                Align::Center,
            );
            return (None, true);
        }
        let mut action = None;
        let in_detail = !self.creating && self.choices.is_none() && self.discovering.is_none();
        let cols = if ui.available_width() >= 222. && lib.servers().len() > 1 {
            2
        } else {
            1
        };
        let gap = 6.;
        let width = ((ui.available_width() - 4. + gap) / cols as f32 - gap).max(1.);
        let height = if compact {
            57.
        } else {
            (width * 0.86).clamp(101., 137.)
        };

        // 搜索回车只选首项。左右键在两列间平移，上下键移动一整行，短尾行优先保留已有目标。
        let focus = ui.memory(|memory| memory.focused());
        let focused = focus.and_then(|id| servers.iter().position(|(_, s)| row_id(s) == id));
        let origin = focused.or(index);
        let target = if submit {
            Some(0)
        } else if in_detail
            && ui.is_enabled()
            && accepts_shortcuts(ui)
            && (focus.is_none() || focused.is_some())
        {
            let last = servers.len() - 1;
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    Some(origin.map_or(0, |n| {
                        if n / cols < last / cols {
                            (n + cols).min(last)
                        } else {
                            n
                        }
                    }))
                } else if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    Some(origin.map_or(last, |n| if n < cols { n } else { n - cols }))
                } else if cols > 1 && i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                    Some((origin.unwrap_or(0) + 1).min(last))
                } else if cols > 1 && i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                    Some(origin.unwrap_or(last).saturating_sub(1))
                } else {
                    None
                }
            })
        } else {
            None
        };
        if let Some(i) = target
            && (index != Some(i) || !in_detail)
        {
            if focused.is_some() {
                ui.memory_mut(|memory| memory.request_focus(row_id(servers[i].1)));
            }
            action = Some(Action::Select(servers[i].1.id.clone()));
        }
        // 一次只提交可见行。重进工作区或窗口变化时，按新的列数把当前项滚回视野。
        let grid_id = ui.id().with("server-grid-layout");
        let reframe = ui.ctx().data_mut(|d| {
            let previous = d.get_temp::<(usize, Option<Id>)>(grid_id);
            let layout = (cols, current.map(row_id));
            let changed = previous.as_ref() != Some(&layout);
            if changed {
                d.insert_temp(grid_id, layout);
            }
            changed
        });
        let mut scroll = ScrollArea::vertical()
            .id_salt("local-server-list")
            .auto_shrink([false, false]);
        let pitch = height + ui.spacing().item_spacing.y;
        if changed {
            scroll = scroll.vertical_scroll_offset(0.);
        } else if (self.reveal || reframe)
            && let Some(i) = index
        {
            scroll = scroll.vertical_scroll_offset(
                (((i / cols) as f32 + 0.5) * pitch - ui.available_height() * 0.5).max(0.),
            );
        }
        self.reveal = false;
        scroll.show_rows(ui, height, servers.len().div_ceil(cols), |ui, range| {
            if let Some(i) = target {
                let y = ui.max_rect().top() + ((i / cols) as f32 - range.start as f32) * pitch;
                ui.scroll_to_rect(
                    rect(ui.max_rect().left(), y, ui.available_width(), height),
                    None,
                );
            }
            for n in range {
                let row = ui
                    .allocate_exact_size(vec2(ui.available_width(), height), Sense::hover())
                    .0;
                for col in 0..cols {
                    let i = n * cols + col;
                    let Some(&(art, server)) = servers.get(i) else {
                        break;
                    };
                    let area = rect(
                        row.left() + col as f32 * (width + gap),
                        row.top(),
                        width,
                        height,
                    );
                    if card(
                        ui,
                        area,
                        art,
                        server,
                        self.sessions.get(&server.id),
                        in_detail && Some(i) == index,
                        compact,
                    ) {
                        action = Some(Action::Select(server.id.clone()));
                    }
                }
            }
        });
        (action, index.is_none() && current.is_some())
    }

    /// 常用的创建、导入与搜索固定在画廊顶部，任务运行中高亮创建图标以便返回查看。
    fn sidebar(&mut self, ui: &mut Ui, lib: &Library, compact: bool) -> (Option<Action>, bool) {
        let header = ui
            .allocate_exact_size(
                vec2(ui.available_width(), if compact { 78. } else { 38. }),
                Sense::hover(),
            )
            .0;
        let mut action = None;
        let create = if compact {
            centered(header.center_top() + vec2(0., 18.), 36.)
        } else {
            centered(header.right_center() - vec2(18., 0.), 36.)
        };
        let import = create.translate(if compact {
            vec2(0., 42.)
        } else {
            vec2(-40., 0.)
        });
        if !compact {
            let caption = header
                .with_min_x(header.left() + 4.)
                .with_max_x(import.left() - 4.);
            let name = if caption.width() < 110. {
                t("服务端", "Servers")
            } else {
                t("我的服务端", "My servers")
            };
            let used = line(ui, caption, name, 17., true, TEXT, Align::Min);
            let count = lib.servers().len().to_string();
            if used + 7. + count.len() as f32 * 9. < caption.width() {
                line(
                    ui,
                    caption.with_min_x(caption.left() + used + 7.),
                    &count,
                    14.,
                    false,
                    MUTED,
                    Align::Min,
                );
            }
        }
        let idle = self.job().is_none();
        // 新增记录即使不指定 Java 也会建立全局继承关系，两个新增入口与提交检查用同一门禁。
        let removing = lib.java_removal_pending();
        let wait = t("请等待 Java 回收完成", "Wait for Java removal to finish");
        if widgets::tool(
            ui,
            import,
            "folderAdd",
            if removing { wait } else { t("导入服务端目录", "Import server folder") },
            Tone::Tab,
            idle && !removing,
        ) {
            action = Some(Action::Browse);
        }
        let creating = self.creator.job().is_some();
        let label = if removing {
            wait
        } else if creating {
            t("查看创建进度", "View progress")
        } else {
            t("从实例创建", "Create from instance")
        };
        if widgets::tool(
            ui,
            create,
            "add",
            label,
            if creating || self.creating {
                Tone::Active
            } else {
                Tone::Plain
            },
            !removing && (idle || creating),
        ) {
            action = Some(Action::Create);
        }
        let (select, hidden) = self.gallery(ui, lib, compact);
        (select.or(action), hidden)
    }

    /// 创建与多入口选择共用返回栏。表单只负责其自身的滚动，不让返回和最终确认一起滚出窗口。
    fn setup(
        &mut self,
        ui: &mut Ui,
        lib: &Library,
        busy: bool,
        java: crate::app::ServerJava,
    ) -> Result<Option<Action>> {
        let mut action = None;
        let header = ui
            .allocate_exact_size(vec2(ui.available_width(), 42.), Sense::hover())
            .0;
        let back = !lib.servers().is_empty() || self.job().is_none();
        if back
            && btn(
                ui,
                centered(header.left_center() + vec2(17., 0.), 34.),
                "back",
                "",
                t("返回工作区", "Back to workspace"),
                Tone::Tab,
            )
            .clicked()
        {
            action = Some(Action::Back);
        }
        let title = if self.creating {
            t("从实例创建", "Create from instance")
        } else if self.choices.as_ref().is_some_and(|f| f.relink.is_some()) {
            t("重新定位", "Locate server")
        } else {
            t("导入服务端", "Import server")
        };
        line(
            ui,
            header.with_min_x(header.left() + if back { 42. } else { 0. }),
            title,
            22.,
            true,
            TEXT,
            Align::Min,
        );
        if let Some(found) = &self.choices {
            ScrollArea::vertical()
                .id_salt("server-entries")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 8.).max(1.));
                    action = found.show(ui).or(action.take());
                });
        } else {
            // 创建新服只沿用来源实例和全局偏好，不沿用左侧选中项的独立 Java。
            self.creator.show(ui, lib, busy, java)?;
        }
        Ok(action)
    }

    pub(in crate::settings::studio) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        lib: &mut Library,
        busy: bool,
        java: crate::app::ServerJava,
    ) -> Result<()> {
        let empty = lib.servers().is_empty();
        let mut content = area;
        let mut action = None;
        let mut filtered = false;
        // 常规窗口保留两列封面，窄窗优先给右侧控制台留宽度，极窄时收成单列可悬停的缩略图。
        if !empty {
            let compact = area.width() < 590.;
            let width = if compact {
                78.
            } else {
                (area.width() * 0.274).clamp(178., 334.)
            };
            let side = area.with_max_x(area.left() + width);
            content.min.x = side.right();
            ui.painter().rect_filled(side, 0, SURFACE);
            ui.painter().vline(
                side.right() - 0.5,
                side.y_range(),
                Stroke::new(1_f32, DIVIDER),
            );
            let mut pane = widgets::pane(
                ui,
                side.shrink2(vec2(if compact { 7. } else { 12. }, 15.)),
                "server-sidebar",
            );
            pane.spacing_mut().item_spacing.y = 7.;
            (action, filtered) = self.sidebar(&mut pane, lib, compact);
        }
        let margin = (content.width() * 0.035).clamp(13., 34.);
        let inner = content.shrink2(vec2(margin, (content.height() * 0.031).clamp(11., 24.)));
        let mut pane = widgets::pane(ui, inner, "server-details");
        pane.spacing_mut().item_spacing.y = 8.;
        if let Some(task) = &self.discovering {
            working(&mut pane, task);
        } else if self.creating || self.choices.is_some() {
            action = self.setup(&mut pane, lib, busy, java)?.or(action);
        } else if empty {
            // 空库的创建和导入都会新增 Java 绑定，回收期间不让用户先选完文件再被拒绝。
            if lib.java_removal_pending() {
                pane.disable();
            }
            action = welcome(&mut pane, inner);
        } else if !filtered && let Some(server) = lib.selected_server().cloned() {
            let locked = self.job().is_some();
            // 同目录可登记多个入口。只给文件编辑器传递本帧占用的物理目录，不借用其他核心的命令通道。
            let mut running_dirs = Vec::new();
            if self
                .sessions
                .get(&server.id)
                .is_some_and(|state| state.tab != 0)
            {
                running_dirs.extend(
                    self.sessions
                        .values()
                        .filter_map(|state| state.process.as_ref().map(|process| process.identity)),
                );
            }
            let state = self.sessions.entry(server.id.clone()).or_default();
            // 左侧切换只替换右侧内容。按稳定标识隔离输入焦点、文本撤销、日志滚动和菜单。
            let pending = liquid::content(&mut pane, "server-detail", &server.id, inner, |ui| {
                ui.push_id(("server", &server.id), |ui| {
                    state.show(ui, lib, &server, locked, busy, &running_dirs)
                })
                .inner
            })?;
            action = pending.or(action);
        } else {
            // 当前项已被筛掉时，不让右侧的开停服按钮继续作用于一个不可见目标。
            let h = (inner.height() * 0.5).min(172.);
            scene::island(
                &pane,
                rect(
                    inner.left(),
                    inner.center().y - h * 0.5 - 22.,
                    inner.width(),
                    h,
                ),
            );
            line(
                &pane,
                rect(
                    inner.left(),
                    inner.center().y + h * 0.5 - 4.,
                    inner.width(),
                    24.,
                ),
                t("选择一个服务端", "Select a server"),
                15.,
                false,
                MUTED,
                Align::Center,
            );
        }
        // 拖放仍然交给应用层统一校验。仅在文件进入可接收的工作区时绘制边界。
        if self.job().is_none() && ui.input(|i| !i.raw.hovered_files.is_empty()) {
            ui.painter().rect_stroke(
                area.shrink(5.),
                CORNER_RADIUS,
                Stroke::new(2_f32, MINT),
                StrokeKind::Inside,
            );
        }
        if let Some(action) = action {
            // 备份写入外部目录，与创建和工具页读写使用相同互斥条件。停服与发送命令不受影响。
            ensure!(
                !busy || !matches!(action, Action::Backup),
                "请等待当前文件任务完成。"
            );
            self.apply(ui.ctx(), lib, action)?;
        }
        Ok(())
    }
}

impl register::Found {
    /// 多个可用版本时展示完整相对路径供区分，无法推断入口时允许手选可信的自定义核心。
    fn show(&self, ui: &mut Ui) -> Option<Action> {
        clipped(ui, &self.root.display().to_string());
        if let Some(error) = &self.issue {
            ui.colored_label(AMBER, error);
        } else if self.entries.is_empty() {
            hint(
                ui,
                t(
                    "没有识别到标准入口，可指定可信的启动文件。",
                    "No standard entry found. Select a trusted entry file.",
                ),
            );
        }
        // 存在多个真实入口时按目录中的核心分栏。文件名和路径分别占用独立空间，避免过长路径挤走版本号。
        let cols = ((ui.available_width() / 245.) as usize)
            .clamp(1, 3)
            .min(self.entries.len().max(1));
        for group in self.entries.chunks(cols) {
            let row = widgets::slot(ui, 106.);
            let width = (row.width() + 10.) / cols as f32 - 10.;
            for (i, path) in group.iter().enumerate() {
                let area = rect(
                    row.left() + i as f32 * (width + 10.),
                    row.top(),
                    width,
                    row.height(),
                );
                let response = hit(ui, area, path, &path.display().to_string());
                let hover = response.hovered() || response.has_focus();
                ui.painter().rect_filled(area, CORNER_RADIUS, SURFACE);
                row_highlight(ui, response.id, area, hover, HOVER);
                let label = entry_label(path);
                scene::rack(ui, centered(area.center_top() + vec2(0., 27.), 40.), &label);
                let text = area.shrink2(vec2(10., 0.)).with_min_y(area.top() + 47.);
                server_name(
                    ui,
                    text.with_max_y(text.top() + 26.),
                    &label,
                    16.,
                    TEXT,
                    Align::Center,
                );
                let name = path
                    .strip_prefix(&self.root)
                    .unwrap_or(path)
                    .display()
                    .to_string();
                let below = text
                    .with_min_y(text.top() + 25.)
                    .with_max_y(area.bottom() - 7.);
                if name != label {
                    line(ui, below, &name, 13., false, MUTED, Align::Center);
                } else {
                    glyph(
                        ui,
                        "forward",
                        centered(below.center(), 16.),
                        if hover { MINT } else { MUTED },
                    );
                }
                if response.clicked() {
                    return Some(Action::Register(path.clone()));
                }
            }
        }
        if button(ui, "package", t("指定启动文件", "Choose entry file"), false).clicked() {
            return Some(Action::File);
        }
        None
    }
}
