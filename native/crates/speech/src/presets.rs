//! Safe listing, management, and deletion of user voice presets.
//!
//! Mirrors `story_audiobook.speech.omni_presets` and `web.omni_upload` safety contracts:
//! - Read-only scanning for grouped, manual, and legacy user presets (`PresetStore::list_user_presets`).
//! - Built-in engine presets are strictly read-only and never modified or deleted.
//! - In-use locks (`VoiceInUseRegistry` leases + `PresetLockCheck`) fail closed and block
//!   mutation or deletion of presets referenced by projects or active jobs.
//! - Atomic staging, per-root `.omni-write.lock` serialization, `.omni-journal.json` crash
//!   recovery, optimistic `expected_revision` concurrency, and preservation of unrelated
//!   custom files, custom JSON metadata keys, `.legacy-backup`, and distinct `base.wav`.

use crate::sha256::{random_hex_32, sha256_file_hex, sha256_hex};
use crate::types::{
    Voice, VoiceEmotion, clean_absolute, has_control_chars, is_reparse_or_symlink,
    is_valid_lang_tag, language_matches, normalize_language_tag, normalize_supported_languages,
};
use crate::wav::validate_wav_source;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PRESET_FORMAT: &str = "grouped";
const PRESET_VERSION: u64 = 1;
const DEFAULT_MANUAL_LANGUAGE: &str = "vi";
const BACKUP_DIR_NAME: &str = ".legacy-backup";
const DELETED_ARCHIVE_DIR_NAME: &str = ".deleted-presets";
const JOURNAL_FILE_NAME: &str = ".omni-journal.json";
const WRITE_LOCK_FILE: &str = ".omni-write.lock";
const WRITE_LOCK_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_LOCK_STALE_SECS: u64 = 60;

const BUILTIN_MODEL_MARKERS: &[&str] = &[
    "voices.bin",
    "tokens.txt",
    "espeak-ng-data",
    "onnx_update",
    "onnx_int8",
    "voice_styles",
    "audio_tokenizer",
    "voices_v3_turbo.json",
];

const WINDOWS_FORBIDDEN_CHARS: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON",
    "PRN",
    "AUX",
    "NUL",
    "CONIN$",
    "CONOUT$",
    "COM1",
    "COM2",
    "COM3",
    "COM4",
    "COM5",
    "COM6",
    "COM7",
    "COM8",
    "COM9",
    "LPT1",
    "LPT2",
    "LPT3",
    "LPT4",
    "LPT5",
    "LPT6",
    "LPT7",
    "LPT8",
    "LPT9",
    "COM\u{00b9}",
    "COM\u{00b2}",
    "COM\u{00b3}",
    "LPT\u{00b9}",
    "LPT\u{00b2}",
    "LPT\u{00b3}",
];

/// Distinguishes read-only engine-shipped presets from user-managed presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetOrigin {
    BuiltIn,
    User,
}

/// On-disk storage format of a user voice preset folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetKind {
    Grouped,
    Manual,
    Legacy,
}

impl PresetKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Grouped => "grouped",
            Self::Manual => "manual",
            Self::Legacy => "legacy",
        }
    }
}

/// Clip counts available on a user preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetSamplesSummary {
    pub neutral: usize,
    pub happy: bool,
    pub sad: bool,
    pub angry: bool,
}

/// Read-only view of a user voice preset in a [`PresetStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserPreset {
    pub id: String,
    pub label: String,
    pub language: String,
    pub supported_languages: Vec<String>,
    pub origin: PresetOrigin,
    pub kind: PresetKind,
    pub folder_name: String,
    pub preview: PathBuf,
    pub revision: String,
    pub audio_revision: String,
    pub description: String,
    pub sample_text: String,
    pub samples: PresetSamplesSummary,
    pub variants: Vec<Voice>,
}

impl UserPreset {
    /// Converts the base preset into a [`Voice`] entry compatible with [`crate::TtsWorker`].
    pub fn to_base_voice(&self) -> Voice {
        Voice {
            id: self.id.clone(),
            label: self.label.clone(),
            language: self.language.clone(),
            description: self.description.clone(),
            sample_text: self.sample_text.clone(),
            preview: Some(self.preview.clone()),
            base_voice_id: String::new(),
            emotion: String::new(),
            audio_revision: self.audio_revision.clone(),
            supported_languages: self.supported_languages.clone(),
        }
    }
}

/// Unified catalog entry distinguishing built-in engine presets from user presets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetEntry {
    pub origin: PresetOrigin,
    pub voice: Voice,
    pub revision: Option<String>,
    pub kind: Option<PresetKind>,
    pub folder_name: Option<String>,
    pub samples: Option<PresetSamplesSummary>,
}

/// Operation kind passed to [`PresetLockCheck`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetMutationOp {
    Update,
    Delete,
}

/// Result returned by [`PresetLockCheck::check_preset_mutation`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresetLockStatus {
    Available,
    InUse { reason: String },
}

/// External in-use lock / reference verifier for user preset mutations and deletions.
///
/// Implementors should inspect project assignments, locked speaker roles, and active
/// synthesis jobs, returning `Err` if library state cannot be verified (fail-closed).
pub trait PresetLockCheck {
    fn check_preset_mutation(
        &self,
        voice_id: &str,
        related_ids: &[String],
        op: PresetMutationOp,
    ) -> Result<PresetLockStatus>;
}

/// Default [`PresetLockCheck`] when no external project database check is attached.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoExternalLocks;

impl PresetLockCheck for NoExternalLocks {
    fn check_preset_mutation(
        &self,
        _voice_id: &str,
        _related_ids: &[String],
        _op: PresetMutationOp,
    ) -> Result<PresetLockStatus> {
        Ok(PresetLockStatus::Available)
    }
}

/// Thread-safe in-process registry tracking voices currently locked by active synthesis or UI tasks.
#[derive(Debug, Default)]
pub struct VoiceInUseRegistry {
    counts: Mutex<HashMap<String, usize>>,
}

impl VoiceInUseRegistry {
    /// Creates an empty [`VoiceInUseRegistry`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires an RAII in-use lease for every non-empty ID in `voice_ids`.
    ///
    /// While the returned [`VoiceInUseLease`] is alive, [`PresetStore::update_user_preset`]
    /// and [`PresetStore::delete_user_preset`] refuse mutations touching those IDs.
    pub fn acquire(self: &Arc<Self>, voice_ids: &[&str]) -> VoiceInUseLease {
        let mut acquired = Vec::new();
        if let Ok(mut map) = self.counts.lock() {
            for &raw in voice_ids {
                let id = raw.trim();
                if id.is_empty() {
                    continue;
                }
                *map.entry(id.to_string()).or_insert(0) += 1;
                acquired.push(id.to_string());
            }
        }
        VoiceInUseLease {
            registry: Arc::clone(self),
            ids: acquired,
        }
    }

    /// Returns `true` if `voice_id` currently holds at least one active in-use lease.
    pub fn is_in_use(&self, voice_id: &str) -> bool {
        let clean = voice_id.trim();
        !clean.is_empty()
            && self
                .counts
                .lock()
                .ok()
                .is_some_and(|map| map.get(clean).copied().unwrap_or(0) > 0)
    }

    /// Returns the first ID from `candidates` that is currently leased, if any.
    pub fn first_locked(&self, candidates: &[String]) -> Option<String> {
        let map = self.counts.lock().ok()?;
        candidates
            .iter()
            .find(|id| map.get(id.as_str()).copied().unwrap_or(0) > 0)
            .cloned()
    }
}

/// RAII lease returned by [`VoiceInUseRegistry::acquire`].
pub struct VoiceInUseLease {
    registry: Arc<VoiceInUseRegistry>,
    ids: Vec<String>,
}

impl Drop for VoiceInUseLease {
    fn drop(&mut self) {
        if let Ok(mut map) = self.registry.counts.lock() {
            for id in &self.ids {
                if let Some(count) = map.get_mut(id) {
                    if *count <= 1 {
                        map.remove(id);
                    } else {
                        *count -= 1;
                    }
                }
            }
        }
    }
}

/// Parameters for [`PresetStore::create_user_preset`].
#[derive(Debug, Clone)]
pub struct CreateUserPresetRequest<'a> {
    pub name: &'a str,
    pub language: &'a str,
    pub neutral_wavs: &'a [&'a Path],
    pub happy_wav: Option<&'a Path>,
    pub sad_wav: Option<&'a Path>,
    pub angry_wav: Option<&'a Path>,
    pub supported_languages: Option<&'a [&'a str]>,
}

impl<'a> CreateUserPresetRequest<'a> {
    /// Minimal constructor with preset `name`, `language`, and `neutral_wavs`.
    pub fn new(name: &'a str, language: &'a str, neutral_wavs: &'a [&'a Path]) -> Self {
        Self {
            name,
            language,
            neutral_wavs,
            happy_wav: None,
            sad_wav: None,
            angry_wav: None,
            supported_languages: None,
        }
    }
}

/// Parameters for [`PresetStore::update_user_preset`].
#[derive(Debug, Clone, Default)]
pub struct UpdateUserPresetRequest<'a> {
    pub name: Option<&'a str>,
    pub expected_revision: Option<&'a str>,
    pub neutral_wavs: Option<&'a [&'a Path]>,
    pub primary_neutral: Option<usize>,
    pub happy_wav: Option<&'a Path>,
    pub sad_wav: Option<&'a Path>,
    pub angry_wav: Option<&'a Path>,
    pub remove_emotions: &'a [VoiceEmotion],
    pub supported_languages: Option<&'a [&'a str]>,
}

/// Outcome returned by [`PresetStore::delete_user_preset`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletePresetOutcome {
    pub id: String,
    pub remaining_user_presets: usize,
    pub archived_to: PathBuf,
}

/// Safe filesystem manager for user-created voice preset folders (grouped, manual, legacy).
///
/// Never mutates built-in model directories, built-in preset IDs, `.legacy-backup`,
/// or unrelated custom files/folders.
#[derive(Debug, Clone)]
pub struct PresetStore {
    root: PathBuf,
    built_in_ids: HashSet<String>,
    usage_registry: Option<Arc<VoiceInUseRegistry>>,
}

