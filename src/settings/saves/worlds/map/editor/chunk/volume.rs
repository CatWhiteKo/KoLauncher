//! 三维编辑器的只读数据窗口。横向按整区块取样，纵向按方块裁剪，不在缺失区段中生成空气。
use super::*;
use column::Column;

mod cache;
mod column;

const SIDE: usize = 9;
const WIDTH: usize = SIDE * 16;
const HEIGHT: usize = 128;
// 区段 Y 是有符号字节，不按某个游戏版本假定世界的地面、海平面或建造高度。
const MIN_Y: i32 = -2048;
const MAX_Y: i32 = 2047;
// 场景按名称表长度校验 u16 上限，两个保留项也计入总长度。
const MAX_NAMES: usize = u16::MAX as usize;
const AIR: &str = "minecraft:air";
const NAME_LIMIT: usize = 4 * 1024 * 1024;
// 确定首次地表前要暂存相邻列。即使区块内容异常庞大，也不能让单个窗口无限持有缓存引用。
const WINDOW_LIMIT: usize = 48 * 1024 * 1024;

/// 后台磁盘解码保留整列以便平移复用，撤销预览只展开与当前窗口相交的区段。
enum Decode<'a> {
    Load(&'a Job),
    Preview(Selection),
}

#[derive(Clone)]
pub(in crate::settings::saves::worlds::map::editor) struct Volume {
    /// 原点和尺寸使用 XYZ，格子数组采用 YZX 顺序，连续的 16 个 X 可以整行拷入。
    pub min: [i32; 3],
    pub size: [usize; 3],
    pub blocks: Vec<u16>,
    pub protected: Vec<bool>,
    /// 0 表示不可用，1 只表示原版空气。洞穴空气、虚空空气和模组名称独立编号。
    pub names: Vec<String>,
    /// 仅代表本轮从磁盘读到的原文。撤销预览不改变用于并发校验的基线。
    pub fingerprints: HashMap<Key, [u8; 32]>,
    pub focus: [i32; 3],
    pub warning: Option<String>,
}

/// 错误可能含有来自存档的长字符串，只保留第一条简短原因和各类计数。
fn short(text: &str) -> String {
    text.chars().take(160).collect()
}

#[derive(Default)]
struct Warnings {
    missing: usize,
    external: usize,
    invalid: usize,
    partial: usize,
    limited: usize,
    reason: Option<String>,
}

impl Warnings {
    fn note(&mut self, key: Key, text: &str) {
        self.reason
            .get_or_insert_with(|| format!("区块 ({}, {}) · {}", key.0, key.1, short(text)));
    }

    fn message(&self) -> Option<String> {
        let mut parts = Vec::new();
        for (count, label) in [
            (self.missing, "个未生成"),
            (self.external, "个外部 .mcc 已跳过"),
            (self.invalid, "个无法读取"),
            (self.partial, "个含损坏区段"),
            (self.limited, "个超过读取预算"),
        ] {
            if count > 0 {
                parts.push(format!("{count} {label}"));
            }
        }
        if parts.is_empty() {
            return None;
        }
        let mut message = format!("部分区块不可用 · {}", parts.join("，"));
        if let Some(reason) = &self.reason {
            message.push_str(" · ");
            message.push_str(reason);
        }
        Some(message)
    }
}

/// 仅构建或覆盖时持有反向索引。交付的 Volume 不携带第二份名称表，克隆预览也无需复制它。
struct Names {
    ids: HashMap<String, u16>,
    bytes: usize,
}

impl Names {
    fn from_volume(volume: &Volume) -> Result<Self> {
        ensure!(
            volume.names.first().is_some_and(String::is_empty)
                && volume.names.get(1).is_some_and(|name| name == AIR),
            "三维窗口缺少保留的方块编号。"
        );
        let mut ids = HashMap::new();
        let mut bytes = 0;
        for (i, name) in volume.names.iter().enumerate() {
            ensure!(name.len() <= NAME_LIMIT - bytes, "三维窗口方块名称过长。");
            bytes += name.len();
            ids.entry(name.clone()).or_insert(u16::try_from(i)?);
        }
        Ok(Self { ids, bytes })
    }

