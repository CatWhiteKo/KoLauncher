//! 游戏文件的短期来源记录与并发调整。状态仅保存在进程内，不包含下载地址或文件名。
use super::DownloadKind;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

const FRESH: Duration = Duration::from_secs(300);
const COOLDOWN: Duration = Duration::from_secs(30);
const OBSERVE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Default)]
struct Record {
    speed: u64,
    samples: u8,
    sampled: Option<Instant>,
    failures: u8,
    updated: Option<Instant>,
    retry_at: Option<Instant>,
    server_retry_at: Option<Instant>,
}

impl Record {
    fn fresh(mut self, now: Instant) -> Self {
        // 过期记录不参与新任务，通过同一个检查使 UI 和调度看到一致的状态。
        if self
            .updated
            .is_some_and(|at| now.saturating_duration_since(at) < FRESH)
        {
            if self
                .sampled
                .is_none_or(|at| now.saturating_duration_since(at) >= FRESH)
            {
                self.speed = 0;
                self.samples = 0;
            }
            self
        } else {
            Self::default()
        }
    }

    fn cooling(self, now: Instant) -> bool {
        self.retry_at.is_some_and(|at| at > now)
    }
}

#[derive(Default)]
struct History {
    sources: [[Record; 2]; 4],
    last_probe: [Option<Instant>; 4],
}

#[derive(Clone, Copy)]
pub(crate) enum Observation {
    Success(u64),
    Timeout,
    Throttled(Duration),
}

impl History {
    fn record(&mut self, kind: DownloadKind, mirror: bool, now: Instant, outcome: Observation) {
        let entry = &mut self.sources[kind as usize][usize::from(mirror)];
        *entry = entry.fresh(now);
        entry.updated = Some(now);
        match outcome {
            Observation::Success(rate) => {
                entry.sampled = Some(now);
                entry.speed = if entry.samples == 0 {
                    rate
                } else {
                    (entry.speed / 4) * 3 + rate / 4
                };
                entry.samples = entry.samples.saturating_add(1);
                entry.failures = 0;
                // 同批已发出的请求可能成功，仍尊重之前明确收到的等待时间。
            }
            Observation::Timeout => {
                entry.failures = entry.failures.saturating_add(1);
                if entry.failures >= 2 && !entry.cooling(now) {
                    entry.retry_at = Some(now + COOLDOWN);
                    entry.failures = 0;
                }
            }
            Observation::Throttled(delay) => {
                let deadline = now + delay.clamp(COOLDOWN, FRESH);
                entry.retry_at = Some(entry.retry_at.map_or(deadline, |old| old.max(deadline)));
                entry.server_retry_at = Some(
                    entry
                        .server_retry_at
                        .map_or(deadline, |old| old.max(deadline)),
                );
            }
        }
    }

    fn choose(&self, kind: DownloadKind, mirror_enabled: bool, now: Instant) -> bool {
        if !mirror_enabled {
            return false;
        }
        let [official, mirror] = self.sources[kind as usize].map(|entry| entry.fresh(now));
        if official.cooling(now) && !mirror.cooling(now) {
            return true;
        }
        if mirror.cooling(now) {
            return false;
        }
        // 至少两次有效样本且差距明显才临时选择官方。单次慢启动不改变下一份文件的来源。
        !(official.samples >= 2
            && mirror.samples >= 2
            && official.speed > mirror.speed.saturating_mul(2).max(64 * 1024))
    }
}

static HISTORY: Mutex<History> = Mutex::new(History {
    sources: [[Record {
        speed: 0,
        samples: 0,
        sampled: None,
        failures: 0,
        updated: None,
        retry_at: None,
        server_retry_at: None,
    }; 2]; 4],
    last_probe: [None; 4],
});

pub(super) fn record(kind: DownloadKind, mirror: bool, outcome: Observation) {
    HISTORY
        .lock()
        .expect("网络记录锁异常")
        .record(kind, mirror, Instant::now(), outcome);
}

