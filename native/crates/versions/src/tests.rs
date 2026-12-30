#[path = "../../../test-support/reference.rs"]
mod reference;
use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Output, Stdio},
};

fn fixture_python(scratch: &Path) -> Command {
    let mut command = reference::command();
    command
        .arg("-u")
        .env("TMP", scratch)
        .env("TEMP", scratch)
        .env("TMPDIR", scratch);
    command
}

const THIRD: &str = "Bản thử thứ ba 🌊";

struct Fixture {
    directory: tempfile::TempDir,
    library: PathBuf,
    repo: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .to_path_buf();
        let target = repo.join("target");
        fs::create_dir_all(&target).unwrap();
        let directory = tempfile::Builder::new()
            .prefix("versions-test-")
            .tempdir_in(target)
            .unwrap();
        let library = directory.path().join("library");
        let fixture = Self {
            directory,
            library,
            repo,
        };
        success(
            fixture
                .python()
                .arg(fixture.repo.join("tools/make_demo.py"))
                .arg(&fixture.library)
                .output()
                .unwrap(),
        );
        fixture
    }

    fn python(&self) -> Command {
        fixture_python(self.directory.path())
    }

    fn interop(&self, action: &str) -> Command {
        let mut cmd = self.python();
        cmd.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/interop.py"))
            .arg(action)
            .arg(self.root());
        cmd
    }

    fn root(&self) -> PathBuf {
        self.library.join("lighthouse")
    }
    fn demo(&self) -> DemoVersions {
        DemoVersions::open(&self.library).unwrap()
    }
    fn database(&self, run: i64) -> PathBuf {
        output(&self.root(), run).join(DB)
    }
    fn db(&self, run: i64) -> Connection {
        open_database(&self.database(run), true).unwrap()
    }
}

fn success(output: Output) -> Output {
    assert!(
        output.status.success(),
        "{:?}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn rejects_ambiguous_flags_and_repeated_project_or_volume_numbers() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE runs(number,created,active,main);
        CREATE VIEW volume_runs AS SELECT 1 AS volume_id, * FROM runs;",
    )?;
    for values in ["(1,'',2,1)", "(1,'',1,-1)", "(1,'',1,0),(1,'',0,1)"] {
        db.execute_batch(&format!(
            "DELETE FROM runs; INSERT INTO runs VALUES {values}"
        ))?;
        assert!(project_runs(&db).is_err(), "{values}");
        assert!(volume_runs(&db, 1).is_err(), "{values}");
    }
    db.execute_batch("DELETE FROM runs; INSERT INTO runs VALUES (4,'',0,1),(2,'',1,0)")?;
    assert_eq!(
        markers(project_runs(&db)?),
        vec![(2, true, false), (4, false, true)]
    );
    Ok(())
}

fn third_chapter() -> DraftChapter {
    DraftChapter {
        title: "Chương 3".into(),
        text: THIRD.into(),
        included: true,
    }
}

fn markers(runs: Vec<Run>) -> Vec<(i64, bool, bool)> {
    runs.into_iter()
        .map(|run| (run.number, run.active, run.main))
        .collect()
}

fn volume_selection_db() -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;")?;
    db.execute_batch(include_str!("../../importer/src/project-v12.sql"))?;
    db.execute_batch(
        "INSERT INTO volumes(id,title) VALUES (1,'First'),(2,'Other');
        INSERT INTO volume_runs(volume_id,number) VALUES (1,2),(2,2);
        INSERT INTO settings VALUES ('volume_summary:1','old'),('volume_summary:2','keep');
        INSERT INTO chapters(id,title,text,included,volume_id,run_number) VALUES
            (1,'Previous','a',1,1,1),(2,'Fresh','b',1,1,2),
            (3,'Other','c',1,2,2),(4,'Excluded','d',0,1,2);
        INSERT INTO spans(id,chapter,start,end,role) VALUES
            (1,1,0,1,'narrator'),(3,3,0,1,'narrator');
        INSERT INTO translations(span,language,generated,stale) SELECT id,'vi','old',1 FROM spans;
        INSERT INTO chapter_runs SELECT id,'translate','vi','done' FROM chapters;
        INSERT INTO audio SELECT id,'vi','cached',1 FROM chapters;",
    )?;
    Ok(db)
}

