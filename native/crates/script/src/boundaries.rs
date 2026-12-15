use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::ScriptError;
use crate::analysis::{ListenerKind, Segment, SegmentType};
use crate::segmentation::{Chunk, dialogue_ranges};
use crate::unicode::is_space;

static REPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(?:said|says|asked|replied|whispered|shouted|muttered|answered|continued|added|",
        r"nói|hỏi|đáp|trả lời|thì thầm|dit|demanda|dijo|preguntó|sagte|fragte|сказал[аи]?)\b",
        r"|说道|說道|问道|回答道|と言った|と答えた|말했다",
    ))
    .unwrap()
});

/// Repair deterministic single-sentence disputes using complete dialogue quotes.
pub(crate) fn repair(
    rows: &mut Vec<Segment>,
    text: &str,
    chunk: &Chunk,
) -> Result<(), ScriptError> {
    resolve(rows, text, chunk).map_err(|_| {
        ScriptError::new(
            "coverage",
            "An ambiguous boundary between dialogue and narration needs review",
        )
    })
}

/// Reconstruct the fixed-POV request without sending the registry or private edits.
/// The same quote and protected-range checks govern both validation and repair.
pub fn disputed_sentences(
    input: &crate::Value,
    draft: &crate::Value,
) -> Option<Vec<(usize, usize)>> {
    use crate::segmentation::SourceSentence;
    let mut text = String::new();
    let mut sentences = Vec::new();
    let mut start = 0;
    for (pos, s) in input["sentences"].as_array()?.iter().enumerate() {
        if s["id"] != pos + 1 {
            return None;
        }
        let raw = s["text"].as_str()?;
        let end = start + raw.chars().count();
        sentences.push(SourceSentence {
            id: pos + 1,
            start,
            end,
            text: raw.to_owned(),
        });
        text.push_str(raw);
        start = end;
    }
    let mut protected_ranges = Vec::new();
    for edit in input["manual_context"].as_array()? {
        let lo = usize::try_from(edit["start"].as_u64()?).ok()?;
        let hi = usize::try_from(edit["end"].as_u64()?).ok()?;
        if lo >= hi || hi > start {
            return None;
        }
        protected_ranges.push((lo, hi));
    }
    let chunk = Chunk {
        start: 0,
        end: start,
        sentences,
        protected_ranges,
        protected_boundaries: serde_json::from_value(input["protected_boundaries"].clone()).ok()?,
    };
    for obj in std::iter::once(draft).chain(draft["segments"].as_array()?) {
        if (obj.get("pov_type").is_some() || obj.get("pov_character_id").is_some())
            && (obj.get("pov_type") != input.get("pov_type")
                || obj.get("pov_character_id") != input.get("pov_character_id"))
        {
            return None;
        }
    }
    let mut segments = Vec::new();
    for row in draft["segments"].as_array()? {
        let mut value = row.clone();
        let fields = value.as_object_mut()?;
        fields.insert("pov_type".into(), input["pov_type"].clone());
        fields.insert("pov_character_id".into(), input["pov_character_id"].clone());
        fields.entry("emotion").or_insert_with(|| "neutral".into());
        fields
            .entry("addressee_kind")
            .or_insert_with(|| "unknown".into());
        fields.entry("addressee_id").or_insert(crate::Value::Null);
        segments.push(serde_json::from_value::<Segment>(value).ok()?);
    }
    let questions = resolve(&mut segments, &text, &chunk).err()?;
    if questions.len() > 4
        || questions.iter().any(|&(sid, _)| {
            chunk
                .protected_boundaries
                .iter()
                .any(|&cut| cut == sid || cut == sid + 1)
                || chunk.sentences[sid - 2..=sid]
                    .iter()
                    .any(|s| s.text.chars().count() > 1200)
        })
    {
        return None;
    }
    Some(questions)
}

