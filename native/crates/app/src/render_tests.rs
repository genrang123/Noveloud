use super::{jobs::*, *};
use std::fs;

fn context(root: &std::path::Path) -> ContextJob {
    ContextJob {
        control: Arc::default(),
        tx: None,
        language: "en",
        workspace: root.into(),
    }
}
fn job(book: Book, destination: PathBuf) -> Render {
    Render {
        book: Arc::new(book),
        chapter: 0,
        edition: 0,
        scope: 0,
        format: 2,
        stereo: false,
        markup: false,
        reuse: true,
        preview: false,
        preview_row: None,
        engine: "espeak".into(),
        cuda: false,
        voice: String::new(),
        pause_ms: 0,
        cover: true,
        roles: Default::default(),
        destination,
    }
}
fn vietnamese_epub(path: &std::path::Path) -> Result<()> {
    let script = r#"
from zipfile import ZipFile
from sys import argv
with ZipFile(argv[1], 'w') as z:
    z.writestr('mimetype','application/epub+zip')
    z.writestr('META-INF/container.xml','<container><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>')
    z.writestr('book.opf','<package><metadata><title>Ngọn đèn</title><language>vi-VN</language></metadata><manifest><item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="two.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/><itemref idref="c2"/></spine></package>')
    z.writestr('one.xhtml','<html><body><p>Trời đã tối. Ngọn đèn vừa sáng.</p></body></html>')
    z.writestr('two.xhtml','<html><body><p>Con thuyền đã về bến.</p></body></html>')
"#;
    assert!(
        crate::reference::command()
            .arg("-c")
            .arg(script)
            .arg(path)
            .status()?
            .success()
    );
    Ok(())
}

#[test]
#[ignore = "Requires dev OmniVoice CPU and offline Vietnamese profiles"]
fn ensemble_local_profiles_and_first_person_cast() -> Result<()> {
    run_local_cast(false)
}

#[test]
#[ignore = "Requires dev OmniVoice CPU and offline Vietnamese profiles"]
fn ensemble_local_reserves_the_manually_selected_narrator() -> Result<()> {
    run_local_cast(true)
}

