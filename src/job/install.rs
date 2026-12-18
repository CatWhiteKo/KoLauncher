//! 每次安装任务独立的内存记录。工作线程只更新进度，主窗口按需获取快照。
use super::Job;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// 文件的处理方式由实际执行的分支指定，不能根据扩展名或完成速度推断是否命中缓存。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FileAction {
    Download,
    Reuse,
    Verify,
    Write,
    Extract,
}

#[derive(Clone)]
pub struct FileProgress {
    pub path: Arc<str>,
    pub action: FileAction,
    pub size: u64,
    pub received: u64,
    pub source: Option<FileSource>,
    sample: Option<(Instant, u64)>,
    last_data: Option<Instant>,
    rate: u64,
}

/// 只保留来源类型。不会把临时分发地址或凭据保存在进度记录里。
#[derive(Clone, Copy)]
pub struct FileSource {
    pub mirror: bool,
    pub previous: Option<bool>,
}

impl FileProgress {
    pub fn speed(&self, now: Instant) -> Option<u64> {
        // 连接没有收到数据后清除旧速率，重试、暂停和完成时不显示上一次的速率。
        self.last_data
            .filter(|last| now.saturating_duration_since(*last) < Duration::from_secs(2))
            .filter(|_| self.rate != 0)
            .map(|_| self.rate)
    }

    fn receive_at(&mut self, bytes: u64, now: Instant) {
        if bytes < self.received {
            // 使用全量响应重新下载时，更新基准并丢弃旧连接的速率。
            self.restart(bytes, now);
            return;
        }
        if bytes > self.received {
            self.last_data = Some(now);
        }
        let (at, baseline) = *self.sample.get_or_insert((now, self.received));
        let elapsed = now.saturating_duration_since(at);
        if elapsed >= Duration::from_millis(500) {
            self.rate = (bytes.saturating_sub(baseline) as f64 / elapsed.as_secs_f64()) as u64;
            self.sample = Some((now, bytes));
        }
        self.received = bytes;
    }

    fn restart(&mut self, offset: u64, now: Instant) {
        self.sample = Some((now, offset));
        self.received = offset;
        self.last_data = None;
        self.rate = 0;
    }
}

#[derive(Clone)]
pub struct InstallDetails {
    pub started: Instant,
    // 最新步骤在前，上一项到本项的时间差即为上一项耗时。使用单调时钟避免系统校时干扰。
    pub steps: VecDeque<(Arc<str>, Instant)>,
    pub active: Vec<FileProgress>,
    pub recent: VecDeque<FileProgress>,
    downloaded: u64,
    // 记录已完成文件的逻辑写入量，校验及复用不计为写入。
    pub written: u64,
}

impl InstallDetails {
    pub(super) fn advance(&mut self, phase: &str) {
        // 限流倒计时和来源切换也可能频繁上报，保留有界历史，避免占用随安装时长增长。
        self.steps.push_front((Arc::from(phase), Instant::now()));
        self.steps.truncate(64);
    }

    /// 已成功下载的文件与当前请求的实际接收量分开累计，重试、复用、解压不会重复计量。
    pub fn downloaded(&self) -> u64 {
        self.downloaded + self.active.iter().map(|file| file.received).sum::<u64>()
    }
}

impl Job {
    /// 在开始读取清单或正式安装之前开启。即使玩家稍后才展开，先前的短步骤也有记录。
    pub fn record_install(&self) {
        let group = &self.0.group;
        let progress = group.progress.lock().expect("任务进度锁异常");
        group.install.get_or_init(|| {
            let started = Instant::now();
            Mutex::new(InstallDetails {
                started,
                steps: VecDeque::from([(Arc::from(progress.phase.as_str()), started)]),
                active: Vec::new(),
                recent: VecDeque::new(),
                downloaded: 0,
                written: 0,
            })
        });
    }

    pub fn tracks_install(&self) -> bool {
        self.0.group.install.get().is_some()
    }

    pub fn install_details(&self) -> Option<InstallDetails> {
        // 名称由快照共享，释放锁后再排版、滚动，绘制期间不会阻塞下载线程。
        let log = self.0.group.install.get()?;
        Some(log.lock().expect("安装明细锁异常").clone())
    }

