//! 一个下载任务的所有工作线程共享时钟和暂停状态。等待期间释放互斥量，取消能立即唤醒。
use super::*;
use std::collections::VecDeque;
use std::sync::{Condvar, atomic::AtomicU64};
use tokio::sync::Notify;

// 每个文件或分段单独持有一张登记。暂停只撤销连接许可，响应、断点和路径锁仍归原工作线程。
struct Request {
    job: Job,
    granted: AtomicBool,
}

pub(crate) struct Connection(Arc<Request>);

// 同步附件、异步游戏文件都在真正发请求时排这一个队，额外分段只能借用无人等待的空位。
struct Connections {
    active: Vec<Arc<Request>>,
    waiting: VecDeque<Arc<Request>>,
}

static CONNECTIONS: Mutex<Connections> = Mutex::new(Connections {
    active: Vec::new(),
    waiting: VecDeque::new(),
});
pub(super) static AVAILABLE: Notify = Notify::const_new();

impl Connections {
    fn suspend(&mut self, job: &Job) {
        // 父任务的暂停同时作用于同组各子项。已进入不可打断提交的子项仍按原规则收尾。
        let belongs = |request: &Arc<Request>| {
            request.job.same_group(job) && request.job.can_cancel()
        };
        self.waiting.retain(|request| !belongs(request));
        self.active.retain(|request| {
            if belongs(request) {
                request.granted.store(false, Ordering::Release);
                return false;
            }
            true
        });
    }

    fn reserve(&mut self, request: &Arc<Request>, queue: bool) -> bool {
        // 持有连接锁时只读取原子状态，绝不调用会等待暂停结束的 check，也不反向申请任务状态锁。
        let job = &request.job;
        if job.cancelled() || (job.paused() && job.can_cancel()) {
            return false;
        }
        let same = |entry: &Arc<Request>| Arc::ptr_eq(entry, request);
        if self.active.len() < job.download_parallelism() && self.waiting.front().is_none_or(same) {
            // 新申请与恢复申请共用当前上限。分段逐路归还，降到单路也无需等整组空位。
            self.waiting.pop_front();
            self.active.push(request.clone());
            request.granted.store(true, Ordering::Release);
            return true;
        }
        if queue && !self.waiting.iter().any(same) {
            self.waiting.push_back(request.clone());
        }
        false
    }
}

impl Connection {
    fn new(job: &Job) -> Self {
        Self(Arc::new(Request {
            job: job.clone(),
            granted: AtomicBool::new(false),
        }))
    }

    pub(crate) async fn acquire(job: &Job) -> Result<Self> {
        let connection = Self::new(job);
        connection.ready().await?;
        Ok(connection)
    }

    pub(crate) fn spare(job: &Job) -> Option<Self> {
        // 持有主连接时不能排队等额外连接，否则单路下载或多任务同时分段会互相等待。
        let connection = Self::new(job);
        let granted = CONNECTIONS.lock().expect("下载连接锁异常").reserve(&connection.0, false);
        granted.then_some(connection)
    }

    pub(crate) fn granted(&self) -> bool {
        self.0.granted.load(Ordering::Acquire)
    }

    /// 读取可能在网络上挂起很久，恢复轮询时必须再次核对许可，不能仅在第一次 await 前检查。
    pub(crate) async fn read<T>(connection: Option<&Self>, read: impl Future<Output = T>) -> Option<T> {
        // 仅读取下一块的 Future 可以重建，原响应、已写入的前缀和摘要仍由外层循环持有。
        tokio::pin!(read);
        std::future::poll_fn(|context| {
            if connection.is_some_and(|slot| !slot.granted()) {
                return std::task::Poll::Ready(None);
            }
            read.as_mut().poll(context).map(Some)
        }).await
    }

    /// 每次继续读网络前复核。返回 true 表示重新排过队，调用方应重新开始计时。
    pub(crate) async fn ready(&self) -> Result<bool> {
        ensure!(!self.0.job.cancelled(), "任务已取消。");
        if self.granted() {
            return Ok(false);
        }
        loop {
            // 先订阅再检查，避免归还或取消恰好落在检查和等待之间；超时仅用于复查实时扩容。
            let changed = AVAILABLE.notified();
            ensure!(!self.0.job.cancelled(), "任务已取消。");
            if CONNECTIONS.lock().expect("下载连接锁异常").reserve(&self.0, true) {
                // 同时释放多路时允许下一位继续申请，通知不携带许可，仍由锁内判断余量。
                AVAILABLE.notify_waiters();
                return Ok(true);
            }
            let _ = tokio::time::timeout(Duration::from_millis(100), changed).await;
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // 取消等待、传输结束和已暂停的句柄共用清理路径，只移除自身，不重复扣减别人的名额。
        let mut connections = CONNECTIONS.lock().expect("下载连接锁异常");
        let before = connections.active.len() + connections.waiting.len();
        connections.active.retain(|entry| !Arc::ptr_eq(entry, &self.0));
        connections.waiting.retain(|entry| !Arc::ptr_eq(entry, &self.0));
        if before != connections.active.len() + connections.waiting.len() {
            drop(connections);
            AVAILABLE.notify_waiters();
        }
    }
}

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
        {
            let _guard = group.transition.lock().expect("任务状态锁异常");
            if !self.can_cancel() || value == self.paused() {
                return;
            }
            group.flow.paused.store(value, Ordering::Release);
            // 在允许下一次继续之前撤销整组许可，包括正在等响应头、限速或同线程尚未轮询的连接。
            if value {
                CONNECTIONS.lock().expect("下载连接锁异常").suspend(self);
            }
            group.flow.gate.notify_all();
        }
        // 不持锁唤醒其他任务。继续仅解除暂停，不能把已出借的许可直接恢复给原任务。
        AVAILABLE.notify_waiters();
        group.context.request_repaint();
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
