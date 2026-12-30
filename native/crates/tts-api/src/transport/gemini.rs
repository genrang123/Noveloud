//! Google Gemini Speech Generation REST transport
//! (`GET /models` paginated, read-only `GET /v1beta/voices` discovery with preset fallback,
//! `POST /models/{model}:generateContent`).

use super::{
    discovery::{
        GeminiCatalogProbe, GeminiDiscoveryOptions, GeminiFallbackReason, GeminiVoiceCatalog,
        GeminiVoiceSource, MAX_CATALOG_PAGES, MAX_CATALOG_VOICES, MAX_CONSECUTIVE_EMPTY_PAGES,
        MAX_DISCOVERY_JSON_BYTES, MAX_FILTER_TOKEN_BYTES, MAX_PAGE_SIZE,
        sanitize::{
            check_cancel, clean_text, normalize_gender, parse_page_token, push_bounded_lang,
            sanitize_preview,
        },
    },
    http::{
        AuthKind, MAX_AUDIO_BYTES, MAX_ENVELOPE_BYTES, MAX_JSON_BYTES, MAX_PAGES, PROBE_TIMEOUT,
        SYNTH_TIMEOUT, Session, classify_http_error, clean_emotion, contains_any, media_type,
        parse_pcm_hz, push_unique, read_body, read_error_snippet, read_json, retry_after_secs,
        valid_id, validate_audio_bytes, validate_base,
    },
};
use crate::{Access, Audio, Catalog, Failure, Provider, Speech, Voice};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::atomic::AtomicBool};
use url::Url;

const PREBUILT_VOICES: &[(&str, &str)] = &[
    ("Zephyr", "Bright"),
    ("Puck", "Upbeat"),
    ("Charon", "Informative"),
    ("Kore", "Firm"),
    ("Fenrir", "Excitable"),
    ("Leda", "Youthful"),
    ("Orus", "Firm"),
    ("Aoede", "Breezy"),
    ("Callirrhoe", "Easy-going"),
    ("Autonoe", "Bright"),
    ("Enceladus", "Breathy"),
    ("Iapetus", "Clear"),
    ("Umbriel", "Easy-going"),
    ("Algieba", "Smooth"),
    ("Despina", "Smooth"),
    ("Erinome", "Clear"),
    ("Algenib", "Gravelly"),
    ("Rasalgethi", "Informative"),
    ("Laomedeia", "Upbeat"),
    ("Achernar", "Soft"),
    ("Alnilam", "Firm"),
    ("Schedar", "Even"),
    ("Gacrux", "Mature"),
    ("Pulcherrima", "Forward"),
    ("Achird", "Friendly"),
    ("Zubenelgenubi", "Casual"),
    ("Vindemiatrix", "Gentle"),
    ("Sadachbia", "Lively"),
    ("Sadaltager", "Knowledgeable"),
    ("Sulafat", "Warm"),
];

const LANGUAGES: &[&str] = &[
    "ar", "bn", "de", "en", "es", "fr", "hi", "id", "it", "ja", "ko", "mr", "nl", "pl", "pt", "ro",
    "ru", "ta", "te", "th", "tr", "uk", "vi", "zh",
];

pub(super) fn probe(access: &Access<'_>) -> Result<Catalog, Failure> {
    let session = Session::new(access, AuthKind::GoogleApiKey, PROBE_TIMEOUT)?;
    let models = fetch_models(&session, &["models"], None)?;
    Ok(Catalog {
        models,
        voices: prebuilt_voices(),
        verified: true,
    })
}

fn fetch_models(
    session: &Session,
    segments: &[&str],
    cancel: Option<&AtomicBool>,
) -> Result<Vec<String>, Failure> {
    let mut models = Vec::new();
    let mut seen_models = HashSet::new();
    let mut seen_raw = HashSet::new();
    let mut seen_tokens = HashSet::new();
    let mut page_token: Option<String> = None;
    let mut page = 0usize;

    loop {
        check_cancel(cancel)?;
        page += 1;
        if page > MAX_PAGES {
            return Err(Failure::Uncertain);
        }
        let mut query = vec![("pageSize", "100")];
        if let Some(ref token) = page_token {
            query.push(("pageToken", token.as_str()));
        }
        let url = session.url(segments, &query)?;
        let resp = session.get(url, "application/json", cancel)?;
        let value = read_json(
            resp,
            MAX_JSON_BYTES,
            Failure::Unsupported,
            Failure::Uncertain,
        )?;
        if !value.is_object() {
            return Err(Failure::Uncertain);
        }
        let items = value
            .get("models")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut raw_added = 0usize;
        for item in items {
            let raw_name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if raw_name.is_empty() {
                continue;
            }
            if seen_raw.insert(raw_name.to_owned()) {
                raw_added += 1;
            }
            if !supports_generate_content(item) {
                continue;
            }
            let id = strip_models_prefix(raw_name);
            if valid_id(id) && id.to_ascii_lowercase().contains("tts") {
                push_unique(&mut models, &mut seen_models, id);
            }
        }
        let next = value
            .get("nextPageToken")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        let Some(token) = next else {
            break;
        };
        if !seen_tokens.insert(token.clone()) {
            return Err(Failure::Uncertain);
        }
        if page > 1 && !items.is_empty() && raw_added == 0 {
            return Err(Failure::Uncertain);
        }
        page_token = Some(token);
    }

    Ok(models)
}

