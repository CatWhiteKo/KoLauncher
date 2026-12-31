//! 从现有实例生成独立服务端。Forge 系列只执行校验过的官方安装器，创建成功后由用户自行开服。
use super::*;
use crate::packs::managed::Environment;
use std::io::{Read, Write};

mod online;
mod publish;
pub(super) use publish::destination;
mod review;
mod template;
mod world;

/// 只记录实际显示的创建步骤，不把实例、世界、目录、文件勾选或搜索内容用作动画键。
#[derive(Hash)]
enum CreateStep {
    Picker,
    Scanning,
    Review,
    Installing,
    Unavailable,
}

impl CreateStep {
    fn enter(self, ui: &mut Ui) {
        liquid::page(ui, "server-create-step", self);
    }
}

#[derive(Default)]
pub(super) struct Creator {
    // 本地核心授权绑定库和完整实例身份。复核会临时取走清单，不能依赖清单辨认同名替换。
    origin: Option<(PathBuf, Instance)>,
    // 仅由世界行附带这份快照。新建普通服务端和另一个世界都不继承玩家数据授权。
    world: Option<world::Selection>,
    scanning: Option<Task<review::Plan>>,
    creating: Option<Task<Created>>,
    plan: Option<review::Plan>,
    // 离开工作区时源实例可被模组管理修改。重返时先等待文件任务结束，不在每帧读盘。
    recheck: bool,
    core: Option<Core>,
    destination: Option<PathBuf>,
    // 只在选择父目录或来源变化时计算预计路径，实际发布前再核实磁盘占用。
    preview: Option<PathBuf>,
    // 实例选择与文件审核使用独立的搜索词，切换实例时不把名称误用作模组过滤条件。
    instance_filter: String,
    // 切换来源时借用整块画廊。关闭画廊不会丢弃已核对的文件、核心路径或目录选择。
    choosing: bool,
    filter: String,
    group: usize,
}

/// 自动安装时把已探测的 Java 一起交还开服工作区，避免安装成功后又切回不匹配的全局版本。
pub(super) struct Created {
    pub entry: PathBuf,
    pub runtime: Option<PathBuf>,
}

// 本地代码的信任只对本次选择有效，切换实例时不沿用上一个实例的核心。
#[derive(Clone)]
enum Core {
    Official,
    Jar(PathBuf),
    Template(PathBuf),
}

fn automatic(item: &Instance) -> bool {
    matches!(item.loader.as_str(), "" | "fabric") || forge(item)
}

fn forge(item: &Instance) -> bool {
    matches!(item.loader.as_str(), "forge" | "neoforge")
}

#[cfg(test)]
#[test]
fn server_regression_creator_cancelled_recheck() -> Result<()> {
    // 只在临时库中创建两个同名、同版本的实例，区分它们的只有 UUID 和物理目录身份。
    let temporary = tempfile::tempdir()?;
    let root = temporary.path();
    let folder = root.join("instances/demo");
    let components = library::component_index("1.20.1", "fabric", "0.15.11")?;
    let stage = || -> Result<Instance> {
        fs::create_dir_all(folder.join(".minecraft"))?;
        library::stage_mmc(&folder, "demo", &components)
    };
    let first = stage()?;
    let job = Job::new(&Context::default(), "核对实例模组");
    let mut creator = Creator::default();
    creator.prepare_scan(root, &first);
    creator.plan = Some(review::scan(root.to_owned(), first.clone(), &job)?);
    creator.core = Some(Core::Jar(root.join("local.jar")));

    // 模拟后台已取走清单但复核被取消。原实例手动重扫仍应保留已经选择的核心。
    let plan = creator.plan.take().expect("复核前应有清单");
    job.cancel();
    assert!(plan.recheck(&job).is_err());
    assert!(!creator.source_changed(root, &first));
    creator.prepare_scan(root, &first);
    assert!(matches!(creator.core, Some(Core::Jar(_))));

    // 同一路径重新登记另一实例时，即使没有可供比较的清单，也必须撤销旧的本地核心授权。
    fs::rename(&folder, root.join("previous"))?;
    let replacement = stage()?;
    assert_eq!(first.id, replacement.id);
    assert_ne!(first.uuid, replacement.uuid);
    assert!(creator.source_changed(root, &replacement));
    creator.prepare_scan(root, &replacement);
    assert!(matches!(creator.core, Some(Core::Official)));
    Ok(())
}

