use anyhow::Result;
use reader_history::credentials::CredentialBackend;
use reader_tts_api::{
    Catalog, Failure, Provider, Voice,
    store::{Source, Store},
};
use std::{cell::RefCell, collections::HashMap};
#[derive(Default)]
struct MockVault(RefCell<HashMap<String, Vec<u8>>>);
impl CredentialBackend for MockVault {
    fn read(&self, t: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.0.borrow().get(t).cloned())
    }
    fn write(&self, t: &str, _: &str, bytes: &[u8]) -> Result<()> {
        self.0.borrow_mut().insert(t.into(), bytes.to_vec());
        Ok(())
    }
    fn delete(&self, t: &str) -> Result<()> {
        self.0.borrow_mut().remove(t);
        Ok(())
    }
}
fn catalog(ids: &[&str]) -> Catalog {
    Catalog {
        models: vec!["story".into()],
        verified: true,
        voices: ids
            .iter()
            .map(|id| Voice {
                id: (*id).into(),
                name: format!("Voice {id}"),
                languages: vec!["vi-VN".into()],
                ..Default::default()
            })
            .collect(),
    }
}
fn source() -> Result<Source> {
    Source::new(
        Provider::Compatible,
        "Studio",
        "http://localhost:8000/v1/",
        "story",
    )
}
#[test]
fn union_for_discovery_and_intersection_for_dispatch() -> Result<()> {
    let d = tempfile::tempdir()?;
    let vault = MockVault::default();
    let mut db = Store::open(d.path())?;
    let s = db.connect(&vault, source()?, "fixture-first-key", catalog(&["a", "b"]))?;
    let s = db.connect(&vault, s, "fixture-second-key", catalog(&["a", "c"]))?;
    assert_eq!(vault.0.borrow().len(), 2);
    assert_eq!(db.profiles(s.id)?.len(), 3);
    let voices = vec!["a".to_owned(), "b".to_owned(), "c".to_owned()];
    assert!(db.compatible(&s, "vi", false)?.is_empty());
    db.save(s.id, &voices, true)?;
    assert_eq!(db.compatible(&s, "vi", true)?.len(), 3);
    assert!(db.compatible(&s, "en", false)?.is_empty());
    assert_eq!(
        db.eligible(&s, &voices)
            .unwrap_err()
            .downcast_ref::<Failure>(),
        Some(&Failure::MissingVoice)
    );
    let keys = db.eligible(&s, &voices[..1])?;
    assert_eq!(keys.len(), 2);
    db.quota(keys[0], true)?;
    assert_eq!(db.eligible(&s, &voices[..1])?, vec![keys[1]]);
    assert_eq!(
        db.eligible(&s, &voices[..2])
            .unwrap_err()
            .downcast_ref::<Failure>(),
        Some(&Failure::Quota)
    );
    db.select(s.id, Some(keys[0]), None)?;
    assert!(db.eligible(&db.source(s.id)?, &voices[..1]).is_err());
    db.select(s.id, None, Some(keys[1]))?;
    db.quota(keys[0], false)?;
    assert_eq!(db.eligible(&s, &voices[..1])?, vec![keys[1], keys[0]]);
    db.disconnect(&vault, &s)?;
    assert!(vault.0.borrow().is_empty());
    assert!(db.resolve(&s.engine()).is_err());
    assert_eq!(db.profiles(s.id)?.len(), 3);
    let s = db.connect(&vault, s, "fixture-third-key", catalog(&["c"]))?;
    assert_eq!(db.compatible(&s, "vi", false)?.len(), 1);
    drop(db);
    let data = std::fs::read(d.path().join("tts.sqlite3"))?;
    assert!(!data.windows(8).any(|w| w == b"fixture-"));
    Ok(())
}
#[test]
fn sync_is_atomic_and_preserves_edits_on_anonymous_servers() -> Result<()> {
    let d = tempfile::tempdir()?;
    let vault = MockVault::default();
    let mut db = Store::open(d.path())?;
    let s = db.connect(&vault, source()?, "", catalog(&["a"]))?;
    let slot = db.slots(s.id)?[0].id;
    assert!(vault.0.borrow().is_empty());
    assert!(db.secret(&vault, &s, slot)?.is_empty());
    db.save(s.id, &["a".into()], true)?;
    db.edit(s.id, "a", "My name", "vi,en", true, false)?;
    assert!(db.sync(&s, slot, &catalog(&["b", "../invalid"])).is_err());
    assert_eq!(db.profiles(s.id)?.len(), 1);
    db.sync(&s, slot, &catalog(&["a", "b"]))?;
    assert_eq!(db.compatible(&s, "vi", false)?[0].name, "My name");
    assert!(db.compatible(&s, "vi", true)?.is_empty());
    let p = &db.profiles(s.id)?[0];
    assert!(p.favorite && p.saved && !p.ai);
    assert_eq!(db.compatible(&s, "en", false)?.len(), 1);
    db.disconnect(&vault, &s)?;
    assert!(vault.0.borrow().is_empty());
    Ok(())
}
#[test]
fn saved_profiles_keep_source_order_and_edits_after_disconnect() -> Result<()> {
    let d = tempfile::tempdir()?;
    let vault = MockVault::default();
    let mut db = Store::open(d.path())?;
    let s = db.connect(&vault, source()?, "", catalog(&["z", "hidden", "a", "b"]))?;
    let mut other = source()?;
    other.name = "Other".into();
    let other = db.connect(&vault, other, "", catalog(&["b"]))?;
    db.save(other.id, &["b".into()], true)?;
    assert!(db.saved_profiles(s.id)?.is_empty());

    db.save(s.id, &["a".into(), "b".into(), "z".into()], true)?;
    db.edit(s.id, "hidden", "Unsaved favorite", "", true, true)?;
    db.edit(s.id, "b", "Edited", "en,cmn", true, false)?;
    assert_eq!(db.profiles(s.id)?.len(), 4);
    db.disconnect(&vault, &s)?;
    let saved = db.saved_profiles(s.id)?;
    assert_eq!(
        saved
            .iter()
            .map(|p| p.voice.id.as_str())
            .collect::<Vec<_>>(),
        ["b", "z", "a"]
    );
    assert!(saved.iter().all(|p| p.saved));
    assert!(saved[0].favorite && !saved[0].ai);
    assert_eq!(saved[0].voice.name, "Edited");
    assert_eq!(saved[0].voice.languages, ["en", "cmn"]);
    assert_eq!(db.saved_profiles(other.id)?[0].voice.name, "Voice b");
    Ok(())
}
#[test]
fn saved_profiles_decode_only_saved_rows_and_propagate_errors() -> Result<()> {
    let d = tempfile::tempdir()?;
    let mut db = Store::open(d.path())?;
    let s = db.connect(&MockVault::default(), source()?, "", catalog(&["a", "b"]))?;
    db.save(s.id, &["a".into()], true)?;
    let c = rusqlite::Connection::open(d.path().join("tts.sqlite3"))?;
    c.execute("UPDATE voices SET saved=NULL WHERE voice='b'", [])?;
    assert!(db.saved_profiles(s.id).is_err());
    c.execute("UPDATE voices SET saved=0,data='{' WHERE voice='b'", [])?;
    assert!(db.profiles(s.id).is_err());
    let saved = db.saved_profiles(s.id)?;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].voice.id, "a");
    db.save(s.id, &["b".into()], true)?;
    assert!(db.saved_profiles(s.id).is_err());
    Ok(())
}
#[test]
fn model_permissions_and_manual_import_are_scoped_to_a_key() -> Result<()> {
    let d = tempfile::tempdir()?;
    let vault = MockVault::default();
    let mut db = Store::open(d.path())?;
    let mut first = catalog(&["a"]);
    first.models.push("alternate".into());
    let s = db.connect(&vault, source()?, "fixture-primary", first)?;
    let s = db.connect(&vault, s, "fixture-backup", catalog(&["a"]))?;
    let keys = db.slots(s.id)?;
    assert_eq!(db.models(&s)?, ["alternate", "story"]);
    let alt = db.resolve(&format!("tts:{}:alternate", s.id))?;
    assert_eq!(db.eligible(&alt, &["a".into()])?, [keys[0].id]);
    assert_eq!(db.source(s.id)?.model, "story");
    db.import(&s, &catalog(&["manual"]).voices)?;
    assert_eq!(db.eligible(&s, &["manual".into()])?, [keys[0].id]);
    db.sync(&s, keys[0].id, &catalog(&["a"]))?;
    assert!(db.eligible(&alt, &["a".into()]).is_err());
    Ok(())
}
#[test]
fn official_origins_are_not_user_editable() {
    for p in [
        Provider::ElevenLabs,
        Provider::OpenAI,
        Provider::Gemini,
        Provider::MiniMax,
    ] {
        assert_eq!(
            p.endpoint("https://example.invalid").unwrap(),
            p.endpoint("").unwrap()
        )
    }
    for url in [
        "http://remote.invalid/v1",
        "https://user@example.invalid/v1",
        "https://example.invalid/?token=fake",
        "file:///data",
    ] {
        assert!(Provider::Compatible.endpoint(url).is_err())
    }
}
