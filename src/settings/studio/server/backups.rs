//! 每个登记标识独立保存策略和回执。手动 ZIP 仍写入用户选择的位置；自动 ZIP 与回执同盘发布。
mod restore;
mod view;
use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Seek, SeekFrom};
use uuid::Uuid;
pub(super) use view::View;

const MAX_RECORDS: usize = 8192;
const MAX_RECEIPT: u64 = 32 << 10;
const MAX_ZIP: u64 = tree::MAX_BYTES + (1 << 30);

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
enum Schedule {
    #[default]
    Off,
    Each,
    Daily,
}

/// 保存策略时还要比较原始字节，区分“从未设置”和用户在其他窗口显式关闭。
struct Policy {
    mode: Schedule,
    original: Option<Vec<u8>>,
}

/// 不在回执里记录玩家、配置正文、Java 参数或日志。外部 ZIP 只记录本机选定的父目录。
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    server: String,
    binding: String,
    token: String,
    created: i64,
    day: String,
    entry: String,
    external: Option<PathBuf>,
    files: usize,
    unpacked: u64,
    bytes: u64,
    sha256: String,
}

impl Record {
    fn name(&self) -> String {
        format!("server-{}-{}.zip", self.day, self.token)
    }

    fn path(&self, home: &Path) -> PathBuf {
        self.external
            .clone()
            .unwrap_or_else(|| home.join(&self.token))
            .join(self.name())
    }
}

struct History {
    policy: Result<Policy, String>,
    records: Vec<Record>,
    invalid: usize,
}

/// 路径只在构造时取一次；队列等待、列表切换、改名均不能改变本次任务对应的目录。
#[derive(Clone)]
pub(super) struct Store {
    data: PathBuf,
    server: Server,
    binding: String,
    // 只按当前登记快照排除仍在使用的编号。找回旧记录不能借用另一个在册服务端的权限。
    registered: std::collections::HashSet<String>,
    protected: Vec<PathBuf>,
}

fn valid_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn key(path: &Path) -> PathBuf {
    PathBuf::from(crate::java::path_key(path))
}

/// 备份和回档都按服务端实际读取的 Java 属性值检查世界边界，不在原始文本中查找路径片段。
fn checked_world(root: &Path) -> Result<Option<String>> {
    // 新服可能还未生成配置或世界；只允许确实缺失，不能把坏配置、目录联接或读取失败当作未设置。
    game::checked_path(root, "server.properties", false)?;
    let Some(name) = editor::world_name(root).map_err(|_| {
        anyhow::anyhow!(
            "{}",
            t(
                "无法安全解析 server.properties，请检查文件和重复的属性。",
                "Cannot safely read server.properties. Check the file and duplicate properties.",
            )
        )
    })?
    else {
        return Ok(None);
    };
    // 与配置页保持一致：只允许一个目录分量。先检查解码后的完整名称，再接到受保护的服务端根下。
    ensure!(
        tree::entries_safe(&name) && !name.contains(['/', '\\']) && name.trim() == name,
        "{}",
        t(
            "level-name 必须是服务端内的单个安全目录名。",
            "level-name must be one safe folder name inside the server."
        )
    );
    // 已存在的世界必须是真实目录；拒绝文件、符号链接、失效链接和 Windows 重解析点。
    game::checked_path(root, &name, true).map_err(|_| {
        anyhow::anyhow!(
            "{}",
            t(
                "level-name 指向的世界目录无效或包含链接。",
                "The level-name folder is invalid or points to a link.",
            )
        )
    })?;
    Ok(Some(name))
}

fn read_small(path: &Path, limit: u64) -> Result<Vec<u8>> {
    // 配置和回执也可能在启动器外被更换，硬链接、占位文件和超长输入均不读取。
    let input = packs::open_local(path)?;
    ensure!(input.metadata()?.len() <= limit, "备份记录过大。");
    let mut bytes = Vec::new();
    input.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "备份记录超出限制。");
    Ok(bytes)
}

