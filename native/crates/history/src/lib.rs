//! Python-compatible auxiliary token history. Never use this database to decide retries.
//! See the crate README for the API and the synthetic-only write boundary.
pub mod credentials;
pub mod endpoint;
mod schema;
mod writer;
pub use writer::{Attempt, Run, SyntheticHistory};

use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Params, types::ValueRef};
use serde_json::{Map, Value, json};
use std::{path::Path, time::Duration};

const METRICS: &str = "
 COUNT(a.kind) FILTER (WHERE a.sent IS NOT 0) AS requests,
 COUNT(a.kind) FILTER (WHERE a.sent=0) AS unsent,
 COUNT(a.kind) FILTER (WHERE a.sent IS NOT 0 AND (a.input IS NULL OR a.output IS NULL)) AS missing,
 COALESCE(SUM(a.input) FILTER (WHERE a.sent IS NOT 0),0) AS incoming,
 COALESCE(SUM(a.output) FILTER (WHERE a.sent IS NOT 0),0) AS outgoing,
 SUM(a.reasoning_tokens) FILTER (WHERE a.sent IS NOT 0) AS reasoning_tokens,
 SUM(a.cached_tokens) FILTER (WHERE a.sent IS NOT 0) AS cached_tokens,
 COUNT(a.reasoning_tokens) FILTER (WHERE a.sent IS NOT 0) AS reasoning_reported,
 COUNT(a.cached_tokens) FILTER (WHERE a.sent IS NOT 0) AS cached_reported";
const PRODUCTIONS: &str = "SELECT COALESCE(production_id,job_id) AS id, MIN(seq) AS first_job,
 MAX(seq) AS last_job,COUNT(*) AS job_count,
 CASE WHEN COUNT(finished_at)=COUNT(*) THEN
 CAST(ROUND(SUM((julianday(finished_at)-julianday(started_at))*86400000)) AS INTEGER) END AS duration_ms
 FROM h_usage_runs WHERE mode <> 'probe' ";
