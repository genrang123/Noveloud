//! Self-hosted OpenAI-compatible TTS transport
//! (`GET /models`, `GET /audio/voices` or validated same-origin relative path,
//! `POST /audio/speech`).

use super::{
    discovery::{
        CompatibleCatalogProbe, CompatibleDiscoveryOptions, CompatibleVoiceCatalog,
        MAX_CATALOG_VOICES, MAX_DISCOVERY_CSV_BYTES, MAX_DISCOVERY_JSON_BYTES,
        MAX_FILTER_TOKEN_BYTES, SafeRelativePath,
        sanitize::{
            check_cancel, clean_text, normalize_gender, push_bounded_lang, sanitize_preview,
        },
    },
    http::{
        AuthKind, MAX_JSON_BYTES, PROBE_TIMEOUT, SYNTH_TIMEOUT, Session, classify_http_error,
        media_type, push_unique, read_binary_audio, read_body, read_error_snippet,
        retry_after_secs, valid_id, validate_base,
    },
};
use crate::{Access, Audio, Catalog, Failure, Provider, Speech, Voice};
use reqwest::header::CONTENT_TYPE;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::atomic::AtomicBool};
use url::Url;

pub(super) fn probe(access: &Access<'_>) -> Result<Catalog, Failure> {
    let session = Session::new(access, AuthKind::BearerOptional, PROBE_TIMEOUT)?;
    let mut verified = false;
    let models = match probe_optional_json(&session, &["models"], None)? {
        Some(value) => {
            verified = true;
            parse_models(&value)
        }
        None => Vec::new(),
    };
    let voices = match probe_optional_json(&session, &["audio", "voices"], None)? {
        Some(value) => {
            verified = true;
            parse_voices(&value)
        }
        None => Vec::new(),
    };
    Ok(Catalog {
        models,
        voices,
        verified,
    })
}

pub(super) fn discover_voices(
    access: &Access<'_>,
    options: &CompatibleDiscoveryOptions,
    cancel: Option<&AtomicBool>,
) -> Result<CompatibleVoiceCatalog, Failure> {
    check_cancel(cancel)?;
    if access.provider != Provider::Compatible {
        return Err(Failure::Unsupported);
    }
    let (path, used_custom_path, max_voices) = validate_discovery_options(options)?;
    let base_url = validate_base(Provider::Compatible, access.base)?;
    let session = Session::new(access, AuthKind::BearerOptional, PROBE_TIMEOUT)?;
    discover_voices_with_session(
        &session,
        &base_url,
        &path,
        used_custom_path,
        max_voices,
        cancel,
    )
}

pub(super) fn probe_with_options(
    access: &Access<'_>,
    options: &CompatibleDiscoveryOptions,
    cancel: Option<&AtomicBool>,
) -> Result<CompatibleCatalogProbe, Failure> {
    check_cancel(cancel)?;
    if access.provider != Provider::Compatible {
        return Err(Failure::Unsupported);
    }
    let (path, used_custom_path, max_voices) = validate_discovery_options(options)?;
    let base_url = validate_base(Provider::Compatible, access.base)?;
    let session = Session::new(access, AuthKind::BearerOptional, PROBE_TIMEOUT)?;
    let mut verified = false;
    let models = match probe_optional_json(&session, &["models"], cancel)? {
        Some(value) => {
            verified = true;
            parse_models(&value)
        }
        None => Vec::new(),
    };
    let discovered = discover_voices_with_session(
        &session,
        &base_url,
        &path,
        used_custom_path,
        max_voices,
        cancel,
    )?;
    if discovered.endpoint_available {
        verified = true;
    }
    Ok(CompatibleCatalogProbe {
        catalog: Catalog {
            models,
            voices: discovered.voices,
            verified,
        },
        endpoint_path: discovered.endpoint_path,
        used_custom_path: discovered.used_custom_path,
        voices_endpoint_available: discovered.endpoint_available,
    })
}

