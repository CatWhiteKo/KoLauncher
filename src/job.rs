//! 后台任务的取消与提交。整批操作共享取消开关，每个子项独立进入不可打断的提交阶段。
use anyhow::{Result, anyhow, ensure};
use eframe::egui::Context;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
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
    // 只有取消或开始提交才需要这把短锁。网络、哈希、磁盘写入和 UI 重绘都在锁外执行。
    transition: Mutex<()>,
    cancelled: AtomicBool,
    progress: Mutex<Progress>,
    context: Context,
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
    reported: Instant,
}

impl Job {
    pub(crate) fn new(context: &Context, phase: &str) -> Self {
        // 每个顶层任务独占一组进度和取消状态，工作线程只通知重绘，不直接修改前台选择。
        let group = Arc::new(Group {
            transition: Mutex::new(()),
            cancelled: AtomicBool::new(false),
            progress: Mutex::new(Progress {
                phase: phase.to_owned(),
                done: 0,
                total: 0,
                reported: Instant::now(),
            }),
            context: context.clone(),
        });
        Self(Arc::new(State {
            group,
            committed: AtomicBool::new(false),
            batch: None,
        }))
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

    pub fn check(&self) -> Result<()> {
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
        }
        group.context.request_repaint();
    }

    pub fn commit(&self) -> Result<()> {
        let group = &self.0.group;
        {
            let _guard = group.transition.lock().expect("任务状态锁异常");
            // 父取消与子提交在同一把锁内决出先后。成功只保护当前项，后续项目仍可以取消。
            ensure!(self.can_cancel(), "任务已取消或已经进入提交阶段。");
            self.0.committed.store(true, Ordering::Release);
        }
        group.context.request_repaint();
        Ok(())
    }

    pub fn progress(&self, phase: &str, done: usize, total: usize) {
        // 大型资源清单可能每秒产生数千个回调，只保留最新一项，降低界面刷新开销。
        let group = &self.0.group;
        let mut state = group.progress.lock().expect("任务进度锁异常");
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
        let job = Job::new(ctx, phase);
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
