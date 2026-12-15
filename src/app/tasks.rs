//! 安装、启动和 Java 补选之间的事务边界。每次请求独立持有目标、偏好和结果通道。
use super::*;

pub(super) enum Prompt {
    Java {
        id: String,
        major: u32,
        reply: Sender<PathBuf>,
        job: Job,
    },
    Manual(packs::Manual),
    Playing(Job),
}

#[derive(Clone)]
pub(super) struct Hooks {
    pub send: Sender<Prompt>,
    pub ctx: Context,
}

impl Hooks {
    fn send(&self, event: Prompt) {
        if self.send.send(event).is_ok() {
            self.ctx.request_repaint();
        }
    }
}

/// 探测前固定全局和实例偏好。等待选择时不持有配置锁，也不阻塞主窗口。
#[derive(Clone)]
struct Selection {
    id: String,
    preferred: Option<PathBuf>,
    hooks: Hooks,
}

impl Selection {
    fn new(app: &Launcher, id: &str) -> Self {
        Self {
            id: id.to_owned(),
            preferred: app.lib.preferred(id),
            hooks: app.hooks.clone(),
        }
    }

    fn resolve(&self, version: &Value, job: &Job) -> Result<(java::Runtime, bool)> {
        let major = game::required_java(version)?;
        job.progress(&format!("查找 Java {major}"), 0, 0);
        if let Some(runtime) = java::select(major, self.preferred.as_deref(), job)? {
            return Ok((runtime, false));
        }
        job.progress(&format!("等待选择 Java {major}"), 0, 0);
        let (reply, receiver) = mpsc::channel();
        self.hooks.send(Prompt::Java {
            id: self.id.clone(),
            major,
            reply,
            job: job.clone(),
        });
        loop {
            job.check()?;
            match receiver.recv_timeout(Duration::from_millis(100)) {
                Ok(path) => {
                    // 用户补选后再次检查入口，不能只凭扫描到的 release 文件运行未知程序。
                    let runtime = java::probe(&path, job)?;
                    ensure!(runtime.compatible(major), "请选择适用的 Java {major}。");
                    return Ok((runtime, true));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => anyhow::bail!("任务已取消。"),
            }
        }
    }
}

pub(super) struct Play {
    pub item: Instance,
    pub playing: bool,
    metadata: Value,
    jvm: Vec<String>,
    selection: Selection,
    task: Option<Task<()>>,
}

impl Play {
    /// 选择 Java 和核验本地文件期间均可撤回，实际取消还需与进程创建竞争提交权。
    pub(super) fn can_cancel(&self) -> bool {
        self.task.as_ref().is_some_and(|task| task.job.can_cancel())
    }

    pub(super) fn cancel(&self) {
        if let Some(task) = &self.task {
            task.job.cancel();
        }
    }

    pub(super) fn label(&self) -> &'static str {
        if self.playing {
            return "游戏运行中";
        }
        if let Some(task) = &self.task
            && task.job.can_cancel()
        {
            let phase = task.job.snapshot().phase;
            if phase.contains("Java") {
                return "等待 Java…";
            }
            if phase.contains("校验") {
                return "校验文件…";
            }
        }
        "正在启动…"
    }
}

pub(super) struct Confirmation {
    pub pack: packs::Preview,
    pub target: Option<Instance>,
    pub choices: Vec<packs::Choice>,
    pub loading: Option<Task<Vec<packs::Choice>>>,
    pub chosen: HashSet<u64>,
    pub expanded: bool,
    pub error: String,
}

impl Confirmation {
    fn new(pack: packs::Preview, target: Option<Instance>) -> Self {
        Self {
            pack,
            target,
            choices: vec![],
            loading: None,
            chosen: HashSet::new(),
            expanded: false,
            error: String::new(),
        }
    }
}

/// 新建实例与修复是互斥的操作。修复从现有 MMC 组件取版本，不能再次弹出选择窗口。
pub(super) enum GameRequest {
    Install {
        mc: String,
        name: String,
        loader: Option<game::LoaderSelection>,
    },
    Repair(Instance),
}

