//! 独立服务端进程。只在用户点击启动后执行选定的 Java 入口，EULA 由用户自行确认。
mod backups;
mod console;
mod create;
mod deck;
mod details;
mod detect;
mod editor;
mod environment;
mod items;
mod list;
mod log;
mod register;
mod room;
mod rule_state;
mod scene;
mod tree;
use super::*;
// 本地 scene 仍负责经典封面和缩略图；全屏角色场景只借用共享玻璃接口，避免两套取景互相覆盖。
use crate::design::scene as glass;
use crate::library::servers::Server;
use detect::GameVersion;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::{
    io::{Read, Write},
    process::{Child, Stdio},
    sync::mpsc::{SyncSender, sync_channel},
    time::Instant,
};
use zip::{ZipWriter, write::SimpleFileOptions};

/// 工作区外层已经提供可读的玻璃底，内部只用同一主题的薄色层区分日志、表单和其他分组。
fn group_fill(classic: Color32) -> Color32 {
    if glass::active() {
        classic.gamma_multiply(0.36)
    } else {
        classic
    }
}

/// 列表和上次选择持久化到启动器配置。这里仅保留界面、进程与临时工作，绝不在恢复列表时开服。
#[derive(Default)]
pub(super) struct Panel {
    sessions: HashMap<String, Session>,
    filter: String,
    reveal: bool,
    creating: bool,
    creator: create::Creator,
    discovering: Option<Task<register::Found>>,
    choices: Option<register::Found>,
}

/// 按不可变的登记标识管理每个控制台。修改显示名称或切换选中项均不改变命令通道。
#[derive(Default)]
struct Session {
    process: Option<Running>,
    console: game::Console,
    // 筛选、暂停快照和命令草稿随服务端切换，不能把 A 的输入发送到 B 的进程。
    terminal: console::View,
    // 只记录本次运行的真实退出结果，刚从列表恢复的条目没有可供推断的历史。
    exit_ok: Option<bool>,
    // 停服后先保留退出信息。返回世界场景只收起控制台，用户仍能从原服务端重新查看输出。
    show_output: bool,
    tab: usize,
    editor: editor::Editor,
    // 备份进度和结果都留在发起任务的服务端，切换列表不会把另一个世界的路径放进当前控制台。
    backup: Option<Task<Option<PathBuf>>>,
    restoring: bool,
    // 多个服务端可以同时停服，但文件工作按队列串行，未轮到的目录也保持原身份并可取消。
    pending: Option<backups::Pending>,
    history: backups::View,
    copy: Option<PathBuf>,
    force: bool,
    forgetting: bool,
    // 入口仅在选中、重试与执行操作时检查，不在每一帧或启动器打开时轮询所有磁盘。
    checked: Option<Result<EntryInfo, String>>,
    // Java 可由全局设置改变，按实际路径独立缓存检查结果，避免绘制时反复访问磁盘。
    checked_java: Option<(PathBuf, bool)>,
    rename: Option<String>,
    focus_name: bool,
}

/// 入口校验时一并记录首次启动提示所需的信息。只判断文件是否存在，不读取或代替用户处理 EULA。
struct EntryInfo {
    eula_missing: bool,
}

/// 先绘制当前选中项再应用操作，让同帧失焦的设置输入框始终写回原目录。
enum Action {
    Create,
    Back,
    Select(String),
    Browse,
    File,
    Register(PathBuf),
    Relink,
    Locate,
    Forget,
    Java,
    InheritJava,
    Start,
    Backup,
    Restore(Box<backups::Record>),
}

struct Running {
    // 持有根目录句柄，避免运行中目录被移走后把下一次写入交给同名的新目录。
    _guard: File,
    identity: library::DirectoryId,
    child: Child,
    tx: SyncSender<String>,
    // 每个进程只采信一次实际启动版本，日志暂停、截断和切换服务端均不影响命令格式。
    version: Arc<OnceLock<Option<GameVersion>>>,
    // 本次开服的规则缓存与读管道共享，切换或重启进程不会串用状态。
    rules: Arc<rule_state::LiveRules>,
    // 端口属于一次 Java 启动。即使旧进程的读线程仍在排空管道，也写不到新进程。
    room: Arc<room::Listener>,
    lifecycle: Arc<log::Lifecycle>,
    // 进程退出后只短暂等待管道排空，不在界面线程阻塞 join，也不被继承管道的子进程拖住。
    readers: [std::thread::JoinHandle<()>; 2],
    exited_at: Option<Instant>,
    started: Instant,
    stopping: bool,
    forced: bool,
}

