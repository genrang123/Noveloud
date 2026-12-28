//! Durable SQLite per-part TTS dispatch ledger and loss-free text splitter.
//!
//! Stores attempt state in `<root>/tts.sqlite3` (`tts_attempts`, `tts_approvals`)
//! without disturbing sibling tables owned by other `reader-tts-api` modules.
//! Successful audio caching and retry loops live outside this module; this ledger
//! records durable intent before dispatch, marks orphaned in-flight sends as
//! `uncertain` after crashes, and enforces single-use UI approval bound to
//! `(job, part, attempt)` for inactive jobs only.

mod split;
#[cfg(test)]
mod tests;

pub use split::split;

use anyhow::Context;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::{
    collections::HashSet,
    error::Error,
    fmt,
    fs::{self, File, OpenOptions, TryLockError},
    io,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const DB_FILE: &str = "tts.sqlite3";
const LOCKS_DIR: &str = "tts.sqlite3.locks";
const MAX_ID_BYTES: usize = 512;
const STALE_LOCK_SWEEP_AGE: Duration = Duration::from_secs(60);

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
static LIVE_SESSIONS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn live_sessions() -> &'static Mutex<HashSet<String>> {
    LIVE_SESSIONS.get_or_init(|| Mutex::new(HashSet::new()))
}

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS tts_attempts (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    job             TEXT NOT NULL CHECK(length(job) > 0),
    part            TEXT NOT NULL CHECK(length(part) > 0),
    attempt_no      INTEGER NOT NULL CHECK(attempt_no >= 1),
    state           TEXT NOT NULL CHECK(state IN (
                        'pending', 'completed', 'failed',
                        'uncertain', 'approved', 'superseded'
                    )),
    owner_session   TEXT NOT NULL,
    approved_from   INTEGER REFERENCES tts_attempts(id) ON DELETE RESTRICT,
    sha256          TEXT,
    failure_code    TEXT,
    created_at_ms   INTEGER NOT NULL,
    updated_at_ms   INTEGER NOT NULL,
    UNIQUE(job, part, attempt_no)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_tts_attempts_one_pending
    ON tts_attempts(job, part)
    WHERE state = 'pending';
CREATE UNIQUE INDEX IF NOT EXISTS idx_tts_attempts_one_approved
    ON tts_attempts(job, part)
    WHERE state = 'approved';
CREATE UNIQUE INDEX IF NOT EXISTS idx_tts_attempts_one_approval_use
    ON tts_attempts(approved_from)
    WHERE approved_from IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_tts_attempts_job_state
    ON tts_attempts(job, state, id);
CREATE INDEX IF NOT EXISTS idx_tts_attempts_job_part_id
    ON tts_attempts(job, part, id);
CREATE INDEX IF NOT EXISTS idx_tts_attempts_pending_session
    ON tts_attempts(owner_session, id)
    WHERE state = 'pending';

CREATE TABLE IF NOT EXISTS tts_approvals (
    attempt_id      INTEGER PRIMARY KEY REFERENCES tts_attempts(id) ON DELETE RESTRICT,
    job             TEXT NOT NULL CHECK(length(job) > 0),
    part            TEXT NOT NULL CHECK(length(part) > 0),
    approved_at_ms  INTEGER NOT NULL,
    consumed_by     INTEGER UNIQUE REFERENCES tts_attempts(id) ON DELETE RESTRICT,
    consumed_at_ms  INTEGER
);
CREATE INDEX IF NOT EXISTS idx_tts_approvals_job
    ON tts_approvals(job, attempt_id);
";

/// Typed safeguard errors returned by [`Ledger`] operations inside `anyhow::Error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerError {
    /// A previous attempt for this job has an uncertain outcome and requires
    /// explicit UI approval via [`Ledger::approve`] before any new send.
    Uncertain {
        job: String,
        part: String,
        attempt: i64,
    },
    /// This `(job, part)` already has a live pending attempt in flight.
    AlreadyPending {
        job: String,
        part: String,
        attempt: i64,
    },
    /// Approval is forbidden while the job still has any live pending send.
    JobActive { job: String, pending_attempt: i64 },
    /// Approval target is missing, belongs to another job, is not uncertain,
    /// was already approved/consumed, or is superseded by a newer attempt.
    StaleApproval { job: String, attempt: i64 },
    /// Completion or failure targeted a missing, settled, or unowned attempt.
    InvalidAttempt { attempt: i64 },
    /// Identifier (`job`, `part`, or `sha256`) failed safety validation.
    InvalidInput(&'static str),
}

impl fmt::Display for LedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Uncertain { job, part, attempt } => write!(
                f,
                "TTS attempt {attempt} for job '{job}' part '{part}' is uncertain and requires explicit UI approval"
            ),
            Self::AlreadyPending { job, part, attempt } => write!(
                f,
                "TTS job '{job}' part '{part}' already has pending attempt {attempt}"
            ),
            Self::JobActive {
                job,
                pending_attempt,
            } => write!(
                f,
                "Cannot approve resend for active TTS job '{job}' while attempt {pending_attempt} is still pending"
            ),
            Self::StaleApproval { job, attempt } => write!(
                f,
                "Stale or mismatched approval for TTS job '{job}' attempt {attempt}"
            ),
            Self::InvalidAttempt { attempt } => {
                write!(
                    f,
                    "TTS attempt {attempt} is missing, settled, or not owned by this session"
                )
            }
            Self::InvalidInput(reason) => write!(f, "Invalid TTS ledger input: {reason}"),
        }
    }
}

