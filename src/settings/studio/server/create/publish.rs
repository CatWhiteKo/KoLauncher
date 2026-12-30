//! 所有写入发生在用户所选父目录下的新暂存目录，原实例与本地模板只读。
use super::*;
use sha1::{Digest, Sha1};

pub(super) fn title(item: &Instance, world: Option<&world::Selection>) -> String {
    // 预览和发布使用同一名称来源；实际目录仍交由 ServerDestination 清洗和避让。
    let name = world.map_or_else(|| item.label(), |selection| selection.source.title.as_str());
    format!("{name} Server")
}

pub(in crate::settings::studio::server) fn destination(lib: &Library, parent: PathBuf) -> library::servers::ServerDestination {
    // Forge 的参数文件在 libraries 深处。只解析入口结构，不用 validate 探测可能已搬走的旧目录。
    let folders = lib
        .servers()
        .iter()
        .filter_map(|server| server_root(&server.entry).ok());
    library::servers::ServerDestination::new(parent, folders)
}

#[cfg(test)]
#[test]
fn server_regression_reserve_offline_forge() -> Result<()> {
    // 离线记录只写进临时库，不创建旧服目录。另一个磁盘占位模拟预览后才出现的同名文件夹。
    let temporary = tempfile::tempdir()?;
    let root = temporary.path();
    let mut lib = Library::open_portable(root)?;
    let args = if cfg!(windows) {
        "win_args.txt"
    } else {
        "unix_args.txt"
    };
    let relative = Path::new("libraries/net/minecraftforge/forge/1.20.1-47.2.0").join(args);
    let old = root.join("demo Server").join(&relative);
    lib.add_server(old.clone(), Some(root.join("old-java")), "旧服", true)?;
    let target = destination(&lib, root.to_owned());
    let preview = target.available("demo Server")?;
    assert_eq!(preview, root.join("demo Server (2)"));
    fs::create_dir(preview)?;
    let stage = tempfile::tempdir_in(root)?;
    let job = Job::new(&Context::default(), "发布新服");
    let published = target.publish(stage.path(), "demo Server", &job)?;
    let _ = stage.keep();
    assert_eq!(published, root.join("demo Server (3)"));
    // 新服必须独立绑定安装时的 Java；随后重复导入旧入口仍只能恢复旧记录。
    lib.add_server(
        published.join(relative),
        Some(root.join("new-java")),
        "新服",
        true,
    )?;
    assert_eq!(lib.servers().len(), 2);
    assert_eq!(lib.selected_server().unwrap().java, Some(root.join("new-java")));
    lib.add_server(old, None, "重复导入", true)?;
    let restored = lib.selected_server().unwrap();
    assert_eq!(restored.name, "旧服");
    assert_eq!(restored.java, Some(root.join("old-java")));
    Ok(())
}

/// 源文件必须是普通本地文件，目标永远只允许新建。复制过程中再次计算审核时的内容摘要。
pub(super) fn copy(
    source: &Path,
    stage: &Path,
    relative: &str,
    expected: Option<&review::Entry>,
    job: &Job,
) -> Result<()> {
    job.check()?;
    ensure!(packs::safe_relative(relative), "服务端文件路径无效。");
    let target = game::checked_path(stage, relative, false)?;
    let mut input = packs::open_local(source)?;
    let meta = input.metadata()?;
    ensure!(
        expected.is_none_or(|entry| entry.bytes == meta.len()),
        "{relative} 已变化，请重新扫描。"
    );
    fs::create_dir_all(target.parent().context("无法定位服务端子目录。")?)?;
    let mut output = File::create_new(&target)
        .with_context(|| format!("无法新建 {relative}，请检查同名文件与磁盘空间。"))?;
    let mut buffer = [0u8; 65536];
    let mut hash = Sha1::new();
    let mut done = 0u64;
    loop {
        job.check()?;
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        done += count as u64;
        ensure!(done <= meta.len(), "{relative} 在复制过程中发生变化。");
        if expected.is_some() {
            hash.update(&buffer[..count]);
        }
        output.write_all(&buffer[..count])?;
    }
    ensure!(
        done == meta.len()
            && meta.modified()? == input.metadata()?.modified()?
            && expected.is_none_or(|entry| hex::encode(hash.finalize()) == entry.sha1),
        "{relative} 与预览内容不一致，请重新扫描。"
    );
    output.sync_all()?;
    Ok(())
}

