//! 全局世界库与实例世界页共用同一扇窗口。地图和编辑器共享相机，但实际改动只能在专门的预览后提交。
use super::*;
use crate::design::{OUTLINE, SURFACE, middle_line};

pub(super) struct Inspector {
    item: Instance,
    dir: PathBuf,
    identity: crate::library::DirectoryId,
    title: String,
    tab: usize,
    map: Box<map::Panel>,
    stats: Box<stats::Panel>,
    editor: Box<map::Editor>,
    confirm_discard: bool,
    // 预览和编辑器共用地图错误，统计仍能独立打开。
    errors: [Option<String>; 2],
}

impl Inspector {
    pub(super) fn new(item: &Instance, world: &World, stats: bool) -> Self {
        Self {
            item: item.clone(),
            dir: world.dir.clone(),
            identity: world.identity,
            title: world.title.clone(),
            tab: usize::from(stats),
            map: Box::default(),
            stats: Box::default(),
            editor: Box::default(),
            confirm_discard: false,
            errors: Default::default(),
        }
    }

    pub(super) fn edit(item: &Instance, world: &World) -> Self {
        Self {
            tab: 2,
            ..Self::new(item, world, false)
        }
    }

    pub(super) fn writing(&self) -> bool {
        self.editor.writing()
    }

    pub(super) fn display(
        active: &mut Option<Self>,
        ctx: &Context,
        busy: bool,
        edits: &mut Edits,
    ) -> Result<()> {
        let Some(this) = active.as_mut() else {
            return Ok(());
        };
        // 写入一旦开始就把结果交给本窗口，避免切换标签后仍展示编辑前的旧地形。
        this.editor.poll(ctx, &mut this.map);
        let en = crate::locale::english();
        let screen = ctx.content_rect();
        // 预留遮罩边缘和内边距，地图只响应正文内的拖动，统计独立管理滚动位置。
        let margin = if screen.width() < 820. || screen.height() < 580. {
            42.
        } else {
            72.
        };
        let size = vec2(
            (screen.width() - margin).clamp(240., 1260.),
            (screen.height() - margin).clamp(180., 840.),
        );
        let mut close = false;
        let modal = Modal::new(Id::new(("world-inspector", &this.item.uuid, &this.dir)))
            .frame(
                Frame::new()
                    .fill(SURFACE)
                    .inner_margin(16)
                    .corner_radius(CORNER_RADIUS)
                    .stroke(Stroke::new(1_f32, OUTLINE)),
            )
            .show(ctx, |ui| {
                ui.set_width(size.x);
                ui.spacing_mut().item_spacing.y = 8.;
                let (header, _) = ui.allocate_exact_size(vec2(size.x, 36.), Sense::hover());
                let control = centered(header.right_center() - vec2(17., 0.), 34.);
                close = widgets::tool(ui, control, "close", tr("关闭"), Tone::Tab, !this.writing());
                let entries = [
                    ("world-map", if en { "Map" } else { "地图预览" }),
                    ("world-stats", if en { "Statistics" } else { "世界统计" }),
                    ("world-edit", if en { "Editor" } else { "世界编辑器" }),
                ];
                // 标题先让出宽度，超窄窗自动改成纯图标标签。
                let tabs = rect(
                    header.left(),
                    header.top(),
                    (header.width() * 0.57).min(382.),
                    header.height(),
                );
                let mut nav = widgets::pane(ui, tabs, "world-pages");
                if this.writing() {
                    nav.disable();
                }
                if let Some(tab) = widgets::tab_strip(&mut nav, tabs, &entries, this.tab) {
                    this.editor.change_page(&this.map, tab == 2);
                    this.tab = tab;
                }
                // 投影切换仅属于编辑器。小窗口先省略实例名，再把导航标签压缩到图标。
                let mut end = control.left() - 10.;
                if this.tab == 2 {
                    let width = (end - tabs.right() - 8.).clamp(0., 151.);
                    let projection = rect(end - width, header.top(), width, header.height());
                    this.editor.views(ui, projection, &mut this.map);
                    end = projection.left() - 10.;
                }
                let title_area = header.with_min_x(tabs.right() + 8.).with_max_x(end);
                let title = format!("{}   ·   {}", this.item.label(), this.title);
                if title_area.width() > 64. {
                    middle_line(ui, title_area, &title, 15., true, TEXT);
                    ui.interact(title_area, ui.id().with("world-name"), Sense::hover())
                        .on_hover_text(format!(
                            "{title}
{}",
                            this.dir.display()
                        ));
                }
                let (body, _) = ui.allocate_exact_size(vec2(size.x, size.y - 44.), Sense::hover());
                let mut pane = widgets::pane(ui, body, ("details", this.tab));
                let ui = &mut pane;
                let origin = usize::from(this.tab == 1);
                if let Some(message) = this.errors[origin].as_deref() {
                    let mut retry = false;
                    ui.vertical_centered(|ui| {
                        ui.add_space((body.height() * 0.32).max(4.));
                        ui.add(
                            Label::new(RichText::new(message).color(AMBER))
                                .wrap()
                                .selectable(true),
                        );
                        retry = crate::design::icon(ui, "refresh", tr("刷新")).clicked();
                    });
                    if retry {
                        if origin == 0 {
                            this.editor.invalidate();
                            this.map = Box::default();
                        } else {
                            this.stats = Box::default();
                        }
                        this.errors[origin] = None;
                    }
                    return;
                }
                let result = match this.tab {
                    0 => this
                        .map
                        .show(ui, &this.item, &this.dir, this.identity, None),
                    1 => this.stats.show(ui, &this.item, &this.dir, this.identity),
                    _ => this.editor.show(
                        ui,
                        &mut this.map,
                        &this.item,
                        &this.dir,
                        this.identity,
                        busy,
                        edits,
                    ),
                };
                if let Err(error) = result {
                    eprintln!("读取世界预览失败，{}，{error:#}", this.dir.display());
                    this.errors[origin] = Some(format!("{error:#}"));
                    ctx.request_repaint();
                }
            });
        // 关闭时保护临时笔划。切去统计或地图页再关窗口也必须处理同一个草稿。
        if this.confirm_discard {
            let mut discard = false;
            let mut keep = false;
            let prompt = Modal::new(Id::new("discard-voxel-draft")).show(ctx, |ui| {
                let width = (screen.width() - 56.).clamp(190., 348.);
                ui.set_width(width);
                ui.add_space(5.);
                ui.heading(if en {
                    "Discard block edits?"
                } else {
                    "放弃这次方块编辑？"
                });
                ui.add_space(8.);
                let (actions, _) = ui.allocate_exact_size(vec2(width, 36.), Sense::hover());
                keep = btn(
                    ui,
                    actions.with_max_x(actions.center().x - 4.),
                    "back",
                    if en { "Keep editing" } else { "继续编辑" },
                    "",
                    Tone::Primary,
                )
                .clicked();
                discard = btn(
                    ui,
                    actions.with_min_x(actions.center().x + 4.),
                    "trash",
                    if en { "Discard" } else { "放弃草稿" },
                    "",
                    Tone::Plain,
                )
                .clicked();
            });
            if discard {
                *active = None;
            } else if keep || prompt.should_close() {
                this.confirm_discard = false;
                this.tab = 2;
            }
        } else if !this.writing()
            && (close || (modal.should_close() && (this.tab != 2 || !this.editor.dismiss_tool())))
        {
            this.editor.leave_3d();
            if this.editor.pending_blocks() {
                this.confirm_discard = true;
                ctx.request_repaint();
            } else {
                *active = None;
            }
        }
        Ok(())
    }
}
