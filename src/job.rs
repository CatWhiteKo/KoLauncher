//! 后台任务的取消与提交。整批操作共享取消开关，每个子项独立进入不可打断的提交阶段。
mod install;
mod flow;
pub(crate) use flow::Connection;
pub use install::{FileAction, FileProgress, InstallDetails, TrackedFile};

use anyhow::{Result, anyhow, ensure};
use egui::Context;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Job(Arc<State>);
struct State {
    // 复制句柄时共享当前项的提交状态。创建下一项时仅继承批次，不继承上一项的提交许可。
    group: Arc<Group>,
    committed: AtomicBool,
    batch: Option<Batch>,
}

struct Group {
    flow: flow::Flow,
    // 下载源与任务创建时的选择一致，批次内的加载器和原版文件遵守同一偏好。
    sources: crate::game::DownloadSources,
    // 同一批次的子项共用实时上限。后台只读数值，不读取或改写主窗口的配置文件。
    downloads: tokio::sync::watch::Receiver<usize>,
    // 只统计游戏队列的传输，不把同一任务后续解包、校验或其他平台的请求计入网络反馈。
    game_network: GameNetwork,
    // 只有取消或开始提交才需要这把短锁。网络、哈希、磁盘写入和 UI 重绘都在锁外执行。
    transition: Mutex<()>,
    cancelled: AtomicBool,
    progress: Mutex<Progress>,
    // 只为整合包任务按需分配明细。普通搜索、登录及游戏运行不保留历史。
    install: OnceLock<Mutex<InstallDetails>>,
    context: Context,
}

#[derive(Default)]
struct GameNetwork {
    bytes: AtomicU64,
    timeouts: AtomicU64,
    throttled: AtomicU64,
    slots: AtomicUsize,
}

struct Batch {
    label: String,
    index: usize,
    total: usize,
}

#[derive(Clone)]
pub struct Progress {
    pub phase: String,
    pub done: usize,
    pub total: usize,
    // 字节进度保留原始精度，避免把小包的 KiB 数误作文件个数。
    pub bytes: Option<(u64, u64)>,
    reported: Instant,
}

impl Job {
    pub(crate) fn new(context: &Context, phase: &str) -> Self {
        Self::with_download_limit(context, phase, crate::io::DEFAULT_DOWNLOAD_PARALLELISM)
    }

    pub(crate) fn with_download_limit(context: &Context, phase: &str, limit: usize) -> Self {
        // 非下载任务与独立测试无需订阅全局设置，保留固定值也能使用相同的工作队列。
        Self::with_downloads(context, phase, tokio::sync::watch::channel(limit).1)
    }

    pub(crate) fn with_downloads(
        context: &Context,
        phase: &str,
        downloads: tokio::sync::watch::Receiver<usize>,
    ) -> Self {
        Self::with_download_settings(context, phase, downloads, crate::game::DownloadSources::Uniform(false))
    }

    pub(crate) fn with_download_settings(
        context: &Context,
        phase: &str,
        downloads: tokio::sync::watch::Receiver<usize>,
        sources: crate::game::DownloadSources,
    ) -> Self {
        // 每个顶层任务独占一组进度和取消状态，工作线程只通知重绘，不直接修改前台选择。
        let group = Arc::new(Group {
            flow: flow::Flow::default(),
            sources,
            downloads,
            game_network: GameNetwork::default(),
            transition: Mutex::new(()),
            cancelled: AtomicBool::new(false),
            progress: Mutex::new(Progress {
                phase: phase.to_owned(),
                done: 0,
                total: 0,
                bytes: None,
                reported: Instant::now(),
            }),
            install: OnceLock::new(),
            context: context.clone(),
        });
        Self(Arc::new(State {
            group,
            committed: AtomicBool::new(false),
            batch: None,
        }))
    }

    pub fn download_parallelism(&self) -> usize {
        *self.0.group.downloads.borrow()
    }

    pub fn mirror(&self) -> bool {
        self.download_sources().mirror(crate::game::DownloadKind::Maven)
    }

    pub(crate) fn download_sources(&self) -> crate::game::DownloadSources {
        self.0.group.sources
    }

    pub fn download_limits(&self) -> tokio::sync::watch::Receiver<usize> {
        self.0.group.downloads.clone()
    }

