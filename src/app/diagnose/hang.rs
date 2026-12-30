//! 仅在玩家主动请求时向本轮 Java 询问线程状态。原始转储不落盘，也不进入游戏控制台。
use super::{signature, text};
#[cfg(windows)]
use crate::{job::Job, library::Instance};
#[cfg(windows)]
use anyhow::{Result, ensure};
#[cfg(windows)]
use std::{path::PathBuf, time::Duration};

// 分开保留每轮的线程和栈，既能回看单次结果，又能区分持续阻塞和偶然经过同一个方法。
const SAMPLES: usize = 3;
const MAX_THREADS: usize = 512;
const MAX_FRAMES: usize = 16;

#[derive(Default)]
struct Snapshot {
    deadlock: bool,
    limited: bool,
    threads: Vec<Thread>,
}

#[derive(Default)]
struct Thread {
    number: u64,
    role: &'static str,
    state: &'static str,
    frames: Vec<String>,
}

impl Snapshot {
    fn parse(raw: &str) -> Self {
        let mut snapshot = Self::default();
        let mut current: Option<usize> = None;
        for row in raw.lines() {
            let line = row.trim();
            // 死锁必须有 JVM 明确报告。长时间 WAITING、空闲线程池和高 CPU 都不是死锁证据。
            if line == "Found one Java-level deadlock:"
                || line.starts_with("Found ")
                    && line.ends_with(" deadlocks.")
                    && line
                        .split_whitespace()
                        .nth(1)
                        .and_then(|n| n.parse::<u32>().ok())
                        .is_some_and(|n| n > 0)
            {
                snapshot.deadlock = true;
                current = None;
                continue;
            }
            if let Some(header) = line.strip_prefix('"') {
                // 按 Java 线程编号对照，不能拿同名线程互相匹配；非标准线程名可能含玩家资料。
                current = None;
                let Some((name, rest)) = header.rsplit_once("\" #") else {
                    continue;
                };
                let Some(number) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse::<u64>().ok())
                else {
                    continue;
                };
                if snapshot.threads.len() >= MAX_THREADS {
                    snapshot.limited = true;
                    continue;
                }
                let role = match name {
                    "Render thread" => "Render thread",
                    "Server thread" => "Server thread",
                    "Client thread" => "Client thread",
                    "main" => "main",
                    _ => "Thread",
                };
                snapshot.threads.push(Thread {
                    number,
                    role,
                    ..Default::default()
                });
                current = Some(snapshot.threads.len() - 1);
                continue;
            }
            let Some(index) = current else { continue };
            let thread = &mut snapshot.threads[index];
            if let Some(rest) = line.strip_prefix("java.lang.Thread.State: ") {
                thread.state = match rest.split_whitespace().next() {
                    Some("RUNNABLE") => "RUNNABLE",
                    Some("BLOCKED") => "BLOCKED",
                    Some("WAITING") => "WAITING",
                    Some("TIMED_WAITING") => "TIMED_WAITING",
                    Some("NEW") => "NEW",
                    Some("TERMINATED") => "TERMINATED",
                    _ => "",
                };
            } else if thread.frames.len() < MAX_FRAMES
                && let Some(frame) = signature::frame(line)
            {
                // 只取限定格式的类名和方法名；锁对象地址、文件路径和其他 JVM 段落一律丢弃。
                thread.frames.push(frame.to_owned());
            }
        }
        snapshot.threads.retain(|thread| !thread.state.is_empty());
        snapshot.threads.sort_by_key(|thread| {
            (
                thread.role == "Thread",
                thread.state != "BLOCKED",
                thread.number,
            )
        });
        snapshot
    }
}

