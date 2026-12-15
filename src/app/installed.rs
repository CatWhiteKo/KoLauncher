//! 实例内的模组管理。浏览仅依赖本地目录，用户主动检查更新时才向平台请求版本信息。
use super::*;
use super::{
    browser::bytes_text,
    tasks::{Batch, ModChange},
};
use packs::{managed::Item, updates::Available};

#[derive(Default)]
pub(super) struct List {
    items: Vec<Item>,
    // 按内容摘要缓存可见行的纹理。启停改名时复用，同名文件被替换时自动换图。
    icons: HashMap<String, TextureHandle>,
    scan: Option<Task<Vec<Item>>>,
    error: String,
    filter: String,
    tab: usize,
    reset: bool,
    // 用真实文件名区分内容相同的两份文件，锚点始终随筛选结果校正。
    selection: Selection,
    // 更新检查按本地摘要归属。不同实例及不同文件内容的结果绝不混用。
    checks: HashMap<String, Result<bool, String>>,
    batch: Option<Task<()>>,
    results: Option<Receiver<(String, Result<bool, String>)>>,
    dialog: Option<Dialog>,
}

struct Dialog {
    target: Instance,
    item: Item,
    action: Action,
}

enum Action {
    Delete,
    DeleteMany(Vec<Item>),
    Checking(Option<Task<Available>>),
    Versions(Result<Box<Available>>),
}

enum Click {
    Select,
    Toggle,
    Update,
    Delete,
}

#[derive(Default)]
struct Selection {
    files: HashSet<String>,
    anchor: Option<String>,
}

// 未选、部分选中和全部选中使用统一尺寸。点击区域由外层行提供，方便点选文字。
fn checkbox(ui: &Ui, center: Pos2, checked: bool, partial: bool, hover: bool) {
    let area = centered(center, 18.);
    if checked || partial {
        ui.painter().rect_filled(area, 5, MINT);
        glyph(
            ui,
            if partial { "minimize" } else { "check" },
            area.shrink(1.),
            BG,
        );
    } else {
        ui.painter().rect_stroke(
            area,
            5,
            Stroke::new(1.4_f32, if hover { MINT } else { MUTED }),
            StrokeKind::Inside,
        );
    }
}

impl Selection {
    // Shift 沿当前可见顺序扩选。再次点选同一行可单独取消，不影响其他已选项。
    fn click(&mut self, found: &[&Item], file: String, shift: bool) {
        if shift
            && let Some(start) = found
                .iter()
                .position(|item| self.anchor.as_ref() == Some(&item.file))
            && let Some(end) = found.iter().position(|item| item.file == file)
        {
            self.files.extend(
                found[start.min(end)..=start.max(end)]
                    .iter()
                    .map(|i| i.file.clone()),
            );
            return;
        }
        if !self.files.remove(&file) {
            self.files.insert(file.clone());
        }
        self.anchor = Some(file);
    }