pub(super) fn discover_voices(
    access: &Access<'_>,
    options: &GeminiDiscoveryOptions,
    cancel: Option<&AtomicBool>,
) -> Result<GeminiVoiceCatalog, Failure> {
    check_cancel(cancel)?;
    if access.provider != Provider::Gemini {
        return Err(Failure::Unsupported);
    }
    let validated = validate_discovery_options(options)?;
    let base_url = validate_base(Provider::Gemini, access.base)?;
    let (_, voices_segments) = gemini_v1beta_segments(&base_url)?;
    let session = Session::new(access, AuthKind::GoogleApiKey, PROBE_TIMEOUT)?;
    discover_voices_with_session(&session, voices_segments, validated, cancel)
}

pub(super) fn probe_with_discovery(
    access: &Access<'_>,
    options: &GeminiDiscoveryOptions,
    cancel: Option<&AtomicBool>,
) -> Result<GeminiCatalogProbe, Failure> {
    check_cancel(cancel)?;
    if access.provider != Provider::Gemini {
        return Err(Failure::Unsupported);
    }
    let validated = validate_discovery_options(options)?;
    let base_url = validate_base(Provider::Gemini, access.base)?;
    let (models_segments, voices_segments) = gemini_v1beta_segments(&base_url)?;
    let session = Session::new(access, AuthKind::GoogleApiKey, PROBE_TIMEOUT)?;
    let models = fetch_models(&session, models_segments, cancel)?;
    let discovered = discover_voices_with_session(&session, voices_segments, validated, cancel)?;
    Ok(GeminiCatalogProbe {
        catalog: Catalog {
            models,
            voices: discovered.voices,
            verified: true,
        },
        source: discovered.source,
        pages_fetched: discovered.pages_fetched,
        extended_count: discovered.extended_count,
        preset_count: discovered.preset_count,
    })
}

struct ValidatedGeminiOptions {
    page_size: u16,
    max_pages: usize,
    max_voices: usize,
    merge_presets: bool,
}

fn validate_discovery_options(
    options: &GeminiDiscoveryOptions,
) -> Result<ValidatedGeminiOptions, Failure> {
    let page_size = if options.page_size == 0 {
        MAX_PAGE_SIZE
    } else if options.page_size <= MAX_PAGE_SIZE {
        options.page_size
    } else {
        return Err(Failure::Unsupported);
    };
    let max_pages = if options.max_pages == 0 {
        MAX_CATALOG_PAGES
    } else if options.max_pages <= MAX_CATALOG_PAGES {
        options.max_pages
    } else {
        return Err(Failure::Unsupported);
    };
    let max_voices = if options.max_voices == 0 {
        MAX_CATALOG_VOICES
    } else if options.max_voices <= MAX_CATALOG_VOICES {
        options.max_voices
    } else {
        return Err(Failure::Unsupported);
    };
    Ok(ValidatedGeminiOptions {
        page_size,
        max_pages,
        max_voices,
        merge_presets: options.merge_presets,
    })
}

fn gemini_v1beta_segments(
    base: &Url,
) -> Result<(&'static [&'static str], &'static [&'static str]), Failure> {
    match base.path().trim_end_matches('/') {
        "" => Ok((&["v1beta", "models"], &["v1beta", "voices"])),
        "/v1beta" => Ok((&["models"], &["voices"])),
        _ => Err(Failure::Unsupported),
    }
}

