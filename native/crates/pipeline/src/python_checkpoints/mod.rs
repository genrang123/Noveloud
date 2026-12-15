//! Read-only Python checkpoint compatibility and native continuation of verified translation tails.
//!
//! # Supported scope
//!
//! - Opening a closed, checkpointed Python project directory (`project.db` or active run in
//!   `.project-runs/catalog.sqlite3`) strictly read-only (`mode=ro&immutable=1`, `PRAGMA query_only=ON`)
//!   without creating `-wal`, `-shm`, or `-journal` sidecars.
//! - Schema versions `11` and `12` with all required modern checkpoint tables (`volume_prescans`,
//!   `chapter_povs`, `script_chunks`, `work`, `chapter_runs`, `characters`, `aliases`, `spans`,
//!   `translations`, `glossary`, `facts`, `address_rules`).
//! - Exact SHA-256 fingerprint (`_digest`) and ID validation for:
//!   - Volume prescan (`volume_prescans` + `work(kind='prescan')`)
//!   - Chapter Phase-1 analysis & reconciliation (`script_chunks` units `-2 - start`, `0` combined, `-1`, plus `spans`)
//!   - Chapter Phase-2 translation (`script_chunks` single-batch/published `unit >= 0` and multi-batch `batch_texts` groups)
//!   - Canonical `original` and matching-source-language editions (0 translation calls)
//! - Explicit blocking on `uncertain` receipts across `work`, `script_chunks`, and `volume_prescans`,
//!   as well as `failed`/`running` states, exact hash mismatches, `DialogueNarratorSpeaker`, and
//!   corrupt or incomplete checkpoints.
//!
//! # Unsupported operations
//!
//! All of the following are explicitly unsupported and never performed by this module:
//! - Running LLM repair on `_repair_candidate` drafts
//! - Writing, repairing, or migrating `project.db`, `catalog.sqlite3`, `token-usage.db`, or `library.db`
//! - Legacy database schemas `v1`–`v10` (must be upgraded via Python or `reader-recovery` first) or schemas `> v12`
//! - Recovering uncheckpointed `-wal` or hot `-journal` sidecars (close Studio and checkpoint first)
//! - Forced reruns / staged checkpoints (`force=True`, `staged=True`, `rerun_progress`, non-`continue` `studio.production.*`)
//! - Post-translation voice selection (`work(kind='voice')`), address proposal, speaker repair, and TTS audio synthesis
//!
//! [`PythonTranslationPlan`] sends missing translation batches with explicit consent and
//! stores validated replies in a native journal outside the closed Python copy.

mod context;
mod continuation;
mod inspect;
mod prescan_prompt;
mod readonly;

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use reader_ai::{ChatConfig, ResponseMode};
use reader_script::analysis::Pov;
use reader_script::identities::Character;
use reader_script::reconcile::Reconciliation;
use rusqlite::Connection;
use thiserror::Error;

use crate::Passage;

pub use continuation::{
    PythonTranslationClient, PythonTranslationPlan, PythonTranslationProgress,
    PythonTranslationResult, PythonTranslationRetry, continuation_journals,
};

pub type Result<T> = std::result::Result<T, PythonCheckpointError>;

#[derive(Debug, Error)]
pub enum PythonCheckpointError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Script(#[from] reader_script::ScriptError),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("unsafe project path: {0}")]
    UnsafePath(String),
    #[error("uncheckpointed SQLite database: {0}")]
    UncheckpointedDatabase(String),
    #[error("invalid project run catalog: {0}")]
    InvalidCatalog(String),
    #[error("unsupported project schema v{version}: {detail}")]
    UnsupportedSchema { version: i64, detail: String },
    #[error("chapter {0} was not found in active_chapters")]
    MissingChapter(i64),
    #[error("volume {0} was not found")]
    MissingVolume(i64),
    #[error(transparent)]
    Ai(#[from] reader_ai::AiError),
    #[error("Python checkpoint blocks translation continuation")]
    ContinuationBlocked(Box<BlockedContinue>),
    #[error("chapter has no verified missing translation suffix")]
    NoVerifiedTranslationTail,
    #[error("continuation inputs or native journal binding changed")]
    ContinuationChanged,
    #[error("retry approval is stale or belongs to another batch or journal")]
    StaleRetry,
}

/// Provider settings matching Python `ChatClient.config` used to compute checkpoint SHA-256 hashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PythonProviderConfig {
    /// Base URL without `/chat/completions`, normalized according to Python `normalize_base_url`.
    pub base_url: String,
    pub model: String,
    pub mode: ResponseMode,
}

