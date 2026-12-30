//! 整合包导出表单。打开时只在后台扫描本机文件，用户确认保存后才查询平台。
use crate::locale::tr;
mod rules;
mod tree;
use super::*;
use packs::ExportFormat;
use tree::Tree;

/// 导出专有的固定文案按当前语言显示，实例名、路径和用户填写的元数据始终保留原文。
fn language(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

/// 提示占用固定行高，长文本悬停可读全，不把窄窗口的文件列表和底栏挤出弹窗。
fn notice(ui: &mut Ui, text: &str, color: Color32) {
    let (_, area) = ui.allocate_space(vec2(ui.available_width(), 18.));
    line(ui, area, text, 13., false, color, Align::Min);
    ui.interact(area, ui.id().with(("export-notice", text)), Sense::hover()).on_hover_text(text);
}

pub(super) struct Draft {
    pub item: Instance,
    pub format: ExportFormat,
    pub version: String,
    pub author: String,
    scan: Option<Task<Tree>>,
    tree: Option<Tree>,
}

impl Draft {
    pub fn new(item: &Instance, ctx: &Context, root: &Path) -> Self {
        Self {
            item: item.clone(),
            // 默认沿用完全本地的导出格式，不能用游戏版本或加载器版本填充整合包版本。
            format: ExportFormat::Mmc,
            version: String::new(),
            author: String::new(),
            scan: Some(Self::scan(item, ctx, root)),
            tree: None,
        }
    }

    /// 大型整合包的目录枚举、配置隐私检查与树形索引都在后台完成。关闭窗口会取消扫描。
    fn scan(item: &Instance, ctx: &Context, root: &Path) -> Task<Tree> {
        let item = item.clone();
        let root = root.to_owned();
        Task::start(ctx, tr("读取可导出文件"), move |job| {
            let files = packs::export_files(&root, &item, job)?;
            Tree::new(files, job)
        })
    }

    /// 交付给导出任务的是明确勾选的文件列表，之后新增的同目录文件不会自动进入整合包。
    pub fn take_selected(&mut self) -> Result<Vec<packs::ExportFile>> {
        Ok(self
            .tree
            .take()
            .context("请等文件扫描完成后再导出。")?
            .selected(self.format))
    }

    fn files(&mut self, ui: &mut Ui, root: &Path, height: f32) {
        if let Some(result) = Task::take(&mut self.scan) {
            self.tree = match result {
                Ok(tree) => Some(tree),
                Err(error) => {
                    eprintln!("读取可导出文件失败，{error:#}");
                    None
                }
            };
        }
        if let Some(tree) = &mut self.tree {
            tree.show(ui, height, self.format);
        } else {
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), height),
                Layout::top_down_justified(Align::Center),
                |ui| {
                    ui.centered_and_justified(|ui| {
                        if self.scan.is_some() {
                            ui.add(Spinner::new().color(MINT).size(26.))
                                .on_hover_text(tr("正在读取可导出文件"));
                        } else if button(ui, "refresh", tr("读取失败，重新扫描"), false).clicked()
                        {
                            self.scan = Some(Self::scan(&self.item, ui.ctx(), root));
                        }
                    });
                },
            );
        }
    }

    /// 与导入器按相同的 UTF-16 长度核对版本号。保留超长原文，避免静默截断版本信息。
    fn validate(&self) -> Result<()> {
        ensure!(
            self.format.supports(&self.item),
            "{}", language("当前加载器组合仅支持 MultiMC / Prism。", "This loader requires MultiMC / Prism.")
        );
        let limit = match self.format {
            ExportFormat::Mmc => return Ok(()),
            ExportFormat::CurseForge => 128,
            ExportFormat::Modrinth => 256,
        };
        let version = self.version.trim();
        ensure!(!version.is_empty(), "{}", language("请填写整合包版本号。", "Enter a pack version."));
        ensure!(
            !version.contains(char::is_control) && !version.contains('\u{fffd}'),
            "{}", language("请移除版本号中的无效字符。", "Remove invalid characters from the version.")
        );
        ensure!(
            version.encode_utf16().count() <= limit,
            "{}", language("版本号过长，请缩短后重试。", "The version is too long.")
        );
        if self.format == ExportFormat::CurseForge {
            ensure!(
                !self.author.trim().contains(char::is_control) && !self.author.contains('\u{fffd}')
                    && self.author.trim().encode_utf16().count() <= 256,
                "{}", language("请检查作者名称，最长 256 个字符。", "Check the author name (up to 256 characters).")
            );
        }
        Ok(())
    }

    /// 同一行展示三种可选格式。平台清单不能表示的加载器组合，仍可通过原生实例格式完整导出。
    fn formats(&mut self, ui: &mut Ui) {
        let options = [
            (ExportFormat::Mmc, "folder", "MultiMC / Prism"),
            (ExportFormat::CurseForge, "package", "CurseForge"),
            (ExportFormat::Modrinth, "mountain", "Modrinth"),
        ];
        let (_, track) = ui.allocate_space(vec2(ui.available_width(), 40.));
        ui.painter().rect_filled(track, CORNER_RADIUS, BG);
        let slot = |i: usize| {
            let width = (track.width() - 6.) / 3.;
            rect(
                track.left() + 3. + i as f32 * width,
                track.top() + 3.,
                width,
                34.,
            )
        };
        if let Some(i) = options
            .iter()
            .position(|(format, ..)| *format == self.format)
        {
            liquid::selection(ui, ui.id().with("export-format"), slot(i), ACCENT_FILL);
        }
        for (index, (format, symbol, label)) in options.into_iter().enumerate() {
            let area = slot(index);
            let mut tab = ui.new_child(UiBuilder::new().id_salt(index).max_rect(area));
            if !format.supports(&self.item) {
                tab.disable();
            }
            let tone = if self.format == format {
                Tone::Selected
            } else {
                Tone::Tab
            };
            // 极窄窗口缩为平台图标。悬停说明该格式实际支持的能力，不把 MMC 当作平台清单。
            let tip = match format {
                ExportFormat::Mmc => language(
                    "MultiMC / Prism · 本地副本，不支持选装或分侧",
                    "MultiMC / Prism · Local copy without optional files or side settings",
                ),
                ExportFormat::CurseForge => language(
                    "CurseForge · 仅支持平台引用选装，不支持分侧",
                    "CurseForge · Optional references only, no side settings",
                ),
                ExportFormat::Modrinth => language(
                    "Modrinth · 客户端与服务端分别设置必装、选装或不装",
                    "Modrinth · Set Required, Optional or Off separately for client and server",
                ),
            };
            let title = if area.width() < 127. { "" } else { label };
            if btn(&tab, area, symbol, title, tip, tone)
                .on_disabled_hover_text(language(
                    "此格式无法保留当前实例的加载器组合。", "This format cannot preserve the current loader setup.",
                ))
                .clicked()
                && self.format != format
            {
                self.format = format;
                // 表单高度随格式改变，同一帧重新居中，避免按钮和提示文字在切换时跳动。
                ui.ctx().request_discard("调整整合包导出表单");
            }
        }
    }

    /// 版本号和作者各有独立输入框。切换格式时保留草稿，后台只接收所选格式需要的字段。
    fn fields(&mut self, ui: &mut Ui) {
        if self.format == ExportFormat::Mmc {
            if !ExportFormat::CurseForge.supports(&self.item) {
                notice(ui, language("当前加载器组合只能用 MultiMC / Prism 格式导出。",
                    "This loader setup can only be exported to MultiMC / Prism."), AMBER);
            }
            return;
        }
        let (_, row) = ui.allocate_space(vec2(ui.available_width(), 36.));
        let edit =
            |ui: &mut Ui, area: Rect, id: &str, title: &str, text: &mut String, hint: &str| {
                let id = ui.id().with(id);
                liquid::field(ui, id, area, ui.memory(|memory| memory.has_focus(id)));
                // 标签常驻，填好版本和作者后仍可区分字段。长输入在剩余区域横向滚动。
                let mut inside = area.shrink2(vec2(11., 2.));
                inside.min.x += line(ui, inside, title, 14., false, MUTED, Align::Min) + 12.;
                ui.place(
                    inside,
                    TextEdit::singleline(text)
                        .id(id)
                        .font(face(15., false))
                        .hint_text(hint)
                        // 上限远高于清单允许值，粘贴过大输入时仍会进入超长校验，不截成有效版本。
                        .char_limit(1024)
                        .frame(false)
                        .margin(Margin::ZERO)
                        .vertical_align(Align::Center)
                        .desired_width(inside.width()),
                );
            };
        let mut version = row;
        if self.format == ExportFormat::CurseForge {
            version.max.x = row.center().x - 5.;
        }
        edit(
            ui,
            version,
            "pack-version",
            if version.width() < 195. { language("版本", "Version") } else { tr("整合包版本号") },
            &mut self.version,
            tr("必填"),
        );
        if self.format == ExportFormat::CurseForge {
            let author = version.translate(vec2(version.width() + 10., 0.));
            edit(ui, author, "pack-author", tr("作者"), &mut self.author, tr("选填"));
        }
    }
}

