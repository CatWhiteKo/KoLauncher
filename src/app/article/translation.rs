//! 每个详情页独立管理一次翻译。只有点击按钮才能排队，翻页、重绘和浏览图片都不会发出翻译请求。
use super::*;
use std::sync::{Arc, Mutex};

const SEND_HINT: &str =
    "仅在点击后将整合包的公开介绍文字发送至哔哩哔哩 Index-Translate，翻译为简体中文。";

#[derive(Default)]
enum State {
    #[default]
    Original,
    // 正文未返回时不能直接拿列表摘要代替。保留本次点击，直到正文请求结束或用户取消。
    Queued,
    Running {
        task: Option<Task<Article>>,
        // 工作线程交付完整快照。界面未及时绘制时只保留最新一份，长文不会排队占满内存。
        latest: Arc<Mutex<Option<Article>>>,
    },
    Chinese,
    // 只在日志中保留底层错误，悬浮提示聚焦重试操作与发送范围。
    Failed,
}

#[derive(Default)]
pub(super) struct Translation {
    state: State,
    // 译文与原文共用图片和滚动位置，各自记录段落高度，切换时不用重排另一种语言。
    article: Option<Article>,
    heights: Vec<f32>,
    // 切换语言或收到新段落时，原来的滚动像素可能已经对应另一段文字。
    reflow: bool,
}

impl Translation {
    /// 换入网络新稿时废弃旧稿对应的译文。仅排队、尚未发送的用户请求可继续等待新稿。
    pub(super) fn replace_source(&mut self) {
        if !matches!(self.state, State::Queued) {
            *self = Self::default();
        }
    }

    pub(super) fn take_reflow(&mut self) -> bool {
        std::mem::take(&mut self.reflow)
    }

    pub(super) fn invalidate_layout(&mut self) {
        self.heights.fill(0.);
    }

    pub(super) fn visible(&mut self) -> Option<(&Article, &mut [f32])> {
        if matches!(self.state, State::Chinese | State::Running { .. }) {
            Some((self.article.as_ref()?, &mut self.heights))
        } else {
            None
        }
    }

    pub(super) fn cancel(&mut self) {
        // 放弃本轮任务和中间稿。Task 析构会取消后台请求，迟到的回调只持有本轮的独立槽位。
        // 已完成的译文则随原文一起保留，切走再回来无需重新发送。
        if matches!(self.state, State::Queued | State::Running { .. }) {
            *self = Self {
                reflow: self.article.is_some(),
                ..Self::default()
            };
        }
    }

    /// 操作区从官网入口向左排。返回按钮实际左沿，标题与作者栏据此截断并保留边距。
    pub(super) fn button(&mut self, ui: &Ui, right: f32, top: f32) -> f32 {
        let retry_hint;
        let (key, label, tooltip, tone, width) = match &self.state {
            State::Original if self.article.is_some() => {
                ("translate", "", "查看中文译文", Tone::Plain, 38.)
            }
            State::Original => ("translate", "", SEND_HINT, Tone::Plain, 38.),
            State::Queued => (
                "close",
                "等待中",
                "等待完整介绍，点击取消翻译",
                Tone::Active,
                86.,
            ),
            State::Running { .. } => ("close", "翻译中", "取消翻译", Tone::Active, 86.),
            State::Chinese => ("translate", "", "查看原文", Tone::Active, 38.),
            State::Failed => {
                retry_hint = format!("点击重试翻译\n{SEND_HINT}");
                ("refresh", "翻译失败", retry_hint.as_str(), Tone::Plain, 98.)
            }
        };
        let area = rect(right - width, top, width, 39.);
        let response = btn(ui, area, key, label, tooltip, tone);
        if matches!(self.state, State::Queued | State::Running { .. }) {
            // 请求尚无可量化进度时使用等待动画，首批完成后按已翻译的实际进度绘制。
            let ratio = match &self.state {
                State::Running {
                    task: Some(task), ..
                } => {
                    let progress = task.job.snapshot();
                    (progress.total > 0 && progress.done > 0)
                        .then(|| progress.done as f32 / progress.total as f32)
                }
                _ => None,
            };
            let bar = rect(area.left() + 8., area.bottom() - 6., width - 16., 3.);
            ui.painter().rect_filled(bar, CORNER_RADIUS, OUTLINE);
            liquid::progress(ui, response.id.with("translate-progress"), bar, ratio, MINT);
        }
        if response.clicked() {
            self.reflow = self.article.is_some();
            match self.state {
                State::Queued | State::Running { .. } => self.cancel(),
                State::Chinese => self.state = State::Original,
                State::Original if self.article.is_some() => self.state = State::Chinese,
                State::Original | State::Failed => self.state = State::Queued,
            }
            ui.ctx().request_repaint();
        }
        area.left()
    }

