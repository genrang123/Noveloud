mod direction;
mod migration_ui;
mod shelf_ui;
use super::*;
use slint::{
    Model,
    platform::{Key, WindowEvent},
};
use std::time::Instant;

#[path = "../../../test-support/fixture.rs"]
mod fixture;

// Walk actual accessible items, including any open PopupWindow overlays first.
// ElementHandle queries require Slint debug metadata, which is absent from release builds.
// The same label may appear in navigation and the action bar.
fn bottom_button(window: &slint::Window, label: &str) -> i_slint_core::item_tree::ItemRc {
    button_nearest(window, label, f32::MAX)
}
fn button_nearest(window: &slint::Window, label: &str, y: f32) -> i_slint_core::item_tree::ItemRc {
    use i_slint_core::{
        accessibility::AccessibleStringProperty, item_tree::ItemRc, items::AccessibleRole,
        window::WindowInner,
    };
    let mut actions = Vec::new();
    let _ = ItemRc::new_root(WindowInner::from_pub(window).component()).visit_descendants(|item| {
        if item.is_visible()
            && item.accessible_role() == AccessibleRole::Button
            && item
                .accessible_string_property(AccessibleStringProperty::Label)
                .as_deref()
                == Some(label)
        {
            actions.push(item.clone());
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
    actions
        .into_iter()
        .min_by(|a, b| {
            let distance = |item: &ItemRc| {
                let value = item.map_to_window(item.geometry().center()).y;
                if y == f32::MAX {
                    -value
                } else {
                    (value - y).abs()
                }
            };
            distance(a).total_cmp(&distance(b))
        })
        .expect("Action bar button")
}
pub(super) fn info_button(window: &slint::Window, label: &str) -> i_slint_core::item_tree::ItemRc {
    accessible_item(window, label, None)
}

pub(super) fn has_accessible_item(window: &slint::Window, label: &str) -> bool {
    find_accessible_item(window, label, None).is_some()
}

fn find_accessible_item(
    window: &slint::Window,
    label: &str,
    role: Option<i_slint_core::items::AccessibleRole>,
) -> Option<i_slint_core::item_tree::ItemRc> {
    use i_slint_core::{
        accessibility::AccessibleStringProperty, item_tree::ItemRc, window::WindowInner,
    };
    use std::ops::ControlFlow;
    let inner = WindowInner::from_pub(window);
    let trees: Vec<_> = inner
        .active_popups()
        .iter()
        .rev()
        .map(|popup| popup.component.clone())
        .chain(std::iter::once(inner.component()))
        .collect();
    for tree in trees {
        let found = ItemRc::new_root(tree).visit_descendants(|item| {
            if item.is_visible()
                && role.is_none_or(|r| item.accessible_role() == r)
                && item
                    .accessible_string_property(AccessibleStringProperty::Label)
                    .as_deref()
                    == Some(label)
            {
                ControlFlow::Break(item.clone())
            } else {
                ControlFlow::Continue(())
            }
        });
        if found.is_some() {
            return found;
        }
    }
    None
}

pub(super) fn accessible_item(
    window: &slint::Window,
    label: &str,
    role: Option<i_slint_core::items::AccessibleRole>,
) -> i_slint_core::item_tree::ItemRc {
    find_accessible_item(window, label, role)
        .unwrap_or_else(|| panic!("Missing accessible control {label}"))
}

pub(super) fn pointer_click(
    window: &slint::Window,
    item: &i_slint_core::item_tree::ItemRc,
    button: slint::platform::PointerEventButton,
) {
    let center = item.map_to_window(item.geometry().center());
    let position = slint::LogicalPosition::new(center.x, center.y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

pub(super) fn press(ui: &Studio, text: impl Into<SharedString>) {
    let text = text.into();
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

pub(super) fn ctrl(ui: &Studio, text: impl Into<SharedString>) {
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    press(ui, text);
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
}

pub(super) fn shift_f10(ui: &Studio) {
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Shift.into(),
    });
    press(ui, Key::F10);
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Shift.into(),
    });
}

#[test]
fn equivalent_spellings_match_without_losing_tones() {
    assert_eq!(search_key(" So\u{301}ng "), search_key("SÓNG"));
    assert_ne!(search_key("song"), search_key("Sóng"));
}

#[test]
fn copy_paragraphs_and_compose_text_in_an_isolated_clipboard() {
    use i_slint_core::input::{InternalKeyEvent, KeyEventType};
    i_slint_backend_testing::init_no_event_loop();
    let ui = Studio::new().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1000., 650.));
    ui.set_rows(model(vec![
        Passage {
            editable: true,
            ..Default::default()
        },
        Passage::default(),
    ]));
    ui.invoke_start_edit(0);
    assert!(!ui.get_editing());
    ui.set_can_edit(true);
    ui.set_continuous(true);
    let expected = "Vỏn vẹn một dòng.\n\n海辺の灯台 🌊";
    ui.set_full_translation(expected.into());
    ui.show().unwrap();
    // Focus the translated TextEdit and round-trip through Slint's mock clipboard.
    let position = slint::LogicalPosition::new(850., 275.);
    let button = slint::platform::PointerEventButton::Left;
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    ctrl(&ui, "a");
    ctrl(&ui, "c");
    ui.invoke_start_edit(0);
    ctrl(&ui, "v");
    assert_eq!(ui.get_draft(), expected);
    ctrl(&ui, "a");
    press(&ui, Key::Backspace);
    ui.window()
        .dispatch_event(WindowEvent::internal(InternalKeyEvent {
            event_type: KeyEventType::UpdateComposition,
            preedit_text: "とうだい".into(),
            ..Default::default()
        }));
    assert!(ui.get_draft().is_empty());
    let mut commit = InternalKeyEvent {
        event_type: KeyEventType::CommitComposition,
        ..Default::default()
    };
    commit.key_event.text = "灯台".into();
    ui.window().dispatch_event(WindowEvent::internal(commit));
    assert_eq!(ui.get_draft(), "灯台");
    ui.invoke_finish_edit();
    assert_eq!(ui.get_full_translation(), expected);
    ui.hide().unwrap();
}

#[test]
fn drop_book_choose_read_and_reopen() -> Result<()> {
    let ui = software_studio()?;
    let temp = tempfile::tempdir()?;
    let source = if let Some(path) = std::env::var_os("READER_EPUB_FIXTURE") {
        PathBuf::from(path)
    } else {
        let path = temp.path().join("Ngọn đèn.txt");
        std::fs::write(&path, "Trời đã tối. Ngọn đèn trên bờ đã sáng.")?;
        path
    };
    let original = std::fs::read(&source)?;
    let root = temp.path().join("workspace");
    let (_timer, events) = connect_events(&ui, None, None, root.clone());
    ui.set_engines(Default::default());
    ui.invoke_studio_page(7);
    ui.set_en(true);
    ui.window().set_size(slint::LogicalSize::new(960., 815.));
    ui.show()?;
    let wait = |ready: &dyn Fn() -> bool| {
        let started = Instant::now();
        loop {
            ui.invoke_dispatch();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
            if ready() && !ui.get_busy() {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(90) && !ui.get_failed(),
                "{}",
                ui.get_progress_text()
            );
            thread::sleep(Duration::from_millis(10));
        }
    };
    events.send(Event::Dropped(vec![source.clone()]));
    wait(&|| !ui.get_import_path().is_empty());
    assert_eq!((ui.get_panel(), ui.get_import_step()), (1, 2));
    assert!(!root.join("Books").exists());
    if !ui.get_language_detected() && !ui.get_import_title().is_empty() {
        assert!(has_accessible_item(ui.window(), "Book language"));
    }
    info_button(ui.window(), "Review content")
        .accessible_action(&i_slint_core::accessibility::AccessibilityAction::Default);
    wait(&|| ui.get_panel() == 0 && ui.get_rows().row_count() > 0);
    assert_eq!(library(&root.join("Books"))?.books.len(), 1);
    assert!(std::fs::read(source)? == original);
    assert!(!root.join("ai-trial").exists());
    ui.hide()?;
    Ok(())
}

