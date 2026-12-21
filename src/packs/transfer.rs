//! CurseForge 文件传输和缺件补齐。
//! 先按摘要去重、核对本地缓存。允许同文件匹配时分流部分大附件，最后集中补齐仍然缺失的文件。

use super::{
    Missing, Options,
    curse::File,
    files,
    network::{self, Failure},
};
use crate::job::{FileAction, Job};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    time::{Duration, Instant, SystemTime},
};
use url::Url;

#[derive(Default)]
struct State {
    matched: Mutex<Vec<String>>,
    status: Mutex<String>,
    closed: AtomicBool,
}

#[derive(Clone)]
pub struct Manual {
    // 对话框每次重绘都可能复制请求，整批公开文件信息只分配一次。
    pub files: Arc<[Missing]>,
    state: Arc<State>,
    requests: mpsc::Sender<Vec<PathBuf>>,
    job: Job,
}

impl Manual {
    /// 界面只转发用户明确选择的文件或文件夹，实际读取和 SHA-1 校验全部留在安装线程。
    pub fn add(&self, paths: Vec<PathBuf>) {
        if !self.closed() && !paths.is_empty() {
            let _ = self.requests.send(paths);
        }
    }

    pub fn matched(&self) -> Vec<String> {
        self.state
            .matched
            .lock()
            .expect("文件匹配状态锁异常")
            .clone()
    }

    /// 只向当前窗口报告监听位置或手选结果，不把用户本地目录写入安装记录和日志。
    pub fn status(&self) -> String {
        self.state
            .status
            .lock()
            .expect("文件监听状态锁异常")
            .clone()
    }

    pub fn cancel(&self) {
        // 已完成的对话框被 UI 移除时，不再取消同一任务随后进行的安装。
        if !self.state.closed.swap(true, Ordering::AcqRel) {
            self.job.cancel();
        }
    }

    pub fn closed(&self) -> bool {
        self.state.closed.load(Ordering::Acquire) || self.job.cancelled()
    }
}

struct Close(Arc<State>);

impl Drop for Close {
    fn drop(&mut self) {
        // 任意读取错误、取消或成功都会让 UI 停止监听本轮请求。
        self.0.closed.store(true, Ordering::Release);
    }
}

/// 只有大小相符的候选才进入此缓存。文件正在下载时保留修改时间，以便完成后重新检查。
#[derive(PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    #[cfg(unix)]
    changed: (i64, i64),
}

