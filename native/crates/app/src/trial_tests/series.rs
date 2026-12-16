use super::*;
use std::fs;

fn options(listener: &TcpListener) -> Result<analysis::Options> {
    Ok(analysis::Options {
        endpoint: format!("http://{}/v1", listener.local_addr()?),
        model: "local-fixture".into(),
        target: "vi",
        source_language: "en",
        credential: false,
        streaming: false,
        analysis_only: false,
        schema: true,
        send_address: false,
        parallel: true,
    })
}
fn job(path: &std::path::Path) -> jobs::ContextJob {
    jobs::ContextJob {
        workspace: path.to_owned(),
        language: "en",
        control: Arc::default(),
        tx: None,
    }
}

#[test]
fn parallel_listener_accepts_a_delayed_body() -> Result<()> {
    use std::io::Write;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let mut sender = std::net::TcpStream::connect(listener.local_addr()?)?;
    let body = br#"{"max_tokens":131072}"#;
    write!(
        sender,
        "POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )?;
    let worker = thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        sender.write_all(body)
    });
    let (_, value) = read_call(&listener)?;
    worker.join().unwrap()?;
    assert_eq!(value["max_tokens"], 131072);
    Ok(())
}

#[test]
fn multi_volume_parallel_translation_preserves_order_and_replays_serially() -> Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = job(root.path());
    let a = root.path().join("Tập 2.txt");
    let b = root.path().join("Tập 10.txt");
    fs::write(&a, "The dawn came.")?;
    fs::write(&b, "The sky darkened.")?;
    assert!(analysis::Prepared::series(vec![a.clone(), a.clone()], root.path()).is_err());
    let selected = analysis::Prepared::series(vec![b, a], root.path())?;
    assert!(selected.label.starts_with("1. Tập 2.txt"));
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let options = options(&listener)?;
    let server = thread::spawn(move || -> Result<()> {
        respond(
            &listener,
            Some(
                json!({"new_or_updated_characters":[],"chapter_povs":[{"chapter":1,"pov_type":"third_person","pov_character_id":null},{"chapter":2,"pov_type":"third_person","pov_character_id":null}]}),
            ),
        )?;
        for _ in 0..2 {
            respond(
                &listener,
                Some(
                    json!({"segments":[{"first":1,"last":1,"type":"narration","speaker_id":"n"}],"temp_entities":[]}),
                ),
            )?;
        }
        let first = read_call(&listener)?;
        // Both chapters must reach the server before either translation returns.
        listener.set_nonblocking(true)?;
        let start = std::time::Instant::now();
        let second = loop {
            match read_call(&listener) {
                Ok(call) => break call,
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
                        && start.elapsed() < Duration::from_secs(8) =>
                {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(e) => return Err(e),
            }
        };
        for (socket, body) in [second, first] {
            let message = body["messages"][1]["content"].as_str().unwrap();
            let line = if message.contains("The dawn came.") {
                "Bình minh lên."
            } else {
                assert!(message.contains("The sky darkened."));
                "Trời tối."
            };
            answer(
                socket,
                Some(json!({"translations":[{"id":1,"text_vi":line}]})),
            )?;
        }
        Ok(())
    });
    let jobs::Outcome::Analyzed(path, meter) =
        options.run(&ctx, None, Some(&selected), StartMode::Continue, None)?
    else {
        panic!()
    };
    server.join().unwrap()?;
    assert!(meter.contains("500 in / 150 out"), "{meter}");
    // The fake provider has closed. Reviewing a paid, fully verified run is offline.
    {
        use slint::Model;
        i_slint_backend_testing::init_no_event_loop();
        let ui = Studio::new()?;
        analysis::bind_pricing(&ui, root.path());
        ui.set_en(true);
        ui.set_ai_url(options.endpoint.clone().into());
        ui.set_ai_model(options.model.clone().into());
        ui.set_ai_schema(true);
        ui.set_ai_stream(false);
        ui.set_source_index(1);
        ui.set_target_index(0);
        selected.show(&ui);
        ui.invoke_studio_page(4);
        let summary = ui.get_ai_summary();
        assert!(summary.row_data(8).unwrap().contains("500"));
        let remaining = summary.row_data(10).unwrap();
        assert!(remaining.contains("≈ 0 tokens"), "{remaining}");
        ui.set_ai_model("different".into());
        assert!(
            ui.get_ai_summary()
                .row_data(10)
                .unwrap()
                .contains("cannot be determined")
        );
        assert!(!ui.get_ai_consent());
    }
    let book = library(path.parent().unwrap())?
        .books
        .into_iter()
        .find(|b| b.belongs_to(&path))
        .unwrap();
    assert_eq!(book.chapters.len(), 2);
    for (i, text) in ["Bình minh lên.", "Trời tối."].iter().enumerate() {
        assert_eq!(book.chapters[i].volume, i as i64 + 1);
        assert_eq!(
            book.read(book.chapters[i].id, "vi")?.rows[0]
                .translation
                .as_deref(),
            Some(*text)
        );
    }
    let reload = analysis::Prepared::from_book(book.clone(), root.path())?;
    assert_eq!(reload.label, selected.label);
    let serial = analysis::Options {
        parallel: false,
        ..options
    };
    let jobs::Outcome::Analyzed(_, meter) =
        serial.run(&ctx, None, Some(&reload), StartMode::Continue, None)?
    else {
        panic!()
    };
    assert!(meter.contains("5 reused"));
    let edition = book.languages.iter().position(|s| s == "vi").unwrap();
    let saved = local::Casting {
        voice: "vi".into(),
        speakers: String::new(),
        locked: true,
    };
    local::save_cast(root.path(), &book, edition, "espeak", &saved, None, false)?;
    let source_db = path.join("project.db");
    let db = rusqlite::Connection::open(&source_db)?;
    db.execute(
        "UPDATE translations SET edited='PRIVATE_EDIT' WHERE language='vi' AND span=2",
        [],
    )?;
    db.execute("UPDATE spans SET pov_manual=1 WHERE id=1", [])?;
    drop(db);
    let before = fs::read(&source_db)?;
    let jobs::Outcome::Analyzed(copy, meter) = serial.produce(
        &ctx,
        None,
        Some(&reload),
        StartMode::Continue,
        Some(&book),
        Some(&book),
    )?
    else {
        panic!()
    };
    assert!(meter.contains("5 reused"));
    let new = library(copy.parent().unwrap())?
        .books
        .into_iter()
        .find(|b| b.belongs_to(&copy))
        .unwrap();
    assert_eq!(
        local::load_cast(root.path(), &new, edition, "espeak")?,
        saved
    );
    assert_eq!(
        new.read(2, "vi")?.rows[0].translation.as_deref(),
        Some("PRIVATE_EDIT")
    );
    let db = rusqlite::Connection::open(copy.join("project.db"))?;
    assert!(
        db.query_row("SELECT pov_manual FROM spans WHERE id=1", [], |r| r
            .get::<_, bool>(0))?
    );
    assert_eq!(before, fs::read(source_db)?);
    assert_eq!(analysis::usage(root.path())?.len(), 5);
    fs::write(path.join("source/volume-0002.txt"), "different source")?;
    assert!(analysis::Prepared::from_book(book, root.path()).is_err());
    Ok(())
}