    fn toolbar(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        found: &[&Item],
        can_update: bool,
    ) -> Option<Batch> {
        // 搜索或切换分类后移除隐藏项，批量删除绝不能误伤当前列表外的文件。
        let visible: HashSet<_> = found.iter().map(|item| &item.file).collect();
        self.files.retain(|file| visible.contains(file));
        if self
            .anchor
            .as_ref()
            .is_some_and(|file| !visible.contains(file))
        {
            self.anchor = None;
        }
        let keys = ui.is_enabled() && accepts_shortcuts(ui) && !ui.ctx().wants_keyboard_input();
        let select_all = keys && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::A));
        let x = area.left();
        let y = area.top();
        let control = hit(
            ui,
            rect(x, y, 170., 36.),
            "select-visible",
            "全选当前结果 (Ctrl+A) · 清空选择 (Esc)",
        );
        if select_all || (control.clicked() && self.files.len() < found.len()) {
            self.files = found.iter().map(|i| i.file.clone()).collect();
            self.anchor = None;
        } else if control.clicked()
            || (keys
                && !self.files.is_empty()
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)))
        {
            *self = Self::default();
        }
        let count = self.files.len();
        let all = count > 0 && count == found.len();
        let label = if count == 0 {
            "全选".to_owned()
        } else {
            format!("已选 {count} / {}", found.len())
        };
        checkbox(
            ui,
            pos2(x + 21., y + 18.),
            all,
            count > 0 && !all,
            control.hovered(),
        );
        line(
            ui,
            rect(x + 42., y, 128., 36.),
            &label,
            14.,
            false,
            if count > 0 { MINT } else { MUTED },
            Align::Min,
        );
        control.widget_info(|| {
            WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), all, &label)
        });
        // 混合选择时两个方向都可用，只处理需要变更的文件。
        if count > 0 {
            for (index, enabled, label) in [(0., true, "启用"), (1., false, "禁用")] {
                let button = rect(x + 174. + index * 80., y, 72., 36.);
                let mut child = ui.new_child(UiBuilder::new().max_rect(button));
                if !found
                    .iter()
                    .any(|i| self.files.contains(&i.file) && i.enabled != enabled)
                {
                    child.disable();
                }
                if btn(&child, button, "", label, "", Tone::Plain).clicked() {
                    return Some(Batch::Enable(enabled));
                }
            }
            if btn(
                ui,
                rect(x + 334., y, 38., 36.),
                "trash",
                "",
                "删除所选模组",
                Tone::Plain,
            )
            .clicked()
            {
                return Some(Batch::Recycle);
            }
        }
        // 全部更新始终独立于当前搜索与勾选，允许直接从未检查状态启动。
        let update = rect(area.right() - 122., y, 122., 36.);
        let mut child = ui.new_child(UiBuilder::new().max_rect(update));
        if !can_update {
            child.disable();
        }
        btn(
            &child,
            update,
            "update",
            "全部更新",
            "更新整个实例的兼容模组，保留启用状态",
            Tone::Active,
        )
        .clicked()
        .then_some(Batch::UpdateAll)
    }
}

impl List {
    pub(super) fn leave(&mut self) {
        // 离页取消只读操作，已开始的写入由 Launcher 持有直至提交或回退。
        self.selection = Selection::default();
        self.scan = None;
        self.batch = None;
        self.results = None;
        self.dialog = None;
    }

    pub(super) fn reload(&mut self, ctx: &Context, root: &Path, instance: &Instance) {
        self.start_scan(ctx, root, instance, Vec::new());
    }

    pub(super) fn after_change(&mut self, ctx: &Context, root: &Path, instance: &Instance) {
        // 一次启停只影响少量文件。保留旧列表供浏览，只重新解析确实发生变化的文件。
        self.start_scan(ctx, root, instance, self.items.clone());
    }

    fn start_scan(&mut self, ctx: &Context, root: &Path, instance: &Instance, previous: Vec<Item>) {
        self.leave();
        self.error.clear();
        let root = root.to_owned();
        let target = instance.target();
        self.scan = Some(Task::start(ctx, "读取模组", move |job| {
            if previous.is_empty() {
                packs::managed::scan(&root, &target, job)
            } else {
                packs::managed::rescan(&root, &target, &previous, job)
            }
        }));
    }

    fn poll(&mut self, app: &mut Launcher) {
        if let Some(result) = Task::take(&mut self.scan) {
            match result {
                Ok(items) => {
                    let present: HashSet<_> = items.iter().map(|i| &i.sha1).collect();
                    self.checks.retain(|hash, _| present.contains(hash));
                    self.icons.retain(|hash, _| present.contains(hash));
                    self.items = items;
                }
                Err(e) => {
                    self.items.clear();
                    self.icons.clear();
                    self.error = format!("{e:#}");
                    eprintln!("读取实例模组失败，{}", self.error);
                }
            }
        }
        // 完成信号到达后再清空队列，最后一个文件的结果不能因线程已经退出而丢失。
        let done = Task::take(&mut self.batch);
        if let Some(rx) = &self.results {
            self.checks.extend(rx.try_iter());
        }
        if let Some(result) = done {
            self.results = None;
            app.report(result);
        }
    }

    fn check_all(&mut self, ctx: &Context, instance: &Instance) {
        // 使用单一后台线程依次查询，复用连接池；仅传回是否可更新，避免保留整包发布清单。
        let target = instance.target();
        let items = self.items.clone();
        self.checks.clear();
        let (tx, rx) = mpsc::channel();
        self.results = Some(rx);
        packs::refresh();
        self.batch = Some(Task::start(ctx, "检查模组更新", move |job| {
            packs::updates::check_many(&items, &target, job, |item, result| {
                let status = result.map_err(|err| format!("{err:#}"));
                let _ = tx.send((item.sha1.clone(), status));
            })
        }));
    }

