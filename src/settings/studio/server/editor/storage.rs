//! 只对打开时的文件版本提交。空文件与尚未创建的文件必须严格区分。
use super::*;
use std::io::{Read, Write};
use std::sync::{
    Mutex, Weak,
    atomic::{AtomicU64, Ordering},
};

/// 每个物理目录的每份文件只有一个修订号。入口路径、控制台和控件撤销栈不参与共享。
struct Revision {
    identity: library::DirectoryId,
    name: &'static str,
    sequence: AtomicU64,
}

impl Revision {
    fn shared(identity: library::DirectoryId, name: &'static str) -> Arc<Self> {
        // 只索引仍有快照的文件。重定位或移除最后一个入口后，不常驻目录句柄、路径或文件正文。
        static ACTIVE: Mutex<Vec<Weak<Revision>>> = Mutex::new(Vec::new());
        let mut active = ACTIVE.lock().expect("服务端文件修订索引锁异常");
        active.retain(|revision| revision.strong_count() != 0);
        if let Some(shared) = active
            .iter()
            .filter_map(Weak::upgrade)
            .find(|revision| revision.identity == identity && revision.name == name)
        {
            return shared;
        }
        let shared = Arc::new(Self {
            identity,
            name,
            sequence: AtomicU64::new(0),
        });
        active.push(Arc::downgrade(&shared));
        shared
    }

    /// 提交文件和进程退出都可能改变磁盘正文。只推进共享修订，不在后台读取或覆盖任何草稿。
    fn advance(&self) -> u64 {
        self.sequence.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
    }
}

/// 服务端自行写入不会走编辑器提交。退出时只让同一物理目录的属性快照过期，名单仍由运行锁管理。
pub(in crate::settings::studio::server) fn invalidate_properties(directory: library::DirectoryId) {
    Revision::shared(directory, "server.properties").advance();
}

pub(super) struct Snapshot {
    folder: PathBuf,
    revision: Arc<Revision>,
    observed: u64,
    original: Option<String>,
    pub(super) failed: bool,
}

impl Snapshot {
    /// 与启动和备份一样比较目录身份。不同路径拼写、不同 JAR 和参数入口不能绕过同一个运行锁。
    pub(super) fn in_use(&self, running_dirs: &[library::DirectoryId]) -> bool {
        running_dirs.contains(&self.revision.identity)
    }

    pub(super) fn stale(&self) -> bool {
        self.observed != self.revision.sequence.load(Ordering::Acquire)
    }

    pub(super) fn open(folder: &Path, name: &'static str) -> Result<Self> {
        // 限定目标集合，配置项、玩家名和自定义规则均不能成为路径的一部分。
        ensure!(
            matches!(name, "server.properties" | "whitelist.json" | "ops.json"),
            "未知的服务端配置。"
        );
        let (_guard, identity) = identify_directory(folder)?;
        // 先记修订再读取，若期间发生提交，下一帧宁可重读一次也不把旧内容标作最新。
        let revision = Revision::shared(identity, name);
        let observed = revision.sequence.load(Ordering::Acquire);
        let original = read(&folder.join(name))?.map(|(_, text)| text);
        Ok(Self {
            folder: folder.to_owned(),
            revision,
            observed,
            original,
            failed: false,
        })
    }

    pub(super) fn source(&self) -> &str {
        // 缺失名单以空数组供界面解析，直到发生真实编辑才创建文件。
        self.original
            .as_deref()
            .unwrap_or(if self.revision.name == "server.properties" {
                ""
            } else {
                "[]"
            })
    }

