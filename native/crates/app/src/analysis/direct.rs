//! Durable, queue-backed direct EPUB translation (Noveloud 40: Q7, Q16–Q18, Q36–Q40, Q44–Q45, Q48, Q50).
//!
//! A translated edition is bound to its source EPUB SHA-256 and target language,
//! never to transient UI selection. Queued translation jobs store a secret-free
//! configuration snapshot (`TranslationPlan`), checkpoint every completed chapter
//! in both `queue.sqlite3` and `editions.sqlite3`, auto-save the complete edition
//! before EPUB export, and never auto-resend an interrupted request found on disk.

use super::*;
use crate::{
    production::{self, file_stem},
    queue::{
        AiStepDecision, AiStepInput, AiStepOutcome, AiUncertainDecision, AttentionKind,
        CheckpointInput, CheckpointRecord, CheckpointState, DB_FILE as QUEUE_DB_FILE, JobFailure,
        JobLane, JobRecord, JobState, NewJob, ProgressUpdate, Queue,
    },
    studio::LANGUAGES,
};
use anyhow::bail;
use reader_ai::{AiError, AttemptMetadata, Journal, Unit, direct::*};
use reader_importer::translated_epub::{
    ChapterTranslation, Document, ExportMode, ExportRequest, UnitKind, UnitTranslation,
};
use rusqlite::{OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashSet},
    sync::atomic::Ordering,
    time::Duration,
};

mod storage;
#[cfg(test)]
pub(crate) mod tests;

pub(crate) const JOB_KIND: &str = "translation";
pub(crate) const PLAN_VERSION: u32 = 1;
pub(crate) const PHASE_TRANSLATE: &str = "translate";
pub(crate) const PHASE_SAVE_EDITION: &str = "save_edition";
pub(crate) const PHASE_EXPORT_EPUB: &str = "export_epub";

const MAX_GLOSSARY_ENTRIES: usize = 512;
const MAX_TERM_BYTES: usize = 512;
const MAX_CUSTOM_PROMPT_BYTES: usize = 8 * 1024;
const MAX_MODEL_BYTES: usize = 256;
const MAX_PASSAGE_BYTES: usize = 1_048_576;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Edition {
    pub source: PathBuf,
    pub hash: String,
    pub title: String,
    pub author: Option<String>,
    pub target: String,
    pub chapters: Vec<Chapter>,
    pub context: TranslationContext,
    pub tokens: Option<u64>,
    pub output: Option<PathBuf>,
    pub rebuild: bool,
    #[serde(default)]
    pub rebuild_approved: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Chapter {
    pub index: usize,
    pub title: String,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Line {
    pub source: String,
    pub item: TranslatedItem,
    #[serde(default)]
    pub edited: bool,
}

impl Edition {
    pub fn key(&self) -> String {
        format!("{}-{}", self.hash, self.target)
    }

    pub fn save(&self, root: &Path) -> Result<()> {
        storage::save_edition(root, self)
    }

    pub fn load(root: &Path, hash: &str, target: &str) -> Result<Option<Self>> {
        storage::load_edition(root, hash, target)
    }

    pub fn is_valid_for_source(&self, hash: &str) -> bool {
        self.hash == hash
            && self.source.is_file()
            && !self.chapters.is_empty()
            && self.chapters.iter().all(|c| !c.lines.is_empty())
    }

    pub fn locked_glossary(&self) -> Vec<GlossaryEntry> {
        self.context
            .glossary
            .iter()
            .filter(|g| g.locked)
            .cloned()
            .collect()
    }

    pub fn can_narrate_without_rebuild_review(&self) -> bool {
        !self.rebuild || self.rebuild_approved || self.output.is_some()
    }

    /// Export this edition to a new non-overwriting EPUB under `base` without mutating
    /// `self.output` (used for both public export and private audio staging copies).
    pub fn export_to(&self, base: &Path, rebuild: bool) -> Result<PathBuf> {
        ensure!(base.is_absolute(), "Choose an output directory");
        let doc = open_regular_epub(&self.source)?;
        ensure!(doc.source_sha256() == self.hash, "Source changed");
        ensure!(
            (!self.rebuild && !doc.needs_rebuild()) || rebuild,
            "Review EPUB layout before rebuilding"
        );
        let mut chapters = Vec::with_capacity(self.chapters.len());
        for ch in &self.chapters {
            let mut edits = Vec::with_capacity(ch.lines.len());
            for line in &ch.lines {
                let it = &line.item;
                edits.push(match it.action {
                    UnitAction::Translate => {
                        let id = it.source_ids.first().unwrap_or(&it.id).clone();
                        ensure!(
                            it.source_ids.len() <= 1,
                            "Invalid translated unit cardinality"
                        );
                        UnitTranslation::translate(id, it.text.clone())
                    }
                    UnitAction::Merge => UnitTranslation::merge(
                        it.source_ids.clone(),
                        it.text.clone(),
                        it.reason.clone(),
                    ),
                    UnitAction::Omit => UnitTranslation::omit(
                        it.source_ids.clone(),
                        it.reason.clone().context("Missing reason")?,
                    ),
                });
            }
            chapters.push(ChapterTranslation::new(ch.index, edits));
        }
        let mut req = ExportRequest::new(chapters);
        req.target_language = Some(self.target.clone());
        req.author = self.author.clone();
        req.title = Some(self.title.clone());
        if rebuild {
            req.mode = ExportMode::RebuildStandard;
        }
        let folder = production::output_folder(base, &self.title)?;
        let dest = production::next_path(
            &folder,
            &format!(
                "{} - {}",
                file_stem(&self.title),
                self.target.to_uppercase()
            ),
            "epub",
            &[],
        )?;
        doc.export(&dest, &req)?;
        Ok(dest)
    }

    /// Export this edition publicly and record the published output path.
    pub fn export(&mut self, base: &Path, rebuild: bool) -> Result<PathBuf> {
        let dest = self.export_to(base, rebuild)?;
        self.output = Some(dest.clone());
        if rebuild {
            self.rebuild_approved = true;
        }
        Ok(dest)
    }

    /// Update one translated passage with strict text validation and mark it as manually edited.
    pub fn set_text(&mut self, chapter: usize, index: usize, value: String) -> Result<()> {
        let line = self
            .chapters
            .get_mut(chapter)
            .and_then(|c| c.lines.get_mut(index))
            .context("Missing passage")?;
        validate_passage_text(&value)?;
        if line.item.action == UnitAction::Omit {
            if line.item.source_ids.len() > 1 {
                line.item.action = UnitAction::Merge;
                if line
                    .item
                    .reason
                    .as_deref()
                    .is_none_or(|r| r.trim().is_empty())
                {
                    line.item.reason = Some("Manual edit".into());
                }
            } else {
                line.item.action = UnitAction::Translate;
                line.item.reason = None;
            }
        }
        line.item.text = value;
        line.edited = true;
        self.output = None;
        Ok(())
    }
}

pub(crate) fn preset(i: i32, prompt: &str) -> StyleOptions {
    use TranslationStyle::*;
    let mut style = StyleOptions::preset(
        [
            Auto,
            Modern,
            XianxiaXuanhuan,
            WuxiaHistorical,
            LightNovel,
            WesternLiterature,
            Literal,
            Custom,
        ]
        .get(i as usize)
        .copied()
        .unwrap_or_default(),
    );
    if !prompt.trim().is_empty() {
        style = style.with_custom_prompt(prompt.trim());
    }
    style
}

pub(crate) fn style_preset_index(style: TranslationStyle) -> i32 {
    match style {
        TranslationStyle::Auto => 0,
        TranslationStyle::Modern => 1,
        TranslationStyle::XianxiaXuanhuan => 2,
        TranslationStyle::WuxiaHistorical => 3,
        TranslationStyle::LightNovel => 4,
        TranslationStyle::WesternLiterature => 5,
        TranslationStyle::Literal => 6,
        TranslationStyle::Custom => 7,
    }
}

impl Prepared {
    pub(crate) fn direct_key(&self) -> &str {
        &self.key
    }

    pub(crate) fn direct_source(&self) -> Result<&Path> {
        ensure!(self.volumes.len() == 1, "Select one EPUB");
        Ok(&self.volumes[0].source)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RetryNeeded(pub usize, pub RetryPart);

impl std::fmt::Display for RetryNeeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Chapter {} · request #{}", self.0 + 1, self.1.attempt)
    }
}

impl std::error::Error for RetryNeeded {}

/// Secret-free snapshot of the API connection routed for this translation job.
/// Never stores an API key or Authorization header; keys are loaded at runtime
/// from Windows Credential Manager using `endpoint` when `use_saved_key` is true.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProviderSnapshot {
    pub endpoint: String,
    pub model: String,
    pub streaming: bool,
    pub schema: bool,
    pub use_saved_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_name: Option<String>,
}

impl ProviderSnapshot {
    pub fn from_options(opts: &Options, connection_name: Option<String>) -> Result<Self> {
        let snapshot = Self {
            endpoint: opts.endpoint.trim().to_owned(),
            model: opts.model.trim().to_owned(),
            streaming: opts.streaming,
            schema: opts.schema,
            use_saved_key: opts.credential,
            connection_name: connection_name
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
        };
        snapshot.validate()?;
        Ok(snapshot)
    }

    pub fn validate(&self) -> Result<()> {
        Endpoint::parse(&self.endpoint)?;
        ensure!(
            !self.model.trim().is_empty()
                && self.model.len() <= MAX_MODEL_BYTES
                && !self.model.chars().any(char::is_control),
            "Invalid model ID"
        );
        if let Some(name) = &self.connection_name {
            ensure!(
                name.len() <= 200 && !name.chars().any(char::is_control),
                "Invalid connection name"
            );
        }
        Ok(())
    }

    pub fn to_options(&self, source_language: &'static str, target: &'static str) -> Options {
        Options {
            endpoint: self.endpoint.clone(),
            model: self.model.clone(),
            target,
            source_language,
            credential: self.use_saved_key,
            streaming: self.streaming,
            analysis_only: false,
            parallel: false,
            send_address: false,
            schema: self.schema,
        }
    }
}

/// Exact journal retry authorization captured for one chapter part attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PendingRetry {
    pub chapter_index: usize,
    pub part: usize,
    pub attempt: i64,
}

