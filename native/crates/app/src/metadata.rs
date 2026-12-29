//! MCP metadata and live job controls. Keep the field lists narrow even when the DB grows.
use super::{Arc, Book, jobs::Control};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::{Mutex, RwLock, atomic::Ordering},
};

const RUN: &str = "job_id production_id project_id project_title run_number volume_id chapter_id target_language mode rerun phase status started_at finished_at duration_ms model reasoning_effort job_count requests unsent missing incoming outgoing total reasoning_tokens cached_tokens cached_reported reasoning_reported";
const ATTEMPT: &str = "phase kind operation chapter volume_id batch_index batch_count unit failure_code sent http_status connection_attempt status incoming outgoing reasoning_tokens cached_tokens duration_ms";

/// Shared live-job state. Mutations that match a project/run/job_id happen under
/// this one lock so an MCP control cannot race a newly started or finished job.
#[derive(Clone)]
pub struct JobStatus {
    value: Value,
    control: Option<Arc<Control>>,
    paused: bool,
}
pub type SharedJob = Arc<Mutex<JobStatus>>;

impl JobStatus {
    pub fn idle() -> Self {
        Self {
            value: json!({"state": "idle"}),
            control: None,
            paused: false,
        }
    }
    pub fn start(
        project_id: usize,
        run_number: i64,
        job_id: String,
        interruptible: bool,
        control: Arc<Control>,
        phase: Option<&str>,
        production_id: Option<&str>,
    ) -> Self {
        let mut value = json!({
            "project_id": project_id,
            "run_number": run_number,
            "job_id": job_id,
            "state": "running",
            "interruptible": interruptible,
            "progress": 0.0,
        });
        if let Some(phase) = phase {
            value["phase"] = json!(phase);
        }
        if let Some(production_id) = production_id {
            value["production_id"] = json!(production_id);
        }
        Self {
            value,
            control: Some(control),
            paused: false,
        }
    }
    pub fn state(&self) -> &str {
        self.value["state"].as_str().unwrap_or("idle")
    }
    pub fn active(&self) -> bool {
        matches!(self.state(), "running" | "pause_requested" | "cancelling")
    }
    pub fn interruptible(&self) -> bool {
        self.value["interruptible"].as_bool().unwrap_or(false)
    }
    pub fn set_progress(&mut self, progress: f32) {
        self.value["progress"] = json!(progress);
    }
    pub fn set_state(&mut self, state: &str) {
        self.value["state"] = json!(state);
    }
    pub fn set_paused(&mut self, paused: bool) -> Result<()> {
        ensure!(
            matches!(self.state(), "running" | "pause_requested"),
            "Job is not running"
        );
        ensure!(self.interruptible(), "This job cannot be paused");
        let control = self.control.as_ref().context("No live job")?;
        control.pause.store(paused, Ordering::Release);
        self.paused = paused;
        self.value["state"] = json!(if paused { "pause_requested" } else { "running" });
        Ok(())
    }
    /// Pause only the exact live project/run/job_id. Repeating pause on the same
    /// paused job returns the current sanitized job without starting anything.
    pub fn pause(&mut self, project_id: usize, run_number: i64, job_id: &str) -> Result<Value> {
        self.match_live(project_id, run_number, job_id)?;
        ensure!(self.interruptible(), "This job cannot be paused");
        ensure!(
            matches!(self.state(), "running" | "pause_requested"),
            "Job is not running"
        );
        self.set_paused(true)?;
        Ok(self.public())
    }
    /// Resume the same paused live job. Never creates or restarts a job.
    pub fn resume(&mut self, project_id: usize, run_number: i64, job_id: &str) -> Result<Value> {
        self.match_live(project_id, run_number, job_id)?;
        ensure!(self.interruptible(), "This job cannot be resumed");
        ensure!(
            self.paused && self.state() == "pause_requested",
            "Job is not paused"
        );
        self.set_paused(false)?;
        Ok(self.public())
    }
    fn match_live(&self, project_id: usize, run_number: i64, job_id: &str) -> Result<()> {
        ensure!(self.active(), "No live job");
        ensure!(
            self.value["project_id"].as_u64() == Some(project_id as u64),
            "No live job for this project"
        );
        ensure!(
            self.value["run_number"].as_i64() == Some(run_number),
            "Version changed"
        );
        ensure!(self.value["job_id"].as_str() == Some(job_id), "Job changed");
        Ok(())
    }
    pub fn finish(&mut self, state: &str, duration_ms: Option<u64>, full_progress: bool) {
        if let Some(duration_ms) = duration_ms {
            self.value["duration_ms"] = json!(duration_ms);
        }
        if full_progress {
            self.value["progress"] = json!(1.0);
        }
        self.value["state"] = json!(state);
        self.paused = false;
        if let Some(control) = self.control.take() {
            control.pause.store(false, Ordering::Release);
        }
    }
    pub fn public(&self) -> Value {
        let state = self.state();
        let status = match state {
            "done" => "completed",
            "pause_requested" if self.paused => "paused",
            "pause_requested" => "pausing",
            other => other,
        };
        let mut result = json!({"status": status, "active": self.active(), "paused": self.paused});
        for key in [
            "job_id",
            "production_id",
            "project_id",
            "run_number",
            "phase",
            "progress",
            "duration_ms",
        ] {
            if let Some(value) = self.value.get(key) {
                result[key] = value.clone();
            }
        }
        if state == "failed" {
            result["failure_code"] = json!("studio_task_failed");
        }
        result
    }
    pub fn public_for(&self, project_id: usize) -> Value {
        if self.value["project_id"].as_u64() == Some(project_id as u64) && self.state() != "idle" {
            self.public()
        } else {
            json!({"status": "idle", "active": false, "paused": false})
        }
    }
}

