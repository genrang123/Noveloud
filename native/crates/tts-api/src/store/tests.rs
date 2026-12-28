use super::*;
use rusqlite::StatementStatus;

fn fixture(root: &Path) -> Result<Store> {
    let db = Store::open(root)?;
    db.0.execute(
        "INSERT INTO sources(id,provider,name,base,model) VALUES
         (1,?1,'Selected','https://example.invalid','story'),
         (2,?1,'Other','https://example.invalid','story')",
        [Provider::Compatible as u8],
    )?;
    db.0.execute_batch(
        "WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<64)
         INSERT INTO slots(id,source,nonce,label,priority) SELECT n,1,n,'',n FROM ids;
         INSERT INTO slots(id,source,nonce,label,priority) VALUES(65,2,'other','',1);
         INSERT INTO grants SELECT id,'story','shared' FROM slots WHERE source=1;
         INSERT INTO grants VALUES (1,'story','first'),(64,'story','last'),
            (64,'story','unsaved'),(64,'alternate','alternate'),(65,'story','foreign');",
    )?;
    Ok(db)
}

fn voice(id: &str) -> Voice {
    Voice {
        id: id.into(),
        name: format!("Voice {id}"),
        languages: vec!["vi-VN".into()],
        ..Voice::default()
    }
}

#[test]
fn compatible_keeps_profile_order_and_scopes_the_slot_union() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = fixture(dir.path())?;
    let mut s = db.source(1)?;
    for id in ["shared", "first", "last", "alternate", "foreign", "unsaved"] {
        Store::upsert(&db.0, &s, &voice(id), id != "unsaved")?;
    }
    db.edit(s.id, "last", "Edited", "vi,en-US", true, false)?;
    let edited = Voice {
        name: "Edited".into(),
        languages: vec!["vi".into(), "en-US".into()],
        ..voice("last")
    };
    assert_eq!(
        db.compatible(&s, "vi", false)?,
        [edited.clone(), voice("shared"), voice("first")]
    );
    assert_eq!(db.compatible(&s, "en", false)?, [edited.clone()]);
    assert_eq!(
        db.compatible(&s, "vi", true)?,
        [voice("shared"), voice("first")]
    );
    s.manual = Some(64);
    assert_eq!(db.compatible(&s, "vi", false)?, [edited, voice("shared")]);
    s.model = "alternate".into();
    assert_eq!(db.compatible(&s, "vi", false)?, [voice("alternate")]);
    s.manual = Some(1);
    assert!(db.compatible(&s, "vi", false)?.is_empty());
    s.model = "story".into();
    s.manual = Some(65);
    assert!(db.compatible(&s, "vi", false)?.is_empty());
    Ok(())
}

#[test]
fn compatible_skips_unrelated_grants() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = fixture(dir.path())?;
    let steps = |manual: Option<i64>| -> Result<i32> {
        let mut stmt = db.0.prepare(Store::COMPATIBLE_GRANTS)?;
        let rows = stmt.query_map(params![1, "story", manual, manual], |_| Ok(()))?;
        assert_eq!(
            rows.collect::<rusqlite::Result<Vec<_>>>()?.len(),
            if manual.is_some() { 3 } else { 4 }
        );
        // A full scan of the 65 slots is fine. The grants table is much larger.
        assert!(stmt.get_status(StatementStatus::FullscanStep) < 65);
        Ok(stmt.get_status(StatementStatus::VmStep))
    };
    let auto = steps(None)?;
    let manual = steps(Some(64))?;
    db.0.execute_batch(
        "WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<2000)
         INSERT INTO grants SELECT 64,'other',n FROM ids UNION ALL SELECT 65,'story',n FROM ids;",
    )?;
    assert!(steps(None)? < 2 * auto);
    assert!(steps(Some(64))? < 2 * manual);
    Ok(())
}
