//! 完整备份与目录替换共用原件核验。摘要进入历史清单，物理凭据和世界锁只留在本次后台事务中。
use super::*;
use crate::io::physical::{Physical, physical};
use crate::settings::saves::ServerSession;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::time::SystemTime;

/// 只识别实际游戏目录下 saves 的直接子目录。嵌套备份或模组自建的同名文件不是游戏会话。
fn world_directory(key: &str) -> bool {
    let mut parts = key.split('/');
    parts.next().is_some_and(|part| {
        part.eq_ignore_ascii_case(".minecraft") || part.eq_ignore_ascii_case("minecraft")
    }) && parts
        .next()
        .is_some_and(|part| part.eq_ignore_ascii_case("saves"))
        && parts.next().is_some()
        && parts.next().is_none()
}

fn session_parent(key: &str) -> Option<&str> {
    let (world, name) = key.rsplit_once('/')?;
    // Windows 用目录中实际枚举到的拼写核实摘要；Unix 不把大小写不同的普通文件当作会话跳过。
    let session =
        name == "session.lock" || (cfg!(windows) && name.eq_ignore_ascii_case("session.lock"));
    (session && world_directory(world)).then_some(world)
}

/// Windows 可以通过小写名打开实际为大写的文件。只复用核实过的单个末级文件名，不使用解析后的父路径。
fn session_name(path: &Path) -> Result<String> {
    #[cfg(windows)]
    let actual = fs::canonicalize(path)?;
    #[cfg(windows)]
    let path = actual.as_path();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("世界会话文件名无效。")?;
    ensure!(
        name.eq_ignore_ascii_case("session.lock"),
        "世界会话文件已被替换。"
    );
    Ok(name.to_owned())
}

/// Unix 关闭同一 inode 的任意句柄都会释放本进程的记录锁。短读前先取得存档模块的进程内占位，
/// 读完直接结束这次占位，不能把它当成下一步提交时仍然有效的锁。
#[cfg(unix)]
pub(super) fn reserve_read(key: &str, path: &Path) -> Result<Option<ServerSession>> {
    if session_parent(key).is_none() {
        return Ok(None);
    }
    Ok(Some(ServerSession::open(
        path.parent().context("缺少世界目录。")?,
    )?))
}

/// 只有活跃实例的预览走这条路径，普通启动、候选目录和只读快照都不额外申请会话。
pub(super) fn scan_live(item: &Instance, job: &Job) -> Result<Tree> {
    #[cfg(unix)]
    return scan_with(&item.path, None, job, |key, path, _| {
        let _reservation = reserve_read(key, path)?;
        stream(path, None, job)
    });
    #[cfg(windows)]
    scan(&item.path, None, job)
}

/// 文件编号和变更时间来自读取摘要的同一个句柄；仅看长度和可还原的修改时间不能识别同长覆盖。
#[derive(PartialEq, Eq)]
struct Stamp {
    identity: Option<Physical>,
    // Unix 的 ctime 发生变化时仍须先确认是不是同一个文件，再决定是否复读。
    #[cfg(unix)]
    number: (u64, u64),
    bytes: u64,
    modified: SystemTime,
}

impl Stamp {
    fn read(file: &File) -> Result<Self> {
        let metadata = file.metadata()?;
        #[cfg(windows)]
        let identity = physical(file);
        #[cfg(unix)]
        let identity = physical(&metadata);
        Ok(Self {
            identity,
            #[cfg(unix)]
            number: (metadata.dev(), metadata.ino()),
            bytes: metadata.len(),
            modified: metadata.modified()?,
        })
    }
}

enum Node {
    Folder(DirectoryId),
    File(Stamp),
}

pub(super) struct Original {
    pub(super) tree: Tree,
    started: SystemTime,
    nodes: BTreeMap<String, Node>,
    // 值是原树中实际存在的会话文件相对路径；没有会话的世界也需监测新文件出现。
    worlds: BTreeMap<String, Option<String>>,
}

impl Original {
    /// 取代原来的提交前全树扫描，不在预览期间持锁，也不在普通启动时额外读取实例。
    pub(super) fn read(item: &Instance, job: &Job) -> Result<Self> {
        Ok(Self::capture(item, None, job)?.0)
    }

    /// 备份只复制一遍。先锁定进入的每个世界，锁由调用方持有到独立备份目录发布完毕。
    pub(super) fn copy(item: &Instance, payload: &Path, job: &Job) -> Result<(Self, Worlds)> {
        Self::capture(item, Some(payload), job)
    }

