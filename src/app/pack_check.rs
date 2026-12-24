//! 检查时只读取项目发行信息，用户选定并点击下载后，沿用既有差异确认、快照和更新事务。
use super::*;
use crate::locale::tr;

type Releases = (Value, packs::Project, Vec<packs::Release>);
pub(super) struct Check {
    // 实例库重新扫描时需要核对任务打开时的目录身份。
    pub(super) item: Instance,
    task: Option<Task<Releases>>,
    ready: Option<Releases>,
    selected: usize,
}

impl Launcher {
    pub(super) fn check_pack(&mut self, item: &Instance) {
        let target = item.clone();
        let task = Task::start(&self.ctx, tr("检查整合包更新"), move |job| {
            // 读取安装记录前确认仍为原目录。缺少来源时直接给出本机提示，禁止按名称猜测项目。
            let record = {
                let _guard = target.cover_guard()?;
                library::history::upgrade::identity(&target)
                    .context(tr("此实例缺少可核验的整合包来源。"))?
            };
            ensure!(
                target.path.join("pack-files.json").try_exists()?,
                tr("缺少原始文件清单，无法安全更新。")
            );
            let (project, versions) = packs::pack_updates(&record, job)?;
            Ok((record, project, versions))
        });
        self.sidebar.updates = Some(Check {
            item: item.clone(),
            task: Some(task),
            ready: None,
            selected: 0,
        });
    }

    pub(super) fn pack_check_dialog(&mut self, ctx: &Context) {
        let Some(mut check) = self.sidebar.updates.take() else {
            return;
        };
        if let Some(result) = Task::take(&mut check.task) {
            check.ready = self.report(result);
            if check.ready.is_none() {
                return;
            }
        }
        let mut download = false;
        let mut cancel = false;
        let modal = dialogs::modal("pack-check").show(ctx, |ui| {
            ui.set_width(446.);
            dialogs::heading(
                ui,
                "update",
                &format!("{}  ·  {}", tr("检查整合包更新"), check.item.label()),
                MINT,
            );
            if let Some((record, project, versions)) = &check.ready {
                let source = match project.source {
                    Source::CurseForge => "CurseForge",
                    Source::Modrinth => "Modrinth",
                    Source::Ftb => "FTB",
                };
                let label = format!(
                    "{source}   ·   {}   ·   {}",
                    project.name,
                    record["version"].as_str().unwrap_or_default()
                );
                ui.add(Label::new(RichText::new(&label).color(MUTED)).truncate())
                    .on_hover_text(label);
                if versions.is_empty() {
                    ui.colored_label(MINT, tr("未发现更新版本。"));
                } else {
                    ScrollArea::vertical().max_height(222.).show_rows(
                        ui,
                        42.,
                        versions.len(),
                        |ui, range| {
                            for i in range {
                                let row = &versions[i];
                                let (_, area) = ui.allocate_space(vec2(ui.available_width(), 42.));
                                let r = hit(ui, area, ("release", &row.id), &row.name);
                                row_highlight(
                                    ui,
                                    r.id,
                                    area,
                                    r.hovered() || i == check.selected,
                                    if i == check.selected { SELECTED } else { HOVER },
                                );
                                let title = rect(
                                    area.left() + 9.,
                                    area.top(),
                                    area.width() - 125.,
                                    area.height(),
                                );
                                line(
                                    ui,
                                    title,
                                    &row.name,
                                    14.,
                                    i == check.selected,
                                    TEXT,
                                    Align::Min,
                                );
                                let mc = format!("{} {}", row.mc, tr(row.channel()));
                                line(
                                    ui,
                                    rect(title.right(), area.top(), 107., area.height()),
                                    &mc,
                                    12.,
                                    false,
                                    MUTED,
                                    Align::Max,
                                );
                                if r.clicked() {
                                    check.selected = i;
                                }
                            }
                        },
                    );
                    let release = &versions[check.selected];
                    let info = format!(
                        "{}    {}    {}",
                        release.date(),
                        release.file_name(),
                        release.size().map_or_else(String::new, browser::bytes_text)
                    );
                    ui.add(Label::new(RichText::new(&info).color(MUTED)).truncate())
                        .on_hover_text(info);
                }
            } else {
                ui.spinner();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if check.ready.as_ref().is_some_and(|(_, _, v)| !v.is_empty()) {
                    download = button(ui, "download", tr("下载并预览"), true).clicked();
                }
                cancel = icon(ui, "close", tr("取消")).clicked();
            });
        });
        if cancel || modal.should_close() {
            if let Some(task) = check.task {
                task.job.cancel();
            }
        } else if download && let Some((record, project, versions)) = check.ready.take() {
            // 即使另一个窗口已更新该实例，也不能把在旧选择上确认的版本覆盖回去。
            if self.transfer.is_some()
                || !self.can_move_instance(&check.item)
                || self.lib.instance(&check.item.id) != Some(&check.item)
                || !library::history::upgrade::identity(&check.item).is_ok_and(|v| v == record)
            {
                self.warn(tr("实例或相关任务正在使用中"));
                return;
            }
            self.prepare_pack(
                project,
                versions[check.selected].clone(),
                Some(check.item),
                String::new(),
            );
        } else {
            self.sidebar.updates = Some(check);
        }
    }
}