pub(super) enum ModChange {
    Toggle,
    Recycle,
    Update(Box<(packs::Project, packs::Release)>),
}

// 批量启停指定最终状态，混合选择时不会将已达到目标状态的文件反向切换。
#[derive(Clone, Copy)]
pub(super) enum Batch {
    Enable(bool),
    Recycle,
    UpdateAll,
}

enum Completed {
    ModChanged,
    ModBatch(String, Vec<String>),
    Preview(Box<Confirmation>),
    Published { id: String, java: Option<PathBuf> },
}

pub(super) struct Transfer {
    pub title: String,
    pub follow: bool,
    pub uses_java: bool,
    pub target: String,
    pub repair: String,
    task: Option<Task<Completed>>,
}

impl Transfer {
    fn new(title: String, task: Task<Completed>) -> Self {
        Self {
            title,
            follow: true,
            uses_java: false,
            target: String::new(),
            repair: String::new(),
            task: Some(task),
        }
    }
    pub fn job(&self) -> &Job {
        &self.task.as_ref().expect("正在运行的任务").job
    }
}

impl Launcher {
    /// 同一目录仍然互斥，避免两份客户端同时写入存档。不同实例各自解析账号、Java 与 JVM 参数。
    pub(super) fn in_use(&self, id: &str) -> bool {
        self.runs.contains_key(id) || self.authorizing.as_ref().is_some_and(|p| p.item.id == id)
    }

    pub(super) fn can_launch(&self, item: &Instance) -> bool {
        !self.in_use(&item.id)
            && self.authorizing.is_none()
            && !self.settings.removing()
            && self
                .transfer
                .as_ref()
                .is_none_or(|t| t.target != item.id && t.repair != item.version)
    }

    pub(super) fn can_repair(&self, item: &Instance) -> bool {
        self.transfer.is_none()
            && !(self.settings.removing() && matches!(item.loader.as_str(), "forge" | "neoforge"))
            && !self
                .runs
                .values()
                .chain(self.authorizing.iter())
                .any(|p| p.item.version == item.version)
    }

    pub(super) fn start_play(&mut self, item: Instance) -> Result<()> {
        ensure!(self.can_launch(&item), "当前实例正在使用或更新。");
        let account = self.lib.accounts.first().context("请先选择账号。")?.clone();
        // 启动前先提交设置窗口中仍在等待合并写入的有效草稿，避免取到上一次输入。
        self.settings.flush_jvm(&mut self.lib)?;
        // 点击时即截取启动参数。后续登录、查找或补选过程中修改设置只影响下一次启动。
        let jvm = self
            .lib
            .jvm(&item.id)?
            .effective(&self.lib.jvm("")?)
            .build()?;
        let metadata = item.metadata()?;
        let selection = Selection::new(self, &item.id);
        self.authorizing = Some(Play {
            item,
            playing: false,
            metadata,
            jvm,
            selection,
            task: None,
        });
        self.leave_transfer();
        if account.offline() {
            self.launch_verified(Player {
                account,
                access_token: String::new(),
                xuid: String::new(),
            });
        } else {
            let mut login = Login::for_launch(account);
            login.begin(&self.ctx, Method::Resume, self.player.clone());
            self.login = Some(login);
        }
        Ok(())
    }

