use super::*;

fn genders() -> Genders {
    Genders {
        roles: BTreeMap::from([("A".into(), Gender::Female), ("B".into(), Gender::Male)]),
        voices: BTreeMap::from([
            ("m".into(), Gender::Male),
            ("f".into(), Gender::Female),
            ("f2".into(), Gender::Female),
        ]),
    }
}

#[test]
fn draft_prefers_matching_voices_even_on_reuse_and_preserves_manual_lines() -> Result<()> {
    let draft = "  Other = m \r\n A = m  ";
    let fill = |ids: &[&str]| {
        local::fill_roles(
            draft,
            false,
            "",
            &ids.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            ["A", "B", EXTRA_FEMALE, EXTRA_MALE]
                .into_iter()
                .map(String::from),
            &genders(),
        )
    };
    assert_eq!(
        fill(&["unknown", "m", "f"])?,
        format!("{draft}\nB = m\n{EXTRA_FEMALE} = f\n{EXTRA_MALE} = m")
    );
    assert!(fill(&["m"]).is_err());
    assert!(fill(&["f"]).is_err());
    assert!(fill(&["unlabeled"])?.contains("SYS_EXTRA_FEMALE = unlabeled"));
    Ok(())
}

#[test]
fn extras_only_book_and_local_catalog_use_base_voices_and_stable_keys() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let file = root.join("example.txt");
    fs::write(&file, "A line of dialogue.")?;
    fs::create_dir(root.join("Books"))?;
    let project = reader_importer::import_book(&file, &root.join("Books"), "en", "en")?;
    let db = rusqlite::Connection::open(project.join("project.db"))?;
    db.execute_batch(
        "INSERT OR REPLACE INTO settings VALUES('native_workspace','analysis-v1');
         INSERT INTO spans(chapter,start,end,role,segment_type,speaker_id)
         SELECT id,0,length(text),'extra_female','dialogue','SYS_EXTRA_FEMALE' FROM chapters;",
    )?;
    drop(db);
    let book = open_project(&project)?;
    let mut cast = empty_cast();
    cast.project = project.clone();
    cast.edition = book.languages[0].clone();
    cast.recipe.engine = jobs::OMNI_LOCAL.into();
    cast.recipe.folder = root.join("out");
    cast.roles = vec![role("", Some(0))];
    cast.ids = vec!["m".into()];
    let ctx = ContextJob {
        control: Default::default(),
        tx: None,
        language: "en",
        workspace: root.into(),
    };
    let (directory, counts) = cast_input(&ctx, &book, &cast.recipe, &cast.edition)?;
    assert!(directory.is_none());
    assert_eq!(counts[EXTRA_FEMALE], 1);
    assert!(cast.build(root).is_err());
    assert!(!root.join("casting").exists());
    let mut base = reader_speech::Voice {
        id: "f".into(),
        label: "Voice".into(),
        language: "en".into(),
        description: "Labels: gender=female; age=young.".into(),
        sample_text: String::new(),
        preview: None,
        base_voice_id: String::new(),
        emotion: String::new(),
        audio_revision: String::new(),
        supported_languages: Vec::new(),
    };
    let mut variant = base.clone();
    variant.id = "sad-f".into();
    variant.emotion = "sad".into();
    variant.base_voice_id = base.id.clone();
    let mut manual = base.clone();
    manual.id = "manual".into();
    fs::write(
        root.join("local-voice-meta.json"),
        r#"{"manual":{"ai_enabled":false}}"#,
    )?;
    let loaded = DraftCatalog::load(root, &book, jobs::LEGACY_OMNI, &[&base, &variant, &manual])?;
    assert!(loaded.allows("f", true));
    assert!(!loaded.allows("sad-f", false));
    assert!(loaded.allows("manual", false) && !loaded.allows("manual", true));
    assert_eq!(loaded.genders.rank(EXTRA_MALE, "f"), None);
    assert_eq!(loaded.genders.rank(EXTRA_FEMALE, "f"), Some(0));
    fs::write(
        root.join("voice-traits.json"),
        r#"{"f":{"gender":"male","tone":""}}"#,
    )?;
    base.description.clear();
    let other = DraftCatalog::load(root, &book, "espeak", &[&base])?;
    assert_eq!(other.genders.rank(EXTRA_FEMALE, "f"), Some(1));
    Ok(())
}

fn role(name: &str, voice: Option<usize>) -> Choice {
    Choice {
        name: name.into(),
        voice,
        lead: false,
        near: false,
        locked: false,
        description: String::new(),
    }
}

#[test]
fn ensemble_repairs_swapped_matches_and_keeps_locks_and_reservations() -> Result<()> {
    let mut cast = empty_cast();
    cast.genders = genders();
    cast.ids = ["m", "f", "f2"].map(String::from).into();
    cast.roles = vec![role("A", None), role("B", None), role(EXTRA_FEMALE, None)];
    let mut used = BTreeSet::from([3]);
    cast.match_voices(
        &[0, 1],
        &[(Some(0), false), (Some(1), true)],
        &mut used,
        vec![],
    );
    assert_eq!(cast.roles[0].voice, Some(1));
    assert_eq!(cast.roles[1].voice, Some(0));
    assert!(cast.roles[0].near && cast.roles[1].near);
    assert!(cast.roles[2].voice.is_none());
    cast.reuse()?;
    assert_eq!(cast.roles[2].voice, Some(1));
    cast.roles[0].voice = Some(0);
    cast.roles[0].locked = true;
    cast.roles[1].voice = None;
    cast.roles[2].voice = None;
    assert!(cast.reuse().is_err());
    assert!(cast.roles[0].locked && cast.roles[0].voice == Some(0));
    assert!(cast.roles[1].voice.is_none() && cast.roles[2].voice.is_none());
    Ok(())
}

#[test]
fn old_checkpoint_bytes_survive_until_edited() -> Result<()> {
    let old = serde_json::to_string(&empty_cast())?;
    assert!(!old.contains("genders"));
    let mut cast: Cast = serde_json::from_str(&old)?;
    assert_eq!(serde_json::to_string(&cast)?, old);
    cast.genders = genders();
    let loaded: Cast = serde_json::from_str(&serde_json::to_string(&cast)?)?;
    assert_eq!(loaded.genders.rank("A", "m"), None);
    assert_eq!(loaded.genders.rank(EXTRA_FEMALE, "f"), Some(0));
    Ok(())
}
