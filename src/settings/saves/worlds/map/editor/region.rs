//! 区域文件的只读预览。框选与逐格拆放共用区域校验、补丁和撤销记录，提交时不重算改动。
use super::*;
use flate2::{Compression, write::ZlibEncoder};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io::Write};

pub(super) const SECTOR: usize = 4096;
// 每次仅展开一个区域文件和一个区块，较大的选区也不在内存中保留多个原始区域。
pub(super) const LIMIT: usize = 256 * 1024 * 1024;
const PATCH_LIMIT: usize = 64 * 1024 * 1024;
pub(super) type Fingerprint = [u8; 32];

/// 一格尚未提交的拆放操作。指纹对应取样时整个区块的解压 NBT，连同名方块的属性变化也能识别。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Change {
    pub original: String,
    pub target: String,
    pub fingerprint: Fingerprint,
}

/// 同一世界坐标只能保留一个最终目标。计划和撤销记录共享这份只读快照。
pub(super) type Changes = BTreeMap<[i32; 3], Change>;

/// 单格草稿和蓝图没有统一目标色。按绝对 X、Y、Z 升序遍历，地表自然留下每列最高的真实目标。
pub(super) fn changes_image(changes: &Changes, bounds: Selection, layer: Option<i32>) -> ColorImage {
    let [width, _, depth] = bounds.size();
    let mut image = ColorImage::filled([width as usize, depth as usize], Color32::TRANSPARENT);
    for (&[column, height, row], change) in changes {
        if layer.is_some_and(|level| level != height) {
            continue;
        }
        // 主动拆除仍保留原来的浅蓝色标记。蓝图的透明空格没有草稿项，不会被当成拆除。
        let color = if change.target == "minecraft:air" {
            Color32::from_rgb(128, 211, 253)
        } else {
            materials::color(&change.target)
        };
        let pixel = ((column - bounds.min[0]) as usize, (row - bounds.min[2]) as usize);
        image[pixel] = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 225);
    }
    image
}

// 外层已按 X、Z 区块号拆分。这里再按有符号区段 Y 分组，只借用清单中的名称和指纹。
pub(super) type ChunkChanges<'a> = BTreeMap<i32, Vec<([i32; 3], &'a Change)>>;

#[derive(Clone)]
pub(super) struct Patch {
    pub slot: usize,
    // 包括大端长度和压缩方式。尾部对齐由区域分配器负责。
    pub record: Arc<[u8]>,
    // 只保留一次编辑涉及的原始记录。撤销时直接恢复原压缩字节，不反向猜测属性和模组字段。
    pub previous: Arc<[u8]>,
}

