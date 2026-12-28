//! Durable SQLite persistence for MiniMax async TTS tasks in `<root>/tts.sqlite3`.
//!
//! Owns only the `tts_async_tasks` table so sibling tables managed by `store`
//! and `ledger` remain untouched. Never persists API keys, `task_token`, or
//! signed `download_url` values.

use super::{PendingTask, Stage};
use crate::transport::http::valid_id;
use anyhow::{Context, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    fs,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const DB_FILE: &str = "tts.sqlite3";
const MAX_ID_BYTES: usize = 512;

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS tts_async_tasks (
    job             TEXT NOT NULL CHECK(length(job) > 0),
    part            TEXT NOT NULL CHECK(length(part) > 0),
    slot            INTEGER NOT NULL CHECK(slot >= 0),
    attempt         INTEGER NOT NULL CHECK(attempt >= 0),
    provider        TEXT NOT NULL CHECK(provider = 'minimax'),
    model           TEXT NOT NULL CHECK(length(model) > 0),
    task_id         TEXT NOT NULL CHECK(length(task_id) > 0),
    file_id         TEXT,
    state           TEXT NOT NULL CHECK(state IN ('created', 'ready', 'terminal')),
    created_at_ms   INTEGER NOT NULL,
    updated_at_ms   INTEGER NOT NULL,
    PRIMARY KEY (job, part)
);
CREATE INDEX IF NOT EXISTS idx_tts_async_tasks_job_attempt
    ON tts_async_tasks(job, attempt, state);
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RecordState {
    Created,
    Ready,
    Terminal,
}

impl RecordState {
    fn from_db(raw: &str) -> anyhow::Result<Self> {
        match raw {
            "created" => Ok(Self::Created),
            "ready" => Ok(Self::Ready),
            "terminal" => Ok(Self::Terminal),
            other => anyhow::bail!("Unknown async task state: {other}"),
        }
    }

    pub(super) fn recovery_stage(self) -> Stage {
        match self {
            Self::Created | Self::Terminal => Stage::Query,
            Self::Ready => Stage::Retrieve,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TaskRecord {
    pub(super) slot: i64,
    pub(super) attempt: i64,
    pub(super) task_id: String,
    pub(super) file_id: Option<String>,
    pub(super) state: RecordState,
}

pub(super) fn validate_key(field: &'static str, value: &str) -> anyhow::Result<()> {
    ensure!(
        !value.is_empty()
            && !value.trim().is_empty()
            && value == value.trim()
            && value.len() <= MAX_ID_BYTES
            && !value.chars().any(char::is_control),
        "Invalid async task {field}"
    );
    Ok(())
}

pub(super) fn validate_non_negative(field: &'static str, value: i64) -> anyhow::Result<()> {
    ensure!(value >= 0, "Invalid async task {field}");
    Ok(())
}

fn open_readonly(root: &Path) -> anyhow::Result<Connection> {
    let db_path = root.join(DB_FILE);
    let db = Connection::open(&db_path)
        .with_context(|| format!("Opening TTS async database {}", db_path.display()))?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA trusted_schema = OFF;
         PRAGMA query_only = ON;",
    )?;
    Ok(db)
}

fn open_writable(root: &Path, create_parent: bool) -> anyhow::Result<Connection> {
    if create_parent {
        fs::create_dir_all(root)
            .with_context(|| format!("Creating TTS async directory {}", root.display()))?;
    }
    let db_path = root.join(DB_FILE);
    let db = Connection::open(&db_path)
        .with_context(|| format!("Opening TTS async database {}", db_path.display()))?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA synchronous = FULL;
         PRAGMA journal_mode = WAL;
         PRAGMA trusted_schema = OFF;",
    )?;
    Ok(db)
}

fn table_exists(db: &Connection) -> anyhow::Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM sqlite_master
             WHERE type = 'table' AND name = 'tts_async_tasks'
         )",
        [],
        |row| row.get(0),
    )?)
}