impl Error for LedgerError {}

struct SessionGuard {
    id: String,
    lock: Option<File>,
    lock_path: PathBuf,
}

impl SessionGuard {
    fn acquire(locks_dir: &Path) -> anyhow::Result<Self> {
        let pid = std::process::id();
        let now = now_ms();
        for _ in 0..64 {
            let seq = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
            let id = format!("p{pid}-s{seq}-{now}");
            let lock_path = locks_dir.join(format!("{id}.lock"));
            match OpenOptions::new()
                .create_new(true)
                .read(true)
                .write(true)
                .open(&lock_path)
            {
                Ok(file) => {
                    file.try_lock().map_err(|err| match err {
                        TryLockError::WouldBlock => {
                            anyhow::anyhow!("TTS ledger session lock contention for {id}")
                        }
                        TryLockError::Error(io_err) => anyhow::Error::new(io_err)
                            .context(format!("Locking TTS session {}", lock_path.display())),
                    })?;
                    live_sessions()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(id.clone());
                    return Ok(Self {
                        id,
                        lock: Some(file),
                        lock_path,
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!("Creating TTS session lock {}", lock_path.display())
                    });
                }
            }
        }
        anyhow::bail!("Failed to allocate unique TTS ledger session lock")
    }

    fn id(&self) -> &str {
        &self.id
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.lock.take();
        let _ = fs::remove_file(&self.lock_path);
        live_sessions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

/// Durable SQLite per-part TTS ledger stored in `<root>/tts.sqlite3`.
///
/// Hold one handle per worker or UI session. Dropping a handle while a part is
/// `pending` (or crashing the process) leaves the SQLite row uncommitted to a
/// terminal state; subsequent recovery treats that orphaned send as `uncertain`.
pub struct Ledger {
    db: Connection,
    locks_dir: PathBuf,
    session: SessionGuard,
}

impl Ledger {
    /// Open or initialize the ledger tables in `<root>/tts.sqlite3` and
    /// reconcile any orphaned `pending` sends from crashed sessions into `uncertain`.
    pub fn open(root: &Path) -> anyhow::Result<Self> {
        fs::create_dir_all(root)
            .with_context(|| format!("Creating TTS ledger directory {}", root.display()))?;
        let locks_dir = root.join(LOCKS_DIR);
        fs::create_dir_all(&locks_dir)
            .with_context(|| format!("Creating TTS lock directory {}", locks_dir.display()))?;

        let session = SessionGuard::acquire(&locks_dir)?;
        let db_path = root.join(DB_FILE);
        let mut db = Connection::open(&db_path)
            .with_context(|| format!("Opening TTS ledger database {}", db_path.display()))?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA synchronous = FULL;
             PRAGMA journal_mode = WAL;
             PRAGMA trusted_schema = OFF;",
        )?;

        {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            init_schema(&tx)?;
            reconcile_dead_sessions(&tx, &locks_dir)?;
            tx.commit()?;
        }
        sweep_stale_lock_files(&locks_dir);

        Ok(Self {
            db,
            locks_dir,
            session,
        })
    }

    /// Record durable `pending` intent for `(job, part)` before any external I/O.
    ///
    /// Returns the new attempt ID, or a typed [`LedgerError`] if:
    /// - `job` has any unresolved `uncertain` attempt ([`LedgerError::Uncertain`]),
    /// - `(job, part)` already has a live `pending` attempt ([`LedgerError::AlreadyPending`]),
    /// - `job` or `part` is invalid ([`LedgerError::InvalidInput`]).
    ///
    /// If `(job, part)` has an explicit one-time UI approval, this atomically
    /// consumes that approval for this single attempt.
    pub fn begin(&mut self, job: &str, part: &str) -> anyhow::Result<i64> {
        validate_identifier("job", job)?;
        validate_identifier("part", part)?;

        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        reconcile_dead_sessions(&tx, &self.locks_dir)?;

        if let Some(attempt) = query_uncertain_for_part(&tx, job, part)? {
            tx.commit()?;
            return Err(uncertain_error(job, part.to_owned(), attempt));
        }
        if let Some((uncertain_part, attempt)) = query_uncertain_for_job(&tx, job)? {
            tx.commit()?;
            return Err(uncertain_error(job, uncertain_part, attempt));
        }
        if let Some(attempt) = query_pending_for_part(&tx, job, part)? {
            tx.commit()?;
            return Err(LedgerError::AlreadyPending {
                job: job.to_owned(),
                part: part.to_owned(),
                attempt,
            }
            .into());
        }

        let latest: Option<(i64, i64, String)> = tx
            .query_row(
                "SELECT id, attempt_no, state
                 FROM tts_attempts
                 WHERE job = ?1 AND part = ?2
                 ORDER BY id DESC
                 LIMIT 1",
                params![job, part],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;

        let now = now_ms();
        let (attempt_no, approved_from) = match latest {
            None => (1_i64, None),
            Some((prev_id, prev_no, prev_state)) => {
                let next_no = prev_no
                    .checked_add(1)
                    .ok_or(LedgerError::InvalidInput("attempt counter overflow"))?;
                match prev_state.as_str() {
                    "approved" => {
                        let has_unconsumed: bool = tx.query_row(
                            "SELECT EXISTS(
                                 SELECT 1 FROM tts_approvals
                                 WHERE attempt_id = ?1 AND job = ?2 AND part = ?3
                                   AND consumed_by IS NULL
                             )",
                            params![prev_id, job, part],
                            |row| row.get(0),
                        )?;
                        if !has_unconsumed {
                            tx.commit()?;
                            return Err(LedgerError::StaleApproval {
                                job: job.to_owned(),
                                attempt: prev_id,
                            }
                            .into());
                        }
                        let updated = tx.execute(
                            "UPDATE tts_attempts
                             SET state = 'superseded', updated_at_ms = ?1
                             WHERE id = ?2 AND job = ?3 AND part = ?4 AND state = 'approved'",
                            params![now, prev_id, job, part],
                        )?;
                        if updated != 1 {
                            tx.commit()?;
                            return Err(LedgerError::StaleApproval {
                                job: job.to_owned(),
                                attempt: prev_id,
                            }
                            .into());
                        }
                        (next_no, Some(prev_id))
                    }
                    "uncertain" => {
                        tx.commit()?;
                        return Err(uncertain_error(job, part.to_owned(), prev_id));
                    }
                    "pending" => {
                        tx.commit()?;
                        return Err(LedgerError::AlreadyPending {
                            job: job.to_owned(),
                            part: part.to_owned(),
                            attempt: prev_id,
                        }
                        .into());
                    }
                    "completed" | "failed" | "superseded" => (next_no, None),
                    _ => {
                        tx.commit()?;
                        return Err(LedgerError::InvalidAttempt { attempt: prev_id }.into());
                    }
                }
            }
        };

        tx.execute(
            "INSERT INTO tts_attempts(
                 job, part, attempt_no, state, owner_session, approved_from,
                 created_at_ms, updated_at_ms
             ) VALUES (?1, ?2, ?3, 'pending', ?4, ?5, ?6, ?6)",
            params![job, part, attempt_no, self.session.id(), approved_from, now],
        )?;
        let attempt_id = tx.last_insert_rowid();

        if let Some(from_id) = approved_from {
            let consumed = tx.execute(
                "UPDATE tts_approvals
                 SET consumed_by = ?1, consumed_at_ms = ?2
                 WHERE attempt_id = ?3 AND job = ?4 AND part = ?5 AND consumed_by IS NULL",
                params![attempt_id, now, from_id, job, part],
            )?;
            if consumed != 1 {
                return Err(LedgerError::StaleApproval {
                    job: job.to_owned(),
                    attempt: from_id,
                }
                .into());
            }
        }

        tx.commit()?;
        Ok(attempt_id)
    }

