//! OpenAI Realtime API protocol encoding, event state machine, and error taxonomy.

use crate::{Access, Audio, Failure, Provider, Speech};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use url::{Host, Url};

const DEFAULT_PCM_HZ: u32 = 24_000;
const MIN_PCM_HZ: u64 = 8_000;
const MAX_PCM_HZ: u64 = 48_000;
const MAX_TEXT_CHARS: usize = 4_096;
const MAX_PCM_BYTES: usize = 32 * 1024 * 1024;
const DEFAULT_RETRY_AFTER_SECS: u64 = 5;
const MAX_RETRY_AFTER_SECS: u64 = 3_600;
const OPENAI_OFFICIAL_BASE: &str = "https://api.openai.com";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Continue,
    SessionReady,
    Done,
}

pub(super) struct Collector {
    pub(super) dispatched: bool,
    pcm_hz: u32,
    audio_done: bool,
    pcm: Vec<u8>,
}

impl Collector {
    pub(super) fn new() -> Self {
        Self {
            dispatched: false,
            pcm_hz: DEFAULT_PCM_HZ,
            audio_done: false,
            pcm: Vec::new(),
        }
    }

    pub(super) fn push_event(&mut self, raw: &str, cancelled: bool) -> Result<Step, Failure> {
        let parse_err = || {
            if self.dispatched {
                Failure::Uncertain
            } else {
                Failure::Unsent
            }
        };
        let val: Value = serde_json::from_str(raw).map_err(|_| parse_err())?;
        let kind = val
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(parse_err)?;
        match kind {
            "session.updated" => {
                if let Some(hz) = parse_session_pcm_hz(&val)? {
                    self.pcm_hz = hz;
                }
                Ok(Step::SessionReady)
            }
            "response.output_audio.delta" | "response.audio.delta" => {
                if !self.dispatched {
                    return Err(Failure::InvalidAudio);
                }
                let delta = val
                    .get("delta")
                    .and_then(Value::as_str)
                    .ok_or(Failure::InvalidAudio)?;
                let chunk = STANDARD.decode(delta).map_err(|_| Failure::InvalidAudio)?;
                if self.pcm.len().saturating_add(chunk.len()) > MAX_PCM_BYTES {
                    return Err(Failure::InvalidAudio);
                }
                self.pcm.extend_from_slice(&chunk);
                Ok(Step::Continue)
            }
            "response.output_audio.done" | "response.audio.done" => {
                if !self.dispatched {
                    return Err(Failure::InvalidAudio);
                }
                self.audio_done = true;
                Ok(Step::Continue)
            }
            "response.done" => {
                if !self.dispatched {
                    return Err(Failure::InvalidAudio);
                }
                let resp = val.get("response");
                let status = resp
                    .and_then(|r| r.get("status"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let details = resp.and_then(|r| r.get("status_details"));
                match status {
                    "completed" => Ok(Step::Done),
                    "failed" => Err(classify_error_object(
                        details.and_then(|d| d.get("error")),
                        true,
                    )),
                    "incomplete" => {
                        if details
                            .and_then(|d| d.get("reason"))
                            .and_then(Value::as_str)
                            == Some("max_output_tokens")
                        {
                            Err(Failure::TooLong)
                        } else {
                            Err(Failure::InvalidAudio)
                        }
                    }
                    "cancelled" => Err(if cancelled {
                        Failure::Cancelled
                    } else {
                        Failure::Uncertain
                    }),
                    _ => Err(Failure::Uncertain),
                }
            }
            "error" => Err(classify_error_object(val.get("error"), self.dispatched)),
            _ => Ok(Step::Continue),
        }
    }

    pub(super) fn into_audio(self) -> Result<Audio, Failure> {
        if !self.audio_done
            || self.pcm.is_empty()
            || !self.pcm.len().is_multiple_of(2)
            || self.pcm.iter().all(|&b| b == 0)
        {
            return Err(Failure::InvalidAudio);
        }
        Ok(Audio {
            bytes: self.pcm,
            pcm_hz: Some(self.pcm_hz),
        })
    }
}

pub(super) fn validate_and_build_url(
    access: &Access<'_>,
    speech: &Speech<'_>,
) -> Result<String, Failure> {
    if access.provider != Provider::OpenAI {
        return Err(Failure::Unsupported);
    }
    let key = access.key.trim();
    if key.is_empty() || key.bytes().any(|b| b < 0x21 || b == 0x7f) {
        return Err(Failure::Unauthorized);
    }
    let model = access.model.trim();
    if model.is_empty()
        || model.len() > 128
        || model.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(Failure::MissingModel);
    }
    if is_speech_only_model(model) {
        return Err(Failure::Unsupported);
    }
    let voice = speech.voice.trim();
    if voice.is_empty() || voice.len() > 128 || voice.chars().any(char::is_control) {
        return Err(Failure::MissingVoice);
    }
    if speech.text.trim().is_empty() {
        return Err(Failure::Unsent);
    }
    if speech.text.chars().count() > MAX_TEXT_CHARS {
        return Err(Failure::TooLong);
    }

    let raw_base = match access.base.trim() {
        "" => OPENAI_OFFICIAL_BASE,
        other => other,
    };
    let mut url = Url::parse(raw_base).map_err(|_| Failure::Unsupported)?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(Failure::Unsupported);
    }
    let ws_scheme = match (url.host(), url.scheme()) {
        (Some(Host::Domain(h)), "https" | "wss")
            if h.eq_ignore_ascii_case("api.openai.com") && url.port().is_none() =>
        {
            "wss"
        }
        (Some(host), "https" | "wss") if cfg!(test) && is_loopback_host(&host) => "wss",
        (Some(host), "http" | "ws") if cfg!(test) && is_loopback_host(&host) => "ws",
        _ => return Err(Failure::Unsupported),
    };
    url.set_scheme(ws_scheme)
        .map_err(|()| Failure::Unsupported)?;

