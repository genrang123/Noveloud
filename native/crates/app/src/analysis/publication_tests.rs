use super::*;
use reader_pipeline::Passage;
use reader_script::{
    analysis::{ListenerKind, Pov, PovType, SegmentType},
    identities::Character,
    reconcile::Reconciliation,
};
use rusqlite::types::Value;

fn project() -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON;")?;
    db.execute_batch(include_str!("../../../importer/src/project-v12.sql"))?;
    db.execute_batch(
        "INSERT INTO settings VALUES ('novel_id','test');
         INSERT INTO volumes(id,title) VALUES (1,'Test');
         INSERT INTO characters(id,name,public_id) VALUES (42,'Old','a');
         INSERT INTO aliases VALUES ('AN','an',42);",
    )?;
    for id in 1..=10 {
        db.execute(
            "INSERT INTO chapters(id,title,text,included) VALUES (?,'Chapter','Đ',1)",
            [id],
        )?;
    }
    Ok(db)
}

fn chapter() -> ChapterOutput {
    let speaker = Character {
        id: "a".into(),
        canonical_name: "An".into(),
        aliases: vec![" Ann ".into()],
        gender: "unknown".into(),
        traits: String::new(),
    };
    let listener = Character {
        id: "b".into(),
        canonical_name: "Bình".into(),
        ..speaker.clone()
    };
    ChapterOutput {
        registry: vec![speaker, listener],
        passages: vec![Passage {
            start: 0,
            end: 1,
            source: "Đ".into(),
            speaker_id: "a".into(),
            addressee_kind: ListenerKind::Character,
            addressee_id: Some("b".into()),
            segment_type: SegmentType::Dialogue,
            emotion: "calm".into(),
            pov: Pov {
                pov_type: PovType::ThirdPerson,
                pov_character_id: None,
            },
            translation: "D".into(),
            protected: false,
            needs_review: true,
        }],
        reconciliation: Reconciliation { mappings: vec![] },
        receipts: vec![],
    }
}

fn assert_same_rows(actual: &Connection, expected: &Connection) -> Result<()> {
    for table in [
        "characters",
        "aliases",
        "spans",
        "chapter_povs",
        "translations",
        "translation_origins",
        "sqlite_sequence",
    ] {
        let rows = |db: &Connection| -> rusqlite::Result<Vec<Vec<Value>>> {
            let mut stmt = db.prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))?;
            let columns = stmt.column_count();
            stmt.query_map([], |row| (0..columns).map(|i| row.get(i)).collect())?
                .collect()
        };
        assert_eq!(rows(actual)?, rows(expected)?, "{table}");
    }
    assert!(!actual.prepare("PRAGMA foreign_key_check")?.exists([])?);
    Ok(())
}

#[test]
fn recurring_characters_match_fresh_upserts_with_fewer_writes() -> Result<()> {
    let mut cached = project()?;
    let mut fresh = project()?;
    let tx = cached.transaction()?;
    let reference = fresh.transaction()?;
    let mut published = BTreeMap::new();
    let mut output = chapter();
    for id in 1..=10 {
        match id {
            3 => output.registry[0].aliases.push("Alias".into()),
            4 => output.registry[0].canonical_name = "Anna".into(),
            5 => output.registry[0].gender = "female".into(),
            6 => output.registry[0].traits = "patient".into(),
            7 => {
                output.registry.clear();
                output.passages[0].speaker_id = "SYS_NARRATOR".into();
                output.passages[0].addressee_kind = ListenerKind::Unknown;
                output.passages[0].addressee_id = None;
            }
            8 | 10 => output = chapter(),
            9 => {
                output.registry[1].id = "c".into();
                output.passages[0].addressee_id = Some("c".into());
            }
            _ => (),
        }
        store_chapter(&tx, &mut published, id, "Đ", "vi", "en", output.clone())?;
        assert_eq!(published.len(), output.registry.len());
        for character in &output.registry {
            assert_eq!(&published[&character.id].profile, character);
        }
        store_chapter(
            &reference,
            &mut BTreeMap::new(),
            id,
            "Đ",
            "vi",
            "en",
            output.clone(),
        )?;
        assert_same_rows(&tx, &reference)?;
    }
    tx.commit()?;
    reference.commit()?;
    assert!(cached.total_changes() < fresh.total_changes());
    Ok(())
}

#[test]
fn absent_roles_cannot_resolve_from_earlier_chapters_and_failure_rolls_back() -> Result<()> {
    for missing in ["a", "b"] {
        let mut db = project()?;
        let mut output = chapter();
        let tx = db.transaction()?;
        let mut published = BTreeMap::new();
        store_chapter(&tx, &mut published, 1, "Đ", "vi", "en", output.clone())?;
        output.registry.retain(|c| c.id != missing);
        assert!(store_chapter(&tx, &mut published, 2, "Đ", "vi", "en", output).is_err());
        assert!(published.is_empty());
        drop(tx);
        assert_same_rows(&db, &project()?)?;

        let retry = db.transaction()?;
        store_chapter(&retry, &mut published, 1, "Đ", "vi", "en", chapter())?;
        retry.commit()?;
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    }
    Ok(())
}
