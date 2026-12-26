use anyhow::Result;
use reader_storage::{library, open_project, projects};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

const SCHEMA: &str = include_str!("../../importer/src/project-v12.sql");
const CATALOG: &str = include_str!("../../importer/src/catalog.sql");

fn sha256_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn sha256_file(path: &Path) -> String {
    sha256_bytes(&fs::read(path).unwrap())
}

struct DbSpec<'a> {
    novel_id: &'a str,
    workspace_marker: Option<&'a str>,
    title: &'a str,
    author: Option<&'a str>,
    legacy_author: Option<&'a str>,
    volumes: &'a [(i64, &'a str, &'a str, &'a str)],
    wal: bool,
}

fn populate_db(db_path: &Path, spec: &DbSpec<'_>) -> Result<()> {
    let db = Connection::open(db_path)?;
    db.execute_batch(SCHEMA)?;
    db.execute_batch("PRAGMA foreign_keys=ON;")?;
    db.execute(
        "INSERT INTO settings(name,value) VALUES
            ('novel_id',?1),
            ('project_title',?2),
            ('source_language','en'),
            ('target_language','vi'),
            ('volume_source_language:1','en')",
        params![spec.novel_id, spec.title],
    )?;
    if let Some(marker) = spec.workspace_marker {
        db.execute(
            "INSERT INTO settings(name,value) VALUES ('native_workspace',?)",
            [marker],
        )?;
        if marker == "analysis-v1" || marker == "web-copy-v1" {
            db.execute(
                "INSERT INTO settings(name,value) VALUES ('native_production',?)",
                ["a".repeat(64)],
            )?;
        }
    }
    if let Some(a) = spec.author {
        db.execute("INSERT INTO settings(name,value) VALUES ('author',?)", [a])?;
    }
    if let Some(a) = spec.legacy_author {
        db.execute(
            "INSERT INTO settings(name,value) VALUES ('project_author',?)",
            [a],
        )?;
    }
    for (id, vol_title, rel_path, digest) in spec.volumes {
        db.execute(
            "INSERT INTO volumes(id,title,source_name,source_path,source_sha256) VALUES (?1,?2,?2,?3,?4)",
            params![id, vol_title, rel_path, digest],
        )?;
        db.execute(
            "INSERT INTO chapters(volume_id,run_number,title,text,included) VALUES (?1,1,'Chapter 1','Hello world.',1)",
            [id],
        )?;
    }
    if spec.wal {
        let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        assert!(mode.eq_ignore_ascii_case("wal"));
        let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }
    db.close().map_err(|(_, e)| e)?;
    Ok(())
}

fn create_project(
    books: &Path,
    dir_name: &str,
    novel_id: &str,
    workspace_marker: Option<&str>,
    title: &str,
    author: Option<&str>,
    source_bytes: &[u8],
) -> Result<PathBuf> {
    fs::create_dir_all(books)?;
    let root = books.join(dir_name);
    fs::create_dir(&root)?;
    File::create(root.join(".project.lock"))?;
    let source_dir = root.join("source");
    fs::create_dir(&source_dir)?;
    fs::write(source_dir.join("original.txt"), source_bytes)?;
    let runs_dir = root.join(".project-runs");
    fs::create_dir(&runs_dir)?;
    {
        let cat = Connection::open(runs_dir.join("catalog.sqlite3"))?;
        cat.execute_batch(CATALOG)?;
        cat.execute(
            "INSERT INTO metadata(name,value) VALUES('project_title',?)",
            [title],
        )?;
        cat.close().map_err(|(_, e)| e)?;
    }
    let digest = sha256_bytes(source_bytes);
    populate_db(
        &root.join("project.db"),
        &DbSpec {
            novel_id,
            workspace_marker,
            title,
            author,
            legacy_author: None,
            volumes: &[(1, "Volume 1", "source/original.txt", &digest)],
            wal: true,
        },
    )?;
    Ok(root)
}