#[test]
fn spanless_run_still_switches_and_clears_only_its_volume_summary() -> Result<()> {
    let mut db = volume_selection_db()?;
    let tx = db.transaction()?;
    select_volume_run(&tx, 1, 2)?;
    // The summary deletion is the last write. Either empty UPDATE would reset changes() to 0.
    assert_eq!(tx.changes(), 1);
    check_integrity(&tx)?;
    tx.commit()?;
    assert_eq!(
        markers(volume_runs(&db, 1)?),
        [(1, false, true), (2, true, false)]
    );
    assert_eq!(
        markers(volume_runs(&db, 2)?),
        [(1, true, true), (2, false, false)]
    );
    assert_eq!(setting(&db, "volume_summary:1")?, None);
    assert_eq!(setting(&db, "volume_summary:2")?.as_deref(), Some("keep"));
    let unchanged: i64 = db.query_row(
        "SELECT count(*) FROM chapter_runs JOIN audio USING(chapter,version)
         WHERE state='done' AND current=1",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(unchanged, 4);
    Ok(())
}

#[test]
fn one_span_in_an_excluded_chapter_still_reactivates_stale_translations() -> Result<()> {
    let mut db = volume_selection_db()?;
    let tx = db.transaction()?;
    tx.execute_batch(
        "INSERT INTO spans(id,chapter,start,end,role) VALUES (4,4,0,1,'narrator');
        INSERT INTO translations(span,language,generated,edited,stale) VALUES
            (4,'vi','old',NULL,1),(4,'en','old','manual',1),
            (4,'de','new',NULL,0),(4,'fr','old',NULL,1);
        INSERT INTO chapter_runs VALUES (4,'translate','en','done'),
            (4,'translate','de','done'),(4,'translate','fr','failed');
        INSERT INTO audio VALUES (4,'en','cached',1),(4,'de','cached',1),(4,'fr','cached',1);",
    )?;
    select_volume_run(&tx, 1, 2)?;
    let rows = tx
        .prepare(
            "SELECT chapter || '/' || version || '/' || state || '/' || current
             FROM chapter_runs JOIN audio USING(chapter,version) ORDER BY chapter,version",
        )?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(
        rows,
        [
            "1/vi/done/1",
            "2/vi/done/1",
            "3/vi/done/1",
            "4/de/done/1",
            "4/en/done/1",
            "4/fr/failed/0",
            "4/vi/pending/0",
        ]
    );
    Ok(())
}

#[test]
fn spanless_selection_rejects_tracked_exports_and_incompatible_schemas() -> Result<()> {
    let mut db = volume_selection_db()?;
    for (setup, expected) in [
        (
            "INSERT INTO settings VALUES ('series_export_sha256:vi','receipt')",
            "Tracked text exports",
        ),
        (
            "ALTER TABLE translations RENAME COLUMN stale TO old_stale",
            "no such column",
        ),
        (
            "ALTER TABLE audio RENAME COLUMN current TO old_current",
            "no such column",
        ),
    ] {
        let tx = db.transaction()?;
        tx.execute_batch(setup)?;
        let error = select_volume_run(&tx, 1, 2).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
        tx.rollback()?;
        assert_eq!(
            markers(volume_runs(&db, 1)?),
            [(1, true, true), (2, false, false)]
        );
        assert_eq!(setting(&db, "volume_summary:1")?.as_deref(), Some("old"));
    }
    Ok(())
}

#[test]
fn run_operations_preserve_histories_and_reopen_in_python() -> Result<()> {
    let fixture = Fixture::new();
    let demo = fixture.demo();
    assert_eq!(
        markers(demo.project_runs()?),
        [(1, false, true), (2, true, false)]
    );
    assert_eq!(
        markers(demo.volume_runs(2, 1)?),
        [(1, false, true), (2, true, false)]
    );
    let volume = demo.create_volume_run(2, 1)?;
    assert_eq!(volume.value, 3);
    let backup = volume.backup.unwrap();
    assert_eq!(
        markers(volume_runs(&open_database(&backup.join(DB), false)?, 1)?),
        [(1, false, true), (2, true, false)]
    );
    assert_eq!(fixture.db(2).query_row("SELECT count(*) FROM spans JOIN active_chapters ON chapter=active_chapters.id WHERE volume_id=1", [], |r| r.get::<_, i64>(0))?, 0);
    demo.set_main_volume_run(2, 1, 3)?;
    {
        let db = fixture.db(2);
        db.execute_batch("UPDATE translations SET stale=1 WHERE language='vi';
            INSERT INTO chapter_runs(chapter,kind,version,state)
                SELECT chapter,'translate','vi','done' FROM spans WHERE id=(SELECT min(id) FROM spans)
                ON CONFLICT(chapter,kind,version) DO UPDATE SET state='done';
            INSERT INTO audio(chapter,version,fingerprint,current)
                SELECT chapter,'vi','old-version',1 FROM spans WHERE id=(SELECT min(id) FROM spans)
                ON CONFLICT(chapter,version) DO UPDATE SET current=1;")?;
    }
    demo.switch_volume_run(2, 1, 2)?;
    {
        let db = fixture.db(2);
        let translation_state: String = db.query_row(
            "SELECT state FROM chapter_runs WHERE version='vi' AND kind='translate'",
            [],
            |r| r.get(0),
        )?;
        let audio_current: bool =
            db.query_row("SELECT current FROM audio WHERE version='vi'", [], |r| {
                r.get(0)
            })?;
        assert_eq!(translation_state, "pending");
        assert!(!audio_current);
    }
    assert!(demo.switch_volume_run(2, 1, 2)?.backup.is_none());
    fixture.db(2).execute(
        "INSERT INTO settings VALUES('native_emotion:1','happy')",
        [],
    )?;
    let new_run = demo.create_project_run(2)?;
    assert_eq!(new_run.value, 3);
    assert!(
        !fixture
            .db(3)
            .prepare("SELECT 1 FROM settings WHERE name GLOB 'native_emotion:*'")?
            .exists([])?
    );
    assert!(
        fixture
            .db(2)
            .prepare("SELECT 1 FROM settings WHERE name='native_emotion:1'")?
            .exists([])?
    );
    assert_eq!(
        markers(project_runs(&open_database(
            &new_run.backup.unwrap().join(CATALOG),
            false
        )?)?),
        [(1, false, true), (2, true, false)]
    );
    assert_eq!(markers(demo.volume_runs(3, 1)?), [(1, true, true)]);
    assert!(demo.switch_volume_run(2, 1, 1).is_err());
    demo.set_main_project_run(3, 3)?;
    demo.switch_project_run(3, 2)?;
    success(fixture.interop("runs").output()?);
    assert_eq!(
        markers(demo.volume_runs(2, 1)?),
        [(1, false, false), (2, true, true), (3, false, false)]
    );
    Ok(())
}

#[test]
fn python_and_rust_locks_exclude_each_other() -> Result<()> {
    let fixture = Fixture::new();
    let demo = fixture.demo();
    let session = demo.session(false)?;
    let busy = success(fixture.interop("hold").output()?);
    assert_eq!(String::from_utf8(busy.stdout)?.trim(), "busy");
    assert!(
        demo.create_project_run(2)
            .unwrap_err()
            .to_string()
            .contains("Project busy")
    );
    drop(session);
    let mut child = fixture
        .interop("hold")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line)?;
    let competing = demo.set_main_project_run(2, 2);
    child.stdin.take().unwrap().write_all(b"done\n")?;
    assert!(child.wait()?.success());
    assert_eq!(line.trim(), "locked");
    assert!(competing.unwrap_err().to_string().contains("Project busy"));
    assert!(demo.set_main_project_run(2, 2)?.backup.is_some());
    Ok(())
}

#[test]
fn invalid_fixture_and_linked_database_are_rejected() -> Result<()> {
    let fixture = Fixture::new();
    let demo = fixture.demo();
    fs::hard_link(fixture.database(2), fixture.library.join("alias.db"))?;
    assert!(demo.create_project_run(2).is_err());
    fs::remove_file(fixture.library.join("alias.db"))?;
    fixture
        .db(2)
        .execute("DELETE FROM settings WHERE name='native_demo'", [])?;
    let catalog = fixture.root().join(".project-runs").join(CATALOG);
    let bytes_before = fs::read(&catalog)?;
    assert!(DemoVersions::open(&fixture.library).is_err());
    assert!(demo.create_project_run(2).is_err());
    assert_eq!(bytes_before, fs::read(catalog)?);
    assert!(!fixture.root().join(".native-version-backups").exists());
    Ok(())
}

#[test]
fn failed_run_changes_preserve_results_and_skip_orphaned_directory() -> Result<()> {
    let fixture = Fixture::new();
    let demo = fixture.demo();
    let source = output(&fixture.root(), 2).join("source/original.txt");
    let original = fs::read(&source)?;
    fs::write(&source, "tampered")?;
    assert!(
        demo.create_project_run(2)
            .unwrap_err()
            .to_string()
            .contains("digest changed")
    );
    assert_eq!(
        markers(demo.project_runs()?),
        [(1, false, true), (2, true, false)]
    );
    assert!(!output(&fixture.root(), 3).exists());
    assert!(
        !fs::read_dir(fixture.root().join(".project-runs"))?.any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".creating-native-"))
    );
    fs::write(source, original)?;
    let orphan = output(&fixture.root(), 3);
    fs::create_dir(&orphan)?;
    fs::write(orphan.join("orphan.txt"), "interrupted publication")?;
    assert!(demo.switch_project_run(2, 3).is_err());
    assert_eq!(demo.create_project_run(2)?.value, 4);
    assert_eq!(
        fs::read_to_string(orphan.join("orphan.txt"))?,
        "interrupted publication"
    );
    let db = fixture.db(4);
    db.execute(
        "INSERT INTO settings VALUES (?, 'receipt')",
        [QUICK_EXPORT_PREFIX],
    )?;
    drop(db);
    assert!(
        demo.create_volume_run(4, 1)
            .unwrap_err()
            .to_string()
            .contains("Tracked text exports")
    );
    assert_eq!(markers(demo.volume_runs(4, 1)?), [(1, true, true)]);
    demo.switch_project_run(4, 1)?;
    assert_eq!(demo.create_project_run(1)?.value, 5);
    assert_eq!(markers(demo.volume_runs(5, 1)?), [(1, true, true)]);
    Ok(())
}

