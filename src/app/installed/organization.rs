//! 已安装列表只保存本轮的显示索引，所有筛选结果仍指向真实的 Item。
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Organization {
    notes: Option<labels::Book>,
    pub index: HashMap<String, labels::Index>,
    pub unused: HashSet<String>,
    counts: BTreeMap<String, usize>,
    preset_name: String,
    // 分层索引与这一轮真实模组快照共同失效，不写入玩家标签或安装记录。
    layers: Option<BTreeSet<String>>,
    loading_layers: Option<Task<Option<BTreeSet<String>>>>,
    checked_layers: bool,
    layer_error: bool,
}
impl Organization {
    pub fn load(items: &[Item], notes: Option<labels::Book>) -> Self {
        let fallback = labels::Book::default();
        let book = notes.as_ref().unwrap_or(&fallback);
        let index = items
            .iter()
            .map(|i| (i.file.clone(), book.index(i)))
            .collect();
        let mut out = Self {
            notes,
            index,
            unused: labels::unused(items, &[]),
            ..Default::default()
        };
        out.count();
        out
    }
    fn count(&mut self) {
        self.counts.clear();
        for tag in self.index.values().flat_map(|v| &v.tags) {
            *self.counts.entry(tag.clone()).or_default() += 1;
        }
    }
    /// 右键名称就地编辑。使用原本的标签输入文本，保留末尾的分隔符，避免输入多标签时光标跳动。
    pub fn edit(&mut self, response: &Response, item: &Item, app: &mut Launcher) {
        let Some(entry) = self.index.get(&item.file) else {
            return;
        };
        let mut note = entry.note.clone();
        // 别名、标签和文件名即使碰巧与某条界面文案相同，也只按原文拼接。
        let tip = format!(
            "{}  {}\n{}\n{}{}{}",
            entry.title,
            item.version,
            item.file,
            if entry.tags.is_empty() {
                String::new()
            } else {
                format!("{}\n", entry.tags.join("  ·  "))
            },
            if self.unused.contains(&item.file) {
                format!("{}\n", tr("自动安装的前置，未发现引用，请核对后处理。"))
            } else {
                String::new()
            },
            tr("右键编辑别名和标签")
        );
        response.clone().on_hover_text(tip);
        response.context_menu(|ui| {
            ui.set_width(246.);
            ui.add(Label::new(RichText::new(&item.name).strong()).truncate());
            if !item.author.is_empty() {
                ui.add(Label::new(&item.author).truncate())
                    .on_hover_text(&item.author);
            }
            ui.separator();
            ui.add_enabled_ui(self.notes.is_some(), |ui| {
                ui.add(
                    TextEdit::singleline(&mut note.alias)
                        .hint_text(tr("个人别名"))
                        .char_limit(64)
                        .desired_width(f32::INFINITY),
                );
                ui.add(
                    TextEdit::singleline(&mut note.tags)
                        .hint_text(tr("标签，用空格或逗号分隔"))
                        .char_limit(160)
                        .desired_width(f32::INFINITY),
                );
            });
            if !entry.tags.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for tag in &entry.tags {
                        ui.colored_label(MINT, format!("@{tag}"));
                    }
                });
            }
        });
        if note != entry.note
            && let Some(book) = &mut self.notes
        {
            let result = book.set(&app.lib.root, &entry.identity, note);
            if app.report(result).is_some() {
                self.index.insert(item.file.clone(), book.index(item));
                self.count();
            }
        }
    }
    /// 切页或刷新立即取消后台读。检查期间不把未知文件算作扩展，避免全选时混入另一层。
    pub fn cancel_layers(&mut self) {
        self.loading_layers = None;
    }

    pub fn in_layer(&self, item: &Item, author: Option<bool>) -> bool {
        author.is_none_or(|selected| {
            self.layers.as_ref().is_some_and(|rows| rows.contains(&item.file) == selected)
        })
    }

    /// 只在首次展开菜单或刷新已选层时读取作者清单，不改变启动和普通列表的扫描成本。
    fn request_layers(&mut self, ui: &Ui, root: &Path, instance: &Instance, items: &[Item]) {
        if self.checked_layers || self.loading_layers.is_some() {
            return;
        }
        let root = root.to_owned();
        let instance = instance.clone();
        let items = items.to_vec();
        self.loading_layers = Some(Task::start(ui.ctx(), tr("读取模组"), move |job| {
            library::history::upgrade::mod_layers(&root, &instance, &items, job)
        }));
    }

    /// 图标与计数共用单选开关，再次点击同一层即查看全部。各层沿用原列表的启停、分享和多选保护。
    fn layer_menu(&self, ui: &mut Ui, scope: &mut environment::Filter, total: usize) -> bool {
        let en = crate::locale::english();
        if let Some(authors) = &self.layers {
            let before = scope.author;
            ui.horizontal(|ui| {
                let width = (ui.available_width() - ui.spacing().item_spacing.x) * 0.5;
                for (author, icon, count, label, tip) in [
                    (true, "package", authors.len(), if en { "Pack" } else { "作者" },
                        if en { "Unchanged files from this pack" } else { "整合包作者提供的原件，含已禁用项" }),
                    (false, "user", total.saturating_sub(authors.len()), if en { "Extra" } else { "扩展" },
                        if en { "Added or replaced locally" } else { "个人新增、改名或自行替换的模组" }),
                ] {
                    let (area, _) = ui.allocate_exact_size(vec2(width, 30.), Sense::hover());
                    let selected = scope.author == Some(author);
                    let tone = if selected { Tone::Active } else { Tone::Tab };
                    let text = format!("{label}  {count}");
                    let full = format!("{text}\n{tip}");
                    let fits = ui.painter().layout_no_wrap(text.clone(), face(14., false), TEXT).size().x <= width - 34.;
                    if btn(ui, area, icon, if fits { &text } else { label }, &full, tone).clicked() {
                        scope.author = (!selected).then_some(author);
                    }
                }
            });
            ui.separator();
            return scope.author != before;
        }
        if self.loading_layers.is_some() {
            ui.spinner();
        } else if self.layer_error {
            ui.colored_label(AMBER, if en { "Pack index unavailable" } else { "无法核验作者清单" });
        }
        false
    }

    /// 标签仍直接改写唯一的搜索框。分层选择独立于搜索、运行侧、标签及状态分类。
    pub fn filters(&mut self, ui: &Ui, area: Rect, filter: &mut String, reset: &mut bool,
        scope: &mut environment::Filter, items: &[Item], target: Option<(&Path, &Instance)>) {
        if let Some(result) = Task::take(&mut self.loading_layers) {
            self.checked_layers = true;
            match result {
                Ok(index) => self.layers = index,
                Err(error) => {
                    self.layer_error = true;
                    eprintln!("无法读取整合包分层，{error:#}");
                }
            }
            if self.layers.is_none() {
                scope.author = None;
            }
            *reset = true;
        }
        if scope.author.is_some() && let Some((root, instance)) = target {
            self.request_layers(ui, root, instance, items);
        }
        let response = btn(
            ui,
            area,
            scope.icon(),
            "",
            if crate::locale::english() { "Filter by pack layer, side, nested mods or tags" }
            else { "按作者或个人扩展、运行环境、内嵌组件或标签筛选" },
            if scope.active() || filter.starts_with('@') {
                Tone::Active
            } else {
                Tone::Tab
            },
        );
        let popup = Popup::menu(&response).show(|ui| {
            ui.set_width(218.);
            if let Some((root, instance)) = target {
                self.request_layers(ui, root, instance, items);
            }
            // 矮窗口对整个菜单统一滚动，新增分层不挤掉底部标签。
            ScrollArea::vertical().id_salt("installed-filter-menu")
                .max_height((ui.ctx().content_rect().height() - 100.).clamp(126., 476.)).show(ui, |ui| {
                *reset |= self.layer_menu(ui, scope, items.len());
                *reset |= scope.menu(ui, items);
                ui.separator();
                if ui.selectable_label(filter.is_empty(), tr("全部标签")).clicked() {
                    filter.clear();
                    *reset = true;
                    ui.close();
                }
                for (tag, n) in &self.counts {
                    let q = format!("@{tag}");
                    if ui
                        .selectable_label(*filter == q, format!("{tag}   {n}"))
                        .clicked()
                    {
                        *filter = q;
                        *reset = true;
                        ui.close();
                    }
                }
            });
        });
        // 用户关闭菜单且没有正在使用的层时，停止可能仍在核对旧清单的只读任务。
        if popup.is_none() && scope.author.is_none() {
            self.cancel_layers();
        }
    }
    /// 预设入口仅在多选时出现。与取消和回收按钮共用动态布局。
    pub fn preset(
        &mut self,
        app: &mut Launcher,
        ui: &Ui,
        area: Rect,
        selection: &HashSet<String>,
        found: &[&Item],
        busy: bool,
    ) {
        if let Err(e) = app.favorites.poll(&app.ctx, &app.lib.root) {
            app.warn(e);
        }
        let action = btn(
            ui,
            rect(area.right() - 78., area.top() + 2., 34., 32.),
            "favorite",
            "",
            tr("加入跨实例预设"),
            Tone::Tab,
        );
        Popup::menu(&action).show(|ui| {
            ui.set_width(246.);
            ui.strong(tr("加入模组预设"));
            ui.colored_label(MUTED, tr("在其他实例的收藏夹按分组逐项选择。"));
            let mut choice = None;
            ui.add_enabled_ui(!busy && app.favorites.ready(), |ui| {
                ui.horizontal(|ui| {
                    let edit = ui.add(
                        TextEdit::singleline(&mut self.preset_name)
                            .hint_text(tr("新预设名称"))
                            .char_limit(48)
                            .desired_width(192.),
                    );
                    if (icon(ui, "add", tr("加入预设")).clicked()
                        || edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
                        && !self.preset_name.trim().is_empty()
                    {
                        choice = Some(self.preset_name.trim().to_owned());
                    }
                });
                ScrollArea::vertical().max_height(180.).show(ui, |ui| {
                    for name in app.favorites.groups(Kind::Mod, None) {
                        if ui.selectable_label(false, &name).clicked() {
                            choice = Some(name);
                        }
                    }
                });
            });
            let chosen = found
                .iter()
                .copied()
                .filter(|item| selection.contains(&item.file))
                .cloned()
                .collect::<Vec<_>>();
            if chosen.iter().any(|i| i.source.is_none()) {
                ui.colored_label(AMBER, tr("无来源的模组将用 SHA-1 向 Modrinth 查询。"));
            }
            if let Some(group) = choice {
                app.favorites.preset(&app.ctx, &app.lib.root, chosen, group);
                self.preset_name.clear();
                ui.close();
            }
        });
    }
    /// 删除确认只做模拟，不将任何前置悄悄加入删除清单。
    pub fn impact(&self, ui: &mut Ui, items: &[Item], removed: &[Item]) {
        let omitted = removed.iter().map(|i| &i.file).collect::<HashSet<_>>();
        let others = items
            .iter()
            .filter(|i| !omitted.contains(&i.file))
            .cloned()
            .collect::<Vec<_>>();
        let affected = removed
            .iter()
            .filter(|i| i.enabled)
            .flat_map(|i| packs::managed::neighbors(i, &others).0)
            .collect::<std::collections::BTreeSet<_>>();
        let unused = labels::unused(items, removed);
        let extra = items
            .iter()
            .filter(|i| unused.contains(&i.file) && !self.unused.contains(&i.file))
            .map(|i| i.name.as_str())
            .collect::<Vec<_>>();
        ScrollArea::vertical()
            .id_salt("mod-impact")
            .max_height(90.)
            .show(ui, |ui| {
                // 仅切换列表分隔符和说明，依赖清单仍显示原始模组名。
                let separator = if crate::locale::english() { ", " } else { "、" };
                if !affected.is_empty() {
                    ui.colored_label(
                        AMBER,
                        format!(
                            "{}  {}",
                            tr("依赖所选模组"),
                            affected.into_iter().collect::<Vec<_>>().join(separator)
                        ),
                    );
                }
                if !extra.is_empty() {
                    ui.colored_label(
                        MUTED,
                        format!("{}  {}", tr("可能不再需要的前置，仍将保留"), extra.join(separator)),
                    );
                }
                ui.label(tr("仅将已选文件移到回收站。"));
            });
    }
}
