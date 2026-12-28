//! Thread-safe, process-wide TTS rate-limit scheduler shared across concurrent
//! book synthesis workers, voice previews, and API key slots.
//!
//! # Scope and key safety
//! Rate-limit buckets are keyed strictly by `(provider, canonical_origin)`.
//! Credentials (`Access::key`), URL userinfo, queries, and paths are never
//! included in the scope key. Adding a second key slot for the same provider
//! connection therefore shares the same project/account limits instead of
//! multiplying concurrency or request-rate budgets, while independent
//! providers or self-hosted server origins proceed without blocking each other.
//!
//! # Metadata and backoff
//! Without modifying transport signatures, [`Permit::observe`] honors actual
//! `Retry-After` seconds carried in [`Failure::RateLimited`] and adapts shared
//! concurrency downward on 429 responses, falling back to conservative bounded
//! exponential backoff when a 429 omits `Retry-After`. If HTTP response headers
//! are available, [`Permit::observe_headers`] additionally adopts provider
//! concurrency, request-limit, and reset headers.

mod policy;
#[cfg(test)]
mod tests;

use crate::{Access, Failure};
use policy::{
    HeaderHints, MAX_LEARNED_CONCURRENCY, MAX_LEARNED_RPM, Policy, ScopeKey, fallback_backoff,
    parse_rate_headers,
};
use reqwest::header::HeaderMap;
use std::{
    collections::{HashMap, VecDeque},
    fmt,
    sync::{
        Arc, Condvar, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const CANCEL_POLL: Duration = Duration::from_millis(25);
const RECOVERY_CLEAN_STREAK: u32 = 8;
const MIN_ADAPTIVE_RPM: usize = 3;
const MIN_SAMPLES_FOR_RPM_ADAPT: usize = 4;
const MAX_TRACKED_GRANTS: usize = 4_096;
const MAX_CACHED_BUCKETS: usize = 256;

static GLOBAL: OnceLock<Scheduler> = OnceLock::new();

fn global() -> &'static Scheduler {
    GLOBAL.get_or_init(Scheduler::new)
}

/// Acquire a process-wide scheduling [`Permit`] for `access`.
///
/// Blocks fairly (FIFO) until the shared `(provider, origin)` scope has an
/// available concurrency slot, any active 429 `Retry-After` cooldown has
/// elapsed, and the sliding request window permits another dispatch.
///
/// Polls `cancel` periodically throughout any wait so timed backoffs and
/// contended slots abort promptly with [`Failure::Cancelled`].
pub fn acquire(access: &Access<'_>, cancel: &AtomicBool) -> Result<Permit, Failure> {
    global().acquire(access, cancel)
}

/// Non-blocking remaining timed wait (active 429 cooldown or sliding-window
/// reset) for `access`'s shared scope, if any.
pub fn cooldown_remaining(access: &Access<'_>) -> Option<Duration> {
    global().cooldown_remaining(access)
}

/// RAII scheduling permit holding one in-flight slot on a shared provider
/// scope. Dropping the permit releases the slot and wakes queued waiters.
pub struct Permit {
    bucket: Arc<Bucket>,
    policy: Policy,
    acquired_epoch: u64,
    observed_failure: AtomicBool,
    observed_rate_limit: AtomicBool,
}

pub(crate) fn observe_response(access: &Access<'_>, headers: &HeaderMap) {
    let hints = parse_rate_headers(headers);
    if hints == HeaderHints::default() {
        return;
    }
    let bucket = global().bucket_for(ScopeKey::from_access(access));
    let mut state = bucket.state.lock().unwrap_or_else(PoisonError::into_inner);
    state.apply_headers(hints, &Policy::for_access(access), Instant::now());
    drop(state);
    bucket.cv.notify_all();
}
impl Permit {
    /// Record an observed request failure against the shared scope.
    ///
    /// [`Failure::RateLimited`] applies shared `Retry-After` backoff (or
    /// conservative exponential backoff when `Retry-After` is `0`) and reduces
    /// shared concurrency across all books, previews, and key slots targeting
    /// this scope. Other failures (`Quota`, `Unauthorized`, `Unsent`,
    /// `Cancelled`, etc.) do not impose a shared cooldown so key failover and
    /// sibling requests are not needlessly blocked.
    pub fn observe(&self, failure: &Failure) {
        self.observed_failure.store(true, Ordering::Release);
        let Failure::RateLimited(retry_after_secs) = *failure else {
            return;
        };
        let first_for_permit = !self.observed_rate_limit.swap(true, Ordering::AcqRel);
        let now = Instant::now();
        let mut state = self
            .bucket
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.observe_rate_limit(
            retry_after_secs,
            &self.policy,
            self.acquired_epoch,
            first_for_permit,
            now,
        );
    }

    /// Optional hook to feed actual provider HTTP rate-limit response headers
    /// (`retry-after`, `retry-after-ms`, `x-ratelimit-*-requests`,
    /// `ratelimit-*`, `maximum-concurrent-requests`) into the shared scope
    /// without storing raw header values.
    pub fn observe_headers(&self, headers: &HeaderMap) {
        let hints = parse_rate_headers(headers);
        if hints == HeaderHints::default() {
            return;
        }
        let now = Instant::now();
        let (throttled, wake) = {
            let mut state = self
                .bucket
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let prev_conc = state.effective_concurrency(&self.policy);
            let throttled = state.apply_headers(hints, &self.policy, now);
            let wake = !throttled && state.effective_concurrency(&self.policy) > prev_conc;
            (throttled, wake)
        };
        if throttled {
            self.observed_failure.store(true, Ordering::Release);
        } else if wake {
            self.bucket.cv.notify_all();
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let clean = !self.observed_failure.load(Ordering::Acquire) && !std::thread::panicking();
        let now = Instant::now();
        {
            let mut state = self
                .bucket
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.release(&self.policy, clean, now);
        }
        self.bucket.cv.notify_all();
    }
}

impl fmt::Debug for Permit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Permit")
            .field("scope", &self.bucket.scope)
            .field("max_concurrency", &self.policy.max_concurrency)
            .field(
                "observed_failure",
                &self.observed_failure.load(Ordering::Relaxed),
            )
            .finish()
    }
}

