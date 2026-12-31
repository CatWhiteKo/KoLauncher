//! 每个实例一份组件页。列表直接来自当前原版清单和加载器锁，切换时重新查询官方版本。
use crate::locale::tr;
mod change;
mod migration;
mod picker;

use super::widgets;
use crate::{
    design::{
        self, AMBER, CORNER_RADIUS, DIVIDER, ERROR, HOVER, MINT, MUTED, PANEL, TEXT, Tone, btn,
        centered, glyph, hit, line, rect,
    },
    game::{self, LoaderSelection, ModLoader},
    io,
    job::{Job, Task},
    library::{self, Instance, Library},
    mmc,
};
use anyhow::{Context as _, Result, ensure};
pub(crate) use change::publish_change;
use egui::*;
use std::path::Path;

/// 版本页仅返回已确认的操作。Java 补选、取消、任务互斥与进度由主窗口统一管理。
pub(crate) enum Action {
    Repair,
    // 新实例发布有独立的操作类型，不能落入原实例备份或组件替换流程。
    Migrate(Box<crate::packs::migration::Request>),
    Java,
    Change {
        mc: String,
        loader: Option<LoaderSelection>,
    },
}

const LOADERS: [ModLoader; 4] = [
    ModLoader::Fabric,
    ModLoader::Quilt,
    ModLoader::Forge,
    ModLoader::NeoForge,
];

/// 加载器标识来自已校验的 MMC 组件。同一处决定选项卡、概览和最终确认时的文字与图标。
fn loader_label(id: &str) -> (&'static str, &'static str) {
    match id {
        "fabric" => ("Fabric", "loader-fabric"),
        "quilt" => ("Quilt", "loader-quilt"),
        "forge" => ("Forge", "loader-forge"),
        "neoforge" => ("NeoForge", "loader-neoforge"),
        "liteloader" => ("LiteLoader", "mods"),
        _ => (tr("纯原版"), "mods"),
    }
}

struct Dependency {
    owner: &'static str,
    path: String,
    found: bool,
}

struct Report {
    major: u32,
    release: String,
    dependencies: Vec<Dependency>,
    missing: usize,
    backup: bool,
}

impl Report {
    /// 文件检查放在工作线程。这里只标识存在性，实际摘要校验使用“校验并修复”流程。
    fn scan(root: &Path, item: &Instance, job: &Job) -> Result<Option<Self>> {
        let _guard = item.cover_guard()?;
        item.check_repair_target(root)?;
        // 整合包先发布 MMC 组件，首次准备后才有原版清单与加载器锁。只缺其中一份仍按损坏上报。
        let Some(metadata) = item.content_metadata(root)? else {
            return Ok(None);
        };
        let mut dependencies = Vec::new();
        let mut push = |owner, path: String| -> Result<()> {
            job.check()?;
            let file = game::checked_path(root, &path, false)?;
            dependencies.push(Dependency {
                owner,
                found: file.is_file(),
                path,
            });
            Ok(())
        };
        // 同一版本在不同平台有不同的原生库。原版复用游戏安装计划，包含老式原生分类包。
        for path in game::component_jars(&metadata)? {
            push("Minecraft", format!("libraries/{path}"))?;
        }
        if !item.loader.is_empty() {
            let lock = io::read_json(&item.path.join("loader.json"))?;
            let owner = loader_label(&item.loader).0;
            // LaunchWrapper 与 Fabric 一样按坐标共享 JAR，只有补丁安装器才生成独立运行目录。
            let patched = game::installer_needs_java(&item.version, &item.loader);
            let (prefix, profile) = if patched {
                let id = lock["runtime"].as_str().context("缺少加载器运行目录。")?;
                ensure!(
                    id.strip_prefix("ko-")
                        .is_some_and(|suffix| suffix.len() == 6
                            && suffix.bytes().all(|b| b.is_ascii_alphanumeric())),
                    "加载器目录标识无效。"
                );
                (format!("forge/{id}/libraries"), &lock["profile"])
            } else {
                ("loader-libraries".to_owned(), &lock)
            };
            // 普通依赖按 MMC 坐标解析。Forge 生成的额外补丁单独计入，不将它当作原版依赖。
            let libs = profile["libraries"]
                .as_array()
                .context("缺少加载器依赖。")?;
            for file in libs {
                let name = file["name"].as_str().context("加载器依赖缺少坐标。")?;
                let (path, _) = mmc::gradle(name)?;
                push(owner, format!("{prefix}/{path}"))?;
            }
            if let Some(build) = &item.extra_lite {
                // 联用时 LaunchWrapper 通常已由 Forge 提供。重复坐标只展示一次。
                for name in game::liteloader::coordinates(&item.version, build)? {
                    if !libs.iter().any(|file| file["name"] == name) {
                        let (path, _) = mmc::gradle(name)?;
                        push("LiteLoader", format!("loader-libraries/{path}"))?;
                    }
                }
            }
            if patched && let Some(generated) = lock["generated"].as_array() {
                for patch in generated {
                    let path = patch["path"].as_str().context("加载器补丁路径无效。")?;
                    push("客户端补丁", format!("{prefix}/{path}"))?;
                }
            }
        }
        dependencies.sort_by_key(|row| row.found);
        let missing = dependencies.iter().filter(|row| !row.found).count();
        let release = metadata["releaseTime"]
            .as_str()
            .and_then(|s| s.get(..10))
            .unwrap_or_default()
            .to_string();
        Ok(Some(Self {
            major: game::required_java(&metadata)?,
            release,
            dependencies,
            missing,
            backup: library::identify_directory(&item.path.join("component-backups")).is_ok(),
        }))
    }
}

