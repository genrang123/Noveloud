use anyhow::Result;
use reader_storage::{Row, open_project};
use rusqlite::Connection;
use std::path::Path;

fn project(root: &Path) -> Result<Connection> {
    let book = root.join("book");
    std::fs::create_dir(&book)?;
    let db = Connection::open(book.join("project.db"))?;
    db.execute_batch(include_str!("../../importer/src/project-v12.sql"))?;
    db.execute_batch(
        "PRAGMA foreign_keys=ON;
         INSERT INTO settings VALUES('native_workspace','analysis-v1'),
            ('target_language','vi'),('source_language','en');
         INSERT INTO volumes(id,title) VALUES(1,'Book')",
    )?;
    Ok(db)
}

#[test]
fn native_gendered_extras_keep_their_cast_keys_without_a_character() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = project(dir.path())?;
    db.execute_batch(
        "INSERT INTO chapters(title,text,included) VALUES('One','abcd',1);
         INSERT INTO spans(chapter,start,end,role,segment_type,speaker_id) VALUES
           (1,0,1,'extra_female','dialogue','SYS_EXTRA_FEMALE'),
           (1,1,2,'extra_male','dialogue','SYS_EXTRA_MALE'),
           (1,2,3,'crowd','dialogue','SYS_CROWD'),
           (1,3,4,'narrator','narration','SYS_NARRATOR');
         INSERT INTO translations(span,language,generated) SELECT id,'vi','text' FROM spans;",
    )?;
    drop(db);
    let book = open_project(&dir.path().join("book"))?;
    let mut keys = book.native_extras(&[&book.chapters[0]])?;
    keys.sort();
    assert_eq!(keys, ["SYS_EXTRA_FEMALE", "SYS_EXTRA_MALE"]);
    assert!(book.native_extras(&[])?.is_empty());
    for language in ["original", "vi"] {
        let rows = book.read_parts(1, language)?.0;
        assert_eq!(
            rows.iter().map(Row::voice_role).collect::<Vec<_>>(),
            ["SYS_EXTRA_FEMALE", "SYS_EXTRA_MALE", "", ""]
        );
        assert!(rows.iter().all(|r| r.speaker.is_empty()));
        let batch = book.read_batch(
            0,
            language,
            || false,
            |_, rows| {
                rows.iter()
                    .map(|r| r.voice_role().to_owned())
                    .collect::<Vec<_>>()
            },
        )?;
        assert_eq!(batch[0].0, ["SYS_EXTRA_FEMALE", "SYS_EXTRA_MALE", "", ""]);
    }
    Ok(())
}

#[test]
fn batch_yields_after_large_edits_and_dense_spans_without_splitting_chapters() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = project(dir.path())?;
    db.execute_batch(
        "INSERT INTO chapters(title,text,included) VALUES
            ('One','a',1),('Two','b',1),('Dense',printf('%04096d',0),1),('Last','end',1);
         INSERT INTO spans(chapter,start,end,role) VALUES(1,0,1,'narrator'),(2,0,1,'narrator');
         WITH RECURSIVE offsets(n) AS (VALUES(0) UNION ALL SELECT n+1 FROM offsets WHERE n<4095)
         INSERT INTO spans(chapter,start,end,role) SELECT 3,n,n+1,'narrator' FROM offsets",
    )?;
    db.execute(
        "INSERT INTO translations(span,language,edited) SELECT id,'vi',? FROM spans WHERE chapter<=2",
        ["ế".repeat(175_000)],
    )?;
    drop(db);
    let book = open_project(&dir.path().join("book"))?;
    let read = |start| -> Result<Vec<_>> {
        let batch = book.read_batch(start, "vi", || false, |ch, rows| (ch.id, rows.len()))?;
        let mut text = Vec::new();
        book.read_rows_batch(
            start,
            "vi",
            || false,
            |ch, rows| text.push((ch.id, rows.len())),
        )?;
        let summaries: Vec<_> = batch.into_iter().map(|(summary, _)| summary).collect();
        assert_eq!(text, summaries);
        Ok(text)
    };
    assert_eq!(read(0)?, [(1, 1), (2, 1)]);
    assert_eq!(read(2)?, [(3, 4096)]);
    assert_eq!(read(3)?, [(4, 1)]);
    Ok(())
}

#[test]
fn cancellation_inside_a_chapter_releases_the_guard_before_summarizing() -> Result<()> {
    use std::cell::Cell;
    let dir = tempfile::tempdir()?;
    let db = project(dir.path())?;
    db.execute_batch(
        "INSERT INTO chapters(title,text,included) VALUES('Dense',printf('%01024d',0),1);
         WITH RECURSIVE offsets(n) AS (VALUES(0) UNION ALL SELECT n+1 FROM offsets WHERE n<1023)
         INSERT INTO spans(chapter,start,end,role) SELECT 1,n,n+1,'narrator' FROM offsets",
    )?;
    drop(db);
    let project = dir.path().join("book");
    let book = open_project(&project)?;
    let checks = Cell::new(0);
    let cancelled = || {
        checks.set(checks.get() + 1);
        checks.get() >= 4
    };
    let result = book.read_batch(0, "original", cancelled, |_, _| {
        panic!("a cancelled chapter reached the summary")
    });
    assert_eq!(result.err().unwrap().to_string(), "Cancelled");
    checks.set(0);
    let result = book.read_rows_batch(0, "original", cancelled, |_, _| {
        panic!("a cancelled chapter reached the text callback")
    });
    assert_eq!(result.unwrap_err().to_string(), "Cancelled");
    Connection::open(project.join("project.db"))?
        .execute_batch("UPDATE chapters SET title='New'")?;
    assert_eq!(book.read_parts(1, "original")?.0.len(), 1024);
    Ok(())
}