    pub(super) fn launch_verified(&mut self, player: Player) {
        // 搜索期间的临时选择只有在用户真正启动后才持久化，不在异步回调中覆盖后续的手动选择。
        let Some(mut play) = self.authorizing.take() else {
            return;
        };
        let id = play.item.id.clone();
        let last = self.lib.set_last(&id);
        self.report(last);
        let root = self.lib.root.clone();
        let game_dir = play.item.game_dir();
        let metadata = std::mem::take(&mut play.metadata);
        let jvm = std::mem::take(&mut play.jvm);
        let selection = play.selection.clone();
        // 每次启动都建立新的内存缓冲，旧实例的输出和退出通知不会被路由到当前选中的实例。
        let console = game::Console::default();
        self.consoles.insert(id.clone(), console.clone());
        if let Some(view) = self.log_view.as_mut().filter(|v| v.id == id) {
            *view = instances::LogView::new(&id);
        }
        console.push(
            &format!(
                "正在启动 {} · Minecraft {}",
                play.item.label(),
                play.item.version
            ),
            false,
        );
        play.task = Some(Task::start(&self.ctx, "查找 Java", move |job| {
            let (java, _) = selection.resolve(&metadata, job)?;
            let mut child = game::launch(
                &root, &game_dir, &metadata, &java, &player, &jvm, job, &console,
            )?;
            console.push("已启动游戏进程", false);
            selection.hooks.send(Prompt::Playing(job.clone()));
            let status = child.wait().context("无法获取游戏退出状态。")?;
            ensure!(
                status.success(),
                "游戏异常退出（{}），可打开实例的实时日志查看输出。",
                status
                    .code()
                    .map_or_else(|| "未知代码".to_owned(), |n| n.to_string())
            );
            Ok(())
        }));
        self.runs.insert(id, play);
    }

    pub(super) fn download(&mut self, request: GameRequest) {
        if self.transfer.is_some() {
            return;
        }
        // 确认时一次性锁定原版版本、加载器版本与任务名称。后续切页面或刷新清单不改变本次操作。
        let (mc, title, target, uses_java) = match &request {
            GameRequest::Install { mc, name, loader } => {
                let uses_java = loader
                    .as_ref()
                    .is_some_and(|selected| selected.kind.needs_java());
                if uses_java && self.settings.removing() {
                    self.warn("正在移除 Java，请稍后再安装此加载器。");
                    return;
                }
                // 任务栏显示本次实例名称，加载器信息仅用于展示，不写入目录名。
                let default = format!("Minecraft {mc}");
                let Some(mut title) =
                    self.report(Instance::creation_name(name, &default).map(str::to_owned))
                else {
                    return;
                };
                if let Some(selected) = loader {
                    title.push_str(&format!(
                        " · {} {}",
                        home::loader_title(selected.kind.id()),
                        selected.version
                    ));
                }
                (mc.clone(), title, String::new(), uses_java)
            }
            GameRequest::Repair(item) => {
                if !self.can_repair(item) {
                    return;
                }
                (
                    item.version.clone(),
                    format!("修复 {}", item.label()),
                    item.id.clone(),
                    matches!(item.loader.as_str(), "forge" | "neoforge"),
                )
            }
        };
        let root = self.lib.root.clone();
        let mirror = self.lib.mirror();
        let entry = json!({"id":mc});
        let selection = Selection::new(self, &target);
        let task = Task::start(&self.ctx, "准备游戏文件", move |job| {
            // 所有加载器共享已核验的原版文件。安装需要 Java 时只使用本次清单所要求的主版本。
            let version = game::install(&root, &entry, mirror, job)?;
            match request {
                GameRequest::Install { name, loader, .. } => {
                    let (java, picked) = if uses_java {
                        let (runtime, explicit) = selection.resolve(&version, job)?;
                        (Some(runtime.path), explicit)
                    } else {
                        (None, false)
                    };
                    let id = library::publish_game(
                        &root,
                        &version,
                        &name,
                        loader.as_ref(),
                        java.as_deref(),
                        job,
                    )?;
                    // 用户补选过的 Java 仅关联新实例，自动找到的路径继续跟随全局偏好。
                    Ok(Completed::Published {
                        id,
                        java: java.filter(|_| picked),
                    })
                }
                GameRequest::Repair(inst) => {
                    // 仅修复原实例已经登记的加载器。依赖完好时不需要额外查找 Java。
                    inst.check_repair_target(&root)?;
                    let pending = game::repair_loader(
                        &root,
                        &inst.game_dir(),
                        &version,
                        &inst.loader,
                        &inst.loader_version,
                        || Ok(selection.resolve(&version, job)?.0.path),
                        job,
                    )?;
                    job.commit()?;
                    job.progress("登记实例", 0, 0);
                    let id = library::publish_repair(&root, &version, &inst)?;
                    if let Some(loader) = pending {
                        loader.publish()?;
                    }
                    Ok(Completed::Published { id, java: None })
                }
            }
        });
        let mut transfer = Transfer::new(title, task);
        transfer.uses_java = uses_java;
        if !target.is_empty() {
            transfer.repair = mc;
            transfer.target = target;
        }
        self.transfer = Some(transfer);
    }