    /// 先计算本次真正需要的编号，再一次性追加。超限时不修改原表，避免反复预览堆积重复名称。
    fn merge(
        &mut self,
        names: &mut Vec<String>,
        column: &Column,
        bounds: Selection,
    ) -> Result<Vec<u16>> {
        let mut remap = vec![0; column.names.len()];
        for band in &column.bands {
            let low = band.base.max(bounds.min[1]);
            let high = (band.base + 15).min(bounds.max[1]);
            if low > high {
                continue;
            }
            // 顶底区段常常只显示一部分，窗口外的矿物或建筑不占用当前名称表。
            let visible = if band.ids.len() == 1 {
                &band.ids[..]
            } else {
                let start = (low - band.base) as usize * 256;
                let end = (high + 1 - band.base) as usize * 256;
                &band.ids[start..end]
            };
            for &id in visible {
                remap[usize::from(id)] = 1;
            }
        }
        let mut additions = Vec::new();
        let mut bytes = self.bytes;
        for (slot, name) in remap.iter_mut().zip(&column.names) {
            if *slot == 0 {
                continue;
            }
            if let Some(&id) = self.ids.get(name) {
                *slot = id;
            } else {
                ensure!(
                    name.len() <= NAME_LIMIT - bytes,
                    "三维窗口方块名称超过 4 MiB。"
                );
                bytes += name.len();
                let next = names.len() + additions.len();
                ensure!(next < MAX_NAMES, "三维窗口方块种类过多。");
                *slot = next as u16;
                additions.push(name);
            }
        }
        // 每个区块的本地字典已按完整 ID 去重，故 additions 内也没有重复项。
        for name in additions {
            self.ids.insert(name.clone(), names.len() as u16);
            names.push(name.clone());
        }
        self.bytes = bytes;
        Ok(remap)
    }
}

impl Volume {
    /// 先按区块号判断相交，避免对窗口外的极端坐标做有溢出的乘法。支持边缘只有部分格子相交。
    fn intersection(&self, key: Key) -> Result<Option<Selection>> {
        if self.size.contains(&0) {
            return Ok(None);
        }
        let mut bounds = Selection {
            min: self.min,
            max: self.min,
        };
        for axis in 0..3 {
            bounds.max[axis] = self.min[axis]
                .checked_add(i32::try_from(self.size[axis] - 1)?)
                .context("三维窗口坐标越界。")?;
        }
        for (axis, chunk) in [(0, key.0), (2, key.1)] {
            if !(bounds.min[axis].div_euclid(16)..=bounds.max[axis].div_euclid(16)).contains(&chunk)
            {
                return Ok(None);
            }
            clip(&mut bounds, axis, chunk)?;
        }
        Ok(Some(bounds))
    }

    fn offset(&self, [x, y, z]: [i32; 3]) -> usize {
        let dx = (x - self.min[0]) as usize;
        let dy = (y - self.min[1]) as usize;
        let dz = (z - self.min[2]) as usize;
        (dy * self.size[2] + dz) * self.size[0] + dx
    }