    /// 读取、可选复制和取物理凭据共用一个经过路径校验的句柄。Unix 会话的只读句柄不能提前关闭。
    fn capture_file(path: &Path, target: Option<&Path>, job: &Job) -> Result<(String, Node, File)> {
        let mut file = packs::open_local(path)?;
        let stamp = Stamp::read(&file)?;
        let digest = stream_file(&mut file, target, None, job)?;
        ensure!(Stamp::read(&file)? == stamp, "原文件在核对期间已变化。");
        Ok((digest, Node::File(stamp), file))
    }

    fn capture(item: &Instance, payload: Option<&Path>, job: &Job) -> Result<(Self, Worlds)> {
        let _guard = item.cover_guard()?;
        let started = SystemTime::now();
        let mut tree = Tree::new();
        let mut nodes = BTreeMap::new();
        let mut worlds = BTreeMap::new();
        let mut locks = Worlds::default();
        let progress = if payload.is_some() {
            phase("复制实例文件", "Copying instance files")
        } else {
            phase("核对原实例", "Verifying original instance")
        };
        visit_tree(&item.path, progress, job, |key, path, directory| {
            let target = payload.map(|folder| folder.join(&key));
            let (digest, node) = if directory {
                let id = identify_directory(path)?.1;
                if let Some(target) = &target {
                    fs::create_dir(target)?;
                }
                // 只从真实世界目录定位会话，不能按清单中未经验证的文件名打开锁。
                if world_directory(&key) {
                    worlds.insert(key.clone(), None);
                    if let Some(target) = &target {
                        // WalkDir 先交出父目录。进入世界时单独复制已有锁文件，再读任何区块或玩家档；
                        // 不能等遍历碰到 session.lock 才加锁，也不能在 Windows 锁住之后再读它。
                        locks.hold(&key, path, id, |source| {
                            let name = session_name(source)?;
                            let relative = format!("{key}/{name}");
                            let (digest, node, file) =
                                Self::capture_file(source, Some(&target.join(name)), job)?;
                            tree.insert(relative.clone(), digest);
                            nodes.insert(relative.clone(), node);
                            worlds.insert(key.clone(), Some(relative));
                            Ok(file)
                        })?;
                    }
                }
                (String::new(), Node::Folder(id))
            } else {
                if let Some(world) = session_parent(&key) {
                    if payload.is_some() {
                        // 会话内容已在交接时写进同一份副本。锁文件突然出现或更名都必须停止发布。
                        ensure!(nodes.contains_key(&key), "复制期间世界会话已变化。");
                        return Ok(());
                    }
                    *worlds.get_mut(world).context("缺少已核验的世界目录。")? = Some(key.clone());
                }
                #[cfg(unix)]
                let _reservation = reserve_read(&key, path)?;
                let (digest, node, file) = Self::capture_file(path, target.as_deref(), job)?;
                drop(file);
                (digest, node)
            };
            tree.insert(key.clone(), digest);
            nodes.insert(key, node);
            Ok(())
        })?;
        Ok((
            Self {
                tree,
                started,
                nodes,
                worlds,
            },
            locks,
        ))
    }

    /// 普通文件只在变更戳不可靠时复读，复用清单中的同一份摘要，不能凭同长、同修改时间判断字节一致。
    fn check_file(&self, key: &str, path: &Path, job: &Job) -> Result<File> {
        let Some(Node::File(stamp)) = self.nodes.get(key) else {
            anyhow::bail!("原目录中的文件类型已变化。");
        };
        let mut file = packs::open_local(path)?;
        let current = Stamp::read(&file)?;
        ensure!(
            current.bytes == stamp.bytes && current.modified == stamp.modified,
            "原文件在发布前已变化。"
        );
        #[cfg(unix)]
        ensure!(current.number == stamp.number, "原文件已被替换。");
        #[cfg(windows)]
        ensure!(current.identity == stamp.identity, "原文件已被替换或改写。");
        // 父目录改名不依赖 ctime。若文件自身的 ctime 也刷新，只对同一 inode 复读，不能因此放过同长覆盖。
        if current.identity != stamp.identity
            || !stamp
                .identity
                .as_ref()
                .is_some_and(|identity| identity.reusable(self.started))
        {
            let digest = stream_file(&mut file, None, None, job)?;
            ensure!(
                self.tree.get(key) == Some(&digest) && Stamp::read(&file)? == current,
                "原文件在复核期间已变化。"
            );
        }
        Ok(file)
    }
}

struct HeldWorld {
    id: DirectoryId,
    // Unix 复读会话文件的只读句柄必须随锁一起持有，并在存档模块释放进程占位之前关闭。
    #[cfg(unix)]
    _reader: Option<File>,
    session: ServerSession,
}

/// 只保留相对位置。Unix 移动父目录后沿用原锁，Windows 在新位置重新取得禁止删除的子文件句柄。
#[derive(Default)]
pub(super) struct Worlds {
    entries: BTreeMap<String, HeldWorld>,
    opened: usize,
}

