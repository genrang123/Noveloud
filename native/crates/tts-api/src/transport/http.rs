//! Shared endpoint validation, credential-safe blocking HTTP client,
//! streaming byte reader, and error taxonomy helpers.

use crate::{Access, Audio, Failure, Provider};
use reqwest::{
    blocking::{Client, Response},
    header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderValue},
};
use serde_json::Value;
use std::{
    collections::HashSet,
    io::{ErrorKind, Read},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use url::{Host, Url};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const SYNTH_TIMEOUT: Duration = Duration::from_secs(120);

pub(crate) const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_AUDIO_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_ENVELOPE_BYTES: usize = 96 * 1024 * 1024;
const MAX_ERROR_BYTES: usize = 64 * 1024;
pub(crate) const MAX_PAGES: usize = 200;
const MAX_RETRY_AFTER: u64 = 3600;
const MAX_KEY_BYTES: usize = 2400;

#[derive(Clone, Copy)]
pub(crate) enum AuthKind {
    XiApiKey,
    BearerRequired,
    BearerOptional,
    GoogleApiKey,
}

pub(crate) struct Session {
    base: Url,
    provider: Provider,
    model: String,
    client: Client,
    auth: Option<(&'static str, HeaderValue)>,
}

impl Session {
    pub(crate) fn new(
        access: &Access<'_>,
        auth_kind: AuthKind,
        timeout: Duration,
    ) -> Result<Self, Failure> {
        let base = validate_base(access.provider, access.base)?;
        let auth = build_auth(access.key, auth_kind)?;
        let mut builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .connect_timeout(timeout.min(CONNECT_TIMEOUT))
            .timeout(timeout);
        if base.scheme() == "http" && base.host_str() == Some("localhost") {
            builder = builder.resolve(
                "localhost",
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            );
        }
        let client = builder.build().map_err(|_| Failure::Unsupported)?;
        Ok(Self {
            base,
            client,
            auth,
            provider: access.provider,
            model: access.model.to_owned(),
        })
    }

    pub(crate) fn url(&self, segments: &[&str], query: &[(&str, &str)]) -> Result<Url, Failure> {
        let mut url = self.base.clone();
        {
            let mut path = url.path_segments_mut().map_err(|_| Failure::Unsupported)?;
            path.pop_if_empty();
            path.extend(segments);
        }
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in query {
                pairs.append_pair(k, v);
            }
        }
        Ok(url)
    }

    pub(crate) fn get(
        &self,
        url: Url,
        accept: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<Response, Failure> {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(Failure::Cancelled);
        }
        let mut req = self.client.get(url).header(ACCEPT, accept);
        if let Some((name, value)) = &self.auth {
            req = req.header(*name, value);
        }
        req.send().map_err(|e| map_send_error(&e, cancel))
    }

    pub(crate) fn post_json(
        &self,
        url: Url,
        accept: &str,
        body: &Value,
        cancel: Option<&AtomicBool>,
    ) -> Result<Response, Failure> {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(Failure::Cancelled);
        }
        let payload = serde_json::to_vec(body).map_err(|_| Failure::Unsupported)?;
        let mut req = self
            .client
            .post(url)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, accept)
            .body(payload);
        if let Some((name, value)) = &self.auth {
            req = req.header(*name, value);
        }
        let response = req.send().map_err(|e| map_send_error(&e, cancel))?;
        if cancel.is_some() && (response.status().is_success() || response.status().as_u16() == 429)
        {
            crate::limits::observe_response(
                &Access {
                    provider: self.provider,
                    model: &self.model,
                    base: self.base.as_str(),
                    key: "",
                },
                response.headers(),
            );
        }
        Ok(response)
    }
}

fn build_auth(
    key: &str,
    auth_kind: AuthKind,
) -> Result<Option<(&'static str, HeaderValue)>, Failure> {
    if key.len() > MAX_KEY_BYTES || key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(Failure::Unauthorized);
    }
    match auth_kind {
        AuthKind::XiApiKey => {
            if key.is_empty() {
                return Err(Failure::Unauthorized);
            }
            Ok(Some(("xi-api-key", sensitive_header(key)?)))
        }
        AuthKind::GoogleApiKey => {
            if key.is_empty() {
                return Err(Failure::Unauthorized);
            }
            Ok(Some(("x-goog-api-key", sensitive_header(key)?)))
        }
        AuthKind::BearerRequired => {
            if key.is_empty() {
                return Err(Failure::Unauthorized);
            }
            Ok(Some((
                "authorization",
                sensitive_header(&format!("Bearer {key}"))?,
            )))
        }
        AuthKind::BearerOptional => {
            if key.is_empty() {
                Ok(None)
            } else {
                Ok(Some((
                    "authorization",
                    sensitive_header(&format!("Bearer {key}"))?,
                )))
            }
        }
    }
}