#[test]
fn import_panel_paste_to_reader_and_restore_output_preferences() -> Result<()> {
    i_slint_backend_testing::init_no_event_loop();
    let tmp = tempfile::tempdir()?;
    let ui = Studio::new()?;
    let _reader = connect_workspace(&ui, None, None, tmp.path().to_owned());
    ui.invoke_studio_page(1);
    ui.set_pasting(true);
    ui.set_source_index(0);
    ui.set_target_index(0);
    let text = "Ngọn đèn bên bờ biển. [pause:2] Trời đã tối.";
    ui.set_pasted_text(text.into());
    ui.invoke_operation("import".into());
    let start = Instant::now();
    while ui.get_rows().row_count() == 0 {
        ui.invoke_dispatch();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{}",
            ui.get_progress_text()
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(ui.get_panel(), 0);
    assert!(!ui.get_busy() && ui.get_pasted_text().is_empty());
    assert_eq!(ui.get_full_source(), text);
    ui.set_engines(model(vec!["espeak".into()]));
    ui.set_engine_index(0);
    ui.set_voices(model(vec!["vi".into(), "vi-hue".into()]));
    ui.set_speakers(model(vec!["Mai".into()]));
    ui.invoke_assign_role("Mai".into(), 2);
    assert!(ui.get_cast_dirty());
    ui.invoke_operation("save-cast".into());
    ui.invoke_dispatch();
    assert!(!ui.get_cast_error(), "{}", ui.get_cast_status());
    assert!(!ui.get_cast_dirty());
    ui.set_casting(Default::default());
    ui.invoke_studio_page(2);
    ui.invoke_operation("load-cast".into());
    ui.invoke_dispatch();
    assert_eq!(ui.get_casting(), "Mai = vi-hue");
    assert!(!ui.get_cast_dirty());
    ui.set_format_index(11);
    ui.set_stereo(true);
    ui.set_markup(true);
    ui.set_reduce_motion(true);
    ui.invoke_operation("preferences".into());
    ui.invoke_dispatch();
    let next = Studio::new()?;
    let _reopen = connect_workspace(&next, None, None, tmp.path().to_owned());
    assert_eq!(next.get_format_index(), 11);
    assert!(next.get_stereo() && !next.get_markup() && next.get_reduce_motion());
    Ok(())
}

fn click_control(window: &slint::Window, label: &str) {
    let item = accessible_item(
        window,
        label,
        Some(i_slint_core::items::AccessibleRole::Combobox),
    );
    let center = item.map_to_window(item.geometry().center());
    let position = slint::LogicalPosition::new(center.x, center.y);
    let button = slint::platform::PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

#[test]
fn sakuga_select_search_cancel_and_commit() -> Result<()> {
    let ui = software_studio()?;
    connect_select(&ui);
    let window = ui.window();
    let popups = || {
        i_slint_core::window::WindowInner::from_pub(window)
            .active_popups()
            .len()
    };
    let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    window.set_size(slint::LogicalSize::new(720., 630.));
    ui.set_en(true);
    ui.set_language_list(model(
        [
            "Tiếng Việt",
            "English",
            "Deutsch",
            "日本語",
            "Italiano",
            "Español",
            "中文",
            "한국어",
            "Français",
            "Português",
            "Tiếng Việt",
        ]
        .map(Into::into)
        .to_vec(),
    ));
    ui.set_source_index(1);
    ui.invoke_studio_page(1);
    ui.show()?;
    ui.set_import_names(model(vec!["Example.txt".into()]));
    ui.set_import_path("Example.txt".into());
    ui.set_language_detected(false);
    ui.set_import_step(1);
    tick();
    snapshot(&ui, "select-before");
    click_control(window, "Book language");
    tick();
    assert_eq!(popups(), 1);
    snapshot(&ui, "select-open");
    press(&ui, Key::End);
    tick();
    assert_eq!(ui.get_source_index(), 1);
    press(&ui, Key::Escape);
    tick();
    assert_eq!(popups(), 0);
    assert_eq!((ui.get_panel(), ui.get_source_index()), (1, 1));
    press(&ui, Key::Return);
    tick();
    assert_eq!(popups(), 1);
    press(&ui, "VIE\u{302}\u{323}T");
    tick();
    snapshot(&ui, "select-filter");
    press(&ui, Key::DownArrow);
    press(&ui, Key::Return);
    tick();
    assert_eq!(ui.get_source_index(), 10);
    assert_eq!(popups(), 0);
    click_control(window, "Book language");
    tick();
    snapshot(&ui, "select-last");
    press(&ui, "not in list");
    tick();
    press(&ui, Key::Return);
    assert_eq!(ui.get_source_index(), 10);
    assert_eq!(popups(), 1);
    press(&ui, Key::Escape);
    quick::bind(&ui);
    ui.set_engines(model(vec!["vieneu".into()]));
    ui.set_source_index(0);
    ui.set_quick_audio(true);
    ui.set_import_step(2);
    window.set_size(slint::LogicalSize::new(1080., 1120.));
    tick();
    info_button(window, "Advanced options")
        .accessible_action(&i_slint_core::accessibility::AccessibilityAction::Default);
    tick();
    click_control(window, "Output format");
    tick();
    press(&ui, "FLAC");
    tick();
    press(&ui, Key::Return);
    assert_eq!(ui.get_quick_format(), 4);
    ui.set_busy(true);
    tick();
    click_control(window, "Output format");
    assert_eq!(popups(), 0);
    ui.hide()?;
    Ok(())
}

#[test]
fn character_directory_preserves_cast_text_audio_and_detects_conflicts() -> Result<()> {
    use i_slint_core::accessibility::AccessibilityAction;
    use reader_storage::editing::ProfileDraft;
    use rusqlite::Connection;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let folder = root.join("Books");
    std::fs::create_dir(&folder)?;
    let source = root.join("The Coastal Lighthouse.txt");
    std::fs::write(&source, "Light the beacon tonight.")?;
    let project = reader_importer::import_book(&source, &folder, "en", "vi")?;
    let path = project.join("project.db");
    let db = Connection::open(&path)?;
    db.execute_batch("INSERT INTO settings VALUES('native_workspace','analysis-v1'),('native_production',lower(hex(randomblob(32))));
        INSERT INTO characters(id,name,public_id,gender,traits) VALUES (1,'Nora','char_nora','female','Keeper of the lighthouse.'),(2,'Oliver','char_oliver','male','');
        INSERT INTO aliases VALUES('Nora','nora',1),('Nori','nori',1),('Oliver','oliver',2),('Đỗ','đỗ',2);
        INSERT INTO spans(id,chapter,start,end,role,character,addressee_kind,addressee) SELECT 1,id,0,length(text),'character',1,'character',2 FROM chapters;
        INSERT INTO translations VALUES(1,'vi','Thắp đèn.','Đêm nay hãy thắp đèn.',0);")?;
    drop(db);
    let book = library(&folder)?.books.remove(0);
    let draft = |name: &str, aliases: &str| ProfileDraft {
        name: name.into(),
        aliases: aliases.into(),
        gender: "female".into(),
        traits: "Keeper of the lighthouse.".into(),
    };
    let external = book.directory(&folder)?;
    assert!(!external.editable());
    assert!(external.save(root, 0, draft("Other", "")).is_err());
    let stale = book.directory(root)?;
    assert!(stale.editable());
    assert_eq!(stale.people()[0].passages, 1);
    let before = book.read(1, "vi")?.rows;
    let key = |rows: &[_]| renders::key(&book.cache_id(1), "vi", rows);
    let cast = local::Casting {
        voice: "vi".into(),
        speakers: "Nora = vi-hue\nOliver = vi".into(),
        locked: true,
    };
    local::save_cast(root, &book, 0, "espeak", &cast, None, false)?;
    let mut page = serde_json::json!({"project_id":"1","expected_run_number":1,"language":"vi","chapter_id":1});
    page["reader_revision"] =
        metadata::chapter_page(&book, 0, 0, &page)?["reader_revision"].clone();
    page["offset"] = serde_json::json!(1);
    assert!(metadata::chapter_page(&book, 0, 0, &page).is_ok());
    let initial = std::fs::read(&path)?;
    for (name, alias) in [
        ("Oliver", ""),
        ("Nora", "Đo\u{302}\u{303}"),
        ("Narrator", ""),
        ("Nora", "SYS_CROWD"),
        ("Nora=bad", ""),
        ("", "Nori"),
    ] {
        assert!(stale.save(root, 0, draft(name, alias)).is_err());
    }
    assert!(stale.save(root, 0, draft("Nora", "Nori"))?.1.is_none());
    assert!(!project.join(".native-backups").exists());
    assert_eq!(initial, std::fs::read(&path)?);
    let backups_dir = project.join(".native-backups");
    std::fs::write(&backups_dir, "blocked")?;
    assert!(stale.save(root, 0, draft("Nora B.", "Nori")).is_err());
    assert_eq!(book.directory(root)?.people(), stale.people());
    std::fs::remove_file(backups_dir)?;
    let ui = software_studio()?;
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(1060., 680.));
    let _reader = connect_workspace(&ui, Some(folder.clone()), None, root.into());
    ui.set_en(true);
    ui.show()?;
    let wait = |ready: &dyn Fn() -> bool| {
        let start = Instant::now();
        loop {
            ui.invoke_dispatch();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(60));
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
    ui.set_casting("Nora = vi-hue\nOliver = vi".into());
    ui.set_lock_cast(true);
    let activate =
        |label: &str| info_button(window, label).accessible_action(&AccessibilityAction::Default);
    activate("Characters");
    wait(&|| ui.get_panel() == 5 && !ui.get_busy());
    assert!(ui.get_directory_editable(), "{}", ui.get_progress_text());
    assert_eq!(ui.get_person_name(), "Nora");
    click_control(window, "Character");
    press(&ui, Key::End);
    press(&ui, Key::Return);
    assert_eq!(ui.get_person_name(), "Oliver");
    click_control(window, "Character");
    press(&ui, Key::Home);
    press(&ui, Key::Return);
    assert_eq!(ui.get_person_aliases(), "Nori");
    ui.set_person_name("Oliver".into());
    ui.invoke_studio_page(0);
    assert!(ui.get_profile_dirty());
    assert_eq!(ui.get_panel(), 5);
    activate("Save profile");
    wait(&|| !ui.get_busy());
    assert!(
        ui.get_failed() && ui.get_profile_dirty(),
        "{}",
        ui.get_progress_text()
    );
    activate("Discard");
    assert_eq!(ui.get_person_name(), "Nora");
    ui.set_person_name("Nora Bennett".into());
    ui.set_person_traits("Keeper of the lighthouse. Quiet and watchful.".into());
    ui.set_person_aliases("Nori\nKeeper\nKEEPER".into());
    activate("Save profile");
    wait(&|| !ui.get_busy());
    assert!(
        !ui.get_failed() && !ui.get_profile_dirty(),
        "{}",
        ui.get_progress_text()
    );
    assert_eq!(ui.get_person_aliases(), "Keeper\nNora\nNori");
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(760));
    snapshot(&ui, "characters-en");
    window.set_size(slint::LogicalSize::new(640., 420.));
    ui.set_en(false);
    snapshot(&ui, "characters-vi");
    activate("‹ Đọc sách");
    wait(&|| ui.get_panel() == 0 && ui.get_rows().row_count() > 0);
    assert_eq!(ui.get_rows().row_data(0).unwrap().speaker, "Nora Bennett");
    assert_eq!(ui.get_speakers().row_data(0).unwrap(), "Nora");
    assert_eq!(ui.get_speaker_labels().row_data(0).unwrap(), "Nora Bennett");
    assert!(ui.get_lock_cast());
    assert_eq!(ui.get_casting(), "Nora = vi-hue\nOliver = vi");
    ui.hide()?;
    let after = book.read(1, "vi")?.rows;
    assert_eq!(key(&before), key(&after));
    assert_eq!(
        after[0].translation.as_deref(),
        Some("Đêm nay hãy thắp đèn.")
    );
    assert_eq!(after[0].voice_role(), "Nora");
    assert!(metadata::chapter_page(&book, 0, 0, &page).is_err());
    let saved = local::load_cast(root, &book, 0, "espeak")?;
    assert_eq!(saved, cast);
    assert_eq!(
        jobs::roles(&saved.speakers)?[after[0].voice_role()],
        "vi-hue"
    );
    assert!(stale.save(root, 1, draft("Oliver", "Ollie")).is_err());
    let backups =
        std::fs::read_dir(project.join(".native-backups"))?.collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(backups.len(), 1);
    let snapshot_db = Connection::open(backups[0].path())?;
    assert_eq!(
        snapshot_db.query_row("SELECT name FROM characters WHERE id=1", [], |r| r
            .get::<_, String>(0))?,
        "Nora"
    );
    let current = book.directory(root)?;
    let (next, _) = current.save(root, 0, draft("Nora B.", "Nori"))?;
    assert_eq!(next.people()[0].voice_role, "Nora");
    assert!(next.save(root, 1, draft("NORA", "")).is_err());
    let db = Connection::open(&path)?;
    assert_eq!(
        db.query_row(
            "SELECT speaker_id,addressee FROM spans WHERE id=1",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        )?,
        ("char_nora".to_string(), 2)
    );
    db.execute(
        "UPDATE settings SET value='import-v1' WHERE name='native_workspace'",
        [],
    )?;
    drop(db);
    assert!(next.save(root, 0, draft("Changed", "")).is_err());
    Ok(())
}

#[test]
fn sakuga_select_speaker_updates_only_the_active_draft() -> Result<()> {
    let ui = software_studio()?;
    i18n::bind(ui.global::<Locale>(), "en");
    ui.set_reader_mode(2);
    connect_select(&ui);
    studio::connect_cast(&ui);
    let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(75));
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(1370., 800.));
    ui.set_en(true);
    ui.set_books(model(vec!["The Coastal Lighthouse".into()]));
    ui.set_book_index(0);
    ui.set_book_name("The Coastal Lighthouse".into());
    ui.set_chapter_name("The letter in the bottle".into());
    ui.set_chapters(model(vec!["01.01   The letter in the bottle".into()]));
    ui.set_chapter_index(0);
    ui.set_original(true);
    ui.set_source_code("EN".into());
    ui.set_editions(model(vec!["English".into()]));
    ui.set_edition_index(0);
    ui.set_engines(model(vec!["espeak".into()]));
    ui.set_rows(model(vec![
        Passage {
            speaker: "Narrator".into(),
            source: "Nora unfolded the letter. Just one line.".into(),
            ..Default::default()
        },
        Passage {
            speaker: "Nora".into(),
            role_key: "Nora".into(),
            source: "Light the beacon tonight.".into(),
            ..Default::default()
        },
    ]));
    ui.set_speakers(model(vec!["Narrator".into(), "Nora".into()]));
    ui.set_voices(model(vec!["en-us".into(), "en-gb".into(), "en-sc".into()]));
    ui.set_casting("Oliver = en-gb\nNarrator = en-us".into());
    ui.show()?;
    ui.invoke_studio_page(2);
    window.set_size(slint::LogicalSize::new(1000., 1320.));
    tick();
    snapshot(&ui, "cast-table");
    ui.invoke_studio_page(0);
    window.set_size(slint::LogicalSize::new(1370., 800.));
    tick();
    click_control(window, "Voice · Nora");
    tick();
    press(&ui, Key::End);
    tick();
    snapshot(&ui, "speaker-menu");
    press(&ui, Key::Return);
    tick();
    assert_eq!(
        ui.get_casting(),
        "Oliver = en-gb\nNarrator = en-us\nNora = en-sc"
    );
    snapshot(&ui, "speaker-draft");
    window.set_size(slint::LogicalSize::new(1230., 420.));
    ui.set_en(false);
    tick();
    snapshot(&ui, "speaker-short");
    ui.set_en(true);
    window.set_size(slint::LogicalSize::new(1370., 800.));
    tick();
    ui.set_lock_cast(true);
    ui.invoke_assign_role("Nora".into(), 1);
    assert!(ui.get_casting().ends_with("Nora = en-sc"));
    ui.set_lock_cast(false);
    ui.invoke_assign_role("Nora".into(), 99);
    ui.invoke_assign_role("Oliver".into(), 1);
    assert_eq!(
        ui.get_casting(),
        "Oliver = en-gb\nNarrator = en-us\nNora = en-sc"
    );
    // The per-passage selector must keep addressing the original cast after a rename.
    let mut row = ui.get_rows().row_data(1).unwrap();
    row.speaker = "Nora Green".into();
    ui.get_rows().set_row_data(1, row);
    tick();
    click_control(window, "Voice · Nora Green");
    tick();
    press(&ui, Key::Home);
    press(&ui, Key::Return);
    tick();
    assert_eq!(
        ui.get_casting().trim_end(),
        "Oliver = en-gb\nNarrator = en-us"
    );
    ui.set_casting("Nora = a\nNora = b".into());
    ui.invoke_assign_role("Nora".into(), 2);
    assert_eq!(ui.get_casting(), "Nora = a\nNora = b");
    assert!(ui.get_cast_error());
    ui.hide()?;
    Ok(())
}

