//! Persistent Python `tts_worker.py` JSON-Lines client, lifecycle, cancellation,
//! safe voice creation, Japanese kana preprocessing, and reusable worker pooling.

use crate::discovery::{discover_engine_config, discover_kana_python, python_exe_has_package};
use crate::kana::{JapaneseKanaConverter, contains_japanese_kanji, fold_espeak_small_kana};
use crate::process::JsonlSubprocess;
use crate::types::{
    BatchClip, CreateVoiceRequest, CreatedVoice, Device, Engine, RawVoice, SynthesisResult, Voice,
    VoiceCloneSource, WorkerConfig, clean_absolute, has_control_chars, is_reparse_or_symlink,
    normalize_language_tag, normalize_supported_languages,
};
use crate::wav::{validate_wav, validate_wav_source};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use tempfile::{Builder, TempPath};

const OMNI_MAX_BATCH_CLIPS: usize = 8;

#[derive(Debug, Deserialize)]
struct LoadResult {
    sample_rate: u32,
    #[serde(default)]
    voices: Vec<RawVoice>,
    #[serde(default)]
    supports_voices_refresh: bool,
}

#[derive(Debug, Deserialize)]
struct SynthReply {
    sample_rate: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct CreateVoiceReply {
    voice: RawVoice,
    preview: String,
}

/// Persistent loaded Python `tts_worker.py` subprocess session.
///
/// Reuses the loaded model across multiple [`TtsWorker::synthesize`] calls,
/// supports [`TtsWorker::create_voice`] on compatible engines (`omnivoice`),
/// prepares Japanese Kanji-to-kana text via local `pykakasi` for eSpeak NG,
/// and terminates all child process trees promptly on cancellation, timeout,
/// protocol corruption, or [`Drop`].
pub struct TtsWorker {
    config: WorkerConfig,
    process: JsonlSubprocess,
    kana_converter: Option<JapaneseKanaConverter>,
    sample_rate: u32,
    voices: Vec<Voice>,
    voice_indices: Option<HashMap<String, usize>>,
    supports_voices_refresh: bool,
}

impl TtsWorker {
    /// Spawns a Python worker subprocess, loads the configured local TTS model
    /// offline, and caches its voice catalog.
    pub fn spawn(config: WorkerConfig, cancel: &AtomicBool) -> Result<Self> {
        ensure_not_cancelled(cancel)?;
        let config = config.normalized_and_validated()?;

        let mut cmd = Command::new(&config.python);
        cmd.arg("-u")
            .arg(&config.worker_script)
            .env_remove("PYTHONPATH")
            .env_remove("PYTHONHOME");
        if let Some(cache) = &config.hf_cache {
            cmd.env("HF_HUB_CACHE", cache);
        }
        for (key, val) in &config.env {
            cmd.env(key, val);
        }

        let process = JsonlSubprocess::spawn(cmd, "TTS worker").with_context(|| {
            format!(
                "Failed to spawn TTS Python worker ({} -u {})",
                config.python.display(),
                config.worker_script.display()
            )
        })?;

        let mut worker = Self {
            config: config.clone(),
            process,
            kana_converter: None,
            sample_rate: 0,
            voices: Vec::new(),
            voice_indices: None,
            supports_voices_refresh: false,
        };

        let mut load_payload = json!({
            "command": "load",
            "engine": config.engine.as_str(),
            "model_path": config.model_path.to_string_lossy(),
            "device": config.device.as_str(),
            "hf_cache": config.hf_cache.as_ref().map(|p| p.to_string_lossy().into_owned()),
        });
        if config.engine == Engine::OmniVoice
            && let Some(voice_dir) = &config.voice_dir
            && let Some(obj) = load_payload.as_object_mut()
        {
            obj.insert(
                "voice_dir".to_string(),
                Value::String(voice_dir.to_string_lossy().into_owned()),
            );
        }

        let loaded_value = match worker
            .process
            .send_request(&load_payload, config.timeout, cancel)
        {
            Ok(v) => v,
            Err(err) => {
                worker.terminate_now();
                return Err(err);
            }
        };

        if let Err(err) = worker.apply_load_result(loaded_value) {
            worker.terminate_now();
            return Err(err);
        }
        if cancel.load(Ordering::Acquire) {
            worker.terminate_now();
            bail!("Speech synthesis cancelled during worker load");
        }

        Ok(worker)
    }

