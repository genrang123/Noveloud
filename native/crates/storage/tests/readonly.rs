use reader_storage::library;
use rusqlite::Connection;
use std::fs;
use tempfile::TempDir;

fn directory() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("Sách #1 %")).unwrap();
    dir
}

#[test]
fn unsupported_schema_and_invalid_catalog_do_not_trigger_repairs() {
    let dir = directory();
    let book = dir.path().join("Sách #1 %");
    let db = book.join("project.db");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch("PRAGMA user_version=13").unwrap();
    drop(conn);
    let before = fs::read(&db).unwrap();
    let result = library(dir.path()).unwrap();
    assert!(result.books.is_empty());
    assert!(result.unavailable[0].contains("v13"));
    let catalog = book.join(".project-runs");
    assert!(!catalog.exists());
    fs::create_dir(&catalog).unwrap();
    let missing = library(dir.path()).unwrap();
    assert!(missing.unavailable[0].contains("Missing project catalog"));
    assert!(!catalog.join("catalog.sqlite3").exists());
    fs::write(catalog.join("catalog.sqlite3"), b"broken").unwrap();
    let result = library(dir.path()).unwrap();
    assert_eq!(result.unavailable.len(), 1);
    assert!(!result.unavailable[0].contains("v13"));
    assert_eq!(fs::read(&db).unwrap(), before);
}

#[test]
fn invalid_run_flags_and_duplicate_numbers_cannot_select_a_database() {
    let dir = directory();
    let book = dir.path().join("Sách #1 %");
    let versions = book.join(".project-runs");
    fs::create_dir(&versions).unwrap();
    let path = versions.join("catalog.sqlite3");
    let project = book.join("project.db");
    Connection::open(&project)
        .unwrap()
        .execute_batch("PRAGMA user_version=13")
        .unwrap();
    for entries in [
        "(1,1,1),(2,1,0),(3,-1,0)",
        "(1,1,1),(1,0,0)",
        "(1,1,1),(2,NULL,0)",
        "(1,1,1),(0,0,0)",
    ] {
        Connection::open(&path).unwrap().execute_batch(&format!(
            "DROP TABLE IF EXISTS runs; CREATE TABLE runs(number, active, main); INSERT INTO runs VALUES {entries}"
        )).unwrap();
        let before = fs::read(&path).unwrap();
        let result = library(dir.path()).unwrap();
        assert!(result.books.is_empty());
        assert!(
            result.unavailable[0].contains("Invalid project catalog"),
            "{entries}: {:?}",
            result.unavailable
        );
        assert_eq!(before, fs::read(&path).unwrap());
    }
}

#[test]
fn refuses_uncheckpointed_wal_without_deleting_it() {
    let dir = directory();
    let book = dir.path().join("Sách #1 %");
    fs::write(book.join("project.db"), b"test").unwrap();
    let wal = book.join("project.db-wal");
    fs::write(&wal, b"pending").unwrap();
    let result = library(dir.path()).unwrap();
    assert!(result.unavailable[0].contains("checkpoint"));
    assert_eq!(fs::read(&wal).unwrap(), b"pending");
}

#[cfg(windows)]
#[test]
fn refuses_a_database_held_for_writing() {
    let dir = directory();
    let path = dir.path().join("Sách #1 %/project.db");
    let writer = fs::File::create(&path).unwrap();
    let result = library(dir.path()).unwrap();
    assert!(result.books.is_empty());
    assert!(result.unavailable[0].contains("busy"));
    drop(writer);
}

#[test]
#[ignore = "Requires legacy fixtures from tools/make_demo.py"]
fn legacy_snapshots_match_python_without_upgrading_or_creating_files() {
    let root = std::path::PathBuf::from(std::env::var_os("READER_DEMO").unwrap()).join("legacy");
    let mut snapshots = Vec::new();
    for schema in [8, 11] {
        let folder = root.join(format!("v{schema}"));
        let db = folder.join("project.db");
        snapshots.push((folder, fs::read(db).unwrap()));
    }
    let data = library(&root).unwrap();
    assert!(data.unavailable.is_empty(), "{:?}", data.unavailable);
    assert_eq!(data.books.len(), snapshots.len());
    for (folder, before) in snapshots {
        let book = data
            .books
            .iter()
            .find(|b| b.title == folder.file_name().unwrap().to_string_lossy())
            .unwrap();
        assert_eq!(book.run, 1);
        assert_eq!(book.languages, ["vi", "original"]);
        let directory = book.directory(&root).unwrap();
        assert!(!directory.editable());
        assert_eq!(directory.people()[0].name, "Nora");
        assert_eq!(directory.people()[0].passages, 1);
        let expected: serde_json::Value =
            serde_json::from_slice(&fs::read(folder.join("expected.json")).unwrap()).unwrap();
        let reading = book.read(1, "vi").unwrap();
        assert!(reading.track.is_none() && reading.audio_warning);
        assert!(reading.rows[0].edited);
        assert_eq!(reading.rows[0].speaker, "Nora");
        assert_eq!(reading.rows.len(), 2);
        for (i, row) in reading.rows.iter().enumerate() {
            assert_eq!(row.source, expected["source"][i]);
            assert_eq!(serde_json::json!(row.translation), expected["vi"][i]);
        }
        assert_eq!(book.read(1, "original").unwrap().rows[1].source, "A wave.");
        assert_eq!(fs::read(folder.join("project.db")).unwrap(), before);
        assert_eq!(fs::read_dir(folder).unwrap().count(), 2);
    }
}