    pub(super) fn local_zip(&mut self, path: PathBuf) {
        if self.transfer.is_some() || self.preview.is_some() {
            return;
        }
        let title = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let task = Task::start(&self.ctx, "读取整合包", move |job| {
            let preview = packs::local_zip(&path, job)?;
            Ok(Completed::Preview(Box::new(Confirmation::new(
                preview, None,
            ))))
        });
        self.transfer = Some(Transfer::new(title, task));
    }

    pub(super) fn prepare_pack(
        &mut self,
        project: packs::Project,
        release: packs::Release,
        local: Option<PathBuf>,
        target: Option<Instance>,
        loader: String,
    ) {
        if self.transfer.is_some() || self.preview.is_some() {
            return;
        }
        let root = self.lib.root.clone();
        let options = self.lib.options();
        let hooks = self.hooks.clone();
        let title = project.name.clone();
        let target_id = target.as_ref().map(|v| v.id.clone()).unwrap_or_default();
        if self.in_use(&target_id) {
            self.warn("请先退出目标实例，再安装模组或资源。");
            return;
        }
        let task = Task::start(&self.ctx, "核对版本", move |job| {
            let target_data = target.as_ref().map(Instance::target);
            let pack = packs::preview(
                &root,
                &project,
                &release,
                local.as_deref(),
                target_data.as_ref(),
                &loader,
                &options,
                &|manual| hooks.send(Prompt::Manual(manual)),
                job,
            )?;
            Ok(Completed::Preview(Box::new(Confirmation::new(
                pack, target,
            ))))
        });
        let mut transfer = Transfer::new(title, task);
        transfer.target = target_id;
        self.transfer = Some(transfer);
    }

    pub(super) fn install_pack(&mut self, confirmation: Confirmation) -> Result<()> {
        ensure!(self.transfer.is_none(), "当前已有安装任务。");
        let Confirmation {
            pack,
            target,
            chosen,
            ..
        } = confirmation;
        let target_id = target.as_ref().map(|i| i.id.clone()).unwrap_or_default();
        ensure!(
            target.is_none() || !self.in_use(&target_id),
            "目标实例正在启动或运行。"
        );
        let needs_java = pack.needs_java();
        ensure!(
            !needs_java || !self.settings.removing(),
            "正在移除 Java，请稍后再试。"
        );
        let selection = Selection::new(self, &target_id);
        let chosen = chosen.into_iter().collect::<Vec<_>>();
        let title = pack.install_title()?.to_owned();
        let root = self.lib.root.clone();
        let mirror = self.lib.mirror();
        let options = self.lib.options();
        let task = Task::start(&self.ctx, "准备安装", move |job| {
            // 整合包先取得匹配的原版文件。向既有实例添加内容只读取本地版本，不重新安装游戏。
            let vanilla = match &target {
                Some(inst) => inst.metadata()?,
                None => game::install(&root, &json!({"id":pack.mc}), mirror, job)?,
            };
            let (java, picked) = if needs_java {
                let (runtime, explicit) = selection.resolve(&vanilla, job)?;
                (Some(runtime.path), explicit)
            } else {
                (None, false)
            };
            let path = packs::install(
                &root,
                &pack,
                &chosen,
                &vanilla,
                java.as_deref(),
                &options,
                &|manual| selection.hooks.send(Prompt::Manual(manual)),
                job,
            )?;
            // 到达这里时，整合包和 MMC 索引已一起发布，UI 只需重新读取实例目录。
            let id = path
                .file_name()
                .and_then(|s| s.to_str())
                .context("实例目录名称无效。")?
                .to_owned();
            Ok(Completed::Published {
                id,
                java: if picked && target.is_none() {
                    java
                } else {
                    None
                },
            })
        });
        let mut transfer = Transfer::new(title, task);
        transfer.target = target_id;
        // 连续添加模组时保留当前项目和检索条件，安装成功由底栏反馈。
        transfer.follow = !matches!(self.page, Page::Mods(_)) || transfer.target.is_empty();
        transfer.uses_java = needs_java;
        self.transfer = Some(transfer);
        Ok(())
    }