impl From<&fs::Metadata> for Stamp {
    fn from(meta: &fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            size: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
            #[cfg(unix)]
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

struct Scan<'a> {
    root: &'a Path,
    // 只有清单已确认为模组的附件才允许移动，整合包和资源 ZIP 永远保留原件。
    movable: HashSet<&'a str>,
    recursive: bool,
    job: &'a Job,
    state: &'a State,
    wanted: HashMap<&'a str, u64>,
    sizes: HashMap<u64, usize>,
    checked: HashMap<PathBuf, Stamp>,
    total: usize,
    partial: bool,
    feedback: Option<&'static str>,
}

impl Scan<'_> {
    fn candidate(&mut self, path: &Path, explicit: bool) -> Result<()> {
        self.job.check()?;
        // 浏览器下载中的文件即便由用户手选也不提前导入。其他手选文件可改名或改扩展名，
        // 自动监听则只考虑 JAR 与 ZIP；两种入口最终都需要核对长度和完整摘要。
        let extension = path
            .extension()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !path.is_absolute() || (!explicit && !matches!(extension.as_str(), "jar" | "zip")) {
            return Ok(());
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            return Ok(());
        };
        if !meta.is_file() || !self.sizes.contains_key(&meta.len()) {
            return Ok(());
        }
        let stamp = Stamp::from(&meta);
        if self.checked.get(path) == Some(&stamp) {
            return Ok(());
        }
        // 下载器可能还没有关闭文件，临时打开失败不代表原件损坏，下轮再检查。
        // 记录读取前的文件身份。更换、硬链接或被下载器占用的文件留到下一轮检查。
        let Ok(identity) = files::identity(path) else {
            self.partial = true;
            return Ok(());
        };
        let Ok(hash) = files::digest(path, meta.len(), 160, self.job) else {
            self.partial = true;
            return self.job.check();
        };
        if !fs::symlink_metadata(path).is_ok_and(|now| Stamp::from(&now) == stamp) {
            self.partial = true;
            return Ok(());
        }
        if self.wanted.get(hash.as_str()) != Some(&meta.len()) {
            self.checked.insert(path.to_owned(), stamp);
            return Ok(());
        }
        // 用户开启移动后也只接收普通 JAR。受管目录、游戏实例和模板中的文件只能复制。
        let cache = files::cached(self.root, &hash)?;
        let move_file = extension == "jar" && self.movable.contains(hash.as_str())
            && self.can_move(path);
        if move_file {
            self.job.check()?;
            ensure!(files::identity(path)? == identity, "下载文件已变化，请重新选择。");
            // 同卷优先使用独占改名，拒绝覆盖。跨卷或缓存已有损坏副本时先复制核验。
            let moved = if files::exists(&cache, false)? {
                false
            } else {
                match super::managed::move_new(path, &cache) {
                    Ok(()) => true,
                    Err(error) if error.downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::CrossesDevices) => false,
                    Err(error) => return Err(error).context("无法移动补齐的模组，请检查文件占用。"),
                }
            };
            if moved {
                ensure!(files::identity(&cache)? == identity, "已移动的模组文件发生变化。");
            } else {
                files::copy_checked(path, &cache, meta.len(), &hash, None, true, self.job)?;
                self.job.check()?;
                ensure!(files::identity(path)? == identity, "下载文件已变化，已保留原件。");
                // 跨卷无法直接改名。目标已经完整发布后才回收原件，绝不永久删除。
                crate::io::recycle(path).context("模组已缓存，原件无法移入回收站。")?;
            }
        } else if path != cache
            && let Err(error) =
                files::copy_checked(path, &cache, meta.len(), &hash, None, true, self.job)
        {
            self.job.check()?;
            // 浏览器在首次命中后仍可能重命名或替换文件。源发生变化时重新扫描，
            // 目录权限、磁盘写入等真正的缓存错误则直接上报，避免一直卡在补齐窗口。
            if !fs::symlink_metadata(path).is_ok_and(|now| Stamp::from(&now) == stamp) {
                self.partial = true;
                return Ok(());
            }
            return Err(error).context("无法缓存已匹配的文件。");
        }
        // 后续检查其余缺件时，不为已经复制成功的同一大文件再次计算摘要。
        self.checked.insert(path.to_owned(), stamp);
        self.wanted.remove(hash.as_str());
        // 只剩其他大小的文件时，不再反复读取已经匹配的文件或同大小的无关文件。
        if let Some(count) = self.sizes.get_mut(&meta.len()) {
            *count -= 1;
            if *count == 0 {
                self.sizes.remove(&meta.len());
            }
        }
        self.state
            .matched
            .lock()
            .expect("文件匹配状态锁异常")
            .push(hash);
        self.job
            .progress("等待补齐文件", self.total - self.wanted.len(), self.total);
        Ok(())
    }

    /// 自动目录可能覆盖整个便携库。禁止将已安装的模组、模板或受管文件搬离原目录。
    fn can_move(&self, path: &Path) -> bool {
        let Some(parent) = path.parent() else { return false };
        if files::local_root(parent).is_err() {
            return false;
        }
        let key = PathBuf::from(crate::java::path_key(path));
        let config = crate::library::folders::active(self.root);
        let roots = crate::library::folders::roots(self.root);
        let protected = [self.root, &config.template, &config.mods, &config.java];
        !protected.into_iter().chain(roots.iter().map(PathBuf::as_path))
            .filter(|dir| !dir.as_os_str().is_empty())
            .any(|dir| key.starts_with(crate::java::path_key(dir)))
    }

    fn paths(
        &mut self,
        individual: &HashSet<PathBuf>,
        folders: &HashSet<PathBuf>,
    ) -> Result<String> {
        self.partial = false;
        // 优先处理用户明确选择的文件，匹配后无需等待大型下载目录枚举完毕。
        for path in individual {
            self.candidate(path, true)?;
            if self.wanted.is_empty() {
                return Ok(String::new());
            }
        }
        let mut active = Vec::new();
        for path in folders {
            self.job.check()?;
            // 默认读取第一层。显式启用递归后仍不跟随符号链接、目录联接及其他重解析点。
            if !files::exists(path, true).unwrap_or(false) {
                continue;
            }
            let job = self.job;
            let entries = walkdir::WalkDir::new(path)
                .follow_links(false)
                .follow_root_links(false)
                .max_depth(if self.recursive { usize::MAX } else { 1 })
                .into_iter()
                .filter_entry(|item| {
                    !job.cancelled() && (!item.file_type().is_dir()
                        || fs::symlink_metadata(item.path()).is_ok_and(|meta| crate::io::regular(&meta)))
                });
            active.push(path);
            for item in entries.flatten() {
                self.job.check()?;
                if !item.file_type().is_file() {
                    continue;
                }
                self.candidate(item.path(), false)?;
                if self.wanted.is_empty() {
                    return Ok(String::new());
                }
            }
        }
        Ok(match active.as_slice() {
            [] => "未监听下载目录".to_owned(),
            [dir] => format!("自动识别  {}", dir.display()),
            dirs => format!("正在监听 {} 个下载目录", dirs.len()),
        })
    }
}

