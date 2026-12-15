//! Python-compatible request preparation. Keep the unmodified payload for receipts.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::unicode::{casefold, offsets, regex_fold, trim};
use crate::{Payload, ScriptError, Value};

pub const SCRIPT: &str = "script";
pub const TRANSLATION: &str = "script_translation";
pub const RECONCILE: &str = "reconcile";

const SHARED: &[&str] = &[
    "source_language",
    "target_language",
    "target_locale",
    "system_roles",
    "style_guide",
    "glossary",
    "address_preferences",
    "earlier_volume_background",
    "facts",
    "prior_pov_character_ids",
];
const CHAPTER: &[&str] = &[
    "volume_context",
    "chapter",
    "pov_type",
    "pov_character_id",
    "temp_entities",
    "manual_context",
];
const SOURCE: &[&str] = &["source_text", "source_excerpts", "sentences", "segments"];

pub const SCRIPT_SEMANTIC_INSTRUCTION: &str = include_str!("prompts/script.txt");
pub const RECONCILE_SEMANTIC_INSTRUCTION: &str = include_str!("prompts/reconcile_semantic.txt");
pub const RECONCILE_INSTRUCTION: &str = include_str!("prompts/reconcile.txt");
pub const METADATA_INSTRUCTION: &str = include_str!("prompts/analysis.txt");
pub const COVERAGE_INSTRUCTION: &str = include_str!("prompts/coverage.txt");
pub const BATCH_INSTRUCTION: &str = include_str!("prompts/batch.txt");
const CLARIFICATIONS: &str = include_str!("prompts/clarifications.txt");
const COMBINED: &str = include_str!("prompts/combined.txt");

/// Analysis instruction used in checkpoint identity. Append `COVERAGE_INSTRUCTION` for generation.
pub fn analysis_instruction() -> String {
    [METADATA_INSTRUCTION, CLARIFICATIONS].concat()
}

static ALIASES: LazyLock<Payload> = LazyLock::new(|| {
    serde_json::from_str(include_str!("prompts/language_aliases.json")).expect("language aliases")
});
static PROFILES: LazyLock<Payload> = LazyLock::new(|| {
    serde_json::from_str(include_str!("prompts/language_profiles.json")).expect("language profiles")
});
static LANGUAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[a-z]{2,8}(?:-[a-z0-9]{1,8})*\z").unwrap());

fn language(version: &str) -> Result<String, ScriptError> {
    let normalized = trim(version).to_lowercase();
    if normalized == "original" || !LANGUAGE.is_match(&normalized) {
        return Err(ScriptError::new("language", "Invalid target language code"));
    }
    Ok(normalized)
}

fn primary(norm: &str) -> &str {
    let first = norm.split('-').next().unwrap_or(norm);
    ALIASES
        .get(norm)
        .or_else(|| ALIASES.get(first))
        .and_then(Value::as_str)
        .unwrap_or(first)
}

pub fn target_locale(version: &str) -> Result<Option<&'static str>, ScriptError> {
    Ok(match language(version)?.as_str() {
        "en" => Some("en-US"),
        "zh" => Some("zh-Hans"),
        _ => None,
    })
}

fn language_addendum(norm: &str) -> String {
    let code = primary(norm);
    match code {
        "en" => include_str!("prompts/en.txt").into(),
        "zh" => include_str!("prompts/zh.txt").into(),
        _ => {
            if let Some(profile) = PROFILES.get(code) {
                let label = profile[0].as_str().expect("language label");
                let hint = profile[1].as_str().expect("language hint");
                format!(
                    "\n- Target {label} edition ({code}): translate directly from the original source_language (when provided)—never pivoting through English—into natural literary {label} using {hint} unless style_guide specifies otherwise, and place the finished {label} prose in the text_vi field."
                )
            } else {
                format!(
                    "\n- Target edition ({norm}): translate directly from the original source_language (when provided)—never pivoting through English—into natural literary {norm} prose unless style_guide specifies otherwise, and place the finished {norm} prose in the text_vi field."
                )
            }
        }
    }
}

