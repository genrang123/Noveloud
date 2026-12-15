use std::collections::{BTreeMap, BTreeSet};

use reader_script::analysis::Pov;
use reader_script::identities::{Character, is_group, name_key};
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) const PYTHON_PRESCAN_INSTRUCTION: &str = "\
Read the entire source volume before any chapter scripting or translation.
Resolve identities across all supplied chapters: an unnamed individual in an early chapter may receive a
proper name in a later chapter. Return that proper name with the earlier exact descriptor as an alias.
Reuse the novel registry IDs, including aliases inherited from earlier volumes. For a genuinely new named
individual use a provisional char_* ID; application code will allocate the persistent ID. Include every
named individual appearing in this volume as a new or updated row, reusing existing IDs where known.
Do not create characters for groups, generic unnamed extras, narrators or system
roles. Crowds use SYS_CROWD; unnamed extras use the fixed extra roles later in scripting.
Every returned character needs evidence entries with the integer chapter ID and an exact, unmodified
source quote. Every new canonical name and alias must occur literally in its evidence. Never invent or
translate names, aliases or evidence. Do not join ambiguous individuals or take an alias owned by another
registry ID. Existing nonempty manual metadata and locked voices are authoritative. Never assign a voice,
return voice_id, translate prose, create scripts, or rewrite source text.
Return chapter_povs as an array with exactly one entry per supplied chapter. User-skipped chapters are not supplied.
For first_person, identify the actual named narrator using an existing or returned character ID. Do not
split the narrator from that character. For third_person, pov_character_id must be null. If a narrator
cannot be identified from exact evidence, do not invent a named character or a first-person ID.";

