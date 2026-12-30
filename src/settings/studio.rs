//! 全局工具台。文件任务和服务端由 Launcher 持有；关窗后照常收尾，界面只展示快照。
mod appearance;
mod compare;
mod launches;
mod migration;
mod server;
mod sync;
pub(crate) use sync::automatic;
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
    // 多文件阶段按完成数，单个大文件按实际传输字节绘制，未声明长度的安装器仍保留活动进度。
    let details = task.job.install_details();
    let mut fraction = (progress.total > 0).then(|| progress.done as f32 / progress.total as f32);
    if let Some(details) = &details
        && let [file] = details.active.as_slice()
        && file.size > 0
        && fraction.is_none()
    {
        fraction = Some((file.received as f32 / file.size as f32).min(1.));
    }
    let area = widgets::slot(ui, 4.);
    widgets::progress(ui, "studio-progress", area, fraction);
    if let Some(details) = details
        && !details.active.is_empty()
    {
        // 工作线程仅修改传输计数，限频重绘使慢速下载也能看见速度变化。
        let now = std::time::Instant::now();
        let speed: u64 = details
            .active
            .iter()
            .filter_map(|file| file.speed(now))
            .sum();
        let mut label = match details.active.as_slice() {
            [file] if file.size > 0 && progress.total == 0 => {
                format!("{} / {}", size(file.received), size(file.size))
            }
            _ => format!(
                "{}  {}",
                t("已下载", "Downloaded"),
                size(details.downloaded())
            ),
        };
        if speed > 0 {
            label.push_str(&format!("   ·   {}/s", size(speed)));
        }
        clipped(ui, &label);
        ui.ctx().request_repaint_after(Duration::from_millis(240));
    }
}
/// 首页和命令面板进入同一份统计，分别定位到所选月份或最近的启动趋势。
pub(crate) enum ActivityTarget {
    Calendar(Option<jiff::civil::Date>),
    Performance,
}

#[derive(Default)]
pub(crate) struct Studio {
    tab: usize,
    appearance: appearance::Panel,
    // 对比任务持有两端的独立选择，不能随首页当前实例切换而改变方向。
    compare: compare::Panel,
    // 交回主窗口刷新已打开的文件列表。接收时再次排除同名替换。
    pub(crate) compared: Option<(Instance, Vec<packs::Kind>)>,
    migration: migration::Panel,
    sync: sync::Panel,
    server: server::Panel,
    catalog: saves::Catalog,
    // 世界窗口可从任一实例或全部世界打开，写入取消与退出等待由主任务统一管理。
    pub(super) edits: saves::Edits,
}
impl Studio {
    // “全部世界”不属于任一实例设置窗口，主程序退出时必须单独查询。
    pub(crate) fn pending_blocks(&self) -> bool {
        self.catalog.pending_blocks()
    }

    // 临时筛选对应实例，不改变实例库选择。只有明确点击入口时才要求滚动到指定区段。
    pub(crate) fn open_activity(&mut self, uuid: &str, target: ActivityTarget) {
        self.tab = 0;
        self.appearance.selected = uuid.to_owned();
        self.appearance.reveal = Some(target);
    }

    /// 全部世界排在存档同步后面，命令面板与工具栏共用相同的页签顺序。
    pub(crate) fn open_worlds(&mut self) {
        self.tab = 3;
    }

    /// 重返主导航时将上次选中的条目滚回可见区域，运行状态与创建草稿由同一个面板保管。
    pub(crate) fn reveal_server(&mut self) {
        self.server.reveal();
    }

    /// 世界页只进入实例开服审核。先核对并发任务和草稿，避免失败后收走用户正在编辑的世界。
    pub(crate) fn host_world(
        &mut self,
        ctx: &Context,
        lib: &mut Library,
        settings: &mut super::Settings,
        item: Instance,
        world: saves::ServerWorld,
    ) -> Result<()> {
        lib.ensure_server_java_idle()?;
        ensure!(
            !settings.active() && self.server.job().is_none() && self.migration.job().is_none()
                && self.compare.job().is_none()
                && self.sync.job().is_none() && self.catalog.job().is_none() && self.edits.job().is_none(),
            "{}", t("请等待当前文件任务完成。", "Wait for the current file operation to finish.")
        );
        ensure!(!item.sleeping() && lib.instance(&item.id) == Some(&item), "开服源实例已变化。");
        // 离页沿用原设置页的方块编辑草稿保护；成功后才交出读取任务的实例占用权。
        settings.leave_page(lib)?;
        self.server.host_world(ctx, lib, item, world);
        Ok(())
    }

    /// 联机页按登记 ID 选择房源，切换工作台页签或改名不会改变选择对应的服务端。
    pub(crate) fn room_servers(&self, lib: &Library) -> Vec<(String, String, u16, std::time::Instant)> {
        self.server.room_servers(lib)
    }

    /// 仅服务端页接管拖放。选择目录或现有入口都不触发启动。
    pub(crate) fn import_server(&mut self, ctx: &Context, path: PathBuf) -> Result<()> {
        self.server.import(ctx, path, None)
    }