impl PresetStore {
    /// Opens a validated user preset root directory (which does not need to exist yet).
    ///
    /// Rejects symlinks, non-directory paths, and directories containing built-in TTS model files.
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        let abs = clean_absolute(root.as_ref())?;
        ensure!(
            !is_reparse_or_symlink(&abs),
            "User preset root must not be a symlink or reparse point: {}",
            abs.display()
        );
        if abs.exists() {
            ensure!(
                abs.is_dir(),
                "User preset root is not a directory: {}",
                abs.display()
            );
            for marker in BUILTIN_MODEL_MARKERS {
                ensure!(
                    !abs.join(marker).exists(),
                    "Refusing to open built-in model directory as user preset store: {}",
                    abs.display()
                );
            }
        }
        Ok(Self {
            root: abs,
            built_in_ids: HashSet::new(),
            usage_registry: None,
        })
    }

    /// Registers built-in voice IDs that this store must treat as read-only and refuse to modify or delete.
    pub fn with_built_in_ids<I, S>(mut self, ids: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.built_in_ids.extend(ids.into_iter().map(Into::into));
        self
    }

    /// Attaches an in-process [`VoiceInUseRegistry`] checked before updates and deletions.
    pub fn with_usage_registry(mut self, registry: Arc<VoiceInUseRegistry>) -> Self {
        self.usage_registry = Some(registry);
        self
    }

    /// Returns the normalized absolute root path of this user preset store.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn resolved_user_presets(&self) -> Result<Vec<ResolvedPreset>> {
        if !self.root.exists() {
            return Ok(Vec::new());
        }
        resolve_all_presets(&self.root)
    }

    /// Lists all active user base presets read-only, sorted deterministically by folder name.
    pub fn list_user_presets(&self) -> Result<Vec<UserPreset>> {
        let resolved = self.resolved_user_presets()?;
        Ok(resolved.iter().map(UserPreset::from).collect())
    }

    /// Lists base voices and sample availability in catalog order for display only.
    /// Use [`Self::get_user_preset`] to hash the samples and obtain a revision before editing.
    pub fn list_user_preset_summaries(&self) -> Result<Vec<(Voice, PresetSamplesSummary)>> {
        Ok(self
            .resolved_user_presets()?
            .into_iter()
            .map(|preset| {
                let samples = preset.samples();
                (preset.base, samples)
            })
            .collect())
    }

    /// Returns display-only (ID, label) pairs in catalog order for the requested language.
    /// Skips hashing samples for edit revisions. Use [`Self::list_user_presets`] for full presets.
    pub fn list_base_voice_choices(&self, language: &str) -> Result<Vec<(String, String)>> {
        Ok(self
            .resolved_user_presets()?
            .into_iter()
            .map(|preset| preset.base)
            .filter(|voice| voice.supports_language(language))
            .map(|voice| (voice.id, voice.label))
            .collect())
    }

    /// Lists flattened user voices (base voices followed by emotion variants) read-only,
    /// optionally filtered by `language`.
    pub fn list_user_voices(&self, language: Option<&str>) -> Result<Vec<Voice>> {
        let presets = self.list_user_presets()?;
        let mut bases = Vec::with_capacity(presets.len());
        let mut variants = Vec::new();
        for preset in presets {
            let base = preset.to_base_voice();
            if language.is_none_or(|lang| base.supports_language(lang)) {
                bases.push(base);
            }
            for var in preset.variants {
                if language.is_none_or(|lang| var.supports_language(lang)) {
                    variants.push(var);
                }
            }
        }
        bases.extend(variants);
        Ok(bases)
    }

    /// Combines read-only built-in engine presets with active user presets into one catalog,
    /// preserving built-in vs user origin metadata.
    pub fn list_all_presets(
        &self,
        built_in_voices: &[Voice],
        language: Option<&str>,
    ) -> Result<Vec<PresetEntry>> {
        let mut out = Vec::new();
        for voice in built_in_voices {
            if language.is_none_or(|lang| voice.supports_language(lang)) {
                out.push(PresetEntry {
                    origin: PresetOrigin::BuiltIn,
                    voice: voice.clone(),
                    revision: None,
                    kind: None,
                    folder_name: None,
                    samples: None,
                });
            }
        }
        for preset in self.list_user_presets()? {
            let voice = preset.to_base_voice();
            if language.is_none_or(|lang| voice.supports_language(lang)) {
                out.push(PresetEntry {
                    origin: PresetOrigin::User,
                    voice,
                    revision: Some(preset.revision),
                    kind: Some(preset.kind),
                    folder_name: Some(preset.folder_name),
                    samples: Some(preset.samples),
                });
            }
        }
        Ok(out)
    }

    /// Reads one user base preset and its current revision token by `voice_id` without mutating disk.
    pub fn get_user_preset(&self, voice_id: &str) -> Result<UserPreset> {
        let clean_id = validate_voice_id_arg(voice_id)?;
        ensure!(
            !self.built_in_ids.contains(clean_id),
            "Preset {clean_id:?} is a built-in preset, not a user preset"
        );
        ensure!(self.root.exists(), "User preset {clean_id:?} not found");
        let resolved = resolve_all_presets(&self.root)?;
        let found = resolved
            .iter()
            .find(|p| p.base.id == clean_id)
            .ok_or_else(|| anyhow::anyhow!("User preset {clean_id:?} not found"))?;
        Ok(UserPreset::from(found))
    }

    /// Atomically creates a new grouped user preset folder and returns its metadata.
    pub fn create_user_preset(&self, req: CreateUserPresetRequest<'_>) -> Result<UserPreset> {
        let clean_name = validate_preset_name(req.name)?;
        let norm_lang = normalize_language_tag(req.language)?;
        let norm_supported = match req.supported_languages {
            Some(langs) => Some(normalize_supported_languages(langs.iter().copied())?),
            None => None,
        };

        ensure!(
            !req.neutral_wavs.is_empty(),
            "User preset must include at least one neutral WAV file"
        );
        let mut neutral_sources = Vec::with_capacity(req.neutral_wavs.len());
        for &p in req.neutral_wavs {
            let abs = clean_absolute(p)?;
            validate_wav_source(&abs)?;
            neutral_sources.push(abs);
        }

        let mut optional_sources: Vec<(VoiceEmotion, PathBuf)> = Vec::new();
        for (emo, maybe_path) in [
            (VoiceEmotion::Happy, req.happy_wav),
            (VoiceEmotion::Sad, req.sad_wav),
            (VoiceEmotion::Angry, req.angry_wav),
        ] {
            if let Some(p) = maybe_path {
                let abs = clean_absolute(p)?;
                validate_wav_source(&abs)?;
                optional_sources.push((emo, abs));
            }
        }

        if self.root.exists() {
            let key = name_key(&clean_name);
            let existing = existing_name_keys(&self.root, &HashSet::new(), None);
            let target = self.root.join(&clean_name);
            ensure!(
                !existing.contains(&key) && !path_exists_or_link(&target),
                "A voice preset named {:?} already exists",
                clean_name
            );
        } else {
            fs::create_dir_all(&self.root)?;
        }

        let base_id = random_hex_32();
        ensure!(
            !self.built_in_ids.contains(&base_id),
            "Generated voice ID collided with built-in voice ID"
        );

        let neutral_extra_names: Vec<String> = (2..=neutral_sources.len())
            .map(|i| format!("neutral-{i}.wav"))
            .collect();

        let mut samples_map = Map::new();
        let mut neutral_obj = Map::new();
        neutral_obj.insert("file".into(), Value::String("neutral.wav".into()));
        neutral_obj.insert(
            "id".into(),
            Value::String(derived_variant_id(&base_id, "neutral")),
        );
        neutral_obj.insert("sample_text".into(), Value::String(String::new()));
        if !neutral_extra_names.is_empty() {
            neutral_obj.insert("extra_files".into(), json!(neutral_extra_names));
        }
        samples_map.insert("neutral".into(), Value::Object(neutral_obj));

        for (emo, _) in &optional_sources {
            let mut emo_obj = Map::new();
            emo_obj.insert("file".into(), Value::String(format!("{emo}.wav")));
            emo_obj.insert(
                "id".into(),
                Value::String(derived_variant_id(&base_id, emo.as_str())),
            );
            emo_obj.insert("sample_text".into(), Value::String(String::new()));
            samples_map.insert(emo.as_str().into(), Value::Object(emo_obj));
        }

        let mut manifest = Map::new();
        manifest.insert("format".into(), Value::String(PRESET_FORMAT.into()));
        manifest.insert("version".into(), Value::Number(PRESET_VERSION.into()));
        manifest.insert("id".into(), Value::String(base_id.clone()));
        manifest.insert("label".into(), Value::String(clean_name.clone()));
        manifest.insert("language".into(), Value::String(norm_lang));
        manifest.insert("description".into(), Value::String(String::new()));
        manifest.insert("sample_text".into(), Value::String(String::new()));
        manifest.insert("base_audio".into(), Value::String("neutral.wav".into()));
        manifest.insert("samples".into(), Value::Object(samples_map));
        if let Some(langs) = norm_supported {
            manifest.insert("supported_languages".into(), json!(langs));
        }

        let staged = self.root.join(format!(".creating-{}", random_hex_32()));
        let mut staged_guard = TempDirCleanup::new(staged.clone());
        fs::create_dir(&staged)?;
        fs::copy(&neutral_sources[0], staged.join("neutral.wav"))?;
        for (idx, extra) in neutral_sources.iter().enumerate().skip(1) {
            fs::copy(extra, staged.join(format!("neutral-{}.wav", idx + 1)))?;
        }
        for (emo, src) in &optional_sources {
            fs::copy(src, staged.join(format!("{emo}.wav")))?;
        }
        write_grouped_manifest(&staged, &manifest)?;

        {
            let _lock = RootWriteLock::acquire(&self.root)?;
            recover_interrupted_journal(&self.root)?;
            cleanup_stale_staging_dirs(&self.root);
            let key = name_key(&clean_name);
            let existing = existing_name_keys(&self.root, &HashSet::new(), None);
            let target = self.root.join(&clean_name);
            ensure!(
                !existing.contains(&key) && !path_exists_or_link(&target),
                "A voice preset named {:?} already exists",
                clean_name
            );
            fs::rename(&staged, &target).with_context(|| {
                format!(
                    "Failed to publish user preset {:?} at {}",
                    clean_name,
                    target.display()
                )
            })?;
            staged_guard.disarm();
        }

        self.get_user_preset(&base_id)
    }

    /// Atomically updates an existing user preset while respecting built-in protection,
    /// in-use locks, optimistic revision checks, custom files/JSON keys, and `.legacy-backup`.
    pub fn update_user_preset(
        &self,
        voice_id: &str,
        req: UpdateUserPresetRequest<'_>,
        lock_check: &dyn PresetLockCheck,
    ) -> Result<UserPreset> {
        let clean_id = validate_voice_id_arg(voice_id)?;
        ensure!(
            !self.built_in_ids.contains(clean_id),
            "Cannot modify built-in preset {clean_id:?}"
        );
        let clean_expected_rev = validate_expected_revision_arg(req.expected_revision)?;
        let clean_new_name = req.name.map(validate_preset_name).transpose()?;
        let norm_supported = req
            .supported_languages
            .map(|langs| normalize_supported_languages(langs.iter().copied()))
            .transpose()?;

        let mut remove_set = HashSet::new();
        for &emo in req.remove_emotions {
            ensure!(
                emo != VoiceEmotion::Neutral,
                "Cannot remove the required neutral emotion sample"
            );
            remove_set.insert(emo);
        }

        // The preset revision does not cover external inputs. Pin their bytes before
        // waiting for the write lock, even if another valid WAV replaces the file.
        let mut replacement_hashes = HashMap::new();
        let mut replacement_source = |path: &Path| -> Result<PathBuf> {
            let abs = clean_absolute(path)?;
            if let std::collections::hash_map::Entry::Vacant(entry) =
                replacement_hashes.entry(abs.clone())
            {
                validate_wav_source(&abs)?;
                entry.insert(sha256_file_hex(&abs)?);
            }
            Ok(abs)
        };
        let mut replacement_samples: HashMap<VoiceEmotion, Vec<PathBuf>> = HashMap::new();
        if let Some(neutrals) = req.neutral_wavs {
            ensure!(
                !neutrals.is_empty(),
                "neutral_wavs must contain at least one WAV file"
            );
            ensure!(
                req.primary_neutral.is_none(),
                "Cannot combine neutral_wavs replacement with primary_neutral promotion"
            );
            let mut paths = Vec::with_capacity(neutrals.len());
            for &p in neutrals {
                paths.push(replacement_source(p)?);
            }
            replacement_samples.insert(VoiceEmotion::Neutral, paths);
        }
        for (emo, maybe_path) in [
            (VoiceEmotion::Happy, req.happy_wav),
            (VoiceEmotion::Sad, req.sad_wav),
            (VoiceEmotion::Angry, req.angry_wav),
        ] {
            if let Some(p) = maybe_path {
                ensure!(
                    !remove_set.contains(&emo),
                    "Cannot simultaneously update and remove emotion {emo}"
                );
                replacement_samples.insert(emo, vec![replacement_source(p)?]);
            }
        }
        if let Some(primary) = req.primary_neutral {
            ensure!(primary >= 1, "primary_neutral must be >= 1");
        }
        ensure!(self.root.exists(), "User preset {clean_id:?} not found");

        let _lock = RootWriteLock::acquire(&self.root)?;
        recover_interrupted_journal(&self.root)?;
        cleanup_stale_staging_dirs(&self.root);

        let all_presets = resolve_all_presets(&self.root)?;
        let preset = all_presets
            .into_iter()
            .find(|p| p.base.id == clean_id)
            .ok_or_else(|| anyhow::anyhow!("User preset {clean_id:?} not found"))?;

        let (current_rev, old_hashes) = preset_revision_with(&preset, sha256_file_hex)?;
        if let Some(expected) = clean_expected_rev {
            ensure!(
                current_rev == expected,
                "Preset {clean_id:?} revision conflict (expected {expected}, current {current_rev})"
            );
        }

        let related_ids = collect_related_ids(&preset);
        self.enforce_locks(clean_id, &related_ids, PresetMutationOp::Update, lock_check)?;

        let current_neutral_count = preset.neutral_clips.len().max(1);
        if let Some(primary) = req.primary_neutral {
            ensure!(
                primary <= current_neutral_count,
                "primary_neutral={primary} exceeds available neutral clips ({current_neutral_count})"
            );
        }

        let effective_remove: HashSet<VoiceEmotion> = remove_set
            .into_iter()
            .filter(|emo| preset.variants.contains_key(emo))
            .collect();
        let name_changed = clean_new_name.as_ref().is_some_and(|new_name| {
            new_name != &preset.base.label
                || (preset.kind != PresetKind::Legacy && new_name != &preset.folder_name)
                || preset.kind == PresetKind::Legacy
        });
        let primary_changed = req.primary_neutral.is_some_and(|p| p > 1);
        let tags_changed = norm_supported.is_some()
            && preset.explicit_supported_languages.as_ref() != norm_supported.as_ref();

        if !name_changed
            && replacement_samples.is_empty()
            && effective_remove.is_empty()
            && !primary_changed
            && !tags_changed
        {
            return Ok(UserPreset::from(&preset));
        }

        let result_explicit_supported = norm_supported
            .clone()
            .or_else(|| preset.explicit_supported_languages.clone());

        let mut own_folders: HashSet<PathBuf> = HashSet::new();
        if preset.kind == PresetKind::Legacy {
            for f in &preset.all_legacy_folders {
                own_folders.insert(f.clone());
            }
        } else {
            own_folders.insert(preset.primary_folder.clone());
            for f in &preset.all_legacy_folders {
                own_folders.insert(f.clone());
            }
        }

        let new_label = clean_new_name
            .clone()
            .unwrap_or_else(|| preset.base.label.clone());
        let target_folder_name = if let Some(ref name) = clean_new_name {
            name.clone()
        } else if preset.kind == PresetKind::Legacy {
            validate_preset_name(&preset.base.label).unwrap_or_else(|_| {
                format!("voice-{}", &preset.base.id[..preset.base.id.len().min(8)])
            })
        } else {
            preset.folder_name.clone()
        };

        let existing = existing_name_keys(&self.root, &own_folders, Some(&preset.base.id));
        ensure!(
            !existing.contains(&name_key(&target_folder_name))
                && !existing.contains(&name_key(&new_label)),
            "A voice preset named {:?} already exists",
            new_label
        );
        let target_folder = self.root.join(&target_folder_name);
        if preset.kind == PresetKind::Legacy
            || name_key(&target_folder_name) != name_key(&preset.folder_name)
        {
            ensure!(
                !path_exists_or_link(&target_folder),
                "Target folder already exists for preset {:?}",
                target_folder_name
            );
        }

        let base_preview =
            preset.base.preview.as_deref().ok_or_else(|| {
                anyhow::anyhow!("Preset {clean_id:?} is missing base preview WAV")
            })?;
        let old_base_hash = &old_hashes[base_preview];
        let old_neutral_variant = preset.variants.get(&VoiceEmotion::Neutral);
        let has_distinct_base = old_neutral_variant.is_some_and(|nv| {
            base_preview.canonicalize().ok()
                != nv.preview.as_deref().and_then(|p| p.canonicalize().ok())
        });

        let old_primary_hash = preset
            .neutral_clips
            .first()
            .map_or(old_base_hash, |clip| &old_hashes[&clip.path]);

        let staged = self.root.join(format!(".editing-{}", random_hex_32()));
        fs::create_dir(&staged)?;
        let mut staged_guard = TempDirCleanup::new(staged.clone());
        let mut managed_skip_lower = HashSet::new();
        let mut stage = |name: &str, source: &Path| -> Result<String> {
            let target = staged.join(name);
            let expected = old_hashes.get(source);
            // Several voices can share one grouped file. Never overwrite staged audio.
            let hash =
                if !managed_skip_lower.insert(name.to_ascii_lowercase()) && target.try_exists()? {
                    let hash = sha256_file_hex(&target)?;
                    ensure!(
                        Some(&hash) == expected,
                        "Conflicting preset samples for {name}"
                    );
                    hash
                } else {
                    copy_and_hash_sample(source, &target)?
                };
            if let Some(old) = expected {
                ensure!(
                    &hash == old,
                    "Preset sample changed during update: {}",
                    source.display()
                );
            }
            if let Some(selected) = replacement_hashes.get(source) {
                ensure!(
                    &hash == selected,
                    "Replacement WAV changed during update: {}",
                    source.display()
                );
                validate_wav_source(&target)?;
            }
            Ok(hash)
        };

        let mut new_neutral_items =
            if let Some(paths) = replacement_samples.get(&VoiceEmotion::Neutral) {
                paths
                    .iter()
                    .map(|path| NeutralClip {
                        path: path.clone(),
                        sample_text: String::new(),
                    })
                    .collect()
            } else {
                preset.neutral_clips.clone()
            };
        if let Some(primary) = req.primary_neutral
            && primary > 1
        {
            new_neutral_items[..primary].rotate_right(1);
        }
        let primary_hash = if let Some(first) = new_neutral_items.first_mut() {
            let hash = stage("neutral.wav", &first.path)?;
            if req.neutral_wavs.is_some()
                && &hash == old_primary_hash
                && let Some(old) = preset.neutral_clips.first()
            {
                first.sample_text.clone_from(&old.sample_text);
            }
            hash
        } else {
            old_base_hash.clone()
        };
        let primary_neutral_changed = primary_changed
            || (req.neutral_wavs.is_some()
                && (old_neutral_variant.is_none() || &primary_hash != old_primary_hash));

        let mut new_base_text = preset.base.sample_text.clone();
        let base_audio_name: String;
        let new_base_hash: String;

        if new_neutral_items.is_empty() {
            base_audio_name =
                if preset.kind == PresetKind::Grouped && preset.base_audio_name != "neutral.wav" {
                    preset.base_audio_name.clone()
                } else {
                    "base.wav".to_string()
                };
            new_base_hash = stage(&base_audio_name, base_preview)?;
        } else if has_distinct_base && old_neutral_variant.is_some() && !primary_neutral_changed {
            base_audio_name = if preset.kind == PresetKind::Grouped
                && !preset.base_audio_name.eq_ignore_ascii_case("neutral.wav")
            {
                preset.base_audio_name.clone()
            } else {
                "base.wav".to_string()
            };
            new_base_hash = stage(&base_audio_name, base_preview)?;
        } else {
            base_audio_name = "neutral.wav".to_string();
            new_base_hash = primary_hash.clone();
            if &primary_hash != old_base_hash || primary_changed {
                new_base_text.clone_from(&new_neutral_items[0].sample_text);
            }
            if &primary_hash != old_base_hash && has_distinct_base {
                let archival_name = if preset.kind == PresetKind::Grouped
                    && !preset.base_audio_name.eq_ignore_ascii_case("neutral.wav")
                {
                    preset.base_audio_name.clone()
                } else {
                    "base.wav".to_string()
                };
                if !matches!(
                    archival_name.to_ascii_lowercase().as_str(),
                    "neutral.wav" | "happy.wav" | "sad.wav" | "angry.wav"
                ) && !is_extra_neutral_name(&archival_name)
                {
                    stage(&archival_name, base_preview)?;
                }
            }
        }

        let new_base_audio_rev = if &new_base_hash != old_base_hash
            || new_base_text.trim() != preset.base.sample_text.trim()
        {
            conditioning_revision(&new_base_hash, &new_base_text)
        } else {
            preset.base.audio_revision.clone()
        };

        let mut used_ids: HashSet<String> = HashSet::from([preset.base.id.clone()]);
        let mut samples_manifest = Map::new();

        if let Some(primary) = new_neutral_items.first() {
            let mut extra_names = Vec::new();
            let mut extra_texts = Vec::new();
            let mut has_non_empty_extra_text = false;
            for (idx, clip) in new_neutral_items.iter().enumerate().skip(1) {
                let fname = format!("neutral-{}.wav", idx + 1);
                stage(&fname, &clip.path)?;
                extra_names.push(fname);
                if !clip.sample_text.is_empty() {
                    has_non_empty_extra_text = true;
                }
                extra_texts.push(clip.sample_text.clone());
            }

            let neutral_vid = old_neutral_variant
                .map(|v| {
                    used_ids.insert(v.id.clone());
                    v.id.clone()
                })
                .unwrap_or_else(|| unique_variant_id(&preset.base.id, "neutral", &mut used_ids));

            let primary_digest = &primary_hash;
            let primary_text = &primary.sample_text;
            let neutral_audio_rev = if let Some(nv) = old_neutral_variant {
                if primary_digest != old_primary_hash
                    || primary_text.trim() != nv.sample_text.trim()
                {
                    conditioning_revision(primary_digest, primary_text)
                } else {
                    nv.audio_revision.clone()
                }
            } else {
                conditioning_revision(primary_digest, primary_text)
            };

            let mut neutral_entry = Map::new();
            neutral_entry.insert("file".into(), Value::String("neutral.wav".into()));
            neutral_entry.insert("id".into(), Value::String(neutral_vid));
            neutral_entry.insert("sample_text".into(), Value::String(primary_text.clone()));
            if !neutral_audio_rev.is_empty() {
                neutral_entry.insert("audio_revision".into(), Value::String(neutral_audio_rev));
            }
            if let Some(nv) = old_neutral_variant {
                if let Some(custom_lbl) =
                    resolve_updated_variant_label(nv, &preset.base.label, "neutral")
                {
                    neutral_entry.insert("label".into(), Value::String(custom_lbl));
                }
                if nv.language != preset.base.language {
                    neutral_entry.insert("language".into(), Value::String(nv.language.clone()));
                }
                if !nv.description.is_empty() {
                    neutral_entry
                        .insert("description".into(), Value::String(nv.description.clone()));
                }
            }
            if !extra_names.is_empty() {
                neutral_entry.insert("extra_files".into(), json!(extra_names));
            }
            if has_non_empty_extra_text {
                neutral_entry.insert("extra_sample_texts".into(), json!(extra_texts));
            }
            samples_manifest.insert("neutral".into(), Value::Object(neutral_entry));
        }

        for emo in VoiceEmotion::OPTIONAL {
            if effective_remove.contains(&emo) {
                continue;
            }
            let existing_var = preset.variants.get(&emo);
            if let Some(paths) = replacement_samples.get(&emo) {
                let target_fname = format!("{emo}.wav");
                let new_hash = stage(&target_fname, &paths[0])?;

                let (vid, v_text, v_audio_rev) = if let Some(ev) = existing_var {
                    used_ids.insert(ev.id.clone());
                    let ev_preview = ev.preview.as_deref().ok_or_else(|| {
                        anyhow::anyhow!("Variant {:?} is missing preview WAV", ev.id)
                    })?;
                    let old_hash = &old_hashes[ev_preview];
                    let v_text = if &new_hash == old_hash {
                        ev.sample_text.clone()
                    } else {
                        String::new()
                    };
                    let rev = if &new_hash != old_hash || v_text.trim() != ev.sample_text.trim() {
                        conditioning_revision(&new_hash, &v_text)
                    } else {
                        ev.audio_revision.clone()
                    };
                    (ev.id.clone(), v_text, rev)
                } else {
                    let vid = unique_variant_id(&preset.base.id, emo.as_str(), &mut used_ids);
                    let rev = conditioning_revision(&new_hash, "");
                    (vid, String::new(), rev)
                };

                let mut entry = Map::new();
                entry.insert("file".into(), Value::String(target_fname));
                entry.insert("id".into(), Value::String(vid));
                entry.insert("sample_text".into(), Value::String(v_text));
                if !v_audio_rev.is_empty() {
                    entry.insert("audio_revision".into(), Value::String(v_audio_rev));
                }
                if let Some(ev) = existing_var {
                    if let Some(custom_lbl) =
                        resolve_updated_variant_label(ev, &preset.base.label, emo.as_str())
                    {
                        entry.insert("label".into(), Value::String(custom_lbl));
                    }
                    if ev.language != preset.base.language {
                        entry.insert("language".into(), Value::String(ev.language.clone()));
                    }
                    if !ev.description.is_empty() {
                        entry.insert("description".into(), Value::String(ev.description.clone()));
                    }
                }
                samples_manifest.insert(emo.as_str().into(), Value::Object(entry));
            } else if let Some(ev) = existing_var {
                used_ids.insert(ev.id.clone());
                let ev_preview = ev
                    .preview
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("Variant {:?} is missing preview WAV", ev.id))?;
                let target_fname = if preset.kind == PresetKind::Grouped
                    && ev_preview.parent().and_then(|p| p.canonicalize().ok())
                        == preset.primary_folder.canonicalize().ok()
                {
                    ev_preview
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("voice.wav")
                        .to_string()
                } else {
                    format!("{emo}.wav")
                };
                stage(&target_fname, ev_preview)?;

                let mut entry = Map::new();
                entry.insert("file".into(), Value::String(target_fname));
                entry.insert("id".into(), Value::String(ev.id.clone()));
                entry.insert("sample_text".into(), Value::String(ev.sample_text.clone()));
                if !ev.audio_revision.is_empty() {
                    entry.insert(
                        "audio_revision".into(),
                        Value::String(ev.audio_revision.clone()),
                    );
                }
                if let Some(custom_lbl) =
                    resolve_updated_variant_label(ev, &preset.base.label, emo.as_str())
                {
                    entry.insert("label".into(), Value::String(custom_lbl));
                }
                if ev.language != preset.base.language {
                    entry.insert("language".into(), Value::String(ev.language.clone()));
                }
                if !ev.description.is_empty() {
                    entry.insert("description".into(), Value::String(ev.description.clone()));
                }
                samples_manifest.insert(emo.as_str().into(), Value::Object(entry));
            }
        }

        // Preserve any custom/unknown keys from the original voice.json (if grouped).
        let mut new_manifest = preset.custom_json_fields.clone();
        new_manifest.insert("format".into(), Value::String(PRESET_FORMAT.into()));
        new_manifest.insert("version".into(), Value::Number(PRESET_VERSION.into()));
        new_manifest.insert("id".into(), Value::String(preset.base.id.clone()));
        new_manifest.insert("label".into(), Value::String(new_label));
        new_manifest.insert(
            "language".into(),
            Value::String(preset.base.language.clone()),
        );
        new_manifest.insert(
            "description".into(),
            Value::String(preset.base.description.clone()),
        );
        new_manifest.insert("sample_text".into(), Value::String(new_base_text));
        new_manifest.insert("base_audio".into(), Value::String(base_audio_name));
        new_manifest.insert("samples".into(), Value::Object(samples_manifest));
        if let Some(langs) = result_explicit_supported {
            new_manifest.insert("supported_languages".into(), json!(langs));
        } else {
            new_manifest.remove("supported_languages");
        }
        if !new_base_audio_rev.is_empty() {
            new_manifest.insert("audio_revision".into(), Value::String(new_base_audio_rev));
        } else {
            new_manifest.remove("audio_revision");
        }

        ensure!(
            managed_skip_lower.insert("voice.json".to_owned()),
            "Preset sample conflicts with voice.json"
        );
        if preset.kind == PresetKind::Legacy {
            managed_skip_lower.insert("reference.wav".to_string());
        }
        for emo in VoiceEmotion::ALL {
            managed_skip_lower.insert(format!("{emo}.wav"));
        }
        for extra in find_extra_neutral_names(&preset.primary_folder) {
            managed_skip_lower.insert(extra.to_ascii_lowercase());
        }

        copy_unrelated_entries(&preset.primary_folder, &staged, &managed_skip_lower)?;
        write_grouped_manifest(&staged, &new_manifest)?;

        if !preset.all_legacy_folders.is_empty() {
            recovery_directory(&self.root.join(BACKUP_DIR_NAME))?;
        }
        if preset.kind == PresetKind::Legacy {
            let backup_root = self.root.join(BACKUP_DIR_NAME);
            let mut backup_plan = Vec::new();
            let mut reserved_backup = HashSet::new();
            for leg_folder in &preset.all_legacy_folders {
                let leg_name = leg_folder
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("legacy");
                let mut cand_name = leg_name.to_string();
                while path_exists_or_link(&backup_root.join(&cand_name))
                    || reserved_backup.contains(&cand_name)
                {
                    cand_name = format!("{leg_name}-{}", &random_hex_32()[..8]);
                }
                reserved_backup.insert(cand_name.clone());
                backup_plan.push((leg_folder.clone(), backup_root.join(cand_name)));
            }

            let target_overlaps_legacy = preset.all_legacy_folders.iter().any(|f| {
                f.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| name_key(n) == name_key(&target_folder_name))
            });

            write_journal(
                &self.root,
                &json!({
                    "op": "update_legacy",
                    "final_target": target_folder_name,
                    "staged": staged.file_name().and_then(|n| n.to_str()).unwrap_or(""),
                    "moves": backup_plan.iter().map(|(src, dst)| {
                        [
                            src.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string(),
                            format!("{BACKUP_DIR_NAME}/{}", dst.file_name().and_then(|n| n.to_str()).unwrap_or("")),
                        ]
                    }).collect::<Vec<_>>(),
                }),
            )?;

            let mut moved_legacy: Vec<(PathBuf, PathBuf)> = Vec::new();
            let mut published = false;
            let commit_res: Result<()> = (|| {
                if !target_overlaps_legacy {
                    fs::rename(&staged, &target_folder)?;
                    published = true;
                    staged_guard.disarm();
                    fs::create_dir_all(&backup_root)?;
                    for (src, dst) in &backup_plan {
                        fs::rename(src, dst)?;
                        moved_legacy.push((src.clone(), dst.clone()));
                    }
                } else {
                    fs::create_dir_all(&backup_root)?;
                    for (src, dst) in &backup_plan {
                        fs::rename(src, dst)?;
                        moved_legacy.push((src.clone(), dst.clone()));
                    }
                    fs::rename(&staged, &target_folder)?;
                    published = true;
                    staged_guard.disarm();
                }
                Ok(())
            })();

            if let Err(err) = commit_res {
                if published && path_exists_or_link(&target_folder) {
                    let _ = fs::remove_dir_all(&target_folder);
                }
                restore_archived_presets(&moved_legacy)
                    .with_context(|| format!("Failed to migrate legacy preset: {err}"))?;
                clear_journal(&self.root);
                return Err(err);
            }
            clear_journal(&self.root);
        } else {
            let old_folder = &preset.primary_folder;
            let backup_swap = self.root.join(format!(".swap-{}", random_hex_32()));
            write_journal(
                &self.root,
                &json!({
                    "op": "update",
                    "old_folder": preset.folder_name,
                    "final_target": target_folder_name,
                    "backup_swap": backup_swap.file_name().and_then(|n| n.to_str()).unwrap_or(""),
                    "staged": staged.file_name().and_then(|n| n.to_str()).unwrap_or(""),
                }),
            )?;

            fs::rename(old_folder, &backup_swap)?;
            if let Err(err) = fs::rename(&staged, &target_folder) {
                if let Err(restore_err) = restore_preset_swap(&backup_swap, old_folder) {
                    // Preserve the unpublished stage and journal for the next writer.
                    staged_guard.disarm();
                    return Err(restore_err).context(format!(
                        "Failed to publish updated preset {target_folder_name:?}: {err}"
                    ));
                }
                clear_journal(&self.root);
                return Err(err).with_context(|| {
                    format!("Failed to publish updated preset {:?}", target_folder_name)
                });
            }
            staged_guard.disarm();

            if !preset.all_legacy_folders.is_empty() {
                let backup_root = self.root.join(BACKUP_DIR_NAME);
                let _ = fs::create_dir_all(&backup_root);
                for stray in &preset.all_legacy_folders {
                    if path_exists_or_link(stray) {
                        let _ = archive_to_dir(stray, &backup_root);
                    }
                }
            }
            let _ = fs::remove_dir_all(&backup_swap);
            clear_journal(&self.root);
        }

        let updated = resolve_all_presets(&self.root)?
            .into_iter()
            .find(|p| p.base.id == clean_id)
            .ok_or_else(|| anyhow::anyhow!("Preset {clean_id:?} disappeared after update"))?;
        Ok(UserPreset::from(&updated))
    }

    /// Safely deletes (archives to `.deleted-presets/`) a user preset while respecting built-in
    /// protection, in-use locks, revision checks, `.legacy-backup`, and unrelated presets/custom data.
    pub fn delete_user_preset(
        &self,
        voice_id: &str,
        expected_revision: Option<&str>,
        lock_check: &dyn PresetLockCheck,
    ) -> Result<DeletePresetOutcome> {
        let clean_id = validate_voice_id_arg(voice_id)?;
        ensure!(
            !self.built_in_ids.contains(clean_id),
            "Cannot delete built-in preset {clean_id:?}"
        );
        let clean_expected_rev = validate_expected_revision_arg(expected_revision)?;
        ensure!(self.root.exists(), "User preset {clean_id:?} not found");

        let _lock = RootWriteLock::acquire(&self.root)?;
        recover_interrupted_journal(&self.root)?;
        cleanup_stale_staging_dirs(&self.root);

        let all_presets = resolve_all_presets(&self.root)?;
        let preset = all_presets
            .into_iter()
            .find(|p| p.base.id == clean_id)
            .ok_or_else(|| anyhow::anyhow!("User preset {clean_id:?} not found"))?;

        let current_rev = compute_preset_revision(&preset)?;
        if let Some(expected) = clean_expected_rev {
            ensure!(
                current_rev == expected,
                "Preset {clean_id:?} revision conflict (expected {expected}, current {current_rev})"
            );
        }

        let related_ids = collect_related_ids(&preset);
        self.enforce_locks(clean_id, &related_ids, PresetMutationOp::Delete, lock_check)?;

        let mut candidates = Vec::new();
        if preset.kind != PresetKind::Legacy {
            candidates.push(preset.primary_folder.clone());
        }
        candidates.extend(preset.all_legacy_folders.iter().cloned());

        let mut seen_norm = HashSet::new();
        let mut folders_to_archive = Vec::new();
        for folder in candidates {
            let norm = folder.canonicalize().unwrap_or_else(|_| folder.clone());
            if seen_norm.insert(norm) && path_exists_or_link(&folder) {
                folders_to_archive.push(folder);
            }
        }

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let id_prefix = &clean_id[..clean_id.len().min(8)];
        let batch_name = format!("{stamp}-{id_prefix}-{}", &random_hex_32()[..8]);
        let archive_root = self.root.join(DELETED_ARCHIVE_DIR_NAME);
        recovery_directory(&archive_root)?;
        let archive_batch = archive_root.join(&batch_name);
        ensure!(
            !recovery_directory(&archive_batch)?,
            "Preset archive batch already exists"
        );

        let mut move_plan = Vec::new();
        let mut reserved_names = HashSet::new();
        for src in folders_to_archive {
            let src_name = src
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("preset")
                .to_string();
            let mut dst_name = src_name.clone();
            while reserved_names.contains(&dst_name) {
                dst_name = format!("{src_name}-{}", &random_hex_32()[..8]);
            }
            reserved_names.insert(dst_name.clone());
            move_plan.push((src, archive_batch.join(dst_name)));
        }

        write_journal(
            &self.root,
            &json!({
                "op": "delete",
                "archive_batch": format!("{DELETED_ARCHIVE_DIR_NAME}/{batch_name}"),
                "moves": move_plan.iter().map(|(src, dst)| {
                    [
                        src.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string(),
                        format!("{DELETED_ARCHIVE_DIR_NAME}/{batch_name}/{}", dst.file_name().and_then(|n| n.to_str()).unwrap_or("")),
                    ]
                }).collect::<Vec<_>>(),
            }),
        )?;

        fs::create_dir_all(&archive_root)?;
        fs::create_dir(&archive_batch)?;
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        for (src, dst) in &move_plan {
            if let Err(err) = fs::rename(src, dst) {
                restore_archived_presets(&moved).with_context(|| {
                    format!("Failed to archive deleted preset {clean_id:?}: {err}")
                })?;
                let _ = fs::remove_dir(&archive_batch);
                clear_journal(&self.root);
                return Err(err)
                    .with_context(|| format!("Failed to archive deleted preset {clean_id:?}"));
            }
            moved.push((src.clone(), dst.clone()));
        }
        clear_journal(&self.root);

        let remaining = self.list_user_presets()?.len();
        Ok(DeletePresetOutcome {
            id: clean_id.to_string(),
            remaining_user_presets: remaining,
            archived_to: archive_batch,
        })
    }

    fn enforce_locks(
        &self,
        voice_id: &str,
        related_ids: &[String],
        op: PresetMutationOp,
        lock_check: &dyn PresetLockCheck,
    ) -> Result<()> {
        if let Some(reg) = &self.usage_registry
            && let Some(locked) = reg.first_locked(related_ids)
        {
            bail!(
                "Cannot {} preset {:?}: voice {:?} is currently locked/in use by an active task",
                match op {
                    PresetMutationOp::Update => "update",
                    PresetMutationOp::Delete => "delete",
                },
                voice_id,
                locked
            );
        }
        match lock_check
            .check_preset_mutation(voice_id, related_ids, op)
            .context("Cannot verify whether voice preset is in use")?
        {
            PresetLockStatus::Available => Ok(()),
            PresetLockStatus::InUse { reason } => {
                bail!(
                    "Cannot {} preset {:?}: voice is in use ({reason})",
                    match op {
                        PresetMutationOp::Update => "update",
                        PresetMutationOp::Delete => "delete",
                    },
                    voice_id
                );
            }
        }
    }
}

