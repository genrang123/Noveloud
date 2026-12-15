use anyhow::Result;
use reader_storage::{
    Book,
    editing::{AddressScope, AddressTerms},
    library,
};
use rusqlite::{Connection, params};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

const TITLE: &str = "Đèn biển";
const TEXT1: &str = "Hi 🌊 there. I waited. We left.";
const TEXT2: &str = "Second chapter.";
const OLD_HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OLD_PRODUCTION: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

const SCHEMA: &str = include_str!("../../importer/src/project-v12.sql");

const CATALOG: &str = include_str!("../../importer/src/catalog.sql");

fn span_bounds(text: &str, needle: &str) -> (i64, i64) {
    let byte = text.find(needle).expect("substring");
    let start = text[..byte].chars().count() as i64;
    let end = start + needle.chars().count() as i64;
    (start, end)
}

fn mutate_old(path: &Path, sql: &str) -> Result<()> {
    let db = Connection::open(path)?;
    // Fault injection includes dangling references in the source copy.
    db.execute_batch("PRAGMA foreign_keys=OFF;")?;
    db.execute_batch(sql)?;
    let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    drop(db);
    Ok(())
}

fn create_old(workspace: &Path, with_edits: bool) -> Result<(PathBuf, Book)> {
    let books = workspace.join("Books");
    fs::create_dir_all(&books)?;
    let root = books.join(TITLE);
    fs::create_dir(&root)?;
    File::create(root.join(".project.lock"))?;
    let runs = root.join(".project-runs");
    fs::create_dir(&runs)?;
    {
        let catalog = Connection::open(runs.join("catalog.sqlite3"))?;
        catalog.execute_batch(CATALOG)?;
        catalog.execute(
            "INSERT INTO metadata(name,value) VALUES('project_title',?)",
            [TITLE],
        )?;
    }
    let path = root.join("project.db");
    let (start1, end1) = span_bounds(TEXT1, "Hi 🌊 there.");
    let (start2, end2) = span_bounds(TEXT1, "I waited.");
    let (start3, end3) = span_bounds(TEXT1, "We left.");
    let (start4, end4) = span_bounds(TEXT2, TEXT2);
    {
        let mut db = Connection::open(&path)?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch("PRAGMA foreign_keys=ON;")?;
        db.execute(
            "INSERT INTO settings(name,value) VALUES
                ('novel_id','novel_old'),
                ('project_title',?),
                ('native_workspace','analysis-v1'),
                ('native_production',?),
                ('target_language','vi'),
                ('source_language','en'),
                ('volume_source_language:1','en'),
                ('volume_source_language_origin:1','manual')",
            params![TITLE, OLD_PRODUCTION],
        )?;
        db.execute(
            "INSERT INTO volumes(id,title,source_name,source_path,source_sha256)
             VALUES(1,'book','book.txt','source/original.txt',?)",
            [OLD_HASH],
        )?;
        db.execute(
            "INSERT INTO chapters(id,volume_id,run_number,title,text,included)
             VALUES(1,1,1,'One',?,1),(2,1,1,'Two',?,1)",
            params![TEXT1, TEXT2],
        )?;
        db.execute(
            "INSERT INTO characters(id,name,public_id,novel_id,gender,traits) VALUES
                (1,'Nora','char_nora','novel_old','female',''),
                (2,'Oliver','char_oliver','novel_old','male',''),
                (3,'Mai','char_mai','novel_old','unknown','')",
            [],
        )?;
        db.execute(
            "INSERT INTO spans(id,chapter,start,end,role,character,manual,
                addressee_kind,addressee,addressee_manual,segment_type,speaker_id,
                emotion,pov_type,pov_character_id,pov_manual) VALUES
                (1,1,?,?,'character',1,0,'character',2,0,'dialogue','char_nora','neutral','third_person',NULL,0),
                (2,1,?,?,'narrator',NULL,0,'unknown',NULL,0,'narration','SYS_NARRATOR','','third_person',NULL,0),
                (3,1,?,?,'character',1,0,'character',2,0,'dialogue','char_nora','neutral','third_person',NULL,0),
                (4,2,?,?,'narrator',NULL,0,'unknown',NULL,0,'narration','SYS_NARRATOR','','third_person',NULL,0)",
            params![
                start1, end1, start2, end2, start3, end3, start4, end4
            ],
        )?;
        db.execute(
            "INSERT INTO translations(span,language,generated,edited,stale) VALUES
                (1,'vi','Máy 1','Tay 🌊',0),
                (2,'vi','Máy 2',NULL,0),
                (3,'vi','Máy 3',NULL,0),
                (4,'vi','Máy 4',NULL,0)",
            [],
        )?;
        db.execute(
            "INSERT INTO chapter_povs(chapter,pov_type,pov_character_id) VALUES
                (1,'third_person',NULL),(2,'third_person',NULL)",
            [],
        )?;
        db.execute(
            "INSERT INTO audio(chapter,version,fingerprint,current) VALUES
                (1,'vi','fp',1),(2,'vi','fp2',1)",
            [],
        )?;
        let tx = db.transaction()?;
        tx.commit()?;
    }
    let book = library(&books)?.books.remove(0);
    assert_eq!(book.title, TITLE);
    assert_eq!(book.run, 1);
    if with_edits {
        // Native Studio edits: dialogue speaker + listener, narration POV.
        let line = book.direction(workspace, 1, 1, "vi")?;
        let mut draft = line.draft();
        draft.speaker = "char_oliver".into();
        draft.listener = "char_mai".into();
        line.save(workspace, draft)?;
        let narration = book.direction(workspace, 1, 2, "vi")?;
        let mut draft = narration.draft();
        draft.speaker = "char_oliver".into();
        narration.save(workspace, draft)?;
        // Approved rules plus one unapproved rule that must not transfer.
        let directed = book.direction(workspace, 1, 1, "vi")?;
        directed.save_address(
            workspace,
            AddressScope::Passage,
            Some(AddressTerms {
                self_term: "em".into(),
                address_term: "anh".into(),
                note: "Đèn 🌊".into(),
                approved: true,
            }),
        )?;
        let directed = book.direction(workspace, 1, 1, "vi")?;
        directed.save_address(
            workspace,
            AddressScope::FromHere,
            Some(AddressTerms {
                self_term: "tôi".into(),
                address_term: "bạn".into(),
                note: String::new(),
                approved: true,
            }),
        )?;
        let directed = book.direction(workspace, 1, 1, "vi")?;
        directed.save_address(
            workspace,
            AddressScope::Default,
            Some(AddressTerms {
                self_term: "tớ".into(),
                address_term: "cậu".into(),
                note: String::new(),
                approved: false,
            }),
        )?;
        mutate_old(
            &path,
            "INSERT INTO address_rules(version,speaker,target_kind,target,scope,
                chapter,start_offset,end_offset,self_term,address_term,note,manual,approved)
             VALUES('vi',1,'group',NULL,'default',NULL,NULL,NULL,'chúng tôi','các bạn','',1,1);",
        )?;
    }
    Ok((path, book))
}