impl PythonProviderConfig {
    /// Construct and normalize a Python-compatible provider configuration without any network calls.
    pub fn new(base_url: &str, model: &str, mode: ResponseMode) -> Result<Self> {
        let normalized_url = normalize_python_base_url(base_url)?;
        let cleaned_model = model.trim();
        if cleaned_model.is_empty() || cleaned_model.chars().any(|c| (c as u32) < 32) {
            return Err(PythonCheckpointError::InvalidInput(
                "model must be a non-empty string without control characters".into(),
            ));
        }
        Ok(Self {
            base_url: normalized_url,
            model: cleaned_model.to_owned(),
            mode,
        })
    }

    /// Convert a native [`reader_ai::ChatConfig`] by stripping the `/chat/completions` suffix.
    pub fn from_chat_config(config: &ChatConfig) -> Result<Self> {
        let url = config.endpoint.as_str();
        let base = url.strip_suffix("/chat/completions").unwrap_or(url);
        Self::new(base, &config.model, config.mode)
    }

    pub(crate) fn mode_str(&self) -> &'static str {
        match self.mode {
            ResponseMode::Prompt => "prompt",
            ResponseMode::JsonSchema => "json_schema",
        }
    }
}

/// Normalize a base URL identically to Python `chat_client.normalize_base_url` (offline syntax check only).
fn normalize_python_base_url(raw: &str) -> Result<String> {
    let cleaned = raw.trim();
    if cleaned.is_empty()
        || cleaned
            .chars()
            .any(|ch| ch.is_whitespace() || (ch as u32) < 32)
    {
        return Err(PythonCheckpointError::InvalidInput(
            "base URL must be non-empty without whitespace or control characters".into(),
        ));
    }
    if cleaned.contains('?') || cleaned.contains('#') {
        return Err(PythonCheckpointError::InvalidInput(
            "base URL must not contain a query or fragment".into(),
        ));
    }
    let (scheme_raw, rest) = cleaned.split_once("://").ok_or_else(|| {
        PythonCheckpointError::InvalidInput("base URL must include scheme://host".into())
    })?;
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(PythonCheckpointError::InvalidInput(
            "base URL scheme must be http or https".into(),
        ));
    }
    let (netloc, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if netloc.is_empty() || netloc.contains('@') {
        return Err(PythonCheckpointError::InvalidInput(
            "base URL must have a host and must not contain credentials".into(),
        ));
    }
    let (host_raw, port) = if let Some(after_open) = netloc.strip_prefix('[') {
        let close = after_open.find(']').ok_or_else(|| {
            PythonCheckpointError::InvalidInput("invalid IPv6 host in base URL".into())
        })?;
        let host_part = &after_open[..close];
        let tail = &after_open[close + 1..];
        let port = if let Some(port_str) = tail.strip_prefix(':') {
            Some(parse_positive_port(port_str)?)
        } else if tail.is_empty() {
            None
        } else {
            return Err(PythonCheckpointError::InvalidInput(
                "invalid port in base URL".into(),
            ));
        };
        (host_part, port)
    } else if let Some((h, p)) = netloc.rsplit_once(':') {
        (h, Some(parse_positive_port(p)?))
    } else {
        (netloc, None)
    };
    if host_raw.is_empty() {
        return Err(PythonCheckpointError::InvalidInput(
            "base URL must include a host".into(),
        ));
    }
    let host_lower = host_raw.to_ascii_lowercase();
    if scheme == "http" && !is_loopback_host(&host_lower) {
        return Err(PythonCheckpointError::InvalidInput(
            "HTTP is only allowed for loopback hosts; use HTTPS".into(),
        ));
    }
    let trimmed_path = path.trim_end_matches('/');
    let formatted_host = if host_lower.contains(':') {
        format!("[{host_lower}]")
    } else {
        host_lower
    };
    let formatted_netloc = match port {
        Some(p) => format!("{formatted_host}:{p}"),
        None => formatted_host,
    };
    Ok(format!("{scheme}://{formatted_netloc}{trimmed_path}"))
}

