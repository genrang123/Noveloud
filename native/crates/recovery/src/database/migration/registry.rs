use super::has_column;
use anyhow::{Context, Result};
use regex::RegexSet;
use rusqlite::{Connection, params, types::ValueRef};
use serde_json::{Map, Value, json};
use unicode_casefold::UnicodeCaseFold;
use unicode_normalization::UnicodeNormalization;

const GROUP_NOUNS: &str = "crowd|group|students|classmates|boys|girls|people|voices|soldiers|guards|villagers|children|friends|audience|onlookers|spectators|everyone|everybody";
const GROUP_PREFIXES: &str = "the|a|an|some|all|many|several|other|remaining|noisy|angry|excited|surrounding|nearby|male|female|young|old|school|fellow|our|their";

fn system_role(name: &str, groups: &RegexSet) -> Option<(&'static str, &'static str)> {
    let mut folded = String::with_capacity(name.len());
    for character in name.nfc().case_fold() {
        match character {
            'ā' => folded.push_str("aa"),
            'ī' => folded.push_str("ii"),
            'ū' => folded.push_str("uu"),
            'ē' => folded.push_str("ee"),
            'ō' => folded.push_str("ou"),
            other => folded.push(other),
        }
    }
    // Python's split also treats the ASCII information separators as whitespace.
    let key = folded
        .split(|c: char| c.is_whitespace() || ('\u{001c}'..='\u{001f}').contains(&c))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    match key.as_str() {
        "sys_narrator" | "narrator" | "người kể chuyện" | "người dẫn chuyện" => {
            Some(("SYS_NARRATOR", "narrator"))
        }
        "sys_crowd" | "crowd" | "đám đông" => Some(("SYS_CROWD", "crowd")),
        "sys_extra_male" | "extra_male" | "extra male" | "vai phụ nam" => {
            Some(("SYS_EXTRA_MALE", "extra_male"))
        }
        "sys_extra_female" | "extra_female" | "extra female" | "vai phụ nữ" => {
            Some(("SYS_EXTRA_FEMALE", "extra_female"))
        }
        _ => {
            let group = key.trim_matches([' ', '.', '!', '?', '…', '。', '！', '？']);
            let known = matches!(
                group,
                "đám đông"
                    | "mọi người"
                    | "tất cả mọi người"
                    | "cả lớp"
                    | "cả nhóm"
                    | "khán giả"
                    | "các bạn"
                    | "những người khác"
                    | "みんな"
                    | "皆"
                    | "皆さん"
                    | "群衆"
                    | "観客"
                    | "生徒たち"
                    | "学生たち"
                    | "クラスメイトたち"
                    | "彼ら"
                    | "彼女ら"
            );
            (known || groups.is_match(group)).then_some(("SYS_CROWD", "crowd"))
        }
    }
}

