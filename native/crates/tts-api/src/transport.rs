//! Blocking HTTP transport for the five Noveloud TTS providers.

mod compatible;
pub mod discovery;
mod elevenlabs;
mod gemini;
pub(crate) mod http;
pub(crate) mod minimax;
mod openai;
#[cfg(test)]
mod tests;

use crate::{Access, Audio, Catalog, Failure, Provider, Speech};
use std::sync::atomic::{AtomicBool, Ordering};

/// Probe provider connectivity, models and voice catalog without synthesizing audio.
pub fn probe(access: &Access<'_>) -> Result<Catalog, Failure> {
    match access.provider {
        Provider::ElevenLabs => elevenlabs::probe(access),
        Provider::MiniMax => minimax::probe(access),
        Provider::OpenAI => openai::probe(access),
        Provider::Gemini => gemini::probe(access),
        Provider::Compatible => compatible::probe(access),
    }
}

/// Synthesize one speech unit using the configured provider.
/// OpenAI `gpt-realtime*` models delegate to `crate::realtime::synthesize`.
pub fn synthesize(
    access: &Access<'_>,
    speech: &Speech<'_>,
    cancel: &AtomicBool,
) -> Result<Audio, Failure> {
    if cancel.load(Ordering::Acquire) {
        return Err(Failure::Cancelled);
    }
    if access.provider == Provider::OpenAI && is_realtime_model(access.model) {
        return crate::realtime::synthesize(access, speech, cancel);
    }
    match access.provider {
        Provider::ElevenLabs => elevenlabs::synthesize(access, speech, cancel),
        Provider::MiniMax => minimax::synthesize(access, speech, cancel),
        Provider::OpenAI => openai::synthesize(access, speech, cancel),
        Provider::Gemini => gemini::synthesize(access, speech, cancel),
        Provider::Compatible => compatible::synthesize(access, speech, cancel),
    }
}

pub(crate) fn is_realtime_model(model: &str) -> bool {
    model.trim().starts_with("gpt-realtime")
}