#[cfg(windows)]
fn create_junction(link: &Path, target: &Path) -> Result<()> {
    let parent = link.parent().unwrap();
    let name = link.file_name().unwrap();
    let output = std::process::Command::new("cmd.exe")
        .current_dir(parent)
        .args(["/D", "/C", "mklink", "/J"])
        .arg(name)
        .arg(target)
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "mklink /J failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn open_project_matches_the_library_entry_and_active_run() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let books = tmp.path().join("Books");
    let project = create_project(
        &books,
        "Đèn-Biển",
        "novel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        Some("import-v1"),
        "Đèn biển",
        None,
        b"Synthetic chapter",
    )?;
    let broken = books.join("broken");
    fs::create_dir(&broken)?;
    fs::write(broken.join("project.db"), b"invalid")?;

    // Keep a forward slash in the requested Windows path. Cache keys depend on raw bytes.
    let requested = tmp.path().join("Books/Đèn-Biển");
    let check = |run| -> Result<()> {
        let scanned = library(&books)?;
        assert_eq!(scanned.unavailable.len(), 1);
        let expected = &scanned.books[0];
        let book = open_project(&requested)?;
        assert_eq!(book.run, run);
        assert_eq!(&book, expected);
        assert_eq!(book.cache_id(1), expected.cache_id(1));
        assert_eq!(book.revision_digest()?, expected.revision_digest()?);
        Ok(())
    };
    check(1)?;
    let runs = project.join(".project-runs");
    let second = runs.join("run-000002");
    fs::create_dir(&second)?;
    fs::copy(project.join("project.db"), second.join("project.db"))?;
    Connection::open(runs.join("catalog.sqlite3"))?.execute_batch(
        "UPDATE runs SET active=0; INSERT INTO runs(number,active,main) VALUES(2,1,0);",
    )?;
    check(2)?;

    for path in [broken, books.join("missing"), books.join("Đèn-biển")] {
        assert_eq!(
            open_project(&path).unwrap_err().to_string(),
            "Project unavailable"
        );
    }
    // Even an active second run needs a project.db at the library entry.
    fs::remove_file(project.join("project.db"))?;
    assert!(open_project(&requested).is_err());
    Ok(())
}

#[test]
fn remove_native_project_preserves_external_files_and_does_not_resurrect_on_rescan() -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("Thư viện # ").tempdir()?;
    let ws = tmp.path();
    let books = ws.join("Books");
    let outside = ws.join("Outside");
    fs::create_dir_all(outside.join("exports"))?;
    fs::create_dir_all(ws.join("voices"))?;
    fs::create_dir_all(ws.join("recordings"))?;

    let src_bytes = b"Synthetic chapter text for Noveloud 40 removal test.";
    let ext_source = outside.join("original.txt");
    let ext_export = outside.join("exports/book.m4b");
    let ext_voice = ws.join("voices/nora.wav");
    let ext_cache = ws.join("recordings/shared.mp3");
    let ext_ledger = ws.join("token-usage.db");
    fs::write(&ext_source, src_bytes)?;
    fs::write(&ext_export, b"exported-m4b-payload")?;
    fs::write(&ext_voice, b"voice-preset-wav")?;
    fs::write(&ext_cache, b"shared-recording-mp3")?;
    fs::write(&ext_ledger, b"ai-ledger-bytes")?;

    let target = create_project(
        &books,
        "bo-target-01",
        "novel_00000000000000000000000000000001",
        Some("import-v1"),
        "Ngọn đèn ven biển",
        Some("An Nhiên"),
        src_bytes,
    )?;
    let sibling = create_project(
        &books,
        "bo-sibling-02",
        "novel_00000000000000000000000000000002",
        Some("import-v1"),
        "Bến sông",
        Some("Lê Ngọc"),
        b"Different book bytes.",
    )?;

    // Populate legitimate project-owned subdirectories and an unexported translation.
    {
        let db = Connection::open(target.join("project.db"))?;
        db.execute(
            "INSERT INTO spans(id,chapter,start,end,role,segment_type,speaker_id) VALUES (1,1,0,5,'narrator','narration','SYS_NARRATOR')",
            [],
        )?;
        db.execute(
            "INSERT INTO translations(span,language,generated,edited,stale) VALUES (1,'vi','Bản dịch chưa xuất',NULL,0)",
            [],
        )?;
        let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        db.close().map_err(|(_, e)| e)?;
    }
    fs::write(target.join("source/cover.png"), b"png-bytes")?;
    fs::create_dir_all(target.join("audio/vi/.previous"))?;
    fs::write(target.join("audio/vi/0001.mp3"), b"chapter-audio")?;
    fs::write(
        target.join("audio/vi/.previous/toan-bo-deadbeefdeadbeef.mp3"),
        b"archived-mp3",
    )?;
    fs::create_dir_all(target.join(".native-backups"))?;
    fs::write(
        target.join(".native-backups/run-000001-snap.sqlite3"),
        b"backup-db",
    )?;
    fs::create_dir_all(target.join(".native-version-backups/run-000001-abc"))?;
    fs::write(
        target.join(".native-version-backups/run-000001-abc/catalog.sqlite3"),
        b"cat-bak",
    )?;
    fs::write(
        target.join(".native-version-backups/run-000001-abc/project.db"),
        b"db-bak",
    )?;
    fs::create_dir_all(target.join("cache/segments"))?;
    fs::write(target.join("cache/segments/ch1.wav"), b"private-wav")?;
    fs::create_dir(target.join(".volume-append"))?;

    let hashes_before = [
        (&ext_source, sha256_file(&ext_source)),
        (&ext_export, sha256_file(&ext_export)),
        (&ext_voice, sha256_file(&ext_voice)),
        (&ext_cache, sha256_file(&ext_cache)),
        (&ext_ledger, sha256_file(&ext_ledger)),
        (
            &sibling.join("project.db"),
            sha256_file(&sibling.join("project.db")),
        ),
    ];

    assert_eq!(library(&books)?.books.len(), 2);
    assert_eq!(
        projects::duplicate(&books, &ext_source)?,
        Some(target.clone())
    );

    projects::remove(&books, &target)?;

    assert!(!target.exists());
    assert!(!books.join(".removing").exists());

    // Rescan must never resurrect the removed project.
    let scanned = library(&books)?;
    assert!(scanned.unavailable.is_empty(), "{:?}", scanned.unavailable);
    assert_eq!(scanned.books.len(), 1);
    assert_eq!(scanned.books[0].title, "Bến sông");
    assert_eq!(projects::duplicate(&books, &ext_source)?, None);

    for (path, before) in hashes_before {
        assert_eq!(sha256_file(path), before, "Modified {}", path.display());
    }
    Ok(())
}

