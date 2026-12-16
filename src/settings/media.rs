//! 实例媒体管理。资源包、光影包和截图分别保留筛选状态，不共享文件选择器或图片任务。
mod config;
mod files;
use self::{
    config::{Config, Format},
    files::{Entry, Inventory, dir, ensure_dir},
};
use super::widgets;
use crate::{
    design::{
        self, AMBER, BG, ERROR, HOVER, MINT, MUTED, PANEL, TEXT, Tone, btn, centered, glyph, hit,
        line, rect,
    },
    io,
    job::{Job, Task},
    library::Instance,
};
use anyhow::{Context as _, Result, ensure};
use egui::*;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Pack(Format),
    Shaders,
    Photo,
}

impl Kind {
    fn folder(self) -> &'static str {
        match self {
            Self::Pack(Format::Texture) => "texturepacks",
            Self::Pack(_) => "resourcepacks",
            Self::Shaders => "shaderpacks",
            Self::Photo => "screenshots",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Pack(Format::Texture) => "材质包",
            Self::Pack(_) => "资源包",
            Self::Shaders => "光影包",
            Self::Photo => "截图",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Pack(_) => "package",
            Self::Shaders => "mountain",
            Self::Photo => "photo",
        }
    }
}

#[derive(Default)]
pub(super) struct Media {
    formats: Option<Format>,
    packs: Panel,
    shaders: Panel,
    photos: Panel,
}

impl Media {
    /// 只释放刚离开的页面所占像素。保留筛选、文件清单和进行中的导入、导出任务。
    pub(super) fn leave(&mut self, page: super::Page) {
        let panel = match page {
            super::Page::Resources => &mut self.packs,
            super::Page::Shaders => &mut self.shaders,
            super::Page::Screenshots => &mut self.photos,
            _ => return,
        };
        panel.decode = None;
        panel.preview = None;
        panel.thumbnails.clear();
    }

    /// 从在线目录返回本地页时再扫描，避免在浏览项目介绍期间同时解码整页本地缩略图。
    pub(super) fn invalidate(&mut self, kind: crate::packs::Kind) {
        match kind {
            crate::packs::Kind::Resource => self.packs.loaded = false,
            crate::packs::Kind::Shader => self.shaders.loaded = false,
            _ => {}
        }
    }

    /// 切换版本后重新判断使用材质包还是资源包。保留原有导出任务，旧格式的待导入副本不再发布。
    pub(super) fn version_changed(&mut self) {
        self.formats = None;
        self.packs.picker = None;
        self.packs.loaded = false;
        self.shaders.loaded = false;
    }

    pub(super) fn resources(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        busy: bool,
    ) -> Result<()> {
        let format = *self.formats.get_or_insert_with(|| Format::resources(item));
        self.packs.show(ui, area, item, busy, Kind::Pack(format))
    }
    pub(super) fn shaders(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        busy: bool,
    ) -> Result<()> {
        self.shaders.show(ui, area, item, busy, Kind::Shaders)
    }
    pub(super) fn screenshots(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        busy: bool,
    ) -> Result<()> {
        self.photos.show(ui, area, item, busy, Kind::Photo)
    }
}

struct Preview {
    index: usize,
    load: Option<Task<(ColorImage, [u32; 2])>>,
    // 仅持有按预览区域缩放的纹理，底部的尺寸信息仍显示原始宽高。
    texture: Option<(TextureHandle, [u32; 2])>,
    error: Option<String>,
}

/// 每页只保留一组文件清单。大图只在打开期间持有，缩略图按可见行延迟读取。
#[derive(Default)]
struct Panel {
    query: String,
    loaded: bool,
    inventory: Option<Inventory>,
    scan: Option<Task<Inventory>>,
    picker: Option<Task<Option<files::Import>>>,
    export: Option<Task<()>>,
    clipboard: Option<Task<()>>,
    thumbnails: HashMap<usize, Option<TextureHandle>>,
    decode: Option<Task<(usize, Option<ColorImage>)>>,
    preview: Option<Preview>,
    confirm: Option<Entry>,
    engine: usize,
    error: Option<String>,
    was_busy: bool,
}