/// 候选、已选实例和任务进度沿用同一处风景。画面缓存由场景模块负责，搜索、滚动均不读取实例文件。
fn landscape(ui: &Ui, area: Rect, index: usize, item: &Instance, tools: bool) {
    scene::thumbnail(ui, area, index, true);
    // 封面底部已有暗部遮罩，沿用封面专属前景色，初雪主题下也不反转成深色字。
    let small = area.width() < 235. || area.height() < 110.;
    let inset = if small { 10. } else { 15. };
    // 矮缩图的刷新图标只占用标题右侧，下面的版本行仍可使用完整宽度。
    let width = area.width() - inset * 2.;
    let title_width = if tools && area.height() < 98. {
        area.width() - inset - 40.
    } else {
        width
    };
    let left = area.left() + inset;
    let bottom = area.bottom() - if small { 6. } else { 11. };
    let title_size = if small {
        16.
    } else if area.width() < 345. {
        18.
    } else {
        21.
    };
    let title = rect(
        left,
        bottom - title_size - 28.,
        title_width,
        title_size + 8.,
    );
    let shortened = middle_line(ui, title, item.label(), title_size, true, Color32::WHITE);
    // 只在标题完整且已明确列出当前版本时省略重复信息，避免把 1.21.1 误认成 1.21。
    let loader = if item.loader.is_empty() {
        t("原版", "Vanilla").to_owned()
    } else {
        format!("{} {}", item.loader, item.loader_version)
    };
    let named = !shortened
        && item
            .label()
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '.')
            .any(|part| part == item.version);
    let detail = if named {
        loader
    } else {
        format!("{}  ·  {loader}", item.version)
    };
    middle_line(
        ui,
        rect(left, bottom - 20., width, 20.),
        &detail,
        13.,
        false,
        COVER_MUTED,
    );
}

/// 名称和加载器构建号较长时可悬停查看完整值，路径用于区分同名同版本实例。
fn instance_tip(item: &Instance) -> String {
    format!(
        "{}\nMinecraft {}  {} {}\n{}",
        item.label(),
        item.version,
        item.loader,
        item.loader_version,
        item.path.display()
    )
}

/// 搜索区固定，风景按行虚拟滚动。首次选择与切换使用同一画廊，视口外的封面无需生成。
fn picker(ui: &mut Ui, area: Rect, lib: &Library, id: &str, filter: &mut String) -> Option<String> {
    let head = area.with_max_y(area.top() + 36.);
    let switch = !id.is_empty();
    let space = if switch { 44. } else { 0. };
    let bar = Rect::from_center_size(
        head.center(),
        vec2((head.width() - 8.).min(570. + space), 36.),
    );
    let input = search(
        ui,
        bar.with_max_x(bar.right() - space),
        "server-instance-search",
        filter,
        t("搜索实例、版本或加载器", "Find instance, version or loader"),
    );
    // 原实例仍然有效时，关闭或按 Esc 即回到先前的审核位置，不重新扫描。
    if switch
        && (btn(
            ui,
            centered(bar.right_center() - vec2(17., 0.), 34.),
            "close",
            "",
            t("取消切换", "Cancel switch"),
            Tone::Tab,
        )
        .clicked()
            || (ui.is_enabled()
                && accepts_shortcuts(ui)
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))))
    {
        return Some(id.to_owned());
    }
    let query = filter.trim().to_lowercase();
    // 先按实例库顺序编号再筛选。保留索引和引用，滚动时不为每张封面回查整份实例库。
    let items: Vec<_> = lib
        .instances
        .iter()
        .enumerate()
        // 保留原封面编号，休眠实例须先恢复游戏文件才能作为开服来源。
        .filter(|(_, item)| !item.sleeping())
        .filter(|(_, item)| {
            query.is_empty()
                || [
                    item.label(),
                    &item.id,
                    &item.version,
                    &item.loader,
                    &item.loader_version,
                ]
                .iter()
                .any(|s| s.to_lowercase().contains(&query))
        })
        .collect();
    let grid = area.with_min_y(head.bottom() + if area.height() < 300. { 10. } else { 18. });
    if items.is_empty() {
        line(
            ui,
            grid,
            t("没有匹配的实例", "No matching instances"),
            14.,
            false,
            MUTED,
            Align::Center,
        );
        return None;
    }
    // 只有单个搜索结果且输入框因回车失焦才选中，点击别处或切出窗口都不会误选。
    if ui.is_enabled()
        && items.len() == 1
        && input.lost_focus()
        && ui.input(|i| i.key_pressed(Key::Enter))
    {
        return Some(items[0].1.id.clone());
    }
    // 两到四列按实际宽度调整。仅一张时扩大居中，四张时避免出现三加一的孤行。
    let gap = if grid.width() < 550. { 10. } else { 16. };
    let usable = grid.width() - 10.;
    let mut cols = ((usable / 231.) as usize).clamp(2, 4).min(items.len());
    if items.len() == 4 && cols == 3 {
        cols = 2;
    }
    let rows = items.len().div_ceil(cols);
    let cap = if cols == 1 { 540. } else { 410. };
    let width = ((usable + gap) / cols as f32 - gap).min(cap);
    let height = (width * 0.63).clamp(128., 256.).min(grid.height());
    let total = rows as f32 * (height + gap) - gap;
    let viewport = grid
        .translate(vec2(0., (grid.height() - total).max(0.) * 0.42))
        .with_max_y(grid.bottom());
    let mut body = widgets::pane(ui, viewport, "source-gallery");
    body.spacing_mut().item_spacing.y = gap;
    let mut scroll = ScrollArea::vertical()
        .id_salt(("source-worlds", cols))
        .min_scrolled_height(0.)
        .auto_shrink([false, false]);
    if input.changed() {
        scroll = scroll.vertical_scroll_offset(0.);
    }
    let mut selected = None;
    scroll.show_rows(&mut body, height, rows, |ui, range| {
        for row in range {
            let strip = widgets::slot(ui, height);
            let batch = &items[row * cols..((row + 1) * cols).min(items.len())];
            // 末排按实际数量对齐中心，保留固定列宽，不因筛选结果更少而拉伸图片。
            let start = strip.center().x - (batch.len() as f32 * (width + gap) - gap) * 0.5;
            for (column, &(index, item)) in batch.iter().enumerate() {
                let cover = rect(
                    start + column as f32 * (width + gap),
                    strip.top(),
                    width,
                    height,
                );
                if !ui.is_rect_visible(cover) {
                    continue;
                }
                let current = item.id == id;
                let r = hit(
                    ui,
                    cover,
                    ("source-world", &item.uuid, &item.id),
                    &instance_tip(item),
                );
                r.widget_info(|| {
                    WidgetInfo::selected(
                        WidgetType::SelectableLabel,
                        ui.is_enabled(),
                        current,
                        item.label(),
                    )
                });
                let heat = liquid::ease(ui.ctx(), r.id.with("cover"), r.hovered() || r.has_focus());
                let surface = cover.shrink(liquid::feedback(ui, &r) * 2.);
                landscape(ui, surface, index, item, false);
                // 仅当前项和交互中的封面显示角标，不给每张风景重复叠加按钮或外框。
                if current || heat > 0. {
                    let alpha = if current { 1. } else { heat };
                    let badge = centered(surface.right_top() + vec2(-23., 23.), 30.);
                    ui.painter().rect_filled(
                        badge,
                        CORNER_RADIUS,
                        Color32::from_black_alpha((155. * alpha) as u8),
                    );
                    glyph(
                        ui,
                        if current { "check" } else { "forward" },
                        badge.shrink(6.),
                        Color32::WHITE.gamma_multiply(alpha),
                    );
                    ui.painter().rect_stroke(
                        surface,
                        CORNER_RADIUS,
                        Stroke::new(2_f32, MINT.gamma_multiply(alpha)),
                        StrokeKind::Inside,
                    );
                }
                if r.clicked() {
                    selected = Some(item.id.clone());
                }
            }
        }
    });
    selected
}