pub(crate) fn preferred(kind: DownloadKind, mirror_enabled: bool) -> bool {
    HISTORY
        .lock()
        .expect("网络记录锁异常")
        .choose(kind, mirror_enabled, Instant::now())
}

pub(crate) fn recent(kind: DownloadKind, mirror: bool) -> (Option<u64>, bool) {
    let now = Instant::now();
    let entry = HISTORY.lock().expect("网络记录锁异常").sources[kind as usize][usize::from(mirror)]
        .fresh(now);
    (
        (entry.samples > 0).then_some(entry.speed),
        entry.cooling(now),
    )
}

pub(super) fn alternate_ready(kind: DownloadKind, mirror: bool) -> bool {
    !recent(kind, mirror).1
}

/// 每个文件单独记录另一来源的状态，不能把一次换源算作对同一地址的重试。
#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceState {
    Untried,
    Retryable,
    Failed,
}

pub(super) struct SourceAttempts {
    pub(super) mirror: bool,
    other: SourceState,
    retries: std::ops::RangeInclusive<u64>,
}

impl SourceAttempts {
    pub(super) fn new(first: bool, retries: u64) -> Self {
        Self {
            mirror: first,
            other: SourceState::Untried,
            // 两站共用额外请求的上限；重试为零时范围为空，但仍可首次访问另一站。
            retries: 1..=retries,
        }
    }

    /// 传输层最多主动换源一次。只有实际切换才占用备用源的首次访问机会。
    pub(super) fn record_transfer(&mut self, actual_mirror: bool) {
        if self.mirror != actual_mirror {
            // 原站只是低速，并非永久失效；若再回到它，必须消耗一次网络重试。
            self.other = SourceState::Retryable;
            self.mirror = actual_mirror;
        }
    }

    pub(super) fn after_failure(
        &mut self,
        kind: DownloadKind,
        mirror_enabled: bool,
        error: &anyhow::Error,
    ) -> Option<u64> {
        // 分片读写和本地文件错误与服务端无关，不能换源，也不能消耗网络重试次数。
        if error.is::<std::io::Error>() {
            return None;
        }
        // 镜像刚达到连续失败上限时仍能转向官方；反向切换必须重新检查镜像权限和冷却。
        let can_switch = (self.mirror || mirror_enabled) && alternate_ready(kind, !self.mirror);
        // 限流、缺失和校验失败都不能在原站重试。仅官方模式仍按原有上限重试临时故障。
        let can_retry = super::download::transient(error)
            && (!self.mirror || mirror_enabled && alternate_ready(kind, true));
        self.advance(can_switch, can_retry)
    }

    /// 返回零表示立即首访备用源，正数是需要退避的重试序号，耗尽时交还原始错误。
    fn advance(&mut self, can_switch: bool, can_retry: bool) -> Option<u64> {
        // 优先换到可用的另一站；如果它已经失败过，只有临时故障才允许再次访问。
        let switch = can_switch && self.other != SourceState::Failed;
        let retry = if switch && self.other == SourceState::Untried {
            0
        } else if switch || can_retry {
            self.retries.next()?
        } else {
            return None;
        };
        if switch {
            // 换源后记住刚失败的站点能否重试，避免下一轮又请求缺失或已限流的地址。
            self.other = if can_retry {
                SourceState::Retryable
            } else {
                SourceState::Failed
            };
            self.mirror = !self.mirror;
        }
        Some(retry)
    }
}

#[derive(Debug)]
pub(super) struct RateLimited(DownloadKind, u64);

impl std::fmt::Display for RateLimited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} · {} {} s",
            self.0.label(),
            crate::locale::tr("下载源限流，请稍后重试"),
            self.1
        )
    }
}

impl std::error::Error for RateLimited {}

