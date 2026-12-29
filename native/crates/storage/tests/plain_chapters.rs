use anyhow::Result;
use reader_storage::{editing, open_project};
use rusqlite::Connection;
use std::{fs, sync::mpsc};

fn project() -> Result<(tempfile::TempDir, Connection)> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path().join("Books/book");
    fs::create_dir_all(&root)?;
    fs::write(root.join(".project.lock"), b"")?;
    let db = Connection::open(root.join("project.db"))?;
    db.execute_batch(include_str!("../../importer/src/project-v12.sql"))?;
    db.execute_batch(
        "INSERT INTO volumes(id,title) VALUES(1,'Book');
         INSERT INTO settings VALUES('native_workspace','analysis-v1'),('novel_id','test'),
            ('source_language','en'),('target_language','vi')",
    )?;
    Ok((workspace, db))
}

#[test]
fn plain_rows_preserve_scalar_boundaries_and_trailing_whitespace() -> Result<()> {
    let (dir, db) = project()?;
    let cases: &[(String, &[usize])] = &[
        (String::new(), &[]),
        ("\u{3000}\n ".into(), &[3]),
        ("ế".repeat(799) + " ", &[800]),
        ("🦊".repeat(700) + "\n" + &"界".repeat(99), &[800]),
        // The 120-scalar search includes position 681, but excludes 680.
        ("界".repeat(679) + " " + &"x".repeat(121), &[800, 1]),
        (
            "界".repeat(680) + "\u{3000}" + &"x".repeat(120),
            &[681, 120],
        ),
        ("x".repeat(796) + " \r\n\u{200b}x", &[799, 2]),
        (
            "🙂".repeat(799) + "e\u{301}" + &"é".repeat(800),
            &[800, 800, 1],
        ),
    ];
    for (text, _) in cases {
        db.execute(
            "INSERT INTO chapters(title,text,included) VALUES('x',?,1)",
            [text],
        )?;
    }
    drop(db);
    let book = open_project(&dir.path().join("Books/book"))?;
    let batch = book.read_batch(
        0,
        "original",
        || false,
        |chapter, rows| {
            let (text, sizes) = &cases[chapter.id as usize - 1];
            assert!(
                rows.iter()
                    .map(|r| r.source.chars().count())
                    .eq(sizes.iter().copied())
            );
            assert_eq!(
                rows.iter().map(|r| r.source.as_str()).collect::<String>(),
                *text
            );
            assert!(rows.iter().all(|r| r.id.is_none()
                && r.edit.is_none()
                && r.translation.is_none()
                && r.pauses.is_empty()
                && !r.edited
                && !r.stale));
        },
    )?;
    assert_eq!(batch.len(), cases.len());
    Ok(())
}

#[test]
fn plain_gaps_keep_span_ids_edits_and_pause_offsets() -> Result<()> {
    let (dir, db) = project()?;
    let text = "界".repeat(801) + "e\u{301}🦊" + &"ệ".repeat(802) + " \u{3000}" + &"🍀".repeat(801);
    db.execute(
        "INSERT INTO chapters(title,text,included) VALUES('x',?,1)",
        [&text],
    )?;
    db.execute_batch(
        "INSERT INTO spans(id,chapter,start,end,role) VALUES
            (41,1,801,804,'narrator'),(59,1,1606,1608,'crowd');
         INSERT INTO translations(span,language,generated) VALUES(41,'vi','Lời');
         INSERT INTO reading_pauses VALUES(1,'original',800,1,'shorter'),
            (1,'original',801,3,'longer'),(1,'vi',41,1,'shorter')",
    )?;
    drop(db);
    let root = dir.path().join("Books/book");
    let book = open_project(&root)?;
    let (original, _) = book.read_parts(1, "original")?;
    let (translated, _) = book.read_parts(1, "vi")?;
    for rows in [&original, &translated] {
        assert_eq!(
            rows.iter().map(|r| r.source.as_str()).collect::<String>(),
            text
        );
        assert!(rows.iter().map(|r| r.id).eq([
            None,
            None,
            Some(41),
            None,
            None,
            Some(59),
            None,
            None
        ]));
        assert_eq!(rows[2].source, "e\u{301}🦊");
        assert_eq!(rows[5].source, " \u{3000}");
        assert!(rows[5].edit.is_none());
    }
    assert!(original.iter().all(|r| r.edit.is_none()));
    assert_eq!(original[2].pauses, [(3, "longer".into())]);
    assert_eq!(translated[2].pauses, [(1, "shorter".into())]);
    assert_eq!(translated[2].translation.as_deref(), Some("Lời"));

    let writer = editing::Demo::native_writer(dir.path(), &book, "vi")?;
    let validate = || {
        let (tx, rx) = mpsc::channel();
        writer.submit(
            translated[2].edit.clone().unwrap(),
            editing::Change::Generated,
            move |result| tx.send(result).unwrap(),
        );
        rx.recv().unwrap()
    };
    assert!(validate()?.is_none());
    Connection::open(root.join("project.db"))?
        .execute("UPDATE chapters SET text=replace(text,'🦊','🐯')", [])?;
    assert_eq!(validate().unwrap_err().to_string(), "Sentence changed");
    Ok(())
}

#[test]
fn invalid_ranges_and_plain_chapter_pauses_still_fail() -> Result<()> {
    let (dir, db) = project()?;
    db.execute_batch(
        "INSERT INTO chapters(title,text,included) VALUES
            ('Past end','🦊界',1),('Overlap','ếab',1),('Plain','text',1);
         INSERT INTO spans(chapter,start,end,role) VALUES
            (1,0,3,'narrator'),(2,0,2,'narrator'),(2,1,3,'narrator');
         INSERT INTO reading_pauses VALUES(3,'original',0,-1,'shorter')",
    )?;
    drop(db);
    let book = open_project(&dir.path().join("Books/book"))?;
    for id in [1, 2] {
        let error = book.read_parts(id, "original").err().unwrap();
        assert_eq!(error.to_string(), "Invalid span range");
    }
    assert!(book.read_parts(3, "original").is_err());
    Ok(())
}