fn software_studio() -> Result<Studio> {
    use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    Ok(Studio::new()?)
}

#[test]
fn interface_language_picker_switches_all_setup_locales_and_restores_selection() -> Result<()> {
    let ui = software_studio()?;
    let dir = tempfile::tempdir()?;
    let _reader = connect_workspace(&ui, None, None, dir.path().to_owned());
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(960., 790.));
    ui.invoke_navigate(5);
    ui.show()?;
    let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    tick();
    let locale = ui.global::<Locale>();
    let editions = (
        ui.get_source_index(),
        ui.get_target_index(),
        ui.get_default_source(),
        ui.get_default_target(),
    );
    assert_eq!(locale.get_names().row_count(), setup_locale::CODES.len());
    for (index, &code) in setup_locale::CODES.iter().enumerate() {
        let label = tr(&ui, "Ngôn ngữ giao diện", "Interface language");
        click_control(window, &label);
        tick();
        if index == 2 {
            snapshot(&ui, "languages-open");
        }
        press(&ui, Key::Home);
        for _ in 0..index {
            press(&ui, Key::DownArrow);
        }
        press(&ui, Key::Return);
        tick();
        assert_eq!(locale.get_current(), index as i32, "{code}");
        assert_eq!(locale.get_family(), setup_locale::font(code));
        assert_eq!(
            locale.get_names().row_data(index).unwrap(),
            setup_locale::text(code, "name")
        );
        assert_eq!(
            editions,
            (
                ui.get_source_index(),
                ui.get_target_index(),
                ui.get_default_source(),
                ui.get_default_target(),
            )
        );
        let sample = tr(&ui, "Thử sách mẫu", "Try sample book");
        assert!(!has_accessible_item(window, &sample), "{code}");
        let create_tab = tr(&ui, "Tạo Audio", "Create Audio");
        let translate_tab = tr(&ui, "Dịch truyện", "Translate");
        let library_tab = tr(&ui, "Thư viện", "Library");
        let save_prefs = tr(&ui, "Lưu thay đổi", "Save preferences");
        assert!(code == "en" || translate_tab != "Translate", "{code}");
        info_button(window, &create_tab);
        info_button(window, &translate_tab);
        info_button(window, &library_tab);
        info_button(window, &save_prefs);
        assert_eq!(
            ui.get_message(),
            tr(&ui, "Chưa mở thư viện", "No library open")
        );
        if matches!(code, "de" | "ja" | "th" | "fr") {
            snapshot(&ui, &format!("settings-{code}"));
        }
        ui.invoke_navigate(0);
        tick();
        snapshot(&ui, &format!("welcome-{code}"));
        ui.invoke_navigate(5);
        tick();
    }
    ui.global::<Locale>().invoke_choose(1);
    ui.set_library_path("D:/Noveloud/Data/Books".into());
    tick();
    snapshot(&ui, "settings-example");
    ui.global::<Locale>().invoke_choose(13);
    tick();
    ui.invoke_operation("save-settings".into());
    ui.invoke_dispatch();
    assert_eq!(studio::interface_language(dir.path()), "id");
    let next = Studio::new()?;
    let _again = connect_workspace(&next, None, None, dir.path().to_owned());
    assert_eq!(i18n::code(next.global::<Locale>().get_current()), "id");
    let path = dir.path().join("preferences.json");
    let mut old: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    old.as_object_mut().unwrap().remove("interface_language");
    for (previous, expected) in [(false, "vi"), (true, "en")] {
        old["en"] = previous.into();
        std::fs::write(&path, serde_json::to_vec(&old)?)?;
        assert_eq!(studio::interface_language(dir.path()), expected);
    }
    ui.hide()?;
    Ok(())
}

#[test]
fn first_launch_creates_an_offline_book_and_remembers_language() -> Result<()> {
    let ui = software_studio()?;
    let root = tempfile::tempdir()?;
    let _reader = connect_workspace(&ui, None, None, root.path().to_owned());
    ui.window().set_size(slint::LogicalSize::new(960., 720.));
    ui.invoke_studio_page(7);
    assert_eq!(ui.get_panel(), 1);
    ui.set_en(false);
    ui.show()?;
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(20));
    assert!(!has_accessible_item(ui.window(), "Thử sách mẫu"));
    snapshot(&ui, "welcome-vi");
    ui.set_en(true);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(20));
    assert!(!has_accessible_item(ui.window(), "Try sample book"));
    snapshot(&ui, "welcome-en");
    ui.invoke_navigate(2);
    assert_eq!(ui.get_panel(), 4);
    let brand = info_button(ui.window(), "Noveloud");
    pointer_click(
        ui.window(),
        &brand,
        slint::platform::PointerEventButton::Left,
    );
    assert_eq!(ui.get_panel(), 1);
    ui.invoke_operation("preferences".into());
    ui.invoke_operation("sample".into());
    let started = Instant::now();
    while ui.get_rows().row_count() == 0 {
        ui.invoke_dispatch();
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "{}",
            ui.get_progress_text()
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(ui.get_panel(), 0);
    assert_eq!(ui.get_full_source().as_str(), analysis::SOURCE);
    assert!(!root.path().join("ai-trial").exists());
    let next = Studio::new()?;
    let _again = connect_workspace(&next, None, None, root.path().to_owned());
    assert!(next.get_en());
    ui.hide()?;
    Ok(())
}

#[test]
fn long_voice_lists_reach_the_last_profile() -> Result<()> {
    let ui = software_studio()?;
    let tmp = tempfile::tempdir()?;
    let _reader = connect_workspace(&ui, None, None, tmp.path().into());
    let window = ui.window();
    ui.set_en(true);
    window.set_size(slint::LogicalSize::new(1360., 790.));
    ui.invoke_studio_page(1);
    ui.set_import_names(model(vec!["Light.epub".into()]));
    ui.set_import_path("Light.epub".into());
    ui.set_import_title("Light".into());
    ui.set_quick_audio(true);
    ui.set_import_step(2);
    ui.set_source_index(0);
    ui.set_engines(model(vec!["vieneu".into(), jobs::OMNI_LOCAL.into()]));
    assert_eq!(quick::index(&ui, 0, jobs::LEGACY_OMNI), 1);
    assert_eq!(quick::index(&ui, 0, "omnivoice"), 1);
    ui.set_engines(model(vec![jobs::OMNI_LOCAL.into()]));
    assert_eq!(ui.get_quick_engines().row_count(), 1);
    assert_eq!(ui.get_quick_engines().row_data(0).unwrap(), "OmniVoice");
    ui.set_quick_ids(model((1..=33).map(|i| format!("id-{i}").into()).collect()));
    ui.set_quick_labels(model(
        (1..=33).map(|i| format!("Voice {i:02}").into()).collect(),
    ));
    ui.show()?;
    let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(120));
    tick();
    click_control(window, "Voice");
    tick();
    snapshot(&ui, "voices-start");
    press(&ui, Key::End);
    tick();
    snapshot(&ui, "voices-end");
    press(&ui, Key::Return);
    tick();
    assert_eq!(ui.get_quick_voice(), "id-33");
    ui.invoke_studio_page(13);
    ui.set_profile_items(model(
        (1..=33)
            .map(|i| VoiceProfileItem {
                id: format!("id-{i}").into(),
                name: format!("Voice {i:02}").into(),
                language: "Vietnamese".into(),
                emotions: 4,
                ..Default::default()
            })
            .collect(),
    ));
    ui.set_profile_total_count(33);
    tick();
    snapshot(&ui, "library-start");
    let first = info_button(window, "Play neutral sample · Voice 01");
    let center = first.map_to_window(first.geometry().center());
    let position = slint::LogicalPosition::new(center.x + 60., center.y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    for _ in 0..16 {
        window.dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.,
            delta_y: -240.,
        });
        tick();
    }
    snapshot(&ui, "library-end");
    let last = info_button(window, "Play neutral sample · Voice 33");
    let y = last.map_to_window(last.geometry().center()).y;
    assert!(
        (64.0..716.0).contains(&y),
        "Last voice still offscreen after scrolling: {y}"
    );
    press(&ui, Key::Home);
    tick();
    assert!(first.map_to_window(first.geometry().center()).y > 64.);
    press(&ui, Key::End);
    tick();
    assert!(last.map_to_window(last.geometry().center()).y < 716.);
    ui.hide()?;
    Ok(())
}

