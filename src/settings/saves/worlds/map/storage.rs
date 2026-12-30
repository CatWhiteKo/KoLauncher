//! 所有路径检查、文件访问和解压均留在后台任务内。每批只持有本次用到的目录与区域句柄。
use super::*;
use crate::library::DirectoryId;
use flate2::bufread;
use nbt::Tag;
use std::io::{Seek, SeekFrom};

pub(super) const CHUNK_LIMIT: usize = 8 * 1024 * 1024;
const LEVEL_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct WorldRef {
    pub item: Instance,
    pub dir: PathBuf,
    pub identity: DirectoryId,
}

pub(super) struct Landmarks {
    pub spawn: Option<[f64; 2]>,
    pub spawn_note: String,
    pub player: Option<[f64; 2]>,
    pub player_note: String,
    pub region: DirectoryId,
}

/// 检查点贯穿每一批读取。只允许实例 saves 的直接子目录，不接受父路径回跳和同名替换。
pub(super) fn checked<T>(world: &WorldRef, read: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    let _instance = guard(&world.item)?;
    ensure!(
        world.item.path.join(crate::mmc::pack::game_folder(&world.item.path)?) == world.item.game_dir(),
        "实例游戏目录已变化，请重新打开。"
    );
    let saves = world.item.game_dir().join("saves");
    let _saves = identify_directory(&saves)?;
    ensure!(
        world.dir.parent() == Some(saves.as_path()) && world.dir.file_name().is_some(),
        "地图目录不属于当前实例。"
    );
    let (_world, id) = identify_directory(&world.dir)?;
    ensure!(id == world.identity, "世界目录已变化，请重新打开。");
    let result = read(&world.dir)?;
    ensure!(
        identify_directory(&world.dir)?.1 == id,
        "读取期间世界目录发生变化。"
    );
    Ok(result)
}

/// 从世界根逐层打开目录，不直接跨过可能指向外部的中间目录。返回值保留整条路径的句柄。
fn descend(root: &Path, parts: &[&str]) -> Result<Option<(PathBuf, Vec<fs::File>, DirectoryId)>> {
    let mut path = root.to_owned();
    let mut handles = Vec::new();
    let mut last = None;
    for part in parts {
        path.push(part);
        if !exists(&path, true)? {
            return Ok(None);
        }
        let (handle, id) = identify_directory(&path)?;
        handles.push(handle);
        last = Some(id);
    }
    Ok(Some((path, handles, last.context("缺少目标子目录。")?)))
}

pub(super) type RegionDir = (PathBuf, Vec<fs::File>, DirectoryId);

/// 先逐级固定新版维度目录。只有确实不存在才继续查找另一种布局，拒绝绕过链接或权限错误。
pub(super) fn find_region(root: &Path, dimension: Dimension) -> Result<Option<RegionDir>> {
    for path in dimension.paths() {
        if let Some(region) = descend(root, &path.split('/').collect::<Vec<_>>())? {
            return Ok(Some(region));
        }
    }
    Ok(None)
}

// 编辑器始终使用这一固定入口，不能将地图面板当前选中的维度透传给写入层。
pub(super) fn overworld(root: &Path) -> Result<RegionDir> {
    find_region(root, Dimension::Overworld)?.context(tr("世界还没有主世界区域文件。"))
}

fn region_dir(root: &Path, dimension: Dimension) -> Result<RegionDir> {
    if dimension == Dimension::Overworld {
        return overworld(root);
    }
    find_region(root, dimension)?.with_context(|| {
        format!("{} · {}", dimension.title(), caption("尚未生成地形", "No saved terrain"))
    })
}

/// 先在路径层面排除链接和特殊文件，再对打开的句柄复核，避免打开时跟随替换后的链接。
fn open(path: &Path) -> Result<fs::File> {
    ensure!(exists(path, false)?, "文件不存在。");
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && io::regular(&metadata),
        "地图文件类型异常。"
    );
    Ok(file)
}

/// 对磁盘输入和展开结果分别限长，额外读一个字节用于区分刚好达到上限和实际超限。
fn limited(input: impl Read, max: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(max as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= max, "地图数据超出读取上限。");
    Ok(bytes)
}

fn unpack(bytes: Vec<u8>) -> Result<Vec<u8>> {
    if bytes.starts_with(&[31, 139]) {
        limited(GzDecoder::new(&bytes[..]), LEVEL_LIMIT)
    } else {
        Ok(bytes)
    }
}