    /// 只接收已核对的相对路径或文件名，不保留下载地址、请求头或用户本地目录。
    pub fn track_file(&self, path: &str, size: u64, action: FileAction) -> TrackedFile<'_> {
        let entry = self.0.group.install.get().map(|log| {
            // 每次请求独占一份名称，按指针区分同名文件及同一文件的不同传输尝试。
            let path: Arc<str> = Arc::from(path);
            log.lock()
                .expect("安装明细锁异常")
                .active
                .push(FileProgress {
                    path: path.clone(),
                    action,
                    size,
                    received: 0,
                    source: None,
                    sample: None,
                    last_data: None,
                    rate: 0,
                });
            (log, path)
        });
        TrackedFile(entry)
    }
}

/// 作用域结束时撤销活动项，只有显式确认通过校验的文件才能进入最近记录。
pub struct TrackedFile<'a>(Option<(&'a Mutex<InstallDetails>, Arc<str>)>);

impl TrackedFile<'_> {
    fn update(&self, update: impl FnOnce(&mut FileProgress)) {
        let Some((log, path)) = &self.0 else { return };
        let mut log = log.lock().expect("安装明细锁异常");
        if let Some(item) = log
            .active
            .iter_mut()
            .find(|file| Arc::ptr_eq(&file.path, path))
        {
            update(item);
        }
    }

    /// 正式发起请求时登记实际来源，跳转到同一提供方的节点保持同一类型。
    pub fn source(&self, mirror: bool, offset: u64) {
        self.update(|item| {
            let previous = item.source.and_then(|old| {
                if old.mirror == mirror {
                    old.previous
                } else {
                    Some(old.mirror)
                }
            });
            item.source = Some(FileSource { mirror, previous });
            // 续传的旧字节仍计入文件进度，但不参与新连接的实时速度。
            item.restart(offset, Instant::now());
        });
    }

    pub fn received(&self, bytes: u64) {
        // 来源回调给出文件的累计接收量，允许断点失效时清零。
        self.update(|item| item.receive_at(bytes, Instant::now()));
    }

    pub fn finish(mut self) {
        self.remove(true);
    }

    fn remove(&mut self, success: bool) {
        let Some((log, path)) = self.0.take() else {
            return;
        };
        let mut log = log.lock().expect("安装明细锁异常");
        let index = log
            .active
            .iter()
            .position(|file| Arc::ptr_eq(&file.path, &path))
            .expect("正在处理的安装文件");
        let mut file = log.active.remove(index);
        if success {
            if file.action == FileAction::Download {
                // 部分加载器未声明长度，只有写入成功后才用最终实收值补足大小。
                if file.size == 0 {
                    file.size = file.received;
                }
                log.downloaded += file.size;
            }
            // 最近记录保留最终来源与换源过程，完成后速度不再变化。
            file.sample = None;
            file.last_data = None;
            file.rate = 0;
            if matches!(
                file.action,
                FileAction::Download | FileAction::Write | FileAction::Extract
            ) {
                log.written = log.written.saturating_add(file.size);
            }
            // 窗口只展示最近的操作，几千个原版资源也无需保留整份文件清单。
            log.recent.push_front(file);
            log.recent.truncate(128);
        }
    }
}

impl Drop for TrackedFile<'_> {
    fn drop(&mut self) {
        self.remove(false);
    }
}

#[test]
fn transfer_source_change_restarts_speed_sample() {
    let job = Job::new(&egui::Context::default(), "下载测试");
    job.record_install();
    let tracked = job.track_file("client.jar", 4096, FileAction::Download);
    tracked.source(true, 1024);
    let now = Instant::now();
    tracked.update(|item| {
        // 构造固定时间窗口，断点以前的字节不会计入新连接速率。
        item.restart(1024, now);
        item.receive_at(2048, now + Duration::from_secs(1));
        assert_eq!(item.speed(now + Duration::from_secs(1)), Some(1024));
        assert_eq!(item.speed(now + Duration::from_secs(3)), None);
    });
    tracked.source(false, 2048);
    tracked.source(false, 0);
    let snapshot = job.install_details().unwrap();
    let active = &snapshot.active[0];
    let source = active.source.unwrap();
    // 换源后从零重试，旧速率清零，同源重试保留最近一次换源方向。
    assert!(!source.mirror && source.previous == Some(true));
    assert_eq!(active.received, 0);
    assert_eq!(active.speed(Instant::now()), None);

    tracked.received(4096);
    tracked.finish();
    let snapshot = job.install_details().unwrap();
    assert!(snapshot.active.is_empty());
    assert_eq!(snapshot.recent[0].source.unwrap().previous, Some(true));
    assert_eq!(snapshot.recent[0].speed(Instant::now()), None);
}
