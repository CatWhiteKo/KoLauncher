//! 实例历史与全局备份中心共享列表，恢复目标按打开入口固定。
use super::*;
use crate::{
    library::history as archive,
    locale::{english, tr},
};

pub(super) struct Dialog {
    item: Option<Instance>,
    new_name: String,
    entries: Vec<archive::Entry>,
    loading: Option<Task<Vec<archive::Entry>>>,
    picking: Option<Task<Option<archive::Entry>>>,
    copy_name: Option<String>,
    restore: Option<archive::Entry>,
    // 崩溃入口只预选与上次正常退出记录匹配的自动快照，不默认选取最新备份。
    good_run: Option<String>,
    error: String,
}

pub(super) enum Operation {
    Duplicate(String),
    StableTest(archive::StableTest),
    Save(Option<PathBuf>),
    Restore(archive::Entry),
    Upgrade(archive::upgrade::Plan),
}

impl Launcher {
    pub(super) fn open_history(&mut self, item: &Instance) {
        self.open_archive(Some(item.clone()));
    }

    pub(super) fn open_recovery(&mut self, item: &Instance, good_run: Option<String>) {
        self.open_history(item);
        if let Some(d) = &mut self.history {
            d.good_run = good_run;
        }
    }

    pub(crate) fn open_backup_center(&mut self) {
        self.open_archive(None);
    }

    fn open_archive(&mut self, item: Option<Instance>) {
        let root = self.lib.root.clone();
        let id = item.as_ref().map(|instance| instance.id.clone());
        self.history = Some(Dialog {
            item,
            new_name: String::new(),
            entries: vec![],
            loading: Some(Task::start(
                &self.ctx,
                "读取实例历史",
                move |job| match id {
                    Some(id) => archive::list(&root, &id, job),
                    None => archive::list_all(&root, job),
                },
            )),
            picking: None,
            copy_name: None,
            restore: None,
            good_run: None,
            error: String::new(),
        });
    }

