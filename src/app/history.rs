//! 实例历史与全局备份中心共享列表，恢复目标按打开入口固定。
use super::*;
use crate::{
    library::history as archive,
    library::backups::{self, Limit, Retention},
    locale::{english, tr},
};

// 固定变更返回最新固定状态，回收成功返回 None。路径仅用于更新已展示的对应行。
pub(super) type Change = (PathBuf, Option<bool>);

pub(super) struct Dialog {
    item: Option<Instance>,
    entries: Vec<archive::Entry>,
    loading: Option<Task<Vec<archive::Entry>>>,
    picking: Option<Task<Option<Restore>>>,
    copy_name: Option<String>,
    restore: Option<Restore>,
    // 回收确认与恢复确认互斥，始终保存用户选中时的目录编号和清单摘要。
    discard: Option<archive::Entry>,
    // 重开列表时新查询可能先于后台提交读取旧状态，结果到达后再补应用本次变更。
    after_load: Option<Change>,
    policy: Option<PolicyEditor>,
    // 崩溃入口只预选与上次正常退出记录匹配的自动快照，不默认选取最新备份。
    good_run: Option<String>,
    error: String,
}

impl Dialog {
    fn apply_change(&mut self, (path, state): Change) {
        if let Some(pin) = state {
            if let Some(entry) = self.entries.iter_mut().find(|entry| entry.path == path) {
                entry.usage.pinned = pin;
            }
        } else {
            self.entries.retain(|entry| entry.path != path);
        }
    }
}

// 名称草稿只属于本次选中的备份，取消确认或改选时不能沿用上一次填写的名称。
struct Restore {
    entry: archive::Entry,
    suggested_name: String,
    new_name: String,
    // 回退范围只属于本次快照确认，换一条记录或从外部目录打开时必须重新选择。
    environment_only: bool,
}

impl Restore {
    /// 原位恢复的资格与后台一致。没有当前实例、没有身份或仅目录名相同，都只能另建实例。
    fn original<'a>(&self, current: Option<&'a Instance>) -> Option<&'a Instance> {
        current.filter(|item| self.entry.uuid.as_ref() == Some(&item.uuid))
    }

    // 本地列表已有清单中的原目录名，不在绘制期间逐个打开实例文件。
    fn snapshot(entry: &archive::Entry) -> Self {
        Self { entry: entry.clone(), suggested_name: entry.id.clone(), new_name: String::new(), environment_only: false }
    }

    // 外部备份可能来自仅改过显示名的实例。沿用后台选择任务，仅读取固定位置的限长配置。
    fn from_folder(path: PathBuf) -> Result<Self> {
        let entry = archive::entry(&path)?;
        let config = game::checked_path(&path, "instance/instance.cfg", false)?;
        let bytes = crate::io::read_limited(&config, 256 * 1024)?;
        let name = crate::mmc::instance_name(&bytes, &entry.id)?;
        // 显示名仅用于新建建议，不参与原实例身份判断，也不作为恢复路径。
        let suggested_name = if Instance::validate_name(&name).is_ok() {
            name.trim().to_owned()
        } else {
            entry.id.clone()
        };
        Ok(Self { entry, suggested_name, new_name: String::new(), environment_only: false })
    }
}

#[test]
fn foreign_backup_only_restores_as_new() -> Result<()> {
    // 同名实例也必须按 UUID 区分。只在临时目录中创建外部备份，不执行任何覆盖或回收。
    let sandbox = tempfile::tempdir()?;
    let root = sandbox.path();
    let source = root.join("instances/original");
    let destination = root.join("backups");
    std::fs::create_dir_all(source.join(".minecraft"))?;
    std::fs::create_dir(&destination)?;
    let pack = crate::library::component_index("1.20.1", "", "")?;
    let item = crate::library::stage_mmc(&source, "备份原名", &pack)?;
    let job = Job::new(&Context::default(), "检查恢复入口");
    let backup = archive::save(root, &item, Some(&destination), &job)?;
    let mut restore = Restore::from_folder(backup)?;
    assert_eq!(restore.suggested_name, "备份原名");
    assert!(restore.original(Some(&item)).is_some());
    assert!(restore.original(None).is_none());
    // 任一身份不匹配或缺失，都不允许从确认页选中替换原实例。
    let mut other = item.clone();
    other.uuid = uuid::Uuid::new_v4().to_string();
    assert!(restore.original(Some(&other)).is_none());
    restore.entry.uuid = None;
    assert!(restore.original(Some(&item)).is_none());
    Ok(())
}

