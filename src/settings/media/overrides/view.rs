//! 覆盖预览拥有自己的搜索、级别和顺序草稿。离开即放弃未应用的顺序，批量选择和原列表筛选保持独立。
use super::{Category, Entry, Instance, Kind, Report, preview_text, storage::Sample, t};
use crate::{
    design::{
        self, AMBER, HOVER, MINT, MUTED, PANEL, TEXT, Tone, btn, centered, glyph, hit, line, rect,
    },
    job::{Job, Task},
    settings::{
        game_ui::write::PendingWrite,
        media::{Config, placeholder},
        widgets,
    },
};
use anyhow::{Result, ensure};
use egui::*;
use std::sync::Arc;

pub(in crate::settings::media) enum Action {
    Keep,
    Close,
    Reload,
}

pub(in crate::settings::media) struct Page {
    target: Instance,
    kind: Kind,
    loading: Option<Task<Report>>,
    checking: Option<Task<()>>,
    // 预检可直接丢弃；进入发布后还可能需要恢复旧选项，不能再按查询任务处理。
    writing: Option<PendingWrite<()>>,
    report: Option<Arc<Report>>,
    error: Option<String>,
    order: Vec<usize>,
    ranks: Vec<usize>,
    selected: usize,
    query: String,
    category: usize,
    changes_only: bool,
    counts: [usize; 4],
    impact: usize,
    filtered: Vec<usize>,
    rebuild: bool,
    detail: Option<Detail>,
}

impl Drop for Page {
    fn drop(&mut self) {
        // 侧栏切页、关闭设置及换实例也会销毁预览。先打断逐成员检查，再等待正在执行的撤回结束。
        // 不让另一实例操作或启动进程接手一份仍可能被回退的 options.txt。
        if let Some(write) = &self.writing {
            write.job.cancel();
            if PendingWrite::take(&mut self.writing, true).is_err() {
                // 错误可能包含本机恢复目录。页面已销毁时仅记录操作，不将个人路径写进日志。
                eprintln!("离开资源包页面时调序事务失败，请检查游戏选项和暂存目录。");
            }
        }
    }
}

impl Page {
    pub(in crate::settings::media) fn applying(&self) -> bool {
        self.checking.is_some() || self.writing.is_some()
    }

    /// 启动入口和预览共用非阻塞收取。已提交时才作废清单；取消后的原件已经事务复核，保留调序草稿。
    pub(in crate::settings::media) fn finish_order(&mut self) -> Result<bool> {
        match PendingWrite::take(&mut self.writing, false) {
            Ok(result) => Ok(result.is_some()),
            Err(error) => {
                // 从启动入口先收到异常时，也让当前预览失效，避免继续提交同一份过期快照。
                self.error = Some(preview_text(&error.to_string()));
                Err(error)
            }
        }
    }

    pub(in crate::settings::media) fn open(
        ui: &Ui,
        item: &Instance,
        kind: Kind,
        config: &Config,
        rows: &[Entry],
    ) -> Self {
        let start = || -> Result<Task<Report>> {
            let basis = config.basis()?;
            let (entries, missing) = config.layers(rows)?;
            ensure!(
                entries.len() >= 2,
                "{}",
                t(
                    "请先启用至少两个本地资源包。",
                    "Enable at least two local packs first."
                )
            );
            let target = item.clone();
            Ok(Task::start(
                ui.ctx(),
                t("覆盖预览", "Pack overrides"),
                move |job| Report::scan(&target, kind, basis, entries, missing, job),
            ))
        };
        let (loading, error) = match start() {
            Ok(task) => (Some(task), None),
            Err(error) => (None, Some(error.to_string())),
        };
        Self {
            target: item.clone(),
            kind,
            loading,
            error,
            checking: None,
            writing: None,
            report: None,
            order: Vec::new(),
            ranks: Vec::new(),
            selected: 0,
            query: String::new(),
            category: 0,
            changes_only: false,
            counts: [0; 4],
            impact: 0,
            filtered: Vec::new(),
            rebuild: true,
            detail: None,
        }
    }

