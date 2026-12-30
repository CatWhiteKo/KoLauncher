//! CurseForge 的模组和资源 ZIP 共用项目表。只在合并副本中恢复与最终文件相符的来源。
use super::*;

pub(super) const FILE: &str = "curseforge.json";
type Index = BTreeMap<String, Vec<(String, Value)>>;

/// 文件名只作查找键，绝不把记录里的路径传给文件系统。一个名称可能对应不同目录的 ZIP。
fn index(root: &Path, tree: &Tree, job: &Job) -> Result<Index> {
    let mut result = Index::new();
    let Some(digest) = tree.get(FILE) else {
        return Ok(result);
    };
    let path = game::checked_path(root, FILE, false)?;
    let bytes = io::read_limited(&path, io::MAX_CONFIG)?;
    ensure!(
        hex::encode(Sha256::digest(&bytes)) == *digest,
        "CurseForge 来源记录已变化。"
    );
    let rows: BTreeMap<String, Value> =
        serde_json::from_slice(&bytes).context("无法解析 CurseForge 来源记录，未替换原实例。")?;
    for (project, row) in rows {
        job.check()?;
        // 与模组管理器一致，只有合法项目号和发布号才能认领实际文件。
        let Some(name) = row["file"].as_str() else {
            continue;
        };
        if !project
            .parse::<i32>()
            .is_ok_and(|id| id > 0 && id.to_string() == project)
            || !row["fileId"]
                .as_u64()
                .is_some_and(|id| (1..=i32::MAX as u64).contains(&id))
        {
            continue;
        }
        let base = if name.to_ascii_lowercase().ends_with(".jar.disabled") {
            &name[..name.len() - ".disabled".len()]
        } else {
            name
        };
        result
            .entry(base.to_owned())
            .or_default()
            .push((project, row));
    }
    Ok(result)
}

/// 升级清单使用 SHA-256，而平台使用 SHA-1。只对有来源候选的真实文件额外读一遍。
fn fingerprint(path: &Path, job: &Job) -> Result<String> {
    let mut file = packs::open_local(path)?;
    let mut digest = sha1::Sha1::new();
    let mut buffer = vec![0u8; 128 * 1024];
    loop {
        job.check()?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(hex::encode(digest.finalize()));
        }
        digest.update(&buffer[..count]);
    }
}

pub(super) fn merge(
    plan: &Plan,
    source: &Path,
    stage: &Path,
    expected: &mut Tree,
    job: &Job,
) -> Result<()> {
    // 暂存区已复制本地表；候选表只提供本次明确采用的文件，关闭跟踪时缺表或缺行均属正常。
    let local = index(stage, &plan.before, job)?;
    let incoming = index(source, &plan.incoming, job)?;
    let mut retained = BTreeMap::new();
    let mut adopted = BTreeMap::new();
    for (path, digest) in expected.iter() {
        job.check()?;
        if digest.is_empty() {
            continue;
        }
        // 从已校验的最终目录取名。禁用后缀只改变状态，不是平台文件名的一部分。
        let jar = mods::jar(path);
        let (active, disabled) = jar.unwrap_or((path.as_str(), false));
        let Some((folder, name)) = active.rsplit_once('/') else {
            continue;
        };
        let media = matches!(
            folder,
            ".minecraft/resourcepacks" | ".minecraft/texturepacks" | ".minecraft/shaderpacks"
        ) && name.to_ascii_lowercase().ends_with(".zip");
        if jar.is_none() && !media {
            continue;
        }
        // 同名冲突和改名冲突都按最终复制来源取行；被移除的旧件不会出现在遍历中。
        let (records, output) = if plan.use_new.contains(path) {
            (&incoming, &mut adopted)
        } else {
            (&local, &mut retained)
        };
        let Some(candidates) = records.get(name) else {
            continue;
        };
        // 光影包和资源包可能是同名、同摘要的两份 ZIP；已核验的项目分类必须和最终目录一致。
        let class = if jar.is_some() {
            6
        } else if folder.ends_with("/shaderpacks") {
            6552
        } else {
            12
        };
        let hash = fingerprint(&game::checked_path(stage, path, false)?, job)?;
        for (project, row) in candidates {
            if row.get("gameId").is_some_and(|value| *value != 432)
                || row.get("classId").is_some_and(|value| *value != class)
            {
                continue;
            }
            // 不让同名但内容不同的文件继承旧项目，也不从文件名推断未跟踪项目的发布号。
            if !row["sha1"]
                .as_str()
                .is_some_and(|sha| sha.eq_ignore_ascii_case(&hash))
            {
                continue;
            }
            let mut record = row.clone();
            if jar.is_some() {
                record["file"] = json!(name);
                if disabled {
                    record["disabled"] = json!(true);
                } else if let Some(fields) = record.as_object_mut() {
                    fields.remove("disabled");
                }
            }
            output.insert(project.clone(), record);
        }
    }
    // 同项目的私人副本仍然保留时，不能让新包接管其来源或抹掉用户记录的附加字段。
    adopted.extend(retained);
    if adopted.is_empty() && !plan.before.contains_key(FILE) {
        return Ok(());
    }
    let bytes = serde_json::to_vec(&adopted)?;
    ensure!(
        bytes.len() as u64 <= io::MAX_CONFIG,
        "合并后的 CurseForge 来源记录超过 8 MiB。"
    );
    // 与复制文件相同，先检查空间，只写临时目录，并把新摘要交给发布前的完整性检查。
    io::space::require(stage, bytes.len() as u64)?;
    io::write_atomic(&game::checked_path(stage, FILE, false)?, &bytes)?;
    expected.insert(FILE.to_owned(), hex::encode(Sha256::digest(&bytes)));
    Ok(())
}
