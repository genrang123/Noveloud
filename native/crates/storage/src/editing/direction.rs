//! A script edit is bound to one active chapter, version and exact text revision.
use super::{
    Demo, Profile, active_run,
    directory::{editable_identity, profiles},
    read_db,
};
use crate::Book;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};

pub(super) mod address;
pub use address::{AddressScope, AddressTerms};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectionDraft {
    /// A public character ID or a system speaker ID.
    pub speaker: String,
    /// A public character ID, unknown, self or group.
    pub listener: String,
    pub emotion: String,
    pub pause: String,
    /// Pauses strictly inside this passage, as character offsets from its start.
    /// Omitting an existing offset removes that pause.
    pub interior: Vec<(usize, String)>,
    pub chapter_pov: bool,
}
#[derive(Debug, PartialEq, Eq)]
struct Span {
    id: i64,
    start: i64,
    end: i64,
    role: String,
    kind: String,
    speaker: String,
    character: Option<i64>,
    listener: String,
    emotion: String,
    pov: Option<String>,
    pov_type: String,
    manual: bool,
    pov_manual: bool,
    listener_manual: bool,
}
#[derive(Debug, PartialEq, Eq)]
struct Revision {
    people: Vec<Profile>,
    address: Option<address::Pair>,
    spans: Vec<Span>,
    production: String,
    source: String,
    translation: Option<(Option<String>, Option<String>, bool)>,
    chapter_pov: Option<(String, Option<String>)>,
    pause: String,
    interior: Vec<(usize, String)>,
}
struct Target {
    book: Book,
    chapter: i64,
    span: i64,
    edition: String,
    original: bool,
}
pub struct Direction {
    target: Target,
    revision: Revision,
    pub text: String,
    unit: i64,
    end: i64,
    initial: DirectionDraft,
}

