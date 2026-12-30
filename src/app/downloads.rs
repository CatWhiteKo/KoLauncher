//! 下载队列由主线程派发独立任务，同一实例写入及待确认步骤串行执行。持久化仅使用稳定标识，重启后等待用户确认，不执行队列内的命令。
use super::*;
use crate::{io, packs::Ticket};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
mod panel;

const MAX_QUEUED: usize = 128;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Target {
    uuid: String,
    mc: String,
}
impl Target {
    fn from(item: &Instance) -> Self {
        Self {
            uuid: item.uuid.clone(),
            mc: item.version.clone(),
        }
    }
    fn current<'a>(&self, lib: &'a Library) -> Option<&'a Instance> {
        lib.instances
            .iter()
            .find(|item| item.uuid == self.uuid && item.version == self.mc)
    }
    fn lookup(&self, lib: &Library) -> Result<Instance> {
        let item = self
            .current(lib)
            .context("目标实例已移除或版本已变化，请重新选择。")?;
        // 重启后恢复的下载不能直接写进已归档的实例。
        ensure!(!item.sleeping(), "请先唤醒目标实例，再继续下载。");
        let _guard = item.cover_guard()?;
        Ok(item.clone())
    }
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
enum Request {
    Game {
        mc: String,
        name: String,
        loader: Option<game::LoaderSelection>,
    },
    Online {
        target: Option<Target>,
        loader: String,
        file: Ticket,
        name: String,
        chosen: Vec<u64>,
    },
    Batch {
        target: Target,
        loader: String,
        files: Vec<Ticket>,
    },
}
impl Request {
    // 目标用实例 UUID 判重。路径或显示名变化时也不能并发写入同一实例。
    fn target(&self) -> Option<&Target> {
        match self {
            Self::Batch { target, .. }
            | Self::Online {
                target: Some(target),
                ..
            } => Some(target),
            _ => None,
        }
    }

    fn conflicts(&self, other: &Self) -> bool {
        if let (Some(a), Some(b)) = (self.target(), other.target()) {
            return a.uuid == b.uuid;
        }
        // 原版清单和加载器准备会写共享版本目录，避免同时创建同版本或同名的实例。
        if let (Self::Game { mc: a, name: x, .. }, Self::Game { mc: b, name: y, .. }) =
            (self, other)
        {
            return a == b || (!x.trim().is_empty() && x.trim().eq_ignore_ascii_case(y.trim()));
        }
        false
    }

    fn sleeping(&self, lib: &Library) -> bool {
        // 仅相同 UUID 和版本的休眠实例属于可唤醒阻塞；移除和换版仍走原有失效校验。
        self.target()
            .and_then(|target| target.current(lib))
            .is_some_and(Instance::sleeping)
    }
}

#[derive(Serialize, Deserialize)]
struct Entry {
    title: String,
    request: Request,
    held: bool,
    // 每次入队独享一个会话标识。恢复时自动分配新标识，不把指针或临时文件路径写进日志。
    #[serde(skip)]
    owner: Arc<()>,
    // 活动批次与线程共享选择和发布凭据；关闭后只从尚未安装的票据重新核对。
    #[serde(skip)]
    picks: Arc<[install_cart::BatchItem]>,
    // 只有转入并行区的任务持有工作句柄和先前预览的字节数，重启后都重新核对。
    #[serde(skip)]
    transfer: Option<Transfer>,
    #[serde(skip)]
    received: u64,
}
impl Entry {
    fn new(title: String, request: Request, held: bool) -> Self {
        Self {
            title,
            request,
            held,
            owner: Arc::default(),
            picks: Arc::default(),
            transfer: None,
            received: 0,
        }
    }
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Outcome {
    Success,
    Cancelled,
    Failed,
}
#[derive(Serialize, Deserialize)]
struct Past {
    title: String,
    result: Outcome,
    when: String,
    received: u64,
    retry: Option<Request>,
}
#[derive(Default, Serialize, Deserialize)]
struct Log {
    active: Option<Entry>,
    #[serde(default)]
    parallel: Vec<Entry>,
    waiting: Vec<Entry>,
    history: VecDeque<Past>,
    rate: u32,
}

// 只有需要弹窗的单项预览单独解析，批量恢复与普通批量安装共用逐项事务。
struct Resolved(packs::Project, packs::Release);

fn batch_title(instance: &str, files: &[Ticket]) -> String {
    let mut title = format!("{instance} · {}", files[0].name);
    if files.len() > 1 {
        title.push_str(&format!(" (+{})", files.len() - 1));
    }
    title
}
/// 限速以 KiB/s 存储，设置页和队列读取时共用 1 GiB/s 的上限。
pub(crate) const MAX_DOWNLOAD_RATE: u32 = 1_048_576;

pub(super) struct Queue {
    // 查看目标只属于当前会话，派发或重新排序不改变选中条目，也不改写下载日志。
    selected: panel::Selection,
    log: Log,
    fault: Option<String>,
    resolving: Option<Task<Resolved>>,
    // 和 Launcher::upgrade 成对移交、取回，不写进日志。即使后一个请求更新同一实例，
    // 也不能用旧计划的取消或失效去结束它。
    upgrade_owner: Option<Arc<()>>,
    // 已启动的任务保留断点、缓存锁和目标实例。手动继续只登记本次会话意图，不重复提交下载。
    resumes: VecDeque<Job>,
    total: u64,
}
impl Queue {
    pub(super) fn open(root: &Path) -> Self {
        let path = root.join("downloads.json");
        let result = (|| -> Result<Log> {
            if !path.try_exists()? {
                return Ok(Log::default());
            }
            let mut log: Log = serde_json::from_value(io::read_json(&path)?)?;
            if let Some(active) = log.active.take() {
                log.waiting.insert(0, active);
            }
            // 后台条目比当前前台条目更早开始。恢复时按派发顺序排在未开始条目之前。
            log.waiting.splice(0..0, std::mem::take(&mut log.parallel));
            ensure!(
                log.waiting.len() <= MAX_QUEUED
                    && log.history.len() <= 100
                    && log.rate <= MAX_DOWNLOAD_RATE,
                "下载记录超出限制。"
            );
            // 上次退出可能发生在提交成功与写日志之间。不可静默再次创建同名实例。
            for item in &mut log.waiting {
                item.held = true;
            }
            Ok(log)
        })();
        let (log, fault) = match result {
            Ok(log) => (log, None),
            Err(err) => (
                Log::default(),
                Some(format!("无法读取 downloads.json，已保留原件。{err:#}")),
            ),
        };
        Self {
            selected: panel::Selection::default(),
            log,
            fault,
            resolving: None,
            upgrade_owner: None,
            resumes: VecDeque::new(),
            total: 0,
        }
    }
    fn save(&mut self, root: &Path) -> Result<()> {
        if let Some(msg) = &self.fault {
            anyhow::bail!("{msg}");
        }
        io::write_json(
            &root.join("downloads.json"),
            &serde_json::to_value(&self.log)?,
        )
    }
    // 只在用户确认数值后写一次。写入失败时恢复原值，避免实际带宽与界面不同步。
    fn set_rate(&mut self, root: &Path, rate: u32) -> Result<()> {
        ensure!(rate <= MAX_DOWNLOAD_RATE, "下载限速超出范围。");
        if self.log.rate == rate {
            return Ok(());
        }
        let old = std::mem::replace(&mut self.log.rate, rate);
        if let Err(error) = self.save(root) {
            self.log.rate = old;
            return Err(error.context("无法保存下载限速。"));
        }
        Ok(())
    }

