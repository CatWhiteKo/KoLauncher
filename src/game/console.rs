//! 每次游戏启动独占两条输出管道，界面只持有已脱敏的有界内存快照。
//! 读取复用该实例已有的后台等待线程，不创建依赖其他进程关闭写端才能退出的阻塞线程。

mod lan;
mod milestones;

use super::window::GameWindow;
use crate::{account::Player, global::Global, job::Job};
use anyhow::{Context, Result};
use regex::Regex;
use std::{
    borrow::Cow,
    collections::VecDeque,
    io::{self, ErrorKind, PipeReader, PipeWriter, Read},
    process::{Child, Command, ExitStatus},
    sync::{Arc, LazyLock, Mutex, mpsc::Receiver},
    thread,
    time::{Duration, Instant, SystemTime},
};

// 分别限制行数、文本总大小与单条未完成的原始输入，避免大量短行或永远不换行的输出占满内存。
const MAX_LINES: usize = 3_000;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_LINE: usize = 16 * 1024;
const TOO_LONG: &str = "［已省略过长的游戏输出］";
const PRIVATE: &str = "［已隐藏启动参数或会话信息］";

type Line = (u64, bool, Arc<str>);

#[derive(Default)]
struct History {
    // 这里只借用本轮直属 Java 的内核对象，不缓存可被复用的裸 PID；清空日志不改变进程归属。
    #[cfg(windows)]
    diagnostic_java: std::sync::Weak<std::os::windows::io::OwnedHandle>,
    lines: VecDeque<Line>,
    // 每次启动、清空都换一个轻量身份。冻结的视图不必强引用整个旧控制台。
    generation: Arc<()>,
    // 每次进程启动时固定上限，避免后台线程在持锁时读取或写入全局配置。
    limits: Option<(usize, bool)>,
    stopped: bool,
    bytes: usize,
    sequence: u64,
    // 每次启动独享采样快照，界面只读数值，无须重新打开进程。
    usage: Option<(Option<f64>, u64)>,
    // 仅保留本轮游戏渲染线程明确报告的设备，与可清空、截断的可见日志分开存放。
    renderer: Option<Arc<str>>,
    // 当前世界的分享状态独立于可见日志和暂停显示状态，两个输出管道共同更新。
    sharing: lan::Sharing,
    // 只保留一项驻留内存峰值，复用实时监控采样，不增加系统调用。
    peak: Option<u64>,
    measure_launch: bool,
    // 与滚动队列分离，玩家清空或暂停日志不会把已经观察到的耗时重置。
    milestones: Option<milestones::Clock>,
}

/// 仅同一次启动的前台与后台持有同一缓冲区。下一次启动由调用方创建新实例。
#[derive(Clone, Default)]
pub struct Console(Arc<Mutex<History>>);

impl Console {
    /// 供手动诊断使用。等待任务销毁后弱引用失效，旧控制台不能重新发现或附加到其他进程。
    #[cfg(windows)]
    pub(crate) fn diagnostic_java(&self) -> Option<Arc<std::os::windows::io::OwnedHandle>> {
        self.0.lock().expect("日志缓冲区锁异常").diagnostic_java.upgrade()
    }

    /// 诊断包只借用最近的脱敏行。即使用户配置了很大的显示上限也不克隆整份队列。
    pub(crate) fn diagnostic_tail(&self) -> Vec<Line> {
        let history = self.0.lock().expect("日志缓冲区锁异常");
        let mut bytes = 0;
        let mut lines = history.lines.iter().rev().take(3000).take_while(|line| {
            bytes += line.2.len();
            bytes <= 2 * 1024 * 1024
        }).cloned().collect::<Vec<_>>();
        lines.reverse();
        lines
    }

    pub(crate) fn configured(settings: crate::library::preferences::Behavior) -> Self {
        Self(Arc::new(Mutex::new(History {
            limits: Some((settings.console_lines, settings.stop_at_limit)),
            ..History::default()
        })))
    }

    pub(crate) fn track_launch(&self, enabled: bool) {
        self.0.lock().expect("日志缓冲区锁异常").measure_launch = enabled;
    }

