//! Durable SQLite task queue for Noveloud 40 (Q14, Q15, Q20, Q39, Q42).
//!
//! Pure Rust + SQLite module with zero GUI dependencies, no built-in cache,
//! and no direct AI HTTP logic. State transitions are conditional and guarded
//! by monotonically increasing `generation` tokens so double-claims, stale
//! workers, and unconfirmed AI retries are structurally prevented.

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{
    Connection, OptionalExtension, Row, Statement, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const DB_FILE: &str = "queue.sqlite3";
pub const MAX_UNSENT_RECONNECTS: u32 = 3;
pub const MAX_PAYLOAD_BYTES: usize = 256 * 1024;

const SESSION_LOCK_FILE: &str = "queue.session.lock";
const QUEUE_APP_ID: i32 = 0x4E515534; // "NQU4"
const SCHEMA_VERSION: i32 = 1;
const SECRET_KEYS: &[&str] = &[
    "apikey",
    "secret",
    "secretkey",
    "accesstoken",
    "authtoken",
    "bearer",
    "authorization",
    "password",
    "passwd",
    "credential",
    "privatekey",
];

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobLane {
    Audio,
    Ai,
    Export,
}

impl JobLane {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Ai => "ai",
            Self::Export => "export",
        }
    }

    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "audio" => Ok(Self::Audio),
            "ai" => Ok(Self::Ai),
            "export" => Ok(Self::Export),
            _ => bail!("Unknown queue job lane: {raw}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Paused,
    NeedsAttention,
    Completed,
    Failed,
    Cancelled,
}

impl JobState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::NeedsAttention => "needs_attention",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "paused" => Ok(Self::Paused),
            "needs_attention" => Ok(Self::NeedsAttention),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            _ => bail!("Unknown queue job state: {raw}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    UserPaused,
    Interrupted,
    AppExit,
}

impl PauseReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserPaused => "user_paused",
            Self::Interrupted => "interrupted",
            Self::AppExit => "app_exit",
        }
    }

    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "user_paused" => Ok(Self::UserPaused),
            "interrupted" => Ok(Self::Interrupted),
            "app_exit" => Ok(Self::AppExit),
            _ => bail!("Unknown pause reason: {raw}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    AiUncertain,
    AiRateLimited,
    AiAuthFailed,
    AiQuotaExceeded,
    AiInvalidFormat,
    MissingVoices,
    GpuOutOfMemory,
    DiskFull,
    Other,
}

impl AttentionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AiUncertain => "ai_uncertain",
            Self::AiRateLimited => "ai_rate_limited",
            Self::AiAuthFailed => "ai_auth_failed",
            Self::AiQuotaExceeded => "ai_quota_exceeded",
            Self::AiInvalidFormat => "ai_invalid_format",
            Self::MissingVoices => "missing_voices",
            Self::GpuOutOfMemory => "gpu_out_of_memory",
            Self::DiskFull => "disk_full",
            Self::Other => "other",
        }
    }

    pub fn requires_explicit_ai_confirmation(self) -> bool {
        matches!(self, Self::AiUncertain)
    }

    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "ai_uncertain" => Ok(Self::AiUncertain),
            "ai_rate_limited" => Ok(Self::AiRateLimited),
            "ai_auth_failed" => Ok(Self::AiAuthFailed),
            "ai_quota_exceeded" => Ok(Self::AiQuotaExceeded),
            "ai_invalid_format" => Ok(Self::AiInvalidFormat),
            "missing_voices" => Ok(Self::MissingVoices),
            "gpu_out_of_memory" => Ok(Self::GpuOutOfMemory),
            "disk_full" => Ok(Self::DiskFull),
            "other" => Ok(Self::Other),
            _ => bail!("Unknown attention kind: {raw}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiUncertainDecision {
    ConfirmRetry,
    UseExistingAndContinue,
    CancelJob,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointKind {
    Local,
    Ai,
}

impl CheckpointKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Ai => "ai",
        }
    }

    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "local" => Ok(Self::Local),
            "ai" => Ok(Self::Ai),
            _ => bail!("Unknown checkpoint kind: {raw}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointState {
    InFlight,
    Done,
    UnsentError,
    Uncertain,
    NeedsAttention,
    RetryApproved,
    Superseded,
    ResolvedSkip,
}