#[test]
fn about_has_no_model_button_at_either_width() -> Result<()> {
    let ui = software_studio()?;
    let tmp = tempfile::tempdir()?;
    let _reader = connect_workspace(&ui, None, None, tmp.path().into());
    let window = ui.window();
    let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(120));
    ui.set_en(true);
    ui.show()?;
    for (width, height) in [(1360., 790.), (640., 420.)] {
        window.set_size(slint::LogicalSize::new(width, height));
        ui.invoke_navigate(11);
        tick();
        snapshot(&ui, &format!("about-{width}"));
        assert_eq!((ui.get_panel(), ui.get_settings_section()), (3, 6));
        assert!(!has_accessible_item(window, "Installed models"));
        ui.invoke_navigate(6);
        tick();
        assert!(has_accessible_item(window, "Manage models"));
        assert!(has_accessible_item(window, "Voice library"));
        assert!(!has_accessible_item(window, "Choose voices"));
    }
    ui.hide()?;
    Ok(())
}

#[test]
fn audio_format_preserves_default_and_book_output_folders() -> Result<()> {
    let ui = software_studio()?;
    let tmp = tempfile::tempdir()?;
    let _reader = connect_workspace(&ui, None, None, tmp.path().into());
    ui.invoke_studio_page(1);
    ui.set_quick_audio(true);
    ui.set_import_step(2);
    ui.set_source_index(0);
    ui.set_engines(model(vec!["vieneu".into()]));
    ui.show()?;
    let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(80));
    tick();
    let default = tmp.path().join("Audiobooks");
    let custom = tmp.path().join("Sách riêng");
    let capture = || production::Recipe::capture(&ui);
    assert_eq!(capture()?.folder, default);
    for (format, folder) in [(0, &default), (2, &custom), (4, &custom), (1, &custom)] {
        if format == 2 {
            ui.set_quick_destination(custom.to_string_lossy().as_ref().into());
        }
        ui.set_quick_format(format);
        tick();
        assert_eq!(PathBuf::from(ui.get_quick_destination().as_str()), *folder);
        let recipe = capture()?;
        assert_eq!(recipe.folder, *folder);
        assert_eq!(recipe.split, format == 2);
    }
    ui.set_quick_destination(Default::default());
    assert_eq!(capture()?.folder, default);
    ui.set_prefs_output_dir(custom.to_string_lossy().as_ref().into());
    assert_eq!(capture()?.folder, custom);
    ui.set_quick_destination("relative".into());
    assert!(capture().is_err());
    ui.hide()?;
    Ok(())
}

#[test]
fn import_intents_and_quick_voices_are_independent_of_cast() -> Result<()> {
    let ui = software_studio()?;
    let tmp = tempfile::tempdir()?;
    let _reader = connect_workspace(&ui, None, None, tmp.path().into());
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(960., 815.));
    ui.set_library_path("D:/Noveloud/Data/Books".into());
    ui.set_en(false);
    ui.invoke_studio_page(1);
    ui.set_import_names(model(vec!["Ngọn đèn.epub".into()]));
    ui.set_import_path("Ngọn đèn.epub".into());
    ui.set_import_title("Ngọn đèn".into());
    ui.set_import_chapters(2);
    ui.set_language_detected(true);
    ui.set_can_translate_files(true);
    ui.set_quick_audio(true);
    ui.set_import_step(2);
    ui.set_source_index(0);
    ui.set_engines(model(vec!["espeak".into(), "vieneu".into()]));
    ui.show()?;
    let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(80));
    tick();
    ui.set_casting("Nora = demo".into());
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let out = events.clone();
    ui.on_operation(move |name| out.borrow_mut().push(name.to_string()));
    let click = |name: &str| {
        let item = info_button(window, name);
        pointer_click(window, &item, slint::platform::PointerEventButton::Left);
        tick();
    };
    let activate_footer_create = || {
        bottom_button(window, "Tạo Audio")
            .accessible_action(&i_slint_core::accessibility::AccessibilityAction::Default);
        tick();
    };
    assert!(!ui.get_multi());
    assert_eq!(ui.get_quick_format(), 1);
    snapshot(&ui, "first-library");
    click("Nhiều giọng");
    assert!(ui.get_multi());
    snapshot(&ui, "first-translate");
    activate_footer_create();
    assert_eq!(events.borrow().last().unwrap(), "review-source");
    assert!(!ui.get_ai_consent());
    click("Một giọng");
    assert!(!ui.get_multi());
    assert_eq!(quick::engine(&ui)?, "vieneu");
    click("Nghe thử");
    assert_eq!(events.borrow().last().unwrap(), "quick-preview");
    assert!(ui.get_previewing());
    click("Đổi giọng");
    assert!(!ui.get_previewing());
    assert_eq!(events.borrow().last().unwrap(), "quick-voices");
    ui.set_quick_ids(model(vec!["voice-01".into()]));
    ui.set_quick_labels(model(vec!["Mai".into()]));
    tick();
    click_control(window, "Giọng đọc");
    tick();
    press(&ui, Key::End);
    press(&ui, Key::Return);
    tick();
    assert_eq!(quick::options(&ui)?.voice, "voice-01");
    snapshot(&ui, "first-voice");
    activate_footer_create();
    assert_eq!(events.borrow().last().unwrap(), "import");
    assert!(ui.get_creating());
    ui.set_busy(true);
    ui.set_interruptible(true);
    ui.set_progress(0.4);
    ui.set_progress_text("Chương 2/5 · Đoạn 4/10".into());
    tick();
    snapshot(&ui, "audio-progress");
    click("Hủy tác vụ");
    click("Tiếp tục chạy");
    assert_ne!(events.borrow().last().unwrap(), "cancel");
    ui.set_paused(true);
    ui.set_progress_text("Đã tạm dừng.".into());
    tick();
    snapshot(&ui, "audio-paused");
    ui.set_interruptible(false);
    ui.set_progress_text("Đang dừng…".into());
    tick();
    snapshot(&ui, "audio-stopping");
    ui.set_busy(false);
    ui.set_paused(false);
    ui.set_creating(false);
    ui.set_audio_cancelled(true);
    ui.set_progress_text("Đã dừng. Những đoạn hoàn tất vẫn được giữ.".into());
    tick();
    snapshot(&ui, "audio-cancelled");
    ui.set_audio_cancelled(false);
    ui.set_failed(true);
    ui.set_progress_text("Không có giọng tương thích. Hãy đổi bộ đọc hoặc cài thêm giọng.".into());
    ui.set_technical_error("Fixture · Missing voice".into());
    tick();
    snapshot(&ui, "audio-error");
    ui.set_failed(false);
    ui.set_progress_text(Default::default());
    ui.set_technical_error(Default::default());
    ui.set_source_index(1);
    ui.set_quick_voice(Default::default());
    tick();
    tick();
    assert_eq!(quick::engine(&ui)?, "espeak");
    assert!(ui.get_quick_voice().is_empty());
    assert_eq!(ui.get_casting(), "Nora = demo");
    ui.set_source_index(0);
    ui.set_engines(Default::default());
    tick();
    assert!(quick::options(&ui).is_err());
    snapshot(&ui, "first-install");
    click("Thiếu model TTS");
    assert!(has_accessible_item(window, "Đóng"));
    // The underlying footer has the same text. Activate the dialog's button.
    let close = info_button(window, "Đóng");
    let at = close.map_to_window(close.geometry().center());
    let install = button_nearest(window, "Tải và tiếp tục", at.y);
    pointer_click(window, &install, slint::platform::PointerEventButton::Left);
    tick();
    assert_eq!(events.borrow().last().unwrap(), "install-models");
    window.set_size(slint::LogicalSize::new(640., 600.));
    ui.set_engines(model(vec!["vieneu".into()]));
    tick();
    tick();
    snapshot(&ui, "first-small");
    ui.set_import_names(Default::default());
    ui.set_import_path(Default::default());
    ui.set_import_title(Default::default());
    ui.set_direct_file("Ngọn đèn.m4b".into());
    ui.set_import_step(3);
    tick();
    snapshot(&ui, "first-saved");
    assert!(!tmp.path().join("ai-trial").exists());
    ui.hide()?;
    Ok(())
}

#[test]
fn epub_token_estimate_updates_before_consent() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("The lantern.epub");
    let root = dir.path().join("Studio");
    let fixture = r#"
from zipfile import ZipFile
from sys import argv
with ZipFile(argv[1], 'w') as z:
    z.writestr('mimetype','application/epub+zip')
    z.writestr('META-INF/container.xml','<container><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>')
    z.writestr('book.opf','<package><metadata><title>The lantern</title><creator>River Lin</creator></metadata><manifest><item id="cover" href="cover.png" media-type="image/png" properties="cover-image"/><item id="ch1" href="a.xhtml" media-type="application/xhtml+xml"/><item id="ch2" href="b.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="ch1"/><itemref idref="ch2"/></spine></package>')
    z.write(argv[2], 'cover.png')
    for chapter in ['a','b']:
        z.writestr(chapter+'.xhtml','<html><body><h1>Chapter '+chapter+'</h1>' + '<p>A lantern swayed in the wind. The boat came closer.</p>'*80 + '</body></html>')