impl From<RetryNeeded> for PendingRetry {
    fn from(value: RetryNeeded) -> Self {
        Self {
            chapter_index: value.0,
            part: value.1.part,
            attempt: value.1.attempt,
        }
    }
}

impl From<PendingRetry> for RetryNeeded {
    fn from(value: PendingRetry) -> Self {
        Self(
            value.chapter_index,
            RetryPart {
                part: value.part,
                attempt: value.attempt,
            },
        )
    }
}

/// Durable, secret-free job payload persisted in `queue_jobs.payload_json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TranslationPlan {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<crate::series::Link>,
    pub version: u32,
    pub run_id: String,
    pub project: PathBuf,
    pub source_hash: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub source_language: String,
    pub target_language: String,
    pub provider: ProviderSnapshot,
    pub style: StyleOptions,
    #[serde(default)]
    pub glossary: Vec<GlossaryEntry>,
    #[serde(default)]
    pub export_epub: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<PathBuf>,
    #[serde(default)]
    pub auto_audio: bool,
    #[serde(default)]
    pub multi_voice: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_choice: Option<(String, String, i32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_settings: Option<serde_json::Value>,
    /// Source chapter indexes selected in the translation window. Missing keeps
    /// legacy jobs compatible and means all readable chapters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_chapters: Option<Vec<usize>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<PendingRetry>,
}

/// Transient UI capture used to import/dedupe the source EPUB and build a durable `TranslationPlan`.
pub(crate) struct TranslationSpec {
    pub input: std::sync::Arc<Prepared>,
    pub options: Options,
    pub connection_name: Option<String>,
    pub style: StyleOptions,
    pub glossary: Vec<GlossaryEntry>,
    pub export_epub: bool,
    pub output_dir: Option<PathBuf>,
    pub auto_audio: bool,
    pub multi_voice: bool,
    pub retry: Option<PendingRetry>,
}

/// Structured, secret-free metadata stored in `queue_checkpoints.detail_json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ChapterStepDetail {
    pub chapter_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_kind: Option<AttentionKind>,
    #[serde(default)]
    pub total_parts: usize,
}

impl ChapterStepDetail {
    pub fn retry_needed(&self) -> Option<RetryNeeded> {
        Some(RetryNeeded(
            self.chapter_index,
            RetryPart {
                part: self.part?,
                attempt: self.attempt?,
            },
        ))
    }
}

/// Recovered pending retry metadata reconstructed from `queue.sqlite3` (and `Journal` if needed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecoveredRetry {
    pub job_id: i64,
    pub job_generation: i64,
    pub retry: RetryNeeded,
    pub uncertain: bool,
    pub attention_kind: Option<AttentionKind>,
    pub source_language: String,
    pub style: StyleOptions,
    pub export_epub: bool,
    pub auto_audio: bool,
    pub multi_voice: bool,
    pub glossary: Vec<GlossaryEntry>,
    pub run_id: String,
}

impl TranslationPlan {
    /// Compute the deterministic AI run identifier for a translation configuration snapshot.
    /// Changing model, endpoint, style, or locked glossary yields a distinct run ID so
    /// `Journal` never hits `AiError::Changed`, while identical config safely reuses receipts.
    pub fn compute_run_id(
        source_hash: &str,
        source_language: &str,
        target_language: &str,
        provider: &ProviderSnapshot,
        style: &StyleOptions,
        glossary: &[GlossaryEntry],
    ) -> Result<String> {
        let mut locked: Vec<(&str, &str, TermKind)> = glossary
            .iter()
            .filter(|g| g.locked)
            .map(|g| (g.source.trim(), g.target.trim(), g.kind))
            .collect();
        locked.sort();
        let bytes = serde_json::to_vec(&(
            PLAN_VERSION,
            source_hash,
            source_language,
            target_language,
            &provider.endpoint,
            &provider.model,
            provider.streaming,
            provider.schema,
            style,
            locked,
        ))?;
        let digest = format!("{:x}", Sha256::digest(bytes));
        Ok(format!("direct-{}", &digest[..16]))
    }

