//! Plan and validate translation requests on immutable speaker spans.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;
use serde_json::json;

use crate::analysis::{Analysis, SegmentType};
use crate::unicode::{is_space, offsets, trim};
use crate::{Payload, ScriptError, Value, schema_error};

/// Approved terms for one direction of a conversation, scoped to a chapter.
/// Notes, voice settings and edited translations are intentionally absent.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AddressPreference {
    pub speaker: (String, String),
    pub listener_kind: String,
    pub listener: Option<(String, String)>,
    pub start: i64,
    pub end: Option<i64>,
    pub self_term: String,
    pub address_term: String,
}

const SOURCE_BUDGET: usize = 2400;
pub const MAX_PASSAGES: usize = 50;
const CONTEXT_LIMIT: usize = 2400;
const CONTEXT_NEIGHBORS: usize = 10;

static SCENE_BREAK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\n\s*\n|(?:\A|\n)\s*(?:[*#◆◇※—-]\s*){3,}\z").unwrap());

#[derive(Debug, Clone, Copy)]
pub struct Passage<'a> {
    pub text: &'a str,
    pub segment_type: SegmentType,
}

/// Half-open span indices using the Python source budget and scene-boundary heuristic.
pub fn plan_batches(passages: &[Passage<'_>]) -> Vec<Range<usize>> {
    let costs: Vec<_> = passages
        .iter()
        .map(|span| span.text.len().div_ceil(3).max(1))
        .collect();
    let mut result = Vec::new();
    let mut start = 0;
    while start < passages.len() {
        let mut end = start;
        let mut cost = 0;
        for &span_cost in &costs[start..passages.len().min(start + MAX_PASSAGES)] {
            if end > start && cost + span_cost > SOURCE_BUDGET {
                break;
            }
            cost += span_cost;
            end += 1;
        }
        if end < passages.len() && end - start >= 30 {
            let remaining = passages.len() - start;
            let mut target = 40.min(end - start);
            if remaining < 70 {
                target = target.min(remaining / 2);
            }
            end = (start + 30.min(target)..=end)
                .min_by_key(|&i| {
                    let (left, right) = (passages[i - 1], passages[i]);
                    let context = [tail(left.text, 32), head(right.text, 4)].concat();
                    let scene = i32::from(SCENE_BREAK.is_match(&context));
                    let dialogue = i32::from(
                        left.segment_type == SegmentType::Dialogue
                            && right.segment_type == SegmentType::Dialogue,
                    );
                    let short_tail = i32::from(passages.len() - i < 20);
                    i32::try_from((i - start).abs_diff(target)).unwrap_or(i32::MAX - 32)
                        + 8 * dialogue
                        - 12 * scene
                        + 12 * short_tail
                })
                .expect("nonempty cut candidates");
        }
        result.push(start..end);
        start = end;
    }
    result
}

fn head(text: &str, count: usize) -> &str {
    &text[..text
        .char_indices()
        .nth(count)
        .map_or(text.len(), |(byte, _)| byte)]
}

fn tail(text: &str, count: usize) -> &str {
    if count == 0 {
        return "";
    }
    &text[text
        .char_indices()
        .rev()
        .nth(count - 1)
        .map_or(0, |(byte, _)| byte)..]
}

fn nearby<'a>(texts: impl IntoIterator<Item = &'a str>, preceding: bool) -> Vec<&'a str> {
    let mut budget = CONTEXT_LIMIT;
    let mut result = Vec::new();
    for text in texts {
        if budget == 0 {
            break;
        }
        let text = if preceding {
            tail(text, budget)
        } else {
            head(text, budget)
        };
        budget -= text.chars().count();
        result.push(text);
    }
    if preceding {
        result.reverse();
    }
    result
}

/// The source windows sent with a translation batch, shared with offline estimates.
pub fn source_context<'a>(left: &[Passage<'a>], right: &[Passage<'a>]) -> (String, Vec<&'a str>) {
    let before = nearby(
        left.iter()
            .rev()
            .take(CONTEXT_NEIGHBORS)
            .map(|span| span.text),
        true,
    );
    let following = nearby(
        right.iter().take(CONTEXT_NEIGHBORS).map(|span| span.text),
        false,
    );
    (before.concat(), following)
}