pub fn translation_instruction(version: &str) -> Result<String, ScriptError> {
    let norm = language(version)?;
    if primary(&norm) == "vi" {
        return Ok(include_str!("prompts/translate_vi.txt").into());
    }
    Ok([
        include_str!("prompts/translate_other.txt"),
        &language_addendum(&norm),
    ]
    .concat())
}

pub fn batch_instruction(version: &str) -> Result<String, ScriptError> {
    Ok(translation_instruction(version)? + BATCH_INSTRUCTION)
}

pub fn combined_instruction(
    version: &str,
    source_language: Option<&str>,
) -> Result<String, ScriptError> {
    let norm = language(version)?;
    let source_language = source_language.filter(|value| !value.is_empty());
    let mut result = if primary(&norm) == "vi" {
        let mut result = COMBINED.to_owned();
        if let Some(source) = source_language {
            write!(result, "\n- Translate directly from the original source_language ({source}) into Vietnamese (vi) without pivoting through English, placing the finished Vietnamese prose in the text_vi field.").unwrap();
        }
        result
    } else {
        let mut result = COMBINED.replace(
            ", including Vietnamese xưng hô when translating to Vietnamese",
            "",
        );
        result.push_str(&language_addendum(&norm));
        if primary(&norm) == "zh"
            && let Some(source) = source_language
        {
            write!(result, " Translate directly from the original source_language ({source}) without pivoting through English.").unwrap();
        }
        result
    };
    result.push_str(CLARIFICATIONS);
    Ok(result)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schema {
    Analysis,
    AnalysisWire,
    AnalysisFixedPov,
    Combined,
    CombinedWire,
    CombinedFixedPov,
    Translation,
    Reconcile,
}

impl Schema {
    pub fn json(self) -> Value {
        let source = match self {
            Self::Analysis => include_str!("prompts/analysis.json"),
            Self::AnalysisWire => include_str!("prompts/analysis_wire.json"),
            Self::AnalysisFixedPov => include_str!("prompts/analysis_fixed.json"),
            Self::Combined => include_str!("prompts/combined.json"),
            Self::CombinedWire => include_str!("prompts/combined_wire.json"),
            Self::CombinedFixedPov => include_str!("prompts/combined_fixed.json"),
            Self::Translation => include_str!("prompts/translation.json"),
            Self::Reconcile => include_str!("prompts/reconcile.json"),
        };
        serde_json::from_str(source).expect("embedded Python schema")
    }
}

/// UTF-8 compact JSON preserving insertion order, equivalent to Python `compact_json`.
pub fn compact_json(value: &Value) -> Result<String, ScriptError> {
    let mut out = String::new();
    append_json(&mut out, value, false)?;
    Ok(out)
}

/// Sorted JSON of the entire argument tuple used by Python `script_pipeline._digest`.
pub fn digest_json(values: &[Value]) -> Result<String, ScriptError> {
    let mut out = String::new();
    append_array(&mut out, values, true)?;
    Ok(out)
}

pub fn request_digest(values: &[Value]) -> Result<String, ScriptError> {
    Ok(format!(
        "{:x}",
        Sha256::digest(digest_json(values)?.as_bytes())
    ))
}

fn append_array(out: &mut String, values: &[Value], sorted: bool) -> Result<(), ScriptError> {
    out.push('[');
    for (index, value) in values.iter().enumerate() {
        if index != 0 {
            out.push(',');
        }
        append_json(out, value, sorted)?;
    }
    out.push(']');
    Ok(())
}

fn append_json(out: &mut String, value: &Value, sorted: bool) -> Result<(), ScriptError> {
    match value {
        Value::Object(values) => {
            let mut entries: Vec<_> = values.iter().collect();
            if sorted {
                entries.sort_unstable_by_key(|(key, _)| *key);
            }
            out.push('{');
            for (index, (key, value)) in entries.into_iter().enumerate() {
                if index != 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).expect("string serialization"));
                out.push(':');
                append_json(out, value, sorted)?;
            }
            out.push('}');
        }
        Value::Array(values) => append_array(out, values, sorted)?,
        Value::Number(number) => {
            let raw = number.as_str();
            if raw.contains(['.', 'e', 'E']) {
                let parsed = number
                    .as_f64()
                    .ok_or_else(|| ScriptError::new("json", "Expected a finite JSON number"))?;
                append_float(out, parsed);
            } else {
                out.push_str(if raw == "-0" { "0" } else { raw });
            }
        }
        _ => out.push_str(&serde_json::to_string(value).expect("scalar serialization")),
    }
    Ok(())
}

