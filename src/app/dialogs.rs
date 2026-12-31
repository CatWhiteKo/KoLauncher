//! 弹窗只处理确认、补齐和错误。下载、解压、身份验证均由对应工作线程执行。
use super::*;
use super::{browser::bytes_text, home::loader_title};
use crate::locale::tr;

/// “放弃”仅授权下一次实际关闭。若其他保存失败，仍保留原编辑器和所有笔划。
#[derive(PartialEq, Eq)]
pub(super) enum DraftExit {
    Idle,
    Asking,
    Approved,
}

/// 预览与差异确认都只在有安装名额时允许提交。名额不足不是已入队，恢复后仍由玩家确认。
pub(super) fn install_button(
    ui: &mut Ui,
    icon: &str,
    action: &str,
    ready: bool,
    has_slot: bool,
) -> bool {
    ui.add_enabled_ui(ready && has_slot, |ui| {
        let label = if has_slot {
            action
        } else if crate::locale::english() {
            "Waiting for slot"
        } else {
            "等待安装名额"
        };
        button(ui, icon, label, true).clicked()
    })
    .inner
}

pub(super) fn modal(key: &str) -> Modal {
    // 模态窗口需要盖住信息密集的正文，只统一圆角和外沿反光，不使用会透字的面板材质。
    let floating = scene::active();
    let radius = if floating { scene::RADIUS } else { CORNER_RADIUS };
    let edge = if floating { OUTLINE.gamma_multiply(0.64) } else { OUTLINE };
    Modal::new(Id::new(key)).frame(
        Frame::new()
            .fill(SURFACE)
            // 浮层只用向下的柔和阴影与工作区分层，常驻控件不重复投影。
            .shadow(egui::epaint::Shadow {
                offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(50),
            })
            .inner_margin(Margin::same(18))
            .stroke(Stroke::new(1.0_f32, edge))
            .corner_radius(radius),
    )
}

/// 固定图标列与标题基线，长名称只在本行截断，悬停保留完整文本。
pub(super) fn heading(ui: &mut Ui, key: &str, title: &str, tint: Color32) {
    let (_, row) = ui.allocate_space(vec2(ui.available_width(), 32.));
    glyph(
        ui,
        key,
        centered(row.left_center() + vec2(11., 0.), 20.),
        tint,
    );
    let area = rect(row.left() + 31., row.top(), row.width() - 31., row.height());
    if middle_line(ui, area, title, 20., true, TEXT) {
        ui.interact(area, ui.id().with(("heading", key)), Sense::hover())
            .on_hover_text(title);
    }
    ui.painter().hline(
        row.x_range(),
        row.bottom() + 3.,
        Stroke::new(1.0_f32, DIVIDER),
    );
    ui.add_space(5.);
}

/// 只在创建新实例时显示。保留原始版本或项目标题，输入框为空时沿用这个标题。
pub(super) fn instance_name_field(ui: &mut Ui, name: &mut String, default: &str) -> bool {
    let (_, area) = ui.allocate_space(vec2(ui.available_width(), 36.));
    let id = ui.id().with("new-instance-name");
    let focused = ui.memory(|memory| memory.has_focus(id));
    // 留出独立的铅笔图标区域，长名称在输入框内横向滚动，不挤占右侧边距。
    let heat = liquid::field(ui, id, area, focused);
    glyph(
        ui,
        "edit",
        centered(area.left_center() + vec2(20., -heat), 18.),
        liquid::mix(MUTED, MINT, heat),
    );
    let field = Rect::from_min_max(area.min + vec2(36., 2.), area.max - vec2(12., 2.));
    // 空白时直接展示创建后采用的真实名称，输入后只保留用户的草稿。
    ui.place(
        field,
        TextEdit::singleline(name)
            .id(id)
            .font(face(15., false))
            .hint_text(format!("{}    {default}", tr("实例名称")))
            .frame(false)
            .margin(Margin::ZERO)
            .vertical_align(Align::Center)
            .desired_width(field.width()),
    )
    .on_hover_text(if crate::locale::english() {
        format!("Leave blank to use {default}")
    } else {
        format!("留空使用 {default}")
    });
    // 与重命名共用校验。超长输入保留原文供修改，不能截断后直接安装。
    if let Err(error) = Instance::creation_name(name, default) {
        // 错误保持单行，长路径的详细信息通过悬停展示，避免推走安装按钮。
        let reason = error.to_string();
        ui.add(Label::new(RichText::new(&reason).color(ERROR)).truncate())
            .on_hover_text(reason);
        return false;
    }
    true
}

