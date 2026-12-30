//! 诊断包采用正向白名单：先生成可逐行复核的纯文本内存快照，再只压缩已选中的这些行。
use super::{
    documents::{self, Document, Sources},
    ledger::{Environment, Event},
    signature, text,
};
use crate::{
    game::Console,
    io::{self, physical::file_id},
    job::Job,
    library::{self, DirectoryId, Instance, identify_directory},
    packs,
};
use anyhow::{Context as _, Result, ensure};
use regex::Regex;
use std::{
    fs::{self, File},
    io::{ErrorKind, Seek, Write},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};
use zip::{ZipWriter, write::SimpleFileOptions};

#[derive(Clone)]
pub(super) struct Part {
    pub name: &'static str,
    pub label: &'static str,
    pub rows: Arc<Vec<String>>,
    pub included: bool,
}

#[derive(Clone)]
pub(super) struct Preview {
    pub parts: Vec<Part>,
    pub notes: Vec<String>,
    game: DirectoryId,
}

// 实时日志绑定本轮控制台；崩溃弹窗绑定退出时的文件身份；归档则明确选取磁盘文件。
pub(super) enum Origin {
    Crash(Event, Sources, Option<Console>),
    Live(String, Console),
    Archive(Option<Document>),
}

fn sensitive(line: &str) -> bool {
    static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)
        (?:access|refresh|auth|session|id)?[_ -]?token|bearer\b|password|passwd|secret|api[_-]?key
        |client[_-]?id|authorization|uuid|xuid|\buser(?:name)?\b|\[chat\]|<chat>|chat\s*:
        |[a-z]:[\\/]|\\\\|://|/users/|/home/|[\w.+-]+@[\w.-]+
        |\b(?:\d{1,3}\.){3}\d{1,3}\b
        |[a-z0-9_-]{48,}|(?:^|\s)(?:-D\w|--\w)
    ",
        )
        .expect("固定诊断隐私规则")
    });
    line.len() > 4096 || signature::private_id(line) || PRIVATE.is_match(line)
}

fn event_row(line: &str) -> Option<String> {
    // 不用“替换几个字段后原样输出”的方式处理聊天、坐标、玩家名、异常消息或模组自定义数据。
    if sensitive(line) {
        return None;
    }
    if let Some(method) = signature::frame(line) {
        return Some(format!("    at {method}"));
    }
    if let Some(error) = signature::exception(line) {
        let prefix = if line.trim_start().starts_with("Caused by: ") {
            "Caused by: "
        } else {
            ""
        };
        return Some(format!("{prefix}{error}"));
    }
    // 日志正文只允许固定事件、已知故障片段和数字计数；保留顺序与时间而不导出自由输入。
    static EVENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?ix)
        (?x:\b(?:loading\s+minecraft\s+[0-9.]{1,24}|load(?:ed|ing)\s+\d{1,7}\s+(?:mods|recipes|advancements)
        |starting\s+integrated\s+minecraft\s+server|reloading\s+resourcemanager|preparing\s+spawn\s+area
        |stopping\s+server|saving\s+(?:worlds|chunks)|connecting\s+to|connection\s+(?:timed\s+out|refused|reset)
        |failed\s+to\s+(?:load|start|connect|initialize)|mixin\s+(?:apply|injection)\s+failed|incompatible\s+mods?
        |duplicate\s+mods?|missing\s+(?:mandatory\s+)?dependency|java\s+heap\s+space|gc\s+overhead\s+limit\s+exceeded
        |could\s+not\s+reserve\s+enough\s+space|unable\s+to\s+create\s+native\s+thread|no\s+space\s+left\s+on\s+device
        |glfw\s+error\s+\d{1,7}|exception_access_violation|sigsegv|sigbus|sigill|sigabrt|problematic\s+frame)\b)"
    ).expect("固定诊断事件格式")
    });
    static LEVEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:^|\[|/|\s)(INFO|WARN|ERROR|FATAL|DEBUG)(?:\]|:|\s)")
            .expect("固定日志级别格式")
    });
    static CLOCK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b\d{2}:\d{2}:\d{2}\b").expect("固定日志时间格式"));
    let event = EVENT.find(line).map(|part| {
        part.as_str()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    });
    let level = LEVEL
        .captures(line)
        .and_then(|parts| parts.get(1))
        .map(|part| part.as_str().to_ascii_uppercase());
    if event.is_none() && !matches!(level.as_deref(), Some("WARN" | "ERROR" | "FATAL")) {
        return None;
    }
    let time = CLOCK.find(line).map(|part| part.as_str());
    Some(
        [
            time,
            level.as_deref(),
            Some(event.as_deref().unwrap_or("[redacted]")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" "),
    )
}