fn run_local_cast(preselected: bool) -> Result<()> {
    use analysis::direct::tests::{FakeReply, FakeServer, test_options};
    use anyhow::Context;
    use serde_json::json;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let ctx = context(root);
    let dev = PathBuf::from(DEV_DATA.expect("requires isolated dev build"));
    let store = reader_speech::PresetStore::new(dev.join("voices"))?;
    let sandbox = reader_speech::PresetStore::new(root.join("voices"))?;
    let mut profiles = store
        .list_user_presets()?
        .into_iter()
        .filter(|p| p.to_base_voice().supports_language("vi"));
    let mut add = |label: &str| -> Result<_> {
        let reference = profiles
            .next()
            .context("Two Vietnamese profiles required")?;
        sandbox.create_user_preset(reader_speech::CreateUserPresetRequest::new(
            label,
            "vi",
            &[&reference.preview],
        ))
    };
    let narrator = add("QA_Narrator_Private")?;
    let chapter = json!({"segments":[{"first":1,"last":1,"type":"narration","speaker_id":"n"}],"temp_entities":[]});
    let api = FakeServer::spawn(vec![
        FakeReply::Json(
            json!({"new_or_updated_characters":[{"id":"char_mira","canonical_name":"Mira","aliases":[],"gender":"female","traits":"","evidence":[{"chapter":1,"quote":"Mira thấy ánh đèn"}]}],"chapter_povs":[{"chapter":1,"pov_type":"third_person","pov_character_id":null},{"chapter":2,"pov_type":"first_person","pov_character_id":"char_mira"}]}),
            None,
        ),
        FakeReply::Json(chapter.clone(), None),
        FakeReply::Json(chapter, None),
        FakeReply::Json(
            if preselected {
                json!({"assignments":[{"role":1,"voice":0,"fit":"missing"}]})
            } else {
                json!({"assignments":[{"role":1,"voice":1,"fit":"match"},{"role":2,"voice":0,"fit":"missing"}]})
            },
            None,
        ),
        FakeReply::Json(
            json!({"assignments":[{"role":1,"voice":2,"fit":"near"}]}),
            None,
        ),
    ])?;
    let opts = || test_options(api.endpoint.clone(), "vi", "vi");
    let path = root.join("story.txt");
    fs::write(
        &path,
        "Chapter 1
Mira thấy ánh đèn.

Chapter 2
Tôi quay về bến.",
    )?;
    let (_, mut plan) = queued_book(root, &narrator.id)?;
    if !preselected {
        plan.recipe.voice.clear();
    }
    let project = casting::analyze(&ctx, analysis::Prepared::open(&path, root)?, opts(), None)?;
    let Outcome::AutoCast(mut cast) = casting::select(
        &ctx,
        project.clone(),
        plan.recipe.clone(),
        (&opts(), &opts()),
        0,
        None,
        None,
    )?
    else {
        panic!()
    };
    assert_eq!(cast.roles.len(), 2);
    assert_eq!(cast.roles[1].name, "Mira");
    assert!(!cast.ready() && cast.reuse().is_err());
    assert_eq!(cast.roles[0].locked, preselected);
    assert_eq!(cast.roles[0].voice, Some(0));
    let first: serde_json::Value = serde_json::from_str(
        api.requests.lock().unwrap()[3]["messages"][1]["content"]
            .as_str()
            .unwrap(),
    )?;
    assert_eq!(
        first["reserved"],
        if preselected { json!([1]) } else { json!([]) }
    );
    assert_eq!(
        first["roles"].as_array().unwrap().len(),
        if preselected { 1 } else { 2 }
    );
    cast.roles[0].locked = true;
    let character = add("ZZ_QA_Private")?;
    let Outcome::AutoCast(revised) = casting::select(
        &ctx,
        project,
        plan.recipe,
        (&opts(), &opts()),
        0,
        Some(&cast),
        None,
    )?
    else {
        panic!()
    };
    assert!(revised.ready() && revised.roles[0].locked && revised.roles[1].near);
    let plan = revised.build(root)?;
    assert_eq!(plan.recipe.voice, narrator.id);
    assert_eq!(plan.recipe.roles.get("Mira"), Some(&character.id));
    assert_eq!(api.call_count(), 5);
    for request in &api.requests.lock().unwrap()[3..] {
        let wire = request.to_string();
        for private in [
            "QA_Narrator_Private",
            "ZZ_QA_Private",
            &character.id,
            &narrator.id,
            ".wav",
            ".epub",
            "voice_dir",
        ] {
            assert!(!wire.contains(private));
        }
        let data: serde_json::Value =
            serde_json::from_str(request["messages"][1]["content"].as_str().unwrap())?;
        assert!(
            data["voices"]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| v["language"] == "vi")
        );
    }
    api.join();
    if preselected {
        // Seed from an already published book. Only the second book's prescan
        // and analysis may contact the local fixture, never voice matching.
        let first = production::open_project(&plan.project)?;
        let src = series::Source::project(&first)?;
        let path = root.join("second.txt");
        fs::write(&path, "Mira về nhà.")?;
        let second = series::Source {
            key: analysis::fingerprint(&path)?,
            title: "Second".into(),
            project: None,
        };
        let sid = series::attach(
            root,
            None,
            "Series",
            1,
            &[src.clone(), second.clone()],
            &Default::default(),
        )?;
        series::seed(
            root,
            &series::Link {
                id: sid,
                number: 1,
                key: src.key,
            },
            &first,
            plan.recipe.clone(),
        )?;
        let server = FakeServer::spawn(vec![
            FakeReply::Json(
                json!({"new_or_updated_characters":[{"id":"char_second","canonical_name":"Mira","aliases":[],"gender":"female","traits":"","evidence":[{"chapter":1,"quote":"Mira về nhà."}]}],"chapter_povs":[{"chapter":1,"pov_type":"first_person","pov_character_id":"char_second"}]}),
                None,
            ),
            FakeReply::Json(
                json!({"segments":[{"first":1,"last":1,"type":"narration","speaker_id":"n"}],"temp_entities":[]}),
                None,
            ),
        ])?;
        let opts = || test_options(server.endpoint.clone(), "vi", "vi");
        let project = casting::analyze(&ctx, analysis::Prepared::open(&path, root)?, opts(), None)?;
        let mut r = plan.recipe;
        r.roles.clear();
        r.voice.clear();
        series::bind(root, &mut r, &second.key, None)?;
        let Outcome::AutoCast(next) =
            casting::select(&ctx, project, r, (&opts(), &opts()), 0, None, None)?
        else {
            panic!()
        };
        assert!(next.ready());
        let final_plan = next.build(root)?;
        assert_eq!(final_plan.recipe.voice, narrator.id);
        assert_eq!(final_plan.recipe.roles.get("Mira"), Some(&character.id));
        assert_eq!(server.call_count(), 2);
        server.join();
    }
    Ok(())
}

