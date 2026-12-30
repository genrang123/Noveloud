//! Shared domain types and language matching rules for `reader-speech`.

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

/// All local TTS engines supported by `tts_worker.py`.
pub const SUPPORTED_ENGINES: &[&str] = &["vieneu", "omnivoice", "kokoro", "espeak", "supertonic"];

/// Canonical 14 output edition language codes supported by StoryAudiobook.
pub const CANONICAL_SUPPORTED_LANGUAGES: &[&str] = &[
    "vi", "en", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id",
];

/// Default request timeout for a single worker command.
pub const DEFAULT_WORKER_TIMEOUT: Duration = Duration::from_secs(300);

/// Local offline TTS engine identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Engine {
    VieNeu,
    OmniVoice,
    Kokoro,
    Espeak,
    Supertonic,
}

impl Engine {
    /// Returns the canonical lowercase protocol name used by `tts_worker.py`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::VieNeu => "vieneu",
            Self::OmniVoice => "omnivoice",
            Self::Kokoro => "kokoro",
            Self::Espeak => "espeak",
            Self::Supertonic => "supertonic",
        }
    }

    /// Returns `true` if `tts_worker.py` supports runtime `create_voice` for this engine.
    pub fn supports_create_voice(self) -> bool {
        matches!(self, Self::OmniVoice)
    }
}

impl fmt::Display for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Engine {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "vieneu" => Ok(Self::VieNeu),
            "omnivoice" => Ok(Self::OmniVoice),
            "kokoro" => Ok(Self::Kokoro),
            "espeak" => Ok(Self::Espeak),
            "supertonic" => Ok(Self::Supertonic),
            other => bail!(
                "Unsupported TTS engine {other:?}; expected one of {}",
                SUPPORTED_ENGINES.join(", ")
            ),
        }
    }
}

/// Execution device for a local TTS worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Device {
    #[default]
    Cpu,
    Cuda,
}

impl Device {
    /// Returns the canonical lowercase protocol name (`"cpu"` or `"cuda"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Cuda => "cuda",
        }
    }
}

impl fmt::Display for Device {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Device {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cpu" => Ok(Self::Cpu),
            "cuda" => Ok(Self::Cuda),
            other => bail!("Unsupported TTS device {other:?}; expected \"cpu\" or \"cuda\""),
        }
    }
}

/// Configuration required to spawn and load a Python `tts_worker` subprocess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerConfig {
    /// Target engine (`vieneu`, `omnivoice`, `kokoro`, `espeak`, or `supertonic`).
    pub engine: Engine,
    /// Path to the Python interpreter executable for this engine's runtime.
    pub python: PathBuf,
    /// Path to `tts_worker.py` (or a compatible test worker script).
    pub worker_script: PathBuf,
    /// Path to the local model directory.
    pub model_path: PathBuf,
    /// Target inference device (`cpu` or `cuda`).
    pub device: Device,
    /// Optional Hugging Face cache root (required for `vieneu`).
    pub hf_cache: Option<PathBuf>,
    /// Optional OmniVoice custom voice preset directory (required for `omnivoice`, outside `model_path`).
    pub voice_dir: Option<PathBuf>,
    /// Optional Python interpreter with `pykakasi` installed for eSpeak Japanese Kanji-to-kana conversion.
    pub kana_python: Option<PathBuf>,
    /// Maximum duration to wait for each JSONL command before terminating the worker.
    pub timeout: Duration,
    /// Extra environment variables passed to the worker process (applied after offline defaults).
    pub env: Vec<(String, String)>,
}

