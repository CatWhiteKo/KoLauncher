//! 实例设置中的模组配置编辑器。文件清单、表单、原文和历史共享同一份磁盘基线。
mod storage;
mod syntax;
mod view;

use super::widgets;
use crate::{
    design::{self, ERROR, MUTED, TEXT, Tone, btn, centered, line, rect},
    job::Task,
    library::Instance,
    locale::tr,
};
use anyhow::{Context as _, Result, ensure};
use egui::*;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use syntax::{Field, Format};

#[derive(Default)]
pub(super) struct Editor {
    scan: Option<Task<Vec<storage::Entry>>>,
    files: Vec<storage::Entry>,
    filter: String,
    current: Option<Document>,
    error: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Form,
    Raw,
    History,
}

struct Document {
    // 即使目录名被复用，也只能把本次草稿写回打开它的那个实例。
    target: Instance,
    path: PathBuf,
    format: Format,
    original: String,
    raw: String,
    fields: Vec<Field>,
    fallback: String,
    mode: Mode,
    search: String,
    versions: Vec<storage::Version>,
    preview: Option<(usize, String)>,
    // 译文严格只供显示，不流入默认值、数值范围和任何写盘数据。
    translate: Option<Task<(String, String)>>,
    translated: HashMap<String, String>,
    confirm_translation: Option<usize>,
    confirm_discard: bool,
    generation: u64,
}

impl Document {
    fn open(item: &Instance, path: PathBuf) -> Result<Self> {
        let format = Format::of(&path).context("未知配置格式。")?;
        let original = storage::read(item, &path)?;
        let mut doc = Self {
            target: item.clone(),
            path,
            format,
            raw: original.clone(),
            original,
            fields: Vec::new(),
            fallback: String::new(),
            mode: Mode::Form,
            search: String::new(),
            versions: Vec::new(),
            preview: None,
            translate: None,
            translated: HashMap::new(),
            confirm_translation: None,
            confirm_discard: false,
            generation: rand::random(),
        };
        doc.parse();
        Ok(doc)
    }

    /// 读取失败也保留完整原文，支持在启动器内修复格式错误后再进入表单。
    fn parse(&mut self) {
        self.confirm_translation = None;
        self.confirm_discard = false;
        self.preview = None;
        self.versions.clear();
        match self.format.fields(&self.original) {
            Ok(fields) => {
                self.fields = fields;
                self.fallback.clear();
            }
            Err(error) => {
                self.fields.clear();
                self.fallback = format!("{error:#}");
                self.mode = Mode::Raw;
            }
        }
    }

    fn dirty(&self) -> bool {
        self.raw != self.original || self.fields.iter().any(|f| f.edit != f.value)
    }

    fn guard(&self) -> Result<()> {
        ensure!(!self.dirty(), "请先完成当前配置的编辑，或放弃本次草稿。");
        Ok(())
    }

    /// 所有写入口共用忙碌检查。原文应用和历史恢复也要经过格式校验、冲突检查及备份。
    fn commit(&mut self, root: &Path, item: &Instance, busy: bool) -> Result<()> {
        ensure!(!busy, "实例正在使用，请结束游戏或等待任务完成后重试。");
        ensure!(
            item.same_directory(&self.target) && item.game_dir() == self.target.game_dir(),
            "实例或游戏目录已变化，请重新打开配置。"
        );
        let next = match self.mode {
            Mode::Form => self.format.render(&self.original, &self.fields)?,
            // egui 的回车插入 LF。仅在原文件统一使用 CRLF 时补齐新增行，混合换行保持原样。
            Mode::Raw
                if self.original.contains("\r\n")
                    && !self.original.replace("\r\n", "").contains('\n') =>
            {
                self.raw.replace("\r\n", "\n").replace('\n', "\r\n")
            }
            Mode::Raw => self.raw.clone(),
            Mode::History => self.preview.as_ref().context("未选择历史记录。")?.1.clone(),
        };
        ensure!(
            next.len() <= storage::LIMIT,
            "配置超过 1 MiB，已保留原文件。"
        );
        self.format.validate(&next)?;
        if next != self.original {
            storage::replace(root, item, &self.path, &self.original, &next)?;
        }
        if self.mode != Mode::Form {
            // 原文与还原都可能改变字段顺序。新建控件身份，避免撤销栈和光标落在别的字段上。
            self.generation = rand::random();
        }
        if self.mode == Mode::History {
            self.mode = Mode::Form;
            self.search.clear();
        }
        self.original = next;
        self.raw.clone_from(&self.original);
        self.parse();
        Ok(())
    }

    fn switch(&mut self, mode: Mode, root: &Path, item: &Instance) -> Result<()> {
        self.guard()?;
        if mode == Mode::History {
            self.versions = storage::history(root, item, &self.path)?;
        }
        if mode == Mode::Form {
            ensure!(!self.fields.is_empty(), "{}", self.fallback);
        }
        self.mode = mode;
        self.confirm_translation = None;
        self.preview = None;
        Ok(())
    }
}

impl Editor {
    pub(super) fn new(ctx: &Context, item: &Instance) -> Self {
        let item = item.clone();
        Self {
            scan: Some(Task::start(ctx, "读取模组配置", move |job| {
                storage::scan(&item, job)
            })),
            ..Default::default()
        }
    }

    pub(super) fn guard(&self) -> Result<()> {
        self.current.as_ref().map_or(Ok(()), Document::guard)
    }

