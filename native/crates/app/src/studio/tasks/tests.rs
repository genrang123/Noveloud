use super::*;

fn enqueue(work: &Work, kind: &str, engine: &str) -> Result<()> {
    let mut job = queue::NewJob::new(kind, queue::JobLane::Audio, engine, "{}");
    job.subtitle = engine.into();
    work.queue()?.enqueue(job)?;
    Ok(())
}

#[test]
fn open_requires_a_readable_queue_but_not_a_working_ledger_for_recovery() -> Result<()> {
    i_slint_backend_testing::init_no_event_loop();
    let ui = Studio::new()?;
    let tmp = tempfile::tempdir()?;
    let q = Queue::open(tmp.path())?;
    q.enqueue(queue::NewJob::new(
        "audio",
        queue::JobLane::Audio,
        "Review",
        r#"{"engine":"tts:test"}"#,
    ))?;
    let job = q.claim_next()?.unwrap();
    q.fail(
        job.id,
        job.generation,
        queue::JobFailure::needs_attention(AttentionKind::Other, "Review"),
    )?;
    q.enqueue(queue::NewJob::new(
        "audio",
        queue::JobLane::Audio,
        "Wait",
        "{}",
    ))?;
    drop(q);

    // The queue snapshot succeeds before the approval lookup fails.
    let db = tmp.path().join("tts.sqlite3");
    fs::create_dir(db)?;
    let work = Work::open(tmp.path(), &ui);
    assert!(work.refresh(&ui).is_err());
    assert_eq!(ui.get_recover_count(), 1);

    // A readable resume flag alone must not prompt for an unreadable queue.
    rusqlite::Connection::open(work.queue()?.db_path())?
        .execute("UPDATE queue_jobs SET title = x'FF' WHERE id = ?", [job.id])?;
    drop(work);
    ui.set_recover_count(0);
    let work = Work::open(tmp.path(), &ui);
    assert!(work.queue()?.snapshot().is_err());
    assert_eq!(ui.get_recover_count(), 0);
    Ok(())
}

#[test]
fn refresh_resolves_each_speech_engine_once_including_missing_sources() -> Result<()> {
    i_slint_backend_testing::init_no_event_loop();
    let ui = Studio::new()?;
    let tmp = tempfile::tempdir()?;
    let work = Work::open(tmp.path(), &ui);
    for (kind, engine) in [
        ("audio", "tts:1:story"),
        ("audio", "espeak"),
        ("ensemble", "tts:1:other"),
        ("translation", "tts:2:ignored"),
        ("ensemble", "tts:1:story"),
        ("audio", "tts:9:missing"),
        ("audio", "tts:9:missing"),
    ] {
        enqueue(&work, kind, engine)?;
    }
    let queue = work.queue()?;
    let active = queue.claim_next()?.unwrap();
    queue.report_progress(
        active.id,
        active.generation,
        queue::ProgressUpdate {
            phase: "audio",
            completed_units: 1,
            total_units: 2,
            fraction: 0.5,
            message: "Chapter 1",
        },
    )?;
    let mut calls = Vec::new();
    work.refresh_with_services(&ui, |_, engine| {
        calls.push(engine.to_owned());
        (engine != "tts:9:missing").then(|| engine.to_owned())
    })?;
    assert_eq!(calls, ["tts:1:story", "tts:1:other", "tts:9:missing"]);
    let rows = ui.get_tasks();
    assert_eq!(rows.row_data(0).unwrap().service, "tts:1:story · Chapter 1");
    assert!(rows.row_data(1).unwrap().service.is_empty());
    assert_eq!(rows.row_data(2).unwrap().service, "tts:1:other · ");
    assert!(rows.row_data(3).unwrap().service.is_empty());
    assert_eq!(rows.row_data(4).unwrap().service, "tts:1:story · ");
    Ok(())
}

#[test]
fn refresh_rechecks_connections_models_and_locale() -> Result<()> {
    i_slint_backend_testing::init_no_event_loop();
    let ui = Studio::new()?;
    i18n::bind(ui.global::<Locale>(), "en");
    let tmp = tempfile::tempdir()?;
    let work = Work::open(tmp.path(), &ui);
    let db = tmp.path().join("tts.sqlite3");
    enqueue(&work, "audio", "espeak")?;
    work.refresh(&ui)?;
    assert!(!db.exists());

    enqueue(&work, "audio", "tts:1:tts-1")?;
    enqueue(&work, "ensemble", "tts:1:tts-1-hd")?;
    enqueue(&work, "audio", "tts:1:invalid model")?;
    let service = |i| ui.get_tasks().row_data(i).unwrap().service;
    fs::create_dir(&db)?;
    work.refresh(&ui)?;
    assert_eq!(service(1), "Disconnected · Reconnect · ");
    fs::remove_dir(&db)?;

    drop(reader_tts_api::store::Store::open(tmp.path())?);
    let conn = rusqlite::Connection::open(db)?;
    conn.execute(
        "INSERT INTO sources(id,provider,name,base,model) VALUES(1,2,'Studio','https://api.openai.com/v1','tts-1')",
        [],
    )?;
    work.refresh(&ui)?;
    assert_eq!(service(1), "Studio · tts-1 · ");
    assert_eq!(service(2), "Studio · tts-1-hd · ");
    assert_eq!(service(3), "Disconnected · Reconnect · ");

    conn.execute("UPDATE sources SET name='Renamed'", [])?;
    work.refresh(&ui)?;
    assert_eq!(service(1), "Renamed · tts-1 · ");
    conn.execute("UPDATE sources SET active=0", [])?;
    work.refresh(&ui)?;
    assert_eq!(service(1), "Disconnected · Reconnect · ");
    conn.execute("DELETE FROM sources", [])?;
    i18n::bind(ui.global::<Locale>(), "vi");
    work.refresh(&ui)?;
    assert_eq!(service(2), "Mất kết nối · Liên kết lại · ");
    Ok(())
}