impl WorkerConfig {
    /// Constructs a validated default CPU configuration with `DEFAULT_WORKER_TIMEOUT`.
    pub fn new(
        engine: Engine,
        python: impl Into<PathBuf>,
        worker_script: impl Into<PathBuf>,
        model_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            engine,
            python: python.into(),
            worker_script: worker_script.into(),
            model_path: model_path.into(),
            device: Device::Cpu,
            hf_cache: None,
            voice_dir: None,
            kana_python: None,
            timeout: DEFAULT_WORKER_TIMEOUT,
            env: Vec::new(),
        }
    }

    /// Normalizes paths to clean absolute paths (without `\\?\` verbatim prefixes on Windows)
    /// and validates all engine-specific preconditions before spawning Python.
    pub fn normalized_and_validated(&self) -> Result<Self> {
        ensure!(
            self.timeout > Duration::ZERO,
            "Worker timeout must be positive"
        );
        let python = clean_absolute(&self.python)?;
        ensure!(
            python.is_file(),
            "Python interpreter does not exist: {}",
            python.display()
        );
        let worker_script = clean_absolute(&self.worker_script)?;
        ensure!(
            worker_script.is_file(),
            "TTS worker script does not exist: {}",
            worker_script.display()
        );
        let model_path = clean_absolute(&self.model_path)?;
        ensure!(
            model_path.is_dir(),
            "Model directory does not exist: {}",
            model_path.display()
        );

        let hf_cache = match &self.hf_cache {
            Some(dir) => {
                let abs = clean_absolute(dir)?;
                ensure!(
                    abs.is_dir(),
                    "Hugging Face cache directory does not exist: {}",
                    abs.display()
                );
                Some(abs)
            }
            None => {
                ensure!(
                    self.engine != Engine::VieNeu,
                    "hf_cache is required for VieNeu"
                );
                None
            }
        };

        let voice_dir = match &self.voice_dir {
            Some(dir) => {
                let abs = clean_absolute(dir)?;
                ensure!(
                    !abs.starts_with(&model_path),
                    "OmniVoice voice_dir ({}) must be outside model_path ({})",
                    abs.display(),
                    model_path.display()
                );
                if abs.exists() {
                    ensure!(
                        abs.is_dir(),
                        "OmniVoice voice_dir is not a directory: {}",
                        abs.display()
                    );
                }
                Some(abs)
            }
            None => {
                ensure!(
                    self.engine != Engine::OmniVoice,
                    "voice_dir is required for OmniVoice"
                );
                None
            }
        };

        let kana_python = match &self.kana_python {
            Some(py) => {
                let abs = clean_absolute(py)?;
                ensure!(
                    abs.is_file(),
                    "Kana Python interpreter does not exist: {}",
                    abs.display()
                );
                Some(abs)
            }
            None => None,
        };

        Ok(Self {
            engine: self.engine,
            python,
            worker_script,
            model_path,
            device: self.device,
            hf_cache,
            voice_dir,
            kana_python,
            timeout: self.timeout,
            env: self.env.clone(),
        })
    }
}

/// Voice metadata entry returned by a loaded `tts_worker`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Voice {
    pub id: String,
    pub label: String,
    pub language: String,
    pub description: String,
    pub sample_text: String,
    pub preview: Option<PathBuf>,
    pub base_voice_id: String,
    pub emotion: String,
    pub audio_revision: String,
    pub supported_languages: Vec<String>,
}

impl Voice {
    /// Returns `true` for selectable base/neutral voices (excluding internal emotion variants).
    pub fn is_base_voice(&self) -> bool {
        self.base_voice_id.is_empty() && self.emotion.is_empty()
    }

