//! Project schema updates from store.py, volume_prescan.py and registry.py.
mod registry;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

pub(super) fn apply(db: &Connection, version: i64) -> Result<()> {
    if version == 8 {
        registry::migrate(db)?;
    }
    if version <= 10 {
        migrate_prescan(db)?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS studio_job (
            slot INTEGER PRIMARY KEY CHECK(slot = 1),
            job_id TEXT NOT NULL,
            intent_json TEXT NOT NULL,
            current_phase TEXT NOT NULL,
            state TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS chapter_audio_index (
            chapter INTEGER NOT NULL REFERENCES chapters(id) ON DELETE CASCADE,
            version TEXT NOT NULL,
            audio_fingerprint TEXT NOT NULL,
            file_size INTEGER NOT NULL CHECK(file_size >= 0),
            file_mtime_ns INTEGER NOT NULL CHECK(file_mtime_ns >= 0),
            sample_rate INTEGER NOT NULL CHECK(sample_rate > 0),
            frame_count INTEGER NOT NULL CHECK(frame_count > 0),
            peaks BLOB NOT NULL,
            index_version INTEGER NOT NULL DEFAULT 1,
            PRIMARY KEY (chapter, version)
        );
        CREATE TABLE IF NOT EXISTS chapter_audio_cues (
            chapter INTEGER NOT NULL,
            version TEXT NOT NULL,
            ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
            span_id INTEGER NOT NULL REFERENCES spans(id) ON DELETE CASCADE,
            start_frame INTEGER NOT NULL,
            end_frame INTEGER NOT NULL,
            CHECK(0 <= start_frame AND start_frame < end_frame),
            PRIMARY KEY (chapter, version, ordinal),
            FOREIGN KEY (chapter, version) REFERENCES chapter_audio_index(chapter, version) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS chapter_audio_cues_by_start ON chapter_audio_cues(chapter, version, start_frame);",
    )?;
    if !has_column(db, "spans", "pov_manual")? {
        db.execute_batch("ALTER TABLE spans ADD COLUMN pov_manual INTEGER NOT NULL DEFAULT 0;")?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS translation_origins (
            span INTEGER NOT NULL REFERENCES spans(id) ON DELETE CASCADE,
            language TEXT NOT NULL,
            origin TEXT NOT NULL CHECK(origin IN ('source_copy', 'generated')),
            PRIMARY KEY(span, language)
        );
        CREATE INDEX IF NOT EXISTS spans_by_character ON spans(character);
        CREATE INDEX IF NOT EXISTS spans_by_addressee ON spans(addressee);
        CREATE INDEX IF NOT EXISTS spans_by_speaker_id ON spans(speaker_id);
        CREATE INDEX IF NOT EXISTS spans_by_pov_character_id ON spans(pov_character_id);
        CREATE INDEX IF NOT EXISTS aliases_by_character ON aliases(character);
        CREATE INDEX IF NOT EXISTS chapter_povs_by_pov ON chapter_povs(pov_character_id);
        CREATE INDEX IF NOT EXISTS address_rules_by_target ON address_rules(target);
        CREATE INDEX IF NOT EXISTS address_rules_by_chapter ON address_rules(chapter);
        CREATE INDEX IF NOT EXISTS translations_edited_by_lang ON translations(language, span) WHERE edited IS NOT NULL;
        PRAGMA user_version = 12;",
    )?;
    // The new tables may already exist on a partially prepared copy. Fail if
    // their columns cannot satisfy the v12 queries.
    db.prepare(
        "SELECT slot, job_id, intent_json, current_phase, state, updated_at FROM studio_job",
    )?;
    db.prepare("SELECT chapter, version, audio_fingerprint, file_size, file_mtime_ns, sample_rate, frame_count, peaks, index_version FROM chapter_audio_index")?;
    db.prepare(
        "SELECT chapter, version, ordinal, span_id, start_frame, end_frame FROM chapter_audio_cues",
    )?;
    db.prepare("SELECT span, language, origin FROM translation_origins")?;
    Ok(())
}

fn has_column(db: &Connection, table: &str, column: &str) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM pragma_table_info(?) WHERE name=?")?
        .exists([table, column])?)
}

fn migrate_prescan(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS volume_prescans (
            volume_id INTEGER NOT NULL, run_number INTEGER NOT NULL,
            fingerprint TEXT NOT NULL, state TEXT NOT NULL, result TEXT NOT NULL DEFAULT '',
            PRIMARY KEY(volume_id,run_number),
            FOREIGN KEY(volume_id,run_number) REFERENCES volume_runs(volume_id,number) ON DELETE CASCADE
        );",
    )?;
    let existing: Option<String> = db
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE type='table' AND name='chapter_povs'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let old_check = existing.is_some_and(|sql| {
        sql.contains("(pov_type='first_person') = (pov_character_id IS NOT NULL)")
    });
    if old_check {
        db.execute_batch("ALTER TABLE chapter_povs RENAME TO chapter_povs_previous;")?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chapter_povs (
            chapter INTEGER PRIMARY KEY REFERENCES chapters(id) ON DELETE CASCADE,
            pov_type TEXT NOT NULL CHECK(pov_type IN ('first_person','third_person')),
            pov_character_id TEXT,
            CHECK(pov_type='first_person' OR pov_character_id IS NULL)
        );",
    )?;
    if old_check {
        db.execute_batch(
            "INSERT INTO chapter_povs SELECT * FROM chapter_povs_previous;
            DROP TABLE chapter_povs_previous;",
        )?;
    }
    Ok(())
}
