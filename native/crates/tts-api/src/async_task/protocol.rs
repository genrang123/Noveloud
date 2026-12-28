//! MiniMax async T2A v2 HTTP protocol (`POST /v1/t2a_async_v2`,
//! `GET /v1/query/t2a_async_query_v2`, `GET /v1/files/retrieve`, and
//! credential-free download from the returned signed URL).

use crate::{
    Access, Audio, Failure, Provider, Speech,
    transport::http::{
        AuthKind, MAX_AUDIO_BYTES, MAX_JSON_BYTES, PROBE_TIMEOUT, SYNTH_TIMEOUT, Session,
        classify_http_error, contains_any, media_type, parse_pcm_hz, read_body, read_error_snippet,
        retry_after_secs, valid_id, validate_audio_bytes, validate_base,
    },
    transport::minimax::{language_boost, map_emotion},
};
use reqwest::{
    blocking::Client,
    header::{ACCEPT, CONTENT_TYPE},
};
use serde_json::{Value, json};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use url::{Host, Url};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_DOWNLOAD_URL_BYTES: usize = 8192;
/// Allow small overhead for POSIX `.tar` headers and sidecar subtitle/metadata JSON
/// returned by MiniMax async tasks while keeping final extracted audio <= `MAX_AUDIO_BYTES`.
const MAX_DOWNLOAD_BYTES: usize = MAX_AUDIO_BYTES + 2 * 1024 * 1024;
const MAX_TAR_ENTRIES: usize = 128;
const MAX_TAR_LONG_NAME_BYTES: usize = 4096;
const MAX_TAR_PAX_BYTES: usize = 16 * 1024;

