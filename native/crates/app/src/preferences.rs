//! Noveloud 40 workspace preferences stored in `settings-v40.json`.
//!
//! Guarantees:
//! - Workspace-level defaults are completely separated from per-book projects.
//! - Zero credentials (API keys/tokens live only in Windows Credential Manager).
//! - Atomic, symlink-safe JSON writes via same-volume `NamedTempFile` + `sync_all`.
//! - Policy-bounded audio cache cleanup (default 30 days / 30 GB) that never deletes
//!   protected active-job files, exported audiobooks, projects, voices, or models.

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

pub const SETTINGS_FILE: &str = "settings-v40.json";
const LOCK_FILE: &str = "settings-v40.lock";
const LEGACY_SETTINGS_FILE: &str = "preferences.json";
pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_SETTINGS_BYTES: u64 = 512 * 1024;
const MAX_PROMPT_CHARS: usize = 8192;
const MAX_LINE_CHARS: usize = 1024;
const BYTES_PER_GB: u64 = 1_073_741_824;

/// Matches `studio::LANGUAGES` order (indices 0..14 used by `language-list`, `source-index`, `target-index`).
pub const SUPPORTED_LANGUAGES: [&str; 14] = [
    "vi", "en", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id",
];

/// Matches `setup_locale::CODES` order (interface language, independent of book/TTS/translation).
pub const INTERFACE_CODES: [&str; 14] = [
    "en", "vi", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id",
];

pub const BITRATES_KBPS: [u32; 4] = [64, 96, 128, 192];
pub const SPEEDS: [f32; 9] = [0.75, 0.85, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
pub const PARAGRAPH_PAUSES_MS: [u32; 6] = [0, 250, 400, 600, 800, 1000];
pub const CHAPTER_PAUSES_MS: [u32; 6] = [500, 800, 1200, 1600, 2000, 2500];
pub const TITLE_PAUSES_MS: [u32; 5] = [300, 500, 700, 1000, 1500];
pub const CACHE_RETENTION_DAYS: [u32; 6] = [7, 14, 30, 60, 90, 0];
pub const CACHE_LIMITS_GB: [u32; 6] = [5, 10, 20, 30, 50, 100];

const FORBIDDEN_CREDENTIAL_KEYS: [&str; 11] = [
    "api_key",
    "apikey",
    "secret",
    "password",
    "passwd",
    "token",
    "credential",
    "authorization",
    "bearer",
    "private_key",
    "access_key",
];

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MotionMode {
    #[default]
    FollowSystem,
    Full,
    Reduced,
}

impl MotionMode {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Full,
            2 => Self::Reduced,
            _ => Self::FollowSystem,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            Self::FollowSystem => 0,
            Self::Full => 1,
            Self::Reduced => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CloseBehavior {
    #[default]
    Ask,
    MinimizeToTray,
    PauseAndQuit,
}

impl CloseBehavior {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::MinimizeToTray,
            2 => Self::PauseAndQuit,
            _ => Self::Ask,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            Self::Ask => 0,
            Self::MinimizeToTray => 1,
            Self::PauseAndQuit => 2,
        }
    }
}

/// Primary Noveloud 40 output formats (`quick_format`: 0 = MP3 whole book,
/// 1 = M4B whole book [default], 2 = MP3 per chapter, 3..=7 = advanced legacy formats).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OutputFormat {
    Mp3Single,
    #[default]
    M4bBook,
    Mp3Chapters,
    Wav,
    Flac,
    M4a,
    Ogg,
    Aac,
}

impl OutputFormat {
    pub fn from_quick_format(index: i32) -> Self {
        match index {
            0 => Self::Mp3Single,
            1 => Self::M4bBook,
            2 => Self::Mp3Chapters,
            3 => Self::Wav,
            4 => Self::Flac,
            5 => Self::M4a,
            6 => Self::Ogg,
            7 => Self::Aac,
            _ => Self::M4bBook,
        }
    }