/// 规则面板、手动命令和停服按钮都只投递一行，保留队列繁忙与管道关闭的区别。
fn enqueue(tx: &SyncSender<String>, command: String) -> Result<()> {
    tx.try_send(command).map_err(|error| match error {
        std::sync::mpsc::TrySendError::Full(_) => anyhow::anyhow!("控制台队列已满，请稍后重试。"),
        std::sync::mpsc::TrySendError::Disconnected(_) => anyhow::anyhow!("控制台已断开。"),
    })
}

impl Running {
    /// 控制台与停服按钮共用入队路径，只有成功提交单独的 stop 后才收起操作入口。
    fn submit(&mut self, command: String) -> Result<()> {
        let stop = matches!(command.as_str(), "stop" | "/stop");
        enqueue(&self.tx, command)?;
        if stop {
            self.stopping = true;
        }
        Ok(())
    }
}

/// 将 stdout、stderr 持续排空，单行截断在固定长度，复用现有内存日志的脱敏和容量限制。
fn capture(
    mut source: impl Read + Send + 'static,
    console: game::Console,
    error: bool,
    version: Arc<OnceLock<Option<GameVersion>>>,
    rules: Arc<rule_state::LiveRules>,
    room: Arc<room::Listener>,
    lifecycle: Arc<log::Lifecycle>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        // 在日志进入有界缓冲区之前识别启动行，防止模组刷屏挤掉版本信息。
        let record = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes);
            // 生命周期、房间和规则共用一份去色正文。仅自动查询回显被消化，其余日志原样交给控制台。
            if !log::observe_run(&text, &version, &rules, &room, &lifecycle) {
                console.push(&text, error);
            }
        };
        let mut line = Vec::new();
        let mut buf = [0; 8192];
        loop {
            let n = match source.read(&mut buf) {
                Ok(n) => n,
                Err(e) => {
                    console.push(&e.to_string(), true);
                    break;
                }
            };
            if n == 0 {
                record(&line);
                break;
            }
            for &byte in &buf[..n] {
                if byte == b'\n' || byte == b'\r' {
                    if !line.is_empty() {
                        record(&line);
                        line.clear();
                    }
                } else if line.len() < 16384 {
                    line.push(byte);
                }
            }
        }
    })
}
/// 普通 JAR 位于根目录。Forge 系列把系统专用参数放在运行库深处，工作目录仍是服务端根目录。
fn server_root(entry: &Path) -> Result<&Path> {
    ensure!(entry.is_absolute(), "请选择绝对路径。");
    if entry
        .extension()
        .is_some_and(|v| v.eq_ignore_ascii_case("jar"))
    {
        return entry.parent().context("找不到服务端目录。");
    }
    let root = entry
        .ancestors()
        .nth(6)
        .context("请在已安装的服务端运行库中选择启动参数。")?;
    let relative = entry
        .strip_prefix(root)?
        .to_str()
        .context("无法读取启动路径。")?
        .replace(std::path::MAIN_SEPARATOR, "/");
    let parts: Vec<_> = relative.split('/').collect();
    let system = if cfg!(windows) {
        "win_args.txt"
    } else {
        "unix_args.txt"
    };
    ensure!(
        matches!(parts.as_slice(),
            ["libraries", "net", "minecraftforge", "forge", _, file]
            | ["libraries", "net", "neoforged", "neoforge" | "forge", _, file] if *file == system
        ),
        "请选择服务端 JAR 或 Forge / NeoForge 的 {system}。"
    );
    Ok(root)
}

/// 选中和真正启动时都检查一次，防止中间目录被换成链接。
fn validate(entry: &Path) -> Result<&Path> {
    let root = server_root(entry)?;
    packs::check_local(root)?;
    let relative = entry
        .strip_prefix(root)?
        .to_str()
        .context("无法读取服务端路径。")?
        .replace(std::path::MAIN_SEPARATOR, "/");
    let path = game::checked_path(root, &relative, false)?;
    ensure!(saves::exists(&path, false)?, "服务端入口不存在。");
    Ok(root)
}

/// 工作区只检查入口是否仍是绝对文件路径，不在选服或绘制时启动外部程序。
fn usable_java(path: &Path) -> bool {
    path.is_absolute() && path.is_file()
}

