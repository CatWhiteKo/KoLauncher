//! 存档切片始终保留原始编号。可见材质在另一份紧凑索引中合成，放置和撤销不需要重新加载磁盘。
use super::*;
use chunk::volume::{self, Volume};
use materials::{Kind, Texture};
use std::collections::HashMap;

/// 每个注册名的三面纹理只算一次。远处采用纹理平均色做抗闪烁，拾取仍按同一份像素透明度判断。
pub(super) struct Skin {
    pub tex: Texture,
    pub averages: [Color32; 3],
}

impl Skin {
    fn build(id: &str) -> Self {
        let tex = materials::texture(id);
        let averages = [&tex.top, &tex.side, &tex.bottom].map(|side| {
            let mut sums = [0_u32; 4];
            let mut n = 0;
            for c in side {
                if c.a() == 0 {
                    continue;
                }
                for (sum, v) in sums.iter_mut().zip(c.to_array()) {
                    *sum += u32::from(v);
                }
                n += 1;
            }
            let [r, g, b, a] = sums.map(|s| (s / n.max(1)) as u8);
            Color32::from_rgba_premultiplied(r, g, b, a)
        });
        Self { tex, averages }
    }
}

pub(super) struct Scene {
    pub base: Volume,
    pub voxels: Vec<u16>,
    pub skins: Vec<Skin>,
    pub kinds: Vec<Kind>,
    pub roof: Vec<i16>,
    pub sunlight: Vec<f32>,
    pub strides: [usize; 3],
    pub dims: [i32; 3],
    pub generation: u64,
    pub stale: bool,
    // ceiling 是用户截面之上的第一层，upper 进一步剔除整层空气。二者都是局部坐标。
    pub ceiling: i32,
    pub upper: i32,
    filled: Vec<usize>,
    ids: HashMap<String, u16>,
    draft_version: u64,
    plan: Option<Arc<region::Plan>>,
    plain: bool,
}

impl Scene {
    pub fn new(base: Volume) -> Result<Self> {
        let [w, h, d] = base.size;
        ensure!(
            w > 0
                && h > 0
                && d > 0
                && base.blocks.len() == w * h * d
                && base.protected.len() == base.blocks.len(),
            "地形体积和方块数量不一致。"
        );
        ensure!(
            base.names.len() >= 2
                && base.names.len() <= u16::MAX as usize
                && base
                    .blocks
                    .iter()
                    .all(|&id| (id as usize) < base.names.len()),
            "区域方块编号无效。"
        );
        let mut scene = Self {
            dims: base.size.map(|n| n as i32),
            strides: [1, w * d, w],
            voxels: base.blocks.clone(),
            roof: vec![-1; w * d],
            sunlight: vec![0.; w * d],
            ids: HashMap::new(),
            skins: Vec::new(),
            kinds: Vec::new(),
            generation: 0,
            draft_version: 0,
            plan: None,
            plain: false,
            stale: false,
            ceiling: h as i32,
            upper: h as i32,
            filled: vec![0; h],
            base,
        };
        for (i, id) in scene.base.names.iter().enumerate() {
            scene.ids.insert(id.clone(), i as u16);
            // 编号零从不表示空气。显示时允许穿过，编辑时不能向未读取的位置写入。
            let skin = Skin::build(if i == 0 { "minecraft:air" } else { id });
            scene.kinds.push(skin.tex.kind);
            scene.skins.push(skin);
        }
        scene.rebuild();
        Ok(scene)
    }

    #[inline(always)]
    pub fn local_index(&self, [x, y, z]: [i32; 3]) -> Option<usize> {
        if x as u32 >= self.dims[0] as u32
            || y as u32 >= self.dims[1] as u32
            || z as u32 >= self.dims[2] as u32
        {
            return None;
        }
        Some(x as usize + y as usize * self.strides[1] + z as usize * self.strides[2])
    }

    pub fn index(&self, pos: [i32; 3]) -> Option<usize> {
        self.local_index(std::array::from_fn(|i| pos[i] - self.base.min[i]))
    }

    pub fn point(&self, local: [i32; 3]) -> [i32; 3] {
        std::array::from_fn(|i| local[i] + self.base.min[i])
    }