fn parse_positive_port(raw: &str) -> Result<u16> {
    let port: u16 = raw
        .parse()
        .map_err(|_| PythonCheckpointError::InvalidInput("invalid port in base URL".into()))?;
    if port == 0 {
        return Err(PythonCheckpointError::InvalidInput(
            "base URL port must be positive".into(),
        ));
    }
    Ok(port)
}

fn is_loopback_host(host_lower: &str) -> bool {
    if host_lower == "localhost" {
        return true;
    }
    host_lower
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// Request targeting one active chapter for offline Continue compatibility inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContinueRequest {
    pub chapter_id: i64,
    pub target_language: String,
    pub provider: PythonProviderConfig,
    /// If `Some(run)`, blocks when the project's active run does not match `run`.
    pub expected_run: Option<i64>,
}

/// Pipeline stage associated with a checkpoint, receipt, or block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointStage {
    Prescan,
    Analysis,
    Reconciliation,
    Translation { batch: usize },
    ChapterTranslation,
    ScriptIntegrity,
    ProductionControl,
}

/// Explicitly unsupported operations in read-only offline Continue compatibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsupportedOperation {
    LegacySchema { version: i64 },
    UnknownSchema { version: i64 },
    StagedRerun,
    RepairCandidate,
    LiveProviderCall,
    DatabaseWrite,
    VoiceSelection,
    AddressProposal,
    SpeakerRepair,
}

/// Exact Python receipt key `(chapter_id, kind, version, unit)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UncertainReceiptKey {
    pub chapter_id: i64,
    pub kind: String,
    pub version: String,
    pub unit: i64,
}

/// Reason Continue is blocked and must NOT automatically proceed or resend paid requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockReason {
    /// One or more prior paid requests ended in `state='uncertain'` and require explicit user confirmation.
    Uncertain { receipts: Vec<UncertainReceiptKey> },
    /// One or more prior requests ended in `state='failed'`.
    Failed { receipts: Vec<UncertainReceiptKey> },
    /// One or more units are stuck in `state='running'`.
    Running { receipts: Vec<UncertainReceiptKey> },
    /// Stored SHA-256 fingerprint does not match the exact hash computed from current inputs and provider config.
    HashMismatch {
        stage: CheckpointStage,
        unit: i64,
        expected_hash: String,
        stored_hash: Option<String>,
    },
    /// Stored checkpoint JSON, span coverage, or identity mapping failed validation.
    InvalidCheckpoint {
        stage: CheckpointStage,
        detail: String,
    },
    /// Dialogue segment is assigned to `SYS_NARRATOR` (matching Python `DialogueNarratorSpeakerError`).
    DialogueNarratorSpeaker { flagged_span_ids: Vec<i64> },
    /// Active project run differs from `ContinueRequest::expected_run`.
    RunMismatch { expected_run: i64, actual_run: i64 },
    /// An unsupported operation or state prevents safe offline Continue.
    Unsupported {
        operation: UnsupportedOperation,
        detail: String,
    },
}

/// Validated volume prescan outputs reusable across all chapters in the volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReusablePrescan {
    pub volume_id: i64,
    pub run_number: i64,
    pub fingerprint: String,
    pub pov_resolution_done: bool,
    pub characters: Vec<Character>,
    pub chapter_povs: BTreeMap<i64, Pov>,
}

/// Inspection outcome for one volume's prescan checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrescanCheckpoint {
    NotEligible,
    Reusable(ReusablePrescan),
    Pending,
    Blocked(BlockReason),
}

/// Validated Phase-1 analysis + reconciliation state for a chapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReusablePhase1 {
    pub edition_version: String,
    pub passages: Vec<Passage>,
    pub registry: Vec<Character>,
    pub reconciliation: Reconciliation,
    pub metadata_fingerprint: Option<String>,
    pub reconcile_fingerprint: Option<String>,
}