    /// Returns `true` if this voice is compatible with `language` under StoryAudiobook's
    /// BCP-47 / Mandarin (`cmn` <-> `zh`) matching rules.
    pub fn supports_language(&self, language: &str) -> bool {
        if language.trim().is_empty() {
            return false;
        }
        if !self.supported_languages.is_empty() {
            return self
                .supported_languages
                .iter()
                .any(|tag| language_matches(tag, language));
        }
        language_matches(&self.language, language)
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawVoice {
    pub id: Option<String>,
    pub label: Option<String>,
    pub language: Option<String>,
    pub description: Option<String>,
    pub sample_text: Option<String>,
    pub preview: Option<String>,
    pub base_voice_id: Option<String>,
    pub emotion: Option<String>,
    pub audio_revision: Option<String>,
    pub supported_languages: Option<Vec<String>>,
}

impl TryFrom<RawVoice> for Voice {
    type Error = anyhow::Error;

    fn try_from(raw: RawVoice) -> Result<Self> {
        let id = raw
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!("TTS worker returned incomplete voice metadata: missing id")
            })?
            .to_owned();
        let label = raw
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!("TTS worker returned incomplete voice metadata: missing label")
            })?
            .to_owned();
        let language = raw
            .language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!("TTS worker returned incomplete voice metadata: missing language")
            })?
            .to_owned();
        let base_voice_id = raw.base_voice_id.unwrap_or_default();
        let emotion = raw.emotion.unwrap_or_default();
        ensure!(
            base_voice_id == base_voice_id.trim(),
            "TTS worker returned malformed base_voice_id"
        );
        ensure!(
            base_voice_id.is_empty() == emotion.is_empty(),
            "TTS worker returned malformed voice emotion metadata"
        );
        if !emotion.is_empty() {
            ensure!(
                matches!(emotion.as_str(), "neutral" | "angry" | "sad" | "happy"),
                "TTS worker returned unsupported voice emotion {emotion:?}"
            );
            ensure!(
                base_voice_id != id,
                "TTS worker returned self-referencing base_voice_id"
            );
        }
        let audio_revision = raw.audio_revision.unwrap_or_default();
        ensure!(
            audio_revision == audio_revision.trim() && audio_revision.len() <= 64,
            "TTS worker returned malformed audio_revision"
        );
        let preview = raw
            .preview
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let mut supported_languages = Vec::new();
        if let Some(langs) = raw.supported_languages {
            ensure!(
                !langs.is_empty(),
                "TTS worker returned empty supported_languages list"
            );
            for tag in langs {
                let norm = tag.trim().replace('_', "-").to_ascii_lowercase();
                ensure!(
                    is_valid_lang_tag(&norm),
                    "TTS worker returned invalid language tag {tag:?}"
                );
                if !supported_languages.contains(&norm) {
                    supported_languages.push(norm);
                }
            }
        }

        Ok(Self {
            id,
            label,
            language,
            description: raw.description.unwrap_or_default().trim().to_owned(),
            sample_text: raw.sample_text.unwrap_or_default().trim().to_owned(),
            preview,
            base_voice_id,
            emotion,
            audio_revision,
            supported_languages,
        })
    }
}

/// Validated metadata extracted from a synthesized PCM-16 WAV file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub frame_count: u64,
    pub peak_abs: i32,
    pub rms_pcm: f64,
}

/// Result returned by [`crate::TtsWorker::synthesize`] and [`crate::TtsWorker::synthesize_batch`].
#[derive(Debug, Clone, PartialEq)]
pub struct SynthesisResult {
    pub output_path: PathBuf,
    pub sample_rate: u32,
    pub wav_info: WavInfo,
}

/// Single clip descriptor for [`crate::TtsWorker::synthesize_batch`].
#[derive(Debug, Clone, Copy)]
pub struct BatchClip<'a> {
    pub language: &'a str,
    pub voice: &'a str,
    pub text: &'a str,
    pub destination: &'a Path,
}

/// Supported emotion slots for grouped/custom voice presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceEmotion {
    Neutral,
    Happy,
    Sad,
    Angry,
}

impl VoiceEmotion {
    /// All supported emotions in canonical manifest order.
    pub const ALL: [Self; 4] = [Self::Neutral, Self::Happy, Self::Sad, Self::Angry];

    /// Optional emotions that can be added/removed independently of `neutral`.
    pub const OPTIONAL: [Self; 3] = [Self::Happy, Self::Sad, Self::Angry];

    /// Canonical lowercase protocol/manifest key.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Neutral => "neutral",
            Self::Happy => "happy",
            Self::Sad => "sad",
            Self::Angry => "angry",
        }
    }
}

impl fmt::Display for VoiceEmotion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for VoiceEmotion {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "neutral" => Ok(Self::Neutral),
            "happy" => Ok(Self::Happy),
            "sad" => Ok(Self::Sad),
            "angry" => Ok(Self::Angry),
            other => {
                bail!("Unsupported voice emotion {other:?}; expected neutral, happy, sad, or angry")
            }
        }
    }
}