"#;
    assert!(
        crate::reference::command()
            .arg("-c")
            .arg(fixture)
            .arg(&file)
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../packaging/art/studio.png"
            ))
            .status()?
            .success()
    );
    let separate = dir.path().join("TestLibrary");
    reader_importer::import_book(&file, &separate, "en", "vi")?;
    assert_eq!(
        library(&separate)?.books[0].author.as_deref(),
        Some("River Lin")
    );
    assert!(shelf::thumbnail(&library(&separate)?.books[0]).is_some());
    let prepared = analysis::Prepared::open(&file, &root)?;
    assert!(prepared.label.contains(" · 2 · "), "{}", prepared.label);
    let ui = software_studio()?;
    let _reader = connect_workspace(&ui, None, None, root.clone());
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(880., 1250.));
    ui.invoke_studio_page(4);
    ui.set_en(false);
    ui.set_source_index(1);
    ui.set_target_index(0);
    ui.set_ai_model("example".into());
    ui.set_ai_url("https://api.example.org/v1".into());
    ui.show()?;
    let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    tick();
    assert!(ui.get_estimate().total.is_empty());
    ui.set_ai_consent(true);
    prepared.show(&ui);
    tick();
    assert!(!ui.get_ai_consent());
    let number = |s: &SharedString| s.replace('\u{202f}', "").parse::<u64>().unwrap();
    let full = ui.get_estimate();
    assert_eq!(
        number(&full.total),
        number(&full.input) + number(&full.output)
    );
    assert!(number(&full.output) > 0);
    snapshot(&ui, "estimate-vi");
    ui.set_ai_price_in("0.4".into());
    ui.set_ai_price_out("1.6".into());
    ui.set_ai_price_date("2026-12-16".into());
    ui.set_ai_price_source("Fixture".into());
    ui.set_ai_fx_rate("25500".into());
    ui.set_ai_fx_date("2026-12-16".into());
    tick();
    assert!(ui.get_ai_summary().row_data(3).unwrap().contains("USD"));
    assert!(ui.get_ai_summary().row_data(4).unwrap().contains('₫'));
    window.set_size(slint::LogicalSize::new(920., 1640.));
    tick();
    snapshot(&ui, "ai-review");
    ui.set_ai_consent(true);
    ui.set_ai_model("second".into());
    tick();
    assert!(!ui.get_ai_consent());
    assert!(ui.get_ai_price_in().is_empty());
    assert!(!ui.get_ai_summary().row_data(3).unwrap().contains("USD"));
    window.set_size(slint::LogicalSize::new(880., 1250.));
    ui.set_en(true);
    tick();
    snapshot(&ui, "estimate-en");
    ui.set_ai_consent(true);
    ui.set_analysis_only(true);
    tick();
    assert!(!ui.get_ai_consent());
    let script = ui.get_estimate();
    assert!(number(&script.total) < number(&full.total));
    ui.set_analysis_only(false);
    ui.set_target_index(1);
    tick();
    assert_eq!(ui.get_estimate().total, script.total);
    ui.set_target_index(0);
    ui.set_start_mode(1);
    tick();
    assert!(number(&ui.get_estimate().total) < number(&full.total));
    window.set_size(slint::LogicalSize::new(640., 760.));
    tick();
    snapshot(&ui, "estimate-compact");
    ui.set_start_mode(0);
    let other = dir.path().join("Small.txt");
    std::fs::write(&other, "A quiet night.")?;
    analysis::Prepared::open(&other, &root)?.show(&ui);
    tick();
    assert!(number(&ui.get_estimate().total) < number(&script.total));
    ui.set_ai_file(Default::default());
    assert!(ui.get_estimate().total.is_empty());
    assert!(!root.join("ai-trial").exists() && !root.join("Books").exists());
    ui.hide()?;
    Ok(())
}

#[test]
fn translation_review_requires_distinct_languages_consent_and_one_dispatch() -> Result<()> {
    use i_slint_core::accessibility::AccessibilityAction;
    let ui = software_studio()?;
    let root = tempfile::tempdir()?;
    let _session = connect_workspace(&ui, None, None, root.path().to_owned());
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(960., 820.));
    ui.set_en(true);
    ui.invoke_navigate(2);
    assert_eq!(ui.get_panel(), 4);
    ui.set_translation_title("The lantern".into());
    ui.set_translation_tokens("~1 200 token · 640 / 560".into());
    ui.set_source_index(1);
    ui.set_target_index(1);
    let ops = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = ops.clone();
    ui.on_operation(move |name| {
        seen.borrow_mut().push(name.to_string());
    });
    ui.show()?;
    let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(60));
    let activate = |label: &str| {
        info_button(window, label).accessible_action(&AccessibilityAction::Default);
        tick();
    };
    tick();
    assert!(!has_accessible_item(
        window,
        "Send chapters, titles and cast. I accept possible API charges."
    ));
    snapshot(&ui, "translation-conflict");
    activate("Start translation");
    assert!(ops.borrow().is_empty());
    ui.set_target_index(0);
    tick();
    activate("Glossary");
    ui.set_glossary("lantern = đèn lồng".into());
    activate("Automatically create audio after translation");
    activate("Multiple voices");
    assert!(ui.get_translation_multi());
    activate("One voice");
    assert!(!ui.get_translation_multi());
    snapshot(&ui, "translation-review");
    activate("Start translation");
    assert_eq!(ops.borrow().as_slice(), ["direct-start"]);
    ui.set_busy(true);
    tick();
    assert!(!has_accessible_item(window, "Start translation"));
    ui.set_busy(false);
    ui.set_translation_ready(true);
    ui.set_translation_source("A lantern swayed in the wind.".into());
    ui.set_translation_saved("Ngọn đèn lắc lư trong gió.".into());
    ui.set_translation_draft("Ngọn đèn lắc lư trong gió.".into());
    ui.set_translation_reason("Removed duplicate chapter title.".into());
    tick();
    activate("Review translation");
    assert!(!ui.get_translation_dirty());
    ui.set_translation_draft("Ngọn đèn chao nhẹ trong gió đêm.".into());
    tick();
    assert!(ui.get_translation_dirty());
    ui.invoke_navigate(0);
    assert_eq!(ui.get_panel(), 4);
    activate("Save changes");
    assert_eq!(ops.borrow().last().unwrap(), "edition-save");
    activate("Discard changes");
    assert!(!ui.get_translation_dirty());
    assert_eq!(ui.get_translation_draft(), "Ngọn đèn lắc lư trong gió.");
    activate("Create audio from translation");
    assert_eq!(ops.borrow().last().unwrap(), "edition-audio");
    ui.hide()?;
    Ok(())
}

#[test]
fn provider_controls_clear_sensitive_values_and_consent_when_address_changes() -> Result<()> {
    use i_slint_core::accessibility::AccessibilityAction;
    let ui = software_studio()?;
    let tmp = tempfile::tempdir()?;
    let _timer = connect_workspace(&ui, None, None, tmp.path().to_owned());
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(1040., 1220.));
    ui.set_en(true);
    ui.invoke_navigate(7);
    assert_eq!((ui.get_panel(), ui.get_settings_section()), (3, 2));
    ui.set_api_name("Primary".into());
    ui.set_ai_url("https://fixture.invalid/v1".into());
    ui.set_ai_model("fixture".into());
    ui.set_ai_file(
        "1. Book 2.txt · 2 · 200 · SHA-256 e13c…\n2. Book 10.txt · 3 · 300 · SHA-256 f735…".into(),
    );
    ui.set_ai_series(true);
    ui.set_target_index(0);
    ui.set_source_index(1);
    ui.show()?;
    let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    tick();
    info_button(window, "Save connection");
    info_button(window, "Test connection");
    let retry = "Retry each interrupted AI request once";
    assert!(!ui.get_ai_resend_interrupted());
    info_button(window, retry).accessible_action(&AccessibilityAction::Default);
    assert!(ui.get_ai_resend_interrupted());
    ui.set_tts_open(true);
    tick();
    ui.set_tts_open(false);
    tick();
    assert!(ui.get_ai_resend_interrupted());
    let checkbox = info_button(window, retry);
    ui.set_busy(true);
    checkbox.accessible_action(&AccessibilityAction::Default);
    assert!(ui.get_ai_resend_interrupted());
    ui.set_busy(false);
    info_button(window, retry).accessible_action(&AccessibilityAction::Default);
    assert!(!ui.get_ai_resend_interrupted());
    ui.set_key_input("synthetic marker".into());
    ui.set_ai_credential(true);
    tick();
    ui.set_confirm_key(true);
    ui.set_confirm_probe(true);
    ui.set_ai_consent(true);
    ui.set_cast_consent(true);
    ui.set_ai_url("https://second.invalid/v1".into());
    tick();
    tick();
    assert!(ui.get_key_input().is_empty() && !ui.get_ai_credential());
    assert!(!ui.get_confirm_key() && !ui.get_confirm_probe() && !ui.get_ai_consent());
    assert!(!ui.get_cast_consent());
    info_button(window, "Delete key").accessible_action(&AccessibilityAction::Default);
    tick();
    assert!(has_accessible_item(window, "Confirm deletion"));
    ui.set_ai_url("https://third.invalid/v1".into());
    tick();
    assert!(!has_accessible_item(window, "Confirm deletion"));
    ui.set_edit_source("Lighthouse · #1".into());
    tick();
    ui.set_copy_directions(true);
    tick();
    assert!(!ui.get_send_address());
    ui.set_ai_consent(true);
    ui.set_send_address(true);
    tick();
    assert!(!ui.get_ai_consent());
    snapshot(&ui, "provider-en");
    ui.set_en(false);
    tick();
    snapshot(&ui, "provider-vi");
    ui.set_copy_directions(false);
    tick();
    assert!(!ui.get_send_address());
    ui.set_ai_file("".into());
    ui.set_book_name("Lighthouse".into());
    ui.set_chapter_name("The crossing".into());
    window.set_size(slint::LogicalSize::new(640., 960.));
    tick();
    assert!(!ui.get_ai_consent());
    snapshot(&ui, "ai-sample-vi");
    ui.set_en(true);
    tick();
    snapshot(&ui, "ai-sample-en");
    ui.set_key_input("llm marker".into());
    ui.set_tts_open(true);
    tick();
    assert!(ui.get_key_input().is_empty());
    ui.set_tts_secret("tts marker".into());
    ui.set_tts_open(false);
    tick();
    assert!(ui.get_tts_secret().is_empty());
    ui.set_key_input("temporary".into());
    ui.invoke_navigate(5);
    tick();
    assert_eq!((ui.get_panel(), ui.get_settings_section()), (3, 0));
    assert!(ui.get_key_input().is_empty());
    ui.hide()?;
    Ok(())
}

