//! Privacy-preserving text sanitization, filter validation, and limit checks
//! shared across read-only catalog discovery transports.

use super::{
    MAX_FILTER_TOKEN_BYTES, MAX_LANGUAGES_PER_VOICE, MAX_PAGE_TOKEN_BYTES, MAX_PREVIEW_URL_BYTES,
    MAX_QUERY_TEXT_BYTES,
};
use crate::{
    Failure,
    transport::http::{push_unique_lang, sanitize_preview_url},
};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
};

pub(in crate::transport) fn check_cancel(cancel: Option<&AtomicBool>) -> Result<(), Failure> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        Err(Failure::Cancelled)
    } else {
        Ok(())
    }
}

/// Collapse control characters and runs of whitespace into single ASCII spaces,
/// trim ends, and truncate cleanly on a UTF-8 boundary within `max_bytes`.
pub(in crate::transport) fn clean_text(raw: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    let mut prev_space = true;
    for ch in raw.chars() {
        let mapped = if ch.is_control() || ch.is_whitespace() {
            ' '
        } else {
            ch
        };
        if mapped == ' ' {
            if prev_space {
                continue;
            }
            if out.len() + 1 > max_bytes {
                break;
            }
            out.push(' ');
            prev_space = true;
        } else {
            let need = mapped.len_utf8();
            if out.len() + need > max_bytes {
                break;
            }
            out.push(mapped);
            prev_space = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Normalize documented provider gender values without guessing from voice names.
pub(in crate::transport) fn normalize_gender(raw: &str) -> String {
    let cleaned = clean_text(raw, MAX_FILTER_TOKEN_BYTES);
    match cleaned.to_ascii_lowercase().as_str() {
        "" | "unspecified" | "unknown" | "ssml_voice_gender_unspecified" => String::new(),
        "male" | "m" | "ssml_voice_gender_male" => "male".to_owned(),
        "female" | "f" | "ssml_voice_gender_female" => "female".to_owned(),
        "neutral" | "ssml_voice_gender_neutral" => "neutral".to_owned(),
        _ => cleaned,
    }
}

pub(in crate::transport) fn sanitize_preview(raw: Option<&str>) -> Option<String> {
    sanitize_preview_url(raw).filter(|url| url.len() <= MAX_PREVIEW_URL_BYTES)
}

pub(in crate::transport) fn push_bounded_lang(
    list: &mut Vec<String>,
    seen: &mut HashSet<String>,
    raw: &str,
) {
    if list.len() >= MAX_LANGUAGES_PER_VOICE {
        return;
    }
    push_unique_lang(list, seen, raw);
}

pub(in crate::transport) fn validate_search_query(
    raw: Option<&str>,
) -> Result<Option<String>, Failure> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    if raw.chars().any(char::is_control) {
        return Err(Failure::Unsupported);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_QUERY_TEXT_BYTES {
        return Err(Failure::Unsupported);
    }
    Ok(Some(trimmed.to_owned()))
}

pub(in crate::transport) fn validate_lang_filter(
    raw: Option<&str>,
) -> Result<Option<String>, Failure> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    if raw.chars().any(char::is_control) {
        return Err(Failure::Unsupported);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 40
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(Failure::Unsupported);
    }
    Ok(Some(trimmed.to_owned()))
}

pub(in crate::transport) fn validate_filter_token(
    raw: Option<&str>,
) -> Result<Option<String>, Failure> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    if raw.chars().any(char::is_control) {
        return Err(Failure::Unsupported);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_FILTER_TOKEN_BYTES
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' '))
    {
        return Err(Failure::Unsupported);
    }
    Ok(Some(trimmed.to_owned()))
}

pub(in crate::transport) fn parse_page_token(
    value: Option<&serde_json::Value>,
) -> Result<Option<String>, Failure> {
    let raw = match value {
        None | Some(serde_json::Value::Null) => return Ok(None),
        Some(serde_json::Value::String(s)) => s.as_str(),
        Some(_) => return Err(Failure::Uncertain),
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_PAGE_TOKEN_BYTES || trimmed.chars().any(char::is_control) {
        return Err(Failure::Uncertain);
    }
    Ok(Some(trimmed.to_owned()))
}
