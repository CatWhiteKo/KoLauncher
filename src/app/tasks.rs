//! 安装、启动和 Java 补选之间的事务边界。每次请求独立持有目标、偏好和结果通道。
use super::*;
use crate::global::Global;
use crate::library::{backups::Trigger, history::save_reason};
use crate::locale::tr;
use crate::notification::Notice;
use crate::settings::studio::automatic;
use std::{process::ExitStatus, sync::Arc};

// 手动补选同时携带原选择范围，不能在收到异步结果时根据当前页面重新猜测目标。
type JavaPreference = Option<(library::JavaScope, PathBuf)>;

pub(super) enum Prompt {
    Java {
        id: String,
        requirement: java::Requirement,
        reply: Sender<java::Resolved>,
        job: Job,
    },
    Review(update_review::Review),
    Check(preflight::Question),
    Manual(packs::Manual),
    // 整批共享原始草稿身份，每项携带自己的勾选引用，避免迟到的回执清掉另一个加载器的选择。
    Installed(Arc<install_cart::CartKey>, Arc<install_cart::Pick>, JavaPreference),
    // 两份本机运行记录提交成功后刷新已打开的设置，即使随后取消启动也能看到已准备的组件。
    Prepared(String),
    // 仅将已核验的房间快速加入能力带回页面，不传递本地转发地址或邀请码。
    RoomUnsupported(String, String),
    // 自动同步的连接提示与配置错误都不阻塞游戏，也不显示确认弹窗。
    SyncNotice(String),
    // 以启动任务而不是当前界面选择为准，确保并行启动时首页显示各自实际采用的 JVM。
    Runtime(Job, java::Runtime),
    Playing(Job, Instant, Sender<game::Stop>, Option<PathBuf>),
    StopDelayed(Job, Option<String>),
    WindowReady(Job),
}

#[derive(Clone)]
pub(super) struct Hooks {
    pub send: Sender<Prompt>,
    pub ctx: Context,
}

impl Hooks {
    pub(super) fn send(&self, event: Prompt) {
        if self.send.send(event).is_ok() {
            self.ctx.request_repaint();
        }
    }
}

/// 服务端只借用现有的 Java 补选窗口。空作用域的补选仅回复后台任务，不覆盖源实例或全局偏好。
pub(crate) struct ServerJava(Hooks);

impl Launcher {
    pub(crate) fn server_java(&self) -> ServerJava {
        ServerJava(self.hooks.clone())
    }
}

impl ServerJava {
    pub(crate) fn resolve(
        self,
        preferred: Vec<PathBuf>,
        version: &Value,
        job: &Job,
    ) -> Result<java::Runtime> {
        // 控制台与源实例的偏好都只作为候选，检测通过后仅交给本次创建任务。
        let selection = Selection {
            scope: library::JavaScope::default(),
            preferred,
            hooks: self.0,
            trial: None,
        };
        let requirement = java::Requirement::Exact(game::required_java(version)?);
        selection.resolve(requirement, job).map(|selected| selected.runtime)
    }
}

/// 探测前固定全局和实例偏好。等待选择时不持有配置锁，也不阻塞主窗口。
#[derive(Clone)]
struct Selection {
    scope: library::JavaScope,
    preferred: Vec<PathBuf>,
    hooks: Hooks,
    // 只在明确的试跑请求中携带。补选和首启准备均不得把本轮临时值写回实例。
    trial: Option<trial::Override>,
}

impl Selection {
    fn new(app: &Launcher, id: &str) -> Self {
        Self {
            scope: library::JavaScope::capture(&app.lib, id),
            preferred: app.lib.java_preferences(id).map(Path::to_owned).collect(),
            hooks: app.hooks.clone(),
            trial: None,
        }
    }

    /// 修复和模组安装只能沿用任务发起时的实例，不允许根据返回的目录名重新取得写入权限。
    fn preference(&self, selected: Option<java::Resolved>) -> JavaPreference {
        let path = selected?.preference()?;
        Some((self.scope.clone(), path))
    }

    /// 只有新建游戏或明确在副本换版才接收新身份；原地切换仍复用最初的实例快照。
    fn published_preference(
        &self,
        root: &Path,
        id: &str,
        selected: Option<java::Resolved>,
    ) -> JavaPreference {
        let path = selected?.preference()?;
        match self.scope.published(root, id) {
            Ok(scope) => Some((scope, path)),
            Err(error) => {
                // 文件已发布，辅助偏好校验失败不能把一次成功安装变成需要重试的失败任务。
                eprintln!("无法确认实例身份，已保留安装结果，未写回 Java 偏好：{error:#}");
                None
            }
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
    ) -> Result<(String, Option<java::Resolved>)> {
        inst.check_repair_target(root)?;
        // 已准备实例的手动修复可以替换运行记录。首次准备只允许无覆盖地创建新记录。
        let initial = first_launch || inst.needs_preparation()?;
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
                let resolved = self.installer(version, job)?;
                let runtime = resolved.runtime.clone();
                selected = Some(resolved);
                Ok(runtime)
            },
            job,
        )?;
        // 首次启动只创建缺失的运行记录。在网络请求期间，外部写入优先。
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
        let id = library::publish_repair(root, version, inst, initial, pending)?;
        Ok((id, selected))
    }

    /// 补丁安装器和游戏使用相同的选择规则。推荐版本只影响自动排序，不要求玩家再确认。
    fn installer(&self, version: &Value, job: &Job) -> Result<java::Resolved> {
        let recommended = game::required_java(version)?;
        self.resolve(java::Requirement::Game(recommended), job)
    }

    /// 只有本机没有可用的候选时才补选，不能因为玩家选的版本不同就要求下载推荐版。
    fn resolve(
        &self,
        requirement: java::Requirement,
        job: &Job,
    ) -> Result<java::Resolved> {
        job.progress("查找 Java 运行环境", 0, 0);
        if let Some(runtime) = self.trial.as_ref().and_then(|setup| setup.runtime.as_ref()) {
            // 试跑用于对比具体版本。已选文件失效时必须反馈，不能悄悄退回原 JVM 干扰判断。
            let current = java::probe(&runtime.path, job)?;
            ensure!(current == *runtime && requirement.accepts(&current),
                "临时选择的 Java 已变化或不可用，请重新选择。");
            return Ok(java::Resolved { runtime: current, explicit: false });
        }
        let paths = self.preferred.iter().map(PathBuf::as_path);
        if let Some(runtime) = java::select(requirement, paths, job)? {
            return Ok(java::Resolved { runtime, explicit: false });
        }
        job.progress("等待选择 Java 运行环境", 0, 0);
        let (reply, receiver) = mpsc::channel();
        self.hooks.send(Prompt::Java {
            id: self.scope.id.clone(),
            requirement,
            reply,
            job: job.clone(),
        });
        loop {
            job.check()?;
            match receiver.recv_timeout(Duration::from_millis(100)) {
                Ok(selected) => {
                    // 补选期间可执行文件可能发生变化。即使主版本相同，也不能静默换成另一份 JVM。
                    let runtime = java::probe(&selected.runtime.path, job)?;
                    ensure!(
                        runtime == selected.runtime && requirement.accepts(&runtime),
                        "所选 Java 已变化或不适用，请重新选择。"
                    );
                    return Ok(selected);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    job.cancel();
                    anyhow::bail!("任务已取消。");
                }
            }
        }
    }
}

// 强制结束的确认绑定这一次运行，游戏自行退出时随 Play 一并清除。
#[derive(PartialEq, Eq)]
enum StopState {
    Ready,
    Waiting,
    Delayed,
    Confirm,
}

/// 点击启动时固定本局是否参与统计。工具页的暂停是实时开关，不能事后补记暂停区间。
#[derive(Default)]
pub(super) struct Playtime {
    requested: Option<Instant>,
    paused_since: Option<Instant>,
    excluded: Duration,
}

impl Playtime {
    fn new(record_time: bool, paused: bool) -> Self {
        // 未获准记录的轮次不留开始时间，即使中途打开记录或恢复统计也从下一局才生效。
        Self {
            requested: (record_time && !paused).then(Instant::now),
            ..Self::default()
        }
    }

    fn recording(&self, paused: bool) -> bool {
        self.requested.is_some() && !paused
    }

    // 仅在游戏进程运行期间观察暂停变化，授权、准备和收尾时间不参与扣减。
    fn observe_pause(&mut self, paused: bool, now: Instant) {
        if self.requested.is_none() {
            return;
        }
        if paused {
            // 连续暂停多帧只记第一次，恢复时一次性扣除这段时间。
            self.paused_since.get_or_insert(now);
        } else if let Some(start) = self.paused_since.take() {
            self.excluded += now.saturating_duration_since(start);
        }
    }

    /// 首页和退出结算共用同一个判断。暂停期间只显示已存历史，也不写入本轮次数或样本。
    pub(super) fn seconds(&self, elapsed: Duration, paused: bool) -> Option<u64> {
        self.recording(paused)
            .then(|| elapsed.saturating_sub(self.excluded).as_secs())
    }
}

/// 一个游戏会话可能先结束进程、后完成诊断和存档保护。主线程按进程时刻合并多个异步结果。
#[derive(Default)]
pub(super) struct AutoExit {
    last: Option<(Instant, bool)>,
    failed: bool,
}

impl AutoExit {
    fn observe(&mut self, ended: Instant, requested: bool) {
        // HashMap 遍历顺序和后台任务返回顺序都不能改变最后一个游戏的设置。
        if self.last.is_none_or(|(previous, _)| ended > previous) {
            self.last = Some((ended, requested));
        }
    }

    fn requested(&self) -> bool {
        !self.failed && self.last.is_some_and(|(_, requested)| requested)
    }
}

/// 点击启动时固定本次请求。唤醒任务只带回这一份内存快照，不持有或保存任何登录令牌。
pub(super) struct LaunchSetup {
    account: Account,
    playtime: Playtime,
    options: Arc<Global>,
    profile: crate::settings::GameProfile,
    jvm: Vec<String>,
    selection: Selection,
    behavior: library::preferences::Behavior,
}

impl LaunchSetup {
    fn capture(
        app: &mut Launcher,
        item: &Instance,
        trial: Option<(trial::Override, Vec<String>)>,
    ) -> Result<Self> {
        let account = app.lib.launch_account(item)?.clone();
        if trial.is_some() {
            ensure!(!item.sleeping() && app.lib.instance(&item.id) == Some(item),
                "实例已变化，请重新选择临时启动目标。");
        }
        // 只写回全局和本实例的启动草稿。无效参数必须在解压或登录前暴露。
        app.settings.flush_for_launch(&mut app.lib, &item.id)?;
        // 试跑只替换内存中的这一份启动快照。不能在正式设置中先临时写入再复原。
        let mut selection = Selection::new(app, &item.id);
        let jvm = if let Some((once, arguments)) = trial {
            selection.trial = Some(once);
            arguments
        } else {
            app.lib.jvm(&item.id)?.effective(&app.lib.jvm("")?).build()?
        };
        let options = Arc::new(app.lib.game_options(&item.id));
        options.validate_env()?;
        Ok(Self {
            account,
            playtime: Playtime::new(options.record_time, app.lib.activity().paused),
            options,
            profile: crate::settings::GameProfile::capture(&app.lib.root, item)?,
            jvm,
            selection,
            behavior: app.lib.behavior(),
        })
    }
}

/// 退出保护和外部命令持有同一个实例占用权，但绝不能共享取消开关。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Finish {
    None,
    Protecting,
    Syncing,
    Command,
}

pub(super) struct Play {
    pub(super) playtime: Playtime,
    pub item: Instance,
    // 从本轮启动任务接收，游戏运行期间修改设置不应改变首页正在使用的 Java。
    pub(super) runtime: Option<java::Runtime>,
    // 每个启动任务独占一次快速进入目标，取消或结束后随任务释放。
    quick: Option<crate::settings::saves::Quick>,
    pub started: Option<Instant>,
    stop: Option<Sender<game::Stop>>,
    stop_state: StopState,
    pub options: Arc<Global>,
    // 只持有这一局选中的游戏偏好，不持有磁盘文件或其他实例的配置。
    profile: crate::settings::GameProfile,
    behavior: library::preferences::Behavior,
    // 退出后命令可独立取消，不能把它的耗时计入游戏，或把命令失败当作游戏崩溃。
    finish: Finish,
    // 取消云端传输也不能吞掉用户原有的退出命令，命令独立持有到同步任务收尾。
    after_sync: Option<Box<game::Commands>>,
    jvm: Vec<String>,
    selection: Selection,
    task: Option<Task<PlayResult>>,
}

enum PlayResult {
    Exited(
        ExitStatus,
        bool,
        Instant,
        Duration,
        Box<game::Commands>,
        Option<diagnose::Findings>,
        Option<library::activity::LaunchSample>,
        automatic::Checked,
    ),
    // 两种备份的失败分别反馈；即使其一失败也必须处理另一种保护和已配置的脚本。
    Protected {
        commands: Option<Box<game::Commands>>,
        sync: automatic::Checked,
        failures: Vec<String>,
        warnings: Vec<String>,
    },
    Synced(Vec<String>),
    Cleaned,
}