fn append_float(out: &mut String, value: f64) {
    // serde_json's float formatter and CPython both choose shortest, ties-to-even
    // digits. Their decimal cutoffs and exponent padding differ.
    let number = serde_json::Number::from_f64(value).expect("finite JSON number");
    let formatted = number.as_str();
    if let Some((mantissa, exponent)) = formatted.split_once('e') {
        let exponent: i32 = exponent.parse().expect("JSON float exponent");
        write!(out, "{mantissa}e{exponent:+03}").unwrap();
    } else if let Some(digits) = formatted.trim_start_matches('-').strip_prefix("0.0000") {
        let (first, rest) = digits.split_at(1);
        if formatted.starts_with('-') {
            out.push('-');
        }
        out.push_str(first);
        if !rest.is_empty() {
            out.push('.');
            out.push_str(rest);
        }
        out.push_str("e-05");
    } else {
        out.push_str(formatted);
    }
}

/// Compacts and reorders generation prompts without mutating the receipt payload.
/// Unsupported or unsafe shapes retain their full data and receive no compact-format instructions.
pub fn prepare_prompt(kind: &str, instruction: &str, payload: &Payload) -> (String, Payload) {
    let mut instruction = instruction.to_owned();
    let mut packed = match kind {
        SCRIPT if payload.contains_key("system_roles") => pack_analysis(payload).inspect(|_| {
            instruction.push_str("\nInput sentences are [id,text] pairs. Return segment objects as specified.");
        }),
        TRANSLATION => pack_translation(payload).inspect(|_| {
            instruction.push_str("\nTranslate only segments[].text, one complete passage per id. Missing emotion means neutral, omitted listener means unknown, omitted POV inherits chapter POV.");
        }),
        RECONCILE => pack_reconciliation(payload).inspect(|_| {
            instruction.push_str("\nsource_excerpts are separate verbatim windows at chapter offsets. Quote within a single window. Gaps imply no continuity. Never infer identity across gaps without explicit proof. Missing emotion is neutral and an omitted listener is unknown.");
        }),
        _ => None,
    }.unwrap_or_else(|| payload.clone());
    if matches!(kind, SCRIPT | TRANSLATION | RECONCILE) {
        packed = context_first(kind, packed);
    }
    (instruction, packed)
}

fn context_first(kind: &str, mut remaining: Payload) -> Payload {
    let mut result = Payload::new();
    let (before_chapter, after_chapter): (&[&str], &[&str]) = if kind == TRANSLATION {
        (&[], &["chapter_context", "registry"])
    } else {
        (&["registry"], &[])
    };
    for key in SHARED
        .iter()
        .chain(before_chapter)
        .chain(CHAPTER)
        .chain(after_chapter)
    {
        if let Some(value) = remaining.shift_remove(*key) {
            result.insert((*key).into(), value);
        }
    }
    let mut source = Payload::new();
    for key in SOURCE {
        if let Some(value) = remaining.shift_remove(*key) {
            source.insert((*key).into(), value);
        }
    }
    result.extend(remaining);
    result.extend(source);
    result
}

fn pack_analysis(payload: &Payload) -> Option<Payload> {
    let rows = payload.get("sentences")?.as_array()?;
    let pairs = rows
        .iter()
        .map(|row| Some(json!([row.get("id")?, row.get("text")?])))
        .collect::<Option<Vec<_>>>()?;
    let mut result = payload.clone();
    result.insert("sentences".into(), Value::Array(pairs));
    Some(result)
}