fn discover_voices_with_session(
    session: &Session,
    segments: &[&str],
    opts: ValidatedGeminiOptions,
    cancel: Option<&AtomicBool>,
) -> Result<GeminiVoiceCatalog, Failure> {
    let page_size_s = opts.page_size.to_string();
    let mut voices = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_ids_lower = HashSet::new();
    let mut seen_raw = HashSet::new();
    let mut seen_tokens = HashSet::new();
    let mut page_token: Option<String> = None;
    let mut page = 0usize;
    let mut consecutive_empty = 0usize;

    loop {
        check_cancel(cancel)?;
        page += 1;
        if page > opts.max_pages {
            return Err(Failure::Uncertain);
        }
        let mut query = vec![("pageSize", page_size_s.as_str())];
        if let Some(ref token) = page_token {
            query.push(("pageToken", token.as_str()));
        }
        let url = session.url(segments, &query)?;
        let resp = session.get(url, "application/json", cancel)?;
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let retry = retry_after_secs(resp.headers());
            let snippet = read_error_snippet(resp);
            if page == 1 {
                if matches!(status, 404 | 405 | 501) {
                    return Ok(preset_fallback_catalog(
                        GeminiFallbackReason::EndpointUnavailable,
                        page,
                        opts.max_voices,
                    ));
                }
                if status == 403 {
                    return match classify_gemini_voices_403(&snippet, retry) {
                        Ok(reason) => Ok(preset_fallback_catalog(reason, page, opts.max_voices)),
                        Err(err) => Err(err),
                    };
                }
            }
            let default_404 = if page == 1 {
                Failure::Unsupported
            } else {
                Failure::Uncertain
            };
            return Err(classify_http_error(status, retry, &snippet, default_404));
        }

        let bytes = read_body(resp, MAX_DISCOVERY_JSON_BYTES, Failure::Uncertain)?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Uncertain)?;
        if !value.is_object() {
            return Err(Failure::Uncertain);
        }
        let items: &[Value] = match value.get("voices") {
            None | Some(Value::Null) => &[],
            Some(Value::Array(arr)) => arr.as_slice(),
            Some(_) => return Err(Failure::Uncertain),
        };

        let mut raw_added = 0usize;
        for item in items {
            if let Some(raw_id) = extract_raw_voice_id(item)
                && seen_raw.insert(raw_id.to_owned())
            {
                raw_added += 1;
            }
            if let Some(voice) = parse_extended_voice(item) {
                if !seen_ids.insert(voice.id.clone()) {
                    continue;
                }
                if voices.len() >= opts.max_voices {
                    return Err(Failure::Uncertain);
                }
                seen_ids_lower.insert(voice.id.to_ascii_lowercase());
                voices.push(voice);
            }
        }

        let next = parse_page_token(
            value
                .get("nextPageToken")
                .or_else(|| value.get("next_page_token")),
        )?;
        let Some(token) = next else {
            break;
        };
        if !seen_tokens.insert(token.clone()) {
            return Err(Failure::Uncertain);
        }
        if items.is_empty() {
            consecutive_empty += 1;
            if consecutive_empty > MAX_CONSECUTIVE_EMPTY_PAGES {
                return Err(Failure::Uncertain);
            }
        } else {
            consecutive_empty = 0;
            if page > 1 && raw_added == 0 {
                return Err(Failure::Uncertain);
            }
        }
        page_token = Some(token);
    }

    let extended_count = voices.len();
    if extended_count == 0 {
        return Ok(preset_fallback_catalog(
            GeminiFallbackReason::EmptyCatalog,
            page,
            opts.max_voices,
        ));
    }

    let mut preset_count = 0usize;
    if opts.merge_presets {
        for preset in prebuilt_voices() {
            if voices.len() >= opts.max_voices {
                break;
            }
            if seen_ids_lower.insert(preset.id.to_ascii_lowercase()) {
                voices.push(preset);
                preset_count += 1;
            }
        }
    }

    Ok(GeminiVoiceCatalog {
        voices,
        source: GeminiVoiceSource::Extended,
        pages_fetched: page,
        extended_count,
        preset_count,
    })
}

fn preset_fallback_catalog(
    reason: GeminiFallbackReason,
    pages_fetched: usize,
    max_voices: usize,
) -> GeminiVoiceCatalog {
    let mut presets = prebuilt_voices();
    presets.truncate(max_voices);
    let preset_count = presets.len();
    GeminiVoiceCatalog {
        voices: presets,
        source: GeminiVoiceSource::PresetFallback(reason),
        pages_fetched,
        extended_count: 0,
        preset_count,
    }
}

