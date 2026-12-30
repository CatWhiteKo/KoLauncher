//! 设置写入必须能在离页时取得最终结果，不能像可丢弃的查询任务一样随绘制状态一起取消。
use super::t;
use crate::job::Job;
use anyhow::{Context as _, Result};
use std::sync::mpsc;

// 只有取消检查本身可以产生此标记。普通读写错误即使恰好撞上点击停止，也必须如实交付。
#[derive(Debug)]
struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(t("操作已取消。", "Cancelled."))
    }
}

impl std::error::Error for Cancelled {}

pub(in crate::settings) fn check(job: &Job) -> Result<()> {
    job.check().map_err(|error| {
        if job.cancelled() {
            Cancelled.into()
        } else {
            error
        }
    })
}

pub(in crate::settings) fn commit(job: &Job) -> Result<()> {
    // 提交与停止共用 Job 的短锁；重复提交等其他异常不能被当成用户取消。
    job.commit().map_err(|error| {
        if job.cancelled() {
            Cancelled.into()
        } else {
            error
        }
    })
}

pub(in crate::settings) struct PendingWrite<Output> {
    pub(in crate::settings) job: Job,
    result: mpsc::Receiver<Result<Output>>,
}

impl<Output: Send + 'static> PendingWrite<Output> {
    pub(in crate::settings) fn start(
        ctx: &egui::Context,
        phase: &str,
        work: impl FnOnce(&Job) -> Result<Output> + Send + 'static,
    ) -> Result<Self> {
        // 每个编辑器最多持有一笔写入。使用独立的一次性结果通道，避免等待过程依赖 UI 回调。
        let ctx = ctx.clone();
        let job = Job::new(&ctx, phase);
        let worker = job.clone();
        let (send, result) = mpsc::channel();
        std::thread::Builder::new()
            .name("ko-options-write".into())
            .spawn(move || {
                let saved = work(&worker);
                // 先交付再要求重绘；接收端异常消失时不输出文件原文、动作或实例路径。
                if let Err(mpsc::SendError(Err(_))) = send.send(saved) {
                    eprintln!("游戏设置写入失败，原设置页已关闭。");
                }
                ctx.request_repaint();
            })?;
        Ok(Self { job, result })
    }

    pub(in crate::settings) fn take(slot: &mut Option<Self>, wait: bool) -> Result<Option<Output>> {
        let Some(pending) = slot.as_ref() else {
            return Ok(None);
        };
        // 普通帧只做非阻塞收取。启动取快照或撤回已发布的配置时，才需要等待明确的结束信号。
        let received = if wait {
            pending.result.recv().ok()
        } else {
            match pending.result.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => return Ok(None),
                Err(mpsc::TryRecvError::Disconnected) => None,
            }
        };
        // 仅最外层为取消标记时静默结束。若发布方附加了恢复失败的上下文，必须原样向调用方报告。
        *slot = None;
        match received.context(t(
            "游戏设置写入任务异常结束。",
            "Game settings task stopped unexpectedly.",
        ))? {
            Ok(output) => Ok(Some(output)),
            Err(error)
                if error
                    .chain()
                    .next()
                    .is_some_and(|cause| cause.is::<Cancelled>()) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}