    fn apply_load_result(&mut self, value: Value) -> Result<()> {
        let loaded: LoadResult =
            serde_json::from_value(value).context("TTS worker returned malformed load result")?;
        ensure!(
            loaded.sample_rate > 0,
            "TTS worker returned invalid sample_rate 0"
        );
        let parsed: Vec<Voice> = loaded
            .voices
            .into_iter()
            .map(Voice::try_from)
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            !parsed.is_empty() || self.config.engine == Engine::OmniVoice,
            "TTS worker returned an empty voice catalog"
        );
        self.sample_rate = loaded.sample_rate;
        self.replace_voices(parsed);
        self.supports_voices_refresh = loaded.supports_voices_refresh;
        Ok(())
    }

    fn replace_voices(&mut self, voices: Vec<Voice>) {
        self.voices = voices;
        self.voice_indices = None;
    }

    /// Returns the configuration this worker was spawned with.
    pub fn config(&self) -> &WorkerConfig {
        &self.config
    }

    /// Returns the loaded engine.
    pub fn engine(&self) -> Engine {
        self.config.engine
    }

    /// Returns the loaded device.
    pub fn device(&self) -> Device {
        self.config.device
    }

    /// Returns the loaded model sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Returns `true` when this worker's engine supports [`TtsWorker::create_voice`].
    pub fn supports_create_voice(&self) -> bool {
        self.config.engine.supports_create_voice()
    }

    /// Returns the child OS process ID if the worker is still held.
    pub fn pid(&self) -> Option<u32> {
        self.process.pid()
    }

    /// Returns the OS PID of the lazy Japanese `pykakasi` helper if currently spawned.
    pub fn kana_pid(&self) -> Option<u32> {
        self.kana_converter
            .as_ref()
            .and_then(JapaneseKanaConverter::pid)
    }

    /// Returns `true` if the worker subprocess is still running.
    pub fn is_alive(&mut self) -> bool {
        self.process.is_alive()
    }

    /// Returns the cached voice catalog discovered when the model loaded.
    pub fn voices(&self) -> &[Voice] {
        &self.voices
    }

    /// Returns all cached voices compatible with `language`.
    pub fn voices_for_language(&self, language: &str) -> Vec<&Voice> {
        self.voices
            .iter()
            .filter(|v| v.supports_language(language))
            .collect()
    }

    /// Refreshes the voice catalog from the running worker (`"voices"` command).
    pub fn refresh_voices(&mut self, cancel: &AtomicBool) -> Result<&[Voice]> {
        ensure_not_cancelled(cancel)?;
        let value = self.process.send_request(
            &json!({ "command": "voices" }),
            self.config.timeout,
            cancel,
        )?;
        let raw_list: Vec<RawVoice> =
            serde_json::from_value(value).context("TTS worker returned malformed voice catalog")?;
        let parsed: Vec<Voice> = raw_list
            .into_iter()
            .map(Voice::try_from)
            .collect::<Result<Vec<_>>>()?;
        self.replace_voices(parsed);
        Ok(&self.voices)
    }

    /// Safely creates a new voice or emotion variant on engines supporting `create_voice`
    /// (`omnivoice`), validating all inputs and verifying the generated preview WAV before
    /// updating the in-memory voice catalog.
    pub fn create_voice(
        &mut self,
        request: CreateVoiceRequest<'_>,
        cancel: &AtomicBool,
    ) -> Result<CreatedVoice> {
        ensure_not_cancelled(cancel)?;
        ensure!(
            self.supports_create_voice(),
            "TTS engine {} does not support create_voice",
            self.config.engine
        );

        let label = icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(request.label);
        let clean_label = label.trim();
        let label_chars = clean_label.chars().count();
        ensure!(
            (1..=80).contains(&label_chars),
            "Voice label must be 1 to 80 characters"
        );
        ensure!(
            !has_control_chars(clean_label),
            "Voice label must not contain control characters"
        );

        let clean_lang = normalize_language_tag(request.language)?;
        let clean_text = request.text.trim();
        let text_chars = clean_text.chars().count();
        ensure!(
            (1..=300).contains(&text_chars),
            "Sample text must be 1 to 300 characters"
        );

        let normalized_supported = match request.supported_languages {
            Some(langs) => Some(normalize_supported_languages(langs.iter().copied())?),
            None => None,
        };

        let (instruct_str, reference_str) = match request.source {
            VoiceCloneSource::Instruct(raw) => {
                let clean = raw.trim();
                ensure!(!clean.is_empty(), "Voice instruction must not be empty");
                (clean.to_string(), String::new())
            }
            VoiceCloneSource::ReferenceWav(path) => {
                let abs = clean_absolute(path)?;
                ensure!(
                    abs.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("wav")),
                    "Reference audio must be a .wav file: {}",
                    abs.display()
                );
                validate_wav_source(&abs)?;
                (String::new(), abs.to_string_lossy().into_owned())
            }
        };