/// Validates and trims a Windows-safe user preset folder name.
pub fn validate_preset_name(name: &str) -> Result<String> {
    let normalized = icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(name);
    let clean = normalized.trim();
    let count = clean.chars().count();
    ensure!(
        (1..=80).contains(&count),
        "Preset name must be 1 to 80 characters"
    );
    ensure!(
        !has_control_chars(clean),
        "Preset name must not contain control characters"
    );
    ensure!(
        !clean.starts_with('.') && !clean.ends_with('.'),
        "Preset name must not start or end with '.'"
    );
    ensure!(
        !clean.chars().any(|c| WINDOWS_FORBIDDEN_CHARS.contains(&c)),
        "Preset name must not contain path separators or forbidden characters"
    );
    ensure!(
        !is_windows_reserved_name(clean),
        "Preset name {clean:?} is a Windows reserved device name"
    );
    Ok(clean.to_string())
}

// ---------------------------------------------------------------------------
// Internal filesystem scanning, locking, revisioning, and journal recovery
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct NeutralClip {
    path: PathBuf,
    sample_text: String,
}

#[derive(Debug, Clone)]
struct ResolvedPreset {
    kind: PresetKind,
    base: Voice,
    variants: HashMap<VoiceEmotion, Voice>,
    neutral_clips: Vec<NeutralClip>,
    primary_folder: PathBuf,
    folder_name: String,
    base_audio_name: String,
    all_legacy_folders: Vec<PathBuf>,
    explicit_supported_languages: Option<Vec<String>>,
    custom_json_fields: Map<String, Value>,
    sort_mtime_ns: u128,
}