    // 等待确认的预览由原有弹窗接管，底栏仅为可查看或可操作的任务留位。
    pub(super) fn pending(&self) -> bool {
        self.parallel() || self.resolver().is_some() || !self.log.waiting.is_empty()
    }
    pub(super) fn parallel(&self) -> bool {
        !self.log.parallel.is_empty()
    }
    pub(super) fn parallel_count(&self) -> usize {
        self.log.parallel.len()
    }
    pub(super) fn parallel_task(&mut self, index: usize) -> &mut Transfer {
        self.log.parallel[index]
            .transfer
            .as_mut()
            .expect("后台传输句柄")
    }
    fn running(&self) -> impl Iterator<Item = &Transfer> + Clone {
        self.log
            .parallel
            .iter()
            .filter_map(|entry| entry.transfer.as_ref())
    }
    pub(super) fn uses_java(&self) -> bool {
        self.running().any(|task| task.uses_java)
    }
    pub(super) fn uses_target(&self, id: &str) -> bool {
        !id.is_empty() && self.running().any(|task| task.target == id)
    }
    pub(super) fn active(&self) -> bool {
        self.log.active.is_some()
    }
    pub(super) fn resolver(&self) -> Option<&Job> {
        self.resolving.as_ref().map(|t| &t.job)
    }

    /// 在线预览跟随发起请求的条目，不按名称、底栏位置或可在弹窗里改选的目标认领任务。
    pub(super) fn online_owner(&self) -> Option<&Arc<()>> {
        let entry = self.log.active.as_ref()?;
        matches!(&entry.request, Request::Online { .. }).then_some(&entry.owner)
    }

    pub(super) fn owns_online(&self, owner: &Arc<()>) -> bool {
        self.online_owner()
            .is_some_and(|active| Arc::ptr_eq(active, owner))
    }

    pub(super) fn owns_preview(&self, dialog: &Confirmation) -> bool {
        // 本地导入没有队列标识，哪怕包内也声明了 Modrinth 等来源，仍不能读写在线任务。
        dialog.owner.as_ref().is_some_and(|owner| self.owns_online(owner))
    }

    /// 打开与提交预览都要复核前台。离线读取的迟到结果也不能盖住在线解析或其他预览。
    pub(super) fn accepts_preview(&self, dialog: &Confirmation) -> bool {
        self.resolver().is_none()
            && dialog.owner.as_ref().map_or_else(|| !self.active(), |owner| self.owns_online(owner))
    }

    /// 差异计划只能交还已确认更新的原实例。此时目标已固定，不再允许切换为新建。
    fn owns_upgrade(&self, owner: &Arc<()>, item: &Instance) -> bool {
        self.owns_online(owner)
            && matches!(
                self.log.active.as_ref().map(|entry| &entry.request),
                Some(Request::Online { target: Some(target), file, .. })
                    if file.kind == Kind::Pack && target.uuid == item.uuid && target.mc == item.version
            )
    }

    /// 返回是否需要保存新的队列位置。只有只读解析阶段可退回等待区，实际安装保留自己的工作线程。
    fn toggle(&mut self, job: Job) -> bool {
        if self.resolver().is_some_and(|current| current.same_task(&job))
            && let Some(mut entry) = self.log.active.take()
        {
            // 平台项目核对尚未写入目标，暂停时释放唯一的解析入口。继续后按原项目编号重新核对，
            // 丢弃本轮接收端，避免旧的网络结果在后来被派发到不同的前台实例。
            job.cancel();
            self.resolving = None;
            self.total = 0;
            entry.held = true;
            self.log.waiting.insert(0, entry);
            return true;
        }
        // 正在排队恢复的工作线程仍停在检查点。再次点击暂停只撤回排队意图。
        if let Some(index) = self.resumes.iter().position(|row| row.same_task(&job)) {
            self.resumes.remove(index);
        } else if job.paused() {
            self.resumes.push_back(job);
        } else {
            job.pause(true);
        }
        false
    }

    fn available_entries(&self) -> usize {
        let occupied = self.log.waiting.len() + self.parallel_count() + usize::from(self.active());
        MAX_QUEUED.saturating_sub(occupied)
    }

    fn enqueue(&mut self, root: &Path, title: String, request: Request) -> Result<()> {
        ensure!(self.available_entries() > 0, "下载队列已满。");
        ensure!(
            !self
                .log
                .waiting
                .iter()
                .chain(self.log.active.iter())
                .chain(self.log.parallel.iter())
                .any(|v| v.request == request),
            "相同的任务已经在下载队列中。"
        );
        self.log.waiting.push(Entry::new(title, request, false));
        if let Err(e) = self.save(root) {
            self.log.waiting.pop();
            return Err(e);
        }
        Ok(())
    }
    /// 恢复批次没有原勾选列表。将未提交的原始票据放回底栏，用户可以逐项重试或放弃。
    fn hold_batch(&mut self, instance: &str, target: &Target, loader: &str, files: &[Ticket]) {
        // 调用时原条目已从运行区移除，至少释放一格。队列接近上限时合并尾部，不能截掉票据，
        // 也不能写出下次启动会被判定为超限的日志。
        let slots = self.available_entries();
        let mut remaining = files;
        for available in (1..=slots).rev() {
            if remaining.is_empty() {
                break;
            }
            let count = if available == 1 { remaining.len() } else { 1 };
            let (group, rest) = remaining.split_at(count);
            let request = Request::Batch {
                target: target.clone(),
                loader: loader.to_owned(),
                files: group.to_vec(),
            };
            self.log.waiting.push(Entry::new(batch_title(instance, group), request, true));
            remaining = rest;
        }
    }

