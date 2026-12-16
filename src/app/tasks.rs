//! 安装、启动和 Java 补选之间的事务边界。每次请求独立持有目标、偏好和结果通道。
use super::*;
use crate::global::Global;
use std::{process::ExitStatus, sync::Arc};

pub(super) enum Prompt {
    Java {
        id: String,
        major: u32,
        reply: Sender<PathBuf>,
        job: Job,
    },
    Manual(packs::Manual),
    Playing(Job, Instant),
    WindowReady(Job),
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

    /// 首次启动与手动修复走同一套加载器校验。只有首次启动会复用安装阶段选中的 Java。
    fn repair(
        &self,
        root: &Path,
        inst: &Instance,
        version: &Value,
        first_launch: bool,
        job: &Job,
    ) -> Result<(String, Option<java::Runtime>)> {
        inst.check_repair_target(root)?;
        // 双加载器的附加组件使用独立的固定摘要，修复原有 Forge 时也要核对它。
        if let Some(build) = &inst.extra_lite {
            game::liteloader::libraries(root, &inst.version, build, job, true)?;
        }
        let mut selected = None;
        let pending = game::repair_loader(
            root,
            &inst.game_dir(),
            version,
            &inst.loader,
            &inst.loader_version,
            || {
                // Forge 安装器可能需要用户手选运行时。同一次启动只应弹出一次选择框。
                let runtime = self.resolve(version, job)?.0;
                let path = runtime.path.clone();
                selected = Some(runtime);
                Ok(path)
            },
            job,
        )?;
        // 从其他启动器直接拷入的实例只创建缺失的运行记录。在网络请求期间，外部写入优先。
        let _guard = inst.cover_guard()?;
        if first_launch {
            ensure!(
                inst.needs_preparation()?,
                "准备期间实例记录已变化，请刷新后再启动。"
            );
            // 保护这一步写盘，同时保留父任务的取消能力，之后仍可取消 Java 探测或游戏启动。
            job.batch_item(1, 1, "登记实例").commit()?;
        } else {
            job.commit()?;
        }
        job.progress("登记实例", 0, 0);
        let id = library::publish_repair(root, version, inst)?;
        if let Some(loader) = pending {
            loader.publish()?;
        }
        Ok((id, selected))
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
    pub started: Option<Instant>,
    pub options: Arc<Global>,
    // 退出后命令可独立取消，不能把它的耗时计入游戏，或把命令失败当作游戏崩溃。
    pub finishing: bool,
    quit: bool,
    jvm: Vec<String>,
    selection: Selection,
    task: Option<Task<PlayResult>>,
}

enum PlayResult {
    Exited(ExitStatus, Duration, Box<game::Commands>),
    Cleaned,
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
        if self.finishing {
            return "退出处理中";
        }
        if self.started.is_some() {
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
    // 更换版本只操作发起请求的原实例。保留旧组件快照，以便提交时重新核验。
    Change {
        inst: Instance,
        mc: String,
        loader: Option<game::LoaderSelection>,
    },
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
    Exported,
    // 单独的资源包和光影包只更新一个本地目录，无需重建实例库、加载器列表或 Java 选择。
    Media(Kind),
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
            && !(self.settings.removing()
                && game::installer_needs_java(&item.version, &item.loader))
            && !self
                .runs
                .values()
                .chain(self.authorizing.iter())
                .any(|p| p.item.version == item.version)
    }