fn queued_book(root: &std::path::Path, voice: &str) -> Result<(queue::Queue, production::Plan)> {
    queued_book_on(root, voice, false)
}
fn queued_book_on(
    root: &std::path::Path,
    voice: &str,
    cuda: bool,
) -> Result<(queue::Queue, production::Plan)> {
    let ctx = context(root);
    let source = root.join("Book.epub");
    vietnamese_epub(&source)?;
    let selected = incoming::Selection::inspect(vec![source.clone()], &ctx)?;
    let recipe = production::Recipe {
        folder: root.join("output"),
        engine: OMNI_LOCAL.to_owned(),
        language: "vi".into(),
        voice: voice.into(),
        format: 1,
        split: false,
        stereo: false,
        cuda,
        cover: true,
        markup: false,
        speed: 1.,
        bitrate: 96,
        pause_ms: 250,
        intro: false,
        preface: true,
        notes: false,
        roles: Default::default(),
        chapters: None,
        series: None,
    };
    let q = queue::Queue::open(root)?;
    let errors = production::Batch {
        selections: Default::default(),
        recipe,
        project: None,
        sources: selected.files,
        ocr: false,
    }
    .enqueue(&ctx, &q)?;
    assert!(errors.is_empty(), "{errors:?}");
    let j = q.claim_next()?.unwrap();
    let plan: production::Plan = serde_json::from_str(&j.payload_json)?;
    let task = plan.task()?;
    assert_eq!(task.book.chapters.len(), 2);
    assert_eq!(task.voice, voice);
    assert_eq!(
        incoming::Selection::inspect(vec![source], &ctx)?
            .duplicate
            .as_deref(),
        Some(plan.project.as_path())
    );
    assert!(!plan.destination.exists());
    assert!(!root.join("ai-trial").exists());
    Ok((q, plan))
}
#[test]
fn batch_epub_uses_its_language_without_the_previous_books_voice() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (_, plan) = queued_book(dir.path(), "vi-narrator")?;
    let path = dir.path().join("Book.epub");
    let mut recipe = plan.recipe;
    assert_eq!(recipe.for_source(&path, true)?.voice, "vi-narrator");
    recipe.language = "en".into();
    recipe.voice = "english-narrator".into();
    let item = recipe.for_source(&path, true)?;
    assert_eq!(item.language, "vi");
    assert!(item.voice.is_empty());
    assert_eq!(recipe.for_source(&path, false)?.voice, "english-narrator");
    Ok(())
}

