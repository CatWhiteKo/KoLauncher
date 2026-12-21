//! 默认整合包列表只存公开展示字段。首次使用从内置目录取页，重启后优先使用上次核验过的页面。
use super::{Kind, Page, Project, Query, Source, modpack_index, modrinth, network};
use crate::{game, io, job::Job};
use anyhow::{Result, ensure};
use flate2::read::GzDecoder;
use serde_json::{Value, json};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
};

// 仅保留前 3 页。页码、每页条数和筛选必须完全吻合，搜索历史不会落盘。
const PAGES: usize = 3;
const MAX_PAGE: u64 = 512 * 1024;
type Key = (Source, usize);
/// 翻页预读只需判断是否有内置页，无需为了探测重新解压或读取磁盘。
pub(crate) fn has_home_page(query: &Query) -> bool {
    key(query).is_some()
}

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

/// 内置快照均为压缩的 JSON 数组。按条解析当前来源，内存中只保留匹配的一页。
/// 匹配后跳过余下内容，避免创建整套模组与版本对象，并保留 JSON 结构校验。
pub(super) fn bundled<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    matches: impl FnMut(&T) -> bool,
) -> Result<Option<T>> {
    use serde::de::{Deserializer, IgnoredAny, SeqAccess, Visitor};
    use std::marker::PhantomData;

    struct Find<T, F>(F, PhantomData<T>);
    impl<'de, T: serde::Deserialize<'de>, F: FnMut(&T) -> bool> Visitor<'de> for Find<T, F> {
        type Value = Option<T>;
        fn expecting(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            fmt.write_str("内置目录页面数组")
        }
        fn visit_seq<A: SeqAccess<'de>>(mut self, mut rows: A) -> Result<Option<T>, A::Error> {
            while let Some(page) = rows.next_element::<T>()? {
                if (self.0)(&page) {
                    while rows.next_element::<IgnoredAny>()?.is_some() {}
                    return Ok(Some(page));
                }
            }
            Ok(None)
        }
    }

    let input = std::io::BufReader::new(GzDecoder::new(bytes).take(16 * 1024 * 1024));
    let mut decoder = serde_json::Deserializer::from_reader(input);
    let page = decoder.deserialize_seq(Find(matches, PhantomData::<T>))?;
    decoder.end()?;
    Ok(page)
}

/// 每次只检查与当前查询对应的文件。文件损坏时退回内置快照，不打断后续在线更新。
pub(super) fn snapshot<T>(
    local: impl FnOnce() -> Result<Option<T>>,
    fallback: impl FnOnce() -> Result<Option<T>>,
) -> Option<T> {
    match local() {
        Ok(Some(page)) => return Some(page),
        Ok(None) => {}
        Err(error) => eprintln!("忽略无效的本地目录快照，{error:#}"),
    }
    fallback().unwrap_or_else(|error| {
        eprintln!("内置目录快照读取失败，{error:#}");
        None
    })
}

/// 读取操作由当前浏览请求的工作线程执行，页面随请求或浏览器释放。
pub(crate) fn home_page(root: &Path, query: &Query, job: &Job) -> Option<Page<Project>> {
    if query.kind != Kind::Pack {
        return super::content_home::get(root, query, job);
    }
    let id = key(query)?;
    snapshot(
        || {
            let file = path(root, id)?;
            if !file.try_exists()? {
                return Ok(None);
            }
            let bytes = io::read_limited(&file, MAX_PAGE)?;
            parse(id, &serde_json::from_slice(&bytes)?, job).map(Some)
        },
        || {
            let bytes: &[u8] = match id.0 {
                Source::CurseForge => include_bytes!("../../assets/catalog/packs-cf.gz"),
                Source::Modrinth => include_bytes!("../../assets/catalog/packs-mr.gz"),
                Source::Ftb => return Ok(None),
            };
            let mut index = 0;
            bundled::<Value>(bytes, |_| {
                let found = index == id.1;
                index += 1;
                found
            })?.map(|data| parse(id, &data, job)).transpose()
        },
    )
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
    parse(id, &data, job)?;
    let bytes = serde_json::to_vec(&data)?;
    ensure!(bytes.len() as u64 <= MAX_PAGE, "整合包推荐页超出缓存上限。");
    // 只串行化同一目录的写入，读取依靠原子替换。手动刷新后，迟到的旧请求不得覆盖刷新后的页面。
    static WRITER: Mutex<()> = Mutex::new(());
    let _writer = WRITER.lock().expect("推荐页写入锁异常");
    if job.cancelled() || network::revision() != revision {
        return Ok(());
    }
    io::write_atomic(&path(root, id)?, &bytes)
}

/// 无网络、无用户数据的冷启动检查。逐页验证推荐内容、缓存还原和不同查询之间的隔离。
#[cfg(test)]
#[test]
fn pack_home_opens_offline() -> Result<()> {
    let ctx = egui::Context::default();
    let job = Job::new(&ctx, "检查本地目录");
    let root = tempfile::tempdir()?;
    for source in [Source::CurseForge, Source::Modrinth] {
        let mut query = Query::packs(source);
        for index in 0..PAGES {
            query.offset = index * query.limit;
            let start = std::time::Instant::now();
            let page = home_page(root.path(), &query, &job).expect("推荐页必须立即可用");
            eprintln!(
                "{source:?} 第 {} 页读取耗时 {:?}",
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
        assert!(home_page(root.path(), &query, &job).is_none());
        query.offset = 0;
        query.term = "test".into();
        assert!(home_page(root.path(), &query, &job).is_none());
        query.term.clear();
        query.mc = "1.21.1".into();
        assert!(home_page(root.path(), &query, &job).is_none());
        query.mc.clear();
        query.kind = Kind::Mod;
        assert!(home_page(root.path(), &query, &job).is_none());
    }
    Ok(())
}
