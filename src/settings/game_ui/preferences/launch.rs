//! 准备阶段只保存本次差异。拿到进程创建的提交权后才发布，失败时只撤回自己写入的文件。
use super::{Profile, merge, options_path, supports_chords};
use crate::{
    io,
    library::{DirectoryId, Instance, identify_directory},
    packs::open_local,
    settings::publication::Publication,
};
use anyhow::{Context as _, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

/// 同名、等长甚至内容相同的替换文件也不能接管；物理编号只在本轮启动内比较。
#[derive(PartialEq, Eq)]
pub(in crate::settings) struct Snapshot {
    identity: (u64, u128),
    modified: SystemTime,
    pub(in crate::settings) bytes: Vec<u8>,
}

/// 预览跨帧只需要本机文件身份和原文指纹，不把服务器地址、聊天设置等原文带入键位表。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::settings) struct OptionsVersion {
    identity: (u64, u128),
    modified: SystemTime,
    digest: [u8; 32],
}

impl Snapshot {
    pub(in crate::settings) fn version(&self) -> OptionsVersion {
        OptionsVersion {
            identity: self.identity,
            modified: self.modified,
            digest: Sha256::digest(&self.bytes).into(),
        }
    }

    pub(in crate::settings) fn read(path: &Path) -> Result<Option<Self>> {
        // 只有真正不存在才允许新建；复用本地文件校验，拒绝链接、设备及被替换的路径。
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            result => result.context("无法检查 options.txt。")?,
        };
        let file = open_local(path).context("无法安全读取 options.txt。")?;
        let identity = io::physical::file_id(&file).context("无法核对 options.txt 文件身份。")?;
        ensure!(identity.1 != 0, "无法确认 options.txt 的物理文件编号。");
        let metadata = file.metadata()?;
        let modified = metadata.modified()?;
        ensure!(
            metadata.len() <= io::MAX_CONFIG,
            "options.txt 超过大小上限。"
        );
        // 从已核对的句柄限量读取，不因文件在读取中增长而分配无界内存。
        let mut bytes = Vec::new();
        (&file).take(io::MAX_CONFIG + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 == metadata.len() && file.metadata()?.modified()? == modified,
            "读取期间 options.txt 已在外部变化，请重试。"
        );
        Ok(Some(Self {
            identity,
            modified,
            bytes,
        }))
    }

    fn verify(path: &Path, expected: Option<&Self>) -> Result<()> {
        // 同时比较存在状态、文件身份、修改时间和全部原文，不能把空文件视为文件不存在。
        ensure!(
            Self::read(path)?.as_ref() == expected,
            "options.txt 已被外部修改、替换或移走，未覆盖外部更改。"
        );
        Ok(())
    }
}

struct Change<'a> {
    root: &'a Path,
    instance: &'a Instance,
    directory: DirectoryId,
    path: PathBuf,
    before: Option<Snapshot>,
    output: String,
}

/// 没有选中的字段或合并结果与原文相同时，不创建暂存目录，也不改动原文件时间。
pub(crate) struct GamePreferences<'a>(Option<Change<'a>>);

impl<'a> GamePreferences<'a> {
    pub(crate) fn prepare(root: &'a Path, instance: &'a Instance, profile: &Profile) -> Result<Self> {
        // 启动前命令已经完成，用点击时确认的字段和脚本执行后的原文计算这次差异。
        if profile.enabled != Some(true) || !profile.fields.values().any(|entry| entry.enabled) {
            return Ok(Self(None));
        }
        let path = options_path(root, instance)?;
        let (_guard, directory) = identify_directory(&instance.game_dir())?;
        let before = Snapshot::read(&path)?;
        let bytes = before
            .as_ref()
            .map_or(&[][..], |original| original.bytes.as_slice());
        let text = std::str::from_utf8(bytes)
            .context("options.txt 不是有效的 UTF-8 文本，未修改原文件。")?;
        let Some(output) = merge(text, profile, supports_chords(instance)) else {
            return Ok(Self(None));
        };
        ensure!(
            output.len() as u64 <= io::MAX_CONFIG,
            "合并后 options.txt 过大，未修改原文件。"
        );
        Ok(Self(Some(Change {
            root,
            instance,
            directory,
            path,
            before,
            output,
        })))
    }

