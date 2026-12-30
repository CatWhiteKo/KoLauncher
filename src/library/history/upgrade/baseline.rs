//! 在线安装时只保留作者文件和配置键的摘要。分层是展示索引，任何替换仍以实际扫描和完整 SHA-256 为准。
use super::*;

// 限制可参与结构化合并的原配置总量。超过预算的文件仍保留原有的整文件更新能力。
const MAX_TEXT: usize = 8 * 1024 * 1024;
const MAX_KEYS: usize = 32_768;
const MAX_DETAILS: u64 = 16 * 1024 * 1024;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Details {
    // 双向绑定来源和原文件清单。不能从另一个项目、其他发行或后来补装的目录借用键基线。
    release: Option<String>,
    inventory: String,
    // 模组列表已计算 SHA-1；附加摘要只用于快速展示归属，不参与安装授权或覆盖决策。
    mods: BTreeMap<String, String>,
    // 新版恰好收录同名同内容的个人扩展时不抢占所有权；这里只存比较键，不作为读写路径。
    personal: BTreeSet<String>,
    pub(super) configs: BTreeMap<String, config::Baseline>,
}

pub(crate) fn record(stage: &Path, job: &Job) -> Result<()> {
    job.progress(
        phase("记录整合包原始文件", "Indexing original pack files"),
        0,
        0,
    );
    let mut details = Details::default();
    let mut remaining = MAX_TEXT;
    let mut keys = MAX_KEYS;
    let mut files = scan_with(stage, None, job, |name, path, _| {
        // 限制解析器输入，超限或不支持的格式只做普通流式校验，绝不把任意大文件读入内存。
        let mut input = packs::open_local(path)?;
        let mut jar = mods::jar(name).map(|_| sha1::Sha1::new());
        let size = input.metadata()?.len();
        let collect = config::supported(name)
            && keys > 0
            && details.configs.len() < 2048
            && size <= config::MAX_FILE as u64
            && size <= remaining as u64;
        let mut text = Vec::new();
        let digest = stream_blocks(&mut input, None, job, |block| {
            if let Some(hash) = &mut jar {
                hash.update(block);
            }
            if collect && text.len() + block.len() <= size as usize {
                text.extend_from_slice(block);
            }
        })?;
        if let Some(hash) = jar {
            details
                .mods
                .insert(name.to_owned(), hex::encode(hash.finalize()));
        }
        if collect {
            remaining -= text.len();
            // 原文只在这次解析期间存在，键路径和原值均单向摘要化，解析失败不输出可能含凭据的正文。
            if let Some(base) = config::Baseline::capture(name, &text, &mut keys) {
                details.configs.insert(name.to_owned(), base);
            }
        }
        Ok(digest)
    })?;
    details.release = Some(
        files
            .get("modpack.json")
            .context("整合包缺少来源记录。")?
            .clone(),
    );
    files.retain(|name, digest| name.starts_with(".minecraft/") && !digest.is_empty());
    save_index(stage, files, details, job)
}

/// 已审核的本地平台归档没有可供在线更新的项目身份，但安装时明确知道哪些模组来自原包。
/// 只核对暂存区 mods 直属 JAR，不遍历世界或收集本地包的配置，也不构造虚假的平台来源。
pub(crate) fn record_archive(stage: &Path, job: &Job) -> Result<()> {
    job.progress(phase("核对原包模组", "Indexing pack mods"), 0, 0);
    let folder = game::checked_path(stage, ".minecraft/mods", true)?;
    let mut files = Tree::new();
    let mut data = Details::default();
    if folder.try_exists()? {
        let _guard = identify_directory(&folder)?;
        for entry in fs::read_dir(&folder)? {
            job.check()?;
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("模组文件名无效。"))?;
            if packs::managed::jar_name(&name).is_none() || entry.file_type()?.is_dir() {
                continue;
            }
            let path = format!(".minecraft/mods/{name}");
            let file = game::checked_path(stage, &path, false)?;
            let mut jar = sha1::Sha1::new();
            let digest = stream_blocks(&mut packs::open_local(&file)?, None, job, |block| {
                jar.update(block)
            })?;
            data.mods.insert(path.clone(), hex::encode(jar.finalize()));
            files.insert(path, digest);
        }
    }
    save_index(stage, files, data, job)
}