pub(super) fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch(
        "INSERT OR IGNORE INTO settings(name,value) VALUES ('novel_id',
            lower('novel_' || hex(randomblob(6)) || '4' || substr(hex(randomblob(2)),2) ||
            substr('89ab',(random() & 3)+1,1) || substr(hex(randomblob(8)),2)));",
    )?;
    for (table, column, declaration) in [
        ("characters", "public_id", "TEXT NOT NULL DEFAULT ''"),
        ("characters", "novel_id", "TEXT NOT NULL DEFAULT ''"),
        ("characters", "gender", "TEXT NOT NULL DEFAULT 'unknown'"),
        ("characters", "traits", "TEXT NOT NULL DEFAULT ''"),
        ("spans", "segment_type", "TEXT NOT NULL DEFAULT ''"),
        ("spans", "speaker_id", "TEXT NOT NULL DEFAULT ''"),
        ("spans", "emotion", "TEXT NOT NULL DEFAULT ''"),
        ("spans", "pov_type", "TEXT NOT NULL DEFAULT 'third_person'"),
        ("spans", "pov_character_id", "TEXT"),
        ("spans", "pov_manual", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        if !has_column(db, table, column)? {
            db.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} {declaration};"
            ))?;
        }
    }
    db.execute_batch(
        "UPDATE characters SET public_id='char_' || lower(hex(randomblob(16))) WHERE public_id='';
        UPDATE characters SET novel_id=(SELECT value FROM settings WHERE name='novel_id') WHERE novel_id='';
        CREATE UNIQUE INDEX IF NOT EXISTS character_public_id ON characters(public_id);
        CREATE TABLE IF NOT EXISTS script_chunks (
            chapter INTEGER REFERENCES chapters(id) ON DELETE CASCADE, version TEXT, unit INTEGER,
            end_offset INTEGER, fingerprint TEXT, state TEXT, result TEXT NOT NULL DEFAULT '',
            PRIMARY KEY(chapter,version,unit)
        );
        CREATE TABLE IF NOT EXISTS script_warnings (
            chapter INTEGER REFERENCES chapters(id) ON DELETE CASCADE, start INTEGER, end INTEGER,
            code TEXT, message TEXT, UNIQUE(chapter,start,end,code)
        );",
    )?;
    // Retirement looks up aliases once per character. Build the v12 index now
    // unless an existing index already supplies the lookup and archive order.
    let indexed = db
        .prepare(
            "SELECT 1 FROM pragma_index_list('aliases') AS i, pragma_index_info(i.name) AS c
             WHERE c.seqno=0 AND c.name='character' COLLATE NOCASE",
        )?
        .exists([])?;
    if !indexed {
        db.execute_batch("CREATE INDEX IF NOT EXISTS aliases_by_character ON aliases(character);")?;
    }
    retire_system_characters(db)?;
    db.execute_batch(
        "UPDATE spans SET
            segment_type=CASE WHEN segment_type<>'' THEN segment_type WHEN role='narrator' THEN 'narration' ELSE 'dialogue' END,
            speaker_id=CASE WHEN speaker_id<>'' THEN speaker_id WHEN role='narrator' THEN 'SYS_NARRATOR'
                WHEN character IS NOT NULL THEN coalesce((SELECT public_id FROM characters WHERE id=spans.character),'SYS_EXTRA_MALE')
                WHEN role='crowd' THEN 'SYS_CROWD' WHEN role='extra_female' THEN 'SYS_EXTRA_FEMALE' ELSE 'SYS_EXTRA_MALE' END,
            pov_type=CASE WHEN role='narrator' AND character IS NOT NULL AND pov_character_id IS NULL THEN 'first_person' ELSE pov_type END,
            pov_character_id=CASE WHEN role='narrator' AND character IS NOT NULL AND pov_character_id IS NULL
                THEN (SELECT public_id FROM characters WHERE id=spans.character) ELSE pov_character_id END
            WHERE segment_type='' OR speaker_id='';
        CREATE TRIGGER IF NOT EXISTS character_registry_insert AFTER INSERT ON characters BEGIN
            UPDATE characters SET public_id=CASE WHEN NEW.public_id='' THEN 'char_' || lower(hex(randomblob(16))) ELSE NEW.public_id END,
                novel_id=CASE WHEN NEW.novel_id='' THEN (SELECT value FROM settings WHERE name='novel_id') ELSE NEW.novel_id END
                WHERE id=NEW.id;
        END;
        CREATE TRIGGER IF NOT EXISTS span_script_insert AFTER INSERT ON spans
            WHEN NEW.segment_type='' OR NEW.speaker_id='' BEGIN
            UPDATE spans SET segment_type=CASE WHEN NEW.segment_type<>'' THEN NEW.segment_type
                    WHEN NEW.role='narrator' THEN 'narration' ELSE 'dialogue' END,
                speaker_id=CASE WHEN NEW.speaker_id<>'' THEN NEW.speaker_id WHEN NEW.role='narrator' THEN 'SYS_NARRATOR'
                    WHEN NEW.character IS NOT NULL THEN coalesce((SELECT public_id FROM characters WHERE id=NEW.character),'SYS_EXTRA_MALE')
                    WHEN NEW.role='crowd' THEN 'SYS_CROWD' WHEN NEW.role='extra_female' THEN 'SYS_EXTRA_FEMALE' ELSE 'SYS_EXTRA_MALE' END,
                pov_type=CASE WHEN NEW.role='narrator' AND NEW.character IS NOT NULL THEN 'first_person' ELSE NEW.pov_type END,
                pov_character_id=CASE WHEN NEW.role='narrator' AND NEW.character IS NOT NULL
                    THEN (SELECT public_id FROM characters WHERE id=NEW.character) ELSE NEW.pov_character_id END
                WHERE id=NEW.id;
        END;
        CREATE TRIGGER IF NOT EXISTS novel_id_immutable BEFORE UPDATE OF value ON settings
            WHEN OLD.name='novel_id' AND NEW.value<>OLD.value BEGIN
            SELECT RAISE(ABORT,'Novel ID is immutable'); END;
        CREATE TRIGGER IF NOT EXISTS novel_id_retained BEFORE DELETE ON settings
            WHEN OLD.name='novel_id' BEGIN SELECT RAISE(ABORT,'Novel ID is immutable'); END;",
    )?;
    Ok(())
}

