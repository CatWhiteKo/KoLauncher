//! 在实例上下文内浏览单个模组。切换来源只切换目录，不改变安装目标。
use crate::locale::tr;
use super::home::loader_title;
use super::*;

pub(super) struct Workspace {
    pub(super) id: String,
    pub(super) installed: installed::List,
    catalog: ModCatalog,
}

/// 首页与设置页复用同一套加载器筛选、来源缓存和下载目录，各自持有独立的浏览位置。
pub(crate) struct ModCatalog {
    embedded: bool,
    mc: String,
    loader: String,
    picker: Option<loaders::Picker>,
    // 仅在当前实例工作区保留两个来源的浏览位置。退出实例时释放所有缓存。
    browsers: HashMap<Source, Browser>,
}

impl Launcher {
    pub(super) fn open_mods(&mut self, item: &Instance) {
        // 诊断和快捷入口同样遵守目录替换期间的写入限制。
        if item.sleeping() || self.history_busy(&item.id) {
            self.warn("请等待实例恢复完成后再管理模组。");
            return;
        }
        // 从游戏日志进入时，侧栏可能已经换到别的实例。先校准选择，避免显示或操作错误目录。
        if self.current != item.id {
            self.select_instance(&item.id);
            self.sidebar.reveal = true;
        }
        self.mods = Some(Workspace {
            id: item.id.clone(),
            installed: installed::List::default(),
            catalog: ModCatalog::new(item, false),
        });
        // 从常驻侧栏切换到另一个实例时，当前页枚举值可能不变，仍须读取新目录。
        if self.page == Page::Mods(None) {
            self.leave_transfer();
            self.load_mod_source(None);
            self.ctx.request_repaint();
        } else {
            self.switch(Page::Mods(None));
        }
    }

    pub(super) fn load_mod_source(&mut self, source: Option<Source>) {
        let Some(work) = self.mods.as_mut() else {
            return;
        };
        let Some(item) = self.lib.instance(&work.id) else {
            return;
        };
        work.installed.leave();
        if let Some(source) = source {
            work.catalog.select(&self.ctx, &self.lib, item, source);
        } else {
            // 返回本地列表时重读已安装文件，保留浏览位置供再次进入同一来源。
            work.catalog.pause();
            work.catalog.loader.clone_from(&item.loader);
            work.catalog.picker = None;
            work.installed.reload(&self.ctx, &self.lib.root, item);
        }
    }

