//! 蓝图工具与框选共用两个角点，与拆放共用逐格草稿。蓝图本身没有任何写世界的入口。
use super::*;
use blocks::{Blueprint, Pattern, Transform};
use store::Library;

mod blocks;
#[cfg(test)]
mod checks;
mod controls;
mod store;

#[derive(Default)]
enum Page {
    #[default]
    Browse,
    Capture,
    Place(Placement),
}

struct Placement {
    pattern: Arc<Pattern>,
    transform: Transform,
    anchor: Option<[i32; 3]>,
    replace: bool,
    // 缩略图和俯视图复用同一份顶部投影；切片只缓存上一次查看的相对高度。
    top: TextureHandle,
    slice: Option<(i32, TextureHandle)>,
}

impl Placement {
    fn new(ctx: &Context, source: &Arc<Blueprint>) -> Self {
        let transform = Transform::default();
        let pattern = Arc::new(source.orient(transform));
        let top = ctx.load_texture("蓝图俯视", pattern.image(None), TextureOptions::NEAREST);
        Self {
            pattern,
            transform,
            anchor: None,
            replace: false,
            top,
            slice: None,
        }
    }

    fn turn(&mut self, transform: Transform) {
        // 变换总是从不可变原件重新计算，四次旋转后不会累积偏移，也不改写库里的建筑。
        self.pattern = Arc::new(self.pattern.source.orient(transform));
        self.transform = transform;
        self.top
            .set(self.pattern.image(None), TextureOptions::NEAREST);
        self.slice = None;
    }
}

enum RowEdit {
    Rename(usize, String, bool),
    Remove(usize),
}

/// 所有通过的放置和草稿复核都有不可变计划。只有版本号与计划引用同时匹配，才允许提交。
struct Ready {
    version: u64,
    plan: Arc<region::Plan>,
    overwritten: usize,
    // 首次交付时自动将建筑放入视野。之后用户自行平移、缩放和切片，不再抢回镜头。
    focus: Option<Selection>,
}

enum Outcome {
    Loaded(Library),
    Captured(Library),
    Reviewed(Ready),
}

#[derive(Default)]
pub(super) struct Shelf {
    page: Page,
    library: Option<Library>,
    task: Option<Task<Outcome>>,
    ready: Option<Ready>,
    query: String,
    name: String,
    edit: Option<RowEdit>,
}

fn root() -> Result<PathBuf> {
    // 数据位置与当前启动器相同，不随快捷方式、实例目录、世界路径或运行工作目录改变。
    crate::game::checked_path(&io::launcher_dir()?, "data", true)
}

impl Shelf {
    fn reload(&mut self, ctx: &Context) {
        // 用户要求重新读取后，旧列表不再代表磁盘内容。损坏或取消时只允许重试，不从旧库继续放置。
        self.library = None;
        self.edit = None;
        self.task = Some(Task::start(
            ctx,
            t("读取蓝图库", "Loading blueprints"),
            |job| Ok(Outcome::Loaded(Library::load(&root()?, job)?)),
        ));
    }

    fn manage(&mut self, ctx: &Context, edit: RowEdit) -> Result<()> {
        let mut library = self
            .library
            .clone()
            .context(t("蓝图库未载入。", "Library not loaded."))?;
        // 列表索引只在当前快照中有意义，持久化时还会核对整个文件原文，不能按名称覆盖另一项。
        match edit {
            RowEdit::Rename(index, name, _) => library.rename(index, name.trim().to_owned())?,
            RowEdit::Remove(index) => {
                ensure!(
                    index < library.entries.len(),
                    t("蓝图已变化。", "Blueprint changed.")
                );
                library.entries.remove(index);
            }
        }
        self.task = Some(Task::start(
            ctx,
            t("更新蓝图库", "Updating blueprints"),
            move |job| Ok(Outcome::Loaded(library.save(&root()?, job)?)),
        ));
        Ok(())
    }

    fn place(&mut self, ctx: &Context, entry: &Arc<Blueprint>) {
        self.edit = None;
        self.page = Page::Place(Placement::new(ctx, entry));
    }
}

impl Editor {
    pub(super) fn open_blueprints(&mut self, ctx: &Context) {
        // 单格工具先完成当前笔划，再切到已有的三维框选工具。俯视图沿用地图上已经画出的范围。
        self.select_box_tool();
        self.invalidate();
        self.sample = None;
        self.dragging = false;
        self.tool = Tool::Select;
        let mut shelf = Shelf::default();
        if self.corners.is_some() && !self.pending_blocks() {
            shelf.page = Page::Capture;
        }
        shelf.reload(ctx);
        self.blueprints = Some(shelf);
        ctx.request_repaint();
    }

    pub(super) fn blueprint_job(&self) -> Option<&Job> {
        self.blueprints
            .as_ref()?
            .task
            .as_ref()
            .map(|task| &task.job)
    }

    pub(super) fn placing(&self) -> bool {
        matches!(
            self.blueprints.as_ref().map(|shelf| &shelf.page),
            Some(Page::Place(_))
        )
    }

