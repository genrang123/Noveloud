//! Resumable, SHA-256-verified HTTPS downloader with strict redirect allowlist and cancellation.

use crate::error::{Result, RuntimeError};
use crate::manifest::{DownloadArtifact, HostAllowlist};
use crate::paths::{
    atomic_publish_file, check_no_reparse_point, ensure_safe_dir, extended_fs_path,
};
use reqwest::header::{CONTENT_RANGE, ETAG, IF_RANGE, LAST_MODIFIED, LOCATION, RANGE, USER_AGENT};
use reqwest::redirect::Policy;
use reqwest::{Client, Response, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use url::Url;

const CHUNK_BYTES: usize = 256 * 1024;
const MAX_REDIRECTS: usize = 10;
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(25);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(150);
const CLIENT_USER_AGENT: &str = "StoryAudiobook-Runtime-Manager/1.0";

/// Configuration for download timeouts, retries, and URL policy.
#[derive(Debug, Clone)]
pub struct DownloadConfig {
    pub allowlist: HostAllowlist,
    pub timeout: Duration,
    pub max_attempts: usize,
    pub retry_base_delay: Duration,
}

impl Default for DownloadConfig {
    fn default() -> Self {
        Self {
            allowlist: HostAllowlist::official(),
            timeout: Duration::from_secs(60),
            max_attempts: 4,
            retry_base_delay: Duration::from_secs(1),
        }
    }
}

/// Progress phase emitted during install/repair operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgressPhase {
    CheckingRuntime,
    Downloading,
    Extracting,
    Validating,
    Publishing,
    Repairing,
    Complete,
}

/// Structured progress event reported to UI or CLI callers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressEvent {
    pub phase: ProgressPhase,
    pub current_artifact: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

/// Callback receiving installation/download progress events.
pub type ProgressCallback<'a> = &'a mut dyn FnMut(ProgressEvent);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct PartialDownloadMeta {
    url: String,
    expected_size: u64,
    expected_sha256: String,
    etag: Option<String>,
    last_modified: Option<String>,
}