fn log_rows(log: &Console, job: &Job) -> Result<Vec<String>> {
    let mut rows = Vec::new();
    for (_, _, line) in log.diagnostic_tail() {
        job.check()?;
        if let Some(value) = event_row(&line) {
            rows.push(value);
        }
    }
    Ok(rows)
}

fn environment(info: &Environment, event: Option<&Event>) -> Vec<String> {
    // 不读取系统环境变量、账号、用户目录、实例名、完整启动命令或服务器列表。
    let mut rows = vec![
        format!("KoLauncher {}", env!("CARGO_PKG_VERSION")),
        format!(
            "Platform: {} / {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    ];
    for (label, value) in [
        ("Minecraft", &info.game),
        ("Loader", &info.loader),
        ("Java", &info.java),
    ] {
        if !value.is_empty() && !sensitive(value) {
            rows.push(format!("{label}: {value}"));
        }
    }
    if let Some(heap) = info.heap {
        rows.push(format!("Maximum heap: {heap} MiB"));
    }
    if let Some(event) = event {
        if let Some(code) = event.code {
            rows.push(format!("Exit code: {code}"));
        }
        if let Some(signature) = &event.signature {
            rows.push(format!("Crash signature: {}", signature.short()));
        }
    }
    rows
}

/// 手动预览时只读取第一层普通 JAR 的顶层声明，不解码图标、不递归、不复制模组文件或原始文件名。
fn mod_rows(item: &Instance, job: &Job) -> Result<(Vec<String>, bool)> {
    let folder = item.game_dir().join("mods");
    match fs::symlink_metadata(&folder) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok((vec!["0 mods".into()], false));
        }
        Err(error) => return Err(error.into()),
        Ok(_) => (),
    }
    let (_directory, identity) = identify_directory(&folder)?;
    let mut rows = Vec::new();
    let mut limited = false;
    let mut budget = 8_u64 * 1024 * 1024 * 1024;
    for (index, entry) in fs::read_dir(&folder)?.enumerate() {
        job.check()?;
        if index >= 4096 || rows.len() >= 2048 {
            limited = true;
            break;
        }
        let entry = entry?;
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        let Some((_, enabled)) = packs::managed::jar_name(&name) else {
            continue;
        };
        let meta = entry.metadata()?;
        if !io::regular(&meta)
            || !meta.is_file()
            || meta.len() > 512 * 1024 * 1024
            || meta.len() > budget
        {
            limited = true;
            continue;
        }
        budget -= meta.len();
        let path = entry.path();
        let file = packs::open_local(&path)?;
        let id = file_id(&file)?;
        // 模组 ID 同样不可信。只显示短标识符；声明缺失或可疑时保留匿名大小和启用状态。
        let ids = packs::managed::mod_ids(&path, &item.loader)
            .into_iter()
            .filter(|value| {
                (2..=64).contains(&value.len())
                    && !sensitive(value)
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            })
            .take(8)
            .collect::<Vec<_>>();
        ensure!(
            file_id(&packs::open_local(&path)?)? == id
                && file.metadata()?.modified()? == meta.modified()?
                && file.metadata()?.len() == meta.len(),
            "{}",
            text("模组读取期间已变化。", "Mods changed during inspection.")
        );
        let names = if ids.is_empty() {
            "[unidentified]".to_owned()
        } else {
            ids.join(", ")
        };
        rows.push(format!(
            "{}  {names}  ({} B)",
            if enabled { "[on]" } else { "[off]" },
            meta.len()
        ));
    }
    ensure!(
        identify_directory(&folder)?.1 == identity,
        "模组目录已变化。"
    );
    rows.sort_unstable();
    if rows.is_empty() && !limited {
        rows.push("0 mods".into());
    }
    Ok((rows, limited))
}