fn dat(path: &Path) -> Result<Vec<u8>> {
    unpack(limited(open(path)?, LEVEL_LIMIT)?)
}

fn spawn(data: Tag<'_>, dimension: Dimension) -> Result<Option<[f64; 2]>> {
    let [point, x, z] = data.map_fields(["spawn", "SpawnX", "SpawnZ"])?;
    let (x, z) = if let Some(point) = point {
        if !dimension.matches(point.get("dimension")?)? {
            return Ok(None);
        }
        let pos = point
            .get("pos")?
            .context("缺少出生坐标。")?
            .map_position()?;
        (pos[0], pos[2])
    } else if dimension == Dimension::Overworld && let (Some(x), Some(z)) = (x, z) {
        (x.number()? as f64, z.number()? as f64)
    } else {
        return Ok(None);
    };
    // 出生点是方块索引，绘制在该方块的中心。
    Ok(Some([x + 0.5, z + 0.5]))
}

fn player(root: &Path, data: Tag<'_>, dimension: Dimension) -> Result<[f64; 2]> {
    let [embedded, uuid] = data.map_fields(["Player", "singleplayer_uuid"])?;
    // 独立玩家文件只按存档指定的 UUID 定位，不能用目录中第一个玩家替代当前玩家。
    let bytes;
    let player = if let Some(uuid) = uuid {
        // 整数数组已按大端排列，恰好就是 UUID 的十六个字节。字符串同样先解析再生成文件名。
        let id = if let Ok(bytes) = uuid.map_array(11) {
            uuid::Uuid::from_slice(bytes)?
        } else {
            uuid::Uuid::parse_str(&uuid.text()?)?
        };
        let (dir, _handles, _) = descend(root, &["players", "data"])?.context("缺少玩家目录。")?;
        bytes = dat(&dir.join(format!("{id}.dat")))?;
        Tag::root(&bytes)?
    } else {
        embedded.context(tr("存档没有单人玩家记录。"))?
    };
    let [pos, dim, new_pos, new_dim] =
        player.map_fields(["Pos", "Dimension", "pos", "dimension"])?;
    ensure!(
        dimension.matches(dim.or(new_dim))?,
        caption("玩家上次退出时不在此维度。", "The player was last saved in a different dimension.")
    );
    let [x, _, z] = pos.or(new_pos).context("缺少玩家坐标。")?.map_position()?;
    Ok([x, z])
}

/// 历史地图只读快照里的出生点，绝不向正在使用的世界借坐标或访问其他玩家的数据。
pub(super) fn snapshot_spawn(raw: Vec<u8>, seed: Option<i64>) -> Result<Option<[f64; 2]>> {
    ensure!(raw.len() <= LEVEL_LIMIT, "世界入口过大。");
    let bytes = unpack(raw)?;
    let data = Tag::root(&bytes)?.get("Data")?.context("缺少世界数据。")?;
    // 与世界目录扫描使用相同的种子优先级，两侧均核对清单声明，不能拿同名但不同种子的入口拼图。
    let [old, generation] = data.map_fields(["RandomSeed", "WorldGenSettings"])?;
    let mut actual = old.map(Tag::number).transpose()?;
    if let Some(settings) = generation {
        actual = settings.get("seed")?.map(Tag::number).transpose()?.or(actual);
    }
    ensure!(actual == seed, caption("快照入口与世界批次不符。", "Snapshot world identity mismatch."));
    // 出生位置仅用于首次构图，个别坐标损坏时仍可从快照区域位置表找到可用地形。
    Ok(spawn(data, Dimension::Overworld).ok().flatten())
}

pub(super) fn locate(world: &WorldRef, dimension: Dimension) -> Result<Landmarks> {
    checked(world, |root| {
        let (_, _handles, region) = region_dir(root, dimension)?;
        let bytes = dat(&root.join("level.dat"))?;
        let data = Tag::root(&bytes)?.get("Data")?.context("缺少世界数据。")?;
        // 个别位置标签损坏不能阻断地形读取，原因保留给相应定位按钮的悬浮提示。
        let (spawn, spawn_note) = match spawn(data, dimension) {
            Ok(Some(point)) => (Some(point), String::new()),
            Ok(None) => (None, caption("此维度没有出生点", "No spawn in this dimension").to_owned()),
            Err(reason) => (None, format!("{reason:#}")),
        };
        let (player, player_note) = match player(root, data, dimension) {
            Ok(point) => (Some(point), String::new()),
            Err(reason) => (None, format!("{reason:#}")),
        };
        Ok(Landmarks {
            spawn,
            spawn_note,
            player,
            player_note,
            region,
        })
    })
}