/// Source material for [`crate::TtsWorker::create_voice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceCloneSource<'a> {
    /// Synthesize a reference clip from a natural-language voice description.
    Instruct(&'a str),
    /// Clone from a local WAV reference file on disk.
    ReferenceWav(&'a Path),
}

/// Parameters for [`crate::TtsWorker::create_voice`].
#[derive(Debug, Clone)]
pub struct CreateVoiceRequest<'a> {
    pub label: &'a str,
    pub language: &'a str,
    pub text: &'a str,
    pub source: VoiceCloneSource<'a>,
    pub base_voice_id: Option<&'a str>,
    pub emotion: Option<VoiceEmotion>,
    pub supported_languages: Option<&'a [&'a str]>,
}

impl<'a> CreateVoiceRequest<'a> {
    /// Creates a new base voice request using a text instruction (`instruct`).
    pub fn from_instruct(
        label: &'a str,
        language: &'a str,
        text: &'a str,
        instruct: &'a str,
    ) -> Self {
        Self {
            label,
            language,
            text,
            source: VoiceCloneSource::Instruct(instruct),
            base_voice_id: None,
            emotion: None,
            supported_languages: None,
        }
    }

    /// Creates a new base voice request cloned from a local WAV reference file.
    pub fn from_reference(
        label: &'a str,
        language: &'a str,
        text: &'a str,
        reference_wav: &'a Path,
    ) -> Self {
        Self {
            label,
            language,
            text,
            source: VoiceCloneSource::ReferenceWav(reference_wav),
            base_voice_id: None,
            emotion: None,
            supported_languages: None,
        }
    }
}

/// Result returned by [`crate::TtsWorker::create_voice`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedVoice {
    pub voice: Voice,
    pub preview: PathBuf,
}

/// Converts `path` into an absolute path without introducing a Windows `\\?\` verbatim prefix.
pub(crate) fn clean_absolute(path: &Path) -> Result<PathBuf> {
    ensure!(!path.as_os_str().is_empty(), "Path must not be empty");
    let abs = std::path::absolute(path)?;
    #[cfg(windows)]
    {
        if let Some(s) = abs.to_str()
            && let Some(stripped) = s.strip_prefix(r"\\?\")
            && !stripped.starts_with("UNC\\")
        {
            return Ok(PathBuf::from(stripped));
        }
    }
    Ok(abs)
}

pub(crate) fn has_control_chars(text: &str) -> bool {
    text.chars().any(|ch| {
        let code = ch as u32;
        code < 32
            || code == 127
            || ch.is_control()
            || matches!(
                ch,
                '\u{200B}'..='\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{206F}'
                    | '\u{FEFF}'
            )
    })
}

pub(crate) fn is_reparse_or_symlink(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return true;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
                if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                    return true;
                }
            }
            false
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