fn classify_gemini_voices_403(snippet: &[u8], retry: u64) -> Result<GeminiFallbackReason, Failure> {
    if classify_http_error(403, retry, snippet, Failure::Unsupported) == Failure::Quota {
        return Err(Failure::Quota);
    }
    let text_head = &snippet[..snippet.len().min(4096)];
    let lower_text = String::from_utf8_lossy(text_head).to_ascii_lowercase();
    let key_needles = [
        "api_key_invalid",
        "invalid_api_key",
        "api_key_service_blocked",
        "api_key_expired",
        "unauthenticated",
        "api key not valid",
        "invalid api key",
        "api key expired",
    ];
    if contains_any(&lower_text, &key_needles) {
        return Err(Failure::Unauthorized);
    }
    Ok(GeminiFallbackReason::PermissionDenied)
}

fn strip_voices_prefix(name: &str) -> &str {
    name.strip_prefix("voices/").unwrap_or(name)
}

fn find_prebuilt(id: &str) -> Option<(&'static str, &'static str)> {
    PREBUILT_VOICES
        .iter()
        .copied()
        .find(|(name, _)| name.eq_ignore_ascii_case(id))
}

fn extract_raw_voice_id(item: &Value) -> Option<&str> {
    for key in ["id", "voiceId", "voice_id"] {
        if let Some(raw) = item
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(raw);
        }
    }
    item.get("name")
        .and_then(Value::as_str)
        .map(strip_voices_prefix)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_extended_voice(item: &Value) -> Option<Voice> {
    let id = extract_raw_voice_id(item)?;
    if !valid_id(id) {
        return None;
    }
    let prebuilt = find_prebuilt(id);
    let name = ["displayName", "display_name"]
        .into_iter()
        .find_map(|key| {
            item.get(key)
                .and_then(Value::as_str)
                .map(|s| clean_text(s, 256))
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            item.get("name")
                .and_then(Value::as_str)
                .map(strip_voices_prefix)
                .map(|s| clean_text(s, 256))
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| id.to_owned());

    let mut languages = Vec::new();
    let mut seen_langs = HashSet::new();
    for arr_key in ["languageCodes", "language_codes", "languages"] {
        if let Some(arr) = item.get(arr_key).and_then(Value::as_array) {
            for entry in arr {
                if let Some(code) = entry.as_str() {
                    push_bounded_lang(&mut languages, &mut seen_langs, code);
                }
            }
        }
    }
    for str_key in ["languageCode", "language_code", "language"] {
        if let Some(raw) = item.get(str_key).and_then(Value::as_str) {
            for part in raw.split([',', ';', '|']) {
                push_bounded_lang(&mut languages, &mut seen_langs, part);
            }
        }
    }
    if languages.is_empty() && prebuilt.is_some() {
        for &lang in LANGUAGES {
            push_bounded_lang(&mut languages, &mut seen_langs, lang);
        }
    }

    let gender = item
        .get("gender")
        .or_else(|| item.get("ssmlGender"))
        .or_else(|| item.get("ssml_gender"))
        .and_then(Value::as_str)
        .map(normalize_gender)
        .unwrap_or_default();
    let age = item
        .get("age")
        .and_then(Value::as_str)
        .map(|s| clean_text(s, MAX_FILTER_TOKEN_BYTES))
        .unwrap_or_default();
    let mut tone = item
        .get("description")
        .or_else(|| item.get("tone"))
        .or_else(|| item.get("style"))
        .and_then(Value::as_str)
        .map(|s| clean_text(s, 256))
        .unwrap_or_default();
    if tone.is_empty()
        && let Some((_, prebuilt_tone)) = prebuilt
    {
        tone = prebuilt_tone.to_owned();
    }
    let preview_url = sanitize_preview(
        item.get("previewUrl")
            .or_else(|| item.get("preview_url"))
            .or_else(|| item.get("sampleUrl"))
            .or_else(|| item.get("sample_url"))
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

pub(super) fn synthesize(
    access: &Access<'_>,
    speech: &Speech<'_>,
    cancel: &AtomicBool,
) -> Result<Audio, Failure> {
    let model = strip_models_prefix(access.model.trim());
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
    let session = Session::new(access, AuthKind::GoogleApiKey, SYNTH_TIMEOUT)?;
    let segment = format!("{model}:generateContent");
    let url = session.url(&["models", &segment], &[])?;
    let mut body = json!({
        "contents": [{
            "parts": [{ "text": speech.text }]
        }],
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "speechConfig": {
                "voiceConfig": {
                    "prebuiltVoiceConfig": {
                        "voiceName": voice
                    }
                }
            }
        }
    });
    if let Some(emotion) = clean_emotion(speech.emotion) {
        body["systemInstruction"] = json!({
            "parts": [{
                "text": format!("Read the user text verbatim in a {emotion} tone without adding or omitting words.")
            }]
        });
    }

    let resp = session.post_json(url, "application/json", &body, Some(cancel))?;
    let value = read_json(
        resp,
        MAX_ENVELOPE_BYTES,
        Failure::MissingModel,
        Failure::InvalidAudio,
    )?;
    extract_audio(&value)
}

fn extract_audio(value: &Value) -> Result<Audio, Failure> {
    if value
        .pointer("/promptFeedback/blockReason")
        .or_else(|| value.pointer("/prompt_feedback/block_reason"))
        .and_then(Value::as_str)
        .is_some_and(|r| !r.is_empty())
    {
        return Err(Failure::InvalidAudio);
    }
    let candidate = value
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .ok_or(Failure::InvalidAudio)?;
    if let Some(reason) = candidate
        .get("finishReason")
        .or_else(|| candidate.get("finish_reason"))
        .and_then(Value::as_str)
        && !reason.is_empty()
        && !reason.eq_ignore_ascii_case("STOP")
    {
        return Err(if reason.eq_ignore_ascii_case("MAX_TOKENS") {
            Failure::TooLong
        } else {
            Failure::InvalidAudio
        });
    }
    let parts = candidate
        .pointer("/content/parts")
        .and_then(Value::as_array)
        .ok_or(Failure::InvalidAudio)?;

    let mut bytes = Vec::new();
    let mut pcm_hz: Option<u32> = None;
    for part in parts {
        let Some(inline) = part.get("inlineData").or_else(|| part.get("inline_data")) else {
            continue;
        };
        let mime = inline
            .get("mimeType")
            .or_else(|| inline.get("mime_type"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if !media_type(mime).starts_with("audio/") {
            return Err(Failure::InvalidAudio);
        }
        let part_pcm = parse_pcm_hz(mime, 24_000)?;
        if bytes.is_empty() {
            pcm_hz = part_pcm;
        } else if pcm_hz != part_pcm {
            return Err(Failure::InvalidAudio);
        }
        let data = inline
            .get("data")
            .and_then(Value::as_str)
            .ok_or(Failure::InvalidAudio)?;
        let decoded = decode_base64(data)?;
        if bytes.len().saturating_add(decoded.len()) > MAX_AUDIO_BYTES {
            return Err(Failure::InvalidAudio);
        }
        if bytes.is_empty() {
            bytes = decoded;
        } else {
            bytes.extend_from_slice(&decoded);
        }
    }
    validate_audio_bytes(&bytes, pcm_hz)?;
    Ok(Audio { bytes, pcm_hz })
}

fn decode_base64(raw: &str) -> Result<Vec<u8>, Failure> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Failure::InvalidAudio);
    }
    if trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
        let compact: Vec<u8> = trimmed
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        STANDARD.decode(compact).map_err(|_| Failure::InvalidAudio)
    } else {
        STANDARD.decode(trimmed).map_err(|_| Failure::InvalidAudio)
    }
}