impl Preview {
    fn add(&mut self, name: &'static str, label: &'static str, rows: Vec<String>) {
        if rows.is_empty() {
            self.notes.push(format!(
                "{label} · {}",
                text("无可安全导出的内容", "no safe content")
            ));
        } else if name == "game-log.txt"
            && self
                .parts
                .iter()
                .any(|part| part.name == "console.txt" && part.rows.as_ref() == &rows)
        {
            // 同一轮控制台与磁盘记录完全相同时，预览和 ZIP 都只保留一份。
            return;
        } else {
            self.parts.push(Part {
                name,
                label,
                rows: Arc::new(rows),
                included: true,
            });
        }
    }

    pub(super) fn build(root: &Path, item: &Instance, origin: Origin, job: &Job) -> Result<Self> {
        job.check()?;
        let _guard = item.cover_guard()?;
        ensure!(
            item.read_target(root)? == *item && !item.sleeping(),
            "{}",
            text(
                "实例已变化或正在休眠。",
                "Instance changed or is hibernating."
            )
        );
        let game = item.game_dir();
        let (_game, identity) = identify_directory(&game)?;
        let mut preview = Self {
            parts: Vec::new(),
            notes: Vec::new(),
            game: identity,
        };
        let (info, sources, live) = match origin {
            Origin::Crash(event, sources, console) => {
                ensure!(
                    sources.game == Some(identity),
                    "{}",
                    text(
                        "本轮游戏目录已被替换。",
                        "The game's launch directory changed."
                    )
                );
                (
                    environment(&event.environment, Some(&event)),
                    sources,
                    console,
                )
            }
            Origin::Live(java, console) => {
                // 游戏尚未退出时优先使用已脱敏的实时缓冲，不把另一次崩溃或正在写入的磁盘日志混入。
                (
                    environment(&Environment::new(item, &java, None), None),
                    Sources::default(),
                    Some(console),
                )
            }
            Origin::Archive(document) => {
                // 归档没有可靠启动时参数，不用当前 JVM 设置代替历史事实。
                let sources = documents::archive(&game, document, job)?;
                preview.notes.push(text("归档按文件选取，环境与模组为当前实例，文件可能来自不同轮次。", "Archive files may be from different runs. Environment and mods reflect the current instance.").into());
                (
                    environment(&Environment::new(item, "", None), None),
                    sources,
                    None,
                )
            }
        };
        preview.add("environment.txt", text("环境", "Environment"), info);
        job.progress(text("整理脱敏日志", "Filtering logs"), 1, 3);
        if let Some(console) = live {
            preview.add(
                "console.txt",
                text("实时日志", "Live log"),
                log_rows(&console, job)?,
            );
        }
        for (document, name, label) in [
            (sources.log, "game-log.txt", text("游戏日志", "Game log")),
            (
                sources.crash,
                "crash-report.txt",
                text("崩溃报告", "Crash report"),
            ),
        ] {
            if let Some(document) = document {
                match document.read(&game, job) {
                    Ok(log) => preview.add(name, label, log_rows(&log, job)?),
                    Err(error) => {
                        // 游戏可能仍锁着日志，或用户选中的文件已经轮转。只跳过该来源，不能改读同名新文件。
                        job.check()?;
                        eprintln!("未将{label}加入诊断包，{error:#}");
                        preview.notes.push(format!(
                            "{label} · {}",
                            text(
                                "文件已变化、受占用或超限，未包含",
                                "omitted: changed, locked or too large"
                            )
                        ));
                    }
                }
            } else if name == "crash-report.txt"
                || !preview.parts.iter().any(|part| part.name == "console.txt")
            {
                preview.notes.push(format!(
                    "{label} · {}",
                    text("未找到可核验文件", "no verified file")
                ));
            }
        }
        job.progress(text("提取当前模组标识", "Reading current mod IDs"), 2, 3);
        match mod_rows(item, job) {
            Ok((mods, limited)) => {
                preview.add("mods.txt", text("当前模组", "Current mods"), mods);
                if limited {
                    preview.notes.push(
                        text(
                            "清单已限量，部分文件过大或不安全。",
                            "Mod list limited; some files were too large or unsafe.",
                        )
                        .into(),
                    );
                }
            }
            Err(error) => {
                job.check()?;
                eprintln!("无法安全生成当前模组清单，{error:#}");
                preview.notes.push(
                    text(
                        "模组文件已变化或不可读，未包含清单。",
                        "Mod list omitted: files changed or are unreadable.",
                    )
                    .into(),
                );
            }
        }
        job.check()?;
        ensure!(
            item.read_target(root)? == *item && identify_directory(&game)?.1 == identity,
            "{}",
            text("预览期间实例已变化。", "Instance changed during preview.")
        );
        Ok(preview)
    }

