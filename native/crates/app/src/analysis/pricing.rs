//! Offline local pricing, VND conversion, and read-only journal evidence for AI review.
//! Never sends network requests, never reads credentials, and never writes to the AI journal.
use crate::{Locale, Studio, i18n, language_name, model, studio::LANGUAGES};
use anyhow::{Result, ensure};
use reader_ai::Endpoint;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, Model, ModelRc, SharedString};
use std::{
    fs,
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};

pub(super) mod evidence;
const PRICING_FILE: &str = "ai-pricing.json";
const MAX_PRICING_BYTES: u64 = 65_536;
const MIN_TIMING_SAMPLES: usize = 3;

pub(crate) const SLOT_SOURCE: usize = 0;
pub(crate) const SLOT_PROVIDER: usize = 1;
pub(crate) const SLOT_ACTION: usize = 2;
pub(crate) const SLOT_ESTIMATE_USD: usize = 3;
pub(crate) const SLOT_ESTIMATE_VND: usize = 4;
pub(crate) const SLOT_PRICE_META: usize = 5;
pub(crate) const SLOT_FX_HINT: usize = 6;
pub(crate) const SLOT_TIME: usize = 7;
pub(crate) const SLOT_ACTUAL_USAGE: usize = 8;
pub(crate) const SLOT_ACTUAL_COST: usize = 9;
pub(crate) const SLOT_REMAINING: usize = 10;
pub(crate) const SLOT_HAS_PRIOR: usize = 11;
pub(crate) const SLOT_HAS_PUBLISHED: usize = 12;
pub(crate) const SLOT_MODE_DETAIL: usize = 13;
const SLOT_COUNT: usize = 14;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TokenCount {
    pub input: u64,
    pub output: u64,
}