struct Scheduler {
    buckets: Mutex<HashMap<ScopeKey, Arc<Bucket>>>,
}

impl Scheduler {
    fn new() -> Self {
        Self {
            buckets: Mutex::new(HashMap::new()),
        }
    }

    fn acquire(&self, access: &Access<'_>, cancel: &AtomicBool) -> Result<Permit, Failure> {
        let scope = ScopeKey::from_access(access);
        let policy = Policy::for_access(access);
        self.acquire_with_policy(scope, policy, cancel)
    }

    fn acquire_with_policy(
        &self,
        scope: ScopeKey,
        policy: Policy,
        cancel: &AtomicBool,
    ) -> Result<Permit, Failure> {
        if cancel.load(Ordering::Acquire) {
            return Err(Failure::Cancelled);
        }
        let bucket = self.bucket_for(scope);
        let mut state = bucket.state.lock().unwrap_or_else(PoisonError::into_inner);
        if cancel.load(Ordering::Acquire) {
            return Err(Failure::Cancelled);
        }

        let ticket = state.next_ticket;
        state.next_ticket = state.next_ticket.wrapping_add(1);
        state.waiters.push_back(ticket);

        loop {
            if cancel.load(Ordering::Acquire) {
                let was_front = state.remove_waiter(ticket);
                drop(state);
                if was_front {
                    bucket.cv.notify_all();
                }
                return Err(Failure::Cancelled);
            }

            let now = Instant::now();
            let is_front = state.waiters.front() == Some(&ticket);
            let wait_for = if !is_front {
                CANCEL_POLL
            } else {
                let max_conc = state.effective_concurrency(&policy);
                let ready_at = state.earliest_ready_at(now, &policy);
                if state.in_flight < max_conc && ready_at <= now {
                    state.waiters.pop_front();
                    state.in_flight += 1;
                    state.record_grant(now);
                    let acquired_epoch = state.rate_limit_epoch;
                    let wake_next = !state.waiters.is_empty() && state.in_flight < max_conc;
                    drop(state);
                    if wake_next {
                        bucket.cv.notify_all();
                    }
                    return Ok(Permit {
                        bucket,
                        policy,
                        acquired_epoch,
                        observed_failure: AtomicBool::new(false),
                        observed_rate_limit: AtomicBool::new(false),
                    });
                }
                if state.in_flight >= max_conc {
                    CANCEL_POLL
                } else {
                    ready_at.saturating_duration_since(now).min(CANCEL_POLL)
                }
            };

            let (next_state, _) = bucket
                .cv
                .wait_timeout(state, wait_for)
                .unwrap_or_else(PoisonError::into_inner);
            state = next_state;
        }
    }

    fn cooldown_remaining(&self, access: &Access<'_>) -> Option<Duration> {
        let scope = ScopeKey::from_access(access);
        let policy = Policy::for_access(access);
        self.cooldown_remaining_for(&scope, &policy)
    }