    /// 返回 true 时才退出整个配置页面。原文编辑过程中按返回键先给出处理草稿的入口。
    pub(super) fn back(&mut self) -> bool {
        let Some(doc) = &mut self.current else {
            return true;
        };
        self.error.clear();
        if doc.confirm_translation.take().is_some() || doc.preview.take().is_some() {
            return false;
        }
        if doc.dirty() {
            doc.confirm_discard = true;
            return false;
        }
        if let Some(entry) = self.files.iter_mut().find(|file| file.path == doc.path) {
            entry.bytes = doc.original.len() as u64;
        }
        self.current = None;
        false
    }

    pub(super) fn header(&mut self, ui: &mut Ui, top: Rect, item: &Instance) -> bool {
        let mid = top.center().y;
        let back = centered(pos2(top.left() + 118., mid), 34.);
        let refresh = centered(pos2(top.right() - 32., mid), 34.);
        let label = self.current.as_ref().map(|d| d.path.to_string_lossy());
        let title = label.as_deref().unwrap_or(tr("模组配置"));
        let area = rect(
            back.right() + 10.,
            mid - 16.,
            (refresh.left() - back.right() - 20.).max(0.),
            32.,
        );
        if widgets::path_line(ui, area, title, 15., TEXT) {
            ui.interact(area, ui.id().with("config-path"), Sense::hover())
                .on_hover_text(title);
        }
        if btn(ui, refresh, "refresh", "", tr("重新读取"), Tone::Plain).clicked() {
            if let Some(doc) = &mut self.current {
                match doc
                    .guard()
                    .and_then(|_| Document::open(item, doc.path.clone()))
                {
                    Ok(reloaded) => {
                        *doc = reloaded;
                        self.error.clear();
                    }
                    Err(error) => self.error = format!("{error:#}"),
                }
            } else {
                let filter = std::mem::take(&mut self.filter);
                *self = Self::new(ui.ctx(), item);
                self.filter = filter;
            }
            ui.ctx().request_repaint();
        }
        btn(ui, back, "back", "", tr("返回"), Tone::Plain).clicked()
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        mut area: Rect,
        root: &Path,
        item: &Instance,
        busy: bool,
    ) {
        if let Some(result) = Task::take(&mut self.scan) {
            match result {
                Ok(files) => self.files = files,
                Err(error) => self.error = format!("{error:#}"),
            }
        }
        // 错误只占一行；长解析报错可以悬停查看，输入框及草稿均留在当前画面。
        if !self.error.is_empty() {
            let row = rect(area.left(), area.bottom() - 32., area.width(), 32.);
            area.max.y -= 36.;
            line(
                ui,
                rect(row.left(), row.top(), row.width() - 38., 32.),
                &self.error,
                13.,
                false,
                ERROR,
                Align::Min,
            );
            ui.interact(row, ui.id().with("config-error"), Sense::hover())
                .on_hover_text(&self.error);
            if btn(
                ui,
                centered(row.right_center() - vec2(16., 0.), 30.),
                "close",
                "",
                tr("关闭"),
                Tone::Tab,
            )
            .clicked()
            {
                self.error.clear();
            }
        }
        let result = if let Some(doc) = &mut self.current {
            let mut body = widgets::pane(ui, area, ("config", &doc.path, doc.generation));
            doc.show(&mut body, area, root, item, busy)
        } else {
            self.list(ui, area, item)
        };
        match result {
            Err(error) => {
                self.error = format!("{error:#}");
                ui.ctx().request_repaint();
            }
            Ok(true) => {
                self.error.clear();
                ui.ctx().request_repaint();
            }
            Ok(false) => {}
        }
    }

    fn list(&mut self, ui: &mut Ui, area: Rect, item: &Instance) -> Result<bool> {
        let bar = rect(area.left(), area.top(), area.width(), 36.);
        design::search(
            ui,
            bar,
            "config-files",
            &mut self.filter,
            tr("搜索配置文件或目录"),
        );
        let body = Rect::from_min_max(area.min + vec2(0., 46.), area.max);
        if self.scan.is_some() {
            ui.put(centered(body.center(), 24.), Spinner::new());
            return Ok(false);
        }
        let query = self.filter.trim().to_lowercase();
        let entries: Vec<_> = self
            .files
            .iter()
            .filter(|entry| entry.label.to_lowercase().contains(&query))
            .collect();
        if entries.is_empty() {
            let text = if self.files.is_empty() {
                tr("config 目录中没有支持的配置文件")
            } else {
                tr("没有匹配的文件")
            };
            line(ui, body, text, 15., false, MUTED, Align::Center);
            return Ok(false);
        }
        let mut pane = widgets::pane(ui, body, "config-list");
        let mut chosen = None;
        ScrollArea::vertical()
            .id_salt(("files", query))
            .auto_shrink([false, false])
            .show_rows(&mut pane, 48., entries.len(), |ui, range| {
                for i in range {
                    let entry = entries[i];
                    if view::row(ui, &entry.path, "variable", &entry.label, entry.bytes) {
                        chosen = Some(entry);
                    }
                }
            });
        if let Some(entry) = chosen {
            ensure!(
                entry.bytes <= storage::LIMIT as u64,
                "此文件超过 1 MiB，请使用外部编辑器。"
            );
            self.current = Some(Document::open(item, entry.path.clone())?);
            return Ok(true);
        }
        Ok(false)
    }
}
