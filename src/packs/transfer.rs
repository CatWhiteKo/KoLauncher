//! CurseForge 文件传输和缺件补齐。
//! 每个摘要只获取一次，先核对本地缓存，再按授权下载，最后允许同文件匹配和手动选择。

use super::{
    Missing, Options,
    curse::File,
    files,
    network::{self, Failure},
};
use crate::job::Job;
use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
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
        // 匹配成功后立即复制到本机缓存，再核对一次摘要。保留用户原件，绝不移动或覆盖它。
        let cache = files::cached(self.root, &hash)?;
        if path != cache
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
            // 监听目录只读一层，即便路径后来变成文件，也不能把它当作用户手选的附件读取。
            if !files::exists(path, true).unwrap_or(false) {
                continue;
            }
            let Ok(entries) = fs::read_dir(path) else {
                continue;
            };
            active.push(path);
            for item in entries.flatten() {
                self.candidate(&item.path(), false)?;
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

fn alternate(files: &[&File], job: &Job) -> Result<HashMap<String, Url>> {
    let mut found = HashMap::new();
    for batch in files.chunks(50) {
        job.check()?;
        // 只向 Modrinth 提交 SHA-1。文件名、来源编号、路径、用户信息和票据都不会发送。
        let hashes: Vec<_> = batch.iter().map(|file| &file.sha1).collect();
        let response = network::post(
            Url::parse("https://api.modrinth.com/v2/version_files")?,
            &json!({ "algorithm":"sha1", "hashes":hashes }),
            10,
            job,
        );
        let Some(data) = response.ok().filter(|data| data.is_object()) else {
            job.check()?;
            eprintln!("Modrinth 同文件查询暂不可用，等待手动补齐。");
            break;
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
#[derive(Default)]
struct Quota {
    until: Mutex<Option<Instant>>,
}

impl Quota {
    fn pause(&self, seconds: u64) {
        let until = Instant::now() + Duration::from_secs(seconds);
        let mut pause = self.until.lock().expect("文件限流锁异常");
        *pause = Some(pause.map_or(until, |old| old.max(until)));
    }

    fn acquire(&self, job: &Job) -> Result<()> {
        let mut shown = 0;
        loop {
            job.check()?;
            let limit = *self.until.lock().expect("文件限流锁异常");
            let Some(remaining) = limit.and_then(|end| end.checked_duration_since(Instant::now()))
            else {
                return Ok(());
            };
            let seconds = remaining.as_secs() + 1;
            if shown != seconds {
                job.progress(&format!("下载已限流，{seconds} 秒后继续"), 0, 0);
                shown = seconds;
            }
            network::wait(job, remaining.min(Duration::from_millis(150)))?;
        }
    }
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
        // KiB 作为分母，避免大整合包的总字节数截断。
        self.job.progress(
            self.title,
            size.div_ceil(1024) as usize,
            self.bytes.div_ceil(1024) as usize,
        );
    }
}

/// 同一文件的网络重试、限流等待和票据续签各有一次机会，续签不会重置其他次数。
#[derive(Clone, Copy, Default)]
struct Attempt {
    renewed: bool,
    waited: bool,
    retried: bool,
}

enum Outcome {
    Complete,
    Missing,
    Expired(Attempt),
}

fn request(
    root: &Path,
    file: &File,
    alternative: Option<&Url>,
    quota: &Quota,
    progress: &Progress<'_>,
    mut attempt: Attempt,
) -> Result<Outcome> {
    let job = progress.job;
    let path = files::cached(root, &file.sha1)?;
    let mut previous = 0;
    loop {
        if file.ticket.is_empty() && alternative.is_none() {
            return Ok(Outcome::Missing);
        }
        quota.acquire(job)?;
        let result = network::authorized(file, alternative, &path, job, |current| {
            progress.update(&mut previous, current)
        });
        let Err(error) = result else {
            return Ok(Outcome::Complete);
        };
        job.check()?;
        progress.update(&mut previous, 0);
        if alternative.is_some() {
            // 备用来源返回错误内容可以手动补齐，但本机无法写入缓存时切换来源仍会失败。
            if error.downcast_ref::<std::io::Error>().is_some() {
                return Err(error).context("无法保存从 Modrinth 匹配到的文件。");
            }
            // 可选匹配错误不能替代原件。保留手动下载入口，不输出外部地址或响应。
            eprintln!("Modrinth 附件 {} 不可用，将由用户补齐。", file.id);
            return Ok(Outcome::Missing);
        }
        let Some(failure) = error.downcast_ref::<Failure>() else {
            return Err(error);
        };
        match failure.status {
            403 | 404 | 409 => return Ok(Outcome::Missing),
            410 if !attempt.renewed => {
                attempt.renewed = true;
                return Ok(Outcome::Expired(attempt));
            }
            429 if !attempt.waited && failure.after.is_some() => {
                attempt.waited = true;
                quota.pause(failure.after.context("服务限流信息无效。")?);
            }
            // 授权错误和完整性错误直接停止。临时故障、票据失效及限流各只允许一次恢复。
            status if !attempt.retried && status != 503 && network::transient(&error) => {
                attempt.retried = true;
                network::wait(job, Duration::from_millis(600))?;
            }
            _ => return Err(error).context("CurseForge 文件下载失败。"),
        }
    }
}

fn download<'a>(
    root: &Path,
    files: &[&'a File],
    alternatives: Option<&HashMap<String, Url>>,
    job: &Job,
) -> Result<Vec<&'a File>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let mut pending = Vec::new();
    let mut queue = Vec::new();
    for &file in files {
        if let Some(alternatives) = alternatives {
            if let Some(url) = alternatives.get(&file.sha1) {
                queue.push((file, Some(url)));
            } else {
                pending.push(file);
            }
        } else if file.ticket.is_empty() {
            pending.push(file);
        } else {
            queue.push((file, None));
        }
    }
    if queue.is_empty() {
        return Ok(pending);
    }
    let progress = Progress {
        job,
        title: if alternatives.is_some() {
            "从 Modrinth 下载匹配文件"
        } else {
            "下载 CurseForge 文件"
        },
        bytes: queue.iter().map(|(file, _)| file.size).sum(),
        done: Mutex::new(0),
    };
    let quota = Quota::default();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(queue.len().min(4))
        .build()?;
    // 所有线程只传输自己的文件，每次最多四个。结果按输入顺序收集，响应时间不决定匹配关系。
    let results = pool.install(|| {
        queue
            .par_iter()
            .map(|(file, url)| request(root, file, *url, &quota, &progress, Attempt::default()))
            .collect::<Result<Vec<_>>>()
    })?;
    let count = queue.len();
    let mut expired = Vec::new();
    for ((file, _), outcome) in queue.into_iter().zip(results) {
        match outcome {
            Outcome::Complete => {}
            Outcome::Missing => pending.push(file),
            Outcome::Expired(attempt) => expired.push((file, attempt)),
        }
    }
    // 大包可能在等待确认、安装游戏或限流期间整批过期。每次续签至多 50 个精确版本，
    // 立即下载本批后再续下一批，防止队尾文件在等待前面的大文件时再次失效。
    for group in expired.chunks(50) {
        quota.acquire(job)?;
        let originals = group.iter().map(|(file, _)| *file).collect::<Vec<_>>();
        let renewed = File::renew_batch(&originals, job)?;
        let results = pool.install(|| {
            renewed
                .par_iter()
                .zip(group.par_iter())
                .map(|(file, (_, attempt))| request(root, file, None, &quota, &progress, *attempt))
                .collect::<Result<Vec<_>>>()
        })?;
        for (original, outcome) in originals.into_iter().zip(results) {
            match outcome {
                Outcome::Complete => {}
                Outcome::Missing => pending.push(original),
                Outcome::Expired(_) => bail!("CurseForge 文件票据再次失效，请稍后重试。"),
            }
        }
    }
    job.progress("文件传输完成", count, count);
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
    job.progress("核对本地文件", 0, files.len());
    for (index, file) in files.iter().enumerate() {
        job.check()?;
        if let Some(previous) = seen.insert(&file.sha1, file.size) {
            ensure!(
                previous == file.size,
                "同一 SHA-1 对应多个不一致的文件大小。"
            );
            continue;
        }
        let path = files::cached(root, &file.sha1)?;
        if !files::matches(&path, file.size, &file.sha1, job)? {
            wanted.push(file);
        }
        job.progress("核对本地文件", index + 1, files.len());
    }
    let mut pending = download(root, &wanted, None, job)?;
    if options.match_modrinth && !pending.is_empty() {
        job.progress("在 Modrinth 匹配同一文件", 0, pending.len());
        let matches = alternate(&pending, job)?;
        pending = download(root, &pending, Some(&matches), job)?;
    }
    if !pending.is_empty() {
        manual(root, &pending, options, prompt, job)?;
    }
    job.check()
}
