//! 提取是一次明确的批量操作，选来源只进入预览。普通开关、单项独立和恢复继承即时生效。
use super::{
    super::{Field, divider, note, source_icon, switch, widgets},
    Entry, Options, Profile, REVISION, Store, field,
    fields::Group,
    t,
};
use crate::{
    design::{
        self, AMBER, CORNER_RADIUS, HOVER, MINT, MUTED, PANEL, TEXT, Tone, btn, centered, glyph,
        hit, line, row_highlight,
    },
    library::{Instance, Library},
    locale::tr,
};
use anyhow::{Context as _, Result, ensure};
use egui::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::Ordering,
};

struct Source {
    uuid: String,
    options: Options,
    selected: BTreeSet<String>,
}

#[derive(Default)]
pub(crate) struct View {
    store: Store,
    revision: u64,
    ready: bool,
    target: Option<String>,
    current: Option<Options>,
    source: Option<Source>,
    search: String,
    expanded: BTreeSet<Group>,
}

impl View {
    /// 每个设置窗口持有自己的预览。全局开关发生变化时重新解算，不丢失正在挑选的来源字段。
    pub(crate) fn show(
        &mut self,
        bar: &Ui,
        mode: Rect,
        ui: &mut Ui,
        lib: &Library,
        scope: &str,
    ) -> Result<()> {
        let target = if scope.is_empty() {
            None
        } else {
            let item = lib.instance(scope).context("原实例已不存在。")?;
            ensure!(!item.uuid.is_empty(), "实例尚未登记身份。");
            Some(item)
        };
        let uuid = target.map(|item| item.uuid.as_str());
        if self.target.as_deref() != uuid {
            *self = Self {
                target: uuid.map(str::to_owned),
                ..Self::default()
            };
        }
        let revision = REVISION.load(Ordering::Relaxed);
        if !self.ready || self.revision != revision {
            self.store = Store::load(&lib.root)?;
            self.revision = revision;
            self.ready = true;
        }
        let effective = self.store.resolve(uuid);
        let original = match uuid {
            Some(id) => self.store.instances.get(id).cloned().unwrap_or_default(),
            None => self.store.global.clone(),
        };
        let mut draft = original.clone();

        // 总开关即使在目标文件无法预览时也必须可以关闭，以便玩家从配置错误中恢复。
        if target.is_some() && reset_menu(bar, mode, original != Profile::default()) {
            draft = Profile::default();
        }
        ui.add_space(5.);
        let row = widgets::slot(ui, 38.);
        let title = t("每次启动时应用", "Apply before every launch");
        let mut enabled = effective.enabled == Some(true);
        let tip = t(
            "仅合并启用的字段。关闭后保留游戏现有值，不回滚之前的修改。",
            "Merge enabled fields only. Turning this off leaves the current game values intact.",
        );
        Field {
            value: &mut enabled,
            local: target.map(|_| &mut draft.enabled),
        }
        .edit(ui, row, title, |ui, area, value| {
            switch(ui, area, "preferences-enabled", title, value, true, tip);
        });
        if target.is_none() && enabled != (effective.enabled == Some(true)) {
            draft.enabled = Some(enabled);
        }
        if draft != original {
            return self.save(ui, lib, target, draft);
        }
        // 只有用户主动点选实例才开始提取。重新选择同一实例也会从磁盘读取最新值。
        let row = widgets::slot(ui, 40.);
        let refresh = centered(row.right_center() - vec2(17., 0.), 32.);
        if widgets::tool(
            ui,
            refresh,
            "refresh",
            t(
                "重新读取偏好和游戏文件",
                "Reload preferences and game files",
            ),
            Tone::Tab,
            true,
        ) {
            self.ready = false;
            self.current = None;
            self.source = None;
            self.search.clear();
            ui.ctx().request_repaint();
            return Ok(());
        }
        let close = centered(refresh.center() - vec2(36., 0.), 32.);
        if self.source.is_some()
            && widgets::tool(
                ui,
                close,
                "close",
                t("退出提取预览", "Close extraction preview"),
                Tone::Tab,
                true,
            )
        {
            self.source = None;
            self.search.clear();
            ui.ctx().request_repaint();
            return Ok(());
        }
        let picker = row.with_max_x(
            if self.source.is_some() {
                close.left()
            } else {
                refresh.left()
            } - 6.,
        );
        let source = self
            .source
            .as_ref()
            .and_then(|s| lib.instances.iter().find(|item| item.uuid == s.uuid && !item.sleeping()));
        // 来源目录已移走时退出临时预览，避免在没有来源标题的情况下继续导入。
        if self.source.is_some() && source.is_none() {
            self.source = None;
            self.search.clear();
            ui.ctx().request_repaint();
            return Ok(());
        }
        if let Some(item) = choose_source(ui, picker, lib, source) {
            self.source = None;
            self.current = None;
            self.search.clear();
            self.expanded.clear();
            self.source = Some(Source {
                uuid: item.uuid.clone(),
                options: Options::preview(&lib.root, item)?,
                selected: BTreeSet::new(),
            });
            ui.ctx().request_repaint();
        }
        if let Some(item) = target
            && self.current.is_none()
        {
            self.current = Some(Options::preview(&lib.root, item)?);
        }
        let importing = self.source.is_some();
        let empty = self
            .source
            .as_ref()
            .map_or(effective.fields.is_empty(), |s| s.options.values.is_empty());
        if empty {
            divider(ui, 16.);
            note(
                ui,
                if importing {
                    t(
                        "该实例没有可提取的选项。请在游戏中调整设置并退出后再选择。",
                        "No supported options found. Change settings in-game, exit and select the instance again.",
                    )
                } else {
                    t(
                        "选择来源实例，预览并提取操作、视频、声音、界面或键位。资源包和其他配置保持原样。",
                        "Choose an instance to preview controls, video, audio, interface and keys. Resource packs and other settings stay intact.",
                    )
                },
            );
            return Ok(());
        }
        // 搜索只收窄可见列表，已选择的其他分类仍计入总数。提交使用预览中的快照，不重新取值。
        let row = widgets::slot(ui, 44.).shrink2(vec2(0., 5.));
        let mut search = row;
        if let Some(preview) = &self.source {
            let count = preview.selected.len();
            let label = format!("{} {count}", t("提取", "Import"));
            let width = (super::super::label_width(ui, &label, 15.) + 55.).min(row.width() * 0.5);
            let action = row.with_min_x(row.right() - width);
            search.max.x = action.left() - 8.;
            let mut child = widgets::pane(ui, action, "import-options");
            if count == 0 {
                child.disable();
            }
            let tip = if target.is_some() {
                t(
                    "仅为此实例固定所选字段，其余字段不变",
                    "Pin selected fields for this instance only",
                )
            } else {
                t(
                    "将所选字段合并到全局偏好，其余字段不变",
                    "Merge selected fields into global preferences",
                )
            };
            if btn(&child, action, "download", &label, tip, Tone::Primary).clicked() {
                for key in &preview.selected {
                    draft.fields.insert(
                        key.clone(),
                        Entry {
                            enabled: true,
                            value: preview.options.values[key].clone(),
                        },
                    );
                }
                self.save(ui, lib, target, draft)?;
                self.source = None;
                self.search.clear();
                return Ok(());
            }
        }
        let filter_changed = design::search(
            ui,
            search,
            "game-options-filter",
            &mut self.search,
            t("搜索设置或字段名", "Search settings or keys"),
        )
        .changed();
        let needle = self.search.trim().to_lowercase();
        let mut groups = BTreeMap::<Group, Vec<Row<'_>>>::new();
        // 两种模式都只借用已加载的字段，绘制结束后再改动选区或持久偏好。
        let candidates: Vec<_> = if let Some(preview) = &self.source {
            preview
                .options
                .values
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str(), preview.selected.contains(key)))
                .collect()
        } else {
            effective
                .fields
                .iter()
                .map(|(key, entry)| (key.as_str(), entry.value.as_str(), entry.enabled))
                .collect()
        };
        for (key, value, enabled) in candidates {
            let Some(info) = field(key) else { continue };
            if !needle.is_empty()
                && !info.title.to_lowercase().contains(&needle)
                && !key.to_lowercase().contains(&needle)
                && !info.group.title().to_lowercase().contains(&needle)
            {
                continue;
            }
            // 提取时比较原有偏好与来源值。实例正常浏览时比较磁盘现值与下一次启动希望写入的值。
            let disk = self.current.as_ref().and_then(|o| o.values.get(key));
            let prior = if importing {
                effective.fields.get(key).map(|e| &e.value).or(disk)
            } else {
                disk
            };
            groups.entry(info.group).or_default().push(Row {
                key,
                title: info.title,
                value,
                enabled,
                previous: prior.map(String::as_str).filter(|old| *old != value),
                applicable: self
                    .current
                    .as_ref()
                    .is_none_or(|options| options.applicable(key, value)),
            });
        }
        // 只在关键词变动时展开命中组，搜索期间仍允许手动折叠。
        if filter_changed && !needle.is_empty() {
            self.expanded.extend(groups.keys().copied());
        }
        let mut changes = Vec::new();
        ScrollArea::vertical()
            .id_salt(("preference-fields", importing))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if groups.is_empty() {
                    note(ui, t("没有匹配的字段", "No matching fields"));
                }
                for (group, rows) in groups {
                    ui.add_space(6.);
                    let expanded = self.expanded.contains(&group);
                    if group_header(ui, group, &rows, expanded, importing, &mut changes) {
                        if expanded {
                            self.expanded.remove(&group);
                        } else {
                            self.expanded.insert(group);
                        }
                        ui.ctx().request_repaint();
                    }
                    if expanded {
                        for row in rows {
                            let independent = (target.is_some() && !importing)
                                .then(|| draft.fields.contains_key(row.key));
                            row.draw(ui, independent, importing, &mut changes);
                        }
                    }
                }
                ui.add_space(8.);
            });
        for (key, change) in changes {
            if let Some(preview) = &mut self.source {
                if change == Some(true) {
                    preview.selected.insert(key);
                } else {
                    preview.selected.remove(&key);
                }
                ui.ctx().request_repaint();
            } else if let Some(enabled) = change {
                let value = effective.fields[&key].value.clone();
                draft.fields.insert(key, Entry { enabled, value });
            } else {
                draft.fields.remove(&key);
            }
        }
        if draft != original {
            self.save(ui, lib, target, draft)?;
        }
        Ok(())
    }

    fn save(
        &mut self,
        ui: &Ui,
        lib: &Library,
        target: Option<&Instance>,
        draft: Profile,
    ) -> Result<()> {
        self.store.save(&lib.root, target, draft)?;
        self.revision = REVISION.load(Ordering::Relaxed);
        ui.ctx().request_repaint();
        Ok(())
    }
}