    pub(in crate::settings::media) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        kind: Kind,
        config: &Config,
        busy: bool,
    ) -> Action {
        if item != &self.target || kind != self.kind {
            return Action::Reload;
        }
        let ui = &mut widgets::pane(ui, area, "pack-override-browser");
        ui.spacing_mut().item_spacing.y = 0.;
        ui.add_space(5.);
        let top = widgets::slot(ui, 36.);
        let back = widgets::tool(
            ui,
            centered(top.left_center() + vec2(16., 0.), 32.),
            "back",
            t("返回 (Esc)", "Back (Esc)"),
            Tone::Tab,
            true,
        );
        let back = back
            || (design::accepts_shortcuts(ui)
                && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)));
        // 发布后仍可取消深层检查。只发出请求，保留接收端直到工作线程确认已完成提交或回退。
        if let Some(write) = &self.writing {
            let stop = loading(ui, top.with_min_x(top.left() + 40.), &write.job);
            if back || stop || busy {
                write.job.cancel();
            }
            if matches!(self.finish_order(), Ok(true)) {
                return Action::Reload;
            }
            if self.writing.is_none() {
                ui.ctx().request_repaint();
            }
            return Action::Keep;
        }
        // 让取消先于已完成的预检任务，确保点击返回的这一帧不会再发起写入。
        if back {
            ui.ctx().request_repaint();
            if self.checking.take().is_some() || self.detail.take().is_some() {
                return Action::Keep;
            }
            return Action::Close;
        }
        if widgets::tool(
            ui,
            centered(top.right_center() - vec2(16., 0.), 32.),
            "refresh",
            t("放弃预览并重新扫描列表", "Discard preview and rescan packs"),
            Tone::Tab,
            true,
        ) {
            return Action::Reload;
        }
        let bar = top.shrink2(vec2(40., 0.));
        if busy {
            self.checking = None;
        }
        if let Some(result) = Task::take(&mut self.loading) {
            match result {
                Ok(report) => {
                    self.order = (0..report.packs.len()).collect();
                    self.ranks = self.order.clone();
                    self.report = Some(Arc::new(report));
                }
                Err(error) => self.error = Some(preview_text(&error.to_string())),
            }
        }
        if let Some(result) = Task::take(&mut self.checking) {
            // 此时已核对本帧实例、占用和取消。只传递不可变快照，不在绘制线程中遍历目录或写文件。
            match result.and_then(|()| self.apply(ui.ctx(), item, kind, config)) {
                Ok(write) => {
                    self.writing = Some(write);
                    ui.ctx().request_repaint();
                    return Action::Keep;
                }
                Err(error) => self.error = Some(preview_text(&error.to_string())),
            }
        }
        let pending = self
            .loading
            .as_ref()
            .map(|task| &task.job)
            .or_else(|| self.checking.as_ref().map(|task| &task.job));
        if let Some(job) = pending {
            if loading(ui, bar, job) {
                if self.checking.take().is_some() {
                    return Action::Keep;
                }
                return Action::Close;
            }
            return Action::Keep;
        }
        if let Some(error) = &self.error {
            line(
                ui,
                bar,
                t("覆盖预览", "Pack overrides"),
                15.,
                true,
                TEXT,
                Align::Min,
            );
            ScrollArea::vertical().show(ui, |ui| {
                ui.add_space(12.);
                ui.colored_label(AMBER, error);
            });
            return Action::Keep;
        }
        let Some(report) = self.report.clone() else {
            return Action::Close;
        };
        let bar = scope(ui, bar, &report);
        if let Some(detail) = &self.detail {
            let asset = &report.conflicts[detail.index].asset;
            widgets::path_line(ui, bar, &asset.id, 14., TEXT);
            ui.interact(bar, ui.id().with("asset-name"), Sense::hover())
                .on_hover_text(asset.id.as_ref());
        } else {
            let impact = bar.with_min_x(bar.right() - 76.).shrink2(vec2(0., 2.));
            let tip = t(
                "只看调序后来源变化的资源",
                "Only show resources whose source changes",
            );
            if btn(
                ui,
                impact,
                "area-swap",
                &self.impact.to_string(),
                tip,
                if self.changes_only {
                    Tone::Active
                } else {
                    Tone::Tab
                },
            )
            .clicked()
            {
                self.changes_only = !self.changes_only;
                self.rebuild = true;
            }
            let search = bar.with_max_x(impact.left() - 5.).shrink2(vec2(0., 1.));
            if design::search(
                ui,
                search,
                "override-search",
                &mut self.query,
                t("搜索路径、翻译键或来源包", "Path, language key or pack"),
            )
            .changed()
            {
                self.query = self.query.chars().take(160).collect();
                self.rebuild = true;
            }
        }
        ui.add_space(6.);
        if self.priority(ui, &report, busy) {
            self.checking = Some(Task::start(
                ui.ctx(),
                t("核对资源包", "Checking packs"),
                {
                    let item = item.clone();
                    move |job| report.verify(&item, kind, job)
                },
            ));
            ui.ctx().request_repaint();
            return Action::Keep;
        }
        if let Some(detail) = &mut self.detail {
            detail.show(ui, item, kind, &report, &self.ranks);
        } else {
            self.results(ui, &report);
        }
        Action::Keep
    }

    fn apply(
        &self,
        ctx: &Context,
        item: &Instance,
        kind: Kind,
        config: &Config,
    ) -> Result<PendingWrite<()>> {
        let report = self.report.clone().expect("提交时分析快照仍由页面持有");
        let item = item.clone();
        let config = config.clone();
        let order = self.order.clone();
        PendingWrite::start(
            ctx,
            t("应用资源包顺序", "Applying pack order"),
            move |job| report.publish(&item, kind, &config, &order, job),
        )
    }

    fn priority(&mut self, ui: &mut Ui, report: &Report, busy: bool) -> bool {
        let row = widgets::slot(ui, 38.);
        let wide = row.width() >= 510.;
        let changed = self
            .order
            .iter()
            .enumerate()
            .any(|(position, index)| position != *index);
        let apply = row
            .with_min_x(row.right() - if wide { 136. } else { 34. })
            .shrink2(vec2(0., 2.));
        let button = |offset: f32| centered(apply.left_center() - vec2(offset, 0.), 32.);
        let area = row.with_max_x(apply.left() - 116.);
        let mut picker = widgets::pane(ui, area, "override-order");
        picker.add_space(3.);
        picker.spacing_mut().interact_size.y = 32.;
        let label = |position: usize| {
            let index = self.order[position];
            format!(
                "{} / {}   ·   {}",
                position + 1,
                self.order.len(),
                report.packs[index].entry.name
            )
        };
        let response = design::combo("priority")
            .width(area.width())
            .truncate()
            .selected_text(label(self.selected))
            .show_ui(&mut picker, |ui| {
                for position in 0..self.order.len() {
                    let text = label(position);
                    if ui
                        .add(Button::selectable(position == self.selected, &text).truncate())
                        .on_hover_text(text)
                        .clicked()
                    {
                        self.selected = position;
                        ui.close();
                    }
                }
            });
        response.response.on_hover_text(t(
            "按优先级从高到低排列，第一项最高",
            "Highest priority first",
        ));
        let up = widgets::tool(
            ui,
            button(94.),
            "up",
            t("预览提高优先级", "Preview higher priority"),
            Tone::Tab,
            self.selected > 0,
        );
        let down = widgets::tool(
            ui,
            button(58.),
            "down",
            t("预览降低优先级", "Preview lower priority"),
            Tone::Tab,
            self.selected + 1 < self.order.len(),
        );
        let reset = widgets::tool(
            ui,
            button(22.),
            "reset",
            t("还原预览顺序", "Reset preview order"),
            Tone::Tab,
            changed,
        );
        if up || down || reset {
            if reset {
                self.selected = self.order[self.selected];
                self.order = (0..self.order.len()).collect();
            } else {
                let next = if up {
                    self.selected - 1
                } else {
                    self.selected + 1
                };
                self.order.swap(self.selected, next);
                self.selected = next;
            }
            // 只更新包编号到新位置的逆表；所有冲突继续指向原始来源索引，不需要重新扫描文件。
            for (rank, &index) in self.order.iter().enumerate() {
                self.ranks[index] = rank;
            }
            self.impact = report
                .conflicts
                .iter()
                .filter(|asset| asset.changed(&self.ranks))
                .count();
            if let Some(detail) = &mut self.detail {
                detail.compare = None;
            }
            if reset {
                self.changes_only = false;
            }
            self.rebuild = true;
            ui.ctx().request_repaint();
        }
        let mut control = widgets::pane(ui, apply, "apply-order");
        if !changed || busy {
            control.disable();
        }
        let title = t("应用顺序", "Apply order");
        btn(
            &control,
            apply,
            "check",
            if wide { title } else { "" },
            title,
            if changed { Tone::Primary } else { Tone::Plain },
        )
        .on_disabled_hover_text(if busy {
            t("实例正在使用", "Instance in use")
        } else {
            t("尚未调整优先级", "Priority is unchanged")
        })
        .clicked()
    }

    fn filter(&mut self, report: &Report) {
        self.filtered.clear();
        self.counts = [0; 4];
        let needle = self.query.trim().to_lowercase();
        let names: Vec<bool> = report
            .packs
            .iter()
            .map(|pack| pack.entry.name.to_lowercase().contains(&needle))
            .collect();
        for (index, conflict) in report.conflicts.iter().enumerate() {
            if self.changes_only && !conflict.changed(&self.ranks) {
                continue;
            }
            if !needle.is_empty()
                && !conflict.asset.id.to_lowercase().contains(&needle)
                && !conflict.sources.iter().any(|source| {
                    names[source.pack]
                        || source.path.contains(&needle)
                        || source
                            .phrase
                            .as_ref()
                            .is_some_and(|text| text.to_lowercase().contains(&needle))
                })
            {
                continue;
            }
            let category = conflict.asset.category as usize + 1;
            self.counts[0] += 1;
            self.counts[category] += 1;
            if self.category == 0 || self.category == category {
                self.filtered.push(index);
            }
        }
    }

    fn results(&mut self, ui: &mut Ui, report: &Report) {
        let rewind = std::mem::take(&mut self.rebuild);
        if rewind {
            self.filter(report);
        }
        let labels = [
            format!("{} {}", t("全部", "All"), self.counts[0]),
            format!("{} {}", t("纹理", "Textures"), self.counts[1]),
            format!("{} {}", t("模型", "Models"), self.counts[2]),
            format!("{} {}", t("语言键", "Language"), self.counts[3]),
        ];
        let tabs = widgets::slot(ui, 40.);
        if let Some(next) = widgets::tab_strip(
            ui,
            tabs,
            &[
                ("grid", &labels[0]),
                ("photo", &labels[1]),
                ("cube", &labels[2]),
                ("translate", &labels[3]),
            ],
            self.category,
        ) {
            self.category = next;
            self.rebuild = true;
        }
        if self.filtered.is_empty() {
            let title = if report.conflicts.is_empty() {
                t(
                    "已启用的本地包基础层没有重合资源",
                    "No overlaps in enabled local base layers",
                )
            } else if self.changes_only && self.impact == 0 {
                t(
                    "当前调序没有改变资源来源",
                    "No source changes in this order",
                )
            } else {
                t("没有匹配的资源", "No matching assets")
            };
            placeholder(ui, ui.available_rect_before_wrap(), "relations", title);
            return;
        }
        let mut scroll = ScrollArea::vertical()
            .id_salt("override-list")
            .auto_shrink([false, false]);
        if rewind {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        scroll.show_rows(ui, 54., self.filtered.len(), |ui, range| {
            for position in range {
                let index = self.filtered[position];
                let row = widgets::slot(ui, 54.);
                if result_row(ui, row, index, report, &self.ranks) {
                    self.detail = Some(Detail::new(index));
                    ui.ctx().request_repaint();
                }
            }
        });
    }
}

