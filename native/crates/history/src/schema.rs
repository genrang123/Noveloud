use anyhow::{Result, ensure};
use rusqlite::Connection;

pub(crate) const ATTEMPTS: &[(&str, &str)] = &[
    ("kind", "TEXT NOT NULL"),
    ("recorded_at", "TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP"),
    ("input", "INTEGER"),
    ("output", "INTEGER"),
    ("request_id", "TEXT"),
    ("chapter", "INTEGER"),
    ("unit", "INTEGER"),
    ("model", "TEXT"),
    ("host", "TEXT"),
    ("operation", "TEXT"),
    ("reasoning_tokens", "INTEGER"),
    ("cached_tokens", "INTEGER"),
    ("timings", "TEXT"),
    ("sent", "INTEGER"),
    ("job_id", "TEXT"),
    ("phase", "TEXT"),
    ("volume_id", "INTEGER"),
    ("chapter_title", "TEXT"),
    ("status", "TEXT"),
    ("started_at", "TEXT"),
    ("http_status", "INTEGER"),
    ("batch_index", "INTEGER"),
    ("batch_count", "INTEGER"),
    ("connection_attempt", "INTEGER"),
    ("instruction_chars", "INTEGER"),
    ("payload_chars", "INTEGER"),
    ("schema_chars", "INTEGER"),
    ("payload_sizes", "TEXT"),
    ("failure_code", "TEXT"),
];
pub(crate) const RUNS: &[(&str, &str)] = &[
    ("job_id", "TEXT PRIMARY KEY"),
    ("project_id", "TEXT"),
    ("project_title", "TEXT"),
    ("run_number", "INTEGER"),
    ("volume_id", "INTEGER"),
    ("chapter_id", "INTEGER"),
    ("target_language", "TEXT"),
    ("mode", "TEXT NOT NULL"),
    ("rerun", "INTEGER NOT NULL"),
    ("phase", "TEXT NOT NULL"),
    ("status", "TEXT NOT NULL"),
    ("started_at", "TEXT NOT NULL"),
    ("finished_at", "TEXT"),
    ("model", "TEXT"),
    ("reasoning_effort", "TEXT"),
    ("response_mode", "TEXT"),
    ("streaming", "INTEGER"),
    ("session_id", "TEXT NOT NULL"),
    ("production_id", "TEXT"),
];
pub(crate) const PHASES: &[(&str, &str)] = &[
    ("job_id", "TEXT NOT NULL"),
    ("phase", "TEXT NOT NULL"),
    ("status", "TEXT NOT NULL"),
    ("started_at", "TEXT NOT NULL"),
    ("finished_at", "TEXT"),
];

pub(crate) fn create(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE totals(id INTEGER PRIMARY KEY,input INTEGER NOT NULL,output INTEGER NOT NULL,missing INTEGER NOT NULL);")?;
    for (name, fields) in [
        ("attempts", ATTEMPTS),
        ("usage_runs", RUNS),
        ("usage_phases", PHASES),
    ] {
        let mut defs: Vec<String> = fields.iter().map(|(n, t)| format!("{n} {t}")).collect();
        if name == "usage_phases" {
            defs.push("PRIMARY KEY(job_id,phase)".into());
        }
        db.execute_batch(&format!("CREATE TABLE {name}({})", defs.join(",")))?;
    }
    db.execute_batch(
        "CREATE INDEX attempts_by_job ON attempts(job_id,phase);
        CREATE INDEX usage_by_production ON usage_runs(COALESCE(production_id,job_id));",
    )?;
    Ok(())
}

/// Optional historical columns are projected to NULL in TEMP views; main is never migrated.
pub(crate) fn views(db: &Connection) -> Result<()> {
    for (table, fields) in [
        ("attempts", ATTEMPTS),
        ("usage_runs", RUNS),
        ("usage_phases", PHASES),
        (
            "totals",
            &[
                ("id", "INTEGER"),
                ("input", "INTEGER"),
                ("output", "INTEGER"),
                ("missing", "INTEGER"),
            ][..],
        ),
    ] {
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
            [table],
            |r| r.get(0),
        )?;
        let cols = db
            .prepare(&format!("PRAGMA main.table_info({table})"))?
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if exists {
            let required: &[&str] = match table {
                "attempts" => &["kind", "recorded_at", "input", "output"],
                "usage_runs" => &[
                    "job_id",
                    "mode",
                    "phase",
                    "status",
                    "started_at",
                    "session_id",
                ],
                "usage_phases" => &["job_id", "phase", "status", "started_at"],
                _ => &["id", "input", "output", "missing"],
            };
            ensure!(
                required.iter().all(|c| cols.iter().any(|s| s == c)),
                "Unsupported history schema"
            );
        }
        let mut projection = vec![if exists {
            "rowid AS seq".into()
        } else {
            "NULL AS seq".into()
        }];
        projection.extend(fields.iter().map(|(n, _)| {
            if cols.iter().any(|c| c == n) {
                n.to_string()
            } else {
                format!("NULL AS {n}")
            }
        }));
        let from = if exists {
            format!(" FROM main.{table}")
        } else {
            " WHERE 0".into()
        };
        db.execute_batch(&format!(
            "CREATE TEMP VIEW h_{table} AS SELECT {}{from}",
            projection.join(",")
        ))?;
    }
    Ok(())
}
