//! 设置窗口、全局下载偏好和回收确认。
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
    locale::{Language, tr},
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
                    header(ui, top, tr(title), &app.lib, dialog);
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
                        if !request && !dialog.deferred_java && dialog.metadata_error.is_empty() {
                            self.start_search(ctx, &app.lib, true);
                        }
                        self.java_page(ui, body, &mut app.lib, dialog, busy)
                    }
                    Page::Jvm => super::jvm::show(ui, body, &mut app.lib, dialog),
                    Page::Downloads => download_page(ui, body, &mut app.lib, dialog),
                    Page::Launcher => launcher_page(ui, body, app, dialog, self),
                    Page::Studio => app.studio.show(ui, body, &mut app.lib, busy),
                    Page::About => dialog.about.show(ui, body, app, self.active()),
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
    if btn(ui, close, "close", "", tr("关闭设置  Esc"), Tone::Caption).clicked() {
        dialog.closed = true;
    }
    let folder = close.translate(vec2(-36., 0.));
    if let Err(error) = directory_action(ui, folder, lib, dialog) {
        dialog.error = format!("{error:#}");
        ui.ctx().request_repaint();
    }

    // 一级导航沿用主窗口的弹性选中块。实例设置不显示只作用于全局的下载服务。
    let compact =
        area.width() < if global { 764. } else { 660. } || crate::locale::english() && global;
    let entries = [
        (Page::Game, "screen", "游戏", 80.),
        (Page::Java, "java", "Java", 80.),
        (Page::Jvm, "memory", "内存与 JVM", 118.),
        (Page::Downloads, "download", "下载", 80.),
        (Page::Launcher, "translate", "启动器", 91.),
        (Page::Studio, "grid", "工具", 74.),
        (Page::About, "shield", "关于", 74.),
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
            if compact { "" } else { tr(label) },
            tr(label),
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
    } else if btn(ui, close, "close", "", tr("收起提示"), Tone::Tab).clicked() {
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
    let tip = format!("{}\n{}", tr(title), folder.display());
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

/// 并发数是整个下载任务的上限。滑块自带可以点击输入的数值区，键盘与拖动共用同一份值。
fn parallelism_row(ui: &mut Ui, value: &mut usize) -> bool {
    // 窄窗口将控件移到说明下方，数字和恢复图标始终预留固定宽度。
    let stacked = ui.available_width() < 560.;
    let row = widgets::slot(ui, if stacked { 96. } else { 62. });
    let mid = row.top() + 30.;
    let width = if stacked {
        row.width()
    } else {
        row.width() * 0.46
    };
    line(
        ui,
        rect(row.left(), mid - 26., width, 26.),
        tr("下载并发数"),
        18.,
        true,
        TEXT,
        Align::Min,
    );
    line(
        ui,
        rect(row.left(), mid + 2., width, 22.),
        tr("立即生效，设为 1 路可关闭并行下载。"),
        13.,
        false,
        MUTED,
        Align::Min,
    );

    let center = if stacked { row.bottom() - 20. } else { mid };
    let reset = centered(pos2(row.right() - 19., center), 36.);
    let left = if stacked {
        row.left()
    } else {
        row.left() + width + 12.
    };
    let area = rect(left, center - 16., (reset.left() - left - 6.).max(1.), 32.);
    let mut field = widgets::pane(ui, area, "download-parallelism");
    field.spacing_mut().slider_width = (area.width() - 78.).max(32.);
    field.spacing_mut().interact_size = vec2(62., 30.);
    let response = field
        .put(
            area,
            Slider::new(value, 1..=io::MAX_DOWNLOAD_PARALLELISM)
                .suffix(tr(" 路"))
                .trailing_fill(true)
                .update_while_editing(false),
        )
        .on_hover_text(tr("拖动或点击数字输入，分段下载也计入并发上限"));
    // 始终保留重置位置，恢复默认值时滑轨不会跳动。
    if widgets::tool(
        ui,
        reset,
        "reset",
        &format!("恢复默认并发数（{} 路）", io::DEFAULT_DOWNLOAD_PARALLELISM),
        Tone::Tab,
        *value != io::DEFAULT_DOWNLOAD_PARALLELISM,
    ) {
        *value = io::DEFAULT_DOWNLOAD_PARALLELISM;
    }
    response.dragged()
}

/// 语言和便携工具只影响启动器本身，放在同一独立页面，不混入游戏的实例覆盖设置。
fn launcher_page(
    ui: &mut Ui,
    area: Rect,
    app: &mut crate::app::Launcher,
    dialog: &mut Dialog,
    settings: &mut Settings,
) -> Result<()> {
    let mut pane = widgets::pane(ui, area, "launcher-preferences");
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(&mut pane, |ui| {
            ui.add_space(12.);
            let mut language = app.lib.language();
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(tr("界面语言"))
                        .font(face(16., true))
                        .color(TEXT),
                );
                ui.add_space(16.);
                ui.selectable_value(&mut language, Language::ZhCn, "简体中文");
                ui.selectable_value(&mut language, Language::En, "English");
            });
            if language != app.lib.language() {
                app.lib.set_language(language)?;
                dialog.error.clear();
                ui.ctx().request_repaint();
            }
            ui.add_space(10.);
            ui.separator();
            // 直接保存到当前便携目录，通知只含固定事件类型。
            let enabled = app.lib.notifications();
            let row = widgets::slot(ui, 58.);
            let english = crate::locale::english();
            if widgets::setting_row(
                ui, row, "bell",
                if english { "Desktop notifications" } else { "系统通知" },
                if english { "Install results and game crashes" } else { "安装完成、安装失败和游戏异常退出" },
                Some(enabled), true,
            ) {
                app.lib.set_notifications(!enabled)?;
            }
            ui.separator();
            // 三项维护入口按需展开。进入设置本身不会扫描磁盘、运行 Java 或联网。
            super::maintenance::show(ui, settings, dialog, app)?;
            ui.separator();
            // 备份中心不依赖当前选中项，实例库为空时也能从本机或外部快照重建。
            use crate::library::backups::Trigger;
            let en = crate::locale::english();
            if super::about::entry(
                ui,
                "history",
                if en { "Backup center" } else { "备份中心" },
                if en {
                    "Restore a snapshot or external backup as a new instance"
                } else {
                    "从本地快照或外部备份恢复为新实例"
                },
                "folder",
                true,
            ) {
                app.open_backup_center();
            }
            ui.add_space(8.);
            ui.label(
                RichText::new(if en {
                    "Automatic snapshots"
                } else {
                    "自动快照"
                })
                .font(face(16., true))
                .color(TEXT),
            );
            ui.colored_label(
                MUTED,
                if en {
                    "Each snapshot keeps a full copy. Older snapshots are retained."
                } else {
                    "每次保存完整实例，保留所有历史快照。"
                },
            );
            for (trigger, glyph, zh, english, detail, hint) in [
                (
                    Trigger::Change,
                    "history",
                    "切换版本前",
                    "Before a version change",
                    "包含游戏和加载器版本",
                    "Includes Minecraft and loader changes",
                ),
                (
                    Trigger::Update,
                    "download",
                    "批量更新模组前",
                    "Before bulk mod updates",
                    "发现可用更新后备份一次",
                    "Once per batch with available updates",
                ),
                (
                    Trigger::Exit,
                    "play",
                    "游戏退出后",
                    "After playing",
                    "仅在正常退出后执行",
                    "Only after a clean exit",
                ),
            ] {
                let enabled = app.lib.backup_enabled(trigger);
                let area = widgets::slot(ui, 58.);
                if widgets::setting_row(
                    ui,
                    area,
                    glyph,
                    if en { english } else { zh },
                    if en { hint } else { detail },
                    Some(enabled),
                    true,
                ) {
                    app.lib.set_backup(trigger, !enabled)?;
                }
            }
            ui.separator();
            dialog.portable.show(ui, app);
            // 导入后，下次进入对应页再从配置读取草稿，防止原来的输入覆盖刚导入的设置。
            if dialog.portable.take_applied() {
                dialog.game = None;
                dialog.draft = None;
                dialog.pending_parallelism = None;
            }
            Ok(())
        })
        .inner
}

