//! 只从同一身份的受管快照回退游戏环境。白名单以外的文件始终来自当前目录，而不是旧快照。
use super::*;

/// 只切换游戏组件、模组和模组配置。游戏选项、实例名、启动偏好、游玩记录及个人目录不在范围内。
fn selected(path: &str, folder: &str) -> bool {
    if upgrade::managed_file(path) {
        return true;
    }
    // MMC 解析器只读取 patches 直属的 JSON，补丁目录内其他私人文件不参与回退。
    if let Some(name) = path.strip_prefix("patches/") {
        return !name.contains('/') && name.to_ascii_lowercase().ends_with(".json");
    }
    let Some((root, tail)) = path.split_once('/') else {
        return false;
    };
    root == folder
        && matches!(
            tail.split('/').next(),
            Some("mods" | "coremods" | "config" | "defaultconfigs")
        )
}

/// 只读运行时信息，不为从未启动过的快照下载游戏或加载器；有运行记录时则必须完整且匹配。
fn checked_instance(path: &Path, item: &Instance) -> Result<Instance> {
    let snapshot = Instance::load(path.to_owned())?;
    ensure!(
        snapshot.uuid == item.uuid
            && !snapshot.sleeping()
            && snapshot.game_folder == item.game_folder
            && directory(&snapshot.game_dir()),
        "快照身份、休眠状态或游戏目录布局与当前实例不符。"
    );
    if !snapshot.needs_preparation()? {
        snapshot.metadata()?;
    }
    Ok(snapshot)
}

/// 表内还可能登记当前资源包和光影包。以真实文件名区分模组行，不整体替换共享的来源表。
fn sources(
    source: &Path,
    stage: &Path,
    archived: &Tree,
    expected: &mut Tree,
    job: &Job,
) -> Result<()> {
    for file in ["modrinth.json", "curseforge.json"] {
        job.check()?;
        if !archived.contains_key(file) && !expected.contains_key(file) {
            continue;
        }
        // 同一份清单的身份和内容必须同时匹配。未知分类的当前记录原样保留，不能让旧项目抢占。
        let read = |root: &Path, tree: &Tree| -> Result<BTreeMap<String, Value>> {
            let Some(digest) = tree.get(file) else {
                return Ok(BTreeMap::new());
            };
            let bytes = io::read_limited(&game::checked_path(root, file, false)?, io::MAX_CONFIG)?;
            ensure!(
                hex::encode(Sha256::digest(&bytes)) == *digest,
                "模组安装记录已改变。"
            );
            Ok(serde_json::from_slice(&bytes)?)
        };
        let is_mod = |row: &Value| {
            row["file"]
                .as_str()
                .and_then(packs::managed::jar_name)
                .is_some()
        };
        let mut rows = read(stage, expected)?;
        let original = read(source, archived)?;
        if !rows.values().any(is_mod) && !original.values().any(is_mod) {
            // 两边都只有资源记录时，连当前文件的字段顺序和缩进也保持原样。
            continue;
        }
        rows.retain(|_, row| !is_mod(row));
        for (project, row) in original {
            job.check()?;
            if is_mod(&row) {
                ensure!(
                    rows.insert(project, row).is_none(),
                    "模组与当前资源记录的项目编号冲突。"
                );
            }
        }
        if rows.is_empty() && !expected.contains_key(file) {
            continue;
        }
        // 新来源表也要参与最终整树比对。所有写入均限于当前任务独占的空白暂存区。
        let bytes = serde_json::to_vec(&rows)?;
        ensure!(
            bytes.len() as u64 <= io::MAX_CONFIG,
            "合并后的模组安装记录过大。"
        );
        io::space::require(stage, bytes.len() as u64)?;
        io::write_atomic(&game::checked_path(stage, file, false)?, &bytes)?;
        expected.insert(file.into(), hex::encode(Sha256::digest(&bytes)));
    }
    Ok(())
}