impl Store {
    pub(super) fn new(lib: &Library, server: &Server) -> Self {
        // 不访问未选中服务器的磁盘。路径比较兼顾 Windows 的大小写和分隔符。
        let protected = lib
            .servers()
            .iter()
            .filter_map(|entry| server_root(&entry.entry).ok())
            .map(key)
            .chain(
                library::folders::roots(&lib.root)
                    .iter()
                    .map(|folder| key(folder)),
            )
            .collect();
        Self {
            data: lib.root.clone(),
            server: server.clone(),
            binding: hex::encode(Sha256::digest(
                crate::java::path_key(&server.entry).as_bytes(),
            )),
            registered: lib.servers().iter().map(|entry| entry.id.clone()).collect(),
            protected,
        }
    }

    fn home(&self) -> Result<PathBuf> {
        // 策略、每日额度和所有新写入始终使用当前登记，只有只读回执查询能指定原编号。
        self.record_home(&self.server.id)
    }

    fn record_home(&self, registration: &str) -> Result<PathBuf> {
        ensure!(
            valid_id(registration)
                && (registration == self.server.id || !self.registered.contains(registration)),
            "{}",
            t(
                "备份不属于当前服务端或已移除的登记。",
                "Backup belongs to a different registered server."
            )
        );
        game::checked_path(&self.data, &format!("server-backups/{registration}"), true)
    }

    fn policy_path(&self) -> Result<PathBuf> {
        // 重定位入口后必须重新授权，不能让另一个目录自动沿用旧服的备份策略。
        Ok(self.home()?.join(format!("policy-{}.json", self.binding)))
    }

    fn policy(&self) -> Result<Policy> {
        let path = self.policy_path()?;
        if !saves::exists(&path, false)? {
            return Ok(Policy {
                mode: Schedule::Off,
                original: None,
            });
        }
        let bytes = read_small(&path, 1024)?;
        let mode = serde_json::from_slice(&bytes).context("服务端备份策略已损坏。")?;
        Ok(Policy {
            mode,
            original: Some(bytes),
        })
    }

    fn outside_sources(&self, path: &Path) -> Result<()> {
        let path = key(path);
        ensure!(
            !self.protected.iter().any(|root| path.starts_with(root)),
            "请选择服务端目录和实例库之外的位置。"
        );
        Ok(())
    }

    /// 存储区只在主动启用或真正备份时创建；历史查询和普通启动均不新建目录。
    fn prepare(&self) -> Result<(PathBuf, Vec<(File, library::DirectoryId)>)> {
        let home = self.home()?;
        self.outside_sources(&home)?;
        packs::check_local(&self.data)?;
        let _data = identify_directory(&self.data)?;
        for folder in [self.data.join("server-backups"), home.clone()] {
            if !saves::exists(&folder, true)? {
                fs::create_dir(&folder)?;
            }
            let _folder = identify_directory(&folder)?;
            library::folders::check_store(&folder)?;
        }
        let guards = library::history::guard_backup_destination(&home)?;
        Ok((home, guards))
    }

    fn set_policy(&self, previous: &Policy, mode: Schedule) -> Result<Policy> {
        let (home, _guards) = self.prepare()?;
        let path = self.policy_path()?;
        let bytes = serde_json::to_vec(&mode)?;
        let mut temporary = tempfile::NamedTempFile::new_in(&home)?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        // 落盘成功之后才改变界面选择。原件已变、只读或首次创建被抢占时保留磁盘版本。
        ensure!(
            self.policy()?.original == previous.original,
            "{}",
            t(
                "备份策略已被修改，请刷新后重试。",
                "Backup policy changed. Refresh and try again."
            )
        );
        if previous.original.is_some() {
            ensure!(
                !fs::symlink_metadata(&path)?.permissions().readonly(),
                "备份策略文件为只读。"
            );
            temporary.persist(path).context("无法保存备份策略。")?;
        } else {
            temporary
                .persist_noclobber(path)
                .context("无法新建备份策略。")?;
        }
        Ok(Policy {
            mode,
            original: Some(bytes),
        })
    }

