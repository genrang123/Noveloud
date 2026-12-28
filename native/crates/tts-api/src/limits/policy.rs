//! Provider/origin scope normalization, conservative default limits, and
//! optional HTTP rate-limit response header parsing.
//!
//! Credentials (`Access::key`), URL userinfo, queries, and paths are never
//! stored in [`ScopeKey`], ensuring multiple API key slots for the same
//! provider/project share one rate-limit scope without multiplying limits.

use crate::{Access, Provider, transport::http::parse_http_date_delta};
use reqwest::header::HeaderMap;
use std::time::Duration;
use url::{Host, Url};

const MAX_RETRY_AFTER_SECS: u64 = 3_600;
const MAX_FALLBACK_BACKOFF_SECS: u64 = 60;
pub(super) const MAX_LEARNED_CONCURRENCY: usize = 4;
pub(super) const MAX_LEARNED_RPM: usize = 10_000;

const DEFAULT_WINDOW: Duration = Duration::from_secs(60);
const DEFAULT_FALLBACK_BACKOFF: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ProviderId {
    ElevenLabs,
    MiniMax,
    OpenAI,
    Gemini,
    Compatible,
}

impl From<Provider> for ProviderId {
    fn from(provider: Provider) -> Self {
        match provider {
            Provider::ElevenLabs => Self::ElevenLabs,
            Provider::MiniMax => Self::MiniMax,
            Provider::OpenAI => Self::OpenAI,
            Provider::Gemini => Self::Gemini,
            Provider::Compatible => Self::Compatible,
        }
    }
}

/// Process-wide rate-limit scope derived solely from provider and canonical
/// origin (`scheme://host:port`). Never contains secrets, keys, or queries.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct ScopeKey {
    provider: ProviderId,
    origin: String,
}

impl ScopeKey {
    pub(super) fn from_access(access: &Access<'_>) -> Self {
        Self {
            provider: ProviderId::from(access.provider),
            origin: canonical_origin(access.provider, access.base),
        }
    }
}

/// Conservative baseline scheduling policy for a `(provider, model)` pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Policy {
    /// Maximum concurrent in-flight requests allowed for this scope when healthy.
    pub(super) max_concurrency: usize,
    /// Maximum requests allowed within `window` (`0` = no fixed-window default cap).
    pub(super) max_requests_per_window: usize,
    /// Sliding window length for request-rate enforcement.
    pub(super) window: Duration,
    /// Initial backoff when HTTP 429 omits a positive `Retry-After`.
    pub(super) fallback_backoff: Duration,
    /// Upper cap for honored `Retry-After` delays.
    pub(super) max_backoff: Duration,
}

impl Policy {
    pub(super) fn for_access(access: &Access<'_>) -> Self {
        let model = access.model.trim().to_ascii_lowercase();
        let (max_concurrency, max_requests_per_window) = match access.provider {
            Provider::ElevenLabs => {
                if model.starts_with("eleven_v3") || model.starts_with("eleven_v4") {
                    (1, 20)
                } else {
                    // ElevenLabs Free plan allows 2 concurrent account-wide requests;
                    // a 429 immediately adapts this down to 1 across the shared scope.
                    (2, 30)
                }
            }
            Provider::MiniMax => {
                if model.contains("turbo") {
                    (2, 20)
                } else {
                    (1, 15)
                }
            }
            Provider::OpenAI => {
                if model.starts_with("gpt-realtime") {
                    (1, 15)
                } else {
                    (2, 25)
                }
            }
            Provider::Gemini => {
                if model.contains("pro") {
                    (1, 6)
                } else {
                    (1, 10)
                }
            }
            // Self-hosted servers are typically bound by local GPU/CPU concurrency
            // rather than cloud RPM quotas; serialize per server origin and still
            // honor any explicit 429 Retry-After or rate-limit headers.
            Provider::Compatible => (1, 0),
        };
        Self {
            max_concurrency,
            max_requests_per_window,
            window: DEFAULT_WINDOW,
            fallback_backoff: DEFAULT_FALLBACK_BACKOFF,
            max_backoff: Duration::from_secs(MAX_RETRY_AFTER_SECS),
        }
    }
}

/// Sanitized numeric rate-limit metadata extracted from HTTP response headers.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct HeaderHints {
    pub(super) retry_after: Option<Duration>,
    pub(super) request_limit: Option<usize>,
    pub(super) requests_remaining: Option<usize>,
    pub(super) requests_reset: Option<Duration>,
    pub(super) concurrency_limit: Option<usize>,
}

/// Compute bounded exponential fallback backoff when 429 carries no `Retry-After`.
pub(super) fn fallback_backoff(base: Duration, streak: u32) -> Duration {
    let shift = streak.saturating_sub(1).min(10);
    let mult = 1u32.checked_shl(shift).unwrap_or(u32::MAX);
    base.saturating_mul(mult)
        .min(Duration::from_secs(MAX_FALLBACK_BACKOFF_SECS))
}

