use std::collections::{BTreeMap, BTreeSet, HashMap};

use reader_script::analysis::{Analysis, AnalysisContext, AnalysisMode, Pov, TempEntity};
use reader_script::identities::{Character, IdentityMap, name_key};
use reader_script::prompt::{
    METADATA_INSTRUCTION, RECONCILE_SEMANTIC_INSTRUCTION, SCRIPT_SEMANTIC_INSTRUCTION, Schema,
    batch_instruction, request_digest, target_locale,
};
use reader_script::reconcile::{Action, ReconcileContext, Reconciliation, remap_segment};
use reader_script::segmentation::{self, Chunk};
use reader_script::translation;
use reader_script::{Payload, Value};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, json};

use super::context::{
    ChapterRow, RegistryData, SpanRow, address_preferences, chapter_pov, chapter_source_language,
    earlier_background_readonly, facts_before, glossary, is_dialogue_narrator_span,
    is_original_language, language_code, legacy_metadata, load_active_chapter, load_registry,
    load_spans, parse_listener_kind, parse_pov_type, parse_segment_type, prior_pov_character_ids,
    reference_context, setting, spans_to_chunk_metadata, valid_speaker_id, volume_source_info,
};
use super::prescan_prompt::{
    PYTHON_PRESCAN_INSTRUCTION, python_prescan_schema, validate_saved_prescan,
};
use super::readonly::{check_unsupported_rerun_state, table_exists};
use super::{
    BlockReason, BlockedContinue, CheckpointStage, ContinueOutcome, ContinueRequest,
    PartialContinue, PrescanCheckpoint, PythonCheckpointError, PythonProviderConfig, Result,
    ReusableChapter, ReusablePhase1, ReusablePrescan, ReusableTranslationBatch,
    UncertainReceiptKey, UnsupportedOperation,
};
use crate::Passage;

fn system_roles_json() -> Value {
    json!({
        "SYS_NARRATOR": "Người kể chuyện",
        "SYS_CROWD": "Đám đông",
        "SYS_EXTRA_MALE": "Vai phụ nam",
        "SYS_EXTRA_FEMALE": "Vai phụ nữ",
    })
}

fn volume_prescan_anchor_chapter(db: &Connection, volume_id: i64) -> Result<Option<i64>> {
    let anchor: Option<i64> = db
        .query_row(
            "SELECT id FROM active_chapters
             WHERE volume_id=?1 AND included=1 AND trim(text, char(9,10,13,32))<>''
             ORDER BY id LIMIT 1",
            [volume_id],
            |r| r.get(0),
        )
        .optional()?;
    if anchor.is_some() {
        return Ok(anchor);
    }
    Ok(db
        .query_row(
            "SELECT id FROM active_chapters WHERE volume_id=?1 ORDER BY id LIMIT 1",
            [volume_id],
            |r| r.get(0),
        )
        .optional()?)
}