/// 只缓存本批区域文件的位置表，跳过第二扇区的时间戳。一个坏区域不影响相邻区域。
pub(super) struct Region {
    file: fs::File,
    table: [u8; 4096],
    len: u64,
}

/// 读取扇区时只取有效载荷。先分开内嵌数据和外部引用，三维编辑器可在打开 .mcc 前跳过它。
pub(super) enum Record {
    Inline { codec: u8, input: Vec<u8> },
    External { codec: u8 },
}

impl Record {
    /// 只有二维预览提供外部文件位置。两条路径共用解压器，返回完整的未压缩区块 NBT。
    pub(super) fn nbt(self, external: Option<(&Path, Key)>) -> Result<Vec<u8>> {
        self.decode_with(|| {
            let (dir, (x, z)) = external.context("三维编辑不支持外部 .mcc 区块。")?;
            let path = dir.join(format!("c.{x}.{z}.mcc"));
            limited(open(&path)?, CHUNK_LIMIT)
        })
    }

    /// 外部区块只能向本次来源请求。历史层传入的是同一份已验证清单，不会回退到本地文件。
    pub(super) fn decode_with(self, external: impl FnOnce() -> Result<Vec<u8>>) -> Result<Vec<u8>> {
        let (codec, input) = match self {
            Self::Inline { codec, input } => (codec, input),
            Self::External { codec } => (codec, external()?),
        };
        // 未压缩记录已经拥有独立缓冲，校验长度后直接移交，避免再复制一份。
        if codec == 3 {
            ensure!(input.len() <= CHUNK_LIMIT, "区块载荷过大。");
            return Ok(input);
        }
        decompress(codec, &input)
    }
}

impl Region {
    pub(super) fn load(dir: &Path, (rx, rz): Key) -> Result<Option<Self>> {
        let path = dir.join(format!("r.{rx}.{rz}.mca"));
        if !exists(&path, false)? {
            return Ok(None);
        }
        Ok(Some(Self::from_file(open(&path)?)?))
    }

    /// 仓库扫描使用更严格的本地只读句柄，位置表与地图解码共用长度和边界规则。
    pub(super) fn from_file(mut file: fs::File) -> Result<Self> {
        let len = file.metadata()?.len();
        ensure!(len >= 8192, "区域文件头不完整。");
        let mut table = [0; 4096];
        file.read_exact(&mut table)?;
        Ok(Self { file, table, len })
    }

    pub(super) fn occupied(&self, slot: usize) -> bool {
        self.table[slot * 4..slot * 4 + 4] != [0; 4]
    }

    /// 二维和三维共用同一份位置表、扇区边界及长度校验。零条目是未生成，绝不能补空气。
    pub(super) fn record(&mut self, (x, z): Key) -> Result<Option<Record>> {
        Self::read_at(&self.table, self.len, (x, z), |offset, bytes| {
            self.file.seek(SeekFrom::Start(offset))?;
            self.file.read_exact(bytes)?;
            Ok(())
        })
    }

    /// 两种来源共用扇区边界校验。回调只接收已验证的偏移与有上限的切片，不拼装整份区域文件。
    pub(super) fn read_at(
        table: &[u8; 4096],
        size: u64,
        (x, z): Key,
        mut read: impl FnMut(u64, &mut [u8]) -> Result<()>,
    ) -> Result<Option<Record>> {
        ensure!(size >= 8192, "区域文件头不完整。");
        // 负坐标必须向下整除。例如区块 -1 属于区域 -1 的第 31 列。
        let i = (z.rem_euclid(32) * 32 + x.rem_euclid(32)) as usize * 4;
        let entry = u32::from_be_bytes(table[i..i + 4].try_into()?);
        if entry == 0 {
            return Ok(None);
        }
        let offset = u64::from(entry >> 8) * 4096;
        let capacity = u64::from(entry & 255) * 4096;
        ensure!(
            offset >= 8192 && capacity != 0 && offset + 5 <= size,
            "区块扇区无效。"
        );
        let mut header = [0; 5];
        read(offset, &mut header)?;
        let len = u32::from_be_bytes(header[..4].try_into()?) as usize;
        ensure!(
            len > 0 && len as u64 + 4 <= capacity && offset + 4 + len as u64 <= size,
            "区块长度超出分配的扇区。"
        );

        // 最高位是外部标志，剩余七位才是压缩类型。外部记录在区域文件中没有数据体。
        let codec = header[4] & 127;
        if header[4] & 128 != 0 {
            ensure!(len == 1, "外部 .mcc 区块引用无效。");
            return Ok(Some(Record::External { codec }));
        }
        let mut input = vec![0; len - 1];
        read(offset + 5, &mut input)?;
        Ok(Some(Record::Inline { codec, input }))
    }

