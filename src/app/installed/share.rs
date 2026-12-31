//! 只分享调用方选定的模组。打开时提取公开字段，后续切换格式、复制和另存都不再访问实例。
use super::*;
use crate::locale::english;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Format {
    Markdown,
    Txt,
    Csv,
}

impl Format {
    // 文件选择器、默认文件名和最终扩展名检查共用同一份映射。
    fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Txt => "txt",
            Self::Csv => "csv",
        }
    }

    // 预览按逻辑行缓存。只有复制和另存时才拼接全文，CSV 使用标准的 CRLF 行尾。
    fn text(self, lines: &[String]) -> String {
        lines.join(if self == Self::Csv { "\r\n" } else { "\n" })
    }
}

pub(super) struct Panel {
    // 仅保留名称、版本、公开作者、状态和项目链接，不持有文件快照、个人标签或实例信息。
    rows: Vec<[String; 5]>,
    format: Format,
    lines: Vec<String>,
    writing: Option<Task<()>>,
    error: String,
    copied: Option<Instant>,
}

// 复用已有词条，其余面板专用文案跟随启动器语言。
fn label(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}

impl Panel {
    pub(super) fn new(items: Vec<Item>) -> Self {
        // 保留调用方的筛选顺序及同名的不同版本，绝不按名称合并或补入其他模组。
        let rows = items.iter().map(public_row).collect();
        Self {
            rows,
            format: Format::Markdown,
            lines: Vec::new(),
            writing: None,
            error: String::new(),
            copied: None,
        }
    }

    // 只在打开面板或选择另一种格式时生成内容。预览显示的就是实际要复制的源文本。
    fn rebuild(&mut self) {
        let header = [
            tr("名称"),
            tr("版本"),
            tr("作者"),
            label("状态", "Status"),
            label("项目链接", "Project link"),
        ];
        self.lines.clear();
        match self.format {
            Format::Markdown => {
                self.lines.push(format!("| {} |", header.join(" | ")));
                self.lines.push("| --- | --- | --- | --- | --- |".into());
            }
            Format::Csv => self.lines.push(header.join(",")),
            Format::Txt => {}
        }
        for row in &self.rows {
            let [name, version, author, state, link] = row;
            let line = match self.format {
                Format::Markdown => {
                    // 表格只允许最后一列生成链接。缺少来源时留空，避免生成空链接。
                    let url = if link.is_empty() {
                        String::new()
                    } else {
                        format!("<{link}>")
                    };
                    format!(
                        "| {} | {} | {} | {state} | {url} |",
                        markdown(name),
                        markdown(version),
                        markdown(author)
                    )
                }
                Format::Txt => {
                    // 一行一个模组，缺少版本、作者或链接时同时省略相应的分隔符。
                    let mut text = format!("[{state}] {name}");
                    if !version.is_empty() {
                        text.push_str(&format!("  {version}"));
                    }
                    if !author.is_empty() {
                        text.push_str(&format!("  ·  {author}"));
                    }
                    if !link.is_empty() {
                        text.push_str(&format!("  ·  {link}"));
                    }
                    text
                }
                // 对每个字段独立防护，不能只处理名称或只给整行加引号。
                Format::Csv => row.each_ref().map(|value| csv_cell(value)).join(","),
            };
            self.lines.push(line);
        }
    }