impl Panel {
    fn reload(&mut self, ui: &Ui, item: &Instance, kind: Kind) {
        self.loaded = true;
        self.error = None;
        self.decode = None;
        self.preview = None;
        self.confirm = None;
        self.thumbnails.clear();
        self.inventory = None;
        let item = item.clone();
        self.scan = Some(Task::start(ui.ctx(), "扫描实例文件", move |job| {
            files::scan(&item, kind, job)
        }));
    }

    /// 后台不直接覆盖游戏配置。文件选择器关闭时重新判断占用状态，再发布已验证的副本。
    fn poll(&mut self, ui: &Ui, item: &Instance, busy: bool, kind: Kind) -> Result<()> {
        if !self.loaded || (!busy && self.was_busy) {
            self.reload(ui, item, kind);
        }
        self.was_busy = busy;
        if let Some(result) = Task::take(&mut self.scan) {
            let data = result?;
            if self.engine >= data.config.len() {
                self.engine = 0;
            }
            self.inventory = Some(data);
        }
        if let Some(result) = Task::take(&mut self.picker)
            && let Some(staged) = result?
        {
            ensure!(!busy, "实例使用中，已取消导入。");
            staged.publish(item, kind)?;
            self.query.clear();
            self.reload(ui, item, kind);
        }
        if let Some(result) = Task::take(&mut self.export) {
            result?;
        }
        if let Some(result) = Task::take(&mut self.clipboard) {
            result?;
        }
        if let Some(result) = Task::take(&mut self.decode) {
            let (i, data) = result?;
            self.thumbnails.insert(
                i,
                data.map(|img| {
                    ui.ctx()
                        .load_texture("实例缩略图", img, TextureOptions::LINEAR)
                }),
            );
        }
        Ok(())
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        busy: bool,
        kind: Kind,
    ) -> Result<()> {
        let ui = &mut widgets::pane(ui, area, ("instance-media", kind.folder()));
        if let Err(error) = self.poll(ui, item, busy, kind) {
            eprintln!("处理实例媒体文件失败，{error:#}");
            self.error = Some(format!("{error:#}"));
        }
        // 临时移出清单，绘制中不锁定任务状态。刷新的结果下一帧才替换现有索引。
        let inventory = self.inventory.take();
        let result = self.content(ui, area, item, busy, kind, inventory.as_ref());
        if self.scan.is_none() {
            self.inventory = inventory;
        }
        result
    }

    fn content(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        busy: bool,
        kind: Kind,
        data: Option<&Inventory>,
    ) -> Result<()> {
        let top = rect(area.left(), area.top() + 7., area.width(), 35.);
        let mut body =
            Rect::from_min_max(pos2(area.left(), top.bottom() + 9.), area.right_bottom());
        let err = self
            .error
            .as_ref()
            .or_else(|| data.and_then(|d| d.problem.as_ref()));
        if let Some(problem) = err {
            let row = rect(body.left(), body.top(), body.width(), 30.);
            glyph(
                ui,
                "notice",
                centered(row.left_center() + vec2(12., 0.), 17.),
                ERROR,
            );
            line(
                ui,
                row.shrink2(vec2(27., 0.)),
                problem,
                13.,
                false,
                ERROR,
                Align::Min,
            );
            ui.interact(row, ui.id().with("info"), Sense::hover())
                .on_hover_text(problem);
            body.min.y += 32.;
        }
        if let Some(data) = data {
            let needle = self.query.trim().to_lowercase();
            let mut indices: Vec<usize> = data
                .rows
                .iter()
                .enumerate()
                .filter_map(|(i, row)| {
                    (needle.is_empty()
                        || row.name.to_lowercase().contains(&needle)
                        || row.note.to_lowercase().contains(&needle))
                    .then_some(i)
                })
                .collect();
            if let Some(index) = self.preview.as_ref().map(|v| v.index)
                && let Some(pos) = indices.iter().position(|&i| i == index)
            {
                self.viewer(ui, top, body, item, data, &indices, pos, busy)?;
            } else {
                self.toolbar(ui, top, item, busy, kind, Some(data))?;
                if self.scan.is_none() {
                    if indices.is_empty() {
                        let message = if data.rows.is_empty() {
                            format!("还没有{}", kind.title())
                        } else {
                            "没有匹配的文件".to_owned()
                        };
                        placeholder(ui, body, kind.icon(), &message);
                    } else if kind == Kind::Photo {
                        self.gallery(ui, body, item, data, &indices)?;
                    } else {
                        self.packs(ui, body, item, kind, busy, data, &mut indices)?;
                    }
                }
            }
        } else {
            self.toolbar(ui, top, item, busy, kind, None)?;
            if self.scan.is_some() {
                ui.put(centered(body.center(), 28.), Spinner::new().color(MINT));
            }
        }
        self.confirmation(ui, item, busy, kind)
    }