#[derive(Clone)]
pub(super) struct Region {
    pub key: Key,
    pub original: Fingerprint,
    pub patches: Vec<Patch>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Action {
    Change,
    Undo,
    Redo,
}

#[derive(Clone)]
pub(super) struct Plan {
    pub action: Action,
    pub world: WorldRef,
    pub directory: DirectoryId,
    pub level: Fingerprint,
    pub brush: Brush,
    // 框选为 None。逐格拆放的 brush 仅描述包围盒与公共目标，不能据此重放修改。
    pub direct: Option<Arc<Changes>>,
    // 仅混合计划保留用户真正画出的框。brush.bounds 覆盖整份计划，不能代替它做界面匹配。
    pub request: Option<Brush>,
    pub regions: Vec<Region>,
    pub chunks: usize,
    pub changed: usize,
    pub protected: usize,
    pub mask: Mask,
}

/// 坐标、相对路径及区块槽位只通过整数计算，文件名不接受界面输入。
pub(super) fn location((x, z): Key) -> (Key, usize) {
    (
        (x.div_euclid(32), z.div_euclid(32)),
        (z.rem_euclid(32) * 32 + x.rem_euclid(32)) as usize * 4,
    )
}

pub(super) fn path(dir: &Path, (x, z): Key) -> PathBuf {
    dir.join(format!("r.{x}.{z}.mca"))
}

/// 通过本地文件句柄限制链接、设备和读取长度。文件在读取期间增长或缩小时不接受快照。
pub(super) fn read(path: &Path) -> Result<(Vec<u8>, fs::Permissions)> {
    let file = crate::packs::open_local(path)
        .with_context(|| format!("无法打开区域文件 {}。", path.display()))?;
    let meta = file.metadata()?;
    ensure!(
        (8192..=LIMIT as u64).contains(&meta.len()) && meta.len() % 4096 == 0,
        "区域文件大小异常或超过 256 MiB。"
    );
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(meta.len() + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == meta.len(),
        "读取期间区域文件大小发生变化。"
    );
    Ok((bytes, meta.permissions()))
}

pub(super) fn digest(bytes: &[u8]) -> Fingerprint {
    Sha256::digest(bytes).into()
}

/// 原地校验无需再次缓存在内存中。提交后仍会调用，因此这里不响应取消信号。
pub(super) fn fingerprint(path: &Path, limit: usize) -> Result<Fingerprint> {
    let file = crate::packs::open_local(path)?;
    let length = file.metadata()?.len();
    ensure!(
        length > 0 && length <= limit as u64,
        "待复核的存档文件大小异常。"
    );
    let mut hash = Sha256::new();
    let size = std::io::copy(&mut file.take(length + 1), &mut hash)?;
    ensure!(size == length, "读取时存档发生变化。");
    Ok(hash.finalize().into())
}

pub(super) fn level(root: &Path) -> Result<Fingerprint> {
    fingerprint(&root.join("level.dat"), 32 * 1024 * 1024)
}

/// 位置表的前三字节是起始扇区，最后一字节是占用扇区数，零条目才表示未生成。
pub(super) fn sectors(bytes: &[u8], slot: usize) -> Result<std::ops::Range<usize>> {
    let value = u32::from_be_bytes(bytes[slot..slot + 4].try_into()?) as usize;
    let start = value >> 8;
    let count = value & 255;
    if value == 0 {
        return Ok(0..0);
    }
    ensure!(
        start >= 2 && count > 0 && start + count <= bytes.len() / SECTOR,
        "区域位置表含越界扇区。"
    );
    Ok(start..start + count)
}

/// 即使只改一格，也要排除不同区块共享扇区的情况，防止写入一个区块时破坏另一个区块。
pub(super) fn layout(bytes: &[u8]) -> Result<Vec<bool>> {
    ensure!(
        bytes.len() >= 2 * SECTOR && bytes.len() % SECTOR == 0,
        "区域文件头或扇区不完整。"
    );
    let mut occupied = vec![false; bytes.len() / SECTOR];
    occupied[..2].fill(true);
    for slot in (0..SECTOR).step_by(4) {
        for index in sectors(bytes, slot)? {
            ensure!(!occupied[index], "区域文件的区块扇区重叠。");
            occupied[index] = true;
        }
    }
    Ok(occupied)
}

/// 只允许完整保存在 .mca 中的区块。外部记录若只替换其中一份会造成数据分叉。
fn record(bytes: &[u8], slot: usize) -> Result<&[u8]> {
    let range = sectors(bytes, slot)?;
    ensure!(!range.is_empty(), "区块尚未生成，请缩小选区。");
    let record = &bytes[range.start * SECTOR..range.end * SECTOR];
    let length = u32::from_be_bytes(record[..4].try_into()?) as usize;
    ensure!(
        length >= 1 && 4 + length <= record.len(),
        "区块有效长度超出扇区。"
    );
    ensure!(
        record[4] & 128 == 0,
        "选区包含外部 .mcc 区块，暂不支持编辑。"
    );
    Ok(&record[..4 + length])
}

pub(super) fn unpack(bytes: &[u8], slot: usize) -> Result<Vec<u8>> {
    let packet = record(bytes, slot)?;
    storage::decompress(packet[4], &packet[5..])
}

pub(super) fn pack(bytes: &[u8]) -> Result<Vec<u8>> {
    // 只重压发生变化的区块，使用游戏可直接读取的 zlib 流。其余区块的压缩格式不动。
    let mut stream = ZlibEncoder::new(vec![0, 0, 0, 0, 2], Compression::fast());
    stream.write_all(bytes)?;
    let mut record = stream.finish()?;
    ensure!(
        record.len() <= 255 * SECTOR,
        "修改后区块超过区域文件内嵌上限。"
    );
    let len = (record.len() - 4) as u32;
    record[..4].copy_from_slice(&len.to_be_bytes());
    Ok(record)
}

/// 吸管直接取指定高度的名称，包括地表下的方块和模组方块，不通过地图颜色猜测。
pub(super) fn sample(world: WorldRef, directory: DirectoryId, pos: [i32; 3]) -> Result<String> {
    storage::checked(&world, |root| {
        let (dir, _handles, id) = storage::overworld(root)?;
        ensure!(id == directory, "地形目录已变化，请重新打开。");
        let key = (pos[0].div_euclid(16), pos[2].div_euclid(16));
        let (area, slot) = location(key);
        let (bytes, _) = read(&path(&dir, area))?;
        layout(&bytes)?;
        chunk::sample(&unpack(&bytes, slot)?, key, pos)
    })
}

/// 每格只占一字节。地表汇总整列，切片只查询对应的一层，防止地下改动显示在另一层。
#[derive(Clone)]
pub(super) struct Mask {
    bounds: Selection,
    cells: Vec<u8>,
    pub counts: Vec<usize>,
}

impl Mask {
    pub(super) fn new(bounds: Selection) -> Self {
        // 调用方已检查体积和高度上限。原始三维选区最多分配 1 MiB。
        Self {
            bounds,
            cells: vec![0; bounds.volume() as usize],
            counts: vec![0; bounds.size()[1] as usize],
        }
    }

