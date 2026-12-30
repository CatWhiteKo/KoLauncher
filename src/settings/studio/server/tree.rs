//! 服务端备份和单人转服共用的只读快照。只在明确的文件任务中遍历，不参与日常启动。
use super::*;
use std::collections::{BTreeMap, HashSet};

// 与世界归档一致，条目、路径索引和实际传输量分别设限，不能靠大量空文件绕过字节限制。
pub(super) const MAX_ENTRIES: usize = 150_000;
pub(super) const MAX_BYTES: u64 = 64 << 30;
pub(super) const MAX_NAMES: usize = 16 << 20;

/// 暂存树可能含玩家档、口令和本机目录名。Unix 从创建时就只允许当前用户访问。
pub(super) fn stage(parent: &Path, prefix: &str) -> Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    Ok(builder.tempdir_in(parent)?)
}

#[derive(PartialEq, Eq)]
enum Node {
    Folder(library::DirectoryId),
    Lock,
    File(u64, std::time::SystemTime, io::physical::Physical),
}

impl Node {
    fn file(input: &File) -> Result<Self> {
        let meta = input.metadata()?;
        // 同长替换、写回旧修改时间也不能通过复核，物理编号和变更时间仅在内存中保留。
        #[cfg(windows)]
        let identity = io::physical::physical(input);
        #[cfg(unix)]
        let identity = io::physical::physical(&meta);
        Ok(Self::File(
            meta.len(),
            meta.modified()?,
            identity.context("无法核实源文件身份。")?,
        ))
    }
}

pub(super) struct Tree {
    root: PathBuf,
    guard: (File, library::DirectoryId),
    nodes: BTreeMap<String, Node>,
    locks: Vec<(PathBuf, saves::ServerSession)>,
    pub(super) bytes: u64,
    pub(super) files: usize,
}

impl Tree {
    pub(super) fn open(
        root: &Path,
        include: &impl Fn(&str, bool) -> Result<bool>,
        job: &Job,
    ) -> Result<Self> {
        job.check()?;
        packs::check_local(root)?;
        let guard = identify_directory(root)?;
        let mut locks = Vec::new();
        let (nodes, bytes, files) = inventory(root, include, Some(&mut locks), job)?;
        Ok(Self {
            root: root.to_owned(),
            guard,
            nodes,
            locks,
            bytes,
            files,
        })
    }

    /// 逐个打开已经审核的原路径，不把枚举时的裸路径直接传给复制或压缩代码。
    pub(super) fn visit(
        &self,
        phase: &str,
        job: &Job,
        mut accept: impl FnMut(&str, &mut File, u64) -> Result<()>,
    ) -> Result<()> {
        let mut done = 0;
        // 单人转服要先知道世界入口中的玩家身份，再决定同 UUID 的独立档是否写入。
        // 只重排已锁定的清单，不另开未核验的文件；大写目录也不能抢在 level.dat 前被复制。
        let level = self
            .nodes
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("level.dat"));
        let rest = self
            .nodes
            .iter()
            .filter(|(name, _)| !name.eq_ignore_ascii_case("level.dat"));
        for (name, node) in level.chain(rest) {
            job.check()?;
            let Node::File(bytes, ..) = node else {
                continue;
            };
            job.progress(phase, done, self.files);
            let mut input = packs::open_local(&game::checked_path(&self.root, name, false)?)?;
            ensure!(Node::file(&input)? == *node, "源文件已变化，请重新操作。");
            accept(name, &mut input, *bytes)?;
            ensure!(Node::file(&input)? == *node, "读取期间源文件已变化。");
            done += 1;
        }
        Ok(())
    }

    /// 最后复核整份清单，包含已经复制过的文件、目录增删和中途出现的会话锁。
    pub(super) fn verify(
        &self,
        include: &impl Fn(&str, bool) -> Result<bool>,
        job: &Job,
    ) -> Result<()> {
        job.check()?;
        job.progress(t("复核源文件", "Rechecking source files"), 0, 0);
        ensure!(
            identify_directory(&self.root)?.1 == self.guard.1,
            "源目录已被替换。"
        );
        for (folder, session) in &self.locks {
            session.check(folder)?;
        }
        let (now, _, _) = inventory(&self.root, include, None, job)?;
        ensure!(now == self.nodes, "复制期间源目录发生变化，未发布副本。");
        for (folder, session) in &self.locks {
            session.check(folder)?;
        }
        ensure!(
            identify_directory(&self.root)?.1 == self.guard.1,
            "源目录已被替换。"
        );
        job.check()
    }
}

