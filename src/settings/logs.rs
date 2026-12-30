//! 磁盘日志只在本机读取。目录枚举与解压在后台完成，预览和复制共用游戏控制台的脱敏规则。
use crate::locale::tr;
use super::widgets;
use crate::{
    app::LogView,
    design::{
        AMBER, BG, CORNER_RADIUS, ERROR, MINT, MUTED, TEXT, Tone, btn, centered, face, glyph, line,
        rect,
    },
    game::Console,
    io,
    job::{Job, Task},
    library::{Instance, identify_directory},
};
use anyhow::{Context as _, Result, ensure};
use egui::*;
use flate2::read::MultiGzDecoder;
use std::{
    fs,
    io::{ErrorKind, Read, Seek, SeekFrom},
    path::PathBuf,
    sync::Arc,
    time::SystemTime,
};

const TAIL: u64 = 2 * 1024 * 1024;
const EXPANDED: u64 = 64 * 1024 * 1024;
type Lines = Vec<(u64, bool, Arc<str>)>;
// 文件号来自实际提供预览字节的句柄；同名、同大小甚至同修改时间的替换文件也不得混入诊断包。
type Loaded = (Lines, Option<(u64, u128)>);
struct Entry {
    path: PathBuf,
    label: String,
    bytes: u64,
    date: Option<SystemTime>,
}
#[derive(Default)]
pub(super) struct Archive {
    files: Vec<Entry>,
    chosen: usize,
    loaded: bool,
    folder: Option<Task<Vec<Entry>>>,
    read: Option<Task<Loaded>>,
    identity: Option<(u64, u128)>,
    lines: Lines,
    filter: String,
    problems: bool,
    follow: bool,
}

/// 限定游戏自己的日志目录，根目录仅处理固定的崩溃文件。不递归遍历存档、配置和任意外部路径。
fn scan(item: &Instance, job: &Job) -> Result<Vec<Entry>> {
    let _guard = item.cover_guard()?;
    let game = item.game_dir();
    let _game = identify_directory(&game)?;
    let mut files = vec![];
    for folder in ["logs", "crash-reports", ""] {
        let dir = game.join(folder);
        match fs::symlink_metadata(&dir) {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
            Ok(meta) if !io::regular(&meta) || !meta.is_dir() => continue,
            Ok(_) => {}
        }
        for file in fs::read_dir(&dir)? {
            job.check()?;
            let file = file?;
            let name = file.file_name().to_string_lossy().into_owned();
            let lower = name.to_ascii_lowercase();
            let valid = if folder.is_empty() {
                lower == "output-client.log"
                    || (lower.ends_with(".log")
                        && (lower.starts_with("hs_err_pid")
                            || lower.starts_with("replay_pid")
                            || lower.starts_with("forgemodloader-client")))
            } else {
                [".log", ".log.gz", ".txt", ".txt.gz"]
                    .iter()
                    .any(|suffix| lower.ends_with(suffix))
            };
            if !valid || name.contains(char::is_control) {
                continue;
            }
            let meta = fs::symlink_metadata(file.path())?;
            if !io::regular(&meta) || !meta.is_file() {
                continue;
            }
            let label = if folder.is_empty() {
                name
            } else {
                format!("{folder}/{name}")
            };
            files.push(Entry {
                path: file.path(),
                label,
                bytes: meta.len(),
                date: meta.modified().ok(),
            });
        }
    }
    files.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.label.cmp(&b.label)));
    Ok(files)
}

