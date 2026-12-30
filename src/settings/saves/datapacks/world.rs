//! 世界目录和数据包顺序的唯一来源分别是磁盘与 level.dat，不另外维护启动器状态文件。
use super::*;
use crate::library::DirectoryId;
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    time::SystemTime,
};

const LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
struct Stamp {
    directory: Option<DirectoryId>,
    length: u64,
    modified: SystemTime,
}

type Inventory = BTreeMap<String, Stamp>;

/// 暂存文件放在实例内、世界外。即使安装流程被取消，游戏也不会发现半个数据包。
pub(super) struct Target {
    pub item: Instance,
    pub world: PathBuf,
    identity: DirectoryId,
    folder: Option<DirectoryId>,
    inventory: Inventory,
}

impl Target {
    fn directory(&self) -> PathBuf {
        self.world.join("datapacks")
    }

    /// 在进入文件选择器或等待网络时不长期锁定玩家目录；返回后再核验目录身份。
    pub fn check(&self) -> Result<impl Sized> {
        let guard = super::super::guard(&self.item)?;
        let saves = identify_directory(&self.item.game_dir().join("saves"))?;
        let world = identify_directory(&self.world)?;
        ensure!(
            world.1 == self.identity && Instance::load(self.item.path.clone())? == self.item,
            "世界或实例已变化，请关闭数据包窗口并重新打开。"
        );
        let path = self.directory();
        let folder = if exists(&path, true)? {
            Some(identify_directory(&path)?)
        } else {
            None
        };
        ensure!(
            folder.as_ref().map(|d| d.1) == self.folder,
            "数据包目录已变化，请刷新。"
        );
        Ok((guard, saves, world, folder))
    }
}

pub(super) struct Row {
    pub name: String,
    // 新拷入文件有可能不在任何一张表中，不能把这种状态误报为已禁用。
    pub enabled: Option<bool>,
    pub info: Result<Info, String>,
    pub warnings: Vec<String>,
}

pub(super) struct Model {
    pub target: Target,
    pub rows: Vec<Row>,
    pub format: Option<Format>,
    pub notice: String,
    pub active: usize,
    original: Vec<u8>,
    order: nbt::DataPacks,
}

fn decode(raw: &[u8]) -> Result<Vec<u8>> {
    if !raw.starts_with(&[0x1f, 0x8b]) {
        return Ok(raw.to_vec());
    }
    let mut buf = Vec::new();
    GzDecoder::new(raw).take(LIMIT + 1).read_to_end(&mut buf)?;
    ensure!(buf.len() as u64 <= LIMIT, "解压后的 level.dat 过大。");
    Ok(buf)
}

/// 只管理世界一级目录的文件夹与 ZIP，绝不把模组内置包、实验开关或任意路径当作文件。
fn inventory(path: &Path) -> Result<Inventory> {
    let mut items = Inventory::new();
    if !exists(path, true)? {
        return Ok(items);
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("数据包名称不是有效 Unicode。"))?;
        let meta = fs::symlink_metadata(entry.path())?;
        if name.starts_with('.') || !meta.is_dir() && !name.ends_with(".zip") {
            continue;
        }
        ensure!(
            crate::packs::safe_relative(&name)
                && io::regular(&meta)
                && (meta.is_dir() || meta.is_file()),
            "不安全的数据包路径 {name}。"
        );
        let directory = if meta.is_dir() {
            Some(identify_directory(&entry.path())?.1)
        } else {
            None
        };
        items.insert(
            name,
            Stamp {
                directory,
                length: meta.len(),
                modified: meta.modified()?,
            },
        );
        ensure!(items.len() <= 2048, "世界数据包数量过多。");
    }
    Ok(items)
}

