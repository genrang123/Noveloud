//! Validate provider replies and saved analysis receipts before publishing spans.

use std::collections::BTreeMap;

use aho_corasick::{AhoCorasick, AhoCorasickKind};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::identities::{self, Gender, IdentityMap, NARRATOR, is_temp};
use crate::segmentation::{Chunk, SourceSentence};
use crate::unicode::trim;
use crate::{ScriptError, Value, nullable, schema_error};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PovType {
    FirstPerson,
    ThirdPerson,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pov {
    pub pov_type: PovType,
    #[serde(deserialize_with = "nullable")]
    pub pov_character_id: Option<String>,
}

impl Pov {
    pub fn validate(&self) -> Result<(), ScriptError> {
        if self.pov_type == PovType::ThirdPerson && self.pov_character_id.is_some() {
            return Err(ScriptError::new(
                "pov",
                "Third-person POV requires a null character ID",
            ));
        }
        if self
            .pov_character_id
            .as_deref()
            .is_some_and(|id| trim(id).is_empty())
        {
            return Err(ScriptError::new("pov", "POV character ID cannot be blank"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentType {
    Narration,
    InnerThought,
    Dialogue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenerKind {
    Unknown,
    Character,
    #[serde(rename = "self")]
    SelfAddress,
    Group,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    pub first: usize,
    pub last: usize,
    #[serde(rename = "type")]
    pub segment_type: SegmentType,
    pub speaker_id: String,
    pub emotion: String,
    pub pov_type: PovType,
    #[serde(deserialize_with = "nullable")]
    pub pov_character_id: Option<String>,
    pub addressee_kind: ListenerKind,
    #[serde(deserialize_with = "nullable")]
    pub addressee_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_vi: Option<String>,
}

impl Segment {
    pub fn pov(&self) -> Pov {
        Pov {
            pov_type: self.pov_type,
            pov_character_id: self.pov_character_id.clone(),
        }
    }

    /// Resolve inclusive sentence IDs to half-open chapter offsets.
    pub fn source_range(&self, chunk: &Chunk) -> Option<(usize, usize)> {
        if self.first > self.last {
            return None;
        }
        Some((
            chunk.sentences.get(self.first.checked_sub(1)?)?.start,
            chunk.sentences.get(self.last.checked_sub(1)?)?.end,
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TempEntity {
    pub temp_id: String,
    pub description: String,
    pub sample_context: String,
    pub gender: Gender,
    pub canonical_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FactKind {
    #[serde(rename = "bối cảnh")]
    Setting,
    #[serde(rename = "diễn biến")]
    Event,
    #[serde(rename = "quan hệ")]
    Relationship,
    #[serde(rename = "xưng hô")]
    Address,
    #[serde(rename = "văn phong")]
    Style,
    #[serde(rename = "nhân vật")]
    Character,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    Stated,
    Inferred,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fact {
    pub sentence: i64,
    pub quote: String,
    pub kind: FactKind,
    pub claim: String,
    pub provenance: Provenance,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Alias {
    pub sentence: i64,
    pub quote: String,
    pub alias: String,
    pub canonical_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseLevel {
    Shorter,
    Longer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pause {
    pub sentence: i64,
    pub after_quote: String,
    pub level: PauseLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Analysis {
    pub pov_type: PovType,
    #[serde(deserialize_with = "nullable")]
    pub pov_character_id: Option<String>,
    pub segments: Vec<Segment>,
    pub temp_entities: Vec<TempEntity>,
    pub facts: Vec<Fact>,
    pub aliases: Vec<Alias>,
    pub pauses: Vec<Pause>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalysisMode {
    Metadata,
    Combined,
}

/// Inputs shared by validation of fresh responses and previously saved results.
pub struct AnalysisContext<'a> {
    pub chunk: &'a Chunk,
    pub source: &'a str,
    pub identities: &'a IdentityMap,
    pub prior_temps: &'a BTreeMap<String, TempEntity>,
    pub chapter_pov: Option<&'a Pov>,
    pub mode: AnalysisMode,
}

impl AnalysisContext<'_> {
    /// Expand request-local IDs, restore defaults and validate source coverage and evidence.
    pub fn validate_wire(&self, raw: &Value) -> Result<Analysis, ScriptError> {
        self.validate(raw, true)
    }

    /// Recheck a persisted result using canonical public IDs and receipt defaults.
    /// Supply a map with the complete registry when checking previously saved results.
    pub fn validate_receipt(&self, raw: &Value) -> Result<Analysis, ScriptError> {
        self.validate(raw, false)
    }

    fn validate(&self, raw: &Value, wire: bool) -> Result<Analysis, ScriptError> {
        let mut normalized = raw.clone();
        let top = normalized
            .as_object_mut()
            .ok_or_else(|| ScriptError::new("schema", "Expected analysis object"))?;
        for key in ["facts", "aliases", "pauses"] {
            top.entry(key).or_insert_with(|| json!([]));
        }
        self.fill_pov(top, wire, "")?;
        let segments = top
            .get_mut("segments")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| ScriptError::new("schema", "Expected segments array"))?;
        for (i, segment) in segments.iter_mut().enumerate() {
            let path = format!("/segments/{i}");
            let row = segment
                .as_object_mut()
                .ok_or_else(|| ScriptError::new("schema", "Expected segment").at(&path))?;
            self.fill_pov(row, wire, &path)?;
            if wire {
                // Extras are valid voice roles, but they cannot identify an individual
                // listener. Keep the speaker and never guess a person's identity.
                match row.get("addressee_kind").and_then(Value::as_str) {
                    Some("character")
                        if matches!(
                            row.get("addressee_id").and_then(Value::as_str),
                            Some("m" | "f" | identities::EXTRA_MALE | identities::EXTRA_FEMALE)
                        ) =>
                    {
                        row.insert("addressee_kind".into(), json!("unknown"));
                        row.insert("addressee_id".into(), Value::Null);
                    }
                    Some("group" | "self" | "unknown") => {
                        row.entry("addressee_id").or_insert(Value::Null);
                    }
                    _ => {}
                }
            }
            let listener_fields = (
                row.contains_key("addressee_kind"),
                row.contains_key("addressee_id"),
            );
            match listener_fields {
                (false, false) => {
                    row.insert("addressee_kind".into(), json!("unknown"));
                    row.insert("addressee_id".into(), Value::Null);
                }
                (true, true) => {}
                _ => {
                    return Err(ScriptError::new(
                        "addressee",
                        "Listener requires both kind and ID",
                    )
                    .at(path));
                }
            }
            if wire {
                row.entry("emotion").or_insert_with(|| json!("neutral"));
                self.expand_field(row, "speaker_id", false, true)
                    .map_err(|error| error.at(format!("{path}/speaker_id")))?;
                if row.get("type").and_then(Value::as_str) == Some("dialogue")
                    && row.get("speaker_id").and_then(Value::as_str) == Some(NARRATOR)
                {
                    return Err(ScriptError::new(
                        "identity",
                        "Dialogue cannot use the system narrator",
                    )
                    .at(format!("{path}/speaker_id")));
                }
                let kind = row.get("addressee_kind").and_then(Value::as_str);
                if kind == Some("group")
                    && matches!(
                        row.get("addressee_id").and_then(Value::as_str),
                        Some("g" | "SYS_CROWD")
                    )
                {
                    row.insert("addressee_id".into(), Value::Null);
                } else {
                    let is_self = kind == Some("self");
                    self.expand_field(row, "addressee_id", true, true)
                        .map_err(|error| error.at(format!("{path}/addressee_id")))?;
                    if is_self && row.get("addressee_id") == row.get("speaker_id") {
                        row.insert("addressee_id".into(), Value::Null);
                    }
                }
            }
            match (self.mode, row.get("text_vi")) {
                (AnalysisMode::Combined, Some(Value::String(_)))
                | (AnalysisMode::Metadata, None) => {}
                _ => {
                    return Err(ScriptError::new(
                        "schema",
                        "Unexpected or missing translation field",
                    )
                    .at(format!("{path}/text_vi")));
                }
            }
        }
        if wire {
            if let Some(aliases) = top.get_mut("aliases").and_then(Value::as_array_mut) {
                for (i, alias) in aliases.iter_mut().enumerate() {
                    if let Some(row) = alias.as_object_mut() {
                        self.expand_field(row, "canonical_id", true, false)
                            .map_err(|error| error.at(format!("/aliases/{i}/canonical_id")))?;
                    }
                }
            }
        } else if let Some(temps) = top.get_mut("temp_entities").and_then(Value::as_array_mut) {
            for temp in temps.iter_mut().filter_map(Value::as_object_mut) {
                temp.entry("gender").or_insert_with(|| json!("unknown"));
                temp.entry("canonical_name").or_insert_with(|| json!(""));
            }
        }
        let mut result: Analysis = serde_json::from_value(normalized).map_err(schema_error)?;
        self.validate_result(&mut result, wire)?;
        Ok(result)
    }

    fn fill_pov(
        &self,
        row: &mut crate::Payload,
        wire: bool,
        path: &str,
    ) -> Result<(), ScriptError> {
        if wire {
            self.expand_field(row, "pov_character_id", true, true)
                .map_err(|error| error.at(format!("{path}/pov_character_id")))?;
        }
        if let Some(pov) = self.chapter_pov {
            let expected_type = json!(pov.pov_type);
            let expected_id = json!(pov.pov_character_id);
            let actual = (row.get("pov_type"), row.get("pov_character_id"));
            if !(wire && actual == (None, None))
                && actual != (Some(&expected_type), Some(&expected_id))
            {
                return Err(ScriptError::new(
                    "pov",
                    "POV is incomplete or conflicts with the chapter POV",
                )
                .at(path));
            }
            row.insert("pov_type".into(), expected_type);
            row.insert("pov_character_id".into(), expected_id);
        }
        Ok(())
    }

    fn expand_field(
        &self,
        row: &mut crate::Payload,
        field: &str,
        character: bool,
        temp: bool,
    ) -> Result<(), ScriptError> {
        if let Some(value) = row.get_mut(field)
            && !value.is_null()
        {
            let id = value
                .as_str()
                .ok_or_else(|| ScriptError::new("identity", "Expected an ID string or null"))?;
            *value = json!(self.identities.expand(id, character, temp)?);
        }
        Ok(())
    }

    fn validate_result(&self, result: &mut Analysis, wire: bool) -> Result<(), ScriptError> {
        if wire {
            for entity in &mut result.temp_entities {
                restore_quote(self.source, &mut entity.sample_context);
                restore_quote(&entity.sample_context, &mut entity.description);
            }
        }
        let mut temps = BTreeMap::new();
        for (index, entity) in result.temp_entities.iter().enumerate() {
            let path = format!("/temp_entities/{index}");
            if !is_temp(&entity.temp_id)
                || temps.insert(entity.temp_id.as_str(), entity).is_some()
                || trim(&entity.description).is_empty()
            {
                return Err(ScriptError::new(
                    "temp_identity",
                    "TEMP requires a unique valid ID and a description",
                )
                .at(path));
            }
            if trim(&entity.sample_context).is_empty()
                || !self.source.contains(&entity.sample_context)
                || !entity.sample_context.contains(&entity.description)
            {
                return Err(ScriptError::new(
                    "evidence",
                    "TEMP sample must quote the source and include the description",
                )
                .at(format!("{path}/sample_context")));
            }
            if !entity.canonical_name.is_empty() && !self.source.contains(&entity.canonical_name) {
                return Err(
                    ScriptError::new("evidence", "TEMP name must occur in the source")
                        .at(format!("{path}/canonical_name")),
                );
            }
            if self
                .prior_temps
                .get(&entity.temp_id)
                .is_some_and(|previous| {
                    previous.description != entity.description
                        || previous.gender.conflicts(entity.gender)
                })
            {
                return Err(ScriptError::new(
                    "temp_identity",
                    "TEMP conflicts with an earlier description or gender",
                )
                .at(path));
            }
        }
        self.check_pov(
            &Pov {
                pov_type: result.pov_type,
                pov_character_id: result.pov_character_id.clone(),
            },
            &temps,
        )?;
        if self.mode == AnalysisMode::Metadata {
            crate::boundaries::repair(&mut result.segments, self.source, self.chunk)?;
        }
        let mut expected = 1;
        for (i, row) in result.segments.iter_mut().enumerate() {
            let path = format!("/segments/{i}");
            if row.first != expected
                || row.last < row.first
                || row.last > self.chunk.sentences.len()
            {
                return Err(ScriptError::new(
                    "coverage",
                    "Segments must cover each source sentence once in order",
                )
                .at(&path));
            }
            if self
                .chunk
                .protected_boundaries
                .iter()
                .any(|&boundary| row.first < boundary && boundary <= row.last)
            {
                return Err(ScriptError::new(
                    "protected_boundary",
                    "Segment crosses a protected boundary",
                )
                .at(&path));
            }
            let pov = row.pov();
            self.check_pov(&pov, &temps)
                .map_err(|error| error.at(format!("{path}/pov_character_id")))?;
            if let Some(fixed) = self.chapter_pov
                && (row.segment_type == SegmentType::Narration
                    || (row.segment_type == SegmentType::InnerThought
                        && fixed.pov_type == PovType::FirstPerson))
            {
                row.speaker_id = fixed.pov_character_id.as_deref().unwrap_or(NARRATOR).into();
            }
            let unresolved_narration = row.pov_type == PovType::FirstPerson
                && row.pov_character_id.is_none()
                && row.segment_type != SegmentType::Dialogue;
            if wire && unresolved_narration {
                row.speaker_id = NARRATOR.into();
            }
            if trim(&row.emotion).is_empty()
                || trim(&row.speaker_id).is_empty()
                || (row.segment_type == SegmentType::Dialogue && row.speaker_id == NARRATOR)
                || !(is_temp(&row.speaker_id)
                    || identities::is_system(&row.speaker_id)
                    || self.identities.roster().contains_key(&row.speaker_id))
            {
                return Err(ScriptError::new(
                    "identity",
                    "Invalid speaker or emotion for this segment",
                )
                .at(format!("{path}/speaker_id")));
            }
            if unresolved_narration {
                row.speaker_id = NARRATOR.into();
            }
            check_temp(&row.speaker_id, &temps, self.prior_temps)
                .map_err(|error| error.at(format!("{path}/speaker_id")))?;
            match (row.addressee_kind, row.addressee_id.as_deref()) {
                (ListenerKind::Character, Some(id)) if !trim(id).is_empty() => {
                    if wire || is_temp(id) || self.identities.roster().contains_key(id) {
                        check_temp(id, &temps, self.prior_temps)
                            .map_err(|error| error.at(format!("{path}/addressee_id")))?;
                    } else {
                        return Err(ScriptError::new("addressee", "Unknown listener ID")
                            .at(format!("{path}/addressee_id")));
                    }
                }
                (ListenerKind::Unknown | ListenerKind::SelfAddress | ListenerKind::Group, None) => {
                }
                _ => {
                    return Err(ScriptError::new(
                        "addressee",
                        "Only a character listener requires an ID",
                    )
                    .at(path));
                }
            }
            if row
                .text_vi
                .as_deref()
                .is_some_and(|text| trim(text).is_empty())
            {
                return Err(
                    ScriptError::new("translation", "Translation cannot be blank")
                        .at(format!("{path}/text_vi")),
                );
            }
            expected = row.last + 1;
        }
        if expected != self.chunk.sentences.len() + 1 {
            return Err(ScriptError::new(
                "coverage",
                "Analysis is missing source sentences",
            ));
        }
        let index = citation_index(self.chunk, result).unwrap_or_default();
        let check_quote = |sentence: &mut i64, quote: &mut String| {
            match index.get(quote.as_str()) {
                Some(CitationHit::Unique(id)) => *sentence = *id,
                Some(CitationHit::Absent) if wire => {
                    if let Some(row) = cited_sentence(self.chunk, *sentence)
                        && let Some(original) = cited_whitespace(&row.text, quote)
                    {
                        *quote = original.to_owned();
                    }
                }
                _ => {}
            }
            let exact = anchor(self.chunk, sentence, quote);
            if wire
                && exact.is_err()
                && let Some(pattern) = whitespace_pattern(quote)
            {
                let cited = self
                    .chunk
                    .sentences
                    .iter()
                    .find(|row| i64::try_from(row.id).ok() == Some(*sentence));
                let matched = if let Some(row) = cited.filter(|row| pattern.is_match(&row.text)) {
                    unique_quote(&pattern, std::iter::once(row.text.as_str()))
                } else {
                    unique_quote(
                        &pattern,
                        self.chunk.sentences.iter().map(|row| row.text.as_str()),
                    )
                };
                if let Some(original) = matched {
                    *quote = original.to_owned();
                    return anchor(self.chunk, sentence, quote);
                }
            }
            exact
        };
        for (i, fact) in result.facts.iter_mut().enumerate() {
            check_quote(&mut fact.sentence, &mut fact.quote)
                .map_err(|error| error.at(format!("/facts/{i}/quote")))?;
            if trim(&fact.claim).is_empty() {
                return Err(ScriptError::new("evidence", "Fact claim cannot be blank")
                    .at(format!("/facts/{i}/claim")));
            }
        }
        let mut owners = identities::LabelOwners::new(
            self.identities.roster(),
            result.aliases.iter().skip(1).map(|row| row.alias.as_str()),
        );
        for (i, alias) in result.aliases.iter_mut().enumerate() {
            let path = format!("/aliases/{i}");
            check_quote(&mut alias.sentence, &mut alias.quote)
                .map_err(|error| error.at(format!("{path}/quote")))?;
            if trim(&alias.alias).is_empty() || !alias.quote.contains(&alias.alias) {
                return Err(ScriptError::new(
                    "evidence",
                    "Alias must appear in the exact source quote",
                )
                .at(path));
            }
            let Some(owner) = self.identities.roster().get(&alias.canonical_id) else {
                return Err(
                    ScriptError::new("alias", "Alias requires a registered character").at(path),
                );
            };
            owners
                .check_alias(&alias.alias, owner)
                .map_err(|error| error.at(path))?;
        }
        for (i, pause) in result.pauses.iter_mut().enumerate() {
            check_quote(&mut pause.sentence, &mut pause.after_quote)
                .map_err(|error| error.at(format!("/pauses/{i}/after_quote")))?;
        }
        Ok(())
    }

    fn check_pov(&self, pov: &Pov, temps: &BTreeMap<&str, &TempEntity>) -> Result<(), ScriptError> {
        pov.validate()?;
        if let Some(ref identity) = pov.pov_character_id {
            if !is_temp(identity) && !self.identities.roster().contains_key(identity) {
                return Err(ScriptError::new(
                    "pov",
                    "POV must refer to a character, TEMP, or null",
                ));
            }
            check_temp(identity, temps, self.prior_temps)?;
        }
        Ok(())
    }
}

fn check_temp(
    id: &str,
    temps: &BTreeMap<&str, &TempEntity>,
    prior: &BTreeMap<String, TempEntity>,
) -> Result<(), ScriptError> {
    if is_temp(id) && !temps.contains_key(id) && !prior.contains_key(id) {
        return Err(ScriptError::new(
            "temp_identity",
            "Referenced TEMP requires a declaration with source evidence",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod citation_tests {
    use super::*;

    fn batch() -> (Chunk, Analysis) {
        let mut source =
            String::from("Bình\u{a0}minh A+B\t[Lan] 雪雪雪 hi\thi\thi [01]\n\nBình minh [02]");
        for id in 3..=16 {
            source.push_str(&format!("\n\nĐèn\u{a0}[{id:02}]"));
        }
        let chunk = crate::segmentation::plan(&source, &[]).unwrap().remove(0);
        assert_eq!(chunk.sentences.len(), 16);
        let pauses: Vec<_> = (1..=16)
            .map(|i| json!({"sentence": 0, "after_quote": format!("[{i:02}]"), "level": "longer"}))
            .collect();
        let reply = serde_json::from_value(json!({
            "pov_type": "third_person", "pov_character_id": null,
            "segments": [{
                "first": 1, "last": 16, "type": "narration", "emotion": "neutral",
                "pov_type": "third_person", "pov_character_id": null, "speaker_id": NARRATOR,
                "addressee_kind": "unknown", "addressee_id": null
            }],
            "facts": [{"sentence": 1, "quote": "Bình minh", "kind": "bối cảnh",
                       "claim": "Morning", "provenance": "stated"}],
            "aliases": [{"sentence": -1, "quote": "A+B\t[Lan]", "alias": "Lan",
                         "canonical_id": "char_lan"}],
            "temp_entities": [], "pauses": pauses
        }))
        .unwrap();
        (chunk, reply)
    }

    fn validate(chunk: &Chunk, reply: &Analysis, wire: bool) -> Result<Analysis, ScriptError> {
        let source: String = chunk
            .sentences
            .iter()
            .map(|row| row.text.as_str())
            .collect();
        let identities = IdentityMap::new([identities::Character {
            id: "char_lan".into(),
            canonical_name: "Lan".into(),
            aliases: Vec::new(),
            gender: "female".into(),
            traits: String::new(),
        }])
        .unwrap();
        AnalysisContext {
            chunk,
            source: &source,
            identities: &identities,
            prior_temps: &BTreeMap::new(),
            chapter_pov: None,
            mode: AnalysisMode::Metadata,
        }
        .validate(&serde_json::to_value(reply).unwrap(), wire)
    }

    #[test]
    fn batch_recovers_nested_and_duplicate_quotes_with_exact_priority() {
        let (chunk, mut reply) = batch();
        reply.pauses[0].after_quote = "[Lan]".into();
        reply.pauses[1].after_quote = "[Lan]".into();
        reply.pauses[2].sentence = 2;
        reply.pauses[2].after_quote = "Bình".into();
        let index = citation_index(&chunk, &reply).unwrap();
        assert!(matches!(index["[Lan]"], CitationHit::Unique(1)));
        assert!(matches!(index["A+B\t[Lan]"], CitationHit::Unique(1)));
        for wire in [true, false] {
            let checked = validate(&chunk, &reply, wire).unwrap();
            assert_eq!(checked.facts[0].sentence, 2);
            assert_eq!(checked.aliases[0].sentence, 1);
            assert_eq!(checked.pauses[0].sentence, 1);
            assert_eq!(checked.pauses[1].sentence, 1);
            assert_eq!(checked.pauses[2].sentence, 2);
            assert_eq!(checked.pauses[15].sentence, 16);
            assert!(citation_index(&chunk, &checked).is_none());
        }
    }

    #[test]
    fn batch_restores_cited_and_global_whitespace_only_on_wire() {
        let (chunk, mut reply) = batch();
        reply.pauses[0].sentence = 1;
        reply.pauses[0].after_quote = "  A+B  [Lan] ".into();
        reply.pauses[1].sentence = i64::MAX;
        reply.pauses[1].after_quote = "Đèn [03]".into();
        let checked = validate(&chunk, &reply, true).unwrap();
        assert_eq!(checked.pauses[0].after_quote, "A+B\t[Lan]");
        assert_eq!(checked.pauses[1].sentence, 3);
        assert_eq!(checked.pauses[1].after_quote, "Đèn\u{a0}[03]");
        let error = validate(&chunk, &reply, false).unwrap_err();
        assert_eq!(error.path.as_deref(), Some("/pauses/0/after_quote"));
    }

    #[test]
    fn batch_preserves_overlap_errors_and_validation_order() {
        let (chunk, mut reply) = batch();
        reply.facts[0].claim.clear();
        reply.pauses[0].after_quote = "雪雪".into();
        let index = citation_index(&chunk, &reply).unwrap();
        assert!(matches!(index["雪雪"], CitationHit::Ambiguous));
        let error = validate(&chunk, &reply, true).unwrap_err();
        assert_eq!(error.path.as_deref(), Some("/facts/0/claim"));
        reply.facts[0].claim = "Morning".into();
        let error = validate(&chunk, &reply, true).unwrap_err();
        assert_eq!(error.path.as_deref(), Some("/pauses/0/after_quote"));
        assert_eq!(
            error.message,
            "Source quote repeats within the cited sentence"
        );
        reply.pauses[0].sentence = 1;
        reply.pauses[0].after_quote = "hi hi".into();
        let error = validate(&chunk, &reply, true).unwrap_err();
        assert_eq!(error.message, "Source quote does not match its sentence");
        reply.pauses[0].sentence = 0;
        reply.pauses[0].after_quote = "Bình".into();
        let error = validate(&chunk, &reply, false).unwrap_err();
        assert_eq!(error.message, "Source quote does not match its sentence");
    }

    #[test]
    fn batch_falls_back_for_irregular_ids_or_excess_work() {
        let (mut chunk, mut reply) = batch();
        chunk.sentences[15].id = 99;
        assert!(citation_index(&chunk, &reply).is_none());
        let checked = validate(&chunk, &reply, false).unwrap();
        assert_eq!(checked.pauses[15].sentence, 99);
        chunk.sentences[15].id = 16;
        chunk.sentences[15].text = "X".repeat(600);
        reply.pauses[0].after_quote = "X".into();
        assert!(citation_index(&chunk, &reply).is_none());
        reply.pauses[0].after_quote = "X".repeat(65_537);
        assert!(citation_index(&chunk, &reply).is_none());
        reply.pauses[0].after_quote = "[01]".into();
        reply.pauses.resize(1025, reply.pauses[0].clone());
        assert!(citation_index(&chunk, &reply).is_none());
    }
}

fn cited_sentence(chunk: &Chunk, id: i64) -> Option<&SourceSentence> {
    let index = usize::try_from(id).ok()?.checked_sub(1)?;
    chunk.sentences.get(index)
}

enum CitationHit {
    Absent,
    Unique(i64),
    Ambiguous,
}

/// Batch only the expensive global searches. Keep validation and diagnostics in reply order.
fn citation_index(chunk: &Chunk, result: &Analysis) -> Option<BTreeMap<String, CitationHit>> {
    const MIN_PATTERNS: usize = 8;
    let count = result.facts.len() + result.aliases.len() + result.pauses.len();
    if chunk.sentences.len() < 16 || !(MIN_PATTERNS..=1024).contains(&count) {
        return None;
    }
    let facts = result.facts.iter().map(|f| (f.sentence, &f.quote));
    let aliases = result.aliases.iter().map(|a| (a.sentence, &a.quote));
    let pauses = result.pauses.iter().map(|p| (p.sentence, &p.after_quote));
    let mut index = BTreeMap::new();
    let mut bytes_left: usize = 64 * 1024;
    for (id, quote) in facts.chain(aliases).chain(pauses) {
        bytes_left = bytes_left.checked_sub(quote.len())?;
        if cited_sentence(chunk, id).is_some_and(|row| row.text.contains(quote.as_str())) {
            continue;
        }
        if trim(quote).is_empty() {
            return None;
        }
        index.insert(quote.clone(), CitationHit::Absent);
    }
    if index.len() < MIN_PATTERNS {
        return None;
    }
    let matcher = AhoCorasick::builder()
        .kind(Some(AhoCorasickKind::ContiguousNFA))
        .build(index.keys().map(String::as_bytes))
        .ok()?;
    // BTreeMap values have the same order as the patterns passed to the matcher.
    let mut remaining = index.len() * 32;
    let mut hits: Vec<_> = index.values_mut().collect();
    for (i, row) in chunk.sentences.iter().enumerate() {
        if row.id != i + 1 {
            return None;
        }
        for matched in matcher.find_overlapping_iter(&row.text) {
            remaining = remaining.checked_sub(1)?;
            let hit = &mut *hits[matched.pattern().as_usize()];
            *hit = match hit {
                CitationHit::Absent => CitationHit::Unique(i64::try_from(row.id).ok()?),
                _ => CitationHit::Ambiguous,
            };
        }
    }
    Some(index)
}

/// A unique first literal rules out a second match, including overlapping starts.
/// Defer repeated starts and long patterns to the existing whitespace regex.
fn cited_whitespace<'a>(text: &'a str, quote: &str) -> Option<&'a str> {
    if quote.len() > 256 {
        return None;
    }
    let mut words = quote.split_whitespace();
    let first = words.next()?;
    let start = text.find(first)?;
    if text[start + first.chars().next()?.len_utf8()..].contains(first) {
        return None;
    }
    let mut tail = &text[start + first.len()..];
    for word in words {
        let stripped = tail.trim_start();
        if stripped.len() == tail.len() {
            return None;
        }
        tail = stripped.strip_prefix(word)?;
    }
    Some(&text[start..text.len() - tail.len()])
}

/// Only whitespace can vary. Escape every other character, including punctuation.
fn whitespace_pattern(quote: &str) -> Option<regex::Regex> {
    let parts = quote
        .split_whitespace()
        .map(regex::escape)
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return None;
    }
    regex::Regex::new(&parts.join(r"\s+")).ok()
}

/// Keep the actual source slice, including its original spacing and Unicode offsets.
fn unique_quote<'a>(
    pattern: &regex::Regex,
    texts: impl Iterator<Item = &'a str>,
) -> Option<&'a str> {
    let mut found = None;
    for text in texts {
        if let Some(hit) = pattern.find(text) {
            // Check overlaps as well, e.g. "ha ha" in "ha ha ha".
            let next = hit.start() + hit.as_str().chars().next()?.len_utf8();
            if found.is_some() || pattern.is_match(&text[next..]) {
                return None;
            }
            found = Some(hit.as_str());
        }
    }
    found
}

/// Match the same literal runs as `whitespace_pattern`, keeping the source bytes.
fn unique_short_quote<'a>(source: &'a str, quote: &str) -> Option<&'a str> {
    let mut parts = quote.split_whitespace();
    let first = parts.next()?;
    // Search by one character so overlapping starts count, even within the first run.
    let mut hits = source
        .match_indices(first.chars().next()?)
        .filter_map(|(start, _)| {
            let mut tail = source[start..].strip_prefix(first)?;
            for part in parts.clone() {
                tail = tail
                    .strip_prefix(char::is_whitespace)?
                    .trim_start()
                    .strip_prefix(part)?;
            }
            Some(&source[start..source.len() - tail.len()])
        });
    let hit = hits.next()?;
    hits.next().is_none().then_some(hit)
}

/// Preserve exact replies. Leave unmatched and ambiguous values for the strict validator.
pub(crate) fn restore_quote(source: &str, quote: &mut String) {
    if source.contains(quote.as_str()) {
        return;
    }
    // Avoid compiling a regex for short TEMP descriptions. Bound repeated prefix checks
    // and retain the regex search for chapter-sized samples and long evidence quotes.
    let original = if source.len() <= 1024 && quote.len() <= 128 {
        unique_short_quote(source, quote)
    } else {
        whitespace_pattern(quote)
            .and_then(|pattern| unique_quote(&pattern, std::iter::once(source)))
    };
    if let Some(original) = original {
        *quote = original.to_owned();
    }
}

/// Find an unambiguous source quote and correct an incorrect sentence number when possible.
pub fn anchor(
    chunk: &Chunk,
    sentence_id: &mut i64,
    quote: &str,
) -> Result<(usize, usize), ScriptError> {
    if trim(quote).is_empty() {
        return Err(ScriptError::new("evidence", "Source quote cannot be blank"));
    }
    let mut sentence = cited_sentence(chunk, *sentence_id).filter(|row| row.text.contains(quote));
    if sentence.is_none() {
        let mut found = chunk
            .sentences
            .iter()
            .flat_map(|row| row.text.match_indices(quote).map(move |_| row));
        if let Some(unique) = found.next()
            && found.next().is_none()
        {
            *sentence_id = i64::try_from(unique.id).map_err(|_| {
                ScriptError::new("evidence", "Sentence ID exceeds the supported range")
            })?;
            sentence = Some(unique);
        }
    }
    let sentence = sentence
        .ok_or_else(|| ScriptError::new("evidence", "Source quote does not match its sentence"))?;
    let byte = sentence.text.find(quote).expect("matching source quote");
    let after_first_char = byte + quote.chars().next().expect("nonempty quote").len_utf8();
    if sentence.text[after_first_char..].contains(quote) {
        return Err(ScriptError::new(
            "evidence",
            "Source quote repeats within the cited sentence",
        ));
    }
    let start = sentence.start + sentence.text[..byte].chars().count();
    Ok((start, start + quote.chars().count()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_only_unique_whitespace_variants() {
        for (source, quote, expected) in [
            ("a\tb / a b", "a b", "a b"),
            ("ha\tha\nha", "ha ha", "ha ha"),
            ("雪雪雪", " 雪雪 ", " 雪雪 "),
            ("雪雪雪\t山", "雪雪 山", "雪雪\t山"),
            (
                "🪻x[a+]\u{a0}\r\nđèn.y",
                " [a+] đèn. ",
                "[a+]\u{a0}\r\nđèn.",
            ),
            ("a\u{200b}b", "a b", "a b"),
            ("ab", "a b", "a b"),
            ("x", " \t ", " \t "),
        ] {
            let mut actual = quote.to_owned();
            restore_quote(source, &mut actual);
            assert_eq!(actual, expected, "{source:?} / {quote:?}");
        }
    }

    #[test]
    fn short_quotes_agree_with_regex_for_all_small_inputs() {
        fn inputs(depth: usize) -> Vec<String> {
            let mut strings = vec![String::new()];
            if depth > 0 {
                for prefix in inputs(depth - 1) {
                    for c in ['a', '雪', '\t'] {
                        strings.push(format!("{prefix}{c}"));
                    }
                }
            }
            strings
        }

        let sources = inputs(6);
        for quote in inputs(4) {
            let quote = quote.replace('\t', " ");
            let pattern = whitespace_pattern(&quote);
            for source in &sources {
                let expected = pattern
                    .as_ref()
                    .and_then(|re| unique_quote(re, std::iter::once(source.as_str())));
                assert_eq!(
                    unique_short_quote(source, &quote),
                    expected,
                    "{source:?} / {quote:?}"
                );
            }
        }
    }

    #[test]
    fn restores_quotes_beyond_the_short_search_limits() {
        for (prefix, run) in [
            ("x".repeat(1024), "a".into()),
            (String::new(), "a".repeat(128)),
        ] {
            let mut quote = format!("{run} b");
            restore_quote(&format!("{prefix}{run}\tb"), &mut quote);
            assert_eq!(quote, format!("{run}\tb"));
        }
    }
}
