use super::*;
use crate::analysis::direct::{
    Chapter, Line, TranslationPlan, TranslationSpec,
    tests::{FakeReply, FakeServer, test_ctx, test_options, write_sample_epub},
};
use crate::queue::{AttentionKind, JobLane, NewJob};
use reader_ai::direct::{GlossaryEntry, TermKind, TranslatedItem, TranslationContext, UnitAction};
use reader_importer::translated_epub::Document;
use serde_json::json;
use std::time::{Duration, Instant};

pub(in crate::studio) fn make_test_reader(
    root: &Path,
) -> Result<(Studio, Reader, mpsc::Receiver<Event>)> {
    i_slint_backend_testing::init_no_event_loop();
    let ui = Studio::new()?;
    let (tx_chan, rx) = mpsc::channel();
    let tx = Dispatcher {
        queue: tx_chan,
        window: ui.as_weak(),
    };
    let (audio, _status) = player::spawn();
    let reader = Reader {
        shelf: Default::default(),
        studio: studio::StudioState::init(&ui, &tx, root.to_owned()),
        demo: false,
        tx,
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
    Ok((ui, reader, rx))
}

fn drain_until_idle(ui: &Studio, reader: &mut Reader, rx: &mpsc::Receiver<Event>) {
    let start = Instant::now();
    loop {
        while let Ok(event) = rx.try_recv() {
            reader.handle(ui, event);
        }
        if !ui.get_busy() {
            // Drain any follow-up events queued by finish_work.
            while let Ok(event) = rx.try_recv() {
                reader.handle(ui, event);
            }
            if !ui.get_busy() {
                break;
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "Timed out waiting for background job: {}",
            ui.get_progress_text()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn configure_local_connection(
    ui: &Studio,
    reader: &mut Reader,
    root: &Path,
    endpoint: &str,
    scope: i32,
) -> Result<()> {
    let prev_panel = ui.get_panel();
    let prev_section = ui.get_settings_section();
    ui.set_panel(3);
    ui.set_settings_section(2);
    ui.set_api_index(-1);
    ui.set_api_name(format!("Local Scope {scope}").into());
    ui.set_ai_url(endpoint.into());
    ui.set_ai_model("local-test-model".into());
    ui.set_ai_stream(false);
    ui.set_ai_schema(false);
    ui.set_ai_credential(false);
    ui.set_api_usage(scope);
    assert!(reader.connection_action(ui, "save-connection")?);
    assert!(root.join("connections.json").is_file());
    ui.set_panel(prev_panel);
    ui.set_settings_section(prev_section);
    Ok(())
}

#[test]
fn translation_picker_uses_worker_chapters_but_start_rechecks_the_source() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let epub = root.join("picker.epub");
    write_sample_epub(
        &epub,
        "Picker Book",
        "en",
        &[
            ("Preface", "<p>A note from the author.</p>"),
            ("Blank", "<div></div>"),
            ("Chapter 1", "<p>A quiet harbor.</p>"),
        ],
        false,
        false,
    )?;
    let (ui, mut reader, rx) = make_test_reader(root)?;
    reader.prepare_translation(&ui, epub.clone());
    let outcome = loop {
        match rx.recv_timeout(Duration::from_secs(15))? {
            Event::Finished(result) => break (*result)?,
            other => reader.handle(&ui, other),
        }
    };
    let Outcome::TranslationInput(input, ..) = &outcome else {
        panic!("Expected a prepared translation");
    };
    // Replace the staged copy between worker validation and handling its result.
    let staged = input.direct_source()?;
    assert_ne!(staged, epub);
    write_sample_epub(
        staged,
        "Replacement",
        "en",
        &[("New chapter", "<p>Other text.</p>")],
        false,
        false,
    )?;
    reader.finish_work(&ui, Ok(outcome));
    assert_eq!(ui.get_translation_title().as_str(), "Picker Book");
    assert_eq!(ui.get_source_index(), 1);
    let names = ui.get_translation_chapter_names();
    assert_eq!(names.row_count(), 2);
    assert_eq!(names.row_data(0).unwrap().as_str(), "Preface");
    assert_eq!(names.row_data(1).unwrap().as_str(), "Chapter 1");
    let checked = ui.get_translation_chapter_selected();
    assert_eq!(checked.iter().collect::<Vec<_>>(), [false, true]);
    assert_eq!(reader.studio.translation.chapter_indices, [0, 2]);
    assert_eq!(reader.studio.translation.chapter_selection, [2]);
    reader.translation_action(&ui, "translation-chapter-toggle:0")?;
    assert_eq!(reader.studio.translation.chapter_selection, [0, 2]);

    let spec = TranslationSpec {
        input: reader.studio.translation.input.clone().unwrap(),
        options: test_options("http://127.0.0.1:1/v1".into(), "en", "vi"),
        connection_name: None,
        style: preset(0, ""),
        glossary: vec![],
        export_epub: false,
        output_dir: None,
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let error = TranslationPlan::prepare(&spec, &test_ctx(root)).unwrap_err();
    assert_eq!(error.to_string(), "Source mismatch");
    Ok(())
}

#[test]
fn translation_picker_falls_back_to_all_readable_chapters() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let epub = root.join("notes.epub");
    write_sample_epub(
        &epub,
        "Notes",
        "en",
        &[
            ("Blank", "<div></div>"),
            ("Preface", "<p>Opening words.</p>"),
            ("Afterword", "<p>Closing words.</p>"),
        ],
        false,
        false,
    )?;
    let (ui, mut reader, rx) = make_test_reader(root)?;
    reader.prepare_translation(&ui, epub.clone());
    drain_until_idle(&ui, &mut reader, &rx);
    assert!(!ui.get_failed(), "{}", ui.get_progress_text());
    assert_eq!(reader.studio.translation.chapter_indices, [1, 2]);
    assert_eq!(reader.studio.translation.chapter_selection, [1, 2]);
    let checked = ui.get_translation_chapter_selected();
    assert_eq!(checked.iter().collect::<Vec<_>>(), [true, true]);

    fs::write(&epub, b"not an EPUB")?;
    reader.prepare_translation(&ui, epub);
    drain_until_idle(&ui, &mut reader, &rx);
    assert!(ui.get_failed());
    assert_eq!(reader.studio.translation.chapter_selection, [1, 2]);
    Ok(())
}

#[test]
fn start_translation_job_validates_claim_and_completes_queued_epub_job() -> Result<()> {
    run_queued_translation(false)
}

#[test]
fn session_opt_in_recovers_an_interrupted_response_in_the_same_job() -> Result<()> {
    run_queued_translation(true)
}

fn run_queued_translation(interrupted: bool) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().join("workspace");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&out_dir)?;

    let epub = tmp.path().join("studio_job.epub");
    write_sample_epub(
        &epub,
        "Studio Job Book",
        "en",
        &[
            ("Blank", "<div></div>"),
            ("Preface", "<p>Keep this preface in English.</p>"),
            ("Chapter 1", r#"<h1>Chapter 1</h1><p>A quiet harbor.</p>"#),
        ],
        false,
        false,
    )?;
    let doc = Document::open(&epub)?;
    let u0: Vec<String> = doc.chapters()[2]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();

    let mut replies = Vec::new();
    if interrupted {
        replies.push(FakeReply::InterruptedStream);
    }
    replies.push(FakeReply::Json(
        json!({
            "items": [
                {"source_ids": [u0[0]], "action": "translate", "text": "Chương 1", "reason": null},
                {"source_ids": [u0[1]], "action": "translate", "text": "Một bến cảng yên tĩnh.", "reason": null}
            ],
            "glossary_updates": [],
            "address_updates": [],
            "summary_update": "Mở đầu"
        }),
        Some((40, 20)),
    ));
    let server = FakeServer::spawn(replies)?;

    let (ui, mut reader, rx) = make_test_reader(&workspace)?;
    let queue = reader.studio.work.queue()?.clone();

    // Reject wrong job kind.
    let audio_job = queue.enqueue(NewJob::new("audio", JobLane::Audio, "Audio", "{}"))?;
    let claimed_audio = queue.claim_next()?.unwrap();
    assert!(reader.start_translation_job(&ui, &claimed_audio).is_err());
    queue.cancel(audio_job.id)?;

    // Enqueue a real durable translation job.
    let ctx = test_ctx(&workspace);
    let prep = Arc::new(analysis::Prepared::open(&epub, &workspace)?);
    let spec = TranslationSpec {
        input: prep,
        options: test_options(server.endpoint.clone(), "en", "vi"),
        connection_name: None,
        style: preset(0, ""),
        glossary: vec![GlossaryEntry::locked("harbor", "bến cảng", TermKind::Term)],
        export_epub: true,
        output_dir: Some(out_dir.clone()),
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let (mut plan, _) = TranslationPlan::prepare(&spec, &ctx)?;
    plan.selected_chapters = Some(vec![2]);
    let queued = plan.enqueue(&queue, 1)?;

    // Reject unclaimed (Queued) translation job.
    assert!(reader.start_translation_job(&ui, &queued).is_err());

    // Snapshot the session preference on claim, independent of the saved job.
    assert!(!ui.get_ai_resend_interrupted());
    ui.set_ai_resend_interrupted(interrupted);
    let claimed = queue.claim_next()?.expect("claim translation job");
    assert_eq!(claimed.id, queued.id);
    reader.start_translation_job(&ui, &claimed)?;
    assert_eq!(
        reader.studio.work.running.as_ref().map(|r| r.id),
        Some(claimed.id)
    );
    assert!(ui.get_busy());

    drain_until_idle(&ui, &mut reader, &rx);

    assert!(!ui.get_failed(), "{}", ui.get_progress_text());
    assert!(ui.get_translation_ready());
    assert!(ui.get_translation_tokens().contains("60"));
    assert!(ui.get_glossary().contains("harbor = bến cảng"));
    assert!(reader.studio.work.running.is_none());

    let done = queue.get(queued.id)?.unwrap();
    assert_eq!(done.state, JobState::Completed);
    let exported: PathBuf = serde_json::from_str(done.result_json.as_deref().unwrap())?;
    assert!(exported.is_file());
    let published = Document::open(&exported)?;
    assert!(
        published.chapters()[1]
            .text()
            .contains("Keep this preface in English.")
    );
    assert!(
        published.chapters()[2]
            .text()
            .contains("Một bến cảng yên tĩnh.")
    );
    assert_eq!(server.call_count(), if interrupted { 2 } else { 1 });
    assert_eq!(done.payload_json, queued.payload_json);
    if interrupted {
        let requests = server.requests.lock().unwrap();
        assert_eq!(requests[0], requests[1]);
    }
    assert!(
        !server.requests.lock().unwrap()[0]
            .to_string()
            .contains("Keep this preface")
    );
    let edition = reader.studio.translation.edition.as_ref().unwrap();
    for multi in [false, true] {
        let follow = AudioFollowup {
            recipe: crate::studio::epub::tests::recipe(tmp.path()),
            profiles: multi.then(|| ("a".repeat(64), "b".repeat(64))),
            policy: 0,
        };
        let child = follow.job(&ctx, edition, plan.selected_chapters.as_deref())?;
        let payload: serde_json::Value = serde_json::from_str(&child.payload_json)?;
        // The audio parser skips Blank, so the selected third document is ID 2.
        assert_eq!(payload["recipe"]["chapters"], json!([2]));
        assert_eq!(child.total_units, 1);
    }

    server.join();
    Ok(())
}

#[test]
fn routing_missing_api_and_uncertain_no_replay_through_translation_action() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().join("workspace");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&out_dir)?;

    let epub = tmp.path().join("routing.epub");
    write_sample_epub(
        &epub,
        "Routing Book",
        "en",
        &[("Chapter 1", r#"<h1>Chapter 1</h1><p>Fog rolls in.</p>"#)],
        false,
        false,
    )?;

    let server = FakeServer::spawn(vec![FakeReply::DropConnection])?;
    let (ui, mut reader, rx) = make_test_reader(&workspace)?;
    ui.set_panel(4);
    ui.set_prefs_output_dir(out_dir.display().to_string().into());
    ui.set_source_index(1); // en
    ui.set_target_index(0); // vi
    ui.set_export_epub(true);

    let prep = Arc::new(analysis::Prepared::open(&epub, &workspace)?);
    let chapters = translation_chapters(&validate_source_epub(prep.direct_source()?)?);
    let load = |reader: &mut Reader, edition| {
        reader.studio.translation.loaded(
            &ui,
            prep.clone(),
            "Routing Book".into(),
            Some(1),
            edition,
            chapters.clone(),
        );
    };
    load(&mut reader, None);

    // 1. Missing scope 1 API connection -> sets need-api flag and enqueues nothing.
    assert!(reader.translation_action(&ui, "direct-start")?);
    assert!(ui.get_need_api());
    assert!(reader.studio.work.queue()?.snapshot()?.jobs.is_empty());
    ui.set_need_api(false);

    // 2. Scope 1 configured, auto_audio + multi_voice enabled, but scope 2 missing -> sets need-api.
    configure_local_connection(&ui, &mut reader, &workspace, &server.endpoint, 1)?;
    ui.set_auto_audio(true);
    ui.set_translation_multi(true);
    assert!(reader.translation_action(&ui, "direct-start")?);
    assert!(ui.get_need_api());
    assert!(reader.studio.work.queue()?.snapshot()?.jobs.is_empty());
    ui.set_need_api(false);
    ui.set_auto_audio(false);
    ui.set_translation_multi(false);

    // 3. Create an uncertain translation job for this exact book+config, then verify `direct-start`
    // refuses to silently resend and surfaces RetryNeeded instead.
    let queue = reader.studio.work.queue()?.clone();
    let ctx = test_ctx(&workspace);
    let spec = TranslationSpec {
        input: prep.clone(),
        options: test_options(server.endpoint.clone(), "en", "vi"),
        connection_name: None,
        style: preset(2, "Giữ nhịp chậm."),
        glossary: vec![GlossaryEntry::locked("Fog", "Sương mù", TermKind::Term)],
        export_epub: true,
        output_dir: Some(out_dir.clone()),
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let (plan, total) = TranslationPlan::prepare(&spec, &ctx)?;
    let job = plan.enqueue(&queue, total)?;
    let claimed = queue.claim_next()?.unwrap();
    reader.start_translation_job(&ui, &claimed)?;
    drain_until_idle(&ui, &mut reader, &rx);

    assert_eq!(server.call_count(), 1);
    assert!(ui.get_translation_retry());
    assert!(reader.studio.translation.retry.is_some());
    assert_eq!(
        queue.get(job.id)?.unwrap().attention_kind,
        Some(AttentionKind::AiUncertain)
    );

    // Opting in later never grants permission for the pending attempt on disk.
    ui.set_ai_resend_interrupted(true);
    // Reloading the book recovers pending RetryNeeded, custom style, and locked glossary directly from queue.sqlite3!
    ui.set_glossary("Stale = Cũ".into());
    reader.studio.translation.root = Some(workspace.clone());
    load(&mut reader, None);
    assert!(ui.get_translation_retry());
    assert_eq!(reader.studio.translation.job_id, Some(job.id));
    assert_eq!(ui.get_style_index(), 2);
    assert_eq!(ui.get_style_prompt().as_str(), "Giữ nhịp chậm.");
    assert_eq!(ui.get_glossary().as_str(), "Fog = Sương mù");

    // Pending retry recovery MUST still work even if an older completed Edition already exists!
    let older = Edition {
        source: epub.clone(),
        hash: prep.direct_key().to_owned(),
        title: "Routing Book".into(),
        author: None,
        target: "vi".into(),
        chapters: vec![Chapter {
            index: 0,
            title: "Chapter 1".into(),
            lines: vec![Line {
                source: "Chapter 1".into(),
                item: TranslatedItem {
                    id: "u0".into(),
                    source_ids: vec!["u0".into()],
                    action: UnitAction::Translate,
                    text: "Chương 1".into(),
                    reason: None,
                },
                edited: false,
            }],
        }],
        context: TranslationContext::default(),
        tokens: Some(10),
        output: None,
        rebuild: false,
        rebuild_approved: false,
    };
    load(&mut reader, Some(Box::new(older)));
    assert!(ui.get_translation_retry());
    assert_eq!(reader.studio.translation.job_id, Some(job.id));
    assert_eq!(ui.get_glossary().as_str(), "Fog = Sương mù");

    // Clicking `direct-start` (NOT `direct-retry`) must NOT resend the uncertain request!
    ui.set_source_index(1);
    ui.set_target_index(0);
    let start_err = reader.translation_action(&ui, "direct-start").unwrap_err();
    assert!(start_err.downcast_ref::<RetryNeeded>().is_some());
    assert_eq!(server.call_count(), 1);

    server.join();
    Ok(())
}

#[test]
fn edition_edit_guards_autosave_before_export_and_private_audio_staging() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().join("workspace");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&out_dir)?;

    let epub = tmp.path().join("edit_ui.epub");
    write_sample_epub(
        &epub,
        "Edit UI Book",
        "en",
        &[("Ch 1", r#"<h1>Ch 1</h1><p>Original line.</p>"#)],
        false,
        false,
    )?;
    let doc = Document::open(&epub)?;
    let u0: Vec<String> = doc.chapters()[0]
        .units
        .iter()
        .map(|u| u.id.clone())
        .collect();

    let (ui, mut reader, rx) = make_test_reader(&workspace)?;
    ui.set_panel(4);
    ui.set_prefs_output_dir(out_dir.display().to_string().into());

    let edition = Edition {
        source: epub.clone(),
        hash: doc.source_sha256().into(),
        title: "Edit UI Book".into(),
        author: Some("Author".into()),
        target: "vi".into(),
        chapters: vec![Chapter {
            index: 0,
            title: "Ch 1".into(),
            lines: vec![
                Line {
                    source: "Ch 1".into(),
                    item: TranslatedItem {
                        id: u0[0].clone(),
                        source_ids: vec![u0[0].clone()],
                        action: UnitAction::Translate,
                        text: "Chương 1".into(),
                        reason: None,
                    },
                    edited: false,
                },
                Line {
                    source: "Original line.".into(),
                    item: TranslatedItem {
                        id: u0[1].clone(),
                        source_ids: vec![u0[1].clone()],
                        action: UnitAction::Translate,
                        text: "Dòng ban đầu.".into(),
                        reason: None,
                    },
                    edited: false,
                },
            ],
        }],
        context: TranslationContext {
            glossary: vec![GlossaryEntry::locked("line", "dòng", TermKind::Term)],
            ..Default::default()
        },
        tokens: Some(42),
        output: None,
        rebuild: false,
        rebuild_approved: false,
    };
    reader.studio.translation.result(&ui, Box::new(edition));

    // Advance to line 2 and edit it.
    assert!(reader.translation_action(&ui, "edition-next")?);
    assert_eq!(reader.studio.translation.position, (0, 1));

    // Unsaved dirty draft blocks navigation and export so manual edits are never dropped.
    ui.set_translation_draft("Dòng đã sửa chưa lưu.".into());
    assert!(reader.translation_action(&ui, "edition-prev").is_err());
    assert!(reader.translation_action(&ui, "edition-export").is_err());
    assert!(reader.translation_action(&ui, "edition-audio").is_err());

    // Saving persists `edited: true` into editions.sqlite3.
    assert!(reader.translation_action(&ui, "edition-save")?);
    let saved = Edition::load(&workspace, doc.source_sha256(), "vi")?.expect("saved edition");
    assert_eq!(
        saved.chapters[0].lines[1].item.text,
        "Dòng đã sửa chưa lưu."
    );
    assert!(saved.chapters[0].lines[1].edited);

    // Public export writes edited text and updates output path.
    assert!(reader.translation_action(&ui, "edition-export")?);
    drain_until_idle(&ui, &mut reader, &rx);
    assert!(!ui.get_failed(), "{}", ui.get_progress_text());
    let public_path = reader
        .studio
        .translation
        .edition
        .as_ref()
        .and_then(|e| e.output.clone())
        .expect("exported public EPUB");
    assert!(
        Document::open(&public_path)?.chapters()[0]
            .text()
            .contains("Dòng đã sửa chưa lưu.")
    );

    // Tampering with the public file must NEVER affect `edition-audio`, which exports a fresh
    // private copy from the latest saved Edition without overwriting `edition.output`!
    fs::write(&public_path, b"corrupted-public-file")?;
    assert!(reader.translation_action(&ui, "edition-audio")?);
    drain_until_idle(&ui, &mut reader, &rx);
    assert!(!ui.get_failed(), "{}", ui.get_progress_text());
    assert_eq!(
        reader
            .studio
            .translation
            .edition
            .as_ref()
            .and_then(|e| e.output.as_ref()),
        Some(&public_path)
    );
    let prepared = AudioFollowup {
        recipe: production::Recipe {
            folder: out_dir.clone(),
            language: "vi".into(),
            voice: "demo".into(),
            engine: "tts:1:story".into(),
            format: 1,
            split: false,
            stereo: false,
            cuda: false,
            cover: true,
            markup: false,
            speed: 1.0,
            bitrate: 64,
            pause_ms: 250,
            intro: true,
            preface: true,
            notes: true,
            roles: Default::default(),
            chapters: None,
            series: None,
        },
        policy: 0,
        profiles: None,
    };
    let child = prepared.job(
        &test_ctx(&workspace),
        reader.studio.translation.edition.as_ref().unwrap(),
        None,
    )?;
    let plan: production::Plan = serde_json::from_str(&child.payload_json)?;
    assert_eq!(plan.recipe.engine, "tts:1:story");
    assert_eq!(plan.recipe.voice, "demo");
    let task = plan.task()?;
    let rows = task
        .book
        .read_parts(task.book.chapters[0].id, "original")?
        .0;
    let spoken = rows.iter().map(|v| v.source.as_str()).collect::<String>();
    assert!(spoken.contains("Dòng đã sửa chưa lưu."));
    assert!(!spoken.contains("Original line."));
    let staged_for_audio = reader.studio.imports.first().expect("NarrateEdition path");
    assert_ne!(staged_for_audio, &public_path);
    assert!(
        Document::open(staged_for_audio)?.chapters()[0]
            .text()
            .contains("Dòng đã sửa chưa lưu.")
    );

    Ok(())
}