fn inventory(
    root: &Path,
    include: &impl Fn(&str, bool) -> Result<bool>,
    mut locks: Option<&mut Vec<(PathBuf, saves::ServerSession)>>,
    job: &Job,
) -> Result<(BTreeMap<String, Node>, u64, usize)> {
    let mut nodes = BTreeMap::new();
    let mut keys = HashSet::new();
    let mut names = 0;
    let mut bytes = 0u64;
    let mut files = 0;
    let mut walk = walkdir::WalkDir::new(root)
        .follow_root_links(false)
        .min_depth(1)
        .into_iter();
    while let Some(entry) = walk.next() {
        job.check()?;
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(path)?;
        ensure!(
            io::regular(&meta) && (meta.is_dir() || meta.is_file()),
            "源目录含链接或特殊文件。"
        );
        let name = path
            .strip_prefix(root)?
            .to_str()
            .context("源文件名不是 UTF-8。")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        names += name.len();
        ensure!(
            entries_safe(&name) && names <= MAX_NAMES && keys.len() < MAX_ENTRIES,
            "源目录路径不安全或条目过多。"
        );
        // 包括目录在内先查重，防止 Windows 在回档时把两个不同世界合并到同一路径。
        ensure!(
            keys.insert(packs::local_file_key(&name)),
            "存在大小写或 Unicode 冲突的文件。"
        );
        if !include(&name, meta.is_dir())? {
            if meta.is_dir() {
                walk.skip_current_dir();
            }
            continue;
        }
        let node = if meta.is_dir() {
            Node::Folder(identify_directory(path)?.1)
        } else if entry.file_name().eq_ignore_ascii_case("session.lock") {
            // 二次枚举不能重新打开锁文件，否则 Unix 关闭任意同文件句柄都会释放记录锁。
            if let Some(sessions) = &mut locks {
                ensure!(sessions.len() < 256, "世界会话文件过多。");
                let folder = path.parent().context("世界目录无效。")?;
                sessions.push((folder.to_owned(), saves::ServerSession::open(folder)?));
            }
            Node::Lock
        } else {
            let input = packs::open_local(&game::checked_path(root, &name, false)?)?;
            let node = Node::file(&input)?;
            bytes = bytes
                .checked_add(input.metadata()?.len())
                .filter(|total| *total <= MAX_BYTES)
                .context("副本超过 64 GiB。")?;
            files += 1;
            node
        };
        nodes.insert(name, node);
    }
    Ok((nodes, bytes, files))
}

pub(super) fn entries_safe(name: &str) -> bool {
    packs::safe_relative(name) && !name.contains(';')
}

/// 只在新暂存树下创建文件，逐层拒绝链接；并发出现的同名文件永远不会被截断。
pub(super) fn new_file(root: &Path, name: &str) -> Result<File> {
    ensure!(entries_safe(name), "目标文件名不安全。");
    let mut folder = root.to_owned();
    let mut parents = vec![identify_directory(root)?.0];
    let mut parts = name.split('/');
    let leaf = parts.next_back().context("缺少目标文件名。")?;
    for part in parts {
        folder.push(part);
        if !saves::exists(&folder, true)? {
            fs::create_dir(&folder)?;
        }
        parents.push(identify_directory(&folder)?.0);
    }
    File::create_new(folder.join(leaf)).context("无法新建副本文件，请检查文件冲突和写入权限。")
}

/// ZIP 解压和普通文件复制都以实际读出的字节数为准，超额部分不写入目标。
pub(super) fn copy(
    input: &mut impl Read,
    output: &mut impl Write,
    expected: u64,
    job: &Job,
) -> Result<()> {
    ensure!(expected <= MAX_BYTES, "单个文件过大。");
    let mut buffer = [0; 65536];
    let mut remaining = expected;
    loop {
        job.check()?;
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        remaining = remaining
            .checked_sub(count as u64)
            .context("文件超过声明长度。")?;
        output.write_all(&buffer[..count])?;
    }
    ensure!(remaining == 0, "文件未完整复制。");
    Ok(())
}