    /// 读写共用同一个 YZX 下标。只对已在包围盒内的坐标做差，体积已按选区上限校验。
    fn offset(&self, pos: [i32; 3]) -> (usize, usize) {
        let [x, y, z] = std::array::from_fn(|i| (pos[i] - self.bounds.min[i]) as usize);
        let [w, _, d] = self.bounds.size();
        ((y * d as usize + z) * w as usize + x, y)
    }

    /// 三维预览直接查询单格。先逐轴检查，防止越界的 X 折入下一行或极端坐标在相减时溢出。
    pub(super) fn state(&self, pos: [i32; 3]) -> u8 {
        if (0..3).any(|i| !(self.bounds.min[i]..=self.bounds.max[i]).contains(&pos[i])) {
            return 0;
        }
        self.cells[self.offset(pos).0]
    }

    pub(super) fn mark(&mut self, pos: [i32; 3], blocked: bool) {
        let (offset, y) = self.offset(pos);
        self.cells[offset] = if blocked { 2 } else { 1 };
        if !blocked {
            self.counts[y] += 1;
        }
    }

    pub(super) fn paint(&self, layer: Option<i32>, target: &str) -> ColorImage {
        let [width, _, depth] = self.bounds.size();
        let plane = (width * depth) as usize;
        let mut img = ColorImage::filled([width as usize, depth as usize], Color32::TRANSPARENT);
        let color = if target.is_empty() || target == "minecraft:air" {
            Color32::from_rgb(128, 211, 253)
        } else {
            materials::color(target)
        };
        let tint = |c: Color32| Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 211);
        let changed = tint(color);
        let skipped = tint(AMBER);
        // 空气用浅蓝色标出清除范围。地表上同列有多次命中时，受保护位置的提醒优先。
        let slices = if let Some(y) = layer {
            if y < self.bounds.min[1] || y > self.bounds.max[1] {
                return img;
            }
            let start = (y - self.bounds.min[1]) as usize * plane;
            &self.cells[start..start + plane]
        } else {
            &self.cells[..]
        };
        for level in slices.chunks_exact(plane) {
            for (&state, pixel) in level.iter().zip(&mut img.pixels) {
                match state {
                    1 if *pixel == Color32::TRANSPARENT => *pixel = changed,
                    2 => *pixel = skipped,
                    _ => (),
                }
            }
        }
        img
    }
}