#[test]
fn append_keeps_other_rows_and_refuses_duplicate_or_occupied_sources() -> Result<()> {
    let fixture = Fixture::new();
    let demo = fixture.demo();
    let target = output(&fixture.root(), 2).join("source/volume-0003.txt");
    fs::write(&target, "user file")?;
    assert!(
        demo.append_volume(2, "Tập 3.txt", THIRD, &[third_chapter()])
            .is_err()
    );
    assert_eq!(fs::read_to_string(&target)?, "user file");
    fs::remove_file(&target)?;
    let append = demo.append_volume(2, "Tập 3.txt", THIRD, &[third_chapter()])?;
    assert_eq!(append.value, 3);
    assert_eq!(fs::read_to_string(target)?, THIRD);
    assert_eq!(markers(demo.volume_runs(2, 3)?), [(1, true, true)]);
    let before = open_database(&append.backup.unwrap().join(DB), false)?;
    assert_eq!(
        before.query_row("SELECT count(*) FROM volumes", [], |row| row
            .get::<_, i64>(0))?,
        2
    );
    assert!(
        demo.append_volume(2, "Tập 4.txt", THIRD, &[third_chapter()])
            .is_err()
    );
    success(fixture.interop("committed").output()?);
    Ok(())
}

#[test]
fn rust_recovers_python_append_rollback_without_deleting_a_replacement() -> Result<()> {
    let fixture = Fixture::new();
    let demo = fixture.demo();
    let target = output(&fixture.root(), 2).join("source/volume-0003.txt");
    assert_eq!(
        fixture.interop("interrupt-append").output()?.status.code(),
        Some(41)
    );
    assert!(target.is_file());
    assert!(demo.create_project_run(2).is_err());
    assert_eq!(demo.recover_appends(2)?, 1);
    assert!(!target.exists());
    assert_eq!(
        fixture.interop("interrupt-append").output()?.status.code(),
        Some(41)
    );
    fs::remove_file(&target)?;
    fs::write(&target, THIRD)?;
    assert_eq!(demo.recover_appends(2)?, 1);
    assert_eq!(fs::read_to_string(&target)?, THIRD);
    fs::remove_file(target)?;
    success(fixture.interop("rolled-back").output()?);
    Ok(())
}