    pub(super) fn show(
        &mut self,
        app: &mut Launcher,
        ui: &mut Ui,
        area: Rect,
        instance: &Instance,
    ) {
        self.poll(app);
        let x = area.left() + 32.;
        let y = area.top() + 128.;
        let right = area.right() - 32.;
        let busy = app.transfer.is_some() || app.in_use(&instance.id) || self.scan.is_some();
        let total = self.items.len();
        let active = self.items.iter().filter(|i| i.enabled).count();
        let newer = self
            .items
            .iter()
            .filter(|i| matches!(self.checks.get(&i.sha1), Some(Ok(true))))
            .count();
        // 顶栏固定宽度，异步返回的计数不会推动搜索框或工具按钮。
        let show_updates = newer > 0 || self.tab == 3 || self.batch.is_some();
        let tabs = if show_updates { 4 } else { 3 };
        let width = ((right - x - 330.) / tabs as f32).clamp(88., 105.);
        let end = x + tabs as f32 * width + 8.;
        ui.painter()
            .rect_filled(rect(x, y, end - x, 40.), 11, PANEL);
        for (i, (label, count)) in [
            ("全部", total),
            ("已启用", active),
            ("已禁用", total - active),
            ("可更新", newer),
        ]
        .into_iter()
        .take(tabs)
        .enumerate()
        {
            let tone = if self.tab == i {
                Tone::Active
            } else {
                Tone::Tab
            };
            if btn(
                ui,
                rect(x + 4. + i as f32 * width, y + 4., width - 1., 32.),
                "",
                &format!("{label}  {count}"),
                "",
                tone,
            )
            .clicked()
            {
                self.tab = i;
                self.reset = true;
            }
        }
        self.reset |= search(
            ui,
            rect(end + 12., y, right - end - 154., 40.),
            "local-mods",
            &mut self.filter,
            "搜索模组或文件名",
        )
        .changed();
        let check = rect(right - 132., y + 1., 38., 38.);
        if let Some(task) = &self.batch {
            let progress = task.job.snapshot();
            let tip = format!("正在检查 {}/{}，点击停止", progress.done, total);
            if btn(ui, check, "close", "", &tip, Tone::Plain).clicked() {
                self.batch = None;
                self.results = None;
            }
            let ratio = progress.done as f32 / total.max(1) as f32;
            ui.painter()
                .rect_filled(rect(x, y + 46., (right - x) * ratio, 2.), 1, MINT);
        } else {
            let mut controls = ui.new_child(UiBuilder::new().max_rect(check));
            if busy || total == 0 || instance.loader.is_empty() {
                controls.disable();
            }
            if btn(
                &controls,
                check,
                "inspect",
                "",
                "检查全部更新，未登记的模组按 SHA-1 在 Modrinth 上识别",
                Tone::Plain,
            )
            .clicked()
            {
                self.check_all(&app.ctx, instance);
            }
        }
        if btn(
            ui,
            rect(right - 85., y + 1., 38., 38.),
            "folder",
            "",
            "打开 mods 目录",
            Tone::Plain,
        )
        .clicked()
        {
            app.folder(&instance.game_dir().join("mods"));
        }
        let refresh = rect(right - 38., y + 1., 38., 38.);
        if self.scan.is_some() {
            ui.put(refresh, Spinner::new().size(18.).color(MINT));
        } else if btn(ui, refresh, "refresh", "", "刷新本地模组", Tone::Plain).clicked() {
            self.reload(&app.ctx, &app.lib.root, instance);
            return;
        }

        let query = self.filter.trim().to_lowercase();
        let found: Vec<_> = self
            .items
            .iter()
            .filter(|item| {
                let visible = match self.tab {
                    1 => item.enabled,
                    2 => !item.enabled,
                    3 => matches!(self.checks.get(&item.sha1), Some(Ok(true))),
                    _ => true,
                };
                visible
                    && (query.is_empty()
                        || [&item.name, &item.file, &item.version]
                            .iter()
                            .any(|s| s.to_lowercase().contains(&query)))
            })
            .collect();
        let strip = rect(x, y + 52., right - x, 36.);
        let mut bar = ui.new_child(UiBuilder::new().max_rect(strip));
        if busy || total == 0 {
            bar.disable();
        }
        let can_update = self.batch.is_none() && !instance.loader.is_empty();
        if let Some(action) = self.selection.toolbar(&mut bar, strip, &found, can_update) {
            let items = if matches!(action, Batch::UpdateAll) {
                self.items.clone()
            } else {
                found
                    .iter()
                    .copied()
                    .filter(|item| self.selection.files.contains(&item.file))
                    .cloned()
                    .collect()
            };
            // 固定用户点击时的目标清单，后续检查结果和筛选变化不能增加待删除的项目。
            if matches!(action, Batch::Recycle) {
                if let Some(first) = items.first() {
                    self.dialog = Some(Dialog {
                        target: instance.clone(),
                        item: first.clone(),
                        action: Action::DeleteMany(items),
                    });
                }
            } else {
                self.batch = None;
                self.results = None;
                let result = app.change_mods(instance, items, action);
                app.report(result);
            }
            return;
        }
        let body = rect(x, y + 96., right - x, area.bottom() - y - 113.);
        let mut view = ui.new_child(
            UiBuilder::new()
                .max_rect(body)
                .id_salt(("mod-list", &instance.id)),
        );
        view.set_clip_rect(body.intersect(ui.clip_rect()));
        if found.is_empty() {
            let (hint, color) = if self.scan.is_some() {
                ("正在读取模组…", MUTED)
            } else if !self.error.is_empty() {
                (self.error.as_str(), ERROR)
            } else if total == 0 {
                ("此实例尚未安装模组", MUTED)
            } else if self.tab == 3 && self.batch.is_some() {
                ("正在检查模组更新…", MUTED)
            } else if self.tab == 3 && query.is_empty() {
                ("暂无可用更新", MUTED)
            } else {
                ("没有匹配的模组", MUTED)
            };
            view.centered_and_justified(|ui| {
                ui.add(Label::new(RichText::new(hint).color(color).size(15.)).wrap())
            });
            return;
        }
        // 保留滚动位置。只在条件变化时归顶，切换某一行不应让整个列表跳回开头。
        let mut action = None;
        view.spacing_mut().item_spacing.y = 0.;
        let mut scroll = ScrollArea::vertical().auto_shrink([false, false]);
        if std::mem::take(&mut self.reset) {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        scroll.show_rows(&mut view, 68., found.len(), |ui, range| {
            for i in range {
                let item = found[i];
                // 后台已完成解码和缩放，只有第一次显示的行需要上传纹理。
                if let Some(icon) = &item.icon
                    && !self.icons.contains_key(&item.sha1)
                {
                    let size = [icon.width() as usize, icon.height() as usize];
                    let image = ColorImage::from_rgba_unmultiplied(size, icon.as_raw());
                    let texture = ui
                        .ctx()
                        .load_texture("模组图标", image, TextureOptions::LINEAR);
                    self.icons.insert(item.sha1.clone(), texture);
                }
                let (row, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 68.), Sense::hover());
                let mut child = ui.new_child(UiBuilder::new().max_rect(row).id_salt(&item.file));
                if busy {
                    child.disable();
                }
                if let Some(click) = Self::row(
                    &child,
                    row.shrink2(vec2(1., 2.)),
                    item,
                    instance,
                    self.selection.files.contains(&item.file),
                    self.checks.get(&item.sha1),
                    self.icons.get(&item.sha1),
                ) {
                    action = Some((item.clone(), click));
                }
            }
        });
        let Some((item, click)) = action else { return };
        let action = match click {
            Click::Select => {
                self.selection
                    .click(&found, item.file, ui.input(|i| i.modifiers.shift));
                return;
            }
            Click::Toggle => {
                let result = app.change_mod(instance, item, ModChange::Toggle);
                app.report(result);
                return;
            }
            Click::Delete => Action::Delete,
            Click::Update => {
                if instance.loader.is_empty() {
                    app.warn("原版实例尚未安装模组加载器，请先通过模组下载页添加加载器。");
                    return;
                }
                if matches!(self.checks.get(&item.sha1), Some(Ok(false) | Err(_))) {
                    // 重试时无视上次的短时缓存，避免提示刷新成功却一直看到旧清单。
                    packs::refresh();
                }
                let local = item.clone();
                let target = instance.target();
                Action::Checking(Some(Task::start(&app.ctx, "检查版本", move |job| {
                    packs::updates::check(&local, &target, job)
                })))
            }
        };
        self.dialog = Some(Dialog {
            target: instance.clone(),
            item,
            action,
        });
    }