    fn toolbar(
        &mut self,
        ui: &mut Ui,
        top: Rect,
        item: &Instance,
        busy: bool,
        kind: Kind,
        data: Option<&Inventory>,
    ) -> Result<()> {
        let mut x = top.right() - 17.;
        let y = top.center().y;
        let title = kind.title();
        let base = item.game_dir();
        let folder = base.join(kind.folder());
        if widgets::tool(
            ui,
            centered(pos2(x, y), 34.),
            "folder",
            &format!("打开{title}目录"),
            Tone::Tab,
            true,
        ) {
            let _guard = item.cover_guard()?;
            ensure!(dir(&base)?, "游戏目录已变化。");
            if busy {
                ensure!(dir(&folder)?, "实例正在使用，无法新建目录。");
            } else {
                ensure_dir(&folder)?;
            }
            open::that_detached(folder)?;
        }
        x -= 40.;
        if widgets::tool(
            ui,
            centered(pos2(x, y), 34.),
            "refresh",
            "重新扫描",
            Tone::Tab,
            self.scan.is_none(),
        ) {
            self.reload(ui, item, kind);
        }
        if kind != Kind::Photo {
            x -= 40.;
            if self.picker.is_some() {
                ui.put(centered(pos2(x, y), 22.), Spinner::new().color(MINT));
            } else if widgets::tool(
                ui,
                centered(pos2(x, y), 34.),
                "add",
                &format!("从 ZIP 导入{title}"),
                Tone::Plain,
                !busy,
            ) {
                let item = item.clone();
                self.picker = Some(Task::start(ui.ctx(), "导入压缩包", move |job| {
                    files::Import::pick(&item, kind, job)
                }));
            }
        }
        if kind == Kind::Shaders
            && let Some(data) = data
            && data.problem.is_none()
        {
            x -= 21.;
            if let Some(c) = data.config.get(self.engine) {
                let slot = rect(x - 110., top.top(), 104., 34.);
                if data.config.len() > 1 {
                    let pick = btn(
                        ui,
                        slot,
                        "down",
                        c.format.name(),
                        "选择光影加载器配置",
                        Tone::Plain,
                    );
                    Popup::menu(&pick).show(|ui| {
                        for (i, entry) in data.config.iter().enumerate() {
                            if ui
                                .selectable_label(self.engine == i, entry.format.name())
                                .clicked()
                            {
                                self.engine = i;
                                ui.close();
                            }
                        }
                    });
                } else {
                    line(ui, slot, c.format.name(), 14., true, MINT, Align::Center);
                }
            } else {
                let slot = rect(x - 125., top.top(), 120., 34.);
                line(ui, slot, "未检测到加载器", 13., false, AMBER, Align::Center);
                ui.interact(slot, ui.id().with("shader-status"), Sense::hover())
                    .on_hover_text(
                        "安装 Iris、Oculus 或 OptiFine 并启动一次游戏后，可在此切换光影包。",
                    );
            }
            x -= 127.;
        }
        if let Some(data) = data {
            let count = rect(x - 81., top.top(), 59., top.height());
            line(
                ui,
                count,
                &format!("{} 项", data.rows.len()),
                13.,
                false,
                MUTED,
                Align::Center,
            );
        }
        let field = rect(
            top.left(),
            top.top(),
            (x - 90. - top.left()).min(344.),
            top.height(),
        );
        design::search(
            ui,
            field,
            "filter",
            &mut self.query,
            &format!("搜索{title}"),
        );
        Ok(())
    }

