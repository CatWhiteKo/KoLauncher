//! 模组工具将查询和写入拆开，确认后才沿用安装事务。二分每轮都由玩家判断同一故障是否复现。
use super::*;
use crate::locale::{english, tr};
use packs::doctor::{Plan, Trial};
use std::sync::Arc;

pub(super) struct Dialog {
    original: Instance,
    copy: Option<Instance>,
    task: Option<Task<Output>>,
    // 同一个弹窗还会执行纯本地的副本操作，只有检查依赖的任务需要共享下载带宽。
    checking: bool,
    trial: Trial,
    plan: Option<Plan>,
    // 原实例的最近故障是初始参照；没有参照时，仅在玩家确认复现后才固定本轮特征。
    reference: Option<diagnose::Signature>,
    observed: Option<diagnose::Signature>,
    finished: bool,
    error: String,
}
enum Output {
    Plan(Plan),
    Copy(String, Option<diagnose::Signature>),
    Prepared,
}
enum Action {
    Check,
    Copy,
    Run,
    Answer(bool),
    Apply,
    Close,
}

impl Launcher {
    pub(super) fn open_doctor(&mut self, item: &Instance, items: &[packs::managed::Item]) {
        self.doctor = Some(Dialog {
            original: item.clone(),
            copy: None,
            task: None,
            checking: false,
            trial: Trial::new(items),
            plan: None,
            reference: self.saved_reports.get(&item.id)
                .filter(|report| &report.item == item)
                .and_then(diagnose::Report::signature),
            observed: None,
            finished: false,
            error: String::new(),
        });
    }
    // 窗口退出时只等待当前文件事务，不执行迟到的启动回调。
    pub(super) fn stop_doctor(&mut self) -> bool {
        if let Some(dialog) = &mut self.doctor {
            if let Some(task) = &dialog.task {
                task.job.cancel();
                if Task::take(&mut dialog.task).is_none() {
                    return false;
                }
            }
            self.doctor = None;
        }
        true
    }

    pub(super) fn doctor_visible(&self) -> bool {
        // 测试运行期间放行登录、Java 选择和游戏管理等现有界面。
        self.doctor
            .as_ref()
            .is_some_and(|d| d.copy.as_ref().is_none_or(|t| !self.in_use(&t.id)))
    }
    pub(super) fn doctor_finished(&mut self, item: &Instance) {
        if let Some(d) = &mut self.doctor
            && d.copy
                .as_ref()
                .is_some_and(|t| t.same_directory(item) && t.uuid == item.uuid)
        {
            d.finished = true;
            d.observed = None;
        }
    }

    /// 完成通知先于本次异常诊断。其他并行进程、原实例和旧轮次都不能影响当前问题的回答。
    pub(super) fn doctor_crash(&mut self, item: &Instance, observed: Option<diagnose::Signature>) {
        if let Some(dialog) = &mut self.doctor
            && dialog.finished && dialog.copy.as_ref() == Some(item)
        {
            dialog.observed = observed;
        }
    }
    pub(super) fn doctor_dialog(&mut self, ctx: &Context) {
        let Some(mut d) = self.doctor.take() else {
            return;
        };
        if let Some(output) = Task::take(&mut d.task)
            && let Err(e) = output.and_then(|o| d.complete(self, o))
        {
            d.error = format!("{e:#}");
        }
        // 启动任务已经接管交互，避免首帧残留模态框吞掉后续登录或准备弹窗。
        if d.copy.as_ref().is_some_and(|copy| self.in_use(&copy.id)) {
            self.doctor = Some(d);
            return;
        }
        let result = dialogs::modal("mod-doctor").show(ctx, |ui| draw(ui, ctx, &d));
        if result.should_close() && d.task.is_none() {
            return;
        }
        if let Some(action) = result.inner {
            d.error.clear();
            match d.act(self, action) {
                Ok(true) => return,
                Ok(false) => (),
                Err(e) => d.error = format!("{e:#}"),
            }
        }
        self.doctor = Some(d);
    }
}