    /// 所有写操作由主窗口托管。切换目录不取消已确认的更新，目标实例在完成前不能启动。
    pub(super) fn change_mod(
        &mut self,
        target: &Instance,
        item: packs::managed::Item,
        change: ModChange,
    ) -> Result<()> {
        ensure!(
            self.transfer.is_none() && self.preview.is_none() && !self.in_use(&target.id),
            "请先退出游戏或等待当前任务完成。"
        );
        ensure!(
            self.lib.instance(&target.id) == Some(target),
            "实例已变化，请刷新后重试。"
        );
        let root = self.lib.root.clone();
        let options = self.lib.options();
        let hooks = self.hooks.clone();
        let instance = target.clone();
        let title = item.name.clone();
        let phase = match &change {
            ModChange::Toggle if item.enabled => "禁用模组",
            ModChange::Toggle => "启用模组",
            ModChange::Recycle => "移到回收站",
            ModChange::Update(_) => "更新模组",
        };
        let task = Task::start(&self.ctx, phase, move |job| {
            let dest = instance.target();
            match change {
                ModChange::Toggle => packs::managed::toggle(&root, &dest, &item, job)?,
                ModChange::Recycle => packs::managed::remove(&root, &dest, &item, job)?,
                ModChange::Update(selected) => {
                    // 沿用下载页的清单、受限文件补齐与下载来源校验，确认的版本不能在后台变动。
                    let (project, release) = *selected;
                    let prompt = |manual| hooks.send(Prompt::Manual(manual));
                    let preview = packs::preview(
                        &root,
                        &project,
                        &release,
                        None,
                        Some(&dest),
                        &dest.loader,
                        &options,
                        &prompt,
                        job,
                    )?;
                    packs::update(
                        &root,
                        &item,
                        &preview,
                        &instance.metadata()?,
                        &options,
                        &prompt,
                        job,
                    )?;
                }
            }
            Ok(Completed::ModChanged)
        });
        let mut transfer = Transfer::new(title, task);
        transfer.target.clone_from(&target.id);
        transfer.follow = false;
        self.transfer = Some(transfer);
        Ok(())
    }

    /// 批量操作只持有一次实例写锁，每个文件仍通过单项事务校验并提交。
    pub(super) fn change_mods(
        &mut self,
        target: &Instance,
        mut items: Vec<packs::managed::Item>,
        action: Batch,
    ) -> Result<()> {
        ensure!(
            self.transfer.is_none() && self.preview.is_none() && !self.in_use(&target.id),
            "请先退出游戏或等待当前任务完成。"
        );
        ensure!(
            self.lib.instance(&target.id) == Some(target),
            "实例已变化，请刷新后重试。"
        );
        if let Batch::Enable(enabled) = action {
            items.retain(|item| item.enabled != enabled);
        }
        if items.is_empty() {
            return Ok(());
        }
        let label = match action {
            Batch::Enable(true) => "启用",
            Batch::Enable(false) => "禁用",
            Batch::Recycle => "移到回收站",
            Batch::UpdateAll => "更新",
        };
        let title = format!("{} · 批量{label}", target.name);
        let root = self.lib.root.clone();
        let instance = target.clone();
        let options = self.lib.options();
        let hooks = self.hooks.clone();
        let task = Task::start(&self.ctx, "准备批量操作", move |job| {
            let dest = instance.target();
            // 更新使用完整快照并重新检查兼容版本，不要求先手动检查，避免使用过期的下载信息。
            if matches!(action, Batch::UpdateAll) {
                packs::refresh();
                let summary = packs::updates::update_all(
                    &root,
                    &dest,
                    &items,
                    &instance.metadata()?,
                    &options,
                    &|manual| hooks.send(Prompt::Manual(manual)),
                    job,
                )?;
                return Ok(Completed::ModBatch(
                    format!(
                        "已更新 {} 个模组，跳过 {} 个",
                        summary.updated, summary.skipped
                    ),
                    summary.failed,
                ));
            }
            // 逐项核对原始文件，单项失败只记录其原因，已完成的改动不会因取消而丢失。
            let mut failed = Vec::new();
            for (index, item) in items.iter().enumerate() {
                job.check()?;
                let child = job.batch_item(index + 1, items.len(), &item.name);
                let result = match action {
                    Batch::Enable(_) => packs::managed::toggle(&root, &dest, item, &child),
                    Batch::Recycle => packs::managed::remove(&root, &dest, item, &child),
                    Batch::UpdateAll => unreachable!(),
                };
                if let Err(error) = result {
                    job.check()?;
                    let reason = format!("{} · {error:#}", item.file);
                    eprintln!("批量{label}失败，{reason}");
                    failed.push(reason);
                }
            }
            let count = items.len() - failed.len();
            let message = if matches!(action, Batch::Recycle) {
                format!("已将 {count} 个模组移到回收站")
            } else {
                format!("已{label} {count} 个模组")
            };
            Ok(Completed::ModBatch(message, failed))
        });
        let mut transfer = Transfer::new(title, task);
        transfer.target.clone_from(&target.id);
        transfer.follow = false;
        self.transfer = Some(transfer);
        Ok(())
    }