#[test]
fn python_recovers_rust_append_before_and_after_commit() -> Result<()> {
    let fixture = Fixture::new();
    let demo = fixture.demo();
    for committed in [false, true] {
        let session = demo.session(true)?;
        let mut db = session.active_database(2, true, false)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let output = output(&fixture.root(), 2);
        append::prepare_for_test(
            &tx,
            &fixture.root(),
            &output,
            "Tập 3.txt",
            THIRD.as_bytes(),
            &[third_chapter()],
            None,
        )?;
        if committed {
            tx.commit()?;
            // Simulate a committed append whose source link was lost before reopening.
            fs::remove_file(output.join("source/volume-0003.txt"))?;
        } else {
            tx.rollback()?;
        }
        drop(db);
        drop(session);
        success(
            fixture
                .interop(if committed {
                    "committed"
                } else {
                    "rolled-back"
                })
                .output()?,
        );
    }
    Ok(())
}

#[test]
fn backup_contains_committed_wal_pages_and_can_be_opened() -> Result<()> {
    let fixture = Fixture::new();
    let demo = fixture.demo();
    assert_eq!(
        fixture.interop("interrupt-wal").output()?.status.code(),
        Some(42)
    );
    let wal = fixture.database(2).with_file_name("project.db-wal");
    assert!(fs::metadata(wal)?.len() > 0);
    let result = demo.set_main_project_run(2, 2)?;
    let snapshot = open_database(&result.backup.unwrap().join(DB), false)?;
    check_integrity(&snapshot)?;
    assert_eq!(
        setting(&snapshot, "fixture_test")?.as_deref(),
        Some("committed")
    );
    assert!(setting(&snapshot, "uncommitted")?.is_none());
    Ok(())
}

#[test]
fn archive_is_compatible_with_python_and_rejects_tampering() -> Result<()> {
    let fixture = Fixture::new();
    let demo = fixture.demo();
    assert!(
        demo.archive_export(2, "en", ExportScope::Volume(1))?
            .value
            .is_none()
    );
    success(fixture.interop("make-export").output()?);
    let result = demo.archive_export(2, "en", ExportScope::Volume(1))?;
    let archived = result.value.unwrap();
    assert!(result.backup.unwrap().join(DB).is_file());
    let before = fs::read(&archived)?;
    success(fixture.interop("archive").output()?);
    assert!(
        demo.archive_export(2, "en", ExportScope::Volume(1))?
            .backup
            .is_none()
    );
    fs::write(
        archived
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("tap-0001.mp3"),
        "edited",
    )?;
    assert!(
        demo.archive_export(2, "en", ExportScope::Volume(1))
            .is_err()
    );
    assert_eq!(fs::read(archived)?, before);
    success(fixture.interop("archive").output()?);
    Ok(())
}

struct NativeFixture {
    directory: tempfile::TempDir,
    workspace: PathBuf,
    project: PathBuf,
    novel_id: String,
}

impl NativeFixture {
    fn new() -> Result<Self> {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .to_path_buf();
        let target = repo.join("target");
        fs::create_dir_all(&target)?;
        let directory = tempfile::Builder::new()
            .prefix("versions-native-test-")
            .tempdir_in(target)?;
        let workspace = std::path::absolute(directory.path().join("Workspace"))?;
        let project = workspace.join("Books").join("bo-native-test");
        let mut fixture = Self {
            directory,
            workspace,
            project,
            novel_id: String::new(),
        };
        let out = success(fixture.interop("make-native").output()?);
        let parsed: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        fixture.novel_id = parsed["novel_id"]
            .as_str()
            .context("Missing novel_id")?
            .to_owned();
        Ok(fixture)
    }

