//! Strict same-origin relative path validation and resolution for
//! self-hosted OpenAI-compatible voice catalog endpoints.

use super::{MAX_CUSTOM_PATH_BYTES, MAX_CUSTOM_PATH_SEGMENTS, MAX_CUSTOM_SEGMENT_BYTES};
use crate::Failure;
use url::Url;

/// Validated, normalized same-origin relative endpoint path for a self-hosted
/// OpenAI-compatible TTS server.
///
/// Paths starting with a single `/` resolve from the base URL's origin root
/// (e.g. `"/api/voices"` on `"https://host/v1"` -> `"https://host/api/voices"`).
/// Paths without a leading `/` resolve relative to the base URL's path
/// (e.g. `"audio/voices"` on `"https://host/v1"` -> `"https://host/v1/audio/voices"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeRelativePath {
    origin_relative: bool,
    segments: Vec<String>,
    normalized: String,
}

impl SafeRelativePath {
    /// Validate a user-supplied custom relative path.
    ///
    /// Rejects schemes, hosts, protocol-relative prefixes (`//`), userinfo (`@`),
    /// query strings (`?`), fragments (`#`), percent encodings (`%`), backslashes (`\`),
    /// colons (`:`), whitespace, control characters, dot/traversal segments,
    /// hidden leading-dot segments, and excessive length or depth.
    pub fn parse(raw: &str) -> Result<Self, Failure> {
        if raw.is_empty() || raw.len() > MAX_CUSTOM_PATH_BYTES {
            return Err(Failure::Unsupported);
        }
        if raw.chars().any(|c| {
            c.is_whitespace() || c.is_control() || matches!(c, '\\' | '?' | '#' | '@' | '%' | ':')
        }) {
            return Err(Failure::Unsupported);
        }
        if raw.contains("//") {
            return Err(Failure::Unsupported);
        }

        let origin_relative = raw.starts_with('/');
        let stripped = raw.strip_prefix('/').unwrap_or(raw);
        let stripped = stripped.strip_suffix('/').unwrap_or(stripped);
        if stripped.is_empty() {
            return Err(Failure::Unsupported);
        }

        let mut segments = Vec::new();
        for seg in stripped.split('/') {
            if seg.is_empty()
                || seg.len() > MAX_CUSTOM_SEGMENT_BYTES
                || seg.starts_with('.')
                || seg.ends_with('.')
                || seg.contains("..")
                || !seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            {
                return Err(Failure::Unsupported);
            }
            if segments.len() >= MAX_CUSTOM_PATH_SEGMENTS {
                return Err(Failure::Unsupported);
            }
            segments.push(seg.to_owned());
        }

        let normalized = if origin_relative {
            format!("/{}", segments.join("/"))
        } else {
            segments.join("/")
        };

        Ok(Self {
            origin_relative,
            segments,
            normalized,
        })
    }

    pub(in crate::transport) fn default_compatible_voices() -> Self {
        Self {
            origin_relative: false,
            segments: vec!["audio".to_owned(), "voices".to_owned()],
            normalized: "audio/voices".to_owned(),
        }
    }

    /// Normalized relative path string (safe to store or display).
    pub fn as_str(&self) -> &str {
        &self.normalized
    }

    /// Whether the path resolves from the origin root (`/path`) rather than the base path.
    pub fn is_origin_relative(&self) -> bool {
        self.origin_relative
    }

    /// Validated path segments.
    pub fn segments(&self) -> &[String] {
        &self.segments
    }

    /// Resolve against an already-validated base URL and re-verify exact same-origin invariants.
    pub(in crate::transport) fn resolve(&self, base: &Url) -> Result<Url, Failure> {
        let mut url = base.clone();
        url.set_query(None);
        url.set_fragment(None);
        {
            let mut path = url.path_segments_mut().map_err(|_| Failure::Unsupported)?;
            if self.origin_relative {
                path.clear();
            } else {
                path.pop_if_empty();
            }
            path.extend(self.segments.iter().map(String::as_str));
        }
        if url.origin() != base.origin()
            || url.scheme() != base.scheme()
            || url.host_str() != base.host_str()
            || url.port_or_known_default() != base.port_or_known_default()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Failure::Unsupported);
        }
        Ok(url)
    }
}