fn scope(ui: &Ui, bar: Rect, report: &Report) -> Rect {
    // 范围始终可查；缺失本地包、过滤规则或版本叠加时使用警示色，避免误读为游戏最终渲染。
    let notice = report.dynamic || report.missing > 0;
    let icon = centered(bar.right_center() - vec2(15., 0.), 30.);
    let mut tip = t(
        "已启用的本地包基础层 · 不含内置和模组资源。",
        "Enabled local base layers only, excluding built-in and mod assets.",
    )
    .to_owned();
    if report.dynamic {
        tip.push_str(t(
            "\n检测到版本叠加或过滤规则，未模拟这些运行时规则。",
            "\nVersion overlays or filters detected; runtime rules are not simulated.",
        ));
    }
    if report.missing > 0 {
        tip.push_str(&format!(
            "\n{} {}",
            t("未找到的本地包：", "Missing local packs:"),
            report.missing
        ));
    }
    glyph(
        ui,
        if notice { "notice" } else { "inspect" },
        centered(icon.center(), 18.),
        if notice { AMBER } else { MUTED },
    );
    ui.interact(icon, ui.id().with("coverage"), Sense::hover())
        .on_hover_text(tip);
    bar.with_max_x(icon.left() - 4.)
}

fn loading(ui: &mut Ui, area: Rect, job: &Job) -> bool {
    let progress = job.snapshot();
    let text = format!("{}  {}/{}", progress.phase, progress.done, progress.total);
    line(
        ui,
        area.with_max_x(area.right() - 40.),
        &text,
        14.,
        false,
        MINT,
        Align::Min,
    );
    let stop = widgets::tool(
        ui,
        centered(area.right_center() - vec2(16., 0.), 30.),
        "stop",
        t("取消操作", "Cancel operation"),
        Tone::Tab,
        job.can_cancel(),
    );
    let row = widgets::slot(ui, 6.);
    widgets::progress(
        ui,
        "override-progress",
        row,
        (progress.total > 0).then(|| progress.done as f32 / progress.total as f32),
    );
    stop
}