    /// 主页独立显示服务端工作区，文件操作仍与后台迁移、同步和存档任务互斥。
    pub(crate) fn servers(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        lib: &mut Library,
        busy: bool,
        java: crate::app::ServerJava,
    ) -> Result<()> {
        let busy = busy || self.migration.job().is_some() || self.compare.job().is_some()
            || self.sync.job().is_some() || self.catalog.job().is_some() || self.edits.job().is_some();
        self.server.show(ui, area, lib, busy, java)
    }

    pub(crate) fn new(ctx: &Context, lib: &Library) -> Self {
        Self {
            appearance: appearance::Panel::new(ctx, lib),
            ..Default::default()
        }
    }
    pub(crate) fn finish_frame(&mut self) {
        self.sync.finish_frame();
        self.catalog.finish_frame();
    }
    pub(crate) fn uses(&self, id: &str) -> bool {
        // 开始备份即占用两端，直到发布或回退完毕，离开工具页也不解除启动互斥。
        self.compare.uses(id) || self.sync.active(id) || self.catalog.uses(id)
            || self.edits.uses(id) || self.server.uses(id)
    }
    pub(crate) fn running(&self) -> bool {
        self.server.running()
    }
    /// 只锁定运行与创建，不把浏览、导入、备份和只读预览误判为 Java 占用。
    pub(crate) fn server_uses_java(&self) -> bool {
        self.server.uses_java()
    }
    // 游戏结束时的自动退出不能中止正在进行的迁移、同步、备份或服务端。
    pub(crate) fn busy(&self) -> bool {
        self.running()
            || self.server.job().is_some()
            || self.compare.job().is_some()
            || self.migration.job().is_some()
            || self.sync.job().is_some()
            || self.catalog.job().is_some() || self.edits.job().is_some()
    }
    pub(crate) fn cancel_work(&self) -> bool {
        // 请求退出时同时通知所有后台写入，等待暂存清理或已提交操作完成。
        let mut waiting = self.server.cancel_work();
        for job in [
            self.compare.job(),
            self.migration.job(),
            self.sync.job(),
            self.catalog.job(),
            self.edits.job(),
        ]
        .into_iter()
        .flatten()
        {
            job.cancel();
            waiting = true;
        }
        waiting
    }
    pub(crate) fn poll(&mut self, ctx: &Context, lib: &mut Library) -> Result<bool> {
        // 进程照常回收；其他工具仍在读写文件时，自动备份保持可取消的排队状态。
        let server_busy = self.compare.job().is_some() || self.migration.job().is_some() || self.sync.job().is_some()
            || self.catalog.job().is_some() || self.edits.job().is_some();
        self.server.poll(ctx, lib, server_busy)?;
        if let Some(receipt) = self.compare.poll()? {
            self.compared = Some(receipt);
        }
        self.appearance.poll(ctx, lib)?;
        self.sync.poll()?;
        self.edits.poll()?;
        self.catalog.poll()?;
        if self.migration.poll()? {
            lib.scan()?;
            return Ok(true);
        }
        Ok(false)
    }
    /// 外观设置移至启动器常规页，图片加载与主题状态仍由原来的面板统一维护。
    pub(super) fn appearance(&mut self, ui: &mut Ui, lib: &mut Library) -> Result<()> {
        self.appearance.look(ui, lib)
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        lib: &mut Library,
        busy: bool,
    ) -> Result<bool> {
        let mut pane = widgets::pane(ui, area, "studio");
        // 二级导航固定在内容滚动区外，窄屏只保留图标和悬停提示。
        let tabs = [
            ("clock", t("本机统计", "Activity")),
            ("package", t("迁移实例", "Migration")),
            ("update", t("存档同步", "World sync")),
            ("world-map", t("全部世界", "All worlds")),
            ("both-sides", t("实例对比", "Compare")),
        ];
        widgets::tabs(&mut pane, &tabs, &mut self.tab);
        // 实例读写操作与其他工具的提交互斥，已运行的独立服务端不占用来源实例。
        let file_busy = busy
            || self.compare.job().is_some()
            || self.migration.job().is_some()
            || self.sync.job().is_some()
            || self.server.job().is_some()
            || self.catalog.job().is_some() || self.edits.job().is_some();
        // 标签栏保持原位，只有选中的工具变化时才播放内容动画，后台任务进度不参与判断。
        liquid::page(&mut pane, "studio-section", self.tab);
        // 对比页只请求打开已有备份中心，实际打开弹窗留到设置页释放实例库借用之后。
        let mut backups = false;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt(("studio-page", self.tab))
            .show(&mut pane, |ui| {
                ui.set_width((ui.available_width() - 9.).max(1.));
                ui.spacing_mut().item_spacing.y = 10.;
                match self.tab {
                    0 => self.appearance.activity(ui, lib),
                    1 => self.migration.show(ui, lib),
                    2 => self.sync.show(
                        ui,
                        lib,
                        busy || self.compare.job().is_some() || self.catalog.job().is_some()
                            || self.edits.job().is_some() || self.server.job().is_some(),
                    ),
                    4 => {
                        backups = self.compare.show(ui, lib, file_busy);
                        Ok(())
                    }
                    _ => self.catalog.show(ui, lib, file_busy, &mut self.edits),
                }
            })
            .inner?;
        Ok(backups)
    }
}