    fn selection_key(&self) -> String {
        let selected = self.selected_chapters.as_deref().unwrap_or_default();
        if let Some(l) = &self.series {
            return format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&(l, selected)).unwrap())
            )[..16]
                .to_owned();
        }
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(selected).unwrap_or_default())
        )[..16]
            .to_owned()
    }

    pub fn dedupe_key(&self) -> String {
        format!(
            "translation:{}:{}:{}:{}",
            self.source_hash,
            self.target_language,
            self.run_id,
            self.selection_key()
        )
    }

    pub fn checkpoint_key(&self) -> String {
        format!(
            "{}-{}-{}-{}",
            self.source_hash,
            self.target_language,
            self.run_id,
            self.selection_key()
        )
    }

    /// Validate all inputs, persist the source EPUB into `<workspace>/Books` (reusing a verified
    /// identical copy when present), and capture a durable secret-free `TranslationPlan`.
    pub fn prepare(spec: &TranslationSpec, ctx: &ContextJob) -> Result<(Self, u32)> {
        ctx.control.checkpoint()?;
        let source_lang = resolve_language(spec.options.source_language)?;
        let target_lang = resolve_language(spec.options.target)?;
        ensure!(source_lang != target_lang, "Choose a different language");

        let provider = ProviderSnapshot::from_options(&spec.options, spec.connection_name.clone())?;
        validate_style(&spec.style)?;
        validate_glossary(&spec.glossary)?;

        if spec.export_epub {
            let dir = spec
                .output_dir
                .as_deref()
                .context("Choose an output directory")?;
            validate_output_dir(&ctx.workspace, dir)?;
        }

        let staged_path = spec.input.direct_source()?;
        let doc = validate_source_epub(staged_path)?;
        let hash = doc.source_sha256().to_owned();
        ensure!(hash == spec.input.direct_key(), "Source mismatch");
        let translatable_count = u32::try_from(
            doc.chapters()
                .iter()
                .filter(|c| !c.units.is_empty())
                .count(),
        )
        .unwrap_or(u32::MAX);

        let library = ctx.workspace.join("Books");
        let existing = if library.exists() {
            reader_storage::projects::duplicate(&library, staged_path)?
                .filter(|p| verified_original_epub(p, &hash))
        } else {
            None
        };
        let project = match existing {
            Some(p) => p,
            None => crate::local::import(
                &ctx.workspace,
                staged_path,
                source_lang,
                source_lang,
                &reader_importer::ImportControl {
                    ocr_pdf: false,
                    checkpoint: &|_, _| ctx.control.checkpoint(),
                },
            )?,
        };
        ensure!(
            verified_original_epub(&project, &hash),
            "Saved EPUB does not match source"
        );

        let title = doc
            .metadata()
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "Noveloud".into());
        let author = doc
            .metadata()
            .author
            .clone()
            .filter(|a| !a.trim().is_empty());
        let run_id = Self::compute_run_id(
            &hash,
            source_lang,
            target_lang,
            &provider,
            &spec.style,
            &spec.glossary,
        )?;

        let plan = Self {
            version: PLAN_VERSION,
            series: crate::series::linked(&ctx.workspace, &hash, Some(&project))?,
            run_id,
            project,
            source_hash: hash,
            title,
            author,
            source_language: source_lang.into(),
            target_language: target_lang.into(),
            provider,
            style: spec.style.clone(),
            glossary: spec.glossary.clone(),
            export_epub: spec.export_epub,
            output_dir: if spec.export_epub {
                spec.output_dir.clone()
            } else {
                None
            },
            auto_audio: spec.auto_audio,
            multi_voice: spec.multi_voice,
            audio_choice: None,
            audio_settings: None,
            selected_chapters: None,
            retry: spec.retry,
        };
        plan.validate(&ctx.workspace)?;
        Ok((plan, translatable_count))
    }

    /// Build a `NewJob` for `queue.sqlite3` (`JobLane::Ai`, `kind = "translation"`).
    pub fn to_job(&self, total_chapters: u32) -> Result<NewJob> {
        self.provider.validate()?;
        let payload_json = serde_json::to_string(self)?;
        let mut job = NewJob::new(JOB_KIND, JobLane::Ai, &self.title, payload_json);
        job.project_id = self.project.display().to_string();
        job.edition_id = self.target_language.clone();
        job.subtitle = format!(
            "{} -> {} · {}",
            self.source_language.to_uppercase(),
            self.target_language.to_uppercase(),
            self.provider.model
        );
        job.dedupe_key = Some(self.dedupe_key());
        job.total_units = total_chapters;
        Ok(job)
    }

    pub fn enqueue(&self, queue: &Queue, total_chapters: u32) -> Result<JobRecord> {
        queue.enqueue(self.to_job(total_chapters)?)
    }

    /// Strictly validate every field of a deserialized `TranslationPlan` before execution.
    pub fn validate(&self, workspace: &Path) -> Result<Document> {
        ensure!(
            self.version == PLAN_VERSION,
            "Unsupported translation plan version"
        );
        ensure!(
            !self.run_id.trim().is_empty()
                && self.run_id.len() <= 128
                && !self.run_id.chars().any(char::is_control),
            "Invalid translation run ID"
        );
        let source_lang = resolve_language(&self.source_language)?;
        let target_lang = resolve_language(&self.target_language)?;
        ensure!(source_lang != target_lang, "Choose a different language");

        self.provider.validate()?;
        validate_style(&self.style)?;
        validate_glossary(&self.glossary)?;

        if self.export_epub {
            let dir = self
                .output_dir
                .as_deref()
                .context("Choose an output directory")?;
            validate_output_dir(workspace, dir)?;
        }

        let library = workspace.join("Books");
        ensure!(library.is_dir(), "Library unavailable");
        let canonical_lib = library.canonicalize()?;
        let canonical_project = self
            .project
            .canonicalize()
            .context("Translation project unavailable")?;
        ensure!(
            canonical_project.starts_with(&canonical_lib) && canonical_project != canonical_lib,
            "Translation project outside workspace library"
        );

        let source = canonical_project.join("source/original.epub");
        let doc = validate_source_epub(&source)?;
        ensure!(
            doc.source_sha256() == self.source_hash,
            "Saved EPUB does not match source"
        );
        if let Some(selected) = &self.selected_chapters {
            let available: BTreeSet<_> = doc
                .chapters()
                .iter()
                .filter(|c| !c.units.is_empty())
                .map(|c| c.index)
                .collect();
            ensure!(
                !selected.is_empty()
                    && selected.iter().all(|index| available.contains(index))
                    && selected.iter().collect::<BTreeSet<_>>().len() == selected.len(),
                "Invalid selected chapters"
            );
        }
        Ok(doc)
    }

    /// Execute this translation plan under a claimed `(job_id, generation)` in `queue.sqlite3`.
    ///
    /// - Replays already-checkpointed chapters with zero HTTP requests.
    /// - Records per-chapter AI checkpoints (`begin_ai_step` / `finish_ai_step`) and durable
    ///   chapter translation checkpoints in `editions.sqlite3`.
    /// - A pending failed attempt from an earlier call still requires the usual retry approval.
    /// - Preserves existing manual edits and user-locked glossary entries.
    /// - Auto-saves the complete `Edition` before exporting the translated EPUB.
    pub fn run_queued(
        &self,
        ctx: &ContextJob,
        queue: &Queue,
        job_id: i64,
        generation: i64,
    ) -> Result<Edition> {
        let root = &ctx.workspace;
        let doc = self.validate(root)?;
        let source_lang = resolve_language(&self.source_language)?;
        let target_lang = resolve_language(&self.target_language)?;
        let source_path = self.project.canonicalize()?.join("source/original.epub");

        let translatable: Vec<_> = doc
            .chapters()
            .iter()
            .filter(|c| !c.units.is_empty())
            .collect();
        let selected: BTreeSet<usize> = self
            .selected_chapters
            .clone()
            .unwrap_or_else(|| translatable.iter().map(|c| c.index).collect())
            .into_iter()
            .collect();
        let total = translatable
            .iter()
            .filter(|c| selected.contains(&c.index))
            .count();
        ensure!(total > 0, "Select at least one chapter");

        let preserved_edits = Edition::load(root, &self.source_hash, target_lang)?
            .map(|existing| storage::collect_manual_edits(&existing))
            .unwrap_or_default();

        let ai_dir = root.join("ai-trial");
        fs::create_dir_all(&ai_dir)?;
        let journal = Journal::open(ai_dir.join("checkpoint.sqlite3"))?;

        let mut client_slot: Option<(ChatClient, Endpoint, Consent)> = None;
        let run_key = self.checkpoint_key();
        let mut context = if let Some(l) = &self.series {
            let mut seed = crate::series::translation_seed(root, l, job_id, target_lang)?;
            apply_glossary_overrides(&mut seed.glossary, &self.glossary)?;
            seed
        } else {
            TranslationContext {
                glossary: self.glossary.clone(),
                ..Default::default()
            }
        };
        let mut chapters = Vec::with_capacity(total);
        let mut tokens = Some(0u64);
        let mut consumed_plan_retry = false;

        let mut pos = 0usize;
        for c in translatable.iter() {
            ctx.control.checkpoint()?;
            if !selected.contains(&c.index) {
                chapters.push(source_chapter_row(c));
                continue;
            }
            storage::ensure_locked_glossary(&mut context, &self.glossary);

            let chapter_num = i64::try_from(c.index + 1).context("Chapter index overflow")?;
            let unit_id = format!("chapter-{}", c.index);
            let units = build_source_units(c);
            let input_hash = chapter_input_hash(
                &self.run_id,
                &self.source_hash,
                target_lang,
                c.index,
                &c.title,
                &units,
                &context,
                &self.style,
            )?;

            let progress_msg = format!(
                "{} {}/{} · {}",
                ctx.local("Đang dịch", "Translating"),
                pos + 1,
                total,
                c.title
            );
            ctx.progress(pos as f32 / total as f32, progress_msg.clone());
            let _ = queue.report_progress(
                job_id,
                generation,
                ProgressUpdate {
                    phase: PHASE_TRANSLATE,
                    completed_units: pos as u32,
                    total_units: total as u32,
                    fraction: pos as f32 / total as f32,
                    message: &progress_msg,
                },
            );

            let mut chapter_req =
                DirectChapter::new(chapter_num, target_lang, &self.style, &context, &units);
            chapter_req.source_language = Some(source_lang);
            chapter_req.chapter_title = Some(&c.title);
            let total_parts = chapter_req.plan_parts()?.len();

            let saved_ckpt =
                storage::load_chapter_checkpoint(root, &run_key, c.index, &input_hash)?;
            let prior_ckpts =
                chapter_checkpoints(queue, job_id, chapter_num, &unit_id, &input_hash)?;
            let prev_ckpt = prior_ckpts.last().cloned();
            let journal_status = inspect_journal_chapter(
                &journal,
                &self.source_hash,
                target_lang,
                &self.run_id,
                chapter_num,
                total_parts,
            )?;

            let initial_detail = serde_json::to_string(&ChapterStepDetail {
                chapter_index: c.index,
                total_parts,
                ..Default::default()
            })?;
            let decision = queue.begin_ai_step(
                job_id,
                generation,
                AiStepInput {
                    phase: PHASE_TRANSLATE,
                    chapter_id: chapter_num,
                    unit_id: &unit_id,
                    input_hash: &input_hash,
                    receipt_ref: &self.run_id,
                    detail_json: Some(&initial_detail),
                },
            )?;

            match decision {
                AiStepDecision::StaleJob => {
                    bail!("Task changed during translation");
                }
                AiStepDecision::AlreadyDone(_) => {
                    let (mut ch_row, next_ctx, ch_tokens) = match saved_ckpt {
                        Some(ckpt) => (ckpt.chapter, ckpt.next_context, ckpt.tokens),
                        None => {
                            let (client, _, consent) = ensure_client(
                                &mut client_slot,
                                &self.provider,
                                source_lang,
                                target_lang,
                                &self.source_hash,
                                ctx,
                            )?;
                            replay_chapter_from_journal(
                                root,
                                &run_key,
                                c,
                                &chapter_req,
                                &input_hash,
                                &journal,
                                &self.source_hash,
                                target_lang,
                                &self.run_id,
                                client,
                                consent,
                                ctx,
                            )?
                        }
                    };
                    storage::apply_manual_edits(&mut ch_row, &preserved_edits);
                    tokens = combine_tokens(tokens, ch_tokens);
                    context = next_ctx;
                    storage::ensure_locked_glossary(&mut context, &self.glossary);
                    chapters.push(ch_row);
                    pos += 1;
                    report_chapter_done(queue, job_id, generation, pos, total, &c.title, ctx);
                    continue;
                }
                AiStepDecision::AlreadyResolvedSkip(_) => {
                    let restored = match saved_ckpt {
                        Some(ckpt) => Ok((ckpt.chapter, ckpt.next_context, ckpt.tokens)),
                        None if matches!(journal_status, JournalChapterStatus::AllDone) => {
                            let (client, _, consent) = ensure_client(
                                &mut client_slot,
                                &self.provider,
                                source_lang,
                                target_lang,
                                &self.source_hash,
                                ctx,
                            )?;
                            replay_chapter_from_journal(
                                root,
                                &run_key,
                                c,
                                &chapter_req,
                                &input_hash,
                                &journal,
                                &self.source_hash,
                                target_lang,
                                &self.run_id,
                                client,
                                consent,
                                ctx,
                            )
                        }
                        None => Err(anyhow::anyhow!(
                            "Chapter {} has no completed translation to reuse",
                            c.index + 1
                        )),
                    };
                    let (mut ch_row, next_ctx, ch_tokens) = restored?;
                    storage::apply_manual_edits(&mut ch_row, &preserved_edits);
                    tokens = combine_tokens(tokens, ch_tokens);
                    context = next_ctx;
                    storage::ensure_locked_glossary(&mut context, &self.glossary);
                    chapters.push(ch_row);
                    pos += 1;
                    report_chapter_done(queue, job_id, generation, pos, total, &c.title, ctx);
                    continue;
                }
                AiStepDecision::BlockedUncertain(ckpt) => {
                    let retry = retry_from_journal_or_ckpt(c.index, &journal_status, &ckpt)?;
                    return Err(anyhow::Error::new(retry));
                }
                AiStepDecision::BlockedNeedsAttention(ckpt) => {
                    if let Ok(retry) = retry_from_journal_or_ckpt(c.index, &journal_status, &ckpt) {
                        return Err(anyhow::Error::new(retry));
                    }
                    bail!("Chapter {} requires user attention", c.index + 1);
                }
                AiStepDecision::RetryLimitReached { attempts, .. } => {
                    let msg = format!(
                        "Chapter {} reached automatic reconnect limit ({attempts})",
                        c.index + 1
                    );
                    let _ = queue.fail(
                        job_id,
                        generation,
                        JobFailure::needs_attention(AttentionKind::Other, msg.clone()),
                    );
                    bail!("{msg}");
                }
                AiStepDecision::Proceed { checkpoint_id, .. } => {
                    // If the durable chapter checkpoint was already saved before a crash
                    // interrupted `finish_ai_step`, finalize the queue checkpoint offline.
                    if let Some(ckpt) = saved_ckpt {
                        let done_detail = serde_json::to_string(&ChapterStepDetail {
                            chapter_index: c.index,
                            total_parts,
                            ..Default::default()
                        })?;
                        let _ = queue.finish_ai_step(
                            job_id,
                            generation,
                            checkpoint_id,
                            AiStepOutcome::Done {
                                receipt_ref: &self.run_id,
                                artifact_ref: &format!("editions:{run_key}:{}", c.index),
                                detail_json: Some(&done_detail),
                            },
                        )?;
                        let mut ch_row = ckpt.chapter;
                        storage::apply_manual_edits(&mut ch_row, &preserved_edits);
                        tokens = combine_tokens(tokens, ckpt.tokens);
                        context = ckpt.next_context;
                        storage::ensure_locked_glossary(&mut context, &self.glossary);
                        chapters.push(ch_row);
                        pos += 1;
                        report_chapter_done(queue, job_id, generation, pos, total, &c.title, ctx);
                        continue;
                    }

                    // Determine exact `DirectPolicy` before making ANY HTTP request.
                    let policy = match &journal_status {
                        JournalChapterStatus::AllDone => DirectPolicy::replay_only(),
                        JournalChapterStatus::Fresh => DirectPolicy::send(),
                        JournalChapterStatus::PendingAttempt {
                            part,
                            attempt,
                            state,
                            meta,
                        } => {
                            let approved_via_plan = !consumed_plan_retry
                                && self.retry.is_some_and(|r| {
                                    r.chapter_index == c.index
                                        && r.part == *part
                                        && r.attempt == *attempt
                                });
                            // A chapter-level approval must not override a stale exact
                            // decision if another worker has since lost a newer response.
                            let approved_via_queue = self.retry.is_none()
                                && queue_approved_retry(
                                    queue,
                                    job_id,
                                    checkpoint_id,
                                    prev_ckpt.as_ref(),
                                    RetryNeeded(
                                        c.index,
                                        RetryPart {
                                            part: *part,
                                            attempt: *attempt,
                                        },
                                    ),
                                )?;
                            let approved_via_safe_resume =
                                prev_ckpt.as_ref().is_some_and(|p| {
                                    p.state == CheckpointState::NeedsAttention
                                        && p.job_generation < generation
                                }) && is_safe_resume_retry(state, meta.as_ref());

                            if approved_via_plan || approved_via_queue || approved_via_safe_resume {
                                if approved_via_plan {
                                    consumed_plan_retry = true;
                                }
                                DirectPolicy::retry(*part, *attempt)
                            } else {
                                // Refuse silent resend; persist exact RetryNeeded in queue checkpoint.
                                let kind = classify_journal_attention(state, meta.as_ref());
                                let detail = serde_json::to_string(&ChapterStepDetail {
                                    chapter_index: c.index,
                                    part: Some(*part),
                                    attempt: Some(*attempt),
                                    journal_state: Some(state.clone()),
                                    http_status: meta.as_ref().and_then(|m| m.http_status),
                                    sent: meta.as_ref().and_then(|m| m.sent),
                                    attention_kind: Some(kind),
                                    total_parts,
                                })?;
                                let msg = format!(
                                    "Chapter {} part {part} attempt #{attempt} requires confirmation before resending",
                                    c.index + 1
                                );
                                let _ = queue.finish_ai_step(
                                    job_id,
                                    generation,
                                    checkpoint_id,
                                    AiStepOutcome::NeedsAttention {
                                        kind,
                                        message: &msg,
                                        retry_after_secs: None,
                                        detail_json: Some(&detail),
                                    },
                                );
                                return Err(anyhow::Error::new(RetryNeeded(
                                    c.index,
                                    RetryPart {
                                        part: *part,
                                        attempt: *attempt,
                                    },
                                )));
                            }
                        }
                    };

                    let (client, _, consent) = ensure_client(
                        &mut client_slot,
                        &self.provider,
                        source_lang,
                        target_lang,
                        &self.source_hash,
                        ctx,
                    )?;
                    let unit = Unit {
                        book: &self.source_hash,
                        language: target_lang,
                        chapter: chapter_req.chapter_number,
                        run: &self.run_id,
                        name: "translate",
                    };

                    let outcome = chapter_req.run_with_client(
                        &journal,
                        unit,
                        client,
                        consent,
                        policy,
                        || ctx.control.checkpoint().is_err(),
                    );

                    match outcome {
                        Ok(DirectChapterOutcome::Complete(result)) => {
                            let mut ch_row = build_chapter_row(c, result.items);
                            let mut next_ctx = result.next_context;
                            storage::ensure_locked_glossary(&mut next_ctx, &self.glossary);
                            let ch_tokens = result.total_usage.total;
                            // Persist per-chapter checkpoint before advancing to the next chapter.
                            storage::save_chapter_checkpoint(
                                root,
                                &run_key,
                                c.index,
                                &input_hash,
                                &ch_row,
                                &next_ctx,
                                ch_tokens,
                            )?;
                            let attempts_ref = result
                                .parts
                                .iter()
                                .map(|p| format!("{}:{}", p.part, p.attempt))
                                .collect::<Vec<_>>()
                                .join(",");
                            let done_detail = serde_json::to_string(&ChapterStepDetail {
                                chapter_index: c.index,
                                total_parts,
                                ..Default::default()
                            })?;
                            let _ = queue.finish_ai_step(
                                job_id,
                                generation,
                                checkpoint_id,
                                AiStepOutcome::Done {
                                    receipt_ref: &attempts_ref,
                                    artifact_ref: &format!("editions:{run_key}:{}", c.index),
                                    detail_json: Some(&done_detail),
                                },
                            )?;
                            storage::apply_manual_edits(&mut ch_row, &preserved_edits);
                            tokens = combine_tokens(tokens, ch_tokens);
                            context = next_ctx;
                            chapters.push(ch_row);
                            pos += 1;
                            report_chapter_done(
                                queue, job_id, generation, pos, total, &c.title, ctx,
                            );
                        }
                        Ok(DirectChapterOutcome::Paused {
                            completed_parts,
                            total_parts: paused_total,
                            ..
                        }) => {
                            let pause_msg = format!(
                                "Paused before chapter {} part {}/{}",
                                c.index + 1,
                                completed_parts + 1,
                                paused_total
                            );
                            let _ = queue.finish_ai_step(
                                job_id,
                                generation,
                                checkpoint_id,
                                AiStepOutcome::UnsentError {
                                    message: &pause_msg,
                                },
                            );
                            if ctx.control.cancel.load(Ordering::Acquire) {
                                bail!("Cancelled");
                            }
                            bail!("Paused");
                        }
                        Err(direct_err) => {
                            return Err(record_direct_error(
                                queue,
                                job_id,
                                generation,
                                checkpoint_id,
                                &journal,
                                &self.source_hash,
                                target_lang,
                                &self.run_id,
                                c.index,
                                chapter_num,
                                total_parts,
                                direct_err,
                            ));
                        }
                    }
                }
            }
        }

        storage::ensure_locked_glossary(&mut context, &self.glossary);
        let mut edition = Edition {
            source: source_path,
            hash: self.source_hash.clone(),
            title: doc
                .metadata()
                .title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| self.title.clone()),
            author: doc
                .metadata()
                .author
                .clone()
                .or_else(|| self.author.clone()),
            target: target_lang.into(),
            chapters,
            context,
            tokens,
            output: None,
            rebuild: doc.needs_rebuild(),
            rebuild_approved: false,
        };

        // Always auto-save the complete translated edition BEFORE attempting EPUB export.
        edition.save(root)?;
        let _ = queue.record_checkpoint(
            job_id,
            generation,
            CheckpointInput {
                phase: PHASE_SAVE_EDITION,
                chapter_id: 0,
                unit_id: "edition",
                input_hash: &self.source_hash,
                artifact_ref: &edition.key(),
                detail_json: None,
            },
        );

        if self.export_epub
            && !edition.rebuild
            && let Some(base) = &self.output_dir
        {
            validate_output_dir(root, base)?;
            let exported = edition.export(base, false)?;
            edition.save(root)?;
            let _ = queue.record_checkpoint(
                job_id,
                generation,
                CheckpointInput {
                    phase: PHASE_EXPORT_EPUB,
                    chapter_id: 0,
                    unit_id: "epub",
                    input_hash: &self.source_hash,
                    artifact_ref: &exported.display().to_string(),
                    detail_json: None,
                },
            );
        }

        let _ = storage::clear_chapter_checkpoints(root, &run_key);
        if let Some(l) = &self.series {
            crate::series::translated(root, l, &self.project, &edition)?;
        }
        Ok(edition)
    }
}