/// 扫描与安装过程中保持源实例风景，取消、下载速率和安装阶段仍由工具台的进度组件处理。
fn progress<T>(ui: &mut Ui, area: Rect, current: Option<(usize, &Instance)>, task: &Task<T>) {
    let width = area.width().min(530.);
    let height = (area.height() - 122.).clamp(70., 210.);
    let block = Rect::from_center_size(area.center(), vec2(width, height + 122.));
    if let Some((index, item)) = current {
        landscape(
            ui,
            block.with_max_y(block.top() + height),
            index,
            item,
            false,
        );
    }
    let mut body = widgets::pane(
        ui,
        block.with_min_y(block.bottom() - 108.),
        "server-creation-progress",
    );
    body.spacing_mut().item_spacing.y = 10.;
    working(&mut body, task);
}

impl Creator {
    pub(super) fn from_world(ctx: &Context, lib: &Library, item: Instance, world: saves::ServerWorld) -> Self {
        // 使用全新草稿，不把上次手选的可执行 JAR、模板或输出目录带给新的世界。
        let mut creator = Self::default();
        creator.rescan(ctx, lib, &item);
        creator.world = Some(world::Selection { source: world, players: world::Players::Omit });
        creator
    }

    pub(super) fn world_header(&mut self, ui: &mut Ui, area: Rect) -> bool {
        let idle = self.job().is_none();
        let Some(selection) = &mut self.world else { return false };
        if selection.header(ui, area, idle) {
            // 显式移除存档后回到普通开服，后续切换来源不再带入这份世界。
            self.world = None;
            self.preview = None;
            ui.ctx().request_repaint();
        }
        true
    }

    pub(super) fn revisit(&mut self) {
        self.preview = None;
        self.recheck = self
            .plan
            .as_ref()
            .is_some_and(|plan| !plan.item.loader.is_empty());
    }

    /// 从提交创建到取回结果，安装器或即将登记的 Java 快照都不能被并发回收。
    pub(super) fn uses_java(&self) -> bool {
        self.creating.is_some()
    }

    pub(super) fn job(&self) -> Option<&Job> {
        self.scanning
            .as_ref()
            .map(|task| &task.job)
            .or_else(|| self.creating.as_ref().map(|task| &task.job))
    }

    pub(super) fn uses(&self, id: &str) -> bool {
        self.job().is_some() && self.origin.as_ref().is_some_and(|(_, item)| item.id == id)
    }

    pub(super) fn poll(&mut self) -> Result<Option<Created>> {
        // 预览完成只交还清单；只有原子发布成功后才把真实入口交给外层。
        if let Some(result) = Task::take(&mut self.scanning) {
            let plan = result?;
            self.group = plan.initial_group();
            self.plan = Some(plan);
        }
        let result = Task::take(&mut self.creating);
        if matches!(result, Some(Err(_))) {
            // 安装前或安装期间源文件可能变化。任务失败后不能让下一次点击直接复用旧清单。
            self.revisit();
        }
        result.transpose()
    }

