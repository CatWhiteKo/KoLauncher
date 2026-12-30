//! 按需读取本机时间线，映射到逻辑文件的字节区间。既不展开整个存档，也不长期占用库锁。
use super::*;
use std::collections::VecDeque;

/// 由地图在已固定的 saves/世界句柄内调用。收藏独立于游戏目录和清单，既不进入存档也不参与轮换。
pub(in crate::settings::saves::worlds) fn location_file<T>(
    item: &Instance,
    world: &Path,
    identity: DirectoryId,
    write: bool,
    job: &Job,
    action: impl FnOnce(String, Option<&Path>) -> Result<T>,
) -> Result<T> {
    job.check()?;
    let game = item.game_dir();
    ensure!(
        world.parent() == Some(game.join("saves").as_path()),
        "收藏目标不属于当前实例。"
    );
    let (directory, actual) = identify_directory(world)?;
    ensure!(identity == actual, "收藏目标已变化。");
    let (generation, _terrain) = Key::guarded_generation(world, &directory)?;
    let mut key = Key {
        folder: world
            .file_name()
            .and_then(|name| name.to_str())
            .context("世界目录名称无效。")?
            .to_owned(),
        seed: metadata(world)?.seed,
        generation: Some(generation.clone()),
    };
    // 与时间线共享批次衔接及跨进程库锁。只读地图不为从未收藏的实例初始化备份库。
    job.check()?;
    let vault = Vault::open(&game, write)?;
    if let Some(vault) = &vault {
        ensure!(
            vault.root.file_name().and_then(|name| name.to_str()) == Some(item.uuid.as_str()),
            "实例身份已变化。"
        );
        vault.bind(&mut key)?;
    }
    let scope = hash(format!("{}:{}", item.uuid, key.id()?).as_bytes());
    let Some(vault) = vault else {
        ensure!(!write, "无法打开本地收藏库。");
        return action(scope, None);
    };
    // 禁止使用原世界名作为文件名；独立非摘要子目录不会被自动备份识别为世界策略。
    let root = vault.root.join("map-pins");
    let Some(_root) = child(&root, write)? else {
        return action(scope, None);
    };
    let path = root.join(format!("{scope}.json"));
    job.check()?;
    if write {
        let _instance = guard(item)?;
        let (current, actual) = identify_directory(world)?;
        ensure!(
            identity == actual
                && Key::generation(world, &current)? == generation
                && metadata(world)?.seed == key.seed,
            "保存坐标前世界已发生变化，请刷新。"
        );
    }
    action(scope, Some(&path))
}

/// 面板只保存实例身份、同一世界的完整键及两份清单摘要，外部 ZIP 不具备这种身份。
#[derive(Clone)]
pub(in crate::settings::saves::worlds) struct Pair {
    item: Instance,
    key: Key,
    ids: [String; 2],
}

impl Pair {
    pub(in crate::settings::saves::worlds::timeline) fn new(
        item: &Instance,
        key: &Key,
        ids: [String; 2],
    ) -> Self {
        Self {
            item: item.clone(),
            key: key.clone(),
            ids,
        }
    }

    /// 每批重新核对实例、库路径与两级目录。历史可以独立于原存档存在，绝不按名称查找现存世界。
    fn locked<T>(&self, read: impl FnOnce(&Path, [DirectoryId; 2]) -> Result<T>) -> Result<T> {
        let _instance = guard(&self.item)?;
        ensure!(
            self.item
                .path
                .join(crate::mmc::pack::game_folder(&self.item.path)?)
                == self.item.game_dir(),
            "实例游戏目录已变化，请重新打开。"
        );
        let vault = Vault::open(&self.item.game_dir(), false)?.context("世界备份库已移走。")?;
        ensure!(
            vault.root.file_name().and_then(|name| name.to_str()) == Some(self.item.uuid.as_str()),
            "实例与世界备份库不匹配。"
        );
        let home = vault.root.join(self.key.id()?);
        let (_home, base) = identify_directory(&home)?;
        let (_pool, chunks) = identify_directory(&home.join("chunks"))?;
        let result = read(&home, [base, chunks])?;
        ensure!(
            identify_directory(&home)?.1 == base
                && identify_directory(&home.join("chunks"))?.1 == chunks,
            "读取期间世界备份目录已变化。"
        );
        Ok(result)
    }

