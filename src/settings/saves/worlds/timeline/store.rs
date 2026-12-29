//! 一个实例一个备份库，实例快照与世界快照互不嵌套。每个世界拥有独立的块池和保留规则。
//! 每份清单都完整描述一次世界状态，不需要从最早的一份开始重放差分。
use super::*;
use crate::library::folders;
use crate::packs::safe_relative;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Write;
use tempfile::TempDir;

const BLOCK: u64 = 4 * 1024 * 1024;
const MAX_BYTES: u64 = 64 * 1024 * 1024 * 1024;
const MAX_MANIFEST: u64 = 64 * 1024 * 1024;
const MAX_FILES: usize = 150_000;

fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

// 摘要会用作单层文件名，磁盘上读回来的值也必须重新校验。
fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Key {
    pub folder: String,
    pub seed: Option<i64>,
}

impl Key {
    pub fn id(&self) -> Result<String> {
        // 名称来自真实目录或已保存的策略。禁止通过编辑策略引用其他世界或外部目录。
        ensure!(
            safe_relative(&self.folder) && !self.folder.contains('/'),
            "世界目录名称无效。"
        );
        Ok(hash(&serde_json::to_vec(self)?))
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Limits {
    // 零即未授权轮换，首次打开不猜测玩家希望保留的数量和大小。
    pub count: u32,
    pub mib: u32,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    pub key: Key,
    pub auto: bool,
    pub limits: Limits,
    pub pinned: BTreeSet<String>,
}

impl Policy {
    pub fn new(key: Key) -> Self {
        Self {
            key,
            auto: false,
            limits: Limits::default(),
            pinned: BTreeSet::new(),
        }
    }

    fn read(home: &Path) -> Result<Self> {
        let policy: Self = serde_json::from_value(io::read_json(&home.join("policy.json"))?)?;
        ensure!(
            home.file_name().and_then(|s| s.to_str()) == Some(policy.key.id()?.as_str())
                && policy.pinned.iter().all(|id| digest(id)),
            "备份策略与世界不匹配。"
        );
        Ok(policy)
    }

    fn save(&self, home: &Path) -> Result<()> {
        io::write_json(&home.join("policy.json"), &serde_json::to_value(self)?)
    }
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct FileRecord {
    size: u64,
    blocks: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    key: Key,
    created: i64,
    automatic: bool,
    // 旧清单只有 automatic，缺少此标记时保持原来的手动或退出备份分类。
    #[serde(default)]
    before_edit: bool,
    name: String,
    version: String,
    played: Option<i64>,
    ticks: Option<i64>,
    added: u64,
    files: BTreeMap<String, FileRecord>,
}

impl Manifest {
    // 防止重复块把一份很小的清单膨胀为超大世界。每个块的长度由文件长度推导。
    fn check(&self, key: &Key) -> Result<u64> {
        ensure!(
            &self.key == key && self.files.contains_key("level.dat"),
            "世界备份身份或入口缺失。"
        );
        ensure!(self.files.len() <= MAX_FILES, "备份文件数量过多。");
        let mut total = 0;
        for (name, file) in &self.files {
            ensure!(
                safe_relative(name) && !name.eq_ignore_ascii_case("session.lock"),
                "备份路径不安全。"
            );
            ensure!(file.size <= MAX_BYTES - total, "世界超过 64 GiB。");
            total += file.size;
            ensure!(
                file.blocks.len() as u64 == file.size.div_ceil(BLOCK)
                    && file.blocks.iter().all(|s| digest(s)),
                "备份分块清单无效。"
            );
        }
        Ok(total)
    }

    fn load(home: &Path, id: &str) -> Result<Self> {
        ensure!(digest(id), "备份编号无效。");
        let bytes = io::read_limited(&home.join(format!("{id}.json")), MAX_MANIFEST)?;
        ensure!(hash(&bytes) == id, "备份清单校验失败。");
        let result: Self = serde_json::from_slice(&bytes)?;
        ensure!(
            home.file_name().and_then(|s| s.to_str()) == Some(result.key.id()?.as_str()),
            "清单不属于该世界。"
        );
        result.check(&result.key)?;
        Ok(result)
    }

    fn read(home: &Path, key: &Key, id: &str) -> Result<Self> {
        let result = Self::load(home, id)?;
        ensure!(&result.key == key, "清单中的世界信息与策略不匹配。");
        Ok(result)
    }

    // 同一块在一个文件内或多个文件间只算一次，保留策略按实际引用的字节计量。
    fn contents(&self) -> BTreeMap<String, u64> {
        let mut sizes = BTreeMap::new();
        for file in self.files.values() {
            for (i, id) in file.blocks.iter().enumerate() {
                sizes.insert(id.clone(), BLOCK.min(file.size - i as u64 * BLOCK));
            }
        }
        sizes
    }
}

/// 只打开固定子目录。上层必须已经校验，禁止使用 create_dir_all 穿过未知联接。
fn child(path: &Path, create: bool) -> Result<Option<fs::File>> {
    if !exists(path, true)? {
        if !create {
            return Ok(None);
        }
        fs::create_dir(path)?;
    }
    Ok(Some(identify_directory(path)?.0))
}

pub(super) struct Vault {
    root: PathBuf,
    // Windows 持有全部祖先句柄，避免在访问期间被换成联接。文件锁也跨进程生效。
    _guards: Vec<fs::File>,
}

impl Vault {
    pub fn open(game: &Path, create: bool) -> Result<Option<Self>> {
        let instance = game.parent().context("实例路径无效。")?;
        let parent = instance.parent().context("实例库路径无效。")?;
        let mut guards = vec![
            identify_directory(parent)?.0,
            identify_directory(instance)?.0,
        ];
        // 旧窗口可能仍持有冲突实例的游戏目录，不能在它自己或外部快照内建立时间线。
        folders::check_layout(parent)?;
        ensure!(
            !folders::reserved_path(instance),
            "内部备份区不能作为实例使用。"
        );
        let base = parent.join(folders::WORLD_STORE);
        let Some(handle) = child(&base, create)? else {
            return Ok(None);
        };
        guards.push(handle);
        // 持有真实目录句柄后再判定用途；发现旧实例时，连 UUID 子目录和锁文件都不能创建。
        folders::check_store(&base)?;
        // 只接受库已登记的实例 UUID。目录改名不会失去时间线，也不会混入同名实例。
        let uuid = String::from_utf8(io::read_limited(&instance.join(".kolauncher-id"), 36)?)?;
        let parsed = uuid::Uuid::parse_str(&uuid)?;
        ensure!(
            parsed.get_version_num() == 4 && parsed.to_string() == uuid,
            "实例身份无效。"
        );
        let root = base.join(uuid);
        let Some(handle) = child(&root, create)? else {
            return Ok(None);
        };
        guards.push(handle);
        // 编辑提交期间一直持有库锁。打开时不跟随重定向，Windows 下同时禁止替换锁文件。
        let lock = root.join("store.lock");
        let mut options = fs::File::options();
        options.read(true).write(true).create_new(!exists(&lock, false)?);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            options
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options.open(lock)?;
        let meta = file.metadata()?;
        ensure!(meta.is_file() && io::regular(&meta), "世界备份库锁文件异常。");
        file.try_lock().context("世界备份库正被其他任务使用。")?;
        guards.push(file);
        Ok(Some(Self {
            root,
            _guards: guards,
        }))
    }

    pub fn worlds(&self, job: &Job) -> Result<Vec<PathBuf>> {
        let mut directories = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            job.check()?;
            let path = entry?.path();
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(digest)
            {
                directories.push(path);
            }
        }
        Ok(directories)
    }

    /// 在持有备份库锁时读取最新策略。只有从未发布过清单的目录才能使用初始策略。
    fn writable_policy(&self, key: &Key, job: &Job) -> Result<(PathBuf, fs::File, Option<Policy>)> {
        job.check()?;
        let home = self.root.join(key.id()?);
        let handle = child(&home, true)?.context("无法建立备份目录。")?;
        let current = if exists(&home.join("policy.json"), false)? {
            let policy = Policy::read(&home)?;
            ensure!(&policy.key == key, "备份策略与所选世界不匹配。");
            Some(policy)
        } else {
            ensure!(
                manifests(&home, job)?.is_empty(),
                "该世界的备份策略已丢失，暂时仅允许恢复。"
            );
            None
        };
        Ok((home, handle, current))
    }

    /// 编辑任务已经按备份库、世界的顺序持锁。直接借用同一会话，不能再走普通备份的加锁入口。
    pub(super) fn capture_edit(
        &self,
        item: &Instance,
        key: &Key,
        identity: crate::library::DirectoryId,
        session: &datapacks::Session,
        job: &Job,
    ) -> Result<()> {
        ensure!(
            self.root.file_name().and_then(|name| name.to_str()) == Some(item.uuid.as_str()),
            "实例身份已变化，无法使用该备份库。"
        );
        let (home, _home, stored) = self.writable_policy(key, job)?;
        // 已有的自动备份开关、固定记录和留存限制原样沿用。首次登记也不能覆盖并发创建的策略。
        let policy = if let Some(policy) = stored {
            policy
        } else {
            let policy = Policy::new(key.clone());
            let mut pending = tempfile::NamedTempFile::new_in(&home)?;
            pending.write_all(&serde_json::to_vec(&policy)?)?;
            pending.as_file().sync_all()?;
            job.check()?;
            pending
                .persist_noclobber(home.join("policy.json"))
                .context("无法登记编辑前备份策略。")?;
            policy
        };
        let world = item.game_dir().join("saves").join(&key.folder);
        session.check(&world)?;
        capture_locked(
            &world,
            &home,
            &policy,
            identity,
            Origin::BeforeEdit,
            Some(session),
            job,
        )
    }

    // 所有写操作都重读策略并对比界面快照，避免过期按钮覆盖最近的固定或轮换授权。
    pub fn change(
        &self,
        expected: &Policy,
        action: &Action,
        selected: Option<&Selected>,
        game: &Path,
        job: &Job,
    ) -> Result<()> {
        let (home, _home, stored) = self.writable_policy(&expected.key, job)?;
        let mut current = stored.unwrap_or_else(|| Policy::new(expected.key.clone()));
        ensure!(&current == expected, "备份设置已变化，请刷新后再操作。");
        match action {
            Action::Automatic(enabled) => current.auto = *enabled,
            Action::Retention(limits) => current.limits = *limits,
            Action::Pin(id) => {
                Manifest::read(&home, &current.key, id)?;
                if !current.pinned.remove(id) {
                    current.pinned.insert(id.clone());
                }
            }
            Action::Capture => {
                current.save(&home)?;
                return capture(
                    game,
                    &home,
                    &current,
                    selected.context("未选择世界。")?.identity,
                    false,
                    job,
                );
            }
            Action::Load => return Ok(()),
        }
        job.check()?;
        current.save(&home)
    }

    pub fn list(
        &self,
        home: &Path,
        selected: Option<&Selected>,
        view: &mut View,
        job: &Job,
    ) -> Result<()> {
        let _home = identify_directory(home)?;
        // 策略损坏不能阻止取回完整存档。此时只从经过校验的清单推导身份，
        // 不重建策略、不开放固定或轮换，也不会替用户补出授权。
        let ids = manifests(home, job)?;
        let (policy, writable) = match Policy::read(home) {
            Ok(policy) => (policy, true),
            Err(error) => {
                let mut key = None;
                for id in &ids {
                    job.check()?;
                    if let Ok(data) = Manifest::load(home, id) {
                        key = Some(data.key);
                        break;
                    }
                }
                let Some(key) = key else {
                    return Err(error);
                };
                view.warn(error.context("备份策略无法读取，仅允许恢复。"));
                (Policy::new(key), false)
            }
        };
        let policy = Arc::new(policy);
        if let Some(target) = selected {
            if policy.key.folder != target.key.folder || (target.valid && policy.key != target.key)
            {
                return Ok(());
            }
            if target.valid {
                view.policy = writable.then(|| (*policy).clone());
            }
        }
        // 允许世界已被移走，损坏的清单单独报告，其他历史点依然可以取回。
        let mut known = HashSet::new();
        for id in ids {
            job.check()?;
            let data = match Manifest::read(home, &policy.key, &id) {
                Ok(data) => data,
                Err(err) => {
                    view.warn(err);
                    continue;
                }
            };
            for (block, bytes) in data.contents() {
                if known.insert(block) {
                    view.used += bytes;
                }
            }
            // 缩略图只记录引用；界面显示可见行时再限量解码。
            let icon = data
                .files
                .get("icon.png")
                .filter(|f| f.size <= 512 * 1024)
                .and_then(|f| f.blocks.first())
                .map(|b| home.join("chunks").join(b));
            let pinned = policy.pinned.contains(&id);
            view.rows.push(Row {
                source: Source::Local {
                    policy: policy.clone(),
                    id,
                    before_edit: data.before_edit,
                },
                created: data.created,
                title: data.name,
                folder: data.key.folder,
                version: data.version,
                played: data.played,
                ticks: data.ticks,
                bytes: data.files.values().map(|file| file.size).sum(),
                added: Some(data.added),
                automatic: data.automatic,
                pinned,
                pinnable: writable,
                picture: Picture::default(),
                icon,
            });
        }
        Ok(())
    }

    pub fn restore(&self, key: &Key, id: &str, stage: &Path, job: &Job) -> Result<()> {
        let home = self.root.join(key.id()?);
        let _home = identify_directory(&home)?;
        let pool = home.join("chunks");
        let _pool = identify_directory(&pool)?;
        let data = Manifest::read(&home, key, id)?;
        // 文件名先整体校验，再在私有空目录逐个新建；大小写别名也不得互相覆盖。
        for (i, (name, file)) in data.files.iter().enumerate() {
            job.check()?;
            let target = stage.join(name);
            fs::create_dir_all(target.parent().context("无效的恢复目录。")?)?;
            let mut output = fs::File::create_new(target)?;
            for (index, block) in file.blocks.iter().enumerate() {
                job.check()?;
                let size = BLOCK.min(file.size - index as u64 * BLOCK);
                output.write_all(&verified(&pool, block, size)?)?;
            }
            job.progress("校验并恢复世界", i + 1, data.files.len());
        }
        Ok(())
    }
}

fn verified(pool: &Path, block: &str, size: u64) -> Result<Vec<u8>> {
    let bytes = io::read_limited(&pool.join(block), size)?;
    ensure!(
        bytes.len() as u64 == size && hash(&bytes) == block,
        "备份数据块校验失败。"
    );
    Ok(bytes)
}

fn manifests(home: &Path, job: &Job) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for entry in fs::read_dir(home)? {
        job.check()?;
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "json")
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && digest(stem)
        {
            ids.push(stem.to_owned());
        }
    }
    Ok(ids)
}