    /// 首次加载和撤销预览走同一条拷贝路径。所有可能失败的检查均在改写数组之前完成。
    fn put(
        &mut self,
        column: &Column,
        bounds: Selection,
        names: &mut Names,
        replace: bool,
    ) -> Result<()> {
        let remap = names.merge(&mut self.names, column, bounds)?;
        let [x0, y0, z0] = bounds.min;
        let [x1, y1, z1] = bounds.max;
        let width = (x1 - x0 + 1) as usize;
        if replace {
            // 新快照可能不再具有某个区段或实体，先清掉这个区块在窗口内的全部旧值。
            for y in y0..=y1 {
                for z in z0..=z1 {
                    let dst = self.offset([x0, y, z]);
                    self.blocks[dst..dst + width].fill(0);
                    self.protected[dst..dst + width].fill(false);
                }
            }
        }
        for band in &column.bands {
            for y in y0.max(band.base)..=y1.min(band.base + 15) {
                for z in z0..=z1 {
                    let pos = [x0, y, z];
                    let dst = self.offset(pos);
                    let row = &mut self.blocks[dst..dst + width];
                    if band.ids.len() == 1 {
                        row.fill(remap[usize::from(band.ids[0])]);
                    } else {
                        // 复用编辑器的欧几里得余数计算，-1 在三个方向都属于局部编号 15。
                        let src = index(pos);
                        for (cell, &id) in row.iter_mut().zip(&band.ids[src..src + width]) {
                            *cell = remap[usize::from(id)];
                        }
                    }
                }
            }
        }
        // 方块实体、方块计划刻和流体计划刻只标记实际读到的格子，未读部分始终不可用。
        for &pos in &column.protected {
            if (0..3).all(|axis| (bounds.min[axis]..=bounds.max[axis]).contains(&pos[axis])) {
                let dst = self.offset(pos);
                self.protected[dst] = self.blocks[dst] != 0;
            }
        }
        Ok(())
    }
}

/// 在内存预览副本中覆盖单个区块。窗口之外直接忽略，不读磁盘、不更新原始指纹和相机定位。
pub(in crate::settings::saves::worlds::map::editor) fn overlay(
    volume: &mut Volume,
    key: Key,
    bytes: &[u8],
) -> Result<()> {
    let Some(bounds) = volume.intersection(key)? else {
        return Ok(());
    };
    let count = volume.size.into_iter().try_fold(1usize, usize::checked_mul);
    ensure!(
        count == Some(volume.blocks.len()) && count == Some(volume.protected.len()),
        "三维窗口格子数组长度不符。"
    );
    let column = Column::decode(bytes, key, Decode::Preview(bounds))?;
    // 磁盘浏览可显示局部有效的地形，但撤销预览不能无提示地展示一份残缺的替换结果。
    if let Some(issue) = &column.issue {
        bail!("无法完整预览区块 ({}, {}) · {issue}", key.0, key.1);
    }
    let mut names = Names::from_volume(volume)?;
    volume.put(&column, bounds, &mut names, true)
}

/// 用中心到区块边界的最短距离排序，跨负坐标或落在区块边缘时同样优先最近的实际列。
fn distance((x, z): Key, center: [i32; 2]) -> i32 {
    let delta = |block: i32, start: i32| block - block.clamp(start, start + 15);
    delta(center[0], x * 16).pow(2) + delta(center[1], z * 16).pow(2)
}

/// 只裁到区段 Y 能表示的绝对边界，不把请求高度偷偷改成海平面或附近另一个世界的高度。
fn bottom(y: i32) -> i32 {
    (y - HEIGHT as i32 / 2).clamp(MIN_Y, MAX_Y + 1 - HEIGHT as i32)
}

