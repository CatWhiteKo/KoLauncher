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