/// 弹出列表只在打开时绘制；标题相同的实例附带目录标识，避免选错来源。
fn choose_source<'a>(
    ui: &mut Ui,
    area: Rect,
    lib: &'a Library,
    source: Option<&Instance>,
) -> Option<&'a Instance> {
    let mut pane = widgets::pane(ui, area, "preferences-source");
    let mut next = None;
    pane.add_space(4.);
    pane.spacing_mut().interact_size.y = 32.;
    let title = source
        .map(Instance::label)
        .unwrap_or(t("从实例提取…", "Import from instance…"));
    crate::design::combo("source")
        .width(area.width())
        .truncate()
        .selected_text(title)
        .show_ui(&mut pane, |ui| {
            if lib.instances.iter().all(Instance::sleeping) {
                ui.label(t("没有可用实例", "No instances available"));
            }
            // 休眠时 options.txt 已经归档，不能作为提取来源。
            for item in lib.instances.iter().filter(|item| !item.sleeping()) {
                let text = format!("{}  ·  {}  ·  {}", item.label(), item.version, item.id);
                if ui
                    .add(
                        Button::selectable(source.is_some_and(|s| s.uuid == item.uuid), &text)
                            .truncate(),
                    )
                    .on_hover_text(&text)
                    .clicked()
                {
                    next = Some(item);
                    ui.close();
                }
            }
        });
    next
}