#[test]
fn remove_multi_run_project_and_crashed_staging_never_resurrect() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let books = tmp.path().join("Books");
    let src1 = b"Run 1 synthetic source bytes";
    let src2 = b"Run 2 synthetic extra volume";

    let project = create_project(
        &books,
        "bo-multi",
        "novel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        Some("web-copy-v1"),
        "Đèn biển",
        Some("Tác giả A"),
        src1,
    )?;
    let run2 = project.join(".project-runs/run-000002");
    fs::create_dir_all(run2.join("source"))?;
    fs::write(run2.join("source/Tập 1.epub"), src1)?;
    fs::write(run2.join("source/volume-0002.txt"), src2)?;
    populate_db(
        &run2.join("project.db"),
        &DbSpec {
            novel_id: "novel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            workspace_marker: Some("web-copy-v1"),
            title: "Đèn biển",
            author: Some("Tác giả A"),
            legacy_author: None,
            volumes: &[
                (
                    1,
                    "Tập 1",
                    ".project-runs/run-000002/source/Tập 1.epub",
                    &sha256_bytes(src1),
                ),
                (2, "Tập 2", "source/volume-0002.txt", &sha256_bytes(src2)),
            ],
            wal: false,
        },
    )?;
    {
        let cat = Connection::open(project.join(".project-runs/catalog.sqlite3"))?;
        cat.execute_batch(
            "UPDATE runs SET active=0 WHERE number=1;
             INSERT INTO runs(number,active,main) VALUES(2,1,0);
             UPDATE allocation SET highest=2 WHERE id=1;",
        )?;
        cat.close().map_err(|(_, e)| e)?;
    }

    // Simulate a previous interrupted removal sitting inside `Books/.removing/tx-stale/project`.
    let crashed_src = b"Previously deleted project bytes";
    let crashed_input = tmp.path().join("crashed.txt");
    fs::write(&crashed_input, crashed_src)?;
    let stale_tx = books.join(".removing/tx-stale");
    fs::create_dir_all(&stale_tx)?;
    File::create(stale_tx.join(".tx.lock"))?;
    fs::write(
        stale_tx.join("intent.json"),
        serde_json::json!({
            "schema": 1,
            "novel_id": "novel_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "project": "bo-crashed"
        })
        .to_string(),
    )?;
    create_project(
        &stale_tx,
        "project",
        "novel_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        Some("import-v1"),
        "Đã xóa dở",
        None,
        crashed_src,
    )?;

    // Interrupted removal in `.removing/tx-stale/project` must NOT resurrect on scan or duplicate check.
    let mid = library(&books)?;
    assert!(mid.unavailable.is_empty(), "{:?}", mid.unavailable);
    assert_eq!(mid.books.len(), 1);
    assert_eq!(mid.books[0].title, "Đèn biển");
    assert_eq!(projects::duplicate(&books, &crashed_input)?, None);

    // Removing the remaining project also sweeps the stale completed staging entry cleanly.
    projects::remove(&books, &project)?;
    assert!(!project.exists());
    assert!(!stale_tx.exists());
    assert!(!books.join(".removing").exists());
    let after = library(&books)?;
    assert!(after.books.is_empty() && after.unavailable.is_empty());
    Ok(())
}