#[test]
fn legacy_omni_jobs_and_locked_cast_use_the_personal_library() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let (_, mut plan) = queued_book(root, "narrator")?;
    plan.recipe.engine = LEGACY_OMNI.into();
    let old: production::Plan = serde_json::from_str(&plan.job("Book")?.payload_json)?;
    let task = old.task()?;
    assert_eq!(task.engine, "omnivoice");
    assert_eq!(task.voice, "narrator");
    let cast = local::Casting {
        voice: "narrator".into(),
        speakers: String::new(),
        locked: true,
    };
    local::save_cast(
        root,
        &task.book,
        task.edition,
        LEGACY_OMNI,
        &cast,
        None,
        false,
    )?;
    assert_eq!(
        local::load_cast(root, &task.book, task.edition, OMNI_LOCAL)?,
        cast
    );
    let mut next = cast.clone();
    next.voice = "another".into();
    assert!(
        local::save_cast(
            root,
            &task.book,
            task.edition,
            OMNI_LOCAL,
            &next,
            Some(&cast),
            false
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn queue_epub_original_edition_survives_exit() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let (q, plan) = queued_book(root, "fixture")?;
    q.pause_for_exit()?;
    drop(q);
    let q = queue::Queue::open(root)?;
    assert!(q.claim_next()?.is_none());
    assert_eq!(q.resume_interrupted()?.len(), 1);
    let j = q.claim_next()?.unwrap();
    let restored: production::Plan = serde_json::from_str(&j.payload_json)?;
    assert_eq!(restored.destination, plan.destination);
    assert_eq!(restored.task()?.book.chapters.len(), 2);
    Ok(())
}
#[test]
#[ignore = "Requires dev OmniVoice CPU, offline profiles and FFmpeg"]
fn queue_epub_omni_m4b_and_numbered_mp3() -> Result<()> {
    run_queued_omni(false)
}
#[test]
#[ignore = "Requires verified managed CUDA environment, dev voices and FFmpeg"]
fn queue_epub_managed_cuda_auto_m4b_and_mp3() -> Result<()> {
    anyhow::ensure!(DEV_DATA.is_some(), "dev only");
    let cuda = model_install::choose_cuda(OMNI_LOCAL, 0);
    assert!(cuda && model_install::cuda::installed(&model_install::root()?));
    run_queued_omni(cuda)
}
fn run_queued_omni(cuda: bool) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let ctx = context(root);
    let dev = PathBuf::from(DEV_DATA.expect("requires isolated dev build"));
    let store = reader_speech::PresetStore::new(dev.join("voices"))?;
    let preset = store
        .list_user_presets()?
        .into_iter()
        .find(|p| p.to_base_voice().supports_language("vi"))
        .unwrap();
    let sandbox = reader_speech::PresetStore::new(root.join("voices"))?;
    let preset = sandbox.create_user_preset(reader_speech::CreateUserPresetRequest::new(
        "Local",
        "vi",
        &[&preset.preview],
    ))?;
    // Reopen a pre-45 job that had no explicit voice and failed on the empty runtime catalog.
    let (q, _) = queued_book_on(root, "", cuda)?;
    let j = &q.snapshot()?.jobs[0];
    assert_eq!(j.subtitle, "omnivoice");
    assert!(q.fail(
        j.id,
        j.generation,
        queue::JobFailure::needs_attention(
            queue::AttentionKind::Other,
            "No omnivoice voice available for language vi"
        )
    )?);
    drop(q);
    let q = queue::Queue::open(root)?;
    assert!(q.resume(j.id)?);
    let resumed = q.claim_next()?.unwrap();
    let plan: production::Plan = serde_json::from_str(&resumed.payload_json)?;
    assert!(plan.recipe.voice.is_empty());
    assert_eq!(plan.task()?.cuda, cuda);
    let Outcome::QuickVoices(rows) = quick::voices(&ctx, LEGACY_OMNI, "vi")? else {
        panic!()
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, preset.id);
    let path = plan.run(&ctx)?;
    let tools = reader_export::AudioTools::default();
    let media = tools.verify(&path, root, &ctx.control.cancel)?;
    assert!(media.duration_seconds > 1.);
    assert_eq!(media.chapters.len(), 2);
    assert!(!root.join("ai-trial").exists());
    let j = &q.snapshot()?.jobs[0];
    assert!(q.done(j.id, j.generation, Some(&serde_json::to_string(&path)?))?);
    let mut recipe = plan.recipe.clone();
    recipe.engine = LEGACY_OMNI.into();
    recipe.voice = preset.id;
    recipe.format = 0;
    recipe.split = true;
    let split = production::Plan::build(recipe, &plan.task()?.book, &plan.edition, None, &[])?;
    let folder = split.run(&ctx)?;
    let mut files = fs::read_dir(&folder)?
        .map(|item| item.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.sort();
    assert_eq!(files.len(), 2);
    for (index, file) in files.iter().enumerate() {
        assert!(
            file.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&format!("{:03}", index + 1))
        );
        assert!(
            tools
                .verify(file, root, &ctx.control.cancel)?
                .duration_seconds
                > 0.
        );
    }
    eprintln!(
        "M4B {:.2}s, {} chapters, {} MP3",
        media.duration_seconds,
        media.chapters.len(),
        files.len()
    );
    Ok(())
}

#[test]
fn first_book_metadata_and_invalid_epub_are_local() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let ctx = context(tmp.path());
    let file = tmp.path().join("demo.EPUB");
    vietnamese_epub(&file)?;
    let pick = incoming::Selection::inspect(vec![file.clone()], &ctx)?;
    assert_eq!(pick.language, Some(0));
    assert_eq!(pick.title, "Ngọn đèn");
    assert_eq!(pick.chapters, 2);
    let review = analysis::Prepared::series(pick.files, tmp.path())?;
    assert!(review.label.contains(" · 2 · "));
    fs::write(&file, "invalid")?;
    let error = incoming::Selection::inspect(vec![file], &ctx)
        .err()
        .unwrap();
    assert!(error.to_string().contains("choose another file"));
    assert!(!tmp.path().join("Books").exists());
    assert!(!tmp.path().join("ai-trial").exists());
    Ok(())
}