/// 附件与主索引双向绑定。所有登记只在发布前的独占暂存区进行。
fn save_index(stage: &Path, mut files: Tree, mut details: Details, job: &Job) -> Result<()> {
    let inventory = serde_json::to_vec(&files)?;
    ensure!(inventory.len() as u64 <= MAX_INDEX, "整合包文件索引过大。");
    details.inventory = hex::encode(Sha256::digest(&inventory));
    drop(inventory);
    job.check()?;
    let bytes = serde_json::to_vec(&details)?;
    // 附件过大时不牺牲普通整合包安装；无附件的配置在下一次更新中只能整份取舍。
    if bytes.len() as u64 <= MAX_DETAILS {
        io::write_atomic(&stage.join(DETAILS), &bytes)?;
        files.insert(DETAILS.into(), hex::encode(Sha256::digest(&bytes)));
    }
    let index = serde_json::to_vec(&files)?;
    ensure!(index.len() as u64 <= MAX_INDEX, "整合包文件索引过大。");
    io::write_atomic(&stage.join(BASE), &index)
}

/// 附件不属于游戏内容。从主清单剥离后再核对绑定，任何不一致都不得用玩家现值猜测原配置。
pub(super) fn details(
    root: &Path,
    files: &mut Tree,
    release: Option<&str>,
    job: &Job,
) -> Result<Option<Details>> {
    let Some(expected) = files.remove(DETAILS) else {
        return Ok(None);
    };
    job.check()?;
    let read = || -> Result<Details> {
        let bytes = io::read_limited(&game::checked_path(root, DETAILS, false)?, MAX_DETAILS)?;
        ensure!(
            hex::encode(Sha256::digest(&bytes)) == expected,
            "整合包辅助索引摘要不符。"
        );
        let data: Details = serde_json::from_slice(&bytes)?;
        ensure!(
            data.release.as_deref() == release
                && data.inventory == hex::encode(Sha256::digest(serde_json::to_vec(files)?)),
            "作者基线不属于当前发行。"
        );
        Ok(data)
    };
    let data = read().ok();
    job.check()?;
    if let Some(data) = &data {
        // 只有归属判断需要扣除重合项；磁盘上仍是未经删改的作者完整文件清单。
        if !data.personal.is_empty() {
            files.retain(|path, _| {
                mods::jar(path).is_none() || !data.personal.contains(&mods::lock_key(path))
            });
        }
    } else {
        // 不输出解析错误中的配置片段。调用方还要区分有无登记，不能把失效的个人归属当作空集合。
        eprintln!("无法核实作者辅助索引，已停用按键合并和原件自动认领。");
    }
    Ok(data)
}