/// 独立状态只覆盖本页。恢复时不清空游戏文件，也不影响启动器的自定义命令等独立配置。
fn reset_menu(ui: &Ui, area: Rect, independent: bool) -> bool {
    if !independent {
        glyph(
            ui,
            "inherit",
            centered(area.left_center() + vec2(19., 0.), 17.),
            MINT,
        );
        line(
            ui,
            area.with_min_x(area.left() + 35.),
            tr("跟随全局"),
            14.,
            false,
            MINT,
            Align::Min,
        );
        return false;
    }
    let response = btn(
        ui,
        area,
        "reset",
        tr("独立设置"),
        t("恢复游戏内设置", "Reset in-game options"),
        Tone::Plain,
    );
    let mut reset = false;
    Popup::menu(&response).show(|ui| {
        if ui
            .button(t("游戏内设置恢复跟随全局", "Use global in-game settings"))
            .clicked()
        {
            reset = true;
            ui.close();
        }
    });
    reset
}

struct Row<'a> {
    key: &'a str,
    title: &'a str,
    value: &'a str,
    previous: Option<&'a str>,
    enabled: bool,
    applicable: bool,
}

// Some 表示固定所选值的开关，None 表示清除覆盖并恢复继承。
type Changes = Vec<(String, Option<bool>)>;

