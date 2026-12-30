use super::*;
use crate::analysis::direct::tests::{
    FakeReply, FakeServer, test_ctx, test_options, write_sample_epub,
};
use crate::production::Plan;
use crate::queue::JobState;
use crate::studio::translation::tests::make_test_reader;

fn sample(dir: &Path, name: &str) -> Result<PathBuf> {
    let path = dir.join(format!("{name}.epub"));
    write_sample_epub(
        &path,
        name,
        "vi",
        &[
            ("A", "<p>Một.</p>"),
            ("B", "<p>Hai.</p>"),
            ("C", "<p>Ba.</p>"),
        ],
        false,
        false,
    )?;
    Ok(path)
}
pub(in crate::studio) fn recipe(root: &Path) -> Recipe {
    Recipe {
        folder: root.join("out"),
        language: "vi".into(),
        voice: "sample".into(),
        engine: OMNI_LOCAL.into(),
        format: 1,
        split: false,
        stereo: false,
        cuda: false,
        cover: true,
        markup: false,
        speed: 1.,
        bitrate: 64,
        pause_ms: 400,
        intro: false,
        preface: true,
        notes: false,
        roles: Default::default(),
        chapters: None,
        series: None,
    }
}
fn wait(ui: &Studio, reader: &mut Reader, rx: &mpsc::Receiver<Event>) -> Result<()> {
    while ui.get_epub_busy() {
        reader.handle(ui, rx.recv_timeout(Duration::from_secs(15))?);
    }
    ensure!(ui.get_epub_error().is_empty(), "{}", ui.get_epub_error());
    Ok(())
}
#[test]
fn series_legacy_volume_uses_only_the_matching_epub_and_series_folder() -> Result<()> {
    use crate::series::{
        self,
        library::{rename, retain_epub, scan},
    };
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let first = sample(root, "Night 1")?;
    let second = sample(root, "Night 2")?;
    let sources = [first.clone(), second.clone()].map(|p| series::Source {
        key: analysis::fingerprint(&p).unwrap(),
        title: p.file_stem().unwrap().to_str().unwrap().into(),
        project: None,
    });
    let id = series::attach(
        root,
        None,
        "Night",
        1,
        &sources,
        &series::Options::default(),
    )?;
    let s = series::list(root)?.pop().unwrap();
    assert!(scan(root, &s, &[])[1].path.is_none());
    let q = crate::queue::Queue::open(root)?;
    q.enqueue(crate::queue::NewJob::new(
        "ensemble",
        crate::queue::JobLane::Ai,
        "Night 1",
        json!({"identity":sources[0].key,"source":first}).to_string(),
    ))?;
    let jobs = q.snapshot()?.jobs;
    let rows = scan(root, &s, &jobs);
    assert_eq!(rows[1].path.as_deref(), Some(second.as_path()));
    assert_eq!(rows[1].chapters, 3);
    assert!(rows[1].project.is_none() && rows[1].status.is_none());
    fs::copy(&first, &second)?;
    assert!(scan(root, &s, &jobs)[1].path.is_none());
    assert!(retain_epub(root, &second, &sources[1].key).is_err());
    rename(root, id, s.revision, "New title")?;
    assert!(rename(root, id, s.revision, "Stale").is_err());
    assert_eq!(series::list(root)?[0].name, "New title");
    Ok(())
}