fn sensitive_header(raw: &str) -> Result<HeaderValue, Failure> {
    let mut value = HeaderValue::from_str(raw).map_err(|_| Failure::Unauthorized)?;
    value.set_sensitive(true);
    Ok(value)
}

pub(crate) fn validate_base(provider: Provider, raw: &str) -> Result<Url, Failure> {
    if raw.is_empty()
        || raw
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err(Failure::Unsupported);
    }
    let Some((_, rest)) = raw.split_once("://") else {
        return Err(Failure::Unsupported);
    };
    let (authority, raw_path) = match rest.split_once('/') {
        Some((auth, path)) => (auth, path),
        None => (rest, ""),
    };
    if authority.is_empty()
        || authority.contains('@')
        || raw_path.split('/').any(|seg| seg == "." || seg == "..")
    {
        return Err(Failure::Unsupported);
    }
    let trimmed = raw.trim_end_matches('/');
    let url = Url::parse(trimmed).map_err(|_| Failure::Unsupported)?;
    if url.host().is_none()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port() == Some(0)
    {
        return Err(Failure::Unsupported);
    }
    let loopback = is_loopback(url.host()) && (provider == Provider::Compatible || cfg!(test));
    let allowed = match provider {
        Provider::Compatible => url.scheme() == "https" || (url.scheme() == "http" && loopback),
        Provider::ElevenLabs => {
            official_https(&url, "api.elevenlabs.io") || (url.scheme() == "http" && loopback)
        }
        Provider::MiniMax => {
            official_https(&url, "api.minimax.io") || (url.scheme() == "http" && loopback)
        }
        Provider::OpenAI => {
            official_https(&url, "api.openai.com") || (url.scheme() == "http" && loopback)
        }
        Provider::Gemini => {
            official_https(&url, "generativelanguage.googleapis.com")
                || (url.scheme() == "http" && loopback)
        }
    };
    if !allowed {
        return Err(Failure::Unsupported);
    }
    Ok(url)
}

fn official_https(url: &Url, expected_host: &str) -> bool {
    url.scheme() == "https" && url.host_str() == Some(expected_host) && url.port().is_none()
}

fn is_loopback(host: Option<Host<&str>>) -> bool {
    match host {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain("localhost")) => true,
        _ => false,
    }
}

fn map_send_error(e: &reqwest::Error, cancel: Option<&AtomicBool>) -> Failure {
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Failure::Cancelled;
    }
    if e.is_connect() {
        Failure::Unsent
    } else {
        Failure::Uncertain
    }
}

pub(crate) fn read_body(
    mut resp: Response,
    max_bytes: usize,
    oversize: Failure,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, Failure> {
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(Failure::Cancelled);
    }
    let declared = resp.content_length();
    if declared.is_some_and(|len| len > max_bytes as u64) {
        return Err(oversize);
    }
    let cap = declared
        .and_then(|len| usize::try_from(len).ok())
        .map(|len| len.min(64 * 1024))
        .unwrap_or(0);
    let mut out = Vec::with_capacity(cap);
    let mut buf = [0u8; 16 * 1024];
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(Failure::Cancelled);
        }
        match resp.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if out.len().saturating_add(n) > max_bytes {
                    return Err(oversize);
                }
                out.extend_from_slice(&buf[..n]);
                if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                    return Err(Failure::Cancelled);
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => {
                return Err(if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                    Failure::Cancelled
                } else {
                    Failure::Uncertain
                });
            }
        }
    }
    if declared.is_some_and(|expected| (out.len() as u64) < expected) {
        return Err(Failure::Uncertain);
    }
    Ok(out)
}

pub(crate) fn read_error_snippet(mut resp: Response) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    while out.len() < MAX_ERROR_BYTES {
        let limit = (MAX_ERROR_BYTES - out.len()).min(buf.len());
        match resp.read(&mut buf[..limit]) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    out
}