/// 标题左侧展开分类，右侧按当前筛选范围整组选择。部分选中时通过数量显示确切范围。
fn group_header(
    ui: &mut Ui,
    group: Group,
    rows: &[Row<'_>],
    expanded: bool,
    importing: bool,
    changes: &mut Changes,
) -> bool {
    let area = widgets::slot(ui, 38.);
    ui.painter().rect_filled(area, CORNER_RADIUS, PANEL);
    let toggle = area.with_min_x(area.right() - 56.);
    let label = area.with_max_x(toggle.left());
    let response = hit(ui, label, ("expand-preference-group", group), group.title());
    row_highlight(
        ui,
        response.id,
        label,
        response.hovered() || response.has_focus(),
        HOVER,
    );
    glyph(
        ui,
        if expanded { "down" } else { "tree-right" },
        centered(label.left_center() + vec2(17., 0.), 16.),
        MINT,
    );
    line(
        ui,
        label
            .with_min_x(label.left() + 33.)
            .with_max_x(label.right() - 88.),
        group.title(),
        15.,
        true,
        TEXT,
        Align::Min,
    );
    let eligible = rows.iter().filter(|row| !importing || row.applicable);
    let count = eligible.clone().count();
    let selected = eligible.clone().filter(|row| row.enabled).count();
    line(
        ui,
        label.shrink2(vec2(6., 0.)),
        &format!("{selected} / {count}"),
        13.,
        false,
        MUTED,
        Align::Max,
    );
    let all = selected == count && count > 0;
    let mut value = all;
    switch(
        ui,
        toggle,
        ("preference-group", group),
        "",
        &mut value,
        count > 0,
        t(
            "切换本组筛选出的可选字段",
            "Toggle available fields in the filtered group",
        ),
    );
    if value != all {
        changes.extend(
            eligible
                .filter(|row| row.enabled != value)
                .map(|row| (row.key.to_owned(), Some(value))),
        );
    }
    response.clicked()
}

impl Row<'_> {
    /// 将长键位前缀和布尔值转换成更易读的短名称。提示及实际写入仍使用来源原文。
    fn display<'a>(&self, value: &'a str) -> std::borrow::Cow<'a, str> {
        if let Some(key) = value.strip_prefix("key.keyboard.") {
            return key.replace('.', " ").to_uppercase().into();
        }
        if let Some(button) = value.strip_prefix("key.mouse.") {
            return format!("{} {}", t("鼠标", "Mouse"), button.to_uppercase()).into();
        }
        if self.key.starts_with("soundCategory_")
            && let Ok(level) = value.parse::<f64>()
            && (0.0..=1.0).contains(&level)
        {
            return format!("{:.0}%", level * 100.).into();
        }
        match value {
            "true" => t("开启", "On").into(),
            "false" => t("关闭", "Off").into(),
            _ => value.into(),
        }
    }

    fn draw(&self, ui: &mut Ui, independent: Option<bool>, importing: bool, changes: &mut Changes) {
        let row = widgets::slot(ui, 34.);
        if !ui.is_rect_visible(row) {
            return;
        }
        // 末列单独命中继承图标，整行其余区域可点。窄屏只展示新值，悬浮提示仍含完整变化。
        let body = row.with_max_x(row.right() - if independent.is_some() { 37. } else { 0. });
        let mut tip = format!("{}\n{}", self.title, self.key);
        if let Some(old) = self.previous {
            tip.push_str(&format!("\n{}  {old}", t("原值", "Previous")));
        }
        tip.push_str(&format!("\n{}  {}", t("偏好", "Preference"), self.value));
        if !self.applicable {
            tip.push_str(t(
                "\n目标缺少相同模组键位、格式不符或字段重复，本次将跳过。",
                "\nSkipped due to a missing mod key, incompatible format or duplicate entry.",
            ));
        }
        let mut enabled = self.enabled;
        switch(
            ui,
            body,
            ("preference-field", self.key),
            "",
            &mut enabled,
            !importing || self.applicable,
            &tip,
        );
        if enabled != self.enabled {
            changes.push((self.key.to_owned(), Some(enabled)));
        }
        let content = body
            .with_min_x(body.left() + 14.)
            .with_max_x(body.right() - 60.);
        let split = content.left() + content.width() * 0.46;
        let color = if !self.applicable {
            AMBER
        } else if self.enabled {
            MINT
        } else {
            MUTED
        };
        line(
            ui,
            content.with_max_x(split - 8.),
            self.title,
            14.,
            false,
            TEXT,
            Align::Min,
        );
        let mut value = content.with_min_x(split);
        if !self.applicable {
            glyph(
                ui,
                "notice",
                centered(value.left_center() + vec2(9., 0.), 15.),
                AMBER,
            );
            value.min.x += 20.;
        } else if let Some(old) = self.previous
            && value.width() >= 156.
        {
            let middle = value.center();
            line(
                ui,
                value.with_max_x(middle.x - 13.),
                &self.display(old),
                13.,
                false,
                MUTED,
                Align::Max,
            );
            glyph(ui, "forward", centered(middle, 14.), MUTED);
            value.min.x = middle.x + 13.;
        }
        line(
            ui,
            value,
            &self.display(self.value),
            14.,
            false,
            color,
            Align::Max,
        );
        if let Some(local) = independent
            && source_icon(
                ui,
                centered(row.right_center() - vec2(16., 0.), 30.),
                self.key,
                local,
            )
        {
            changes.push((self.key.to_owned(), (!local).then_some(self.enabled)));
        }
    }
}