fn production_rows() -> String {
    format!("SELECT p.id AS job_id,p.id AS production_id,p.job_count,p.duration_ms,
 r.project_id,r.project_title,r.run_number,r.volume_id,r.chapter_id,r.target_language,r.mode,r.rerun,
 r.phase,r.started_at,r.model,r.reasoning_effort,r.response_mode,r.streaming,
 last.status,last.finished_at,last.session_id,{METRICS}
 FROM page p JOIN h_usage_runs r ON r.seq=p.first_job JOIN h_usage_runs last ON last.seq=p.last_job
 JOIN h_usage_runs m ON COALESCE(m.production_id,m.job_id)=p.id
 LEFT JOIN h_attempts a ON a.job_id=m.job_id GROUP BY p.id ORDER BY p.last_job DESC")
}

const ATTEMPT_JSON_FIELDS: [&str; 2] = ["timings", "payload_sizes"];

struct AttemptPage {
    failures_only: bool,
    offset: usize,
    limit: usize,
}

pub struct History {
    db: Connection,
    session: String,
}

impl History {
    /// Missing paths produce empty history without creating files. Existing files are read-only.
    /// The caller owns the live session ID; old running jobs display as interrupted.
    pub fn open_read_only(path: &Path, session: impl Into<String>) -> Result<Self> {
        let db = if path.try_exists()? {
            require_closed_rollback_database(path)?;
            Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?
        } else {
            Connection::open_in_memory()?
        };
        db.busy_timeout(Duration::from_millis(5000))?;
        schema::views(&db)?;
        db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")?;
        Ok(Self {
            db,
            session: session.into(),
        })
    }

    pub fn totals(&self) -> Result<Value> {
        Ok(query(
            &self.db,
            "SELECT input AS incoming,output AS outgoing,missing FROM h_totals WHERE id=1",
            [],
        )?
        .pop()
        .unwrap_or(json!({"incoming":0,"outgoing":0,"missing":0})))
    }

    /// The returned JSON matches WebApp list_runs, including unassigned legacy attempts.
    pub fn list_runs(&self, offset: u32, limit: u32, productions: bool) -> Result<Value> {
        ensure!(limit <= 200, "History page limit must be at most 200");
        let tx = self.db.unchecked_transaction()?;
        let (sql, count) = if productions {
            (
                format!(
                    "WITH page AS ({PRODUCTIONS} GROUP BY id ORDER BY last_job DESC LIMIT ? OFFSET ?) {}",
                    production_rows()
                ),
                "SELECT COUNT(DISTINCT COALESCE(production_id,job_id)) FROM h_usage_runs WHERE mode <> 'probe'",
            )
        } else {
            (
                format!(
                    "WITH page AS (SELECT * FROM h_usage_runs ORDER BY seq DESC LIMIT ? OFFSET ?)
                SELECT r.*,{METRICS} FROM page r LEFT JOIN h_attempts a ON a.job_id=r.job_id
                GROUP BY r.job_id ORDER BY r.seq DESC"
                ),
                "SELECT COUNT(*) FROM h_usage_runs",
            )
        };
        let runs = query(&tx, &sql, [limit, offset])?
            .into_iter()
            .map(|v| self.summary(v))
            .collect::<Vec<_>>();
        let total: i64 = tx.query_row(count, [], |r| r.get(0))?;
        let unassigned: i64 = tx.query_row(
            "SELECT COUNT(*) FROM h_attempts WHERE job_id IS NULL",
            [],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(json!({"runs":runs,"total":total,"unassigned":unassigned}))
    }

    pub fn run_detail(&self, id: &str, production: bool) -> Result<Option<Value>> {
        self.detail(id, production, None)
    }

    /// Production detail with a page of attempts and the count before paging.
    /// Filtering does not change any of the summaries.
    pub fn production_page(
        &self,
        id: &str,
        failures_only: bool,
        offset: usize,
        limit: usize,
    ) -> Result<Option<Value>> {
        self.detail(
            id,
            true,
            Some(AttemptPage {
                failures_only,
                offset,
                limit,
            }),
        )
    }

    fn detail(
        &self,
        id: &str,
        production: bool,
        page: Option<AttemptPage>,
    ) -> Result<Option<Value>> {
        let tx = self.db.unchecked_transaction()?;
        let condition = if production {
            "COALESCE(production_id,job_id)=? AND mode <> 'probe'"
        } else {
            "job_id=?"
        };
        let members = format!("WITH members AS (SELECT * FROM h_usage_runs WHERE {condition}) ");
        let jobs: Vec<Value> = query(
            &tx,
            &format!(
                "{members} SELECT m.*,{METRICS} FROM members m
            LEFT JOIN h_attempts a ON a.job_id=m.job_id GROUP BY m.job_id ORDER BY m.seq"
            ),
            [id],
        )?
        .into_iter()
        .map(|v| self.summary(v))
        .collect();
        let Some(first) = jobs.first() else {
            tx.commit()?;
            return Ok(None);
        };
        let run = if production {
            self.summary(query(&tx, &format!("WITH page AS ({PRODUCTIONS} AND COALESCE(production_id,job_id)=? GROUP BY id) {}", production_rows()), [id])?.remove(0))
        } else {
            first.clone()
        };
        let phases: Vec<Value> = query(&tx, &format!("{members}, steps AS (
            SELECT p.phase,MIN(p.seq) AS first_step,MAX(p.seq) AS last_step,
            CAST(ROUND(SUM((julianday(p.finished_at)-julianday(p.started_at))*86400000)) AS INTEGER) AS elapsed
            FROM h_usage_phases p JOIN members m ON m.job_id=p.job_id GROUP BY p.phase)
            SELECT l.job_id,s.phase,f.started_at,l.finished_at,l.status,r.session_id,
            CASE WHEN l.finished_at IS NOT NULL THEN s.elapsed END AS duration_ms,{METRICS}
            FROM steps s JOIN h_usage_phases f ON f.seq=s.first_step JOIN h_usage_phases l ON l.seq=s.last_step
            JOIN members r ON r.job_id=l.job_id CROSS JOIN members m
            LEFT JOIN h_attempts a ON a.job_id=m.job_id AND a.phase=s.phase GROUP BY s.phase ORDER BY s.first_step"), [id])?
            .into_iter().map(|v| self.summary(v)).collect();
        let (mut attempts, count) = read_attempts(&tx, &format!("{members} SELECT job_id,phase,kind,operation,chapter,chapter_title,volume_id,unit,
            batch_index,batch_count,model,status,recorded_at,started_at,sent,input AS incoming,output AS outgoing,
            input+output AS total,reasoning_tokens,cached_tokens,timings,payload_chars,instruction_chars,
            schema_chars,payload_sizes,request_id,http_status,connection_attempt,failure_code
            FROM h_attempts WHERE job_id IN (SELECT job_id FROM members) ORDER BY COALESCE(started_at,recorded_at),seq"), id, page.as_ref())?;
        for a in &mut attempts {
            a["sent"] = json!(a["sent"] != json!(0));
            if let Some(stamp) = a["recorded_at"].as_str() {
                a["recorded_at"] = json!(format!("{}Z", stamp.replace(' ', "T")));
            }
            for field in ATTEMPT_JSON_FIELDS {
                a[field] = match a[field].as_str() {
                    Some(s) => serde_json::from_str(s)?,
                    None => json!({}),
                };
            }
            a["duration_ms"] = a["timings"].get("total").cloned().unwrap_or(Value::Null);
        }
        let mut result = json!({"run":run,"phases":phases,"attempts":attempts});
        if page.is_some() {
            result["attempt_count"] = json!(count);
        }
        if production {
            result["jobs"] = json!(jobs);
        }
        tx.commit()?;
        Ok(Some(result))
    }

    /// Per-operation totals with a separate residual for old unclassified writes.
    pub fn usage_rows(&self) -> Result<Value> {
        let tx = self.db.unchecked_transaction()?;
        let mut rows = query(
            &tx,
            "SELECT kind,COUNT(*) AS requests,COALESCE(SUM(input),0) AS incoming,
            COALESCE(SUM(output),0) AS outgoing,SUM(input IS NULL OR output IS NULL) AS missing
            FROM h_attempts WHERE sent IS NOT 0 GROUP BY kind",
            [],
        )?;
        let totals = tx
            .query_row(
                "SELECT input,output,missing FROM h_totals WHERE id=1",
                [],
                |r| Ok([r.get::<_, i64>(0)?, r.get(1)?, r.get(2)?]),
            )
            .optional()?;
        if let Some(mut rest) = totals {
            for row in &rows {
                for (i, k) in ["incoming", "outgoing", "missing"].iter().enumerate() {
                    rest[i] -= row[k].as_i64().unwrap_or(0);
                }
            }
            if rest != [0, 0, 0] || rows.is_empty() {
                rows.push(json!({"kind":"legacy","requests":null,"incoming":rest[0],"outgoing":rest[1],"missing":rest[2]}));
            }
        }
        rows.sort_by(|a, b| {
            let sum = |v: &Value| {
                i128::from(v["incoming"].as_i64().unwrap_or(0))
                    + i128::from(v["outgoing"].as_i64().unwrap_or(0))
            };
            sum(b)
                .cmp(&sum(a))
                .then_with(|| a["kind"].as_str().cmp(&b["kind"].as_str()))
        });
        tx.commit()?;
        Ok(json!(rows))
    }

    fn summary(&self, mut value: Value) -> Value {
        let row = value.as_object_mut().expect("SQL object");
        let incoming = row["incoming"].as_i64().unwrap_or(0);
        let outgoing = row["outgoing"].as_i64().unwrap_or(0);
        row.insert("total".into(), json!(incoming + outgoing));
        let session = row.remove("session_id");
        if session.as_ref().and_then(Value::as_str) != Some(&self.session)
            && row["status"] == "running"
        {
            row.insert("status".into(), json!("interrupted"));
        }
        if row.contains_key("rerun") {
            let rerun = row["rerun"].as_i64().is_some_and(|n| n != 0);
            row.insert("rerun".into(), json!(rerun));
        }
        if let Some(n) = row.get("streaming").and_then(Value::as_i64) {
            row.insert("streaming".into(), json!(n != 0));
        }
        value
    }
}

// Read-only SQLite can still need WAL shared-memory writes. Require callers to
// supply a closed rollback-journal snapshot rather than opening that branch here.
fn require_closed_rollback_database(path: &Path) -> Result<()> {
    use std::io::Read;
    let mut header = [0_u8; 20];
    let mut file = std::fs::File::open(path)?;
    if file.read(&mut header)? == header.len() {
        ensure!(
            header[18] != 2 && header[19] != 2,
            "WAL history requires a consistent isolated rollback-journal snapshot"
        );
    }
    for suffix in ["-wal", "-journal"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        ensure!(
            !Path::new(&sidecar).try_exists()?,
            "History with a journal requires a consistent isolated snapshot"
        );
    }
    Ok(())
}

fn query(db: &Connection, sql: &str, params: impl Params) -> Result<Vec<Value>> {
    let mut stmt = db.prepare(sql)?;
    let names = stmt
        .column_names()
        .map(|s| s.to_string())
        .collect::<Vec<_>>();
    Ok(stmt
        .query_map(params, |row| json_row(row, &names))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

fn json_row(row: &rusqlite::Row<'_>, names: &[String]) -> rusqlite::Result<Value> {
    let mut out = Map::new();
    for (i, n) in names.iter().enumerate() {
        let v = match row.get_ref(i)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(v) => json!(v),
            ValueRef::Real(v) => json!(v),
            ValueRef::Text(v) => json!(String::from_utf8_lossy(v)),
            ValueRef::Blob(_) => {
                return Err(rusqlite::Error::InvalidColumnType(
                    i,
                    n.clone(),
                    rusqlite::types::Type::Blob,
                ));
            }
        };
        out.insert(n.clone(), v);
    }
    Ok(Value::Object(out))
}

fn read_attempts(
    db: &Connection,
    sql: &str,
    id: &str,
    page: Option<&AttemptPage>,
) -> Result<(Vec<Value>, usize)> {
    let mut stmt = db.prepare(sql)?;
    let names: Vec<_> = stmt.column_names().map(str::to_owned).collect();
    let status = stmt.column_index("status")?;
    let failures_only = page.is_some_and(|p| p.failures_only);
    let mut rows = stmt.query([id])?;
    let mut attempts = Vec::new();
    let mut count = 0;
    while let Some(row) = rows.next()? {
        // Only a literal "ok" is successful. Legacy NULLs count as failures.
        let matches = !failures_only || row.get_ref(status)? != ValueRef::Text(b"ok");
        if matches && page.is_none_or(|p| count >= p.offset && attempts.len() < p.limit) {
            attempts.push(json_row(row, &names)?);
        } else {
            validate_skipped_attempt(row, &names)?;
        }
        count += usize::from(matches);
    }
    Ok((attempts, count))
}

// Preserve full-detail errors without allocating a JSON object for every attempt.
fn validate_skipped_attempt(row: &rusqlite::Row<'_>, names: &[String]) -> Result<()> {
    for (i, name) in names.iter().enumerate() {
        match row.get_ref(i)? {
            ValueRef::Blob(_) => {
                return Err(rusqlite::Error::InvalidColumnType(
                    i,
                    name.clone(),
                    rusqlite::types::Type::Blob,
                )
                .into());
            }
            ValueRef::Text(bytes) if ATTEMPT_JSON_FIELDS.contains(&name.as_str()) => {
                serde_json::from_str::<Value>(&String::from_utf8_lossy(bytes))?;
            }
            _ => {}
        }
    }
    Ok(())
}