    fn python(&self) -> Command {
        fixture_python(self.directory.path())
    }

    fn interop(&self, action: &str) -> Command {
        let mut cmd = self.python();
        cmd.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/interop.py"))
            .arg(action)
            .arg(&self.project);
        cmd
    }

    fn versions(&self) -> Result<DemoVersions> {
        DemoVersions::open_native(&self.workspace, &self.project, &self.novel_id)
    }

    fn db(&self, run: i64) -> Result<Connection> {
        open_database(&output(&self.project, run).join(DB), true)
    }
}

#[test]
fn native_append_book_preserves_multiformat_bytes_chapters_and_reopens() -> Result<()> {
    let fixture = NativeFixture::new()?;
    let versions = fixture.versions()?;
    let inputs = fixture.directory.path().join("inputs");
    fs::create_dir(&inputs)?;

    // Exercise every BOOK_EXTENSIONS format with realistic binary/non-UTF-8 payloads.
    let mut utf16le_txt = vec![0xFFu8, 0xFE];
    for unit in "Chương 1\nXin chào.\n".encode_utf16() {
        utf16le_txt.extend_from_slice(&unit.to_le_bytes());
    }
    struct FormatCase<'a> {
        filename: &'a str,
        bytes: Vec<u8>,
        lang: Option<&'a str>,
        from_meta: bool,
        title_override: Option<&'a str>,
        chapters: Vec<DraftChapter>,
    }

    let cases = vec![
        FormatCase {
            filename: "Tập 2.EPUB",
            bytes: b"PK\x03\x04\x14\x00\x00\x00epub-binary-\x00\xff".to_vec(),
            lang: Some("en-US"),
            from_meta: true,
            title_override: None,
            chapters: vec![
                DraftChapter {
                    title: "Cover".into(),
                    text: "Cover page".into(),
                    included: false,
                },
                DraftChapter {
                    title: "Chapter 1: Harbor".into(),
                    text: "Nora walked along the quay.".into(),
                    included: true,
                },
            ],
        },
        FormatCase {
            filename: "Vol 3.pdf",
            bytes: b"%PDF-1.4\n1 0 obj\n<< /Length 6 >>\nstream\n\x00\x01\xffabc\nendstream\n%%EOF"
                .to_vec(),
            lang: Some("en"),
            from_meta: false,
            title_override: Some("Volume Three"),
            chapters: vec![DraftChapter {
                title: "Page 1".into(),
                text: "Fog rolled across the bay.".into(),
                included: true,
            }],
        },
        FormatCase {
            filename: "Vol 4.mobi",
            bytes: b"BOOKMOBI\x00\x00\x01\x02mobi-payload".to_vec(),
            lang: Some("ja"),
            from_meta: false,
            title_override: None,
            chapters: vec![DraftChapter {
                title: "序章".into(),
                text: "海辺の灯台。".into(),
                included: true,
            }],
        },
        FormatCase {
            filename: "Vol 5.azw",
            bytes: b"BOOKMOBI\x00\x00azw-payload".to_vec(),
            lang: Some("und"),
            from_meta: true,
            title_override: None,
            chapters: vec![DraftChapter {
                title: "Prologue".into(),
                text: "Distant bell.".into(),
                included: true,
            }],
        },
        FormatCase {
            filename: "Vol 6.rtf",
            bytes: br"{\rtf1\ansi\deff0 {\fonttbl{\f0 Courier;}}Hello RTF\par}".to_vec(),
            lang: Some(""),
            from_meta: false,
            title_override: None,
            chapters: vec![DraftChapter {
                title: "RTF Chapter".into(),
                text: "Hello RTF".into(),
                included: true,
            }],
        },
        FormatCase {
            filename: "Vol 7.docx",
            bytes: b"PK\x03\x04\x00docx-zip\x00".to_vec(),
            lang: None,
            from_meta: false,
            title_override: None,
            chapters: vec![DraftChapter {
                title: "DOCX Heading".into(),
                text: "Office text.".into(),
                included: true,
            }],
        },
        FormatCase {
            filename: "Vol 8.odt",
            bytes: b"PK\x03\x04\x00odt-zip\x00".to_vec(),
            lang: Some("vi-VN"),
            from_meta: false,
            title_override: None,
            chapters: vec![DraftChapter {
                title: "Mở đầu".into(),
                text: "Đèn biển.".into(),
                included: true,
            }],
        },
        FormatCase {
            filename: "Vol 9.fb2",
            bytes: b"<FictionBook><body><section><title><p>FB2</p></title><p>Story</p></section></body></FictionBook>".to_vec(),
            lang: Some("fr"),
            from_meta: false,
            title_override: None,
            chapters: vec![DraftChapter {
                title: "FB2".into(),
                text: "Story".into(),
                included: true,
            }],
        },
        FormatCase {
            filename: "Vol 10.html",
            bytes: b"<html><body><h1>HTML</h1><p>Body</p></body></html>".to_vec(),
            lang: Some("de"),
            from_meta: false,
            title_override: None,
            chapters: vec![DraftChapter {
                title: "HTML".into(),
                text: "Body".into(),
                included: true,
            }],
        },
        FormatCase {
            filename: "Vol 11.htm",
            bytes: b"<p>HTM body</p>".to_vec(),
            lang: Some("es"),
            from_meta: false,
            title_override: None,
            chapters: vec![DraftChapter {
                title: "Full Text".into(),
                text: "HTM body".into(),
                included: true,
            }],
        },
        FormatCase {
            filename: "Vol 12.xhtml",
            bytes: b"<html xmlns='http://www.w3.org/1999/xhtml'><body><p>XHTML</p></body></html>"
                .to_vec(),
            lang: Some("ko"),
            from_meta: false,
            title_override: None,
            chapters: vec![DraftChapter {
                title: "Full Text".into(),
                text: "XHTML".into(),
                included: true,
            }],
        },
        FormatCase {
            filename: "Vol 13.txt",
            bytes: utf16le_txt,
            lang: Some("vi"),
            from_meta: false,
            title_override: None,
            chapters: vec![DraftChapter {
                title: "Chương 1".into(),
                text: "Xin chào.".into(),
                included: true,
            }],
        },
    ];

    let mut expected_vols = vec![serde_json::json!({
        "id": 1,
        "title": "vol1_seed",
        "source_name": "vol1_seed.epub",
        "source_path": "source/original.epub",
        "source_sha256": sha256(open_file(&fixture.project.join("source/original.epub"))?)?,
        "language": "en",
        "origin": "manual",
    })];
    let mut expected_chapters = vec![serde_json::json!({
        "volume_id": 1,
        "title": "Chapter 1",
        "text": "First volume text.",
        "included": true,
    })];

    for (idx, case) in cases.iter().enumerate() {
        let src_path = inputs.join(case.filename);
        fs::write(&src_path, &case.bytes)?;
        let expected_vol_id = (idx + 2) as i64;
        let mutation = if !case.from_meta && case.title_override.is_none() && idx % 2 == 1 {
            versions.append_book(1, &src_path, &case.chapters, case.lang)?
        } else {
            versions.append_book_with_options(
                1,
                &src_path,
                &case.chapters,
                BookAppendOptions {
                    title: case.title_override,
                    language: case.lang,
                    language_from_metadata: case.from_meta,
                },
            )?
        };
        assert_eq!(mutation.value, expected_vol_id);
        let backup_db = open_database(&mutation.backup.unwrap().join(DB), false)?;
        let prev_count: i64 =
            backup_db.query_row("SELECT count(*) FROM volumes", [], |r| r.get(0))?;
        assert_eq!(prev_count, expected_vol_id - 1);

        // Reopen immediately under strict checkpoint checks.
        let reopened = fixture.versions()?;
        assert_eq!(reopened.volume_runs(1, expected_vol_id)?.len(), 1);

        let ext = Path::new(case.filename)
            .extension()
            .unwrap()
            .to_str()
            .unwrap()
            .to_ascii_lowercase();
        let rel_path = format!("source/volume-{expected_vol_id:04}.{ext}");
        let disk_path = fixture.project.join(&rel_path);
        assert_eq!(fs::read(&disk_path)?, case.bytes);

        let expected_title = case.title_override.unwrap_or_else(|| {
            Path::new(case.filename)
                .file_stem()
                .unwrap()
                .to_str()
                .unwrap()
        });
        let (exp_lang, exp_origin) = match (case.lang, case.from_meta) {
            (Some("en-US"), true) => ("en", "epub_metadata"),
            (Some("vi-VN"), false) => ("vi", "manual"),
            (Some("und"), true) | (Some(""), _) | (None, _) => ("", "unknown"),
            (Some(code), false) => (code, "manual"),
            _ => unreachable!(),
        };
        expected_vols.push(serde_json::json!({
            "id": expected_vol_id,
            "title": expected_title,
            "source_name": case.filename,
            "source_path": rel_path,
            "source_sha256": sha256(case.bytes.as_slice())?,
            "language": exp_lang,
            "origin": exp_origin,
        }));
        for ch in &case.chapters {
            expected_chapters.push(serde_json::json!({
                "volume_id": expected_vol_id,
                "title": ch.title,
                "text": ch.text,
                "included": ch.included,
            }));
        }
    }

    // Verify source_language stays "en" (not overwritten by mixed volumes).
    assert_eq!(
        setting(&fixture.db(1)?, "source_language")?.as_deref(),
        Some("en")
    );

    fs::write(
        fixture.project.parent().unwrap().join("native_expect.json"),
        serde_json::to_vec(&serde_json::json!({
            "volumes": expected_vols,
            "chapters": expected_chapters,
            "source_language": "en",
        }))?,
    )?;
    success(fixture.interop("native-reopen").output()?);

    // Create project run 2, verify sources_only preserves all multi-format files & cover,
    // then append another non-TXT volume onto run 2.
    assert_eq!(versions.create_project_run(1)?.value, 2);
    assert!(
        output(&fixture.project, 2)
            .join("source/cover.jpg")
            .is_file()
    );
    let run2_pdf = inputs.join("Run2 Extra.pdf");
    let run2_pdf_bytes = b"%PDF-1.5\nrun2-pdf-content\n%%EOF";
    fs::write(&run2_pdf, run2_pdf_bytes)?;
    let run2_vol = versions.append_book(
        2,
        &run2_pdf,
        &[DraftChapter {
            title: "Run 2 Ch 1".into(),
            text: "Appended to run 2.".into(),
            included: true,
        }],
        Some("en"),
    )?;
    assert_eq!(run2_vol.value, 14);
    assert_eq!(
        fs::read(output(&fixture.project, 2).join("source/volume-0014.pdf"))?,
        run2_pdf_bytes
    );
    Ok(())
}