#[test]
fn series_picker_binds_each_book_and_can_reopen_the_library() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let (ui, mut reader, rx) = make_test_reader(root)?;
    let files = vec![sample(root, "Night 1")?, sample(root, "Night 2")?];
    ui.invoke_studio_page(1);
    reader.finish(
        &ui,
        Ok(Outcome::SelectedFiles(incoming::Selection::inspect(
            files.clone(),
            &test_ctx(root),
        )?)),
    );
    let u = ui.global::<SeriesUi>();
    reader.operation(&ui, "series-audio")?;
    assert!(u.get_opened());
    assert_eq!(u.get_group(), 0);
    u.set_group(1);
    reader.operation(&ui, "series-group")?;
    u.set_name("Night".into());
    reader.operation(&ui, "series-apply")?;
    while u.get_waiting() {
        reader.handle(&ui, rx.recv_timeout(Duration::from_secs(12))?);
    }
    assert!(!u.get_opened(), "{}", u.get_error());
    assert!(
        ui.global::<SeriesLibrary>()
            .get_audio_note()
            .contains("Night")
    );
    let mut r = recipe(root);
    for (i, p) in files.iter().enumerate() {
        crate::series::bind(root, &mut r, &analysis::fingerprint(p)?, None)?;
        assert_eq!(r.series.as_ref().unwrap().number, i as u32 + 1);
    }
    reader.operation(&ui, "series-library")?;
    assert_eq!(u.get_volumes().row_count(), 2);
    reader.operation(&ui, "series-people")?;
    assert_eq!(u.get_page(), 2, "{}", u.get_error());
    reader.operation(&ui, "series-close")?;
    for path in files {
        fs::remove_file(path)?;
    }
    reader.operation(&ui, "series-view")?;
    let shelf = ui.global::<SeriesLibrary>();
    while shelf.get_loading() {
        reader.handle(&ui, rx.recv_timeout(Duration::from_secs(12))?);
    }
    assert!(shelf.get_visible());
    assert_eq!(shelf.get_items().row_count(), 2);
    assert!(
        shelf
            .get_items()
            .iter()
            .all(|v| v.source && v.ready && v.details.starts_with('3'))
    );
    assert!(shelf.get_summary().contains('6'));
    shelf.set_draft("New title".into());
    reader.operation(&ui, "volumes-rename")?;
    while shelf.get_loading() {
        reader.handle(&ui, rx.recv_timeout(Duration::from_secs(12))?);
    }
    assert_eq!(shelf.get_names().row_data(0).unwrap(), "New title");
    reader.operation(&ui, "volumes-audio:1")?;
    while ui.get_busy() {
        reader.handle(&ui, rx.recv_timeout(Duration::from_secs(20))?);
    }
    assert_eq!(ui.get_panel(), 1);
    assert_eq!(ui.get_import_chapters(), 3);
    assert_eq!(ui.get_import_title(), "Night 2");
    assert!(shelf.get_audio_note().contains("New title"));
    ui.invoke_studio_page(9);
    reader.operation(&ui, "volumes-translate:1")?;
    while ui.get_busy() {
        reader.handle(&ui, rx.recv_timeout(Duration::from_secs(20))?);
    }
    assert_eq!(ui.get_panel(), 4);
    assert_eq!(ui.get_translation_title(), "Night 2");
    assert!(shelf.get_translation_note().contains("New title"));
    assert!(reader.studio.work.queue()?.snapshot()?.jobs.is_empty());
    Ok(())
}

#[test]
fn epub_selection_applies_to_each_book_and_survives_queue_restart() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let (ui, mut reader, rx) = make_test_reader(root)?;
    let paths = vec![sample(root, "Book One")?, sample(root, "Book Two")?];
    ui.invoke_studio_page(1);
    let ctx = test_ctx(root);
    reader.finish(
        &ui,
        Ok(Outcome::SelectedFiles(incoming::Selection::inspect(
            paths.clone(),
            &ctx,
        )?)),
    );
    assert!(ui.get_can_choose_chapters());
    reader.operation(&ui, "epub-choose")?;
    wait(&ui, &mut reader, &rx)?;
    assert_eq!(ui.get_epub_total(), 2);
    reader.operation(&ui, "epub-none")?;
    assert!(!ui.get_epub_valid());
    reader.operation(&ui, "epub-toggle:1")?;
    assert!(ui.get_epub_valid());
    reader.operation(&ui, "epub-next")?;
    reader.operation(&ui, "epub-toggle:1")?;
    reader.operation(&ui, "epub-prev")?;
    assert_eq!(
        ui.get_epub_checked().iter().collect::<Vec<_>>(),
        [false, true, false]
    );
    reader.operation(&ui, "epub-apply")?;
    assert_eq!(ui.get_audio_chapter_count(), 3);
    reader.operation(&ui, "epub-choose")?;
    wait(&ui, &mut reader, &rx)?;
    reader.operation(&ui, "epub-all")?;
    reader.operation(&ui, "epub-close")?;
    let selected = reader.studio.epub.selected.clone();
    assert_eq!(selected[&paths[0]].1, [2]);
    assert_eq!(selected[&paths[1]].1, [1, 3]);
    let q = reader.studio.work.queue()?.clone();
    let errors = Batch {
        selections: selected.clone(),
        sources: paths.clone(),
        recipe: recipe(root),
        project: None,
        ocr: false,
    }
    .enqueue(&ctx, &q)?;
    assert!(errors.is_empty(), "{errors:?}");
    drop(reader);
    drop(q);
    let q = Queue::open(root)?;
    let jobs = q.snapshot()?.jobs;
    assert_eq!(jobs.len(), 2);
    for (job, ids) in jobs.iter().zip([vec![2], vec![1, 3]]) {
        let plan: Plan = serde_json::from_str(&job.payload_json)?;
        assert_eq!(
            plan.task()?
                .book
                .chapters
                .iter()
                .map(|c| c.id)
                .collect::<Vec<_>>(),
            ids
        );
        assert_eq!(production::open_project(&plan.project)?.chapters.len(), 3);
    }
    fs::write(&paths[0], b"changed")?;
    assert!(recipe(root).select_chapters(&paths[0], &selected).is_err());
    Ok(())
}

