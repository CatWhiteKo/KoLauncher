//! 蓝图只记录相对位置和可安全复建的原版材料。空格和排除格均为透明孔洞，不执行清除。
use super::*;
use crate::settings::saves::datapacks::Session;
use chunk::BlueprintCell;
use std::collections::{BTreeMap, HashSet};

/// 单次读盘、旋转、投影和撤销都有独立上限，不能用一根极长的线绕过体积限制。
pub(super) const MAX_CELLS: usize = 65_536;
const MAX_SIDE: u64 = 256;

#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Blueprint {
    version: u8,
    pub name: String,
    pub size: [u16; 3],
    pub palette: Vec<String>,
    // 编号从 1 开始，0 永远不参与放置。三维格子按 Y、Z、X 的顺序存放。
    cells: Vec<u8>,
    pub protected: usize,
    pub unsupported: usize,
    pub empty: usize,
}

/// 变换只改变坐标，不生成或猜测方块属性。镜像以原蓝图的 X 轴为准，然后从上方顺时针旋转。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Transform {
    pub turns: u8,
    pub mirror: bool,
}

impl Transform {
    fn offset(self, [column, height, depth]: [usize; 3], size: [usize; 3]) -> [usize; 3] {
        let column = if self.mirror {
            size[0] - 1 - column
        } else {
            column
        };
        match self.turns % 4 {
            0 => [column, height, depth],
            1 => [size[2] - 1 - depth, height, column],
            2 => [size[0] - 1 - column, height, size[2] - 1 - depth],
            _ => [depth, height, size[0] - 1 - column],
        }
    }
}

/// 画布和后台放置复用这份已变换的索引，避免非正方形建筑的宽深或镜像顺序不一致。
pub(super) struct Pattern {
    pub source: Arc<Blueprint>,
    pub size: [usize; 3],
    cells: Vec<u8>,
}

fn index([width, _, depth]: [usize; 3], [column, height, row]: [usize; 3]) -> usize {
    (height * depth + row) * width + column
}

fn local(point: [i32; 3], min: [i32; 3]) -> [usize; 3] {
    std::array::from_fn(|axis| (point[axis] - min[axis]) as usize)
}

pub(super) fn check_bounds(bounds: Selection) -> Result<()> {
    // 先用饱和乘法和无符号尺寸排除极端输入，再由编辑器检查世界边界、区段与区块总数。
    ensure!(
        bounds.size().iter().all(|&side| side <= MAX_SIDE) && bounds.volume() <= MAX_CELLS as u64,
        t(
            "蓝图最多 65,536 格，每边最多 256 格。",
            "Limit: 65,536 cells, up to 256 per side.",
        )
    );
    bounds.chunks()?;
    Ok(())
}

impl Blueprint {
    pub fn count(&self) -> usize {
        self.cells.len() - self.protected - self.unsupported - self.empty
    }

    pub fn validate(&self) -> Result<()> {
        // 不把磁盘文件视为可信输入。只接收本版结构，按边长验证后再计算索引和分配变换缓冲。
        let invalid = t(
            "蓝图尺寸、材料或计数无效。",
            "Invalid blueprint dimensions, materials or counts.",
        );
        ensure!(
            self.version == 1,
            t("蓝图格式不受支持。", "Unsupported blueprint format.")
        );
        ensure!(
            store::valid_name(&self.name),
            t("蓝图名称无效。", "Invalid blueprint name.")
        );
        ensure!(
            self.size
                .iter()
                .all(|&side| side > 0 && u64::from(side) <= MAX_SIDE)
                && self.cells.len() <= MAX_CELLS
                && self.size.map(usize::from).iter().product::<usize>() == self.cells.len(),
            invalid
        );
        ensure!((1..=255).contains(&self.palette.len()), invalid);
        let mut distinct = HashSet::new();
        for id in &self.palette {
            ensure!(
                id != "minecraft:air" && materials::allowed(id) && distinct.insert(id),
                invalid
            );
        }
        // 逐格检查索引以及实际引用，拒绝空蓝图、越界槽位和用虚假统计隐藏的额外材料。
        let mut used = vec![false; self.palette.len()];
        let mut omitted = 0;
        for &slot in &self.cells {
            if slot == 0 {
                omitted += 1;
            } else {
                *used.get_mut(usize::from(slot - 1)).context(invalid)? = true;
            }
        }
        ensure!(
            used.into_iter().all(|present| present)
                && self
                    .protected
                    .checked_add(self.unsupported)
                    .and_then(|sum| sum.checked_add(self.empty))
                    == Some(omitted),
            invalid
        );
        Ok(())
    }