pub(super) fn check_rate_limit(kind: DownloadKind, mirror: bool) -> anyhow::Result<()> {
    let now = Instant::now();
    let lock = HISTORY.lock().expect("网络记录锁异常");
    if let Some(until) = lock.sources[kind as usize][usize::from(mirror)].server_retry_at
        && let Some(left) = until.checked_duration_since(now)
    {
        return Err(RateLimited(kind, left.as_secs() + 1).into());
    }
    Ok(())
}

pub(super) fn probe(kind: DownloadKind, target_mirror: bool) -> bool {
    let now = Instant::now();
    let mut history = HISTORY.lock().expect("网络记录锁异常");
    if history.sources[kind as usize][usize::from(target_mirror)].cooling(now) {
        return false;
    }
    // 每类一次只让一个慢连接试探另一来源，避免一批大文件同时换源。
    let last = &mut history.last_probe[kind as usize];
    if last.is_some_and(|at| now.saturating_duration_since(at) < COOLDOWN) {
        return false;
    }
    *last = Some(now);
    true
}

/// 实际派发上限从保守值起步。有等待队列时逐步增加，遇到限流、超时或增开后吞吐下降会收缩。
pub(super) struct Concurrency {
    target: usize,
    baseline: Option<(u64, usize)>,
    last: Instant,
    totals: (u64, u64, u64),
    next_growth: Instant,
}

impl Concurrency {
    pub(super) fn new(now: Instant, totals: (u64, u64, u64)) -> Self {
        Self {
            // 低于用户并发上限且没有最近失败时，首次队列直接尝试填满链路。
            target: 8,
            baseline: None,
            last: now,
            totals,
            next_growth: now,
        }
    }

    pub(super) fn limit(&self, maximum: usize) -> usize {
        self.target.min(maximum)
    }

    pub(super) fn sample(
        &mut self,
        now: Instant,
        totals: (u64, u64, u64),
        maximum: usize,
        saturated: bool,
    ) {
        let elapsed = now.saturating_duration_since(self.last);
        if elapsed < OBSERVE {
            return;
        }
        let (bytes, faults, throttled) = totals;
        let (old_bytes, old_faults, old_throttled) = self.totals;
        self.totals = totals;
        self.last = now;
        self.target = self.limit(maximum);
        // 未派发完的文件留在队列中，在途文件自然完成。限流优先于采样速度。
        if throttled > old_throttled || faults.saturating_sub(old_faults) >= 2 {
            self.target = (self.target / 2).max(1);
            self.baseline = None;
            self.next_growth = now + OBSERVE * 3;
        } else if saturated && bytes > old_bytes && now >= self.next_growth {
            let rate = (bytes.saturating_sub(old_bytes) as f64 / elapsed.as_secs_f64()) as u64;
            if let Some((before, slots)) = self.baseline
                && self.target > slots
                && rate < before.saturating_mul(3) / 4
            {
                self.target = slots;
                self.baseline = None;
                self.next_growth = now + OBSERVE * 3;
                return;
            }
            self.baseline = Some((rate, self.target));
            self.target = (self.target + 8).min(maximum);
        }
    }

    pub(super) fn reset_sample(&mut self, now: Instant, totals: (u64, u64, u64)) {
        self.last = now;
        self.totals = totals;
        self.baseline = None;
    }
}

#[test]
fn zero_retries_allow_one_fallback_but_never_repeat_a_source() {
    // 镜像缺少文件和临时断线都应立即转向官方；两站各试一次后不能再绕回镜像。
    for temporary in [false, true] {
        let mut attempts = SourceAttempts::new(true, 0);
        assert_eq!(attempts.advance(true, temporary), Some(0));
        assert!(!attempts.mirror);
        assert_eq!(attempts.advance(true, true), None);
    }

    // 仅官方、备用源冷却和本地写盘失败均没有可用的换源机会。
    let mut official = SourceAttempts::new(false, 0);
    let missing = anyhow::anyhow!("文件缺失");
    assert_eq!(official.after_failure(DownloadKind::Client, false, &missing), None);
    let mut mirror = SourceAttempts::new(true, 0);
    assert_eq!(mirror.advance(false, true), None);
    let disk = anyhow::Error::from(std::io::Error::other("写盘失败")).context("无法写入游戏分片");
    assert_eq!(mirror.after_failure(DownloadKind::Assets, true, &disk), None);
}

