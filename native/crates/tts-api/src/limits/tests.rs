use super::*;
use crate::Provider;
use reqwest::header::{HeaderName, HeaderValue};
use std::{sync::mpsc, thread};

fn access<'a>(provider: Provider, base: &'a str, key: &'a str, model: &'a str) -> Access<'a> {
    Access {
        provider,
        base,
        key,
        model,
    }
}

fn header_map(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for &(k, v) in pairs {
        let name = HeaderName::from_bytes(k.as_bytes()).unwrap();
        let value = HeaderValue::from_str(v).unwrap();
        map.insert(name, value);
    }
    map
}

#[test]
fn permit_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Permit>();
}

#[test]
fn scope_excludes_secrets_and_normalizes_origins() {
    let secret_a = "synthetic-secret-token-alpha";
    let secret_b = "synthetic-secret-token-beta";

    let slot_a = access(
        Provider::OpenAI,
        "https://api.openai.com/v1",
        secret_a,
        "gpt-4o-mini-tts",
    );
    let slot_b = access(
        Provider::OpenAI,
        "wss://API.OPENAI.COM:443/v1/realtime",
        secret_b,
        "gpt-realtime-2.1-mini",
    );
    let slot_default = access(Provider::OpenAI, "", secret_b, "tts-1");
    let slot_dirty = access(
        Provider::OpenAI,
        "https://user:leaky-pass@api.openai.com/v1?api_key=leaky-query#frag",
        secret_a,
        "tts-1",
    );

    let scope_a = ScopeKey::from_access(&slot_a);
    let scope_b = ScopeKey::from_access(&slot_b);
    let scope_default = ScopeKey::from_access(&slot_default);
    let scope_dirty = ScopeKey::from_access(&slot_dirty);

    assert_eq!(scope_a, scope_b);
    assert_eq!(scope_a, scope_default);
    assert_eq!(scope_a, scope_dirty);

    let scope_debug = format!("{scope_dirty:?}");
    assert!(!scope_debug.contains(secret_a));
    assert!(!scope_debug.contains(secret_b));
    assert!(!scope_debug.contains("leaky-pass"));
    assert!(!scope_debug.contains("leaky-query"));

    let scheduler = Scheduler::new();
    let cancel = AtomicBool::new(false);
    let permit = scheduler.acquire(&slot_a, &cancel).unwrap();
    let permit_debug = format!("{permit:?}");
    assert!(!permit_debug.contains(secret_a));
    drop(permit);

    // Distinct providers and distinct self-hosted ports are independent scopes.
    let eleven = ScopeKey::from_access(&access(
        Provider::ElevenLabs,
        "https://api.elevenlabs.io",
        secret_a,
        "eleven_multilingual_v2",
    ));
    assert_ne!(scope_a, eleven);

    let local_a = ScopeKey::from_access(&access(
        Provider::Compatible,
        "http://127.0.0.1:19401/v1/",
        secret_a,
        "kokoro",
    ));
    let local_a_ws = ScopeKey::from_access(&access(
        Provider::Compatible,
        "ws://127.0.0.1:19401",
        secret_b,
        "kokoro",
    ));
    let local_b = ScopeKey::from_access(&access(
        Provider::Compatible,
        "http://127.0.0.1:19402/v1",
        secret_a,
        "kokoro",
    ));
    assert_eq!(local_a, local_a_ws);
    assert_ne!(local_a, local_b);
}

#[test]
fn two_slots_share_single_concurrency_limit_without_multiplying() {
    let scheduler = Arc::new(Scheduler::new());
    let cancel = AtomicBool::new(false);
    let slot_1 = access(
        Provider::Gemini,
        "https://generativelanguage.googleapis.com/v1beta",
        "synthetic-slot-1",
        "gemini-2.5-flash-preview-tts",
    );

    let permit_1 = scheduler.acquire(&slot_1, &cancel).unwrap();

    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let sched_2 = Arc::clone(&scheduler);
    let worker = thread::spawn(move || {
        let cancel_2 = AtomicBool::new(false);
        let slot_2 = access(
            Provider::Gemini,
            "https://generativelanguage.googleapis.com/v1beta",
            "synthetic-slot-2",
            "gemini-2.5-flash-preview-tts",
        );
        let _ = started_tx.send(());
        let res = sched_2.acquire(&slot_2, &cancel_2).map(|_| ());
        let _ = done_tx.send(res);
    });

    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    // Adding a second key slot must not double Gemini's concurrency=1 limit.
    assert!(
        done_rx.recv_timeout(Duration::from_millis(120)).is_err(),
        "second key slot acquired while first slot still held the project concurrency limit"
    );

    drop(permit_1);
    assert_eq!(
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        Ok(())
    );
    worker.join().unwrap();
}

