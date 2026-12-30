//! Read approved wording and directions for a fresh Native production.
mod reading;
use super::{Demo, directory::editable_identity, native_edition, read_db, setting};
use crate::Book;
use anyhow::{Context, Result, ensure};
use reader_script::identities::name_key;
use rusqlite::{Connection, Transaction, params};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
};

#[derive(PartialEq, Eq)]
pub struct TranslationEdits {
    pub production: String,
    /// Chapter ID and half-open Unicode offsets, never insertion order or span ID.
    pub wording: BTreeMap<(i64, i64, i64), String>,
}

fn sources(db: &Connection) -> Result<Vec<String>> {
    let hashes = db
        .prepare("SELECT source_sha256 FROM volumes ORDER BY id")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(
        !hashes.is_empty()
            && hashes
                .iter()
                .all(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())),
        "Missing source hash"
    );
    ensure!(!db.prepare("SELECT 1 FROM volumes v WHERE NOT EXISTS(SELECT 1 FROM volume_runs WHERE volume_id=v.id AND number=1 AND active=1) OR EXISTS(SELECT 1 FROM volume_runs WHERE volume_id=v.id AND number<>1 AND active=1)")?.exists([])?, "Expected the first version of every volume");
    Ok(hashes)
}

impl Book {
    /// Copy archived Native sources in catalog order. Never follow a path supplied
    /// by the catalog outside the known source directory, even in a copied project.
    pub fn stage_sources(&self, workspace: &Path, dest: &Path) -> Result<Vec<std::path::PathBuf>> {
        use super::{check_path, check_single_link, held_file};
        use sha2::{Digest, Sha256};
        use std::fs;
        ensure!(
            self.native_id(workspace).is_some() && self.run >= 1,
            "Select a Native book"
        );
        self.validate_active()?;
        let dir = self.output.join("source");
        for p in dir.ancestors() {
            check_path(p)?;
        }
        read_db(&self.output.join("project.db"), |db| {
            let hashes = sources(db)?;
            let mut query =
                db.prepare("SELECT id,source_name,source_path FROM volumes ORDER BY id")?;
            let mut rows = query.query([])?;
            let mut paths = Vec::new();
            for (i, hash) in hashes.iter().enumerate() {
                let row = rows.next()?.context("Missing volume")?;
                let id = row.get::<_, i64>(0)?;
                let name = row.get::<_, String>(1)?;
                let relative = row.get::<_, String>(2)?.replace('\\', "/");
                let ext = Path::new(&name)
                    .extension()
                    .and_then(|s| s.to_str())
                    .context("Missing extension")?
                    .to_ascii_lowercase();
                ensure!(
                    id == i as i64 + 1
                        && Path::new(&name)
                            .file_name()
                            .is_some_and(|n| n == name.as_str())
                        && !name.contains([':', '/', '\\'])
                        && !name.chars().any(char::is_control)
                        && ext.bytes().all(|b| b.is_ascii_alphanumeric()),
                    "Invalid source name"
                );
                let file = if id == 1 {
                    format!("original.{ext}")
                } else {
                    format!("volume-{id:04}.{ext}")
                };
                let expected = if self.run == 1 {
                    format!("source/{file}")
                } else {
                    format!(".project-runs/run-{:06}/source/{file}", self.run)
                };
                ensure!(relative == expected, "Unexpected source path");
                let src = dir.join(file);
                check_single_link(&src)?;
                let mut input = held_file(&src)?;
                let folder = dest.join(id.to_string());
                fs::create_dir(&folder)?;
                let out = folder.join(name);
                std::io::copy(&mut input, &mut fs::File::create_new(&out)?)?;
                let mut sha = Sha256::new();
                std::io::copy(&mut fs::File::open(&out)?, &mut sha)?;
                ensure!(
                    format!("{:x}", sha.finalize()) == *hash,
                    "Archived source changed"
                );
                paths.push(out);
            }
            Ok(paths)
        })
    }

    pub fn verify_staged_chapters(&self, staged: &Connection) -> Result<()> {
        self.validate_active()?;
        read_db(&self.output.join("project.db"), |db| {
            ensure!(sources(db)? == sources(staged)?, "Different source file");
            let sql = "SELECT volume_id,id,title,included,text FROM active_chapters ORDER BY volume_id,id";
            let mut old = db.prepare(sql)?;
            let mut new = staged.prepare(sql)?;
            let mut left = old.query([])?;
            let mut right = new.query([])?;
            while let Some(a) = left.next()? {
                let b = right.next()?.context("Missing chapter")?;
                for col in 0..5 {
                    ensure!(
                        a.get_ref(col)? == b.get_ref(col)?,
                        "Chapter source or selection changed"
                    );
                }
            }
            ensure!(right.next()?.is_none(), "Extra chapter");
            Ok(())
        })
    }

