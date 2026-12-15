CREATE TABLE volumes (
    id INTEGER PRIMARY KEY, title TEXT NOT NULL, source_name TEXT,
    source_path TEXT UNIQUE, source_sha256 TEXT UNIQUE);
CREATE TABLE volume_runs (
    volume_id INTEGER NOT NULL REFERENCES volumes(id) ON DELETE CASCADE,
    number INTEGER NOT NULL CHECK(number>0), created TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    active INTEGER NOT NULL DEFAULT 0 CHECK(active IN (0,1)),
    main INTEGER NOT NULL DEFAULT 0 CHECK(main IN (0,1)), PRIMARY KEY(volume_id,number));
CREATE UNIQUE INDEX one_active_run ON volume_runs(volume_id) WHERE active;
CREATE UNIQUE INDEX one_main_run ON volume_runs(volume_id) WHERE main;
CREATE TRIGGER start_initial_run AFTER INSERT ON volumes BEGIN
    INSERT INTO volume_runs(volume_id,number,active,main) VALUES (NEW.id,1,1,1);
END;
CREATE TABLE chapters (id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL, text TEXT NOT NULL,
    included INTEGER NOT NULL, volume_id INTEGER NOT NULL DEFAULT 1, run_number INTEGER NOT NULL DEFAULT 1,
    FOREIGN KEY(volume_id,run_number) REFERENCES volume_runs(volume_id,number));
CREATE INDEX chapters_by_volume ON chapters(volume_id,run_number);
CREATE VIEW active_chapters AS SELECT c.* FROM chapters c JOIN volume_runs r
    ON (c.volume_id,c.run_number)=(r.volume_id,r.number) WHERE r.active;
CREATE TABLE voices (engine TEXT NOT NULL, version TEXT NOT NULL,
    role TEXT NOT NULL, model TEXT NOT NULL, voice TEXT NOT NULL, locked INTEGER NOT NULL,
    PRIMARY KEY(engine,version,role));
