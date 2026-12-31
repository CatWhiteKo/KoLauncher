//! 全局与实例设置直接使用主页面，只有启动任务的 Java 补选独立显示。
//! 三个入口共享栏目、保存错误提示和快捷键处理。
use super::{Dialog, Page, Settings, widgets};
use crate::{
    design::{
        self, AMBER, BG, DIVIDER, ERROR, MUTED, OUTLINE, PANEL, SURFACE, TEXT, Tone, btn,
        centered, face, glyph, line, liquid, rect, scene,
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
    /// 由主窗口分配已经扣除标题栏和任务栏的区域，不创建浮层或额外的关闭按钮。
    pub(super) fn settings_page(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        app: &mut crate::app::Launcher,
        dialog: &mut Dialog,
        busy: bool,
    ) {
        // 按本次打开的设置分隔焦点、滚动位置和动画，并将所有内容裁剪在工作区内。
        let mut pane = widgets::pane(ui, area, dialog.id());
        // 场景目录直接浮在风景上。矮窗口优先把可用高度交给表单，最外侧只保留必要的安全距离。
        let bounds = if scene::active() {
            let gutter = scene::gutter(area);
            let vertical = gutter.min(((area.height() - 330.) * 0.5).max(4.));
            area.shrink2(vec2(gutter, vertical))
        } else {
            pane.painter().rect_filled(area, 0, BG);
            area
        };
        self.content(&mut pane, bounds, app, dialog, busy);
    }

    pub(super) fn java_window(
        &mut self,
        ctx: &Context,
        app: &mut crate::app::Launcher,
        dialog: &mut Dialog,
        index: usize,
        busy: bool,
    ) {
        let bounds = ctx.content_rect().shrink(10.0);
        // 按实际可选行数计算高度。客户端包含所有可用主版本，服务端仍只计指定版本。
        let Some(requirement) = dialog.requirement else { return };
        let count = self
            .choices
            .iter()
            .filter(|entry| requirement.accepts(&entry.runtime))
            .take(3)
            .count();
        let height = if dialog.downloads {
            440.0
        } else {
            190.0
                + count as f32 * (super::rows::LOCAL_HEIGHT + 2.0)
                + if dialog.error.is_empty() { 0.0 } else { 34.0 }
        };
        let desired = vec2(552.0, height);
        let size = desired.min((bounds.size() - Vec2::splat(2.0)).max(Vec2::splat(1.0)));
        let offset = Vec2::splat((index % 5) as f32 * 20.0);
        // 补选窗口直接沿用全局窗口圆角，保留一圈完整描边。
        let frame = Frame::window(&ctx.style())
            .fill(SURFACE)
            .inner_margin(0)
            .outer_margin(0)
            .stroke(Stroke::new(1.0_f32, OUTLINE));
        Window::new(tr("Java 运行环境"))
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
                let body = Rect::from_min_size(ui.min_rect().min, size);
                self.content(ui, body, app, dialog, busy);
            });
    }

    /// 先划分导航和标题，再将余下的空间交给当前栏目。补选只显示 Java 内容。
    fn content(
        &mut self,
        ui: &mut Ui,
        mut body: Rect,
        app: &mut crate::app::Launcher,
        dialog: &mut Dialog,
        busy: bool,
    ) {
        let ctx = ui.ctx().clone();
        // 先完成导航点击，再按本帧真正绘制的栏目决定是否过渡。左栏的滚动、焦点和选中条始终独立。
        if dialog.request.is_none() {
            super::navigation::sidebar(ui, &mut body, dialog);
        }
        // 标题、工具栏和玻璃边缘随同正文一起在原处交接，避免不同栏目的内边距造成一圈瞬切。
        let result = liquid::content(ui, "settings-content", dialog.page, body, |ui| {
            self.section(ui, body, app, dialog, busy)
        });
        if let Err(error) = result
            && dialog.error != format!("{error:#}")
        {
            // 损坏的配置可能每次读取都报同一错误。只在提示变化时再请求重绘和记录日志。
            dialog.error = format!("{error:#}");
            eprintln!("设置操作失败，{}", dialog.error);
            ctx.request_repaint();
        }
        // 详情、预览和多选优先消费 Esc。模组目录再退回已安装，其他情况才退出设置。
        if self.confirm.is_none()
            && design::accepts_shortcuts(ui)
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            if dialog.back_to_mod_list() {
                ctx.request_repaint();
            } else {
                dialog.closed = true;
            }
        }
        if dialog.closed {
            ctx.request_repaint();
        }
    }

    /// 只绘制本帧选中的右侧栏目。补选窗口复用相同的排版，不再重复处理导航或返回键。
    fn section(
        &mut self,
        ui: &mut Ui,
        mut body: Rect,
        app: &mut crate::app::Launcher,
        dialog: &mut Dialog,
        busy: bool,
    ) -> Result<()> {
        let request = dialog.request.is_some();
        let pad = if request {
            // 独立的 Java 补选窗口没有侧栏和横幅，保留原来的窗口内边距。
            18.
        } else {
            // 自带来源切换的三个栏目将整行宽度留给工具，其他栏目在标题右侧展示当前作用域的风景。
            let tools = matches!(dialog.page, Page::Mods | Page::Resources | Page::Shaders);
            // 来源栏右端预留 16；普通页按侧栏分配后的净宽计算一次，标题、目录操作和正文共用。
            let pad = if tools {
                16.
            } else {
                padding(body, dialog.page)
            };
            let immersive = scene::active();
            let h = if immersive {
                // 场景的页头保留一段全景，不另开一扇截取了其他机位的横幅。
                (body.height() * 0.095).clamp(48., 76.)
            } else if tools {
                (body.height() * 0.10).clamp(48., 64.)
            } else if dialog.page == Page::Launcher {
                // 启动器页把背景预览直接放进页头。四个页签共用固定高度，切换时工具栏不会移动。
                (body.height() * 0.20).clamp(78., 158.)
            } else {
                (body.height() * 0.127).clamp(54., 104.)
            };
            let top = rect(body.left(), body.top(), body.width(), h);
            if immersive {
                // 有来源控件的标题和内容共用同一层玻璃，普通标题直接排在风景上。
                let sheet = if tools {
                    body
                } else {
                    body.with_min_y(top.bottom())
                };
                scene::panel(ui, sheet);
                let inset = (sheet.height() * 0.03).clamp(10., 22.);
                body.min.y = top.bottom() + if tools { 12. } else { inset };
                body.max.y -= (inset - 8.).max(0.);
            } else {
                body.min.y = top.bottom() + if tools { 14. } else { 8. };
            }
            header(ui, top, app, dialog, tools, pad);
            if tools && dialog.tools.is_some() {
                super::instance::header_action(ui, top, app, dialog);
            }
            pad
        };
        body = body.shrink2(vec2(pad, 0.0));
        body.max.y -= if request { 18.0 } else { 8.0 };
        if !dialog.error.is_empty() {
            let strip = rect(body.left(), body.bottom() - 32.0, body.width(), 32.0);
            error_strip(ui, strip, dialog);
            body.max.y -= 34.0;
        }
        match dialog.page {
            Page::Game => super::game_ui::show(ui, body, &mut app.lib, dialog),
            Page::Java => {
                // 正常的未准备实例也可选择本机 Java；已有清单损坏时先修复，不绕过实例校验。
                if !request && dialog.requirement.is_some() {
                    self.start_search(ui.ctx(), &app.lib, true);
                }
                self.java_page(ui, body, app, dialog, busy)
            }
            Page::Jvm => super::jvm::show(ui, body, &mut app.lib, dialog),
            Page::Behavior | Page::ModOptions | Page::Folders | Page::Network | Page::Services => {
                global_options(ui, body, &mut app.lib, dialog)
            }
            Page::Downloads => download_page(ui, body, app, dialog),
            Page::Launcher => launcher_page(ui, body, app, dialog, self),
            Page::Studio => {
                // 全局工具可以选择任一实例，检查所有实例的写入任务，避免复制到正在更新的目录。
                let occupied = busy
                    || self.active()
                    || app.lib.instances.iter().any(|item| app.instance_busy(item));
                // 实例对比完成后，可直接进入同一份受管快照列表恢复副本。
                if app.studio.show(ui, body, &mut app.lib, occupied)? {
                    app.open_backup_center();
                }
                Ok(())
            }
            Page::About => dialog
                .about
                .show(ui, body, app, self.active() || self.pending_blocks()),
            _ => super::instance::show(ui, body, app, dialog, &mut self.command),
        }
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

/// 按右侧工作区分配两边留白，横幅仍铺到窗口边缘。
fn padding(area: Rect, page: Page) -> f32 {
    // 半屏优先保留输入框和实例继承操作的空间，只对以表单为主的栏目增加边距。
    let base = (area.width() * 0.024).clamp(14., 32.);
    match page {
        Page::Game
        | Page::Behavior
        | Page::ModOptions
        | Page::Folders
        | Page::Network
        | Page::Services
        | Page::Launcher
        | Page::About => {
            // 表单超过常规双列宽度后仅吸收新增宽度的四分之一，其余对称分给两侧。
            // 这样宽屏下标签和开关不会远离，超宽屏的长路径与说明仍能获得更多空间。
            let extra = (area.width() - 2. * base - 1000.).max(0.);
            base + extra * 0.375
        }
        // Java 列表、JVM 参数编辑器、下载源表格及实例工具等沿用完整工作区。
        _ => base,
    }
}

/// 返回由主标题栏统一处理，栏目右侧只保留目录和当前操作。
fn header(
    ui: &Ui,
    area: Rect,
    app: &mut crate::app::Launcher,
    dialog: &mut Dialog,
    tools: bool,
    pad: f32,
) {
    let mid = area.center().y;
    let title = dialog.page.heading();
    let open_sky = scene::active() && !tools;
    let size = if open_sky {
        (area.height() * 0.45).clamp(24., 31.)
    } else if tools {
        24.
    } else {
        (area.height() * 0.36).clamp(23., 30.)
    };
    let tone = if tools {
        // 工具区的细分隔线在玻璃板内与正文两侧对齐，不穿过圆角边线。
        let rule = if scene::active() { area.shrink2(vec2(pad, 0.)) } else { area };
        ui.painter().hline(rule.x_range(), area.bottom(), Stroke::new(1_f32, DIVIDER));
        Tone::Tab
    } else if open_sky {
        Tone::Glass
    } else {
        // 按本机字体实测标题宽度，避免长英文名与高亮的天空、雪山相接。
        let width = ui
            .painter()
            .layout_no_wrap(title.into(), face(size, true), TEXT)
            .size()
            .x;
        let image = if dialog.page == Page::Launcher {
            // 封面布局继续预览对应主题的宽幅图；角色布局已直接透出全屏实景。
            design::theme::background_for(ui, "northern-valley", "sky")
        } else {
            app.settings_picture(ui, &dialog.scope)
        };
        design::settings_banner(ui, area, image, pad + width + 14.);
        Tone::Glass
    };
    // 目录按钮按自身半宽回退，右边缘对齐正文，工具栏仍给来源切换留出独立间距。
    let button = if tools { 32. } else { 36. };
    let folder = centered(pos2(area.right() - pad - button * 0.5, mid), button);
    // 模组工具栏已提供对应 mods 目录，避免在相邻两行展示外观相同、目标不同的文件夹。
    if dialog.page != Page::Mods
        && let Err(error) = directory_action(ui, folder, &app.lib, dialog, tone)
    {
        dialog.error = format!("{error:#}");
        ui.ctx().request_repaint();
    }

    // 来源按钮会跟随窗口收缩，预留区与按钮使用同一计算，禁止长实例名覆盖操作区。
    let right = match dialog.page {
        Page::Resources | Page::Shaders => area.right() - 70. - super::instance::media_width(area),
        // 模组正文的来源栏独立测量，短标题两侧仍保留完整内边距。
        Page::Mods => area.left() + 100.,
        _ => folder.left() - 12.,
    };
    let x = area.left() + pad;
    let width = right - x;
    let heading = rect(x, area.top(), width, area.height());
    let ink = if open_sky { scene::INK } else { TEXT };
    line(ui, heading, title, size, true, ink, Align::Min);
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
fn directory_action(
    ui: &Ui,
    area: Rect,
    lib: &Library,
    dialog: &Dialog,
    tone: Tone,
) -> Result<()> {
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
    if btn(ui, area, "folder", "", &tip, tone).clicked() {
        let meta = fs::symlink_metadata(&folder).context("无法访问游戏目录。")?;
        ensure!(
            io::regular(&meta) && meta.is_dir(),
            "游戏目录无效或已被替换。"
        );
        open::that_detached(folder).context("无法打开游戏目录。")?;
    }
    Ok(())
}

/// 两项下载设置共用标题、滑块区域和重置按钮的位置，窗口缩放时同时换行。
fn download_setting(ui: &mut Ui, title: &str, detail: &str) -> (Rect, Rect) {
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
        title,
        18.,
        true,
        TEXT,
        Align::Min,
    );
    line(
        ui,
        rect(row.left(), mid + 2., width, 22.),
        detail,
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
    (area, reset)
}

/// 并发数是整个下载任务的上限。滑块自带可以点击输入的数值区，键盘与拖动共用同一份值。
fn parallelism_row(ui: &mut Ui, value: &mut usize) -> bool {
    let (area, reset) = download_setting(
        ui,
        tr("下载并发数"),
        tr("游戏文件按网络调整，上限立即生效。"),
    );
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

/// 对数刻度兼顾低速网络与高速连接，最左端的零单独表示解除限速。
fn rate_row(ui: &mut Ui, value: &mut u32) -> bool {
    let (area, reset) = download_setting(
        ui,
        tr("下载限速"),
        tr("所有任务共享上限，0 表示不限速。"),
    );
    // 为最大值和单位留足空间，切换到不限速时滑轨宽度不变。
    let mut field = widgets::pane(ui, area, "download-rate");
    field.spacing_mut().slider_width = (area.width() - 140.).max(32.);
    field.spacing_mut().interact_size = vec2(124., 30.);
    let response = field
        .put(
            area,
            Slider::new(value, 0..=crate::app::MAX_DOWNLOAD_RATE)
                .logarithmic(true)
                .smallest_positive(1.)
                .trailing_fill(true)
                .custom_formatter(|n, _| {
                    if n == 0. {
                        tr("不限速").into()
                    } else {
                        format!("{n:.0} KiB/s")
                    }
                })
                // 数字输入允许保留界面显示的单位，空值或无效字符不改变现有设置。
                .custom_parser(|text| {
                    let number = text.trim().trim_end_matches("KiB/s").trim();
                    if number == tr("不限速") {
                        Some(0.)
                    } else {
                        number.parse::<u32>().ok().map(f64::from)
                    }
                })
                .update_while_editing(false),
        )
        .on_hover_text(tr("拖动或点击数值输入，单位为 KiB/s"));
    if widgets::tool(ui, reset, "reset", tr("恢复不限速"), Tone::Tab, *value != 0) {
        *value = 0;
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
                    // 语言名称与通知行左对齐，文字只占用首个语言按钮之前的空间。
                    let mut language = app.lib.language();
                    let row = widgets::slot(ui, 58.);
                    let cell = |index: usize| {
                        rect(
                            row.right() - 194. + index as f32 * 94.,
                            row.center().y - 17.,
                            90.,
                            34.,
                        )
                    };
                    line(
                        ui,
                        widgets::setting_text(row, cell(0)),
                        tr("界面语言"),
                        15.,
                        true,
                        TEXT,
                        Align::Min,
                    );
                    // 保持两种语言的命中区固定，选中底色按旧值只绘制一次，再沿同一轨道移动。
                    let selected = usize::from(language == Language::En);
                    liquid::selection(
                        ui,
                        ui.id().with("interface-language"),
                        cell(selected),
                        design::ACCENT_FILL,
                    );
                    for (i, (value, label)) in
                        [(Language::ZhCn, "简体中文"), (Language::En, "English")]
                            .into_iter()
                            .enumerate()
                    {
                        let tone = if i == selected {
                            Tone::Selected
                        } else {
                            Tone::Tab
                        };
                        if btn(ui, cell(i), "", label, "", tone).clicked() {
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
                        "desktop-notifications",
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
                    widgets::setting_label(
                        ui,
                        RichText::new(if en {
                            "Automatic snapshots"
                        } else {
                            "自动快照"
                        })
                        .font(face(16., true))
                        .color(TEXT),
                    );
                    widgets::setting_label(
                        ui,
                        RichText::new(if en {
                            "Full snapshots are kept until you set a retention policy in Instance history."
                        } else {
                            "每次备份完整实例，可在实例历史中设置保留数量或容量。"
                        })
                        .color(MUTED),
                    );
                    // 用实际触发类型区分三行，不依赖显示顺序或当前语言。
                    for (trigger, zh, english, detail, hint) in [
                        (
                            Trigger::Change,
                            "切换版本前",
                            "Before a version change",
                            "包含游戏和加载器版本",
                            "Includes Minecraft and loader changes",
                        ),
                        (
                            Trigger::Update,
                            "批量更新模组前",
                            "Before bulk mod updates",
                            "发现可用更新后备份一次",
                            "Once per batch with available updates",
                        ),
                        (
                            Trigger::Exit,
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
                            ("backup", std::mem::discriminant(&trigger)),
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
                        // 导入确认优先于之前的自动选源。释放任务会取消在途测速，也会丢弃已投递但未读取的结果。
                        dialog.speed_test = None;
                        // 旧速率不再对应当前下载偏好，返回下载页时也不能继续展示。
                        dialog.speed_result = None;
                    }
                }
            }
            Ok(())
        })
        .inner
}

/// 下载上限与各来源测速共用一页，跨平台文件匹配在服务页管理。
fn download_page(
    ui: &mut Ui,
    area: Rect,
    app: &mut crate::app::Launcher,
    dialog: &mut Dialog,
) -> Result<()> {
    // 读取当前队列的共享上限，拖动时仅预览，松开后再更新正在运行的任务。
    let saved_rate = app.download_rate();
    let mut rate = dialog.pending_rate.take().unwrap_or(saved_rate);
    let lib = &mut app.lib;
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
    ScrollArea::vertical()
        .id_salt("download-options")
        .auto_shrink([false, false])
        .show(&mut pane, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.add_space(8.0);
            if parallelism_row(ui, &mut parallelism) {
                dialog.pending_parallelism = Some(parallelism);
            }
            if rate_row(ui, &mut rate) {
                dialog.pending_rate = Some(rate);
            }
            ui.add_space(2.0);
            // 独立绘制选源和速率比较，沿用当前窗口的测速任务与结果。
            super::source_table::show(ui, lib, dialog);
        });
    // 释放滑块、确认键盘输入或点击恢复图标后自动保存，仅失败时走设置窗口的错误提示。
    if dialog.pending_parallelism.is_none() && parallelism != saved {
        lib.set_download_parallelism(parallelism)?;
        dialog.error.clear();
        ui.ctx().request_repaint();
    }
    if dialog.pending_rate.is_none() && rate != saved_rate {
        app.set_download_rate(rate)?;
        dialog.error.clear();
    }
    Ok(())
}

/// 第三方文件服务与服务连通性检查只保留一个入口，复用同一份下载选项。
fn services_page(ui: &mut Ui, lib: &mut Library, dialog: &mut Dialog) -> Result<()> {
    let mut options = lib.options();
    let original = options.clone();
    widgets::setting_label(
        ui,
        RichText::new(tr("CurseForge · 文件下载与补齐"))
            .font(face(18.0, true))
            .color(TEXT),
    );
    widgets::setting_label(
        ui,
        RichText::new(tr(
            "用于 CurseForge 整合包、单独安装的资源和 FTB 引用的文件。",
        ))
        .font(face(13.0, false))
        .color(MUTED),
    );
    // 两个独立的选项仍由本页统一保存，行高与点击范围使用公共开关的默认值。
    widgets::toggle(
        ui,
        "match-modrinth",
        tr("在 Modrinth 查找同一文件"),
        tr("分流大文件并补齐缺件，仅发送 SHA-1。"),
        &mut options.match_modrinth,
    );
    widgets::toggle(
        ui,
        "watch-downloads",
        tr("自动识别本地文件"),
        tr("仅在等待补齐时检查下载目录。关闭后仍可拖入文件。"),
        &mut options.watch_downloads,
    );

    if original != options {
        lib.set_options(&options)?;
        dialog.error.clear();
        // 开关读取的是行绘制前的值，保存后立即送出新目标，避免等待下次鼠标移动。
        ui.ctx().request_repaint();
    }
    super::maintenance::network_ui(ui, &mut dialog.services)
}

#[test]
fn parallel_setting_roundtrip() -> Result<()> {
    // 在临时数据目录绘制真实下载页，模拟操作滑轨，核对自动保存及重新打开后的值。
    let root = tempfile::tempdir()?;
    let lib = Library::open(root.path().to_owned())?;
    assert_eq!(lib.download_parallelism(), io::DEFAULT_DOWNLOAD_PARALLELISM);
    let ctx = Context::default();
    design::configure(&ctx);
    let mut dialog = Dialog::default();
    let mut app = crate::app::Launcher::new(ctx.clone(), lib, None);
    assert_eq!(app.download_rate(), 0);
    let mut frame = |app: &mut crate::app::Launcher, events| {
        let _ = ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    download_page(ui, rect(12., 12., 760., 480.), app, &mut dialog).unwrap();
                });
            },
        );
    };
    // 首帧建立交互区域，再点击滑轨左侧以降低并发数。
    frame(&mut app, vec![]);
    let pos = pos2(410., 52.);
    let mut click = |app: &mut crate::app::Launcher, pos| {
        for pressed in [true, false] {
            frame(
                app,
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
    };
    click(&mut app, pos);
    // 限速滑块独立生效，恢复按钮只清零带宽上限，随后再次设置以验证重启读取。
    let rate_pos = pos2(470., 118.);
    click(&mut app, rate_pos);
    assert!(app.download_rate() > 0);
    click(&mut app, pos2(753., 118.));
    assert_eq!(app.download_rate(), 0);
    // 点击数值区精确输入 KiB/s，回车确认后应写入原值，不受对数滑轨精度影响。
    click(&mut app, pos2(632., 118.));
    frame(&mut app, vec![Event::Text("1024".into())]);
    frame(&mut app, vec![Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    let rate = app.download_rate();
    assert_eq!(rate, 1024);
    let saved = app.lib.download_parallelism();
    assert!(saved > 0 && saved < io::DEFAULT_DOWNLOAD_PARALLELISM);
    drop(app);
    let mut lib = Library::open(root.path().to_owned())?;
    assert_eq!(lib.download_parallelism(), saved);
    // 越界设置不能覆盖已保存的有效值。
    assert!(lib.set_download_parallelism(0).is_err());
    assert!(
        lib.set_download_parallelism(io::MAX_DOWNLOAD_PARALLELISM + 1)
            .is_err()
    );
    assert_eq!(lib.download_parallelism(), saved);
    let reopened = crate::app::Launcher::new(ctx.clone(), lib, None);
    assert_eq!(reopened.download_rate(), rate);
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
    // 服务端不会像游戏一样自动匹配 Java。区分清除独立路径和失去全局入口，避免误导用户。
    let fallback = if plan.global || lib.choice("").is_none() {
        "以下服务端将清除独立 Java，启动前需重新指定 Java"
    } else {
        "以下服务端将改为跟随全局 Java"
    };
    for (heading, servers) in [
        (fallback, &plan.direct_servers),
        ("以下服务端跟随全局，启动前需重新指定 Java", &plan.inherited_servers),
    ] {
        if servers.is_empty() {
            continue;
        }
        lines.push(format!("\n{heading}"));
        for server in servers {
            // 同名且同目录的不同核心也能通过完整入口区分，沿用确认框已有的折行与滚动。
            lines.push(format!("{}（{}）", server.name, server.entry.display()));
        }
    }
    if !plan.global && plan.direct.is_empty() && plan.direct_servers.is_empty() {
        lines.push("\n全局、实例和服务端均未选择此安装。".into());
    }
    lines.join("\n")
}

/// 每个全局栏目独立记忆滚动位置，沿用主页面的尺寸、主题和统一错误提示。
fn global_options(ui: &mut Ui, body: Rect, lib: &mut Library, dialog: &mut Dialog) -> Result<()> {
    let mut pane = widgets::pane(ui, body, ("global-options", dialog.page));
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(&mut pane, |ui| -> Result<()> {
            ui.set_width((ui.available_width() - 9.).max(1.));
            ui.spacing_mut().item_spacing.y = 8.;
            match dialog.page {
                Page::Behavior => super::behavior::show(ui, lib),
                Page::Network => super::network::show(ui, lib),
                Page::Services => services_page(ui, lib, dialog),
                Page::ModOptions => super::mod_options::show(ui, lib),
                Page::Folders => {
                    // 下载目录仍由原任务选择和校验，所有路径只提供一个编辑入口。
                    download_location(ui, lib, dialog)?;
                    super::folders::show(ui, lib)
                }
                _ => unreachable!("仅全局栏目可进入此处"),
            }
        })
        .inner
}

fn download_location(ui: &mut Ui, lib: &mut Library, dialog: &mut Dialog) -> Result<()> {
    let mut options = lib.options();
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
    let enabled = dialog.directory.is_none();
    if widgets::setting_row(
        ui,
        folder,
        "download-directory",
        tr("下载目录"),
        &text,
        None,
        enabled,
    ) {
        dialog.directory = Some(Task::start(ui.ctx(), tr("选择下载目录"), move |job| {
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
        lib.set_options(&options)?;
        dialog.error.clear();
        ui.ctx().request_repaint();
    }
    Ok(())
}