impl Dialog {
    /// 直接返回当前工作句柄。后台结束或弹窗退出后不再占用下一帧的带宽份额。
    pub(super) fn download(&self) -> Option<&Job> {
        self.task
            .as_ref()
            .filter(|_| self.checking)
            .map(|task| &task.job)
    }

    fn complete(&mut self, app: &mut Launcher, output: Output) -> Result<()> {
        match output {
            Output::Plan(p) => self.plan = Some(p),
            Output::Copy(id, reference) => {
                app.lib.scan()?;
                app.instances_changed();
                let copy = app.lib.instance(&id).context("无法读取新建的测试副本。")?;
                ensure!(
                    copy.uuid != self.original.uuid && !copy.same_directory(&self.original),
                    "副本身份没有正确隔离。"
                );
                self.copy = Some(copy.clone());
                self.reference = reference;
            }
            Output::Prepared => {
                let copy = self.copy.as_ref().context("测试副本不存在。")?;
                ensure!(
                    app.lib.instance(&copy.id) == Some(copy),
                    "测试副本已变化，请重新排错。"
                );
                app.start_play(copy.clone())?;
            }
        }
        Ok(())
    }
    fn act(&mut self, app: &mut Launcher, action: Action) -> Result<bool> {
        if matches!(action, Action::Close) {
            return Ok(true);
        }
        let root = app.lib.root.clone();
        let item = self.copy.as_ref().unwrap_or(&self.original).clone();
        ensure!(
            app.transfer.is_none()
                && !app.instance_busy(&item)
                && app.lib.instance(&item.id) == Some(&item),
            "实例正忙或已变更，请刷新后重试。"
        );
        // 工作类型随本次操作更新，不能让之后创建副本的任务继承前一次的联网标记。
        self.checking = matches!(action, Action::Check);
        match action {
            Action::Check => {
                // 弹窗绘制时暂时移出 Launcher，先给新任务分配限速，再交给后台读取首个响应。
                let job = app.download_job(tr("检查缺失依赖"), &app.settings);
                self.task = Some(Task::spawn(job, move |job| {
                    ensure!(item.read_target(&root)? == item, "实例已改变，请刷新。");
                    packs::doctor::plan(&root, &item.target(), job).map(Output::Plan)
                }));
            }
            Action::Copy => {
                // 本窗口已有新一轮控制台时，正常退出或无指纹不能回退到磁盘上的陈旧异常。
                let reference = self.reference.clone();
                let lookup = reference.is_none() && !app.consoles.contains_key(&item.id);
                self.task = Some(Task::start(&app.ctx, tr("创建隔离副本"), move |job| {
                    // 截取显示名时给补充说明预留 UTF-16 单元，实际目录由实例库自动避让重名。
                    let name = format!(
                        "{} · {}",
                        if english() { "Test" } else { "排错" },
                        item.name.chars().take(28).collect::<String>()
                    );
                    let reference = if lookup { diagnose::last_signature(&item) } else { reference };
                    job.check()?;
                    let id = library::history::duplicate_test(&root, &item, &name, job)?;
                    Ok(Output::Copy(id, reference))
                }));
            }
            Action::Answer(reproduced) => {
                if reproduced && self.reference.is_none() {
                    self.reference = self.observed.clone();
                }
                self.observed = None;
                self.finished = false;
                self.trial.answer(reproduced);
            }
            Action::Run => {
                ensure!(
                    self.copy.is_some()
                        && item.uuid != self.original.uuid
                        && !item.same_directory(&self.original),
                    "不能在原实例中执行二分排错。"
                );
                let trial = self.trial.clone();
                self.observed = None;
                self.finished = false;
                self.task = Some(Task::start(&app.ctx, tr("准备测试模组"), move |job| {
                    // 只在锁定新副本物理目录后切换 JAR，任何变化都需要重新核对。
                    let _guard = item.cover_guard()?;
                    ensure!(item.read_target(&root)? == item, "测试副本已被替换。");
                    trial.prepare(&root, &item.target(), job)?;
                    Ok(Output::Prepared)
                }));
            }
            Action::Apply => {
                let plan = self.plan.as_ref().context("请先检查缺失依赖。")?;
                if !plan.enable.is_empty() {
                    app.change_mods(&item, plan.enable.clone(), tasks::Batch::Enable(true))?;
                } else {
                    let picks = plan
                        .install
                        .iter()
                        .map(|(project, release)| {
                            Arc::new(install_cart::Pick {
                                project: project.clone(),
                                release: Some(release.clone()),
                            })
                        })
                        .collect();
                    app.install_batch(item.clone(), item.loader.clone(), picks)?;
                }
                return Ok(true);
            }
            Action::Close => return Ok(true),
        }
        Ok(false)
    }
}

