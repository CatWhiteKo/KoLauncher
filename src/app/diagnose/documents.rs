//! 只读取明确选择或本次进程实际命中的日志。路径一律来自受控目录枚举，不解释日志中的路径。
use super::{
    ledger::{Environment, Event},
    signature, text,
};
use crate::{
    game::Console,
    io,
    job::Job,
    library::{DirectoryId, Instance, identify_directory},
    packs,
};
use anyhow::{Context as _, Result, ensure};
use flate2::read::MultiGzDecoder;
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::SystemTime,
};

const WINDOW: usize = 512 * 1024;
const EXPANDED: usize = 32 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Document {
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
    // 实时诊断额外锁定文件号和本轮追加起点；归档入口则绑定玩家选中时的长度和修改时间。
    pub identity: Option<(u64, u128)>,
    pub offset: u64,
}

#[derive(Clone, Default)]
pub(super) struct Sources {
    pub game: Option<DirectoryId>,
    pub log: Option<Document>,
    pub crash: Option<Document>,
}

impl Document {
    pub(super) fn capture(path: &Path, file: &File, offset: u64) -> Result<Self> {
        let meta = file.metadata()?;
        Ok(Self {
            path: path.to_owned(),
            size: meta.len(),
            modified: meta.modified()?,
            identity: Some(io::physical::file_id(file)?),
            offset,
        })
    }

    pub(super) fn is_crash(&self, game: &Path) -> bool {
        self.path.parent() == Some(game.join("crash-reports").as_path())
            || self
                .path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("hs_err_pid"))
    }

    fn check(&self, file: &File) -> Result<(u64, u128)> {
        let meta = file.metadata()?;
        let identity = io::physical::file_id(file)?;
        ensure!(
            self.identity.is_none_or(|original| original == identity)
                && meta.len() == self.size
                && meta.modified()? == self.modified
                && self.offset <= self.size,
            "{}",
            text(
                "日志已变化，请刷新后重新选择。",
                "The log changed. Refresh and select it again."
            )
        );
        Ok(identity)
    }

    pub(super) fn read(&self, game: &Path, job: &Job) -> Result<Console> {
        job.check()?;
        let folder = self.path.parent().context("日志目录无效。")?;
        let name = self
            .path
            .file_name()
            .and_then(|value| value.to_str())
            .context("日志名称无效。")?;
        let lower = name.to_ascii_lowercase();
        // 仅允许既有日志窗口列出的直系文件，拒绝任意相对路径、链接、设备和存档内容。
        let allowed = if folder == game {
            lower == "output-client.log"
                || lower.ends_with(".log")
                    && ["hs_err_pid", "replay_pid", "forgemodloader-client"]
                        .iter()
                        .any(|prefix| lower.starts_with(prefix))
        } else {
            (folder == game.join("logs") || folder == game.join("crash-reports"))
                && [".log", ".txt", ".log.gz", ".txt.gz"]
                    .iter()
                    .any(|suffix| lower.ends_with(suffix))
        };
        ensure!(
            allowed && packs::safe_relative(name) && !name.contains('/'),
            "诊断文件不在日志范围内。"
        );
        let (_folder, dir_id) = identify_directory(folder)?;
        let mut file = packs::open_local(&self.path)?;
        let original = self.check(&file)?;
        let head = self.is_crash(game);
        let compressed = lower.ends_with(".gz");
        let mut buffer = Vec::new();
        let mut cut_start = false;
        let mut cut_end = false;
        if compressed {
            // 流式解压并限制输入、展开量和常驻窗口，压缩炸弹或畸形成员不能耗尽内存。
            ensure!(
                self.size <= 8 * 1024 * 1024 && self.offset == 0,
                "{}",
                text("压缩日志过大。", "Compressed log too large.")
            );
            let mut decoder = MultiGzDecoder::new((&mut file).take(self.size));
            let mut chunk = [0u8; 32768];
            let mut total = 0;
            loop {
                job.check()?;
                let count = decoder.read(&mut chunk)?;
                if count == 0 {
                    break;
                }
                total += count;
                ensure!(
                    total <= EXPANDED,
                    "{}",
                    text("日志解压后超过 32 MiB。", "Expanded log exceeds 32 MiB.")
                );
                buffer.extend_from_slice(&chunk[..count]);
                if head && buffer.len() > WINDOW {
                    buffer.truncate(WINDOW);
                    cut_end = true;
                    break;
                }
                if buffer.len() > 2 * WINDOW {
                    buffer.drain(..buffer.len() - WINDOW);
                    cut_start = true;
                }
            }
            if buffer.len() > WINDOW {
                buffer.drain(..buffer.len() - WINDOW);
                cut_start = true;
            }
        } else {
            // 普通日志只读最后一段，崩溃报告从头部取样，绝不跨过已登记的本轮起点。
            let start = if head {
                self.offset
            } else {
                self.offset.max(self.size.saturating_sub(WINDOW as u64))
            };
            if start > 0 {
                file.seek(SeekFrom::Start(start - 1))?;
                let mut previous = [0];
                file.read_exact(&mut previous)?;
                cut_start = previous[0] != b'\n';
            }
            file.seek(SeekFrom::Start(start))?;
            buffer.resize((self.size - start).min(WINDOW as u64) as usize, 0);
            file.read_exact(&mut buffer)?;
            cut_end = start + (buffer.len() as u64) < self.size;
        }
        ensure!(
            self.check(&file)? == original
                && self.check(&packs::open_local(&self.path)?)? == original
                && identify_directory(folder)?.1 == dir_id,
            "{}",
            text(
                "日志读取期间已被替换。",
                "The log was replaced while reading."
            )
        );
        // 先丢弃截断的首尾行，再统一经过现有控制台凭据清洗；导出时仍有独立的结构白名单。
        let bytes = super::run::complete_lines(&buffer, cut_start, cut_end);
        let content = String::from_utf8_lossy(bytes);
        let output = Console::default();
        let lines: Vec<_> = if head {
            content
                .lines()
                .take(2500)
                .take_while(|line| {
                    !line.starts_with("Command Line:")
                        && !line.starts_with("VM Arguments:")
                        && !line.starts_with("-- System Details --")
                })
                .collect()
        } else {
            let mut lines = content.lines().rev().take(3000).collect::<Vec<_>>();
            lines.reverse();
            lines
        };
        for line in lines {
            job.check()?;
            output.push(line, false);
        }
        Ok(output)
    }
}

