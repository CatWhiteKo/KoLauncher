//! 全局维护区。展开行只触发所选检查，收起时取消只读工作，系统回收任务交给设置管理器持有。
mod duplicates;

use super::{Dialog, Page, Settings, about, connectivity, widgets};
use crate::{
    app::Launcher,
    design::{self, Tone, *},
    io,
    java::health,
    job::Task,
    packs::storage,
};
use anyhow::Result;
use egui::*;

#[derive(Default)]
pub(super) struct Panel {
    opened: Option<usize>,
    scanning: Option<Task<storage::Report>>,
    space: Option<storage::Report>,
    // 空间页面只保留当前展开的一项。重新扫描后，不复用旧排名对应的目录。
    storage_tab: usize,
    // 重复文件扫描按需读取归档内容，独立于缓存查验；永远不能把归档传入回收清单。
    duplicates: duplicates::Panel,
    expanded: Option<usize>,
    scope: storage::Scope,
    confirm: bool,
    moved: Option<usize>,
    java_revision: u64,
    checking: Option<Task<Vec<health::Entry>>>,
    java: Option<Vec<health::Entry>>,
}
impl Panel {
    // 仅作废上一代体检任务和结果，不改变展开状态，也不干扰存储扫描或共享的远端版本清单。
    pub(super) fn sync_java(&mut self, revision: u64) {
        if self.java_revision != revision {
            // 释放接收端触发 Task 的取消逻辑，已完成但尚未消费的旧结果也不能回填。
            self.checking = None;
            self.java = None;
            self.java_revision = revision;
        }
    }

    // 命令面板直达维护页时，沿用展开行的只读扫描入口。
    pub(super) fn open_storage(&mut self) {
        self.opened = Some(0);
    }