#[test]
fn history_result_survives_closed_window() -> Result<()> {
    // 后台任务只返回模拟结果，不实际固定或回收玩家的快照。
    let temp = tempfile::tempdir()?;
    let mut app = Launcher::new(Context::default(), Library::open(temp.path().to_owned())?, None);
    let receive = |app: &mut Launcher| -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(4);
        while app.history_change.is_some() {
            ensure!(Instant::now() < deadline, "等待历史任务超时。");
            app.poll_history_change();
            std::thread::yield_now();
        }
        Ok(())
    };
    // 操作完成时可以没有历史弹窗；成功用状态栏反馈，失败必须撤销退出并提示一次。
    app.history_change = Some(Task::start(&app.ctx, "固定快照", |_| {
        Ok((PathBuf::from("test"), Some(true)))
    }));
    receive(&mut app)?;
    assert!(app.history.is_none());
    assert!(app.alerts.contains(Alert::Success, local("已固定快照", "Snapshot pinned")));
    app.closing = true;
    app.history_change = Some(Task::start(&app.ctx, "回收快照", |_| {
        anyhow::bail!("模拟回收失败")
    }));
    receive(&mut app)?;
    app.poll_history_change();
    assert!(!app.closing && app.warnings.len() == 1);
    assert_eq!(app.warnings[0], "模拟回收失败");
    Ok(())
}

pub(super) enum Operation {
    Duplicate(String),
    StableTest(archive::StableTest),
    Save(Option<PathBuf>),
    Restore(archive::Entry),
    Environment(archive::Entry),
    Upgrade(archive::upgrade::Plan),
}

fn local(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}

fn usage_text(bytes: Option<u64>) -> String {
    bytes.map(progress::size).unwrap_or_else(|| local("占用未知", "Size unknown").into())
}

enum RowAction {
    Folder,
    Restore,
    Pin,
    Trash,
}

fn snapshot_row(ui: &mut Ui, row: Rect, entry: &archive::Entry, center: bool, narrow: bool) -> Option<RowAction> {
    // 时间与版本共用第一行。第二行右侧为占用预留固定宽度，长名称不会挤走快照原因。
    let info = rect(row.left() + 3., row.top(), row.width() - if narrow { 6. } else { 165. }, 52.);
    let date = format!("{:.0}", entry.created);
    let title = if center {
        format!("{}  ·  {date}  ·  {}", entry.id, entry.version)
    } else {
        format!("{date}  ·  {}", entry.version)
    };
    let size = usage_text(entry.usage.bytes);
    line(ui, rect(info.left(), info.top(), info.width(), 26.), &title, 14., true, TEXT, Align::Min);
    line(ui, rect(info.left(), info.top()+26., info.width()-99., 24.), &entry.reason, 13., false, MUTED, Align::Min);
    line(ui, rect(info.right()-96., info.top()+26., 96., 24.), &size, 13., false, MINT, Align::Max);
    ui.interact(info, ui.id().with((&entry.path, "details")), Sense::hover())
        .on_hover_text(format!("{title}\n{}  ·  {size}", entry.reason));

    // 路径决定交互身份，避免滚动、重名或移除行后沿用上一条快照的点击状态。
    let controls = ui.new_child(UiBuilder::new().id_salt(&entry.path).max_rect(row));
    let y = if narrow { row.bottom()-18. } else { row.center().y };
    let x = if narrow { row.center().x } else { row.right()-78. };
    let slot = |i: f32| centered(pos2(x + (i-1.5)*38., y), 34.);
    let status = &entry.usage;
    if status.manageable {
        let (tip, tone) = if status.pinned {
            (local("取消固定", "Unpin snapshot"), Tone::Active)
        } else {
            (local("固定快照，防止回收", "Pin to protect this snapshot"), Tone::Tab)
        };
        if btn(&controls, slot(0.), "pushpin", "", tip, tone).clicked() {
            return Some(RowAction::Pin);
        }
    }
    if btn(&controls, slot(1.), "folder", "", tr("打开目录"), Tone::Tab).clicked() {
        return Some(RowAction::Folder);
    }
    if btn(&controls, slot(2.), "reset", "", tr("恢复"), Tone::Tab).clicked() {
        return Some(RowAction::Restore);
    }
    // 受保护时直接将回收图标替换为盾牌，悬浮查看不可回收的原因。
    if status.protected() {
        let tip = if status.restoring {
            local("正在恢复，禁止回收", "Restore in progress")
        } else if !status.manageable {
            local("无法确认快照状态，仅供读取", "Unverified snapshot · read only")
        } else if status.latest {
            local("保留最新快照", "Latest snapshot protected")
        } else {
            local("已固定，禁止回收", "Pinned snapshot protected")
        };
        glyph(ui, "shield", centered(slot(3.).center(), 17.), MINT);
        controls.interact(slot(3.), controls.id().with("protected"), Sense::hover()).on_hover_text(tip);
    } else if btn(&controls, slot(3.), "trash", "", local("移到回收站…", "Move to trash…"), Tone::Tab).clicked() {
        return Some(RowAction::Trash);
    }
    None
}

