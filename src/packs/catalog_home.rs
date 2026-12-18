//! 默认整合包列表只存公开展示字段。首次使用从内置目录取页，重启后优先使用上次核验过的页面。
use super::{Kind, Page, Project, Query, Source, modpack_index, modrinth, network};
use crate::{game, io, job::Job};
use anyhow::{Result, ensure};
use flate2::read::GzDecoder;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, OnceLock},
};

// 仅保留前 3 页。页码、每页条数和筛选必须完全吻合，搜索历史不会落盘。
const PAGES: usize = 3;
const MAX_PAGE: u64 = 512 * 1024;
type Key = (Source, usize);
type Pages = HashMap<Key, Page<Project>>;
static BUNDLED: OnceLock<Pages> = OnceLock::new();
static RECENT: LazyLock<Mutex<Pages>> = LazyLock::new(Mutex::default);

fn key(query: &Query) -> Option<Key> {
    if !matches!(query.source, Source::CurseForge | Source::Modrinth) || query.kind != Kind::Pack {
        return None;
    }
    let mut expected = Query::packs(query.source);
    let index = query.offset / expected.limit;
    expected.offset = index * expected.limit;
    (index < PAGES && *query == expected).then_some((query.source, index))
}

/// 缓存目录和文件名完全来自本地枚举，不能由远程项目名或用户输入指定。
fn path(root: &Path, (source, index): Key) -> Result<PathBuf> {
    let file = format!("cache/pack-catalog/{source:?}-{index}.json");
    game::checked_path(root, &file, false)
}

fn parse((source, index): Key, data: &Value, job: &Job) -> Result<Page<Project>> {
    // 复用在线接口的解析器。即使磁盘数据被替换，也无法把授权字段带进项目快照。
    let mut query = Query::packs(source);
    query.offset = index * query.limit;
    let page = match source {
        Source::CurseForge => modpack_index::parse_page(&query, data, job)?,
        Source::Modrinth => modrinth::parse_page(&query, data, job)?,
        Source::Ftb => anyhow::bail!("没有该来源的内置推荐页。"),
    };
    ensure!(page.items.len() == query.limit, "整合包推荐页不完整。");
    Ok(page)
}

fn bundled(job: &Job) -> &'static Pages {
    BUNDLED.get_or_init(|| {
        let mut pages = Pages::new();
        // 内置内容分别来自 Modpack Index 的 CurseForge 下载榜和 Modrinth 的默认相关性搜索。
        for (source, data) in [
            (
                Source::CurseForge,
                include_bytes!("../../assets/catalog/packs-cf.gz").as_slice(),
            ),
            (
                Source::Modrinth,
                include_bytes!("../../assets/catalog/packs-mr.gz").as_slice(),
            ),
        ] {
            let input = GzDecoder::new(data).take(MAX_PAGE * PAGES as u64);
            let rows = match serde_json::from_reader::<_, Vec<Value>>(input) {
                Ok(rows) => rows,
                Err(error) => {
                    eprintln!("无法展开 {source:?} 内置推荐页，{error}");
                    continue;
                }
            };
            for (index, data) in rows.iter().take(PAGES).enumerate() {
                let id = (source, index);
                match parse(id, data, job) {
                    Ok(page) => {
                        pages.insert(id, page);
                    }
                    Err(error) => eprintln!("{source:?} 内置推荐页校验失败，{error:#}"),
                }
            }
        }
        pages
    })
}

/// 启动时在工作线程预热。磁盘副本只在成功解析后加入，迟到的旧副本不能替换新的网络结果。
pub(crate) fn warm(root: &Path, ctx: &egui::Context) {
    let root = root.to_owned();
    let job = Job::new(ctx, "读取本地整合包列表");
    std::thread::spawn(move || {
        bundled(&job);
        // 在后台解压实例目录及版本快照，启动和打开窗口无需等待磁盘扫描。
        super::content_home::warm(&root, &job);
        super::version_display::warm(&root);
        for index in 0..PAGES {
            for source in [Source::CurseForge, Source::Modrinth] {
                let id = (source, index);
                let load = || -> Result<()> {
                    let file = path(&root, id)?;
                    if !file.try_exists()? {
                        return Ok(());
                    }
                    let bytes = io::read_limited(&file, MAX_PAGE)?;
                    let page = parse(id, &serde_json::from_slice(&bytes)?, &job)?;
                    RECENT
                        .lock()
                        .expect("推荐页缓存锁异常")
                        .entry(id)
                        .or_insert(page);
                    Ok(())
                };
                if let Err(error) = load() {
                    eprintln!("忽略无效的 {source:?} 推荐页缓存，{error:#}");
                }
            }
        }
    });
}