    pub fn orient(self: &Arc<Self>, transform: Transform) -> Pattern {
        // 仅对已验证的蓝图运行；奇数次四分之一转后交换宽和深，最低角点始终固定。
        let original = self.size.map(usize::from);
        let mut size = original;
        if transform.turns % 2 == 1 {
            size.swap(0, 2);
        }
        let mut cells = vec![0; self.cells.len()];
        for (offset, &slot) in self.cells.iter().enumerate() {
            if slot == 0 {
                continue;
            }
            let row = offset / original[0];
            let point = [offset % original[0], row / original[2], row % original[2]];
            cells[index(size, transform.offset(point, original))] = slot;
        }
        Pattern {
            source: self.clone(),
            size,
            cells,
        }
    }
}

impl Pattern {
    pub fn bounds(&self, anchor: [i32; 3]) -> Selection {
        // 界面允许把落点拖到边界。超过世界范围的另一角只用于画框，提交前必经 check_bounds。
        Selection {
            min: anchor,
            max: std::array::from_fn(|axis| {
                anchor[axis].saturating_add(self.size[axis] as i32 - 1)
            }),
        }
    }

    /// 图片与真正放置使用同一张编号表。地表由高层覆盖低层，切片外不显示虚假的建筑。
    pub fn image(&self, level: Option<i32>) -> ColorImage {
        let [width, _, depth] = self.size;
        let mut image = ColorImage::filled([width, depth], Color32::TRANSPARENT);
        let colors: Vec<_> = self
            .source
            .palette
            .iter()
            .map(|id| materials::color(id))
            .collect();
        for (height, plane) in self.cells.chunks_exact(width * depth).enumerate() {
            if level.is_some_and(|value| value != height as i32) {
                continue;
            }
            for (pixel, &slot) in image.pixels.iter_mut().zip(plane) {
                if slot != 0 {
                    *pixel = colors[usize::from(slot - 1)];
                }
            }
        }
        image
    }
}