/// Transition a failed claimed translation job only if it is still `Running` at `generation`.
/// Preserves transitions already recorded by `finish_ai_step` (`AiUncertain` / `NeedsAttention`)
/// or `pause_for_exit` (`Paused(AppExit)`).
pub(crate) fn handle_job_error(
    queue: &Queue,
    job_id: i64,
    generation: i64,
    ctx: &ContextJob,
    err: &anyhow::Error,
) {
    let Ok(Some(current)) = queue.get(job_id) else {
        return;
    };
    if current.state != JobState::Running || current.generation != generation {
        return;
    }
    if ctx.control.cancel.load(Ordering::Acquire) {
        let _ = queue.cancel(job_id);
        return;
    }
    let failure = classify_anyhow_failure(err);
    let _ = queue.fail(job_id, generation, failure);
}

/// Find the most recent non-terminal translation job for `(source_hash, target)` in `queue`.
pub(crate) fn find_active_job_for_book(
    queue: &Queue,
    source_hash: &str,
    target: &str,
    run_id: Option<&str>,
) -> Result<Option<JobRecord>> {
    let snapshot = queue.snapshot()?;
    Ok(snapshot.jobs.into_iter().rev().find(|job| {
        !job.state.is_terminal()
            && job.kind == JOB_KIND
            && job.edition_id == target
            && serde_json::from_str::<TranslationPlan>(&job.payload_json)
                .ok()
                .is_some_and(|plan| {
                    plan.source_hash == source_hash
                        && run_id.is_none_or(|expected| plan.run_id == expected)
                })
    }))
}