    /// 外部备份和回档的父目录必须已经存在。禁止把结果放回某个服、实例或启动器备份库内部。
    fn destination(&self, path: &Path) -> Result<Vec<(File, library::DirectoryId)>> {
        packs::check_local(path)?;
        self.outside_sources(path)?;
        ensure!(
            !key(path).starts_with(key(&self.data.join("server-backups"))),
            "不能写入备份管理目录。"
        );
        library::folders::check_layout(path)?;
        let guards = library::history::guard_backup_destination(path)?;
        // 盘符别名或大小写差异不能绕过原服目录保护；原目录已经丢失仍允许独立回档。
        if let Ok(folder) = server_root(&self.server.entry)
            && let Ok((_, source)) = identify_directory(folder)
        {
            ensure!(
                !guards.iter().any(|(_, identity)| *identity == source),
                "目标不能位于原服务端目录内。"
            );
        }
        Ok(guards)
    }

    fn read_record(&self, registration: &str, token: &str) -> Result<Record> {
        ensure!(valid_id(token), "备份编号无效。");
        let home = self.record_home(registration)?;
        let folder = game::checked_path(&home, token, true)?;
        let _guard = identify_directory(&folder)?;
        let receipt = read_small(&folder.join("record.json"), MAX_RECEIPT)?;
        let record: Record = serde_json::from_slice(&receipt)?;
        // 文件名由受限日期和随机编号重建。清单不能指定 ZIP 文件名、脚本或任意绝对入口。
        ensure!(
            record.server == registration
                && record.token == token
                && record.binding.len() == 64
                && record.binding.bytes().all(|byte| byte.is_ascii_hexdigit())
                && record.day.parse::<jiff::civil::Date>()?.to_string() == record.day
                && jiff::Timestamp::from_millisecond(record.created).is_ok()
                && tree::entries_safe(&record.entry)
                && server_root(&folder.join(&record.entry))? == folder
                && record
                    .external
                    .as_ref()
                    .is_none_or(|path| path.is_absolute())
                && (1..=tree::MAX_ENTRIES).contains(&record.files)
                && record.unpacked <= tree::MAX_BYTES
                && (22..=MAX_ZIP).contains(&record.bytes)
                && record.sha256.len() == 64
                && record.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "无效的服务端备份回执。"
        );
        Ok(record)
    }

    /// 同名服务器、同目录下不同核心都不可互换。路径摘要和回执内的相对入口必须同时匹配。
    fn matches_entry(&self, record: &Record) -> Result<bool> {
        let root = server_root(&self.server.entry)?;
        Ok(record.binding == self.binding
            && key(&root.join(&record.entry)) == key(&self.server.entry))
    }

    /// 只在用户切换到旧登记时浅枚举本机回执库。普通开服、停服和当前历史都不扫描旧目录。
    fn removed_registrations(&self, job: &Job) -> Result<Vec<String>> {
        let base = game::checked_path(&self.data, "server-backups", true)?;
        if !saves::exists(&base, true)? {
            return Ok(Vec::new());
        }
        let _base = identify_directory(&base)?;
        let mut registrations = Vec::new();
        for (index, entry) in fs::read_dir(&base)?.enumerate() {
            job.check()?;
            ensure!(
                index < MAX_RECORDS,
                "{}",
                t(
                    "备份登记目录过多，请先整理。",
                    "Too many backup registrations to search."
                )
            );
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name.to_str().filter(|id| valid_id(id)) else {
                continue;
            };
            // 此处只取编号，不跟随目录项；下一步会逐层核验目录，单个坏链接不能阻断其他旧登记。
            if id != self.server.id && !self.registered.contains(id) {
                registrations.push(id.to_owned());
            }
        }
        Ok(registrations)
    }

    fn history(&self, job: &Job) -> Result<History> {
        self.list(false, job)
    }

