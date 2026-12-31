//! 服务端工作区。左侧画廊始终保留选择，右侧在创建、导入和所选服务端的独立会话之间切换。
use super::*;

/// 用右侧实际显示的页面标识切换，只有切服需要登记 ID；名称、目录和搜索词不参与过渡。
#[derive(Hash)]
enum ServerPage<'a> {
    Welcome,
    Discovering,
    Import,
    Create,
    Detail(&'a str),
    Filtered,
}

impl ServerPage<'_> {
    fn enter(self, ui: &mut Ui) {
        // 所有分支共用 server-details 面板的同一槽位，返回原服也能识别中间经过的页面。
        liquid::page(ui, "server-detail", self);
    }
}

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

/// 两种布局共用左侧操作区。只有经典封面需要为右上角的独立风景留出位置。
struct WelcomeLayout {
    landscape: Rect,
    title: Rect,
    title_size: f32,
    hint: Rect,
    create: Rect,
    browse: Rect,
}

impl WelcomeLayout {
    fn measure(area: Rect, english: bool) -> Self {
        // 风景与首页一样贴住画布右上角。横向分屏限制取景宽高比，纵向分屏不放大到裁掉建筑。
        let height = (area.height() * 0.86).min(area.width() * 0.42).min(600.);
        let width = (area.width() * 0.68).min(height * 2.45);
        let landscape = rect(area.right() - width, area.top(), width, height);

        // 左半区保留标题、拖放提示和完整按钮文字；英文较宽时优先换行，不挤进右侧地标。
        let inset = (area.width() * 0.08)
            .clamp(26., 160.)
            .max((area.width() - 1640.) * 0.5);
        let left = area.left() + inset;
        let space = area.center().x - left;
        let (first, second) = if english { (224., 166.) } else { (170., 144.) };
        let stacked = first + 12. + second > space;
        let row = (area.height() * 0.10).clamp(42., 50.);
        let gap = (area.height() * 0.05).clamp(14., 26.);
        let title_size = (area.width() * 0.045).clamp(30., 52.);
        let actions = if stacked { row * 2. + 10. } else { row };
        // 两行按钮也计入居中高度。竖长窗口不让表单沉到插画下方，任务条占位时仍在画布内。
        let block = title_size + 10. + 4. + 26. + gap + actions;
        // 全屏世界没有右上角插画的高度限制，标题和两行按钮按正文可用高度一起居中。
        let center = if glass::active() {
            area.center().y
        } else {
            area.center().y.min(area.top() + height * 0.78)
        };
        let title = rect(left, center - block * 0.5, space, title_size + 10.);
        let hint = rect(left, title.bottom() + 4., space, 26.);
        let button_width = if stacked { space.min(264.) } else { first };
        let create = rect(left, hint.bottom() + gap, button_width, row);
        let browse = if stacked {
            create.translate(vec2(0., row + 10.))
        } else {
            rect(create.right() + 12., create.top(), second, row)
        };
        Self {
            landscape,
            title,
            title_size,
            hint,
            create,
            browse,
        }
    }
}

#[test]
fn server_regression_welcome_layout() {
    // 窄窗扣掉顶栏和任务条后，两种语言都要容纳上下排列的两个入口；全屏则恢复并排。
    for english in [false, true] {
        for (area, stacked) in [
            (rect(0., 52., 704., 322.), true),
            // 中间宽度的中文按钮能够并排，英文按钮应换行而非省略。
            (rect(0., 52., 900., 540.), english),
            (rect(0., 52., 1920., 968.), false),
        ] {
            let layout = WelcomeLayout::measure(area, english);
            let left = area.with_max_x(area.center().x);
            let controls = layout.create.union(layout.browse);
            assert!(left.contains_rect(layout.title.union(layout.hint).union(controls)));
            assert!(layout.hint.bottom() < controls.top());
            assert!(!layout.create.intersects(layout.browse));
            assert_eq!(layout.browse.top() > layout.create.bottom(), stacked);
            assert_eq!(layout.landscape.right_top(), area.right_top());
            assert!(layout.landscape.left() > area.left());
            assert!(layout.landscape.bottom() < area.bottom());
        }
    }
}

