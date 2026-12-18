//! 仅供详情阅读器使用。内存共享解析好的不可变正文，磁盘只保留有限的展示字段。
//! 缓存永远不能提供项目确认、下载许可、版本、文件地址或启动参数。
use super::{
    Article, Block, Job, Picture, Project, Source, curse, gallery, metadata, network, picture,
    render, text, web_link,
};
use crate::{game, io};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::{Duration, Instant},
};

// 缓存按实际段落、链接和图片内存计费，避免长文挤占其余目录或纹理预算。
const MAX_ARTICLES: usize = 24;
const MAX_WEIGHT: usize = 8 * 1024 * 1024;
const MAX_FILE: u64 = 1024 * 1024;
const LIFETIME: Duration = Duration::from_secs(180);

struct Entry {
    root: PathBuf,
    key: String,
    revision: u64,
    saved: Instant,
    article: Arc<Article>,
    weight: usize,
}

static ARTICLES: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

/// 悬停和打开详情只在相同项目、相同刷新轮次下共用请求。锁仅由工作线程等待，
/// 不同项目可并行，取消预取后，真正打开页面的任务仍可接手重新加载。
type Pending = HashMap<(PathBuf, String, u64), Weak<Mutex<()>>>;
static PENDING: LazyLock<Mutex<Pending>> = LazyLock::new(Mutex::default);

fn key(project: &Project) -> String {
    format!("{:?}:{:?}:{}", project.source, project.kind, project.id)
}

fn picture_weight(pic: &Picture) -> usize {
    pic.url.capacity()
        + pic.preview.capacity()
        + pic.caption.capacity()
        + pic.link.as_ref().map_or(0, |url| url.len() + 16)
}

fn weight(article: &Article) -> usize {
    // 链接可能在多个字形片段之间共享，这里按每次出现都收费，宁可提前淘汰。
    let mut bytes = size_of::<Article>()
        + article.gallery.capacity() * size_of::<Picture>()
        + article.blocks.capacity() * size_of::<Block>()
        + article.gallery.iter().map(picture_weight).sum::<usize>();
    for block in &article.blocks {
        bytes += match block {
            Block::Text(p) => {
                p.spans.capacity() * size_of::<super::Span>()
                    + p.spans
                        .iter()
                        .map(|span| {
                            span.text.capacity()
                                + span.style.link.as_ref().map_or(0, |url| url.len() + 16)
                        })
                        .sum::<usize>()
            }
            Block::Image(pic) => picture_weight(pic),
            Block::Video(clip) => {
                clip.title.capacity()
                    + clip.source.capacity()
                    + clip.website.capacity()
                    + clip.poster.as_ref().map_or(0, picture_weight)
            }
            Block::Rule => 0,
        };
    }
    bytes
}

/// 仅在进入项目时查询。前台不等磁盘、网络或解析，命中后只增加一次引用计数。
pub(crate) fn cached(root: &Path, project: &Project) -> Option<Arc<Article>> {
    let revision = network::revision();
    let id = key(project);
    let articles = ARTICLES.try_lock().ok()?;
    let entry = articles.iter().rev().find(|entry| {
        entry.revision == revision
            && entry.root == root
            && entry.key == id
            && entry.saved.elapsed() < LIFETIME
    })?;
    Some(entry.article.clone())
}

fn remember(root: &Path, id: &str, revision: u64, article: &Arc<Article>) {
    let cost = weight(article);
    if cost > MAX_WEIGHT {
        return;
    }
    let mut articles = ARTICLES.lock().expect("正文缓存锁异常");
    if revision != network::revision() {
        return;
    }
    articles.retain(|entry| {
        entry.revision == revision
            && entry.saved.elapsed() < LIFETIME
            && (entry.key != id || entry.root != root)
    });
    let mut total = cost + articles.iter().map(|entry| entry.weight).sum::<usize>();
    while articles.len() >= MAX_ARTICLES || total > MAX_WEIGHT {
        total -= articles.pop_front().expect("仍有可淘汰的正文").weight;
    }
    articles.push_back(Entry {
        root: root.to_owned(),
        key: id.to_owned(),
        revision,
        saved: Instant::now(),
        article: article.clone(),
        weight: cost,
    });
}

/// 仅保存作者原文、已筛选的图库字段和四个公开支持链接。恢复时重新解析原文，
/// 不能从磁盘反序列化可直接播放的视频、跳转链接或任意上游项目对象。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    key: String,
    body: String,
    gallery: Vec<[String; 3]>,
    links: [String; 4],
}

const SUPPORT: [&str; 4] = ["wiki_url", "source_url", "issues_url", "discord_url"];

fn path(root: &Path, id: &str) -> Result<PathBuf> {
    // 摘要首字节决定固定的 256 个槽位，最多 256 MiB，无需扫描目录或删除其他文件。
    // 发生碰撞时仍要逐字比对来源、分类和完整项目编号，不能把别人的正文交给当前页面。
    let slot = Sha256::digest(id.as_bytes())[0];
    game::checked_path(
        root,
        &format!("cache/project-articles/{slot:02x}.json"),
        false,
    )
}