    fn completed(&mut self, entry: Entry, outcome: Outcome, received: u64) {
        self.log.history.push_front(Past {
            title: entry.title,
            result: outcome,
            when: jiff::Timestamp::now().to_string(),
            received,
            retry: (outcome == Outcome::Failed).then_some(entry.request),
        });
        self.log.history.truncate(100);
    }
}
impl Launcher {
    // 设置页与正在执行的任务始终读取同一份队列配置，零代表不限速。
    pub(crate) fn download_rate(&self) -> u32 {
        self.downloads.log.rate
    }

    /// 前后台切换只改变显示顺序，不能重复计算同一安装或解析任务。
    fn installation_jobs(&self) -> impl Iterator<Item = &Job> + Clone {
        let foreground = self.transfer.as_ref().map(Transfer::job)
            .or_else(|| self.downloads.resolver());
        self.downloads.running().map(Transfer::job)
            .chain(foreground)
            // 联机副本虽然从房间页发起，也要与普通整合包共用任务名额、带宽与取消机制。
            .chain(self.lobby.publish_job())
    }

    /// 确认框本身不发起传输。若用户刚调低上限，须等其他在途安装退出再启动下一阶段。
    pub(super) fn has_installation_slot(&self) -> bool {
        self.installation_jobs().filter(|job| !job.paused()).count() < self.lib.network().tasks
    }

    /// 预览、比较和最终应用共用一个安装名额。弹窗没有工作线程，但不能让等待恢复的任务
    /// 抢走确认后的名额；只扣任务名额，不为弹窗分配连接和带宽。
    fn resume_limit(&self) -> usize {
        let reserved = usize::from(self.preview.is_some() || self.upgrade.is_some());
        self.lib.network().tasks.saturating_sub(reserved)
    }

    /// 设置绘制时会暂时移出 Launcher，必须使用调用方当前持有的设置对象枚举 Java 任务。
    fn transfers<'a>(&'a self, settings: &'a Settings) -> impl Iterator<Item = &'a Job> + Clone {
        self.installation_jobs()
            .chain(settings.java_downloads())
            // 排错仅在核对远端依赖时下载候选 JAR，创建副本和本地二分不分走带宽。
            .chain(self.doctor.as_ref().and_then(mod_doctor::Dialog::download))
    }

    /// 首次请求之前和运行中采用同一套分配规则。暂停、取消的任务不分走其他任务的带宽。
    fn share_download_rate(&self, settings: &Settings, starting: Option<&Job>) {
        // 启动中的资源补全也参与分配，但进程取消仍由运行管理负责。
        let jobs = self.transfers(settings)
            .chain(self.runs.values().filter_map(|play| play.preparing()))
            .chain(starting);
        let count = jobs.clone().filter(|job| !job.paused() && !job.cancelled()).count().max(1);
        for job in jobs {
            job.share_rate(self.download_rate(), count);
        }
    }

    /// 先订阅实时连接上限、分配限速，再创建后台线程，避免首个响应或分段探测绕过用户设置。
    pub(crate) fn download_job(&self, phase: &str, settings: &Settings) -> Job {
        let job = Job::with_download_settings(
            &self.ctx,
            phase,
            self.lib.download_limits(),
            self.lib.download_sources(),
        );
        self.share_download_rate(settings, Some(&job));
        job
    }

    pub(crate) fn set_download_rate(&mut self, rate: u32) -> Result<()> {
        self.downloads.set_rate(&self.lib.root, rate)?;
        // 触发下一帧重新分配每个运行中任务的带宽，无需重新启动下载。
        self.ctx.request_repaint();
        Ok(())
    }

    pub(crate) fn downloads_busy(&self) -> bool {
        self.transfer.is_some()
            || self.lobby.publish_job().is_some()
            || self.preview.is_some()
            || self.upgrade.is_some()
            || self.downloads.active()
            || self.downloads.parallel()
            || self.downloads.log.waiting.iter().any(|e| !e.held)
    }
    fn save_downloads(&mut self) {
        if let Err(e) = self.downloads.save(&self.lib.root) {
            self.warn(format!("保存下载记录失败，{e:#}"));
        }
    }
    // 直接选定的内容沿用当前预览。排队后重新核对来源，防止临时下载地址过期。
    fn submit(&mut self, title: String, request: Request) -> Result<bool> {
        let later = self.downloads_busy();
        let sleeping = request.sleeping(&self.lib);
        self.downloads.enqueue(&self.lib.root, title, request)?;
        // 即时提交也可能来自旧页面的实例快照，不能绕过派发前的休眠检查。
        if sleeping {
            self.hold_sleeping(self.downloads.log.waiting.len() - 1);
            return Ok(false);
        }
        // 忙碌时保留排队顺序，由底栏显示进度，不打断当前页面。
        if !later {
            self.downloads.log.active = self.downloads.log.waiting.pop();
            self.save_downloads();
        }
        self.ctx.request_repaint();
        Ok(!later)
    }