    pub(in crate::settings::saves::worlds) fn open(&self, job: &Job) -> Result<Snapshots> {
        job.check()?;
        ensure!(
            self.key.generation.is_some() && self.ids[0] != self.ids[1],
            "请选择同一世界批次的两个不同时间点。"
        );
        self.locked(|home, identity| {
            let load = |id: &str| -> Result<Manifest> {
                job.check()?;
                // 与恢复入口共用完整的摘要、键、文件数量、路径和分块长度校验，不信任列表旧值。
                let mut data = Manifest::read(home, &self.key, id)?;
                job.check()?;
                // 不在预览会话中保留玩家文件、统计、数据包或其他与地图无关的条目。
                data.files.retain(|name, _| {
                    name == "level.dat" || name.ends_with(".mca") || name.ends_with(".mcc")
                });
                Ok(data)
            };
            Ok(Snapshots {
                pair: self.clone(),
                identity,
                layers: [load(&self.ids[0])?, load(&self.ids[1])?],
                cache: VecDeque::new(),
            })
        })
    }
}

/// 两侧共用经摘要验证的只读块缓存。所有权在后台任务间交接，不需要跨帧持有文件或互斥锁。
pub(in crate::settings::saves::worlds) struct Snapshots {
    pair: Pair,
    identity: [DirectoryId; 2],
    layers: [Manifest; 2],
    cache: VecDeque<(String, Vec<u8>)>,
}

impl Snapshots {
    pub(in crate::settings::saves::worlds) fn read<T>(
        &mut self,
        job: &Job,
        read: impl FnOnce(&mut Reader<'_>) -> Result<T>,
    ) -> Result<T> {
        job.check()?;
        self.pair.locked(|home, identity| {
            ensure!(self.identity == identity, "世界备份目录已被替换。");
            // 清单已按内容摘要固定在内存中。轮换移走任意一侧时立即停止，不换用其他时间点。
            for id in &self.pair.ids {
                ensure!(
                    exists(&home.join(format!("{id}.json")), false)?,
                    "所选时间点已被移走。"
                );
            }
            let mut reader = Reader {
                pool: home.join("chunks"),
                layers: &self.layers,
                cache: &mut self.cache,
                job,
            };
            let result = read(&mut reader)?;
            job.check()?;
            Ok(result)
        })
    }
}

pub(in crate::settings::saves::worlds) struct Reader<'a> {
    pool: PathBuf,
    layers: &'a [Manifest; 2],
    cache: &'a mut VecDeque<(String, Vec<u8>)>,
    job: &'a Job,
}