/// 普通日志只读尾部，压缩日志流式解压并限制总展开量。两者均避免在内存里保留整份未脱敏文本。
fn load(item: &Instance, path: PathBuf, job: &Job) -> Result<Loaded> {
    let _guard = item.cover_guard()?;
    let _game = identify_directory(&item.game_dir())?;
    let _dir = identify_directory(path.parent().context("日志路径无效。")?)?;
    let meta = fs::symlink_metadata(&path)?;
    ensure!(
        io::regular(&meta) && meta.is_file(),
        "日志文件不是普通文件。"
    );
    let mut file = fs::File::open(&path)?;
    let identity = io::physical::file_id(&file).ok();
    let mut buffer = Vec::new();
    let cut = if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("gz"))
    {
        ensure!(meta.len() <= EXPANDED, "压缩日志过大，请在日志目录中查看。");
        let mut decoder = MultiGzDecoder::new(file.take(EXPANDED));
        let mut chunk = [0u8; 65536];
        let mut total = 0u64;
        loop {
            job.check()?;
            let n = decoder.read(&mut chunk).context("无法解压此日志。")?;
            if n == 0 {
                break;
            }
            total += n as u64;
            ensure!(total <= EXPANDED, "解压后超过 64 MiB，请在日志目录中查看。");
            buffer.extend_from_slice(&chunk[..n]);
            if buffer.len() > 2 * TAIL as usize {
                buffer.drain(..buffer.len() - TAIL as usize);
            }
        }
        if buffer.len() > TAIL as usize {
            buffer.drain(..buffer.len() - TAIL as usize);
        }
        total > TAIL
    } else {
        file.seek(SeekFrom::Start(meta.len().saturating_sub(TAIL)))?;
        file.take(TAIL).read_to_end(&mut buffer)?;
        meta.len() > TAIL
    };
    // 从中间截入时丢掉不完整的首行，防止截断敏感字段的名称之后只留下内容。
    let start = if cut {
        buffer
            .iter()
            .position(|b| *b == b'\n')
            .map_or(buffer.len(), |i| i + 1)
    } else {
        0
    };
    let console = Console::default();
    for text in String::from_utf8_lossy(&buffer[start..])
        .lines()
        .rev()
        .take(3000)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        job.check()?;
        console.push(text, false);
    }
    Ok((console.lines(), identity))
}

impl Archive {
    pub(super) fn invalidate(&mut self) {
        self.loaded = false;
    }

    fn refresh(&mut self, ctx: &Context, item: &Instance) {
        let item = item.clone();
        self.loaded = true;
        self.read = None;
        self.identity = None;
        self.lines.clear();
        self.folder = Some(Task::start(ctx, "读取日志目录", move |job| {
            scan(&item, job)
        }));
    }