    pub fn to_quick_format(self) -> i32 {
        match self {
            Self::Mp3Single => 0,
            Self::M4bBook => 1,
            Self::Mp3Chapters => 2,
            Self::Wav => 3,
            Self::Flac => 4,
            Self::M4a => 5,
            Self::Ogg => 6,
            Self::Aac => 7,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeviceMode {
    #[default]
    Auto,
    Gpu,
    Cpu,
}

impl DeviceMode {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Gpu,
            2 => Self::Cpu,
            _ => Self::Auto,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            Self::Auto => 0,
            Self::Gpu => 1,
            Self::Cpu => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MissingVoicePolicy {
    #[default]
    Ask,
    ReuseSupporting,
    HoldBook,
}

impl MissingVoicePolicy {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::ReuseSupporting,
            2 => Self::HoldBook,
            _ => Self::Ask,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            Self::Ask => 0,
            Self::ReuseSupporting => 1,
            Self::HoldBook => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TranslationStyle {
    #[default]
    Auto,
    Modern,
    XianxiaFantasy,
    WuxiaHistorical,
    LightNovel,
    WesternLiterature,
    Literal,
    Custom,
}

impl TranslationStyle {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Modern,
            2 => Self::XianxiaFantasy,
            3 => Self::WuxiaHistorical,
            4 => Self::LightNovel,
            5 => Self::WesternLiterature,
            6 => Self::Literal,
            7 => Self::Custom,
            _ => Self::Auto,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            Self::Auto => 0,
            Self::Modern => 1,
            Self::XianxiaFantasy => 2,
            Self::WuxiaHistorical => 3,
            Self::LightNovel => 4,
            Self::WesternLiterature => 5,
            Self::Literal => 6,
            Self::Custom => 7,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct LanguageVoiceDefault {
    pub engine: String,
    pub voice_id: String,
    pub voice_label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct GeneralSettings {
    pub interface_language: String,
    pub motion_mode: MotionMode,
    pub close_behavior: CloseBehavior,
    pub notify_on_finish: bool,
    pub remember_close_choice: bool,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            interface_language: "vi".into(),
            motion_mode: MotionMode::FollowSystem,
            close_behavior: CloseBehavior::Ask,
            notify_on_finish: true,
            remember_close_choice: false,
        }
    }
}

impl GeneralSettings {
    pub fn reduce_motion(&self) -> bool {
        self.motion_mode == MotionMode::Reduced
    }

    pub fn set_reduce_motion(&mut self, reduced: bool) {
        self.motion_mode = if reduced {
            MotionMode::Reduced
        } else if self.motion_mode == MotionMode::Reduced {
            MotionMode::FollowSystem
        } else {
            self.motion_mode
        };
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AudioSettings {
    /// `0` = MP3 whole book, `1` = M4B whole book (default), `2` = MP3 per chapter,
    /// `3..=7` = WAV / FLAC / M4A / OGG / AAC.
    pub quick_format: i32,
    pub bitrate_kbps: u32,
    pub use_cover: bool,
    pub stereo: bool,
    pub speed: f32,
    pub paragraph_pause_ms: u32,
    pub chapter_pause_ms: u32,
    pub title_pause_ms: u32,
    pub device_mode: DeviceMode,
    pub missing_voice_policy: MissingVoicePolicy,
    pub include_preface_extras: bool,
    pub include_introduction: bool,
    pub include_author_notes: bool,
    pub default_source_language: String,
    pub language_voices: BTreeMap<String, LanguageVoiceDefault>,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            quick_format: OutputFormat::M4bBook.to_quick_format(),
            bitrate_kbps: 64,
            use_cover: true,
            stereo: false,
            speed: 1.0,
            paragraph_pause_ms: 400,
            chapter_pause_ms: 1200,
            title_pause_ms: 700,
            device_mode: DeviceMode::Auto,
            missing_voice_policy: MissingVoicePolicy::Ask,
            include_preface_extras: true,
            include_introduction: false,
            include_author_notes: false,
            default_source_language: "vi".into(),
            language_voices: BTreeMap::new(),
        }
    }
}

impl AudioSettings {
    pub fn output_format(&self) -> OutputFormat {
        OutputFormat::from_quick_format(self.quick_format)
    }

    pub fn set_output_format(&mut self, format: OutputFormat) {
        self.quick_format = format.to_quick_format();
    }

    pub fn voice_for_language(&self, lang: &str) -> Option<&LanguageVoiceDefault> {
        let code = normalize_supported_language(lang)?;
        self.language_voices.get(code)
    }

    pub fn set_voice_for_language(
        &mut self,
        lang: &str,
        engine: impl Into<String>,
        voice_id: impl Into<String>,
        voice_label: impl Into<String>,
    ) -> Result<()> {
        let code = normalize_supported_language(lang).context("Unsupported language code")?;
        let entry = LanguageVoiceDefault {
            engine: clean_single_line(&engine.into(), MAX_LINE_CHARS),
            voice_id: clean_single_line(&voice_id.into(), MAX_LINE_CHARS),
            voice_label: clean_single_line(&voice_label.into(), MAX_LINE_CHARS),
        };
        if entry.engine.is_empty() && entry.voice_id.is_empty() && entry.voice_label.is_empty() {
            self.language_voices.remove(code);
        } else {
            self.language_voices.insert(code.to_owned(), entry);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TranslationSettings {
    pub target_language: String,
    pub style: TranslationStyle,
    pub default_glossary_name: String,
    pub default_glossary_path: String,
    pub custom_instructions: String,
    pub export_epub_after_translate: bool,
    pub auto_audio_after_translate: bool,
}

impl Default for TranslationSettings {
    fn default() -> Self {
        Self {
            target_language: "vi".into(),
            style: TranslationStyle::Auto,
            default_glossary_name: String::new(),
            default_glossary_path: String::new(),
            custom_instructions: String::new(),
            export_epub_after_translate: true,
            auto_audio_after_translate: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct StorageSettings {
    pub library_dir: String,
    pub default_output_dir: String,
    /// `0` disables age-based expiry; default is 30 days (Q47).
    pub cache_retention_days: u32,
    /// Hard cap for audio cache in GiB; default is 30 GB (Q47).
    pub cache_limit_gb: u32,
}

impl Default for StorageSettings {
    fn default() -> Self {
        Self {
            library_dir: String::new(),
            default_output_dir: String::new(),
            cache_retention_days: 30,
            cache_limit_gb: 30,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AdvancedSettings {
    pub parallel_independent_books: bool,
    pub mcp_allow_controls: bool,
    pub mcp_allow_text: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SettingsV40 {
    pub schema_version: u32,
    pub general: GeneralSettings,
    pub audio: AudioSettings,
    pub translation: TranslationSettings,
    pub storage: StorageSettings,
    pub advanced: AdvancedSettings,
}

impl Default for SettingsV40 {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            general: GeneralSettings::default(),
            audio: AudioSettings::default(),
            translation: TranslationSettings::default(),
            storage: StorageSettings::default(),
            advanced: AdvancedSettings::default(),
        }
    }
}

/// Immutable per-project/job audio configuration snapshot copied from workspace defaults.
/// Modifying this snapshot never affects `SettingsV40` and vice versa.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProjectAudioSnapshot {
    pub language: String,
    pub engine: String,
    pub voice_id: String,
    pub voice_label: String,
    pub quick_format: i32,
    pub bitrate_kbps: u32,
    pub use_cover: bool,
    pub stereo: bool,
    pub speed: f32,
    pub paragraph_pause_ms: u32,
    pub chapter_pause_ms: u32,
    pub title_pause_ms: u32,
    pub device_mode: DeviceMode,
    pub missing_voice_policy: MissingVoicePolicy,
    pub include_preface_extras: bool,
    pub include_introduction: bool,
    pub include_author_notes: bool,
    pub output_dir: String,
}

/// Immutable per-project/job translation configuration snapshot copied from workspace defaults.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectTranslationSnapshot {
    pub target_language: String,
    pub style: TranslationStyle,
    pub glossary_name: String,
    pub glossary_path: String,
    pub custom_instructions: String,
    pub export_epub_after_translate: bool,
    pub auto_audio_after_translate: bool,
}

impl SettingsV40 {
    pub fn sanitize(&mut self) {
        self.schema_version = SCHEMA_VERSION;

        if !INTERFACE_CODES.contains(&self.general.interface_language.as_str()) {
            self.general.interface_language = "vi".into();
        }

        if !(0..=7).contains(&self.audio.quick_format) {
            self.audio.quick_format = OutputFormat::M4bBook.to_quick_format();
        }
        self.audio.bitrate_kbps = self.audio.bitrate_kbps.clamp(32, 320);
        if !self.audio.speed.is_finite() {
            self.audio.speed = 1.0;
        } else {
            self.audio.speed = (self.audio.speed.clamp(0.5, 2.5) * 100.0).round() / 100.0;
        }
        self.audio.paragraph_pause_ms = self.audio.paragraph_pause_ms.clamp(0, 5000);
        self.audio.chapter_pause_ms = self.audio.chapter_pause_ms.clamp(0, 10000);
        self.audio.title_pause_ms = self.audio.title_pause_ms.clamp(0, 5000);
        self.audio.default_source_language =
            normalize_supported_language(&self.audio.default_source_language)
                .unwrap_or("vi")
                .to_owned();

        let cleaned_voices: BTreeMap<String, LanguageVoiceDefault> = self
            .audio
            .language_voices
            .iter()
            .filter_map(|(k, v)| {
                let code = normalize_supported_language(k)?;
                let entry = LanguageVoiceDefault {
                    engine: clean_single_line(&v.engine, MAX_LINE_CHARS),
                    voice_id: clean_single_line(&v.voice_id, MAX_LINE_CHARS),
                    voice_label: clean_single_line(&v.voice_label, MAX_LINE_CHARS),
                };
                if entry.engine.is_empty()
                    && entry.voice_id.is_empty()
                    && entry.voice_label.is_empty()
                {
                    None
                } else {
                    Some((code.to_owned(), entry))
                }
            })
            .collect();
        self.audio.language_voices = cleaned_voices;

        self.translation.target_language =
            normalize_supported_language(&self.translation.target_language)
                .unwrap_or("vi")
                .to_owned();
        self.translation.default_glossary_name =
            clean_single_line(&self.translation.default_glossary_name, MAX_LINE_CHARS);
        self.translation.default_glossary_path =
            clean_single_line(&self.translation.default_glossary_path, MAX_LINE_CHARS);
        self.translation.custom_instructions = self
            .translation
            .custom_instructions
            .chars()
            .filter(|&c| c != '\0')
            .take(MAX_PROMPT_CHARS)
            .collect();

        self.storage.library_dir = clean_single_line(&self.storage.library_dir, MAX_LINE_CHARS);
        self.storage.default_output_dir =
            clean_single_line(&self.storage.default_output_dir, MAX_LINE_CHARS);
        self.storage.cache_retention_days = self.storage.cache_retention_days.clamp(0, 3650);
        self.storage.cache_limit_gb = self.storage.cache_limit_gb.clamp(1, 2048);
    }

    pub fn snapshot_audio_for_language(&self, lang: &str) -> ProjectAudioSnapshot {
        let code = normalize_supported_language(lang).unwrap_or("vi");
        let voice = self.audio.language_voices.get(code);
        ProjectAudioSnapshot {
            language: code.to_owned(),
            engine: voice.map(|v| v.engine.clone()).unwrap_or_default(),
            voice_id: voice.map(|v| v.voice_id.clone()).unwrap_or_default(),
            voice_label: voice.map(|v| v.voice_label.clone()).unwrap_or_default(),
            quick_format: self.audio.quick_format,
            bitrate_kbps: self.audio.bitrate_kbps,
            use_cover: self.audio.use_cover,
            stereo: self.audio.stereo,
            speed: self.audio.speed,
            paragraph_pause_ms: self.audio.paragraph_pause_ms,
            chapter_pause_ms: self.audio.chapter_pause_ms,
            title_pause_ms: self.audio.title_pause_ms,
            device_mode: self.audio.device_mode,
            missing_voice_policy: self.audio.missing_voice_policy,
            include_preface_extras: self.audio.include_preface_extras,
            include_introduction: self.audio.include_introduction,
            include_author_notes: self.audio.include_author_notes,
            output_dir: self.storage.default_output_dir.clone(),
        }
    }

    pub fn snapshot_translation(&self) -> ProjectTranslationSnapshot {
        ProjectTranslationSnapshot {
            target_language: self.translation.target_language.clone(),
            style: self.translation.style,
            glossary_name: self.translation.default_glossary_name.clone(),
            glossary_path: self.translation.default_glossary_path.clone(),
            custom_instructions: self.translation.custom_instructions.clone(),
            export_epub_after_translate: self.translation.export_epub_after_translate,
            auto_audio_after_translate: self.translation.auto_audio_after_translate,
        }
    }
}

pub fn settings_path(root: &Path) -> PathBuf {
    root.join(SETTINGS_FILE)
}

/// Loads `settings-v40.json` if present, rejecting symlinks, oversized files, and invalid JSON.
pub fn load(root: &Path) -> Result<Option<SettingsV40>> {
    let path = settings_path(root);
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            ensure_regular_non_reparse(&meta, &path)?;
            ensure!(
                meta.len() <= MAX_SETTINGS_BYTES,
                "Settings file exceeds maximum size"
            );
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let raw = fs::read_to_string(&path).with_context(|| format!("Read {}", path.display()))?;
    let mut parsed: SettingsV40 =
        serde_json::from_str(&raw).with_context(|| format!("Parse {}", path.display()))?;
    parsed.sanitize();
    Ok(Some(parsed))
}

#[derive(Deserialize)]
struct LegacyPreferences {
    #[serde(default)]
    en: bool,
    #[serde(default)]
    interface_language: Option<String>,
    #[serde(default)]
    engine: String,
    #[serde(default)]
    format: i32,
    #[serde(default)]
    stereo: bool,
    #[serde(default)]
    reduce_motion: bool,
    #[serde(default)]
    input: i32,
    #[serde(default)]
    target: i32,
}

/// Loads `settings-v40.json`, or imports compatible fields read-only from v39 `preferences.json`,
/// or returns `SettingsV40::default()`. Never modifies legacy `preferences.json`.
pub fn load_or_migrate(root: &Path) -> Result<SettingsV40> {
    if let Some(current) = load(root)? {
        return Ok(current);
    }
    let legacy_path = root.join(LEGACY_SETTINGS_FILE);
    if let Ok(meta) = fs::symlink_metadata(&legacy_path)
        && ensure_regular_non_reparse(&meta, &legacy_path).is_ok()
        && meta.len() <= MAX_SETTINGS_BYTES
        && let Ok(raw) = fs::read_to_string(&legacy_path)
        && let Ok(old) = serde_json::from_str::<LegacyPreferences>(&raw)
    {
        let mut settings = SettingsV40::default();
        settings.general.interface_language = old
            .interface_language
            .as_deref()
            .filter(|c| INTERFACE_CODES.contains(c))
            .unwrap_or(if old.en { "en" } else { "vi" })
            .to_owned();
        if old.reduce_motion {
            settings.general.motion_mode = MotionMode::Reduced;
        }
        settings.audio.quick_format = match old.format {
            0 => OutputFormat::Mp3Single.to_quick_format(),
            1 => OutputFormat::M4bBook.to_quick_format(),
            _ => OutputFormat::M4bBook.to_quick_format(),
        };
        settings.audio.stereo = old.stereo;
        let source_code = language_code(old.input).to_owned();
        settings.audio.default_source_language = source_code.clone();
        let engine = clean_single_line(&old.engine, MAX_LINE_CHARS);
        if !engine.is_empty() {
            settings.audio.language_voices.insert(
                source_code,
                LanguageVoiceDefault {
                    engine,
                    voice_id: String::new(),
                    voice_label: String::new(),
                },
            );
        }
        settings.translation.target_language = language_code(old.target).to_owned();
        settings.sanitize();
        return Ok(settings);
    }
    Ok(SettingsV40::default())
}

/// Atomically writes sanitized, credential-free `settings-v40.json` inside `root`.
pub fn save(root: &Path, settings: &SettingsV40) -> Result<()> {
    fs::create_dir_all(root).with_context(|| format!("Create {}", root.display()))?;
    let root_meta = fs::symlink_metadata(root)?;
    ensure!(root_meta.is_dir(), "Workspace root is not a directory");

    let target = settings_path(root);
    if let Ok(meta) = fs::symlink_metadata(&target) {
        ensure_regular_non_reparse(&meta, &target)?;
    }

    let lock_path = root.join(LOCK_FILE);
    if let Ok(meta) = fs::symlink_metadata(&lock_path) {
        ensure_regular_non_reparse(&meta, &lock_path)?;
    }
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("Open {}", lock_path.display()))?;
    lock.lock().context("Lock settings file")?;

    let mut clean = settings.clone();
    clean.sanitize();

    let value = serde_json::to_value(&clean)?;
    validate_no_credentials(&value)?;
    validate_safe_identifiers(&clean)?;

    let bytes = serde_json::to_vec_pretty(&value)?;
    ensure!(
        bytes.len() as u64 <= MAX_SETTINGS_BYTES,
        "Serialized settings exceed maximum size"
    );

    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    tmp.write_all(&bytes)?;
    tmp.write_all(b"\n")?;
    tmp.as_file().sync_all()?;
    tmp.persist(&target)
        .map_err(|e| anyhow::anyhow!("Persist {}: {}", target.display(), e.error))?;
    Ok(())
}

/// Recursively verifies no JSON object contains credential-named keys.
pub fn validate_no_credentials(value: &serde_json::Value) -> Result<()> {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                let lower = k.to_ascii_lowercase();
                if FORBIDDEN_CREDENTIAL_KEYS
                    .iter()
                    .any(|forbidden| lower.contains(forbidden))
                {
                    bail!("Forbidden credential key in settings: {k}");
                }
                validate_no_credentials(v)?;
            }
            Ok(())
        }
        serde_json::Value::Array(items) => {
            for item in items {
                validate_no_credentials(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn validate_safe_identifiers(settings: &SettingsV40) -> Result<()> {
    let fields = [
        settings.storage.library_dir.as_str(),
        settings.storage.default_output_dir.as_str(),
        settings.translation.default_glossary_path.as_str(),
        settings.translation.default_glossary_name.as_str(),
    ];
    for value in fields {
        let lower = value.to_ascii_lowercase();
        ensure!(
            !lower.starts_with("bearer ") && !lower.contains("authorization:"),
            "Unexpected credential header in settings path"
        );
    }
    Ok(())
}

fn ensure_regular_non_reparse(meta: &fs::Metadata, path: &Path) -> Result<()> {
    ensure!(
        meta.is_file() && !meta.file_type().is_symlink(),
        "Unsafe settings path: {}",
        path.display()
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "Unsafe reparse point: {}",
            path.display()
        );
    }
    Ok(())
}

fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    false
}

fn clean_single_line(raw: &str, limit: usize) -> String {
    raw.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect()
}

fn normalize_supported_language(raw: &str) -> Option<&'static str> {
    let primary = raw.trim().split(['-', '_']).next()?;
    SUPPORTED_LANGUAGES
        .iter()
        .copied()
        .find(|code| code.eq_ignore_ascii_case(primary))
}

// ============================================================================
// UI index <-> value conversion helpers (exact match with ui/preferences.slint)
// ============================================================================

pub fn language_index(code: &str) -> i32 {
    normalize_supported_language(code)
        .and_then(|c| SUPPORTED_LANGUAGES.iter().position(|&item| item == c))
        .unwrap_or(0) as i32
}

pub fn language_code(index: i32) -> &'static str {
    SUPPORTED_LANGUAGES
        .get(index as usize)
        .copied()
        .unwrap_or("vi")
}

pub fn bitrate_from_index(index: i32) -> u32 {
    BITRATES_KBPS.get(index as usize).copied().unwrap_or(64)
}

pub fn bitrate_to_index(kbps: u32) -> i32 {
    nearest_u32_index(&BITRATES_KBPS, kbps)
}

pub fn speed_from_index(index: i32) -> f32 {
    SPEEDS.get(index as usize).copied().unwrap_or(1.0)
}

pub fn speed_to_index(speed: f32) -> i32 {
    let target = if speed.is_finite() { speed } else { 1.0 };
    SPEEDS
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (*a - target).abs().total_cmp(&(*b - target).abs()))
        .map_or(3, |(i, _)| i as i32)
}

pub fn paragraph_pause_from_index(index: i32) -> u32 {
    PARAGRAPH_PAUSES_MS
        .get(index as usize)
        .copied()
        .unwrap_or(400)
}

pub fn paragraph_pause_to_index(ms: u32) -> i32 {
    nearest_u32_index(&PARAGRAPH_PAUSES_MS, ms)
}

pub fn chapter_pause_from_index(index: i32) -> u32 {
    CHAPTER_PAUSES_MS
        .get(index as usize)
        .copied()
        .unwrap_or(1200)
}

pub fn chapter_pause_to_index(ms: u32) -> i32 {
    nearest_u32_index(&CHAPTER_PAUSES_MS, ms)
}

pub fn title_pause_from_index(index: i32) -> u32 {
    TITLE_PAUSES_MS.get(index as usize).copied().unwrap_or(700)
}

pub fn title_pause_to_index(ms: u32) -> i32 {
    nearest_u32_index(&TITLE_PAUSES_MS, ms)
}

pub fn cache_days_from_index(index: i32) -> u32 {
    CACHE_RETENTION_DAYS
        .get(index as usize)
        .copied()
        .unwrap_or(30)
}

pub fn cache_days_to_index(days: u32) -> i32 {
    if days == 0 {
        return (CACHE_RETENTION_DAYS.len() - 1) as i32;
    }
    nearest_u32_index(
        &CACHE_RETENTION_DAYS[..CACHE_RETENTION_DAYS.len() - 1],
        days,
    )
}

pub fn cache_limit_from_index(index: i32) -> u32 {
    CACHE_LIMITS_GB.get(index as usize).copied().unwrap_or(30)
}

pub fn cache_limit_to_index(gb: u32) -> i32 {
    nearest_u32_index(&CACHE_LIMITS_GB, gb)
}

fn nearest_u32_index(table: &[u32], value: u32) -> i32 {
    table
        .iter()
        .enumerate()
        .min_by_key(|(_, item)| item.abs_diff(value))
        .map_or(0, |(i, _)| i as i32)
}

// ============================================================================
// Audio cache inspection & Q47 safe cleanup (F13 / F14 / F22)
// ============================================================================

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheSummary {
    pub total_bytes: u64,
    pub protected_bytes: u64,
    pub reclaimable_bytes: u64,
    pub reclaimable_files: usize,
    pub limit_bytes: u64,
}

impl CacheSummary {
    pub fn usage_ratio(&self) -> f32 {
        if self.limit_bytes == 0 {
            return 0.0;
        }
        (self.total_bytes as f64 / self.limit_bytes as f64).clamp(0.0, 1.0) as f32
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheCleanReport {
    pub freed_bytes: u64,
    pub removed_files: usize,
    pub remaining_bytes: u64,
    pub protected_bytes: u64,
}

struct CacheEntry {
    path: PathBuf,
    bytes: u64,
    modified: SystemTime,
    protected: bool,
}

pub fn inspect_audio_cache(
    cache_dir: &Path,
    protected: &HashSet<PathBuf>,
    retention_days: u32,
    limit_gb: u32,
    now: SystemTime,
) -> Result<CacheSummary> {
    let limit_bytes = u64::from(limit_gb.clamp(1, 2048)).saturating_mul(BYTES_PER_GB);
    let entries = collect_cache_entries(cache_dir, protected)?;
    let mut summary = CacheSummary {
        limit_bytes,
        ..Default::default()
    };
    let _ = (retention_days, now);
    for item in entries {
        summary.total_bytes = summary.total_bytes.saturating_add(item.bytes);
        if item.protected {
            summary.protected_bytes = summary.protected_bytes.saturating_add(item.bytes);
        } else {
            summary.reclaimable_bytes = summary.reclaimable_bytes.saturating_add(item.bytes);
            summary.reclaimable_files += 1;
        }
    }
    Ok(summary)
}

/// Cleans eligible intermediate files strictly inside `cache_dir`.
/// - Never follows symlinks or deletes protected active-job files.
/// - `policy_only = true`: removes files older than `retention_days` (when > 0),
///   then oldest non-protected files until `remaining_bytes <= limit_gb`.
/// - `policy_only = false`: manual cleanup (F14), removes all non-protected files.
pub fn clean_audio_cache(
    cache_dir: &Path,
    protected: &HashSet<PathBuf>,
    policy_only: bool,
    retention_days: u32,
    limit_gb: u32,
    now: SystemTime,
) -> Result<CacheCleanReport> {
    let limit_bytes = u64::from(limit_gb.clamp(1, 2048)).saturating_mul(BYTES_PER_GB);
    let entries = collect_cache_entries(cache_dir, protected)?;
    let mut total: u64 = entries.iter().map(|e| e.bytes).sum();
    let protected_bytes: u64 = entries
        .iter()
        .filter(|e| e.protected)
        .map(|e| e.bytes)
        .sum();

    let mut candidates: Vec<CacheEntry> = entries.into_iter().filter(|e| !e.protected).collect();
    candidates.sort_by(|a, b| {
        a.modified
            .cmp(&b.modified)
            .then_with(|| a.path.cmp(&b.path))
    });

    let cutoff = (retention_days > 0)
        .then(|| now.checked_sub(Duration::from_secs(u64::from(retention_days) * 86_400)))
        .flatten();

    let mut freed_bytes: u64 = 0;
    let mut removed_files: usize = 0;
    let mut survivors = Vec::new();

    for entry in candidates {
        let expired = cutoff.is_some_and(|limit| entry.modified < limit);
        if !policy_only || expired {
            if fs::remove_file(&entry.path).is_ok() {
                freed_bytes = freed_bytes.saturating_add(entry.bytes);
                total = total.saturating_sub(entry.bytes);
                removed_files += 1;
            }
        } else {
            survivors.push(entry);
        }
    }

    if policy_only && total > limit_bytes {
        for entry in survivors {
            if total <= limit_bytes {
                break;
            }
            if fs::remove_file(&entry.path).is_ok() {
                freed_bytes = freed_bytes.saturating_add(entry.bytes);
                total = total.saturating_sub(entry.bytes);
                removed_files += 1;
            }
        }
    }

    prune_empty_subdirs(cache_dir);

    Ok(CacheCleanReport {
        freed_bytes,
        removed_files,
        remaining_bytes: total,
        protected_bytes,
    })
}

fn collect_cache_entries(
    cache_dir: &Path,
    protected: &HashSet<PathBuf>,
) -> Result<Vec<CacheEntry>> {
    match fs::symlink_metadata(cache_dir) {
        Ok(meta) => {
            if !meta.is_dir() || is_reparse_or_symlink(&meta) {
                return Ok(Vec::new());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    }
    let normalized_protected: HashSet<PathBuf> = protected
        .iter()
        .map(|p| fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
        .collect();

    let mut out = Vec::new();
    let mut stack = vec![cache_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        for item in read_dir {
            let Ok(entry) = item else { continue };
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if is_reparse_or_symlink(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                let canonical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                let is_protected =
                    protected.contains(&path) || normalized_protected.contains(&canonical);
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                out.push(CacheEntry {
                    path,
                    bytes: meta.len(),
                    modified,
                    protected: is_protected,
                });
            }
        }
    }
    Ok(out)
}

fn prune_empty_subdirs(root: &Path) {
    let Ok(read_dir) = fs::read_dir(root) else {
        return;
    };
    for item in read_dir.flatten() {
        let path = item.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() && !is_reparse_or_symlink(&meta) {
            prune_empty_subdirs(&path);
            let _ = fs::remove_dir(&path);
        }
    }
}

pub fn format_gb(bytes: u64, vi: bool) -> String {
    let gb = bytes as f64 / BYTES_PER_GB as f64;
    let text = format!("{gb:.1}");
    if vi {
        format!("{} GB", text.replace('.', ","))
    } else {
        format!("{text} GB")
    }
}

pub fn format_cache_usage(used_bytes: u64, limit_gb: u32, vi: bool) -> String {
    let gb = used_bytes as f64 / BYTES_PER_GB as f64;
    let num = format!("{gb:.1}");
    let display = if vi { num.replace('.', ",") } else { num };
    format!("{display} / {} GB", limit_gb.clamp(1, 2048))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_noveloud_40_decisions() {
        let s = SettingsV40::default();
        assert_eq!(s.schema_version, 1);
        assert_eq!(s.general.interface_language, "vi");
        assert_eq!(s.general.motion_mode, MotionMode::FollowSystem);
        assert!(!s.general.reduce_motion());
        assert_eq!(s.general.close_behavior, CloseBehavior::Ask);
        assert!(s.general.notify_on_finish);

        // Q12 / prompt: quick-format=1 M4B, 0 MP3 single, 2 MP3 chapters
        assert_eq!(s.audio.quick_format, 1);
        assert_eq!(s.audio.output_format(), OutputFormat::M4bBook);
        assert_eq!(OutputFormat::from_quick_format(0), OutputFormat::Mp3Single);
        assert_eq!(OutputFormat::from_quick_format(1), OutputFormat::M4bBook);
        assert_eq!(
            OutputFormat::from_quick_format(2),
            OutputFormat::Mp3Chapters
        );
        assert_eq!(s.audio.bitrate_kbps, 64);
        assert!(s.audio.use_cover);
        assert_eq!(s.audio.speed, 1.0);
        assert_eq!(s.audio.paragraph_pause_ms, 400);
        assert_eq!(s.audio.chapter_pause_ms, 1200);
        assert_eq!(s.audio.title_pause_ms, 700);
        assert_eq!(s.audio.device_mode, DeviceMode::Auto);
        assert_eq!(s.audio.missing_voice_policy, MissingVoicePolicy::Ask);

        // Q17 / Q18
        assert_eq!(s.translation.target_language, "vi");
        assert_eq!(s.translation.style, TranslationStyle::Auto);
        assert!(s.translation.export_epub_after_translate);
        assert!(!s.translation.auto_audio_after_translate);

        // Q47: 30 days / 30 GB
        assert_eq!(s.storage.cache_retention_days, 30);
        assert_eq!(s.storage.cache_limit_gb, 30);

        // Q44 / MCP defaults off
        assert!(!s.advanced.parallel_independent_books);
        assert!(!s.advanced.mcp_allow_controls);
        assert!(!s.advanced.mcp_allow_text);
    }

    #[test]
    fn atomic_save_and_load_roundtrip_without_credentials() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();

        let mut s = SettingsV40::default();
        s.general.interface_language = "en".into();
        s.general.motion_mode = MotionMode::Reduced;
        s.general.close_behavior = CloseBehavior::MinimizeToTray;
        s.general.notify_on_finish = false;

        s.audio.set_output_format(OutputFormat::Mp3Chapters);
        assert_eq!(s.audio.quick_format, 2);
        s.audio.bitrate_kbps = 128;
        s.audio.speed = 1.25;
        s.audio.paragraph_pause_ms = 600;
        s.audio.chapter_pause_ms = 1600;
        s.audio.title_pause_ms = 1000;
        s.audio.device_mode = DeviceMode::Gpu;
        s.audio.missing_voice_policy = MissingVoicePolicy::ReuseSupporting;
        s.audio
            .set_voice_for_language("vi", "OmniVoice · Native", "minh-anh", "Minh Anh")?;
        s.audio
            .set_voice_for_language("en", "kokoro", "af_heart", "Iris")?;

        s.translation.target_language = "ja".into();
        s.translation.style = TranslationStyle::XianxiaFantasy;
        s.translation.default_glossary_name = "Hải đăng".into();
        s.translation.custom_instructions = "Giữ cách xưng hô nhất quán.".into();
        s.translation.export_epub_after_translate = true;
        s.translation.auto_audio_after_translate = true;

        s.storage.library_dir = "D:/_dev/Noveloud/Data/Books".into();
        s.storage.default_output_dir = "D:/_dev/Noveloud/Temp/Audiobooks".into();
        s.storage.cache_retention_days = 14;
        s.storage.cache_limit_gb = 50;

        s.advanced.parallel_independent_books = true;
        s.advanced.mcp_allow_controls = true;
        s.advanced.mcp_allow_text = false;

        save(root, &s)?;

        let path = settings_path(root);
        assert!(path.is_file());
        let raw = fs::read_to_string(&path)?;
        let parsed_val: serde_json::Value = serde_json::from_str(&raw)?;
        validate_no_credentials(&parsed_val)?;

        // Ensure no stray temp files were left behind next to settings-v40.json.
        let file_names: Vec<String> = fs::read_dir(root)?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(file_names.iter().any(|n| n == SETTINGS_FILE));
        assert!(
            !file_names.iter().any(|n| n.starts_with(".tmp")),
            "Unexpected temp files left in workspace: {file_names:?}"
        );

        let loaded = load(root)?.expect("saved settings should load");
        assert_eq!(loaded, s);
        assert!(loaded.general.reduce_motion());
        // Interface language stays independent of book/TTS/translation languages.
        assert_eq!(loaded.general.interface_language, "en");
        assert_eq!(loaded.audio.default_source_language, "vi");
        assert_eq!(loaded.translation.target_language, "ja");
        Ok(())
    }

    #[test]
    fn sanitize_clamps_invalid_values_and_rejects_credential_keys() -> Result<()> {
        let mut s = SettingsV40::default();
        s.general.interface_language = "xx-bogus".into();
        s.audio.quick_format = 99;
        s.audio.bitrate_kbps = 9999;
        s.audio.speed = f32::NAN;
        s.audio.paragraph_pause_ms = 999_999;
        s.audio.default_source_language = "bad".into();
        s.translation.target_language = "bad".into();
        s.storage.cache_retention_days = 99_999;
        s.storage.cache_limit_gb = 0;
        s.storage.default_output_dir = "D:/Out\0\nInjected".into();
        s.sanitize();

        assert_eq!(s.general.interface_language, "vi");
        assert_eq!(s.audio.quick_format, 1);
        assert_eq!(s.audio.bitrate_kbps, 320);
        assert_eq!(s.audio.speed, 1.0);
        assert_eq!(s.audio.paragraph_pause_ms, 5000);
        assert_eq!(s.audio.default_source_language, "vi");
        assert_eq!(s.translation.target_language, "vi");
        assert_eq!(s.storage.cache_retention_days, 3650);
        assert_eq!(s.storage.cache_limit_gb, 1);
        assert_eq!(s.storage.default_output_dir, "D:/OutInjected");

        let bad_json = serde_json::json!({
            "schema_version": 1,
            "nested": { "api_key": "should-never-be-here" }
        });
        assert!(validate_no_credentials(&bad_json).is_err());

        let bearer_settings = {
            let mut x = SettingsV40::default();
            x.storage.default_output_dir = "Bearer sk-123456".into();
            x
        };
        let dir = tempfile::tempdir()?;
        assert!(save(dir.path(), &bearer_settings).is_err());
        Ok(())
    }

    #[test]
    fn project_snapshots_are_isolated_from_workspace_defaults() -> Result<()> {
        let mut defaults = SettingsV40::default();
        defaults.audio.set_output_format(OutputFormat::M4bBook);
        defaults
            .audio
            .set_voice_for_language("vi", "omnivoice", "minh-anh", "Minh Anh")?;
        defaults.storage.default_output_dir = "D:/Audiobooks".into();
        defaults.translation.style = TranslationStyle::LightNovel;

        let mut book_audio = defaults.snapshot_audio_for_language("vi");
        let mut book_trans = defaults.snapshot_translation();

        // Book applies local override; global defaults remain untouched.
        book_audio.quick_format = OutputFormat::Mp3Chapters.to_quick_format();
        book_audio.speed = 1.5;
        book_audio.output_dir = "D:/CustomBookOut".into();
        book_trans.style = TranslationStyle::Literal;

        assert_eq!(defaults.audio.quick_format, 1);
        assert_eq!(defaults.audio.speed, 1.0);
        assert_eq!(defaults.storage.default_output_dir, "D:/Audiobooks");
        assert_eq!(defaults.translation.style, TranslationStyle::LightNovel);

        // Changing global defaults later does not affect the captured project snapshots.
        defaults.audio.set_output_format(OutputFormat::Mp3Single);
        defaults.audio.bitrate_kbps = 192;
        assert_eq!(book_audio.quick_format, 2);
        assert_eq!(book_audio.bitrate_kbps, 64);
        assert_eq!(book_audio.voice_id, "minh-anh");
        Ok(())
    }

    #[test]
    fn migrates_legacy_v39_preferences_without_modifying_old_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let legacy_json = r#"{
            "en": false,
            "interface_language": "ja",
            "size": 16.0,
            "follow": true,
            "source": true,
            "continuous": false,
            "engine": "omnivoice",
            "format": 0,
            "stereo": true,
            "reduce_motion": true,
            "input": 1,
            "target": 0
        }"#;
        let legacy_path = root.join(LEGACY_SETTINGS_FILE);
        fs::write(&legacy_path, legacy_json)?;

        let migrated = load_or_migrate(root)?;
        assert_eq!(migrated.general.interface_language, "ja");
        assert_eq!(migrated.general.motion_mode, MotionMode::Reduced);
        assert_eq!(migrated.audio.quick_format, 0);
        assert!(migrated.audio.stereo);
        assert_eq!(migrated.audio.default_source_language, "en");
        assert_eq!(
            migrated
                .audio
                .voice_for_language("en")
                .map(|v| v.engine.as_str()),
            Some("omnivoice")
        );
        assert_eq!(migrated.translation.target_language, "vi");
        assert_eq!(migrated.storage.cache_retention_days, 30);
        assert_eq!(migrated.storage.cache_limit_gb, 30);

        // Legacy file untouched, v40 file not created until explicitly saved.
        assert_eq!(fs::read_to_string(&legacy_path)?, legacy_json);
        assert!(!settings_path(root).exists());
        Ok(())
    }

    #[test]
    fn ui_index_roundtrips_match_presets() {
        for (i, &kbps) in BITRATES_KBPS.iter().enumerate() {
            assert_eq!(bitrate_from_index(i as i32), kbps);
            assert_eq!(bitrate_to_index(kbps), i as i32);
        }
        for (i, &spd) in SPEEDS.iter().enumerate() {
            assert_eq!(speed_from_index(i as i32), spd);
            assert_eq!(speed_to_index(spd), i as i32);
        }
        for (i, &ms) in PARAGRAPH_PAUSES_MS.iter().enumerate() {
            assert_eq!(paragraph_pause_from_index(i as i32), ms);
            assert_eq!(paragraph_pause_to_index(ms), i as i32);
        }
        for (i, &ms) in CHAPTER_PAUSES_MS.iter().enumerate() {
            assert_eq!(chapter_pause_from_index(i as i32), ms);
            assert_eq!(chapter_pause_to_index(ms), i as i32);
        }
        for (i, &ms) in TITLE_PAUSES_MS.iter().enumerate() {
            assert_eq!(title_pause_from_index(i as i32), ms);
            assert_eq!(title_pause_to_index(ms), i as i32);
        }
        for (i, &days) in CACHE_RETENTION_DAYS.iter().enumerate() {
            assert_eq!(cache_days_from_index(i as i32), days);
            assert_eq!(cache_days_to_index(days), i as i32);
        }
        for (i, &gb) in CACHE_LIMITS_GB.iter().enumerate() {
            assert_eq!(cache_limit_from_index(i as i32), gb);
            assert_eq!(cache_limit_to_index(gb), i as i32);
        }
        assert_eq!(language_index("vi"), 0);
        assert_eq!(language_index("en-US"), 1);
        assert_eq!(language_code(0), "vi");
        assert_eq!(language_code(1), "en");
    }

    #[test]
    fn cache_cleanup_preserves_protected_and_enforces_manual_and_policy_clean() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cache = dir.path().join("audio-cache");
        let done_dir = cache.join("book-done");
        let active_dir = cache.join("book-active");
        fs::create_dir_all(&done_dir)?;
        fs::create_dir_all(&active_dir)?;

        let old_clip = done_dir.join("ch01.flac");
        let active_wav = active_dir.join("ch02.wav");
        fs::write(&old_clip, vec![1u8; 4096])?;
        fs::write(&active_wav, vec![2u8; 2048])?;

        let mut protected = HashSet::new();
        protected.insert(active_wav.clone());

        let now = SystemTime::now();
        let summary = inspect_audio_cache(&cache, &protected, 30, 30, now)?;
        assert_eq!(summary.total_bytes, 6144);
        assert_eq!(summary.protected_bytes, 2048);
        assert_eq!(summary.reclaimable_bytes, 4096);
        assert_eq!(summary.reclaimable_files, 1);

        // Policy-only cleanup when within 30 days and 30 GB keeps everything.
        let noop = clean_audio_cache(&cache, &protected, true, 30, 30, now)?;
        assert_eq!(noop.removed_files, 0);
        assert!(old_clip.exists());
        assert!(active_wav.exists());

        // Simulated clock +31 days expires completed clip while preserving protected active WAV.
        let future = now + Duration::from_secs(31 * 86_400);
        let expired = clean_audio_cache(&cache, &protected, true, 30, 30, future)?;
        assert_eq!(expired.removed_files, 1);
        assert_eq!(expired.freed_bytes, 4096);
        assert_eq!(expired.remaining_bytes, 2048);
        assert!(!old_clip.exists());
        assert!(active_wav.exists());

        // Manual cleanup removes newly created non-protected files, never protected ones.
        let fresh_clip = done_dir.join("ch03.flac");
        fs::create_dir_all(&done_dir)?;
        fs::write(&fresh_clip, vec![3u8; 1024])?;
        let manual = clean_audio_cache(&cache, &protected, false, 30, 30, now)?;
        assert_eq!(manual.removed_files, 1);
        assert_eq!(manual.freed_bytes, 1024);
        assert_eq!(manual.remaining_bytes, 2048);
        assert!(!fresh_clip.exists());
        assert!(active_wav.exists());

        assert_eq!(format_cache_usage(12_884_901_888, 30, true), "12,0 / 30 GB");
        assert_eq!(
            format_cache_usage(12_884_901_888, 30, false),
            "12.0 / 30 GB"
        );
        Ok(())
    }
}