    pub(super) fn show(&mut self, ctx: &Context) -> bool {
        // 首帧才有窗口上下文。仅恢复本次会话的格式选择，清单内容和导出位置不进入偏好存储。
        if self.lines.is_empty() && !self.rows.is_empty() {
            let key = Id::new("installed-share-format");
            self.format = ctx
                .data(|data| data.get_temp::<Format>(key))
                .unwrap_or(self.format);
            self.rebuild();
        }
        // 原子写入完成前保留面板，失败时保留当前格式和全文，便于直接改选目标。
        if let Some(Err(error)) = Task::take(&mut self.writing) {
            eprintln!("模组清单另存失败：{error:#}");
            self.error = format!("{} {error:#}", label("另存失败", "Save failed"));
        }
        let mut close = false;
        let modal = dialogs::modal("installed-share").show(ctx, |ui| {
            // 给模态框内边距和屏幕边缘留出空间，标题与工具按钮分区，长标题不会挤走关闭入口。
            let screen = ctx.content_rect().size();
            ui.set_width((screen.x - 64.).clamp(1., 760.));
            let (_, top) = ui.allocate_space(vec2(ui.available_width(), 34.));
            let step = (top.width() / 4.).min(40.);
            let action = |i: f32| rect(top.right() - step * i, top.top(), step.min(34.), 34.);
            let title = format!(
                "{}  ·  {}",
                label("分享模组清单", "Share mod list"),
                self.rows.len()
            );
            let area = rect(top.left(), top.top(), top.width() - 3. * step - 6., 34.);
            if middle_line(ui, area, &title, 20., true, TEXT) {
                ui.interact(area, ui.id().with("title"), Sense::hover())
                    .on_hover_text(&title);
            }

            // 空清单不输出只有表头的文件。复制后短暂切换图标，避免占用额外的提示行。
            let busy = self.writing.is_some();
            if !self.rows.is_empty() {
                let duration = Duration::from_millis(1400);
                let remaining = self.copied.and_then(|t| duration.checked_sub(t.elapsed()));
                let (key, tip) = if let Some(left) = remaining {
                    ctx.request_repaint_after(left);
                    ("check", label("已复制", "Copied"))
                } else {
                    ("copy", label("复制清单", "Copy list"))
                };
                if btn(ui, action(3.), key, "", tip, Tone::Tab).clicked() {
                    ctx.copy_text(self.format.text(&self.lines));
                    self.copied = Some(Instant::now());
                    ctx.request_repaint();
                }
                // 保存期间原位显示进度，阻止连续打开多个系统对话框。
                if busy {
                    ui.place(action(2.), Spinner::new())
                        .on_hover_text(label("正在写入", "Writing"));
                } else if btn(ui, action(2.), "download", "", tr("另存为"), Tone::Tab).clicked()
                {
                    self.save_as(ctx);
                }
            }
            let mut exit = ui.new_child(UiBuilder::new().max_rect(action(1.)));
            if self.writing.is_some() {
                exit.disable();
            }
            close = btn(&exit, action(1.), "close", "", tr("关闭"), Tone::Tab).clicked();

            // 留出固定高度的单行错误区，长系统错误可悬停查看，绝不拼入分享正文。
            if !self.rows.is_empty() {
                self.formats(ui);
            }
            let error_height = if self.error.is_empty() {
                0.
            } else {
                let (_, area) = ui.allocate_space(vec2(ui.available_width(), 22.));
                line(ui, area, &self.error, 14., false, ERROR, Align::Min);
                ui.interact(area, ui.id().with("error"), Sense::hover())
                    .on_hover_text(&self.error);
                22. + ui.spacing().item_spacing.y
            };
            let height = (screen.y - 180. - error_height).clamp(24., 440.);
            // 仅让格式切换后的预览文本显现，不带动复制、另存和关闭操作。
            liquid::page(ui, "mod-share-preview", self.format);
            self.preview(ui, height);
        });
        // 与外层约定一致，关闭按钮、遮罩和 Esc 均返回 false，取消另存仍然打开。
        let dismiss = modal.should_close();
        self.writing.is_some() || !(close || dismiss)
    }

    fn formats(&mut self, ui: &mut Ui) {
        // 复用导出面板的分段选择器，窄窗口把 Markdown 缩成 MD 并提供完整悬浮说明。
        let (_, track) = ui.allocate_space(vec2(ui.available_width(), 40.));
        ui.painter().rect_filled(track, CORNER_RADIUS, BG);
        let width = (track.width() - 6.) / 3.;
        let slot = |i: usize| {
            rect(
                track.left() + 3. + i as f32 * width,
                track.top() + 3.,
                width,
                34.,
            )
        };
        let choices = [
            (Format::Markdown, "Markdown"),
            (Format::Txt, "TXT"),
            (Format::Csv, "CSV"),
        ];
        // 滑动底色始终先绘制，再覆盖三个标签，避免过渡时遮住相邻的文字。
        if let Some(i) = choices
            .iter()
            .position(|(format, _)| *format == self.format)
        {
            liquid::selection(ui, ui.id().with("share-format"), slot(i), ACCENT_FILL);
        }
        for (i, (format, name)) in choices.into_iter().enumerate() {
            let selected = self.format == format;
            let short = format == Format::Markdown && width < 94.;
            let (text, tip) = if short { ("MD", name) } else { (name, "") };
            let tone = if selected { Tone::Selected } else { Tone::Tab };
            if btn(ui, slot(i), "", text, tip, tone).clicked() && !selected {
                // 选择即生效，下一次打开面板直接沿用，不新增保存按钮或磁盘配置。
                ui.data_mut(|data| data.insert_temp(Id::new("installed-share-format"), format));
                self.format = format;
                self.copied = None;
                self.error.clear();
                self.rebuild();
                ui.ctx().request_repaint();
            }
        }
    }

