//! MiniMax HTTP T2A transport (`POST /v1/get_voice`, `POST /v1/t2a_v2`).

use super::http::{
    AuthKind, MAX_AUDIO_BYTES, MAX_ENVELOPE_BYTES, MAX_JSON_BYTES, PROBE_TIMEOUT, Response,
    SYNTH_TIMEOUT, Session, classify_http_error, clean_emotion, contains_any, decode_hex,
    media_type, primary_lang, push_unique_lang, read_body, read_error_snippet, retry_after_secs,
    sanitize_preview_url, valid_id, validate_audio_bytes,
};
use crate::{Access, Audio, Catalog, Failure, Speech, Voice};
use reqwest::header::CONTENT_TYPE;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{BufRead, BufReader, ErrorKind, Read},
    sync::atomic::{AtomicBool, Ordering},
};

const MODELS: &[&str] = &[
    "speech-2.8-hd",
    "speech-2.8-turbo",
    "speech-2.6-hd",
    "speech-2.6-turbo",
    "speech-02-hd",
    "speech-02-turbo",
];

pub(super) fn probe(access: &Access<'_>) -> Result<Catalog, Failure> {
    let session = Session::new(access, AuthKind::BearerRequired, PROBE_TIMEOUT)?;
    let url = session.url(&["v1", "get_voice"], &[])?;
    let resp = session.post_json(url, "application/json", &json!({"voice_type": "all"}), None)?;
    let retry = retry_after_secs(resp.headers());
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let snippet = read_error_snippet(resp);
        return Err(classify_http_error(
            status,
            retry,
            &snippet,
            Failure::Unsupported,
        ));
    }
    let bytes = read_body(resp, MAX_JSON_BYTES, Failure::Uncertain)?;
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Uncertain)?;
    check_base_resp(&body, retry)?;

    let mut voices = Vec::new();
    let mut seen = HashSet::new();
    for key in [
        "system_voice",
        "voice_cloning",
        "voice_generation",
        "voices",
    ] {
        if let Some(items) = body.get(key).and_then(Value::as_array) {
            for item in items {
                if let Some(voice) = parse_voice(item)
                    && seen.insert(voice.id.clone())
                {
                    voices.push(voice);
                }
            }
        }
    }

    Ok(Catalog {
        models: MODELS.iter().map(|m| (*m).to_owned()).collect(),
        voices,
        verified: true,
    })
}

pub(super) fn synthesize(
    access: &Access<'_>,
    speech: &Speech<'_>,
    cancel: &AtomicBool,
) -> Result<Audio, Failure> {
    let voice = speech.voice.trim();
    if !valid_id(voice) {
        return Err(Failure::MissingVoice);
    }
    let model = access.model.trim();
    if !valid_id(model) {
        return Err(Failure::MissingModel);
    }
    if speech.text.trim().is_empty() {
        return Err(Failure::Unsupported);
    }
    let session = Session::new(access, AuthKind::BearerRequired, SYNTH_TIMEOUT)?;
    let url = session.url(&["v1", "t2a_v2"], &[])?;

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
        "stream": false,
        "output_format": "hex",
        "voice_setting": voice_setting,
        "audio_setting": {
            "sample_rate": 32000,
            "bitrate": 128000,
            "format": "wav",
            "channel": 1,
        }
    });
    if let Some(boost) = language_boost(speech.language) {
        body["language_boost"] = Value::String(boost.to_owned());
    }

    let resp = session.post_json(
        url,
        "application/json, text/event-stream;q=0.8",
        &body,
        Some(cancel),
    )?;
    let retry = retry_after_secs(resp.headers());
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let snippet = read_error_snippet(resp);
        return Err(classify_http_error(
            status,
            retry,
            &snippet,
            Failure::MissingModel,
        ));
    }

    let is_sse = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| media_type(ct) == "text/event-stream");
    if is_sse {
        return read_sse_audio(resp, retry, cancel);
    }

    let raw = read_body(resp, MAX_ENVELOPE_BYTES, Failure::InvalidAudio)?;
    let envelope: Value = serde_json::from_slice(&raw).map_err(|_| Failure::InvalidAudio)?;
    // The Value owns the hex string, so release the response before allocating audio.
    drop(raw);
    check_base_resp(&envelope, retry)?;
    if let Some(status) = envelope.pointer("/data/status").and_then(Value::as_i64)
        && status != 2
    {
        return Err(Failure::InvalidAudio);
    }
    let hex = envelope
        .pointer("/data/audio")
        .and_then(Value::as_str)
        .ok_or(Failure::InvalidAudio)?;
    let bytes = decode_hex(hex)?;
    if bytes.len() > MAX_AUDIO_BYTES {
        return Err(Failure::InvalidAudio);
    }
    let pcm_hz = extract_pcm_hz(&envelope);
    validate_audio_bytes(&bytes, pcm_hz)?;
    Ok(Audio { bytes, pcm_hz })
}