#[test]
fn two_slots_share_multi_concurrency_cap_without_doubling() {
    let scheduler = Arc::new(Scheduler::new());
    let cancel = AtomicBool::new(false);
    let slot_1 = access(
        Provider::ElevenLabs,
        "https://api.elevenlabs.io",
        "synthetic-slot-1",
        "eleven_multilingual_v2",
    );
    let slot_2 = access(
        Provider::ElevenLabs,
        "https://api.elevenlabs.io",
        "synthetic-slot-2",
        "eleven_multilingual_v2",
    );

    // ElevenLabs default conservative cap is 2 shared across the whole account/origin.
    let p1 = scheduler.acquire(&slot_1, &cancel).unwrap();
    let p2 = scheduler.acquire(&slot_2, &cancel).unwrap();

    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let sched_3 = Arc::clone(&scheduler);
    let worker = thread::spawn(move || {
        let cancel_3 = AtomicBool::new(false);
        let slot_3 = access(
            Provider::ElevenLabs,
            "https://api.elevenlabs.io",
            "synthetic-slot-3",
            "eleven_multilingual_v2",
        );
        let _ = started_tx.send(());
        let res = sched_3.acquire(&slot_3, &cancel_3).map(|_| ());
        let _ = done_tx.send(res);
    });

    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(
        done_rx.recv_timeout(Duration::from_millis(120)).is_err(),
        "third concurrent request bypassed shared 2-permit ceiling via another key slot"
    );

    drop(p1);
    assert_eq!(
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        Ok(())
    );
    drop(p2);
    worker.join().unwrap();
}

#[test]
fn shared_429_retry_after_blocks_second_slot_but_not_independent_scope() {
    let scheduler = Arc::new(Scheduler::new());
    let cancel = AtomicBool::new(false);
    let slot_1 = access(
        Provider::OpenAI,
        "https://api.openai.com/v1",
        "synthetic-slot-1",
        "gpt-4o-mini-tts",
    );
    let slot_2 = access(
        Provider::OpenAI,
        "https://api.openai.com/v1",
        "synthetic-slot-2",
        "gpt-4o-mini-tts",
    );
    let independent = access(
        Provider::ElevenLabs,
        "https://api.elevenlabs.io",
        "synthetic-other-provider",
        "eleven_multilingual_v2",
    );

    let p1 = scheduler.acquire(&slot_1, &cancel).unwrap();
    let observed_at = Instant::now();
    p1.observe(&Failure::RateLimited(1));
    drop(p1);

    assert!(scheduler.cooldown_remaining(&slot_2).is_some());
    assert!(scheduler.cooldown_remaining(&independent).is_none());

    // Independent provider is never blocked by OpenAI's 429 cooldown.
    let ind_start = Instant::now();
    let p_ind = scheduler.acquire(&independent, &cancel).unwrap();
    assert!(ind_start.elapsed() < Duration::from_millis(500));
    drop(p_ind);

    // Second key slot on the same OpenAI scope waits for the shared 1s Retry-After.
    let p2 = scheduler.acquire(&slot_2, &cancel).unwrap();
    let waited = observed_at.elapsed();
    drop(p2);
    assert!(
        waited >= Duration::from_millis(850),
        "expected shared Retry-After wait >= 850ms, waited {waited:?}"
    );
    assert!(
        waited < Duration::from_secs(4),
        "unexpectedly long wait after 1s Retry-After: {waited:?}"
    );
}