// 将绘制和任务派发分开，关闭确认框时不会同时启动后台操作。
fn draw(ui: &mut Ui, ctx: &Context, d: &Dialog) -> Option<Action> {
    let mut action = None;
    ui.set_width((ctx.content_rect().width() - 80.).clamp(270., 565.));
    let item = d.copy.as_ref().unwrap_or(&d.original);
    dialogs::heading(
        ui,
        "repair",
        &format!("{}  ·  {}", tr("模组排错"), item.label()),
        MINT,
    );
    if let Some(t) = &d.task {
        let progress = t.job.snapshot();
        ui.horizontal(|ui| {
            ui.spinner();
            ui.add(Label::new(&progress.phase).truncate());
            if progress.total > 0 {
                ui.label(format!("{} / {}", progress.done, progress.total));
            }
            if t.job.can_cancel() && icon(ui, "close", tr("取消任务")).clicked() {
                t.job.cancel();
            }
        });
        return None;
    }
    ScrollArea::vertical().max_height((ctx.content_rect().height()-220.).clamp(95.,350.)).show(ui,|ui|{
                if !d.error.is_empty(){ui.colored_label(ERROR,&d.error);}
                if let Some(plan)=&d.plan {
                    if !plan.install.is_empty(){
                        ui.label(tr("确认后将安装以下 Modrinth 发布及平台声明的必需依赖。请仅安装可信模组。"));
                        for (_,release) in &plan.install{ui.hyperlink_to(&release.name,&release.website);}
                    }else if !plan.enable.is_empty(){ui.label(tr("优先启用本地已有文件。完成后可再次检查其余缺失项。"));}
                    else if plan.unresolved.is_empty(){ui.colored_label(MINT,tr("未发现缺失的顶层必需依赖。"));}
                    for detail in &plan.verified{ui.add(Label::new(detail).wrap().selectable(true));}
                    if !plan.unresolved.is_empty(){
                        ui.colored_label(AMBER,tr("未补齐，请核对禁用项、内嵌依赖、来源和版本范围。"));
                        for name in &plan.unresolved{ui.label(name);}
                    }
                }else if d.copy.is_some(){
                    let trial=&d.trial;
                    if let Some(note)=trial.result{ui.colored_label(AMBER,tr(note));}else{
                        ui.label(if english(){format!("Round {}  ·  Active {} / {}",trial.round,trial.test.len(),trial.files.len())}else{format!("第 {} 轮  ·  启用 {} / {}",trial.round,trial.test.len(),trial.files.len())});
                        if d.finished && let (Some(reference), Some(observed)) = (&d.reference, &d.observed) {
                            // 只给出证据提示，不预选答案；不同错误也不能自动算作未复现。
                            let matching = reference == observed;
                            let note = match (matching, english()) {
                                (true, false) => format!("指纹相同 · {}。请确认实际故障是否复现。", observed.short()),
                                (true, true) => format!("Matching signature · {}. Did the same issue recur?", observed.short()),
                                (false, false) => format!("故障指纹不同 · {} → {}。可能遇到其他错误，建议重试。", reference.short(), observed.short()),
                                (false, true) => format!("Different signature · {} → {}. This may be another fault. Try again.", reference.short(), observed.short()),
                            };
                            ui.add(Label::new(RichText::new(note).color(if matching { MINT } else { AMBER })).wrap());
                        } else {
                            ui.colored_label(MUTED,if d.finished{tr("本轮是否复现了原来的故障？若遇到其他错误，请重试或结束排错。")}else if trial.round==1{tr("先用全部模组复测，退出游戏后再反馈结果。")}else{tr("本轮自动保留所选模组声明的必需依赖。")});
                        }
                    }
                    let list=if trial.result.is_some(){&trial.group}else{&trial.test};
                    for index in list{ui.add(Label::new(&trial.files[*index].0).wrap().selectable(true));}
                }else{
                    ui.label(tr("补齐依赖"));
                    ui.colored_label(MUTED,tr("先检查已禁用的模组。联网时向 Modrinth 提交缺失依赖的父模组 SHA-1，并下载候选到缓存核对，确认后才修改实例。"));
                    ui.separator();
                    ui.label(tr("二分排错"));
                    ui.colored_label(MUTED,tr("创建独立测试实例，只复制游戏组件清单与已启用的模组。不会复制存档或个人配置，结束后保留副本。至少需要两个模组。"));
                }
            });
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        if let Some(plan) = &d.plan {
            if !plan.verified.is_empty()
                && button(
                    ui,
                    "repair",
                    if !plan.install.is_empty() {
                        tr("确认安装")
                    } else {
                        tr("确认启用")
                    },
                    true,
                )
                .clicked()
            {
                action = Some(Action::Apply);
            }
        } else if d.copy.is_some() {
            if d.trial.result.is_none() {
                if d.finished {
                    if button(ui, "", tr("已复现"), true).clicked() {
                        action = Some(Action::Answer(true));
                    }
                    if button(ui, "", tr("未复现"), false).clicked() {
                        action = Some(Action::Answer(false));
                    }
                }
                if button(
                    ui,
                    "play",
                    if d.finished {
                        tr("重试")
                    } else {
                        tr("启动测试")
                    },
                    !d.finished,
                )
                .clicked()
                {
                    action = Some(Action::Run);
                }
            }
        } else {
            if button(ui, "inspect", tr("检查依赖"), true).clicked() {
                action = Some(Action::Check);
            }
            if ui
                .add_enabled_ui(d.trial.files.len() >= 2, |ui| {
                    button(ui, "copy", tr("创建测试副本"), false)
                })
                .inner
                .clicked()
            {
                action = Some(Action::Copy);
            }
        }
        if button(ui, "", tr("关闭"), false).clicked() {
            action = Some(Action::Close);
        }
    });
    action
}

#[test]
fn dependency_check_obeys_initial_and_live_rate_limits() -> Result<()> {
    // 空模组目录不产生远端查询，仍走与下载候选 JAR 相同的任务创建和调速入口。
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let path = root.join("instances/demo");
    std::fs::create_dir_all(path.join(".minecraft/mods"))?;
    library::stage_mmc(&path, "Demo", &library::component_index("1.21.1", "fabric", "0.16.14")?)?;
    let mut app = Launcher::new(Context::default(), Library::open(root)?, None);
    let item = app.lib.instance("demo").unwrap().clone();
    app.set_download_rate(64)?;
    app.open_doctor(&item, &[]);
    let mut dialog = app.doctor.take().unwrap();
    dialog.act(&mut app, Action::Check)?;
    let job = dialog.download().unwrap().clone();
    assert!(job.rate_limited());
    app.doctor = Some(dialog);
    app.set_download_rate(0)?;
    app.tick_downloads();
    assert!(!job.rate_limited());
    // 等本次工作线程释放临时目录后再退出用例。
    let deadline = Instant::now() + Duration::from_secs(8);
    while !app.stop_doctor() {
        ensure!(Instant::now() < deadline, "结束依赖检查超时。");
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}