/// One validated translation batch checkpoint (`batch_texts`) for a multi-batch chapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReusableTranslationBatch {
    pub batch: usize,
    pub unit: i64,
    pub end_offset: i64,
    pub fingerprint: String,
    pub span_range: Range<usize>,
    pub texts: Vec<String>,
}

/// Fully reusable chapter outputs verified offline against Python checkpoints (0 AI calls needed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReusableChapter {
    pub chapter_id: i64,
    pub run_number: i64,
    pub target_language: String,
    pub original_mode: bool,
    pub prescan: PrescanCheckpoint,
    pub passages: Vec<Passage>,
    pub registry: Vec<Character>,
    pub reconciliation: Reconciliation,
    pub validated_hashes: Vec<(CheckpointStage, i64, String)>,
}

/// The next missing batch after a verified prefix. These are dependency metadata,
/// not a stored receipt, proof of billing, or permission to contact a provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingTranslationBatch {
    pub batch: usize,
    pub unit: i64,
    pub end_offset: i64,
    pub span_range: Range<usize>,
    pub fingerprint: String,
}

/// Unblocked partial checkpoint state when earlier stages/batches are reusable and later ones are pending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialContinue {
    pub chapter_id: i64,
    pub run_number: i64,
    pub target_language: String,
    pub prescan: PrescanCheckpoint,
    pub phase1: Option<ReusablePhase1>,
    pub translation_batches: Vec<ReusableTranslationBatch>,
    pub next_translation: Option<PendingTranslationBatch>,
    pub pending_stages: Vec<CheckpointStage>,
    pub validated_hashes: Vec<(CheckpointStage, i64, String)>,
}

/// Blocked Continue inspection result, preserving exact block reason and any safely validated prefix outputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedContinue {
    pub chapter_id: i64,
    pub run_number: i64,
    pub target_language: String,
    pub stage: CheckpointStage,
    pub reason: BlockReason,
    pub reusable_prescan: Option<ReusablePrescan>,
    pub reusable_phase1: Option<ReusablePhase1>,
    pub reusable_translation_batches: Vec<ReusableTranslationBatch>,
}

/// A previously captured, offline reply for one missing Python translation batch.
/// The fingerprint covers the source, provider, edition and preceding translations.
pub struct OfflineTranslationBatch {
    pub fingerprint: String,
    pub response: serde_json::Value,
}

/// Top-level result of inspecting Python Continue checkpoints for a chapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContinueOutcome {
    Complete(ReusableChapter),
    Partial(PartialContinue),
    Blocked(BlockedContinue),
}

/// Summary of an active chapter in the opened Python project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PythonChapterInfo {
    pub id: i64,
    pub volume_id: i64,
    pub volume_title: String,
    pub title: String,
    pub included: bool,
    pub source_language: String,
    pub char_len: usize,
}

/// Read-only handle to a closed, checkpointed Python StoryAudiobook project.
pub struct PythonProject {
    root: PathBuf,
    db_path: PathBuf,
    active_run: i64,
    main_run: i64,
    schema_version: i64,
    novel_id: String,
    db: Connection,
    _guard: std::fs::File,
}