impl ResolvedPreset {
    fn samples(&self) -> PresetSamplesSummary {
        PresetSamplesSummary {
            neutral: self.neutral_clips.len().max(1),
            happy: self.variants.contains_key(&VoiceEmotion::Happy),
            sad: self.variants.contains_key(&VoiceEmotion::Sad),
            angry: self.variants.contains_key(&VoiceEmotion::Angry),
        }
    }
}

impl From<&ResolvedPreset> for UserPreset {
    fn from(p: &ResolvedPreset) -> Self {
        let mut variants = Vec::new();
        for emo in VoiceEmotion::ALL {
            if let Some(v) = p.variants.get(&emo) {
                variants.push(v.clone());
            }
        }
        let revision = compute_preset_revision(p).unwrap_or_default();
        Self {
            id: p.base.id.clone(),
            label: p.base.label.clone(),
            language: p.base.language.clone(),
            supported_languages: p.base.supported_languages.clone(),
            origin: PresetOrigin::User,
            kind: p.kind,
            folder_name: p.folder_name.clone(),
            preview: p.base.preview.clone().unwrap_or_default(),
            revision,
            audio_revision: p.base.audio_revision.clone(),
            description: p.base.description.clone(),
            sample_text: p.base.sample_text.clone(),
            samples: p.samples(),
            variants,
        }
    }
}

