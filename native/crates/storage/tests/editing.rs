#[path = "../../../test-support/reference.rs"]
mod reference;
use reader_storage::{
    editing::{Change, Demo, Sentence, Writer, restore_demo},
    library,
};
use rusqlite::Connection;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
    time::Duration,
};

fn fixture() -> tempfile::TempDir {
    let src = PathBuf::from(std::env::var_os("READER_DEMO").unwrap()).join("lighthouse");
    let dir = tempfile::Builder::new()
        .prefix("Thư viện # ")
        .tempdir()
        .unwrap();
    let dst = dir.path().join("lighthouse");
    fs::create_dir_all(dst.join(".project-runs/run-000002")).unwrap();
    for name in [
        "project.db",
        ".project-runs/catalog.sqlite3",
        ".project-runs/run-000002/project.db",
    ] {
        fs::copy(src.join(name), dst.join(name)).unwrap();
    }
    fs::File::create(dst.join(".project.lock")).unwrap();
    dir
}

fn row(root: &Path) -> Sentence {
    let data = library(root).unwrap();
    let b = data.books.iter().find(|b| b.run == 2).unwrap();
    b.read(b.chapters[0].id, "vi").unwrap().rows[2]
        .edit
        .clone()
        .unwrap()
}

fn submit(
    writer: &Writer,
    s: Sentence,
    change: Change,
) -> mpsc::Receiver<anyhow::Result<Option<PathBuf>>> {
    let (tx, rx) = mpsc::channel();
    writer.submit(s, change, move |result| tx.send(result).unwrap());
    rx
}

fn save(writer: &Writer, s: Sentence, change: Change) -> anyhow::Result<Option<PathBuf>> {
    submit(writer, s, change)
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
}