    fn preview(&self, ui: &mut Ui, height: f32) {
        // 深色正文区仅排版可见行，长作者列表和链接横向滚动，避免撑宽小窗口。
        Frame::new()
            .fill(BG)
            .corner_radius(CORNER_RADIUS)
            .inner_margin(10)
            .show(ui, |ui| {
                ui.set_height(height);
                ui.set_width(ui.available_width());
                if self.rows.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.colored_label(MUTED, label("没有可分享的模组", "No mods to share"));
                    });
                    return;
                }
                ui.spacing_mut().item_spacing.y = 0.;
                let row_height = ui.text_style_height(&TextStyle::Monospace).max(22.);
                // 每一行都从左边缘开始，交互高度与虚拟滚动步长相同，长文本只向右延伸。
                ui.spacing_mut().interact_size.y = row_height;
                ScrollArea::both()
                    .id_salt(("share-preview", self.format))
                    .auto_shrink([false, false])
                    .min_scrolled_height(1.)
                    .max_height(height)
                    .show_rows(ui, row_height, self.lines.len(), |ui, range| {
                        for i in range {
                            // 用颜色区分表头和分隔线，不向清单插入行号或其他显示用字符。
                            let color = match (self.format, i) {
                                (Format::Csv | Format::Markdown, 0) => MINT,
                                (Format::Markdown, 1) => MUTED,
                                _ => TEXT,
                            };
                            let text = RichText::new(&self.lines[i]).monospace().color(color);
                            ui.horizontal(|ui| {
                                ui.set_height(row_height);
                                ui.add(Label::new(text).extend().selectable(true));
                            });
                        }
                    });
            });
    }

    fn save_as(&mut self, ctx: &Context) {
        // 默认名独立于实例名和系统账号。用户取消选择时不创建文件，也不改变预览。
        let ext = self.format.extension();
        let Some(mut path) = rfd::FileDialog::new()
            .set_title(tr("另存为"))
            .add_filter(ext.to_ascii_uppercase(), &[ext])
            .set_file_name(format!("mods.{ext}"))
            .save_file()
        else {
            return;
        };
        // 部分系统不自动添加扩展名。补全后若遇到已有文件，不能绕过系统的覆盖确认。
        if path.extension().is_none() {
            path.set_extension(ext);
            if path.try_exists().unwrap_or(true) {
                self.error = label(
                    "请在另存窗口中选择完整文件名。",
                    "Select the full filename in the save dialog.",
                )
                .into();
                return;
            }
        }
        if !path
            .extension()
            .is_some_and(|v| v.eq_ignore_ascii_case(ext))
        {
            self.error = if english() {
                format!("Please use the .{ext} extension.")
            } else {
                format!("请使用 .{ext} 文件扩展名。")
            };
            return;
        }
        // CSV 文件附 UTF-8 签名供 Windows 表格软件识别中文，剪贴板和其他格式均不加签名。
        let mut text = self.format.text(&self.lines);
        if self.format == Format::Csv {
            text.insert(0, '\u{feff}');
        }
        self.error.clear();
        self.writing = Some(Task::start(ctx, "另存模组清单", move |job| {
            job.commit()?;
            crate::io::write_atomic(&path, text.as_bytes())
        }));
    }
}

/// 扫描器在 JAR 没有描述时会用本地文件名去掉扩展名代替名称。仅比较该回退值，绝不导出文件名。
fn public_row(item: &Item) -> [String; 5] {
    let fallback = item.version.is_empty()
        && item.author.is_empty()
        && item
            .file
            .strip_prefix(item.name.as_str())
            .is_some_and(|suffix| {
                suffix.eq_ignore_ascii_case(".jar") || suffix.eq_ignore_ascii_case(".jar.disabled")
            });
    let name = public_text(&item.name);
    let name = if fallback || name.is_empty() {
        label("未命名模组", "Unnamed mod").into()
    } else {
        name
    };
    // 仅接收扫描时与文件摘要匹配的平台来源，按对应规则再次检查编号，不采用 JAR 提供的网址。
    let id = &item.project;
    let link = match item.source {
        Some(Source::Modrinth)
            if id.len() == 8 && id.bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            format!("https://modrinth.com/mod/{id}")
        }
        Some(Source::CurseForge)
            if id
                .parse::<i32>()
                .is_ok_and(|n| n > 0 && n.to_string() == id.as_str()) =>
        {
            format!("https://www.curseforge.com/projects/{id}")
        }
        _ => String::new(),
    };
    [
        name,
        public_text(&item.version),
        public_text(&item.author),
        tr(if item.enabled {
            "已启用"
        } else {
            "已禁用"
        })
        .to_owned(),
        link,
    ]
}

/// 元数据同样来自外部文件。移除不可见控制符，将换行和制表符折为普通空格，保证每项只占一行。
fn public_text(raw: &str) -> String {
    let text: String = raw
        .chars()
        .filter(|&c| {
            let invisible = matches!(c,
                '\u{00ad}' | '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}'
            );
            !invisible && (!c.is_control() || c.is_whitespace())
        })
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // 拒绝带有路径、网址或邮件地址的字段，避免把作者联系方式和构建机器目录带进清单。
    static PRIVATE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\\|:/|//|\./|~/|(?:^|[^\w])/[\w.]|/\S+/|/[^/ ]+\.jar\b|file:|\S+@\S+",
        )
        .expect("固定的模组元数据隐私筛选表达式")
    });
    if PRIVATE.is_match(&text) {
        String::new()
    } else {
        text
    }
}

/// 转义表格分隔符和行内标记，避免外部名称插入额外列、图片、HTML 或链接。
fn markdown(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\|`*_[]<>!~&".contains(c) {
            result.push('\\');
        }
        result.push(c);
    }
    result
}

/// CSV 的双引号只负责单元格边界。危险前缀须另加单引号，防止表格软件把内容作为公式执行。
fn csv_cell(text: &str) -> String {
    let literal = text.starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠']);
    let prefix = if literal { "'" } else { "" };
    format!("\"{prefix}{}\"", text.replace('"', "\"\""))
}