    fn select(&mut self, ctx: &Context, item: &Instance) {
        self.identity = None;
        self.lines.clear();
        self.follow = true;
        if let Some(file) = self.files.get(self.chosen) {
            let item = item.clone();
            let path = file.path.clone();
            self.read = Some(Task::start(ctx, "读取日志内容", move |job| {
                load(&item, path, job)
            }));
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, area: Rect, item: &Instance) -> Result<()> {
        if !self.loaded {
            self.refresh(ui.ctx(), item);
        }
        if let Some(result) = Task::take(&mut self.folder) {
            let selected = self.files.get(self.chosen).map(|f| f.path.clone());
            self.files = result?;
            self.chosen = self
                .files
                .iter()
                .position(|f| Some(&f.path) == selected.as_ref())
                .unwrap_or(0);
            self.select(ui.ctx(), item);
        }
        if let Some(result) = Task::take(&mut self.read) {
            (self.lines, self.identity) = result?;
        }
        let x = area.left();
        let y = area.top();
        let right = area.right();
        // 文件选择器占据第一行，文件名中间省略。菜单仅按可见行绘制，不把数年日志逐项排版。
        // 窄栏把诊断入口移到筛选行，保留完整的文件选择热区和右端目录、刷新操作。
        let compact = area.width() < 338.;
        let pick = rect(x, y, area.width() - if compact { 88. } else { 172. }, 36.);
        let mut menu = ui.new_child(UiBuilder::new().max_rect(pick));
        // 刷新期间旧清单只用于按路径恢复选择，不能再打开其中的文件或目录。
        let selected = self.files.get(self.chosen);
        let can_pick = self.folder.is_none() && selected.is_some();
        if !can_pick {
            menu.disable();
        }
        let caption = if self.folder.is_some() {
            tr("读取日志目录…")
        } else {
            selected.map_or(tr("选择日志文件"), |file| file.label.as_str())
        };
        let button = btn(&menu, pick, "", "", tr("选择日志文件"), Tone::Plain);
        glyph(
            &menu,
            "down",
            centered(pick.right_center() - vec2(18., 0.), 16.),
            MUTED,
        );
        widgets::path_line(
            &menu,
            rect(x + 12., y, pick.width() - 52., 36.),
            caption,
            14.,
            TEXT,
        );
        Popup::menu(&button).show(|ui| {
            ui.set_width(pick.width() - 10.);
            ScrollArea::vertical().max_height(242.).show_rows(
                ui,
                27.,
                self.files.len(),
                |ui, range| {
                    for i in range {
                        let file = &self.files[i];
                        if ui
                            .add_sized(
                                [ui.available_width(), 27.],
                                Button::selectable(i == self.chosen, &file.label).truncate(),
                            )
                            .on_hover_text(&file.label)
                            .clicked()
                        {
                            self.chosen = i;
                            self.select(ui.ctx(), item);
                            ui.close();
                        }
                    }
                },
            );
        });
        if widgets::tool(
            ui,
            rect(right - 78., y, 35., 36.),
            "folder",
            tr("打开所选日志的目录"),
            Tone::Plain,
            can_pick,
        ) {
            if let Some(dir) = self.files.get(self.chosen).and_then(|f| f.path.parent()) {
                let _guard = item.cover_guard()?;
                let _game = identify_directory(&item.game_dir())?;
                let _folder = identify_directory(dir)?;
                open::that_detached(dir)?;
            }
        }
        // 允许空目录重新扫描，但不能用反复刷新打断尚未完成的读取。
        if widgets::tool(
            ui,
            rect(right - 36., y, 36., 36.),
            "refresh",
            tr("刷新日志文件"),
            Tone::Plain,
            self.folder.is_none() && self.read.is_none(),
        ) {
            self.refresh(ui.ctx(), item);
        }
        let english = crate::locale::english();
        let tools = if compact { right - 125. } else { right - 162. };
        let row = if compact { y + 46. } else { y };
        if widgets::tool(ui, rect(tools, row, 35., 34.), "history",
            if english { "Crash history" } else { "崩溃历史" }, Tone::Plain, true)
        {
            crate::app::Launcher::request_crash_history(ui.ctx(), item);
        }
        // 只传选中行的快照。扫描或切换文件时禁止将旧列表路径交给导出任务。
        let chosen = self.files.get(self.chosen);
        let ready = self.folder.is_none() && self.read.is_none()
            && chosen.is_none_or(|file| file.date.is_some() && self.identity.is_some());
        if widgets::tool(ui, rect(tools + 42., row, 35., 34.), "package",
            if english { "Preview redacted diagnostics with this file" } else { "使用所选文件生成脱敏诊断包预览" },
            Tone::Plain, ready)
        {
            let selected = chosen.and_then(|file| Some((file.path.clone(), file.bytes, file.date?, self.identity?)));
            crate::app::Launcher::request_archive_bundle(ui.ctx(), item, selected);
        }
        let y = y + 46.;
        // 筛选依据未过滤的归档行，复制则只依据当前可见结果。切换到空文件也能清掉旧条件。
        self.follow |= LogView::filters(
            ui,
            rect(x, y, area.width() - if compact { 132. } else { 42. }, 34.),
            &mut self.filter,
            &mut self.problems,
            !self.lines.is_empty(),
        );
        let matches = LogView::matcher(&self.filter, self.problems);
        let filtered = self
            .lines
            .iter()
            .filter(|entry| matches(entry))
            .collect::<Vec<_>>();
        if widgets::tool(
            ui,
            rect(right - 36., y, 36., 34.),
            "copy",
            tr("复制筛选后的日志"),
            Tone::Plain,
            !filtered.is_empty(),
        ) {
            ui.ctx().copy_text(
                filtered
                    .iter()
                    .map(|v| v.2.as_ref())
                    .collect::<Vec<&str>>()
                    .join("\n"),
            );
        }
        // 扫描或目录为空时没有可展示的文件信息，正文收回底栏空间。
        let selected = self
            .files
            .get(self.chosen)
            .filter(|_| self.folder.is_none());
        let bottom = area.bottom() - if selected.is_some() { 30. } else { 0. };
        let text_area = Rect::from_min_max(pos2(x, y + 45.), pos2(right, bottom));
        ui.painter().rect_filled(text_area, CORNER_RADIUS, BG);
        let mut pane = widgets::pane(ui, text_area.shrink(10.), "archive-preview");
        // 仅切换日志文件时让预览正文入场，刷新同一文件、搜索和错误筛选都保持视图稳定。
        if let Some(file) = selected {
            crate::design::liquid::page(&mut pane, "archive-file", &file.path);
        }
        if self.read.is_some() || self.folder.is_some() {
            Spinner::new()
                .color(MINT)
                .paint_at(&pane, centered(text_area.center(), 22.));
        } else if filtered.is_empty() {
            let hint = if self.files.is_empty() {
                tr("暂无日志文件")
            } else if self.lines.is_empty() {
                tr("暂无可预览的内容")
            } else {
                tr("没有匹配的日志")
            };
            pane.centered_and_justified(|ui| ui.colored_label(MUTED, hint));
        } else {
            pane.spacing_mut().item_spacing.y = 0.;
            pane.spacing_mut().interact_size.y = 20.;
            let mut scroll = ScrollArea::both()
                .id_salt("archive")
                .auto_shrink([false, false]);
            if std::mem::take(&mut self.follow) {
                scroll = scroll.vertical_scroll_offset(
                    (filtered.len() as f32 * 20. - pane.available_height()).max(0.),
                );
            }
            scroll.show_rows(&mut pane, 20., filtered.len(), |ui, range| {
                for i in range {
                    let text = &filtered[i].2;
                    let color = if text.contains("ERROR") || text.contains("FATAL") {
                        ERROR
                    } else if text.contains("WARN") {
                        AMBER
                    } else {
                        TEXT
                    };
                    // 横向列表保留日志的缩进和完整长行，点击或拖动可选择一段文本。
                    ui.push_id(filtered[i].0, |ui| {
                        ui.horizontal(|ui| {
                            ui.set_height(20.);
                            ui.add(
                                Label::new(
                                    RichText::new(text.as_ref())
                                        .font(face(14., false))
                                        .color(color),
                                )
                                .extend()
                                .selectable(true),
                            );
                        })
                    });
                }
            });
        }
        if let Some(file) = selected {
            // 文件统计与预览范围分列，英文和较大的文件数也不能互相覆盖。
            let footer = rect(x, area.bottom() - 28., area.width(), 26.);
            let split = x + area.width() * 0.43;
            let english = crate::locale::english();
            let files = self.files.len();
            let size = file.bytes as f64 / 1024.;
            let details = if english {
                let unit = if files == 1 { "file" } else { "files" };
                format!("{files} {unit}    {size:.1} KiB")
            } else {
                format!("{files} 个文件    {size:.1} KiB")
            };
            line(
                ui,
                footer.with_max_x(split - 6.),
                &details,
                13.,
                false,
                MUTED,
                Align::Min,
            );
            if !self.lines.is_empty() {
                let count = filtered.len();
                let summary = if english {
                    format!("Up to 3,000 lines    Matches: {count}")
                } else {
                    format!("末尾最多 3,000 行    匹配 {count} 行")
                };
                line(
                    ui,
                    footer.with_min_x(split + 6.),
                    &summary,
                    13.,
                    false,
                    MINT,
                    Align::Max,
                );
            }
        }
        Ok(())
    }
}
