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
fn profile_scopes_edits_and_includes_unsaved_voices() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = fixture(dir.path())?;
    let mut v = voice("shared");
    v.preview_url = Some("https://example.invalid/sample".into());
    Store::upsert(&db.0, &db.source(1)?, &v, true)?;
    Store::upsert(&db.0, &db.source(2)?, &voice("shared"), false)?;
    db.edit(1, "shared", "Edited", "cmn, en-US", true, false)?;

    let edited = db.profile(1, "shared")?.unwrap();
    v.name = "Edited".into();
    v.languages = vec!["cmn".into(), "en-US".into()];
    assert_eq!(edited.voice, v);
    assert!(edited.saved && edited.favorite && !edited.ai);
    let other = db.profile(2, "shared")?.unwrap();
    assert_eq!(other.voice, voice("shared"));
    assert!(!other.saved && !other.favorite && other.ai);
    assert!(db.eligible(&db.source(2)?, &[other.voice.id]).is_err());
    assert!(db.profile(1, "Shared")?.is_none());
    assert!(db.profile(3, "shared")?.is_none());
    Ok(())
}

#[test]
fn profile_rejects_mismatched_ids_and_surfaces_selected_errors() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = fixture(dir.path())?;
    Store::upsert(&db.0, &db.source(1)?, &voice("shared"), true)?;
    db.0.execute("UPDATE voices SET voice='wrong'", [])?;
    assert!(db.profile(1, "wrong")?.is_none());
    assert!(db.profile(1, "shared")?.is_none());

    db.0.execute("UPDATE voices SET voice='shared',saved=NULL", [])?;
    assert!(db.profile(1, "shared").is_err());
    db.0.execute_batch(
        "UPDATE voices SET saved=1;
         INSERT INTO profile_languages VALUES(1,'shared','broken');",
    )?;
    assert!(db.profile(1, "shared").is_err());
    db.0.execute_batch(
        "DELETE FROM profile_languages;
         UPDATE voices SET data='broken';",
    )?;
    assert!(db.profile(1, "shared").is_err());
    Ok(())
}

#[test]
fn profile_skips_unrelated_catalog_rows() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = fixture(dir.path())?;
    Store::upsert(&db.0, &db.source(1)?, &voice("shared"), false)?;
    let steps = || -> Result<i32> {
        let mut st = db.0.prepare(Store::PROFILE_BY_ID)?;
        let rows = st.query_map(params![1, "shared"], |_| Ok(()))?;
        assert_eq!(rows.collect::<rusqlite::Result<Vec<_>>>()?.len(), 1);
        Ok(st.get_status(StatementStatus::VmStep))
    };
    let before = steps()?;
    db.0.execute_batch(
        "WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<2000)
         INSERT INTO voices(source,voice,data) SELECT 1,n,'broken' FROM ids;",
    )?;
    assert!(steps()? < 2 * before);
    assert_eq!(db.profile(1, "shared")?.unwrap().voice, voice("shared"));
    assert!(db.profile(1, "missing")?.is_none());
    assert!(db.profiles(1).is_err());
    Ok(())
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
fn saved_voice_count_tracks_source_flags_without_loading_profiles() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = fixture(dir.path())?;
    let s = db.source(1)?;
    Store::upsert(&db.0, &db.source(2)?, &voice("a"), true)?;
    assert_eq!(db.saved_voice_count(s.id)?, 0);
    for id in ["z", "a", "hidden"] {
        Store::upsert(&db.0, &s, &voice(id), id != "hidden")?;
    }
    db.edit(s.id, "a", "Edited", "en", true, false)?;
    db.0.execute("UPDATE voices SET saved=-2 WHERE voice='z'", [])?;
    let expected = db.profiles(s.id)?.iter().filter(|p| p.saved).count();
    assert_eq!(expected, 2);
    assert_eq!(db.saved_voice_count(s.id)?, expected);

    db.save(s.id, &["z".into()], false)?;
    db.0.execute_batch(
        "UPDATE voices SET data='{' WHERE voice='hidden';
         UPDATE profile_languages SET languages='{' WHERE source=1;
         UPDATE voices SET saved=NULL WHERE source=2;",
    )?;
    assert!(db.profiles(s.id).is_err());
    assert!(db.saved_profiles(s.id).is_err());
    assert_eq!(db.saved_voice_count(s.id)?, 1);
    assert!(db.saved_voice_count(2).is_err());
    Ok(())
}

#[test]
fn saved_voice_count_rejects_malformed_flags_in_profile_order() -> Result<()> {
    use rusqlite::types::Type;

    // No affinity on saved so SQLite preserves non-integer zeroes.
    let db = Store(Connection::open_in_memory()?);
    db.0.execute_batch(
        "CREATE TABLE voices(source INTEGER, saved, favorite INTEGER);
         INSERT INTO voices VALUES(1,1,1),(1,NULL,0),(1,'0',1),(1,0.0,1);",
    )?;
    for (rowid, expected) in [(3, Type::Text), (4, Type::Real), (2, Type::Null)] {
        let err = db.saved_voice_count(1).unwrap_err();
        assert!(matches!(
            err.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::InvalidColumnType(_, _, actual)) if *actual == expected
        ));
        db.0.execute("DELETE FROM voices WHERE rowid=?", [rowid])?;
    }
    assert_eq!(db.saved_voice_count(1)?, 1);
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
