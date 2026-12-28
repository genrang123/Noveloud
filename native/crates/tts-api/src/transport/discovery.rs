//! Read-only voice catalog discovery extensions for ElevenLabs, Google Gemini,
//! and self-hosted OpenAI-compatible TTS servers.
//!
//! All operations in this module are strictly read-only HTTP `GET` requests:
//! - Never synthesize audio or mutate provider accounts.
//! - Never forward credentials across redirects or cross-origin targets.
//! - ElevenLabs public library discovery returns [`PublicVoicePage`] rather than
//!   [`Catalog`] so public voices cannot automatically receive local `Store` grants.

pub(super) mod path;
pub(super) mod sanitize;
#[cfg(test)]
mod tests;

pub use path::SafeRelativePath;

use crate::{Access, Catalog, Failure, Voice};
use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;

/// Maximum items requested per page for paginated provider endpoints.
pub const MAX_PAGE_SIZE: u16 = 100;
/// Default page size for ElevenLabs public voice library searches.
pub const DEFAULT_PUBLIC_PAGE_SIZE: u16 = 30;
/// Maximum number of pages fetched in a single ElevenLabs public discovery call.
pub const MAX_PUBLIC_PAGES_PER_CALL: usize = 10;
/// Maximum 0-indexed page number accepted for ElevenLabs public discovery (200 pages total).
pub const MAX_PUBLIC_PAGE_INDEX: u32 = 199;
/// Maximum unique voices returned in a single ElevenLabs public discovery call.
pub const MAX_PUBLIC_VOICES_PER_CALL: usize = 1_000;
/// Maximum pages walked for full paginated catalog discovery (e.g. Gemini `/v1beta/voices`).
pub const MAX_CATALOG_PAGES: usize = 200;
/// Maximum unique voices accepted for a full catalog response (matches `crate::import`).
pub const MAX_CATALOG_VOICES: usize = 10_000;
/// Strict byte cap per JSON discovery response (4 MiB).
pub const MAX_DISCOVERY_JSON_BYTES: usize = 4 * 1024 * 1024;
/// Strict byte cap for Compatible CSV catalog responses (4 MiB).
pub const MAX_DISCOVERY_CSV_BYTES: usize = 4 * 1024 * 1024;
/// Maximum byte length of a free-text discovery search term.
pub const MAX_QUERY_TEXT_BYTES: usize = 128;
/// Maximum byte length of a filter token (`gender`, `age`, `category`, `accent`, `use_case`, `sort`).
pub const MAX_FILTER_TOKEN_BYTES: usize = 64;
/// Maximum byte length of a pagination token or sort cursor returned by a server.
pub const MAX_PAGE_TOKEN_BYTES: usize = 2_048;
/// Maximum byte length of a Compatible custom relative voices path.
pub const MAX_CUSTOM_PATH_BYTES: usize = 256;
/// Maximum path segment count for a Compatible custom relative voices path.
pub const MAX_CUSTOM_PATH_SEGMENTS: usize = 12;
/// Maximum byte length of each segment in a Compatible custom relative voices path.
pub const MAX_CUSTOM_SEGMENT_BYTES: usize = 64;
/// Maximum BCP-47 language tags retained per discovered voice.
pub const MAX_LANGUAGES_PER_VOICE: usize = 64;
/// Maximum byte length of a sanitized HTTPS `preview_url`.
pub const MAX_PREVIEW_URL_BYTES: usize = 1_024;
/// Maximum consecutive empty pages allowed before aborting pagination as stalled.
pub const MAX_CONSECUTIVE_EMPTY_PAGES: usize = 2;

/// Explicit access classification for ElevenLabs public Voice Library entries.
///
/// Public discovery never calls account-mutating endpoints (such as `/v1/voices/add`)
/// and never grants local dispatch rights in `crate::store::Store`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PublicVoiceAccess {
    /// Read-only public listing. The user must explicitly add or enable the voice
    /// in ElevenLabs and re-sync their account catalog (`transport::probe`) before
    /// the voice can receive a local grant or be dispatched for synthesis.
    ReadOnlyRequiresAccountGrant,
}

/// Read-only metadata for one public ElevenLabs Voice Library entry.
///
/// Pricing/rate fields and creator account IDs (`public_owner_id`) are deliberately
/// omitted to uphold Noveloud 43 privacy and no-cost-estimate policies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicVoice {
    pub voice: Voice,
    pub category: String,
    pub accent: String,
    pub use_case: String,
    pub featured: bool,
    pub free_users_allowed: Option<bool>,
    pub access: PublicVoiceAccess,
}