/// 下载上限作用于所有来源。CurseForge 的补齐规则和下载目录仍按原有范围独立保存。
fn download_page(ui: &mut Ui, area: Rect, lib: &mut Library, dialog: &mut Dialog) -> Result<()> {
    // 只根据完整且通过格式校验的清单测速结果选择来源。两站均失败时保持原偏好。
    if let Some(result) = Task::take(&mut dialog.speed_test) {
        let rates = result?;
        let mirror = rates[1] > rates[0];
        if mirror != lib.mirror() {
            lib.set_mirror(mirror)?;
        }
        dialog.speed_result = Some(rates);
        dialog.error.clear();
    }
    let mut pane = widgets::pane(ui, area, "download-settings");
    let saved = lib.download_parallelism();
    let mut parallelism = dialog.pending_parallelism.take().unwrap_or(saved);
    let mut options = lib.options();
    let original = options.clone();
    ScrollArea::vertical()
        .id_salt("download-options")
        .auto_shrink([false, false])
        .show(&mut pane, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.add_space(8.0);
            if parallelism_row(ui, &mut parallelism) {
                dialog.pending_parallelism = Some(parallelism);
            }
            ui.add_space(8.0);
            // 和首页共用同一份来源偏好，测速完成后由同一行展示两个实测结果。
            let en = crate::locale::english();
            let row = widgets::slot(ui, 62.);
            let title = if en { "Benchmark and select source" } else { "测速并自动选源" };
            let detail = if let Some(rates) = dialog.speed_result {
                let speed = |n: Option<u64>| n.map_or_else(|| "—".to_owned(), |v| format!("{:.1} KiB/s", v as f64 / 1024.));
                format!("{} {}   ·   BMCLAPI {}", tr("官方源"), speed(rates[0]), speed(rates[1]))
            } else if dialog.speed_test.is_some() {
                if en { "Downloading version manifests…" } else { "正在下载版本清单…" }.to_owned()
            } else {
                if en { "Compare Mojang and BMCLAPI on the version manifest" } else { "以版本清单的下载速度比较官方源与 BMCLAPI" }.to_owned()
            };
            if widgets::setting_row(ui, row, "signal", title, &detail, None, dialog.speed_test.is_none()) {
                dialog.speed_result = None;
                dialog.speed_test = Some(Task::start(ui.ctx(), title, crate::game::benchmark));
                ui.ctx().request_repaint();
            }
            ui.separator();
            ui.add_space(10.0);
            ui.label(
                RichText::new(tr("CurseForge · 文件下载与补齐"))
                    .font(face(18.0, true))
                    .color(TEXT),
            );
            ui.label(
                RichText::new(tr(
                    "用于 CurseForge 整合包、单独安装的资源和 FTB 引用的文件。",
                ))
                .font(face(13.0, false))
                .color(MUTED),
            );
            ui.add_space(1.0);
            let first = widgets::slot(ui, 62.0);
            if widgets::setting_row(
                ui,
                first,
                "globe",
                tr("在 Modrinth 查找同一文件"),
                tr("分流大文件并补齐缺件，仅发送 SHA-1。"),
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
                tr("自动识别本地文件"),
                tr("仅在等待补齐时检查下载目录。关闭后仍可拖入文件。"),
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
                .unwrap_or_else(|| tr("选择目录").into());
            let folder = rect(
                row.left(),
                row.top(),
                row.width() - if explicit { 47.0 } else { 0.0 },
                row.height(),
            );
            let enabled = options.watch_downloads && dialog.directory.is_none();
            if widgets::setting_row(ui, folder, "download", tr("下载目录"), &text, None, enabled)
            {
                dialog.directory =
                    Some(Task::start(ui.ctx(), tr("选择下载目录"), move |job| {
                        let mut picker = rfd::FileDialog::new().set_title(tr("选择下载目录"));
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
                    tr("恢复系统下载目录"),
                    Tone::Tab,
                    enabled,
                )
            {
                options.directory = PathBuf::new();
            }
        });
    // 释放滑块、确认键盘输入或点击恢复图标后自动保存，仅失败时走设置窗口的错误提示。
    if dialog.pending_parallelism.is_none() && parallelism != saved {
        lib.set_download_parallelism(parallelism)?;
        dialog.error.clear();
        ui.ctx().request_repaint();
    }
    if original != options {
        lib.set_options(&options)?;
        dialog.error.clear();
        // 开关读取的是行绘制前的值，保存后立即送出新目标，避免等待下次鼠标移动。
        ui.ctx().request_repaint();
    }
    Ok(())
}

#[test]
fn parallel_setting_roundtrip() -> Result<()> {
    // 在临时数据目录绘制真实下载页，模拟操作滑轨，核对自动保存及重新打开后的值。
    let root = tempfile::tempdir()?;
    let mut lib = Library::open(root.path().to_owned())?;
    assert_eq!(lib.download_parallelism(), io::DEFAULT_DOWNLOAD_PARALLELISM);
    let ctx = Context::default();
    design::configure(&ctx);
    let mut dialog = Dialog::default();
    let mut frame = |lib: &mut Library, events| {
        let _ = ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    download_page(ui, rect(12., 12., 760., 480.), lib, &mut dialog).unwrap();
                });
            },
        );
    };
    // 首帧建立交互区域，再点击滑轨左侧以降低并发数。
    frame(&mut lib, vec![]);
    let pos = pos2(410., 52.);
    for pressed in [true, false] {
        frame(
            &mut lib,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    let saved = lib.download_parallelism();
    assert!(saved > 0 && saved < io::DEFAULT_DOWNLOAD_PARALLELISM);
    drop(lib);
    let mut lib = Library::open(root.path().to_owned())?;
    assert_eq!(lib.download_parallelism(), saved);
    // 越界设置不能覆盖已保存的有效值。
    assert!(lib.set_download_parallelism(0).is_err());
    assert!(
        lib.set_download_parallelism(io::MAX_DOWNLOAD_PARALLELISM + 1)
            .is_err()
    );
    assert_eq!(lib.download_parallelism(), saved);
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