// 只有退出备份可以省略完全相同的时间点。编辑前即使所有块都能复用，也要留下独立清单。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Manual,
    Automatic,
    BeforeEdit,
}

fn capture(
    game: &Path,
    home: &Path,
    policy: &Policy,
    identity: crate::library::DirectoryId,
    automatic: bool,
    job: &Job,
) -> Result<()> {
    let saves = game.join("saves");
    let _saves = identify_directory(&saves)?;
    let world = saves.join(&policy.key.folder);
    let (_world, actual) = identify_directory(&world)?;
    ensure!(actual == identity, "世界目录已变化，请刷新后再备份。");
    // 只锁定已有的会话文件，绝不向原存档写入锁文件或备份标记。
    let session = datapacks::Session::existing(&world)?;
    let origin = if automatic {
        Origin::Automatic
    } else {
        Origin::Manual
    };
    capture_locked(&world, home, policy, identity, origin, session.as_ref(), job)
}

/// 调用方负责持有世界及会话句柄。此处只读取世界内容，绝不再次打开 session.lock。
fn capture_locked(
    world: &Path,
    home: &Path,
    policy: &Policy,
    identity: crate::library::DirectoryId,
    origin: Origin,
    session: Option<&datapacks::Session>,
    job: &Job,
) -> Result<()> {
    job.check()?;
    ensure!(identify_directory(world)?.1 == identity, "备份前世界目录已变化。");
    let level = world.join("level.dat");
    let before = io::read_limited(&level, 32 << 20)?;
    let info = decode_metadata(before.clone())?;
    ensure!(
        info.seed == policy.key.seed,
        "同名世界的种子已变化，请重新选择世界。"
    );

    let pool = home.join("chunks");
    let _pool = child(&pool, true)?;
    // 先把新增数据写入同盘临时目录，读取失败或取消时不会发布残缺的清单。
    let pending = TempDir::new_in(home)?;
    let mut buffer = vec![0; BLOCK as usize];
    let mut seen = HashSet::new();
    let mut staged = Vec::new();
    let mut files = BTreeMap::new();
    let mut remaining = MAX_BYTES;
    let mut added = 0;
    archive::visit(world, job, |name, input, size| {
        ensure!(size <= remaining, "世界超过 64 GiB。");
        // 空文件不会进入分块循环，因此在循环前就要核对入口长度。
        ensure!(
            name != "level.dat" || size == before.len() as u64,
            "备份期间 level.dat 长度发生变化。"
        );
        remaining -= size;
        let modified = input.metadata()?.modified()?;
        let mut blocks = Vec::new();
        for index in 0..size.div_ceil(BLOCK) {
            job.check()?;
            let len = BLOCK.min(size - index * BLOCK);
            let bytes = &mut buffer[..len as usize];
            input.read_exact(bytes)?;
            // 不仅比较遍历前后的入口文件，还要确认实际放进块池的内容就是用于识别种子的原文。
            if name == "level.dat" {
                let start = (index * BLOCK) as usize;
                ensure!(
                    before.get(start..start + bytes.len()) == Some(&*bytes),
                    "备份期间 level.dat 发生变化。"
                );
            }
            let id = hash(bytes);
            if seen.insert(id.clone()) {
                if exists(&pool.join(&id), false)? {
                    // 复用前必须验证内容，避免已经损坏的块继续污染新备份。
                    verified(&pool, &id, len)?;
                } else {
                    let mut block = fs::File::create_new(pending.path().join(&id))?;
                    block.write_all(bytes)?;
                    block.sync_all()?;
                    staged.push(id.clone());
                    added += len;
                }
            }
            blocks.push(id);
        }
        ensure!(
            input.read(&mut buffer[..1])? == 0 && input.metadata()?.modified()? == modified,
            "备份期间文件发生变化，{name}。"
        );
        files.insert(name.to_owned(), FileRecord { size, blocks });
        Ok(())
    })?;
    ensure!(
        io::read_limited(&level, 32 << 20)? == before && identify_directory(world)?.1 == identity,
        "备份期间世界已变化，本次未提交。"
    );

    // 自动退出时即便多个世界都开启了备份，内容完全不变的世界也不增加时间点。
    let automatic = origin == Origin::Automatic;
    let latest = if automatic && added == 0 {
        let mut newest = None;
        for id in manifests(home, job)? {
            job.check()?;
            let old = Manifest::read(home, &policy.key, &id)?;
            if newest
                .as_ref()
                .is_none_or(|m: &Manifest| m.created < old.created)
            {
                newest = Some(old);
            }
        }
        newest
    } else {
        None
    };
    if latest.is_some_and(|old| old.files == files) {
        return Ok(());
    }

    let manifest = Manifest {
        created: Timestamp::now().as_millisecond(),
        key: policy.key.clone(),
        automatic,
        before_edit: origin == Origin::BeforeEdit,
        name: info.name,
        version: info.version,
        played: info.time,
        ticks: info.ticks,
        files,
        added,
    };
    manifest.check(&policy.key)?;
    let bytes = serde_json::to_vec(&manifest)?;
    ensure!(
        bytes.len() as u64 <= MAX_MANIFEST,
        "世界备份清单超过 64 MiB。"
    );
    let id = hash(&bytes);
    let mut index = tempfile::NamedTempFile::new_in(home)?;
    index.write_all(&bytes)?;
    index.as_file().sync_all()?;
    job.check()?;
    // 清单发布前确认会话仍然有效。普通备份起初没有锁文件时，新出现的锁也属于冲突。
    if let Some(session) = session {
        session.check(world)?;
    } else {
        ensure!(
            !exists(&world.join("session.lock"), false)?,
            "备份期间世界已被打开。"
        );
    }
    if origin == Origin::BeforeEdit {
        ensure!(&Policy::read(home)? == policy, "编辑前备份策略已变化。");
    }
    // 手动备份提交自身，编辑前备份只提交独立子项，退出任务由主程序控制。
    if !automatic {
        job.commit()?;
    }
    // 按写入记录逐块发布，避免边重命名边枚举目录导致漏项，也不接受外部放入的文件。
    for block in staged {
        let source = pending.path().join(&block);
        let target = pool.join(&block);
        ensure!(
            exists(&source, false)? && !exists(&target, false)?,
            "备份数据块已变化。"
        );
        fs::rename(source, target)?;
    }
    index
        .persist_noclobber(home.join(format!("{id}.json")))
        .context("未能发布备份清单。")?;
    // 编辑必须能通过时间线的实际读取入口取回新清单，再允许轮换旧备份和交接写入权限。
    if origin == Origin::BeforeEdit {
        Manifest::read(home, &policy.key, &id).context("无法回读编辑前备份清单。")?;
    }
    prune(home, policy, &id, job).context("世界已备份，旧备份轮换未完成。")
}