impl Worlds {
    /// 两个平台的打开顺序不同。调用方只选择读取已有锁文件时是复制还是比对，均不得创建源文件。
    fn hold(
        &mut self,
        world: &str,
        path: &Path,
        id: DirectoryId,
        read: impl FnOnce(&Path) -> Result<File>,
    ) -> Result<bool> {
        let file = game::checked_path(path, "session.lock", false)?;
        let exists = file.try_exists()?;
        if exists {
            // 与开服备份共用相同的同时持锁上限，超限时停止而不是漏掉部分世界。
            ensure!(
                self.opened < 256,
                "{}",
                phase(
                    "世界会话文件过多，未发布副本。",
                    "Too many world sessions. Nothing was published.",
                )
            );
            self.opened += 1;
        }
        // Unix 在打开第二个句柄前先取得进程内占位。Windows 读句柄拒绝写共享，必须读完关闭后再申请写锁。
        #[cfg(unix)]
        let session = ServerSession::open(path)?;
        let reader = exists.then(|| read(&file)).transpose()?;
        #[cfg(windows)]
        let session = {
            drop(reader);
            ServerSession::open(path)?
        };
        ensure!(
            file.try_exists()? == exists && identify_directory(path)?.1 == id,
            "世界或会话已变化。"
        );
        session.check(path)?;
        self.entries.insert(
            world.to_owned(),
            HeldWorld {
                id,
                #[cfg(unix)]
                _reader: reader,
                session,
            },
        );
        Ok(exists)
    }

    pub(super) fn check(&self, root: &Path, job: &Job) -> Result<()> {
        for (world, held) in &self.entries {
            // 未创建会话文件的世界同样可能很多；未提交的任务逐项响应暂停或取消。
            job.check()?;
            // 只查目录和已持有的会话，不能重新打开锁文件后再关闭，否则会解除 Unix 进程记录锁。
            let path = game::checked_path(root, world, true)?;
            ensure!(
                identify_directory(&path)?.1 == held.id,
                "原世界目录已被替换。"
            );
            held.session.check(&path)?;
        }
        Ok(())
    }
}

impl Original {
    pub(super) fn lock_worlds(&self, root: &Path, job: &Job) -> Result<Worlds> {
        let mut locks = Worlds::default();
        for (world, expected) in &self.worlds {
            job.check()?;
            let path = game::checked_path(root, world, true)?;
            let id = identify_directory(&path)?.1;
            ensure!(
                matches!(self.nodes.get(world), Some(Node::Folder(saved)) if *saved == id),
                "原世界目录已被替换。"
            );
            let found = locks.hold(world, &path, id, |file| {
                self.check_file(
                    expected.as_deref().context("原世界出现了新会话。")?,
                    file,
                    job,
                )
            })?;
            ensure!(found == expected.is_some(), "原世界会话已变化。");
        }
        Ok(locks)
    }

    /// 备份发布前检查仍在原址的源树，替换时检查移到持久快照区的原树。两者都必须逐项排除增删和改写。
    pub(super) fn verify_source(&self, root: &Path, locks: &Worlds, job: &Job) -> Result<()> {
        ensure!(
            locks.entries.len() == self.worlds.len(),
            "未取得完整的世界会话。"
        );
        locks.check(root, job)?;
        let mut count = 0;
        let progress = phase("复核原实例快照", "Rechecking original snapshot");
        visit_tree(root, progress, job, |key, path, directory| {
            let node = self
                .nodes
                .get(&key)
                .context("原实例中出现了未核对的新文件。")?;
            if directory {
                let current = identify_directory(path)?.1;
                ensure!(
                    matches!(node, Node::Folder(saved) if *saved == current),
                    "原实例中的目录已变化。"
                );
            } else if let Some(world) = session_parent(&key) {
                // 会话在交接时已经核实；持锁期间只核对身份和元数据，Unix 尤其不能重新开关文件。
                ensure!(locks.entries.contains_key(world), "缺少世界会话。");
                let Node::File(stamp) = node else {
                    anyhow::bail!("世界会话类型已变化。")
                };
                #[cfg(unix)]
                {
                    let metadata = fs::symlink_metadata(path)?;
                    ensure!(
                        metadata.len() == stamp.bytes
                            && metadata.modified()? == stamp.modified
                            && (metadata.dev(), metadata.ino()) == stamp.number
                            && physical(&metadata) == stamp.identity,
                        "原世界会话文件已变化。"
                    );
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    use windows_sys::Win32::Storage::FileSystem::{
                        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
                        FILE_SHARE_WRITE,
                    };
                    // 只查询属性，既不读被独占锁住的字节，也不拒绝现有写句柄。核实读完到上锁之间没有换件。
                    let attributes = File::options()
                        .access_mode(FILE_READ_ATTRIBUTES)
                        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                        .open(path)?;
                    ensure!(
                        Stamp::read(&attributes)? == *stamp,
                        "原世界会话文件已变化。"
                    );
                }
            } else {
                drop(self.check_file(&key, path, job)?);
            }
            count += 1;
            Ok(())
        })?;
        // 遍历已拒绝重名且每一项都属于原树，数量相等才能排除静默删除和空目录遗漏。
        ensure!(count == self.nodes.len(), "原实例的文件或目录已减少。");
        Ok(())
    }
}