    fn row(
        ui: &Ui,
        row: Rect,
        item: &Item,
        instance: &Instance,
        selected: bool,
        check: Option<&Result<bool, String>>,
        icon: Option<&TextureHandle>,
    ) -> Option<Click> {
        let y = row.center().y;
        let x = row.left();
        let right = row.right();
        let hovered = ui.rect_contains_pointer(row);
        if selected || hovered {
            ui.painter()
                .rect_filled(row, 10, if selected { SELECTED } else { HOVER });
        } else {
            ui.painter().hline(
                x + 92. ..=right - 12.,
                row.bottom(),
                Stroke::new(1.0_f32, Color32::from_white_alpha(21)),
            );
        }
        let (symbol, color, source) = match item.source {
            Some(Source::Modrinth) => ("mountain", MINT, "Modrinth"),
            Some(Source::CurseForge) => ("package", AMBER, "CurseForge"),
            _ => ("mods", MUTED, "本地模组"),
        };
        // 行首复选框和标题均可多选，右侧操作区保留独立命中范围。
        let pick = hit(
            ui,
            rect(x, row.top(), 42., row.height()),
            "select",
            "选择模组 · Shift 连选",
        );
        checkbox(ui, pos2(x + 20., y), selected, false, pick.hovered());
        pick.widget_info(|| {
            WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), selected, &item.name)
        });
        let tile = centered(pos2(x + 61., y), 39.);
        if let Some(texture) = icon {
            // 保持宽高比并居中。禁用状态只降低不透明度，仍能辨认原图。
            let size = texture.size_vec2();
            let scale = tile.width() / size.x.max(size.y);
            let art = Rect::from_center_size(tile.center(), size * scale);
            Image::new((texture.id(), art.size()))
                .corner_radius(6)
                .tint(Color32::from_white_alpha(if item.enabled {
                    255
                } else {
                    115
                }))
                .paint_at(ui, art);
        } else {
            // 未声明图标或图片损坏时沿用来源标志，悬停始终显示平台名称。
            ui.painter().rect_filled(
                tile,
                10,
                if item.enabled {
                    color.gamma_multiply(0.13)
                } else {
                    PANEL
                },
            );
            glyph(
                ui,
                symbol,
                tile.shrink(8.),
                if item.enabled { color } else { MUTED },
            );
        }
        ui.interact(tile, ui.id().with("platform"), Sense::hover())
            .on_hover_text(source);

        // 名称和文件名各占一行，预留固定的体积、更新、回收和开关区域。
        let width = row.width() - 384.;
        let name = rect(x + 92., y - 24., width, 26.);
        let title = if item.version.is_empty() || item.name.contains(&item.version) {
            item.name.clone()
        } else {
            format!("{}   ·   {}", item.name, item.version)
        };
        line(
            ui,
            name,
            &title,
            16.,
            true,
            if item.enabled { TEXT } else { MUTED },
            Align::Min,
        );
        let details = rect(x + 92., y + 2., width, 23.);
        line(ui, details, &item.file, 13., false, MUTED, Align::Min);
        let title_click = hit(ui, name.union(details), "details", "")
            .on_hover_text(format!("{title}\n{}", item.file));
        if pick.clicked() || title_click.clicked() {
            return Some(Click::Select);
        }
        line(
            ui,
            rect(right - 289., y - 16., 99., 32.),
            &if item.size < 1024 {
                format!("{} B", item.size)
            } else {
                bytes_text(item.size)
            },
            13.,
            false,
            MUTED,
            Align::Max,
        );

        let (key, tip, tone) = match check {
            Some(Ok(true)) => ("update", "选择更新版本", Tone::Active),
            Some(Ok(false)) => ("check", "未发现兼容更新，点击重新检查", Tone::Tab),
            Some(Err(error)) => ("notice", error.as_str(), Tone::Tab),
            None if instance.loader.is_empty() => ("update", "需先安装加载器", Tone::Tab),
            None if item.source.is_none() => {
                ("update", "通过文件 SHA-1 在 Modrinth 检查更新", Tone::Tab)
            }
            None => ("update", "检查更新", Tone::Tab),
        };
        if btn(ui, centered(pos2(right - 149., y), 38.), key, "", tip, tone).clicked() {
            return Some(Click::Update);
        }
        if btn(
            ui,
            centered(pos2(right - 103., y), 38.),
            "trash",
            "",
            "删除模组",
            Tone::Tab,
        )
        .clicked()
        {
            return Some(Click::Delete);
        }
        let track = rect(right - 62., y - 11., 41., 22.);
        let toggle = hit(
            ui,
            track.expand(7.),
            "toggle",
            if item.enabled {
                "禁用模组"
            } else {
                "启用模组"
            },
        );
        toggle.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::Checkbox,
                ui.is_enabled(),
                item.enabled,
                &item.name,
            )
        });
        let on = ui.ctx().animate_bool(toggle.id, item.enabled);
        ui.painter().rect_filled(
            track,
            11,
            if item.enabled {
                MINT
            } else {
                Color32::from_rgb(62, 89, 103)
            },
        );
        ui.painter().circle_filled(
            pos2(track.left() + 11. + 19. * on, y),
            8.,
            if item.enabled { PANEL } else { TEXT },
        );
        toggle.clicked().then_some(Click::Toggle)
    }
}