pub(crate) fn is_valid_lang_tag(norm: &str) -> bool {
    let mut parts = norm.split('-');
    let Some(first) = parts.next() else {
        return false;
    };
    if !(2..=8).contains(&first.len()) || !first.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    parts.all(|p| {
        (1..=8).contains(&p.len())
            && p.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

pub(crate) fn normalize_language_tag(language: &str) -> Result<String> {
    ensure!(
        !has_control_chars(language),
        "Language tag must not contain control characters"
    );
    let norm = language.trim().replace('_', "-").to_ascii_lowercase();
    ensure!(
        is_valid_lang_tag(&norm),
        "Invalid language tag {language:?}"
    );
    Ok(norm)
}

pub(crate) fn normalize_supported_languages<'a>(
    langs: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for raw in langs {
        let norm = normalize_language_tag(raw)?;
        let primary = norm.split('-').next().unwrap_or("");
        let canonical = match norm.as_str() {
            "en-us" => "en",
            _ if CANONICAL_SUPPORTED_LANGUAGES.contains(&primary) && norm == primary => primary,
            _ => bail!(
                "Unsupported language tag {raw:?}; expected one of {}",
                CANONICAL_SUPPORTED_LANGUAGES.join(", ")
            ),
        };
        if !out.iter().any(|existing| existing == canonical) {
            out.push(canonical.to_string());
        }
    }
    ensure!(
        !out.is_empty(),
        "supported_languages must contain at least one language"
    );
    Ok(out)
}

fn language_parts(tag: &str) -> (&str, Option<&str>) {
    let (primary, tail) = tag
        .split_once(['-', '_'])
        .map_or((tag, None), |(primary, tail)| (primary, Some(tail)));
    // Both Mandarin aliases collapse to bare zh, even with further subtags.
    if primary.eq_ignore_ascii_case("cmn")
        || (primary.eq_ignore_ascii_case("zh")
            && tail
                .and_then(|rest| rest.split(['-', '_']).next())
                .is_some_and(|part| part.eq_ignore_ascii_case("cmn")))
    {
        return ("zh", None);
    }
    (primary, tail)
}

/// Returns `true` when `voice_lang` is compatible with `requested_lang`,
/// matching `tts_worker.py` and `local_tts.py` rules (including `cmn` <-> `zh`).
pub fn language_matches(voice_lang: &str, requested_lang: &str) -> bool {
    let voice = voice_lang.trim();
    let requested = requested_lang.trim();
    if voice.is_empty()
        || requested.is_empty()
        || voice.starts_with(['-', '_'])
        || requested.starts_with(['-', '_'])
    {
        return false;
    }
    if voice.eq_ignore_ascii_case(requested) {
        return true;
    }

    let (voice, voice_tail) = language_parts(voice);
    let (requested, requested_tail) = language_parts(requested);
    if !voice.eq_ignore_ascii_case(requested) {
        return false;
    }
    // Only an absent tail is a wildcard. An empty subtag still counts.
    let (Some(left), Some(right)) = (voice_tail, requested_tail) else {
        return true;
    };
    left.len() == right.len()
        && left.bytes().zip(right.bytes()).all(|(a, b)| {
            a.eq_ignore_ascii_case(&b) || matches!((a, b), (b'-', b'_') | (b'_', b'-'))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_matching_rules_match_python_worker() {
        assert!(language_matches("en-US", "en"));
        assert!(language_matches("en", "en-GB"));
        assert!(language_matches("en_US", "en-us"));
        assert!(!language_matches("en-US", "en-GB"));
        assert!(language_matches("vi", "vi-VN"));
        assert!(language_matches("cmn", "zh"));
        assert!(language_matches("zh-cmn", "zh"));
        assert!(!language_matches("vi", "en"));
        assert!(!language_matches("", "en"));
    }

    #[test]
    fn language_matching_preserves_complete_subtags_and_ascii_case_rules() {
        for (left, right, expected) in [
            ("\u{3000}EN_Latn-us\t", "en-latn_US", true),
            ("en-Latn-US", "en-Latn-GB", false),
            ("en-Latn", "en-Latn-US", false),
            ("en", "en-", true),
            ("en-", "en-US", false),
            ("en--US", "en__us", true),
            ("en--US", "en-US", false),
            ("en- US", "en-US", false),
            ("Én", "én", false),
            ("en-É", "en-é", false),
            ("中_Ab", "中-aB", true),
            ("CMN-Hans", "zh-TW", true),
            ("zh_CmN-Hant-TW", "zh-Hans", true),
            ("zh-cmnx", "zh-TW", false),
            ("zh-Hans", "zh-Hant", false),
            ("", " \t", false),
            ("-US", "-US", false),
            ("_US", "-us", false),
        ] {
            assert_eq!(
                language_matches(left, right),
                expected,
                "{left:?} {right:?}"
            );
            assert_eq!(
                language_matches(right, left),
                expected,
                "{right:?} {left:?}"
            );
        }
    }

    #[test]
    fn voice_base_and_language_filtering() {
        let base = Voice {
            id: "v1".into(),
            label: "Voice 1".into(),
            language: "vi".into(),
            description: String::new(),
            sample_text: String::new(),
            preview: None,
            base_voice_id: String::new(),
            emotion: String::new(),
            audio_revision: String::new(),
            supported_languages: vec!["vi".into(), "en".into()],
        };
        assert!(base.is_base_voice());
        assert!(base.supports_language("vi-VN"));
        assert!(base.supports_language("en-US"));
        assert!(!base.supports_language("ja"));

        let variant = Voice {
            id: "v1_happy".into(),
            base_voice_id: "v1".into(),
            emotion: "happy".into(),
            ..base.clone()
        };
        assert!(!variant.is_base_voice());
    }
}
