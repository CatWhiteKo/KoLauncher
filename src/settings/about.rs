//! 全局设置里的发布来源、离线验签和本地诊断。
use crate::locale::tr;
pub(crate) mod online;
mod verify;
use super::widgets;
use crate::{crash, design::*, job::Task};
use anyhow::{Context as _, Result, ensure};
use egui::*;
use pulldown_cmark::{Event, Parser, Tag};

#[derive(Default)]
pub(super) struct About {
    checking: Option<Task<Option<String>>>,
    verified: Option<String>,
    document: Option<(&'static str, &'static str)>,
}

// 整行响应点击。两边图标占固定宽度，文件名过长时在中间省略，悬停可读全文。
pub(super) fn entry(
    ui: &mut Ui,
    icon: &str,
    title: &str,
    detail: &str,
    action: &str,
    enabled: bool,
) -> bool {
    let row = widgets::slot(ui, 65.);
    let response = ui.interact(
        row,
        ui.id().with(title),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, title));
    let color = if enabled { MINT } else { MUTED };
    // 整行与右侧操作图标共享同一命中区，焦点移入和移出时沿用通用列表过渡。
    row_highlight(
        ui,
        response.id,
        row.shrink(1.),
        enabled && (response.hovered() || response.has_focus()),
        HOVER,
    );
    let left = row.left() + 46.;
    let width = (row.width() - 96.).max(1.);
    glyph(
        ui,
        icon,
        centered(row.left_center() + vec2(21., 0.), 20.),
        color,
    );
    line(
        ui,
        rect(left, row.top() + 9., width, 24.),
        title,
        16.,
        true,
        if enabled { TEXT } else { MUTED },
        Align::Min,
    );
    let shortened = widgets::path_line(
        ui,
        rect(left, row.top() + 33., width, 21.),
        detail,
        13.,
        MUTED,
    );
    if enabled {
        glyph(
            ui,
            action,
            centered(row.right_center() - vec2(22., 0.), 18.),
            color,
        );
        // 状态已完整显示时无需再次弹出相同文字，窄窗口仍能查看被省略的部分。
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        return if shortened {
            response.on_hover_text(detail).clicked()
        } else {
            response.clicked()
        };
    }
    false
}

// 仅解析内置说明的文本和行内标记。链接显示来源名称，点击外部链接才访问对应的 HTTPS 网页。
fn paragraph(ui: &mut Ui, text: &str) {
    let mut content = egui::text::LayoutJob::default();
    let mut links = Vec::new();
    for event in Parser::new(text) {
        let (part, color) = match event {
            Event::Text(value) => (value, TEXT),
            Event::Code(value) => (value, MINT),
            Event::Start(Tag::Link { dest_url, .. }) if dest_url.starts_with("https://") => {
                links.push(dest_url);
                continue;
            }
            _ => continue,
        };
        content.append(&part, 0., TextFormat::simple(face(15., false), color));
    }
    ui.add(Label::new(content).selectable(true).wrap());
    // 多个链接按原始顺序排列，窄窗口自动换行，不让长网址撑开正文。
    if !links.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for link in links {
                if let Ok(url) = url::Url::parse(&link)
                    && let Some(host) = url.host_str()
                {
                    ui.hyperlink_to(host, link.as_ref());
                }
            }
        });
    }
}

// 文档编进程序。离线显示章节和表格，允许用户直接选中需要的内容。
fn document_view(ui: &mut Ui, title: &str, text: &str) -> bool {
    let bar = widgets::slot(ui, 44.);
    let back = btn(
        ui,
        centered(bar.left_center() + vec2(18., 0.), 34.),
        "back",
        "",
        tr("返回关于"),
        Tone::Tab,
    );
    line(
        ui,
        rect(bar.left() + 46., bar.top(), bar.width() - 50., 44.),
        title,
        18.,
        true,
        TEXT,
        Align::Min,
    );
    ScrollArea::vertical().id_salt(title).show(ui, |ui| {
        ui.set_max_width((ui.available_width() - 10.).max(1.));
        for (index, raw) in text.lines().enumerate() {
            if raw.is_empty() || raw.starts_with("# ") || raw.starts_with("| ---") {
                continue;
            }
            if let Some(heading) = raw.strip_prefix("## ") {
                ui.add_space(10.);
                ui.label(RichText::new(heading).color(MINT).font(face(17., true)));
            } else if raw.starts_with('|')
                && let Some((label, detail)) = raw.trim_matches('|').split_once('|')
            {
                // 各行共用左栏宽度。文本自适应高度，长路径和许可名称允许换行。
                let width = (ui.available_width() * 0.31).min(220.);
                ui.push_id(index, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.allocate_ui_with_layout(
                            vec2(width, 0.),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(width);
                                paragraph(ui, label.trim());
                            },
                        );
                        ui.vertical(|ui| paragraph(ui, detail.trim()));
                    });
                    ui.separator();
                });
            } else {
                paragraph(ui, raw);
            }
            ui.add_space(4.);
        }
    });
    back.clicked()
        || (accepts_shortcuts(ui) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)))
}

