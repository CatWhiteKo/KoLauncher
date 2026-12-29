//! 独立服务端进程。只在用户点击启动后执行选定的 Java 入口，EULA 由用户自行确认。
mod console;
mod create;
mod deck;
mod details;
mod detect;
mod editor;
mod environment;
mod items;
mod list;
mod register;
mod room;
mod rule_state;
mod scene;
use super::*;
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
    backup: Option<Task<PathBuf>>,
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
    started: Instant,
    stopping: bool,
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
) {
    std::thread::spawn(move || {
        // 在日志进入有界缓冲区之前识别启动行，防止模组刷屏挤掉版本信息。
        let record = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes);
            if version.get().is_none()
                && let Some(found) = GameVersion::startup(&text)
            {
                let _ = version.set(found);
            }
            // 旁路观察完整启动行，不把清理过颜色的副本交给规则解析或日志窗口。
            room.observe(&text);
            // 只过滤面板自己的查询结果，用户命令、设置结果和错误都保留在控制台。
            if !rules.observe(&text) {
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
    });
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
    capture(
        child.stdout.take().context("服务端没有输出管道。")?,
        console.clone(),
        false,
        version.clone(),
        rules.clone(),
        room.clone(),
    );
    capture(
        child.stderr.take().context("服务端没有错误管道。")?,
        console.clone(),
        true,
        version.clone(),
        rules.clone(),
        room.clone(),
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
        started: Instant::now(),
        stopping: false,
    })
}

/// 仅当目录既不是配置中的世界，也没有历史世界的存档标记时，才允许按缓存目录跳过。
fn skip_cache(folder: &Path, world: Option<&str>) -> Result<bool> {
    let Some(name @ ("logs" | "cache" | "crash-reports")) =
        folder.file_name().and_then(|part| part.to_str())
    else {
        return Ok(false);
    };
    // 只比较名称，不跟随配置里的路径。手工配置子目录时保守保留对应目录，兼顾 Windows 大小写差异。
    if world.is_some_and(|value| {
        value
            .split(['/', '\\'])
            .any(|part| part.eq_ignore_ascii_case(name))
    }) {
        return Ok(false);
    }
    // 世界改名、切换地图或只剩上一份元数据时，原目录仍需完整保留。无法确认时中止而非静默遗漏。
    Ok(!saves::exists(&folder.join("level.dat"), false)?
        && !saves::exists(&folder.join("level.dat_old"), false)?)
}