    fn poll_transfer(&mut self) -> Result<()> {
        let Some(transfer) = &mut self.transfer else {
            return Ok(());
        };
        let Some(result) = Task::take(&mut transfer.task) else {
            return Ok(());
        };
        let transfer = self.transfer.take().expect("有完成结果的安装任务");
        // 操作失败也重新扫描，避免外部移动或替换之后还显示过期的文件状态。
        if self.page == Page::Mods(None)
            && let Some(work) = &mut self.mods
            && work.id == transfer.target
            && let Some(target) = self.lib.instance(&work.id)
        {
            work.installed
                .after_change(&self.ctx, &self.lib.root, target);
        }
        match result? {
            Completed::ModChanged => {}
            Completed::ModBatch(summary, failed) => {
                // 成功时仅短暂显示汇总，出现失败时保留可滚动的逐文件错误供核对。
                if failed.is_empty() {
                    let duration = Duration::from_secs(4);
                    self.notice = Some((summary, Instant::now() + duration));
                    self.ctx.request_repaint_after(duration);
                } else {
                    self.warn(format!(
                        "{summary}，{} 个失败。\n\n{}",
                        failed.len(),
                        failed.join("\n")
                    ));
                }
            }
            Completed::Preview(dialog) => {
                if !self.closing {
                    // 预览查询期间实例可能已被外部移走，不能让迟到的结果再次打开旧目标。
                    ensure!(
                        dialog
                            .target
                            .as_ref()
                            .is_none_or(|item| self.lib.instance(&item.id) == Some(item)),
                        "目标实例已变化，请重新选择。"
                    );
                    self.preview = Some(*dialog)
                }
            }
            Completed::Published { id, java } => {
                self.lib
                    .scan()
                    .context("文件已写入，但无法刷新实例列表。")?;
                ensure!(
                    self.lib.instance(&id).is_some(),
                    "文件已写入，但实例索引未通过检查，请检查实例目录。"
                );
                if let Some(path) = java {
                    // 目录提交已完成，附加偏好写入失败不能让用户误以为安装失败而再次创建相同实例。
                    let saved = self
                        .lib
                        .set_java(&id, Some(&path))
                        .context("实例已安装，但未能保存所选的 Java。");
                    self.report(saved);
                }
                if transfer.follow
                    && self.login.is_none()
                    && self.authorizing.is_none()
                    && !self.closing
                {
                    self.switch(Page::Library);
                    self.filter.clear();
                    self.catalog.reset_scroll = true;
                    self.select_instance(&id);
                } else {
                    // 用户已经在别的页面或切换了实例，保留当前搜索条件和选中项。
                    if self.lib.instance(&self.current).is_none() {
                        self.select_instance(&id);
                    }
                    self.notice = Some((
                        format!("{}   ·   已完成", transfer.title),
                        Instant::now() + Duration::from_secs(3),
                    ));
                    self.ctx.request_repaint_after(Duration::from_secs(3));
                }
                // 沿用安装任务决定的页面与选中项，再更新依赖实例库的控件。
                self.instances_changed();
            }
        }
        Ok(())
    }