fn manual(
    root: &Path,
    missing: &[&File],
    options: &Options,
    prompt: &dyn Fn(Manual),
    job: &Job,
) -> Result<()> {
    let (sender, receiver) = mpsc::channel();
    let state = Arc::new(State::default());
    let _close = Close(state.clone());
    let mut folders = HashSet::new();
    let mut individual = HashSet::new();
    if options.watch_downloads {
        let location = if options.directory.as_os_str().is_empty() {
            dirs::download_dir()
        } else {
            Some(options.directory.clone())
        };
        if let Some(directory) = location.filter(|value| value.is_absolute()) {
            folders.insert(directory);
        }
    }
    let mut sizes = HashMap::new();
    for file in missing {
        *sizes.entry(file.size).or_insert(0) += 1;
    }
    let mut scan = Scan {
        root,
        recursive: options.preferences.scan_subfolders,
        movable: missing.iter()
            .filter(|file| options.preferences.move_matched && file.kind == Some(super::Kind::Mod))
            .map(|file| file.sha1.as_str())
            .collect(),
        job,
        state: &state,
        wanted: missing
            .iter()
            .map(|file| (file.sha1.as_str(), file.size))
            .collect(),
        sizes,
        checked: HashMap::new(),
        total: missing.len(),
        partial: false,
        feedback: None,
    };
    let files = missing
        .iter()
        .map(|file| Missing {
            name: file.name.clone(),
            size: file.size,
            sha1: file.sha1.clone(),
            website: file.website.clone(),
        })
        .collect();
    job.progress("等待补齐文件", 0, missing.len());
    prompt(Manual {
        files,
        state: state.clone(),
        requests: sender,
        job: job.clone(),
    });
    let mut next = Instant::now();
    let mut feedback = false;
    let mut notice = None;
    loop {
        job.check()?;
        if Instant::now() >= next {
            let before = scan.wanted.len();
            let location = scan.paths(&individual, &folders)?;
            if scan.wanted.is_empty() {
                return Ok(());
            }
            // 自动检查时保持监听位置稳定。手选后没有新增匹配时短暂提示，再恢复目录信息。
            if before != scan.wanted.len() {
                notice = None;
            } else if feedback {
                let message = if let Some(note) = scan.feedback {
                    note
                } else if scan.partial {
                    "有文件尚未下载完成或暂时无法读取，将自动重试。"
                } else {
                    "未匹配到新文件，请核对下载的版本。"
                };
                notice = Some((Instant::now() + Duration::from_millis(3500), message));
            }
            feedback = false;
            let current = notice
                .filter(|(until, _)| Instant::now() < *until)
                .map_or(location, |(_, message)| message.to_owned());
            let mut status = state.status.lock().expect("文件监听状态锁异常");
            if *status != current {
                *status = current;
                job.progress("等待补齐文件", scan.total - scan.wanted.len(), scan.total);
            }
            next = Instant::now() + Duration::from_secs(1);
        }
        // 安装线程没有持有 sender。当 UI 丢弃请求时接收端自动断开，不会留下永久等待的任务。
        match receiver.recv_timeout(Duration::from_millis(80)) {
            Ok(extra) => {
                scan.feedback = None;
                for path in extra {
                    if path.is_absolute() {
                        scan.checked.remove(&path);
                        if files::exists(&path, true).unwrap_or(false) {
                            folders.insert(path);
                        } else if path.extension().and_then(|s| s.to_str()).is_some_and(
                            |extension| {
                                matches!(
                                    extension.to_ascii_lowercase().as_str(),
                                    "part" | "crdownload" | "tmp" | "download"
                                )
                            },
                        ) {
                            // 下载完成时浏览器会改名，不把被拒绝的旧路径永久排入监听队列。
                            scan.feedback =
                                Some("这是浏览器的临时文件，请等待下载完成后选择原件。");
                        } else {
                            individual.insert(path);
                        }
                    }
                }
                feedback = true;
                next = Instant::now();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => bail!("尚未补齐全部文件，已停止安装。"),
        }
    }
}

// 按大小排序后分批查询，单次只提交这批文件的 SHA-1。避免下载前串行查询整个整合包。
const MATCH_BATCH: usize = 50;

fn alternate(files: &[&File], seconds: u64, job: &Job) -> Result<HashMap<String, Url>> {
    let mut found = HashMap::new();
    for batch in files.chunks(MATCH_BATCH) {
        job.check()?;
        // 只向 Modrinth 提交 SHA-1。文件名、来源编号、路径、用户信息和下载地址都不会发送。
        let hashes: Vec<_> = batch.iter().map(|file| &file.sha1).collect();
        let response = network::post(
            Url::parse("https://api.modrinth.com/v2/version_files")?,
            &json!({ "algorithm":"sha1", "hashes":hashes }),
            seconds,
            job,
        );
        let Some(data) = response.ok().filter(|data| data.is_object()) else {
            job.check()?;
            anyhow::bail!("Modrinth 同文件查询暂不可用。");
        };
        for item in batch {
            let version = &data[&item.sha1];
            for attachment in super::rows(&version["files"]) {
                let sha = super::text(&attachment["hashes"]["sha1"]);
                if !sha.eq_ignore_ascii_case(&item.sha1) || attachment["size"] != item.size {
                    continue;
                }
                let raw = super::text(&attachment["url"]);
                if let Some(url) = network::address(raw).filter(|url| {
                    raw.len() <= 4096
                        && url.host_str() == Some("cdn.modrinth.com")
                        && url.path().starts_with("/data/")
                        && !url.path().ends_with('/')
                }) {
                    found.insert(item.sha1.clone(), url);
                    break;
                }
            }
        }
    }
    Ok(found)
}

/// 同一批文件共享暂停截止时间。限流时停止分配新的请求，已开始的传输可以完成。
struct Quota {
    state: Mutex<Limit>,
    available: Condvar,
    // 来源没有给出可用的等待时长或重试后仍然限流时，剩余文件一起转入补齐流程。
    exhausted: AtomicBool,
}

struct Limit {
    until: Option<Instant>,
    active: usize,
    max: usize,
}

struct Permit<'a>(&'a Quota);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        // 无论命中缓存、完成、换源还是取消，都立刻让出本批次的一个名额。
        let mut state = self.0.state.lock().expect("文件限流锁异常");
        state.active -= 1;
        self.0.available.notify_one();
    }
}