fn ensure_schema(db: &mut Connection) -> anyhow::Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(SCHEMA_SQL)?;
    tx.prepare(
        "SELECT job, part, slot, attempt, provider, model, task_id, file_id,
                state, created_at_ms, updated_at_ms
         FROM tts_async_tasks LIMIT 0",
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn pending(root: &Path, job: &str, part: &str) -> anyhow::Result<Option<(i64, i64)>> {
    validate_key("job", job)?;
    validate_key("part", part)?;
    if !root.join(DB_FILE).exists() {
        return Ok(None);
    }
    let db = open_readonly(root)?;
    if !table_exists(&db)? {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT slot, attempt
             FROM tts_async_tasks
             WHERE job = ?1 AND part = ?2 AND state IN ('created', 'ready')",
            params![job, part],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

pub(super) fn pending_attempt(
    root: &Path,
    job: &str,
    attempt: i64,
) -> anyhow::Result<Option<PendingTask>> {
    validate_key("job", job)?;
    validate_non_negative("attempt", attempt)?;
    if !root.join(DB_FILE).exists() {
        return Ok(None);
    }
    let db = open_readonly(root)?;
    if !table_exists(&db)? {
        return Ok(None);
    }
    let row: Option<(String, i64, i64, String)> = db
        .query_row(
            "SELECT part, slot, attempt, state
             FROM tts_async_tasks
             WHERE job = ?1 AND attempt = ?2 AND state IN ('created', 'ready')
             ORDER BY updated_at_ms ASC
             LIMIT 1",
            params![job, attempt],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((part, slot, attempt, state_raw)) = row else {
        return Ok(None);
    };
    let state = RecordState::from_db(&state_raw)?;
    Ok(Some(PendingTask {
        part,
        slot,
        attempt,
        stage: state.recovery_stage(),
    }))
}

pub(super) fn finish(root: &Path, job: &str, part: &str, attempt: i64) -> anyhow::Result<()> {
    validate_key("job", job)?;
    validate_key("part", part)?;
    validate_non_negative("attempt", attempt)?;
    if !root.join(DB_FILE).exists() {
        return Ok(());
    }
    let mut db = open_writable(root, false)?;
    if !table_exists(&db)? {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM tts_async_tasks
         WHERE job = ?1 AND part = ?2 AND attempt = ?3",
        params![job, part, attempt],
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn load(root: &Path, job: &str, part: &str) -> anyhow::Result<Option<TaskRecord>> {
    validate_key("job", job)?;
    validate_key("part", part)?;
    if !root.join(DB_FILE).exists() {
        return Ok(None);
    }
    let db = open_readonly(root)?;
    if !table_exists(&db)? {
        return Ok(None);
    }
    let row: Option<(i64, i64, String, Option<String>, String)> = db
        .query_row(
            "SELECT slot, attempt, task_id, file_id, state
             FROM tts_async_tasks
             WHERE job = ?1 AND part = ?2",
            params![job, part],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let Some((slot, attempt, task_id, file_id, state_raw)) = row else {
        return Ok(None);
    };
    ensure!(valid_id(&task_id), "Corrupted async task_id");
    if let Some(fid) = &file_id {
        ensure!(valid_id(fid), "Corrupted async file_id");
    }
    let state = RecordState::from_db(&state_raw)?;
    Ok(Some(TaskRecord {
        slot,
        attempt,
        task_id,
        file_id,
        state,
    }))
}

pub(super) fn adopt_attempt(
    root: &Path,
    job: &str,
    part: &str,
    slot: i64,
    prev_attempt: i64,
    next_attempt: i64,
) -> anyhow::Result<()> {
    validate_key("job", job)?;
    validate_key("part", part)?;
    validate_non_negative("slot", slot)?;
    validate_non_negative("attempt", next_attempt)?;
    ensure!(next_attempt > prev_attempt, "Attempt must increase");

    let mut db = open_writable(root, true)?;
    ensure_schema(&mut db)?;
    let now = now_ms();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let updated = tx.execute(
        "UPDATE tts_async_tasks
         SET attempt = ?1, updated_at_ms = ?2
         WHERE job = ?3 AND part = ?4 AND slot = ?5
           AND attempt = ?6 AND state IN ('created', 'ready')",
        params![next_attempt, now, job, part, slot, prev_attempt],
    )?;
    ensure!(updated == 1, "Async task changed during attempt adoption");
    tx.commit()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn persist_created(
    root: &Path,
    job: &str,
    part: &str,
    slot: i64,
    attempt: i64,
    model: &str,
    task_id: &str,
    file_id: Option<&str>,
    replace_terminal_attempt: Option<i64>,
) -> anyhow::Result<()> {
    validate_key("job", job)?;
    validate_key("part", part)?;
    validate_non_negative("slot", slot)?;
    validate_non_negative("attempt", attempt)?;
    ensure!(valid_id(model), "Invalid async task model");
    ensure!(valid_id(task_id), "Invalid async task_id");
    if let Some(fid) = file_id {
        ensure!(valid_id(fid), "Invalid async file_id");
    }

    let mut db = open_writable(root, true)?;
    ensure_schema(&mut db)?;
    let now = now_ms();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(prev_terminal) = replace_terminal_attempt {
        let deleted = tx.execute(
            "DELETE FROM tts_async_tasks
             WHERE job = ?1 AND part = ?2 AND state = 'terminal' AND attempt = ?3",
            params![job, part, prev_terminal],
        )?;
        ensure!(
            deleted == 1,
            "Terminal async task changed before replacement"
        );
    }
    tx.execute(
        "INSERT INTO tts_async_tasks(
             job, part, slot, attempt, provider, model, task_id, file_id,
             state, created_at_ms, updated_at_ms
         ) VALUES (?1, ?2, ?3, ?4, 'minimax', ?5, ?6, ?7, 'created', ?8, ?8)",
        params![job, part, slot, attempt, model, task_id, file_id, now],
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn mark_ready(
    root: &Path,
    job: &str,
    part: &str,
    attempt: i64,
    task_id: &str,
    file_id: &str,
) -> anyhow::Result<()> {
    validate_key("job", job)?;
    validate_key("part", part)?;
    validate_non_negative("attempt", attempt)?;
    ensure!(valid_id(task_id), "Invalid async task_id");
    ensure!(valid_id(file_id), "Invalid async file_id");

    let mut db = open_writable(root, true)?;
    ensure_schema(&mut db)?;
    let now = now_ms();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let updated = tx.execute(
        "UPDATE tts_async_tasks
         SET file_id = ?1, state = 'ready', updated_at_ms = ?2
         WHERE job = ?3 AND part = ?4 AND attempt = ?5
           AND task_id = ?6 AND state IN ('created', 'ready')",
        params![file_id, now, job, part, attempt, task_id],
    )?;
    ensure!(updated == 1, "Async task missing when marking ready");
    tx.commit()?;
    Ok(())
}

pub(super) fn mark_terminal(
    root: &Path,
    job: &str,
    part: &str,
    attempt: i64,
    task_id: &str,
) -> anyhow::Result<()> {
    validate_key("job", job)?;
    validate_key("part", part)?;
    validate_non_negative("attempt", attempt)?;
    ensure!(valid_id(task_id), "Invalid async task_id");

    let mut db = open_writable(root, false)?;
    if !table_exists(&db)? {
        return Ok(());
    }
    let now = now_ms();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE tts_async_tasks
         SET state = 'terminal', updated_at_ms = ?1
         WHERE job = ?2 AND part = ?3 AND attempt = ?4 AND task_id = ?5",
        params![now, job, part, attempt, task_id],
    )?;
    tx.commit()?;
    Ok(())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}
