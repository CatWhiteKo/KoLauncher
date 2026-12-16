//! 只缓存经过平台适配器核验的整页结果，不保存搜索历史到磁盘。
//! 项目列表与版本页分开存放。下载凭据、文件分发授权的批量查询不经过这里。
use super::{Kind, Page, Project, Query, Release, Source};
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

// 限定可保留的页面、行数据和时间，避免带大量截图、依赖清单的单个页面挤占内存。
const MAX_PAGES: usize = 12;
const MAX_WEIGHT: usize = 4 * 1024 * 1024;
const LIFETIME: Duration = Duration::from_secs(60);

struct Entry<T> {
    query: Query,
    project: String,
    page: Arc<Page<T>>,
    saved: Instant,
    weight: usize,
}

static PROJECTS: Mutex<VecDeque<Entry<Project>>> = Mutex::new(VecDeque::new());
static RELEASES: Mutex<VecDeque<Entry<Release>>> = Mutex::new(VecDeque::new());

pub(super) fn clear() {
    PROJECTS.lock().expect("项目页缓存锁异常").clear();
    RELEASES.lock().expect("版本页缓存锁异常").clear();
}

/// 页面只共享不可变行数据。在锁内取引用，解锁后再复制小型字段，前台命中时无需新建任务。
fn get<T: Clone>(
    store: &Mutex<VecDeque<Entry<T>>>,
    query: &Query,
    project: &str,
) -> Option<Page<T>> {
    let page = store
        .try_lock()
        .ok()?
        .iter()
        .rev()
        .find(|entry| {
            entry.project == project && entry.query == *query && entry.saved.elapsed() < LIFETIME
        })?
        .page
        .clone();
    Some((*page).clone())
}

/// 根据已解析的字段估计占用，不为计算大小重新序列化整页 JSON。
fn weight(value: &Value) -> usize {
    size_of::<Value>()
        + match value {
            Value::Array(items) => items.iter().map(weight).sum(),
            Value::Object(fields) => fields.iter().map(|(k, v)| 64 + k.len() + weight(v)).sum(),
            Value::String(s) => s.len(),
            _ => 0,
        }
}

fn keep<T: Clone>(
    store: &Mutex<VecDeque<Entry<T>>>,
    query: &Query,
    project: &str,
    page: &Page<T>,
    revision: u64,
    row_size: impl Fn(&T) -> usize,
) {
    if page.items.is_empty() {
        return;
    }
    let cost = page
        .items
        .iter()
        .map(|row| size_of::<T>() + row_size(row))
        .sum::<usize>();
    if cost > MAX_WEIGHT {
        return;
    }
    let entry = Entry {
        query: query.clone(),
        project: project.to_owned(),
        page: Arc::new(page.clone()),
        saved: Instant::now(),
        weight: cost,
    };
    let mut entries = store.lock().expect("整合包页面缓存锁异常");
    // 如果此时用户已刷新，就不能让先发出的慢请求把旧列表重新写入。
    if revision != super::network::revision() {
        return;
    }
    entries.retain(|e| e.saved.elapsed() < LIFETIME && (e.project != project || e.query != *query));
    let mut total = cost + entries.iter().map(|e| e.weight).sum::<usize>();
    while entries.len() >= MAX_PAGES || total > MAX_WEIGHT {
        total -= entries.pop_front().expect("缓存中仍有可淘汰页面").weight;
    }
    entries.push_back(entry);
}

/// ATLauncher 目录带有独立的本地实例信息，沿用其自身的读取及校验流程。
fn online_pack(query: &Query) -> bool {
    query.kind == Kind::Pack && query.source != Source::AtLauncher
}

pub(crate) fn cached_search(query: &Query) -> Option<Page<Project>> {
    if !online_pack(query) {
        return None;
    }
    get(&PROJECTS, query, "")
}

pub(super) fn remember(query: &Query, page: &Page<Project>, revision: u64) {
    if online_pack(query) {
        keep(&PROJECTS, query, "", page, revision, |p| {
            p.name.len()
                + p.id.len()
                + p.icon.len()
                + p.website.len()
                + p.description.len()
                + p.author.len()
                + weight(&p.data)
        });
    }
}

/// 版本查找还必须匹配所属项目，绝不跨项目或跨筛选条件复用下载记录。
pub(super) fn versions(
    query: &Query,
    project: &Project,
    job: &crate::job::Job,
) -> anyhow::Result<Page<Release>> {
    if query.kind != Kind::Pack {
        return super::curse::versions(query, project, job);
    }
    let revision = super::network::revision();
    if let Some(page) = get(&RELEASES, query, &project.id) {
        return Ok(page);
    }
    let page = super::curse::versions(query, project, job)?;
    job.check()?;
    keep(&RELEASES, query, &project.id, &page, revision, |r| {
        r.name.len()
            + r.id.len()
            + r.website.len()
            + r.mc.len()
            + r.loader.len()
            + r.project.len()
            + weight(&r.data)
    });
    Ok(page)
}
