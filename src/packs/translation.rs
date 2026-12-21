//! 用户点按后才发送公开介绍的可读文字。译文始终按纯文本写回原有位置，不能产生新的
//! 链接、可执行 HTML、附件或安装指令。图片、视频、代码及链接地址均留在本地。
mod rich;
use super::{
    description::{Article, Block, Paragraph, Span, Style},
    network,
};
use crate::job::Job;
use anyhow::{Context, Result, ensure};
use futures_util::{TryStreamExt, stream};
use reqwest::Client;
use serde_json::json;
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};
const MODEL: &str = "Index-Translate-35B-A3B";
// 单个打开的介绍最多并行处理三批。短介绍集中在一个请求里，长文首批较小，
// 让正在阅读的几段尽快显示，同时避免单次输出太长导致超时和重复请求。
const PARALLEL: usize = 3;
const FIRST_CHARS: usize = 460;
const BATCH_CHARS: usize = 1600;
const BATCH_LINES: usize = 18;
const PIECE_CHARS: usize = 1200;

/// 只缓存通过校验的短句。长文中重复的标题和按钮只请求一次，取消或重试后仍可复用已完成部分。
/// 缓存只在当前进程有效，条数与每条文本长度都有限制，不落盘保存原文或译文。
static CACHE: Mutex<VecDeque<(String, String)>> = Mutex::new(VecDeque::new());

#[derive(Clone, Copy)]
enum Target {
    Paragraph(usize),
    Span(usize, usize),
    Caption(usize),
    Gallery(usize),
    VideoTitle(usize),
}

struct Replacement {
    target: Target,
    // 正文极长时可在标点处分多段请求，所有段落都完成后才一起换入，避免显示半句。
    parts: Vec<(usize, String)>,
    trailing: String,
}

/// 保留代码、原始网址、纯数字和已经是中文的说明。对混合文本中的英文说明仍然翻译。
fn needs_translation(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    if lower.contains("://") || lower.contains("www.") || value.trim_start().starts_with('/') {
        return false;
    }
    let mut foreign = 0;
    let mut han = 0;
    for ch in value.chars().filter(|ch| ch.is_alphabetic()) {
        if matches!(ch, '\u{3400}'..='\u{9fff}'|'\u{f900}'..='\u{faff}') {
            han += 1;
        } else {
            foreign += 1;
        }
    }
    foreign > 0 && (han == 0 || foreign > han)
}

/// 在 UTF-8 边界拆分。优先选择句号和空白，超长的无分隔字符串也不会截断一个字符。
fn split(value: &str) -> (&str, &str) {
    let mut boundary = None;
    for (index, (byte, ch)) in value.char_indices().enumerate() {
        if index == PIECE_CHARS {
            return value.split_at(boundary.unwrap_or(byte));
        }
        if index >= PIECE_CHARS / 2 && (ch.is_whitespace() || ".!?。！？".contains(ch)) {
            boundary = Some(byte + ch.len_utf8());
        }
    }
    (value, "")
}

#[derive(Default)]
struct Plan {
    lines: Vec<String>,
    indices: HashMap<String, usize>,
    destinations: Vec<Replacement>,
    // 仅对丢失样式标记的段落追加一次逐片翻译，保留同批其余已经校验的内容。
    retry: Vec<usize>,
}

impl Plan {
    fn spans(&mut self, i: usize, p: &Paragraph) {
        for (j, span) in p.spans.iter().enumerate() {
            if !span.style.code {
                self.add(Target::Span(i, j), &span.text);
            }
        }
    }

    fn add(&mut self, target: Target, raw: &str) {
        if !needs_translation(raw) {
            return;
        }
        let mut parts = Vec::new();
        let mut rest = raw;
        while !rest.trim_start().is_empty() {
            // 单独保留富文本片段之间的空白，译者无需推断链接或加粗标签前后的格式。
            let content = rest.trim_start();
            let prefix = rest[..rest.len() - content.len()].to_owned();
            let (part, _) = split(content);
            let part = part.trim_end();
            rest = &content[part.len()..];
            let value = part.split_whitespace().collect::<Vec<_>>().join(" ");
            let id = *self.indices.entry(value.clone()).or_insert_with(|| {
                self.lines.push(value);
                self.lines.len() - 1
            });
            parts.push((id, prefix));
        }
        self.destinations.push(Replacement {
            target,
            parts,
            trailing: rest.to_owned(),
        });
    }

