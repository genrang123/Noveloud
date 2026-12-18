use super::*;
use std::{fs, path::Path};

fn wait(ui: &Studio, ready: impl Fn() -> bool) {
    let start = Instant::now();
    loop {
        ui.invoke_dispatch();
        if ready() {
            return;
        }
        assert!(
            start.elapsed()
                < Duration::from_secs(if std::env::var_os("READER_MIGRATION_LONG_TTS").is_some() {
                    1200
                } else {
                    240
                }),
            "{} / {} / {} / {}",
            ui.get_progress_text(),
            ui.get_message(),
            ui.get_warning(),
            ui.get_edit_error()
        );
        thread::sleep(Duration::from_millis(12));
    }
}
fn run(ui: &Studio, op: &str) {
    ui.invoke_operation(op.into());
    wait(ui, || !ui.get_busy());
}

#[test]
fn startup_uses_only_saved_or_local_books() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    assert_eq!(startup_library(root), None);
    let books = root.join("Books");
    fs::create_dir(&books)?;
    assert_eq!(startup_library(root), Some(books.clone()));
    fs::write(root.join("startup-library.txt"), "../other")?;
    assert_eq!(startup_library(root), Some(books));
    Ok(())
}

#[test]
fn saved_library_edit_reopen_and_export() -> Result<()> {
    let ui = software_studio()?;
    let app = Path::new(env!("CARGO_MANIFEST_DIR"));
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("Thư viện 日本");
    let root = temp.path().join("Native");
    assert!(
        crate::reference::command()
            .arg(app.join("../pipeline/tests/generate_python_fixtures.py"))
            .arg(&source)
            .status()?
            .success()
    );
    let project = source.join("python_continue/.project-runs/run-000002/project.db");
    let db = rusqlite::Connection::open(&project)?;
    db.execute_batch("INSERT INTO voices SELECT 'omnivoice','vi','character:'||id,'fixture','Mira',1 FROM characters WHERE name='Nora'; INSERT INTO voices VALUES ('omnivoice','vi','narrator','fixture','Sun',0),('omnivoice','vi','crowd','fixture','Moon',0);")?;
    // Render the shorter chapter on the routine pass. Keep the 67 distinct
    // passages for a dedicated run without concurrent release compilation.
    let long = std::env::var_os("READER_MIGRATION_LONG_TTS").is_some();
    if !long {
        assert_eq!(db.execute("UPDATE translations SET edited='Câu đã duyệt.' WHERE language='vi' AND span=(SELECT id FROM spans WHERE chapter=1 ORDER BY start LIMIT 1)",[])?,1);
    }
    drop(db);
    let catalog =
        rusqlite::Connection::open(source.join("python_continue/.project-runs/catalog.sqlite3"))?;
    catalog
        .execute_batch("DELETE FROM runs WHERE number=1; UPDATE runs SET main=1 WHERE number=2;")?;
    drop(catalog);
    let bytes = fs::read(&project)?;
    let expected: serde_json::Value =
        serde_json::from_slice(&fs::read(source.join("expected.json"))?)?;
    let index = if long {
        expected["main"]["ch2_edited_index"].as_u64().unwrap() as usize
    } else {
        0
    };
    let chapter = i32::from(long);
    let _timer = connect_workspace(&ui, Some(source.clone()), None, root.clone());
    ui.window().set_size(slint::LogicalSize::new(990., 780.));
    ui.show()?;
    wait(&ui, || ui.get_rows().row_count() > 0);
    assert!(!ui.get_can_edit() && !ui.get_native_book());
    ui.invoke_studio_page(3);
    assert_eq!(ui.get_migration_libraries().row_count(), 0);
    for command in ["review-library", "migrate-library"] {
        run(&ui, command);
        assert!(!ui.get_busy());
        assert!(!root.join("Migrations").exists());
    }
    assert_eq!(fs::read(&project)?, bytes);
    ui.hide()?;
    drop(_timer);
    drop(ui);
    // Build an existing saved library outside Studio, then reopen it from Settings.
    let saved =
        reader_recovery::Adoption::inspect(&source, &root)?.publish(|_| Ok(()), |_| Ok(()))?;
    assert!(migration::startup(&root)?.is_none());
    let ui = Studio::new()?;
    let _timer = connect_workspace(&ui, None, None, root.clone());
    ui.show()?;
    ui.invoke_studio_page(3);
    assert_eq!(
        ui.get_migration_libraries().row_count(),
        1,
        "{}",
        ui.get_progress_text()
    );
    run(&ui, "open-migration");
    wait(&ui, || ui.get_migrated() && ui.get_rows().row_count() > 0);
    assert_eq!(Path::new(ui.get_active_library().as_str()), saved);
    ui.invoke_studio_page(3);
    run(&ui, "startup-library");
    let path = startup_library(&root).unwrap();
    assert_eq!(path, Path::new(ui.get_active_library().as_str()));
    let books = library(&path)?.books;
    let pos = books.iter().position(|b| b.run == 2).unwrap();
    let runs = local::versions(&root, &books[pos], false)?.project_runs()?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].number, 2);
    let vi = books[pos].languages.iter().position(|s| s == "vi").unwrap();
    let open = |window: &Studio| {
        window.invoke_open_book(pos as i32);
        window.invoke_change_edition(vi as i32);
        window.invoke_open_chapter(chapter);
        wait(window, || {
            window.get_chapter_index() == chapter
                && window.get_rows().row_count() > index
                && window.get_can_edit()
        });
    };
    open(&ui);
    ui.set_engines(model(vec!["omnivoice".into(), "espeak".into()]));
    ui.set_engine_index(0);
    run(&ui, "load-cast");
    assert!(ui.get_lock_cast(), "{}", ui.get_cast_status());
    assert_eq!(ui.get_voice_id(), "Sun");
    assert_eq!(jobs::roles(&ui.get_casting())?["Nora"], "Mira");
    assert_eq!(jobs::roles(&ui.get_casting())?["SYS_CROWD"], "Moon");
    assert!(ui.get_rows().row_data(index).unwrap().edited);
    ui.invoke_start_edit(index as i32);
    assert!(ui.get_editing());
    let line = "Ngọn đèn 🌊 vẫn sáng.";
    ui.set_draft(line.into());
    ui.invoke_submit_edit("save".into());
    wait(&ui, || {
        !ui.get_editing()
            && ui
                .get_rows()
                .row_data(index)
                .is_some_and(|r| r.translation == line)
    });
    ui.hide()?;
    drop(_timer);
    drop(ui);
    let ui = Studio::new()?;
    let _timer = connect_workspace(&ui, migration::startup(&root)?, None, root.clone());
    wait(&ui, || ui.get_migrated() && ui.get_books().row_count() == 3);
    open(&ui);
    assert_eq!(ui.get_rows().row_data(index).unwrap().translation, line);
    run(&ui, "project-audio");
    assert_eq!((ui.get_panel(), ui.get_import_step()), (1, 2));
    assert_eq!(ui.get_import_chapters(), books[pos].chapters.len() as i32);
    ui.invoke_studio_page(0);
    ui.set_scope_index(0);
    ui.set_reuse(false);
    ui.set_engines(model(vec!["vieneu".into()]));
    ui.set_engine_index(0);
    let mut formats = vec![(2, "txt")];
    if std::env::var_os("READER_TRIAL_TTS").is_some() {
        formats.push((0, "mp3"));
    }
    for (format, ext) in formats {
        let path = temp.path().join(format!("Bản đọc.{ext}"));
        ui.set_format_index(format);
        ui.set_output_path(path.display().to_string().into());
        run(&ui, "export");
        assert!(path.is_file(), "{}", ui.get_progress_text());
        if format == 2 {
            assert!(fs::read_to_string(path)?.contains(line));
        } else {
            let info = reader_export::AudioTools::default().verify(
                &path,
                temp.path(),
                &Default::default(),
            )?;
            assert!(info.duration_seconds > 1.0);
        }
    }
    assert!(bytes == fs::read(project)?);
    reader_recovery::verify_backup(&path.parent().unwrap().join("Backup"))?;
    Ok(())
}
