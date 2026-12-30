//! 只枚举四个游戏目录。预览保留文件摘要和目录身份，不保留打开的文件或配置内容。
use super::*;

fn changed() -> &'static str {
    t(
        "实例文件或目录已变化，请重新对比。",
        "Instance files or folders changed. Compare again.",
    )
}

pub(super) fn guard(root: &Path, item: &Instance) -> Result<((File, File), File, DirectoryId)> {
    // 拒绝网络共享、父目录联接和同名替换，MMC 组件与挂载库也须与选择时一致。
    packs::check_local(&item.path)?;
    let instance = item.cover_guard()?;
    ensure!(
        !item.sleeping() && item.read_target(root)? == *item,
        "{}",
        changed()
    );
    let (game, identity) = identify_directory(&item.game_dir())?;
    Ok((instance, game, identity))
}

pub(super) fn stream(
    path: &Path,
    expected: Stamp,
    mut output: impl Write,
    job: &Job,
) -> Result<[u8; 32]> {
    let mut input = packs::open_local(path)?;
    ensure!(
        Stamp::read(&input)? == expected && expected.bytes <= MAX_FILE,
        "{}",
        changed()
    );
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; expected.bytes.clamp(1, 128 * 1024) as usize];
    let mut done = 0u64;
    // 同一已核实句柄负责哈希和复制。持续增长的文件不能把本轮读取拖成无上限。
    loop {
        job.check()?;
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        done += count as u64;
        ensure!(done <= expected.bytes, "{}", changed());
        hash.update(&buffer[..count]);
        output.write_all(&buffer[..count])?;
    }
    ensure!(
        done == expected.bytes
            && Stamp::read(&input)? == expected
            && Stamp::read(&packs::open_local(path)?)? == expected,
        "{}",
        changed()
    );
    Ok(hash.finalize().into())
}

#[derive(Default)]
struct Budget {
    entries: usize,
    bytes: u64,
    mods: usize,
}

impl Budget {
    fn visit(&mut self, job: &Job) -> Result<()> {
        job.check()?;
        self.entries += 1;
        ensure!(
            self.entries <= 50_000,
            "{}",
            t("目录条目超过 50,000。", "Over 50,000 directory entries.")
        );
        Ok(())
    }

    fn file(&mut self, path: &Path) -> Result<Stamp> {
        let stamp = Stamp::read(&packs::open_local(path)?)?;
        ensure!(
            stamp.bytes <= MAX_FILE && self.bytes <= MAX_BYTES - stamp.bytes,
            "{}",
            t(
                "单文件不得超过 2 GiB，单端总量不得超过 24 GiB。",
                "Limit: 2 GiB per file and 24 GiB per instance."
            )
        );
        self.bytes += stamp.bytes;
        Ok(stamp)
    }
}

#[derive(Default)]
struct Listing {
    names: BTreeMap<String, String>,
    directories: BTreeMap<String, DirectoryId>,
    files: Vec<(Kind, String, Option<Stamp>)>,
    omitted: usize,
    budget: Budget,
}

impl Listing {
    fn remember(&mut self, relative: &str) -> Result<()> {
        // 包括没有进入候选列表的名字。大小写折叠后有两个占位者，不能任选其一作为目标。
        ensure!(
            packs::safe_relative(relative)
                && !relative.contains(';')
                && self
                    .names
                    .insert(packs::local_file_key(relative), relative.to_owned())
                    .is_none(),
            "{}",
            t(
                "存在不安全或大小写冲突的文件名。",
                "Unsafe or ambiguous file names."
            )
        );
        Ok(())
    }

    fn read(game: &Path, job: &Job) -> Result<Self> {
        let mut listing = Self::default();
        // 根目录仅核对四个目录的真实拼写，避免在区分大小写的系统创建第二个 Mods。
        for entry in fs::read_dir(game)? {
            listing.budget.visit(job)?;
            let name = entry?.file_name();
            let Some(name) = name.to_str() else { continue };
            let key = packs::local_file_key(name);
            if Kind::ALL.iter().any(|kind| kind.folder() == key) {
                listing.remember(name)?;
                ensure!(
                    key == name,
                    "{}",
                    t(
                        "游戏目录名称大小写不明确。",
                        "Ambiguous game folder casing."
                    )
                );
            }
        }
        for kind in Kind::ALL {
            let folder = kind.folder();
            if listing.names.contains_key(folder) {
                listing.visit(game, kind, folder, job)?;
            }
        }
        listing.files.sort_by(|left, right| left.1.cmp(&right.1));
        Ok(listing)
    }