pub(super) fn scan(
    game: PathBuf,
    world: PathBuf,
    identity: DirectoryId,
    job: &Job,
) -> Result<Model> {
    let saves = game.join("saves");
    ensure!(
        world.parent() == Some(saves.as_path()) && world.file_name().is_some(),
        "目标不是此实例的世界。"
    );
    let item = Instance::load(game.parent().context("无法定位实例。")?.to_owned())?;
    ensure!(item.game_dir() == game, "实例的游戏目录已变化。");
    let _guard = super::super::guard(&item)?;
    let _saves = identify_directory(&saves)?;
    let (_world, actual) = identify_directory(&world)?;
    ensure!(actual == identity, "世界目录已变化，请关闭数据包窗口并刷新世界列表。");
    let original = io::read_limited(&world.join("level.dat"), LIMIT)?;
    let order = nbt::DataPacks::parse(&decode(&original)?)?;
    let dir = world.join("datapacks");
    let folder = if exists(&dir, true)? {
        Some(identify_directory(&dir)?)
    } else {
        None
    };
    let files = inventory(&dir)?;
    let mut notices = Vec::new();
    let format = match inspect::client(&item.version) {
        Ok(value) => Some(value),
        Err(error) => {
            eprintln!("无法核验数据包格式，{error:#}");
            notices.push(tr("缺少可核验的客户端格式").to_owned());
            None
        }
    };
    // 磁盘表越靠后的包加载越晚，界面把最高优先级放在顶部。
    let mut positions = BTreeMap::new();
    for (i, id) in order.enabled.iter().enumerate() {
        if let Some(name) = id.strip_prefix("file/") {
            ensure!(
                positions.insert(name, i).is_none() && !order.disabled.contains(id),
                "数据包 {name} 的启停记录相互冲突，请先在游戏内处理。"
            );
            if !files.contains_key(name) && notices.len() < 5 {
                notices.push(format!("{} {name}", tr("缺失已启用包")));
            }
        }
    }
    let mut rows = Vec::new();
    let mut total = 0usize;
    for (name, stamp) in &files {
        job.check()?;
        let enabled = if positions.contains_key(name.as_str()) {
            Some(true)
        } else if order.disabled.contains(&format!("file/{name}")) {
            Some(false)
        } else {
            None
        };
        let info = inspect::inspect(&dir.join(name), stamp.directory.is_some(), format, job)
            .map_err(|error| format!("{error:#}"));
        if let Ok(info) = &info {
            total += info.files.len();
            ensure!(total <= 400_000, "数据包资源条目过多。");
        }
        rows.push(Row {
            name: name.clone(),
            enabled,
            info,
            warnings: Vec::new(),
        });
    }
    rows.sort_by_key(|row| std::cmp::Reverse(positions.get(row.name.as_str()).copied()));
    let active = rows
        .iter()
        .take_while(|row| row.enabled == Some(true))
        .count();
    // 静态结果只在扫描时计算，滚动和悬停不再遍历 ZIP 或比较几万条路径。
    for index in 0..rows.len() {
        job.check()?;
        let warnings = match &rows[index].info {
            Ok(info) => warnings(info, &rows, &rows[index].name),
            Err(error) => vec![error.clone()],
        };
        rows[index].warnings = warnings;
    }
    // 允许重命名已打开目录的平台上，耗时扫描结束后还需复核一次，不能展示替换后的内容。
    ensure!(
        identify_directory(&world)?.1 == identity,
        "扫描期间世界目录已变化，请关闭数据包窗口并刷新世界列表。"
    );
    let target = Target {
        item,
        world,
        identity,
        folder: folder.map(|p| p.1),
        inventory: files,
    };
    Ok(Model {
        target,
        rows,
        format,
        notice: notices.join("   ·   "),
        active,
        original,
        order,
    })
}

/// 即便是窗口第一次扫描，也必须先拒绝同名替换，不能读到新世界的 NBT 后再建立目标。
#[cfg(test)]
#[test]
fn scan_rejects_replaced_world_before_reading_level() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let instance = temp.path().join("instances/demo");
    let game = instance.join(".minecraft");
    let world = game.join("saves/Test");
    fs::create_dir_all(&world)?;
    crate::library::stage_mmc(
        &instance,
        "demo",
        &crate::library::component_index("1.21.1", "", "")?,
    )?;
    let identity = identify_directory(&world)?.1;
    fs::rename(&world, game.join("saves/Original"))?;
    fs::create_dir(&world)?;
    fs::write(world.join("level.dat"), b"invalid")?;
    let job = Job::new(&Context::default(), "扫描数据包");
    let error = scan(game, world, identity, &job).err().context("错误接受了同名世界。")?;
    assert!(error.to_string().contains("世界目录已变化"));
    Ok(())
}

/// 命名空间相同并不等于内容有冲突。区分相同路径与共用域，并保留具体文件示例。
pub(super) fn warnings(info: &Info, rows: &[Row], name: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    if info.compatible == Some(false) {
        warnings.push(tr("格式与当前客户端不匹配").into());
    }
    if info.terrain {
        warnings.push(tr("涉及地形或维度，变更前请备份世界").into());
    }
    for other in rows {
        if other.enabled == Some(false) || other.name == name {
            continue;
        }
        let Ok(peer) = &other.info else {
            continue;
        };
        if let Some(ns) = info.namespaces.intersection(&peer.namespaces).next() {
            if let Some(path) = info.files.intersection(&peer.files).next() {
                // 提示分语言组装，不能替换玩家文件名、相交的命名空间或相对资源路径。
                warnings.push(if crate::locale::english() {
                    format!("May override or merge a resource in {} · {path}", other.name)
                } else {
                    format!("与 {} 存在同路径资源，可能覆盖或合并 · {path}", other.name)
                });
            } else {
                warnings.push(if crate::locale::english() {
                    format!("Shares namespace {ns} with {}", other.name)
                } else {
                    format!("与 {} 共用命名空间 {ns}", other.name)
                });
            }
        }
        if warnings.len() >= 8 {
            break;
        }
    }
    warnings
}