#[test]
fn rate_limit_429_reduces_shared_concurrency_and_recovers_after_clean_streak() {
    let scheduler = Arc::new(Scheduler::new());
    let cancel = AtomicBool::new(false);
    let scope = ScopeKey::from_access(&access(
        Provider::ElevenLabs,
        "https://api.elevenlabs.io",
        "synthetic-slot-1",
        "eleven_multilingual_v2",
    ));
    let policy = Policy {
        max_concurrency: 2,
        max_requests_per_window: 30,
        window: Duration::from_secs(60),
        fallback_backoff: Duration::from_millis(40),
        max_backoff: Duration::from_secs(10),
    };

    // Trigger 429 without Retry-After: fallback backoff ~40ms and concurrency 2 -> 1.
    let p1 = scheduler
        .acquire_with_policy(scope.clone(), policy, &cancel)
        .unwrap();
    p1.observe(&Failure::RateLimited(0));
    drop(p1);

    // After fallback cooldown, holding 1 permit blocks a second concurrent caller.
    let held = scheduler
        .acquire_with_policy(scope.clone(), policy, &cancel)
        .unwrap();

    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let sched_2 = Arc::clone(&scheduler);
    let scope_2 = scope.clone();
    let worker = thread::spawn(move || {
        let cancel_2 = AtomicBool::new(false);
        let _ = started_tx.send(());
        let res = sched_2
            .acquire_with_policy(scope_2, policy, &cancel_2)
            .map(|_| ());
        let _ = done_tx.send(res);
    });

    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(
        done_rx.recv_timeout(Duration::from_millis(120)).is_err(),
        "concurrency should remain reduced to 1 immediately after 429"
    );

    // Drop `held` (clean #1), allowing `worker` to acquire and drop (clean #2).
    drop(held);
    assert_eq!(
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        Ok(())
    );
    worker.join().unwrap();

    // Complete remaining clean requests to reach RECOVERY_CLEAN_STREAK.
    for _ in 2..RECOVERY_CLEAN_STREAK {
        let p = scheduler
            .acquire_with_policy(scope.clone(), policy, &cancel)
            .unwrap();
        drop(p);
    }

    // Concurrency is restored back to 2.
    let a = scheduler
        .acquire_with_policy(scope.clone(), policy, &cancel)
        .unwrap();
    let b = scheduler
        .acquire_with_policy(scope, policy, &cancel)
        .unwrap();
    drop(b);
    drop(a);
}

#[test]
fn fallback_backoff_escalates_caps_and_non_429_failures_do_not_cooldown() {
    let base = Duration::from_secs(2);
    assert_eq!(fallback_backoff(base, 0), Duration::from_secs(2));
    assert_eq!(fallback_backoff(base, 1), Duration::from_secs(2));
    assert_eq!(fallback_backoff(base, 2), Duration::from_secs(4));
    assert_eq!(fallback_backoff(base, 3), Duration::from_secs(8));
    assert_eq!(fallback_backoff(base, 4), Duration::from_secs(16));
    assert_eq!(fallback_backoff(base, 5), Duration::from_secs(32));
    assert_eq!(fallback_backoff(base, 6), Duration::from_secs(60));
    assert_eq!(fallback_backoff(base, u32::MAX), Duration::from_secs(60));

    let scheduler = Scheduler::new();
    let cancel = AtomicBool::new(false);
    let slot_1 = access(
        Provider::MiniMax,
        "https://api.minimax.io",
        "synthetic-slot-1",
        "speech-2.8-hd",
    );
    let slot_2 = access(
        Provider::MiniMax,
        "https://api.minimax.io",
        "synthetic-slot-2",
        "speech-2.8-hd",
    );

    for failure in [
        Failure::Quota,
        Failure::Unauthorized,
        Failure::Unsent,
        Failure::MissingVoice,
        Failure::MissingModel,
        Failure::TooLong,
        Failure::InvalidAudio,
        Failure::Uncertain,
        Failure::Cancelled,
        Failure::Unsupported,
    ] {
        // Fresh scheduler per failure keeps each check isolated from the 15 RPM window.
        let per_case = Scheduler::new();
        let p = per_case.acquire(&slot_1, &cancel).unwrap();
        p.observe(&failure);
        drop(p);
        assert!(
            per_case.cooldown_remaining(&slot_2).is_none(),
            "unexpected cooldown for non-429 failure {failure:?}"
        );
        let start = Instant::now();
        let p2 = per_case.acquire(&slot_2, &cancel).unwrap();
        assert!(start.elapsed() < Duration::from_millis(500));
        drop(p2);
    }

    // Two concurrent in-flight permits from the same epoch must not double-escalate streak.
    let scope = ScopeKey::from_access(&access(
        Provider::ElevenLabs,
        "https://api.elevenlabs.io",
        "synthetic-slot-1",
        "eleven_multilingual_v2",
    ));
    let fast_policy = Policy {
        max_concurrency: 2,
        max_requests_per_window: 30,
        window: Duration::from_secs(60),
        fallback_backoff: Duration::from_millis(60),
        max_backoff: Duration::from_secs(10),
    };
    let wave_a = scheduler
        .acquire_with_policy(scope.clone(), fast_policy, &cancel)
        .unwrap();
    let wave_b = scheduler
        .acquire_with_policy(scope.clone(), fast_policy, &cancel)
        .unwrap();
    wave_a.observe(&Failure::RateLimited(0));
    wave_b.observe(&Failure::RateLimited(0));
    drop(wave_a);
    drop(wave_b);

    let bucket = scheduler.bucket_for(scope.clone());
    assert_eq!(bucket.state.lock().unwrap().rate_limit_streak, 1);

    // A subsequent wave acquired after the first 429 escalates streak to 2.
    let wave_next = scheduler
        .acquire_with_policy(scope, fast_policy, &cancel)
        .unwrap();
    wave_next.observe(&Failure::RateLimited(0));
    drop(wave_next);
    assert_eq!(bucket.state.lock().unwrap().rate_limit_streak, 2);
}