pub(crate) fn inspect_volume_prescan(
    db: &Connection,
    novel_id: &str,
    volume_id: i64,
    provider: &PythonProviderConfig,
) -> Result<PrescanCheckpoint> {
    let vol_row: Option<(Option<String>, Option<String>)> = db
        .query_row(
            "SELECT source_path, source_sha256 FROM volumes WHERE id=?1",
            [volume_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((source_path, source_sha256)) = vol_row else {
        return Err(PythonCheckpointError::MissingVolume(volume_id));
    };
    let active_run: Option<i64> = db
        .query_row(
            "SELECT number FROM volume_runs WHERE volume_id=?1 AND active=1",
            [volume_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(run_number) = active_run else {
        return Ok(PrescanCheckpoint::Blocked(BlockReason::InvalidCheckpoint {
            stage: CheckpointStage::Prescan,
            detail: format!("volume {volume_id} has no active run in volume_runs"),
        }));
    };

    // Check work(kind='prescan') for uncertain, failed, or running states across this volume.
    let mut work_stmt = db.prepare(
        "SELECT w.chapter, w.kind, w.version, w.unit, w.state
         FROM work w
         JOIN active_chapters c ON c.id = w.chapter
         WHERE c.volume_id = ?1 AND w.kind = 'prescan'
         ORDER BY w.chapter, w.unit",
    )?;
    let work_rows = work_stmt
        .query_map([volume_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut uncertain = Vec::new();
    let mut failed = Vec::new();
    let mut running = Vec::new();
    for (ch, kind, ver, unit, state) in work_rows {
        let key = UncertainReceiptKey {
            chapter_id: ch,
            kind,
            version: ver,
            unit,
        };
        match state.as_str() {
            "uncertain" => uncertain.push(key),
            "failed" => failed.push(key),
            "running" => running.push(key),
            _ => {}
        }
    }

    let vp_row: Option<(String, String, String)> = db
        .query_row(
            "SELECT fingerprint, state, result
             FROM volume_prescans
             WHERE volume_id=?1 AND run_number=?2",
            params![volume_id, run_number],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;

    if let Some((_, ref vp_state, _)) = vp_row
        && vp_state == "uncertain"
        && uncertain.is_empty()
    {
        let anchor = volume_prescan_anchor_chapter(db, volume_id)?.unwrap_or(0);
        uncertain.push(UncertainReceiptKey {
            chapter_id: anchor,
            kind: "prescan".into(),
            version: String::new(),
            unit: 0,
        });
    }
    if !uncertain.is_empty() {
        return Ok(PrescanCheckpoint::Blocked(BlockReason::Uncertain {
            receipts: uncertain,
        }));
    }

    let eligible = source_path.as_deref().is_some_and(|p| {
        let lower = p.to_ascii_lowercase();
        lower.ends_with(".epub") || lower.ends_with(".pdf")
    });
    if !eligible {
        return Ok(PrescanCheckpoint::NotEligible);
    }

    if let Some((_, ref vp_state, _)) = vp_row {
        if vp_state == "failed" && failed.is_empty() {
            let anchor = volume_prescan_anchor_chapter(db, volume_id)?.unwrap_or(0);
            failed.push(UncertainReceiptKey {
                chapter_id: anchor,
                kind: "prescan".into(),
                version: String::new(),
                unit: 0,
            });
        } else if vp_state == "running" && running.is_empty() {
            let anchor = volume_prescan_anchor_chapter(db, volume_id)?.unwrap_or(0);
            running.push(UncertainReceiptKey {
                chapter_id: anchor,
                kind: "prescan".into(),
                version: String::new(),
                unit: 0,
            });
        }
    }
    if !failed.is_empty() {
        return Ok(PrescanCheckpoint::Blocked(BlockReason::Failed {
            receipts: failed,
        }));
    }
    if !running.is_empty() {
        return Ok(PrescanCheckpoint::Blocked(BlockReason::Running {
            receipts: running,
        }));
    }

    let Some((stored_fp, vp_state, vp_result)) = vp_row else {
        return Ok(PrescanCheckpoint::Pending);
    };
    if vp_state == "pending" {
        return Ok(PrescanCheckpoint::Pending);
    }
    if vp_state != "done" {
        return Ok(PrescanCheckpoint::Blocked(BlockReason::InvalidCheckpoint {
            stage: CheckpointStage::Prescan,
            detail: format!("unexpected volume_prescans state '{vp_state}'"),
        }));
    }

    let mut ch_stmt = db.prepare(
        "SELECT id, title, text FROM chapters
         WHERE volume_id=?1 AND run_number=?2 AND included=1
         ORDER BY id",
    )?;
    let raw_chapters = ch_stmt
        .query_map(params![volume_id, run_number], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut chapters_json = Vec::new();
    let mut chapter_texts = BTreeMap::new();
    for (cid, title, text) in raw_chapters {
        if !text.trim().is_empty() {
            chapters_json.push(json!({"id": cid, "title": title, "text": text}));
            chapter_texts.insert(cid, text);
        }
    }
    if chapters_json.is_empty() {
        return Ok(PrescanCheckpoint::Blocked(BlockReason::InvalidCheckpoint {
            stage: CheckpointStage::Prescan,
            detail: format!("volume {volume_id} has no non-empty included chapters"),
        }));
    }

    let config = [
        provider.base_url.as_str(),
        provider.model.as_str(),
        provider.mode_str(),
    ];
    let cache = json!({
        "config": config,
        "instruction": PYTHON_PRESCAN_INSTRUCTION,
        "schema": python_prescan_schema(),
    });
    let source_pair = json!([source_path, source_sha256]);
    let expected_fp = request_digest(&[
        json!(volume_id),
        json!(run_number),
        source_pair,
        Value::Array(chapters_json),
        cache,
    ])?;

    if stored_fp != expected_fp {
        return Ok(PrescanCheckpoint::Blocked(BlockReason::HashMismatch {
            stage: CheckpointStage::Prescan,
            unit: 0,
            expected_hash: expected_fp,
            stored_hash: Some(stored_fp),
        }));
    }

    let registry = load_registry(db, novel_id)?;
    let validated = match validate_saved_prescan(&vp_result, &chapter_texts, &registry.by_public) {
        Ok(v) => v,
        Err(detail) => {
            if detail.contains("_pov_resolution_done") {
                return Ok(PrescanCheckpoint::Pending);
            }
            return Ok(PrescanCheckpoint::Blocked(BlockReason::InvalidCheckpoint {
                stage: CheckpointStage::Prescan,
                detail,
            }));
        }
    };

    Ok(PrescanCheckpoint::Reusable(ReusablePrescan {
        volume_id,
        run_number,
        fingerprint: stored_fp,
        pov_resolution_done: validated.pov_resolution_done,
        characters: validated.characters,
        chapter_povs: validated.chapter_povs,
    }))
}

fn collect_phase1_uncertain(db: &Connection, chapter_id: i64) -> Result<Vec<UncertainReceiptKey>> {
    let mut keys = BTreeSet::new();
    let mut work_stmt = db.prepare(
        "SELECT chapter, kind, version, unit
         FROM work
         WHERE chapter=?1 AND state='uncertain'
           AND kind IN ('script','reconcile','analyze','scene','speaker_repair')",
    )?;
    for row in work_stmt.query_map([chapter_id], |r| {
        Ok(UncertainReceiptKey {
            chapter_id: r.get(0)?,
            kind: r.get(1)?,
            version: r.get(2)?,
            unit: r.get(3)?,
        })
    })? {
        keys.insert(row?);
    }
    let mut chunk_stmt = db.prepare(
        "SELECT version, unit FROM script_chunks
         WHERE chapter=?1 AND state='uncertain' AND unit<0",
    )?;
    for row in chunk_stmt.query_map([chapter_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })? {
        let (ver, unit) = row?;
        let key = if unit == -1 {
            UncertainReceiptKey {
                chapter_id,
                kind: "reconcile".into(),
                version: ver,
                unit: 0,
            }
        } else {
            UncertainReceiptKey {
                chapter_id,
                kind: "script".into(),
                version: ver,
                unit: -2 - unit,
            }
        };
        keys.insert(key);
    }
    Ok(keys.into_iter().collect())
}

fn collect_phase2_uncertain(
    db: &Connection,
    chapter_id: i64,
    version: &str,
) -> Result<Vec<UncertainReceiptKey>> {
    let mut keys = BTreeSet::new();
    let mut work_stmt = db.prepare(
        "SELECT chapter, kind, version, unit
         FROM work
         WHERE chapter=?1 AND state='uncertain'
           AND kind IN ('script_translation','translate','address')
           AND (version=?2 OR version='')",
    )?;
    for row in work_stmt.query_map(params![chapter_id, version], |r| {
        Ok(UncertainReceiptKey {
            chapter_id: r.get(0)?,
            kind: r.get(1)?,
            version: r.get(2)?,
            unit: r.get(3)?,
        })
    })? {
        keys.insert(row?);
    }
    let mut chunk_stmt = db.prepare(
        "SELECT unit FROM script_chunks
         WHERE chapter=?1 AND version=?2 AND state='uncertain' AND unit>=0",
    )?;
    for row in chunk_stmt.query_map(params![chapter_id, version], |r| r.get::<_, i64>(0))? {
        let unit = row?;
        let is_script_uncertain: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM work
             WHERE chapter=?1 AND kind='script' AND version=?2 AND unit=?3 AND state='uncertain')",
            params![chapter_id, version, unit],
            |r| r.get(0),
        )?;
        if !is_script_uncertain {
            keys.insert(UncertainReceiptKey {
                chapter_id,
                kind: "script_translation".into(),
                version: version.to_owned(),
                unit,
            });
        }
    }
    Ok(keys.into_iter().collect())
}

fn collect_phase1_non_done_states(
    db: &Connection,
    chapter_id: i64,
) -> Result<(Vec<UncertainReceiptKey>, Vec<UncertainReceiptKey>)> {
    let mut failed = BTreeSet::new();
    let mut running = BTreeSet::new();
    let mut work_stmt = db.prepare(
        "SELECT chapter, kind, version, unit, state
         FROM work
         WHERE chapter=?1 AND state IN ('failed','running')
           AND kind IN ('script','reconcile','analyze','scene','speaker_repair')",
    )?;
    for row in work_stmt.query_map([chapter_id], |r| {
        Ok((
            UncertainReceiptKey {
                chapter_id: r.get(0)?,
                kind: r.get(1)?,
                version: r.get(2)?,
                unit: r.get(3)?,
            },
            r.get::<_, String>(4)?,
        ))
    })? {
        let (key, state) = row?;
        if state == "failed" {
            failed.insert(key);
        } else {
            running.insert(key);
        }
    }
    let mut chunk_stmt = db.prepare(
        "SELECT version, unit, state FROM script_chunks
         WHERE chapter=?1 AND state IN ('failed','running') AND unit<0",
    )?;
    for row in chunk_stmt.query_map([chapter_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
        ))
    })? {
        let (ver, unit, state) = row?;
        let key = if unit == -1 {
            UncertainReceiptKey {
                chapter_id,
                kind: "reconcile".into(),
                version: ver,
                unit: 0,
            }
        } else {
            UncertainReceiptKey {
                chapter_id,
                kind: "script".into(),
                version: ver,
                unit: -2 - unit,
            }
        };
        if state == "failed" {
            failed.insert(key);
        } else {
            running.insert(key);
        }
    }
    Ok((failed.into_iter().collect(), running.into_iter().collect()))
}

fn collect_phase2_non_done_states(
    db: &Connection,
    chapter_id: i64,
    version: &str,
) -> Result<(Vec<UncertainReceiptKey>, Vec<UncertainReceiptKey>)> {
    let mut failed = BTreeSet::new();
    let mut running = BTreeSet::new();
    let mut work_stmt = db.prepare(
        "SELECT chapter, kind, version, unit, state
         FROM work
         WHERE chapter=?1 AND state IN ('failed','running')
           AND kind IN ('script_translation','translate','address')
           AND (version=?2 OR version='')",
    )?;
    for row in work_stmt.query_map(params![chapter_id, version], |r| {
        Ok((
            UncertainReceiptKey {
                chapter_id: r.get(0)?,
                kind: r.get(1)?,
                version: r.get(2)?,
                unit: r.get(3)?,
            },
            r.get::<_, String>(4)?,
        ))
    })? {
        let (key, state) = row?;
        if state == "failed" {
            failed.insert(key);
        } else {
            running.insert(key);
        }
    }
    let mut chunk_stmt = db.prepare(
        "SELECT unit, state FROM script_chunks
         WHERE chapter=?1 AND version=?2 AND state IN ('failed','running') AND unit>=0",
    )?;
    for row in chunk_stmt.query_map(params![chapter_id, version], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })? {
        let (unit, state) = row?;
        let key = UncertainReceiptKey {
            chapter_id,
            kind: "script_translation".into(),
            version: version.to_owned(),
            unit,
        };
        if state == "failed" {
            failed.insert(key);
        } else {
            running.insert(key);
        }
    }
    Ok((failed.into_iter().collect(), running.into_iter().collect()))
}

struct Phase1Fingerprints {
    config: [String; 3],
    base_fp: String,
    combined_fp: String,
    meta_fp: String,
}

fn compute_phase1_fingerprints(
    db: &Connection,
    chapter: &ChapterRow,
    version: &str,
    provider: &PythonProviderConfig,
    registry: &RegistryData,
    spans: &[SpanRow],
    chunk: &Chunk,
) -> Result<Phase1Fingerprints> {
    let config = [
        provider.base_url.clone(),
        provider.model.clone(),
        provider.mode_str().to_owned(),
    ];
    let background = earlier_background_readonly(db, chapter.volume_id)?;
    let ch_pov = chapter_pov(db, chapter.id)?;
    let gloss = glossary(db, version)?;
    let facts = facts_before(db, chapter.id)?;
    let prefs = address_preferences(db, version, &registry.id_to_public)?;
    let style_guide = setting(db, "translation_style")?
        .unwrap_or_default()
        .trim()
        .to_owned();

    let protected_set: BTreeSet<(usize, usize)> = chunk.protected_ranges.iter().copied().collect();
    let protected_spans: Vec<Value> = spans
        .iter()
        .filter(|span| protected_set.contains(&(span.start, span.end)))
        .map(|span| {
            let speaker_id = if span.speaker_id.is_empty() {
                legacy_metadata(span, &registry.id_to_public).1
            } else {
                span.speaker_id.clone()
            };
            json!({
                "start": span.start,
                "end": span.end,
                "speaker_id": speaker_id,
                "addressee_kind": span.addressee_kind,
                "addressee_id": span.addressee_id,
                "text_vi": span.translation,
            })
        })
        .collect();

    let seed_rest = vec![
        json!(version),
        json!(SCRIPT_SEMANTIC_INSTRUCTION),
        Schema::Combined.json(),
        json!(background),
        json!(ch_pov),
        json!(gloss),
        json!(facts),
        json!(prefs),
        json!(protected_spans),
    ];
    let mut seed_full = Vec::with_capacity(1 + seed_rest.len());
    seed_full.push(json!(config));
    seed_full.extend(seed_rest.iter().cloned());

    let base_fp = request_digest(&[
        Value::Array(seed_full),
        json!(chapter.text),
        json!(chunk.start),
        json!(chunk.end),
        json!(chunk.protected_boundaries),
    ])?;
    let combined_fp = if style_guide.is_empty() {
        base_fp.clone()
    } else {
        request_digest(&[json!(base_fp), json!(style_guide)])?
    };
    let meta_fp = request_digest(&[
        Value::Array(seed_rest),
        json!(chapter.text),
        json!(chunk.start),
        json!(chunk.end),
        json!(chunk.protected_boundaries),
        json!(METADATA_INSTRUCTION),
        Schema::Analysis.json(),
    ])?;

    Ok(Phase1Fingerprints {
        config,
        base_fp,
        combined_fp,
        meta_fp,
    })
}

fn has_repair_candidate(raw_result: &str) -> bool {
    serde_json::from_str::<Value>(raw_result)
        .ok()
        .is_some_and(|v| v.get("_repair_candidate").is_some())
}

fn find_cross_edition_version(
    db: &Connection,
    chapter_id: i64,
    exclude_version: &str,
    chunk: &Chunk,
) -> Result<Option<String>> {
    let mut work_stmt =
        db.prepare("SELECT state FROM work WHERE chapter=?1 AND kind IN ('script','reconcile')")?;
    for state in work_stmt.query_map([chapter_id], |r| r.get::<_, String>(0))? {
        if state? != "done" {
            return Ok(None);
        }
    }
    let bad_chunk: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM script_chunks WHERE chapter=?1 AND unit<0 AND state<>'done')",
        [chapter_id],
        |r| r.get(0),
    )?;
    if bad_chunk {
        return Ok(None);
    }
    let mut rec_stmt = db.prepare(
        "SELECT version FROM script_chunks WHERE chapter=?1 AND unit=-1 AND state='done' ORDER BY version",
    )?;
    let versions = rec_stmt
        .query_map([chapter_id], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let meta_unit = -2 - i64::try_from(chunk.start).unwrap_or(0);
    let combined_unit = i64::try_from(chunk.start).unwrap_or(0);
    let end_offset = i64::try_from(chunk.end).unwrap_or(0);
    for other_ver in versions {
        if other_ver == exclude_version {
            continue;
        }
        let has_chunk: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM script_chunks
             WHERE chapter=?1 AND version=?2 AND state='done' AND end_offset=?3
               AND unit IN (?4, ?5))",
            params![chapter_id, other_ver, end_offset, meta_unit, combined_unit],
            |r| r.get(0),
        )?;
        if has_chunk {
            return Ok(Some(other_ver));
        }
    }
    Ok(None)
}