#[test]
#[ignore = "Requires offline VieNeu, audio device, FFmpeg and FFprobe"]
fn first_book_vietnamese_preview_and_mp3_without_ai() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let ctx = context(root);
    let source = root.join("Book.epub");
    vietnamese_epub(&source)?;
    let before = fs::read(&source)?;
    let pick = incoming::Selection::inspect(vec![source.clone()], &ctx)?;
    let language = studio::LANGUAGES[pick.language.unwrap()];
    let Outcome::QuickVoices(voices) = quick::voices(&ctx, "vieneu", language)? else {
        panic!()
    };
    let voice = &voices.first().unwrap().0;
    let destination = root.join("Ngọn đèn.mp3");
    let options = || incoming::Audio {
        cuda: false,
        destination: destination.clone(),
        format: 0,
        stereo: false,
        engine: "vieneu".into(),
        voice: voice.clone(),
        markup: false,
    };
    assert!(matches!(
        incoming::preview(
            &ctx,
            pick.files.clone(),
            None,
            language,
            options(),
            false,
            None
        )?,
        Outcome::Preview
    ));
    assert!(!destination.exists());
    let save = || {
        incoming::run(
            &ctx,
            pick.files.clone(),
            None,
            language,
            "en",
            Some(options()),
            false,
        )
    };
    let report = save()?;
    assert_eq!(
        report.saved.as_ref(),
        Some(&destination),
        "{:?}",
        report.errors
    );
    let media =
        reader_export::AudioTools::default().verify(&destination, root, &ctx.control.cancel)?;
    assert!(media.duration_seconds > 1.);
    eprintln!(
        "Vietnamese EPUB preview and MP3 · {:.2}s · {} voices",
        media.duration_seconds,
        voices.len()
    );
    let saved = fs::read(&destination)?;
    let collision = save()?;
    assert!(
        collision.saved.is_none() && collision.completed == 0 && collision.remaining == pick.files
    );
    assert_eq!(fs::read(&destination)?, saved);
    assert_eq!(fs::read(&source)?, before);
    assert!(
        !root.join("Books").exists()
            && !root.join("ai-trial").exists()
            && !root.join("recordings").exists()
    );
    Ok(())
}

#[test]
fn folder_scan_orders_books_and_skips_unrelated_files() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let ctx = context(root);
    fs::create_dir(root.join("private"))?;
    for name in [
        "Tập 10.PDF",
        "Tập 2.txt",
        "Tập 1.zip",
        "private/test.txt",
        "~$Tập 3.docx",
        ".hidden.txt",
        "audio.wav",
        "project.db",
    ] {
        fs::write(root.join(name), "test")?;
    }
    assert_eq!(
        incoming::sources(root, &ctx)?,
        ["Tập 1.zip", "Tập 2.txt", "Tập 10.PDF"].map(|n| root.join(n))
    );
    ctx.control.cancel.store(true, Ordering::Release);
    assert!(incoming::sources(root, &ctx).is_err());
    Ok(())
}

#[test]
fn import_queue_retains_only_failed_or_cancelled_inputs() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let ctx = context(tmp.path());
    let one = tmp.path().join("Một.html");
    let bad = tmp.path().join("bad.docx");
    let two = tmp.path().join("Hai.txt");
    fs::write(&one, "<h1>Chương 1</h1><p>Đèn biển.</p>")?;
    fs::write(&two, "Chương 1\nXin chào.")?;
    fs::write(&bad, "broken zip")?;
    let import = |files, text| incoming::run(&ctx, files, text, "vi", "en", None, false);
    let report = import(vec![one.clone(), bad.clone(), two.clone()], None)?;
    assert_eq!(report.completed, 2);
    assert_eq!(report.remaining, vec![bad]);
    assert_eq!(report.errors.len(), 1);
    let books = tmp.path().join("Books");
    let html = library(&books)?
        .books
        .into_iter()
        .find(|b| b.belongs_to(report.first.as_ref().unwrap()))
        .unwrap();
    assert_eq!(
        local::versions(tmp.path(), &html, false)?
            .create_project_run(1)?
            .value,
        2
    );
    let text = "Đêm trên biển. [pause:2] Xin chào!";
    let pasted = import(vec![], Some(text.into()))?;
    assert_eq!(
        fs::read_to_string(pasted.first.unwrap().join("source/original.txt"))?,
        text
    );
    assert!(import(vec![], Some(" ".into())).is_err());
    ctx.control.cancel.store(true, Ordering::Release);
    let cancelled = import(vec![one, two], None)?;
    assert!(cancelled.cancelled);
    assert_eq!(cancelled.remaining.len(), 2);
    assert_eq!(library(&books)?.books.len(), 3);
    Ok(())
}

