use reader_recovery::{RestoreMode, backup_library, restore_library, verify_backup};
use rusqlite::Connection;
use std::{
    fs::{self, File, FileTimes},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tempfile::TempDir;

#[test]
fn workspace_omits_only_the_managed_runtime() {
    let tmp = scratch();
    let data = tmp.path().join("Dữ liệu");
    for name in [
        "Books/TTS/v1/story.txt",
        "TTS/unrelated",
        "voices/Nora.wav",
        "preferences.json",
        "TTS/v1/models/test.bin",
    ] {
        write(&data, name, b"fixture");
    }
    let backup = tmp.path().join("workspace");
    reader_recovery::backup_workspace(&data, &backup).unwrap();
    let restored = tmp.path().join("restored");
    restore_library(&backup, &restored, RestoreMode::Exact).unwrap();
    for name in [
        "Books/TTS/v1/story.txt",
        "TTS/unrelated",
        "voices/Nora.wav",
        "preferences.json",
    ] {
        assert_eq!(fs::read(restored.join(name)).unwrap(), b"fixture");
    }
    assert!(!restored.join("TTS/v1").exists());
    let books = tmp.path().join("books");
    backup_library(&data.join("Books"), &books).unwrap();
    assert!(books.join("library/TTS/v1/story.txt").is_file());
}

fn scratch() -> TempDir {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    fs::create_dir_all(&target).unwrap();
    tempfile::Builder::new()
        .prefix("recovery-test-")
        .tempdir_in(target.canonicalize().unwrap())
        .unwrap()
}

fn db(path: &Path, sql: &str) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(sql).unwrap();
}

fn value<T: rusqlite::types::FromSql>(path: impl AsRef<Path>, sql: &str) -> T {
    let conn =
        Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn write(root: &Path, path: &str, contents: &[u8]) -> PathBuf {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, contents).unwrap();
    path
}

fn sample(root: &Path) {
    let book = root.join("books/Hải đăng");
    fs::create_dir_all(book.join(".project-runs/run-000002")).unwrap();
    fs::create_dir_all(book.join(".project-runs/run-000003")).unwrap();
    write(&book, ".project.lock", b"");
    for (path, text) in [
        ("project.db", "main"),
        (".project-runs/run-000002/project.db", "edited 🌊"),
        (".project-runs/run-000003/project.db", "inactive"),
    ] {
        db(
            &book.join(path),
            &format!(
                "PRAGMA user_version=12; CREATE TABLE translations(id INTEGER PRIMARY KEY, edited TEXT); INSERT INTO translations VALUES (23, '{text}');"
            ),
        );
    }
    db(
        &book.join(".project-runs/catalog.sqlite3"),
        "CREATE TABLE runs(number INTEGER PRIMARY KEY, active INTEGER, main INTEGER);
         INSERT INTO runs VALUES (1,0,1),(2,1,0),(3,0,0);
         CREATE TABLE metadata(name TEXT PRIMARY KEY,value TEXT);
         INSERT INTO metadata VALUES ('project_title','Hải đăng');",
    );
    db(
        &root.join("token-usage.db"),
        "CREATE TABLE usage(request_id TEXT PRIMARY KEY, tokens INTEGER); INSERT INTO usage VALUES ('request-5', 321);",
    );
    db(
        &root.join("library.db"),
        "CREATE TABLE books(name TEXT); INSERT INTO books VALUES ('Hải đăng');",
    );
    write(root, "web-settings.json", br#"{"locale":"vi"}"#);
    write(
        &book,
        ".project-runs/run-000002/source/Tập 1.epub",
        b"synthetic source",
    );
    write(&book, "exports/book.m4b", b"synthetic export");
    write(root, "voices/Nora.wav", b"synthetic voice");
    fs::create_dir(book.join("empty")).unwrap();
    let audio = write(
        &book,
        ".project-runs/run-000002/audio/chapter.mp3",
        b"synthetic sound",
    );
    let timestamp = SystemTime::UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_700);
    File::options()
        .write(true)
        .open(audio)
        .unwrap()
        .set_times(FileTimes::new().set_modified(timestamp))
        .unwrap();
}