/// Recover the exact pending `RetryNeeded` for a queued translation job from `queue_checkpoints`
/// (and `ai-trial/checkpoint.sqlite3` if a crash happened mid-HTTP before `detail_json` recorded it).
pub(crate) fn recover_retry_for_job(
    workspace: &Path,
    queue: &Queue,
    job: &JobRecord,
) -> Result<Option<RecoveredRetry>> {
    if job.kind != JOB_KIND || job.state.is_terminal() {
        return Ok(None);
    }
    let plan: TranslationPlan = match serde_json::from_str(&job.payload_json) {
        Ok(p) => p,
        Err(_) => return Ok(None),
    };
    let checkpoints = queue.checkpoints(job.id)?;
    recover_retry_from_records(workspace, job, &plan, &checkpoints)
}

/// Read-only lookup of a pending `RetryNeeded` for `(source_hash, target)` directly from
/// `<workspace>/queue.sqlite3` without taking the session lock (safe while `Queue` is open).
pub(crate) fn pending_retry_for_book(
    workspace: &Path,
    source_hash: &str,
    target: &str,
) -> Result<Option<RecoveredRetry>> {
    let queue_path = workspace.join(QUEUE_DB_FILE);
    if !queue_path.is_file() {
        return Ok(None);
    }
    let db = Connection::open_with_flags(&queue_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")?;
    if !db.table_exists(None, "queue_jobs")? {
        return Ok(None);
    }
    let mut stmt = db.prepare(
        "SELECT id, generation, state, attention_kind, payload_json
         FROM queue_jobs
         WHERE kind = ?1 AND edition_id = ?2
           AND state IN ('needs_attention', 'paused')
         ORDER BY id DESC",
    )?;
    let rows = stmt
        .query_map(params![JOB_KIND, target], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    for (job_id, generation, _state, attention_raw, payload_json) in rows {
        let Ok(plan) = serde_json::from_str::<TranslationPlan>(&payload_json) else {
            continue;
        };
        if plan.source_hash != source_hash {
            continue;
        }
        let attention_kind = attention_raw.as_deref().and_then(parse_attention_kind);
        let mut ckpt_stmt = db.prepare(
            "SELECT chapter_id, state, detail_json
             FROM queue_checkpoints
             WHERE job_id = ?1 AND kind = 'ai'
               AND state IN ('uncertain', 'needs_attention', 'in_flight')
             ORDER BY id DESC
             LIMIT 1",
        )?;
        let ckpt: Option<(i64, String, String)> = ckpt_stmt
            .query_row([job_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((chapter_id, ckpt_state, detail_json)) = ckpt else {
            continue;
        };
        let detail = serde_json::from_str::<ChapterStepDetail>(&detail_json).ok();
        let retry = detail
            .as_ref()
            .and_then(ChapterStepDetail::retry_needed)
            .or_else(|| {
                let fallback_ch = usize::try_from(chapter_id.saturating_sub(1)).ok();
                read_journal_pending_retry(
                    workspace,
                    &plan.source_hash,
                    &plan.target_language,
                    &plan.run_id,
                    fallback_ch,
                )
                .ok()
                .flatten()
            });
        if let Some(retry) = retry {
            let uncertain = attention_kind == Some(AttentionKind::AiUncertain)
                || ckpt_state == "uncertain"
                || ckpt_state == "in_flight";
            return Ok(Some(RecoveredRetry {
                job_id,
                job_generation: generation,
                retry,
                uncertain,
                attention_kind,
                source_language: plan.source_language,
                style: plan.style,
                export_epub: plan.export_epub,
                auto_audio: plan.auto_audio,
                multi_voice: plan.multi_voice,
                glossary: plan.glossary,
                run_id: plan.run_id,
            }));
        }
    }
    Ok(None)
}

/// Explicitly approve one pending `RetryNeeded` on a queued translation job (used by `direct-retry`).
/// Updates `plan.retry`, confirms uncertain AI steps via `resolve_ai_uncertain(ConfirmRetry)` or
/// resumes non-uncertain `NeedsAttention`/`Paused` jobs, and returns the re-queued `JobRecord`.
pub(crate) fn approve_retry_job(
    queue: &Queue,
    job_id: i64,
    retry: RetryNeeded,
    expected_run_id: Option<&str>,
) -> Result<JobRecord> {
    let job = queue.get(job_id)?.context("Missing translation task")?;
    ensure!(job.kind == JOB_KIND, "Expected a translation task");
    ensure!(
        !job.state.is_terminal() && job.state != JobState::Running,
        "Translation task is not awaiting retry"
    );
    let mut plan: TranslationPlan = serde_json::from_str(&job.payload_json)?;
    if let Some(expected) = expected_run_id {
        ensure!(
            plan.run_id == expected,
            "Translation settings changed; start a new translation"
        );
    }
    plan.retry = Some(PendingRetry::from(retry));
    let payload = serde_json::to_string(&plan)?;
    ensure!(
        queue.update_payload(job.id, job.generation, &payload)?,
        "Task changed"
    );
    let updated = queue.get(job.id)?.context("Missing translation task")?;
    let has_uncertain_ckpt = queue.checkpoints(job.id)?.iter().any(|c| {
        c.kind == crate::queue::CheckpointKind::Ai && c.state == CheckpointState::Uncertain
    });
    if updated.attention_kind == Some(AttentionKind::AiUncertain) || has_uncertain_ckpt {
        ensure!(
            queue.resolve_ai_uncertain(
                updated.id,
                updated.generation,
                AiUncertainDecision::ConfirmRetry,
            )?,
            "Task changed"
        );
    } else if matches!(updated.state, JobState::Paused | JobState::NeedsAttention) {
        ensure!(queue.resume(updated.id)?, "Task changed");
    }
    queue.get(updated.id)?.context("Missing translation task")
}

// Input validation & glossary parsing

pub(crate) fn resolve_language(code: &str) -> Result<&'static str> {
    let trimmed = code.trim();
    LANGUAGES
        .iter()
        .copied()
        .find(|&lang| lang.eq_ignore_ascii_case(trimmed))
        .context("Unsupported language")
}

pub(crate) fn validate_style(style: &StyleOptions) -> Result<()> {
    if let Some(prompt) = &style.custom_prompt {
        ensure!(
            prompt.len() <= MAX_CUSTOM_PROMPT_BYTES,
            "Style instructions too long"
        );
        ensure!(
            !has_forbidden_control(prompt),
            "Style instructions contain invalid control characters"
        );
    }
    Ok(())
}

pub(crate) fn validate_passage_text(value: &str) -> Result<()> {
    ensure!(
        !value.trim().is_empty()
            && value.len() <= MAX_PASSAGE_BYTES
            && !has_forbidden_control(value),
        "Invalid translation"
    );
    Ok(())
}

pub(crate) fn validate_output_dir(workspace: &Path, dir: &Path) -> Result<()> {
    let raw = dir.to_string_lossy();
    ensure!(
        !raw.trim().is_empty() && !raw.contains('\0') && dir.is_absolute(),
        "Choose an output directory"
    );
    fs::create_dir_all(dir)?;
    let target = dir.canonicalize()?;
    for protected in [
        Some(workspace.join("Books")),
        Some(workspace.join("Migrations")),
        dirs::document_dir().map(|d| d.join("StoryAudiobook")),
    ]
    .into_iter()
    .flatten()
    {
        if let Ok(folder) = protected.canonicalize() {
            ensure!(!target.starts_with(&folder), "Save outside the library.");
        }
    }
    Ok(())
}

pub(crate) fn validate_source_epub(path: &Path) -> Result<Document> {
    let doc = open_regular_epub(path)?;
    ensure!(
        doc.chapters().iter().any(|c| !c.units.is_empty()),
        "No translatable text"
    );
    Ok(doc)
}

fn open_regular_epub(path: &Path) -> Result<Document> {
    ensure!(
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("epub")),
        "Select an EPUB"
    );
    let meta = fs::symlink_metadata(path).context("EPUB file unavailable")?;
    ensure!(
        meta.is_file() && !meta.is_symlink(),
        "Select a regular EPUB file"
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "Select a regular EPUB file"
        );
    }
    Document::open(path)
}

fn verified_original_epub(project: &Path, expected_hash: &str) -> bool {
    let source = project.join("source/original.epub");
    let Ok(meta) = fs::symlink_metadata(&source) else {
        return false;
    };
    if !meta.is_file() || meta.is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    fingerprint(&source).is_ok_and(|h| h == expected_hash)
}

/// Parse user-entered `source = translation` lines into validated, locked glossary entries.
pub(crate) fn parse_glossary_lines(text: &str) -> Result<Vec<GlossaryEntry>> {
    let mut entries = Vec::new();
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (a, b) = line.split_once('=').context("Use source = translation")?;
        let (source, target) = (a.trim(), b.trim());
        ensure!(!source.is_empty() && !target.is_empty(), "Empty term");
        entries.push(GlossaryEntry::locked(source, target, TermKind::Term));
    }
    dedupe_and_validate_glossary(entries)
}