    pub fn visible(&self, point: [i32; 3]) -> Option<&str> {
        if point[1] - self.base.min[1] >= self.ceiling {
            return None;
        }
        let id = self.voxels[self.index(point)?];
        (id != 0).then(|| self.base.names[id as usize].as_str())
    }

    pub fn original(&self, pos: [i32; 3]) -> Result<(&str, region::Fingerprint)> {
        let i = self
            .index(pos)
            .context("目标已超出当前加载范围，请将视图平移到目标附近。")?;
        let id = self.base.blocks[i];
        ensure!(id != 0, "目标位置没有已生成的区段，无法写入。");
        ensure!(
            !self.base.protected[i],
            "该格含方块实体或计划更新，已保护。"
        );
        let key = (pos[0].div_euclid(16), pos[2].div_euclid(16));
        let hash = *self
            .base
            .fingerprints
            .get(&key)
            .context("缺少区块来源，无法编辑。")?;
        Ok((&self.base.names[id as usize], hash))
    }

    fn material(&mut self, name: &str) -> Result<u16> {
        if let Some(&id) = self.ids.get(name) {
            return Ok(id);
        }
        let id = u16::try_from(self.base.names.len()).context("地形材料种类过多。")?;
        let skin = Skin::build(name);
        self.kinds.push(skin.tex.kind);
        self.skins.push(skin);
        self.ids.insert(name.to_owned(), id);
        self.base.names.push(name.to_owned());
        Ok(id)
    }

    /// 仅在完整载入、预览切换时重新统计逐层占用量。普通笔划分别更新被触及的少数列。
    fn rebuild(&mut self) {
        let pitch = self.strides[1];
        for (count, row) in self.filled.iter_mut().zip(self.voxels.chunks_exact(pitch)) {
            *count = row
                .iter()
                .filter(|&&id| id != 0 && self.kinds[id as usize] != Kind::Air)
                .count();
        }
        self.relight();
    }

    fn highest(&self) -> i32 {
        self.filled[..self.ceiling as usize]
            .iter()
            .rposition(|&n| n != 0)
            .map_or(0, |i| i as i32 + 1)
    }

    // 截面只裁切渲染和命中范围，调高后可立即看到原有方块。不会把被隐藏的部分改成空气。
    pub fn section(&mut self, level: Option<i32>) {
        let limit = level.map_or(self.dims[1], |y| {
            (y - self.base.min[1] + 1).clamp(0, self.dims[1])
        });
        if self.ceiling == limit {
            return;
        }
        self.ceiling = limit;
        self.relight();
        self.generation = self.generation.wrapping_add(1);
    }

    fn relight(&mut self) {
        self.upper = self.highest();
        self.roof.fill(-1);
        let page = self.strides[1];
        let mut missing = page;
        for y in (0..self.upper as usize).rev() {
            let layer = &self.voxels[page * y..page * (y + 1)];
            for (roof, &id) in self.roof.iter_mut().zip(layer) {
                if *roof >= 0 || id == 0 {
                    continue;
                }
                if matches!(
                    self.kinds[id as usize],
                    Kind::Solid | Kind::Glow | Kind::Leaves
                ) {
                    *roof = y as i16;
                    missing -= 1;
                }
            }
            if missing == 0 {
                break;
            }
        }
        self.shadows();
    }

    // 屋顶高度决定直射光能否到达表面。沿太阳的水平投影传播阴影，近邻落差由着色器补上接触阴影。
    fn shadows(&mut self) {
        let [w, _, d] = self.base.size;
        for z in 0..d {
            let mut horizon = -1_f32;
            for x in 0..w {
                let column = z * w + x;
                let diagonal = if z > 0 && x > 0 {
                    self.sunlight[column - w - 1] - 1.45
                } else {
                    -1.
                };
                horizon = (horizon - 1.13)
                    .max(diagonal)
                    .max(f32::from(self.roof[column]));
                self.sunlight[column] = horizon;
            }
        }
    }

