//! Checkpointed AI production for one chapter of a disposable native library.
//!
//! Open a [`Pipeline`] on a dedicated journal and call [`Pipeline::run`] on a worker thread.
//! Continue with the same [`ChapterInput`] and [`ChapterKey`]. A new run ID is an intentional
//! rerun. The caller owns the project revision and publishes a [`ChapterOutput`] only if that
//! revision still matches its input snapshot.

pub mod estimate;
mod prescan;
mod production;
mod runs;
pub use runs::StartMode;
pub mod python_checkpoints;

use std::{cell::OnceCell, path::Path, time::Duration};

use reader_ai::{AiError, Attempt, ChatClient, Consent, Journal, Prompt, Unit, Usage, fingerprint};
use reader_script::analysis::{ListenerKind, Pov, SegmentType};
use reader_script::identities::Character;
use reader_script::reconcile::Reconciliation;
use reader_script::{ScriptError, Value};
use rusqlite::Connection;
use serde::Serialize;
use serde_json::json;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, PipelineError>;

#[derive(Debug, Error)]
pub enum PipelineError {
    #[error("invalid chapter input: {0}")]
    Input(&'static str),
    #[error("chapter inputs changed since this run started")]
    Changed,
    #[error("{phase:?} request: {source}")]
    Request { phase: Phase, source: AiError },
    #[error("{phase:?} response: {detail}")]
    InvalidReply { phase: Phase, detail: String },
    #[error("AI journal: {0}")]
    Journal(#[from] AiError),
    #[error("chapter journal: {0}")]
    Storage(#[from] rusqlite::Error),
    #[error(transparent)]
    Script(#[from] ScriptError),
}

/// `book` identifies the book and project edition. `run` identifies an intentional production run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChapterKey {
    pub book: String,
    pub run: String,
    pub chapter: i64,
    pub target_language: String,
}

impl ChapterKey {
    fn unit<'a>(&'a self, name: &'a str) -> Unit<'a> {
        Unit {
            book: &self.book,
            language: &self.target_language,
            run: &self.run,
            chapter: self.chapter,
            name,
        }
    }
}

/// An existing user-protected passage. Offsets are half-open Unicode scalar indices in `source`.
/// Pass `Some("")` to retain a deliberately empty translation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PassageEdit {
    pub start: usize,
    pub end: usize,
    pub speaker_id: Option<String>,
    pub translation: Option<String>,
}

/// Immutable job snapshot. Pass the same fields on Continue. Edits and registry may be unordered.
#[derive(Debug, Clone, Serialize)]
pub struct ChapterInput {
    pub key: ChapterKey,
    pub title: String,
    pub source: String,
    /// BCP 47 language code, or empty when unknown.
    pub source_language: String,
    pub registry: Vec<Character>,
    pub edits: Vec<PassageEdit>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub address_preferences: Vec<reader_script::translation::AddressPreference>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Prescan,
    Analysis,
    Reconciliation,
    /// Batch numbers begin at 1.
    Translation {
        batch: usize,
    },
    /// Final pause point before the completed chapter is returned.
    Publish,
}

impl Phase {
    fn unit_name(self) -> Option<String> {
        Some(match self {
            Self::Prescan => "pipeline/prescan".into(),
            Self::Analysis => "pipeline/analysis".into(),
            Self::Reconciliation => "pipeline/reconciliation".into(),
            Self::Translation { batch } => format!("pipeline/translation/{batch}"),
            Self::Publish => return None,
        })
    }
}

/// A one-use approval. Permission to repair never authorizes a full resend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retry {
    Resend { phase: Phase, attempt: i64 },
    Repair { attempt: i64 },
}

impl Retry {
    fn phase(self) -> Phase {
        match self {
            Self::Resend { phase, .. } => phase,
            Self::Repair { .. } => Phase::Analysis,
        }
    }
    fn attempt(self) -> i64 {
        match self {
            Self::Resend { attempt, .. } | Self::Repair { attempt } => attempt,
        }
    }
}

/// One accepted request and its meter. Cached and reasoning tokens are subsets of input/output.
/// A `None` count means the provider did not report it. `reused` means no request was sent this run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub phase: Phase,
    pub attempt: i64,
    pub usage: Usage,
    pub reused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    /// Half-open Unicode scalar offsets, compatible with Python chapter offsets.
    pub start: usize,
    pub end: usize,
    pub source: String,
    pub speaker_id: String,
    pub segment_type: SegmentType,
    pub emotion: String,
    pub pov: Pov,
    pub addressee_kind: ListenerKind,
    pub addressee_id: Option<String>,
    /// Original readings use the source text here. A manual translation takes precedence.
    pub translation: String,
    pub protected: bool,
    pub needs_review: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterOutput {
    pub passages: Vec<Passage>,
    pub registry: Vec<Character>,
    pub reconciliation: Reconciliation,
    /// Accepted units in pipeline order. Use [`Pipeline::history`] for failed attempts too.
    pub receipts: Vec<Receipt>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunState {
    Complete(ChapterOutput),
    Paused { next: Phase },
}

/// Blocking orchestrator with a standalone SQLite journal. Open one handle per worker thread.
pub struct Pipeline {
    journal: Journal,
    db: Connection,
    production: Option<runs::Production>,
    analysis_only: bool,
}

impl Pipeline {
    /// Open or create a dedicated native journal file in the disposable demo workspace.
    /// Keep this file and its WAL together across restarts.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let journal = Journal::open(path.as_ref())?;
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS pipeline_chapters (
                scope TEXT PRIMARY KEY,
                fingerprint TEXT NOT NULL
             );",
        )?;
        Ok(Self {
            journal,
            db,
            production: None,
            analysis_only: false,
        })
    }