    fn hold_sleeping(&mut self, index: usize) {
        // 保持队列位置、任务身份和当前会话的选择；用户唤醒后仍需主动继续。
        self.downloads.log.waiting[index].held = true;
        self.save_downloads();
        self.warn("请先唤醒目标实例，再继续下载。");
    }
    pub(super) fn queue_game(&mut self, request: GameRequest) -> Result<()> {
        let GameRequest::Install { mc, name, loader } = &request else {
            return Ok(());
        };
        let mut title = Instance::creation_name(name, &format!("Minecraft {mc}"))?.to_owned();
        if loader.as_ref().is_some_and(|l| l.optifine.is_some()) {
            title.push_str(" · Forge + OptiFine");
        }
        if self.submit(
            title,
            Request::Game {
                mc: mc.clone(),
                name: name.clone(),
                loader: loader.clone(),
            },
        )? {
            self.start_game_download(request);
            if self.transfer.is_none() {
                self.end_download(Outcome::Failed);
            }
        }
        Ok(())
    }
    pub(super) fn queue_online(
        &mut self,
        p: packs::Project,
        r: packs::Release,
        target: Option<Instance>,
        loader: String,
    ) -> Result<()> {
        let request = Request::Online {
            target: target.as_ref().map(Target::from),
            loader: loader.clone(),
            file: Ticket::new(&p, Some(&r)),
            name: String::new(),
            chosen: vec![],
        };
        if self.submit(format!("{} · {}", p.name, r.name), request)? {
            self.start_online(p, r, target, loader);
            if self.transfer.is_none() {
                self.end_download(Outcome::Failed);
            }
        }
        Ok(())
    }
    pub(super) fn queue_batch(
        &mut self,
        item: Instance,
        loader: String,
        picks: Vec<Arc<install_cart::Pick>>,
    ) -> Result<()> {
        ensure!(!picks.is_empty(), "未选择待安装项目。");
        let picks: Arc<[install_cart::BatchItem]> = picks
            .into_iter()
            .map(|pick| {
                let ticket = Ticket::new(&pick.project, pick.release.as_ref());
                install_cart::BatchItem::new(ticket, Some(pick))
            })
            .collect();
        let files: Vec<_> = picks.iter().map(|entry| entry.ticket.clone()).collect();
        let title = batch_title(item.label(), &files);
        let request = Request::Batch {
            target: Target::from(&item),
            loader: loader.clone(),
            files,
        };
        if self.submit(title, request)? {
            let active = self.downloads.log.active.as_mut().expect("已派发的批量任务");
            active.picks = picks.clone();
            if let Err(e) = self.start_batch(item, loader, picks) {
                self.end_download(Outcome::Failed);
                return Err(e);
            }
        } else if let Some(entry) = self.downloads.log.waiting.last_mut() {
            entry.picks = picks;
        }
        Ok(())
    }
    /// 主动取消和实例失效都要回收预览；仅所属的在线条目需要结算并释放前台。
    pub(super) fn dismiss_preview(&mut self, outcome: Outcome) {
        if let Some(dialog) = self.preview.take()
            && self.downloads.owns_preview(&dialog)
        {
            self.end_download(outcome);
        }
    }

    /// 只接收原工作线程带回的条目标识，不根据结果到达时的前台位置推断归属。
    pub(super) fn receive_upgrade(
        &mut self,
        owner: Arc<()>,
        plan: Box<library::history::upgrade::Plan>,
    ) -> Result<()> {
        ensure!(
            self.upgrade.is_none()
                && self.downloads.owns_upgrade(&owner, &plan.item)
                && self.lib.instance(&plan.item.id) == Some(&plan.item),
            "目标实例已变化，请重新选择。"
        );
        self.downloads.upgrade_owner = Some(owner);
        self.upgrade = Some(plan);
        Ok(())
    }

    /// 提交、取消和实例失效共用同一个出口。即使归属已过期也要释放暂存目录，但不结算其他任务。
    pub(super) fn take_owned_upgrade(&mut self) -> Option<Box<library::history::upgrade::Plan>> {
        let plan = self.upgrade.take()?;
        let owner = self.downloads.upgrade_owner.take()?;
        self.downloads.owns_upgrade(&owner, &plan.item).then_some(plan)
    }

    /// 勾选、切换目标或改名时立即更新当前在线任务。后台并发项各自保留已确认的快照。
    pub(super) fn save_preview(&mut self) {
        let Some(dialog) = self
            .preview
            .as_ref()
            .filter(|dialog| self.downloads.owns_preview(dialog))
        else {
            return;
        };
        if let Some(Entry {
            request:
                Request::Online {
                    target,
                    name,
                    chosen,
                    ..
                },
            ..
        }) = &mut self.downloads.log.active
        {
            *target = dialog.target.as_ref().map(Target::from);
            *name = dialog.pack.instance_name.clone();
            // 集合迭代顺序不稳定，按编号排序后再写入，便于队列比较和中断恢复。
            *chosen = dialog.chosen.iter().copied().collect();
            chosen.sort_unstable();
            self.save_downloads();
        }
    }
    pub(super) fn restore_preview(&self, dialog: &mut Confirmation) {
        // 上一轮的勾选和名称不能进入本地导入，也不能被迟到的旧预览取走。
        if !self.downloads.owns_preview(dialog) {
            return;
        }
        if let Some(Entry {
            request: Request::Online { name, chosen, .. },
            ..
        }) = &self.downloads.log.active
        {
            if !name.is_empty() {
                dialog.pack.instance_name = name.clone();
            }
            // 队列只提供候选编号。所有平台都从刚核对的原发布重建可选列表，
            // 即便新清单已移除全部可选项，也要先清除旧选择再允许确认。
            if !chosen.is_empty() && dialog.pack.kind == Kind::Pack {
                dialog.chosen.extend(chosen.iter().copied());
                dialog.expanded = true;
                let pack = dialog.pack.clone();
                dialog.loading = Some(Task::start(&self.ctx, "核对可选文件", move |job| {
                    packs::choices(&pack, job)
                }));
            }
        }
    }
    // 批量安装每次成功只从重试清单移除已提交的项目，崩溃后不重新安装已完成项。
    pub(super) fn downloaded_pick(&mut self, id: &str, pick: &install_cart::Pick) {
        let Some(item) = self.lib.instance(id) else {
            return;
        };
        // 不同实例可以同时安装同一项目。只从本次提交所属实例的恢复清单移除文件。
        let log = &mut self.downloads.log;
        for entry in log.active.iter_mut().chain(log.parallel.iter_mut()) {
            if let Request::Batch { target, files, .. } = &mut entry.request
                && target.uuid == item.uuid
                // 旧线程的最后一条通知可能晚于下一批派发。相同项目和实例也要核对提交引用。
                && entry.picks.iter().any(|row| {
                    row.installed.get().is_some_and(|installed| std::ptr::eq(installed.as_ref(), pick))
                })
            {
                files.retain(|file| {
                    file.id != pick.project.id || file.source != pick.project.source
                });
                self.save_downloads();
                break;
            }
        }
    }