struct LegacyVariantEntry {
    voice: Voice,
    folder: PathBuf,
    mtime_ns: u128,
}

fn resolve_all_presets(root: &Path) -> Result<Vec<ResolvedPreset>> {
    ensure!(
        !is_reparse_or_symlink(root) && root.is_dir(),
        "Invalid preset directory: {}",
        root.display()
    );
    let resolved_root = root.canonicalize()?;

    let mut entries: Vec<PathBuf> = fs::read_dir(root)?.flatten().map(|e| e.path()).collect();
    entries.sort();

    let mut grouped: Vec<ResolvedPreset> = Vec::new();
    let mut legacy_bases: Vec<ResolvedPreset> = Vec::new();
    let mut legacy_variants: Vec<LegacyVariantEntry> = Vec::new();

    for entry in entries {
        let Some(fname) = entry.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if fname.starts_with('.') || is_reparse_or_symlink(&entry) {
            continue;
        }
        if !entry.is_dir() || !is_within(&entry, &resolved_root) {
            continue;
        }
        let Ok(resolved_folder) = entry.canonicalize() else {
            continue;
        };
        let meta_path = entry.join("voice.json");
        if path_exists_or_link(&meta_path) {
            if is_reparse_or_symlink(&meta_path)
                || !meta_path.is_file()
                || !is_within(&meta_path, &resolved_folder)
            {
                continue;
            }
            let Ok(meta) = fs::metadata(&meta_path) else {
                continue;
            };
            let mtime_ns = modified_ns(&meta);
            let Ok(text) = fs::read_to_string(&meta_path) else {
                continue;
            };
            let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if obj.get("format").and_then(Value::as_str) == Some(PRESET_FORMAT) {
                if let Some(parsed) =
                    parse_grouped_manifest(&entry, &resolved_folder, &obj, mtime_ns)
                {
                    grouped.push(parsed);
                }
                continue;
            }
            if is_32_hex_uuid(fname)
                && let Some(parsed) = parse_legacy_folder(&entry, &resolved_folder, &obj, mtime_ns)
            {
                match parsed {
                    LegacyParsed::Base(b) => legacy_bases.push(*b),
                    LegacyParsed::Variant(v) => legacy_variants.push(*v),
                }
            }
            continue;
        }

        if let Some(manual) = parse_manual_folder(&entry, &resolved_folder) {
            grouped.push(manual);
        }
    }

    grouped
        .sort_by(|a, b| (a.sort_mtime_ns, &a.folder_name).cmp(&(b.sort_mtime_ns, &b.folder_name)));

    let mut seen_ids = HashSet::new();
    let mut winners: Vec<ResolvedPreset> = Vec::new();
    for item in grouped {
        if seen_ids.insert(item.base.id.clone()) {
            winners.push(item);
        }
    }
    winners.sort_by(|a, b| a.folder_name.cmp(&b.folder_name));

    for mut lb in legacy_bases {
        if seen_ids.insert(lb.base.id.clone()) {
            lb.all_legacy_folders.push(lb.primary_folder.clone());
            winners.push(lb);
        } else if let Some(existing) = winners.iter_mut().find(|w| w.base.id == lb.base.id) {
            existing.all_legacy_folders.push(lb.primary_folder);
        }
    }

    legacy_variants.sort_by(|a, b| (a.mtime_ns, &a.folder).cmp(&(b.mtime_ns, &b.folder)));
    let mut used_variant_ids: HashSet<String> = winners.iter().map(|w| w.base.id.clone()).collect();
    for w in &winners {
        for v in w.variants.values() {
            used_variant_ids.insert(v.id.clone());
        }
    }
    for lv in legacy_variants {
        if let Some(base_preset) = winners
            .iter_mut()
            .find(|w| w.base.id == lv.voice.base_voice_id)
        {
            base_preset.all_legacy_folders.push(lv.folder);
            let Ok(emo) = lv.voice.emotion.parse::<VoiceEmotion>() else {
                continue;
            };
            if used_variant_ids.contains(&lv.voice.id)
                || base_preset.variants.contains_key(&emo)
                || !language_matches(&base_preset.base.language, &lv.voice.language)
            {
                continue;
            }
            used_variant_ids.insert(lv.voice.id.clone());
            let mut attached = lv.voice;
            attached.supported_languages = base_preset.base.supported_languages.clone();
            base_preset.variants.insert(emo, attached);
        }
    }

    Ok(winners)
}