/// 前台只读取内存。预热尚未进行时也可以直接打开程序内置的推荐页，整个过程不等待网络。
pub(crate) fn home_page(query: &Query, ctx: &egui::Context) -> Option<Page<Project>> {
    if query.kind != Kind::Pack {
        return super::content_home::get(query, ctx);
    }
    let id = key(query)?;
    if let Some(page) = RECENT.lock().expect("推荐页缓存锁异常").get(&id) {
        return Some(page.clone());
    }
    BUNDLED
        .get()
        .unwrap_or_else(|| bundled(&Job::new(ctx, "读取内置整合包列表")))
        .get(&id)
        .cloned()
}

/// 只提取公开字段，主动丢弃分发权限、安装记录、版本附件、下载链接和作者提供的正文。
fn encode(source: Source, index: usize, page: &Page<Project>) -> Result<Value> {
    let mut rows = Vec::with_capacity(page.items.len());
    for p in &page.items {
        ensure!(
            p.source == source && p.kind == Kind::Pack,
            "目录来源或分类不符。"
        );
        rows.push(match source {
            Source::CurseForge => json!({
                "links":{"curseforge":p.website}, "name":p.name, "thumbnail_url":p.icon,
                "curse_info":{"curse_id":p.data["id"]}, "download_count":p.downloads(),
                "authors":[{"name":p.author}], "summary":p.description
            }),
            Source::Modrinth => json!({
                "project_type":"modpack", "project_id":p.id, "slug":p.data["slug"],
                "title":p.name, "icon_url":p.icon, "downloads":p.downloads(),
                "author":p.author, "description":p.description
            }),
            Source::Ftb => anyhow::bail!("该平台不使用推荐页缓存。"),
        });
    }
    Ok(if source == Source::CurseForge {
        json!({"data":rows, "meta":{"current_page":index+1,"per_page":rows.len(),"total":page.total}})
    } else {
        json!({"hits":rows,"total_hits":page.total})
    })
}

pub(super) fn save(
    root: &Path,
    query: &Query,
    page: &Page<Project>,
    revision: u64,
    job: &Job,
) -> Result<()> {
    let Some(id) = key(query) else {
        return Ok(());
    };
    // 不让空响应、截断或不符合推荐页协议的备用结果覆盖上次可用的列表。
    if page.items.len() != query.limit {
        return Ok(());
    }
    let data = encode(id.0, id.1, page)?;
    let verified = parse(id, &data, job)?;
    let bytes = serde_json::to_vec(&data)?;
    ensure!(bytes.len() as u64 <= MAX_PAGE, "整合包推荐页超出缓存上限。");
    // 写入锁与界面读取的内存锁分开。手动刷新后，迟到的旧请求不得覆盖刷新后的页面。
    static WRITER: Mutex<()> = Mutex::new(());
    let _writer = WRITER.lock().expect("推荐页写入锁异常");
    if job.cancelled() || network::revision() != revision {
        return Ok(());
    }
    RECENT
        .lock()
        .expect("推荐页缓存锁异常")
        .insert(id, verified);
    io::write_atomic(&path(root, id)?, &bytes)
}

/// 无网络、无用户数据的冷启动检查。逐页验证推荐内容、缓存还原和不同查询之间的隔离。
#[cfg(test)]
#[test]
fn pack_home_opens_offline() -> Result<()> {
    let ctx = egui::Context::default();
    let job = Job::new(&ctx, "检查本地目录");
    let start = std::time::Instant::now();
    let initial = bundled(&job);
    eprintln!("两站共六页内置数据解压与校验耗时 {:?}", start.elapsed());
    assert_eq!(initial.len(), 2 * PAGES);
    for source in [Source::CurseForge, Source::Modrinth] {
        let mut query = Query::packs(source);
        for index in 0..PAGES {
            query.offset = index * query.limit;
            let start = std::time::Instant::now();
            let page = home_page(&query, &ctx).expect("推荐页必须立即可用");
            eprintln!(
                "{source:?} 第 {} 页内存读取耗时 {:?}",
                index + 1,
                start.elapsed()
            );
            assert_eq!(page.items.len(), query.limit);
            // 磁盘快照经 JSON 编解码后仍然要按原站验证，缓存不能放宽下载权限。
            let bytes = serde_json::to_vec(&encode(source, index, &page)?)?;
            let restored = parse((source, index), &serde_json::from_slice(&bytes)?, &job)?;
            for (a, b) in page.items.iter().zip(&restored.items) {
                assert_eq!(a.id, b.id);
                assert_eq!(a.website, b.website);
                assert_eq!(a.name, b.name);
                assert_eq!(b.needs_confirmation(), source == Source::CurseForge);
            }
        }
        query.offset = PAGES * query.limit;
        assert!(home_page(&query, &ctx).is_none());
        query.offset = 0;
        query.term = "test".into();
        assert!(home_page(&query, &ctx).is_none());
        query.term.clear();
        query.mc = "1.21.1".into();
        assert!(home_page(&query, &ctx).is_none());
        query.mc.clear();
        query.kind = Kind::Mod;
        assert!(home_page(&query, &ctx).is_none());
    }
    Ok(())
}
