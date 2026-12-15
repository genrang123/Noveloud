use crate::{History, schema};
use anyhow::{Result, ensure};
use rusqlite::{Connection, params, types::Value as SqlValue};
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Debug, Serialize)]
pub struct Run {
    pub job_id: String,
    pub production_id: Option<String>,
    pub project_id: Option<String>,
    pub project_title: Option<String>,
    pub run_number: Option<i64>,
    pub volume_id: Option<i64>,
    pub chapter_id: Option<i64>,
    pub target_language: Option<String>,
    pub mode: String,
    pub rerun: bool,
    pub phase: String,
    pub started_at: String,
    pub session_id: String,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub response_mode: Option<String>,
    pub streaming: Option<bool>,
}
impl Run {
    /// Caller supplies the UTC timestamp and a stable per-process session ID.
    pub fn new(
        job_id: impl Into<String>,
        phase: impl Into<String>,
        mode: impl Into<String>,
        started_at: impl Into<String>,
        session_id: impl Into<String>,
    ) -> Self {
        Self {
            job_id: job_id.into(),
            phase: phase.into(),
            mode: mode.into(),
            started_at: started_at.into(),
            session_id: session_id.into(),
            production_id: None,
            project_id: None,
            project_title: None,
            run_number: None,
            volume_id: None,
            chapter_id: None,
            target_language: None,
            rerun: false,
            model: None,
            reasoning_effort: None,
            response_mode: None,
            streaming: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Attempt {
    pub kind: String,
    pub input: Option<i64>,
    pub output: Option<i64>,
    pub request_id: Option<String>,
    pub job_id: Option<String>,
    pub phase: Option<String>,
    pub chapter: Option<i64>,
    pub unit: Option<i64>,
    pub model: Option<String>,
    pub host: Option<String>,
    pub operation: Option<String>,
    pub reasoning_tokens: Option<i64>,
    pub cached_tokens: Option<i64>,
    pub timings: Option<serde_json::Value>,
    pub sent: bool,
    pub volume_id: Option<i64>,
    pub chapter_title: Option<String>,
    pub status: Option<String>,
    pub started_at: Option<String>,
    pub http_status: Option<i64>,
    pub batch_index: Option<i64>,
    pub batch_count: Option<i64>,
    pub connection_attempt: Option<i64>,
    pub instruction_chars: Option<i64>,
    pub payload_chars: Option<i64>,
    pub schema_chars: Option<i64>,
    pub payload_sizes: Option<serde_json::Value>,
    pub failure_code: Option<String>,
}
impl Attempt {
    pub fn new(kind: impl Into<String>, input: Option<i64>, output: Option<i64>) -> Self {
        Self {
            kind: kind.into(),
            input,
            output,
            sent: true,
            request_id: None,
            job_id: None,
            phase: None,
            chapter: None,
            unit: None,
            model: None,
            host: None,
            operation: None,
            reasoning_tokens: None,
            cached_tokens: None,
            timings: None,
            volume_id: None,
            chapter_title: None,
            status: None,
            started_at: None,
            http_status: None,
            batch_index: None,
            batch_count: None,
            connection_attempt: None,
            instruction_chars: None,
            payload_chars: None,
            schema_chars: None,
            payload_sizes: None,
            failure_code: None,
        }
    }
}

/// Capability for a newly created, isolated synthetic library. There is deliberately no
/// constructor which opens an existing library for writes, and no production opt-out flag.
pub struct SyntheticHistory {
    db: Connection,
    path: PathBuf,
}
impl SyntheticHistory {
    /// `root` must not exist. Its ancestors must be real directories, not links/junctions.
    pub fn create(root: &Path) -> Result<Self> {
        let root = std::path::absolute(root)?;
        ensure!(
            !root.try_exists()?,
            "Synthetic library must be a new directory"
        );
        for ancestor in root.parent().into_iter().flat_map(Path::ancestors) {
            reject_link(ancestor)?;
        }
        fs::create_dir(&root)?;
        let path = root.join("token-usage.db");
        fs::File::create_new(&path)?;
        let db = Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(Duration::from_millis(5000))?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL; PRAGMA trusted_schema=OFF;",
        )?;
        schema::create(&db)?;
        Ok(Self { db, path })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn reader(&self, session: impl Into<String>) -> Result<History> {
        History::open_read_only(&self.path, session)
    }
    pub fn start_run(&mut self, run: &Run) -> Result<()> {
        ensure!(
            !run.job_id.trim().is_empty() && !run.session_id.trim().is_empty(),
            "Empty job/session ID"
        );
        let mut value = serde_json::to_value(run)?;
        value["status"] = serde_json::json!("running");
        insert(&self.db, "usage_runs", &value)
    }
    pub fn begin_phase(&mut self, job: &str, phase: &str, now: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO usage_phases(job_id,phase,status,started_at) VALUES (?,?,'running',?)",
            params![job, phase, now],
        )?;
        Ok(())
    }
    pub fn end_phase(&mut self, job: &str, phase: &str, status: &str, now: &str) -> Result<()> {
        self.db.execute("UPDATE usage_phases SET status=?,finished_at=? WHERE job_id=? AND phase=? AND status='running'",params![status,now,job,phase])?;
        Ok(())
    }
    pub fn finish_run(&mut self, job: &str, status: &str, now: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute(
            "UPDATE usage_phases SET status=?,finished_at=? WHERE job_id=? AND status='running'",
            params![status, now, job],
        )?;
        tx.execute(
            "UPDATE usage_runs SET status=?,finished_at=? WHERE job_id=?",
            params![status, now, job],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn reject(&mut self, job: &str, request_id: &str) -> Result<()> {
        self.db.execute(
            "UPDATE attempts SET status='invalid' WHERE job_id=? AND request_id=? AND status='ok'",
            params![job, request_id],
        )?;
        Ok(())
    }
    /// Atomically insert the attempt and increment library totals. Cache/reasoning are
    /// subsets. Errors are auxiliary metering failures, never permission to resend AI.
    pub fn record(&mut self, attempt: &Attempt) -> Result<()> {
        ensure!(attempt.kind != "legacy", "legacy is reserved");
        for n in [
            attempt.input,
            attempt.output,
            attempt.reasoning_tokens,
            attempt.cached_tokens,
        ]
        .into_iter()
        .flatten()
        {
            ensure!((0..(1_i64 << 53)).contains(&n), "Invalid token count");
        }
        let tx = self.db.transaction()?;
        insert(&tx, "attempts", &serde_json::to_value(attempt)?)?;
        if attempt.sent {
            tx.execute("INSERT INTO totals VALUES (1,?,?,?) ON CONFLICT(id) DO UPDATE SET
                input=input+excluded.input,output=output+excluded.output,missing=missing+excluded.missing",
                params![attempt.input.unwrap_or(0),attempt.output.unwrap_or(0),attempt.input.is_none() || attempt.output.is_none()])?;
        }
        tx.commit()?;
        Ok(())
    }
}
fn insert(db: &Connection, table: &str, value: &serde_json::Value) -> Result<()> {
    let fields = value.as_object().expect("typed record");
    let mut values = Vec::new();
    for value in fields.values() {
        values.push(match value {
            serde_json::Value::Null => SqlValue::Null,
            serde_json::Value::Bool(b) => SqlValue::Integer(i64::from(*b)),
            serde_json::Value::Number(n) => SqlValue::Integer(
                n.as_i64()
                    .ok_or_else(|| anyhow::anyhow!("Invalid integer"))?,
            ),
            serde_json::Value::String(s) => SqlValue::Text(s.clone()),
            v => SqlValue::Text(serde_json::to_string(v)?),
        });
    }
    let names = fields.keys().cloned().collect::<Vec<_>>().join(",");
    let placeholders = vec!["?"; fields.len()].join(",");
    db.execute(
        &format!("INSERT INTO {table}({names}) VALUES ({placeholders})"),
        rusqlite::params_from_iter(values),
    )?;
    Ok(())
}
fn reject_link(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && !meta.is_symlink(),
        "Synthetic library ancestor must be a real directory"
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "Synthetic library ancestor is a reparse point"
        );
    }
    Ok(())
}