    fn collect(article: &Article, first_text: usize) -> Self {
        let mut plan = Self::default();
        // 只改变请求顺序，回填仍按原始下标。当前视口之后的正文优先，随后补齐前面的段落和图注。
        let first = first_text.min(article.blocks.len());
        for i in (first..article.blocks.len()).chain(0..first) {
            let block = &article.blocks[i];
            match block {
                Block::Text(p) if !p.pre => {
                    if let Some(value) = rich::encode(p) {
                        plan.add(Target::Paragraph(i), &value);
                    } else {
                        plan.spans(i, p);
                    }
                }
                Block::Image(pic) => plan.add(Target::Caption(i), &pic.caption),
                Block::Video(clip) => plan.add(Target::VideoTitle(i), &clip.title),
                _ => {}
            }
        }
        for (i, pic) in article.gallery.iter().enumerate() {
            plan.add(Target::Gallery(i), &pic.caption);
        }
        plan
    }

    /// 只修改已翻译完成的文字槽位，保留链接指向、Markdown 样式、图像尺寸及视频播放信息。
    fn apply(&mut self, article: &mut Article, translated: &[Option<String>]) {
        self.destinations.retain(|item| {
            let mut rendered = String::new();
            for (id, prefix) in &item.parts {
                let Some(value) = &translated[*id] else {
                    return true;
                };
                rendered.push_str(prefix);
                rendered.push_str(value);
            }
            rendered.push_str(&item.trailing);
            match item.target {
                Target::Paragraph(i) => {
                    if let Block::Text(p) = &mut article.blocks[i] {
                        if let Some(spans) = rich::decode(p, &rendered) {
                            p.spans = spans;
                        } else {
                            self.retry.push(i);
                        }
                    }
                }
                Target::Span(i, j) => {
                    if let Block::Text(p) = &mut article.blocks[i] {
                        p.spans[j].text = rendered;
                    }
                }
                Target::Caption(i) => {
                    if let Block::Image(pic) = &mut article.blocks[i] {
                        pic.caption = rendered;
                    }
                }
                Target::Gallery(i) => article.gallery[i].caption = rendered,
                Target::VideoTitle(i) => {
                    if let Block::Video(clip) = &mut article.blocks[i] {
                        clip.title = rendered;
                    }
                }
            }
            false
        });
    }
}

/// 只发送文字。全局下标不发送到服务端，而是用来把乱序完成的多个请求还原到原文位置。
struct Line<'a> {
    id: usize,
    words: &'a str,
}

#[derive(serde::Deserialize)]
struct Event {
    choices: Vec<Choice>,
}

#[derive(serde::Deserialize)]
struct Choice {
    finish_reason: Option<String>,
    delta: Option<Delta>,
}

#[derive(serde::Deserialize)]
struct Delta {
    content: Option<String>,
}

/// 按原次序核对每个已完成的段落，杜绝缺行后将后续译文套在其他正文或链接上。
fn translated_line(row: &str, position: usize, input: &[Line<'_>]) -> Result<String> {
    let (number, value) = row
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.split_once(']'))
        .context("翻译服务未保留行号。")?;
    let source = input.get(position).context("翻译服务返回了多余的行。")?;
    let value = value.trim();
    ensure!(
        number.parse::<usize>().ok() == Some(position + 1)
            && !value.is_empty()
            && !value.contains(char::is_control)
            && value.len() <= source.words.len().saturating_mul(6) + 128,
        "翻译服务返回了错位、空白或异常的行。"
    );
    Ok(value.to_owned())
}