fn launch(
    entry: &Path,
    java: &Path,
    console: &game::Console,
    sessions: &HashMap<String, Session>,
) -> Result<Running> {
    let folder = validate(entry)?;
    let (guard, identity) = identify_directory(folder)?;
    // 一个目录中可能并存旧核心、新核心或多套加载器参数，同一份世界禁止由两个进程同时打开。
    ensure!(!in_use(sessions, identity), "该目录已有正在运行的服务端。");
    ensure!(usable_java(java), "Java 路径已失效，请重新选择可执行文件。");
    // 直接构造 Java 参数，不调用模板中的批处理或 shell 脚本。相对路径由服务端根目录解析。
    let mut command = io::java_command(java);
    command.current_dir(folder);
    if entry.parent() == Some(folder) {
        command.arg("-jar").arg(entry);
    } else {
        if saves::exists(&folder.join("user_jvm_args.txt"), false)? {
            command.arg("@user_jvm_args.txt");
        }
        command.arg(format!("@{}", entry.strip_prefix(folder)?.display()));
    }
    let mut child = command
        .arg("nogui")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("无法启动本地服务端。")?;
    let mut stdin = child.stdin.take().context("服务端没有输入管道。")?;
    let version = Arc::new(OnceLock::new());
    let rules = Arc::new(rule_state::LiveRules::default());
    // 不同日志配置可能将 INFO 写入不同管道，两边只共同确认这一轮启动。
    let room = Arc::new(room::Listener::default());
    let lifecycle = Arc::new(log::Lifecycle::default());
    let stdout = capture(
        child.stdout.take().context("服务端没有输出管道。")?,
        console.clone(),
        false,
        version.clone(),
        rules.clone(),
        room.clone(),
        lifecycle.clone(),
    );
    let stderr = capture(
        child.stderr.take().context("服务端没有错误管道。")?,
        console.clone(),
        true,
        version.clone(),
        rules.clone(),
        room.clone(),
        lifecycle.clone(),
    );
    // 后台写入有界队列，服务端卡住时界面仍允许查看日志和请求结束。
    let (tx, rx) = sync_channel::<String>(32);
    let log = console.clone();
    std::thread::spawn(move || {
        for command in rx {
            if let Err(error) = writeln!(stdin, "{command}").and_then(|_| stdin.flush()) {
                log.push(&error.to_string(), true);
                break;
            }
        }
    });
    Ok(Running {
        _guard: guard,
        identity,
        child,
        tx,
        version,
        rules,
        room,
        lifecycle,
        readers: [stdout, stderr],
        exited_at: None,
        started: Instant::now(),
        stopping: false,
        forced: false,
    })
}

/// 仅当目录既不是配置中的世界，也没有历史世界的存档标记时，才允许按缓存目录跳过。
fn skip_cache(folder: &Path, world: Option<&str>) -> Result<bool> {
    let Some(name @ ("logs" | "cache" | "crash-reports")) =
        folder.file_name().and_then(|part| part.to_str())
    else {
        return Ok(false);
    };
    // 此处只接收备份流程已解码、核验过的单个目录名，兼顾 Windows 的大小写差异。
    if world.is_some_and(|value| value.eq_ignore_ascii_case(name)) {
        return Ok(false);
    }
    // 世界改名、切换地图或只剩上一份元数据时，原目录仍需完整保留。无法确认时中止而非静默遗漏。
    Ok(!saves::exists(&folder.join("level.dat"), false)?
        && !saves::exists(&folder.join("level.dat_old"), false)?)
}

/// 按实际目录标识互斥，即使写法不同也不能同时启动或备份同一份世界。
fn in_use(sessions: &HashMap<String, Session>, identity: library::DirectoryId) -> bool {
    sessions.values().any(|state| {
        state
            .process
            .as_ref()
            .is_some_and(|running| running.identity == identity)
    })
}

impl Panel {
    /// 已由上层确认没有在途文件任务；只接管审核页面，不在世界行点击时下载、安装或启动。
    pub(super) fn host_world(&mut self, ctx: &Context, lib: &Library, item: Instance, world: saves::ServerWorld) {
        self.choices = None;
        self.creating = true;
        self.creator = create::Creator::from_world(ctx, lib, item, world);
        ctx.request_repaint();
    }