fn provider_digest(workspace: &Path) -> String {
    let mut hash = Sha256::new();
    match fs::read(workspace.join("ai-provider.json")) {
        Ok(bytes) => {
            hash.update(b"present");
            hash.update(bytes);
        }
        Err(_) => hash.update(b"absent"),
    }
    format!("{:x}", hash.finalize())
}

/// Fresh token bound to the selected project/volume/edition/run, scope revision,
/// target language, provider/model settings, consent state and live job.
pub fn scope_token(
    book: &Book,
    project: usize,
    edition: usize,
    volume: i64,
    workspace: &Path,
    selection: (usize, i64, usize),
    job: &Value,
) -> Result<String> {
    let language = book.languages.get(edition).context("Edition changed")?;
    let scope = json!({
        "project_id": (project + 1).to_string(),
        "active_run_number": book.run,
        "volume_id": volume,
        "selected_project": selection.0,
        "selected_volume_id": selection.1,
        "selected_edition": selection.2,
        "edition": edition,
        "target_language": language,
        "scope_revision": book.revision_digest()?,
        "ai": {
            "provider_digest": provider_digest(workspace),
            "model_consent": false,
            "granted": false,
        },
        "job": job.get("job_id").cloned().unwrap_or(Value::Null),
        "job_status": job.get("status").cloned().unwrap_or(json!("idle")),
        "job_active": job.get("active").cloned().unwrap_or(json!(false)),
    });
    Ok(format!(
        "{:x}",
        Sha256::digest(scope.to_string().as_bytes())
    ))
}