impl TokenCount {
    pub(crate) fn total(self) -> u64 {
        self.input.saturating_add(self.output)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProviderKind {
    Official {
        host: &'static str,
        name: &'static str,
    },
    Custom {
        authority: String,
    },
    Unconfigured,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnitPrice {
    pub input_per_million_usd: f64,
    pub output_per_million_usd: f64,
    pub source: String,
    pub updated_date: String,
}

impl UnitPrice {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.input_per_million_usd.is_finite()
                && (0.0..=10_000.0).contains(&self.input_per_million_usd),
            "Invalid input unit price"
        );
        ensure!(
            self.output_per_million_usd.is_finite()
                && (0.0..=10_000.0).contains(&self.output_per_million_usd),
            "Invalid output unit price"
        );
        let source = self.source.trim();
        ensure!(
            !source.is_empty() && source.len() <= 200 && !source.chars().any(char::is_control),
            "Missing pricing source"
        );
        ensure!(
            is_valid_date_or_timestamp(&self.updated_date),
            "Invalid pricing date"
        );
        Ok(())
    }

    pub(crate) fn cost_usd(&self, tokens: TokenCount) -> f64 {
        (tokens.input as f64 / 1_000_000.0) * self.input_per_million_usd
            + (tokens.output as f64 / 1_000_000.0) * self.output_per_million_usd
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExchangeRate {
    pub vnd_per_usd: f64,
    pub effective_at: String,
    #[serde(default)]
    pub source: String,
}

impl ExchangeRate {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.vnd_per_usd.is_finite()
                && self.vnd_per_usd > 0.0
                && self.vnd_per_usd <= 1_000_000.0,
            "Invalid exchange rate"
        );
        ensure!(
            is_valid_date_or_timestamp(&self.effective_at),
            "Invalid exchange rate date"
        );
        let source = self.source.trim();
        ensure!(
            source.len() <= 120 && !source.chars().any(char::is_control),
            "Invalid exchange rate source"
        );
        Ok(())
    }

    pub(crate) fn convert_vnd(&self, usd: f64) -> u64 {
        if !usd.is_finite() || usd <= 0.0 {
            return 0;
        }
        (usd * self.vnd_per_usd).round().clamp(0.0, u64::MAX as f64) as u64
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavedModelPrice {
    pub endpoint: String,
    pub model: String,
    pub price: UnitPrice,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavedPricing {
    #[serde(default)]
    pub models: Vec<SavedModelPrice>,
    #[serde(default)]
    pub exchange_rate: Option<ExchangeRate>,
}

impl SavedPricing {
    pub(crate) fn load(root: &Path) -> Self {
        let Ok(file) = fs::File::open(root.join(PRICING_FILE)) else {
            return Self::default();
        };
        if !file.metadata().is_ok_and(|m| m.len() <= MAX_PRICING_BYTES) {
            return Self::default();
        }
        let Ok(mut parsed) = serde_json::from_reader::<_, Self>(BufReader::new(file)) else {
            return Self::default();
        };
        parsed.models.retain(|entry| {
            Endpoint::parse(&entry.endpoint).is_ok()
                && !entry.model.trim().is_empty()
                && entry.price.validate().is_ok()
        });
        if parsed
            .exchange_rate
            .as_ref()
            .is_some_and(|rate| rate.validate().is_err())
        {
            parsed.exchange_rate = None;
        }
        parsed
    }

    pub(crate) fn save(&self, root: &Path) -> Result<()> {
        for entry in &self.models {
            Endpoint::parse(&entry.endpoint)?;
            ensure!(
                !entry.model.trim().is_empty() && !entry.model.chars().any(char::is_control),
                "Invalid model ID"
            );
            entry.price.validate()?;
        }
        if let Some(rate) = &self.exchange_rate {
            rate.validate()?;
        }
        fs::create_dir_all(root)?;
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        {
            let mut writer = BufWriter::new(&mut file);
            serde_json::to_writer(&mut writer, self)?;
            writer.flush()?;
        }
        ensure!(
            file.as_file().metadata()?.len() <= MAX_PRICING_BYTES,
            "Pricing settings too large"
        );
        file.as_file().sync_all()?;
        file.persist(root.join(PRICING_FILE))?;
        Ok(())
    }

    pub(crate) fn find_model(&self, raw_url: &str, model_id: &str) -> Option<&UnitPrice> {
        let endpoint = Endpoint::parse(raw_url).ok()?;
        let model_id = model_id.trim();
        if model_id.is_empty() {
            return None;
        }
        self.models.iter().find_map(|entry| {
            let saved = Endpoint::parse(&entry.endpoint).ok()?;
            (saved == endpoint && entry.model.trim() == model_id).then_some(&entry.price)
        })
    }

    pub(crate) fn upsert_model(
        &mut self,
        raw_url: &str,
        model_id: &str,
        price: UnitPrice,
    ) -> Result<()> {
        let endpoint = Endpoint::parse(raw_url)?;
        let model_id = model_id.trim();
        ensure!(
            !model_id.is_empty() && !model_id.chars().any(char::is_control),
            "Invalid model ID"
        );
        price.validate()?;
        self.models.retain(|entry| {
            !Endpoint::parse(&entry.endpoint)
                .is_ok_and(|saved| saved == endpoint && entry.model.trim() == model_id)
        });
        self.models.push(SavedModelPrice {
            endpoint: raw_url.trim().to_owned(),
            model: model_id.to_owned(),
            price,
        });
        Ok(())
    }

    pub(crate) fn remove_model(&mut self, raw_url: &str, model_id: &str) -> bool {
        let Ok(endpoint) = Endpoint::parse(raw_url) else {
            return false;
        };
        let model_id = model_id.trim();
        if model_id.is_empty() {
            return false;
        }
        let before = self.models.len();
        self.models.retain(|entry| {
            !Endpoint::parse(&entry.endpoint)
                .is_ok_and(|saved| saved == endpoint && entry.model.trim() == model_id)
        });
        self.models.len() != before
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PriceOrigin {
    Draft,
    Saved,
    BuiltIn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PriceInputError {
    InvalidNumbers,
    MissingSource,
    InvalidDate,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PriceMatch {
    Matched {
        price: UnitPrice,
        origin: PriceOrigin,
    },
    Missing,
    Incomplete(PriceInputError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FxInputError {
    InvalidRate,
    InvalidDate,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FxMatch {
    Matched(ExchangeRate),
    Missing,
    Incomplete(FxInputError),
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PriceDraft<'a> {
    pub input_usd: &'a str,
    pub output_usd: &'a str,
    pub source: &'a str,
    pub updated_date: &'a str,
}

impl PriceDraft<'_> {
    pub(crate) fn is_empty(&self) -> bool {
        self.input_usd.trim().is_empty()
            && self.output_usd.trim().is_empty()
            && self.source.trim().is_empty()
            && self.updated_date.trim().is_empty()
    }

    pub(crate) fn parse(&self) -> std::result::Result<UnitPrice, PriceInputError> {
        let Some(input) = parse_usd_per_million(self.input_usd) else {
            return Err(PriceInputError::InvalidNumbers);
        };
        let Some(output) = parse_usd_per_million(self.output_usd) else {
            return Err(PriceInputError::InvalidNumbers);
        };
        let source = self.source.trim();
        if source.is_empty() || source.len() > 200 || source.chars().any(char::is_control) {
            return Err(PriceInputError::MissingSource);
        }
        let updated_date = self.updated_date.trim();
        if !is_valid_date_or_timestamp(updated_date) {
            return Err(PriceInputError::InvalidDate);
        }
        Ok(UnitPrice {
            input_per_million_usd: input,
            output_per_million_usd: output,
            source: source.to_owned(),
            updated_date: updated_date.to_owned(),
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FxDraft<'a> {
    pub vnd_per_usd: &'a str,
    pub effective_at: &'a str,
    pub source: &'a str,
}

impl FxDraft<'_> {
    pub(crate) fn is_empty(&self) -> bool {
        self.vnd_per_usd.trim().is_empty()
            && self.effective_at.trim().is_empty()
            && self.source.trim().is_empty()
    }

    pub(crate) fn parse(&self) -> std::result::Result<ExchangeRate, FxInputError> {
        let Some(rate) = parse_vnd_rate(self.vnd_per_usd) else {
            return Err(FxInputError::InvalidRate);
        };
        let effective_at = self.effective_at.trim();
        if !is_valid_date_or_timestamp(effective_at) {
            return Err(FxInputError::InvalidDate);
        }
        let source = self.source.trim();
        if source.len() > 120 || source.chars().any(char::is_control) {
            return Err(FxInputError::InvalidRate);
        }
        Ok(ExchangeRate {
            vnd_per_usd: rate,
            effective_at: effective_at.to_owned(),
            source: source.to_owned(),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RecordedUsage {
    pub run_id: String,
    pub published: bool,
    pub attempts: usize,
    pub done_attempts: usize,
    pub uncertain_attempts: usize,
    pub pending_uncertain: bool,
    pub failed_attempts: usize,
    pub missing_usage_attempts: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub input_known: usize,
    pub output_known: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReceiptEvidence {
    pub book_matches: bool,
    pub edition_matches: bool,
    pub version_matches: bool,
    pub config_matches: bool,
    pub has_uncertain: bool,
    pub verified_completed_estimate: Option<TokenCount>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RemainingPlan {
    FullEstimate(TokenCount),
    VerifiedRemaining(TokenCount),
    Indeterminate,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TimingSample {
    pub output_tokens: u64,
    pub total_ms: f64,
    pub same_provider_model: bool,
}

struct BuiltInEntry {
    host: &'static str,
    model: &'static str,
    input_per_million_usd: f64,
    output_per_million_usd: f64,
    source: &'static str,
    updated_date: &'static str,
}

// Flat standard official API rates only. Proxies, custom hosts, tiered-context
// models, and time-of-day discounted models intentionally require explicit local entry.
const BUILTIN_PRICES: &[BuiltInEntry] = &[
    BuiltInEntry {
        host: "api.openai.com",
        model: "gpt-4o-mini",
        input_per_million_usd: 0.15,
        output_per_million_usd: 0.60,
        source: "developers.openai.com/api/docs/models/gpt-4o-mini",
        updated_date: "2026-12-16",
    },
    BuiltInEntry {
        host: "api.openai.com",
        model: "gpt-4.1-mini",
        input_per_million_usd: 0.40,
        output_per_million_usd: 1.60,
        source: "developers.openai.com/api/docs/models/gpt-4.1-mini",
        updated_date: "2026-12-16",
    },
    BuiltInEntry {
        host: "api.openai.com",
        model: "gpt-4.1",
        input_per_million_usd: 2.00,
        output_per_million_usd: 8.00,
        source: "developers.openai.com/api/docs/models/gpt-4.1",
        updated_date: "2026-12-16",
    },
    BuiltInEntry {
        host: "generativelanguage.googleapis.com",
        model: "gemini-2.5-flash-lite",
        input_per_million_usd: 0.10,
        output_per_million_usd: 0.40,
        source: "ai.google.dev/gemini-api/docs/pricing",
        updated_date: "2026-12-16",
    },
];

pub(crate) fn identify_provider(raw_url: &str) -> ProviderKind {
    let Ok(endpoint) = Endpoint::parse(raw_url) else {
        return ProviderKind::Unconfigured;
    };
    let canonical = endpoint.as_str();
    let Some((scheme, rest)) = canonical.split_once("://") else {
        return ProviderKind::Unconfigured;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return ProviderKind::Unconfigured;
    }
    if scheme == "https" && !authority.contains(':') {
        let lower = authority.to_ascii_lowercase();
        let official = match lower.as_str() {
            "api.openai.com" => Some(("api.openai.com", "OpenAI")),
            "generativelanguage.googleapis.com" => {
                Some(("generativelanguage.googleapis.com", "Google Gemini"))
            }
            "api.anthropic.com" => Some(("api.anthropic.com", "Anthropic")),
            "api.deepseek.com" => Some(("api.deepseek.com", "DeepSeek")),
            "api.x.ai" => Some(("api.x.ai", "xAI")),
            _ => None,
        };
        if let Some((host, name)) = official {
            return ProviderKind::Official { host, name };
        }
    }
    ProviderKind::Custom {
        authority: authority.to_owned(),
    }
}

pub(crate) fn builtin_price(raw_url: &str, model_id: &str) -> Option<UnitPrice> {
    let ProviderKind::Official { host, .. } = identify_provider(raw_url) else {
        return None;
    };
    let model_id = model_id.trim();
    BUILTIN_PRICES.iter().find_map(|entry| {
        (entry.host == host && entry.model == model_id).then(|| UnitPrice {
            input_per_million_usd: entry.input_per_million_usd,
            output_per_million_usd: entry.output_per_million_usd,
            source: entry.source.to_owned(),
            updated_date: entry.updated_date.to_owned(),
        })
    })
}

pub(crate) fn resolve_price(
    raw_url: &str,
    model_id: &str,
    draft: PriceDraft<'_>,
    saved: &SavedPricing,
) -> PriceMatch {
    if Endpoint::parse(raw_url).is_err() || model_id.trim().is_empty() {
        return PriceMatch::Missing;
    }
    if !draft.is_empty() {
        return match draft.parse() {
            Ok(price) => PriceMatch::Matched {
                price,
                origin: PriceOrigin::Draft,
            },
            Err(err) => PriceMatch::Incomplete(err),
        };
    }
    if let Some(price) = saved.find_model(raw_url, model_id) {
        return PriceMatch::Matched {
            price: price.clone(),
            origin: PriceOrigin::Saved,
        };
    }
    if let Some(price) = builtin_price(raw_url, model_id) {
        return PriceMatch::Matched {
            price,
            origin: PriceOrigin::BuiltIn,
        };
    }
    PriceMatch::Missing
}

pub(crate) fn resolve_fx(draft: FxDraft<'_>, saved: &SavedPricing) -> FxMatch {
    if !draft.is_empty() {
        return match draft.parse() {
            Ok(rate) => FxMatch::Matched(rate),
            Err(err) => FxMatch::Incomplete(err),
        };
    }
    if let Some(rate) = &saved.exchange_rate {
        return FxMatch::Matched(rate.clone());
    }
    FxMatch::Missing
}

/// Only deduct completed work when every evidence check passes (book, edition,
/// version, and configuration match, with no uncertain attempts). Otherwise
/// report Indeterminate so prior usage is never falsely subtracted.
pub(crate) fn compute_remaining(
    full: TokenCount,
    is_continuation: bool,
    has_prior: bool,
    evidence: &ReceiptEvidence,
) -> RemainingPlan {
    if !is_continuation || !has_prior {
        return RemainingPlan::FullEstimate(full);
    }
    if evidence.book_matches
        && evidence.edition_matches
        && evidence.version_matches
        && evidence.config_matches
        && !evidence.has_uncertain
        && let Some(done) = evidence.verified_completed_estimate
    {
        return RemainingPlan::VerifiedRemaining(TokenCount {
            input: full.input.saturating_sub(done.input),
            output: full.output.saturating_sub(done.output),
        });
    }
    RemainingPlan::Indeterminate
}

/// Time estimates require comparable completed history for the exact same provider/model.
pub(crate) fn estimate_duration_seconds(
    estimated_output: u64,
    samples: &[TimingSample],
) -> Option<u64> {
    if estimated_output == 0 {
        return None;
    }
    let mut rates: Vec<f64> = samples
        .iter()
        .filter(|s| {
            s.same_provider_model
                && s.output_tokens > 0
                && s.total_ms.is_finite()
                && s.total_ms > 0.0
        })
        .map(|s| s.output_tokens as f64 / (s.total_ms / 1000.0))
        .filter(|rate| rate.is_finite() && *rate > 0.0)
        .collect();
    if rates.len() < MIN_TIMING_SAMPLES {
        return None;
    }
    rates.sort_by(f64::total_cmp);
    let mid = rates.len() / 2;
    let median = if rates.len().is_multiple_of(2) {
        (rates[mid - 1] + rates[mid]) / 2.0
    } else {
        rates[mid]
    };
    if !median.is_finite() || median <= 0.0 {
        return None;
    }
    Some((estimated_output as f64 / median).ceil().max(1.0) as u64)
}

pub(crate) fn inspect_journal_readonly(
    root: &Path,
    book_key: &str,
    target_language: &str,
) -> Result<Option<RecordedUsage>> {
    if book_key.trim().is_empty() || target_language.trim().is_empty() {
        return Ok(None);
    }
    let path = root.join("ai-trial/checkpoint.sqlite3");
    if !path.try_exists()? {
        return Ok(None);
    }
    let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_millis(20))?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")?;
    if !db.table_exists(None, "ai_attempts")? {
        return Ok(None);
    }
    let run_meta: Option<(String, bool)> = if db.table_exists(None, "native_runs")? {
        db.query_row(
            "SELECT run, published FROM native_runs WHERE book=? AND language=? ORDER BY generation DESC LIMIT 1",
            params![book_key, target_language],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
    } else {
        None
    };
    let Some((run_id, published)) = (match run_meta {
        Some(meta) => Some(meta),
        None => db
            .query_row(
                "SELECT run FROM ai_attempts WHERE book=? AND language=? ORDER BY id DESC LIMIT 1",
                params![book_key, target_language],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(|run| (run, false)),
    }) else {
        return Ok(None);
    };
    // Older journals have no unit identity. In that case keep the warning rather
    // than assuming that a later success for a different prompt resolved it.
    let unit = super::diagnostic_column(&db, "unit")?;
    let mut pending = std::collections::HashSet::new();
    let mut stmt = db.prepare(&format!(
        "SELECT state, usage, {unit} FROM ai_attempts WHERE book=? AND language=? AND run=? ORDER BY id"
    ))?;
    let mut rows = stmt.query(params![book_key, target_language, &run_id])?;
    let mut summary = RecordedUsage {
        run_id,
        published,
        ..Default::default()
    };
    while let Some(row) = rows.next()? {
        summary.attempts += 1;
        let state: String = row.get(0)?;
        if state == "uncertain" || !pending.is_empty() {
            let key: Option<String> = row.get(2)?;
            if let Some(key) = key.filter(|k| !k.is_empty()) {
                if state == "uncertain" {
                    pending.insert(key);
                } else {
                    pending.remove(&key);
                }
            } else if state == "uncertain" {
                summary.pending_uncertain = true;
            }
        }
        match state.as_str() {
            "done" => summary.done_attempts += 1,
            "uncertain" => summary.uncertain_attempts += 1,
            _ => summary.failed_attempts += 1,
        }
        let raw_usage: String = row.get(1)?;
        let meter: reader_ai::Usage = serde_json::from_str(&raw_usage).unwrap_or_default();
        if meter.input.is_none() || meter.output.is_none() {
            summary.missing_usage_attempts += 1;
        }
        if let Some(n) = meter.input {
            summary.input_tokens = summary.input_tokens.saturating_add(n);
            summary.input_known += 1;
        }
        if let Some(n) = meter.output {
            summary.output_tokens = summary.output_tokens.saturating_add(n);
            summary.output_known += 1;
        }
    }
    summary.pending_uncertain |= !pending.is_empty();
    if summary.attempts == 0 && !summary.published {
        return Ok(None);
    }
    Ok(Some(summary))
}

pub(crate) fn parse_usd_per_million(raw: &str) -> Option<f64> {
    let trimmed = raw.trim().strip_prefix('$').unwrap_or(raw.trim()).trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut sep_count = 0usize;
    for ch in trimmed.chars() {
        if ch.is_ascii_digit() {
            continue;
        }
        if ch == '.' || ch == ',' {
            sep_count += 1;
            if sep_count > 1 {
                return None;
            }
        } else {
            return None;
        }
    }
    let normalized = trimmed.replace(',', ".");
    let value: f64 = normalized.parse().ok()?;
    (value.is_finite() && (0.0..=10_000.0).contains(&value)).then_some(value)
}

pub(crate) fn parse_vnd_rate(raw: &str) -> Option<f64> {
    let mut s = raw.trim();
    for suffix in ["₫", "VND", "vnd", "Vnd"] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.trim();
        }
    }
    let compact: String = s
        .chars()
        .filter(|c| !matches!(c, ' ' | '\u{00a0}' | '\u{202f}' | '_'))
        .collect();
    if compact.is_empty() {
        return None;
    }
    let dots = compact.matches('.').count();
    let commas = compact.matches(',').count();
    let normalized = if dots > 0 && commas > 0 {
        return None;
    } else if (dots > 0 || commas > 0)
        && is_thousands_grouped(&compact, if dots > 0 { '.' } else { ',' })
    {
        compact.replace(['.', ','], "")
    } else if dots + commas <= 1 {
        compact.replace(',', ".")
    } else {
        return None;
    };
    if !normalized.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    let value: f64 = normalized.parse().ok()?;
    (value.is_finite() && value > 0.0 && value <= 1_000_000.0).then_some(value)
}

fn is_thousands_grouped(s: &str, sep: char) -> bool {
    let mut parts = s.split(sep);
    let Some(first) = parts.next() else {
        return false;
    };
    if !(1..=3).contains(&first.len()) || !first.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let rest: Vec<&str> = parts.collect();
    !rest.is_empty()
        && rest
            .iter()
            .all(|part| part.len() == 3 && part.chars().all(|c| c.is_ascii_digit()))
}

pub(crate) fn is_valid_date_or_timestamp(raw: &str) -> bool {
    let s = raw.trim();
    if s.len() < 10 || s.len() > 32 || !s.is_ascii() {
        return false;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        s[0..4].parse::<u32>(),
        s[5..7].parse::<u32>(),
        s[8..10].parse::<u32>(),
    ) else {
        return false;
    };
    if !(2000..=2100).contains(&year) || !(1..=12).contains(&month) {
        return false;
    }
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400) {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    if day == 0 || day > max_day {
        return false;
    }
    let rest = &s[10..];
    if rest.is_empty() {
        return true;
    }
    let Some(time_part) = rest.strip_prefix(' ').or_else(|| rest.strip_prefix('T')) else {
        return false;
    };
    let time_core = time_part
        .strip_suffix(" UTC")
        .or_else(|| time_part.strip_suffix('Z'))
        .unwrap_or(time_part);
    let parts: Vec<&str> = time_core.split(':').collect();
    if !matches!(parts.len(), 2 | 3) || parts.iter().any(|p| p.len() != 2) {
        return false;
    }
    let (Ok(hour), Ok(minute)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>()) else {
        return false;
    };
    let second = if parts.len() == 3 {
        match parts[2].parse::<u32>() {
            Ok(v) => v,
            Err(_) => return false,
        }
    } else {
        0
    };
    hour <= 23 && minute <= 59 && second <= 59
}

pub(crate) fn format_usd(amount: f64) -> String {
    if !amount.is_finite() || amount <= 0.0 {
        return "$0.00".into();
    }
    if amount < 0.00005 {
        return "<$0.0001".into();
    }
    if amount < 0.01 {
        return format!("${amount:.4}");
    }
    format!("${amount:.2}")
}

pub(crate) fn format_vnd(amount: u64, positive_usd: bool) -> String {
    if amount == 0 && positive_usd {
        return "<1 ₫".into();
    }
    format!("{} ₫", super::grouped(amount))
}

fn format_rate_usd(value: f64) -> String {
    if value == 0.0 {
        return "$0".into();
    }
    let formatted = if (value * 100.0).fract().abs() < 1e-6 {
        format!("{value:.2}")
    } else {
        format!("{value:.4}")
    };
    format!("${}", formatted.trim_end_matches('0').trim_end_matches('.'))
}

pub(crate) fn format_duration(seconds: u64, code: &str) -> String {
    if seconds < 60 {
        return i18n::text(code, "~{s} s", "~{s} giây").replace("{s}", &seconds.to_string());
    }
    let mins = seconds / 60;
    let rem = seconds % 60;
    if mins < 60 {
        return i18n::text(code, "~{m} min {s} s", "~{m} phút {s} giây")
            .replace("{m}", &mins.to_string())
            .replace("{s}", &rem.to_string());
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    i18n::text(code, "~{h} h {m} min", "~{h} giờ {m} phút")
        .replace("{h}", &hours.to_string())
        .replace("{m}", &rem_mins.to_string())
}

pub(crate) fn parse_grouped_u64(raw: &str) -> Option<u64> {
    let digits: String = raw
        .chars()
        .filter(|c| !matches!(c, ' ' | '\u{00a0}' | '\u{202f}'))
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

pub(crate) fn clean_source_summary(ai_file: &str) -> (String, usize) {
    let mut lines = Vec::new();
    let mut total_chapters = 0usize;
    for raw in ai_file.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let clean = line
            .split_once(" · SHA-256 ")
            .map_or(line, |(head, _)| head);
        if let Some(chapters) = clean
            .split(" · ")
            .nth(1)
            .and_then(|value| value.trim().parse::<usize>().ok())
        {
            total_chapters = total_chapters.saturating_add(chapters);
        }
        lines.push(clean);
    }
    (lines.join("\n"), total_chapters)
}

fn format_recorded_count(total: u64, known: usize, attempts: usize) -> String {
    match known {
        0 => "—".into(),
        n if n == attempts => super::grouped(total).to_string(),
        _ => format!("{}+", super::grouped(total)),
    }
}

fn mode_detail_text(code: &str, mode: i32, analysis_only: bool, same_language: bool) -> String {
    match mode {
        0 if analysis_only => i18n::text(
            code,
            "Saves character list and speaker script only. No translation and no new book published yet; clear Analysis only and continue later to finish.",
            "Chỉ lưu danh sách nhân vật và kịch bản phân vai. Chưa dịch và chưa tạo sách mới; bỏ chọn Chỉ phân tích rồi tiếp tục sau để hoàn tất.",
        )
        .into(),
        0 if same_language => i18n::text(
            code,
            "Creates an original-language edition with characters and speaker script. No translation phase.",
            "Tạo bản đọc nguyên tác kèm danh sách nhân vật và kịch bản phân vai. Không có bước dịch.",
        )
        .into(),
        0 => i18n::text(
            code,
            "Analyzes characters and dialogue, then translates into the reading language. First-time translation always includes analysis; continuing reuses verified steps.",
            "Phân tích nhân vật và lời thoại rồi dịch sang ngôn ngữ bản đọc. Lần dịch đầu luôn gồm bước phân tích; tiếp tục sẽ dùng lại các bước đã có biên nhận hợp lệ.",
        )
        .into(),
        1 if same_language => i18n::text(
            code,
            "Original edition has no translation phase. Choose a different reading language to translate again.",
            "Bản nguyên tác không có bước dịch. Hãy chọn ngôn ngữ bản đọc khác để dịch lại.",
        )
        .into(),
        1 => i18n::text(
            code,
            "Requires a finished run first (cannot replace a first translation). Reuses the saved script and creates a separate book with a new translation.",
            "Cần một lần chạy đã hoàn tất trước (không dùng thay cho lần dịch đầu tiên). Dùng lại kịch bản đã lưu và tạo sách riêng với bản dịch mới.",
        )
        .into(),
        2 => i18n::text(
            code,
            "Requires a finished run first. Reuses character prescan, reruns dialogue analysis and translation, and creates a separate book.",
            "Cần một lần chạy đã hoàn tất trước. Dùng lại bước quét nhân vật, chạy lại phân tích lời thoại và dịch rồi tạo sách riêng.",
        )
        .into(),
        3 => i18n::text(
            code,
            "Requires a finished run first. Reruns every step from scratch (prescan, analysis, and translation) and creates a separate book.",
            "Cần một lần chạy đã hoàn tất trước. Chạy lại toàn bộ từ đầu (quét nhân vật, phân tích và dịch) rồi tạo sách riêng.",
        )
        .into(),
        _ => String::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_review_slots(
    root: &Path,
    ai_file: &str,
    source_key_tagged: &str,
    ai_url: &str,
    ai_model: &str,
    est_in: &str,
    est_out: &str,
    price_draft: PriceDraft<'_>,
    price_for: &str,
    fx_draft: FxDraft<'_>,
    source_index: i32,
    target_index: i32,
    start_mode: i32,
    analysis_only: bool,
    credential: bool,
    send_address: bool,
    schema: bool,
    stream: bool,
    locale_index: i32,
) -> Vec<SharedString> {
    let code = i18n::code(locale_index);
    let mut slots = vec![SharedString::default(); SLOT_COUNT];

    let is_sample = ai_file.is_empty();
    let source_lang = if is_sample {
        "en"
    } else {
        LANGUAGES
            .get(source_index as usize)
            .copied()
            .unwrap_or("en")
    };
    let target_lang = LANGUAGES
        .get(target_index as usize)
        .copied()
        .unwrap_or("vi");
    let same_language = source_lang == target_lang;

    let (clean_source, chapter_count) = if is_sample {
        (
            i18n::text(
                code,
                "The night crossing (English sample · 1 chapter)",
                "The night crossing (Mẫu tiếng Anh · 1 chương)",
            )
            .to_owned(),
            1usize,
        )
    } else {
        clean_source_summary(ai_file)
    };
    slots[SLOT_SOURCE] = if !is_sample && chapter_count > 0 {
        format!(
            "{clean_source}\n{}",
            i18n::text(
                code,
                "Total: {n} included chapters",
                "Tổng: {n} chương được chọn",
            )
            .replace("{n}", &chapter_count.to_string())
        )
        .into()
    } else {
        clean_source.into()
    };

    let trimmed_url = ai_url.trim();
    let trimmed_model = ai_model.trim();
    let provider_label = match identify_provider(trimmed_url) {
        ProviderKind::Official { name, .. } => name.to_owned(),
        ProviderKind::Custom { authority } => authority,
        ProviderKind::Unconfigured => String::new(),
    };
    slots[SLOT_PROVIDER] = if !provider_label.is_empty() && !trimmed_model.is_empty() {
        let key_note = if credential {
            i18n::text(code, "Saved Windows key", "Khóa đã lưu trong Windows")
        } else {
            i18n::text(code, "No saved key", "Không dùng khóa đã lưu")
        };
        format!("{provider_label} · {trimmed_model} · {key_note}").into()
    } else {
        i18n::text(
            code,
            "Provider not configured yet",
            "Chưa cấu hình nhà cung cấp AI",
        )
        .into()
    };

    slots[SLOT_MODE_DETAIL] =
        mode_detail_text(code, start_mode, analysis_only, same_language).into();

    // Journal lookup (strictly read-only; only when book key is verified)
    let book_key = if is_sample {
        Some(super::BOOK)
    } else {
        source_key_tagged
            .split_once('\0')
            .filter(|(_, label)| *label == ai_file)
            .map(|(key, _)| key)
    };
    let recorded = book_key
        .and_then(|key| inspect_journal_readonly(root, key, target_lang).ok())
        .flatten();
    let has_prior = recorded.as_ref().is_some_and(|r| r.attempts > 0);
    let has_published = recorded.as_ref().is_some_and(|r| r.published);
    if has_prior {
        slots[SLOT_HAS_PRIOR] = "1".into();
    }
    if has_published {
        slots[SLOT_HAS_PUBLISHED] = "1".into();
    }

    let action_name = match start_mode {
        0 if analysis_only => i18n::text(code, "Analysis only", "Chỉ phân tích"),
        0 if has_prior => i18n::text(code, "Continue", "Tiếp tục"),
        0 => i18n::text(code, "Start or continue", "Bắt đầu hoặc tiếp tục"),
        1 => i18n::text(code, "Translate again", "Dịch lại"),
        2 => i18n::text(code, "Analyze and translate again", "Phân tích và dịch lại"),
        3 => i18n::text(code, "Run all steps again", "Chạy lại từ đầu"),
        _ => i18n::text(code, "Start or continue", "Bắt đầu hoặc tiếp tục"),
    };
    let pair = if same_language {
        format!(
            "{} ({})",
            language_name(source_lang),
            i18n::text(code, "Original only", "Chỉ nguyên tác")
        )
    } else {
        format!(
            "{} → {}",
            language_name(source_lang),
            language_name(target_lang)
        )
    };
    let address_note = if send_address && !analysis_only {
        format!(
            " · {}",
            i18n::text(
                code,
                "Includes approved address terms",
                "Kèm từ xưng hô đã duyệt"
            )
        )
    } else {
        String::new()
    };
    slots[SLOT_ACTION] = format!("{action_name} · {pair}{address_note}").into();

    let saved = SavedPricing::load(root);
    let draft_matches = price_for.is_empty()
        || price_for
            .split_once('\n')
            .is_some_and(|(u, m)| u.trim() == trimmed_url && m.trim() == trimmed_model);
    let active_price_draft = if draft_matches {
        price_draft
    } else {
        PriceDraft::default()
    };
    let price_match = resolve_price(trimmed_url, trimmed_model, active_price_draft, &saved);
    let fx_match = resolve_fx(fx_draft, &saved);

    let full_tokens = parse_grouped_u64(est_in)
        .zip(parse_grouped_u64(est_out))
        .map(|(input, output)| TokenCount { input, output });

    // Remaining work calculation (never deducts without full matching evidence)
    let proof = book_key
        .zip(recorded.as_ref())
        .filter(|_| !send_address)
        .and_then(|(book, usage)| {
            evidence::Scope {
                book,
                source: source_lang,
                target: target_lang,
                run: &usage.run_id,
                endpoint: trimmed_url,
                model: trimmed_model,
                schema,
                stream,
            }
            .check(root)
            .ok()
        });
    let evidence = ReceiptEvidence {
        book_matches: book_key.is_some(),
        edition_matches: recorded.is_some(),
        version_matches: recorded.is_some(),
        config_matches: proof.is_some(),
        has_uncertain: recorded.as_ref().is_some_and(|r| r.uncertain_attempts > 0),
        verified_completed_estimate: proof.as_ref().map(|p| p.0),
    };
    let remaining_plan =
        full_tokens.map(|full| compute_remaining(full, start_mode == 0, has_prior, &evidence));

    match &price_match {
        PriceMatch::Matched { price, origin } => {
            let origin_tag = match origin {
                PriceOrigin::Draft => i18n::text(code, "Unsaved input", "Đơn giá đang nhập"),
                PriceOrigin::Saved => i18n::text(code, "Saved locally", "Đơn giá cục bộ"),
                PriceOrigin::BuiltIn => i18n::text(code, "Reference rate", "Đơn giá tham chiếu"),
            };
            slots[SLOT_PRICE_META] = format!(
                "{} {} / {} {} · {} · {} · {origin_tag}",
                format_rate_usd(price.input_per_million_usd),
                i18n::text(code, "in/1M", "vào/1M"),
                format_rate_usd(price.output_per_million_usd),
                i18n::text(code, "out/1M", "ra/1M"),
                price.source.trim(),
                price.updated_date.trim()
            )
            .into();
            if let Some(tokens) = full_tokens {
                let usd = price.cost_usd(tokens);
                slots[SLOT_ESTIMATE_USD] = i18n::text(
                    code,
                    "Estimate: ≈ {usd} USD (whole book, selected steps)",
                    "Dự toán: ≈ {usd} USD (cả sách theo bước đã chọn)",
                )
                .replace("{usd}", &format_usd(usd))
                .into();
                match &fx_match {
                    FxMatch::Matched(fx) => {
                        let vnd = fx.convert_vnd(usd);
                        let src = if fx.source.trim().is_empty() {
                            String::new()
                        } else {
                            format!(" · {}", fx.source.trim())
                        };
                        slots[SLOT_ESTIMATE_VND] = format!(
                            "≈ {} · {} ₫/USD · {}{src}",
                            format_vnd(vnd, usd > 0.0),
                            super::grouped(fx.vnd_per_usd.round() as u64),
                            fx.effective_at.trim()
                        )
                        .into();
                    }
                    FxMatch::Missing => {
                        slots[SLOT_FX_HINT] = i18n::text(
                            code,
                            "VND conversion is hidden until you enter an exchange rate and effective date.",
                            "Chỉ quy đổi VNĐ khi có tỷ giá và thời điểm áp dụng.",
                        )
                        .into();
                    }
                    FxMatch::Incomplete(FxInputError::InvalidRate) => {
                        slots[SLOT_FX_HINT] = i18n::text(
                            code,
                            "Enter a valid VND per USD rate (for example 25500) to convert to VND.",
                            "Nhập tỷ giá VNĐ/USD hợp lệ (ví dụ 25500) để quy đổi VNĐ.",
                        )
                        .into();
                    }
                    FxMatch::Incomplete(FxInputError::InvalidDate) => {
                        slots[SLOT_FX_HINT] = i18n::text(
                            code,
                            "Enter the exchange rate effective date (YYYY-MM-DD) to convert to VND.",
                            "Nhập ngày áp dụng tỷ giá (YYYY-MM-DD) để quy đổi VNĐ.",
                        )
                        .into();
                    }
                }
            } else {
                slots[SLOT_ESTIMATE_USD] = i18n::text(
                    code,
                    "Unit price matched. Choose book files for a full-book USD estimate.",
                    "Đã khớp đơn giá. Chọn tệp sách để xem dự toán USD cho cả sách.",
                )
                .into();
            }
        }
        PriceMatch::Missing => {
            slots[SLOT_ESTIMATE_USD] =
                i18n::text(code, "No unit price available", "Chưa có thông tin đơn giá").into();
            slots[SLOT_PRICE_META] = i18n::text(
                code,
                "Add a local unit price with source and updated date below to estimate USD cost.",
                "Nhập đơn giá cục bộ kèm nguồn và ngày cập nhật bên dưới để ước tính USD.",
            )
            .into();
        }
        PriceMatch::Incomplete(err) => {
            slots[SLOT_ESTIMATE_USD] =
                i18n::text(code, "No unit price available", "Chưa có thông tin đơn giá").into();
            slots[SLOT_PRICE_META] = match err {
                PriceInputError::InvalidNumbers => i18n::text(
                    code,
                    "Enter valid input and output USD per 1M token prices to compute USD cost.",
                    "Nhập đơn giá USD/1M token đầu vào và đầu ra hợp lệ để tính chi phí USD.",
                ),
                PriceInputError::MissingSource => i18n::text(
                    code,
                    "Enter the pricing source (for example provider pricing URL) to display USD cost.",
                    "Nhập nguồn đơn giá (ví dụ trang bảng giá nhà cung cấp) để hiển thị chi phí USD.",
                ),
                PriceInputError::InvalidDate => i18n::text(
                    code,
                    "Enter the unit price updated date (YYYY-MM-DD) to display USD cost.",
                    "Nhập ngày cập nhật đơn giá (YYYY-MM-DD) để hiển thị chi phí USD.",
                ),
            }
            .into();
        }
    }

    let est_secs = proof
        .as_ref()
        .and_then(|(_, samples)| match &remaining_plan {
            Some(RemainingPlan::FullEstimate(t) | RemainingPlan::VerifiedRemaining(t)) => {
                estimate_duration_seconds(t.output, samples)
            }
            _ => None,
        });
    slots[SLOT_TIME] = match est_secs {
        Some(secs) => i18n::text(
            code,
            "Estimated time: {duration}",
            "Thời gian dự kiến: {duration}",
        )
        .replace("{duration}", &format_duration(secs, code))
        .into(),
        None => i18n::text(
            code,
            "Estimated time: unavailable (no comparable history for this model)",
            "Thời gian dự kiến: chưa có lịch sử xử lý tương đương cho mô hình này",
        )
        .into(),
    };

    if let Some(usage) = &recorded {
        let in_text = format_recorded_count(usage.input_tokens, usage.input_known, usage.attempts);
        let out_text =
            format_recorded_count(usage.output_tokens, usage.output_known, usage.attempts);
        slots[SLOT_ACTUAL_USAGE] = i18n::text(
            code,
            "Actual recorded (run {run} · {attempts} attempts: {done} done, {uncertain} uncertain, {failed} errors, {missing} missing) · In {in} / Out {out}",
            "Thực tế đã ghi nhận (lần {run} · {attempts} lần thử: {done} xong, {uncertain} chưa rõ, {failed} lỗi, {missing} thiếu số liệu) · Vào {in} / Ra {out}",
        )
        .replace("{run}", &usage.run_id)
        .replace("{attempts}", &usage.attempts.to_string())
        .replace("{done}", &usage.done_attempts.to_string())
        .replace("{uncertain}", &usage.uncertain_attempts.to_string())
        .replace("{failed}", &usage.failed_attempts.to_string())
        .replace("{missing}", &usage.missing_usage_attempts.to_string())
        .replace("{in}", &in_text)
        .replace("{out}", &out_text)
        .into();

        slots[SLOT_ACTUAL_COST] = i18n::text(
            code,
            "Incurred actual cost: unavailable (saved journal attempts do not record provider/model)",
            "Chi phí thực tế đã phát sinh: chưa tính được (nhật ký đã lưu không ghi nhà cung cấp/mô hình)",
        )
        .into();
    }

    if start_mode == 0 && has_prior {
        slots[SLOT_REMAINING] = match remaining_plan {
            Some(RemainingPlan::VerifiedRemaining(remaining)) => i18n::text(
                code,
                "Estimated remaining: ≈ {total} tokens (In {in} / Out {out})",
                "Phần còn lại dự kiến: ≈ {total} token (Vào {in} / Ra {out})",
            )
            .replace("{total}", super::grouped(remaining.total()).as_str())
            .replace("{in}", super::grouped(remaining.input).as_str())
            .replace("{out}", super::grouped(remaining.output).as_str())
            .into(),
            _ => {
                let mut msg = i18n::text(
                    code,
                    "Remaining work cannot be determined — saved receipts do not prove matching provider, model, and settings, so prior usage is not deducted.",
                    "Chưa xác định được phần còn lại — biên nhận đã lưu chưa đủ bằng chứng khớp nhà cung cấp, mô hình và cấu hình nên không trừ số đã dùng.",
                )
                .to_owned();
                if recorded.as_ref().is_some_and(|r| r.pending_uncertain) {
                    msg.push(' ');
                    msg.push_str(i18n::text(
                        code,
                        "An uncertain attempt exists and requires an explicit resend decision.",
                        "Có lần gửi chưa rõ kết quả và cần xác nhận gửi lại riêng.",
                    ));
                }
                msg.into()
            }
        };
    } else if start_mode != 0 && book_key.is_some() && !has_published {
        slots[SLOT_REMAINING] = i18n::text(
            code,
            "No completed run found for this book and reading language. Finish the first run with Start or continue before rerunning.",
            "Chưa có lần chạy hoàn tất cho sách và ngôn ngữ này. Hãy hoàn tất lần đầu bằng Bắt đầu hoặc tiếp tục trước khi chạy lại.",
        )
        .into();
    }

    slots
}

pub(super) fn bind(ui: &Studio, root: &Path) {
    // Restore saved VND exchange rate (read-only; never creates files or directories).
    let initial = SavedPricing::load(root);
    if let Some(fx) = initial.exchange_rate {
        let rate_str = if fx.vnd_per_usd.fract().abs() < 1e-6 {
            format!("{:.0}", fx.vnd_per_usd)
        } else {
            format!("{:.2}", fx.vnd_per_usd)
        };
        ui.set_ai_fx_rate(rate_str.into());
        ui.set_ai_fx_date(fx.effective_at.into());
        ui.set_ai_fx_source(fx.source.into());
    }

    let review_root = root.to_path_buf();
    ui.on_ai_review(move |texts: ModelRc<SharedString>, nums: ModelRc<i32>| {
        let text = |i: usize| texts.row_data(i).unwrap_or_default();
        let num = |i: usize| nums.row_data(i).unwrap_or_default();
        let ai_file = text(0);
        let source_key = text(1);
        let ai_url = text(2);
        let ai_model = text(3);
        let est_in = text(4);
        let est_out = text(5);
        let price_in = text(6);
        let price_out = text(7);
        let price_source = text(8);
        let price_date = text(9);
        let price_for = text(10);
        let fx_rate = text(11);
        let fx_date = text(12);
        let fx_source = text(13);

        let slots = build_review_slots(
            &review_root,
            &ai_file,
            &source_key,
            &ai_url,
            &ai_model,
            &est_in,
            &est_out,
            PriceDraft {
                input_usd: &price_in,
                output_usd: &price_out,
                source: &price_source,
                updated_date: &price_date,
            },
            &price_for,
            FxDraft {
                vnd_per_usd: &fx_rate,
                effective_at: &fx_date,
                source: &fx_source,
            },
            num(0),
            num(1),
            num(2),
            num(3) != 0,
            num(7) != 0,
            num(8) != 0,
            num(4) != 0,
            num(5) != 0,
            num(9),
        );
        model(slots)
    });

    let save_root: PathBuf = root.to_path_buf();
    let save_ui = ui.as_weak();
    ui.on_save_ai_pricing(move || {
        let Some(ui) = save_ui.upgrade() else {
            return;
        };
        let code = i18n::code(ui.global::<Locale>().get_current());
        let url = ui.get_ai_url();
        let model_id = ui.get_ai_model();
        let price_in = ui.get_ai_price_in();
        let price_out = ui.get_ai_price_out();
        let price_source = ui.get_ai_price_source();
        let price_date = ui.get_ai_price_date();
        let price_for = ui.get_ai_price_for();
        let fx_rate = ui.get_ai_fx_rate();
        let fx_date = ui.get_ai_fx_date();
        let fx_source = ui.get_ai_fx_source();

        let draft_matches = price_for.is_empty()
            || price_for
                .split_once('\n')
                .is_some_and(|(u, m)| u.trim() == url.trim() && m.trim() == model_id.trim());
        let price_draft = if draft_matches {
            PriceDraft {
                input_usd: &price_in,
                output_usd: &price_out,
                source: &price_source,
                updated_date: &price_date,
            }
        } else {
            PriceDraft::default()
        };
        let fx_draft = FxDraft {
            vnd_per_usd: &fx_rate,
            effective_at: &fx_date,
            source: &fx_source,
        };

        if price_draft.is_empty() && fx_draft.is_empty() {
            ui.set_ai_pricing_status(
                i18n::text(
                    code,
                    "Enter a unit price or exchange rate first.",
                    "Hãy nhập đơn giá hoặc tỷ giá trước.",
                )
                .into(),
            );
            return;
        }

        let mut saved = SavedPricing::load(&save_root);
        if !price_draft.is_empty() {
            if Endpoint::parse(&url).is_err() || model_id.trim().is_empty() {
                ui.set_ai_pricing_status(
                    i18n::text(
                        code,
                        "Enter a valid API base URL and Model ID before saving unit prices.",
                        "Nhập địa chỉ API và mã mô hình hợp lệ trước khi lưu đơn giá.",
                    )
                    .into(),
                );
                return;
            }
            match price_draft.parse() {
                Ok(price) => {
                    if saved.upsert_model(&url, &model_id, price).is_err() {
                        ui.set_ai_pricing_status(
                            i18n::text(
                                code,
                                "Could not validate unit price.",
                                "Đơn giá không hợp lệ.",
                            )
                            .into(),
                        );
                        return;
                    }
                }
                Err(PriceInputError::InvalidNumbers) => {
                    ui.set_ai_pricing_status(
                        i18n::text(
                            code,
                            "Enter valid input and output USD per 1M token prices to compute USD cost.",
                            "Nhập đơn giá USD/1M token đầu vào và đầu ra hợp lệ để tính chi phí USD.",
                        )
                        .into(),
                    );
                    return;
                }
                Err(PriceInputError::MissingSource) => {
                    ui.set_ai_pricing_status(
                        i18n::text(
                            code,
                            "Enter the pricing source (for example provider pricing URL) to display USD cost.",
                            "Nhập nguồn đơn giá (ví dụ trang bảng giá nhà cung cấp) để hiển thị chi phí USD.",
                        )
                        .into(),
                    );
                    return;
                }
                Err(PriceInputError::InvalidDate) => {
                    ui.set_ai_pricing_status(
                        i18n::text(
                            code,
                            "Enter the unit price updated date (YYYY-MM-DD) to display USD cost.",
                            "Nhập ngày cập nhật đơn giá (YYYY-MM-DD) để hiển thị chi phí USD.",
                        )
                        .into(),
                    );
                    return;
                }
            }
        }

        if !fx_draft.is_empty() {
            match fx_draft.parse() {
                Ok(fx) => saved.exchange_rate = Some(fx),
                Err(FxInputError::InvalidRate) => {
                    ui.set_ai_pricing_status(
                        i18n::text(
                            code,
                            "Enter a valid VND per USD rate (for example 25500) to convert to VND.",
                            "Nhập tỷ giá VNĐ/USD hợp lệ (ví dụ 25500) để quy đổi VNĐ.",
                        )
                        .into(),
                    );
                    return;
                }
                Err(FxInputError::InvalidDate) => {
                    ui.set_ai_pricing_status(
                        i18n::text(
                            code,
                            "Enter the exchange rate effective date (YYYY-MM-DD) to convert to VND.",
                            "Nhập ngày áp dụng tỷ giá (YYYY-MM-DD) để quy đổi VNĐ.",
                        )
                        .into(),
                    );
                    return;
                }
            }
        }

        match saved.save(&save_root) {
            Ok(()) => {
                ui.set_ai_price_in(Default::default());
                ui.set_ai_price_out(Default::default());
                ui.set_ai_price_source(Default::default());
                ui.set_ai_price_date(Default::default());
                ui.set_ai_price_for(Default::default());
                ui.set_ai_pricing_rev(ui.get_ai_pricing_rev().wrapping_add(1));
                ui.set_ai_pricing_status(
                    i18n::text(code, "Local pricing saved.", "Đã lưu đơn giá cục bộ.").into(),
                );
            }
            Err(_) => {
                ui.set_ai_pricing_status(
                    i18n::text(
                        code,
                        "Unable to save local pricing file.",
                        "Không thể lưu tệp đơn giá cục bộ.",
                    )
                    .into(),
                );
            }
        }
    });

    let clear_root: PathBuf = root.to_path_buf();
    let clear_ui = ui.as_weak();
    ui.on_clear_ai_pricing(move || {
        let Some(ui) = clear_ui.upgrade() else {
            return;
        };
        let code = i18n::code(ui.global::<Locale>().get_current());
        let url = ui.get_ai_url();
        let model_id = ui.get_ai_model();
        ui.set_ai_price_in(Default::default());
        ui.set_ai_price_out(Default::default());
        ui.set_ai_price_source(Default::default());
        ui.set_ai_price_date(Default::default());
        ui.set_ai_price_for(Default::default());
        ui.set_ai_fx_rate(Default::default());
        ui.set_ai_fx_date(Default::default());
        ui.set_ai_fx_source(Default::default());

        let path = clear_root.join(PRICING_FILE);
        if path.exists() {
            let mut saved = SavedPricing::load(&clear_root);
            saved.remove_model(&url, &model_id);
            saved.exchange_rate = None;
            let result = if saved.models.is_empty() {
                fs::remove_file(&path).map_err(anyhow::Error::from)
            } else {
                saved.save(&clear_root)
            };
            if result.is_err() {
                ui.set_ai_pricing_status(
                    i18n::text(
                        code,
                        "Unable to save local pricing file.",
                        "Không thể lưu tệp đơn giá cục bộ.",
                    )
                    .into(),
                );
                return;
            }
        }
        ui.set_ai_pricing_rev(ui.get_ai_pricing_rev().wrapping_add(1));
        ui.set_ai_pricing_status(
            i18n::text(
                code,
                "Saved local pricing cleared.",
                "Đã xóa đơn giá cục bộ đã lưu.",
            )
            .into(),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_provider_and_builtin_price_require_exact_host_and_model() {
        assert_eq!(
            identify_provider("https://api.openai.com/v1"),
            ProviderKind::Official {
                host: "api.openai.com",
                name: "OpenAI",
            }
        );
        assert!(builtin_price("https://api.openai.com/v1", "gpt-4.1-mini").is_some());
        assert!(builtin_price("https://api.openai.com/v1", "gpt-4.1-mini-custom").is_none());
        // Proxies, custom ports, and loopback must never inherit official provider pricing.
        assert!(builtin_price("https://proxy.example.org/v1", "gpt-4.1-mini").is_none());
        assert!(builtin_price("https://api.openai.com:8443/v1", "gpt-4.1-mini").is_none());
        assert!(builtin_price("http://127.0.0.1:8080/v1", "gpt-4.1-mini").is_none());
        assert!(builtin_price("https://api.example.org/v1", "example").is_none());
    }

    #[test]
    fn usd_requires_valid_source_and_date_and_vnd_requires_effective_date() {
        let saved = SavedPricing::default();
        // Incomplete draft must NOT silently fall back to built-in OpenAI pricing.
        assert_eq!(
            resolve_price(
                "https://api.openai.com/v1",
                "gpt-4.1-mini",
                PriceDraft {
                    input_usd: "0.50",
                    output_usd: "2.00",
                    source: "",
                    updated_date: "2026-12-16",
                },
                &saved,
            ),
            PriceMatch::Incomplete(PriceInputError::MissingSource)
        );
        assert_eq!(
            resolve_price(
                "https://api.openai.com/v1",
                "gpt-4.1-mini",
                PriceDraft {
                    input_usd: "0.50",
                    output_usd: "2.00",
                    source: "Custom sheet",
                    updated_date: "2026-02-30",
                },
                &saved,
            ),
            PriceMatch::Incomplete(PriceInputError::InvalidDate)
        );

        let PriceMatch::Matched { price, origin } = resolve_price(
            "https://api.example.org/v1",
            "custom-model",
            PriceDraft {
                input_usd: "0,50",
                output_usd: "2.00",
                source: "provider.example/pricing",
                updated_date: "2026-12-16",
            },
            &saved,
        ) else {
            panic!("expected matched draft price");
        };
        assert_eq!(origin, PriceOrigin::Draft);
        let usd = price.cost_usd(TokenCount {
            input: 200_000,
            output: 50_000,
        });
        assert!((usd - 0.20).abs() < 1e-9);
        assert_eq!(format_usd(usd), "$0.20");
        assert_eq!(format_usd(0.0012), "$0.0012");

        assert_eq!(
            resolve_fx(
                FxDraft {
                    vnd_per_usd: "25500",
                    effective_at: "",
                    source: "Vietcombank",
                },
                &saved,
            ),
            FxMatch::Incomplete(FxInputError::InvalidDate)
        );
        let FxMatch::Matched(fx) = resolve_fx(
            FxDraft {
                vnd_per_usd: "25.500",
                effective_at: "2026-12-16 09:30",
                source: "Vietcombank",
            },
            &saved,
        ) else {
            panic!("expected valid exchange rate");
        };
        assert_eq!(fx.convert_vnd(usd), 5_100);
        assert_eq!(format_vnd(fx.convert_vnd(usd), true), "5\u{202f}100 ₫");
    }

    #[test]
    fn saved_pricing_persists_atomically_and_matches_exact_normalized_endpoint() -> Result<()> {
        let dir = tempfile::tempdir()?;
        // Missing file must not create anything on load.
        let empty = SavedPricing::load(dir.path());
        assert!(empty.models.is_empty() && empty.exchange_rate.is_none());
        assert!(!dir.path().join(PRICING_FILE).exists());

        let mut saved = SavedPricing::default();
        saved.upsert_model(
            "https://proxy.example.org/v1/",
            "custom-v1",
            UnitPrice {
                input_per_million_usd: 1.25,
                output_per_million_usd: 5.0,
                source: "proxy.example.org/rates".into(),
                updated_date: "2026-12-16".into(),
            },
        )?;
        saved.exchange_rate = Some(ExchangeRate {
            vnd_per_usd: 25_400.0,
            effective_at: "2026-12-16".into(),
            source: "SBV".into(),
        });
        saved.save(dir.path())?;

        let reloaded = SavedPricing::load(dir.path());
        assert!(
            reloaded
                .find_model("https://proxy.example.org/v1", "custom-v1")
                .is_some()
        );
        assert!(
            reloaded
                .find_model("https://proxy.example.org/v1", "custom-v2")
                .is_none()
        );
        assert!(
            reloaded
                .find_model("https://other.example.org/v1", "custom-v1")
                .is_none()
        );
        assert_eq!(
            reloaded.exchange_rate.as_ref().unwrap().vnd_per_usd,
            25_400.0
        );
        Ok(())
    }

    #[test]
    fn saved_pricing_enforces_byte_limit_before_replacing_the_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(PRICING_FILE);
        let mut saved = SavedPricing::default();
        saved.upsert_model(
            "https://proxy.example.org/v1",
            "model",
            UnitPrice {
                input_per_million_usd: 1.25,
                output_per_million_usd: 5.0,
                source: "Bảng giá".into(),
                updated_date: "2026-12-16".into(),
            },
        )?;
        let padding = MAX_PRICING_BYTES as usize - serde_json::to_vec(&saved)?.len();
        saved.models[0].model.push_str(&"x".repeat(padding));
        let bytes = serde_json::to_vec(&saved)?;
        assert_eq!(bytes.len() as u64, MAX_PRICING_BYTES);
        saved.save(dir.path())?;
        assert_eq!(fs::read(&path)?, bytes);
        assert_eq!(SavedPricing::load(dir.path()), saved);

        saved.models[0].model.push('x');
        let err = saved.save(dir.path()).unwrap_err();
        assert_eq!(err.to_string(), "Pricing settings too large");
        assert_eq!(fs::read(&path)?, bytes);

        fs::write(&path, serde_json::to_vec(&saved)?)?;
        assert_eq!(SavedPricing::load(dir.path()), SavedPricing::default());
        Ok(())
    }

    #[test]
    fn remaining_estimate_never_deducts_without_complete_evidence() {
        let full = TokenCount {
            input: 10_000,
            output: 4_000,
        };
        let done = TokenCount {
            input: 3_000,
            output: 1_000,
        };
        let valid = ReceiptEvidence {
            book_matches: true,
            edition_matches: true,
            version_matches: true,
            config_matches: true,
            has_uncertain: false,
            verified_completed_estimate: Some(done),
        };
        assert_eq!(
            compute_remaining(full, true, false, &ReceiptEvidence::default()),
            RemainingPlan::FullEstimate(full)
        );
        assert_eq!(
            compute_remaining(full, false, true, &valid),
            RemainingPlan::FullEstimate(full)
        );
        assert_eq!(
            compute_remaining(full, true, true, &valid),
            RemainingPlan::VerifiedRemaining(TokenCount {
                input: 7_000,
                output: 3_000,
            })
        );

        let broken_cases = [
            ReceiptEvidence {
                book_matches: false,
                ..valid.clone()
            },
            ReceiptEvidence {
                edition_matches: false,
                ..valid.clone()
            },
            ReceiptEvidence {
                version_matches: false,
                ..valid.clone()
            },
            ReceiptEvidence {
                config_matches: false,
                ..valid.clone()
            },
            ReceiptEvidence {
                has_uncertain: true,
                ..valid.clone()
            },
            ReceiptEvidence {
                verified_completed_estimate: None,
                ..valid
            },
        ];
        for case in broken_cases {
            assert_eq!(
                compute_remaining(full, true, true, &case),
                RemainingPlan::Indeterminate
            );
        }
    }

    #[test]
    fn journal_readonly_inspection_distinguishes_actual_usage_and_never_creates_files() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        assert!(inspect_journal_readonly(dir.path(), "book-1", "vi")?.is_none());
        assert!(!dir.path().join("ai-trial").exists());

        let trial_dir = dir.path().join("ai-trial");
        fs::create_dir(&trial_dir)?;
        let journal_path = trial_dir.join("checkpoint.sqlite3");
        let db = Connection::open(&journal_path)?;
        db.execute_batch(
            "CREATE TABLE native_runs(book TEXT, language TEXT, generation INTEGER, run TEXT, prescan TEXT, analysis TEXT, mode TEXT, published INTEGER);
             CREATE TABLE ai_attempts(id INTEGER PRIMARY KEY, book TEXT, language TEXT, run TEXT, state TEXT, usage TEXT);
             INSERT INTO native_runs VALUES('book-1', 'vi', 1, 'import-1', 'import-1', 'import-1', 'Continue', 0);
             INSERT INTO ai_attempts VALUES
               (1, 'book-1', 'vi', 'import-1', 'done', '{\"input\":1200,\"output\":300}'),
               (2, 'book-1', 'vi', 'import-1', 'uncertain', '{}'),
               (3, 'book-1', 'vi', 'import-1', 'http_error', '{\"input\":500,\"output\":0}');",
        )?;
        drop(db);
        let before = fs::read(&journal_path)?;

        let usage = inspect_journal_readonly(dir.path(), "book-1", "vi")?.expect("recorded usage");
        assert_eq!(usage.run_id, "import-1");
        assert!(!usage.published);
        assert_eq!(usage.attempts, 3);
        assert_eq!(usage.done_attempts, 1);
        assert_eq!(usage.uncertain_attempts, 1);
        assert!(usage.pending_uncertain);
        assert_eq!(usage.failed_attempts, 1);
        assert_eq!(usage.missing_usage_attempts, 1);
        assert_eq!(usage.input_tokens, 1_700);
        assert_eq!(usage.output_tokens, 300);
        assert_eq!(usage.input_known, 2);
        assert_eq!(fs::read(&journal_path)?, before);

        let slots = build_review_slots(
            dir.path(),
            "The lantern.epub · 2 · 400 · SHA-256 abcdef123456…",
            "book-1\0The lantern.epub · 2 · 400 · SHA-256 abcdef123456…",
            "https://api.example.org/v1",
            "example",
            "5\u{202f}000",
            "2\u{202f}000",
            PriceDraft::default(),
            "",
            FxDraft::default(),
            1,
            0,
            0,
            false,
            false,
            false,
            false,
            false,
            0,
        );
        assert_eq!(slots[SLOT_ESTIMATE_USD], "No unit price available");
        assert_eq!(slots[SLOT_HAS_PRIOR], "1");
        assert!(slots[SLOT_ACTUAL_USAGE].contains("1\u{202f}700+"));
        assert!(slots[SLOT_REMAINING].contains("Remaining work cannot be determined"));
        Ok(())
    }

    #[test]
    fn interrupted_then_completed_keeps_billing_history_but_clears_only_the_matching_warning()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let trial = dir.path().join("ai-trial");
        fs::create_dir(&trial)?;
        let db = Connection::open(trial.join("checkpoint.sqlite3"))?;
        db.execute_batch(
            "CREATE TABLE ai_attempts(id INTEGER PRIMARY KEY, book TEXT, language TEXT, run TEXT, unit TEXT, state TEXT, usage TEXT);
             INSERT INTO ai_attempts VALUES
               (1, 'book', 'vi', 'r', 'a', 'uncertain', '{}'),
               (2, 'book', 'vi', 'r', 'b', 'done', '{}');",
        )?;
        let read = || inspect_journal_readonly(dir.path(), "book", "vi");
        assert!(read()?.unwrap().pending_uncertain);
        db.execute(
            "INSERT INTO ai_attempts VALUES(3,'book','vi','r','a','done','{}')",
            [],
        )?;
        let summary = read()?.unwrap();
        assert!(!summary.pending_uncertain);
        assert_eq!(summary.uncertain_attempts, 1);
        assert_eq!(summary.missing_usage_attempts, 3);
        db.execute(
            "INSERT INTO ai_attempts VALUES(4,'book','vi','r','a','uncertain','{}')",
            [],
        )?;
        assert!(read()?.unwrap().pending_uncertain);
        Ok(())
    }

    #[test]
    fn forecast_requires_unchanged_receipts_and_exact_api_settings() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir(root.join("ai-trial"))?;
        let db = Connection::open(root.join("ai-trial/checkpoint.sqlite3"))?;
        db.execute_batch("CREATE TABLE native_runs(book TEXT,language TEXT,generation INTEGER,run TEXT,prescan TEXT,analysis TEXT,published INTEGER);
            CREATE TABLE ai_attempts(id INTEGER PRIMARY KEY,book TEXT,language TEXT,run TEXT,unit TEXT,fingerprint TEXT,state TEXT,usage TEXT,timings TEXT,result TEXT);
            INSERT INTO native_runs VALUES('demo','vi',1,'r1','r1','r1',0);")?;
        for id in 1..=3 {
            db.execute(r#"INSERT INTO ai_attempts VALUES(?1,'demo','vi','r1',?2,'fp','done','{"input":100,"output":80}','{"total":1000}','{}')"#,params![id,format!("u{id}")])?;
        }
        let scope = evidence::Scope {
            book: "demo",
            source: "en",
            target: "vi",
            run: "r1",
            endpoint: "https://api.example.org/v1",
            model: "fixture",
            schema: false,
            stream: false,
        };
        scope.record(
            root,
            true,
            reader_pipeline::estimate::Estimate {
                input: 2000,
                output: 400,
            },
        )?;
        let review = |stream| {
            build_review_slots(
                root,
                "Book",
                "demo\0Book",
                scope.endpoint,
                scope.model,
                "5000",
                "2000",
                PriceDraft::default(),
                "",
                FxDraft::default(),
                1,
                0,
                0,
                false,
                false,
                false,
                false,
                stream,
                0,
            )
        };
        let result = review(false);
        assert!(result[SLOT_REMAINING].contains("4\u{202f}600"));
        assert!(result[SLOT_TIME].contains("20 s"));
        assert!(review(true)[SLOT_REMAINING].contains("cannot be determined"));
        db.execute("UPDATE ai_attempts SET result='changed' WHERE id=2", [])?;
        assert!(review(false)[SLOT_REMAINING].contains("cannot be determined"));
        Ok(())
    }

    #[test]
    fn time_estimate_requires_comparable_history() {
        let mismatched = [
            TimingSample {
                output_tokens: 100,
                total_ms: 1000.0,
                same_provider_model: false,
            },
            TimingSample {
                output_tokens: 100,
                total_ms: 1000.0,
                same_provider_model: false,
            },
            TimingSample {
                output_tokens: 100,
                total_ms: 1000.0,
                same_provider_model: false,
            },
        ];
        assert_eq!(estimate_duration_seconds(500, &mismatched), None);

        let too_few = [
            TimingSample {
                output_tokens: 100,
                total_ms: 2000.0,
                same_provider_model: true,
            },
            TimingSample {
                output_tokens: 200,
                total_ms: 4000.0,
                same_provider_model: true,
            },
        ];
        assert_eq!(estimate_duration_seconds(500, &too_few), None);

        let comparable = [
            TimingSample {
                output_tokens: 100,
                total_ms: 2000.0,
                same_provider_model: true,
            }, // 50 tok/s
            TimingSample {
                output_tokens: 200,
                total_ms: 2000.0,
                same_provider_model: true,
            }, // 100 tok/s
            TimingSample {
                output_tokens: 400,
                total_ms: 2000.0,
                same_provider_model: true,
            }, // 200 tok/s
        ];
        // Median = 100 tok/s -> 500 tokens => 5s
        assert_eq!(estimate_duration_seconds(500, &comparable), Some(5));
    }

    #[test]
    fn clean_source_summary_strips_sha256_and_counts_chapters() {
        let label =
            "1. Book 2.txt · 2 · 200 · SHA-256 e13c…\n2. Book 10.txt · 3 · 300 · SHA-256 f735…";
        let (clean, chapters) = clean_source_summary(label);
        assert_eq!(clean, "1. Book 2.txt · 2 · 200\n2. Book 10.txt · 3 · 300");
        assert_eq!(chapters, 5);
        assert!(!clean.contains("SHA-256"));
    }

    #[test]
    fn date_and_number_parsers_reject_malformed_inputs() {
        assert!(is_valid_date_or_timestamp("2026-12-16"));
        assert!(is_valid_date_or_timestamp("2026-12-16 09:30"));
        assert!(is_valid_date_or_timestamp("2024-02-29T23:59:59Z"));
        assert!(!is_valid_date_or_timestamp("2025-02-29"));
        assert!(!is_valid_date_or_timestamp("2026-13-01"));
        assert!(!is_valid_date_or_timestamp("today"));
        assert!(!is_valid_date_or_timestamp(""));

        assert_eq!(parse_usd_per_million("$0.15"), Some(0.15));
        assert_eq!(parse_usd_per_million("0,40"), Some(0.40));
        assert_eq!(parse_usd_per_million("-1.0"), None);
        assert_eq!(parse_usd_per_million("1e3"), None);

        assert_eq!(parse_vnd_rate("25500"), Some(25_500.0));
        assert_eq!(parse_vnd_rate("25,500 VND"), Some(25_500.0));
        assert_eq!(parse_vnd_rate("25.500 ₫"), Some(25_500.0));
        assert_eq!(parse_vnd_rate("25 500"), Some(25_500.0));
        assert_eq!(parse_vnd_rate("0"), None);
    }
}