#[test]
fn native_append_book_enforces_unanimous_source_language_and_safeguards() -> Result<()> {
    let fixture = NativeFixture::new()?;
    let versions = fixture.versions()?;
    let inputs = fixture.directory.path().join("inputs");
    fs::create_dir(&inputs)?;
    let valid_chapters = [DraftChapter {
        title: "Ch".into(),
        text: "Text".into(),
        included: true,
    }];

    // Demo fixture refuses append_book while retaining append_volume for TXT.
    let demo_fixture = Fixture::new();
    let demo = demo_fixture.demo();
    let demo_epub = inputs.join("Demo.epub");
    fs::write(&demo_epub, b"PK\x03\x04demo")?;
    assert!(
        demo.append_book(2, &demo_epub, &valid_chapters, Some("en"))
            .is_err()
    );

    // Unanimous language update ("en-GB" normalizes to "en").
    let epub2 = inputs.join("Volume 2.epub");
    let epub2_bytes = b"PK\x03\x04vol2-en-gb";
    fs::write(&epub2, epub2_bytes)?;
    assert_eq!(
        versions
            .append_book(
                1,
                &epub2,
                &[DraftChapter {
                    title: "Ch 2".into(),
                    text: "Content 2".into(),
                    included: true,
                }],
                Some("en-GB"),
            )?
            .value,
        2
    );
    assert_eq!(
        setting(&fixture.db(1)?, "volume_source_language:2")?.as_deref(),
        Some("en")
    );
    assert_eq!(
        setting(&fixture.db(1)?, "source_language")?.as_deref(),
        Some("en")
    );

    // Duplicate source bytes under a new name are rejected without creating a backup.
    let backups_dir = fixture.project.join(".native-version-backups");
    let backup_count_before = fs::read_dir(&backups_dir)?.count();
    let dup_pdf = inputs.join("Duplicate.epub");
    fs::write(&dup_pdf, epub2_bytes)?;
    assert!(
        versions
            .append_book(1, &dup_pdf, &valid_chapters, Some("en"))
            .is_err()
    );
    assert_eq!(fs::read_dir(&backups_dir)?.count(), backup_count_before);

    // Occupied target path is preserved and rejected without creating a backup.
    let occupied = fixture.project.join("source/volume-0003.pdf");
    fs::write(&occupied, b"user-owned-pdf")?;
    let vol3_pdf = inputs.join("Vol3.pdf");
    fs::write(&vol3_pdf, b"%PDF-1.4\nvol3")?;
    assert!(
        versions
            .append_book(1, &vol3_pdf, &valid_chapters, Some("en"))
            .is_err()
    );
    assert_eq!(fs::read(&occupied)?, b"user-owned-pdf");
    assert_eq!(fs::read_dir(&backups_dir)?.count(), backup_count_before);
    fs::remove_file(&occupied)?;

    // Unsupported extensions, empty file, oversized file, invalid chapters, invalid language,
    // stale run, held lock, and active job are all rejected cleanly.
    for bad_name in ["archive.zip", "comic.cbz", "page.png", "prog.exe", "noext"] {
        let p = inputs.join(bad_name);
        fs::write(&p, b"payload")?;
        assert!(
            versions
                .append_book(1, &p, &valid_chapters, Some("en"))
                .is_err(),
            "{bad_name}"
        );
    }

    let empty_pdf = inputs.join("empty.pdf");
    fs::write(&empty_pdf, b"")?;
    assert!(
        versions
            .append_book(1, &empty_pdf, &valid_chapters, Some("en"))
            .is_err()
    );

    let oversized_rtf = inputs.join("too_big.rtf");
    {
        let f = File::create_new(&oversized_rtf)?;
        f.set_len(32 * 1024 * 1024 + 1)?;
    }
    assert!(
        versions
            .append_book(1, &oversized_rtf, &valid_chapters, Some("en"))
            .is_err()
    );

    // Invalid chapters: empty, only excluded, NUL byte.
    for bad_chapters in [
        vec![],
        vec![DraftChapter {
            title: "Skip".into(),
            text: "Ignored".into(),
            included: false,
        }],
        vec![DraftChapter {
            title: "Nul\0Title".into(),
            text: "Text".into(),
            included: true,
        }],
    ] {
        assert!(
            versions
                .append_book(1, &vol3_pdf, &bad_chapters, Some("en"))
                .is_err()
        );
    }

    // Invalid manual language codes rejected; stale run rejected.
    for bad_lang in ["original", "other", "und", "???", "en\nvi"] {
        assert!(
            versions
                .append_book(1, &vol3_pdf, &valid_chapters, Some(bad_lang))
                .is_err(),
            "{bad_lang}"
        );
    }
    assert!(
        versions
            .append_book(99, &vol3_pdf, &valid_chapters, Some("en"))
            .is_err()
    );

    // Held .project.lock blocks append_book.
    {
        let mut child = fixture
            .interop("hold")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line)?;
        assert_eq!(line.trim(), "locked");
        let err = versions
            .append_book(1, &vol3_pdf, &valid_chapters, Some("en"))
            .unwrap_err();
        assert!(err.to_string().contains("Project busy"));
        child.stdin.take().unwrap().write_all(b"done\n")?;
        assert!(child.wait()?.success());
    }

    // Running studio_job blocks append_book.
    {
        let db = fixture.db(1)?;
        db.execute(
            "INSERT INTO studio_job(slot,job_id,intent_json,current_phase,state,updated_at) VALUES (1,'j1','{}','translate','running','now')",
            [],
        )?;
        db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        db.close().map_err(|(_, e)| e)?;
    }
    assert!(
        versions
            .append_book(1, &vol3_pdf, &valid_chapters, Some("en"))
            .is_err()
    );

    #[cfg(unix)]
    {
        let link = inputs.join("symlink.pdf");
        std::os::unix::fs::symlink(&vol3_pdf, &link)?;
        assert!(
            versions
                .append_book(1, &link, &valid_chapters, Some("en"))
                .is_err()
        );
    }

    assert!(!fixture.project.join(append::STAGE).exists());
    Ok(())
}

