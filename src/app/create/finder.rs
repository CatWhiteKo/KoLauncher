//! 新建和迁移共用项目选择器；展示层不持有平台响应之外的文件或网络权限。
use super::*;

pub(super) fn platform(source: Source) -> (&'static str, &'static str) {
    match source {
        Source::Modrinth => ("mountain", "Modrinth"),
        Source::CurseForge => ("package", "CurseForge"),
        Source::Ftb => ("flame", "FTB"),
    }
}

impl Finder {
    /// 返回本帧明确点选的项目，调用方决定是切换多选，还是复核一项替代关系。
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        lib: &Library,
        selected: &[Choice],
        target: Option<(&str, &str)>,
    ) -> Option<Choice> {
        let mut body = pane(ui, area, "project-finder");
        let ui = &mut body;
        self.poll(ui.ctx(), lib);
        // 矮窗把来源折叠为图标并同搜索框共用一行；正常窗口优先展示平台全名。
        let flat = area.width() >= 680. || (area.height() < 218. && area.width() >= 316.);
        let span = if flat {
            if area.width() >= 680. { 348. } else { 120. }
        } else {
            area.width()
        };
        let tabs = rect(area.left(), area.top(), span, 36.);
        let sources = [
            (None, "favorited", wording("收藏", "Favorites")),
            (Some(Source::Modrinth), "mountain", "Modrinth"),
            (Some(Source::CurseForge), "package", "CurseForge"),
        ];
        let tab = |index: usize| {
            rect(
                tabs.left() + tabs.width() * index as f32 / 3.,
                tabs.top(),
                tabs.width() / 3.,
                tabs.height(),
            )
            .shrink2(vec2(2., 1.))
        };
        if let Some(index) = sources.iter().position(|entry| entry.0 == self.source) {
            liquid::selection(ui, ui.id().with("finder-source"), tab(index), SELECTED);
        }
        for (index, (source, icon, name)) in sources.into_iter().enumerate() {
            let active = self.source == source;
            let slot = tab(index);
            let (image, text) = if slot.width() >= 108. {
                (icon, name)
            } else if slot.width() >= 84. {
                ("", name)
            } else {
                (icon, "")
            };
            if btn(
                ui,
                slot,
                image,
                text,
                name,
                if active { Tone::Selected } else { Tone::Tab },
            )
            .clicked()
                && !active
            {
                self.change_source(source);
                ui.ctx().request_repaint();
            }
        }
        // 网络请求必须由回车或提交图标触发，单纯编辑、切站、打开替代页均不会泄漏本地检索词。
        let field = if flat {
            rect(
                tabs.right() + 8.,
                tabs.top(),
                area.right() - tabs.right() - 8.,
                36.,
            )
        } else {
            rect(area.left(), tabs.bottom() + 7., area.width(), 36.)
        };
        let online = self.source.is_some();
        let submit = centered(field.right_center() - vec2(17., 0.), 34.);
        let input = if online {
            field.with_max_x(submit.left() - 6.)
        } else {
            field
        };
        // 每个来源有独立的编辑状态，不能用撤销快捷键把上一个来源的本地关键词带回在线框。
        let (field_id, hint) = match self.source {
            None => (
                "favorite-search",
                wording(
                    "搜索收藏、分组或作者",
                    "Search favorites, groups or authors",
                ),
            ),
            Some(Source::Modrinth) => (
                "mr-search",
                wording("搜索 Modrinth 模组", "Search Modrinth mods"),
            ),
            _ => (
                "cf-search",
                wording("搜索 CurseForge 模组", "Search CurseForge mods"),
            ),
        };
        let edit = search(ui, input, field_id, &mut self.term, hint);
        if edit.changed() {
            self.invalidate();
            if self.term.encode_utf16().take(129).count() > 128 {
                self.term.clear();
                self.error = wording(
                    "搜索词超过 128 个字符。",
                    "Search is limited to 128 characters.",
                )
                .into();
            }
        }
        if online {
            if self.waiting() {
                if btn(
                    ui,
                    submit,
                    "close",
                    "",
                    wording("取消检索", "Cancel search"),
                    Tone::Tab,
                )
                .clicked()
                {
                    self.invalidate();
                }
            } else if btn(
                ui,
                submit,
                "forward",
                "",
                wording("检索项目  Enter", "Search  Enter"),
                Tone::Plain,
            )
            .clicked()
                || (edit.lost_focus()
                    && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter)))
            {
                self.submit(ui.ctx(), lib, 0, target);
            }
        }
        self.poll(ui.ctx(), lib);
        let mut results = area.with_min_y(field.bottom() + 7.);
        if self.pages > 1 {
            // 翻页使用平台返回的总数，过滤掉服务端项目后的空页也保留继续翻页的能力。
            let bar = results.with_min_y(results.bottom() - 32.);
            results.max.y = bar.top() - 2.;
            let mut go = None;
            for (step, icon, tip) in [
                (-1_isize, "back", wording("上一页", "Previous page")),
                (1, "forward", wording("下一页", "Next page")),
            ] {
                let index = self.page.saturating_add_signed(step);
                let area = centered(bar.center() + vec2(step as f32 * 61., 0.), 30.);
                let mut arrow = pane(ui, area, ("finder-page", step));
                if index >= self.pages || index == self.page {
                    arrow.disable();
                }
                if btn(&arrow, area, icon, "", tip, Tone::Tab).clicked() {
                    go = Some(index);
                }
            }
            line(
                ui,
                bar,
                &format!("{} / {}", self.page + 1, self.pages),
                13.,
                false,
                MUTED,
                Align::Center,
            );
            if let Some(page) = go {
                self.submit(ui.ctx(), lib, page, target);
                ui.ctx().request_repaint();
                return None;
            }
        }
        if !results.is_positive() {
            return None;
        }
        if self.waiting() {
            let track =
                Rect::from_center_size(results.center(), vec2(results.width().min(218.), 4.));
            liquid::progress(ui, ui.id().with("finder-wait"), track, None, MINT);
            return None;
        }
        // 只处理添加实例的检索页，不影响复用此组件的迁移替换界面。
        // 等结果就绪后在固定父级切换列表或空态，保留下层各页的滚动位置；搜索词和等待状态不参与。
        if target.is_none() {
            liquid::page(ui, "finder-results", (self.source, self.page));
        }
        if self.items.is_empty() {
            let message = if !self.error.is_empty() {
                &self.error
            } else if online && !self.submitted() {
                wording("输入名称后按回车检索", "Enter a name and press Enter")
            } else if !online && self.term.is_empty() {
                wording(
                    "还没有收藏模组，可切换平台检索",
                    "No favorites yet. Search a platform instead.",
                )
            } else {
                wording("没有匹配的模组", "No matching mods")
            };
            let color = if self.error.is_empty() { MUTED } else { ERROR };
            line(ui, results, message, 14., false, color, Align::Center);
            return None;
        }
        let mut list = pane(ui, results, ("finder-rows", self.source, self.page));
        let mut scroll = ScrollArea::vertical().auto_shrink([false, false]);
        if edit.changed() {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let mut picked = None;
        scroll.show_rows(&mut list, 54., self.items.len(), |ui, range| {
            for index in range {
                let project = &self.items[index];
                let (_, slot) = ui.allocate_space(vec2((ui.available_width() - 8.).max(0.), 54.));
                let row = slot.shrink2(vec2(0., 2.));
                let checked = selected
                    .iter()
                    .any(|choice| project.source == choice.source && project.id == choice.id);
                let (image, site) = platform(project.source);
                // 本地收藏由用户维护，限制作者显示长度并折叠换行，不让异常长字段进入逐帧排版。
                let author = project.author.chars().take(128).collect::<String>();
                let author = author.split_whitespace().collect::<Vec<_>>().join(" ");
                let details = if author.is_empty() {
                    format!("{site} · {}", project.id)
                } else {
                    format!("{site} · {} · {author}", project.id)
                };
                let tip = format!("{}\n{details}\n{}", project.name, project.description);
                let response = hit(ui, row, ("project", project.source, &project.id), &tip);
                response.widget_info(|| {
                    WidgetInfo::selected(WidgetType::SelectableLabel, true, checked, &project.name)
                });
                list_row(
                    ui,
                    response.id,
                    row,
                    checked,
                    response.hovered(),
                    response.has_focus(),
                );
                glyph(
                    ui,
                    image,
                    centered(row.left_center() + vec2(20., 0.), 21.),
                    TEXT,
                );
                let title = rect(row.left() + 40., row.top() + 2., row.width() - 80., 24.);
                middle_line(
                    ui,
                    title,
                    &project.name,
                    15.,
                    true,
                    if checked { MINT } else { TEXT },
                );
                line(
                    ui,
                    title.translate(vec2(0., 21.)),
                    &details,
                    12.,
                    false,
                    MUTED,
                    Align::Min,
                );
                let icon = if target.is_some() {
                    "area-swap"
                } else if checked {
                    "box-full"
                } else {
                    "box-empty"
                };
                glyph(
                    ui,
                    icon,
                    centered(row.right_center() - vec2(18., 0.), 18.),
                    if checked { MINT } else { MUTED },
                );
                if response.clicked() {
                    match Choice::from_project(project) {
                        Ok(choice) => picked = Some(choice),
                        Err(error) => self.error = error.to_string(),
                    }
                }
            }
        });
        picked
    }
}
