//! 两个整合包目录共用的筛选栏。控件只修改当前来源的查询，主列表统一负责刷新与分页。
use super::*;
use crate::locale::tr;
use packs::filters::{self as tags, PackFilters};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_filters_select_and_reset() -> Result<()> {
        // 使用最小窗口与临时实例库，直接点击浮层里的文本位置，不访问网络。
        let ctx = Context::default();
        configure(&ctx);
        let tmp = tempfile::tempdir()?;
        let mut app = Launcher::new(ctx.clone(), Library::open(tmp.path().to_owned())?, None);
        app.catalog.items = vec![json!({"id":"1.21.1","type":"release"})];
        for (source, label, key) in [
            (Source::Modrinth, "性能优化", "optimization"),
            (Source::CurseForge, "原版增强", "vanilla"),
        ] {
            let mut browser = Browser::new(source);
            // 添加实例的两站目录仅查询整合包，不绑定已有实例。
            assert_eq!(browser.query.kind, Kind::Pack);
            assert!(browser.target.is_empty());
            let width = if source == Source::Modrinth {
                726.
            } else {
                678.
            };
            let mut frame = |b: &mut Browser, click: Option<Pos2>| {
                let mut input = RawInput {
                    screen_rect: Some(rect(0., 0., 790., 560.)),
                    ..Default::default()
                };
                if let Some(pos) = click {
                    input.events.push(Event::PointerMoved(pos));
                    for pressed in [true, false] {
                        input.events.push(Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        });
                    }
                }
                let output = ctx.run(input, |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        ui.push_id(source, |ui| {
                            b.filters
                                .show(ui, &mut app, rect(32., 179., width, 38.), &mut b.query)
                        });
                    });
                });
                output
                    .shapes
                    .into_iter()
                    .filter_map(|s| match s.shape {
                        Shape::Text(t) => Some((
                            t.galley.text().to_owned(),
                            t.visual_bounding_rect().center(),
                        )),
                        _ => None,
                    })
                    .collect::<HashMap<_, _>>()
            };
            // 首次布局用于建立控件命中区域，浮层也需要一帧测量尺寸。
            frame(&mut browser, None);
            let toolbar = frame(&mut browser, None);
            frame(&mut browser, Some(toolbar["全部分类"]));
            frame(&mut browser, None);
            let menu = frame(&mut browser, None);
            ensure!(menu.contains_key(label), "{source:?} 分类未显示 {menu:?}");
            frame(&mut browser, Some(menu[label]));
            assert_eq!(browser.query.filters.categories, [key]);
            let toolbar = frame(&mut browser, None);
            frame(&mut browser, Some(toolbar["游戏版本"]));
            frame(&mut browser, None);
            let menu = frame(&mut browser, None);
            ensure!(
                menu.contains_key("1.21.1"),
                "{source:?} 版本未显示 {menu:?}"
            );
            frame(&mut browser, Some(menu["1.21.1"]));
            assert_eq!(browser.query.mc, "1.21.1");
            let toolbar = frame(&mut browser, None);
            if source == Source::Modrinth {
                // 验证高级菜单中的勾选与当前分类、版本能同时生效。
                frame(&mut browser, Some(toolbar["更多筛选"]));
                frame(&mut browser, None);
                let more = frame(&mut browser, None);
                frame(&mut browser, Some(more["仅开源"]));
                assert!(browser.query.filters.open_source);
                frame(&mut browser, None);
            }
            frame(&mut browser, Some(pos2(32. + width - 19., 198.)));
            assert!(browser.query.filters == PackFilters::default() && browser.query.mc.is_empty());
            assert_eq!(browser.query.kind, Kind::Pack);
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Panel {
    // 输入片段只搜索下拉菜单，选中完整版本才会改变主列表。
    version: String,
    snapshots: bool,
    content: String,
    due: Option<Instant>,
    pending: Option<Task<Vec<(String, String)>>>,
    candidates: Vec<(String, String)>,
    error: String,
}