#[test]
fn timed_cancellation_aborts_backoff_and_contended_slot_promptly() {
    let scheduler = Arc::new(Scheduler::new());
    let slot_1 = access(
        Provider::Gemini,
        "https://generativelanguage.googleapis.com/v1beta",
        "synthetic-slot-1",
        "gemini-2.5-pro-preview-tts",
    );

    // Pre-cancelled token never acquires.
    let pre_cancel = AtomicBool::new(true);
    assert_eq!(
        scheduler.acquire(&slot_1, &pre_cancel).unwrap_err(),
        Failure::Cancelled
    );

    // Apply a long 30-second Retry-After backoff on slot 1.
    let active = AtomicBool::new(false);
    let p1 = scheduler.acquire(&slot_1, &active).unwrap();
    p1.observe(&Failure::RateLimited(30));
    drop(p1);

    // Slot 2 enters the 30s backoff wait and is cancelled after ~60ms.
    let cancel_backoff = Arc::new(AtomicBool::new(false));
    let cancel_flag = Arc::clone(&cancel_backoff);
    let flipper = thread::spawn(move || {
        thread::sleep(Duration::from_millis(60));
        cancel_flag.store(true, Ordering::Release);
    });

    let slot_2 = access(
        Provider::Gemini,
        "https://generativelanguage.googleapis.com/v1beta",
        "synthetic-slot-2",
        "gemini-2.5-pro-preview-tts",
    );
    let start = Instant::now();
    let res = scheduler.acquire(&slot_2, &cancel_backoff);
    flipper.join().unwrap();
    assert_eq!(res.unwrap_err(), Failure::Cancelled);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "timed cancellation waited too long: {:?}",
        start.elapsed()
    );

    // Contended-slot cancellation: cancelling head waiter unblocks next waiter cleanly.
    let scheduler_2 = Arc::new(Scheduler::new());
    let server_slot_1 = access(
        Provider::Compatible,
        "http://127.0.0.1:19410/v1",
        "synthetic-slot-1",
        "kokoro",
    );
    let held = scheduler_2.acquire(&server_slot_1, &active).unwrap();

    let cancel_head = Arc::new(AtomicBool::new(false));
    let cancel_head_worker = Arc::clone(&cancel_head);
    let sched_head = Arc::clone(&scheduler_2);
    let (head_started_tx, head_started_rx) = mpsc::channel();
    let head_worker = thread::spawn(move || {
        let s = access(
            Provider::Compatible,
            "http://127.0.0.1:19410/v1",
            "synthetic-slot-2",
            "kokoro",
        );
        let _ = head_started_tx.send(());
        sched_head.acquire(&s, &cancel_head_worker).map(|_| ())
    });

    head_started_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap();
    thread::sleep(Duration::from_millis(30));

    let sched_tail = Arc::clone(&scheduler_2);
    let (tail_started_tx, tail_started_rx) = mpsc::channel();
    let (tail_done_tx, tail_done_rx) = mpsc::channel();
    let tail_worker = thread::spawn(move || {
        let tail_cancel = AtomicBool::new(false);
        let s = access(
            Provider::Compatible,
            "http://127.0.0.1:19410/v1",
            "synthetic-slot-3",
            "kokoro",
        );
        let _ = tail_started_tx.send(());
        let res = sched_tail.acquire(&s, &tail_cancel).map(|_| ());
        let _ = tail_done_tx.send(res);
    });

    tail_started_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap();
    thread::sleep(Duration::from_millis(30));

    let cancel_start = Instant::now();
    cancel_head.store(true, Ordering::Release);
    assert_eq!(head_worker.join().unwrap(), Err(Failure::Cancelled));
    assert!(cancel_start.elapsed() < Duration::from_secs(2));

    // Tail waiter still blocked while `held` is alive, then acquires immediately on drop.
    assert!(
        tail_done_rx
            .recv_timeout(Duration::from_millis(80))
            .is_err()
    );
    drop(held);
    assert_eq!(
        tail_done_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        Ok(())
    );
    tail_worker.join().unwrap();
}

