//! Offline local TTS subprocess client, user preset store, Japanese kana preprocessing,
//! and WAV validator for StoryAudiobook (M3).
//!
//! `reader-speech` manages the Python `tts_worker.py` JSON-Lines subprocess protocol
//! over `stdin`/`stdout` with strict offline environment flags, responsive
//! [`AtomicBool`](std::sync::atomic::AtomicBool) cancellation, process-tree cleanup,
//! worker reuse, safe voice creation, user preset CRUD with in-use lock protection,
//! local `pykakasi` Japanese Kanji-to-kana conversion for eSpeak NG, and PCM-16 WAV
//! validation before promoting synthesized output.
//!
//! # Simple API
//!
//! - [`available_engines`] discovers locally installed engines (`vieneu`, `omnivoice`,
//!   `kokoro`, `espeak`, `supertonic`) anchored to the workspace root.
//! - [`synthesize`] synthesizes `text` to `destination` using an auto-discovered
//!   CPU runtime, reusing a shared loaded [`TtsWorker`] across calls and picking a
//!   deterministic default base voice when `voice` is empty.
//! - [`shutdown_shared_worker`] gracefully closes the shared cached worker.
//!
//! # Reusable Worker & Voice Creation API
//!
//! - [`WorkerConfig`] describes interpreter, worker script, model directory, device,
//!   optional Hugging Face cache (`vieneu`), optional voice preset directory
//!   (`omnivoice`), optional `pykakasi` Python (`espeak` Japanese), and command timeout.
//! - [`TtsWorker`] loads one model offline, exposes [`TtsWorker::voices`],
//!   [`TtsWorker::voices_for_language`], [`TtsWorker::refresh_voices`],
//!   [`TtsWorker::create_voice`] (on engines supporting it, e.g. `omnivoice`),
//!   [`TtsWorker::synthesize`], [`TtsWorker::synthesize_batch`], and closes safely on
//!   [`TtsWorker::close`] or [`Drop`].
//! - [`WorkerPool`] manages reusable worker caching for explicit [`WorkerConfig`]s.
//!
//! # User Preset Management & In-Use Locks
//!
//! - [`PresetStore`] safely lists, creates, updates, and deletes (archives to
//!   `.deleted-presets/`) user presets while preserving built-in presets, custom files,
//!   custom `voice.json` fields, `.legacy-backup`, and distinct `base.wav`.
//! - [`VoiceInUseRegistry`] and [`PresetLockCheck`] protect active or project-referenced
//!   presets against concurrent modification or deletion (fail-closed).
//!
//! # Japanese Kana Parity
//!
//! - [`prepare_espeak_japanese_text`] and [`JapaneseKanaConverter`] convert CJK/Kanji
//!   ideographs to kana readings via local `pykakasi` when synthesizing eSpeak NG
//!   Japanese, while passing kana-only and non-CJK text through in pure Rust without
//!   spawning Python.
//!
//! # Scope and Known Limitations
//!
//! - M3 covers local TTS synthesis, voice preset CRUD, Japanese kana preparation, and
//!   WAV validation; MP3/M4B encoding (`reader-export`) and SQLite persistence
//!   (`reader-storage`) belong to sibling crates.
//! - Local auto-discovery targets CPU offline inference (`Device::Cpu`).
//! - Japanese Kanji-to-kana conversion requires a local Python environment with
//!   `pykakasi` installed; kana-only text requires no Python dependency.

mod discovery;
mod kana;
mod presets;
mod process;
mod sha256;
mod types;
mod wav;
mod worker;

use anyhow::Result;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

pub use discovery::{
    available_engines, available_engines_in, discover_all_configs, discover_engine_config,
    discover_engine_config_in, discover_kana_python, discover_kana_python_in,
    discover_worker_script_in, discover_workspace_root,
};
pub use kana::{
    JapaneseKanaConverter, contains_japanese_kanji, fold_espeak_small_kana, is_japanese_cjk_char,
    prepare_espeak_japanese_text, prepare_espeak_japanese_text_with_python,
};
pub use presets::{
    CreateUserPresetRequest, DeletePresetOutcome, NoExternalLocks, PresetEntry, PresetKind,
    PresetLockCheck, PresetLockStatus, PresetMutationOp, PresetOrigin, PresetSamplesSummary,
    PresetStore, UpdateUserPresetRequest, UserPreset, VoiceInUseLease, VoiceInUseRegistry,
    validate_preset_name,
};
pub use types::{
    BatchClip, CANONICAL_SUPPORTED_LANGUAGES, CreateVoiceRequest, CreatedVoice,
    DEFAULT_WORKER_TIMEOUT, Device, Engine, SUPPORTED_ENGINES, SynthesisResult, Voice,
    VoiceCloneSource, VoiceEmotion, WavInfo, WorkerConfig, language_matches,
};
pub use wav::validate_wav;
pub use worker::{TtsWorker, WorkerPool};

static SHARED_POOL: OnceLock<WorkerPool> = OnceLock::new();

fn shared_pool() -> &'static WorkerPool {
    SHARED_POOL.get_or_init(WorkerPool::new)
}

/// Synthesizes `text` into a validated WAV file at `destination` using an auto-discovered
/// local offline CPU worker for `engine`.
///
/// - When `voice` is empty (or whitespace-only), selects the default compatible base voice
///   for `language`.
/// - Reuses a shared loaded [`TtsWorker`] across consecutive calls with the same engine
///   configuration.
/// - Polls `cancel` during model load and synthesis, terminating the worker process tree
///   promptly if cancelled.
pub fn synthesize(
    engine: &str,
    language: &str,
    voice: &str,
    text: &str,
    destination: &Path,
    cancel: &AtomicBool,
) -> Result<()> {
    let _ = shared_pool().synthesize(engine, language, voice, text, destination, cancel)?;
    Ok(())
}

/// Gracefully closes the shared worker held by [`synthesize`], if one is currently loaded.
pub fn shutdown_shared_worker() {
    if let Some(pool) = SHARED_POOL.get() {
        pool.shutdown();
    }
}
