//! 持久身份独立于目录名、MMC 标题和本机卷编号。实例内只保存随机标识，偏好始终由本机配置提供。
use super::*;
use std::{
    collections::BTreeSet,
    io::{ErrorKind, Write},
};
use uuid::Uuid;

pub(super) const FILE: &str = ".kolauncher-id";

/// 只接受启动器生成的规范 UUID，拒绝空值、路径和不同文字形式的同一身份。
pub(super) fn valid(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|uuid| {
        uuid.get_version_num() == 4
            && uuid.get_variant() == uuid::Variant::RFC4122
            && uuid.to_string() == value
    })
}

pub(super) fn read(dir: &Path) -> Result<Option<String>> {
    let path = dir.join(FILE);
    // 仅在文件确实不存在时允许首次登记，损坏文件和目录联接均保留给用户检查。
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(_) => (),
    }
    let value = String::from_utf8(io::read_limited(&path, 36)?)?;
    ensure!(valid(&value), "实例身份文件无效，{}。", path.display());
    Ok(Some(value))
}

/// 第一次为已识别的实例登记时，使用同目录无覆盖发布，避免空文件或半写入的 UUID。
pub(super) fn initialize(dir: &Path) -> Result<String> {
    if let Some(uuid) = read(dir)? {
        return Ok(uuid);
    }
    let uuid = Uuid::new_v4().to_string();
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(uuid.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(dir.join(FILE))
        .context("无法登记新实例身份。")?;
    Ok(uuid)
}

/// 仅用于新副本或确证重复的身份。快照还原到原实例时绝不调用。
pub(super) fn renew(dir: &Path) -> Result<String> {
    let uuid = Uuid::new_v4().to_string();
    io::write_atomic(&dir.join(FILE), uuid.as_bytes())?;
    Ok(uuid)
}

/// 只有明确缺失或与优先登记项重复时才会写盘。失败项不能占用身份，也不能进入偏好迁移。
fn bind_one(root: &Path, item: &mut Instance, seen: &mut BTreeSet<String>) -> Result<()> {
    if item.uuid.is_empty() || seen.contains(&item.uuid) {
        // 后台任务可能来自较早的扫描。写入前用物理目录编号和现有身份再次核对目标。
        let (_guard, actual) = identify_directory(&item.path)?;
        ensure!(
            Some(actual) == item.directory_id && item.read_target(root)? == *item,
            "实例目录已变化，无法登记身份，请刷新。"
        );
        item.uuid = if item.uuid.is_empty() {
            initialize(&item.path).context("无法首次登记实例身份，请检查目录写入权限。")?
        } else {
            renew(&item.path).context("无法为重复的实例副本分配新身份。")?
        };
    }
    ensure!(seen.insert(item.uuid.clone()), "检测到重复实例身份。");
    Ok(())
}

impl Library {
    pub(super) fn bind_identities(
        &mut self,
        items: &mut Vec<Instance>,
        warnings: &mut Vec<String>,
    ) -> Result<()> {
        if items.is_empty() || self.config.pending_instance_removal.is_some() {
            // 有未收尾的回收请求时，必须先按当时的键核对偏好摘要，再运行第二次扫描。
            return Ok(());
        }
        // 后台枚举到主线程登记之间可能换盘。只保留能锁定并再次通过布局检查的父目录，
        // 持有句柄直到偏好发布完成；失联的卷既不影响其他库，也不清理它的历史关联。
        let parents: BTreeSet<_> = items.iter().filter_map(|item| item.path.parent()).collect();
        let mut guards = BTreeMap::new();
        for parent in parents {
            let result = identify_directory(parent).and_then(|(handle, _)| {
                folders::check_root(&self.root, parent)?;
                Ok(handle)
            });
            match result {
                Ok(handle) => {
                    guards.insert(parent.to_owned(), handle);
                }
                Err(error) => warnings.push(folders::scan_warning(parent, error)),
            }
        }
        items.retain(|item| {
            item.path.parent().is_some_and(|path| guards.contains_key(path))
        });
        let bindings = &self.config.instance_identities;
        // 外部直接复制整目录也会带走 UUID。优先保留上次登记的原目录，其余副本另发身份。
        let mut order: Vec<_> = items.iter_mut().collect();
        order.sort_by_key(|item| bindings.get(&item.id) != Some(&item.uuid));
        let mut seen = BTreeSet::new();
        for item in order {
            if let Err(error) = bind_one(&self.root, item, &mut seen) {
                warnings.push(folders::scan_warning(&item.path, error));
                // 只标记本次扫描中的失败项。不能按 UUID 删除，否则会连同正常的原件一起去掉。
                item.uuid.clear();
            }
        }
        items.retain(|item| !item.uuid.is_empty());
        if items
            .iter()
            .all(|item| bindings.get(&item.id) == Some(&item.uuid))
        {
            return Ok(());
        }
        // 同时更换多个目录名时先把旧键移入保留区，再按 UUID 恢复到新键。NUL 不可能出现在文件名中。
        // 已经移走的原实例也保留独立偏好，同名的新实例只能得到自己的记录。
        let live: BTreeMap<_, _> = items
            .iter()
            .map(|item| (item.id.clone(), item.uuid.clone()))
            .collect();
        let previous = bindings.clone();
        ensure!(
            previous.values().all(|uuid| valid(uuid))
                && previous.values().collect::<BTreeSet<_>>().len() == previous.len(),
            "实例身份索引无效或重复，请检查 launcher.json。"
        );
        // 初次登记或单纯新增实例只改身份表。直接在原始 JSON 上追加字段，避免重写其他设置、
        // 补出整份默认配置，或丢失当前版本未识别的嵌套扩展项。
        if previous.iter().all(|(old, uuid)| {
            live.get(old) == Some(uuid) || (!seen.contains(uuid) && !live.contains_key(old))
        }) {
            let mut identities = previous;
            identities.extend(live);
            let mut document = self.saved.clone().unwrap_or_else(|| json!({}));
            document["instanceIdentities"] = serde_json::to_value(&identities)?;
            self.write_config(document)?;
            self.config.instance_identities = identities;
            return Ok(());
        }
        self.edit(|config| {
            for (old, uuid) in &previous {
                if !old.contains('\0')
                    && live.get(old) != Some(uuid)
                    && (seen.contains(uuid) || live.contains_key(old))
                {
                    config.move_preferences(old, &format!("\0{uuid}"));
                }
            }
            for (name, uuid) in live {
                let reserved = format!("\0{uuid}");
                if config.instance_identities.contains_key(&reserved) {
                    config.move_preferences(&reserved, &name);
                }
                // 首次扫描现有的实例库时直接注册原目录键，保留玩家已有的时长和全部独立设置。
                config.instance_identities.insert(name, uuid);
            }
        })
        .context("无法保存实例身份与独立偏好的关联。")
    }
}

#[test]
fn identity_follows_rename_and_separates_copies() -> Result<()> {
    // 仅在临时库模拟外部改名与换入同名实例，检查关机后重新扫描的关联。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let original = root.join("instances/demo");
    let job = || Job::new(&egui::Context::default(), "核对实例身份");
    fs::create_dir_all(original.join(".minecraft"))?;
    stage_mmc(&original, "demo", &component_index("1.21.1", "", "")?)?;
    let mut lib = Library::open(root.to_owned())?;
    let item = lib.instance("demo").unwrap().clone();
    lib.set_java(&item.id, Some(Path::new("java-test")))?;
    lib.record_play(&item, 123)?;
    history::save(root, &item, None, &job())?;
    drop(lib);
    // 同名实例不应继承独立偏好，只有携带原 UUID 的目录才能看到历史。
    fs::rename(&original, root.join("instances/moved"))?;
    fs::create_dir_all(original.join(".minecraft"))?;
    let other = stage_mmc(&original, "demo", &component_index("1.21.1", "", "")?)?;
    let mut lib = Library::open(root.to_owned())?;
    assert_eq!(lib.play_seconds("moved"), 123);
    assert_eq!(lib.choice("moved"), Some(Path::new("java-test")));
    assert_eq!(lib.play_seconds("demo"), 0);
    assert!(lib.choice("demo").is_none());
    assert!(history::list(root, "demo", &job())?.is_empty());
    let entries = history::list(root, "moved", &job())?;
    assert_eq!(entries.len(), 1);
    assert!(history::restore(root, &other, &entries[0], &job()).is_err());
    let new = history::restore_as_new(root, &entries[0], "demo", &job())?;
    lib.scan()?;
    assert_ne!(lib.instance(&new).unwrap().uuid, item.uuid);
    assert_eq!(lib.play_seconds(&new), 0);
    Ok(())
}