fn obj(properties: Value) -> Value {
    let required: Vec<_> = properties
        .as_object()
        .expect("prescan schema object")
        .keys()
        .cloned()
        .collect();
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

pub(crate) fn python_prescan_schema() -> Value {
    let string = json!({"type": "string"});
    let evidence = obj(json!({
        "chapter": {"type": "integer"},
        "quote": string,
    }));
    let character = obj(json!({
        "id": string,
        "canonical_name": string,
        "aliases": {"type": "array", "items": string},
        "gender": {"type": "string", "enum": ["unknown", "male", "female", "other", "nonbinary"]},
        "traits": string,
        "evidence": {"type": "array", "items": evidence},
    }));
    let pov = obj(json!({
        "chapter": {"type": "integer"},
        "pov_type": {"type": "string", "enum": ["first_person", "third_person"]},
        "pov_character_id": {"type": ["string", "null"]},
    }));
    obj(json!({
        "new_or_updated_characters": {"type": "array", "items": character},
        "chapter_povs": {"type": "array", "items": pov},
    }))
}

#[derive(Debug, Deserialize)]
struct EvidenceRow {
    chapter: i64,
    quote: String,
}

#[derive(Debug, Deserialize)]
struct CharacterRow {
    id: String,
    canonical_name: String,
    aliases: Vec<String>,
    gender: String,
    traits: String,
    evidence: Vec<EvidenceRow>,
}

#[derive(Debug, Deserialize)]
struct PovRow {
    chapter: i64,
    #[serde(flatten)]
    pov: Pov,
}

#[derive(Debug, Deserialize)]
struct SavedPrescanPayload {
    new_or_updated_characters: Vec<CharacterRow>,
    chapter_povs: Vec<PovRow>,
    #[serde(default)]
    _pov_resolution_done: bool,
}

pub(crate) struct ValidatedPrescan {
    pub pov_resolution_done: bool,
    pub characters: Vec<Character>,
    pub chapter_povs: BTreeMap<i64, Pov>,
}

/// Validate a completed (`state='done'`) Python `volume_prescans.result` JSON against
/// the active volume's chapters and character registry.
pub(crate) fn validate_saved_prescan(
    raw_json: &str,
    chapter_texts: &BTreeMap<i64, String>,
    registry_by_id: &BTreeMap<String, Character>,
) -> std::result::Result<ValidatedPrescan, String> {
    let parsed: SavedPrescanPayload =
        serde_json::from_str(raw_json).map_err(|e| format!("corrupt prescan JSON: {e}"))?;
    let mut seen_ids = BTreeSet::new();
    let mut characters = Vec::with_capacity(parsed.new_or_updated_characters.len());
    for row in parsed.new_or_updated_characters {
        if !row.id.starts_with("char_")
            || row.id.len() <= 5
            || !row.id[5..]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
            || !seen_ids.insert(row.id.clone())
        {
            return Err(format!(
                "invalid or duplicate prescan character ID '{}'",
                row.id
            ));
        }
        if !matches!(
            row.gender.as_str(),
            "unknown" | "male" | "female" | "other" | "nonbinary"
        ) {
            return Err(format!("invalid gender '{}' for '{}'", row.gender, row.id));
        }
        if row.canonical_name.trim().is_empty()
            || row.canonical_name != row.canonical_name.trim()
            || is_group(&row.canonical_name)
        {
            return Err(format!(
                "invalid prescan canonical_name '{}'",
                row.canonical_name
            ));
        }
        if row
            .aliases
            .iter()
            .any(|alias| alias.trim().is_empty() || alias != alias.trim() || is_group(alias))
        {
            return Err(format!("invalid prescan alias for '{}'", row.id));
        }
        // Merged Python receipts store the allocated persistent public ID in the registry.
        if !registry_by_id.contains_key(&row.id) {
            return Err(format!(
                "prescan character '{}' is absent from project registry",
                row.id
            ));
        }
        if row.evidence.is_empty() {
            return Err(format!("prescan character '{}' has empty evidence", row.id));
        }
        for ev in &row.evidence {
            let Some(text) = chapter_texts.get(&ev.chapter) else {
                return Err(format!(
                    "prescan evidence references inactive/missing chapter {}",
                    ev.chapter
                ));
            };
            if ev.quote.trim().is_empty() || !text.contains(&ev.quote) {
                return Err(format!(
                    "prescan evidence quote is not verbatim in chapter {}",
                    ev.chapter
                ));
            }
        }
        let existing = &registry_by_id[&row.id];
        if name_key(&existing.canonical_name) != name_key(&row.canonical_name)
            && !existing
                .aliases
                .iter()
                .any(|a| name_key(a) == name_key(&row.canonical_name))
        {
            return Err(format!(
                "prescan character '{}' name '{}' mismatches registry '{}'",
                row.id, row.canonical_name, existing.canonical_name
            ));
        }
        characters.push(Character {
            id: row.id,
            canonical_name: row.canonical_name,
            aliases: row.aliases,
            gender: row.gender,
            traits: row.traits,
        });
    }

    let mut chapter_povs = BTreeMap::new();
    let mut unresolved_first_person = false;
    for row in parsed.chapter_povs {
        if !chapter_texts.contains_key(&row.chapter) || chapter_povs.contains_key(&row.chapter) {
            return Err(format!(
                "prescan chapter_povs has invalid or duplicate chapter {}",
                row.chapter
            ));
        }
        row.pov.validate().map_err(|e| e.to_string())?;
        if let Some(id) = &row.pov.pov_character_id {
            if !registry_by_id.contains_key(id) && !seen_ids.contains(id) {
                return Err(format!(
                    "prescan POV for chapter {} references unknown character '{}'",
                    row.chapter, id
                ));
            }
        } else if row.pov.pov_type == reader_script::analysis::PovType::FirstPerson {
            unresolved_first_person = true;
        }
        chapter_povs.insert(row.chapter, row.pov);
    }
    if chapter_povs.len() != chapter_texts.len() {
        return Err("prescan chapter_povs does not cover every included volume chapter".into());
    }
    if unresolved_first_person && !parsed._pov_resolution_done {
        return Err(
            "prescan has unresolved first-person POV without _pov_resolution_done=true".into(),
        );
    }

    Ok(ValidatedPrescan {
        pov_resolution_done: parsed._pov_resolution_done || !unresolved_first_person,
        characters,
        chapter_povs,
    })
}
