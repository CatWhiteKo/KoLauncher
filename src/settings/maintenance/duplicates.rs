//! 重复归档视图。切到此页才读取归档内容，离开时撤销未执行的确认。
//! 清单只保存在内存，收起维护页后后台最多完成当前正在处理的同内容区间。
#[cfg(target_os = "linux")]
mod linux;
mod plan;
#[cfg(windows)]
mod windows;

use super::{Launcher, Task, design, pending, size, t, widgets};
use crate::design::{
    AMBER, HOVER, MINT, MUTED, PANEL, TEXT, Tone, centered, glyph, hit, line, rect, row_highlight,
};
use anyhow::Result;
use egui::*;
use plan::{Group, Outcome, Plan};

#[derive(Default)]
pub(super) struct Panel {
    scanning: Option<Task<Plan>>,
    plan: Option<Plan>,
    expanded: Option<usize>,
    confirm: bool,
    applying: Option<Task<Outcome>>,
    outcome: Option<Outcome>,
}

/// 即使设备没有可执行目标，仍允许查看全部重复项，明确区分系统限制和扫描失败。
fn support() -> &'static str {
    #[cfg(windows)]
    return t(
        "仅支持同一 ReFS 卷上的整簇克隆。NTFS 等卷仅供分析。",
        "Only full clusters on the same ReFS volume can be shared. NTFS is analysis only.",
    );
    #[cfg(target_os = "linux")]
    return t(
        "仅尝试同卷 Btrfs 或启用 reflink 的 XFS，实际支持由内核确认。",
        "Requires Btrfs or reflink-enabled XFS on the same volume. The kernel confirms support.",
    );
    #[cfg(not(any(windows, target_os = "linux")))]
    return t(
        "此平台仅分析重复内容，未启用原地块共享。",
        "Analysis only. In-place sharing is unavailable on this platform.",
    );
}

/// 每个分组用一个固定高度的标题。勾选区域与展开区域分开，点击文件名只会查看副本。
fn group_row(ui: &mut Ui, index: usize, group: &mut Group, open: bool) -> bool {
    let row = widgets::slot(ui, 34.);
    let name = group.entries[0]
        .path()
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let details = format!(
        "{}  × {}\n{}  {}\n{}  {}",
        name,
        group.entries.len(),
        t("重复量", "Duplicate size"),
        size(group.extra),
        t("最多可节省", "Up to"),
        size(group.savings)
    );
    if group.targets > 0 {
        let mut body = widgets::pane(
            ui,
            row.with_max_x(row.left() + 28.),
            ("select-copies", index),
        );
        body.centered_and_justified(|ui| {
            ui.add(crate::design::pixel_check(&mut group.selected, ""))
                .on_hover_text(t("选择此组", "Select group"));
        });
    }
    let area = row.with_min_x(row.left() + 30.);
    let response = hit(ui, area, ("duplicate-group", index), &details);
    row_highlight(
        ui,
        response.id,
        area,
        response.hovered() || response.has_focus(),
        HOVER,
    );
    glyph(
        ui,
        if open { "up" } else { "down" },
        centered(area.left_center() + vec2(10., 0.), 14.),
        MINT,
    );
    // 右侧优先保留空间数值。极窄时将副本数移至悬浮提示，确保文件名和数值不会覆盖。
    let right = area.right();
    let count_width = if area.width() >= 250. { 56. } else { 0. };
    let amount_width = if area.width() >= 144. { 94. } else { 0. };
    let title = rect(
        area.left() + 22.,
        area.top(),
        (area.width() - 26. - amount_width - count_width).max(1.),
        area.height(),
    );
    widgets::path_line(ui, title, &name, 14., TEXT);
    if count_width > 0. {
        line(
            ui,
            rect(
                right - amount_width - count_width,
                area.top(),
                count_width - 5.,
                area.height(),
            ),
            &format!("× {}", group.entries.len()),
            13.,
            false,
            MUTED,
            Align::Max,
        );
    }
    if amount_width > 0. {
        // 薄荷色表示可共享的整块，纯分析行用灰色展示重复逻辑字节，提示内给出两项精确含义。
        let (bytes, color) = if group.targets > 0 {
            (group.savings, MINT)
        } else {
            (group.extra, MUTED)
        };
        line(
            ui,
            rect(
                right - amount_width,
                area.top(),
                amount_width,
                area.height(),
            ),
            &size(bytes),
            14.,
            true,
            color,
            Align::Max,
        );
    }
    response.clicked()
}

