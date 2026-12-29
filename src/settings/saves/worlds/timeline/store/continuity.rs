//! 只有启动器自己完整核验的两条重建路径可以续接时间线。
//! 普通复制、导入和快照恢复均不调用这里，不能按名称、种子或内容相似程度推断清理权限。
use super::*;

const FILE: &str = "continuity.json";

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Suspended {
    // 同时绑定本次休眠目录的物理身份与已经逐字节校验过的归档摘要。
    archive: String,
    policies: BTreeSet<String>,
}

#[derive(Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Bindings {
    // 仅以真实目录指纹查找原批次；备份清单、固定项和保留策略仍然只有原来那一份。
    origins: BTreeMap<String, String>,
    suspended: Option<Suspended>,
}

impl Bindings {
    pub(super) fn read(root: &Path) -> Result<Self> {
        let path = root.join(FILE);
        if !exists(&path, false)? {
            return Ok(Self::default());
        }
        // 记录里不能携带文件路径。后续按策略编号读取前先约束为固定长度的十六进制。
        let bindings: Self = serde_json::from_slice(&io::read_limited(&path, io::MAX_CONFIG)?)?;
        ensure!(
            bindings.origins.iter().all(|(current, original)| digest(current) && digest(original))
                && bindings.suspended.as_ref().is_none_or(|pending| {
                    digest(&pending.archive) && pending.policies.iter().all(|id| digest(id))
                }),
            "世界备份批次衔接记录无效。"
        );
        Ok(bindings)
    }

    pub(super) fn original<'a>(&'a self, physical: &'a str) -> &'a str {
        self.origins.get(physical).map_or(physical, String::as_str)
    }

    fn publish(&self, vault: &Vault, job: &Job) -> Result<()> {
        job.check()?;
        if self != vault.bindings()? {
            let bytes = serde_json::to_vec(self)?;
            ensure!(bytes.len() as u64 <= io::MAX_CONFIG, "世界备份批次记录过大。");
            io::write_atomic(&vault.root.join(FILE), &bytes)?;
        }
        Ok(())
    }
}

/// 仅沿用当前世界真实匹配的策略；目录被复用时保留旧历史，但不为新世界建立绑定。
fn current(vault: &Vault, game: &Path, job: &Job) -> Result<Vec<(Key, String)>> {
    let mut active = Vec::new();
    let _game = identify_directory(game)?;
    let saves = game.join("saves");
    let Some(_saves) = child(&saves, false)? else {
        return Ok(active);
    };
    for home in vault.worlds(job)? {
        job.check()?;
        let _home = identify_directory(&home)?;
        if !exists(&home.join("policy.json"), false)? {
            continue;
        }
        let key = Policy::read(&home)?.key;
        let Some(origin) = key.generation.as_deref() else { continue };
        let world = saves.join(&key.folder);
        let Some(handle) = child(&world, false)? else { continue };
        let physical = Key::generation(&world, &handle)?;
        if vault.bindings()?.original(&physical) == origin
            && exists(&world.join("level.dat"), false)?
            && metadata(&world)?.seed == key.seed
        {
            active.push((key, physical));
        }
    }
    Ok(active)
}

/// 调用方已在临时目录完成全量校验。只登记新目录身份，不修改游戏存档。
fn attach(bindings: &mut Bindings, saves: &Path, key: &Key) -> Result<()> {
    let original = key.generation.as_ref().context("世界缺少原备份批次。")?;
    let world = saves.join(&key.folder);
    let (directory, _) = identify_directory(&world)?;
    ensure!(metadata(&world)?.seed == key.seed, "重建后的世界与原存档不匹配。");
    let physical = Key::generation(&world, &directory)?;
    if &physical != original {
        bindings.origins.insert(physical, original.clone());
    }
    Ok(())
}

/// 整合包替换前，原树及暂存树已按文件清单核对。仅保留本轮的新旧身份，发布失败可原路回退。
pub(crate) fn upgrade(game: &Path, staged: &Path, job: &Job) -> Result<()> {
    let Some(vault) = Vault::open(game, false)? else { return Ok(()) };
    let active = current(&vault, game, job)?;
    if active.is_empty() {
        return Ok(());
    }
    let _game = identify_directory(staged)?;
    let saves = staged.join("saves");
    let _saves = identify_directory(&saves)?;
    let mut next = Bindings::default();
    for (key, physical) in active {
        job.check()?;
        if let Some(origin) = vault.bindings()?.origins.get(&physical) {
            next.origins.insert(physical, origin.clone());
        }
        attach(&mut next, &saves, &key)?;
    }
    next.publish(&vault, job)
}

fn stamp(directory: &fs::File, verified: &[u8; 32]) -> Result<String> {
    let mut hash = Sha256::new();
    Key::add_directory(&mut hash, directory)?;
    hash.update(verified);
    Ok(hex::encode(hash.finalize()))
}