    pub(super) fn placement_bounds(&self, at: Option<[i32; 3]>) -> Option<Selection> {
        let Page::Place(place) = &self.blueprints.as_ref()?.page else {
            return None;
        };
        Some(place.pattern.bounds(at.or(place.anchor)?))
    }

    pub(super) fn set_anchor(&mut self, point: [i32; 3]) {
        // 选择落点只影响临时蓝图；不能顺手把此前的框选改成建筑的包围盒。
        self.invalidate();
        if let Some(Shelf {
            page: Page::Place(place),
            ..
        }) = &mut self.blueprints
        {
            place.anchor = Some(point);
        }
    }

    pub(super) fn placement_image(&mut self, ctx: &Context) -> Option<TextureId> {
        let Page::Place(place) = &mut self.blueprints.as_mut()?.page else {
            return None;
        };
        let Some(level) = self.layer else {
            return Some(place.top.id());
        };
        let offset = level - place.anchor?[1];
        if place
            .slice
            .as_ref()
            .is_none_or(|(height, _)| *height != offset)
        {
            let image = place.pattern.image(Some(offset));
            place.slice = Some((
                offset,
                ctx.load_texture("蓝图切片", image, TextureOptions::NEAREST),
            ));
        }
        place.slice.as_ref().map(|(_, texture)| texture.id())
    }

    pub(super) fn frame_blueprint(&mut self, map: &mut Panel, viewport: Rect) {
        let area = viewport.with_min_y(viewport.top() + 39.);
        if !area.is_positive() || !self.blueprint_preview() {
            return;
        }
        let Some(bounds) = self
            .blueprints
            .as_mut()
            .and_then(|shelf| shelf.ready.as_mut())
            .and_then(|ready| ready.focus.take())
        else {
            return;
        };
        // 三维剖面可能恰好切掉刚沿上表面放置的建筑；俯视切片在范围内时仍按用户选定的高度查看。
        if self.layer.is_some_and(|level| {
            level < bounds.min[1]
                || level > bounds.max[1]
                || self.three_d() && level < bounds.max[1]
        }) {
            self.layer = None;
        }
        if self.three_d() {
            self.frame_3d(bounds, area);
        } else {
            canvas::fit(&mut map.camera, area, bounds);
        }
    }

    pub(super) fn blueprint_preview(&self) -> bool {
        self.blueprints
            .as_ref()
            .is_some_and(|shelf| shelf.ready.is_some())
            && self.preview.is_some()
    }

    pub(super) fn matches_blueprint(&self, plan: &region::Plan) -> bool {
        self.blueprints
            .as_ref()
            .and_then(|shelf| shelf.ready.as_ref())
            .is_some_and(|ready| {
                ready.version == self.space.draft.version && std::ptr::eq(ready.plan.as_ref(), plan)
            })
    }

    pub(super) fn invalidate_blueprint(&mut self) {
        if let Some(shelf) = self.blueprints.as_mut() {
            shelf.ready = None;
        }
    }

    pub(super) fn select_blueprint_area(&mut self) {
        // 在空库或浏览列表时直接框选，自动呈现角点和名称输入，不再要求另点一次收录页签。
        if !self.pending_blocks()
            && let Some(shelf) = self.blueprints.as_mut()
            && matches!(shelf.page, Page::Browse)
            && shelf.edit.is_none()
        {
            shelf.page = Page::Capture;
        }
    }

    pub(super) fn blueprint_written(&mut self) {
        // 只有真实事务成功才取消落点，回到可撤销的列表。失败时保留变换和输入以便重新核对。
        if let Some(shelf) = &mut self.blueprints {
            shelf.page = Page::Browse;
            self.corners = None;
        }
    }

    pub(super) fn dismiss_blueprints(&mut self) -> bool {
        let Some(shelf) = &mut self.blueprints else {
            return false;
        };
        // Esc 按当前层级返回。已进入原子发布的蓝图库操作等待收尾，绝不假报取消成功。
        if let Some(task) = &shelf.task {
            task.job.cancel();
        } else if self.preview.is_some() {
            self.invalidate();
        } else if shelf.edit.take().is_some() {
            self.error = None;
        } else if matches!(shelf.page, Page::Place(_)) {
            shelf.page = Page::Browse;
            self.invalidate();
        } else {
            self.blueprints = None;
            self.invalidate();
        }
        true
    }

