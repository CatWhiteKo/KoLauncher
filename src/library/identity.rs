//! 持久身份独立于目录名、MMC 标题和本机卷编号。实例内只保存随机标识，偏好始终由本机配置提供。
use super::*;
use std::{
    collections::BTreeSet,
    io::{ErrorKind, Write},
};
use uuid::Uuid;

pub(super) const FILE: &str = ".kolauncher-id";

/// 扫描和主动改名使用同一保留区，NUL 不可能与真实目录名冲突。
fn reserved_key(uuid: &str) -> String {
    format!("\0{uuid}")
}

/// 迁移前要求一个 UUID 只归属一个配置键，不能把来源不明的偏好转给另一实例。
fn validate_bindings(bindings: &BTreeMap<String, String>) -> Result<()> {
    ensure!(
        bindings.values().all(|uuid| valid(uuid))
            && bindings.values().collect::<BTreeSet<_>>().len() == bindings.len(),
        "实例身份索引无效或重复，请检查 launcher.json。"
    );
    Ok(())
}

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
    /// 物理目录已确认空闲后，再核对目标名称是否仍绑定到未挂载的旧实例。这里只做预检，不提前写盘。
    pub(super) fn rename_reservation(&self, item: &Instance, destination: &str) -> Result<Option<String>> {
        let bindings = &self.config.instance_identities;
        ensure!(
            bindings.get(&item.id) == Some(&item.uuid),
            "实例身份已变化，请刷新后再重命名。"
        );
        let Some(previous) = bindings.get(destination) else {
            // 没有 UUID 就无法安全归档。保留无主的独立设置，不允许改名覆盖。
            ensure!(
                self.config.instance_fingerprint(destination)?.is_none(),
                "目标名称已有独立实例设置，请换一个名称。"
            );
            return Ok(None);
        };
        // 旧库脱机和扫描快照过期不能混为一谈；仍在列表中的目录或身份必须先刷新。
        validate_bindings(bindings)?;
        ensure!(
            previous != &item.uuid
                && !self.instances.iter().any(|entry| entry.id == destination || &entry.uuid == previous),
            "目标实例仍在库中，请刷新后再重命名。"
        );
        let reserved = reserved_key(previous);
        ensure!(
            !bindings.contains_key(&reserved) && self.config.instance_fingerprint(&reserved)?.is_none(),
            "旧实例的保留设置已存在，请检查 launcher.json。"
        );
        Ok(Some(reserved))
    }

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
        validate_bindings(&previous)?;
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
                    config.move_preferences(old, &reserved_key(uuid));
                }
            }
            for (name, uuid) in live {
                let reserved = reserved_key(&uuid);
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
fn rename_reserves_detached_library_preferences() -> Result<()> {
    // 用两个独立的临时主库重现重启换库。旧库仍在磁盘上，但不再挂载到当前列表。
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("data");
    let first = root.join("instances");
    let second = temp.path().join("other");
    let pack = component_index("1.21.1", "", "")?;
    for path in [first.join("生存"), second.join("建造")] {
        fs::create_dir_all(path.join(".minecraft"))?;
        stage_mmc(&path, path.file_name().unwrap().to_str().unwrap(), &pack)?;
    }
    let mut lib = Library::open(root.clone())?;
    let original = lib.instance("生存").unwrap().uuid.clone();
    lib.set_java("生存", Some(Path::new("first-java")))?;
    let mut folders = lib.folders().clone();
    folders.instances = second;
    lib.set_folders(folders.clone())?;
    drop(lib);

    // 新库目录实际空闲，旧库键不得阻止改名，也不能把旧设置合并进新实例。
    let mut lib = Library::open(root.clone())?;
    let current = lib.instance("建造").unwrap().clone();
    lib.set_last(&current.id)?;
    lib.record_play(&current, 42)?;
    assert_eq!(lib.rename_instance(&current, "生存")?, "生存");
    assert_eq!(lib.last(), "生存");
    assert!(lib.choice("生存").is_none());
    assert_eq!(lib.play_seconds("生存"), 42);
    folders.extra.push(first);
    lib.set_folders(folders)?;
    drop(lib);

    // 重新关联旧库后，其命名空间已变，仍须按 UUID 恢复原本的 Java，不能带走新实例的时长。
    let lib = Library::open(root)?;
    let restored = lib.instances.iter().find(|item| item.uuid == original).unwrap();
    assert_eq!(lib.choice(&restored.id), Some(Path::new("first-java")));
    assert_eq!(lib.play_seconds(&restored.id), 0);
    assert_eq!(lib.instance("生存").unwrap().uuid, current.uuid);
    assert_eq!(lib.play_seconds("生存"), 42);
    Ok(())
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