/// 只枚举用户画出的框，单独框选与混合计划采用完全相同的原目标检查、边界和数量限制。
fn brush_keys(brush: &Brush) -> Result<Vec<Key>> {
    ensure!(materials::allowed(&brush.target), "请选择可放置的方块。");
    ensure!(
        brush.source.as_ref() != Some(&brush.target),
        "原方块和目标方块相同。"
    );
    brush.bounds.chunks()
}

/// 只有框选、没有草稿的区块继续走原有填充与替换流程，包括对受保护格的跳过和标记。
fn apply_brush(raw: &[u8], key: Key, brush: &Brush, mask: &mut Mask) -> Result<chunk::Delta> {
    chunk::apply(raw, key, brush, |pos, blocked| mask.mark(pos, blocked))
        .with_context(|| format!("区块 ({}, {}) 无法编辑。", key.0, key.1))
}

pub(super) fn plan(
    world: WorldRef,
    directory: DirectoryId,
    brush: Brush,
    job: &Job,
) -> Result<Plan> {
    job.check()?;
    let keys = brush_keys(&brush)?;
    prepare(world, directory, brush, keys, job, apply_brush)
}

/// 由鼠标拆放清单生成一次可提交、可撤销的只读计划。任何一格失效都不交付部分结果。
pub(super) fn direct(
    world: WorldRef,
    directory: DirectoryId,
    changes: Arc<Changes>,
    job: &Job,
) -> Result<Plan> {
    draft_plan(world, directory, None, changes, job)
}

/// 先拆放再框选。两步共同生成一份从原存档到最终地形的计划，中途没有落盘或临时区块。
pub(super) fn combined(
    world: WorldRef,
    directory: DirectoryId,
    brush: Brush,
    changes: Arc<Changes>,
    job: &Job,
) -> Result<Plan> {
    draft_plan(world, directory, Some(brush), changes, job)
}

/// 一个区块可同时有框选和若干离散区段。只在实际涉及的区块上挂载框选，避免把联合包围盒当作填充范围。
#[derive(Default)]
struct Work<'a> {
    brush: Option<&'a Brush>,
    points: ChunkChanges<'a>,
}

