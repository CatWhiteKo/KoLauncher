//! 下载队列由主线程派发独立任务，同一实例写入及待确认步骤串行执行。持久化仅使用稳定标识，重启后等待用户确认，不执行队列内的命令。
use super::*;
use crate::{io, packs::Ticket};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
mod panel;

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
    fn lookup(&self, lib: &Library) -> Result<Instance> {
        let item = lib
            .instances
            .iter()
            .find(|i| i.uuid == self.uuid && i.version == self.mc)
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
}

#[derive(Serialize, Deserialize)]
struct Entry {
    title: String,
    request: Request,
    held: bool,
    // 仅保留当前会话中的选中项身份，关闭程序后从平台编号重新查询。
    #[serde(skip)]
    picks: Vec<Arc<install_cart::Pick>>,
    // 只有转入并行区的任务持有工作句柄和先前预览的字节数，重启后都重新核对。
    #[serde(skip)]
    transfer: Option<Transfer>,
    #[serde(skip)]
    received: u64,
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

enum Resolved {
    Online(packs::Project, packs::Release),
    Batch(Vec<Arc<install_cart::Pick>>),
}
/// 限速以 KiB/s 存储，设置页和队列读取时共用 1 GiB/s 的上限。
pub(crate) const MAX_DOWNLOAD_RATE: u32 = 1_048_576;

pub(super) struct Queue {
    // 底栏只切换查看位置，不调整实际队列顺序，也不跨会话保存。
    selected: usize,
    log: Log,
    fault: Option<String>,
    resolving: Option<Task<Resolved>>,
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
                log.waiting.len() <= 128 && log.history.len() <= 100 && log.rate <= MAX_DOWNLOAD_RATE,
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
            selected: 0,
            log,
            fault,
            resolving: None,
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

    fn enqueue(&mut self, root: &Path, title: String, request: Request) -> Result<()> {
        ensure!(
            self.log.waiting.len() + self.parallel_count() + usize::from(self.active()) < 128,
            "下载队列已满。"
        );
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
        self.log.waiting.push(Entry {
            title,
            request,
            held: false,
            picks: vec![],
            transfer: None,
            received: 0,
        });
        if let Err(e) = self.save(root) {
            self.log.waiting.pop();
            return Err(e);
        }
        Ok(())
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
    }