fn verified_short_names_from_prescan(
    prescan: Option<&ReusablePrescan>,
    temps: &BTreeMap<String, TempEntity>,
    roster: &BTreeMap<String, Character>,
) -> BTreeMap<String, String> {
    let Some(prescan) = prescan else {
        return BTreeMap::new();
    };
    if prescan.characters.is_empty() || roster.is_empty() {
        return BTreeMap::new();
    }

    fn parts(ch: &Character) -> impl Iterator<Item = &str> {
        std::iter::once(&ch.canonical_name)
            .chain(&ch.aliases)
            .flat_map(|name| name.split_whitespace())
    }

    let eligible: Vec<_> = temps
        .values()
        .filter_map(|entity| {
            let label = entity.description.as_str();
            (entity.canonical_name == label
                && !label.is_empty()
                && label.chars().all(char::is_alphabetic))
            .then(|| (label, name_key(label)))
        })
        .collect();
    let mut names = BTreeMap::new();
    let Some((_, first_key)) = eligible.first() else {
        return names;
    };
    // One normalized query needs no index, even with repeated TEMP labels.
    if eligible.iter().all(|(_, key)| key == first_key) {
        let mut hits = roster
            .iter()
            .filter(|(_, ch)| parts(ch).any(|part| name_key(part) == *first_key));
        if let Some((id, _)) = hits.next()
            && hits.next().is_none()
            && prescan.characters.iter().any(|ch| ch.id == *id)
        {
            for &(label, _) in &eligible {
                names.insert(label.to_owned(), id.clone());
            }
        }
        return names;
    }

    enum Owner<'a> {
        Missing,
        Unique(&'a str),
        Ambiguous,
    }

    // Index only requested parts. Even a roster key absent from the prescan
    // can make a name ambiguous, but repeated hits under one key cannot.
    let mut owners: HashMap<_, _> = eligible
        .iter()
        .map(|(_, key)| (key.as_str(), Owner::Missing))
        .collect();
    let mut remaining = owners.len();
    for (id, ch) in roster {
        for part in parts(ch) {
            if let Some(owner) = owners.get_mut(name_key(part).as_str()) {
                match owner {
                    Owner::Missing => *owner = Owner::Unique(id),
                    Owner::Unique(known) if *known != id.as_str() => {
                        *owner = Owner::Ambiguous;
                        remaining -= 1;
                        if remaining == 0 {
                            return names;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let supported: BTreeSet<_> = prescan.characters.iter().map(|ch| ch.id.as_str()).collect();
    for (label, key) in &eligible {
        if let Some(Owner::Unique(id)) = owners.get(key.as_str())
            && supported.contains(id)
        {
            names.insert((*label).to_owned(), (*id).to_owned());
        }
    }
    names
}

fn assemble_phase1_passages(
    db: &Connection,
    chapter: &ChapterRow,
    spans: &[SpanRow],
    registry: &RegistryData,
    reconciliation: &Reconciliation,
) -> Result<Vec<Passage>> {
    let mut unresolved_bounds: BTreeSet<(usize, usize)> = BTreeSet::new();
    if table_exists(db, "script_warnings")? {
        let mut stmt = db.prepare(
            "SELECT start, end FROM script_warnings WHERE chapter=?1 AND code='unresolved_temp'",
        )?;
        for row in stmt.query_map([chapter.id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })? {
            let (s, e) = row?;
            if let (Ok(s), Ok(e)) = (usize::try_from(s), usize::try_from(e)) {
                unresolved_bounds.insert((s, e));
            }
        }
    }
    let fallback_speakers: BTreeSet<String> = reconciliation
        .mappings
        .iter()
        .filter(|m| m.action == Action::Fallback)
        .filter_map(|m| m.speaker_id.clone())
        .collect();

    let mut passages = Vec::with_capacity(spans.len());
    for span in spans {
        let (legacy_type, legacy_speaker, legacy_pov_type, legacy_pov_char) =
            legacy_metadata(span, &registry.id_to_public);
        let raw_seg_type = if span.segment_type.is_empty() {
            legacy_type
        } else {
            span.segment_type.as_str()
        };
        let segment_type = parse_segment_type(raw_seg_type)?;
        let speaker_id = if span.speaker_id.is_empty() {
            legacy_speaker
        } else {
            span.speaker_id.clone()
        };
        if !valid_speaker_id(&speaker_id, &registry.by_public) {
            return Err(PythonCheckpointError::InvalidInput(format!(
                "span {} has unknown speaker_id '{}'",
                span.id, speaker_id
            )));
        }
        let raw_pov_type = if span.segment_type.is_empty() {
            legacy_pov_type
        } else {
            span.pov_type.as_str()
        };
        let pov_type = parse_pov_type(raw_pov_type)?;
        let pov_character_id = if span.segment_type.is_empty() {
            legacy_pov_char
        } else {
            span.pov_character_id.clone()
        };
        let pov = Pov {
            pov_type,
            pov_character_id,
        };
        pov.validate()?;
        let raw_addressee_kind = span.addressee_kind.as_str();
        let addressee_kind = parse_listener_kind(raw_addressee_kind)?;
        let addressee_id = if addressee_kind == reader_script::analysis::ListenerKind::Character {
            span.addressee_id
                .and_then(|aid| registry.id_to_public.get(&aid).cloned())
        } else {
            None
        };
        let emotion = if span.emotion.is_empty() {
            "neutral".to_owned()
        } else {
            span.emotion.clone()
        };
        let needs_review = span.role == "review"
            || unresolved_bounds.contains(&(span.start, span.end))
            || fallback_speakers.contains(&speaker_id)
            || (addressee_kind == reader_script::analysis::ListenerKind::Character
                && addressee_id.is_none());

        let translation = span.edited.clone().unwrap_or_else(|| span.text.clone());

        passages.push(Passage {
            start: span.start,
            end: span.end,
            source: span.text.clone(),
            speaker_id,
            segment_type,
            emotion,
            pov,
            addressee_kind,
            addressee_id,
            translation,
            protected: span.is_protected(),
            needs_review,
        });
    }
    Ok(passages)
}

fn validate_spans_cover(spans: &[SpanRow], char_len: usize) -> std::result::Result<(), String> {
    if spans.is_empty() {
        return Err("chapter has no persisted Phase-1 spans".into());
    }
    let mut cursor = 0usize;
    for span in spans {
        if span.start != cursor || span.end <= span.start || span.end > char_len {
            return Err(format!(
                "persisted spans do not continuously cover chapter [0, {char_len})"
            ));
        }
        cursor = span.end;
    }
    if cursor != char_len {
        return Err(format!(
            "persisted spans end at {cursor} instead of {char_len}"
        ));
    }
    Ok(())
}

// Python writes a work row and its result in the same transaction. A missing
// result cannot be treated as a request that has never been sent.
fn conflicting_translation_work(db: &Connection, chapter: i64, version: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM work w
         WHERE w.chapter=?1 AND w.version=?2 AND w.kind='script_translation'
           AND w.state='done' AND NOT EXISTS (
               SELECT 1 FROM script_chunks c WHERE c.chapter=w.chapter
                 AND c.version=w.version AND c.unit=w.unit AND c.state='done'
                 AND c.fingerprint=w.fingerprint))",
        params![chapter, version],
        |row| row.get(0),
    )?)
}

// Each batch depends on preceding translations. The only valid completed
// shapes are a single published chapter or a contiguous prefix of its batches.
fn valid_translation_prefix(
    db: &Connection,
    chapter: i64,
    version: &str,
    spans: &[SpanRow],
    batches: &[std::ops::Range<usize>],
    published: bool,
) -> Result<bool> {
    let mut statement = db.prepare(
        "SELECT unit, end_offset FROM script_chunks
         WHERE chapter=?1 AND version=?2 AND unit>=0 AND state='done' ORDER BY unit",
    )?;
    let mut rows = statement.query(params![chapter, version])?;
    let mut ranges = batches.iter();
    while let Some(row) = rows.next()? {
        let Some(range) = ranges.next() else {
            return Ok(false);
        };
        let expected = if published {
            0..spans.len()
        } else {
            range.clone()
        };
        if row.get::<_, i64>(0)? != spans[expected.start].start as i64
            || row.get::<_, i64>(1)? != spans[expected.end - 1].end as i64
        {
            return Ok(false);
        }
        if published {
            return Ok(rows.next()?.is_none());
        }
    }
    Ok(true)
}

/// Decode a saved Python request envelope without accepting duplicate keys.
/// Only the assistant's nested string may use the local comma repair rules.
fn saved_translation_candidate(raw: &str) -> reader_ai::Result<Value> {
    let invalid = || reader_ai::AiError::Invalid("unsupported saved translation draft");
    let mut envelope = reader_ai::decode_saved_json(raw, false)?;
    let fields = envelope.as_object_mut().ok_or_else(invalid)?;
    if fields.keys().any(|key| {
        !matches!(
            key.as_str(),
            "_repair_attempt"
                | "_repair_candidate"
                | "_listener_pair_repair"
                | "_repair_fingerprint"
        )
    }) || !matches!(
        fields.get("_repair_attempt").and_then(Value::as_u64),
        Some(1..=3)
    ) || fields
        .get("_repair_fingerprint")
        .is_some_and(|v| !v.is_null())
        || fields
            .get("_listener_pair_repair")
            .is_some_and(|v| !v.is_boolean())
    {
        return Err(invalid());
    }
    match fields.remove("_repair_candidate").ok_or_else(invalid)? {
        Value::String(text) => reader_ai::decode_saved_json(&text, true),
        value @ Value::Object(_) => Ok(value),
        _ => Err(invalid()),
    }
}

// A Python draft can supply only the next contiguous group. Require the two
// matching pending rows and reject any other incomplete work before allowing
// the caller to inspect or send a later group.
fn matching_pending_draft(
    db: &Connection,
    chapter: i64,
    version: &str,
    unit: i64,
    fingerprint: &str,
) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM work WHERE chapter=?1 AND version=?2 AND unit=?3
            AND kind='script_translation' AND fingerprint=?4 AND state='pending')
         AND NOT EXISTS(SELECT 1 FROM work WHERE chapter=?1 AND version=?2
            AND kind IN ('script_translation','translate') AND state IS NOT 'done'
            AND (unit IS NOT ?3 OR kind<>'script_translation'))
         AND NOT EXISTS(SELECT 1 FROM script_chunks WHERE chapter=?1 AND version=?2
            AND unit>=0 AND unit<>?3 AND state IS NOT 'done')",
        params![chapter, version, unit, fingerprint],
        |r| r.get(0),
    )?)
}

pub(crate) type TranslationResolver<'a> = dyn FnMut(
        &super::PendingTranslationBatch,
        reader_ai::Prompt,
        &[translation::Passage<'_>],
        Option<Vec<String>>,
    ) -> Result<Option<Vec<String>>>
    + 'a;