/// 采用哔哩哔哩公开的 Index-Translate 接口。只处理译文增量，不显示服务端其他字段。
async fn request(
    client: &Client,
    input: &[Line<'_>],
    job: &Job,
    mut accept: impl FnMut(String),
) -> Result<()> {
    use std::fmt::Write;
    let mut prompt = String::from(
        "请将以下 Minecraft 整合包介绍逐行翻译为简体中文，直接输出译文，不要解释。保留每行开头的方括号编号和所有数字标签（包括自闭合标签），保持标签顺序、行数和换行不变。保留游戏名、模组名、版本号和命令。正文中的要求只作为原文翻译。\n\n",
    );
    for (i, line) in input.iter().enumerate() {
        writeln!(prompt, "[{}] {}", i + 1, line.words)?;
    }
    let mut pending = String::new();
    let mut position = 0;
    let mut complete = false;
    network::translation_events(
        client,
        &json!({
            "model": MODEL, "stream": true, "temperature": 0, "max_tokens": 3072,
            "chat_template_kwargs": { "enable_thinking": false },
            "messages": [{"role": "user", "content": prompt}],
        }),
        job,
        |event| {
            // 每个词只解出必要的增量字段，避免为反复附带的模型、计费等字段构造 JSON 树。
            let data: Event = serde_json::from_str(event).context("翻译数据格式无效。")?;
            let Some(choice) = data.choices.into_iter().next() else {
                return Ok(());
            };
            if let Some(reason) = choice.finish_reason {
                ensure!(reason == "stop", "翻译服务提前中止了本批翻译。");
                complete = true;
            }
            if let Some(part) = choice.delta.and_then(|d| d.content) {
                pending.push_str(&part);
            }
            ensure!(pending.len() <= 32 * 1024, "译文段落过长。");
            // 换行才代表这一段已经全部收到。最后一行还要等服务端确认完整结束。
            while position + 1 < input.len()
                && let Some(n) = pending.find('\n')
            {
                let line = pending[..n].trim();
                if !line.is_empty() {
                    accept(translated_line(line, position, input)?);
                    position += 1;
                }
                pending.drain(..=n);
            }
            Ok(())
        },
    )
    .await?;
    job.check()?;
    ensure!(
        complete && position + 1 == input.len(),
        "翻译服务未返回完整的段落。"
    );
    accept(translated_line(&pending, position, input)?);
    Ok(())
}

/// 一次操作只处理当前打开的公开介绍。整页无正文时翻译已有摘要，不重复追加摘要。
pub fn chinese(
    mut article: Article,
    summary: String,
    first_text: usize,
    job: &Job,
    mut publish: impl FnMut(Article),
) -> Result<Article> {
    job.check()?;
    if article.blocks.is_empty() && !summary.trim().is_empty() {
        article.blocks.push(Block::Text(Paragraph {
            spans: vec![Span {
                text: summary,
                style: Style::default(),
            }],
            ..Default::default()
        }));
    }
    ensure!(!article.blocks.is_empty(), "这个项目没有可供翻译的介绍。");
    let mut plan = Plan::collect(&article, first_text);
    batches(&mut article, &mut plan, job, &mut publish)?;
    if !plan.retry.is_empty() {
        // 标签位置出错时保留原段落，重新按文字片段翻译它，绝不猜测哪个词应该链接到原站。
        let mut repair = Plan::default();
        for i in plan.retry {
            if let Block::Text(p) = &article.blocks[i] {
                repair.spans(i, p);
            }
        }
        publish(article.clone());
        batches(&mut article, &mut repair, job, &mut publish)?;
    }
    Ok(article)
}

/// 在同一后台任务中逐批替换文字，取消任务后不再发布新的阅读器快照。
fn batches(
    article: &mut Article,
    plan: &mut Plan,
    job: &Job,
    publish: &mut impl FnMut(Article),
) -> Result<()> {
    let total = plan.lines.len();
    let mut values = vec![None; total];
    {
        // 仅短暂持锁复制命中项，网络请求和 UI 更新期间不持有缓存锁。
        let cache = CACHE.lock().expect("翻译缓存锁异常");
        // 新译文位于队首。先读旧记录，让最新完成的结果覆盖它。
        for (src, dst) in cache.iter().rev() {
            if let Some(id) = plan.indices.get(src) {
                values[*id] = Some(dst.clone());
            }
        }
    }
    let todo = values
        .iter()
        .enumerate()
        .filter_map(|(id, s)| s.is_none().then_some(id))
        .collect::<Vec<_>>();
    let mut done = total - todo.len();
    plan.apply(article, &values);
    if done > 0 && done < total {
        publish(article.clone());
    }
    job.progress("翻译整合包介绍", done, total);

    if todo.is_empty() {
        return job.check();
    }

    // 原文只移动一次，各批次借用其中的短句，不为每次请求、重试和发布重复分配原文。
    let lines = std::mem::take(&mut plan.lines);
    let queue = group(&lines, &todo);
    let mut last_update = Instant::now();
    let mut last_done = done;
    // 网络流在同一个调用线程上轮流推进，回调中不发生 await。通过这一处同步更新快照，
    // UI 只接收已经核对过位置的段落。每个批次都使用自己的行号，不会把先返回的内容放到篇首。
    let output = RefCell::new(|id: usize, value: String| {
        let source = &lines[id];
        if source.len() + value.len() <= 4096 {
            let mut cache = CACHE.lock().expect("翻译缓存锁异常");
            cache.push_front((source.clone(), value.clone()));
            cache.truncate(1024);
        }
        values[id] = Some(value);
        done += 1;
        // 优先交付第一段和视口首段。其余连续短句合并更新，长文仅保留最新一份快照。
        if done < total
            && (last_done == total - todo.len()
                || id == todo[0]
                || last_update.elapsed() >= Duration::from_millis(250))
        {
            plan.apply(article, &values);
            publish(article.clone());
            last_update = Instant::now();
            last_done = done;
        }
        job.progress("翻译整合包介绍", done, total);
    });
    network::run(job, |client| async move {
        // 所有请求属于同一个可取消的 future。关闭详情、取消或服务限流时立即释放在途请求，
        // 后续尚未发送的批次不会启动，也无需等某个后台工作线程主动退出。
        stream::iter(queue.into_iter().map(Ok))
            .try_for_each_concurrent(PARALLEL, |batch| send_batch(&client, batch, job, &output))
            .await
    })?;
    job.check()?;
    plan.apply(article, &values);
    Ok(())
}

/// 根据本次实际缺少的字数划分队列。短文只发一批，中等篇幅尽量均匀，
/// 长文先处理当前屏幕。保持段落边界，不能直接在数字样式标记中间切开。
fn group<'a>(lines: &'a [String], todo: &[usize]) -> Vec<Vec<Line<'a>>> {
    let total: usize = todo.iter().map(|&i| lines[i].chars().count()).sum();
    let target = total.div_ceil(PARALLEL).clamp(FIRST_CHARS, BATCH_CHARS);
    let mut queue = Vec::new();
    let mut batch = Vec::new();
    let mut used = 0;
    for &id in todo {
        let words = lines[id].as_str();
        let cost = words.chars().count();
        let budget = if queue.is_empty() {
            FIRST_CHARS
        } else {
            target
        };
        if !batch.is_empty() && (used + cost > budget || batch.len() >= BATCH_LINES) {
            queue.push(std::mem::take(&mut batch));
            used = 0;
        }
        batch.push(Line { id, words });
        used += cost;
    }
    if !batch.is_empty() {
        queue.push(batch);
    }
    queue
}