impl PythonProject {
    /// Open the active run's `project.db` strictly read-only (`mode=ro&immutable=1`).
    ///
    /// Rejects symlinks/reparse points, invalid `.project-runs/catalog.sqlite3`, uncheckpointed
    /// `-wal`/`-journal` sidecars, and schema versions outside `{11, 12}`.
    pub fn open_readonly(project_root: impl AsRef<Path>) -> Result<Self> {
        let root = std::path::absolute(project_root.as_ref())?;
        let selection = readonly::resolve_active_run(&root)?;
        let (db, guard) = readonly::open_immutable_readonly(&selection.db_path)?;
        let schema_version = readonly::validate_project_schema(&db)?;
        let novel_id = context::setting(&db, "novel_id")?
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| PythonCheckpointError::UnsupportedSchema {
                version: schema_version,
                detail: "missing non-empty settings['novel_id']".into(),
            })?;
        Ok(Self {
            root,
            db_path: selection.db_path,
            active_run: selection.active_run,
            main_run: selection.main_run,
            schema_version,
            novel_id,
            db,
            _guard: guard,
        })
    }

    pub fn project_root(&self) -> &Path {
        &self.root
    }

    pub fn database_path(&self) -> &Path {
        &self.db_path
    }

    pub fn active_run(&self) -> i64 {
        self.active_run
    }

    pub fn main_run(&self) -> i64 {
        self.main_run
    }

    pub fn schema_version(&self) -> i64 {
        self.schema_version
    }

    pub fn novel_id(&self) -> &str {
        &self.novel_id
    }

    pub fn list_chapters(&self) -> Result<Vec<PythonChapterInfo>> {
        let mut stmt = self.db.prepare(
            "SELECT c.id, c.volume_id, v.title, c.title, c.included, c.text
             FROM active_chapters c
             JOIN volumes v ON c.volume_id = v.id
             ORDER BY v.id, c.id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)? != 0,
                row.get::<_, String>(5)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, volume_id, volume_title, title, included, text) = row?;
            let source_language = context::volume_source_info(&self.db, volume_id)?.language;
            out.push(PythonChapterInfo {
                id,
                volume_id,
                volume_title,
                title,
                included,
                source_language,
                char_len: text.chars().count(),
            });
        }
        Ok(out)
    }

    /// Inspect and validate a volume's prescan checkpoint strictly read-only.
    pub fn inspect_volume_prescan(
        &self,
        volume_id: i64,
        provider: &PythonProviderConfig,
    ) -> Result<PrescanCheckpoint> {
        inspect::inspect_volume_prescan(&self.db, &self.novel_id, volume_id, provider)
    }

    /// Inspect paid Python checkpoints for one chapter on Continue without mutating disk or calling APIs.
    pub fn inspect_chapter_continue(&self, request: &ContinueRequest) -> Result<ContinueOutcome> {
        inspect::inspect_chapter_continue(
            &self.db,
            self.active_run,
            &self.novel_id,
            request,
            None,
            None,
        )
    }

    /// Reconstruct only the next dependency after the supplied, consecutive offline replies.
    /// Later batch fingerprints cannot be known until the earlier wording is validated.
    pub fn next_translation_batch(
        &self,
        request: &ContinueRequest,
        replies: &[OfflineTranslationBatch],
    ) -> Result<PendingTranslationBatch> {
        if request.expected_run != Some(self.active_run) {
            return Err(PythonCheckpointError::InvalidInput(
                "expected active run required".into(),
            ));
        }
        let mut remaining = replies.iter();
        if let ContinueOutcome::Partial(partial) = inspect::inspect_chapter_continue(
            &self.db,
            self.active_run,
            &self.novel_id,
            request,
            Some(&mut remaining),
            None,
        )? && remaining.len() == 0
            && let Some(next) = partial.next_translation
        {
            return Ok(next);
        }
        Err(PythonCheckpointError::InvalidInput(
            "no verified next translation batch".into(),
        ))
    }

    /// Preview a paused multi-batch chapter using only supplied responses for its missing suffix.
    /// This returns text for comparison, never a persisted receipt or permission to send a request.
    pub fn preview_translation_tail(
        &self,
        request: &ContinueRequest,
        replies: &[OfflineTranslationBatch],
    ) -> Result<Vec<Passage>> {
        if request.expected_run != Some(self.active_run) || replies.is_empty() {
            return Err(PythonCheckpointError::InvalidInput(
                "offline preview requires the active run and at least one reply".into(),
            ));
        }
        let mut remaining = replies.iter();
        let outcome = inspect::inspect_chapter_continue(
            &self.db,
            self.active_run,
            &self.novel_id,
            request,
            Some(&mut remaining),
            None,
        )?;
        match outcome {
            ContinueOutcome::Complete(chapter) if remaining.len() == 0 => Ok(chapter.passages),
            _ => Err(PythonCheckpointError::InvalidInput(
                "chapter is blocked or replies do not exactly cover the missing translation batches".into(),
            )),
        }
    }
}