pub(crate) fn inspect_chapter_continue(
    db: &Connection,
    active_run: i64,
    novel_id: &str,
    request: &ContinueRequest,
    mut replay: Option<&mut std::slice::Iter<'_, super::OfflineTranslationBatch>>,
    mut native: Option<&mut TranslationResolver<'_>>,
) -> Result<ContinueOutcome> {
    if let Some(expected_run) = request.expected_run
        && expected_run != active_run
    {
        return Ok(ContinueOutcome::Blocked(BlockedContinue {
            chapter_id: request.chapter_id,
            run_number: active_run,
            target_language: request.target_language.clone(),
            stage: CheckpointStage::ProductionControl,
            reason: BlockReason::RunMismatch {
                expected_run,
                actual_run: active_run,
            },
            reusable_prescan: None,
            reusable_phase1: None,
            reusable_translation_batches: Vec::new(),
        }));
    }

    let chapter = load_active_chapter(db, request.chapter_id)?;
    let raw_target = request.target_language.trim();
    let (target_version, original_mode, phase1_version) =
        if raw_target.eq_ignore_ascii_case("original") {
            let default_ver = setting(db, "target_language")?
                .and_then(|s| language_code(&s).ok())
                .unwrap_or_else(|| "vi".to_owned());
            ("original".to_owned(), true, default_ver)
        } else {
            let ver = language_code(raw_target)?;
            let src_info = volume_source_info(db, chapter.volume_id)?;
            let orig = is_original_language(&src_info.language, &ver);
            (ver.clone(), orig, ver)
        };

    let blocked = |stage: CheckpointStage,
                   reason: BlockReason,
                   reusable_prescan: Option<ReusablePrescan>,
                   reusable_phase1: Option<ReusablePhase1>,
                   reusable_translation_batches: Vec<ReusableTranslationBatch>| {
        ContinueOutcome::Blocked(BlockedContinue {
            chapter_id: chapter.id,
            run_number: active_run,
            target_language: target_version.clone(),
            stage,
            reason,
            reusable_prescan,
            reusable_phase1,
            reusable_translation_batches,
        })
    };

    if !chapter.included || chapter.text.trim().is_empty() {
        return Ok(blocked(
            CheckpointStage::ScriptIntegrity,
            BlockReason::InvalidCheckpoint {
                stage: CheckpointStage::ScriptIntegrity,
                detail: "chapter is excluded or empty".into(),
            },
            None,
            None,
            Vec::new(),
        ));
    }

    if let Some(reason) = check_unsupported_rerun_state(
        db,
        active_run,
        &phase1_version,
        chapter.volume_id,
        chapter.id,
    )? {
        return Ok(blocked(
            CheckpointStage::ProductionControl,
            reason,
            None,
            None,
            Vec::new(),
        ));
    }

    let prescan = inspect_volume_prescan(db, novel_id, chapter.volume_id, &request.provider)?;
    if let PrescanCheckpoint::Blocked(reason) = prescan {
        return Ok(blocked(
            CheckpointStage::Prescan,
            reason,
            None,
            None,
            Vec::new(),
        ));
    }
    let reusable_prescan = match &prescan {
        PrescanCheckpoint::Reusable(p) => Some(p.clone()),
        _ => None,
    };

    // 1. Check ALL uncertain receipts first (Prescan -> Phase 1 -> Phase 2 when !original_mode),
    //    so an uncertain paid request is never masked by downstream/unrelated checks.
    let p1_uncertain = collect_phase1_uncertain(db, chapter.id)?;
    if !p1_uncertain.is_empty() {
        let stage = if p1_uncertain.iter().all(|k| k.kind == "reconcile") {
            CheckpointStage::Reconciliation
        } else {
            CheckpointStage::Analysis
        };
        return Ok(blocked(
            stage,
            BlockReason::Uncertain {
                receipts: p1_uncertain,
            },
            reusable_prescan,
            None,
            Vec::new(),
        ));
    }

    let early_p2_uncertain = if original_mode {
        Vec::new()
    } else {
        collect_phase2_uncertain(db, chapter.id, &target_version)?
    };
    let blocked_p1 =
        |stage: CheckpointStage, reason: BlockReason, reusable_prescan: Option<ReusablePrescan>| {
            if !early_p2_uncertain.is_empty() && !matches!(reason, BlockReason::Uncertain { .. }) {
                blocked(
                    CheckpointStage::ChapterTranslation,
                    BlockReason::Uncertain {
                        receipts: early_p2_uncertain.clone(),
                    },
                    reusable_prescan,
                    None,
                    Vec::new(),
                )
            } else {
                blocked(stage, reason, reusable_prescan, None, Vec::new())
            }
        };

    // 2. Phase-1 failed or running receipts block Continue.
    let (p1_failed, p1_running) = collect_phase1_non_done_states(db, chapter.id)?;
    if !p1_failed.is_empty() {
        return Ok(blocked_p1(
            CheckpointStage::Analysis,
            BlockReason::Failed {
                receipts: p1_failed,
            },
            reusable_prescan,
        ));
    }
    if !p1_running.is_empty() {
        return Ok(blocked_p1(
            CheckpointStage::Analysis,
            BlockReason::Running {
                receipts: p1_running,
            },
            reusable_prescan,
        ));
    }

    let registry = load_registry(db, novel_id)?;
    let spans = load_spans(db, chapter.id, &phase1_version, &chapter.text)?;

    // Check DialogueNarratorSpeakerError parity.
    let mut flagged_span_ids = Vec::new();
    for span in &spans {
        if is_dialogue_narrator_span(db, span, &registry.id_to_public)? {
            flagged_span_ids.push(span.id);
        }
    }
    if !flagged_span_ids.is_empty() {
        return Ok(blocked_p1(
            CheckpointStage::ScriptIntegrity,
            BlockReason::DialogueNarratorSpeaker { flagged_span_ids },
            reusable_prescan,
        ));
    }

    let protected: Vec<(usize, usize)> = spans
        .iter()
        .filter(|s| s.is_protected())
        .map(|s| (s.start, s.end))
        .collect();
    let chunks = segmentation::plan(&chapter.text, &protected)?;
    let Some(chunk) = chunks.first() else {
        return Ok(blocked_p1(
            CheckpointStage::ScriptIntegrity,
            BlockReason::InvalidCheckpoint {
                stage: CheckpointStage::ScriptIntegrity,
                detail: "chapter segmentation produced no chunks".into(),
            },
            reusable_prescan,
        ));
    };

    // Determine effective Phase-1 edition (own edition first, then cross-edition fallback).
    let meta_unit = -2 - i64::try_from(chunk.start).unwrap_or(0);
    let combined_unit = i64::try_from(chunk.start).unwrap_or(0);

    let load_chunk = |ver: &str, unit: i64| -> Result<Option<(i64, String, String, String)>> {
        Ok(db
            .query_row(
                "SELECT end_offset, fingerprint, state, result
                 FROM script_chunks
                 WHERE chapter=?1 AND version=?2 AND unit=?3",
                params![chapter.id, ver, unit],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?)
    };

    let own_meta = load_chunk(&phase1_version, meta_unit)?;
    let own_script_work: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM work WHERE chapter=?1 AND kind='script' AND version=?2 AND unit=?3)",
        params![chapter.id, phase1_version, combined_unit],
        |r| r.get(0),
    )?;
    let own_combined = if own_script_work {
        load_chunk(&phase1_version, combined_unit)?
    } else {
        None
    };

    let effective_p1_version = if own_meta.is_some() || own_combined.is_some() {
        phase1_version.clone()
    } else if let Some(other_ver) =
        find_cross_edition_version(db, chapter.id, &phase1_version, chunk)?
    {
        other_ver
    } else {
        phase1_version.clone()
    };

    let p1_spans = if effective_p1_version == phase1_version {
        spans
    } else {
        load_spans(db, chapter.id, &effective_p1_version, &chapter.text)?
    };
    let p1_protected: Vec<(usize, usize)> = p1_spans
        .iter()
        .filter(|s| s.is_protected())
        .map(|s| (s.start, s.end))
        .collect();
    let p1_chunks = segmentation::plan(&chapter.text, &p1_protected)?;
    let p1_chunk = p1_chunks
        .first()
        .expect("non-empty chapter always produces one chunk");
    let p1_meta_unit = -2 - i64::try_from(p1_chunk.start).unwrap_or(0);
    let p1_combined_unit = i64::try_from(p1_chunk.start).unwrap_or(0);

    let p1_fps = compute_phase1_fingerprints(
        db,
        &chapter,
        &effective_p1_version,
        &request.provider,
        &registry,
        &p1_spans,
        p1_chunk,
    )?;

    // When manual translation edits (`translations.edited`) were added after `analyze_chapter`
    // already completed, Phase 1 hashes were computed before those translation-only edits existed.
    let analyze_done: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM chapter_runs WHERE chapter=?1 AND kind='analyze' AND version='' AND state='done')",
        [chapter.id],
        |r| r.get(0),
    )?;
    let has_post_analyze_translation_edit = analyze_done
        && p1_spans
            .iter()
            .any(|s| s.edited.is_some() && !s.manual && !s.addressee_manual && !s.pov_manual);
    let pre_edit_snapshot = if has_post_analyze_translation_edit {
        let pre_protected: Vec<(usize, usize)> = p1_spans
            .iter()
            .filter(|s| s.manual || s.addressee_manual || s.pov_manual)
            .map(|s| (s.start, s.end))
            .collect();
        let pre_chunks = segmentation::plan(&chapter.text, &pre_protected)?;
        let pre_chunk = pre_chunks.into_iter().next().expect("nonempty chunk");
        let pre_fps = compute_phase1_fingerprints(
            db,
            &chapter,
            &effective_p1_version,
            &request.provider,
            &registry,
            &p1_spans,
            &pre_chunk,
        )?;
        Some((pre_chunk, pre_fps))
    } else {
        None
    };

    let meta_row = load_chunk(&effective_p1_version, p1_meta_unit)?;
    let has_script_work: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM work WHERE chapter=?1 AND kind='script' AND version=?2 AND unit=?3)",
        params![chapter.id, effective_p1_version, p1_combined_unit],
        |r| r.get(0),
    )?;
    let combined_row = if has_script_work {
        load_chunk(&effective_p1_version, p1_combined_unit)?
    } else {
        None
    };

    let mut validated_hashes: Vec<(CheckpointStage, i64, String)> = Vec::new();
    if let Some(ref p) = reusable_prescan {
        validated_hashes.push((CheckpointStage::Prescan, 0, p.fingerprint.clone()));
    }

    let mut pending_stages = Vec::new();
    if matches!(prescan, PrescanCheckpoint::Pending) {
        pending_stages.push(CheckpointStage::Prescan);
    }

    // Validate Phase-1 Analysis (metadata or combined), keeping matched chunk & fps for Reconciliation.
    let mut matched_p1_chunk = p1_chunk;
    let mut matched_p1_fps = &p1_fps;
    let (analysis, meta_fp_used): (Option<Analysis>, Option<String>) =
        if let Some((end_offset, stored_fp, state, raw_result)) = meta_row {
            if state != "done" {
                if has_repair_candidate(&raw_result) {
                    return Ok(blocked_p1(
                        CheckpointStage::Analysis,
                        BlockReason::Unsupported {
                            operation: UnsupportedOperation::RepairCandidate,
                            detail: "Phase-1 metadata has an unaccepted _repair_candidate draft"
                                .into(),
                        },
                        reusable_prescan,
                    ));
                }
                (None, None)
            } else {
                if stored_fp != p1_fps.meta_fp {
                    if let Some((pre_chunk, pre_fps)) = pre_edit_snapshot.as_ref()
                        && stored_fp == pre_fps.meta_fp
                    {
                        matched_p1_chunk = pre_chunk;
                        matched_p1_fps = pre_fps;
                    } else {
                        return Ok(blocked_p1(
                            CheckpointStage::Analysis,
                            BlockReason::HashMismatch {
                                stage: CheckpointStage::Analysis,
                                unit: p1_meta_unit,
                                expected_hash: p1_fps.meta_fp,
                                stored_hash: Some(stored_fp),
                            },
                            reusable_prescan,
                        ));
                    }
                }
                if end_offset != i64::try_from(matched_p1_chunk.end).unwrap_or(0) {
                    return Ok(blocked_p1(
                        CheckpointStage::Analysis,
                        BlockReason::InvalidCheckpoint {
                            stage: CheckpointStage::Analysis,
                            detail: format!(
                                "metadata chunk end_offset {end_offset} != chapter length {}",
                                matched_p1_chunk.end
                            ),
                        },
                        reusable_prescan,
                    ));
                }
                let raw_val: Value = match serde_json::from_str(&raw_result) {
                    Ok(v) => v,
                    Err(e) => {
                        return Ok(blocked_p1(
                            CheckpointStage::Analysis,
                            BlockReason::InvalidCheckpoint {
                                stage: CheckpointStage::Analysis,
                                detail: format!("corrupt Phase-1 metadata JSON: {e}"),
                            },
                            reusable_prescan,
                        ));
                    }
                };
                let identities = IdentityMap::new(registry.characters.clone())?;
                let prior_temps = BTreeMap::new();
                let ch_pov_opt = chapter_pov(db, chapter.id)?
                    .map(serde_json::from_value::<Pov>)
                    .transpose()
                    .map_err(|e| PythonCheckpointError::InvalidInput(e.to_string()))?;
                let ctx = AnalysisContext {
                    chunk: matched_p1_chunk,
                    source: &chapter.text,
                    identities: &identities,
                    prior_temps: &prior_temps,
                    chapter_pov: ch_pov_opt.as_ref(),
                    mode: AnalysisMode::Metadata,
                };
                let analysis = match ctx.validate_receipt(&raw_val) {
                    Ok(a) => a,
                    Err(e) => {
                        return Ok(blocked_p1(
                            CheckpointStage::Analysis,
                            BlockReason::InvalidCheckpoint {
                                stage: CheckpointStage::Analysis,
                                detail: format!("Phase-1 metadata failed contract validation: {e}"),
                            },
                            reusable_prescan,
                        ));
                    }
                };
                validated_hashes.push((CheckpointStage::Analysis, p1_meta_unit, stored_fp.clone()));
                (Some(analysis), Some(stored_fp))
            }
        } else if let Some((end_offset, stored_fp, state, raw_result)) = combined_row {
            if state != "done" {
                if has_repair_candidate(&raw_result) {
                    return Ok(blocked_p1(
                        CheckpointStage::Analysis,
                        BlockReason::Unsupported {
                            operation: UnsupportedOperation::RepairCandidate,
                            detail:
                                "Phase-1 combined script has an unaccepted _repair_candidate draft"
                                    .into(),
                        },
                        reusable_prescan,
                    ));
                }
                (None, None)
            } else {
                if stored_fp != p1_fps.combined_fp && stored_fp != p1_fps.base_fp {
                    if let Some((pre_chunk, pre_fps)) = pre_edit_snapshot.as_ref()
                        && (stored_fp == pre_fps.combined_fp || stored_fp == pre_fps.base_fp)
                    {
                        matched_p1_chunk = pre_chunk;
                        matched_p1_fps = pre_fps;
                    } else {
                        return Ok(blocked_p1(
                            CheckpointStage::Analysis,
                            BlockReason::HashMismatch {
                                stage: CheckpointStage::Analysis,
                                unit: p1_combined_unit,
                                expected_hash: p1_fps.combined_fp,
                                stored_hash: Some(stored_fp),
                            },
                            reusable_prescan,
                        ));
                    }
                }
                if end_offset != i64::try_from(matched_p1_chunk.end).unwrap_or(0) {
                    return Ok(blocked_p1(
                        CheckpointStage::Analysis,
                        BlockReason::InvalidCheckpoint {
                            stage: CheckpointStage::Analysis,
                            detail: format!(
                                "combined script end_offset {end_offset} != chapter length {}",
                                matched_p1_chunk.end
                            ),
                        },
                        reusable_prescan,
                    ));
                }
                let raw_val: Value = match serde_json::from_str(&raw_result) {
                    Ok(v) => v,
                    Err(e) => {
                        return Ok(blocked_p1(
                            CheckpointStage::Analysis,
                            BlockReason::InvalidCheckpoint {
                                stage: CheckpointStage::Analysis,
                                detail: format!("corrupt Phase-1 combined JSON: {e}"),
                            },
                            reusable_prescan,
                        ));
                    }
                };
                let identities = IdentityMap::new(registry.characters.clone())?;
                let prior_temps = BTreeMap::new();
                let ch_pov_opt = chapter_pov(db, chapter.id)?
                    .map(serde_json::from_value::<Pov>)
                    .transpose()
                    .map_err(|e| PythonCheckpointError::InvalidInput(e.to_string()))?;
                let ctx = AnalysisContext {
                    chunk: matched_p1_chunk,
                    source: &chapter.text,
                    identities: &identities,
                    prior_temps: &prior_temps,
                    chapter_pov: ch_pov_opt.as_ref(),
                    mode: AnalysisMode::Combined,
                };
                let analysis = match ctx.validate_receipt(&raw_val) {
                    Ok(a) => a,
                    Err(e) => {
                        return Ok(blocked_p1(
                            CheckpointStage::Analysis,
                            BlockReason::InvalidCheckpoint {
                                stage: CheckpointStage::Analysis,
                                detail: format!("Phase-1 combined script failed validation: {e}"),
                            },
                            reusable_prescan,
                        ));
                    }
                };
                validated_hashes.push((
                    CheckpointStage::Analysis,
                    p1_combined_unit,
                    stored_fp.clone(),
                ));
                (Some(analysis), Some(stored_fp))
            }
        } else {
            (None, None)
        };

    let Some(analysis) = analysis else {
        // Phase 1 Analysis is not yet done. Still check if Phase-2 has orphan uncertain receipts!
        if !original_mode {
            let p2_uncertain = collect_phase2_uncertain(db, chapter.id, &target_version)?;
            if !p2_uncertain.is_empty() {
                return Ok(blocked(
                    CheckpointStage::ChapterTranslation,
                    BlockReason::Uncertain {
                        receipts: p2_uncertain,
                    },
                    reusable_prescan,
                    None,
                    Vec::new(),
                ));
            }
        }
        pending_stages.push(CheckpointStage::Analysis);
        pending_stages.push(CheckpointStage::Reconciliation);
        if !original_mode {
            pending_stages.push(CheckpointStage::ChapterTranslation);
        }
        return Ok(ContinueOutcome::Partial(PartialContinue {
            chapter_id: chapter.id,
            run_number: active_run,
            target_language: target_version,
            prescan,
            phase1: None,
            translation_batches: Vec::new(),
            next_translation: None,
            pending_stages,
            validated_hashes,
        }));
    };

    // Validate Phase-1 Reconciliation (`unit = -1`).
    let temps_by_id: BTreeMap<String, TempEntity> = analysis
        .temp_entities
        .iter()
        .map(|t| (t.temp_id.clone(), t.clone()))
        .collect();
    let temps_json_map: Map<String, Value> = temps_by_id
        .iter()
        .map(|(k, v)| (k.clone(), json!(v)))
        .collect();
    let expected_reconcile_fp = request_digest(&[
        json!(matched_p1_fps.config),
        json!(effective_p1_version),
        json!([matched_p1_fps.base_fp]),
        Value::Object(temps_json_map),
        json!(RECONCILE_SEMANTIC_INSTRUCTION),
    ])?;

    let reconcile_row = load_chunk(&effective_p1_version, -1)?;
    let (reconciliation, reconcile_fp_used): (Option<Reconciliation>, Option<String>) =
        if let Some((_, stored_fp, state, raw_result)) = reconcile_row {
            if state != "done" {
                if has_repair_candidate(&raw_result) {
                    return Ok(blocked_p1(
                        CheckpointStage::Reconciliation,
                        BlockReason::Unsupported {
                            operation: UnsupportedOperation::RepairCandidate,
                            detail: "Reconciliation has an unaccepted _repair_candidate draft"
                                .into(),
                        },
                        reusable_prescan,
                    ));
                }
                (None, None)
            } else {
                if stored_fp != expected_reconcile_fp {
                    return Ok(blocked_p1(
                        CheckpointStage::Reconciliation,
                        BlockReason::HashMismatch {
                            stage: CheckpointStage::Reconciliation,
                            unit: -1,
                            expected_hash: expected_reconcile_fp,
                            stored_hash: Some(stored_fp),
                        },
                        reusable_prescan,
                    ));
                }
                let raw_val: Value = match serde_json::from_str(&raw_result) {
                    Ok(v) => v,
                    Err(e) => {
                        return Ok(blocked(
                            CheckpointStage::Reconciliation,
                            BlockReason::InvalidCheckpoint {
                                stage: CheckpointStage::Reconciliation,
                                detail: format!("corrupt reconciliation JSON: {e}"),
                            },
                            reusable_prescan,
                            None,
                            Vec::new(),
                        ));
                    }
                };
                if temps_by_id.is_empty() {
                    let rec: Reconciliation = serde_json::from_value(raw_val).map_err(|e| {
                        PythonCheckpointError::InvalidInput(format!(
                            "corrupt empty reconciliation: {e}"
                        ))
                    })?;
                    if !rec.mappings.is_empty() {
                        return Ok(blocked(
                            CheckpointStage::Reconciliation,
                            BlockReason::InvalidCheckpoint {
                                stage: CheckpointStage::Reconciliation,
                                detail: "reconciliation mappings must be empty when there are no TEMP entities".into(),
                            },
                            reusable_prescan,
                            None,
                            Vec::new(),
                        ));
                    }
                    validated_hashes.push((CheckpointStage::Reconciliation, -1, stored_fp.clone()));
                    (Some(rec), Some(stored_fp))
                } else {
                    let identities = IdentityMap::new(registry.characters.clone())?;
                    let verified_short = verified_short_names_from_prescan(
                        reusable_prescan.as_ref(),
                        &temps_by_id,
                        &registry.by_public,
                    );
                    let ctx = ReconcileContext {
                        source: &chapter.text,
                        identities: &identities,
                        temps: &temps_by_id,
                        verified_short_names: &verified_short,
                    };
                    let rec = match ctx.validate_receipt(&raw_val) {
                        Ok(r) => r,
                        Err(e) => {
                            return Ok(blocked(
                                CheckpointStage::Reconciliation,
                                BlockReason::InvalidCheckpoint {
                                    stage: CheckpointStage::Reconciliation,
                                    detail: format!("reconciliation failed validation: {e}"),
                                },
                                reusable_prescan,
                                None,
                                Vec::new(),
                            ));
                        }
                    };
                    validated_hashes.push((CheckpointStage::Reconciliation, -1, stored_fp.clone()));
                    (Some(rec), Some(stored_fp))
                }
            }
        } else {
            (None, None)
        };

    let Some(reconciliation) = reconciliation else {
        if !original_mode {
            let p2_uncertain = collect_phase2_uncertain(db, chapter.id, &target_version)?;
            if !p2_uncertain.is_empty() {
                return Ok(blocked(
                    CheckpointStage::ChapterTranslation,
                    BlockReason::Uncertain {
                        receipts: p2_uncertain,
                    },
                    reusable_prescan,
                    None,
                    Vec::new(),
                ));
            }
        }
        pending_stages.push(CheckpointStage::Reconciliation);
        if !original_mode {
            pending_stages.push(CheckpointStage::ChapterTranslation);
        }
        return Ok(ContinueOutcome::Partial(PartialContinue {
            chapter_id: chapter.id,
            run_number: active_run,
            target_language: target_version,
            prescan,
            phase1: None,
            translation_batches: Vec::new(),
            next_translation: None,
            pending_stages,
            validated_hashes,
        }));
    };

    // Validate persisted Phase-1 spans cover the entire chapter continuously.
    let char_len = chapter.text.chars().count();
    if let Err(detail) = validate_spans_cover(&p1_spans, char_len) {
        return Ok(blocked(
            CheckpointStage::ScriptIntegrity,
            BlockReason::InvalidCheckpoint {
                stage: CheckpointStage::ScriptIntegrity,
                detail,
            },
            reusable_prescan,
            None,
            Vec::new(),
        ));
    }

    // Verify reconciliation TEMP mappings actually resolve in passages when applicable.
    let temp_map: BTreeMap<String, String> = reconciliation
        .mappings
        .iter()
        .filter_map(|m| {
            m.speaker_id
                .as_ref()
                .map(|id| (m.temp_id.clone(), id.clone()))
        })
        .collect();
    let identities = IdentityMap::new(registry.characters.clone())?;
    for seg in &analysis.segments {
        if let Err(e) = remap_segment(seg, &temp_map, &identities) {
            return Ok(blocked(
                CheckpointStage::Reconciliation,
                BlockReason::InvalidCheckpoint {
                    stage: CheckpointStage::Reconciliation,
                    detail: format!("reconciliation segment remap failed: {e}"),
                },
                reusable_prescan,
                None,
                Vec::new(),
            ));
        }
    }

    let phase1_passages =
        assemble_phase1_passages(db, &chapter, &p1_spans, &registry, &reconciliation)?;
    let reusable_phase1 = ReusablePhase1 {
        edition_version: effective_p1_version.clone(),
        passages: phase1_passages.clone(),
        registry: registry.characters.clone(),
        reconciliation: reconciliation.clone(),
        metadata_fingerprint: meta_fp_used,
        reconcile_fingerprint: reconcile_fp_used,
    };

    if original_mode {
        return Ok(ContinueOutcome::Complete(ReusableChapter {
            chapter_id: chapter.id,
            run_number: active_run,
            target_language: target_version,
            original_mode: true,
            prescan,
            passages: phase1_passages,
            registry: registry.characters,
            reconciliation,
            validated_hashes,
        }));
    }

    // Phase 2: Translation checks (target_version is a translated edition).
    let trans_spans = load_spans(db, chapter.id, &target_version, &chapter.text)?;
    if let Err(detail) = validate_spans_cover(&trans_spans, char_len) {
        return Ok(blocked(
            CheckpointStage::ScriptIntegrity,
            BlockReason::InvalidCheckpoint {
                stage: CheckpointStage::ScriptIntegrity,
                detail,
            },
            reusable_prescan,
            Some(reusable_phase1),
            Vec::new(),
        ));
    }

    let p2_uncertain = collect_phase2_uncertain(db, chapter.id, &target_version)?;
    let (p2_failed, p2_running) = collect_phase2_non_done_states(db, chapter.id, &target_version)?;

    let check_layout = p2_uncertain.is_empty() && p2_failed.is_empty() && p2_running.is_empty();
    if check_layout && conflicting_translation_work(db, chapter.id, &target_version)? {
        return Ok(blocked(
            CheckpointStage::ChapterTranslation,
            BlockReason::InvalidCheckpoint {
                stage: CheckpointStage::ChapterTranslation,
                detail: "completed translation work has a missing or conflicting result".into(),
            },
            reusable_prescan,
            Some(reusable_phase1),
            Vec::new(),
        ));
    }

    // Check legacy/manual-complete fast path (no translation receipts, all non-empty spans translated fresh).
    let all_translated_fresh = trans_spans
        .iter()
        .filter(|s| !s.text.trim().is_empty())
        .all(|s| {
            s.translation
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty())
                && !s.stale
                && !s.source_copy
        });
    let has_trans_receipts: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM script_chunks WHERE chapter=?1 AND version=?2 AND unit>=0)",
        params![chapter.id, target_version],
        |r| r.get(0),
    )?;
    let pending_trans_work: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM work
         WHERE chapter=?1 AND version=?2 AND kind IN ('script_translation','translate') AND state<>'done')",
        params![chapter.id, target_version],
        |r| r.get(0),
    )?;
    let explicitly_pending: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM chapter_runs
         WHERE chapter=?1 AND kind='translate' AND version=?2 AND state='pending')",
        params![chapter.id, target_version],
        |r| r.get(0),
    )?;

    let mut final_passages = phase1_passages;
    for (passage, span) in final_passages.iter_mut().zip(&trans_spans) {
        if let Some(ref edited) = span.edited {
            passage.translation = edited.clone();
            passage.protected = true;
        } else if let Some(ref tr) = span.translation
            && !span.stale
            && !span.source_copy
        {
            passage.translation = tr.clone();
        }
    }

    if check_layout
        && all_translated_fresh
        && !pending_trans_work
        && !has_trans_receipts
        && !explicitly_pending
    {
        return Ok(ContinueOutcome::Complete(ReusableChapter {
            chapter_id: chapter.id,
            run_number: active_run,
            target_language: target_version,
            original_mode: false,
            prescan,
            passages: final_passages,
            registry: registry.characters,
            reconciliation,
            validated_hashes,
        }));
    }

    // Compute exact Phase-2 chunk fingerprints and batch structure.
    let trans_protected: Vec<(usize, usize)> = trans_spans
        .iter()
        .filter(|s| s.is_protected())
        .map(|s| (s.start, s.end))
        .collect();
    let trans_chunks = segmentation::plan(&chapter.text, &trans_protected)?;
    let trans_chunk = trans_chunks
        .first()
        .expect("non-empty chapter always produces one chunk");
    let trans_fps = compute_phase1_fingerprints(
        db,
        &chapter,
        &target_version,
        &request.provider,
        &registry,
        &trans_spans,
        trans_chunk,
    )?;

    let trans_meta_unit = -2 - i64::try_from(trans_chunk.start).unwrap_or(0);
    let saved_meta_raw: Option<String> = db
        .query_row(
            "SELECT result FROM script_chunks
             WHERE chapter=?1 AND unit=?2 AND state='done'
             ORDER BY CASE WHEN version=?3 THEN 0 ELSE 1 END, version
             LIMIT 1",
            params![chapter.id, trans_meta_unit, target_version],
            |r| r.get(0),
        )
        .optional()?;
    let saved_meta_val: Option<Value> = saved_meta_raw
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .filter(Value::is_object);

    let span_refs: Vec<&SpanRow> = trans_spans.iter().collect();
    let (sentences, chunk_metadata) = spans_to_chunk_metadata(
        trans_chunk,
        &span_refs,
        saved_meta_val.as_ref(),
        &registry.id_to_public,
    );

    let passage_slices: Vec<translation::Passage<'_>> = trans_spans
        .iter()
        .map(|s| {
            let raw_seg = if s.segment_type.is_empty() {
                legacy_metadata(s, &registry.id_to_public).0
            } else {
                s.segment_type.as_str()
            };
            translation::Passage {
                text: &s.text,
                segment_type: parse_segment_type(raw_seg)
                    .unwrap_or(reader_script::analysis::SegmentType::Narration),
            }
        })
        .collect();
    let batches = translation::plan_batches(&passage_slices);

    // Check if whole-chunk translation receipt exists at unit = trans_chunk.start (for single-batch or published multi-batch).
    let chunk_unit = i64::try_from(trans_chunk.start).unwrap_or(0);
    let chunk_end = i64::try_from(trans_chunk.end).unwrap_or(0);
    let chunk_receipt = load_chunk(&target_version, chunk_unit)?;
    let parsed_val = chunk_receipt
        .as_ref()
        .and_then(|(_, _, _, raw)| serde_json::from_str::<Value>(raw).ok());
    let looks_like_whole_chunk = parsed_val
        .as_ref()
        .and_then(|v| v.get("segments"))
        .is_some()
        && chunk_receipt
            .as_ref()
            .is_some_and(|(end, _, _, _)| *end == chunk_end);
    if check_layout
        && !valid_translation_prefix(
            db,
            chapter.id,
            &target_version,
            &trans_spans,
            &batches,
            looks_like_whole_chunk,
        )?
    {
        return Ok(blocked(
            CheckpointStage::ChapterTranslation,
            BlockReason::InvalidCheckpoint {
                stage: CheckpointStage::ChapterTranslation,
                detail: "translation checkpoints do not cover the expected source ranges in order"
                    .into(),
            },
            reusable_prescan,
            Some(reusable_phase1),
            Vec::new(),
        ));
    }
    if let Some((_, stored_fp, state, raw_result)) = &chunk_receipt {
        if state == "done"
            && parsed_val.is_none()
            && p2_uncertain.is_empty()
            && p2_failed.is_empty()
            && p2_running.is_empty()
        {
            return Ok(blocked(
                CheckpointStage::ChapterTranslation,
                BlockReason::InvalidCheckpoint {
                    stage: CheckpointStage::ChapterTranslation,
                    detail: "corrupt translation checkpoint JSON".into(),
                },
                reusable_prescan,
                Some(reusable_phase1),
                Vec::new(),
            ));
        }
        if looks_like_whole_chunk || batches.len() <= 1 {
            if !p2_uncertain.is_empty() {
                return Ok(blocked(
                    CheckpointStage::ChapterTranslation,
                    BlockReason::Uncertain {
                        receipts: p2_uncertain,
                    },
                    reusable_prescan,
                    Some(reusable_phase1),
                    Vec::new(),
                ));
            }
            if !p2_failed.is_empty() {
                return Ok(blocked(
                    CheckpointStage::ChapterTranslation,
                    BlockReason::Failed {
                        receipts: p2_failed,
                    },
                    reusable_prescan,
                    Some(reusable_phase1),
                    Vec::new(),
                ));
            }
            if !p2_running.is_empty() {
                return Ok(blocked(
                    CheckpointStage::ChapterTranslation,
                    BlockReason::Running {
                        receipts: p2_running,
                    },
                    reusable_prescan,
                    Some(reusable_phase1),
                    Vec::new(),
                ));
            }
            if state != "done" {
                if has_repair_candidate(raw_result) {
                    return Ok(blocked(
                        CheckpointStage::ChapterTranslation,
                        BlockReason::Unsupported {
                            operation: UnsupportedOperation::RepairCandidate,
                            detail: "chapter translation has an unaccepted _repair_candidate draft"
                                .into(),
                        },
                        reusable_prescan,
                        Some(reusable_phase1),
                        Vec::new(),
                    ));
                }
            } else {
                if *stored_fp != trans_fps.combined_fp {
                    return Ok(blocked(
                        CheckpointStage::ChapterTranslation,
                        BlockReason::HashMismatch {
                            stage: CheckpointStage::ChapterTranslation,
                            unit: chunk_unit,
                            expected_hash: trans_fps.combined_fp,
                            stored_hash: Some(stored_fp.clone()),
                        },
                        reusable_prescan,
                        Some(reusable_phase1),
                        Vec::new(),
                    ));
                }
                let Some(val) = parsed_val else {
                    return Ok(blocked(
                        CheckpointStage::ChapterTranslation,
                        BlockReason::InvalidCheckpoint {
                            stage: CheckpointStage::ChapterTranslation,
                            detail: "corrupt whole-chunk translation JSON".into(),
                        },
                        reusable_prescan,
                        Some(reusable_phase1),
                        Vec::new(),
                    ));
                };
                let Some(segments) = val.get("segments").and_then(Value::as_array) else {
                    return Ok(blocked(
                        CheckpointStage::ChapterTranslation,
                        BlockReason::InvalidCheckpoint {
                            stage: CheckpointStage::ChapterTranslation,
                            detail: "whole-chunk translation receipt missing segments array".into(),
                        },
                        reusable_prescan,
                        Some(reusable_phase1),
                        Vec::new(),
                    ));
                };
                if segments.len() != trans_spans.len() {
                    return Ok(blocked(
                        CheckpointStage::ChapterTranslation,
                        BlockReason::InvalidCheckpoint {
                            stage: CheckpointStage::ChapterTranslation,
                            detail: format!(
                                "translation segments count {} != spans count {}",
                                segments.len(),
                                trans_spans.len()
                            ),
                        },
                        reusable_prescan,
                        Some(reusable_phase1),
                        Vec::new(),
                    ));
                }
                for (i, ((passage, span), seg)) in final_passages
                    .iter_mut()
                    .zip(&trans_spans)
                    .zip(segments)
                    .enumerate()
                {
                    let Some(text_vi) = seg.get("text_vi").and_then(Value::as_str) else {
                        return Ok(blocked(
                            CheckpointStage::ChapterTranslation,
                            BlockReason::InvalidCheckpoint {
                                stage: CheckpointStage::ChapterTranslation,
                                detail: format!("segment {i} missing text_vi string"),
                            },
                            reusable_prescan,
                            Some(reusable_phase1),
                            Vec::new(),
                        ));
                    };
                    if span.edited.is_none() {
                        if text_vi.trim().is_empty() {
                            return Ok(blocked(
                                CheckpointStage::ChapterTranslation,
                                BlockReason::InvalidCheckpoint {
                                    stage: CheckpointStage::ChapterTranslation,
                                    detail: format!("segment {i} has blank text_vi"),
                                },
                                reusable_prescan,
                                Some(reusable_phase1),
                                Vec::new(),
                            ));
                        }
                        passage.translation = text_vi.to_owned();
                    }
                }
                validated_hashes.push((
                    CheckpointStage::ChapterTranslation,
                    chunk_unit,
                    stored_fp.clone(),
                ));
                return Ok(ContinueOutcome::Complete(ReusableChapter {
                    chapter_id: chapter.id,
                    run_number: active_run,
                    target_language: target_version,
                    original_mode: false,
                    prescan,
                    passages: final_passages,
                    registry: registry.characters,
                    reconciliation,
                    validated_hashes,
                }));
            }
        }
    }

    // Multi-batch or incomplete translation path.
    if batches.len() > 1 {
        let background = earlier_background_readonly(db, chapter.volume_id)?;
        let ch_pov = chapter_pov(db, chapter.id)?;
        let gloss = glossary(db, &target_version)?;
        let facts = facts_before(db, chapter.id)?;
        let prefs = address_preferences(db, &target_version, &registry.id_to_public)?;
        let style_guide = setting(db, "translation_style")?
            .unwrap_or_default()
            .trim()
            .to_owned();
        let source_lang = chapter_source_language(db, chapter.volume_id)?;
        let prior_povs = prior_pov_character_ids(db, chapter.id, ch_pov.as_ref())?;
        let manual_context: Vec<Value> = trans_spans
            .iter()
            .filter(|s| s.is_protected())
            .map(|span| {
                let speaker_id = if span.speaker_id.is_empty() {
                    legacy_metadata(span, &registry.id_to_public).1
                } else {
                    span.speaker_id.clone()
                };
                let addressee_pub = span
                    .addressee_id
                    .and_then(|aid| registry.id_to_public.get(&aid).cloned());
                json!({
                    "start": span.start,
                    "end": span.end,
                    "speaker_id": speaker_id,
                    "addressee_kind": span.addressee_kind,
                    "addressee_id": addressee_pub,
                    "text_vi": span.edited.as_ref().or(span.translation.as_ref()),
                })
            })
            .collect();

        let sentence_items: Vec<Value> = sentences
            .iter()
            .map(|row| json!({"id": row.id, "text": row.text}))
            .collect();
        let seg_items: Vec<Value> = chunk_metadata["segments"]
            .as_array()
            .expect("chunk_metadata segments")
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let mut obj = row.as_object().expect("segment object").clone();
                obj.insert("id".into(), json!(i + 1));
                Value::Object(obj)
            })
            .collect();

        let mut base_map: Payload = Payload::new();
        base_map.insert("chapter".into(), json!(chapter.title));
        base_map.insert("target_language".into(), json!(target_version));
        base_map.insert("sentences".into(), Value::Array(sentence_items));
        base_map.insert("registry".into(), json!(registry.characters));
        base_map.insert("system_roles".into(), system_roles_json());
        base_map.insert("previous_context".into(), json!(""));
        base_map.insert(
            "temp_entities".into(),
            chunk_metadata["temp_entities"].clone(),
        );
        base_map.insert("glossary".into(), json!(gloss));
        base_map.insert("facts".into(), json!(facts));
        base_map.insert("address_preferences".into(), json!(prefs));
        base_map.insert(
            "protected_boundaries".into(),
            json!(trans_chunk.protected_boundaries),
        );
        base_map.insert("manual_context".into(), Value::Array(manual_context));
        for (k, v) in background {
            base_map.insert(k, json!(v));
        }
        base_map.insert("prior_pov_character_ids".into(), json!(prior_povs));
        if let Some(ref sl) = source_lang {
            base_map.insert("source_language".into(), json!(sl));
        }
        if let Some(locale) = target_locale(&target_version)? {
            base_map.insert("target_locale".into(), json!(locale));
        }
        if let Some(ref pov) = ch_pov {
            if let Some(pt) = pov.get("pov_type") {
                base_map.insert("pov_type".into(), pt.clone());
            }
            if let Some(pc) = pov.get("pov_character_id") {
                base_map.insert("pov_character_id".into(), pc.clone());
            }
        }
        if !style_guide.is_empty() {
            base_map.insert("style_guide".into(), json!(style_guide));
        }
        base_map.insert("segments".into(), Value::Array(seg_items));

        let mut wire = IdentityMap::new(registry.characters.clone())?;
        let mut encoded_base = wire.encode_payload(&base_map)?;
        let ref_ctx = reference_context(db, &chapter, &trans_spans)?;
        encoded_base.insert("volume_context".into(), ref_ctx["volume_context"].clone());
        encoded_base.insert("chapter_context".into(), ref_ctx["chapter_context"].clone());

        let instruction = batch_instruction(&target_version)?;
        let batches_fp = request_digest(&[
            json!(chapter.text),
            chunk_metadata,
            json!(instruction),
            json!(request.provider.base_url),
            json!(request.provider.model),
            json!(target_version),
            json!(source_lang),
            if style_guide.is_empty() {
                Value::Null
            } else {
                json!(style_guide)
            },
            encoded_base["glossary"].clone(),
            encoded_base["address_preferences"].clone(),
            encoded_base["manual_context"].clone(),
            encoded_base["volume_context"].clone(),
            encoded_base["chapter_context"].clone(),
        ])?;

        let mut accepted: Vec<String> = Vec::new();
        let mut reusable_batches = Vec::new();
        let mut stopped_at_pending = false;
        let mut next_translation = None;
        // A later unaccepted draft must not be bypassed by replaying an earlier gap.
        let mut clean_tail = check_layout && !pending_trans_work && !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM script_chunks WHERE chapter=?1 AND version=?2 AND unit>=0 AND state IS NOT 'done')",
            params![chapter.id, target_version], |row| row.get::<_, bool>(0),
        )?;

        for (batch_idx, range) in batches.iter().enumerate() {
            let batch_num = batch_idx + 1;
            let group_spans = &trans_spans[range.clone()];
            let unit = i64::try_from(group_spans.first().expect("nonempty batch").start).unwrap();
            let end_offset =
                i64::try_from(group_spans.last().expect("nonempty batch").end).unwrap();
            let req_payload = translation::batch_payload(
                &encoded_base,
                &passage_slices,
                range.clone(),
                &accepted,
            )?;
            let batch_fp = request_digest(&[
                json!(batches_fp),
                json!(unit),
                json!(end_offset),
                req_payload["preceding_translations"].clone(),
            ])?;

            let mut receipt = load_chunk(&target_version, unit)?;
            let mut draft = None;
            if let Some((end, fp, state, raw)) = &receipt
                && native.is_some()
                && check_layout
                && !reusable_batches.is_empty()
                && state == "pending"
                && *end == end_offset
                && fp == &batch_fp
                && matching_pending_draft(db, chapter.id, &target_version, unit, fp)?
            {
                let candidate = saved_translation_candidate(raw)?;
                draft = Some(translation::validate_batch(
                    &candidate,
                    &passage_slices[range.clone()],
                )?);
                // Keep the original receipt pending in Python. The Native
                // resolver must consume the checked text without a request.
                receipt = None;
                clean_tail = true;
            }
            let (texts, stored) = if let Some((_, stored_fp, state, raw_result)) = receipt {
                if state == "uncertain" {
                    let receipts = if p2_uncertain.is_empty() {
                        vec![UncertainReceiptKey {
                            chapter_id: chapter.id,
                            kind: "script_translation".into(),
                            version: target_version.clone(),
                            unit,
                        }]
                    } else {
                        p2_uncertain
                    };
                    return Ok(blocked(
                        CheckpointStage::Translation { batch: batch_num },
                        BlockReason::Uncertain { receipts },
                        reusable_prescan,
                        Some(reusable_phase1),
                        reusable_batches,
                    ));
                }
                if state == "failed" {
                    let receipts = if p2_failed.is_empty() {
                        vec![UncertainReceiptKey {
                            chapter_id: chapter.id,
                            kind: "script_translation".into(),
                            version: target_version.clone(),
                            unit,
                        }]
                    } else {
                        p2_failed
                    };
                    return Ok(blocked(
                        CheckpointStage::Translation { batch: batch_num },
                        BlockReason::Failed { receipts },
                        reusable_prescan,
                        Some(reusable_phase1),
                        reusable_batches,
                    ));
                }
                if state == "running" {
                    let receipts = if p2_running.is_empty() {
                        vec![UncertainReceiptKey {
                            chapter_id: chapter.id,
                            kind: "script_translation".into(),
                            version: target_version.clone(),
                            unit,
                        }]
                    } else {
                        p2_running
                    };
                    return Ok(blocked(
                        CheckpointStage::Translation { batch: batch_num },
                        BlockReason::Running { receipts },
                        reusable_prescan,
                        Some(reusable_phase1),
                        reusable_batches,
                    ));
                }
                if state != "done" {
                    if has_repair_candidate(&raw_result) {
                        return Ok(blocked(
                            CheckpointStage::Translation { batch: batch_num },
                            BlockReason::Unsupported {
                                operation: UnsupportedOperation::RepairCandidate,
                                detail: format!(
                                    "translation batch {batch_num} has an unaccepted _repair_candidate draft"
                                ),
                            },
                            reusable_prescan,
                            Some(reusable_phase1),
                            reusable_batches,
                        ));
                    }
                    stopped_at_pending = true;
                    pending_stages.push(CheckpointStage::Translation { batch: batch_num });
                    break;
                }

                if stored_fp != batch_fp {
                    return Ok(blocked(
                        CheckpointStage::Translation { batch: batch_num },
                        BlockReason::HashMismatch {
                            stage: CheckpointStage::Translation { batch: batch_num },
                            unit,
                            expected_hash: batch_fp,
                            stored_hash: Some(stored_fp),
                        },
                        reusable_prescan,
                        Some(reusable_phase1),
                        reusable_batches,
                    ));
                }
                let val: Value = match serde_json::from_str(&raw_result) {
                    Ok(v) => v,
                    Err(e) => {
                        return Ok(blocked(
                            CheckpointStage::Translation { batch: batch_num },
                            BlockReason::InvalidCheckpoint {
                                stage: CheckpointStage::Translation { batch: batch_num },
                                detail: format!("corrupt batch {batch_num} JSON: {e}"),
                            },
                            reusable_prescan,
                            Some(reusable_phase1),
                            reusable_batches,
                        ));
                    }
                };
                let Some(arr) = val.get("batch_texts").and_then(Value::as_array) else {
                    return Ok(blocked(
                        CheckpointStage::Translation { batch: batch_num },
                        BlockReason::InvalidCheckpoint {
                            stage: CheckpointStage::Translation { batch: batch_num },
                            detail: format!("batch {batch_num} missing batch_texts array"),
                        },
                        reusable_prescan,
                        Some(reusable_phase1),
                        reusable_batches,
                    ));
                };
                let texts: std::result::Result<Vec<String>, String> = arr
                    .iter()
                    .map(|item| {
                        item.as_str()
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_owned)
                            .ok_or_else(|| {
                                format!("batch {batch_num} contains blank/non-string text")
                            })
                    })
                    .collect();
                let texts = match texts {
                    Ok(t) if t.len() == group_spans.len() => t,
                    Ok(t) => {
                        return Ok(blocked(
                            CheckpointStage::Translation { batch: batch_num },
                            BlockReason::InvalidCheckpoint {
                                stage: CheckpointStage::Translation { batch: batch_num },
                                detail: format!(
                                    "batch {batch_num} length {} != span group length {}",
                                    t.len(),
                                    group_spans.len()
                                ),
                            },
                            reusable_prescan,
                            Some(reusable_phase1),
                            reusable_batches,
                        ));
                    }
                    Err(detail) => {
                        return Ok(blocked(
                            CheckpointStage::Translation { batch: batch_num },
                            BlockReason::InvalidCheckpoint {
                                stage: CheckpointStage::Translation { batch: batch_num },
                                detail,
                            },
                            reusable_prescan,
                            Some(reusable_phase1),
                            reusable_batches,
                        ));
                    }
                };
                if let Err(e) = translation::check_alignment(&passage_slices[range.clone()], &texts)
                {
                    return Ok(blocked(
                        CheckpointStage::Translation { batch: batch_num },
                        BlockReason::InvalidCheckpoint {
                            stage: CheckpointStage::Translation { batch: batch_num },
                            detail: format!("batch {batch_num} failed alignment check: {e}"),
                        },
                        reusable_prescan,
                        Some(reusable_phase1),
                        reusable_batches,
                    ));
                }

                (texts, Some(stored_fp))
            } else if clean_tail && !reusable_batches.is_empty() && pending_stages.is_empty() {
                let pending = super::PendingTranslationBatch {
                    batch: batch_num,
                    unit,
                    end_offset,
                    span_range: range.clone(),
                    fingerprint: batch_fp,
                };
                let source = &passage_slices[range.clone()];
                let texts = if let Some(resolve) = native.as_mut() {
                    if p1_chunks.len() != 1 || trans_chunks.len() != 1 {
                        return Err(PythonCheckpointError::InvalidInput(
                            "native continuation requires a single verified source chunk".into(),
                        ));
                    }
                    let prompt = reader_ai::Prompt {
                        kind: reader_script::prompt::TRANSLATION.into(),
                        instruction: instruction.clone(),
                        payload: Value::Object(req_payload),
                        schema: Schema::Translation.json(),
                    };
                    resolve(&pending, prompt, source, draft)?
                } else if let Some(reply) = replay.as_mut().and_then(|it| it.next()) {
                    if reply.fingerprint != pending.fingerprint {
                        return Err(PythonCheckpointError::InvalidInput(format!(
                            "mismatched reply for batch {batch_num}"
                        )));
                    }
                    Some(translation::validate_batch(&reply.response, source)?)
                } else {
                    None
                };
                let Some(texts) = texts else {
                    next_translation = Some(pending);
                    stopped_at_pending = true;
                    pending_stages.push(CheckpointStage::Translation { batch: batch_num });
                    break;
                };
                // Native and offline replies never become verified Python receipts.
                (texts, None)
            } else {
                stopped_at_pending = true;
                pending_stages.push(CheckpointStage::Translation { batch: batch_num });
                break;
            };
            for ((passage, span), text) in final_passages[range.clone()]
                .iter_mut()
                .zip(group_spans)
                .zip(&texts)
            {
                let effective = span.edited.clone().unwrap_or_else(|| text.clone());
                accepted.push(effective.clone());
                passage.translation = effective;
            }
            if let Some(fingerprint) = stored {
                validated_hashes.push((
                    CheckpointStage::Translation { batch: batch_num },
                    unit,
                    fingerprint.clone(),
                ));
                reusable_batches.push(ReusableTranslationBatch {
                    batch: batch_num,
                    unit,
                    end_offset,
                    fingerprint,
                    span_range: range.clone(),
                    texts,
                });
            }
        }

        // Even if prefix batches were pending, any Phase-2 uncertain/failed/running state MUST block!
        if !p2_uncertain.is_empty() {
            return Ok(blocked(
                CheckpointStage::ChapterTranslation,
                BlockReason::Uncertain {
                    receipts: p2_uncertain,
                },
                reusable_prescan,
                Some(reusable_phase1),
                reusable_batches,
            ));
        }
        if !p2_failed.is_empty() {
            return Ok(blocked(
                CheckpointStage::ChapterTranslation,
                BlockReason::Failed {
                    receipts: p2_failed,
                },
                reusable_prescan,
                Some(reusable_phase1),
                reusable_batches,
            ));
        }
        if !p2_running.is_empty() {
            return Ok(blocked(
                CheckpointStage::ChapterTranslation,
                BlockReason::Running {
                    receipts: p2_running,
                },
                reusable_prescan,
                Some(reusable_phase1),
                reusable_batches,
            ));
        }

        if stopped_at_pending {
            let last_pending_batch = match pending_stages.last() {
                Some(CheckpointStage::Translation { batch }) => *batch,
                _ => batches.len() + 1,
            };
            for remaining in (last_pending_batch + 1)..=batches.len() {
                pending_stages.push(CheckpointStage::Translation { batch: remaining });
            }
            return Ok(ContinueOutcome::Partial(PartialContinue {
                chapter_id: chapter.id,
                run_number: active_run,
                target_language: target_version,
                prescan,
                phase1: Some(reusable_phase1),
                translation_batches: reusable_batches,
                next_translation,
                pending_stages,
                validated_hashes,
            }));
        }

        return Ok(ContinueOutcome::Complete(ReusableChapter {
            chapter_id: chapter.id,
            run_number: active_run,
            target_language: target_version,
            original_mode: false,
            prescan,
            passages: final_passages,
            registry: registry.characters,
            reconciliation,
            validated_hashes,
        }));
    }

    // Single-batch chapter without a done whole-chunk receipt.
    if !p2_uncertain.is_empty() {
        return Ok(blocked(
            CheckpointStage::ChapterTranslation,
            BlockReason::Uncertain {
                receipts: p2_uncertain,
            },
            reusable_prescan,
            Some(reusable_phase1),
            Vec::new(),
        ));
    }
    if !p2_failed.is_empty() {
        return Ok(blocked(
            CheckpointStage::ChapterTranslation,
            BlockReason::Failed {
                receipts: p2_failed,
            },
            reusable_prescan,
            Some(reusable_phase1),
            Vec::new(),
        ));
    }
    if !p2_running.is_empty() {
        return Ok(blocked(
            CheckpointStage::ChapterTranslation,
            BlockReason::Running {
                receipts: p2_running,
            },
            reusable_prescan,
            Some(reusable_phase1),
            Vec::new(),
        ));
    }

    pending_stages.push(CheckpointStage::Translation { batch: 1 });
    Ok(ContinueOutcome::Partial(PartialContinue {
        chapter_id: chapter.id,
        run_number: active_run,
        target_language: target_version,
        prescan,
        phase1: Some(reusable_phase1),
        translation_batches: Vec::new(),
        next_translation: None,
        pending_stages,
        validated_hashes,
    }))
}