fn retire_system_characters(db: &Connection) -> Result<()> {
    let groups = RegexSet::new([
        format!(r"\A(?:(?:{GROUP_PREFIXES}) )*(?:{GROUP_NOUNS})(?: of .+)?\z"),
        r"\A.+ (?:and|&) (?:(?:his|her|their) )?(?:friends|classmates|companions|others)\z".into(),
        r"\A(?:a |the )?(?:group|crowd|chorus) of .+\z".into(),
        r"\A(?:nhóm|một nhóm|đám|một đám|các|những) (?:học sinh|sinh viên|nam sinh|nữ sinh|bạn|người|binh lính|lính|trẻ em|giọng nói|dân làng)(?: .+)?\z".into(),
        r"\A(?:class (?:[0-9]+[- ]?[a-z]?|[a-z])|クラス[0-9a-z]+)\z".into(),
        format!(r"\A(?:{GROUP_NOUNS}) (?:and|&) (?:{GROUP_NOUNS})\z"),
        r"\A.+ và (?:các bạn|bạn bè|đồng bọn)\z".into(),
    ])?;
    let mut stmt = db.prepare("SELECT id,name,public_id FROM characters")?;
    let characters = stmt
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<(i64, String, String)>>>()?;
    for (id, name, public_id) in characters {
        if let Some((system, role)) = system_role(&name, &groups) {
            retire(db, id, &public_id, system, role)?;
        } else {
            let mut stmt = db.prepare("SELECT name,folded FROM aliases WHERE character=?")?;
            let mut rows = stmt.query([id])?;
            let mut retired = Vec::new();
            while let Some(row) = rows.next()? {
                let name: String = row.get(0)?;
                if system_role(&name, &groups).is_some() {
                    retired.push((name, row.get::<_, String>(1)?));
                }
            }
            if !retired.is_empty() {
                save_archive(db, format!("registry_legacy_aliases:{id}"), &json!(retired))?;
                for (_, folded) in retired {
                    db.execute(
                        "DELETE FROM aliases WHERE character=? AND folded=?",
                        params![id, folded],
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn save_archive(db: &Connection, name: String, value: &Value) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO settings(name,value) VALUES (?,?)",
        params![name, serde_json::to_string(value)?],
    )?;
    Ok(())
}

fn records<P: rusqlite::Params>(db: &Connection, query: &str, args: P) -> Result<Vec<Value>> {
    let mut stmt = db.prepare(query)?;
    let columns = stmt.column_names().map(String::from).collect::<Vec<_>>();
    let mut rows = stmt.query(args)?;
    let mut records = Vec::new();
    while let Some(row) = rows.next()? {
        let mut values = Map::new();
        for (index, column) in columns.iter().enumerate() {
            let value = match row.get_ref(index)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(value) => json!(value),
                ValueRef::Real(value) => Value::from(
                    serde_json::Number::from_f64(value)
                        .context("Invalid JSON number in legacy registry")?,
                ),
                ValueRef::Text(bytes) => json!(std::str::from_utf8(bytes)?),
                ValueRef::Blob(_) => anyhow::bail!("Unexpected binary value in legacy registry"),
            };
            values.insert(column.clone(), value);
        }
        records.push(Value::Object(values));
    }
    Ok(records)
}

fn retire(db: &Connection, id: i64, identity: &str, system: &str, role: &str) -> Result<()> {
    let voice = format!("character:{id}");
    let archive = json!({
        "character": records(db, "SELECT * FROM characters WHERE id=?", [id])?,
        "aliases": records(db, "SELECT * FROM aliases WHERE character=?", [id])?,
        "voices": records(db, "SELECT * FROM voices WHERE role=?", [&voice])?,
        "rules": records(db, "SELECT * FROM address_rules WHERE speaker=? OR target=?", [id, id])?,
        "suggestions": records(db, "SELECT * FROM suggestions WHERE source=? OR target=?", [id, id])?,
        "rejections": records(db, "SELECT * FROM suggestion_rejections WHERE first=? OR second=?", [id, id])?,
    });
    save_archive(db, format!("registry_legacy_character:{id}"), &archive)?;
    db.execute("UPDATE audio SET current=0 WHERE chapter IN (
        SELECT chapter FROM spans WHERE character=? OR addressee=? OR speaker_id=? OR pov_character_id=?)", params![id, id, identity, identity])?;
    db.execute(
        "UPDATE translations SET stale=1 WHERE edited IS NULL AND span IN (
        SELECT id FROM spans WHERE character=? OR addressee=?)",
        [id, id],
    )?;
    db.execute(
        "UPDATE spans SET role=?,character=NULL,speaker_id=?,
        segment_type=CASE WHEN ?='narrator' THEN 'narration' ELSE 'dialogue' END,
        pov_type='third_person',pov_character_id=NULL WHERE character=?",
        params![role, system, role, id],
    )?;
    if system == "SYS_NARRATOR" {
        db.execute("UPDATE spans SET role=CASE WHEN segment_type='dialogue' THEN 'review' ELSE role END,
            character=CASE WHEN segment_type='dialogue' THEN NULL ELSE character END, speaker_id=? WHERE speaker_id=?", [system, identity])?;
    } else {
        db.execute(
            "UPDATE spans SET speaker_id=? WHERE speaker_id=?",
            [system, identity],
        )?;
    }
    db.execute(
        "UPDATE spans SET pov_type='third_person',pov_character_id=NULL WHERE pov_character_id=?",
        [identity],
    )?;
    let listener = if system == "SYS_CROWD" {
        "group"
    } else {
        "unknown"
    };
    db.execute(
        "UPDATE spans SET addressee_kind=?,addressee=NULL WHERE addressee=?",
        params![listener, id],
    )?;
    db.execute("DELETE FROM address_rules WHERE speaker=?", [id])?;
    db.execute(
        "UPDATE OR IGNORE address_rules SET target_kind=?,target=NULL WHERE target=?",
        params![listener, id],
    )?;
    db.execute("DELETE FROM address_rules WHERE target=?", [id])?;
    db.execute(
        "INSERT OR IGNORE INTO voices(engine,version,role,model,voice,locked)
        SELECT engine,version,?,model,voice,locked FROM voices WHERE role=?",
        [role, &voice],
    )?;
    db.execute("DELETE FROM voices WHERE role=?", [&voice])?;
    db.execute(
        "DELETE FROM suggestions WHERE source=? OR target=?",
        [id, id],
    )?;
    db.execute(
        "DELETE FROM suggestion_rejections WHERE first=? OR second=?",
        [id, id],
    )?;
    db.execute("DELETE FROM aliases WHERE character=?", [id])?;
    db.execute("DELETE FROM characters WHERE id=?", [id])?;

    remap_chunks(db, identity, system)
}

fn may_contain_id(result: ValueRef<'_>, identity: &str) -> bool {
    let Ok(text) = result.as_str() else {
        // Let the typed read report invalid UTF-8 and non-text values as before.
        return true;
    };
    // Without JSON escapes, every decoded string occurs verbatim in the input.
    text.contains('\\') || text.contains(identity)
}

fn remap_chunks(db: &Connection, identity: &str, system: &str) -> Result<()> {
    let mut stmt = db.prepare("SELECT rowid,result FROM script_chunks")?;
    let mut rows = stmt.query([])?;
    let mut chunks = Vec::new();
    while let Some(row) = rows.next()? {
        let rowid: i64 = row.get(0)?;
        if may_contain_id(row.get_ref(1)?, identity) {
            chunks.push((rowid, row.get::<_, String>(1)?));
        }
    }
    for (rowid, result) in chunks {
        if let Ok(mut value) = serde_json::from_str(&result)
            && remap(&mut value, identity, system)
        {
            db.execute(
                "UPDATE script_chunks SET result=? WHERE rowid=?",
                params![serde_json::to_string(&value)?, rowid],
            )?;
        }
    }
    Ok(())
}

fn remap(value: &mut Value, identity: &str, system: &str) -> bool {
    let mut changed = false;
    match value {
        Value::Array(items) => {
            for item in items {
                changed |= remap(item, identity, system);
            }
        }
        Value::Object(items) => {
            for (key, item) in items {
                if matches!(
                    key.as_str(),
                    "speaker_id" | "pov_character_id" | "canonical_id" | "addressee_id"
                ) && item.as_str() == Some(identity)
                {
                    *item = json!(system);
                    changed = true;
                } else {
                    changed |= remap(item, identity, system);
                }
            }
        }
        _ => (),
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_filter_skips_only_unambiguous_misses() {
        let plain = ValueRef::Text(br#"{"speaker_id":"char_91"}"#);
        assert!(!may_contain_id(plain, "char_4"));
        assert!(may_contain_id(plain, "char_91"));
        assert!(may_contain_id(plain, "char_9"));
        assert!(may_contain_id(plain, ""));
        let escaped = ValueRef::Text(br#"{"speaker_id":"char_\u0039"}"#);
        assert!(may_contain_id(escaped, "char_9"));
    }

    #[test]
    fn chunk_remaps_resolve_escaped_ids_and_preserve_write_order() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            r#"CREATE TABLE script_chunks(result TEXT);
            INSERT INTO script_chunks VALUES
                (' {"nested":[{"speak\u0065r_id":"char_\u0039"}]} '),
                (' {"speaker_id":"char_91", "text":"char_9"} '),
                (' {"canonical_id":"char_9", "canonical_id":null} '),
                (' {"addressee_id":"char_9" '),
                (' {"pov_character_id":"char_4"} ');
            CREATE TABLE writes(id INTEGER, result TEXT);
            CREATE TRIGGER observe AFTER UPDATE ON script_chunks BEGIN
                INSERT INTO writes VALUES (NEW.rowid, NEW.result);
            END;"#,
        )?;
        remap_chunks(&db, "char_9", "SYS_CROWD")?;
        remap_chunks(&db, "SYS_CROWD", "SYS_NARRATOR")?;
        let writes = db
            .prepare("SELECT id,result FROM writes ORDER BY rowid")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(i64, String)>>>()?;
        let expected = ["SYS_CROWD", "SYS_NARRATOR"].map(|id| {
            let result = json!({"nested": [{"speaker_id": id}]});
            (1, result.to_string())
        });
        assert_eq!(writes, expected);
        Ok(())
    }

    #[test]
    fn chunk_remaps_validate_all_rows_before_writing() -> Result<()> {
        for bad in [
            "(2,NULL)",
            "(2,x'41')",
            "(2,CAST(x'80' AS TEXT))",
            "('bad','{}')",
        ] {
            let db = Connection::open_in_memory()?;
            let original = r#"{"speaker_id":"char_9"}"#;
            db.execute_batch("CREATE TABLE script_chunks(rowid, result);")?;
            db.execute("INSERT INTO script_chunks VALUES (1,?)", [original])?;
            db.execute_batch(&format!("INSERT INTO script_chunks VALUES {bad}"))?;
            let error = remap_chunks(&db, "char_9", "SYS_CROWD").unwrap_err();
            assert!(error.is::<rusqlite::Error>());
            let query = "SELECT result FROM script_chunks WHERE rowid=1";
            let saved: String = db.query_row(query, [], |row| row.get(0))?;
            assert_eq!(saved, original);
        }
        Ok(())
    }
}
