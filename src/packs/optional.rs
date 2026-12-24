//! Modrinth 与 FTB 共用的选装清单。队列只保留稳定编号，实际来源始终取自本次预览。

use super::{Artifact, Choice, Content, Origin, Plan, Source, curse, files, ftb, valid_text};
use crate::job::Job;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
};

enum Row {
    // 已核验的直链附件可以直接展示，不需要向下载站探测可用性。
    Direct(Artifact),
    // FTB 引用只保留清单约束，用户展开列表后再向目录批量核验。
    Linked(ftb::Link),
    // 单项解析失败仍留在原位置，避免把损坏的附件当成必需项或静默忽略。
    Invalid(String, String),
}

#[derive(Default)]
pub(super) struct List {
    rows: Vec<Row>,
    // 只记录本次预览中可选的身份与行号。安装时不能从队列传入路径或下载地址。
    verified: OnceLock<HashMap<u64, usize>>,
}

/// 使用长度边界明确的字段计算队列编号。换镜像或调整清单顺序不会改变选择，
/// 但替换同名内容、改变目标路径或跨项目复用编号都必须重新确认。
fn identity(plan: &Plan, file: &Artifact) -> u64 {
    let mut digest = Sha256::new();
    digest.update(match plan.source {
        Some(Source::Modrinth) => b"modrinth".as_slice(),
        Some(Source::Ftb) => b"ftb".as_slice(),
        _ => unreachable!("只有 Modrinth 和 FTB 使用整合包选装清单"),
    });
    for field in [&plan.project, &plan.release, &file.path, &file.hash] {
        digest.update((field.len() as u64).to_le_bytes());
        digest.update(field.as_bytes());
    }
    digest.update(file.size.to_le_bytes());
    // FTB 可以省略摘要，也可能只提供强摘要。两种情况都绑定实际的官方文件身份。
    if let Origin::Curse(reference) = &file.origin {
        digest.update(reference.project.to_le_bytes());
        digest.update(reference.id.to_le_bytes());
        digest.update(reference.sha1.as_bytes());
    }
    // 编号只用于查找。摘要校验仍使用完整值，清单内任何编号冲突均拒绝。
    u64::from_le_bytes(
        digest.finalize()[..8]
            .try_into()
            .expect("SHA-256 摘要长度固定"),
    )
}

impl List {
    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(super) fn push(&mut self, name: &str, result: Result<Artifact>) {
        self.rows.push(match result {
            Ok(file) => Row::Direct(file),
            Err(error) => {
                // 错误行只展示安全的简短名称，不能把非法路径当作实际目标。
                let title = if valid_text(name, 1024) && files::relative(name) {
                    name.to_owned()
                } else {
                    format!("可选文件 #{}", self.rows.len() + 1)
                };
                Row::Invalid(title, format!("{error:#}"))
            }
        });
    }

    pub(super) fn link(&mut self, link: ftb::Link) {
        self.rows.push(Row::Linked(link));
    }

    pub(super) fn choices(
        &self,
        plan: &Plan,
        required: &[Artifact],
        job: &Job,
    ) -> Result<Vec<Choice>> {
        // 已由必需文件占用的目标不可再选。对大小写和组合字符使用与安装器一致的规则。
        let occupied: HashSet<_> = required.iter().map(|file| files::key(&file.path)).collect();
        // 只查询引用文件号。缺失、下架或双编号不匹配的文件不能成为可用勾选项。
        let ids: Vec<_> = self
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::Linked(link) => Some(link.reference.id),
                _ => None,
            })
            .collect();
        let metadata = if ids.is_empty() {
            HashMap::new()
        } else {
            curse::optional_files(&ids, job)?
        };
        let mut verified = HashMap::new();
        let mut choices = Vec::with_capacity(self.len());
        for (index, row) in self.rows.iter().enumerate() {
            job.check()?;
            // 直链直接借用原快照。引用按本行声明的路径和摘要临时绑定，不缓存下载授权。
            let bound;
            let (name, result) = match row {
                Row::Direct(file) => (&file.path, Ok(file)),
                Row::Linked(link) => {
                    bound = metadata
                        .get(&link.reference.id)
                        .context("缺少可核验的 CurseForge 文件。")
                        .and_then(|file| link.bind(file));
                    (&link.path, bound.as_ref().map_err(|e| format!("{e:#}")))
                }
                Row::Invalid(name, reason) => (name, Err(reason.clone())),
            };
            let (id, reason) = match result {
                Ok(file) if occupied.contains(&files::key(&file.path)) => {
                    (0, "目标路径已由必需文件占用。".to_owned())
                }
                Ok(file) => {
                    let id = identity(plan, file);
                    // 重复附件和编号碰撞均不能让一个勾选操作对应多个输出。
                    ensure!(
                        id != 0 && verified.insert(id, index).is_none(),
                        "整合包存在重复的可选文件或编号冲突。"
                    );
                    (id, String::new())
                }
                // 禁用项不加入可提交的映射，也不允许队列用占位编号选择它。
                Err(reason) => (0, reason),
            };
            choices.push(Choice {
                id,
                name: name.clone(),
                available: reason.is_empty(),
                reason,
            });
        }
        // 完整核验成功后才发布映射。重复读取同一快照时拒绝目录身份漂移。
        job.check()?;
        if let Err(repeated) = self.verified.set(verified) {
            ensure!(
                self.verified.get() == Some(&repeated),
                "可选文件已变化，请重新预览整合包。"
            );
        }
        Ok(choices)
    }

    /// 仅构造本次安装的文件集合，不向原预览追加文件，重复预览和更新均使用相同规则。
    pub(super) fn selected(
        &self,
        plan: &Plan,
        base: &Content,
        ids: &[u64],
        job: &Job,
    ) -> Result<Content> {
        let verified = self.verified.get().context("请先核对可选文件。")?;
        let mut selected = HashSet::new();
        let mut references = Vec::new();
        // 先拒绝伪造、失效或重复编号，检查通过后才允许查询授权。
        for &id in ids {
            let &index = verified
                .get(&id)
                .context("可选文件不可用或不属于本次整合包。")?;
            ensure!(selected.insert(index), "重复选择了同一个可选文件。");
            if let Row::Linked(link) = &self.rows[index] {
                references.push(link.reference);
            }
        }
        // 只为勾选的跨平台引用获取最新分发许可，其余选装文件不参与补齐或下载。
        let metadata = if references.is_empty() {
            HashMap::new()
        } else {
            curse::bind(&references, Source::Ftb, job)?
        };
        let mut content = Content {
            files: base.files.clone(),
            overlays: base.overlays.clone(),
            ..Content::default()
        };
        for (index, row) in self.rows.iter().enumerate() {
            if !selected.contains(&index) {
                continue;
            }
            job.check()?;
            let file = match row {
                Row::Direct(file) => file.clone(),
                Row::Linked(link) => link.bind(
                    metadata
                        .get(&link.reference.id)
                        .context("缺少已核对的 CurseForge 文件。")?,
                )?,
                Row::Invalid(..) => anyhow::bail!("不能安装无效的可选文件。"),
            };
            // 官方引用重新绑定后还必须匹配展开时的路径、摘要、长度及双编号。
            ensure!(
                verified.get(&identity(plan, &file)) == Some(&index),
                "可选文件身份已改变，请重新选择。"
            );
            content.files.push(file);
        }
        Ok(content)
    }
}