        let clean_base_id = match (request.base_voice_id, request.emotion) {
            (None, None) => None,
            (Some(_), None) | (None, Some(_)) => {
                bail!("Both base_voice_id and emotion must be provided together");
            }
            (Some(raw_base), Some(emo)) => {
                let base_id = raw_base.trim();
                ensure!(!base_id.is_empty(), "base_voice_id must not be empty");
                ensure!(
                    matches!(request.source, VoiceCloneSource::ReferenceWav(_)),
                    "Emotion variant creation requires a reference WAV file, not a voice instruction"
                );
                let base_voice = self.find_base_voice_for_variant(base_id, cancel)?;
                ensure!(
                    base_voice.supports_language(&clean_lang),
                    "Emotion variant language {:?} is incompatible with base voice {:?} ({})",
                    clean_lang,
                    base_voice.id,
                    base_voice.language
                );
                if let Some(existing) = self
                    .voices
                    .iter()
                    .find(|v| v.base_voice_id == base_id && v.emotion == emo.as_str())
                {
                    bail!(
                        "Base voice {:?} already has emotion {} ({:?})",
                        base_id,
                        emo,
                        existing.id
                    );
                }
                Some(base_id.to_string())
            }
        };

        let mut payload = json!({
            "command": "create_voice",
            "label": clean_label,
            "language": clean_lang,
            "text": clean_text,
            "instruct": instruct_str,
            "reference": reference_str,
        });
        if let (Some(base_id), Some(emo)) = (clean_base_id, request.emotion)
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("base_voice_id".to_string(), Value::String(base_id));
            obj.insert(
                "emotion".to_string(),
                Value::String(emo.as_str().to_string()),
            );
        }
        if let Some(langs) = normalized_supported
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("supported_languages".to_string(), json!(langs));
        }

        let result_val = self
            .process
            .send_request(&payload, self.config.timeout, cancel)?;
        if cancel.load(Ordering::Acquire) {
            bail!("Speech operation cancelled");
        }

        let reply: CreateVoiceReply = serde_json::from_value(result_val)
            .context("TTS worker returned malformed create_voice result")?;
        let mut voice = Voice::try_from(reply.voice)?;
        let preview_raw = reply.preview.trim();
        ensure!(
            !preview_raw.is_empty(),
            "TTS worker create_voice returned empty preview path"
        );
        let preview = clean_absolute(Path::new(preview_raw))?;
        ensure!(
            !is_reparse_or_symlink(&preview),
            "TTS worker create_voice returned symlink preview WAV: {}",
            preview.display()
        );
        ensure!(
            preview.is_file(),
            "TTS worker create_voice did not produce preview WAV at {}",
            preview.display()
        );
        validate_wav(&preview).with_context(|| {
            format!(
                "TTS worker create_voice produced invalid preview WAV at {}",
                preview.display()
            )
        })?;
        if voice.preview.is_none() {
            voice.preview = Some(preview.clone());
        }

        if let Some(slot) = self.voices.iter_mut().find(|v| v.id == voice.id) {
            *slot = voice.clone();
        } else {
            self.voices.push(voice.clone());
        }
        self.voice_indices = None;

        Ok(CreatedVoice { voice, preview })
    }

    fn find_base_voice_for_variant(&mut self, base_id: &str, cancel: &AtomicBool) -> Result<Voice> {
        let mut found = self.voices.iter().find(|v| v.id == base_id).cloned();
        if found.is_none() && self.supports_voices_refresh {
            self.refresh_voices(cancel)?;
            found = self.voices.iter().find(|v| v.id == base_id).cloned();
        }
        let base = found.ok_or_else(|| anyhow::anyhow!("Unknown base_voice_id {base_id:?}"))?;
        ensure!(
            base.is_base_voice(),
            "Cannot attach emotion variant to non-base voice {base_id:?}"
        );
        Ok(base)
    }

    /// Resolves `voice` for `language`. When `voice` is empty, selects the deterministic
    /// default voice for `language` (preferring base voices over emotion variants).
    pub fn resolve_voice(
        &mut self,
        voice: &str,
        language: &str,
        cancel: &AtomicBool,
    ) -> Result<Voice> {
        let clean_lang = language.trim();
        ensure!(!clean_lang.is_empty(), "language must be non-empty");
        let clean_voice = voice.trim();

        if let Some(found) = self.find_voice_local(clean_voice, clean_lang)? {
            return Ok(found);
        }

        if self.supports_voices_refresh {
            self.refresh_voices(cancel)?;
            if let Some(found) = self.find_voice_local(clean_voice, clean_lang)? {
                return Ok(found);
            }
        }

        if clean_voice.is_empty() {
            bail!(
                "No {} voice available for language {:?}",
                self.config.engine,
                clean_lang
            );
        }
        bail!(
            "Unknown voice {:?} for loaded {} catalog",
            clean_voice,
            self.config.engine
        );
    }

    fn find_voice_local(&mut self, clean_voice: &str, clean_lang: &str) -> Result<Option<Voice>> {
        if clean_voice.is_empty() {
            let preferred = self
                .voices
                .iter()
                .find(|v| v.is_base_voice() && v.supports_language(clean_lang))
                .or_else(|| self.voices.iter().find(|v| v.supports_language(clean_lang)));
            return Ok(preferred.cloned());
        }

        let indices = self.voice_indices.get_or_insert_with(|| {
            let mut indices = HashMap::with_capacity(self.voices.len());
            for (index, voice) in self.voices.iter().enumerate() {
                // A duplicate ID must still select the first entry before checking language.
                indices.entry(voice.id.clone()).or_insert(index);
            }
            indices
        });
        if let Some(&index) = indices.get(clean_voice) {
            let matched = &self.voices[index];
            ensure!(
                matched.supports_language(clean_lang),
                "Voice {:?} ({}) does not support language {:?}",
                matched.id,
                matched.language,
                clean_lang
            );
            return Ok(Some(matched.clone()));
        }
        Ok(None)
    }

    fn prepare_text_for_voice(
        &mut self,
        voice: &Voice,
        text: &str,
        cancel: &AtomicBool,
    ) -> Result<String> {
        if self.config.engine != Engine::Espeak || !voice.supports_language("ja") {
            return Ok(text.to_string());
        }
        if !contains_japanese_kanji(text) {
            return Ok(fold_espeak_small_kana(text));
        }
        if self.kana_converter.is_none() {
            let python = self.resolve_kana_python()?;
            let mut converter =
                JapaneseKanaConverter::with_python(python, self.config.env.clone())?;
            converter.set_timeout(self.config.timeout);
            self.kana_converter = Some(converter);
        }
        let converter = self
            .kana_converter
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("Japanese kana converter unexpectedly missing"))?;
        converter.prepare(text, cancel)
    }

    fn resolve_kana_python(&self) -> Result<std::path::PathBuf> {
        if let Some(explicit) = &self.config.kana_python {
            return Ok(explicit.clone());
        }
        let has_pythonpath = self
            .config
            .env
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("PYTHONPATH"));
        if has_pythonpath || python_exe_has_package(&self.config.python, "pykakasi") {
            return Ok(self.config.python.clone());
        }
        if let Ok(found) = discover_kana_python() {
            return Ok(found);
        }
        // Fall back to worker Python so missing-pykakasi fails loudly with a clear pykakasi error.
        Ok(self.config.python.clone())
    }

    /// Synthesizes `text` into a validated WAV file at `destination`.
    ///
    /// - For eSpeak NG Japanese (`ja`) synthesis, automatically converts CJK/Kanji
    ///   ideographs to kana readings via local `pykakasi` (skipping Python for kana-only text).
    /// - Stages output to a sibling temporary WAV file in `destination.parent()`,
    ///   verifies with [`validate_wav`], and promotes atomically.
    pub fn synthesize(
        &mut self,
        language: &str,
        voice: &str,
        text: &str,
        destination: &Path,
        cancel: &AtomicBool,
    ) -> Result<SynthesisResult> {
        ensure_not_cancelled(cancel)?;
        ensure!(!text.trim().is_empty(), "text must be a non-empty string");
        let clean_lang = language.trim();
        ensure!(
            !clean_lang.is_empty(),
            "language must be a non-empty string"
        );

        let dst_abs = clean_absolute(destination)?;
        ensure!(
            !dst_abs.is_dir(),
            "destination must not be a directory: {}",
            dst_abs.display()
        );
        let parent = dst_abs.parent().ok_or_else(|| {
            anyhow::anyhow!(
                "destination must have a parent directory: {}",
                dst_abs.display()
            )
        })?;
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "Failed to create destination parent directory: {}",
                parent.display()
            )
        })?;

        let selected = self.resolve_voice(voice, clean_lang, cancel)?;
        let prepared_text = self.prepare_text_for_voice(&selected, text, cancel)?;
        let stage = create_staging_wav(parent)?;
        let stage_abs = clean_absolute(&stage)?;

        let payload = json!({
            "command": "synthesize",
            "text": prepared_text,
            "voice_id": selected.id,
            "language": clean_lang,
            "output_path": stage_abs.to_string_lossy(),
        });

        let result_val = self
            .process
            .send_request(&payload, self.config.timeout, cancel)?;
        if cancel.load(Ordering::Acquire) {
            bail!("Speech synthesis cancelled");
        }

        let parsed: SynthReply =
            serde_json::from_value(result_val).unwrap_or(SynthReply { sample_rate: None });
        let wav_info = validate_wav(&stage_abs).with_context(|| {
            format!(
                "Worker produced invalid WAV output for {}",
                dst_abs.display()
            )
        })?;

        stage.persist(&dst_abs).map_err(|e| {
            anyhow::anyhow!(
                "Failed to promote validated WAV to {}: {}",
                dst_abs.display(),
                e.error
            )
        })?;

        Ok(SynthesisResult {
            output_path: dst_abs,
            sample_rate: parsed.sample_rate.unwrap_or(wav_info.sample_rate),
            wav_info,
        })
    }

    /// Synthesizes 1..=8 OmniVoice clips in one batched worker request and validates every WAV.
    pub fn synthesize_batch(
        &mut self,
        clips: &[BatchClip<'_>],
        cancel: &AtomicBool,
    ) -> Result<Vec<SynthesisResult>> {
        ensure_not_cancelled(cancel)?;
        ensure!(
            self.config.engine == Engine::OmniVoice
                && (1..=OMNI_MAX_BATCH_CLIPS).contains(&clips.len()),
            "OmniVoice batch must contain 1 to {OMNI_MAX_BATCH_CLIPS} clips"
        );

        let mut dst_paths = Vec::with_capacity(clips.len());
        let mut seen = HashSet::with_capacity(clips.len());
        let mut stages = Vec::with_capacity(clips.len());
        let mut json_clips = Vec::with_capacity(clips.len());

        for clip in clips {
            ensure!(
                !clip.text.trim().is_empty(),
                "text must be a non-empty string"
            );
            let clean_lang = clip.language.trim();
            ensure!(
                !clean_lang.is_empty(),
                "language must be a non-empty string"
            );
            let dst_abs = clean_absolute(clip.destination)?;
            ensure!(
                !dst_abs.is_dir(),
                "destination must not be a directory: {}",
                dst_abs.display()
            );
            ensure!(
                seen.insert(dst_abs.clone()),
                "Batch destination paths must be distinct: {}",
                dst_abs.display()
            );
            let parent = dst_abs.parent().ok_or_else(|| {
                anyhow::anyhow!(
                    "destination must have a parent directory: {}",
                    dst_abs.display()
                )
            })?;
            fs::create_dir_all(parent)?;
            let selected = self.resolve_voice(clip.voice, clean_lang, cancel)?;
            let stage = create_staging_wav(parent)?;
            let stage_abs = clean_absolute(&stage)?;
            json_clips.push(json!({
                "text": clip.text,
                "voice_id": selected.id,
                "language": clean_lang,
                "output_path": stage_abs.to_string_lossy(),
            }));
            stages.push((stage, stage_abs));
            dst_paths.push(dst_abs);
        }

        let timeout = if self.config.device == Device::Cpu {
            self.config
                .timeout
                .saturating_mul((clips.len().min(OMNI_MAX_BATCH_CLIPS)) as u32)
        } else {
            self.config.timeout
        };
        let _ = self.process.send_request(
            &json!({ "command": "synthesize_batch", "clips": json_clips }),
            timeout,
            cancel,
        )?;
        if cancel.load(Ordering::Acquire) {
            bail!("Speech synthesis cancelled");
        }

        let mut infos = Vec::with_capacity(stages.len());
        for (_, stage_abs) in &stages {
            infos.push(validate_wav(stage_abs)?);
        }

        let mut results = Vec::with_capacity(stages.len());
        for ((stage, _), (dst_abs, wav_info)) in
            stages.into_iter().zip(dst_paths.into_iter().zip(infos))
        {
            stage.persist(&dst_abs).map_err(|e| {
                anyhow::anyhow!(
                    "Failed to promote validated batch WAV to {}: {}",
                    dst_abs.display(),
                    e.error
                )
            })?;
            results.push(SynthesisResult {
                output_path: dst_abs,
                sample_rate: wav_info.sample_rate,
                wav_info,
            });
        }
        Ok(results)
    }

    /// Gracefully closes the worker (and any lazy kana converter) via `{"command":"close"}`,
    /// falling back to process-tree termination if either does not exit promptly.
    pub fn close(mut self) -> Result<()> {
        self.shutdown_graceful();
        Ok(())
    }

    fn shutdown_graceful(&mut self) {
        if let Some(kana) = self.kana_converter.take() {
            kana.close();
        }
        self.process.shutdown_graceful();
    }

    fn terminate_now(&mut self) {
        if let Some(mut kana) = self.kana_converter.take() {
            kana.terminate_now();
        }
        self.process.terminate_now();
    }
}