    fn record_download(&mut self, mut entry: Entry, outcome: Outcome, bytes: u64) {
        if let Request::Batch { target, loader, files } = &mut entry.request
            && !entry.picks.is_empty()
        {
            // 完成通知与线程结果可能交错，以实际发布凭据为准，不能将刚成功的最后一项再次排队。
            let mut pending = entry.picks.iter().filter(|row| row.installed.get().is_none());
            *files = pending.clone().map(|row| row.ticket.clone()).collect();
            // 本会话提交的失败项仍由待安装列表保留；只有从日志恢复的任务才需要单独的重试入口。
            if outcome == Outcome::Failed
                && !files.is_empty()
                && pending.all(|row| row.selected.is_none())
            {
                let label = target.current(&self.lib).map_or(entry.title.as_str(), Instance::label);
                self.downloads.hold_batch(label, target, loader, files);
            }
        }
        if self.closing && outcome == Outcome::Cancelled
            && !matches!(&entry.request, Request::Batch { files, .. } if files.is_empty())
        {
            entry.held = true;
            // 已经核验的对象不能带进下一轮，日志仅保留尚未完成的票据。
            entry.picks = Arc::default();
            self.downloads.log.waiting.insert(0, entry);
        } else {
            self.downloads.completed(entry, outcome, bytes);
        }
        self.save_downloads();
        self.ctx.request_repaint();
    }
    pub(super) fn end_download(&mut self, outcome: Outcome) {
        if let Some(entry) = self.downloads.log.active.take() {
            let bytes = std::mem::take(&mut self.downloads.total);
            self.record_download(entry, outcome, bytes);
        }
    }
    pub(super) fn end_parallel(&mut self, index: usize, outcome: Outcome, bytes: u64) -> Transfer {
        let mut entry = self.downloads.log.parallel.remove(index);
        let transfer = entry.transfer.take().expect("已完成的后台任务");
        let total = std::mem::take(&mut entry.received).saturating_add(bytes);
        self.record_download(entry, outcome, total);
        transfer
    }
    pub(super) fn count_bytes(&mut self, bytes: u64) {
        self.downloads.total = self.downloads.total.saturating_add(bytes);
    }

    /// 工作句柄、累计流量和条目身份一起移动，不能重新创建下载线程或丢失已打开的响应。
    fn background_download(&mut self, keep_confirmation: bool) {
        let mut entry = self.downloads.log.active.take().expect("已派发的下载");
        let mut task = self.transfer.take().expect("正在传输的下载");
        // 仅真正转入后台的安装禁止结束时切页，临时让出前台的确认任务保留原状态。
        if !keep_confirmation {
            task.follow = false;
        }
        entry.transfer = Some(task);
        entry.received = std::mem::take(&mut self.downloads.total);
        self.downloads.log.parallel.push(entry);
    }

    fn foreground_download(&mut self, index: usize) {
        let mut entry = self.downloads.log.parallel.remove(index);
        self.transfer = entry.transfer.take();
        self.downloads.total = std::mem::take(&mut entry.received);
        self.downloads.log.active = Some(entry);
    }

    pub(super) fn tick_downloads(&mut self) {
        // 前台空闲时恢复最早的后台任务，底栏继续显示实时进度，不抢走页面选择。
        if !self.downloads.active()
            && self.transfer.is_none()
            && self.preview.is_none()
            && self.downloads.parallel()
            && self.upgrade.is_none()
        {
            self.foreground_download(0);
        }
        // 手动继续优先于尚未派发的安装。按任务身份而非底栏下标定位，切换前后台不丢请求。
        if !self.closing && !self.downloads.resumes.is_empty() {
            let mut resumes = std::mem::take(&mut self.downloads.resumes);
            resume_installations(&mut resumes, self.installation_jobs(), self.resume_limit());
            self.downloads.resumes = resumes;
        }
        // 离开设置页不终止 Java 安装，仍与前后台下载共同调速、采样并响应退出。
        self.share_download_rate(&self.settings, None);
        for job in self.transfers(&self.settings) {
            job.traffic();
            if self.closing {
                job.cancel();
            }
        }
        if let Some(result) = Task::take(&mut self.downloads.resolving) {
            let result = result.and_then(|data| self.dispatch_resolved(data));
            if let Err(e) = result {
                self.end_download(if e.to_string() == "任务已取消。" {
                    Outcome::Cancelled
                } else {
                    Outcome::Failed
                });
                self.warn(e);
            }
        }
        if self.closing
            || self.preview.is_some()
            || self.upgrade.is_some()
            || self.login.is_some()
            || self.downloads.resolver().is_some()
            // 暂停让出任务名额，但同一实例、同一游戏版本的写入冲突仍由下方完整队列判断。
            || !self.has_installation_slot()
            || self.settings.active()
            || self.before_download.is_some()
            || !self.warnings.is_empty()
        {
            return;
        }
        let log = &self.downloads.log;
        // 预览和差异比较仍独占确认入口，但暂停期间可以借出任务名额给无需二次确认的安装。
        // 不重新派发预览：已下载的主包、比较暂存区及原工作线程必须保留。
        let keep_confirmation = if self.transfer.is_some() || log.active.is_some() {
            let (Some(active), Some(task)) = (&log.active, &self.transfer) else {
                return;
            };
            let needs_foreground = !task.notify_install || matches!(&active.request,
                Request::Online { file, .. } if file.kind == Kind::Pack && !task.target.is_empty());
            if needs_foreground
                && (!task.job().paused() || !matches!(active.request, Request::Online { .. }))
            {
                return;
            }
            needs_foreground
        } else {
            false
        };
        // 冲突项原位排队，后面无关的实例可以先运行；降低上限只暂停派发。
        let Some(waiting_index) = log.waiting.iter().position(|entry| {
            !entry.held
                && !(keep_confirmation && matches!(entry.request, Request::Online { .. }))
                && !log
                    .active
                    .iter()
                    .chain(&log.parallel)
                    .any(|other| entry.request.conflicts(&other.request))
        }) else {
            return;
        };
        // 必须在移走前台及发起平台查询之前检查。可唤醒的任务原位暂停，不能进入失败历史。
        if log.waiting[waiting_index].request.sleeping(&self.lib) {
            self.hold_sleeping(waiting_index);
            return;
        }
        let foreground_index = log.parallel.len();
        if log.active.is_some() {
            // 借用前台启动独立任务时，原任务始终在运行集合内，实例锁和限速计数不会出现空档。
            // 原条目随工作线程移动，明细是否收起由底栏核对实际选中对象，不能仅因换位而关闭。
            self.background_download(keep_confirmation);
        }
        self.ctx.request_repaint();
        let entry = self.downloads.log.waiting.remove(waiting_index);
        let request = entry.request.clone();
        self.downloads.log.active = Some(entry);
        let start = self
            .downloads
            .save(&self.lib.root)
            .and_then(|_| self.dispatch(request));
        if let Err(e) = start {
            self.end_download(Outcome::Failed);
            self.warn(e);
        }
        if keep_confirmation {
            // 同一帧内还原确认归属，不能让后台轮询提前结算预览或差异结果。
            // 新任务启动失败时只结算新条目，原任务仍可继续、取消或在关闭时保存。
            if self.transfer.is_some() {
                self.background_download(false);
            }
            self.foreground_download(foreground_index);
        }
    }
    fn dispatch(&mut self, request: Request) -> Result<()> {
        // 重新校验输入。仅已知平台的编号可以触发网络查询。
        if let Request::Game { mc, name, loader } = request {
            ensure!(
                game::valid_version_id(&mc)
                    && loader
                        .as_ref()
                        .is_none_or(|l| game::valid_version_id(&l.version)),
                "无效的游戏或加载器版本。"
            );
            self.start_game_download(GameRequest::Install { mc, name, loader });
            ensure!(self.transfer.is_some(), "无法开始排队安装。");
            return Ok(());
        }
        if let Request::Batch { target, loader, files } = request {
            let item = target.lookup(&self.lib)?;
            let active = self.downloads.log.active.as_mut().context("下载请求已过期。")?;
            if active.picks.is_empty() {
                // 重启只恢复稳定标识，具体项目由批量线程逐项核对；单项失败不终止剩余项目。
                active.picks = files.into_iter()
                    .map(|ticket| install_cart::BatchItem::new(ticket, None))
                    .collect();
            }
            let picks = active.picks.clone();
            return self.start_batch(item, loader, picks);
        }
        let Request::Online { target, loader, file, .. } = request else {
            unreachable!()
        };
        let job = self.download_job("核对项目版本", &self.settings);
        let task = Task::spawn(job, move |job| {
            let mc = target.as_ref()
                .filter(|_| file.kind != Kind::Pack)
                .map_or("", |item| item.mc.as_str());
            let (project, release) = file.resolve(mc, &loader, job)?;
            Ok(Resolved(project, release.context("缺少指定版本。")?))
        });
        self.downloads.resolving = Some(task);
        Ok(())
    }
    fn dispatch_resolved(&mut self, Resolved(project, release): Resolved) -> Result<()> {
        ensure!(
            !self.closing && self.transfer.is_none() && self.preview.is_none(),
            "已有其他文件操作，请稍后重试。"
        );
        let entry = self
            .downloads
            .log
            .active
            .as_ref()
            .context("下载请求已过期。")?;
        // 解析期间实例库可能已刷新；在把结果交给预览前再次确认，仍可唤醒时保留原请求。
        if entry.request.sleeping(&self.lib) {
            let held = self.downloads.log.active.take().expect("正在核验的下载");
            self.downloads.log.waiting.insert(0, held);
            self.hold_sleeping(0);
            return Ok(());
        }
        let Request::Online { target, loader, .. } = &entry.request else {
            anyhow::bail!("下载任务已变化。");
        };
        let target = target.as_ref().map(|item| item.lookup(&self.lib)).transpose()?;
        self.start_online(project, release, target, loader.clone());
        ensure!(self.transfer.is_some(), "无法开始项目下载。");
        Ok(())
    }
}

/// 同时遵守任务上限和连接上限。若正在运行的任务实际卡在待恢复任务持有的缓存上，
/// 先让持有者完成以打破循环等待；它的每一路网络传输仍须重新排队取得真实连接名额。
fn resume_installations<'a>(
    queue: &mut VecDeque<Job>,
    jobs: impl Iterator<Item = &'a Job> + Clone,
    limit: usize,
) {
    let mut available = limit.saturating_sub(jobs.clone().filter(|job| !job.paused()).count());
    queue.retain(|job| {
        // 取消、结束或换阶段时，旧线程的恢复请求不能误发给下一轮同名安装。
        if !job.can_cancel() || !job.paused() || !jobs.clone().any(|live| live.same_task(job)) {
            return false;
        }
        if available == 0 && !job.blocks_download() {
            return true;
        }
        job.pause(false);
        available = available.saturating_sub(1);
        false
    });
}

