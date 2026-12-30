//! 从所选实例的 saves 读取世界。读取和压缩在后台执行，单个损坏的存档仍可打开目录或导出。
mod catalog;
mod inspect;
mod map;
mod stats;
pub(super) mod timeline;
pub(in crate::settings) use catalog::Catalog;
pub(in crate::settings) use map::Edits;
use inspect::Inspector;
use super::*;
use crate::library::DirectoryId;
use flate2::read::GzDecoder;
use jiff::Timestamp;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Worlds {
    pub(super) quick: Option<Quick>,
    rows: Vec<World>,
    images: Vec<Picture>,
    search: String,
    // 时间线拥有独立的异步查询，恢复仍走原有的暂存世界发布流程。
    timeline: Option<timeline::Panel>,
    // 地图和编辑器固定到点击时的存档目录和物理编号，刷新只重读磁盘内容，不丢弃窗口草稿。
    inspector: Option<Inspector>,
    scan: Option<Task<Vec<World>>>,
    scan_error: Option<String>,
    transfer: Option<Task<Option<archive::Transfer>>>,
    initialized: bool,
    busy: bool,
    // 确认时锁定原目录的物理身份，不能只记住可能在刷新后改变的列表序号。
    remove: Option<(PathBuf, crate::library::DirectoryId, String)>,
    notice: Option<(Instant, String)>,
}

struct World {
    dir: PathBuf,
    identity: crate::library::DirectoryId,
    title: String,
    // 仅缓存原始版本和目录。模式名与损坏提示在绘制时按当前语言补上。
    details: String,
    search: String,
    date: String,
    info: Info,
    error: Option<String>,
}

impl World {
    /// 实例世界页和全局世界页共用副标题。仅翻译从游戏模式编号得到的固定标签。
    fn subtitle(&self) -> std::borrow::Cow<'_, str> {
        if self.error.is_some() {
            return tr("无法读取存档信息").into();
        }
        match self.info.mode.map(tr) {
            Some(mode) if self.details.is_empty() => mode.into(),
            Some(mode) => format!("{mode}   ·   {}", self.details).into(),
            None => self.details.as_str().into(),
        }
    }
}

/// 两种语言的模式均可搜到，切换语言无需重新扫描磁盘。原始标题和目录绝不作为翻译键。
fn world_search(title: &str, details: &str, label: Option<&'static str>) -> String {
    let mut search = format!("{title} {details}");
    if let Some(label) = label {
        search.push(' ');
        search.push_str(label);
        search.push(' ');
        search.push_str(crate::locale::english_text(label));
    }
    search.to_lowercase()
}

#[test]
fn world_search_keeps_names_and_indexes_both_mode_labels() {
    // 名称与词条同名时不能被当成模式翻译，也不能把译名加进搜索结果。
    let search = world_search("冒险", "版本   ·   创造", Some("生存"));
    assert!(search.contains("冒险 版本   ·   创造"));
    assert!(search.contains("生存") && search.contains("survival"));
    assert!(!search.contains("adventure") && !search.contains("creative"));
}

/// 在检查子文件前就固定世界目录，避免检查间隙被换成指向实例外的目录联接。
fn open_world(dir: &Path) -> Result<Option<(fs::File, DirectoryId)>> {
    let meta = fs::symlink_metadata(dir)?;
    if !io::regular(&meta) || !meta.is_dir() {
        return Ok(None);
    }
    let world = identify_directory(dir)?;
    Ok(exists(&dir.join("level.dat"), false)?.then_some(world))
}

/// 扫描和取图之间目录可能被替换。逐级持有普通目录句柄，只读扫描时的那个世界。
fn icon_bytes(item: &Instance, dir: &Path, expected: DirectoryId) -> Option<Vec<u8>> {
    let _guard = guard(item).ok()?;
    let saves = item.game_dir().join("saves");
    if dir.parent() != Some(saves.as_path()) {
        return None;
    }
    let _saves = identify_directory(&saves).ok()?;
    let (_world, identity) = identify_directory(dir).ok()?;
    if identity != expected {
        return None;
    }
    // 缺失、链接或超过列表原有大小上限的图标都使用占位图。
    io::read_limited(&dir.join("icon.png"), 512 * 1024).ok()
}

/// 首页只读快照。游玩时间保留原始毫秒，显示格式由首页决定。
pub(crate) struct RecentWorld {
    pub(crate) title: String,
    pub(crate) version: String,
    pub(crate) mode: Option<&'static str>,
    pub(crate) played: i64,
    pub(crate) quick: Option<Quick>,
    pub(crate) icon: Option<egui::ColorImage>,
}

