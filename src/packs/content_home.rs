//! 实例内模组、资源包与光影包的首页。仅按平台、类别、游戏版本和加载器完整匹配。
use super::{Kind, Page, Project, Query, Source, curse, modrinth, network, text};
use crate::{game, io, job::Job};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    path::Path,
    sync::Mutex,
};

// 固定槽位限定本地空间。遇到散列冲突时只会淘汰旧副本，不会用其他实例的结果填充列表。
const MAX_PAGE: u64 = 256 * 1024;

fn name(query: &Query) -> String {
    format!(
        "{:?}/{:?}/{}/{}",
        query.source, query.kind, query.mc, query.loader
    )
}

/// 只有默认排序、没有额外筛选条件的第一页能落盘。搜索历史只在内存中暂存。
fn eligible(query: &Query) -> bool {
    query.kind != Kind::Pack
        && query.source != Source::Ftb
        && query.offset == 0
        && query.term.is_empty()
        && query.filters == Default::default()
        && query.limit == Query::packs(query.source).limit
        && query.sort == query.kind.initial_sort(query.source)
        && !query.mc.is_empty()
        && (query.kind == Kind::Mod) == !query.loader.is_empty()
        && query.validate().is_ok()
}

/// 目录来源不传递下载权限。缓存的 CF 项目仅携带编号，打开或批量安装时会重新查询作者许可。
fn decode(source: Source, data: &Value, job: &Job) -> Result<(String, Page<Project>)> {
    let kind = match text(&data["kind"]) {
        "mod" => Kind::Mod,
        "resource" => Kind::Resource,
        "shader" => Kind::Shader,
        _ => anyhow::bail!("未知的实例内容类别。"),
    };
    let query = Query {
        kind,
        mc: text(&data["mc"]).to_owned(),
        loader: text(&data["loader"]).to_owned(),
        sort: kind.initial_sort(source),
        ..Query::packs(source)
    };
    ensure!(eligible(&query), "实例目录筛选条件无效。");
    let page = &data["page"];
    let result = match source {
        Source::Modrinth => modrinth::parse_page(&query, page, job)?,
        Source::CurseForge => {
            let total = page["pagination"]["totalCount"]
                .as_u64()
                .context("缺少目录总数。")?
                .min(10_000) as usize;
            let rows = page["data"].as_array().context("项目列表格式无效。")?;
            ensure!(
                rows.len() <= query.limit && rows.len() <= total,
                "项目分页无效。"
            );
            let mut seen = HashSet::new();
            let mut items = Vec::with_capacity(rows.len());
            for row in rows {
                job.check()?;
                // 先校验游戏、类别、项目编号以及可跳转地址，再剥离所有来自本地的授权信息。
                let mut item = curse::from_project(row.clone(), kind)?;
                ensure!(seen.insert(item.id.clone()), "项目编号重复。");
                item.data = json!({"id":item.data["id"], "links":{"websiteUrl":item.website}, "downloadCount":item.downloads()}).into();
                items.push(item);
            }
            Page { items, total }
        }
        Source::Ftb => anyhow::bail!("此来源没有实例内容目录。"),
    };
    ensure!(!result.items.is_empty(), "本地目录为空。");
    Ok((name(&query), result))
}

fn slot(key: &str) -> String {
    let index = Sha256::digest(key.as_bytes())[0] % 64;
    format!("cache/content-catalog/{index:02x}.json")
}

/// 仅读取当前分类、版本和加载器对应的缓存槽，哈希碰撞时绝不显示其他筛选的结果。
pub(super) fn get(root: &Path, query: &Query, job: &Job) -> Option<Page<Project>> {
    if !eligible(query) {
        return None;
    }
    let key = name(query);
    let source = query.source;
    super::catalog_home::snapshot(
        || {
            let file = game::checked_path(root, &slot(&key), false)?;
            if !file.try_exists()? {
                return Ok(None);
            }
            let data: Value = serde_json::from_slice(&io::read_limited(&file, MAX_PAGE)?)?;
            if text(&data["source"]) != format!("{source:?}") {
                return Ok(None);
            }
            let (stored, page) = decode(source, &data, job)?;
            Ok((stored == key).then_some(page))
        },
        || {
            let bytes: &[u8] = match source {
                Source::Modrinth => include_bytes!("../../assets/catalog/content-mr.gz"),
                Source::CurseForge => include_bytes!("../../assets/catalog/content-cf.gz"),
                Source::Ftb => return Ok(None),
            };
            let kind = format!("{:?}", query.kind).to_ascii_lowercase();
            // 仅在查询键完全一致时构造项目列表，沿用线上数据的字段与权限校验。
            let data = super::catalog_home::bundled::<Value>(bytes, |row| {
                text(&row["kind"]) == kind
                    && text(&row["mc"]) == query.mc
                    && text(&row["loader"]) == query.loader
            })?;
            data.map(|row| decode(source, &row, job).map(|(_, page)| page)).transpose()
        },
    )
}

