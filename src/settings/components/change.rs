//! 原地切换组件。安装器只接触暂存目录，实例中的配置文件等新组件就绪后再发布。
use crate::{
    game::{self, LoaderSelection},
    io,
    job::Job,
    library::{self, Instance},
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{fs, path::Path};

/// 逐字节保留用户原始清单。替换的是版本、加载器和 MMC 索引，实例名与游戏目录保持原状。
#[derive(PartialEq)]
struct Files {
    vanilla: Vec<u8>,
    loader: Option<Vec<u8>>,
    pack: Vec<u8>,
}

impl Files {
    fn read(dir: &Path) -> Result<Self> {
        let loader = dir.join("loader.json");
        let lock = match fs::symlink_metadata(&loader) {
            Ok(_) => Some(io::read_limited(&loader, io::MAX_CONFIG)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            vanilla: io::read_limited(&dir.join("version.json"), io::MAX_CONFIG)?,
            loader: lock,
            pack: io::read_limited(&dir.join("mmc-pack.json"), io::MAX_CONFIG)?,
        })
    }

    /// 备份保持原文件名，独立放在实例下的唯一目录，便于外部手动核对。禁止通过链接写入。
    fn backup(&self, dir: &Path) -> Result<std::path::PathBuf> {
        let archives = dir.join("component-backups");
        match fs::create_dir(&archives) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
        let _guard = library::identify_directory(&archives)?;
        let archive = tempfile::Builder::new()
            .prefix("previous-")
            .tempdir_in(&archives)?;
        io::write_atomic(&archive.path().join("version.json"), &self.vanilla)?;
        if let Some(lock) = &self.loader {
            io::write_atomic(&archive.path().join("loader.json"), lock)?;
        }
        io::write_atomic(&archive.path().join("mmc-pack.json"), &self.pack)?;
        Ok(archive.keep())
    }

    /// 最后发布 MMC 文件作为切换完成的标志。任何一步失败只撤回本轮已完成的操作。
    fn replace(&self, dir: &Path, stage: &Path, next: &Files) -> Result<()> {
        let vanilla = dir.join("version.json");
        let lock = dir.join("loader.json");
        let retired = stage.join("previous-loader.json");
        let mut changed_version = false;
        let mut changed_lock = false;
        let result = (|| -> Result<()> {
            io::write_atomic(&vanilla, &next.vanilla)?;
            changed_version = true;
            match (&self.loader, &next.loader) {
                // 从原版添加时使用不覆盖的同盘改名，不能覆盖第三方刚写入的加载器锁。
                (None, Some(_)) => io::move_directory(&stage.join("loader.json"), &lock)?,
                (Some(_), Some(bytes)) => io::write_atomic(&lock, bytes)?,
                // 改成原版时原锁已经备份，先保留一份暂存副本以备回退。
                (Some(_), None) => io::move_directory(&lock, &retired)?,
                (None, None) => (),
            }
            changed_lock = true;
            io::write_atomic(&dir.join("mmc-pack.json"), &next.pack)
        })();
        if result.is_err() {
            // 即使恢复其中一项失败也必须尝试另一项，错误提示由上层附带原始备份路径。
            let restore_lock = if changed_lock {
                match (&self.loader, &next.loader) {
                    (None, Some(_)) => io::move_directory(&lock, &stage.join("loader.json")),
                    (Some(bytes), Some(_)) => io::write_atomic(&lock, bytes),
                    (Some(_), None) => io::move_directory(&retired, &lock),
                    (None, None) => Ok(()),
                }
            } else {
                Ok(())
            };
            if changed_version {
                io::write_atomic(&vanilla, &self.vanilla).context("未能恢复原版清单。")?;
            }
            restore_lock.context("未能恢复加载器清单。")?;
        }
        result
    }
}

/// 调用方已从官方清单重新校验并安装原版。加载器与新建实例共享下载、安装和校验流程。
pub(crate) fn publish_change(
    root: &Path,
    version: &Value,
    item: &Instance,
    loader: Option<&LoaderSelection>,
    java: Option<&crate::java::Runtime>,
    job: &Job,
) -> Result<String> {
    job.check()?;
    let mc = version["id"].as_str().context("新版本缺少标识。")?;
    let _guard = item.cover_guard()?;
    item.check_repair_target(root)?;
    item.metadata()
        .context("现有组件记录损坏，请先修复实例。")?;
    let before = Files::read(&item.path)?;

    // 暂存区没有 instance.cfg，后台扫描不会把它视为新实例。新旧 Forge 目录相互独立。
    let staging = tempfile::Builder::new()
        .prefix(".ko-components-")
        .tempdir_in(library::folders::parent(root, &item.path)?)?;
    let stage = staging.path();
    let game = stage.join(".minecraft");
    fs::create_dir(&game)?;
    io::write_json(&stage.join("version.json"), version)?;
    let runtime = if let Some(chosen) = loader {
        ensure!(!chosen.version.is_empty(), "请选择具体的加载器版本。");
        let runtime = game::prepare_loader(
            root,
            &game,
            mc,
            chosen.kind.id(),
            &chosen.version,
            java,
            job,
        )?;
        let lock = io::read_json(&stage.join("loader.json"))?;
        ensure!(
            lock["minecraft"] == mc
                && lock["loader"] == chosen.kind.id()
                && lock["version"] == chosen.version,
            "安装结果与选定的版本不一致。"
        );
        runtime
    } else {
        None
    };
    job.check()?;
    library::stage_components(stage, mc)?;
    let mut next = Files::read(stage)?;
    // 按 UID 合并本轮生成的组件，保留其他启动器的扩展字段和已禁用组件。
    let document = crate::mmc::pack::update(
        serde_json::from_slice(&before.pack)?,
        &serde_json::from_slice(&next.pack)?,
    )?;
    next.pack = serde_json::to_vec(&document)?;
    ensure!(
        next.pack.len() as u64 <= io::MAX_CONFIG,
        "组件记录超过大小限制。"
    );

    let optifine = game::optifine::prepare(stage, mc, loader, job)?;
    // 重新核对目录身份与所有旧文件，安装期间若有外部编辑则放弃本次提交。
    let _guard_again = item.cover_guard()?;
    item.check_repair_target(root)?;
    ensure!(
        Files::read(&item.path)? == before,
        "下载期间实例组件发生变化，请重新选择。"
    );
    job.commit()?;
    job.progress("备份并切换组件", 0, 0);
    let backup = before
        .backup(&item.path)
        .context("无法备份现有组件，未切换版本。")?;
    game::optifine::publish(optifine, &item.game_dir(), || {
        before
            .replace(&item.path, stage, &next)
            .with_context(|| format!("切换组件失败，原清单位于 {}。", backup.display()))
    })?;
    if let Some(runtime) = runtime {
        // 仅当 MMC 已成功切换，才将这次生成的 Forge 运行目录交给实例长期使用。
        let _path = runtime.keep();
    }
    Ok(item.id.clone())
}

#[cfg(test)]
#[test]
fn version_switch_keeps_world_and_rolls_back() -> Result<()> {
    use serde_json::json;
    // 用临时实例模拟从模组客户端退回纯原版。不会下载游戏或触碰现有用户目录。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let dir = root.join("instances/demo");
    let world = dir.join(".minecraft/saves/world/level.dat");
    fs::create_dir_all(world.parent().unwrap())?;
    fs::write(&world, b"world")?;
    io::write_json(&dir.join("version.json"), &json!({"id":"1.21"}))?;
    io::write_json(
        &dir.join("loader.json"),
        &json!({
            "minecraft":"1.21", "loader":"fabric", "version":"0.16.0"
        }),
    )?;
    library::stage_instance(&dir, "demo", "1.21")?;
    let before = Files::read(&dir)?;
    let library = library::Library::open(root.to_owned())?;
    let item = library.instance("demo").unwrap();
    let job = Job::new(&egui::Context::default(), "切换组件");
    publish_change(root, &json!({"id":"1.21.1"}), item, None, None, &job)?;
    let changed = Files::read(&dir)?;
    assert!(changed.loader.is_none());
    assert_eq!(
        serde_json::from_slice::<Value>(&changed.pack)?["components"][0]["version"],
        "1.21.1"
    );
    assert_eq!(fs::read(&world)?, b"world");
    let backup = fs::read_dir(dir.join("component-backups"))?
        .next()
        .unwrap()?
        .path();
    assert!(Files::read(&backup)? == before);

    // 通过占用 MMC 文件位置模拟最后一步失败，两份已切换的清单都必须恢复。
    let occupied = root.join("occupied");
    fs::create_dir_all(occupied.join("mmc-pack.json"))?;
    io::write_atomic(&occupied.join("version.json"), &before.vanilla)?;
    io::write_atomic(
        &occupied.join("loader.json"),
        before.loader.as_ref().unwrap(),
    )?;
    assert!(before.replace(&occupied, root, &changed).is_err());
    assert_eq!(fs::read(occupied.join("version.json"))?, before.vanilla);
    assert_eq!(
        fs::read(occupied.join("loader.json"))?,
        before.loader.unwrap()
    );
    Ok(())
}