#[derive(Clone, Copy)]
pub(super) enum Edit {
    Switch(usize, bool),
    Move(usize, usize),
    Install(bool),
}

/// 在工作线程形成完整的新 level.dat。主线程只负责核对实时占用状态和提交。
pub(super) struct Commit {
    updated: Vec<u8>,
    install: Option<transfer::Ready>,
}

impl Model {
    pub fn prepare(
        &self,
        edit: Edit,
        install: Option<transfer::Ready>,
        job: &Job,
    ) -> Result<Commit> {
        let _guard = self.target.check()?;
        ensure!(
            inventory(&self.target.directory())? == self.target.inventory,
            "数据包已变化，请刷新。"
        );
        // 仅校验目录修改时间无法发现下层的维度文件增删。再次检查这次实际要
        // 调整的包，不能让玩家在上次确认后无提示地停用新增的地形或维度数据。
        let recheck = |index: usize| -> Result<()> {
            let row = &self.rows[index];
            let directory = self.target.inventory[&row.name].directory.is_some();
            let info = inspect::inspect(
                &self.target.directory().join(&row.name),
                directory,
                self.format,
                job,
            )
            .map_err(|error| format!("{error:#}"));
            ensure!(
                info == row.info,
                "数据包 {} 的内容已变化，请刷新后重新确认。",
                row.name
            );
            Ok(())
        };
        match edit {
            Edit::Move(a, b) => {
                recheck(a)?;
                recheck(b)?;
            }
            Edit::Switch(i, _) => recheck(i)?,
            Edit::Install(_) => (),
        }
        let mut order = self.order.clone();
        match edit {
            Edit::Move(from, to) => {
                // 只互换选中包占用的槽位，未识别的模组包与原版数据包仍占用原来的位置。
                let position = |index: usize| -> Result<usize> {
                    let id = format!("file/{}", self.rows[index].name);
                    self.order
                        .enabled
                        .iter()
                        .position(|s| s == &id)
                        .context("找不到待排序的数据包。")
                };
                order.enabled.swap(position(from)?, position(to)?);
            }
            Edit::Switch(_, on) | Edit::Install(on) => {
                let name = match edit {
                    Edit::Switch(index, _) => &self.rows[index].name,
                    _ => &install.as_ref().context("缺少待安装的数据包。")?.name,
                };
                let id = format!("file/{name}");
                order.enabled.retain(|s| s != &id);
                order.disabled.retain(|s| s != &id);
                if on {
                    order.enabled.push(id);
                } else {
                    order.disabled.push(id);
                }
            }
        }
        let raw = order.encode(&decode(&self.original)?)?;
        ensure!(raw.len() as u64 <= LIMIT, "编辑后的世界信息过大。");
        let updated = if self.original.starts_with(&[0x1f, 0x8b]) {
            let mut output = GzEncoder::new(Vec::new(), Compression::fast());
            output.write_all(&raw)?;
            output.finish()?
        } else {
            raw
        };
        ensure!(updated.len() as u64 <= LIMIT, "压缩后的世界信息过大。");
        if let Some(ready) = &install {
            ready.check(job)?;
        }
        Ok(Commit { updated, install })
    }

    pub fn commit(&self, change: Commit) -> Result<()> {
        let _guard = self.target.check()?;
        let _lock = session(&self.target.world)?;
        let folder = self.target.directory();
        ensure!(
            inventory(&folder)? == self.target.inventory,
            "数据包目录已被修改，请刷新。"
        );
        let level = self.target.world.join("level.dat");
        ensure!(
            io::read_limited(&level, LIMIT)? == self.original,
            "存档已被其他程序修改，请刷新。"
        );
        let mut destination = None;
        if let Some(ready) = &change.install {
            let key = crate::packs::local_file_key(&ready.name);
            ensure!(
                self.target
                    .inventory
                    .keys()
                    .all(|n| crate::packs::local_file_key(n) != key),
                "已有同名数据包，未覆盖任何文件。"
            );
            if self.target.folder.is_none() {
                fs::create_dir(&folder)?;
            }
            destination = Some(identify_directory(&folder)?);
            ensure!(
                !exists(&folder.join(&ready.name), false)?,
                "目标文件已经存在。"
            );
        }
        // 先提交启停记录，保证新文件即使选择停用也不会被游戏意外自动加载。
        // 发布坚持无覆盖，发生同名竞争时仅回退本次写入且尚未再次被修改的存档。
        if change.updated != self.original {
            io::write_atomic(&level, &change.updated)?;
        }
        if let Some(ready) = change.install
            && let Err(error) = ready.file.persist_noclobber(folder.join(ready.name))
        {
            ensure!(
                io::read_limited(&level, LIMIT)? == change.updated,
                "发布数据包失败且存档发生变化，未自动回退，请检查世界。"
            );
            io::write_atomic(&level, &self.original).context("发布失败且无法回退世界信息。")?;
            return Err(error.error).context("无法发布数据包，世界信息已回退。");
        }
        drop(destination);
        Ok(())
    }
}