    fn visit(&mut self, game: &Path, kind: Kind, folder: &str, job: &Job) -> Result<()> {
        let dir = game::checked_path(game, folder, true)?;
        let (_handle, identity) = identify_directory(&dir)?;
        self.directories.insert(folder.to_owned(), identity);
        for entry in fs::read_dir(dir)? {
            self.budget.visit(job)?;
            let entry = entry?;
            let name = entry.file_name().into_string().map_err(|_| {
                anyhow::anyhow!("{}", t("存在无法核对的文件名。", "Unreadable file name."))
            })?;
            let relative = format!("{folder}/{name}");
            self.remember(&relative)?;
            let meta = fs::symlink_metadata(entry.path())?;
            ensure!(
                io::regular(&meta) && (meta.is_dir() || meta.is_file()),
                "{}",
                t(
                    "对比目录中存在链接或特殊文件。",
                    "Link or special file in comparison folders."
                )
            );
            // 模组只认顶层 JAR；配置可嵌套；目录包作为一个整体计算摘要，不把内部文件列成选择项。
            let candidate = match kind {
                Kind::Mod => {
                    if managed::jar_name(&name).is_none() {
                        continue;
                    }
                    ensure!(
                        meta.is_file() && self.budget.mods < 2048,
                        "{}",
                        t(
                            "模组不是普通文件或超过 2048 个。",
                            "Invalid mod file or over 2,048 mods."
                        )
                    );
                    self.budget.mods += 1;
                    true
                }
                Kind::Config => {
                    if meta.is_dir() {
                        if !name.starts_with('.') {
                            ensure!(
                                relative.matches('/').count() < 16,
                                "{}",
                                t("配置目录嵌套过深。", "Config folder nesting limit reached.")
                            );
                            self.visit(game, kind, &relative, job)?;
                        }
                        continue;
                    }
                    meta.len() <= MAX_CONFIG && policy::config_name(&relative)
                }
                Kind::Resource | Kind::Shader => {
                    !name.starts_with('.')
                        && (meta.is_dir() || name.to_ascii_lowercase().ends_with(".zip"))
                }
            };
            if !candidate {
                self.omitted += usize::from(kind == Kind::Config);
                continue;
            }
            ensure!(
                self.files.len() < MAX_ROWS,
                "{}",
                t("可比较条目过多。", "Too many entries to compare.")
            );
            let stamp = if meta.is_dir() {
                None
            } else {
                Some(self.budget.file(&entry.path())?)
            };
            self.files.push((kind, relative, stamp));
        }
        Ok(())
    }
}

// 目录包按成员的相对名称、类型及内容确定摘要；目录枚举顺序和复制时的时间戳不影响结果。
fn folder_hash(base: &Path, budget: &mut Budget, job: &Job) -> Result<(u64, [u8; 32])> {
    let before = budget.bytes;
    let _base = identify_directory(base)?;
    let mut members = BTreeMap::new();
    let mut pending = vec![String::new()];
    while let Some(parent) = pending.pop() {
        job.check()?;
        let dir = if parent.is_empty() {
            base.to_owned()
        } else {
            game::checked_path(base, &parent, true)?
        };
        let _dir = identify_directory(&dir)?;
        for entry in fs::read_dir(&dir)? {
            budget.visit(job)?;
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("{}", changed()))?;
            let relative = if parent.is_empty() {
                name
            } else {
                format!("{parent}/{name}")
            };
            ensure!(
                packs::safe_relative(&relative) && relative.matches('/').count() < 32,
                "{}",
                changed()
            );
            let meta = fs::symlink_metadata(entry.path())?;
            ensure!(
                io::regular(&meta) && (meta.is_file() || meta.is_dir()),
                "{}",
                changed()
            );
            let digest = if meta.is_file() {
                let stamp = budget.file(&entry.path())?;
                Some(stream(&entry.path(), stamp, std::io::sink(), job)?)
            } else {
                pending.push(relative.clone());
                None
            };
            ensure!(members.insert(relative, digest).is_none(), "{}", changed());
        }
    }
    let mut hash = Sha256::new();
    for (name, digest) in members {
        job.check()?;
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update([u8::from(digest.is_some())]);
        if let Some(digest) = digest {
            hash.update(digest);
        }
    }
    Ok((budget.bytes - before, hash.finalize().into()))
}