    /// 归档内容只来自预览页的不可变字符串。写入阶段不再扫描原始日志，也不附加隐藏清单。
    fn write<Output: Write + Seek>(parts: &[Part], target: Output, job: &Job) -> Result<Output> {
        ensure!(parts.iter().any(|part| part.included), "未选择内容。");
        let mut archive = ZipWriter::new(target);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let mut total = 0;
        for part in parts.iter().filter(|part| part.included) {
            job.check()?;
            archive.start_file(part.name, options)?;
            for row in part.rows.iter() {
                job.check()?;
                total += row.len() + 1;
                ensure!(
                    total <= 6 * 1024 * 1024,
                    "{}",
                    text(
                        "诊断包内容超过上限。",
                        "Diagnostic bundle exceeds the size limit."
                    )
                );
                archive.write_all(row.as_bytes())?;
                archive.write_all(b"\n")?;
            }
        }
        Ok(archive.finish()?)
    }

    pub(super) fn export(
        &self,
        root: &Path,
        item: &Instance,
        path: PathBuf,
        job: &Job,
    ) -> Result<()> {
        job.check()?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .context("无效的文件名。")?;
        ensure!(
            packs::safe_relative(name)
                && !name.contains('/')
                && name.to_ascii_lowercase().ends_with(".zip"),
            "{}",
            text("请选择有效的 ZIP 文件名。", "Choose a valid ZIP filename.")
        );
        let parent = path.parent().context("导出目录无效。")?;
        let _guard = item.cover_guard()?;
        let (_game, game) = identify_directory(&item.game_dir())?;
        ensure!(
            game == self.game && item.read_target(root)? == *item,
            "{}",
            text("请重新生成预览。", "Generate a new preview.")
        );
        let guards = destination(root, parent)?;
        ensure!(
            fs::symlink_metadata(&path).is_err_and(|error| error.kind() == ErrorKind::NotFound),
            "{}",
            text(
                "文件已存在或不可用，请换一个新文件名。",
                "File exists or is inaccessible. Choose a new name."
            )
        );
        // 暂存与最终文件位于同一目录。冲突、取消或同步失败时保留用户的所有原有文件。
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        Self::write(&self.parts, temp.as_file_mut(), job)?.sync_all()?;
        job.check()?;
        let final_guards = destination(root, parent)?;
        let _recheck = item.cover_guard()?;
        ensure!(
            guards
                .iter()
                .map(|entry| entry.1)
                .eq(final_guards.iter().map(|entry| entry.1))
                && identify_directory(&item.game_dir())?.1 == game
                && item.read_target(root)? == *item,
            "{}",
            text("实例或导出目录已变化。", "Instance or destination changed.")
        );
        job.commit()?;
        temp.persist_noclobber(&path).context(text(
            "目标已变化，未覆盖原文件。",
            "Destination changed. No files were overwritten.",
        ))?;
        Ok(())
    }
}