fn result_row(ui: &Ui, row: Rect, index: usize, report: &Report, ranks: &[usize]) -> bool {
    let conflict = &report.conflicts[index];
    let asset = &conflict.asset;
    let name = |source: usize| {
        report.packs[conflict.sources[source].pack]
            .entry
            .name
            .as_str()
    };
    let winner = conflict.winner(ranks);
    let tip = format!(
        "{}\n{}",
        asset.id,
        t(
            "查看来源链与内容对比",
            "Inspect sources and compare contents"
        )
    );
    let response = hit(ui, row, ("overlap", index), &tip);
    design::row_highlight(
        ui,
        response.id,
        row,
        response.hovered() || response.has_focus(),
        HOVER,
    );
    let changed = winner.is_some_and(|index| index != 0);
    let color = if changed {
        MINT
    } else if winner.is_none() {
        AMBER
    } else {
        MUTED
    };
    glyph(
        ui,
        asset.category.icon(),
        centered(row.left_center() + vec2(17., 0.), 19.),
        color,
    );
    let body = row
        .with_min_x(row.left() + 36.)
        .with_max_x(row.right() - 52.);
    widgets::path_line(ui, body.with_max_y(body.center().y), &asset.id, 14., TEXT);
    let pair = body.with_min_y(body.center().y - 3.);
    match winner {
        None => {
            line(
                ui,
                pair,
                t(
                    "跨命名空间 · 顺序由游戏决定",
                    "Cross-namespace · game decides",
                ),
                13.,
                false,
                AMBER,
                Align::Min,
            );
        }
        Some(0) => {
            widgets::path_line(ui, pair, name(0), 13., MUTED);
        }
        Some(next) => {
            widgets::path_line(
                ui,
                pair.with_max_x(pair.center().x - 11.),
                name(0),
                13.,
                MUTED,
            );
            glyph(ui, "forward", centered(pair.center(), 14.), MINT);
            widgets::path_line(
                ui,
                pair.with_min_x(pair.center().x + 11.),
                name(next),
                13.,
                MINT,
            );
        }
    }
    line(
        ui,
        row.with_min_x(body.right()).with_max_x(row.right() - 20.),
        &conflict.sources.len().to_string(),
        13.,
        false,
        MUTED,
        Align::Center,
    );
    glyph(
        ui,
        "tree-right",
        centered(row.right_center() - vec2(10., 0.), 14.),
        MUTED,
    );
    response.clicked()
}