pub(crate) fn read_json(
    resp: Response,
    max_bytes: usize,
    cancel: Option<&AtomicBool>,
    default_404: Failure,
    invalid_err: Failure,
) -> Result<Value, Failure> {
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let retry = retry_after_secs(resp.headers());
        let snippet = read_error_snippet(resp);
        return Err(classify_http_error(status, retry, &snippet, default_404));
    }
    let bytes = read_body(resp, max_bytes, invalid_err.clone(), cancel)?;
    serde_json::from_slice(&bytes).map_err(|_| invalid_err)
}

pub(crate) fn read_binary_audio(
    resp: Response,
    cancel: &AtomicBool,
    default_404: Failure,
    default_pcm_hz: u32,
) -> Result<Audio, Failure> {
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let retry = retry_after_secs(resp.headers());
        let snippet = read_error_snippet(resp);
        return Err(classify_http_error(status, retry, &snippet, default_404));
    }
    let ct = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let media = media_type(&ct);
    if matches!(
        media.as_str(),
        "application/json"
            | "application/problem+json"
            | "text/html"
            | "text/plain"
            | "application/xml"
            | "text/xml"
    ) {
        return Err(Failure::InvalidAudio);
    }
    let pcm_hz = parse_pcm_hz(&ct, default_pcm_hz)?;
    let bytes = read_body(resp, MAX_AUDIO_BYTES, Failure::InvalidAudio, Some(cancel))?;
    validate_audio_bytes(&bytes, pcm_hz)?;
    Ok(Audio { bytes, pcm_hz })
}

pub(crate) fn validate_audio_bytes(bytes: &[u8], pcm_hz: Option<u32>) -> Result<(), Failure> {
    if bytes.is_empty() || looks_like_text_error(bytes) {
        return Err(Failure::InvalidAudio);
    }
    if pcm_hz.is_some() && (bytes.len() < 2 || !bytes.len().is_multiple_of(2)) {
        return Err(Failure::InvalidAudio);
    }
    Ok(())
}

fn looks_like_text_error(bytes: &[u8]) -> bool {
    let trimmed = bytes.trim_ascii_start();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.len() <= 512 * 1024
        && matches!(trimmed[0], b'{' | b'[')
        && serde_json::from_slice::<Value>(trimmed).is_ok()
    {
        return true;
    }
    let head_len = trimmed.len().min(16);
    let head = String::from_utf8_lossy(&trimmed[..head_len]).to_ascii_lowercase();
    head.starts_with("<!doctype") || head.starts_with("<html") || head.starts_with("<?xml")
}