    /// A persisted provider task is recovered by GET only. Reclaim its original
    /// ledger row without minting a new send authorization.
    pub fn recover_remote(
        &mut self,
        job: &str,
        part: &str,
        slot: i64,
        attempt: i64,
    ) -> anyhow::Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        reconcile_dead_sessions(&tx, &self.locks_dir)?;
        let changed=tx.execute("UPDATE tts_attempts SET state='pending',owner_session=?1,updated_at_ms=?2,failure_code=NULL
            WHERE id=?3 AND job=?4 AND part=?5 AND state='uncertain' AND EXISTS(
                SELECT 1 FROM tts_async_tasks WHERE job=?4 AND part=?5 AND slot=?6 AND attempt=?3 AND state IN ('created','ready'))",
            params![self.session.id(),now_ms(),attempt,job,part,slot])?;
        if changed != 1 {
            return Err(LedgerError::InvalidAttempt { attempt }.into());
        }
        tx.commit()?;
        Ok(())
    }
    /// A known remote task can be resumed without giving permission to create another one.
    pub fn requires_approval(&self, job: &str) -> anyhow::Result<Option<i64>> {
        if let Some(id) = self.uncertain(job)? {
            let root = self.locks_dir.parent().context("Missing workspace")?;
            if crate::async_task::pending_attempt(root, job, id)?.is_none() {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }
    /// Mark an owned `pending` attempt as durably `completed` with its verified
    /// output `sha256` digest. External audio cache owns artifact storage and reuse.
    pub fn complete(&mut self, attempt: i64, sha256: &str) -> anyhow::Result<()> {
        validate_identifier("sha256", sha256)?;
        if attempt <= 0 {
            return Err(LedgerError::InvalidAttempt { attempt }.into());
        }

        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        reconcile_dead_sessions(&tx, &self.locks_dir)?;

        let now = now_ms();
        let updated = tx.execute(
            "UPDATE tts_attempts
             SET state = 'completed', sha256 = ?1, failure_code = NULL, updated_at_ms = ?2
             WHERE id = ?3 AND state = 'pending' AND owner_session = ?4",
            params![sha256, now, attempt, self.session.id()],
        )?;
        tx.commit()?;

        if updated != 1 {
            return Err(LedgerError::InvalidAttempt { attempt }.into());
        }
        Ok(())
    }

    /// Record the outcome of an owned `pending` attempt.
    ///
    /// `Uncertain`, `InvalidAudio`, and `Cancelled` transition the attempt to
    /// `uncertain` (blocking further sends for the job until explicit UI approval).
    /// Definite pre-send or provider-rejection failures transition to `failed`.
    pub fn failed(&mut self, attempt: i64, err: &crate::Failure) -> anyhow::Result<()> {
        if attempt <= 0 {
            return Err(LedgerError::InvalidAttempt { attempt }.into());
        }

        let (next_state, code) = classify_failure(err);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        reconcile_dead_sessions(&tx, &self.locks_dir)?;

        let now = now_ms();
        let updated = tx.execute(
            "UPDATE tts_attempts
             SET state = ?1, failure_code = ?2, updated_at_ms = ?3
             WHERE id = ?4 AND state = 'pending' AND owner_session = ?5",
            params![next_state, code, now, attempt, self.session.id()],
        )?;
        tx.commit()?;

        if updated != 1 {
            return Err(LedgerError::InvalidAttempt { attempt }.into());
        }
        Ok(())
    }

    /// Return the earliest unresolved uncertain attempt ID for `job`, treating
    /// orphaned `pending` sends from crashed sessions as uncertain.
    pub fn uncertain(&self, job: &str) -> anyhow::Result<Option<i64>> {
        validate_identifier("job", job)?;

        let rows: Vec<(i64, String, String)> = {
            let mut stmt = self.db.prepare(
                "SELECT id, state, owner_session
                 FROM tts_attempts
                 WHERE job = ?1 AND state IN ('uncertain', 'pending')
                 ORDER BY id ASC",
            )?;
            stmt.query_map([job], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };

        for (id, state, owner_session) in rows {
            if state == "uncertain" || !is_session_alive(&self.locks_dir, &owner_session)? {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// Grant a single-use UI resend approval for `attempt` on an inactive `job`.
    ///
    /// Rejects approval if `job` still has any live `pending` send
    /// ([`LedgerError::JobActive`]), or if `attempt` is missing, belongs to a
    /// different job, is not currently `uncertain`, was already approved/consumed,
    /// or has been superseded by a newer attempt ([`LedgerError::StaleApproval`]).
    pub fn approve(&mut self, job: &str, attempt: i64) -> anyhow::Result<()> {
        validate_identifier("job", job)?;
        if attempt <= 0 {
            return Err(LedgerError::StaleApproval {
                job: job.to_owned(),
                attempt,
            }
            .into());
        }

        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        reconcile_dead_sessions(&tx, &self.locks_dir)?;

        if let Some(pending_attempt) = query_pending_for_job(&tx, job)? {
            tx.commit()?;
            return Err(LedgerError::JobActive {
                job: job.to_owned(),
                pending_attempt,
            }
            .into());
        }

        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT part, state
                 FROM tts_attempts
                 WHERE id = ?1 AND job = ?2",
                params![attempt, job],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        let Some((part, state)) = row else {
            tx.commit()?;
            return Err(LedgerError::StaleApproval {
                job: job.to_owned(),
                attempt,
            }
            .into());
        };
        if state != "uncertain" {
            tx.commit()?;
            return Err(LedgerError::StaleApproval {
                job: job.to_owned(),
                attempt,
            }
            .into());
        }

        let has_newer: bool = tx.query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM tts_attempts
                 WHERE job = ?1 AND part = ?2 AND id > ?3
             )",
            params![job, &part, attempt],
            |r| r.get(0),
        )?;
        if has_newer {
            tx.commit()?;
            return Err(LedgerError::StaleApproval {
                job: job.to_owned(),
                attempt,
            }
            .into());
        }

        let already_recorded: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tts_approvals WHERE attempt_id = ?1)",
            [attempt],
            |r| r.get(0),
        )?;
        if already_recorded {
            tx.commit()?;
            return Err(LedgerError::StaleApproval {
                job: job.to_owned(),
                attempt,
            }
            .into());
        }

        let now = now_ms();
        let updated = tx.execute(
            "UPDATE tts_attempts
             SET state = 'approved', updated_at_ms = ?1
             WHERE id = ?2 AND job = ?3 AND part = ?4 AND state = 'uncertain'",
            params![now, attempt, job, &part],
        )?;
        if updated != 1 {
            return Err(LedgerError::StaleApproval {
                job: job.to_owned(),
                attempt,
            }
            .into());
        }

        tx.execute(
            "INSERT INTO tts_approvals(attempt_id, job, part, approved_at_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![attempt, job, &part, now],
        )?;

        tx.commit()?;
        Ok(())
    }
}

fn uncertain_error(job: &str, part: String, attempt: i64) -> anyhow::Error {
    anyhow::Error::new(crate::Failure::Uncertain).context(LedgerError::Uncertain {
        job: job.to_owned(),
        part,
        attempt,
    })
}

fn init_schema(tx: &Transaction<'_>) -> anyhow::Result<()> {
    tx.execute_batch(SCHEMA_SQL)?;
    tx.prepare(
        "SELECT id, job, part, attempt_no, state, owner_session, approved_from,
                sha256, failure_code, created_at_ms, updated_at_ms
         FROM tts_attempts LIMIT 0",
    )?;
    tx.prepare(
        "SELECT attempt_id, job, part, approved_at_ms, consumed_by, consumed_at_ms
         FROM tts_approvals LIMIT 0",
    )?;
    Ok(())
}

fn reconcile_dead_sessions(tx: &Transaction<'_>, locks_dir: &Path) -> anyhow::Result<()> {
    let sessions: Vec<String> = {
        let mut stmt =
            tx.prepare("SELECT DISTINCT owner_session FROM tts_attempts WHERE state = 'pending'")?;
        stmt.query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };

    let now = now_ms();
    for owner in sessions {
        if !is_session_alive(locks_dir, &owner)? {
            tx.execute(
                "UPDATE tts_attempts
                 SET state = 'uncertain',
                     failure_code = COALESCE(failure_code, 'crashed'),
                     updated_at_ms = ?1
                 WHERE state = 'pending' AND owner_session = ?2",
                params![now, owner],
            )?;
        }
    }
    Ok(())
}

fn query_uncertain_for_part(
    tx: &Transaction<'_>,
    job: &str,
    part: &str,
) -> anyhow::Result<Option<i64>> {
    Ok(tx
        .query_row(
            "SELECT id FROM tts_attempts
             WHERE job = ?1 AND part = ?2 AND state = 'uncertain'
             ORDER BY id ASC
             LIMIT 1",
            params![job, part],
            |row| row.get(0),
        )
        .optional()?)
}

fn query_uncertain_for_job(
    tx: &Transaction<'_>,
    job: &str,
) -> anyhow::Result<Option<(String, i64)>> {
    Ok(tx
        .query_row(
            "SELECT part, id FROM tts_attempts
             WHERE job = ?1 AND state = 'uncertain'
             ORDER BY id ASC
             LIMIT 1",
            [job],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

fn query_pending_for_part(
    tx: &Transaction<'_>,
    job: &str,
    part: &str,
) -> anyhow::Result<Option<i64>> {
    Ok(tx
        .query_row(
            "SELECT id FROM tts_attempts
             WHERE job = ?1 AND part = ?2 AND state = 'pending'
             ORDER BY id ASC
             LIMIT 1",
            params![job, part],
            |row| row.get(0),
        )
        .optional()?)
}

fn query_pending_for_job(tx: &Transaction<'_>, job: &str) -> anyhow::Result<Option<i64>> {
    Ok(tx
        .query_row(
            "SELECT id FROM tts_attempts
             WHERE job = ?1 AND state = 'pending'
             ORDER BY id ASC
             LIMIT 1",
            [job],
            |row| row.get(0),
        )
        .optional()?)
}

fn classify_failure(err: &crate::Failure) -> (&'static str, &'static str) {
    match err {
        crate::Failure::Unsent => ("failed", "unsent"),
        crate::Failure::RateLimited(_) => ("failed", "rate_limited"),
        crate::Failure::Quota => ("failed", "quota"),
        crate::Failure::Unauthorized => ("failed", "unauthorized"),
        crate::Failure::MissingVoice => ("failed", "missing_voice"),
        crate::Failure::MissingModel => ("failed", "missing_model"),
        crate::Failure::TooLong => ("failed", "too_long"),
        crate::Failure::InvalidAudio => ("uncertain", "invalid_audio"),
        crate::Failure::Uncertain => ("uncertain", "uncertain"),
        crate::Failure::Cancelled => ("uncertain", "cancelled"),
        crate::Failure::Unsupported => ("failed", "unsupported"),
    }
}

fn validate_identifier(field: &'static str, value: &str) -> anyhow::Result<()> {
    if value.is_empty() || value.trim().is_empty() {
        return Err(LedgerError::InvalidInput(field).into());
    }
    if value != value.trim() || value.len() > MAX_ID_BYTES || value.chars().any(char::is_control) {
        return Err(LedgerError::InvalidInput(field).into());
    }
    Ok(())
}

fn is_safe_session_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id.len() <= 128
        && session_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn is_sharing_or_lock_violation(err: &io::Error) -> bool {
    #[cfg(windows)]
    {
        matches!(err.raw_os_error(), Some(32 | 33))
    }
    #[cfg(not(windows))]
    {
        let _ = err;
        false
    }
}

fn is_session_alive(locks_dir: &Path, session_id: &str) -> anyhow::Result<bool> {
    if !is_safe_session_id(session_id) {
        return Ok(false);
    }
    if live_sessions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(session_id)
    {
        return Ok(true);
    }

    let lock_path = locks_dir.join(format!("{session_id}.lock"));
    let file = match OpenOptions::new().read(true).write(true).open(&lock_path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) if is_sharing_or_lock_violation(&err) => return Ok(true),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("Inspecting TTS session lock {}", lock_path.display()));
        }
    };

    match file.try_lock() {
        Ok(()) => {
            drop(file);
            let _ = fs::remove_file(&lock_path);
            Ok(false)
        }
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(err)) => {
            Err(err).with_context(|| format!("Probing TTS session lock {}", lock_path.display()))
        }
    }
}

fn sweep_stale_lock_files(locks_dir: &Path) {
    let Ok(entries) = fs::read_dir(locks_dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(session_id) = name.strip_suffix(".lock") else {
            continue;
        };
        if !is_safe_session_id(session_id) {
            continue;
        }
        if live_sessions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(session_id)
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let Ok(age) = now.duration_since(modified) else {
            continue;
        };
        if age < STALE_LOCK_SWEEP_AGE {
            continue;
        }
        if let Ok(file) = OpenOptions::new().read(true).write(true).open(&path)
            && file.try_lock().is_ok()
        {
            drop(file);
            let _ = fs::remove_file(&path);
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}
