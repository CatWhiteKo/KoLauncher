//! 在实例上下文内浏览单个模组。切换来源只切换目录，不改变安装目标。
use super::home::loader_title;
use super::*;

pub(super) struct Workspace {
    pub(super) id: String,
    pub(super) installed: installed::List,
    mc: String,
    loader: String,
    picker: Option<loaders::Picker>,
    browser: Option<Browser>,
}

impl Launcher {
    pub(super) fn open_mods(&mut self, item: &Instance) {
        self.mods = Some(Workspace {
            id: item.id.clone(),
            installed: installed::List::default(),
            mc: item.version.clone(),
            loader: item.loader.clone(),
            picker: None,
            browser: None,
        });
        self.switch(Page::Mods(None));
    }

    pub(super) fn load_mod_source(&mut self, source: Option<Source>) {
        let Some(work) = self.mods.as_mut() else {
            return;
        };
        let Some(item) = self.lib.instance(&work.id) else {
            return;
        };
        // 旧请求和图片任务随页面释放，避免晚到的结果替换另一个来源。
        work.browser = None;
        work.installed.leave();
        let Some(source) = source else {
            work.loader.clone_from(&item.loader);
            work.picker = None;
            work.installed.reload(&self.ctx, &self.lib.root, item);
            return;
        };
        if source == Source::CurseForge && !packs::proxy_ready() {
            return;
        }
        if work.loader.is_empty() {
            work.picker
                .get_or_insert_with(|| loaders::Picker::new(&self.ctx, &item.version));
            return;
        }
        let mut browser = Browser::for_instance(source, item, &work.loader);
        browser.fetch(&self.ctx, &self.lib);
        work.browser = Some(browser);
    }

    pub(super) fn mod_sources(&mut self, ui: &mut Ui, area: Rect, source: Option<Source>) {
        let Some(work) = self.mods.as_ref() else {
            return;
        };
        let Some(item) = self.lib.instance(&work.id) else {
            return;
        };
        let x = area.left() + 32.;
        let y = area.top() + 66.;
        let center = area.center().x;
        let right = area.right() - 32.;
        if btn(
            ui,
            rect(x, y + 3., 38., 39.),
            "back",
            "",
            "返回实例库",
            Tone::Plain,
        )
        .clicked()
        {
            let id = item.id.clone();
            self.switch(Page::Library);
            self.select_instance(&id);
            return;
        }
        // 两侧按剩余宽度截断，长实例名、快照版号和加载器都不能挤占居中的来源栏。
        let name = rect(x + 50., y, center - x - 254., 45.);
        // 默认名称中的版本号已经显示在右侧，窄窗口也保留完整标题。
        let title = if item.label() == format!("Minecraft {}", item.version) {
            "Minecraft"
        } else {
            item.label()
        };
        line(ui, name, title, 16., true, TEXT, Align::Min);
        ui.interact(name, ui.id().with("mod-instance"), Sense::hover())
            .on_hover_text(item.path.display().to_string());
        let can_change = item.loader.is_empty()
            && !work.loader.is_empty()
            && work.browser.is_some()
            && self.transfer.as_ref().is_none_or(|t| t.target != item.id);
        let label = format!("{}   ·   {}", item.version, loader_title(&work.loader));
        let details = rect(center + 202., y + 3., right - center - 202., 39.);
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
            glyph(
                ui,
                "down",
                centered(details.right_center() - vec2(13., 0.), 17.),
                MINT,
            );
            if hit(ui, details, "mod-filter", "更换加载器").clicked() {
                self.mods.as_mut().expect("已打开实例模组页").loader.clear();
                self.load_mod_source(source);
                return;
            }
        } else {
            ui.interact(details, ui.id().with("mod-version"), Sense::hover())
                .on_hover_text(label);
        }
        let bar = rect(center - 191., y, 382., 45.);
        ui.painter().rect(
            bar,
            13,
            PANEL,
            Stroke::new(1.0_f32, OUTLINE),
            StrokeKind::Inside,
        );
        for (i, (src, key, name)) in [
            (None, "mods", "已安装"),
            (Some(Source::Modrinth), "mountain", "Modrinth"),
            (Some(Source::CurseForge), "package", "CurseForge"),
        ]
        .into_iter()
        .enumerate()
        {
            let tone = if source == src {
                Tone::Active
            } else {
                Tone::Tab
            };
            if btn(
                ui,
                rect(bar.left() + 5. + 125. * i as f32, y + 5., 123., 35.),
                key,
                name,
                "",
                tone,
            )
            .clicked()
            {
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
            work.installed.show(self, ui, area, &item);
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
        if source == Source::CurseForge && !packs::proxy_ready() {
            // 目录服务不可用时不向第三方镜像请求下载地址，保留官网及本地安装位置。
            let center = area.center() + vec2(0., 44.);
            let x = center.x - 260.;
            let y = center.y - 92.;
            glyph(ui, "package", centered(pos2(center.x, y + 24.), 42.), AMBER);
            line(
                ui,
                rect(x, y + 56., 520., 34.),
                "CurseForge",
                21.,
                true,
                TEXT,
                Align::Center,
            );
            line(
                ui,
                rect(x, y + 95., 520., 28.),
                "未配置 CurseForge 目录服务，可在官网浏览模组。",
                14.,
                false,
                MUTED,
                Align::Center,
            );
            let installed = !item.loader.is_empty();
            let left = center.x - if installed { 107. } else { 80. };
            if btn(
                ui,
                rect(left, y + 142., 160., 44.),
                "link",
                "浏览模组",
                "",
                Tone::Primary,
            )
            .clicked()
            {
                self.open_site("https://www.curseforge.com/minecraft/mc-mods");
            }
            if installed
                && btn(
                    ui,
                    rect(left + 170., y + 142., 44., 44.),
                    "folder",
                    "",
                    "打开此实例的 mods 目录",
                    Tone::Plain,
                )
                .clicked()
            {
                self.folder(&item.game_dir().join("mods"));
            }
        } else if let Some(picker) = work.picker.as_mut() {
            let body = Rect::from_min_max(area.min + vec2(0., 116.), area.max);
            if let Some(loader) = picker.mod_filter(ui, body) {
                work.loader = loader;
                work.picker = None;
                self.mods = Some(work);
                self.load_mod_source(Some(source));
                return;
            }
        } else if let Some(browser) = work.browser.as_mut() {
            ui.push_id(("mods", source, &work.id), |ui| {
                browser.page(self, ui, area)
            });
        }
        self.mods = Some(work);
    }
}