fn destination(root: &Path, parent: &Path) -> Result<Vec<(File, DirectoryId)>> {
    // 验证每层目录句柄并排除实例、快照和网络共享。不能通过大小写、改名或联接绕过。
    packs::check_local(parent)?;
    let guards = library::history::guard_backup_destination(parent)?;
    let forbidden = text(
        "请将诊断包保存到实例库以外。",
        "Save the bundle outside the instance library.",
    );
    for folder in library::folders::roots(root) {
        if folder.try_exists()? {
            let identity = identify_directory(&folder)?.1;
            ensure!(
                !guards.iter().any(|guard| guard.1 == identity),
                "{forbidden}"
            );
        }
    }
    for folder in parent.ancestors() {
        ensure!(
            !folder.join("mmc-pack.json").try_exists()?
                || !folder.join("instance.cfg").try_exists()?,
            "{forbidden}"
        );
    }
    Ok(guards)
}

#[cfg(test)]
#[test]
fn bundle_retains_structured_evidence_not_personal_text() {
    // 即使日志没有敏感字段名，也不能把玩家自定义消息、私聊或地址直接复制进诊断包。
    assert_eq!(
        event_row("Caused by: java.lang.IllegalStateException: Alice private world").as_deref(),
        Some("Caused by: java.lang.IllegalStateException")
    );
    assert_eq!(
        event_row(" at example.Game.tick(Game.java:72)").as_deref(),
        Some("    at example.Game.tick")
    );
    assert_eq!(
        event_row("[12:01:09] [main/ERROR]: private text").as_deref(),
        Some("12:01:09 ERROR [redacted]")
    );
    for line in [
        "[CHAT] Alice: hello",
        "Bearer secret",
        "Connecting to 192.168.0.1",
        "user@example.org",
        "at mod.Player$0123456789abcdef0123456789abcdef.run(Player.java:12)",
        "at mod.Player$01234567-89ab-cdef-0123-456789abcdef.run(Player.java:12)",
        r"ERROR C:\Users\Alice\game",
        "-DauthToken=abc",
    ] {
        assert!(event_row(line).is_none());
    }
}

#[cfg(test)]
#[test]
fn bundle_writes_only_checked_preview_rows() -> Result<()> {
    use std::io::{Cursor, Read};
    // 仅在内存中验证预览和 ZIP 逐行一致；排除项和原始资料均不能成为隐藏附件。
    let job = Job::new(&egui::Context::default(), "preview");
    let parts = [
        Part {
            name: "environment.txt",
            label: "Environment",
            rows: Arc::new(vec!["one".into(), "two".into()]),
            included: true,
        },
        Part {
            name: "console.txt",
            label: "Console",
            rows: Arc::new(vec!["excluded".into()]),
            included: false,
        },
    ];
    let bytes = Preview::write(&parts, Cursor::new(Vec::new()), &job)?;
    let mut archive = zip::ZipArchive::new(bytes)?;
    assert_eq!(archive.len(), 1);
    let mut entry = archive.by_index(0)?;
    assert_eq!(entry.name(), "environment.txt");
    let mut content = String::new();
    entry.read_to_string(&mut content)?;
    assert_eq!(content, "one\ntwo\n");
    Ok(())
}