    /// 仅由最终提交后的进程创建入口调用。闭包返回成功就交付给游戏，不等待游戏退出。
    pub(crate) fn with_spawn<Process>(
        self,
        spawn: impl FnOnce() -> Result<Process>,
    ) -> Result<Process> {
        let Some(change) = self.0 else {
            return spawn();
        };
        let game = change.instance.game_dir();
        // 启动前脚本可能替换整个实例或游戏目录。持有目录句柄直至进程创建或回退完成。
        let _instance = change.instance.cover_guard()?;
        let (_game, directory) = identify_directory(&game)?;
        ensure!(
            directory == change.directory,
            "游戏目录已变化，未写入 options.txt。"
        );
        let check_target = || -> Result<()> {
            ensure!(
                options_path(change.root, change.instance)? == change.path
                    && identify_directory(&game)?.1 == change.directory,
                "游戏设置目标已变化，已停止写入 options.txt。"
            );
            Ok(())
        };
        Snapshot::publish(&change.path, change.before.as_ref(), change.output, check_target, spawn)
    }
}

impl Snapshot {
    /// 两个入口都必须提供自己的目标复核。只有启动入口持有进程创建闭包，排序只提交已预览的原文差异。
    pub(in crate::settings) fn publish<Output>(
        path: &Path,
        before: Option<&Self>,
        output: String,
        check_target: impl Fn() -> Result<()>,
        finish: impl FnOnce() -> Result<Output>,
    ) -> Result<Output> {
        check_target()?;
        let game = path.parent().context("无法定位 options.txt 的目录。")?;
        ensure!(path == game.join("options.txt") && output.len() as u64 <= io::MAX_CONFIG,
            "游戏选项目标或内容大小无效。");
        // 新文件先在同盘独占目录写完并关闭，取得发布前的物理编号；原件留作进程创建失败时恢复。
        let stage = tempfile::Builder::new()
            .prefix(".ko-options-")
            .tempdir_in(game)
            .context("无法创建 options.txt 的临时目录。")?;
        let _stage = identify_directory(stage.path())?;
        let next = stage.path().join("next");
        io::write_atomic(&next, output.as_bytes()).context("无法暂存游戏内偏好。")?;
        let written = Snapshot::read(&next)?.context("暂存的游戏内偏好已丢失。")?;
        ensure!(
            written.bytes == output.as_bytes(),
            "暂存的游戏内偏好已被修改。"
        );
        // 后续只需要已核对身份的文件快照，不在启动期间重复持有合并文本。
        drop(output);

        // 已有文件用同卷交换保留原件，不存在时只允许独占新增。前后都核验文件身份和原文。
        check_target()?;
        Snapshot::verify(path, before)?;
        let mut publication = Publication::new(path, &next);
        let result = (|| {
            publication.apply(before.is_some()).context("无法发布 options.txt。")?;
            if let Some(original) = publication.original() {
                Snapshot::verify(original, before)?;
            }
            check_target()?;
            Snapshot::verify(path, Some(&written))?;
            finish()
        })();
        let Err(error) = result else {
            return result;
        };

        // 进程创建或调序提交失败，只撤回本轮发布的那一份文件；并发出现的外部内容不参与回退。
        let restore = check_target().and_then(|()| {
            publication.restore(
                |original| Snapshot::verify(original, before),
                |staged| Snapshot::verify(staged, Some(&written)),
            )
        });
        if let Err(reason) = restore {
            // 回退受阻时不能让暂存目录自动清理原件；同时保留进程错误和可人工恢复的位置。
            let recovery = stage.keep();
            return Err(error).context(format!(
                "未能安全恢复 options.txt，未覆盖外部文件。{reason:#} 暂存目录：{}。",
                recovery.display()
            ));
        }
        Err(error)
    }
}