#[test]
fn header_metadata_applies_proactive_reset_and_concurrency_caps() {
    let parsed = parse_rate_headers(&header_map(&[
        ("retry-after", "1.5"),
        ("retry-after-ms", "2400"),
        ("x-ratelimit-limit-requests", "50, 50;w=60"),
        ("x-ratelimit-remaining-requests", "0"),
        ("x-ratelimit-reset-requests", "1m30s"),
        ("maximum-concurrent-requests", "3"),
    ]));
    assert_eq!(parsed.retry_after, Some(Duration::from_millis(2_400)));
    assert_eq!(parsed.request_limit, Some(50));
    assert_eq!(parsed.requests_remaining, Some(0));
    assert_eq!(parsed.requests_reset, Some(Duration::from_secs(90)));
    assert_eq!(parsed.concurrency_limit, Some(3));

    let ms_reset = parse_rate_headers(&header_map(&[
        ("ratelimit-remaining", "0"),
        ("ratelimit-reset", "250ms"),
    ]));
    assert_eq!(ms_reset.requests_remaining, Some(0));
    assert_eq!(ms_reset.requests_reset, Some(Duration::from_millis(250)));

    // Tightening concurrency via server header overrides default 2 -> 1.
    let scheduler = Arc::new(Scheduler::new());
    let cancel = AtomicBool::new(false);
    let slot_1 = access(
        Provider::ElevenLabs,
        "https://api.elevenlabs.io",
        "synthetic-slot-1",
        "eleven_multilingual_v2",
    );
    let p1 = scheduler.acquire(&slot_1, &cancel).unwrap();
    p1.observe_headers(&header_map(&[("maximum-concurrent-requests", "1")]));

    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let sched_2 = Arc::clone(&scheduler);
    let worker = thread::spawn(move || {
        let c = AtomicBool::new(false);
        let slot_2 = access(
            Provider::ElevenLabs,
            "https://api.elevenlabs.io",
            "synthetic-slot-2",
            "eleven_multilingual_v2",
        );
        let _ = started_tx.send(());
        let res = sched_2.acquire(&slot_2, &c).map(|_| ());
        let _ = done_tx.send(res);
    });

    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(
        done_rx.recv_timeout(Duration::from_millis(120)).is_err(),
        "server maximum-concurrent-requests: 1 should block second concurrent request"
    );
    drop(p1);
    assert_eq!(
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        Ok(())
    );
    worker.join().unwrap();

    // Proactive reset when remaining == 0 delays next slot on the same scope.
    let p_reset = scheduler.acquire(&slot_1, &cancel).unwrap();
    let observed_at = Instant::now();
    p_reset.observe_headers(&header_map(&[
        ("x-ratelimit-remaining-requests", "0"),
        ("x-ratelimit-reset-requests", "250ms"),
    ]));
    drop(p_reset);

    let slot_2 = access(
        Provider::ElevenLabs,
        "https://api.elevenlabs.io",
        "synthetic-slot-2",
        "eleven_multilingual_v2",
    );
    let p_after = scheduler.acquire(&slot_2, &cancel).unwrap();
    let elapsed = observed_at.elapsed();
    drop(p_after);
    assert!(
        elapsed >= Duration::from_millis(180),
        "expected proactive reset wait >= 180ms, waited {elapsed:?}"
    );
}

