//! 设置窗口、全局 CurseForge 偏好和回收确认。
//! 独立窗口的标题、作用域与操作区固定，正文滚动时也能识别当前正在修改的实例。

use super::{Dialog, Page, Settings, widgets};
use crate::{
    design::{
        self, ACCENT_FILL, AMBER, BG, DIVIDER, ERROR, MINT, MUTED, OUTLINE, PANEL, SURFACE, TEXT,
        Tone, btn, centered, face, glyph, line, liquid, rect,
    },
    io, java,
    job::Task,
    library::{Library, Removal},
};
use anyhow::{Context as _, Result, ensure};
use egui::*;
use std::{collections::HashMap, fs, path::PathBuf};

impl Settings {
    pub(super) fn window(
        &mut self,
        ctx: &Context,
        app: &mut crate::app::Launcher,
        dialog: &mut Dialog,
        index: usize,
        busy: bool,
    ) {
        let request = dialog.request.is_some();
        let mut bounds = ctx.content_rect().shrink(10.0);
        // 任务由主窗口统一执行，露出完整的进度条、阶段说明和取消按钮。
        if dialog.tools.is_some() && app.has_status_bar() {
            bounds.max.y -= 56.;
        }
        let desired = if request {
            // 缺少 Java 时不留整页空白。多项可选或切到构建列表时按内容扩展，其他窗口仍可操作。
            let count = self
                .choices
                .iter()
                .filter(|entry| entry.runtime.compatible(dialog.required))
                .count()
                .min(3);
            let height = if dialog.downloads {
                440.0
            } else {
                190.0
                    + count as f32 * (super::rows::LOCAL_HEIGHT + 2.0)
                    + if dialog.error.is_empty() { 0.0 } else { 34.0 }
            };
            vec2(552.0, height)
        } else if dialog.tools.is_some() {
            // 实例窗口额外容纳常驻侧栏。窄屏时仍保留所有文字，列表只在正文中滚动。
            vec2(958., 636.)
        } else {
            vec2(796.0, 574.0)
        };
        let size = desired.min((bounds.size() - Vec2::splat(2.0)).max(Vec2::splat(1.0)));
        let offset = Vec2::splat((index % 5) as f32 * 20.0);
        let title = if request {
            "Java 运行环境"
        } else if dialog.scope.is_empty() {
            "全局设置"
        } else {
            "实例设置"
        };
        // 背景采用单层实色。标题栏只填充上侧圆角，保留一圈完整描边。
        let radius = CornerRadius::same(12);
        let frame = Frame::window(&ctx.style())
            .fill(SURFACE)
            .inner_margin(0)
            .outer_margin(0)
            .stroke(Stroke::new(1.0_f32, OUTLINE))
            .corner_radius(radius);
        Window::new(title)
            .id(dialog.id())
            .default_pos(bounds.center() - size / 2.0 + offset)
            .fixed_size(size)
            .constrain_to(bounds)
            .title_bar(false)
            .collapsible(false)
            .movable(true)
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_min_size(size);
                let mut body = Rect::from_min_size(ui.min_rect().min, size);
                if !request {
                    let h = 62.0;
                    let top = rect(body.left(), body.top(), body.width(), h);
                    body.min.y = top.bottom();
                    if dialog.tools.is_some() {
                        super::instance::sidebar(ui, &mut body, dialog);
                    }
                    header(ui, top, title, &app.lib, dialog);
                    if dialog.tools.is_some() && !dialog.page.preference() {
                        body.min.y += 14.;
                        super::instance::header_action(ui, top, app, dialog, &mut self.command);
                    }
                }
                let pad = if body.width() < 450.0 { 12.0 } else { 18.0 };
                body = body.shrink2(vec2(pad, 0.0));
                body.max.y -= if request { 18.0 } else { 8.0 };
                if !dialog.error.is_empty() {
                    let strip = rect(body.left(), body.bottom() - 32.0, body.width(), 32.0);
                    error_strip(ui, strip, dialog);
                    body.max.y -= 34.0;
                }
                // 设置页只淡入当前窗口正文，其他实例的设置窗口不受影响。
                let show = liquid::arrival(
                    ctx,
                    ui.id().with("settings-content"),
                    Id::new((dialog.page, dialog.downloads)),
                );
                ui.multiply_opacity(0.75 + show * 0.25);
                let result = match dialog.page {
                    Page::Game => super::game_ui::show(ui, body, &mut app.lib, dialog),
                    Page::Java => {
                        if !request && dialog.metadata_error.is_empty() {
                            self.start_search(ctx, &app.lib, true);
                        }
                        self.java_page(ui, body, &mut app.lib, dialog, busy)
                    }
                    Page::Jvm => super::jvm::show(ui, body, &mut app.lib, dialog),
                    Page::Curse => curse_page(ui, body, &mut app.lib, dialog),
                    _ => super::instance::show(ui, body, app, dialog, &mut self.command),
                };
                if let Err(error) = result
                    && dialog.error != format!("{error:#}")
                {
                    // 损坏的配置可能每次读取都报同一错误。只在提示变化时再请求重绘和记录日志。
                    dialog.error = format!("{error:#}");
                    eprintln!("设置操作失败，{}", dialog.error);
                    ctx.request_repaint();
                }
                // 先让多选、预览和编辑器处理 Esc，再由最前方的设置窗口消费剩余按键。
                if self.confirm.is_none()
                    && design::accepts_shortcuts(ui)
                    && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
                {
                    dialog.closed = true;
                }
                if dialog.closed {
                    ctx.request_repaint();
                }
            });
    }

    /// 确认内容由只读快照产生。点击后仍须在 Library 重新核对引用与登记，不能接受过时确认。
    pub(super) fn confirm_removal(
        &mut self,
        ctx: &Context,
        lib: &mut Library,
        busy: bool,
    ) -> Result<()> {
        let Some(plan) = &self.confirm else {
            return Ok(());
        };
        let current = lib.removal(&plan.id, &plan.receipt);
        let eligible = !busy && !self.active() && current.as_ref() == Some(plan);
        let mut accept = false;
        let mut cancel = false;
        let width = (ctx.content_rect().width() - 84.0).clamp(220.0, 452.0);
        let height = (ctx.content_rect().height() - 215.0).clamp(80.0, 320.0);
        let result = Modal::new(Id::new("java-removal-confirm"))
            .frame(Frame::window(&ctx.style()).inner_margin(22).fill(PANEL))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = 14.0;
                let (area, _) = ui.allocate_exact_size(vec2(width, 32.0), Sense::hover());
                glyph(
                    ui,
                    "trash",
                    centered(area.left_center() + vec2(12.0, 0.0), 23.0),
                    ERROR,
                );
                let heading = format!("将 Java {} 移到回收站？", plan.id);
                line(
                    ui,
                    rect(area.left() + 34.0, area.top(), width - 34.0, 32.0),
                    &heading,
                    17.0,
                    true,
                    TEXT,
                    Align::Min,
                );
                ScrollArea::vertical()
                    .id_salt("affected")
                    .max_height(height)
                    .show(ui, |ui| {
                        ui.set_width(width - 8.0);
                        ui.add(
                            Label::new(
                                RichText::new(removal_summary(lib, plan))
                                    .font(face(14.0, false))
                                    .color(MUTED),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    });
                if !eligible {
                    ui.colored_label(AMBER, "使用状态或关联选择已变化，请取消后重新确认。");
                }
                // Esc、点击遮罩及取消均关闭。未获得明确移除点击时不启动任何移动操作。
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    accept = ui
                        .add_enabled_ui(eligible, |ui| {
                            design::button(ui, "trash", "移到回收站", true)
                        })
                        .inner
                        .clicked();
                    cancel = design::button(ui, "", "取消", false).clicked();
                });
            });
        if cancel || result.should_close() {
            self.confirm = None;
        } else if accept && eligible {
            let plan = self.confirm.take().expect("回收窗口持有确认快照");
            lib.begin_removal(&plan)?;
            let (id, receipt) = (plan.id.clone(), plan.receipt.clone());
            self.removing_plan = Some(plan);
            self.removal = Some(Task::start(ctx, "正在核验 Java 安装", move |job| {
                java::trash_installation(&id, &receipt, job)
            }));
        }
        Ok(())
    }
}