/// Computes lowercase hex SHA-256 of `path` while checking `cancel` between chunks.
pub fn sha256_file_cancellable(path: &Path, cancel: &AtomicBool) -> Result<String> {
    let mut file = File::open(extended_fs_path(path)).map_err(|e| RuntimeError::io(path, e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(RuntimeError::Cancelled);
        }
        let n = file.read(&mut buf).map_err(|e| RuntimeError::io(path, e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

/// Returns `true` iff `path` exists as a regular file, is not a reparse point,
/// matches `artifact.size_bytes`, and matches `artifact.sha256`.
pub fn artifact_matches_disk(
    path: &Path,
    artifact: &DownloadArtifact,
    cancel: &AtomicBool,
) -> Result<bool> {
    check_no_reparse_point(path)?;
    let fs_path = extended_fs_path(path);
    let Ok(meta) = fs::symlink_metadata(&fs_path) else {
        return Ok(false);
    };
    if !meta.is_file() || meta.len() != artifact.size_bytes {
        return Ok(false);
    }
    match sha256_file_cancellable(path, cancel) {
        Ok(digest) => Ok(digest == artifact.sha256),
        Err(RuntimeError::Cancelled) => Err(RuntimeError::Cancelled),
        Err(_) => Ok(false),
    }
}

/// Downloads `artifact` into `dest_path` using resumable `.part` files under `resume_cache_dir`,
/// validating redirects, exact size, and SHA-256 digest before publishing `dest_path`.
pub fn download_artifact_resumable(
    artifact: &DownloadArtifact,
    dest_path: &Path,
    resume_cache_dir: &Path,
    progress_span: (u64, u64),
    config: &DownloadConfig,
    progress: Option<&mut dyn FnMut(ProgressEvent)>,
    cancel: &AtomicBool,
) -> Result<()> {
    let (base_downloaded, total_bytes) = progress_span;
    let mut noop = |_: ProgressEvent| {};
    let progress_cb: &mut dyn FnMut(ProgressEvent) = match progress {
        Some(cb) => cb,
        None => &mut noop,
    };
    artifact.validate(&config.allowlist)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(RuntimeError::Cancelled);
    }

    if let Some(parent) = dest_path.parent() {
        ensure_safe_dir(parent)?;
    }
    ensure_safe_dir(resume_cache_dir)?;

    let (part_path, meta_path) = part_paths(resume_cache_dir, artifact);
    let client = Client::builder()
        .redirect(Policy::none())
        // As with blocking reqwest, headers and each body read get their own timeout.
        .read_timeout(config.timeout)
        .build()
        .map_err(|e| RuntimeError::DownloadFailed {
            artifact: artifact.rel_path.clone(),
            reason: format!("Failed to construct HTTP client: {e}"),
        })?;

    let client = DownloadClient {
        http: client,
        runtime: tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| RuntimeError::DownloadFailed {
                artifact: artifact.rel_path.clone(),
                reason: format!("Failed to construct HTTP runtime: {e}"),
            })?,
        cancel,
    };

    let attempts = config.max_attempts.max(1);
    let mut last_error: Option<RuntimeError> = None;
    let mut range_rejected = false;

    for attempt in 1..=attempts {
        if cancel.load(Ordering::Relaxed) {
            return Err(RuntimeError::Cancelled);
        }

        match attempt_resumable_download(
            &client,
            artifact,
            &part_path,
            &meta_path,
            dest_path,
            base_downloaded,
            total_bytes,
            config,
            &mut range_rejected,
            progress_cb,
        ) {
            Ok(()) => {
                let _ = fs::remove_file(extended_fs_path(&meta_path));
                return Ok(());
            }
            Err(RuntimeError::Cancelled) => {
                // Keep .part and .part.meta.json on cancellation so next run resumes!
                return Err(RuntimeError::Cancelled);
            }
            Err(err @ (RuntimeError::UntrustedUrl(_) | RuntimeError::UnsafePath(_))) => {
                clear_part_files(&part_path, &meta_path);
                return Err(err);
            }
            Err(
                err @ (RuntimeError::ChecksumMismatch { .. } | RuntimeError::SizeMismatch { .. }),
            ) => {
                clear_part_files(&part_path, &meta_path);
                last_error = Some(err);
                if attempt < attempts {
                    sleep_cancellable(backoff_delay(config.retry_base_delay, attempt), cancel)?;
                }
            }
            Err(err) => {
                last_error = Some(err);
                if attempt < attempts {
                    sleep_cancellable(backoff_delay(config.retry_base_delay, attempt), cancel)?;
                }
            }
        }
    }

    Err(last_error.unwrap_or_else(|| RuntimeError::DownloadFailed {
        artifact: artifact.rel_path.clone(),
        reason: "Download failed after retries".into(),
    }))
}

struct DownloadClient<'a> {
    http: Client,
    runtime: tokio::runtime::Runtime,
    cancel: &'a AtomicBool,
}

impl DownloadClient<'_> {
    // Drive only HTTP on this thread. Pin one operation across cancellation checks
    // so a timer tick never resends a GET or resets the configured read timeout.
    fn wait<T>(
        &self,
        artifact: &str,
        operation: impl Future<Output = reqwest::Result<T>>,
    ) -> Result<T> {
        self.runtime.block_on(async {
            let mut operation = std::pin::pin!(operation);
            while !self.cancel.load(Ordering::Relaxed) {
                if let Ok(result) = tokio::time::timeout(CANCEL_POLL_INTERVAL, &mut operation).await
                {
                    if self.cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    return result.map_err(|e| RuntimeError::DownloadFailed {
                        artifact: artifact.to_owned(),
                        reason: e.to_string(),
                    });
                }
            }
            Err(RuntimeError::Cancelled)
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn attempt_resumable_download(
    client: &DownloadClient<'_>,
    artifact: &DownloadArtifact,
    part_path: &Path,
    meta_path: &Path,
    dest_path: &Path,
    base_downloaded: u64,
    total_bytes: u64,
    config: &DownloadConfig,
    range_rejected: &mut bool,
    progress: &mut dyn FnMut(ProgressEvent),
) -> Result<()> {
    let cancel = client.cancel;
    let mut resume_from = if *range_rejected {
        0
    } else {
        inspect_resumable_part(part_path, meta_path, artifact)
    };
    if resume_from == artifact.size_bytes {
        // Already downloaded completely in .part; verify SHA-256 directly.
        let digest = sha256_file_cancellable(part_path, cancel);
        if cancel.load(Ordering::Relaxed) || matches!(digest, Err(RuntimeError::Cancelled)) {
            return Err(RuntimeError::Cancelled);
        }
        if digest.is_ok_and(|actual| actual == artifact.sha256) {
            atomic_publish_file(part_path, dest_path)?;
            emit_dl_progress(
                progress,
                artifact,
                base_downloaded.saturating_add(artifact.size_bytes),
                total_bytes,
            );
            return Ok(());
        }
        clear_part_files(part_path, meta_path);
        resume_from = 0;
    }

    let if_range = if resume_from > 0 {
        read_part_meta(meta_path).and_then(|m| m.etag.or(m.last_modified))
    } else {
        None
    };

    let mut resp = open_allowlisted_url(
        client,
        &artifact.url,
        &config.allowlist,
        resume_from,
        if_range.as_deref(),
    )?;

    let status = resp.status();
    if status == StatusCode::RANGE_NOT_SATISFIABLE && resume_from > 0 {
        // Retry without Range, but keep the prefix if the replacement request
        // fails or is cancelled before the server accepts it.
        drop(resp);
        *range_rejected = true;
        resume_from = 0;
        resp = open_allowlisted_url(client, &artifact.url, &config.allowlist, 0, None)?;
    }

    let status = resp.status();
    let append_mode = match status {
        StatusCode::PARTIAL_CONTENT if resume_from > 0 => {
            if !content_range_matches(&resp, resume_from, artifact.size_bytes) {
                clear_part_files(part_path, meta_path);
                return Err(RuntimeError::DownloadFailed {
                    artifact: artifact.rel_path.clone(),
                    reason: "Server returned inconsistent Content-Range for resume".into(),
                });
            }
            true
        }
        StatusCode::OK => {
            if resume_from > 0 || *range_rejected {
                clear_part_files(part_path, meta_path);
                *range_rejected = false;
                resume_from = 0;
            }
            false
        }
        other => {
            return Err(RuntimeError::DownloadFailed {
                artifact: artifact.rel_path.clone(),
                reason: format!("HTTP status {}", other.as_u16()),
            });
        }
    };

    let etag = resp
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let last_modified = resp
        .headers()
        .get(LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    // A 206 honoring If-Range can omit validators. Keep the previous one for
    // another interruption, but never carry it over to a fresh 200 response.
    if !append_mode || etag.is_some() || last_modified.is_some() {
        write_part_meta(
            meta_path,
            &PartialDownloadMeta {
                url: artifact.url.clone(),
                expected_size: artifact.size_bytes,
                expected_sha256: artifact.sha256.clone(),
                etag,
                last_modified,
            },
        )?;
    }

    let part_fs = extended_fs_path(part_path);
    let mut out = if append_mode {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&part_fs)
            .map_err(|e| RuntimeError::io(part_path, e))?
    } else {
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&part_fs)
            .map_err(|e| RuntimeError::io(part_path, e))?
    };

    let mut written_total = if append_mode { resume_from } else { 0 };
    // Only report a restored offset once the server accepted the Range request.
    emit_dl_progress(
        progress,
        artifact,
        base_downloaded.saturating_add(written_total),
        total_bytes,
    );
    let mut last_report_time = Instant::now();
    let mut last_report_bytes = written_total;

    while let Some(chunk) = client.wait(&artifact.rel_path, resp.chunk())? {
        written_total = written_total.saturating_add(chunk.len() as u64);
        if written_total > artifact.size_bytes {
            return Err(RuntimeError::SizeMismatch {
                artifact: artifact.rel_path.clone(),
                expected: artifact.size_bytes,
                actual: written_total,
            });
        }
        out.write_all(&chunk)
            .map_err(|e| RuntimeError::io(part_path, e))?;

        let now = Instant::now();
        if written_total.saturating_sub(last_report_bytes) >= CHUNK_BYTES as u64
            || now.duration_since(last_report_time) >= PROGRESS_INTERVAL
        {
            emit_dl_progress(
                progress,
                artifact,
                base_downloaded.saturating_add(written_total),
                total_bytes,
            );
            last_report_time = now;
            last_report_bytes = written_total;
        }
    }

    out.flush().map_err(|e| RuntimeError::io(part_path, e))?;
    out.sync_all().map_err(|e| RuntimeError::io(part_path, e))?;
    drop(out);

    if written_total != artifact.size_bytes {
        return Err(RuntimeError::SizeMismatch {
            artifact: artifact.rel_path.clone(),
            expected: artifact.size_bytes,
            actual: written_total,
        });
    }

    let actual_sha = sha256_file_cancellable(part_path, cancel)?;
    if actual_sha != artifact.sha256 {
        return Err(RuntimeError::ChecksumMismatch {
            artifact: artifact.rel_path.clone(),
            expected: artifact.sha256.clone(),
            actual: actual_sha,
        });
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(RuntimeError::Cancelled);
    }
    atomic_publish_file(part_path, dest_path)?;
    emit_dl_progress(
        progress,
        artifact,
        base_downloaded.saturating_add(artifact.size_bytes),
        total_bytes,
    );
    Ok(())
}

fn open_allowlisted_url(
    client: &DownloadClient<'_>,
    initial_url: &str,
    allowlist: &HostAllowlist,
    resume_from: u64,
    if_range: Option<&str>,
) -> Result<Response> {
    let mut current = allowlist.validate_url(initial_url, false)?;

    for _hop in 0..=MAX_REDIRECTS {
        let mut req = client
            .http
            .get(current.as_str())
            .header(USER_AGENT, CLIENT_USER_AGENT);
        if resume_from > 0 {
            req = req.header(RANGE, format!("bytes={resume_from}-"));
            if let Some(tag) = if_range {
                req = req.header(IF_RANGE, tag);
            }
        }
        // Construct the request future inside the runtime for reqwest's read timer.
        let resp = client.wait(initial_url, async { req.send().await })?;

        if resp.status().is_redirection() {
            let loc = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| RuntimeError::DownloadFailed {
                    artifact: initial_url.to_string(),
                    reason: "Redirect missing Location header".into(),
                })?;
            let next: Url = current
                .join(loc)
                .map_err(|_| RuntimeError::UntrustedUrl(loc.into()))?;
            current = allowlist.validate_url(next.as_str(), true)?;
            continue;
        }
        return Ok(resp);
    }

    Err(RuntimeError::DownloadFailed {
        artifact: initial_url.to_string(),
        reason: "Too many HTTP redirects".into(),
    })
}

fn content_range_matches(resp: &Response, expected_start: u64, expected_size: u64) -> bool {
    let Some(raw) = resp
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Some(rest) = raw.trim().strip_prefix("bytes ") else {
        return false;
    };
    let Some((range_part, total_part)) = rest.split_once('/') else {
        return false;
    };
    let Some((start_str, _end_str)) = range_part.split_once('-') else {
        return false;
    };
    let Ok(start) = start_str.trim().parse::<u64>() else {
        return false;
    };
    if start != expected_start {
        return false;
    }
    if total_part.trim() != "*" {
        let Ok(total) = total_part.trim().parse::<u64>() else {
            return false;
        };
        if total != expected_size {
            return false;
        }
    }
    true
}

fn part_paths(cache_dir: &Path, artifact: &DownloadArtifact) -> (PathBuf, PathBuf) {
    let mut key_hasher = Sha256::new();
    key_hasher.update(artifact.url.as_bytes());
    key_hasher.update(b":");
    key_hasher.update(artifact.rel_path.as_bytes());
    let key = hex_lower(&key_hasher.finalize());
    let prefix = &key[..16];
    (
        cache_dir.join(format!("{prefix}.part")),
        cache_dir.join(format!("{prefix}.part.meta.json")),
    )
}

fn inspect_resumable_part(part_path: &Path, meta_path: &Path, artifact: &DownloadArtifact) -> u64 {
    let Some(meta) = read_part_meta(meta_path) else {
        return 0;
    };
    if meta.url != artifact.url
        || meta.expected_size != artifact.size_bytes
        || meta.expected_sha256 != artifact.sha256
    {
        clear_part_files(part_path, meta_path);
        return 0;
    }
    let Ok(fs_meta) = fs::symlink_metadata(extended_fs_path(part_path)) else {
        return 0;
    };
    if !fs_meta.is_file() || fs_meta.len() > artifact.size_bytes {
        clear_part_files(part_path, meta_path);
        return 0;
    }
    fs_meta.len()
}

fn read_part_meta(meta_path: &Path) -> Option<PartialDownloadMeta> {
    let raw = fs::read_to_string(extended_fs_path(meta_path)).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_part_meta(meta_path: &Path, meta: &PartialDownloadMeta) -> Result<()> {
    let data =
        serde_json::to_string(meta).map_err(|e| RuntimeError::InvalidManifest(e.to_string()))?;
    fs::write(extended_fs_path(meta_path), data).map_err(|e| RuntimeError::io(meta_path, e))
}

fn clear_part_files(part_path: &Path, meta_path: &Path) {
    let _ = fs::remove_file(extended_fs_path(part_path));
    let _ = fs::remove_file(extended_fs_path(meta_path));
}

fn emit_dl_progress(
    progress: &mut dyn FnMut(ProgressEvent),
    artifact: &DownloadArtifact,
    downloaded: u64,
    total_bytes: u64,
) {
    progress(ProgressEvent {
        phase: ProgressPhase::Downloading,
        current_artifact: artifact.rel_path.clone(),
        downloaded_bytes: downloaded.min(total_bytes),
        total_bytes: Some(total_bytes),
    });
}

fn backoff_delay(base: Duration, attempt: usize) -> Duration {
    let shift = (attempt.saturating_sub(1)).min(5) as u32;
    base.saturating_mul(1u32 << shift)
}

fn sleep_cancellable(duration: Duration, cancel: &AtomicBool) -> Result<()> {
    let deadline = Instant::now() + duration;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(RuntimeError::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(());
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(50)));
    }
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(LUT[usize::from(b >> 4)]));
        out.push(char::from(LUT[usize::from(b & 0x0f)]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::ArchiveFormat;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    fn sha256_hex(data: &[u8]) -> String {
        hex_lower(&Sha256::digest(data))
    }

    fn spawn_mock_http<F>(handler: F) -> (u16, std::thread::JoinHandle<()>)
    where
        F: Fn(String, Option<u64>, usize) -> (u16, Vec<(String, String)>, Vec<u8>)
            + Send
            + Sync
            + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handler = Arc::new(handler);
        let handle = std::thread::spawn(move || {
            let mut req_idx = 0usize;
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                req_idx += 1;
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() || request_line.is_empty() {
                    continue;
                }
                let path = request_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                let mut range_start = None;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(rest) = lower.strip_prefix("range: bytes=")
                        && let Some((start_s, _)) = rest.trim().split_once('-')
                    {
                        range_start = start_s.parse::<u64>().ok();
                    }
                }
                if path == "/__shutdown" {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
                    break;
                }
                let (code, headers, body) = handler(path, range_start, req_idx);
                let reason = match code {
                    200 => "OK",
                    206 => "Partial Content",
                    302 => "Found",
                    503 => "Service Unavailable",
                    _ => "Error",
                };
                let mut head = format!(
                    "HTTP/1.1 {code} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (k, v) in headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("\r\n");
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        (port, handle)
    }

    fn shutdown_mock_http(port: u16) {
        let _ = reqwest::blocking::get(format!("http://127.0.0.1:{port}/__shutdown"));
    }

    fn serve_once() -> (TcpListener, DownloadArtifact, DownloadConfig) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let artifact = DownloadArtifact {
            rel_path: "model.bin".into(),
            url: format!("http://127.0.0.1:{port}/model.bin"),
            size_bytes: 6,
            sha256: sha256_hex(b"abcdef"),
            archive_format: ArchiveFormat::File,
        };
        let config = DownloadConfig {
            allowlist: HostAllowlist::loopback_for_tests(Some(port)),
            timeout: Duration::from_secs(3),
            max_attempts: 1,
            ..DownloadConfig::default()
        };
        (listener, artifact, config)
    }

    fn accept_request(listener: &TcpListener) -> (std::net::TcpStream, Vec<String>) {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let headers = BufReader::new(&stream)
            .lines()
            .map(|line| line.unwrap().to_ascii_lowercase())
            .take_while(|line| !line.is_empty())
            .collect();
        (stream, headers)
    }

    fn cancel_stalled_download(send_headers: bool) {
        let (listener, artifact, cfg) = serve_once();
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("model.bin");
        let cache = tmp.path().join("cache");
        let (part, meta) = part_paths(&cache, &artifact);
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let server = scope.spawn(|| {
                let (mut stream, _) = accept_request(&listener);
                if send_headers {
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nETag: v1\r\n\r\nabc")
                        .unwrap();
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while fs::metadata(&part).map_or(0, |m| m.len()) != 3 {
                        assert!(Instant::now() < deadline, "prefix was never saved");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
                let start = Instant::now();
                cancel.store(true, Ordering::Relaxed);
                // Keep the response open until the downloader closes the connection.
                assert_eq!(stream.read(&mut [0]).unwrap(), 0);
                start
            });
            let result =
                download_artifact_resumable(&artifact, &dest, &cache, (0, 6), &cfg, None, &cancel);
            let end = Instant::now();
            let latency = end.duration_since(server.join().unwrap());
            assert!(matches!(result, Err(RuntimeError::Cancelled)), "{result:?}");
            // Allow scheduling slack on slow CI, well below the 3s network timeout.
            assert!(latency < Duration::from_millis(500), "{latency:?}");
        });
        assert!(!dest.exists());
        if send_headers {
            assert_eq!(fs::read(part).unwrap(), b"abc");
            assert_eq!(read_part_meta(&meta).unwrap().etag.as_deref(), Some("v1"));
        } else {
            assert!(!part.exists() && !meta.exists());
        }
    }

    #[test]
    fn cancels_while_waiting_for_headers() {
        cancel_stalled_download(false);
    }

    #[test]
    fn cancels_stalled_body_and_keeps_resume_state() {
        cancel_stalled_download(true);
    }

    #[test]
    fn timeout_resets_on_progress_and_expires_on_a_stall() {
        for stall in [false, true] {
            let (listener, artifact, mut cfg) = serve_once();
            cfg.timeout = Duration::from_millis(600);
            let tmp = tempfile::tempdir().unwrap();
            let dest = tmp.path().join("model.bin");
            let cache = tmp.path().join("cache");
            let server = std::thread::spawn(move || {
                let (mut stream, _) = accept_request(&listener);
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\na")
                    .unwrap();
                if stall {
                    // A cancellation poll must not restart the pending read's timer.
                    let start = Instant::now();
                    assert_eq!(stream.read(&mut [0]).unwrap(), 0);
                    assert!(start.elapsed() >= Duration::from_millis(500));
                } else {
                    // The total transfer outlasts the timeout, but each read is timely.
                    for byte in b"bcdef" {
                        std::thread::sleep(Duration::from_millis(200));
                        stream.write_all(&[*byte]).unwrap();
                    }
                }
            });
            let result = download_artifact_resumable(
                &artifact,
                &dest,
                &cache,
                (0, 6),
                &cfg,
                None,
                &AtomicBool::new(false),
            );
            server.join().unwrap();
            if stall {
                assert!(matches!(result, Err(RuntimeError::DownloadFailed { .. })));
                assert!(!dest.exists());
                assert_eq!(fs::read(part_paths(&cache, &artifact).0).unwrap(), b"a");
            } else {
                result.unwrap();
                assert_eq!(fs::read(&dest).unwrap(), b"abcdef");
            }
        }
    }

    #[test]
    fn repeated_resume_keeps_if_range_when_partial_response_omits_validator() {
        let (listener, artifact, cfg) = serve_once();
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("model.bin");
        let cache = tmp.path().join("cache");
        let server = std::thread::spawn(move || {
            for (offset, response) in [
                (0, "200 OK\r\nContent-Length: 6\r\nETag: \"v1\"\r\n\r\nab"),
                (
                    2,
                    "206 Partial Content\r\nContent-Length: 4\r\nContent-Range: bytes 2-5/6\r\n\r\ncd",
                ),
                (
                    4,
                    "206 Partial Content\r\nContent-Length: 2\r\nContent-Range: bytes 4-5/6\r\n\r\nef",
                ),
            ] {
                let (mut stream, headers) = accept_request(&listener);
                if offset > 0 {
                    assert!(headers.contains(&format!("range: bytes={offset}-")));
                    assert!(headers.contains(&"if-range: \"v1\"".to_string()));
                }
                write!(stream, "HTTP/1.1 {response}").unwrap();
            }
        });
        let run = || {
            download_artifact_resumable(
                &artifact,
                &dest,
                &cache,
                (0, 6),
                &cfg,
                None,
                &AtomicBool::new(false),
            )
        };
        for _ in 0..2 {
            assert!(matches!(run(), Err(RuntimeError::DownloadFailed { .. })));
            assert!(!dest.exists());
        }
        let result = run();
        server.join().unwrap();
        result.unwrap();
        assert_eq!(fs::read(dest).unwrap(), b"abcdef");
    }

    #[test]
    fn failed_full_request_after_416_keeps_partial_and_does_not_retry_range() {
        let (listener, artifact, mut cfg) = serve_once();
        cfg.max_attempts = 2;
        cfg.retry_base_delay = Duration::ZERO;
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("model.bin");
        let (part, meta) = part_paths(tmp.path(), &artifact);
        fs::write(&part, b"abc").unwrap();
        let saved = PartialDownloadMeta {
            url: artifact.url.clone(),
            expected_size: 6,
            expected_sha256: artifact.sha256.clone(),
            etag: Some("\"v1\"".into()),
            last_modified: None,
        };
        write_part_meta(&meta, &saved).unwrap();
        let server = std::thread::spawn(move || {
            for status in [416, 503, 503] {
                let (mut stream, headers) = accept_request(&listener);
                assert_eq!(
                    headers.iter().any(|h| h.starts_with("range:")),
                    status == 416
                );
                assert_eq!(
                    headers.iter().any(|h| h.starts_with("if-range:")),
                    status == 416
                );
                write!(
                    stream,
                    "HTTP/1.1 {status} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
        });
        let result = download_artifact_resumable(
            &artifact,
            &dest,
            tmp.path(),
            (0, 6),
            &cfg,
            None,
            &AtomicBool::new(false),
        );
        server.join().unwrap();
        assert!(matches!(result, Err(RuntimeError::DownloadFailed { .. })));
        assert!(!dest.exists());
        assert_eq!(fs::read(part).unwrap(), b"abc");
        assert_eq!(read_part_meta(&meta), Some(saved));
    }

    #[test]
    fn resumes_partial_download_via_http_range_and_verifies_sha256() {
        let payload = b"0123456789abcdef_resumable_payload_contents".repeat(40);
        let expected_sha = sha256_hex(&payload);
        let payload_clone = payload.clone();
        let seen_ranges = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ranges_ref = Arc::clone(&seen_ranges);

        let (port, join) = spawn_mock_http(move |_path, range_start, _idx| {
            ranges_ref.lock().unwrap().push(range_start);
            if let Some(start) = range_start {
                let slice = payload_clone[start as usize..].to_vec();
                let end = payload_clone.len() - 1;
                (
                    206,
                    vec![
                        (
                            "Content-Range".into(),
                            format!("bytes {start}-{end}/{}", payload_clone.len()),
                        ),
                        ("ETag".into(), "\"v1\"".into()),
                    ],
                    slice,
                )
            } else {
                (
                    200,
                    vec![("ETag".into(), "\"v1\"".into())],
                    payload_clone.clone(),
                )
            }
        });

        let tmp = tempfile::TempDir::new().unwrap();
        let artifact = DownloadArtifact {
            rel_path: "model.bin".into(),
            url: format!("http://127.0.0.1:{port}/model.bin"),
            size_bytes: payload.len() as u64,
            sha256: expected_sha,
            archive_format: ArchiveFormat::File,
        };
        let cache = tmp.path().join("dl-cache");
        fs::create_dir_all(&cache).unwrap();

        // Seed an interrupted 32-byte partial download + matching metadata.
        let (part_path, meta_path) = part_paths(&cache, &artifact);
        fs::write(&part_path, &payload[..32]).unwrap();
        write_part_meta(
            &meta_path,
            &PartialDownloadMeta {
                url: artifact.url.clone(),
                expected_size: artifact.size_bytes,
                expected_sha256: artifact.sha256.clone(),
                etag: Some("\"v1\"".into()),
                last_modified: None,
            },
        )
        .unwrap();

        let dest = tmp.path().join("staged/model.bin");
        let mut updates = Vec::new();
        let cfg = DownloadConfig {
            allowlist: HostAllowlist::loopback_for_tests(Some(port)),
            timeout: Duration::from_secs(5),
            max_attempts: 2,
            retry_base_delay: Duration::from_millis(10),
        };
        let cancel = AtomicBool::new(false);
        download_artifact_resumable(
            &artifact,
            &dest,
            &cache,
            (64, 64 + artifact.size_bytes),
            &cfg,
            Some(&mut |ev| updates.push((ev.downloaded_bytes, ev.total_bytes))),
            &cancel,
        )
        .unwrap();
        let total = 64 + artifact.size_bytes;
        assert_eq!(updates.first(), Some(&(96, Some(total))));
        assert_eq!(updates.last(), Some(&(total, Some(total))));
        assert_eq!(fs::read(&dest).unwrap(), payload);
        assert_eq!(*seen_ranges.lock().unwrap(), vec![Some(32)]);
        assert!(!part_path.exists());

        shutdown_mock_http(port);
        join.join().unwrap();
    }

    #[test]
    fn blocks_redirect_to_untrusted_host_and_retries_transient_503() {
        let payload = b"verified-after-retry".to_vec();
        let payload_clone = payload.clone();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);

        let (port, join) = spawn_mock_http(move |path, _range, _idx| {
            if path == "/evil-redirect" {
                return (
                    302,
                    vec![("Location".into(), "https://evil.example.com/payload".into())],
                    vec![],
                );
            }
            let n = hits_clone.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                (503, vec![], b"busy".to_vec())
            } else {
                (200, vec![], payload_clone.clone())
            }
        });

        let tmp = tempfile::TempDir::new().unwrap();
        let cache = tmp.path().join("cache");
        let cfg = DownloadConfig {
            allowlist: HostAllowlist::loopback_for_tests(Some(port)),
            timeout: Duration::from_secs(5),
            max_attempts: 3,
            retry_base_delay: Duration::from_millis(5),
        };
        let cancel = AtomicBool::new(false);

        // 1. Untrusted redirect fails immediately without retry
        let bad_art = DownloadArtifact {
            rel_path: "bad.bin".into(),
            url: format!("http://127.0.0.1:{port}/evil-redirect"),
            size_bytes: 10,
            sha256: sha256_hex(b"0123456789"),
            archive_format: ArchiveFormat::File,
        };
        let err = download_artifact_resumable(
            &bad_art,
            &tmp.path().join("bad.bin"),
            &cache,
            (0, 10),
            &cfg,
            None,
            &cancel,
        )
        .unwrap_err();
        assert!(matches!(err, RuntimeError::UntrustedUrl(_)));

        // 2. Transient 503 succeeds on retry
        let good_art = DownloadArtifact {
            rel_path: "good.bin".into(),
            url: format!("http://127.0.0.1:{port}/good"),
            size_bytes: payload.len() as u64,
            sha256: sha256_hex(&payload),
            archive_format: ArchiveFormat::File,
        };
        let dest = tmp.path().join("good.bin");
        download_artifact_resumable(
            &good_art,
            &dest,
            &cache,
            (0, good_art.size_bytes),
            &cfg,
            None,
            &cancel,
        )
        .unwrap();
        assert_eq!(fs::read(&dest).unwrap(), payload);
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        shutdown_mock_http(port);
        join.join().unwrap();
    }
}
