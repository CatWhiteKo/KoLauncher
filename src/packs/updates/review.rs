//! 预览只暴露经过平台归属校验的发布和依赖，不把下载参数交给弹窗修改。
use super::*;
use crate::packs::{
    description::{self, Article, Block},
    translation,
};

/// 使用两站各自的必需关系；只指定精确版本的关系也保留编号。
pub(super) fn required(data: &Value) -> HashSet<String> {
    rows(&data["dependencies"])
        .iter()
        .filter_map(|d| {
            if d["relationType"] == 3 {
                return d["modId"].as_u64().map(|v| v.to_string());
            }
            if d["dependency_type"] != "required" {
                return None;
            }
            let project = text(&d["project_id"]);
            let version = text(&d["version_id"]);
            if !version.is_empty() {
                Some(format!("{project} / {version}"))
            } else if !project.is_empty() {
                Some(project.to_owned())
            } else {
                None
            }
        })
        .collect()
}

// 单项降级确认与批量预览展示同一种增减关系，按编号排序保证每次展开次序一致。
pub(super) fn changes(old: &HashSet<String>, release: &Release) -> (Vec<String>, Vec<String>) {
    let next = required(&release.data);
    let mut added: Vec<_> = next.difference(old).cloned().collect();
    let mut removed: Vec<_> = old.difference(&next).cloned().collect();
    added.sort();
    removed.sort();
    (added, removed)
}

pub(crate) struct UpdateRow {
    pub name: String,
    pub current: String,
    pub next: Release,
    pub enabled: bool,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    // 精确依赖使用发布 ID，比对的是用户跳过后保留的旧文件，而非最新候选。
    old_id: Option<String>,
    old_pins: Vec<String>,
}
impl UpdateRow {
    /// 用队列一次传播精确依赖。预览计数与后台提交共用此规则，环形依赖也只访问一次。
    pub(crate) fn effective(rows: &[Self], selected: &[bool]) -> Vec<bool> {
        let versions: HashMap<_, _> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| Some((row.old_id.as_deref()?, i)))
            .collect();
        let mut keep = selected.to_vec();
        let mut pending = keep
            .iter()
            .enumerate()
            .filter_map(|(i, v)| (!v).then_some(i))
            .collect::<Vec<_>>();
        while let Some(i) = pending.pop() {
            for id in &rows[i].old_pins {
                if let Some(&index) = versions.get(id.as_str())
                    && keep[index]
                {
                    keep[index] = false;
                    pending.push(index);
                }
            }
        }
        keep
    }

    pub(super) fn from_pending(row: &Pending<'_>) -> Self {
        let (added, removed) = changes(&row.installed.required, &row.release);
        Self {
            old_id: (row.project.source == Source::Modrinth).then(|| row.installed.id.clone()),
            old_pins: row.installed.pinned.clone(),
            name: row.item.name.clone(),
            current: if row.item.version.is_empty() {
                row.item.file.clone()
            } else {
                row.item.version.clone()
            },
            next: row.release.clone(),
            enabled: row.item.enabled,
            added,
            removed,
        }
    }
}

/// 用户展开时才查该次发布的作者日志，沿用目录网络策略与静态正文解析，忽略图片、脚本等。
pub(crate) fn changelog(row: &Release, translate: bool, job: &Job) -> Result<String> {
    let body = match row.source {
        Source::Modrinth => {
            ensure!(modrinth::id(&row.id), "发布编号无效。");
            let url = Url::parse(&format!("https://api.modrinth.com/v2/version/{}", row.id))?;
            let data = network::catalog(row.source, url, job)?;
            ensure!(
                data["id"] == row.id && data["project_id"] == row.project,
                "日志与目标发布不匹配。"
            );
            text(&data["changelog"]).to_owned()
        }
        Source::CurseForge => {
            let project = row.project.parse::<u64>()?;
            let release = row.id.parse::<u64>()?;
            let url = Url::parse(&format!(
                "https://api.curseforge.com/v1/mods/{project}/files/{release}/changelog"
            ))?;
            let data = network::curse_api(&url, None, job)?;
            text(&data["data"]).to_owned()
        }
        _ => anyhow::bail!("来源不支持更新日志。"),
    };
    ensure!(!body.trim().is_empty(), "作者没有提供更新日志。");
    let mut article = Article {
        blocks: description::parse(row.source, &row.website, &body, job)?,
        ..Default::default()
    };
    // 翻译仅由玩家主动请求，沿用已有公开正文翻译服务。
    if translate {
        article = translation::chinese(article, String::new(), 0, job, |_| {})?;
    }
    let lines = article
        .blocks
        .into_iter()
        .filter_map(|b| match b {
            Block::Text(p) => Some(p.spans.into_iter().map(|s| s.text).collect::<String>()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    ensure!(!lines.trim().is_empty(), "没有可显示的文字更新日志。");
    Ok(lines)
}
