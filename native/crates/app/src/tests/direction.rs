use super::*;
use rusqlite::Connection;
use std::{fs, path::Path};

fn script(root: &Path) -> Result<Book> {
    let folder = root.join("Books");
    fs::create_dir(&folder)?;
    let source = root.join("The Coastal Lighthouse.txt");
    fs::write(&source, "Light the beacon. I saw the boat. We waited.")?;
    let project = reader_importer::import_book(&source, &folder, "en", "vi")?;
    let db = Connection::open(project.join("project.db"))?;
    db.execute_batch("INSERT INTO settings VALUES('native_workspace','analysis-v1'),('native_production',lower(hex(randomblob(32))));
        INSERT INTO characters(id,name,public_id,gender,traits) VALUES(1,'Nora','char_nora','female',''),(2,'Oliver','char_oliver','male','');
        INSERT INTO aliases VALUES('Nora','nora',1),('Oliver','oliver',2);
        INSERT INTO spans(id,chapter,start,end,role,character,segment_type,speaker_id,emotion) VALUES
         (1,1,0,18,'character',1,'dialogue','char_nora','neutral'),
         (2,1,18,34,'narrator',NULL,'narration','SYS_NARRATOR',''),
         (3,1,34,44,'narrator',NULL,'narration','SYS_NARRATOR','');
        UPDATE spans SET addressee_kind='character',addressee=2 WHERE id=1;
        INSERT INTO translations VALUES(1,'vi','Bật đèn.','Thắp đèn đi! 🌊 ',0),(2,'vi','Tôi thấy con thuyền. ',NULL,0),(3,'vi','Chúng tôi đợi.',NULL,0),(1,'fr','Allume le phare.',NULL,0);
        INSERT INTO chapter_povs VALUES(1,'third_person',NULL);
        INSERT INTO audio VALUES(1,'original','a',1),(1,'vi','b',1),(1,'fr','c',1);")?;
    drop(db);
    Ok(library(&folder)?.books.remove(0))
}

#[test]
fn address_rules_only_invalidate_generated_lines_with_changed_terms() -> Result<()> {
    use reader_storage::editing::{AddressScope::*, AddressTerms};
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let book = script(root)?;
    let path = book.project_root()?.join("project.db");
    let execute = |sql: &str| -> Result<()> {
        Connection::open(&path)?.execute_batch(sql)?;
        Ok(())
    };
    execute("UPDATE spans SET role='character',character=1,segment_type='dialogue',speaker_id='char_nora',addressee_kind='character',addressee=2 WHERE id IN (2,3);
        INSERT INTO reading_pauses VALUES(1,'vi',2,1,'longer'),(1,'vi',3,1,'shorter');")?;
    let line = |id| book.direction(root, 1, id, "vi");
    let terms = |word: &str, approved| AddressTerms {
        self_term: word.into(),
        address_term: "anh".into(),
        note: String::new(),
        approved,
    };
    let reset = || execute("UPDATE translations SET stale=0; UPDATE audio SET current=1;");
    let stale = || -> Result<Vec<i64>> {
        let db = Connection::open(&path)?;
        assert!(!db.prepare("SELECT 1 FROM translations WHERE stale=1 AND (edited IS NOT NULL OR language<>'vi')")?.exists([])?);
        assert!(
            !db.prepare("SELECT 1 FROM audio WHERE version<>'vi' AND current=0")?
                .exists([])?
        );
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
        Ok(db
            .prepare("SELECT span FROM translations WHERE stale=1 ORDER BY span")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    };
    assert!(!book.direction(root, 1, 1, "original")?.can_address());
    let prior = line(1)?;
    let draft = terms("tôi", false);
    assert!(
        prior
            .save_address(root, Default, Some(draft.clone()))?
            .unwrap()
            .is_file()
    );
    assert!(stale()?.is_empty());
    assert!(prior.save_address(root, Default, None).is_err());
    assert!(line(1)?.save_address(root, Default, Some(draft))?.is_none());
    line(3)?.save_address(root, Passage, Some(terms("mình", true)))?;
    assert_eq!(stale()?, [3]);
    assert_eq!(
        Connection::open(&path)?.query_row("SELECT unit FROM reading_pauses", [], |r| r
            .get::<_, i64>(0))?,
        2
    );
    reset()?;
    line(2)?.save_address(root, FromHere, Some(terms("em", true)))?;
    assert_eq!(stale()?, [2]);
    reset()?;
    line(1)?.save_address(root, Default, Some(terms("tôi", true)))?;
    assert!(stale()?.is_empty());
    line(3)?.save_address(root, Passage, None)?;
    assert_eq!(stale()?, [3]);
    reset()?;
    line(2)?.save_address(root, FromHere, None)?;
    assert_eq!(stale()?, [2, 3]);
    assert_eq!(line(1)?.text, "Thắp đèn đi! 🌊 ");
    assert_eq!(line(1)?.address(Default), Some(&terms("tôi", true)));
    Ok(())
}

#[test]
fn direction_preserves_text_locks_and_independent_editions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let book = script(root)?;
    let path = book.project_root()?.join("project.db");
    let translated = || book.direction(root, 1, 1, "vi");
    let initial = translated()?;
    assert_eq!(initial.draft().listener, "char_oliver");
    assert!(book.direction(&root.join("Books"), 1, 1, "vi").is_err());
    assert!(initial.save(root, initial.draft())?.is_none());
    let mut draft = initial.draft();
    draft.speaker = "char_oliver".into();
    assert!(initial.save(root, draft.clone()).is_err());
    assert!(!book.project_root()?.join(".native-backups").exists());
    let key = |lang: &str| -> Result<_> {
        Ok(renders::key(
            &book.cache_id(1),
            lang,
            &book.read_parts(1, lang)?.0,
        ))
    };
    let before = key("vi")?;
    let source = key("original")?;
    let mut gap = initial.draft();
    gap.pause = "longer".into();
    let backup = initial.save(root, gap.clone())?.unwrap();
    assert!(backup.exists());
    assert!(initial.save(root, gap).is_err());
    assert_ne!(key("vi")?, before);
    assert_eq!(key("original")?, source);
    let db = Connection::open(&path)?;
    assert_eq!(
        db.query_row("SELECT sum(current) FROM audio", [], |r| r.get::<_, i64>(0))?,
        2
    );
    assert_eq!(
        db.query_row(
            "SELECT offset FROM reading_pauses WHERE unit=1 AND version='vi'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        "Thắp đèn đi! 🌊".chars().count() as i64
    );
    drop(db);
    let rows = book.read_parts(1, "vi")?.0;
    let mut text = String::new();
    let ends: Vec<_> = rows
        .iter()
        .map(|r| {
            text.push_str(r.translation.as_ref().unwrap());
            text.len()
        })
        .collect();
    let parts = narration::parts(&text, &ends, &rows, false, narration::Pauses::Minimum(0))?;
    assert_eq!(parts[0].gap, 790);
    let original = book.direction(root, 1, 2, "original")?;
    let mut p = original.draft();
    p.pause = "shorter".into();
    p.speaker = "char_nora".into();
    original.save(root, p)?;
    let chapter = book.direction(root, 1, 3, "vi")?;
    let mut d = chapter.draft();
    d.chapter_pov = true;
    d.speaker = "char_oliver".into();
    chapter.save(root, d)?;
    let rows = book.read_parts(1, "original")?.0;
    assert_eq!(rows[0].speaker, "Nora");
    assert_eq!(rows[1].speaker, "Nora");
    assert_eq!(rows[2].speaker, "Oliver");
    assert_eq!(rows[1].pauses, vec![(15, "shorter".into())]);
    // Python can anchor the same absolute offset to an earlier source unit.
    let db = Connection::open(&path)?;
    db.execute(
        "UPDATE reading_pauses SET unit=0,offset=33 WHERE version='original'",
        [],
    )?;
    drop(db);
    assert_eq!(
        book.read_parts(1, "original")?.0[1].pauses,
        vec![(15, "shorter".into())]
    );
    let anchored = book.direction(root, 1, 2, "original")?;
    let mut auto = anchored.draft();
    assert_eq!(auto.pause, "shorter");
    auto.pause.clear();
    anchored.save(root, auto)?;
    assert!(book.read_parts(1, "original")?.0[1].pauses.is_empty());
    let next = translated()?;
    draft.listener = "self".into();
    draft.emotion = "happy".into();
    draft.pause = "longer".into();
    next.save(root, draft.clone())?;
    assert_eq!(translated()?.draft(), draft);
    let rows = book.read_parts(1, "vi")?.0;
    assert_eq!(rows[0].voice_role(), "Oliver");
    assert_eq!(rows[0].emotion, "happy");
    assert_eq!(rows[0].translation.as_deref(), Some("Thắp đèn đi! 🌊 "));
    assert!(!rows[0].stale);
    assert!(book.read_parts(1, "fr")?.0[0].stale);
    let db = Connection::open(&path)?;
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert!(
        db.prepare(
            "SELECT 1 FROM chapter_povs WHERE chapter=1 AND pov_character_id='char_oliver'"
        )?
        .exists([])?
    );
    assert!(db.prepare("SELECT 1 FROM spans WHERE id=1 AND manual=1 AND addressee_manual=1 AND addressee IS NULL AND character=2")?.exists([])?);
    Ok(())
}

#[test]
fn oversized_terms_fail_before_reserving_a_run_or_sending_a_request() -> Result<()> {
    use reader_storage::editing::{AddressScope, AddressTerms};
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let book = script(root)?;
    book.direction(root, 1, 1, "vi")?.save_address(
        root,
        AddressScope::Default,
        Some(AddressTerms {
            self_term: "🌊".repeat(81),
            address_term: "anh".into(),
            note: String::new(),
            approved: true,
        }),
    )?;
    let prepared = analysis::Prepared::from_book(book.clone(), root)?;
    let api = std::net::TcpListener::bind("127.0.0.1:0")?;
    api.set_nonblocking(true)?;
    let options = analysis::Options {
        endpoint: format!("http://{}/v1", api.local_addr()?),
        model: "fixture".into(),
        target: "vi",
        source_language: "en",
        credential: false,
        streaming: false,
        analysis_only: false,
        schema: true,
        parallel: false,
        send_address: true,
    };
    let ctx = jobs::ContextJob {
        workspace: root.to_owned(),
        language: "en",
        control: Arc::default(),
        tx: None,
    };
    let error = options
        .produce(
            &ctx,
            None,
            Some(&prepared),
            reader_pipeline::StartMode::Continue,
            None,
            Some(&book),
        )
        .err()
        .expect("expected refusal");
    assert!(error.to_string().contains("80"), "{error:#}");
    assert!(!root.join("ai-trial").exists());
    assert!(matches!(api.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    Ok(())
}

#[test]
fn new_interior_pause_uses_the_same_unicode_boundary_as_synthesis() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let book = script(tmp.path())?;
    let text = "Đèn 🌊 sáng. Thuyền về!";
    Connection::open(book.project_root()?.join("project.db"))?.execute(
        "UPDATE translations SET edited=? WHERE span=1 AND language='vi'",
        [text],
    )?;
    let line = book.direction(tmp.path(), 1, 1, "vi")?;
    let ui = software_studio()?;
    crate::direction::show(&ui, &line);
    let marks = ui.get_direction_pauses();
    assert_eq!(marks.row_count(), 1);
    let mut mark = marks.row_data(0).unwrap();
    assert_eq!(mark.offset, "Đèn 🌊 sáng.".chars().count() as i32);
    assert_eq!(mark.level, 0);
    assert_eq!(crate::direction::draft(&ui, &line)?, line.draft());
    mark.level = 2;
    marks.set_row_data(0, mark);
    line.save(tmp.path(), crate::direction::draft(&ui, &line)?)?;
    let rows = book.read_parts(1, "vi")?.0;
    let parts = crate::narration::parts(
        text,
        &[text.len()],
        &rows[..1],
        false,
        crate::narration::Pauses::Minimum(0),
    )?;
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].gap, 740);
    assert_eq!(parts[1].text, "Thuyền về!");
    Ok(())
}

#[test]
fn direction_editor_scene_range_and_interior_pause() -> Result<()> {
    use i_slint_core::accessibility::AccessibilityAction;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let book = script(root)?;
    let path = book.project_root()?.join("project.db");
    Connection::open(&path)?.execute_batch(
        "UPDATE spans SET role='character',character=1,segment_type='dialogue',speaker_id='char_nora',
            addressee_kind='character',addressee=2 WHERE id IN (2,3);
        INSERT INTO reading_pauses VALUES(1,'vi',1,5,'longer');",
    )?;
    let ui = software_studio()?;
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(1060., 680.));
    let _reader = connect_workspace(&ui, Some(root.join("Books")), None, root.into());
    ui.set_en(true);
    ui.show()?;
    let wait = |ready: &dyn Fn() -> bool| {
        let start = Instant::now();
        loop {
            ui.invoke_dispatch();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(70));
            if ready() {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{} · {}",
                ui.get_progress_text(),
                ui.get_message()
            );
            thread::sleep(Duration::from_millis(10));
        }
    };
    let activate =
        |label: &str| info_button(window, label).accessible_action(&AccessibilityAction::Default);
    wait(&|| ui.get_rows().row_count() > 0);
    ui.set_direction_index(0);
    ui.invoke_operation("direction".into());
    wait(&|| ui.get_panel() == 6 && !ui.get_busy());
    assert_eq!(ui.get_direction_passage_names().row_count(), 3);
    assert_eq!(ui.get_direction_pauses().row_count(), 1);
    assert_eq!(ui.get_direction_pauses().row_data(0).unwrap().level, 2);
    window.set_size(slint::LogicalSize::new(1060., 1050.));
    activate("Advanced details · 1");
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(70));
    click_control(window, "Interior pause 1");
    press(&ui, Key::Home);
    press(&ui, Key::DownArrow);
    press(&ui, Key::Return);
    assert_eq!(ui.get_direction_pauses().row_data(0).unwrap().level, 1);
    assert!(ui.get_profile_dirty());
    ctrl(&ui, "s");
    wait(&|| ui.get_panel() == 0 && ui.get_rows().row_count() > 0);
    let db = Connection::open(&path)?;
    assert_eq!(
        db.query_row(
            "SELECT level FROM reading_pauses WHERE chapter=1 AND version='vi' AND unit=1 AND offset=5",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "shorter"
    );
    assert_eq!(
        db.query_row(
            "SELECT current FROM audio WHERE chapter=1 AND version='vi'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    drop(db);

    ui.set_direction_index(0);
    ui.invoke_operation("direction".into());
    wait(&|| ui.get_panel() == 6 && !ui.get_busy());
    activate("Address terms");
    wait(&|| ui.get_address().scope == 2);
    let initial = ui.get_address();
    assert_eq!(
        (initial.start, initial.end, initial.from, initial.to),
        (0, 18, 0, 0)
    );
    activate("Advanced details");
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(70));
    click_control(window, "To passage");
    press(&ui, Key::End);
    press(&ui, Key::Return);
    let range = ui.get_address();
    assert_eq!(
        (range.start, range.end, range.from, range.to),
        (0, 44, 0, 2)
    );
    assert!(ui.get_profile_dirty());
    snapshot(&ui, "scene-range-en");
    let mut rule = range;
    rule.first = "em".into();
    rule.second = "anh".into();
    rule.note = "Cảnh".into();
    ui.set_address(rule);
    ctrl(&ui, "s");
    wait(&|| ui.get_panel() == 0 && ui.get_rows().row_count() > 0);
    let terms = reader_storage::editing::AddressTerms {
        self_term: "em".into(),
        address_term: "anh".into(),
        note: "Cảnh".into(),
        approved: true,
    };
    assert_eq!(
        book.direction(root, 1, 1, "vi")?
            .address(reader_storage::editing::AddressScope::Scene { start: 0, end: 44 }),
        Some(&terms)
    );
    let db = Connection::open(&path)?;
    assert!(
        db.query_row(
            "SELECT count(*) FROM translations WHERE span IN (2,3) AND language='vi' AND stale=1",
            [],
            |row| row.get::<_, i64>(0)
        )? == 2
    );
    drop(db);

    ui.set_direction_index(1);
    ui.invoke_operation("direction".into());
    wait(&|| ui.get_panel() == 6 && !ui.get_busy());
    activate("Address terms");
    wait(&|| ui.get_address().scope == 2);
    let inherited = ui.get_address();
    assert_eq!(
        (inherited.start, inherited.end, inherited.from, inherited.to),
        (0, 44, 0, 2)
    );
    assert!(inherited.present && inherited.first == "em" && inherited.second == "anh");
    ui.invoke_operation("cancel-direction".into());
    wait(&|| ui.get_panel() == 0);

    ui.set_direction_index(0);
    ui.invoke_operation("direction".into());
    wait(&|| ui.get_panel() == 6 && !ui.get_busy());
    click_control(window, "Interior pause 1");
    press(&ui, Key::Home);
    press(&ui, Key::Return);
    assert_eq!(ui.get_direction_pauses().row_data(0).unwrap().level, 0);
    ctrl(&ui, "s");
    wait(&|| ui.get_panel() == 0 && ui.get_rows().row_count() > 0);
    assert!(
        !Connection::open(&path)?
            .prepare("SELECT 1 FROM reading_pauses WHERE version='vi' AND unit=1 AND offset=5")?
            .exists([])?
    );
    ui.hide()?;
    Ok(())
}

#[test]
fn direction_editor_keyboard_and_dirty_guard() -> Result<()> {
    use i_slint_core::accessibility::AccessibilityAction;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let book = script(root)?;
    Connection::open(book.project_root()?.join("project.db"))?
        .execute_batch("INSERT INTO reading_pauses VALUES(1,'vi',1,4,'longer')")?;
    let ui = software_studio()?;
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(1060., 680.));
    let _reader = connect_workspace(&ui, Some(root.join("Books")), None, root.into());
    ui.set_en(true);
    ui.show()?;
    let wait = |ready: &dyn Fn() -> bool| {
        let start = Instant::now();
        loop {
            ui.invoke_dispatch();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(70));
            if ready() {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{} · {}",
                ui.get_progress_text(),
                ui.get_message()
            );
            thread::sleep(Duration::from_millis(10));
        }
    };
    wait(&|| ui.get_rows().row_count() > 0);
    assert!(ui.get_rows().row_data(0).unwrap().directable);
    ui.set_casting("Nora = vi-hue\nOliver = vi".into());
    ui.set_lock_cast(true);
    let activate =
        |label: &str| info_button(window, label).accessible_action(&AccessibilityAction::Default);
    ui.invoke_navigate(1);
    wait(&|| ui.get_panel() == 9 && ui.get_shelf_matches().row_count() == 1);
    assert!(!has_accessible_item(window, "Add volume"));
    shift_f10(&ui);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    activate("Edit content");
    wait(&|| ui.get_panel() == 0 && ui.get_rows().row_count() > 0);
    ui.set_reader_mode(2);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    activate("Passage settings · 1");
    wait(&|| ui.get_panel() == 6 && !ui.get_busy());
    assert_eq!(ui.get_direction().actor, 3, "{}", ui.get_progress_text());
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(950));
    assert!(!ui.get_profile_dirty());
    assert_eq!(ui.get_direction_pauses().row_count(), 1);
    window.set_size(slint::LogicalSize::new(1060., 1050.));
    activate("Advanced details · 1");
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(70));
    click_control(window, "Interior pause 1");
    press(&ui, Key::Home);
    press(&ui, Key::Return);
    assert!(ui.get_profile_dirty());
    click_control(window, "Interior pause 1");
    press(&ui, Key::End);
    press(&ui, Key::Return);
    assert!(!ui.get_profile_dirty());
    snapshot(&ui, "direction-en");
    activate("Address terms");
    wait(&|| ui.get_address().scope == 2);
    activate("Advanced details");
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(70));
    click_control(window, "Rule scope");
    press(&ui, Key::Home);
    press(&ui, Key::Return);
    wait(&|| ui.get_address().scope == 0);
    let mut rule = ui.get_address();
    rule.first = "em".into();
    rule.second = "anh".into();
    rule.note = "Đèn biển 🌊".into();
    ui.set_address(rule);
    assert!(ui.get_profile_dirty());
    ui.invoke_studio_page(0);
    assert_eq!(ui.get_panel(), 6);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(950));
    snapshot(&ui, "address-en");
    ctrl(&ui, "s");
    wait(&|| ui.get_panel() == 0 && ui.get_rows().row_count() > 0);
    assert_eq!(
        book.direction(root, 1, 1, "vi")?
            .address(reader_storage::editing::AddressScope::Default)
            .unwrap()
            .self_term,
        "em"
    );
    ui.set_en(false);
    window.set_size(slint::LogicalSize::new(640., 420.));
    ui.set_direction_index(0);
    ui.invoke_operation("direction".into());
    wait(&|| ui.get_panel() == 6 && !ui.get_busy());
    activate("Xưng hô");
    ui.invoke_operation("address-default".into());
    wait(&|| ui.get_address().present);
    assert_eq!(ui.get_address().second, "anh");
    snapshot(&ui, "address-vi");
    activate("Xóa quy tắc này");
    activate("Lưu");
    wait(&|| ui.get_panel() == 0 && ui.get_rows().row_count() > 0);
    assert!(
        book.direction(root, 1, 1, "vi")?
            .address(reader_storage::editing::AddressScope::Default)
            .is_none()
    );
    ui.set_en(true);
    window.set_size(slint::LogicalSize::new(1060., 680.));
    ui.set_direction_index(0);
    ui.invoke_operation("direction".into());
    wait(&|| ui.get_panel() == 6 && !ui.get_busy());
    click_control(window, "Speaker");
    press(&ui, Key::End);
    press(&ui, Key::Return);
    assert!(ui.get_profile_dirty());
    ui.invoke_studio_page(0);
    assert_eq!(ui.get_panel(), 6);
    activate("Save");
    wait(&|| ui.get_failed() && !ui.get_busy());
    assert!(ui.get_progress_text().contains("Self"));
    click_control(window, "Listener");
    press(&ui, Key::Home);
    press(&ui, Key::DownArrow);
    press(&ui, Key::Return);
    click_control(window, "Emotion");
    press(&ui, Key::End);
    press(&ui, Key::Return);
    click_control(window, "Pause");
    press(&ui, Key::End);
    press(&ui, Key::Return);
    ctrl(&ui, "s");
    wait(&|| ui.get_panel() == 0 && ui.get_rows().row_count() > 0);
    assert!(ui.get_lock_cast());
    assert_eq!(ui.get_casting(), "Nora = vi-hue\nOliver = vi");
    assert_eq!(ui.get_rows().row_data(0).unwrap().speaker, "Oliver");
    assert_eq!(book.direction(root, 1, 1, "vi")?.draft().emotion, "angry");
    ui.set_en(false);
    window.set_size(slint::LogicalSize::new(640., 420.));
    ui.set_direction_index(0);
    ui.invoke_operation("direction".into());
    wait(&|| ui.get_panel() == 6 && !ui.get_busy());
    snapshot(&ui, "direction-vi");
    press(&ui, Key::Escape);
    wait(&|| ui.get_panel() == 0);
    ui.set_direction_index(1);
    ui.invoke_operation("direction".into());
    wait(&|| ui.get_panel() == 6 && !ui.get_busy());
    snapshot(&ui, "narrator-vi");
    assert!(!ui.get_is_dialogue());
    activate("Cả chương");
    assert!(ui.get_profile_dirty());
    activate("Bỏ sửa");
    wait(&|| ui.get_panel() == 0);
    assert_eq!(
        book.direction(root, 1, 2, "vi")?.draft().speaker,
        "SYS_NARRATOR"
    );
    ui.invoke_operation("directory".into());
    wait(&|| ui.get_panel() == 5 && !ui.get_busy());
    snapshot(&ui, "profiles-compact-vi");
    activate("Gộp nhân vật…");
    window.set_size(slint::LogicalSize::new(640., 490.));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(70));
    click_control(window, "Nhân vật giữ lại");
    press(&ui, Key::End);
    press(&ui, Key::Return);
    assert_eq!(ui.get_merge_target(), 1);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(950));
    snapshot(&ui, "merge-vi");
    activate("Xác nhận gộp vĩnh viễn");
    activate("Xác nhận gộp");
    wait(&|| !ui.get_busy() && ui.get_failed());
    assert_eq!(book.directory(root)?.people().len(), 2);
    assert!(!ui.get_merge_confirmed());
    activate("Hủy");
    assert!(!ui.get_merging());
    // An explicit second confirmation with compatible assignments succeeds.
    ui.set_casting("Nora = vi\nOliver = vi".into());
    activate("Gộp nhân vật…");
    click_control(window, "Nhân vật giữ lại");
    press(&ui, Key::End);
    press(&ui, Key::Return);
    activate("Xác nhận gộp vĩnh viễn");
    activate("Xác nhận gộp");
    wait(&|| ui.get_panel() == 0 && !ui.get_busy() && ui.get_rows().row_count() > 0);
    assert_eq!(book.directory(root)?.people().len(), 1);
    ui.hide()?;
    Ok(())
}