fn parse_grouped_manifest(
    folder: &Path,
    resolved_folder: &Path,
    obj: &Map<String, Value>,
    mtime_ns: u128,
) -> Option<ResolvedPreset> {
    if obj.get("format").and_then(Value::as_str) != Some(PRESET_FORMAT)
        || obj.get("version").and_then(Value::as_u64) != Some(PRESET_VERSION)
    {
        return None;
    }
    let base_id = obj.get("id").and_then(Value::as_str)?.trim();
    if !is_valid_opaque_id(base_id) {
        return None;
    }
    let raw_label = obj.get("label").and_then(Value::as_str)?;
    let clean_label = raw_label.trim();
    if !(1..=80).contains(&clean_label.chars().count()) {
        return None;
    }
    let language = obj.get("language").and_then(Value::as_str)?;
    if !is_valid_lang_tag(language) {
        return None;
    }
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let sample_text = obj
        .get("sample_text")
        .or_else(|| obj.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if sample_text.chars().count() > 300 {
        return None;
    }
    let base_audio_name = obj
        .get("base_audio")
        .and_then(Value::as_str)
        .unwrap_or("neutral.wav");
    let base_wav = safe_child_file(folder, resolved_folder, base_audio_name)?;
    let base_audio_rev = obj
        .get("audio_revision")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !is_valid_audio_revision(base_audio_rev) {
        return None;
    }

    let (effective_supported, explicit_supported) =
        parse_supported_languages_from_manifest(obj, language)?;

    let base = Voice {
        id: base_id.to_string(),
        label: clean_label.to_string(),
        language: language.to_string(),
        description,
        sample_text,
        preview: Some(base_wav.clone()),
        base_voice_id: String::new(),
        emotion: String::new(),
        audio_revision: base_audio_rev.to_string(),
        supported_languages: effective_supported.clone(),
    };

    let raw_samples = obj.get("samples").and_then(Value::as_object);
    let discovered = find_canonical_emotion_files(folder, resolved_folder);
    let mut variants = HashMap::new();
    let mut neutral_clips = Vec::new();
    let mut seen_local = HashSet::from([base_id.to_string()]);

    for emo in VoiceEmotion::ALL {
        let emo_key = emo.as_str();
        if let Some(entry_val) = raw_samples.and_then(|m| m.get(emo_key)) {
            let Some(entry) = entry_val.as_object() else {
                continue;
            };
            let default_fname = format!("{emo_key}.wav");
            let fname = entry
                .get("file")
                .and_then(Value::as_str)
                .unwrap_or(&default_fname);
            let Some(wav_path) = safe_child_file(folder, resolved_folder, fname) else {
                continue;
            };
            let raw_vid = entry.get("id").and_then(Value::as_str).unwrap_or("");
            let vid = if raw_vid.is_empty() {
                derived_variant_id(base_id, emo_key)
            } else if is_valid_opaque_id(raw_vid) {
                raw_vid.to_string()
            } else {
                continue;
            };
            if !seen_local.insert(vid.clone()) {
                continue;
            }
            let vlabel = entry
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map_or_else(|| format!("{clean_label} [{emo_key}]"), str::to_string);
            let vlang = entry
                .get("language")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(language);
            if !is_valid_lang_tag(vlang) || !language_matches(language, vlang) {
                continue;
            }
            let vdesc = entry
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let vtext = entry
                .get("sample_text")
                .or_else(|| entry.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let vaudio_rev = entry
                .get("audio_revision")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !is_valid_audio_revision(vaudio_rev) {
                continue;
            }

            variants.insert(
                emo,
                Voice {
                    id: vid,
                    label: vlabel,
                    language: vlang.to_string(),
                    description: vdesc,
                    sample_text: vtext.clone(),
                    preview: Some(wav_path.clone()),
                    base_voice_id: base_id.to_string(),
                    emotion: emo_key.to_string(),
                    audio_revision: vaudio_rev.to_string(),
                    supported_languages: effective_supported.clone(),
                },
            );
            if emo == VoiceEmotion::Neutral {
                neutral_clips.push(NeutralClip {
                    path: wav_path.clone(),
                    sample_text: vtext,
                });
                neutral_clips.extend(parse_extra_neutrals_from_entry(
                    folder,
                    resolved_folder,
                    entry,
                    &wav_path,
                ));
            }
        } else if let Some(wav_path) = discovered.get(&emo) {
            let vid = derived_variant_id(base_id, emo_key);
            if !seen_local.insert(vid.clone()) {
                continue;
            }
            variants.insert(
                emo,
                Voice {
                    id: vid,
                    label: format!("{clean_label} [{emo_key}]"),
                    language: language.to_string(),
                    description: String::new(),
                    sample_text: String::new(),
                    preview: Some(wav_path.clone()),
                    base_voice_id: base_id.to_string(),
                    emotion: emo_key.to_string(),
                    audio_revision: String::new(),
                    supported_languages: effective_supported.clone(),
                },
            );
            if emo == VoiceEmotion::Neutral {
                neutral_clips.push(NeutralClip {
                    path: wav_path.clone(),
                    sample_text: String::new(),
                });
                for extra in find_extra_neutral_files(folder, resolved_folder) {
                    if extra.canonicalize().ok() != wav_path.canonicalize().ok() {
                        neutral_clips.push(NeutralClip {
                            path: extra,
                            sample_text: String::new(),
                        });
                    }
                }
            }
        }
    }

    const MANAGED_ROOT_KEYS: &[&str] = &[
        "format",
        "version",
        "id",
        "label",
        "language",
        "description",
        "sample_text",
        "text",
        "base_audio",
        "samples",
        "supported_languages",
        "audio_revision",
    ];
    let mut custom_json_fields = Map::new();
    for (k, v) in obj {
        if !MANAGED_ROOT_KEYS.contains(&k.as_str()) {
            custom_json_fields.insert(k.clone(), v.clone());
        }
    }

    let folder_name = folder
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();

    Some(ResolvedPreset {
        kind: PresetKind::Grouped,
        base,
        variants,
        neutral_clips,
        primary_folder: folder.to_path_buf(),
        folder_name,
        base_audio_name: base_wav
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("neutral.wav")
            .to_string(),
        all_legacy_folders: Vec::new(),
        explicit_supported_languages: explicit_supported,
        custom_json_fields,
        sort_mtime_ns: mtime_ns,
    })
}

fn parse_manual_folder(folder: &Path, resolved_folder: &Path) -> Option<ResolvedPreset> {
    let folder_name = folder.file_name().and_then(|n| n.to_str())?;
    let clean_label = folder_name.trim();
    if !(1..=80).contains(&clean_label.chars().count()) || has_control_chars(clean_label) {
        return None;
    }
    let files = find_canonical_emotion_files(folder, resolved_folder);
    let neutral_wav = files.get(&VoiceEmotion::Neutral)?.clone();
    let mtime_ns = fs::metadata(&neutral_wav)
        .ok()
        .map_or(0, |m| modified_ns(&m));
    let base_id = manual_base_id(folder_name);
    let supported = vec![DEFAULT_MANUAL_LANGUAGE.to_string()];

    let base = Voice {
        id: base_id.clone(),
        label: clean_label.to_string(),
        language: DEFAULT_MANUAL_LANGUAGE.to_string(),
        description: String::new(),
        sample_text: String::new(),
        preview: Some(neutral_wav.clone()),
        base_voice_id: String::new(),
        emotion: String::new(),
        audio_revision: String::new(),
        supported_languages: supported.clone(),
    };

    let mut variants = HashMap::new();
    for emo in VoiceEmotion::ALL {
        if let Some(wav) = files.get(&emo) {
            variants.insert(
                emo,
                Voice {
                    id: derived_variant_id(&base_id, emo.as_str()),
                    label: format!("{clean_label} [{emo}]"),
                    language: DEFAULT_MANUAL_LANGUAGE.to_string(),
                    description: String::new(),
                    sample_text: String::new(),
                    preview: Some(wav.clone()),
                    base_voice_id: base_id.clone(),
                    emotion: emo.as_str().to_string(),
                    audio_revision: String::new(),
                    supported_languages: supported.clone(),
                },
            );
        }
    }

    let mut neutral_clips = vec![NeutralClip {
        path: neutral_wav.clone(),
        sample_text: String::new(),
    }];
    for extra in find_extra_neutral_files(folder, resolved_folder) {
        if extra.canonicalize().ok() != neutral_wav.canonicalize().ok() {
            neutral_clips.push(NeutralClip {
                path: extra,
                sample_text: String::new(),
            });
        }
    }

    Some(ResolvedPreset {
        kind: PresetKind::Manual,
        base,
        variants,
        neutral_clips,
        primary_folder: folder.to_path_buf(),
        folder_name: folder_name.to_string(),
        base_audio_name: neutral_wav
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("neutral.wav")
            .to_string(),
        all_legacy_folders: Vec::new(),
        explicit_supported_languages: None,
        custom_json_fields: Map::new(),
        sort_mtime_ns: mtime_ns,
    })
}

enum LegacyParsed {
    Base(Box<ResolvedPreset>),
    Variant(Box<LegacyVariantEntry>),
}

fn parse_legacy_folder(
    folder: &Path,
    resolved_folder: &Path,
    obj: &Map<String, Value>,
    mtime_ns: u128,
) -> Option<LegacyParsed> {
    let folder_name = folder.file_name().and_then(|n| n.to_str())?.to_string();
    let wav = safe_child_file(folder, resolved_folder, "reference.wav")?;
    let label = obj.get("label").and_then(Value::as_str)?.trim();
    let lang = obj.get("language").and_then(Value::as_str)?.trim();
    let text = obj.get("text").and_then(Value::as_str)?.trim();
    if label.is_empty() || !is_valid_lang_tag(lang) || text.is_empty() {
        return None;
    }
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let base_voice_id = obj
        .get("base_voice_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let emotion = obj
        .get("emotion")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if base_voice_id.is_empty() != emotion.is_empty() {
        return None;
    }

    let (effective_supported, explicit_supported) =
        parse_supported_languages_from_manifest(obj, lang)?;

    if base_voice_id.is_empty() {
        let base = Voice {
            id: folder_name.clone(),
            label: label.to_string(),
            language: lang.to_string(),
            description,
            sample_text: text.to_string(),
            preview: Some(wav),
            base_voice_id: String::new(),
            emotion: String::new(),
            audio_revision: String::new(),
            supported_languages: effective_supported,
        };
        Some(LegacyParsed::Base(Box::new(ResolvedPreset {
            kind: PresetKind::Legacy,
            base,
            variants: HashMap::new(),
            neutral_clips: Vec::new(),
            primary_folder: folder.to_path_buf(),
            folder_name,
            base_audio_name: "reference.wav".to_string(),
            all_legacy_folders: Vec::new(),
            explicit_supported_languages: explicit_supported,
            custom_json_fields: Map::new(),
            sort_mtime_ns: mtime_ns,
        })))
    } else {
        let _: VoiceEmotion = emotion.parse().ok()?;
        let display_label = if label.ends_with(&format!("[{emotion}]")) {
            label.to_string()
        } else {
            format!("{label} [{emotion}]")
        };
        let voice = Voice {
            id: folder_name,
            label: display_label,
            language: lang.to_string(),
            description,
            sample_text: text.to_string(),
            preview: Some(wav),
            base_voice_id,
            emotion,
            audio_revision: String::new(),
            supported_languages: effective_supported,
        };
        Some(LegacyParsed::Variant(Box::new(LegacyVariantEntry {
            voice,
            folder: folder.to_path_buf(),
            mtime_ns,
        })))
    }
}

fn parse_supported_languages_from_manifest(
    obj: &Map<String, Value>,
    fallback_language: &str,
) -> Option<(Vec<String>, Option<Vec<String>>)> {
    let Some(raw) = obj.get("supported_languages") else {
        return Some((vec![fallback_language.to_string()], None));
    };
    let arr = raw.as_array()?;
    let mut tags = Vec::with_capacity(arr.len());
    for item in arr {
        tags.push(item.as_str()?);
    }
    let normalized = normalize_supported_languages(tags).ok()?;
    Some((normalized.clone(), Some(normalized)))
}

fn parse_extra_neutrals_from_entry(
    folder: &Path,
    resolved_folder: &Path,
    entry: &Map<String, Value>,
    primary_wav: &Path,
) -> Vec<NeutralClip> {
    let mut seen: HashSet<PathBuf> = HashSet::new();
    if let Ok(canon) = primary_wav.canonicalize() {
        seen.insert(canon);
    }
    let mut out = Vec::new();
    let Some(extra_files) = entry.get("extra_files").and_then(Value::as_array) else {
        return out;
    };
    let extra_texts = entry.get("extra_sample_texts").and_then(Value::as_array);
    for (idx, item) in extra_files.iter().enumerate() {
        let Some(fname) = item.as_str() else {
            continue;
        };
        let Some(wav) = safe_child_file(folder, resolved_folder, fname) else {
            continue;
        };
        let Ok(canon) = wav.canonicalize() else {
            continue;
        };
        if !seen.insert(canon) {
            continue;
        }
        let sample_text = extra_texts
            .and_then(|arr| arr.get(idx))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        out.push(NeutralClip {
            path: wav,
            sample_text,
        });
    }
    out
}

fn find_canonical_emotion_files(
    folder: &Path,
    resolved_folder: &Path,
) -> HashMap<VoiceEmotion, PathBuf> {
    let mut result = HashMap::new();
    let Ok(entries) = fs::read_dir(folder) else {
        return result;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for child in paths {
        let Some(name) = child.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let Some(emo) = VoiceEmotion::ALL
            .into_iter()
            .find(|e| format!("{e}.wav") == lower)
        else {
            continue;
        };
        if is_reparse_or_symlink(&child) || !child.is_file() || !is_within(&child, resolved_folder)
        {
            continue;
        }
        result.entry(emo).or_insert(child);
    }
    result
}

fn find_extra_neutral_files(folder: &Path, resolved_folder: &Path) -> Vec<PathBuf> {
    let mut numbered: Vec<(u32, PathBuf)> = Vec::new();
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(num) = parse_extra_neutral_index(name)
            && !is_reparse_or_symlink(&p)
            && p.is_file()
            && is_within(&p, resolved_folder)
        {
            numbered.push((num, p));
        }
    }
    numbered.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    numbered.into_iter().map(|(_, p)| p).collect()
}

fn find_extra_neutral_names(folder: &Path) -> Vec<String> {
    let Ok(resolved) = folder.canonicalize() else {
        return Vec::new();
    };
    find_extra_neutral_files(folder, &resolved)
        .into_iter()
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .collect()
}

fn parse_extra_neutral_index(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    let rest = lower.strip_prefix("neutral-")?.strip_suffix(".wav")?;
    let n: u32 = rest.parse().ok()?;
    (n >= 2).then_some(n)
}

fn is_extra_neutral_name(name: &str) -> bool {
    parse_extra_neutral_index(name).is_some()
}

fn compute_preset_revision(preset: &ResolvedPreset) -> Result<String> {
    Ok(preset_revision_with(preset, sha256_file_hex)?.0)
}

fn preset_revision_with(
    preset: &ResolvedPreset,
    mut hash_file: impl FnMut(&Path) -> Result<String>,
) -> Result<(String, HashMap<PathBuf, String>)> {
    // The base, first neutral clip and neutral variant can share a file.
    // Keep each role in the revision, but read its bytes only once per scan.
    let mut hashes = HashMap::new();
    let mut read_hash = |path: &Path| -> Result<String> {
        if let Some(hash) = hashes.get(path) {
            return Ok(String::clone(hash));
        }
        let hash = hash_file(path)?;
        hashes.insert(path.to_owned(), hash.clone());
        Ok(hash)
    };
    let mut hasher = Sha256::new();
    hasher.update(b"omni-preset-rev-v1\0");
    let explicit_flag = if preset.explicit_supported_languages.is_some() {
        "1"
    } else {
        "0"
    };
    let supported_sig = preset.base.supported_languages.join(",");
    hasher.update(
        format!(
            "{}\0{}\0{}\0{}\0{}\0supported:{explicit_flag}:{supported_sig}\0{}\0{}\0",
            preset.kind.as_str(),
            preset.folder_name,
            preset.base.id,
            preset.base.label,
            preset.base.language,
            preset.base.description,
            preset.base.sample_text
        )
        .as_bytes(),
    );
    if preset.kind == PresetKind::Grouped {
        hasher.update(format!("base_audio:{}\0", preset.base_audio_name).as_bytes());
    }
    if let Some(preview) = &preset.base.preview {
        hasher.update(format!("base_wav:{}\0", read_hash(preview)?).as_bytes());
    }
    for (idx, clip) in preset.neutral_clips.iter().enumerate() {
        let fname = clip.path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        hasher.update(
            format!(
                "neutral:{}:{fname}:{}:{}\0",
                idx + 1,
                clip.sample_text,
                read_hash(&clip.path)?
            )
            .as_bytes(),
        );
    }
    for emo in VoiceEmotion::ALL {
        if let Some(var) = preset.variants.get(&emo) {
            let preview_name = var
                .preview
                .as_ref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("");
            let wav_hash = match &var.preview {
                Some(p) => read_hash(p)?,
                None => String::new(),
            };
            hasher.update(
                format!(
                    "var:{emo}:{}:{}:{}:{}:{}:{preview_name}:{wav_hash}\0",
                    var.id, var.label, var.language, var.description, var.sample_text
                )
                .as_bytes(),
            );
        } else {
            hasher.update(format!("var:{emo}:none\0").as_bytes());
        }
    }
    Ok((format!("{:x}", hasher.finalize())[..32].to_string(), hashes))
}

fn collect_related_ids(preset: &ResolvedPreset) -> Vec<String> {
    let mut ids = vec![preset.base.id.clone()];
    for emo in VoiceEmotion::ALL {
        if let Some(v) = preset.variants.get(&emo)
            && !ids.contains(&v.id)
        {
            ids.push(v.id.clone());
        }
    }
    ids
}

fn existing_name_keys(
    root: &Path,
    exclude_folders: &HashSet<PathBuf>,
    exclude_base_id: Option<&str>,
) -> HashSet<String> {
    let excluded_canon: HashSet<PathBuf> = exclude_folders
        .iter()
        .filter_map(|p| p.canonicalize().ok())
        .collect();
    let mut keys = HashSet::new();
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let p = entry.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            if let Ok(canon) = p.canonicalize()
                && excluded_canon.contains(&canon)
            {
                continue;
            }
            keys.insert(name_key(name));
        }
    }
    if let Ok(presets) = resolve_all_presets(root) {
        for preset in presets {
            if exclude_base_id == Some(preset.base.id.as_str()) {
                continue;
            }
            keys.insert(name_key(&preset.base.label));
        }
    }
    keys
}

/// Hash the same chunks we write so a later source edit cannot invalidate a revision.
fn copy_and_hash_sample(source: &Path, target: &Path) -> Result<String> {
    ensure!(
        !is_reparse_or_symlink(source) && source.is_file(),
        "Invalid preset sample: {}",
        source.display()
    );
    let mut input = fs::File::open(source)?;
    let mut output = fs::File::create_new(target)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) => break,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        output.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn copy_unrelated_entries(
    src_folder: &Path,
    dst_folder: &Path,
    skip_names_lower: &HashSet<String>,
) -> Result<()> {
    let resolved_src = src_folder.canonicalize()?;
    let mut entries: Vec<PathBuf> = fs::read_dir(src_folder)?
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for child in entries {
        let Some(name) = child.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if skip_names_lower.contains(&name.to_ascii_lowercase())
            || is_reparse_or_symlink(&child)
            || !is_within(&child, &resolved_src)
        {
            continue;
        }
        if child.is_file() {
            let target = dst_folder.join(name);
            ensure!(
                !target.try_exists()?,
                "Custom file conflicts with staged sample: {name}"
            );
            fs::copy(&child, target)?;
        } else if child.is_dir() {
            copy_regular_tree(&child, &dst_folder.join(name), &resolved_src)?;
        }
    }
    Ok(())
}

fn copy_regular_tree(src_dir: &Path, dst_dir: &Path, resolved_src_root: &Path) -> Result<()> {
    fs::create_dir_all(dst_dir)?;
    let mut entries: Vec<PathBuf> = fs::read_dir(src_dir)?.flatten().map(|e| e.path()).collect();
    entries.sort();
    for child in entries {
        let Some(name) = child.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if is_reparse_or_symlink(&child) || !is_within(&child, resolved_src_root) {
            continue;
        }
        if child.is_file() {
            fs::copy(&child, dst_dir.join(name))?;
        } else if child.is_dir() {
            copy_regular_tree(&child, &dst_dir.join(name), resolved_src_root)?;
        }
    }
    Ok(())
}

fn resolve_updated_variant_label(
    existing: &Voice,
    old_base_label: &str,
    emotion: &str,
) -> Option<String> {
    let default_old = format!("{old_base_label} [{emotion}]");
    (existing.label != default_old).then(|| existing.label.clone())
}

fn archive_to_dir(src: &Path, backup_root: &Path) -> Result<PathBuf> {
    let base_name = src.file_name().and_then(|n| n.to_str()).unwrap_or("legacy");
    let mut dst = backup_root.join(base_name);
    while path_exists_or_link(&dst) {
        dst = backup_root.join(format!("{base_name}-{}", &random_hex_32()[..8]));
    }
    fs::rename(src, &dst)?;
    Ok(dst)
}

fn write_grouped_manifest(folder: &Path, manifest: &Map<String, Value>) -> Result<()> {
    let text = serde_json::to_string_pretty(&Value::Object(manifest.clone()))? + "\n";
    fs::write(folder.join("voice.json"), text.as_bytes())?;
    Ok(())
}

fn write_journal(root: &Path, payload: &Value) -> Result<()> {
    let journal = root.join(JOURNAL_FILE_NAME);
    let tmp = root.join(format!(".omni-journal-{}.tmp", random_hex_32()));
    let text = serde_json::to_string(payload)?;
    if let Err(err) = fs::write(&tmp, text.as_bytes()).and_then(|()| fs::rename(&tmp, &journal)) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}

fn clear_journal(root: &Path) {
    let _ = fs::remove_file(root.join(JOURNAL_FILE_NAME));
}

fn cleanup_stale_staging_dirs(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let p = entry.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if is_reparse_or_symlink(&p) {
            continue;
        }
        if (name.starts_with(".editing-") || name.starts_with(".migrating-")) && p.is_dir() {
            let _ = fs::remove_dir_all(&p);
        } else if name.starts_with(".creating-") && p.is_dir() {
            if let Ok(meta) = fs::metadata(&p)
                && let Ok(mod_time) = meta.modified()
                && now
                    .duration_since(mod_time)
                    .is_ok_and(|d| d.as_secs() > WRITE_LOCK_STALE_SECS)
            {
                let _ = fs::remove_dir_all(&p);
            }
        } else if name.starts_with(".omni-journal-") && name.ends_with(".tmp") {
            let _ = fs::remove_file(&p);
        }
    }
}