    /// 目录名只负责定位。即使上次扫描失败，也要核对库、物理目录、UUID 和实例配置。
    fn source_changed(&self, root: &Path, item: &Instance) -> bool {
        self.origin
            .as_ref()
            .is_none_or(|(previous_root, previous)| previous_root != root || previous != item)
    }

    /// 手动重扫和自动切换走同一个授权检查，仅原实例可以继续使用已选的本地核心。
    fn prepare_scan(&mut self, root: &Path, item: &Instance) {
        if self.source_changed(root, item) {
            self.origin = Some((root.to_owned(), item.clone()));
            self.preview = None;
            self.core = automatic(item).then_some(Core::Official);
        }
        // 在移交后台前撤下旧清单，取消或失败也不会丢失核对此次来源所需的身份。
        self.recheck = false;
        self.plan = None;
        self.filter.clear();
        self.instance_filter.clear();
    }

    fn rescan(&mut self, ctx: &Context, lib: &Library, item: &Instance) {
        self.prepare_scan(&lib.root, item);
        let root = lib.root.clone();
        let source = item.clone();
        self.scanning = Some(Task::start(
            ctx,
            t("读取实例", "Reading instance"),
            move |job| review::scan(root, source, job),
        ));
        ctx.request_repaint();
    }

    /// 直接点风景即可切换实例。右上角的重读操作单独命中，不会同时打开画廊。
    fn instance(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        lib: &Library,
        index: usize,
        item: &Instance,
    ) -> bool {
        landscape(ui, area, index, item, true);
        // 刷新始终只重读当前实例，无论是否附带世界都不能触发来源切换。
        let refresh = centered(area.right_top() + vec2(-22., 22.), 32.);
        if btn(ui, refresh, "refresh", "", t("重新读取实例", "Rescan instance"), Tone::Glass).clicked() {
            self.rescan(ui.ctx(), lib, item);
            return true;
        }
        // 世界来自实例自己的 saves，不能通过更换实例封面把它挂到另一个游戏或加载器上。
        if self.world.is_some() {
            ui.interact(area.with_max_x(area.right() - 40.), ui.id().with("world-instance"), Sense::hover())
                .on_hover_text(instance_tip(item));
            return false;
        }
        let target = area.with_max_x(area.right() - 40.);
        let tip = format!(
            "{}\n{}",
            t("切换源实例", "Switch source instance"),
            instance_tip(item)
        );
        let switch = hit(ui, target, "switch-source", &tip);
        // 缩略图同样保留画廊标识。最矮布局让它停在名称上方，和右侧的重读操作分开。
        let badge = if area.height() < 98. {
            centered(area.left_top() + vec2(17., 14.), 21.)
        } else {
            centered(area.left_top() + vec2(23., 22.), 30.)
        };
        ui.painter()
            .rect_filled(badge, CORNER_RADIUS, Color32::from_black_alpha(130));
        glyph(
            ui,
            "grid",
            centered(badge.center(), badge.width().min(16.)),
            Color32::WHITE,
        );
        if switch.hovered() || switch.has_focus() {
            ui.painter().rect_stroke(
                area,
                CORNER_RADIUS,
                Stroke::new(1.5_f32, MINT),
                StrokeKind::Inside,
            );
        }
        if switch.clicked() {
            self.choosing = true;
            self.instance_filter.clear();
            ui.ctx().request_repaint();
            return true;
        }
        false
    }