pub(crate) fn media_type(content_type: &str) -> String {
    content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

pub(crate) fn parse_pcm_hz(content_type: &str, default_hz: u32) -> Result<Option<u32>, Failure> {
    let media = media_type(content_type);
    if media != "audio/l16" && media != "audio/pcm" {
        return Ok(None);
    }
    let mut rate = None;
    for part in content_type.split(';').skip(1) {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim().trim_matches('"');
        if key.eq_ignore_ascii_case("rate") {
            let parsed = val.parse::<u32>().map_err(|_| Failure::InvalidAudio)?;
            if !(8_000..=192_000).contains(&parsed) {
                return Err(Failure::InvalidAudio);
            }
            rate = Some(parsed);
        } else if key.eq_ignore_ascii_case("channels") {
            let channels = val.parse::<u32>().map_err(|_| Failure::InvalidAudio)?;
            if channels != 1 {
                return Err(Failure::InvalidAudio);
            }
        }
    }
    Ok(Some(rate.unwrap_or(default_hz)))
}

pub(crate) fn retry_after_secs(headers: &HeaderMap) -> u64 {
    if let Some(raw) = headers.get("retry-after").and_then(|v| v.to_str().ok()) {
        let s = raw.trim();
        if let Ok(secs) = s.parse::<u64>() {
            return secs.min(MAX_RETRY_AFTER);
        }
        if let Ok(secs) = s.parse::<f64>()
            && secs.is_finite()
            && secs >= 0.0
        {
            return (secs.ceil() as u64).min(MAX_RETRY_AFTER);
        }
        if let Some(secs) = parse_http_date_delta(s) {
            return secs.min(MAX_RETRY_AFTER);
        }
    }
    if let Some(raw) = headers.get("retry-after-ms").and_then(|v| v.to_str().ok())
        && let Ok(ms) = raw.trim().parse::<u64>()
    {
        return ms.div_ceil(1000).min(MAX_RETRY_AFTER);
    }
    0
}

pub(crate) fn parse_http_date_delta(raw: &str) -> Option<u64> {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() != 6 || parts[5] != "GMT" {
        return None;
    }
    let day: u32 = parts[1].parse().ok()?;
    let month: u32 = match parts[2] {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i64 = parts[3].parse().ok()?;
    if !(1970..=9999).contains(&year) || !(1..=31).contains(&day) {
        return None;
    }
    let mut hms = parts[4].split(':');
    let hour: u64 = hms.next()?.parse().ok()?;
    let min: u64 = hms.next()?.parse().ok()?;
    let sec: u64 = hms.next()?.parse().ok()?;
    if hms.next().is_some() || hour >= 24 || min >= 60 || sec > 60 {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = u64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    if days < 0 {
        return None;
    }
    let target = (days as u64)
        .checked_mul(86_400)?
        .checked_add(hour * 3600 + min * 60 + sec.min(59))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(target.saturating_sub(now))
}

struct ErrorHints {
    code: String,
    param: String,
    message: String,
}

fn extract_error_hints(body: &[u8]) -> ErrorHints {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return ErrorHints {
            code: String::new(),
            param: String::new(),
            message: String::new(),
        };
    };
    let mut code = String::new();
    for cand in [
        v.pointer("/detail/status"),
        v.pointer("/error/code"),
        v.pointer("/error/status"),
        v.pointer("/error/type"),
        v.get("code"),
        v.get("type"),
    ] {
        if let Some(s) = cand.and_then(Value::as_str) {
            if !code.is_empty() {
                code.push(' ');
            }
            code.push_str(&s.to_ascii_lowercase());
        }
    }
    let param = v
        .pointer("/error/param")
        .or_else(|| v.get("param"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut message = String::new();
    for cand in [
        v.pointer("/detail/message"),
        v.get("detail"),
        v.pointer("/error/message"),
        v.get("message"),
        v.pointer("/base_resp/status_msg"),
    ] {
        if let Some(s) = cand.and_then(Value::as_str) {
            if !message.is_empty() {
                message.push(' ');
            }
            message.push_str(&s.to_ascii_lowercase());
        }
    }
    if let Some(details) = v.pointer("/error/details").and_then(Value::as_array) {
        for item in details {
            if let Some(reason) = item.get("reason").and_then(Value::as_str) {
                code.push(' ');
                code.push_str(&reason.to_ascii_lowercase());
            }
        }
    }
    ErrorHints {
        code,
        param,
        message,
    }
}

pub(crate) fn classify_http_error(
    status: u16,
    retry_after: u64,
    body: &[u8],
    default_404: Failure,
) -> Failure {
    let hints = extract_error_hints(body);
    let is_rate_hint = contains_any(
        &hints.code,
        &["rate_limit", "too_many", "concurrent", "system_busy"],
    ) || contains_any(
        &hints.message,
        &[
            "rate limit",
            "per minute",
            "per second",
            "too many requests",
            "concurrent",
            "rpm",
            "tpm",
        ],
    );
    let is_quota_hint = contains_any(
        &hints.code,
        &[
            "insufficient_quota",
            "quota_exceeded",
            "billing_hard_limit",
            "character_limit_exceeded",
            "insufficient_credits",
            "insufficient_balance",
        ],
    ) || contains_any(
        &hints.message,
        &[
            "insufficient quota",
            "exceeded your current quota",
            "billing hard limit",
            "insufficient credits",
            "insufficient balance",
            "character limit exceeded",
        ],
    );
    let is_voice_hint = hints.param == "voice"
        || contains_any(
            &hints.code,
            &[
                "voice_not_found",
                "voice_does_not_exist",
                "voice_disabled",
                "invalid_voice",
            ],
        )
        || contains_any(
            &hints.message,
            &[
                "voice_id",
                "voicename",
                "prebuiltvoiceconfig",
                "invalid voice",
                "voice not found",
                "voice does not exist",
                "unknown voice",
            ],
        );
    let is_model_hint = hints.param == "model"
        || contains_any(
            &hints.code,
            &[
                "model_not_found",
                "invalid_model",
                "model_deprecated",
                "unsupported_model",
            ],
        )
        || contains_any(
            &hints.message,
            &[
                "model not found",
                "invalid model",
                "unknown model",
                "model_id",
                "is not found for api version",
                "not supported for generatecontent",
            ],
        );
    let is_too_long_hint = contains_any(
        &hints.code,
        &[
            "max_character_limit",
            "text_too_long",
            "string_above_max_length",
            "too_long",
            "context_length_exceeded",
        ],
    ) || contains_any(
        &hints.message,
        &[
            "too long",
            "maximum length",
            "max length",
            "max character",
            "exceeds the maximum",
            "token limit",
            "input length",
        ],
    );
    let is_auth_hint = contains_any(
        &hints.code,
        &[
            "invalid_api_key",
            "api_key_invalid",
            "unauthorized",
            "unauthenticated",
            "permission_denied",
        ],
    ) || contains_any(
        &hints.message,
        &["invalid api key", "api key not valid", "unauthorized"],
    );

    match status {
        300..=399 => Failure::Unsupported,
        401 => Failure::Unauthorized,
        402 => Failure::Quota,
        403 => {
            if is_quota_hint && !is_rate_hint {
                Failure::Quota
            } else if is_voice_hint {
                Failure::MissingVoice
            } else if is_model_hint {
                Failure::MissingModel
            } else {
                Failure::Unauthorized
            }
        }
        404 => {
            if is_voice_hint {
                Failure::MissingVoice
            } else if is_model_hint {
                Failure::MissingModel
            } else {
                default_404
            }
        }
        405 | 501 => Failure::Unsupported,
        413 => Failure::TooLong,
        429 => {
            if is_quota_hint && !is_rate_hint {
                Failure::Quota
            } else {
                Failure::RateLimited(retry_after)
            }
        }
        400 | 422 => {
            if is_auth_hint {
                Failure::Unauthorized
            } else if is_quota_hint && !is_rate_hint {
                Failure::Quota
            } else if is_rate_hint {
                Failure::RateLimited(retry_after)
            } else if is_too_long_hint {
                Failure::TooLong
            } else if is_voice_hint {
                Failure::MissingVoice
            } else if is_model_hint {
                Failure::MissingModel
            } else {
                Failure::Unsupported
            }
        }
        // Includes 500/502/503/504 and other unexpected status codes.
        _ => Failure::Uncertain,
    }
}

pub(crate) fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    !haystack.is_empty() && needles.iter().any(|n| haystack.contains(n))
}

pub(crate) fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s != "."
        && s != ".."
        && s.chars().all(|c| c.is_alphanumeric() || "_.-:".contains(c))
}

pub(crate) fn sanitize_preview_url(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if !trimmed.starts_with("https://")
        || trimmed.contains(['?', '#', '@'])
        || trimmed
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https"
        || parsed.host().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    Some(trimmed.to_owned())
}

pub(crate) fn decode_hex(raw: &str) -> Result<Vec<u8>, Failure> {
    let bytes = raw.trim().as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
        return Err(Failure::InvalidAudio);
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let hi = hex_nibble(pair[0]).ok_or(Failure::InvalidAudio)?;
        let lo = hex_nibble(pair[1]).ok_or(Failure::InvalidAudio)?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn push_unique(list: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str) {
    let trimmed = raw.trim();
    if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
        list.push(trimmed.to_owned());
    }
}

pub(crate) fn push_unique_lang(list: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str) {
    let trimmed = raw.trim();
    if !trimmed.is_empty()
        && trimmed.len() <= 40
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        && seen.insert(trimmed.to_ascii_lowercase())
    {
        list.push(trimmed.to_owned());
    }
}

pub(crate) fn primary_lang(lang: &str) -> Option<String> {
    let primary = lang.trim().split(['-', '_']).next().unwrap_or("").trim();
    if primary.is_empty() || !primary.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let lower = primary.to_ascii_lowercase();
    if lower == "cmn" {
        Some("zh".to_owned())
    } else {
        Some(lower)
    }
}

pub(crate) fn clean_emotion(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("neutral")
        || trimmed.len() > 64
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}