fn validate_discovery_options(
    options: &CompatibleDiscoveryOptions,
) -> Result<(SafeRelativePath, bool, usize), Failure> {
    let max_voices = if options.max_voices == 0 {
        MAX_CATALOG_VOICES
    } else if options.max_voices <= MAX_CATALOG_VOICES {
        options.max_voices
    } else {
        return Err(Failure::Unsupported);
    };
    match options.custom_voices_path.as_deref() {
        None | Some("") => Ok((
            SafeRelativePath::default_compatible_voices(),
            false,
            max_voices,
        )),
        Some(raw) => Ok((SafeRelativePath::parse(raw)?, true, max_voices)),
    }
}

fn discover_voices_with_session(
    session: &Session,
    base_url: &Url,
    path: &SafeRelativePath,
    used_custom_path: bool,
    max_voices: usize,
    cancel: Option<&AtomicBool>,
) -> Result<CompatibleVoiceCatalog, Failure> {
    check_cancel(cancel)?;
    let url = path.resolve(base_url)?;
    let resp = session.get(url, "application/json, text/csv;q=0.5", cancel)?;
    let status = resp.status().as_u16();
    if matches!(status, 404 | 405 | 501) {
        if used_custom_path {
            return Err(Failure::Unsupported);
        }
        return Ok(CompatibleVoiceCatalog {
            voices: Vec::new(),
            endpoint_path: path.as_str().to_owned(),
            used_custom_path: false,
            endpoint_available: false,
        });
    }
    if !resp.status().is_success() {
        let retry = retry_after_secs(resp.headers());
        let snippet = read_error_snippet(resp);
        return Err(classify_http_error(
            status,
            retry,
            &snippet,
            Failure::Unsupported,
        ));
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
        "text/html" | "application/xhtml+xml" | "application/xml" | "text/xml"
    ) {
        return Err(Failure::Uncertain);
    }

    let is_csv = matches!(media.as_str(), "text/csv" | "application/csv")
        || (media == "text/plain" && path.as_str().to_ascii_lowercase().ends_with(".csv"));
    let voices = if is_csv {
        let bytes = read_body(resp, MAX_DISCOVERY_CSV_BYTES, Failure::Uncertain, cancel)?;
        parse_compatible_csv(&bytes, max_voices)?
    } else {
        let bytes = read_body(resp, MAX_DISCOVERY_JSON_BYTES, Failure::Uncertain, cancel)?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Uncertain)?;
        parse_discovery_voices_json(&value, max_voices)?
    };

    Ok(CompatibleVoiceCatalog {
        voices,
        endpoint_path: path.as_str().to_owned(),
        used_custom_path,
        endpoint_available: true,
    })
}

pub(super) fn synthesize(
    access: &Access<'_>,
    speech: &Speech<'_>,
    cancel: &AtomicBool,
) -> Result<Audio, Failure> {
    let model = access.model.trim();
    if !valid_id(model) {
        return Err(Failure::MissingModel);
    }
    let voice = speech.voice.trim();
    if !valid_id(voice) {
        return Err(Failure::MissingVoice);
    }
    if speech.text.trim().is_empty() {
        return Err(Failure::Unsupported);
    }
    let session = Session::new(access, AuthKind::BearerOptional, SYNTH_TIMEOUT)?;
    let url = session.url(&["audio", "speech"], &[])?;
    let body = json!({
        "model": model,
        "input": speech.text,
        "voice": voice,
        "response_format": "wav",
    });
    let resp = session.post_json(url, "audio/wav, audio/*;q=0.9", &body, Some(cancel))?;
    read_binary_audio(resp, cancel, Failure::MissingModel, 24_000)
}

fn probe_optional_json(
    session: &Session,
    segments: &[&str],
    cancel: Option<&AtomicBool>,
) -> Result<Option<Value>, Failure> {
    check_cancel(cancel)?;
    let url = session.url(segments, &[])?;
    let resp = session.get(url, "application/json", cancel)?;
    let status = resp.status().as_u16();
    if matches!(status, 404 | 405 | 501) {
        return Ok(None);
    }
    if !resp.status().is_success() {
        let retry = retry_after_secs(resp.headers());
        let snippet = read_error_snippet(resp);
        return Err(classify_http_error(
            status,
            retry,
            &snippet,
            Failure::Unsupported,
        ));
    }
    let bytes = read_body(resp, MAX_JSON_BYTES, Failure::Uncertain, cancel)?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Uncertain)?;
    Ok(Some(value))
}