#[test]
#[ignore = "Requires generated native demo"]
fn serial_edits_backup_restore_and_reopen() {
    let dir = fixture();
    let root = dir.path();
    let active = root.join("lighthouse/.project-runs/run-000002/project.db");
    let main = root.join("lighthouse/project.db");
    let before = fs::read(&main).unwrap();
    let db = Connection::open(&active).unwrap();
    db.execute_batch("INSERT INTO audio VALUES(4,'vi','old',1),(5,'vi','other',1);
        INSERT INTO reading_pauses VALUES(4,'vi',3,1,'longer'),(4,'en',3,1,'longer'),(4,'vi',2,1,'shorter');").unwrap();
    drop(db);
    let writer = Demo::open(root).unwrap().writer();
    let sentence = row(root);
    assert!(
        save(&writer, sentence.clone(), Change::Keep)
            .unwrap()
            .is_none()
    );
    assert!(save(&writer, sentence.clone(), Change::Save("   ".into())).is_err());
    let first = submit(
        &writer,
        sentence.clone(),
        Change::Save("  Đã sửa. 海 🌊  ".into()),
    );
    let late = submit(&writer, sentence, Change::Generated);
    let backup = first
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        late.recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("changed")
    );
    let db = Connection::open(&active).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT edited,generated FROM translations WHERE span=3",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        )
        .unwrap(),
        ("Đã sửa. 海 🌊".into(), "Chỉ một dòng duy nhất.".into())
    );
    for query in [
        "SELECT count(*) FROM audio WHERE current=1",
        "SELECT count(*) FROM reading_pauses",
        "SELECT count(*) FROM work WHERE state IN ('done','uncertain')",
    ] {
        assert_eq!(db.query_row(query, [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    }
    assert_eq!(
        db.query_row(
            "SELECT current FROM audio WHERE chapter=4 AND version='vi'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT locked FROM voices WHERE voice='Nora'", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    drop(db);
    let restored = root.join("restored");
    restore_demo(&backup, &restored).unwrap();
    assert!(restore_demo(&backup, &restored).is_err());
    let original = Connection::open(restored.join("project.db")).unwrap();
    assert_eq!(
        original
            .query_row("SELECT edited FROM translations WHERE span=3", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
        "Vỏn vẹn một dòng."
    );
    assert_eq!(
        original
            .query_row("SELECT count(*) FROM reading_pauses", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        3
    );
    drop(original);
    let data = library(root).unwrap();
    let restored = data.books.iter().find(|b| b.run == 1).unwrap();
    let wrong = restored.read(4, "vi").unwrap().rows[2]
        .edit
        .clone()
        .unwrap();
    assert!(save(&writer, wrong, Change::Generated).is_err());
    save(&writer, row(root), Change::Generated).unwrap();
    let data = library(root).unwrap();
    let result = data
        .books
        .iter()
        .find(|b| b.run == 2)
        .unwrap()
        .read(4, "vi")
        .unwrap();
    assert!(!result.rows[2].edited);
    assert_eq!(
        result.rows[2].translation.as_deref(),
        Some("Chỉ một dòng duy nhất.")
    );
    assert_eq!(fs::read(main).unwrap(), before);
}

#[test]
#[ignore = "Requires generated native demo"]
fn failed_backup_rollback_and_version_switch_leave_edits_intact() {
    let dir = fixture();
    let root = dir.path();
    let writer = Demo::open(root).unwrap().writer();
    let sentence = row(root);
    let backups = root.join("lighthouse/.native-backups");
    fs::write(&backups, b"blocked").unwrap();
    assert!(save(&writer, sentence.clone(), Change::Generated).is_err());
    fs::remove_file(backups).unwrap();
    let path = root.join("lighthouse/.project-runs/run-000002/project.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch("INSERT INTO audio VALUES(4,'vi','old',1); CREATE TRIGGER abort_edit BEFORE UPDATE ON audio BEGIN SELECT RAISE(ABORT,'fault'); END;").unwrap();
    drop(db);
    assert!(
        save(&writer, sentence.clone(), Change::Generated)
            .unwrap_err()
            .to_string()
            .contains("fault")
    );
    let db = Connection::open(&path).unwrap();
    assert_eq!(
        db.query_row("SELECT edited FROM translations WHERE span=3", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "Vỏn vẹn một dòng."
    );
    db.execute_batch("DROP TRIGGER abort_edit; UPDATE translations SET stale=1 WHERE span=3;")
        .unwrap();
    drop(db);
    assert!(save(&writer, row(root), Change::Keep).unwrap().is_some());
    let catalog = Connection::open(root.join("lighthouse/.project-runs/catalog.sqlite3")).unwrap();
    catalog
        .execute_batch("UPDATE runs SET active=0; UPDATE runs SET active=1 WHERE number=1;")
        .unwrap();
    drop(catalog);
    assert!(
        save(&writer, sentence, Change::Generated)
            .unwrap_err()
            .to_string()
            .contains("version")
    );
    let db = Connection::open(&path).unwrap();
    let catalog = Connection::open(root.join("lighthouse/.project-runs/catalog.sqlite3")).unwrap();
    catalog
        .execute_batch("UPDATE runs SET active=0; UPDATE runs SET active=1 WHERE number=2;")
        .unwrap();
    drop(catalog);
    db.execute_batch("DELETE FROM settings WHERE name='native_demo'")
        .unwrap();
    drop(db);
    assert!(Demo::open(root).is_err());
}

#[cfg(windows)]
#[test]
#[ignore = "Requires generated native demo"]
fn junction_replacement_blocks_reader_writer_and_backup() -> anyhow::Result<()> {
    // Directory junctions require neither an administrator token nor Developer Mode.
    let dir = fixture();
    let root = dir.path();
    let project = root.join("lighthouse");
    let sentence = row(root);
    let verify = || -> anyhow::Result<()> {
        let db = Connection::open(project.join(".project-runs/run-000002/project.db"))?;
        assert_eq!(
            db.query_row("SELECT edited FROM translations WHERE span=3", [], |r| {
                r.get::<_, String>(0)
            })?,
            "Vỏn vẹn một dòng."
        );
        Ok(())
    };
    let writer = Demo::open(root)?.writer();
    let storage = root.join("outside");
    fs::create_dir(&storage)?;
    let link = |name: &str, target: &Path| -> anyhow::Result<()> {
        let status = std::process::Command::new("cmd.exe")
            .current_dir(&project)
            .args(["/D", "/C", "mklink", "/J", name])
            .arg(target)
            .output()?;
        anyhow::ensure!(status.status.success(), "Cannot create test junction");
        assert_eq!(project.join(name).canonicalize()?, target.canonicalize()?);
        Ok(())
    };
    link(".native-backups", &storage)?;
    assert!(save(&writer, sentence.clone(), Change::Generated).is_err());
    assert!(fs::read_dir(&storage)?.next().is_none());
    fs::remove_dir(project.join(".native-backups"))?;
    verify()?;
    let versions = project.join(".project-runs");
    let outside = storage.join("runs");
    fs::rename(&versions, &outside)?;
    link(".project-runs", &outside)?;
    assert!(library(root)?.books.is_empty());
    assert!(Demo::open(root).is_err());
    assert!(save(&writer, sentence.clone(), Change::Generated).is_err());
    let moved = storage.join("moved");
    fs::rename(&outside, &moved)?;
    assert!(!versions.try_exists()?);
    assert!(
        library(root)?.books.is_empty(),
        "A dangling junction must never select run 1"
    );
    fs::remove_dir(&versions)?;
    fs::rename(moved, versions)?;
    verify()?;
    assert!(!project.join(".native-backups").exists());
    Ok(())
}

#[test]
#[ignore = "Requires generated native demo"]
fn linked_database_is_never_writable() {
    let dir = fixture();
    let root = dir.path();
    let writer = Demo::open(root).unwrap().writer();
    let sentence = row(root);
    let path = root.join("lighthouse/.project-runs/run-000002/project.db");
    let before = fs::read(&path).unwrap();
    fs::hard_link(&path, root.join("alias.db")).unwrap();
    assert!(Demo::open(root).is_err());
    assert!(save(&writer, sentence, Change::Generated).is_err());
    assert_eq!(before, fs::read(&path).unwrap());
}

#[cfg(windows)]
#[test]
#[ignore = "Requires generated native demo and Python project environment"]
fn crash_recovery_preserves_only_committed_wal_data() {
    let dir = fixture();
    let root = dir.path();
    let path = root.join("lighthouse/.project-runs/run-000002/project.db");
    let status = reference::command()
        .args([
            "-c",
            r#"
import os, sqlite3, sys
c=sqlite3.connect(sys.argv[1])
c.execute('pragma journal_mode=wal')
c.execute('pragma wal_autocheckpoint=0')
c.execute('pragma cache_size=2')
c.execute("update translations set edited='committed' where span=3")
c.commit()
c.execute("update translations set edited='interrupted' where span=3")
c.execute("insert into settings values('interrupted',zeroblob(600000))")
os._exit(42)
"#,
        ])
        .arg(&path)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(42));
    let wal = path.with_file_name("project.db-wal");
    let before = (fs::read(&path).unwrap(), fs::read(&wal).unwrap());
    assert!(!before.1.is_empty());
    assert!(Demo::open(root).is_err());
    let restored = root.join("recovered");
    restore_demo(&path, &restored).unwrap();
    let db = Connection::open(restored.join("project.db")).unwrap();
    assert_eq!(
        db.query_row("SELECT edited FROM translations WHERE span=3", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "committed"
    );
    assert!(
        !db.prepare("SELECT 1 FROM settings WHERE name='interrupted'")
            .unwrap()
            .exists([])
            .unwrap()
    );
    assert_eq!(before, (fs::read(path).unwrap(), fs::read(wal).unwrap()));
}

#[cfg(windows)]
#[test]
#[ignore = "Requires the repository Python project environment"]
fn python_registry_reads_native_profile_with_original_locked_voice() -> anyhow::Result<()> {
    use reader_storage::editing::ProfileDraft;
    let dir = tempfile::tempdir()?;
    let books = dir.path().join("Books");
    let project = books.join("Hải đăng");
    let reference = |mode: &str, id: &str| -> anyhow::Result<()> {
        let status = reference::command().args(["-c",r#"
import sys
from pathlib import Path
from story_audiobook.projects.store import Project
from story_audiobook.projects import project_runs, registry

path, mode, identity = sys.argv[1:]
with Project(Path(path), create=mode == 'create') as p:
    if mode == 'create':
        project_runs.set_project_metadata(p, 'project_title', 'Hải đăng')
        p.set_setting('project_title', 'Hải đăng')
        p.set_setting('native_workspace', 'analysis-v1')
        p.set_setting('native_production', 'a' * 64)
        identity = registry.register_character(p, 'Nora', aliases=['Nori'])
        role = registry.voice_role(p, identity)
        p.db.execute("INSERT INTO voices VALUES ('vieneu','vi',?,'vieneu:demo','voice-a',1)", (role,))
        p.db.commit()
    else:
        person, = registry.registry(p, 'vi', 'vieneu')
        assert person['id'] == identity and person['canonical_name'] == 'Nora Đỗ'
        assert person['aliases'] == ['Nora', 'Straße']
        assert person['gender'] == 'female' and person['traits'] == 'Trông đèn biển'
        assert person['voice_id'] == 'voice-a'
        assert p.voice_assignments('vi','vieneu')[registry.voice_role(p,identity)][2]
        for key in ('NORA', 'STRASSE', 'Nora Đo\u0302\u0303'):
            assert registry.resolve_id(p, key) == identity
        assert registry.resolve_id(p, 'Nori') is None
        assert p.db.execute('PRAGMA integrity_check').fetchone() == ('ok',)
        assert not p.db.execute('PRAGMA foreign_key_check').fetchall()
"#]).arg(&project).args([mode,id]).status()?;
        anyhow::ensure!(status.success(), "Python registry {mode} failed");
        Ok(())
    };
    reference("create", "")?;
    let book = library(&books)?.books.remove(0);
    let directory = book.directory(dir.path())?;
    let original = &directory.people()[0];
    let (_, snapshot) = directory.save(
        dir.path(),
        0,
        ProfileDraft {
            name: "Nora Đỗ".into(),
            aliases: "Straße".into(),
            gender: "female".into(),
            traits: "Trông đèn biển".into(),
        },
    )?;
    assert!(snapshot.unwrap().is_file());
    reference("read", &original.id)?;
    assert_eq!(book.directory(dir.path())?.people()[0].voice_role, "Nora");
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "Requires the repository Python project environment"]
fn python_reopens_passage_directions_and_merged_references() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let books = root.join("Books");
    let project = books.join("Đèn biển");
    let reference = |stage: &str| -> anyhow::Result<()> {
        let status = reference::command().args(["-c", r#"
import sys
from pathlib import Path
from story_audiobook.projects import project_runs, registry
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.store import Project

path, stage = sys.argv[1:]
original = 'Light it! 🌊 '
manual = 'Thắp đèn lên! 🌊 '
with Project(Path(path), create=stage == 'create') as p:
    if stage == 'create':
        project_runs.set_project_metadata(p, 'project_title', 'Đèn biển')
        p.set_setting('project_title', 'Đèn biển')
        p.set_setting('native_workspace', 'analysis-v1')
        p.set_setting('native_production', 'b' * 64)
        text = original + 'I waited.'
        source = Path(path).parents[1] / 'lighthouse.txt'
        source.write_text(text, encoding='utf8')
        p.import_book(source, [DraftChapter('Night', text)])
        nora = registry.register_character(p, 'Nora')
        keeper = registry.register_character(p, 'Keeper', aliases=['Lightkeeper'])
        role = registry.voice_role(p, keeper)
        p.db.execute("INSERT INTO voices VALUES ('vieneu','vi',?,'vieneu:demo','voice-a',1)", (role,))
        p.db.execute("INSERT INTO spans(id,chapter,start,end,role,character,segment_type,speaker_id,emotion) VALUES(7,1,0,?,'character',?,'dialogue',?,'neutral'),(8,1,?,?,'narrator',NULL,'narration','SYS_NARRATOR','')", (len(original),registry.internal_id(p,nora),nora,len(original),len(text)))
        p.db.execute("INSERT INTO translations VALUES(7,'vi','Thắp lên!',?,0),(8,'vi','Tôi đợi.',NULL,0),(7,'fr','Allume!',NULL,0)",(manual,))
        p.db.commit()
    else:
        merged = stage == 'merged'
        nora = registry.resolve_id(p, 'Nora')
        keeper = registry.resolve_id(p, 'Keeper')
        assert (nora == keeper) == merged
        assert registry.resolve_id(p, 'Lightkeeper') == keeper
        dialogue, narration = p.spans(1, 'vi')
        assert dialogue.speaker_id == keeper and dialogue.manual
        assert dialogue.character_id == registry.internal_id(p, keeper)
        assert dialogue.addressee_manual and dialogue.emotion == 'sad'
        assert dialogue.addressee_kind == ('self' if merged else 'character')
        assert dialogue.addressee_id == (None if merged else registry.internal_id(p, nora))
        assert dialogue.translation == manual and not dialogue.stale
        assert p.spans(1, 'fr')[0].stale
        assert narration.pov_character_id == keeper and narration.pov_type == 'first_person'
        assert p.reading_pauses(1, 'vi') == {(7,len(manual.rstrip())):'longer'}
        assert p.reading_pauses(1, 'original') == {(len(original),len('I waited.')):'shorter'}
        assert p.voice_assignments('vi','vieneu')[registry.voice_role(p,keeper)][2]
        if stage in ('directed', 'blocked'):
            from story_audiobook.projects import address_rules
            if stage == 'directed':
                native = address_rules.resolve_address_rule(p, 'vi', registry.internal_id(p, keeper), 'character', registry.internal_id(p, nora), 1, 0, len(original))
                assert native and native.manual and native.approved and native.scope == 'scene'
                assert (native.self_term, native.address_term, native.note) == ('bác', 'cháu', 'Đèn 🌊')
                assert address_rules.delete_address_rule(p, native.id)
            speaker = registry.internal_id(p, nora)
            listener = registry.internal_id(p, keeper)
            if stage == 'directed':
                address_rules.upsert_address_rule(p, 'vi', speaker, 'character', listener,
                    scope='scene', chapter_id=1, start_offset=0, end_offset=len(original),
                    self_term='cháu', address_term='bác')
            rule = address_rules.resolve_address_rule(p, 'vi', speaker, 'character', listener, 1, 0, len(original))
            assert rule and rule.manual and rule.approved and rule.scope == 'scene'
            assert (rule.self_term, rule.address_term) == ('cháu', 'bác')
            assert address_rules.resolve_address_rule(p, 'vi', listener, 'character', speaker, 1, 0, len(original)) is None
            if stage == 'blocked':
                assert address_rules.delete_address_rule(p, rule.id)
        assert p.db.execute('PRAGMA integrity_check').fetchone() == ('ok',)
        assert not p.db.execute('PRAGMA foreign_key_check').fetchall()
"#]).arg(&project).arg(stage).status()?;
        anyhow::ensure!(status.success(), "Python direction {stage} failed");
        Ok(())
    };
    reference("create")?;
    let book = library(&books)?.books.remove(0);
    let line = book.direction(root, 1, 7, "vi")?;
    let mut changes = line.draft();
    changes.listener = changes.speaker;
    changes.speaker = line.people()[1].id.clone();
    changes.emotion = "sad".into();
    changes.pause = "longer".into();
    line.save(root, changes)?;
    let narrative = book.direction(root, 1, 8, "original")?;
    let mut changes = narrative.draft();
    changes.speaker = line.people()[1].id.clone();
    changes.pause = "shorter".into();
    narrative.save(root, changes)?;
    use reader_storage::editing::{AddressScope, AddressTerms};
    let directed = book.direction(root, 1, 7, "vi")?;
    let backup = directed
        .save_address(
            root,
            AddressScope::Passage,
            Some(AddressTerms {
                self_term: "bác".into(),
                address_term: "cháu".into(),
                note: "Đèn 🌊".into(),
                approved: true,
            }),
        )?
        .unwrap();
    assert!(backup.exists());
    reference("directed")?;
    let book = library(&books)?.books.remove(0);
    let blocked = book
        .directory(root)?
        .merge(root, 1, 0, |_, _, _| Ok(()))
        .unwrap_err();
    assert!(format!("{blocked:#}").contains("Dependent rules or checkpoints"));
    // Reopen in Python, verify the intact scene rule and remove it on the fixture only.
    reference("blocked")?;
    let book = library(&books)?.books.remove(0);
    let snapshot = book.directory(root)?.merge(root, 1, 0, |_, _, _| Ok(()))?;
    assert!(snapshot.is_file());
    reference("merged")
}

#[cfg(windows)]
#[test]
#[ignore = "Requires generated native demo and Python project environment"]
fn python_project_and_rust_lock_each_other_out() {
    use std::{
        io::{BufRead, BufReader, Write},
        process::Stdio,
    };
    let dir = fixture();
    let root = dir.path();
    let demo = Demo::open(root).unwrap();
    let mut command = reference::command();
    command
        .args([
            "-u",
            "-c",
            r#"
from pathlib import Path
from story_audiobook.projects.store import Project
import sys
try:
    p=Project(Path(sys.argv[1]))
except ValueError as error:
    assert 'đang mở' in str(error), str(error)
    print('busy')
else:
    with p:
        assert p.spans(4,'vi')[2].translation == 'Câu thử nghiệm.'
        assert p.db.execute("select count(*) from work where state='uncertain'").fetchone()==(1,)
        print('locked')
        sys.stdin.readline()
"#,
        ])
        .arg(root.join("lighthouse"))
        .stdout(Stdio::piped())
        .stdin(Stdio::piped());
    let guard = demo.lock().unwrap();
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "busy");
    drop(guard);
    let sentence = row(root);
    save(
        &Demo::open(root).unwrap().writer(),
        sentence,
        Change::Save("Câu thử nghiệm.".into()),
    )
    .unwrap();
    let mut child = command.spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let blocked = demo.lock().is_err();
    if !line.is_empty() {
        let _ = child.stdin.take().unwrap().write_all(b"\n");
    }
    assert!(child.wait().unwrap().success());
    assert_eq!(line.trim(), "locked");
    assert!(blocked);
    assert!(demo.lock().is_ok());
}

#[cfg(windows)]
#[test]
#[ignore = "Requires the repository Python project environment"]
fn address_scenes_and_interior_pauses_are_atomic_and_revision_checked() -> anyhow::Result<()> {
    use reader_storage::editing::{
        AddressScope::{self, *},
        AddressTerms,
    };
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let books = root.join("Books");
    let project = books.join("Đèn biển");
    let status = reference::command()
        .args(["-c", r#"
import sys
from pathlib import Path
from story_audiobook.projects import project_runs, registry
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.store import Project
path = Path(sys.argv[1])
lines = ['Light it! 🌊 ', 'I waited. ', 'Hold on. ', 'Go now.', 'The end.']
original = ''.join(lines)
with Project(path, create=True) as p:
    project_runs.set_project_metadata(p, 'project_title', 'Đèn biển')
    p.set_setting('project_title', 'Đèn biển')
    p.set_setting('native_workspace', 'analysis-v1')
    p.set_setting('native_production', 'd' * 64)
    source = path.parents[1] / 'lighthouse.txt'
    source.write_text(original, encoding='utf8')
    p.import_book(source, [DraftChapter('Night', original)])
    nora = registry.register_character(p, 'Nora')
    keeper = registry.register_character(p, 'Keeper')
    nora_id = registry.internal_id(p, nora)
    keeper_id = registry.internal_id(p, keeper)
    offsets = []
    pos = 0
    for line in lines:
        offsets.append((pos, pos + len(line)))
        pos += len(line)
    for i, (start, end) in enumerate(offsets[:4], 1):
        p.db.execute("INSERT INTO spans(id,chapter,start,end,role,character,segment_type,speaker_id,emotion,addressee_kind,addressee) VALUES(?,1,?,?,'character',?,'dialogue',?,'neutral','character',?)", (i, start, end, nora_id, nora, keeper_id))
    start, end = offsets[4]
    p.db.execute("INSERT INTO spans(id,chapter,start,end,role,character,segment_type,speaker_id,emotion) VALUES(5,1,?,?,'narrator',NULL,'narration','SYS_NARRATOR','')", (start, end))
    p.db.execute("INSERT INTO translations VALUES(1,'vi','Thắp đèn lên! 🌊 ',NULL,0)")
    p.db.execute("INSERT INTO translations VALUES(2,'vi','Tôi vẫn đợi ở đây. ',NULL,0)")
    p.db.execute("INSERT INTO translations VALUES(3,'vi','Chỉ một dòng.','Chỉ một dòng.',0)")
    p.db.execute("INSERT INTO translations VALUES(4,'vi','Đi ngay.',NULL,0)")
    p.db.execute("INSERT INTO translations VALUES(5,'vi','Hết.',NULL,0)")
    for i in (1, 2, 3, 4):
        p.db.execute("INSERT INTO translations VALUES(?,'fr',?,NULL,0)", (i, f'gen-{i}'))
    p.db.execute("INSERT INTO audio(chapter,version,fingerprint,current) VALUES (1,'vi','f',1),(1,'fr','f',1),(1,'original','f',1)")
    p.db.commit()
"#])
        .arg(&project)
        .status()?;
    anyhow::ensure!(status.success(), "Python scene fixture failed");
    let active = project.join("project.db");
    let mut data = library(&books)?;
    let book = data.books.remove(0);
    assert_eq!(book.chapters[0].id, 1);
    let line = |id| book.direction(root, 1, id, "vi");
    let path = active.clone();
    let terms = |self_term: &str, address_term: &str, approved| AddressTerms {
        self_term: self_term.into(),
        address_term: address_term.into(),
        note: String::new(),
        approved,
    };
    let stale = || -> Vec<i64> {
        let db = Connection::open(&path).unwrap();
        db.prepare("SELECT span FROM translations WHERE language='vi' AND stale=1 ORDER BY span")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let pauses = |version: &str| -> Vec<(i64, i64, String)> {
        let db = Connection::open(&path).unwrap();
        db.prepare(
            "SELECT unit,offset,level FROM reading_pauses WHERE version=? ORDER BY unit,offset",
        )
        .unwrap()
        .query_map([version], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
    };
    let audio = |version: &str| -> i64 {
        Connection::open(&path)
            .unwrap()
            .query_row(
                "SELECT current FROM audio WHERE chapter=1 AND version=?",
                [version],
                |r| r.get(0),
            )
            .unwrap()
    };
    let reset = || -> anyhow::Result<()> {
        let db = Connection::open(&path)?;
        db.execute_batch(
            "UPDATE translations SET stale=0;
            DELETE FROM reading_pauses WHERE version='vi';
            INSERT INTO reading_pauses(chapter,version,unit,offset,level) VALUES
                (1,'vi',1,5,'longer'),(1,'vi',2,5,'longer'),(1,'vi',3,5,'longer'),(1,'vi',4,5,'longer');
            UPDATE audio SET current=1 WHERE chapter=1;",
        )?;
        Ok(())
    };
    reset()?;
    let first = line(1)?;
    assert_eq!(
        first.passages(),
        vec![(0, 12), (12, 22), (22, 31), (31, 38), (38, 46)]
    );
    assert_eq!(first.current_passage(), (0, 12));
    assert!(first.scene().is_none());
    assert!(
        first
            .save_address(root, Default, Some(terms("toi", "ban", true)))?
            .unwrap()
            .is_file()
    );
    assert_eq!(stale(), [1, 2, 4], "manual span 3 must be preserved");
    assert_eq!(pauses("vi"), [(3, 5, "longer".into())]);
    assert_eq!((audio("vi"), audio("fr"), audio("original")), (0, 1, 1));
    assert_eq!(line(1)?.address(Default), Some(&terms("toi", "ban", true)));

    reset()?;
    assert!(
        line(2)?
            .save_address(root, FromHere, Some(terms("em", "anh", true)))?
            .is_some()
    );
    assert_eq!(stale(), [2, 4]);
    assert!(line(2)?.address(FromHere).is_some());

    reset()?;
    let broad = AddressScope::Scene { start: 12, end: 38 };
    assert!(
        line(2)?
            .save_address(root, broad, Some(terms("minh", "ban", true)))?
            .is_some()
    );
    assert_eq!(stale(), [2, 4]);
    assert_eq!(
        pauses("vi"),
        [(1, 5, "longer".into()), (3, 5, "longer".into())]
    );
    assert_eq!(audio("vi"), 0);
    assert_eq!(
        line(2)?.scene(),
        Some((12, 38, &terms("minh", "ban", true)))
    );
    assert_eq!(
        line(4)?.scene(),
        Some((12, 38, &terms("minh", "ban", true)))
    );
    assert!(line(1)?.scene().is_none());

    reset()?;
    let narrow = AddressScope::Scene { start: 12, end: 31 };
    assert!(
        line(2)?
            .save_address(root, narrow, Some(terms("tao", "may", true)))?
            .is_some()
    );
    assert_eq!(stale(), [2]);
    assert_eq!(line(2)?.scene(), Some((12, 31, &terms("tao", "may", true))));
    assert_eq!(line(3)?.scene(), Some((12, 31, &terms("tao", "may", true))));
    assert_eq!(
        line(4)?.scene(),
        Some((12, 38, &terms("minh", "ban", true)))
    );

    reset()?;
    assert!(
        line(2)?
            .save_address(root, narrow, Some(terms("tao", "may", false)))?
            .is_some()
    );
    assert_eq!(
        stale(),
        [2],
        "disapproval reverts to the broader approved scene"
    );
    assert_eq!(line(2)?.address(narrow), Some(&terms("tao", "may", false)));
    assert_eq!(
        line(2)?.address(Scene { start: 12, end: 38 }),
        Some(&terms("minh", "ban", true))
    );
    reset()?;
    assert!(line(2)?.save_address(root, narrow, None)?.is_some());
    assert!(
        stale().is_empty(),
        "deleting an unapproved rule changes nothing"
    );
    assert_eq!(
        line(2)?.scene(),
        Some((12, 38, &terms("minh", "ban", true)))
    );

    assert!(
        line(2)?
            .save_address(
                root,
                Scene { start: 12, end: 12 },
                Some(terms("a", "b", true))
            )
            .is_err()
    );
    assert!(
        line(2)?
            .save_address(
                root,
                Scene { start: -1, end: 12 },
                Some(terms("a", "b", true))
            )
            .is_err()
    );
    assert!(
        line(2)?
            .save_address(root, Default, Some(terms(" ", "", true)))
            .is_err()
    );
    let snapshot = line(2)?;
    assert!(
        line(2)?
            .save_address(root, broad, Some(terms("minh", "ban", false)))?
            .is_some()
    );
    assert!(
        format!("{:#}", snapshot.save(root, snapshot.draft()).unwrap_err())
            .contains("Passage changed")
    );
    assert!(
        format!(
            "{:#}",
            snapshot
                .save_address(root, broad, Some(terms("toi", "ban", true)))
                .unwrap_err()
        )
        .contains("Passage changed")
    );
    let snapshot = line(2)?;
    Connection::open(&active)?.execute(
        "INSERT INTO reading_pauses(chapter,version,unit,offset,level) VALUES(1,'vi',2,7,'shorter')",
        [],
    )?;
    assert!(
        format!(
            "{:#}",
            snapshot.save_address(root, broad, None).unwrap_err()
        )
        .contains("Passage changed"),
        "an external interior pause change must reject the stale snapshot"
    );
    Connection::open(&active)?.execute(
        "DELETE FROM reading_pauses WHERE chapter=1 AND version='vi' AND unit=2 AND offset=7",
        [],
    )?;

    let state = || -> anyhow::Result<Vec<String>> {
        let db = Connection::open(&active)?;
        let mut out = Vec::new();
        for sql in [
            "SELECT id||':'||version||':'||scope||':'||coalesce(start_offset,'')||':'||coalesce(end_offset,'')||':'||self_term||':'||approved FROM address_rules ORDER BY id",
            "SELECT span||':'||language||':'||coalesce(edited,'')||':'||stale FROM translations ORDER BY span,language",
            "SELECT version||':'||unit||':'||offset||':'||level FROM reading_pauses ORDER BY version,unit,offset",
            "SELECT chapter||':'||version||':'||current FROM audio ORDER BY version",
            "SELECT id||':'||coalesce(character,'')||':'||manual||':'||addressee_kind FROM spans ORDER BY id",
        ] {
            out.extend(
                db.prepare(sql)?
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?,
            );
        }
        Ok(out)
    };
    Connection::open(&active)?.execute_batch(
        "CREATE TRIGGER abort_audio BEFORE UPDATE ON audio BEGIN SELECT RAISE(ABORT,'fault'); END;",
    )?;
    let before = state()?;
    let failed = line(2)?
        .save_address(
            root,
            Scene { start: 31, end: 46 },
            Some(terms("x", "y", true)),
        )
        .unwrap_err();
    assert!(format!("{failed:#}").contains("fault"));
    Connection::open(&active)?.execute_batch("DROP TRIGGER abort_audio;")?;
    assert_eq!(
        before,
        state()?,
        "all rule, stale, pause and audio changes roll back"
    );
    assert!(
        !Connection::open(&active)?
            .prepare("PRAGMA foreign_key_check")?
            .exists([])?
    );

    let db = Connection::open(&active)?;
    db.execute_batch(
        "UPDATE translations SET stale=0;
        DELETE FROM reading_pauses WHERE version IN ('vi','original');
        INSERT INTO reading_pauses(chapter,version,unit,offset,level) VALUES
            (1,'vi',2,5,'longer'),(1,'vi',2,10,'shorter'),(1,'original',0,17,'longer');
        UPDATE audio SET current=1 WHERE chapter=1;",
    )?;
    drop(db);
    let second = line(2)?;
    let mut edits = second.draft();
    assert_eq!(
        edits.interior,
        vec![(5, "longer".into()), (10, "shorter".into())]
    );
    edits.interior = vec![(5, "shorter".into()), (12, "longer".into())];
    assert!(second.save(root, edits.clone())?.is_some());
    assert_eq!(
        pauses("vi"),
        [(2, 5, "shorter".into()), (2, 12, "longer".into())]
    );
    assert_eq!(audio("vi"), 0);
    assert_eq!(audio("original"), 1);
    assert!(stale().is_empty());
    assert_eq!(line(2)?.draft().interior, edits.interior);
    assert!(second.save(root, second.draft()).is_err());

    let original = book.direction(root, 1, 2, "original")?;
    let mut draft = original.draft();
    assert_eq!(draft.interior, vec![(5, "longer".into())]);
    draft.interior = vec![(5, "shorter".into())];
    original.save(root, draft)?;
    assert_eq!(pauses("original"), [(12, 5, "shorter".into())]);
    assert_eq!(audio("original"), 0);
    for invalid in [
        vec![(0, "longer".into())],
        vec![(99, "longer".into())],
        vec![(5, "automatic".into())],
        vec![(5, "longer".into()), (5, "shorter".into())],
    ] {
        let current = line(2)?;
        let mut draft = current.draft();
        draft.interior = invalid;
        assert!(current.save(root, draft).is_err());
    }
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "Requires the repository Python project environment"]
fn python_reopens_native_scene_and_interior_pause() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let books = root.join("Books");
    let project = books.join("Đèn biển");
    let reference = |stage: &str| -> anyhow::Result<()> {
        let status = reference::command().args(["-c", r#"
import sys
from pathlib import Path
from story_audiobook.projects import address_rules, project_runs, registry
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.store import Project

path, stage = sys.argv[1:]
first = 'Light it! 🌊 '
second = 'I waited. '
third = 'Hold on.'
original = first + second + third
manual = 'Thắp lên! Tôi đợi. Khoan đã.'
with Project(Path(path), create=stage == 'create') as p:
    if stage == 'create':
        project_runs.set_project_metadata(p, 'project_title', 'Đèn biển')
        p.set_setting('project_title', 'Đèn biển')
        p.set_setting('native_workspace', 'analysis-v1')
        p.set_setting('native_production', 'c' * 64)
        source = Path(path).parents[1] / 'lighthouse.txt'
        source.write_text(original, encoding='utf8')
        p.import_book(source, [DraftChapter('Night', original)])
        nora = registry.register_character(p, 'Nora')
        keeper = registry.register_character(p, 'Keeper')
        nora_id = registry.internal_id(p, nora)
        keeper_id = registry.internal_id(p, keeper)
        p.db.execute("INSERT INTO spans(id,chapter,start,end,role,character,segment_type,speaker_id,emotion,addressee_kind,addressee) VALUES(7,1,0,?,'character',?,'dialogue',?,'neutral','character',?)", (len(first), nora_id, nora, keeper_id))
        p.db.execute("INSERT INTO spans(id,chapter,start,end,role,character,segment_type,speaker_id,emotion,addressee_kind,addressee) VALUES(8,1,?,?,'character',?,'dialogue',?,'neutral','character',?)", (len(first), len(first)+len(second), nora_id, nora, keeper_id))
        p.db.execute("INSERT INTO spans(id,chapter,start,end,role,character,segment_type,speaker_id,emotion) VALUES(9,1,?,?,'narrator',NULL,'narration','SYS_NARRATOR','')", (len(first)+len(second), len(original)))
        p.db.execute("INSERT INTO translations VALUES(7,'vi','Thắp lên!',?,0)", (manual,))
        p.db.execute("INSERT INTO translations VALUES(8,'vi','Tôi đợi.',NULL,0)")
        p.db.execute("INSERT INTO translations VALUES(9,'vi','Khoan đã.',NULL,0)")
        p.db.commit()
        address_rules.upsert_address_rule(p, 'vi', nora_id, 'character', keeper_id, 'scene', chapter_id=1, start_offset=0, end_offset=len(original), self_term='cháu', address_term='bác', note='Đèn 🌊', approved=True)
        p.replace_reading_pauses(1, 'vi', 7, {5: 'longer'})
        p.db.commit()
    else:
        nora = registry.resolve_id(p, 'Nora')
        keeper = registry.resolve_id(p, 'Keeper')
        nora_id = registry.internal_id(p, nora)
        keeper_id = registry.internal_id(p, keeper)
        rule = address_rules.resolve_address_rule(p, 'vi', nora_id, 'character', keeper_id, 1, 0, len(first))
        assert rule and rule.scope == 'scene' and rule.approved and rule.manual
        assert (rule.self_term, rule.address_term, rule.note) == ('bạn', 'cậu', 'Rust 🌊')
        assert p.reading_pauses(1, 'vi') == {(7, 5): 'shorter', (7, 10): 'longer'}
        assert p.db.execute('PRAGMA integrity_check').fetchone() == ('ok',)
        assert not p.db.execute('PRAGMA foreign_key_check').fetchall()
"#]).arg(&project).arg(stage).status()?;
        anyhow::ensure!(status.success(), "Python scene {stage} failed");
        Ok(())
    };
    reference("create")?;
    let book = library(&books)?.books.remove(0);
    let line = book.direction(root, 1, 7, "vi")?;
    use reader_storage::editing::{AddressScope, AddressTerms};
    assert_eq!(line.passages(), vec![(0, 12), (12, 22), (22, 30)]);
    let (start, end, terms) = line.scene().unwrap();
    assert_eq!((start, end), (0, 30));
    assert_eq!(
        terms,
        &AddressTerms {
            self_term: "cháu".into(),
            address_term: "bác".into(),
            note: "Đèn 🌊".into(),
            approved: true,
        }
    );
    let mut draft = line.draft();
    assert_eq!(draft.interior, vec![(5, "longer".into())]);
    draft.interior = vec![(5, "shorter".into()), (10, "longer".into())];
    let backup = line.save(root, draft)?.unwrap();
    assert!(backup.is_file());
    let line = book.direction(root, 1, 7, "vi")?;
    let backup = line
        .save_address(
            root,
            AddressScope::Scene { start: 0, end: 30 },
            Some(AddressTerms {
                self_term: "bạn".into(),
                address_term: "cậu".into(),
                note: "Rust 🌊".into(),
                approved: true,
            }),
        )?
        .unwrap();
    assert!(backup.is_file());
    reference("read")?;
    Ok(())
}
