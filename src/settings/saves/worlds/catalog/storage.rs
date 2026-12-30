//! 跨实例操作同时绑定源与目标。先在目标实例内准备完整副本，再通过世界归档的发布入口落盘。
use super::*;
use crate::packs;
use std::fs::File;
use std::io::Write;

impl Index {
    pub(super) fn read_instance(&mut self, item: &Instance, job: &Job) -> Result<()> {
        // 查询和后续操作共用目录解析逻辑。首次启动前没有游戏目录，也应出现在目标选择器中。
        let (site, _handles) = Site::open(item)?;
        let worlds = if site.saves.is_some() {
            scan(item, job)?
        } else {
            Vec::new()
        };
        let number = self.sites.len();
        self.sites.push(site);
        self.rows.extend(worlds.into_iter().map(|world| Row {
            site: number,
            world,
            picture: None,
        }));
        Ok(())
    }
}

impl Site {
    fn open(item: &Instance) -> Result<(Self, Vec<File>)> {
        // cover_guard 同时核对实例目录编号和 UUID。重新解析游戏目录，拒绝两种拼写同时存在。
        let (base, instance) = item.cover_guard()?;
        let mut handles = vec![base, instance];
        let game = item.game_dir();
        ensure!(
            item.path.join(crate::mmc::pack::game_folder(&item.path)?) == game,
            "实例游戏目录已变化，请刷新后重试。"
        );
        // 每层只允许普通目录，保留已打开的句柄，避免 Windows 上核对后被同名联接替换。
        let mut hold = |path: &Path| -> Result<Option<DirectoryId>> {
            if !exists(path, true)? {
                return Ok(None);
            }
            let (file, id) = identify_directory(path)?;
            handles.push(file);
            Ok(Some(id))
        };
        let game_id = hold(&game)?;
        let saves = if game_id.is_some() {
            hold(&game.join("saves"))?
        } else {
            None
        };
        let search = format!(
            "{} {} {} {}",
            item.label(),
            item.id,
            item.version,
            item.loader
        )
        .to_lowercase();
        Ok((
            Self {
                item: item.clone(),
                game: game_id,
                saves,
                search,
            },
            handles,
        ))
    }

    fn verify(&self) -> Result<Vec<File>> {
        let (current, handles) = Self::open(&self.item)?;
        ensure!(
            (current.game, current.saves) == (self.game, self.saves),
            "游戏目录或存档目录已变化，请刷新后重试。"
        );
        Ok(handles)
    }

    /// 打开文件夹、读取缩略图与复制都只能访问本次扫描返回的 saves 直接子目录。
    pub(super) fn world(&self, path: &Path, identity: DirectoryId) -> Result<Vec<File>> {
        let mut handles = self.verify()?;
        let saves = self.item.game_dir().join("saves");
        ensure!(
            self.saves.is_some() && path.parent() == Some(saves.as_path()),
            "世界不在原实例的存档目录内。"
        );
        let (world, found) = identify_directory(path)?;
        ensure!(
            found == identity && exists(&path.join("level.dat"), false)?,
            "世界已移动或被替换，请刷新后重试。"
        );
        handles.push(world);
        Ok(handles)
    }
}

impl Catalog {
    /// 只处理可见窗口中的缺图项。整批共用一个任务，快速滚动不会为每一行启动新线程。
    pub(super) fn load_pictures(&mut self, ctx: &Context, rows: Vec<usize>) {
        if rows.is_empty() || self.thumbnails.is_some() || self.loading.is_some() {
            return;
        }
        let requests: Vec<_> = rows
            .into_iter()
            .map(|index| {
                let row = &self.index.rows[index];
                (
                    index,
                    self.index.sites[row.site].clone(),
                    row.world.dir.clone(),
                    row.world.identity,
                )
            })
            .collect();
        let painter = ctx.clone();
        self.thumbnails = Some(Task::start(ctx, "读取世界图标", move |job| {
            let mut images = Vec::with_capacity(requests.len());
            for (index, site, dir, identity) in requests {
                job.check()?;
                // 图标可缺失。沿用单实例页的 PNG、文件体积和解码尺寸上限，坏图不影响世界操作。
                let texture = (|| {
                    let _handles = site.world(&dir, identity).ok()?;
                    let bytes = io::read_limited(&dir.join("icon.png"), 512 * 1024).ok()?;
                    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                        return None;
                    }
                    let icon = io::decode_image(&bytes, true)
                        .ok()?
                        .thumbnail(80, 80)
                        .to_rgba8();
                    let size = [icon.width() as usize, icon.height() as usize];
                    let image = ColorImage::from_rgba_unmultiplied(size, &icon);
                    Some(painter.load_texture("世界图标", image, TextureOptions::NEAREST))
                })();
                images.push((
                    index,
                    Picture {
                        texture,
                        tried: true,
                    },
                ));
            }
            Ok(images)
        }));
    }

    pub(super) fn start_copy(&mut self, ctx: &Context, row: usize, to: usize) {
        // 在点击的同一帧登记两端 ID，后台只持有不可变快照，之后改名或刷新不会重定向本次复制。
        let row = &self.index.rows[row];
        let source = self.index.sites[row.site].clone();
        let target = self.index.sites[to].clone();
        let dir = row.world.dir.clone();
        let identity = row.world.identity;
        self.owners = [source.item.id.clone(), target.item.id.clone()];
        self.notice = None;
        self.transfer = Some(Task::start(
            ctx,
            text("复制世界", "Copying world"),
            move |job| {
                copy_world(&source, &dir, identity, &target, job).with_context(|| {
                    format!(
                        "复制世界失败，{} → {}",
                        source.item.label(),
                        target.item.label()
                    )
                })
            },
        ));
    }
}

