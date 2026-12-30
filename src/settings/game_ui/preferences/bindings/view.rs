//! 关闭页面只释放检索和录入状态；确认的改绑在产生操作的当帧就转交偏好写入方。
use super::{Binding, Chord, Edit, Profile, Risk, Sheet, UNKNOWN, board, field, t};
use crate::{
    design::{
        self, AMBER, ERROR, HOVER, MINT, MUTED, PANEL, TEXT, Tone, centered, glyph, hit, line,
    },
    job::Task,
    library::{Instance, Library},
    settings::{game_ui::note, widgets},
};
use anyhow::{Result, ensure};
use egui::*;

#[derive(Default)]
pub(in crate::settings::game_ui::preferences) struct Editor {
    target: Option<(Instance, u64, bool)>,
    loading: Option<Task<Sheet>>,
    sheet: Option<Sheet>,
    error: Option<String>,
    query: String,
    cap: Option<String>,
    filter: usize,
    extra: bool,
    capture: Option<board::Capture>,
    rewind: bool,
    frame: Option<u64>,
}

impl Editor {
    pub(in crate::settings::game_ui::preferences) fn reloading(&self) -> bool {
        self.target.is_none()
    }

    pub(in crate::settings::game_ui::preferences) fn show(
        &mut self,
        ui: &mut Ui,
        lib: &Library,
        item: &Instance,
        revision: u64,
        profile: &Profile,
        local: &Profile,
    ) -> Result<Option<Edit>> {
        let english = crate::locale::english();
        // 被其他工作区完全遮住后也不接收旧结果，尤其不能把恢复焦点的按键当成绑定输入。
        let frame = ui.ctx().cumulative_frame_nr();
        if self
            .frame
            .replace(frame)
            .is_some_and(|last| frame.saturating_sub(last) > 1)
        {
            self.target = None;
        }
        if !self
            .target
            .as_ref()
            .is_some_and(|(target, seen, language)| {
                target == item && *seen == revision && *language == english
            })
        {
            // 同一实例在另一窗口改过偏好也必须使录入层和查询结果失效，不能沿用旧行号。
            self.target = Some((item.clone(), revision, english));
            self.sheet = None;
            self.error = None;
            self.capture = None;
            let root = lib.root.clone();
            let item = item.clone();
            let profile = profile.clone();
            let local = local.clone();
            self.loading = Some(Task::start(
                ui.ctx(),
                t("读取键位", "Reading bindings"),
                move |job| Sheet::load(&root, &item, &profile, &local, job),
            ));
        }
        if let Some(result) = Task::take(&mut self.loading) {
            match result {
                Ok(sheet) => self.sheet = Some(sheet),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        let top = widgets::slot(ui, 38.);
        if widgets::tool(
            ui,
            centered(top.right_center() - vec2(16., 0.), 32.),
            "refresh",
            t("重新读取游戏键位", "Reload bindings"),
            Tone::Tab,
            true,
        ) {
            self.target = None;
            self.capture = None;
            self.loading = None;
            ui.ctx().request_repaint();
            return Ok(None);
        }
        let Some(sheet) = &self.sheet else {
            if let Some(error) = &self.error {
                note(ui, error);
            } else {
                ui.put(centered(top.center(), 23.), Spinner::new().color(MINT));
            }
            return Ok(None);
        };
        if sheet.rows.is_empty() {
            note(
                ui,
                t(
                    "未找到可编辑的键位。请先进入游戏并正常退出，再刷新。",
                    "No editable bindings. Start the game, exit normally, then reload.",
                ),
            );
            return Ok(None);
        }
        let search_area = top.with_max_x(top.right() - 78.).shrink2(vec2(0., 2.));
        if design::search_field(
            ui,
            search_area,
            "binding-filter",
            &mut self.query,
            t("搜索动作、按键或上下文", "Find action, key or context"),
            self.capture.is_none(),
        )
        .changed()
        {
            // 限制粘贴文本的后续索引工作；精确键帽筛选与自由搜索互斥，避免遗留隐藏条件。
            self.query = self.query.chars().take(160).collect();
            self.cap = None;
            self.rewind = true;
        }
        if board::layout_tool(ui, top.with_max_x(top.right() - 38.), self.extra) {
            self.extra = !self.extra;
            self.rewind = true;
        }
        let mut counts = [0usize; 3];
        let mut visible = Vec::new();
        let needle = self.query.trim().to_lowercase();
        for (index, row) in sheet.rows.iter().enumerate() {
            if self.cap.as_ref().is_some_and(|key| key != &row.chord.base)
                || (!needle.is_empty() && !row.search.contains(&needle))
            {
                continue;
            }
            let matches = [true, row.risk != Risk::None, row.chord.base == UNKNOWN];
            for (count, matched) in counts.iter_mut().zip(matches) {
                *count += usize::from(matched);
            }
            if matches[self.filter] {
                visible.push(index);
            }
        }
        let tabs = widgets::slot(ui, 40.);
        let mut strip = tabs;
        if let Some(key) = &self.cap {
            let width = (tabs.width() * 0.29).min(142.);
            let active = tabs.with_min_x(tabs.right() - width).shrink2(vec2(0., 4.));
            strip.max.x = active.left() - 4.;
            if design::btn(
                ui,
                active,
                "close",
                &Chord::parse(key).label(),
                t("清除按键筛选", "Clear key filter"),
                Tone::Active,
            )
            .clicked()
            {
                self.cap = None;
                self.rewind = true;
                ui.ctx().request_repaint();
            }
        }
        let titles = [
            format!("{} {}", t("全部", "All"), counts[0]),
            format!("{} {}", t("重复", "Conflicts"), counts[1]),
            format!("{} {}", t("未分配", "Unbound"), counts[2]),
        ];
        if let Some(next) = widgets::tab_strip(
            ui,
            strip,
            &[
                ("grid", &titles[0]),
                ("notice", &titles[1]),
                ("box-empty", &titles[2]),
            ],
            self.filter,
        ) {
            self.filter = next;
            self.rewind = true;
        }
        let mut edit = None;
        let mut scroll = ScrollArea::vertical()
            .id_salt("binding-actions")
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.rewind) {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        scroll.show(ui, |ui| {
            if !sheet.enabled {
                note(ui, t("当前显示游戏文件。开启上方开关后，可为下次启动改绑。", "Showing game values. Enable the switch above to rebind for the next launch."));
            }
            if sheet.blocked > 0 {
                note(ui, &format!("{} {}", t("已跳过重复字段或不支持的键位：", "Duplicate or unsupported entries skipped:"), sheet.blocked));
            }
            if let Some(key) = board::draw(ui, sheet, self.extra, self.cap.as_deref()) {
                self.cap = (self.cap.as_ref() != Some(&key)).then_some(key);
                self.query.clear();
                self.filter = 0;
                ui.ctx().request_repaint();
            }
            ui.add_space(6.);
            if visible.is_empty() {
                note(ui, t("没有匹配的动作", "No matching actions"));
                return;
            }
            // 键盘和结果共用滚动区。只绘制可见行，超矮窗口仍可把键盘滚出以查看全部动作。
            let height = 44.;
            let list = widgets::slot(ui, visible.len() as f32 * height);
            let start = ((ui.clip_rect().top() - list.top()) / height).floor().max(0.) as usize;
            let end = ((ui.clip_rect().bottom() - list.top()) / height).ceil().max(0.) as usize;
            for position in start..end.min(visible.len()) {
                let index = visible[position];
                let binding = &sheet.rows[index];
                let row = design::rect(list.left(), list.top() + position as f32 * height, list.width(), height);
                let mut child = widgets::pane(ui, row, ("binding-row", index));
                let (capture, reset) = draw_row(&mut child, row, binding, sheet);
                if capture {
                    self.capture = Some(board::Capture::new(index, self.extra));
                    ui.ctx().request_repaint();
                }
                if reset {
                    // 恢复继承也要携带原文件版本，不能因没有新键值而跳过身份复核。
                    edit = Some(Edit { key: binding.key.clone(), value: None, version: sheet.version });
                }
            }
        });
        if let Some(capture) = &mut self.capture {
            let row = &sheet.rows[capture.index];
            let (done, choice) = capture.show(ui, sheet);
            if done {
                self.capture = None;
                ui.ctx().request_repaint();
            }
            if let Some(chord) = choice {
                let value = chord.encode(&row.disk, sheet.chords)?;
                ensure!(
                    field(&row.key).is_some_and(|info| info.accepts(&value)
                        && info.applicable(Some(&row.disk), &value, sheet.chords)),
                    "键位格式不适用于目标实例。"
                );
                edit = Some(Edit {
                    key: row.key.clone(),
                    value: Some(value),
                    version: sheet.version,
                });
            }
        }
        // 这里不再排队一个等待下一次 show 才能保存的结果。
        Ok(edit)
    }
}

fn draw_row(ui: &mut Ui, row: Rect, binding: &Binding, sheet: &Sheet) -> (bool, bool) {
    let area = row.with_max_x(row.right() - 36.);
    let source = if !binding.applied {
        t("游戏文件", "Game file")
    } else if binding.pinned {
        t("实例偏好", "Instance preference")
    } else {
        t("全局偏好", "Global preference")
    };
    let mut tip = format!(
        "{}\n{}\n{} · {}\noptions.txt: {}",
        binding.title, binding.key, source, binding.label, binding.disk
    );
    let color = match binding.risk {
        Risk::Duplicate => ERROR,
        Risk::Possible => AMBER,
        Risk::None if binding.chord.base == UNKNOWN => MUTED,
        Risk::None => MINT,
    };
    if binding.risk != Risk::None {
        tip.push_str(if binding.risk == Risk::Possible {
            t(
                "\n上下文未知，可能重叠：",
                "\nUnknown context, possible overlap:",
            )
        } else {
            t("\n相同组合键：", "\nSame chord:")
        });
        // 每行最多列六个相关动作，整组可通过点键帽定位；不把不相交模式列为冲突。
        if ui.rect_contains_pointer(area) {
            for other in sheet
                .rows
                .iter()
                .filter(|other| {
                    other.key != binding.key
                        && binding.chord == other.chord
                        && binding.scope.overlaps(other.scope)
                })
                .take(6)
            {
                tip.push_str(&format!("\n{} · {}", other.title, other.scope.label()));
            }
        }
    }
    if sheet.enabled {
        tip.push_str(t("\n点击重新绑定", "\nClick to rebind"));
    }
    let response = if sheet.enabled {
        hit(ui, area, ("binding", &binding.key), &tip)
    } else {
        ui.interact(
            area,
            ui.id().with(("binding", &binding.key)),
            Sense::hover(),
        )
        .on_hover_text(tip)
    };
    design::row_highlight(
        ui,
        response.id,
        area,
        response.hovered() || response.has_focus(),
        HOVER,
    );
    let cap = area
        .with_min_x(area.right() - (area.width() * 0.42).min(184.))
        .shrink2(vec2(3., 7.));
    ui.painter().rect_filled(cap, 5., PANEL);
    let mut label = cap.shrink2(vec2(4., 0.));
    if binding.risk != Risk::None {
        glyph(
            ui,
            "notice",
            centered(label.left_center() + vec2(9., 0.), 15.),
            color,
        );
        label.min.x += 18.;
    }
    line(ui, label, &binding.label, 13., true, color, Align::Center);
    let title = area
        .with_min_x(area.left() + 8.)
        .with_max_x(cap.left() - 8.);
    widgets::path_line(
        ui,
        title.with_max_y(title.center().y + 2.),
        &binding.title,
        14.,
        TEXT,
    );
    line(
        ui,
        title.with_min_y(title.center().y),
        binding.scope.label(),
        12.,
        false,
        MUTED,
        Align::Min,
    );
    let icon = centered(row.right_center() - vec2(16., 0.), 30.);
    let reset = if binding.pinned {
        widgets::tool(
            ui,
            icon,
            "reset",
            t(
                "撤销此实例的覆盖，跟随全局",
                "Remove local override and inherit",
            ),
            Tone::Tab,
            true,
        )
    } else {
        glyph(
            ui,
            if binding.applied { "inherit" } else { "notes" },
            centered(icon.center(), 15.),
            MUTED,
        );
        ui.interact(icon, ui.id().with(("origin", &binding.key)), Sense::hover())
            .on_hover_text(source);
        false
    };
    (sheet.enabled && response.clicked(), reset)
}
