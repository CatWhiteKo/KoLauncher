//! 设置窗口、全局下载偏好和回收确认。
//! 独立窗口的标题、作用域与操作区固定，正文滚动时也能识别当前正在修改的实例。

use super::{Dialog, Page, Settings, widgets};
use crate::{
    design::{
        self, AMBER, DIVIDER, ERROR, MINT, MUTED, OUTLINE, PANEL, SURFACE, TEXT, Tone, btn,
        centered, face, glyph, line, liquid, rect,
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
        } else {
            // 共用窗口尺寸和侧栏宽度，切换全局与实例设置时保持编辑控件的位置。
            vec2(964., 648.)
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
                    // 先划分导航，再按剩余宽度布置标题和工具；Java 补选仍独立显示。
                    let identity = if dialog.scope.is_empty() {
                        format!("KoLauncher  {}", env!("CARGO_PKG_VERSION"))
                    } else {
                        app.lib
                            .instance(&dialog.scope)
                            .map(|v| v.label().to_owned())
                            .unwrap_or_default()
                    };
                    let compact =
                        super::navigation::sidebar(ui, &mut body, dialog, tr(title), &identity);
                    let h = if body.height() < 500. { 52. } else { 62. };
                    let top = rect(body.left(), body.top(), body.width(), h);
                    body.min.y = top.bottom();
                    let subtitle = if !compact {
                        ""
                    } else if dialog.scope.is_empty() {
                        tr(title)
                    } else {
                        &identity
                    };
                    header(ui, top, subtitle, &app.lib, dialog);
                    if dialog.tools.is_some() && !dialog.page.preference() {
                        body.min.y += 14.;
                        super::instance::header_action(ui, top, app, dialog, &mut self.command);
                    }
                }
                let pad = if request { 18. } else { padding(body) };
                body = body.shrink2(vec2(pad, 0.0));
                body.max.y -= if request { 18.0 } else { 8.0 };
                if !dialog.error.is_empty() {
                    let strip = rect(body.left(), body.bottom() - 32.0, body.width(), 32.0);
                    error_strip(ui, strip, dialog);
                    body.max.y -= 34.0;
                }
                // 正文切换独立于窗口的进出动画，标题和左侧导航不随正文位移。
                let key = (dialog.page, dialog.downloads);
                let result = liquid::content(ui, "settings-content", key, body, |ui| {
                    match dialog.page {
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
                    }
                });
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

/// 标题和正文始终沿同一条基线起排，最窄窗口让出更多空间给输入框。
fn padding(area: Rect) -> f32 {
    if area.width() < 610. { 14. } else { 22. }
}

/// 左侧展示当前功能，右侧保留目录、关闭以及实例管理操作。
fn header(ui: &Ui, area: Rect, subtitle: &str, lib: &Library, dialog: &mut Dialog) {
    let mid = area.center().y;
    ui.painter()
        .hline(area.x_range(), area.bottom(), Stroke::new(1_f32, DIVIDER));
    let close = centered(pos2(area.right() - 26., mid), 32.);
    if btn(ui, close, "close", "", tr("关闭设置  Esc"), Tone::Caption).clicked() {
        dialog.closed = true;
    }
    let folder = close.translate(vec2(-36., 0.));
    if let Err(error) = directory_action(ui, folder, lib, dialog) {
        dialog.error = format!("{error:#}");
        ui.ctx().request_repaint();
    }

    // 来源按钮会跟随窗口收缩，预留区与按钮使用同一计算，禁止长实例名覆盖操作区。
    let right = match dialog.page {
        Page::Resources | Page::Shaders => area.right() - 104. - super::instance::media_width(area),
        Page::Mods => area.right() - 252.,
        _ => folder.left() - 12.,
    };
    let x = area.left() + padding(area);
    let width = right - x;
    let title = dialog.page.heading();
    let center = if subtitle.is_empty() { mid } else { mid - 9. };
    let heading = rect(x, center - 15., width, 30.);
    line(ui, heading, title, 24., true, TEXT, Align::Min);
    if !subtitle.is_empty() {
        let caption = rect(x, mid + 4., width, 20.);
        if widgets::path_line(ui, caption, subtitle, 13., MINT) {
            ui.interact(caption, ui.id().with("scope-caption"), Sense::hover())
                .on_hover_text(subtitle);
        }
    }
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
        tr("游戏文件按网络调整，上限立即生效。"),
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
    // 分类栏始终可见，维护详情、备份策略和配置差异各自保留滚动位置。
    widgets::tabs(
        &mut pane,
        &[
            ("settings", tr("常规")),
            ("repair", tr("维护")),
            ("history", tr("备份")),
            ("folder", tr("配置管理")),
        ],
        &mut dialog.launcher_tab,
    );
    // 切换启动器分类时只过渡标签下方的滚动内容。
    liquid::page(&mut pane, "launcher-section", dialog.launcher_tab);
    ScrollArea::vertical()
        .id_salt(("launcher-content", dialog.launcher_tab))
        .auto_shrink([false, false])
        .show(&mut pane, |ui| {
            match dialog.launcher_tab {
                0 => {
                    // 常规页首屏预览当前外观，主题、背景和语言使用同一配置作用域。
                    ui.spacing_mut().item_spacing.y = 9.;
                    app.studio.appearance(ui, &mut app.lib)?;
                    // 左侧图标与通知行对齐，右侧语言选项直接切换，无需额外的确认操作。
                    let mut language = app.lib.language();
                    let row = widgets::slot(ui, 58.);
                    glyph(
                        ui,
                        "translate",
                        centered(row.left_center() + vec2(21., 0.), 20.),
                        MINT,
                    );
                    line(
                        ui,
                        rect(
                            row.left() + 46.,
                            row.top(),
                            row.width() - 250.,
                            row.height(),
                        ),
                        tr("界面语言"),
                        16.,
                        true,
                        TEXT,
                        Align::Min,
                    );
                    for (i, (value, label)) in
                        [(Language::ZhCn, "简体中文"), (Language::En, "English")]
                            .into_iter()
                            .enumerate()
                    {
                        let cell = rect(
                            row.right() - 194. + i as f32 * 94.,
                            row.center().y - 17.,
                            90.,
                            34.,
                        );
                        if btn(
                            ui,
                            cell,
                            "",
                            label,
                            "",
                            if language == value {
                                Tone::Active
                            } else {
                                Tone::Tab
                            },
                        )
                        .clicked()
                        {
                            language = value;
                        }
                    }
                    if language != app.lib.language() {
                        app.lib.set_language(language)?;
                        dialog.error.clear();
                        ui.ctx().request_repaint();
                    }
                    // 直接保存到当前便携目录，通知只含固定事件类型。
                    let enabled = app.lib.notifications();
                    let row = widgets::slot(ui, 58.);
                    let english = crate::locale::english();
                    if widgets::setting_row(
                        ui,
                        row,
                        "bell",
                        if english {
                            "Desktop notifications"
                        } else {
                            "系统通知"
                        },
                        if english {
                            "Install results and game crashes"
                        } else {
                            "安装完成、安装失败和游戏异常退出"
                        },
                        Some(enabled),
                        true,
                    ) {
                        app.lib.set_notifications(!enabled)?;
                    }
                }
                // 只有访问维护页才执行其绘制和任务状态检查。
                1 => super::maintenance::show(ui, settings, dialog, app)?,
                2 => {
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
                }
                _ => {
                    dialog.portable.show(ui, app);
                    // 导入后，下次进入对应页再从配置读取草稿，防止原来的输入覆盖刚导入的设置。
                    if dialog.portable.take_applied() {
                        dialog.game = None;
                        dialog.draft = None;
                        dialog.pending_parallelism = None;
                    }
                }
            }
            Ok(())
        })
        .inner
}

/// 下载上限作用于所有来源。CurseForge 的补齐规则和下载目录仍按原有范围独立保存。
fn download_page(ui: &mut Ui, area: Rect, lib: &mut Library, dialog: &mut Dialog) -> Result<()> {
    // 各类别独立采用经过校验的测速结果。缺测项保留当时设置，整个结果只保存一次。
    if let Some(result) = Task::take(&mut dialog.speed_test) {
        let rates = result?;
        let old = lib.download_sources();
        let selected = old.selected(rates);
        if old != selected {
            lib.set_download_sources(selected)?;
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
            ui.add_space(2.0);
            // 独立绘制选源和速率比较，沿用当前窗口的测速任务与结果。
            super::source_table::show(ui, lib, dialog);
            ui.separator();
            ui.add_space(4.0);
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
            let first = widgets::slot(ui, 56.0);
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
            let second = widgets::slot(ui, 56.0);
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
            let row = widgets::slot(ui, 56.0);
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