impl Quota {
    fn new(max: usize) -> Self {
        Self {
            state: Mutex::new(Limit {
                until: None,
                active: 0,
                max,
            }),
            available: Condvar::new(),
            exhausted: AtomicBool::new(false),
        }
    }

    fn pause(&self, seconds: u64, job: &Job) {
        let mut state = self.state.lock().expect("文件限流锁异常");
        let now = Instant::now();
        let until = now + Duration::from_secs(seconds);
        // 同一波在途请求可能一起收到 429，只减半一次，并取其中最晚的恢复时间。
        if state.until.is_none_or(|end| end <= now) {
            // 只在服务端实际限流时锁定更低的批次上限。随后调高用户设置也不能绕过此限制。
            state.max = (state.max.min(job.download_parallelism()) / 2).max(1);
        }
        state.until = Some(state.until.map_or(until, |old| old.max(until)));
    }

    fn acquire(&self, job: &Job) -> Result<Option<Permit<'_>>> {
        let mut shown = 0;
        loop {
            // 进入暂停检查点前释放限流器，已经下载完的同批线程仍能归还名额。
            job.check()?;
            let mut state = self.state.lock().expect("文件限流锁异常");
            if self.exhausted.load(Ordering::Acquire) {
                return Ok(None);
            }
            let mut delay = Duration::from_millis(150);
            if let Some(remaining) = state
                .until
                .and_then(|end| end.checked_duration_since(Instant::now()))
            {
                let seconds = remaining.as_secs() + 1;
                if shown != seconds {
                    job.progress(&format!("下载已限流，{seconds} 秒后继续"), 0, 0);
                    shown = seconds;
                }
                delay = delay.min(remaining);
            } else if state.active < state.max.min(job.download_parallelism()) {
                state.active += 1;
                return Ok(Some(Permit(self)));
            }
            // 等待期间不占用全局下载队列。正常完成时立即唤醒，超时后也能及时响应取消。
            drop(
                self.available
                    .wait_timeout(state, delay)
                    .expect("等待下载限流时锁异常")
                    .0,
            );
        }
    }
}