/// Validate a `pause_job` / `resume_job` request against the shared job state.
pub fn control_job(
    books: &[Arc<Book>],
    selection: &RwLock<(usize, i64, usize)>,
    job: &SharedJob,
    live: &std::sync::atomic::AtomicBool,
    method: &str,
    args: &Value,
) -> Result<Value> {
    let id = args["project_id"].as_str().context("Missing project ID")?;
    let index = id.parse::<usize>()?.checked_sub(1).context("Invalid ID")?;
    let book = books.get(index).context("Unknown project")?;
    book.validate_active()?;
    let (selected, _, edition) = *selection
        .read()
        .map_err(|_| anyhow::anyhow!("Selection unavailable"))?;
    ensure!(
        selected == index && edition < book.languages.len(),
        "Selection changed"
    );
    let run = args["expected_run_number"]
        .as_i64()
        .context("Missing run number")?;
    ensure!(run == book.run, "Version changed");
    let job_id = args["job_id"].as_str().context("Missing job ID")?;
    let mut state = job.lock().map_err(|_| anyhow::anyhow!("Job unavailable"))?;
    ensure!(live.load(Ordering::Acquire), "MCP session expired");
    match method {
        "pause_job" => state.pause(index + 1, run, job_id),
        "resume_job" => state.resume(index + 1, run, job_id),
        _ => bail!("Unsupported control"),
    }
}
fn public(row: &Value, keys: &str) -> Value {
    let mut result = json!({});
    for name in keys.split_whitespace() {
        if let Some(value) = row.get(name)
            && !value.is_object()
            && !value.is_array()
        {
            if value.as_str().is_some_and(|s| {
                s.contains(":\\")
                    || s.contains(":/")
                    || s.starts_with(['/', '\\'])
                    || s.contains(['\r', '\n'])
            }) {
                continue;
            }
            result[name] = value.clone();
        }
    }
    result
}
fn usage(folder: &Path, method: &str, args: &Value, skip: usize, take: usize) -> Result<Value> {
    let Some(snapshot) = reader_storage::token_snapshot(folder)? else {
        ensure!(method == "list_productions", "No history");
        return Ok(json!({"productions":[],"total":0,"unassigned":0}));
    };
    let history = reader_history::History::open_read_only(
        &snapshot.path().join("token-usage.db"),
        "native-viewer",
    )?;
    if method == "list_productions" {
        let data = history.list_runs(skip.try_into()?, take.try_into()?, true)?;
        let rows: Vec<_> = data["runs"]
            .as_array()
            .context("Missing runs")?
            .iter()
            .map(|row| public(row, RUN))
            .collect();
        return Ok(
            json!({"productions":rows,"total":data["total"],"unassigned":data["unassigned"]}),
        );
    }
    let id = args["production_id"]
        .as_str()
        .context("Missing production")?;
    let data = history
        .production_page(id, args["failures_only"] == true, skip, take)?
        .context("Unknown production")?;
    let count = &data["attempt_count"];
    let attempts: Vec<_> = data["attempts"]
        .as_array()
        .context("Missing attempts")?
        .iter()
        .map(|row| public(row, ATTEMPT))
        .collect();
    let phases: Vec<_> = data["phases"]
        .as_array()
        .context("Missing phases")?
        .iter()
        .map(|row| public(row, RUN))
        .collect();
    Ok(
        json!({"production":public(&data["run"],RUN),"phases":phases,"attempt_count":count,"attempts":attempts}),
    )
}