    fn read(&mut self, dir: &Path, key: Key, dimension: Dimension, layer: Option<i32>) -> Result<Tile> {
        let Some(record) = self.record(key)? else {
            return Ok(Tile::Missing);
        };
        let bytes = record.nbt(Some((dir, key)))?;
        let pixels = match layer {
            Some(y) => super::editor::slice(&bytes, key, y)?,
            None => terrain::surface(&bytes, key, dimension)?,
        };
        Ok(Tile::Loaded(pixels))
    }
}

/// 地图、吸管与方块编辑预览共用同一种解压上限，未知编码不做试探性读取。
pub(super) fn decompress(codec: u8, input: &[u8]) -> Result<Vec<u8>> {
    ensure!(input.len() <= CHUNK_LIMIT, "区块压缩载荷过大。");
    // 区域记录长度已经排除了扇区填充。直接借用切片解码，不让内部预读缓冲吞掉首个流之后的数据。
    let mut remaining = input;
    let bytes = match codec {
        1 => limited(bufread::GzDecoder::new(&mut remaining), CHUNK_LIMIT)?,
        2 => limited(bufread::ZlibDecoder::new(&mut remaining), CHUNK_LIMIT)?,
        3 => return Ok(input.to_vec()),
        4 => return super::lz4::decode(input, CHUNK_LIMIT),
        _ => anyhow::bail!("不支持区块压缩类型 {codec}。"),
    };
    // 首段 NBT 合法也不能代表整条记录合法，否则蓝图写回重压时会静默丢弃无法解释的尾部。
    ensure!(
        remaining.is_empty(),
        caption("区块压缩流后有多余数据。", "Unexpected data after the compressed chunk.")
    );
    Ok(bytes)
}

#[test]
fn world_map_rejects_trailing_chunk_payloads() -> Result<()> {
    use flate2::{Compression, read::{GzEncoder, ZlibEncoder}};

    // 两种流分别验证正常读取和尾随载荷；故意拼入第二份完整数据，首份 NBT 不应掩盖它。
    let raw = b"\x0a\0\0\0";
    let gzip = limited(GzEncoder::new(&raw[..], Compression::fast()), CHUNK_LIMIT)?;
    let zlib = limited(ZlibEncoder::new(&raw[..], Compression::fast()), CHUNK_LIMIT)?;
    for (codec, mut packet) in [(1, gzip), (2, zlib)] {
        assert_eq!(decompress(codec, &packet)?.as_slice(), raw);
        packet.extend_from_within(..);
        assert!(decompress(codec, &packet).is_err());
    }
    Ok(())
}

/// 同时只有一批在途。按可视中心排序后最多处理 96 项，耗时达到预算时交还已完成部分。
pub(super) fn batch(
    world: &WorldRef,
    dimension: Dimension,
    region: DirectoryId,
    keys: Vec<Key>,
    layer: Option<i32>,
    job: &Job,
) -> Result<Batch> {
    ensure!(dimension == Dimension::Overworld || layer.is_none(), "仅主世界允许编辑切片。");
    checked(world, |root| {
        let (dir, _handles, id) = region_dir(root, dimension)?;
        ensure!(region == id, "区域目录已变化，请重新打开。");
        let start = Instant::now();
        let mut regions = std::collections::HashMap::new();
        let mut result = Vec::new();
        for key @ (x, z) in keys.into_iter().take(96) {
            job.check()?;
            let r = (x.div_euclid(32), z.div_euclid(32));
            let file = regions.entry(r).or_insert_with(|| Region::load(&dir, r));
            let tile = match file {
                Ok(Some(file)) => file
                    .read(&dir, key, dimension, layer)
                    .unwrap_or_else(|e| Tile::Failed(format!("区块 {x}, {z} · {e:#}"))),
                Ok(None) => Tile::Missing,
                Err(e) => Tile::Failed(format!("区域 {}, {} · {e:#}", r.0, r.1)),
            };
            result.push((key, tile));
            if start.elapsed() >= Duration::from_millis(60) {
                break;
            }
        }
        ensure!(
            region_dir(root, dimension)?.2 == id,
            "读取期间区域目录发生变化。"
        );
        Ok(result)
    })
}