    fn thumbnail(
        &mut self,
        ui: &Ui,
        item: &Instance,
        kind: Kind,
        i: usize,
        entry: &Entry,
        area: Rect,
    ) {
        if let Some(Some(image)) = self.thumbnails.get(&i) {
            let size = image.size_vec2();
            let ratio = (area.width() / size.x).min(area.height() / size.y);
            ui.painter().image(
                image.id(),
                Rect::from_center_size(area.center(), size * ratio),
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::WHITE,
            );
            return;
        }
        glyph(ui, kind.icon(), centered(area.center(), 26.), MUTED);
        if self.decode.is_some()
            || self.thumbnails.contains_key(&i)
            || entry.error
            || !ui.is_rect_visible(area)
        {
            return;
        }
        // 单个窗口限制解码并发。滚动后优先加载新视口，避免预先缓存整套图库。
        let max = if kind == Kind::Photo { 320. } else { 96. };
        let fit = |v: f32| (v * ui.ctx().pixels_per_point()).ceil().clamp(1., max) as u32;
        let bounds = [fit(area.width()), fit(area.height())];
        let entry = entry.clone();
        let item = item.clone();
        self.decode = Some(Task::start(ui.ctx(), "加载缩略图", move |job| {
            let pixels = files::picture(&item, kind, &entry, Some(bounds), job)
                .ok()
                .map(|(image, _)| image);
            Ok((i, pixels))
        }));
    }

    fn packs(
        &mut self,
        ui: &mut Ui,
        body: Rect,
        item: &Instance,
        kind: Kind,
        busy: bool,
        data: &Inventory,
        ids: &mut [usize],
    ) -> Result<()> {
        let config = data.config.get(self.engine);
        if let Some(c) = config {
            ids.sort_by_key(|&i| c.rank(&data.rows[i].name).unwrap_or(usize::MAX));
        }
        let enabled = ids
            .iter()
            .take_while(|&&i| config.is_some_and(|c| c.rank(&data.rows[i].name).is_some()))
            .count();
        let mut action = None;
        let pane = &mut widgets::pane(ui, body, "files");
        pane.spacing_mut().item_spacing.y = 0.;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(pane, 61., ids.len(), |ui, range| {
                // 视口两侧各多留一行，短距离反向滚动不必再次解码。
                let keep = &ids[range.start.saturating_sub(1)..(range.end + 1).min(ids.len())];
                self.thumbnails.retain(|id, _| keep.contains(id));
                for p in range {
                    let i = ids[p];
                    let entry = &data.rows[i];
                    let active = p < enabled;
                    let row = widgets::slot(ui, 61.).shrink2(vec2(0., 2.));
                    let y = row.center().y;
                    let writable = !busy && config.is_some() && (!entry.error || active);
                    // 开关及名称共享一个区域，排序、导出和回收按钮不会触发启停。
                    let label = rect(row.left(), row.top(), row.width() - 167., row.height());
                    let tip = if busy {
                        "请先退出游戏"
                    } else if entry.error {
                        &entry.note
                    } else if active {
                        "停用"
                    } else if config.is_none() {
                        "当前没有可用配置"
                    } else {
                        "启用"
                    };
                    // 提示区同时显示完整名称和点击行为，长文件名无需撑开列宽。
                    let detail = format!("{}   ·   {}", entry.size(), entry.note);
                    let hint = if entry.error {
                        format!("{}\n{detail}", entry.name)
                    } else {
                        format!("{}\n{detail}\n{tip}", entry.name)
                    };
                    let response = if writable {
                        hit(ui, label, ("pack", i), &hint)
                    } else {
                        ui.interact(label, ui.id().with(("pack", i)), Sense::hover())
                            .on_hover_text(hint)
                    };
                    if active {
                        ui.painter().rect_filled(row, 8, design::SELECTED);
                    }
                    design::row_highlight(ui, row, response.hovered(), HOVER);
                    self.thumbnail(
                        ui,
                        item,
                        kind,
                        i,
                        entry,
                        centered(pos2(row.left() + 29., y), 40.),
                    );
                    let info = rect(row.left() + 60., y - 21., label.width() - 116., 22.);
                    line(
                        ui,
                        info,
                        &entry.name,
                        14.,
                        true,
                        if active { MINT } else { TEXT },
                        Align::Min,
                    );
                    line(
                        ui,
                        info.translate(vec2(0., 21.)),
                        &detail,
                        13.,
                        false,
                        if entry.error { ERROR } else { MUTED },
                        Align::Min,
                    );
                    design::paint_switch(
                        ui,
                        Rect::from_center_size(pos2(label.right() - 24., y), vec2(33., 18.)),
                        active,
                        writable,
                    );
                    if response.clicked() {
                        action = Some((i, None));
                    }
                    let mut side = widgets::pane(ui, row, ("file-actions", i));
                    let mut tool = |offset, key, tip, enabled| {
                        widgets::tool(
                            &mut side,
                            centered(pos2(row.right() - offset, y), 31.),
                            key,
                            tip,
                            Tone::Tab,
                            enabled,
                        )
                    };
                    if active
                        && config.is_some_and(Config::multiple)
                        && self.query.trim().is_empty()
                    {
                        if tool(143., "up", "提高优先级", !busy && p > 0) {
                            action = Some((i, Some(ids[p - 1])));
                        }
                        if tool(113., "down", "降低优先级", !busy && p + 1 < enabled) {
                            action = Some((i, Some(ids[p + 1])));
                        }
                    }
                    if entry.stamp.folder {
                        if tool(78., "folder", "查看包目录", true) {
                            action = Some((i, Some(i)));
                        }
                    } else if tool(78., "download", "另存压缩包", self.export.is_none()) {
                        self.save_as(ui, item, kind, entry);
                    }
                    if tool(
                        32.,
                        "trash",
                        if active {
                            "请先停用"
                        } else {
                            "移到回收站"
                        },
                        !busy && !active && data.problem.is_none(),
                    ) {
                        self.confirm = Some(entry.clone());
                    }
                }
            });
        if let Some((index, other)) = action {
            let file = &data.rows[index];
            let path = file.check(item, kind)?;
            if other == Some(index) {
                open::that_detached(path)?;
            } else if let Some(config) = config {
                config.change(item, &file.name, other.map(|i| data.rows[i].name.as_str()))?;
                self.reload(ui, item, kind);
            }
        }
        Ok(())
    }

