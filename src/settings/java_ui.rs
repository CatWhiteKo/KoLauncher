//! 本机 Java 列表、手动路径、补选以及精确版本下载。浏览和选择分开，任何列表刷新都不触发自动改选。

use crate::locale::tr;
use super::{Dialog, Settings, rows, widgets};
use crate::{
    app::Launcher,
    design::{
        self, ACCENT_FILL, BG, CORNER_RADIUS, DIVIDER, ERROR, MINT, MUTED, OUTLINE, SELECTED, TEXT,
        Tone, btn, centered, face, glyph, line, liquid, rect,
    },
    java,
    job::Task,
    library::Library,
};
use anyhow::{Context as _, Result};
use egui::*;
use std::path::PathBuf;

enum Action {
    Automatic,
    Choose(usize),
    Remove(usize),
}

impl Settings {
    pub(super) fn java_page(
        &mut self,
        ui: &mut Ui,
        mut area: Rect,
        app: &mut Launcher,
        dialog: &mut Dialog,
        busy: bool,
    ) -> Result<()> {
        let Some(requirement) = dialog.requirement else {
            // 清单缺失时禁止按猜测的主版本安装、选择或执行 Java。修复实例后原窗口可直接重试。
            let mut panel = widgets::pane(ui, area, "java-repair");
            let mut retry = false;
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(&mut panel, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(((area.height() - 168.0) * 0.5).max(8.0));
                        let row = widgets::slot(ui, 36.0);
                        glyph(ui, "notice", centered(row.center(), 30.0), ERROR);
                        ui.label(
                            RichText::new(tr("无法确认此实例推荐的 Java 版本"))
                                .font(face(16.0, true))
                                .color(TEXT),
                        );
                        ui.add(
                            Label::new(
                                RichText::new(&dialog.metadata_error)
                                    .font(face(13.0, false))
                                    .color(MUTED),
                            )
                            .wrap(),
                        );
                        ui.add_space(8.0);
                        retry = design::button(ui, "refresh", tr("修复后重新检查"), false).clicked();
                    });
                });
            if retry {
                let lib = &app.lib;
                let instance = lib.instance(&dialog.scope).context("原实例已不存在。")?;
                // 修复后以新清单重设游戏推荐版，不能复用修复前的下载目录或筛选条件。
                dialog.set_requirement(Self::instance_requirement(lib, instance));
                if dialog.requirement.is_some() {
                    self.start_search(ui.ctx(), lib, true);
                }
                ui.ctx().request_repaint();
            }
            return Ok(());
        };
        let request = dialog.request.is_some();
        let header = rect(
            area.left(),
            area.top(),
            area.width(),
            if request { 56.0 } else { 54.0 },
        );
        self.java_header(ui, header, app, dialog, requirement)?;
        // 工具栏固定在列表上方，切换本机与下载模式时列表拥有相同的起始边界。
        ui.painter().hline(
            header.x_range(),
            header.bottom(),
            Stroke::new(1.0_f32, DIVIDER),
        );
        area.min.y = header.bottom() + 1.;
        // 工具栏会在点击当帧直接改变列表模式。等它处理完再交接这里的正文，不回放搜索栏和返回键。
        liquid::page_in(ui, "java-list", dialog.downloads, area);
        if dialog.downloads {
            area.min.y += 8.;
            return self.downloads(ui, area, app, dialog, requirement);
        }

        let lib = &mut app.lib;
        // 搜索期间保留进度位置，列表行不会因查找结束而改变点击位置。
        if (self.scanning() || dialog.verify.is_some() || self.removing())
            && self.download.is_none()
        {
            widgets::progress(
                ui,
                "java-scan",
                rect(area.left(), area.top(), area.width(), 3.0),
                None,
            );
        }
        area.min.y += 7.0;
        // 设置页的手动路径在列表上方，补选页始终保留路径入口并放在底部。
        if dialog.manual {
            let y = if request {
                area.bottom() - 42.0
            } else {
                area.top()
            };
            self.manual_path(ui, rect(area.left(), y, area.width(), 42.0), dialog);
            if request {
                area.max.y -= 50.0;
            } else {
                area.min.y += 50.0;
            }
        }
        let footer = rect(area.left(), area.bottom() - 42.0, area.width(), 42.0);
        if self.download.is_some() {
            self.transfer(ui, footer);
            area.max.y -= 50.0;
        } else if request {
            // 游戏补选可以切换主版本，不把推荐版写成唯一下载目标。服务端只允许挑选指定版本的构建。
            let (text, tip) = match requirement {
                java::Requirement::Game(_) => (
                    tr("下载 Java").to_owned(),
                    tr("选择并安装 Java 版本"),
                ),
                java::Requirement::Exact(major) => (
                    format!("{} {major}", tr("下载 Java")),
                    tr("选择要安装的 Java 小版本"),
                ),
            };
            let mut button = widgets::pane(ui, footer, "request-download");
            if self.removing() {
                button.disable();
            }
            if btn(&button, footer, "download", &text, tip, Tone::Primary).clicked() {
                dialog.open_downloads();
                ui.ctx().request_repaint();
            }
            area.max.y -= 50.0;
        }
        if area.height() < 40.0 {
            return Ok(());
        }
        // 先按当前快照绘制，之后再修改列表。这样新增、移除和手动验证不会在迭代中改变下标。
        let action = self.local_list(ui, area, lib, dialog, requirement, busy);
        match action {
            Some(Action::Automatic) => self.choose(dialog, lib, None)?,
            Some(Action::Choose(index)) => {
                let runtime = self.choices[index].runtime.clone();
                if runtime.portable {
                    // 探测结果要与玩家点击的便携版本一致，不与游戏推荐版比较。
                    self.verify(ui.ctx(), dialog, runtime.path, Some(runtime.major));
                } else {
                    self.choose(dialog, lib, Some(runtime))?;
                }
            }
            Some(Action::Remove(index)) if !busy && !self.active() => {
                // 先处理上次未完成的配置写回，再快照本次受影响的实例和独立服务端。
                self.finish_java_write(lib)?;
                let id = self.choices[index]
                    .managed
                    .as_deref()
                    .context("未找到已登记的 Java 构建。")?;
                let receipt = self.verified.get(id).context("无法确认 Java 安装来源。")?;
                let plan = lib
                    .removal(id, receipt)
                    .context("安装来源已变化，请重新检查。")?;
                self.confirm = Some(plan);
            }
            _ => {}
        }
        Ok(())
    }

    fn java_header(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        app: &mut Launcher,
        dialog: &mut Dialog,
        requirement: java::Requirement,
    ) -> Result<()> {
        let request = dialog.request.is_some();
        let mut left = area.left();
        let mut right = area.right();
        let mid = area.center().y;
        if request {
            let close = centered(pos2(right - 19.0, mid), 38.0);
            if btn(ui, close, "close", "", tr("取消本次操作"), Tone::Tab).clicked() {
                dialog.closed = true;
            }
            right -= 44.0;
        }
        if dialog.downloads {
            let back = centered(pos2(left + 19.0, mid), 38.0);
            if btn(ui, back, "back", "", tr("返回本机 Java"), Tone::Tab).clicked() {
                dialog.downloads = false;
            }
            left += 43.0;
            let refresh = centered(pos2(right - 19.0, mid), 38.0);
            let catalog = self.catalogs.entry(dialog.major).or_default();
            if widgets::tool(
                ui,
                refresh,
                "refresh",
                tr("刷新可下载的版本"),
                Tone::Tab,
                catalog.loading.is_none(),
            ) {
                self.load_catalog(app, dialog.major, true);
            }
            right -= 46.0;
        } else if !request {
            // 主入口带动词，与重新探测和手动路径明确分开。下载中保留入口位置，避免按错。
            let download = rect(right - 116., mid - 17., 116., 34.);
            let mut action = widgets::pane(ui, download, "java-download-action");
            if self.active() {
                action.disable();
            }
            if btn(
                &action,
                download,
                "download",
                tr("下载 Java"),
                tr("选择并安装 Java 版本"),
                Tone::Primary,
            )
            .on_disabled_hover_text(tr("请先等待当前 Java 任务结束"))
            .clicked()
            {
                dialog.open_downloads();
                ui.ctx().request_repaint();
            }
            right = download.left() - 6.;
            let refresh = centered(pos2(right - 19.0, mid), 38.0);
            if widgets::tool(
                ui,
                refresh,
                "refresh",
                tr("重新查找本机 Java"),
                Tone::Tab,
                !self.scanning() && dialog.verify.is_none(),
            ) {
                self.finish_java_write(&mut app.lib)?;
                self.refresh(ui.ctx(), &app.lib);
                dialog.reveal = true;
            }
            right -= 44.0;
            let add = centered(pos2(right - 19.0, mid), 38.0);
            if btn(
                ui,
                add,
                "folderAdd",
                "",
                tr("指定本机 Java 路径"),
                if dialog.manual {
                    Tone::Active
                } else {
                    Tone::Tab
                },
            )
            .clicked()
            {
                if dialog.manual {
                    dialog.clear_input();
                } else {
                    dialog.manual = true;
                    dialog.focus_path = true;
                }
            }
            right -= 50.0;
        }

        // 下载页通过分段控件指示当前浏览版本，标题旁只展示推荐版或服务端要求。
        let title = if dialog.downloads {
            tr("下载 Java")
        } else if request {
            tr("选择 Java")
        } else {
            tr("本机 Java")
        };
        let used = line(
            ui,
            rect(left, area.top(), right - left, area.height()),
            title,
            17.0,
            true,
            TEXT,
            Align::Min,
        );
        // 游戏清单是推荐版，服务端是硬性要求。版本放在实例名之前，长名称只截断尾部。
        let version = match requirement {
            // 首次准备的提示只占用推荐版标签，不再盖住本机选择、路径输入或下载列表。
            java::Requirement::Game(0) if !dialog.scope.is_empty() && !dialog.downloads => {
                tr("首次启动时自动检测推荐的 Java 版本").to_owned()
            }
            java::Requirement::Game(0) => String::new(),
            java::Requirement::Game(major) => format!("{} Java {major}", tr("推荐")),
            java::Requirement::Exact(major) if crate::locale::english() => format!("Java {major} required"),
            java::Requirement::Exact(major) => format!("需要 Java {major}"),
        };
        let detail = if dialog.downloads {
            let source = format!("Azul Zulu JRE   {}", std::env::consts::ARCH);
            if version.is_empty() { source } else { format!("{version}   ·   {source}") }
        } else if request {
            // 新游戏和服务端都可能尚无实例，按请求规则区分目标而不是检查空标识。
            let target = match requirement {
                java::Requirement::Exact(_) => tr("服务端").to_owned(),
                java::Requirement::Game(_) => app.lib.instance(&dialog.scope)
                    .map(|instance| instance.label().to_owned())
                    .unwrap_or_else(|| tr("安装加载器").to_owned()),
            };
            if version.is_empty() { target } else { format!("{version}   ·   {target}") }
        } else {
            version
        };
        let span = right - left - used - 12.0;
        if !detail.is_empty() && span >= 54.0 {
            let width = ui
                .painter()
                .layout_no_wrap(detail.clone(), face(12.0, true), MINT)
                .size()
                .x
                + 18.0;
            let badge = rect(left + used + 12.0, mid - 12.0, width.min(span), 24.0);
            ui.painter().rect_filled(badge, CORNER_RADIUS, SELECTED);
            line(
                ui,
                badge.shrink2(vec2(7.0, 0.0)),
                &detail,
                12.0,
                true,
                MINT,
                Align::Center,
            );
            if width > span {
                ui.interact(badge, ui.id().with("java-title-detail"), Sense::hover())
                    .on_hover_text(detail);
            }
        }
        Ok(())
    }

    fn manual_path(&mut self, ui: &mut Ui, area: Rect, dialog: &mut Dialog) {
        let id = ui.id().with("java-path");
        let focused = dialog.focus_path || ui.memory(|m| m.has_focus(id));
        // 路径输入与内存输入共享焦点过渡，程序主动请求焦点时也立即响应。
        let focus = liquid::ease(ui.ctx(), id.with("focus"), focused);
        ui.painter().rect(
            area,
            CORNER_RADIUS,
            BG,
            Stroke::new(1.0_f32, liquid::mix(OUTLINE, MINT, focus)),
            StrokeKind::Inside,
        );
        let edit = rect(
            area.left() + 12.0,
            area.top() + 2.0,
            area.width() - 57.0,
            area.height() - 4.0,
        );
        let response = ui.place(
            edit,
            TextEdit::singleline(&mut dialog.path)
                .id(id)
                .hint_text(tr("输入 Java 目录或程序路径，按回车确认"))
                .font(face(14.0, false))
                .frame(false)
                .margin(Margin::ZERO)
                .vertical_align(Align::Center)
                .desired_width(edit.width()),
        );
        if dialog.focus_path {
            dialog.focus_path = false;
            response.request_focus();
        }
        if response.changed() {
            // 只要用户开始改写路径，旧的检查和后台下载都不能再抢走选择。
            self.retain_current_choice(dialog);
            dialog.verify = None;
            dialog.picker = None;
            dialog.error.clear();
        }
        if response.lost_focus()
            && ui.input(|i| i.key_pressed(Key::Enter))
            && !dialog.path.trim().is_empty()
        {
            let location = PathBuf::from(dialog.path.trim());
            // 与文件选择器共用探测规则，手输路径没有额外的候选主版本约束。
            self.verify(ui.ctx(), dialog, location, None);
        }
        let pick = centered(area.right_center() - vec2(22.0, 0.0), 36.0);
        if widgets::tool(
            ui,
            pick,
            "folder",
            tr("选择 Java 可执行文件"),
            Tone::Tab,
            dialog.picker.is_none(),
        ) {
            dialog.verify = None;
            dialog.picker = Some(Task::start(ui.ctx(), tr("选择 Java"), |job| {
                job.check()?;
                let picker = rfd::FileDialog::new().set_title(tr("选择 Java 可执行文件"));
                #[cfg(windows)]
                let picker = picker.add_filter("Java", &["exe"]);
                let selected = picker.pick_file();
                job.check()?;
                Ok(selected)
            }));
        }
    }

    fn transfer(&self, ui: &Ui, area: Rect) {
        let Some(task) = &self.download else { return };
        let progress = task.job.snapshot();
        let ratio = (progress.total > 0).then(|| progress.done as f32 / progress.total as f32);
        let mid = area.center().y;
        glyph(
            ui,
            "package",
            centered(pos2(area.left() + 12.0, mid), 19.0),
            MINT,
        );
        let phase = if task.job.cancelled() {
            tr("正在取消")
        } else {
            progress.phase.trim_end_matches(" Java")
        };
        let text = format!("Java {}   {phase}", self.build);
        let label_width = (area.width() * 0.53).min(288.0);
        let label = rect(area.left() + 30.0, area.top(), label_width, area.height());
        let used = line(ui, label, &text, 14.0, true, TEXT, Align::Min);
        ui.interact(label, ui.id().with("java-transfer"), Sense::hover())
            .on_hover_text(&text);
        let mut right = area.right();
        if task.job.can_cancel() {
            if btn(
                ui,
                centered(pos2(right - 19.0, mid), 38.0),
                "close",
                "",
                tr("取消 Java 下载"),
                Tone::Tab,
            )
            .clicked()
            {
                task.job.cancel();
            }
            right -= 44.0;
        }
        if let Some(value) = ratio {
            line(
                ui,
                rect(right - 44.0, area.top(), 44.0, area.height()),
                &format!("{:.0}%", value * 100.0),
                13.0,
                false,
                MUTED,
                Align::Max,
            );
            right -= 52.0;
        }
        let x = label.left() + used + 10.0;
        widgets::progress(
            ui,
            "java-download",
            rect(x, mid - 3.0, right - x, 6.0),
            ratio,
        );
    }

    /// 跟随全局只选中一行，副标题显示实测的全局入口，不把便携扫描当作核验结果。
    fn inherited_text(&self, lib: &Library, requirement: java::Requirement) -> String {
        let Some(global) = lib.choice("") else {
            return tr("自动匹配").to_owned();
        };
        if let Some(choice) = self
            .choices
            .iter()
            .find(|v| !v.runtime.portable && java::references(global, &v.runtime.path))
        {
            // 全局入口符合基础条件就直接沿用，只有不可用时才回退到自动匹配。
            return if requirement.accepts(&choice.runtime) {
                format!("Java {}   {}", choice.title(), choice.runtime.vendor)
            } else if crate::locale::english() {
                format!("Auto (global: Java {})", choice.title())
            } else {
                format!("自动匹配（全局为 Java {}）", choice.title())
            };
        }
        if self.checking_paths() {
            tr("正在检查全局配置…").to_owned()
        } else {
            tr("全局路径不可用，启动时自动匹配").to_owned()
        }
    }

    fn local_list(
        &self,
        ui: &mut Ui,
        area: Rect,
        lib: &Library,
        dialog: &mut Dialog,
        requirement: java::Requirement,
        busy: bool,
    ) -> Option<Action> {
        let mut list = widgets::pane(ui, area, "local-java");
        let request = dialog.request.is_some();
        // 全局页保留不可用入口及其原因，实例和补选只展示本次实际可选的候选。
        let global = !request && dialog.scope.is_empty();
        let saved = if request {
            None
        } else {
            lib.choice(&dialog.scope)
        };
        let active = saved.and_then(|path| {
            self.choices
                .iter()
                .position(|item| java::references(path, &item.runtime.path))
        });
        let unavailable = saved.is_some()
            && active.is_none_or(|n| {
                let runtime = &self.choices[n].runtime;
                runtime.portable || !requirement.accepts(runtime)
            });
        let mut action = None;
        let mut has_compatible = false;
        ScrollArea::vertical()
            .id_salt("local-java-list")
            .auto_shrink([false, false])
            .show(&mut list, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if !request {
                    let (symbol, title, detail) = if global {
                        (
                            "automatic",
                            tr("自动匹配"),
                            tr("依次尝试推荐版、最接近的更高版、最接近的更低版").to_owned(),
                        )
                    } else {
                        ("inherit", tr("跟随全局"), self.inherited_text(lib, requirement))
                    };
                    let row = rows::Local::plain(symbol, title, &detail, saved.is_none(), true);
                    if row.draw(ui, &mut dialog.reveal).choose {
                        action = Some(Action::Automatic);
                    }
                    // 等待核验或路径已失效时仍保留原选择，不能静默把另一版本显示为已选。
                    if unavailable && let Some(path) = saved {
                        let (symbol, title) = if self.checking_paths() {
                            ("refresh", tr("正在检查已选 Java…"))
                        } else {
                            ("notice", tr("已选 Java 不可用"))
                        };
                        let detail = path.display().to_string();
                        let row = rows::Local::plain(symbol, title, &detail, true, false);
                        let mut reveal = dialog.reveal;
                        row.draw(ui, &mut reveal);
                        if !self.checking_paths() {
                            dialog.reveal = false;
                        }
                    }
                }
                for (index, item) in self.choices.iter().enumerate() {
                    let selected = active == Some(index);
                    let compatible = requirement.accepts(&item.runtime);
                    if (selected && unavailable) || (!global && !compatible) {
                        continue;
                    }
                    has_compatible |= compatible;
                    let removing = self
                        .removing_plan
                        .as_ref()
                        .is_some_and(|p| java::references(&item.runtime.path, &p.entry));
                    let removable = !request
                        && item
                            .managed
                            .as_ref()
                            .is_some_and(|id| self.verified.contains_key(id));
                    let reason = if busy {
                        // 游戏与服务端共用受管安装，运行中和安装器等待补选时都不能移动目录。
                        if crate::locale::english() {
                            "Java is in use by a game, server, launch or installation"
                        } else {
                            "游戏、服务端、启动或安装任务正在使用 Java"
                        }
                    } else if self.download.is_some() {
                        tr("请等待 Java 安装完成")
                    } else if self.removing() {
                        tr("正在移除 Java")
                    } else {
                        ""
                    };
                    let title = format!("Java {}", item.title());
                    let path = item.runtime.path.display().to_string();
                    let row = rows::Local {
                        key: &item.key,
                        symbol: "java",
                        title: &title,
                        detail: &path,
                        item: Some(item),
                        checked: selected,
                        enabled: compatible && !removing && !(request && self.removing()),
                        removing,
                        removable,
                        reason,
                    };
                    let result = row.draw(ui, &mut dialog.reveal);
                    if result.remove {
                        action = Some(Action::Remove(index));
                    } else if result.choose {
                        action = Some(Action::Choose(index));
                    }
                }
                if !request
                    && !has_compatible
                    && !unavailable
                    && !self.scanning()
                    && !self.active()
                    && dialog.verify.is_none()
                {
                    // 空状态在列表剩余区域居中，用内容区相对坐标消除滚动偏移。
                    let offset = ui.next_widget_position().y - ui.max_rect().top();
                    let space = widgets::slot(ui, (area.height() - offset).max(90.0));
                    glyph(
                        ui,
                        "fox",
                        Rect::from_center_size(space.center() - vec2(0.0, 15.0), vec2(84.0, 60.0)),
                        TEXT,
                    );
                    line(
                        ui,
                        rect(space.left(), space.center().y + 20.0, space.width(), 24.0),
                        tr("未找到可用的 Java 运行环境"),
                        14.0,
                        false,
                        MUTED,
                        Align::Center,
                    );
                }
            });
        action
    }

    fn downloads(
        &mut self,
        ui: &mut Ui,
        mut area: Rect,
        app: &mut Launcher,
        dialog: &mut Dialog,
        requirement: java::Requirement,
    ) -> Result<()> {
        let mut start = area.left();
        let mut reset = false;
        // 全局、实例和游戏补选共用主版本目录；服务端不展示切换控件，只列出指定主版本的构建。
        if let java::Requirement::Game(recommended) = requirement {
            let mut majors: Vec<_> = java::GAME_MAJORS
                .into_iter()
                .filter(|major| requirement.accepts_major(*major))
                .collect();
            // 推荐版不在常用列表中时按降序插入，保留它两侧的版本；全局页没有推荐版。
            if requirement.accepts_major(recommended) && !majors.contains(&recommended) {
                let position = majors.partition_point(|major| *major > recommended);
                majors.insert(position, recommended);
            }
            // 同一行给搜索框保留输入和清空的空间。宽度不足时先只显示数字，再把筛选移到下一行。
            let count = majors.len() as f32;
            let padding = 8.0 + (count - 1.0) * 2.0;
            let room = area.width() - padding - 12.0 - 210.0;
            let stacked = room < count * 44.0;
            let tab_width = if stacked {
                (area.width() - padding) / count
            } else {
                (room / count).min(76.0)
            };
            let compact = tab_width < 70.0;
            let tabs = rect(start, area.top(), tab_width * count + padding, 40.0);
            design::scene::track(ui, tabs, BG);
            // 先绘制整组唯一的滑动底色，再画所有标题，选中块经过相邻按钮时不会遮挡文字。
            let slot_at = |index: usize| {
                rect(
                    start + 4.0 + (tab_width + 2.0) * index as f32,
                    area.top() + 4.0,
                    tab_width,
                    32.0,
                )
            };
            let selected = dialog.major;
            if let Some(index) = majors.iter().position(|major| *major == selected) {
                liquid::selection(ui, ui.id().with("java-major"), slot_at(index), ACCENT_FILL);
            }
            for (index, major) in majors.into_iter().enumerate() {
                let slot = slot_at(index);
                let tone = if selected == major {
                    Tone::Selected
                } else {
                    Tone::Tab
                };
                let label = if compact {
                    major.to_string()
                } else {
                    format!("Java {major}")
                };
                // 只标明推荐项。切换目录只改变构建列表，不改写实际选择。
                let tip = if major == recommended { tr("推荐") } else { "" };
                if btn(ui, slot, "", &label, tip, tone).clicked() && dialog.major != major {
                    dialog.major = major;
                    dialog.filter.clear();
                    reset = true;
                    // 选中底色位于按钮下层，下一帧开始向新版本滑动。
                    ui.ctx().request_repaint();
                }
            }
            if stacked {
                area.min.y = tabs.bottom() + 8.0;
            } else {
                start = tabs.right() + 12.0;
            }
        }
        let filter = rect(start, area.top(), area.right() - start, 40.0);
        reset |= design::search(
            ui,
            filter,
            "release-filter",
            &mut dialog.filter,
            tr("筛选小版本或构建号"),
        )
        .changed();
        area.min.y += 49.0;

        self.load_catalog(app, dialog.major, false);
        let catalog = &self.catalogs[&dialog.major];
        if catalog.loading.is_some() {
            widgets::progress(
                ui,
                "java-catalog",
                rect(area.left(), area.top(), area.width(), 3.0),
                None,
            );
        }
        area.min.y += 7.0;
        if !catalog.error.is_empty() {
            let error = rect(area.left(), area.top(), area.width(), 28.0);
            line(ui, error, &catalog.error, 13.0, false, ERROR, Align::Min);
            ui.interact(error, ui.id().with("catalog-error"), Sense::hover())
                .on_hover_text(&catalog.error);
            area.min.y += 32.0;
        }
        let filter = dialog.filter.trim();
        // Java 8 的系统属性通常是 1.8.0_442-b06，用户也可能只输入 8u442。
        // 额外匹配两种常用写法，实际安装和回收仍通过原始构建 ID 定位。
        let entries: Vec<_> = catalog
            .entries
            .iter()
            .enumerate()
            .filter(|(_, v)| {
                // 空条件直接保留全部版本，避免动效每一帧为整份目录分配构建 ID。
                filter.is_empty()
                    || v.id().contains(filter)
                    || (v.major == 8
                        && v.version.strip_prefix("8.0.").is_some_and(|patch| {
                            format!("1.8.0_{patch}-b{:02}", v.build).contains(filter)
                                || format!("8u{patch}").contains(filter)
                        }))
            })
            .collect();
        if entries.is_empty() {
            if catalog.error.is_empty() {
                let message = if catalog.loading.is_some() {
                    tr("正在获取可用版本…")
                } else if catalog.entries.is_empty() {
                    tr("官方暂未提供适合本机的 Java 运行环境")
                } else {
                    tr("没有匹配的小版本")
                };
                line(ui, area, message, 14.0, false, MUTED, Align::Center);
            }
            return Ok(());
        }

        let mut list = widgets::pane(ui, area, "java-versions");
        list.spacing_mut().item_spacing.y = 0.0;
        let mut scroll = ScrollArea::vertical()
            .id_salt(("java-catalog", dialog.major))
            .auto_shrink([false, false]);
        if reset {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        let mut selected = None;
        // 版本目录最多一万条，只排版视口中的行。用完整构建 ID 绑定点击，筛选不能改变下载对象。
        scroll.show_rows(
            &mut list,
            rows::RELEASE_HEIGHT,
            entries.len(),
            |ui, range| {
                for index in range {
                    let (original, release) = entries[index];
                    let id = release.id();
                    let installed = self
                        .choices
                        .iter()
                        .any(|item| item.managed.as_deref() == Some(id.as_str()));
                    if rows::release(ui, release, installed, original == 0) {
                        selected = Some(release.clone());
                    }
                }
            },
        );
        if let Some(release) = selected {
            // 上一次发布的原始凭据尚未写回时不可用新任务覆盖。
            self.finish_java_write(&mut app.lib)?;
            self.start_install(app, dialog, release);
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn java_download_follows_live_network_budget() -> Result<()> {
    use crate::job::Task;
    // 只在临时库内变更下载参数。用空清单代替联网和实际安装，不启动任何 JVM。
    let temp = tempfile::tempdir()?;
    let lib = Library::open(temp.path().to_owned())?;
    let mut app = Launcher::new(Context::default(), lib, None);
    let mut settings = Settings::default();
    app.lib.set_download_parallelism(1)?;
    app.set_download_rate(128)?;
    let install = app.download_job("Java 安装", &settings);
    assert!(install.rate_limited() && install.download_parallelism() == 1);
    settings.download = Some(Task::spawn(install.clone(), |_| anyhow::bail!("离线替代安装")));
    // 设置绘制期间真实的设置对象不在 Launcher 中，新任务必须仍能对已运行的安装调速。
    app.lib.set_download_parallelism(3)?;
    app.set_download_rate(0)?;
    let catalog = app.download_job("Java 清单", &settings);
    assert!(!install.rate_limited() && install.download_parallelism() == 3);
    settings.catalogs.entry(17).or_default().loading =
        Some(Task::spawn(catalog.clone(), |_| Ok(Vec::new())));
    app.set_download_rate(64)?;
    let other = app.download_job("普通安装", &settings);
    assert!(install.rate_limited() && catalog.rate_limited() && other.rate_limited());
    settings.cancel();
    assert!(install.cancelled() && catalog.cancelled() && !other.cancelled());
    Ok(())
}

#[cfg(test)]
#[test]
fn unprepared_instance_java_keeps_its_own_scope() -> Result<()> {
    use crate::library;
    // 使用临时 MMC 整合包，直接验证选择与写回，不执行系统 Java 或联网下载。
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("instances/pack");
    std::fs::create_dir_all(path.join(".minecraft"))?;
    let item = library::stage_mmc(&path, "pack", &library::component_index("1.20.1", "", "")?)?;
    let mut lib = Library::open(temp.path().to_owned())?;
    let global = temp.path().join("global-java");
    lib.set_java("", Some(&global))?;
    let mut settings = Settings::default();
    let mut dialog = Dialog { scope: item.id.clone(), ..Dialog::default() };
    dialog.set_requirement(Settings::instance_requirement(&lib, &item));
    assert_eq!(dialog.requirement, Some(java::Requirement::Game(0)));
    let local = temp.path().join("instance-java");
    let chosen = java::Runtime {
        path: local.clone(), major: 21, version: "21".into(),
        vendor: String::new(), arch: String::new(), portable: false,
    };
    settings.choose(&mut dialog, &mut lib, Some(chosen))?;
    assert_eq!(lib.java_preferences(&item.id).collect::<Vec<_>>(), [local.as_path(), global.as_path()]);
    // 恢复继承只清除实例选择，首次准备后的推荐版不能反过来修改全局路径。
    settings.choose(&mut dialog, &mut lib, None)?;
    assert_eq!(lib.java_preferences(&item.id).collect::<Vec<_>>(), [global.as_path()]);
    let version = path.join("version.json");
    std::fs::write(&version, br#"{"id":"1.20.1","javaVersion":{"majorVersion":17}}"#)?;
    assert_eq!(Settings::instance_requirement(&lib, &item)?, java::Requirement::Game(17));
    // 已存在但不完整的清单不属于未准备状态，继续走修复入口。
    std::fs::write(version, br#"{"id":"1.20.1"}"#)?;
    assert!(Settings::instance_requirement(&lib, &item).is_err());
    Ok(())
}

#[cfg(test)]
#[test]
fn java_search_moves_with_reduced_motion() {
    // 用真实 egui 帧复现只打开减少动态效果、没有鼠标输入和新搜索结果的状态。
    let ctx = egui::Context::default();
    design::configure(&ctx);
    design::theme::Look { still: true, ..Default::default() }.apply(&ctx, None);
    let frame = |time: f64, searching: bool| {
        let mut left = None;
        let output = ctx.run(RawInput { time: Some(time), ..Default::default() }, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                if searching {
                    widgets::progress(ui, "java-scan", rect(20., 30., 400., 3.), None);
                }
            });
        });
        // 只读取搜索短条，排除固定的背景轨道。
        for shape in output.shapes {
            if let Shape::Rect(bar) = shape.shape && bar.fill == MINT {
                left = Some(bar.rect.left());
            }
        }
        (left, output.viewport_output[&ViewportId::ROOT].repaint_delay)
    };
    frame(0., true);
    let (first, _) = frame(0.25, true);
    let (next, delay) = frame(0.75, true);
    // 等待条可以向任一方向移动，不能在没有输入时停住。
    assert_ne!(next.unwrap(), first.unwrap());
    assert!(delay <= std::time::Duration::from_millis(33));
    // 扫描完成后撤掉短条，同时停止申请等待帧。
    assert_eq!(frame(1., false), (None, std::time::Duration::MAX));
}