impl Drop for TtsWorker {
    fn drop(&mut self) {
        self.shutdown_graceful();
    }
}

/// Thread-safe reusable worker pool that keeps one loaded [`TtsWorker`] alive
/// across consecutive synthesis calls with matching configuration.
#[derive(Default)]
pub struct WorkerPool {
    slot: Mutex<Option<TtsWorker>>,
}

impl WorkerPool {
    /// Creates an empty [`WorkerPool`].
    pub const fn new() -> Self {
        Self {
            slot: Mutex::new(None),
        }
    }

    /// Returns the OS PID of the currently cached worker if one is loaded and alive.
    pub fn active_worker_pid(&self) -> Option<u32> {
        let mut guard = self.slot.lock().ok()?;
        let worker = guard.as_mut()?;
        if worker.is_alive() {
            worker.pid()
        } else {
            None
        }
    }

    /// Synthesizes using auto-discovered workspace configuration for `engine`,
    /// reusing the cached worker when configuration matches.
    pub fn synthesize(
        &self,
        engine: &str,
        language: &str,
        voice: &str,
        text: &str,
        destination: &Path,
        cancel: &AtomicBool,
    ) -> Result<SynthesisResult> {
        ensure_not_cancelled(cancel)?;
        let parsed_engine: Engine = engine.parse()?;
        let config = discover_engine_config(parsed_engine)?;
        self.synthesize_with_config(config, language, voice, text, destination, cancel)
    }