#[test]
fn epub_drop_during_active_and_paused_audio_keeps_current_worker() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let (ui, mut reader, rx) = make_test_reader(root)?;
    let ctx = test_ctx(root);
    let q = reader.studio.work.queue()?.clone();
    Batch {
        selections: Default::default(),
        sources: vec![sample(root, "Original")?],
        recipe: recipe(root),
        project: None,
        ocr: false,
    }
    .enqueue(&ctx, &q)?;
    let job = q.claim_next()?.unwrap();
    reader.studio.work.running = Some(job.clone());
    let ctrl = reader.studio.control.clone();
    ui.invoke_studio_page(1);
    ui.set_import_step(2);
    ui.set_import_title("Original".into());
    ui.set_creating(true);
    ui.set_busy(true);
    ui.set_interruptible(true);
    ui.set_progress(0.42);
    reader.studio.work.refresh(&ui)?;
    for (paused, title) in [(false, "Another"), (true, "More")] {
        if paused {
            reader.operation(&ui, "pause")?;
        }
        assert!(accepts_book_drop(&ui));
        reader.handle(&ui, Event::Dropped(vec![sample(root, title)?]));
        wait(&ui, &mut reader, &rx)?;
        assert!(ui.get_epub_open());
        assert_eq!(ui.get_epub_count(), 3);
        reader.operation(&ui, "epub-toggle:0")?;
        reader.operation(&ui, "epub-apply")?;
        wait(&ui, &mut reader, &rx)?;
        assert!(!ui.get_epub_open());
        assert!(ui.get_busy());
        assert_eq!(ui.get_paused(), paused);
        assert_eq!(ui.get_progress(), 0.42);
        assert_eq!(ui.get_import_title(), "Original");
        assert!(Arc::ptr_eq(&ctrl, &reader.studio.control));
        assert_eq!(ctrl.pause.load(Ordering::Acquire), paused);
        assert_eq!(q.get(job.id)?.unwrap(), job);
        let added = q.snapshot()?.jobs.pop().unwrap();
        assert_eq!(added.state, JobState::Queued);
        let plan: Plan = serde_json::from_str(&added.payload_json)?;
        assert_eq!(plan.recipe.chapters, Some(vec![2, 3]));
        assert_eq!(plan.recipe.voice, "sample");
    }
    assert_eq!(q.snapshot()?.jobs.len(), 3);
    assert!(!root.join("ai-trial").exists());
    Ok(())
}

