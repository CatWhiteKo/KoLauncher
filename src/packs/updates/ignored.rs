//! 单个版本的忽略记录归属于实例。只按平台、项目和发布编号匹配，不按文件名或版本文字误伤其他发布。
use super::*;
use crate::io;
use std::collections::BTreeSet;

// 两个模组入口都可能缓存上次检查结果。写入后统一让旧检查失效，避免过期任务点亮已忽略的提示。
use std::sync::atomic::{AtomicU64, Ordering};
static REVISION: AtomicU64 = AtomicU64::new(0);
pub(crate) fn ignore_revision() -> u64 {
    REVISION.load(Ordering::Relaxed)
}

const FILE: &str = "mod-ignored-versions.json";

// 独立字段避免字符串拼接碰撞，排序后保存让手动核查的结果稳定。
type Identity = (String, String, String);
pub(super) struct Ignored(BTreeSet<Identity>);

fn identity(row: &Release) -> Identity {
    let source = match row.source {
        Source::Modrinth => "modrinth",
        Source::CurseForge => "curseforge",
        Source::Ftb => "ftb",
    };
    (source.into(), row.project.clone(), row.id.clone())
}

impl Ignored {
    pub(super) fn read(target: &Target) -> Result<Self> {
        // 批量检查只读一次。拒绝链接和损坏的内容，避免将读取失败解释成允许全部更新。
        files::check_dir(&target.path)?;
        let path = target.path.join(FILE);
        if !files::exists(&path, false)? {
            return Ok(Self(BTreeSet::new()));
        }
        let raw = io::read_limited(&path, io::MAX_CONFIG)?;
        let values = serde_json::from_slice(&raw)
            .context("无法读取模组忽略列表，请检查 mod-ignored-versions.json。")?;
        Ok(Self(values))
    }

    pub(super) fn contains(&self, row: &Release) -> bool {
        self.0.contains(&identity(row))
    }
}

/// 在用户点击时重新合并当前实例的记录，写入成功后界面才切换状态。
pub(crate) fn set_ignored(root: &Path, target: &Target, row: &Release, ignore: bool) -> Result<()> {
    super::super::install::verify_target(root, target)?;
    ensure!(
        matches!(row.source, Source::Modrinth | Source::CurseForge)
            && !row.project.is_empty()
            && !row.id.is_empty(),
        "该发布缺少可靠的项目或版本编号。"
    );
    let mut set = Ignored::read(target)?.0;
    let changed = if ignore {
        set.insert(identity(row))
    } else {
        set.remove(&identity(row))
    };
    if changed {
        let bytes = serde_json::to_vec_pretty(&set)?;
        ensure!(bytes.len() as u64 <= io::MAX_CONFIG, "模组忽略列表过大。");
        io::write_atomic(&target.path.join(FILE), &bytes)?;
        REVISION.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}