/// 后台读取最近游玩的三个有效世界，不创建游戏目录、存档目录或运行记录。
pub(crate) fn recent_worlds(item: &Instance, job: &Job) -> Result<Vec<RecentWorld>> {
    job.check()?;
    let game = item.game_dir();
    let saves = game.join("saves");
    // 先核验各级目录，再枚举候选名称。首次启动缺少任一级目录都无需创建，权限错误仍需上报。
    let (parent, folders) = {
        let _instance = item.cover_guard()?;
        if !exists(&game, true)? {
            return Ok(Vec::new());
        }
        let _game = identify_directory(&game)?;
        if !exists(&saves, true)? {
            return Ok(Vec::new());
        }
        let (_saves, parent) = identify_directory(&saves)?;
        let mut folders = Vec::new();
        for entry in fs::read_dir(&saves)? {
            job.check()?;
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                folders.push(entry.path());
            }
        }
        (parent, folders)
    };

    // 只在读取文件时持有防改名句柄。解压、解析和排序期间不阻挡玩家重命名或休眠实例。
    let mut selected = Vec::with_capacity(4);
    for dir in folders {
        job.check()?;
        let (identity, raw) = {
            let _guard = guard(item)?;
            let (_saves, actual) = identify_directory(&saves)?;
            ensure!(actual == parent, tr("存档目录已变化，请刷新后重试。"));
            let Some((_world, identity)) = open_world(&dir)? else {
                continue;
            };
            (
                identity,
                io::read_limited(&dir.join("level.dat"), LEVEL_LIMIT),
            )
        };
        job.check()?;
        // 坏档和没有真实游玩时间的存档仍留在完整管理页，不占用首页的三个名额。
        let Ok(info) = raw.and_then(decode_metadata) else {
            continue;
        };
        let Some(played) = info.time else { continue };
        let title = if info.name.is_empty() {
            dir.file_name()
                .context("世界文件夹名称无效。")?
                .to_string_lossy()
                .into_owned()
        } else {
            info.name
        };
        let row = RecentWorld {
            title,
            version: info.version,
            mode: info.mode,
            played,
            quick: None,
            icon: None,
        };
        // 至多排序四条记录，不构造世界管理页的搜索文本、日期字符串或完整列表。
        selected.push((row, dir, identity, info.fingerprint));
        selected.sort_by(|left, right| {
            right
                .0
                .played
                .cmp(&left.0.played)
                .then_with(|| left.0.title.cmp(&right.0.title))
                .then_with(|| left.1.cmp(&right.1))
        });
        selected.truncate(3);
    }
    job.check()?;
    if selected.is_empty() {
        return Ok(Vec::new());
    }

    // 一次查询只读取一次本机启动模板。清单损坏只禁用快速进入，不隐藏可读的世界。
    let supported = {
        let _guard = guard(item)?;
        Quick::singleplayer_support(item).unwrap_or_else(|error| {
            eprintln!("无法读取单人快速进入参数，{error:#}");
            false
        })
    };
    let mut recent = Vec::with_capacity(selected.len());
    for (mut row, dir, identity, fingerprint) in selected {
        job.check()?;
        // 只给入选的世界读图和解码，坏图不占用其他世界的名额。
        row.icon = icon_bytes(item, &dir, identity)
            .as_deref()
            .and_then(decode_icon);
        // 只传递扫描时的路径和身份，启动时仍由 Quick::arguments 重新核验磁盘与模板。
        if supported && quick::world_folder(&dir).is_ok() {
            row.quick = Some(Quick::World(dir, identity, fingerprint));
        }
        recent.push(row);
    }
    job.check()?;
    Ok(recent)
}

#[derive(Default)]
pub(super) struct Info {
    pub name: String,
    // 随本次扫描保存在内存中，不写入存档；快速进入前用它复核用户看到的世界。
    pub(super) fingerprint: [u8; 32],
    version: String,
    data_version: Option<i64>,
    mode: Option<&'static str>,
    time: Option<i64>,
    ticks: Option<i64>,
    seed: Option<i64>,
}

// 磁盘读取和解压后的 NBT 使用同一上限。首页读完原始字节即可释放目录句柄。
const LEVEL_LIMIT: u64 = 32 * 1024 * 1024;

/// 兼容早期直接记录种子的存档和含 WorldGenSettings 的存档；缺少的字段不从实例版本猜测。
pub(super) fn metadata(path: &Path) -> Result<Info> {
    decode_metadata(io::read_limited(&path.join("level.dat"), LEVEL_LIMIT)?)
}