    /// Compare against the freshly imported project *before* reserving a generation.
    /// Re-read at publication so edits made during a long job cannot disappear silently.
    pub fn translation_edits(
        &self,
        workspace: &Path,
        staged: &Connection,
    ) -> Result<TranslationEdits> {
        ensure!(self.can_direct(workspace), "Read-only library");
        Demo {
            root: self.project_root()?.to_owned(),
            output: self.output.clone(),
            native_id: self.native_id.clone(),
        }
        .check_paths()?;
        self.validate_active()?;
        let target = setting(staged, "target_language")?.context("Missing target language")?;
        let source = setting(staged, "source_language")?.context("Missing source language")?;
        if self.migrated() {
            self.verify_staged_chapters(staged)?;
            ensure!(
                self.chapters.iter().all(|ch| ch.source_language == source),
                "Mixed source languages"
            );
        }
        read_db(&self.output.join("project.db"), |db| {
            let production = editable_identity(db, self, workspace)?;
            ensure!(
                native_edition(db, &target)?
                    && setting(db, "source_language")?.as_ref() == Some(&source),
                "Different translation edition"
            );
            ensure!(sources(db)? == sources(staged)?, "Different source file");
            let sql = "SELECT id, included, text, volume_id FROM active_chapters ORDER BY id";
            let mut old = db.prepare(sql)?;
            let mut new = staged.prepare(sql)?;
            let mut left = old.query([])?;
            let mut right = new.query([])?;
            let mut lengths = BTreeMap::new();
            while let Some(previous) = left.next()? {
                let next = right.next()?.context("Missing chapter")?;
                let text = previous.get_ref(2)?.as_str()?;
                lengths.insert(
                    previous.get::<_, i64>(0)?,
                    i64::try_from(text.chars().count())?,
                );
                ensure!(
                    previous.get::<_, i64>(0)? == next.get::<_, i64>(0)?
                        && previous.get::<_, i64>(1)? == next.get::<_, i64>(1)?
                        && text == next.get_ref(2)?.as_str()?
                        && previous.get::<_, i64>(3)? == next.get::<_, i64>(3)?,
                    "Chapter source changed"
                );
            }
            ensure!(right.next()?.is_none(), "Extra chapter");
            let mut edits = db.prepare(
                "SELECT s.chapter,s.start,s.end,t.edited,t.stale,c.included
                 FROM translations t LEFT JOIN spans s ON t.span=s.id
                 LEFT JOIN chapters c ON s.chapter=c.id
                 WHERE t.language=? AND t.edited IS NOT NULL AND (c.run_number=1 OR c.id IS NULL)
                 ORDER BY s.chapter,s.start",
            )?;
            let mut rows = edits.query([&target])?;
            let mut wording = BTreeMap::new();
            let mut last = None;
            while let Some(row) = rows.next()? {
                let chapter: i64 = row.get(0)?;
                let start: i64 = row.get(1)?;
                let end: i64 = row.get(2)?;
                let text: String = row.get(3)?;
                ensure!(
                    row.get::<_, i64>(4)? == 0 && row.get::<_, i64>(5)? == 1,
                    "Review manual translations first"
                );
                ensure!(
                    0 <= start
                        && start < end
                        && lengths.get(&chapter).is_some_and(|length| end <= *length)
                        && !text.trim().is_empty()
                        && !text.contains('\0')
                        && last.is_none_or(|(id, prior)| id != chapter || prior <= start),
                    "Invalid manual translation"
                );
                last = Some((chapter, end));
                wording.insert((chapter, start, end), text);
            }
            ensure!(
                !wording.is_empty(),
                "No manual translations in this edition"
            );
            Ok(TranslationEdits {
                production,
                wording,
            })
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct CharacterRef {
    id: String,
    name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SpeakerState {
    role: String,
    character: Option<CharacterRef>,
    speaker_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ListenerState {
    kind: String,
    target: Option<CharacterRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PovState {
    role: String,
    character: Option<CharacterRef>,
    speaker_id: String,
    pov_type: String,
    pov_character: Option<CharacterRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SpanEdit {
    chapter: i64,
    start: i64,
    end: i64,
    kind: String,
    speaker: Option<SpeakerState>,
    listener: Option<ListenerState>,
    pov: Option<PovState>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RuleKey {
    speaker: CharacterRef,
    target_kind: String,
    target: Option<CharacterRef>,
    scope: String,
    chapter: Option<i64>,
    start: Option<i64>,
    end: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RuleTerms {
    self_term: String,
    address_term: String,
    note: String,
    manual: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VolumeBinding {
    id: i64,
    title: String,
    source_name: String,
    source_path: String,
    source_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ChapterBinding {
    id: i64,
    volume_id: i64,
    title: String,
    included: i64,
    chars: i64,
    digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StagedSpan {
    id: i64,
    chapter: i64,
    start: i64,
    end: i64,
    kind: String,
    role: String,
    character: Option<i64>,
    speaker_id: String,
    addressee_kind: String,
    addressee: Option<i64>,
    pov_type: String,
    pov_character_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedSpeaker {
    role: String,
    character: Option<i64>,
    speaker_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedListener {
    kind: String,
    target: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedPov {
    role: String,
    character: Option<i64>,
    speaker_id: String,
    pov_type: String,
    pov_character_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedSpan {
    span: StagedSpan,
    speaker: Option<ResolvedSpeaker>,
    listener: Option<ResolvedListener>,
    pov: Option<ResolvedPov>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedRule {
    speaker: i64,
    target_kind: String,
    target: Option<i64>,
    scope: String,
    chapter: Option<i64>,
    start: Option<i64>,
    end: Option<i64>,
    self_term: String,
    address_term: String,
    note: String,
    manual: bool,
}

struct StagedPlan {
    chapter_povs: Vec<(i64, String, Option<i64>)>,
    spans: Vec<ResolvedSpan>,
    rules: Vec<ResolvedRule>,
}

type RuleSlot = (
    i64,
    String,
    Option<i64>,
    String,
    Option<i64>,
    Option<i64>,
    Option<i64>,
);

struct People {
    by_internal: BTreeMap<i64, CharacterRef>,
    by_public: BTreeMap<String, (i64, CharacterRef)>,
    name_counts: BTreeMap<String, usize>,
}

impl People {
    fn read(db: &Connection) -> Result<Self> {
        let mut people = Self {
            by_internal: BTreeMap::new(),
            by_public: BTreeMap::new(),
            name_counts: BTreeMap::new(),
        };
        let mut stmt = db.prepare("SELECT id,name,public_id FROM characters ORDER BY id")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let internal: i64 = row.get(0)?;
            let name: String = row.get(1)?;
            let public_id: String = row.get(2)?;
            ensure!(!public_id.is_empty(), "Invalid character identity");
            let reference = CharacterRef {
                id: public_id.clone(),
                name: name.clone(),
            };
            ensure!(
                people
                    .by_internal
                    .insert(internal, reference.clone())
                    .is_none(),
                "Duplicate character"
            );
            ensure!(
                people
                    .by_public
                    .insert(public_id, (internal, reference))
                    .is_none(),
                "Duplicate character ID"
            );
            *people.name_counts.entry(name_key(&name)).or_default() += 1;
        }
        Ok(people)
    }

    fn validate_reference(
        reference: &CharacterRef,
        name_counts: &BTreeMap<String, usize>,
    ) -> Result<()> {
        ensure!(
            !reference.name.trim().is_empty()
                && reference.name.len() <= 1024
                && !reference.name.chars().any(char::is_control),
            "Invalid character identity"
        );
        ensure!(
            name_counts
                .get(&name_key(&reference.name))
                .copied()
                .unwrap_or(0)
                == 1,
            "Ambiguous character identity"
        );
        Ok(())
    }

    fn old_internal(&self, internal: i64) -> Result<CharacterRef> {
        let reference = self
            .by_internal
            .get(&internal)
            .context("Unknown character")?;
        Self::validate_reference(reference, &self.name_counts)?;
        Ok(reference.clone())
    }

    fn old_public(&self, public_id: &str, expected_internal: Option<i64>) -> Result<CharacterRef> {
        ensure!(!public_id.is_empty(), "Invalid character identity");
        let (internal, reference) = self.by_public.get(public_id).context("Unknown character")?;
        if let Some(expected) = expected_internal {
            ensure!(*internal == expected, "Character identity changed");
        }
        Self::validate_reference(reference, &self.name_counts)?;
        Ok(reference.clone())
    }

    fn staged_internal(&self, reference: &CharacterRef) -> Result<i64> {
        let (internal, found) = self
            .by_public
            .get(&reference.id)
            .context("Character identity changed")?;
        ensure!(found.name == reference.name, "Character identity changed");
        Self::validate_reference(found, &self.name_counts)?;
        Ok(*internal)
    }
}

fn hash_text(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn read_volumes(db: &Connection) -> Result<Vec<VolumeBinding>> {
    let mut stmt = db.prepare(
        "SELECT id,title,source_name,source_path,source_sha256 FROM volumes ORDER BY id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(VolumeBinding {
            id: r.get(0)?,
            title: r.get(1)?,
            source_name: r.get(2)?,
            source_path: r.get(3)?,
            source_sha256: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn read_chapter_bindings(db: &Connection) -> Result<Vec<ChapterBinding>> {
    let mut stmt = db.prepare(
        "SELECT id,volume_id,title,included,text FROM active_chapters ORDER BY volume_id,id",
    )?;
    let mut rows = stmt.query([])?;
    let mut bindings = Vec::new();
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let volume_id: i64 = row.get(1)?;
        let title: String = row.get(2)?;
        let included: i64 = row.get(3)?;
        let text: String = row.get(4)?;
        ensure!(matches!(included, 0 | 1), "Invalid chapter selection");
        bindings.push(ChapterBinding {
            id,
            volume_id,
            title,
            included,
            chars: i64::try_from(text.chars().count())?,
            digest: hash_text(&text),
        });
    }
    Ok(bindings)
}

type PassageBoundaries = BTreeMap<i64, (BTreeSet<i64>, BTreeSet<i64>)>;
fn read_boundaries(db: &Connection) -> Result<PassageBoundaries> {
    let mut stmt = db.prepare(
        "SELECT s.chapter,s.start,s.end FROM spans s
         JOIN active_chapters c ON c.id=s.chapter WHERE c.included=1",
    )?;
    let mut rows = stmt.query([])?;
    let mut boundaries: BTreeMap<i64, (BTreeSet<i64>, BTreeSet<i64>)> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let chapter: i64 = row.get(0)?;
        let start: i64 = row.get(1)?;
        let end: i64 = row.get(2)?;
        let entry = boundaries.entry(chapter).or_default();
        entry.0.insert(start);
        entry.1.insert(end);
    }
    Ok(boundaries)
}

fn read_speaker_state(
    people: &People,
    kind: &str,
    role: &str,
    character: Option<i64>,
    speaker_id: &str,
) -> Result<SpeakerState> {
    ensure!(
        matches!(kind, "dialogue" | "narration" | "inner_thought"),
        "Invalid passage type"
    );
    if speaker_id.starts_with("SYS_") {
        ensure!(character.is_none(), "Character identity changed");
        let expected = match speaker_id {
            "SYS_NARRATOR" => "narrator",
            "SYS_CROWD" => "crowd",
            "SYS_EXTRA_MALE" => "extra_male",
            "SYS_EXTRA_FEMALE" => "extra_female",
            _ => anyhow::bail!("Unknown system speaker"),
        };
        ensure!(role == expected, "Inconsistent speaker role");
        ensure!(
            !(kind == "dialogue" && speaker_id == "SYS_NARRATOR"),
            "Invalid dialogue speaker"
        );
        Ok(SpeakerState {
            role: role.to_owned(),
            character: None,
            speaker_id: speaker_id.to_owned(),
        })
    } else {
        let character = character.context("Missing speaker identity")?;
        let reference = people.old_public(speaker_id, Some(character))?;
        match kind {
            "dialogue" => ensure!(role == "character", "Inconsistent speaker role"),
            _ => ensure!(
                matches!(role, "narrator" | "character"),
                "Inconsistent speaker role"
            ),
        }
        Ok(SpeakerState {
            role: role.to_owned(),
            character: Some(reference),
            speaker_id: speaker_id.to_owned(),
        })
    }
}

fn read_listener_state(
    people: &People,
    kind: &str,
    listener_kind: &str,
    addressee: Option<i64>,
    speaker_character: Option<i64>,
) -> Result<ListenerState> {
    ensure!(kind == "dialogue", "Listener override on non-dialogue");
    ensure!(
        matches!(listener_kind, "character" | "group" | "self" | "unknown"),
        "Invalid listener"
    );
    match listener_kind {
        "character" => {
            let target = addressee.context("Missing listener identity")?;
            let reference = people.old_internal(target)?;
            ensure!(
                speaker_character != Some(target),
                "Use self for this listener"
            );
            Ok(ListenerState {
                kind: listener_kind.to_owned(),
                target: Some(reference),
            })
        }
        _ => {
            ensure!(addressee.is_none(), "Invalid listener identity");
            Ok(ListenerState {
                kind: listener_kind.to_owned(),
                target: None,
            })
        }
    }
}

fn read_pov_state(
    people: &People,
    kind: &str,
    state: &SpeakerState,
    pov_type: &str,
    pov_character_id: Option<&str>,
) -> Result<PovState> {
    ensure!(
        matches!(kind, "narration" | "inner_thought"),
        "POV override on dialogue"
    );
    let pov_character = match pov_type {
        "first_person" => {
            let id = pov_character_id.context("Missing POV character")?;
            let reference = people.old_public(id, None)?;
            ensure!(state.speaker_id == id, "Character identity changed");
            Some(reference)
        }
        "third_person" => {
            ensure!(pov_character_id.is_none(), "Invalid POV character");
            None
        }
        _ => anyhow::bail!("Invalid POV type"),
    };
    Ok(PovState {
        role: state.role.clone(),
        character: state.character.clone(),
        speaker_id: state.speaker_id.clone(),
        pov_type: pov_type.to_owned(),
        pov_character,
    })
}

fn read_old_spans(
    db: &Connection,
    people: &People,
    chapters: &BTreeMap<i64, ChapterBinding>,
) -> Result<BTreeMap<(i64, i64, i64), SpanEdit>> {
    let mut stmt = db.prepare(
        "SELECT s.chapter,s.start,s.end,s.role,s.character,s.manual,
                s.addressee_kind,s.addressee,s.addressee_manual,
                s.segment_type,s.speaker_id,s.pov_type,s.pov_character_id,s.pov_manual
         FROM spans s
         WHERE s.manual<>0 OR s.addressee_manual<>0 OR s.pov_manual<>0
         ORDER BY s.chapter,s.start,s.end,s.id",
    )?;
    let mut rows = stmt.query([])?;
    let mut edits = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let chapter: i64 = row.get(0)?;
        let start: i64 = row.get(1)?;
        let end: i64 = row.get(2)?;
        let role: String = row.get(3)?;
        let character: Option<i64> = row.get(4)?;
        let manual_raw: i64 = row.get(5)?;
        let addressee_kind: String = row.get(6)?;
        let addressee: Option<i64> = row.get(7)?;
        let addressee_manual_raw: i64 = row.get(8)?;
        let segment_type: String = row.get(9)?;
        let speaker_id: String = row.get(10)?;
        let pov_type: String = row.get(11)?;
        let pov_character_id: Option<String> = row.get(12)?;
        let pov_manual_raw: i64 = row.get(13)?;
        ensure!(
            matches!(manual_raw, 0 | 1)
                && matches!(addressee_manual_raw, 0 | 1)
                && matches!(pov_manual_raw, 0 | 1),
            "Invalid manual override flags"
        );
        let binding = chapters
            .get(&chapter)
            .context("Manual override in unavailable chapter")?;
        ensure!(binding.included == 1, "Manual override in excluded chapter");
        ensure!(
            0 <= start && start < end && end <= binding.chars,
            "Invalid passage boundaries in chapter {chapter}"
        );
        ensure!(
            matches!(
                segment_type.as_str(),
                "dialogue" | "narration" | "inner_thought"
            ),
            "Invalid passage type in chapter {chapter}"
        );
        let manual_speaker = if manual_raw == 1 {
            Some(read_speaker_state(
                people,
                &segment_type,
                &role,
                character,
                &speaker_id,
            )?)
        } else {
            None
        };
        let listener = if addressee_manual_raw == 1 {
            Some(read_listener_state(
                people,
                &segment_type,
                &addressee_kind,
                addressee,
                character,
            )?)
        } else {
            None
        };
        let pov = if pov_manual_raw == 1 {
            let state = match &manual_speaker {
                Some(state) => state.clone(),
                None => read_speaker_state(people, &segment_type, &role, character, &speaker_id)?,
            };
            Some(read_pov_state(
                people,
                &segment_type,
                &state,
                &pov_type,
                pov_character_id.as_deref(),
            )?)
        } else {
            None
        };
        let key = (chapter, start, end);
        ensure!(
            edits
                .insert(
                    key,
                    SpanEdit {
                        chapter,
                        start,
                        end,
                        kind: segment_type,
                        speaker: manual_speaker,
                        listener,
                        pov,
                    },
                )
                .is_none(),
            "Duplicate passage override"
        );
    }
    Ok(edits)
}

fn check_rule_bounds(
    scope: &str,
    chapter: Option<i64>,
    start: Option<i64>,
    end: Option<i64>,
    chapters: &BTreeMap<i64, ChapterBinding>,
    boundaries: &BTreeMap<i64, (BTreeSet<i64>, BTreeSet<i64>)>,
) -> Result<()> {
    match scope {
        "default" => ensure!(
            chapter.is_none() && start.is_none() && end.is_none(),
            "Invalid address rule scope"
        ),
        "scene" => {
            let chapter = chapter.context("Invalid address rule chapter")?;
            let start = start.context("Invalid address rule boundary")?;
            let end = end.context("Invalid address rule boundary")?;
            let binding = chapters
                .get(&chapter)
                .context("Address rule in unavailable chapter")?;
            ensure!(binding.included == 1, "Address rule in excluded chapter");
            ensure!(
                0 <= start && start < end && end <= binding.chars,
                "Invalid address rule boundary"
            );
            let (starts, ends) = boundaries
                .get(&chapter)
                .context("Address rule boundary changed")?;
            ensure!(
                starts.contains(&start) && ends.contains(&end),
                "Address rule boundary changed"
            );
        }
        "from_marker" => {
            let chapter = chapter.context("Invalid address rule chapter")?;
            let start = start.context("Invalid address rule boundary")?;
            ensure!(end.is_none(), "Invalid address rule boundary");
            let binding = chapters
                .get(&chapter)
                .context("Address rule in unavailable chapter")?;
            ensure!(binding.included == 1, "Address rule in excluded chapter");
            ensure!(
                0 <= start && start < binding.chars,
                "Invalid address rule boundary"
            );
            let (starts, _) = boundaries
                .get(&chapter)
                .context("Address rule boundary changed")?;
            ensure!(starts.contains(&start), "Address rule boundary changed");
        }
        _ => anyhow::bail!("Invalid address rule scope"),
    }
    Ok(())
}

fn validate_terms(self_term: &str, address_term: &str, note: &str) -> Result<()> {
    for field in [self_term, address_term, note] {
        ensure!(
            field.len() <= 65536 && !field.contains('\0'),
            "Invalid address terms"
        );
    }
    ensure!(
        !self_term.trim().is_empty() || !address_term.trim().is_empty(),
        "Missing address terms"
    );
    Ok(())
}

fn read_old_rules(
    db: &Connection,
    people: &People,
    chapters: &BTreeMap<i64, ChapterBinding>,
    boundaries: &BTreeMap<i64, (BTreeSet<i64>, BTreeSet<i64>)>,
    edition: &str,
) -> Result<BTreeMap<RuleKey, RuleTerms>> {
    let mut stmt = db.prepare(
        "SELECT speaker,target_kind,target,scope,chapter,start_offset,end_offset,
                self_term,address_term,note,manual,approved
         FROM address_rules WHERE version=? ORDER BY id",
    )?;
    let mut rows = stmt.query([edition])?;
    let mut rules = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let speaker_internal: i64 = row.get(0)?;
        let target_kind: String = row.get(1)?;
        let target_internal: Option<i64> = row.get(2)?;
        let scope: String = row.get(3)?;
        let chapter: Option<i64> = row.get(4)?;
        let start: Option<i64> = row.get(5)?;
        let end: Option<i64> = row.get(6)?;
        let self_term: String = row.get(7)?;
        let address_term: String = row.get(8)?;
        let note: String = row.get(9)?;
        let manual_raw: i64 = row.get(10)?;
        let approved_raw: i64 = row.get(11)?;
        ensure!(
            matches!(manual_raw, 0 | 1) && matches!(approved_raw, 0 | 1),
            "Invalid address rule flags"
        );
        if approved_raw == 0 {
            continue;
        }
        let speaker = people.old_internal(speaker_internal)?;
        let target = match target_kind.as_str() {
            "character" => {
                let target_internal = target_internal.context("Invalid address rule target")?;
                ensure!(
                    target_internal != speaker_internal,
                    "Use self for address rule"
                );
                Some(people.old_internal(target_internal)?)
            }
            "group" | "self" | "unknown" => {
                ensure!(target_internal.is_none(), "Invalid address rule target");
                None
            }
            _ => anyhow::bail!("Invalid address rule target kind"),
        };
        check_rule_bounds(&scope, chapter, start, end, chapters, boundaries)?;
        validate_terms(&self_term, &address_term, &note)?;
        let key = RuleKey {
            speaker,
            target_kind,
            target,
            scope,
            chapter,
            start,
            end,
        };
        ensure!(
            rules
                .insert(
                    key,
                    RuleTerms {
                        self_term,
                        address_term,
                        note,
                        manual: manual_raw == 1,
                    },
                )
                .is_none(),
            "Duplicate address rule"
        );
    }
    Ok(rules)
}

fn has_analysis(db: &Connection) -> Result<bool> {
    let value: i64 = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM characters) OR EXISTS(SELECT 1 FROM spans)",
        [],
        |r| r.get(0),
    )?;
    Ok(value != 0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectionEdits {
    pub production: String,
    target: String,
    source: String,
    sources: Vec<String>,
    volumes: Vec<VolumeBinding>,
    chapters: Vec<ChapterBinding>,
    marker_positions: Option<HashMap<i64, usize>>,
    chapter_povs: BTreeMap<i64, Option<CharacterRef>>,
    spans: BTreeMap<(i64, i64, i64), SpanEdit>,
    rules: BTreeMap<RuleKey, RuleTerms>,
    reading: reading::ReadingEdits,
}

impl DirectionEdits {
    /// Local editing permits long strings. Sending them must fail before reserving
    /// a generation, since the rules become part of the immutable request inputs.
    pub fn validate_for_translation(&self) -> Result<()> {
        ensure!(
            self.rules
                .values()
                .all(|r| r.self_term.chars().count() <= 80 && r.address_term.chars().count() <= 80),
            "Mỗi từ xưng hoặc gọi phải có tối đa 80 ký tự · Address terms must be 80 characters or shorter"
        );
        Ok(())
    }

    /// Return only approved terms, ordered by the same scope precedence as the editor.
    pub fn preferences(&self, chapter: i64) -> Vec<reader_script::translation::AddressPreference> {
        use reader_script::translation::AddressPreference;
        let position = |id| match &self.marker_positions {
            Some(positions) => positions.get(&id).copied(),
            None => self.chapters.iter().position(|c| c.id == id),
        };
        let Some(here) = position(chapter) else {
            return Vec::new();
        };
        let mut rules = Vec::new();
        for (key, terms) in &self.rules {
            let start = key.start.unwrap_or(0);
            let rank = match key.scope.as_str() {
                "scene" if key.chapter == Some(chapter) => {
                    (0, key.end.unwrap_or(start) - start, 0, -start)
                }
                "from_marker" => match key.chapter.and_then(position) {
                    Some(origin) if origin <= here => (1, 0, usize::MAX - origin, -start),
                    _ => continue,
                },
                "default" => (2, 0, 0, 0),
                _ => continue,
            };
            let person = |p: &CharacterRef| (p.id.clone(), p.name.clone());
            rules.push((
                rank,
                AddressPreference {
                    speaker: person(&key.speaker),
                    listener_kind: key.target_kind.clone(),
                    listener: key.target.as_ref().map(person),
                    start: if key.chapter == Some(chapter) {
                        start
                    } else {
                        0
                    },
                    end: key.end,
                    self_term: terms.self_term.clone(),
                    address_term: terms.address_term.clone(),
                },
            ));
        }
        rules.sort_by_key(|(rank, _)| *rank);
        rules.into_iter().map(|(_, rule)| rule).collect()
    }

    fn check_staged(&self, db: &Connection) -> Result<StagedPlan> {
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(version == 12, "Unsupported project schema v{version}");
        ensure!(
            setting(db, "target_language")?.as_deref() == Some(self.target.as_str())
                && setting(db, "source_language")?.as_deref() == Some(self.source.as_str()),
            "Different translation edition"
        );
        ensure!(sources(db)? == self.sources, "Different source file");
        ensure!(read_volumes(db)? == self.volumes, "Different volume");
        let bindings = read_chapter_bindings(db)?;
        ensure!(
            bindings == self.chapters,
            "Chapter source or selection changed"
        );
        let chapters: BTreeMap<i64, &ChapterBinding> = bindings.iter().map(|b| (b.id, b)).collect();
        let people = People::read(db)?;
        let boundaries = read_boundaries(db)?;
        let mut spans = Vec::new();
        for edit in self.spans.values() {
            let binding = chapters
                .get(&edit.chapter)
                .context("Passage boundaries changed")?;
            ensure!(binding.included == 1, "Manual override in excluded chapter");
            let mut stmt = db.prepare(
                "SELECT s.id,s.chapter,s.start,s.end,s.segment_type,s.role,s.character,
                        s.speaker_id,s.addressee_kind,s.addressee,s.pov_type,s.pov_character_id
                 FROM spans s WHERE s.chapter=? AND s.start=? AND s.end=?",
            )?;
            let mut rows = stmt.query(params![edit.chapter, edit.start, edit.end])?;
            let row = rows.next()?.with_context(|| {
                format!("Passage boundaries changed in chapter {}", edit.chapter)
            })?;
            let span = StagedSpan {
                id: row.get(0)?,
                chapter: row.get(1)?,
                start: row.get(2)?,
                end: row.get(3)?,
                kind: row.get(4)?,
                role: row.get(5)?,
                character: row.get(6)?,
                speaker_id: row.get(7)?,
                addressee_kind: row.get(8)?,
                addressee: row.get(9)?,
                pov_type: row.get(10)?,
                pov_character_id: row.get(11)?,
            };
            ensure!(
                rows.next()?.is_none(),
                "Ambiguous passage boundaries in chapter {}",
                edit.chapter
            );
            ensure!(
                span.kind == edit.kind,
                "Passage type changed in chapter {}",
                edit.chapter
            );
            let speaker = match &edit.speaker {
                Some(state) => Some(ResolvedSpeaker {
                    role: state.role.clone(),
                    character: match &state.character {
                        Some(reference) => Some(people.staged_internal(reference)?),
                        None => None,
                    },
                    speaker_id: state.speaker_id.clone(),
                }),
                None => None,
            };
            let listener = match &edit.listener {
                Some(state) => Some(ResolvedListener {
                    kind: state.kind.clone(),
                    target: match &state.target {
                        Some(reference) => Some(people.staged_internal(reference)?),
                        None => None,
                    },
                }),
                None => None,
            };
            let pov = match &edit.pov {
                Some(state) => {
                    let pov_character_id = match &state.pov_character {
                        Some(reference) => {
                            people.staged_internal(reference)?;
                            Some(reference.id.clone())
                        }
                        None => None,
                    };
                    Some(ResolvedPov {
                        role: state.role.clone(),
                        character: match &state.character {
                            Some(reference) => Some(people.staged_internal(reference)?),
                            None => None,
                        },
                        speaker_id: state.speaker_id.clone(),
                        pov_type: state.pov_type.clone(),
                        pov_character_id,
                    })
                }
                None => None,
            };
            // A single manual override may conflict with the opposite role newly
            // inferred for this line. Do not turn a conversation into self-talk.
            if span.kind == "dialogue" {
                let actor = speaker.as_ref().map_or(span.character, |s| s.character);
                let target = listener.as_ref().map_or(span.addressee, |l| l.target);
                ensure!(
                    target.is_none() || target != actor,
                    "Transferred speaker and listener conflict"
                );
            }
            spans.push(ResolvedSpan {
                span,
                speaker,
                listener,
                pov,
            });
        }
        let mut existing_slots = BTreeSet::new();
        {
            let mut stmt = db.prepare(
                "SELECT speaker,target_kind,target,scope,chapter,start_offset,end_offset
                 FROM address_rules WHERE version=?",
            )?;
            let mut rows = stmt.query([&self.target])?;
            while let Some(row) = rows.next()? {
                existing_slots.insert((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                ));
            }
        }
        let chapter_map: BTreeMap<i64, ChapterBinding> =
            bindings.iter().map(|b| (b.id, b.clone())).collect();
        let mut rules = Vec::new();
        for (key, terms) in &self.rules {
            check_rule_bounds(
                &key.scope,
                key.chapter,
                key.start,
                key.end,
                &chapter_map,
                &boundaries,
            )?;
            let speaker = people.staged_internal(&key.speaker)?;
            let target = match key.target_kind.as_str() {
                "character" => {
                    let reference = key.target.as_ref().context("Invalid address rule target")?;
                    let internal = people.staged_internal(reference)?;
                    ensure!(internal != speaker, "Use self for address rule");
                    Some(internal)
                }
                "group" | "self" | "unknown" => {
                    ensure!(key.target.is_none(), "Invalid address rule target");
                    None
                }
                _ => anyhow::bail!("Invalid address rule target kind"),
            };
            let slot: RuleSlot = (
                speaker,
                key.target_kind.clone(),
                target,
                key.scope.clone(),
                key.chapter,
                key.start,
                key.end,
            );
            ensure!(!existing_slots.contains(&slot), "Address rule conflict");
            rules.push(ResolvedRule {
                speaker,
                target_kind: key.target_kind.clone(),
                target,
                scope: key.scope.clone(),
                chapter: key.chapter,
                start: key.start,
                end: key.end,
                self_term: terms.self_term.clone(),
                address_term: terms.address_term.clone(),
                note: terms.note.clone(),
                manual: terms.manual,
            });
        }
        let mut chapter_povs = Vec::new();
        for (&chapter, person) in &self.chapter_povs {
            let (speaker, actor) = if let Some(p) = person {
                (p.id.clone(), Some(people.staged_internal(p)?))
            } else {
                ("SYS_NARRATOR".into(), None)
            };
            ensure!(
                setting(db, &format!("native_chapter_pov:{chapter}"))?.is_none(),
                "Chapter POV already edited"
            );
            chapter_povs.push((chapter, speaker, actor));
        }
        Ok(StagedPlan {
            spans,
            rules,
            chapter_povs,
        })
    }

    /// Apply the captured overrides to a fresh analyzed transaction. Generated
    /// translations on affected lines become stale; manual wording is untouched.
    pub fn apply(&self, db: &Transaction<'_>) -> Result<usize> {
        let plan = self.check_staged(db)?;
        if plan.spans.is_empty()
            && plan.rules.is_empty()
            && plan.chapter_povs.is_empty()
            && self.reading.is_empty()
        {
            return Ok(0);
        }
        db.execute_batch("SAVEPOINT reader_direction_edits")?;
        let result = (|| -> Result<usize> {
            let mut count = 0usize;
            for item in &plan.spans {
                let span = &item.span;
                let changed_speaker = item.speaker.as_ref().is_some_and(|s| {
                    span.role != s.role
                        || span.character != s.character
                        || span.speaker_id != s.speaker_id
                });
                let changed_listener = item
                    .listener
                    .as_ref()
                    .is_some_and(|l| span.addressee_kind != l.kind || span.addressee != l.target);
                let changed_pov = item.pov.as_ref().is_some_and(|p| {
                    span.role != p.role
                        || span.character != p.character
                        || span.speaker_id != p.speaker_id
                        || span.pov_type != p.pov_type
                        || span.pov_character_id != p.pov_character_id
                });
                let mut matched = 0;
                if let Some(state) = &item.speaker {
                    let changed = db.execute(
                        "UPDATE spans SET role=?,character=?,speaker_id=?,manual=1 WHERE id=?",
                        params![state.role, state.character, state.speaker_id, span.id],
                    )?;
                    ensure!(changed == 1, "Passage boundaries changed");
                    matched += 1;
                }
                if let Some(state) = &item.listener {
                    let changed = db.execute(
                        "UPDATE spans SET addressee_kind=?,addressee=?,addressee_manual=1 WHERE id=?",
                        params![state.kind, state.target, span.id],
                    )?;
                    ensure!(changed == 1, "Passage boundaries changed");
                    matched += 1;
                }
                if let Some(state) = &item.pov {
                    let changed = db.execute(
                        "UPDATE spans SET role=?,character=?,speaker_id=?,pov_type=?,
                                pov_character_id=?,pov_manual=1 WHERE id=?",
                        params![
                            state.role,
                            state.character,
                            state.speaker_id,
                            state.pov_type,
                            state.pov_character_id,
                            span.id
                        ],
                    )?;
                    ensure!(changed == 1, "Passage boundaries changed");
                    matched += 1;
                }
                ensure!(matched > 0, "Invalid direction override");
                count += 1;
                if changed_speaker || changed_listener || changed_pov {
                    db.execute(
                        "UPDATE translations SET stale=1
                         WHERE span=? AND edited IS NULL AND language<>'original'
                           AND NOT EXISTS(SELECT 1 FROM translation_origins o
                              WHERE o.span=translations.span AND o.language=translations.language
                                AND o.origin='source_copy')",
                        [span.id],
                    )?;
                    db.execute("DELETE FROM scene_results WHERE span=?", [span.id])?;
                    if changed_speaker || changed_pov {
                        db.execute("UPDATE audio SET current=0 WHERE chapter=?", [span.chapter])?;
                    } else {
                        db.execute(
                            "UPDATE audio SET current=0 WHERE chapter=? AND version IN
                             (SELECT language FROM translations WHERE span=? AND stale=1)",
                            params![span.chapter, span.id],
                        )?;
                    }
                    if changed_speaker {
                        db.execute(
                            "DELETE FROM script_warnings WHERE chapter=? AND start=? AND end=?
                             AND code IN ('dialogue_narrator_speaker','invalid_speaker_id')",
                            params![span.chapter, span.start, span.end],
                        )?;
                    }
                    if changed_listener {
                        db.execute(
                            "DELETE FROM script_warnings WHERE chapter=? AND start=? AND end=?
                             AND code='invalid_addressee_id'",
                            params![span.chapter, span.start, span.end],
                        )?;
                    }
                    if changed_pov {
                        db.execute(
                            "DELETE FROM script_warnings WHERE chapter=? AND start=? AND end=?
                             AND code IN ('unresolved_pov','invalid_pov_id')",
                            params![span.chapter, span.start, span.end],
                        )?;
                    }
                }
            }
            for (chapter, speaker, actor) in &plan.chapter_povs {
                super::direction::write_pov(db, *chapter, None, speaker, *actor)?;
                count += 1;
            }
            if !plan.rules.is_empty() {
                // Use the editor's exact precedence and invalidation rules.
                let pairs = plan
                    .rules
                    .iter()
                    .map(|r| (r.speaker, r.target_kind.clone(), r.target))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .map(|(speaker, kind, listener)| {
                        super::direction::address::Pair::snapshot(
                            db,
                            &self.target,
                            speaker,
                            kind,
                            listener,
                        )
                    })
                    .collect::<Result<Vec<_>>>()?;
                for rule in &plan.rules {
                    let inserted = db.execute(
                        "INSERT INTO address_rules(
                            version,speaker,target_kind,target,scope,chapter,
                            start_offset,end_offset,self_term,address_term,note,manual,approved)
                         VALUES(?,?,?,?,?,?,?,?,?,?,?,?,1)",
                        params![
                            self.target,
                            rule.speaker,
                            rule.target_kind,
                            rule.target,
                            rule.scope,
                            rule.chapter,
                            rule.start,
                            rule.end,
                            rule.self_term,
                            rule.address_term,
                            rule.note,
                            if rule.manual { 1 } else { 0 }
                        ],
                    )?;
                    ensure!(inserted == 1, "Address rule conflict");
                    count += 1;
                }
                for pair in pairs {
                    pair.invalidate(db, &self.target)?;
                }
            }
            count += self.reading.apply(db, &self.target, &self.source)?;
            Ok(count)
        })();
        match result {
            Ok(count) => {
                db.execute_batch("RELEASE reader_direction_edits")?;
                Ok(count)
            }
            Err(error) => {
                let _ = db.execute_batch(
                    "ROLLBACK TO reader_direction_edits; RELEASE reader_direction_edits;",
                );
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod pov_tests;

// CAST enables a primary-key lookup but also accepts suffixes like '1x'.
// Keep the exact match in the LEFT JOIN so malformed markers still fail capture.
const CHAPTER_POV_MARKERS: &str = "SELECT s.value,p.chapter,p.pov_type,p.pov_character_id
    FROM settings s
    LEFT JOIN chapter_povs p
      ON p.chapter=CAST(substr(s.name,length('native_chapter_pov:')+1) AS INTEGER)
     AND s.name='native_chapter_pov:'||p.chapter
    WHERE s.name GLOB 'native_chapter_pov:*'";

impl Book {
    /// Capture manual speaker/listener/POV overrides and approved address rules
    /// from this Native run-1 book for a compatible, freshly staged project.
    pub fn direction_edits(&self, workspace: &Path, staged: &Connection) -> Result<DirectionEdits> {
        ensure!(
            !self.migrated() && self.can_direct(workspace),
            "Read-only library"
        );
        let root = self.project_root()?.to_owned();
        Demo {
            root: root.clone(),
            output: root,
            native_id: self.native_id.clone(),
        }
        .check_paths()?;
        self.validate_active()?;
        let target = setting(staged, "target_language")?.context("Missing target language")?;
        let source = setting(staged, "source_language")?.context("Missing source language")?;
        let staged_version: i64 = staged.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(
            staged_version == 12,
            "Unsupported project schema v{staged_version}"
        );
        ensure!(
            setting(staged, "native_demo")?.is_none(),
            "Different translation edition"
        );
        read_db(&self.output.join("project.db"), |db| {
            let production = editable_identity(db, self, workspace)?;
            ensure!(
                native_edition(db, &target)?
                    && setting(db, "source_language")?.as_ref() == Some(&source),
                "Different translation edition"
            );
            let old_sources = sources(db)?;
            ensure!(old_sources == sources(staged)?, "Different source file");
            let volumes = read_volumes(db)?;
            ensure!(volumes == read_volumes(staged)?, "Different volume");
            let chapters = read_chapter_bindings(db)?;
            ensure!(
                chapters == read_chapter_bindings(staged)?,
                "Chapter source or selection changed"
            );
            let chapter_map: BTreeMap<i64, ChapterBinding> = chapters
                .iter()
                .map(|chapter| (chapter.id, chapter.clone()))
                .collect();
            let people = People::read(db)?;
            let boundaries = read_boundaries(db)?;
            let mut chapter_povs = BTreeMap::new();
            let mut stmt = db.prepare(CHAPTER_POV_MARKERS)?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let chapter: i64 = row.get(1)?;
                ensure!(
                    row.get::<_, String>(0)? == "manual-v1"
                        && chapter_map.get(&chapter).is_some_and(|c| c.included == 1),
                    "Invalid chapter POV marker"
                );
                let person = match (
                    row.get::<_, String>(2)?.as_str(),
                    row.get::<_, Option<String>>(3)?,
                ) {
                    ("first_person", Some(id)) => Some(people.old_public(&id, None)?),
                    ("third_person", None) => None,
                    _ => anyhow::bail!("Invalid chapter POV"),
                };
                chapter_povs.insert(chapter, person);
            }
            let spans = read_old_spans(db, &people, &chapter_map)?;
            let rules = read_old_rules(db, &people, &chapter_map, &boundaries, &target)?;
            // Marker precedence follows the captured chapter order, not numeric IDs.
            // A scene-only snapshot never needs to look up marker origins.
            let marker_positions = rules.keys().any(|k| k.scope == "from_marker").then(|| {
                chapters
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(i, c)| (c.id, i))
                    .collect()
            });
            let edits = DirectionEdits {
                production,
                reading: reading::ReadingEdits::read(db, &target)?,
                target,
                source,
                sources: old_sources,
                volumes,
                chapters,
                marker_positions,
                chapter_povs,
                spans,
                rules,
            };
            if has_analysis(staged)? {
                edits.check_staged(staged)?;
            }
            Ok(edits)
        })
    }
}