impl Reader<'_> {
    pub(in crate::settings::saves::worlds) fn seed(&self) -> Option<i64> {
        self.layers[0].key.seed
    }

    /// 清单内使用正斜线，名称仅作键查询；唯一用于磁盘访问的分量是校验过的块摘要。
    pub(in crate::settings::saves::worlds) fn names(
        &self,
        side: usize,
    ) -> impl Iterator<Item = &str> {
        self.layers[side].files.keys().map(String::as_str)
    }

    pub(in crate::settings::saves::worlds) fn size(&self, side: usize, name: &str) -> Option<u64> {
        self.layers[side].files.get(name).map(|file| file.size)
    }

    /// 小型入口和外部区块由调用者分别指定上限；区域文件只允许通过区间读取接口访问。
    pub(in crate::settings::saves::worlds) fn file(
        &mut self,
        side: usize,
        name: &str,
        limit: usize,
    ) -> Result<Vec<u8>> {
        let size = self.size(side, name).context("快照缺少所需文件。")?;
        ensure!(size <= limit as u64, "快照文件超出地图读取上限。");
        let mut bytes = vec![0; size as usize];
        self.range(side, name, 0, &mut bytes)?;
        Ok(bytes)
    }

    pub(in crate::settings::saves::worlds) fn range(
        &mut self,
        side: usize,
        name: &str,
        mut offset: u64,
        mut output: &mut [u8],
    ) -> Result<()> {
        let file = self.layers[side]
            .files
            .get(name)
            .context("快照缺少地形文件。")?;
        ensure!(
            offset <= file.size && output.len() as u64 <= file.size - offset,
            "区块超出备份文件边界。"
        );
        while !output.is_empty() {
            self.job.check()?;
            let index = (offset / BLOCK) as usize;
            let within = (offset % BLOCK) as usize;
            let id = &file.blocks[index];
            let length = BLOCK.min(file.size - index as u64 * BLOCK);
            // 缓存最多八个 4 MiB 块。相邻区块和两个时间点的未改部分可以复用同一份验证结果。
            if let Some(slot) = self.cache.iter().position(|(cached, _)| cached == id) {
                let block = self.cache.remove(slot).context("历史分块缓存失效。")?;
                self.cache.push_front(block);
            } else {
                if self.cache.len() >= 8 {
                    self.cache.pop_back();
                }
                let bytes = verified(&self.pool, id, length)?;
                self.cache.push_front((id.clone(), bytes));
            }
            let block = &self.cache[0].1;
            ensure!(block.len() as u64 == length, "快照分块长度冲突。");
            // 区块可能跨过分块边界；只复制相交范围，下一轮独立核验后一块。
            let count = (block.len() - within).min(output.len());
            let (part, rest) = output.split_at_mut(count);
            part.copy_from_slice(&block[within..within + count]);
            output = rest;
            offset += count as u64;
        }
        Ok(())
    }
}

#[test]
fn snapshot_map_ranges_isolate_layers_and_verify_blocks() -> Result<()> {
    // 两份清单共享前一个块，区域记录尾部跨入各自不同的第二块。仅写临时块池，不恢复世界。
    let temp = tempfile::tempdir()?;
    let pool = temp.path().to_owned();
    let write = |data: &[u8]| -> Result<String> {
        let id = hash(data);
        fs::write(pool.join(&id), data)?;
        Ok(id)
    };
    let common = write(&vec![7; BLOCK as usize])?;
    let path = "region/r.-1.0.mca";
    let layer = |tail: &[u8]| -> Result<Manifest> {
        let record = FileRecord {
            size: BLOCK + tail.len() as u64,
            blocks: vec![common.clone(), write(tail)?],
        };
        Ok(Manifest {
            key: Key {
                folder: "Test".into(),
                seed: Some(0),
                generation: Some(hash(b"test")),
            },
            created: 0,
            automatic: false,
            before_edit: false,
            name: String::new(),
            version: String::new(),
            played: None,
            ticks: None,
            added: 0,
            files: BTreeMap::from([(path.to_owned(), record)]),
        })
    };
    let layers = [layer(&[1, 2])?, layer(&[3, 4])?];
    let job = Job::new(&Context::default(), "时间线区间读取");
    let mut cache = VecDeque::new();
    let mut reader = Reader {
        pool: pool.clone(),
        layers: &layers,
        cache: &mut cache,
        job: &job,
    };
    let mut bytes = [0; 4];
    reader.range(0, path, BLOCK - 2, &mut bytes)?;
    assert_eq!(bytes, [7, 7, 1, 2]);
    reader.range(1, path, BLOCK - 2, &mut bytes)?;
    assert_eq!(bytes, [7, 7, 3, 4]);
    assert!(reader.range(0, path, BLOCK - 1, &mut bytes).is_err());
    // 清空缓存后模拟磁盘块损坏，另一侧的正确内容不能被用来填补坏块。
    reader.cache.clear();
    fs::write(pool.join(hash(&[1, 2])), [3, 4])?;
    assert!(reader.range(0, path, BLOCK - 2, &mut bytes).is_err());
    Ok(())
}