#[test]
fn backs_up_all_runs_and_restores_exact_contents_and_media_times() {
    let scratch = scratch();
    let source = scratch.path().join("source");
    let backup = scratch.path().join("backup");
    let restored = scratch.path().join("phục hồi");
    sample(&source);
    let manifest = backup_library(&source, &backup).unwrap();
    assert_eq!(verify_backup(&backup).unwrap(), manifest);
    let result = restore_library(&backup, &restored, RestoreMode::Exact).unwrap();
    assert_eq!(result.manifest, manifest);
    assert!(result.upgrades.is_empty());
    let book = restored.join("books/Hải đăng");
    let catalog = book.join(".project-runs/catalog.sqlite3");
    assert_eq!(
        value::<i64>(&catalog, "SELECT number FROM runs WHERE active=1"),
        2
    );
    assert_eq!(
        value::<i64>(&catalog, "SELECT number FROM runs WHERE main=1"),
        1
    );
    assert_eq!(
        value::<String>(
            &catalog,
            "SELECT value FROM metadata WHERE name='project_title'"
        ),
        "Hải đăng"
    );
    let run2 = book.join(".project-runs/run-000002");
    assert_eq!(
        value::<String>(
            run2.join("project.db"),
            "SELECT edited FROM translations WHERE id=23"
        ),
        "edited 🌊"
    );
    assert_eq!(
        value::<String>(
            book.join(".project-runs/run-000003/project.db"),
            "SELECT edited FROM translations WHERE id=23"
        ),
        "inactive"
    );
    assert_eq!(
        value::<i64>(
            restored.join("token-usage.db"),
            "SELECT tokens FROM usage WHERE request_id='request-5'"
        ),
        321
    );
    assert_eq!(
        fs::read(run2.join("audio/chapter.mp3")).unwrap(),
        b"synthetic sound"
    );
    assert_eq!(
        fs::metadata(run2.join("audio/chapter.mp3"))
            .unwrap()
            .modified()
            .unwrap(),
        fs::metadata(source.join("books/Hải đăng/.project-runs/run-000002/audio/chapter.mp3"))
            .unwrap()
            .modified()
            .unwrap()
    );
    assert!(book.join("empty").is_dir());
    assert!(backup_library(&source, &backup).is_err());
    assert!(restore_library(&backup, &restored, RestoreMode::Exact).is_err());
    assert!(backup_library(&source, &source.join("inside")).is_err());
    assert!(restore_library(&backup, &backup.join("inside"), RestoreMode::Exact).is_err());
}

#[test]
fn snapshots_committed_pages_from_a_disconnected_wal_without_touching_source() {
    let scratch = scratch();
    let source = scratch.path().join("source");
    fs::create_dir(&source).unwrap();
    let generating = scratch.path().join("generating.db");
    let conn = Connection::open(&generating).unwrap();
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; CREATE TABLE usage(request_id TEXT, tokens INTEGER); INSERT INTO usage VALUES ('in WAL', 93);").unwrap();
    for (from, to) in [
        ("generating.db", "token-usage.db"),
        ("generating.db-wal", "token-usage.db-wal"),
    ] {
        fs::copy(scratch.path().join(from), source.join(to)).unwrap();
    }
    drop(conn);
    let base = fs::read(source.join("token-usage.db")).unwrap();
    let wal = fs::read(source.join("token-usage.db-wal")).unwrap();
    let backup = scratch.path().join("backup");
    let manifest = backup_library(&source, &backup).unwrap();
    assert_eq!(manifest.entries.len(), 1);
    assert_eq!(fs::read(source.join("token-usage.db-wal")).unwrap(), wal);
    assert_eq!(fs::read(source.join("token-usage.db")).unwrap(), base);
    assert!(!source.join("token-usage.db-shm").exists());
    let restored = scratch.path().join("restored");
    restore_library(&backup, &restored, RestoreMode::Exact).unwrap();
    assert_eq!(
        value::<i64>(
            restored.join("token-usage.db"),
            "SELECT tokens FROM usage WHERE request_id='in WAL'"
        ),
        93
    );
    assert!(!restored.join("token-usage.db-wal").exists());
}