    /// 核心选择与风景共用一条中心轴。仅显示适用于该加载器的来源，图标和标题组成一个点击区域。
    fn source(&mut self, ui: &mut Ui, area: Rect, item: &Instance) {
        if forge(item) {
            // 安装器由实例精确指定，直接展示安装方式，不让用户再选择本地 JAR。
            self.core = Some(Core::Official);
            let tip = t(
                "自动下载并运行官方安装器",
                "Download and run the official installer",
            );
            // 来源停靠在封面下沿。图标底座与风景标题共用左边距，两行字围绕图标中心紧凑对齐。
            let narrow = area.width() < 245.;
            let inset = if narrow { 9. } else { 15. };
            let side = if narrow { 38. } else { 50. };
            let center = area.center().y;
            let socket = centered(pos2(area.left() + inset + side * 0.5, center), side);
            // 安装器标志仍用于识别加载器，玻璃中只保留薄底，不再加一个实心色块。
            ui.painter().rect_filled(socket, CORNER_RADIUS, group_fill(PANEL));
            // 使用程序内嵌的像素铁砧或 NeoForge 标识，沿用图标缓存，不读取本地 JAR。
            let loader = if item.loader == "forge" {
                "loader-forge"
            } else {
                "loader-neoforge"
            };
            glyph(ui, loader, socket.shrink(5.), if glass::active() { TEXT } else { Color32::WHITE });
            // 只按实际字高分配行框，防止宽屏时两行被拉到安装区的上下两端。
            let x = socket.right() + if narrow { 8. } else { 13. };
            let width = area.right() - inset - x;
            line(
                ui,
                rect(x, center - 22., width, 23.),
                t("官方安装器", "Official installer"),
                if narrow { 14. } else { 16. },
                true,
                TEXT,
                Align::Min,
            );
            // 下载符号只说明安装行为，与整条来源共享悬浮提示，不提供可点击的按钮或指针手势。
            let icon = centered(pos2(x + 7., center + 12.), 14.);
            glyph(ui, "download", icon, MINT);
            line(
                ui,
                rect(x + 20., center + 2., width - 20., 20.),
                t("自动下载安装", "Auto-install"),
                13.,
                false,
                MINT,
                Align::Min,
            );
            ui.interact(area, ui.id().with("installer"), Sense::hover())
                .on_hover_text(tip);
            return;
        }
        // 固定选项索引只负责界面映射，真正的下载或发布仍由原有 Core 分支执行。
        let official = if item.loader == "fabric" {
            t(
                "Fabric 启动器 · 首次启动需联网",
                "Fabric · Internet needed on first launch",
            )
        } else {
            t("Mojang 官方服务端", "Official Mojang server")
        };
        let choices = [
            ("download", t("官方", "Official"), official),
            (
                "package",
                "JAR",
                t(
                    "选择可信且版本匹配的服务端 JAR",
                    "Choose a trusted server JAR for this version",
                ),
            ),
            (
                "nested",
                t("模板", "Template"),
                t(
                    "选择可信模板根目录中的启动 JAR，附带运行库",
                    "Pick the launch JAR in a trusted template to include libraries",
                ),
            ),
        ];
        let (active, path) = match &self.core {
            Some(Core::Official) => (Some(0), None),
            Some(Core::Jar(path)) => (Some(1), Some(path.display().to_string())),
            Some(Core::Template(path)) => (Some(2), Some(path.display().to_string())),
            None => (None, None),
        };
        // 在狭窄区域收起标签，操作名称仍通过悬浮提示和当前来源说明提供。
        let first = usize::from(!automatic(item));
        let count = choices.len() - first;
        let compact = area.height() < 85.;
        let slot = (area.width() / count as f32).min(162.);
        let left = area.center().x - slot * count as f32 * 0.5;
        let band = area.with_max_y(area.bottom() - 25.);
        let mut picked = None;
        for (i, (key, label, help)) in choices.iter().copied().enumerate().skip(first) {
            let current = active == Some(i);
            let bounds = rect(
                left + (i - first) as f32 * slot,
                band.top(),
                slot,
                band.height(),
            )
            .shrink2(vec2(2., 0.));
            let tip = match &path {
                Some(file) if current => format!("{help}\n{file}"),
                _ => help.to_owned(),
            };
            let response = hit(ui, bounds, ("core", key), &tip);
            response.widget_info(|| {
                WidgetInfo::selected(WidgetType::RadioButton, ui.is_enabled(), current, label)
            });
            let hover = response.hovered() || response.has_focus();
            if current && glass::active() {
                // 来源按钮沿用玻璃选中态，标题、说明和实际点击范围保持在原来的格子内。
                glass::selected(ui, bounds, 1.);
            } else if current {
                liquid::selection(ui, ui.id().with("core-selection"), bounds, SELECTED);
            } else {
                row_highlight(ui, response.id, bounds, hover, HOVER);
            }
            // 有标题时用世界、箱子和书区分来源，极窄时切回含义更直接的操作图标。
            let named = !compact && slot >= 84.;
            let center = bounds.center() - vec2(0., if named { 11. } else { 0. });
            let icon_size = if glass::active() {
                // 线图无需像素插画的放大空间，矮窗也要留出完整的标签高度。
                if named { 25. } else { 20. }
            } else if named {
                (bounds.height() - 29.).clamp(26., 46.)
            } else {
                23.
            };
            let object = if named && !glass::active() {
                ["world", "chest", "book"][i]
            } else {
                key
            };
            let lift = liquid::ease(ui.ctx(), response.id.with("object"), hover) * 2.;
            glyph(
                ui,
                object,
                centered(center - vec2(0., lift), icon_size),
                if current || hover { MINT } else { MUTED },
            );
            if named {
                let caption = bounds.with_min_y(center.y + icon_size * 0.5 + 1.);
                line(
                    ui,
                    caption,
                    label,
                    14.,
                    current,
                    if current { MINT } else { TEXT },
                    Align::Center,
                );
            }
            if response.clicked() {
                picked = Some(i);
            }
        }
        // 只在选中项下方显示一次路径或联网要求。完整路径悬停可见，极长路径保留首尾。
        let detail = path.as_deref().unwrap_or_else(|| {
            if active.is_some() {
                official
            } else {
                t("选择核心或模板", "Choose JAR or template")
            }
        });
        let caption = area.with_min_y(band.bottom() + 2.);
        let fitted = fit_middle(detail, caption.width() - 8., |text| {
            ui.painter()
                .layout_no_wrap(text.into(), face(13., false), MUTED)
                .size()
                .x
        });
        line(
            ui,
            caption,
            &fitted,
            13.,
            false,
            if active.is_some() { MUTED } else { AMBER },
            Align::Center,
        );
        ui.interact(caption, ui.id().with("core-detail"), Sense::hover())
            .on_hover_text(detail);

        // 取消系统文件对话框不改变来源，再次点选同一来源允许更换已有文件。
        if let Some(index) = picked {
            if index == 0 {
                self.core = Some(Core::Official);
            } else if let Some(path) = rfd::FileDialog::new()
                .set_title(choices[index].2)
                .add_filter("JAR", &["jar"])
                .pick_file()
            {
                self.core = Some(if index == 1 {
                    Core::Jar(path)
                } else {
                    Core::Template(path)
                });
            }
            ui.ctx().request_repaint();
        }
    }