fn draft_plan(
    world: WorldRef,
    directory: DirectoryId,
    request: Option<Brush>,
    changes: Arc<Changes>,
    job: &Job,
) -> Result<Plan> {
    job.check()?;
    let &first = changes.keys().next().context("没有待提交的拆放操作。")?;
    // 清单本身先限长。联合包围盒稍后用于逐层掩码，其体积也要独立检查，不能只看点数。
    const MAX_CELLS: usize = 1_048_576;
    ensure!(changes.len() <= MAX_CELLS, "一次最多拆放 1,048,576 格。");
    let mut bounds = Selection::between(first, first);
    let mut chunks = BTreeMap::<Key, Work<'_>>::new();
    if let Some(brush) = &request {
        for key in brush_keys(brush)? {
            chunks.entry(key).or_default().brush = Some(brush);
        }
        bounds = brush.bounds;
    }
    for (i, (&pos, change)) in changes.iter().enumerate() {
        let [x, y, z] = pos;
        // 大清单在访问文件之前也响应取消。先验证绝对坐标，极端输入不能参与局部索引计算。
        if i % 4096 == 0 {
            job.check()?;
        }
        ensure!(
            (-30_000_000..30_000_000).contains(&x) && (-30_000_000..30_000_000).contains(&z),
            "拆放位置 {pos:?} 超出世界边界。"
        );
        ensure!(
            (-2048..=2047).contains(&y),
            "拆放位置 {pos:?} 超出区段高度范围。"
        );
        ensure!(
            materials::allowed(&change.target),
            "方块 {pos:?} 的目标材料 {} 不在可放置清单中。",
            change.target
        );
        ensure!(
            change.original != change.target,
            "方块 {pos:?} 的原方块和目标方块相同，请移除这条无效操作。"
        );

        // 参与包围盒计算的包括之后可能还原的草稿格，不能通过抵消绕过体积上限。
        for axis in 0..3 {
            bounds.min[axis] = bounds.min[axis].min(pos[axis]);
            bounds.max[axis] = bounds.max[axis].max(pos[axis]);
        }

        // 区块预算按实际读取的不同区块计算。包围盒中间可以有未生成的区块甚至整个空区域。
        let key = (x.div_euclid(16), z.div_euclid(16));
        chunks
            .entry(key)
            .or_default()
            .points
            .entry(y.div_euclid(16))
            .or_default()
            .push((pos, change));
        ensure!(chunks.len() <= 256, "一次编辑最多涉及 256 个不同区块。");
    }

    // 上面已按实际涉及的键检查 256 个区块的限制。联合包围盒只用于掩码，
    // 因此这里限制其尺寸和体积，不把两个相隔较远的选点之间的空白区块重复计入预算。
    let [width, _, depth] = bounds.size();
    ensure!(
        width <= 1024 && depth <= 1024 && bounds.volume() <= MAX_CELLS as u64,
        "改动范围最多容纳 1,048,576 格，宽和深均不能超过 1,024 格。"
    );
    // 公共目标仅来源于最终发生变化的格子。被覆盖、还原或保护的格子不能影响显示颜色。
    let brush = Brush {
        bounds,
        source: None,
        target: String::new(),
    };
    let mut common = None::<String>;
    let mut note = |id: &str| {
        let current = common.get_or_insert_with(|| id.to_owned());
        if current.as_str() != id {
            current.clear();
        }
    };
    let keys = chunks.keys().copied().collect();
    let mut result = prepare(
        world,
        directory,
        brush,
        keys,
        job,
        |raw, key, brush, mask| {
            let work = chunks.get(&key).context("编辑计划缺少对应的区块清单。")?;
            if work.points.is_empty() {
                let area = work.brush.context("区块没有待处理的框选或草稿。")?;
                let delta = apply_brush(raw, key, area, mask)?;
                if delta.changed != 0 {
                    note(&area.target);
                }
                return Ok(delta);
            }

            // 草稿与框选同区块时共用一次原始解码。回调每格最多一次，None 只表示框选命中的保护格。
            if let Some(area) = work.brush {
                return chunk::combined(
                    raw,
                    key,
                    brush.bounds,
                    &work.points,
                    area,
                    |pos, target| {
                        mask.mark(pos, target.is_none());
                        if let Some(id) = target {
                            note(id);
                        }
                    },
                );
            }
            let delta = chunk::direct(raw, key, brush.bounds, &work.points)?;
            for &(pos, change) in work.points.values().flatten() {
                mask.mark(pos, false);
                note(&change.target);
            }
            Ok(delta)
        },
    )?;

    // 单独拆放的每一格都必须命中。混合计划可以整块抵消，此时保留区域指纹而不生成空补丁。
    if request.is_some() {
        // 逐层计数无法识别同一位置重复标记。再核对掩码里的实际格数，避免重叠位置重复计数。
        let marked = result
            .mask
            .cells
            .iter()
            .filter(|&&state| state == 1)
            .count();
        let blocked = result
            .mask
            .cells
            .iter()
            .filter(|&&state| state == 2)
            .count();
        ensure!(
            marked == result.changed && blocked == result.protected,
            "混合编辑的方块计数与预览掩码不一致，已阻止整批提交。"
        );
    } else {
        ensure!(
            result.changed == changes.len()
                && result.chunks == chunks.len()
                && result.protected == 0,
            "拆放结果与原清单不一致，已阻止整批提交。"
        );
    }
    drop(chunks);
    result.brush.target = common.unwrap_or_default();
    result.direct = Some(changes);
    result.request = request;
    Ok(result)
}