    fn gallery(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        data: &Inventory,
        ids: &[usize],
    ) -> Result<()> {
        let pane = &mut widgets::pane(ui, area, "photos");
        pane.spacing_mut().item_spacing.y = 0.;
        let cols = ((area.width() - 6.) / 168.).floor().max(1.) as usize;
        let width = (area.width() - 8.) / cols as f32;
        let height = (width - 12.) * 9. / 16. + 39.;
        let mut open = None;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(pane, height, ids.len().div_ceil(cols), |ui, range| {
                // 截图比包图标更大，按可见行和左右相邻的两张裁剪缓存。
                let start = (range.start * cols).saturating_sub(2);
                let keep = &ids[start..(range.end * cols + 2).min(ids.len())];
                self.thumbnails.retain(|id, _| keep.contains(id));
                for r in range {
                    let row = widgets::slot(ui, height);
                    for col in 0..cols {
                        let Some(&index) = ids.get(r * cols + col) else {
                            break;
                        };
                        let entry = &data.rows[index];
                        let tile = rect(
                            row.left() + col as f32 * width,
                            row.top(),
                            width - 8.,
                            height - 8.,
                        );
                        let button = hit(
                            ui,
                            tile,
                            ("screenshot", index),
                            &format!("{}\n{}", entry.name, entry.size()),
                        );
                        ui.painter().rect_filled(
                            tile,
                            8,
                            if button.hovered() { HOVER } else { PANEL },
                        );
                        let image = rect(
                            tile.left() + 2.,
                            tile.top() + 2.,
                            tile.width() - 4.,
                            tile.height() - 32.,
                        );
                        ui.painter().rect_filled(image, 5, BG);
                        self.thumbnail(ui, item, Kind::Photo, index, entry, image);
                        // 原版截图文件名以日期时间命名。截去扩展名，悬浮显示完整文件名和大小。
                        let title = entry
                            .name
                            .rsplit_once('.')
                            .map_or(entry.name.as_str(), |(name, _)| name);
                        line(
                            ui,
                            rect(tile.left() + 5., image.bottom(), tile.width() - 10., 29.),
                            title,
                            13.,
                            false,
                            TEXT,
                            Align::Center,
                        );
                        if button.clicked() {
                            open = Some(index);
                        }
                    }
                }
            });
        if let Some(index) = open {
            self.preview(ui, area, item, data, index);
        }
        Ok(())
    }