    pub(super) fn history_dialog(&mut self, ctx: &Context) {
        // 暂借弹窗状态，避免选择文件时把另一个实例当成恢复目标。
        let Some(mut d) = self.history.take() else {
            return;
        };
        if let Some(result) = Task::take(&mut d.loading) {
            match result {
                Ok(entries) => {
                    // 若同一记录意外出现在多份退出备份中，也交由用户选择，避免误判。
                    if d.restore.is_none() && d.copy_name.is_none() && d.picking.is_none()
                        && let Some(run) = &d.good_run
                    {
                        let mut matches = entries.iter()
                            .filter(|entry| entry.good_run.as_ref() == Some(run));
                        if let Some(entry) = matches.next() && matches.next().is_none() {
                            d.restore = Some(entry.clone());
                        }
                    }
                    d.entries = entries;
                }
                Err(e) => d.error = format!("{e:#}"),
            }
        }
        if let Some(result) = Task::take(&mut d.picking) {
            match result {
                Ok(entry) => d.restore = entry,
                Err(e) => d.error = format!("{e:#}"),
            }
        }
        let mut action = None;
        let mut create = None;
        let title = match &d.item {
            Some(item) => format!("{}   ·   {}", tr("实例历史"), item.label()),
            None if english() => "Backup center".to_owned(),
            None => "备份中心".to_owned(),
        };
        let mut close = false;
        let result = dialogs::modal("instance-history").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width()-80.).clamp(280.,590.));
            dialogs::heading(ui,"history",&title,MINT);
            if let Some(entry)=&d.restore {
                if d.good_run.is_some() && entry.good_run == d.good_run {
                    ui.colored_label(MINT, if english(){"Matches the last successful exit"}else{"与上次正常退出记录匹配"});
                }
                ui.add(Label::new(format!("{}   ·   {}",entry.id,entry.label)).wrap());
                if d.item.is_none() {
                    // 全局入口只可新建，绝不根据旧目录名覆盖碰巧同名的实例。
                    ui.colored_label(AMBER, if english(){"Only restore trusted backups. Existing instances will be kept."}else{"请仅恢复可信备份。现有实例将保留。"});
                    let valid = dialogs::instance_name_field(ui, &mut d.new_name, &entry.id);
                    ui.with_layout(Layout::right_to_left(Align::Center),|ui|{
                        if ui.add_enabled_ui(valid && self.transfer.is_none(),|ui| button(ui,"copy",if english(){"Restore as new"}else{"恢复为新实例"},true)).inner.clicked(){
                            let name = if d.new_name.trim().is_empty() {entry.id.clone()} else {d.new_name.trim().to_owned()};
                            create = Some((entry.clone(), name));
                        }
                        if button(ui,"",tr("取消"),false).clicked(){close=true;}
                    });
                    return;
                }
                ui.colored_label(AMBER,if english(){"Replacing the instance will also replace its worlds. A snapshot will preserve the current state. Only use trusted backups."}else{"替换原实例会同时替换存档。当前版本会自动保留为快照。请仅恢复可信来源的备份。"});
                ui.with_layout(Layout::right_to_left(Align::Center).with_main_wrap(true),|ui|{
                    // 单独恢复时沿用受信任的本机实例名，目录冲突由发布流程避让。原实例保留原样。
                    if let Some(item) = &d.item
                        && button(ui,"copy",if english(){"Restore as new"}else{"恢复为新实例"},true).clicked() {
                        let prefix = if english() { "Restored" } else { "已恢复" };
                        let name = format!("{prefix} · {}", item.name.chars().take(26).collect::<String>());
                        create = Some((entry.clone(), name));
                    }
                    if button(ui,"reset",if english(){"Replace original"}else{"替换原实例"},false).clicked(){
                        action=Some(Operation::Restore(entry.clone()));
                    }
                    if button(ui,"",tr("取消"),false).clicked(){close=true;}
                });
            }else if let (Some(name),Some(item))=(&mut d.copy_name,&d.item) {
                let valid=dialogs::instance_name_field(ui,name,&item.name);
                ui.with_layout(Layout::right_to_left(Align::Center),|ui|{
                    if ui.add_enabled_ui(valid,|ui| button(ui,"copy",tr("复制实例"),true)).inner.clicked(){
                        action=Some(Operation::Duplicate(if name.trim().is_empty(){item.name.clone()}else{name.trim().to_owned()}));
                    }
                    if button(ui,"",tr("取消"),false).clicked(){close=true;}
                });
            }else{
                ui.horizontal_wrapped(|ui|{
                    if d.item.is_some() {
                    if button(ui,"add",tr("创建快照"),true).clicked(){action=Some(Operation::Save(None));}
                    if button(ui,"copy",tr("复制实例"),false).clicked(){d.copy_name=Some(String::new());}
                    if icon(ui,"upload",tr("备份到…")).clicked() && let Some(path)=rfd::FileDialog::new().set_title(tr("备份到…")).pick_folder(){action=Some(Operation::Save(Some(path)));}
                    }
                    if icon(ui,"download",tr("从备份恢复…")).clicked() && d.picking.is_none(){
                        d.error.clear();
                        d.picking=Some(Task::start(ctx,"读取备份",move |_| {
                            rfd::FileDialog::new().set_title(tr("从备份恢复…")).pick_folder().map(|p|archive::entry(&p)).transpose()
                        }));
                    }
                });
                ui.separator();
                if d.loading.is_some()||d.picking.is_some(){ui.spinner();}
                else if d.good_run.is_some() && !d.entries.iter().any(|e|e.good_run == d.good_run) {
                    ui.colored_label(MUTED,if english(){"No matching exit snapshot. Choose a trusted backup."}else{"没有与上次正常退出匹配的快照，可手动选择可信备份。"});
                }
                else if d.entries.is_empty(){ui.colored_label(MUTED,if english(){"No snapshots yet"}else{"暂无快照"});}
                // 按可见行绘制，历史数量不影响窗口高度。
                ScrollArea::vertical().max_height((ctx.content_rect().height()-290.).clamp(92.,320.)).show_rows(ui,40.,d.entries.len(),|ui,range|{
                    for i in range{
                        let entry=&d.entries[i];
                        let (_,row)=ui.allocate_space(vec2(ui.available_width(),40.));
                        let title=rect(row.left()+4.,row.top(),(row.width()-90.).max(1.),40.);
                        let label=if d.item.is_none(){format!("{}  ·  {}",entry.id,entry.label)}else{entry.label.clone()};
                        line(ui,title,&label,14.,false,TEXT,Align::Min);
                        ui.interact(title,ui.id().with(i),Sense::hover()).on_hover_text(label);
                        let restore=centered(row.right_center()-vec2(18.,0.),34.);
                        // 操作键按快照路径区分，滚动和多条同名快照不会共用点击状态。
                        let controls=ui.new_child(UiBuilder::new().id_salt(&entry.path).max_rect(row));
                        if btn(&controls,restore.translate(vec2(-40.,0.)),"folder","",tr("打开目录"),Tone::Tab).clicked(){self.folder(&entry.path);}
                        if btn(&controls,restore,"reset","",tr("恢复"),Tone::Tab).clicked(){d.restore=Some(entry.clone());}
                    }
                });
                if !d.error.is_empty(){ui.colored_label(ERROR,&d.error);}
                ui.with_layout(Layout::right_to_left(Align::Center),|ui|{close=button(ui,"",tr("关闭"),false).clicked();});
            }
        });
        if close || result.should_close() {
            if d.restore.take().is_some() || d.copy_name.take().is_some() {
                d.new_name.clear();
                self.history = Some(d);
            }
        } else if let Some((entry, name)) = create {
            let result = self.restore_new(entry, name);
            self.report(result);
        } else if let (Some(action), Some(item)) = (action, d.item.as_ref()) {
            let result = self.start_history(item.clone(), action);
            self.report(result);
        } else {
            self.history = Some(d);
        }
    }
}