impl Play {
    pub(super) fn trial_memory(&self) -> Option<java::Memory> {
        self.selection.trial.as_ref().map(|setup| setup.memory)
    }

    pub(super) fn finishing(&self) -> bool {
        self.finish != Finish::None
    }

    pub(super) fn syncing(&self) -> bool {
        self.finish == Finish::Syncing
    }

    /// 进程已交给启动器管理，或者已进入不可撤销的进程创建阶段，关窗只能最小化。
    /// 保护阶段即便在提交备份，也没有游戏进程需要托管，应等待任务完成后真正退出。
    fn holds_process(&self) -> bool {
        !self.finishing() && (self.started.is_some() || self.task.as_ref().is_some_and(|task| {
            !task.job.can_cancel() && !task.job.cancelled()
        }))
    }

    fn start_exit_command(&mut self, ctx: &Context, commands: Box<game::Commands>) {
        self.finish = Finish::Command;
        self.task = Some(Task::start(ctx, "退出后命令", move |job| {
            commands.after_exit(job)?;
            Ok(PlayResult::Cleaned)
        }));
    }

    /// 封面、右键菜单和日志工具栏共用同一操作。包装器不一定是游戏进程，只能重试正常退出。
    pub(super) fn stop_label(&self) -> Option<&'static str> {
        self.stop.as_ref()?;
        match self.stop_state {
            StopState::Ready => Some(tr("停止游戏")),
            StopState::Delayed if self.options.wrapper.trim().is_empty() => Some(tr("强制结束")),
            StopState::Delayed => Some(tr("重试停止")),
            StopState::Waiting | StopState::Confirm => None,
        }
    }

    pub(super) fn request_stop(&mut self) {
        if self.stop_label().is_none() {
            return;
        }
        if self.stop_state == StopState::Delayed && self.options.wrapper.trim().is_empty() {
            self.stop_state = StopState::Confirm;
        } else {
            self.send_stop(game::Stop::Close);
        }
    }

    fn send_stop(&mut self, request: game::Stop) {
        // 发送端断开表示进程等待任务已经结束，交给本轮完成通知回收，不能转发到下一轮。
        if self
            .stop
            .as_ref()
            .is_some_and(|tx| tx.send(request).is_ok())
        {
            self.stop_state = StopState::Waiting;
        }
    }

    pub(super) fn confirming_stop(&self) -> bool {
        self.stop_state == StopState::Confirm
    }

    pub(super) fn confirm_stop(&mut self, force: bool) {
        if self.confirming_stop() {
            self.stop_state = StopState::Delayed;
            if force {
                self.send_stop(game::Stop::Force);
            }
        }
    }

    pub(super) fn preparing(&self) -> Option<&Job> {
        // 游戏已启动或正在执行退出命令时，底栏不再显示首次准备阶段的历史。
        let job = &self.task.as_ref()?.job;
        (self.started.is_none() && !self.finishing() && job.tracks_install()).then_some(job)
    }

    /// 选择 Java 和核验本地文件期间均可撤回，实际取消还需与进程创建竞争提交权。
    pub(super) fn can_cancel(&self) -> bool {
        self.finish != Finish::Protecting && self.task.as_ref().is_some_and(|task| task.job.can_cancel())
    }

    pub(super) fn cancel(&self) {
        if self.can_cancel() && let Some(task) = &self.task {
            task.job.cancel();
        }
    }

    pub(super) fn label(&self) -> &'static str {
        match self.finish {
            Finish::Protecting => return tr("游戏退出后备份"),
            Finish::Syncing => return if crate::locale::english() { "Syncing worlds" } else { "正在同步存档" },
            Finish::Command => return tr("退出后命令"),
            Finish::None => {}
        }
        if self.started.is_some() {
            return match self.stop_state {
                StopState::Ready => tr("游戏运行中"),
                StopState::Waiting => tr("正在停止…"),
                StopState::Delayed | StopState::Confirm => tr("等待退出"),
            };
        }
        if let Some(task) = &self.task
            && task.job.can_cancel()
        {
            let phase = task.job.snapshot().phase;
            if phase.contains("Java") {
                return tr("等待 Java…");
            }
            if phase.contains("校验") {
                return tr("校验文件…");
            }
        }
        tr("正在启动…")
    }
}

pub(super) struct Confirmation {
    // 只有在线预览持有发起它的队列标识。本地包的来源字段不能用来判断任务归属。
    pub(super) owner: Option<Arc<()>>,
    pub candidates: Vec<Instance>,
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
            owner: None,
            candidates: Vec::new(),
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
    Lock,
    Toggle,
    Recycle,
    // 手动选择历史版本时，安装器在发布前额外模拟替换后的依赖图。
    Update(Box<(packs::Project, packs::Release)>, bool),
}

// 批量启停指定最终状态，混合选择时不会将已达到目标状态的文件反向切换。
#[derive(Clone, Copy)]
pub(super) enum Batch {
    Enable(bool),
    Recycle,
    UpdateAll,
}

/// 在发起唤醒时固定用户意图，避免解压期间切换实例或修改双击偏好改变后续操作。
pub(super) enum AfterWake {
    // 休眠和“仅唤醒”都只更新磁盘与实例列表。
    None,
    // 解压完成重新验证账号与目录，不在后台读取此后才修改的启动设置。
    Launch(Box<LaunchSetup>),
    Settings,
}

enum Completed {
    // 后台只负责文件操作，主线程重新扫描并核对实例后再执行后续动作。
    Hibernated(Box<Instance>, AfterWake),
    Compared(Arc<()>, Box<library::history::upgrade::Plan>),
    ModChanged,
    BatchResult(String, Vec<String>),
    Preview(Box<Confirmation>),
    Exported,
    // 单独的资源包和光影包只更新一个本地目录，无需重建实例库、加载器列表或 Java 选择。
    Media(Kind),
    Published { id: String, java: JavaPreference },
}

pub(super) struct Transfer {
    pub title: String,
    pub follow: bool,
    pub uses_java: bool,
    pub target: String,
    pub repair: String,
    // 复制、快照和目录替换期间不允许重新打开该实例的编辑器。
    pub history: bool,
    pub(super) hibernate: bool,
    // 仅给实际安装任务投递一次桌面结果，避免预览、备份、导出误报。
    pub(super) notify_install: bool,
    batch_kind: Option<Kind>,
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
            history: false,
            hibernate: false,
            notify_install: false,
            batch_kind: None,
            task: Some(task),
        }
    }
    pub fn job(&self) -> &Job {
        &self.task.as_ref().expect("正在运行的任务").job
    }

    /// 离线回归仅替代从平台获取候选包的步骤，仍让真实的比较结果经过前台轮询和队列结算。
    #[cfg(test)]
    pub(super) fn compared(
        ctx: &Context,
        owner: Arc<()>,
        plan: library::history::upgrade::Plan,
    ) -> Self {
        let target = plan.item.id.clone();
        let task = Task::start(ctx, "比较整合包", move |_| {
            Ok(Completed::Compared(owner, Box::new(plan)))
        });
        let mut transfer = Self::new("比较整合包".into(), task);
        transfer.notify_install = true;
        transfer.target = target;
        transfer
    }
}