#[test]
fn ui40_tabs_missing_api_toast_keyboard_and_commands() -> Result<()> {
    use i_slint_core::accessibility::AccessibilityAction;
    let dir = tempfile::tempdir()?;
    let epub = dir.path().join("Harbor.epub");
    let workspace = dir.path().join("Workspace");
    let make_epub = r#"
from zipfile import ZipFile
from sys import argv
with ZipFile(argv[1], 'w') as z:
    z.writestr('mimetype','application/epub+zip')
    z.writestr('META-INF/container.xml','<container><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>')
    z.writestr('book.opf','<package version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Harbor Lights</dc:title><dc:language>en</dc:language></metadata><manifest><item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="ch1"/></spine></package>')
    z.writestr('ch1.xhtml','<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>Chapter 1</h1><p>A lantern glowed over the quiet harbor.</p></body></html>')
"#;
    assert!(
        crate::reference::command()
            .arg("-c")
            .arg(make_epub)
            .arg(&epub)
            .status()?
            .success()
    );

    let mock_api = std::net::TcpListener::bind("127.0.0.1:0")?;
    mock_api.set_nonblocking(true)?;
    let endpoint = format!("http://{}/v1", mock_api.local_addr()?);

    let ui = software_studio()?;
    let (_timer, events) = connect_events(&ui, None, None, workspace.clone());
    ui.set_engines(model(vec!["espeak".into(), "vieneu".into()]));
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(1120., 790.));
    ui.set_en(true);
    ui.invoke_navigate(2);
    ui.show()?;

    let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    let wait = |ready: &dyn Fn() -> bool| {
        let start = Instant::now();
        loop {
            ui.invoke_dispatch();
            tick();
            if ready() && !ui.get_busy() {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(12),
                "panel={} failed={} msg={}",
                ui.get_panel(),
                ui.get_failed(),
                ui.get_progress_text()
            );
            thread::sleep(Duration::from_millis(10));
        }
    };
    let activate = |label: &str| {
        info_button(window, label).accessible_action(&AccessibilityAction::Default);
        ui.invoke_dispatch();
        tick();
    };

    // 1. Missing API on Translate -> toast -> Settings -> API (scope 1 only) -> save without network -> return with draft intact.
    events.send(Event::Dropped(vec![epub.clone()]));
    wait(&|| ui.get_translation_title() == "Harbor Lights");
    assert!(ui.get_translation_tokens().contains("token"));
    ui.set_source_index(1);
    ui.set_target_index(0);
    ui.set_style_index(2);
    ui.set_glossary("harbor = bến cảng".into());
    tick();
    activate("Start translation");
    assert!(ui.get_need_api());
    activate("Set up API");
    assert!(!ui.get_need_api());
    assert_eq!(
        (
            ui.get_panel(),
            ui.get_settings_section(),
            ui.get_return_page()
        ),
        (3, 2, 4)
    );
    click_control(window, "Use for");
    press(&ui, Key::Home);
    press(&ui, Key::DownArrow);
    press(&ui, Key::Return);
    ui.invoke_dispatch();
    tick();
    assert_eq!(ui.get_api_usage(), 1);
    ui.set_api_name("Local Translate".into());
    ui.set_ai_url(endpoint.clone().into());
    ui.set_ai_model("mock-translate".into());
    tick();
    activate("Save connection");
    assert!(workspace.join("connections.json").is_file());
    assert!(matches!(
        mock_api.accept(),
        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock
    ));
    activate("Return to task");
    assert_eq!(ui.get_panel(), 4);
    assert_eq!(ui.get_translation_title(), "Harbor Lights");
    assert_eq!(ui.get_style_index(), 2);
    assert_eq!(ui.get_glossary(), "harbor = bến cảng");

    // 2. Missing API on Create Audio -> Multi-voice (scopes 2/3 still missing!) -> toast -> save All AI tasks -> return to book.
    ui.invoke_navigate(0);
    assert_eq!(ui.get_panel(), 1);
    events.send(Event::Dropped(vec![epub]));
    wait(&|| ui.get_import_step() == 2 && ui.get_import_title() == "Harbor Lights");
    activate("Multi-voice");
    assert!(ui.get_multi());
    ui.invoke_operation("review-source".into());
    ui.invoke_dispatch();
    tick();
    assert!(ui.get_need_api());
    activate("Set up API");
    assert_eq!(
        (
            ui.get_panel(),
            ui.get_settings_section(),
            ui.get_return_page()
        ),
        (3, 2, 1)
    );
    activate("New connection");
    click_control(window, "Use for");
    press(&ui, Key::Home);
    press(&ui, Key::Return);
    ui.invoke_dispatch();
    tick();
    assert_eq!(ui.get_api_usage(), 0);
    ui.set_api_name("Local All".into());
    ui.set_ai_url(endpoint.into());
    ui.set_ai_model("mock-all".into());
    tick();
    activate("Save connection");
    assert!(matches!(
        mock_api.accept(),
        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock
    ));
    activate("Return to task");
    assert_eq!((ui.get_panel(), ui.get_import_step()), (1, 2));
    assert_eq!(ui.get_import_title(), "Harbor Lights");
    assert!(ui.get_multi());

    // Open the library using the actual multi-voice link, without starting a TTS worker.
    window.set_size(slint::LogicalSize::new(1360., 960.));
    tick();
    let manage = info_button(window, "Manage voice library");
    pointer_click(window, &manage, slint::platform::PointerEventButton::Left);
    ui.invoke_dispatch();
    tick();
    assert_eq!((ui.get_panel(), ui.get_busy()), (13, false));
    assert!(has_accessible_item(window, "Add voice"));
    snapshot(&ui, "multi-voice-library");
    activate("Back");
    assert_eq!((ui.get_panel(), ui.get_import_step()), (1, 2));
    assert_eq!(ui.get_import_title(), "Harbor Lights");
    assert!(ui.get_multi());
    assert!(!ui.get_cast_review());
    assert_eq!(ui.get_return_page(), 0);
    assert!(matches!(mock_api.accept(), Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock));

    // Opening from Settings still returns to Audio settings.
    window.set_size(slint::LogicalSize::new(1120., 790.));
    ui.invoke_navigate(6);
    tick();
    activate("Voice library");
    wait(&|| ui.get_panel() == 13);
    assert_eq!((ui.get_panel(), ui.get_profile_view()), (13, 0));
    ui.invoke_operation("profile-new".into());
    ui.invoke_dispatch();
    assert_eq!(ui.get_profile_view(), 1);
    ui.invoke_operation("profile-tag:0".into());
    ui.invoke_dispatch();
    assert!(ui.get_profile_dirty());
    ui.invoke_navigate(0);
    assert_eq!(ui.get_panel(), 13);
    ui.invoke_operation("profile-back".into());
    ui.invoke_dispatch();
    assert_eq!((ui.get_panel(), ui.get_profile_view()), (13, 0));
    assert!(!ui.get_profile_dirty());
    ui.invoke_operation("profile-back".into());
    ui.invoke_dispatch();
    assert_eq!((ui.get_panel(), ui.get_settings_section()), (3, 1));

    // 4. Tasks tab badge, cancel confirmation modal + Escape dismiss, and busy tab-switching contract.
    ui.set_pending_count(2);
    ui.set_tasks(model(vec![TaskRow {
        key: "42".into(),
        tts_attempt: Default::default(),
        replace: false,
        service: Default::default(),
        title: "Harbor Lights".into(),
        detail: "Queued".into(),
        status: "Queued".into(),
        state: "queued".into(),
        progress: 0.0,
        current: false,
        held: false,
    }]));
    tick();
    activate("Tasks (2)");
    assert_eq!(ui.get_panel(), 11);
    activate("Cancel task");
    assert!(has_accessible_item(window, "Keep running"));
    press(&ui, Key::Escape);
    tick();
    assert!(!has_accessible_item(window, "Keep running"));
    activate("Task settings");
    assert_eq!((ui.get_panel(), ui.get_settings_section()), (3, 5));

    ui.set_creating(true);
    ui.set_busy(true);
    ui.invoke_navigate(3);
    assert_eq!(ui.get_panel(), 11);
    ui.invoke_navigate(1);
    assert_eq!(ui.get_panel(), 9);
    ui.invoke_navigate(0);
    assert_eq!(ui.get_panel(), 1);
    ui.invoke_navigate(5);
    assert_eq!(ui.get_panel(), 1);
    ui.set_busy(false);
    ui.set_creating(false);

    // 5. Compact window keyboard navigation via CompactNavPicker popup.
    window.set_size(slint::LogicalSize::new(640., 420.));
    tick();
    let popups = || {
        i_slint_core::window::WindowInner::from_pub(window)
            .active_popups()
            .len()
    };
    click_control(window, "Navigation");
    tick();
    assert_eq!(popups(), 1);
    press(&ui, Key::DownArrow);
    press(&ui, Key::Return);
    tick();
    assert_eq!(popups(), 0);
    assert_eq!(ui.get_panel(), 4);
    click_control(window, "Navigation");
    tick();
    assert_eq!(popups(), 1);
    press(&ui, Key::Escape);
    tick();
    assert_eq!(popups(), 0);

    assert!(!workspace.join("ai-trial").exists());
    ui.hide()?;
    Ok(())
}

#[test]
fn role_repair_requires_separate_consent_in_studio() -> Result<()> {
    use super::trial_tests::respond;
    use serde_json::json;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/v1", listener.local_addr()?);
    let server = thread::spawn(move || -> Result<()> {
        respond(
            &listener,
            Some(
                json!({"new_or_updated_characters":[],"chapter_povs":[{"chapter":1,"pov_type":"third_person","pov_character_id":null}]}),
            ),
        )?;
        respond(
            &listener,
            Some(
                json!({"segments":[{"first":1,"last":3,"type":"narration","speaker_id":null}],"temp_entities":[]}),
            ),
        )?;
        respond(
            &listener,
            Some(json!({"patches":[{"path":"/segments/0/speaker_id","value":"n"}]})),
        )
    });
    let tmp = tempfile::tempdir()?;
    let ui = software_studio()?;
    let _reader = connect_workspace(&ui, None, None, tmp.path().into());
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(1050., 1150.));
    ui.invoke_studio_page(4);
    ui.set_en(false);
    ui.set_ai_url(url.into());
    ui.set_ai_model("local-fixture".into());
    ui.set_ai_credential(false);
    ui.set_target_index(1);
    ui.set_source_index(1);
    ui.set_auto_audio(false);
    ui.set_ai_stream(false);
    ui.show()?;
    let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(20));
    tick();
    let run = || {
        ui.set_ai_consent(true);
        ui.invoke_operation("ai".into());
        ui.invoke_dispatch();
        let start = Instant::now();
        while ui.get_busy() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{}",
                ui.get_progress_text()
            );
            thread::sleep(Duration::from_millis(5));
            ui.invoke_dispatch();
            tick();
        }
        assert!(!ui.get_ai_consent() && !ui.get_retry_once());
    };
    run();
    assert!(ui.get_repair_request(), "{}", ui.get_progress_text());
    assert_eq!(ui.get_retry_label(), "#2");
    assert!(!tmp.path().join("Books").exists());
    run();
    assert_eq!(analysis::usage(tmp.path())?.len(), 2);
    tick();
    snapshot(&ui, "repair-vi");
    ui.set_en(true);
    ui.set_translation_title("Lighthouse".into());
    ui.set_translation_retry(true);
    ui.set_target_index(0);
    tick();
    assert!(has_accessible_item(window, "Resend"));
    ui.set_translation_retry(false);
    ui.set_translation_title(Default::default());
    ui.set_target_index(1);
    tick();
    snapshot(&ui, "repair-en");
    // A language change invalidates the previous approval. Recover the pending attempt.
    run();
    assert!(ui.get_repair_request());
    ui.set_retry_once(true);
    run();
    let usage = analysis::usage(tmp.path())?;
    assert_eq!(usage.len(), 3, "{}", ui.get_progress_text());
    server.join().unwrap()?;
    assert!(usage[0].contains("Script repair for #2"));
    assert!(analysis::usage_localized(tmp.path(), false)?[0].contains("Sửa kịch bản cho #2"));
    assert!(
        tmp.path().join("Books").is_dir(),
        "{}",
        ui.get_progress_text()
    );
    ui.hide()?;
    Ok(())
}

