//! 独立服务端进程。只对用户选择的 JAR 执行 java -jar，EULA 由用户在服务端目录自行确认。
use super::*;
use std::{
    io::{Read, Write},
    process::{Child, Stdio},
    sync::mpsc::{SyncSender, sync_channel},
    time::Instant,
};
use zip::{ZipWriter, write::SimpleFileOptions};

#[derive(Default)]
pub(super) struct Panel {
    jar: Option<PathBuf>,
    java: Option<PathBuf>,
    process: Option<Running>,
    console: game::Console,
    input: String,
    backup: Option<Task<PathBuf>>,
    copy: Option<PathBuf>,
    force: bool,
}
struct Running {
    child: Child,
    tx: SyncSender<String>,
    started: Instant,
    stopping: bool,
}
/// 将 stdout、stderr 持续排空，单行截断在固定长度，复用现有内存日志的脱敏和容量限制。
fn capture(mut source: impl Read + Send + 'static, console: game::Console, error: bool) {
    std::thread::spawn(move || {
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
                console.push(&String::from_utf8_lossy(&line), error);
                break;
            }
            for &byte in &buf[..n] {
                if byte == b'\n' || byte == b'\r' {
                    if !line.is_empty() {
                        console.push(&String::from_utf8_lossy(&line), error);
                        line.clear();
                    }
                } else if line.len() < 16384 {
                    line.push(byte);
                }
            }
        }
    });
}
fn launch(jar: &Path, java: &Path, console: &game::Console) -> Result<Running> {
    let folder = jar.parent().context("找不到服务端目录。")?;
    let _guard = identify_directory(folder)?;
    ensure!(
        jar.is_absolute()
            && jar
                .extension()
                .is_some_and(|v| v.eq_ignore_ascii_case("jar"))
            && saves::exists(jar, false)?,
        "请选择服务端 JAR。"
    );
    ensure!(
        java.is_absolute() && java.is_file(),
        "请选择 Java 可执行文件。"
    );
    // 禁用 shell 和继承的命令行参数。进程退出前保留写端，以正常 stop 完成世界保存。
    let mut child = io::java_command(java)
        .current_dir(folder)
        .arg("-jar")
        .arg(jar)
        .arg("nogui")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("无法启动本地服务端。")?;
    let mut stdin = child.stdin.take().context("服务端没有输入管道。")?;
    capture(
        child.stdout.take().context("服务端没有输出管道。")?,
        console.clone(),
        false,
    );
    capture(
        child.stderr.take().context("服务端没有错误管道。")?,
        console.clone(),
        true,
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
        child,
        tx,
        started: Instant::now(),
        stopping: false,
    })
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
    // 只接受已停服目录的普通文件。忽略可再生的日志、缓存与世界会话锁。
    let walk = walkdir::WalkDir::new(root)
        .follow_root_links(false)
        .min_depth(1)
        .into_iter()
        .filter_entry(|entry| {
            !(entry.depth() == 1
                && matches!(
                    entry.file_name().to_str(),
                    Some("logs" | "cache" | "crash-reports")
                ))
        });
    for entry in walk {
        job.check()?;
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        ensure!(
            io::regular(&meta) && (meta.is_file() || meta.is_dir()),
            "不备份包含链接的服务端目录。"
        );
        if meta.is_dir() || entry.file_name() == "session.lock" {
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
impl Panel {
    pub(super) fn running(&self) -> bool {
        self.process.is_some()
    }
    pub(super) fn job(&self) -> Option<&Job> {
        self.backup.as_ref().map(|task| &task.job)
    }
    pub(super) fn poll(&mut self, ctx: &Context) -> Result<()> {
        if let Some(result) = Task::take(&mut self.backup) {
            self.copy = Some(result?);
        }
        if let Some(process) = &mut self.process {
            if let Some(status) = process.child.try_wait()? {
                self.console.push(
                    &format!("{}  {status}", t("服务端已退出", "Server exited")),
                    !status.success(),
                );
                self.process = None;
                self.input.clear();
                self.force = false;
            } else {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }
        Ok(())
    }
    pub(super) fn show(&mut self, ui: &mut Ui, lib: &Library) -> Result<()> {
        let idle = self.process.is_none() && self.backup.is_none();
        ui.add_enabled_ui(idle, |ui| {
            ui.horizontal(|ui| {
                if icon(
                    ui,
                    "server",
                    t("选择可信的服务端 JAR", "Select a trusted server JAR"),
                )
                .clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("JAR", &["jar"])
                        .pick_file()
                {
                    self.jar = Some(path);
                    self.copy = None;
                    self.console = game::Console::configured(lib.behavior());
                }
                clipped(
                    ui,
                    &self
                        .jar
                        .as_deref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| t("选择服务端 JAR", "Select server JAR").into()),
                );
            });
            ui.horizontal(|ui| {
                if icon(
                    ui,
                    "java",
                    t("选择 Java 可执行文件", "Choose Java executable"),
                )
                .clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_file()
                {
                    self.java = Some(path);
                }
                if self.java.is_some()
                    && icon(ui, "reset", t("使用全局 Java", "Use global Java")).clicked()
                {
                    self.java = None;
                }
                let selected = self.java.as_deref().or_else(|| lib.choice(""));
                clipped(
                    ui,
                    &selected
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| {
                            t("选择 Java 可执行文件", "Choose Java executable").into()
                        }),
                );
            });
        });
        if let Some(task) = &self.backup {
            working(ui, task);
            return Ok(());
        }
        if let Some(path) = &self.copy {
            clipped(ui, &path.display().to_string());
        }
        if let Some(process) = &mut self.process {
            ui.horizontal_wrapped(|ui| -> Result<()> {
                ui.colored_label(
                    MINT,
                    format!(
                        "PID {}   ·   {} s",
                        process.child.id(),
                        process.started.elapsed().as_secs()
                    ),
                );
                if !process.stopping
                    && icon(ui, "stop", t("正常停服并保存世界", "Stop and save worlds")).clicked()
                {
                    process.stopping = true;
                    process
                        .tx
                        .try_send("stop".into())
                        .map_err(|_| anyhow::anyhow!("停服请求发送失败。"))?;
                }
                if process.stopping {
                    if !self.force && icon(ui, "exit", t("强制结束…", "Force stop…")).clicked()
                    {
                        self.force = true;
                    }
                    if self.force {
                        ui.colored_label(
                            ERROR,
                            t("强制结束可能损坏世界。", "Force stop may corrupt worlds."),
                        );
                        if button(ui, "stop", t("强制结束", "Force stop"), false).clicked() {
                            process.child.kill()?;
                            self.force = false;
                        }
                        if icon(ui, "close", t("取消", "Cancel")).clicked() {
                            self.force = false;
                        }
                    }
                }
                Ok(())
            })
            .inner?;
        } else {
            hint(
                ui,
                t(
                    "请仅运行可信 JAR。首次启动后请自行阅读目录中的 EULA。备份包含服务端配置及玩家数据。",
                    "Run trusted JARs only. Review the EULA in the server folder after first launch. Backups include settings and player data.",
                ),
            );
            if let Some(jar) = &self.jar
                && let Some(folder) = jar.parent()
            {
                ui.horizontal_wrapped(|ui| -> Result<()> {
                    if button(ui, "play", t("启动服务端", "Start server"), true).clicked() {
                        let java = self
                            .java
                            .as_deref()
                            .or_else(|| lib.choice(""))
                            .context("请选择 Java 可执行文件。")?;
                        self.console = game::Console::configured(lib.behavior());
                        self.process = Some(launch(jar, java, &self.console)?);
                    } else if icon(ui, "folder", t("打开服务端目录", "Open folder")).clicked()
                    {
                        open::that(folder)?;
                    } else if icon(ui, "history", t("备份到…", "Back up to…")).clicked()
                        && let Some(target) = rfd::FileDialog::new().pick_folder()
                    {
                        let root = folder.to_owned();
                        self.copy = None;
                        self.backup = Some(Task::start(
                            ui.ctx(),
                            t("备份服务端", "Backing up server"),
                            move |job| backup(&root, &target, job),
                        ));
                    }
                    Ok(())
                })
                .inner?;
            }
        }
        let lines = self.console.lines();
        if !lines.is_empty() || self.process.is_some() {
            Frame::new()
                .fill(BG)
                .corner_radius(CORNER_RADIUS)
                .inner_margin(8)
                .show(ui, |ui| {
                    ScrollArea::vertical()
                        .id_salt("server-output")
                        .max_height(165.)
                        .stick_to_bottom(true)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (_, error, line) in lines {
                                ui.add(
                                    Label::new(RichText::new(line.as_ref()).color(if error {
                                        ERROR
                                    } else {
                                        TEXT
                                    }))
                                    .wrap()
                                    .selectable(true),
                                );
                            }
                        });
                });
        }
        if let Some(process) = &mut self.process
            && !process.stopping
        {
            let entry = ui.add(
                TextEdit::singleline(&mut self.input)
                    .desired_width(f32::INFINITY)
                    .char_limit(2048)
                    .hint_text(t(
                        "控制台命令，按 Enter 发送",
                        "Console command · Enter to send",
                    )),
            );
            if entry.lost_focus()
                && ui.input(|i| i.key_pressed(Key::Enter))
                && !self.input.trim().is_empty()
            {
                ensure!(
                    !self.input.contains(['\n', '\r', '\0']),
                    "一次只能执行一条命令。"
                );
                process
                    .tx
                    .try_send(self.input.trim().to_owned())
                    .map_err(|_| anyhow::anyhow!("服务端未接收命令。"))?;
                self.input.clear();
                entry.request_focus();
            }
        }
        Ok(())
    }
}