    pub(crate) fn game_marks(&self) -> crate::library::activity::GameMarks {
        self.0.lock().expect("日志缓冲区锁异常").milestones.as_ref()
            .map(|clock| clock.marks).unwrap_or_default()
    }

    pub(crate) fn peak(&self) -> Option<u64> {
        self.0.lock().expect("日志缓冲区锁异常").peak
    }

    pub(crate) fn usage(&self) -> Option<(Option<f64>, u64)> {
        self.0.lock().expect("日志缓冲区锁异常").usage
    }

    /// 运行列表仅读取已脱敏的短名称，不扫描历史行，也不从启动偏好或设备列表猜测。
    pub(crate) fn renderer(&self) -> Option<Arc<str>> {
        self.0.lock().expect("日志缓冲区锁异常").renderer.clone()
    }

    /// 仅返回本轮游戏管道确认的局域网分享。切换实例时由调用方选择对应进程的控制台。
    pub(crate) fn shared_port(&self) -> Option<u16> {
        self.0.lock().expect("日志缓冲区锁异常").sharing.port()
    }

    /// 启动器的阶段和错误信息也经过脱敏。每行独立分配序号，便于界面按位置增量滚动。
    pub fn push(&self, line: &str, error: bool) {
        for part in line.split(['\r', '\n']) {
            self.record(part, error, &[], false);
        }
    }

    fn record(&self, line: &str, error: bool, secrets: &[&str], game_output: bool) {
        if line.is_empty() {
            return;
        }
        // 先移除终端控制序列，再匹配凭据，防止彩色格式将一个参数名或令牌拆开。
        static CONTROL: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"\x1b\[[0-?]*[ -/]*[@-~]|[\x00-\x08\x0b-\x1f\x7f\u202a-\u202e\u2066-\u2069]",
            )
            .expect("固定控制字符格式")
        });
        // 模组有时会回显整个参数数组。整行隐藏，避免引号、逗号或空格让敏感值残留在后面。
        static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"(?ix)
                (?:^|[\s"'=:,\[(])(?:--[a-z]|-d[\w.-]+=|-x[a-z:]|-cp\b|-classpath\b|-p\b)
                |(?:access|refresh|id|auth|session)[_\s-]?token
                |\b(?:authorization|bearer|token|password|passwd|xuid|uuid|client[_\s-]?(?:id|secret)|session[_\s-]?id)\b
                |\b(?:jvm|launch(?:er)?|game|command)[_\s-]?(?:line|flags|args|arguments|parameters)\b
                |\bsetting\s+user\s*:|\bxbl3\.0\b|\beyJ[\w-]{10,}\.|[a-z0-9_+-]{96,}
                |\b[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}\b
            "#).expect("固定敏感参数格式")
        });
        let line = if line.len() > MAX_LINE {
            TOO_LONG
        } else {
            line
        };
        let clean = CONTROL.replace_all(line, "");
        let clean = clean.trim_end();
        if clean.is_empty() {
            return;
        }
        let visible =
            if SENSITIVE.is_match(clean) || secrets.iter().any(|value| clean.contains(*value)) {
                PRIVATE
            } else {
                clean
            };

        // 只解析本次子进程管道中已通过脱敏的正文，排除启动器提示和磁盘诊断回放。
        let renderer = if game_output { renderer_name(visible) } else { None };
        // 清理和脱敏都在锁外完成。锁内仅在需要时匹配首轮阶段，不等待游戏或 UI。
        let text: Arc<str> = Arc::from(visible);
        let mut history = self.0.lock().expect("日志缓冲区锁异常");
        // 即使用户设置了到达上限停止显示，稍后才初始化的渲染器仍应更新到运行列表。
        if renderer.is_some() {
            history.renderer = renderer;
        }
        if game_output && let Some(clock) = &mut history.milestones {
            clock.observe(visible);
        }
        // 放宽行数限制的同时仍给异常的大行保留独立内存保护。停止只冻结显示，管道持续排空。
        let (limit, stop) = history.limits.unwrap_or((MAX_LINES, false));
        let bytes = limit
            .saturating_mul(512)
            .clamp(MAX_BYTES, 128 * 1024 * 1024);
        if history.stopped {
            return;
        }
        while history.lines.len() >= limit || history.bytes + text.len() > bytes {
            if stop {
                history.stopped = true;
                return;
            }
            let Some((_, _, removed)) = history.lines.pop_front() else {
                break;
            };
            history.bytes -= removed.len();
        }
        history.sequence += 1;
        let sequence = history.sequence;
        history.bytes += text.len();
        history.lines.push_back((sequence, error, text));
    }

    /// 返回共享文本的快照。界面持有旧快照时，后台仍可继续接收输出并淘汰旧行。
    pub fn lines(&self) -> Vec<(u64, bool, Arc<str>)> {
        self.0
            .lock()
            .expect("日志缓冲区锁异常")
            .lines
            .iter()
            .cloned()
            .collect()
    }

    /// 在同一把锁内取得本轮身份及可见内容，防止清空操作与暂停同时发生。
    pub(crate) fn freeze(&self) -> (Arc<()>, Vec<Line>) {
        let history = self.0.lock().expect("日志缓冲区锁异常");
        (Arc::clone(&history.generation), history.lines.iter().cloned().collect())
    }

    pub(crate) fn owns_snapshot(&self, generation: &Arc<()>) -> bool {
        Arc::ptr_eq(&self.0.lock().expect("日志缓冲区锁异常").generation, generation)
    }

    /// 由实际写入结果区分“已停录”和仅暂停显示，不能用行数猜测字节上限或滚动淘汰状态。
    pub(crate) fn stopped_at_limit(&self) -> bool {
        self.0.lock().expect("日志缓冲区锁异常").stopped
    }

    /// 清空显示内容时保留序号，避免新输出和清空前的记录复用标识。
    pub fn clear(&self) {
        let mut history = self.0.lock().expect("日志缓冲区锁异常");
        history.generation = Arc::new(());
        history.lines.clear();
        history.stopped = false;
        history.bytes = 0;
    }
}

