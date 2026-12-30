//! 每次启动在后台单独截取文件边界，进程结束后只把命中的脱敏证据交给界面。
use super::{
    Cause, Inventory, classify,
    documents::{Document, Sources},
    inventory::{Comparison, Session},
    ledger::{self, Environment, Event, Incident},
    signature,
    text,
};
use crate::{
    game::{Console, GameProcess},
    io,
    library::{DirectoryId, Instance, identify_directory},
    packs,
};
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Seek, SeekFrom},
    path::Path,
    process::ExitStatus,
    time::SystemTime,
};

const WINDOW: u64 = 512 * 1024;
const LOGS: [&str; 2] = ["latest.log", "debug.log"];

/// 只保存旧文件末尾的摘要，不把上一轮日志留在内存。None 表示不能判断旧日志边界。
enum Boundary {
    Absent,
    Existing(u64, [u8; 32]),
}

fn fingerprint(file: &mut File, size: u64) -> Result<[u8; 32]> {
    let len = size.min(4096);
    let mut bytes = vec![0; len as usize];
    file.seek(SeekFrom::Start(size - len))?;
    file.read_exact(&mut bytes)?;
    Ok(Sha256::digest(&bytes).into())
}

impl Boundary {
    fn capture(game: &Path, name: &str) -> Option<Self> {
        let logs = game.join("logs");
        if !logs.try_exists().ok()? {
            return Some(Self::Absent);
        }
        let _guard = identify_directory(&logs).ok()?;
        let path = logs.join(name);
        if !path.try_exists().ok()? {
            return Some(Self::Absent);
        }
        let mut file = packs::open_local(&path).ok()?;
        let size = file.metadata().ok()?.len();
        Some(Self::Existing(size, fingerprint(&mut file, size).ok()?))
    }

    /// 追加写入只读取上轮结尾之后的字节。发生滚动、截断或重建时从新文件重新定位。
    fn start(&self, file: &mut File, size: u64) -> Result<u64> {
        if let Self::Existing(old, digest) = self
            && size >= *old
            && fingerprint(file, *old)? == *digest
        {
            return Ok(*old);
        }
        Ok(0)
    }
}

pub(in crate::app) struct Run {
    // 游戏运行期间独占本轮诊断资格。控制台仅持弱引用，不会延长已经结束的进程寿命。
    #[cfg(windows)]
    java_handle: Option<std::sync::Arc<std::os::windows::io::OwnedHandle>>,
    environment: Environment,
    game_id: Option<DirectoryId>,
    // 版本跟随本次进程，不在退出时重新读取可能已被玩家修改的设置或版本清单。
    selected_java: u32,
    recommended_java: u32,
    // 首次运行允许游戏目录尚未创建，无法读取或目录类型不符时仍然禁止后续读取。
    first_run: bool,
    logs: [Option<Boundary>; 2],
    session: Option<Session>,
}

pub(in crate::app) struct Findings {
    pub(super) incident: Incident,
    pub(super) sources: Sources,
    pub(super) cause: Cause,
    pub(super) evidence: Option<(String, String)>,
    pub(super) comparison: Comparison,
    pub(super) java_hint: Option<String>,
}

impl Findings {
    /// 优先使用有明确特征的崩溃报告，通用 Mixin 和本机错误允许被更具体的原因替代。
    fn consider(&mut self, source: &str, log: &Console) {
        let lines = log.lines();
        let (cause, number) = classify(lines.iter().cloned());
        // 复用本轮已验证并脱敏的证据，不根据退出码生成假指纹。仅分析末尾有限行数。
        let trace = || signature::detect(
            lines.iter().skip(lines.len().saturating_sub(3000)).map(|row| row.2.as_ref()), cause
        );
        if self.incident.event.signature.is_none() && (cause == self.cause || self.cause == Cause::Unknown) {
            self.incident.event.signature = trace();
        }
        if cause == Cause::Unknown
            || (self.cause != Cause::Unknown
                && (!matches!(self.cause, Cause::Mixin | Cause::Native)
                    || matches!(cause, Cause::Mixin | Cause::Native)))
        {
            return;
        }
        if let Some((_, _, line)) = lines.iter().find(|row| Some(row.0) == number) {
            // 更具体的故障替换早先的通用判断时，不沿用无关异常的栈。
            if self.cause != cause && self.cause != Cause::Unknown {
                self.incident.event.signature = trace();
            }
            self.cause = cause;
            self.evidence = Some((source.to_owned(), line.chars().take(600).collect()));
        }
    }
}