struct PolicyEditor {
    open: bool,
    saved: Option<Retention>,
    capacity: bool,
    value: String,
}

impl PolicyEditor {
    fn new(saved: Option<Retention>) -> Self {
        // 未配置时只展示空输入框，不预填份数，也不替用户启用策略。
        let (capacity, value) = match saved.map(|p| p.limit) {
            Some(Limit::Count(n)) => (false, n.to_string()),
            Some(Limit::MiB(n)) => (true, n.to_string()),
            None => (false, String::new()),
        };
        Self { open: false, saved, capacity, value }
    }

    fn header(&mut self, ui: &mut Ui, count: usize, bytes: Option<u64>) {
        // 汇总行直接展示当前上限；仅当已开启且确实超限时才用警示色。
        if icon(ui, "gear", local("此实例的快照保留策略", "Snapshot retention for this instance")).clicked() {
            self.open = !self.open;
        }
        if !self.open && let Some(policy) = self.saved.filter(|p| p.enabled) {
            let label = match policy.limit {
                Limit::Count(n) => format!("{} {n} {}", local("上限", "Limit"), local("份", "snapshots")),
                Limit::MiB(n) => format!("{} {n} MiB", local("上限", "Limit")),
            };
            let over = bytes.is_some_and(|size| policy.exceeded(count, size));
            ui.colored_label(if over { AMBER } else { MUTED }, label);
        }
    }

    fn show(&mut self, ui: &mut Ui, root: &Path, item: &Instance) -> Result<()> {
        let mut enabled = self.saved.is_some_and(|p| p.enabled);
        // 计算单位变化时清空旧数值，避免误将几份快照变成几 MiB。
        // 开启期间锁定数值，防止把正在输入的 100 的第一个数字当作回收上限。
        let old_unit = self.capacity;
        ui.add_enabled_ui(!enabled, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.capacity, false, local("按数量", "Count"));
                ui.selectable_value(&mut self.capacity, true, local("按容量", "Size"));
                if old_unit != self.capacity {
                    self.value.clear();
                }
                ui.add(TextEdit::singleline(&mut self.value).desired_width(96.).char_limit(20)
                    .hint_text(local("正整数", "Integer")));
                ui.label(if self.capacity { "MiB" } else { local("份", "snapshots") });
            });
        }).response.on_disabled_hover_text(local("先关闭自动回收再更改上限", "Turn off automatic recycling to edit the limit"));
        // 只有明确勾选才允许自动回收，输入中间态或溢出均不能将上限意外改为零。
        let number = self.value.trim().parse::<u64>().ok()
            .filter(|n| *n > 0 && (!self.capacity || *n <= u64::MAX >> 20));
        let allowed = enabled || number.is_some();
        ui.add_enabled(allowed, crate::design::pixel_check(&mut enabled, local("自动移到回收站", "Automatically move to trash")));
        ui.colored_label(MUTED, local(
            "下次创建快照后从最早的开始回收。固定、恢复中和最新有效快照始终保留，可能超出上限。",
            "After the next snapshot, recycle oldest first. Pinned, restoring and newest valid copies may exceed the limit.",
        ));
        let limit = if let Some(n) = number {
            if self.capacity { Limit::MiB(n) } else { Limit::Count(n) }
        } else {
            if !self.value.is_empty() || enabled {
                ui.colored_label(AMBER, local("请输入有效正整数，原策略未变。", "Enter a positive integer. Previous limit still applies."));
            }
            return Ok(());
        };
        let next = Retention { enabled, limit };
        if self.saved != Some(next) {
            // 配置原子落盘成功才更新开关。失败后还原原值，避免每帧重复写入。
            if let Err(error) = archive::space::set_policy(root, item, next) {
                *self = Self::new(self.saved);
                self.open = true;
                return Err(error);
            }
            self.saved = Some(next);
        }
        Ok(())
    }
}