/// The text grant is bound to one book and edition at activation, never the next selection.
pub fn chapter_page(book: &Book, project: usize, edition: usize, args: &Value) -> Result<Value> {
    ensure!(
        args["project_id"].as_str() == Some((project + 1).to_string().as_str())
            && args["expected_run_number"] == book.run,
        "Scope changed"
    );
    let language = book.languages.get(edition).context("Unknown edition")?;
    ensure!(
        args["language"].as_str() == Some(language.as_str()),
        "Edition changed"
    );
    let chapter = book
        .chapters
        .iter()
        .find(|c| args["chapter_id"] == c.id)
        .context("Unknown chapter")?;
    let offset = usize::try_from(args["offset"].as_u64().unwrap_or_default())?;
    let limit = args["limit"].as_u64().unwrap_or(10).clamp(1, 10) as usize;
    book.validate_active()?;
    let (rows, _) = book.read_parts(chapter.id, language)?;
    let mut h = Sha256::new();
    h.update(super::renders::key(
        &book.cache_id(chapter.id),
        language,
        &rows,
    ));
    for row in &rows {
        h.update([row.edited as u8, row.translation.is_some() as u8]);
        h.update(row.speaker.as_bytes());
        h.update([0]);
        h.update(row.segment_type.as_bytes());
        h.update([0]);
    }
    let revision = format!("{:x}", h.finalize());
    ensure!(
        (offset == 0 && args["reader_revision"].is_null()) || args["reader_revision"] == revision,
        "Reader revision changed"
    );
    let original =
        language == "original" || chapter.source_language.split('-').next() == Some(language);
    let page:Vec<_>=rows.iter().enumerate().skip(offset).take(limit).map(|(i,r)|{
        let status=if r.stale{"stale"}else if original||r.translation.is_some(){"translated"}else{"pending"};
        json!({"ordinal":i+1,"speaker_label":r.speaker,"segment_type":r.segment_type,"source_text":r.source,"translated_text":if original{None}else{r.translation.as_deref()},"translation_status":status,"stale":r.stale,"edited":r.edited,"needs_review":r.stale})
    }).collect();
    book.validate_active()?;
    Ok(
        json!({"chapter_id":chapter.id,"volume_id":chapter.volume,"language":language,"mode":if original{"original"}else{"translation"},"source_language":chapter.source_language,"source_mode":if rows.iter().any(|r|r.id.is_some()){"spans"}else{"raw_source"},"reader_revision":revision,"total_count":rows.len(),"offset":offset,"has_more":offset.saturating_add(page.len())<rows.len(),"rows":page}),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn query(
    folder: &Path,
    workspace: &Path,
    books: &[Arc<Book>],
    job: &SharedJob,
    selection: &RwLock<(usize, i64, usize)>,
    mut session_live: impl FnMut() -> bool,
    controls: bool,
    method: &str,
    args: Value,
) -> Result<Value> {
    let skip = args["offset"].as_u64().unwrap_or(0) as usize;
    let take = args["limit"].as_u64().unwrap_or(20).min(50) as usize;
    if matches!(method, "list_productions" | "get_production") {
        return usage(folder, method, &args, skip, take);
    }
    let (selected, selected_volume, edition) = *selection
        .read()
        .map_err(|_| anyhow::anyhow!("Selection unavailable"))?;
    let state = job
        .lock()
        .map_err(|_| anyhow::anyhow!("Job unavailable"))?
        .clone();
    if method == "list_projects" {
        let mut projects = vec![];
        for (i, b) in books.iter().enumerate().skip(skip).take(take) {
            // A blocking callback can outlive the bridge that accepted it.
            ensure!(session_live(), "MCP session expired");
            b.validate_active()?;
            let current = state.public_for(i + 1);
            let count = b
                .chapters
                .iter()
                .map(|c| c.volume)
                .collect::<std::collections::BTreeSet<_>>()
                .len();
            projects.push(json!({"id":(i+1).to_string(),"title":b.title,"active_run_number":b.run,"target_language":b.languages.get(if i==selected{edition}else{0}),"volumes_count":count,"included_chapters":b.chapters.len(),"current_audio_chapters":null,"job_status":current["status"],"job_active":current["active"]}));
        }
        return Ok(json!({"projects":projects,"total":books.len()}));
    }
    let id = args["project_id"].as_str().context("Missing project ID")?;
    let index = id.parse::<usize>()?.checked_sub(1).context("Invalid ID")?;
    let b = books.get(index).context("Unknown project")?;
    b.validate_active()?;
    let current = state.public_for(index + 1);
    if method == "get_job" {
        if let Some(run) = args["expected_run_number"].as_i64() {
            ensure!(run == b.run, "Version changed");
        }
        return Ok(json!({"project_id":id,"active_run_number":b.run,"job":current}));
    }
    ensure!(method == "get_project", "Unsupported tool");
    let volume = args["volume_id"].as_i64().unwrap_or(if index == selected {
        selected_volume
    } else {
        0
    });
    let mut volumes = BTreeMap::new();
    for c in &b.chapters {
        let entry=volumes.entry(c.volume).or_insert_with(||json!({"id":c.volume,"title":c.volume_title,"source_language":c.source_language,"included_count":0}));
        entry["included_count"] = json!(entry["included_count"].as_u64().unwrap_or_default() + 1);
    }
    ensure!(
        volume == 0 || volumes.contains_key(&volume),
        "Unknown volume"
    );
    let list = b
        .chapters
        .iter()
        .enumerate()
        .filter(|(_, c)| volume == 0 || c.volume == volume);
    let count = list.clone().count();
    let chapters:Vec<_>=list.skip(skip).take(take).map(|(i,c)|json!({"id":c.id,"index":i+1,"volume_id":c.volume,"title":c.title,"included":true})).collect();
    let edition_index = if selected == index { edition } else { 0 };
    let mut result = json!({"id":id,"title":b.title,"active_run_number":b.run,"selected_volume_id":volume,"target_language":b.languages.get(edition_index),"source_language":volumes.get(&volume).map(|v| &v["source_language"]),"supports_pipeline":false,"stats":{"included_chapters":count},"next_phase":null,"pending_rerun":null,"edition":{"mode":"read_only","audio_languages":b.languages},"ai":{"granted":false},"job":current,"volumes":volumes.values().collect::<Vec<_>>(),"phases":[],"chapters":chapters,"chapter_count":count});
    if controls {
        let token = scope_token(
            b,
            index,
            edition_index,
            volume,
            workspace,
            (selected, selected_volume, edition),
            &result["job"],
        )?;
        result["scope_token"] = json!(token);
    }
    Ok(result)
}

#[test]
fn scoped_text_grant_rejects_stale_reader_and_other_editions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = super::sample::create(tmp.path(), true)?;
    let b = reader_storage::library(&tmp.path().join("Books"))?
        .books
        .remove(0);
    let mut args = json!({"project_id":"1","chapter_id":b.chapters[0].id,"expected_run_number":1,"language":"en"});
    let page = chapter_page(&b, 0, 0, &args)?;
    assert_eq!(page["rows"][0]["source_text"], super::analysis::SOURCE);
    assert_eq!(page["rows"][0]["segment_type"], "narration");
    for (key, wrong) in [
        ("project_id", json!("2")),
        ("expected_run_number", json!(2)),
        ("chapter_id", json!(1234)),
        ("language", json!("vi")),
        ("offset", json!(1)),
    ] {
        let mut bad = args.clone();
        bad[key] = wrong;
        assert!(chapter_page(&b, 0, 0, &bad).is_err());
    }
    args["reader_revision"] = page["reader_revision"].clone();
    args["offset"] = json!(1);
    assert_eq!(chapter_page(&b, 0, 0, &args)?["rows"], json!([]));
    rusqlite::Connection::open(path.join("project.db"))?
        .execute("UPDATE chapters SET text=replace(text,'quiet','still')", [])?;
    assert!(chapter_page(&b, 0, 0, &args).is_err());
    Ok(())
}

#[test]
fn production_metadata_filters_before_paging_and_does_not_leak_other_fields() -> Result<()> {
    use reader_history::{Attempt, Run, SyntheticHistory};
    let temp = tempfile::tempdir()?;
    let folder = temp.path().join("history");
    let mut writer = SyntheticHistory::create(&folder)?;
    let mut run = Run::new(
        "job1",
        "translate",
        "continue",
        "2026-01-01T00:00:00Z",
        "test",
    );
    run.production_id = Some("prod".into());
    run.project_title = Some(r"C:\private\test".into());
    writer.start_run(&run)?;
    for status in ["ok", "failed", "invalid"] {
        let mut item = Attempt::new("script", Some(100), Some(30));
        item.job_id = Some("job1".into());
        item.status = Some(status.into());
        item.host = Some("internal-host".into());
        item.operation = Some("/private/path".into());
        item.timings = Some(json!({"total":12.5,"private":"debug"}));
        writer.record(&item)?;
    }
    drop(writer);
    let page = usage(&folder, "list_productions", &json!({}), 0, 10)?;
    assert_eq!(page["total"], 1);
    assert!(!page.to_string().contains("private"));
    let data = usage(
        &folder,
        "get_production",
        &json!({"production_id":"prod","failures_only":true}),
        1,
        1,
    )?;
    assert_eq!(data["attempt_count"], 2);
    assert_eq!(data["attempts"].as_array().unwrap().len(), 1);
    assert_eq!(data["attempts"][0]["status"], "invalid");
    assert_eq!(data["attempts"][0]["duration_ms"], 12.5);
    assert_eq!(data["production"]["requests"], 3);
    assert!(!data.to_string().contains("private"));
    assert!(!data.to_string().contains("internal-host"));
    Ok(())
}
