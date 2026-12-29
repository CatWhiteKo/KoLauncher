//! 每次更新、回收前按内容保留旧 JAR。变更清单独立于实例，完整实例快照不重复打包历史缓存。
use super::*;
use crate::library::Instance;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct Version {
    pub file: String,
    size: u64,
    digest: String,
    // 限制为两个固定平台的单个项目行，恢复时与当前文档合并，不能替换整份安装记录。
    owners: Vec<(usize, String, Value)>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct Entry {
    pub when: String,
    pub action: String,
    pub before: Option<Version>,
    pub after: Option<Version>,
    id: String,
}

impl Version {
    pub(crate) fn read(file: &str, path: &Path, job: &Job) -> Result<Self> {
        ensure!(jar_name(file).is_some(), "模组名称无效。");
        let size = files::open(path)?.metadata()?.len();
        Ok(Self {
            file: file.into(),
            size,
            digest: files::digest(path, size, 256, job)?,
            owners: vec![],
        })
    }
    fn matches(&self, path: &Path, job: &Job) -> Result<bool> {
        ensure!(
            jar_name(&self.file).is_some() && files::hash(&self.digest, 64)? == self.digest,
            "模组变更记录无效。"
        );
        files::matches(path, self.size, &self.digest, job)
    }
}

/// 目录只能由启动器本机登记的规范身份决定，历史内容无法提供绝对路径。
fn home(root: &Path, instance: &Path) -> Result<Option<PathBuf>> {
    let marker = instance.join(".kolauncher-id");
    if !files::exists(&marker, false)? {
        return Ok(None);
    }
    let uuid = String::from_utf8(io::read_limited(&marker, 36)?)?;
    ensure!(
        uuid::Uuid::parse_str(&uuid)?.to_string() == uuid,
        "实例身份格式错误。"
    );
    Ok(Some(files::directory(
        &files::directory(root, "mod-history")?,
        &uuid,
    )?))
}

/// 先核对安装记录和旧文件，再按 SHA-256 保存可复用的回退材料，容量不足时原文件仍在。
pub(in crate::packs) fn capture(
    root: &Path,
    target: &Target,
    item: &Item,
    job: &Job,
    archive: bool,
) -> Result<Version> {
    let path = target.game_dir().join("mods").join(&item.file);
    let mut previous = Version::read(&item.file, &path, job)?;
    if archive {
        let records = Records::read(target, job)?;
        for owner in &item.snapshot.owners {
            let mut row = records.documents[owner.document].data[&owner.project].clone();
            // 文件可能被玩家在磁盘上直接禁用。以本次核实的状态为准，保留其他平台扩展字段。
            row["disabled"] = Value::Bool(!item.enabled);
            previous
                .owners
                .push((owner.document, owner.project.clone(), row));
        }
        if let Some(folder) = home(root, &target.path)? {
            let dest = folder.join(&previous.digest);
            if !files::exists(&dest, false)? {
                io::space::require(&folder, previous.size)?;
                files::copy_checked(
                    &path,
                    &dest,
                    previous.size,
                    &previous.digest,
                    Some(&item.sha1),
                    false,
                    job,
                )?;
            } else {
                ensure!(previous.matches(&dest, job)?, "本地模组备份校验失败。");
            }
        }
    }
    Ok(previous)
}

/// 文件事务已成功才增加可见记录，日志写入失败不能把已发布的模组误报为安装失败。
pub(crate) fn record(
    root: &Path,
    instance: &Path,
    action: &str,
    before: Option<Version>,
    after: Option<Version>,
) {
    let save = || -> Result<()> {
        let Some(folder) = home(root, instance)? else {
            return Ok(());
        };
        let now = jiff::Timestamp::now();
        let id = uuid::Uuid::new_v4().to_string();
        let path = folder.join(format!("{id}.json"));
        let data = Entry {
            when: format!("{now:.9}"),
            action: action.into(),
            before,
            after,
            id,
        };
        io::write_atomic(&path, &serde_json::to_vec(&data)?)
    };
    if let Err(error) = save() {
        eprintln!("无法记录模组变更，{error:#}");
    }
}

pub(crate) fn imported(root: &Path, item: &Instance, version: Version) {
    // 与 list、undo 共用数据根目录和实例 UUID，不能从可独立设置的实例库路径反推根目录。
    record(root, &item.path, "导入", None, Some(version));
}

fn read(folder: &Path, id: &str) -> Result<Entry> {
    ensure!(
        uuid::Uuid::parse_str(id)?.to_string() == id,
        "历史记录标识无效。"
    );
    let path = folder.join(format!("{id}.json"));
    let entry: Entry = serde_json::from_slice(&io::read_limited(&path, io::MAX_CONFIG)?)?;
    ensure!(
        entry.id == id && entry.when.parse::<jiff::Timestamp>().is_ok(),
        "历史记录已改变。"
    );
    for version in entry.before.iter().chain(&entry.after) {
        ensure!(
            jar_name(&version.file).is_some()
                && files::hash(&version.digest, 64)? == version.digest,
            "无效的历史模组文件名或摘要。"
        );
    }
    Ok(entry)
}

pub(crate) fn list(root: &Path, item: &Instance, job: &Job) -> Result<Vec<Entry>> {
    let _guard = item.cover_guard()?;
    let folder = home(root, &item.path)?.context("未登记实例身份。")?;
    let mut result = Vec::new();
    for row in fs::read_dir(&folder)? {
        job.check()?;
        let path = row?.path();
        if path.extension().is_some_and(|s| s == "json")
            && let Some(id) = path.file_stem().and_then(|s| s.to_str())
        {
            match read(&folder, id) {
                Ok(entry) => result.push(entry),
                Err(error) => eprintln!("忽略损坏的模组记录，{error:#}"),
            }
        }
    }
    result.sort_by(|a, b| b.when.cmp(&a.when));
    Ok(result)
}

/// 只撤销玩家确认的那一次变化。文件后来又更新过、被外部修改或锁定时必须先处理当前状态。
pub(crate) fn undo(root: &Path, instance: &Instance, entry: &Entry, job: &Job) -> Result<()> {
    let _guard = instance.cover_guard()?;
    ensure!(
        instance.read_target(root)? == *instance,
        "实例已经改变，请刷新。"
    );
    let target = instance.target();
    let folder = home(root, &target.path)?.context("未登记实例身份。")?;
    ensure!(
        read(&folder, &entry.id)? == *entry,
        "确认后的历史记录已变化。"
    );
    let location = locate(root, &target)?.context("模组目录不存在。")?;
    let items = scan(root, &target, job)?;
    let current = entry
        .after
        .as_ref()
        .map(|version| -> Result<&Item> {
            let item = items
                .iter()
                .find(|i| i.file == version.file)
                .context("模组已改名或移走，请先撤销后续变更。")?;
            ensure!(
                version.matches(&location.mods.join(&item.file), job)?,
                "模组内容已变化，请先撤销后续更新。"
            );
            Ok(item)
        })
        .transpose()?;
    let Some(old) = &entry.before else {
        // 撤销新增沿用系统回收站，并生成可还原的回收记录。
        return remove(root, &target, current.context("缺少新增文件。")?, job);
    };
    if let Some(active) = current
        && let Some(next) = &entry.after
        && next.digest == old.digest
        && jar_name(&old.file).map(|p| p.0) == jar_name(&active.file).map(|p| p.0)
        && active.file != old.file
    {
        return toggle(root, &target, active, job);
    }
    let base = jar_name(&old.file).context("模组名称无效。")?.0;
    ensure!(
        !locks(&target.path)?
            .keys()
            .any(|f| files::key(f) == files::key(base)),
        "请先解除目标模组的版本锁。"
    );
    // 即使未被扫描器识别的目录或链接也算占位，不能覆盖它们。
    for row in fs::read_dir(&location.mods)? {
        let file = row?.file_name();
        if let Some(name) = file.to_str()
            && !current.is_some_and(|i| i.file == name)
            && let Some((other, _)) = jar_name(name)
        {
            ensure!(
                files::key(other) != files::key(base),
                "已有同名模组，请检查启用和禁用文件。"
            );
        }
    }
    let source = folder.join(&old.digest);
    ensure!(old.matches(&source, job)?, "旧版 JAR 缺失或校验失败。");
    io::space::require(&target.path, old.size)?;
    let stage = tempfile::Builder::new()
        .prefix(".ko-mod-restore-")
        .tempdir_in(&target.path)?;
    let incoming = stage.path().join("restore.jar");
    files::copy_checked(&source, &incoming, old.size, &old.digest, None, false, job)?;
    let previous = current
        .map(|i| capture(root, &target, i, job, true))
        .transpose()?;
    let mut records = Records::read(&target, job)?;
    if let Some(item) = current {
        for owner in &item.snapshot.owners {
            records.documents[owner.document]
                .data
                .as_object_mut()
                .context("平台记录无效。")?
                .remove(&owner.project);
        }
    }
    for (index, project, row) in &old.owners {
        let source = match index {
            0 => Source::Modrinth,
            1 => Source::CurseForge,
            _ => anyhow::bail!("未知平台。"),
        };
        let (key, owner) =
            Records::candidate(*index, source, project, row).context("旧安装记录已损坏。")?;
        ensure!(
            key == base
                && owner.disabled == old.file.ends_with(".disabled")
                && files::matches(&incoming, old.size, &owner.hash, job)?,
            "平台记录与回退文件不符。"
        );
        let rows = records.documents[*index]
            .data
            .as_object_mut()
            .context("平台记录格式无效。")?;
        ensure!(
            !rows.contains_key(project),
            "该项目已有其他安装记录，无法回退。"
        );
        rows.insert(project.clone(), row.clone());
    }
    let mut writes = Vec::new();
    for (i, doc) in records.documents.iter().enumerate() {
        let original = doc
            .original
            .as_deref()
            .map(serde_json::from_slice::<Value>)
            .transpose()?
            .unwrap_or_else(|| serde_json::json!({}));
        if original == doc.data {
            continue;
        }
        let staged = stage.path().join(format!("next-{i}"));
        io::write_json(&staged, &doc.data)?;
        let backup = if let Some(bytes) = &doc.original {
            let backup = stage.path().join(format!("was-{i}"));
            io::write_atomic(&backup, bytes)?;
            Some(backup)
        } else {
            None
        };
        writes.push((staged, doc.path.clone(), backup));
    }
    check_location(root, &target, &location.key)?;
    records.check(job)?;
    if let Some(item) = current {
        checked(root, &target, item, job)?;
        unlocked(&target, item)?;
    }
    job.commit()?;
    // 文件与相关平台记录共用反向撤销表，外部文件变化时保留恢复材料。
    let mut changes = install::Changes::default();
    let apply = (|| -> Result<()> {
        if let Some(item) = current {
            changes.hold(
                location.mods.join(&item.file),
                stage.path().join("current.jar"),
                // 沿用预览核实过的身份，避免提交前被同名文件替换。
                item.snapshot.identity.clone(),
            )?;
        }
        changes.publish(incoming, location.mods.join(&old.file), None)?;
        for (src, path, backup) in writes {
            changes.publish(src, path, backup)?;
        }
        Ok(())
    })();
    if let Err(error) = apply {
        if let Err(reason) = changes.restore() {
            let recovery = stage.keep();
            return Err(error).context(format!(
                "撤回未完成，已保留 {}，{reason:#}",
                recovery.display()
            ));
        }
        return Err(error);
    }
    record(root, &target.path, "回退", previous, Some(old.clone()));
    Ok(())
}

#[test]
fn imported_history_uses_data_root_for_external_instance() -> Result<()> {
    // 模拟数据目录与附加实例库分离。导入记录必须能由正常历史列表读取，不在库的父目录留下历史。
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("data");
    let folder = temp.path().join("external/instance");
    fs::create_dir(&root)?;
    fs::create_dir_all(folder.join(".minecraft/mods"))?;
    let instance = crate::library::stage_mmc(
        &folder,
        "外部实例",
        &crate::library::component_index("1.21.1", "fabric", "0.16.0")?,
    )?;
    let job = Job::new(&egui::Context::default(), "核对外部实例导入");
    let path = instance.game_dir().join("mods/example.jar");
    fs::write(&path, b"example")?;
    imported(&root, &instance, Version::read("example.jar", &path, &job)?);
    let entries = list(&root, &instance, &job)?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].after.as_ref().unwrap().file, "example.jar");
    assert!(!temp.path().join("mod-history").exists());
    Ok(())
}

