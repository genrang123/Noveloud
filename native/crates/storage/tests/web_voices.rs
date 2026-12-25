use anyhow::Result;
use reader_storage::{Book, library};
use rusqlite::Connection;
use std::{fs, path::PathBuf};
use tempfile::TempDir;

fn migrated(sql: &str) -> Result<(TempDir, Book, PathBuf)> {
    let workspace = tempfile::tempdir()?;
    let copy = workspace.path().join("Migrations/000000000000000000000001");
    let books = copy.join("Books");
    let project = books.join("Test");
    fs::create_dir_all(&project)?;
    fs::write(
        copy.join("migration.json"),
        r#"{"schema":1,"library":"000000000000000000000001"}"#,
    )?;
    let path = project.join("project.db");
    let db = Connection::open(&path)?;
    db.execute_batch(include_str!("../../importer/src/project-v12.sql"))?;
    db.execute_batch(
        "INSERT INTO settings VALUES ('native_workspace','web-copy-v1'),('novel_id','test');",
    )?;
    db.execute_batch(sql)?;
    drop(db);
    let book = library(&books)?.books.pop().unwrap();
    Ok((workspace, book, path))
}

#[test]
fn ordered_roles_keep_legacy_names_ids_and_system_voices_distinct() -> Result<()> {
    let (ws, book, path) = migrated(
        "INSERT INTO characters(id,name,public_id) VALUES
            (1,'Ana','a'),(2,'ana','b'),(3,'Ana','c'),(4,'Other','d');
         INSERT INTO settings VALUES ('native_cast_role:1','  Renamed  '),
            ('native_cast_role:3','renamed'),('native_cast_role:4',x'80');
         INSERT INTO voices VALUES
            ('e','vi','narrator','','A',1),('e','vi','character:+01','','B',0),
            ('e','vi','ana','','C',1),('e','vi','crowd','','D',1),
            ('e','vi','extra_male','','E',0),('e','vi','extra_female','','F',1),
            ('e','vi','unknown','','G',0),('other','vi','missing','','H',1),
            ('e','en','missing','','I',0);",
    )?;
    let expected = [
        ("ana", "C", true),
        ("Renamed", "B", false),
        ("SYS_CROWD", "D", true),
        ("SYS_EXTRA_FEMALE", "F", true),
        ("SYS_EXTRA_MALE", "E", false),
        ("", "A", true),
        ("SYS_UNKNOWN", "G", false),
    ];
    assert_eq!(
        book.web_voices(ws.path(), "vi", "e")?,
        expected.map(|(name, voice, lock)| (name.into(), voice.into(), lock))
    );
    Connection::open(&path)?
        .execute_batch("UPDATE settings SET value='Renamed ' WHERE name='native_cast_role:3';")?;
    assert_eq!(
        book.web_voices(ws.path(), "vi", "e")
            .unwrap_err()
            .to_string(),
        "Ambiguous voice role"
    );
    Ok(())
}

#[test]
fn voice_lookup_preserves_validation_and_sqlite_trim() -> Result<()> {
    let (ws, book, path) = migrated(
        "INSERT INTO characters(id,name,public_id) VALUES (1,'Ana','a'),(2,'Ana','b'),(3,'Jo','c');
         INSERT INTO settings VALUES ('native_cast_role:2','Two');",
    )?;
    for (role, label, voice, error) in [
        ("Ana", "One", "V", "Ambiguous voice role"),
        ("ana", "One", "V", "Missing voice role"),
        ("character:4", "One", "V", "Missing voice role"),
        ("character:1", "  ", "V", "Ambiguous voice role"),
        ("character:1", "SYS_X", "V", "Ambiguous voice role"),
        ("character:1", "\tOne", "V", "Ambiguous voice role"),
        ("character:1", "A=B", "V", "Invalid saved cast"),
        ("character:1", "A\nB", "V", "Invalid saved cast"),
        ("character:1", "One", " V", "Invalid saved cast"),
    ] {
        let db = Connection::open(&path)?;
        db.execute(
            "REPLACE INTO settings VALUES('native_cast_role:1',?)",
            [label],
        )?;
        db.execute("DELETE FROM voices", [])?;
        db.execute(
            "INSERT INTO voices VALUES('e','vi',?,'',?,1)",
            [role, voice],
        )?;
        drop(db);
        assert_eq!(
            book.web_voices(ws.path(), "vi", "e")
                .unwrap_err()
                .to_string(),
            error,
            "{role} {label:?} {voice:?}"
        );
    }
    Connection::open(&path)?.execute_batch(
        "UPDATE settings SET value=char(9)||'Jo' WHERE name='native_cast_role:1';
         UPDATE voices SET voice='V';",
    )?;
    // Rust trims the tab on the assigned label. Only the unassigned Jo matches SQL trim.
    assert_eq!(
        book.web_voices(ws.path(), "vi", "e")?,
        [("Jo".into(), "V".into(), true)]
    );
    Connection::open(&path)?.execute_batch("INSERT INTO voices VALUES('e','vi','Jo','','W',0);")?;
    assert_eq!(
        book.web_voices(ws.path(), "vi", "e")
            .unwrap_err()
            .to_string(),
        "Invalid saved cast"
    );
    Ok(())
}

#[test]
fn role_errors_follow_database_order_and_invalid_ids_never_fall_back_to_names() -> Result<()> {
    let (ws, book, path) = migrated(
        "INSERT INTO characters(id,name,public_id) VALUES (1,'character:bad','a');
         INSERT INTO voices VALUES ('e','vi','character:bad','','V',1),('e','vi','Absent','','W',1);",
    )?;
    let error = || book.web_voices(ws.path(), "vi", "e").unwrap_err();
    assert_eq!(error().to_string(), "Missing voice role");
    Connection::open(&path)?.execute_batch("DELETE FROM voices WHERE role='Absent';")?;
    assert!(error().is::<std::num::ParseIntError>());
    Connection::open(&path)?.execute_batch(
        "UPDATE voices SET role='character:1';
         INSERT INTO settings VALUES ('native_cast_role:1',x'80');",
    )?;
    assert!(error().is::<rusqlite::Error>());
    Ok(())
}

#[test]
fn empty_and_system_casts_do_not_query_character_labels() -> Result<()> {
    let (ws, book, _) = migrated(
        "ALTER TABLE characters RENAME COLUMN name TO unused;
         INSERT INTO voices VALUES ('e','vi','narrator','','A',0);",
    )?;
    assert!(book.web_voices(ws.path(), "vi", "none")?.is_empty());
    assert_eq!(
        book.web_voices(ws.path(), "vi", "e")?,
        [(String::new(), "A".into(), false)]
    );
    Ok(())
}