fn backup(root: &Path, target: &Path, job: &Job) -> Result<PathBuf> {
    let _guard = identify_directory(root)?;
    let _dest = identify_directory(target)?;
    ensure!(
        !target.canonicalize()?.starts_with(root.canonicalize()?),
        "备份位置不能位于服务端目录内。"
    );
    let mut entries = vec![];
    let mut total = 0u64;
    // 配置损坏时仍允许抢救存档，但不能在不确定世界位置的情况下排除任何候选目录。
    let world = editor::world_name(root);
    if let Err(error) = &world {
        eprintln!("无法确认服务端世界目录，备份将保留日志和缓存目录，{error:#}");
    }
    let mut walk = walkdir::WalkDir::new(root)
        .follow_root_links(false)
        .min_depth(1)
        .into_iter();
    while let Some(entry) = walk.next() {
        job.check()?;
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        ensure!(
            io::regular(&meta) && (meta.is_file() || meta.is_dir()),
            "不备份包含链接的服务端目录。"
        );
        if meta.is_dir() {
            // 先核验普通目录，再探查世界标记；同名文件、嵌套目录均不属于可跳过的根级缓存。
            if entry.depth() == 1
                && let Ok(name) = &world
                && skip_cache(entry.path(), name.as_deref())?
            {
                walk.skip_current_dir();
            }
            continue;
        }
        if entry.file_name() == "session.lock" {
            continue;
        }
        let name = entry
            .path()
            .strip_prefix(root)?
            .to_str()
            .context("服务端文件名无法编码。")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        ensure!(packs::safe_relative(&name), "无法安全备份文件名。");
        total = total
            .checked_add(meta.len())
            .context("服务端目录体积异常。")?;
        entries.push((name, meta.len(), meta.modified()?));
    }
    io::space::require(target, total)?;
    let mut tmp = tempfile::NamedTempFile::new_in(target)?;
    let mut writer = ZipWriter::new(tmp.as_file_mut());
    let mut buf = [0u8; 65536];
    for (i, (name, len, mtime)) in entries.iter().enumerate() {
        job.progress(t("备份服务端", "Backing up server"), i, entries.len());
        let path = game::checked_path(root, name, false)?;
        let mut input = File::open(path)?;
        writer.start_file(
            name,
            SimpleFileOptions::default().large_file(*len >= u32::MAX as u64),
        )?;
        let mut done = 0;
        loop {
            job.check()?;
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            done += n as u64;
            ensure!(done <= *len, "服务端文件正在变化。");
            writer.write_all(&buf[..n])?;
        }
        ensure!(
            done == *len && input.metadata()?.modified()? == *mtime,
            "请在服务端完全停止后备份。"
        );
    }
    writer.finish()?.sync_all()?;
    let out = target.join(format!(
        "server-{}-{}.zip",
        library::activity::today()?,
        uuid::Uuid::new_v4().simple()
    ));
    job.commit()?;
    tmp.persist_noclobber(&out)
        .context("无法保存服务端备份。")?;
    Ok(out)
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
    /// 沿用登记列表的顺序和当前显示名。只有本面板成功启动、尚未被 poll 回收的进程才有房源。
    pub(super) fn room_servers(&self, lib: &Library) -> Vec<(String, String, u16, Instant)> {
        lib.servers()
            .iter()
            .filter_map(|server| {
                let process = self.sessions.get(&server.id)?.process.as_ref()?;
                // stop 成功入队就撤下房源，不等待世界保存或 Java 进程退出。
                if process.stopping {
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

    pub(super) fn job(&self) -> Option<&Job> {
        self.sessions
            .values()
            .find_map(|session| session.backup.as_ref().map(|task| &task.job))
            .or_else(|| self.discovering.as_ref().map(|task| &task.job))
            .or_else(|| self.creator.job())
    }

    pub(super) fn uses(&self, id: &str) -> bool {
        self.creator.uses(id)
    }

    /// 不可见的服务端也要回收进程。每个退出结果及最终日志归还原有会话，不依赖当前选中项。
    pub(super) fn poll(&mut self, ctx: &Context, lib: &mut Library) -> Result<()> {
        for session in self.sessions.values_mut() {
            if let Some(result) = Task::take(&mut session.backup) {
                session.copy = Some(result?);
            }
            let Some(process) = &mut session.process else {
                continue;
            };
            if let Some(status) = process.child.try_wait()? {
                session.console.push(
                    &format!("{}  {status}", t("服务端已退出", "Server exited")),
                    !status.success(),
                );
                session.process = None;
                session.exit_ok = Some(status.success());
                session.show_output = true;
                session.terminal.finish();
                // 即使整个运行期都停留在控制台，下一次编辑也必须读进程退出时最终落盘的配置与名单。
                session.editor = editor::Editor::default();
                session.force = false;
                session.checked = None;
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
    fn start_backup(&mut self, ctx: &Context, server: &Server) -> Result<()> {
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
        let session = self.sessions.entry(server.id.clone()).or_default();
        session.copy = None;
        session.backup = Some(Task::start(
            ctx,
            t("备份服务端", "Backing up server"),
            move |job| {
                let _guard = guard;
                ensure!(
                    identify_directory(&root)?.1 == identity,
                    "服务端目录已变化。"
                );
                backup(&root, &target, job)
            },
        ));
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
        let archive = backup(root, target.path(), &job)?;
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