    pub(super) fn poll_blueprints(&mut self, ctx: &Context, map: &Panel) {
        let Some(shelf) = &mut self.blueprints else {
            return;
        };
        let cancelled = shelf.task.as_ref().is_some_and(|task| task.job.cancelled());
        let Some(result) = Task::take(&mut shelf.task) else {
            return;
        };
        if cancelled {
            return;
        }
        match result {
            Ok(Outcome::Loaded(library)) => {
                shelf.library = Some(library);
                shelf.edit = None;
            }
            Ok(Outcome::Captured(library)) => {
                // 新项排在首位。直接显示真实材料、排除计数和方向，不自动把源位置当作目标。
                if let Some(first) = library.entries.first() {
                    shelf.place(ctx, first);
                }
                shelf.library = Some(library);
                shelf.name.clear();
                shelf.query.clear();
                self.tool = Tool::Select;
            }
            Ok(Outcome::Reviewed(ready)) => {
                // 过期结果只能丢弃。界面切换期间即使目录同名，也必须属于最初的物理世界和实例。
                if self.space.draft.version != ready.version || !bound_to(map, &ready.plan) {
                    self.error = Some(
                        t(
                            "世界或草稿已变化，请重新预览。",
                            "World or draft changed. Preview again.",
                        )
                        .into(),
                    );
                    return;
                }
                self.preview = Some(Preview::new(ctx, ready.plan.clone(), self.layer));
                shelf.ready = Some(ready);
                self.tool = Tool::Pan;
            }
            Err(error) => self.fail(error),
        }
        ctx.request_repaint();
    }

    fn prepare_blueprint(&mut self, ctx: &Context, map: &Panel) -> Result<()> {
        let world = map
            .world
            .clone()
            .context(t("地图尚未绑定。", "No world selected."))?;
        let directory = map
            .marks
            .as_ref()
            .context(t("请等待地图加载。", "Wait for the map."))?
            .region;
        self.leave_3d();
        self.invalidate();
        let shelf = self
            .blueprints
            .as_mut()
            .context(t("请打开蓝图库。", "Open the library."))?;
        let draft = &self.space.draft;
        if matches!(shelf.page, Page::Capture) {
            // 收录的是磁盘原文，禁止把尚未应用的画面误存为真实建筑。
            ensure!(
                draft.empty(),
                t("请先应用或撤销草稿。", "Apply or undo the draft first.")
            );
            let [first, last] = self
                .corners
                .context(t("请先框选。", "Select an area first."))?;
            let bounds = Selection::between(first, last);
            let name = shelf.name.trim().to_owned();
            let mut library = shelf
                .library
                .clone()
                .context(t("蓝图库未载入。", "Library not loaded."))?;
            library.check_name(&name, None)?;
            shelf.task = Some(Task::start(
                ctx,
                t("收录选区", "Capturing selection"),
                move |job| {
                    let blueprint = blocks::capture(&world, directory, bounds, name, job)?;
                    library.entries.insert(0, Arc::new(blueprint));
                    Ok(Outcome::Captured(library.save(&root()?, job)?))
                },
            ));
            return Ok(());
        }
        // 先固定现有草稿版本和变换结果，再由后台读目标世界。未选择建筑时只复核现有草稿。
        let target = if let Page::Place(place) = &shelf.page {
            let anchor = place
                .anchor
                .context(t("请先选择落点。", "Pick an anchor first."))?;
            Some((place.pattern.clone(), anchor, place.replace))
        } else {
            None
        };
        let version = draft.version;
        let budget = if target.is_some() {
            blocks::MAX_CELLS
        } else {
            2 * blocks::MAX_CELLS
        };
        ensure!(
            draft.changes.len() <= budget,
            t(
                "草稿过大，请先在三维单格模式应用。",
                "Draft too large. Apply in 3D block mode first."
            )
        );
        let changes = draft.changes.clone();
        shelf.task = Some(Task::start(
            ctx,
            t("预览方块", "Previewing blocks"),
            move |job| {
                let (plan, overwritten, bounds) = if let Some((pattern, anchor, replace)) = target {
                    let (plan, overwritten) =
                        blocks::place(world, directory, &pattern, anchor, replace, changes, job)?;
                    (plan, overwritten, pattern.bounds(anchor))
                } else {
                    let plan = region::direct(world, directory, Arc::new(changes), job)?;
                    let bounds = plan.brush.bounds;
                    (plan, 0, bounds)
                };
                job.check()?;
                Ok(Outcome::Reviewed(Ready {
                    version,
                    plan: Arc::new(plan),
                    overwritten,
                    focus: Some(bounds),
                }))
            },
        ));
        Ok(())
    }

    fn stage_blueprint(&mut self) -> Result<()> {
        let preview = self
            .preview
            .as_ref()
            .context(t("请先预览。", "Preview first."))?;
        ensure!(
            self.placing() && self.matches_blueprint(&preview.plan),
            t("蓝图预览已过期。", "Blueprint preview expired.")
        );
        let changes = preview
            .plan
            .direct
            .as_deref()
            .context(t("缺少方块清单。", "Missing block list."))?;
        // 只交换内存草稿，不写任何存档文件。两种视图下一帧都会按同一份版本号重新投影。
        self.space.draft.add_blueprint(changes)?;
        self.invalidate();
        self.corners = None;
        if let Some(shelf) = &mut self.blueprints {
            shelf.page = Page::Browse;
        }
        Ok(())
    }
}

pub(super) fn bound_to(map: &Panel, plan: &region::Plan) -> bool {
    map.world.as_ref().is_some_and(|world| {
        world.item.id == plan.world.item.id
            && world.dir == plan.world.dir
            && world.identity == plan.world.identity
            && world.item.same_directory(&plan.world.item)
    }) && map
        .marks
        .as_ref()
        .is_some_and(|marks| marks.region == plan.directory)
}