    fn preview(&mut self, ui: &Ui, area: Rect, item: &Instance, data: &Inventory, index: usize) {
        self.decode = None;
        // 大图独占预览区域，缩略图等回到列表时按可见范围重新读取。
        self.thumbnails.clear();
        // 扣除底部翻页栏后按当前屏幕的实际像素取样。与文章大图沿用相同的预览上限。
        let scale = ui.ctx().pixels_per_point();
        let bounds = [
            (area.width() * scale).ceil().clamp(1., 1440.) as u32,
            ((area.height() - 35.) * scale).ceil().clamp(1., 960.) as u32,
        ];
        let item = item.clone();
        let row = data.rows[index].clone();
        self.preview = Some(Preview {
            index,
            load: Some(Task::start(ui.ctx(), "读取截图", move |job| {
                files::picture(&item, Kind::Photo, &row, Some(bounds), job)
            })),
            texture: None,
            error: None,
        });
    }

    /// 页面内预览保持原图比例。键盘可直接切换相邻图片，复制使用原像素，不取显示区域截图。
    fn viewer(
        &mut self,
        ui: &mut Ui,
        top: Rect,
        area: Rect,
        item: &Instance,
        data: &Inventory,
        ids: &[usize],
        pos: usize,
        busy: bool,
    ) -> Result<()> {
        let Some(preview) = self.preview.as_mut() else {
            return Ok(());
        };
        let current = &data.rows[preview.index];
        if let Some(out) = Task::take(&mut preview.load) {
            match out {
                Ok((pixels, source)) => {
                    let texture = ui
                        .ctx()
                        .load_texture("实例截图", pixels, TextureOptions::LINEAR);
                    preview.texture = Some((texture, source));
                }
                Err(e) => preview.error = Some(format!("无法预览此图，{e:#}")),
            }
        }
        let y = top.center().y;
        let key = |key: Key| {
            design::accepts_shortcuts(ui)
                && !ui.ctx().wants_keyboard_input()
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, key))
        };
        let prev = key(Key::ArrowLeft);
        let next = key(Key::ArrowRight);
        if btn(
            ui,
            centered(pos2(top.left() + 16., y), 32.),
            "grid",
            "",
            "返回截图列表  Esc",
            Tone::Tab,
        )
        .clicked()
            || (self.confirm.is_none() && key(Key::Escape))
        {
            self.preview = None;
            return Ok(());
        }
        let title = rect(
            top.left() + 40.,
            top.top(),
            top.width() - 190.,
            top.height(),
        );
        line(ui, title, &current.name, 14., true, TEXT, Align::Min);
        ui.interact(title, ui.id().with("title"), Sense::hover())
            .on_hover_text(&current.name);
        if widgets::tool(
            ui,
            centered(pos2(top.right() - 126., y), 32.),
            "open",
            "使用系统应用打开",
            Tone::Tab,
            true,
        ) {
            let path = current.check(item, Kind::Photo)?;
            open::that_detached(path)?;
        }
        if widgets::tool(
            ui,
            centered(pos2(top.right() - 90., y), 32.),
            "copy",
            "复制原图",
            Tone::Tab,
            preview.texture.is_some() && self.clipboard.is_none(),
        ) {
            // 仅在复制时重新核验文件并读取原像素。复制完成后任务不再持有位图。
            let ctx = ui.ctx().clone();
            let item = item.clone();
            let entry = current.clone();
            self.clipboard = Some(Task::start(ui.ctx(), "复制原图", move |job| {
                let (image, _) = files::picture(&item, Kind::Photo, &entry, None, job)?;
                job.check()?;
                ctx.copy_image(image);
                Ok(())
            }));
        }
        let export = widgets::tool(
            ui,
            centered(pos2(top.right() - 54., y), 32.),
            "download",
            "另存图片",
            Tone::Tab,
            self.export.is_none(),
        );
        if widgets::tool(
            ui,
            centered(pos2(top.right() - 18., y), 32.),
            "trash",
            "移到回收站",
            Tone::Tab,
            !busy,
        ) {
            self.confirm = Some(current.clone());
        }
        let mut frame = area;
        frame.max.y -= 35.;
        ui.painter().rect_filled(frame, 9, BG);
        let mut message = format!("{} / {}    ·    {}", pos + 1, ids.len(), current.size());
        if let Some((image, [width, height])) = &preview.texture {
            let sz = vec2(*width as f32, *height as f32);
            let scale = (frame.width() / sz.x).min(frame.height() / sz.y).min(1.);
            let bounds = Rect::from_center_size(frame.center(), sz * scale);
            ui.painter().image(
                image.id(),
                bounds,
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::WHITE,
            );
            message.push_str(&format!("    ·    {width} × {height} px"));
        } else if let Some(problem) = &preview.error {
            placeholder(ui, frame, "notice", problem);
        } else {
            ui.put(centered(frame.center(), 34.), Spinner::new().color(MINT));
        }
        let bottom = rect(area.left(), frame.bottom() + 2., area.width(), 32.);
        line(
            ui,
            bottom.shrink2(vec2(45., 0.)),
            &message,
            13.,
            false,
            MUTED,
            Align::Center,
        );
        if export {
            self.save_as(ui, item, Kind::Photo, current);
        }
        if (widgets::tool(
            ui,
            centered(bottom.left_center() + vec2(17., 0.), 32.),
            "back",
            "上一张",
            Tone::Tab,
            pos > 0,
        ) || prev)
            && pos > 0
        {
            self.preview(ui, area, item, data, ids[pos - 1]);
        }
        if (widgets::tool(
            ui,
            centered(bottom.right_center() - vec2(17., 0.), 32.),
            "forward",
            "下一张",
            Tone::Tab,
            pos + 1 < ids.len(),
        ) || next)
            && pos + 1 < ids.len()
        {
            self.preview(ui, area, item, data, ids[pos + 1]);
        }
        Ok(())
    }

    fn save_as(&mut self, ui: &Ui, item: &Instance, kind: Kind, row: &Entry) {
        let item = item.clone();
        let entry = row.clone();
        self.export = Some(Task::start(ui.ctx(), "另存为", move |job| {
            files::export(&item, kind, &entry, job)
        }));
    }

    fn confirmation(&mut self, ui: &mut Ui, item: &Instance, busy: bool, kind: Kind) -> Result<()> {
        let Some(row) = self.confirm.as_ref() else {
            return Ok(());
        };
        let mut yes = false;
        let mut cancel = false;
        let modal = Modal::new(ui.id().with("recycle-media")).show(ui.ctx(), |ui| {
            ui.set_width(356.);
            ui.heading(format!("将{}移到回收站？", kind.title()));
            ui.add_space(8.);
            ui.label(&row.name);
            if row.stamp.folder {
                ui.colored_label(AMBER, "该文件夹及其所有内容都将一起移动。");
            }
            ui.add_space(12.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                yes = ui
                    .add_enabled(!busy, Button::new("移到回收站").fill(ERROR))
                    .clicked();
                cancel = ui.button("取消").clicked();
            });
        });
        if yes && !busy {
            // 确认后再核对文件状态及所有光影引擎，防止移走其他配置中仍启用的包。
            let row = self.confirm.take().expect("已确认回收对象");
            let _guard = item.cover_guard()?;
            let path = row.check(item, kind)?;
            let configs = config::configs(&item.game_dir(), kind)?;
            ensure!(
                !configs.iter().any(|c| c.rank(&row.name).is_some()),
                "请先在对应配置中停用该包。"
            );
            trash::delete(path).context("无法将该项目移到系统回收站。")?;
            self.reload(ui, item, kind);
        } else if cancel || modal.should_close() {
            self.confirm = None;
        }
        Ok(())
    }
}

fn placeholder(ui: &Ui, body: Rect, icon: &str, text: &str) {
    let mid = body.center();
    glyph(ui, icon, centered(mid - vec2(0., 18.), 38.), MUTED);
    let caption = rect(body.left(), mid.y + 11., body.width(), 30.);
    line(ui, caption, text, 14., false, MUTED, Align::Center);
    ui.interact(caption, ui.id().with("empty"), Sense::hover())
        .on_hover_text(text);
}
