//! MCP control contracts without live data, paid APIs or a real named pipe.
use super::*;
use anyhow::Context;
use serde_json::{Value, json};
use std::sync::{Mutex, mpsc};
use std::time::Instant;

fn harness_with_book() -> Result<(Studio, Reader, mpsc::Receiver<Event>, tempfile::TempDir)> {
    i_slint_backend_testing::init_no_event_loop();
    let ui = Studio::new()?;
    ui.set_en(true);
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().to_path_buf();
    sample::create(&root, true)?;
    let (queue, rx) = mpsc::channel();
    let tx = Dispatcher {
        queue,
        window: ui.as_weak(),
    };
    let (audio, _status) = mpsc::channel();
    let mut state = Reader {
        shelf: Default::default(),
        studio: studio::StudioState::init(&ui, &tx, root.clone()),
        demo: false,
        tx: tx.clone(),
        writer: None,
        sentences: vec![],
        return_to: None,
        cancelled: Arc::default(),
        audio,
        sequence: 0,
        books: vec![],
        folder: None,
        selected: 0,
        chapter: 0,
        filtered: vec![],
        chapter_search: Default::default(),
        edition: 0,
        timeline: None,
        spans: vec![],
        position: Duration::ZERO,
    };
    state.handle(&ui, Event::Browse(root.join("Books")));
    let start = Instant::now();
    while state.books.is_empty() {
        while let Ok(event) = rx.try_recv() {
            state.handle(&ui, event);
        }
        assert!(start.elapsed() < Duration::from_secs(10), "book load");
        thread::sleep(Duration::from_millis(10));
    }
    while let Ok(event) = rx.try_recv() {
        state.handle(&ui, event);
    }
    Ok((ui, state, rx, tmp))
}

fn drain(ui: &Studio, state: &mut Reader, rx: &mpsc::Receiver<Event>) {
    while let Ok(event) = rx.try_recv() {
        state.handle(ui, event);
    }
}