#[test]
fn closed_copy_commands_bind_approval_and_export_verified_text_without_resend() -> Result<()> {
    continuation_case(false, false)
}
#[test]
fn migrated_chapter_fills_only_missing_lines_after_server_stops() -> Result<()> {
    continuation_case(true, false)
}
#[test]
fn final_python_draft_can_be_exported_and_applied_offline() -> Result<()> {
    continuation_case(true, true)
}
fn continuation_case(migrate: bool, final_draft: bool) -> Result<()> {
    use reader_pipeline::python_checkpoints::{ContinueRequest, PythonProviderConfig};
    let tmp = tempfile::tempdir()?;
    let data_root = tempfile::tempdir()?;
    let ctx = job(&data_root.path().join("workspace"));
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut options = options(&listener)?;
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap();
    let status = crate::reference::command()
        .args([
            "-c",
            r#"import runpy,sys
script,root,endpoint=sys.argv[1:]
sys.argv[:]=[script,root]
main=runpy.run_path(script)['main']
main.__globals__['PROVIDER_BASE']=endpoint
main()"#,
        ])
        .arg(repo.join("native/crates/pipeline/tests/generate_python_fixtures.py"))
        .arg(tmp.path())
        .arg(&options.endpoint)
        .status()?;
    assert!(status.success());
    let original = tmp
        .path()
        .join("python_continue/.project-runs/run-000002/project.db");
    let bytes = fs::read(&original)?;
    let books = if migrate {
        reader_recovery::Adoption::inspect(tmp.path(), &ctx.workspace)?
            .publish(|_| Ok(()), |_| Ok(()))?
    } else {
        tmp.path().to_owned()
    };
    let project = books.join("python_continue");
    let data: Value = serde_json::from_slice(&fs::read(tmp.path().join("expected.json"))?)?;
    let expected = &data["main"];
    options.model = expected["provider"]["model"].as_str().unwrap().into();
    let request = ContinueRequest {
        chapter_id: expected["chapters"]["ch3"].as_i64().unwrap(),
        target_language: "vi".into(),
        provider: PythonProviderConfig::new(
            &options.endpoint,
            &options.model,
            reader_ai::ResponseMode::JsonSchema,
        )?,
        expected_run: expected["active_run"].as_i64(),
    };
    let inspect =
        || analysis::Continuation::inspect(&ctx, project.clone(), request.clone(), options.clone());
    if final_draft {
        let db = rusqlite::Connection::open(project.join(".project-runs/run-000002/project.db"))?;
        let batches = expected["ch3_replay"]["replies"].as_array().unwrap();
        for (i, b) in batches.iter().enumerate() {
            let (state, result) = if i + 1 == batches.len() {
                (
                    "pending",
                    json!({"_repair_candidate":b["response"],"_repair_attempt":1}),
                )
            } else {
                let texts = b["response"]["translations"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| &r["text_vi"])
                    .collect::<Vec<_>>();
                ("done", json!({"batch_texts":texts}))
            };
            let unit = b["unit"].as_i64().unwrap();
            let fp = b["fingerprint"].as_str().unwrap();
            db.execute(
                "INSERT INTO work VALUES(?,'script_translation','vi',?,?,?)",
                rusqlite::params![request.chapter_id, unit, fp, state],
            )?;
            db.execute(
                "INSERT INTO script_chunks VALUES(?,'vi',?,?,?,?,?)",
                rusqlite::params![
                    request.chapter_id,
                    unit,
                    b["end_offset"].as_i64().unwrap(),
                    fp,
                    state,
                    result.to_string()
                ],
            )?;
        }
        drop(db);
        drop(listener);
        let ready = inspect()?;
        assert!(ready.complete() && !ready.fresh() && ready.summary.contains("verified offline"));
        assert!(analysis::usage(&ctx.workspace)?.is_empty());
    } else {
        let state = inspect()?;
        assert!(state.fresh() && !state.complete());
        let stale = inspect()?;
        let replies = expected["ch3_replay"]["replies"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(replies.len(), 3);
        let server = thread::spawn(move || -> Result<()> {
            for batch in replies {
                respond(&listener, Some(batch["response"].clone()))?;
            }
            Ok(())
        });
        state.advance(&ctx, None)?;
        assert!(stale.advance(&ctx, None).is_err());
        for _ in 0..2 {
            inspect()?.advance(&ctx, None)?;
        }
        server.join().unwrap()?;
        let attempts = analysis::usage(&ctx.workspace)?;
        assert_eq!(attempts.len(), 3);
        assert!(
            attempts
                .iter()
                .all(|s| s.contains("Translation history") && s.contains("In 100  Out 30"))
        );
        let totals = analysis::productions(&ctx.workspace, false)?;
        assert_eq!(totals.len(), 1);
        assert!(totals[0].contains("Lịch sử dịch") && totals[0].contains("In 300  Out 90"));
    }
    let out = tmp.path().join("bản dịch.txt");
    let state = inspect()?;
    assert!(state.complete());
    state.advance(&ctx, Some(out.clone()))?;
    let lines = expected["ch3_replay"]["translations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(fs::read_to_string(&out)?, lines.join("\n"));
    assert!(inspect()?.advance(&ctx, Some(out)).is_err());
    let book = reader_storage::library(&books)?
        .books
        .into_iter()
        .find(|b| b.belongs_to(&project))
        .unwrap();
    let saved = inspect()?;
    if migrate {
        let stale = inspect()?;
        let count = saved.apply(&ctx, &book)?;
        assert_eq!(count, 132);
        assert!(stale.apply(&ctx, &book).is_err());
        let rows = book.read(request.chapter_id, "vi")?.rows;
        assert_eq!(rows.iter().filter(|r| r.edited).count(), 3);
        assert!(
            rows.iter()
                .map(|r| r.translation.as_deref().unwrap())
                .eq(lines)
        );
        assert!(inspect().is_err());
    } else {
        assert!(saved.apply(&ctx, &book).is_err());
    }
    assert!(fs::read(original)? == bytes);
    Ok(())
}

#[test]
fn provider_settings_and_probe_never_include_a_book_or_secret() -> Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = job(root.path());
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut options = options(&listener)?;
    options.credential = true;
    options.save_provider(&ctx)?;
    let saved = fs::read(root.path().join("ai-provider.json"))?;
    let prefs: Value = serde_json::from_slice(&saved)?;
    assert_eq!(
        prefs,
        json!({"endpoint":options.endpoint,"model":"local-fixture","schema":true,"streaming":false})
    );
    let invalid = analysis::Options {
        endpoint: "https://invalid.example/v1?key=PRIVATE".into(),
        ..options.clone()
    };
    assert!(invalid.save_provider(&ctx).is_err());
    assert_eq!(fs::read(root.path().join("ai-provider.json"))?, saved);
    options.credential = false;
    let server = thread::spawn(move || -> Result<()> {
        let (socket, body) = read_call(&listener)?;
        assert_eq!(
            serde_json::from_str::<Value>(body["messages"][1]["content"].as_str().unwrap())?,
            json!({"probe":"connectivity"})
        );
        assert!(body["response_format"]["json_schema"]["strict"] == true);
        answer(socket, Some(json!({"ok":true})))
    });
    options.probe(&ctx)?;
    server.join().unwrap()?;
    assert_eq!(analysis::usage(root.path())?.len(), 1);
    assert!(!root.path().join("Books").exists());
    Ok(())
}