impl PublicVoice {
    /// Public discovery entries never automatically grant local synthesis access.
    pub const fn grants_local_access(&self) -> bool {
        false
    }
}

/// Filter and pagination options for read-only ElevenLabs public Voice Library search
/// (`GET /v1/shared-voices`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ElevenLabsPublicQuery {
    /// 0-indexed starting page (`0..=MAX_PUBLIC_PAGE_INDEX`).
    pub page: u32,
    /// Items per page (`0` uses `DEFAULT_PUBLIC_PAGE_SIZE`; `1..=MAX_PAGE_SIZE`).
    pub page_size: u16,
    /// Maximum pages fetched in this call (`0` defaults to `1`; `1..=MAX_PUBLIC_PAGES_PER_CALL`).
    pub max_pages: usize,
    /// Maximum unique voices returned (`0` defaults to `MAX_PUBLIC_VOICES_PER_CALL`;
    /// `1..=MAX_PUBLIC_VOICES_PER_CALL`).
    pub max_voices: usize,
    pub search: Option<String>,
    pub language: Option<String>,
    pub locale: Option<String>,
    pub gender: Option<String>,
    pub age: Option<String>,
    pub accent: Option<String>,
    pub category: Option<String>,
    pub use_case: Option<String>,
    pub featured: Option<bool>,
    pub sort: Option<String>,
}

/// Paginated result of an explicit read-only ElevenLabs public Voice Library search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicVoicePage {
    pub voices: Vec<PublicVoice>,
    pub page: u32,
    pub pages_fetched: usize,
    pub next_page: Option<u32>,
    pub has_more: bool,
    pub truncated: bool,
    pub total_count: Option<u64>,
}

/// Reason why Gemini voice discovery fell back to built-in prebuilt presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GeminiFallbackReason {
    /// `GET /v1beta/voices` returned HTTP 404, 405, or 501 on page 1.
    EndpointUnavailable,
    /// `GET /v1beta/voices` returned HTTP 403 Permission Denied on page 1
    /// (with no invalid-API-key or quota-exhausted indicators).
    PermissionDenied,
    /// `GET /v1beta/voices` succeeded with HTTP 200 but returned zero valid voices.
    EmptyCatalog,
}

/// Provenance of a discovered Gemini voice catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GeminiVoiceSource {
    /// Discovered via paginated `GET /v1beta/voices` (optionally extended with
    /// missing built-in presets when `merge_presets` is enabled).
    Extended,
    /// Built-in 30-voice Gemini TTS preset catalog used as fallback.
    PresetFallback(GeminiFallbackReason),
}

/// Pagination and fallback options for Gemini `/v1beta/voices` catalog discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeminiDiscoveryOptions {
    /// Requested items per page (`0` defaults to `MAX_PAGE_SIZE`; `1..=MAX_PAGE_SIZE`).
    pub page_size: u16,
    /// Maximum pages fetched before aborting (`0` defaults to `MAX_CATALOG_PAGES`;
    /// `1..=MAX_CATALOG_PAGES`).
    pub max_pages: usize,
    /// Maximum unique voices accepted before aborting (`0` defaults to `MAX_CATALOG_VOICES`;
    /// `1..=MAX_CATALOG_VOICES`).
    pub max_voices: usize,
    /// When extended discovery succeeds, append any built-in prebuilt voices not
    /// already present in the extended response (default: `true`).
    pub merge_presets: bool,
}

impl Default for GeminiDiscoveryOptions {
    fn default() -> Self {
        Self {
            page_size: MAX_PAGE_SIZE,
            max_pages: MAX_CATALOG_PAGES,
            max_voices: MAX_CATALOG_VOICES,
            merge_presets: true,
        }
    }
}

/// Result of read-only Gemini `/v1beta/voices` discovery (with preset fallback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeminiVoiceCatalog {
    pub voices: Vec<Voice>,
    pub source: GeminiVoiceSource,
    pub pages_fetched: usize,
    pub extended_count: usize,
    pub preset_count: usize,
}

/// Combined Gemini model verification (`GET /v1beta/models`) and extended voice
/// discovery (`GET /v1beta/voices` with preset fallback).
#[derive(Debug, Clone)]
pub struct GeminiCatalogProbe {
    pub catalog: Catalog,
    pub source: GeminiVoiceSource,
    pub pages_fetched: usize,
    pub extended_count: usize,
    pub preset_count: usize,
}