/// 使用固定的字段标识，避免选中首项时标题变化导致多选菜单意外关闭。
fn picker(ui: &Ui, area: Rect, icon: &str, field: &str, value: &str, active: bool) -> Response {
    let response = hit(ui, area, ("pack-field", field), "");
    let label = if value.is_empty() { field } else { value };
    // 标题随筛选实时变化，以控件 ID 持续跟踪高亮与悬浮两种状态。
    let selected = liquid::ease(ui.ctx(), response.id.with("selected"), active);
    let hover = liquid::ease(
        ui.ctx(),
        response.id.with("hover"),
        response.hovered() || response.has_focus(),
    );
    let color = liquid::mix(TEXT, MINT, selected);
    // 目录上的筛选条件默认使用浅底，聚焦和选中时才出现强调轮廓，避免与主搜索框抢层级。
    ui.painter().rect(
        area,
        CORNER_RADIUS,
        liquid::mix(liquid::mix(SURFACE, HOVER, hover), SELECTED, selected),
        Stroke::new(1.0_f32, liquid::mix(DIVIDER, MINT, selected.max(hover))),
        StrokeKind::Inside,
    );
    let space = rect(
        area.left() + 10.,
        area.top(),
        area.width() - 34.,
        area.height(),
    );
    // 依据实际译文宽度折叠。图标位置和箭头共享同一点击区，完整条件仍能通过悬停查看。
    let width = ui
        .painter()
        .layout_no_wrap(label.into(), face(14., false), color)
        .size()
        .x;
    // 极窄英文布局整组折叠，避免同一排只有最短的一项仍显示文字。
    let compact = crate::locale::english() && area.width() < 110.;
    if !compact && width.ceil() <= space.width() {
        line(ui, space, label, 14., false, color, Align::Min);
    } else {
        glyph(ui, icon, centered(space.center(), 17.), color);
    }
    glyph(
        ui,
        "down",
        centered(area.right_center() + vec2(-14., hover), 15.),
        color,
    );
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
    response.on_hover_text(if !value.is_empty() && value != field {
        format!("{field} · {label}")
    } else {
        field.to_owned()
    })
}

/// 复选项即时生效，多次点击同一项可以取消。两列定宽，避免长标题把另一列挤出窗口。
fn choices(
    ui: &mut Ui,
    options: &[tags::Tag],
    selected: &mut Vec<&'static str>,
    limit: usize,
) -> bool {
    // 限定复选项的最小行高，十行分类在最小窗口内也能完整显示。大字体仍允许自动增高。
    ui.spacing_mut().interact_size.y = 23.;
    ui.spacing_mut().button_padding = vec2(4., 2.);
    ui.spacing_mut().item_spacing.y = 2.;
    let mut changed = false;
    for row in options.chunks(2) {
        ui.columns(2, |cols| {
            for (slot, &(key, label)) in cols.iter_mut().zip(row) {
                let mut on = selected.contains(&key);
                // 到达上限时仍允许取消选中的分类。
                let enabled = on || selected.len() < limit;
                if slot
                    .add_enabled(enabled, crate::design::pixel_check(&mut on, tr(label)))
                    .on_disabled_hover_text(format!("最多选择 {limit} 项"))
                    .changed()
                {
                    if on {
                        selected.push(key);
                    } else {
                        selected.retain(|v| *v != key);
                    }
                    changed = true;
                }
            }
        });
    }
    changed
}