impl Launcher {
    pub(super) fn mod_dialog_active(&self) -> bool {
        self.mods
            .as_ref()
            .is_some_and(|w| w.installed.dialog.is_some())
    }

    pub(super) fn mod_dialog(&mut self, ctx: &Context) {
        let Some(work) = self.mods.as_mut() else {
            return;
        };
        let Some(mut d) = work.installed.dialog.take() else {
            return;
        };
        if self.lib.instance(&d.target.id) != Some(&d.target) {
            self.warn("实例已变化，请重新选择模组。");
            return;
        }
        // 每次点击更新都重新绑定当前文件快照，不复用批量检查中的下载票据。
        if let Action::Checking(task) = &mut d.action
            && let Some(result) = Task::take(task)
        {
            work.installed.checks.insert(
                d.item.sha1.clone(),
                result
                    .as_ref()
                    .map(|list| !list.releases.is_empty())
                    .map_err(|e| format!("{e:#}")),
            );
            d.action = Action::Versions(result.map(Box::new));
        }
        let mut choice = None;
        let mut close = false;
        let deleting = matches!(d.action, Action::Delete | Action::DeleteMany(_));
        let mut bulk_delete = false;
        let modal = dialogs::modal("manage-mod").show(ctx, |ui| {
            ui.set_width(if deleting { 418. } else { 510. });
            ui.horizontal(|ui| {
                let (area, _) = ui.allocate_exact_size(Vec2::splat(24.), Sense::hover());
                glyph(
                    ui,
                    if deleting { "trash" } else { "update" },
                    area,
                    if deleting { ERROR } else { MINT },
                );
                ui.label(
                    RichText::new(match &d.action {
                        Action::DeleteMany(items) => format!("删除 {} 个模组", items.len()),
                        Action::Delete => "删除模组".to_owned(),
                        _ => "更新模组".to_owned(),
                    })
                    .font(face(19., true)),
                );
            });
            ui.add_space(5.);
            if let Action::DeleteMany(items) = &d.action {
                // 确认前可逐项核对完整文件名，列表再长也保留底部操作区。
                ui.add(Label::new(RichText::new(&d.target.name).font(face(16., true))).truncate())
                    .on_hover_text(&d.target.name);
                ScrollArea::vertical()
                    .id_salt("recycle-list")
                    .max_height(208.)
                    .show_rows(ui, 22., items.len(), |ui, range| {
                        for index in range {
                            let name = &items[index].file;
                            ui.add_sized(
                                [ui.available_width(), 22.],
                                Label::new(RichText::new(name).color(MUTED)).truncate(),
                            )
                            .on_hover_text(name);
                        }
                    });
            } else {
                let title = format!("{}   ·   {}", d.target.name, d.item.name);
                ui.add(Label::new(RichText::new(&title).font(face(16., true))).truncate())
                    .on_hover_text(title);
                ui.add(Label::new(RichText::new(&d.item.file).color(MUTED)).truncate())
                    .on_hover_text(&d.item.file);
            }
            ui.add_space(8.);
            match &d.action {
                Action::DeleteMany(_) => {
                    ui.label("只将所选文件移到回收站，依赖它们的模组可能无法运行。");
                }
                Action::Delete => {
                    ui.label("只将此文件移到回收站，依赖它的模组可能无法运行。");
                }
                Action::Checking(_) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("正在获取兼容版本…");
                    });
                }
                Action::Versions(Err(e)) => {
                    ui.add(
                        Label::new(RichText::new(format!("{e:#}")).color(ERROR))
                            .wrap()
                            .selectable(true),
                    );
                }
                Action::Versions(Ok(list)) if list.releases.is_empty() => {
                    ui.colored_label(MINT, "未发现更新的兼容版本");
                }
                Action::Versions(Ok(list)) => {
                    let source = if list.project.source == Source::Modrinth {
                        "Modrinth"
                    } else {
                        "CurseForge"
                    };
                    let state = if d.item.enabled {
                        ""
                    } else {
                        "，更新后保持禁用"
                    };
                    ui.colored_label(
                        MUTED,
                        format!("选择 {source} 版本替换当前文件并安装必需依赖{state}。"),
                    );
                    ui.add_space(4.);
                    ui.spacing_mut().item_spacing.y = 0.;
                    // 显式标注发布渠道和日期，不因预览版排在前面就自动安装。
                    ScrollArea::vertical()
                        .id_salt(&d.item.sha1)
                        .max_height(235.)
                        .show_rows(ui, 58., list.releases.len(), |ui, range| {
                            for i in range {
                                let release = &list.releases[i];
                                let (row, _) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), 58.),
                                    Sense::hover(),
                                );
                                let button = hit(
                                    ui,
                                    row,
                                    ("new", &release.id),
                                    &format!("更新至 {}", release.file_name()),
                                );
                                if button.hovered() {
                                    ui.painter().rect_filled(row.shrink(1.), 8, SELECTED);
                                }
                                let x = row.left() + 10.;
                                line(
                                    ui,
                                    rect(x, row.top() + 4., row.width() - 62., 26.),
                                    &release.name,
                                    15.,
                                    true,
                                    TEXT,
                                    Align::Min,
                                );
                                let meta = [
                                    release.channel().to_owned(),
                                    release.date().to_owned(),
                                    release.size().map(bytes_text).unwrap_or_default(),
                                ]
                                .into_iter()
                                .filter(|v| !v.is_empty())
                                .collect::<Vec<_>>()
                                .join("   ·   ");
                                line(
                                    ui,
                                    rect(x, row.top() + 29., row.width() - 62., 24.),
                                    &meta,
                                    13.,
                                    false,
                                    if release.channel() == "正式版" {
                                        MUTED
                                    } else {
                                        AMBER
                                    },
                                    Align::Min,
                                );
                                glyph(
                                    ui,
                                    "download",
                                    centered(row.right_center() - vec2(24., 0.), 20.),
                                    MINT,
                                );
                                if button.clicked() {
                                    choice = Some(ModChange::Update(Box::new((
                                        list.project.clone(),
                                        release.clone(),
                                    ))));
                                }
                            }
                        });
                }
            }
            ui.add_space(12.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if deleting && button(ui, "trash", "移到回收站", false).clicked() {
                    if matches!(d.action, Action::DeleteMany(_)) {
                        bulk_delete = true;
                    } else {
                        choice = Some(ModChange::Recycle);
                    }
                }
                close = button(ui, "", if deleting { "取消" } else { "关闭" }, false).clicked();
            });
        });
        if close || modal.should_close() {
            return;
        }
        if bulk_delete && let Action::DeleteMany(items) = d.action {
            work.installed.batch = None;
            work.installed.results = None;
            let result = self.change_mods(&d.target, items, Batch::Recycle);
            self.report(result);
        } else if let Some(change) = choice {
            let result = self.change_mod(&d.target, d.item, change);
            self.report(result);
        } else {
            work.installed.dialog = Some(d);
        }
    }
}