#[test]
fn remove_refuses_external_unowned_demo_and_out_of_library_projects() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let books = tmp.path().join("Books");
    let external_dir = tmp.path().join("External");

    // 1. Unowned WebApp-style project inside library (no native_workspace marker).
    let unowned = create_project(
        &books,
        "webapp-book",
        "novel_11111111111111111111111111111111",
        None,
        "WebApp Book",
        Some("Author"),
        b"webapp source",
    )?;
    let unowned_db_before = sha256_file(&unowned.join("project.db"));
    assert!(projects::remove(&books, &unowned).is_err());
    assert!(unowned.join("project.db").is_file());
    assert!(unowned.join("source/original.txt").is_file());
    assert_eq!(sha256_file(&unowned.join("project.db")), unowned_db_before);

    // 2. Demo fixture marked `native_demo = 'lighthouse-v1'`.
    let demo = create_project(
        &books,
        "lighthouse",
        "novel_22222222222222222222222222222222",
        Some("analysis-v1"),
        "Lighthouse",
        None,
        b"demo source",
    )?;
    {
        let db = Connection::open(demo.join("project.db"))?;
        db.execute(
            "INSERT INTO settings(name,value) VALUES('native_demo','lighthouse-v1')",
            [],
        )?;
        let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        db.close().map_err(|(_, e)| e)?;
    }
    assert!(projects::remove(&books, &demo).is_err());
    assert!(demo.join("project.db").is_file());

    // 3. Owned Native project located OUTSIDE `books`.
    let outside_owned = create_project(
        &external_dir,
        "bo-outside",
        "novel_33333333333333333333333333333333",
        Some("import-v1"),
        "Outside Owned",
        None,
        b"outside source",
    )?;
    assert!(projects::remove(&books, &outside_owned).is_err());
    assert!(outside_owned.join("project.db").is_file());

    // 4. Arbitrary foreign folder inside `books`.
    let foreign = books.join("MyDocuments");
    fs::create_dir_all(&foreign)?;
    fs::write(foreign.join("notes.txt"), b"do not delete")?;
    assert!(projects::remove(&books, &foreign).is_err());
    assert_eq!(fs::read(foreign.join("notes.txt"))?, b"do not delete");

    // 5. Passing library itself, parent traversal, or dot-prefixed directory.
    assert!(projects::remove(&books, &books).is_err());
    assert!(projects::remove(&books, &books.join("../External/bo-outside")).is_err());
    let hidden = books.join(".hidden-dir");
    fs::create_dir(&hidden)?;
    assert!(projects::remove(&books, &hidden).is_err());
    assert!(hidden.is_dir());

    // 6. Schema v11 legacy database even with native_workspace poked in.
    let legacy = create_project(
        &books,
        "legacy-v11",
        "novel_44444444444444444444444444444444",
        Some("import-v1"),
        "Legacy",
        None,
        b"legacy source",
    )?;
    {
        let db = Connection::open(legacy.join("project.db"))?;
        db.execute_batch("PRAGMA user_version=11; PRAGMA wal_checkpoint(TRUNCATE);")?;
        db.close().map_err(|(_, e)| e)?;
    }
    assert!(projects::remove(&books, &legacy).is_err());
    assert!(legacy.join("project.db").is_file());

    Ok(())
}

#[test]
fn remove_refuses_unexpected_non_project_files_inside_owned_project() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let books = tmp.path().join("Books");
    let project = create_project(
        &books,
        "bo-extra",
        "novel_55555555555555555555555555555555",
        Some("import-v1"),
        "Extra File Guard",
        None,
        b"book bytes",
    )?;

    // Unrelated user file at project root.
    let note = project.join("user-notes.txt");
    fs::write(&note, b"precious")?;
    assert!(projects::remove(&books, &project).is_err());
    assert_eq!(fs::read(&note)?, b"precious");
    assert!(project.join("project.db").is_file());
    fs::remove_file(&note)?;

    // User export directory inside project.
    let export_dir = project.join("exports");
    fs::create_dir(&export_dir)?;
    fs::write(export_dir.join("book.m4b"), b"audiobook")?;
    assert!(projects::remove(&books, &project).is_err());
    assert_eq!(fs::read(export_dir.join("book.m4b"))?, b"audiobook");
    fs::remove_file(export_dir.join("book.m4b"))?;
    fs::remove_dir(&export_dir)?;

    // Unrelated file inside `source/`.
    let extra_src = project.join("source/unrelated.docx");
    fs::write(&extra_src, b"doc")?;
    assert!(projects::remove(&books, &project).is_err());
    assert_eq!(fs::read(&extra_src)?, b"doc");
    fs::remove_file(&extra_src)?;

    // Non-empty `.volume-append/`.
    let append_dir = project.join(".volume-append");
    fs::create_dir(&append_dir)?;
    fs::write(append_dir.join("pending.part"), b"partial")?;
    assert!(projects::remove(&books, &project).is_err());
    fs::remove_file(append_dir.join("pending.part"))?;
    fs::remove_dir(&append_dir)?;

    // Once clean, removal succeeds.
    projects::remove(&books, &project)?;
    assert!(!project.exists());
    Ok(())
}