#[test]
fn cancellation_interrupts_plain_text_splitting_before_the_summary() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = project(dir.path())?;
    db.execute(
        "INSERT INTO chapters(title,text,included) VALUES('Plain',?,1)",
        ["ế".repeat(80_000)],
    )?;
    drop(db);
    let project = dir.path().join("book");
    let book = open_project(&project)?;
    let checks = std::cell::Cell::new(0);
    let result = book.read_batch(
        0,
        "original",
        || {
            checks.set(checks.get() + 1);
            checks.get() >= 8
        },
        |_, _| panic!("a cancelled chapter reached the summary"),
    );
    assert_eq!(result.err().unwrap().to_string(), "Cancelled");
    Connection::open(project.join("project.db"))?
        .execute_batch("UPDATE chapters SET title='New'")?;
    assert_eq!(book.read_parts(1, "original")?.0.len(), 100);
    Ok(())
}

#[test]
fn cancellation_during_the_last_summary_discards_the_batch() -> Result<()> {
    let dir = tempfile::tempdir()?;
    project(dir.path())?
        .execute_batch("INSERT INTO chapters(title,text,included) VALUES('Only','First',1)")?;
    let project = dir.path().join("book");
    let book = open_project(&project)?;
    let path = project.join("project.db");
    let cancelled = std::cell::Cell::new(false);
    let result = book.read_batch(
        0,
        "original",
        || {
            #[cfg(windows)]
            if cancelled.get() {
                std::fs::File::options()
                    .write(true)
                    .open(&path)
                    .expect("final cancellation check still holds the read guard");
            }
            cancelled.get()
        },
        |_, _| cancelled.set(true),
    );
    assert!(cancelled.get());
    assert_eq!(result.err().unwrap().to_string(), "Cancelled");
    Connection::open(path)?.execute_batch("UPDATE chapters SET text='Second'")?;
    assert_eq!(book.read_parts(1, "original")?.0[0].source, "Second");
    Ok(())
}

#[test]
fn next_batch_reopens_the_project_and_matches_individual_reads_after_edits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = project(dir.path())?;
    db.execute_batch(
        "WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<131)
         INSERT INTO chapters(id,title,text,included) SELECT n,n,'Chào',n!=129 FROM ids;
         INSERT INTO spans(id,chapter,start,end,role) VALUES(1,130,0,4,'narrator');
         INSERT INTO translations(span,language,generated) VALUES(1,'vi','Old')",
    )?;
    drop(db);
    let book = open_project(&dir.path().join("book"))?;
    let path = dir.path().join("book/project.db");
    let batch = book.read_batch(0, "vi", || false, |ch, _| ch.id)?;
    assert!(batch.iter().map(|(id, _)| *id).eq(1..=128));
    // A writer must be able to commit while we still own the batch summaries.
    Connection::open(&path)?.execute_batch(
        "UPDATE translations SET edited='New',stale=1;
         INSERT INTO reading_pauses VALUES(130,'vi',1,2,'longer');
         INSERT INTO audio VALUES(130,'vi','old',1)",
    )?;
    let summary = |rows: &[Row]| {
        let row = &rows[0];
        (row.translation.clone(), row.stale, row.pauses.clone())
    };
    let (rows, audio) = book.read_parts(130, "vi")?;
    assert_eq!(
        summary(&rows),
        (Some("New".into()), true, vec![(2, "longer".into())])
    );
    assert!(audio.verify(|| false).is_err());
    assert_eq!(summary(&book.read_rows(130, "vi")?), summary(&rows));
    let mut text = Vec::new();
    book.read_rows_batch(
        batch.len(),
        "vi",
        || false,
        |ch, rows| text.push((ch.id, summary(rows))),
    )?;
    assert_eq!(text, [(130, summary(&rows)), (131, (None, false, vec![]))]);
    let next = book.read_batch(
        batch.len(),
        "vi",
        || false,
        |ch, rows| (ch.id, summary(rows)),
    )?;
    assert_eq!(next.len(), 1);
    let start = batch.len() + next.len();
    let (entry, pending) = next.into_iter().next().unwrap();
    assert_eq!(entry, (130, summary(&rows)));
    assert!(pending.verify(|| false).is_err());
    assert_eq!(
        book.read_batch(start, "vi", || false, |ch, _| ch.id)?[0].0,
        131
    );
    Connection::open(&path)?.execute_batch("UPDATE chapters SET included=0 WHERE id=130")?;
    assert!(book.read_parts(130, "vi").is_err());
    assert!(book.read_rows(130, "vi").is_err());
    assert!(
        book.read_rows_batch(batch.len(), "vi", || false, |_, _| ())
            .is_err()
    );
    assert!(
        book.read_batch(batch.len(), "vi", || false, |_, _| ())
            .is_err()
    );
    Ok(())
}
