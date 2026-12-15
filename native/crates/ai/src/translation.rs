use crate::{AiError, ChatClient, Consent, Journal, Prompt, Result, Unit};
use reader_script::{analysis::SegmentType, prompt, translation};
use serde_json::{Map, Value, json};
use std::ops::Range;

/// Immutable source text, analysis metadata, and any existing manual translation.
pub struct Passage {
    pub text: String,
    pub metadata: Value,
    pub edited: Option<String>,
}
impl Passage {
    fn source(&self) -> translation::Passage<'_> {
        let segment_type = match self.metadata["type"].as_str() {
            Some("dialogue") => SegmentType::Dialogue,
            Some("inner_thought") => SegmentType::InnerThought,
            _ => SegmentType::Narration,
        };
        translation::Passage {
            text: &self.text,
            segment_type,
        }
    }
}
/// Half-open indices, with the Python source budget and scene-boundary rules.
pub fn plan_batches(spans: &[Passage]) -> Vec<Range<usize>> {
    translation::plan_batches(&spans.iter().map(Passage::source).collect::<Vec<_>>())
}
fn primary(code: &str) -> Option<String> {
    let code = code.trim().to_ascii_lowercase().replace('_', "-");
    let mut subtags = code.split('-');
    let p = subtags.next()?;
    if !(2..=8).contains(&p.len())
        || !p.bytes().all(|b| b.is_ascii_alphabetic())
        || subtags
            .any(|s| s.is_empty() || s.len() > 8 || !s.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return None;
    }
    Some(
        match p {
            "und" | "zxx" | "mul" | "mis" | "na" | "nil" | "xx" | "xxx" | "zz" | "unknown"
            | "none" | "default" | "original" | "other" => return None,
            "vie" => "vi",
            "eng" => "en",
            "cmn" | "zho" | "chi" => "zh",
            "jpn" => "ja",
            "kor" => "ko",
            "fra" | "fre" => "fr",
            "deu" | "ger" => "de",
            "spa" => "es",
            "ita" => "it",
            "por" => "pt",
            "rus" => "ru",
            "hin" => "hi",
            "tha" => "th",
            "ind" => "id",
            _ => p,
        }
        .to_owned(),
    )
}

// Providers may return a known envelope alias. Normalize only these two exact shapes
// before the general JSON-schema validator checks for extra fields and missing keys.
pub(crate) fn normalize(v: &mut Value) {
    let Some(obj) = v.as_object_mut() else {
        return;
    };
    if obj.len() == 2
        && obj.contains_key("translations")
        && obj.get("invalid").and_then(Value::as_bool) == Some(false)
    {
        obj.shift_remove("invalid");
    }
    if let Some(rows) = obj.get_mut("translations").and_then(Value::as_array_mut) {
        for row in rows {
            if let Some(r) = row.as_object_mut()
                && r.len() == 2
                && r.contains_key("id")
                && let Some(t) = r.shift_remove("text")
            {
                r.insert("text_vi".into(), t);
            }
        }
    }
}

pub struct Translation<'a> {
    pub unit: Unit<'a>,
    pub source_language: &'a str,
    pub passages: &'a [Passage],
    pub context: &'a Value,
}
#[derive(Debug, PartialEq)]
pub enum ChapterResult {
    Paused,
    Complete(Vec<String>),
}
impl Translation<'_> {
    fn base_payload(&self) -> Result<Map<String, Value>> {
        let mut base = self
            .context
            .as_object()
            .ok_or(AiError::Input("expected chapter context object"))?
            .clone();
        base.insert("target_language".into(), self.unit.language.into());
        if !self.source_language.is_empty() {
            base.insert("source_language".into(), self.source_language.into());
        }
        if let Some(locale) = prompt::target_locale(self.unit.language)
            .map_err(|_| AiError::Input("invalid target language"))?
        {
            base.insert("target_locale".into(), locale.into());
        }
        base.entry("chapter_context")
            .or_insert_with(|| json!({"source_excerpts":[]}));
        base.entry("registry").or_insert_with(|| json!([]));
        base.entry("protected_boundaries")
            .or_insert_with(|| json!([]));
        let mut rows = Vec::with_capacity(self.passages.len());
        for (i, passage) in self.passages.iter().enumerate() {
            let mut row = passage
                .metadata
                .as_object()
                .ok_or(AiError::Input("expected passage metadata object"))?
                .clone();
            // Direct translation supplies one whole passage per new sentence ID. When
            // supplied, retain the original first ID for protected-boundary mapping.
            row.entry("first").or_insert_with(|| json!(i + 1));
            rows.push(Value::Object(row));
        }
        base.insert("segments".into(), rows.into());
        Ok(base)
    }
    /// Continue a chapter, optionally confirming one (one-based batch, exact attempt).
    /// Check for a pause between paid requests and before publishing the final chapter.
    pub fn run(
        &self,
        journal: &Journal,
        provider: Option<(&ChatClient, &Consent)>,
        retry: Option<(usize, i64)>,
        mut paused: impl FnMut() -> bool,
    ) -> Result<ChapterResult> {
        if paused() {
            return Ok(ChapterResult::Paused);
        }
        let source = primary(self.source_language);
        if self.unit.language == "original"
            || source.is_some() && source == primary(self.unit.language)
        {
            return Ok(ChapterResult::Complete(
                self.passages
                    .iter()
                    .map(|s| s.edited.as_ref().unwrap_or(&s.text).clone())
                    .collect(),
            ));
        }
        let (client, consent) = provider.ok_or(AiError::Consent)?;
        let base = self.base_payload()?;
        let instruction = prompt::batch_instruction(self.unit.language)
            .map_err(|_| AiError::Input("invalid target language"))?;
        let source: Vec<_> = self.passages.iter().map(Passage::source).collect();
        let mut accepted = Vec::with_capacity(source.len());
        for (index, range) in translation::plan_batches(&source).into_iter().enumerate() {
            if paused() {
                return Ok(ChapterResult::Paused);
            }
            let batch = index + 1;
            let payload = translation::batch_payload(&base, &source, range.clone(), &accepted)
                .map_err(|_| AiError::Input("invalid translation batch context"))?;
            let prompt = Prompt {
                kind: prompt::TRANSLATION.into(),
                instruction: instruction.clone(),
                payload: Value::Object(payload),
                schema: prompt::Schema::Translation.json(),
            };
            let name = format!("{}/batch/{batch}", self.unit.name);
            let unit = Unit {
                name: &name,
                ..self.unit
            };
            let approval = retry.filter(|(b, _)| *b == batch).map(|(_, id)| id);
            let mut validated = Vec::new();
            client.complete_validated(journal, unit, consent, &prompt, approval, |v| {
                validated = translation::validate_batch(v, &source[range.clone()])
                    .map_err(|_| AiError::Invalid("translation coverage, content or alignment"))?;
                Ok(())
            })?;
            accepted.extend(
                self.passages[range]
                    .iter()
                    .zip(validated)
                    .map(|(s, text)| s.edited.clone().unwrap_or(text)),
            );
        }
        if paused() {
            Ok(ChapterResult::Paused)
        } else {
            Ok(ChapterResult::Complete(accepted))
        }
    }
}
