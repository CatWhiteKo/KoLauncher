//! 启动器数据目录内的一份本地蓝图库。名称从不参与路径拼接，不依赖原世界、实例或联网服务。
use super::*;
use std::{collections::HashSet, io::Write, sync::Mutex};

const FILE: &str = "blueprints.jsonl";
const MAX_ENTRIES: usize = 128;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_LINE: usize = 320 * 1024;
pub(super) const NAME_LIMIT: usize = 48;

// 启动器已独占 data/launcher.lock；再串行化同进程中全局世界页与实例页的蓝图库发布。
static PUBLISH: Mutex<()> = Mutex::new(());

#[derive(Clone)]
pub(super) struct Library {
    directory: DirectoryId,
    original: Option<region::Fingerprint>,
    pub entries: Vec<Arc<Blueprint>>,
}

pub(super) fn valid_name(name: &str) -> bool {
    // 禁止控制符、多行和双向覆盖字符，保留用户的语言、内部空格与大小写。
    !name.is_empty()
        && name == name.trim()
        && name.chars().count() <= NAME_LIMIT
        && !name.chars().any(|value| {
            value.is_control()
                || matches!(value, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
        })
}

fn conflict() -> &'static str {
    t(
        "蓝图库已变化，请刷新后重试。",
        "The blueprint library changed. Refresh and retry.",
    )
}

fn full() -> &'static str {
    t(
        "蓝图库上限为 128 项、16 MiB。",
        "The library is limited to 128 entries and 16 MiB.",
    )
}

fn duplicate() -> &'static str {
    t(
        "蓝图名称重复，请换一个名称。",
        "This blueprint name is already in use.",
    )
}

/// 必须区分「文件从未建立」和「已有空库」，否则其他窗口刚清空的库会被旧快照恢复。
fn read(root: &Path, job: &Job) -> Result<Option<Vec<u8>>> {
    job.check()?;
    let path = root.join(FILE);
    if !exists(&path, false)? {
        return Ok(None);
    }
    let file = crate::packs::open_local(&path)?;
    let length = file.metadata()?.len();
    ensure!(length <= MAX_BYTES as u64, full());
    // 通过已经验证过的句柄分段读取，多取一字节检测并发追加，并允许随时取消大库读取。
    let mut input = file.take(length + 1);
    let mut data = Vec::with_capacity(length as usize);
    let mut buffer = [0_u8; 32 * 1024];
    loop {
        job.check()?;
        let amount = input.read(&mut buffer)?;
        if amount == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..amount]);
    }
    ensure!(data.len() as u64 == length, conflict());
    Ok(Some(data))
}

impl Library {
    pub fn load(root: &Path, job: &Job) -> Result<Self> {
        let (_guard, directory) = identify_directory(root)?;
        let raw = read(root, job)?;
        let mut entries = Vec::new();
        let mut names = HashSet::new();
        if let Some(bytes) = &raw {
            // 按行限制单次反序列化大小，任何坏记录都会中止加载，绝不拿残缺列表回写覆盖原库。
            for record in bytes.split_inclusive(|&byte| byte == b'\n') {
                job.check()?;
                ensure!(
                    entries.len() < MAX_ENTRIES && record.len() <= MAX_LINE,
                    full()
                );
                let entry: Blueprint = serde_json::from_slice(record).with_context(|| {
                    format!(
                        "{} #{}",
                        t("无法读取蓝图", "Invalid blueprint"),
                        entries.len() + 1
                    )
                })?;
                entry.validate()?;
                ensure!(
                    names.insert(crate::packs::local_file_key(&entry.name)),
                    duplicate()
                );
                entries.push(Arc::new(entry));
            }
        }
        ensure!(identify_directory(root)?.1 == directory, conflict());
        Ok(Self {
            directory,
            original: raw.as_deref().map(region::digest),
            entries,
        })
    }

    pub fn check_name(&self, name: &str, except: Option<usize>) -> Result<()> {
        ensure!(
            valid_name(name),
            t("请输入有效的蓝图名称。", "Enter a valid blueprint name.")
        );
        let key = crate::packs::local_file_key(name);
        ensure!(
            !self.entries.iter().enumerate().any(|(index, entry)| {
                Some(index) != except && crate::packs::local_file_key(&entry.name) == key
            }),
            duplicate()
        );
        ensure!(except.is_some() || self.entries.len() < MAX_ENTRIES, full());
        Ok(())
    }

    pub fn rename(&mut self, index: usize, name: String) -> Result<()> {
        self.check_name(&name, Some(index))?;
        // 只复制正在改名的一项，不修改仍显示在另一窗口中的快照。
        let entry = self.entries.get_mut(index).context(conflict())?;
        Arc::make_mut(entry).name = name;
        Ok(())
    }

    pub fn save(mut self, root: &Path, job: &Job) -> Result<Self> {
        job.check()?;
        ensure!(self.entries.len() <= MAX_ENTRIES, full());
        let (_guard, directory) = identify_directory(root)?;
        ensure!(self.directory == directory, conflict());
        let mut bytes = Vec::new();
        let mut names = HashSet::new();
        // 写入端同样复核材料、名称和总量。用户确认移除的是一条记录，不是磁盘文件或源世界。
        for entry in &self.entries {
            job.check()?;
            entry.validate()?;
            ensure!(
                names.insert(crate::packs::local_file_key(&entry.name)),
                duplicate()
            );
            let start = bytes.len();
            serde_json::to_writer(&mut bytes, entry.as_ref())?;
            bytes.push(b'\n');
            ensure!(
                bytes.len() - start <= MAX_LINE && bytes.len() <= MAX_BYTES,
                full()
            );
        }

        // 暂存文件和目标同盘。写完并同步之后才检查原文，失败时保留原库和界面中的上一次快照。
        let mut next = tempfile::Builder::new()
            .prefix(".ko-blueprint-")
            .tempfile_in(root)?;
        next.write_all(&bytes)?;
        next.as_file().sync_all()?;
        let fingerprint = region::digest(&bytes);
        let _publish = PUBLISH.try_lock().map_err(|_| {
            anyhow::anyhow!(t(
                "其他窗口正在更新蓝图库。",
                "Another window is updating the library.",
            ))
        })?;
        let current = read(root, job)?;
        ensure!(
            self.original == current.as_deref().map(region::digest)
                && identify_directory(root)?.1 == self.directory,
            conflict()
        );
        let path = root.join(FILE);
        // 进入提交点后不再响应取消。首次发布使用不覆盖原语，已存在的库只替换刚刚核对过的版本。
        job.commit()?;
        if self.original.is_none() {
            next.persist_noclobber(&path).map_err(|error| error.error)?;
        } else {
            next.persist(&path).map_err(|error| error.error)?;
        }
        self.original = Some(fingerprint);
        Ok(self)
    }
}
