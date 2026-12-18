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
            let button = info_button(ui.window(), "Thêm sách");
            let point = button.map_to_window(button.geometry().center());
            assert!(point.x > 0. && point.x < w as f32 && point.y > 0. && point.y < h as f32);
            for tool in ["Tải lại", "Chọn thư mục"] {
                let item = info_button(ui.window(), tool);
                let pos = item.map_to_window(item.geometry().center());
                assert!(pos.x > 0. && pos.x < w as f32 && pos.y > 0. && pos.y < h as f32);
            }
        }
    }
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1. });
    ui.global::<Locale>().invoke_choose(0);
    ui.invoke_navigate(0);
    assert_eq!(ui.get_panel(), 1);
    ui.invoke_navigate(2);
    assert_eq!(ui.get_panel(), 4);
    ui.invoke_navigate(3);
    assert_eq!(ui.get_panel(), 11);
    ui.invoke_navigate(4);
    wait(&ui, || ui.get_panel() == 13);
    assert_eq!(ui.get_panel(), 13);
    for section in 0..7 {
        ui.invoke_navigate(5 + section);
        assert_eq!((ui.get_panel(), ui.get_settings_section()), (3, section));
    }
    ui.invoke_navigate(1);
    assert_eq!(ui.get_panel(), 9);
    for legacy in [
        "Mở sách của tôi",
        "Open my book",
        "Thêm tập",
        "Add volume",
        "Studio",
    ] {
        assert!(!has_accessible_item(ui.window(), legacy), "{legacy}");
    }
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
    assert_eq!(ui.get_panel(), 0);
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
    shift_f10(&ui);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    let item = info_button(ui.window(), "Sửa nội dung");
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

#[test]
fn shelf_delete_last_book_with_stopped_task() -> Result<()> {
    use crate::queue::{AttentionKind, JobFailure, JobLane, NewJob, Queue};
    use slint::platform::PointerEventButton;
    let ui = software_studio()?;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let source = root.join("Light.txt");
    fs::write(&source, "Light over the water.")?;
    let project = local::import(root, &source, "en", "en", &Default::default())?;
    {
        let q = Queue::open(root)?;
        let mut entry = NewJob::new("audio", JobLane::Audio, "Light", "{}");
        entry.project_id = project.display().to_string();
        q.enqueue(entry)?;
        let job = q.claim_next()?.unwrap();
        assert!(q.fail(
            job.id,
            job.generation,
            JobFailure::needs_attention(AttentionKind::Other, "Stopped")
        )?);
    }
    let _reader = connect_workspace(&ui, Some(root.join("Books")), None, root.to_owned());
    ui.set_en(true);
    ui.window().set_size(slint::LogicalSize::new(1120., 760.));
    ui.invoke_navigate(1);
    ui.show()?;
    wait(&ui, || {
        ui.get_book_index() == 0
            && ui.get_shelf_items().row_count() == 1
            && ui.get_shelf_items().row_data(0).unwrap().recorded != -1
    });
    let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    pointer_click(
        ui.window(),
        &info_button(ui.window(), "Create Audio · Light"),
        PointerEventButton::Right,
    );
    tick();
    press(&ui, Key::End);
    press(&ui, Key::Return);
    tick();
    shot(&ui, "delete-stopped", 1120., 760.);
    pointer_click(
        ui.window(),
        &info_button(ui.window(), "Delete book"),
        PointerEventButton::Left,
    );
    wait(&ui, || {
        !ui.get_busy() && (ui.get_failed() || ui.get_shelf_items().row_count() == 0)
    });
    assert!(!ui.get_failed(), "{}", ui.get_technical_error());
    assert!(!project.exists());
    assert_eq!(ui.get_tasks().row_count(), 0);
    ui.invoke_refresh();
    wait(&ui, || {
        ui.get_library_state() == 0 && ui.get_shelf_items().row_count() == 0
    });
    assert_eq!(fs::read_to_string(source)?, "Light over the water.");
    ui.hide()?;
    Ok(())
}