/// 左边固定标明作用范围，右边提供所有页面共用的目录入口；切换页签不会改变编辑对象。
fn header(ui: &Ui, area: Rect, title: &str, lib: &Library, dialog: &mut Dialog) {
    let global = dialog.scope.is_empty();
    let mid = area.center().y;
    let painter = ui.painter();
    painter.rect_filled(
        area,
        CornerRadius {
            nw: 11,
            ne: 11,
            sw: 0,
            se: 0,
        },
        PANEL,
    );
    painter.hline(area.x_range(), area.bottom(), Stroke::new(1.0_f32, DIVIDER));
    let close = centered(pos2(area.right() - 26., mid), 32.);
    if btn(ui, close, "close", "", "关闭设置  Esc", Tone::Caption).clicked() {
        dialog.closed = true;
    }
    let folder = close.translate(vec2(-36., 0.));
    if let Err(error) = directory_action(ui, folder, lib, dialog) {
        dialog.error = format!("{error:#}");
        ui.ctx().request_repaint();
    }

    // 一级导航沿用主窗口的弹性选中块。实例设置不显示只作用于全局的下载服务。
    let compact = area.width() < 660.;
    let entries = [
        (Page::Game, "screen", "游戏", 80.),
        (Page::Java, "java", "Java", 80.),
        (Page::Jvm, "memory", "内存与 JVM", 118.),
        (Page::Curse, "flame", "CurseForge", 122.),
    ];
    let tabs = if global {
        &entries[..]
    } else if dialog.page.preference() {
        &entries[..3]
    } else {
        &entries[..0]
    };
    let span = tabs
        .iter()
        .map(|entry| if compact { 38. } else { entry.3 })
        .sum::<f32>()
        + 6.;
    let track = rect(folder.left() - 14. - span, mid - 19., span, 38.);
    if !tabs.is_empty() {
        painter.rect_filled(track, 19, BG);
    }
    let mut x = track.left() + 3.;
    let slots = entries.map(|(_, _, _, normal)| {
        let width = if compact { 38. } else { normal };
        let tab = rect(x, mid - 16., width, 32.);
        x += width;
        tab
    });
    let current = dialog.page;
    if let Some(i) = tabs.iter().position(|entry| entry.0 == current) {
        liquid::selection(ui, ui.id().with("settings-tabs"), slots[i], ACCENT_FILL);
    }
    for (&(page, icon, label, _), slot) in tabs.iter().zip(slots) {
        let tone = if page == current {
            Tone::Selected
        } else {
            Tone::Tab
        };
        if btn(
            ui,
            slot,
            icon,
            if compact { "" } else { label },
            label,
            tone,
        )
        .clicked()
            && current != page
        {
            dialog.page = page;
            dialog.error.clear();
            ui.ctx().request_repaint();
        }
    }

    // 实例名优先显示，完整名称通过悬停可查；全局页保留应用版本以便排查。
    let identity = if global {
        format!("KoLauncher  {}", env!("CARGO_PKG_VERSION"))
    } else {
        lib.instance(&dialog.scope)
            .map(|v| v.label().replace(['\r', '\n'], " "))
            .unwrap_or_default()
    };
    let x = area.left() + 18.;
    glyph(
        ui,
        if global { "ko" } else { "world" },
        centered(pos2(x + 13., mid), 27.),
        TEXT,
    );
    let left = x + 38.;
    // 非偏好页的右侧可能有目录、下载或导入操作，长实例名必须在操作区之前截断。
    let width = track.left()
        - left
        - match dialog.page {
            Page::Resources | Page::Shaders => super::instance::MEDIA_TABS + 6.,
            Page::Mods => 185.,
            _ => 12.,
        };
    line(
        ui,
        rect(left, mid - 21., width, 22.),
        title,
        17.,
        true,
        TEXT,
        Align::Min,
    );
    let subtitle = rect(left, mid + 1., width, 20.);
    line(
        ui,
        subtitle,
        &identity,
        13.,
        false,
        if global { MUTED } else { MINT },
        Align::Min,
    );
    ui.interact(subtitle, ui.id().with("scope-caption"), Sense::hover())
        .on_hover_text(identity);
}

