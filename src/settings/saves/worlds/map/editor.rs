//! 地图预览与方块编辑共享同一份主世界视角。写入仅使用用户已看过的变更集，不重跑一遍框选。
use super::*;
use crate::library::DirectoryId;
use anyhow::bail;
use nbt::Tag;
use std::sync::{Arc, OnceLock, Weak};

mod blueprint;
mod canvas;
#[cfg(test)]
mod checks;
mod chunk;
mod controls;
mod materials;
mod region;
mod review;
mod space;
mod transaction;

use super::super::timeline;
use region::Action;

/// 面板和写入层按相同的闭区间计数，选区两端都属于实际要处理的方块。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Selection {
    min: [i32; 3],
    max: [i32; 3],
}

impl Selection {
    fn between(a: [i32; 3], b: [i32; 3]) -> Self {
        Self {
            min: std::array::from_fn(|i| a[i].min(b[i])),
            max: std::array::from_fn(|i| a[i].max(b[i])),
        }
    }

    fn size(&self) -> [u64; 3] {
        std::array::from_fn(|i| u64::from(self.max[i].abs_diff(self.min[i])) + 1)
    }

    fn volume(&self) -> u64 {
        self.size().into_iter().fold(1, u64::saturating_mul)
    }

    // X、Z 使用向下整除。负一格属于负一区块，越过原点时不能和正区块合并。
    fn chunks(&self) -> Result<Vec<Key>> {
        for i in [0, 2] {
            ensure!(
                self.min[i] >= -30_000_000 && self.max[i] < 30_000_000,
                "选区超出世界边界。"
            );
        }
        ensure!(
            (0..3).all(|i| self.min[i] <= self.max[i]),
            "选区起止坐标无效。"
        );
        ensure!(
            self.min[1] >= -2048 && self.max[1] <= 2047,
            "高度超出区段坐标范围。"
        );
        // 限制单次交互的磁盘读取、内存和覆盖图大小。只在范围校验通过后才分配区块集合。
        let [w, _, d] = self.size();
        ensure!(
            w <= 1024 && d <= 1024 && self.volume() <= 1_048_576,
            "一次最多编辑 1,048,576 格，宽和深均不能超过 1,024 格。请缩小选区。"
        );
        let span = |i: usize| self.min[i].div_euclid(16)..=self.max[i].div_euclid(16);
        let count = span(0).count() * span(2).count();
        ensure!(
            count <= 256,
            "选区横跨 {count} 个区块。请缩小到 256 个区块以内。"
        );
        let mut keys = Vec::with_capacity(count);
        for z in span(2) {
            for x in span(0) {
                keys.push((x, z));
            }
        }
        Ok(keys)
    }
}

/// 空来源代表整个选区填充，有来源时只匹配该命名空间下的完整方块名。
#[derive(Clone, Debug, PartialEq, Eq)]
struct Brush {
    bounds: Selection,
    source: Option<String>,
    target: String,
}