pub(crate) fn restore_environment(
    root: &Path,
    item: &Instance,
    entry: &Entry,
    job: &Job,
) -> Result<()> {
    job.check()?;
    verify(root, item)?;
    ensure!(
        !item.sleeping() && entry.uuid.as_ref() == Some(&item.uuid) && !entry.external,
        "只能使用当前实例的受管完整快照回退环境。"
    );
    // 禁止通过手动选择的外部目录绕过历史区约束，整个事务期间阻止保留策略回收源快照。
    let _busy = space::restoring(entry)?;
    let _home = space::home_guard(root, entry)?;
    let (_snapshot, manifest) = space::recheck(entry)?;
    let source = game::checked_path(&entry.path, "instance", true)?;
    let _payload = identify_directory(&source)?;
    // 即便未选中的旧存档损坏，也不能把残缺快照当作可信环境。遍历结果才是后续取件路径的来源。
    let archived = scan(&source, None, job)?;
    ensure!(
        archived == manifest.tree,
        "快照内容与清单不符，已停止回退。"
    );
    drop(manifest);
    let original = checked_instance(&source, item)?;
    let current_guard = item.cover_guard()?;
    let before = replacement::scan_live(item, job)?;
    ensure!(
        before.get(item.game_folder).is_some_and(String::is_empty),
        "当前游戏目录不存在。"
    );
    // 锁表属于玩家当前策略。即使旧快照没有锁，也不能移除、改名或替换现有锁定文件。
    for file in packs::managed::locked_files(&item.path)? {
        job.check()?;
        let path = format!("{}/mods/{file}", item.game_folder);
        ensure!(
            before.contains_key(&path) && archived.get(&path) == before.get(&path),
            "{}: {file}",
            phase(
                "回退会改变锁定模组，请先在模组管理中核对版本锁",
                "Rollback would change a locked mod. Check its version lock first"
            )
        );
    }
    let environment = |path: &str| selected(path, item.game_folder);
    let mut expected = Tree::new();
    for (from_snapshot, tree) in [(false, &before), (true, &archived)] {
        for (path, digest) in tree {
            job.check()?;
            // 避免在不同文件系统上对 Mods 和 mods 采用相反策略，遇到非标准拼写要求先核对。
            ensure!(
                environment(path) == environment(&packs::local_file_key(path)),
                "游戏环境路径大小写不明确：{path}。"
            );
            // 不能把玩家名为 config 的普通文件当成可替换目录，也不接管伪装成运行清单的同名目录。
            if environment(path) {
                if upgrade::managed_file(path) || path.starts_with("patches/") {
                    ensure!(!digest.is_empty(), "环境清单位置被目录占用：{path}。");
                } else if path.matches('/').count() == 1 {
                    ensure!(digest.is_empty(), "游戏环境目录被文件占用：{path}。");
                }
            }
            if environment(path) == from_snapshot {
                expected.insert(path.clone(), digest.clone());
            }
        }
    }
    // 快照首次带入 MMC 补丁时只需创建父目录，不引入旧目录中的其他文件。
    if expected.keys().any(|path| path.starts_with("patches/")) {
        expected.entry("patches".into()).or_default();
    }
    let parent = folders::parent(root, &item.path)?;
    let temp = Builder::new()
        .prefix(".ko-environment-")
        .tempdir_in(parent)?;
    let stage = temp.path().join("instance");
    fs::create_dir(&stage)?;
    materialize(
        &stage,
        &expected,
        |path| {
            if environment(path) {
                source.as_path()
            } else {
                item.path.as_path()
            }
        },
        job,
    )?;
    sources(&source, &stage, &archived, &mut expected, job)?;
    // 复核运行组件和整树摘要，防止正在写入的世界、临时文件或手工改动被旧快照覆盖。
    let target = checked_instance(&stage, item)?;
    ensure!(
        target.version == original.version
            && target.loader == original.loader
            && target.loader_version == original.loader_version
            && target.extra_lite == original.extra_lite,
        "回退后的游戏组件与快照不符。"
    );
    ensure!(scan(&stage, None, job)? == expected, "环境暂存内容已改变。");
    // 暂存件已经完整核对，释放两份无须再参与原件复核的大清单。
    drop(expected);
    drop(archived);
    space::recheck(entry)?;
    // 将本轮字节校验与原件身份绑定；发布时即使发现迟到的存档写入，也只能退回真实原目录。
    let live = Original::read(item, job)?;
    ensure!(live.tree == before, "回退期间当前实例已改变，请重试。");
    drop(before);
    // 存档只从当前目录逐字节复制，延续当前世界时间线。放开 Windows 目录句柄后交给原子替换事务。
    crate::settings::saves::continuity::upgrade(&item.game_dir(), &target.game_dir(), job)?;
    drop(current_guard);
    replace(root, item, &stage, live, "环境回退前", job)
}