#[test]
fn shelf_keyboard_context_menu_rename_and_safe_delete() -> Result<()> {
    use i_slint_core::accessibility::AccessibilityAction;
    use slint::platform::PointerEventButton;
    let ui = software_studio()?;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let folder = root.join("Books");
    fs::create_dir(&folder)?;
    let external_first = root.join("Ngọn đèn ven biển.txt");
    let external_second = root.join("Hải đăng mùa đông.txt");
    fs::write(&external_first, "Ngọn đèn sáng trên mỏm đá.")?;
    fs::write(&external_second, "Tuyết rơi bên bờ vịnh.")?;
    let exported_dir = root.join("Audiobooks");
    fs::create_dir(&exported_dir)?;
    let exported_file = exported_dir.join("Ngọn đèn ven biển.m4b");
    fs::write(&exported_file, b"verified-m4b-placeholder")?;

    let first = local::import(root, &external_first, "vi", "en", &Default::default())?;
    let second = local::import(root, &external_second, "vi", "vi", &Default::default())?;
    rusqlite::Connection::open(first.join("project.db"))?.execute_batch(
        "INSERT INTO spans(id,chapter,start,end,role,segment_type,speaker_id) VALUES(1,1,0,(SELECT length(text) FROM active_chapters WHERE id=1),'narrator','narration','SYS_NARRATOR');
         INSERT INTO translations VALUES(1,'en','The beacon shines.',NULL,0);",
    )?;

    let _reader = connect_workspace(&ui, Some(folder.clone()), None, root.to_owned());
    ui.set_en(false);
    ui.window().set_size(slint::LogicalSize::new(1120., 760.));
    ui.invoke_navigate(1);
    ui.show()?;
    wait(&ui, || {
        ui.get_shelf_items().row_count() == 2
            && ui.get_shelf_items().iter().all(|b| b.recorded != -1)
    });
    assert!(ui.get_shelf_items().iter().any(|b| b.translated > 0));
    assert!(!has_accessible_item(ui.window(), "Mở sách của tôi"));

    let popups = || {
        i_slint_core::window::WindowInner::from_pub(ui.window())
            .active_popups()
            .len()
    };

    // Ctrl+F focuses library search; Escape clears active search filter.
    ctrl(&ui, "f");
    press(&ui, "mùa đông");
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    assert_eq!(ui.get_shelf_matches().row_count(), 1);
    press(&ui, Key::Escape);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    assert!(ui.get_shelf_query().is_empty());
    assert_eq!(ui.get_shelf_matches().row_count(), 2);

    // Right-clicking a different book row selects that book and opens its context menu.
    let target_idx = ui
        .get_shelf_items()
        .iter()
        .position(|b| b.title == "Hải đăng mùa đông")
        .unwrap();
    let other = 1 - target_idx;
    ui.invoke_open_book(other as i32);
    wait(&ui, || ui.get_book_index() == other as i32);
    let target_title = ui
        .get_shelf_items()
        .row_data(target_idx)
        .unwrap()
        .title
        .to_string();
    let row_btn = info_button(ui.window(), &format!("Tạo Audio · {target_title}"));
    pointer_click(ui.window(), &row_btn, PointerEventButton::Right);
    wait(&ui, || ui.get_book_index() == target_idx as i32);
    assert_eq!(popups(), 1);
    shot(&ui, "shelf-context-menu", 1120., 760.);
    press(&ui, Key::Escape);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    assert_eq!(popups(), 0);

    // Shift+F10 opens context menu on the active book; Enter on entry 0 opens Create Audio (step 2).
    shift_f10(&ui);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    assert_eq!(popups(), 1);
    press(&ui, Key::Return);
    wait(&ui, || ui.get_panel() == 1 && ui.get_import_step() == 2);
    assert_eq!(ui.get_import_title().as_str(), target_title);

    // Return to Library, open Edit book details via keyboard, cancel with Escape, then commit rename.
    ui.invoke_navigate(1);
    wait(&ui, || {
        ui.get_panel() == 9 && ui.get_shelf_matches().row_count() == 2
    });
    shift_f10(&ui);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    for _ in 0..3 {
        press(&ui, Key::DownArrow);
    }
    press(&ui, Key::Return);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    assert_eq!(popups(), 0);
    assert_eq!(ui.get_project_title().as_str(), target_title);
    press(&ui, Key::Escape);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));

    shift_f10(&ui);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    info_button(ui.window(), "Sửa thông tin sách").accessible_action(&AccessibilityAction::Default);
    ui.set_project_title("Hải đăng mùa đông · Tái bản".into());
    ui.set_project_author("An Nhiên".into());
    shot(&ui, "shelf-rename", 1120., 760.);
    info_button(ui.window(), "Lưu thay đổi").accessible_action(&AccessibilityAction::Default);
    wait(&ui, || {
        !ui.get_busy()
            && ui
                .get_shelf_items()
                .iter()
                .any(|b| b.title == "Hải đăng mùa đông · Tái bản" && b.author == "An Nhiên")
    });

    // Select the translated book, open Delete modal via Shift+F10 -> End -> Return, test Cancel, then Delete.
    let translated_idx = ui
        .get_shelf_items()
        .iter()
        .position(|b| b.title == "Ngọn đèn ven biển")
        .unwrap();
    let trans_btn = info_button(ui.window(), "Tạo Audio · Ngọn đèn ven biển");
    pointer_click(ui.window(), &trans_btn, PointerEventButton::Right);
    wait(&ui, || ui.get_book_index() == translated_idx as i32);
    press(&ui, Key::End);
    press(&ui, Key::Return);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    shot(&ui, "shelf-delete-confirm", 1120., 760.);
    press(&ui, Key::Escape);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    assert_eq!(ui.get_shelf_items().row_count(), 2);

    shift_f10(&ui);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    info_button(ui.window(), "Xóa sách").accessible_action(&AccessibilityAction::Default);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(40));
    info_button(ui.window(), "Xóa sách").accessible_action(&AccessibilityAction::Default);
    wait(&ui, || {
        !ui.get_busy() && ui.get_shelf_items().row_count() == 1
    });
    ui.invoke_refresh();
    wait(&ui, || {
        ui.get_library_state() == 0 && ui.get_shelf_items().row_count() == 1
    });
    assert_eq!(
        ui.get_shelf_items().row_data(0).unwrap().title,
        "Hải đăng mùa đông · Tái bản"
    );
    assert!(external_first.is_file() && external_second.is_file());
    assert!(exported_file.is_file() && second.is_dir());
    ui.hide()?;
    Ok(())
}