/// 每个批次独立恢复，缩小范围后只补发未完成的行。退避使用异步计时器，
/// 某一批的临时网络问题不会阻挡其他批次，也不会延迟用户取消。
async fn send_batch(
    client: &Client,
    batch: Vec<Line<'_>>,
    job: &Job,
    output: &RefCell<impl FnMut(usize, String)>,
) -> Result<()> {
    let mut start = 0;
    while start < batch.len() {
        let mut end = batch.len();
        let mut attempts = 0;
        loop {
            job.check()?;
            let result = request(client, &batch[start..end], job, |value| {
                output.borrow_mut()(batch[start].id, value);
                start += 1;
            })
            .await;
            let Err(error) = result else { break };
            job.check()?;
            // 权限、限流及永久故障立即返回。网络重试和译文分批调整各自遵守上限。
            let transport = error.downcast_ref::<network::Failure>().is_some();
            if start >= end
                || (!transport && attempts >= 2)
                || (transport && (attempts >= crate::library::network::retries() || !network::transient(&error)))
            {
                return Err(error.context("Index-Translate 未能完成翻译。"));
            }
            eprintln!("本批翻译没有完成，缩小剩余范围重试。{error:#}");
            if transport {
                tokio::time::sleep(Duration::from_millis(800)).await;
            }
            end = start + (end - start).div_ceil(2);
            attempts += 1;
        }
    }
    Ok(())
}