impl Launcher {
    /// 预览和提交共享同一份暂存目录。确认之前只读原实例，关闭时由临时目录回收候选文件。
    pub(super) fn upgrade_dialog(&mut self, ctx: &Context) {
        use archive::upgrade::Change;
        let Some(plan) = self.upgrade.as_mut() else {
            return;
        };
        let en = english();
        let mut accept = false;
        let mut cancel = false;
        let result = dialogs::modal("pack-comparison").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 76.).clamp(320., 692.));
            dialogs::heading(
                ui,
                "inspect",
                &format!(
                    "{}   ·   {}   ·   {}",
                    tr("文件差异"),
                    plan.item.label(),
                    plan.version
                ),
                MINT,
            );
            // 图标与颜色同时区分更改类型，路径太长时悬停显示完整内容。
            let style = |kind| match kind {
                Change::Add => ("add", MINT, if en { "Add" } else { "新增" }),
                Change::Update => ("refresh", TEXT, if en { "Replace" } else { "替换" }),
                Change::Remove => ("trash", AMBER, if en { "Remove" } else { "移除" }),
                Change::Keep => ("shield", MUTED, if en { "Keep local" } else { "保持本地" }),
                Change::Locked => ("mod-lock", ERROR, if en { "Locked" } else { "版本锁定" }),
                Change::Conflict => ("notice", ERROR, if en { "Conflict" } else { "文件冲突" }),
            };
            ScrollArea::vertical()
                .id_salt("pack-file-diff")
                .max_height((ctx.content_rect().height() - 260.).clamp(100., 370.))
                .show_rows(ui, 28., plan.changes.len(), |ui, range| {
                    for i in range {
                        let choice = plan.choice(i);
                        let (kind, path) = &plan.changes[i];
                        let (icon, color, label) = style(*kind);
                        let (_, row) = ui.allocate_space(vec2(ui.available_width(), 28.));
                        glyph(
                            ui,
                            icon,
                            centered(row.left_center() + vec2(12., 0.), 16.),
                            color,
                        );
                        line(
                            ui,
                            rect(row.left() + 30., row.top(), 89., 28.),
                            label,
                            14.,
                            true,
                            color,
                            Align::Min,
                        );
                        line(
                            ui,
                            rect(
                                row.left() + 124.,
                                row.top(),
                                row.width() - if choice.is_some() { 194. } else { 128. },
                                28.,
                            ),
                            path,
                            14.,
                            false,
                            TEXT,
                            Align::Min,
                        );
                        let mut hover = row;
                        if choice.is_some() {
                            hover.max.x -= 66.;
                        }
                        ui.interact(hover, ui.id().with(i), Sense::hover())
                            .on_hover_text(path);
                        // 只在有分歧的可替换文件旁显示两种选择，保留本地或采用包内状态。
                        if let Some(state) = choice {
                            let controls = ui
                                .new_child(UiBuilder::new().id_salt(("conflict", i)).max_rect(row));
                            for (remote, offset, key, hint) in [
                                (
                                    false,
                                    48.,
                                    "shield",
                                    if en {
                                        "Keep local state"
                                    } else {
                                        "保留本地状态"
                                    },
                                ),
                                (
                                    true,
                                    16.,
                                    "download",
                                    if en {
                                        "Use pack state (including removal)"
                                    } else {
                                        "采用整合包状态，包括移除"
                                    },
                                ),
                            ] {
                                let tone = if state == Some(remote) {
                                    Tone::Selected
                                } else {
                                    Tone::Tab
                                };
                                if btn(
                                    &controls,
                                    centered(row.right_center() - vec2(offset, 0.), 26.),
                                    key,
                                    "",
                                    hint,
                                    tone,
                                )
                                .clicked()
                                {
                                    plan.choose(i, remote);
                                }
                            }
                        }
                    }
                });
            ui.separator();
            if plan.blocked {
                ui.colored_label(
                    AMBER,
                    if en {
                        "Resolve local conflicts or unlock the affected mods before updating."
                    } else {
                        "对冲突项选择保留本地或采用整合包版本。锁定项需先解锁再重新比较。"
                    },
                );
            } else {
                ui.colored_label(
                    MUTED,
                    if en {
                        "The current instance, including worlds, will be kept in History."
                    } else {
                        "更新前会在实例历史中保留完整快照，包含当前存档。"
                    },
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !plan.blocked {
                    accept = button(ui, "update", tr("更新整合包"), true).clicked();
                }
                cancel = button(ui, "", tr("取消"), false).clicked();
            });
        });
        if cancel || result.should_close() {
            self.upgrade = None;
        } else if accept && let Some(plan) = self.upgrade.take() {
            let result = self.start_history(plan.item.clone(), Operation::Upgrade(*plan));
            self.report(result);
        }
    }
}