/// 在独占暂存目录中登记重合扩展。下一版即使撤下相同文件，也不能把玩家原有的副本当作作者原件移走。
pub(super) fn retain_personal(
    stage: &Path,
    expected: &mut Tree,
    personal: &BTreeSet<String>,
    job: &Job,
) -> Result<()> {
    if personal.is_empty() {
        return Ok(());
    }
    let index = game::checked_path(stage, BASE, false)?;
    let bytes = io::read_limited(&index, MAX_INDEX)?;
    ensure!(
        expected.get(BASE) == Some(&hex::encode(Sha256::digest(&bytes))),
        "待登记扩展的作者清单已改变。"
    );
    let mut files: Tree = serde_json::from_slice(&bytes)?;
    let release = expected.get("modpack.json").context("缺少整合包来源。")?;
    let mut data =
        details(stage, &mut files, Some(release), job)?.context("无法核实新版个人扩展归属。")?;
    ensure!(data.personal.is_empty(), "候选整合包不能预置个人扩展归属。");
    data.personal.clone_from(personal);
    let bytes = serde_json::to_vec(&data)?;
    ensure!(bytes.len() as u64 <= MAX_DETAILS, "扩展归属记录过大。");
    let digest = hex::encode(Sha256::digest(&bytes));
    files.insert(DETAILS.into(), digest.clone());
    let inventory = serde_json::to_vec(&files)?;
    ensure!(inventory.len() as u64 <= MAX_INDEX, "作者清单过大。");
    // 两份关联摘要一起纳入最终整树校验。任何写入失败都只影响临时目录。
    job.check()?;
    io::space::require(stage, (bytes.len() + inventory.len()) as u64)?;
    io::write_atomic(&game::checked_path(stage, DETAILS, false)?, &bytes)?;
    io::write_atomic(&index, &inventory)?;
    expected.insert(DETAILS.into(), digest);
    expected.insert(BASE.into(), hex::encode(Sha256::digest(&inventory)));
    Ok(())
}

/// 由筛选菜单按需触发，不参与普通启动。只接受本轮扫描出的真实文件名，禁用后缀不改变归属。
pub(crate) fn mod_layers(
    root: &Path,
    item: &Instance,
    items: &[packs::managed::Item],
    job: &Job,
) -> Result<Option<BTreeSet<String>>> {
    job.check()?;
    if item.game_folder != ".minecraft" {
        return Ok(None);
    }
    let _guard = item.cover_guard()?;
    verify(root, item)?;
    let index = game::checked_path(&item.path, BASE, false)?;
    let record = game::checked_path(&item.path, "modpack.json", false)?;
    if !index.try_exists()? {
        return Ok(None);
    }
    let release = if record.try_exists()? {
        Some(hex::encode(Sha256::digest(io::read_limited(
            &record,
            64 * 1024,
        )?)))
    } else {
        None
    };
    let mut files: Tree = serde_json::from_slice(&io::read_limited(&index, MAX_INDEX)?)?;
    // 登记过的附件还承载重合扩展的归属；损坏时不能把主清单中的同字节文件全部展示为作者原件。
    let registered = files.contains_key(DETAILS);
    let details = details(&item.path, &mut files, release.as_deref(), job)?;
    ensure!(
        !registered || details.is_some(),
        "{}",
        phase(
            "无法核实个人扩展归属，请检查整合包辅助索引。",
            "Cannot verify personal mod ownership. Check the pack details index.",
        )
    );
    if release.is_none() && details.is_none() {
        return Ok(None);
    }
    let mut authors = BTreeSet::new();
    for (index, row) in items.iter().enumerate() {
        job.check()?;
        let Some((name, _)) = packs::managed::jar_name(&row.file) else {
            continue;
        };
        let active = format!(".minecraft/mods/{name}");
        let inactive = format!("{active}.disabled");
        // 同名替换也属于个人层，不能只看是否有平台来源；仅启停、未改动字节的原件仍属作者层。
        let candidates = [&active, &inactive];
        if !candidates.iter().any(|path| files.contains_key(*path)) {
            continue;
        }
        let original = if let Some(data) = &details {
            candidates
                .iter()
                .any(|path| data.mods.get(*path) == Some(&row.sha1))
        } else {
            // 只有文件摘要而没有快速索引的实例，仅在打开筛选时核验原路径的 JAR，拒绝扫描后的替换。
            job.progress(
                phase("核对文件摘要", "Checking file hashes"),
                index,
                items.len(),
            );
            let path =
                game::checked_path(&item.path, &format!(".minecraft/mods/{}", row.file), false)?;
            let digest = stream_checked(&path, None, Some(&row.sha1), job)?;
            candidates
                .iter()
                .any(|path| files.get(*path) == Some(&digest))
        };
        if original {
            authors.insert(row.file.clone());
        }
    }
    verify(root, item)?;
    Ok(Some(authors))
}