#[test]
fn slow_probe_tracks_the_final_source_and_requires_a_retry_to_return() {
    // 自适应选源可能从任一站起步。即使第二站刚连接就失败，零重试也不再访问任一站。
    for first in [true, false] {
        let mut attempts = SourceAttempts::new(first, 0);
        attempts.record_transfer(!first);
        assert_eq!(attempts.mirror, !first);
        assert_eq!(attempts.advance(true, true), None);

        // 有重试额度才可以再试低速原站；第二站的首次访问本身不扣额度。
        let mut retry = SourceAttempts::new(first, 1);
        retry.record_transfer(!first);
        assert_eq!(retry.advance(true, false), Some(1));
        assert_eq!(retry.mirror, first);
        assert_eq!(retry.advance(true, true), None);

        // 允许探测但实际没有换源时，仍可免费切到尚未请求的站点。
        let mut unchanged = SourceAttempts::new(first, 0);
        unchanged.record_transfer(first);
        assert_eq!(unchanged.advance(true, false), Some(0));
        assert_eq!(unchanged.mirror, !first);
    }
}

#[test]
fn source_fallback_preserves_the_shared_retry_budget() {
    // 镜像永久失败后，额外的一次机会只给临时中断的官方源，不能再试已失败的镜像。
    let mut attempts = SourceAttempts::new(true, 1);
    assert_eq!(attempts.advance(true, false), Some(0));
    assert_eq!(attempts.advance(true, true), Some(1));
    assert!(!attempts.mirror);
    assert_eq!(attempts.advance(true, true), None);

    // 自适应选源先走官方时也遵循同一规则，两站都临时失败不会把重试上限翻倍。
    let mut adaptive = SourceAttempts::new(false, 1);
    assert_eq!(adaptive.advance(true, true), Some(0));
    assert!(adaptive.mirror);
    assert_eq!(adaptive.advance(true, true), Some(1));
    assert!(!adaptive.mirror);
    assert_eq!(adaptive.advance(true, true), None);
}

#[test]
fn recent_source_preferences_expire_and_official_only_stays_official() {
    use DownloadKind::*;
    let mut history = History::default();
    let now = Instant::now();
    history.record(Maven, true, now, Observation::Timeout);
    assert!(history.choose(Maven, true, now));
    history.record(Maven, true, now, Observation::Timeout);
    assert!(!history.choose(Maven, true, now));
    assert!(history.choose(Client, true, now));
    assert!(!history.choose(Client, false, now));
    assert!(history.choose(Maven, true, now + FRESH));
    for _ in 0..2 {
        history.record(Assets, false, now, Observation::Success(512 * 1024));
        history.record(Assets, true, now, Observation::Success(64 * 1024));
    }
    assert!(!history.choose(Assets, true, now));
    assert!(history.choose(Assets, true, now + FRESH));
}

#[test]
fn concurrency_responds_to_network_without_exceeding_user_limit() {
    let start = Instant::now();
    let mut cap = Concurrency::new(start, (0, 0, 0));
    assert_eq!(cap.limit(1), 1);
    cap.sample(start + OBSERVE, (1000, 0, 0), 12, true);
    assert_eq!(cap.limit(12), 12);
    cap.sample(start + OBSERVE * 2, (1200, 0, 0), 12, true);
    assert_eq!(cap.limit(12), 8);
    cap.sample(start + OBSERVE * 3, (1500, 0, 1), 12, true);
    assert_eq!(cap.limit(12), 4);
    cap.sample(start + OBSERVE * 4, (1600, 0, 1), 12, false);
    assert_eq!(cap.limit(12), 4);
}
