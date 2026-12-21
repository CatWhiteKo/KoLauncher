//! 版本首屏只提供排版所需字段。展示页不能进入下载、预览、依赖或分发许可的查询流程。
use super::{
    Kind, Page, Project, Query, Release, Source, minecraft_version, modrinth, network, rows, text,
    valid_text,
};
use crate::{game, io, job::Job};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    path::Path,
    sync::Mutex,
};

#[derive(Serialize, Deserialize)]
struct Snapshot {
    source: String,
    project: String,
    total: usize,
    items: Vec<Row>,
}
#[derive(Serialize, Deserialize)]
struct Row {
    id: String,
    name: String,
    games: Vec<String>,
    loader: String,
    date: String,
    size: Option<u64>,
    channel: Option<u64>,
}

type Key = (Source, String);
const MAX_FILE: u64 = 128 * 1024;

/// 每个项目独立检查，损坏的记录不影响其余整合包。加载器仅用于标签，不传给安装器。
fn decode(data: Snapshot) -> Result<(Key, Page<Release>)> {
    let source = match data.source.as_str() {
        "cf" => Source::CurseForge,
        "mr" => Source::Modrinth,
        _ => anyhow::bail!("版本目录来源无效。"),
    };
    let valid_id = |id: &str| {
        if source == Source::Modrinth {
            modrinth::id(id)
        } else {
            id.parse::<i32>()
                .is_ok_and(|n| n > 0 && n.to_string() == id)
        }
    };
    ensure!(
        valid_id(&data.project)
            && !data.items.is_empty()
            && data.items.len() <= Query::packs(source).limit
            && data.total >= data.items.len()
            && data.total <= i32::MAX as usize,
        "版本快照分页或项目无效。"
    );
    let mut seen = HashSet::new();
    let mut items = Vec::with_capacity(data.items.len());
    for row in data.items {
        ensure!(
            valid_id(&row.id)
                && seen.insert(row.id.clone())
                && valid_text(&row.name, 512)
                && row.loader.len() <= 64
                && !row.loader.contains(char::is_control)
                && row.date.len() <= 32,
            "版本记录无效或重复。"
        );
        // 只允许读取安全的日期、大小、发行渠道和游戏版本。不从本地恢复任何 URL 或附件。
        let games: Vec<_> = row
            .games
            .into_iter()
            .filter(|v| minecraft_version(v))
            .take(4)
            .collect();
        let field = if source == Source::CurseForge {
            "gameVersions"
        } else {
            "game_versions"
        };
        let data_row = json!({"display_only":true, (field):games,"fileLength":row.size,"fileDate":row.date,"releaseType":row.channel});
        items.push(Release {
            id: row.id,
            name: row.name,
            loader: row.loader,
            mc: String::new(),
            website: String::new(),
            project: data.project.clone(),
            source,
            data: data_row.into(),
        });
    }
    Ok((
        (source, data.project),
        Page {
            items,
            total: data.total,
        },
    ))
}

/// 仅无版本筛选的第一页能复用。平台和不可变项目编号同时参与匹配。
fn eligible(q: &Query, p: &Project) -> bool {
    q.source == p.source
        && p.source != Source::Ftb
        && p.kind == Kind::Pack
        && q.kind == Kind::Pack
        && q.offset == 0
        && q.limit == Query::packs(p.source).limit
        && q.term.is_empty()
        && q.mc.is_empty()
        && q.loader.is_empty()
        && q.filters == Default::default()
}
/// 项目切换时只申请当前版本页。磁盘快照与内置快照均只允许显示，下载前仍须在线核验。
pub(crate) fn display_versions(root: &Path, query: &Query, project: &Project) -> Option<Page<Release>> {
    if !eligible(query, project) {
        return None;
    }
    let key = (project.source, project.id.clone());
    super::catalog_home::snapshot(
        || {
            let file = game::checked_path(root, &filename(slot(&key)), false)?;
            if !file.try_exists()? {
                return Ok(None);
            }
            let (stored, page) = decode(serde_json::from_slice(&io::read_limited(&file, MAX_FILE)?)?)?;
            Ok((stored == key).then_some(page))
        },
        || {
            let tag = if project.source == Source::CurseForge { "cf" } else { "mr" };
            let bytes = include_bytes!("../../assets/catalog/pack-versions.gz");
            let record = super::catalog_home::bundled::<Snapshot>(bytes, |row| {
                row.source == tag && row.project == project.id
            })?;
            record.map(|data| decode(data).map(|(_, page)| page)).transpose()
        },
    )
}

/// 固定 128 个槽位，文件路径不使用来自网站的项目名。发生冲突时只替换该位置的旧页。
fn slot(key: &Key) -> u8 {
    Sha256::digest(format!("{:?}/{}", key.0, key.1).as_bytes())[0] % 128
}
fn filename(index: u8) -> String {
    format!("cache/pack-versions/{index:02x}.json")
}

/// 从平台已核对的版本页投影展示字段。在写入锁内复查刷新轮次，避免旧请求覆盖新结果。
pub(super) fn save(
    root: &Path,
    q: &Query,
    p: &Project,
    page: &Page<Release>,
    revision: u64,
    job: &Job,
) -> Result<()> {
    if !eligible(q, p) || page.items.is_empty() {
        return Ok(());
    }
    let cf = p.source == Source::CurseForge;
    let field = if cf { "gameVersions" } else { "game_versions" };
    let mut items = Vec::with_capacity(page.items.len());
    for r in &page.items {
        ensure!(
            r.source == p.source && r.project == p.id && !r.display_only(),
            "版本记录来源不符。"
        );
        let games = if r.mc.is_empty() {
            rows(&r.data[field])
                .iter()
                .map(text)
                .filter(|v| minecraft_version(v))
                .take(4)
                .map(str::to_owned)
                .collect()
        } else {
            vec![r.mc.clone()]
        };
        items.push(Row {
            id: r.id.clone(),
            name: r.name.clone(),
            games,
            loader: r.loader.clone(),
            date: r.date().into(),
            size: r.size(),
            channel: r.data["releaseType"].as_u64(),
        });
    }
    let snapshot = Snapshot {
        source: if cf { "cf" } else { "mr" }.into(),
        project: p.id.clone(),
        total: page.total,
        items,
    };
    let bytes = serde_json::to_vec(&snapshot)?;
    ensure!(bytes.len() as u64 <= MAX_FILE, "版本快照超出大小限制。");
    let (key, _) = decode(snapshot)?;
    let i = slot(&key);
    static WRITER: Mutex<()> = Mutex::new(());
    let _guard = WRITER.lock().expect("版本写入锁异常");
    if job.cancelled() || revision != network::revision() {
        return Ok(());
    }
    io::write_atomic(&game::checked_path(root, &filename(i), false)?, &bytes)
}

#[cfg(test)]
#[test]
fn version_display_rejects_installation() {
    let ctx = egui::Context::default();
    let root = tempfile::tempdir().unwrap();
    let job = Job::new(&ctx, "检查版本快照");
    for source in [Source::CurseForge, Source::Modrinth] {
        let mut q = Query::packs(source);
        let projects = super::home_page(root.path(), &q, &job).unwrap();
        let project = &projects.items[0];
        let page = display_versions(root.path(), &q, project).unwrap();
        assert!(page.items.iter().all(|r| r.display_only()
            && r.website.is_empty()
            && r.validate_file(project).is_err()));
        q.term = "test".into();
        assert!(display_versions(root.path(), &q, project).is_none());
    }
}