    fn cooldown_remaining_for(&self, scope: &ScopeKey, policy: &Policy) -> Option<Duration> {
        let bucket = {
            let map = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
            map.get(scope).cloned()
        }?;
        let now = Instant::now();
        let mut state = bucket.state.lock().unwrap_or_else(PoisonError::into_inner);
        let ready = state.earliest_ready_at(now, policy);
        if ready > now {
            Some(ready.saturating_duration_since(now))
        } else {
            None
        }
    }

    fn bucket_for(&self, scope: ScopeKey) -> Arc<Bucket> {
        let mut map = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = map.get(&scope) {
            return Arc::clone(existing);
        }
        if map.len() >= MAX_CACHED_BUCKETS {
            let now = Instant::now();
            map.retain(|_, b| Arc::strong_count(b) > 1 || !b.is_idle(now));
        }
        let bucket = Arc::new(Bucket::new(scope.clone()));
        map.insert(scope, Arc::clone(&bucket));
        bucket
    }
}

struct Bucket {
    scope: ScopeKey,
    state: Mutex<BucketState>,
    cv: Condvar,
}

impl Bucket {
    fn new(scope: ScopeKey) -> Self {
        Self {
            scope,
            state: Mutex::new(BucketState::default()),
            cv: Condvar::new(),
        }
    }

    fn is_idle(&self, now: Instant) -> bool {
        self.state.try_lock().is_ok_and(|state| state.is_idle(now))
    }
}

#[derive(Default)]
struct BucketState {
    in_flight: usize,
    waiters: VecDeque<u64>,
    next_ticket: u64,
    recent_grants: VecDeque<Instant>,
    cooldown_until: Option<Instant>,
    rate_limit_epoch: u64,
    rate_limit_streak: u32,
    clean_since_limit: u32,
    adaptive_concurrency: Option<usize>,
    adaptive_rpm: Option<usize>,
    server_concurrency_cap: Option<usize>,
    server_rpm_cap: Option<usize>,
}

impl BucketState {
    fn is_idle(&self, now: Instant) -> bool {
        self.in_flight == 0
            && self.waiters.is_empty()
            && self.cooldown_until.is_none_or(|until| until <= now)
            && self
                .recent_grants
                .back()
                .is_none_or(|&last| now.saturating_duration_since(last) >= Duration::from_secs(60))
    }

    fn base_concurrency(&self, policy: &Policy) -> usize {
        self.server_concurrency_cap
            .unwrap_or(policy.max_concurrency)
            .clamp(1, MAX_LEARNED_CONCURRENCY)
    }

    fn effective_concurrency(&self, policy: &Policy) -> usize {
        let ceiling = self.base_concurrency(policy);
        match self.adaptive_concurrency {
            Some(cap) => cap.clamp(1, ceiling),
            None => ceiling,
        }
    }

    fn base_rpm(&self, policy: &Policy) -> usize {
        match self.server_rpm_cap {
            Some(cap) => cap.clamp(1, MAX_LEARNED_RPM),
            None => policy.max_requests_per_window,
        }
    }

    fn effective_rpm(&self, policy: &Policy) -> usize {
        let ceiling = self.base_rpm(policy);
        if ceiling == 0 {
            return 0;
        }
        match self.adaptive_rpm {
            Some(cap) => cap.clamp(1, ceiling),
            None => ceiling,
        }
    }

    fn prune_grants(&mut self, now: Instant, window: Duration) {
        if window.is_zero() {
            self.recent_grants.clear();
            return;
        }
        while let Some(&oldest) = self.recent_grants.front() {
            if now.saturating_duration_since(oldest) >= window {
                self.recent_grants.pop_front();
            } else {
                break;
            }
        }
    }

    fn record_grant(&mut self, now: Instant) {
        if self.recent_grants.len() >= MAX_TRACKED_GRANTS {
            self.recent_grants.pop_front();
        }
        self.recent_grants.push_back(now);
    }

    fn remove_waiter(&mut self, ticket: u64) -> bool {
        let was_front = self.waiters.front() == Some(&ticket);
        if let Some(pos) = self.waiters.iter().position(|&id| id == ticket) {
            self.waiters.remove(pos);
        }
        was_front
    }

    fn extend_cooldown(&mut self, now: Instant, delay: Duration) {
        if delay.is_zero() {
            return;
        }
        let Some(target) = now.checked_add(delay) else {
            return;
        };
        self.cooldown_until = Some(
            self.cooldown_until
                .map_or(target, |existing| existing.max(target)),
        );
    }