/// 只读枚举最上层崩溃文件；排序依据修改时间而非不可信文件名，调用者决定取多少份。
fn reports(game: &Path, job: &Job) -> Result<Vec<Document>> {
    let folder = game.join("crash-reports");
    if let Err(error) = fs::symlink_metadata(&folder) {
        if error.kind() == ErrorKind::NotFound {
            return Ok(Vec::new());
        }
        return Err(error.into());
    }
    let _directory = identify_directory(&folder)?;
    let mut files = Vec::new();
    for entry in fs::read_dir(&folder)?.take(2048) {
        job.check()?;
        let entry = entry?;
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        if !name.starts_with("crash-")
            || !(name.ends_with(".txt") || name.ends_with(".txt.gz"))
            || !packs::safe_relative(&name)
        {
            continue;
        }
        let meta = entry.metadata()?;
        if !meta.is_file() || !io::regular(&meta) {
            continue;
        }
        files.push(Document {
            path: entry.path(),
            size: meta.len(),
            modified: meta.modified()?,
            identity: None,
            offset: 0,
        });
    }
    files.sort_unstable_by_key(|file| std::cmp::Reverse(file.modified));
    Ok(files)
}

/// 归档导出不冒充一次具体启动。用户选中的文件优先，其他类别只查明确的最近来源。
pub(super) fn archive(game: &Path, selected: Option<Document>, job: &Job) -> Result<Sources> {
    let mut sources = Sources::default();
    if let Some(document) = selected {
        if document.is_crash(game) {
            sources.crash = Some(document);
        } else {
            sources.log = Some(document);
        }
    }
    if sources.crash.is_none() {
        sources.crash = reports(game, job)?.into_iter().next();
    }
    if sources.log.is_none() {
        let folder = game.join("logs");
        if let Ok(_directory) = identify_directory(&folder) {
            for name in ["latest.log", "debug.log"] {
                let path = folder.join(name);
                if let Ok(file) = packs::open_local(&path) {
                    sources.log = Some(Document::capture(&path, &file, 0)?);
                    break;
                }
            }
        }
    }
    Ok(sources)
}

/// 仅由玩家在历史窗口主动选择时分析旧报告。与启动记录分开计数，不把同一次退出累计两遍。
pub(super) fn historical(item: &Instance, job: &Job) -> Result<(Vec<Event>, usize)> {
    let _guard = item.cover_guard()?;
    let game = item.game_dir();
    let (_game, identity) = identify_directory(&game)?;
    let files = reports(&game, job)?;
    let mut events = Vec::new();
    let mut skipped = 0;
    let count = files.len().min(24);
    for (index, file) in files.into_iter().take(count).enumerate() {
        job.progress(
            text("归类旧崩溃报告", "Grouping crash reports"),
            index,
            count,
        );
        job.check()?;
        let log = match file.read(&game, job) {
            Ok(log) => log,
            Err(error) => {
                job.check()?;
                eprintln!("跳过无法核验的崩溃报告，{error:#}");
                skipped += 1;
                continue;
            }
        };
        let lines = log.diagnostic_tail();
        let (cause, _) = super::classify(lines.iter().cloned());
        let signature = signature::detect(lines.iter().map(|row| row.2.as_ref()), cause);
        // 老文件没有受管运行快照，不拿今天的 Java、模组或堆上限补填历史值。
        events.push(Event {
            at: jiff::Timestamp::try_from(file.modified)?.as_millisecond(),
            code: None,
            signature,
            environment: Environment {
                game: String::new(),
                loader: String::new(),
                java: String::new(),
                heap: None,
                mods: None,
            },
        });
    }
    ensure!(identify_directory(&game)?.1 == identity, "游戏目录已变化。");
    events.reverse();
    Ok((events, skipped))
}