const ALLOWED_DOWNLOAD_SUFFIXES: &[&str] = &[
    "minimax.io",
    "minimaxi.com",
    "minimax.chat",
    "minimax.cn",
    "aliyuncs.com",
    "myqcloud.com",
    "volces.com",
    "amazonaws.com",
    "cloudfront.net",
    "googleapis.com",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CreatedTask {
    pub(super) task_id: String,
    pub(super) file_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum QueryOutcome {
    Processing,
    Success { file_id: Option<String> },
    Terminal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum QueryError {
    MissingTask,
    Resumable(Failure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RetrieveError {
    MissingFile,
    Resumable(Failure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DownloadError {
    ExpiredUrl,
    InvalidAudio,
    Resumable(Failure),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpKind {
    Create,
    Query,
    Retrieve,
    Download,
}

enum BaseRespError {
    MissingResource,
    Failure(Failure),
}

pub(super) fn validate_minimax_base(access: &Access<'_>) -> Result<Url, Failure> {
    if access.provider != Provider::MiniMax {
        return Err(Failure::Unsupported);
    }
    validate_base(Provider::MiniMax, access.base)
}

pub(super) fn new_api_session(access: &Access<'_>) -> Result<Session, Failure> {
    if access.provider != Provider::MiniMax {
        return Err(Failure::Unsupported);
    }
    Session::new(access, AuthKind::BearerRequired, PROBE_TIMEOUT)
}

pub(super) fn create_task(
    session: &Session,
    model: &str,
    speech: &Speech<'_>,
    cancel: &AtomicBool,
) -> Result<CreatedTask, Failure> {
    let voice = speech.voice.trim();
    if !valid_id(voice) {
        return Err(Failure::MissingVoice);
    }
    let model = model.trim();
    if !valid_id(model) {
        return Err(Failure::MissingModel);
    }
    if speech.text.trim().is_empty() {
        return Err(Failure::Unsupported);
    }

    let url = session.url(&["v1", "t2a_async_v2"], &[])?;
    let mut voice_setting = json!({
        "voice_id": voice,
        "speed": 1.0,
        "vol": 1.0,
        "pitch": 0,
    });
    if let Some(emotion) = map_emotion(model, speech.emotion) {
        voice_setting["emotion"] = Value::String(emotion.to_owned());
    }

    let mut body = json!({
        "model": model,
        "text": speech.text,
        "voice_setting": voice_setting,
        "audio_setting": {
            "audio_sample_rate": 32000,
            "bitrate": 128000,
            "format": "wav",
            "channel": 1,
        },
    });
    if let Some(boost) = language_boost(speech.language) {
        body["language_boost"] = Value::String(boost.to_owned());
    }

    let resp = session.post_json(url, "application/json", &body, Some(cancel))?;
    let retry = retry_after_secs(resp.headers());
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let snippet = read_error_snippet(resp);
        return Err(classify_non_2xx_create(status, retry, &snippet));
    }

    let raw = read_body(resp, MAX_JSON_BYTES, Failure::Uncertain, Some(cancel))?;
    let envelope: Value = serde_json::from_slice(&raw).map_err(|_| Failure::Uncertain)?;
    if let Err(err) = check_base_resp(&envelope, retry, OpKind::Create) {
        return Err(match err {
            BaseRespError::Failure(f) => f,
            BaseRespError::MissingResource => Failure::Uncertain,
        });
    }

    let task_id = extract_id(envelope.get("task_id")).ok_or(Failure::Uncertain)?;
    let file_id = extract_id(envelope.get("file_id"));
    // Deliberately ignore `task_token` so temporary tokens are never retained or stored.
    Ok(CreatedTask { task_id, file_id })
}

pub(super) fn query_task(
    session: &Session,
    task_id: &str,
    cancel: &AtomicBool,
) -> Result<QueryOutcome, QueryError> {
    if !valid_id(task_id) {
        return Err(QueryError::MissingTask);
    }
    let url = session
        .url(
            &["v1", "query", "t2a_async_query_v2"],
            &[("task_id", task_id)],
        )
        .map_err(QueryError::Resumable)?;
    let resp = session
        .get(url, "application/json", Some(cancel))
        .map_err(QueryError::Resumable)?;
    let retry = retry_after_secs(resp.headers());
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        if matches!(status, 404 | 410) {
            return Err(QueryError::MissingTask);
        }
        let snippet = read_error_snippet(resp);
        return Err(classify_non_2xx_resource(
            status,
            retry,
            &snippet,
            OpKind::Query,
            QueryError::MissingTask,
            QueryError::Resumable,
        ));
    }

    let raw = read_body(resp, MAX_JSON_BYTES, Failure::Uncertain, Some(cancel))
        .map_err(QueryError::Resumable)?;
    let envelope: Value =
        serde_json::from_slice(&raw).map_err(|_| QueryError::Resumable(Failure::Uncertain))?;
    if let Err(err) = check_base_resp(&envelope, retry, OpKind::Query) {
        return Err(match err {
            BaseRespError::MissingResource => QueryError::MissingTask,
            BaseRespError::Failure(f) => QueryError::Resumable(f),
        });
    }

    let Some(status) = envelope
        .get("status")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
    else {
        return Err(QueryError::Resumable(Failure::Uncertain));
    };

    match status.as_str() {
        "processing" | "pending" | "queued" | "running" | "preparing" => {
            Ok(QueryOutcome::Processing)
        }
        "success" | "succeeded" | "completed" => Ok(QueryOutcome::Success {
            file_id: extract_id(envelope.get("file_id")),
        }),
        "failed" | "fail" | "expired" | "cancelled" | "canceled" => Ok(QueryOutcome::Terminal),
        _ => Err(QueryError::Resumable(Failure::Uncertain)),
    }
}

pub(super) fn retrieve_download_url(
    session: &Session,
    file_id: &str,
    base: &Url,
    cancel: &AtomicBool,
) -> Result<Url, RetrieveError> {
    if !valid_id(file_id) {
        return Err(RetrieveError::MissingFile);
    }
    let url = session
        .url(&["v1", "files", "retrieve"], &[("file_id", file_id)])
        .map_err(RetrieveError::Resumable)?;
    let resp = session
        .get(url, "application/json", Some(cancel))
        .map_err(RetrieveError::Resumable)?;
    let retry = retry_after_secs(resp.headers());
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        if matches!(status, 404 | 410) {
            return Err(RetrieveError::MissingFile);
        }
        let snippet = read_error_snippet(resp);
        return Err(classify_non_2xx_resource(
            status,
            retry,
            &snippet,
            OpKind::Retrieve,
            RetrieveError::MissingFile,
            RetrieveError::Resumable,
        ));
    }

    let raw = read_body(resp, MAX_JSON_BYTES, Failure::Uncertain, Some(cancel))
        .map_err(RetrieveError::Resumable)?;
    let envelope: Value =
        serde_json::from_slice(&raw).map_err(|_| RetrieveError::Resumable(Failure::Uncertain))?;
    if let Err(err) = check_base_resp(&envelope, retry, OpKind::Retrieve) {
        return Err(match err {
            BaseRespError::MissingResource => RetrieveError::MissingFile,
            BaseRespError::Failure(f) => RetrieveError::Resumable(f),
        });
    }

    let raw_url = envelope
        .pointer("/file/download_url")
        .or_else(|| envelope.get("download_url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(RetrieveError::Resumable(Failure::Uncertain))?;

    validate_download_url(raw_url, base).map_err(RetrieveError::Resumable)
}

pub(super) fn validate_download_url(raw: &str, base: &Url) -> Result<Url, Failure> {
    if raw.is_empty()
        || raw.len() > MAX_DOWNLOAD_URL_BYTES
        || raw
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err(Failure::Unsupported);
    }
    let Some((_, rest)) = raw.split_once("://") else {
        return Err(Failure::Unsupported);
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(Failure::Unsupported);
    }
    let path_without_query = rest
        .split_once('/')
        .map(|(_, after_slash)| after_slash.split(['?', '#']).next().unwrap_or(""))
        .unwrap_or("");
    if path_without_query
        .split('/')
        .any(|seg| seg == "." || seg == "..")
    {
        return Err(Failure::Unsupported);
    }

    let url = Url::parse(raw).map_err(|_| Failure::Unsupported)?;
    if url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return Err(Failure::Unsupported);
    }

    let test_loopback_base = cfg!(test) && base.scheme() == "http" && is_loopback(base.host());
    let allowed = if test_loopback_base {
        matches!(url.scheme(), "http" | "https") && is_loopback(url.host())
    } else {
        url.scheme() == "https"
            && url.port().is_none()
            && matches!(url.host(), Some(Host::Domain(host)) if is_allowed_download_host(host))
    };
    if !allowed {
        return Err(Failure::Unsupported);
    }
    Ok(url)
}

pub(super) fn download_audio(url: &Url, cancel: &AtomicBool) -> Result<Audio, DownloadError> {
    if cancel.load(Ordering::Acquire) {
        return Err(DownloadError::Resumable(Failure::Cancelled));
    }

    // Credential-free client: never forwards `Authorization` or follows redirects.
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .connect_timeout(SYNTH_TIMEOUT.min(CONNECT_TIMEOUT))
        .timeout(SYNTH_TIMEOUT);
    if url.scheme() == "http" && url.host_str() == Some("localhost") {
        builder = builder.resolve(
            "localhost",
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        );
    }
    let client = builder
        .build()
        .map_err(|_| DownloadError::Resumable(Failure::Unsupported))?;

    let resp = client
        .get(url.clone())
        .header(ACCEPT, "*/*")
        .send()
        .map_err(|e| DownloadError::Resumable(map_send_error(&e, cancel)))?;

    let retry = retry_after_secs(resp.headers());
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        if matches!(status, 401 | 403 | 404 | 410) {
            return Err(DownloadError::ExpiredUrl);
        }
        if (300..=399).contains(&status) {
            return Err(DownloadError::Resumable(Failure::Unsupported));
        }
        let snippet = read_error_snippet(resp);
        if status == 400 && looks_like_expired_signed_error(&snippet) {
            return Err(DownloadError::ExpiredUrl);
        }
        let failure = classify_http_error(status, retry, &snippet, Failure::Uncertain);
        return Err(DownloadError::Resumable(failure));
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
        "application/json" | "application/problem+json"
    ) {
        let raw = read_body(resp, MAX_JSON_BYTES, Failure::InvalidAudio, Some(cancel))
            .map_err(map_download_read_error)?;
        if let Ok(v) = serde_json::from_slice::<Value>(&raw)
            && let Err(BaseRespError::Failure(f)) = check_base_resp(&v, retry, OpKind::Download)
        {
            return Err(match f {
                Failure::InvalidAudio => DownloadError::InvalidAudio,
                other => DownloadError::Resumable(other),
            });
        }
        return Err(DownloadError::InvalidAudio);
    }

    if matches!(
        media.as_str(),
        "text/html" | "text/plain" | "application/xml" | "text/xml"
    ) {
        return Err(DownloadError::InvalidAudio);
    }

    let declared_tar = matches!(media.as_str(), "application/x-tar" | "application/tar");
    let pcm_hz = parse_pcm_hz(&ct, 32_000).map_err(|_| DownloadError::InvalidAudio)?;
    let raw = read_body(
        resp,
        MAX_DOWNLOAD_BYTES,
        Failure::InvalidAudio,
        Some(cancel),
    )
    .map_err(map_download_read_error)?;

    if declared_tar || is_ustar_archive(&raw) {
        let bytes = extract_tar_audio(&raw).map_err(|_| DownloadError::InvalidAudio)?;
        if bytes.len() > MAX_AUDIO_BYTES {
            return Err(DownloadError::InvalidAudio);
        }
        validate_audio_bytes(&bytes, None).map_err(|_| DownloadError::InvalidAudio)?;
        return Ok(Audio {
            bytes,
            pcm_hz: None,
        });
    }

    if raw.len() > MAX_AUDIO_BYTES {
        return Err(DownloadError::InvalidAudio);
    }
    validate_audio_bytes(&raw, pcm_hz).map_err(|_| DownloadError::InvalidAudio)?;
    Ok(Audio { bytes: raw, pcm_hz })
}

fn map_send_error(e: &reqwest::Error, cancel: &AtomicBool) -> Failure {
    if cancel.load(Ordering::Acquire) {
        return Failure::Cancelled;
    }
    if e.is_connect() {
        Failure::Unsent
    } else {
        Failure::Uncertain
    }
}

fn map_download_read_error(err: Failure) -> DownloadError {
    match err {
        Failure::InvalidAudio => DownloadError::InvalidAudio,
        other => DownloadError::Resumable(other),
    }
}

fn looks_like_expired_signed_error(snippet: &[u8]) -> bool {
    let lower = String::from_utf8_lossy(snippet).to_ascii_lowercase();
    contains_any(
        &lower,
        &[
            "expired",
            "requesttimetooskewed",
            "accessdenied",
            "signaturedoesnotmatch",
            "invalidtoken",
        ],
    )
}

fn classify_non_2xx_create(status: u16, retry: u64, snippet: &[u8]) -> Failure {
    if (300..=399).contains(&status) {
        return Failure::Unsupported;
    }
    if let Ok(v) = serde_json::from_slice::<Value>(snippet)
        && let Err(BaseRespError::Failure(f)) = check_base_resp(&v, retry, OpKind::Create)
    {
        return f;
    }
    classify_http_error(status, retry, snippet, Failure::MissingModel)
}

fn classify_non_2xx_resource<E>(
    status: u16,
    retry: u64,
    snippet: &[u8],
    op: OpKind,
    missing: E,
    resumable: impl Fn(Failure) -> E,
) -> E {
    if (300..=399).contains(&status) {
        return resumable(Failure::Unsupported);
    }
    if let Ok(v) = serde_json::from_slice::<Value>(snippet)
        && let Err(err) = check_base_resp(&v, retry, op)
    {
        return match err {
            BaseRespError::MissingResource => missing,
            BaseRespError::Failure(f) => resumable(f),
        };
    }
    let default_404 = Failure::Uncertain;
    resumable(classify_http_error(status, retry, snippet, default_404))
}

fn check_base_resp(body: &Value, retry_after: u64, op: OpKind) -> Result<(), BaseRespError> {
    let Some(base_resp) = body.get("base_resp") else {
        return Ok(());
    };
    let code = base_resp
        .get("status_code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if code == 0 {
        return Ok(());
    }
    let msg = base_resp
        .get("status_msg")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();

    let is_missing_msg = contains_any(
        &msg,
        &[
            "not found",
            "not exist",
            "does not exist",
            "doesn't exist",
            "expired",
            "task not found",
            "file not found",
            "invalid task",
            "invalid file",
        ],
    );

    if matches!(op, OpKind::Query | OpKind::Retrieve) && is_missing_msg {
        return Err(BaseRespError::MissingResource);
    }

    let failure = match code {
        1004 | 2049 => Failure::Unauthorized,
        1008 => Failure::Quota,
        1002 | 2045 => Failure::RateLimited(retry_after),
        1039 => Failure::TooLong,
        1026 | 1027 => Failure::InvalidAudio,
        2013 => match op {
            OpKind::Create => {
                if msg.contains("voice") {
                    Failure::MissingVoice
                } else if msg.contains("model") {
                    Failure::MissingModel
                } else if contains_any(&msg, &["length", "long", "limit"]) {
                    Failure::TooLong
                } else {
                    Failure::Unsupported
                }
            }
            OpKind::Query | OpKind::Retrieve | OpKind::Download => Failure::Uncertain,
        },
        1000 | 1001 | 1033 | 2039 => Failure::Uncertain,
        _ => {
            if contains_any(
                &msg,
                &[
                    "insufficient balance",
                    "insufficient credits",
                    "quota exhausted",
                ],
            ) {
                Failure::Quota
            } else if contains_any(&msg, &["rate", "rpm", "tpm", "too many", "concurrent"]) {
                Failure::RateLimited(retry_after)
            } else if contains_any(&msg, &["auth", "api key", "token", "unauthorized"]) {
                Failure::Unauthorized
            } else if op == OpKind::Create && msg.contains("voice") {
                Failure::MissingVoice
            } else if op == OpKind::Create && msg.contains("model") {
                Failure::MissingModel
            } else if op == OpKind::Create && contains_any(&msg, &["too long", "length"]) {
                Failure::TooLong
            } else {
                Failure::Uncertain
            }
        }
    };
    Err(BaseRespError::Failure(failure))
}

fn extract_id(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed != "0" && valid_id(trimmed) {
                Some(trimmed.to_owned())
            } else {
                None
            }
        }
        Value::Number(n) => {
            let num = n.as_u64()?;
            if num > 0 { Some(num.to_string()) } else { None }
        }
        _ => None,
    }
}

fn is_loopback(host: Option<Host<&str>>) -> bool {
    match host {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        _ => false,
    }
}

fn is_allowed_download_host(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    ALLOWED_DOWNLOAD_SUFFIXES.iter().any(|suffix| {
        lower == *suffix
            || (lower.len() > suffix.len()
                && lower.ends_with(suffix)
                && lower.as_bytes()[lower.len() - suffix.len() - 1] == b'.')
    })
}

fn is_ustar_archive(data: &[u8]) -> bool {
    data.len() >= 512 && &data[257..262] == b"ustar" && verify_tar_checksum(&data[..512])
}

fn verify_tar_checksum(header: &[u8]) -> bool {
    if header.len() < 512 {
        return false;
    }
    let Some(expected) = parse_tar_octal(&header[148..156]) else {
        return false;
    };
    let mut unsigned_sum: u64 = 0;
    for (idx, &byte) in header[..512].iter().enumerate() {
        let effective = if (148..156).contains(&idx) {
            b' '
        } else {
            byte
        };
        unsigned_sum += u64::from(effective);
    }
    unsigned_sum == expected
}

fn parse_tar_octal(field: &[u8]) -> Option<u64> {
    let mut slice = field;
    while let Some((&b' ', rest)) = slice.split_first() {
        slice = rest;
    }
    let end = slice
        .iter()
        .position(|&b| b == 0 || b == b' ')
        .unwrap_or(slice.len());
    let digits = &slice[..end];
    if digits.is_empty() {
        return None;
    }
    let mut val: u64 = 0;
    for &b in digits {
        if !(b'0'..=b'7').contains(&b) {
            return None;
        }
        val = val.checked_mul(8)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(val)
}

fn parse_tar_size(field: &[u8]) -> Option<usize> {
    if field.is_empty() {
        return None;
    }
    if field[0] & 0x80 != 0 {
        // GNU base-256 non-negative big-endian size.
        if field[0] & 0x40 != 0 {
            return None;
        }
        let mut val: u64 = u64::from(field[0] & 0x3f);
        for &b in &field[1..] {
            val = val.checked_mul(256)?.checked_add(u64::from(b))?;
        }
        return usize::try_from(val).ok();
    }
    let parsed = parse_tar_octal(field)?;
    usize::try_from(parsed).ok()
}

fn cstr_field(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn parse_pax_path(payload: &[u8]) -> Option<String> {
    let mut pos = 0;
    while pos < payload.len() {
        let rest = &payload[pos..];
        let sp = rest.iter().position(|&b| b == b' ')?;
        let len: usize = std::str::from_utf8(&rest[..sp]).ok()?.parse().ok()?;
        if len <= sp + 1 || len > rest.len() {
            return None;
        }
        let record = &rest[sp + 1..len];
        let record = record.strip_suffix(b"\n").unwrap_or(record);
        if let Some(val) = record.strip_prefix(b"path=") {
            return Some(String::from_utf8_lossy(val).into_owned());
        }
        pos += len;
    }
    None
}

fn is_audio_filename(path: &str) -> bool {
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path).trim();
    if base.is_empty() || base.starts_with("._") {
        return false;
    }
    let Some((_, ext)) = base.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "wav" | "flac" | "mp3" | "aac" | "ogg" | "m4a" | "opus"
    )
}

/// Extract the single audio entry from an in-memory POSIX ustar `.tar` archive
/// (MiniMax async output packages audio alongside subtitle/metadata JSON files).
pub(super) fn extract_tar_audio(data: &[u8]) -> Result<Vec<u8>, Failure> {
    if data.len() < 512 {
        return Err(Failure::InvalidAudio);
    }

    let mut offset = 0usize;
    let mut entries = 0usize;
    let mut pending_long_name: Option<String> = None;
    let mut found_audio: Option<&[u8]> = None;

    while offset < data.len() {
        let Some(hdr_end) = offset.checked_add(512) else {
            return Err(Failure::InvalidAudio);
        };
        if hdr_end > data.len() {
            return Err(Failure::InvalidAudio);
        }
        let header = &data[offset..hdr_end];
        if header.iter().all(|&b| b == 0) {
            break;
        }
        entries += 1;
        if entries > MAX_TAR_ENTRIES || !verify_tar_checksum(header) {
            return Err(Failure::InvalidAudio);
        }

        let size = parse_tar_size(&header[124..136]).ok_or(Failure::InvalidAudio)?;
        let Some(payload_end) = hdr_end.checked_add(size) else {
            return Err(Failure::InvalidAudio);
        };
        if payload_end > data.len() {
            return Err(Failure::InvalidAudio);
        }
        let padded = size
            .checked_next_multiple_of(512)
            .ok_or(Failure::InvalidAudio)?;
        let Some(next_offset) = hdr_end.checked_add(padded) else {
            return Err(Failure::InvalidAudio);
        };
        if next_offset > data.len() {
            return Err(Failure::InvalidAudio);
        }

        let payload = &data[hdr_end..payload_end];
        let typeflag = header[156];
        match typeflag {
            b'L' => {
                if size > MAX_TAR_LONG_NAME_BYTES {
                    return Err(Failure::InvalidAudio);
                }
                pending_long_name = Some(cstr_field(payload));
            }
            b'x' => {
                if size > MAX_TAR_PAX_BYTES {
                    return Err(Failure::InvalidAudio);
                }
                if let Some(path) = parse_pax_path(payload) {
                    pending_long_name = Some(path);
                }
            }
            b'0' | 0 => {
                let name = pending_long_name.take().unwrap_or_else(|| {
                    let base = cstr_field(&header[0..100]);
                    let prefix = cstr_field(&header[345..500]);
                    if prefix.is_empty() {
                        base
                    } else {
                        format!("{prefix}/{base}")
                    }
                });
                if is_audio_filename(&name) && !payload.is_empty() {
                    if found_audio.is_some() || payload.len() > MAX_AUDIO_BYTES {
                        return Err(Failure::InvalidAudio);
                    }
                    found_audio = Some(payload);
                }
            }
            _ => {
                pending_long_name = None;
            }
        }
        offset = next_offset;
    }

    found_audio.map(<[u8]>::to_vec).ok_or(Failure::InvalidAudio)
}