    fn earliest_ready_at(&mut self, now: Instant, policy: &Policy) -> Instant {
        self.prune_grants(now, policy.window);
        let mut ready = now;
        if let Some(until) = self.cooldown_until {
            if until > ready {
                ready = until;
            } else {
                self.cooldown_until = None;
            }
        }
        let rpm = self.effective_rpm(policy);
        if rpm > 0 && !policy.window.is_zero() && self.recent_grants.len() >= rpm {
            let expire_idx = self.recent_grants.len() - rpm;
            if let Some(&ts) = self.recent_grants.get(expire_idx)
                && let Some(window_ready) = ts.checked_add(policy.window)
                && window_ready > ready
            {
                ready = window_ready;
            }
        }
        ready
    }

    fn observe_rate_limit(
        &mut self,
        retry_after_secs: u64,
        policy: &Policy,
        acquired_epoch: u64,
        first_for_permit: bool,
        now: Instant,
    ) {
        let is_new_wave = first_for_permit && acquired_epoch == self.rate_limit_epoch;
        if is_new_wave {
            self.rate_limit_epoch = self.rate_limit_epoch.wrapping_add(1);
            self.rate_limit_streak = self.rate_limit_streak.saturating_add(1);
            self.clean_since_limit = 0;

            let cur_conc = self.effective_concurrency(policy);
            if cur_conc > 1 {
                self.adaptive_concurrency = Some((cur_conc / 2).max(1));
            }

            self.prune_grants(now, policy.window);
            let cur_rpm = self.effective_rpm(policy);
            if cur_rpm > MIN_ADAPTIVE_RPM && self.recent_grants.len() >= MIN_SAMPLES_FOR_RPM_ADAPT {
                let observed = self
                    .recent_grants
                    .len()
                    .saturating_sub(1)
                    .max(MIN_ADAPTIVE_RPM);
                let halved = (cur_rpm / 2).max(MIN_ADAPTIVE_RPM);
                let next_rpm = observed.min(halved).min(cur_rpm);
                if next_rpm < cur_rpm {
                    self.adaptive_rpm = Some(next_rpm);
                }
            }
        } else if first_for_permit {
            self.clean_since_limit = 0;
        }

        let backoff = if retry_after_secs > 0 {
            Duration::from_secs(retry_after_secs).min(policy.max_backoff)
        } else {
            let streak = self.rate_limit_streak.max(1);
            fallback_backoff(policy.fallback_backoff, streak)
        };
        self.extend_cooldown(now, backoff);
    }

    fn apply_headers(&mut self, hints: HeaderHints, policy: &Policy, now: Instant) -> bool {
        let mut throttled = false;
        if let Some(conc) = hints.concurrency_limit {
            self.server_concurrency_cap = Some(conc.clamp(1, MAX_LEARNED_CONCURRENCY));
        }
        if let Some(rpm) = hints.request_limit {
            self.server_rpm_cap = Some(rpm.clamp(1, MAX_LEARNED_RPM));
        }
        if let Some(retry_after) = hints.retry_after
            && !retry_after.is_zero()
        {
            self.extend_cooldown(now, retry_after.min(policy.max_backoff));
            throttled = true;
        }
        if hints.requests_remaining == Some(0) {
            throttled = true;
            if let Some(reset) = hints.requests_reset
                && !reset.is_zero()
            {
                self.extend_cooldown(now, reset.min(policy.max_backoff));
            }
        }
        if throttled {
            self.clean_since_limit = 0;
        }
        throttled
    }

    fn release(&mut self, policy: &Policy, clean: bool, now: Instant) {
        self.in_flight = self.in_flight.saturating_sub(1);
        if clean && self.cooldown_until.is_none_or(|until| now >= until) {
            self.cooldown_until = None;
            self.rate_limit_streak = 0;
            self.clean_since_limit = self.clean_since_limit.saturating_add(1);
            if self.clean_since_limit >= RECOVERY_CLEAN_STREAK {
                self.clean_since_limit = 0;
                if let Some(conc) = self.adaptive_concurrency {
                    let ceiling = self.base_concurrency(policy);
                    let next = conc.saturating_add(1);
                    self.adaptive_concurrency = if next >= ceiling { None } else { Some(next) };
                }
                if let Some(rpm) = self.adaptive_rpm {
                    let ceiling = self.base_rpm(policy);
                    if ceiling == 0 {
                        self.adaptive_rpm = None;
                    } else {
                        let next = rpm.saturating_add(1);
                        self.adaptive_rpm = if next >= ceiling { None } else { Some(next) };
                    }
                }
            }
        }
    }
}