    /// 设置绘制时会暂时移出 Launcher，必须使用调用方当前持有的设置对象枚举 Java 任务。
    fn transfers<'a>(&'a self, settings: &'a Settings) -> impl Iterator<Item = &'a Job> + Clone {
        self.installation_jobs().chain(settings.java_downloads())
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
        self.downloads.enqueue(&self.lib.root, title, request)?;
        // 忙碌时保留排队顺序，由底栏显示进度，不打断当前页面。
        if !later {
            self.downloads.log.active = self.downloads.log.waiting.pop();
            self.save_downloads();
        }
        self.ctx.request_repaint();
        Ok(!later)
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
        let request = Request::Batch {
            target: Target::from(&item),
            loader: loader.clone(),
            files: picks
                .iter()
                .map(|p| Ticket::new(&p.project, p.release.as_ref()))
                .collect(),
        };
        let title = if picks.len() == 1 {
            format!("{} · {}", item.label(), picks[0].project.name)
        } else {
            format!(
                "{} · {} (+{})",
                item.label(),
                picks[0].project.name,
                picks.len() - 1
            )
        };
        if self.submit(title, request)? {
            if let Err(e) = self.start_batch(item, loader, picks) {
                self.end_download(Outcome::Failed);
                return Err(e);
            }
        } else {
            if let Some(entry) = self.downloads.log.waiting.last_mut() {
                entry.picks = picks;
            }
        }
        Ok(())
    }
    /// 勾选、切换目标或改名时立即更新当前在线任务。后台并发项各自保留已确认的快照。
    pub(super) fn save_preview(&mut self) {
        let Some(dialog) = self.preview.as_ref() else {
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
        if self.closing && outcome == Outcome::Cancelled {
            entry.held = true;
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
    pub(super) fn tick_downloads(&mut self) {
        // 前台空闲时恢复最早的后台任务，底栏继续显示实时进度，不抢走页面选择。
        if !self.downloads.active()
            && self.transfer.is_none()
            && self.preview.is_none()
            && self.downloads.parallel()
            && self.upgrade.is_none()
        {
            let mut entry = self.downloads.log.parallel.remove(0);
            self.transfer = entry.transfer.take();
            self.downloads.total = std::mem::take(&mut entry.received);
            self.downloads.log.active = Some(entry);
        }
        // 手动继续优先于尚未派发的安装。按任务身份而非底栏下标定位，切换前后台不丢请求。
        if !self.closing && !self.downloads.resumes.is_empty() {
            let mut resumes = std::mem::take(&mut self.downloads.resumes);
            resume_installations(&mut resumes, self.installation_jobs(), self.lib.network().tasks);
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
            || self.installation_jobs().filter(|job| !job.paused()).count() >= self.lib.network().tasks
            || self.settings.active()
            || self.before_download.is_some()
            || !self.warnings.is_empty()
        {
            return;
        }
        let log = &self.downloads.log;
        // 仅将已确认的独立安装转到后台。预览、差异比较、修复等仍占用唯一前台入口。
        if self.transfer.is_some() || log.active.is_some() {
            let (Some(active), Some(task)) = (&log.active, &self.transfer) else {
                return;
            };
            if !task.notify_install
                || matches!(&active.request,
                Request::Online { file, .. } if file.kind == Kind::Pack && !task.target.is_empty())
            {
                return;
            }
        }
        // 冲突项原位排队，后面无关的实例可以先运行；降低上限只暂停派发。
        let Some(i) = log.waiting.iter().position(|entry| {
            !entry.held
                && !log
                    .active
                    .iter()
                    .chain(&log.parallel)
                    .any(|other| entry.request.conflicts(&other.request))
        }) else {
            return;
        };
        if let Some(mut entry) = self.downloads.log.active.take() {
            let mut task = self.transfer.take().expect("已确认的安装任务");
            task.follow = false;
            entry.transfer = Some(task);
            entry.received = std::mem::take(&mut self.downloads.total);
            self.downloads.log.parallel.push(entry);
            progress::close(&self.ctx);
        }
        self.ctx.request_repaint();
        let entry = self.downloads.log.waiting.remove(i);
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
        if let Request::Batch { target, loader, .. } = &request
            && let Some(active) = self.downloads.log.active.as_mut()
            && !active.picks.is_empty()
        {
            let picks = std::mem::take(&mut active.picks);
            return self.start_batch(target.lookup(&self.lib)?, loader.clone(), picks);
        }
        let job = self.download_job("核对项目版本", &self.settings);
        let task = Task::spawn(job, move |job| match request {
            Request::Online {
                target,
                loader,
                file,
                ..
            } => {
                let mc = target
                    .as_ref()
                    .filter(|_| file.kind != Kind::Pack)
                    .map_or("", |t| t.mc.as_str());
                let (project, release) = file.resolve(mc, &loader, job)?;
                Ok(Resolved::Online(
                    project,
                    release.context("缺少指定版本。")?,
                ))
            }
            Request::Batch {
                target,
                loader,
                files,
            } => {
                let mut picks = Vec::new();
                for (index, file) in files.iter().enumerate() {
                    job.progress(&file.name, index, files.len());
                    let (project, release) = file.resolve(&target.mc, &loader, job)?;
                    picks.push(Arc::new(install_cart::Pick { project, release }));
                }
                Ok(Resolved::Batch(picks))
            }
            _ => unreachable!(),
        });
        self.downloads.resolving = Some(task);
        Ok(())
    }
    fn dispatch_resolved(&mut self, data: Resolved) -> Result<()> {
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
        match (entry.request.clone(), data) {
            (Request::Online { target, loader, .. }, Resolved::Online(p, r)) => {
                let target = target.map(|t| t.lookup(&self.lib)).transpose()?;
                self.start_online(p, r, target, loader);
                ensure!(self.transfer.is_some(), "无法开始项目下载。");
            }
            (Request::Batch { target, loader, .. }, Resolved::Batch(picks)) => {
                self.start_batch(target.lookup(&self.lib)?, loader, picks)?;
            }
            _ => anyhow::bail!("下载任务已变化。"),
        }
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