/// 轮换只在已发布新的可恢复时间点后运行。总量按去重后的数据块计算，最新与固定优先。
fn prune(home: &Path, policy: &Policy, newest: &str, job: &Job) -> Result<()> {
    let limits = policy.limits;
    if limits == Limits::default() {
        return Ok(());
    }
    let mut queue = Vec::new();
    let mut references = BTreeMap::<String, (usize, u64)>::new();
    let mut used = 0u64;
    let mut total = 0;
    let mut found_newest = false;
    for id in manifests(home, job)? {
        found_newest |= id == newest;
        job.check()?;
        // 任意一份清单损坏时终止整个轮换，绝不根据不完整的引用表回收数据。
        let m = Manifest::read(home, &policy.key, &id)?;
        total += 1;
        for (block, size) in m.contents() {
            let (count, previous) = references.entry(block).or_insert((0, size));
            ensure!(*previous == size, "分块大小不一致，已暂停轮换。");
            if *count == 0 {
                used += size;
            }
            *count += 1;
        }
        if id != newest && !policy.pinned.contains(&id) {
            queue.push((m.created, id));
        }
    }
    ensure!(found_newest, "新备份清单已移走，未轮换任何历史记录。");
    queue.sort();
    let pool = home.join("chunks");
    let _pool = identify_directory(&pool)?;
    let mut expired = Vec::new();
    let mut unused = Vec::new();
    for (_, id) in queue {
        job.check()?;
        if (limits.count == 0 || total <= limits.count)
            && (limits.mib == 0 || used <= u64::from(limits.mib) * 1024 * 1024)
        {
            break;
        }
        for (block, size) in Manifest::read(home, &policy.key, &id)?.contents() {
            let (count, _) = references.get_mut(&block).context("备份引用已改变。")?;
            *count = count.checked_sub(1).context("数据块引用异常。")?;
            if *count == 0 {
                verified(&pool, &block, size)?;
                unused.push(block);
                used -= size;
            }
        }
        expired.push(id);
        total -= 1;
    }
    if expired.is_empty() {
        return Ok(());
    }
    job.check()?;
    ensure!(&Policy::read(home)? == policy, "轮换策略已变化。");
    // 只移动已验证且被明确授权淘汰的清单及零引用块。先移清单，任何中断都不会让
    // 保留的清单失去数据。系统拒绝回收时原样留下独立目录，绝不退化为永久删除。
    let retired = home.join(format!("已轮换-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&retired)?;
    let (handle, expected) = identify_directory(&retired)?;
    let mut moves = Vec::new();
    for id in expired {
        let filename = format!("{id}.json");
        moves.push((home.join(&filename), retired.join(filename)));
    }
    for id in unused {
        moves.push((pool.join(&id), retired.join(id)));
    }
    // 回收失败时逆序恢复，让数据块先回到原处再重新显示清单。遇到占用或同名文件时停止。
    let mut moved = 0;
    let result = (|| -> Result<()> {
        for (source, dest) in &moves {
            ensure!(
                exists(source, false)? && !exists(dest, false)?,
                "备份库已变化。"
            );
            fs::rename(source, dest)?;
            moved += 1;
        }
        drop(handle);
        io::recycle(&retired)
    })();
    if let Err(error) = result {
        let (_dir, actual) = identify_directory(&retired)?;
        ensure!(actual == expected, "轮换目录已变化，已停止恢复。");
        for (source, dest) in moves[..moved].iter().rev() {
            ensure!(
                exists(dest, false)? && !exists(source, false)?,
                "原路径已变化，已停止恢复。"
            );
            fs::rename(dest, source)
                .with_context(|| format!("未恢复的文件保留在 {}", retired.display()))?;
        }
        return Err(error).context("旧备份已原样保留。");
    }
    Ok(())
}

/// 自动退出只枚举已登记策略。不创建空库，不依赖当前界面，也不因一个世界损坏而漏掉其余世界。
pub(super) fn auto_backup(game: &Path, job: &Job) -> Result<()> {
    let Some(vault) = Vault::open(game, false)? else {
        return Ok(());
    };
    let _game = identify_directory(game)?;
    let saves = game.join("saves");
    let Some(_saves) = child(&saves, false)? else {
        return Ok(());
    };
    let mut issues = Vec::new();
    for home in vault.worlds(job)? {
        job.check()?;
        let result = (|| -> Result<()> {
            let _home = identify_directory(&home)?;
            let policy = Policy::read(&home)?;
            if !policy.auto {
                return Ok(());
            }
            let world = saves.join(&policy.key.folder);
            if !exists(&world, true)? {
                return Ok(());
            }
            let (_guard, id) = identify_directory(&world)?;
            // 目录已被其他世界复用时，旧策略继续保留，绝不替新世界开启自动备份和轮换。
            if !exists(&world.join("level.dat"), false)?
                || metadata(&world)?.seed != policy.key.seed
            {
                return Ok(());
            }
            job.progress(&format!("自动备份 · {}", policy.key.folder), 0, 0);
            capture(game, &home, &policy, id, true, job)
                .with_context(|| format!("无法备份 {}", policy.key.folder))
        })();
        if let Err(e) = result {
            eprintln!("世界自动备份失败，{}，{e:#}", home.display());
            issues.push(format!("{e:#}"));
        }
    }
    job.check()?;
    ensure!(issues.is_empty(), "{}", issues.join("\n"));
    Ok(())
}

#[test]
fn world_incremental_roundtrip() -> Result<()> {
    // 全程只使用临时世界。数据包列表写回保留世界名，备份复用不变区块，恢复不能影响原世界。
    let temp = tempfile::tempdir()?;
    let instance = temp.path().join("instances/world-test");
    let game = instance.join(".minecraft");
    let world = game.join("saves/One");
    fs::create_dir_all(&world)?;
    fs::write(
        instance.join(".kolauncher-id"),
        uuid::Uuid::new_v4().to_string(),
    )?;
    let level=b"\x0a\0\0\x0a\0\x04Data\x08\0\x09LevelName\0\x05Earth\x0a\0\x09DataPacks\x09\0\x07Enabled\x08\0\0\0\x01\0\x07vanilla\0\0\0";
    let mut packs = nbt::DataPacks::parse(level)?;
    packs.enabled.push("file/测试.zip".to_string());
    let encoded = packs.encode(level)?;
    assert_eq!(decode_metadata(encoded.clone())?.name, "Earth");
    fs::write(world.join("level.dat"), &encoded)?;
    fs::write(world.join("region.mca"), b"first")?;
    // 已有同名实例时，备份连 UUID 子目录都不能写入。将冲突目录移开后应可正常建库。
    let conflict = temp.path().join("instances").join(folders::WORLD_STORE);
    fs::create_dir(&conflict)?;
    fs::write(conflict.join("instance.cfg"), b"InstanceType=OneSix")?;
    assert!(Vault::open(&game, true).is_err());
    assert_eq!(fs::read_dir(&conflict)?.count(), 1);
    fs::rename(conflict, temp.path().join("previous-instance"))?;
    let vault = Vault::open(&game, true)?.unwrap();
    let policy = Policy::new(Key {
        folder: "One".into(),
        seed: None,
    });
    let home = vault.root.join(policy.key.id()?);
    fs::create_dir(&home)?;
    let job = Job::new(&egui::Context::default(), "世界回读");
    let identity = identify_directory(&world)?.1;
    capture(&game, &home, &policy, identity, true, &job)?;
    let prior = manifests(&home, &job)?[0].clone();
    capture(&game, &home, &policy, identity, true, &job)?;
    assert_eq!(manifests(&home, &job)?.len(), 1);
    fs::write(world.join("region.mca"), b"second")?;
    capture(&game, &home, &policy, identity, true, &job)?;
    assert_eq!(manifests(&home, &job)?.len(), 2);
    assert_eq!(fs::read_dir(home.join("chunks"))?.count(), 3);
    let restored = temp.path().join("restored");
    fs::create_dir(&restored)?;
    vault.restore(&policy.key, &prior, &restored, &job)?;
    assert_eq!(fs::read(restored.join("region.mca"))?, b"first");
    assert_eq!(fs::read(restored.join("level.dat"))?, encoded);
    assert_eq!(fs::read(world.join("region.mca"))?, b"second");
    drop(vault);

    // 沿用同一临时世界，验证编辑入口拒绝缺失种子的存档，但接受真实的零种子。
    let item = crate::library::stage_mmc(
        &instance,
        "world-test",
        &crate::library::component_index("1.21.1", "", "")?,
    )?;
    assert!(before_edit(&item, &world, identity, &job).is_err());
    let mut seeded = encoded[..encoded.len() - 2].to_vec();
    seeded.extend_from_slice(b"\x04\0\x0aRandomSeed");
    seeded.extend_from_slice(&0i64.to_be_bytes());
    seeded.extend_from_slice(&[0, 0]);
    fs::write(world.join("level.dat"), seeded)?;

    // 备份子项已提交，父任务仍可取消。守卫移交前确认完整世界已入库，会话锁没有被归档。
    let guard = before_edit(&item, &world, identity, &job)?;
    assert!(job.can_cancel());
    let key = Key { folder: "One".into(), seed: Some(0) };
    let saved = guard.vault.root.join(key.id()?);
    let ids = manifests(&saved, &job)?;
    assert_eq!(ids.len(), 1);
    let snapshot = Manifest::read(&saved, &key, &ids[0])?;
    assert!(snapshot.before_edit && !snapshot.automatic);
    assert!(snapshot.files.contains_key("region.mca"));
    assert!(!snapshot.files.contains_key("session.lock"));
    // 主线程拿到的是独立所有权，不能把借用或线程绑定的锁守卫带出工作线程。
    fn release(_: impl Send + 'static) {}
    release(guard);
    assert!(Vault::open(&game, false)?.is_some());
    Ok(())
}