/// Parse an imported TXT/CSV/TSV glossary file into validated, locked glossary entries.
pub(crate) fn parse_glossary_file_content(content: &str) -> Result<Vec<GlossaryEntry>> {
    ensure!(!content.contains('\0'), "Glossary contains invalid data");
    let mut entries = Vec::new();
    for (line_idx, raw) in content.lines().enumerate() {
        let trimmed = raw.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (source, target) = if !trimmed.starts_with('"')
            && let Some((a, b)) = trimmed.split_once('=')
        {
            (a.trim().to_owned(), b.trim().to_owned())
        } else if let Some((a, b)) = trimmed.split_once('\t') {
            (unquote_csv_field(a.trim())?, unquote_csv_field(b.trim())?)
        } else {
            let (a, b) = split_csv_pair(trimmed).context("Invalid glossary line")?;
            (a, b)
        };
        if line_idx == 0 && is_glossary_header(&source, &target) {
            continue;
        }
        ensure!(!source.is_empty() && !target.is_empty(), "Empty term");
        entries.push(GlossaryEntry::locked(source, target, TermKind::Term));
    }
    let validated = dedupe_and_validate_glossary(entries)?;
    ensure!(!validated.is_empty(), "Empty glossary");
    Ok(validated)
}

pub(crate) fn format_glossary_entries(entries: &[GlossaryEntry]) -> String {
    entries
        .iter()
        .map(|g| format!("{} = {}", g.source.trim(), g.target.trim()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn apply_glossary_overrides(
    inherited: &mut Vec<GlossaryEntry>,
    plan: &[GlossaryEntry],
) -> Result<()> {
    if !inherited.is_empty() && !plan.is_empty() {
        let overrides: HashSet<_> = plan
            .iter()
            .map(|entry| normalize_term_key(&entry.source))
            .collect();
        inherited.retain(|entry| !overrides.contains(&normalize_term_key(&entry.source)));
    }
    // Keep plan order and duplicates so validation still sees conflicting locks.
    inherited.extend_from_slice(plan);
    validate_glossary(inherited)
}

pub(crate) fn validate_glossary(entries: &[GlossaryEntry]) -> Result<()> {
    ensure!(
        entries.len() <= MAX_GLOSSARY_ENTRIES,
        "Too many glossary entries"
    );
    let mut locked_map: BTreeMap<String, String> = BTreeMap::new();
    for entry in entries {
        let source = entry.source.trim();
        let target = entry.target.trim();
        ensure!(!source.is_empty() && !target.is_empty(), "Empty term");
        ensure!(
            source.len() <= MAX_TERM_BYTES && target.len() <= MAX_TERM_BYTES,
            "Glossary term too long"
        );
        ensure!(
            !has_forbidden_control(source)
                && !has_forbidden_control(target)
                && !source.contains('\n')
                && !source.contains('\r')
                && !target.contains('\n')
                && !target.contains('\r'),
            "Glossary contains invalid control characters"
        );
        if entry.locked {
            let key = normalize_term_key(source);
            let val = normalize_term_key(target);
            if let Some(prev) = locked_map.get(&key)
                && prev != &val
            {
                bail!("Conflicting locked glossary term: {source}");
            }
            locked_map.insert(key, val);
        }
    }
    Ok(())
}

fn dedupe_and_validate_glossary(entries: Vec<GlossaryEntry>) -> Result<Vec<GlossaryEntry>> {
    validate_glossary(&entries)?;
    let mut seen = BTreeSet::new();
    let mut deduped = Vec::with_capacity(entries.len());
    for entry in entries {
        let key = (
            normalize_term_key(&entry.source),
            normalize_term_key(&entry.target),
            entry.locked,
        );
        if seen.insert(key) {
            deduped.push(entry);
        }
    }
    Ok(deduped)
}

fn normalize_term_key(s: &str) -> String {
    s.trim().to_lowercase()
}

fn has_forbidden_control(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

fn is_glossary_header(a: &str, b: &str) -> bool {
    let a = a.trim().to_ascii_lowercase();
    let b = b.trim().to_ascii_lowercase();
    matches!(
        (a.as_str(), b.as_str()),
        ("source", "target")
            | ("source", "translation")
            | ("original", "translation")
            | ("term", "translation")
            | ("gốc", "bản dịch")
    )
}

fn unquote_csv_field(field: &str) -> Result<String> {
    if let Some(rest) = field.strip_prefix('"') {
        let inner = rest.strip_suffix('"').context("Unterminated CSV quote")?;
        Ok(inner.replace("\"\"", "\"").trim().to_owned())
    } else {
        Ok(field.trim().to_owned())
    }
}

fn split_csv_pair(line: &str) -> Result<(String, String)> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    current.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                current.push(ch);
            }
        } else if ch == '"' && current.trim().is_empty() {
            current.clear();
            in_quotes = true;
        } else if ch == ',' {
            fields.push(std::mem::take(&mut current).trim().to_owned());
        } else {
            current.push(ch);
        }
    }
    ensure!(!in_quotes, "Unterminated CSV quote");
    fields.push(current.trim().to_owned());
    ensure!(fields.len() >= 2, "Use source = translation");
    let first = fields.remove(0);
    let second = fields.join(", ").trim().to_owned();
    Ok((first, second))
}

// Internal execution, journal inspection, and error classification helpers

enum JournalChapterStatus {
    AllDone,
    Fresh,
    PendingAttempt {
        part: usize,
        attempt: i64,
        state: String,
        meta: Option<AttemptMetadata>,
    },
}

fn build_source_units(c: &reader_importer::translated_epub::Chapter) -> Vec<SourceUnit> {
    c.units
        .iter()
        .enumerate()
        .map(|(i, u)| {
            let mut entry = SourceUnit::new(&u.id, &u.text).with_role(match u.kind {
                UnitKind::Heading(_) => UnitRole::Heading,
                UnitKind::Caption => UnitRole::Caption,
                UnitKind::Footnote => UnitRole::Footnote,
                _ => UnitRole::Paragraph,
            });
            entry.merge_barrier_after = u.has_image_after
                || c.units
                    .get(i + 1)
                    .is_some_and(|n| n.barrier_before.is_some() || n.has_image_before);
            entry
        })
        .collect()
}

