//! 实例修复只处理 MMC 已登记的加载器。验证通过的实例不联网、不探测 Java，也不改写加载器。

use super::{MAX_JSON, checked_path, field, launch::Parts, loader, prepare_loader, valid_id};
use crate::{
    io::{read_json, read_limited, write_json},
    job::Job,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::{Builder, TempDir};

/// 对原锁做一次快照。缺失可以重建，权限错误、链接和异常文件必须明确上报。
fn current_lock(game: &Path) -> Result<Option<Vec<u8>>> {
    let path = loader::config_path(game)?;
    if path.try_exists()? {
        Ok(Some(read_limited(&path, MAX_JSON)?))
    } else {
        Ok(None)
    }
}

/// 未发布的新锁持有本轮创建的 Forge 目录。取消、出错或实例失效时仅回收此目录。
pub struct LoaderRepair {
    game: PathBuf,
    previous: Option<Vec<u8>>,
    replacement: Value,
    runtime: Option<TempDir>,
}

impl LoaderRepair {
    /// 再次确认原锁没被其他程序修改。运行目录在调用方成功提交原版和加载器两份记录后才保留。
    pub fn publish(self, commit: impl FnOnce(&Path, &Value) -> Result<()>) -> Result<()> {
        ensure!(
            self.game.is_dir() && current_lock(&self.game)? == self.previous,
            "修复期间加载器记录或实例目录已变化，未替换现有配置。"
        );
        commit(&loader::config_path(&self.game)?, &self.replacement)?;
        if let Some(runtime) = self.runtime {
            // 旧目录可能仍被其他实例引用，不在修复过程中删除或覆盖。
            let _path = runtime.keep();
        }
        Ok(())
    }
}

/// 只信任从 MMC 组件取得的加载器标识和版本。Java 选择延后到确实需要运行补丁安装器时。
pub fn repair_loader(
    root: &Path,
    game_dir: &Path,
    metadata: &Value,
    loader: &str,
    loader_version: &str,
    select_java: impl FnOnce() -> Result<PathBuf>,
    job: &Job,
) -> Result<Option<LoaderRepair>> {
    job.check()?;
    let mc = field(metadata, "id")?;
    let instances = checked_path(root, "instances", true)?;
    let instance = game_dir.parent().context("无法定位修复目标。")?;
    ensure!(
        super::valid_version_id(mc)
            && instance.parent() == Some(instances.as_path())
            && instance.is_dir(),
        "修复目标不是有效的游戏实例。"
    );
    // 允许 .minecraft 缺失，由实例库在提交时重建。已有文件、目录联接和符号链接仍由路径检查拒绝。
    let previous = current_lock(game_dir)?;
    if loader.is_empty() {
        ensure!(
            loader_version.is_empty() && previous.is_none(),
            "原版实例存在未登记的加载器记录，未覆盖该文件。"
        );
        return Ok(None);
    }
    ensure!(
        matches!(
            loader,
            "fabric" | "quilt" | "forge" | "neoforge" | "liteloader"
        ) && valid_id(loader_version),
        "MMC 加载器信息无效，无法确定要修复的版本。"
    );
    job.progress("校验加载器配置", 0, 0);
    if let Some(bytes) = &previous {
        // 按启动时相同的规则验证全部 JAR 和参数。格式、摘要或版本异常可重装，磁盘错误不能绕过。
        let check = serde_json::from_slice(bytes)
            .map_err(anyhow::Error::from)
            .and_then(|lock| {
                loader::apply_locked(
                    root,
                    mc,
                    loader,
                    loader_version,
                    &lock,
                    &mut Parts::default(),
                    job,
                )
            });
        match check {
            Ok(()) => return Ok(None),
            Err(error) if job.cancelled() || error.is::<std::io::Error>() => return Err(error),
            Err(error) => eprintln!("加载器需要修复，{error:#}"),
        }
    }
    job.check()?;
    let java = if super::installer_needs_java(mc, loader) {
        Some(select_java()?)
    } else {
        None
    };
    job.check()?;
    // 安装器仅接触新建的暂存目录和已校验的原版清单，不访问存档、模组或实例内的用户文件。
    let stage = Builder::new()
        .prefix(".ko-repair-")
        .tempdir_in(&instances)?;
    let game = stage.path().join(".minecraft");
    fs::create_dir(&game)?;
    write_json(&stage.path().join("version.json"), metadata)?;
    let runtime = prepare_loader(
        root,
        &game,
        mc,
        loader,
        loader_version,
        java.as_deref(),
        job,
    )?;
    job.check()?;
    let replacement = read_json(&loader::config_path(&game)?)?;
    ensure!(
        replacement["minecraft"] == mc
            && replacement["loader"] == loader
            && replacement["version"] == loader_version,
        "修复生成的加载器与 MMC 组件不匹配。"
    );
    Ok(Some(LoaderRepair {
        game: game_dir.to_owned(),
        previous,
        replacement,
        runtime,
    }))
}