#[test]
fn native_non_txt_append_recovery_interoperates_with_python() -> Result<()> {
    // 1. Rust recovers Python's interrupted non-TXT append without deleting replacement.
    {
        let fixture = NativeFixture::new()?;
        let versions = fixture.versions()?;
        let target = fixture.project.join("source/volume-0002.epub");
        assert_eq!(
            fixture
                .interop("native-interrupt-append")
                .output()?
                .status
                .code(),
            Some(41)
        );
        assert!(target.is_file());
        assert!(versions.create_project_run(1).is_err());
        assert_eq!(versions.recover_appends(1)?, 1);
        assert!(!target.exists());
        assert!(!fixture.project.join(append::STAGE).exists());

        // Repeat crash, replace target with user bytes, ensure recovery does not delete replacement.
        assert_eq!(
            fixture
                .interop("native-interrupt-append")
                .output()?
                .status
                .code(),
            Some(41)
        );
        fs::remove_file(&target)?;
        fs::write(&target, b"user-replacement-epub")?;
        assert_eq!(versions.recover_appends(1)?, 1);
        assert_eq!(fs::read(&target)?, b"user-replacement-epub");
        fs::remove_file(target)?;
        success(fixture.interop("native-rolled-back").output()?);
    }

    // 2. Python recovers Rust's interrupted non-TXT append before and after commit.
    for committed in [false, true] {
        let fixture = NativeFixture::new()?;
        let versions = fixture.versions()?;
        let epub_bytes = b"PK\x03\x04\x00rust-staged-epub-\x00\xff";
        fs::write(
            fixture.project.parent().unwrap().join("expected_vol2.epub"),
            epub_bytes,
        )?;
        let session = versions.session(true)?;
        let mut db = session.active_database(1, true, false)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out = output(&fixture.project, 1);
        append::prepare_for_test(
            &tx,
            &fixture.project,
            &out,
            "Tập 2.epub",
            epub_bytes,
            &[DraftChapter {
                title: "Chương EPUB".into(),
                text: "Nội dung EPUB.".into(),
                included: true,
            }],
            Some("vi"),
        )?;
        if committed {
            tx.commit()?;
            fs::remove_file(out.join("source/volume-0002.epub"))?;
        } else {
            tx.rollback()?;
        }
        drop(db);
        drop(session);
        success(
            fixture
                .interop(if committed {
                    "native-committed"
                } else {
                    "native-rolled-back"
                })
                .output()?,
        );
        // Reopen in Rust after Python recovery.
        let reopened = fixture.versions()?;
        assert_eq!(reopened.recover_appends(1)?, 0);
        if committed {
            assert_eq!(
                fs::read(fixture.project.join("source/volume-0002.epub"))?,
                epub_bytes
            );
        }
    }

    // 3. Rust recovers its own committed non-TXT append whose hard link was lost.
    {
        let fixture = NativeFixture::new()?;
        let versions = fixture.versions()?;
        let pdf_bytes = b"%PDF-1.4\ncommitted-loss\n%%EOF";
        let session = versions.session(true)?;
        let mut db = session.active_database(1, true, false)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out = output(&fixture.project, 1);
        append::prepare_for_test(
            &tx,
            &fixture.project,
            &out,
            "Lost.pdf",
            pdf_bytes,
            &[DraftChapter {
                title: "Page 1".into(),
                text: "Restored text.".into(),
                included: true,
            }],
            Some("en"),
        )?;
        tx.commit()?;
        let target = out.join("source/volume-0002.pdf");
        fs::remove_file(&target)?;
        drop(db);
        drop(session);

        assert_eq!(versions.recover_appends(1)?, 1);
        assert_eq!(fs::read(&target)?, pdf_bytes);
        assert!(!out.join(append::STAGE).exists());
    }

    Ok(())
}