    let trimmed = url.path().trim_end_matches('/');
    let path = if trimmed.ends_with("/realtime") {
        trimmed.to_owned()
    } else if trimmed.ends_with("/v1") {
        format!("{trimmed}/realtime")
    } else if trimmed.is_empty() {
        "/v1/realtime".to_owned()
    } else {
        format!("{trimmed}/v1/realtime")
    };
    url.set_path(&path);
    url.query_pairs_mut().append_pair("model", model);
    Ok(String::from(url))
}

pub(super) fn build_instructions(speech: &Speech<'_>) -> String {
    let mut out = String::from(
        "Read the user text verbatim from start to finish in a single voice. Do not add, omit, paraphrase, answer, greet, summarize, or add sound effects.",
    );
    if let Some(lang) = clean_hint(speech.language, 48) {
        out.push_str(" Language: ");
        out.push_str(&lang);
        out.push('.');
    }
    if let Some(tone) = clean_hint(speech.emotion, 96) {
        out.push_str(" Tone: ");
        out.push_str(&tone);
        out.push('.');
    }
    out
}

pub(super) fn session_update_json(speech: &Speech<'_>, instructions: &str) -> String {
    json!({
        "type": "session.update",
        "session": {
            "type": "realtime",
            "output_modalities": ["audio"],
            "instructions": instructions,
            "audio": {
                "input": { "turn_detection": Value::Null },
                "output": {
                    "format": { "type": "audio/pcm", "rate": DEFAULT_PCM_HZ },
                    "voice": speech.voice.trim()
                }
            }
        }
    })
    .to_string()
}

pub(super) fn response_create_json(speech: &Speech<'_>, instructions: &str) -> String {
    json!({
        "type": "response.create",
        "response": {
            "conversation": "none",
            "output_modalities": ["audio"],
            "instructions": instructions,
            "audio": {
                "output": {
                    "format": { "type": "audio/pcm", "rate": DEFAULT_PCM_HZ },
                    "voice": speech.voice.trim()
                }
            },
            "input": [{
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": speech.text }]
            }]
        }
    })
    .to_string()
}

pub(super) fn classify_http_status(
    status: u16,
    retry_after: Option<&str>,
    body: Option<&[u8]>,
) -> Failure {
    let parsed = body.and_then(|b| serde_json::from_slice::<Value>(b).ok());
    let err_obj = parsed
        .as_ref()
        .and_then(|v| v.get("error"))
        .or(parsed.as_ref());
    match status {
        401 => Failure::Unauthorized,
        403 if classify_error_object(err_obj, false) == Failure::MissingModel => {
            Failure::MissingModel
        }
        403 => Failure::Unauthorized,
        404 => match classify_error_object(err_obj, false) {
            Failure::MissingVoice => Failure::MissingVoice,
            _ => Failure::MissingModel,
        },
        413 => Failure::TooLong,
        429 if classify_error_object(err_obj, false) == Failure::Quota => Failure::Quota,
        429 => Failure::RateLimited(parse_retry_after(retry_after)),
        400 | 422 => match classify_error_object(err_obj, false) {
            Failure::Unsent => Failure::Unsupported,
            other => other,
        },
        300..=399 => Failure::Unsupported,
        _ => Failure::Unsent,
    }
}