fn pump_until(
    ui: &Studio,
    state: &mut Reader,
    rx: &mpsc::Receiver<Event>,
    timeout: Duration,
    ready: impl Fn(&Studio, &Reader) -> bool,
) -> bool {
    let start = Instant::now();
    loop {
        drain(ui, state, rx);
        if ready(ui, state) {
            return true;
        }
        if start.elapsed() > timeout {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn host(state: &Reader, allow_controls: bool, grant: bool) -> studio::McpHost {
    studio::McpHost {
        folder: state.folder.clone().expect("library"),
        workspace: state.studio.root.clone(),
        books: state.books.clone(),
        selection: state.studio.selection.clone(),
        job: state.studio.job_status.clone(),
        allow_controls,
        grant: grant.then_some((state.selected, state.edition)),
        dispatch: Mutex::new(state.tx.clone()),
        live: state.studio.bridge_live.clone(),
    }
}

#[test]
fn job_status_pause_resume_binds_live_project_run_and_job_id() {
    let control = Arc::new(jobs::Control::default());
    let mut job = metadata::JobStatus::start(
        1,
        2,
        "job-a".into(),
        true,
        control.clone(),
        Some("synthesize_audio"),
        Some("prod-a"),
    );
    assert!(job.active());
    assert_eq!(job.public()["status"], "running");
    assert!(job.pause(2, 2, "job-a").is_err());
    assert!(job.pause(1, 1, "job-a").is_err());
    assert!(job.pause(1, 2, "job-b").is_err());
    assert!(!control.pause.load(Ordering::Acquire));
    let paused = job.pause(1, 2, "job-a").unwrap();
    assert_eq!(paused["status"], "paused");
    assert_eq!(paused["job_id"], "job-a");
    assert_eq!(paused["active"], true);
    assert!(control.pause.load(Ordering::Acquire));
    assert_eq!(job.pause(1, 2, "job-a").unwrap()["status"], "paused");
    assert!(job.resume(1, 1, "job-a").is_err());
    assert!(job.resume(1, 2, "job-b").is_err());
    let resumed = job.resume(1, 2, "job-a").unwrap();
    assert_eq!(resumed["status"], "running");
    assert_eq!(resumed["job_id"], "job-a");
    assert!(!control.pause.load(Ordering::Acquire));
    assert!(job.resume(1, 2, "job-a").is_err());
    job.finish("done", Some(42), true);
    assert!(!job.active());
    assert_eq!(job.public()["status"], "completed");
    assert_eq!(job.public_for(1)["status"], "completed");
    assert_eq!(job.public_for(2)["status"], "idle");
    assert!(job.pause(1, 2, "job-a").is_err());
    assert!(job.resume(1, 2, "job-a").is_err());

    let mut fixed = metadata::JobStatus::start(
        1,
        1,
        "job-b".into(),
        false,
        Arc::new(jobs::Control::default()),
        None,
        None,
    );
    assert!(fixed.pause(1, 1, "job-b").is_err());
}

#[test]
fn metadata_scope_token_requires_controls_and_tracks_selection_provider_and_job() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().to_path_buf();
    sample::create(&root, true)?;
    let folder = root.join("Books");
    let books: Vec<Arc<Book>> = library(&folder)?.books.into_iter().map(Arc::new).collect();
    let selection = std::sync::RwLock::new((0usize, 1i64, 0usize));
    let job = Arc::new(Mutex::new(metadata::JobStatus::idle()));
    let request = json!({"project_id":"1", "volume_id":1});
    let private = metadata::query(
        &folder,
        &root,
        &books,
        &job,
        &selection,
        || true,
        false,
        "get_project",
        request.clone(),
    )?;
    assert!(private.get("scope_token").is_none());
    assert!(!private.to_string().contains("source_text"));
    assert!(!private.to_string().contains(&root.display().to_string()));

    let view = metadata::query(
        &folder,
        &root,
        &books,
        &job,
        &selection,
        || true,
        true,
        "get_project",
        request.clone(),
    )?;
    let token = view["scope_token"].as_str().context("scope token")?;
    assert_eq!(token.len(), 64);
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
    let again = metadata::query(
        &folder,
        &root,
        &books,
        &job,
        &selection,
        || true,
        true,
        "get_project",
        request.clone(),
    )?;
    assert_eq!(again["scope_token"], view["scope_token"]);
    let all = metadata::query(
        &folder,
        &root,
        &books,
        &job,
        &selection,
        || true,
        true,
        "get_project",
        json!({"project_id":"1", "volume_id":0}),
    )?;
    assert_ne!(all["scope_token"], view["scope_token"]);

    *selection.write().unwrap() = (0, 2, 0);
    let changed = metadata::query(
        &folder,
        &root,
        &books,
        &job,
        &selection,
        || true,
        true,
        "get_project",
        request.clone(),
    )?;
    assert_ne!(changed["scope_token"], view["scope_token"]);
    *selection.write().unwrap() = (0, 1, 0);
    assert_eq!(
        metadata::query(
            &folder,
            &root,
            &books,
            &job,
            &selection,
            || true,
            true,
            "get_project",
            request.clone()
        )?["scope_token"],
        view["scope_token"]
    );
    std::fs::write(
        root.join("ai-provider.json"),
        r#"{"endpoint":"https://fixture.invalid/v1","model":"fixture","streaming":false,"schema":false}"#,
    )?;
    let provider = metadata::query(
        &folder,
        &root,
        &books,
        &job,
        &selection,
        || true,
        true,
        "get_project",
        request.clone(),
    )?;
    assert_ne!(provider["scope_token"], view["scope_token"]);
    let job_view = metadata::query(
        &folder,
        &root,
        &books,
        &job,
        &selection,
        || true,
        true,
        "get_job",
        json!({"project_id":"1", "expected_run_number":1}),
    )?;
    assert_eq!(job_view["job"]["status"], "idle");
    assert!(
        metadata::query(
            &folder,
            &root,
            &books,
            &job,
            &selection,
            || true,
            true,
            "get_job",
            json!({"project_id":"1", "expected_run_number":2}),
        )
        .is_err()
    );
    let control = Arc::new(jobs::Control::default());
    *job.lock().unwrap() = metadata::JobStatus::start(
        1,
        1,
        "job-live".into(),
        true,
        control.clone(),
        Some("merge_export"),
        Some("prod"),
    );
    let active = metadata::query(
        &folder,
        &root,
        &books,
        &job,
        &selection,
        || true,
        true,
        "get_project",
        request,
    )?;
    assert_eq!(active["job"]["status"], "running");
    assert_eq!(active["job"]["job_id"], "job-live");
    assert_ne!(active["scope_token"], provider["scope_token"]);
    assert!(
        metadata::query(
            &folder,
            &root,
            &books,
            &job,
            &selection,
            || true,
            true,
            "get_project",
            json!({"project_id":"1"}),
        )
        .is_ok()
    );
    let list = metadata::query(
        &folder,
        &root,
        &books,
        &job,
        &selection,
        || true,
        true,
        "list_projects",
        json!({}),
    )?;
    assert_eq!(list["projects"][0]["job_status"], "running");
    assert_eq!(list["projects"][0]["job_active"], true);
    Ok(())
}

#[test]
fn mcp_host_permissions_reject_ai_phases_and_stale_scope_before_dispatch() -> Result<()> {
    let (ui, mut state, rx, _tmp) = harness_with_book()?;
    let locked = host(&state, false, false);
    assert!(
        locked
            .handle("read_chapter", json!({"project_id":"1"}))
            .is_err()
    );
    assert!(
        locked
            .handle(
                "pause_job",
                json!({"project_id":"1","expected_run_number":1,"job_id":"job-1","confirm":true}),
            )
            .is_err()
    );
    assert!(
        locked
            .handle(
                "run_project",
                json!({"project_id":"1","volume_id":1,"scope_token":"x","phase":"merge_export","confirm":true}),
            )
            .is_err()
    );
    drain(&ui, &mut state, &rx);
    assert!(ui.get_mcp_request().is_empty());
    let control_host = host(&state, true, true);
    let view = control_host.handle("get_project", json!({"project_id":"1"}))?;
    let token = view["scope_token"]
        .as_str()
        .context("scope token")?
        .to_owned();
    let volume = view["selected_volume_id"].as_i64().context("volume")?;
    assert!(
        control_host
            .handle(
                "run_project",
                json!({"project_id":"1","volume_id":volume,"scope_token":"stale","phase":"merge_export","confirm":true}),
            )
            .is_err()
    );
    for phase in ["analyze", "translate", "continue", "assign_voices"] {
        let error = control_host
            .handle(
                "run_project",
                json!({"project_id":"1","volume_id":volume,"scope_token":token,"phase":phase,"confirm":true}),
            )
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("AI") || error.contains("unavailable"),
            "{error}"
        );
    }
    assert!(
        control_host
            .handle(
                "run_project",
                json!({"project_id":"1","volume_id":0,"scope_token":token,"phase":"merge_export","confirm":true}),
            )
            .is_err()
    );
    let original = *state.studio.selection.read().unwrap();
    *state.studio.selection.write().unwrap() = (0, 99, 0);
    assert!(
        control_host
            .handle(
                "run_project",
                json!({"project_id":"1","volume_id":volume,"scope_token":token,"phase":"merge_export","confirm":true}),
            )
            .is_err()
    );
    *state.studio.selection.write().unwrap() = original;
    drain(&ui, &mut state, &rx);
    assert!(ui.get_mcp_request().is_empty());
    assert_eq!(
        state.studio.job_status.lock().unwrap().public()["active"].as_bool(),
        Some(false)
    );
    Ok(())
}

#[test]
fn list_projects_stops_between_books_only_for_the_disabled_session() -> Result<()> {
    let (ui, mut state, _rx, _tmp) = harness_with_book()?;
    let mut old = host(&state, false, false);
    let first = old.handle("list_projects", json!({}))?;
    let mut stale = old.books[0].as_ref().clone();
    stale.title.push('!');
    let stale_error = stale.validate_active().unwrap_err().to_string();
    old.books.push(Arc::new(stale));
    let page = old.handle("list_projects", json!({"limit":1}))?;
    assert_eq!(page["total"], 2);
    assert_eq!(page["projects"], first["projects"]);
    let error = old.handle("list_projects", json!({})).unwrap_err();
    assert_eq!(error.to_string(), stale_error);

    // Stop deterministically before opening the stale second project.
    let mut checks = 0;
    let result = metadata::query(
        &old.folder,
        &old.workspace,
        &old.books,
        &old.job,
        &old.selection,
        || {
            checks += 1;
            if checks == 2 {
                state.studio.stop_bridge(&ui);
            }
            old.live.load(Ordering::Acquire)
        },
        old.allow_controls,
        "list_projects",
        json!({}),
    );
    assert_eq!(result.unwrap_err().to_string(), "MCP session expired");
    assert_eq!(checks, 2);
    assert!(old.handle("list_projects", json!({})).is_err());
    let next = host(&state, false, false);
    assert_eq!(next.handle("list_projects", json!({}))?, first);
    Ok(())
}

#[test]
fn disabled_session_rejects_queued_and_future_commands() -> Result<()> {
    let (ui, mut state, rx, _tmp) = harness_with_book()?;
    let old = host(&state, true, true);
    let view = old.handle("get_project", json!({"project_id":"1"}))?;
    let args = json!({"project_id":"1","volume_id":view["selected_volume_id"],"scope_token":view["scope_token"],"phase":"merge_export","confirm":true});
    thread::scope(|scope| {
        let handle = scope.spawn(|| old.handle("run_project", args));
        loop {
            let event = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            if matches!(event, Event::Mcp(studio::McpEvent::Run { .. })) {
                state.studio.stop_bridge(&ui);
                state.handle(&ui, event);
                break;
            }
            state.handle(&ui, event);
        }
        assert!(handle.join().unwrap().is_err());
    });
    assert!(ui.get_mcp_request().is_empty());
    assert!(
        old.handle("get_project", json!({"project_id":"1"}))
            .is_err()
    );
    Ok(())
}

#[test]
fn mcp_pause_and_resume_touch_only_the_same_live_job() -> Result<()> {
    let (ui, mut state, rx, _tmp) = harness_with_book()?;
    let control_host = host(&state, true, true);
    let job_id = state.start_job(&ui, true, None, |ctx| {
        loop {
            ctx.control.checkpoint()?;
            thread::sleep(Duration::from_millis(5));
        }
    });
    let original = *state.studio.selection.read().unwrap();
    let pause = |run: i64, job: &str| json!({"project_id":"1","expected_run_number":run,"job_id":job,"confirm":true});
    assert!(control_host.handle("pause_job", pause(2, &job_id)).is_err());
    assert!(
        control_host
            .handle("pause_job", pause(1, "wrong-job"))
            .is_err()
    );
    *state.studio.selection.write().unwrap() = (1, original.1, original.2);
    assert!(control_host.handle("pause_job", pause(1, &job_id)).is_err());
    *state.studio.selection.write().unwrap() = original;
    let paused = control_host.handle("pause_job", pause(1, &job_id))?;
    assert_eq!(paused["status"], "paused");
    assert_eq!(paused["job_id"], job_id);
    assert!(pump_until(
        &ui,
        &mut state,
        &rx,
        Duration::from_secs(5),
        |ui, _| ui.get_paused()
    ));
    assert_eq!(
        state.studio.job_status.lock().unwrap().public()["status"],
        "paused"
    );
    assert!(
        control_host
            .handle("resume_job", pause(2, &job_id))
            .is_err()
    );
    assert!(
        control_host
            .handle("resume_job", pause(1, "wrong-job"))
            .is_err()
    );
    let resumed = control_host.handle("resume_job", pause(1, &job_id))?;
    assert_eq!(resumed["status"], "running");
    assert_eq!(resumed["job_id"], job_id);
    assert!(pump_until(
        &ui,
        &mut state,
        &rx,
        Duration::from_secs(5),
        |ui, _| !ui.get_paused()
    ));
    assert!(
        control_host
            .handle("resume_job", pause(1, &job_id))
            .is_err()
    );
    assert_eq!(
        state.studio.job_status.lock().unwrap().public()["job_id"],
        job_id
    );
    state.handle(&ui, Event::Operation("cancel".into()));
    assert!(pump_until(
        &ui,
        &mut state,
        &rx,
        Duration::from_secs(5),
        |ui, _| !ui.get_busy()
    ));
    let job = state.studio.job_status.lock().unwrap().public();
    assert_eq!(job["status"], "cancelled");
    assert_eq!(job["active"], false);
    assert!(control_host.handle("pause_job", pause(1, &job_id)).is_err());
    assert!(
        control_host
            .handle("resume_job", pause(1, &job_id))
            .is_err()
    );
    Ok(())
}

#[test]
fn mcp_run_project_requires_studio_confirmation_and_revalidates_approval() -> Result<()> {
    let (ui, mut state, rx, tmp) = harness_with_book()?;
    ui.set_en(true);
    let control_host = host(&state, true, true);
    ui.set_format_index(1);
    ui.set_output_path(
        tmp.path()
            .join("mcp-merge.m4b")
            .display()
            .to_string()
            .into(),
    );
    let view = control_host.handle("get_project", json!({"project_id":"1"}))?;
    let token = view["scope_token"]
        .as_str()
        .context("scope token")?
        .to_owned();
    let volume = view["selected_volume_id"].as_i64().context("volume")?;
    let request = |token: &str| {
        json!({
            "project_id":"1",
            "volume_id":volume,
            "scope_token":token,
            "phase":"merge_export",
            "confirm":true
        })
    };
    // Deny in Studio: the waiting MCP call fails and nothing starts.
    let host_ref = &control_host;
    let args = request(&token);
    let result = thread::scope(|scope| -> Result<Value> {
        let handle = scope.spawn(move || host_ref.handle("run_project", args));
        assert!(pump_until(
            &ui,
            &mut state,
            &rx,
            Duration::from_secs(5),
            |ui, _| !ui.get_mcp_request().is_empty()
        ));
        assert!(ui.get_mcp_request().contains("MCP request"));
        assert!(
            ui.get_mcp_request()
                .contains("Local only. No AI or paid API calls. Approve once to start.")
        );
        state.handle(&ui, Event::Operation("mcp-deny".into()));
        handle.join().unwrap()
    });
    assert!(result.is_err());
    assert!(ui.get_mcp_request().is_empty());
    assert_eq!(
        state.studio.job_status.lock().unwrap().public()["active"],
        false
    );

    // A provider change between request and approval makes the scope stale.
    let result = thread::scope(|scope| -> Result<Value> {
        let args = request(&token);
        let handle = scope.spawn(move || host_ref.handle("run_project", args));
        assert!(pump_until(
            &ui,
            &mut state,
            &rx,
            Duration::from_secs(5),
            |ui, _| !ui.get_mcp_request().is_empty()
        ));
        std::fs::write(
            state.studio.root.join("ai-provider.json"),
            r#"{"endpoint":"https://fixture.invalid/v1","model":"fixture","streaming":false,"schema":false}"#,
        )?;
        state.handle(&ui, Event::Operation("mcp-approve".into()));
        let result = handle.join().unwrap();
        std::fs::remove_file(state.studio.root.join("ai-provider.json"))?;
        result
    });
    assert!(result.is_err());
    assert!(ui.get_mcp_request().is_empty());

    // Changing the local output must invalidate the displayed confirmation too.
    let result = thread::scope(|scope| -> Result<Value> {
        let args = request(&token);
        let handle = scope.spawn(move || host_ref.handle("run_project", args));
        assert!(pump_until(
            &ui,
            &mut state,
            &rx,
            Duration::from_secs(5),
            |ui, _| !ui.get_mcp_request().is_empty()
        ));
        let old = ui.get_output_path();
        ui.set_output_path(tmp.path().join("other.m4b").display().to_string().into());
        state.handle(&ui, Event::Operation("mcp-approve".into()));
        ui.set_output_path(old);
        handle.join().unwrap()
    });
    assert!(result.is_err() && !ui.get_busy());
    // Approve once: the local job starts under a fresh scope token.
    let view = control_host.handle("get_project", json!({"project_id":"1"}))?;
    let token = view["scope_token"]
        .as_str()
        .context("scope token")?
        .to_owned();
    let result = thread::scope(|scope| -> Result<Value> {
        let args = request(&token);
        let handle = scope.spawn(move || host_ref.handle("run_project", args));
        assert!(pump_until(
            &ui,
            &mut state,
            &rx,
            Duration::from_secs(5),
            |ui, _| !ui.get_mcp_request().is_empty()
        ));
        state.handle(&ui, Event::Operation("mcp-approve".into()));
        handle.join().unwrap()
    })?;
    assert_eq!(result["status"], "started");
    assert_eq!(result["phase"], "merge_export");
    assert!(
        result["job_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("job-"))
    );
    assert_eq!(
        state.studio.job_status.lock().unwrap().public()["job_id"],
        result["job_id"]
    );
    if !pump_until(&ui, &mut state, &rx, Duration::from_secs(20), |ui, _| {
        !ui.get_busy()
    }) {
        state.handle(&ui, Event::Operation("cancel".into()));
        assert!(pump_until(
            &ui,
            &mut state,
            &rx,
            Duration::from_secs(10),
            |ui, _| !ui.get_busy()
        ));
    }
    Ok(())
}
