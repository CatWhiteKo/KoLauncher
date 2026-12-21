//! 一个下载任务的所有工作线程共享时钟和暂停状态。等待期间释放互斥量，取消能立即唤醒。
use super::*;
use std::sync::{Condvar, atomic::AtomicU64};

#[derive(Default)]
pub(super) struct Flow {
    paused: AtomicBool,
    pub(super) gate: Condvar,
    bytes: AtomicU64,
    timing: Mutex<Timing>,
}
#[derive(Default)]
struct Timing {
    // 每秒允许的字节数，零表示无限制。credit 为负时等待带宽补充。
    limit: u64,
    credit: f64,
    last: Option<Instant>,
    sample: Option<(Instant, u64)>,
    speed: u64,
}
impl Job {
    pub(crate) fn paused(&self) -> bool {
        self.0.group.flow.paused.load(Ordering::Acquire)
    }
    pub(crate) fn pause(&self, value: bool) {
        let group = &self.0.group;
        let _guard = group.transition.lock().expect("任务状态锁异常");
        if self.can_cancel() {
            group.flow.paused.store(value, Ordering::Release);
            group.flow.gate.notify_all();
            group.context.request_repaint();
        }
    }
    // 仅在后台检查点调用。提交中的批次子项必须先完整完成，下一项才受暂停约束。
    pub(super) fn wait_ready(&self) {
        if !self.paused() || !self.can_cancel() {
            return;
        }
        let group = &self.0.group;
        let lock = group.transition.lock().expect("任务状态锁异常");
        drop(
            group
                .flow
                .gate
                .wait_while(lock, |_| self.paused() && self.can_cancel())
                .expect("任务状态锁异常"),
        );
    }
    pub(crate) fn share_rate(&self, kib: u32, count: usize) {
        let flow = &self.0.group.flow;
        let mut state = flow.timing.lock().expect("下载计量锁异常");
        // 以字节划分，低于并发任务数的 KiB/s 限制也不会被截断成无限速。
        let limit = u64::from(kib) * 1024 / count.max(1) as u64;
        if state.limit != limit {
            state.limit = limit;
            state.credit = 0.;
            state.last = None;
        }
    }
    pub(crate) fn rate_limited(&self) -> bool {
        self.0.group.flow.timing.lock().expect("下载计量锁异常").limit != 0
    }
    /// 记录实际响应体字节，重试流量也计入。每次只等待一小段，随时响应调速、退出和暂停。
    pub(crate) fn received(&self, bytes: u64) -> Result<()> {
        let flow = &self.0.group.flow;
        flow.bytes.fetch_add(bytes, Ordering::Relaxed);
        let mut pending = bytes as f64;
        loop {
            self.check()?;
            let mut state = flow.timing.lock().expect("下载计量锁异常");
            if state.limit == 0 {
                return Ok(());
            }
            let now = Instant::now();
            let elapsed = state
                .last
                .replace(now)
                .map_or(0., |t| now.duration_since(t).as_secs_f64());
            let rate = state.limit as f64;
            state.credit = (state.credit + elapsed * rate).min(rate * 0.15) - pending;
            pending = 0.;
            if state.credit >= 0. {
                return Ok(());
            }
            let wait = Duration::from_secs_f64((-state.credit / rate).min(0.05));
            drop(state);
            std::thread::sleep(wait);
        }
    }
    pub(crate) fn traffic(&self) -> (u64, u64) {
        let flow = &self.0.group.flow;
        let bytes = flow.bytes.load(Ordering::Relaxed);
        let mut state = flow.timing.lock().expect("下载计量锁异常");
        let now = Instant::now();
        let (time, base) = *state.sample.get_or_insert((now, bytes));
        let elapsed = now.duration_since(time).as_secs_f64();
        if elapsed >= 0.5 {
            state.speed = ((bytes - base) as f64 / elapsed) as u64;
            state.sample = Some((now, bytes));
        }
        (bytes, if self.paused() { 0 } else { state.speed })
    }
}

#[test]
fn paused_download_can_resume_and_cancel() -> Result<()> {
    let job = Job::new(&Context::default(), "测试");
    for cancel in [false, true] {
        job.pause(true);
        let child = job.batch_item(1, 1, "测试");
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn(move || tx.send(child.check().is_ok()));
        assert!(rx.recv_timeout(Duration::from_millis(30)).is_err());
        if cancel {
            job.cancel()
        } else {
            job.pause(false)
        }
        assert_eq!(rx.recv_timeout(Duration::from_secs(2))?, !cancel);
        handle.join().unwrap().unwrap();
    }
    Ok(())
}