// Unix 的记录锁属于进程。另一个线程哪怕只是打开再关闭同一文件，也会释放先前的锁。
// 因此先按世界目录的物理身份占位，互斥量只用来更新名单，不跨线程持有 MutexGuard。
#[cfg(unix)]
static ACTIVE_SESSIONS: Mutex<Vec<DirectoryId>> = Mutex::new(Vec::new());

#[cfg(unix)]
struct Reservation(DirectoryId);

#[cfg(unix)]
impl Reservation {
    fn acquire(world: &Path) -> Result<Self> {
        let (_, id) = identify_directory(world)?;
        let mut active = ACTIVE_SESSIONS.lock().expect("世界会话登记异常");
        ensure!(!active.contains(&id), "世界正在使用，请等待当前操作完成。");
        active.push(id);
        Ok(Self(id))
    }
}

#[cfg(unix)]
impl Drop for Reservation {
    fn drop(&mut self) {
        ACTIVE_SESSIONS
            .lock()
            .expect("世界会话登记异常")
            .retain(|id| *id != self.0);
    }
}

/// 字段按声明顺序释放，必须先关闭锁文件，再允许本进程的下一次操作打开它。
pub(in crate::settings::saves) struct Session {
    file: fs::File,
    #[cfg(unix)]
    _reservation: Reservation,
}

impl Session {
    /// 普通时间线只锁定已有的会话文件，复用同一进程内的占位和 Java 兼容锁。
    pub(in crate::settings::saves) fn existing(world: &Path) -> Result<Option<Self>> {
        open_session(world, false)
    }

    /// 只查询路径元数据，不要为了复核而重新打开 session.lock。
    pub(in crate::settings::saves) fn check(&self, world: &Path) -> Result<()> {
        let metadata = self.file.metadata()?;
        ensure!(
            metadata.is_file() && io::regular(&metadata),
            "世界会话锁文件异常。"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let named = fs::symlink_metadata(world.join("session.lock"))?;
            ensure!(
                metadata.nlink() == 1
                    && named.dev() == metadata.dev()
                    && named.ino() == metadata.ino(),
                "世界会话锁已被替换或存在硬链接。"
            );
        }
        #[cfg(windows)]
        ensure!(
            exists(&world.join("session.lock"), false)?,
            "世界会话锁已移走。"
        );
        Ok(())
    }
}

/// 所有写入都必须拿到会话锁，首次编辑尚无锁文件的世界时以独占创建防止抢占。
pub(in crate::settings::saves) fn session(world: &Path) -> Result<Session> {
    open_session(world, true)?.context("无法获取世界会话锁。")
}

/// 游戏外启动的 Java 也可能正在写存档。Windows 使用系统字节锁，Unix 必须与
/// FileChannel 使用相同的 POSIX 记录锁，不能用独立的 flock 代替。
fn open_session(world: &Path, create: bool) -> Result<Option<Session>> {
    #[cfg(unix)]
    let reservation = Reservation::acquire(world)?;
    let path = world.join("session.lock");
    let found = exists(&path, false)?;
    if !found && !create {
        return Ok(None);
    }
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create_new(!found);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        // 硬链接可能指向另一份已锁定的世界，必须在打开之前拒绝。
        ensure!(
            !found || fs::symlink_metadata(&path)?.nlink() == 1,
            "世界会话锁存在硬链接。"
        );
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        // 持锁期间禁止重命名或删除锁文件，避免另一个进程在同一路径创建第二把锁。
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    let session = Session {
        file: options.open(path)?,
        #[cfg(unix)]
        _reservation: reservation,
    };
    session.check(world)?;
    #[cfg(windows)]
    session.file.try_lock().context("世界正在使用，请退出游戏。")?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: flock 是纯整数结构；从文件起点锁至文件末尾，句柄一直保留到提交结束。
        let mut lock: libc::flock = unsafe { std::mem::zeroed() };
        lock.l_type = libc::F_WRLCK as _;
        lock.l_whence = libc::SEEK_SET as _;
        if unsafe { libc::fcntl(session.file.as_raw_fd(), libc::F_SETLK, &lock) } < 0 {
            return Err(std::io::Error::last_os_error()).context("世界正在使用，请退出游戏。");
        }
    }
    Ok(Some(session))
}