fn persistent(samples: &[Snapshot], thread: &Thread) -> bool {
    // 只有三次均存在且栈顶连续一致才标记；仅关注阻塞线程和游戏主线程，避免空闲工作线程淹没结果。
    samples.len() == SAMPLES
        && (thread.state == "BLOCKED" || thread.role != "Thread")
        && !thread.frames.is_empty()
        && samples.iter().all(|snapshot| {
            snapshot.threads.iter().any(|other| {
                thread.number == other.number
                    && thread.role == other.role
                    && thread.state == other.state
                    && thread.frames.iter().take(4).eq(other.frames.iter().take(4))
            })
        })
}

fn summary(samples: &[Snapshot]) -> Vec<String> {
    let mut rows = Vec::new();
    if samples.iter().any(|sample| sample.deadlock) {
        rows.push(
            text(
                "JVM 报告了 Java 级死锁。",
                "The JVM reported a Java-level deadlock.",
            )
            .into(),
        );
    }
    if samples.iter().any(|sample| sample.limited) {
        rows.push(
            text(
                "线程过多，每轮仅保留前 512 个。",
                "Limited to the first 512 threads per sample.",
            )
            .into(),
        );
    }
    if let Some(last) = samples.last() {
        let repeated: Vec<_> = last
            .threads
            .iter()
            .filter(|thread| persistent(samples, thread))
            .collect();
        if repeated.is_empty() {
            rows.push(
                text(
                    "未发现连续三次栈顶相同的主线程或阻塞线程。",
                    "No matching main or blocked stack across all three samples.",
                )
                .into(),
            );
        } else {
            rows.push(
                text(
                    "三次栈顶相同 · 仅为线索，不能单独证明卡死",
                    "Same stack in all three samples · not proof of a hang",
                )
                .into(),
            );
            for thread in repeated {
                rows.push(format!(
                    "{} #{} · {} · {}",
                    thread.role, thread.number, thread.state, thread.frames[0]
                ));
            }
        }
    }
    // 结果可逐次展开核对，保留受限的完整调用链而非只给出一句推断。
    for (index, snapshot) in samples.iter().enumerate() {
        rows.push(String::new());
        rows.push(format!(
            "{} {}  ·  {} {}",
            text("快照", "Sample"),
            index + 1,
            snapshot.threads.len(),
            text("个线程", "threads")
        ));
        for thread in &snapshot.threads {
            rows.push(format!(
                "{} #{}  {}",
                thread.role, thread.number, thread.state
            ));
            rows.extend(thread.frames.iter().map(|method| format!("    {method}")));
        }
    }
    rows
}

// 只有支持持有真实进程身份的平台才提供采集。绝不回退到遍历 Java 进程或请求用户输入 PID。
#[cfg(windows)]
pub(super) struct Target {
    process: std::sync::Arc<std::os::windows::io::OwnedHandle>,
    java: PathBuf,
}

#[cfg(windows)]
impl Target {
    pub(super) fn managed(console: &crate::game::Console, java: PathBuf) -> Option<Self> {
        Some(Self {
            process: console.diagnostic_java()?,
            java,
        })
    }