    /// 只在核验根、登记目录以及真实目录句柄后枚举回执，枚举结束前保持该句柄有效。
    fn receipts(&self, registration: &str) -> Result<Option<(File, fs::ReadDir)>> {
        let home = self.record_home(registration)?;
        if !saves::exists(&home, true)? {
            return Ok(None);
        }
        let (guard, _) = identify_directory(&home)?;
        Ok(Some((guard, fs::read_dir(home)?)))
    }

    fn list(&self, removed: bool, job: &Job) -> Result<History> {
        job.check()?;
        // 只读取当前登记的策略，不读取旧策略文件。策略损坏也不阻止手动回档。
        let mut history = History {
            policy: self.policy().map_err(|error| format!("{error:#}")),
            records: Vec::new(),
            invalid: 0,
        };
        let registrations = if removed {
            self.removed_registrations(job)?
        } else {
            vec![self.server.id.clone()]
        };
        // 查找旧登记时所有目录共用同一份条目与内存预算，不因增加目录数量放大上限。
        let mut remaining = MAX_RECORDS;
        let mut budget = 32usize << 20;
        let count = registrations.len();
        for (index, registration) in registrations.iter().enumerate() {
            job.check()?;
            if removed {
                job.progress(
                    t("查找同一入口的旧备份", "Finding backups for this entry"),
                    index,
                    count,
                );
            }
            // 旧登记可能来自其他服，个别目录失效时仅提示有跳过项。当前登记的错误仍直接上报。
            let (_guard, receipts) = match self.receipts(registration) {
                Ok(Some(opened)) => opened,
                Ok(None) => continue,
                Err(_) if removed => {
                    history.invalid += 1;
                    continue;
                }
                Err(error) => return Err(error),
            };
            // 只枚举小回执。用户点选单份回档之前，不打开外部 ZIP，也不探测离线磁盘。
            for entry in receipts {
                job.check()?;
                remaining = remaining.checked_sub(1).context(t(
                    "备份记录过多，请先整理备份目录。",
                    "Too many backup records. Organize the backup folder first.",
                ))?;
                let name = match entry {
                    Ok(entry) => entry.file_name(),
                    Err(_) if removed => {
                        history.invalid += 1;
                        continue;
                    }
                    Err(error) => return Err(error.into()),
                };
                let Some(token) = name.to_str().filter(|name| valid_id(name)) else {
                    continue;
                };
                match self.read_record(registration, token) {
                    Ok(record) => {
                        if !self.matches_entry(&record)? {
                            continue;
                        }
                        budget = budget
                            .checked_sub(serde_json::to_vec(&record)?.len())
                            .context("备份记录索引过大。")?;
                        history.records.push(record);
                    }
                    Err(_) => {
                        // 损坏的旧回执未必属于当前入口，不向界面或日志回显路径和未验证的原文。
                        history.invalid += 1;
                        if history.invalid == 1 {
                            eprintln!("已跳过无效的服务端备份回执。");
                        }
                    }
                }
            }
        }
        history
            .records
            .sort_by_key(|record| std::cmp::Reverse(record.created));
        Ok(history)
    }