fn source_chapter_row(c: &reader_importer::translated_epub::Chapter) -> Chapter {
    build_chapter_row(
        c,
        c.units
            .iter()
            .map(|u| TranslatedItem {
                id: u.id.clone(),
                source_ids: vec![u.id.clone()],
                action: UnitAction::Translate,
                text: u.text.clone(),
                reason: None,
            })
            .collect(),
    )
}

fn build_chapter_row(
    c: &reader_importer::translated_epub::Chapter,
    items: Vec<TranslatedItem>,
) -> Chapter {
    let lookup: BTreeMap<_, _> = c.units.iter().map(|u| (&u.id, u.text.as_str())).collect();
    let lines = items
        .into_iter()
        .map(|item| Line {
            source: item
                .source_ids
                .iter()
                .filter_map(|id| lookup.get(id).copied())
                .collect::<Vec<_>>()
                .join("\n"),
            item,
            edited: false,
        })
        .collect();
    Chapter {
        index: c.index,
        title: c.title.clone(),
        lines,
    }
}

#[allow(clippy::too_many_arguments)]
fn chapter_input_hash(
    run_id: &str,
    source_hash: &str,
    target_language: &str,
    chapter_index: usize,
    chapter_title: &str,
    units: &[SourceUnit],
    context: &TranslationContext,
    style: &StyleOptions,
) -> Result<String> {
    let bytes = serde_json::to_vec(&(
        run_id,
        source_hash,
        target_language,
        chapter_index,
        chapter_title,
        units,
        context,
        style,
    ))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn combine_tokens(acc: Option<u64>, next: Option<u64>) -> Option<u64> {
    acc.zip(next).map(|(a, b)| a.saturating_add(b))
}

fn ensure_client<'a>(
    slot: &'a mut Option<(ChatClient, Endpoint, Consent)>,
    provider: &ProviderSnapshot,
    source_lang: &'static str,
    target_lang: &'static str,
    source_hash: &str,
    ctx: &ContextJob,
) -> Result<(&'a ChatClient, &'a Endpoint, &'a Consent)> {
    if slot.is_none() {
        let opts = provider.to_options(source_lang, target_lang);
        let (client, endpoint) = opts.client(ctx)?;
        let consent = Consent::confirmed(endpoint.clone(), source_hash, target_lang)?;
        *slot = Some((client, endpoint, consent));
    }
    let (client, endpoint, consent) = slot.as_ref().expect("initialized client");
    Ok((client, endpoint, consent))
}

#[allow(clippy::too_many_arguments)]
fn replay_chapter_from_journal(
    root: &Path,
    run_key: &str,
    c: &reader_importer::translated_epub::Chapter,
    chapter_req: &DirectChapter<'_>,
    input_hash: &str,
    journal: &Journal,
    source_hash: &str,
    target_lang: &str,
    run_id: &str,
    client: &ChatClient,
    consent: &Consent,
    ctx: &ContextJob,
) -> Result<(Chapter, TranslationContext, Option<u64>)> {
    let unit = Unit {
        book: source_hash,
        language: target_lang,
        chapter: chapter_req.chapter_number,
        run: run_id,
        name: "translate",
    };
    let outcome = chapter_req.run_with_client(
        journal,
        unit,
        client,
        consent,
        DirectPolicy::replay_only(),
        || ctx.control.checkpoint().is_err(),
    )?;
    let DirectChapterOutcome::Complete(result) = outcome else {
        bail!("Paused");
    };
    let ch_row = build_chapter_row(c, result.items);
    let ch_tokens = result.total_usage.total;
    storage::save_chapter_checkpoint(
        root,
        run_key,
        c.index,
        input_hash,
        &ch_row,
        &result.next_context,
        ch_tokens,
    )?;
    Ok((ch_row, result.next_context, ch_tokens))
}

fn report_chapter_done(
    queue: &Queue,
    job_id: i64,
    generation: i64,
    completed: usize,
    total: usize,
    title: &str,
    ctx: &ContextJob,
) {
    let msg = format!(
        "{} {completed}/{total} · {title}",
        ctx.local("Đã dịch", "Translated")
    );
    let frac = completed as f32 / total.max(1) as f32;
    ctx.progress(frac, msg.clone());
    let _ = queue.report_progress(
        job_id,
        generation,
        ProgressUpdate {
            phase: PHASE_TRANSLATE,
            completed_units: completed as u32,
            total_units: total as u32,
            fraction: frac,
            message: &msg,
        },
    );
}

fn chapter_checkpoints(
    queue: &Queue,
    job_id: i64,
    chapter_id: i64,
    unit_id: &str,
    input_hash: &str,
) -> Result<Vec<CheckpointRecord>> {
    queue.checkpoints_for_key(job_id, PHASE_TRANSLATE, chapter_id, unit_id, input_hash)
}

fn queue_approved_retry(
    queue: &Queue,
    job_id: i64,
    current_checkpoint_id: i64,
    prev_ckpt: Option<&CheckpointRecord>,
    pending: RetryNeeded,
) -> Result<bool> {
    let Some(prev) = prev_ckpt else {
        return Ok(false);
    };
    if prev.state != CheckpointState::RetryApproved {
        return Ok(false);
    }
    if let Ok(detail) = serde_json::from_str::<ChapterStepDetail>(&prev.detail_json)
        && let Some(expected) = detail.retry_needed()
        && pending != expected
    {
        return Ok(false);
    }
    let current = queue
        .checkpoints(job_id)?
        .into_iter()
        .find(|c| c.id == current_checkpoint_id);
    Ok(current.is_some_and(|c| c.approved_from == Some(prev.id)))
}

fn inspect_journal_chapter(
    journal: &Journal,
    source_hash: &str,
    target_lang: &str,
    run_id: &str,
    chapter_num: i64,
    total_parts: usize,
) -> Result<JournalChapterStatus> {
    let mut all_done = total_parts > 0;
    for part in 1..=total_parts {
        let name = format!("translate/batch/{part}");
        let unit = Unit {
            book: source_hash,
            language: target_lang,
            run: run_id,
            chapter: chapter_num,
            name: &name,
        };
        let history = journal.history(unit)?;
        match history.last() {
            Some(latest) if latest.state == "done" => continue,
            Some(latest) => {
                let meta = journal.metadata(latest.id)?;
                return Ok(JournalChapterStatus::PendingAttempt {
                    part,
                    attempt: latest.id,
                    state: latest.state.clone(),
                    meta,
                });
            }
            None => {
                all_done = false;
                break;
            }
        }
    }
    Ok(if all_done {
        JournalChapterStatus::AllDone
    } else {
        JournalChapterStatus::Fresh
    })
}

fn latest_part_attempt(
    journal: &Journal,
    source_hash: &str,
    target_lang: &str,
    run_id: &str,
    chapter_num: i64,
    part: usize,
) -> Option<(i64, String, Option<AttemptMetadata>)> {
    let name = format!("translate/batch/{part}");
    let unit = Unit {
        book: source_hash,
        language: target_lang,
        run: run_id,
        chapter: chapter_num,
        name: &name,
    };
    let latest = journal.history(unit).ok()?.pop()?;
    let meta = journal.metadata(latest.id).ok().flatten();
    Some((latest.id, latest.state, meta))
}

fn is_safe_resume_retry(journal_state: &str, meta: Option<&AttemptMetadata>) -> bool {
    if meta.and_then(|m| m.sent) == Some(false) {
        return true;
    }
    journal_state == "http_error"
        && matches!(
            meta.and_then(|m| m.http_status),
            Some(401 | 402 | 403 | 429)
        )
}

fn classify_http_attention(status: u16) -> AttentionKind {
    match status {
        401 | 403 => AttentionKind::AiAuthFailed,
        402 => AttentionKind::AiQuotaExceeded,
        429 => AttentionKind::AiRateLimited,
        _ => AttentionKind::Other,
    }
}

fn classify_journal_attention(state: &str, meta: Option<&AttemptMetadata>) -> AttentionKind {
    if meta.and_then(|m| m.sent) == Some(false) {
        return AttentionKind::Other;
    }
    match state {
        "uncertain" => AttentionKind::AiUncertain,
        "invalid" => AttentionKind::AiInvalidFormat,
        "http_error" => meta
            .and_then(|m| m.http_status)
            .map_or(AttentionKind::Other, classify_http_attention),
        _ => AttentionKind::Other,
    }
}