    pub(super) fn start_play(&mut self, item: Instance) -> Result<()> {
        ensure!(self.can_launch(&item), "当前实例正在使用或更新。");
        let account = self.lib.accounts.first().context("请先选择账号。")?.clone();
        // 启动前只提交全局和目标实例的待写入草稿，其他实例尚未填完的变量不影响本次启动。
        self.settings.flush_for_launch(&mut self.lib, &item.id)?;
        // 点击时即截取启动参数。后续登录、查找或补选过程中修改设置只影响下一次启动。
        let jvm = self
            .lib
            .jvm(&item.id)?
            .effective(&self.lib.jvm("")?)
            .build()?;
        // 在主线程按启动目标合并逐项覆盖。后续命令、窗口、控制台和时长结算共用这一份快照，
        // 切换当前选中的实例或同时启动另一个游戏都不能改变本次运行的设置。
        let options = Arc::new(self.lib.game_options(&item.id));
        options.validate_env()?;
        let selection = Selection::new(self, &item.id);
        self.authorizing = Some(Play {
            item,
            started: None,
            options,
            finishing: false,
            quit: false,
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
            let mut login = Login::for_account(account);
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
        let mirror = self.lib.mirror();
        let game_dir = play.item.game_dir();
        let item = play.item.clone();
        let options = Arc::clone(&play.options);
        let jvm = std::mem::take(&mut play.jvm);
        let selection = play.selection.clone();
        // 每次启动都建立新的内存缓冲，旧实例的输出和退出通知不会被路由到当前选中的实例。
        let console = game::Console::default();
        self.consoles.insert(id.clone(), console.clone());
        if options.show_console || self.log_view.as_ref().is_some_and(|v| v.id == id) {
            self.open_console(&id);
        }
        console.push(
            &format!(
                "正在启动 {} · Minecraft {}",
                play.item.label(),
                play.item.version
            ),
            false,
        );
        play.task = Some(Task::start(&self.ctx, "加载实例", move |job| {
            // 身份验证完成后执行本机加载前命令，然后才读取 version.json 和锁定的加载器组件。
            let mut commands = game::Commands::new(&options, &item, &root, &jvm)?;
            commands.before_load(job)?;
            // 标准 MMC 目录只提供组件清单。第一次启动时从可信版本目录补齐到本机，
            // 不借用其他启动器的命令、Java 路径、下载地址或账号。已经准备的实例仍可离线启动。
            let prepared = if item.needs_preparation()? {
                item.check_repair_target(&root)?;
                let version = game::install(&root, &json!({"id":item.version}), mirror, job)?;
                selection.repair(&root, &item, &version, true, job)?.1
            } else {
                None
            };
            job.check()?;
            let metadata = item.metadata()?;
            let java = match prepared {
                Some(runtime) => runtime,
                None => selection.resolve(&metadata, job)?.0,
            };
            let mut child = game::launch(
                &root,
                &game_dir,
                &metadata,
                &java,
                &player,
                &jvm,
                &options,
                &mut commands,
                job,
                &console,
            )?;
            let started = Instant::now();
            console.push("已启动游戏进程", false);
            selection.hooks.send(Prompt::Playing(job.clone(), started));
            let status = child
                .wait(|| {
                    if options.hide_launcher {
                        selection.hooks.send(Prompt::WindowReady(job.clone()));
                    }
                })
                .context("无法获取游戏退出状态。")?;
            // 用工作线程的单调时钟结算。即使主窗口暂时没有绘制，也不会把等待重绘的时间算进去。
            Ok(PlayResult::Exited(
                status,
                started.elapsed(),
                Box::new(commands),
            ))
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
                    .is_some_and(|selected| game::installer_needs_java(mc, selected.kind.id()));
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
            GameRequest::Change { inst, mc, loader } => {
                let uses_java = loader
                    .as_ref()
                    .is_some_and(|selected| game::installer_needs_java(mc, selected.kind.id()));
                if !self.can_repair(inst)
                    || (uses_java && self.settings.removing())
                    || self
                        .runs
                        .values()
                        .chain(self.authorizing.iter())
                        .any(|play| &play.item.version == mc)
                {
                    self.warn("请先退出使用原版本或目标版本的游戏，并等待当前安装任务完成。");
                    return;
                }
                (
                    mc.clone(),
                    format!("更换版本 · {}", inst.label()),
                    inst.id.clone(),
                    uses_java,
                )
            }
            GameRequest::Repair(item) => {
                if !self.can_repair(item) {
                    return;
                }
                (
                    item.version.clone(),
                    format!("修复 {}", item.label()),
                    item.id.clone(),
                    game::installer_needs_java(&item.version, &item.loader),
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
                GameRequest::Install { .. } | GameRequest::Change { .. } => {
                    let (java, picked) = if uses_java {
                        let (runtime, explicit) = selection.resolve(&version, job)?;
                        (Some(runtime.path), explicit)
                    } else {
                        (None, false)
                    };
                    // 先完成下载及运行时补选，再按请求类型在各自的事务中提交。
                    let id = match request {
                        GameRequest::Install { name, loader, .. } => library::publish_game(
                            &root,
                            &version,
                            &name,
                            loader.as_ref(),
                            java.as_deref(),
                            job,
                        )?,
                        GameRequest::Change { inst, loader, .. } => {
                            crate::settings::components::publish_change(
                                &root,
                                &version,
                                &inst,
                                loader.as_ref(),
                                java.as_deref(),
                                job,
                            )?
                        }
                        GameRequest::Repair(_) => unreachable!("修复沿用原组件"),
                    };
                    // 仅当用户在安装期间手动补选 Java，才把该路径写入操作目标。
                    Ok(Completed::Published {
                        id,
                        java: java.filter(|_| picked),
                    })
                }
                GameRequest::Repair(inst) => {
                    // 显式修复沿用已登记的组件，在用户可取消的下载完成后统一提交。
                    let (id, _) = selection.repair(&root, &inst, &version, false, job)?;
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

    /// 导出复用主窗口的后台进度与取消通道。只读源实例，保存位置由用户明确选择。
    pub(super) fn export_mmc(&mut self, item: &Instance) {
        let Some(destination) = rfd::FileDialog::new()
            .set_title("导出 MMC 整合包，分享前请检查模组配置中的个人信息")
            .add_filter("MultiMC / Prism ZIP", &["zip"])
            .set_file_name(format!("{}.zip", packs::instance_stem(item.label())))
            .save_file()
        else {
            return;
        };
        let root = self.lib.root.clone();
        let item = item.clone();
        let id = item.id.clone();
        let title = format!("导出 {}", item.label());
        let task = Task::start(&self.ctx, "检查实例内容", move |job| {
            packs::export_mmc(&root, &item, &destination, job)?;
            Ok(Completed::Exported)
        });
        let mut transfer = Transfer::new(title, task);
        transfer.target = id;
        self.transfer = Some(transfer);
    }

    pub(super) fn local_pack(&mut self, path: PathBuf) {
        if self.transfer.is_some() || self.preview.is_some() {
            return;
        }
        let title = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let task = Task::start(&self.ctx, "读取整合包", move |job| {
            let preview = packs::local_pack(&path, job)?;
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
            target
                .as_ref()
                .is_none_or(|item| self.lib.instance(&item.id) == Some(item)),
            "实例已变化，请重新选择下载项目。"
        );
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
            // ZIP 安装要求目标与确认时为同一个实体目录。持有目录句柄直到本轮发布或回退结束。
            let media = matches!(pack.kind, Kind::Resource | Kind::Shader);
            let _guard = if media {
                Some(target.as_ref().context("请选择安装目标。")?.cover_guard()?)
            } else {
                None
            };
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
            if media {
                return Ok(Completed::Media(pack.kind));
            }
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
        // 预览及单独的 ZIP 安装不会改动模组。避免每次打开文件详情都重复扫描整个 mods 目录。
        if !matches!(
            &result,
            Ok(Completed::Preview(_) | Completed::Media(_) | Completed::Exported)
        ) {
            self.settings
                .refresh_mods(&self.ctx, &self.lib, &transfer.target);
            // 模组操作失败也重新扫描，避免外部移动或替换后还显示过期的文件状态。
            if self.page == Page::Mods(None)
                && let Some(work) = &mut self.mods
                && work.id == transfer.target
                && let Some(target) = self.lib.instance(&work.id)
            {
                work.installed
                    .after_change(&self.ctx, &self.lib.root, target);
            }
        }
        match result? {
            Completed::ModChanged => {}
            Completed::Exported => {
                // 导出不会切换当前实例或重载模组列表。
                let duration = Duration::from_secs(3);
                self.notice = Some((
                    format!("{}   ·   已完成", transfer.title),
                    Instant::now() + duration,
                ));
                self.ctx.request_repaint_after(duration);
            }
            Completed::Media(kind) => {
                // 确认后允许用户继续浏览，不抢回主窗口选择。只标记实际接收文件的实例需要刷新。
                self.settings.refresh_media(&transfer.target, kind);
                let duration = Duration::from_secs(3);
                self.notice = Some((
                    format!("{}   ·   已安装", transfer.title),
                    Instant::now() + duration,
                ));
                self.ctx.request_repaint_after(duration);
            }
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
                self.settings.refresh_version(&self.lib, &id);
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
                    self.sidebar.reveal = true;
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
                Prompt::Playing(job, started) => {
                    if let Some(play) = self
                        .runs
                        .values_mut()
                        .find(|p| p.task.as_ref().is_some_and(|t| t.job.same_task(&job)))
                    {
                        play.started = Some(started);
                    }
                }
                Prompt::WindowReady(job) => {
                    // 只有本轮游戏真正显示窗口才隐藏。另一实例若正在等待用户补选，保留可交互窗口。
                    if self
                        .runs
                        .values()
                        .any(|play| play.task.as_ref().is_some_and(|t| t.job.same_task(&job)))
                        && self
                            .runs
                            .values()
                            .all(|play| play.started.is_some() || play.finishing)
                        && self.login.is_none()
                        && self.transfer.is_none()
                        && self.warnings.is_empty()
                    {
                        self.hidden_for_games = true;
                        self.ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                    }
                }
            }
        }
        self.manual.retain(|request| !request.closed());
        if let Some(result) = Task::take(&mut self.catalog.request) {
            match result {
                Ok(items) => {
                    self.catalog.items = items;
                    // 目录换代后，下帧按当前分组和关键词重新生成可见版本。
                    self.catalog.cached = None;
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
        for (id, play) in &mut self.runs {
            if let Some(result) = Task::take(&mut play.task) {
                finished.push((id.clone(), result));
            }
        }
        for (id, result) in finished {
            self.finish_play(&id, result);
        }
        // 只有用户关窗触发的后台托管需要还原窗口。正常游戏退出不打断其他窗口。
        if self.runs.is_empty() && std::mem::take(&mut self.minimized_for_games) {
            self.ctx
                .send_viewport_cmd(ViewportCommand::Minimized(false));
        }
    }

    /// 进程停止后立即恢复界面、结算时长和处理日志。退出后命令在独立任务内继续占用原实例。
    fn finish_play(&mut self, id: &str, result: Result<PlayResult>) {
        let Some(mut play) = self.runs.remove(id) else {
            return;
        };
        let options = &play.options;
        let name = play.item.label();
        match result {
            Ok(PlayResult::Exited(status, elapsed, commands)) => {
                let crashed = !status.success();
                // 另一实例仍有窗口时保持隐藏，崩溃提示则应当立即可见。
                if self.hidden_for_games
                    && (crashed
                        || !self
                            .runs
                            .values()
                            .any(|p| p.started.is_some() && p.options.hide_launcher))
                {
                    self.restore_launcher();
                }
                if options.record_time {
                    let saved = self.lib.record_play(&play.item, elapsed.as_secs());
                    self.report(saved);
                }
                let message = if crashed {
                    format!(
                        "游戏异常退出（{}）",
                        status
                            .code()
                            .map_or_else(|| "未知代码".to_owned(), |v| v.to_string())
                    )
                } else {
                    "游戏已退出".to_owned()
                };
                if let Some(console) = self.consoles.get(id) {
                    console.push(&message, crashed);
                }
                if crashed && options.crash_console {
                    // 崩溃日志优先于退出时收起控制台，避免自动退出将诊断一起关闭。
                    self.restore_launcher();
                    self.open_console(id);
                } else {
                    if options.hide_console && self.log_view.as_ref().is_some_and(|v| v.id == id) {
                        self.log_view = None;
                    }
                    if crashed {
                        self.warn(format!("{name}\n{message}，可打开实例的实时日志查看输出。"));
                    }
                }
                play.quit = !crashed && options.quit_launcher;
                if !options.post_exit.trim().is_empty() {
                    play.started = None;
                    play.finishing = true;
                    play.task = Some(Task::start(&self.ctx, "退出后命令", move |job| {
                        commands.after_exit(job)?;
                        Ok(PlayResult::Cleaned)
                    }));
                    self.runs.insert(id.to_owned(), play);
                    return;
                }
            }
            Ok(PlayResult::Cleaned) => {}
            Err(error) => {
                // 启动或脚本失败时不误计时长，不触发正常退出策略。
                let text = format!("{error:#}");
                if let Some(console) = self.consoles.get(id) {
                    console.push(&text, true);
                }
                if text != "任务已取消。" {
                    self.restore_launcher();
                    self.warn(format!("{name}\n{text}"));
                }
                return;
            }
        }
        // 自动退出只发生在最后一个实例干净结束时，不能取消正在进行的安装、登录或其他实例。
        if play.quit
            && self.runs.is_empty()
            && self.authorizing.is_none()
            && self.login.is_none()
            && self.transfer.is_none()
            && !self.settings.active()
            && self.warnings.is_empty()
        {
            self.ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn restore_launcher(&mut self) {
        if std::mem::take(&mut self.hidden_for_games) {
            self.ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        }
        if std::mem::take(&mut self.minimized_for_games) {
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
            if let Err(error) = self.settings.flush(&mut self.lib) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.closing = false;
                self.warn(error);
                return;
            }
            self.authorizing = None;
            if !self.runs.is_empty()
                || self.transfer.is_some()
                || self.settings.active()
                || self.covers.busy()
                || self.wardrobe.writing()
            {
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
            && !self.covers.busy()
            && !self.wardrobe.writing()
        {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}
