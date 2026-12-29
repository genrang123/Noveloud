//! User-selected delivery on a Native analysis. Span IDs belong to one production only.
use super::{hash_text, setting};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};

#[cfg(test)]
mod tests;

#[derive(Debug, PartialEq, Eq, Clone)]
struct Passage {
    chapter: i64,
    start: i64,
    end: i64,
    kind: String,
}

impl Passage {
    fn read(row: &rusqlite::Row<'_>) -> Result<Self> {
        let p = Self {
            chapter: row.get(0)?,
            start: row.get(1)?,
            end: row.get(2)?,
            kind: row.get(3)?,
        };
        ensure!(p.start >= 0 && p.end > p.start, "Invalid reading passage");
        Ok(p)
    }
}

#[derive(Debug, PartialEq, Eq, Clone)]
struct Pause {
    passage: Passage,
    original: bool,
    offset: i64,
    level: String,
    // End pauses follow the end of a new translation. Interior offsets are
    // meaningful only for the exact text that the user heard when editing.
    wording: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Clone, Default)]
pub(super) struct ReadingEdits {
    emotions: Vec<(Passage, String)>,
    pauses: Vec<Pause>,
}

impl ReadingEdits {
    pub(super) fn read(db: &Connection, language: &str) -> Result<Self> {
        let mut edits = Self::default();
        // Automatic emotions on older books have no provenance. Only copy
        // explicit choices, including a user changing a mood back to neutral.
        let mut stmt = db.prepare(
            "SELECT c.id,s.start,s.end,s.segment_type,s.emotion,m.value
             FROM settings m LEFT JOIN spans s ON s.id=CAST(substr(m.name,length('native_emotion:')+1) AS INTEGER)
               AND m.name='native_emotion:'||s.id
             LEFT JOIN active_chapters c ON c.id=s.chapter AND c.included=1
             WHERE m.name GLOB 'native_emotion:*' ORDER BY m.name",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let p = Passage::read(row)?;
            let mood: String = row.get(4)?;
            ensure!(
                p.kind == "dialogue"
                    && mood == row.get::<_, String>(5)?
                    && matches!(mood.as_str(), "happy" | "angry" | "sad" | "neutral"),
                "Invalid manual emotion"
            );
            edits.emotions.push((p, mood));
        }
        // Native stores original units as Unicode source offsets, and
        // translation units as old span IDs. The two domains can overlap.
        // Resolve the active ID per pause so SQLite needn't materialize every
        // chapter's text. Keep unmatched pauses for validation below.
        let mut stmt = db.prepare(
            "SELECT s.chapter,s.start,s.end,s.segment_type,p.version,p.offset,p.level,
                    CASE WHEN p.version='original' THEN substr(c.text,s.start+1,s.end-s.start)
                         ELSE coalesce(t.edited,t.generated) END
             FROM reading_pauses p
             LEFT JOIN chapters c ON c.id=(SELECT id FROM active_chapters WHERE id=p.chapter AND included=1)
             LEFT JOIN spans original ON p.version='original' AND original.chapter=c.id AND original.start=p.unit
             LEFT JOIN spans s ON s.chapter=c.id AND s.id=CASE WHEN p.version='original' THEN original.id ELSE p.unit END
             LEFT JOIN translations t ON t.span=s.id AND t.language=p.version
             WHERE p.version IN ('original',?) ORDER BY p.chapter,p.version,p.unit,p.offset",
        )?;
        let mut rows = stmt.query([language])?;
        while let Some(row) = rows.next()? {
            let passage = Passage::read(row)?;
            let original = row.get::<_, String>(4)? == "original";
            let offset = row.get::<_, i64>(5)?;
            let level: String = row.get(6)?;
            let text: String = row.get(7)?;
            let text = text.trim_end();
            let end = i64::try_from(text.chars().count())?;
            ensure!(
                offset > 0 && offset <= end && matches!(level.as_str(), "shorter" | "longer"),
                "Invalid reading pause"
            );
            edits.pauses.push(Pause {
                passage,
                original,
                offset,
                level,
                wording: (!original && offset != end).then(|| hash_text(text)),
            });
        }
        Ok(edits)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.emotions.is_empty() && self.pauses.is_empty()
    }

    // Called inside the same savepoint as role and address changes. The new
    // production already has its manual translations at this point.
    pub(super) fn apply(&self, db: &Connection, language: &str, source: &str) -> Result<usize> {
        let mut find = db.prepare(
            "SELECT s.id,coalesce(t.edited,t.generated) FROM spans s
             JOIN active_chapters c ON c.id=s.chapter AND c.included=1
             LEFT JOIN translations t ON t.span=s.id AND t.language=?
             WHERE s.chapter=? AND s.start=? AND s.end=? AND s.segment_type=?",
        )?;
        let mut resolve = |p: &Passage| -> Result<(i64, Option<String>)> {
            find.query_row(params![language, p.chapter, p.start, p.end, p.kind], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .context("Reading passage changed")
        };
        for (p, mood) in &self.emotions {
            let (id, _) = resolve(p)?;
            let key = format!("native_emotion:{id}");
            ensure!(setting(db, &key)?.is_none(), "Emotion already edited");
            db.execute(
                "INSERT INTO settings(name,value) VALUES(?,?)",
                params![key, mood],
            )?;
            db.execute("UPDATE spans SET emotion=? WHERE id=?", params![mood, id])?;
            db.execute("UPDATE audio SET current=0 WHERE chapter=?", [p.chapter])?;
        }
        for pause in &self.pauses {
            let p = &pause.passage;
            let (id, text) = resolve(p)?;
            let (version, unit, offset, edition) = if pause.original {
                ("original", p.start, pause.offset, source)
            } else {
                let text = text.context("Missing translation for reading pause")?;
                let text = text.trim_end();
                let offset = if let Some(digest) = &pause.wording {
                    ensure!(
                        hash_text(text) == *digest,
                        "Translation changed at interior pause"
                    );
                    pause.offset
                } else {
                    i64::try_from(text.chars().count())?
                };
                ensure!(offset > 0, "Empty translated passage");
                (language, id, offset, language)
            };
            db.execute(
                "INSERT INTO reading_pauses(chapter,version,unit,offset,level) VALUES(?,?,?,?,?)",
                params![p.chapter, version, unit, offset, pause.level],
            )?;
            db.execute(
                "UPDATE audio SET current=0 WHERE chapter=? AND version IN (?,?)",
                params![p.chapter, version, edition],
            )?;
        }
        Ok(self.emotions.len() + self.pauses.len())
    }
}