/// ZIP 预览仅展开受限大小的 level.dat，与本地世界使用完全相同的校验规则。
fn decode_metadata(raw: Vec<u8>) -> Result<Info> {
    ensure!(raw.len() as u64 <= LEVEL_LIMIT, "level.dat 过大。");
    // 摘要和解析使用同一份受限字节，既不二次打开文件，也不会混用两次读取结果。
    let fingerprint = Sha256::digest(&raw).into();
    let bytes = if raw.starts_with(&[0x1f, 0x8b]) {
        let mut output = Vec::new();
        GzDecoder::new(raw.as_slice())
            .take(LEVEL_LIMIT + 1)
            .read_to_end(&mut output)?;
        ensure!(output.len() as u64 <= LEVEL_LIMIT, "解压后的 level.dat 过大。");
        output
    } else {
        raw
    };
    let data = nbt::Tag::root(&bytes)?
        .get("Data")?
        .context("存档缺少 Data 标签。")?;
    let name = data
        .get("LevelName")?
        .map(nbt::Tag::text)
        .transpose()?
        .unwrap_or_default();
    let version = if let Some(t) = data.get("Version")? {
        t.get("Name")?
            .map(nbt::Tag::text)
            .transpose()?
            .unwrap_or_default()
    } else {
        String::new()
    };
    // 两处版本字段只使用有效数字。如果二者不一致，按较新的值保护。
    let direct = data.get("DataVersion")?.map(nbt::Tag::number).transpose()?;
    let nested = match data.get("Version")? {
        Some(tag) => tag.get("Id")?.map(nbt::Tag::number).transpose()?,
        None => None,
    };
    let data_version = direct.max(nested).filter(|v| *v > 0);
    let time = data
        .get("LastPlayed")?
        .map(nbt::Tag::number)
        .transpose()?
        .filter(|n| *n > 0);
    // Time 是世界累计运行刻数，和可用指令调整的昼夜时间、上次游玩日期分别展示。
    let ticks = data.get("Time")?.and_then(|t| t.number().ok()).filter(|n| *n >= 0);
    let mut seed = data.get("RandomSeed")?.map(nbt::Tag::number).transpose()?;
    if let Some(t) = data.get("WorldGenSettings")? {
        seed = t.get("seed")?.map(nbt::Tag::number).transpose()?.or(seed);
    }
    let mode = if data
        .get("hardcore")?
        .map(nbt::Tag::number)
        .transpose()?
        .is_some_and(|n| n != 0)
    {
        Some("极限")
    } else {
        match data.get("GameType")?.map(nbt::Tag::number).transpose()? {
            Some(0) => Some("生存"),
            Some(1) => Some("创造"),
            Some(2) => Some("冒险"),
            Some(3) => Some("旁观"),
            _ => None,
        }
    };
    Ok(Info {
        name,
        fingerprint,
        version,
        data_version,
        time,
        ticks,
        mode,
        seed,
    })
}

/// 从待启动的原版客户端获取世界格式，版本号和快照名称都不能代表可读取的格式上限。
fn client_format(root: &Path, mc: &str) -> Result<Option<i64>> {
    let file = crate::game::checked_path(root, &format!("versions/{mc}/{mc}.jar"), false)?;
    let mut jar =
        zip::ZipArchive::new(fs::File::open(file).context("缺少游戏客户端，请修复实例。")?)?;
    let entry = match jar.by_name("version.json") {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(reason) => return Err(reason.into()),
    };
    // 只展开固定成员，限制实际读取字节数，避免伪造长度导致无限制分配。
    let mut bytes = Vec::new();
    entry.take(io::MAX_CONFIG + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= io::MAX_CONFIG, "客户端版本信息过大。");
    let data: serde_json::Value = serde_json::from_slice(&bytes)?;
    Ok(data["world_version"].as_i64().filter(|n| *n > 0))
}

/// 弹窗只读显示文字，启动保护只认真实目录和扫描时取得的物理编号；两个同名世界不会互相替代。
pub(crate) struct DowngradeRisk {
    pub(crate) dir: PathBuf,
    pub(crate) identity: crate::library::DirectoryId,
    pub(crate) warning: String,
}

/// 与世界列表复用同一套 NBT 限制。无法判断的条目明确标记，避免把坏档当成旧档。
pub(crate) fn downgrade_risks(
    root: &Path,
    item: &Instance,
    mc: &str,
    job: &Job,
) -> Result<Vec<DowngradeRisk>> {
    if !exists(&item.game_dir(), true)? {
        return Ok(Vec::new());
    }
    let worlds = scan(item, job)?;
    if worlds.is_empty() {
        return Ok(Vec::new());
    }
    let target = client_format(root, mc)?;
    let mut warnings = Vec::new();
    for world in worlds {
        job.check()?;
        let name = world.title;
        let warning = match (world.info.data_version, target) {
            (Some(from), Some(to)) if from > to => {
                format!("{name}  ·  DataVersion {from} → {to}")
            }
            (Some(_), Some(_)) => continue,
            // 老客户端可能没有内嵌版本信息，只在存档明确标注同版本时视为匹配。
            _ if world.error.is_none() && world.info.version == mc => continue,
            _ => format!(
                "{name}  ·  {}",
                if crate::locale::english() {
                    "Unknown world format"
                } else {
                    "无法确认世界格式"
                }
            ),
        };
        warnings.push(DowngradeRisk {
            dir: world.dir,
            identity: world.identity,
            warning,
        });
    }
    Ok(warnings)
}