fn make_staged(path: &Path, analyzed: bool) -> Result<Connection> {
    if path.exists() {
        fs::remove_file(path)?;
    }
    let (start1, end1) = span_bounds(TEXT1, "Hi 🌊 there.");
    let (start2, end2) = span_bounds(TEXT1, "I waited.");
    let (start3, end3) = span_bounds(TEXT1, "We left.");
    let (start4, end4) = span_bounds(TEXT2, TEXT2);
    let db = Connection::open(path)?;
    db.execute_batch(SCHEMA)?;
    db.execute_batch("PRAGMA foreign_keys=ON;")?;
    if analyzed {
        db.execute(
            "INSERT INTO settings(name,value) VALUES
                ('novel_id','novel_new'),
                ('project_title',?),
                ('native_workspace','analysis-v1'),
                ('native_production',?),
                ('target_language','vi'),
                ('source_language','en'),
                ('volume_source_language:1','en'),
                ('volume_source_language_origin:1','manual')",
            params![TITLE, OLD_PRODUCTION],
        )?;
    } else {
        db.execute(
            "INSERT INTO settings(name,value) VALUES
                ('novel_id','novel_new'),
                ('project_title',?),
                ('target_language','vi'),
                ('source_language','en'),
                ('volume_source_language:1','en'),
                ('volume_source_language_origin:1','manual')",
            [TITLE],
        )?;
    }
    db.execute(
        "INSERT INTO volumes(id,title,source_name,source_path,source_sha256)
         VALUES(1,'book','book.txt','source/original.txt',?)",
        [OLD_HASH],
    )?;
    db.execute(
        "INSERT INTO chapters(id,volume_id,run_number,title,text,included)
         VALUES(1,1,1,'One',?,1),(2,1,1,'Two',?,1)",
        params![TEXT1, TEXT2],
    )?;
    if analyzed {
        db.execute(
            "INSERT INTO characters(id,name,public_id,novel_id,gender,traits) VALUES
                (10,'Nora','char_nora','novel_new','female',''),
                (20,'Oliver','char_oliver','novel_new','male',''),
                (30,'Mai','char_mai','novel_new','unknown','')",
            [],
        )?;
        db.execute(
            "INSERT INTO spans(id,chapter,start,end,role,character,manual,
                addressee_kind,addressee,addressee_manual,segment_type,speaker_id,
                emotion,pov_type,pov_character_id,pov_manual) VALUES
                (101,1,?,?,'character',10,0,'character',20,0,'dialogue','char_nora','neutral','third_person',NULL,0),
                (102,1,?,?,'narrator',NULL,0,'unknown',NULL,0,'narration','SYS_NARRATOR','','third_person',NULL,0),
                (103,1,?,?,'character',20,0,'character',30,0,'dialogue','char_oliver','neutral','third_person',NULL,0),
                (104,2,?,?,'narrator',NULL,0,'unknown',NULL,0,'narration','SYS_NARRATOR','','third_person',NULL,0)",
            params![
                start1, end1, start2, end2, start3, end3, start4, end4
            ],
        )?;
        db.execute(
            "INSERT INTO translations(span,language,generated,edited,stale) VALUES
                (101,'vi','Máy mới 1','Giữ tay 🌊',0),
                (101,'fr','Fr mới 1',NULL,0),
                (102,'vi','Máy mới 2',NULL,0),
                (102,'fr','Fr nguồn',NULL,0),
                (103,'vi','Máy mới 3',NULL,0),
                (103,'fr','Fr mới 3',NULL,0),
                (104,'vi','Máy mới 4',NULL,0)",
            [],
        )?;
        db.execute(
            "INSERT INTO translation_origins(span,language,origin) VALUES
                (101,'vi','generated'),
                (101,'fr','generated'),
                (102,'vi','generated'),
                (102,'fr','source_copy'),
                (103,'vi','generated'),
                (103,'fr','generated'),
                (104,'vi','generated')",
            [],
        )?;
        db.execute(
            "INSERT INTO audio(chapter,version,fingerprint,current) VALUES
                (1,'vi','a',1),(1,'fr','b',1),(2,'vi','c',1)",
            [],
        )?;
        db.execute(
            "INSERT INTO reading_pauses(chapter,version,unit,offset,level) VALUES
                (1,'vi',101,11,'longer'),(1,'vi',103,8,'longer')",
            [],
        )?;
        db.execute(
            "INSERT INTO chapter_povs(chapter,pov_type,pov_character_id) VALUES
                (1,'third_person',NULL),(2,'third_person',NULL)",
            [],
        )?;
    }
    Ok(db)
}