impl About {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        app: &mut crate::app::Launcher,
        writes: bool,
    ) -> Result<()> {
        let mut pane = widgets::pane(ui, area, "about");
        // 概览和两份文档各有独立身份，只用标题识别页面，避免每帧遍历许可全文。
        let document = self.document.map(|(title, _)| title);
        liquid::page(&mut pane, "about-document", document);
        if let Some((title, text)) = self.document {
            if document_view(&mut pane, title, text) {
                self.document = None;
            }
            return Ok(());
        }
        // 文件选择器与流式校验都在后台运行。每次成功只对应本次选中的文件。
        if let Some(result) = Task::take(&mut self.checking) {
            self.verified = result?;
        }
        ScrollArea::vertical()
            .id_salt("about-actions")
            .auto_shrink([false, false])
            .show(&mut pane, |ui| -> Result<()> {
                ui.add_space(8.);
                // 应用级更新状态在页面关闭后继续保留，避免误触返回导致下载中断。
                let busy = writes || !app.can_update_launcher();
                app.updater.show(ui, &mut app.lib, busy)?;
                ui.separator();
                if entry(
                    ui,
                    "update",
                    tr("查看发布版本"),
                    "GitHub Releases",
                    "open",
                    true,
                ) {
                    open::that_detached("https://github.com/CatWhiteKo/KoLauncher/releases")
                        .context("无法打开 GitHub 发布页。")?;
                }
                let configured = !verify::PUBLIC_KEY.is_empty();
                let (title, detail) = if !configured {
                    (tr("验证更新包"), tr("此构建未配置发布公钥，无法验证签名。"))
                } else if self.checking.is_some() {
                    (tr("等待选择或验证文件…"), tr("验证 Ed25519 签名与 SHA-256"))
                } else if let Some(name) = &self.verified {
                    (tr("签名与 SHA-256 校验通过"), name.as_str())
                } else {
                    (
                        tr("验证更新包"),
                        tr("将 SHA256SUMS 和 SHA256SUMS.sig 放在发布包旁，再选择发布包。"),
                    )
                };
                if entry(
                    ui,
                    "shield",
                    title,
                    detail,
                    "folder",
                    configured && self.checking.is_none(),
                ) {
                    self.verified = None;
                    self.checking = Some(Task::start(ui.ctx(), tr("验证更新包"), |job| {
                        let file = rfd::FileDialog::new()
                            .set_title(tr("选择 KoLauncher 发布包"))
                            .add_filter("KoLauncher", &["zip", "gz", "exe", "deb", "zst", "dmg"])
                            .pick_file();
                        file.map(|path| verify::check(&path, job)).transpose()
                    }));
                }
                ui.separator();
                if entry(
                    ui,
                    "log",
                    tr("启动器崩溃报告"),
                    tr("仅保存在本机 · data/launcher-crashes"),
                    "folder",
                    true,
                ) {
                    let folder = crash::directory()?;
                    ensure!(
                        folder.is_dir() && std::fs::read_dir(&folder)?.next().is_some(),
                        tr("暂无启动器崩溃报告。")
                    );
                    open::that_detached(folder).context("无法打开启动器崩溃报告目录。")?;
                }
                if entry(
                    ui,
                    "notes",
                    tr("隐私说明"),
                    tr("本机数据、联网服务和信息分享"),
                    "forward",
                    true,
                ) {
                    self.document = Some((tr("隐私说明"), include_str!("../../PRIVACY.md")));
                }
                if entry(
                    ui,
                    "package",
                    tr("第三方许可"),
                    tr("开源依赖与资源来源"),
                    "forward",
                    true,
                ) {
                    self.document = Some((tr("第三方许可"), include_str!("../../THIRD_PARTY.md")));
                }
                Ok(())
            })
            .inner
    }
}