#[derive(Default)]
pub(super) struct Components {
    item: Option<Instance>,
    busy: bool,
    scan: Option<Task<Option<Report>>>,
    report: Option<Result<Option<Report>, String>>,
    filter: String,
    picker: Option<picker::Picker>,
}

impl Components {
    fn reload(&mut self, ctx: &Context, item: &Instance, lib: &Library) {
        // 自定义实例库可以位于另一块磁盘，不能从实例路径反推游戏缓存根目录。
        let root = lib.root.clone();
        self.report = None;
        let target = item.clone();
        self.scan = Some(Task::start(ctx, "读取实例组件", move |job| {
            Report::scan(&root, &target, job)
        }));
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        busy: bool,
        lib: &Library,
    ) -> Result<Option<Action>> {
        // 同名实例被替换或切换成功时，连同旧的确认草稿一起作废。原版本修复完成也需重读文件状态。
        if self.item.as_ref() != Some(item) {
            self.item = Some(item.clone());
            self.filter.clear();
            self.picker = None;
            self.reload(ui.ctx(), item, lib);
        } else if self.busy && !busy {
            self.reload(ui.ctx(), item, lib);
        }
        self.busy = busy;
        if let Some(result) = Task::take(&mut self.scan) {
            self.report = Some(result.map_err(|err| {
                eprintln!("读取组件失败，{err:#}");
                format!("{err:#}")
            }));
        }
        // 组件概览和向导各步骤共用一个动画，快速前进或返回时不会叠加多层淡入。
        let step = self.picker.as_ref().map(picker::Picker::step);
        design::liquid::page(ui, "component-step", step);
        if let Some(picker) = &mut self.picker {
            let action = picker.show(ui, area, item, busy, lib)?;
            if picker.closed || action.is_some() {
                self.picker = None;
                ui.ctx().request_repaint();
            }
            return Ok(action);
        }
        let ready = self
            .report
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .and_then(Option::as_ref);
        let deferred = matches!(self.report, Some(Ok(None)));
        let mut body = widgets::pane(ui, area, "components");
        body.spacing_mut().item_spacing.y = 0.;
        let toolbar = widgets::slot(&mut body, 48.);
        line(
            ui,
            rect(toolbar.left(), toolbar.top(), toolbar.width() - 190., toolbar.height()),
            if deferred {
                tr("实例组件")
            } else {
                tr("已安装组件")
            },
            17.,
            true,
            TEXT,
            Align::Min,
        );
        // 组件损坏时保留修复入口和实例文件夹，禁止用损坏的锁作为新安装的起点。
        let end = toolbar.right();
        let tool = |x: f32| centered(pos2(end - x, toolbar.center().y), 33.);
        if widgets::tool(
            &mut body,
            tool(17.),
            if deferred { "download" } else { "repair" },
            if deferred {
                tr("立即准备游戏文件与加载器")
            } else {
                tr("校验并修复游戏文件与加载器")
            },
            Tone::Tab,
            !busy,
        ) {
            return Ok(Some(Action::Repair));
        }
        let reload = widgets::tool(
            &mut body,
            tool(54.),
            "refresh",
            tr("重新读取组件清单"),
            Tone::Tab,
            self.scan.is_none(),
        );
        if btn(ui, tool(91.), "folder", "", tr("打开实例组件目录"), Tone::Tab).clicked() {
            let _guard = item.cover_guard()?;
            open::that_detached(&item.path)?;
        }
        // 从独立的复制入口开始迁移，尚未首次启动的整合包也能使用已登记的 MMC 组件。
        // 进入该流程后隐藏纯原版选项，避免用户误入原实例的组件切换。
        if (ready.is_some() || deferred)
            && widgets::tool(
                &mut body,
                tool(128.),
                "copy",
                crate::packs::migration::wording(
                    "跨版本迁移模组到新实例 · 未登记模组仅向 Modrinth 提交 SHA-1",
                    "Migrate mods to a new instance · Only SHA-1 hashes of untracked mods go to Modrinth",
                ),
                Tone::Tab,
                !busy,
            )
        {
            self.picker = Some(picker::Picker::new(ui.ctx(), item, true, lib, true)?);
            ui.ctx().request_repaint();
            return Ok(None);
        }
        if ready.is_some_and(|r| r.backup)
            && btn(
                ui,
                tool(165.),
                "history",
                "",
                tr("查看切换前的组件清单备份"),
                Tone::Tab,
            )
            .clicked()
        {
            let _guard = item.cover_guard()?;
            let dir = item.path.join("component-backups");
            let _folder = library::identify_directory(&dir)?;
            open::that_detached(dir)?;
        }
        if reload {
            self.reload(ui.ctx(), item, lib);
            ui.ctx().request_repaint();
            return Ok(None);
        }
        let report = self
            .report
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .and_then(Option::as_ref);
        let change = report.is_some() && !busy;
        let (loader, logo) = loader_label(&item.loader);
        let load_title = if item.extra_lite.is_some() {
            "Forge + LiteLoader"
        } else if item.loader.is_empty() {
            tr("模组加载器")
        } else {
            loader
        };
        let build = if item.loader.is_empty() {
            tr("未安装")
        } else {
            &item.loader_version
        };
        let major = report
            .map(|r| format!("Java {}", r.major))
            .unwrap_or_else(|| {
                if deferred {
                    tr("首次启动时确认").into()
                } else {
                    String::new()
                }
            });
        let release = report.map(|r| r.release.as_str()).unwrap_or_default();
        for (index, (icon, title, detail, tag, tip)) in [
            (
                "release",
                "Minecraft",
                item.version.as_str(),
                release,
                tr("更换 Minecraft 版本"),
            ),
            (logo, load_title, build, "", tr("选择加载器与构建版本")),
            (
                "java",
                tr("推荐运行环境"),
                major.as_str(),
                "",
                tr("管理此实例的 Java"),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let row = widgets::slot(&mut body, 49.);
            let enabled = change || index == 2;
            let response = enabled.then(|| hit(&body, row, ("component", index), tip));
            let hover = response
                .as_ref()
                .is_some_and(|r| r.hovered() || r.has_focus());
            // 组件检查结束后就地启用入口，沿用同一动画身份，避免底色瞬间跳变。
            let heat = design::liquid::ease(body.ctx(), body.id().with(("heat", index)), hover);
            body.painter().rect_filled(
                row.shrink2(vec2(0., 2.)),
                CORNER_RADIUS,
                // 玻璃上的组件行静止时轻透，悬停时加深反馈，点击范围不变。
                design::liquid::mix(PANEL, HOVER, heat)
                    .gamma_multiply(if design::scene::active() { 0.58 + 0.36 * heat } else { 1. }),
            );
            glyph(
                &body,
                icon,
                centered(row.left_center() + vec2(25., 0.), 24.),
                if matches!(icon, "java" | "mods") {
                    MINT
                } else {
                    Color32::WHITE
                },
            );
            let label = |x: f32, w: f32| rect(row.left() + x, row.top(), w, row.height());
            // 英文名称更长，三行统一给标题留足宽度。分屏时仍给具体构建号和最右侧入口留白。
            let details = if crate::locale::english() && row.width() >= 530. { 222. } else { 182. };
            line(&body, label(48., details - 10. - 48.), title, 15., true, TEXT, Align::Min);
            line(
                &body,
                label(details, row.width() - details - if tag.is_empty() { 45. } else { 155. }),
                detail,
                15.,
                false,
                TEXT,
                Align::Min,
            );
            line(
                &body,
                label(row.width() - 145., 100.),
                tag,
                13.,
                false,
                MUTED,
                Align::Max,
            );
            if enabled {
                glyph(
                    &body,
                    if index == 2 {
                        "settings"
                    } else if index == 1 && item.loader.is_empty() {
                        "add"
                    } else {
                        "edit"
                    },
                    centered(row.right_center() - vec2(22., 0.), 17.),
                    if hover { MINT } else { MUTED },
                );
            }
            if response.is_some_and(|r| r.clicked()) {
                if index == 2 {
                    return Ok(Some(Action::Java));
                }
                self.picker = Some(picker::Picker::new(ui.ctx(), item, index == 0, lib, false)?);
                ui.ctx().request_repaint();
            }
        }
        body.add_space(12.);
        match &self.report {
            Some(Ok(Some(report))) => dependencies(&mut body, &lib.root, report, &mut self.filter)?,
            Some(Ok(None)) => {
                // 待准备时不展示空的依赖列表，也不允许用不存在的锁文件发起版本切换。
                let info = widgets::slot(&mut body, 42.);
                line(
                    &body,
                    info,
                    tr("首次启动时自动下载游戏文件并准备加载器"),
                    14.,
                    false,
                    MUTED,
                    Align::Center,
                );
            }
            Some(Err(error)) => {
                let field = widgets::slot(&mut body, 38.);
                line(&body, field, error, 14., false, ERROR, Align::Min);
                body.interact(field, body.id().with("component-error"), Sense::hover())
                    .on_hover_text(error);
            }
            None => {
                let progress = widgets::slot(&mut body, 3.);
                widgets::progress(&body, "components", progress, None);
            }
        }
        Ok(None)
    }
}

/// 每行可以复制相对路径或定位文件夹。永远不直接启动下载的 JAR。
fn dependencies(ui: &mut Ui, root: &Path, report: &Report, filter: &mut String) -> Result<()> {
    let header = widgets::slot(ui, 42.);
    let count = report.dependencies.len();
    line(
        ui,
        rect(header.left(), header.top(), 147., 42.),
        &format!("依赖库   {count}"),
        16.,
        true,
        TEXT,
        Align::Min,
    );
    if report.missing > 0 {
        line(
            ui,
            rect(header.left() + 140., header.top(), 125., 42.),
            &format!("缺少 {} 项", report.missing),
            14.,
            false,
            AMBER,
            Align::Min,
        );
    }
    let search = rect(header.right() - 229., header.top() + 4., 229., 34.);
    let changed =
        design::search(ui, search, "dependency-filter", filter, tr("搜索文件或组件")).changed();
    ui.add_space(4.);
    let query = filter.trim().to_ascii_lowercase();
    let matches: Vec<_> = report
        .dependencies
        .iter()
        .filter(|row| {
            query.is_empty()
                || row.path.to_ascii_lowercase().contains(&query)
                || row.owner.to_ascii_lowercase().contains(&query)
        })
        .collect();
    if matches.is_empty() {
        line(
            ui,
            ui.available_rect_before_wrap(),
            tr("没有匹配的依赖库"),
            15.,
            false,
            MUTED,
            Align::Center,
        );
        return Ok(());
    }
    let mut open = None;
    let mut scroll = ScrollArea::vertical()
        .id_salt("component-files")
        .auto_shrink([false, false]);
    if changed {
        scroll = scroll.vertical_scroll_offset(0.);
    }
    // 只为可见行测量文字，避免大型加载器的数百项依赖影响低配设备的滚动。
    scroll.show_rows(ui, 36., matches.len(), |ui, range| {
        for i in range {
            let jar = matches[i];
            let row = widgets::slot(ui, 36.);
            let mut field = row;
            field.max.x -= 36.;
            let r = hit(
                ui,
                field,
                ("copy-coordinate", &jar.path),
                &format!("复制相对路径\n{}", jar.path),
            );
            design::row_highlight(ui, r.id, field, r.hovered() || r.has_focus(), HOVER);
            if r.clicked() {
                ui.ctx().copy_text(jar.path.clone());
            }
            let file = jar.path.rsplit('/').next().unwrap_or_default();
            let color = if jar.found { MUTED } else { AMBER };
            glyph(
                ui,
                if !jar.found {
                    "notice"
                } else if r.hovered() {
                    "copy"
                } else {
                    "cube"
                },
                centered(field.left_center() + vec2(16., 0.), 16.),
                color,
            );
            widgets::path_line(
                ui,
                rect(row.left() + 36., row.top(), row.width() - 187., 36.),
                file,
                14.,
                if jar.found { TEXT } else { AMBER },
            );
            line(
                ui,
                rect(row.right() - 142., row.top(), 99., 36.),
                if jar.found { jar.owner } else { tr("文件缺失") },
                13.,
                false,
                color,
                Align::Max,
            );
            let folder = centered(row.right_center() - vec2(16., 0.), 30.);
            if jar.found
                && btn(
                    ui,
                    folder,
                    "folder",
                    "",
                    &format!("打开 {file} 所在目录"),
                    Tone::Tab,
                )
                .clicked()
            {
                open = Some(&jar.path);
            }
            ui.painter()
                .hline(row.x_range(), row.bottom(), Stroke::new(1.0_f32, DIVIDER));
        }
    });
    // 在点击时重新检查每级目录，避免扫描后用户更换了文件夹或插入了重解析点。
    if let Some(path) = open {
        let file = game::checked_path(root, path, false)?;
        let folder = file.parent().context("无法定位依赖目录。")?;
        let _guard = library::identify_directory(folder)?;
        open::that_detached(folder)?;
    }
    Ok(())
}
