//! 枚举阶段只保存直接子文件的名称，真正选中玩家后才打开对应的两份 JSON。
use super::*;
use serde_json::Value;
use std::collections::BTreeMap;

const SOURCES: [&str; 2] = ["stats", "advancements"];

#[derive(Default)]
pub(super) struct Catalog {
    pub players: Vec<String>,
    // 26.1 起统计和进度一起放入 players，不能把升级时遗留的根目录文件叠加到新记录上。
    parent: Option<crate::library::DirectoryId>,
    // 玩家键可规范化，磁盘路径始终采用目录枚举的原名，绝不拼接搜索框内容。
    files: BTreeMap<String, [Option<PathBuf>; 2]>,
    directories: [Option<crate::library::DirectoryId>; 2],
    pub warnings: Vec<String>,
}

#[derive(Default)]
pub(super) struct Snapshot {
    pub catalog: Arc<Catalog>,
    pub selected: String,
    pub report: Report,
}

impl Catalog {
    fn collect(&mut self, world: &Path, index: usize, job: &Job) -> Result<()> {
        let dir = world.join(SOURCES[index]);
        if !exists(&dir, true)? {
            return Ok(());
        }
        // 持有目录句柄直至枚举结束。只接受一级 JSON，不递归遍历子目录和链接。
        let (_handle, id) = identify_directory(&dir)?;
        self.directories[index] = Some(id);
        for entry in fs::read_dir(&dir)? {
            job.check()?;
            let entry = entry?;
            let name = PathBuf::from(entry.file_name());
            if !name
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            {
                continue;
            }
            let Some(stem) = name.file_stem().and_then(|v| v.to_str()) else {
                self.warn("玩家文件名无法解码，已跳过。".into());
                continue;
            };
            let meta = match fs::symlink_metadata(entry.path()) {
                Ok(meta) => meta,
                Err(err) => {
                    // 某位玩家的文件在枚举期间被移走，不影响目录后续的其他玩家。
                    self.warn(format!("无法检查 {}，{err}", name.display()));
                    continue;
                }
            };
            if !io::regular(&meta) || !meta.is_file() {
                self.warn(format!("已跳过非常规文件 {}", name.display()));
                continue;
            }
            // 只合并同一 UUID 的大小写与连字符差异，其他文件保留原始标识，不猜测昵称。
            let key = uuid::Uuid::parse_str(stem)
                .map(|uuid| uuid.to_string())
                .unwrap_or_else(|_| stem.to_owned());
            ensure!(
                self.files.len() < 65_536 || self.files.contains_key(&key),
                "玩家数量超过读取上限。"
            );
            let slot = &mut self.files.entry(key).or_default()[index];
            if slot.is_some() {
                // 同一来源出现重名时拒绝任取其中一份，避免把两份记录相加或覆盖。
                *slot = Some(PathBuf::new());
            } else {
                *slot = Some(name);
            }
        }
        ensure!(identify_directory(&dir)?.1 == id, "读取时目录已变化。");
        Ok(())
    }

    fn warn(&mut self, text: String) {
        // 异常目录可能包含大量链接，限制提示内容，避免把整个目录搬进悬浮框。
        if self.warnings.len() < 5 {
            eprintln!("世界统计，{text}");
            self.warnings.push(text);
        }
    }

    fn scan(world: &Path, job: &Job) -> Result<Self> {
        let mut catalog = Self::default();
        let nested = world.join("players");
        let parent = exists(&nested, true)?
            .then(|| identify_directory(&nested))
            .transpose()?;
        catalog.parent = parent.as_ref().map(|(_, id)| *id);
        let world = if parent.is_some() {
            nested.as_path()
        } else {
            world
        };
        for (index, source) in SOURCES.iter().enumerate() {
            // 单个目录损坏时仍然允许浏览另一个目录，目录级错误始终随列表显示。
            if let Err(err) = catalog.collect(world, index, job) {
                job.check()?;
                catalog.warn(format!("{source} 目录读取不完整，{err:#}"));
            }
        }
        catalog.players = catalog.files.keys().cloned().collect();
        Ok(catalog)
    }