/// 每次重命名单独保存本次的文件夹选择，不修改全局策略。
pub(super) struct Rename {
    pub item: Instance,
    pub name: String,
    pub focus: bool,
    pub folder: bool,
}

impl Launcher {
    pub(super) fn dropped(&mut self, ctx: &Context) {
        let paths = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|item| item.path.clone())
                .collect::<Vec<_>>()
        });
        if paths.is_empty() {
            return;
        }
        if let Some(manual) = self.manual.front() {
            // 手动补齐优先接收拖入内容。清单外的文件不会被复制或上传。
            manual.add(paths);
            return;
        }
        // 衣柜仅接收预览用的 PNG 文件，禁止拖入时产生网络写入或启动整合包导入。
        if self.wardrobe.open {
            if self.login.is_none() && self.warnings.is_empty() && !self.closing {
                self.wardrobe_drop(&paths);
            }
            return;
        }
        // 实例管理中由各栏目自己的文件选择器校验输入，避免世界 ZIP 误入整合包安装流程。
        if self.settings.page_scope().is_some_and(|id| !id.is_empty()) {
            self.warn("请在实例侧栏选择对应栏目，使用导入图标选择文件。");
            return;
        }
        if self.login.is_some()
            || self.before_download.is_some()
            || self.preview.is_some()
            || self.mod_dialog_active()
            || self.sidebar.edit.is_some()
            || self.sidebar.updates.is_some()
            || self.remove.is_some()
            || self.sleep_request.is_some()
            || self.export.is_some()
            || self.history.is_some()
            || self.doctor.is_some()
            || self.running_open
            || !self.checks.is_empty()
            || !self.diagnoses.is_empty()
            || self.upgrade.is_some()
            || self.rename.is_some()
            || self.trial.is_some()
            || self.diagnostic_panel.is_some()
            || self.transfer.is_some()
        {
            return;
        }
        // 只让当前可见的服务端工作区接收目录和启动文件，设置页覆盖主页时不在背后导入。
        if self.page == Page::Servers && self.settings.page_scope().is_none() {
            if self.palette.is_some() || !self.warnings.is_empty() {
                return;
            }
            if let [path] = paths.as_slice() {
                let result = self.studio.import_server(ctx, path.clone());
                self.report(result);
            } else {
                self.warn("请一次拖入一个服务端目录或启动文件。");
            }
            return;
        }
        if let [path] = paths.as_slice() {
            // 直接拖入 MMC 实例目录、入口文件或本地整合包均走后台预览，不在窗口线程扫描文件。
            self.local_pack(path.clone());
        } else {
            self.warn("请一次拖入一个整合包或实例目录。");
        }
    }

    pub(super) fn pending_blocks(&self) -> bool {
        self.settings.pending_blocks() || self.studio.pending_blocks()
    }

    /// 自动隐藏和自动退出共用同一条交互边界。显式状态覆盖本帧还没绘制的弹窗，
    /// 界面焦点则覆盖设置内的文字输入、子弹窗及文件选择等局部编辑。
    pub(super) fn awaiting_interaction(&self) -> bool {
        self.updater.awaiting_install() || self.other_interaction() || self.ctx.wants_keyboard_input()
    }

    /// 更新退出时只排除安装包自己，其他确认、诊断和编辑仍然拦截自动关窗。
    pub(super) fn other_interaction(&self) -> bool {
        self.pending_blocks() || self.draft_exit != DraftExit::Idle
            || self.login.is_some() || self.authorizing.is_some() || self.palette.is_some()
            || self.rename.is_some() || self.remove.is_some() || self.export.is_some() || self.trial.is_some()
            || self.sidebar.edit.is_some() || self.sidebar.updates.is_some() || self.sleep_request.is_some()
            || self.history.is_some() || self.doctor.is_some() || self.review.is_some()
            || self.diagnostic_panel.is_some()
            || self.before_download.is_some() || self.preview.is_some() || self.upgrade.is_some()
            || !self.manual.is_empty() || !self.checks.is_empty() || self.mod_dialog_active()
            || !self.warnings.is_empty() || !self.diagnoses.is_empty() || self.running_open
            || self.wardrobe.open || self.ctx.memory(|memory| memory.top_modal_layer().is_some())
    }

    pub(super) fn dialogs(&mut self, ctx: &Context) {
        if self.closing {
            return;
        }
        if self.draft_exit == DraftExit::Asking {
            // 仅主动关窗才询问。自动退出遇到草稿会直接留下窗口，绝不替用户做选择。
            let english = crate::locale::english();
            let dialog = modal("exit-world-draft").show(ctx, |ui| {
                ui.set_width(380.0_f32.min((ctx.content_rect().width() - 52.).max(230.)));
                heading(ui, "world-edit", if english { "Discard unapplied block edits?" } else { "放弃未应用的方块修改？" }, AMBER);
                ui.horizontal_wrapped(|ui| {
                    let keep = button(ui, "", if english { "Keep editing" } else { "继续编辑" }, true).clicked();
                    let discard = button(ui, "", if english { "Discard and exit" } else { "放弃并退出" }, false).clicked();
                    (keep, discard)
                }).inner
            });
            if dialog.inner.0 || dialog.should_close() {
                self.draft_exit = DraftExit::Idle;
            } else if dialog.inner.1 {
                self.draft_exit = DraftExit::Approved;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        } else if let Some(text) = self.warnings.front() {
            let result = modal("notice").show(ctx, |ui| {
                ui.set_width(390.);
                heading(ui, "notice", tr("操作提示"), AMBER);
                ScrollArea::vertical().max_height(210.).show(ui, |ui| {
                    ui.add(Label::new(text).wrap().selectable(true));
                });
                ui.add_space(5.);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    button(ui, "", tr("确定"), true).clicked()
                })
                .inner
            });
            if result.inner
                || result.should_close()
                || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
            {
                self.warnings.pop_front();
            }
        } else if let Some(play) = self.runs.values_mut().find(|p| p.confirming_stop()) {
            // 确认只对仍在等待的这一次运行生效。游戏自行退出后，本弹窗也会自动消失。
            let mut force = false;
            let mut cancel = false;
            let result = modal("force-stop-game").show(ctx, |ui| {
                ui.set_width(380.);
                heading(ui, "stop", tr("强制结束游戏？"), ERROR);
                ui.add(Label::new(RichText::new(play.item.label()).strong()).truncate())
                    .on_hover_text(play.item.label());
                ui.add(
                    Label::new(tr(
                        "游戏可能还在保存世界。强制结束会丢失未保存的进度，也可能损坏存档。",
                    ))
                    .wrap(),
                );
                ui.add_space(6.);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (_, area) = ui.allocate_space(vec2(116., 34.));
                    force = btn(ui, area, "stop", tr("强制结束"), "", Tone::Stop).clicked();
                    cancel = button(ui, "", tr("继续等待"), false).clicked();
                });
            });
            if force || cancel || result.should_close() {
                play.confirm_stop(force);
            }
        } else if !self.checks.is_empty() {
            self.check_dialog(ctx);
        } else if self.review.is_some() {
            self.review_dialog(ctx);
        } else if let Some(request) = self.manual.front().cloned() {
            self.missing_files(ctx, &request);
        } else if self.trial.is_some() {
            self.trial_dialog(ctx);
        } else if !self.diagnoses.is_empty() {
            self.show_diagnosis(ctx);
        } else if self.running_open && !self.runs.is_empty() {
            self.running_dialog(ctx);
        } else if self.mod_dialog_active() {
            self.mod_dialog(ctx);
        } else if self.sidebar.edit.is_some() {
            self.shelf_dialog(ctx);
        } else if self.sidebar.updates.is_some() {
            self.pack_check_dialog(ctx);
        } else if self.sleep_request.is_some() {
            self.confirm_hibernation(ctx);
        } else if self.remove.is_some() {
            self.confirm_removal(ctx);
        } else if self.export.is_some() {
            self.export_dialog(ctx);
        } else if self.doctor_visible() {
            self.doctor_dialog(ctx);
        } else if self.history.is_some() {
            self.history_dialog(ctx);
        } else if self.upgrade.is_some() {
            self.upgrade_dialog(ctx);
        } else if self.rename.is_some() {
            self.rename_dialog(ctx);
        } else if self.before_download.is_some() {
            self.confirm_download(ctx);
        } else if self.preview.is_some() {
            self.confirm_preview(ctx);
        } else if self.wardrobe.confirming() && self.login.is_none() {
            self.wardrobe_dialog(ctx);
        } else if self.login.is_none()
            // 在线解析期间不展示无法兑现的本地导入提示，衣柜仍可独立接收皮肤。
            && (self.wardrobe.open || (self.transfer.is_none() && !self.downloads.active()))
            && ctx.input(|i| !i.raw.hovered_files.is_empty())
        {
            // 只在窗口接收拖入时显示目标，平时不重复占用主界面空间。
            let area = ctx.content_rect().shrink(14.);
            let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("drop")));
            painter.rect(
                area,
                CORNER_RADIUS,
                BG.gamma_multiply(0.90),
                Stroke::new(2.0_f32, MINT),
                StrokeKind::Inside,
            );
            painter.text(
                area.center(),
                Align2::CENTER_CENTER,
                if self.wardrobe.open {
                    tr("松开以试穿 PNG 皮肤")
                } else {
                    tr("松开以预览整合包")
                },
                face(22., true),
                TEXT,
            );
        }
    }

    fn rename_dialog(&mut self, ctx: &Context) {
        let Some(Rename {
            item: instance,
            name,
            focus,
            folder,
        }) = &mut self.rename
        else {
            return;
        };
        let mut cancel = false;
        let mut confirm = false;
        let dialog = modal("rename").show(ctx, |ui| {
            ui.set_width(360.);
            heading(ui, "edit", tr("重命名实例"), MINT);
            let edit = ui.add(
                TextEdit::singleline(name)
                    .desired_width(f32::INFINITY)
                    .margin(Margin::symmetric(10, 8)),
            );
            if std::mem::take(focus) {
                edit.request_focus();
                if let Some(mut state) = TextEdit::load_state(ctx, edit.id) {
                    use egui::text::{CCursor, CCursorRange};
                    state.cursor.set_char_range(Some(CCursorRange::two(
                        CCursor::new(0),
                        CCursor::new(name.chars().count()),
                    )));
                    state.store(ctx, edit.id);
                }
            }
            // 仅“每次询问”显示本次选项；固定策略不再出现第二个输入来源。
            if self.lib.behavior().rename == library::preferences::RenameMode::Ask {
                let caption = if crate::locale::english() {
                    "Rename instance folder too"
                } else {
                    "同时重命名实例文件夹"
                };
                ui.add(crate::design::pixel_check(folder, caption));
            }
            let validation = Instance::validate_name(name);
            if let Err(message) = &validation {
                ui.colored_label(ERROR, message.to_string());
            }
            let valid = validation.is_ok();
            confirm = valid && edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(valid, |ui| {
                    confirm |= button(ui, "", tr("重命名"), true).clicked();
                });
                cancel = button(ui, "", tr("取消"), false).clicked();
            });
        });
        if cancel || dialog.should_close() {
            self.rename = None;
            return;
        }
        if confirm {
            if name.trim() == instance.name {
                self.rename = None;
                return;
            }
            // 确认时再次核对占用，不能让后台操作继续写入已经改名的旧路径。
            let item = instance.clone();
            let title = name.trim().to_owned();
            let change_folder = *folder;
            if !self.can_move_instance(&item) {
                self.warn("请先关闭该实例的游戏和设置，等待相关任务完成后再改名。");
                return;
            }
            let result = if change_folder {
                self.lib.rename_instance(&item, &title)
            } else {
                self.lib.rename_display(&item, &title)
            };
            if let Some(id) = self.report(result) {
                // 已结束游戏的日志也随目录迁移。
                if let Some(console) = self.consoles.remove(&item.id) {
                    self.consoles.insert(id.clone(), console);
                }
                if let Some(view) = self.log_view.as_mut().filter(|v| v.id == item.id) {
                    view.id.clone_from(&id);
                }
                // 清除针对旧名称的检索，改名排序后仍滚动到同一个实例。
                self.filter.clear();
                self.sidebar.reveal = true;
                self.select_instance(&id);
                self.rename = None;
                self.instances_changed();
            }
        }
    }

    fn confirm_download(&mut self, ctx: &Context) {
        let Some((project, release)) = &self.before_download else {
            return;
        };
        let mut accept = false;
        let mut cancel = false;
        let dialog = modal("download-zip").show(ctx, |ui| {
            ui.set_width(410.);
            let name = &project.name;
            heading(ui, "package", name, MINT);
            let info = release.size().map_or_else(
                || "CurseForge".to_owned(),
                |n| format!("CurseForge   ·   {}", bytes_text(n)),
            );
            ui.colored_label(MUTED, info);
            ui.add(Label::new(release.file_name()).truncate())
                .on_hover_text(release.file_name());
            ui.add_space(5.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                accept = button(ui, "download", tr("下载并预览"), true).clicked();
                cancel = button(ui, "", tr("取消"), false).clicked();
            });
        });
        // 下载只为读取清单。选装文件和最终发布仍需用户在内容预览中选择和确认。
        if cancel || dialog.should_close() {
            self.before_download = None;
        } else if accept && let Some((project, release)) = self.before_download.take() {
            self.prepare_pack(project, release, None, String::new());
        }
    }

    fn confirm_preview(&mut self, ctx: &Context) {
        // 上限可在下载预览包的过程中调低。名额不足时保留编辑和取消，只等待安装入口。
        let has_slot = self.has_installation_slot();
        let Some(current) = self.preview.as_mut() else {
            return;
        };
        // 只在内容实际改变时保存，滚动、展开和悬停不会重写下载队列。
        let mut changed = false;
        let previous_name = current.pack.instance_name.clone();
        let previous_target = current.target.as_ref().map(|item| item.id.clone());
        if let Some(done) = Task::take(&mut current.loading) {
            match done {
                Ok(files) => {
                    // 使用集合线性核对恢复的勾选，避免大包全选时在界面线程逐项嵌套查找。
                    let available: HashSet<_> = files.iter()
                        .filter(|f| f.available)
                        .map(|f| f.id)
                        .collect();
                    let before = current.chosen.len();
                    current.chosen.retain(|id| available.contains(id));
                    if current.chosen.len() != before {
                        changed = true;
                        current.error = format!(
                            "{} 个原选文件已变化或不可用，已取消勾选。",
                            before - current.chosen.len()
                        );
                    }
                    current.choices = files;
                }
                Err(e) => current.error = format!("{e:#}"),
            }
        }
        let mut accept = false;
        let mut cancel = false;
        let dialog = modal("preview").show(ctx, |ui| {
            // 根据窗口宽度留出边框与外侧间隔，记录正文起点用于计算可选列表的剩余高度。
            ui.set_width((ctx.content_rect().width() - 64.).clamp(260., 432.));
            let top = ui.cursor().top();
            let package = current.pack.kind == Kind::Pack;
            heading(
                ui,
                if package { "package" } else { "download" },
                &current.pack.name,
                MINT,
            );
            let pack = &current.pack;
            let mut details = vec![format!("Minecraft {}", pack.mc)];
            if !pack.loader.is_empty() {
                details.push(
                    format!("{} {}", loader_title(&pack.loader), pack.loader_version)
                        .trim()
                        .to_owned(),
                );
            }
            if let Some(version) = pack.extra_lite() {
                details.push(format!("LiteLoader {version}"));
            }
            if !pack.version.is_empty() {
                details.push(pack.version.clone());
            }
            let info = details.join("   ·   ");
            ui.add(Label::new(RichText::new(&info).color(MUTED)).truncate())
                .on_hover_text(info);
            // 在线整合包、本地 ZIP 和目录导入共用此处。给现有实例添加内容时不提供改名入口。
            // 新建为默认行为，用户显式选择同一来源、同一项目的实例才进入更新预览。
            if package && !current.candidates.is_empty() {
                crate::design::combo("upgrade-target")
                    .width(ui.available_width())
                    .selected_text(
                        current
                            .target
                            .as_ref()
                            .map_or(tr("安装为新实例"), Instance::label),
                    )
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut current.target, None, tr("安装为新实例"));
                        for item in &current.candidates {
                            ui.selectable_value(
                                &mut current.target,
                                Some(item.clone()),
                                format!("{} · {}", tr("更新整合包"), item.label()),
                            );
                        }
                    });
            }
            let valid_name = !package
                || current.target.is_some()
                || instance_name_field(ui, &mut current.pack.instance_name, &current.pack.name);
            let pack = &current.pack;
            if let Some(inst) = &current.target
                && !package
            {
                // 安装现有实例内容时，以高对比目标栏标出实际接收文件的实例。
                let (_, area) = ui.allocate_space(vec2(ui.available_width(), 34.));
                ui.painter().rect_filled(area, CORNER_RADIUS, PANEL);
                glyph(
                    ui,
                    "cube",
                    centered(area.left_center() + vec2(17., 0.), 17.),
                    MINT,
                );
                line(
                    ui,
                    rect(
                        area.left() + 33.,
                        area.top(),
                        area.width() - 45.,
                        area.height(),
                    ),
                    &format!("安装到  {}", inst.label()),
                    15.,
                    true,
                    TEXT,
                    Align::Min,
                );
                ui.interact(area, ui.id().with("pack-target"), Sense::hover())
                    .on_hover_text(inst.path.display().to_string());
                match pack.kind {
                    Kind::Mod => {
                        if !self.lib.mod_preferences().dependencies {
                            // 关闭自动前置时仍须安装模组运行所需的加载器。
                            if inst.loader.is_empty() {
                                ui.label(format!(
                                    "将安装 {}，前置模组需自行安装。",
                                    loader_title(&pack.loader)
                                ));
                            } else {
                                ui.label("前置模组需自行安装。");
                            }
                        } else if inst.loader.is_empty() {
                            ui.label(format!(
                                "将为原版实例安装 {} 和模组所需的依赖。",
                                loader_title(&pack.loader)
                            ));
                        } else {
                            ui.label(tr("同时安装此模组所需的依赖。"));
                        }
                    }
                    Kind::Shader => {
                        ui.label(tr("光影需在游戏中通过兼容的渲染模组启用。"));
                    }
                    _ => {}
                }
            } else {
                // 预览显示真实清单数量。导入已有实例时明确排除原存档和账号。
                let summary = if pack.mmc_folder() {
                    format!(
                        "MultiMC / Prism   ·   复制 {} 个文件，不含存档",
                        pack.required
                    )
                } else if pack.source.is_none() {
                    format!("MultiMC / Prism   ·   {} 个游戏文件", pack.required)
                } else {
                    let mut parts = vec![];
                    if pack.required > 0 {
                        parts.push(format!("{} 个必要文件", pack.required));
                    }
                    if pack.overlays() > 0 {
                        parts.push(format!("{} 个配置包", pack.overlays()));
                    }
                    parts.join("   ·   ")
                };
                if !summary.is_empty() {
                    ui.add(Label::new(summary).wrap());
                }
                // 提前说明启动时仍需联网，让纯本地导入和在线安装的预期保持一致。
                let preparation = if pack.loader.is_empty() {
                    tr("首次启动时下载所需的原版游戏文件。")
                } else {
                    tr("首次启动时下载原版游戏文件并安装加载器。")
                };
                ui.add(Label::new(RichText::new(preparation).size(13.).color(MUTED)).wrap());
            }
            // 在线整合包和本地清单共用选装列表。恢复时即使列表已清空，也展示失效提示。
            if pack.optional > 0 {
                choices(ui, current, top, &mut changed);
            } else if !current.error.is_empty() {
                ui.add(Label::new(RichText::new(&current.error).color(AMBER)).truncate())
                    .on_hover_text(&current.error);
            }
            ui.add_space(3.);
            if matches!(current.pack.kind, Kind::Pack | Kind::Mod) {
                ui.add(
                    Label::new(
                        RichText::new(tr("模组和加载器可以运行第三方代码，请确认来源可信。"))
                            .size(13.)
                            .color(MUTED),
                    )
                    .wrap(),
                );
            }
            ui.add_space(5.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let local = current.pack.source.is_none();
                let action = if local {
                    tr("导入为新实例")
                } else if package && current.target.is_some() {
                    tr("文件差异")
                } else if package {
                    tr("安装为新实例")
                } else {
                    tr("安装")
                };
                let ready = current.loading.is_none()
                    && (current.chosen.is_empty() || !current.choices.is_empty())
                    && valid_name
                    && (!self.settings.removing() || !current.pack.needs_java());
                let icon = if local { "folderAdd" } else { "download" };
                accept = install_button(ui, icon, action, ready, has_slot);
                cancel = button(ui, "", tr("取消"), false).clicked();
            });
        });
        if cancel || dialog.should_close() {
            // 本地导入只丢弃自己的预览，不能结束队列中正在解析或等待确认的在线任务。
            self.dismiss_preview(downloads::Outcome::Cancelled);
        } else {
            // 确认前同步最后一次编辑。只写当前在线请求，本地导入不会把文件路径写入队列。
            if changed || accept || previous_name != current.pack.instance_name
                || previous_target.as_deref() != current.target.as_ref().map(|item| item.id.as_str())
            {
                self.save_preview();
            }
            if accept && let Some(confirmation) = self.preview.take() {
                // 先记录本轮归属，再移交安装计划；启动失败也只退回本条在线请求。
                let queued = self.downloads.owns_preview(&confirmation);
                let result = self.install_pack(confirmation);
                if queued && result.is_err() {
                    self.end_download(downloads::Outcome::Failed);
                }
                self.report(result);
            }
        }
    }

    fn missing_files(&mut self, ctx: &Context, request: &packs::Manual) {
        let matched = request.matched().into_iter().collect::<HashSet<_>>();
        let left = request
            .files
            .iter()
            .filter(|f| !matched.contains(&f.sha1))
            .collect::<Vec<_>>();
        let mut cancel = false;
        let dialog = modal("manual").show(ctx, |ui| {
            let total = request.files.len();
            ui.set_width(520.);
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr("补齐缺失文件")).font(face(19., true)));
                ui.colored_label(MINT, format!("{} / {total}", total - left.len()));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    cancel = icon(ui, "close", tr("取消安装")).clicked();
                    if !left.is_empty()
                        && icon(ui, "download", tr("打开下一组未匹配的下载页，每次最多五个"))
                            .clicked()
                    {
                        let group =
                            Id::new(("manual-group", request.files.first().map(|f| &f.sha1)));
                        // 以固定清单位置轮转，上一批被识别后不会把下一批向前跳过。
                        let start =
                            ctx.data(|d| d.get_temp::<usize>(group)).unwrap_or_default() % total;
                        let mut next = start;
                        let mut opened = 0;
                        for row in (start..total).chain(0..start) {
                            let file = &request.files[row];
                            if matched.contains(&file.sha1) {
                                continue;
                            }
                            self.open_site(&file.website);
                            next = (row + 1) % total;
                            opened += 1;
                            if opened == 5 {
                                break;
                            }
                        }
                        ctx.data_mut(|d| d.insert_temp(group, next));
                    }
                });
            });
            ui.colored_label(
                MUTED,
                tr("点击文件前往 CurseForge 下载，全部匹配后自动继续。"),
            );
            // 已匹配文件数量变化时平滑移动，不为静止的人工下载列表持续重绘。
            let (id, track) = ui.allocate_space(vec2(ui.available_width(), 4.));
            ui.painter().rect_filled(track, CORNER_RADIUS, OUTLINE);
            liquid::progress(
                ui,
                id,
                track,
                Some((total - left.len()) as f32 / total.max(1) as f32),
                MINT,
            );
            let status = request.status();
            if !status.is_empty() {
                ui.add(Label::new(RichText::new(&status).size(13.).color(MINT)).truncate())
                    .on_hover_text(status);
            }
            let max = (ctx.content_rect().height() - 275.).clamp(80., 345.);
            ScrollArea::vertical()
                .max_height(max)
                .show_rows(ui, 43., total, |ui, rows| {
                    for i in rows {
                        let item = &request.files[i];
                        let found = matched.contains(&item.sha1);
                        let (area, r) =
                            ui.allocate_exact_size(vec2(ui.available_width(), 43.), Sense::click());
                        row_highlight(ui, r.id, area, r.hovered(), HOVER);
                        glyph(
                            ui,
                            if found { "check" } else { "package" },
                            centered(area.left_center() + vec2(17., 0.), 19.),
                            if found { MINT } else { AMBER },
                        );
                        line(
                            ui,
                            rect(area.left() + 36., area.top(), area.width() - 155., 43.),
                            &item.name,
                            14.,
                            false,
                            TEXT,
                            Align::Min,
                        );
                        line(
                            ui,
                            rect(area.right() - 110., area.top(), 103., 43.),
                            &bytes_text(item.size),
                            13.,
                            false,
                            MUTED,
                            Align::Max,
                        );
                        if !found
                            && r.on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(&item.name)
                                .clicked()
                        {
                            self.open_site(&item.website);
                        }
                    }
                });
            ui.horizontal(|ui| {
                let (area, r) =
                    ui.allocate_exact_size(vec2(ui.available_width() - 52., 48.), Sense::click());
                ui.painter().rect(
                    area,
                    CORNER_RADIUS,
                    SELECTED,
                    Stroke::new(
                        1.0_f32,
                        liquid::mix(
                            OUTLINE,
                            MINT,
                            liquid::ease(ui.ctx(), r.id.with("edge"), r.hovered()),
                        ),
                    ),
                    StrokeKind::Inside,
                );
                line(
                    ui,
                    area,
                    tr("拖入文件或点击选择"),
                    14.,
                    false,
                    MINT,
                    Align::Center,
                );
                if r.on_hover_cursor(CursorIcon::PointingHand).clicked()
                    && let Some(paths) = rfd::FileDialog::new().pick_files()
                {
                    request.add(paths);
                }
                if icon(ui, "folderAdd", tr("临时添加下载目录")).clicked()
                    && let Some(dir) = rfd::FileDialog::new().pick_folder()
                {
                    request.add(vec![dir]);
                }
            });
        });
        if cancel || dialog.should_close() {
            request.cancel();
        }
    }
}