    /// Local attempt history, including interrupted requests and missing token meters.
    pub fn history(&self, key: &ChapterKey, phase: Phase) -> Result<Vec<Attempt>> {
        if phase == Phase::Prescan {
            if [
                key.book.as_str(),
                key.target_language.as_str(),
                key.run.as_str(),
            ]
            .iter()
            .any(|v| v.trim().is_empty())
            {
                return Err(AiError::Input("empty unit identifier").into());
            }
            let attempts = self
                .journal
                .run_history(&key.book, &key.target_language, &key.run)?;
            return Ok(attempts
                .into_iter()
                .filter(|a| {
                    a.chapter == key.chapter
                        && (a.name == "pipeline/prescan" || a.name.starts_with("pipeline/prescan/"))
                })
                .collect());
        }
        match phase.unit_name() {
            Some(name) => Ok(self.journal.history(key.unit(&name))?),
            None => Ok(Vec::new()),
        }
    }

    fn seal_scope(&self, scope: &str, expected: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO pipeline_chapters VALUES (?1, ?2) ON CONFLICT(scope) DO NOTHING",
            [scope, expected],
        )?;
        let saved: String = self.db.query_row(
            "SELECT fingerprint FROM pipeline_chapters WHERE scope=?1",
            [scope],
            |row| row.get(0),
        )?;
        if saved != expected {
            return Err(PipelineError::Changed);
        }
        Ok(())
    }

    fn seal(
        &self,
        input: &ChapterInput,
        edits: &[PassageEdit],
        registry: &[&Character],
    ) -> Result<()> {
        let scope = fingerprint(&[json!(input.key)])?;
        let mut fields = vec![
            json!(1),
            json!(input.title),
            json!(input.source),
            json!(input.source_language),
            json!(registry),
            json!(edits),
        ];
        if !input.address_preferences.is_empty() {
            fields.push(json!(input.address_preferences));
        }
        self.seal_scope(&scope, &fingerprint(&fields)?)
    }

    fn seal_volume(
        &self,
        inputs: &[ChapterInput],
        edits: &[Vec<PassageEdit>],
        registry: &[&Character],
    ) -> Result<()> {
        let first = inputs.first().ok_or(PipelineError::Input("empty volume"))?;
        let scope = fingerprint(&[json!("volume_prescan"), json!(first.key)])?;
        let chapters: Vec<_> = inputs
            .iter()
            .zip(edits)
            .map(|(input, chapter_edits)| {
                let mut fields = vec![
                    json!(input.key.chapter),
                    json!(input.title),
                    json!(input.source),
                    json!(chapter_edits),
                ];
                if !input.address_preferences.is_empty() {
                    fields.push(json!(input.address_preferences));
                }
                Value::Array(fields)
            })
            .collect();
        let expected = fingerprint(&[
            json!(1),
            json!(first.source_language),
            json!(registry),
            Value::Array(chapters),
        ])?;
        self.seal_scope(&scope, &expected)
    }
}