#[test]
fn parallel_quota_after_throttle() -> Result<()> {
    // 同一批连接接连收到限流响应时，应只缩减一次并发，同时保留更长的暂停时间。
    let quota = Quota::new(16);
    let job = Job::new(&egui::Context::default(), "下载限流");
    let permit = quota.acquire(&job)?.unwrap();
    let start = Instant::now();
    quota.pause(5, &job);
    quota.pause(10, &job);
    drop(permit);
    {
        let mut state = quota.state.lock().unwrap();
        assert_eq!((state.active, state.max), (0, 8));
        assert!(state.until.unwrap() >= start + Duration::from_secs(10));
        // 推进到恢复时刻，避免实等。新的限流周期允许再次减半。
        state.until = Some(start);
    }
    let _permit = quota.acquire(&job)?.unwrap();
    quota.pause(2, &job);
    assert_eq!(quota.state.lock().unwrap().max, 4);
    Ok(())
}

/// 进度由整批已完成文件加上当前活跃文件的字节数构成。重新下载时替换旧值，不重复累加。
struct Progress<'a> {
    job: &'a Job,
    title: &'static str,
    bytes: u64,
    done: Mutex<u64>,
}

impl Progress<'_> {
    fn update(&self, previous: &mut u64, current: u64) {
        let mut size = self.done.lock().expect("文件进度锁异常");
        *size = size.saturating_sub(*previous) + current;
        *previous = current;
        // 保留整批传输的单位，界面可以直接区分文件数和字节量。
        self.job.download_progress(self.title, *size, self.bytes);
    }
}

enum Outcome {
    Complete,
    Missing,
}

fn request(
    root: &Path,
    file: &File,
    alternative: Option<&Url>,
    has_fallback: bool,
    quota: &Quota,
    progress: &Progress<'_>,
) -> Result<Outcome> {
    let job = progress.job;
    let path = files::cached(root, &file.sha1)?;
    let mut previous = 0;
    // 临时故障与限流共用该文件的重试额度，只有来源明确给出等待时间才重试限流响应。
    let retries = crate::library::network::retries();
    let mut attempts = 0;
    loop {
        // 已有其他合法来源时直接切换，避免为可选的加速来源阻塞整个下载队列。
        if has_fallback
            && quota
                .state
                .lock()
                .expect("文件限流锁异常")
                .until
                .is_some_and(|end| end > Instant::now())
        {
            return Ok(Outcome::Missing);
        }
        let Some(permit) = quota.acquire(job)? else {
            return Ok(Outcome::Missing);
        };
        // 与其他安装和普通整合包下载共享并发名额。同一摘要排队期间，前一任务可能已写完。
        // 必须先拿到该缓存路径的使用权，再按本次清单的大小和完整 SHA-1 复核。
        let slot = network::reserve_download(&path, job)?;
        if files::matches(&path, file.size, &file.sha1, job)? {
            job.track_file(&file.name, file.size, FileAction::Reuse)
                .finish();
            progress.update(&mut previous, file.size);
            return Ok(Outcome::Complete);
        }
        // 排队期间其他连接可能收到 429。返回循环顶部前自动释放名额，限流等待不阻塞其他来源。
        let split = {
            let state = quota.state.lock().expect("文件限流锁异常");
            if quota.exhausted.load(Ordering::Acquire)
                || state.active > state.max
                || state.until.is_some_and(|end| end > Instant::now())
            {
                continue;
            }
            // 限流后的整个批次停用额外分段，避免恢复时再次挤满服务端。网络重试也直接走单路。
            attempts == 0 && state.until.is_none()
        };
        // 按获得下载名额的实际文件登记，等待限流和转手动补齐期间不占用活动行。
        let activity = job.track_file(&file.name, file.size, FileAction::Download);
        let result = network::authorized(
            file,
            alternative,
            &path,
            split,
            has_fallback,
            job,
            |current| {
                activity.received(current);
                progress.update(&mut previous, current)
            },
        );
        drop(slot);
        let Err(error) = result else {
            activity.finish();
            return Ok(Outcome::Complete);
        };
        drop(activity);
        job.check()?;
        progress.update(&mut previous, 0);
        // 仅来源或网络不可用时允许改用别的渠道。长度、摘要、写盘等错误直接上报。
        let Some(failure) = error.downcast_ref::<Failure>() else {
            return Err(error);
        };
        if failure.status == 429 {
            if attempts < retries && let Some(seconds) = failure.after {
                attempts += 1;
                quota.pause(seconds, job);
                continue;
            }
            // 避免整合包内数百个附件在同一来源持续撞上限流，已开始的传输仍正常完成。
            quota.exhausted.store(true, Ordering::Release);
        } else if !has_fallback && attempts < retries && network::transient(&error) {
            attempts += 1;
            drop(permit);
            network::wait(job, Duration::from_millis(600))?;
            continue;
        }
        // 拒绝授权、文件下架、跳转失效等交由同文件匹配或手动补齐。日志不包含链接或请求头。
        let source = if alternative.is_some() {
            "Modrinth"
        } else {
            "CurseForge"
        };
        let next = if has_fallback {
            "回到原下载源"
        } else {
            "转入补齐流程"
        };
        eprintln!("{source} 文件 {} {next}，{failure}", file.id);
        return Ok(Outcome::Missing);
    }
}