#[test]
fn recent_worlds_filter_sort_and_quick_play() -> Result<()> {
    // 只在临时实例中构造最小 NBT，不提供 LevelName，让显示标题回落到目录名。
    let temp = tempfile::tempdir()?;
    let dir = temp.path().join("instances/demo");
    let saves = dir.join(".minecraft/saves");
    fs::create_dir_all(&saves)?;
    let index = crate::library::component_index("1.21.1", "", "")?;
    let item = crate::library::stage_mmc(&dir, "demo", &index)?;
    let job = Job::new(&egui::Context::default(), "最近的世界");
    let write_world = |name: &str, played: i64| -> Result<()> {
        let world = saves.join(name);
        fs::create_dir(&world)?;
        let mut bytes = b"\x0a\0\0\x0a\0\x04Data\x04\0\x0aLastPlayed".to_vec();
        bytes.extend_from_slice(&played.to_be_bytes());
        bytes.extend_from_slice(&[0, 0]);
        fs::write(world.join("level.dat"), bytes)?;
        Ok(())
    };

    // 损坏和非正时间均不占名额；未准备时仍能展示有效世界。
    fs::create_dir(saves.join("broken"))?;
    fs::write(saves.join("broken/level.dat"), b"invalid")?;
    write_world("zero", 0)?;
    write_world("negative", -1)?;
    write_world("old", 1)?;
    let pending = recent_worlds(&item, &job)?;
    assert_eq!(pending.len(), 1);
    assert!(pending[0].quick.is_none());

    // 同一版本只改变本机参数模板：多人支持不能代替单人支持。
    let path = dir.join("version.json");
    let template = |flag: &str| {
        serde_json::json!({
            "id": item.version, "arguments": {"game": [{"value": [flag]}]}
        })
    };
    io::write_json(&path, &template("--quickPlayMultiplayer"))?;
    assert!(recent_worlds(&item, &job)?[0].quick.is_none());
    let metadata = template("--quickPlaySingleplayer");
    io::write_json(&path, &metadata)?;

    // 用毫秒差和同时间标题验证顺序；非法参数名仅禁用入口，不让更旧的世界递补。
    let latest = 1_700_000_000_123;
    write_world("B", latest - 1)?;
    write_world("A", latest - 1)?;
    write_world("-option", latest)?;
    let rows = recent_worlds(&item, &job)?;
    assert_eq!(
        rows.iter()
            .map(|row| (row.title.as_str(), row.played))
            .collect::<Vec<_>>(),
        [("-option", latest), ("A", latest - 1), ("B", latest - 1)]
    );
    assert!(rows[0].quick.is_none());
    let quick = rows[1].quick.as_ref().unwrap();
    assert_eq!(quick.arguments(&item, &metadata)?[1], "A");
    // 同一个目录里原地换入另一份有效且等长的存档，旧快捷入口也不能继续启动。
    fs::copy(saves.join("old/level.dat"), saves.join("A/level.dat"))?;
    assert!(quick.arguments(&item, &metadata).is_err());
    Ok(())
}