    /// 沿用登记列表的顺序和当前显示名。只有本面板成功启动、尚未被 poll 回收的进程才有房源。
    pub(super) fn room_servers(&self, lib: &Library) -> Vec<(String, String, u16, Instant)> {
        lib.servers()
            .iter()
            .filter_map(|server| {
                let process = self.sessions.get(&server.id)?.process.as_ref()?;
                // stop 成功入队就撤下房源，不等待世界保存或 Java 进程退出。
                if process.stopping || process.exited_at.is_some() {
                    return None;
                }
                let port = process.room.port()?;
                Some((server.id.clone(), server.name.clone(), port, process.started))
            })
            .collect()
    }

    pub(super) fn running(&self) -> bool {
        self.sessions
            .values()
            .any(|session| session.process.is_some())
    }

    /// 包括停服保存、安装器等候补选及创建结果尚未登记的阶段，均由主线程收尾后解锁。
    pub(super) fn uses_java(&self) -> bool {
        self.running() || self.creator.uses_java()
    }

    fn active_job(&self) -> Option<&Job> {
        self.sessions
            .values()
            .find_map(|session| session.backup.as_ref().map(|task| &task.job))
            .or_else(|| self.discovering.as_ref().map(|task| &task.job))
            .or_else(|| self.creator.job())
    }

    pub(super) fn job(&self) -> Option<&Job> {
        self.active_job().or_else(|| {
            self.sessions.values().find_map(|state| state.pending.as_ref().map(|pending| &pending.job))
        })
    }

    pub(super) fn cancel_work(&self) -> bool {
        // 退出时一次通知正在运行的任务和所有排队的停服备份，绝不在取消之后启动下一份。
        let mut waiting = false;
        for job in self.active_job().into_iter().chain(
            self.sessions.values().filter_map(|state| state.pending.as_ref().map(|pending| &pending.job))
        ) {
            job.cancel();
            waiting = true;
        }
        waiting
    }

    pub(super) fn uses(&self, id: &str) -> bool {
        self.creator.uses(id)
    }