#[test]
fn paused_installation_yields_and_resumes_in_order() {
    // 只模拟两个独立任务与单任务上限，不触发下载、实例写入或真实计时。
    let ctx = Context::default();
    let first = Job::new(&ctx, "先开始的安装");
    let other = Job::new(&ctx, "后开始的安装");
    first.pause(true);
    let mut queue = VecDeque::from([first.clone()]);
    let jobs = [&first, &other];
    resume_installations(&mut queue, jobs.into_iter(), 1);
    assert!(first.paused() && queue.len() == 1);
    // 另一任务暂停后原任务自动恢复，再次排队时取消则不能被自动唤醒。
    other.pause(true);
    resume_installations(&mut queue, jobs.into_iter(), 1);
    assert!(!first.paused() && other.paused() && queue.is_empty());
    queue.push_back(other.clone());
    other.cancel();
    resume_installations(&mut queue, jobs.into_iter(), 1);
    assert!(queue.is_empty() && other.cancelled());
}

#[cfg(test)]
fn wait_for_download_stage(app: &mut Launcher) -> Result<()> {
    // 只轮询临时实例的当前阶段，不运行窗口事件循环或触发平台刷新。
    let deadline = Instant::now() + Duration::from_secs(8);
    while app.downloads.resolver().is_some() || app.transfer.is_some() {
        ensure!(Instant::now() < deadline, "等待下载阶段超时。");
        app.tick_downloads();
        app.poll_tasks();
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[test]
fn restored_batch_holds_sleeping_target_and_retries_failed_items() -> Result<()> {
    // 只在临时库模拟中断、休眠和唤醒。两张非法发布编号会在平台请求之前失败。
    let temp = tempfile::tempdir()?;
    // 使用启动器接受的普通绝对路径；Windows 规范化路径会额外带上设备前缀。
    let root = temp.path().to_owned();
    let path = root.join("instances/batch");
    let game = path.join(".minecraft");
    std::fs::create_dir_all(&game)?;
    // 休眠仅在能节约空间时提交，提供足够可压缩的临时内容。
    std::fs::write(game.join("sample.bin"), vec![73_u8; 32 * 1024])?;
    library::stage_mmc(&path, "Demo", &library::component_index("1.21.1", "", "")?)?;
    let mut app = Launcher::new(Context::default(), Library::open(root.clone())?, None);
    // 临时库没有账号，模拟玩家已关闭首次登录页，允许队列执行派发。
    app.login = None;
    let item = app.lib.instance("batch").unwrap().clone();
    let (project, release) = packs::cached_test_project(&root, 1, Kind::Resource)?;
    let valid = Ticket::new(&project, Some(&release));
    let invalid = |name: &str| Ticket {
        id: name.into(),
        name: name.into(),
        release: Some("invalid!".into()),
        ..valid.clone()
    };
    let first = invalid("Project2");
    let last = invalid("Project3");
    let request = Request::Batch {
        target: Target::from(&item),
        loader: String::new(),
        files: vec![first.clone(), valid.clone(), last.clone()],
    };
    app.downloads.enqueue(&root, "恢复批次".into(), request.clone())?;
    app.downloads = Queue::open(&root);
    let job = Job::new(&app.ctx, "切换临时实例状态");
    library::hibernate::change(&root, &item, &job)?;
    app.lib.scan()?;
    app.downloads.log.waiting[0].held = false;
    app.tick_downloads();
    let blocked = Queue::open(&root).log;
    assert!(blocked.history.is_empty() && blocked.waiting.len() == 1);
    assert!(app.downloads.log.waiting[0].held && blocked.waiting[0].request == request);
    assert!(app.transfer.is_none() && app.downloads.resolver().is_none());

    // 中间一项以已核验的本地对象代替联网查询，仍走同一个批量线程、真实 ZIP 发布及队列结算。
    let sleeping = app.lib.instance("batch").unwrap();
    library::hibernate::change(&root, sleeping, &Job::new(&app.ctx, "唤醒临时实例"))?;
    app.lib.scan()?;
    app.warnings.clear();
    let entry = &mut app.downloads.log.waiting[0];
    entry.picks = Arc::from([
        install_cart::BatchItem::new(first.clone(), None),
        install_cart::BatchItem::new(valid, Some(Arc::new(install_cart::Pick {
            project,
            release: Some(release),
        }))),
        install_cart::BatchItem::new(last.clone(), None),
    ]);
    entry.held = false;
    app.tick_downloads();
    wait_for_download_stage(&mut app)?;
    assert!(game.join("resourcepacks/test1.zip").is_file());
    let log = Queue::open(&root).log;
    assert_eq!(log.waiting.len(), 2);
    for (held, expected) in log.waiting.iter().zip([first, last]) {
        assert!(held.held && matches!(&held.request, Request::Batch { files, .. }
            if files.as_slice() == [expected]));
    }
    Ok(())
}

#[test]
fn online_preview_rejects_local_import_and_releases_stale_target() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let path = root.join("instances/demo");
    std::fs::create_dir_all(path.join(".minecraft"))?;
    library::stage_mmc(&path, "Demo", &library::component_index("1.21.1", "", "")?)?;
    let mut app = Launcher::new(Context::default(), Library::open(root.clone())?, None);
    let item = app.lib.instance("demo").unwrap().clone();
    let (project, release) = packs::cached_test_project(&root, 1, Kind::Resource)?;
    let request = Request::Online {
        target: Some(Target::from(&item)),
        loader: String::new(),
        file: Ticket::new(&project, Some(&release)),
        name: String::new(),
        chosen: vec![],
    };
    // 模拟队列已派发、解析尚未交接给预览的间隙。本地拖入不得占用该请求的前台。
    assert!(app.submit(project.name.clone(), request.clone())?);
    app.downloads.resolving = Some(Task::start(&app.ctx, "离线核对", move |_| {
        Ok(Resolved(project, release))
    }));
    app.local_pack(path);
    assert!(app.transfer.is_none() && app.downloads.resolver().is_some());
    app.warnings.clear();
    wait_for_download_stage(&mut app)?;
    assert!(app.downloads.owns_preview(app.preview.as_ref().unwrap()));
    assert!(app.has_installation_slot() && app.resume_limit() == 0);

    // 目标消失只结算一次，保留原请求供失败重试，同时释放确认名额和队列入口。
    app.lib.instances.clear();
    app.instances_changed();
    assert!(app.preview.is_none() && !app.downloads_busy() && app.resume_limit() == 1);
    let log = Queue::open(&root).log;
    assert!(log.waiting.is_empty() && log.history.len() == 1);
    assert!(log.history[0].result == Outcome::Failed && log.history[0].retry == Some(request));
    Ok(())
}

#[cfg(test)]
fn comparing_pack_upgrade(root: &Path) -> Result<(Launcher, Request, PathBuf)> {
    use crate::library::history::upgrade;
    // 比较任务也使用普通临时库路径，避免给后续独立安装传入设备路径。
    let root = root.to_owned();
    let job = Job::new(&Context::default(), "离线整合包");
    let stage = |path: &Path, release: &str| -> Result<()> {
        std::fs::create_dir_all(path.join(".minecraft"))?;
        library::stage_mmc(path, "Demo", &library::component_index("1.21.1", "", "")?)?;
        io::write_json(
            &path.join("modpack.json"),
            &json!({"source":"modrinth","project":"Demo","release":release,"version":release}),
        )?;
        upgrade::record(path, &job)
    };
    stage(&root.join("instances/demo"), "1")?;
    let mut app = Launcher::new(Context::default(), Library::open(root.clone())?, None);
    let item = app.lib.instance("demo").unwrap().clone();
    let request = Request::Online {
        target: Some(Target::from(&item)),
        loader: String::new(),
        file: Ticket {
            source: Source::Modrinth,
            kind: Kind::Pack,
            id: "Demo".into(),
            release: Some("2".into()),
            name: "Demo".into(),
        },
        name: String::new(),
        chosen: vec![7],
    };
    assert!(app.submit("Demo".into(), request.clone())?);
    let work = tempfile::tempdir_in(&root)?;
    let candidate = work.path().join("candidate");
    stage(&candidate, "2")?;
    let plan = upgrade::Plan::compare(&root, item, work, &job)?;
    let owner = app.downloads.online_owner().unwrap().clone();
    app.transfer = Some(Transfer::compared(&app.ctx, owner, plan));
    app.count_bytes(123);
    Ok((app, request, candidate))
}

#[cfg(test)]
fn pending_pack_upgrade(root: &Path) -> Result<(Launcher, Request, PathBuf)> {
    let (mut app, request, candidate) = comparing_pack_upgrade(root)?;
    wait_for_download_stage(&mut app)?;
    assert!(app.upgrade.is_some() && app.downloads.active() && app.resume_limit() == 0);
    Ok((app, request, candidate))
}

#[test]
fn paused_pack_comparison_keeps_owner_and_yields_slot() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, request, candidate) = comparing_pack_upgrade(temp.path())?;
    // 保留正常的登录页阻塞规则；本例只观察玩家关闭登录页后的调度。
    app.login = None;
    let owner = app.downloads.online_owner().unwrap().clone();
    let comparison = app.transfer.as_ref().unwrap().job().clone();
    app.downloads.toggle(comparison.clone());
    // 同实例批量写入不能插队；独立游戏只在临时库延迟创建，不下载任何文件。
    let conflict = Request::Batch {
        target: request.target().unwrap().clone(),
        loader: String::new(),
        files: vec![],
    };
    app.downloads.enqueue(&app.lib.root, "冲突项".into(), conflict.clone())?;
    let mut behavior = app.lib.behavior();
    behavior.prepare_games = false;
    app.lib.set_behavior(behavior)?;
    app.queue_game(GameRequest::Install {
        mc: "1.21.2".into(),
        name: "独立任务".into(),
        loader: None,
    })?;
    app.tick_downloads();
    assert!(app.downloads.owns_online(&owner) && app.downloads.parallel_count() == 1);
    assert!(app.downloads.log.waiting[0].request == conflict);
    assert!(comparison.paused() && app.transfer.as_ref().unwrap().job().same_task(&comparison));
    // 后台发布不能抢走前台结果。即使差异计划早已生成，也须继续后才弹出确认。
    let deadline = Instant::now() + Duration::from_secs(8);
    while app.downloads.parallel() {
        ensure!(Instant::now() < deadline, "等待独立安装超时。");
        app.poll_tasks();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.upgrade.is_none() && candidate.exists() && app.downloads.total == 123);
    assert!(app.downloads.log.history[0].result == Outcome::Success);
    app.downloads.toggle(comparison);
    wait_for_download_stage(&mut app)?;
    assert!(app.upgrade.is_some() && app.downloads.owns_online(&owner));
    app.confirm_upgrade(false);
    assert!(app.downloads.log.history[0].received == 123);
    Ok(())
}