/// 仅接受渲染线程给出的 OpenGL 渲染器字段。显卡枚举、驱动厂商、启动画面和聊天均不作证据。
fn renderer_name(line: &str) -> Option<Arc<str>> {
    // 普通游戏输出不进入正则匹配。兼顾 XML 转换后的前缀和 Fabric、Forge 文本日志的时间及来源。
    if (!line.contains("Renderer") && !line.contains("GL_RENDERER") && !line.contains("[OptiFine] OpenGL:"))
        || line.contains("[CHAT]")
    {
        return None;
    }
    static RENDER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?x)^\s*(?:\[[0-9a-zA-Z:.,\x20/-]{1,32}\]\s*)?
            \[(?:Render\x20thread|Client\x20thread)/INFO\]
            (?:\s+\[[a-zA-Z0-9_./$-]{1,128}\]:|:)?\s*
            (?:\[OptiFine\]\s*)?
            (OpenGL\x20Renderer|GL_RENDERER|OpenGL)\s*[:=]\s*(.{1,192})$",
        ).expect("固定游戏渲染器字段格式")
    });
    let fields = RENDER.captures(line)?;
    let mut name = fields.get(2)?.as_str().trim();
    // OptiFine 在同一行依次打印渲染器、版本和厂商。没有完整分隔符时不能把版本当成型号。
    if &fields[1] == "OpenGL" {
        if !line.contains("[OptiFine] OpenGL:") {
            return None;
        }
        name = name.split_once(", ")?.0.trim();
    }
    // 驱动返回的未知占位、损坏编码和无意义标点不应作为设备名进入 UI。
    if name.contains('\u{fffd}')
        || name.chars().any(char::is_control)
        || !name.chars().any(char::is_alphabetic)
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "unknown" | "null" | "none" | "n/a" | "unavailable" | "未知"
        )
    {
        return None;
    }
    Some(Arc::from(name))
}

