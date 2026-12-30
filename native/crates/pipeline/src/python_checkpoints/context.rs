use std::collections::{BTreeMap, BTreeSet};

use reader_script::analysis::{ListenerKind, PovType, SegmentType};
use reader_script::identities::{CROWD, Character, EXTRA_FEMALE, EXTRA_MALE, NARRATOR, is_system};
use reader_script::segmentation::{Chunk, SourceSentence, numbered_sentences};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::readonly::{table_columns, table_exists};
use super::{PythonCheckpointError, Result};

const MAX_SUMMARY_CHARS: usize = 2000;
const MAX_BACKGROUND_CHARS: usize = 4800;
const BACKGROUND_HEADER: &str =
    "Earlier volumes only. Background data, not a source: do not quote, cite, or translate it.";

const IGNORED_SOURCE_LANGUAGES: &[&str] = &[
    "und", "zxx", "mul", "mis", "na", "nil", "xx", "xxx", "zz", "unknown", "none", "default",
    "original",
];

fn canonical_lang_alias(tag: &str) -> Option<&'static str> {
    match tag {
        "vi" | "vi-vn" | "vie" => Some("vi"),
        "en" | "en-us" | "en-gb" | "en-au" | "en-ca" | "eng" => Some("en"),
        "zh" | "zh-cn" | "zh-hans" | "zh-hant" | "zh-hans-cn" | "zh-hant-tw" | "zh-hant-hk"
        | "zh-sg" | "zh-tw" | "zh-hk" | "cmn" | "zho" | "chi" => Some("zh"),
        "ja" | "ja-jp" | "ja-jpan" | "ja-jpan-jp" | "jpn" => Some("ja"),
        "ko" | "ko-kr" | "ko-kore" | "ko-kore-kr" | "kor" => Some("ko"),
        "fr" | "fr-fr" | "fr-ca" | "fr-be" | "fr-ch" | "fra" | "fre" => Some("fr"),
        "de" | "de-de" | "de-at" | "de-ch" | "deu" | "ger" => Some("de"),
        "es" | "es-es" | "es-419" | "es-mx" | "es-ar" | "es-co" | "es-us" | "spa" => Some("es"),
        "it" | "it-it" | "it-ch" | "ita" => Some("it"),
        "pt" | "pt-pt" | "pt-br" | "por" => Some("pt"),
        "ru" | "ru-ru" | "ru-cyrl" | "ru-cyrl-ru" | "rus" => Some("ru"),
        "hi" | "hi-in" | "hi-deva" | "hi-deva-in" | "hin" => Some("hi"),
        "th" | "th-th" | "th-thai" | "th-thai-th" | "tha" => Some("th"),
        "id" | "id-id" | "ind" => Some("id"),
        _ => None,
    }
}

pub(crate) fn language_code(raw: &str) -> Result<String> {
    let cleaned = raw.trim().to_lowercase();
    if cleaned == "original" || !is_bcp47_like(&cleaned) {
        return Err(PythonCheckpointError::InvalidInput(format!(
            "invalid target language code: {raw}"
        )));
    }
    Ok(cleaned)
}