impl CheckpointState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InFlight => "in_flight",
            Self::Done => "done",
            Self::UnsentError => "unsent_error",
            Self::Uncertain => "uncertain",
            Self::NeedsAttention => "needs_attention",
            Self::RetryApproved => "retry_approved",
            Self::Superseded => "superseded",
            Self::ResolvedSkip => "resolved_skip",
        }
    }

    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "in_flight" => Ok(Self::InFlight),
            "done" => Ok(Self::Done),
            "unsent_error" => Ok(Self::UnsentError),
            "uncertain" => Ok(Self::Uncertain),
            "needs_attention" => Ok(Self::NeedsAttention),
            "retry_approved" => Ok(Self::RetryApproved),
            "superseded" => Ok(Self::Superseded),
            "resolved_skip" => Ok(Self::ResolvedSkip),
            _ => bail!("Unknown checkpoint state: {raw}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClosePreference {
    Ask,
    MinimizeToTray,
    PauseAndExit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseDecision {
    ExitImmediately,
    PromptUser { running: usize, queued: usize },
    MinimizeToTray,
    PauseAndExit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewJob {
    pub kind: String,
    pub lane: JobLane,
    pub project_id: String,
    pub edition_id: String,
    pub title: String,
    pub subtitle: String,
    pub recipe_revision: i64,
    pub dedupe_key: Option<String>,
    pub payload_json: String,
    pub total_units: u32,
}

impl NewJob {
    pub fn new(
        kind: impl Into<String>,
        lane: JobLane,
        title: impl Into<String>,
        payload_json: impl Into<String>,
    ) -> Self {
        Self {
            kind: kind.into(),
            lane,
            project_id: String::new(),
            edition_id: String::new(),
            title: title.into(),
            subtitle: String::new(),
            recipe_revision: 1,
            dedupe_key: None,
            payload_json: payload_json.into(),
            total_units: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimPolicy {
    pub max_running: usize,
    pub lane: Option<JobLane>,
    pub max_running_in_lane: Option<usize>,
}

impl ClaimPolicy {
    pub fn sequential() -> Self {
        Self {
            max_running: 1,
            lane: None,
            max_running_in_lane: None,
        }
    }

    pub fn parallel(max_running: usize) -> Self {
        Self {
            max_running,
            lane: None,
            max_running_in_lane: None,
        }
    }

    pub fn for_lane(lane: JobLane, max_in_lane: usize, max_total: usize) -> Self {
        Self {
            max_running: max_total,
            lane: Some(lane),
            max_running_in_lane: Some(max_in_lane),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProgressUpdate<'a> {
    pub phase: &'a str,
    pub completed_units: u32,
    pub total_units: u32,
    pub fraction: f32,
    pub message: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobFailure {
    Fatal {
        message: String,
    },
    NeedsAttention {
        kind: AttentionKind,
        message: String,
        retry_after_secs: Option<u64>,
    },
}

impl JobFailure {
    pub fn fatal(message: impl Into<String>) -> Self {
        Self::Fatal {
            message: message.into(),
        }
    }

    pub fn needs_attention(kind: AttentionKind, message: impl Into<String>) -> Self {
        Self::NeedsAttention {
            kind,
            message: message.into(),
            retry_after_secs: None,
        }
    }

    pub fn rate_limited(message: impl Into<String>, retry_after_secs: Option<u64>) -> Self {
        Self::NeedsAttention {
            kind: AttentionKind::AiRateLimited,
            message: message.into(),
            retry_after_secs,
        }
    }

    pub fn ai_uncertain(message: impl Into<String>) -> Self {
        Self::NeedsAttention {
            kind: AttentionKind::AiUncertain,
            message: message.into(),
            retry_after_secs: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointInput<'a> {
    pub phase: &'a str,
    pub chapter_id: i64,
    pub unit_id: &'a str,
    pub input_hash: &'a str,
    pub artifact_ref: &'a str,
    pub detail_json: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiStepInput<'a> {
    pub phase: &'a str,
    pub chapter_id: i64,
    pub unit_id: &'a str,
    pub input_hash: &'a str,
    pub receipt_ref: &'a str,
    pub detail_json: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiStepOutcome<'a> {
    Done {
        receipt_ref: &'a str,
        artifact_ref: &'a str,
        detail_json: Option<&'a str>,
    },
    UnsentError {
        message: &'a str,
    },
    Uncertain {
        message: &'a str,
    },
    NeedsAttention {
        kind: AttentionKind,
        message: &'a str,
        retry_after_secs: Option<u64>,
        detail_json: Option<&'a str>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: i64,
    pub kind: String,
    pub lane: JobLane,
    pub project_id: String,
    pub edition_id: String,
    pub title: String,
    pub subtitle: String,
    pub recipe_revision: i64,
    pub dedupe_key: Option<String>,
    pub payload_json: String,
    pub position: i64,
    pub state: JobState,
    pub generation: i64,
    pub pause_reason: Option<PauseReason>,
    pub attention_kind: Option<AttentionKind>,
    pub attention_message: String,
    pub retry_after_secs: Option<u64>,
    pub needs_user_resume: bool,
    pub phase: String,
    pub completed_units: u32,
    pub total_units: u32,
    pub progress_fraction: f32,
    pub progress_message: String,
    pub result_json: Option<String>,
    pub error_message: String,
    pub created_at_ms: i64,
    pub started_at_ms: Option<i64>,
    pub updated_at_ms: i64,
    pub finished_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointRecord {
    pub id: i64,
    pub job_id: i64,
    pub job_generation: i64,
    pub kind: CheckpointKind,
    pub phase: String,
    pub chapter_id: i64,
    pub unit_id: String,
    pub input_hash: String,
    pub attempt: u32,
    pub state: CheckpointState,
    pub approved_from: Option<i64>,
    pub receipt_ref: String,
    pub artifact_ref: String,
    pub detail_json: String,
    pub error_message: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiStepDecision {
    Proceed {
        checkpoint_id: i64,
        attempt: u32,
    },
    AlreadyDone(CheckpointRecord),
    AlreadyResolvedSkip(CheckpointRecord),
    BlockedUncertain(CheckpointRecord),
    BlockedNeedsAttention(CheckpointRecord),
    RetryLimitReached {
        attempts: u32,
        last: CheckpointRecord,
    },
    StaleJob,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueCounts {
    pub running: usize,
    pub queued: usize,
    pub paused: usize,
    pub needs_attention: usize,
    pub completed: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub interrupted_pending: usize,
    pub uncertain_ai: usize,
}

impl QueueCounts {
    /// Q20 badge count: running + queued tasks.
    pub fn badge_count(&self) -> usize {
        self.running + self.queued
    }

    /// Q42 close guard: true when closing would interrupt active or waiting work.
    pub fn is_busy_for_close(&self) -> bool {
        self.running > 0 || self.queued > 0
    }

    /// Q15 startup recovery prompt indicator.
    pub fn has_recovery_prompt(&self) -> bool {
        self.interrupted_pending > 0 || self.uncertain_ai > 0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueSnapshot {
    pub jobs: Vec<JobRecord>,
    pub counts: QueueCounts,
    pub recovery_pending_ids: Vec<i64>,
    pub uncertain_ai_ids: Vec<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PauseForExitReport {
    pub paused_running_ids: Vec<i64>,
    pub paused_queued_ids: Vec<i64>,
    pub uncertain_ai_ids: Vec<i64>,
}

/// Persistent SQLite-backed task queue handle. Cheap to clone across threads.
#[derive(Clone)]
pub struct Queue {
    db_path: PathBuf,
    session_id: Arc<str>,
    _session_lock: Arc<File>,
}

impl Queue {
    /// Open or initialize `<root>/queue.sqlite3`.
    ///
    /// When no other live `Queue` handle owns `<root>`, runs startup recovery:
    /// `in_flight` AI checkpoints become `uncertain` (`NeedsAttention(AiUncertain)`)
    /// and previously `Running`/`Queued` jobs become `Paused(Interrupted)` so
    /// nothing auto-runs on restart without explicit user confirmation.
    pub fn open(root: &Path) -> Result<Self> {
        fs::create_dir_all(root)
            .with_context(|| format!("Creating queue root {}", root.display()))?;
        let db_path = root.join(DB_FILE);
        let lock_path = root.join(SESSION_LOCK_FILE);
        ensure_lock_file(&lock_path)?;

        let session_lock = acquire_session_lock(&lock_path, &db_path)?;
        let session_id: Arc<str> = format!(
            "p{}-s{}-{}",
            std::process::id(),
            NEXT_SESSION.fetch_add(1, Ordering::Relaxed),
            now_ms()
        )
        .into();

        Ok(Self {
            db_path,
            session_id,
            _session_lock: Arc::new(session_lock),
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// Return unfinished jobs in snapshot order, including paused jobs and jobs
    /// awaiting attention. Only matching rows are decoded and validated.
    pub fn nonterminal_jobs(&self) -> Result<Vec<JobRecord>> {
        let db = open_conn(&self.db_path)?;
        let mut stmt = db.prepare(&format!(
            "SELECT {JOB_COLUMNS} FROM queue_jobs
             WHERE state IN ('queued', 'running', 'paused', 'needs_attention')
             ORDER BY position ASC, id ASC"
        ))?;
        stmt.query_map([], map_job_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .collect()
    }

    fn with_tx<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut db = open_conn(&self.db_path)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = f(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    /// Enqueue one job. When `dedupe_key` matches an active job, returns that
    /// active job idempotently instead of inserting a duplicate.
    pub fn enqueue(&self, job: NewJob) -> Result<JobRecord> {
        validate_new_job(&job)?;
        self.with_tx(|tx| insert_job_tx(tx, &job, now_ms()))
    }

    /// Atomically enqueue a multi-book batch in sequential order (Q14).
    pub fn enqueue_batch(&self, jobs: &[NewJob]) -> Result<Vec<JobRecord>> {
        for job in jobs {
            validate_new_job(job)?;
        }
        self.with_tx(|tx| {
            let now = now_ms();
            let mut inserted = Vec::with_capacity(jobs.len());
            let mut statements = InsertStatements::default();
            for job in jobs {
                inserted.push(insert_job_with(tx, job, now, &mut statements)?);
            }
            Ok(inserted)
        })
    }

    /// Attach an AI task to the managed project published after analysis.
    pub fn attach_project(&self, id: i64, generation: i64, project: &Path) -> Result<bool> {
        ensure!(project.is_absolute(), "Invalid project path");
        self.with_tx(|tx|Ok(tx.execute("UPDATE queue_jobs SET project_id=?1,updated_at_ms=?2 WHERE id=?3 AND generation=?4 AND state='running'",params![project.display().to_string(),now_ms(),id,generation])?==1))
    }

    /// Count paused jobs awaiting startup confirmation without decoding the task list.
    /// This matches `QueueCounts::interrupted_pending`, excluding uncertain AI requests.
    pub fn interrupted_pending_count(&self) -> Result<usize> {
        let db = open_conn(&self.db_path)?;
        let count: i64 = db.query_row(
            "SELECT COUNT(*) FROM queue_jobs WHERE state = ?1 AND needs_user_resume <> 0",
            [JobState::Paused.as_str()],
            |row| row.get(0),
        )?;
        Ok(usize::try_from(count)?)
    }

    pub fn get(&self, id: i64) -> Result<Option<JobRecord>> {
        let db = open_conn(&self.db_path)?;
        fetch_job(&db, id)
    }

    /// Return jobs for one exact project ID in snapshot order. Only matching rows are decoded.
    pub fn jobs_for_project(&self, project_id: &str) -> Result<Vec<JobRecord>> {
        let db = open_conn(&self.db_path)?;
        let mut stmt = db.prepare(&format!(
            "SELECT {JOB_COLUMNS} FROM queue_jobs WHERE project_id = ?1"
        ))?;
        let mut rows = stmt.query([project_id])?;
        let mut jobs = Vec::new();
        while let Some(row) = rows.next()? {
            jobs.push(map_job_row(row)??);
        }
        // Sort only this project's matches so SQLite can use the project index
        // without scanning the global queue in position order.
        jobs.sort_unstable_by_key(|job| (job.position, job.id));
        Ok(jobs)
    }

    pub fn snapshot(&self) -> Result<QueueSnapshot> {
        let db = open_conn(&self.db_path)?;
        let mut stmt = db.prepare(&format!(
            "SELECT {JOB_COLUMNS} FROM queue_jobs ORDER BY position ASC, id ASC"
        ))?;
        let jobs = stmt
            .query_map([], map_job_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .collect::<Result<Vec<_>>>()?;

        let mut counts = QueueCounts::default();
        let mut recovery_pending_ids = Vec::new();
        let mut uncertain_ai_ids = Vec::new();
        for job in &jobs {
            match job.state {
                JobState::Queued => counts.queued += 1,
                JobState::Running => counts.running += 1,
                JobState::Paused => {
                    counts.paused += 1;
                    if job.needs_user_resume {
                        counts.interrupted_pending += 1;
                        recovery_pending_ids.push(job.id);
                    }
                }
                JobState::NeedsAttention => {
                    counts.needs_attention += 1;
                    if job.attention_kind == Some(AttentionKind::AiUncertain) {
                        counts.uncertain_ai += 1;
                        uncertain_ai_ids.push(job.id);
                    }
                }
                JobState::Completed => counts.completed += 1,
                JobState::Failed => counts.failed += 1,
                JobState::Cancelled => counts.cancelled += 1,
            }
        }
        Ok(QueueSnapshot {
            jobs,
            counts,
            recovery_pending_ids,
            uncertain_ai_ids,
        })
    }

    /// Return nonterminal jobs of this kind and edition in [`Self::snapshot`] order.
    /// Includes paused and needs-attention jobs. Only matching rows are decoded.
    pub fn nonterminal_jobs_for_edition(
        &self,
        kind: &str,
        edition_id: &str,
    ) -> Result<Vec<JobRecord>> {
        let db = open_conn(&self.db_path)?;
        let mut stmt = prepare_nonterminal_edition_jobs(&db)?;
        stmt.query_map([kind, edition_id], map_job_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .collect()
    }

    /// Claim the next eligible `Queued` job using sequential default policy (`max_running = 1`).
    pub fn claim_next(&self) -> Result<Option<JobRecord>> {
        self.claim_next_with(&ClaimPolicy::sequential())
    }

    /// Claim the next eligible `Queued` job honoring `policy`, never double-claiming,
    /// never running two jobs for the same non-empty `project_id`, and never claiming
    /// a job with unresolved `in_flight`/`uncertain` AI checkpoints.
    pub fn claim_next_with(&self, policy: &ClaimPolicy) -> Result<Option<JobRecord>> {
        self.claim_scoped(policy, false)
    }
    /// Overlap a series production stage with a separate audio export only.
    pub fn claim_series_lane(&self, lane: JobLane) -> Result<Option<JobRecord>> {
        self.claim_scoped(&ClaimPolicy::for_lane(lane, 1, 2), true)
    }
    fn claim_scoped(&self, policy: &ClaimPolicy, series_only: bool) -> Result<Option<JobRecord>> {
        if policy.max_running == 0 || policy.max_running_in_lane == Some(0) {
            return Ok(None);
        }
        self.with_tx(|tx| {
            let total_running: i64 = tx.query_row(
                "SELECT COUNT(*) FROM queue_jobs WHERE state = ?1",
                [JobState::Running.as_str()],
                |r| r.get(0),
            )?;
            if usize::try_from(total_running).unwrap_or(usize::MAX) >= policy.max_running {
                return Ok(None);
            }
            if let (Some(lane), Some(limit)) = (policy.lane, policy.max_running_in_lane) {
                let lane_running: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM queue_jobs WHERE state = ?1 AND lane = ?2",
                    params![JobState::Running.as_str(), lane.as_str()],
                    |r| r.get(0),
                )?;
                if usize::try_from(lane_running).unwrap_or(usize::MAX) >= limit {
                    return Ok(None);
                }
            }
            let candidate: Option<(i64, i64)> = prepare_claim_candidate(tx)?
                .query_row(
                    params![policy.lane.map(JobLane::as_str), series_only],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((id, expected_gen)) = candidate else {
                return Ok(None);
            };
            let now = now_ms();
            let changed = tx.execute(
                "UPDATE queue_jobs
                 SET state = ?1, generation = generation + 1, owner_session = ?2,
                     pause_reason = NULL, attention_kind = NULL, attention_message = '',
                     retry_after_secs = NULL, needs_user_resume = 0,
                     started_at_ms = COALESCE(started_at_ms, ?3), updated_at_ms = ?3
                 WHERE id = ?4 AND state = ?5 AND generation = ?6",
                params![
                    JobState::Running.as_str(),
                    self.session_id.as_ref(),
                    now,
                    id,
                    JobState::Queued.as_str(),
                    expected_gen
                ],
            )?;
            if changed != 1 {
                return Ok(None);
            }
            fetch_job(tx, id)
        })
    }

    /// Conditionally update progress iff the job is `Running` at `generation`.
    pub fn report_progress(
        &self,
        id: i64,
        generation: i64,
        progress: ProgressUpdate<'_>,
    ) -> Result<bool> {
        ensure!(
            progress.fraction.is_finite(),
            "Progress fraction must be finite"
        );
        let fraction = f64::from(progress.fraction.clamp(0.0, 1.0));
        self.with_tx(|tx| {
            let changed = tx.execute(
                "UPDATE queue_jobs
                 SET phase = ?1, completed_units = ?2, total_units = ?3,
                     progress_fraction = ?4, progress_message = ?5, updated_at_ms = ?6
                 WHERE id = ?7 AND state = 'running' AND generation = ?8",
                params![
                    progress.phase,
                    i64::from(progress.completed_units),
                    i64::from(progress.total_units),
                    fraction,
                    progress.message,
                    now_ms(),
                    id,
                    generation
                ],
            )?;
            Ok(changed == 1)
        })
    }

    /// Conditionally mark a `Running` job as `Completed` at `generation`.
    /// Refuses completion if any AI checkpoint is still `in_flight` or `uncertain`.
    pub fn done(&self, id: i64, generation: i64, result_json: Option<&str>) -> Result<bool> {
        self.done_with_child(id, generation, result_json, None)
    }

    /// Publish completion and the dependent Audio job in one transaction. A stale
    /// generation cannot publish a second child, even after the first has finished.
    pub fn done_with_child(
        &self,
        id: i64,
        generation: i64,
        result_json: Option<&str>,
        child: Option<&NewJob>,
    ) -> Result<bool> {
        if let Some(child) = child {
            validate_new_job(child)?;
        }
        if let Some(raw) = result_json {
            validate_json_no_secrets(raw)?;
        }
        self.with_tx(|tx| {
            if !is_running_at_generation(tx, id, generation)? {
                return Ok(false);
            }
            ensure!(
                !has_unresolved_ai_checkpoint(tx, id)?,
                "Cannot complete job {id} while an AI step is in-flight or uncertain"
            );
            let now = now_ms();
            let changed = tx.execute(
                "UPDATE queue_jobs
                 SET state = ?1, generation = generation + 1, owner_session = NULL,
                     pause_reason = NULL, attention_kind = NULL, attention_message = '',
                     retry_after_secs = NULL, needs_user_resume = 0,
                     completed_units = CASE WHEN total_units > 0 THEN total_units ELSE completed_units END,
                     progress_fraction = 1.0, result_json = ?2, error_message = '',
                     updated_at_ms = ?3, finished_at_ms = ?3
                 WHERE id = ?4 AND state = 'running' AND generation = ?5",
                params![JobState::Completed.as_str(), result_json, now, id, generation],
            )?;
            if changed == 1 && let Some(child) = child {
                insert_job_tx(tx, child, now)?;
            }
            Ok(changed == 1)
        })
    }

    /// Conditionally transition a `Running` job at `generation` to `Failed` or `NeedsAttention`.
    /// Never blocks independent books in the queue.
    pub fn fail(&self, id: i64, generation: i64, failure: JobFailure) -> Result<bool> {
        self.with_tx(|tx| {
            let now = now_ms();
            let changed = match failure {
                JobFailure::Fatal { message } => {
                    let updated = tx.execute(
                        "UPDATE queue_jobs
                         SET state = ?1, generation = generation + 1, owner_session = NULL,
                             pause_reason = NULL, attention_kind = NULL, attention_message = '',
                             retry_after_secs = NULL, needs_user_resume = 0,
                             error_message = ?2, updated_at_ms = ?3, finished_at_ms = ?3
                         WHERE id = ?4 AND state = 'running' AND generation = ?5",
                        params![JobState::Failed.as_str(), message, now, id, generation],
                    )?;
                    if updated == 1 {
                        mark_inflight_ai_uncertain(tx, id, Some(generation), &message, now)?;
                    }
                    updated
                }
                JobFailure::NeedsAttention {
                    kind,
                    message,
                    retry_after_secs,
                } => {
                    let retry_after = retry_after_secs
                        .map(|s| i64::try_from(s).context("retry_after_secs overflow"))
                        .transpose()?;
                    let needs_resume = i64::from(kind == AttentionKind::AiUncertain);
                    let updated = tx.execute(
                        "UPDATE queue_jobs
                         SET state = ?1, generation = generation + 1, owner_session = NULL,
                             pause_reason = NULL, attention_kind = ?2, attention_message = ?3,
                             retry_after_secs = ?4, needs_user_resume = ?5,
                             progress_fraction = CASE WHEN ?5 = 1 THEN progress_fraction ELSE 0.0 END,
                             progress_message = CASE WHEN ?5 = 1 THEN progress_message ELSE ?3 END,
                             error_message = ?3, updated_at_ms = ?6
                         WHERE id = ?7 AND state = 'running' AND generation = ?8",
                        params![
                            JobState::NeedsAttention.as_str(),
                            kind.as_str(),
                            message,
                            retry_after,
                            needs_resume,
                            now,
                            id,
                            generation
                        ],
                    )?;
                    if updated == 1 && kind == AttentionKind::AiUncertain {
                        mark_inflight_ai_uncertain(tx, id, Some(generation), &message, now)?;
                    }
                    updated
                }
            };
            Ok(changed == 1)
        })
    }

    /// Conditionally pause a `Queued` or `Running` job (`PauseReason::UserPaused`).
    pub fn pause(&self, id: i64) -> Result<bool> {
        self.with_tx(|tx| {
            let changed = tx.execute(
                "UPDATE queue_jobs
                 SET state = ?1, generation = generation + 1, owner_session = NULL,
                     pause_reason = ?2, needs_user_resume = 0, updated_at_ms = ?3
                 WHERE id = ?4 AND state IN ('queued', 'running')",
                params![
                    JobState::Paused.as_str(),
                    PauseReason::UserPaused.as_str(),
                    now_ms(),
                    id
                ],
            )?;
            Ok(changed == 1)
        })
    }

    /// Q42 graceful exit: move `Running` and `Queued` jobs to `Paused(AppExit)` with
    /// `needs_user_resume = true`, except any job with an in-flight/uncertain AI step
    /// which transitions to `NeedsAttention(AiUncertain)`.
    pub fn pause_for_exit(&self) -> Result<PauseForExitReport> {
        self.with_tx(|tx| {
            let now = now_ms();
            let mut report = PauseForExitReport::default();

            tx.execute(
                "UPDATE queue_checkpoints
                 SET state = ?1,
                     error_message = CASE
                         WHEN error_message = '' THEN 'Paused during exit while AI request was in flight'
                         ELSE error_message
                     END,
                     updated_at_ms = ?2
                 WHERE kind = ?3 AND state = ?4",
                params![
                    CheckpointState::Uncertain.as_str(),
                    now,
                    CheckpointKind::Ai.as_str(),
                    CheckpointState::InFlight.as_str()
                ],
            )?;

            let active_rows: Vec<(i64, String)> = {
                let mut stmt = tx.prepare(
                    "SELECT id, state FROM queue_jobs
                     WHERE state IN ('running', 'queued')
                     ORDER BY position ASC, id ASC",
                )?;
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };

            for (id, state) in active_rows {
                if has_unresolved_ai_checkpoint(tx, id)? {
                    transition_to_ai_uncertain_tx(
                        tx,
                        id,
                        "Exited while AI request outcome was uncertain; confirm before retrying",
                        now,
                    )?;
                    report.uncertain_ai_ids.push(id);
                } else {
                    tx.execute(
                        "UPDATE queue_jobs
                         SET state = ?1, generation = generation + 1, owner_session = NULL,
                             pause_reason = ?2, needs_user_resume = 1, updated_at_ms = ?3
                         WHERE id = ?4",
                        params![
                            JobState::Paused.as_str(),
                            PauseReason::AppExit.as_str(),
                            now,
                            id
                        ],
                    )?;
                    if state == JobState::Running.as_str() {
                        report.paused_running_ids.push(id);
                    } else {
                        report.paused_queued_ids.push(id);
                    }
                }
            }
            Ok(report)
        })
    }

    /// Resume a `Paused` or non-uncertain `NeedsAttention` job back to `Queued`.
    ///
    /// Returns an error if the job has `AttentionKind::AiUncertain` or any unresolved
    /// `in_flight`/`uncertain` AI checkpoint; callers must use `resolve_ai_uncertain`.
    pub fn resume(&self, id: i64) -> Result<bool> {
        self.with_tx(|tx| {
            let Some(job) = fetch_job(tx, id)? else {
                return Ok(false);
            };
            if !matches!(job.state, JobState::Paused | JobState::NeedsAttention) {
                return Ok(false);
            }
            ensure!(
                job.attention_kind != Some(AttentionKind::AiUncertain)
                    && !has_unresolved_ai_checkpoint(tx, id)?,
                "Job {id} has an uncertain or in-flight AI request; use resolve_ai_uncertain after explicit user confirmation"
            );
            let changed = requeue_job_tx(tx, id, job.generation, now_ms())?;
            Ok(changed == 1)
        })
    }

    /// Batch resume all jobs paused due to restart/exit (`Interrupted` | `AppExit`)
    /// that do not have unresolved AI checkpoints. Never touches `UserPaused` or `AiUncertain`.
    pub fn resume_interrupted(&self) -> Result<Vec<i64>> {
        self.with_tx(|tx| {
            let now = now_ms();
            let ids: Vec<i64> = {
                let mut stmt = tx.prepare(
                    "SELECT j.id FROM queue_jobs j
                     WHERE j.state = 'paused'
                       AND j.pause_reason IN ('interrupted', 'app_exit')
                       AND NOT EXISTS (
                           SELECT 1 FROM queue_checkpoints c
                           WHERE c.job_id = j.id
                             AND c.kind = 'ai'
                             AND c.state IN ('in_flight', 'uncertain')
                       )
                     ORDER BY j.position ASC, j.id ASC",
                )?;
                stmt.query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };
            for &id in &ids {
                tx.execute(
                    "UPDATE queue_jobs
                     SET state = 'queued', generation = generation + 1, owner_session = NULL,
                         pause_reason = NULL, needs_user_resume = 0, updated_at_ms = ?1
                     WHERE id = ?2 AND state = 'paused'",
                    params![now, id],
                )?;
            }
            Ok(ids)
        })
    }

    /// D6 "Để sau": clear recovery prompt flags on interrupted/exit-paused jobs
    /// while leaving them safely `Paused(UserPaused)`.
    pub fn defer_interrupted(&self) -> Result<usize> {
        self.with_tx(|tx| {
            Ok(tx.execute(
                "UPDATE queue_jobs
                 SET pause_reason = ?1, needs_user_resume = 0, updated_at_ms = ?2
                 WHERE state = 'paused'
                   AND (pause_reason IN ('interrupted', 'app_exit') OR needs_user_resume = 1)",
                params![PauseReason::UserPaused.as_str(), now_ms()],
            )?)
        })
    }

    /// D7 explicit user resolution for a job blocked by `AiUncertain`, gated on `expected_generation`.
    pub fn resolve_ai_uncertain(
        &self,
        id: i64,
        expected_generation: i64,
        decision: AiUncertainDecision,
    ) -> Result<bool> {
        self.with_tx(|tx| {
            let Some(job) = fetch_job(tx, id)? else {
                return Ok(false);
            };
            if job.generation != expected_generation || job.state.is_terminal() {
                return Ok(false);
            }
            let has_inflight: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM queue_checkpoints WHERE job_id = ?1 AND kind = 'ai' AND state = 'in_flight')",
                [id],
                |r| r.get(0),
            )?;
            let has_uncertain: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM queue_checkpoints WHERE job_id = ?1 AND kind = 'ai' AND state = 'uncertain')",
                [id],
                |r| r.get(0),
            )?;
            if decision != AiUncertainDecision::CancelJob {
                ensure!(
                    !has_inflight,
                    "Job {id} still has an active in-flight AI request; wait for it to settle before retrying"
                );
            }
            if job.attention_kind != Some(AttentionKind::AiUncertain) && !has_uncertain {
                return Ok(false);
            }
            let now = now_ms();
            let changed = match decision {
                AiUncertainDecision::ConfirmRetry | AiUncertainDecision::UseExistingAndContinue => {
                    let next_ckpt = if decision == AiUncertainDecision::ConfirmRetry {
                        CheckpointState::RetryApproved
                    } else {
                        CheckpointState::ResolvedSkip
                    };
                    tx.execute(
                        "UPDATE queue_checkpoints
                         SET state = ?1, updated_at_ms = ?2
                         WHERE job_id = ?3 AND kind = 'ai' AND state = 'uncertain'",
                        params![next_ckpt.as_str(), now, id],
                    )?;
                    requeue_job_tx(tx, id, expected_generation, now)?
                }
                AiUncertainDecision::CancelJob => tx.execute(
                    "UPDATE queue_jobs
                     SET state = ?1, generation = generation + 1, owner_session = NULL,
                         pause_reason = NULL, needs_user_resume = 0,
                         updated_at_ms = ?2, finished_at_ms = ?2
                     WHERE id = ?3 AND generation = ?4",
                    params![JobState::Cancelled.as_str(), now, id, expected_generation],
                )?,
            };
            Ok(changed == 1)
        })
    }

    /// Conditionally cancel any non-terminal job without deleting checkpoints or outputs.
    pub fn cancel(&self, id: i64) -> Result<bool> {
        self.with_tx(|tx| {
            let now = now_ms();
            let changed = tx.execute(
                "UPDATE queue_jobs
                 SET state = ?1, generation = generation + 1, owner_session = NULL,
                     pause_reason = NULL, needs_user_resume = 0,
                     updated_at_ms = ?2, finished_at_ms = ?2
                 WHERE id = ?3 AND state IN ('queued', 'running', 'paused', 'needs_attention')",
                params![JobState::Cancelled.as_str(), now, id],
            )?;
            Ok(changed == 1)
        })
    }

    /// Move a `Queued` job one slot earlier among `Queued` jobs without affecting `Running` jobs.
    pub fn move_up(&self, id: i64) -> Result<bool> {
        self.swap_queued_adjacent(id, true)
    }

    /// Move a `Queued` job one slot later among `Queued` jobs without affecting `Running` jobs.
    pub fn move_down(&self, id: i64) -> Result<bool> {
        self.swap_queued_adjacent(id, false)
    }

    fn swap_queued_adjacent(&self, id: i64, up: bool) -> Result<bool> {
        self.with_tx(|tx| {
            let Some(pos): Option<i64> = tx
                .query_row(
                    "SELECT position FROM queue_jobs WHERE id = ?1 AND state = 'queued'",
                    [id],
                    |r| r.get(0),
                )
                .optional()?
            else {
                return Ok(false);
            };
            let neighbor_sql = if up {
                "SELECT id, position FROM queue_jobs
                 WHERE state = 'queued' AND (position < ?1 OR (position = ?1 AND id < ?2))
                 ORDER BY position DESC, id DESC LIMIT 1"
            } else {
                "SELECT id, position FROM queue_jobs
                 WHERE state = 'queued' AND (position > ?1 OR (position = ?1 AND id > ?2))
                 ORDER BY position ASC, id ASC LIMIT 1"
            };
            let Some((other_id, other_pos)): Option<(i64, i64)> = tx
                .query_row(neighbor_sql, params![pos, id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?
            else {
                return Ok(false);
            };
            let now = now_ms();
            let (new_pos, new_other_pos) = if pos == other_pos {
                if up { (pos, pos + 1) } else { (pos + 1, pos) }
            } else {
                (other_pos, pos)
            };
            tx.execute(
                "UPDATE queue_jobs SET position = ?1, updated_at_ms = ?2 WHERE id = ?3",
                params![new_pos, now, id],
            )?;
            tx.execute(
                "UPDATE queue_jobs SET position = ?1, updated_at_ms = ?2 WHERE id = ?3",
                params![new_other_pos, now, other_id],
            )?;
            Ok(true)
        })
    }

    /// Persist a user override only if the displayed cast is still current and awaiting input.
    pub fn edit_cast(&self, job_id: i64, expected: &str, updated: &str) -> Result<bool> {
        validate_json_no_secrets(updated)?;
        self.with_tx(|tx|Ok(tx.execute(
            "UPDATE queue_checkpoints SET detail_json=?1,updated_at_ms=?2 WHERE job_id=?3 AND phase='voices' AND kind='local' AND state='done' AND detail_json=?4 AND EXISTS (SELECT 1 FROM queue_jobs WHERE id=?3 AND state='needs_attention' AND attention_kind='missing_voices')",
            params![updated,now_ms(),job_id,expected])?==1))
    }

    /// Replace a paused job's settings without modifying a running worker's snapshot.
    pub fn update_payload(
        &self,
        id: i64,
        expected_generation: i64,
        payload_json: &str,
    ) -> Result<bool> {
        validate_json_no_secrets(payload_json)?;
        self.with_tx(|tx| {
            let changed = tx.execute(
                "UPDATE queue_jobs
                 SET payload_json = ?1, recipe_revision = recipe_revision + 1,
                     generation = generation + 1, updated_at_ms = ?2
                 WHERE id = ?3 AND generation = ?4
                   AND state IN ('queued', 'paused', 'needs_attention')",
                params![payload_json, now_ms(), id, expected_generation],
            )?;
            Ok(changed == 1)
        })
    }

    /// Called after the user confirms deletion of a managed book. Hold the write
    /// reservation so no queued or paused task can be claimed while it is removed.
    /// The callback runs off the UI thread and must not re-enter the queue.
    pub fn remove_project_with(
        &self,
        project: &Path,
        remove: impl FnOnce(&[JobRecord]) -> Result<()>,
    ) -> Result<()> {
        ensure!(project.is_absolute(), "Invalid project path");
        let id = project.to_str().context("Invalid project path")?;
        self.with_tx(|tx| {
            let jobs = tx
                .prepare(&format!(
                    "SELECT {JOB_COLUMNS} FROM queue_jobs WHERE project_id=?1"
                ))?
                .query_map([id], map_job_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .collect::<Result<Vec<_>>>()?;
            ensure!(
                !jobs.iter().any(|job| job.state == JobState::Running),
                "Project busy"
            );
            // FK cascades cover this project's checkpoints. Roll back on refusal,
            // including read-only libraries, unknown files and active DB locks.
            tx.execute("DELETE FROM queue_jobs WHERE project_id=?1", [id])?;
            remove(&jobs)
        })
    }

    /// Remove a single terminal (`Completed`, `Failed`, `Cancelled`) job from history.
    pub fn delete_terminal(&self, id: i64) -> Result<bool> {
        self.with_tx(|tx| {
            let changed = tx.execute(
                "DELETE FROM queue_jobs WHERE id = ?1 AND state IN ('completed', 'failed', 'cancelled')",
                [id],
            )?;
            Ok(changed == 1)
        })
    }

    /// Q42 close decision based on live queue state and user preference.
    pub fn decide_close(&self, preference: ClosePreference) -> Result<CloseDecision> {
        let db = open_conn(&self.db_path)?;
        let (running, queued): (i64, i64) = db.query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN state = 'running' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 'queued' THEN 1 ELSE 0 END), 0)
             FROM queue_jobs",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let running = usize::try_from(running).unwrap_or(0);
        let queued = usize::try_from(queued).unwrap_or(0);
        if running == 0 && queued == 0 {
            return Ok(CloseDecision::ExitImmediately);
        }
        Ok(match preference {
            ClosePreference::Ask => CloseDecision::PromptUser { running, queued },
            ClosePreference::MinimizeToTray => CloseDecision::MinimizeToTray,
            ClosePreference::PauseAndExit => CloseDecision::PauseAndExit,
        })
    }

    /// Idempotently record a verified local step checkpoint (e.g. chapter audio/export)
    /// iff the job is `Running` at `generation`.
    pub fn record_checkpoint(
        &self,
        id: i64,
        generation: i64,
        checkpoint: CheckpointInput<'_>,
    ) -> Result<bool> {
        validate_step_key(checkpoint.phase, checkpoint.unit_id, checkpoint.input_hash)?;
        let detail = validate_optional_detail(checkpoint.detail_json)?;
        self.with_tx(|tx| {
            if !is_running_at_generation(tx, id, generation)? {
                return Ok(false);
            }
            let now = now_ms();
            let existing: Option<i64> = tx
                .query_row(
                    "SELECT id FROM queue_checkpoints
                     WHERE job_id = ?1 AND phase = ?2 AND chapter_id = ?3
                       AND unit_id = ?4 AND input_hash = ?5 AND state = 'done'
                     LIMIT 1",
                    params![
                        id,
                        checkpoint.phase,
                        checkpoint.chapter_id,
                        checkpoint.unit_id,
                        checkpoint.input_hash
                    ],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(existing_id) = existing {
                tx.execute(
                    "UPDATE queue_checkpoints
                     SET artifact_ref = ?1, detail_json = ?2, updated_at_ms = ?3
                     WHERE id = ?4",
                    params![checkpoint.artifact_ref, detail, now, existing_id],
                )?;
            } else {
                tx.execute(
                    "INSERT INTO queue_checkpoints(
                        job_id, job_generation, kind, phase, chapter_id, unit_id, input_hash,
                        attempt, state, artifact_ref, detail_json, created_at_ms, updated_at_ms
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8, ?9, ?10, ?11, ?11)",
                    params![
                        id,
                        generation,
                        CheckpointKind::Local.as_str(),
                        checkpoint.phase,
                        checkpoint.chapter_id,
                        checkpoint.unit_id,
                        checkpoint.input_hash,
                        CheckpointState::Done.as_str(),
                        checkpoint.artifact_ref,
                        detail,
                        now
                    ],
                )?;
            }
            Ok(true)
        })
    }

    /// Record durable `in_flight` intent BEFORE dispatching an external AI request.
    ///
    /// Reuses verified `Done` / `ResolvedSkip` checkpoints, blocks `InFlight` / `Uncertain`
    /// steps until explicit `resolve_ai_uncertain`, caps automatic pre-send reconnects at
    /// `MAX_UNSENT_RECONNECTS` (3), and consumes each `RetryApproved` approval at most once.
    pub fn begin_ai_step(
        &self,
        id: i64,
        generation: i64,
        step: AiStepInput<'_>,
    ) -> Result<AiStepDecision> {
        validate_step_key(step.phase, step.unit_id, step.input_hash)?;
        let detail = validate_optional_detail(step.detail_json)?;
        self.with_tx(|tx| {
            if !is_running_at_generation(tx, id, generation)? {
                return Ok(AiStepDecision::StaleJob);
            }
            let prior = fetch_checkpoints_for_key(
                tx,
                id,
                step.phase,
                step.chapter_id,
                step.unit_id,
                step.input_hash,
            )?;
            if let Some(done) = prior.iter().find(|c| c.state == CheckpointState::Done) {
                return Ok(AiStepDecision::AlreadyDone(done.clone()));
            }
            if let Some(skipped) = prior
                .iter()
                .find(|c| c.state == CheckpointState::ResolvedSkip)
            {
                return Ok(AiStepDecision::AlreadyResolvedSkip(skipped.clone()));
            }

            let now = now_ms();
            let (next_attempt, approved_from) = match prior.first() {
                None => (1u32, None),
                Some(latest) => match latest.state {
                    CheckpointState::InFlight | CheckpointState::Uncertain => {
                        return Ok(AiStepDecision::BlockedUncertain(latest.clone()));
                    }
                    CheckpointState::RetryApproved => {
                        mark_checkpoint_superseded(tx, latest.id, now)?;
                        (next_attempt_num(latest.attempt)?, Some(latest.id))
                    }
                    CheckpointState::UnsentError => {
                        let unsent_in_gen = prior
                            .iter()
                            .filter(|c| {
                                c.state == CheckpointState::UnsentError
                                    && c.job_generation == generation
                            })
                            .count() as u32;
                        if unsent_in_gen > MAX_UNSENT_RECONNECTS {
                            return Ok(AiStepDecision::RetryLimitReached {
                                attempts: unsent_in_gen,
                                last: latest.clone(),
                            });
                        }
                        (next_attempt_num(latest.attempt)?, None)
                    }
                    CheckpointState::NeedsAttention => {
                        if latest.job_generation == generation {
                            return Ok(AiStepDecision::BlockedNeedsAttention(latest.clone()));
                        }
                        mark_checkpoint_superseded(tx, latest.id, now)?;
                        (next_attempt_num(latest.attempt)?, None)
                    }
                    CheckpointState::Superseded => (next_attempt_num(latest.attempt)?, None),
                    CheckpointState::Done | CheckpointState::ResolvedSkip => unreachable!(),
                },
            };

            tx.execute(
                "INSERT INTO queue_checkpoints(
                    job_id, job_generation, kind, phase, chapter_id, unit_id, input_hash,
                    attempt, state, approved_from, receipt_ref, detail_json, created_at_ms, updated_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)",
                params![
                    id,
                    generation,
                    CheckpointKind::Ai.as_str(),
                    step.phase,
                    step.chapter_id,
                    step.unit_id,
                    step.input_hash,
                    i64::from(next_attempt),
                    CheckpointState::InFlight.as_str(),
                    approved_from,
                    step.receipt_ref,
                    detail,
                    now
                ],
            )?;
            Ok(AiStepDecision::Proceed {
                checkpoint_id: tx.last_insert_rowid(),
                attempt: next_attempt,
            })
        })
    }

    /// Record the outcome of an `in_flight` AI step (or locally repair a `needs_attention`
    /// step into `Done` for D9 without issuing a new external request).
    pub fn finish_ai_step(
        &self,
        id: i64,
        generation: i64,
        checkpoint_id: i64,
        outcome: AiStepOutcome<'_>,
    ) -> Result<bool> {
        if let AiStepOutcome::Done {
            detail_json: Some(raw),
            ..
        }
        | AiStepOutcome::NeedsAttention {
            detail_json: Some(raw),
            ..
        } = outcome
        {
            validate_json_no_secrets(raw)?;
        }

        self.with_tx(|tx| {
            let Some(ckpt) = fetch_checkpoint(tx, checkpoint_id)? else {
                return Ok(false);
            };
            if ckpt.job_id != id || ckpt.kind != CheckpointKind::Ai {
                return Ok(false);
            }
            let Some(job) = fetch_job(tx, id)? else {
                return Ok(false);
            };

            let now = now_ms();
            if ckpt.state == CheckpointState::NeedsAttention {
                let AiStepOutcome::Done {
                    receipt_ref,
                    artifact_ref,
                    detail_json,
                } = outcome
                else {
                    return Ok(false);
                };
                if job.state != JobState::Running || job.generation != generation {
                    return Ok(false);
                }
                let detail = detail_json.unwrap_or(&ckpt.detail_json);
                let changed = tx.execute(
                    "UPDATE queue_checkpoints
                     SET state = ?1, job_generation = ?2, receipt_ref = ?3,
                         artifact_ref = ?4, detail_json = ?5, error_message = '', updated_at_ms = ?6
                     WHERE id = ?7 AND state = 'needs_attention'",
                    params![
                        CheckpointState::Done.as_str(),
                        generation,
                        receipt_ref,
                        artifact_ref,
                        detail,
                        now,
                        checkpoint_id
                    ],
                )?;
                return Ok(changed == 1);
            }

            if ckpt.state != CheckpointState::InFlight || ckpt.job_generation != generation {
                return Ok(false);
            }

            match outcome {
                AiStepOutcome::Done {
                    receipt_ref,
                    artifact_ref,
                    detail_json,
                } => {
                    let detail = detail_json.unwrap_or(&ckpt.detail_json);
                    let changed = tx.execute(
                        "UPDATE queue_checkpoints
                         SET state = ?1, receipt_ref = ?2, artifact_ref = ?3,
                             detail_json = ?4, error_message = '', updated_at_ms = ?5
                         WHERE id = ?6 AND state = 'in_flight' AND job_generation = ?7",
                        params![
                            CheckpointState::Done.as_str(),
                            receipt_ref,
                            artifact_ref,
                            detail,
                            now,
                            checkpoint_id,
                            generation
                        ],
                    )?;
                    Ok(changed == 1)
                }
                AiStepOutcome::UnsentError { message } => {
                    let changed = tx.execute(
                        "UPDATE queue_checkpoints
                         SET state = ?1, error_message = ?2, updated_at_ms = ?3
                         WHERE id = ?4 AND state = 'in_flight' AND job_generation = ?5",
                        params![
                            CheckpointState::UnsentError.as_str(),
                            message,
                            now,
                            checkpoint_id,
                            generation
                        ],
                    )?;
                    Ok(changed == 1)
                }
                AiStepOutcome::Uncertain { message } => finish_ai_uncertain_tx(
                    tx,
                    &job,
                    checkpoint_id,
                    generation,
                    &ckpt.detail_json,
                    message,
                    now,
                ),
                AiStepOutcome::NeedsAttention {
                    kind: AttentionKind::AiUncertain,
                    message,
                    detail_json,
                    ..
                } => finish_ai_uncertain_tx(
                    tx,
                    &job,
                    checkpoint_id,
                    generation,
                    detail_json.unwrap_or(&ckpt.detail_json),
                    message,
                    now,
                ),
                AiStepOutcome::NeedsAttention {
                    kind,
                    message,
                    retry_after_secs,
                    detail_json,
                } => {
                    let retry_after = retry_after_secs
                        .map(|s| i64::try_from(s).context("retry_after_secs overflow"))
                        .transpose()?;
                    let detail = detail_json.unwrap_or(&ckpt.detail_json);
                    let changed = tx.execute(
                        "UPDATE queue_checkpoints
                         SET state = ?1, detail_json = ?2, error_message = ?3, updated_at_ms = ?4
                         WHERE id = ?5 AND state = 'in_flight' AND job_generation = ?6",
                        params![
                            CheckpointState::NeedsAttention.as_str(),
                            detail,
                            message,
                            now,
                            checkpoint_id,
                            generation
                        ],
                    )?;
                    if changed == 1
                        && job.state == JobState::Running
                        && job.generation == generation
                    {
                        tx.execute(
                            "UPDATE queue_jobs
                             SET state = ?1, generation = generation + 1, owner_session = NULL,
                                 pause_reason = NULL, attention_kind = ?2, attention_message = ?3,
                                 retry_after_secs = ?4, needs_user_resume = 0,
                                 error_message = ?3, updated_at_ms = ?5
                             WHERE id = ?6 AND state = 'running' AND generation = ?7",
                            params![
                                JobState::NeedsAttention.as_str(),
                                kind.as_str(),
                                message,
                                retry_after,
                                now,
                                id,
                                generation
                            ],
                        )?;
                    }
                    Ok(changed == 1)
                }
            }
        })
    }

    pub fn checkpoints(&self, job_id: i64) -> Result<Vec<CheckpointRecord>> {
        let db = open_conn(&self.db_path)?;
        let mut stmt = db.prepare(&format!(
            "SELECT {CHECKPOINT_COLUMNS} FROM queue_checkpoints WHERE job_id = ?1 ORDER BY id ASC"
        ))?;
        stmt.query_map([job_id], map_checkpoint_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .collect()
    }

    /// Unresolved AI requests for one job, in unspecified order and across generations.
    /// Validate every pending row since confirming a job can resolve multiple requests.
    pub fn pending_ai_checkpoints(&self, job_id: i64) -> Result<Vec<CheckpointRecord>> {
        let db = open_conn(&self.db_path)?;
        // Leave ordering to the caller so SQLite can use idx_queue_checkpoints_ai_active
        // even when a long history has no pending requests.
        let mut stmt = db.prepare(&format!(
            "SELECT {CHECKPOINT_COLUMNS} FROM queue_checkpoints
             WHERE job_id = ?1 AND kind = 'ai'
               AND state IN ('uncertain', 'needs_attention', 'in_flight')"
        ))?;
        stmt.query_map([job_id], map_checkpoint_row)?
            .map(|row| row?)
            .collect()
    }

    /// Return the exact step's history in ascending ID order, as in [`Self::checkpoints`].
    /// Only matching rows are decoded and validated.
    pub fn checkpoints_for_key(
        &self,
        job_id: i64,
        phase: &str,
        chapter_id: i64,
        unit_id: &str,
        input_hash: &str,
    ) -> Result<Vec<CheckpointRecord>> {
        let db = open_conn(&self.db_path)?;
        let mut records =
            fetch_checkpoints_for_key(&db, job_id, phase, chapter_id, unit_id, input_hash)?;
        // The retry decision uses descending attempt order, which can differ from ID order.
        records.sort_unstable_by_key(|record| record.id);
        Ok(records)
    }

    pub fn latest_checkpoint(&self, job_id: i64) -> Result<Option<CheckpointRecord>> {
        let db = open_conn(&self.db_path)?;
        let row = db
            .query_row(
                &format!(
                    "SELECT {CHECKPOINT_COLUMNS} FROM queue_checkpoints
                     WHERE job_id = ?1 ORDER BY id DESC LIMIT 1"
                ),
                [job_id],
                map_checkpoint_row,
            )
            .optional()?;
        row.transpose()
    }
}

const JOB_COLUMNS: &str = "
    id, kind, lane, project_id, edition_id, title, subtitle, recipe_revision,
    dedupe_key, payload_json, position, state, generation, pause_reason,
    attention_kind, attention_message, retry_after_secs, needs_user_resume,
    phase, completed_units, total_units, progress_fraction, progress_message,
    result_json, error_message, created_at_ms, started_at_ms, updated_at_ms, finished_at_ms
";

const CHECKPOINT_COLUMNS: &str = "
    id, job_id, job_generation, kind, phase, chapter_id, unit_id, input_hash,
    attempt, state, approved_from, receipt_ref, artifact_ref, detail_json,
    error_message, created_at_ms, updated_at_ms
";

const SCHEMA_SQL: &str = "
CREATE TABLE queue_jobs (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    kind               TEXT NOT NULL,
    lane               TEXT NOT NULL CHECK(lane IN ('audio', 'ai', 'export')),
    project_id         TEXT NOT NULL DEFAULT '',
    edition_id         TEXT NOT NULL DEFAULT '',
    title              TEXT NOT NULL,
    subtitle           TEXT NOT NULL DEFAULT '',
    recipe_revision    INTEGER NOT NULL DEFAULT 1 CHECK(recipe_revision >= 1),
    dedupe_key         TEXT,
    payload_json       TEXT NOT NULL,
    position           INTEGER NOT NULL,
    state              TEXT NOT NULL CHECK(state IN (
                           'queued', 'running', 'paused', 'needs_attention',
                           'completed', 'failed', 'cancelled'
                       )),
    generation         INTEGER NOT NULL DEFAULT 0,
    owner_session      TEXT,
    pause_reason       TEXT CHECK(pause_reason IS NULL OR pause_reason IN (
                           'user_paused', 'interrupted', 'app_exit'
                       )),
    attention_kind     TEXT CHECK(attention_kind IS NULL OR attention_kind IN (
                           'ai_uncertain', 'ai_rate_limited', 'ai_auth_failed',
                           'ai_quota_exceeded', 'ai_invalid_format', 'missing_voices',
                           'gpu_out_of_memory', 'disk_full', 'other'
                       )),
    attention_message  TEXT NOT NULL DEFAULT '',
    retry_after_secs   INTEGER,
    needs_user_resume  INTEGER NOT NULL DEFAULT 0 CHECK(needs_user_resume IN (0, 1)),
    phase              TEXT NOT NULL DEFAULT '',
    completed_units    INTEGER NOT NULL DEFAULT 0 CHECK(completed_units >= 0),
    total_units        INTEGER NOT NULL DEFAULT 0 CHECK(total_units >= 0),
    progress_fraction  REAL NOT NULL DEFAULT 0.0 CHECK(progress_fraction >= 0.0 AND progress_fraction <= 1.0),
    progress_message   TEXT NOT NULL DEFAULT '',
    result_json        TEXT,
    error_message      TEXT NOT NULL DEFAULT '',
    created_at_ms      INTEGER NOT NULL,
    started_at_ms      INTEGER,
    updated_at_ms      INTEGER NOT NULL,
    finished_at_ms     INTEGER
);
CREATE INDEX idx_queue_jobs_order ON queue_jobs(position, id);
CREATE INDEX idx_queue_jobs_state_order ON queue_jobs(state, position, id);
CREATE INDEX idx_queue_jobs_project_state ON queue_jobs(project_id, state);
CREATE UNIQUE INDEX idx_queue_jobs_active_dedupe
    ON queue_jobs(dedupe_key)
    WHERE dedupe_key IS NOT NULL
      AND state IN ('queued', 'running', 'paused', 'needs_attention');

CREATE TABLE queue_checkpoints (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id             INTEGER NOT NULL REFERENCES queue_jobs(id) ON DELETE CASCADE,
    job_generation     INTEGER NOT NULL,
    kind               TEXT NOT NULL CHECK(kind IN ('local', 'ai')),
    phase              TEXT NOT NULL,
    chapter_id         INTEGER NOT NULL DEFAULT 0,
    unit_id            TEXT NOT NULL,
    input_hash         TEXT NOT NULL,
    attempt            INTEGER NOT NULL DEFAULT 1 CHECK(attempt >= 1),
    state              TEXT NOT NULL CHECK(state IN (
                           'in_flight', 'done', 'unsent_error', 'uncertain',
                           'needs_attention', 'retry_approved', 'superseded', 'resolved_skip'
                       )),
    approved_from      INTEGER REFERENCES queue_checkpoints(id) ON DELETE SET NULL,
    receipt_ref        TEXT NOT NULL DEFAULT '',
    artifact_ref       TEXT NOT NULL DEFAULT '',
    detail_json        TEXT NOT NULL DEFAULT '{}',
    error_message      TEXT NOT NULL DEFAULT '',
    created_at_ms      INTEGER NOT NULL,
    updated_at_ms      INTEGER NOT NULL
);
CREATE INDEX idx_queue_checkpoints_job ON queue_checkpoints(job_id, id);
CREATE INDEX idx_queue_checkpoints_key
    ON queue_checkpoints(job_id, phase, chapter_id, unit_id, input_hash, attempt, id);
CREATE INDEX idx_queue_checkpoints_ai_active ON queue_checkpoints(job_id, kind, state);
CREATE UNIQUE INDEX idx_queue_checkpoints_one_inflight
    ON queue_checkpoints(job_id, phase, chapter_id, unit_id, input_hash)
    WHERE state = 'in_flight';
CREATE UNIQUE INDEX idx_queue_checkpoints_one_done
    ON queue_checkpoints(job_id, phase, chapter_id, unit_id, input_hash)
    WHERE state = 'done';
";

fn prepare_nonterminal_edition_jobs(db: &Connection) -> rusqlite::Result<rusqlite::Statement<'_>> {
    db.prepare(&format!(
        "SELECT {JOB_COLUMNS} FROM queue_jobs
         WHERE state IN ('queued', 'running', 'paused', 'needs_attention')
           AND kind = ?1 AND edition_id = ?2
         ORDER BY position ASC, id ASC"
    ))
}

fn prepare_claim_candidate(db: &Connection) -> rusqlite::Result<rusqlite::Statement<'_>> {
    // Check the normally empty invalid-payload index inside the claim transaction.
    // If a legacy row is malformed, keep the original scan and its short-circuiting
    // so json_extract still fails only when the claim actually examines that row.
    let malformed = db
        .prepare(
            "SELECT 1 FROM queue_jobs WHERE lane='ai' AND state NOT IN ('completed','cancelled')
             AND NOT json_valid(payload_json)",
        )?
        .exists([])?;
    let valid_json_filter = if malformed {
        ""
    } else {
        "AND json_valid(prior.payload_json)"
    };
    db.prepare(&format!(
        "SELECT j.id, j.generation
         FROM queue_jobs j
         WHERE j.state = 'queued'
           AND (?1 IS NULL OR j.lane = ?1)
           AND (NOT ?2 OR coalesce(json_extract(j.payload_json,'$.recipe.series.id'),json_extract(j.payload_json,'$.series.id')) IS NOT NULL)
           AND (j.lane!='ai' OR NOT EXISTS (
               SELECT 1 FROM queue_jobs prior WHERE prior.lane='ai'
               AND prior.state NOT IN ('completed','cancelled') AND prior.id!=j.id
               {valid_json_filter}
               AND coalesce(json_extract(prior.payload_json,'$.recipe.series.id'),json_extract(prior.payload_json,'$.series.id'))
                 = coalesce(json_extract(j.payload_json,'$.recipe.series.id'),json_extract(j.payload_json,'$.series.id'))
               AND (coalesce(json_extract(prior.payload_json,'$.recipe.series.number'),json_extract(prior.payload_json,'$.series.number')),prior.id)
                 < (coalesce(json_extract(j.payload_json,'$.recipe.series.number'),json_extract(j.payload_json,'$.series.number')),j.id)
           ))
           AND (j.project_id = '' OR NOT EXISTS (
               SELECT 1 FROM queue_jobs r
               WHERE r.state = 'running' AND r.project_id = j.project_id
           ))
           AND NOT EXISTS (
               SELECT 1 FROM queue_checkpoints c
               WHERE c.job_id = j.id
                 AND c.kind = 'ai'
                 AND c.state IN ('in_flight', 'uncertain')
           )
         ORDER BY j.position ASC, j.id ASC
         LIMIT 1"
    ))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

fn next_attempt_num(current: u32) -> Result<u32> {
    current
        .checked_add(1)
        .context("Checkpoint attempt overflow")
}

fn ensure_lock_file(path: &Path) -> Result<()> {
    if !path.try_exists()? {
        match File::options().write(true).create_new(true).open(path) {
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err).with_context(|| format!("Creating {}", path.display())),
        }
    }
    Ok(())
}

fn acquire_session_lock(lock_path: &Path, db_path: &Path) -> Result<File> {
    let probe = File::open(lock_path)
        .with_context(|| format!("Opening queue session lock {}", lock_path.display()))?;
    match probe.try_lock() {
        Ok(()) => {
            init_db(db_path, true)?;
            let shared = File::open(lock_path)
                .with_context(|| format!("Reopening queue session lock {}", lock_path.display()))?;
            drop(probe);
            shared
                .lock_shared()
                .context("Acquiring shared queue session lock")?;
            Ok(shared)
        }
        Err(TryLockError::WouldBlock) => {
            probe
                .lock_shared()
                .context("Joining live queue session lock")?;
            init_db(db_path, false)?;
            Ok(probe)
        }
        Err(TryLockError::Error(err)) => {
            Err(err).with_context(|| format!("Locking {}", lock_path.display()))
        }
    }
}

fn open_conn(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)
        .with_context(|| format!("Opening queue database {}", path.display()))?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA synchronous = FULL;
         PRAGMA journal_mode = DELETE;
         PRAGMA trusted_schema = OFF;",
    )?;
    Ok(db)
}

fn init_db(path: &Path, recover_interrupted: bool) -> Result<()> {
    let mut db = open_conn(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let app_id: i32 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let version: i32 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if app_id == 0 {
        let existing: bool =
            tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                r.get(0)
            })?;
        ensure!(
            !existing,
            "Expected a dedicated Noveloud queue database at {}",
            path.display()
        );
        tx.execute_batch(SCHEMA_SQL)?;
        tx.pragma_update(None, "application_id", QUEUE_APP_ID)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    } else {
        ensure!(
            app_id == QUEUE_APP_ID,
            "Expected a dedicated Noveloud queue database at {}",
            path.display()
        );
        ensure!(
            version == SCHEMA_VERSION,
            "Unsupported queue schema version: {version}"
        );
        tx.prepare("SELECT id, state, generation FROM queue_jobs LIMIT 0")?;
        tx.prepare("SELECT id, job_id, state FROM queue_checkpoints LIMIT 0")?;
    }
    // Only the exclusive session owner recovers interrupted jobs. Keep recovery
    // and schema changes atomic, and build missing indexes on the recovered rows.
    if recover_interrupted {
        reconcile_startup(&tx)?;
    }
    // Install on new and existing v1 queues. Match the claim expressions exactly:
    // SQLite orders each series by volume and then by rowid (job id). Failed AI
    // jobs still block their successors. Exclude malformed JSON before extraction.
    // The last index serves ON DELETE SET NULL when removing checkpoint history.
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_queue_jobs_ai_series ON queue_jobs(
             coalesce(json_extract(payload_json,'$.recipe.series.id'),json_extract(payload_json,'$.series.id')),
             coalesce(json_extract(payload_json,'$.recipe.series.number'),json_extract(payload_json,'$.series.number'))
         ) WHERE lane='ai' AND state NOT IN ('completed','cancelled') AND json_valid(payload_json);
         CREATE INDEX IF NOT EXISTS idx_queue_jobs_invalid_ai ON queue_jobs(id)
         WHERE lane='ai' AND state NOT IN ('completed','cancelled') AND NOT json_valid(payload_json);
         CREATE INDEX IF NOT EXISTS idx_queue_checkpoints_approved_from
             ON queue_checkpoints(approved_from) WHERE approved_from IS NOT NULL;",
    )?;
    tx.commit()?;
    Ok(())
}

fn reconcile_startup(tx: &Transaction<'_>) -> Result<()> {
    let now = now_ms();

    tx.execute(
        "UPDATE queue_checkpoints
         SET state = 'uncertain',
             error_message = CASE
                 WHEN error_message = '' THEN 'Interrupted before completion'
                 ELSE error_message
             END,
             updated_at_ms = ?1
         WHERE state = 'in_flight'",
        [now],
    )?;

    tx.execute(
        "UPDATE queue_jobs
         SET state = 'needs_attention', generation = generation + 1, owner_session = NULL,
             pause_reason = NULL, attention_kind = 'ai_uncertain',
             attention_message = CASE
                 WHEN attention_kind = 'ai_uncertain' AND attention_message <> '' THEN attention_message
                 ELSE 'Interrupted during AI request; confirm before resending'
             END,
             retry_after_secs = NULL, needs_user_resume = 1, updated_at_ms = ?1
         WHERE state IN ('running', 'queued', 'paused', 'needs_attention')
           AND EXISTS (
               SELECT 1 FROM queue_checkpoints c
               WHERE c.job_id = queue_jobs.id AND c.kind = 'ai' AND c.state = 'uncertain'
           )
           AND NOT (state = 'needs_attention' AND attention_kind = 'ai_uncertain' AND owner_session IS NULL)",
        [now],
    )?;

    tx.execute(
        "UPDATE queue_jobs
         SET state = 'paused', generation = generation + 1, owner_session = NULL,
             pause_reason = ?1, needs_user_resume = 1, updated_at_ms = ?2
         WHERE state IN ('running', 'queued')",
        params![PauseReason::Interrupted.as_str(), now],
    )?;

    Ok(())
}

fn validate_new_job(job: &NewJob) -> Result<()> {
    ensure!(
        !job.kind.trim().is_empty() && !job.kind.chars().any(char::is_control),
        "Job kind must be a non-empty string without control characters"
    );
    ensure!(
        !job.title.trim().is_empty() && !job.title.chars().any(char::is_control),
        "Job title must be a non-empty string without control characters"
    );
    ensure!(job.recipe_revision >= 1, "recipe_revision must be >= 1");
    if let Some(key) = &job.dedupe_key {
        ensure!(
            !key.trim().is_empty() && !key.chars().any(char::is_control),
            "dedupe_key must be non-empty without control characters"
        );
    }
    validate_json_no_secrets(&job.payload_json)
}

fn validate_step_key(phase: &str, unit_id: &str, input_hash: &str) -> Result<()> {
    ensure!(
        !phase.trim().is_empty() && !phase.chars().any(char::is_control),
        "Checkpoint phase must be non-empty"
    );
    ensure!(
        !unit_id.trim().is_empty() && !unit_id.chars().any(char::is_control),
        "Checkpoint unit_id must be non-empty"
    );
    ensure!(
        !input_hash.trim().is_empty() && !input_hash.chars().any(char::is_control),
        "Checkpoint input_hash must be non-empty"
    );
    Ok(())
}

fn validate_optional_detail(raw: Option<&str>) -> Result<&str> {
    match raw {
        Some(text) => {
            validate_json_no_secrets(text)?;
            Ok(text)
        }
        None => Ok("{}"),
    }
}

fn validate_json_no_secrets(raw: &str) -> Result<()> {
    ensure!(
        raw.len() <= MAX_PAYLOAD_BYTES && !raw.contains('\0'),
        "Queue JSON payload exceeds size limit or contains NUL"
    );
    let value: Value = serde_json::from_str(raw).context("Queue payload must be valid JSON")?;
    inspect_json_value(&value)
}

fn inspect_json_value(value: &Value) -> Result<()> {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                let normalized: String = key
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                if SECRET_KEYS.contains(&normalized.as_str())
                    && item.as_str().is_some_and(|s| !s.trim().is_empty())
                {
                    bail!("Queue JSON payload must not contain secret field '{key}'");
                }
                inspect_json_value(item)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                inspect_json_value(item)?;
            }
        }
        Value::String(text) => {
            let trimmed = text.trim_start();
            if trimmed
                .get(..7)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bearer "))
            {
                bail!("Queue JSON payload must not contain bearer credentials");
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
    Ok(())
}

#[derive(Default)]
struct InsertStatements<'db> {
    dedupe: Option<Statement<'db>>,
    position: Option<Statement<'db>>,
    insert: Option<Statement<'db>>,
    fetch: Option<Statement<'db>>,
}

fn prepared<'a, 'db>(
    slot: &'a mut Option<Statement<'db>>,
    prepare: impl FnOnce() -> rusqlite::Result<Statement<'db>>,
) -> rusqlite::Result<&'a mut Statement<'db>> {
    Ok(match slot {
        Some(stmt) => stmt,
        None => slot.insert(prepare()?),
    })
}

fn insert_job_tx(tx: &Connection, job: &NewJob, now: i64) -> Result<JobRecord> {
    insert_job_with(tx, job, now, &mut InsertStatements::default())
}

fn insert_job_with<'db>(
    tx: &'db Connection,
    job: &NewJob,
    now: i64,
    statements: &mut InsertStatements<'db>,
) -> Result<JobRecord> {
    if let Some(key) = &job.dedupe_key {
        let existing: Option<i64> = prepared(&mut statements.dedupe, || {
            tx.prepare(
                "SELECT id FROM queue_jobs
                 WHERE dedupe_key = ?1
                   AND state IN ('queued', 'running', 'paused', 'needs_attention')
                 LIMIT 1",
            )
        })?
        .query_row([key], |r| r.get(0))
        .optional()?;
        if let Some(id) = existing {
            return fetch_job_with(tx, id, &mut statements.fetch)?
                .context("Existing deduplicated job vanished");
        }
    }

    let next_pos: i64 = prepared(&mut statements.position, || {
        tx.prepare("SELECT COALESCE(MAX(position), 0) + 1 FROM queue_jobs")
    })?
    .query_row([], |r| r.get(0))?;
    prepared(&mut statements.insert, || {
        tx.prepare(
            "INSERT INTO queue_jobs(
            kind, lane, project_id, edition_id, title, subtitle, recipe_revision,
            dedupe_key, payload_json, position, state, total_units,
            created_at_ms, updated_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)",
        )
    })?
    .execute(params![
        job.kind,
        job.lane.as_str(),
        job.project_id,
        job.edition_id,
        job.title,
        job.subtitle,
        job.recipe_revision,
        job.dedupe_key,
        job.payload_json,
        next_pos,
        JobState::Queued.as_str(),
        i64::from(job.total_units),
        now
    ])?;
    let id = tx.last_insert_rowid();
    fetch_job_with(tx, id, &mut statements.fetch)?.context("Inserted job vanished")
}

fn is_running_at_generation(db: &Connection, id: i64, generation: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM queue_jobs WHERE id = ?1 AND state = 'running' AND generation = ?2)",
        params![id, generation],
        |r| r.get(0),
    )?)
}

fn has_unresolved_ai_checkpoint(db: &Connection, job_id: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM queue_checkpoints
            WHERE job_id = ?1 AND kind = 'ai' AND state IN ('in_flight', 'uncertain')
         )",
        [job_id],
        |r| r.get(0),
    )?)
}

fn requeue_job_tx(
    db: &Connection,
    id: i64,
    expected_generation: i64,
    now: i64,
) -> rusqlite::Result<usize> {
    db.execute(
        "UPDATE queue_jobs
         SET state = 'queued', generation = generation + 1, owner_session = NULL,
             pause_reason = NULL, attention_kind = NULL, attention_message = '',
             retry_after_secs = NULL, needs_user_resume = 0, updated_at_ms = ?1
         WHERE id = ?2 AND generation = ?3 AND state IN ('paused', 'needs_attention')",
        params![now, id, expected_generation],
    )
}

fn transition_to_ai_uncertain_tx(
    db: &Connection,
    job_id: i64,
    message: &str,
    now: i64,
) -> rusqlite::Result<usize> {
    db.execute(
        "UPDATE queue_jobs
         SET state = 'needs_attention', generation = generation + 1, owner_session = NULL,
             pause_reason = NULL, attention_kind = 'ai_uncertain',
             attention_message = CASE
                 WHEN ?1 <> '' THEN ?1
                 WHEN attention_kind = 'ai_uncertain' AND attention_message <> '' THEN attention_message
                 ELSE 'AI request outcome is uncertain; confirm before retrying'
             END,
             retry_after_secs = NULL, needs_user_resume = 1,
             error_message = CASE WHEN ?1 <> '' THEN ?1 ELSE error_message END,
             updated_at_ms = ?2
         WHERE id = ?3 AND state IN ('running', 'queued', 'paused', 'needs_attention')",
        params![message, now, job_id],
    )
}

fn finish_ai_uncertain_tx(
    tx: &Connection,
    job: &JobRecord,
    checkpoint_id: i64,
    generation: i64,
    detail_json: &str,
    message: &str,
    now: i64,
) -> Result<bool> {
    let changed = tx.execute(
        "UPDATE queue_checkpoints
         SET state = ?1, detail_json = ?2, error_message = ?3, updated_at_ms = ?4
         WHERE id = ?5 AND state = 'in_flight' AND job_generation = ?6",
        params![
            CheckpointState::Uncertain.as_str(),
            detail_json,
            message,
            now,
            checkpoint_id,
            generation
        ],
    )?;
    if changed == 1 && !job.state.is_terminal() {
        transition_to_ai_uncertain_tx(tx, job.id, message, now)?;
    }
    Ok(changed == 1)
}

fn mark_checkpoint_superseded(db: &Connection, id: i64, now: i64) -> rusqlite::Result<usize> {
    db.execute(
        "UPDATE queue_checkpoints SET state = ?1, updated_at_ms = ?2 WHERE id = ?3",
        params![CheckpointState::Superseded.as_str(), now, id],
    )
}

fn mark_inflight_ai_uncertain(
    db: &Connection,
    job_id: i64,
    generation: Option<i64>,
    message: &str,
    now: i64,
) -> Result<()> {
    match generation {
        Some(expected_gen) => {
            db.execute(
                "UPDATE queue_checkpoints
                 SET state = 'uncertain',
                     error_message = CASE WHEN ?1 <> '' THEN ?1 ELSE error_message END,
                     updated_at_ms = ?2
                 WHERE job_id = ?3 AND job_generation = ?4 AND kind = 'ai' AND state = 'in_flight'",
                params![message, now, job_id, expected_gen],
            )?;
        }
        None => {
            db.execute(
                "UPDATE queue_checkpoints
                 SET state = 'uncertain',
                     error_message = CASE WHEN ?1 <> '' THEN ?1 ELSE error_message END,
                     updated_at_ms = ?2
                 WHERE job_id = ?3 AND kind = 'ai' AND state = 'in_flight'",
                params![message, now, job_id],
            )?;
        }
    }
    Ok(())
}

fn fetch_job(db: &Connection, id: i64) -> Result<Option<JobRecord>> {
    fetch_job_with(db, id, &mut None)
}

fn fetch_job_with<'db>(
    db: &'db Connection,
    id: i64,
    slot: &mut Option<Statement<'db>>,
) -> Result<Option<JobRecord>> {
    let row = prepared(slot, || {
        db.prepare(&format!(
            "SELECT {JOB_COLUMNS} FROM queue_jobs WHERE id = ?1"
        ))
    })?
    .query_row([id], map_job_row)
    .optional()?;
    row.transpose()
}

fn fetch_checkpoint(db: &Connection, id: i64) -> Result<Option<CheckpointRecord>> {
    let row = db
        .query_row(
            &format!("SELECT {CHECKPOINT_COLUMNS} FROM queue_checkpoints WHERE id = ?1"),
            [id],
            map_checkpoint_row,
        )
        .optional()?;
    row.transpose()
}

fn fetch_checkpoints_for_key(
    db: &Connection,
    job_id: i64,
    phase: &str,
    chapter_id: i64,
    unit_id: &str,
    input_hash: &str,
) -> Result<Vec<CheckpointRecord>> {
    let mut stmt = db.prepare(&format!(
        "SELECT {CHECKPOINT_COLUMNS} FROM queue_checkpoints
         WHERE job_id = ?1 AND phase = ?2 AND chapter_id = ?3 AND unit_id = ?4 AND input_hash = ?5
         ORDER BY attempt DESC, id DESC"
    ))?;
    stmt.query_map(
        params![job_id, phase, chapter_id, unit_id, input_hash],
        map_checkpoint_row,
    )?
    .collect::<rusqlite::Result<Vec<_>>>()?
    .into_iter()
    .collect()
}

fn map_job_row(row: &Row<'_>) -> rusqlite::Result<Result<JobRecord>> {
    let id: i64 = row.get(0)?;
    let kind: String = row.get(1)?;
    let lane_raw: String = row.get(2)?;
    let project_id: String = row.get(3)?;
    let edition_id: String = row.get(4)?;
    let title: String = row.get(5)?;
    let subtitle: String = row.get(6)?;
    let recipe_revision: i64 = row.get(7)?;
    let dedupe_key: Option<String> = row.get(8)?;
    let payload_json: String = row.get(9)?;
    let position: i64 = row.get(10)?;
    let state_raw: String = row.get(11)?;
    let generation: i64 = row.get(12)?;
    let pause_raw: Option<String> = row.get(13)?;
    let attention_raw: Option<String> = row.get(14)?;
    let attention_message: String = row.get(15)?;
    let retry_after_raw: Option<i64> = row.get(16)?;
    let needs_user_resume: bool = row.get(17)?;
    let phase: String = row.get(18)?;
    let completed_raw: i64 = row.get(19)?;
    let total_raw: i64 = row.get(20)?;
    let fraction_raw: f64 = row.get(21)?;
    let progress_message: String = row.get(22)?;
    let result_json: Option<String> = row.get(23)?;
    let error_message: String = row.get(24)?;
    let created_at_ms: i64 = row.get(25)?;
    let started_at_ms: Option<i64> = row.get(26)?;
    let updated_at_ms: i64 = row.get(27)?;
    let finished_at_ms: Option<i64> = row.get(28)?;

    Ok((|| -> Result<JobRecord> {
        Ok(JobRecord {
            id,
            kind,
            lane: JobLane::parse(&lane_raw)?,
            project_id,
            edition_id,
            title,
            subtitle,
            recipe_revision,
            dedupe_key,
            payload_json,
            position,
            state: JobState::parse(&state_raw)?,
            generation,
            pause_reason: pause_raw.as_deref().map(PauseReason::parse).transpose()?,
            attention_kind: attention_raw
                .as_deref()
                .map(AttentionKind::parse)
                .transpose()?,
            attention_message,
            retry_after_secs: retry_after_raw
                .map(|v| u64::try_from(v).context("Invalid negative retry_after_secs"))
                .transpose()?,
            needs_user_resume,
            phase,
            completed_units: u32::try_from(completed_raw).context("Invalid completed_units")?,
            total_units: u32::try_from(total_raw).context("Invalid total_units")?,
            progress_fraction: (fraction_raw as f32).clamp(0.0, 1.0),
            progress_message,
            result_json,
            error_message,
            created_at_ms,
            started_at_ms,
            updated_at_ms,
            finished_at_ms,
        })
    })())
}

fn map_checkpoint_row(row: &Row<'_>) -> rusqlite::Result<Result<CheckpointRecord>> {
    let id: i64 = row.get(0)?;
    let job_id: i64 = row.get(1)?;
    let job_generation: i64 = row.get(2)?;
    let kind_raw: String = row.get(3)?;
    let phase: String = row.get(4)?;
    let chapter_id: i64 = row.get(5)?;
    let unit_id: String = row.get(6)?;
    let input_hash: String = row.get(7)?;
    let attempt_raw: i64 = row.get(8)?;
    let state_raw: String = row.get(9)?;
    let approved_from: Option<i64> = row.get(10)?;
    let receipt_ref: String = row.get(11)?;
    let artifact_ref: String = row.get(12)?;
    let detail_json: String = row.get(13)?;
    let error_message: String = row.get(14)?;
    let created_at_ms: i64 = row.get(15)?;
    let updated_at_ms: i64 = row.get(16)?;

    Ok((|| -> Result<CheckpointRecord> {
        Ok(CheckpointRecord {
            id,
            job_id,
            job_generation,
            kind: CheckpointKind::parse(&kind_raw)?,
            phase,
            chapter_id,
            unit_id,
            input_hash,
            attempt: u32::try_from(attempt_raw).context("Invalid checkpoint attempt")?,
            state: CheckpointState::parse(&state_raw)?,
            approved_from,
            receipt_ref,
            artifact_ref,
            detail_json,
            error_message,
            created_at_ms,
            updated_at_ms,
        })
    })())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_index_upgrade_rolls_back_and_recovers_inflight_once() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let q = Queue::open(dir.path())?;
        q.enqueue(NewJob::new(
            "book",
            JobLane::Ai,
            "First",
            r#"{"series":{"id":7,"number":1}}"#,
        ))?;
        let running = q.claim_next()?.unwrap();
        let AiStepDecision::Proceed { checkpoint_id, .. } = q.begin_ai_step(
            running.id,
            running.generation,
            AiStepInput {
                phase: "translate",
                chapter_id: 1,
                unit_id: "unit",
                input_hash: "hash",
                receipt_ref: "journal:1",
                detail_json: None,
            },
        )?
        else {
            panic!("expected a new AI checkpoint");
        };
        let checkpoint = q.latest_checkpoint(running.id)?.unwrap();
        let db = open_conn(q.db_path())?;
        drop(q);

        // Simulate a v1 upgrade failing on either the second or the last index.
        db.execute_batch(
            "DROP INDEX idx_queue_jobs_ai_series;
             DROP INDEX idx_queue_jobs_invalid_ai;
             DROP INDEX idx_queue_checkpoints_approved_from;",
        )?;
        let schema_version = || db.query_row("PRAGMA schema_version", [], |r| r.get::<_, i64>(0));
        for name in [
            "idx_queue_jobs_invalid_ai",
            "idx_queue_checkpoints_approved_from",
        ] {
            db.execute_batch(&format!("CREATE TABLE {name}(x)"))?;
            let before = schema_version()?;
            let error = Queue::open(dir.path()).err().expect("index name collision");
            assert!(error.to_string().contains(name));
            assert_eq!(schema_version()?, before);
            assert_eq!(fetch_job(&db, running.id)?.unwrap(), running);
            assert_eq!(fetch_checkpoint(&db, checkpoint_id)?.unwrap(), checkpoint);
            db.execute_batch(&format!("DROP TABLE {name}"))?;
        }

        // A failure after the checkpoint update must also leave the v1 schema intact.
        db.execute_batch(
            "CREATE TRIGGER fail_recovery BEFORE UPDATE OF state ON queue_jobs
             WHEN NEW.attention_kind='ai_uncertain'
             BEGIN SELECT RAISE(ABORT, 'recovery failed'); END;",
        )?;
        let before = schema_version()?;
        let error = Queue::open(dir.path()).err().expect("recovery failure");
        assert!(error.to_string().contains("recovery failed"));
        assert_eq!(schema_version()?, before);
        assert_eq!(fetch_job(&db, running.id)?.unwrap(), running);
        assert_eq!(fetch_checkpoint(&db, checkpoint_id)?.unwrap(), checkpoint);

        db.execute_batch("DROP TRIGGER fail_recovery")?;
        let q = Queue::open(dir.path())?;
        let upgraded = schema_version()?;
        let indexes: i64 = db.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='index' AND tbl_name='queue_jobs'
             AND name IN ('idx_queue_jobs_ai_series','idx_queue_jobs_invalid_ai')",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(indexes, 2);
        assert!(
            db.prepare(
                "SELECT 1 FROM pragma_index_list('queue_checkpoints')
                     WHERE name='idx_queue_checkpoints_approved_from' AND partial=1"
            )?
            .exists([])?
        );
        let recovered = q.get(running.id)?.unwrap();
        let uncertain = q.latest_checkpoint(running.id)?.unwrap();
        assert_eq!(recovered.attention_kind, Some(AttentionKind::AiUncertain));
        assert_eq!(recovered.generation, running.generation + 1);
        assert_eq!(uncertain.id, checkpoint_id);
        assert_eq!(uncertain.state, CheckpointState::Uncertain);
        drop(q);

        let q = Queue::open(dir.path())?;
        assert_eq!(schema_version()?, upgraded);
        assert_eq!(q.get(running.id)?, Some(recovered));
        assert_eq!(q.checkpoints(running.id)?, vec![uncertain]);
        assert!(q.resume(running.id).is_err());
        q.enqueue(NewJob::new(
            "book",
            JobLane::Ai,
            "Next",
            r#"{"series":{"id":7,"number":2}}"#,
        ))?;
        assert!(q.claim_next()?.is_none());
        Ok(())
    }

    #[test]
    fn claim_index_tracks_repaired_and_edited_series_payloads() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let q = Queue::open(dir.path())?;
        let first = q.enqueue(NewJob::new("book", JobLane::Ai, "First", "{}"))?;
        assert!(q.pause(first.id)?);
        let next = q.enqueue(NewJob::new(
            "book",
            JobLane::Ai,
            "Next",
            r#"{"recipe":{"series":{"id":7,"number":2}}}"#,
        ))?;
        let db = open_conn(q.db_path())?;
        db.execute(
            "UPDATE queue_jobs SET payload_json='{' WHERE id=?1",
            [first.id],
        )?;
        assert!(
            q.claim_next()
                .unwrap_err()
                .to_string()
                .contains("malformed JSON")
        );

        // SQLite compares numbers by value, keeps strings distinct and treats a
        // missing number as NULL. Nested id and number fall back independently.
        for (payload, blocked) in [
            (r#"{"series":{"id":7.0,"number":1}}"#, true),
            (r#"{"series":{"id":"7","number":1}}"#, false),
            (
                r#"{"recipe":{"series":{"id":7}},"series":{"id":8,"number":1}}"#,
                true,
            ),
            (r#"{"series":{"id":7,"number":3}}"#, false),
            (r#"{"series":{"id":7}}"#, false),
            ("null", false),
        ] {
            let generation = q.get(first.id)?.unwrap().generation;
            assert!(q.update_payload(first.id, generation, payload)?);
            let mut stmt = prepare_claim_candidate(&db)?;
            let candidate = stmt
                .query_row(params![None::<String>, false], |r| r.get::<_, i64>(0))
                .optional()?;
            assert_eq!(candidate, (!blocked).then_some(next.id), "{payload}");
            assert_eq!(stmt.get_status(rusqlite::StatementStatus::FullscanStep), 0);
        }
        assert_eq!(q.claim_next()?.unwrap().id, next.id);
        let integrity: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        assert_eq!(integrity, "ok");
        Ok(())
    }

    #[test]
    fn claim_skips_unrelated_jobs_on_new_and_reopened_v1_queues() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let queue = Queue::open(dir.path())?;
        let db = open_conn(queue.db_path())?;
        db.execute_batch(
            r#"WITH RECURSIVE jobs(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM jobs WHERE n<100)
               INSERT INTO queue_jobs(kind,lane,title,payload_json,position,state,created_at_ms,updated_at_ms)
               SELECT 'book','ai','Other','{"series":{"id":1,"number":1}}',n,
                      CASE WHEN n<=50 THEN 'completed' ELSE 'paused' END,1,1 FROM jobs"#,
        )?;
        let first = queue.enqueue(NewJob::new(
            "book",
            JobLane::Ai,
            "First",
            r#"{"series":{"id":2,"number":1}}"#,
        ))?;
        assert!(queue.pause(first.id)?);
        let check = |queue: &Queue| -> Result<()> {
            let next = queue.enqueue(NewJob::new(
                "book",
                JobLane::Ai,
                "Next",
                r#"{"recipe":{"series":{"id":2,"number":2}}}"#,
            ))?;
            let mut stmt = prepare_claim_candidate(&db)?;
            assert!(!stmt.exists(params![None::<String>, false])?);
            assert_eq!(stmt.get_status(rusqlite::StatementStatus::FullscanStep), 0);
            assert!(queue.cancel(next.id)?);
            Ok(())
        };
        check(&queue)?;
        drop(queue);
        db.execute_batch(
            "DROP INDEX IF EXISTS idx_queue_jobs_ai_series;
             DROP INDEX IF EXISTS idx_queue_jobs_invalid_ai;",
        )?;
        let queue = Queue::open(dir.path())?;
        check(&queue)?;
        let version: i32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 1);
        Ok(())
    }

    #[test]
    fn nonterminal_jobs_match_snapshot_across_states_and_position_ties() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let queue = Queue::open(dir.path())?;
        let db = open_conn(queue.db_path())?;
        for (state, position) in [
            (JobState::Queued, 4),
            (JobState::Cancelled, 1),
            (JobState::Running, 2),
            (JobState::Completed, 2),
            (JobState::Paused, 2),
            (JobState::Failed, 3),
            (JobState::NeedsAttention, 1),
        ] {
            db.execute(
                "INSERT INTO queue_jobs(
                    kind, lane, title, payload_json, position, state, created_at_ms, updated_at_ms
                 ) VALUES ('audio', 'audio', ?1, '{}', ?2, ?1, 1, 1)",
                params![state.as_str(), position],
            )?;
        }
        let expected: Vec<_> = queue
            .snapshot()?
            .jobs
            .into_iter()
            .filter(|job| !job.state.is_terminal())
            .collect();
        assert_eq!(queue.nonterminal_jobs()?, expected);
        Ok(())
    }

    #[test]
    fn nonterminal_jobs_validate_only_matching_rows() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let queue = Queue::open(dir.path())?;
        let job = queue.enqueue(NewJob::new("audio", JobLane::Audio, "Book", "{}"))?;
        let db = open_conn(queue.db_path())?;
        db.execute(
            "UPDATE queue_jobs SET total_units=4294967296 WHERE id=?1",
            [job.id],
        )?;
        let error = queue.nonterminal_jobs().unwrap_err();
        assert!(error.to_string().contains("Invalid total_units"));
        assert!(queue.cancel(job.id)?);
        assert!(queue.nonterminal_jobs()?.is_empty());
        assert!(queue.snapshot().is_err());
        Ok(())
    }

    #[test]
    fn checkpoints_for_key_matches_filtered_job_history_in_id_order() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let queue = Queue::open(dir.path())?;
        let job = queue.enqueue(NewJob::new("translation", JobLane::Ai, "Book", "{}"))?;
        let other = queue.enqueue(NewJob::new("translation", JobLane::Ai, "Other", "{}"))?;
        let db = open_conn(queue.db_path())?;
        db.execute(
            "INSERT INTO queue_checkpoints(
                job_id, job_generation, kind, phase, chapter_id, unit_id, input_hash,
                attempt, state, created_at_ms, updated_at_ms
             ) VALUES
                (?1, 1, 'ai',    'translate', 7, 'unit', 'hash', 3, 'unsent_error', 1, 1),
                (?2, 1, 'ai',    'translate', 7, 'unit', 'hash', 1, 'done', 1, 1),
                (?1, 1, 'ai',    'other',     7, 'unit', 'hash', 1, 'done', 1, 1),
                (?1, 1, 'ai',    'translate', 8, 'unit', 'hash', 1, 'done', 1, 1),
                (?1, 1, 'ai',    'translate', 7, 'Unit', 'hash', 1, 'done', 1, 1),
                (?1, 1, 'ai',    'translate', 7, 'unit', 'old',  1, 'done', 1, 1),
                (?1, 1, 'local', 'translate', 7, 'unit', 'hash', 1, 'done', 1, 1),
                (?1, 2, 'ai',    'translate', 7, 'unit', 'hash', 2, 'retry_approved', 1, 1)",
            params![job.id, other.id],
        )?;
        let expected: Vec<_> = queue
            .checkpoints(job.id)?
            .into_iter()
            .filter(|c| {
                c.phase == "translate"
                    && c.chapter_id == 7
                    && c.unit_id == "unit"
                    && c.input_hash == "hash"
            })
            .collect();
        let history = queue.checkpoints_for_key(job.id, "translate", 7, "unit", "hash")?;
        assert_eq!(history, expected);
        assert_eq!(
            history.last().unwrap().state,
            CheckpointState::RetryApproved
        );
        assert!(
            queue
                .checkpoints_for_key(job.id, "translate", 7, "unit", "missing")?
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn pending_ai_checkpoints_match_unresolved_job_history_and_refresh() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let queue = Queue::open(dir.path())?;
        let job = queue.enqueue(NewJob::new("translation", JobLane::Ai, "Book", "{}"))?;
        let other = queue.enqueue(NewJob::new("translation", JobLane::Ai, "Other", "{}"))?;
        let db = open_conn(queue.db_path())?;
        db.execute(
            "INSERT INTO queue_checkpoints(
                job_id, job_generation, kind, phase, unit_id, input_hash, state,
                created_at_ms, updated_at_ms
             ) VALUES
                (?1, 1, 'ai',    'translate', 'a', 'hash', 'uncertain', 1, 9),
                (?1, 2, 'ai',    'other',     'b', 'hash', 'in_flight', 1, 1),
                (?1, 3, 'ai',    'translate', 'c', 'hash', 'needs_attention', 1, 1),
                (?1, 3, 'ai',    'translate', 'd', 'hash', 'retry_approved', 1, 1),
                (?1, 3, 'ai',    'translate', 'e', 'hash', 'unsent_error', 1, 1),
                (?1, 3, 'ai',    'translate', 'f', 'hash', 'resolved_skip', 1, 1),
                (?1, 3, 'ai',    'translate', 'g', 'hash', 'superseded', 1, 1),
                (?1, 3, 'ai',    'translate', 'h', 'hash', 'done', 1, 1),
                (?1, 3, 'local', 'translate', 'i', 'hash', 'uncertain', 1, 1),
                (?2, 3, 'ai',    'translate', 'j', 'hash', 'uncertain', 1, 1)",
            params![job.id, other.id],
        )?;
        let history = queue.checkpoints(job.id)?;
        let mut pending = queue.pending_ai_checkpoints(job.id)?;
        pending.sort_unstable_by_key(|c| c.id);
        assert_eq!(pending, history[..3]);
        db.execute(
            "UPDATE queue_checkpoints SET state = 'done' WHERE job_id = ?1 AND kind = 'ai'",
            [job.id],
        )?;
        assert!(queue.pending_ai_checkpoints(job.id)?.is_empty());
        assert_eq!(queue.pending_ai_checkpoints(other.id)?.len(), 1);
        Ok(())
    }

    #[test]
    fn pending_ai_checkpoints_validate_all_live_requests_only() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let queue = Queue::open(dir.path())?;
        let job = queue.enqueue(NewJob::new("translation", JobLane::Ai, "Book", "{}"))?;
        let db = open_conn(queue.db_path())?;
        db.execute(
            "INSERT INTO queue_checkpoints(
                job_id, job_generation, kind, phase, unit_id, input_hash, attempt, state,
                created_at_ms, updated_at_ms
             ) VALUES
                (?1, 1, 'ai', 'translate', 'a', 'hash', 4294967296, 'uncertain', 1, 1),
                (?1, 1, 'ai', 'translate', 'b', 'hash', 1, 'uncertain', 1, 1)",
            [job.id],
        )?;
        let error = queue.pending_ai_checkpoints(job.id).unwrap_err();
        assert!(error.to_string().contains("Invalid checkpoint attempt"));
        db.execute(
            "UPDATE queue_checkpoints SET state = 'superseded' WHERE unit_id = 'a'",
            [],
        )?;
        assert_eq!(queue.pending_ai_checkpoints(job.id)?.len(), 1);
        assert!(queue.checkpoints(job.id).is_err());
        Ok(())
    }

    #[test]
    fn checkpoints_for_key_rejects_malformed_matching_history() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let queue = Queue::open(dir.path())?;
        let job = queue.enqueue(NewJob::new("translation", JobLane::Ai, "Book", "{}"))?;
        let db = open_conn(queue.db_path())?;
        db.execute(
            "INSERT INTO queue_checkpoints(
                job_id, job_generation, kind, phase, chapter_id, unit_id, input_hash,
                attempt, state, created_at_ms, updated_at_ms
             ) VALUES
                (?1, 1, 'ai', 'translate', 7, 'unit', 'hash', 4294967296, 'unsent_error', 1, 1),
                (?1, 1, 'ai', 'translate', 7, 'unit', 'hash', 1, 'done', 1, 1)",
            [job.id],
        )?;
        let error = queue
            .checkpoints_for_key(job.id, "translate", 7, "unit", "hash")
            .unwrap_err();
        assert!(error.to_string().contains("Invalid checkpoint attempt"));
        Ok(())
    }

    #[test]
    fn nonterminal_edition_jobs_match_snapshot_order_without_full_scan() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let queue = Queue::open(dir.path())?;
        let db = open_conn(queue.db_path())?;
        db.execute_batch(
            "INSERT INTO queue_jobs(
                 kind, edition_id, position, state, lane, title, payload_json,
                 created_at_ms, updated_at_ms
             ) VALUES
                 ('translation', 'vi', 4, 'queued',          'ai', 'A', '{}', 1, 1),
                 ('translation', 'vi', 2, 'paused',          'ai', 'B', '{}', 1, 1),
                 ('translation', 'vi', 2, 'running',         'ai', 'C', '{}', 1, 1),
                 ('translation', 'vi', 3, 'needs_attention', 'ai', 'D', '{}', 1, 1),
                 ('translation', 'vi', 5, 'failed',          'ai', 'E', '{}', 1, 1),
                 ('translation', 'vi', 6, 'completed',       'ai', 'F', '{}', 1, 1),
                 ('translation', 'vi', 7, 'cancelled',       'ai', 'G', '{}', 1, 1),
                 ('translation', 'VI', 8, 'queued',          'ai', 'H', '{}', 1, 1),
                 ('other',       'vi', 9, 'queued',          'ai', 'I', '{}', 1, 1);",
        )?;
        let expected: Vec<_> = queue
            .snapshot()?
            .jobs
            .into_iter()
            .filter(|j| !j.state.is_terminal() && j.kind == "translation" && j.edition_id == "vi")
            .collect();
        let jobs = queue.nonterminal_jobs_for_edition("translation", "vi")?;
        assert_eq!(jobs.len(), 4);
        assert_eq!(jobs, expected);
        let mut stmt = prepare_nonterminal_edition_jobs(&db)?;
        assert!(!stmt.exists(["translation", "missing"])?);
        assert_eq!(stmt.get_status(rusqlite::StatementStatus::FullscanStep), 0);
        Ok(())
    }

    #[test]
    fn nonterminal_edition_jobs_validate_only_matching_records() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let queue = Queue::open(dir.path())?;
        let mut job = NewJob::new("translation", JobLane::Ai, "Book", "{}");
        job.edition_id = "vi".into();
        let corrupt = queue.enqueue(job.clone())?;
        let valid = queue.enqueue(job)?;
        let db = open_conn(queue.db_path())?;
        db.execute(
            "UPDATE queue_jobs SET retry_after_secs = -1 WHERE id = ?1",
            [corrupt.id],
        )?;
        let error = queue
            .nonterminal_jobs_for_edition("translation", "vi")
            .unwrap_err();
        assert_eq!(error.to_string(), "Invalid negative retry_after_secs");
        assert!(queue.cancel(corrupt.id)?);
        assert_eq!(
            queue.nonterminal_jobs_for_edition("translation", "vi")?,
            vec![valid]
        );
        Ok(())
    }

    #[test]
    fn enum_wire_tags_round_trip() -> Result<()> {
        for lane in [JobLane::Audio, JobLane::Ai, JobLane::Export] {
            assert_eq!(JobLane::parse(lane.as_str())?, lane);
        }
        for state in [
            JobState::Queued,
            JobState::Running,
            JobState::Paused,
            JobState::NeedsAttention,
            JobState::Completed,
            JobState::Failed,
            JobState::Cancelled,
        ] {
            assert_eq!(JobState::parse(state.as_str())?, state);
        }
        for reason in [
            PauseReason::UserPaused,
            PauseReason::Interrupted,
            PauseReason::AppExit,
        ] {
            assert_eq!(PauseReason::parse(reason.as_str())?, reason);
        }
        for kind in [
            AttentionKind::AiUncertain,
            AttentionKind::AiRateLimited,
            AttentionKind::AiAuthFailed,
            AttentionKind::AiQuotaExceeded,
            AttentionKind::AiInvalidFormat,
            AttentionKind::MissingVoices,
            AttentionKind::GpuOutOfMemory,
            AttentionKind::DiskFull,
            AttentionKind::Other,
        ] {
            assert_eq!(AttentionKind::parse(kind.as_str())?, kind);
        }
        for kind in [CheckpointKind::Local, CheckpointKind::Ai] {
            assert_eq!(CheckpointKind::parse(kind.as_str())?, kind);
        }
        for state in [
            CheckpointState::InFlight,
            CheckpointState::Done,
            CheckpointState::UnsentError,
            CheckpointState::Uncertain,
            CheckpointState::NeedsAttention,
            CheckpointState::RetryApproved,
            CheckpointState::Superseded,
            CheckpointState::ResolvedSkip,
        ] {
            assert_eq!(CheckpointState::parse(state.as_str())?, state);
        }
        Ok(())
    }

    #[test]
    fn secret_validator_handles_unicode_and_oversized_payloads() {
        assert!(validate_json_no_secrets(r#"{"title":"Chương 1 · Hải đăng"}"#).is_ok());
        assert!(validate_json_no_secrets(r#"{"api_key":""}"#).is_ok());
        assert!(validate_json_no_secrets(r#"{"API-Key":"sk-123"}"#).is_err());
        assert!(validate_json_no_secrets(r#"{"msg":"bEaReR token"}"#).is_err());
        assert!(validate_json_no_secrets("{\"a\":\"\0\"}").is_err());
        let huge = format!(r#"{{"x":"{}"}}"#, "a".repeat(MAX_PAYLOAD_BYTES));
        assert!(validate_json_no_secrets(&huge).is_err());
    }
}