fn download<'a>(
    root: &Path,
    files: &[&'a File],
    match_modrinth: bool,
    job: &Job,
) -> Result<Vec<&'a File>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let mut pending = Vec::new();
    // 大文件先开始，完整保留清单序号，手动补齐仍按清单显示。没有直连地址时绝不猜测链接。
    let mut order: Vec<_> = (0..files.len()).collect();
    order.sort_unstable_by_key(|&i| Reverse(files[i].size));
    // 只在玩家允许匹配时为大附件提前查询。小文件直接走原源，缺件才在最后集中查询。
    let eager = if match_modrinth {
        order.partition_point(|&i| files[i].size >= files::MIB)
    } else {
        0
    };
    let groups: Vec<_> = (0..eager.div_ceil(MATCH_BATCH))
        .map(|_| OnceLock::new())
        .collect();
    let lookup_failed = AtomicBool::new(false);
    let progress = Progress {
        job,
        title: if eager > 0 {
            "下载整合包文件"
        } else {
            "下载 CurseForge 文件"
        },
        bytes: files.iter().map(|file| file.size).sum(),
        done: Mutex::new(0),
    };
    let count = files.len();
    // 两个来源独立处理 429，所有文件和分段仍然共用玩家选择的并发总数与同路径独占权。
    let max = count.min(crate::io::MAX_DOWNLOAD_PARALLELISM);
    let direct = Quota::new(max);
    let matched = Quota::new(max);
    // 首个请求还在等待响应时也显示正确的传输阶段，尤其是只有一个 ZIP 的预览下载。
    job.download_progress(progress.title, 0, progress.bytes);
    // 大附件每四个分流一个，没有直连地址的大附件也一起查询。调度和预查共用排序后的全局序号，
    // 不在每个批次重新从零计数，避免跨批次时多发无关摘要或漏掉将要分流的文件。
    let should_match =
        |rank: usize| rank < eager && (rank % 4 == 0 || files[order[rank]].download.is_none());
    let mut results = network::download_batch((0..count).collect(), job, |rank| {
        let index = order[rank];
        let file = files[index];
        let candidates = if should_match(rank) {
            let batch = rank / MATCH_BATCH;
            // 首个分流线程只提交本组需要匹配的摘要。成功但没有匹配项也保留空表，
            // 仅查询失败或跳过时返回 None，其他批次的失败不会让本组重复查询。
            groups[batch]
                .get_or_init(|| {
                    if lookup_failed.load(Ordering::Acquire) {
                        return None;
                    }
                    let range = batch * MATCH_BATCH..((batch + 1) * MATCH_BATCH).min(eager);
                    let group: Vec<_> = range
                        .filter(|&rank| should_match(rank))
                        .map(|rank| files[order[rank]])
                        .collect();
                    match alternate(&group, 4, job) {
                        Ok(urls) => Some(urls),
                        Err(error) => {
                            lookup_failed.store(true, Ordering::Release);
                            eprintln!("同文件预查失败，继续使用原下载源，{error:#}");
                            None
                        }
                    }
                })
                .as_ref()
        } else {
            None
        };
        job.check()?;
        if let Some(url) = candidates.and_then(|urls| urls.get(&file.sha1)) {
            let fallback = file.download.is_some();
            let result = request(root, file, Some(url), fallback, &matched, &progress)?;
            if matches!(result, Outcome::Complete) || !fallback {
                return Ok((index, result, false));
            }
        }
        let result = if file.download.is_some() {
            request(root, file, None, false, &direct, &progress)?
        } else {
            Outcome::Missing
        };
        // 仅在仍缺件且尚无有效查询结果时，才需要在补齐阶段查一次 Modrinth。
        Ok((index, result, candidates.is_none()))
    })?;
    results.sort_unstable_by_key(|(index, _, _)| *index);
    let mut missing = Vec::new();
    for (index, outcome, query) in results {
        if let Outcome::Missing = outcome {
            missing.push((files[index], query && match_modrinth));
        }
    }
    // 没有匹配到的文件照常交给手动补齐，已经通过任一渠道取得的文件不再加入第二次传输。
    let candidates: Vec<_> = missing
        .iter()
        .filter_map(|&(file, query)| query.then_some(file))
        .collect();
    if !candidates.is_empty() {
        job.progress("在 Modrinth 匹配同一文件", 0, candidates.len());
    }
    let matches = alternate(&candidates, 10, job).unwrap_or_else(|error| {
        eprintln!("同文件查询失败，等待手动补齐，{error:#}");
        HashMap::new()
    });
    job.check()?;
    let mut unresolved = network::download_batch(missing, job, |(file, _)| {
        if let Some(url) = matches.get(&file.sha1)
            && matches!(
                request(root, file, Some(url), false, &matched, &progress)?,
                Outcome::Complete
            )
        {
            return Ok(None);
        }
        Ok(Some(file.sha1.as_str()))
    })?;
    let unresolved: HashSet<_> = unresolved.drain(..).flatten().collect();
    pending.extend(
        files
            .iter()
            .copied()
            .filter(|file| unresolved.contains(file.sha1.as_str())),
    );
    // 并发传输结束后再次确认未取消。仍有缺件时下一步直接进入补齐，避免误报已完成。
    job.check()?;
    if pending.is_empty() {
        job.progress("文件传输完成", count, count);
    }
    Ok(pending)
}