fn pack_segment(row: &Payload, chapter: &Payload) -> Payload {
    let mut item = row.clone();
    if row.get("emotion").and_then(Value::as_str) == Some("neutral") {
        item.shift_remove("emotion");
    }
    if row.get("addressee_kind").and_then(Value::as_str) == Some("unknown")
        && row.get("addressee_id").is_none_or(Value::is_null)
    {
        item.shift_remove("addressee_kind");
        item.shift_remove("addressee_id");
    }
    if ["pov_type", "pov_character_id"].into_iter().all(|key| {
        chapter
            .get(key)
            .is_some_and(|value| row.get(key).unwrap_or(&Value::Null) == value)
    }) {
        item.shift_remove("pov_type");
        item.shift_remove("pov_character_id");
    }
    item
}

static REFERENCES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""(c[0-9]+)""#).unwrap());

fn string_weight(rows: &[Value]) -> Option<usize> {
    rows.iter()
        .try_fold(0, |count, row| Some(count + row.as_str()?.chars().count()))
}

fn pack_translation(payload: &Payload) -> Option<Payload> {
    let sentences = payload.get("sentences")?.as_array()?;
    let rows = payload.get("segments")?.as_array()?;
    let mut cursor = 0;
    let mut passages = Vec::new();
    let mut source = String::new();
    for row in rows {
        let first = index(row, "first")?;
        let end = index(row, "last")?;
        if first != cursor + 1 || end <= cursor || end > sentences.len() {
            return None;
        }
        let mut item = pack_segment(row.as_object()?, payload);
        item.shift_remove("first");
        item.shift_remove("last");
        let mut text = String::new();
        for (i, sentence) in sentences[cursor..end].iter().enumerate() {
            if index(sentence, "id")? != cursor + i + 1 {
                return None;
            }
            text.push_str(sentence.get("text")?.as_str()?);
        }
        source.push_str(&text);
        item.insert("text".into(), Value::String(text));
        passages.push(Value::Object(item));
        cursor = end;
    }
    if cursor != sentences.len() {
        return None;
    }
    let mut result = payload.clone();
    result.insert("segments".into(), Value::Array(passages));
    result.shift_remove("sentences");
    result.shift_remove("protected_boundaries");
    let Some(previous) = payload.get("preceding_translations") else {
        return Some(result);
    };
    let previous = previous.as_array()?;
    if !previous.is_empty() {
        let near = &previous[previous.len().saturating_sub(5)..];
        if string_weight(near)? >= 400 {
            result.shift_remove("previous_translation_sample");
            result.insert("preceding_translations".into(), json!(near));
        }
        let context = payload.get("previous_context")?.as_str()?;
        let start = context
            .char_indices()
            .rev()
            .nth(479)
            .map_or(0, |(byte, _)| byte);
        result.insert("previous_context".into(), json!(&context[start..]));
    }
    let following = payload.get("following_context")?.as_array()?;
    let near = &following[..following.len().min(5)];
    if string_weight(near)? >= 400 {
        result.insert("following_context".into(), json!(near));
    }
    let mut context = payload.get("chapter_context")?.as_object()?.clone();
    let excerpts = context.get("source_excerpts")?.as_array()?;
    let mut filtered = Vec::new();
    for excerpt in excerpts {
        if !source.contains(excerpt.as_str()?) {
            filtered.push(excerpt.clone());
        }
    }
    context.insert("source_excerpts".into(), Value::Array(filtered));
    result.insert("chapter_context".into(), Value::Object(context));

    // Use the original context, including neighbors that were removed above.
    let mut evidence = payload.clone();
    evidence.shift_remove("registry");
    let evidence = casefold(&compact_json(&Value::Object(evidence)).ok()?);
    let referenced: BTreeSet<_> = REFERENCES
        .captures_iter(&evidence)
        .map(|entry| entry.get(1).unwrap().as_str())
        .collect();
    let mut registry = Vec::new();
    for row in payload.get("registry")?.as_array()? {
        if referenced.contains(row.get("id")?.as_str()?) {
            registry.push(row.clone());
            continue;
        }
        for label in
            std::iter::once(row.get("canonical_name")?).chain(row.get("aliases")?.as_array()?)
        {
            if !label.as_str()?.is_empty() {
                let quoted = compact_json(label).ok()?;
                if evidence.contains(&casefold(&quoted[1..quoted.len() - 1])) {
                    registry.push(row.clone());
                    break;
                }
            }
        }
    }
    result.insert("registry".into(), Value::Array(registry));
    Some(result)
}