#[test]
fn history_backup_guards_world_and_rechecks_source() -> Result<()> {
    // 一个存档已有游戏会话文件，另一个从未创建。备份不能在后者写入一把新锁。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let path = root.join("instances/Backup");
    let world = path.join(".minecraft/saves/One");
    let other = path.join(".minecraft/saves/Two");
    fs::create_dir_all(&world)?;
    fs::create_dir_all(&other)?;
    fs::write(world.join("level.dat"), b"first")?;
    fs::write(world.join("session.lock"), b"session")?;
    fs::write(other.join("level.dat"), b"second")?;
    let item = stage_mmc(&path, "Backup", &component_index("1.21.1", "", "")?)?;
    let job = || Job::new(&egui::Context::default(), "核对备份源实例");
    let active = ServerSession::open(&world)?;
    let blocked = job();
    assert!(save(root, &item, None, &blocked).is_err());
    assert!(blocked.can_cancel() && list(root, &item.id, &job())?.is_empty());
    drop(active);

    // 副本没有损坏，但复制后源树多出了文件。必须持锁至最终复核，并拒绝把这份过期副本当作成功备份。
    let payload = temp.path().join("payload");
    fs::create_dir(&payload)?;
    let (original, locks) = Original::copy(&item, &payload, &job())?;
    assert!(ServerSession::open(&world).is_err());
    assert!(scan(&payload, None, &job())? == original.tree);
    fs::write(world.join("late.dat"), b"latest")?;
    assert!(original.verify_source(&path, &locks, &job()).is_err());
    drop(locks);

    // 后续正常备份应能重新取得锁，并把真实会话内容和最新进度同时写入快照。
    let saved = save(root, &item, None, &job())?.join("instance/.minecraft/saves");
    assert_eq!(fs::read(saved.join("One/session.lock"))?, b"session");
    assert_eq!(fs::read(saved.join("One/late.dat"))?, b"latest");
    assert!(!saved.join("Two/session.lock").exists() && !other.join("session.lock").exists());
    Ok(())
}

#[test]
fn history_replacement_restores_late_world_write() -> Result<()> {
    // 用真实暂存树和真实会话文件模拟最后一次哈希完成后，游戏又保存了一次同长度的区块。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let path = root.join("instances/Demo");
    let world = path.join(".minecraft/saves/One");
    let region = world.join("region/r.0.0.mca");
    fs::create_dir_all(world.join("region"))?;
    fs::write(world.join("session.lock"), b"session")?;
    fs::write(world.join("level.dat"), b"level")?;
    fs::write(&region, b"first")?;
    let item = stage_mmc(&path, "Demo", &component_index("1.21.1", "", "")?)?;
    let job = Job::new(&egui::Context::default(), "核对原树交接");
    let stage = root.join("stage");
    fs::create_dir(&stage)?;
    let copied = scan(&path, Some(&stage), &job)?;
    let original = Original::read(&item, &job)?;
    assert!(original.tree == copied);

    // 同一世界已被存档模块占用时不能接管。占用结束后继续用同一份凭据，覆盖实际的回退分支。
    let active = ServerSession::open(&world)?;
    assert!(original.lock_worlds(&path, &job).is_err());
    active.check(&world)?;
    drop(active);
    let modified = fs::metadata(&region)?.modified()?;
    fs::write(&region, b"later")?;
    File::options()
        .write(true)
        .open(&region)?
        .set_modified(modified)?;
    assert!(replace(root, &item, &stage, original, "环境回退前", &job).is_err());
    // 不是预览时提前拒绝：已经进入提交阶段，仍须把原物理目录、UUID 和最新存档一同移回。
    assert!(!job.can_cancel());
    verify(root, &item)?;
    assert_eq!(fs::read(&region)?, b"later");
    assert_eq!(
        fs::read(stage.join(".minecraft/saves/One/region/r.0.0.mca"))?,
        b"first"
    );
    drop(recovery::idle(root)?);
    Ok(())
}
