use super::*;
use std::fs;

fn wait(ui: &Studio, ready: impl Fn() -> bool) {
    let start = Instant::now();
    loop {
        ui.invoke_dispatch();
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(20));
        if ready() {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(16),
            "{} / {} / {} / {} / {}",
            ui.get_panel(),
            ui.get_library_state(),
            ui.get_elapsed(),
            ui.get_message(),
            ui.get_warning()
        );
        thread::sleep(Duration::from_millis(10));
    }
}
fn shot(ui: &Studio, name: &str, w: f32, h: f32) {
    ui.window().set_size(slint::LogicalSize::new(w, h));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));
    snapshot(ui, name);
}
#[test]
fn shelf_search_filter_navigation_and_locales() -> Result<()> {
    let ui = software_studio()?;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let library = root.join("Books");
    fs::create_dir(&library)?;
    let _reader = connect_workspace(&ui, Some(library.clone()), None, root.to_owned());
    ui.set_en(false);
    ui.invoke_navigate(1);
    ui.show()?;
    shot(&ui, "shelf-loading", 920., 720.);
    wait(&ui, || ui.get_library_state() == 0);
    shot(&ui, "shelf-empty", 640., 420.);
    let sample = sample::create(root, false)?;
    fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packaging/art/studio.png"
        ),
        sample.join("source/cover.png"),
    )?;
    let source = root.join("Bến sông.txt");
    fs::write(&source, "Chuyến tàu về bến. Gió lên.")?;
    let other = reader_importer::import_book(&source, &library, "vi", "vi")?;
    for i in 1..100 {
        let path = if i == 1 {
            other.clone()
        } else {
            let path = library.join(format!("shelf-{i:03}"));
            fs::create_dir(&path)?;
            fixture::copy_dir(&other, &path);
            path
        };
        let db = rusqlite::Connection::open(path.join("project.db"))?;
        let title = match i {
            1 | 2 => "Bến sông".to_owned(),
            3 => "Dọc theo con đường ven biển qua ngọn hải đăng cuối cùng của mùa hạ".to_owned(),
            _ => format!("Miền gió · {i:02}"),
        };
        let catalog = path.join(".project-runs/catalog.sqlite3");
        if catalog.is_file() {
            rusqlite::Connection::open(catalog)?.execute(
                "UPDATE metadata SET value=? WHERE name='project_title'",
                [&title],
            )?;
        }
        db.execute(
            "UPDATE settings SET value=? WHERE name='project_title'",
            [title],
        )?;
        db.execute(
            "INSERT OR REPLACE INTO settings(name,value) VALUES('author',?)",
            [if i == 2 { "Lê Ngọc" } else { "Hải An" }],
        )?;
    }
    ui.invoke_refresh();
    wait(&ui, || {
        ui.get_shelf_items().row_count() == 100
            && ui.get_shelf_items().iter().all(|b| b.recorded != -1)
    });
    assert_eq!(ui.get_shelf_matches().row_count(), 100);
    assert!(
        ui.get_shelf_items()
            .iter()
            .any(|c| c.has_cover && c.recorded == 1 && !c.length.is_empty())
    );
    if let Some(path) = std::env::var_os("READER_USABILITY_FIXTURE") {
        let dest = PathBuf::from(path);
        fs::create_dir(&dest)?;
        fixture::copy_dir(&library, &dest);
        let reopened = reader_storage::library(&dest)?;
        assert_eq!(reopened.books.len(), 100);
        let audio = reopened
            .books
            .iter()
            .find(|b| b.title == "Chuyến đò đêm")
            .unwrap();
        assert!(audio.read(audio.chapters[0].id, "vi")?.track.is_some());
    }
    shot(&ui, "shelf-grid", 1360., 790.);
    ui.set_shelf_query("BẾN SÔNG".into());
    assert_eq!(ui.get_shelf_matches().row_count(), 2);
    ui.set_shelf_list(true);
    shot(&ui, "shelf-list", 920., 720.);
    ui.set_shelf_query("Le\u{302} Ngọc".into());
    assert_eq!(ui.get_shelf_matches().row_count(), 1);
    ui.set_shelf_filter(2);
    assert_eq!(ui.get_shelf_matches().row_count(), 0);
    shot(&ui, "shelf-no-results", 640., 420.);
    ui.set_shelf_query(Default::default());
    assert_eq!(ui.get_shelf_matches().row_count(), 1);
    ui.set_shelf_filter(4);
    assert_eq!(ui.get_shelf_matches().row_count(), 99);
    ui.set_shelf_filter(0);
    ui.set_shelf_list(false);
    for (i, code) in setup_locale::CODES.iter().enumerate() {
        ui.global::<Locale>().invoke_choose(i as i32);
        shot(&ui, &format!("shelf-{code}"), 640., 420.);
        assert_eq!(ui.get_shelf_matches().row_count(), 100);
    }
    ui.global::<Locale>().invoke_choose(1);
    // Exercise the logical layout and software renderer at each Windows scaling factor.
    for (w, h) in [(640, 420), (920, 720), (1360, 790)] {
        for scale_factor in [1.0f32, 1.25, 1.5, 2.0] {
            ui.window()
                .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
            let size = slint::PhysicalSize::new(
                (w as f32 * scale_factor) as u32,
                (h as f32 * scale_factor).round() as u32,
            );
            // The testing adapter stores physical pixels but dispatches set_size at 1x.
            ui.window().set_size(size);
            ui.window().dispatch_event(WindowEvent::Resized {
                size: slint::LogicalSize::new(w as f32, h as f32),
            });
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
            let pixels = ui.window().take_snapshot().unwrap();
            assert_eq!((pixels.width(), pixels.height()), (size.width, size.height));
            let button = info_button(ui.window(), "Mở sách của tôi");
            let point = button.map_to_window(button.geometry().center());
            assert!(point.x > 0. && point.x < w as f32 && point.y > 0. && point.y < h as f32);
        }
    }
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1. });
    ui.global::<Locale>().invoke_choose(0);
    ui.invoke_navigate(0);
    assert_eq!(ui.get_panel(), 8);
    ui.invoke_navigate(2);
    assert_eq!(ui.get_panel(), 0);
    ui.invoke_navigate(3);
    assert_eq!(ui.get_panel(), 2);
    ui.invoke_navigate(4);
    assert_eq!(ui.get_panel(), 2);
    ui.invoke_navigate(5);
    assert_eq!(ui.get_panel(), 3);
    ui.invoke_navigate(1);
    fs::create_dir(library.join("missing"))?;
    fs::write(library.join("missing/project.db"), b"broken")?;
    ui.invoke_refresh();
    wait(&ui, || ui.get_library_state() == 2);
    shot(&ui, "shelf-error", 920., 720.);
    assert!(!root.join("ai-trial").exists());
    ui.hide()?;
    Ok(())
}