    fn due(&self, mode: Schedule, day: &str, job: &Job) -> Result<bool> {
        match mode {
            Schedule::Off => Ok(false),
            Schedule::Each => Ok(true),
            Schedule::Daily => {
                // 当天第一次成功的自动归档才占用额度，手动导出、失败和已经移走的 ZIP 不计。
                let home = self.home()?;
                for record in self.history(job)?.records {
                    job.check()?;
                    if record.external.is_none()
                        && record.binding == self.binding
                        && record.day == day
                        && fs::symlink_metadata(record.path(&home)).is_ok_and(|meta| {
                            io::regular(&meta) && meta.is_file() && meta.len() == record.bytes
                        })
                    {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
        }
    }
}

/// 队列持有启动时的真实目录句柄；后台再次核验后才能写 ZIP。停止时不在主线程扫描世界。
pub(super) struct Pending {
    pub(super) job: Job,
    store: Store,
    guard: (File, library::DirectoryId),
    mode: Schedule,
    day: String,
}

impl Pending {
    pub(super) fn on_stop(
        ctx: &Context,
        store: Store,
        guard: (File, library::DirectoryId),
    ) -> Result<Option<Self>> {
        let mode = store.policy()?.mode;
        if mode == Schedule::Off {
            return Ok(None);
        }
        Ok(Some(Self {
            job: Job::new(ctx, t("等待停服备份", "Waiting to back up")),
            store,
            guard,
            mode,
            day: library::activity::today()?.to_string(),
        }))
    }

    pub(super) fn start(self) -> Task<Option<PathBuf>> {
        Task::spawn(self.job, move |job| {
            job.check()?;
            if !self.store.due(self.mode, &self.day, job)? {
                return Ok(None);
            }
            let _guard = self.guard.0;
            self.store
                .backup(self.guard.1, None, self.day, Some(self.mode), job)
                .map(Some)
        })
    }
}

/// 计算整个成品的摘要，而非只核对 ZIP 中未受保护的 CRC。校验、压缩和解压均可分块取消。
fn digest(file: &mut File, expected: u64, job: &Job) -> Result<String> {
    ensure!(
        expected <= MAX_ZIP && file.metadata()?.len() == expected,
        "备份文件长度异常。"
    );
    file.seek(SeekFrom::Start(0))?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    let mut done = 0u64;
    loop {
        job.check()?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        done += count as u64;
        ensure!(done <= expected, "备份文件已变化。");
        hash.update(&buffer[..count]);
        job.download_progress(t("校验服务端备份", "Verifying backup"), done, expected);
    }
    ensure!(done == expected, "服务端备份不完整。");
    Ok(hex::encode(hash.finalize()))
}

impl Store {
    pub(super) fn manual(
        &self,
        identity: library::DirectoryId,
        target: PathBuf,
        job: &Job,
    ) -> Result<PathBuf> {
        self.backup(
            identity,
            Some(target),
            library::activity::today()?.to_string(),
            None,
            job,
        )
    }

    fn backup(
        &self,
        identity: library::DirectoryId,
        external: Option<PathBuf>,
        day: String,
        mode: Option<Schedule>,
        job: &Job,
    ) -> Result<PathBuf> {
        job.check()?;
        let root = validate(&self.server.entry)?;
        ensure!(
            identify_directory(root)?.1 == identity,
            "服务端目录已变化。"
        );
        // 手动导入的 JAR 也可能落在玩家的客户端目录；不能把整个游戏或实例库作为服务端打包。
        let source = key(root);
        ensure!(
            !key(&self.data).starts_with(&source)
                && library::folders::roots(&self.data).iter().all(|folder| {
                    let folder = key(folder);
                    !source.starts_with(&folder) && !folder.starts_with(&source)
                }),
            "请选择独立于启动器和实例库的服务端目录。"
        );
        let entry = self
            .server
            .entry
            .strip_prefix(root)?
            .to_str()
            .context("入口路径无法编码。")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        // 在创建备份目录之前拒绝指向服外的世界，避免生成看似完整却没有实际存档的 ZIP。
        let world = checked_world(root)?;
        let destination = external
            .as_deref()
            .map(|path| self.destination(path))
            .transpose()?;
        let (home, directories) = self.prepare()?;
        ensure!(
            !directories
                .iter()
                .chain(destination.iter().flatten())
                .any(|(_, found)| *found == identity),
            "备份位置不能位于服务端目录内。"
        );
        job.progress(t("核对服务端目录", "Checking server files"), 0, 0);
        let include = |name: &str, directory: bool| -> Result<bool> {
            // 配置明确指定的 cache、logs 等即使尚未生成 level.dat，也要完整保留。
            if directory && !name.contains('/') {
                return Ok(!skip_cache(&root.join(name), world.as_deref())?);
            }
            Ok(true)
        };
        let tree = tree::Tree::open(root, &include, job)?;
        // 首次读取与清单建立之间配置可能变动，立即复核，不能拿旧筛选规则压缩新配置。
        ensure!(
            checked_world(root)? == world,
            "{}",
            t("世界目录配置已变化。", "World folder settings changed.")
        );
        // 两类备份共享无覆盖写入。自动模式下回执和 ZIP 都在同一个临时目录，一次改名发布。
        let stage = tree::stage(&home, ".pending-")?;
        let stage_id = identify_directory(stage.path())?.1;
        let target = external.as_deref().unwrap_or(stage.path());
        io::space::require(target, tree.bytes)?;
        let mut temporary = tempfile::NamedTempFile::new_in(target)?;
        let mut writer = ZipWriter::new(temporary.as_file_mut());
        let mut found = false;
        tree.visit(
            t("备份服务端", "Backing up server"),
            job,
            |name, input, bytes| {
                found |= key(Path::new(name)) == key(Path::new(&entry));
                writer.start_file(
                    name,
                    SimpleFileOptions::default().large_file(bytes >= u32::MAX as u64),
                )?;
                tree::copy(input, &mut writer, bytes, job)
            },
        )?;
        ensure!(found, "备份中缺少登记的服务端入口。");
        writer.finish()?.sync_all()?;
        let bytes = temporary.as_file().metadata()?.len();
        let sha256 = digest(temporary.as_file_mut(), bytes, job)?;
        let record = Record {
            server: self.server.id.clone(),
            binding: self.binding.clone(),
            token: Uuid::new_v4().simple().to_string(),
            created: jiff::Timestamp::now().as_millisecond(),
            day,
            entry,
            external: external.clone(),
            files: tree.files,
            unpacked: tree.bytes,
            bytes,
            sha256,
        };
        let raw = serde_json::to_vec(&record)?;
        ensure!(raw.len() as u64 <= MAX_RECEIPT, "备份回执路径过长。");
        let mut receipt = tree::new_file(stage.path(), "record.json")?;
        receipt.write_all(&raw)?;
        receipt.sync_all()?;
        drop(receipt);
        // 复制完成后再次核对原树、终点和本次自动授权；整个期间持有世界会话锁。
        tree.verify(&include, job)?;
        ensure!(
            identify_directory(root)?.1 == identity
                && checked_world(root)? == world
                && identify_directory(&home)?.1 == directories.last().context("缺少备份目录。")?.1
                && identify_directory(stage.path())?.1 == stage_id,
            "备份目录已变化。"
        );
        if let Some(guards) = &destination {
            ensure!(
                identify_directory(target)?.1 == guards.last().context("备份目标无效。")?.1,
                "备份目标已变化。"
            );
        }
        if let Some(mode) = mode {
            ensure!(
                self.policy()?.mode == mode,
                "停服备份策略已变化，请重新备份。"
            );
        }
        let output = record.path(&home);
        job.commit()?;
        drop(
            temporary
                .persist_noclobber(target.join(record.name()))
                .context("无法保存服务端备份。")?,
        );
        io::move_directory(stage.path(), &home.join(&record.token)).with_context(|| {
            if external.is_some() {
                format!("ZIP 已导出到 {}，但未能登记到历史。", output.display())
            } else {
                "无法发布服务端备份。".to_owned()
            }
        })?;
        let _ = stage.keep();
        Ok(output)
    }
}

#[cfg(test)]
#[test]
fn server_backup_checks_decoded_world_on_backup_and_restore() -> Result<()> {
    // 仅在临时库里构造路径；没有配置的新服仍可备份，不能把解码后的危险名称当成普通目录。
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("server");
    fs::create_dir(&root)?;
    fs::write(root.join("server.jar"), b"core")?;
    let properties = root.join("server.properties");
    assert!(checked_world(&root)?.is_none());
    for invalid in [
        r"/outside",
        r"C\u003a\\outside",
        r"..\u002foutside",
        r"..\\outside",
        "NUL",
        "",
        "world.",
    ] {
        fs::write(&properties, format!("level-name={invalid}"))?;
        assert!(checked_world(&root).is_err());
    }
    // 同名普通文件以及指向服外的目录链接都不能通过；不要求 Windows 测试环境开启开发者权限。
    fs::write(&properties, "level-name=server.jar")?;
    assert!(checked_world(&root).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(temp.path(), root.join("linked"))?;
        fs::write(&properties, "level-name=linked")?;
        assert!(checked_world(&root).is_err());
    }
    let unsafe_config = b"level-name=..\\u002foutside\n";
    fs::write(&properties, unsafe_config)?;
    let mut lib = Library::open_portable(temp.path())?;
    lib.add_server(root.join("server.jar"), None, "demo", true)?;
    let store = Store::new(&lib, lib.selected_server().unwrap());
    let output = tempfile::tempdir()?;
    let job = || Job::new(&Context::default(), "检查世界边界");
    let error = store
        .manual(
            identify_directory(&root)?.1,
            output.path().to_owned(),
            &job(),
        )
        .unwrap_err();
    assert!(error.to_string().contains("level-name"));
    assert!(!store.home()?.exists());

    // 模拟旧版留下的一份摘要、长度和入口均正确的 ZIP，确认回档独立拒绝越界配置。
    let mut writer = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer.start_file("server.jar", SimpleFileOptions::default())?;
    writer.write_all(b"core")?;
    writer.start_file("server.properties", SimpleFileOptions::default())?;
    writer.write_all(unsafe_config)?;
    let bytes = writer.finish()?.into_inner();
    let record = Record {
        server: store.server.id.clone(),
        binding: store.binding.clone(),
        token: Uuid::new_v4().simple().to_string(),
        created: jiff::Timestamp::now().as_millisecond(),
        day: library::activity::today()?.to_string(),
        entry: "server.jar".into(),
        external: None,
        files: 2,
        unpacked: 4 + unsafe_config.len() as u64,
        bytes: bytes.len() as u64,
        sha256: hex::encode(Sha256::digest(&bytes)),
    };
    let (home, _guards) = store.prepare()?;
    let folder = home.join(&record.token);
    fs::create_dir(&folder)?;
    fs::write(folder.join("record.json"), serde_json::to_vec(&record)?)?;
    fs::write(record.path(&home), bytes)?;
    let target = create::destination(&lib, output.path().to_owned());
    let error = store.restore(&record, &target, &job()).unwrap_err();
    assert!(error.to_string().contains("level-name"));
    assert_eq!(fs::read_dir(output.path())?.count(), 0);
    Ok(())
}

#[cfg(test)]
#[test]
fn server_backup_recovers_removed_registration_without_policy() -> Result<()> {
    // 两个同名入口位于不同目录，不能按显示名或 JAR 文件名关联旧回执。
    let temp = tempfile::tempdir()?;
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    for root in [&first, &second] {
        fs::create_dir(root)?;
        fs::write(root.join("server.jar"), b"core")?;
    }
    let mut lib = Library::open_portable(temp.path())?;
    lib.add_server(first.join("server.jar"), None, "demo", true)?;
    let old = Store::new(&lib, lib.selected_server().unwrap());
    let day = library::activity::today()?.to_string();
    let job = || Job::new(&Context::default(), "找回旧登记");
    let identity = identify_directory(&first)?.1;
    old.set_policy(&old.policy()?, Schedule::Daily)?;
    old.backup(identity, None, day.clone(), Some(Schedule::Daily), &job())?;
    let external = tempfile::tempdir()?;
    old.manual(identity, external.path().to_owned(), &job())?;
    let record = old.history(&job())?.records.remove(0);
    lib.forget_server(&old.server.id)?;

    // 即使拿着其他服的完整合法回执，也既不能列出它，也不能通过直接传入回执绕过入口核验。
    lib.add_server(second.join("server.jar"), None, "demo", true)?;
    let other = Store::new(&lib, lib.selected_server().unwrap());
    let destination = create::destination(&lib, temp.path().to_owned());
    assert!(other.list(true, &job())?.records.is_empty());
    assert!(other.restore(&record, &destination, &job()).is_err());

    // 原入口重新登记产生全新编号。旧自动 ZIP 与手动 ZIP 都可按原位置单独回档，但不能抵扣今日额度。
    lib.add_server(first.join("server.jar"), None, "again", true)?;
    let current = Store::new(&lib, lib.selected_server().unwrap());
    assert_ne!(current.server.id, old.server.id);
    assert!(current.history(&job())?.records.is_empty());
    assert!(current.due(Schedule::Daily, &day, &job())?);
    // 同库中另一份不可用的旧登记不能挡住合法回执，也不能把它错误地当成当前服务端的记录。
    let broken = Uuid::new_v4().simple().to_string();
    fs::write(current.data.join("server-backups").join(broken), b"invalid")?;
    let recovered = current.list(true, &job())?;
    assert_eq!(recovered.records.len(), 2);
    assert_eq!(recovered.invalid, 1);
    let destination = create::destination(&lib, temp.path().to_owned());
    for selected in &recovered.records {
        assert_eq!(selected.server, old.server.id);
        let copy = current.restore(selected, &destination, &job())?;
        assert_eq!(fs::read(copy.join("server.jar"))?, b"core");
    }
    // 查找及回档均不能写入新登记、改变旧策略或重新分配旧编号。
    assert!(current.policy()?.mode == Schedule::Off && !current.home()?.exists());
    assert!(old.policy()?.mode == Schedule::Daily);
    assert_eq!(lib.selected_server().unwrap().id, current.server.id);
    Ok(())
}

#[cfg(test)]
#[test]
fn server_backup_policy_history_and_safe_restore() -> Result<()> {
    // 所有内容都在临时根内，入口仅作为归档文件，不执行 Java、联网或读取已有服务端。
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("original");
    fs::create_dir_all(root.join("world"))?;
    fs::write(root.join("server.jar"), b"local core")?;
    fs::write(root.join("world/level.dat"), b"before")?;
    let mut lib = Library::open_portable(temp.path())?;
    lib.add_server(root.join("server.jar"), None, "demo", true)?;
    let store = Store::new(&lib, lib.selected_server().unwrap());
    let context = Context::default();
    let job = || Job::new(&context, "备份与回档");
    let original = store.policy()?;
    assert!(original.mode == Schedule::Off && !store.home()?.exists());
    store.set_policy(&original, Schedule::Daily)?;
    assert!(store.set_policy(&original, Schedule::Each).is_err());
    let day = library::activity::today()?.to_string();
    assert!(store.due(Schedule::Daily, &day, &job())?);
    let archive = store.backup(
        identify_directory(&root)?.1,
        None,
        day.clone(),
        Some(Schedule::Daily),
        &job(),
    )?;
    assert!(!store.due(Schedule::Daily, &day, &job())?);
    // 改名后仍能按登记标识读取历史。源服又保存了一轮，恢复只能还原到新的独立目录。
    lib.rename_server(&store.server.id, "renamed")?;
    let store = Store::new(&lib, lib.selected_server().unwrap());
    let history = store.history(&job())?;
    assert!(
        history
            .policy
            .is_ok_and(|policy| policy.mode == Schedule::Daily)
            && history.records.len() == 1
    );
    let record = &history.records[0];
    fs::write(root.join("world/level.dat"), b"after")?;
    assert!(
        store
            .restore(record, &create::destination(&lib, root.clone()), &job())
            .is_err()
    );
    let target = create::destination(&lib, temp.path().to_owned());
    let restored = store.restore(record, &target, &job())?;
    assert_ne!(restored, root);
    assert_eq!(fs::read(restored.join("world/level.dat"))?, b"before");
    assert_eq!(fs::read(root.join("world/level.dat"))?, b"after");
    assert!(!restored.join("eula.txt").exists());
    // 同长篡改不能只靠记录中的大小通过，失败不得发布第二个半成品目录。
    let mut corrupt = fs::read(&archive)?;
    corrupt[0] ^= 1;
    fs::write(archive, corrupt)?;
    let count = fs::read_dir(temp.path())?.count();
    assert!(store.restore(record, &target, &job()).is_err());
    assert_eq!(fs::read_dir(temp.path())?.count(), count);
    Ok(())
}