struct Requests<'a> {
    pipeline: &'a Pipeline,
    key: &'a ChapterKey,
    client: &'a ChatClient,
    consent: &'a Consent,
    retry: Option<Retry>,
    approved_unit: Option<(i64, String)>,
    receipts: Vec<Receipt>,
}

impl Requests<'_> {
    fn complete<T>(
        &mut self,
        phase: Phase,
        prompt: &Prompt,
        validate: impl Fn(&Value) -> Result<T>,
    ) -> Result<T> {
        let name = phase.unit_name().expect("request phase has a journal unit");
        self.complete_unit(phase, &name, prompt, validate)
    }

    fn complete_unit<T>(
        &mut self,
        phase: Phase,
        name: &str,
        prompt: &Prompt,
        validate: impl Fn(&Value) -> Result<T>,
    ) -> Result<T> {
        let retry = self.retry.filter(|r| {
            r.phase() == phase
                && self
                    .approved_unit
                    .as_ref()
                    .is_none_or(|(ch, unit)| *ch == self.key.chapter && unit == name)
        });
        let mut validated = OnceCell::new();
        let mut unit = self.key.unit(name);
        let policy = if let Some(p) = &self.pipeline.production
            && let Some(parent) = p.inherited(self.key, phase)?
        {
            unit.run = parent;
            reader_ai::RequestPolicy::ReplayOnly
        } else {
            match retry {
                None if phase == Phase::Prescan => reader_ai::RequestPolicy::ResumePrescan,
                Some(Retry::Repair { attempt }) => reader_ai::RequestPolicy::Repair { attempt },
                _ => reader_ai::RequestPolicy::Send {
                    retry: retry.map(Retry::attempt),
                },
            }
        };
        let complete = |policy, checked: &OnceCell<Result<T>>| {
            self.client.complete_with_policy(
                &self.pipeline.journal,
                unit,
                self.consent,
                prompt,
                policy,
                |raw| {
                    checked
                        .get_or_init(|| validate(raw))
                        .as_ref()
                        .map(|_| ())
                        .map_err(|_| {
                            AiError::Invalid("reply violates the chapter production contract")
                        })
                },
            )
        };
        // Old Studio versions may already be waiting for approval to fix a
        // listener. Run today's full validator before spending that approval.
        let outcome = if phase == Phase::Analysis
            && matches!(
                policy,
                reader_ai::RequestPolicy::Send { retry: None }
                    | reader_ai::RequestPolicy::Repair { .. }
            )
            && let Some(last) = self.pipeline.journal.history(unit)?.pop()
            && last.state == "invalid"
        {
            let recheck = reader_ai::RequestPolicy::RecheckAnalysis { attempt: last.id };
            match complete(recheck, &validated) {
                Err(AiError::NeedsRepair(id)) if retry == Some(Retry::Repair { attempt: id }) => {
                    // The approved patch must be validated independently of the draft.
                    validated.take();
                    complete(policy, &validated)
                }
                other => other,
            }
        } else {
            complete(policy, &validated)
        };
        let result = match outcome {
            Ok(result) => result,
            Err(AiError::Invalid(_)) if matches!(validated.get(), Some(Err(_))) => {
                let detail = validated
                    .into_inner()
                    .and_then(Result::err)
                    .unwrap()
                    .to_string();
                return Err(PipelineError::InvalidReply { phase, detail });
            }
            Err(source) => return Err(PipelineError::Request { phase, source }),
        };
        self.receipts.push(Receipt {
            phase,
            attempt: result.attempt,
            usage: result.usage,
            reused: result.reused,
        });
        validated
            .into_inner()
            .expect("completion must be validated")
    }
}