fn media_valid(path: &Path, kind: Kind) -> Result<bool> {
    // 先借用本地 JAR 校验器限制 ZIP64 尾部、中央目录和记录数量，再查看包的固定特征。
    // 不解压任何路径，不读取图片、说明或着色器正文。
    let file = packs::open_local(path)?;
    packs::LocalJar::checked(path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    if kind == Kind::Shader {
        return Ok(archive
            .file_names()
            .any(|name| name.starts_with("shaders/") && !name.ends_with('/')));
    }
    let metadata = archive.by_name("pack.mcmeta")?;
    if !metadata.is_file()
        || metadata.is_symlink()
        || metadata.encrypted()
        || metadata.size() > 512 * 1024
        || metadata.compressed_size() > MAX_CONFIG
    {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    metadata.take(512 * 1024 + 1).read_to_end(&mut bytes)?;
    Ok(bytes.len() <= 512 * 1024
        && serde_json::from_slice::<serde_json::Value>(&bytes)?["pack"].is_object())
}

pub(super) fn inspect(root: &Path, item: Instance, job: &Job) -> Result<Side> {
    job.check()?;
    let (_instance, _game, game_id) = guard(root, &item)?;
    let game = item.game_dir();
    let mut listing = Listing::read(&game, job)?;
    let policy = policy::Policy::read(&item)?;
    // 复用现有加载器清单、Forge 占位版本和来源校验；不启动联网检查或完整依赖冲突分析。
    let mut mods = BTreeMap::new();
    if listing.budget.mods > 0 {
        for entry in managed::rescan(root, &item.target(), &[], false, job)? {
            mods.insert(entry.file, (entry.name, entry.version));
        }
    }
    let total = listing.files.len();
    let mut entries = Vec::with_capacity(total);
    for (position, (kind, relative, stamp)) in listing.files.into_iter().enumerate() {
        job.check()?;
        job.progress(
            t("核对实例内容", "Comparing instance files"),
            position,
            total,
        );
        let path = game::checked_path(&game, &relative, stamp.is_none())?;
        let name = relative.split_once('/').context("缺少内容目录。")?.1;
        let mut title = name.to_owned();
        let mut version = String::new();
        let mut ids = Vec::new();
        let mut locked = false;
        let mut active = policy.active(kind, name);
        let mut valid = true;
        let (bytes, digest) = if let Some(stamp) = stamp {
            let mut config = Vec::new();
            let digest = if kind == Kind::Config {
                // 只在当前迭代中持有小型配置的原始字节。私有或语法未知的文件不展示任何值或摘要。
                ensure!(stamp.bytes <= MAX_CONFIG, "{}", changed());
                let digest = stream(&path, stamp, &mut config, job)?;
                if !policy::config_safe(&relative, &config) {
                    listing.omitted += 1;
                    continue;
                }
                digest
            } else {
                stream(&path, stamp, std::io::sink(), job)?
            };
            match kind {
                Kind::Mod => {
                    let (base, enabled) = managed::jar_name(name).context(changed())?;
                    active = enabled;
                    locked = policy
                        .locked
                        .contains(&packs::local_file_key(&format!("mods/{base}")));
                    (title, version) = mods.remove(name).context(changed())?;
                    ids = managed::mod_ids(&path, &item.loader);
                    ids.sort_unstable();
                    ids.dedup();
                    valid = !ids.is_empty() && ids.len() <= 128;
                }
                Kind::Config => {}
                Kind::Resource | Kind::Shader => valid = media_valid(&path, kind).unwrap_or(false),
            }
            ensure!(
                Stamp::read(&packs::open_local(&path)?)? == stamp,
                "{}",
                changed()
            );
            (stamp.bytes, digest)
        } else {
            folder_hash(&path, &mut listing.budget, job)?
        };
        entries.push(Entry {
            kind,
            path: relative,
            title,
            version,
            ids,
            bytes,
            digest,
            stamp,
            active,
            locked,
            valid,
        });
    }
    ensure!(
        mods.is_empty()
            && guard(root, &item)?.2 == game_id
            && policy::Policy::read(&item)? == policy,
        "{}",
        changed()
    );
    Ok(Side {
        item,
        game: game_id,
        entries,
        names: listing.names,
        directories: listing.directories,
        policy,
        omitted: listing.omitted,
    })
}

/// 提交前只复查四个目录的占位和模组声明；未选中的资源、配置、世界不重新计算内容摘要。
pub(super) fn recheck(root: &Path, side: &Side, check_mods: bool, job: &Job) -> Result<()> {
    job.check()?;
    ensure!(
        guard(root, &side.item)?.2 == side.game && policy::Policy::read(&side.item)? == side.policy,
        "{}",
        changed()
    );
    let game = side.item.game_dir();
    let listing = Listing::read(&game, job)?;
    ensure!(
        listing.names == side.names && listing.directories == side.directories,
        "{}",
        changed()
    );
    if check_mods {
        // 外部工具可能在原位置换入同 ID 的另一份 JAR。比较主声明而不是文件名中的版本号。
        for entry in side.entries.iter().filter(|entry| entry.kind == Kind::Mod) {
            job.check()?;
            let path = game::checked_path(&game, &entry.path, false)?;
            let mut ids = managed::mod_ids(&path, &side.item.loader);
            ids.sort_unstable();
            ids.dedup();
            ensure!(
                Some(Stamp::read(&packs::open_local(&path)?)?) == entry.stamp && ids == entry.ids,
                "{}",
                changed()
            );
        }
    }
    Ok(())
}