#[test]
fn stale_upgrade_only_releases_its_own_request() -> Result<()> {
    for (removed, unrelated) in [(true, false), (false, false), (false, true)] {
        let temp = tempfile::tempdir()?;
        let (mut app, request, candidate) = pending_pack_upgrade(temp.path())?;
        if unrelated {
            // 后来的请求可以具有完全相同的项目、目标和版本，只有入队身份不同。
            app.downloads.log.active.as_mut().unwrap().owner = Arc::default();
        }
        if removed {
            app.lib.instances.clear();
        } else {
            // 保持目录名和游戏版本不变，模拟刷新后看到同名的新实例。
            app.lib.instances[0].uuid = uuid::Uuid::new_v4().to_string();
        }
        app.instances_changed();
        assert!(app.upgrade.is_none() && !candidate.exists() && app.warnings.len() == 1);
        assert_eq!(app.downloads.active(), unrelated);
        if unrelated {
            assert!(app.downloads.log.history.is_empty());
        } else {
            let log = Queue::open(&app.lib.root).log;
            assert!(log.history.len() == 1 && log.history[0].result == Outcome::Failed);
            assert!(log.history[0].retry == Some(request) && log.waiting.is_empty());
        }
    }
    Ok(())
}

#[test]
fn compared_pack_stays_queued_until_final_outcome() -> Result<()> {
    for expected in [Outcome::Cancelled, Outcome::Failed, Outcome::Success] {
        let temp = tempfile::tempdir()?;
        let (mut app, request, candidate) = pending_pack_upgrade(temp.path())?;
        // 等待差异确认时既不能记成功，也不能丢掉重启后要重新核验的目标和勾选。
        let log = Queue::open(&app.lib.root).log;
        assert!(log.history.is_empty() && log.waiting.len() == 1);
        assert!(log.waiting[0].held && log.waiting[0].request == request);
        if expected == Outcome::Failed {
            // 比较完成后篡改暂存区，强制实际应用失败，原始实例不能被替换。
            std::fs::write(candidate.join(".minecraft/changed.txt"), b"changed")?;
        }
        app.confirm_upgrade(expected != Outcome::Cancelled);
        if expected != Outcome::Cancelled {
            // 自己的 active 不应阻止启动应用线程，应用成功才写入唯一一条成功记录。
            assert!(app.downloads.active() && app.transfer.is_some());
            wait_for_download_stage(&mut app)?;
        }
        assert!(!app.downloads_busy());
        assert_eq!(app.warnings.len(), usize::from(expected == Outcome::Failed));
        let log = Queue::open(&app.lib.root).log;
        assert!(log.waiting.is_empty() && log.history.len() == 1);
        assert!(log.history[0].result == expected && log.history[0].received == 123);
        assert!(log.history[0].retry.as_ref() == (expected == Outcome::Failed).then_some(&request));
    }
    Ok(())
}