/// 只在后台任务内读取。磁盘结果只能临时展示，不会命中联网任务的内存缓存。
pub(crate) fn restore(root: &Path, project: &Project, job: &Job) -> Result<Option<Arc<Article>>> {
    job.check()?;
    let id = key(project);
    let file = path(root, &id)?;
    if !file.try_exists()? {
        return Ok(None);
    }
    let snapshot: Snapshot = serde_json::from_slice(&io::read_limited(&file, MAX_FILE)?)?;
    if snapshot.key != id {
        return Ok(None);
    }
    ensure!(
        snapshot.gallery.len() <= 24 && snapshot.body.len() <= 512 * 1024,
        "正文缓存超出限制。"
    );
    // 构造与在线图库相同的最小输入，重新执行图片来源白名单、标题截断和预览图校验。
    let pictures = snapshot
        .gallery
        .into_iter()
        .filter_map(|[url, preview, caption]| {
            picture(
                project.source,
                &json!({"raw_url":url, "url":preview, "title":caption}),
            )
        })
        .collect();
    let mut data = Value::Null;
    for (field, link) in SUPPORT.into_iter().zip(snapshot.links) {
        data[field] = Value::String(link);
    }
    let article = render(project, &snapshot.body, pictures, &data, job)?;
    ensure!(article.error.is_none(), "正文缓存无法安全排版。");
    Ok(Some(Arc::new(article)))
}

fn save(
    root: &Path,
    id: String,
    revision: u64,
    article: &Article,
    body: &str,
    data: &Value,
    job: &Job,
) -> Result<()> {
    // 不持有内存缓存锁写文件。先生成干净的展示副本，再原子替换对应槽位。
    let file = path(root, &id)?;
    let snapshot = Snapshot {
        key: id,
        body: body.to_owned(),
        gallery: article
            .gallery
            .iter()
            .map(|pic| [pic.url.clone(), pic.preview.clone(), pic.caption.clone()])
            .collect(),
        links: SUPPORT.map(|field| {
            web_link(text(&data[field]), None).map_or_else(String::new, |url| url.to_string())
        }),
    };
    let bytes = serde_json::to_vec(&snapshot)?;
    ensure!(
        bytes.len() as u64 <= MAX_FILE,
        "正文副本过大，跳过磁盘缓存。"
    );
    // 只串行化最终写入，确保刷新前发出的慢请求无法覆盖刷新后的新快照。
    static WRITER: Mutex<()> = Mutex::new(());
    let _writer = WRITER.lock().expect("正文快照锁异常");
    job.check()?;
    if revision == network::revision() {
        io::write_atomic(&file, &bytes)?;
    }
    Ok(())
}

/// 在线读取与磁盘恢复互不依赖。只有成功完成排版的响应可以进入内存和磁盘。
pub(crate) fn load(root: &Path, project: &Project, job: &Job) -> Result<Arc<Article>> {
    job.check()?;
    let revision = network::revision();
    let id = key(project);
    let gate = {
        let mut pending = PENDING.lock().expect("正文请求锁异常");
        pending.retain(|_, task| task.strong_count() > 0);
        let slot = pending
            .entry((root.to_owned(), id.clone(), revision))
            .or_default();
        slot.upgrade().unwrap_or_else(|| {
            let active = Arc::new(Mutex::new(()));
            *slot = Arc::downgrade(&active);
            active
        })
    };
    let _guard = gate.lock().expect("正文读取锁异常");
    job.check()?;
    if let Some(article) = cached(root, project) {
        return Ok(article);
    }
    // CurseForge 的正文接口独立核对数字编号，CFWidget 还核对游戏和类别。
    // 对索引条目跳过 metadata，避免等到原站项目确认才开始下载正文。
    let data = if project.needs_confirmation() {
        Arc::new(Value::Null)
    } else {
        metadata(project, job)?
    };
    let pictures = gallery(project.source, &data, false);
    let html;
    let body = match project.source {
        Source::CurseForge => {
            html = curse::description(project, job)?;
            html.as_str()
        }
        Source::Modrinth => text(&data["body"]),
        Source::Ftb => text(&data["description"]),
    };
    let article = Arc::new(render(project, body, pictures, &data, job)?);
    job.check()?;
    if article.error.is_none() && revision == network::revision() {
        remember(root, &id, revision, &article);
        if let Err(error) = save(root, id, revision, &article, body, &data, job) {
            job.check()?;
            eprintln!("保存项目介绍失败，仍使用已加载的正文，{error:#}");
        }
    }
    Ok(article)
}

/// 悬停只预取独立的公开正文。FTB 的正文和版本共用清单，等用户打开时再读取。
pub(crate) fn prefetch_article(root: &Path, project: &Project, job: &Job) -> Result<()> {
    if project.source != Source::Ftb {
        let article = load(root, project, job)?;
        if let Some(error) = &article.error {
            anyhow::bail!("预取项目介绍失败，{error}");
        }
    }
    Ok(())
}