fn error_strip(ui: &Ui, area: Rect, dialog: &mut Dialog) {
    glyph(
        ui,
        "notice",
        centered(area.left_center() + vec2(10.0, 0.0), 18.0),
        ERROR,
    );
    let body = rect(
        area.left() + 26.0,
        area.top(),
        area.width() - 60.0,
        area.height(),
    );
    line(ui, body, &dialog.error, 13.0, false, ERROR, Align::Min);
    ui.interact(body, ui.id().with("warning"), Sense::hover())
        .on_hover_text(&dialog.error);
    let close = centered(area.right_center() - vec2(15.0, 0.0), 30.0);
    // 外部程序改写配置或磁盘只读时，反复关闭会一直失败。只在实际保存失败时提供恢复入口。
    if dialog.page == Page::Notes && super::notes::failed(dialog) {
        if btn(
            ui,
            close,
            "reset",
            "",
            "放弃未保存的备注，重新读取文件",
            Tone::Tab,
        )
        .clicked()
        {
            if let Some(tools) = &mut dialog.tools {
                tools.notes = None;
            }
            dialog.error.clear();
        }
    } else if dialog.page == Page::Game
        && dialog
            .game
            .as_ref()
            .is_some_and(|editor| editor.write_failed())
    {
        if btn(
            ui,
            close,
            "reset",
            "",
            "放弃未保存的游戏设置，恢复上次保存值",
            Tone::Tab,
        )
        .clicked()
        {
            dialog.game = None;
            dialog.error.clear();
        }
    } else if dialog.page == Page::Jvm
        && dialog
            .draft
            .as_ref()
            .is_some_and(|draft| draft.write_failed())
    {
        if btn(
            ui,
            close,
            "reset",
            "",
            "放弃未保存的内存和 JVM 更改，恢复上次保存值",
            Tone::Tab,
        )
        .clicked()
        {
            dialog.draft = None;
            dialog.error.clear();
        }
    } else if btn(ui, close, "close", "", "收起提示", Tone::Tab).clicked() {
        dialog.error.clear();
    }
}