#[test]
fn rejects_tampered_payload_and_extra_files() {
    let scratch = scratch();
    let source = scratch.path().join("source");
    let backup = scratch.path().join("backup");
    let restored = scratch.path().join("restored");
    sample(&source);
    backup_library(&source, &backup).unwrap();
    let extra = write(&backup, "library/unexpected", b"new");
    assert!(verify_backup(&backup).is_err());
    fs::remove_file(extra).unwrap();
    write(&backup, "library/voices/Nora.wav", b"synthetic nOise");
    assert!(verify_backup(&backup).is_err());
    assert!(restore_library(&backup, &restored, RestoreMode::Exact).is_err());
    assert!(!restored.exists());
}

#[test]
fn refuses_busy_project_and_missing_catalog_run() {
    let scratch = scratch();
    let source = scratch.path().join("source");
    let backup = scratch.path().join("backup");
    sample(&source);
    let lock = File::options()
        .read(true)
        .write(true)
        .open(source.join("books/Hải đăng/.project.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let error = backup_library(&source, &backup).unwrap_err();
    assert!(
        format!("{error:#}").contains("Project is busy"),
        "{error:#}"
    );
    drop(lock);
    fs::remove_file(source.join("books/Hải đăng/.project-runs/run-000003/project.db")).unwrap();
    let error = backup_library(&source, &backup).unwrap_err();
    assert!(
        format!("{error:#}").contains("Missing database for project run 3"),
        "{error:#}"
    );
    assert!(!backup.exists());
}

#[test]
fn refuses_missing_catalog_even_when_no_other_runs_remain() {
    let scratch = scratch();
    let source = scratch.path().join("source");
    let backup = scratch.path().join("backup");
    let book = source.join("books/Hải đăng");
    let versions = book.join(".project-runs");
    fs::create_dir_all(&versions).unwrap();
    db(
        &book.join("project.db"),
        "CREATE TABLE chapters(id INTEGER PRIMARY KEY)",
    );
    let before = fs::read(book.join("project.db")).unwrap();
    let error = backup_library(&source, &backup).unwrap_err();
    assert!(
        format!("{error:#}").contains("Missing project catalog"),
        "{error:#}"
    );
    assert!(!backup.exists());
    assert!(!versions.join("catalog.sqlite3").exists());
    assert_eq!(before, fs::read(book.join("project.db")).unwrap());
    fs::remove_dir(versions).unwrap();
    backup_library(&source, &backup).unwrap();
    verify_backup(&backup).unwrap();
}

#[test]
fn incomplete_but_hash_consistent_backup_cannot_be_verified_or_restored() {
    let scratch = scratch();
    let source = scratch.path().join("source");
    let backup = scratch.path().join("backup");
    let restored = scratch.path().join("restored");
    sample(&source);
    let mut manifest = backup_library(&source, &backup).unwrap();
    let relative = "books/Hải đăng/.project-runs/catalog.sqlite3";
    fs::remove_file(backup.join("library").join(relative)).unwrap();
    assert!(manifest.entries.remove(relative).is_some());
    let bytes = serde_json::to_vec(&manifest).unwrap();
    fs::write(backup.join("manifest.json"), &bytes).unwrap();
    let error = verify_backup(&backup).unwrap_err();
    assert!(
        format!("{error:#}").contains("Missing project catalog"),
        "{error:#}"
    );
    for mode in [RestoreMode::Exact, RestoreMode::UpgradeToV12] {
        let error = restore_library(&backup, &restored, mode).unwrap_err();
        assert!(
            format!("{error:#}").contains("Missing project catalog"),
            "{error:#}"
        );
        assert!(!restored.exists());
    }
    assert_eq!(fs::read(backup.join("manifest.json")).unwrap(), bytes);
    assert!(source.join(relative).is_file());
}

#[test]
fn rejects_database_with_dangling_foreign_key() {
    let scratch = scratch();
    let source = scratch.path().join("source");
    let book = source.join("book");
    fs::create_dir_all(&book).unwrap();
    db(
        &book.join("project.db"),
        "PRAGMA foreign_keys=OFF;
        CREATE TABLE chapters(id INTEGER PRIMARY KEY);
        CREATE TABLE spans(chapter INTEGER REFERENCES chapters(id));
        INSERT INTO spans VALUES (7);",
    );
    let backup = scratch.path().join("backup");
    let error = backup_library(&source, &backup).unwrap_err();
    assert!(
        format!("{error:#}").contains("SQLite foreign key check failed"),
        "{error:#}"
    );
    assert!(!backup.exists());
}

#[test]
fn refuses_hard_links() {
    let scratch = scratch();
    let source = scratch.path().join("source");
    let outside_file = write(scratch.path(), "outside.txt", b"outside");
    fs::create_dir(&source).unwrap();
    fs::hard_link(outside_file, source.join("linked.txt")).unwrap();
    let error = backup_library(&source, &scratch.path().join("backup")).unwrap_err();
    assert!(
        format!("{error:#}").contains("Hard-linked file"),
        "{error:#}"
    );
}

#[cfg(windows)]
fn link_directory(target: &Path, link: &Path) {
    // Junction creation exercises generic reparse detection without requiring
    // Windows Developer Mode or a symlink privilege.
    let result = std::process::Command::new("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(
            link.components()
                .collect::<PathBuf>()
                .display()
                .to_string()
                .trim_start_matches(r"\\?\"),
        )
        .arg(
            target
                .components()
                .collect::<PathBuf>()
                .display()
                .to_string()
                .trim_start_matches(r"\\?\"),
        )
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[cfg(unix)]
fn link_directory(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
fn refuses_reparse_points_in_tree_and_operation_paths() {
    let scratch = scratch();
    let source = scratch.path().join("source");
    let backup = scratch.path().join("backup");
    let outside = scratch.path().join("outside");
    fs::create_dir_all(outside.join("nested")).unwrap();
    fs::create_dir(&source).unwrap();
    let inside_link = source.join("junction");
    link_directory(&outside, &inside_link);
    assert!(backup_library(&source, &backup).is_err());
    assert!(backup_library(&inside_link.join("nested"), &backup).is_err());
    #[cfg(windows)]
    fs::remove_dir(inside_link).unwrap();
    #[cfg(unix)]
    fs::remove_file(inside_link).unwrap();
    let outside_link = scratch.path().join("outside-link");
    link_directory(&outside, &outside_link);
    assert!(backup_library(&source, &outside_link.join("nested/backup")).is_err());
    assert!(!outside.join("nested/backup").exists());
}

const SCHEMA_V8: &str = "
    PRAGMA user_version=8;
    CREATE TABLE settings(name TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE volumes(id INTEGER PRIMARY KEY);
    CREATE TABLE volume_runs(volume_id INTEGER, number INTEGER, PRIMARY KEY(volume_id,number));
    CREATE TABLE chapters(id INTEGER PRIMARY KEY, text TEXT);
    CREATE TABLE characters(id INTEGER PRIMARY KEY, name TEXT NOT NULL);
    CREATE TABLE aliases(name TEXT, folded TEXT, character INTEGER REFERENCES characters(id));
    CREATE TABLE address_rules(speaker INTEGER REFERENCES characters(id), target INTEGER REFERENCES characters(id), target_kind TEXT, chapter INTEGER REFERENCES chapters(id));
    CREATE TABLE suggestions(source INTEGER REFERENCES characters(id), target INTEGER REFERENCES characters(id));
    CREATE TABLE suggestion_rejections(first INTEGER REFERENCES characters(id), second INTEGER REFERENCES characters(id));
    CREATE TABLE voices(engine TEXT,version TEXT,role TEXT,model TEXT,voice TEXT,locked INTEGER, PRIMARY KEY(engine,version,role));
    CREATE TABLE spans(id INTEGER PRIMARY KEY, chapter INTEGER REFERENCES chapters(id), role TEXT, character INTEGER REFERENCES characters(id), addressee_kind TEXT, addressee INTEGER REFERENCES characters(id));
    CREATE TABLE translations(span INTEGER REFERENCES spans(id), language TEXT, edited TEXT, stale INTEGER);
    CREATE TABLE audio(chapter INTEGER REFERENCES chapters(id), current INTEGER);
    CREATE TABLE work(unit INTEGER PRIMARY KEY, state TEXT, fingerprint TEXT);
    INSERT INTO chapters VALUES (7, 'Night');
    INSERT INTO characters VALUES (4, 'Nora'),(9, 'CÁC BẠN');
    INSERT INTO aliases VALUES ('Học sinh', 'học sinh', 4),('みんな','みんな',4);
    INSERT INTO voices VALUES ('vieneu','vi','character:4','vieneu:demo','Nora',1),('vieneu','vi','character:9','vieneu:demo','Crowd',1);
    INSERT INTO spans VALUES (1, 7, 'narrator', 4, 'character', 9), (2, 7, 'character', 9, 'unknown', NULL);
    INSERT INTO translations VALUES (1, 'vi', 'Ánh đèn.', 0), (2, 'vi', NULL, 0);
    INSERT INTO audio VALUES (7, 1);
    INSERT INTO work VALUES (1, 'done', 'original-digest'),(2, 'uncertain', 'untouched');
";

const V11_FIELDS: &str = "
    ALTER TABLE spans ADD COLUMN speaker_id TEXT NOT NULL DEFAULT '';
    ALTER TABLE spans ADD COLUMN pov_character_id TEXT;
    CREATE TABLE chapter_povs(chapter INTEGER PRIMARY KEY, pov_character_id TEXT);
    PRAGMA user_version=11;
";

#[test]
fn upgrades_v8_through_v11_only_in_the_restored_copy() {
    let scratch = scratch();
    let source = scratch.path().join("source");
    let backup = scratch.path().join("backup");
    let restored = scratch.path().join("restored");
    for version in 8..=11 {
        let project = source.join(format!("v{version}"));
        fs::create_dir_all(&project).unwrap();
        let database = project.join("project.db");
        db(&database, SCHEMA_V8);
        if version == 11 {
            db(&database, V11_FIELDS);
        }
        if matches!(version, 9 | 10) {
            db(
                &database,
                &format!(
                    "ALTER TABLE spans ADD COLUMN speaker_id TEXT NOT NULL DEFAULT '';
                     ALTER TABLE spans ADD COLUMN pov_character_id TEXT;
                     PRAGMA user_version={version};"
                ),
            );
        }
        if version == 10 {
            db(
                &database,
                "CREATE TABLE chapter_povs(
                    chapter INTEGER PRIMARY KEY REFERENCES chapters(id),
                    pov_type TEXT, pov_character_id TEXT,
                    CHECK((pov_type='first_person') = (pov_character_id IS NOT NULL)));
                INSERT INTO chapter_povs VALUES (7, 'first_person', 'char_4');",
            );
        }
    }
    let manifest = backup_library(&source, &backup).unwrap();
    let upgraded = restore_library(&backup, &restored, RestoreMode::UpgradeToV12).unwrap();
    assert_eq!(
        upgraded
            .upgrades
            .iter()
            .map(|change| (change.from, change.to))
            .collect::<Vec<_>>(),
        vec![(10, 12), (11, 12), (8, 12), (9, 12)]
    );
    assert_eq!(verify_backup(&backup).unwrap(), manifest);
    for version in 8..=11 {
        let old = source.join(format!("v{version}/project.db"));
        let new = restored.join(format!("v{version}/project.db"));
        assert_eq!(value::<i64>(old, "PRAGMA user_version"), version);
        assert_eq!(value::<i64>(&new, "PRAGMA user_version"), 12);
        assert_eq!(
            value::<String>(
                &new,
                "SELECT sql FROM sqlite_schema WHERE type='index' AND name='aliases_by_character'"
            ),
            "CREATE INDEX aliases_by_character ON aliases(character)"
        );
        assert_eq!(
            value::<String>(&new, "SELECT edited FROM translations WHERE span=1"),
            "Ánh đèn."
        );
        assert_eq!(
            value::<String>(
                &new,
                "SELECT state || ':' || fingerprint FROM work WHERE unit=2"
            ),
            "uncertain:untouched"
        );
        assert_eq!(value::<i64>(&new, "SELECT count(*) FROM studio_job"), 0);
        assert_eq!(
            value::<i64>(&new, "SELECT count(*) FROM chapter_audio_cues"),
            0
        );
        assert_eq!(
            value::<i64>(&new, "SELECT count(*) FROM translation_origins"),
            0
        );
    }
    let old_registry = restored.join("v8/project.db");
    assert_eq!(
        value::<String>(
            &old_registry,
            "SELECT pov_character_id FROM spans WHERE id=1"
        ),
        value::<String>(&old_registry, "SELECT public_id FROM characters WHERE id=4")
    );
    assert_eq!(
        value::<String>(&old_registry, "SELECT speaker_id FROM spans WHERE id=2"),
        "SYS_CROWD"
    );
    assert_eq!(
        value::<i64>(
            &old_registry,
            "SELECT locked FROM voices WHERE role='crowd'"
        ),
        1
    );
    assert_eq!(
        value::<i64>(&old_registry, "SELECT current FROM audio WHERE chapter=7"),
        0
    );
    assert_eq!(
        value::<i64>(&old_registry, "SELECT stale FROM translations WHERE span=1"),
        0
    );
    let archived: String = value(
        &old_registry,
        "SELECT value FROM settings WHERE name='registry_legacy_character:9'",
    );
    let archived: serde_json::Value = serde_json::from_str(&archived).unwrap();
    assert_eq!(archived["character"][0]["name"], "CÁC BẠN");
    assert_eq!(
        value::<i64>(
            &old_registry,
            "SELECT count(*) FROM aliases WHERE name='みんな'"
        ),
        0
    );
    let prescan_db = restored.join("v10/project.db");
    assert_eq!(
        value::<String>(
            &prescan_db,
            "SELECT pov_character_id FROM chapter_povs WHERE chapter=7"
        ),
        "char_4"
    );
    db(
        &prescan_db,
        "UPDATE chapter_povs SET pov_character_id=NULL WHERE chapter=7;",
    );
}

#[test]
fn v8_indexes_aliases_before_retirement_and_preserves_archive_order() {
    let scratch = scratch();
    let source = scratch.path().join("source");
    let backup = scratch.path().join("backup");
    let restored = scratch.path().join("restored");
    for (project, setup) in [
        (
            "plain",
            "CREATE UNIQUE INDEX alias_key ON aliases(folded,character);
             CREATE TRIGGER check_alias_index BEFORE DELETE ON aliases
             WHEN NOT EXISTS (SELECT 1 FROM sqlite_schema WHERE name='aliases_by_character')
             BEGIN SELECT RAISE(ABORT,'missing early alias index'); END;",
        ),
        ("prior", "CREATE INDEX ix ON aliases(character,folded)"),
    ] {
        let dir = source.join(project);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("project.db");
        db(&path, SCHEMA_V8);
        db(
            &path,
            "INSERT INTO aliases VALUES ('Zulu','zulu',9),('Crowd','crowd',4),
                ('Alpha','alpha',9),('Zulu','zulu',4);",
        );
        db(&path, setup);
    }
    backup_library(&source, &backup).unwrap();
    restore_library(&backup, &restored, RestoreMode::UpgradeToV12).unwrap();
    for project in ["plain", "prior"] {
        let path = restored.join(project).join("project.db");
        let archive = |key: &str| {
            let raw: String = value(
                &path,
                &format!("SELECT value FROM settings WHERE name='registry_legacy_{key}'"),
            );
            serde_json::from_str::<serde_json::Value>(&raw).unwrap()
        };
        let mut retired = serde_json::json!([["みんな", "みんな"], ["Crowd", "crowd"]]);
        let mut system = serde_json::json!([
            {"name":"Zulu", "folded":"zulu", "character":9},
            {"name":"Alpha", "folded":"alpha", "character":9}
        ]);
        if project == "prior" {
            retired.as_array_mut().unwrap().reverse();
            system.as_array_mut().unwrap().reverse();
        }
        assert_eq!(archive("aliases:4"), retired);
        assert_eq!(archive("character:9")["aliases"], system);
        assert_eq!(value::<i64>(&path, "SELECT count(*) FROM aliases"), 2);
        assert_eq!(
            value::<i64>(&path, "SELECT character FROM aliases WHERE folded='zulu'"),
            4
        );
    }
}

#[test]
fn malformed_v8_alias_leaves_the_backup_restorable_without_the_index() {
    let scratch = scratch();
    let source = scratch.path().join("source");
    let backup = scratch.path().join("backup");
    let restored = scratch.path().join("restored");
    fs::create_dir_all(&source).unwrap();
    let path = source.join("project.db");
    db(&path, SCHEMA_V8);
    db(&path, "INSERT INTO aliases VALUES (x'ff','bad',9);");
    let manifest = backup_library(&source, &backup).unwrap();
    let error = restore_library(&backup, &restored, RestoreMode::UpgradeToV12).unwrap_err();
    assert!(format!("{error:#}").contains("Unexpected binary value in legacy registry"));
    assert!(!restored.exists());
    assert_eq!(verify_backup(&backup).unwrap(), manifest);
    restore_library(&backup, &restored, RestoreMode::Exact).unwrap();
    let exact = restored.join("project.db");
    assert_eq!(value::<i64>(&exact, "PRAGMA user_version"), 8);
    assert_eq!(value::<i64>(&exact, "SELECT count(*) FROM aliases"), 3);
    assert_eq!(
        value::<i64>(
            &exact,
            "SELECT count(*) FROM sqlite_schema WHERE name='aliases_by_character'"
        ),
        0
    );
}

#[test]
fn rejects_unupgradeable_database_without_leaving_a_destination() {
    let scratch = scratch();
    let source = scratch.path().join("source");
    let backup = scratch.path().join("backup");
    let restored = scratch.path().join("restored");
    for (folder, schema) in [("first", V11_FIELDS), ("last", "PRAGMA user_version=13;")] {
        let project = source.join(folder);
        fs::create_dir_all(&project).unwrap();
        db(&project.join("project.db"), SCHEMA_V8);
        db(&project.join("project.db"), schema);
    }
    let manifest = backup_library(&source, &backup).unwrap();
    let result = restore_library(&backup, &restored, RestoreMode::UpgradeToV12).unwrap_err();
    assert!(
        format!("{result:#}").contains("Unsupported project schema v13"),
        "{result:#}"
    );
    assert!(!restored.exists());
    assert_eq!(verify_backup(&backup).unwrap(), manifest);
    restore_library(&backup, &restored, RestoreMode::Exact).unwrap();
    assert_eq!(
        value::<i64>(restored.join("last/project.db"), "PRAGMA user_version"),
        13
    );
}
