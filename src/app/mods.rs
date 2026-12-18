//! 在实例上下文内浏览单个模组。切换来源只切换目录，不改变安装目标。
use crate::locale::tr;
use super::home::loader_title;
use super::*;

pub(super) struct Workspace {
    pub(super) id: String,
    pub(super) installed: installed::List,
    mc: String,
    loader: String,
    picker: Option<loaders::Picker>,
    // 仅在当前实例工作区保留两个来源的浏览位置。退出实例时释放所有缓存。
    browsers: HashMap<Source, Browser>,
}

impl Launcher {
    pub(super) fn open_mods(&mut self, item: &Instance) {
        self.mods = Some(Workspace {
            id: item.id.clone(),
            installed: installed::List::default(),
            mc: item.version.clone(),
            loader: item.loader.clone(),
            picker: None,
            browsers: HashMap::new(),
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
        // 切换时暂停隐藏来源的查询，搜索词、项目详情和页码独立保留。
        for browser in work.browsers.values_mut() {
            browser.leave();
        }
        work.installed.leave();
        let Some(source) = source else {
            work.loader.clone_from(&item.loader);
            work.picker = None;
            work.installed.reload(&self.ctx, &self.lib.root, item);
            return;
        };
        // 两个在线来源都使用当前实例的兼容条件，原版实例先选择要安装的加载器。
        if work.loader.is_empty() {
            work.picker
                .get_or_insert_with(|| loaders::Picker::new(&self.ctx, &item.version));
            return;
        }
        // 目标版本或加载器变化后旧目录不再兼容，先丢弃缓存再创建对应查询。
        work.browsers
            .retain(|_, b| b.compatible(item, &work.loader));
        let browser = work
            .browsers
            .entry(source)
            .or_insert_with(|| Browser::for_instance(source, item, &work.loader));
        if !browser.loaded() {
            browser.fetch(&self.ctx, &self.lib);
        }
    }

    pub(super) fn mod_sources(&mut self, ui: &mut Ui, area: Rect, source: Option<Source>) {
        let Some(work) = self.mods.as_ref() else {
            return;
        };
        let Some(item) = self.lib.instance(&work.id) else {
            return;
        };
        // 工具栏始终贴在标题栏下方，目标实例与实际兼容版本分别固定在两端。
        let x = area.left() + 22.;
        let y = area.top() + 52.;
        let center = area.center().x;
        let right = area.right() - 22.;
        let strip = rect(area.left(), y, area.width(), 48.);
        ui.painter().rect_filled(strip, 0, SURFACE);
        ui.painter().hline(
            strip.x_range(),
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
        let name = rect(x + 40., y, center - x - 229., 48.);
        // 默认名称中的版本号已经显示在右侧，窄窗口也保留完整标题。
        let title = if item.label() == format!("Minecraft {}", item.version) {
            "Minecraft"
        } else {
            item.label()
        };
        line(ui, name, title, 15., true, TEXT, Align::Min);
        ui.interact(name, ui.id().with("mod-instance"), Sense::hover())
            .on_hover_text(format!(
                "{}
{}",
                item.label(),
                item.path.display()
            ));
        let can_change = item.loader.is_empty()
            && !work.loader.is_empty()
            && source.is_some_and(|src| work.browsers.contains_key(&src))
            && self.transfer.as_ref().is_none_or(|t| t.target != item.id);
        let label = format!("{}   ·   {}", item.version, loader_title(&work.loader));
        let details = rect(center + 189., y + 5., right - center - 189., 38.);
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
            if menu.clicked() {
                self.mods.as_mut().expect("已打开实例模组页").loader.clear();
                self.load_mod_source(source);
                return;
            }
        } else {
            ui.interact(details, ui.id().with("mod-version"), Sense::hover())
                .on_hover_text(label);
        }
        // 来源切换只移动一枚底色胶囊，三项的文字和图标统一绘制在上层。
        let sources = [
            (None, "mods", tr("已安装")),
            (Some(Source::Modrinth), "mountain", "Modrinth"),
            (Some(Source::CurseForge), "package", "CurseForge"),
        ];
        let slot = |i: usize| rect(center - 176. + 118. * i as f32, y + 8., 116., 32.);
        if let Some(i) = sources.iter().position(|(src, _, _)| *src == source) {
            liquid::selection(
                ui,
                ui.id().with(("mod-sources", &work.id)),
                slot(i),
                ACCENT_FILL,
            );
        }
        for (i, (src, key, name)) in sources.into_iter().enumerate() {
            let tone = if source == src {
                Tone::Selected
            } else {
                Tone::Tab
            };
            if btn(ui, slot(i), key, name, "", tone).clicked() {
                self.switch(Page::Mods(src));
            }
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
        // 本地管理无需联网或加载器。实例变化及文件操作完成后重新读取磁盘内容。
        if source.is_none() {
            if work.mc != item.version || work.loader != item.loader {
                work.mc.clone_from(&item.version);
                work.loader.clone_from(&item.loader);
                work.installed.reload(&self.ctx, &self.lib.root, &item);
            }
            work.installed.show(self, ui, area, &item, false);
            self.mods = Some(work);
            return;
        }
        // 外部改动可能改变兼容范围。强制重建查询，不能沿用异步返回的旧版本。
        if item.version != work.mc || (!item.loader.is_empty() && item.loader != work.loader) {
            work.mc.clone_from(&item.version);
            work.loader.clone_from(&item.loader);
            work.picker = None;
            self.mods = Some(work);
            self.load_mod_source(source);
            return;
        }
        let source = source.expect("已选中下载来源");
        // 从加载器选择进入在线目录时，来源保持不变，正文独立过渡。
        liquid::page(ui, "mods-picker", work.picker.is_some());
        if let Some(picker) = work.picker.as_mut() {
            let body = Rect::from_min_max(area.min + vec2(0., 100.), area.max);
            if let Some(loader) = picker.mod_filter(ui, body) {
                work.loader = loader;
                work.picker = None;
                self.mods = Some(work);
                self.load_mod_source(Some(source));
                return;
            }
        } else if let Some(browser) = work.browsers.get_mut(&source) {
            ui.push_id(("mods", source, &work.id), |ui| {
                browser.page(self, ui, area)
            });
        }
        self.mods = Some(work);
    }
}