/// Options for read-only self-hosted OpenAI-compatible voice catalog discovery.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompatibleDiscoveryOptions {
    /// Optional custom same-origin relative path (e.g. `"/api/voices"` or `"custom/voices"`).
    /// `None` or `Some("")` queries the default `audio/voices` path relative to `access.base`.
    /// Callers should `.trim()` UI inputs before setting this field; non-empty strings
    /// containing whitespace or unsafe characters are rejected before any network I/O.
    pub custom_voices_path: Option<String>,
    /// Maximum unique voices accepted (`0` defaults to `MAX_CATALOG_VOICES`;
    /// `1..=MAX_CATALOG_VOICES`).
    pub max_voices: usize,
}

/// Result of read-only Compatible voice catalog discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompatibleVoiceCatalog {
    pub voices: Vec<Voice>,
    /// Normalized relative path queried (never includes host, query, or secrets).
    pub endpoint_path: String,
    pub used_custom_path: bool,
    /// `false` only when default `audio/voices` returned 404, 405, or 501.
    pub endpoint_available: bool,
}

/// Combined Compatible model probe (`GET /models`) and voice discovery
/// (default `audio/voices` or validated custom same-origin relative path).
#[derive(Debug, Clone)]
pub struct CompatibleCatalogProbe {
    pub catalog: Catalog,
    pub endpoint_path: String,
    pub used_custom_path: bool,
    pub voices_endpoint_available: bool,
}

/// Explicitly search the read-only ElevenLabs public Voice Library (`GET /v1/shared-voices`).
///
/// Separate from account sync (`transport::probe`), never mutates the ElevenLabs account,
/// and returns [`PublicVoicePage`] whose entries do not grant local synthesis access.
pub fn discover_elevenlabs_public(
    access: &Access<'_>,
    query: &ElevenLabsPublicQuery,
    cancel: Option<&AtomicBool>,
) -> Result<PublicVoicePage, Failure> {
    super::elevenlabs::discover_public_voices(access, query, cancel)
}

/// Discover Gemini voices via paginated `GET /v1beta/voices`, falling back to the
/// built-in 30 prebuilt TTS voices when page 1 is unavailable, permission-denied, or empty.
///
/// Authentication failures (`401`, invalid API key), rate limits (`429`), quota exhaustion,
/// network/5xx errors, pagination loops, and page 2+ errors are returned as `Err` rather
/// than silently masked by presets.
pub fn discover_gemini_voices(
    access: &Access<'_>,
    options: &GeminiDiscoveryOptions,
    cancel: Option<&AtomicBool>,
) -> Result<GeminiVoiceCatalog, Failure> {
    super::gemini::discover_voices(access, options, cancel)
}

/// Verify Gemini credentials and TTS models (`GET /v1beta/models`), then run paginated
/// `GET /v1beta/voices` discovery with preset fallback.
pub fn probe_gemini_catalog(
    access: &Access<'_>,
    options: &GeminiDiscoveryOptions,
    cancel: Option<&AtomicBool>,
) -> Result<GeminiCatalogProbe, Failure> {
    super::gemini::probe_with_discovery(access, options, cancel)
}

/// Return the built-in 30 prebuilt Gemini TTS preset voices without network I/O.
pub fn gemini_prebuilt_voices() -> Vec<Voice> {
    super::gemini::prebuilt_voices()
}

/// Validate a user-supplied Compatible custom voice catalog path before persisting
/// or issuing any request.
pub fn validate_compatible_voices_path(raw: &str) -> Result<SafeRelativePath, Failure> {
    SafeRelativePath::parse(raw)
}

/// Discover voices from a self-hosted OpenAI-compatible server using either the default
/// `audio/voices` path or a strictly validated same-origin relative custom path.
pub fn discover_compatible_voices(
    access: &Access<'_>,
    options: &CompatibleDiscoveryOptions,
    cancel: Option<&AtomicBool>,
) -> Result<CompatibleVoiceCatalog, Failure> {
    super::compatible::discover_voices(access, options, cancel)
}

/// Probe a self-hosted OpenAI-compatible server for optional models (`GET /models`)
/// and voices (default `audio/voices` or a strictly validated same-origin relative path).
pub fn probe_compatible_catalog(
    access: &Access<'_>,
    options: &CompatibleDiscoveryOptions,
    cancel: Option<&AtomicBool>,
) -> Result<CompatibleCatalogProbe, Failure> {
    super::compatible::probe_with_options(access, options, cancel)
}