#[test]
fn remove_refuses_busy_locked_wal_and_readonly_projects() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let books = tmp.path().join("Books");
    let project = create_project(
        &books,
        "bo-busy",
        "novel_66666666666666666666666666666666",
        Some("import-v1"),
        "Busy Book",
        None,
        b"busy bytes",
    )?;

    // 1. Project lock held.
    {
        let lock = File::options()
            .read(true)
            .write(true)
            .open(project.join(".project.lock"))?;
        lock.try_lock()?;
        assert!(projects::remove(&books, &project).is_err());
        assert!(project.join("project.db").is_file());
    }

    // 2. Active running studio_job.
    {
        let db = Connection::open(project.join("project.db"))?;
        db.execute(
            "INSERT INTO studio_job VALUES(1,'j1','{}','translate','running','2026-12-17')",
            [],
        )?;
        let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        db.close().map_err(|(_, e)| e)?;
    }
    assert!(projects::remove(&books, &project).is_err());
    assert!(project.join("project.db").is_file());

    // Mark job completed -> now check active chapter_runs.
    {
        let db = Connection::open(project.join("project.db"))?;
        db.execute("UPDATE studio_job SET state='completed' WHERE slot=1", [])?;
        db.execute(
            "INSERT INTO chapter_runs VALUES(1,'translate','vi','running')",
            [],
        )?;
        let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        db.close().map_err(|(_, e)| e)?;
    }
    assert!(projects::remove(&books, &project).is_err());
    {
        let db = Connection::open(project.join("project.db"))?;
        db.execute("DELETE FROM chapter_runs", [])?;
        let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        db.close().map_err(|(_, e)| e)?;
    }

    // 3. Uncheckpointed WAL file.
    let wal = project.join("project.db-wal");
    fs::write(&wal, b"uncheckpointed")?;
    assert!(projects::remove(&books, &project).is_err());
    assert_eq!(fs::read(&wal)?, b"uncheckpointed");
    fs::remove_file(&wal)?;

    // 4. Read-only file inside project.
    let src_copy = project.join("source/original.txt");
    let orig_perms = fs::metadata(&src_copy)?.permissions();
    let mut ro_perms = orig_perms.clone();
    ro_perms.set_readonly(true);
    fs::set_permissions(&src_copy, ro_perms)?;
    assert!(projects::remove(&books, &project).is_err());
    assert!(project.join("project.db").is_file());
    fs::set_permissions(&src_copy, orig_perms)?;

    // 5. Completed job and clean files -> succeeds.
    projects::remove(&books, &project)?;
    assert!(!project.exists());
    Ok(())
}