/// Parse standard provider rate-limit response headers without retaining raw
/// header values.
pub(super) fn parse_rate_headers(headers: &HeaderMap) -> HeaderHints {
    let retry_secs = headers
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(parse_retry_after_value);
    let retry_ms = headers
        .get("retry-after-ms")
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .map(|ms| {
            let max_ms = MAX_RETRY_AFTER_SECS.saturating_mul(1_000);
            Duration::from_millis(ms.min(max_ms))
        });
    let retry_after = match (retry_secs, retry_ms) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };

    let request_limit =
        first_header_str(headers, &["x-ratelimit-limit-requests", "ratelimit-limit"])
            .and_then(parse_leading_usize)
            .filter(|&n| n > 0)
            .map(|n| n.min(MAX_LEARNED_RPM));

    let requests_remaining = first_header_str(
        headers,
        &["x-ratelimit-remaining-requests", "ratelimit-remaining"],
    )
    .and_then(parse_leading_usize);

    let requests_reset =
        first_header_str(headers, &["x-ratelimit-reset-requests", "ratelimit-reset"])
            .and_then(parse_reset_duration);

    let concurrency_limit = first_header_str(
        headers,
        &["maximum-concurrent-requests", "x-concurrency-limit"],
    )
    .and_then(parse_leading_usize)
    .filter(|&n| n > 0)
    .map(|n| n.min(MAX_LEARNED_CONCURRENCY));

    HeaderHints {
        retry_after,
        request_limit,
        requests_remaining,
        requests_reset,
        concurrency_limit,
    }
}

fn official_origin(provider: Provider) -> &'static str {
    match provider {
        Provider::ElevenLabs => "https://api.elevenlabs.io",
        Provider::MiniMax => "https://api.minimax.io",
        Provider::OpenAI => "https://api.openai.com",
        Provider::Gemini => "https://generativelanguage.googleapis.com",
        Provider::Compatible => "",
    }
}

fn canonical_origin(provider: Provider, raw_base: &str) -> String {
    let trimmed = raw_base.trim();
    let effective = if trimmed.is_empty() {
        official_origin(provider)
    } else {
        trimmed
    };
    if effective.is_empty() {
        return "<unconfigured>".to_owned();
    }
    let Ok(url) = Url::parse(effective) else {
        return "<invalid>".to_owned();
    };
    let Some(host) = url.host() else {
        return "<invalid>".to_owned();
    };
    let scheme = match url.scheme() {
        "https" | "wss" => "https",
        "http" | "ws" => "http",
        _ => return "<invalid>".to_owned(),
    };
    let host_part = match host {
        Host::Domain(domain) => domain.to_ascii_lowercase(),
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => format!("[{ip}]"),
    };
    let default_port = if scheme == "https" { 443 } else { 80 };
    let port = url.port().unwrap_or(default_port);
    format!("{scheme}://{host_part}:{port}")
}

fn first_header_str<'a>(headers: &'a HeaderMap, names: &[&str]) -> Option<&'a str> {
    for &name in names {
        if let Some(val) = headers.get(name).and_then(|v| v.to_str().ok()) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn parse_leading_usize(raw: &str) -> Option<usize> {
    let token = raw.split([',', ';']).next()?.trim();
    token.parse::<usize>().ok()
}

fn parse_retry_after_value(raw: &str) -> Option<Duration> {
    let s = raw.trim();
    if let Ok(secs) = s.parse::<u64>() {
        return Some(Duration::from_secs(secs.min(MAX_RETRY_AFTER_SECS)));
    }
    if let Ok(secs) = s.parse::<f64>()
        && secs.is_finite()
        && secs >= 0.0
    {
        return Some(Duration::from_secs_f64(
            secs.min(MAX_RETRY_AFTER_SECS as f64),
        ));
    }
    parse_http_date_delta(s).map(|secs| Duration::from_secs(secs.min(MAX_RETRY_AFTER_SECS)))
}

fn parse_reset_duration(raw: &str) -> Option<Duration> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(secs) = s.parse::<u64>() {
        return Some(Duration::from_secs(secs.min(MAX_RETRY_AFTER_SECS)));
    }
    if let Ok(secs) = s.parse::<f64>()
        && secs.is_finite()
        && secs >= 0.0
    {
        return Some(Duration::from_secs_f64(
            secs.min(MAX_RETRY_AFTER_SECS as f64),
        ));
    }
    let bytes = s.as_bytes();
    let max_ms = MAX_RETRY_AFTER_SECS.saturating_mul(1_000);
    let mut i = 0;
    let mut total_ms: u64 = 0;
    let mut matched = false;
    while i < bytes.len() {
        let num_start = i;
        let mut saw_dot = false;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || (bytes[i] == b'.' && !saw_dot)) {
            if bytes[i] == b'.' {
                saw_dot = true;
            }
            i += 1;
        }
        if i == num_start {
            return None;
        }
        let val: f64 = s[num_start..i].parse().ok()?;
        if !val.is_finite() || val < 0.0 {
            return None;
        }
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let mult_ms = match &s[unit_start..i] {
            "ms" => 1.0,
            "s" => 1_000.0,
            "m" => 60_000.0,
            "h" => 3_600_000.0,
            _ => return None,
        };
        let add_ms = (val * mult_ms).ceil().min(max_ms as f64) as u64;
        total_ms = total_ms.saturating_add(add_ms).min(max_ms);
        matched = true;
    }
    if matched {
        Some(Duration::from_millis(total_ms))
    } else {
        None
    }
}