fn t(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

// 写入成功一定包含可撤销计划，轮换警告只影响提示，不改变编辑结果和历史方向。
#[derive(Clone)]
struct Applied {
    reverse: Arc<region::Plan>,
    rotation_warning: Option<String>,
}

// 工具页和实例页共用一个写入任务管理器。用户切换页面不会释放会话锁，也不会打断提交或回滚。
type ResponseSlot = OnceLock<Result<Applied, String>>;
#[derive(Default)]
pub(in crate::settings) struct Edits {
    owner: String,
    task: Option<Task<Applied>>,
    receiver: Weak<ResponseSlot>,
}

impl Edits {
    pub(in crate::settings) fn job(&self) -> Option<&Job> {
        self.task.as_ref().map(|task| &task.job)
    }

    pub(in crate::settings) fn uses(&self, id: &str) -> bool {
        self.task.is_some() && self.owner == id
    }

    /// 任务完成后把结果交回发起操作的编辑器。编辑器已关闭时由启动器统一报告失败。
    pub(in crate::settings) fn poll(&mut self) -> Result<()> {
        if let Some(result) = Task::take(&mut self.task) {
            self.owner.clear();
            if let Some(slot) = self.receiver.upgrade() {
                let _ = slot.set(result.map_err(|error| {
                    eprintln!("世界编辑失败，{error:#}");
                    format!("{error:#}")
                }));
            } else {
                result?;
            }
        }
        Ok(())
    }

    fn start(&mut self, ctx: &Context, plan: Arc<region::Plan>) -> Result<Arc<ResponseSlot>> {
        self.run(ctx, plan.world.item.id.clone(), move |job| {
            transaction::apply(&plan, job)
        })
    }

    /// 单点草稿与范围预览共用一个任务槽。先取得实例互斥权，再读取变更并校验备份。
    fn run(
        &mut self,
        ctx: &Context,
        owner: String,
        work: impl FnOnce(&Job) -> Result<Applied> + Send + 'static,
    ) -> Result<Arc<ResponseSlot>> {
        ensure!(self.task.is_none(), "另一项世界编辑正在进行。");
        let answer = Arc::new(OnceLock::new());
        self.receiver = Arc::downgrade(&answer);
        self.owner = owner;
        self.task = Some(Task::start(ctx, "核对方块并备份世界", work));
        Ok(answer)
    }
}

/// 所有高度切片也通过编辑器的调色板读取器，吸管与可见方块使用相同的取样规则。
pub(super) fn slice(bytes: &[u8], key: Key, y: i32) -> Result<Box<terrain::Surface>> {
    chunk::slice(bytes, key, y)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Field {
    Source,
    #[default]
    Target,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tool {
    #[default]
    Select,
    Pan,
    Sample(Field),
}

/// 角点在拖动中允许交叉。仅在生成选区时规范化，避免 A、B 输入框在越界时来回交换。
type Corners = [[i32; 3]; 2];
struct Preview {
    plan: Arc<region::Plan>,
    footprint: TextureHandle,
    layer: Option<i32>,
    original: bool,
}

// 两个方向可以同时指向不同层级：撤销已应用编辑时，另一侧仍可重做刚撤销的草稿。
enum HistoryStep {
    Draft,
    Applied(Arc<region::Plan>),
}

#[derive(Default)]
pub(in crate::settings) struct Editor {
    space: space::Space,
    // 蓝图库只在明确进入工具时加载。不同世界的编辑窗口绝不共享落点、草稿或在途预览。
    blueprints: Option<blueprint::Shelf>,
    corners: Option<Corners>,
    tool: Tool,
    dragging: bool,
    drag_offset: [i32; 2],
    layer: Option<i32>,
    grid: bool,
    replace: bool,
    source: String,
    target: String,
    field: Field,
    picker: materials::Picker,
    sample: Option<Task<(Field, String)>>,
    calculating: Option<Task<region::Plan>>,
    preview: Option<Preview>,
    // 窗口内仅保留最后一次已发布操作的反向计划，含原区块压缩记录和新文件指纹。
    history: Option<Arc<region::Plan>>,
    receipt: Option<Arc<ResponseSlot>>,
    error: Option<String>,
    // 写入完成后保留选区，计数短暂出现，用户继续调整时立即消失。
    applied: Option<(Instant, usize)>,
}

impl Editor {
    pub(in crate::settings) fn writing(&self) -> bool {
        self.receipt.is_some()
    }
    pub(super) fn layer(&self) -> Option<i32> {
        self.layer
    }

    fn history_preview(&self) -> bool {
        self.preview
            .as_ref()
            .is_some_and(|preview| preview.plan.action != Action::Change)
    }

    // 历史和逐格蓝图计划都不是普通填充框。复核时只允许导航和切片，不能拖动角点换掉目标。
    fn fixed_preview(&self) -> bool {
        self.history_preview() || self.blueprint_preview()
    }

    /// 侧栏、三维工具条和快捷键共用选择规则。只让同方向的草稿优先，绝不跨过待写入的方块。
    fn history_step(&self, redo: bool) -> Option<HistoryStep> {
        if self.preview.is_some() || self.writing() || self.blueprint_job().is_some() {
            return None;
        }
        let draft = &self.space.draft;
        let available = if redo { draft.can_redo() } else { draft.can_undo() };
        if available {
            return Some(HistoryStep::Draft);
        }
        // 后台计算或取样尚未交回结果时，不能让它覆盖已打开的历史预览。
        if self.pending_blocks() || self.calculating.is_some() || self.sample.is_some() {
            return None;
        }
        let direction = if redo { Action::Redo } else { Action::Undo };
        self.history
            .as_ref()
            .filter(|plan| plan.action == direction)
            .cloned()
            .map(HistoryStep::Applied)
    }

    fn bounds(&self) -> Option<Selection> {
        if let Some(preview) = &self.preview
            && self.fixed_preview()
        {
            return Some(preview.plan.brush.bounds);
        }
        if self.placing() {
            return self.placement_bounds(None);
        }
        self.corners.map(|[a, b]| Selection::between(a, b))
    }

    fn brush(&self) -> Option<Brush> {
        if self.target.is_empty()
            || (self.replace && (self.source.is_empty() || self.source == self.target))
        {
            return None;
        }
        Some(Brush {
            bounds: self.bounds()?,
            source: self.replace.then(|| self.source.clone()),
            target: self.target.clone(),
        })
    }

    // Esc 先退出吸管，再离开预览。未开始提交的计划随时可以安全丢弃。
    pub(in crate::settings) fn dismiss_tool(&mut self) -> bool {
        if self.three_d() && self.cancel_3d_tool() {
            return true;
        }
        if self.dismiss_blueprints() {
            return true;
        }
        if matches!(self.tool, Tool::Sample(_)) {
            self.tool = Tool::Select;
            return true;
        }
        if self.preview.is_some() || self.calculating.is_some() {
            self.invalidate();
            return true;
        }
        false
    }

    // 输入一旦变化，撤销旧的只读预览和结果。正在写入的计划由任务管理器独占，绝不重用。
    pub(in crate::settings) fn invalidate(&mut self) {
        if self.fixed_preview() {
            self.tool = Tool::Select;
        }
        self.invalidate_blueprint();
        self.preview = None;
        self.calculating = None;
        self.error = None;
        self.applied = None;
    }

    fn fail(&mut self, error: anyhow::Error) {
        eprintln!("世界编辑器，{error:#}");
        self.error = Some(format!("{error:#}"));
    }

    fn choose(&mut self, field: Field, id: String) {
        self.invalidate();
        self.sample = None;
        self.tool = Tool::Select;
        match field {
            Field::Source => {
                self.source = id;
                // 原方块已确定后直接把材质库交给目标，连续点两块即可完成一对替换。
                self.field = Field::Target;
                self.picker = materials::Picker::default();
            }
            Field::Target if materials::allowed(&id) => {
                self.target = id;
                if self.direct_mode() {
                    self.space.choose(&self.target);
                }
            }
            Field::Target => {
                self.error = Some(format!(
                    "{} 只能作为替换来源。请选择材料库里的目标方块。",
                    materials::name(&id)
                ));
            }
        }
    }

    /// 框选配置描述工具输入，包围盒描述全部结果。混合编辑两者可能不同，预览与提交均核对同一份草稿。
    fn matches_input(&self, plan: &region::Plan) -> bool {
        // 蓝图与纯草稿的目标逐格不同，不允许用碰巧相同的填充框或材料替代已看的计划。
        if plan.direct.is_some() && plan.request.is_none() {
            return self.matches_blueprint(plan);
        }
        let brush = plan.request.as_ref().unwrap_or(&plan.brush);
        self.brush().as_ref() == Some(brush)
            && match plan.direct.as_deref() {
                Some(changes) => changes == &self.space.draft.changes,
                None => !self.pending_blocks(),
            }
    }

    // 关闭任务接收器会自动取消过期读取。返回值只能写入发起任务的这一个编辑器。
    pub(in crate::settings) fn poll(&mut self, ctx: &Context, map: &mut Panel) {
        self.poll_blueprints(ctx, map);
        if let Some(result) = Task::take(&mut self.sample) {
            match result {
                Ok((field, id)) => self.choose(field, id),
                Err(error) => self.fail(error),
            }
        }
        if let Some(result) = Task::take(&mut self.calculating) {
            match result {
                Ok(plan) if self.matches_input(&plan) => {
                    self.preview = Some(Preview::new(ctx, Arc::new(plan), self.layer));
                }
                Ok(_) => (),
                Err(error) => self.fail(error),
            }
        }
        if let Some(preview) = &mut self.preview
            && preview.layer != self.layer
        {
            // 平移、缩放或反复对比不需要重新计算 NBT，仅查看另一层时更新纹理。
            preview
                .footprint
                .set(preview.plan.image(self.layer), TextureOptions::NEAREST);
            preview.layer = self.layer;
        }
        if let Some(answer) = self.receipt.as_ref().and_then(|slot| slot.get()).cloned() {
            self.receipt = None;
            self.tool = Tool::Select;
            self.invalidate();
            // 文件可能在备份或提交前已从外部发生变化，成功、失败都重新读取当前视角。
            map.clear_tiles();
            // 三维窗口也必须丢弃上一次的区块指纹。写入失败时保留可撤销的内存草稿。
            self.space.release();
            match answer {
                Ok(Applied { reverse, rotation_warning }) => {
                    self.space.written();
                    self.blueprint_written();
                    let count = reverse.changed;
                    self.history = Some(reverse);
                    // 复用地图上的可关闭提示，明确告知方块已写入，不能让玩家误以为还需重试。
                    if let Some(warning) = rotation_warning {
                        self.error = Some(format!("已改动 {count} 格。{warning}"));
                    } else {
                        let wait = Duration::from_secs(4);
                        self.applied = Some((Instant::now() + wait, count));
                        ctx.request_repaint_after(wait);
                    }
                }
                Err(reason) => self.error = Some(reason),
            }
        }
        if self
            .applied
            .is_some_and(|(until, _)| Instant::now() >= until)
        {
            self.applied = None;
        }
    }

    fn calculate(&mut self, ctx: &Context, map: &Panel) -> Result<()> {
        let brush = self.brush().context("请选择范围与方块。")?;
        let world = map.world.clone().context("地图尚未绑定。")?;
        let region = map.marks.as_ref().context("请等待地图加载。")?.region;
        self.invalidate();
        // 填充或替换以画面中的方块为准。已经拆放的格子和当前选区生成同一个最终计划。
        let draft = self
            .pending_blocks()
            .then(|| Arc::new(self.space.draft.changes.clone()));
        self.calculating = Some(Task::start(ctx, "计算方块改动", move |job| {
            if let Some(changes) = draft {
                region::combined(world, region, brush, changes, job)
            } else {
                region::plan(world, region, brush, job)
            }
        }));
        Ok(())
    }

    fn commit(&mut self, ctx: &Context, map: &mut Panel, edits: &mut Edits) -> Result<()> {
        let preview = self.preview.as_ref().context("请先预览改动。")?;
        // 提交前再确认当前编辑器仍指向该物理主世界；文件指纹与独占锁仍由原事务复核。
        ensure!(
            blueprint::bound_to(map, &preview.plan),
            t("世界已变化，请重新预览。", "The world changed. Preview again.")
        );
        ensure!(
            self.blueprint_view_ready(),
            t("请等待三维地形加载或切到俯视图核对。", "Wait for the terrain or review in Map view.")
        );
        ensure!(
            preview.plan.changed > 0
                && if self.history_preview() {
                    self.history
                        .as_ref()
                        .is_some_and(|history| Arc::ptr_eq(history, &preview.plan))
                } else {
                    self.matches_input(&preview.plan)
                },
            "待写入内容已变化，请重新预览。"
        );
        // 提交使用预览本身。备份期间暂停地形读取，不让扫描线程与文件替换争用句柄。
        self.receipt = Some(edits.start(ctx, preview.plan.clone())?);
        self.space.pause_load();
        self.tool = Tool::Pan;
        self.dragging = false;
        map.loading = None;
        Ok(())
    }
}