#[cfg(windows)]
#[test]
fn blocks_junctions_reparse_points_and_hard_links() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let books = tmp.path().join("Books");
    let outside = tmp.path().join("Outside");
    fs::create_dir_all(&books)?;
    fs::create_dir_all(&outside)?;

    // External victim directory that must NEVER be modified or deleted.
    let victim_dir = outside.join("victim");
    fs::create_dir(&victim_dir)?;
    let victim_file = victim_dir.join("secret.txt");
    fs::write(&victim_file, b"keep-safe")?;

    // 1. Project directory is a junction to an external Native project.
    let ext_project = create_project(
        &outside,
        "bo-real-outside",
        "novel_77777777777777777777777777777777",
        Some("import-v1"),
        "Real Outside",
        None,
        b"outside bytes",
    )?;
    let proj_junction = books.join("bo-linked");
    create_junction(&proj_junction, &ext_project)?;
    assert!(open_project(&proj_junction).is_err());
    let ext_probe = outside.join("outside-match.txt");
    fs::write(&ext_probe, b"outside bytes")?;
    assert_eq!(projects::duplicate(&books, &ext_probe)?, None);
    assert!(projects::remove(&books, &proj_junction).is_err());
    assert!(projects::rename(&books, &proj_junction, "Hacked", "Mallory").is_err());
    assert!(ext_project.join("project.db").is_file());
    assert_eq!(library(&outside)?.books[0].title, "Real Outside");
    fs::remove_dir(&proj_junction)?;

    // 2. Library itself is a junction (both live and dangling).
    let linked_lib = tmp.path().join("LinkedBooks");
    create_junction(&linked_lib, &outside)?;
    assert!(open_project(&linked_lib.join("bo-real-outside")).is_err());
    let input_file = outside.join("probe.txt");
    fs::write(&input_file, b"probe")?;
    assert!(projects::duplicate(&linked_lib, &input_file).is_err());
    fs::remove_dir(&linked_lib)?;
    let temp_target = outside.join("gone-target");
    fs::create_dir(&temp_target)?;
    let dangling_lib = tmp.path().join("DanglingBooks");
    create_junction(&dangling_lib, &temp_target)?;
    fs::remove_dir(&temp_target)?;
    assert!(projects::duplicate(&dangling_lib, &input_file).is_err());
    fs::remove_dir(&dangling_lib)?;

    // 3. Subdirectory inside owned project is a junction (`audio/vi` -> victim_dir).
    let project = create_project(
        &books,
        "bo-inner-link",
        "novel_88888888888888888888888888888888",
        Some("import-v1"),
        "Inner Link",
        None,
        b"inner bytes",
    )?;
    fs::create_dir(project.join("audio"))?;
    let inner_junction = project.join("audio/vi");
    create_junction(&inner_junction, &victim_dir)?;
    assert!(projects::remove(&books, &project).is_err());
    assert_eq!(fs::read(&victim_file)?, b"keep-safe");
    assert!(project.join("project.db").is_file());
    fs::remove_dir(&inner_junction)?;
    fs::remove_dir(project.join("audio"))?;

    // 4. Pre-planted `.removing` junction trap inside `Books`.
    let removing_trap = books.join(".removing");
    create_junction(&removing_trap, &victim_dir)?;
    assert!(projects::remove(&books, &project).is_err());
    assert_eq!(fs::read(&victim_file)?, b"keep-safe");
    assert!(project.join("project.db").is_file());
    fs::remove_dir(&removing_trap)?;

    // 5. Hard-linked `project.db` blocks both rename and remove.
    let db_alias = outside.join("alias-project.db");
    fs::hard_link(project.join("project.db"), &db_alias)?;
    assert!(projects::rename(&books, &project, "New", "Author").is_err());
    assert!(projects::remove(&books, &project).is_err());
    assert!(project.join("project.db").is_file());
    fs::remove_file(&db_alias)?;

    // 6. Hard-linked `source/original.txt` blocks remove.
    let src_alias = outside.join("alias-source.txt");
    fs::hard_link(project.join("source/original.txt"), &src_alias)?;
    assert!(projects::remove(&books, &project).is_err());
    assert_eq!(fs::read(&src_alias)?, b"inner bytes");
    fs::remove_file(&src_alias)?;

    // Once links are cleared, normal removal succeeds.
    projects::remove(&books, &project)?;
    assert!(!project.exists());
    assert_eq!(fs::read(&victim_file)?, b"keep-safe");
    Ok(())
}