    /// 不可见的服务端也要回收进程。每个退出结果及最终日志归还原有会话，不依赖当前选中项。
    pub(super) fn poll(&mut self, ctx: &Context, lib: &mut Library, busy: bool) -> Result<()> {
        for (id, session) in &mut self.sessions {
            if session.pending.as_ref().is_some_and(|pending| pending.job.cancelled()) {
                session.pending = None;
            }
            if let Some(result) = Task::take(&mut session.backup) {
                // 失效的查询不能盖掉新发布的回执。只在下次打开该服的历史页时重新取列表。
                session.history = backups::View::default();
                let restoring = std::mem::take(&mut session.restoring);
                // 错误归还发起任务的会话，避免切服后把 A 的备份故障误报为 B 的控制台异常。
                if let Err(error) = &result && error.to_string() != "任务已取消。" {
                    let operation = if restoring {
                        t("回档失败", "Restore failed")
                    } else {
                        t("备份失败", "Backup failed")
                    };
                    // 控制台只留下操作状态，文件位置和诊断细节不进入可能分享给玩家的日志。
                    session.console.push(operation, true);
                }
                session.copy = result?;
            }
            let Some(process) = &mut session.process else {
                continue;
            };
            if let Some(status) = process.child.try_wait()? {
                // 停服日志可能还在读管道里，短暂让出界面，不阻塞其他服务器控制台。
                if process.readers.iter().any(|reader| !reader.is_finished())
                    && process.exited_at.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(1)
                {
                    ctx.request_repaint_after(Duration::from_millis(30));
                    continue;
                }
                let process = session.process.take().expect("已取得退出状态的服务端");
                let clean = process.lifecycle.clean(status.success(), process.forced, process.stopping);
                session.console.push(
                    &format!("{}  {status}", t("服务端已退出", "Server exited")),
                    !status.success() || process.forced,
                );
                // 其他入口可能整轮都没有展示属性页。释放进程句柄前，按实际运行目录通知所有旧快照。
                editor::invalidate_properties(process.identity);
                session.exit_ok = Some(status.success() && !process.forced);
                session.show_output = true;
                session.terminal.finish();
                // 即使整个运行期都停留在控制台，下一次编辑也必须读进程退出时最终落盘的配置与名单。
                session.editor = editor::Editor::default();
                session.force = false;
                session.checked = None;
                // 检查本次实际运行条目而非当前选中项。关闭策略不新建目录，也不扫描服务端。
                if clean && let Some(server) = lib.servers().iter().find(|server| &server.id == id) {
                    session.pending = backups::Pending::on_stop(
                        ctx, backups::Store::new(lib, server), (process._guard, process.identity),
                    )?;
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }
        if let Some(result) = Task::take(&mut self.discovering) {
            let found = result?;
            if let [entry] = found.entries.as_slice() {
                self.register(lib, entry.clone(), None, found.relink.as_deref(), true)?;
            } else {
                // 有多个版本或未识别出标准核心时由用户明确指定，不自动执行第一个 JAR。
                self.choices = Some(found);
            }
        }
        if let Some(created) = self.creator.poll()? {
            // 先完成同盘发布，再把真实入口和匹配的 Java 一起登记。配置失败时仍交代已创建的位置。
            let select = self.creating;
            self.creator = create::Creator::default();
            self.creating = false;
            let path = created.entry.display().to_string();
            self.register(lib, created.entry, created.runtime, None, select)
                .with_context(|| format!("服务端已创建，未能写入列表。启动入口为 {path}。"))?;
        }
        // 与导入、创建、同步等任务串行。排队时已占用目录，避免同目录另一核心抢先启动。
        if self.active_job().is_none()
            && let Some(session) = self.sessions.values_mut().find(|state| state.pending.is_some())
        {
            if busy {
                // 其他工具在本轮稍后才收取完成事件，安排下一次调度，避免静止窗口一直停在等待中。
                ctx.request_repaint_after(Duration::from_millis(250));
            } else {
                let pending = session.pending.take().expect("已选中排队备份");
                session.backup = Some(pending.start());
                ctx.request_repaint();
            }
        }
        Ok(())
    }

    /// 仅在点击启动后创建进程，成功后才替换旧日志；失败时仍可回看上一次的控制台输出。
    fn start(&mut self, lib: &Library, server: &Server) -> Result<()> {
        // 实际启动前复核回收事务，不能仅依靠上一帧按钮的可用状态。
        lib.ensure_server_java_idle()?;
        let java = server
            .java_path(lib)
            .context("请先选择此服务端使用的 Java，或在全局设置中指定 Java。")?;
        let console = game::Console::configured(lib.behavior());
        let process = launch(&server.entry, java, &console, &self.sessions)?;
        // 其他核心的名单可能整轮都没有打开。启动成功就作废同目录的旧快照，不能等切回时才比较状态。
        for state in self.sessions.values_mut() {
            state.editor.invalidate_rosters(process.identity);
        }
        let session = self.sessions.entry(server.id.clone()).or_default();
        // 启动成功才释放上次运行的编辑器快照，启动失败仍然可以继续核对原来的设置。
        session.editor = editor::Editor::default();
        session.process = Some(process);
        session.console = console;
        session.tab = 0;
        // 新进程使用全新的日志视图，解除旧的暂停和筛选，首屏始终跟随此次启动。
        session.terminal = console::View::default();
        session.exit_ok = None;
        session.show_output = false;
        session.force = false;
        session.forgetting = false;
        session.copy = None;
        Ok(())
    }

    /// 备份沿用现有的文件校验和取消流程。选择目标后重新检查源目录，防止将运行中的世界打包。
    fn start_backup(&mut self, ctx: &Context, lib: &Library, server: &Server) -> Result<()> {
        let Some(target) = rfd::FileDialog::new()
            .set_title(t("选择备份位置", "Choose a backup folder"))
            .pick_folder()
        else {
            return Ok(());
        };
        let root = validate(&server.entry)?.to_owned();
        let (guard, identity) = identify_directory(&root)?;
        ensure!(
            !in_use(&self.sessions, identity),
            "请先停止该目录中的服务端。"
        );
        let store = backups::Store::new(lib, server);
        packs::check_local(&target)?;
        let target_guard = identify_directory(&target)?;
        let session = self.sessions.entry(server.id.clone()).or_default();
        session.copy = None;
        session.restoring = false;
        session.backup = Some(Task::start(
            ctx,
            t("备份服务端", "Backing up server"),
            move |job| {
                let _guard = guard;
                let _target = target_guard.0;
                ensure!(identify_directory(&target)?.1 == target_guard.1, "备份目标目录已变化。");
                store.manual(identity, target, job).map(Some)
            },
        ));
        Ok(())
    }

    /// 目的地只作为父目录；不要求原入口仍可用，也不把恢复结果直接替换登记或自动执行。
    fn start_restore(&mut self, ctx: &Context, lib: &Library, server: &Server, record: backups::Record) -> Result<()> {
        let Some(parent) = rfd::FileDialog::new()
            .set_title(t("选择回档副本的上级目录", "Choose a parent folder for the restored copy"))
            .pick_folder()
        else { return Ok(()) };
        packs::check_local(&parent)?;
        let target_guard = identify_directory(&parent)?;
        let destination = create::destination(lib, parent);
        let store = backups::Store::new(lib, server);
        let session = self.sessions.entry(server.id.clone()).or_default();
        session.copy = None;
        session.restoring = true;
        session.backup = Some(Task::start(ctx, t("回档到新目录", "Restoring to a new folder"), move |job| {
            let _parent = target_guard.0;
            ensure!(identify_directory(&destination.parent)?.1 == target_guard.1, "回档目标目录已变化。");
            store.restore(&record, &destination, job).map(Some)
        }));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_keeps_configured_and_previous_worlds() -> Result<()> {
        let source = tempfile::tempdir()?;
        let target = tempfile::tempdir()?;
        let root = source.path();
        // 当前世界名称包含 Java 转义，没有元数据也应保留；旧世界则依靠独立的存档标记识别。
        fs::write(root.join("server.properties"), r"level-name=ca\u0063he")?;
        fs::create_dir_all(root.join("cache/playerdata"))?;
        fs::write(root.join("cache/playerdata/alex.dat"), b"player")?;
        fs::write(root.join("cache/session.lock"), b"lock")?;
        fs::create_dir(root.join("logs"))?;
        fs::write(root.join("logs/level.dat"), b"world")?;
        fs::create_dir(root.join("crash-reports"))?;
        fs::write(root.join("crash-reports/report.txt"), b"report")?;

        // 核对最终 ZIP，而不是只验证目录筛选函数，确保实际遍历不会剪掉玩家文件。
        let job = Job::new(&Context::default(), "备份服务端");
        let data = tempfile::tempdir()?;
        let mut lib = Library::open_portable(data.path())?;
        let entry = root.join("server.jar");
        fs::write(&entry, b"server")?;
        lib.add_server(entry, None, "test", true)?;
        let store = backups::Store::new(&lib, lib.selected_server().unwrap());
        let archive = store.manual(identify_directory(root)?.1, target.path().to_owned(), &job)?;
        let zip = zip::ZipArchive::new(File::open(archive)?)?;
        assert!(zip.index_for_name("server.properties").is_some());
        assert!(zip.index_for_name("cache/playerdata/alex.dat").is_some());
        assert!(zip.index_for_name("logs/level.dat").is_some());
        assert!(zip.index_for_name("cache/session.lock").is_none());
        assert!(zip.index_for_name("crash-reports/report.txt").is_none());
        Ok(())
    }

    // 手动联网验证两条官方安装路径。各自使用空的临时数据目录，完成后不保留安装文件，不启动服务器。
    fn install(loader: &str, version: &str) -> Result<()> {
        let temp = tempfile::Builder::new().prefix("Ko Server ").tempdir()?;
        let stage = tempfile::tempdir_in(temp.path())?;
        let preferred = std::env::var_os("KO_TEST_JAVA").map(PathBuf::from);
        let job = Job::new(&Context::default(), "安装服务端");
        let (entry, java) = game::install_forge_server(
            temp.path(),
            stage.path(),
            "1.21.1",
            loader,
            version,
            |metadata, job| {
                let requirement = crate::java::Requirement::Exact(game::required_java(metadata)?);
                crate::java::select(requirement, preferred.as_deref(), job)?
                    .context("联网安装验证需要本机 Java 21。")
            },
            &job,
        )?;
        // 按生产流程在安装后更名，核对控制台、配置、存档备份都指向新的根目录。
        let name = library::publish_directory(temp.path(), stage.path(), "新建 Server", &job)?;
        let _ = stage.keep();
        let root = temp.path().join(name);
        assert_eq!(validate(&root.join(entry))?, root);
        assert!(java.is_file());
        assert!(!root.join("installer.jar").exists() && !root.join("eula.txt").exists());
        Ok(())
    }

    #[test]
    #[ignore = "仅手动联网安装 Forge 服务端，需要 Java 21"]
    fn live_install_forge_server() -> Result<()> {
        install("forge", "52.1.2")
    }

    #[test]
    #[ignore = "仅手动联网安装 NeoForge 服务端，需要 Java 21"]
    fn live_install_neoforge_server() -> Result<()> {
        install("neoforge", "21.1.268")
    }
}