fn read_sse_audio(resp: Response<'_>, retry: u64, cancel: &AtomicBool) -> Result<Audio, Failure> {
    let mut reader = BufReader::new(resp);
    let mut line = Vec::new();
    let mut total_read = 0usize;
    let mut audio = Vec::new();
    let mut pcm_hz = None;
    let mut finished = false;

    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(Failure::Cancelled);
        }
        line.clear();
        let n = match (&mut reader)
            .take(MAX_ENVELOPE_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => {
                return Err(if cancel.load(Ordering::Acquire) {
                    Failure::Cancelled
                } else {
                    Failure::Uncertain
                });
            }
        };
        if n == 0 {
            break;
        }
        total_read = total_read.saturating_add(n);
        if total_read > MAX_ENVELOPE_BYTES {
            return Err(Failure::InvalidAudio);
        }
        let Some(data) = line.strip_prefix(b"data:").map(<[u8]>::trim_ascii) else {
            continue;
        };
        if data.is_empty() || data == b"[DONE]" {
            continue;
        }
        let chunk: Value = serde_json::from_slice(data).map_err(|_| Failure::InvalidAudio)?;
        check_base_resp(&chunk, retry)?;
        if pcm_hz.is_none() {
            pcm_hz = extract_pcm_hz(&chunk);
        }
        let status = chunk.pointer("/data/status").and_then(Value::as_i64);
        if let Some(hex) = chunk.pointer("/data/audio").and_then(Value::as_str)
            && !hex.trim().is_empty()
        {
            let decoded = decode_hex(hex)?;
            if audio.len().saturating_add(decoded.len()) > MAX_AUDIO_BYTES {
                return Err(Failure::InvalidAudio);
            }
            audio.extend_from_slice(&decoded);
        }
        if status == Some(2) {
            finished = true;
        }
    }

    if !finished {
        return Err(Failure::Uncertain);
    }
    validate_audio_bytes(&audio, pcm_hz)?;
    Ok(Audio {
        bytes: audio,
        pcm_hz,
    })
}

fn extract_pcm_hz(envelope: &Value) -> Option<u32> {
    let format = envelope
        .pointer("/extra_info/audio_format")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !format.eq_ignore_ascii_case("pcm") {
        return None;
    }
    let hz = envelope
        .pointer("/extra_info/audio_sample_rate")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|rate| (8_000..=192_000).contains(rate))
        .unwrap_or(32_000);
    Some(hz)
}

fn check_base_resp(body: &Value, retry_after: u64) -> Result<(), Failure> {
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
    Err(match code {
        1004 | 2049 => Failure::Unauthorized,
        1008 => Failure::Quota,
        1002 | 2045 => Failure::RateLimited(retry_after),
        1039 => Failure::TooLong,
        1026 | 1027 => Failure::InvalidAudio,
        2013 => {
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
            } else if contains_any(&msg, &["rate", "rpm", "tpm", "too many"]) {
                Failure::RateLimited(retry_after)
            } else if contains_any(&msg, &["auth", "api key", "token", "unauthorized"]) {
                Failure::Unauthorized
            } else if msg.contains("voice") {
                Failure::MissingVoice
            } else if msg.contains("model") {
                Failure::MissingModel
            } else if contains_any(&msg, &["too long", "length"]) {
                Failure::TooLong
            } else {
                Failure::Uncertain
            }
        }
    })
}

