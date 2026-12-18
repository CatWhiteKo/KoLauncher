//! 全局工具台。文件任务和服务端由 Launcher 持有；关窗后照常收尾，界面只展示快照。
mod appearance;
mod migration;
mod server;
mod sync;
use super::{saves, widgets};
use crate::{
    design::*,
    game, io,
    job::{Job, Task},
    library::{self, Instance, Library, identify_directory},
    locale::english,
    packs,
};
use anyhow::{Context as _, Result, ensure};
use egui::*;
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    time::Duration,
};

/// 中英文仅用于界面固定词条，目录名、版本与日志永远原样呈现。
fn t(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}
fn size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1 << 20 {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    } else if bytes < 1 << 30 {
        format!("{:.1} MiB", bytes as f64 / 1048576.)
    } else {
        format!("{:.2} GiB", bytes as f64 / 1073741824.)
    }
}
fn hint(ui: &mut Ui, text: impl Into<String>) {
    ui.add(Label::new(RichText::new(text).color(MUTED)).wrap());
}
fn clipped(ui: &mut Ui, value: &str) {
    ui.add(Label::new(value).truncate()).on_hover_text(value);
}

/// 文件列表使用独立的虚拟滚动，避免数万个区块文件挤出确认区。
fn files(ui: &mut Ui, rows: &[(String, u64)]) {
    ScrollArea::vertical()
        .id_salt("files")
        .max_height(170.)
        .show_rows(ui, 20., rows.len(), |ui, range| {
            for i in range {
                let (name, bytes) = &rows[i];
                let area = widgets::slot(ui, 20.);
                let path = rect(area.left(), area.top(), area.width() - 112., area.height());
                widgets::path_line(ui, path, name, 14., TEXT);
                ui.interact(path, ui.id().with(i), Sense::hover())
                    .on_hover_text(name);
                line(ui, area, &size(*bytes), 13., false, MUTED, Align::Max);
            }
        });
}
fn working<T>(ui: &mut Ui, task: &Task<T>) {
    // 已进入发布阶段就隐藏取消入口，避免误以为提交后还能撤回。
    let progress = task.job.snapshot();
    ui.horizontal(|ui| {
        if task.job.can_cancel() && icon(ui, "close", t("取消任务", "Cancel task")).clicked() {
            task.job.cancel();
        }
        clipped(ui, &progress.phase);
    });
    let area = widgets::slot(ui, 4.);
    widgets::progress(
        ui,
        "studio-progress",
        area,
        (progress.total > 0).then(|| progress.done as f32 / progress.total as f32),
    );
}
#[derive(Default)]
pub(crate) struct Studio {
    tab: usize,
    appearance: appearance::Panel,
    migration: migration::Panel,
    sync: sync::Panel,
    server: server::Panel,
}
impl Studio {
    pub(crate) fn new(ctx: &Context, lib: &Library) -> Self {
        Self {
            appearance: appearance::Panel::new(ctx, lib),
            ..Default::default()
        }
    }
    pub(crate) fn finish_frame(&mut self) {
        self.sync.finish_frame();
    }
    pub(crate) fn uses(&self, id: &str) -> bool {
        self.sync.active(id)
    }
    pub(crate) fn running(&self) -> bool {
        self.server.running()
    }
    // 游戏结束时的自动退出不能中止正在进行的迁移、同步、备份或服务端。
    pub(crate) fn busy(&self) -> bool {
        self.running()
            || self.server.job().is_some()
            || self.migration.job().is_some()
            || self.sync.job().is_some()
    }
    pub(crate) fn cancel_work(&self) -> bool {
        // 请求退出时同时通知所有后台写入，等待暂存清理或已提交操作完成。
        let mut waiting = false;
        for job in [self.server.job(), self.migration.job(), self.sync.job()]
            .into_iter()
            .flatten()
        {
            job.cancel();
            waiting = true;
        }
        waiting
    }
    pub(crate) fn poll(&mut self, ctx: &Context, lib: &mut Library) -> Result<bool> {
        self.server.poll(ctx)?;
        self.appearance.poll(ctx, lib)?;
        self.sync.poll()?;
        if self.migration.poll()? {
            lib.scan()?;
            return Ok(true);
        }
        Ok(false)
    }
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        lib: &mut Library,
        busy: bool,
    ) -> Result<()> {
        let mut pane = widgets::pane(ui, area, "studio");
        pane.add_space(10.);
        // 二级导航固定在内容滚动区外，窄屏只保留图标和悬停提示。
        let tabs = [
            ("brush", t("个性化", "Appearance")),
            ("clock", t("本机统计", "Activity")),
            ("package", t("迁移实例", "Migration")),
            ("update", t("存档同步", "World sync")),
            ("server", t("本地服务端", "Local server")),
        ];
        let row = widgets::slot(&mut pane, 36.);
        let width = row.width() / tabs.len() as f32;
        for (i, (symbol, title)) in tabs.into_iter().enumerate() {
            let cell = rect(
                row.left() + i as f32 * width,
                row.top(),
                width - 2.,
                row.height(),
            );
            let tone = if i == self.tab {
                Tone::Active
            } else {
                Tone::Tab
            };
            if btn(
                &pane,
                cell,
                symbol,
                if width < 123. && english() || width < 102. {
                    ""
                } else {
                    title
                },
                title,
                tone,
            )
            .clicked()
            {
                self.tab = i;
            }
        }
        pane.separator();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt(("studio-page", self.tab))
            .show(&mut pane, |ui| {
                ui.set_width((ui.available_width() - 9.).max(1.));
                ui.spacing_mut().item_spacing.y = 10.;
                match self.tab {
                    0 => self.appearance.look(ui, lib),
                    1 => self.appearance.activity(ui, lib),
                    2 => self.migration.show(ui, lib),
                    3 => self.sync.show(ui, lib, busy),
                    _ => self.server.show(ui, lib),
                }
            })
            .inner
    }
}