#[test]
#[ignore = "Requires offline eSpeak NG, FFmpeg and FFprobe"]
fn direct_audio_paste_and_multi_file_conversion() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let ctx = context(tmp.path());
    let root = tmp.path();
    let config = |destination| {
        Some(incoming::Audio {
            cuda: false,
            destination,
            format: 5,
            engine: "espeak".into(),
            voice: String::new(),
            stereo: true,
            markup: true,
        })
    };
    let w = worker("espeak", false, &ctx.control.cancel, root)?;
    let catalog = w.voices_for_language("en");
    let voice = &catalog.last().unwrap().id;
    let text = format!("The ship is here.[pause:1.25][voice:{voice}]The sea is calm.[/voice]");
    drop(w);
    let dest = root.join("Pasted.flac");
    let report = incoming::run(
        &ctx,
        vec![],
        Some(text.clone()),
        "en",
        "vi",
        config(dest.clone()),
        false,
    )?;
    assert_eq!(report.completed, 1, "{:?}", report.errors);
    let tools = reader_export::AudioTools::default();
    let sample = tools.verify(&dest, root, &ctx.control.cancel)?;
    assert_eq!(sample.channels, 2);
    let a = root.join("Bờ biển.txt");
    let b = root.join("Moon.html");
    let c = root.join("Moon.txt");
    fs::write(&a, text.replace("[pause:1.25]", "[pause:2.5]"))?;
    fs::write(&b, "<p>Good night.</p>")?;
    fs::write(&c, "No overwrite.")?;
    let report = incoming::run(
        &ctx,
        vec![b, c.clone(), a.clone()],
        None,
        "en",
        "en",
        config(root.into()),
        false,
    )?;
    assert_eq!(report.completed, 2, "{:?}", report.errors);
    assert_eq!(report.remaining, vec![c]);
    let longer = tools.verify(&a.with_extension("flac"), root, &ctx.control.cancel)?;
    assert!((longer.duration_seconds - sample.duration_seconds - 1.25).abs() < 0.001);
    assert!(!root.join("Books").exists() && !root.join("recordings").exists());
    Ok(())
}

#[test]
fn native_version_switch_append_and_restore_preserve_original_versions() -> Result<()> {
    use reader_recovery::{RestoreMode, backup_library, restore_library};
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("Native");
    let books = root.join("Books");
    let source = temp.path().join("Harbor.txt");
    fs::write(&source, "Chapter 1\nLight on the water.")?;
    let path = local::import(&root, &source, "en", "vi", &Default::default())?;
    let load = || -> Result<Book> { Ok(library(&books)?.books.remove(0)) };
    let book = load()?;
    assert!(local::versions(temp.path(), &book, false).is_err());
    assert!(
        reader_versions::DemoVersions::open_native(
            &root,
            &path,
            "novel_00000000000000000000000000000000"
        )
        .is_err()
    );
    let versions = local::versions(&root, &book, false)?;
    assert_eq!(versions.project_runs()?.len(), 1);
    let dirty = path.join("project.db-wal");
    fs::write(&dirty, b"do not recover")?;
    assert!(versions.create_project_run(1).is_err());
    assert_eq!(fs::read(&dirty)?, b"do not recover");
    fs::remove_file(dirty)?;
    assert_eq!(versions.create_volume_run(1, 1)?.value, 2);
    versions.switch_volume_run(1, 1, 1)?;
    versions.set_main_volume_run(1, 1, 2)?;
    let second = temp.path().join("Tập hai.txt");
    fs::write(&second, "Chapter 2\nA returning ship.")?;
    local::append_txt(&versions, 1, &second)?;
    assert!(local::append_txt(&versions, 1, &second).is_err());
    assert_eq!(versions.recover_appends(1)?, 0);
    assert_eq!(load()?.chapters.len(), 2);
    assert_eq!(versions.create_project_run(1)?.value, 2);
    assert_eq!(load()?.run, 2);
    assert!(versions.create_project_run(1).is_err());
    versions.set_main_project_run(2, 2)?;
    versions.switch_project_run(2, 1)?;
    assert_eq!(load()?.run, 1);
    assert_eq!(versions.volume_runs(1, 1)?.len(), 2);
    let backup = temp.path().join("backup");
    let restored = temp.path().join("copy");
    backup_library(&books, &backup)?;
    restore_library(&backup, &restored, RestoreMode::Exact)?;
    let restored_book = library(&restored)?.books.remove(0);
    assert_eq!(restored_book.chapters, load()?.chapters);
    assert!(local::versions(&root, &restored_book, false).is_err());
    Ok(())
}