/// 只持有原世界已有的会话锁，不向源存档写入任何文件。没有锁时提交前还会复查。
fn session(dir: &Path) -> Result<Option<File>> {
    let path = dir.join("session.lock");
    if !exists(&path, false)? {
        return Ok(None);
    }
    let file = packs::open_local(&path)?;
    #[cfg(windows)]
    file.try_lock().context("该世界正在使用，请先退出游戏。")?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: Java FileChannel 使用 POSIX 记录锁。只读句柄从开头申请读锁，与游戏的写锁互斥。
        let mut lock: libc::flock = unsafe { std::mem::zeroed() };
        lock.l_type = libc::F_RDLCK as _;
        lock.l_whence = libc::SEEK_SET as _;
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &lock) } < 0 {
            return Err(std::io::Error::last_os_error()).context("该世界正在使用，请先退出游戏。");
        }
    }
    Ok(Some(file))
}

/// 只在已核对的暂存树下创建文件。逐层持有父目录，防止已有的中间层被换成目录联接。
fn create_file(root: &Path, relative: &str) -> Result<File> {
    ensure!(packs::safe_relative(relative), "世界文件路径不安全。");
    let mut parent = root.to_owned();
    let mut parents = Vec::new();
    let mut parts = relative.split('/');
    let leaf = parts.next_back().context("世界文件缺少名称。")?;
    for part in parts {
        parent.push(part);
        if !exists(&parent, true)? {
            fs::create_dir(&parent)?;
        }
        parents.push(identify_directory(&parent)?.0);
    }
    Ok(File::create_new(parent.join(leaf))?)
}

fn copy_world(
    source: &Site,
    dir: &Path,
    identity: DirectoryId,
    target: &Site,
    job: &Job,
) -> Result<String> {
    job.check()?;
    let _source = source.world(dir, identity)?;
    let _target = target.verify()?;
    // 实例标识可能带有外部库命名空间，物理路径也要分别比较，禁止把副本递归写进源世界。
    let from = source.item.path.canonicalize()?;
    let to = target.item.path.canonicalize()?;
    ensure!(
        source.item.id != target.item.id
            && source.item.uuid != target.item.uuid
            && !to.starts_with(&from)
            && !from.starts_with(&to)
            && source.game != target.game
            && source.saves != target.saves,
        "请选择另一独立实例。"
    );
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .context("世界目录名称无效。")?;
    let stem = packs::instance_stem(name);
    ensure!(
        packs::safe_relative(&stem) && !stem.contains('/'),
        "世界目录名不安全。"
    );
    let lock = session(dir)?;
    let level = dir.join("level.dat");
    let before = io::read_limited(&level, 32 << 20)?;

    // 暂存放在目标实例根下，游戏不会看到半成品。取消、校验失败时只释放本次临时目录。
    io::space::require_tree(&target.item.path, dir, job)?;
    let stage = tempfile::Builder::new()
        .prefix(".ko-world-")
        .tempdir_in(&target.item.path)?;
    let (pending, pending_id) = identify_directory(stage.path())?;
    let mut remaining = 64_u64 << 30;
    let mut buffer = vec![0; 128 * 1024];
    job.progress(tr("复制世界文件"), 0, 0);
    archive::visit(dir, job, |relative, _, size| {
        // visit 已限制数量、校验相对路径并跳过 session.lock。另用本地安全句柄拒绝硬链接和重定向。
        if relative.eq_ignore_ascii_case("session.lock") {
            return Ok(());
        }
        ensure!(size <= remaining, "世界体积超过 64 GiB。");
        remaining -= size;
        let mut input = packs::open_local(&dir.join(relative))?;
        let modified = input.metadata()?.modified()?;
        let mut output = create_file(stage.path(), relative)?;

        // 大型区块文件按块响应取消；对照枚举时长度，截短、增长和写入期间的修改均停止发布。
        let mut left = size;
        loop {
            job.check()?;
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            ensure!(n as u64 <= left, "世界文件已增长，{relative}。");
            output.write_all(&buffer[..n])?;
            left -= n as u64;
        }
        ensure!(
            left == 0 && input.metadata()?.modified()? == modified,
            "复制期间世界文件已变化，{relative}。"
        );
        Ok(())
    })?;

    // 以暂存副本实际的 level.dat 验证 NBT，再复核两端和会话状态，避免把换档后的数据发给旧选择。
    job.check()?;
    metadata(stage.path()).context("无法读取副本的世界信息。")?;
    let _source_again = source.world(dir, identity)?;
    let _target_again = target.verify()?;
    ensure!(
        identify_directory(stage.path())?.1 == pending_id
            && exists(&dir.join("session.lock"), false)? == lock.is_some()
            && io::read_limited(&level, 32 << 20)? == before
            && io::read_limited(&stage.path().join("level.dat"), 32 << 20)? == before,
        "复制期间世界内容已变化，请刷新后重试。"
    );

    // 进入不可取消的短提交阶段。空实例只在此时创建游戏目录，归档模块负责 saves 和无覆盖编号。
    job.commit()?;
    if target.game.is_none() {
        fs::create_dir(target.item.game_dir())?;
    }
    drop(pending);
    let message = archive::Transfer::Import(stage, stem).finish(&target.item)?;
    Ok(format!("{} · {message}", target.item.label()))
}