    fn document(&self, world: &Path, index: usize, name: &Path) -> Result<Value> {
        ensure!(
            !name.as_os_str().is_empty(),
            "同一玩家有多个同名记录，无法确认来源。"
        );
        // 切换玩家时从世界根目录重新取得父目录句柄，防止外部替换后沿用旧快照。
        let nested = world.join("players");
        let parent = exists(&nested, true)?
            .then(|| identify_directory(&nested))
            .transpose()?;
        ensure!(
            parent.as_ref().map(|(_, id)| *id) == self.parent,
            "玩家目录已变化，请刷新。"
        );
        let dir = if parent.is_some() {
            nested.as_path()
        } else {
            world
        }
        .join(SOURCES[index]);
        let (_handle, id) = identify_directory(&dir)?;
        ensure!(
            Some(id) == self.directories[index],
            "玩家数据目录已变化，请刷新。"
        );
        // 使用项目已有的只读句柄校验，拒绝重解析点和链接。分别限制声明长度与实际读取量。
        let file = crate::packs::open_local(&dir.join(name))?;
        ensure!(
            file.metadata()?.len() <= io::MAX_CONFIG,
            "玩家文件超过 8 MiB。"
        );
        let mut bytes = Vec::new();
        file.take(io::MAX_CONFIG + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= io::MAX_CONFIG,
            "读取时文件超过 8 MiB。"
        );
        ensure!(identify_directory(&dir)?.1 == id, "读取时玩家目录已变化。");
        Ok(serde_json::from_slice(&bytes)?)
    }
}

pub(super) fn load(
    item: &Instance,
    dir: &Path,
    identity: crate::library::DirectoryId,
    catalog: Option<Arc<Catalog>>,
    mut selected: String,
    job: &Job,
) -> Result<Snapshot> {
    // 逐层固定实例、游戏目录、saves 与世界，且只允许列表传入的那个直属世界目录。
    job.check()?;
    let _guard = guard(item)?;
    let saves = item.game_dir().join("saves");
    ensure!(
        dir.parent() == Some(saves.as_path()) && dir.file_name().is_some(),
        "世界路径无效。"
    );
    let (_saves, parent_id) = identify_directory(&saves)?;
    let (_world, actual) = identify_directory(dir)?;
    ensure!(
        actual == identity && exists(&dir.join("level.dat"), false)?,
        "世界已变化，请重新打开。"
    );

    // 初次打开或手动刷新时重新取两个目录的并集，优先留在上次选择的玩家。
    let catalog = match catalog {
        Some(catalog) => catalog,
        None => Arc::new(Catalog::scan(dir, job)?),
    };
    if !catalog.files.contains_key(&selected) {
        selected = catalog.players.first().cloned().unwrap_or_default();
    }
    let mut report = Report::default();
    if let Some(files) = catalog.files.get(&selected) {
        for (index, name) in files.iter().enumerate() {
            job.check()?;
            let Some(name) = name else {
                report.notes.push(format!("未找到 {} 记录", SOURCES[index]));
                continue;
            };
            // 两份文件独立解码。任一份损坏都不推断为零，也不会清除另一份的有效记录。
            let result = catalog.document(dir, index, name).and_then(|doc| {
                if index == 0 {
                    report.statistics(&doc, job)
                } else {
                    report.advancements(&doc, job)
                }
            });
            if let Err(err) = result {
                job.check()?;
                let message = format!("{} 读取失败，{err:#}", SOURCES[index]);
                eprintln!("世界统计，{message}");
                report.notes.push(message);
            }
        }
    }
    // 发布之前再次比较物理身份，防止扫描期间同名目录被其他进程替换。
    job.check()?;
    ensure!(
        identify_directory(&saves)?.1 == parent_id && identify_directory(dir)?.1 == identity,
        "读取期间世界目录已变化，请重新打开。"
    );
    Ok(Snapshot {
        catalog,
        selected,
        report,
    })
}