pub(super) fn classify_error_object(err: Option<&Value>, dispatched: bool) -> Failure {
    let field = |name: &str| {
        err.and_then(|e| e.get(name))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    let (code, kind, param, msg) = (
        field("code"),
        field("type"),
        field("param"),
        field("message"),
    );

    if matches!(
        code.as_str(),
        "insufficient_quota" | "billing_hard_limit_reached" | "quota_exceeded"
    ) || matches!(
        kind.as_str(),
        "insufficient_quota" | "billing_hard_limit_reached"
    ) {
        return Failure::Quota;
    }
    if matches!(
        code.as_str(),
        "rate_limit_exceeded"
            | "too_many_requests"
            | "requests_limit_exceeded"
            | "tokens_limit_exceeded"
    ) || kind == "rate_limit_error"
    {
        return Failure::RateLimited(DEFAULT_RETRY_AFTER_SECS);
    }
    if matches!(
        code.as_str(),
        "invalid_api_key"
            | "unauthorized"
            | "account_deactivated"
            | "insufficient_permissions"
            | "session_expired"
    ) || matches!(kind.as_str(), "authentication_error" | "permission_error")
    {
        return Failure::Unauthorized;
    }
    if matches!(code.as_str(), "model_not_found" | "invalid_model")
        || param == "model"
        || param.ends_with(".model")
    {
        return Failure::MissingModel;
    }
    if matches!(code.as_str(), "invalid_voice" | "voice_not_found")
        || param == "voice"
        || param.ends_with(".voice")
        || (matches!(code.as_str(), "invalid_value" | "invalid_request_error")
            && msg.contains("voice"))
    {
        return Failure::MissingVoice;
    }
    if matches!(
        code.as_str(),
        "context_length_exceeded"
            | "string_above_max_length"
            | "input_too_long"
            | "max_tokens_exceeded"
    ) {
        return Failure::TooLong;
    }
    if matches!(
        code.as_str(),
        "unsupported_parameter" | "unsupported_value" | "invalid_audio_format"
    ) {
        return Failure::Unsupported;
    }
    if dispatched {
        Failure::Uncertain
    } else if kind == "invalid_request_error" {
        Failure::Unsupported
    } else {
        Failure::Unsent
    }
}

fn parse_session_pcm_hz(val: &Value) -> Result<Option<u32>, Failure> {
    let Some(session) = val.get("session") else {
        return Ok(None);
    };
    if let Some(fmt) = session
        .get("audio")
        .and_then(|a| a.get("output"))
        .and_then(|o| o.get("format"))
        .filter(|v| !v.is_null())
    {
        if let Some(obj) = fmt.as_object() {
            if obj
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|k| !matches!(k, "audio/pcm" | "pcm16"))
            {
                return Err(Failure::InvalidAudio);
            }
            if let Some(rate_val) = obj.get("rate").filter(|v| !v.is_null()) {
                let rate = rate_val.as_u64().ok_or(Failure::InvalidAudio)?;
                return if (MIN_PCM_HZ..=MAX_PCM_HZ).contains(&rate) {
                    Ok(Some(rate as u32))
                } else {
                    Err(Failure::InvalidAudio)
                };
            }
            return Ok(None);
        }
        return match fmt.as_str() {
            Some("audio/pcm" | "pcm16") => Ok(None),
            _ => Err(Failure::InvalidAudio),
        };
    }
    if session
        .get("output_audio_format")
        .and_then(Value::as_str)
        .is_some_and(|k| !matches!(k, "audio/pcm" | "pcm16"))
    {
        return Err(Failure::InvalidAudio);
    }
    Ok(None)
}

fn parse_retry_after(raw: Option<&str>) -> u64 {
    raw.and_then(|s| s.trim().parse::<u64>().ok())
        .map(|s| s.min(MAX_RETRY_AFTER_SECS))
        .unwrap_or(DEFAULT_RETRY_AFTER_SECS)
}

fn is_speech_only_model(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    matches!(lower.as_str(), "tts-1" | "tts-1-hd" | "gpt-4o-mini-tts")
        || lower.starts_with("gpt-4o-mini-tts-")
}

fn is_loopback_host(host: &Host<&str>) -> bool {
    match host {
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
        Host::Domain(name) => name.eq_ignore_ascii_case("localhost"),
    }
}