fn index(row: &Value, key: &str) -> Option<usize> {
    row.get(key)?.as_u64()?.try_into().ok()
}

fn pack_reconciliation(payload: &Payload) -> Option<Payload> {
    let rows = payload.get("segments")?.as_array()?;
    let source = payload.get("source_text")?.as_str()?;
    let entities = payload.get("temp_entities")?.as_array()?;
    if rows.len() < 12 || entities.is_empty() {
        return None;
    }
    let bytes = offsets(source);
    let length = bytes.len() - 1;
    if length < 2000 {
        return None;
    }
    let starts = rows
        .iter()
        .map(|row| index(row, "start"))
        .collect::<Option<Vec<_>>>()?;
    let ends = starts
        .iter()
        .copied()
        .skip(1)
        .chain([length])
        .collect::<Vec<_>>();
    if starts[0] != 0
        || rows
            .iter()
            .zip(&starts)
            .zip(&ends)
            .any(|((row, start), end)| index(row, "end") != Some(*end) || start >= end)
    {
        return None;
    }

    let folded: String = source.chars().map(regex_fold).collect();
    let folded_offsets = offsets(&folded);
    let mut hits = BTreeSet::new();
    for entity in entities {
        let temp = entity.get("temp_id")?.as_str()?;
        let tagged = rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                ["speaker_id", "addressee_id", "pov_character_id"]
                    .iter()
                    .any(|key| row.get(key).and_then(Value::as_str) == Some(temp))
                    .then_some(i)
            })
            .collect::<Vec<_>>();
        if tagged.is_empty()
            || ["description", "sample_context"].into_iter().any(|key| {
                entity
                    .get(key)
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty)
            })
        {
            return None;
        }
        hits.extend(tagged);
        for key in ["description", "sample_context", "canonical_name"] {
            let quote = entity.get(key).unwrap_or(&Value::Null);
            if quote.is_null() || quote.as_str() == Some("") {
                continue;
            }
            let quote = quote.as_str()?;
            if !source.contains(quote) {
                return None;
            }
            let term: String = quote.chars().map(regex_fold).collect();
            let count = quote.chars().count();
            for (at, _) in folded.match_indices(&term) {
                let start = folded_offsets.binary_search(&at).ok()?;
                let first = starts.partition_point(|value| *value <= start) - 1;
                let last = starts.partition_point(|value| *value < start + count);
                hits.extend(first..last);
                if hits.len() * 2 >= rows.len() {
                    return None;
                }
            }
        }
    }
    let selected: BTreeSet<_> = hits
        .into_iter()
        .flat_map(|i| i.saturating_sub(2)..rows.len().min(i + 3))
        .collect();
    let mut windows: Vec<(usize, usize)> = Vec::new();
    for &i in &selected {
        let (start, end) = (starts[i], ends[i]);
        if let Some(last) = windows.last_mut()
            && last.1 == start
        {
            last.1 = end;
        } else {
            windows.push((start, end));
        }
    }
    if windows
        .iter()
        .map(|(start, end)| end - start)
        .sum::<usize>()
        * 2
        >= length
    {
        return None;
    }
    let excerpts: Vec<_> = windows
        .into_iter()
        .map(|(start, end)| json!({"start": start, "text": &source[bytes[start]..bytes[end]]}))
        .collect();
    let segments = selected
        .into_iter()
        .map(|i| {
            let mut item = pack_segment(rows[i].as_object()?, payload);
            for key in ["first", "last", "text_vi"] {
                item.shift_remove(key);
            }
            Some(Value::Object(item))
        })
        .collect::<Option<Vec<_>>>()?;
    let mut result = payload.clone();
    result.shift_remove("source_text");
    result.insert("source_excerpts".into(), Value::Array(excerpts));
    result.insert("segments".into(), Value::Array(segments));
    Some(result)
}