#[test]
fn queue_reopens_in_order_and_requires_confirmation() -> Result<()> {
    // 只写入临时日志，模拟程序中断时有一份在途和两份排队任务。
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let mut queue = Queue::open(root);
    let game = |mc: &str| Request::Game {
        mc: mc.into(),
        name: String::new(),
        loader: None,
    };
    for mc in ["1.21.1", "1.21.2", "1.21.3"] {
        queue.enqueue(root, mc.into(), game(mc))?;
    }
    queue.log.active = Some(queue.log.waiting.remove(0));
    queue.log.waiting.swap(0, 1);
    queue.set_rate(root, 512)?;
    assert!(queue.set_rate(root, MAX_DOWNLOAD_RATE + 1).is_err());
    assert_eq!(queue.log.rate, 512);
    let mut loaded = Queue::open(root);
    assert_eq!(loaded.log.rate, 512);
    assert!(loaded.log.active.is_none() && loaded.log.waiting.iter().all(|v| v.held));
    assert_eq!(
        loaded
            .log
            .waiting
            .iter()
            .map(|v| v.title.as_str())
            .collect::<Vec<_>>(),
        ["1.21.1", "1.21.3", "1.21.2"]
    );
    assert!(loaded.enqueue(root, "重复".into(), game("1.21.1")).is_err());
    // 失败历史保留重试信息。损坏的文件只读报错，禁止新建任务覆盖原始日志。
    let failed = loaded.log.waiting.remove(0);
    loaded.completed(failed, Outcome::Failed, 2048);
    loaded.save(root)?;
    assert!(Queue::open(root).log.history[0].retry.is_some());
    let path = root.join("downloads.json");
    std::fs::write(&path, b"broken")?;
    let mut damaged = Queue::open(root);
    assert!(damaged.set_rate(root, 256).is_err());
    assert_eq!(damaged.log.rate, 0);
    assert_eq!(std::fs::read(path)?, b"broken");
    Ok(())
}