    fn pid(&self) -> Result<u32> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::{
            Foundation::WAIT_TIMEOUT,
            System::Threading::{GetProcessId, WaitForSingleObject},
        };
        // SAFETY: 本次采集持有从受管 Child 复制的句柄，直至所有辅助进程退出；只查询，不终止游戏。
        let handle = self.process.as_raw_handle();
        let (pid, state) = unsafe { (GetProcessId(handle), WaitForSingleObject(handle, 0)) };
        ensure!(
            pid != 0 && state == WAIT_TIMEOUT,
            "{}",
            text(
                "本轮 Java 已结束或无法核对。",
                "This Java process has ended or cannot be verified."
            )
        );
        Ok(pid)
    }

    fn tool(&self) -> Result<(PathBuf, std::fs::File, std::fs::File)> {
        use crate::{io::physical::file_id, packs};
        use std::{
            ffi::OsString,
            os::windows::{ffi::OsStringExt, io::AsRawHandle},
        };
        use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;
        self.pid()?;
        // 只信任内核返回的实际可执行文件，并与本次选中的 Java 文件身份相互核对。
        let mut path = [0u16; 32768];
        let mut size = path.len() as u32;
        // SAFETY: 缓冲区长度以 UTF-16 单元给出，进程句柄在本函数内一直有效。
        let ok = unsafe {
            QueryFullProcessImageNameW(
                self.process.as_raw_handle(),
                0,
                path.as_mut_ptr(),
                &mut size,
            )
        };
        ensure!(
            ok != 0 && size as usize <= path.len(),
            "{}",
            text("无法确认 Java 程序。", "Cannot verify the Java executable.")
        );
        let java = PathBuf::from(OsString::from_wide(&path[..size as usize]));
        let bin = java
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Invalid Java directory"))?;
        packs::check_local(bin)?;
        ensure!(
            java.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("java.exe")
                    || name.eq_ignore_ascii_case("javaw.exe"))
                && file_id(&packs::open_local(&java)?)?
                    == file_id(&packs::open_local(&self.java)?)?,
            "{}",
            text(
                "游戏与指定 Java 不匹配。",
                "The running JVM does not match this launch."
            )
        );
        // 仅使用同一套 JDK 的 jcmd，拒绝 PATH、工作目录以及实例自带的替代脚本。
        let (directory, _) = crate::library::identify_directory(bin)?;
        let tool = bin.join("jcmd.exe");
        let file = packs::open_local(&tool).map_err(|_| {
            anyhow::anyhow!(
                "{}",
                text(
                    "本轮 Java 没有可验证的同目录 jcmd.exe，请改用完整 JDK 后重新启动游戏。",
                    "No verified jcmd.exe beside this Java. Relaunch the game with a full JDK."
                )
            )
        })?;
        Ok((tool, directory, file))
    }

    pub(super) fn collect(
        &self,
        item: &Instance,
        root: &std::path::Path,
        job: &Job,
    ) -> Result<Vec<String>> {
        job.check()?;
        let (tool, _directory, file) = self.tool()?;
        let tool_id = crate::io::physical::file_id(&file)?;
        let mut samples = Vec::with_capacity(SAMPLES);
        for index in 0..SAMPLES {
            // 在快照之间留出观察间隔；每 40 ms 检查取消和进程存活，不占用游戏等待线程。
            if index != 0 {
                for _ in 0..25 {
                    job.check()?;
                    self.pid()?;
                    std::thread::sleep(Duration::from_millis(40));
                }
            }
            let _guard = item.cover_guard()?;
            ensure!(
                item.read_target(root)? == *item,
                "{}",
                text("实例已变化。", "The instance changed.")
            );
            // 即使安装目录的祖先发生变动也不从旧路径执行新文件；原工具句柄持续阻止修改和改名。
            ensure!(
                crate::io::physical::file_id(&crate::packs::open_local(&tool)?)? == tool_id,
                "{}",
                text(
                    "诊断工具已变化，停止采集。",
                    "The diagnostic tool changed. Sampling stopped."
                )
            );
            job.progress(
                text("采集 Java 线程快照", "Sampling Java threads"),
                index,
                SAMPLES,
            );
            let sample = self.sample(&tool, job)?;
            ensure!(
                !sample.threads.is_empty(),
                "{}",
                text(
                    "JVM 未返回可识别的线程状态。",
                    "No supported Java thread states were found."
                )
            );
            samples.push(sample);
        }
        job.check()?;
        let _guard = item.cover_guard()?;
        ensure!(
            item.read_target(root)? == *item,
            "{}",
            text("实例已变化。", "The instance changed.")
        );
        Ok(summary(&samples))
    }

    fn sample(&self, tool: &std::path::Path, job: &Job) -> Result<Snapshot> {
        use std::{io::Read, os::windows::io::AsRawHandle, process::Stdio, time::Instant};
        use windows_sys::Win32::{Foundation::ERROR_BROKEN_PIPE, System::Pipes::PeekNamedPipe};
        job.check()?;
        let pid = self.pid()?;
        // 固定子命令，不透传任何游戏参数、日志字段或用户输入；只收标准输出，错误不回显路径。
        let mut probe = Probe(
            crate::io::java_command(tool)
                .current_dir(tool.parent().expect("已验证 JDK 目录"))
                .args([pid.to_string(), "Thread.print".to_owned()])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()?,
        );
        let mut output = probe.0.stdout.take().expect("已请求独立输出管道");
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 8192];
        let start = Instant::now();
        loop {
            job.check()?;
            self.pid()?;
            ensure!(
                start.elapsed() < Duration::from_secs(6),
                "{}",
                text(
                    "JVM 未及时响应，已停止采集。",
                    "The JVM did not respond in time. Sampling stopped."
                )
            );
            let mut available = 0;
            // SAFETY: 只探测本任务独占的只读管道，随后最多读取已就绪的字节，避免阻塞取消。
            let ready = unsafe {
                PeekNamedPipe(
                    output.as_raw_handle(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    &mut available,
                    std::ptr::null_mut(),
                )
            };
            if ready == 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_BROKEN_PIPE as i32) {
                    return Err(error.into());
                }
            }
            if available > 0 {
                let count = buffer.len().min(available as usize);
                let read = output.read(&mut buffer[..count])?;
                ensure!(
                    bytes.len() + read <= 2 * 1024 * 1024,
                    "{}",
                    text(
                        "线程快照超过 2 MiB，已停止采集。",
                        "The thread dump exceeded 2 MiB."
                    )
                );
                bytes.extend_from_slice(&buffer[..read]);
                continue;
            }
            if let Some(status) = probe.0.try_wait()? {
                ensure!(
                    status.success(),
                    "{}",
                    text(
                        "JVM 不允许附加或线程快照失败。",
                        "JVM attach is disabled or the thread dump failed."
                    )
                );
                if ready == 0 {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        // 输出必须由该 PID 的单目标命令返回，进程退出后不采用任何迟到结果。
        self.pid()?;
        let raw = String::from_utf8_lossy(&bytes);
        ensure!(
            raw.lines()
                .next()
                .is_some_and(|header| header.trim() == format!("{pid}:")),
            "{}",
            text(
                "快照进程身份不符，已丢弃。",
                "Discarded a snapshot with an unexpected process ID."
            )
        );
        Ok(Snapshot::parse(&raw))
    }
}