    pub(super) fn mod_sources(&mut self, ui: &mut Ui, area: Rect, source: Option<Source>) {
        let Some(work) = self.mods.as_ref() else {
            return;
        };
        let Some(item) = self.lib.instance(&work.id) else {
            return;
        };
        // 筛选结果不包含目标时，详情区只绘制统一占位，来源、换加载器和点击区也同步隐藏。
        if self.sidebar.filtered_out {
            if self.library_keys(ui) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.clear_instance_filters();
            }
            return;
        }
        // 工具栏始终贴在标题栏下方，目标实例与实际兼容版本分别固定在两端。
        let pad = if area.width() < 700. { 14. } else { 22. };
        let x = area.left() + pad;
        let y = area.top() + 52.;
        let center = area.center().x;
        let right = area.right() - pad;
        let strip = rect(area.left(), y, area.width(), 48.);
        // 模组目录已在来源和列表下方共用玻璃，避免再用一条不透明色带遮住上沿的圆角。
        let rule = if scene::active() {
            strip.shrink2(vec2(pad, 0.))
        } else {
            ui.painter().rect_filled(strip, 0, SURFACE);
            strip
        };
        ui.painter().hline(
            rule.x_range(),
            strip.bottom() - 0.5,
            Stroke::new(1.0_f32, DIVIDER),
        );
        // 返回键优先退出详情、清空多选或关闭菜单；未被消费时逐级返回本地页和实例库。
        let back = accepts_shortcuts(ui)
            && !ui.ctx().wants_keyboard_input()
            && !self.mod_dialog_active()
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if back && source.is_some() {
            self.switch(Page::Mods(None));
            return;
        }
        if btn(
            ui,
            rect(x, y + 7., 34., 34.),
            "back",
            "",
            tr("返回实例库"),
            Tone::Tab,
        )
        .clicked()
            || back
        {
            let id = item.id.clone();
            self.switch(Page::Library);
            self.select_instance(&id);
            return;
        }
        // 两侧按剩余宽度截断，长实例名、快照版号和加载器都不能挤占居中的来源栏。
        // 空目录将来源移入页面中央；窄窗口只保留来源标志，为实例名称和兼容版本让位。
        let empty = source.is_none() && work.installed.empty();
        // 宽度不足时优先保留实例名称首尾和兼容版本，将来源按钮收为带悬停提示的图标。
        let width = ModCatalog::source_width(area.width());
        let gap = if empty { 10. } else { width * 0.5 + 10. };
        let name = rect(x + 40., y, center - x - gap - 40., 48.);
        // 默认名称中的版本号已经显示在右侧，窄窗口也保留完整标题。
        let title = if item.label() == format!("Minecraft {}", item.version) {
            "Minecraft"
        } else {
            item.label()
        };
        middle_line(ui, name, title, 15., true, TEXT);
        ui.interact(name, ui.id().with("mod-instance"), Sense::hover())
            .on_hover_text(format!(
                "{}
{}",
                item.label(),
                item.path.display()
            ));
        let details = rect(center + gap, y + 5., right - center - gap, 38.);
        if work.catalog.details(ui, details, self, item, source) {
            self.mods.as_mut().expect("已打开实例模组页").catalog.loader.clear();
            self.load_mod_source(source);
            return;
        }
        if empty {
            return;
        }
        // 设置页与独立工作区共用同一条来源选择器，来源只在本地导入完成后才允许改变。
        let track = rect(center - width * 0.5, y + 5., width, 38.);
        let enabled = source.is_some()
            || (!work.installed.importing() && self.instance_access(item).can_add());
        let next = ModCatalog::sources(ui, track, source, enabled);
        if next != source {
            self.switch(Page::Mods(next));
        }
    }

    pub(super) fn mods_page(&mut self, ui: &mut Ui, area: Rect, source: Option<Source>) {
        let Some(mut work) = self.mods.take() else {
            self.switch(Page::Library);
            return;
        };
        let Some(item) = self.lib.instance(&work.id).cloned() else {
            self.switch(Page::Library);
            self.warn("目标实例已移出实例库。");
            return;
        };
        // 主页面的来源由主导航决定，实例设置则由自身栏目决定，目录本身不切换主页面。
        if let Some(source) = source {
            work.catalog.show(self, ui, area, &item, source);
        } else {
            if work.catalog.mc != item.version || work.catalog.loader != item.loader {
                work.catalog.mc.clone_from(&item.version);
                work.catalog.loader.clone_from(&item.loader);
                work.installed.reload(&self.ctx, &self.lib.root, &item);
            }
            work.installed.show(self, ui, area, &item, false);
        }
        // 来源切换同步初始化目录；先放回工作区，避免切页时查不到实际安装目标。
        let chosen = if source.is_none() {
            work.installed
                .offer_sources(ui, area, false, self.instance_access(&item).can_add())
        } else {
            None
        };
        self.mods = Some(work);
        if let Some(source) = chosen {
            self.switch(Page::Mods(Some(source)));
        }
    }
}

impl ModCatalog {
    /// 来源栏按可用宽度折叠，两个入口都保留列表、Modrinth 与 CurseForge 三个目标。
    pub(crate) fn source_width(width: f32) -> f32 {
        if width < 700. { 150. } else { 318. }
    }

    /// 所有来源使用固定点击面。切换时仅移动选中底板，文字、图标和键盘焦点保持稳定。
    pub(crate) fn sources(
        ui: &mut Ui,
        track: Rect,
        selected: Option<Source>,
        enabled: bool,
    ) -> Option<Source> {
        let mut group = ui.new_child(UiBuilder::new().max_rect(track).id_salt("mod-sources"));
        if !enabled {
            group.disable();
        }
        let ui = &group;
        scene::track(ui, track, BG);
        let entries = [
            (None, "mods", tr("已安装")),
            (Some(Source::Modrinth), "mountain", "Modrinth"),
            (Some(Source::CurseForge), "package", "CurseForge"),
        ];
        let step = (track.width() - 6.) / 3.;
        let slot = |i: usize| rect(track.left() + 3. + step * i as f32, track.top() + 3., step, 32.);
        if let Some(i) = entries.iter().position(|(source, ..)| *source == selected) {
            liquid::selection(ui, ui.id().with("active"), slot(i), ACCENT_FILL);
        }
        for (i, (source, key, name)) in entries.into_iter().enumerate() {
            let tone = if source == selected { Tone::Selected } else { Tone::Tab };
            // 宽窗直接读来源名，只有窄栏用图标代替文字；同一项不同时展示两套标识。
            let (icon, label, tip) = if step < 100. { (key, "", name) } else { ("", name, "") };
            if btn(ui, slot(i), icon, label, tip, tone).clicked() && source != selected {
                ui.ctx().request_repaint();
                return source;
            }
        }
        selected
    }