fn parse_models(value: &Value) -> Vec<String> {
    let items = value
        .get("data")
        .or_else(|| value.get("models"))
        .and_then(Value::as_array)
        .or_else(|| value.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let id = match item {
            Value::String(s) => s.trim(),
            Value::Object(_) => item
                .get("id")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim(),
            _ => "",
        };
        if valid_id(id) {
            push_unique(&mut models, &mut seen, id);
        }
    }
    models
}

fn parse_voices(value: &Value) -> Vec<Voice> {
    let items = value
        .get("voices")
        .or_else(|| value.get("data"))
        .or_else(|| value.get("items"))
        .and_then(Value::as_array)
        .or_else(|| value.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut voices = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        if let Some(voice) = parse_voice_item(item)
            && seen.insert(voice.id.clone())
        {
            voices.push(voice);
        }
    }
    voices
}

fn parse_discovery_voices_json(value: &Value, max_voices: usize) -> Result<Vec<Voice>, Failure> {
    let items = match value {
        Value::Array(arr) => arr.as_slice(),
        Value::Object(map) => map
            .get("voices")
            .or_else(|| map.get("data"))
            .or_else(|| map.get("items"))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .ok_or(Failure::Uncertain)?,
        _ => return Err(Failure::Uncertain),
    };
    let max_items = max_voices.saturating_mul(4).max(MAX_CATALOG_VOICES);
    if items.len() > max_items {
        return Err(Failure::Uncertain);
    }
    let mut voices = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        if let Some(voice) = parse_voice_item(item) {
            if !seen.insert(voice.id.clone()) {
                continue;
            }
            if voices.len() >= max_voices {
                return Err(Failure::Uncertain);
            }
            voices.push(voice);
        }
    }
    Ok(voices)
}

fn parse_compatible_csv(bytes: &[u8], max_voices: usize) -> Result<Vec<Voice>, Failure> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(false)
        .trim(csv::Trim::All)
        .from_reader(bytes);
    let headers = reader.headers().map_err(|_| Failure::Uncertain)?.clone();
    if headers.is_empty() || headers.len() > 32 {
        return Err(Failure::Uncertain);
    }

    let mut id_col = None;
    let mut name_col = None;
    let mut lang_cols = Vec::new();
    let mut gender_col = None;
    let mut age_col = None;
    let mut tone_col = None;

    for (idx, raw) in headers.iter().enumerate() {
        let norm = raw.trim().to_ascii_lowercase().replace([' ', '-'], "_");
        if matches!(
            norm.as_str(),
            "api_key"
                | "apikey"
                | "key"
                | "token"
                | "secret"
                | "password"
                | "authorization"
                | "header"
                | "headers"
                | "proxy"
                | "endpoint"
                | "base_url"
                | "url"
                | "preview_url"
        ) {
            return Err(Failure::Uncertain);
        }
        match norm.as_str() {
            "id" | "voice_id" | "voice" if id_col.is_none() => id_col = Some(idx),
            "name" | "voice_name" | "display_name" if name_col.is_none() => name_col = Some(idx),
            "language" | "languages" | "locale" | "language_code" | "language_codes" => {
                lang_cols.push(idx);
            }
            "gender" if gender_col.is_none() => gender_col = Some(idx),
            "age" if age_col.is_none() => age_col = Some(idx),
            "tone" | "description" if tone_col.is_none() => tone_col = Some(idx),
            _ => {}
        }
    }
    let id_col = id_col.ok_or(Failure::Uncertain)?;
    let max_rows = max_voices.saturating_mul(4).max(MAX_CATALOG_VOICES);
    let mut voices = Vec::new();
    let mut seen = HashSet::new();

    for (row_idx, row) in reader.records().enumerate() {
        if row_idx >= max_rows {
            return Err(Failure::Uncertain);
        }
        let record = row.map_err(|_| Failure::Uncertain)?;
        let id = record.get(id_col).unwrap_or("").trim();
        if !valid_id(id) || !seen.insert(id.to_owned()) {
            continue;
        }
        if voices.len() >= max_voices {
            return Err(Failure::Uncertain);
        }
        let name = name_col
            .and_then(|i| record.get(i))
            .map(|s| clean_text(s, 256))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| id.to_owned());
        let mut languages = Vec::new();
        let mut seen_langs = HashSet::new();
        for &col in &lang_cols {
            if let Some(raw_lang) = record.get(col) {
                for part in raw_lang.split([',', ';', '|']) {
                    push_bounded_lang(&mut languages, &mut seen_langs, part);
                }
            }
        }
        let gender = gender_col
            .and_then(|i| record.get(i))
            .map(normalize_gender)
            .unwrap_or_default();
        let age = age_col
            .and_then(|i| record.get(i))
            .map(|s| clean_text(s, MAX_FILTER_TOKEN_BYTES))
            .unwrap_or_default();
        let tone = tone_col
            .and_then(|i| record.get(i))
            .map(|s| clean_text(s, 256))
            .unwrap_or_default();
        voices.push(Voice {
            id: id.to_owned(),
            name,
            languages,
            gender,
            age,
            tone,
            preview_url: None,
        });
    }
    Ok(voices)
}