/// Mojang 的控制台使用 LegacyXMLLayout，普通模组也可能直接写纯文本。
/// 只识别固定事件包装和 CDATA 边界，不解析用户消息中的标签或加载外部 XML 资源。
fn event_text<'a>(prefix: &mut Option<String>, raw: &'a str) -> Option<Cow<'a, str>> {
    let mut content = raw;
    if let Some((tag, tail)) = raw.trim().split_once('>')
        && tag.starts_with("<log4j:Event ")
    {
        static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"\b(thread|level)="([^"]{1,128})""#).expect("固定日志属性格式")
        });
        let mut thread = "";
        let mut level = "";
        for fields in ATTRIBUTE.captures_iter(tag) {
            let value = fields.get(2)?.as_str();
            if &fields[1] == "thread" {
                thread = value;
            } else {
                level = value;
            }
        }
        // 线程名和级别同正文一起脱敏。未识别的诊断行按原样走普通文本路径。
        if !level.is_empty() {
            *prefix = Some(if thread.is_empty() {
                format!("[{level}] ")
            } else {
                format!("[{thread}/{level}] ")
            });
            // 部分日志实现不在头部标签后换行，余下的正文仍要交给下面的消息处理。
            content = tail;
        }
    }
    // 事件结束标签也可能紧跟消息正文。先取得当前事件的前缀，避免把它带到下一条普通输出中。
    let ending = content.trim_end().strip_suffix("</log4j:Event>");
    let closed = ending.and_then(|_| prefix.take());
    if let Some(header) = closed.as_ref().or(prefix.as_ref()) {
        let content = ending.unwrap_or(content).trim_end();
        let line = content.trim_start();
        // 只给首行附加线程和级别。异常栈的后续行保留原有缩进，不能被 XML 标签挤掉。
        let body = line
            .strip_prefix("<log4j:Message><![CDATA[")
            .or_else(|| line.strip_prefix("<log4j:Throwable><![CDATA["));
        let text = body.unwrap_or(content);
        let text = text
            .strip_suffix("]]></log4j:Message>")
            .or_else(|| text.strip_suffix("]]></log4j:Throwable>"))
            .unwrap_or(text);
        if text.is_empty() {
            return None;
        }
        if body.is_some() {
            return Some(Cow::Owned(format!("{header}{text}")));
        }
        return Some(Cow::Borrowed(text));
    }
    Some(Cow::Borrowed(raw))
}

/// 两个来源各自积累一条未完成的输出。遇到换行才解码，UTF-8 字符或访问令牌可能跨越多次读取。
#[derive(Default)]
struct Pending {
    bytes: Vec<u8>,
    overflow: bool,
    prefix: Option<String>,
    // 两条管道各自维持 XML 事件边界，防止另一条管道的内容被拼进当前事件。
    lan: lan::Input,
}

impl Pending {
    fn feed(&mut self, chunk: &[u8], console: &Console, error: bool, secrets: &[&str]) {
        for &byte in chunk {
            match byte {
                // 兼容 CR、LF 和 CRLF。单独的回车也能及时显示游戏进度，连续分隔符不制造空行。
                b'\r' | b'\n' => self.finish(console, error, secrets),
                _ if self.overflow => {}
                _ if self.bytes.len() == MAX_LINE => {
                    // 不显示截断的前缀或尾部，它们可能恰好是令牌的一部分。
                    self.bytes.clear();
                    self.overflow = true;
                    console.push(TOO_LONG, error);
                }
                _ => self.bytes.push(byte),
            }
        }
    }

    fn finish(&mut self, console: &Console, error: bool, secrets: &[&str]) {
        if !self.bytes.is_empty() {
            // 旧 Java 或本地模组可能输出非 UTF-8 字节。坏字符使用替代符，继续处理后续行。
            let text = String::from_utf8_lossy(&self.bytes);
            // 在展示层展开 XML、抹掉消息与异常栈的区别之前识别。启动器提示和诊断回放不走这里。
            // 只在状态变化时取得锁，解析结果不改变下方的日志内容、脱敏规则和显示顺序。
            if let Some(change) = self.lan.observe(&text) {
                console.0.lock().expect("日志缓冲区锁异常").sharing.apply(change);
            }
            if let Some(line) = event_text(&mut self.prefix, &text) {
                console.record(&line, error, secrets, true);
            }
            self.bytes.clear();
        }
        self.overflow = false;
    }
}