impl Launcher {
    /// 预览下载、安装、修复与模组更新共用此入口，全部订阅同一份下载设置。
    fn download_task<T: Send + 'static>(
        &self,
        phase: &str,
        work: impl FnOnce(&Job) -> Result<T> + Send + 'static,
    ) -> Task<T> {
        Task::spawn(self.download_job(phase, &self.settings), work)
    }

    /// 下载队列和工作台可能替换文件，退出命令也可能整理目录，均不能同时导入。
    pub(super) fn target_access(&self, id: &str) -> InstanceAccess {
        if self.downloads.uses_target(id) || self.studio.uses(id) {
            return InstanceAccess::ReadOnly;
        }
        match self
            .runs
            .get(id)
            .or_else(|| self.authorizing.as_ref().filter(|p| p.item.id == id))
        {
            Some(play) if play.finishing() => InstanceAccess::ReadOnly,
            Some(_) => InstanceAccess::AddOnly,
            None => InstanceAccess::Editable,
        }
    }

    pub(super) fn in_use(&self, id: &str) -> bool {
        self.target_access(id).busy()
    }

    /// 单项、批量和队列恢复共用。原版首次在线安装模组还会改写加载器和组件索引。
    pub(super) fn install_blocker(&self, item: &Instance, kind: Kind) -> Option<&'static str> {
        if item.sleeping() {
            return Some(tr("请先唤醒目标实例。"));
        }
        match self.target_access(&item.id) {
            InstanceAccess::ReadOnly => Some(tr("请等待当前实例的文件操作完成。")),
            InstanceAccess::AddOnly => match kind {
                Kind::Pack => Some(tr("请先退出目标实例，再更新整合包。")),
                Kind::Mod if item.loader.is_empty() => {
                    Some(tr("首次安装模组加载器需要修改实例组件，请先退出游戏。"))
                }
                Kind::Mod | Kind::Resource | Kind::Shader => None,
            },
            InstanceAccess::Editable => None,
        }
    }

    pub(super) fn can_launch(&self, item: &Instance) -> bool {
        (!item.sleeping() || self.can_hibernate(item))
            && !self.in_use(&item.id)
            && self.authorizing.is_none()
            && !self.settings.removing()
            && self
                .transfer
                .as_ref()
                .is_none_or(|t| t.target != item.id && t.repair != item.version)
    }

    pub(super) fn can_repair(&self, item: &Instance) -> bool {
        !item.sleeping()
            // 首页、诊断和组件页共用同一占用判断，不能在对比发布或回退期间另起修复。
            && !self.instance_busy(item)
            && self.transfer.is_none()
            && !self.downloads.parallel()
            && self.downloads.resolver().is_none()
            && !(self.settings.removing()
                && game::installer_needs_java(&item.version, &item.loader))
            && !self
                .runs
                .values()
                .chain(self.authorizing.iter())
                .any(|p| p.item.version == item.version)
    }

    pub(super) fn start_play(&mut self, item: Instance) -> Result<()> {
        self.start_target(item,None)
    }

    pub(super) fn start_target(
        &mut self,
        item: Instance,
        quick: Option<crate::settings::saves::Quick>,
    ) -> Result<()> {
        self.start_with_options(item, quick, None)
    }

    /// 试跑复用原有身份、占用和存档保护流程。临时选项只消费一次，取消和登录失败也不会残留。
    pub(super) fn start_with_options(
        &mut self,
        item: Instance,
        quick: Option<crate::settings::saves::Quick>,
        trial: Option<(trial::Override, Vec<String>)>,
    ) -> Result<()> {
        ensure!(self.can_launch(&item), "当前实例正在使用或更新。");
        ensure!(self.login.is_none(), "请先完成账号登录。");
        ensure!(!item.sleeping() || quick.is_none(), "请唤醒实例后重新选择快速进入的目标。");
        let setup = LaunchSetup::capture(self, &item, trial)?;
        // 普通启动、命令面板和桌面快捷方式都先恢复文件。旧的存档快捷目标不能跨恢复复用。
        if item.sleeping() {
            return self.start_hibernation(item, AfterWake::Launch(Box::new(setup)));
        }
        self.start_awake(item, setup, quick)
    }

    /// 唤醒期间允许切换全局角色，但已删除、失效或被重新绑定的身份不应由其他玩家接管。
    fn wake_account(&self, item: &Instance, selected: &Account) -> Result<Account> {
        let placement = self.lib.placement(item);
        ensure!(
            placement.follows_current_account() || placement.bound_to(selected),
            "唤醒期间实例绑定已变化，请重新启动。"
        );
        let user = self.lib.accounts.iter()
            .find(|user| user.uuid.eq_ignore_ascii_case(&selected.uuid) && user.client_id == selected.client_id)
            .context("唤醒时选择的账号已移除，请重新选择账号。")?;
        // 凭据已清理但账号列表仍待保存时，只允许用户回到账号中心完成移除。
        ensure!(
            !self.lib.account_removal_pending(user),
            "账号移除未完成，请在账号中心重试移除。"
        );
        Ok(user.clone())
    }

    fn start_awake(
        &mut self,
        item: Instance,
        setup: LaunchSetup,
        quick: Option<crate::settings::saves::Quick>,
    ) -> Result<()> {
        // 唤醒完成前可能开始了新的登录或文件操作，授权之前仍须复核实例占用。
        ensure!(!item.sleeping() && self.can_launch(&item), "当前实例正在使用或更新。");
        ensure!(self.login.is_none(), "请先完成账号登录。");
        let LaunchSetup { account, playtime, options, profile, jvm, selection, behavior } = setup;
        // 主动启动新游戏时，尚在做退出备份的旧游戏不再有权自动关闭启动器。
        self.auto_exit = AutoExit::default();
        self.authorizing = Some(Play {
            playtime,
            behavior,
            quick,
            item,
            runtime: None,
            started: None,
            stop: None,
            stop_state: StopState::Ready,
            options,
            profile,
            finish: Finish::None,
            after_sync: None,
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
                validity: None,
            });
        } else if let Some(player) = self.sessions.get(&account).filter(|player| player.can_launch()) {
            // 当前账号和实例绑定的副账号都按 UUID 与应用标识取票。内存命中直接启动，不打断后台续期。
            self.launch_verified(player.clone());
        } else {
            // 内存未命中时由后台读取系统密钥环，只有票据缺失或过期才需要在线换票。
            let mut login = Login::for_account(account);
            login.begin(&self.ctx, Method::Resume, None);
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
        // 启动已确认，取消此前浏览实例留下的延迟写入，防止覆盖本次启动目标。
        self.sidebar.pending_selection = None;
        let last = self.lib.set_last(&id);
        self.report(last);
        let root = self.lib.root.clone();
        let item = play.item.clone();
        let options = Arc::clone(&play.options);
        let profile = std::mem::take(&mut play.profile);
        let jvm = std::mem::take(&mut play.jvm);
        let selection = play.selection.clone();
        let quick=play.quick.take();
        // 每次启动都建立新的内存缓冲，旧实例的输出和退出通知不会被路由到当前选中的实例。
        let console = game::Console::configured(play.behavior);
        let requested = play.playtime.requested;
        let authorized = Instant::now();
        console.track_launch(requested.is_some());
        self.saved_reports.remove(&id);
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
        play.task = Some(self.download_task("加载实例", move |job| {
            // 身份验证完成后执行本机加载前命令，然后才读取 version.json 和锁定的加载器组件。
            let mut commands = game::Commands::new(&options, &item, &root, &jvm)?;
            // 只有用户明确授权的世界才发起请求。普通实例不遍历 saves，检查异常也不影响启动。
            let notify_sync = |message: String| {
                console.push(&message, true);
                selection.hooks.send(Prompt::SyncNotice(message));
            };
            let direct = options.wrapper.trim().is_empty();
            let mut sync = automatic::before(&root, &item, direct, job, notify_sync);
            job.check()?;
            commands.before_load(job)?;
            // 整合包和直接放入的 MMC 目录只提供组件清单。第一次启动时从可信版本目录补齐到本机，
            // 不借用其他启动器的命令、Java 路径、下载地址或账号。已经准备的实例仍可离线启动。
            let prepared = if item.needs_preparation()? {
                // 首次准备与整合包安装使用同一套文件明细和实时下载设置，检查缓存也可随时取消。
                job.record_install();
                item.check_repair_target(&root)?;
                let version = game::install(&root, &json!({"id":item.version}), job)?;
                // 首启取到官方模板就能排除不支持的快速进入，不必先准备加载器和补选 Java。
                if let Some(target) = quick.as_ref()
                    && let Err(error) = target.check_support(&version)
                {
                    if matches!(target, crate::settings::saves::Quick::Room(_)) {
                        selection.hooks.send(Prompt::RoomUnsupported(item.uuid.clone(), item.version.clone()));
                    }
                    return Err(error);
                }
                let runtime = selection.repair(&root, &item, &version, true, job)?.1;
                selection.hooks.send(Prompt::Prepared(item.id.clone()));
                runtime
            } else {
                None
            };
            job.check()?;
            let metadata = item.metadata()?;
            // 已准备实例同样复核实际生效的参数模板，最终创建进程前仍检查具体目标身份。
            if let Some(target) = quick.as_ref() {
                target.check_support(&metadata)?;
            }
            let prepared_at = Instant::now();
            let recommended = game::required_java(&metadata)?;
            // 首次准备已经核验过 Java 时直接复用；版本与推荐值不同也不要求确认。
            let selected = match prepared {
                Some(selected) => selected,
                None => selection.resolve(java::Requirement::Game(recommended), job)?,
            };
            let java = &selected.runtime;
            selection.hooks.send(Prompt::Runtime(job.clone(), java.clone()));
            console.push(&format!("Java {} · {} · {}", java.version, java.vendor, java.arch), false);
            let java_ready = Instant::now();
            // 普通实例和整合包走同一条无确认启动路径；完整依赖分析只在管理模组时执行。
            preflight::before_play(&root, &item, job)?;
            // 快速进入保留原目标及物理身份，交给最终的进程创建流程核验。
            // 传递本轮实例身份，游戏目录和偏好写入目标由同一份快照确定，准备阶段不改选项文件。
            let checked = Instant::now();
            let (mut child, mut run) = game::launch(
                &root,
                &item,
                &metadata,
                java,
                &player,
                &jvm,
                &options,
                &profile,
                &mut commands,
                quick,
                job,
                &console,
                || {
                    // 对照实际即将使用的文件，启动脚本留下的日志不属于本次游戏崩溃证据。
                    let inventory = preflight::launch_inventory(&root, &item, job)?;
                    Ok(diagnose::Run::begin(&item, inventory, java, recommended, &jvm))
                },
            )?;
            let started = Instant::now();
            // 进程创建成功才登记未确认退出。启动准备失败或被取消不能无故暂停后续同步。
            sync.mark(&root, true, notify_sync);
            console.push("已启动游戏进程", false);
            // Java 启动成功才交付本轮停止通道，准备阶段继续使用原有的任务取消机制。
            let (stop, requests) = mpsc::channel();
            // 成功创建进程后才记录本窗口手动补选的 Java。统计仍使用本次真正启动的版本。
            let java_major = java.major;
            selection.hooks.send(Prompt::Playing(
                job.clone(), started, stop, selected.preference().filter(|_| selection.trial.is_none()),
            ));
            // 仅成功创建进程才推进模组清单。诊断附属文件不可用时不打断游戏。
            run.started(&item, &child, &console);
            let mut window = None;
            let (status, stopped) = child
                .wait(
                    requests,
                    || {
                        // 记录首个匹配的游戏窗口，不推测主菜单、世界或模组载入是否完成。
                        window = Some(started.elapsed().as_millis() as u64);
                        if options.hide_launcher {
                            selection.hooks.send(Prompt::WindowReady(job.clone()));
                        }
                    },
                    |error| {
                        console.push(
                            error.as_deref().unwrap_or("游戏尚未退出，仍在等待进程结束"),
                            error.is_some(),
                        );
                        selection
                            .hooks
                            .send(Prompt::StopDelayed(job.clone(), error));
                    },
                )
                .context("无法获取游戏退出状态。")?;
            // 用工作线程的单调时钟结算。即使主窗口暂时没有绘制，也不会把等待重绘的时间算进去。
            let ended = Instant::now();
            let elapsed = ended.saturating_duration_since(started);
            // 包装器可能早于 Java 结束；崩溃、主动停止和等待失败一律保留待核对标记。
            if direct && !stopped && status.success() {
                sync.mark(&root, false, notify_sync);
            }
            // 磁盘读取、脱敏和分析留在本次启动线程内，且不计入游戏时长。
            // 首次准备和自动创建保护快照的耗时分别归入对应阶段。
            let sample = requested.map(|start| {
                let millis = |a: Instant, b: Instant| b.saturating_duration_since(a).as_millis() as u64;
                library::activity::LaunchSample {
                    version: item.version.clone(), java: java_major,
                    stages: [
                        millis(start,authorized), millis(authorized,prepared_at), millis(prepared_at,java_ready),
                        millis(java_ready,checked), millis(checked,started),
                    ],
                    window, game: console.game_marks(), peak: console.peak(), crashed: !stopped && !status.success(),
                }
            });
            let findings = run.finish(&item, &child, &console, status, stopped);
            Ok(PlayResult::Exited(
                status,
                stopped,
                ended,
                elapsed,
                Box::new(commands),
                findings,
                sample,
                sync,
            ))
        }));
        self.runs.insert(id, play);
    }

    pub(super) fn download(&mut self, request: GameRequest) {
        if matches!(request, GameRequest::Install { .. }) {
            let result = self.queue_game(request);
            self.report(result);
        } else {
            self.start_game_download(request);
        }
    }

    pub(super) fn start_game_download(&mut self, request: GameRequest) {
        if self.transfer.is_some() {
            return;
        }
        // 确认时一次性锁定原版版本、加载器版本与任务名称。后续切页面或刷新清单不改变本次操作。
        let deferred = !self.lib.behavior().prepare_games;
        let (mc, title, target, uses_java) = match &request {
            GameRequest::Install { mc, name, loader } => {
                let uses_java = !deferred && loader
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
                    if selected.optifine.is_some() {
                        title.push_str(" + OptiFine");
                    }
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
        let entry = json!({"id":mc});
        let selection = Selection::new(self, &target);
        let backup = self.lib.backup_enabled(Trigger::Change);
        let task = self.download_task("准备游戏文件", move |job| {
            // 延迟准备只对新建生效。修改版本、修复仍须完成实际安装和校验。
            if deferred && let GameRequest::Install { mc, name, loader } = &request {
                let id = library::preferences::publish_deferred(&root, mc, name, loader.as_ref(), job)?;
                return Ok(Completed::Published { id, java: None });
            }
            // 安装与启动读取同一份官方清单；把实际选中的运行时传给安装器，避免下载期间换版。
            let version = game::install(&root, &entry, job)?;
            match request {
                GameRequest::Install { .. } | GameRequest::Change { .. } => {
                    let selected = uses_java.then(|| selection.installer(&version, job)).transpose()?;
                    let java = selected.as_ref().map(|choice| &choice.runtime);
                    // 先完成下载及运行时补选，再按请求类型在各自的事务中提交。
                    let id = match request {
                        GameRequest::Install { name, loader, .. } => library::publish_game(
                            &root,
                            &version,
                            &name,
                            loader.as_ref(),
                            java,
                            job,
                        )?,
                        GameRequest::Change { inst, loader, mc } => {
                            let copy_name = preflight::before_change(
                                &root,
                                &inst,
                                &mc,
                                backup,
                                &selection.hooks,
                                job,
                            )?;
                            crate::settings::components::publish_change(
                                &root,
                                &version,
                                &inst,
                                copy_name.as_deref(),
                                loader.as_ref(),
                                java,
                                job,
                            )?
                        }
                        GameRequest::Repair(_) => unreachable!("修复沿用原组件"),
                    };
                    // 仅当用户在安装期间手动补选 Java，才把该路径写入操作目标。
                    Ok(Completed::Published {
                        java: selection.published_preference(&root, &id, selected),
                        id,
                    })
                }
                GameRequest::Repair(inst) => {
                    // 显式修复沿用已登记的组件，在用户可取消的下载完成后统一提交。
                    let (id, selected) = selection.repair(&root, &inst, &version, false, job)?;
                    Ok(Completed::Published {
                        java: selection.preference(selected),
                        id,
                    })
                }
            }
        });
        let mut transfer = Transfer::new(title, task);
        transfer.notify_install = true;
        transfer.uses_java = uses_java;
        if !target.is_empty() {
            transfer.repair = mc;
            transfer.target = target;
        }
        self.transfer = Some(transfer);
    }

    /// 从模组组合新建实例。整张发布计划只在内存中交接，不能降格成只含 MC 与加载器的普通队列项。
    pub(super) fn create_with_mods(&mut self, request: Box<packs::migration::Request>) -> Result<()> {
        use packs::migration::wording;
        ensure!(!self.closing && !self.downloads_busy(), "{}",
            wording("请等待当前安装任务完成。", "Wait for the current installation."));
        let (mc, loader, title) = request.target();
        Instance::validate_name(title)?;
        let title = title.to_owned();
        let prepare = self.lib.behavior().prepare_games;
        let uses_java = prepare && game::installer_needs_java(mc, loader.kind.id());
        ensure!(!uses_java || !self.settings.removing(), "{}",
            wording("正在移除 Java，请稍后再试。", "Java is being removed. Try again later."));
        // 复用普通新建的全局 Java 候选、实时限速与手动补齐窗口，绝不借用当前选中的实例身份。
        let entry = json!({"id":mc});
        let selection = Selection::new(self, "");
        let root = self.lib.root.clone();
        let options = self.lib.options();
        let task = self.download_task(wording("按模组创建实例", "Creating modded instance"), move |job| {
            job.record_install();
            let version = prepare.then(|| game::install(&root, &entry, job)).transpose()?;
            let selected = match version.as_ref() {
                Some(game) if uses_java => Some(selection.installer(game, job)?),
                _ => None,
            };
            let java = selected.as_ref().map(|choice| &choice.runtime);
            let id = request.create(
                &root, &options, &|manual| selection.hooks.send(Prompt::Manual(manual)),
                version.as_ref().map(|game| (game, java)), job,
            )?;
            // 只有目标目录成功发布后，才允许把本次补选的 Java 绑定到它的新身份。
            Ok(Completed::Published {
                java: selection.published_preference(&root, &id, selected),
                id,
            })
        });
        let mut transfer = Transfer::new(title, task);
        transfer.notify_install = true;
        transfer.uses_java = uses_java;
        self.transfer = Some(transfer);
        Ok(())
    }

    /// 迁移只占用来源实例的读锁，目标始终在独立的暂存目录完成校验后一次发布。
    pub(super) fn migrate_mods(&mut self, item: Instance, plan: Box<packs::migration::Request>) -> Result<()> {
        ensure!(self.transfer.is_none() && self.preview.is_none() && !self.instance_busy(&item),
            "请先退出游戏并等待安装任务完成。");
        let root = self.lib.root.clone();
        let options = self.lib.options();
        let hooks = self.hooks.clone();
        let target = item.id.clone();
        let title = format!("迁移模组 · {}", item.label());
        let task = self.download_task("迁移模组", move |job| {
            job.record_install();
            let id = plan.publish(&root, &item, &options, &|manual| hooks.send(Prompt::Manual(manual)), job)?;
            Ok(Completed::Published { id, java: None })
        });
        let mut transfer = Transfer::new(title, task);
        transfer.target = target;
        transfer.notify_install = true;
        self.transfer = Some(transfer);
        Ok(())
    }

    /// 备份中心只创建新目录，原实例已删除时也能完成恢复。
    pub(super) fn restore_new(
        &mut self,
        entry: library::history::Entry,
        name: String,
    ) -> Result<()> {
        ensure!(self.transfer.is_none(), "请等待当前任务完成。");
        let root = self.lib.root.clone();
        let title = format!("{} · {name}", tr("恢复"));
        let task = Task::start(&self.ctx, tr("恢复"), move |job| {
            let id = library::history::restore_as_new(&root, &entry, &name, job)?;
            Ok(Completed::Published { id, java: None })
        });
        self.transfer = Some(Transfer::new(title, task));
        Ok(())
    }

    /// 休眠和唤醒共用文件任务槽，下载队列的目标解析、设置草稿与修复任务都不能插入其中。
    pub(super) fn can_hibernate(&self, item: &Instance) -> bool {
        !self.closing && self.transfer.is_none() && !self.downloads.active()
            && self.downloads.resolver().is_none() && self.doctor.is_none()
            && !self.settings.active() && self.can_move_instance(item)
            && self.lib.instance(&item.id) == Some(item)
    }

    pub(super) fn start_hibernation(&mut self, item: Instance, after: AfterWake) -> Result<()> {
        ensure!(self.can_hibernate(&item), "实例已变化或正在使用，请关闭实例设置并重试。");
        // 启动或编辑要求原实例仍在休眠，不能把过期的唤醒请求反向执行成休眠。
        ensure!(item.sleeping() || matches!(after, AfterWake::None), "实例不再处于休眠状态，请刷新。");
        // 关闭目标正在显示的模组列表，释放对旧文件的读取和导入草稿。
        if self.mods.as_ref().is_some_and(|work| work.id == item.id) {
            self.switch(Page::Library);
        }
        let root = self.lib.root.clone();
        let target = item.id.clone();
        let title = if item.sleeping() {
            if crate::locale::english() { "Waking instance" } else { "唤醒实例" }
        } else {
            tr("休眠实例")
        };
        let caption = format!("{title} · {}", item.label());
        let task = Task::start(&self.ctx, title, move |job| {
            library::hibernate::change(&root, &item, job)?;
            Ok(Completed::Hibernated(Box::new(item), after))
        });
        let mut transfer = Transfer::new(caption, task);
        transfer.history = true;
        transfer.hibernate = true;
        transfer.follow = false;
        transfer.target = target;
        self.transfer = Some(transfer);
        Ok(())
    }

    /// 快照和更新共用实例写锁，后台重新核对身份。提交开始后沿用下载任务的关窗等待策略。
    pub(super) fn start_history(&mut self, item: Instance, op: history::Operation) -> Result<()> {
        use crate::library::history as archive;
        use history::Operation;
        ensure!(
            self.transfer.is_none() && !item.sleeping()
                && self.can_move_instance(&item)
                && self.lib.instance(&item.id) == Some(&item),
            "实例正在使用或已变化，请关闭实例设置并重试。"
        );
        let root = self.lib.root.clone();
        let id = item.id.clone();
        let title = tr(match &op {
            Operation::Duplicate(_) => "复制实例",
            Operation::StableTest(_) => "创建隔离副本",
            Operation::Save(None) => "创建快照",
            Operation::Save(Some(_)) => "备份到…",
            Operation::Restore(_) => "恢复",
            Operation::Environment(_) if crate::locale::english() => "Roll back environment",
            Operation::Environment(_) => "回退游戏环境",
            Operation::Upgrade(_) => "更新整合包",
        });
        let upgrading = matches!(&op, Operation::Upgrade(_));
        let task = Task::start(&self.ctx, title, move |job| {
            let published = match op {
                Operation::Save(destination) => {
                    archive::save(&root, &item, destination.as_deref(), job)?;
                    return Ok(Completed::Exported);
                }
                Operation::Duplicate(name) => archive::duplicate(&root, &item, &name, job)?,
                Operation::StableTest(plan) => archive::duplicate_stable(&root, &item, &plan, job)?,
                Operation::Restore(entry) => {
                    archive::restore(&root, &item, &entry, job)?;
                    item.id
                }
                Operation::Environment(entry) => {
                    // 复用历史任务的实例互斥和取消通道，只有目录事务完整提交后才刷新选中的实例。
                    archive::restore_environment(&root, &item, &entry, job)?;
                    item.id
                }
                Operation::Upgrade(plan) => {
                    plan.apply(&root, &item, job)?;
                    item.id
                }
            };
            Ok(Completed::Published {
                id: published,
                java: None,
            })
        });
        let mut transfer = Transfer::new(format!("{title} · {id}"), task);
        transfer.history = true;
        transfer.notify_install = upgrading;
        transfer.target = id;
        self.transfer = Some(transfer);
        Ok(())
    }

    /// 导出复用主窗口的后台进度与取消通道。只读源实例，保存位置由用户明确选择。
    pub(super) fn start_export(&mut self, draft: export::Draft, destination: PathBuf) {
        let root = self.lib.root.clone();
        let id = draft.item.id.clone();
        let title = format!("导出 {}", draft.item.label());
        let task = Task::start(&self.ctx, "检查实例内容", move |job| {
            // 在后台移动选择快照，避免主线程为大型整合包复制每个文件名。
            let mut draft = draft;
            let selected = draft.take_selected()?;
            // 只把当前格式需要的内容写入清单。切换选项前填写的作者不能意外进入其他格式。
            let version = if draft.format == packs::ExportFormat::Mmc {
                ""
            } else {
                draft.version.trim()
            };
            let author = if draft.format == packs::ExportFormat::CurseForge {
                draft.author.trim()
            } else {
                ""
            };
            packs::export_pack(
                &root,
                &draft.item,
                &destination,
                draft.format,
                version,
                author,
                &selected,
                job,
            )?;
            Ok(Completed::Exported)
        });
        let mut transfer = Transfer::new(title, task);
        transfer.target = id;
        self.transfer = Some(transfer);
    }

    pub(super) fn local_pack(&mut self, path: PathBuf) {
        if self.closing || self.transfer.is_some() || self.preview.is_some() {
            return;
        }
        // 文件选择器和拖放共用这一入口。在线核对尚未生成 Transfer，也已经占用前台。
        if self.downloads.active() || self.downloads.resolver().is_some() || self.upgrade.is_some() {
            self.warn(if crate::locale::english() {
                "Wait for the current download to finish before importing."
            } else {
                "请等待当前下载完成后再导入。"
            });
            return;
        }
        let title = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let task = Task::start(&self.ctx, "读取整合包", move |job| {
            // 本地导入和在线来源共用底栏，打开清单与正式安装各有独立的记录。
            job.record_install();
            let preview = packs::local_pack(&path, job)?;
            Ok(Completed::Preview(Box::new(Confirmation::new(
                preview, None,
            ))))
        });
        self.transfer = Some(Transfer::new(title, task));
    }

    pub(super) fn prepare_pack(&mut self, project:packs::Project, release:packs::Release, target:Option<Instance>, loader:String) {
        let result = self.queue_online(project, release, target, loader);
        self.report(result);
    }

    pub(super) fn start_online(
        &mut self,
        project: packs::Project,
        release: packs::Release,
        target: Option<Instance>,
        loader: String,
    ) {
        if self.transfer.is_some() || self.preview.is_some() {
            return;
        }
        // 在交给后台前固定归属。预览完成时不能再按当时的前台任务猜测来源。
        let Some(owner) = self.downloads.online_owner().cloned() else {
            self.warn("下载请求已过期。");
            return;
        };
        let root = self.lib.root.clone();
        let options = self.lib.options();
        let hooks = self.hooks.clone();
        let title = project.name.clone();
        let target_id = target.as_ref().map(|v| v.id.clone()).unwrap_or_default();
        if let Some(error) = target
            .as_ref()
            .and_then(|item| self.install_blocker(item, project.kind))
        {
            self.warn(error);
            return;
        }
        // 在后台检查来源，避免安装弹窗每一帧读取所有实例的项目文件。
        // 从右键菜单明确发起的更新始终保留原目标。只有新安装时才按偏好推荐已有实例。
        let instances = if project.kind == Kind::Pack
            && (options.preferences.suggest_upgrade || target.is_some())
        {
            self.lib.instances.iter().filter(|item| !item.sleeping()).cloned().collect()
        } else {
            vec![]
        };
        let task = self.download_task("核对版本", move |job| {
            // 部分平台需要先下载整包才能预览，下载期间就允许展开查看。
            if project.kind == Kind::Pack {
                job.record_install();
            }
            // 整合包更新先按新实例核对，再把原实例交给差异确认。原安装清单不作为模组安装目录。
            let target_data = target.as_ref().filter(|_|project.kind!=Kind::Pack).map(Instance::target);
            let pack = packs::preview(
                &root,
                &project,
                &release,
                target_data.as_ref(),
                &loader,
                &options,
                &|manual| hooks.send(Prompt::Manual(manual)),
                job,
            )?;
            let mut dialog = Confirmation::new(pack, target);
            dialog.owner = Some(owner);
            if project.kind==Kind::Pack && let Some(item)=&dialog.target {
                ensure!(dialog.pack.matches_pack(&library::history::upgrade::identity(item)?),"整合包来源已变化。");
            }
            for item in instances {
                job.check()?;
                if library::history::upgrade::identity(&item)
                    .is_ok_and(|record| dialog.pack.matches_pack(&record))
                {
                    dialog.candidates.push(item);
                }
            }
            Ok(Completed::Preview(Box::new(dialog)))
        });
        let mut transfer = Transfer::new(title, task);
        transfer.target = target_id;
        self.transfer = Some(transfer);
    }

    pub(super) fn install_pack(&mut self, confirmation: Confirmation) -> Result<()> {
        // 在真正创建安装线程前复核名额和预览身份，不能让本地预览接管另一项在线请求。
        ensure!(
            self.transfer.is_none() && self.has_installation_slot(),
            "请等待当前任务完成。"
        );
        ensure!(
            self.downloads.accepts_preview(&confirmation),
            "下载请求已过期。"
        );
        let Confirmation {
            owner,
            mut pack,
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
        if let Some(reason) = target
            .as_ref()
            .and_then(|item| self.install_blocker(item, pack.kind))
        {
            anyhow::bail!(reason);
        }
        if pack.kind == Kind::Pack
            && let Some(item) = &target
        {
            ensure!(
                self.can_move_instance(item),
                "请先关闭实例设置并结束使用该实例的任务。"
            );
            // 更新沿用原名称，用户此前在新建表单中留下的无效草稿不能影响差异比较。
            pack.instance_name.clear();
            ensure!(
                item.path.join("pack-files.json").try_exists()?,
                "此实例没有原始文件清单，无法安全比较。请安装为新实例。"
            );
        }
        // 安装单个模组只刷新目标实例，不能在完成时把返回位置切换为实例库。
        let installing_mod = pack.kind == Kind::Mod;
        let needs_java = pack.needs_java();
        ensure!(
            !needs_java || !self.settings.removing(),
            "正在移除 Java，请稍后再试。"
        );
        // 仅已准备实例立即安装补丁加载器时才读取 Java 偏好。整合包首启时再取最新选择。
        let selection = needs_java.then(|| Selection::new(self, &target_id));
        let hooks = self.hooks.clone();
        let chosen = chosen.into_iter().collect::<Vec<_>>();
        let title = pack.install_title()?.to_owned();
        let root = self.lib.root.clone();
        let options = self.lib.options();
        let prepare_pack = self.lib.behavior().prepare_packs;
        let task = self.download_task("准备安装", move |job| {
            // 从处理整合包文件开始跟踪，切换到其他页面或收起面板不会中止记录。
            if pack.kind == Kind::Pack {
                job.record_install();
                // 仅在明确选中已有项目时转入差异确认。暂存区由比较结果持有，取消即释放。
                if let Some(item) = target.as_ref() {
                    // 将首次预览的条目标识原样传到差异页，不能仅凭目标实例认领后来的请求。
                    let owner = owner.context("整合包更新缺少在线下载请求。")?;
                    let record = library::history::upgrade::identity(item)?;
                    ensure!(pack.matches_pack(&record), "整合包来源已改变。");
                    let workspace = tempfile::Builder::new()
                        .prefix(".ko-upgrade-")
                        .tempdir_in(library::folders::parent(&root, &item.path)?)?;
                    packs::stage_upgrade(
                        &root,
                        &workspace.path().join("candidate"),
                        &pack,
                        &chosen,
                        &options,
                        &|manual| hooks.send(Prompt::Manual(manual)),
                        job,
                    )?;
                    let plan = library::history::upgrade::Plan::compare(
                        &root,
                        item.clone(),
                        workspace,
                        job,
                    )?;
                    return Ok(Completed::Compared(owner, Box::new(plan)));
                }
                // 更新已有实例不触发预下载。新整合包只提前准备原版文件，不发布虚假的运行记录。
                if prepare_pack {
                    game::install(&root, &json!({"id": &pack.mc}), job)?;
                }
            }
            // ZIP 安装要求目标与确认时为同一个实体目录。持有目录句柄直到本轮发布或回退结束。
            let media = matches!(pack.kind, Kind::Resource | Kind::Shader);
            let _guard = if media {
                Some(target.as_ref().context("请选择安装目标。")?.cover_guard()?)
            } else {
                None
            };
            // 新建整合包与首启前的内容管理不依赖运行记录。已准备实例只读取本机运行记录。
            let vanilla = match &target {
                Some(instance) => instance.content_metadata(&root)?,
                None => None,
            };
            let java = if let Some(selection) = &selection {
                let metadata = vanilla.as_ref().context("目标实例已变化，请重新选择。")?;
                Some(selection.installer(metadata, job)?)
            } else {
                None
            };
            let path = packs::install(
                &root,
                &pack,
                &chosen,
                vanilla.as_ref(),
                java.as_ref().map(|selected| &selected.runtime),
                &options,
                &|manual| hooks.send(Prompt::Manual(manual)),
                job,
            )?;
            if media {
                return Ok(Completed::Media(pack.kind));
            }
            // 到达这里时，整合包和 MMC 索引已一起发布，UI 只需重新读取实例目录。
            let id = crate::library::folders::key(&root, &path)?;
            Ok(Completed::Published {
                java: selection.and_then(|choice| choice.preference(java)),
                id,
            })
        });
        let mut transfer = Transfer::new(title, task);
        transfer.target = target_id;
        transfer.notify_install = true;
        // 连续添加模组时保留当前项目和检索条件，安装成功由底栏反馈。
        transfer.follow = !installing_mod
            && (!matches!(self.page, Page::Mods(_)) || transfer.target.is_empty());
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
            ModChange::Lock if item.locked => "解除模组版本锁",
            ModChange::Lock => "锁定模组版本",
            ModChange::Toggle if item.enabled => "禁用模组",
            ModChange::Toggle => "启用模组",
            ModChange::Recycle => "移到回收站",
            ModChange::Update(_, true) => "降级模组",
            ModChange::Update(_, false) => "更新模组",
        };
        let task = self.download_task(phase, move |job| {
            let dest = instance.target();
            match change {
                ModChange::Lock => packs::managed::toggle_lock(&root, &dest, &item, job)?,
                ModChange::Toggle => packs::managed::toggle(&root, &dest, &item, job)?,
                ModChange::Recycle => packs::managed::remove(&root, &dest, &item, job)?,
                ModChange::Update(selected, downgrade) => {
                    // 沿用下载页的清单、受限文件补齐与下载来源校验，确认的版本不能在后台变动。
                    let (project, release) = *selected;
                    let prompt = |manual| hooks.send(Prompt::Manual(manual));
                    let preview = packs::preview(
                        &root,
                        &project,
                        &release,
                        Some(&dest),
                        &dest.loader,
                        &options,
                        &prompt,
                        job,
                    )?;
                    packs::switch_version(
                        &root,
                        &item,
                        &preview,
                        instance.content_metadata(&root)?.as_ref(),
                        &options,
                        &prompt,
                        job,
                        downgrade,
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

    /// 回退与普通模组更新共用独占任务和完成后的重新扫描。
    pub(super) fn undo_mod(&mut self, item: Instance, entry: packs::managed::history::Entry) -> Result<()> {
        ensure!(self.transfer.is_none() && !self.instance_busy(&item) && self.lib.instance(&item.id)==Some(&item),"请退出游戏，刷新实例后重试。");
        let root=self.lib.root.clone();
        let id=item.id.clone();
        let task=Task::start(&self.ctx,"回退模组",move |job|{
            packs::managed::history::undo(&root,&item,&entry,job)?;
            Ok(Completed::ModChanged)
        });
        let mut transfer=Transfer::new(format!("回退模组 · {id}"),task);
        transfer.target=id;
        transfer.follow=false;
        self.transfer=Some(transfer);
        Ok(())
    }

    /// 方案的检查、所有改名与失败回退共用一次独占任务，结束后两个模组入口统一刷新。
    pub(super) fn apply_mod_profile(
        &mut self,
        item: Instance,
        plan: packs::managed::profiles::Preview,
    ) -> Result<()> {
        ensure!(
            self.transfer.is_none() && self.preview.is_none()
                && !self.instance_busy(&item) && self.lib.instance(&item.id) == Some(&item),
            "实例已变化或正在使用，请稍后重新预览。"
        );
        let root = self.lib.root.clone();
        let id = item.id.clone();
        let title = format!("切换模组方案 · {}", item.label());
        let task = Task::start(&self.ctx, "校验模组方案", move |job| {
            packs::managed::profiles::apply(&root, &item, plan, job)?;
            Ok(Completed::ModChanged)
        });
        let mut transfer = Transfer::new(title, task);
        transfer.target = id;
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
        let backup = self.lib.backup_enabled(Trigger::Update);
        let task = self.download_task("准备批量操作", move |job| {
            let dest = instance.target();
            // 更新使用完整快照并重新检查兼容版本，不要求先手动检查，避免使用过期的下载信息。
            if matches!(action, Batch::UpdateAll) {
                packs::refresh();
                let summary = packs::updates::update_all(
                    |rows, skipped, failed| update_review::choose(&hooks, job, &instance, rows, skipped, failed),
                    || {
                        if backup {
                            save_reason(&root, &instance, "批量更新模组前", job)?;
                        }
                        Ok(())
                    },
                    &root,
                    &dest,
                    &items,
                    instance.content_metadata(&root)?.as_ref(),
                    &options,
                    &|manual| hooks.send(Prompt::Manual(manual)),
                    job,
                )?;
                return Ok(Completed::BatchResult(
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
            Ok(Completed::BatchResult(message, failed))
        });
        let mut transfer = Transfer::new(title, task);
        transfer.target.clone_from(&target.id);
        transfer.follow = false;
        self.transfer = Some(transfer);
        Ok(())
    }

    /// 资源管理和在线安装共用任务队列。持有目录句柄，直到最后一项完成或用户取消。
    pub(super) fn change_media(
        &mut self,
        item: Instance,
        batch: crate::settings::MediaBatch,
    ) -> Result<()> {
        ensure!(
            self.transfer.is_none() && self.preview.is_none() && !self.instance_busy(&item),
            "请先退出游戏或等待当前任务完成。"
        );
        let kind = batch.kind();
        let count = batch.len();
        ensure!(count > 0, "没有可处理的文件。");
        let updating = batch.updating();
        let action = if updating { "更新" } else { "回收" };
        let label = if kind == Kind::Shader {
            "光影包"
        } else {
            "资源包"
        };
        let title = format!("{} · {action} {count} 个{label}", item.label());
        let id = item.id.clone();
        let root = self.lib.root.clone();
        let options = self.lib.options();
        let hooks = self.hooks.clone();
        let task = self.download_task("核对实例文件", move |job| {
            let _guard = item.cover_guard().context("实例已变化，请刷新后重试。")?;
            let game = item.game_dir();
            let _game = library::identify_directory(&game).context("无法访问游戏目录。")?;
            let _folder = library::identify_directory(&game.join(batch.folder()))
                .context("资源目录已变化，请重新扫描。")?;
            let target = item.target();
            if updating {
                packs::refresh();
            }
            let mut changed = 0;
            let mut failed = Vec::new();
            for index in 0..count {
                job.check()?;
                ensure!(
                    item.read_target(&root)
                        .context("无法核对实例，请刷新后重试。")?
                        == item,
                    "实例配置已变化，已停止处理剩余文件。"
                );
                let name = batch.name(index);
                let child = job.batch_item(index + 1, count, name);
                // 删除前重新检查所有启用配置。更新过程中按文件身份复查，不接管同名新文件。
                let result = batch.check(index, &item).and_then(|path| {
                    if updating {
                        packs::update_media(
                            &root,
                            &target,
                            kind,
                            batch.folder(),
                            &path,
                            &options,
                            &|manual| hooks.send(Prompt::Manual(manual)),
                            &child,
                        )
                    } else {
                        child.commit()?;
                        crate::io::recycle(&path)?;
                        Ok(true)
                    }
                });
                match result {
                    Ok(true) => changed += 1,
                    Ok(false) => (),
                    Err(error) => {
                        job.check()?;
                        eprintln!("{action}{label}失败，{name}，{error:#}");
                        // 系统诊断仅写入日志，弹窗使用当前步骤给出的中文操作建议。
                        let reason = if error.is::<std::io::Error>() && error.chain().count() == 1 {
                            "无法访问文件，请检查权限后重试。".to_owned()
                        } else {
                            error.to_string()
                        };
                        failed.push(format!("{name} · {reason}"));
                    }
                }
            }
            let message = if updating {
                format!(
                    "已更新 {changed} 个{label}，跳过 {} 个",
                    count - changed - failed.len()
                )
            } else {
                format!("已将 {changed} 个{label}移到回收站")
            };
            Ok(Completed::BatchResult(message, failed))
        });
        let mut transfer = Transfer::new(title, task);
        transfer.target = id;
        transfer.follow = false;
        transfer.batch_kind = Some(kind);
        self.transfer = Some(transfer);
        Ok(())
    }

    /// 一次提交整份选择。每个项目独立使用现有安装事务，下一项读取上一项写回的依赖和组件。
    pub(super) fn install_batch(&mut self, item:Instance, loader:String, picks:Vec<Arc<install_cart::Pick>>) -> Result<()> {
        self.queue_batch(item, loader, picks)
    }

    pub(super) fn start_batch(
        &mut self,
        mut item: Instance,
        loader: String,
        picks: Arc<[install_cart::BatchItem]>,
    ) -> Result<()> {
        ensure!(
            self.transfer.is_none() && self.preview.is_none(),
            "请等待当前任务完成。"
        );
        // 整批只写入一种内容，ZIP 不要求实例安装模组加载器。
        let kind = picks.first().context("未选择待安装项目。")?.ticket.kind;
        if let Some(reason) = self.install_blocker(&item, kind) {
            anyhow::bail!(reason);
        }
        let label = match kind {
            Kind::Mod => "模组",
            Kind::Resource => "资源包",
            Kind::Shader => "光影包",
            Kind::Pack => anyhow::bail!("请单独安装整合包。"),
        };
        ensure!(
            picks.iter().all(|entry| entry.ticket.kind == kind),
            "请按类别分别安装。"
        );
        let is_mod = kind == Kind::Mod;
        ensure!(
            self.lib.instance(&item.id) == Some(&item),
            "实例已变化，请重新选择。"
        );
        if is_mod {
            ensure!(
                !loader.is_empty() && (item.loader.is_empty() || item.loader == loader),
                "实例加载器已变化，请重新选择。"
            );
        } else {
            ensure!(
                loader.is_empty(),
                "资源包和光影包按游戏版本匹配，请重新选择。"
            );
        }
        // 只有已准备的纯原版实例首次增加补丁加载器时才会实际请求 Java。
        let uses_java =
            is_mod && item.loader.is_empty() && game::installer_needs_java(&item.version, &loader);
        ensure!(
            !uses_java || !self.settings.removing(),
            "正在移除 Java，请稍后重试。"
        );
        let selection = is_mod.then(|| Selection::new(self, &item.id));
        let root = self.lib.root.clone();
        let options = self.lib.options();
        let hooks = self.hooks.clone();
        let id = item.id.clone();
        // 在首次安装可能改变实例加载器之前固定检索范围，不从实际发布或当前页面反推。
        let cart_key = Arc::new(install_cart::CartKey::new(&self.lib, &item, &loader, kind));
        let title = format!("{} · 安装 {} 个{label}", item.label(), picks.len());
        let task = self.download_task("准备批量安装", move |job| {
            // 整批固定在原物理目录。相同名称的新目录和外部更换的加载器均不可接收剩余项目。
            let _guard = item.cover_guard().context("无法锁定实例，请刷新后重试。")?;
            let mut failed = Vec::new();
            let mut java = None;
            let total = picks.len();
            for (index, entry) in picks.iter().enumerate() {
                job.check()?;
                ensure!(
                    item.read_target(&root)
                        .context("无法核对实例，请刷新后重试。")?
                        == item,
                    "实例配置已变化，已停止安装剩余项目。"
                );
                let name = &entry.ticket.name;
                let child = job.batch_item(index + 1, total, name);
                let install = (|| -> Result<Arc<install_cart::Pick>> {
                    child.progress("核对兼容版本", 0, 0);
                    // 恢复票据也在单项事务内解析。指定发布下架或某个平台不可用时，其余来源照常安装。
                    let pick = entry.resolve(&item.version, &loader, &child)?;
                    let project = &pick.project;
                    // 本地首页只保留展示信息，批量勾选可能绕过详情页，安装前逐项核实项目及分发权限。
                    let confirmed;
                    let project = if project.needs_confirmation() {
                        confirmed = project.clone().confirm_source(&child)?;
                        &confirmed
                    } else {
                        project
                    };
                    // 手选发布始终优先，自动匹配仅限兼容的正式版。两个入口都要核对文件归属。
                    let release = match &pick.release {
                        Some(release) => release.clone(),
                        None => packs::latest_compatible_release(
                            project,
                            &item.version,
                            &loader,
                            &child,
                        )?,
                    };
                    release
                        .validate_file(project)
                        .context("无法验证文件，请在详情页更换版本。")?;
                    let prompt = |manual| hooks.send(Prompt::Manual(manual));
                    let pack = packs::preview(
                        &root,
                        project,
                        &release,
                        Some(&item.target()),
                        &loader,
                        &options,
                        &prompt,
                        &child,
                    )
                    .context("所选版本不适用于当前实例，请更换版本。")?;
                    let vanilla = item
                        .content_metadata(&root)
                        .context("无法读取实例配置，请刷新后重试。")?;
                    if pack.needs_java() && java.is_none() {
                        let metadata = vanilla.as_ref().context("请重新核对实例的游戏版本。")?;
                        java = Some(
                            selection
                                .as_ref()
                                .context("资源安装不支持修改 Java。")?
                                .installer(metadata, &child)?,
                        );
                    }
                    // 同一实例顺序发布，下载、冲突检查、依赖复用与单项安装一致。失败仅回退当前项目。
                    packs::install(
                        &root,
                        &pack,
                        &[],
                        vanilla.as_ref(),
                        java.as_ref().map(|selected| &selected.runtime),
                        &options,
                        &prompt,
                        &child,
                    )
                    .context(if is_mod {
                        "安装失败，请检查网络、必需依赖和已有模组版本。"
                    } else {
                        "安装失败，请检查网络、压缩包内容及同名文件。"
                    })?;
                    Ok(pick)
                })();
                let pick = match install {
                    Ok(pick) => pick,
                    Err(error) => {
                        // 取消属于整批操作，不能当作某个项目失效后继续发起下一次请求。
                        job.check()?;
                        if error.to_string() == "任务已取消。" {
                            return Err(error);
                        }
                        eprintln!("批量安装 {name} 失败，{error:#}");
                        failed.push(format!("{name} · {error}"));
                        continue;
                    }
                };
                // 文件已经发布，先登记这次成功，再核对加载器。后续刷新失败也不能重新安装本项。
                entry.installed.get_or_init(|| pick.clone());
                // 首次安装已把原版实例转换为有加载器的实例，重新读取准确的构建号再继续。
                if is_mod && item.loader.is_empty() {
                    let current = item
                        .read_target(&root)
                        .context("加载器已安装，请刷新后核对实例。")?;
                    ensure!(
                        item.same_directory(&current)
                            && current.version == item.version
                            && current.game_dir() == item.game_dir()
                            && current.loader == loader,
                        "实例组件已变化，已停止安装剩余项目。"
                    );
                    item = current;
                }
                // 首次成功发布加载器后再保存补选。之后的模组无需重复提交同一路径。
                let preference = selection.as_ref()
                    .and_then(|choice| choice.preference(java.take()));
                hooks.send(Prompt::Installed(cart_key.clone(), pick, preference));
            }
            Ok(Completed::BatchResult(
                format!("已安装 {} 个{label}", total - failed.len()),
                failed,
            ))
        });
        let mut transfer = Transfer::new(title, task);
        transfer.target = id;
        transfer.follow = false;
        transfer.uses_java = uses_java;
        transfer.batch_kind = Some(kind);
        transfer.notify_install = true;
        self.transfer = Some(transfer);
        Ok(())
    }

    // 倒序移除完成条目，避免同一帧完成多个任务时索引发生偏移。
    fn poll_parallel(&mut self) {
        for index in (0..self.downloads.parallel_count()).rev() {
            let task = self.downloads.parallel_task(index);
            let cancelled = task.job().cancelled();
            let received = task.job().traffic().0;
            let Some(result) = Task::take(&mut task.task) else { continue };
            let outcome = Self::download_outcome(&result, cancelled);
            let transfer = self.end_parallel(index, outcome, received);
            // 各任务独立处理结果，失败不能结束前台预览或其他实例的下载。
            let handled = self.finish_transfer(transfer, result, cancelled);
            self.report(handled);
        }
    }

    fn download_outcome(result: &Result<Completed>, cancelled: bool) -> downloads::Outcome {
        use downloads::Outcome;
        match result {
            Ok(Completed::BatchResult(_, failed)) if !failed.is_empty() => Outcome::Failed,
            Ok(_) => Outcome::Success,
            Err(_) if cancelled => Outcome::Cancelled,
            Err(_) => Outcome::Failed,
        }
    }

    fn poll_transfer(&mut self) -> Result<()> {
        let Some(transfer) = &mut self.transfer else {
            return Ok(());
        };
        // 暂停可能正好落在工作线程最后一次检查与发送预览之间。保留结果和原接收端，
        // 直到用户真正取得继续名额；取消或关闭仍须及时回收，不能卡住退出。
        if !self.closing && transfer.job().paused() && transfer.job().can_cancel()
            && self.downloads.online_owner().is_some()
        {
            return Ok(());
        }
        // 取走结果会释放任务，先保留取消状态。
        let cancelled = transfer.job().cancelled();
        let received = transfer.job().traffic().0;
        let Some(result) = Task::take(&mut transfer.task) else {
            return Ok(());
        };
        let transfer = self.transfer.take().expect("有完成结果的安装任务");
        // 解析和弹窗占用前台时，其他文件操作的结果不属于这份下载记录。
        let queued = match &result {
            Ok(Completed::Preview(dialog)) => self.downloads.owns_preview(dialog),
            Ok(Completed::Compared(owner, _)) => self.downloads.owns_online(owner),
            _ => {
                self.downloads.active()
                    && self.downloads.resolver().is_none()
                    && self.preview.is_none()
                    && self.upgrade.is_none()
            }
        };
        let awaiting = matches!(&result, Ok(Completed::Preview(_) | Completed::Compared(..)));
        // end_download 会取走前台身份，必须在结算前确认展开的明细是否属于本项。
        self.downloads.close_foreground_details(&self.ctx);
        if queued {
            self.count_bytes(received);
            // 暂存和差异比较都没有发布实例。跨阶段保留原请求与累计字节，直到真正应用。
            if !awaiting {
                self.end_download(Self::download_outcome(&result, cancelled));
            } else if self.closing {
                // 退出时不再打开确认框，重启后从原平台重新核对，不复用临时差异目录。
                self.end_download(downloads::Outcome::Cancelled);
            }
        }
        let finished = self.finish_transfer(transfer, result, cancelled);
        // 目标在后台核对期间变化，确认框无法打开。仅结算刚交接失败的这一个阶段。
        if queued && awaiting && !self.closing && finished.is_err() {
            self.end_download(downloads::Outcome::Failed);
        }
        finished
    }

    fn finish_transfer(&mut self, transfer: Transfer, result: Result<Completed>, cancelled: bool) -> Result<()> {
        // 发布后的清理也可能遇到文件占用。无论任务成功与否都以磁盘为准，废弃旧索引。
        if transfer.hibernate {
            self.lib.scan()?;
            self.instances_changed();
        }
        if transfer.notify_install && !cancelled && !self.closing {
            match &result {
                // 仅生成差异预览时尚未安装，等待确认后的应用任务完成。
                Ok(Completed::Compared(..) | Completed::Preview(_)) => (),
                Ok(Completed::BatchResult(_, failed)) if !failed.is_empty() => {
                    Notice::Failed.send(&self.lib);
                }
                Ok(_) => Notice::Installed.send(&self.lib),
                Err(_) => Notice::Failed.send(&self.lib),
            }
        }
        // 即使用户中途取消，第一项也可能已完成加载器登记，必须同步组件和本地模组列表。
        let media = matches!(transfer.batch_kind, Some(Kind::Resource | Kind::Shader));
        if let Some(kind @ (Kind::Resource | Kind::Shader)) = transfer.batch_kind {
            // 即使后续取消也要让已安装列表读取本轮成功发布的 ZIP。
            self.settings.refresh_media(&transfer.target, kind);
        } else if transfer.batch_kind == Some(Kind::Mod) {
            self.lib
                .scan()
                .context("无法刷新实例，请重新打开实例库。")?;
            self.settings.refresh_version(&self.lib, &transfer.target);
            self.instances_changed();
        }
        // 预览及单独的 ZIP 安装不会改动模组。避免每次打开文件详情都重复扫描整个 mods 目录。
        if !transfer.hibernate && !media
            && !matches!(
                &result,
                Ok(Completed::Preview(_)
                    | Completed::Compared(..)
                    | Completed::Media(_)
                    | Completed::Exported)
            )
        {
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
            Completed::Hibernated(previous, after) => {
                let current = self.lib.instance(&previous.id)
                    .filter(|item| item.same_directory(&previous) && item.sleeping() != previous.sleeping())
                    .context("实例已变化，请刷新后重试。")?;
                // 关窗时只完成文件收尾。编辑沿用已核对的目标标识，不读取当前选中行或启动账号。
                if !self.closing {
                    match after {
                        AfterWake::None => (),
                        AfterWake::Launch(mut setup) => {
                            setup.account = self.wake_account(current, &setup.account)?;
                            self.start_awake(current.clone(), *setup, None)?;
                        }
                        AfterWake::Settings => self.open_settings(&previous.id, None),
                    }
                }
            }
            Completed::Compared(owner, plan) => {
                if !self.closing {
                    // 只有仍属于原在线请求、且物理实例没有变化的计划才能进入差异确认。
                    self.receive_upgrade(owner, plan)?;
                }
            }
            Completed::ModChanged => {}
            Completed::Exported => {
                // 导出不会切换当前实例或重载模组列表。
                self.alert(
                    Alert::Success,
                    format!("{}   ·   {}", transfer.title, tr("已完成")),
                    Duration::from_secs(3),
                );
            }
            Completed::Media(kind) => {
                // 确认后允许用户继续浏览，不抢回主窗口选择。只标记实际接收文件的实例需要刷新。
                self.settings.refresh_media(&transfer.target, kind);
                self.alert(
                    Alert::Success,
                    format!("{}   ·   {}", transfer.title, tr("已安装")),
                    Duration::from_secs(3),
                );
            }
            Completed::BatchResult(summary, failed) => {
                // 成功时仅短暂显示汇总，出现失败时保留可滚动的逐文件错误供核对。
                if failed.is_empty() {
                    self.alert(Alert::Success, summary, Duration::from_secs(4));
                } else {
                    self.warn(format!(
                        "{summary}，{} 个失败。\n\n{}",
                        failed.len(),
                        failed.join("\n")
                    ));
                }
            }
            Completed::Preview(mut dialog) => {
                if !self.closing {
                    // 恢复选择会触发联网，先排除已过期的预览，退出时也不能新建核对任务。
                    ensure!(
                        self.preview.is_none() && self.downloads.accepts_preview(&dialog),
                        "下载请求已过期。"
                    );
                    // 预览查询期间实例可能已被外部移走，不能让迟到的结果再次打开旧目标。
                    ensure!(
                        dialog
                            .target
                            .as_ref()
                            .is_none_or(|item| self.lib.instance(&item.id) == Some(item)),
                        "目标实例已变化，请重新选择。"
                    );
                    self.restore_preview(&mut dialog);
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
                if let Some((scope, path)) = java {
                    // 目录提交已完成，附加偏好写入失败不能让用户误以为安装失败而再次创建相同实例。
                    let saved = scope
                        .save(&mut self.lib, &path)
                        .context("实例已安装，但未能保存所选的 Java。");
                    self.report(saved);
                }
                if transfer.follow
                    && self.login.is_none()
                    && self.authorizing.is_none()
                    && !self.closing
                {
                    self.switch(Page::Library);
                    self.reveal_instance(&id);
                    self.sidebar.reveal = true;
                    self.select_instance(&id);
                } else {
                    // 用户已经在别的页面或切换了实例，保留当前搜索条件和选中项。
                    if self.lib.instance(&self.current).is_none() {
                        self.select_instance(&id);
                    }
                    self.alert(
                        Alert::Success,
                        format!("{}   ·   {}", transfer.title, tr("已完成")),
                        Duration::from_secs(3),
                    );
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
                Prompt::Installed(key, pick, preference) => {
                    if let Some((scope, path)) = preference {
                        let saved = scope.save(&mut self.lib, &path);
                        self.report(saved);
                    }
                    self.downloaded_pick(&key.id, &pick);
                    // 先核对提交时的兼容范围与物理目录，再按引用移除原勾选；重新勾选的同项仍保留。
                    if let Some(cart) = self.carts.get_mut(key.as_ref())
                        && cart.revalidate(&key, &self.lib)
                    {
                        cart.installed(&pick);
                    }
                }
                Prompt::Review(review) => {
                    // 仅当前批量更新拥有应答通道，取消后关闭弹窗会释放后台等待。
                    self.review = Some(review);
                }
                Prompt::Check(question) => {
                    progress::close(&self.ctx);
                    self.restore_launcher();
                    self.checks.push_back(question);
                }
                Prompt::Manual(manual) => {
                    // 等待用户操作时先让出弹层，避免遮住补齐文件或选择 Java 的入口。
                    progress::close(&self.ctx);
                    self.manual.push_back(manual);
                }
                Prompt::Java {
                    id,
                    requirement,
                    reply,
                    job,
                } => {
                    progress::close(&self.ctx);
                    self.settings
                        .request(&self.ctx, &self.lib, &id, requirement, reply, job);
                }
                Prompt::Prepared(id) => {
                    // 首页可能在后台。首次写入 version.json 不一定触发 MMC 索引刷新。
                    self.sidebar.java_preview.invalidate(&id);
                    // 刚写入的客户端可能是图库中首个包含原版手持物的版本。
                    self.sidebar.expedition.client_prepared();
                    self.lobby.invalidate_joinable();
                    self.settings.refresh_runtime(&self.lib, &id);
                }
                Prompt::RoomUnsupported(uuid, version) => {
                    self.lobby.unsupported_version(uuid, version);
                }
                Prompt::SyncNotice(message) => {
                    self.alert(Alert::Warning, message, Duration::from_secs(10));
                }
                Prompt::Runtime(job, runtime) => {
                    // 已取消或被替换的任务不能把探测结果写入新一轮启动。
                    if let Some(play) = self.runs.values_mut().find(|play| {
                        play.task.as_ref().is_some_and(|task| task.job.same_task(&job))
                    }) {
                        play.runtime = Some(runtime);
                    }
                }
                Prompt::Playing(job, started, stop, preference) => {
                    if let Some(play) = self
                        .runs
                        .values_mut()
                        .find(|p| p.task.as_ref().is_some_and(|t| t.job.same_task(&job)))
                    {
                        play.started = Some(started);
                        play.stop = Some(stop);
                        // 只更新当前启动任务所属的实例，准备期间用户已另行指定的路径优先。
                        let saved_java = preference
                            .map(|path| play.selection.scope.save(&mut self.lib, &path));
                        // 只有真实进程成功创建且允许记录时长才更新最近游玩时间。
                        if play.playtime.recording(self.lib.activity().paused) {
                            let saved = self.lib.place(&play.item, |placement| {
                                placement.played = Some(jiff::Timestamp::now().as_millisecond());
                            });
                            self.report(saved);
                        }
                        if let Some(result) = saved_java {
                            self.report(result);
                        }
                        if self.transfer.is_none() && job.tracks_install() {
                            progress::close(&self.ctx);
                        }
                    }
                }
                Prompt::StopDelayed(job, error) => {
                    // 只更新产生本次事件的运行任务。旧实例的迟到事件不能改变同名新进程的操作。
                    if let Some(play) = self
                        .runs
                        .values_mut()
                        .find(|p| p.task.as_ref().is_some_and(|t| t.job.same_task(&job)))
                    {
                        play.stop_state = StopState::Delayed;
                        if let Some(error) = error {
                            let name = play.item.label().to_owned();
                            self.warn(format!("{name}\n{error}"));
                        }
                    }
                }
                Prompt::WindowReady(job) => {
                    // 只有本轮游戏真正显示窗口才隐藏。另一实例若正在等待用户补选，保留可交互窗口。
                    if self
                        .runs
                        .values()
                        .any(|play| play.task.as_ref().is_some_and(|t| t.job.same_task(&job)))
                        && self.runs.values().all(|play| {
                            (play.started.is_some() && play.stop_state == StopState::Ready)
                                || play.finishing()
                        })
                        && !self.closing
                        && self.transfer.is_none()
                        && !self.awaiting_interaction()
                    {
                        self.hidden_for_games = true;
                        self.ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                    }
                }
            }
        }
        self.manual.retain(|request| !request.closed());
        // 先检查最终结果，再取快照。若网络已失败，本地结果此时一定已完成发送，仍能离线浏览。
        let versions = Task::take(&mut self.catalog.request);
        if let Some(snapshot) = &self.catalog.snapshot
            && let Ok(items) = snapshot.try_recv()
        {
            self.catalog.snapshot = None;
            // 两份清单在同一帧到达时只发布网络成功结果，避免重复构建列表或回退到旧版本。
            if !matches!(versions, Some(Ok(_))) && self.catalog.items.is_empty() {
                self.catalog.items = items;
                self.catalog.cached = None;
            }
        }
        if let Some(result) = versions {
            self.catalog.snapshot = None;
            match result {
                Ok(items) if items != self.catalog.items => {
                    // 数据变化时只更新列表，保持用户的滚动位置、关键词和已选版本。
                    self.catalog.items = items;
                    self.catalog.cached = None;
                }
                Ok(_) => (),
                Err(error) => {
                    eprintln!("更新游戏版本目录失败，{error:#}");
                    if self.catalog.items.is_empty() {
                        self.catalog.error = "无法获取版本，请检查网络后刷新。".into();
                    }
                }
            }
        }
        self.poll_parallel();
        let update = self.poll_transfer();
        self.report(update);
        // 先收集已结束的任务再更新界面，任何一个进程退出都不改变其他实例的选择与运行状态。
        let mut finished = Vec::new();
        // 同一帧使用同一单调时刻，多个游戏同时暂停或恢复时各自只扣除自己的运行区间。
        let paused = self.lib.activity().paused;
        let now = Instant::now();
        for (id, play) in &mut self.runs {
            if play.started.is_some() {
                play.playtime.observe_pause(paused, now);
            }
            if let Some(result) = Task::take(&mut play.task) {
                finished.push((id.clone(), result));
            }
        }
        for (id, result) in finished {
            self.finish_play(&id, result);
        }
        // 进程、退出后命令及所有备份全部结束时只消费一次，不因之后关闭其他工具而误退出。
        if self.runs.is_empty() && std::mem::take(&mut self.auto_exit).requested() {
            self.quit_after_games();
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
        if self.transfer.is_none() && self.preparing_game().is_none() {
            progress::close(&self.ctx);
        }
        let options = &play.options;
        let name = play.item.label();
        // 同步失败不等于游戏启动失败，取消传输也不能跳过本局已约定的退出后命令。
        let result = match result {
            Err(error) if play.syncing() => Ok(PlayResult::Synced(vec![format!("{error:#}")])),
            other => other,
        };
        match result {
            Ok(PlayResult::Exited(status, stopped, ended, elapsed, commands, findings, sample, sync)) => {
                // 强制结束或 JVM 响应退出信号时可能返回非零。仅在实际发出请求后按主动停止处理。
                let crashed = !stopped && !status.success();
                if crashed {
                    Notice::Crashed.send(&self.lib);
                }
                // 只有启动过游戏进程的轮次可以提交复现结果，登录或准备阶段失败应允许重试。
                self.doctor_finished(&play.item);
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
                // 使用本局快照，不重新解析刚编辑的实例或全局游戏选项；工具页暂停仍能阻止落盘。
                if let Some(seconds) = play.playtime.seconds(elapsed, self.lib.activity().paused) {
                    let saved = self.lib.record_session(&play.item, seconds, crashed, sample);
                    self.report(saved);
                }
                let message = if stopped {
                    "游戏已停止".to_owned()
                } else if crashed {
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
                if let Some(findings) = findings {
                    // 主动停止和正常退出不会进入诊断。退出后命令启动前，日志仍只属于这次运行。
                    self.restore_launcher();
                    self.diagnose_game(&play.item, status, options, findings);
                }
                if crashed && options.crash_console {
                    self.open_console(id);
                } else if options.hide_console && self.log_view.as_ref().is_some_and(|v| v.id == id)
                {
                    self.log_view = None;
                }
                // 主动停止不是正常结束。崩溃时保留窗口，即使另一实例的收尾任务稍后才完成。
                self.auto_exit.failed |= crashed;
                self.auto_exit.observe(ended, !stopped && !crashed && options.quit_launcher);
                // 本机备份沿用原来的正常退出策略，并由存档锁复核占用。包装器不产生远端上传许可。
                let worlds = !stopped && !crashed;
                let backup = worlds && self.lib.backup_enabled(Trigger::Exit);
                let run_command = !options.post_exit.trim().is_empty();
                // 单世界保护与整实例快照互相独立，读取策略和复制内容都在持锁的后台任务执行。
                if run_command || worlds {
                    let item = play.item.clone();
                    let root = self.lib.root.clone();
                    play.started = None;
                    play.stop = None;
                    play.stop_state = StopState::Ready;
                    if worlds {
                        // 保护阶段不向日志、底栏或关闭事件提供取消权限。退出脚本另建任务，
                        // 避免取消脚本时把已完成的备份结果也改写为“任务已取消”。
                        play.finish = Finish::Protecting;
                        play.task = Some(Task::start(&self.ctx, "游戏退出后备份", move |job| {
                            let mut failures = Vec::new();
                            if backup && let Err(error) = save_reason(&root, &item, "游戏退出后", job) {
                                failures.push(format!("实例备份失败：{error:#}"));
                            }
                            let warnings = match crate::settings::saves::auto_backup(&root, &item, job) {
                                Ok(warnings) => warnings,
                                Err(error) => {
                                    failures.push(format!("世界备份失败：{error:#}"));
                                    Vec::new()
                                }
                            };
                            Ok(PlayResult::Protected {
                                commands: run_command.then_some(commands),
                                sync,
                                failures,
                                warnings,
                            })
                        }));
                    } else {
                        play.start_exit_command(&self.ctx, commands);
                    }
                    self.runs.insert(id.to_owned(), play);
                    return;
                }
            }
            Ok(PlayResult::Protected { commands, sync, failures, warnings }) => {
                // 已发布的世界备份无需重试。保留详细日志，普通轮换警告不弹窗、不阻断退出。
                if !warnings.is_empty() {
                    if let Some(console) = self.consoles.get(id) {
                        for warning in warnings {
                            console.push(&warning, true);
                        }
                    }
                    let duration = Duration::from_secs(6);
                    let message = if crate::locale::english() {
                        "World backed up. Old backups could not be rotated. See the game log."
                    } else {
                        "世界已备份，部分旧备份未清理，详情见游戏日志。"
                    };
                    // 备份已经成功，但轮换失败仍需使用警告图标，不能作为全成功回执展示。
                    self.alert(Alert::Warning, message, duration);
                }
                // 手动关窗等待期间也不能吞掉真实保护错误。撤销本次退出并显示具体失败项。
                if !failures.is_empty() {
                    self.auto_exit.failed = true;
                    self.closing = false;
                    self.restore_launcher();
                    let details = failures.join("\n");
                    if let Some(console) = self.consoles.get(id) {
                        console.push(&details, true);
                    }
                    self.warn(format!("{name}\n{details}"));
                }
                // 本地快照不完整时不继续发布远端进度。正常退出后的同步沿用相同实例占用权。
                if failures.is_empty() && !sync.is_empty() && !self.closing {
                    let root = self.lib.root.clone();
                    let item = play.item.clone();
                    play.finish = Finish::Syncing;
                    play.after_sync = commands;
                    play.task = Some(self.download_task("同步存档", move |job| {
                        Ok(PlayResult::Synced(automatic::after(&root, &item, sync, job)))
                    }));
                    self.runs.insert(id.to_owned(), play);
                } else if let Some(commands) = commands {
                    play.start_exit_command(&self.ctx, commands);
                    self.runs.insert(id.to_owned(), play);
                }
            }
            Ok(PlayResult::Synced(messages)) => {
                if !messages.is_empty() {
                    self.auto_exit.failed = true;
                    for message in messages {
                        if let Some(console) = self.consoles.get(id) {
                            console.push(&message, true);
                        }
                        self.alert(Alert::Warning, message, Duration::from_secs(10));
                    }
                }
                if let Some(commands) = play.after_sync.take() {
                    play.start_exit_command(&self.ctx, commands);
                    self.runs.insert(id.to_owned(), play);
                }
            }
            Ok(PlayResult::Cleaned) => {}
            Err(error) => {
                // 启动或脚本失败时不误计时长，不触发正常退出策略。
                self.auto_exit.failed = true;
                let text = format!("{error:#}");
                if let Some(console) = self.consoles.get(id) {
                    console.push(&text, true);
                }
                if text != "任务已取消。" {
                    if play.finishing() {
                        self.closing = false;
                    }
                    self.restore_launcher();
                    self.warn(format!("{name}\n{text}"));
                }
                return;
            }
        }
    }

    /// 即使最后一个进程选择了自动退出，也不能打断安装、登录或尚未确认的操作。
    fn quit_after_games(&self) {
        // 自动退出只消费一次：用户正在处理其他任务时宁可留在启动器，不在稍后突然关窗。
        if self.can_update_launcher() && !self.awaiting_interaction() {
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

    pub(super) fn close_request(&mut self, ctx: &Context, updating: bool) {
        if ctx.input(|i| i.viewport().close_requested()) {
            let approved = std::mem::replace(&mut self.draft_exit, dialogs::DraftExit::Idle)
                == dialogs::DraftExit::Approved;
            // 下载期间可能启动游戏或打开编辑器。安装请求不能走普通关窗的取消任务分支。
            if updating && !self.can_exit_for_update() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.warn(if crate::locale::english() {
                    "The launcher is busy. Finish current tasks and choose Install update again."
                } else {
                    "启动器正在使用中，请完成当前操作后再次点击「安装更新」。"
                });
                return;
            }
            // 游戏和服务端仍需持有控制台管道。此时只收起窗口，不要求放弃仍可继续的编辑。
            let playing = self.runs.values().any(Play::holds_process);
            if self.studio.running() || playing {
                self.minimized_for_games |= playing;
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                return;
            }
            // 在取消任何任务前确认是否确实要退出，继续编辑不能顺带撤回正在准备的其他实例。
            if !self.closing && !approved && self.pending_blocks() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.restore_launcher();
                self.draft_exit = dialogs::DraftExit::Asking;
                return;
            }
            // 只有尚未提交的启动准备和可撤销的退出命令响应取消，保护任务不会被中断。
            for play in self.runs.values() {
                play.cancel();
            }
            // 取消与启动提交竞争同一原子状态，必须复查以免关闭已成功启动的进程管道。
            if self.runs.values().any(Play::holds_process) {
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
            if self.downloads.parallel() || self.downloads.resolver().is_some() || self.studio.cancel_work()
                || self.lobby.publish_job().is_some() || self.diagnostics_busy()
                || !self.stop_doctor()
                || !self.runs.is_empty()
                || self.transfer.is_some()
                || self.settings.active()
                || self.history_change.is_some()
                || self.updater.downloading()
                || self.covers.busy()
                || self.wardrobe.writing()
                || self.favorites.writing()
            {
                // 等待已经进入不可中断阶段的后台发布。启动器退出前完成凭据回写和暂存区释放。
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.closing = true;
                self.settings.cancel();
                if let Some(t) = &self.transfer {
                    t.job().cancel();
                }
            } else if updating {
                // 所有写入均已完成，只有此时才把本次包交给主程序。普通退出始终不触发安装。
                self.updater.arm();
                self.closing = true;
                return;
            }
            self.login = None;
        }
        if self.closing
            && !self.downloads.parallel()
            && self.downloads.resolver().is_none()
            && self.lobby.publish_job().is_none() && !self.diagnostics_busy()
            && !self.studio.cancel_work()
            && self.stop_doctor()
            && self.runs.is_empty()
            && self.transfer.is_none()
            && !self.settings.active()
            && self.history_change.is_none()
            && !self.updater.downloading()
            && !self.covers.busy()
            && !self.wardrobe.writing()
            && !self.favorites.writing()
        {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}

#[test]
fn wake_account_and_last_process_do_not_follow_late_results() -> Result<()> {
    // 只检查选择规则，不登录、不启动 Java，也不接触玩家的真实配置。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let dir = root.join("instances/demo");
    std::fs::create_dir_all(dir.join(".minecraft"))?;
    library::stage_mmc(&dir, "demo", &library::component_index("1.20.1", "", "")?)?;
    let mut lib = Library::open(root.to_owned())?;
    let original = Account::local("PlayerOne")?;
    lib.accounts = vec![Account::local("PlayerTwo")?, original.clone()];
    let mut app = Launcher::new(Context::default(), lib, None);
    let item = app.lib.instance("demo").unwrap().clone();
    // 只记录路径，不探测或执行运行时。唤醒过程中变更 Java 和时长开关不改变已提交的启动请求。
    let first = root.join("chosen-java");
    app.lib.set_java("", Some(&first))?;
    let setup = LaunchSetup::capture(&mut app, &item, None)?;
    // 试跑可以替换一局参数；临时 Java 失效即报错，不会弹出补选或转而运行默认 Java。
    let runtime = java::Runtime {
        path: root.join("missing-java"), major: 21, version: "21".into(),
        vendor: String::new(), arch: String::new(), portable: false,
    };
    let memory = java::Memory { mib: 5120 };
    let once = trial::Override { runtime: Some(runtime), memory };
    let args = java::Jvm { memory: Some(memory), arguments: Some("-Dtrial=true".into()) }.build()?;
    let temporary = LaunchSetup::capture(&mut app, &item, Some((once, args.clone())))?;
    assert_eq!(temporary.jvm, args);
    let job = Job::new(&app.ctx, "检查临时启动");
    assert!(temporary.selection.resolve(java::Requirement::Game(17), &job).is_err());
    let ordinary = LaunchSetup::capture(&mut app, &item, None)?;
    assert!(ordinary.selection.trial.is_none());
    assert_eq!(ordinary.jvm, setup.jvm);
    assert_eq!(ordinary.selection.preferred, setup.selection.preferred);
    app.lib.set_java("", Some(&root.join("next-java")))?;
    let mut changed = app.lib.global().clone();
    changed.record_time = !changed.record_time;
    app.lib.set_global(&changed)?;
    assert_eq!(setup.selection.preferred, vec![first]);
    assert_ne!(setup.options.record_time, changed.record_time);
    assert!(app.wake_account(&item, &original)? == original);
    app.lib.accounts.pop();
    assert!(app.wake_account(&item, &original).is_err());

    // 备份较慢的实例后交结果，不能覆盖实际最后退出的游戏；任何收尾失败都阻止自动退出。
    let earlier = Instant::now();
    let later = earlier + Duration::from_secs(2);
    for requested in [false, true] {
        let mut policy = AutoExit::default();
        policy.observe(later, requested);
        policy.observe(earlier, !requested);
        assert_eq!(policy.requested(), requested);
        policy.failed = true;
        assert!(!policy.requested());
    }
    Ok(())
}

#[test]
fn playtime_snapshot_respects_activity_pause() {
    // 模拟点击启动后关掉记录开关；本局和下一局各自只读一次游戏偏好。
    let mut options = Global::default();
    let mut current = Playtime::new(options.record_time, false);
    options.record_time = false;
    let next = Playtime::new(options.record_time, false);
    let elapsed = Duration::from_secs(90);
    assert_eq!(current.seconds(elapsed, false), Some(90));
    assert_eq!(next.seconds(elapsed, false), None);

    // 用固定单调时间模拟连续暂停多帧。暂停时不结算，恢复后不补记中间的 30 秒。
    let start = Instant::now();
    current.observe_pause(true, start);
    current.observe_pause(true, start + Duration::from_secs(10));
    assert_eq!(current.seconds(elapsed, true), None);
    current.observe_pause(false, start + Duration::from_secs(30));
    assert_eq!(current.seconds(elapsed, false), Some(60));
    assert_eq!(Playtime::new(true, true).seconds(elapsed, false), None);
}

/// 用指定的本地实例、Java 做只读回归，不登录、不运行游戏，也不保存启动或配置数据。
#[test]
#[ignore = "需要 KO_TEST_INSTANCE 指向 1.20.1 实例，KO_TEST_JAVA 指向本机 Java 21"]
fn java_selection_local_1201() -> Result<()> {
    let path = std::env::var_os("KO_TEST_INSTANCE").context("请提供测试实例目录。")?;
    let instance = Instance::load(PathBuf::from(path))?;
    let metadata = instance.metadata()?;
    let recommended = game::required_java(&metadata)?;
    assert_eq!(instance.version, "1.20.1");
    assert_eq!(recommended, 17);

    // 关闭接收端，意外补选或询问跨版本确认都会立即失败，测试不能依赖玩家点击。
    let context = Context::default();
    let job = Job::new(&context, "检查本机 Java 选择");
    let (send, events) = mpsc::channel();
    drop(events);
    let preferred = PathBuf::from(std::env::var_os("KO_TEST_JAVA").context("请提供 Java 21。")?);
    let selection = Selection {
        scope: library::JavaScope::default(),
        preferred: vec![preferred.clone()],
        hooks: Hooks { send, ctx: context },
        trial: None,
    };
    // 从首次准备入口走完整的客户端选择流程；该入口曾在找到 Java 21 后再次弹出确认。
    let selected = selection.installer(&metadata, &job)?;
    let runtime = &selected.runtime;
    assert!(!selected.explicit && !runtime.portable && java::references(&preferred, &runtime.path));
    assert_eq!(runtime.major, 21);
    assert!(!job.cancelled());
    Ok(())
}

#[test]
fn add_content_during_launch_and_play() -> Result<()> {
    fn wait(app: &mut Launcher) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(8);
        while app.transfer.is_some() {
            ensure!(Instant::now() < deadline, "安装超时");
            app.poll_tasks();
            std::thread::sleep(Duration::from_millis(5));
        }
        ensure!(app.warnings.is_empty(), "安装异常：{:?}", app.warnings);
        Ok(())
    }

    for (kind, folder, ext) in [
        (Kind::Mod, "mods", "jar"),
        (Kind::Resource, "resourcepacks", "zip"),
        (Kind::Shader, "shaderpacks", "zip"),
    ] {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let path = root.join("instances/launch");
        let game = path.join(".minecraft");
        std::fs::create_dir_all(&game)?;
        let (loader, build) = if kind == Kind::Mod {
            ("fabric", "0.16.14")
        } else {
            ("", "")
        };
        let index = library::component_index("1.21.1", loader, build)?;
        library::stage_mmc(&path, "启动测试", &index)?;
        let mut app = Launcher::new(Context::default(), Library::open(root.clone())?, None);
        let item = app.lib.instance("launch").unwrap().clone();

        // 只模拟授权、启动与运行状态，内容安装走真实队列、缓存和文件提交。
        app.authorizing = Some(Play {
            playtime: Playtime::default(),
            behavior: app.lib.behavior(),
            item: item.clone(),
            runtime: None,
            quick: None,
            started: None,
            stop: None,
            stop_state: StopState::Ready,
            options: Arc::new(Global::default()),
            profile: crate::settings::GameProfile::default(),
            finish: Finish::None,
            after_sync: None,
            jvm: Vec::new(),
            selection: Selection::new(&app, &item.id),
            task: None,
        });
        assert_eq!(app.instance_access(&item), InstanceAccess::AddOnly);
        app.runs
            .insert(item.id.clone(), app.authorizing.take().unwrap());
        assert!(app.instance_busy(&item) && !app.can_launch(&item));
        assert!(app.instance_access(&item).can_add());
        assert!(app.install_blocker(&item, Kind::Pack).is_some());
        assert_eq!(
            app.install_blocker(&item, Kind::Mod).is_none(),
            !loader.is_empty()
        );

        let (project, release) = packs::cached_test_project(&root, 1, kind)?;
        app.queue_online(project, release, Some(item.clone()), loader.into())?;
        assert_eq!(app.instance_access(&item), InstanceAccess::ReadOnly);
        wait(&mut app)?;
        assert_eq!(app.instance_access(&item), InstanceAccess::ReadOnly);
        // 首启在预览与确认之间写入运行记录，原组件、目录和安装目标均未变化。
        let lock = (kind == Kind::Mod).then(|| {
            json!({
                "loader":loader, "minecraft":"1.21.1", "version":build
            })
        });
        packs::publish_initial_runtime(&path, &json!({"id":"1.21.1"}), lock.as_ref())?;
        app.hooks.send(Prompt::Prepared(item.id.clone()));
        app.poll_tasks();
        let confirmation = app.preview.take().context("缺少安装预览")?;
        // 运行记录已补齐也不能接受其他版本的组件，校验失败时不得写入文件。
        let changed = library::component_index("1.21", loader, build)?;
        crate::io::write_json(&path.join("mmc-pack.json"), &changed)?;
        let job = Job::new(&app.ctx, "校验组件变化");
        let result = packs::install(
            &root,
            &confirmation.pack,
            &[],
            Some(&json!({"id":"1.21.1"})),
            None,
            &app.lib.options(),
            &|_| unreachable!(),
            &job,
        );
        assert!(result.is_err() && !game.join(folder).join(format!("test1.{ext}")).exists());
        crate::io::write_json(&path.join("mmc-pack.json"), &index)?;
        app.install_pack(confirmation)?;
        wait(&mut app)?;
        assert!(game.join(folder).join(format!("test1.{ext}")).is_file());

        app.runs.get_mut(&item.id).unwrap().started = Some(Instant::now());
        let (project, release) = packs::cached_test_project(&root, 2, kind)?;
        let pick = Arc::new(install_cart::Pick {
            project,
            release: Some(release),
        });
        app.install_batch(item.clone(), loader.into(), vec![pick])?;
        wait(&mut app)?;
        assert!(game.join(folder).join(format!("test2.{ext}")).is_file());
        assert_eq!(crate::io::read_json(&path.join("mmc-pack.json"))?, index);
        assert_eq!(app.instance_access(&item), InstanceAccess::AddOnly);
        // 在内存中模拟关窗与收尾竞争；不启动外部进程、不触碰玩家的真实存档。
        let play = app.runs.get_mut(&item.id).unwrap();
        assert!(play.holds_process());
        play.started = None;
        play.finish = Finish::Protecting;
        play.task = Some(Task::start(&app.ctx, "退出保护", |_| Ok(PlayResult::Cleaned)));
        play.cancel();
        assert!(!play.holds_process() && !play.can_cancel());
        assert!(!play.task.as_ref().unwrap().job.cancelled());
        assert_eq!(app.instance_access(&item), InstanceAccess::ReadOnly);
        // 命令改用独立任务，单独取消时不影响上一阶段的成功结果。
        let play = app.runs.get_mut(&item.id).unwrap();
        let backup = play.task.take().unwrap();
        play.finish = Finish::Command;
        play.task = Some(Task::start(&app.ctx, "退出命令", |_| Ok(PlayResult::Cleaned)));
        assert!(play.can_cancel());
        play.cancel();
        assert!(play.task.as_ref().unwrap().job.cancelled() && !backup.job.cancelled());
        app.runs.remove(&item.id);
        assert_eq!(app.instance_access(&item), InstanceAccess::Editable);
    }
    Ok(())
}