impl Run {
    pub(in crate::app) fn begin(
        item: &Instance,
        inventory: Inventory,
        java: &crate::java::Runtime,
        recommended_java: u32,
        jvm: &[String],
    ) -> Self {
        let guard = item.cover_guard().ok();
        let game = item.game_dir();
        let first_run = guard.is_some()
            && fs::symlink_metadata(&game).is_err_and(|e| e.kind() == ErrorKind::NotFound);
        let dir = guard.as_ref().and_then(|_| identify_directory(&game).ok());
        let logs = LOGS.map(|name| {
            if first_run {
                Some(Boundary::Absent)
            } else {
                dir.as_ref().and_then(|_| Boundary::capture(&game, name))
            }
        });
        // 仅保留实际生效的数值上限；不能把可能含凭据的自由参数存入历史或导出包。
        let heap = super::inventory::heap_limit(jvm);
        Self {
            #[cfg(windows)]
            java_handle: None,
            environment: Environment::new(item, &java.version, heap),
            game_id: dir.map(|(_, id)| id),
            selected_java: java.major,
            recommended_java,
            first_run,
            logs,
            session: inventory.session(item, java, jvm),
        }
    }

    pub(in crate::app) fn started(
        &mut self,
        item: &Instance,
        _child: &GameProcess<'_>,
        console: &Console,
    ) {
        // 复制系统句柄失败只禁用手动采集，不影响 Java 启动和现有进程管理。
        #[cfg(windows)]
        match _child.bind_diagnostic_java() {
            Ok(handle) => self.java_handle = handle,
            Err(error) => eprintln!("无法登记受管 Java 诊断句柄，{error}"),
        }
        // Java 启动已创建工作目录，首次运行此时固定目录身份，退出时仍要复核。
        if self.first_run
            && let Ok(_guard) = item.cover_guard()
        {
            self.game_id = identify_directory(&item.game_dir()).ok().map(|(_, id)| id);
        }
        if let Some(session) = &mut self.session
            && let Err(error) = session.started(item)
        {
            eprintln!("无法更新实例模组启动清单，{error:#}");
            console.push(
                text(
                    "无法更新本次模组变更记录。",
                    "Could not update the launch mod list.",
                ),
                true,
            );
        }
    }

    /// 主动结束不能证明启动环境可用。包装器返回成功也不能证实 Java 自身正常退出。
    pub(in crate::app) fn finish(
        self,
        item: &Instance,
        child: &GameProcess<'_>,
        console: &Console,
        status: ExitStatus,
        stopped: bool,
    ) -> Option<Findings> {
        if stopped {
            return None;
        }
        if !status.success() {
            return Some(self.analyze(item, child, console, status));
        }
        // 只有仍指向本轮游戏目录时才能更新记录，失败不影响退出命令和备份。
        if child.java_pid().is_some()
            && let Some(session) = self.session
            && let Err(error) = item.cover_guard().and_then(|_guard| {
                let (_game, id) = identify_directory(&item.game_dir())?;
                ensure!(self.game_id == Some(id), "运行期间游戏目录已变化。");
                session.success(item)
            })
        {
            eprintln!("无法更新正常退出记录，{error:#}");
            console.push(
                text(
                    "未能保存正常退出记录。",
                    "Could not save the successful run.",
                ),
                true,
            );
        }
        None
    }