    // 批量回收后丢弃旧的授权快照，下次立即重新计算剩余缓存。
    pub(super) fn finished(&mut self, count: Option<usize>) {
        self.space = None;
        self.expanded = None;
        self.confirm = false;
        self.moved = count;
        if count.is_none() && self.opened == Some(0) {
            self.opened = None;
        }
    }
}
fn t(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}
fn size(n: u64) -> String {
    for (divisor, suffix) in [(1 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")] {
        if n >= divisor {
            return format!("{:.1} {suffix}", n as f64 / divisor as f64);
        }
    }
    format!("{n} B")
}

/// 每行单独安排标题、数值、占比和悬停全文；窄窗口优先保证右边数值不被裁掉。
fn space_rows(ui: &mut Ui, report: &storage::Report) {
    let labels = [
        t("实例", "Instances"),
        t("受管 Java", "Managed Java"),
        t("游戏资源", "Game resources"),
        t("下载缓存", "Download cache"),
        t("日志与崩溃报告", "Logs & crashes"),
        t("快照", "Snapshots"),
        t("模组历史", "Mod history"),
    ];
    let total = report.bytes.iter().sum::<u64>();
    ui.horizontal_wrapped(|ui| {
        ui.strong(format!("{}  {}", t("已统计", "Measured"), size(total)));
        ui.colored_label(
            MUTED,
            format!("{}  {}", t("磁盘可用", "Disk free"), size(report.free)),
        );
        if report.skipped > 0 {
            ui.colored_label(
                AMBER,
                format!(
                    "{}  {}",
                    t(
                        "已跳过链接或不可读项",
                        "Skipped links or unreadable entries"
                    ),
                    report.skipped
                ),
            );
        }
    });
    for (label, n) in labels.into_iter().zip(report.bytes) {
        let row = widgets::slot(ui, 24.);
        let w = (row.width() - 110.).clamp(1., 155.);
        line(
            ui,
            rect(row.left(), row.top(), w, 24.),
            label,
            14.,
            false,
            TEXT,
            Align::Min,
        );
        let track = rect(
            row.left() + w + 5.,
            row.center().y - 2.,
            row.width() - w - 116.,
            4.,
        );
        if track.width() > 8. {
            ui.painter().rect_filled(track, CORNER_RADIUS, DIVIDER);
            if n > 0 {
                ui.painter().rect_filled(
                    Rect::from_min_size(
                        track.min,
                        vec2((track.width() * n as f32 / total as f32).max(1.), 4.),
                    ),
                    CORNER_RADIUS,
                    MINT,
                );
            }
        }
        line(
            ui,
            rect(row.right() - 104., row.top(), 104., 24.),
            &size(n),
            14.,
            false,
            MUTED,
            Align::Max,
        );
        ui.interact(row, ui.id().with(label), Sense::hover())
            .on_hover_text(format!("{label} · {n} B"));
    }
}

/// 实例按占用量降序排列。展开栏直接打开对应目录，目录变化时返回错误而不重建目录。
fn instance_rows(
    ui: &mut Ui,
    report: &storage::Report,
    expanded: &mut Option<usize>,
    app: &Launcher,
) -> Result<()> {
    let labels = [
        t("模组", "Mods"),
        t("存档", "Worlds"),
        t("资源包", "Resource packs"),
        t("光影包", "Shaders"),
        t("截图", "Screenshots"),
        t("游戏日志", "Game logs"),
        t("崩溃报告", "Crash reports"),
        t("配置", "Configuration"),
        t("其他文件", "Other files"),
    ];
    let Some(largest) = report.instances.first() else {
        ui.colored_label(MUTED, t("暂无可统计的实例", "No instances to measure"));
        return Ok(());
    };
    for (index, usage) in report.instances.iter().enumerate() {
        let row = widgets::slot(ui, 42.);
        let item = &usage.item;
        let response = hit(
            ui,
            row,
            ("instance-space", &item.id),
            &format!(
                "{} · {}\n{}",
                item.label(),
                item.version,
                item.path.display()
            ),
        );
        if response.clicked() {
            *expanded = (*expanded != Some(index)).then_some(index);
            ui.ctx().request_repaint();
        }
        let open = *expanded == Some(index);
        row_highlight(
            ui,
            response.id,
            row,
            response.hovered() || response.has_focus(),
            HOVER,
        );
        glyph(
            ui,
            if open { "up" } else { "down" },
            centered(row.left_center() + vec2(14., -2.), 16.),
            MINT,
        );
        // 固定数值列，标题按可用宽度截断，进度轨道表示相对最大实例的占比。
        let left = row.left() + 32.;
        let width = (row.width() - 142.).max(1.);
        line(
            ui,
            rect(left, row.top(), width, 34.),
            item.label(),
            15.,
            true,
            TEXT,
            Align::Min,
        );
        line(
            ui,
            rect(row.right() - 106., row.top(), 100., 34.),
            &size(usage.total),
            14.,
            true,
            TEXT,
            Align::Max,
        );
        let track = rect(left, row.bottom() - 6., (row.width() - 38.).max(1.), 3.);
        ui.painter().rect_filled(track, CORNER_RADIUS, DIVIDER);
        if usage.total > 0 {
            let end = left + track.width() * usage.total as f32 / largest.total as f32;
            ui.painter()
                .rect_filled(track.with_max_x(end), CORNER_RADIUS, MINT);
        }
        if !open {
            continue;
        }
        // 仅展开有内容的分类。“其他”对应整个实例的根目录，不根据显示名称拼接路径。
        let mut parts = std::array::from_fn::<_, 9, _>(|i| i);
        parts.sort_by_key(|&part| std::cmp::Reverse(usage.parts[part]));
        for part in parts {
            let bytes = usage.parts[part];
            if bytes == 0 {
                continue;
            }
            let row = widgets::slot(ui, 30.);
            let area = row.with_min_x(row.left() + 24.);
            let label = labels[part];
            let tip = if part + 1 == labels.len() {
                t("打开实例目录", "Open instance folder")
            } else {
                t("打开目录", "Open folder")
            };
            let link = hit(
                ui,
                area,
                ("instance-folder", &item.id, part),
                &format!("{label} · {bytes} B · {tip}"),
            );
            row_highlight(ui, link.id, area, link.hovered() || link.has_focus(), HOVER);
            glyph(
                ui,
                "folder",
                centered(area.left_center() + vec2(14., 0.), 16.),
                if link.hovered() { MINT } else { MUTED },
            );
            line(
                ui,
                rect(
                    area.left() + 30.,
                    area.top(),
                    (area.width() - 140.).max(1.),
                    30.,
                ),
                label,
                14.,
                false,
                TEXT,
                Align::Min,
            );
            line(
                ui,
                rect(area.right() - 106., area.top(), 100., 30.),
                &size(bytes),
                14.,
                false,
                MUTED,
                Align::Max,
            );
            if link.clicked() {
                usage.open(&app.lib.root, part)?;
            }
        }
    }
    Ok(())
}

/// 预览严格引用后台核验过的同一批文件。列表按大小排列，文件名为内容摘要，悬停可查看完整编号。
fn preview_rows(ui: &mut Ui, report: &storage::Report) {
    ScrollArea::vertical()
        .id_salt(("cache-preview", report.scope() as usize))
        .max_height((ui.ctx().content_rect().height() * 0.28).clamp(64., 226.))
        .show_rows(ui, 24., report.count(), |ui, range| {
            for index in range {
                let (name, bytes, days) = report.preview(index);
                let row = widgets::slot(ui, 24.);
                let age = days
                    .map(|days| {
                        if crate::locale::english() {
                            format!("{days} d ago")
                        } else {
                            format!("{days} 天前")
                        }
                    })
                    .unwrap_or_default();
                let age_width = if row.width() >= 310. { 99. } else { 0. };
                let name_area = row.with_max_x(row.right() - 104. - age_width);
                widgets::path_line(ui, name_area, name, 13., MUTED);
                if age_width > 0. {
                    line(
                        ui,
                        rect(name_area.right(), row.top(), age_width, 24.),
                        &age,
                        13.,
                        false,
                        MUTED,
                        Align::Max,
                    );
                }
                line(
                    ui,
                    rect(row.right() - 100., row.top(), 100., 24.),
                    &size(bytes),
                    13.,
                    false,
                    TEXT,
                    Align::Max,
                );
                ui.interact(row, ui.id().with(index), Sense::hover())
                    .on_hover_text(format!(
                        "{name}\n{}  {age}  ·  {bytes} B",
                        t("修改时间", "Modified")
                    ));
            }
        });
}

fn storage_ui(ui: &mut Ui, settings: &mut Settings, p: &mut Panel, app: &Launcher) -> Result<()> {
    if let Some(task) = &settings.cleaning {
        let s = task.job.snapshot();
        ui.label(format!(
            "{} {}/{}",
            t("正在回收", "Recycling"),
            s.done,
            s.total
        ));
        return Ok(());
    }
    // 共享期间隐藏刷新与切换入口。收起维护区仍可通过 Task 的取消开关停止后续区间。
    if p.duplicates.applying() {
        return p.duplicates.show(ui, app);
    }
    // 先展示导航，不让重复文件分析等待完整缓存和存档目录的遍历。
    let mut refresh = false;
    ui.horizontal_wrapped(|ui| {
        for (index, title) in [
            t("概览", "Overview"),
            t("实例明细", "Instances"),
            t("缓存清理", "Cache cleanup"),
            t("重复文件", "Duplicates"),
        ]
        .into_iter()
        .enumerate()
        {
            widgets::choice(ui, &mut p.storage_tab, index, title, None);
        }
        refresh = design::icon(ui, "refresh", t("重新统计", "Rescan")).clicked();
    });
    if refresh {
        p.duplicates = duplicates::Panel::default();
        p.scanning = None;
        p.space = None;
        p.expanded = None;
        p.moved = None;
        p.confirm = false;
        ui.ctx().request_repaint();
        return Ok(());
    }
    if p.storage_tab == 3 {
        p.confirm = false;
        p.scanning = None;
        p.duplicates.show(ui, app)?;
        if p.duplicates.applying() {
            // 逻辑文件大小不会变化，但概览中的磁盘剩余空间需要在下次打开时重新读取。
            p.space = None;
            p.expanded = None;
        }
        return Ok(());
    }
    p.duplicates.leave();
    if let Some(result) = Task::take(&mut p.scanning) {
        // 重新统计或回收结束后继续使用用户选择的范围，防止下一次操作意外扩大到全部文件。
        let mut report = result?;
        if report.scope() != p.scope {
            report.select(p.scope);
        }
        p.space = Some(report);
    }
    let Some(report) = &mut p.space else {
        if p.scanning.is_none() {
            let root = app.lib.root.clone();
            let instances = app.lib.instances.clone();
            let mut java = crate::library::folders::active(&root).java;
            if java.as_os_str().is_empty() {
                java = io::launcher_dir()?.join("java");
            }
            p.scanning = Some(Task::start(
                ui.ctx(),
                "正在统计存储空间",
                move |job| storage::scan(&root, &java, instances, job),
            ));
        }
        return Ok(pending(
            ui,
            t(
                "统计空间并核对下载摘要…",
                "Measuring files and verifying hashes…",
            ),
        ));
    };
    match p.storage_tab {
        0 => return Ok(space_rows(ui, report)),
        1 => return instance_rows(ui, report, &mut p.expanded, app),
        _ => {}
    }

    use storage::Scope;
    let mut scope = report.scope();
    let scopes = [
        (Scope::All, t("全部", "All")),
        (Scope::Large, t("至少 100 MiB", "100 MiB or more")),
        (Scope::Month, t("30 天未修改", "Unchanged 30 days")),
        (Scope::Quarter, t("90 天未修改", "Unchanged 90 days")),
    ];
    ui.horizontal_wrapped(|ui| {
        for (value, title) in scopes {
            widgets::choice(ui, &mut scope, value, title, None);
        }
    });
    if scope != report.scope() {
        report.select(scope);
        p.scope = scope;
        p.confirm = false;
    }
    let busy = app.cache_busy();
    ui.horizontal_wrapped(|ui| {
        if let Some(count) = p.moved {
            ui.colored_label(MINT, format!("{} {count}", t("已移到回收站", "Recycled")));
        }
        ui.colored_label(
            MUTED,
            format!(
                "{}  {} · {} {}",
                t("可回收的已核验缓存", "Verified cache"),
                size(report.eligible),
                report.count(),
                t("项", "files")
            ),
        );
        let row = ui.allocate_exact_size(vec2(32., 32.), Sense::hover()).0;
        if widgets::tool(
            ui,
            row,
            "trash",
            if busy {
                t("请先结束下载或预览", "Finish downloads and previews first")
            } else {
                t("回收下载缓存", "Recycle downloads")
            },
            Tone::Tab,
            report.count() > 0 && !busy,
        ) {
            p.confirm = true;
        }
    });
    if report.count() > 0 {
        preview_rows(ui, report);
    }
    if p.confirm {
        // 遮罩、Esc 和取消均撤销授权。二次检查当前占用后才把原始快照交给后台。
        let mut accept = false;
        let mut cancel = false;
        let result = Modal::new(Id::new("verified-cache-confirm"))
            .frame(Frame::window(&ui.ctx().style()).fill(PANEL).inner_margin(20))
            .show(ui.ctx(), |ui| {
                ui.set_width((ui.ctx().content_rect().width() - 82.).clamp(210., 410.));
                ui.heading(t("将已核验的下载缓存移到回收站？", "Recycle verified downloads?"));
                let label = scopes.iter().find(|(value, _)| *value == scope).expect("当前筛选项").1;
                ui.label(format!("data/pack-cache  ·  {label}  ·  {} {}  ·  {}", report.count(), t("项", "files"), size(report.eligible)));
                ui.colored_label(
                    MUTED,
                    t("再次安装可能需要重新下载或手动补齐。清空系统回收站后才会释放磁盘空间。",
                      "Reinstallation may require another download or manual import. Space is freed when the system bin is emptied."),
                );
                ui.horizontal_wrapped(|ui| {
                    cancel = design::button(ui, "", t("取消", "Cancel"), false).clicked();
                    accept = ui.add_enabled_ui(!busy, |ui| design::button(ui, "trash", t("移到回收站", "Recycle"), true)).inner.clicked();
                });
            });
        if cancel || result.should_close() || busy {
            p.confirm = false;
        } else if accept {
            p.confirm = false;
            let plan = p.space.take().expect("回收确认必须持有原始清单");
            let root = app.lib.root.clone();
            settings.cleaning = Some(Task::start(ui.ctx(), "回收缓存", move |job| {
                storage::recycle(&root, plan, job)
            }));
        }
    }
    Ok(())
}

/// 服务诊断独立于维护页。打开服务页不会自动向外发送请求，展开时才开始检查。
#[derive(Default)]
pub(super) struct Services {
    opened: bool,
    testing: Option<Task<connectivity::Report>>,
    network: Option<connectivity::Report>,
}

pub(super) fn network_ui(ui: &mut Ui, p: &mut Services) -> Result<()> {
    if about::entry(
        ui,
        "globe",
        t("网络诊断", "Network diagnostics"),
        t(
            "检查启动器服务、DNS 与代理配置",
            "Check launcher services, DNS and proxy settings",
        ),
        if p.opened { "up" } else { "down" },
        true,
    ) {
        *p = Services {
            opened: !p.opened,
            ..Default::default()
        };
        ui.ctx().request_repaint();
    }
    if !p.opened {
        return Ok(());
    }
    if let Some(result) = Task::take(&mut p.testing) {
        // 检查失败时收起，避免重绘循环自动重试。
        if result.is_err() {
            p.opened = false;
        }
        p.network = Some(result?);
    }
    let Some(report) = &p.network else {
        if p.testing.is_none() {
            p.testing = Some(Task::start(ui.ctx(), "网络诊断", connectivity::check));
        }
        return Ok(pending(
            ui,
            t(
                "检查固定服务的 DNS 和 HTTPS…",
                "Checking service DNS and HTTPS…",
            ),
        ));
    };
    ui.horizontal_wrapped(|ui| {
        for (label, flag) in [
            (t("环境代理", "Proxy variables"), Some(report.env)),
            ("NO_PROXY", Some(report.bypass)),
            (t("系统代理或 PAC", "System proxy or PAC"), report.system),
        ] {
            if let Some(enabled) = flag {
                ui.colored_label(
                    MUTED,
                    format!(
                        "{label} · {}",
                        if enabled {
                            t("已配置", "Set")
                        } else {
                            t("未配置", "Not set")
                        }
                    ),
                );
            }
        }
    });
    for s in &report.services {
        ui.horizontal_wrapped(|ui| {
            ui.add_sized([95., 22.], Label::new(RichText::new(s.name).strong()))
                .on_hover_text(&s.host);
            ui.colored_label(
                if s.dns.is_some() { MINT } else { ERROR },
                format!(
                    "DNS  {}",
                    s.dns
                        .map(|ms| format!("{ms} ms"))
                        .unwrap_or_else(|| t("失败", "Failed").into())
                ),
            );
            let status = s
                .status
                .map(|code| format!("HTTP {code}"))
                .unwrap_or_else(|| {
                    if s.timeout {
                        t("连接超时", "Timed out")
                    } else {
                        t("连接失败", "Failed")
                    }
                    .into()
                });
            ui.colored_label(
                match s.status {
                    None => ERROR,
                    Some(400..) => AMBER,
                    _ => MINT,
                },
                format!("HTTPS  {} ms · {status}", s.elapsed),
            );
        });
    }
    ui.colored_label(
        MUTED,
        t(
            "匿名 HEAD 请求收到 401、403 或 405 也表示已连接到服务。",
            "HTTP 401, 403 and 405 also indicate a response to anonymous HEAD requests.",
        ),
    );
    Ok(())
}

fn java_ui(
    ui: &mut Ui,
    p: &mut Panel,
    settings: &mut Settings,
    app: &Launcher,
) -> Result<Option<u32>> {
    // 逐窗绘制时窗口列表暂时移出了 Settings。手动复核或重扫也可能更新代数，须先对齐再接收结果。
    p.sync_java(settings.java_revision());
    if let Some(result) = Task::take(&mut p.checking) {
        p.java = Some(result?);
    }
    let Some(rows) = &p.java else {
        if p.checking.is_none() {
            let paths = app.lib.locations();
            let receipts = app.lib.java_receipts();
            p.checking = Some(Task::start(ui.ctx(), "Java 体检", move |job| {
                health::scan(paths, receipts, job)
            }));
        }
        pending(
            ui,
            t("核验 Java 安装与启动能力…", "Checking Java installations…"),
        );
        return Ok(None);
    };
    if rows.is_empty() {
        ui.colored_label(
            MUTED,
            t(
                "没有找到系统或受管 Java。",
                "No system or managed Java found.",
            ),
        );
    }
    let mut selected = None;
    for row in rows {
        ui.push_id(&row.path, |ui| {
            let path = row.path.to_string_lossy();
            ui.horizontal_wrapped(|ui| {
                match &row.status {
                    health::Status::Probed(runtime) => {
                        ui.strong(format!(
                            "Java {} · {} · {}",
                            runtime.version, runtime.vendor, runtime.arch
                        ));
                        if row.duplicate {
                            ui.colored_label(AMBER, t("同版本副本", "Duplicate version"));
                        }
                        if !runtime.compatible(0) {
                            ui.colored_label(AMBER, t("不兼容", "Incompatible"));
                        }
                    }
                    health::Status::Unverified { build, reason, .. } => {
                        // 仅展示静态构建标识，不能把来源异常误报为运行失败或伪造 JVM 自报信息。
                        ui.strong(format!("Java {build}"));
                        ui.colored_label(AMBER, t("来源无法验证", "Unverified source"))
                            .on_hover_ui(|ui| {
                                ui.label(reason.as_str());
                                ui.label(t(
                                    "未执行此 Java，不能回收。仅按发行信息检查更新。",
                                    "Not run or eligible for removal. Updates use release metadata only.",
                                ));
                            });
                    }
                    health::Status::Failed(message) => {
                        ui.colored_label(
                            ERROR,
                            t("损坏、缺失或无法启动", "Missing, damaged or unable to run"),
                        )
                        .on_hover_text(message);
                    }
                }
                // 查询和展示使用同一套资格判断；点进下载页以后仍须明确选择版本。
                if let Some(major) = row.update_major() {
                    let catalog = settings.catalogs.entry(major).or_default();
                    if catalog.loading.is_some() {
                        ui.spinner();
                    } else if !catalog.error.is_empty() {
                        ui.colored_label(ERROR, t("检查失败", "Check failed"))
                            .on_hover_text(&catalog.error);
                    } else if let Some(latest) = catalog.entries.first() {
                        if health::newer(row, latest) {
                            if ui
                                .link(format!("{} {}", t("查看新版", "View update"), latest.id()))
                                .clicked()
                            {
                                selected = Some(major);
                            }
                        } else {
                            ui.colored_label(MUTED, t("未发现更高版本", "No newer release found"));
                        }
                    } else if catalog.loaded {
                        ui.colored_label(MUTED, t("无对应构建", "No builds"));
                    }
                }
            });
            let area = widgets::slot(ui, 19.);
            widgets::path_line(ui, area, &path, 13., MUTED);
            ui.interact(area, ui.id().with("path"), Sense::hover())
                .on_hover_text(path.as_ref());
        });
    }
    let majors = rows
        .iter()
        .filter_map(health::Entry::update_major)
        .collect::<std::collections::BTreeSet<_>>();
    if !majors.is_empty()
        && design::button(
            ui,
            "update",
            t("检查运行时更新", "Check runtime updates"),
            false,
        )
        .on_hover_text(t(
            "按主版本查询 Azul Zulu 构建",
            "Query Azul Zulu releases by major version",
        ))
        .clicked()
    {
        for major in majors {
            settings.load_catalog(app, major, true);
        }
    }
    Ok(selected)
}

#[test]
fn java_change_discards_health_scan_and_cache() {
    // 两个窗口分别模拟已缓存和等待结果的状态。空任务不读取本机 Java，完成先后不影响断言。
    let mut settings = Settings::default();
    let mut cached = Dialog::default();
    cached.maintenance.opened = Some(1);
    cached.maintenance.java = Some(Vec::new());
    let mut scanning = Dialog::default();
    let task = Task::start(&egui::Context::default(), "模拟体检", |_| Ok(Vec::new()));
    let job = task.job.clone();
    scanning.maintenance.checking = Some(task);
    settings.dialogs = vec![cached, scanning];

    // 走安装和移除共用的路径变更入口，既要取消旧任务，又要保留维护页的展开位置。
    settings.changed(std::path::Path::new("mock-java"));
    assert!(job.cancelled());
    assert!(settings.dialogs[1].maintenance.checking.is_none());
    assert!(settings.dialogs[0].maintenance.java.is_none());
    assert_eq!(settings.dialogs[0].maintenance.opened, Some(1));
}

fn pending(ui: &mut Ui, label: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.spinner();
        ui.label(label);
    });
}