#[test]
fn environment_rollback_preserves_player_files_and_can_undo() -> Result<()> {
    // 构造两个组件版本，回退时既要恢复缺失的旧模组，也要从活动环境中移出后来新增的模组。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let path = root.join("instances/Demo");
    let game = path.join(".minecraft");
    for folder in ["mods", "config", "saves/demo", "screenshots"] {
        fs::create_dir_all(game.join(folder))?;
    }
    let old = stage_mmc(
        &path,
        "Demo",
        &component_index("1.20.1", "fabric", "0.15.0")?,
    )?;
    let job = || Job::new(&egui::Context::default(), "环境回退");
    fs::write(game.join("mods/main.jar"), b"old")?;
    fs::write(game.join("config/a.toml"), b"old = true")?;
    fs::write(game.join("saves/demo/level.dat"), b"before")?;
    let snapshot = entry(&save(root, &old, None, &job())?)?;
    io::write_json(
        &path.join("mmc-pack.json"),
        &component_index("1.21.1", "", "")?,
    )?;
    fs::write(game.join("mods/main.jar"), b"new")?;
    fs::write(game.join("mods/added.jar"), b"added")?;
    fs::write(game.join("config/a.toml"), b"old = false")?;
    // 旧快照没有会话文件，当前世界已有。两次正常换目录都必须保留当前文件并能重新取得会话锁。
    let session = game.join("saves/demo/session.lock");
    fs::write(&session, b"current session")?;
    for personal in [
        ".minecraft/saves/demo/level.dat",
        ".minecraft/screenshots/a.png",
        GOOD_RUN,
    ] {
        fs::write(path.join(personal), b"current")?;
    }
    let current = Instance::load(path.clone())?;
    // 当前锁优先于快照。锁冲突不会发布临时实例，也不会生成可见的空快照。
    io::write_json(
        &path.join("mod-locks.json"),
        &json!({"main.jar":hex::encode(sha1::Sha1::digest(b"new"))}),
    )?;
    assert!(restore_environment(root, &current, &snapshot, &job()).is_err());
    io::write_json(&path.join("mod-locks.json"), &json!({}))?;
    restore_environment(root, &current, &snapshot, &job())?;
    let result = Instance::load(path.clone())?;
    assert_eq!(result.loader, "fabric");
    assert_eq!(fs::read(game.join("mods/main.jar"))?, b"old");
    assert!(!game.join("mods/added.jar").exists());
    assert_eq!(fs::read(game.join("config/a.toml"))?, b"old = true");
    assert_eq!(fs::read(&session)?, b"current session");
    for personal in [
        ".minecraft/saves/demo/level.dat",
        ".minecraft/screenshots/a.png",
        GOOD_RUN,
    ] {
        assert_eq!(fs::read(path.join(personal))?, b"current");
    }
    // 对自动保留的完整快照再次只回退环境，第二次操作也不能倒退这期间的游玩进度。
    fs::write(game.join("saves/demo/level.dat"), b"later")?;
    let undo = list(root, &result.id, &job())?
        .into_iter()
        .find(|row| row.path != snapshot.path)
        .context("未保留回退前的实例。")?;
    restore_environment(root, &result, &undo, &job())?;
    assert_eq!(fs::read(game.join("mods/added.jar"))?, b"added");
    assert_eq!(fs::read(game.join("saves/demo/level.dat"))?, b"later");
    assert_eq!(fs::read(&session)?, b"current session");
    // 即便损坏位置是无需回退的世界，也必须拒绝残缺快照，不能绕开完整性校验。
    fs::write(
        snapshot
            .path
            .join("instance/.minecraft/saves/demo/level.dat"),
        b"damaged",
    )?;
    let latest = Instance::load(path)?;
    assert!(restore_environment(root, &latest, &snapshot, &job()).is_err());
    assert_eq!(fs::read(game.join("saves/demo/level.dat"))?, b"later");
    Ok(())
}