    fn analyze(
        self,
        item: &Instance,
        child: &GameProcess<'_>,
        console: &Console,
        status: ExitStatus,
    ) -> Findings {
        let mut environment = self.environment.clone();
        environment.mods = self.session.as_ref().map(Session::mod_summary);
        let mut result = Findings {
            // 只登记已经核验过的证据位置及文件身份；只有玩家预览诊断包时才重新读取。
            sources: Sources { game: self.game_id, ..Default::default() },
            incident: Incident {
                event: Event {
                    at: jiff::Timestamp::now().as_millisecond(),
                    code: status.code(),
                    signature: None,
                    environment,
                },
                count: 1,
                first: None,
                changes: Vec::new(),
                saved: false,
            },
            cause: Cause::Unknown,
            evidence: None,
            comparison: Comparison::default(),
            // 只有非主动的异常退出会进入此处。版本不同只提供排查线索，不替代日志中的故障原因。
            java_hint: super::java_hint(self.selected_java, self.recommended_java),
        };
        // 缺失日志、文件权限异常或实例被替换时，仍然保留本次进程的控制台与退出信息。
        if let Err(error) = self.disk(item, child, &mut result) {
            eprintln!("跳过实例磁盘日志诊断，{error:#}");
        }
        result.consider(text("实时日志", "Live log"), console);
        // 包装器进程的终止原因不代表 Java 的退出状态。未知状态保留原值，不能据此猜测缺少内存。
        if result.cause == Cause::Unknown && child.java_pid().is_some() {
            result.cause = exit_cause(status);
        }
        if let Some(session) = self.session {
            result.comparison = session.compare(item, child);
        }
        // 只在确认为非主动异常退出后记一条；重复打开弹窗、查看归档和正常结束均不累计。
        ledger::record(item, self.game_id, &mut result.incident);
        result
    }

    fn disk(&self, item: &Instance, child: &GameProcess<'_>, result: &mut Findings) -> Result<()> {
        let _instance = item.cover_guard()?;
        let game = item.game_dir();
        let (_game, id) = identify_directory(&game)?;
        ensure!(self.game_id == Some(id), "运行期间游戏目录已变化。");
        let until = SystemTime::now();
        // 只接受启动之后至退出之间更新的文件。JVM 报告绑定直属进程号，完全不解析日志中的路径。
        let read =
            |result: &mut Findings, path: &Path, source: &str, previous: &Boundary, head: bool| {
                if let Err(error) = self
                    .read(path, previous, head, child, until)
                    .map(|(log, document)| {
                        result.consider(source, &log);
                        // 最新崩溃报告与 latest.log 优先，不跨轮次借用同名旧文件。
                        if let Some(document) = document {
                            let slot = if head { &mut result.sources.crash } else { &mut result.sources.log };
                            if slot.is_none() { *slot = Some(document); }
                        }
                    })
                {
                    eprintln!("跳过不可读的 {source}，{error:#}");
                }
            };
        if let Some(pid) = child.java_pid() {
            let name = format!("hs_err_pid{pid}.log");
            read(result, &game.join(&name), &name, &Boundary::Absent, true);
        }
        let reports = game.join("crash-reports");
        if let Ok(_dir) = identify_directory(&reports)
            && let Ok(entries) = fs::read_dir(&reports)
        {
            // 只选有限数量的最新报告。目录内容不可信，拒绝子目录、链接和非常规文件。
            let mut candidates = entries
                .take(2048)
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().into_string().ok()?;
                    if !name.starts_with("crash-")
                        || !name.ends_with(".txt")
                        || !packs::safe_relative(&name)
                    {
                        return None;
                    }
                    let meta = fs::symlink_metadata(entry.path()).ok()?;
                    let time = meta.modified().ok()?;
                    (io::regular(&meta)
                        && meta.is_file()
                        && time >= child.spawned_at
                        && time <= until)
                        .then_some((time, entry.path()))
                })
                .collect::<Vec<_>>();
            candidates.sort_unstable_by(|a, b| b.cmp(a));
            for (_, path) in candidates.into_iter().take(2) {
                read(result, &path, "crash-reports", &Boundary::Absent, true);
            }
        }
        let logs = game.join("logs");
        if let Ok(_dir) = identify_directory(&logs) {
            for (name, previous) in LOGS.into_iter().zip(&self.logs) {
                if let Some(boundary) = previous {
                    read(result, &logs.join(name), name, boundary, false);
                }
            }
        }
        Ok(())
    }

    fn read(
        &self,
        path: &Path,
        previous: &Boundary,
        head: bool,
        child: &GameProcess<'_>,
        until: SystemTime,
    ) -> Result<(Console, Option<Document>)> {
        let log = Console::default();
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok((log, None)),
            Err(e) => return Err(e.into()),
        };
        let modified = meta.modified()?;
        if modified < child.spawned_at || modified > until || !meta.is_file() || !io::regular(&meta)
        {
            return Ok((log, None));
        }
        let mut file = packs::open_local(path)?;
        let size = file.metadata()?.len();
        ensure!(file.metadata()?.modified()? == modified, "日志已变化。");
        let offset = previous.start(&mut file, size)?;
        // 崩溃报告的异常通常在开头，滚动日志的故障在末尾。截取后丢弃边缘残行再脱敏。
        let start = if head {
            offset
        } else {
            offset.max(size.saturating_sub(WINDOW))
        };
        let mut bytes = vec![0; (size - start).min(WINDOW) as usize];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut bytes)?;
        let cut_start = start > 0 && {
            file.seek(SeekFrom::Start(start - 1))?;
            let mut last = [0];
            file.read_exact(&mut last)?;
            last[0] != b'\n'
        };
        let cut_end = start + (bytes.len() as u64) < size;
        let lines = complete_lines(&bytes, cut_start, cut_end);
        let content = String::from_utf8_lossy(lines);
        if head {
            for line in content.lines().take(1500) {
                // JVM 摘要之后可能包含启动命令、环境变量及完整线程数据，不需要进入分类器。
                if line.starts_with("Command Line:") || line.starts_with("VM Arguments:") {
                    break;
                }
                child.diagnostic_line(&log, line);
            }
        } else {
            for line in content
                .lines()
                .rev()
                .take(3000)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
            {
                child.diagnostic_line(&log, line);
            }
        }
        // 没有追加输出时不生成空证据；目录或卷不支持稳定文件编号时保留原诊断但禁止稍后重读。
        let document = (size > offset).then(|| Document::capture(path, &file, offset).ok()).flatten();
        Ok((log, document))
    }
}