    pub(crate) fn new(item: &Instance, embedded: bool) -> Self {
        Self {
            embedded,
            mc: item.version.clone(),
            loader: item.loader.clone(),
            picker: None,
            browsers: HashMap::new(),
        }
    }

    fn pause(&mut self) {
        // 停止隐藏来源的查询，搜索词、项目详情和页码仍由各自的浏览器保留。
        for browser in self.browsers.values_mut() {
            browser.leave();
        }
    }

    pub(crate) fn select(&mut self, ctx: &Context, lib: &Library, item: &Instance, source: Source) {
        self.pause();
        // 原版实例只选择本次检索使用的加载器，确认安装前不改写实例。
        if self.loader.is_empty() {
            self.picker.get_or_insert_with(|| loaders::Picker::new(ctx, &item.version));
            return;
        }
        // 兼容范围变化后丢弃旧查询，防止把上个版本的结果安装到当前实例。
        self.browsers.retain(|_, b| b.compatible(item, &self.loader));
        let browser = self.browsers.entry(source).or_insert_with(|| {
            Browser::for_instance(source, item, &self.loader, self.embedded)
        });
        if !browser.loaded() {
            browser.fetch(ctx, lib);
        }
    }

    /// 只有原版实例可以重新选择加载器。两个入口共用相同的任务互斥和悬停反馈。
    pub(crate) fn details(
        &self,
        ui: &Ui,
        details: Rect,
        app: &Launcher,
        item: &Instance,
        source: Option<Source>,
    ) -> bool {
        let can_change = item.loader.is_empty()
            && !self.loader.is_empty()
            && source.is_some_and(|src| self.browsers.contains_key(&src))
            && app.transfer.as_ref().is_none_or(|t| t.target != item.id);
        let label = format!("{}   ·   {}", item.version, loader_title(&self.loader));
        let offset = if can_change { 30. } else { 0. };
        line(
            ui,
            rect(details.left(), details.top(), details.width() - offset, 39.),
            &label,
            14.,
            false,
            MUTED,
            Align::Max,
        );
        if can_change {
            // 仅让箭头随悬浮或焦点轻轻下沉，整个版本区仍可点击。
            let menu = hit(ui, details, "mod-filter", tr("更换加载器"));
            let reveal = liquid::ease(
                ui.ctx(),
                menu.id.with("arrow"),
                menu.hovered() || menu.has_focus(),
            );
            glyph(
                ui,
                "down",
                centered(details.right_center() + vec2(-13., reveal * 2.), 17.),
                MINT,
            );
            menu.clicked()
        } else {
            ui.interact(details, ui.id().with("mod-version"), Sense::hover())
                .on_hover_text(label);
            false
        }
    }

    pub(crate) fn change_loader(&mut self, app: &Launcher, item: &Instance, source: Source) {
        self.loader.clear();
        self.select(&app.ctx, &app.lib, item, source);
    }

    pub(crate) fn show(
        &mut self,
        app: &mut Launcher,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        source: Source,
    ) {
        // 安装完成可能改变兼容范围，已经打开的搜索页仅在确有变化时重新查询。
        if item.version != self.mc || (!item.loader.is_empty() && item.loader != self.loader) {
            self.mc.clone_from(&item.version);
            self.loader.clone_from(&item.loader);
            self.picker = None;
            self.select(&app.ctx, &app.lib, item, source);
        }
        liquid::page(ui, "mods-picker", self.picker.is_some());
        if let Some(picker) = self.picker.as_mut() {
            // 设置页传入的区域已经扣除了导航和标题，主模组页还需要避开两级导航。
            let body = if self.embedded { area } else { area.with_min_y(area.top() + 100.) };
            if let Some(loader) = picker.mod_filter(ui, body) {
                self.loader = loader;
                self.picker = None;
                self.select(&app.ctx, &app.lib, item, source);
            }
        } else if let Some(browser) = self.browsers.get_mut(&source) {
            ui.push_id(("mods", source, &item.id), |ui| browser.page(app, ui, area));
        }
    }
}