/// 每个管道都只有一个读取者。Unix 只修改读端的状态，Java 写端保留正常的阻塞写入语义。
struct Stream {
    pipe: Option<PipeReader>,
    pending: Pending,
    error: bool,
}

impl Stream {
    fn open(error: bool) -> io::Result<(Self, PipeWriter)> {
        let (reader, writer) = io::pipe()?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let fd = reader.as_raw_fd();
            // SAFETY: fd 由当前作用域的 reader 独占，两个 fcntl 调用期间不会被关闭或复用。
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok((
            Self {
                pipe: Some(reader),
                pending: Pending::default(),
                error,
            },
            writer,
        ))
    }

    fn read_ready(reader: &mut PipeReader, buffer: &mut [u8]) -> io::Result<usize> {
        #[cfg(windows)]
        let buffer = {
            use std::{os::windows::io::AsRawHandle, ptr::null_mut};
            use windows_sys::Win32::System::Pipes::PeekNamedPipe;
            let mut count = 0u32;
            // SAFETY: 持有读句柄的独占借用，只要求返回可读字节数，不提供接收数据的指针。
            let ok = unsafe {
                PeekNamedPipe(
                    reader.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut count,
                    null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            if count == 0 {
                return Err(ErrorKind::WouldBlock.into());
            }
            // 只有本线程读取管道，读取长度不超过已到达的字节数，不会等待下一次写入。
            let size = (count as usize).min(buffer.len());
            &mut buffer[..size]
        };
        reader.read(buffer)
    }

    /// 一轮只读一个数据块。即使一个来源持续写入，另一个来源和进程退出状态也会被及时检查。
    fn drain(&mut self, buffer: &mut [u8], console: &Console, secrets: &[&str]) -> bool {
        let Some(reader) = &mut self.pipe else {
            return false;
        };
        match Self::read_ready(reader, buffer) {
            Ok(0) => {}
            Ok(count) => {
                self.pending
                    .feed(&buffer[..count], console, self.error, secrets);
                return true;
            }
            Err(error)
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) =>
            {
                return false;
            }
            Err(error) if error.kind() == ErrorKind::BrokenPipe => {}
            Err(_) => {
                // 单路出错时关闭对应的读端，仍需继续读取另一条管道并等待真正的游戏进程。
                console.push(
                    if self.error {
                        "游戏错误输出读取中断。"
                    } else {
                        "游戏标准输出读取中断。"
                    },
                    true,
                );
            }
        }
        self.close(console, secrets);
        false
    }

    fn close(&mut self, console: &Console, secrets: &[&str]) {
        self.pipe = None;
        // Java 最后一条诊断信息不一定带换行符。
        self.pending.finish(console, self.error, secrets);
    }
}

/// 每次启动使用独立通道。只有持有 Child 的工作线程能操作进程，界面无需保存 PID。
pub enum Stop {
    Close,
    Force,
}

/// 过滤器只借用当前启动任务中的凭据，不能被界面快照或其他实例持有。
pub struct GameProcess<'a> {
    child: Child,
    // 只持有到窗口或渲染器就绪。中途错误返回时同样由析构逻辑恢复原偏好。
    #[cfg(windows)]
    gpu: Option<super::gpu::Startup>,
    // 日志的文件时间使用系统时钟，不能拿用于结算游戏时长的 Instant 对比。
    pub(crate) spawned_at: SystemTime,
    wrapped: bool,
    window: Option<GameWindow>,
    measure_only: bool,
    streams: [Stream; 2],
    console: Console,
    secrets: Vec<&'a str>,
}