/// 目录操作始终使用当前窗口绑定的作用域，悬浮可提前核对目标路径。
fn directory_action(ui: &Ui, area: Rect, lib: &Library, dialog: &Dialog) -> Result<()> {
    let (title, folder) = if dialog.scope.is_empty() {
        ("游戏数据", lib.root.clone())
    } else {
        let instance = lib.instance(&dialog.scope).context("原实例已不存在。")?;
        // .minecraft 也可能正是缺失的目录，此时打开含组件清单的父目录，避免凭空新建或跟随链接。
        let folder = if dialog.metadata_error.is_empty() {
            instance.game_dir()
        } else {
            instance.path.clone()
        };
        ("实例目录", folder)
    };
    let tip = format!("打开{title}\n{}", folder.display());
    if btn(ui, area, "folder", "", &tip, Tone::Tab).clicked() {
        let meta = fs::symlink_metadata(&folder).context("无法访问游戏目录。")?;
        ensure!(
            io::regular(&meta) && meta.is_dir(),
            "游戏目录无效或已被替换。"
        );
        open::that_detached(folder).context("无法打开游戏目录。")?;
    }
    Ok(())
}

/// 此页只出现在全局设置。开关立即写回，目录变更与临时补齐窗口内的目录互不影响。
fn curse_page(ui: &mut Ui, area: Rect, lib: &mut Library, dialog: &mut Dialog) -> Result<()> {
    let mut pane = widgets::pane(ui, area, "curse-settings");
    let mut options = lib.options();
    let original = options.clone();
    ScrollArea::vertical()
        .id_salt("curse-options")
        .auto_shrink([false, false])
        .show(&mut pane, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.add_space(14.0);
            ui.label(
                RichText::new("补齐缺失文件")
                    .font(face(18.0, true))
                    .color(TEXT),
            );
            ui.label(
                RichText::new("用于 CurseForge 整合包、单独安装的资源和 FTB 引用的文件。")
                    .font(face(13.0, false))
                    .color(MUTED),
            );
            ui.add_space(1.0);
            let first = widgets::slot(ui, 62.0);
            if widgets::setting_row(
                ui,
                first,
                "globe",
                "在 Modrinth 查找同一文件",
                "仅查询 SHA-1，下载后核对文件大小与摘要。",
                Some(options.match_modrinth),
                true,
            ) {
                options.match_modrinth = !options.match_modrinth;
            }
            let second = widgets::slot(ui, 62.0);
            if widgets::setting_row(
                ui,
                second,
                "automatic",
                "自动识别本地文件",
                "仅在等待补齐时检查下载目录。关闭后仍可拖入文件。",
                Some(options.watch_downloads),
                true,
            ) {
                options.watch_downloads = !options.watch_downloads;
            }
            ui.add_space(2.0);
            let row = widgets::slot(ui, 62.0);
            let explicit = !options.directory.as_os_str().is_empty();
            let location = if explicit {
                Some(options.directory.clone())
            } else {
                dirs::download_dir()
            };
            let text = location
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "选择目录".into());
            let folder = rect(
                row.left(),
                row.top(),
                row.width() - if explicit { 47.0 } else { 0.0 },
                row.height(),
            );
            let enabled = options.watch_downloads && dialog.directory.is_none();
            if widgets::setting_row(ui, folder, "download", "下载目录", &text, None, enabled) {
                dialog.directory = Some(Task::start(ui.ctx(), "选择下载目录", move |job| {
                    let mut picker = rfd::FileDialog::new().set_title("选择下载目录");
                    if let Some(location) = location {
                        picker = picker.set_directory(location);
                    }
                    let Some(path) = picker.pick_folder() else {
                        return Ok(None);
                    };
                    job.check()?;
                    let meta = fs::symlink_metadata(&path)?;
                    ensure!(
                        path.is_absolute()
                            && io::regular(&meta)
                            && meta.is_dir()
                            && fs::read_dir(&path).is_ok(),
                        "请选择可读取的普通目录。"
                    );
                    Ok(Some(path))
                }));
            }
            if explicit
                && widgets::tool(
                    ui,
                    centered(row.right_center() - vec2(19.0, 0.0), 38.0),
                    "reset",
                    "恢复系统下载目录",
                    Tone::Tab,
                    enabled,
                )
            {
                options.directory = PathBuf::new();
            }
        });
    if original != options {
        lib.set_options(&options)?;
        dialog.error.clear();
        // 开关读取的是行绘制前的值，保存后立即送出新目标，避免等待下次鼠标移动。
        ui.ctx().request_repaint();
    }
    Ok(())
}