CREATE TABLE settings (name TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE characters (id INTEGER PRIMARY KEY, name TEXT NOT NULL,
    public_id TEXT NOT NULL DEFAULT '', novel_id TEXT NOT NULL DEFAULT '',
    gender TEXT NOT NULL DEFAULT 'unknown', traits TEXT NOT NULL DEFAULT '');
CREATE UNIQUE INDEX character_public_id ON characters(public_id);
CREATE TABLE aliases (name TEXT NOT NULL, folded TEXT NOT NULL, character INTEGER NOT NULL
    REFERENCES characters(id) ON DELETE CASCADE, PRIMARY KEY (folded,character));
CREATE TABLE spans (id INTEGER PRIMARY KEY AUTOINCREMENT, chapter INTEGER NOT NULL REFERENCES chapters(id),
    start INTEGER NOT NULL, end INTEGER NOT NULL, role TEXT NOT NULL,
    character INTEGER REFERENCES characters(id), manual INTEGER NOT NULL DEFAULT 0,
    addressee_kind TEXT NOT NULL DEFAULT 'unknown' CHECK(addressee_kind IN ('character','group','self','unknown')),
    addressee INTEGER REFERENCES characters(id), addressee_manual INTEGER NOT NULL DEFAULT 0,
    segment_type TEXT NOT NULL DEFAULT '', speaker_id TEXT NOT NULL DEFAULT '',
    emotion TEXT NOT NULL DEFAULT '', pov_type TEXT NOT NULL DEFAULT 'third_person',
    pov_character_id TEXT, pov_manual INTEGER NOT NULL DEFAULT 0,
    UNIQUE(chapter,start,end), CHECK(start >= 0 AND start < end),
    CHECK((addressee_kind = 'character') = (addressee IS NOT NULL)));
CREATE TABLE translations (span INTEGER NOT NULL REFERENCES spans(id) ON DELETE CASCADE,
    language TEXT NOT NULL, generated TEXT, edited TEXT, stale INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(span,language), CHECK(generated IS NOT NULL OR edited IS NOT NULL));
CREATE TABLE translation_origins (
    span INTEGER NOT NULL REFERENCES spans(id) ON DELETE CASCADE,
    language TEXT NOT NULL,
    origin TEXT NOT NULL CHECK(origin IN ('source_copy', 'generated')),
    PRIMARY KEY(span, language)
);
CREATE TABLE glossary (language TEXT NOT NULL, original TEXT NOT NULL, translated TEXT NOT NULL,
    PRIMARY KEY(language,original));
CREATE TABLE facts (chapter INTEGER NOT NULL REFERENCES chapters(id), unit INTEGER NOT NULL,
    start INTEGER NOT NULL, end INTEGER NOT NULL, kind TEXT NOT NULL, claim TEXT NOT NULL,
    provenance TEXT NOT NULL, UNIQUE(chapter,unit,start,end,kind,claim));
CREATE TABLE suggestions (source INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    target INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE, PRIMARY KEY(source,target));
CREATE TABLE consent (base TEXT PRIMARY KEY);
CREATE TABLE chapter_runs (chapter INTEGER NOT NULL REFERENCES chapters(id), kind TEXT NOT NULL,
    version TEXT NOT NULL, state TEXT NOT NULL, PRIMARY KEY(chapter,kind,version));
CREATE TABLE work (chapter INTEGER NOT NULL REFERENCES chapters(id), kind TEXT NOT NULL,
    version TEXT NOT NULL, unit INTEGER NOT NULL, fingerprint TEXT NOT NULL, state TEXT NOT NULL,
    PRIMARY KEY(chapter,kind,version,unit));
CREATE TABLE audio (chapter INTEGER NOT NULL REFERENCES chapters(id), version TEXT NOT NULL,
    fingerprint TEXT NOT NULL, current INTEGER NOT NULL, PRIMARY KEY(chapter,version));
CREATE TABLE reading_pauses (
    chapter INTEGER NOT NULL REFERENCES chapters(id) ON DELETE CASCADE,
    version TEXT NOT NULL, unit INTEGER NOT NULL, offset INTEGER NOT NULL,
    level TEXT NOT NULL CHECK(level IN ('shorter','longer')),
    PRIMARY KEY(chapter,version,unit,offset));
CREATE TABLE scene_results (
    span INTEGER PRIMARY KEY REFERENCES spans(id) ON DELETE CASCADE,
    evidence_start INTEGER, evidence_end INTEGER,
    CHECK((evidence_start IS NULL AND evidence_end IS NULL) OR
          (evidence_start IS NOT NULL AND evidence_end IS NOT NULL AND
           evidence_start >= 0 AND evidence_start < evidence_end)));
CREATE INDEX scene_review_spans ON spans(chapter,start) WHERE role='review' AND manual=0;
CREATE TABLE suggestion_rejections (
    first INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    second INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    PRIMARY KEY(first,second), CHECK(first < second));
CREATE TABLE address_rules (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    version TEXT NOT NULL,
    speaker INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    target_kind TEXT NOT NULL CHECK(target_kind IN ('character','group','self','unknown')),
    target INTEGER REFERENCES characters(id) ON DELETE CASCADE,
    scope TEXT NOT NULL CHECK(scope IN ('default','scene','from_marker')),
    chapter INTEGER REFERENCES chapters(id) ON DELETE CASCADE,
    start_offset INTEGER,
    end_offset INTEGER,
    self_term TEXT NOT NULL DEFAULT '',
    address_term TEXT NOT NULL DEFAULT '',
    note TEXT NOT NULL DEFAULT '',
    manual INTEGER NOT NULL DEFAULT 1,
    approved INTEGER NOT NULL DEFAULT 1,
    CHECK((target_kind = 'character') = (target IS NOT NULL)),
    CHECK(
        (scope = 'default' AND chapter IS NULL AND start_offset IS NULL AND end_offset IS NULL) OR
        (scope = 'scene' AND chapter IS NOT NULL AND start_offset IS NOT NULL AND end_offset IS NOT NULL AND start_offset >= 0 AND start_offset < end_offset) OR
        (scope = 'from_marker' AND chapter IS NOT NULL AND start_offset IS NOT NULL AND end_offset IS NULL AND start_offset >= 0)
    ));
CREATE UNIQUE INDEX address_rules_slot ON address_rules(
    version,speaker,target_kind,coalesce(target,-1),scope,
    coalesce(chapter,-1),coalesce(start_offset,-1),coalesce(end_offset,-1));
CREATE INDEX address_rules_lookup ON address_rules(version,speaker,target_kind,target);
CREATE TABLE script_chunks (
    chapter INTEGER REFERENCES chapters(id) ON DELETE CASCADE, version TEXT, unit INTEGER,
    end_offset INTEGER, fingerprint TEXT, state TEXT, result TEXT NOT NULL DEFAULT '',
    PRIMARY KEY(chapter,version,unit));
CREATE TABLE script_warnings (
    chapter INTEGER REFERENCES chapters(id) ON DELETE CASCADE, start INTEGER, end INTEGER,
    code TEXT, message TEXT, UNIQUE(chapter,start,end,code));
CREATE TABLE volume_prescans (
    volume_id INTEGER NOT NULL, run_number INTEGER NOT NULL,
    fingerprint TEXT NOT NULL, state TEXT NOT NULL, result TEXT NOT NULL DEFAULT '',
    PRIMARY KEY(volume_id,run_number),
    FOREIGN KEY(volume_id,run_number) REFERENCES volume_runs(volume_id,number) ON DELETE CASCADE);
CREATE TABLE chapter_povs (
    chapter INTEGER PRIMARY KEY REFERENCES chapters(id) ON DELETE CASCADE,
    pov_type TEXT NOT NULL CHECK(pov_type IN ('first_person','third_person')),
    pov_character_id TEXT,
    CHECK(pov_type='first_person' OR pov_character_id IS NULL));
CREATE TABLE studio_job (
    slot INTEGER PRIMARY KEY CHECK(slot = 1),
    job_id TEXT NOT NULL,
    intent_json TEXT NOT NULL,
    current_phase TEXT NOT NULL,
    state TEXT NOT NULL,
    updated_at TEXT NOT NULL);
CREATE TABLE chapter_audio_index (
    chapter INTEGER NOT NULL REFERENCES chapters(id) ON DELETE CASCADE,
    version TEXT NOT NULL,
    audio_fingerprint TEXT NOT NULL,
    file_size INTEGER NOT NULL CHECK(file_size >= 0),
    file_mtime_ns INTEGER NOT NULL CHECK(file_mtime_ns >= 0),
    sample_rate INTEGER NOT NULL CHECK(sample_rate > 0),
    frame_count INTEGER NOT NULL CHECK(frame_count > 0),
    peaks BLOB NOT NULL,
    index_version INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (chapter, version));
CREATE TABLE chapter_audio_cues (
    chapter INTEGER NOT NULL,
    version TEXT NOT NULL,
    ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
    span_id INTEGER NOT NULL REFERENCES spans(id) ON DELETE CASCADE,
    start_frame INTEGER NOT NULL,
    end_frame INTEGER NOT NULL,
    CHECK(0 <= start_frame AND start_frame < end_frame),
    PRIMARY KEY (chapter, version, ordinal),
    FOREIGN KEY (chapter, version) REFERENCES chapter_audio_index(chapter, version) ON DELETE CASCADE);
CREATE INDEX chapter_audio_cues_by_start ON chapter_audio_cues(chapter, version, start_frame);
CREATE INDEX spans_by_character ON spans(character);
CREATE INDEX spans_by_addressee ON spans(addressee);
CREATE INDEX spans_by_speaker_id ON spans(speaker_id);
CREATE INDEX spans_by_pov_character_id ON spans(pov_character_id);
CREATE INDEX aliases_by_character ON aliases(character);
CREATE INDEX chapter_povs_by_pov ON chapter_povs(pov_character_id);
CREATE INDEX address_rules_by_target ON address_rules(target);
CREATE INDEX address_rules_by_chapter ON address_rules(chapter);
CREATE INDEX translations_edited_by_lang ON translations(language, span) WHERE edited IS NOT NULL;
CREATE TRIGGER character_registry_insert AFTER INSERT ON characters BEGIN
    UPDATE characters SET public_id=CASE WHEN NEW.public_id='' THEN 'char_' || lower(hex(randomblob(16))) ELSE NEW.public_id END,
        novel_id=CASE WHEN NEW.novel_id='' THEN (SELECT value FROM settings WHERE name='novel_id') ELSE NEW.novel_id END
        WHERE id=NEW.id;
END;
CREATE TRIGGER span_script_insert AFTER INSERT ON spans
    WHEN NEW.segment_type='' OR NEW.speaker_id='' BEGIN
    UPDATE spans SET segment_type=CASE WHEN NEW.segment_type<>'' THEN NEW.segment_type
            WHEN NEW.role='narrator' THEN 'narration' ELSE 'dialogue' END,
        speaker_id=CASE WHEN NEW.speaker_id<>'' THEN NEW.speaker_id
            WHEN NEW.role='narrator' THEN 'SYS_NARRATOR'
            WHEN NEW.character IS NOT NULL THEN coalesce((SELECT public_id FROM characters WHERE id=NEW.character),'SYS_EXTRA_MALE')
            WHEN NEW.role='crowd' THEN 'SYS_CROWD' WHEN NEW.role='extra_female' THEN 'SYS_EXTRA_FEMALE' ELSE 'SYS_EXTRA_MALE' END,
        pov_type=CASE WHEN NEW.role='narrator' AND NEW.character IS NOT NULL THEN 'first_person' ELSE NEW.pov_type END,
        pov_character_id=CASE WHEN NEW.role='narrator' AND NEW.character IS NOT NULL
            THEN (SELECT public_id FROM characters WHERE id=NEW.character) ELSE NEW.pov_character_id END
        WHERE id=NEW.id;
END;
CREATE TRIGGER novel_id_immutable BEFORE UPDATE OF value ON settings
    WHEN OLD.name='novel_id' AND NEW.value<>OLD.value BEGIN
    SELECT RAISE(ABORT,'Novel ID is immutable'); END;
CREATE TRIGGER novel_id_retained BEFORE DELETE ON settings
    WHEN OLD.name='novel_id' BEGIN SELECT RAISE(ABORT,'Novel ID is immutable'); END;
PRAGMA user_version = 12;
