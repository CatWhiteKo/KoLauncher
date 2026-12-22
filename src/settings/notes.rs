//! 备注与实例一起移动，保存在实例根目录，不写入游戏存档或打包清单。
use crate::locale::tr;
use super::{Dialog, widgets};
use crate::{
    design::{
        BG, CORNER_RADIUS, DIVIDER, MINT, MUTED, TEXT, Tone, btn, centered, face, glyph, line,
        rect,
    },
    io,
    library::{Instance, Library},
};
use anyhow::{Context as _, Result, ensure};
use egui::*;
use std::{
    fs,
    io::ErrorKind,
    time::{Duration, Instant},
};

const FILE: &str = "kolauncher-notes.txt";
const LIMIT: u64 = 1024 * 1024;

pub(super) struct Notes {
    item: Instance,
    // 区分不存在与空文件，首次只读打开不会生成空白文件。
    original: Option<String>,
    text: String,
    due: Option<Instant>,
    dirty: bool,
}

/// 每次提交前重读原文，外部编辑器写入后禁止静默覆盖。
fn read(item: &Instance) -> Result<Option<String>> {
    let file = item.path.join(FILE);
    match fs::symlink_metadata(&file) {
        Ok(_) => Ok(Some(
            String::from_utf8(io::read_limited(&file, LIMIT)?)
                .context("请使用 UTF-8 编码保存备注。")?,
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn failed(dialog: &Dialog) -> bool {
    dialog
        .tools
        .as_ref()
        .and_then(|t| t.notes.as_ref())
        .is_some_and(|v| v.dirty && v.due.is_none())
}

pub(super) fn flush(dialog: &mut Dialog, lib: &Library) -> Result<()> {
    let Some(note) = dialog
        .tools
        .as_mut()
        .and_then(|t| t.notes.as_mut())
        .filter(|n| n.dirty)
    else {
        return Ok(());
    };
    note.due = None;
    // 允许在更换版本后继续写同一目录，禁止向同名新目录写入旧草稿。
    let _guard = note.item.cover_guard()?;
    ensure!(
        lib.instance(&dialog.scope)
            .is_some_and(|i| i.path == note.item.path),
        "实例目录已改变，备注尚未写入。"
    );
    ensure!(
        note.text.len() as u64 <= LIMIT,
        "备注超过 1 MiB，请缩短内容。"
    );
    ensure!(
        read(&note.item)? == note.original,
        "备注文件已被其他程序修改，请先复制草稿，再重新读取。"
    );
    io::write_atomic(&note.item.path.join(FILE), note.text.as_bytes())
        .context("无法写入实例备注。")?;
    note.original = Some(note.text.clone());
    note.dirty = false;
    dialog.error.clear();
    Ok(())
}

pub(super) fn show(ui: &mut Ui, area: Rect, dialog: &mut Dialog, lib: &Library) -> Result<()> {
    let slot = &mut dialog.tools.as_mut().expect("实例窗口持有备注").notes;
    if slot.is_none() {
        let item = lib
            .instance(&dialog.scope)
            .context("原实例已不存在。")?
            .clone();
        let _guard = item.cover_guard()?;
        let original = read(&item)?;
        let text = original.clone().unwrap_or_default();
        *slot = Some(Notes {
            item,
            original,
            text,
            dirty: false,
            due: None,
        });
    }
    let note = slot.as_mut().expect("首次读取成功");
    let bar = rect(area.left(), area.top(), area.width(), 36.);
    glyph(
        ui,
        "edit",
        centered(bar.left_center() + vec2(12., 0.), 18.),
        MINT,
    );
    line(
        ui,
        rect(bar.left() + 31., bar.top(), bar.width() - 180., 36.),
        tr("纯文本"),
        14.,
        true,
        TEXT,
        Align::Min,
    );
    let copy = centered(bar.right_center() - vec2(18., 0.), 34.);
    if btn(ui, copy, "copy", "", tr("复制全部备注"), Tone::Plain).clicked() && !note.text.is_empty()
    {
        ui.ctx().copy_text(note.text.clone());
    }
    if widgets::tool(
        ui,
        copy.translate(vec2(-42., 0.)),
        "refresh",
        tr("从文件重新读取"),
        Tone::Plain,
        !note.dirty,
    ) {
        *slot = None;
        dialog.error.clear();
        ui.ctx().request_repaint();
        return Ok(());
    }
    let body = Rect::from_min_max(area.min + vec2(0., 46.), area.max - vec2(0., 30.));
    ui.painter()
        .rect(body, CORNER_RADIUS, BG, Stroke::new(1_f32, DIVIDER), StrokeKind::Inside);
    let mut pane = widgets::pane(ui, body.shrink(14.), "note-body");
    // 显式使用多行编辑器的撤销、选择、复制和滚动，失焦与关窗都提交相同的最新草稿。
    let changed = ScrollArea::vertical()
        .auto_shrink([false, false])
        .id_salt("note-scroll")
        .show(&mut pane, |ui| {
            ui.add(
                TextEdit::multiline(&mut note.text)
                    .id(ui.id().with("instance-notes"))
                    .font(face(16., false))
                    .text_color(TEXT)
                    .frame(false)
                    .desired_width(ui.available_width())
                    .min_size(vec2(ui.available_width(), body.height() - 30.))
                    .hint_text(tr("记录这个实例的安装说明、联机约定或待办事项…")),
            )
            .changed()
        })
        .inner;
    if changed {
        dialog.error.clear();
        note.dirty = note.text != note.original.as_deref().unwrap_or_default();
        note.due = note
            .dirty
            .then(|| Instant::now() + Duration::from_millis(350));
    }
    let footer = rect(area.left(), body.bottom() + 3., area.width(), 25.);
    line(
        ui,
        footer,
        &format!("{} 字符", note.text.chars().count()),
        13.,
        false,
        MUTED,
        Align::Max,
    );
    line(
        ui,
        rect(footer.left(), footer.top(), footer.width() - 120., 25.),
        FILE,
        13.,
        false,
        MUTED,
        Align::Min,
    );
    if let Some(when) = note.due {
        if when <= Instant::now() {
            flush(dialog, lib)?;
        } else {
            ui.ctx()
                .request_repaint_after(when.saturating_duration_since(Instant::now()));
        }
    }
    Ok(())
}