#[test]
fn sakuga_controls_and_motion_preferences() -> Result<()> {
    use i_slint_backend_testing::mock_elapsed_time;
    use i_slint_core::accessibility::AccessibilityAction;
    use slint::platform::PointerEventButton;
    let ui = software_studio()?;
    quick::bind(&ui);
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(1060., 1420.));
    ui.set_en(true);
    ui.set_has_pdf(true);
    ui.set_import_names(model(vec!["Lighthouse.pdf".into()]));
    ui.set_import_path("Lighthouse.pdf".into());
    ui.set_engines(model(vec!["espeak".into(), "vieneu".into()]));
    ui.set_quick_audio(true);
    ui.invoke_studio_page(1);
    ui.set_import_step(2);
    let imports = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = imports.clone();
    ui.on_operation(move |op| {
        if op == "import" {
            count.set(count.get() + 1);
        }
    });
    ui.show()?;
    let tick = |ms| mock_elapsed_time(Duration::from_millis(ms));
    let click = |label, name: &str| {
        let item = info_button(window, label);
        let center = item.map_to_window(item.geometry().center());
        let position = slint::LogicalPosition::new(center.x, center.y);
        let button = PointerEventButton::Left;
        window.dispatch_event(WindowEvent::PointerMoved { position });
        tick(1);
        snapshot(&ui, &format!("{name}-0"));
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        tick(1);
        tick(110);
        snapshot(&ui, &format!("{name}-1"));
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
        for (index, ms) in [1, 50, 75, 120, 100, 290].into_iter().enumerate() {
            tick(ms);
            snapshot(&ui, &format!("{name}-{}", index + 2));
        }
        assert!(!ui.global::<Sk>().get_active());
    };
    tick(650);
    info_button(window, "Advanced options").accessible_action(&AccessibilityAction::Default);
    tick(40);
    click("OCR all PDF pages", "toggle");
    assert!(ui.get_ocr_pdf());
    assert_eq!(ui.global::<Sk>().get_effect(), "ticks");
    click("OCR all PDF pages", "puff");
    assert!(!ui.get_ocr_pdf());
    assert_eq!(ui.global::<Sk>().get_effect(), "puff");
    click("Apply", "apply");
    // Footer primary Create Audio button triggers the "don" impact effect.
    {
        let footer_create = bottom_button(window, "Create Audio");
        pointer_click(window, &footer_create, PointerEventButton::Left);
        for ms in [1, 50, 75, 120, 100, 290] {
            tick(ms);
        }
    }
    assert_eq!(imports.get(), 1);
    assert_eq!(ui.global::<Sk>().get_effect(), "don");
    ui.set_creating(false);
    info_button(window, "Advanced options").accessible_action(&AccessibilityAction::Default);
    tick(20);
    ui.set_system_reduced(true);
    click("OCR all PDF pages", "quiet");
    assert!(ui.get_ocr_pdf());
    assert_eq!(ui.global::<Sk>().get_effect(), "don");
    ui.set_system_reduced(false);
    ui.set_reduce_motion(true);
    press(&ui, " ");
    assert!(!ui.get_ocr_pdf());
    assert!(!ui.global::<Sk>().get_active());
    ui.set_reduce_motion(false);
    info_button(window, "Apply").accessible_action(&AccessibilityAction::Default);
    tick(20);

    ui.invoke_studio_page(4);
    tick(10);
    ui.set_sample_text(analysis::SOURCE.into());
    ui.set_language_list(model(vec!["Tiếng Việt".into(), "English".into()]));
    ui.set_edit_source("The night crossing · #1".into());
    tick(10);
    assert!(!ui.get_copy_edits());
    ui.set_ai_consent(true);
    ui.set_copy_edits(true);
    tick(30);
    assert!(ui.get_copy_edits() && !ui.get_ai_consent());
    ui.set_copy_directions(true);
    tick(30);
    assert!(!ui.get_send_address());
    snapshot(&ui, "transfer-en");
    ui.set_en(false);
    tick(30);
    snapshot(&ui, "transfer-vi");
    window.set_size(slint::LogicalSize::new(640., 420.));
    tick(60);
    snapshot(&ui, "transfer-small");
    window.set_size(slint::LogicalSize::new(960., 760.));
    ui.set_en(true);
    ui.set_ai_file("Another book".into());
    tick(10);
    assert!(!ui.get_copy_edits());
    ui.set_edit_source(Default::default());
    ui.set_ai_file(Default::default());
    tick(10);
    window.set_size(slint::LogicalSize::new(1080., 1300.));
    ui.invoke_navigate(7);
    tick(40);
    let schema = ui.get_ai_schema();
    click("JSON Schema", "check");
    assert_ne!(ui.get_ai_schema(), schema);
    assert_eq!(
        ui.global::<Sk>().get_effect(),
        if schema { "puff" } else { "slash" }
    );
    assert!(!ui.get_ai_consent());
    window.set_size(slint::LogicalSize::new(820., 690.));
    ui.invoke_studio_page(0);
    ui.set_books(model(vec!["Light".into()]));
    ui.set_library_open(false);
    ui.set_playable(true);
    ui.set_position(0.25);
    // Playback belongs to passage previews. Changing panels must not expose the old mini-player.
    tick(40);
    assert!(!has_accessible_item(window, "Playback position"));
    for page in [1, 4, 9, 11] {
        ui.invoke_studio_page(page);
        tick(20);
        assert!(!has_accessible_item(window, "Playback position"));
        assert_eq!(ui.get_position(), 0.25);
    }
    ui.hide()?;
    Ok(())
}

fn snapshot(ui: &Studio, name: &str) {
    let Some(dir) = std::env::var_os("READER_SCREENSHOTS") else {
        return;
    };
    let pixels = ui.window().take_snapshot().unwrap();
    let mut ppm = format!("P6\n{} {}\n255\n", pixels.width(), pixels.height()).into_bytes();
    for p in pixels.as_slice() {
        ppm.extend([p.r, p.g, p.b]);
    }
    std::fs::write(PathBuf::from(dir).join(format!("{name}.ppm")), ppm).unwrap();
}