#[test]
fn import_restore_and_export_text_in_each_language() -> Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = context(root.path());
    let books = root.path().join("Thư viện");
    fs::create_dir(&books)?;
    let source = root.path().join("灯台.txt");
    let value = "The sea speaks. Ha\u{309}i đăng 🌊. 海辺の灯台。";
    fs::write(&source, value)?;
    for language in [
        "vi", "en", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id",
    ] {
        let project = reader_importer::import_book(&source, &books, language, language)?;
        let book = library(&books)?
            .books
            .into_iter()
            .find(|b| b.belongs_to(&project))
            .unwrap();
        assert_eq!(book.chapters[0].source_language, language);
        let render = job(book, root.path().join(format!("{language}.txt")));
        render.run(&ctx)?;
        assert!(fs::read_to_string(&render.destination)?.contains(value));
        assert!(render.run(&ctx).is_err());
    }
    let backup = root.path().join("backup");
    let restored = root.path().join("restored");
    reader_recovery::backup_library(&books, &backup)?;
    reader_recovery::restore_library(&backup, &restored, reader_recovery::RestoreMode::Exact)?;
    assert_eq!(library(&restored)?.books.len(), 14);
    Ok(())
}
#[test]
#[ignore = "Requires the local OmniVoice CUDA runtime and an NVIDIA GPU"]
fn offline_omni_design_and_synthesis() -> Result<()> {
    omni_design_and_synthesis(true)
}

#[test]
#[ignore = "Requires a local OmniVoice runtime with CPU inference support"]
fn offline_omni_cpu_design_and_synthesis() -> Result<()> {
    omni_design_and_synthesis(false)
}

fn omni_design_and_synthesis(cuda: bool) -> Result<()> {
    use reader_speech::CreateVoiceRequest;
    let root = tempfile::tempdir()?;
    let cancel = AtomicBool::new(false);
    let mut omni = worker(OMNI_LOCAL, cuda, &cancel, root.path())?;
    assert!(omni.voices().is_empty());
    let req = CreateVoiceRequest::from_instruct(
        "Mira",
        "en",
        "The harbor was quiet and the moon was bright.",
        "female, young adult, british accent",
    );
    let result = omni.create_voice(req, &cancel)?;
    assert!(
        result
            .preview
            .canonicalize()?
            .starts_with(root.path().canonicalize()?)
    );
    let audio = omni.synthesize(
        "en",
        &result.voice.id,
        "The lantern shone across the water.",
        &root.path().join("new.wav"),
        &cancel,
    )?;
    eprintln!(
        "OmniVoice {} frames {}",
        if cuda { "CUDA" } else { "CPU" },
        audio.wav_info.frame_count
    );
    assert!(audio.wav_info.frame_count > 0);
    omni.close()?;
    let id = &result.voice.id;
    let (_, rev) = voices::inspect(root.path(), id)?;
    let archive = || voices::archive(root.path(), id, &rev, "");
    let lease = voices::lease(root.path(), false)?;
    assert!(archive().is_err());
    drop(lease);
    assert!(voices::archive(root.path(), id, &rev, &format!("Mira = {id}")).is_err());
    let sample = sample::create(root.path(), true)?;
    let db = sample.join("project.db");
    rusqlite::Connection::open(&db)?.execute(
        "INSERT INTO voices VALUES ('omnivoice','en','Mira','test',?,1)",
        [id],
    )?;
    assert!(archive().is_err());
    rusqlite::Connection::open(&db)?.execute("DELETE FROM voices WHERE voice=?", [id])?;
    let book = library(&root.path().join("Books"))?.books.remove(0);
    let mut cast = local::Casting {
        voice: id.clone(),
        speakers: String::new(),
        locked: false,
    };
    local::save_cast(root.path(), &book, 0, OMNI_LOCAL, &cast, None, false)?;
    assert!(archive().is_err());
    let saved = cast.clone();
    cast.voice.clear();
    local::save_cast(
        root.path(),
        &book,
        0,
        OMNI_LOCAL,
        &cast,
        Some(&saved),
        false,
    )?;
    assert!(archive()?.is_dir());
    assert!(voices::inspect(root.path(), id).is_err());
    Ok(())
}

#[test]
#[ignore = "Requires the local VieNeu CUDA runtime and an NVIDIA GPU"]
fn offline_cuda_worker() -> Result<()> {
    let mut cfg =
        reader_speech::discover_engine_config_in(&runtime()?, reader_speech::Engine::VieNeu)?;
    cfg.device = reader_speech::Device::Cuda;
    let cancel = AtomicBool::new(false);
    let tmp = tempfile::tempdir()?;
    let mut worker = reader_speech::TtsWorker::spawn(cfg, &cancel)?;
    assert_eq!(worker.device(), reader_speech::Device::Cuda);
    let audio = worker.synthesize(
        "vi",
        "",
        "Khi đêm xuống, bến đò vắng lặng.",
        &tmp.path().join("cuda.wav"),
        &cancel,
    )?;
    assert!(audio.wav_info.frame_count > 0);
    Ok(())
}