fn parse_voice_item(item: &Value) -> Option<Voice> {
    match item {
        Value::String(raw) => {
            let id = raw.trim();
            if !valid_id(id) {
                return None;
            }
            Some(Voice {
                id: id.to_owned(),
                name: id.to_owned(),
                languages: Vec::new(),
                gender: String::new(),
                age: String::new(),
                tone: String::new(),
                preview_url: None,
            })
        }
        Value::Object(_) => {
            let id = item
                .get("id")
                .or_else(|| item.get("voice_id"))
                .or_else(|| item.get("voice"))
                .and_then(Value::as_str)?
                .trim();
            if !valid_id(id) {
                return None;
            }
            let name = item
                .get("name")
                .or_else(|| item.get("voice_name"))
                .or_else(|| item.get("display_name"))
                .or_else(|| item.get("displayName"))
                .and_then(Value::as_str)
                .map(|s| clean_text(s, 256))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| id.to_owned());
            let mut languages = Vec::new();
            let mut seen_langs = HashSet::new();
            for arr_key in ["languages", "language_codes", "languageCodes"] {
                if let Some(arr) = item.get(arr_key).and_then(Value::as_array) {
                    for v in arr {
                        if let Some(s) = v.as_str() {
                            push_bounded_lang(&mut languages, &mut seen_langs, s);
                        }
                    }
                }
            }
            for str_key in ["language", "locale"] {
                if let Some(lang) = item.get(str_key).and_then(Value::as_str) {
                    for part in lang.split([',', ';', '|']) {
                        push_bounded_lang(&mut languages, &mut seen_langs, part);
                    }
                }
            }
            let gender = normalize_gender(&opt_str(item, "gender"));
            let age = clean_text(&opt_str(item, "age"), MAX_FILTER_TOKEN_BYTES);
            let tone = {
                let t = opt_str(item, "tone");
                let raw = if t.is_empty() {
                    opt_str(item, "description")
                } else {
                    t
                };
                clean_text(&raw, 256)
            };
            let preview_url = sanitize_preview(
                item.get("preview_url")
                    .or_else(|| item.get("previewUrl"))
                    .and_then(Value::as_str),
            );
            Some(Voice {
                id: id.to_owned(),
                name,
                languages,
                gender,
                age,
                tone,
                preview_url,
            })
        }
        _ => None,
    }
}

fn opt_str(item: &Value, key: &str) -> String {
    item.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned()
}