/// 整个工作区继续接收目录和文件拖放，不在封面上另设投放框。
fn welcome(ui: &mut Ui, area: Rect) -> Option<Action> {
    let layout = WelcomeLayout::measure(area, english());
    // 角色模式沿用全屏机位和左侧压光，不再绘制封面。浅色主题在这块裸露的世界上也用浅字。
    let (title, hint, secondary) = if glass::active() {
        (Color32::WHITE, COVER_MUTED, Tone::Glass)
    } else {
        let background = if ui.visuals().dark_mode { "relay" } else { "sky" };
        home_landscape(ui, background, layout.landscape, None);
        (TEXT, MUTED, Tone::Plain)
    };
    // 经典风景和全屏场景都已画完，只让欢迎文字和操作原位入场。
    ServerPage::Welcome.enter(ui);
    line(
        ui,
        layout.title,
        t("添加服务端", "Add a server"),
        layout.title_size,
        true,
        title,
        Align::Min,
    );

    // 提示与标题共用左边线，整页仍由应用层接收拖放，不把投放区域缩到说明文字上。
    let text = t(
        "将服务端文件夹或启动文件拖到这里",
        "Drop a server folder or entry file here",
    );
    let size = if area.height() >= 410. { 16. } else { 14. };
    if middle_line(ui, layout.hint, text, size, false, hint) {
        ui.interact(layout.hint, ui.id().with("server-drop"), Sense::hover())
            .on_hover_text(text);
    }
    // 创建走实例审核流程，导入仍交给目录选择器；两个来源共享外层的 Java 回收门禁。
    let label = t("从实例创建", "Create from instance");
    if btn(ui, layout.create, "add", label, "", Tone::Primary).clicked() {
        return Some(Action::Create);
    }
    let label = t("导入目录", "Import folder");
    if btn(ui, layout.browse, "folderAdd", label, "", secondary).clicked() {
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

    // 焦点、选中和进程状态彼此独立。每个缩略图继续使用登记序号，命中区仍是整张卡片。
    let hover = response.hovered() || response.has_focus();
    let lift = liquid::ease(ui.ctx(), response.id.with("server-cover"), hover);
    let framed = glass::active();
    let cover = if framed {
        // 让出左侧金色指示线和底部服名。极窄的图标栏只保留缩略图，名称仍可悬停查看。
        let amount = liquid::ease(ui.ctx(), response.id.with("server-selected"), selected);
        if amount > 0. {
            glass::selected(ui, area, amount);
        }
        let image = area.shrink(6.);
        if compact { image } else { image.with_max_y(area.bottom() - 30.) }
    } else {
        area.shrink(2.)
    };
    let cover = cover.translate(vec2(0., -lift));
    scene::thumbnail(ui, cover, index, !framed);
    // 只有已实际校验失败的封面才压暗。尚未打开的条目不扫描磁盘，也不按名称猜测能否启动。
    if matches!(status, details::Status::Missing) {
        ui.painter()
            .rect_filled(cover, CORNER_RADIUS, Color32::from_black_alpha(100));
    }
    if framed {
        // 细边随焦点提亮，选中标识由外层玻璃提供，避免在照片上再套一层粗框。
        ui.painter().rect_stroke(
            cover,
            CORNER_RADIUS,
            Stroke::new(1_f32, Color32::from_white_alpha((38. + 116. * lift) as u8)),
            StrokeKind::Inside,
        );
    } else if selected || lift > 0. {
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
    if selected && !framed {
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
        // 角色模式的服名落在玻璃上而非照片里，亮色主题必须使用常规前景色。
        let label = if framed {
            area.with_min_y(area.bottom() - 30.).shrink2(vec2(8., 0.))
        } else {
            cover.with_min_y(cover.bottom() - 36.).shrink2(vec2(8., 0.))
        };
        server_name(
            ui,
            label,
            &server.name,
            if label.width() < 106. { 14. } else { 15. },
            if framed { TEXT } else { Color32::WHITE },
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
                        details::Status::Missing | details::Status::BackingUp | details::Status::Restoring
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
        // 世界名和玩家选项占用原有标题栏，最矮窗口仍给模组列表和创建按钮保留完整空间。
        let caption = header.with_min_x(header.left() + if back { 42. } else { 0. });
        if !self.creating || !self.creator.world_header(ui, caption) {
            line(ui, caption, title, 22., true, TEXT, Align::Min);
        }
        // 返回栏和世界选项保持稳定，切换来源或审核步骤只更新创建页内部的槽位。
        if let Some(found) = &self.choices {
            ServerPage::Import.enter(ui);
            ScrollArea::vertical()
                .id_salt("server-entries")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 8.).max(1.));
                    action = found.show(ui).or(action.take());
                });
        } else {
            // 创建新服只沿用来源实例和全局偏好，不沿用左侧选中项的独立 Java。
            ServerPage::Create.enter(ui);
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
        // 空库欢迎页直接使用全屏世界。即使尚未登记服务端，扫描、选择入口和创建表单也必须有保护底。
        let welcome_only = empty && !self.creating && self.choices.is_none() && self.discovering.is_none();
        let framed = glass::active() && !welcome_only;
        let gutter = if framed { glass::gutter(area) } else { 0. };
        // 最矮窗口出现任务条时先收窄纵向留白，给返回栏、审核区和固定底栏保留至少 285 点正文。
        let vertical = gutter.min(((area.height() - 301.) * 0.5).max(0.));
        let frame = area.shrink2(vec2(gutter, vertical));
        let mut content = frame;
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
            let side = frame.with_max_x(frame.left() + width);
            content.min.x = side.right() + gutter.min(18.);
            if framed {
                // 画廊和正文之间露出同机位的世界，分界交给两个面板自身的细边。
                glass::panel(ui, side);
            } else {
                ui.painter().rect_filled(side, 0, SURFACE);
                ui.painter().vline(
                    side.right() - 0.5,
                    side.y_range(),
                    Stroke::new(1_f32, DIVIDER),
                );
            }
            let mut pane = widgets::pane(
                ui,
                side.shrink2(vec2(if compact { 7. } else { 12. }, 15.)),
                "server-sidebar",
            );
            pane.spacing_mut().item_spacing.y = 7.;
            (action, filtered) = self.sidebar(&mut pane, lib, compact);
        }
        // 固定玻璃层不随选服动画平移；标题、工具和滚动内容共享同一裁剪区域。
        let inner = if framed {
            glass::panel(ui, content);
            content.shrink2(vec2(
                (content.width() * 0.028).clamp(12., 26.),
                (content.height() * 0.026).clamp(8., 20.),
            ))
        } else {
            let margin = (content.width() * 0.035).clamp(13., 34.);
            content.shrink2(vec2(margin, (content.height() * 0.031).clamp(11., 24.)))
        };
        let mut pane = widgets::pane(ui, inner, "server-details");
        pane.spacing_mut().item_spacing.y = 8.;
        if let Some(task) = &self.discovering {
            ServerPage::Discovering.enter(&mut pane);
            working(&mut pane, task);
        } else if self.creating || self.choices.is_some() {
            let busy = busy || self.sessions.values().any(|state| state.backup.is_some() || state.pending.is_some());
            action = self.setup(&mut pane, lib, busy, java)?.or(action);
        } else if empty {
            // 空库的创建和导入都会新增 Java 绑定，回收期间不让用户先选完文件再被拒绝。
            if lib.java_removal_pending() {
                pane.disable();
            }
            // 仅空库封面延伸到工作区边缘，仍服从顶栏、任务条和页面过渡的父级裁剪。
            pane.set_clip_rect(area.intersect(ui.clip_rect()));
            action = welcome(&mut pane, area);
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
            // 先在公共面板识别切服，再隔离每个服的焦点、撤销栈和日志滚动，避免带动左栏和玻璃。
            ServerPage::Detail(&server.id).enter(&mut pane);
            let pending = pane
                .push_id(("server", &server.id), |ui| {
                    state.show(ui, lib, &server, locked, busy, &running_dirs)
                })
                .inner?;
            action = pending.or(action);
        } else {
            // 当前项已被筛掉时，不让右侧的开停服按钮继续作用于一个不可见目标。
            // 筛选隐藏当前项时，玻璃中只保留居中的选择提示，不另画一个悬浮世界。
            let caption = if framed {
                inner
            } else {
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
                rect(
                    inner.left(),
                    inner.center().y + h * 0.5 - 4.,
                    inner.width(),
                    24.,
                )
            };
            ServerPage::Filtered.enter(&mut pane);
            line(
                &pane,
                caption,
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
                !busy || !matches!(action, Action::Backup | Action::Restore(_)),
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
                ui.painter().rect_filled(area, CORNER_RADIUS, group_fill(SURFACE));
                row_highlight(ui, response.id, area, hover, HOVER);
                let label = entry_label(path);
                // 同一目录内的不同入口仍由实际坐标和相对路径区分，不再用彩色机柜装饰玻璃。
                let center = area.center_top() + vec2(0., 27.);
                if glass::active() {
                    glyph(ui, "server", centered(center, 24.), if hover { MINT } else { TEXT });
                } else {
                    scene::rack(ui, centered(center, 40.), &label);
                }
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