/// 所有编辑共用完整的只读预览流程。回调只处理当前解压区块，不能自行读取或改写区域文件。
fn prepare(
    world: WorldRef,
    directory: DirectoryId,
    brush: Brush,
    keys: Vec<Key>,
    job: &Job,
    mut edit: impl FnMut(&[u8], Key, &Brush, &mut Mask) -> Result<chunk::Delta>,
) -> Result<Plan> {
    job.check()?;
    let total = keys.len();
    let mut groups = BTreeMap::<Key, Vec<Key>>::new();
    for key in keys {
        groups.entry(location(key).0).or_default().push(key);
    }
    // 每个区域只读一次。单独记录未命中区域的指纹，保证替换预览没有漏掉后来的匹配。
    storage::checked(&world, |root| {
        let (dir, _handles, id) = storage::overworld(root)?;
        ensure!(id == directory, "地形目录已更换，请重新打开。");
        let mut result = Plan {
            action: Action::Change,
            world: world.clone(),
            directory,
            level: level(root)?,
            mask: Mask::new(brush.bounds),
            brush,
            direct: None,
            request: None,
            regions: Vec::new(),
            chunks: 0,
            changed: 0,
            protected: 0,
        };
        let mut stored = 0;
        let mut done = 0;
        for (area, keys) in groups {
            job.check()?;
            let file = path(&dir, area);
            ensure!(
                exists(&file, false)?,
                "选区包含未生成的区域 ({}, {})，请缩小范围。",
                area.0,
                area.1
            );
            let (bytes, permissions) = read(&file)?;
            ensure!(!permissions.readonly(), "区域文件为只读，无法编辑。");
            layout(&bytes)?;
            let mut section = Region {
                key: area,
                original: digest(&bytes),
                patches: Vec::new(),
            };
            for key in keys {
                job.check()?;
                let slot = location(key).1;
                // 同一区块只有一个槽位和一次解压。新旧记录配对缓存，后续提交与撤销都不重新刷写方块。
                let previous = record(&bytes, slot)
                    .with_context(|| format!("区块 ({}, {}) 无法读取。", key.0, key.1))?;
                let delta = {
                    let raw = storage::decompress(previous[4], &previous[5..])
                        .with_context(|| format!("区块 ({}, {}) 无法解压。", key.0, key.1))?;
                    // 逐格错误已经包含坐标和拒绝原因，直接传给预览，即使仅显示首层错误也能定位。
                    edit(&raw, key, &result.brush, &mut result.mask)?
                };
                result.protected += delta.protected;
                if let Some(raw) = delta.bytes {
                    let record = pack(&raw)?;
                    stored += record.len() + previous.len();
                    ensure!(stored <= PATCH_LIMIT, "预览数据超过 64 MiB，请缩小选区。");
                    result.chunks += 1;
                    result.changed += delta.changed;
                    section.patches.push(Patch {
                        slot,
                        record: record.into(),
                        previous: previous.into(),
                    });
                }
                done += 1;
                job.progress(t("计算方块改动", "Preparing block changes"), done, total);
            }
            result.regions.push(section);
        }
        job.check()?;
        // 方块总数和逐层统计来自同一次遍历，出现分歧时不展示错误比例或交付可提交计划。
        ensure!(
            result.changed + result.protected <= result.brush.bounds.volume() as usize
                && result.mask.counts.iter().sum::<usize>() == result.changed,
            "预览计数不一致，已阻止本次编辑。"
        );
        Ok(result)
    })
}

impl Plan {
    /// 只交换原、新记录的引用。调用方必须在交付前把每个区域的指纹更新为刚写入的实测值。
    pub(super) fn reverse(&self) -> Self {
        // 保留原始草稿 Arc 和框选请求。撤销方向由 action 和压缩记录决定，不重新匹配任何方块。
        let mut next = self.clone();
        next.action = if self.action == Action::Undo {
            Action::Redo
        } else {
            Action::Undo
        };
        for region in &mut next.regions {
            for patch in &mut region.patches {
                std::mem::swap(&mut patch.record, &mut patch.previous);
            }
        }
        next
    }

    pub(super) fn image(&self, layer: Option<i32>) -> ColorImage {
        // 撤销可能恢复多种材质，用蓝色表示恢复范围，避免把原来的目标色误认为恢复后的材料。
        if self.action == Action::Undo {
            self.mask.paint(layer, "")
        } else if self.request.is_none() && let Some(changes) = &self.direct {
            // 混合框选可能覆盖部分原草稿，只有纯逐格计划和它的重做能直接使用这张清单。
            changes_image(changes, self.brush.bounds, layer)
        } else {
            self.mask.paint(layer, &self.brush.target)
        }
    }
}