fn clean_hint(raw: &str, max_chars: usize) -> Option<String> {
    let (mut out, mut count, mut prev_space) = (String::new(), 0usize, true);
    for ch in raw.trim().chars() {
        let mapped = if ch.is_control() || ch.is_whitespace() {
            ' '
        } else {
            ch
        };
        if mapped == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        if count >= max_chars {
            break;
        }
        out.push(mapped);
        count += 1;
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access<'a>(base: &'a str, model: &'a str) -> Access<'a> {
        Access {
            provider: Provider::OpenAI,
            base,
            key: "mock-token",
            model,
        }
    }

    fn speech() -> Speech<'static> {
        Speech {
            voice: "marin",
            text: "Xin chao the gioi.",
            language: "vi-VN",
            emotion: "calm",
        }
    }

    #[test]
    fn url_and_preflight_validation() {
        let sp = speech();
        assert_eq!(
            validate_and_build_url(&access("", "gpt-realtime"), &sp).unwrap(),
            "wss://api.openai.com/v1/realtime?model=gpt-realtime"
        );
        assert_eq!(
            validate_and_build_url(&access("https://api.openai.com/v1/", "gpt-realtime"), &sp)
                .unwrap(),
            "wss://api.openai.com/v1/realtime?model=gpt-realtime"
        );
        assert_eq!(
            validate_and_build_url(&access("http://127.0.0.1:8787", "gpt-realtime"), &sp).unwrap(),
            "ws://127.0.0.1:8787/v1/realtime?model=gpt-realtime"
        );

        let mut other = access("", "gpt-realtime");
        other.provider = Provider::Compatible;
        assert_eq!(
            validate_and_build_url(&other, &sp),
            Err(Failure::Unsupported)
        );
        for bad_base in [
            "http://api.openai.com",
            "https://evil.example",
            "https://u:p@api.openai.com",
            "https://api.openai.com?key=secret",
        ] {
            assert_eq!(
                validate_and_build_url(&access(bad_base, "gpt-realtime"), &sp),
                Err(Failure::Unsupported)
            );
        }
        assert_eq!(
            validate_and_build_url(&access("", "gpt-4o-mini-tts"), &sp),
            Err(Failure::Unsupported)
        );

        let mut bad_key = access("", "gpt-realtime");
        bad_key.key = "bad\r\nkey";
        assert_eq!(
            validate_and_build_url(&bad_key, &sp),
            Err(Failure::Unauthorized)
        );
        assert_eq!(
            validate_and_build_url(&access("", " "), &sp),
            Err(Failure::MissingModel)
        );
        assert_eq!(
            validate_and_build_url(
                &access("", "gpt-realtime"),
                &Speech {
                    voice: " ",
                    ..speech()
                }
            ),
            Err(Failure::MissingVoice)
        );
        assert_eq!(
            validate_and_build_url(
                &access("", "gpt-realtime"),
                &Speech {
                    text: " \n",
                    ..speech()
                }
            ),
            Err(Failure::Unsent)
        );
        let huge = "a".repeat(MAX_TEXT_CHARS + 1);
        let long = Speech {
            voice: "marin",
            text: &huge,
            language: "vi-VN",
            emotion: "",
        };
        assert_eq!(
            validate_and_build_url(&access("", "gpt-realtime"), &long),
            Err(Failure::TooLong)
        );
    }

    #[test]
    fn client_payloads_are_verbatim_and_per_voice() {
        let sp = Speech {
            voice: "cedar",
            text: "Line one.",
            language: "vi-VN",
            emotion: "warm\nquiet",
        };
        let instr = build_instructions(&sp);
        assert!(
            instr.contains("verbatim")
                && instr.contains("Language: vi-VN.")
                && instr.contains("Tone: warm quiet.")
        );
        assert!(!instr.contains('\n'));

        let upd: Value = serde_json::from_str(&session_update_json(&sp, &instr)).unwrap();
        assert_eq!(upd["session"]["type"], "realtime");
        assert_eq!(upd["session"]["output_modalities"], json!(["audio"]));
        assert_eq!(
            upd["session"]["audio"]["input"]["turn_detection"],
            Value::Null
        );
        assert_eq!(upd["session"]["audio"]["output"]["voice"], "cedar");
        assert_eq!(
            upd["session"]["audio"]["output"]["format"],
            json!({"type": "audio/pcm", "rate": 24_000})
        );

        let req: Value = serde_json::from_str(&response_create_json(&sp, &instr)).unwrap();
        assert_eq!(req["response"]["conversation"], "none");
        assert_eq!(req["response"]["audio"]["output"]["voice"], "cedar");
        assert_eq!(
            req["response"]["input"][0]["content"][0]["text"],
            "Line one."
        );
    }

    #[test]
    fn fixture_events_collect_and_validate_pcm() {
        let mut col = Collector::new();
        assert_eq!(
            col.push_event(r#"{"type":"session.created"}"#, false),
            Ok(Step::Continue)
        );
        assert_eq!(
            col.push_event(
                r#"{"type":"session.updated","session":{"audio":{"output":{"format":{"type":"audio/pcm","rate":24000}}}}}"#,
                false
            ),
            Ok(Step::SessionReady)
        );
        col.dispatched = true;
        let a = STANDARD.encode([0x01u8, 0x02, 0x03, 0x04]);
        let b = STANDARD.encode([0x10u8, 0x20]);
        assert_eq!(
            col.push_event(
                &json!({"type":"response.output_audio.delta","delta":a}).to_string(),
                false
            ),
            Ok(Step::Continue)
        );
        assert_eq!(
            col.push_event(
                &json!({"type":"response.audio.delta","delta":b}).to_string(),
                false
            ),
            Ok(Step::Continue)
        );
        assert_eq!(
            col.push_event(r#"{"type":"response.output_audio.done"}"#, false),
            Ok(Step::Continue)
        );
        assert_eq!(
            col.push_event(
                r#"{"type":"response.done","response":{"status":"completed"}}"#,
                false
            ),
            Ok(Step::Done)
        );
        let audio = col.into_audio().unwrap();
        assert_eq!(audio.pcm_hz, Some(24_000));
        assert_eq!(audio.bytes, vec![0x01, 0x02, 0x03, 0x04, 0x10, 0x20]);

        let mut bad_fmt = Collector::new();
        assert_eq!(
            bad_fmt.push_event(r#"{"type":"session.updated","session":{"audio":{"output":{"format":{"type":"audio/pcmu"}}}}}"#, false),
            Err(Failure::InvalidAudio)
        );
        for (bytes, done) in [
            (&[1u8, 2, 3][..], true),
            (&[0u8; 8][..], true),
            (&[1u8, 2][..], false),
        ] {
            let mut c = Collector::new();
            c.dispatched = true;
            let _ = c.push_event(
                &json!({"type":"response.output_audio.delta","delta":STANDARD.encode(bytes)})
                    .to_string(),
                false,
            );
            if done {
                let _ = c.push_event(r#"{"type":"response.output_audio.done"}"#, false);
            }
            assert_eq!(c.into_audio().unwrap_err(), Failure::InvalidAudio);
        }
        let mut incomplete = Collector::new();
        incomplete.dispatched = true;
        assert_eq!(
            incomplete.push_event(
                r#"{"type":"response.output_audio.delta","delta":"***"}"#,
                false
            ),
            Err(Failure::InvalidAudio)
        );
        assert_eq!(
            incomplete.push_event(
                r#"{"type":"response.done","response":{"status":"incomplete","status_details":{"reason":"max_output_tokens"}}}"#,
                false
            ),
            Err(Failure::TooLong)
        );
    }

    #[test]
    fn error_taxonomy_for_ws_and_http() {
        let mut pre = Collector::new();
        assert_eq!(
            pre.push_event(r#"{"type":"error","error":{"code":"invalid_value","param":"session.audio.output.voice"}}"#, false),
            Err(Failure::MissingVoice)
        );
        assert_eq!(
            pre.push_event(r#"{"type":"error","error":{"type":"server_error"}}"#, false),
            Err(Failure::Unsent)
        );

        let mut post = Collector::new();
        post.dispatched = true;
        assert_eq!(
            post.push_event(r#"{"type":"error","error":{"type":"server_error"}}"#, false),
            Err(Failure::Uncertain)
        );
        assert_eq!(
            post.push_event(r#"{"type":"response.done","response":{"status":"failed","status_details":{"error":{"code":"insufficient_quota"}}}}"#, false),
            Err(Failure::Quota)
        );
        assert_eq!(
            post.push_event(r#"{"type":"response.done","response":{"status":"failed","status_details":{"error":{"code":"rate_limit_exceeded"}}}}"#, false),
            Err(Failure::RateLimited(DEFAULT_RETRY_AFTER_SECS))
        );

        assert_eq!(classify_http_status(401, None, None), Failure::Unauthorized);
        assert_eq!(
            classify_http_status(429, Some("12"), None),
            Failure::RateLimited(12)
        );
        assert_eq!(
            classify_http_status(
                429,
                Some("12"),
                Some(br#"{"error":{"code":"insufficient_quota"}}"#)
            ),
            Failure::Quota
        );
        assert_eq!(classify_http_status(302, None, None), Failure::Unsupported);
        assert_eq!(classify_http_status(503, None, None), Failure::Unsent);
    }
}