fn resolve(rows: &mut Vec<Segment>, text: &str, chunk: &Chunk) -> Result<(), Vec<(usize, usize)>> {
    let count = chunk.sentences.len();
    if rows.first().is_none_or(|row| row.first != 1)
        || rows.last().is_none_or(|row| row.last != count)
        || rows
            .iter()
            .any(|row| row.first == 0 || row.first > row.last || row.last > count)
    {
        return Ok(());
    }
    let conflicts: Vec<_> = rows
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| pair[0].last + 1 != pair[1].first)
        .map(|(i, _)| i)
        .collect();
    if conflicts.is_empty() {
        return Ok(());
    }

    let mut starts = BTreeMap::new();
    let mut ends = BTreeMap::new();
    for sentence in &chunk.sentences {
        let trimmed = sentence.text.trim_matches(is_space);
        if trimmed.is_empty() {
            continue;
        }
        starts.insert(
            sentence.end - sentence.text.trim_start_matches(is_space).chars().count(),
            sentence.id,
        );
        ends.insert(
            sentence.start + sentence.text.trim_end_matches(is_space).chars().count(),
            sentence.id,
        );
    }
    let quotes: BTreeMap<_, _> = dialogue_ranges(text)
        .into_iter()
        .filter_map(|(start, end)| Some((*starts.get(&start)?, *ends.get(&end)?)))
        .collect();
    let mut fixed = rows.clone();
    let mut tags = BTreeMap::new();
    let mut ambiguous = Vec::new();
    for i in conflicts {
        let (left, right) = (&rows[i], &rows[i + 1]);
        if right.first.abs_diff(left.last + 1) != 1
            || left.pov() != right.pov()
            || !matches!(
                (left.segment_type, right.segment_type),
                (SegmentType::Narration, SegmentType::Dialogue)
                    | (SegmentType::Dialogue, SegmentType::Narration)
            )
        {
            return Ok(());
        }
        let (start, end) = (left.first, right.last);
        let (lo, hi) = (
            chunk.sentences[start - 1].start,
            chunk.sentences[end - 1].end,
        );
        if chunk
            .protected_ranges
            .iter()
            .any(|&(start, end)| lo < end && hi > start)
        {
            return Ok(());
        }
        let sid = (left.last + right.first) / 2;
        let speech_left = left.segment_type == SegmentType::Dialogue;
        let (first, last) = if speech_left {
            (start, sid)
        } else {
            (sid, end)
        };
        let tag = speech_tag(first, last, &quotes, chunk);
        if quotes.get(&first) == Some(&last) || tag.is_some() {
            let cut = if speech_left { sid } else { sid - 1 };
            if !(start..end).contains(&cut) {
                return Ok(());
            }
            fixed[i].last = cut;
            fixed[i + 1].first = cut + 1;
            if let Some(tag) = tag {
                let (index, narration) = if speech_left {
                    (i, right)
                } else {
                    (i + 1, left)
                };
                tags.insert(index, (tag, narration.clone()));
            }
        } else {
            if !(start < sid && sid < end) || ambiguous.iter().any(|&(n, _)| n == sid) {
                return Ok(());
            }
            ambiguous.push((sid, i));
        }
    }
    if fixed.iter().any(|row| row.first > row.last) {
        return Ok(());
    }
    if !ambiguous.is_empty() {
        return Err(ambiguous);
    }
    for (index, (tag, mut narration)) in tags.into_iter().rev() {
        let mut left = fixed[index].clone();
        let mut right = left.clone();
        left.last = tag - 1;
        right.first = tag + 1;
        narration.first = tag;
        narration.last = tag;
        narration.emotion = "neutral".into();
        narration.addressee_kind = ListenerKind::Unknown;
        narration.addressee_id = None;
        fixed.splice(index..=index, [left, narration, right]);
    }
    *rows = fixed;
    Ok(())
}

fn speech_tag(
    first: usize,
    last: usize,
    quotes: &BTreeMap<usize, usize>,
    chunk: &Chunk,
) -> Option<usize> {
    let tag = quotes.get(&first)? + 1;
    if quotes.get(&(tag + 1)) != Some(&last) || quotes.contains_key(&tag) {
        return None;
    }
    let clause = &chunk.sentences.get(tag - 1)?.text;
    let preceding = &chunk.sentences.get(tag - 2)?.text;
    if preceding.contains('\n')
        || clause.contains('\n')
        || !REPORT.is_match(clause)
        || clause.contains(['“', '”', '«', '»', '"', '「', '」', '『', '』'])
    {
        return None;
    }
    Some(tag)
}