    pub(super) fn commit(&mut self, next: String) -> Result<()> {
        self.failed = true;
        // 另一入口提交或服务端退出后都不能复用旧草稿。其余外部变动仍靠写前原文比对拦截。
        ensure!(
            !self.stale(),
            "文件快照已过期，未覆盖。请保留草稿后重新读取。"
        );
        ensure!(next.len() as u64 <= io::MAX_CONFIG, "配置超过 8 MiB。");
        let (_guard, identity) = identify_directory(&self.folder)?;
        ensure!(
            identity == self.revision.identity,
            "服务端目录已被替换，请重新读取。"
        );
        let path = self.folder.join(self.revision.name);

        // 先在同一卷完成全部写入和刷新，把最终检查放到原子替换之前。
        let mut temp = tempfile::NamedTempFile::new_in(&self.folder)?;
        temp.write_all(next.as_bytes())?;
        #[cfg(unix)]
        if self.original.is_some() {
            // 保留原有访问权限，避免可包含口令的文件在替换后变为公开可读。
            temp.as_file()
                .set_permissions(fs::symlink_metadata(&path)?.permissions())?;
        }
        temp.as_file().sync_all()?;
        let current = read(&path)?;
        ensure!(
            current.as_ref().map(|(_, text)| text) == self.original.as_ref(),
            "文件已在外部更改，未覆盖。请重新读取后再编辑。"
        );
        if let Some((handle, _)) = current {
            ensure!(
                !handle.metadata()?.permissions().readonly(),
                "文件为只读，未替换。"
            );
            // 原文和只读属性都核对完后立即释放校验句柄。Windows 若仍持有旧文件，
            // 同目录的原子替换会被拒绝。目录保护句柄继续持有，失败时原文件仍然保留。
            drop(handle);
            temp.persist(&path)
                .context("无法原子替换配置，请检查文件占用和权限。")?;
        } else {
            // 文件可能在最后一次读盘之后由服务端创建，此时拒绝覆盖。
            temp.persist_noclobber(&path)
                .context("无法创建配置，目标可能已存在。")?;
        }
        self.original = Some(next);
        // 仅原子替换成功后通知同目录同文件的其余快照。当前入口继续使用刚校验过的正文。
        self.observed = self.revision.advance();
        self.failed = false;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn server_regression_shared_file_revisions() -> Result<()> {
    // 两个入口通过不同路径拼写打开同一份文件。修订不能影响另一份名单或另一个目录。
    let root = tempfile::tempdir()?;
    let other = tempfile::tempdir()?;
    for name in ["server.properties", "whitelist.json", "ops.json"] {
        let mut first = Snapshot::open(root.path(), name)?;
        let mut second = Snapshot::open(&root.path().join("."), name)?;
        let neighbor = Snapshot::open(other.path(), name)?;
        let unrelated_name = if name == "ops.json" {
            "whitelist.json"
        } else {
            "ops.json"
        };
        let unrelated = Snapshot::open(root.path(), unrelated_name)?;
        let text = if name == "server.properties" {
            "server-port=25570"
        } else {
            "[ ]"
        };
        second.commit(text.to_owned())?;
        assert!(first.stale() && !second.stale() && !neighbor.stale() && !unrelated.stale());
        assert!(first.commit(String::new()).is_err());
        // 外部改动没有内部修订号，仍须依赖写前原文检查；失败的提交不能误发刷新通知。
        let current = Snapshot::open(root.path(), name)?;
        assert_eq!(current.source(), text);
        fs::write(root.path().join(name), "external")?;
        assert!(second.commit(String::new()).is_err());
        assert!(!current.stale());
    }
    Ok(())
}

/// 把校验句柄交给调用方，Windows 在比对内容和属性期间禁止原地写入，完成检查再关闭。
fn read(path: &Path) -> Result<Option<(File, String)>> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
        };
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // 同时校验真实句柄类型、声明长度与实际读取量，异常编码不能用替换字符回写。
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && io::regular(&meta) && meta.len() <= io::MAX_CONFIG,
        "只允许读取不超过 8 MiB 的普通文件。"
    );
    let mut text = String::new();
    (&file)
        .take(io::MAX_CONFIG + 1)
        .read_to_string(&mut text)
        .context("无法按 UTF-8 读取配置。")?;
    ensure!(
        text.len() as u64 == meta.len(),
        "读取时文件长度发生变化，请重试。"
    );
    Ok(Some((file, text)))
}