#[path = "../../../test-support/fixture.rs"]
mod fixture;
use fixture::copy_dir;

#[test]
#[ignore = "Requires READER_DEMO from tools/make_demo.py"]
fn distinguishes_source_copies_edits_and_stale_audio() {
    let root = std::path::PathBuf::from(std::env::var_os("READER_DEMO").unwrap());
    let temp = directory();
    let book = temp.path().join("Sách #1 %");
    copy_dir(&root.join("lighthouse"), &book);
    let path = book.join(".project-runs/run-000002/project.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "UPDATE translation_origins SET origin='source_copy' WHERE language='vi';
                      UPDATE audio SET current=0 WHERE version='en';",
    )
    .unwrap();
    drop(db);
    let data = library(temp.path()).unwrap();
    let b = &data.books[0];
    let id = b.chapters[0].id;
    let vi = b.read(id, "vi").unwrap();
    assert!(vi.rows[0].translation.is_none());
    assert_eq!(vi.rows[2].translation.as_deref(), Some("Vỏn vẹn một dòng."));
    let en = b.read(id, "en").unwrap();
    assert!(en.audio_warning && en.track.is_none());
    assert_eq!(en.rows.len(), 5);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("DROP TABLE translation_origins").unwrap();
    drop(db);
    assert!(b.read(id, "vi").unwrap().rows[0].translation.is_some());
}

#[test]
#[ignore = "Requires READER_DEMO from tools/make_demo.py"]
fn compares_python_snapshot_and_rejects_changed_mp3() {
    let root = std::path::PathBuf::from(std::env::var_os("READER_DEMO").unwrap());
    let expected: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("expected.json")).unwrap()).unwrap();
    let temp = directory();
    let book = temp.path().join("Sách #1 %");
    copy_dir(&root.join("lighthouse"), &book);
    let active = book.join(".project-runs/run-000002");
    let path = active.join("project.db");
    let before = fs::read(&path).unwrap();
    let result = library(temp.path()).unwrap();
    assert!(result.unavailable.is_empty(), "{:?}", result.unavailable);
    let b = &result.books[0];
    assert_eq!(b.run, 2);
    assert_eq!(b.chapters.len(), 3);
    let id = b.chapters[0].id;
    assert_eq!(expected["chapter"], id);
    assert!(b.read(id, "../vi").is_err());
    let vi = b.read(id, "vi").unwrap();
    assert!(vi.track.is_none());
    assert!(vi.rows[2].edited);
    assert_eq!(vi.rows.len(), 5);
    for (i, r) in vi.rows.iter().enumerate() {
        assert_eq!(expected["source"][i], r.source);
        assert_eq!(expected["vi"][i], r.translation.as_ref().unwrap().as_str());
    }
    let (rows, pending) = b.read_parts(id, "en").unwrap();
    assert_eq!(rows.len(), 5);
    assert!(pending.verify(|| true).is_err());
    let track = b.read(id, "en").unwrap().track.unwrap();
    for (i, c) in track.timeline.cues.iter().enumerate() {
        assert_eq!(
            expected["cues"][i],
            serde_json::json!([i, c.span, c.start, c.end])
        );
    }
    assert_eq!(track.timeline.cues.len(), 5);
    drop(track);
    assert_eq!(fs::read(path).unwrap(), before);
    assert!(!active.join("project.db-shm").exists());
    assert!(!active.join("project.db-wal").exists());
    let mp3 = active.join(format!("audio/en/{id:04}.mp3"));
    let modified = mp3.metadata().unwrap().modified().unwrap();
    let mut bytes = fs::read(&mp3).unwrap();
    bytes[128] ^= 1;
    fs::write(&mp3, bytes).unwrap();
    fs::File::options()
        .write(true)
        .open(mp3)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let changed = b.read(id, "en").unwrap();
    assert!(changed.audio_warning && changed.track.is_none());
    assert_eq!(changed.rows.len(), 5);
}