/// 展开后逐个显示实例和文件名，悬停可核对真实路径及当前副本将使用的源文件。
fn file_row(ui: &mut Ui, plan: &Plan, group_index: usize, index: usize) {
    let group = &plan.groups[group_index];
    let entry = &group.entries[index];
    let item = &plan.instances[entry.owner()];
    let name = entry
        .path()
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let label = format!("{}  ·  {name}", item.label());
    let row = widgets::slot(ui, 34.);
    let area = row.with_min_x(row.left() + 38.);
    let (icon, color, tip) = if let Some(i) = entry.source {
        (
            "relations",
            MINT,
            format!(
                "{}\n{}",
                t("可共享，来源", "Can share from"),
                group.entries[i].path().display()
            ),
        )
    } else if group.entries.iter().any(|e| e.source == Some(index)) {
        ("copy", TEXT, t("共享来源", "Source").to_owned())
    } else {
        (
            "inspect",
            MUTED,
            t(
                "仅分析，缺少同卷可共享副本、整块或写权限",
                "Analysis only. No eligible same-volume pair, full block or write access.",
            )
            .to_owned(),
        )
    };
    glyph(
        ui,
        icon,
        centered(area.left_center() + vec2(9., 0.), 15.),
        color,
    );
    widgets::path_line(ui, area.with_min_x(area.left() + 24.), &label, 13., MUTED);
    ui.interact(
        area,
        ui.id().with(("duplicate-member", group_index, index)),
        Sense::hover(),
    )
    .on_hover_text(format!(
        "{}\n{}\n{tip}",
        item.label(),
        entry.path().display()
    ));
}

/// 只展开一个分组，按实际行号映射到文件，避免数千个模组在每次重绘时重复排版。
fn preview(ui: &mut Ui, plan: &mut Plan, expanded: &mut Option<usize>) {
    let open = *expanded;
    let count = open.map_or(0, |i| plan.groups[i].entries.len());
    ScrollArea::vertical()
        .id_salt("duplicate-files")
        .max_height((ui.ctx().content_rect().height() * 0.34).clamp(90., 340.))
        .show_rows(ui, 34., plan.groups.len() + count, |ui, range| {
            for row in range {
                let mut index = row;
                if let Some(i) = open
                    && row > i
                {
                    if row <= i + count {
                        file_row(ui, plan, i, row - i - 1);
                        continue;
                    }
                    index -= count;
                }
                if group_row(ui, index, &mut plan.groups[index], open == Some(index)) {
                    *expanded = (open != Some(index)).then_some(index);
                    ui.ctx().request_repaint();
                }
            }
        });
}

/// 明确告知用户只共享物理块，逻辑文件继续独立。取消、Esc 和遮罩点击都撤销本次确认。
fn confirm(ui: &Ui, visible: &mut bool, targets: usize, bytes: u64) -> bool {
    let mut accept = false;
    let mut cancel = false;
    let modal = Modal::new(Id::new("archive-share-confirm"))
        .frame(Frame::window(&ui.ctx().style()).fill(PANEL).inner_margin(20))
        .show(ui.ctx(), |ui| {
            ui.set_width((ui.ctx().content_rect().width() - 82.).clamp(210., 420.));
            ui.heading(t("共享所选文件的重复数据块？", "Share identical blocks?"));
            ui.label(format!(
                "{targets} {}  ·  {} {}",
                t("个目标文件", "target files"),
                t("最多可节省", "Up to"),
                size(bytes)
            ));
            ui.colored_label(
                MUTED,
                t(
                    "文件仍可独立修改。仅使用写时复制，不创建硬链接，不删除文件。已共享的块不会再次释放空间。",
                    "Files remain independent. Copy-on-write only, with no hard links or file removal. Already shared blocks save no extra space.",
                ),
            );
            ui.horizontal_wrapped(|ui| {
                cancel = design::button(ui, "", t("取消", "Cancel"), false).clicked();
                accept = design::button(ui, "relations", t("共享数据块", "Share blocks"), true).clicked();
            });
        });
    if cancel || modal.should_close() {
        *visible = false;
        return false;
    }
    accept
}

impl Panel {
    pub(super) fn applying(&self) -> bool {
        self.applying.is_some()
    }

    /// 切换视图时取消只读扫描和确认。完成信息保留到刷新，不能对同一份快照重复授权。
    pub(super) fn leave(&mut self) {
        self.scanning = None;
        self.confirm = false;
    }