pub(super) fn show(
    ui: &mut Ui,
    settings: &mut Settings,
    dialog: &mut Dialog,
    app: &Launcher,
) -> Result<()> {
    let p = &mut dialog.maintenance;
    for (index, (icon, title, detail)) in [
        (
            "folder",
            t("存储空间", "Storage"),
            t(
                "查看实例占用，分析重复文件并回收已核验的缓存",
                "Inspect instances, find duplicates and recycle verified downloads",
            ),
        ),
        (
            "java",
            t("Java 体检", "Java health"),
            t(
                "检查重复、损坏的运行时及可用更新",
                "Find duplicate or damaged runtimes and check for updates",
            ),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let open = p.opened == Some(index);
        if about::entry(
            ui,
            icon,
            title,
            detail,
            if open { "up" } else { "down" },
            true,
        ) {
            *p = Panel {
                opened: (!open).then_some(index),
                ..Default::default()
            };
            ui.ctx().request_repaint();
        }
        if p.opened != Some(index) {
            continue;
        }
        let shown = ui
            .indent(("maintenance", index), |ui| -> Result<()> {
                match index {
                    0 => storage_ui(ui, settings, p, app)?,
                    _ => {
                        if let Some(major) = java_ui(ui, p, settings, app)? {
                            dialog.major = major;
                            dialog.page = Page::Java;
                            dialog.downloads = true;
                            dialog.filter.clear();
                            ui.ctx().request_repaint();
                        }
                    }
                }
                ui.add_space(8.);
                Ok(())
            })
            .inner;
        if let Err(error) = shown {
            p.opened = None;
            return Err(error);
        }
    }
    Ok(())
}