fn restore_preset_swap(swap: &Path, original: &Path) -> Result<()> {
    ensure!(
        !path_exists_or_link(original),
        "Cannot restore preset because {} is occupied",
        original.display()
    );
    fs::rename(swap, original)
        .with_context(|| format!("Failed to restore preset at {}", original.display()))
}

// A failed restore must leave the journal intact. Earlier successful moves
// have no remaining archive entry and can be skipped on the next attempt.
fn restore_archived_presets(moves: &[(PathBuf, PathBuf)]) -> Result<()> {
    for (original, archived) in moves.iter().rev() {
        if recovery_directory(archived)? {
            restore_preset_swap(archived, original)?;
        }
    }
    Ok(())
}

// Unlike try_exists, this distinguishes a missing entry from a dangling link.
// Callers check each parent directory before looking up its children.
fn recovery_metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                !meta.is_symlink() && !is_reparse_or_symlink(path),
                "Refusing linked preset recovery path: {}",
                path.display()
            );
            Ok(Some(meta))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn recovery_directory(path: &Path) -> Result<bool> {
    let Some(meta) = recovery_metadata(path)? else {
        return Ok(false);
    };
    ensure!(
        meta.is_dir(),
        "Invalid preset directory: {}",
        path.display()
    );
    Ok(true)
}

fn recover_interrupted_journal(root: &Path) -> Result<()> {
    let journal_path = root.join(JOURNAL_FILE_NAME);
    let Some(meta) = recovery_metadata(&journal_path)? else {
        return Ok(());
    };
    ensure!(meta.is_file(), "Invalid preset recovery journal");
    let text = fs::read_to_string(&journal_path).context("Cannot read preset recovery journal")?;
    let mut obj: Map<String, Value> =
        serde_json::from_str(&text).context("Invalid preset recovery journal")?;
    let op = obj
        .remove("op")
        .context("Missing preset journal operation")?;
    match op.as_str() {
        Some("update") => {
            let old_name = journal_filename(&obj, "old_folder", "")?;
            let final_name = journal_filename(&obj, "final_target", "")?;
            let swap = root.join(journal_filename(&obj, "backup_swap", ".swap-")?);
            // Publication renames the stage. A surviving stage means the
            // destination belongs to something else, even if it exists.
            let unpublished = if obj.contains_key("staged") {
                let staged = journal_filename(&obj, "staged", ".editing-")?;
                recovery_directory(&root.join(staged))?
            } else {
                false
            };
            if recovery_directory(&swap)? {
                let target = root.join(final_name);
                let manifest = target.join("voice.json");
                let published = !unpublished
                    && recovery_metadata(&target)?.is_some_and(|meta| meta.is_dir())
                    && recovery_metadata(&manifest)?.is_some_and(|meta| meta.is_file());
                if published {
                    fs::remove_dir_all(&swap)?;
                } else {
                    restore_preset_swap(&swap, &root.join(old_name))?;
                }
            }
        }
        Some("delete" | "update_legacy") => {
            let delete = op.as_str() == Some("delete");
            let archive = root.join(if delete {
                DELETED_ARCHIVE_DIR_NAME
            } else {
                BACKUP_DIR_NAME
            });
            recovery_directory(&archive)?;
            let moves: Vec<(String, String)> = serde_json::from_value(
                obj.remove("moves")
                    .context("Missing preset journal moves")?,
            )
            .context("Invalid preset journal moves")?;
            ensure!(!moves.is_empty(), "Empty preset recovery plan");
            // Older journals can omit archive_batch. In that case infer it from
            // the first destination, and require the rest to use the same batch.
            let mut batch = match obj.get("archive_batch") {
                Some(value) if delete => Some(
                    value
                        .as_str()
                        .and_then(|name| safe_journal_child(root, name))
                        .context("Invalid preset archive batch")?,
                ),
                _ => None,
            };
            let mut pairs = Vec::with_capacity(moves.len());
            let mut originals = HashSet::new();
            let mut archives = HashSet::new();
            let mut incomplete = false;
            // Validate the entire plan before moving anything. A skipped entry
            // could make a partial delete look complete and lose its journal.
            for (src, dst) in moves {
                ensure!(is_safe_single_filename(&src), "Invalid preset source");
                let original = root.join(src);
                let archived = safe_journal_child(root, &dst).context("Invalid preset archive")?;
                ensure!(
                    originals.insert(original.clone()) && archives.insert(archived.clone()),
                    "Duplicate preset journal move"
                );
                let parent = archived.parent().context("Missing preset archive parent")?;
                if delete {
                    let expected = batch.get_or_insert_with(|| parent.to_path_buf());
                    ensure!(
                        parent.parent() == Some(archive.as_path()) && parent == expected.as_path(),
                        "Invalid preset archive batch"
                    );
                    recovery_directory(parent)?;
                } else {
                    ensure!(parent == archive.as_path(), "Invalid legacy preset archive");
                }
                let saved = recovery_directory(&archived)?;
                let active = recovery_directory(&original)?;
                ensure!(
                    saved || active,
                    "Missing preset and archive: {}",
                    original.display()
                );
                incomplete |= !saved;
                pairs.push((original, archived));
            }
            let rollback = if delete {
                incomplete
            } else {
                let target = journal_filename(&obj, "final_target", "")?;
                if obj.contains_key("staged") {
                    let staged = journal_filename(&obj, "staged", ".editing-")
                        .or_else(|_| journal_filename(&obj, "staged", ".migrating-"))?;
                    recovery_directory(&root.join(staged))?;
                }
                !recovery_directory(&root.join(target))?
            };
            if rollback {
                restore_archived_presets(&pairs)?;
            }
        }
        _ => bail!("Unknown preset journal operation"),
    }
    fs::remove_file(journal_path).context("Cannot clear preset recovery journal")
}