impl Launcher {
    pub(super) fn can_export(&self, item: &Instance) -> bool {
        self.transfer.is_none()
            && !self.instance_busy(item)
            && self.lib.instance(&item.id) == Some(item)
    }

    pub(super) fn export_dialog(&mut self, ctx: &Context) {
        let Some(mut draft) = self.export.take() else {
            return;
        };
        let mut confirm = false;
        let mut cancel = false;
        let dialog = dialogs::modal("export-pack").show(ctx, |ui| {
            // 先为模态边框、标题和确认区留位，矮窗收紧行距；列表始终单独滚动。
            let viewport = ctx.content_rect();
            ui.set_width((viewport.width() - 58.).clamp(280., 704.));
            let compact = viewport.height() < 480.;
            if compact {
                ui.spacing_mut().item_spacing.y = 4.;
            }
            let top = ui.cursor().top();
            dialogs::heading(
                ui,
                "upload",
                &format!("{}   ·   {}", tr("导出整合包"), draft.item.label()),
                MINT,
            );
            draft.formats(ui);
            // 导出格式决定可编辑字段和分发提示，切换时在固定的格式栏下方同步过渡。
            liquid::page(ui, "export-format-fields", std::mem::discriminant(&draft.format));
            draft.fields(ui);
            let valid = draft.validate();
            let show_error = !draft.version.trim().is_empty() && valid.is_err();
            let lines = 1 + usize::from(show_error) + usize::from(draft.format != ExportFormat::Mmc);
            let gap = ui.spacing().item_spacing.y;
            let footer = 34. + gap + lines as f32 * (18. + gap);
            let margin = if compact { 48. } else { 70. };
            let height = (viewport.height() - margin - (ui.cursor().top() - top) - footer).clamp(82., 452.);
            draft.files(ui, &self.lib.root, height);
            if show_error && let Err(error) = &valid {
                notice(ui, &error.to_string(), ERROR);
            }
            // 在选择保存位置之前说明核验时机。不能把未核验的选装项描述成必定可下载的附件。
            match draft.format {
                ExportFormat::Modrinth => {
                    notice(ui, language(
                        "仅发送已选且未锁定的附件摘要。选装须匹配；未匹配的必装文件按侧附带。",
                        "Only selected, unlocked hashes are sent. Optional files must match. Other misses are bundled by side.",
                    ), MUTED);
                }
                ExportFormat::CurseForge => {
                    notice(ui, language(
                        "选装须匹配本地安装记录和摘要；未匹配的必装文件随包附带。此格式不区分运行侧。",
                        "Optional files need a matching record and hash. Other misses are bundled. No side settings.",
                    ), MUTED);
                }
                ExportFormat::Mmc => {}
            }
            notice(ui, tr("分享前请核对分发许可和所选文件中的个人信息。"), AMBER);
            let ready = self.can_export(&draft.item);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let narrow = ui.available_width() < 375.;
                ui.add_enabled_ui(ready && valid.is_ok() && draft.tree.is_some(), |ui| {
                    let response = button(ui, "folder", tr("选择保存位置"), true);
                    confirm = response.clicked();
                    if !ready {
                        response.on_disabled_hover_text(tr("请等待实例空闲。"));
                    } else if draft.tree.is_none() {
                        response.on_disabled_hover_text(tr("请先完成文件扫描。"));
                    } else if let Err(error) = valid {
                        response.on_disabled_hover_text(error.to_string());
                    }
                });
                if narrow {
                    cancel = icon(ui, "close", tr("取消")).clicked();
                } else {
                    cancel = button(ui, "", tr("取消"), false).clicked();
                    ui.label(RichText::new(format!(".{}", draft.format.extension())).color(MUTED));
                }
            });
        });
        if cancel || dialog.should_close() {
            return;
        }
        // 系统保存对话框取消后仍可修改格式和草稿；仅确认了具体目的路径才允许开始查询。
        if confirm {
            let extension = draft.format.extension();
            if let Some(mut path) = rfd::FileDialog::new()
                .set_title(tr("导出整合包"))
                .add_filter(tr("整合包"), &[extension])
                .set_file_name(format!(
                    "{}.{extension}",
                    packs::instance_stem(&draft.item.name)
                ))
                .save_file()
            {
                if path.extension().is_none() {
                    path.set_extension(extension);
                }
                if !path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
                {
                    self.warn(if crate::locale::english() {
                        format!("Use the .{extension} file extension.")
                    } else {
                        format!("请使用 .{extension} 文件扩展名。")
                    });
                } else if self.can_export(&draft.item) {
                    self.start_export(draft, path);
                    return;
                } else {
                    self.warn(language("实例状态已变化，请刷新后重试。", "The instance changed. Refresh and try again."));
                    return;
                }
            }
        }
        self.export = Some(draft);
    }
}