/// Restrict emotions to documented model enums (e.g. omit `whisper` on 2.8 models).
pub(crate) fn map_emotion(model: &str, raw: &str) -> Option<&'static str> {
    let emotion = clean_emotion(raw)?;
    let normalized = match emotion.as_str() {
        "happy" => "happy",
        "sad" => "sad",
        "angry" => "angry",
        "fearful" | "fear" => "fearful",
        "disgusted" | "disgust" => "disgusted",
        "surprised" | "surprise" => "surprised",
        "calm" => "calm",
        "fluent" => "fluent",
        "whisper" => "whisper",
        _ => return None,
    };
    let lower_model = model.to_ascii_lowercase();
    match normalized {
        "happy" | "sad" | "angry" | "fearful" | "disgusted" | "surprised" | "calm" => {
            Some(normalized)
        }
        "fluent" if lower_model.contains("2.6") || lower_model.contains("2.8") => Some("fluent"),
        "whisper" if lower_model.contains("2.6") => Some("whisper"),
        _ => None,
    }
}

pub(crate) fn language_boost(lang: &str) -> Option<&'static str> {
    match primary_lang(lang)?.as_str() {
        "zh" => Some("Chinese"),
        "yue" => Some("Chinese,Yue"),
        "en" => Some("English"),
        "ar" => Some("Arabic"),
        "ru" => Some("Russian"),
        "es" => Some("Spanish"),
        "fr" => Some("French"),
        "pt" => Some("Portuguese"),
        "de" => Some("German"),
        "tr" => Some("Turkish"),
        "nl" => Some("Dutch"),
        "uk" => Some("Ukrainian"),
        "vi" => Some("Vietnamese"),
        "id" => Some("Indonesian"),
        "ja" => Some("Japanese"),
        "it" => Some("Italian"),
        "ko" => Some("Korean"),
        "th" => Some("Thai"),
        "pl" => Some("Polish"),
        "ro" => Some("Romanian"),
        "el" => Some("Greek"),
        "cs" => Some("Czech"),
        "fi" => Some("Finnish"),
        "hi" => Some("Hindi"),
        _ => None,
    }
}

fn parse_voice(item: &Value) -> Option<Voice> {
    let id = item
        .get("voice_id")
        .or_else(|| item.get("id"))
        .and_then(Value::as_str)?
        .trim();
    if !valid_id(id) {
        return None;
    }
    let name = item
        .get("voice_name")
        .or_else(|| item.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(id)
        .to_owned();

    let mut languages = Vec::new();
    let mut seen = HashSet::new();
    if let Some(arr) = item.get("languages").and_then(Value::as_array) {
        for v in arr {
            if let Some(s) = v.as_str() {
                push_unique_lang(&mut languages, &mut seen, s);
            }
        }
    }
    if let Some(lang) = item.get("language").and_then(Value::as_str) {
        for part in lang.split([',', ';', '|']) {
            push_unique_lang(&mut languages, &mut seen, part);
        }
    }
    if let Some(lang) = prefix_language(id) {
        push_unique_lang(&mut languages, &mut seen, lang);
    }

    let tone = match item.get("description") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("; "),
        Some(Value::String(s)) => s.trim().to_owned(),
        _ => String::new(),
    };
    let gender = item
        .get("gender")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let age = item
        .get("age")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let preview_url = sanitize_preview_url(
        item.get("preview_url")
            .or_else(|| item.get("sample_audio"))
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

fn prefix_language(voice_id: &str) -> Option<&'static str> {
    let prefix = voice_id.split('_').next()?;
    match prefix.to_ascii_lowercase().as_str() {
        "english" => Some("en"),
        "vietnamese" => Some("vi"),
        "japanese" => Some("ja"),
        "korean" => Some("ko"),
        "chinese" | "mandarin" => Some("zh"),
        "cantonese" => Some("yue"),
        "french" => Some("fr"),
        "german" => Some("de"),
        "spanish" => Some("es"),
        "portuguese" => Some("pt"),
        "italian" => Some("it"),
        "russian" => Some("ru"),
        "indonesian" => Some("id"),
        "thai" => Some("th"),
        "arabic" => Some("ar"),
        "hindi" => Some("hi"),
        "turkish" => Some("tr"),
        "dutch" => Some("nl"),
        "polish" => Some("pl"),
        "ukrainian" => Some("uk"),
        _ => None,
    }
}