    pub(super) fn poll_tasks(&mut self) {
        // 采用有类型的任务结果。后台 UI 请求经同一事件队列到达，避免不同操作共享 Java 或缺件结果。
        while let Ok(event) = self.events.try_recv() {
            match event {
                Prompt::Manual(manual) => self.manual.push_back(manual),
                Prompt::Java {
                    id,
                    major,
                    reply,
                    job,
                } => self
                    .settings
                    .request(&self.ctx, &self.lib, &id, major, reply, job),
                Prompt::Playing(job) => {
                    if let Some(play) = self
                        .runs
                        .values_mut()
                        .find(|p| p.task.as_ref().is_some_and(|t| t.job.same_task(&job)))
                    {
                        play.playing = true;
                        // 保留启动器可见，便于继续启动另一实例或查看输出。
                    }
                }
            }
        }
        self.manual.retain(|request| !request.closed());
        if let Some(result) = Task::take(&mut self.catalog.request) {
            match result {
                Ok(items) => {
                    self.catalog.items = items;
                    self.catalog.reset_scroll = true;
                }
                Err(e) if self.catalog.items.is_empty() => self.catalog.error = format!("{e:#}"),
                Err(e) => self.warn(e),
            }
        }
        let update = self.poll_transfer();
        self.report(update);
        // 先收集已结束的任务再更新界面，任何一个进程退出都不改变其他实例的选择与运行状态。
        let mut finished = Vec::new();
        self.runs.retain(|id, play| {
            let Some(result) = Task::take(&mut play.task) else {
                return true;
            };
            finished.push((id.clone(), play.item.label().to_owned(), result));
            false
        });
        for (id, name, result) in finished {
            let text = match &result {
                Ok(()) => "游戏已退出".to_owned(),
                Err(error) => format!("{error:#}"),
            };
            if let Some(console) = self.consoles.get(&id) {
                console.push(&text, result.is_err());
            }
            if result.is_err() && text != "任务已取消。" {
                self.warn(format!("{name}\n{text}"));
            }
        }
        // 只有用户关窗触发的后台托管需要还原窗口。正常游戏退出不打断其他窗口。
        if self.runs.is_empty() && std::mem::take(&mut self.minimized_for_games) {
            self.ctx
                .send_viewport_cmd(ViewportCommand::Minimized(false));
        }
    }

    pub(super) fn close_request(&mut self, ctx: &Context) {
        if ctx.input(|i| i.viewport().close_requested()) {
            // 提交若已开始就只能最小化，不能让游戏脱离主进程管理。
            let committed = |p: &Play| {
                p.task
                    .as_ref()
                    .is_some_and(|t| !t.job.can_cancel() && !t.job.cancelled())
            };
            if !self.runs.values().any(committed) {
                for play in self.runs.values() {
                    play.cancel();
                }
            }
            // 取消与启动提交竞争同一原子状态，必须复查以免关闭已成功启动的进程管道。
            if self.runs.values().any(committed) {
                self.minimized_for_games = true;
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                return;
            }
            // 合并保存尚未到期的设置，写入失败时保留可编辑窗口，用户仍能修正问题。
            if let Err(error) = self.settings.flush_jvm(&mut self.lib) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.closing = false;
                self.warn(error);
                return;
            }
            self.authorizing = None;
            if !self.runs.is_empty() || self.transfer.is_some() || self.settings.active() {
                // 等待已经进入不可中断阶段的后台发布。启动器退出前完成凭据回写和暂存区释放。
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.closing = true;
                self.settings.cancel();
                if let Some(t) = &self.transfer {
                    t.job().cancel();
                }
            }
            self.login = None;
        }
        if self.closing
            && self.runs.is_empty()
            && self.transfer.is_none()
            && !self.settings.active()
        {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}