fn journal_filename<'a>(obj: &'a Map<String, Value>, key: &str, prefix: &str) -> Result<&'a str> {
    obj.get(key)
        .and_then(Value::as_str)
        .filter(|name| {
            name.strip_prefix(prefix)
                .is_some_and(is_safe_single_filename)
        })
        .with_context(|| format!("Invalid preset journal field: {key}"))
}

fn safe_journal_child(root: &Path, rel: &str) -> Option<PathBuf> {
    // Normalize both separators, including Windows journals read on Unix.
    let mut child = root.to_path_buf();
    for (index, part) in rel.split(['/', '\\']).enumerate() {
        let archive_root = index == 0 && matches!(part, BACKUP_DIR_NAME | DELETED_ARCHIVE_DIR_NAME);
        if !archive_root && !is_safe_single_filename(part) {
            return None;
        }
        child.push(part);
    }
    Some(child)
}

struct RootWriteLock {
    lock_path: PathBuf,
}

impl RootWriteLock {
    fn acquire(root: &Path) -> Result<Self> {
        ensure!(!is_reparse_or_symlink(root), "Invalid preset root");
        fs::create_dir_all(root)?;
        let lock_path = root.join(WRITE_LOCK_FILE);
        let deadline = Instant::now() + WRITE_LOCK_TIMEOUT;
        loop {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut f) => {
                    let _ = writeln!(f, "{}", std::process::id());
                    return Ok(Self { lock_path });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    if let Ok(meta) = fs::metadata(&lock_path)
                        && let Ok(modified) = meta.modified()
                        && SystemTime::now()
                            .duration_since(modified)
                            .is_ok_and(|age| age.as_secs() > WRITE_LOCK_STALE_SECS)
                    {
                        let _ = fs::remove_file(&lock_path);
                        continue;
                    }
                    if Instant::now() >= deadline {
                        bail!("Preset directory is busy (lock held): {}", root.display());
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!("Failed to acquire preset write lock in {}", root.display())
                    });
                }
            }
        }
    }
}

impl Drop for RootWriteLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.lock_path);
    }
}

struct TempDirCleanup {
    path: Option<PathBuf>,
}

impl TempDirCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempDirCleanup {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = fs::remove_dir_all(p);
        }
    }
}

fn validate_voice_id_arg(voice_id: &str) -> Result<&str> {
    let clean = voice_id.trim();
    ensure!(!clean.is_empty(), "voice_id must not be empty");
    Ok(clean)
}

fn validate_expected_revision_arg(expected: Option<&str>) -> Result<Option<&str>> {
    match expected {
        None => Ok(None),
        Some(raw) => {
            let clean = raw.trim();
            ensure!(!clean.is_empty(), "expected_revision must not be empty");
            Ok(Some(clean))
        }
    }
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    WINDOWS_RESERVED_NAMES.contains(&stem.as_str())
}

fn name_key(name: &str) -> String {
    let normalized = icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(name);
    reader_script::casefold(normalized.trim())
}

#[test]
fn python_manual_ids_match_canonical_equivalents_and_casefold() {
    // Reference from omni_presets._manual_base_id, including a multi-codepoint fold.
    for name in ["  Straße Đỗ  ", "STRASSE Đo\u{302}\u{303}"] {
        assert_eq!(manual_base_id(name), "63de5aa2d346d8c594662fc9afc6a43b");
    }
    assert_eq!(validate_preset_name(" Đo\u{302}\u{303} ").unwrap(), "Đỗ");
    assert_ne!(manual_base_id("Do"), manual_base_id("Đỗ"));
}

fn manual_base_id(folder_name: &str) -> String {
    let key = name_key(folder_name);
    sha256_hex(format!("omni-manual-v1:{key}").as_bytes())[..32].to_string()
}

fn derived_variant_id(base_id: &str, emotion: &str) -> String {
    let mut digest =
        sha256_hex(format!("omni-variant-v1:{base_id}:{emotion}").as_bytes())[..32].to_string();
    if digest == base_id {
        digest = sha256_hex(format!("omni-variant-v1-alt:{base_id}:{emotion}").as_bytes())[..32]
            .to_string();
    }
    digest
}

fn unique_variant_id(base_id: &str, emotion: &str, used_ids: &mut HashSet<String>) -> String {
    let mut candidate = derived_variant_id(base_id, emotion);
    let mut counter = 1u32;
    while used_ids.contains(&candidate) {
        candidate = sha256_hex(format!("omni-variant-v1:{base_id}:{emotion}:{counter}").as_bytes())
            [..32]
            .to_string();
        counter += 1;
    }
    used_ids.insert(candidate.clone());
    candidate
}

fn conditioning_revision(audio_sha256: &str, sample_text: &str) -> String {
    sha256_hex(format!("omni-cond-v1\0{audio_sha256}\0{}", sample_text.trim()).as_bytes())[..16]
        .to_string()
}

fn is_valid_opaque_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    (1..=128).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_valid_audio_revision(s: &str) -> bool {
    s.is_empty()
        || (s.len() <= 64
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-')))
}

fn is_32_hex_uuid(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_safe_single_filename(name: &str) -> bool {
    !name.is_empty()
        && name == name.trim()
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !has_control_chars(name)
        && !name.chars().any(|c| WINDOWS_FORBIDDEN_CHARS.contains(&c))
}

fn safe_child_file(folder: &Path, resolved_folder: &Path, filename: &str) -> Option<PathBuf> {
    if !is_safe_single_filename(filename) {
        return None;
    }
    let candidate = folder.join(filename);
    if is_reparse_or_symlink(&candidate)
        || !candidate.is_file()
        || !is_within(&candidate, resolved_folder)
    {
        return None;
    }
    Some(candidate)
}

fn is_within(path: &Path, resolved_parent: &Path) -> bool {
    let Ok(resolved) = path.canonicalize() else {
        return false;
    };
    resolved != resolved_parent && resolved.starts_with(resolved_parent)
}

fn path_exists_or_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn modified_ns(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_voice_choices_match_the_ordered_catalog_without_variants() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("voices");
        let store = PresetStore::new(&root)?;
        assert!(store.list_base_voice_choices("vi")?.is_empty());
        assert!(store.list_user_preset_summaries()?.is_empty());
        assert!(!root.exists());

        let manual = root.join("B");
        fs::create_dir_all(&manual)?;
        for name in ["neutral.wav", "neutral-2.wav", "happy.wav"] {
            fs::write(manual.join(name), b"sample")?;
        }
        let legacy_id = "1234567890abcdef1234567890abcdef";
        let legacy = root.join(legacy_id);
        fs::create_dir(&legacy)?;
        fs::write(legacy.join("reference.wav"), b"sample")?;
        fs::write(
            legacy.join("voice.json"),
            json!({"label":"Legacy", "language":"vi", "text":"sample"}).to_string(),
        )?;
        // A grouped preset wins over a legacy folder with the same ID.
        let grouped = root.join("A");
        fs::create_dir(&grouped)?;
        fs::write(grouped.join("neutral.wav"), b"sample")?;
        fs::write(
            grouped.join("voice.json"),
            json!({
                "format":"grouped", "version":1, "id":legacy_id, "label":"Grouped",
                "language":"en", "supported_languages":["en", "vi"]
            })
            .to_string(),
        )?;
        let incomplete = root.join("MissingNeutral");
        fs::create_dir(&incomplete)?;
        fs::write(incomplete.join("happy.wav"), b"sample")?;

        let presets = store.list_user_presets()?;
        assert_eq!(presets.len(), 2);
        assert_eq!(presets[0].label, "Grouped");
        assert!(presets[1].samples.happy);
        assert_eq!(presets[1].samples.neutral, 2);
        assert_eq!(
            store.list_user_preset_summaries()?,
            presets
                .iter()
                .map(|p| (p.to_base_voice(), p.samples))
                .collect::<Vec<_>>()
        );
        for lang in ["vi", "en-US", "ja", ""] {
            let expected = presets
                .iter()
                .map(UserPreset::to_base_voice)
                .filter(|v| v.supports_language(lang))
                .map(|v| (v.id, v.label))
                .collect::<Vec<_>>();
            assert_eq!(store.list_base_voice_choices(lang)?, expected);
        }
        Ok(())
    }

    #[test]
    fn revision_hashes_each_sample_once_and_observes_same_length_edits() -> Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("Voice00");
        fs::create_dir(&folder)?;
        let sample = folder.join("neutral.wav");
        fs::write(&sample, vec![0; 1024 * 1024])?;
        let preset = resolve_all_presets(root.path())?.pop().unwrap();
        let mut reads = 0;
        let (revision, _) = preset_revision_with(&preset, |path| {
            reads += 1;
            sha256_file_hex(path)
        })?;
        assert_eq!(reads, 1);
        // Captured before the change, including all three roles of neutral.wav.
        assert_eq!(revision, "d72a8c8f5d8a7d6f4eb53834aa01add1");
        fs::write(sample, vec![1; 1024 * 1024])?;
        assert_ne!(compute_preset_revision(&preset)?, revision);
        Ok(())
    }

    #[test]
    fn journal_paths_allow_interior_dots_but_not_parent_or_root_components() {
        let root = Path::new("voices");
        let archive = ".deleted-presets/batch/Voice..One";
        assert_eq!(safe_journal_child(root, archive), Some(root.join(archive)));
        for name in [
            "",
            ".",
            "..",
            "../Voice",
            "batch/../Voice",
            r"batch\..\Voice",
            "/Voice",
            r"C:\Voice",
        ] {
            assert!(safe_journal_child(root, name).is_none(), "{name}");
        }
    }

    #[test]
    fn preset_name_validation_rejects_reserved_and_forbidden_names() {
        assert_eq!(validate_preset_name("  Alice  ").unwrap(), "Alice");
        assert!(validate_preset_name("").is_err());
        assert!(validate_preset_name("CON").is_err());
        assert!(validate_preset_name("lpt1.wav").is_err());
        assert!(validate_preset_name(".hidden").is_err());
        assert!(validate_preset_name("bad/name").is_err());
        assert!(validate_preset_name("bad:name").is_err());
        assert!(validate_preset_name(&"a".repeat(81)).is_err());
    }
}