    pub(super) fn show(&mut self, ui: &mut Ui, app: &Launcher) -> Result<()> {
        if let Some(result) = Task::take(&mut self.applying) {
            self.outcome = Some(result?);
            // 完成这一帧仍在独占任务视图内，安排下一帧立即恢复标签和刷新入口。
            ui.ctx().request_repaint();
        }
        if let Some(task) = &self.applying {
            let p = task.job.snapshot();
            pending(
                ui,
                &format!(
                    "{}  {} / {}",
                    t("正在复核并共享", "Verifying and sharing"),
                    p.done,
                    p.total
                ),
            );
            ui.colored_label(
                MUTED,
                t(
                    "收起此栏将停止后续操作。",
                    "Collapse this section to stop further processing.",
                ),
            );
            return Ok(());
        }
        if let Some(result) = &self.outcome {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    MINT,
                    format!(
                        "{} {}  ·  {} {}",
                        t("已处理", "Processed"),
                        result.completed,
                        t("逻辑范围", "Logical range"),
                        size(result.bytes)
                    ),
                );
                if result.failed > 0 {
                    ui.colored_label(
                        AMBER,
                        format!("{} {}", t("未完成", "Incomplete"), result.failed),
                    );
                }
            });
            if let Some(reason) = &result.first_error {
                ui.colored_label(
                    AMBER,
                    t(
                        "文件可能发生变化、被占用或不支持共享。悬停查看首个错误。",
                        "File changed, in use or unsupported. Hover for the first error.",
                    ),
                )
                .on_hover_text(reason);
            }
            ui.colored_label(
                MUTED,
                t(
                    "实际释放量取决于原有共享情况和磁盘分配。重新扫描仍可发现内容相同的文件。",
                    "Actual savings depend on existing sharing and allocation. Scans still find identical files.",
                ),
            );
            return Ok(());
        }
        ui.colored_label(
            MUTED,
            t(
                "仅检查模组 JAR、资源包和光影包 ZIP，含已停用文件。",
                "Mod JARs and resource / shader ZIPs only, including disabled files.",
            ),
        );
        if let Some(result) = Task::take(&mut self.scanning) {
            self.plan = Some(result?);
        }
        let Some(plan) = &mut self.plan else {
            let task = self.scanning.get_or_insert_with(|| {
                let root = app.lib.root.clone();
                let items = app.lib.instances.clone();
                Task::start(ui.ctx(), "扫描重复归档", move |job| {
                    plan::scan(root, items, job)
                })
            });
            let p = task.job.snapshot();
            pending(
                ui,
                &format!("{}  {} / {}", t("扫描中", "Scanning"), p.done, p.total),
            );
            return Ok(());
        };
        ui.horizontal_wrapped(|ui| {
            if plan.groups.is_empty() {
                ui.strong(t("未发现重复归档", "No duplicate archives found"));
            } else {
                ui.strong(format!(
                    "{} {}  ·  {} {}",
                    plan.groups.len(),
                    t("组", "groups"),
                    t("重复量", "Duplicate size"),
                    size(plan.extra)
                ));
            }
            if plan.skipped > 0 {
                ui.colored_label(
                    AMBER,
                    format!(
                        "{} {}",
                        t(
                            "跳过链接、不可读或已变化项",
                            "Skipped links, unreadable or changed entries"
                        ),
                        plan.skipped
                    ),
                );
            }
        });
        ui.colored_label(MUTED, support());
        if plan.groups.is_empty() {
            return Ok(());
        }
        let eligible = plan.groups.iter().any(|g| g.targets > 0);
        if eligible {
            let mut all = plan.groups.iter().all(|g| g.targets == 0 || g.selected);
            if ui.add(crate::design::pixel_check(&mut all, t("全选可共享组", "Select eligible groups")))
                .changed()
            {
                for g in &mut plan.groups {
                    g.selected = all && g.targets > 0;
                }
            }
        } else {
            ui.colored_label(
                AMBER,
                t(
                    "可节省 0 B，未找到同卷可共享的完整数据块。",
                    "0 B eligible. No full blocks can be shared on the same volume.",
                ),
            );
        }
        preview(ui, plan, &mut self.expanded);
        if !eligible {
            return Ok(());
        }
        let (targets, bytes) = plan.selection();
        // 只给用户看到的实例授权，防止更换库、游戏启动或安装开始后沿用旧确认。
        let stale = app.lib.root != plan.root || app.lib.instances != plan.instances;
        let busy = app.cache_busy() || plan.instances.iter().any(|item| app.instance_busy(item));
        let enabled = !busy && !stale && targets > 0;
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(
                MINT,
                format!(
                    "{}  {}",
                    t("所选最多可节省", "Selection saves up to"),
                    size(bytes)
                ),
            )
            .on_hover_text(t(
                "按整块估算，原本已共享或压缩的内容可能不会释放更多空间。",
                "Full-block estimate. Shared or compressed data may save less.",
            ));
            let area = ui.allocate_exact_size(vec2(34., 34.), Sense::hover()).0;
            if widgets::tool(
                ui,
                area,
                "relations",
                t("共享重复数据块", "Share duplicate blocks"),
                Tone::Tab,
                enabled,
            ) {
                self.confirm = true;
            }
        });
        if stale {
            ui.colored_label(
                AMBER,
                t(
                    "实例列表已变化，请重新扫描。",
                    "Instances changed. Rescan first.",
                ),
            );
        } else if busy {
            ui.colored_label(
                AMBER,
                t(
                    "请先退出游戏并等待安装和下载完成。",
                    "Close games and finish installations and downloads first.",
                ),
            );
        }
        if !enabled {
            self.confirm = false;
        } else if self.confirm && confirm(ui, &mut self.confirm, targets, bytes) {
            self.confirm = false;
            let plan = self.plan.take().expect("确认共享前必须完成预览");
            self.applying = Some(Task::start(ui.ctx(), "共享重复数据块", move |job| {
                plan.apply(job)
            }));
        }
        Ok(())
    }
}