/// 同名实例需能区分。只对重名项附加能区分它们的最短目录标识，缺失实例则保留完整标识。
fn removal_summary(lib: &Library, plan: &Removal) -> String {
    let directory = plan.entry.ancestors().nth(2).unwrap_or(&plan.entry);
    let mut lines = vec![directory.display().to_string()];
    let mut by_name: HashMap<&str, Vec<&str>> = HashMap::new();
    for id in plan.direct.iter().chain(&plan.inherited) {
        if let Some(instance) = lib.instance(id) {
            by_name.entry(instance.label().trim()).or_default().push(id);
        }
    }
    if plan.global {
        lines.push("\n全局 Java 将恢复自动匹配。".into());
    }
    for (heading, ids) in [
        ("以下实例将改为跟随全局", &plan.direct),
        ("以下实例继续跟随全局，将使用自动匹配", &plan.inherited),
    ] {
        if ids.is_empty() {
            continue;
        }
        lines.push(format!("\n{heading}"));
        for id in ids {
            let Some(name) = lib
                .instance(id)
                .map(|v| v.label().trim())
                .filter(|name| !name.is_empty())
            else {
                lines.push(id.clone());
                continue;
            };
            let common = by_name[name]
                .iter()
                .filter(|other| **other != id.as_str())
                .map(|other| {
                    id.chars()
                        .zip(other.chars())
                        .take_while(|(a, b)| a == b)
                        .count()
                })
                .max();
            if let Some(shared) = common {
                let prefix: String = id.chars().take(shared + 1).collect();
                let more = if prefix == *id { "" } else { "…" };
                lines.push(format!("{name}（{prefix}{more}）"));
            } else {
                lines.push(name.to_owned());
            }
        }
    }
    if !plan.global && plan.direct.is_empty() {
        lines.push("\n全局和实例均未选择此安装。".into());
    }
    lines.join("\n")
}