fn read_spans(db: &Connection, chapter: i64) -> Result<Vec<Span>> {
    let mut stmt = db.prepare(
        "SELECT s.id,s.start,s.end,s.role,s.segment_type,s.speaker_id,s.character,
        CASE WHEN s.addressee_kind='character' THEN l.public_id ELSE s.addressee_kind END,
        s.emotion,s.pov_character_id,s.pov_type,s.manual,s.pov_manual,s.addressee_manual
        FROM spans s LEFT JOIN characters l ON l.id=s.addressee WHERE s.chapter=? ORDER BY s.start",
    )?;
    Ok(stmt
        .query_map([chapter], |r| {
            Ok(Span {
                id: r.get(0)?,
                start: r.get(1)?,
                end: r.get(2)?,
                role: r.get(3)?,
                kind: r.get(4)?,
                speaker: r.get(5)?,
                character: r.get(6)?,
                listener: r.get(7)?,
                emotion: r.get(8)?,
                pov: r.get(9)?,
                pov_type: r.get(10)?,
                manual: r.get(11)?,
                pov_manual: r.get(12)?,
                listener_manual: r.get(13)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}
impl Target {
    fn version(&self) -> &str {
        if self.original {
            "original"
        } else {
            &self.edition
        }
    }
    fn read(self, db: &Connection, workspace: &Path) -> Result<Direction> {
        let production = editable_identity(db, &self.book, workspace)?;
        let people = profiles(db)?;
        let source: String = db.query_row(
            "SELECT text FROM active_chapters WHERE id=? AND included=1",
            [self.chapter],
            |r| r.get(0),
        )?;
        let spans = read_spans(db, self.chapter)?;
        let row = spans
            .iter()
            .find(|s| s.id == self.span)
            .context("Passage changed")?;
        ensure!(
            matches!(
                row.kind.as_str(),
                "dialogue" | "inner_thought" | "narration"
            ),
            "Invalid passage type"
        );
        let chapter_pov = db
            .query_row(
                "SELECT pov_type,pov_character_id FROM chapter_povs WHERE chapter=?",
                [self.chapter],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let translation = db
            .query_row(
                "SELECT generated,edited,stale FROM translations WHERE span=? AND language=?",
                params![self.span, self.edition],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get(2)?,
                    ))
                },
            )
            .optional()?;
        let text = if self.original {
            reader_core::Source::new(&source)
                .range(usize::try_from(row.start)?, usize::try_from(row.end)?)
                .context("Invalid span")?
                .to_owned()
        } else {
            translation
                .as_ref()
                .and_then(|(g, e, _)| e.as_ref().or(g.as_ref()))
                .context("Missing translation")?
                .clone()
        };
        let end = i64::try_from(text.trim_end().chars().count())?;
        ensure!(end > 0, "Empty passage");
        let unit = if self.original { row.start } else { row.id };
        let mut query=db.prepare("SELECT level FROM reading_pauses WHERE chapter=?1 AND version=?2 AND ((?2='original' AND unit+offset=?3+?4) OR (unit=?3 AND offset=?4))")?;
        let mut hits = query.query(params![self.chapter, self.version(), unit, end])?;
        let pause = hits
            .next()?
            .map(|r| r.get::<_, String>(0))
            .transpose()?
            .unwrap_or_default();
        ensure!(hits.next()?.is_none(), "Ambiguous pause");
        let mut interior = Vec::new();
        let mut signs = db.prepare(
            "SELECT CASE WHEN ?2='original' THEN unit+offset-?3 ELSE offset END,level
             FROM reading_pauses WHERE chapter=?1 AND version=?2 AND
             ((?2='original' AND unit+offset>?3 AND unit+offset<?3+?4) OR
              (?2<>'original' AND unit=?3 AND offset>0 AND offset<?4))
             ORDER BY 1",
        )?;
        let end_len = usize::try_from(end)?;
        let mut rows = signs.query(params![self.chapter, self.version(), unit, end])?;
        while let Some(hit) = rows.next()? {
            let offset = hit.get::<_, i64>(0)?;
            let level = hit.get::<_, String>(1)?;
            let relative = usize::try_from(offset)?;
            ensure!(relative > 0 && relative < end_len, "Invalid pause offset");
            ensure!(
                interior.last().is_none_or(|(last, _)| *last < relative),
                "Ambiguous pause"
            );
            interior.push((relative, level));
        }
        let speaker = if row.kind == "dialogue" {
            row.speaker.clone()
        } else {
            row.pov.clone().unwrap_or_else(|| "SYS_NARRATOR".into())
        };
        let initial = DirectionDraft {
            speaker,
            listener: row.listener.clone(),
            emotion: row.emotion.clone(),
            pause: pause.clone(),
            interior: interior.clone(),
            chapter_pov: false,
        };
        let address = address::Pair::read(db, &self, row)?;
        Ok(Direction {
            target: self,
            revision: Revision {
                people,
                address,
                spans,
                source,
                production,
                translation,
                chapter_pov,
                pause,
                interior,
            },
            text,
            unit,
            end,
            initial,
        })
    }
}
impl Book {
    pub fn direction(
        &self,
        workspace: &Path,
        chapter: i64,
        span: i64,
        edition: &str,
    ) -> Result<Direction> {
        ensure!(
            self.can_direct(workspace) && self.languages.iter().any(|s| s == edition),
            "Read-only library"
        );
        self.validate_active()?;
        let c = self
            .chapters
            .iter()
            .find(|c| c.id == chapter)
            .context("Unknown chapter")?;
        let original =
            edition == "original" || c.source_language.split('-').next() == Some(edition);
        let target = Target {
            book: self.clone(),
            chapter,
            span,
            edition: edition.into(),
            original,
        };
        read_db(&self.output.join("project.db"), |db| {
            target.read(db, workspace)
        })
    }
}
impl Direction {
    pub fn people(&self) -> &[Profile] {
        &self.revision.people
    }
    pub fn draft(&self) -> DirectionDraft {
        self.initial.clone()
    }
    pub fn dialogue(&self) -> bool {
        self.row().kind == "dialogue"
    }
    /// Absolute character bounds of every analyzed passage in this chapter.
    pub fn passages(&self) -> Vec<(i64, i64)> {
        self.revision
            .spans
            .iter()
            .map(|s| (s.start, s.end))
            .collect()
    }
    pub fn current_passage(&self) -> (i64, i64) {
        let row = self.row();
        (row.start, row.end)
    }
    fn row(&self) -> &Span {
        self.revision
            .spans
            .iter()
            .find(|s| s.id == self.target.span)
            .expect("validated passage")
    }
    fn person(&self, id: &str) -> Result<i64> {
        self.people()
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.internal)
            .context("Unknown character")
    }
    pub fn save(&self, workspace: &Path, draft: DirectionDraft) -> Result<Option<PathBuf>> {
        self.write(workspace, |db, editor| self.apply(db, editor, draft))
    }
    fn write(
        &self,
        workspace: &Path,
        apply: impl FnOnce(&Connection, &Demo) -> Result<Option<PathBuf>>,
    ) -> Result<Option<PathBuf>> {
        let t = &self.target;
        let book = &t.book;
        let editor = Demo {
            root: book.project_root()?.to_path_buf(),
            output: book.output.clone(),
            native_id: Some(
                book.native_id(workspace)
                    .context("Read-only library")?
                    .into(),
            ),
        };
        let _lock = editor.lock()?;
        ensure!(
            active_run(&editor.root)? == (book.run, Some(book.title.clone())),
            "Project version changed"
        );
        let check = |db: &Connection| {
            ensure!(
                editable_identity(db, book, workspace)? == self.revision.production,
                "Project version changed"
            );
            Ok(())
        };
        editor.write(&editor.output.join("project.db"), check, |db| {
            let current = Target {
                book: book.clone(),
                chapter: t.chapter,
                span: t.span,
                edition: t.edition.clone(),
                original: t.original,
            }
            .read(db, workspace)?;
            ensure!(current.revision == self.revision, "Passage changed");
            apply(db, &editor)
        })
    }
    fn apply(
        &self,
        db: &Connection,
        editor: &Demo,
        mut draft: DirectionDraft,
    ) -> Result<Option<PathBuf>> {
        let t = &self.target;
        draft.interior.sort_by_key(|(offset, _)| *offset);
        if draft == self.initial {
            return Ok(None);
        }
        ensure!(
            matches!(draft.pause.as_str(), "" | "shorter" | "longer"),
            "Invalid pause"
        );
        let end = usize::try_from(self.end)?;
        let mut interior = std::collections::BTreeMap::new();
        for (offset, level) in &draft.interior {
            ensure!(
                *offset > 0 && *offset < end && matches!(level.as_str(), "shorter" | "longer"),
                "Invalid pause"
            );
            ensure!(
                interior.insert(*offset, level.clone()).is_none(),
                "Ambiguous pause"
            );
        }
        let speaker_changed = draft.speaker != self.initial.speaker;
        let listener_changed = draft.listener != self.initial.listener;
        let mood_changed = draft.emotion != self.initial.emotion;
        ensure!(
            !mood_changed
                || matches!(
                    draft.emotion.as_str(),
                    "neutral" | "happy" | "angry" | "sad"
                ),
            "Invalid emotion"
        );
        let backup = if self.dialogue() {
            ensure!(!draft.chapter_pov, "Dialogue has no narrator");
            let (role, character) = match draft.speaker.as_str() {
                "SYS_CROWD" => ("crowd", None),
                "SYS_EXTRA_MALE" => ("extra_male", None),
                "SYS_EXTRA_FEMALE" => ("extra_female", None),
                id => ("character", Some(self.person(id)?)),
            };
            let (kind, listener) = match draft.listener.as_str() {
                k @ ("unknown" | "self" | "group") => (k, None),
                id => ("character", Some(self.person(id)?)),
            };
            ensure!(
                listener.is_none() || listener != character,
                "Use self for this listener"
            );
            let backup = editor.backup(db)?;
            db.execute("UPDATE spans SET role=?,character=?,speaker_id=?,manual=manual OR ?,
                    addressee_kind=?,addressee=?,addressee_manual=addressee_manual OR ?,emotion=? WHERE id=?",
                    params![role,character,draft.speaker,speaker_changed,kind,listener,listener_changed,draft.emotion,t.span])?;
            if speaker_changed || listener_changed {
                // Keep the actual translation and all receipts. A generated line may
                // need different pronouns. Never silently replace manual wording.
                db.execute("UPDATE translations SET stale=1 WHERE span=? AND edited IS NULL AND language<>? AND NOT EXISTS(SELECT 1 FROM translation_origins o WHERE o.span=translations.span AND o.language=translations.language AND origin='source_copy')",params![t.span,"original"])?;
                db.execute("DELETE FROM scene_results WHERE span=?", [t.span])?;
                db.execute("DELETE FROM script_warnings WHERE chapter=? AND start=? AND end=? AND
                        ((? AND code IN ('dialogue_narrator_speaker','invalid_speaker_id')) OR (? AND code='invalid_addressee_id'))",
                        params![t.chapter,self.row().start,self.row().end,speaker_changed,listener_changed])?;
            }
            backup
        } else {
            ensure!(!listener_changed && !mood_changed, "Invalid narration");
            let person = if draft.speaker == "SYS_NARRATOR" {
                None
            } else {
                Some(self.person(&draft.speaker)?)
            };
            let backup = editor.backup(db)?;
            if speaker_changed || draft.chapter_pov {
                ensure!(draft.chapter_pov || !self.row().manual, "Manual speaker");
                self.pov(db, &draft, person)?;
            }
            backup
        };
        if mood_changed {
            db.execute(
                "INSERT INTO settings(name,value) VALUES('native_emotion:'||?,?)
                 ON CONFLICT(name) DO UPDATE SET value=excluded.value",
                params![t.span, draft.emotion],
            )?;
        }
        if speaker_changed || mood_changed || draft.chapter_pov {
            db.execute("UPDATE audio SET current=0 WHERE chapter=?", [t.chapter])?;
        } else if listener_changed {
            db.execute("UPDATE audio SET current=0 WHERE chapter=? AND version IN (SELECT language FROM translations WHERE span=? AND stale=1)",params![t.chapter,t.span])?;
        }
        if draft.pause != self.initial.pause {
            let key = params![t.chapter, t.version(), self.unit, self.end];
            db.execute(
                "DELETE FROM reading_pauses WHERE chapter=?1 AND version=?2 AND ((?2='original' AND unit+offset=?3+?4) OR (unit=?3 AND offset=?4))",
                key,
            )?;
            if !draft.pause.is_empty() {
                db.execute("INSERT INTO reading_pauses(chapter,version,unit,offset,level) VALUES(?,?,?,?,?)",params![t.chapter,t.version(),self.unit,self.end,draft.pause])?;
            }
        }
        let prior: std::collections::BTreeMap<usize, String> =
            self.initial.interior.iter().cloned().collect();
        let interior_changed = prior != interior;
        if interior_changed {
            let mut offsets: Vec<usize> = prior.keys().chain(interior.keys()).copied().collect();
            offsets.sort_unstable();
            offsets.dedup();
            for offset in offsets {
                let old = prior.get(&offset);
                let new = interior.get(&offset);
                if old == new {
                    continue;
                }
                let relative = i64::try_from(offset)?;
                if t.version() == "original" {
                    db.execute(
                        "DELETE FROM reading_pauses WHERE chapter=? AND version='original' AND unit+offset=?",
                        params![t.chapter, self.unit + relative],
                    )?;
                } else {
                    db.execute(
                        "DELETE FROM reading_pauses WHERE chapter=? AND version=? AND unit=? AND offset=?",
                        params![t.chapter, t.version(), self.unit, relative],
                    )?;
                }
                if let Some(level) = new {
                    db.execute(
                        "INSERT INTO reading_pauses(chapter,version,unit,offset,level) VALUES(?,?,?,?,?)",
                        params![t.chapter, t.version(), self.unit, relative, level],
                    )?;
                }
            }
        }
        if draft.pause != self.initial.pause || interior_changed {
            db.execute(
                "UPDATE audio SET current=0 WHERE chapter=? AND (version=? OR version=?)",
                params![t.chapter, t.version(), t.edition],
            )?;
        }
        Ok(Some(backup))
    }
    fn pov(&self, db: &Connection, draft: &DirectionDraft, person: Option<i64>) -> Result<()> {
        write_pov(
            db,
            self.target.chapter,
            (!draft.chapter_pov).then_some(self.target.span),
            &draft.speaker,
            person,
        )
    }
}

/// Apply chapter defaults after per-passage overrides so manual rows always win.
pub(super) fn write_pov(
    db: &Connection,
    chapter: i64,
    single: Option<i64>,
    speaker_id: &str,
    person: Option<i64>,
) -> Result<()> {
    let pov_type = if person.is_some() {
        "first_person"
    } else {
        "third_person"
    };
    let identity = person.map(|_| speaker_id);
    if single.is_none() {
        ensure!(!db.prepare("SELECT 1 FROM volume_prescans p JOIN chapters c ON c.volume_id=p.volume_id AND c.run_number=p.run_number WHERE c.id=? AND p.state='done'")?.exists([chapter])?,"Existing prescan");
        db.execute("INSERT INTO chapter_povs(chapter,pov_type,pov_character_id) VALUES(?,?,?) ON CONFLICT(chapter) DO UPDATE SET pov_type=excluded.pov_type,pov_character_id=excluded.pov_character_id",params![chapter,pov_type,identity])?;
        db.execute("INSERT OR REPLACE INTO settings(name,value) VALUES('native_chapter_pov:'||?,'manual-v1')",[chapter])?;
    }
    for row in &read_spans(db, chapter)? {
        if !matches!(row.kind.as_str(), "narration" | "inner_thought")
            || (if single.is_none() {
                row.manual || row.pov_manual
            } else {
                Some(row.id) != single
            })
        {
            continue;
        }
        let independent_thought = row.kind == "inner_thought"
            && person.is_none()
            && row.role == "character"
            && row.pov.as_ref() != Some(&row.speaker);
        let (actor, speaker) = if independent_thought {
            (row.character, row.speaker.as_str())
        } else {
            (person, speaker_id)
        };
        let role = if row.kind == "inner_thought" && actor.is_some() {
            "character"
        } else {
            "narrator"
        };
        if row.speaker != speaker
            || row.pov_type != pov_type
            || row.pov.as_deref() != identity
            || row.role != role
            || row.character != actor
        {
            db.execute("UPDATE translations SET stale=1 WHERE span=? AND edited IS NULL AND language<>'original' AND NOT EXISTS(SELECT 1 FROM translation_origins o WHERE o.span=translations.span AND o.language=translations.language AND o.origin='source_copy')",[row.id])?;
            db.execute("DELETE FROM scene_results WHERE span=?", [row.id])?;
            db.execute("UPDATE audio SET current=0 WHERE chapter=?", [chapter])?;
        }
        db.execute("UPDATE spans SET role=?,character=?,speaker_id=?,pov_type=?,pov_character_id=?,pov_manual=? WHERE id=?",params![role,actor,speaker,pov_type,identity,single.is_some(),row.id])?;
        db.execute("DELETE FROM script_warnings WHERE chapter=? AND start=? AND end=? AND code IN ('unresolved_pov','invalid_pov_id')",params![chapter,row.start,row.end])?;
    }
    Ok(())
}