    pub(super) fn poll(
        &mut self,
        ctx: &Context,
        original: &Article,
        gallery: Option<&[Picture]>,
        measured: &[f32],
        summary: &str,
        first_text: usize,
    ) {
        if matches!(self.state, State::Queued) {
            let mut article = original.clone();
            // 正文可以早于原站截图抵达。只在用户确实启动翻译时合并图注。
            if let Some(pictures) = gallery {
                article.gallery = pictures.to_vec();
            }
            let summary = summary.to_owned();
            let latest = Arc::new(Mutex::new(None));
            let output = latest.clone();
            let task = Task::start(ctx, "翻译整合包介绍", move |job| {
                packs::translation::chinese(article, summary, first_text, job, |snapshot| {
                    // 只在替换快照时加锁，网络请求、正文翻译和旧内容回收都在锁外执行。
                    let old = output.lock().expect("译文快照锁异常").replace(snapshot);
                    drop(old);
                })
            });
            self.state = State::Running {
                task: Some(task),
                latest,
            };
        }
        let State::Running { task, latest } = &mut self.state else {
            return;
        };
        // 终态优先于快照，最后一批结果不会被前一批覆盖。失败只切回原文，重试仍需主动点击。
        match Task::take(task) {
            Some(Ok(article)) => {
                self.publish(article, original, measured);
                self.state = State::Chinese;
                // 工具栏在正文之前绘制，补一帧让取消入口及时换回语言切换。
                ctx.request_repaint();
            }
            Some(Err(error)) => {
                eprintln!("整合包介绍翻译失败，{error:#}");
                self.cancel();
                self.state = State::Failed;
                ctx.request_repaint();
            }
            None => {
                let snapshot = latest.lock().expect("译文快照锁异常").take();
                if let Some(article) = snapshot {
                    self.publish(article, original, measured);
                }
            }
        }
    }

    fn publish(&mut self, next: Article, original: &Article, measured: &[f32]) {
        // 翻译保留原有图文结构。只让本批新译的段落重新测量，避免反复排版整篇文章或重置滚动条。
        let previous = self.article.as_ref().unwrap_or(original);
        if previous.blocks.len() == next.blocks.len() {
            // 第一批先继承原文已经测量好的尺寸，滚出屏幕的图片也保持原来的高度。
            if self.article.is_none() {
                self.heights = measured.to_vec();
            }
            for ((old, new), height) in previous
                .blocks
                .iter()
                .zip(&next.blocks)
                .zip(&mut self.heights)
            {
                if let (Block::Text(a), Block::Text(b)) = (old, new)
                    && !a
                        .spans
                        .iter()
                        .map(|s| &s.text)
                        .eq(b.spans.iter().map(|s| &s.text))
                {
                    *height = 0.;
                    self.reflow = true;
                }
            }
        } else {
            // 只有摘要时，译文会多出一个正文段落，不能沿用原文的空高度表。
            self.heights = vec![0.; next.blocks.len()];
            self.reflow = true;
        }
        self.article = Some(next);
    }
}