    /// 固定底栏的左侧整行都是目标目录选择器。展示预计生成位置，最终名称仍由无覆盖发布函数分配。
    fn footer(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        tip: &str,
        lib: &Library,
    ) -> Result<bool> {
        ui.painter()
            .hline(area.x_range(), area.top(), Stroke::new(1_f32, DIVIDER));
        let width = if area.width() < 530. { 110. } else { 150. };
        let button = Rect::from_center_size(
            pos2(area.right() - width * 0.5, area.center().y + 2.),
            vec2(width, (area.height() - 12.).min(46.)),
        );
        // 宽屏在操作前汇总实际复制的文件，不把待下载的核心体积计入本地文件合计。
        let mut right = button.left() - 10.;
        if area.width() >= 640.
            && let Some(plan) = self.plan.as_ref().filter(|p| !p.is_empty())
        {
            let (count, bytes) = plan.summary();
            let summary = format!("{count} {}  ·  {}", t("个文件", "files"), size(bytes));
            let span = ui
                .painter()
                .layout_no_wrap(summary.clone(), face(13., false), MUTED)
                .size()
                .x
                .min(200.);
            let bounds = rect(right - span - 6., button.top(), span + 2., button.height());
            line(ui, bounds, &summary, 13., false, MUTED, Align::Max);
            ui.interact(bounds, ui.id().with("copy-summary"), Sense::hover())
                .on_hover_text(t(
                    "只统计已选模组和配置，不含存档及核心",
                    "Selected mods and configs only, excluding world and server core",
                ));
            right = bounds.left() - 10.;
        }
        let folder = area
            .with_max_x(right)
            .shrink2(vec2(0., 4.))
            .translate(vec2(0., 2.));
        let choose = t("选择上级目录", "Choose parent folder");
        // 读取失败后仍显示可重新选择的父目录，不在后续每帧重复尝试失败的磁盘访问。
        if self.preview.is_none()
            && let Some(parent) = self.destination.clone()
        {
            self.preview = Some(parent.clone());
            let target = publish::destination(lib, parent);
            packs::check_local(&target.parent)?;
            self.preview = Some(target.available(&publish::title(item, self.world.as_ref()))?);
        }
        let preview = self.preview.as_ref().map(|path| path.display().to_string());
        let hover = preview
            .as_ref()
            .map_or_else(|| choose.to_owned(), |path| format!("{choose}\n{path}"));
        let response = hit(ui, folder, "creator-destination", &hover);
        row_highlight(
            ui,
            response.id,
            folder,
            response.hovered() || response.has_focus(),
            HOVER,
        );
        glyph(
            ui,
            "folder",
            centered(folder.left_center() + vec2(20., 0.), 19.),
            MINT,
        );
        let path = folder
            .with_min_x(folder.left() + 38.)
            .with_max_x(folder.right() - 6.);
        middle_line(
            ui,
            path,
            preview.as_deref().unwrap_or(choose),
            14.,
            false,
            if preview.is_some() { TEXT } else { MINT },
        );
        if response.clicked()
            && let Some(path) = rfd::FileDialog::new().set_title(choose).pick_folder()
        {
            self.destination = Some(path);
            self.preview = None;
        }
        // 禁用状态仍显示具体缺项的悬浮提示，不额外增加说明行。
        let missing = if self.core.is_none() {
            Some(t(
                "请先选择匹配的核心或模板",
                "Choose a matching JAR or template first",
            ))
        } else if self.destination.is_none() {
            Some(choose)
        } else {
            None
        };
        let mut action = widgets::pane(ui, button, "creator-action");
        if missing.is_some() {
            action.disable();
        }
        let label = if forge(item) {
            t("安装", "Install")
        } else {
            t("创建", "Create")
        };
        Ok(btn(&action, button, "add", label, tip, Tone::Primary)
            .on_disabled_hover_text(missing.unwrap_or(tip))
            .clicked())
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        lib: &Library,
        busy: bool,
        java: crate::app::ServerJava,
    ) -> Result<()> {
        // 外层只负责标题和返回。先占用完整工作区，让滚动区和底部操作区拥有各自的剪裁边界。
        let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        // 提前返回的进度和空状态也使用这块正文面板，避免不同 UI 身份把一次切换拆成两个槽位。
        let mut pane = widgets::pane(ui, area, "create-server");
        let ui = &mut pane;
        // 每帧只定位一次当前来源，画廊、审核和安装进度都使用筛选之前的同一序号。
        let current = self.origin.as_ref().and_then(|(_, source)| {
            lib.instances
                .iter()
                .enumerate()
                .find(|(_, item)| item.id == source.id && !item.sleeping())
        });
        if let Some(task) = &self.scanning {
            CreateStep::Scanning.enter(ui);
            progress(ui, area, current, task);
            return Ok(());
        }
        if let Some(task) = &self.creating {
            CreateStep::Installing.enter(ui);
            progress(ui, area, current, task);
            return Ok(());
        }
        // 即使同名实例已经补回，也要求用户从新的世界列表重新选择，不能悄悄变成无存档创建。
        if self.world.is_some() && current.is_none_or(|(_, item)| self.source_changed(&lib.root, item)) {
            CreateStep::Unavailable.enter(ui);
            line(ui, area, t("实例已变化，请重新选择世界", "Instance changed. Select the world again."),
                14., false, AMBER, Align::Center);
            return Ok(());
        }
        if current.is_none() {
            // 来源消失或休眠时一并解除授权，保留用户选择的上级目录，不再保留旧服的预计路径。
            self.plan = None;
            self.origin = None;
            self.core = None;
            self.preview = None;
            self.recheck = false;
            self.choosing = false;
        }
        if lib.instances.iter().all(Instance::sleeping) {
            CreateStep::Unavailable.enter(ui);
            self.instance_filter.clear();
            glyph(
                ui,
                "world",
                centered(area.center() - vec2(0., 22.), 68.),
                Color32::WHITE,
            );
            line(
                ui,
                area.translate(vec2(0., 34.)),
                t("实例库中没有可用实例", "No instances available"),
                15.,
                false,
                MUTED,
                Align::Center,
            );
            return Ok(());
        }
        // 回收已移走文件但配置写回失败时，设置页的后台任务可能已经结束，仍须等待事务收尾。
        let busy = busy || lib.java_removal_pending();
        if busy {
            ui.disable();
        }
        if current.is_none() || self.choosing {
            CreateStep::Picker.enter(ui);
            // 只有明确改选其它实例才触发后台扫描；点回当前封面或关闭选择器保持原有审核结果。
            let selected = current.map_or("", |(_, item)| item.id.as_str());
            if let Some(id) = picker(ui, area, lib, selected, &mut self.instance_filter) {
                self.choosing = false;
                self.instance_filter.clear();
                if id != selected
                    && let Some(source) = lib.instance(&id)
                {
                    self.rescan(ui.ctx(), lib, source);
                }
                ui.ctx().request_repaint();
            }
            return Ok(());
        }
        let (index, item) = current.context("源实例已变化，请重新选择。")?;
        // 同名目录被替换时废弃旧审核结果与本地文件授权；只改模组则保留核心和目标目录。
        let switched = self.source_changed(&lib.root, item);
        if switched || (self.recheck && self.plan.is_some()) {
            // 等待源实例、重新核对和后台扫描属于同一步，任务接管时不重复淡入。
            CreateStep::Scanning.enter(ui);
            // 其他文件任务占用工作区时等到解除互斥再扫描，也不允许继续使用过期清单。
            if busy {
                line(
                    ui,
                    area,
                    t("等待实例可用", "Waiting for the instance"),
                    14.,
                    false,
                    MUTED,
                    Align::Center,
                );
            } else if switched {
                self.rescan(ui.ctx(), lib, item);
            } else if let Some(plan) = self.plan.take() {
                // 复核期间移走清单，取消或读取失败时只允许手动重扫，不会回退到旧授权。
                self.recheck = false;
                self.filter.clear();
                self.scanning = Some(Task::start(
                    ui.ctx(),
                    t("核对实例模组", "Checking instance mods"),
                    move |job| plan.recheck(job),
                ));
                ui.ctx().request_repaint();
            }
            return Ok(());
        }
        // 来源选择、审核清单和底栏是同一页；重试提示、分组和布局变化均不另起过渡。
        CreateStep::Review.enter(ui);
        let review = self.plan.as_ref().is_some_and(|plan| !plan.is_empty());
        let bar = if area.height() < 340. { 48. } else { 62. };
        let body = area.with_max_y(area.bottom() - bar - 6.);
        let split = review && body.width() >= 800.;
        // 矮窗把缩略风景和来源并排。最小高度 235 时，底栏留 54，顶部留 76，审核区仍有 97。
        let horizontal = review && !split && (body.height() < 365. || body.width() >= 570.);
        let setup = if split {
            body.with_max_x(body.left() + (body.width() * 0.38).clamp(302., 450.))
        } else if horizontal {
            body.with_max_y(body.top() + (body.height() * 0.36).clamp(76., 164.))
        } else if review {
            body.with_max_y(body.top() + (body.height() * 0.52).clamp(202., 312.))
        } else {
            // 没有待审核文件的原版实例使用居中的宽幅风景，保留完整的来源和目标目录选择。
            Rect::from_center_size(
                body.center(),
                vec2(body.width().min(730.), body.height().min(440.)),
            )
        };
        let (cover, choices) = if horizontal {
            // 窄窗沿用原来分给审核区的高度，将风景和来源在同一底板上左右拼合。
            let cut = setup.left() + (setup.width() - 8.) * 0.51;
            (setup.with_max_x(cut), setup.with_min_x(cut))
        } else {
            // 单一安装器只需容纳图标和两行信息，其他核心保留图形选项与文件路径的独立空间。
            let core_height = if forge(item) {
                80.
            } else {
                (setup.height() * 0.39).clamp(80., 128.)
            };
            let cover_height = (setup.height() - core_height).min(setup.width() * 0.72);
            let cover = setup.with_max_y(setup.top() + cover_height);
            let choices = setup
                .with_min_y(cover.bottom())
                .with_max_y(cover.bottom() + core_height);
            (cover, choices)
        };
        // 保留能识别源实例的缩略图，来源区只轻微区分层次，不覆盖外层玻璃的光影。
        ui.painter()
            .rect_filled(cover.union(choices), CORNER_RADIUS, group_fill(SURFACE));
        if self.instance(ui, cover, lib, index, item) {
            return Ok(());
        }
        if self.plan.is_none() {
            // 扫描取消或失败时封面仍可切换、重读，不提交未经核对的任务。
            line(
                ui,
                choices,
                t("重新读取实例以继续", "Rescan to continue"),
                14.,
                false,
                MUTED,
                Align::Center,
            );
            return Ok(());
        }
        // 自动安装只有悬浮说明。多来源的选中底色向内收进，保持与圆角边缘的间距。
        let options = if forge(item) {
            choices
        } else {
            choices.shrink2(vec2(6., 5.))
        };
        self.source(ui, options, item);
        if review {
            // 审核清单独立剪裁，滚动不移动来源和底栏，也不占用它们的点击区域。
            let files = if split {
                body.with_min_x(setup.right() + 24.)
            } else {
                body.with_min_y(setup.bottom() + 8.)
            };
            let mut list = widgets::pane(ui, files, "server-review");
            if let Some(plan) = &mut self.plan {
                plan.show(&mut list, &mut self.group, &mut self.filter)?;
            }
        }
        let tip = if forge(item) {
            t("下载并安装独立服务端", "Download and install server")
        } else {
            t("创建独立服务端", "Create a standalone server")
        };
        let footer = area.with_min_y(area.bottom() - bar);
        if self.footer(ui, footer, item, tip, lib)? {
            // 在读取源实例和全局偏好、启动后台安装之前再次核对，避免固化即将失效的 Java。
            lib.ensure_server_java_idle()?;
            let plan = self.plan.as_ref().context("请先重新读取实例。")?;
            let core = self.core.clone().context("请选择核心来源。")?;
            let parent = self.destination.clone().context("请选择上级目录。")?;
            if self.world.is_some() {
                // 独立副本不能嵌入已有服务端或自动备份区，避免下次停服把整个新服再归档进去。
                let chosen = PathBuf::from(crate::java::path_key(&parent));
                let nested = lib.servers().iter().filter_map(|server| server_root(&server.entry).ok())
                    .any(|folder| chosen.starts_with(crate::java::path_key(folder)));
                ensure!(
                    !nested && !chosen.starts_with(crate::java::path_key(&lib.root.join("server-backups"))),
                    "{}", t("请选择现有服务端和备份库之外的目录。", "Choose a folder outside existing servers and backups.")
                );
            }
            let target = publish::destination(lib, parent);
            let selected = plan.selected();
            let world = self.world.clone();
            let root = lib.root.clone();
            let source = item.clone();
            // 仅检查当前源实例和全局运行时，不让上一个服务端的独立 Java 影响新服。
            // 安装器仍会核验版本和架构，实例脚本与自定义 JVM 参数不会传入。
            let source_java = lib.choice(&item.id).map(Path::to_owned);
            let preferred = source_java
                .iter()
                .cloned()
                .chain(lib.choice("").map(Path::to_owned))
                .collect();
            let job = Job::with_download_settings(
                ui.ctx(),
                tip,
                lib.download_limits(),
                lib.download_sources(),
            );
            // 仅对包含多个下载阶段的自动安装记录实时文件进度，任务结束即释放，不写入日志文件。
            if forge(item) {
                job.record_install();
            }
            self.creating = Some(Task::spawn(job, move |job| {
                let mut created = publish::create(
                    &root,
                    &source,
                    &core,
                    &target,
                    selected,
                    world.as_ref(),
                    |metadata, job| java.resolve(preferred, metadata, job),
                    job,
                )?;
                // 原版和 Fabric 无安装器探测步骤，仅保留源实例显式指定的运行时，未指定则继续跟随全局。
                if created.runtime.is_none() {
                    created.runtime = source_java;
                }
                Ok(created)
            }));
        }
        Ok(())
    }
}