pub(super) fn create(
    root: &Path,
    item: &Instance,
    core: &Core,
    destination: &library::servers::ServerDestination,
    selection: review::Selection,
    world: Option<&world::Selection>,
    resolve: impl FnOnce(&serde_json::Value, &Job) -> Result<crate::java::Runtime>,
    job: &Job,
) -> Result<Created> {
    job.check()?;
    let _instance = item.cover_guard()?;
    item.check_repair_target(root)?;
    // 页面停留期间也可能有外部修改。先核对所有启用项，避免下载或运行安装器后才发现过期。
    selection.verify(root, item, job)?;
    // 安装器可能需要联网和等待 Java 补选，先排除已经移走、打开或被替换的世界。
    if let Some(world) = world {
        world.preflight(item, job)?;
    }
    let target = &destination.parent;
    packs::check_local(target)?;
    let _parents = library::history::guard_backup_destination(target)?;
    let identity = identify_directory(target)?.1;
    // 不在任意受管实例中创建服务端，也不向已选模板树内递归写入。
    let canonical = target.canonicalize()?;
    for folder in library::folders::roots(root) {
        if folder.try_exists()? {
            ensure!(
                !canonical.starts_with(folder.canonicalize()?),
                "请在实例库外选择服务端位置。"
            );
        }
    }
    if let Core::Template(path) = core {
        let folder = path.parent().context("模板缺少根目录。")?;
        ensure!(
            !canonical.starts_with(folder.canonicalize()?),
            "服务端位置不能在模板目录内。"
        );
    }
    let stage = tree::stage(target, ".kolauncher-server-")?;
    let stage_id = identify_directory(stage.path())?.1;
    // 在空白暂存目录完成官方安装，再复制实例文件。安装器看不到待发布的模组和私人配置。
    let mut runtime = None;
    let entry = match core {
        Core::Official if forge(item) => {
            let (entry, java) = game::install_forge_server(
                root,
                stage.path(),
                &item.version,
                &item.loader,
                &item.loader_version,
                resolve,
                job,
            )?;
            runtime = Some(java);
            entry
        }
        Core::Official => online::download(item, stage.path(), job)?,
        Core::Jar(path) => template::jar(path, false, stage.path(), job)?,
        Core::Template(path) => template::jar(path, true, stage.path(), job)?,
    };
    // 验证最终要交还的启动文件。任何失败都会阻止发布，已有目录完全不受影响。
    if entry.to_ascii_lowercase().ends_with(".jar") {
        template::validate_jar(stage.path(), &entry, item)?;
    }
    // 正式发布前必须可以通过控制台的入口校验，尤其不能把运行库目录误作备份根目录。
    ensure!(
        validate(&stage.path().join(&entry))? == stage.path(),
        "服务端启动目录不匹配。"
    );
    let entries = &selection.entries;
    let total = entries
        .iter()
        .try_fold(0u64, |n, e| n.checked_add(e.bytes))
        .context("待复制内容体积异常。")?;
    io::space::require(stage.path(), total)?;
    let game = item.game_dir();
    for (index, file) in entries.iter().enumerate() {
        job.progress(
            t("复制已选文件", "Copying reviewed files"),
            index,
            entries.len(),
        );
        let path = game::checked_path(&game, &file.relative, false)?;
        copy(&path, stage.path(), &file.relative, Some(file), job)?;
    }
    // 安装器退出后才把世界放进暂存树，不把玩家数据暴露给安装器，也不允许模板覆盖世界。
    let mounted = world.map(|world| world.stage(item, stage.path(), job)).transpose()?;
    // 发布前重新核实实例、父目录和暂存目录的身份。项目共用发布函数内部调用 job.commit。
    job.check()?;
    item.check_repair_target(root)?;
    // 核心安装可能耗时很长，复制校验只覆盖已选文件，发布前还须防止漏掉新启用的模组。
    selection.verify(root, item, job)?;
    if let Some(mounted) = &mounted {
        mounted.verify(job)?;
        ensure!(item.read_target(root)? == *item, "开服源实例已变化。");
        // 核心或模板不得抢先代用户处理 EULA，也不能在复制期间把世界改指别处。
        ensure!(
            !saves::exists(&stage.path().join("eula.txt"), false)?
                && editor::world_name(stage.path())?.as_deref() == Some("world"),
            "新服的世界配置或 EULA 已在外部变更，未发布。"
        );
    }
    ensure!(
        identify_directory(target)?.1 == identity
            && identify_directory(stage.path())?.1 == stage_id,
        "服务端暂存位置已改变。"
    );
    let folder = destination.publish(stage.path(), &title(item, world), job)?;
    // 目录已经改名，不让临时目录析构继续操作原路径。
    let _ = stage.keep();
    Ok(Created {
        entry: folder.join(entry),
        runtime,
    })
}