impl Panel {
    /// 与游戏下载页共用官方清单和后台任务。弹出时按需请求，避免每次筛选都请求游戏版本。
    fn versions(&mut self, app: &mut Launcher, pick: &Response, mc: &mut String) -> bool {
        let mut changed = false;
        if pick.clicked() {
            self.version.clear();
            if app.catalog.items.is_empty() && app.catalog.request.is_none() {
                app.fetch();
            }
        }
        Popup::menu(pick)
            .width(220.)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(208.);
                // 与下面虚拟滚动区域的固定行高一致，避免默认的 34 像素按钮互相重叠。
                ui.spacing_mut().interact_size.y = 28.;
                ui.spacing_mut().button_padding.y = 3.;
                ui.spacing_mut().item_spacing.y = 4.;
                let edit = ui.add(
                    TextEdit::singleline(&mut self.version)
                        .hint_text(tr("搜索游戏版本"))
                        .char_limit(64),
                );
                if pick.clicked() {
                    edit.request_focus();
                }
                let needle = self.version.trim().to_lowercase();
                let enter = edit.lost_focus()
                    && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                let mut reset = edit.changed();
                reset |= ui
                    .add(crate::design::pixel_check(&mut self.snapshots, tr("显示全部版本")))
                    .changed();
                if ui
                    .add(Button::selectable(mc.is_empty(), tr("全部版本")))
                    .clicked()
                {
                    changed = !mc.is_empty();
                    mc.clear();
                    ui.close();
                }
                let mut scroll = ScrollArea::vertical().max_height(184.).id_salt("versions");
                if reset {
                    scroll = scroll.vertical_scroll_offset(0.);
                }
                // 清单尚未返回时仍允许直接选用完整版本号，输入内容先经过安装器的版本校验。
                let mut matches: Vec<_> = app
                    .catalog
                    .items
                    .iter()
                    .filter(|v| self.snapshots || v["type"] == "release")
                    .filter_map(|v| v["id"].as_str())
                    .filter(|id| {
                        id.to_lowercase().contains(&needle) && packs::minecraft_version(id)
                    })
                    .collect();
                let typed = self.version.trim();
                if packs::minecraft_version(typed) && !matches.contains(&typed) {
                    matches.insert(0, typed);
                }
                if matches.is_empty() {
                    if app.catalog.items.is_empty() && app.catalog.request.is_some() {
                        liquid::waiting(ui);
                    } else if !app.catalog.error.is_empty() {
                        ui.colored_label(ERROR, &app.catalog.error);
                    } else {
                        ui.colored_label(MUTED, tr("没有匹配的版本"));
                    }
                }
                // 精确输入 1.21 时不能误选排在前面的 1.21.11。
                if enter
                    && let Some(first) = matches
                        .iter()
                        .find(|v| **v == typed)
                        .or_else(|| matches.first())
                {
                    changed = mc != *first;
                    *mc = (*first).to_owned();
                    ui.close();
                }
                ui.spacing_mut().item_spacing.y = 0.;
                scroll.show_rows(ui, 28., matches.len(), |ui, range| {
                    for &id in &matches[range] {
                        if ui
                            .add_sized(
                                [ui.available_width(), 28.],
                                Button::selectable(mc == id, id),
                            )
                            .clicked()
                        {
                            changed = mc != id;
                            *mc = id.to_owned();
                            ui.close();
                        }
                    }
                });
            });
        changed
    }

    /// “包含内容”单独防抖，只用所选项目编号查找整合包，输入候选名不会刷新主列表。
    fn content_picker(&mut self, ui: &mut Ui, filters: &mut PackFilters) -> bool {
        let mut changed = false;
        let edit = ui.add(
            TextEdit::singleline(&mut self.content)
                .hint_text(tr("搜索要包含的模组、资源包或光影"))
                .char_limit(128)
                .desired_width(f32::INFINITY),
        );
        if edit.changed() {
            self.pending = None;
            self.candidates.clear();
            self.error.clear();
            self.due = (!self.content.trim().is_empty())
                .then(|| Instant::now() + Duration::from_millis(320));
        }
        if let Some(when) = self.due {
            if Instant::now() >= when {
                self.due = None;
                let term = self.content.clone();
                self.pending = Some(Task::start(ui.ctx(), "查找包含内容", move |job| {
                    packs::search_content(&term, job)
                }));
            } else {
                ui.ctx()
                    .request_repaint_after(when.saturating_duration_since(Instant::now()));
            }
        }
        if let Some(result) = Task::take(&mut self.pending) {
            match result {
                Ok(rows) => self.candidates = rows,
                Err(error) => self.error = format!("{error:#}"),
            }
        }
        if self.pending.is_some() {
            liquid::waiting(ui);
        } else if !self.error.is_empty() {
            ui.colored_label(ERROR, &self.error);
        } else if self.due.is_none()
            && !self.content.trim().is_empty()
            && self.candidates.is_empty()
        {
            ui.colored_label(MUTED, tr("没有匹配的内容"));
        }
        // 已选择的项目固定在候选上方，清空搜索词后仍可直接取消。
        filters.included.retain(|(_, name)| {
            let remove = ui
                .add(Button::selectable(true, name).truncate())
                .on_hover_text(format!("移除 {name}"))
                .clicked();
            changed |= remove;
            !remove
        });
        for (key, name) in &self.candidates {
            if filters.included.iter().any(|(id, _)| id == key) {
                continue;
            }
            if ui
                .add(Button::selectable(false, name).truncate())
                .on_hover_text(name)
                .clicked()
            {
                filters.included.push((key.clone(), name.clone()));
                changed = true;
            }
        }
        changed
    }

    /// 高级条件集中在一个可滚动浮层里，小窗口下也不压缩整合包列表的可用高度。
    fn advanced(&mut self, ui: &mut Ui, filters: &mut PackFilters) -> bool {
        ui.set_width(336.);
        let mut changed = false;
        ScrollArea::vertical()
            .max_height((ui.ctx().content_rect().height() - 258.).clamp(190., 420.))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 7.;
                ui.colored_label(MUTED, tr("运行环境与许可"));
                ui.horizontal(|ui| {
                    changed |= ui
                        .add(crate::design::pixel_check(&mut filters.client, tr("客户端")))
                        .changed();
                    changed |= ui
                        .add(crate::design::pixel_check(&mut filters.server, tr("服务端")))
                        .changed();
                    changed |= ui
                        .add(crate::design::pixel_check(&mut filters.open_source, tr("仅开源")))
                        .changed();
                });
                ui.separator();
                ui.colored_label(MUTED, tr("排除以下内容"));
                changed |= ui
                    .scope(|ui| {
                        choices(
                            ui,
                            tags::EXCLUSIONS,
                            &mut filters.exclude,
                            tags::EXCLUSIONS.len(),
                        )
                    })
                    .inner;
                ui.separator();
                ui.colored_label(MUTED, tr("包含内容"));
                changed |= self.content_picker(ui, filters);
            });
        changed
    }

    /// 根据可用宽度等分字段，右侧单独留出重置位置。每个站点只展示自己的筛选条件。
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        app: &mut Launcher,
        area: Rect,
        query: &mut packs::Query,
    ) -> bool {
        let mr = query.source == Source::Modrinth;
        let count = if mr { 5. } else { 4. };
        let width = (area.width() - 38.) / count - 9.;
        let cell = |i: f32| {
            rect(
                area.left() + i * (width + 9.),
                area.top(),
                width,
                area.height(),
            )
        };
        let mut changed = false;
        let options = tags::categories(query.source);
        let selected = &mut query.filters.categories;
        let caption = match selected.as_slice() {
            [] => String::new(),
            [key] => options
                .iter()
                .find(|(slug, _)| slug == key)
                .map_or(tr("分类"), |(_, label)| tr(label))
                .to_owned(),
            many => format!("{} · {}", tr("分类"), many.len()),
        };
        let pick = picker(
            ui,
            cell(0.),
            "grid",
            tr("全部分类"),
            &caption,
            !selected.is_empty(),
        );
        Popup::menu(&pick)
            .width(328.)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(316.);
                ui.spacing_mut().item_spacing.y = 3.;
                if ui
                    .add(Button::selectable(selected.is_empty(), tr("全部分类")))
                    .clicked()
                {
                    changed |= !selected.is_empty();
                    selected.clear();
                    ui.close();
                }
                ui.separator();
                ScrollArea::vertical().max_height(246.).show(ui, |ui| {
                    let limit = if mr {
                        options.len()
                    } else {
                        tags::CURSE_CATEGORY_LIMIT
                    };
                    changed |= choices(ui, options, selected, limit);
                });
            });
        let pick = picker(
            ui,
            cell(1.),
            "cube",
            tr("游戏版本"),
            &query.mc,
            !query.mc.is_empty(),
        );
        changed |= self.versions(app, &pick, &mut query.mc);
        let caption = if query.loader.is_empty() {
            ""
        } else {
            loader_title(&query.loader)
        };
        let pick = picker(
            ui,
            cell(2.),
            "mods",
            tr("全部加载器"),
            caption,
            !query.loader.is_empty(),
        );
        Popup::menu(&pick).show(|ui| {
            ui.set_min_width(130.);
            for loader in ["", "fabric", "forge", "neoforge", "quilt"] {
                let name = if loader.is_empty() {
                    tr("全部加载器")
                } else {
                    loader_title(loader)
                };
                if ui
                    .add(Button::selectable(query.loader == loader, name))
                    .clicked()
                {
                    changed |= query.loader != loader;
                    query.loader = loader.to_owned();
                    ui.close();
                }
            }
        });
        if mr {
            let extras = query.filters.extras();
            let caption = if extras == 0 {
                String::new()
            } else {
                format!("{} · {extras}", tr("更多"))
            };
            let pick = picker(
                ui,
                cell(3.),
                "settings",
                tr("更多筛选"),
                &caption,
                extras > 0,
            );
            let popup = Popup::menu(&pick)
                .width(348.)
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| self.advanced(ui, &mut query.filters));
            if let Some(popup) = popup {
                changed |= popup.inner;
            } else {
                // 关掉浮层时停止候选请求，已选条件继续随当前来源保存。
                self.pending = None;
                self.due = None;
                self.content.clear();
                self.candidates.clear();
                self.error.clear();
            }
        }
        let sorts = tags::sorts(query.source);
        let title = sorts
            .iter()
            .find(|(key, _)| *key == query.sort)
            .map_or(tr("排序"), |(_, label)| tr(label));
        let pick = picker(
            ui,
            cell(count - 1.),
            "sort",
            tr("排序"),
            title,
            query.sort != 0,
        );
        Popup::menu(&pick).show(|ui| {
            ui.set_min_width(125.);
            for &(key, title) in sorts {
                if ui
                    .add(Button::selectable(query.sort == key, tr(title)))
                    .clicked()
                {
                    changed |= query.sort != key;
                    query.sort = key;
                    ui.close();
                }
            }
        });
        let active = !query.mc.is_empty()
            || !query.loader.is_empty()
            || query.sort != 0
            || !query.filters.categories.is_empty()
            || query.filters.extras() > 0;
        let reset = rect(area.right() - 38., area.top(), 38., area.height());
        let mut child = ui.new_child(UiBuilder::new().max_rect(reset));
        if !active {
            child.disable();
        }
        if btn(&child, reset, "reset", "", tr("重置筛选和排序"), Tone::Tab).clicked() {
            query.filters = PackFilters::default();
            query.mc.clear();
            query.loader.clear();
            query.sort = 0;
            *self = Self::default();
            changed = true;
        }
        changed
    }
}