pub(super) fn complete_lines(mut bytes: &[u8], cut_start: bool, cut_end: bool) -> &[u8] {
    if cut_start {
        bytes = bytes
            .iter()
            .position(|&b| b == b'\n')
            .map_or(&[], |i| &bytes[i + 1..]);
    }
    if cut_end {
        bytes = bytes
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(&[], |i| &bytes[..i]);
    }
    bytes
}

fn exit_cause(status: ExitStatus) -> Cause {
    #[cfg(windows)]
    match status.code().map(|code| code as u32) {
        Some(0xc0000005 | 0xc000001d | 0xc00000fd | 0xc0000409) => Cause::Native,
        Some(0xc0000017 | 0xc000012d) => Cause::NativeMemory,
        _ => Cause::Unknown,
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        match status.signal() {
            Some(libc::SIGSEGV | libc::SIGBUS | libc::SIGILL | libc::SIGABRT) => Cause::Native,
            Some(libc::SIGKILL | libc::SIGTERM) => Cause::Terminated,
            _ => Cause::Unknown,
        }
    }
}

#[cfg(test)]
#[test]
fn drops_partial_records_at_both_edges() {
    assert_eq!(
        complete_lines(b"secret\nerror\npartial", true, true),
        b"error"
    );
    assert!(complete_lines(b"secret", true, false).is_empty());
    assert_eq!(complete_lines(b"full", false, false), b"full");
}

#[cfg(test)]
#[test]
fn isolates_appends_and_rotated_logs() -> Result<()> {
    use std::io::Write;
    // 匿名临时文件不留测试记录。旧错误即使仍在日志开头也不能归到本次追加的输出中。
    let mut log = tempfile::tempfile()?;
    log.write_all(b"old error\n")?;
    let old = log.metadata()?.len();
    let previous = Boundary::Existing(old, fingerprint(&mut log, old)?);
    log.write_all(b"healthy\n")?;
    let size = log.metadata()?.len();
    assert_eq!(previous.start(&mut log, size)?, old);
    // 同一路径写入另一轮内容时，不能误丢新日志前几行。
    log.rewind()?;
    log.write_all(b"new error\n")?;
    assert_eq!(previous.start(&mut log, size)?, 0);
    Ok(())
}

#[cfg(test)]
#[test]
fn exit_status_needs_native_evidence() {
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    #[cfg(windows)]
    use std::os::windows::process::ExitStatusExt;
    #[cfg(windows)]
    let (ordinary, native) = (1, 0xc0000005);
    #[cfg(unix)]
    let (ordinary, native) = (1 << 8, libc::SIGSEGV);
    // 常见退出码 1 没有足够信息判定原因。只有明确的本机崩溃才引导排查运行时和驱动。
    assert_eq!(exit_cause(ExitStatus::from_raw(ordinary)), Cause::Unknown);
    assert_eq!(exit_cause(ExitStatus::from_raw(native)), Cause::Native);
}
