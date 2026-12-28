//! Native speech services. Secrets are resolved at dispatch time only.
use serde::{Deserialize, Serialize};
pub mod async_task;
pub mod import;
pub mod ledger;
pub mod limits;
pub mod realtime;
pub mod store;
#[cfg(test)]
mod test_http;
pub mod transport;

pub fn sample(url: &str) -> anyhow::Result<Audio> {
    use std::io::Read;
    let url = url::Url::parse(url)?;
    anyhow::ensure!(
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.domain().is_some_and(|host| [
                "elevenlabs.io",
                "elevenlabs.com",
                "minimax.io",
                "openai.com",
                "googleapis.com",
                "elevenpublic-cdn.elevenlabs.io"
            ]
            .iter()
            .any(|s| host == *s || host.ends_with(&format!(".{s}")))),
        "Unsupported preview host"
    );
    let r = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .get(url)
        .send()
        .map_err(|_| Failure::Unsent)?;
    anyhow::ensure!(r.status().is_success(), "Sample unavailable");
    let mut bytes = vec![];
    r.take(8_388_609).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() <= 8_388_608, "Sample too large");
    Ok(Audio {
        bytes,
        pcm_hz: None,
    })
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TTS: {self:?}")
    }
}
impl std::error::Error for Failure {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider {
    ElevenLabs,
    MiniMax,
    OpenAI,
    Gemini,
    Compatible,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Voice {
    pub id: String,
    pub name: String,
    pub languages: Vec<String>,
    pub gender: String,
    pub age: String,
    pub tone: String,
    pub preview_url: Option<String>,
}
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub models: Vec<String>,
    pub voices: Vec<Voice>,
    pub verified: bool,
}

pub struct Access<'a> {
    pub provider: Provider,
    pub base: &'a str,
    pub key: &'a str,
    pub model: &'a str,
}

pub struct Speech<'a> {
    pub voice: &'a str,
    pub text: &'a str,
    pub language: &'a str,
    pub emotion: &'a str,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Unsent,
    RateLimited(u64),
    Quota,
    Unauthorized,
    MissingVoice,
    MissingModel,
    TooLong,
    InvalidAudio,
    Uncertain,
    Cancelled,
    Unsupported,
}

#[derive(Debug)]
pub struct Audio {
    pub bytes: Vec<u8>,
    pub pcm_hz: Option<u32>,
}