fn choices(ui: &mut Ui, current: &mut Confirmation, top: f32, changed: &mut bool) {
    // 只在主动展开时查询可选文件。未展开或核对失败时仍能安装全部必需文件。
    let available = current.choices.iter().filter(|item| item.available).count();
    let total = if current.choices.is_empty() {
        current.pack.optional
    } else {
        available
    };
    ui.horizontal(|ui| {
        // 标题只显示一次数量，过长时为右侧全选图标预留独立点击区域。
        let title = if crate::locale::english() {
            format!("Optional files   {} / {total}", current.chosen.len())
        } else {
            format!("可选文件     {} / {total}", current.chosen.len())
        };
        let width = (ui.available_width() - 34. - ui.spacing().item_spacing.x).max(1.);
        let (_, area) = ui.allocate_space(vec2(width, 34.));
        if btn(
            ui,
            area,
            if current.expanded { "down" } else { "forward" },
            &title,
            match (crate::locale::english(), current.expanded) {
                (true, true) => "Collapse optional files",
                (true, false) => "Expand optional files",
                (false, true) => "收起可选文件",
                (false, false) => "展开可选文件",
            },
            Tone::Plain,
        )
        .clicked()
        {
            current.expanded = !current.expanded;
            if current.expanded && current.choices.is_empty() && current.loading.is_none() {
                current.error.clear();
                let pack = current.pack.clone();
                current.loading =
                    Some(Task::start(ui.ctx(), tr("获取可选文件"), move |job| {
                        packs::choices(&pack, job)
                    }));
            }
        }
        // 恢复时目录查询失败，保留原选择供重试。用户也可明确清空后只装必需文件。
        if current.expanded && current.loading.is_none() && current.choices.is_empty()
            && !current.chosen.is_empty()
            && icon(ui, "reset", tr("取消全选")).clicked()
        {
            current.chosen.clear();
            *changed = true;
        }
        if current.expanded && available > 0 {
            let all = available == current.chosen.len();
            if icon(
                ui,
                if all { "reset" } else { "check" },
                if all {
                    tr("取消全选")
                } else {
                    tr("全选可用文件")
                },
            )
            .clicked()
            {
                *changed = true;
                current.chosen.clear();
                if !all {
                    current
                        .chosen
                        .extend(current.choices.iter().filter(|v| v.available).map(|v| v.id));
                }
            }
        }
    });
    if !current.expanded {
        return;
    }
    if current.loading.is_some() {
        liquid::waiting(ui);
        return;
    }
    if !current.error.is_empty() {
        // 查询失败时可以收起再重试。恢复时仅部分失效的提示不应挡住其余可选项。
        let color = if current.choices.is_empty() { ERROR } else { AMBER };
        ui.add(Label::new(RichText::new(&current.error).color(color)).truncate())
            .on_hover_text(&current.error);
        if current.choices.is_empty() {
            return;
        }
    }
    // 小窗口中为名称框和校验提示留足高度，展开可选文件时确认按钮仍需可见。
    let used = ui.cursor().top() - top;
    let height = (ui.ctx().content_rect().height() - used - 168.).clamp(36., 240.);
    ScrollArea::vertical().min_scrolled_height(36.).max_height(height).show_rows(
        ui,
        30.,
        current.choices.len(),
        |ui, rows| {
            // 虚拟滚动按固定行高定位，勾选控件与列表使用相同高度以免长清单滚动跳行。
            ui.spacing_mut().interact_size.y = 30.;
            ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
            for i in rows {
                let file = &current.choices[i];
                let mut checked = file.available && current.chosen.contains(&file.id);
                let row = ui.add_enabled(file.available, crate::design::pixel_check(&mut checked, &file.name));
                if row.changed() {
                    *changed = true;
                    if checked {
                        current.chosen.insert(file.id);
                    } else {
                        current.chosen.remove(&file.id);
                    }
                }
                // 长路径只占一行，禁用项同样允许悬停查看完整路径及校验失败原因。
                if file.available {
                    row.on_hover_text(&file.name);
                } else {
                    row.on_disabled_hover_text(format!("{}\n{}", file.name, file.reason));
                }
            }
        },
    );
}