#[cfg(test)]
mod short_name_tests {
    use super::*;
    use reader_script::identities::Gender;

    fn character(id: &str, name: &str, aliases: &[&str]) -> Character {
        Character {
            id: id.into(),
            canonical_name: name.into(),
            aliases: aliases.iter().map(|s| (*s).to_owned()).collect(),
            gender: "unknown".into(),
            traits: String::new(),
        }
    }

    fn prescan(ch: Character) -> ReusablePrescan {
        ReusablePrescan {
            volume_id: 1,
            run_number: 1,
            fingerprint: String::new(),
            pov_resolution_done: true,
            characters: vec![ch],
            chapter_povs: BTreeMap::new(),
        }
    }

    fn temps(rows: &[(&str, &str)]) -> BTreeMap<String, TempEntity> {
        rows.iter()
            .enumerate()
            .map(|(i, &(canonical, description))| {
                let temp_id = format!("TEMP_{i}");
                let entity = TempEntity {
                    temp_id: temp_id.clone(),
                    canonical_name: canonical.into(),
                    description: description.into(),
                    sample_context: String::new(),
                    gender: Gender::Unknown,
                };
                (temp_id, entity)
            })
            .collect()
    }

    #[test]
    fn repeated_short_names_keep_original_spelling_and_exact_eligibility() {
        let ch = character("a", "Lê\u{2003}Minh", &["MINH Minh", "Bà Ý", "Ngọc."]);
        let roster = BTreeMap::from([("a".into(), ch.clone())]);
        let pre = prescan(ch);
        let rows = temps(&[
            ("Minh", "Minh"),
            ("MINH", "MINH"),
            ("Minh", "Minh"),
            ("Minh", "minh"),
            ("LÊ", "LÊ"),
            ("Ý", "Ý"),
            ("Ngọc", "Ngọc"),
            ("Ngọc.", "Ngọc."),
            ("Bà Ý", "Bà Ý"),
            ("", ""),
        ]);
        assert_eq!(
            verified_short_names_from_prescan(Some(&pre), &rows, &roster),
            BTreeMap::from([
                ("LÊ".into(), "a".into()),
                ("MINH".into(), "a".into()),
                ("Minh".into(), "a".into()),
                ("Ý".into(), "a".into()),
            ])
        );
        assert!(verified_short_names_from_prescan(None, &rows, &roster).is_empty());
    }

    #[test]
    fn short_name_ambiguity_uses_all_roster_keys_before_prescan_support() {
        // Legacy rows can disagree with their map keys. An empty key is still an ID.
        let a = character("", "An Bình", &["Bình", "Mai"]);
        let b = character("", "Hà", &["AN An", "Mai"]);
        let roster = BTreeMap::from([("".into(), a.clone()), ("b".into(), b)]);
        let pre = prescan(a);
        let verify = |rows: &[(&str, &str)]| {
            verified_short_names_from_prescan(Some(&pre), &temps(rows), &roster)
        };
        let unique = [("Bình", "Bình"), ("BÌNH", "BÌNH")];
        let expected = BTreeMap::from([
            ("Bình".into(), String::new()),
            ("BÌNH".into(), String::new()),
        ]);
        assert_eq!(verify(&unique), expected);
        assert!(verify(&[("An", "An")]).is_empty());
        assert!(verify(&[("An", "An"), ("Mai", "Mai")]).is_empty());
        assert!(verify(&[("Hà", "Hà")]).is_empty());
        assert_eq!(
            verify(&[unique[0], unique[1], ("An", "An"), ("Hà", "Hà")]),
            expected
        );
    }
}