#[test]
fn ensemble_prescan_only_receives_selected_chapters() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let path = root.join("subset.epub");
    write_sample_epub(
        &path,
        "Subset",
        "en",
        &[
            ("First", "<p>Omitted introduction.</p>"),
            ("Second", "<p>Selected passage about Mira.</p>"),
            ("Third", "<p>Omitted afterword.</p>"),
        ],
        false,
        false,
    )?;
    let input = analysis::Prepared::open(&path, root)?.for_audio(Some(&[2]))?;
    let server = FakeServer::spawn(vec![
        FakeReply::Json(
            serde_json::json!({"new_or_updated_characters":[{"id":"char_mira","canonical_name":"Mira","aliases":[],"gender":"female","traits":"","evidence":[{"chapter":2,"quote":"Selected passage about Mira."}]}],"chapter_povs":[{"chapter":2,"pov_type":"third_person","pov_character_id":null}]}),
            None,
        ),
        FakeReply::Json(
            serde_json::json!({"segments":[{"first":1,"last":1,"type":"narration","speaker_id":"n"}],"temp_entities":[]}),
            None,
        ),
    ])?;
    let project = casting::analyze(
        &test_ctx(root),
        input,
        test_options(server.endpoint.clone(), "en", "en"),
        None,
    )?;
    assert_eq!(server.call_count(), 2);
    for request in server.requests.lock().unwrap().iter() {
        let body = request.to_string();
        assert!(body.contains("Selected passage"));
        assert!(!body.contains("Omitted introduction") && !body.contains("Omitted afterword"));
    }
    server.join();
    let mut book = production::open_project(&project)?;
    let mut r = recipe(root);
    r.chapters = Some(vec![2]);
    let before = book.revision_digest()?;
    let (directory, counts) = casting::cast_input(&test_ctx(root), &book, &r, &book.languages[0])?;
    let directory = directory.unwrap();
    assert_eq!(directory.people().len(), 1);
    assert_eq!(counts.values().sum::<usize>(), 1);
    // Import a pre-series book with a saved cast, then resolve it in another volume.
    let src = crate::series::Source::project(&book)?;
    let next = crate::series::Source {
        key: "next".into(),
        title: "Next".into(),
        project: None,
    };
    let id = crate::series::attach(
        root,
        None,
        "Mira",
        1,
        &[src.clone(), next],
        &Default::default(),
    )?;
    let key = crate::series::Link {
        id,
        number: 1,
        key: src.key,
    };
    let role = directory.people()[0].voice_role.clone();
    local::save_cast(
        root,
        &book,
        0,
        &r.engine,
        &local::Casting {
            voice: "storyteller".into(),
            speakers: format!("{role} = mira"),
            locked: true,
        },
        None,
        false,
    )?;
    crate::series::seed(root, &key, &book, r.clone())?;
    let mut second = r.clone();
    crate::series::bind(root, &mut second, "next", None)?;
    let inherited = crate::series::prepare(
        &test_ctx(root),
        &test_options("http://127.0.0.1:1".into(), "en", "en"),
        &book,
        &second,
        directory.people(),
    )?;
    assert_eq!(inherited.roles[&role].voice, "mira");
    assert!(inherited.roles[&role].locked);
    assert_eq!(inherited.roles[""].voice, "storyteller");
    assert!(inherited.reserved.contains("mira"));
    let stored = crate::series::list(root)?.pop().unwrap();
    let mut changed = inherited.roles[&role].clone();
    changed.voice = "new-mira".into();
    changed.only = true;
    let jobs = crate::series::rebuilds(root, &stored, stored.volumes[&1].roles[&role], &changed)?;
    assert_eq!(jobs.len(), 1);
    let replacement: Plan = serde_json::from_str(&jobs[0].payload_json)?;
    assert_eq!(replacement.recipe.roles[&role], "new-mira");
    assert!(!replacement.destination.exists());
    assert_eq!(book.revision_digest()?, before);
    r.filter_book(&mut book)?;
    assert_eq!(book.chapters.len(), 1);
    assert_eq!(book.chapters[0].id, 2);
    Ok(())
}

#[test]
fn epub_append_uses_new_ensemble_and_translation_ids_without_retry() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let ctx = test_ctx(root);
    let q = Queue::open(root)?;
    let source = sample(root, "First")?;
    let target = sample(root, "Second")?;
    let profiles = ("a".repeat(64), "b".repeat(64));
    let first = ensemble::translated_job(
        &ctx,
        source.clone(),
        recipe(root),
        profiles.clone(),
        1,
        "First",
    )?;
    let initial = q.enqueue(first)?;
    let hash = analysis::fingerprint(&target)?;
    let selected = ChapterSelections::from([(target.clone(), (hash.clone(), vec![2]))]);
    Settings::from_job(&initial)?.enqueue(&ctx, &q, selected, vec![target.clone()])?;
    let second = q.snapshot()?.jobs.pop().unwrap();
    assert_eq!(second.project_id, hash);
    let (r, connections, _) = ensemble::settings(&second)?;
    assert_eq!(connections, profiles);
    assert_eq!(r.chapters, Some(vec![2]));
    let spec = TranslationSpec {
        input: Arc::new(analysis::Prepared::open(&source, root)?),
        options: test_options("http://127.0.0.1:1/v1".into(), "vi", "en"),
        connection_name: None,
        style: direct::preset(0, ""),
        glossary: vec![],
        export_epub: false,
        output_dir: None,
        auto_audio: false,
        multi_voice: false,
        retry: None,
    };
    let (plan, total) = TranslationPlan::prepare(&spec, &ctx)?;
    let first = plan.enqueue(&q, total)?;
    let choice = BookChoice::read(
        target.clone(),
        true,
        (false, false, false),
        &Default::default(),
    )?;
    let ids = vec![choice.rows[1].0];
    let selected = ChapterSelections::from([(target.clone(), (hash.clone(), ids.clone()))]);
    Settings::from_job(&first)?.enqueue(&ctx, &q, selected, vec![target])?;
    let second = q.snapshot()?.jobs.pop().unwrap();
    let new: TranslationPlan = serde_json::from_str(&second.payload_json)?;
    assert_eq!(new.source_hash, hash);
    assert_ne!(new.run_id, plan.run_id);
    assert_eq!(new.selected_chapters, Some(vec![ids[0] as usize]));
    assert!(new.retry.is_none());
    assert!(!root.join("ai-trial").exists());
    Ok(())
}
