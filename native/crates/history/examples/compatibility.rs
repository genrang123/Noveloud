//! Creates a NEW synthetic library and prints the Python-compatible read API snapshot.
//! Intended for an offline cross-language fixture comparison, never an existing library.
use anyhow::{Context, Result};
use reader_history::{Attempt, Run, SyntheticHistory};
use serde_json::json;
use std::path::PathBuf;

fn main() -> Result<()> {
    let root = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .context("Pass a new synthetic library path")?,
    );
    let mut writer = SyntheticHistory::create(&root)?;
    for (index, status) in ["uncertain", "completed"].into_iter().enumerate() {
        let job = format!("job-{index}");
        let mut run = Run::new(
            &job,
            "translate",
            "continue",
            "2026-02-01T00:00:00Z",
            "fixture-session",
        );
        run.production_id = Some("production".into());
        writer.start_run(&run)?;
        writer.begin_phase(&job, "translate", "2026-02-01T00:00:00Z")?;
        let mut attempt = Attempt::new("script_translation", Some(12), Some(4));
        attempt.job_id = Some(job.clone());
        attempt.phase = Some("translate".into());
        attempt.cached_tokens = Some(2);
        attempt.reasoning_tokens = Some(1);
        writer.record(&attempt)?;
        if index == 0 {
            attempt.input = None;
            attempt.output = None;
            attempt.cached_tokens = None;
            attempt.reasoning_tokens = None;
            writer.record(&attempt)?;
            attempt.sent = false;
            writer.record(&attempt)?;
        }
        writer.finish_run(&job, status, "2026-02-01T00:00:01Z")?;
    }
    let reader = writer.reader("fixture-session")?;
    println!(
        "{}",
        json!({
            "page": reader.list_runs(0, 50, true)?,
            "detail": reader.run_detail("production", true)?,
            "jobs": reader.list_runs(0, 50, false)?,
            "totals": reader.totals()?,
            "operations": reader.usage_rows()?,
        })
    );
    Ok(())
}
