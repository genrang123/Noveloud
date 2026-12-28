//! OpenAI REST Speech transport (`GET /models`, `POST /audio/speech`).
//! `gpt-realtime*` synthesis is dispatched by `transport::synthesize` to `crate::realtime`.

use super::http::{
    AuthKind, MAX_JSON_BYTES, PROBE_TIMEOUT, SYNTH_TIMEOUT, Session, clean_emotion, push_unique,
    read_binary_audio, read_json, valid_id,
};
use crate::{Access, Audio, Catalog, Failure, Speech, Voice};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::atomic::AtomicBool};

const BUILTIN_VOICES: &[(&str, &str)] = &[
    ("alloy", "Alloy"),
    ("ash", "Ash"),
    ("ballad", "Ballad"),
    ("cedar", "Cedar"),
    ("coral", "Coral"),
    ("echo", "Echo"),
    ("fable", "Fable"),
    ("marin", "Marin"),
    ("nova", "Nova"),
    ("onyx", "Onyx"),
    ("sage", "Sage"),
    ("shimmer", "Shimmer"),
    ("verse", "Verse"),
];

const LANGUAGES: &[&str] = &[
    "vi", "en", "ja", "zh", "ko", "fr", "de", "es", "pt", "it", "ru", "id", "th", "hi", "ar", "nl",
    "pl", "tr", "uk",
];

pub(super) fn probe(access: &Access<'_>) -> Result<Catalog, Failure> {
    let session = Session::new(access, AuthKind::BearerRequired, PROBE_TIMEOUT)?;
    let url = session.url(&["models"], &[])?;
    let resp = session.get(url, "application/json", None)?;
    let value = read_json(
        resp,
        MAX_JSON_BYTES,
        None,
        Failure::Unsupported,
        Failure::Uncertain,
    )?;
    let items = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or(Failure::Uncertain)?;
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let id = item.get("id").and_then(Value::as_str).unwrap_or("").trim();
        if valid_id(id) && is_speech_model(id) {
            push_unique(&mut models, &mut seen, id);
        }
    }
    Ok(Catalog {
        models,
        voices: builtin_voices(),
        verified: true,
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
    if super::is_realtime_model(model) {
        return Err(Failure::Unsupported);
    }
    let voice = speech.voice.trim();
    if !valid_id(voice) {
        return Err(Failure::MissingVoice);
    }
    if speech.text.trim().is_empty() {
        return Err(Failure::Unsupported);
    }
    let session = Session::new(access, AuthKind::BearerRequired, SYNTH_TIMEOUT)?;
    let url = session.url(&["audio", "speech"], &[])?;
    let mut body = json!({
        "model": model,
        "input": speech.text,
        "voice": voice,
        "response_format": "wav",
    });
    if model.to_ascii_lowercase().starts_with("gpt-4o-mini-tts")
        && let Some(emotion) = clean_emotion(speech.emotion)
    {
        body["instructions"] = Value::String(format!(
            "Speak with a {emotion} tone. Read the text verbatim without adding or omitting words."
        ));
    }
    let resp = session.post_json(url, "audio/wav, audio/*;q=0.9", &body, Some(cancel))?;
    read_binary_audio(resp, cancel, Failure::MissingModel, 24_000)
}

fn is_speech_model(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    lower.starts_with("gpt-realtime") || lower.starts_with("tts-") || lower.contains("-tts")
}

fn builtin_voices() -> Vec<Voice> {
    let languages: Vec<String> = LANGUAGES.iter().map(|s| (*s).to_owned()).collect();
    BUILTIN_VOICES
        .iter()
        .map(|(id, name)| Voice {
            id: (*id).to_owned(),
            name: (*name).to_owned(),
            languages: languages.clone(),
            gender: String::new(),
            age: String::new(),
            tone: String::new(),
            preview_url: None,
        })
        .collect()
}