    /// Synthesizes using an explicit [`WorkerConfig`], reusing the cached worker
    /// whenever the normalized configuration matches and the process is alive.
    pub fn synthesize_with_config(
        &self,
        config: WorkerConfig,
        language: &str,
        voice: &str,
        text: &str,
        destination: &Path,
        cancel: &AtomicBool,
    ) -> Result<SynthesisResult> {
        ensure_not_cancelled(cancel)?;
        let config = config.normalized_and_validated()?;
        let mut guard = self
            .slot
            .lock()
            .map_err(|_| anyhow::anyhow!("TTS worker pool lock poisoned"))?;

        let needs_spawn = if let Some(existing) = guard.as_mut() {
            if existing.config() == &config && existing.is_alive() {
                false
            } else {
                if let Some(old) = guard.take() {
                    let _ = old.close();
                }
                true
            }
        } else {
            true
        };

        if needs_spawn {
            let worker = TtsWorker::spawn(config, cancel)?;
            *guard = Some(worker);
        }

        let result = {
            let worker = guard
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("TTS worker slot unexpectedly empty"))?;
            worker.synthesize(language, voice, text, destination, cancel)
        };

        if result.is_err() {
            let should_evict =
                cancel.load(Ordering::Acquire) || guard.as_mut().is_none_or(|w| !w.is_alive());
            if should_evict && let Some(mut dead) = guard.take() {
                dead.terminate_now();
            }
        }

        result
    }

    /// Gracefully shuts down any cached worker currently held by this pool.
    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.slot.lock()
            && let Some(worker) = guard.take()
        {
            let _ = worker.close();
        }
    }
}

fn ensure_not_cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        bail!("Speech synthesis cancelled");
    }
    Ok(())
}

fn create_staging_wav(parent: &Path) -> Result<TempPath> {
    let file = Builder::new()
        .prefix(".reader-speech-")
        .suffix(".wav")
        .tempfile_in(parent)
        .with_context(|| format!("Failed to create staging WAV file in {}", parent.display()))?;
    Ok(file.into_temp_path())
}