#[allow(clippy::too_many_arguments)]
fn record_direct_error(
    queue: &Queue,
    job_id: i64,
    generation: i64,
    checkpoint_id: i64,
    journal: &Journal,
    source_hash: &str,
    target_lang: &str,
    run_id: &str,
    chapter_index: usize,
    chapter_num: i64,
    total_parts: usize,
    err: DirectError,
) -> anyhow::Error {
    let msg = err.to_string();
    match &err {
        DirectError::Part { part, source, .. } => {
            let part = *part;
            let journal_info =
                latest_part_attempt(journal, source_hash, target_lang, run_id, chapter_num, part);
            let (attempt_id, journal_state, meta) = match source {
                AiError::NeedsConfirmation(attempt) => {
                    let (st, m) = journal_info
                        .map(|(_, s, m)| (Some(s), m))
                        .unwrap_or((None, None));
                    (Some(*attempt), st, m)
                }
                AiError::Uncertain(_) | AiError::Http(_) | AiError::Invalid(_) => journal_info
                    .map(|(id, s, m)| (Some(id), Some(s), m))
                    .unwrap_or((None, None, None)),
                _ => (None, None, None),
            };
            let kind = match source {
                AiError::NeedsConfirmation(_) => journal_state
                    .as_deref()
                    .map_or(AttentionKind::AiUncertain, |s| {
                        classify_journal_attention(s, meta.as_ref())
                    }),
                AiError::Uncertain(_) => {
                    if meta.as_ref().and_then(|m| m.sent) == Some(false) {
                        AttentionKind::Other
                    } else {
                        AttentionKind::AiUncertain
                    }
                }
                AiError::Http(code) => classify_http_attention(*code),
                AiError::Invalid(_) => AttentionKind::AiInvalidFormat,
                _ => AttentionKind::Other,
            };
            let detail = serde_json::to_string(&ChapterStepDetail {
                chapter_index,
                part: Some(part),
                attempt: attempt_id,
                journal_state,
                http_status: meta
                    .as_ref()
                    .and_then(|m| m.http_status)
                    .or_else(|| err.http_status()),
                sent: meta.as_ref().and_then(|m| m.sent),
                attention_kind: Some(kind),
                total_parts,
            })
            .unwrap_or_else(|_| "{}".into());
            let _ = queue.finish_ai_step(
                job_id,
                generation,
                checkpoint_id,
                AiStepOutcome::NeedsAttention {
                    kind,
                    message: &msg,
                    retry_after_secs: None,
                    detail_json: Some(&detail),
                },
            );
            if let Some(attempt) = attempt_id {
                return anyhow::Error::new(RetryNeeded(chapter_index, RetryPart { part, attempt }));
            }
            anyhow::Error::from(err)
        }
        DirectError::ChapterValidation(_) => {
            let detail = serde_json::to_string(&ChapterStepDetail {
                chapter_index,
                attention_kind: Some(AttentionKind::AiInvalidFormat),
                total_parts,
                ..Default::default()
            })
            .unwrap_or_else(|_| "{}".into());
            let _ = queue.finish_ai_step(
                job_id,
                generation,
                checkpoint_id,
                AiStepOutcome::NeedsAttention {
                    kind: AttentionKind::AiInvalidFormat,
                    message: &msg,
                    retry_after_secs: None,
                    detail_json: Some(&detail),
                },
            );
            anyhow::Error::from(err)
        }
        DirectError::Input(_) => {
            let _ = queue.finish_ai_step(
                job_id,
                generation,
                checkpoint_id,
                AiStepOutcome::NeedsAttention {
                    kind: AttentionKind::Other,
                    message: &msg,
                    retry_after_secs: None,
                    detail_json: None,
                },
            );
            anyhow::Error::from(err)
        }
    }
}

fn retry_from_journal_or_ckpt(
    chapter_index: usize,
    journal_status: &JournalChapterStatus,
    ckpt: &CheckpointRecord,
) -> Result<RetryNeeded> {
    if let JournalChapterStatus::PendingAttempt { part, attempt, .. } = journal_status {
        return Ok(RetryNeeded(
            chapter_index,
            RetryPart {
                part: *part,
                attempt: *attempt,
            },
        ));
    }
    if let Ok(detail) = serde_json::from_str::<ChapterStepDetail>(&ckpt.detail_json)
        && let Some(retry) = detail.retry_needed()
    {
        return Ok(retry);
    }
    bail!(
        "Chapter {} has an unresolved request requiring review",
        chapter_index + 1
    )
}

fn recover_retry_from_records(
    workspace: &Path,
    job: &JobRecord,
    plan: &TranslationPlan,
    checkpoints: &[CheckpointRecord],
) -> Result<Option<RecoveredRetry>> {
    let ckpt = checkpoints.iter().rev().find(|c| {
        c.kind == crate::queue::CheckpointKind::Ai
            && matches!(
                c.state,
                CheckpointState::Uncertain
                    | CheckpointState::NeedsAttention
                    | CheckpointState::InFlight
            )
    });
    let Some(ckpt) = ckpt else {
        return Ok(None);
    };
    let detail = serde_json::from_str::<ChapterStepDetail>(&ckpt.detail_json).ok();
    let retry = detail
        .as_ref()
        .and_then(ChapterStepDetail::retry_needed)
        .or_else(|| {
            let fallback_ch = usize::try_from(ckpt.chapter_id.saturating_sub(1)).ok();
            read_journal_pending_retry(
                workspace,
                &plan.source_hash,
                &plan.target_language,
                &plan.run_id,
                fallback_ch,
            )
            .ok()
            .flatten()
        });
    let Some(retry) = retry else {
        return Ok(None);
    };
    let uncertain = job.attention_kind == Some(AttentionKind::AiUncertain)
        || matches!(
            ckpt.state,
            CheckpointState::Uncertain | CheckpointState::InFlight
        );
    Ok(Some(RecoveredRetry {
        job_id: job.id,
        job_generation: job.generation,
        retry,
        uncertain,
        attention_kind: job.attention_kind,
        source_language: plan.source_language.clone(),
        style: plan.style.clone(),
        export_epub: plan.export_epub,
        auto_audio: plan.auto_audio,
        multi_voice: plan.multi_voice,
        glossary: plan.glossary.clone(),
        run_id: plan.run_id.clone(),
    }))
}

fn read_journal_pending_retry(
    workspace: &Path,
    source_hash: &str,
    target_lang: &str,
    run_id: &str,
    chapter_hint: Option<usize>,
) -> Result<Option<RetryNeeded>> {
    let path = workspace.join("ai-trial/checkpoint.sqlite3");
    if !path.is_file() {
        return Ok(None);
    }
    let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")?;
    if !db.table_exists(None, "ai_attempts")? {
        return Ok(None);
    }
    let mut stmt = db.prepare(
        "SELECT id, chapter, name, state
         FROM ai_attempts
         WHERE book = ?1 AND language = ?2 AND run = ?3
         ORDER BY id ASC",
    )?;
    let rows = stmt
        .query_map(params![source_hash, target_lang, run_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut latest_by_unit: BTreeMap<(usize, usize), (i64, String)> = BTreeMap::new();
    for (id, chapter, name, state) in rows {
        let Some(part) = name
            .strip_prefix("translate/batch/")
            .and_then(|s| s.parse::<usize>().ok())
        else {
            continue;
        };
        let Ok(chapter_index) = usize::try_from(chapter.saturating_sub(1)) else {
            continue;
        };
        latest_by_unit.insert((chapter_index, part), (id, state));
    }

    if let Some(hint) = chapter_hint
        && let Some(((_, part), (attempt, _))) = latest_by_unit
            .iter()
            .find(|((ch, _), (_, st))| *ch == hint && st != "done")
    {
        return Ok(Some(RetryNeeded(
            hint,
            RetryPart {
                part: *part,
                attempt: *attempt,
            },
        )));
    }
    Ok(latest_by_unit
        .into_iter()
        .find(|(_, (_, st))| st != "done")
        .map(|((ch, part), (attempt, _))| RetryNeeded(ch, RetryPart { part, attempt })))
}

fn parse_attention_kind(raw: &str) -> Option<AttentionKind> {
    match raw {
        "ai_uncertain" => Some(AttentionKind::AiUncertain),
        "ai_rate_limited" => Some(AttentionKind::AiRateLimited),
        "ai_auth_failed" => Some(AttentionKind::AiAuthFailed),
        "ai_quota_exceeded" => Some(AttentionKind::AiQuotaExceeded),
        "ai_invalid_format" => Some(AttentionKind::AiInvalidFormat),
        "missing_voices" => Some(AttentionKind::MissingVoices),
        "gpu_out_of_memory" => Some(AttentionKind::GpuOutOfMemory),
        "disk_full" => Some(AttentionKind::DiskFull),
        "other" => Some(AttentionKind::Other),
        _ => None,
    }
}

fn classify_anyhow_failure(err: &anyhow::Error) -> JobFailure {
    if err.downcast_ref::<RetryNeeded>().is_some() {
        return JobFailure::ai_uncertain(err.to_string());
    }
    if err
        .chain()
        .filter_map(|e| e.downcast_ref::<std::io::Error>())
        .any(|io| io.kind() == std::io::ErrorKind::StorageFull)
    {
        return JobFailure::needs_attention(AttentionKind::DiskFull, err.to_string());
    }
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("no saved key") || lower.contains("credential") {
        return JobFailure::needs_attention(AttentionKind::AiAuthFailed, msg);
    }
    if lower.contains("disk full") || lower.contains("not enough space") {
        return JobFailure::needs_attention(AttentionKind::DiskFull, msg);
    }
    JobFailure::needs_attention(AttentionKind::Other, msg)
}