pub(super) fn obtain(
    root: &Path,
    files: &[File],
    options: &Options,
    prompt: &dyn Fn(Manual),
    job: &Job,
) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let mut seen = HashMap::new();
    let mut wanted = Vec::new();
    let mut needed = 0u64;
    job.progress("核对本地文件", 0, files.len());
    for (index, file) in files.iter().enumerate() {
        job.check()?;
        if let Some(previous) = seen.insert(&file.sha1, file.size) {
            ensure!(
                previous == file.size,
                "同一 SHA-1 对应多个不一致的文件大小。"
            );
            job.progress("核对本地文件", index + 1, files.len());
            continue;
        }
        let path = files::cached(root, &file.sha1)?;
        // 仅复用校验通过的本地文件，缺件留给下方的下载或手动补齐。
        let cached = job.track_file(&file.name, file.size, FileAction::Reuse);
        if !files::matches(&path, file.size, &file.sha1, job)? {
            // 仅预估下载剩余量。真正写入前仍会锁定并复核断点，整件重取将重新检查空间。
            let partial = path.with_extension("part");
            let offset = if files::exists(&partial, false)? {
                std::fs::symlink_metadata(partial)?.len()
            } else {
                0
            };
            needed = needed.saturating_add(file.size.saturating_sub(offset));
            wanted.push(file);
        } else {
            cached.finish();
        }
        job.progress("核对本地文件", index + 1, files.len());
    }
    // 下载和手动补齐共用缓存，计入去重后仍缺失的文件。
    crate::io::space::require(root, needed)?;
    let pending = download(root, &wanted, options.match_modrinth, job)?;
    if !pending.is_empty() {
        // 无直连地址时可能没有任何下载任务，弹窗前也需响应用户刚发出的取消。
        job.check()?;
        // 手动补齐按整份文件复制，需要独立于现有断点的临时空间。
        crate::io::space::require(
            root,
            pending
                .iter()
                .fold(0u64, |n, file| n.saturating_add(file.size)),
        )?;
        manual(root, &pending, options, prompt, job)?;
    }
    job.check()
}