    pub(crate) fn game_bytes(&self, bytes: u64) {
        self.0.group.game_network.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    pub(crate) fn game_network_error(&self, throttled: bool) {
        let net = &self.0.group.game_network;
        let count = if throttled { &net.throttled } else { &net.timeouts };
        count.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn game_network_totals(&self) -> (u64, u64, u64) {
        let net = &self.0.group.game_network;
        (net.bytes.load(Ordering::Relaxed), net.timeouts.load(Ordering::Relaxed), net.throttled.load(Ordering::Relaxed))
    }

    pub(crate) fn set_game_slots(&self, value: usize) {
        self.0.group.game_network.slots.store(value, Ordering::Relaxed);
    }

    pub(crate) fn game_slots(&self) -> Option<usize> {
        let value = self.0.group.game_network.slots.load(Ordering::Relaxed);
        (value > 0).then_some(value)
    }

    /// 批量操作逐个调用单项接口，序号从 1 开始。句柄本身不创建线程，当前项的提交或回退
    /// 在父任务的工作闭包内同步完成后，父任务才会继续下一项或通过结果通道通知主窗口。
    pub fn batch_item(&self, index: usize, total: usize, name: &str) -> Job {
        debug_assert!((1..=total).contains(&index));
        let child = Self(Arc::new(State {
            group: self.0.group.clone(),
            committed: AtomicBool::new(false),
            batch: Some(Batch {
                label: format!("{index}/{total}   ·   {name}"),
                index,
                total,
            }),
        }));
        // 校验或网络请求可能持续一段时间，先切换到新项目，避免此时仍显示上一项。
        if !child.cancelled() {
            child.progress("", 0, 0);
        }
        child
    }

    pub fn same_task(&self, other: &Self) -> bool {
        // 通过共享状态的身份区分连续两轮任务，不依赖可能重复的名称或时间戳。
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn same_group(&self, other: &Self) -> bool {
        // 批次子项有独立提交状态，但暂停与恢复由整个任务组控制，不能按子项句柄判定归属。
        Arc::ptr_eq(&self.0.group, &other.0.group)
    }

    pub fn check(&self) -> Result<()> {
        self.wait_ready();
        ensure!(!self.cancelled(), "任务已取消。");
        Ok(())
    }

    pub fn cancelled(&self) -> bool {
        // 必须先读取消开关。若当前项先提交成功，取消者释放的状态也会让这里看到该提交，
        // 从而允许已开始的发布及其失败回退调用 check()，其余未提交项会立即停止。
        self.0.group.cancelled.load(Ordering::Acquire) && !self.0.committed.load(Ordering::Acquire)
    }

    pub fn can_cancel(&self) -> bool {
        !self.0.group.cancelled.load(Ordering::Acquire) && !self.0.committed.load(Ordering::Acquire)
    }

    pub fn cancel(&self) {
        let group = &self.0.group;
        {
            let _guard = group.transition.lock().expect("任务状态锁异常");
            // 手动补齐对话框和父任务进度条都可取消整批。已提交的旧子项不能误取消后续项目。
            if !self.can_cancel() {
                return;
            }
            group.cancelled.store(true, Ordering::Release);
            group.flow.gate.notify_all();
        }
        // 恢复时可能正在异步等待其他任务归还连接，此时并没有线程在暂停条件变量上等待。
        flow::AVAILABLE.notify_waiters();
        group.context.request_repaint();
    }

    pub fn commit(&self) -> Result<()> {
        let group = &self.0.group;
        {
            let lock = group.transition.lock().expect("任务状态锁异常");
            // 提交与暂停也在同一把锁内决定先后，杜绝暂停后突然发布。
            let _guard = group.flow.gate.wait_while(lock, |_| self.paused() && self.can_cancel()).expect("任务状态锁异常");
            // 父取消与子提交在同一把锁内决出先后。成功只保护当前项，后续项目仍可以取消。
            ensure!(self.can_cancel(), "任务已取消或已经进入提交阶段。");
            self.0.committed.store(true, Ordering::Release);
        }
        group.context.request_repaint();
        Ok(())
    }

    pub fn progress(&self, phase: &str, done: usize, total: usize) {
        self.report(phase, done, total, None);
    }

    /// 大包依然用 KiB 参与批次进度的乘法，独立下载则向界面提供实际传输字节数。
    pub fn download_progress(&self, phase: &str, done: u64, total: u64) {
        self.report(
            phase,
            done.div_ceil(1024) as usize,
            total.div_ceil(1024) as usize,
            self.0.batch.is_none().then_some((done, total)),
        );
    }

    fn report(&self, phase: &str, done: usize, total: usize, bytes: Option<(u64, u64)>) {
        // 大型资源清单可能每秒产生数千个回调。只在切换步骤时登记历史，同一步内复用进度。
        let group = &self.0.group;
        let mut state = group.progress.lock().expect("任务进度锁异常");
        if state.phase != phase
            && let Some(log) = group.install.get()
        {
            log.lock().expect("安装明细锁异常").advance(phase);
        }
        let update =
            state.reported.elapsed() >= Duration::from_millis(40) || (done == total && total != 0);
        state.phase.clear();
        let (done, total) = if let Some(batch) = &self.0.batch {
            // 前缀按子项分配一次。每次回调复用父进度字符串，让状态栏同时显示序号、名称和步骤。
            state.phase.push_str(&batch.label);
            if !phase.is_empty() {
                state.phase.push_str("   ·   ");
            }
            // 每个模组占等长的一段，在本段中显示当前步骤的细分进度。步骤没有总量或总量过大时，
            // 只表示已经处理过的完整项目，避免字节数相乘溢出。
            let previous = batch.index.saturating_sub(1);
            match batch.total.checked_mul(total) {
                Some(all) if all != 0 => (previous * total + done.min(total), all),
                _ => (previous, batch.total),
            }
        } else {
            (done, total)
        };
        state.phase.push_str(phase);
        state.done = done;
        state.total = total;
        state.bytes = bytes;
        if update {
            state.reported = Instant::now();
        }
        drop(state);
        if update {
            group.context.request_repaint()
        } else {
            group
                .context
                .request_repaint_after(Duration::from_millis(40))
        }
    }

    pub fn snapshot(&self) -> Progress {
        self.0
            .group
            .progress
            .lock()
            .expect("任务进度锁异常")
            .clone()
    }
}

/// 用独立接收端区分多轮查询，旧任务无法向新页面交付结果。
pub struct Task<T> {
    pub job: Job,
    result: mpsc::Receiver<Result<T>>,
}

impl<T: Send + 'static> Task<T> {
    pub fn start(
        ctx: &Context,
        phase: &str,
        work: impl FnOnce(&Job) -> Result<T> + Send + 'static,
    ) -> Self {
        Self::spawn(Job::new(ctx, phase), work)
    }

    /// 文件任务在主线程取好下载配置后再交给后台，普通任务也沿用相同的通知和取消流程。
    pub(crate) fn spawn(job: Job, work: impl FnOnce(&Job) -> Result<T> + Send + 'static) -> Self {
        let active = job.clone();
        let (send, result) = mpsc::channel();
        std::thread::spawn(move || {
            // 释放发送端之前提交最终结果。界面已关闭或切换工作时允许接收端安全消失。
            let finished = work(&active);
            let _ = send.send(finished);
            active.0.group.context.request_repaint();
        });
        Self { job, result }
    }

    pub fn take(slot: &mut Option<Self>) -> Option<Result<T>> {
        let task = slot.as_ref()?;
        let finished = match task.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow!("后台任务意外终止，请查看控制台。"))
            }
        };
        // 只处理一次完成通知；取消后迟到的成功结果不能恢复旧选择。
        let cancelled = task.job.cancelled();
        *slot = None;
        Some(if cancelled {
            Err(anyhow!("任务已取消。"))
        } else {
            finished
        })
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.job.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_cancel_waits_for_current_commit() -> Result<()> {
        let ctx = Context::default();
        let parent = Job::new(&ctx, "批量更新");
        // 已完成的子项不能接管整个批次的提交权，迟到的取消也不能打断下一项。
        let first = parent.batch_item(1, 3, "甲");
        first.commit()?;
        first.cancel();
        assert!(parent.can_cancel());
        let current = parent.batch_item(2, 3, "乙");
        current.progress("校验文件", 1, 4);
        let progress = parent.snapshot();
        assert_eq!(progress.phase, "2/3   ·   乙   ·   校验文件");
        assert_eq!((progress.done, progress.total), (5, 12));
        current.commit()?;
        assert!(current.clone().commit().is_err());
        assert!(parent.can_cancel());

        // 用结果通道明确控制父工作闭包的完成时机。取消时没有收到结果，主窗口必须继续等待。
        let (send, result) = mpsc::channel::<Result<()>>();
        let mut slot = Some(Task {
            job: parent.clone(),
            result,
        });
        parent.cancel();
        assert!(Task::take(&mut slot).is_none() && slot.is_some());
        current.check()?;
        assert!(!current.can_cancel() && parent.cancelled());
        let pending = parent.batch_item(3, 3, "丙");
        assert!(pending.check().is_err() && pending.commit().is_err());
        send.send(Ok(()))?;
        assert!(Task::take(&mut slot).unwrap().is_err() && slot.is_none());

        // 手动补齐窗口持有的是子任务。用户关闭时，同一批未提交的任务都要感知取消。
        let manual = Job::new(&ctx, "等待补齐");
        let item = manual.batch_item(1, 2, "待补齐");
        item.cancel();
        assert!(manual.cancelled() && item.commit().is_err());
        Ok(())
    }
}