/// 休眠时把已确认的策略编号与本次压缩包关联。原目录仍在时不改变任何生效中的授权。
pub(crate) fn suspend(game: &Path, archive: &Path, verified: &[u8; 32], job: &Job) -> Result<()> {
    let Some(vault) = Vault::open(game, false)? else { return Ok(()) };
    let active = current(&vault, game, job)?;
    if active.is_empty() {
        return Ok(());
    }
    let pending = Suspended {
        archive: stamp(&identify_directory(archive)?.0, verified)?,
        policies: active.iter().map(|(key, _)| key.id()).collect::<Result<_>>()?,
    };
    let next = Bindings { origins: vault.bindings()?.origins.clone(), suspended: Some(pending) };
    next.publish(&vault, job)
}

/// 只在完整解压、复读校验并发布之后衔接。写入失败保留休眠包，下一次可验证两份内容后重试。
pub(crate) fn resume(game: &Path, archive: &fs::File, verified: &[u8; 32], job: &Job) -> Result<()> {
    let Some(vault) = Vault::open(game, false)? else { return Ok(()) };
    let Some(pending) = &vault.bindings()?.suspended else { return Ok(()) };
    if pending.archive != stamp(archive, verified)? {
        return Ok(());
    }
    let _game = identify_directory(game)?;
    let saves = game.join("saves");
    let _saves = identify_directory(&saves)?;
    let mut next = Bindings::default();
    for id in &pending.policies {
        job.check()?;
        let home = vault.root.join(id);
        let _home = identify_directory(&home)?;
        let policy = Policy::read(&home)?;
        attach(&mut next, &saves, &policy.key)?;
    }
    next.publish(&vault, job)
}

#[test]
fn verified_rebuild_retains_world_policy() -> Result<()> {
    use crate::library::{Library, component_index, hibernate, stage_mmc};
    // 只在临时实例中替换目录，两个版本与一次真实压缩解压共用同一个备份库。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let instance = root.join("instances/demo");
    let game = instance.join(".minecraft");
    let world = game.join("saves/One");
    let staged = root.join("checked");
    let job = || Job::new(&egui::Context::default(), "核对时间线衔接");
    let level = b"\x0a\0\0\x0a\0\x04Data\x04\0\x0aRandomSeed\0\0\0\0\0\0\0\x07\0\0";
    for location in [&game, &staged] {
        let target = location.join("saves/One");
        fs::create_dir_all(target.join("region"))?;
        fs::write(target.join("level.dat"), level)?;
        fs::write(target.join("region/data"), vec![1_u8; 32 * 1024])?;
    }
    let item = stage_mmc(&instance, "demo", &component_index("1.21.1", "", "")?)?;
    let vault = Vault::open(&game, true)?.unwrap();
    let mut policy = Policy::new(Key {
        folder: "One".into(),
        seed: Some(7),
        generation: Some(Key::generation(&world, &identify_directory(&world)?.0)?),
    });
    policy.auto = true;
    let home = vault.root.join(policy.key.id()?);
    fs::create_dir(&home)?;
    policy.save(&home)?;
    drop(vault);

    // 受控重建保留时间线；再经过一次休眠唤醒，仍只向原库追加变化的时间点。
    upgrade(&game, &staged, &job())?;
    fs::rename(&game, root.join("previous"))?;
    fs::rename(&staged, &game)?;
    auto_backup(&game, &job())?;
    assert_eq!(manifests(&home, &job())?.len(), 1);
    let mut library = Library::open(root.to_owned())?;
    hibernate::change(root, &item, &job())?;
    library.scan()?;
    hibernate::change(root, library.instance("demo").unwrap(), &job())?;
    fs::write(world.join("region/data"), b"changed")?;
    auto_backup(&game, &job())?;
    assert_eq!(manifests(&home, &job())?.len(), 2);

    // 外部替换没有完成交接，绝不因同名同种子就复用此前的自动备份权限。
    fs::rename(&world, root.join("detached"))?;
    fs::create_dir_all(world.join("region"))?;
    fs::write(world.join("level.dat"), level)?;
    auto_backup(&game, &job())?;
    assert_eq!(manifests(&home, &job())?.len(), 2);

    // 批次标识损坏时不能继续清理，但原有清单和数据块仍然支持独立恢复。
    fs::write(home.parent().unwrap().join(FILE), b"broken")?;
    let vault = Vault::open(&game, false)?.unwrap();
    assert!(vault.bindings().is_err());
    let destination = root.join("recovered");
    fs::create_dir(&destination)?;
    vault.restore(&policy.key, &manifests(&home, &job())?[0], &destination, &job())?;
    assert_eq!(fs::read(destination.join("level.dat"))?, level);
    Ok(())
}