pub(super) fn save(
    root: &Path,
    query: &Query,
    page: &Page<Project>,
    revision: u64,
    job: &Job,
) -> Result<()> {
    if !eligible(query) || page.items.is_empty() {
        return Ok(());
    }
    // 明确列举可展示字段，绝不持久化附件、分发设置、项目正文或任何凭据。
    let mut rows = Vec::with_capacity(page.items.len());
    for p in &page.items {
        ensure!(
            p.source == query.source && p.kind == query.kind,
            "缓存项目类别错误。"
        );
        rows.push(if query.source==Source::Modrinth {
            json!({"project_type":modrinth::category(p.kind),"project_id":p.id,"slug":p.data["slug"],"title":p.name,
                "icon_url":p.icon,"environment":p.data["environment"],"downloads":p.downloads(),"author":p.author,"description":p.description})
        } else {
            json!({"id":p.data["id"],"gameId":p.data["gameId"],"classId":p.data["classId"],"name":p.name,
                "logo":{"thumbnailUrl":p.icon},"downloadCount":p.downloads(),"authors":[{"name":p.author}],
                "summary":p.description,"links":{"websiteUrl":p.website}})
        });
    }
    let payload = if query.source == Source::Modrinth {
        json!({"hits":rows,"total_hits":page.total})
    } else {
        json!({"data":rows,"pagination":{"totalCount":page.total}})
    };
    let data = json!({"source":format!("{:?}",query.source),"kind":format!("{:?}",query.kind).to_ascii_lowercase(),
        "mc":query.mc,"loader":query.loader,"page":payload});
    let (key, _) = decode(query.source, &data, job)?;
    let bytes = serde_json::to_vec(&data)?;
    ensure!(bytes.len() as u64 <= MAX_PAGE, "内容目录超出缓存限制。");
    static WRITE: Mutex<()> = Mutex::new(());
    let _guard = WRITE.lock().expect("目录写入锁异常");
    if job.cancelled() || network::revision() != revision {
        return Ok(());
    }
    let relative = slot(&key);
    io::write_atomic(&game::checked_path(root, &relative, false)?, &bytes)
}

/// 无需联网，验证内置目录覆盖、首页命中、筛选隔离和下载前的项目核验要求。
#[cfg(test)]
#[test]
fn content_home_opens_offline() {
    let ctx = egui::Context::default();
    let job = Job::new(&ctx, "检查实例内容目录");
    let root = tempfile::tempdir().unwrap();
    for source in [Source::CurseForge, Source::Modrinth] {
        for kind in [Kind::Mod, Kind::Resource, Kind::Shader] {
            let mut query = Query {
                kind,
                mc: "1.21.1".into(),
                loader: if kind == Kind::Mod {
                    "fabric".into()
                } else {
                    String::new()
                },
                sort: kind.initial_sort(source),
                ..Query::packs(source)
            };
            let start = std::time::Instant::now();
            let page = super::home_page(root.path(), &query, &job).expect("常用内容应立即可用");
            eprintln!("{source:?} {kind:?} 首页读取耗时 {:?}", start.elapsed());
            assert_eq!(page.items.len(), query.limit);
            assert!(page.items.iter().all(|item| item.kind == kind
                && item.source == source
                && item.needs_confirmation() == (source == Source::CurseForge)));
            query.term = "test".into();
            assert!(get(root.path(), &query, &job).is_none());
            query.term.clear();
            query.offset = query.limit;
            assert!(get(root.path(), &query, &job).is_none());
            query.offset = 0;
            query.mc = "1.0.0".into();
            assert!(get(root.path(), &query, &job).is_none());
        }
    }
}