#[test]
fn world_format_uses_client_and_nbt() -> Result<()> {
    use std::io::Write;
    // 构造最小的客户端和世界文件，整个检查不访问玩家数据，也不需要启动 Java。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let dir = root.join("instances/demo");
    let world = dir.join(".minecraft/saves/Test");
    fs::create_dir_all(&world)?;
    let item = crate::library::stage_mmc(
        &dir,
        "demo",
        &crate::library::component_index("1.21.1", "", "")?,
    )?;
    let client = root.join("versions/1.21.1/1.21.1.jar");
    fs::create_dir_all(client.parent().unwrap())?;
    let mut jar = zip::ZipWriter::new(fs::File::create(client)?);
    jar.start_file("version.json", zip::write::SimpleFileOptions::default())?;
    jar.write_all(br#"{"world_version":42}"#)?;
    drop(jar.finish()?);
    let job = Job::new(&egui::Context::default(), "存档保护");
    for (version, count) in [(41i32, 0), (42, 0), (43, 1)] {
        let mut bytes = b"\x0a\0\0\x0a\0\x04Data\x03\0\x0bDataVersion".to_vec();
        bytes.extend_from_slice(&version.to_be_bytes());
        bytes.extend_from_slice(&[0, 0]);
        fs::write(world.join("level.dat"), bytes)?;
        assert_eq!(
            downgrade_risks(root, &item, &item.version, &job)?.len(),
            count
        );
    }
    // 模拟启动前的同步命令：目录名和合法 NBT 字节都不变，实际世界已替换。
    // 同步后的世界仍需保护，但之前选择的快速进入目标绝不能自动转给它。
    let metadata =
        serde_json::json!({"arguments":{"game":[{"value":["--quickPlaySingleplayer"]}]}});
    let quick = Quick::World(
        world.clone(),
        identify_directory(&world)?.1,
        self::metadata(&world)?.fingerprint,
    );
    assert_eq!(quick.arguments(&item, &metadata)?[1], "Test");
    let previous = root.join("original-world");
    fs::rename(&world, &previous)?;
    fs::create_dir(&world)?;
    fs::copy(previous.join("level.dat"), world.join("level.dat"))?;
    super::protect_for_launch(root, &item, &job)?;
    assert_eq!(
        crate::library::history::list(root, &item.id, &job)?.len(),
        1
    );
    assert!(quick.arguments(&item, &metadata).is_err());

    // 对损坏的世界数据也保持保守判断。
    fs::write(world.join("level.dat"), b"invalid")?;
    assert_eq!(downgrade_risks(root, &item, &item.version, &job)?.len(), 1);
    Ok(())
}

fn scan(item: &Instance, job: &Job) -> Result<Vec<World>> {
    let _guard = guard(item)?;
    let saves = item.game_dir().join("saves");
    if !exists(&saves, true)? {
        return Ok(Vec::new());
    }
    let _saves = identify_directory(&saves)?;
    let mut rows = Vec::new();
    for entry in fs::read_dir(&saves)? {
        job.check()?;
        let dir = entry?.path();
        let Some((_world, identity)) = open_world(&dir)? else {
            continue;
        };
        let folder = dir
            .file_name()
            .context("世界文件夹名称无效。")?
            .to_string_lossy()
            .into_owned();
        let (info, error) = match metadata(&dir) {
            Ok(value) => (value, None),
            Err(err) => (Info::default(), Some(format!("{err:#}"))),
        };
        let title = if info.name.is_empty() {
            folder.clone()
        } else {
            info.name.clone()
        };
        let mut details = Vec::new();
        if !info.version.is_empty() {
            details.push(info.version.as_str());
        }
        if title != folder {
            details.push(folder.as_str());
        }
        let details = details.join("   ·   ");
        // 读取失败时使用空元数据，损坏提示取代缺失的模式，不索引底层错误信息。
        let label = if error.is_some() {
            Some("无法读取存档信息")
        } else {
            info.mode
        };
        let search = world_search(&title, &details, label);
        let date = info
            .time
            .and_then(|n| Timestamp::from_millisecond(n).ok())
            .map(|t| t.strftime("%Y-%m-%d %H:%M UTC").to_string())
            .unwrap_or_default();
        rows.push(World {
            dir,
            identity,
            title,
            details,
            search,
            date,
            info,
            error,
        });
    }
    // 最近游玩的世界在前，时间相同的存档保持稳定顺序。
    rows.sort_by(|a, b| {
        b.info
            .time
            .cmp(&a.info.time)
            .then_with(|| a.title.cmp(&b.title))
    });
    Ok(rows)
}

impl Worlds {
    /// 扫描结果可能暂时为空，是否需要保护草稿只向实际持有编辑器的窗口查询。
    pub(in crate::settings) fn pending_blocks(&self) -> bool {
        self.inspector.as_ref().is_some_and(Inspector::pending_blocks)
    }

    fn refresh(&mut self, ctx: &Context, item: &Instance) {
        let item = item.clone();
        self.initialized = true;
        // 一旦请求新快照，旧行和待确认操作立即失效。扫描失败后也不能重新启用旧目标。
        self.rows.clear();
        self.images.clear();
        self.remove = None;
        self.scan = Some(Task::start(ctx, tr("读取世界"), move |job| {
            scan(&item, job)
        }));
    }

    fn receive_scan(&mut self, item: &Instance, result: Result<Vec<World>>) {
        // 失败也要交付给打开的编辑器：空快照表示无法确认原世界，而不是允许继续用旧视图提交。
        self.scan_error = None;
        self.rows = match result {
            Ok(rows) => rows,
            Err(error) => {
                eprintln!("读取世界列表失败，{error:#}");
                self.scan_error = Some(format!("{}{error:#}", tr("读取世界失败，请刷新重试：")));
                Vec::new()
            }
        };
        self.images.resize_with(self.rows.len(), Picture::default);
        if let Some(inspector) = &mut self.inspector {
            inspector.reconcile(self.rows.iter().map(|world| (item, world)));
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        busy: bool,
        edits: &mut Edits,
    ) -> Result<()> {
        let (top, mut body) = bar(ui, area, &mut self.search, "搜索世界、目录或版本", 4);
        let refresh = tool(ui, top, 0, "refresh", tr("刷新世界"), true);
        // 地形提交只更新区域文件，完成时保留原视角和结果消息。其他任务结束后仍重新扫描世界。
        let finishing = self.inspector.as_ref().is_some_and(Inspector::writing);
        if !self.initialized || (self.busy && !busy && !finishing) || refresh {
            self.refresh(ui.ctx(), item);
        }
        self.busy = busy;
        if busy {
            // 启动游戏后关闭旧视图；尚未提交的备份任务会收到取消信号。
            self.timeline = None;
            self.remove = None;
        }
        if let Some(result) = Task::take(&mut self.scan) {
            self.receive_scan(item, result);
        }
        // 先核对扫描结果再绘制提交入口。即便列表为空或失败，也允许重试或明确放弃草稿。
        if Inspector::display(
            &mut self.inspector,
            ui.ctx(),
            busy || self.transfer.is_some() || self.scan.is_some() || self.timeline.is_some(),
            edits,
        ) {
            self.refresh(ui.ctx(), item);
        }
        // 后台只产生未发布的临时文件。开始游戏后不再提交，以免拿到一份正在写入的存档。
        if let Some(result) = Task::take(&mut self.transfer)
            && let Some(pending) = result?
        {
            ensure!(!busy, tr("实例正在使用，本次世界操作未提交。"));
            let message = pending.finish(item)?;
            self.notice = Some((Instant::now() + Duration::from_secs(5), message));
            ui.ctx().request_repaint_after(Duration::from_secs(5));
            self.refresh(ui.ctx(), item);
        }
        let saves = item.game_dir().join("saves");
        if tool(ui, top, 1, "folder", tr("打开存档文件夹"), true) {
            let _guard = guard(item)?;
            if !exists(&saves, true)? {
                ensure!(!busy, tr("游戏未创建存档目录。"));
                fs::create_dir(&saves)?;
            }
            open::that_detached(&saves)?;
        }
        let idle = !busy && self.transfer.is_none() && self.scan.is_none();
        // 即便原世界已移走或没有可显示的世界，仍可从总入口恢复历史记录。
        if tool(ui, top, 3, "history", tr("全部世界备份"), idle) {
            self.timeline = Some(timeline::Panel::open(ui.ctx(), item, None));
        }
        if let Some(panel) = &mut self.timeline
            && panel.show(ui, item, idle, &mut self.transfer)
        {
            self.timeline = None;
        }
        let add = centered(top.right_center() - vec2(97., 0.), 34.);
        let mut button = widgets::pane(ui, add, "import-world");
        if !idle {
            button.disable();
        }
        let r = btn(&button, add, "folderAdd", "", tr("导入世界"), Tone::Tab)
            .on_disabled_hover_text(tr("实例正在使用，暂时不能导入世界"));
        Popup::menu(&r).show(|ui| {
            for (caption, zip) in [(tr("从文件夹导入"), false), (tr("从 ZIP 导入"), true)]
            {
                if ui.add_enabled(idle, Button::new(caption)).clicked() {
                    let item = item.clone();
                    self.transfer = Some(Task::start(ui.ctx(), tr("选择世界"), move |job| {
                        archive::import(&item, zip, job)
                    }));
                    ui.close();
                }
            }
        });

        // 进度区只在操作期间占位，取消按钮只影响本实例的这一轮归档任务。
        if let Some(task) = &self.transfer {
            let progress = task.job.snapshot();
            let status = rect(body.left(), body.top(), body.width(), 36.);
            line(
                ui,
                rect(status.left(), status.top(), 180., 36.),
                &progress.phase,
                14.,
                false,
                TEXT,
                Align::Min,
            );
            let ratio = (progress.total > 0).then(|| progress.done as f32 / progress.total as f32);
            widgets::progress(
                ui,
                "world-transfer",
                rect(
                    status.left() + 190.,
                    status.center().y - 2.,
                    status.width() - 248.,
                    4.,
                ),
                ratio,
            );
            if tool(ui, status, 0, "close", tr("取消本次操作"), true) {
                self.transfer = None;
            }
            body.min.y += 38.;
        } else if let Some((until, message)) = &self.notice
            && Instant::now() < *until
        {
            let notice = rect(body.left(), body.top(), body.width(), 32.);
            widgets::path_line(ui, notice, message, 13., MINT);
            ui.interact(notice, ui.id().with("result"), Sense::hover())
                .on_hover_text(message);
            body.min.y += 34.;
        }
        let needle = self.search.trim().to_lowercase();
        let visible: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.search.contains(&needle))
            .collect();
        if visible.is_empty() {
            empty(
                ui,
                body,
                "world",
                if self.scan.is_some() {
                    tr("正在读取世界")
                } else if let Some(error) = &self.scan_error {
                    error
                } else if self.rows.is_empty() {
                    tr("此实例还没有世界")
                } else {
                    tr("没有匹配的世界")
                },
            );
            return Ok(());
        }
        let mut pane = widgets::pane(ui, body, "worlds");
        let mut open_folder = None;
        // 窄窗口把工具移到独立一行，保留标题和副标题的完整可用宽度。
        let stacked = body.width() < 650.;
        // 十个操作各留 40 宽；再窄时分成两排，直接进入和使用此世界开服始终相邻。
        let compact = body.width() < 416.;
        let height = if compact { 140. } else if stacked { 102. } else { 64. };
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(&mut pane, height, visible.len(), |ui, range| {
                for i in range {
                    let (index, world) = visible[i];
                    let row = widgets::slot(ui, height);
                    let mut child = widgets::pane(ui, row, ("world", index));
                    let ui = &mut child;
                    let target = rect(row.left(), row.top(),
                        (row.width() - if stacked { 0. } else { 402. }).max(0.), 64.);
                    let tooltip = world
                        .error
                        .clone()
                        .unwrap_or_else(|| format!("{}\n{}", if crate::locale::english() {
                            "Preview map and statistics"
                        } else { "查看地图与世界统计" }, world.dir.display()));
                    // 直接点击世界本身查看预览，文件夹仍在行尾，避免窄窗口再增加两列按钮。
                    let r = hit(ui, target, "inspect", &tooltip);
                    row_highlight(ui, r.id, row, r.hovered(), HOVER);
                    self.images[index].show(
                        ui,
                        centered(target.left_center() + vec2(28., 0.), 42.),
                        "world",
                        || icon_bytes(item, &world.dir, world.identity),
                    );
                    // 悬停时只在缩略图上显示地图图标，名称、版本和时间仍然清晰可见。
                    if r.hovered() || r.has_focus() {
                        let tile = centered(target.left_center()+vec2(28.,0.),42.);
                        ui.painter().rect_filled(tile,CORNER_RADIUS,Color32::from_black_alpha(150));
                        glyph(ui,"world-map",tile.shrink(10.),Color32::WHITE);
                    }
                    if r.clicked() {
                        self.inspector = Some(Inspector::new(item, world, false));
                    }
                    // 窄窗口优先保证世界标题有独立空间。
                    let margin = if world.date.is_empty() || target.width()<330. { 0. } else { 170. };
                    let left = row.left() + 62.;
                    let width = target.right() - left - 8.;
                    line(
                        ui,
                        rect(left, row.top() + 6., width - margin, 26.),
                        &world.title,
                        15.,
                        true,
                        TEXT,
                        Align::Min,
                    );
                    if margin>0. {
                        line(
                            ui,
                            rect(left + width - margin, row.top() + 6., margin, 26.),
                            &world.date,
                            12.,
                            false,
                            MUTED,
                            Align::Max,
                        );
                    }
                    line(
                        ui,
                        rect(left, row.top() + 33., width, 23.),
                        &world.subtitle(),
                        13.,
                        false,
                        if world.error.is_some() { ERROR } else { MUTED },
                        Align::Min,
                    );
                    let row = if stacked {
                        rect(row.left(), row.bottom() - 38., row.width(), 38.)
                    } else { row };
                    // 极窄布局的两排均右对齐，避免第二排按钮占用世界预览的命中区。
                    let upper = if compact { row.translate(vec2(0., -38.)) } else { row };
                    let first = if compact { 0 } else { 5 };
                    if tool(ui, upper, first + 4, "world-edit",
                        if crate::locale::english() { "World editor" } else { "世界编辑器" },
                        world.error.is_none()) {
                        self.inspector = Some(Inspector::edit(item, world));
                    }
                    // 数据包入口使用独立的正方形区域，模态窗口的状态由数据包模块管理。
                    let area = centered(upper.right_center() - vec2(137. + first as f32 * 40., 0.), 34.);
                    let mut packs = widgets::pane(ui, area, "world-datapacks");
                    super::datapacks::entry(
                        &mut packs,
                        &item.game_dir(),
                        &world.dir,
                        world.identity,
                        !idle,
                    );
                    if tool(ui, upper, first + 2, "history", tr("世界备份时间线"), idle) {
                        self.timeline = Some(timeline::Panel::open(ui.ctx(), item, Some(world)));
                    }
                    // 只发起开服审核，不把世界当作启动参数；草稿、归档和游戏占用时禁止转交。
                    let host = if crate::locale::english() { "Host this world" } else { "使用此世界开服" };
                    if tool(ui, upper, first + 1, "server", host,
                        idle && world.error.is_none() && self.timeline.is_none()
                            && !self.inspector.as_ref().is_some_and(Inspector::pending_blocks)) {
                        ServerWorld {
                            dir: world.dir.clone(),
                            identity: world.identity,
                            fingerprint: world.info.fingerprint,
                            title: world.title.clone(),
                        }.request(ui.ctx(), item);
                    }
                    if tool(ui,upper,first,"play",tr("直接进入世界"),idle && world.error.is_none()) {
                        self.quick = Some(Quick::World(world.dir.clone(), world.identity, world.info.fingerprint));
                    }
                    if let Some(seed) = world.info.seed
                        && tool(ui, row, 4, "seed", tr("复制世界种子"), true)
                    {
                        ui.ctx().copy_text(seed.to_string());
                    }
                    // 副本保存在当前实例的 saves 中。导出备份时则单独选择 ZIP 文件保存位置。
                    if tool(
                        ui,
                        row,
                        3,
                        "copy",
                        tr("在当前实例内创建世界副本"),
                        idle && world.error.is_none(),
                    ) {
                        let (item, dir, identity) =
                            (item.clone(), world.dir.clone(), world.identity);
                        self.transfer = Some(Task::start(ui.ctx(), tr("复制世界"), move |job| {
                            archive::duplicate(&item, &dir, identity, job)
                        }));
                    }
                    if tool(
                        ui,
                        row,
                        2,
                        "download",
                        if busy {
                            tr("请先退出游戏再备份")
                        } else {
                            tr("导出 ZIP 备份")
                        },
                        idle,
                    ) {
                        let (item, dir, identity) =
                            (item.clone(), world.dir.clone(), world.identity);
                        self.transfer =
                            Some(Task::start(ui.ctx(), tr("选择备份位置"), move |job| {
                                archive::backup(&item, &dir, identity, job)
                            }));
                    }
                    if tool(ui, row, 1, "trash", tr("将世界移到回收站"), idle) {
                        self.remove =
                            Some((world.dir.clone(), world.identity, world.title.clone()));
                    }
                    if tool(ui, row, 0, "folder", tr("打开世界文件夹"), true) {
                        open_folder = Some(world.dir.clone());
                    }
                }
            });
        if let Some(folder) = open_folder {
            let _guard = guard(item)?;
            let _saves = identify_directory(&saves)?;
            let _world = identify_directory(&folder)?;
            open::that_detached(folder)?;
        }
        // 显示完整存档路径，避免多个内部名称相同的世界引起误操作。取消和 Esc 都不改写文件。
        if let Some((path, identity, title)) = &self.remove {
            let mut confirmed = false;
            let modal = Modal::new(ui.id().with("recycle-world")).show(ui.ctx(), |ui| {
                ui.set_width(395.);
                ui.spacing_mut().item_spacing.y = 12.;
                ui.heading(tr("将整个世界移到回收站？"));
                // 长名称和完整路径可独立滚动，矮窗口仍能核对目标并点击下方取消或确认。
                ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() - 180.).clamp(64., 220.))
                    .show(ui, |ui| {
                        ui.add(Label::new(RichText::new(title).strong()).wrap());
                        ui.add(
                            Label::new(RichText::new(path.display().to_string()).color(MUTED))
                                .wrap(),
                        );
                    });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    confirmed = ui
                        .add_enabled(idle, Button::new(tr("移到回收站")).fill(ERROR))
                        .clicked();
                    if ui.button(tr("取消")).clicked() {
                        ui.close();
                    }
                });
            });
            if confirmed && idle {
                // 回收前再次核验实例、父目录、存档目录及入口文件，任何变化都要求玩家重新确认。
                let _guard = guard(item)?;
                let _saves = identify_directory(&saves)?;
                let unchanged = path.parent() == Some(saves.as_path())
                    && identify_directory(path)?.1 == *identity
                    && exists(&path.join("level.dat"), false)?;
                let path = path.clone();
                self.remove = None;
                ensure!(unchanged, tr("世界目录已变化，请刷新后再操作。"));
                io::recycle(&path)?;
                self.refresh(ui.ctx(), item);
            } else if modal.should_close() {
                self.remove = None;
            }
        }
        Ok(())
    }
}