#[test]
fn shelf_resumes_verified_recording_without_starting_playback() -> Result<()> {
    let ui = software_studio()?;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let project = sample::create(root, false)?;
    let bytes = fs::read(project.join("project.db"))?;
    let folder = root.join("Books");
    let _reader = connect_workspace(&ui, Some(folder.clone()), None, root.to_owned());
    ui.set_en(false);
    ui.show()?;
    wait(&ui, || ui.get_playable());
    ui.invoke_navigate(2);
    ui.set_sepia(true);
    shot(&ui, "read-paper", 1360., 790.);
    ui.invoke_seek(0.38);
    ui.invoke_set_speed(1.5);
    ui.invoke_set_volume(0.45);
    ui.invoke_set_sleep_mode(2);
    ui.invoke_set_auto_next(true);
    wait(&ui, || ui.get_position() > 0.35);
    assert_eq!(ui.get_playback_speed(), 1.5);
    assert_eq!(ui.get_sleep_mode(), 2);
    assert_eq!(ui.get_volume(), 0.45);
    assert!(ui.get_auto_next());
    ui.set_reader_mode(1);
    ui.set_library_open(false);
    shot(&ui, "listen-small", 640., 420.);
    ui.set_full_player(true);
    shot(&ui, "listen-full", 1360., 790.);
    press(&ui, Key::Escape);
    assert!(!ui.get_full_player());
    ui.invoke_navigate(0);
    wait(&ui, || {
        ui.get_shelf_items()
            .row_data(0)
            .is_some_and(|c| c.recorded == 1 && c.started)
    });
    shot(&ui, "shelf-home", 920., 720.);
    let expected = ui.get_position();
    let temp = tempfile::tempdir()?;
    let backup = temp.path().join("backup");
    let restored = temp.path().join("copy");
    reader_recovery::backup_workspace(root, &backup)?;
    reader_recovery::restore_library(&backup, &restored, reader_recovery::RestoreMode::Exact)?;
    let saved = rusqlite::Connection::open_with_flags(
        restored.join("reading.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    assert!(
        saved.query_row("SELECT milliseconds FROM reading", [], |r| r
            .get::<_, i64>(0))?
            > 0
    );
    ui.invoke_navigate(1);
    wait(&ui, || ui.get_shelf_matches().row_count() == 1);
    let item = info_button(ui.window(), "Tiếp tục · Chuyến đò đêm");
    item.accessible_action(&i_slint_core::accessibility::AccessibilityAction::Default);
    assert_eq!(ui.get_panel(), 0);
    ui.hide()?;
    let next = Studio::new()?;
    let _timer = connect_workspace(&next, Some(folder), None, root.to_owned());
    next.show()?;
    wait(&next, || next.get_playable() && next.get_position() > 0.3);
    assert!((next.get_position() - expected).abs() < 0.002);
    assert!(!next.get_playing());
    assert_eq!(next.get_book_name(), ui.get_book_name());
    assert_eq!(next.get_edition_index(), ui.get_edition_index());
    assert_eq!(next.get_chapter_index(), ui.get_chapter_index());
    assert_eq!(fs::read(project.join("project.db"))?, bytes);
    next.hide()?;
    let db = rusqlite::Connection::open(root.join("reading.sqlite3"))?;
    assert_eq!(
        db.execute("UPDATE reading SET audio='previous-recording'", [])?,
        1
    );
    let changed = Studio::new()?;
    let _changed_timer =
        connect_workspace(&changed, Some(root.join("Books")), None, root.to_owned());
    changed.set_en(true);
    changed.show()?;
    wait(&changed, || changed.get_playable());
    assert_eq!(changed.get_position(), 0.);
    assert!(changed.get_warning().contains("recording changed"));
    changed.hide()?;
    Ok(())
}