fn strip_models_prefix(name: &str) -> &str {
    name.strip_prefix("models/").unwrap_or(name)
}

fn supports_generate_content(item: &Value) -> bool {
    let Some(methods) = item
        .get("supportedGenerationMethods")
        .and_then(Value::as_array)
    else {
        return true;
    };
    methods
        .iter()
        .any(|m| m.as_str() == Some("generateContent"))
}

pub(super) fn prebuilt_voices() -> Vec<Voice> {
    let languages: Vec<String> = LANGUAGES.iter().map(|s| (*s).to_owned()).collect();
    PREBUILT_VOICES
        .iter()
        .map(|(name, tone)| Voice {
            id: (*name).to_owned(),
            name: (*name).to_owned(),
            languages: languages.clone(),
            gender: String::new(),
            age: String::new(),
            tone: (*tone).to_owned(),
            preview_url: None,
        })
        .collect()
}

#[test]
fn extract_audio_joins_mixed_inline_parts_at_the_same_rate() {
    let response = |rate| {
        json!({"candidates": [{"content": {"parts": [
            {"text": "ignored"},
            {"inline_data": {"mime_type": "audio/L16;rate=16000", "data": " AQ\n== "}},
            {"inlineData": {"mimeType": format!("audio/L16;rate={rate}"), "data": "AgME"}}
        ]}}]})
    };
    let audio = extract_audio(&response(16_000)).unwrap();
    assert_eq!(audio.bytes, [1, 2, 3, 4]);
    assert_eq!(audio.pcm_hz, Some(16_000));
    assert_eq!(
        extract_audio(&response(24_000)).unwrap_err(),
        Failure::InvalidAudio
    );
}