#[test]
fn direction_merge_checks_all_cast_files_and_references() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let book = script(root)?;
    let path = book.project_root()?.join("project.db");
    let db = Connection::open(&path)?;
    db.execute_batch("INSERT INTO voices VALUES('vieneu','vi','character:1','model','alpha',1),('vieneu','vi','character:2','model','beta',0);
        UPDATE chapter_povs SET pov_type='first_person',pov_character_id='char_nora';
        UPDATE spans SET pov_type='first_person',pov_character_id='char_nora',character=1,speaker_id='char_nora' WHERE id=2;")?;
    drop(db);
    let directory = book.directory(root)?;
    let merge = || local::merge_people(root, &directory, 0, 1, "");
    assert_eq!(merge().err().unwrap().to_string(), "Voice conflict");
    let db = Connection::open(&path)?;
    db.execute("UPDATE voices SET voice='alpha'", [])?;
    drop(db);
    let wrong = local::Casting {
        voice: "vi".into(),
        speakers: "Nora = A\nOliver = B".into(),
        locked: false,
    };
    local::save_cast(root, &book, 1, "kokoro", &wrong, None, false)?;
    assert_eq!(merge().err().unwrap().to_string(), "Voice conflict");
    let same = local::Casting {
        voice: "vi".into(),
        speakers: "Nora = A\nOliver = A".into(),
        locked: true,
    };
    local::save_cast(root, &book, 1, "kokoro", &same, Some(&wrong), false)?;
    assert!(!book.project_root()?.join(".native-backups").exists());
    merge()?;
    assert!(merge().is_err());
    assert_eq!(local::load_cast(root, &book, 1, "kokoro")?, same);
    let next = book.directory(root)?;
    assert_eq!(next.people().len(), 1);
    assert_eq!(next.people()[0].id, "char_oliver");
    assert!(next.people()[0].aliases.contains(&"Nora".to_owned()));
    let db = Connection::open(&path)?;
    for sql in [
        "SELECT 1 FROM spans WHERE id=1 AND character=2 AND speaker_id='char_oliver' AND addressee_kind='self' AND addressee IS NULL",
        "SELECT 1 FROM chapter_povs WHERE pov_character_id='char_oliver'",
        "SELECT 1 FROM translations WHERE span=1 AND language='vi' AND edited='Thắp đèn đi! 🌊 ' AND stale=0",
        "SELECT 1 FROM translations WHERE span=1 AND language='fr' AND stale=1",
        "SELECT 1 FROM voices WHERE role='character:2' AND voice='alpha' AND locked=1",
        "SELECT 1 FROM settings WHERE name='native_merged_id:char_nora' AND value='char_oliver'",
    ] {
        assert!(db.prepare(sql)?.exists([])?, "{sql}");
    }
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    Ok(())
}

#[test]
#[cfg(windows)]
fn append_source_parses_and_preserves_original_bytes() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let folder = root.join("Books");
    fs::create_dir(&folder)?;
    let first = root.join("Coast.txt");
    fs::write(&first, "The first night.")?;
    let project = local::import(root, &first, "en", "en", &Default::default())?;
    let book = library(&folder)?.books.remove(0);
    let versions = local::versions(root, &book, false)?;
    let file = root.join("Tập 2.HTML");
    let raw = "<html><body><p>Đêm thứ hai.</p><script>hidden()</script></body></html>";
    fs::write(&file, raw)?;
    local::append_source(&versions, 1, &file, Some("vi"))?;
    assert!(local::append_source(&versions, 1, &file, Some("vi")).is_err());
    let book = library(&folder)?.books.remove(0);
    let last = book.chapters.last().unwrap();
    assert_eq!(last.source_language, "vi");
    let text = book
        .read_parts(last.id, "original")?
        .0
        .into_iter()
        .map(|r| r.source)
        .collect::<String>();
    assert!(text.contains("Đêm thứ hai.") && !text.contains("hidden"));
    assert_eq!(
        fs::read(project.join("source/volume-0002.html"))?,
        raw.as_bytes()
    );
    Ok(())
}