#[test]
fn undo_preserves_other_mods_and_rejects_changes() -> Result<()> {
    // 两个本地文件模拟一项在线更新和一个无关项目，所有历史和文件写入均在临时实例内。
    use crate::library::{component_index, stage_mmc};
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let dir = root.join("instances/test");
    let mods = dir.join(".minecraft/mods");
    fs::create_dir_all(&mods)?;
    let instance = stage_mmc(
        &dir,
        "test",
        &component_index("1.21.1", "fabric", "0.16.0")?,
    )?;
    let target = instance.target();
    let job = || Job::new(&egui::Context::default(), "单项回退");
    let source = mods.join("demo.jar");
    let other = mods.join("other.jar");
    fs::write(&source, b"before")?;
    fs::write(&other, b"untouched")?;
    let records = dir.join("modrinth.json");
    let initial = serde_json::json!({"projectA":{"file":"demo.jar","size":6,"hash":files::digest(&source,6,160,&job())?,"versionId":"old00001"},"extra":{"keep":1}});
    io::write_json(&records, &initial)?;
    let list_items = scan(root, &target, &job())?;
    let item = list_items.iter().find(|m| m.file == "demo.jar").unwrap();
    assert_eq!(item.release, "old00001");
    let previous = capture(root, &target, item, &job(), true)?;
    fs::write(&source, b"after")?;
    io::write_json(
        &records,
        &serde_json::json!({"projectA":{"file":"demo.jar","size":5,"hash":files::digest(&source,5,160,&job())?,"versionId":"new00002"},"extra":{"keep":2}}),
    )?;
    let next = Version::read("demo.jar", &source, &job())?;
    record(root, &dir, "更新", Some(previous), Some(next));
    let entries = list(root, &instance, &job())?;
    let entry = entries.first().unwrap();
    fs::write(&source, b"external")?;
    assert!(undo(root, &instance, entry, &job()).is_err());
    fs::write(&source, b"after")?;
    undo(root, &instance, entry, &job())?;
    assert_eq!(fs::read(source)?, b"before");
    assert_eq!(fs::read(other)?, b"untouched");
    let data = io::read_json(&records)?;
    assert_eq!(data["projectA"]["versionId"], "old00001");
    assert_eq!(data["extra"]["keep"], 2);
    Ok(())
}