#[test]
fn sliding_window_enforces_rpm_and_supports_cancellation() {
    let scheduler = Scheduler::new();
    let cancel = AtomicBool::new(false);
    let scope = ScopeKey::from_access(&access(
        Provider::Gemini,
        "http://127.0.0.1:19420/v1beta",
        "synthetic-slot-1",
        "gemini-2.5-flash-preview-tts",
    ));
    let policy = Policy {
        max_concurrency: 2,
        max_requests_per_window: 2,
        window: Duration::from_millis(350),
        fallback_backoff: Duration::from_millis(50),
        max_backoff: Duration::from_secs(5),
    };

    let window_start = Instant::now();
    let p1 = scheduler
        .acquire_with_policy(scope.clone(), policy, &cancel)
        .unwrap();
    drop(p1);
    let p2 = scheduler
        .acquire_with_policy(scope.clone(), policy, &cancel)
        .unwrap();
    drop(p2);

    assert!(scheduler.cooldown_remaining_for(&scope, &policy).is_some());

    // Cancellation during window wait returns Cancelled promptly.
    let cancel_win = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel_win);
    let flipper = thread::spawn(move || {
        thread::sleep(Duration::from_millis(45));
        flag.store(true, Ordering::Release);
    });
    assert_eq!(
        scheduler
            .acquire_with_policy(scope.clone(), policy, &cancel_win)
            .unwrap_err(),
        Failure::Cancelled
    );
    flipper.join().unwrap();

    // Uncancelled request succeeds once the 350ms window rolls over.
    let p3 = scheduler
        .acquire_with_policy(scope, policy, &cancel)
        .unwrap();
    let total_elapsed = window_start.elapsed();
    drop(p3);
    assert!(
        total_elapsed >= Duration::from_millis(300),
        "expected sliding window hold >= 300ms from first grant, elapsed {total_elapsed:?}"
    );
    assert!(total_elapsed < Duration::from_secs(2));
}

#[test]
fn public_global_api_coordinates_two_slots_and_429_backoff() {
    // Dedicated synthetic loopback ports keep this global-singleton test isolated
    // from parallel tests in the crate.
    let slot_1 = access(
        Provider::Compatible,
        "http://127.0.0.1:19431/v1",
        "synthetic-global-slot-1",
        "kokoro",
    );
    let slot_2 = access(
        Provider::Compatible,
        "http://127.0.0.1:19431/v1",
        "synthetic-global-slot-2",
        "kokoro",
    );
    let other_server = access(
        Provider::Compatible,
        "http://127.0.0.1:19433/v1",
        "synthetic-other-server",
        "kokoro",
    );
    let cancel = AtomicBool::new(false);

    // 1. Two key slots share concurrency=1 on the global scheduler.
    let p1 = acquire(&slot_1, &cancel).unwrap();
    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        let c = AtomicBool::new(false);
        let s2 = access(
            Provider::Compatible,
            "http://127.0.0.1:19431/v1",
            "synthetic-global-slot-2",
            "kokoro",
        );
        let _ = started_tx.send(());
        let res = acquire(&s2, &c).map(|_| ());
        let _ = done_tx.send(res);
    });
    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(done_rx.recv_timeout(Duration::from_millis(100)).is_err());

    // 2. Observing 429 Retry-After(1) on slot 1 delays slot 2 even after p1 drops,
    //    while another server origin acquires immediately.
    let observed_at = Instant::now();
    p1.observe(&Failure::RateLimited(1));
    assert!(cooldown_remaining(&slot_2).is_some());
    assert!(cooldown_remaining(&other_server).is_none());

    let other_start = Instant::now();
    let p_other = acquire(&other_server, &cancel).unwrap();
    assert!(other_start.elapsed() < Duration::from_millis(500));
    drop(p_other);

    drop(p1);
    assert_eq!(
        done_rx.recv_timeout(Duration::from_secs(4)).unwrap(),
        Ok(())
    );
    let waited = observed_at.elapsed();
    worker.join().unwrap();
    assert!(
        waited >= Duration::from_millis(850),
        "global 429 backoff should hold slot 2 for ~1s, waited {waited:?}"
    );

    // 3. Timed cancellation on the public acquire() against a long global backoff.
    let long_slot_1 = access(
        Provider::Compatible,
        "http://127.0.0.1:19432/v1",
        "synthetic-long-slot-1",
        "kokoro",
    );
    let long_slot_2 = access(
        Provider::Compatible,
        "http://127.0.0.1:19432/v1",
        "synthetic-long-slot-2",
        "kokoro",
    );
    let p_long = acquire(&long_slot_1, &cancel).unwrap();
    p_long.observe(&Failure::RateLimited(20));
    drop(p_long);

    let cancel_2 = Arc::new(AtomicBool::new(false));
    let flag_2 = Arc::clone(&cancel_2);
    let flipper = thread::spawn(move || {
        thread::sleep(Duration::from_millis(60));
        flag_2.store(true, Ordering::Release);
    });
    let cancel_start = Instant::now();
    assert_eq!(
        acquire(&long_slot_2, &cancel_2).unwrap_err(),
        Failure::Cancelled
    );
    flipper.join().unwrap();
    assert!(cancel_start.elapsed() < Duration::from_secs(2));
}