#[test]
#[ignore = "Requires a Windows desktop and the generated demo library"]
fn native_reader_journey() {
    if std::env::var_os("READER_MEASURE_SCROLL").is_some() {
        measure_scroll().unwrap();
        return;
    }
    let root =
        PathBuf::from(std::env::var_os("READER_DEMO").expect("Run tools/make_demo.py first"));
    let started = Instant::now();
    let ui = Studio::new().unwrap();
    if std::env::var_os("READER_MEASURE").is_some() {
        let _reader = connect(&ui, Some(root), None);
        measure_reader(&ui, started);
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    fixture::copy_dir(&root.join("lighthouse"), &temp.path().join("lighthouse"));
    std::fs::copy(
        root.join("expected.json"),
        temp.path().join("expected.json"),
    )
    .unwrap();
    let writer = Demo::open(temp.path()).unwrap().writer();
    let workspace = tempfile::tempdir().unwrap();
    let preview = workspace.path().to_owned();
    let saved = preview.join("Song ngữ.txt");
    let _reader = connect_workspace(
        &ui,
        Some(temp.path().to_owned()),
        Some(writer),
        preview.clone(),
    );
    let scenario = Timer::default();
    let start = Instant::now();
    let weak = ui.as_weak();
    let mut step = -1;
    let play = std::env::var_os("READER_AUDIO_TEST").is_some();
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let success = done.clone();
    scenario.start(TimerMode::Repeated, Duration::from_millis(250), move || {
        let ui = weak.unwrap();
        if start.elapsed() > Duration::from_secs(65) {
            snapshot(&ui, "timeout");
            eprintln!(
                "Step {step} timed out. chapter={} filter_count={} focus={} {} {} {}",
                ui.get_chapter_index(),
                ui.get_chapters().row_count(),
                ui.get_searching(),
                ui.get_message(),
                ui.get_warning(),
                ui.get_audio_state()
            );
            slint::quit_event_loop().unwrap();
            return;
        }
        match step {
            -1 if ui
                .get_rows()
                .row_data(2)
                .is_some_and(|r| r.editable && r.edited) =>
            {
                ui.invoke_change_edition(0);
            }
            0 if ui.get_playable() && ui.get_rows().row_count() == 5 => {
                snapshot(&ui, "original");
                ui.invoke_seek(0.51);
            }
            1 if ui.get_current() == 2 => {
                snapshot(&ui, "seek");
                ui.invoke_operation("mark".into());
                if play {
                    ui.invoke_play_passage(1);
                    step = 99;
                } else {
                    step += 1;
                    ui.invoke_change_edition(1);
                }
            }
            100 if ui.get_playing() && ui.get_current() == 1 => {
                snapshot(&ui, "play-passage");
            }
            101 if !ui.get_playing() && ui.get_current() == -1 => {
                assert!((ui.get_position() - 5.579 / 12.39).abs() < 0.005);
                ui.invoke_jump(3);
                step = 1;
            }
            2 if ui.get_playing() && ui.get_current() == 3 => {
                ui.invoke_toggle();
                ui.invoke_change_edition(1);
            }
            3 if !ui.get_playable()
                && ui
                    .get_rows()
                    .row_data(2)
                    .is_some_and(|r| r.edited && r.translation == "Vỏn vẹn một dòng.") =>
            {
                assert!(
                    preview
                        .join("bookmarks")
                        .read_dir()
                        .unwrap()
                        .next()
                        .is_some()
                );
                assert!(ui.get_mark_time().is_empty());
                snapshot(&ui, "bilingual");
                ui.set_continuous(true);
                ctrl(&ui, "f");
                press(&ui, "So\u{301}ng");
            }
            4 if ui.get_chapters().row_count() == 1 => {
                snapshot(&ui, "continuous");
                ui.set_continuous(false);
                press(&ui, Key::Return);
            }
            5 if ui
                .get_rows()
                .row_data(0)
                .is_some_and(|r| r.source.contains("🌊")) =>
            {
                ctrl(&ui, "f");
                press(&ui, Key::Escape);
                ctrl(&ui, Key::PageDown);
                ui.window().set_size(slint::LogicalSize::new(960., 600.));
            }
            6 if ui.get_full_source().chars().count() == 320_000 => {
                ui.invoke_reveal(ui.get_rows().row_count() as i32 - 1);
            }
            7 => {
                snapshot(&ui, "long");
                ctrl(&ui, Key::PageUp);
                ui.window().set_size(slint::LogicalSize::new(680., 460.));
            }
            8 if !ui.get_library_visible() && ui.get_full_source().contains("🌊") => {
                ctrl(&ui, "=");
                ui.set_en(true);
            }
            9 if ui.get_body_size() == 17. => {
                snapshot(&ui, "compact");
                ctrl(&ui, "0");
                ctrl(&ui, "f");
            }
            10 if ui.get_library_visible() && ui.get_searching() && ui.get_body_size() == 16. => {
                snapshot(&ui, "compact-library");
                press(&ui, Key::Escape);
                ctrl(&ui, Key::PageUp);
                ui.invoke_change_edition(0);
            }
            11 if !ui.get_library_visible() && ui.get_playable() => {
                snapshot(&ui, "compact-player");
                ui.set_preview_row(2);
                ui.set_en(false);
                ui.invoke_change_edition(1);
            }
            12 if ui.get_rows().row_data(2).is_some_and(|r| r.editable) => {
                assert_eq!(ui.get_preview_row(), -1);
                ui.invoke_start_edit(2);
                ctrl(&ui, "a");
                press(&ui, "  ");
                ctrl(&ui, "s");
            }
            13 if ui.get_editing() && !ui.get_edit_error().is_empty() => {
                ctrl(&ui, "a");
                press(&ui, "Một dòng duy nhất. 🌊");
            }
            14 if ui.get_draft() == "Một dòng duy nhất. 🌊" => {
                snapshot(&ui, "edit");
                ctrl(&ui, "s");
            }
            15 if !ui.get_editing()
                && ui
                    .get_rows()
                    .row_data(2)
                    .is_some_and(|r| r.edited && r.translation == "Một dòng duy nhất. 🌊") =>
            {
                ui.invoke_start_edit(2);
                ui.invoke_submit_edit("generated".into());
            }
            16 if !ui.get_editing()
                && ui
                    .get_rows()
                    .row_data(2)
                    .is_some_and(|r| !r.edited && r.translation == "Chỉ một dòng duy nhất.") =>
            {
                ui.window().set_size(slint::LogicalSize::new(1000., 740.));
                ui.invoke_studio_page(2);
                ui.set_format_index(3);
            }
            17 if ui.get_panel() == 2 => {
                snapshot(&ui, "export-bilingual");
                ui.set_output_path(saved.display().to_string().into());
                ui.invoke_operation("export".into());
            }
            18 if !ui.get_busy() && saved.exists() => {
                assert!(!ui.get_failed(), "{}", ui.get_progress_text());
                let content = std::fs::read_to_string(&saved).unwrap();
                assert!(
                    content.contains("Just one line.")
                        && content.contains("Chỉ một dòng duy nhất.")
                );
                ui.invoke_studio_page(3);
                ui.invoke_operation("preferences".into());
            }
            19 if preview.join("preferences.json").is_file() => {
                snapshot(&ui, "settings");
                ui.invoke_studio_page(2);
                ui.set_format_index(0);
                ui.set_reuse(false);
            }
            20 => {
                snapshot(&ui, "production");
                ui.invoke_studio_page(3);
                ui.invoke_operation("version-list".into());
            }
            21 if !ui.get_busy() && ui.get_versions().row_count() == 2 => {
                snapshot(&ui, "versions");
                ui.set_run_index(0);
                ui.invoke_operation("version-switch".into());
            }
            22 if !ui.get_busy()
                && ui.get_book_info().ends_with("v1")
                && ui.get_rows().row_count() > 0 =>
            {
                ui.invoke_operation("version-list".into());
            }
            23 if !ui.get_busy() && ui.get_versions().row_count() == 2 => {
                ui.set_run_index(1);
                ui.invoke_operation("version-switch".into());
            }
            24 if !ui.get_busy() && ui.get_rows().row_data(1).is_some_and(|r| r.editable) => {
                ui.set_en(false);
                ui.invoke_studio_page(1);
                ui.set_import_names(model(vec!["Lighthouse.pdf".into()]));
                ui.set_import_step(2);
                ui.set_has_pdf(true);
                ui.window().set_size(slint::LogicalSize::new(680., 640.));
                info_button(ui.window(), "Tùy chỉnh nâng cao")
                    .accessible_action(&i_slint_core::accessibility::AccessibilityAction::Default);
            }
            25 => {
                snapshot(&ui, "import-clean");
                info_button(ui.window(), "PDF OCR")
                    .accessible_action(&i_slint_core::accessibility::AccessibilityAction::Default);
            }
            26 => {
                snapshot(&ui, "import-tooltip");
                press(&ui, Key::Escape);
                ui.invoke_studio_page(0);
                success.set(true);
                slint::quit_event_loop().unwrap();
            }
            _ => return,
        }
        step += 1;
    });
    ui.run().unwrap();
    assert!(done.get());
}

// Slint's refresh_lazy counter measures actual renderer frames. A timer tick
// only injects input, so never count ticks as rendered frames.
fn measure_scroll() -> Result<()> {
    let ui = Studio::new()?;
    connect_select(&ui);
    studio::connect_cast(&ui);
    ui.window().set_size(slint::LogicalSize::new(1360., 790.));
    ui.set_books(model(vec!["The Coastal Lighthouse".into()]));
    ui.set_book_index(0);
    ui.set_chapters(model(vec!["The letter in the bottle".into()]));
    ui.set_chapter_index(0);
    ui.set_engines(model(vec!["espeak".into()]));
    ui.set_speakers(model(vec!["Nora".into(), "Oliver".into()]));
    ui.set_voices(model(vec!["vi".into(), "vi-hue".into()]));
    ui.set_rows(model(
        (1..=4000)
            .map(|i| Passage {
                speaker: if i % 2 == 0 { "Nora" } else { "Oliver" }.into(),
                source: format!("{i}. Across the bay, the old lighthouse stood dark and silent.")
                    .into(),
                translation: format!(
                    "{i}. Bên kia vịnh, ngọn hải đăng cũ chìm trong bóng tối tĩnh mịch."
                )
                .into(),
                editable: true,
                ..Default::default()
            })
            .collect(),
    ));
    ui.show()?;
    let position = slint::LogicalPosition::new(680., 415.);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    let before = ui.window().take_snapshot()?;
    let started = Instant::now();
    let weak = ui.as_weak();
    let timer = Timer::default();
    let mut inputs = 0;
    timer.start(TimerMode::Repeated, Duration::from_millis(5), move || {
        let ui = weak.unwrap();
        if started.elapsed() >= Duration::from_secs(10) {
            println!(
                "Scroll duration_ms={} wheel_events={inputs}",
                started.elapsed().as_millis()
            );
            slint::quit_event_loop().unwrap();
            return;
        }
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.,
            delta_y: -18.,
        });
        inputs += 1;
    });
    slint::run_event_loop()?;
    let after = ui.window().take_snapshot()?;
    assert!(
        before.as_bytes() != after.as_bytes(),
        "Reader never scrolled"
    );
    ui.hide()?;
    Ok(())
}

// Run separately on an isolated snapshot. Winit allows one event loop per process.
// Wait for the chapter model and a rendered frame, not just a native window handle.
fn measure_reader(ui: &Studio, started: Instant) {
    let weak = ui.as_weak();
    let timer = Timer::default();
    let mut last_action = started;
    let mut expected = 0;
    let mut samples = Vec::with_capacity(40);
    let mut audio_samples = vec![];
    let measure_audio = std::env::var_os("READER_MEASURE_AUDIO").is_some();
    let mut first = true;
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let success = done.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(5), move || {
        let ui = weak.unwrap();
        if last_action.elapsed() > Duration::from_secs(15) {
            slint::quit_event_loop().unwrap();
            return;
        }
        if ui.get_chapter_index() != expected || ui.get_rows().row_count() == 0 {
            return;
        }
        if measure_audio && ui.get_audio_state() == 3 {
            return;
        }
        if measure_audio && ui.get_playable() {
            audio_samples.push(last_action.elapsed().as_secs_f64() * 1000.);
        }
        // Include the software renderer. Never persist or print page contents.
        let Ok(_frame) = ui.window().take_snapshot() else {
            return;
        };
        let elapsed = last_action.elapsed().as_secs_f64() * 1000.;
        if first {
            println!("Reader ready_ms={elapsed:.2}");
            first = false;
        } else {
            samples.push(elapsed);
        }
        if samples.len() == 40 {
            samples.sort_by(f64::total_cmp);
            if !audio_samples.is_empty() {
                let first = audio_samples.remove(0);
                audio_samples.sort_by(f64::total_cmp);
                println!(
                    "Audio first_ms={first:.2} n={} median_ms={:.2} max_ms={:.2}",
                    audio_samples.len(),
                    audio_samples
                        .get(audio_samples.len() / 2)
                        .copied()
                        .unwrap_or(0.),
                    audio_samples.last().copied().unwrap_or(0.)
                );
            }
            println!(
                "Chapter switches n=40 median_ms={:.2} p95_ms={:.2} max_ms={:.2}",
                (samples[19] + samples[20]) / 2.,
                samples[37],
                samples[39]
            );
            success.set(true);
            slint::quit_event_loop().unwrap();
            return;
        }
        let count = ui.get_chapters().row_count() as i32;
        if count < 2 {
            slint::quit_event_loop().unwrap();
            return;
        }
        expected = (expected + 1) % count;
        last_action = Instant::now();
        ui.invoke_open_chapter(expected);
    });
    ui.run().unwrap();
    assert!(
        done.get(),
        "Expected a readable snapshot with at least two nonempty chapters"
    );
}
