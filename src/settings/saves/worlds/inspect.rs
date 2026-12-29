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
    // 扫描未能确认原世界时保留整个窗口，但不允许读取或提交到同路径的新世界。
    conflict: bool,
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
            conflict: false,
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

    /// 即使切到地图、统计页或目录发生冲突，未落盘的方块仍属于这个窗口。
    pub(super) fn pending_blocks(&self) -> bool {
        self.editor.pending_blocks()
    }

    /// 两个世界列表都以原实例和原世界的物理身份认领扫描结果，绝不按行号、名称或路径换绑草稿。
    pub(super) fn reconcile<'a>(
        &mut self,
        worlds: impl IntoIterator<Item = (&'a Instance, &'a World)>,
    ) {
        let found = worlds.into_iter().find(|(item, world)| {
            self.item.id == item.id
                && self.item.same_directory(item)
                && self.dir == world.dir
                && self.identity == world.identity
                && world.error.is_none()
        });
        self.conflict = found.is_none();
        if let Some((_, world)) = found {
            self.title.clone_from(&world.title);
        }
        // 旧预览不能继续提交，旧统计也不能回填；草稿、选区、镜头和撤销历史仍属于原窗口。
        self.editor.refresh_world(&mut self.map);
        self.stats = Box::default();
        self.errors = Default::default();
    }

    /// 冲突时的重试交给所属列表重新扫描，不能仅清除报错或在窗口内接受新的目录身份。
    pub(super) fn display(
        active: &mut Option<Self>,
        ctx: &Context,
        busy: bool,
        edits: &mut Edits,
    ) -> bool {
        let Some(this) = active.as_mut() else {
            return false;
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
        let mut refresh = false;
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
                if this.writing() || this.conflict {
                    nav.disable();
                }
                if let Some(tab) = widgets::tab_strip(&mut nav, tabs, &entries, this.tab) {
                    this.editor.change_page(&this.map, tab == 2);
                    this.tab = tab;
                }
                // 投影切换仅属于编辑器。小窗口先省略实例名，再把导航标签压缩到图标。
                let mut end = control.left() - 10.;
                if this.tab == 2 && !this.conflict {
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
                let issue = if this.conflict {
                    Some(if en {
                        "The original world was moved, replaced or cannot be read. Edits are kept in this window. Restore the original world and refresh."
                    } else {
                        "原世界已移走、被替换或无法读取。当前编辑仍保留在窗口内，请恢复原世界后刷新。"
                    })
                } else {
                    this.errors[origin].as_deref()
                };
                if let Some(message) = issue {
                    let mut retry = false;
                    ui.vertical_centered(|ui| {
                        ui.add_space((body.height() * 0.32).max(4.));
                        ui.add(
                            Label::new(RichText::new(message).color(AMBER))
                                .wrap()
                                .selectable(true),
                        );
                        if this.conflict && busy {
                            ui.spinner();
                        } else {
                            retry = crate::design::icon(ui, "refresh", tr("刷新")).clicked();
                        }
                    });
                    if retry && this.conflict {
                        refresh = true;
                    } else if retry {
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
            && (close
                || (modal.should_close()
                    && (this.conflict || this.tab != 2 || !this.editor.dismiss_tool())))
        {
            this.editor.leave_3d();
            if this.pending_blocks() {
                this.confirm_discard = true;
                ctx.request_repaint();
            } else {
                *active = None;
            }
        }
        refresh
    }
}

/// 列表读取失败、同名替换都不能销毁或换绑原窗口；恢复原目录并重新扫描后才解除冲突。
#[cfg(test)]
#[test]
fn refresh_keeps_inspector_bound_to_original_world() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let instance = temp.path().join("instances/demo");
    let dir = instance.join(".minecraft/saves/Test");
    fs::create_dir_all(&dir)?;
    let item = crate::library::stage_mmc(
        &instance,
        "demo",
        &crate::library::component_index("1.21.1", "", "")?,
    )?;
    let level = b"\x0a\0\0\x0a\0\x04Data\0\0";
    fs::write(dir.join("level.dat"), level)?;
    let job = Job::new(&Context::default(), "刷新世界");
    let mut list = Worlds::default();
    list.receive_scan(&item, scan(&item, &job));
    let identity = list.rows[0].identity;
    list.inspector = Some(Inspector::edit(&item, &list.rows[0]));
    list.receive_scan(&item, Err(anyhow::anyhow!("模拟扫描失败")));
    assert!(list.rows.is_empty() && list.inspector.as_ref().unwrap().conflict);
    let moved = temp.path().join("Original");
    fs::rename(&dir, &moved)?;
    fs::create_dir(&dir)?;
    fs::write(dir.join("level.dat"), level)?;
    list.receive_scan(&item, scan(&item, &job));
    let inspector = list.inspector.as_ref().unwrap();
    assert!(inspector.conflict && inspector.identity == identity);
    fs::rename(&dir, temp.path().join("Replacement"))?;
    fs::rename(moved, &dir)?;
    fs::write(dir.join("level.dat"), b"invalid")?;
    list.receive_scan(&item, scan(&item, &job));
    assert!(list.inspector.as_ref().unwrap().conflict);
    fs::write(dir.join("level.dat"), level)?;
    list.receive_scan(&item, scan(&item, &job));
    let inspector = list.inspector.as_ref().unwrap();
    assert!(list.scan_error.is_none() && !inspector.conflict);
    assert!(inspector.identity == identity && inspector.tab == 2);
    Ok(())
}
