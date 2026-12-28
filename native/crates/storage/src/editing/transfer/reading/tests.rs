use super::*;
use rusqlite::{Error, types::Type};

#[test]
fn pauses_require_a_matching_span_in_an_included_active_chapter() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(include_str!("../../../../../importer/src/project-v12.sql"))?;
    db.execute_batch(
        "INSERT INTO volumes(id,title) VALUES (1,'Book');
         INSERT INTO volume_runs(volume_id,number,active) VALUES (1,2,0);
         INSERT INTO chapters(id,title,text,included,run_number) VALUES
            (1,'Included','a🌊bc',1,1), (2,'Excluded','abcd',0,1), (3,'Inactive','abcd',1,2);
         INSERT INTO spans(id,chapter,start,end,role)
            SELECT id*10,id,1,4,'narrator' FROM chapters;
         INSERT INTO translations(span,language,generated) SELECT id,'en','abc' FROM spans;
         INSERT INTO reading_pauses VALUES (1,'fr',999,1,'shorter');",
    )?;
    assert!(ReadingEdits::read(&db, "en")?.is_empty());

    db.execute_batch(
        "INSERT INTO reading_pauses VALUES (1,'original',1,3,'longer'), (1,'en',10,2,'shorter');",
    )?;
    let edits = ReadingEdits::read(&db, "en")?;
    assert_eq!(edits.pauses.len(), 2);
    assert_eq!(edits.pauses[0].wording, Some(hash_text("abc")));
    assert!(edits.pauses[1].original);
    assert_eq!(edits.pauses[1].passage, edits.pauses[0].passage);

    // Both excluded and inactive chapters have otherwise valid spans and translations.
    for (chapter, version, unit) in [
        (2, "original", 1),
        (2, "en", 20),
        (3, "original", 1),
        (3, "en", 30),
        (1, "en", 20),
        (1, "original", 10),
    ] {
        db.execute("DELETE FROM reading_pauses", [])?;
        db.execute(
            "INSERT INTO reading_pauses VALUES (?,?,?,1,'shorter')",
            params![chapter, version, unit],
        )?;
        let error = ReadingEdits::read(&db, "en").unwrap_err();
        assert_eq!(
            error.downcast::<Error>()?,
            Error::InvalidColumnType(0, "chapter".into(), Type::Null),
            "chapter {chapter}, {version} unit {unit}"
        );
    }
    Ok(())
}