    /// 改写表面时只重算命中列，再用同一张屋顶高度表更新太阳投影。校验失败之前不动可见格。
    fn partial(&mut self, draft: &Draft) -> Result<()> {
        let mut patches = Vec::with_capacity(draft.touched.len());
        for &pos in &draft.touched {
            let Some(index) = self.index(pos) else {
                continue;
            };
            let id = if let Some(change) = draft.changes.get(&pos) {
                if self
                    .original(pos)
                    .is_ok_and(|(name, hash)| hash == change.fingerprint && name == change.original)
                {
                    self.material(&change.target)?
                } else {
                    self.stale = true;
                    self.base.blocks[index]
                }
            } else {
                self.base.blocks[index]
            };
            patches.push((index, id));
        }
        let pitch = self.strides[1];
        for &(i, id) in &patches {
            let old = std::mem::replace(&mut self.voxels[i], id);
            let n = &mut self.filled[i / pitch];
            if self.kinds[old as usize] != Kind::Air {
                *n -= 1;
            }
            if self.kinds[id as usize] != Kind::Air {
                *n += 1;
            }
        }
        self.upper = self.highest();
        for (i, _) in patches {
            let col = i % pitch;
            self.roof[col] = (0..self.upper as usize)
                .rev()
                .find(|&y| {
                    let id = self.voxels[y * pitch + col];
                    matches!(
                        self.kinds[id as usize],
                        Kind::Solid | Kind::Glow | Kind::Leaves
                    )
                })
                .map_or(-1, |y| y as i16);
        }
        self.shadows();
        Ok(())
    }

    /// 仅在草稿、预览或对照状态变化后重建可见方块。已加载范围以外的改动保留在草稿内。
    pub fn sync(&mut self, draft: &mut Draft, preview: Option<&Preview>) -> Result<bool> {
        let plan = preview.filter(|p| !p.original).map(|p| &p.plan);
        // 混合预览的「原图」必须回到整个草稿之前，不能把先前拆放的部分当成磁盘原值。
        let plain =
            (draft.before || preview.is_some_and(|p| p.original)) && !draft.changes.is_empty();
        let same = match (self.plan.as_ref(), plan) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same && self.draft_version == draft.version && self.plain == plain {
            return Ok(false);
        }
        // 每次改动只在当前场景消费一次。新窗口、原图对照、存档冲突均回到不可变的磁盘基线。
        let delta = same
            && plan.is_none()
            && !self.plain
            && !plain
            && !self.stale
            && self.draft_version != 0
            && draft.touched.len() <= 1024
            && draft.version.wrapping_sub(self.draft_version) == draft.touched.len() as u64;
        if delta {
            self.partial(draft)?;
        } else if let Some(plan) = plan {
            // 显示的是即将提交的确切 NBT，撤销一次混合材质编辑时也可直接看到原有方块。
            let mut view = self.base.clone();
            for area in &plan.regions {
                for patch in &area.patches {
                    let slot = (patch.slot / 4) as i32;
                    let key = (area.key.0 * 32 + slot % 32, area.key.1 * 32 + slot / 32);
                    if !view.fingerprints.contains_key(&key) {
                        continue;
                    }
                    let payload = patch.record.get(5..).context("地形预览记录过短。")?;
                    let raw = storage::decompress(patch.record[4], payload)?;
                    volume::overlay(&mut view, key, &raw)?;
                }
            }
            // 预览调色板的顺序可能与已经切换过材料的画布不同，始终以注册名对齐。
            let mut remap = Vec::with_capacity(view.names.len());
            for (i, name) in view.names.iter().enumerate() {
                remap.push(if i == 0 { 0 } else { self.material(name)? });
            }
            for (shown, id) in self.voxels.iter_mut().zip(view.blocks) {
                *shown = remap[id as usize];
            }
            self.stale = false;
            self.rebuild();
        } else {
            // 完成全部可失败的名称映射后才交换缓冲，避免异常时拾取和已显示画面来自不同版本。
            let mut next = self.base.blocks.clone();
            let mut stale = false;
            if !plain {
                for (&pos, change) in &draft.changes {
                    let Some(index) = self.index(pos) else {
                        continue;
                    };
                    if !self.original(pos).is_ok_and(|(name, hash)| {
                        hash == change.fingerprint && name == change.original
                    }) {
                        stale = true;
                        continue;
                    }
                    next[index] = self.material(&change.target)?;
                }
            }
            self.voxels = next;
            self.stale = stale;
            self.rebuild();
        }
        draft.touched.clear();
        self.draft_version = draft.version;
        self.plain = plain;
        self.plan = plan.cloned();
        self.generation = self.generation.wrapping_add(1);
        Ok(true)
    }
}