pub(in crate::settings::saves::worlds::map::editor) fn load(
    world: &WorldRef,
    directory: DirectoryId,
    center: [i32; 2],
    height: Option<i32>,
    job: &Job,
) -> Result<Volume> {
    job.check()?;
    ensure!(
        height.is_none_or(|y| (MIN_Y..=MAX_Y).contains(&y)),
        "请求高度超出区段范围。"
    );
    ensure!(
        center.iter().all(|v| (-30_000_000..30_000_000).contains(v)),
        "请求坐标超出主世界边界。"
    );
    // 只在世界边界附近向内移动整个窗口，其他位置按中心区块向两边各取四个区块。
    let [cx, cz] = center.map(|v| {
        (v.div_euclid(16) - SIDE as i32 / 2).clamp(-30_000_000 / 16, 30_000_000 / 16 - SIDE as i32)
    });
    let mut keys = Vec::with_capacity(SIDE * SIDE);
    for z in cz..cz + SIDE as i32 {
        for x in cx..cx + SIDE as i32 {
            keys.push((x, z));
        }
    }
    keys.sort_by_key(|&key| distance(key, center));
    storage::checked(world, |root| {
        let (dir, _handles, actual) = storage::overworld(root)?;
        ensure!(actual == directory, "主世界区域目录已变化，请重新打开。");
        let mut sources = cache::Sources::new(&dir, directory);
        let mut warnings = Warnings::default();
        let mut columns = Vec::with_capacity(keys.len());
        let mut used = 0;
        let mut best = None;
        // 首次定位需要真实最高地表。之后按指定高度裁剪，避免把地下视角强制拉回地面。
        let range = height.map_or([MIN_Y, MAX_Y], |y| {
            let start = bottom(y);
            [start, start + HEIGHT as i32 - 1]
        });
        for (i, key) in keys.into_iter().enumerate() {
            job.check()?;
            let read = sources.read(key, job);
            // 区块解码中途取消必须直接结束整个任务，不能作为坏区块吞掉取消信号。
            job.check()?;
            match read {
                Ok(cache::Entry::Missing) => warnings.missing += 1,
                Ok(cache::Entry::External) => warnings.external += 1,
                Err(error) => {
                    warnings.invalid += 1;
                    warnings.note(key, &format!("{error:#}"));
                }
                Ok(cache::Entry::Ready(column)) => {
                    if used + column.cost > WINDOW_LIMIT {
                        warnings.limited += 1;
                    } else {
                        if let Some(note) = &column.issue {
                            warnings.partial += 1;
                            warnings.note(key, note);
                        }
                        // 只有可能更近的区块才需要搜地表，中心列命中后不再扫描其余地表。
                        if best.is_none_or(|(d, _)| distance(key, center) < d) {
                            column.nearest(key, center, range, &mut best);
                        }
                        used += column.cost;
                        columns.push((key, column));
                    }
                }
            }
            job.progress("读取三维地形", i + 1, SIDE * SIDE);
        }
        job.check()?;
        let Some((_, focus)) = best else {
            let reason = warnings
                .message()
                .unwrap_or_else(|| "没有可见的方块表面".to_owned());
            if let Some(y) = height {
                bail!("Y={y} 附近没有可用的主世界地形，请更换高度或位置。{reason}");
            }
            bail!("附近没有完整生成的现代主世界地形，请先在游戏中生成或升级区块。{reason}");
        };

        // XYZ 尺寸固定，数组只分配一次。尚未生成、缺失、受损及窗口外的内容不会被标成空气。
        let mut volume = Volume {
            min: [cx * 16, bottom(height.unwrap_or(focus[1])), cz * 16],
            size: [WIDTH, HEIGHT, WIDTH],
            blocks: vec![0; WIDTH * HEIGHT * WIDTH],
            protected: vec![false; WIDTH * HEIGHT * WIDTH],
            names: vec![String::new(), AIR.to_owned()],
            fingerprints: HashMap::with_capacity(columns.len()),
            focus,
            warning: None,
        };
        // 优先收录实际定位点所在区块，即使极端存档耗尽名称预算，也不能返回悬空焦点。
        let focus_key = (focus[0].div_euclid(16), focus[2].div_euclid(16));
        columns.sort_by_key(|(key, _)| *key != focus_key);
        let mut names = Names::from_volume(&volume)?;
        for (key, column) in columns {
            job.check()?;
            let Some(bounds) = volume.intersection(key)? else {
                continue;
            };
            if !column
                .bands
                .iter()
                .any(|band| band.base <= bounds.max[1] && band.base + 15 >= bounds.min[1])
            {
                continue;
            }
            match volume.put(&column, bounds, &mut names, false) {
                Ok(()) => {
                    volume.fingerprints.insert(key, column.fingerprint);
                }
                Err(error) if key != focus_key => {
                    warnings.limited += 1;
                    warnings.note(key, &format!("{error:#}"));
                }
                Err(error) => return Err(error),
            }
        }
        volume.warning = warnings.message();
        // 读取期间若主世界路径切换了拼写或目录身份，即使缓存命中也不能交付旧地形。
        job.check()?;
        let (current, _again, id) = storage::overworld(root)?;
        ensure!(
            current == dir && id == directory,
            "读取期间主世界区域目录发生变化。"
        );
        Ok(volume)
    })
}