#[test]
fn rename_updates_title_and_author_across_runs_and_catalog_cleanly() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let ws = tmp.path();
    let books = ws.join("Books");
    let src = b"Rename test synthetic book";
    let digest = sha256_bytes(src);

    let project = create_project(
        &books,
        "bo-rename-01",
        "novel_99999999999999999999999999999999",
        Some("analysis-v1"),
        "Ngọn đèn cũ",
        None,
        src,
    )?;
    // Set legacy `project_author` + character row in run 1 and create run 2 (active).
    {
        let db = Connection::open(project.join("project.db"))?;
        db.execute(
            "INSERT INTO settings(name,value) VALUES('project_author','Tác giả cũ')",
            [],
        )?;
        db.execute(
            "INSERT INTO characters(id,name,public_id,novel_id,gender,traits) VALUES(1,'Nora','char_nora','novel_99999999999999999999999999999999','female','')",
            [],
        )?;
        let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        db.close().map_err(|(_, e)| e)?;
    }
    let run2 = project.join(".project-runs/run-000002");
    fs::create_dir_all(run2.join("source"))?;
    fs::write(run2.join("source/original.txt"), src)?;
    populate_db(
        &run2.join("project.db"),
        &DbSpec {
            novel_id: "novel_99999999999999999999999999999999",
            workspace_marker: Some("analysis-v1"),
            title: "Ngọn đèn cũ",
            author: None,
            legacy_author: Some("Tác giả cũ"),
            volumes: &[(1, "Volume 1", "source/original.txt", &digest)],
            wal: true,
        },
    )?;
    {
        let cat = Connection::open(project.join(".project-runs/catalog.sqlite3"))?;
        cat.execute_batch(
            "UPDATE runs SET active=0 WHERE number=1;
             INSERT INTO runs(number,active,main) VALUES(2,1,0);
             UPDATE allocation SET highest=2 WHERE id=1;",
        )?;
        cat.close().map_err(|(_, e)| e)?;
    }

    let before_book = library(&books)?.books.remove(0);
    assert_eq!(before_book.title, "Ngọn đèn cũ");
    assert_eq!(before_book.author.as_deref(), Some("Tác giả cũ"));
    let old_cache_id = before_book.cache_id(0);

    // Invalid inputs must fail without altering DB.
    assert!(projects::rename(&books, &project, "   ", "An Nhiên").is_err());
    assert!(projects::rename(&books, &project, "Line1\nLine2", "An Nhiên").is_err());
    assert!(projects::rename(&books, &project, "Valid", "Bad\0Author").is_err());
    assert!(projects::rename(&books, &project, &"a".repeat(161), "").is_err());
    assert!(projects::rename(&books, &project, "Valid", &"b".repeat(161)).is_err());

    // Valid rename updates catalog + all run DBs and trims whitespace.
    projects::rename(
        &books,
        &project,
        "  Ngọn đèn ven biển · Tái bản  ",
        "  An Nhiên  ",
    )?;

    // Stale handle detects title change.
    assert!(before_book.validate_active().is_err());

    // Rescan reads new title and author with zero WAL/unavailable issues.
    let scanned = library(&books)?;
    assert!(scanned.unavailable.is_empty(), "{:?}", scanned.unavailable);
    assert_eq!(scanned.books.len(), 1);
    let after = &scanned.books[0];
    assert_eq!(after.title, "Ngọn đèn ven biển · Tái bản");
    assert_eq!(after.author.as_deref(), Some("An Nhiên"));
    assert_eq!(after.cache_id(0), old_cache_id);

    // Verify both run 1 and run 2 DBs + catalog agree and cleared legacy `project_author`.
    for db_path in [project.join("project.db"), run2.join("project.db")] {
        let db = Connection::open(&db_path)?;
        let title: String = db.query_row(
            "SELECT value FROM settings WHERE name='project_title'",
            [],
            |r| r.get(0),
        )?;
        let author: String =
            db.query_row("SELECT value FROM settings WHERE name='author'", [], |r| {
                r.get(0)
            })?;
        let legacy_count: i64 = db.query_row(
            "SELECT count(*) FROM settings WHERE name='project_author'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(title, "Ngọn đèn ven biển · Tái bản");
        assert_eq!(author, "An Nhiên");
        assert_eq!(legacy_count, 0);
    }
    {
        let cat = Connection::open(project.join(".project-runs/catalog.sqlite3"))?;
        let cat_title: String = cat.query_row(
            "SELECT value FROM metadata WHERE name='project_title'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(cat_title, "Ngọn đèn ven biển · Tái bản");
    }

    // Switch back to run 1 and verify editing::Directory still validates cleanly.
    {
        let cat = Connection::open(project.join(".project-runs/catalog.sqlite3"))?;
        cat.execute_batch("UPDATE runs SET active=0; UPDATE runs SET active=1 WHERE number=1;")?;
        cat.close().map_err(|(_, e)| e)?;
    }
    let run1_book = library(&books)?.books.remove(0);
    assert_eq!(run1_book.title, "Ngọn đèn ven biển · Tái bản");
    assert_eq!(run1_book.author.as_deref(), Some("An Nhiên"));
    assert!(run1_book.directory(ws)?.editable());

    // Clearing author removes both `author` and `project_author` so Book::author becomes None.
    projects::rename(&books, &project, "Chỉ còn tựa", "   ")?;
    let cleared = library(&books)?.books.remove(0);
    assert_eq!(cleared.title, "Chỉ còn tựa");
    assert_eq!(cleared.author, None);

    // External/unowned project cannot be renamed and is untouched byte-for-byte.
    let unowned = create_project(
        &books,
        "external-ro",
        "novel_abababababababababababababababab",
        None,
        "Readonly Title",
        Some("Readonly Author"),
        b"ro source",
    )?;
    let before_bytes = fs::read(unowned.join("project.db"))?;
    assert!(projects::rename(&books, &unowned, "Mutated", "Nobody").is_err());
    assert_eq!(fs::read(unowned.join("project.db"))?, before_bytes);

    // Busy/locked project cannot be renamed.
    {
        let lock = File::options()
            .read(true)
            .write(true)
            .open(project.join(".project.lock"))?;
        lock.try_lock()?;
        assert!(projects::rename(&books, &project, "Locked Title", "Locked Author").is_err());
    }

    // Minimal single-run owned project without `.project-runs` can be renamed and removed.
    let minimal = books.join("bo-minimal");
    fs::create_dir(&minimal)?;
    File::create(minimal.join(".project.lock"))?;
    populate_db(
        &minimal.join("project.db"),
        &DbSpec {
            novel_id: "novel_ededededededededededededededed",
            workspace_marker: Some("import-v1"),
            title: "Minimal Old",
            author: None,
            legacy_author: None,
            volumes: &[(1, "Vol 1", "source/original.txt", &sha256_bytes(b"min"))],
            wal: false,
        },
    )?;
    projects::rename(&books, &minimal, "Minimal New", "Min Author")?;
    let reopened = library(&books)?
        .books
        .into_iter()
        .find(|b| b.belongs_to(&minimal))
        .unwrap();
    assert_eq!(reopened.title, "Minimal New");
    assert_eq!(reopened.author.as_deref(), Some("Min Author"));
    projects::remove(&books, &minimal)?;
    assert!(!minimal.exists());

    Ok(())
}

#[test]
fn duplicate_matches_by_content_hash_not_filename_and_respects_removal() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let books = tmp.path().join("Books");
    let inputs = tmp.path().join("Inputs");
    fs::create_dir_all(&inputs)?;

    let story_a = inputs.join("story.epub");
    let same_name_diff_content = inputs.join("other/story.epub");
    let diff_name_same_content = inputs.join("renamed-copy.epub");
    let vol2_input = inputs.join("volume-two.epub");
    fs::create_dir_all(same_name_diff_content.parent().unwrap())?;
    fs::write(&story_a, b"CONTENT-ALPHA-001")?;
    fs::write(&same_name_diff_content, b"CONTENT-BETA-002")?;
    fs::write(&diff_name_same_content, b"CONTENT-ALPHA-001")?;
    fs::write(&vol2_input, b"CONTENT-VOL2-003")?;

    // Missing library directory returns Ok(None).
    assert_eq!(projects::duplicate(&books, &story_a)?, None);

    // Create two projects: `bo-aaa` (content alpha) and `bo-bbb` (content alpha + vol2).
    let proj_a = create_project(
        &books,
        "bo-aaa",
        "novel_c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1",
        Some("import-v1"),
        "Book Alpha",
        None,
        b"CONTENT-ALPHA-001",
    )?;
    let proj_b = create_project(
        &books,
        "bo-bbb",
        "novel_c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2",
        Some("import-v1"),
        "Book Alpha Copy",
        None,
        b"CONTENT-ALPHA-001",
    )?;
    {
        let db = Connection::open(proj_b.join("project.db"))?;
        db.execute(
            "INSERT INTO volumes(id,title,source_name,source_path,source_sha256) VALUES(2,'Vol 2','v2.epub','source/volume-0002.epub',?)",
            [sha256_bytes(b"CONTENT-VOL2-003").to_uppercase()],
        )?;
        let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        db.close().map_err(|(_, e)| e)?;
    }

    // Add a corrupt sibling folder — must not break duplicate scan.
    let broken = books.join("bo-000-broken");
    fs::create_dir(&broken)?;
    fs::write(broken.join("project.db"), b"not-sqlite")?;

    // Same filename, different content -> None.
    assert_eq!(projects::duplicate(&books, &same_name_diff_content)?, None);

    // Different filename, identical content -> deterministic first project (`bo-aaa`).
    assert_eq!(
        projects::duplicate(&books, &diff_name_same_content)?,
        Some(proj_a.clone())
    );

    // Matches volume 2 (even uppercase hex in DB) -> `bo-bbb`.
    assert_eq!(
        projects::duplicate(&books, &vol2_input)?,
        Some(proj_b.clone())
    );

    // Renaming title/author does not affect content duplicate detection.
    projects::rename(&books, &proj_a, "Renamed Alpha", "Author X")?;
    assert_eq!(
        projects::duplicate(&books, &diff_name_same_content)?,
        Some(proj_a.clone())
    );

    // Removing `bo-aaa` causes duplicate check to find remaining copy `bo-bbb`, then None after removing `bo-bbb`.
    projects::remove(&books, &proj_a)?;
    assert_eq!(
        projects::duplicate(&books, &diff_name_same_content)?,
        Some(proj_b.clone())
    );
    projects::remove(&books, &proj_b)?;
    assert_eq!(projects::duplicate(&books, &diff_name_same_content)?, None);

    // Invalid inputs fail cleanly.
    assert!(projects::duplicate(&books, &inputs.join("missing.epub")).is_err());
    assert!(projects::duplicate(&books, &inputs).is_err());
    assert!(projects::duplicate(&books, &inputs.join("../Inputs/story.epub")).is_err());

    Ok(())
}
