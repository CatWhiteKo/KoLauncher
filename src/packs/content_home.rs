//! 实例内模组、资源包与光影包的首页。仅按平台、类别、游戏版本和加载器完整匹配。
use super::{Kind, Page, Project, Query, Source, curse, modrinth, network, text};
use crate::{game, io, job::Job};
use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    path::Path,
    sync::{LazyLock, Mutex, OnceLock},
};

// 固定槽位限定本地空间。遇到散列冲突时只会淘汰旧副本，不会用其他实例的结果填充列表。
const MAX_PAGE: u64 = 256 * 1024;
type Pages = HashMap<String, Page<Project>>;
static BUNDLED: OnceLock<Pages> = OnceLock::new();
static LOCAL: LazyLock<Mutex<Pages>> = LazyLock::new(Mutex::default);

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

fn bundled(job: &Job) -> &'static Pages {
    BUNDLED.get_or_init(|| {
        let mut pages = Pages::new();
        // 两站数据分别来自 MCIM 的 CurseForge 搜索和 Modrinth v2，压缩包只包含列表字段。
        for (source, bytes) in [
            (
                Source::Modrinth,
                include_bytes!("../../assets/catalog/content-mr.gz").as_slice(),
            ),
            (
                Source::CurseForge,
                include_bytes!("../../assets/catalog/content-cf.gz").as_slice(),
            ),
        ] {
            let input = GzDecoder::new(bytes).take(16 * 1024 * 1024);
            let rows = match serde_json::from_reader::<_, Vec<Value>>(input) {
                Ok(rows) => rows,
                Err(e) => {
                    eprintln!("展开 {source:?} 内容列表失败，{e}");
                    continue;
                }
            };
            for row in rows {
                match decode(source, &row, job) {
                    Ok((key, page)) => {
                        pages.insert(key, page);
                    }
                    Err(e) => eprintln!("忽略无效的 {source:?} 内置目录，{e:#}"),
                }
            }
        }
        pages
    })
}

fn slot(key: &str) -> String {
    let index = Sha256::digest(key.as_bytes())[0] % 64;
    format!("cache/content-catalog/{index:02x}.json")
}

pub(super) fn warm(root: &Path, job: &Job) {
    bundled(job);
    // 只遍历确定的 64 个文件名，避免从任意外部目录或符号链接读取缓存。
    for i in 0..64 {
        let read = || -> Result<()> {
            let relative = format!("cache/content-catalog/{i:02x}.json");
            let file = game::checked_path(root, &relative, false)?;
            if !file.try_exists()? {
                return Ok(());
            }
            let data: Value = serde_json::from_slice(&io::read_limited(&file, MAX_PAGE)?)?;
            let source = match text(&data["source"]) {
                "Modrinth" => Source::Modrinth,
                "CurseForge" => Source::CurseForge,
                _ => anyhow::bail!("缓存平台无效。"),
            };
            let (key, page) = decode(source, &data, job)?;
            ensure!(slot(&key) == relative, "缓存内容与文件名不匹配。");
            LOCAL
                .lock()
                .expect("目录缓存锁异常")
                .entry(key)
                .or_insert(page);
            Ok(())
        };
        if let Err(e) = read() {
            eprintln!("跳过无效的实例目录缓存，{e:#}");
        }
    }
}

pub(super) fn get(query: &Query, ctx: &egui::Context) -> Option<Page<Project>> {
    if !eligible(query) {
        return None;
    }
    let key = name(query);
    if let Some(page) = LOCAL.lock().expect("目录缓存锁异常").get(&key) {
        return Some(page.clone());
    }
    BUNDLED
        .get()
        .unwrap_or_else(|| bundled(&Job::new(ctx, "读取内置内容列表")))
        .get(&key)
        .cloned()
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
                "icon_url":p.icon,"downloads":p.downloads(),"author":p.author,"description":p.description})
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
    let (key, verified) = decode(query.source, &data, job)?;
    let bytes = serde_json::to_vec(&data)?;
    ensure!(bytes.len() as u64 <= MAX_PAGE, "内容目录超出缓存限制。");
    static WRITE: Mutex<()> = Mutex::new(());
    let _guard = WRITE.lock().expect("目录写入锁异常");
    if job.cancelled() || network::revision() != revision {
        return Ok(());
    }
    let relative = slot(&key);
    {
        let mut store = LOCAL.lock().expect("目录缓存锁异常");
        store.retain(|old, _| slot(old) != relative);
        store.insert(key, verified);
    }
    io::write_atomic(&game::checked_path(root, &relative, false)?, &bytes)
}

/// 无需联网，验证内置目录覆盖、首页命中、筛选隔离和下载前的项目核验要求。
#[cfg(test)]
#[test]
fn content_home_opens_offline() {
    let ctx = egui::Context::default();
    let job = Job::new(&ctx, "检查实例内容目录");
    let start = std::time::Instant::now();
    let pages = bundled(&job);
    eprintln!(
        "{} 页实例内容展开及校验耗时 {:?}",
        pages.len(),
        start.elapsed()
    );
    assert_eq!(pages.len(), 108);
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
            let page = super::home_page(&query, &ctx).expect("常用内容应立即可用");
            eprintln!("{source:?} {kind:?} 首页内存读取耗时 {:?}", start.elapsed());
            assert_eq!(page.items.len(), query.limit);
            assert!(page.items.iter().all(|item| item.kind == kind
                && item.source == source
                && item.needs_confirmation() == (source == Source::CurseForge)));
            query.term = "test".into();
            assert!(get(&query, &ctx).is_none());
            query.term.clear();
            query.offset = query.limit;
            assert!(get(&query, &ctx).is_none());
            query.offset = 0;
            query.mc = "1.0.0".into();
            assert!(get(&query, &ctx).is_none());
        }
    }
}
