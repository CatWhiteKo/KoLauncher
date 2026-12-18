//! 每次整合包任务独立的内存记录。工作线程只更新进度，主窗口展开时才取快照。
use super::Job;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Instant,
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
    pub written:u64,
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
                written:0,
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
                });
            (log, path)
        });
        TrackedFile(entry)
    }
}

/// 作用域结束时撤销活动项，只有显式确认通过校验的文件才能进入最近记录。
pub struct TrackedFile<'a>(Option<(&'a Mutex<InstallDetails>, Arc<str>)>);

impl TrackedFile<'_> {
    pub fn received(&self, bytes: u64) {
        let Some((log, path)) = &self.0 else { return };
        let mut log = log.lock().expect("安装明细锁异常");
        // 来源回调给出本次请求的累计量。换源后允许从零开始，不能把前一次的部分数据加回来。
        if let Some(item) = log
            .active
            .iter_mut()
            .find(|file| Arc::ptr_eq(&file.path, path))
        {
            item.received = bytes;
        }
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
            if matches!(file.action,FileAction::Download|FileAction::Write|FileAction::Extract){
                log.written=log.written.saturating_add(file.size);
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
