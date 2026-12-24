//! 所有写入发生在用户所选父目录下的新暂存目录，原实例与本地模板只读。
use super::*;
use sha1::{Digest, Sha1};

pub(super) fn title(item: &Instance) -> String {
    format!("{} Server", item.label())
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
    target: &Path,
    entries: Vec<review::Entry>,
    resolve: impl FnOnce(&serde_json::Value, &Job) -> Result<crate::java::Runtime>,
    job: &Job,
) -> Result<Created> {
    job.check()?;
    let _instance = item.cover_guard()?;
    item.check_repair_target(root)?;
    packs::check_local(target)?;
    let (_parent, identity) = identify_directory(target)?;
    // 不在任意受管实例中创建服务端，也不向已选模板树内递归写入。
    let destination = target.canonicalize()?;
    for folder in library::folders::roots(root) {
        if folder.try_exists()? {
            ensure!(
                !destination.starts_with(folder.canonicalize()?),
                "请在实例库外选择服务端位置。"
            );
        }
    }
    if let Core::Template(path) = core {
        let folder = path.parent().context("模板缺少根目录。")?;
        ensure!(
            !destination.starts_with(folder.canonicalize()?),
            "服务端位置不能在模板目录内。"
        );
    }
    let stage = tempfile::Builder::new()
        .prefix(".kolauncher-server-")
        .tempdir_in(target)?;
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
    // 发布前重新核实实例、父目录和暂存目录的身份。项目共用发布函数内部调用 job.commit。
    job.check()?;
    item.check_repair_target(root)?;
    ensure!(
        identify_directory(target)?.1 == identity
            && identify_directory(stage.path())?.1 == stage_id,
        "服务端暂存位置已改变。"
    );
    let name = library::publish_directory(target, stage.path(), &title(item), job)?;
    // 目录已经改名，不让临时目录析构继续操作原路径。
    let _ = stage.keep();
    Ok(Created {
        entry: target.join(name).join(entry),
        runtime,
    })
}