/// 一次只展开一个区域和一个区块。取样不创建会话文件，也不会在游戏持锁时拼接多个时刻的地形。
fn scan(
    world: &WorldRef,
    directory: DirectoryId,
    bounds: Selection,
    job: &Job,
    mut visit: impl FnMut([i32; 3], BlueprintCell<'_>, region::Fingerprint) -> Result<()>,
) -> Result<()> {
    job.check()?;
    check_bounds(bounds)?;
    let keys = bounds.chunks()?;
    let total = keys.len();
    let mut groups = BTreeMap::<Key, Vec<Key>>::new();
    for key in keys {
        groups.entry(region::location(key).0).or_default().push(key);
    }
    storage::checked(world, |root| {
        // 只认打开编辑器时绑定的主世界，不能复用浏览器正在查看的其他维度。
        let session = Session::existing(root)?;
        let (dir, _handles, id) = storage::overworld(root)?;
        let changed = t(
            "地形已变化，请刷新后重试。",
            "Terrain changed. Refresh and retry.",
        );
        ensure!(directory == id, changed);
        let level = region::level(root)?;
        let mut files = Vec::new();
        let mut done = 0;
        for (area, keys) in groups {
            job.check()?;
            let path = region::path(&dir, area);
            let (bytes, _) = region::read(&path)?;
            region::layout(&bytes)?;
            files.push((path, region::digest(&bytes)));
            for key in keys {
                job.check()?;
                // 缺失、重叠、外部区块和损坏的 NBT 均为整批失败，不能把它们当作透明空洞。
                let raw = region::unpack(&bytes, region::location(key).1)?;
                let fingerprint = region::digest(&raw);
                chunk::visit_blueprint(&raw, key, bounds, job, |point, cell| {
                    visit(point, cell, fingerprint)
                })?;
                done += 1;
                job.progress(t("核对蓝图方块", "Checking blueprint blocks"), done, total);
            }
        }
        // 区域跨文件时重新核对快照；会话锁不存在的世界尤其不能漏掉中途启动的游戏。
        for (path, fingerprint) in files {
            job.check()?;
            ensure!(
                region::fingerprint(&path, region::LIMIT)? == fingerprint,
                changed
            );
        }
        ensure!(
            region::level(root)? == level && storage::overworld(root)?.2 == id,
            changed
        );
        if let Some(session) = session {
            session.check(root)?;
        } else {
            ensure!(!exists(&root.join("session.lock"), false)?, changed);
        }
        job.check()
    })
}

pub(super) fn capture(
    world: &WorldRef,
    directory: DirectoryId,
    bounds: Selection,
    name: String,
    job: &Job,
) -> Result<Blueprint> {
    // 先限额再分配；只记录相对索引，库中没有世界路径、种子、实体、原始 NBT 或绝对坐标。
    check_bounds(bounds)?;
    let mut data = Blueprint {
        version: 1,
        name,
        size: bounds.size().map(|side| side as u16),
        palette: Vec::new(),
        cells: vec![0; bounds.volume() as usize],
        protected: 0,
        unsupported: 0,
        empty: 0,
    };
    let mut slots = BTreeMap::new();
    scan(world, directory, bounds, job, |point, cell, _| {
        match cell {
            BlueprintCell::Protected => data.protected += 1,
            BlueprintCell::Unsupported => data.unsupported += 1,
            BlueprintCell::Air(_) => data.empty += 1,
            BlueprintCell::Solid(id) => {
                // 同种材料只保存一次；任何新增材料也须能通过本机写入白名单复验。
                let slot = if let Some(&slot) = slots.get(id) {
                    slot
                } else {
                    let slot = u8::try_from(data.palette.len() + 1)?;
                    data.palette.push(id.to_owned());
                    slots.insert(id.to_owned(), slot);
                    slot
                };
                data.cells[index(data.size.map(usize::from), local(point, bounds.min))] = slot;
            }
        }
        Ok(())
    })?;
    ensure!(
        !data.palette.is_empty(),
        t(
            "没有可收录的普通方块。空气、实体、计划刻及复杂状态已排除。",
            "No ordinary blocks. Air, block entities, scheduled updates and complex states are excluded.",
        )
    );
    data.validate()?;
    Ok(data)
}

/// 只生成有原文和区块指纹的草稿项。任何碰撞都整批拒绝，已存在的草稿不会被自动覆盖。
pub(super) fn place(
    world: WorldRef,
    directory: DirectoryId,
    pattern: &Pattern,
    anchor: [i32; 3],
    replace: bool,
    mut changes: region::Changes,
    job: &Job,
) -> Result<(region::Plan, usize)> {
    let bounds = pattern.bounds(anchor);
    let previous = changes.len();
    let mut overwritten = 0;
    scan(
        &world,
        directory,
        bounds,
        job,
        |point, cell, fingerprint| {
            // 空气和排除格从不写入，也不要求原位置为空；即使孔洞里有箱子也会原样保留。
            let slot = pattern.cells[index(pattern.size, local(point, anchor))];
            if slot == 0 {
                return Ok(());
            }
            let target = &pattern.source.palette[usize::from(slot - 1)];
            ensure!(
                !changes.contains_key(&point),
                "{point:?} · {}",
                t(
                    "与当前草稿重叠，请移动蓝图。",
                    "Overlaps the draft. Move the blueprint."
                )
            );
            let original = match cell {
                BlueprintCell::Air(name) => name,
                BlueprintCell::Solid(name) if name == target => return Ok(()),
                BlueprintCell::Solid(name) if replace => {
                    overwritten += 1;
                    name
                }
                BlueprintCell::Solid(_) => bail!(
                    "{point:?} · {}",
                    t(
                        "已有方块。请移动蓝图或允许覆盖普通方块。",
                        "Occupied. Move the blueprint or allow ordinary block replacement."
                    )
                ),
                BlueprintCell::Protected | BlueprintCell::Unsupported => bail!(
                    "{point:?} · {}",
                    t(
                        "目标含受保护或复杂方块，已阻止整次放置。",
                        "Protected or complex block. Placement blocked."
                    )
                ),
            };
            changes.insert(
                point,
                region::Change {
                    original: original.to_owned(),
                    target: target.clone(),
                    fingerprint,
                },
            );
            Ok(())
        },
    )?;
    ensure!(
        changes.len() > previous,
        t(
            "目标位置的普通方块已相同。",
            "All target blocks already match."
        )
    );
    // 预览和提交共享同一份压缩补丁。再次读取时逐格核对原文、区块指纹和保护表，同时复核旧草稿。
    let plan = region::direct(world, directory, Arc::new(changes), job)?;
    Ok((plan, overwritten))
}