impl<'a> GameProcess<'a> {
    /// 直接复制 Child 持有的真实句柄，不按名称查找进程；包装器绝不登记为游戏。
    #[cfg(windows)]
    pub(crate) fn bind_diagnostic_java(&self) -> io::Result<Option<Arc<std::os::windows::io::OwnedHandle>>> {
        use std::os::windows::io::AsHandle;
        if self.wrapped {
            return Ok(None);
        }
        let handle = Arc::new(self.child.as_handle().try_clone_to_owned()?);
        self.console.0.lock().expect("日志缓冲区锁异常").diagnostic_java = Arc::downgrade(&handle);
        Ok(Some(handle))
    }

    /// 只有直属 Java 的编号才能用于查找本轮 hs_err_pid 日志，不猜测包装器启动的子进程。
    pub(crate) fn java_pid(&self) -> Option<u32> {
        (!self.wrapped).then(|| self.child.id())
    }

    /// 磁盘诊断和控制台使用同一套脱敏规则与本轮信息，凭据始终留在等待进程的线程内。
    pub(crate) fn diagnostic_line(&self, target: &Console, line: &str) {
        target.record(line, false, &self.secrets, false);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn(
        mut command: Command,
        player: &'a Player,
        jvm: &'a [String],
        options: &'a Global,
        legacy_size: Option<(u16, u16)>,
        preferences: crate::settings::GamePreferences<'_>,
        job: &Job,
        console: &Console,
    ) -> Result<Self> {
        // 启动前准备好双管道，创建失败时不存在无人回收的子进程。父进程的写端随 command 释放。
        let (stdout, out) = Stream::open(false).context("无法创建游戏标准输出管道。")?;
        let (stderr, err) = Stream::open(true).context("无法创建游戏错误输出管道。")?;
        let mut secrets: Vec<_> = [
            player.access_token.as_str(),
            player.xuid.as_str(),
            player.account.uuid.as_str(),
            player.account.client_id.as_str(),
        ]
        .into_iter()
        .filter(|value| !value.is_empty())
        .collect();
        // 某些模组会将自定义系统属性的值单独回显。长值和凭据类属性的值也按敏感字段处理。
        for option in jvm {
            if let Some((key, value)) = option.strip_prefix("-D").and_then(|s| s.split_once('='))
                && !value.is_empty()
                && (value.len() >= 8
                    || ["token", "secret", "password", "key"]
                        .iter()
                        .any(|word| key.to_ascii_lowercase().contains(word)))
            {
                secrets.push(value);
            }
        }
        // 自定义变量可能被包装器和模组原样打印。短小的普通开关值不能让所有日志行失去可读性。
        for entry in &options.environment {
            if entry.enabled
                && !entry.value.is_empty()
                && (entry.value.len() >= 8
                    || ["token", "secret", "password", "key", "passwd"]
                        .iter()
                        .any(|word| entry.name.to_ascii_lowercase().contains(word)))
            {
                secrets.push(&entry.value);
            }
        }
        // 包装器可能改用其他 Java，不能将其自身路径登记为游戏程序。普通启动按真实入口协调。
        #[cfg(windows)]
        let mut gpu = if options.wrapper.trim().is_empty() {
            Some(super::gpu::Startup::reserve(
                std::path::Path::new(command.get_program()),
                options.gpu_preference,
                job,
                console,
            )?)
        } else {
            if options.gpu_preference != crate::global::GpuPreference::System {
                console.push("使用包装器时无法确认 Java 入口，未更改 Windows 显卡偏好。", true);
            }
            None
        };
        // 双管道、命令和显卡预约都已就绪。只有赢得最终提交权，才能写入 options.txt。
        job.commit()?;
        job.progress("正在启动", 0, 0);
        // 偏好只包围真正的进程创建。创建失败恢复原文件，成功后即归游戏管理，不能因游戏崩溃而回滚。
        let (spawned_at, child) = preferences.with_spawn(|| {
            // 文件已发布才短暂调整系统显卡偏好，尽量缩短影响同路径其他程序的时间。
            #[cfg(windows)]
            if let Some(startup) = gpu.as_mut()
                && let Err(error) = startup.apply()
            {
                console.push(&format!("未应用 Windows 显卡偏好，沿用系统设置。{error:#}"), true);
            }
            // 不打印命令或参数。包装器和 Java 分别报告本轮实际生效的设置入口。
            let spawned_at = SystemTime::now();
            let child = command.stdout(out).stderr(err).spawn().context(
                if options.wrapper.trim().is_empty() {
                    "无法运行 Java，请检查所选运行时。"
                } else {
                    options.wrapper_error()
                },
            )?;
            // 不把启动器收尾和主线程调度时间混入游戏的相对计时；包装器自身的日志不能代表游戏。
            let started = Instant::now();
            let mut history = console.0.lock().expect("日志缓冲区锁异常");
            if history.measure_launch && options.wrapper.trim().is_empty() {
                history.milestones = Some(milestones::Clock::new(started));
            }
            Ok((spawned_at, child))
        })?;
        // 仅统计时不追踪包装器的后代窗口；无窗口或无权限时最多观察两分钟。
        let control = options.maximize || options.hide_launcher || legacy_size.is_some();
        let measure = console.0.lock().expect("日志缓冲区锁异常").measure_launch && options.wrapper.trim().is_empty();
        // Windows 还要在首次显示游戏窗口时释放 Java 路径，复用现有的窗口识别和轮询节流。
        let observe_gpu = cfg!(windows) && options.wrapper.trim().is_empty();
        let window =
            (control || measure || observe_gpu).then(|| {
                GameWindow::new(
                    child.id(),
                    options.maximize,
                    !options.wrapper.trim().is_empty(),
                    legacy_size,
                )
            });
        Ok(Self {
            child,
            #[cfg(windows)]
            gpu,
            spawned_at,
            wrapped: !options.wrapper.trim().is_empty(),
            window,
            measure_only: !control,
            streams: [stdout, stderr],
            console: console.clone(),
            secrets,
        })
    }

    /// 进程状态与管道 EOF 相互独立。返回值同时记录退出前是否确实向游戏发出了停止请求。
    pub fn wait(
        &mut self,
        requests: Receiver<Stop>,
        mut on_window: impl FnMut(),
        mut on_stop_delay: impl FnMut(Option<String>),
    ) -> io::Result<(ExitStatus, bool)> {
        let mut buffer = [0u8; 8192];
        let mut exited: Option<(ExitStatus, Instant)> = None;
        // 在游戏窗口创建前点击停止时短暂重试。窗口收到消息后只等进程退出，不重复打断存档。
        let mut deadline = None;
        let mut retry = None;
        // 与管道共用等待线程，只有直属 Java 才能可靠地归属到当前实例。
        let mut monitor = super::performance::Monitor::default();
        let observed = Instant::now();
        let mut stopped = false;
        loop {
            // 先确认子进程还在运行。即使两条日志管道已关闭，也不能阻塞在 Child::wait 上漏掉停止请求。
            if exited.is_none() {
                match self.child.try_wait() {
                    Ok(Some(status)) => exited = Some((status, Instant::now())),
                    Ok(None) => {}
                    Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                }
            }
            if exited.is_none() {
                let now = Instant::now();
                if self.measure_only && self.window.is_some() && observed.elapsed() > Duration::from_secs(120) {
                    self.window = None;
                }
                if !self.wrapped
                    && let Some(usage) = monitor.tick(&self.child, now)
                {
                    let mut history = self.console.0.lock().expect("日志缓冲区锁异常");
                    if history.measure_launch {
                        history.peak = history.peak.max(usage.map(|(_,bytes)| bytes));
                    }
                    history.usage = usage;
                }
                match requests.try_recv() {
                    Ok(Stop::Close) => {
                        deadline = Some(now + Duration::from_secs(10));
                        retry = Some(now);
                    }
                    // 包装器可能另起 Java，结束包装器会让游戏脱离管理。只允许确认后结束直属进程。
                    Ok(Stop::Force) if !self.wrapped => match self.child.kill() {
                        Ok(()) => {
                            stopped = true;
                            self.console.push("已请求强制结束游戏进程", false);
                        }
                        Err(error) => on_stop_delay(Some(format!("强制结束游戏失败，{error}"))),
                    },
                    _ => {}
                }
                if retry.is_some_and(|at| now >= at) {
                    match super::window::request_close(self.child.id(), self.wrapped) {
                        Ok(true) => {
                            stopped = true;
                            retry = None;
                            self.console.push("已请求游戏退出，正在等待进程结束", false);
                        }
                        Ok(false) => retry = Some(now + Duration::from_millis(250)),
                        Err(error) => {
                            retry = None;
                            deadline = None;
                            on_stop_delay(Some(format!("无法发送游戏关闭请求，{error}")));
                        }
                    }
                }
                // 超时只通知界面开放下一步操作，绝不自动强杀正在保存世界的游戏。
                if deadline.is_some_and(|at| now >= at) {
                    deadline = None;
                    retry = None;
                    on_stop_delay(None);
                }
            }
            // 以窗口实际出现为准，只通知一次。即使游戏关闭了两条日志管道，也继续观察其窗口。
            if exited.is_none()
                && deadline.is_none()
                && !stopped
                && self.window.as_mut().is_some_and(GameWindow::poll)
            {
                self.window = None;
                on_window();
            }
            let mut active = false;
            for stream in &mut self.streams {
                active |= stream.drain(&mut buffer, &self.console, &self.secrets);
            }
            // 最早在窗口出现或渲染器上报时还原。无可见窗口时沿用两分钟观察上限，退出时立即释放。
            #[cfg(windows)]
            if self.gpu.is_some()
                && (exited.is_some()
                    || self.window.is_none()
                    || observed.elapsed() >= Duration::from_secs(120)
                    || (active && self.console.renderer().is_some()))
            {
                self.gpu = None;
            }
            if let Some((status, when)) = exited {
                if !active || when.elapsed() >= Duration::from_millis(250) {
                    for stream in &mut self.streams {
                        stream.close(&self.console, &self.secrets);
                    }
                    return Ok((status, stopped));
                }
            }
            if !active {
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_console_masks_split_credentials_and_preserves_diagnostics() -> io::Result<()> {
        use std::io::Write;
        // 仅使用匿名管道，不启动游戏或创建文件。即使写端还存活，未到达下一行时也不能阻塞后台轮询。
        let console = Console::default();
        let other = Console::default();
        let (mut stream, mut writer) = Stream::open(false)?;
        let mut buffer = [0u8; 8];
        let secrets = ["test_marker"];
        writer.write_all(
            concat!(
                "<log4j:Event level=\"INFO\" thread=\"Render thread\">\r\n",
                "  <log4j:Message><![CDATA[游戏已就绪]]></log4j:Message>\n</log4j:Event>\n",
                "prefix test_\x1b[32mmarker suffix\n--accessToken value\n",
                "last"
            )
            .as_bytes(),
        )?;
        while stream.drain(&mut buffer, &console, &secrets) {}
        stream.close(&console, &secrets);
        // 最后一行没有换行符，输出错误字节及超长行也不能打断之后的普通日志。
        let mut stderr = Pending::default();
        stderr.feed(b"bad\xff\n", &console, true, &secrets);
        stderr.feed(&vec![b'x'; MAX_LINE + 1], &console, true, &secrets);
        stderr.feed(b"tail\rnext\n", &console, true, &secrets);
        let rows = console.lines();
        assert_eq!(rows.len(), 7);
        assert_eq!(&*rows[0].2, "[Render thread/INFO] 游戏已就绪");
        assert_eq!(&*rows[1].2, PRIVATE);
        assert_eq!(&*rows[2].2, PRIVATE);
        assert_eq!(&*rows[3].2, "last");
        assert!(rows[4].1 && rows[4].2.contains('\u{fffd}'));
        assert_eq!(&*rows[5].2, TOO_LONG);
        assert_eq!(&*rows[6].2, "next");
        // 快照和旧序号均不能因清空而失效，其他实例不应收到本轮输出。
        console.clone().clear();
        console.push("new", false);
        let fresh = console.lines();
        assert!(other.lines().is_empty() && fresh.len() == 1 && fresh[0].0 > rows[6].0);
        Ok(())
    }
}