struct Detail {
    index: usize,
    compare: Option<usize>,
    pair: Option<[usize; 2]>,
    loading: Option<Task<Vec<Sample>>>,
    samples: Vec<(String, Option<TextureHandle>)>,
}

impl Detail {
    fn new(index: usize) -> Self {
        Self {
            index,
            compare: None,
            pair: None,
            loading: None,
            samples: Vec::new(),
        }
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        item: &Instance,
        kind: Kind,
        report: &Arc<Report>,
        ranks: &[usize],
    ) {
        let conflict = &report.conflicts[self.index];
        let winner = conflict.winner(ranks);
        let mut order: Vec<usize> = (0..conflict.sources.len()).collect();
        order.sort_by_key(|&source| ranks[conflict.sources[source].pack]);
        // 来源没有变化时默认对比最接近的被覆盖层；点选下方任意其他来源即可替换右侧样本。
        let other = self
            .compare
            .unwrap_or_else(|| if order[0] == 0 { order[1] } else { order[0] });
        let pair = [0, other];
        if self.pair != Some(pair) {
            self.samples.clear();
            self.pair = Some(pair);
            let index = self.index;
            let item = item.clone();
            let report = report.clone();
            self.loading = Some(Task::start(
                ui.ctx(),
                t("读取资源样本", "Reading samples"),
                move |job| {
                    let asset = &report.conflicts[index];
                    let mut samples = Vec::new();
                    for position in pair {
                        job.check()?;
                        let source = &asset.sources[position];
                        let sample = report.packs[source.pack]
                            .sample(&item, kind, source, asset.asset.category, job)
                            .unwrap_or_else(|error| Sample {
                                text: error.to_string(),
                                image: None,
                            });
                        samples.push(sample);
                    }
                    job.check()?;
                    Ok(samples)
                },
            ));
        }
        if let Some(result) = Task::take(&mut self.loading) {
            match result {
                Ok(samples) => {
                    self.samples = samples
                        .into_iter()
                        .map(|sample| {
                            let texture = sample.image.map(|image| {
                                ui.ctx()
                                    .load_texture("资源样本", image, TextureOptions::NEAREST)
                            });
                            (sample.text, texture)
                        })
                        .collect();
                }
                Err(error) => self.samples = vec![(error.to_string(), None)],
            }
        }
        ScrollArea::vertical()
            .id_salt(("override-detail", self.index))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(6.);
                if winner.is_none() {
                    ui.colored_label(
                        AMBER,
                        t(
                            "不同命名空间的同名键仅作对比，不推断最终来源。",
                            "Cross-namespace keys: comparison only; the winner is unknown.",
                        ),
                    );
                }
                let height = if conflict.asset.category == Category::Texture {
                    163.
                } else {
                    114.
                };
                let split = ui.available_width() >= 360.;
                let cards = widgets::slot(ui, if split { height } else { height * 2. + 6. });
                for (column, position) in pair.into_iter().enumerate() {
                    let card = if split {
                        let width = (cards.width() - 6.) * 0.5;
                        rect(
                            cards.left() + column as f32 * (width + 6.),
                            cards.top(),
                            width,
                            height,
                        )
                    } else {
                        rect(
                            cards.left(),
                            cards.top() + column as f32 * (height + 6.),
                            cards.width(),
                            height,
                        )
                    };
                    let label = match (column, winner) {
                        (_, None) => t("样本", "Sample"),
                        (0, _) => t("当前", "Current"),
                        (_, Some(next)) if next == position => t("预览", "Preview"),
                        _ => t("对比", "Compare"),
                    };
                    let name = &report.packs[conflict.sources[position].pack].entry.name;
                    self.card(ui, card, column, label, name);
                }
                ui.add_space(8.);
                for position in order {
                    let source = &conflict.sources[position];
                    let pack = &report.packs[source.pack].entry.name;
                    let row = widgets::slot(ui, 50.);
                    let response = hit(
                        ui,
                        row,
                        ("asset-source", position),
                        &format!("{pack}\n{}", source.path),
                    );
                    let active = position == other;
                    design::row_highlight(
                        ui,
                        response.id,
                        row,
                        active || response.hovered(),
                        if active { design::SELECTED } else { HOVER },
                    );
                    let mut rank = row.with_max_x(row.left() + 76.);
                    if ranks[source.pack] != source.pack {
                        line(
                            ui,
                            rank.with_max_x(rank.left() + 30.),
                            &(source.pack + 1).to_string(),
                            13.,
                            false,
                            MUTED,
                            Align::Center,
                        );
                        glyph(ui, "forward", centered(rank.center(), 13.), MUTED);
                    }
                    rank.min.x += 46.;
                    line(
                        ui,
                        rank,
                        &(ranks[source.pack] + 1).to_string(),
                        14.,
                        true,
                        if Some(position) == winner {
                            MINT
                        } else {
                            MUTED
                        },
                        Align::Center,
                    );
                    let name = row.with_min_x(rank.right()).with_max_x(row.right() - 6.);
                    widgets::path_line(ui, name.with_max_y(name.center().y), pack, 14., TEXT);
                    widgets::path_line(
                        ui,
                        name.with_min_y(name.center().y - 3.),
                        &source.path,
                        12.,
                        MUTED,
                    );
                    if response.clicked() {
                        self.compare = (!active && position != 0).then_some(position);
                        ui.ctx().request_repaint();
                    }
                }
            });
    }

    fn card(&self, ui: &mut Ui, card: Rect, column: usize, label: &str, name: &str) {
        ui.painter().rect_filled(card, design::CORNER_RADIUS, PANEL);
        let inner = card.shrink(7.);
        let title = format!("{label}  ·  {name}");
        widgets::path_line(ui, inner.with_max_y(inner.top() + 22.), &title, 13., MINT);
        let body = inner.with_min_y(inner.top() + 25.);
        let Some((text, texture)) = self.samples.get(column) else {
            if self.loading.is_some() {
                ui.put(centered(body.center(), 20.), Spinner::new().color(MINT));
            }
            return;
        };
        if let Some(texture) = texture {
            let photo = body.with_max_y(body.bottom() - 20.);
            let size = texture.size_vec2();
            let fit = (photo.width() / size.x).min(photo.height() / size.y);
            let image = Rect::from_center_size(photo.center(), size * fit);
            Image::new((texture.id(), image.size())).paint_at(ui, image);
            line(
                ui,
                body.with_min_y(photo.bottom()),
                text,
                12.,
                false,
                MUTED,
                Align::Center,
            );
        } else {
            // 大模型或长翻译在卡片中按宽度换行并裁切；悬浮可看受限原文，不撑破相邻列。
            let galley =
                ui.painter()
                    .layout(text.clone(), design::face(13., false), TEXT, body.width());
            ui.painter()
                .with_clip_rect(body.intersect(ui.clip_rect()))
                .galley(body.min, galley, TEXT);
        }
        ui.interact(card, ui.id().with(("sample", column)), Sense::hover())
            .on_hover_text(format!("{title}\n{text}"));
    }
}