fn is_bcp47_like(code: &str) -> bool {
    let mut parts = code.split('-');
    let Some(first) = parts.next() else {
        return false;
    };
    if !(2..=8).contains(&first.len()) || !first.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    parts.all(|part| {
        (1..=8).contains(&part.len())
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

pub(crate) fn primary_language_code(value: &str) -> String {
    let cleaned = value.trim().to_lowercase().replace('_', "-");
    if cleaned.is_empty() || cleaned == "original" || !is_bcp47_like(&cleaned) {
        return String::new();
    }
    if let Some(mapped) = canonical_lang_alias(&cleaned) {
        return mapped.to_owned();
    }
    let primary = cleaned.split('-').next().unwrap_or(&cleaned);
    canonical_lang_alias(primary).unwrap_or(primary).to_owned()
}

pub(crate) fn is_original_language(source: &str, target: &str) -> bool {
    let src = primary_language_code(source);
    let tgt = primary_language_code(target);
    if src.is_empty()
        || tgt.is_empty()
        || IGNORED_SOURCE_LANGUAGES.contains(&src.as_str())
        || src == "other"
        || IGNORED_SOURCE_LANGUAGES.contains(&tgt.as_str())
        || tgt == "other"
    {
        return false;
    }
    src == tgt
}

fn normalize_source_language(raw: &str, allow_other: bool) -> Option<String> {
    let cleaned = raw.trim().to_lowercase().replace('_', "-");
    if cleaned.is_empty() {
        return None;
    }
    if cleaned == "other" {
        return allow_other.then(|| "other".to_owned());
    }
    if cleaned == "original" || !is_bcp47_like(&cleaned) {
        return None;
    }
    let primary = cleaned.split('-').next().unwrap_or(&cleaned);
    if IGNORED_SOURCE_LANGUAGES.contains(&cleaned.as_str())
        || IGNORED_SOURCE_LANGUAGES.contains(&primary)
        || primary == "other"
    {
        return None;
    }
    Some(
        canonical_lang_alias(&cleaned)
            .or_else(|| canonical_lang_alias(primary))
            .unwrap_or(primary)
            .to_owned(),
    )
}

#[derive(Debug, Clone)]
pub(crate) struct VolumeSourceState {
    pub language: String,
    pub confirmed: bool,
}

pub(crate) fn volume_source_info(db: &Connection, volume_id: i64) -> Result<VolumeSourceState> {
    let vol_lang = setting(db, &format!("volume_source_language:{volume_id}"))?
        .unwrap_or_default()
        .trim()
        .to_owned();
    let origin = setting(db, &format!("volume_source_language_origin:{volume_id}"))?
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if !vol_lang.is_empty()
        && let Some(normalized) = normalize_source_language(&vol_lang, true)
    {
        return Ok(VolumeSourceState {
            language: normalized,
            confirmed: true,
        });
    }
    if origin == "unknown" {
        return Ok(VolumeSourceState {
            language: String::new(),
            confirmed: false,
        });
    }
    let legacy = setting(db, "source_language")?
        .unwrap_or_default()
        .trim()
        .to_owned();
    if !legacy.is_empty()
        && let Some(normalized) = normalize_source_language(&legacy, true)
    {
        return Ok(VolumeSourceState {
            language: normalized,
            confirmed: true,
        });
    }
    Ok(VolumeSourceState {
        language: String::new(),
        confirmed: false,
    })
}

pub(crate) fn chapter_source_language(db: &Connection, volume_id: i64) -> Result<Option<String>> {
    let info = volume_source_info(db, volume_id)?;
    if !info.confirmed || info.language.is_empty() || info.language == "other" {
        return Ok(None);
    }
    Ok(language_code(&info.language).ok())
}

pub(crate) fn setting(db: &Connection, name: &str) -> Result<Option<String>> {
    Ok(db
        .query_row("SELECT value FROM settings WHERE name=?1", [name], |r| {
            r.get(0)
        })
        .optional()?)
}

#[derive(Debug, Clone)]
pub(crate) struct ChapterRow {
    pub id: i64,
    pub volume_id: i64,
    pub title: String,
    pub text: String,
    pub included: bool,
}

pub(crate) fn load_active_chapter(db: &Connection, chapter_id: i64) -> Result<ChapterRow> {
    db.query_row(
        "SELECT id, volume_id, title, text, included FROM active_chapters WHERE id=?1",
        [chapter_id],
        |row| {
            Ok(ChapterRow {
                id: row.get(0)?,
                volume_id: row.get(1)?,
                title: row.get(2)?,
                text: row.get(3)?,
                included: row.get::<_, i64>(4)? != 0,
            })
        },
    )
    .optional()?
    .ok_or(PythonCheckpointError::MissingChapter(chapter_id))
}

#[derive(Debug, Clone)]
pub(crate) struct RegistryData {
    pub characters: Vec<Character>,
    pub id_to_public: BTreeMap<i64, String>,
    pub by_public: BTreeMap<String, Character>,
}

pub(crate) fn load_registry(db: &Connection, novel_id: &str) -> Result<RegistryData> {
    let mut aliases_by_char: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    let mut alias_stmt = db.prepare("SELECT character, name FROM aliases ORDER BY folded, name")?;
    let alias_rows = alias_stmt.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in alias_rows {
        let (char_id, name) = row?;
        aliases_by_char.entry(char_id).or_default().push(name);
    }

    let mut char_stmt = db.prepare(
        "SELECT id, public_id, name, gender, traits FROM characters WHERE novel_id=?1 ORDER BY id",
    )?;
    let char_rows = char_stmt.query_map([novel_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;

    let mut characters = Vec::new();
    let mut id_to_public = BTreeMap::new();
    let mut by_public = BTreeMap::new();
    for row in char_rows {
        let (internal_id, public_id, canonical_name, gender, traits) = row?;
        let aliases = aliases_by_char
            .remove(&internal_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|alias| alias != &canonical_name)
            .collect();
        let ch = Character {
            id: public_id.clone(),
            canonical_name,
            aliases,
            gender,
            traits,
        };
        id_to_public.insert(internal_id, public_id.clone());
        by_public.insert(public_id, ch.clone());
        characters.push(ch);
    }
    Ok(RegistryData {
        characters,
        id_to_public,
        by_public,
    })
}

#[derive(Debug, Clone)]
pub(crate) struct SpanRow {
    pub id: i64,
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub role: String,
    pub character_id: Option<i64>,
    pub manual: bool,
    pub translation: Option<String>,
    pub edited: Option<String>,
    pub stale: bool,
    pub addressee_kind: String,
    pub addressee_id: Option<i64>,
    pub addressee_manual: bool,
    pub segment_type: String,
    pub speaker_id: String,
    pub emotion: String,
    pub pov_type: String,
    pub pov_character_id: Option<String>,
    pub pov_manual: bool,
    pub source_copy: bool,
}

impl SpanRow {
    pub(crate) fn is_protected(&self) -> bool {
        self.manual || self.addressee_manual || self.pov_manual || self.edited.is_some()
    }
}

pub(crate) fn char_byte_offsets(text: &str) -> Vec<usize> {
    text.char_indices()
        .map(|(byte, _)| byte)
        .chain([text.len()])
        .collect()
}

pub(crate) fn load_spans(
    db: &Connection,
    chapter_id: i64,
    target_version: &str,
    chapter_text: &str,
) -> Result<Vec<SpanRow>> {
    let span_cols = table_columns(db, "spans")?;
    let pov_manual_expr = if span_cols.contains("pov_manual") {
        "s.pov_manual"
    } else {
        "0"
    };
    let has_origins = table_exists(db, "translation_origins")?;
    let (source_copy_expr, origin_join) = if has_origins {
        (
            "CASE WHEN t.edited IS NULL AND o.origin='source_copy' THEN 1 ELSE 0 END",
            "LEFT JOIN translation_origins o ON o.span=s.id AND o.language=?1",
        )
    } else {
        ("0", "")
    };
    let sql = format!(
        "SELECT s.id, s.start, s.end, s.role, s.character, s.manual,
                coalesce(t.edited, t.generated), t.edited, coalesce(t.stale, 0),
                s.addressee_kind, s.addressee, s.addressee_manual,
                s.segment_type, s.speaker_id, s.emotion, s.pov_type, s.pov_character_id,
                {pov_manual_expr}, {source_copy_expr}
         FROM spans s
         LEFT JOIN translations t ON t.span=s.id AND t.language=?1
         {origin_join}
         WHERE s.chapter=?2
         ORDER BY s.start"
    );
    let bytes = char_byte_offsets(chapter_text);
    let char_len = bytes.len() - 1;
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt.query_map(params![target_version, chapter_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<i64>>(4)?,
            row.get::<_, i64>(5)? != 0,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, Option<String>>(7)?,
            row.get::<_, i64>(8)? != 0,
            row.get::<_, String>(9)?,
            row.get::<_, Option<i64>>(10)?,
            row.get::<_, i64>(11)? != 0,
            row.get::<_, String>(12)?,
            row.get::<_, String>(13)?,
            row.get::<_, String>(14)?,
            row.get::<_, String>(15)?,
            row.get::<_, Option<String>>(16)?,
            row.get::<_, i64>(17)? != 0,
            row.get::<_, i64>(18)? != 0,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (
            id,
            raw_start,
            raw_end,
            role,
            character_id,
            manual,
            translation,
            edited,
            stale,
            addressee_kind,
            addressee_id,
            addressee_manual,
            segment_type,
            speaker_id,
            emotion,
            pov_type,
            pov_character_id,
            pov_manual,
            source_copy,
        ) = row?;
        let start = usize::try_from(raw_start).map_err(|_| {
            PythonCheckpointError::InvalidInput(format!("negative span start {raw_start}"))
        })?;
        let end = usize::try_from(raw_end).map_err(|_| {
            PythonCheckpointError::InvalidInput(format!("negative span end {raw_end}"))
        })?;
        if start >= end || end > char_len {
            return Err(PythonCheckpointError::InvalidInput(format!(
                "span {id} bounds [{start}, {end}) exceed chapter length {char_len}"
            )));
        }
        let text = chapter_text[bytes[start]..bytes[end]].to_owned();
        out.push(SpanRow {
            id,
            start,
            end,
            text,
            role,
            character_id,
            manual,
            translation,
            edited,
            stale,
            addressee_kind,
            addressee_id,
            addressee_manual,
            segment_type,
            speaker_id,
            emotion,
            pov_type,
            pov_character_id,
            pov_manual,
            source_copy,
        });
    }
    Ok(out)
}

pub(crate) fn role_to_system(role: &str) -> &'static str {
    match role {
        "narrator" => NARRATOR,
        "crowd" => CROWD,
        "extra_female" => EXTRA_FEMALE,
        _ => EXTRA_MALE,
    }
}

pub(crate) fn legacy_metadata(
    span: &SpanRow,
    id_to_public: &BTreeMap<i64, String>,
) -> (&'static str, String, &'static str, Option<String>) {
    let identity = span
        .character_id
        .and_then(|cid| id_to_public.get(&cid).cloned());
    if span.role == "narrator" {
        let pov_type = if identity.is_some() {
            "first_person"
        } else {
            "third_person"
        };
        return ("narration", NARRATOR.to_owned(), pov_type, identity);
    }
    let speaker = identity.unwrap_or_else(|| role_to_system(&span.role).to_owned());
    ("dialogue", speaker, "third_person", None)
}

pub(crate) fn is_dialogue_narrator_span(
    db: &Connection,
    span: &SpanRow,
    id_to_public: &BTreeMap<i64, String>,
) -> Result<bool> {
    let (legacy_type, legacy_speaker, _, _) = legacy_metadata(span, id_to_public);
    let seg_type = if span.segment_type.is_empty() {
        legacy_type
    } else {
        span.segment_type.as_str()
    };
    if seg_type != "dialogue" {
        return Ok(false);
    }
    let speaker = if span.speaker_id.is_empty() {
        legacy_speaker.as_str()
    } else {
        span.speaker_id.as_str()
    };
    if speaker == NARRATOR || span.role == "narrator" {
        return Ok(true);
    }
    if span.role == "review"
        && !(span.character_id.is_some() || matches!(speaker, CROWD | EXTRA_MALE | EXTRA_FEMALE))
        && table_exists(db, "script_warnings")?
    {
        let warned: bool = db
            .query_row(
                "SELECT 1 FROM script_warnings WHERE chapter=(SELECT chapter FROM spans WHERE id=?1)
                 AND start<?2 AND end>?3 AND code='dialogue_narrator_speaker' LIMIT 1",
                params![span.id, span.end as i64, span.start as i64],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        return Ok(warned);
    }
    Ok(false)
}

pub(crate) fn chapter_pov(db: &Connection, chapter_id: i64) -> Result<Option<Value>> {
    let row: Option<(String, Option<String>)> = db
        .query_row(
            "SELECT pov_type, pov_character_id FROM chapter_povs WHERE chapter=?1",
            [chapter_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(row.map(|(pov_type, pov_character_id)| {
        json!({
            "pov_type": pov_type,
            "pov_character_id": pov_character_id,
        })
    }))
}

pub(crate) fn glossary(db: &Connection, version: &str) -> Result<BTreeMap<String, String>> {
    let mut stmt = db
        .prepare("SELECT original, translated FROM glossary WHERE language=?1 ORDER BY original")?;
    let rows = stmt.query_map([version], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut map = BTreeMap::new();
    for row in rows {
        let (k, v) = row?;
        map.insert(k, v);
    }
    Ok(map)
}

pub(crate) fn facts_before(db: &Connection, chapter_id: i64) -> Result<Vec<Value>> {
    // The facts index starts with chapter. Avoid per-chapter lookups for sparse histories.
    let dense: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM facts WHERE chapter < ?1
                       GROUP BY chapter HAVING count(*) >= 16)",
        [chapter_id],
        |r| r.get(0),
    )?;
    if dense && let Some(facts) = facts_before_ordered(db, chapter_id)? {
        return Ok(facts);
    }
    facts_before_sqlite(db, chapter_id)
}

#[derive(Default)]
struct FactSource {
    text: String,
    char_start: usize,
    byte_start: usize,
}

impl FactSource {
    fn quote(&mut self, start: i64, end: i64) -> Option<&str> {
        fn byte_at(text: &str, index: usize) -> Option<usize> {
            text.char_indices()
                .map(|(byte, _)| byte)
                .chain([text.len()])
                .nth(index)
        }

        // Facts are ordered by start. Retain the start, not the end, for overlapping quotes.
        let start = usize::try_from(start).ok()?;
        let len = usize::try_from(end).ok()?.checked_sub(start)?;
        let skip = start.checked_sub(self.char_start)?;
        self.byte_start += byte_at(&self.text[self.byte_start..], skip)?;
        self.char_start = start;
        let tail = &self.text[self.byte_start..];
        Some(&tail[..byte_at(tail, len)?])
    }
}

// The checkpoint is immutable. Read each active source once, without putting the body
// in the fact sorter. None requests the original query for nonstandard data or views.
fn facts_before_ordered(db: &Connection, chapter_id: i64) -> Result<Option<Vec<Value>>> {
    use rusqlite::types::ValueRef;

    let mut stmt = db.prepare(
        "SELECT c.id, c.title, f.kind, f.claim, f.start, f.provenance, f.end
         FROM facts f
         JOIN active_chapters c ON f.chapter = c.id
         WHERE c.id < ?1
         ORDER BY c.volume_id, c.id, f.start, f.rowid",
    )?;
    let mut chapters = db.prepare("SELECT text FROM active_chapters WHERE id = ?1 LIMIT 2")?;
    let mut fallback = db.prepare("SELECT substr(?1, ?2 + 1, ?3 - ?2)")?;
    let mut rows = stmt.query([chapter_id])?;
    let mut previous = None;
    let mut source = FactSource::default();
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let chapter = row.get::<_, i64>(0)?;
        if previous != Some(chapter) {
            let mut matches = chapters.query([chapter])?;
            let Some(active) = matches.next()? else {
                return Ok(None);
            };
            let Ok(text) = active.get_ref(0)?.as_str() else {
                return Ok(None);
            };
            if text.contains('\0') {
                return Ok(None);
            }
            source = FactSource {
                text: text.to_owned(),
                ..Default::default()
            };
            if matches.next()?.is_some() {
                return Ok(None);
            }
            previous = Some(chapter);
        }
        let bounds = (row.get_ref(4)?, row.get_ref(6)?);
        let (ValueRef::Integer(start), ValueRef::Integer(end)) = bounds else {
            return Ok(None);
        };
        let quote = match source.quote(start, end) {
            Some(slice) => slice.to_owned(),
            None => fallback.query_row(params![source.text, start, end], |r| r.get(0))?,
        };
        out.push(json!({
            "chapter": chapter,
            "title": row.get::<_, String>(1)?,
            "kind": row.get::<_, String>(2)?,
            "claim": row.get::<_, String>(3)?,
            "quote": quote,
            "provenance": row.get::<_, String>(5)?,
        }));
    }
    Ok(Some(out))
}

fn facts_before_sqlite(db: &Connection, chapter_id: i64) -> Result<Vec<Value>> {
    let mut stmt = db.prepare(
        "SELECT c.id, c.title, f.kind, f.claim,
                substr(c.text, f.start + 1, f.end - f.start), f.provenance
         FROM facts f
         JOIN active_chapters c ON f.chapter = c.id
         WHERE c.id < ?1
         ORDER BY c.volume_id, c.id, f.start, f.rowid",
    )?;
    let rows = stmt.query_map([chapter_id], |r| {
        Ok(json!({
            "chapter": r.get::<_, i64>(0)?,
            "title": r.get::<_, String>(1)?,
            "kind": r.get::<_, String>(2)?,
            "claim": r.get::<_, String>(3)?,
            "quote": r.get::<_, String>(4)?,
            "provenance": r.get::<_, String>(5)?,
        }))
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub(crate) fn address_preferences(
    db: &Connection,
    version: &str,
    id_to_public: &BTreeMap<i64, String>,
) -> Result<Vec<Value>> {
    let mut stmt = db.prepare(
        "SELECT speaker, target_kind, target, scope, chapter, start_offset, end_offset,
                self_term, address_term, note
         FROM address_rules
         WHERE version=?1 AND approved=1
           AND (chapter IS NULL OR chapter IN (SELECT id FROM active_chapters))
         ORDER BY version, speaker, target_kind, coalesce(target, -1), scope,
                  coalesce(chapter, -1), coalesce(start_offset, -1), id",
    )?;
    let rows = stmt.query_map([version], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<i64>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<i64>>(4)?,
            r.get::<_, Option<i64>>(5)?,
            r.get::<_, Option<i64>>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, String>(8)?,
            r.get::<_, String>(9)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (
            speaker,
            target_kind,
            target,
            scope,
            chapter,
            start_offset,
            end_offset,
            self_term,
            address_term,
            note,
        ) = row?;
        let speaker_pub = id_to_public.get(&speaker).cloned();
        let target_pub = target.and_then(|tid| id_to_public.get(&tid).cloned());
        out.push(json!({
            "speaker_id": speaker_pub,
            "addressee_kind": target_kind,
            "addressee_id": target_pub,
            "scope": scope,
            "chapter": chapter,
            "start": start_offset,
            "end": end_offset,
            "preference": {
                "self_term": self_term,
                "address_term": address_term,
                "note": note,
            }
        }));
    }
    Ok(out)
}

fn spans_cover(db: &Connection, chapter_id: i64, start: i64, end: i64) -> Result<bool> {
    let mut stmt = db.prepare(
        "SELECT start, end FROM spans WHERE chapter=?1 AND start>=?2 AND start<?3 ORDER BY start, end",
    )?;
    let rows = stmt.query_map(params![chapter_id, start, end], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
    })?;
    let mut cursor = start;
    for row in rows {
        let (lo, hi) = row?;
        if lo != cursor || hi <= lo {
            return Ok(false);
        }
        cursor = hi;
    }
    Ok(cursor == end)
}

fn analyze_status_done(db: &Connection, chapter_id: i64) -> Result<bool> {
    let chunk_uncertain: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM script_chunks WHERE chapter=?1 AND unit<0 AND state='uncertain')",
        [chapter_id],
        |r| r.get(0),
    )?;
    if chunk_uncertain {
        return Ok(false);
    }
    let state: Option<String> = db
        .query_row(
            "SELECT state FROM chapter_runs WHERE chapter=?1 AND kind='analyze' AND version=''",
            [chapter_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(state.as_deref() == Some("done"))
}

fn analysis_complete(db: &Connection, chapter_id: i64, char_len: i64) -> Result<bool> {
    if !spans_cover(db, chapter_id, 0, char_len)? {
        return Ok(false);
    }
    let unfinished_work: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM work WHERE chapter=?1 AND kind IN ('script','script_translation','reconcile','analyze') AND state!='done')",
        [chapter_id],
        |r| r.get(0),
    )?;
    if unfinished_work {
        return Ok(false);
    }
    analyze_status_done(db, chapter_id)
}

fn clip_summary_text(text: &str, limit: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= limit {
        return collapsed;
    }
    let prefix: String = collapsed.chars().take(limit.saturating_sub(1)).collect();
    let mut out = prefix.trim_end().to_owned();
    out.push('…');
    out
}

pub(crate) fn sample_evenly<T: Clone>(items: &[T], limit: usize) -> Vec<T> {
    if items.len() <= limit || limit <= 1 {
        return items.to_vec();
    }
    (0..limit)
        .map(|i| items[i * (items.len() - 1) / (limit - 1)].clone())
        .collect()
}

fn volume_summary_readonly(db: &Connection, volume_id: i64) -> Result<String> {
    let mut ch_stmt = db.prepare(
        "SELECT id, length(text) FROM active_chapters
         WHERE volume_id=?1 AND included AND trim(text, char(9,10,13,32))<>''
         ORDER BY id",
    )?;
    let chapters = ch_stmt
        .query_map([volume_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if chapters.is_empty() {
        return Ok(String::new());
    }
    for &(cid, char_len) in &chapters {
        if !analysis_complete(db, cid, char_len)? {
            return Ok(String::new());
        }
    }

    // Materialize lengths once per chapter for fact bounds. Unlike the completion
    // check above, the fact query also includes whitespace-only chapters.
    let mut fact_stmt = db.prepare(
        "WITH chapter_sizes AS MATERIALIZED (
             SELECT id, length(text) AS size FROM active_chapters c
             WHERE volume_id=?1 AND included
               AND EXISTS (SELECT 1 FROM facts WHERE chapter=c.id)
         )
         SELECT f.chapter, f.start, f.end, f.kind, substr(f.claim, 1, 240), f.provenance
         FROM facts f
         JOIN chapter_sizes c ON c.id=f.chapter
         WHERE f.start>=0 AND f.start<f.end AND f.end<=c.size
         ORDER BY f.chapter, f.start, f.end, f.kind, f.claim, f.provenance",
    )?;
    let fact_rows = fact_stmt.query_map([volume_id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
        ))
    })?;
    let mut events = Vec::new();
    let mut relations = Vec::new();
    let mut styles = Vec::new();
    let mut others = Vec::new();
    for row in fact_rows {
        let (cid, start, end, kind, claim, provenance) = row?;
        let note = if provenance == "inferred" {
            "suy luận"
        } else {
            "trực tiếp"
        };
        let line = format!(
            "{} [ch. {cid}, {start}:{end}, {note}]",
            clip_summary_text(&claim, 160)
        );
        match kind.as_str() {
            "diễn biến" => events.push(line),
            "quan hệ" | "xưng hô" => relations.push(line),
            "văn phong" => styles.push(line),
            _ => others.push(line),
        }
    }

    let mut lines = vec![format!("Tập {volume_id}")];
    if let Some((last_event, prior_events)) = events.split_last() {
        for row in sample_evenly(prior_events, 3) {
            lines.push(format!("Diễn biến: {row}"));
        }
        lines.push(format!("Mạch truyện cuối tập: {last_event}"));
    }
    for row in sample_evenly(&relations, 3) {
        lines.push(format!("Quan hệ: {row}"));
    }
    for row in sample_evenly(&styles, 2) {
        lines.push(format!("Văn phong: {row}"));
    }
    if let Some(other) = others.last() {
        lines.push(format!("Bối cảnh: {other}"));
    }
    if events.is_empty() {
        let first = chapters.first().expect("nonempty").0;
        let last = chapters.last().expect("nonempty").0;
        let opening: String = db.query_row(
            "SELECT substr(text, 1, 200) FROM chapters WHERE id=?1",
            [first],
            |r| r.get(0),
        )?;
        let closing: String = db.query_row(
            "SELECT substr(text, -155) FROM chapters WHERE id=?1",
            [last],
            |r| r.get(0),
        )?;
        lines.push(format!(
            "Đầu tập (trích đoạn ch. {first}): {}",
            clip_summary_text(&opening, 155)
        ));
        if first != last || closing != opening {
            lines.push(format!(
                "Cuối tập (trích đoạn ch. {last}): {}",
                clip_summary_text(&closing, 155)
            ));
        }
    }
    Ok(lines.join("\n").chars().take(MAX_SUMMARY_CHARS).collect())
}

pub(crate) fn earlier_background_readonly(
    db: &Connection,
    volume_id: i64,
) -> Result<BTreeMap<String, String>> {
    let mut stmt = db.prepare("SELECT id FROM volumes WHERE id<?1 ORDER BY id DESC")?;
    let prev_volumes = stmt
        .query_map([volume_id], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut summaries = Vec::new();
    let mut remaining = MAX_BACKGROUND_CHARS - BACKGROUND_HEADER.chars().count();
    for prev in prev_volumes {
        let summary = volume_summary_readonly(db, prev)?;
        if summary.is_empty() {
            continue;
        }
        let len = summary.chars().count();
        if len + 2 > remaining {
            break;
        }
        summaries.push(summary);
        remaining -= len + 2;
    }
    let mut out = BTreeMap::new();
    if !summaries.is_empty() {
        summaries.reverse();
        let mut combined = Vec::with_capacity(1 + summaries.len());
        combined.push(BACKGROUND_HEADER.to_owned());
        combined.extend(summaries);
        out.insert(
            "earlier_volume_background".to_owned(),
            combined.join("\n\n"),
        );
    }
    Ok(out)
}

#[cfg(test)]
mod summary_tests {
    use super::{
        BACKGROUND_HEADER, Connection, PythonCheckpointError, earlier_background_readonly,
        volume_summary_readonly,
    };

    fn summary_db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../../../importer/src/project-v12.sql"))
            .unwrap();
        db.execute_batch(
            "INSERT INTO volumes(id,title) VALUES(1,'Previous'),(2,'Current');
             INSERT INTO volume_runs(volume_id,number) VALUES(1,2);
             INSERT INTO chapters(id,title,text,included,volume_id,run_number) VALUES
                (1,'Opening','漢🙂',1,1,1), (2,'Blank',char(9,10,13,32),1,1,1),
                (3,'Excluded','abc',0,1,1), (4,'Inactive','abc',1,1,2), (5,'Next','abc',1,2,1);
             INSERT INTO spans(chapter,role,start,end) VALUES(1,'narrator',0,2);
             INSERT INTO chapter_runs VALUES(1,'analyze','','done');",
        )
        .unwrap();
        db
    }

    #[test]
    fn previous_summary_keeps_active_fact_scope_bounds_and_order() {
        let db = summary_db();
        db.execute_batch(
            "UPDATE chapters SET text=text||char(0)||'界' WHERE id=1;
             INSERT INTO facts VALUES
                (2,0,0,4,'diễn biến','Blank','inferred'),
                (1,0,0,2,'diễn biến','Opening','direct'),
                (1,0,1,2,'quan hệ','Tie','inferred'),
                (1,1,1,2,'quan hệ','Tie','direct'),
                (1,0,0,3,'other','Past NUL','direct'),
                (1,0,-1,1,'other','Negative','direct'),
                (1,0,1,1,'other','Empty','direct'),
                (1,0,2,1,'other','Inverted','direct'),
                (3,0,0,1,'other','Excluded','direct'),
                (4,0,0,1,'other','Inactive','direct'),
                (5,0,0,1,'other','Next','direct');
             PRAGMA query_only=ON;",
        )
        .unwrap();
        let background = earlier_background_readonly(&db, 2).unwrap();
        assert_eq!(
            background["earlier_volume_background"],
            format!(
                "{BACKGROUND_HEADER}\n\nTập 1\n\
                 Diễn biến: Opening [ch. 1, 0:2, trực tiếp]\n\
                 Mạch truyện cuối tập: Blank [ch. 2, 0:4, suy luận]\n\
                 Quan hệ: Tie [ch. 1, 1:2, trực tiếp]\n\
                 Quan hệ: Tie [ch. 1, 1:2, suy luận]"
            )
        );
    }

    #[test]
    fn previous_summary_falls_back_only_for_complete_volumes() {
        let db = summary_db();
        db.execute_batch("INSERT INTO facts VALUES(1,0,0,3,'diễn biến','Overflow','direct')")
            .unwrap();
        assert_eq!(
            volume_summary_readonly(&db, 1).unwrap(),
            "Tập 1\nĐầu tập (trích đoạn ch. 1): 漢🙂"
        );
        db.execute_batch(
            "INSERT INTO script_chunks(chapter,version,unit,state) VALUES(1,'',-2,'uncertain')",
        )
        .unwrap();
        assert!(earlier_background_readonly(&db, 2).unwrap().is_empty());
    }

    #[test]
    fn previous_summary_propagates_fractional_fact_offset_errors() {
        let db = summary_db();
        db.execute_batch("INSERT INTO facts VALUES(1,0,0,1.5,'other','Fractional','direct')")
            .unwrap();
        assert!(matches!(
            volume_summary_readonly(&db, 1),
            Err(PythonCheckpointError::Sqlite(_))
        ));
    }
}

pub(crate) fn reference_context(
    db: &Connection,
    chapter: &ChapterRow,
    spans: &[SpanRow],
) -> Result<Value> {
    let mut title_stmt = db.prepare(
        "SELECT substr(title, 1, 96) FROM active_chapters WHERE included AND volume_id=?1 ORDER BY id",
    )?;
    let titles = title_stmt
        .query_map([chapter.volume_id], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut fact_stmt = db.prepare(
        "SELECT c.id, substr(c.title, 1, 80), f.kind, substr(f.claim, 1, 180), f.provenance
         FROM active_chapters c
         JOIN facts f ON c.id=f.chapter
         WHERE c.included AND c.volume_id=?1
         ORDER BY c.id, f.start, f.rowid",
    )?;
    let fact_rows = fact_stmt.query_map([chapter.volume_id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    let mut volume_facts = Vec::new();
    let mut chapter_facts = Vec::new();
    for row in fact_rows {
        let (cid, title, kind, claim, provenance) = row?;
        let fact = json!({
            "chapter": title,
            "kind": kind,
            "claim": claim,
            "provenance": provenance,
        });
        if cid == chapter.id {
            chapter_facts.push(fact);
        } else {
            volume_facts.push(fact);
        }
    }

    let sampled_spans = sample_evenly(spans, 5);
    let source_excerpts: Vec<String> = sampled_spans
        .into_iter()
        .map(|s| s.text.chars().take(220).collect())
        .collect();
    Ok(json!({
        "volume_context": {
            "chapters": sample_evenly(&titles, 24),
            "facts": sample_evenly(&volume_facts, 10),
        },
        "chapter_context": {
            "facts": sample_evenly(&chapter_facts, 10),
            "source_excerpts": source_excerpts,
        }
    }))
}

pub(crate) fn spans_to_chunk_metadata(
    chunk: &Chunk,
    chunk_spans: &[&SpanRow],
    saved_meta: Option<&Value>,
    id_to_public: &BTreeMap<i64, String>,
) -> (Vec<SourceSentence>, Value) {
    let start_to_sid: BTreeMap<usize, usize> = chunk
        .sentences
        .iter()
        .map(|row| (row.start, row.id))
        .collect();
    let end_to_sid: BTreeMap<usize, usize> = chunk
        .sentences
        .iter()
        .map(|row| (row.end, row.id))
        .collect();
    let exact_alignment = chunk_spans
        .iter()
        .all(|span| start_to_sid.contains_key(&span.start) && end_to_sid.contains_key(&span.end));

    let mut sentences = Vec::new();
    let mut segments = Vec::new();
    if exact_alignment {
        sentences.extend(chunk.sentences.iter().cloned());
        for span in chunk_spans {
            segments.push(segment_json_from_span(
                start_to_sid[&span.start],
                end_to_sid[&span.end],
                span,
                id_to_public,
            ));
        }
    } else {
        let mut next_id = 1usize;
        for span in chunk_spans {
            let pieces = numbered_sentences(&span.text);
            let texts: Vec<String> = if pieces.is_empty() {
                vec![span.text.clone()]
            } else {
                pieces.into_iter().map(|p| p.text).collect()
            };
            let first_sid = next_id;
            let mut cursor = span.start;
            for p_text in texts {
                let len = p_text.chars().count();
                sentences.push(SourceSentence {
                    id: next_id,
                    text: p_text,
                    start: cursor,
                    end: cursor + len,
                });
                cursor += len;
                next_id += 1;
            }
            let last_sid = next_id - 1;
            segments.push(segment_json_from_span(
                first_sid,
                last_sid,
                span,
                id_to_public,
            ));
        }
    }

    let meta_obj = saved_meta.and_then(Value::as_object);
    let default_pov_type = segments
        .first()
        .and_then(|seg| seg.get("pov_type"))
        .and_then(Value::as_str)
        .unwrap_or("third_person");
    let pov_type = meta_obj
        .and_then(|m| m.get("pov_type"))
        .and_then(Value::as_str)
        .filter(|v| matches!(*v, "first_person" | "third_person"))
        .unwrap_or(default_pov_type)
        .to_owned();
    let default_pov_char = segments
        .first()
        .and_then(|seg| seg.get("pov_character_id"))
        .cloned()
        .unwrap_or(Value::Null);
    let pov_character_id = meta_obj
        .and_then(|m| m.get("pov_character_id"))
        .cloned()
        .unwrap_or(default_pov_char);
    let array_or_empty = |key: &str| -> Value {
        meta_obj
            .and_then(|m| m.get(key))
            .filter(|v| v.is_array())
            .cloned()
            .unwrap_or_else(|| json!([]))
    };

    let metadata = json!({
        "pov_type": pov_type,
        "pov_character_id": pov_character_id,
        "segments": segments,
        "temp_entities": array_or_empty("temp_entities"),
        "facts": array_or_empty("facts"),
        "aliases": array_or_empty("aliases"),
        "pauses": array_or_empty("pauses"),
    });
    (sentences, metadata)
}

fn segment_json_from_span(
    first: usize,
    last: usize,
    span: &SpanRow,
    id_to_public: &BTreeMap<i64, String>,
) -> Value {
    let (legacy_type, legacy_speaker, legacy_pov_type, legacy_pov_char) =
        legacy_metadata(span, id_to_public);
    let effective_type = if span.segment_type.is_empty() {
        legacy_type
    } else {
        span.segment_type.as_str()
    };
    let effective_speaker = if span.speaker_id.is_empty() {
        legacy_speaker
    } else {
        span.speaker_id.clone()
    };
    let effective_pov_type = if span.segment_type.is_empty() {
        legacy_pov_type
    } else {
        span.pov_type.as_str()
    };
    let effective_pov_char = if span.segment_type.is_empty() {
        legacy_pov_char
    } else {
        span.pov_character_id.clone()
    };
    let listener_id = if span.addressee_kind == "character" {
        span.addressee_id
            .and_then(|id| id_to_public.get(&id).cloned())
    } else {
        None
    };
    let addressee_kind = if listener_id.is_some() || span.addressee_kind != "character" {
        span.addressee_kind.as_str()
    } else {
        "unknown"
    };
    let emotion = if span.emotion.is_empty() {
        "neutral"
    } else {
        span.emotion.as_str()
    };
    json!({
        "first": first,
        "last": last,
        "type": effective_type,
        "speaker_id": effective_speaker,
        "emotion": emotion,
        "pov_type": effective_pov_type,
        "pov_character_id": effective_pov_char,
        "addressee_kind": addressee_kind,
        "addressee_id": listener_id,
    })
}

pub(crate) fn parse_segment_type(raw: &str) -> Result<SegmentType> {
    match raw {
        "narration" => Ok(SegmentType::Narration),
        "inner_thought" => Ok(SegmentType::InnerThought),
        "dialogue" => Ok(SegmentType::Dialogue),
        _ => Err(PythonCheckpointError::InvalidInput(format!(
            "invalid segment_type '{raw}'"
        ))),
    }
}

pub(crate) fn parse_pov_type(raw: &str) -> Result<PovType> {
    match raw {
        "first_person" => Ok(PovType::FirstPerson),
        "third_person" => Ok(PovType::ThirdPerson),
        _ => Err(PythonCheckpointError::InvalidInput(format!(
            "invalid pov_type '{raw}'"
        ))),
    }
}

pub(crate) fn parse_listener_kind(raw: &str) -> Result<ListenerKind> {
    match raw {
        "unknown" => Ok(ListenerKind::Unknown),
        "character" => Ok(ListenerKind::Character),
        "self" => Ok(ListenerKind::SelfAddress),
        "group" => Ok(ListenerKind::Group),
        _ => Err(PythonCheckpointError::InvalidInput(format!(
            "invalid addressee_kind '{raw}'"
        ))),
    }
}

pub(crate) fn prior_pov_character_ids(
    db: &Connection,
    chapter_id: i64,
    chapter_pov: Option<&Value>,
) -> Result<Vec<String>> {
    let mut stmt = db.prepare(
        "SELECT DISTINCT pov_character_id FROM spans
         WHERE chapter<=?1 AND pov_type='first_person' AND pov_character_id IS NOT NULL",
    )?;
    let mut set = BTreeSet::new();
    for row in stmt.query_map([chapter_id], |r| r.get::<_, String>(0))? {
        set.insert(row?);
    }
    if let Some(id) = chapter_pov
        .and_then(|v| v.get("pov_character_id"))
        .and_then(Value::as_str)
    {
        set.insert(id.to_owned());
    }
    Ok(set.into_iter().collect())
}

pub(crate) fn valid_speaker_id(id: &str, by_public: &BTreeMap<String, Character>) -> bool {
    is_system(id) || by_public.contains_key(id)
}

#[cfg(test)]
mod fact_tests {
    use super::*;
    use reader_script::prompt::request_digest;

    fn history() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE chapters(id INTEGER, volume_id INTEGER, title TEXT, text TEXT,
                                   included INTEGER, active INTEGER);
             CREATE VIEW active_chapters AS SELECT * FROM chapters WHERE active;
             CREATE TABLE facts(chapter INTEGER, start INTEGER, end INTEGER, kind TEXT,
                                claim TEXT, provenance TEXT);
             INSERT INTO chapters VALUES (1,2,'Later volume','終🌠é',0,1),
                (2,1,'Dense','',1,1), (3,1,'Inactive','x',1,0), (4,1,'Current','y',1,1);
             INSERT INTO facts VALUES (1,0,2,'k','excluded','p'), (3,0,1,'k','inactive','p'),
                (4,0,1,'k','current','p'), (2,1,4,'k','z','p'), (2,1,3,'k','a','p'),
                (2,2,5,'k','overlap','p'), (2,129998,130000,'k','tail','p'),
                (2,130000,130000,'k','empty','p');
             WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<32)
             INSERT INTO facts SELECT 2,n*4000+2,n*4000+33,'k',n,'p' FROM ids;",
        )
        .unwrap();
        db.execute(
            "UPDATE chapters SET text=?1 WHERE id=2",
            ["A界💡e\u{301}".repeat(26_000)],
        )
        .unwrap();
        db
    }

    #[test]
    fn facts_before_preserves_order_unicode_and_digest() {
        let db = history();
        db.execute_batch("PRAGMA query_only=ON").unwrap();
        let expected = facts_before_sqlite(&db, 4).unwrap();
        let actual = facts_before(&db, 4).unwrap();
        assert_eq!(facts_before_ordered(&db, 4).unwrap().unwrap(), expected);
        assert_eq!(actual.len(), 38);
        assert_eq!(actual[0]["quote"], "界💡e");
        assert_eq!(actual[1]["quote"], "界💡");
        assert_eq!(actual[2]["quote"], "💡e\u{301}");
        assert_eq!(actual[35]["quote"], "e\u{301}");
        assert_eq!(actual[36]["quote"], "");
        assert_eq!(actual[37]["quote"], "終🌠");
        assert_eq!(
            serde_json::to_vec(&actual).unwrap(),
            serde_json::to_vec(&expected).unwrap()
        );
        assert_eq!(
            request_digest(&[Value::Array(actual)]).unwrap(),
            request_digest(&[Value::Array(expected)]).unwrap()
        );
    }

    #[test]
    fn facts_before_respects_sparse_history_and_active_view_text() {
        let db = history();
        assert!(facts_before(&db, 1).unwrap().is_empty());
        assert_eq!(
            facts_before(&db, 2).unwrap(),
            facts_before_sqlite(&db, 2).unwrap()
        );
        db.execute_batch(
            "DROP VIEW active_chapters;
             CREATE VIEW active_chapters AS
               SELECT id, volume_id, title, 'XY'||text AS text FROM chapters WHERE active;",
        )
        .unwrap();
        let facts = facts_before(&db, 4).unwrap();
        assert_eq!(facts[0]["quote"], "YA界");
        assert_eq!(facts, facts_before_sqlite(&db, 4).unwrap());
    }

    #[test]
    fn facts_before_uses_sqlite_for_out_of_range_quotes() {
        let db = history();
        db.execute_batch(
            "INSERT INTO facts VALUES (2,-1,2,'k','negative','p'), (2,4,1,'k','reverse','p'),
                (2,4,300000,'k','overflow','p'), (2,130001,130002,'k','past','p'),
                (2,9223372036854775807,0,'k','max','p');",
        )
        .unwrap();
        assert_eq!(
            facts_before_ordered(&db, 4).unwrap().unwrap(),
            facts_before_sqlite(&db, 4).unwrap()
        );
    }

    #[test]
    fn facts_before_replays_ambiguous_or_malformed_rows_in_sqlite() {
        for change in [
            "UPDATE chapters SET text='a'||char(0)||'b' WHERE id=2",
            "UPDATE chapters SET text=CAST(x'61ff' AS TEXT) WHERE id=2",
            "UPDATE chapters SET text=x'6162' WHERE id=2",
            "INSERT INTO chapters VALUES (2,1,'Duplicate','other',1,1)",
            "UPDATE facts SET start=1.5 WHERE claim='z'",
            "UPDATE facts SET end='invalid' WHERE claim='a'",
            "UPDATE facts SET end=NULL WHERE claim='overlap'",
        ] {
            let db = history();
            db.execute_batch(change).unwrap();
            assert!(facts_before_ordered(&db, 4).unwrap().is_none(), "{change}");
            assert_eq!(
                facts_before(&db, 4).map_err(|e| e.to_string()),
                facts_before_sqlite(&db, 4).map_err(|e| e.to_string()),
                "{change}"
            );
        }
    }
}