struct Base {
    _tmp: tempfile::TempDir,
    workspace: PathBuf,
    old_path: PathBuf,
    book: Book,
    staged: Connection,
}

fn base(with_edits: bool) -> Result<Base> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path().to_path_buf();
    let (old_path, book) = create_old(&workspace, with_edits)?;
    let staged_path = workspace.join("staged.db");
    let staged = make_staged(&staged_path, true)?;
    Ok(Base {
        _tmp: tmp,
        workspace,
        old_path,
        book,
        staged,
    })
}

#[test]
fn reading_edits_follow_unicode_text_and_span_identity() -> Result<()> {
    let mut b = base(false)?;
    let line = b.book.direction(&b.workspace, 1, 1, "vi")?;
    let mut draft = line.draft();
    draft.emotion = "happy".into();
    draft.interior = vec![(3, "shorter".into())];
    draft.pause = "longer".into();
    line.save(&b.workspace, draft)?;
    mutate_old(
        &b.old_path,
        "UPDATE spans SET emotion='angry' WHERE id=3;
        INSERT INTO reading_pauses VALUES(1,'original',0,4,'longer'),(1,'vi',2,5,'shorter');",
    )?;
    b.staged.execute_batch("DELETE FROM reading_pauses; UPDATE translations SET edited='Tay 🌊' WHERE span=101 AND language='vi'")?;
    let edits = b.book.direction_edits(&b.workspace, &b.staged)?;
    let tx = b.staged.transaction()?;
    tx.execute(
        "UPDATE translations SET edited='Đổi 🌊' WHERE span=101 AND language='vi'",
        [],
    )?;
    assert!(
        edits.apply(&tx).is_err(),
        "same length can mean different words"
    );
    assert!(
        !tx.prepare("SELECT 1 FROM settings WHERE name GLOB 'native_emotion:*'")?
            .exists([])?
    );
    tx.execute(
        "UPDATE translations SET edited='Tay 🌊' WHERE span=101 AND language='vi'",
        [],
    )?;
    tx.execute(
        "INSERT INTO reading_pauses VALUES(1,'vi',101,3,'longer')",
        [],
    )?;
    assert!(edits.apply(&tx).is_err());
    tx.execute("DELETE FROM reading_pauses", [])?;
    assert_eq!(edits.apply(&tx)?, 5);
    assert!(
        tx.prepare("SELECT 1 FROM spans WHERE id=101 AND emotion='happy' AND manual=0")?
            .exists([])?
    );
    assert!(
        tx.prepare("SELECT 1 FROM settings WHERE name='native_emotion:101' AND value='happy'")?
            .exists([])?
    );
    assert!(
        tx.prepare("SELECT 1 FROM spans WHERE id=103 AND emotion='neutral'")?
            .exists([])?
    );
    assert_eq!(tx.query_row("SELECT count(*) FROM reading_pauses WHERE (version,unit,offset,level) IN
         (('original',0,4,'longer'),('vi',101,3,'shorter'),('vi',101,5,'longer'),('vi',102,9,'shorter'))", [], |r| r.get::<_,i64>(0))?, 4);
    assert!(
        !tx.prepare("SELECT 1 FROM translations WHERE stale<>0")?
            .exists([])?
    );
    assert!(
        !tx.prepare("SELECT 1 FROM audio WHERE chapter=1 AND current=1")?
            .exists([])?
    );
    assert!(
        tx.prepare("SELECT 1 FROM audio WHERE chapter=2 AND current=1")?
            .exists([])?
    );
    assert!(edits.apply(&tx).is_err());
    Ok(())
}

#[test]
fn pause_transfer_is_edition_specific_and_rejects_unbound_edits() -> Result<()> {
    let mut b = base(false)?;
    mutate_old(
        &b.old_path,
        "INSERT INTO reading_pauses VALUES(1,'vi',2,5,'longer'),(1,'fr',2,8,'shorter')",
    )?;
    let edits = b.book.direction_edits(&b.workspace, &b.staged)?;
    let tx = b.staged.transaction()?;
    assert_eq!(edits.apply(&tx)?, 1);
    assert!(
        !tx.prepare("SELECT 1 FROM audio WHERE chapter=1 AND version='vi' AND current=1")?
            .exists([])?
    );
    assert!(
        tx.prepare("SELECT 1 FROM audio WHERE chapter=1 AND version='fr' AND current=1")?
            .exists([])?
    );
    tx.rollback()?;
    mutate_old(
        &b.old_path,
        "UPDATE reading_pauses SET offset=6 WHERE version='vi'",
    )?;
    assert!(b.book.direction_edits(&b.workspace, &b.staged).is_err());
    mutate_old(
        &b.old_path,
        "DELETE FROM reading_pauses; INSERT INTO settings VALUES('native_emotion:1','sad')",
    )?;
    assert!(b.book.direction_edits(&b.workspace, &b.staged).is_err());
    Ok(())
}

#[test]
fn explicit_chapter_narrator_transfers_only_after_identity_check() -> Result<()> {
    let mut b = base(false)?;
    let d = b.book.direction(&b.workspace, 2, 4, "vi")?;
    let mut draft = d.draft();
    draft.speaker = "char_nora".into();
    draft.chapter_pov = true;
    d.save(&b.workspace, draft)?;
    let edits = b.book.direction_edits(&b.workspace, &b.staged)?;
    let tx = b.staged.transaction()?;
    tx.execute("UPDATE characters SET name='Other' WHERE id=10", [])?;
    assert!(edits.apply(&tx).is_err());
    tx.execute("UPDATE characters SET name='Nora' WHERE id=10", [])?;
    assert_eq!(edits.apply(&tx)?, 1);
    assert!(tx.prepare("SELECT 1 FROM chapter_povs WHERE chapter=2 AND pov_type='first_person' AND pov_character_id='char_nora'")?.exists([])?);
    assert!(tx.prepare("SELECT 1 FROM spans WHERE id=104 AND character=10 AND speaker_id='char_nora' AND pov_manual=0")?.exists([])?);
    assert!(
        tx.prepare("SELECT 1 FROM translations WHERE span=104 AND stale=1")?
            .exists([])?
    );
    assert!(
        tx.prepare(
            "SELECT 1 FROM settings WHERE name='native_chapter_pov:2' AND value='manual-v1'"
        )?
        .exists([])?
    );
    assert!(
        !tx.prepare("SELECT 1 FROM settings WHERE name='native_chapter_pov:1'")?
            .exists([])?
    );
    assert!(edits.apply(&tx).is_err());
    Ok(())
}

#[test]
fn transfers_edits_and_rules_while_protecting_manual_text_and_old_project() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path();
    let (old_path, book) = create_old(workspace, true)?;
    let old_before = fs::read(&old_path)?;

    let early_path = workspace.join("staged-early.db");
    let early = make_staged(&early_path, false)?;
    let early_edits = book.direction_edits(workspace, &early)?;

    let staged_path = workspace.join("staged.db");
    let mut staged = make_staged(&staged_path, true)?;
    let edits = book.direction_edits(workspace, &staged)?;
    assert_eq!(early_edits, edits);
    let preferences = edits.preferences(1);
    assert_eq!(preferences.len(), 3);
    assert_eq!(preferences[0].self_term, "em");
    assert_eq!(preferences[0].end, Some(11));
    assert_eq!(preferences[1].address_term, "bạn");
    let next = edits.preferences(2);
    assert_eq!(next.len(), 2);
    assert_eq!(next[0].start, 0);
    assert_eq!(next[0].self_term, "tôi");
    assert_eq!(edits, book.direction_edits(workspace, &staged)?);

    let tx = staged.transaction()?;
    assert_eq!(edits.apply(&tx)?, 5);
    tx.commit()?;

    // Old project remains byte-for-byte unchanged.
    assert_eq!(fs::read(&old_path)?, old_before);

    // Speaker/listener overrides map canonical IDs to fresh internal IDs.
    let (role, character, speaker_id, manual, addressee_kind, addressee, addressee_manual): (
        String,
        Option<i64>,
        String,
        i64,
        String,
        Option<i64>,
        i64,
    ) = staged.query_row(
        "SELECT role,character,speaker_id,manual,addressee_kind,addressee,addressee_manual
         FROM spans WHERE id=101",
        [],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        },
    )?;
    assert_eq!(
        (role.as_str(), character, speaker_id.as_str(), manual),
        ("character", Some(20), "char_oliver", 1)
    );
    assert_eq!(
        (addressee_kind.as_str(), addressee, addressee_manual),
        ("character", Some(30), 1)
    );
    let emotion: String =
        staged.query_row("SELECT emotion FROM spans WHERE id=101", [], |r| r.get(0))?;
    assert_eq!(emotion, "neutral");

    // POV override on narration carries the full speaker/POV state.
    let (role, character, speaker_id, pov_type, pov_character, pov_manual, manual): (
        String,
        Option<i64>,
        String,
        String,
        Option<String>,
        i64,
        i64,
    ) = staged.query_row(
        "SELECT role,character,speaker_id,pov_type,pov_character_id,pov_manual,manual
         FROM spans WHERE id=102",
        [],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        },
    )?;
    assert_eq!(
        (
            role.as_str(),
            character,
            speaker_id.as_str(),
            pov_type.as_str(),
            pov_character.as_deref(),
            pov_manual,
            manual
        ),
        (
            "narrator",
            Some(20),
            "char_oliver",
            "first_person",
            Some("char_oliver"),
            1,
            0
        )
    );
    // Unedited span keeps fresh analysis assignment.
    let untouched: (String, i64, i64, i64) = staged.query_row(
        "SELECT speaker_id,manual,addressee_manual,pov_manual FROM spans WHERE id=103",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    assert_eq!(untouched, ("char_oliver".into(), 0, 0, 0));

    // Only approved rules from the target edition were inserted, with fresh IDs.
    let rule_count: i64 = staged.query_row(
        "SELECT count(*) FROM address_rules WHERE version='vi'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(rule_count, 3);
    let unapproved: i64 = staged.query_row(
        "SELECT count(*) FROM address_rules WHERE scope='default' AND target_kind='character'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(unapproved, 0);
    for condition in [
        "scope='scene' AND end_offset=11 AND self_term='em' AND address_term='anh' AND note='Đèn 🌊' AND manual=1",
        "scope='from_marker' AND end_offset IS NULL AND self_term='tôi' AND address_term='bạn'",
    ] {
        let query = format!(
            "SELECT 1 FROM address_rules WHERE version='vi' AND speaker=20 AND target_kind='character' AND target=30 AND chapter=1 AND start_offset=0 AND approved=1 AND {condition}"
        );
        assert!(staged.prepare(&query)?.exists([])?, "{condition}");
    }
    let (speaker, target_kind, target, self_term, address_term): (
        i64,
        String,
        Option<i64>,
        String,
        String,
    ) = staged.query_row(
        "SELECT speaker,target_kind,target,self_term,address_term
         FROM address_rules WHERE scope='default'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    assert_eq!(
        (
            speaker,
            target_kind.as_str(),
            target,
            self_term.as_str(),
            address_term.as_str()
        ),
        (10, "group", None, "chúng tôi", "các bạn")
    );

    // Manual wording stays intact; generated lines affected by overrides/rules
    // become stale; source copies are not treated as generated translations.
    let translation =
        |span: i64, language: &str| -> Result<(Option<String>, Option<String>, i64)> {
            Ok(staged.query_row(
                "SELECT edited,generated,stale FROM translations WHERE span=? AND language=?",
                params![span, language],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?)
        };
    let (edited, generated, stale) = translation(101, "vi")?;
    assert_eq!(
        (edited.as_deref(), generated.as_deref(), stale),
        (Some("Giữ tay 🌊"), Some("Máy mới 1"), 0)
    );
    let (edited, _, stale) = translation(101, "fr")?;
    assert_eq!((edited, stale), (None, 1));
    let (_, _, stale) = translation(102, "vi")?;
    assert_eq!(stale, 1);
    let (_, _, stale) = translation(102, "fr")?;
    assert_eq!(stale, 0, "source copy must not become stale");
    let (_, _, stale) = translation(103, "vi")?;
    assert_eq!(stale, 1, "approved address rule affects generated line");
    let (_, _, stale) = translation(103, "fr")?;
    assert_eq!(stale, 0, "address rule only affects its edition");
    let (_, _, stale) = translation(104, "vi")?;
    assert_eq!(stale, 0);

    // Rule invalidation drops stale reading pauses and invalidates old audio.
    let (pauses, stale_pause): (i64, i64) = staged.query_row(
        "SELECT (SELECT count(*) FROM reading_pauses WHERE unit=101),
                (SELECT count(*) FROM reading_pauses WHERE unit=103)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!((pauses, stale_pause), (1, 0));
    let (vi_audio, fr_audio, chapter2_audio): (i64, i64, i64) = staged.query_row(
        "SELECT (SELECT current FROM audio WHERE chapter=1 AND version='vi'),
                (SELECT current FROM audio WHERE chapter=1 AND version='fr'),
                (SELECT current FROM audio WHERE chapter=2 AND version='vi')",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!((vi_audio, fr_audio, chapter2_audio), (0, 0, 1));
    assert!(!staged.prepare("PRAGMA foreign_key_check")?.exists([])?);
    Ok(())
}

#[test]
fn rejects_wrong_source_edition_and_schema() -> Result<()> {
    {
        let b = base(true)?;
        b.staged
            .execute_batch("UPDATE settings SET value='fr' WHERE name='target_language'")?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Different translation edition"));
    }
    {
        let b = base(true)?;
        b.staged
            .execute_batch("UPDATE settings SET value='fr' WHERE name='source_language'")?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Different translation edition"));
    }
    {
        let b = base(true)?;
        b.staged.execute_batch(
            "UPDATE volumes SET source_sha256='cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc'",
        )?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Different source file"));
    }
    {
        let b = base(true)?;
        b.staged
            .execute_batch("UPDATE volumes SET title='Another volume'")?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Different volume"));
    }
    {
        let b = base(true)?;
        b.staged
            .execute_batch("UPDATE chapters SET text='Changed text' WHERE id=1")?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Chapter source"));
    }
    {
        let b = base(true)?;
        b.staged
            .execute_batch("UPDATE chapters SET included=0 WHERE id=2")?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Chapter source"));
    }
    {
        let b = base(true)?;
        b.staged
            .execute_batch("INSERT INTO chapters(id,volume_id,run_number,title,text,included) VALUES(3,1,1,'Three','Extra.',1)")?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Chapter source"));
    }
    {
        let b = base(true)?;
        b.staged.execute_batch("PRAGMA user_version=13")?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Unsupported project schema"));
    }
    {
        let b = base(true)?;
        mutate_old(
            &b.old_path,
            "UPDATE settings SET value='short' WHERE name='native_production'",
        )?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Invalid production"));
    }
    {
        let b = base(true)?;
        mutate_old(
            &b.old_path,
            "INSERT OR REPLACE INTO settings(name,value) VALUES('native_demo','lighthouse-v1')",
        )?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Project version changed"));
    }
    // The old workspace scope must be the direct Books child.
    {
        let b = base(true)?;
        let error = b
            .book
            .direction_edits(&b.workspace.join("Books"), &b.staged)
            .unwrap_err();
        assert!(format!("{error:#}").contains("Read-only library"));
    }
    Ok(())
}

#[test]
fn rejects_ambiguous_or_different_identities_and_changed_boundaries() -> Result<()> {
    // Staged rename is rejected during the second read.
    {
        let b = base(true)?;
        b.staged
            .execute_batch("UPDATE characters SET name='Oliver X' WHERE public_id='char_oliver'")?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Character identity changed"));
    }
    // Staged missing character is rejected by apply even if captured earlier.
    {
        let b = base(true)?;
        let edits = b.book.direction_edits(&b.workspace, &b.staged)?;
        b.staged.execute_batch(
            "PRAGMA foreign_keys=OFF; DELETE FROM characters WHERE public_id='char_oliver';",
        )?;
        let tx = b.staged.unchecked_transaction()?;
        let error = edits.apply(&tx).unwrap_err();
        assert!(format!("{error:#}").contains("Character identity changed"));
    }
    // Duplicate canonical name is ambiguous.
    {
        let b = base(true)?;
        let edits = b.book.direction_edits(&b.workspace, &b.staged)?;
        b.staged.execute_batch(
            "INSERT INTO characters(id,name,public_id,novel_id,gender,traits)
             VALUES(40,'Oliver','char_other','novel_new','unknown','')",
        )?;
        let tx = b.staged.unchecked_transaction()?;
        let error = edits.apply(&tx).unwrap_err();
        assert!(format!("{error:#}").contains("Ambiguous character identity"));
    }
    // Old span speaker_id/internal ID disagreement is rejected.
    {
        let b = base(true)?;
        mutate_old(
            &b.old_path,
            "UPDATE spans SET speaker_id='char_nora' WHERE id=1",
        )?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Character identity changed"));
    }
    // Invalid old Unicode offset is rejected.
    {
        let b = base(true)?;
        mutate_old(&b.old_path, "UPDATE spans SET end=999 WHERE id=1")?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Invalid passage boundaries"));
    }
    // Staged re-segmentation rejects apply without partial changes.
    {
        let b = base(true)?;
        let edits = b.book.direction_edits(&b.workspace, &b.staged)?;
        b.staged
            .execute_batch("UPDATE spans SET end=13 WHERE id=102")?;
        let tx = b.staged.unchecked_transaction()?;
        let error = edits.apply(&tx).unwrap_err();
        assert!(format!("{error:#}").contains("Passage boundaries changed"));
        let manual: i64 =
            tx.query_row("SELECT manual FROM spans WHERE id=101", [], |r| r.get(0))?;
        assert_eq!(manual, 0, "failed apply must not partially modify spans");
        drop(tx);
    }
    // Different passage kind is dangerous.
    {
        let b = base(true)?;
        let edits = b.book.direction_edits(&b.workspace, &b.staged)?;
        b.staged
            .execute_batch("UPDATE spans SET segment_type='narration' WHERE id=101")?;
        let tx = b.staged.unchecked_transaction()?;
        let error = edits.apply(&tx).unwrap_err();
        assert!(format!("{error:#}").contains("Passage type changed"));
    }
    // Address rule boundary must still align with staged spans.
    {
        let b = base(true)?;
        mutate_old(
            &b.old_path,
            "INSERT INTO address_rules(version,speaker,target_kind,target,scope,
                chapter,start_offset,end_offset,self_term,address_term,note,manual,approved)
             VALUES('vi',2,'character',3,'scene',1,22,30,'ta','ngươi','',1,1);",
        )?;
        let edits = b.book.direction_edits(&b.workspace, &b.staged)?;
        b.staged
            .execute_batch("UPDATE spans SET end=29 WHERE id=103")?;
        let tx = b.staged.unchecked_transaction()?;
        let error = edits.apply(&tx).unwrap_err();
        assert!(format!("{error:#}").contains("Address rule boundary changed"));
    }
    // Invalid old address rule target/offset is rejected.
    {
        let b = base(true)?;
        mutate_old(
            &b.old_path,
            "UPDATE address_rules SET target=99 WHERE scope='scene'",
        )?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Unknown character"));
    }
    {
        let b = base(true)?;
        mutate_old(
            &b.old_path,
            "UPDATE address_rules SET end_offset=999 WHERE scope='scene'",
        )?;
        let error = b.book.direction_edits(&b.workspace, &b.staged).unwrap_err();
        assert!(format!("{error:#}").contains("Invalid address rule boundary"));
    }
    // Existing staged rule in the same slot is a conflict.
    {
        let b = base(true)?;
        let edits = b.book.direction_edits(&b.workspace, &b.staged)?;
        b.staged.execute_batch(
            "INSERT INTO address_rules(version,speaker,target_kind,target,scope,
                chapter,start_offset,end_offset,self_term,address_term,note,manual,approved)
             VALUES('vi',20,'character',30,'scene',1,0,11,'other','other','',1,1);",
        )?;
        let tx = b.staged.unchecked_transaction()?;
        let error = edits.apply(&tx).unwrap_err();
        assert!(format!("{error:#}").contains("Address rule conflict"));
    }
    // Staged binding tampering after capture is rejected by apply.
    {
        let b = base(true)?;
        let edits = b.book.direction_edits(&b.workspace, &b.staged)?;
        b.staged.execute_batch(
            "UPDATE chapters SET text='Hi 🌊 there. I waited. We left?' WHERE id=1",
        )?;
        let tx = b.staged.unchecked_transaction()?;
        let error = edits.apply(&tx).unwrap_err();
        assert!(format!("{error:#}").contains("Chapter source"));
    }
    Ok(())
}

#[test]
fn long_terms_can_be_kept_locally_but_must_not_enter_translation() -> Result<()> {
    let b = base(true)?;
    for count in [80, 81] {
        Connection::open(&b.old_path)?.execute(
            "UPDATE address_rules SET self_term=? WHERE scope='scene'",
            ["🌊".repeat(count)],
        )?;
        let snapshot = b.book.direction_edits(&b.workspace, &b.staged)?;
        assert_eq!(snapshot.validate_for_translation().is_ok(), count == 80);
    }
    Ok(())
}

#[test]
fn one_manual_role_must_not_collide_with_the_new_automatic_role() -> Result<()> {
    for (manual, inferred) in [
        (
            "UPDATE spans SET manual=1 WHERE id=1",
            "UPDATE spans SET addressee=10 WHERE id=101",
        ),
        (
            "UPDATE spans SET addressee_manual=1 WHERE id=1",
            "UPDATE spans SET character=20,speaker_id='char_oliver' WHERE id=101",
        ),
    ] {
        let b = base(false)?;
        mutate_old(&b.old_path, manual)?;
        let edits = b.book.direction_edits(&b.workspace, &b.staged)?;
        b.staged.execute_batch(inferred)?;
        let tx = b.staged.unchecked_transaction()?;
        let err = edits.apply(&tx).unwrap_err();
        assert!(
            err.to_string().contains("speaker and listener conflict"),
            "{err:#}"
        );
        assert!(
            !tx.prepare("SELECT 1 FROM spans WHERE manual OR addressee_manual")?
                .exists([])?
        );
    }
    Ok(())
}

#[test]
fn empty_or_unapproved_only_edits_apply_zero_without_changes() -> Result<()> {
    let b = base(false)?;
    // An unapproved rule must be ignored.
    mutate_old(
        &b.old_path,
        "INSERT INTO address_rules(version,speaker,target_kind,target,scope,
            chapter,start_offset,end_offset,self_term,address_term,note,manual,approved)
         VALUES('vi',2,'character',3,'default',NULL,NULL,NULL,'em','anh','',1,0);",
    )?;
    let edits = b.book.direction_edits(&b.workspace, &b.staged)?;
    assert_eq!(edits, b.book.direction_edits(&b.workspace, &b.staged)?);
    let tx = b.staged.unchecked_transaction()?;
    assert_eq!(edits.apply(&tx)?, 0);
    tx.commit()?;
    let rules: i64 = b
        .staged
        .query_row("SELECT count(*) FROM address_rules", [], |r| r.get(0))?;
    assert_eq!(rules, 0);
    let flagged: i64 = b.staged.query_row(
        "SELECT count(*) FROM spans WHERE manual<>0 OR addressee_manual<>0 OR pov_manual<>0",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(flagged, 0);
    let stale: i64 = b.staged.query_row(
        "SELECT count(*) FROM translations WHERE stale<>0",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(stale, 0);
    Ok(())
}

#[test]
fn first_read_works_before_analysis_and_second_read_tracks_old_changes() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let workspace = tmp.path();
    let (old_path, book) = create_old(workspace, true)?;
    let before = fs::read(&old_path)?;
    let early = make_staged(&workspace.join("early.db"), false)?;
    let first = book.direction_edits(workspace, &early)?;
    let analyzed = make_staged(&workspace.join("analyzed.db"), true)?;
    let second = book.direction_edits(workspace, &analyzed)?;
    assert_eq!(first, second);
    assert_eq!(before, fs::read(&old_path)?);
    // A late old-project edit changes the second capture.
    mutate_old(
        &old_path,
        "UPDATE address_rules SET approved=0 WHERE scope='default' AND target_kind='group'",
    )?;
    let changed = book.direction_edits(workspace, &analyzed)?;
    assert_ne!(first, changed);
    Ok(())
}