/// Build the canonical batch request before prompt compaction. `previous` contains accepted
/// translations preceding the batch, including approved manual edits.
pub fn batch_payload(
    base: &Payload,
    passages: &[Passage<'_>],
    batch: Range<usize>,
    previous: &[String],
) -> Result<Payload, ScriptError> {
    let all_rows = base
        .get("segments")
        .and_then(Value::as_array)
        .ok_or_else(|| ScriptError::new("schema", "Expected segments"))?;
    let boundaries = base
        .get("protected_boundaries")
        .and_then(Value::as_array)
        .ok_or_else(|| ScriptError::new("schema", "Expected protected boundaries"))?;
    let (start, end) = (batch.start, batch.end);
    if all_rows.len() != passages.len()
        || start >= end
        || end > passages.len()
        || end - start > MAX_PASSAGES
    {
        return Err(ScriptError::new("coverage", "Invalid batch span range"));
    }
    let mut segments = Vec::new();
    let mut sentences = Vec::new();
    let mut protected = Vec::new();
    for (i, (row, span)) in all_rows[batch.clone()]
        .iter()
        .zip(&passages[batch])
        .enumerate()
    {
        let mut row = row
            .as_object()
            .ok_or_else(|| ScriptError::new("schema", "Expected segment object"))?
            .clone();
        let id = json!(i + 1);
        let first = row
            .get("first")
            .ok_or_else(|| ScriptError::new("schema", "Expected first sentence ID"))?;
        if boundaries.contains(first) {
            protected.push(id.clone());
        }
        for key in ["id", "first", "last"] {
            row.insert(key.into(), id.clone());
        }
        segments.push(Value::Object(row));
        sentences.push(json!({"id": id, "text": span.text}));
    }
    let (before, following) = source_context(&passages[..start], &passages[end..]);
    let preceding = nearby(
        previous
            .iter()
            .rev()
            .take(CONTEXT_NEIGHBORS)
            .map(String::as_str),
        true,
    );
    let mut replacements = Payload::from_iter([
        ("sentences".into(), Value::Array(sentences)),
        ("segments".into(), Value::Array(segments)),
        ("protected_boundaries".into(), Value::Array(protected)),
        ("previous_context".into(), Value::String(before)),
        ("preceding_translations".into(), json!(preceding)),
        ("following_context".into(), json!(following)),
    ]);
    // Keep existing keys in wire order without cloning chapter-wide arrays.
    // shift_remove preserves the order of any new fields appended below.
    let mut result = Payload::with_capacity(base.len() + replacements.len());
    for (key, value) in base {
        let value = replacements
            .shift_remove(key)
            .unwrap_or_else(|| value.clone());
        result.insert(key.clone(), value);
    }
    result.extend(replacements);
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    translations: Vec<Translation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Translation {
    id: usize,
    #[serde(alias = "text")]
    text_vi: String,
}

/// Accept exact segment IDs or the legacy complete sentence-ID sequence and return one
/// translation per segment. Ranges are inclusive and one-based, in source order.
pub fn validate_translation(
    raw: &Value,
    ranges: &[(usize, usize)],
) -> Result<Vec<String>, ScriptError> {
    let mut expected = 1;
    for &(first, last) in ranges {
        if first != expected || last < first || last == usize::MAX {
            return Err(ScriptError::new(
                "coverage",
                "Expected ordered contiguous segment ranges",
            ));
        }
        expected = last + 1;
    }
    let mut normalized = raw.clone();
    if let Some(object) = normalized.as_object_mut()
        && object.len() == 2
        && object.contains_key("translations")
        && object.get("invalid") == Some(&Value::Bool(false))
    {
        object.shift_remove("invalid");
    }
    let Envelope { translations } = serde_json::from_value(normalized).map_err(schema_error)?;
    let by_sentence = translations.len() != ranges.len();
    if (by_sentence && translations.len() != expected - 1)
        || translations
            .iter()
            .enumerate()
            .any(|(i, row)| row.id != i + 1)
    {
        return Err(ScriptError::new(
            "translation",
            "Translations must cover every expected ID once in order",
        ));
    }
    let mut texts = Vec::with_capacity(translations.len());
    for row in translations {
        if trim(&row.text_vi).is_empty() {
            return Err(
                ScriptError::new("translation", "Translation cannot be blank")
                    .at(format!("/translations/{}/text_vi", row.id - 1)),
            );
        }
        texts.push(row.text_vi);
    }
    if !by_sentence {
        return Ok(texts);
    }
    Ok(ranges
        .iter()
        .map(|&(first, last)| join_parts(texts[first - 1..last].iter().map(String::as_str)))
        .collect())
}

/// Validate and attach translations without changing analysis metadata.
pub fn attach_translation(raw: &Value, metadata: &Analysis) -> Result<Analysis, ScriptError> {
    let ranges: Vec<_> = metadata
        .segments
        .iter()
        .map(|row| (row.first, row.last))
        .collect();
    let texts = validate_translation(raw, &ranges)?;
    let mut result = metadata.clone();
    for (row, text) in result.segments.iter_mut().zip(texts) {
        row.text_vi = Some(text);
    }
    Ok(result)
}

fn is_cjk(ch: char) -> bool {
    matches!(ch, '\u{3000}'..='\u{30ff}' | '\u{4e00}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}')
}

pub fn join_parts<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut result = String::new();
    for part in parts.into_iter().filter(|part| !part.is_empty()) {
        if let (Some(left), Some(right)) = (result.chars().next_back(), part.chars().next())
            && !is_space(left)
            && !is_space(right)
            && !is_cjk(left)
            && !is_cjk(right)
        {
            result.push(' ');
        }
        result.push_str(part);
    }
    result
}

/// Validate batch IDs and reject sustained alignment shifts without reordering passages.
pub fn validate_batch(raw: &Value, passages: &[Passage<'_>]) -> Result<Vec<String>, ScriptError> {
    if passages.len() > MAX_PASSAGES {
        return Err(ScriptError::new(
            "coverage",
            "Batch exceeds the passage limit",
        ));
    }
    let ranges: Vec<_> = (1..=passages.len()).map(|id| (id, id)).collect();
    let texts = validate_translation(raw, &ranges)?;
    check_alignment(passages, &texts)?;
    Ok(texts)
}

fn median(values: [f64; 10]) -> f64 {
    let mut values = values;
    values.sort_by(f64::total_cmp);
    (values[4] + values[5]) / 2.0
}

pub fn check_alignment(
    passages: &[Passage<'_>],
    translations: &[String],
) -> Result<(), ScriptError> {
    if passages.len() != translations.len() {
        return Err(ScriptError::new(
            "translation",
            "Translation and source passage counts differ",
        ));
    }
    let log_size = |text: &str| ((trim(text).chars().count() + 2) as f64).ln();
    let source: Vec<_> = passages.iter().map(|span| log_size(span.text)).collect();
    let target: Vec<_> = translations.iter().map(|text| log_size(text)).collect();
    for (first, second) in [(2, 0), (1, 0), (0, 1), (0, 2)] {
        let Some(last_start) = target.len().checked_sub(10 + first.max(second)) else {
            continue;
        };
        for start in 0..=last_start {
            let current = start + first;
            let alternative = start + second;
            let scale = median(std::array::from_fn(|i| {
                target[current + i] - source[alternative + i]
            }));
            let shifted = std::array::from_fn(|i| {
                (target[current + i] - source[alternative + i] - scale).abs()
            });
            let direct =
                std::array::from_fn(|i| (target[current + i] - source[current + i] - scale).abs());
            if median(shifted) < 0.20
                && median(direct) > 0.68
                && shifted
                    .iter()
                    .zip(direct)
                    .filter(|&(a, b)| a + 0.24 < b)
                    .count()
                    >= 8
            {
                return Err(ScriptError::new(
                    "translation",
                    format!(
                        "Sustained translation offset across batch passages {}–{}",
                        current + 1,
                        current + 10
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Convert a half-open Python character span into an exact UTF-8 text slice.
pub fn passages_from_analysis<'a>(
    source: &'a str,
    chunk: &crate::segmentation::Chunk,
    analysis: &Analysis,
) -> Result<Vec<Passage<'a>>, ScriptError> {
    let bytes = offsets(source);
    analysis
        .segments
        .iter()
        .map(|row| {
            let (start, end) = row
                .source_range(chunk)
                .ok_or_else(|| ScriptError::new("coverage", "Invalid analysis range"))?;
            let text = bytes
                .get(start)
                .zip(bytes.get(end))
                .and_then(|(&a, &b)| source.get(a..b))
                .ok_or_else(|| {
                    ScriptError::new("coverage", "Span is outside the supplied source")
                })?;
            Ok(Passage {
                text,
                segment_type: row.segment_type,
            })
        })
        .collect()
}