#[test]
fn roles_reject_ambiguous_assignment_and_pause_can_cancel() {
    assert!(roles("Nora = a\n Nora = b").is_err());
    assert_eq!(roles("Nora = vi:001\n").unwrap()["Nora"], "vi:001");
    let control = Arc::new(Control::default());
    control.pause.store(true, Ordering::Release);
    let child = control.clone();
    let wait = thread::spawn(move || child.checkpoint());
    thread::sleep(Duration::from_millis(80));
    assert!(!wait.is_finished());
    control.cancel.store(true, Ordering::Release);
    assert!(wait.join().unwrap().is_err());
}

#[test]
#[ignore = "Requires demo, FFmpeg, FFprobe and offline eSpeak NG"]
fn real_production_journey() -> Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = context(root.path());
    let Outcome::Hardware(report) = super::local::verify_models(&ctx)? else {
        panic!()
    };
    assert!(report.contains("espeak"));
    eprintln!("{report}");
    let sample = PathBuf::from(std::env::var_os("READER_DEMO").unwrap());
    let book = library(&sample)?
        .books
        .into_iter()
        .find(|b| b.run == 2)
        .unwrap();
    let mut render = job(book, root.path().join("merged.m4b"));
    render.edition = render
        .book
        .languages
        .iter()
        .position(|s| s == "en")
        .unwrap();
    render.format = 1;
    render.run(&ctx)?;
    let required = |dest: &PathBuf| -> Result<()> {
        let info = reader_export::AudioTools::default().probe(dest, &ctx.control.cancel)?;
        assert!(info.duration_seconds > 1.);
        eprintln!(
            "{}: {:.2}s",
            dest.file_name().unwrap().to_string_lossy(),
            info.duration_seconds
        );
        Ok(())
    };
    required(&render.destination)?;
    render.reuse = false;
    render.format = 0;
    render.destination = root.path().join("new.mp3");
    render.preview = true;
    render.preview_row = Some(2);
    render.scope = 2;
    assert!(render.run(&ctx).is_err());
    render.scope = 0;
    assert!(matches!(render.run(&ctx)?, Outcome::Preview));
    assert!(!render.destination.exists());
    let cache = rusqlite::Connection::open(root.path().join("clips/receipts.sqlite3"))?;
    assert_eq!(
        cache.query_row("SELECT count(*) FROM clips", [], |r| r.get::<_, i64>(0))?,
        1
    );
    drop(cache);
    render.preview_row = Some(usize::MAX);
    assert!(
        render
            .run(&ctx)
            .err()
            .unwrap()
            .to_string()
            .contains("No readable sample")
    );
    render.preview = false;
    assert!(render.run(&ctx).is_err());
    render.preview_row = None;
    render.run(&ctx)?;
    required(&render.destination)?;
    let id = render.book.chapters[0].id;
    let rows = render.book.read_parts(id, "en")?.0;
    let cache_key = renders::key(&render.book.cache_id(id), "en", &rows);
    assert_eq!(
        renders::load(root.path(), &cache_key, &ctx.control.cancel)?
            .unwrap()
            .timeline
            .cues
            .len(),
        5
    );
    render.edition = render
        .book
        .languages
        .iter()
        .position(|s| s == "vi")
        .unwrap();
    render.engine = "vieneu".into();
    render.format = 1;
    render.destination = root.path().join("tiếng Việt.m4b");
    render.run(&ctx)?;
    required(&render.destination)?;
    let clips = || {
        fs::read_dir(root.path().join("clips"))
            .unwrap()
            .flatten()
            .map(|e| (e.file_name(), e.metadata().unwrap().modified().unwrap()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let prior = clips();
    assert!(prior.len() > 5);
    render.destination = root.path().join("continue.m4b");
    render.run(&ctx)?;
    assert_eq!(prior, clips());
    render.destination = root.path().join("incomplete.txt");
    render.scope = 1;
    render.format = 3;
    assert!(render.run(&ctx).is_err());
    assert!(!render.destination.exists());
    ctx.control.cancel.store(true, Ordering::Release);
    assert!(render.run(&ctx).is_err());
    Ok(())
}
