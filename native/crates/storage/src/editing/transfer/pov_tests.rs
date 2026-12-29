use super::CHAPTER_POV_MARKERS;
use rusqlite::{Connection, Result, StatementStatus};

fn project() -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(include_str!("../../../../importer/src/project-v12.sql"))?;
    db.execute_batch(
        "INSERT INTO volumes(id,title) VALUES (1,'Book');
         WITH RECURSIVE ids(id) AS (VALUES (1) UNION ALL SELECT id+1 FROM ids WHERE id<64)
         INSERT INTO chapters(id,title,text,included) SELECT id,'Chapter','Text',1 FROM ids;
         INSERT INTO chapter_povs(chapter,pov_type) SELECT id,'third_person' FROM chapters;",
    )?;
    Ok(db)
}

#[test]
fn keeps_unmatched_markers_even_beside_their_canonical_key() -> Result<()> {
    let db = project()?;
    let cases = [
        ("1", Some(1)),
        ("01", None),
        ("+1", None),
        ("1x", None),
        ("1.0", None),
        ("1\0x", None),
        ("", None),
        ("65", None),
        ("12", Some(12)),
    ];
    for (suffix, _) in cases {
        db.execute(
            "INSERT INTO settings VALUES ('native_chapter_pov:'||?1,?1)",
            [suffix],
        )?;
    }
    // Keep each marker visible to the caller so a bad reference fails capture.
    let mut stmt = db.prepare(CHAPTER_POV_MARKERS)?;
    let rows = stmt
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?))
        })?
        .collect::<Result<Vec<_>>>()?;
    assert_eq!(rows.len(), cases.len());
    for (suffix, chapter) in cases {
        assert!(rows.contains(&(suffix.to_owned(), chapter)), "{suffix:?}");
    }
    Ok(())
}

#[test]
fn avoids_scanning_every_chapter_for_each_marker() -> Result<()> {
    let db = project()?;
    db.execute_batch(
        "INSERT INTO settings SELECT 'native_chapter_pov:'||chapter,'manual-v1'
         FROM chapter_povs WHERE chapter<=16;",
    )?;
    let mut stmt = db.prepare(CHAPTER_POV_MARKERS)?;
    let mut chapters = stmt
        .query_map([], |r| r.get::<_, i64>(1))?
        .collect::<Result<Vec<_>>>()?;
    chapters.sort_unstable();
    assert_eq!(chapters, (1..=16).collect::<Vec<_>>());
    // Allow a pass over settings, but not a full chapter_povs scan per marker.
    let steps = stmt.get_status(StatementStatus::FullscanStep);
    assert!(steps <= 16, "{steps} full-scan steps for 16 markers");
    Ok(())
}