impl Launcher {
    /// 已确认的操作与弹窗分离，关闭、重新打开或退出等待期间都能收到唯一的完成结果。
    pub(super) fn poll_history_change(&mut self) {
        let Some(result) = Task::take(&mut self.history_change) else { return };
        match result {
            Ok(change) => {
                let message = match change.1 {
                    Some(true) => local("已固定快照", "Snapshot pinned"),
                    Some(false) => local("已取消固定快照", "Snapshot unpinned"),
                    None => local("快照已移到回收站", "Snapshot moved to trash"),
                };
                if let Some(dialog) = &mut self.history {
                    if dialog.loading.is_some() {
                        dialog.after_load = Some(change);
                    } else {
                        dialog.apply_change(change);
                    }
                } else {
                    // 弹窗已关闭时由底栏接手，等真正显示后再计满四秒。
                    self.alert(Alert::Success, message, Duration::from_secs(4));
                }
            }
            Err(error) => {
                self.closing = false;
                if let Some(dialog) = &mut self.history {
                    dialog.error = format!("{error:#}");
                } else {
                    self.warn(error);
                }
            }
        }
    }

    pub(super) fn open_history(&mut self, item: &Instance) {
        self.open_archive(Some(item.clone()), None);
    }

    pub(super) fn open_recovery(&mut self, item: &Instance, good_run: Option<archive::StableRun>) {
        self.open_archive(Some(item.clone()), good_run);
    }

    pub(crate) fn open_backup_center(&mut self) {
        self.open_archive(None, None);
    }