// 该类型只包装上方新建的 jcmd，不持有 Java 的 Child。所有取消、超时和超限分支统一回收辅助工具。
#[cfg(windows)]
struct Probe(std::process::Child);

#[cfg(windows)]
impl Drop for Probe {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            if let Err(error) = self.0.kill() {
                eprintln!("无法回收诊断辅助进程，{error}");
            } else if let Err(error) = self.0.wait() {
                eprintln!("等待诊断辅助进程退出失败，{error}");
            }
        }
    }
}

#[cfg(test)]
#[test]
fn hang_requires_same_java_thread_and_drops_private_names() {
    // 同名线程不能替代原编号。只有 JVM 的死锁报告而不是 BLOCKED 状态能确认死锁。
    let sample = |id| {
        Snapshot::parse(&format!(
            "\"private-player\" #{id} prio=5\n java.lang.Thread.State: BLOCKED (on object monitor)\n at demo.Lock.enter(Lock.java:42)\n"
        ))
    };
    let mut samples = vec![sample(7), sample(7), sample(9)];
    assert!(!persistent(&samples, &samples[0].threads[0]));
    samples[2] = sample(7);
    assert!(persistent(&samples, &samples[0].threads[0]));
    assert!(!summary(&samples).join("\n").contains("private-player"));
    assert!(!samples[0].deadlock);
    assert!(Snapshot::parse("Found one Java-level deadlock:\n").deadlock);
}