    fn open_archive(&mut self, item: Option<Instance>, good_run: Option<archive::StableRun>) {
        let root = self.lib.root.clone();
        let id = item.as_ref().map(|instance| instance.id.clone());
        let digest = good_run.as_ref().map(|run| run.digest.clone());
        // 备份中心跨多个实例，只有进入具体实例历史时才能更改该实例的策略。
        let mut error = String::new();
        let policy = item.as_ref().and_then(|target| match backups::retention(&root, &target.uuid) {
            Ok(saved) => Some(PolicyEditor::new(saved)),
            Err(e) => {
                error = format!("{e:#}");
                None
            }
        });
        self.history = Some(Dialog {
            policy,
            discard: None,
            after_load: None,
            item,
            entries: vec![],
            loading: Some(Task::start(
                &self.ctx,
                "读取实例历史",
                move |job| {
                    let Some(id) = id else { return archive::list_all(&root, job) };
                    let mut entries = archive::list(&root, &id, job)?;
                    if let Some(run) = good_run {
                        for entry in &mut entries {
                            if entry.good_run.as_ref() == Some(&run.digest)
                                && let Err(error) = run.verify(entry, job)
                            {
                                // 不确定时只取消推荐，不隐藏玩家仍可手动选择和验证的普通快照。
                                job.check()?;
                                eprintln!("跳过正常退出快照推荐，{error:#}");
                                entry.good_run = None;
                            }
                        }
                    }
                    Ok(entries)
                },
            )),
            picking: None,
            copy_name: None,
            restore: None,
            good_run: digest,
            error,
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
                    d.entries = entries;
                    if let Some(change) = d.after_load.take() {
                        d.apply_change(change);
                    }
                    // 若同一记录意外出现在多份退出备份中，也交由用户选择，避免误判。
                    if d.restore.is_none() && d.copy_name.is_none() && d.picking.is_none()
                        && let Some(run) = &d.good_run
                    {
                        let mut matches = d.entries.iter()
                            .filter(|entry| entry.good_run.as_ref() == Some(run));
                        if let Some(entry) = matches.next() && matches.next().is_none() {
                            d.restore = Some(Restore::snapshot(entry));
                        }
                    }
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
        let mut change = None;
        let title = match &d.item {
            Some(item) => format!("{}   ·   {}", tr("实例历史"), item.label()),
            None if english() => "Backup center".to_owned(),
            None => "备份中心".to_owned(),
        };
        let mut close = false;
        let result = dialogs::modal("instance-history").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width()-60.).clamp(186.,650.));
            dialogs::heading(ui,"history",&title,MINT);
            // 低矮窗口中连同确认提示和操作区一起滚动，确保按钮始终可以到达。
            // 各层独立记住滚动位置，从列表底部进入确认页时从标题开始阅读。
            let confirming = d.discard.is_some() || d.restore.is_some() || d.copy_name.is_some();
            ScrollArea::vertical().id_salt(("history-body", confirming))
                .max_height((ctx.content_rect().height()-112.).max(68.)).show(ui, |ui| {
            if let Some(entry) = &d.discard {
                // 二次确认展示明确的实例、时间、快照原因和占用，取消不触发任何文件操作。
                ui.add(Label::new(format!("{}  ·  {}", entry.id, entry.label)).wrap());
                ui.colored_label(AMBER, format!("{}  ·  {}", usage_text(entry.usage.bytes),
                    local("将这份完整快照移到系统回收站？", "Move this full snapshot to the system trash?")));
                ui.with_layout(Layout::right_to_left(Align::Center).with_main_wrap(true), |ui| {
                    if button(ui, "trash", local("移到回收站", "Move to trash"), false).clicked() {
                        change = Some((entry.clone(), true));
                    }
                    close = button(ui, "", tr("取消"), false).clicked();
                });
            } else if let Some(restore) = &mut d.restore {
                let entry = &restore.entry;
                // 只有清单明确属于当前实例时，才显示原地替换入口及该实例的正常退出匹配提示。
                // 与后台恢复校验一致：同名目录、缺失身份和全局入口都不能授权覆盖。
                let original = restore.original(d.item.as_ref());
                if original.is_some() && d.good_run.is_some() && entry.good_run == d.good_run {
                    ui.colored_label(MINT, if english(){"Matches the last successful exit"}else{"与上次正常退出记录匹配"});
                }
                ui.add(Label::new(format!("{}   ·   {}",entry.id,entry.label)).wrap());
                let Some(item) = original else {
                    // 跨实例导入与备份中心共用新建流程，不借用当前实例的名称或替换警告。
                    let warning = if d.item.is_some() {
                        local("备份与当前实例的标识不匹配，不会替换当前实例。请仅恢复可信备份。",
                            "The backup does not match this instance and will not replace it. Only restore trusted backups.")
                    } else {
                        local("请仅恢复可信备份。现有实例将保留。", "Only restore trusted backups. Existing instances will be kept.")
                    };
                    ui.add(Label::new(RichText::new(warning).color(AMBER)).wrap());
                    let valid = dialogs::instance_name_field(ui, &mut restore.new_name, &restore.suggested_name);
                    ui.with_layout(Layout::right_to_left(Align::Center).with_main_wrap(true),|ui|{
                        if ui.add_enabled_ui(valid && self.transfer.is_none(),|ui| button(ui,"copy",if english(){"Restore as new"}else{"恢复为新实例"},true)).inner.clicked(){
                            let name = if restore.new_name.trim().is_empty() {
                                restore.suggested_name.clone()
                            } else {
                                restore.new_name.trim().to_owned()
                            };
                            create = Some((entry.clone(), name));
                        }
                        if button(ui,"",tr("取消"),false).clicked(){close=true;}
                    });
                    return;
                };
                // 只有本机受管记录才提供局部回退。两种模式互斥，窄窗用自然换行保留完整的操作含义。
                if entry.usage.manageable {
                    ui.horizontal_wrapped(|ui| {
                        ui.selectable_value(&mut restore.environment_only, false, local("完整实例", "Full instance"));
                        ui.selectable_value(&mut restore.environment_only, true, local("仅游戏环境", "Game environment only"));
                    });
                }
                if restore.environment_only {
                    ui.add(Label::new(RichText::new(local(
                        "只回退游戏版本、加载器、模组及模组配置。保留当前存档、截图和游玩记录，并在回退前创建完整快照。",
                        "Roll back the game version, loader, mods and mod configs. Keep current worlds, screenshots and play history. A full snapshot will be saved first."
                    )).color(MINT)).wrap());
                    ui.add(Label::new(RichText::new(local(
                        "旧环境可能无法安全打开新版世界，请仅使用可信快照。",
                        "Older versions may damage newer worlds. Use only trusted snapshots."
                    )).color(AMBER)).wrap());
                    ui.with_layout(Layout::right_to_left(Align::Center).with_main_wrap(true), |ui| {
                        if button(ui, "history", local("回退游戏环境", "Roll back environment"), true).clicked() {
                            action = Some(Operation::Environment(entry.clone()));
                        }
                        close = button(ui, "", tr("取消"), false).clicked();
                    });
                    return;
                }
                ui.colored_label(AMBER,if english(){"Replacing the instance will also replace its worlds. A snapshot will preserve the current state. Only use trusted backups."}else{"替换原实例会同时替换存档。当前版本会自动保留为快照。请仅恢复可信来源的备份。"});
                ui.with_layout(Layout::right_to_left(Align::Center).with_main_wrap(true),|ui|{
                    // 单独恢复时沿用受信任的本机实例名，目录冲突由发布流程避让。原实例保留原样。
                    if button(ui,"copy",if english(){"Restore as new"}else{"恢复为新实例"},true).clicked() {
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
                ui.with_layout(Layout::right_to_left(Align::Center).with_main_wrap(true),|ui|{
                    if ui.add_enabled_ui(valid,|ui| button(ui,"copy",tr("复制实例"),true)).inner.clicked(){
                        action=Some(Operation::Duplicate(if name.trim().is_empty(){item.name.clone()}else{name.trim().to_owned()}));
                    }
                    if button(ui,"",tr("取消"),false).clicked(){close=true;}
                });
            }else{
                if let Some(task) = &self.history_change {
                    // 关闭仅收起面板，固定或回收始终由主窗口等待，不重复提交。
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label(task.job.snapshot().phase);
                    });
                    close = button(ui, "", tr("关闭"), false).clicked();
                    return;
                }
                ui.horizontal_wrapped(|ui|{
                    if d.item.is_some() {
                    if button(ui,"add",tr("创建快照"),true).clicked(){action=Some(Operation::Save(None));}
                    if button(ui,"copy",tr("复制实例"),false).clicked(){d.copy_name=Some(String::new());}
                    if icon(ui,"upload",tr("备份到…")).clicked() && let Some(path)=rfd::FileDialog::new().set_title(tr("备份到…")).pick_folder(){action=Some(Operation::Save(Some(path)));}
                    }
                    if icon(ui,"download",tr("从备份恢复…")).clicked() && d.picking.is_none(){
                        d.error.clear();
                        d.picking=Some(Task::start(ctx,"读取备份",move |_| {
                            rfd::FileDialog::new().set_title(tr("从备份恢复…")).pick_folder().map(Restore::from_folder).transpose()
                        }));
                    }
                });
                ui.separator();
                // 汇总值只包含当前入口的记录。未知容量明确标注，避免把漏算结果当成精确总数。
                let total = d.entries.iter().try_fold(0u64, |sum, e| sum.checked_add(e.usage.bytes?));
                if d.loading.is_none() {
                    ui.horizontal_wrapped(|ui| {
                        if !d.entries.is_empty() {
                            let count = d.entries.len();
                            let caption = if english() { format!("{count} snapshots") } else { format!("{count} 份快照") };
                            ui.colored_label(MINT, format!("{caption}  ·  {}", usage_text(total)))
                                .on_hover_text(local("文件逻辑大小，移入回收站后仍可能占用磁盘", "Logical size. Trash may still use disk space."));
                        }
                        if let Some(editor) = &mut d.policy {
                            editor.header(ui, d.entries.len(), total);
                        }
                    });
                }
                if let (Some(editor), Some(item)) = (&mut d.policy, &d.item)
                    && editor.open
                    && let Err(error) = editor.show(ui, &self.lib.root, item)
                {
                    d.error = format!("{error:#}");
                }
                if d.loading.is_some()||d.picking.is_some(){ui.spinner();}
                else if d.good_run.is_some() && !d.entries.iter().any(|e|e.good_run == d.good_run) {
                    ui.colored_label(MUTED,if english(){"No matching exit snapshot. Choose a trusted backup."}else{"没有与上次正常退出匹配的快照，可手动选择可信备份。"});
                }
                else if d.entries.is_empty(){ui.colored_label(MUTED,if english(){"No snapshots yet"}else{"暂无快照"});}
                // 窄窗口将整组操作移到下一行，保留完整的占用与原因区域。
                let narrow = ui.available_width() < 455.;
                let height = if narrow { 90. } else { 54. };
                ScrollArea::vertical().id_salt("snapshot-rows").max_height((ctx.content_rect().height()-304.).clamp(height,340.)).show_rows(ui,height,d.entries.len(),|ui,range|{
                    for i in range{
                        let entry=&d.entries[i];
                        let (_, row) = ui.allocate_space(vec2(ui.available_width(), height));
                        match snapshot_row(ui, row, entry, d.item.is_none(), narrow) {
                            Some(RowAction::Folder) => self.folder(&entry.path),
                            Some(RowAction::Restore) => d.restore = Some(Restore::snapshot(entry)),
                            Some(RowAction::Pin) => change = Some((entry.clone(), false)),
                            Some(RowAction::Trash) => d.discard = Some(entry.clone()),
                            None => (),
                        }
                    }
                });
                if !d.error.is_empty(){ui.colored_label(ERROR,&d.error);}
                ui.with_layout(Layout::right_to_left(Align::Center),|ui|{close=button(ui,"",tr("关闭"),false).clicked();});
            }
            });
        });
        if close || result.should_close() {
            if d.discard.take().is_some() || d.restore.take().is_some() || d.copy_name.take().is_some() {
                self.history = Some(d);
            }
        } else if let Some((entry, recycle)) = change {
            // 文件校验和系统回收均放在后台，不阻塞界面，也不占用实例下载任务的进度槽。
            let root = self.lib.root.clone();
            d.discard = None;
            d.error.clear();
            self.history_change = Some(Task::start(ctx, local("核对快照", "Checking snapshot"), move |job| {
                if recycle {
                    archive::space::recycle(&root, &entry, job)?;
                    Ok((entry.path, None))
                } else {
                    archive::space::toggle_pin(&root, &entry, job)?;
                    Ok((entry.path, Some(!entry.usage.pinned)))
                }
            }));
            self.history = Some(d);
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
        // 比较完成不代表更新完成。调低并发上限时，保留差异选择直到有名额实际应用。
        let has_slot = self.has_installation_slot();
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
                Change::Extension => ("user", MINT, if en { "Keep extra" } else { "保留扩展" }),
                Change::Merge => ("settings", MINT, if en { "Merge keys" } else { "按键合并" }),
                Change::Locked => ("mod-lock", ERROR, if en { "Locked" } else { "版本锁定" }),
                Change::Conflict => ("notice", ERROR, if en { "Conflict" } else { "文件冲突" }),
            };
            // 配置冲突占两行，第一行定位文件及键，第二行同时呈现当前值和新版值；其余预览保持紧凑。
            let height = if plan.setting(0).is_some() { 44. } else { 28. };
            ScrollArea::vertical()
                .id_salt("pack-file-diff")
                .max_height((ctx.content_rect().height() - 260.).clamp(100., 370.))
                .show_rows(ui, height, plan.changes.len(), |ui, range| {
                    for i in range {
                        let choice = plan.choice(i);
                        let (kind, path) = &plan.changes[i];
                        let setting = plan.setting(i);
                        let by_key = setting.is_some();
                        let (icon, color, label) = if by_key {
                            match choice.flatten() {
                                None => ("notice", ERROR, local("键冲突", "Key conflict")),
                                Some(false) => ("shield", MINT, local("本地值", "Local value")),
                                Some(true) => ("download", MINT, local("包内值", "Pack value")),
                            }
                        } else {
                            style(*kind)
                        };
                        let (_, row) = ui.allocate_space(vec2(ui.available_width(), height));
                        glyph(
                            ui,
                            icon,
                            centered(row.left_center() + vec2(12., 0.), 16.),
                            color,
                        );
                        line(
                            ui,
                            rect(row.left() + 30., row.top(), 89., height),
                            label,
                            14.,
                            true,
                            color,
                            Align::Min,
                        );
                        let mut hover = row;
                        if choice.is_some() {
                            hover.max.x -= 66.;
                        }
                        let names = rect(hover.left() + 124., hover.top(), (hover.width() - 128.).max(1.), height);
                        let details = ui.interact(hover, ui.id().with(i), Sense::hover());
                        if let Some((key, current, next)) = setting {
                            let filename = path.rsplit('/').next().unwrap_or(path);
                            let title = format!("{filename}  ·  {key}");
                            crate::design::middle_line(ui, names.with_max_y(names.center().y), &title, 14., false, TEXT);
                            // 两侧各自截短，避免过长的本地值把作者值和操作挤出窄窗口。
                            let values = names.with_min_y(names.center().y);
                            let half = values.center().x;
                            for (area, icon, value) in [
                                (values.with_max_x(half - 3.), "shield", current),
                                (values.with_min_x(half + 3.), "download", next),
                            ] {
                                glyph(ui, icon, centered(area.left_center() + vec2(7., 0.), 13.), MUTED);
                                if area.width() > 20. {
                                    crate::design::middle_line(ui, area.with_min_x(area.left() + 18.), value, 13., false, MUTED);
                                }
                            }
                            details.on_hover_text(format!("{path}\n{key}\n{}: {current}\n{}: {next}",
                                local("本地", "Local"), local("整合包", "Pack")));
                        } else if *kind == Change::Merge && let Some((count, keys)) = plan.merged_keys(path) {
                            let filename = path.strip_prefix(".minecraft/config/").unwrap_or(path);
                            crate::design::middle_line(ui, names, &format!("{filename}  ·  {count}"), 14., false, TEXT);
                            details.on_hover_text(format!("{path}\n{}\n{keys}",
                                local("仅作者修改的键", "Keys changed only by the author")));
                        } else if let Some(next) = plan.replacement(path) {
                            // 同一模组改名时并排列出本地与包内文件，保留两侧版本号，按钮只决定这一对的去留。
                            let left = names.with_max_x(names.center().x - 10.);
                            let right = names.with_min_x(names.center().x + 10.);
                            let old_name = path.rsplit('/').next().unwrap_or(path);
                            let new_name = next.rsplit('/').next().unwrap_or(next);
                            crate::design::middle_line(ui, left, old_name, 14., false, TEXT);
                            glyph(ui, "forward", centered(names.center(), 14.), MUTED);
                            crate::design::middle_line(ui, right, new_name, 14., false, TEXT);
                            // 窄窗口省略文件名中段，悬停仍可核对两份实际路径及其来源。
                            details.on_hover_text(if en {
                                format!("Local: {path}\nPack: {next}")
                            } else {
                                format!("本地：{path}\n整合包：{next}")
                            });
                        } else {
                            line(ui, names, path, 14., false, TEXT, Align::Min);
                            details.on_hover_text(path);
                        }
                        // 只在有分歧的可替换文件旁显示两种选择，保留本地或采用包内状态。
                        if let Some(state) = choice {
                            let controls = ui
                                .new_child(UiBuilder::new().id_salt(("conflict", i)).max_rect(row));
                            for (remote, offset, key, hint) in [
                                (
                                    false,
                                    48.,
                                    "shield",
                                    if by_key {
                                        local("此键保留本地值或删除状态", "Keep this local value or deletion")
                                    } else if en {
                                        "Keep local state"
                                    } else {
                                        "保留本地状态"
                                    },
                                ),
                                (
                                    true,
                                    16.,
                                    "download",
                                    if by_key {
                                        local("此键采用包内值或删除状态", "Use this pack value or deletion")
                                    } else if en {
                                        "Use pack state (including removal)"
                                    } else {
                                        "采用整合包状态，包括移除"
                                    },
                                ),
                            ] {
                                let tone = if state == Some(remote) {
                                    // 这里没有外层分段滑块，选中值需要独立底色，不能仅依靠文字颜色。
                                    Tone::Active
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
                    accept = dialogs::install_button(ui, "update", tr("更新整合包"), true, has_slot);
                }
                cancel = button(ui, "", tr("取消"), false).clicked();
            });
        });
        if cancel || result.should_close() {
            self.confirm_upgrade(false);
        } else if accept {
            self.confirm_upgrade(true);
        }
    }

    pub(super) fn confirm_upgrade(&mut self, accept: bool) {
        // 提交前再核对名额，不丢弃已做的冲突选择；主动放弃和 Esc 则随时可以结束任务。
        if accept && !self.has_installation_slot() {
            return;
        }
        let Some(plan) = self.take_owned_upgrade() else {
            self.warn("下载请求已过期。");
            return;
        };
        if !accept {
            self.end_download(downloads::Outcome::Cancelled);
            return;
        }
        // 先移交计划，再按原有实例写锁检查启动。保留自身 active，不能用全局忙碌判断挡住自己。
        let result = self.start_history(plan.item.clone(), Operation::Upgrade(*plan));
        // 启动失败没有后台结果；成功则等实际应用线程返回后由下载结算统一收尾。
        if result.is_err() {
            self.end_download(downloads::Outcome::Failed);
        }
        self.report(result);
    }
}
