//! Explicit AI production from the embedded sample or a separately selected source.
//! Only the selected source goes to AI. Manual translations stay local to publication.
use super::jobs::{ContextJob, Outcome};
use anyhow::{Context, Result, ensure};
use reader_ai::{ChatClient, ChatConfig, Consent, Endpoint, ResponseMode};
use reader_pipeline::{ChapterInput, ChapterKey, ChapterOutput, Phase, Pipeline};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

mod cast;
pub(crate) mod direct;
mod pricing;
mod provider;
pub(super) use cast::CastRequest;
// Exercise historical journals in compatibility tests without exposing a send path in Studio.
#[cfg(test)]
mod continuation;
#[cfg(test)]
pub(super) use continuation::Continuation;
pub(super) fn restore_provider(ui: &super::Studio, root: &Path) {
    // Missing or corrupt preferences must never enable a credential or consent.
    let _ = provider::restore(ui, root);
}
pub(super) fn bind_pricing(ui: &super::Studio, root: &Path) {
    pricing::bind(ui, root);
}

pub const SOURCE: &str = include_str!("../../../ui/samples/en.txt");
const TITLE: &str = "The night crossing";
const BOOK: &str = "native-sample-night-crossing-v1";

struct Volume {
    source: PathBuf,
    hash: String,
}

pub struct Prepared {
    _owner: tempfile::TempDir,
    volumes: Vec<Volume>,
    previous: Option<reader_storage::Book>,
    audio_chapters: Option<Vec<i64>>,
    key: String,
    pub label: String,
    stats: reader_pipeline::estimate::BookStats,
}
fn grouped(value: u64) -> slint::SharedString {
    let digits = value.to_string();
    let mut result = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            result.push('\u{202f}');
        }
        result.push(digit);
    }
    result.into()
}

pub(crate) fn fingerprint(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}
impl Prepared {
    pub fn open(path: &Path, workspace: &Path) -> Result<Self> {
        Self::prepare(&[path.to_owned()], workspace)
    }

    pub fn series(mut paths: Vec<PathBuf>, workspace: &Path) -> Result<Self> {
        if let [only] = paths.as_slice() {
            return Self::open(only, workspace);
        }
        paths.sort_by(|a, b| {
            reader_importer::reading_order(
                &a.file_name().unwrap_or_default().to_string_lossy(),
                &b.file_name().unwrap_or_default().to_string_lossy(),
            )
            .then_with(|| a.cmp(b))
        });
        Self::prepare(&paths, workspace)
    }

    pub fn from_book(book: reader_storage::Book, workspace: &Path) -> Result<Self> {
        let staging = tempfile::tempdir_in(workspace)?;
        let paths = book.stage_sources(workspace, staging.path())?;
        let mut result = Self::prepare(&paths, workspace)?;
        result.previous = Some(book);
        Ok(result)
    }

    fn prepare(paths: &[PathBuf], workspace: &Path) -> Result<Self> {
        ensure!(!paths.is_empty(), "Choose a book");
        fs::create_dir_all(workspace)?;
        let owner = tempfile::tempdir_in(workspace)?;
        let mut volumes = Vec::new();
        let mut labels = Vec::new();
        let mut stats = reader_pipeline::estimate::BookStats::default();
        let mut seen = std::collections::BTreeSet::new();
        for (index, path) in paths.iter().enumerate() {
            let name = path.file_name().context("Missing source filename")?;
            let folder = owner.path().join(index.to_string());
            fs::create_dir(&folder)?;
            let source = folder.join(name);
            let mut input = fs::File::open(path)?;
            ensure!(input.metadata()?.is_file(), "Select a regular file");
            std::io::copy(&mut input, &mut fs::File::create_new(&source)?)?;
            let parsed = reader_importer::parse_book(&source)?;
            let chapters = parsed
                .chapters
                .iter()
                .filter(|c| c.included && !c.text.trim().is_empty())
                .collect::<Vec<_>>();
            ensure!(!chapters.is_empty(), "No readable chapters");
            for chapter in &chapters {
                stats.add_chapter(&chapter.title, &chapter.text)?;
            }
            let hash = fingerprint(&source)?;
            ensure!(seen.insert(hash.clone()), "Duplicate volume source");
            let order = if paths.len() > 1 {
                format!("{}. ", index + 1)
            } else {
                String::new()
            };
            labels.push(format!(
                "{order}{} · {} · {} · SHA-256 {}…",
                name.to_string_lossy(),
                chapters.len(),
                chapters
                    .iter()
                    .map(|c| c.text.chars().count())
                    .sum::<usize>(),
                &hash[..12]
            ));
            volumes.push(Volume { source, hash });
        }
        // Preserve every pre-series single-file receipt. An ordered series has its
        // own identity because the cast and POV can depend on earlier volumes.
        let key = if volumes.len() == 1 {
            volumes[0].hash.clone()
        } else {
            let mut hash = Sha256::new();
            hash.update(b"noveloud-series-v1\0");
            for v in &volumes {
                hash.update(v.hash.as_bytes());
            }
            format!("{:x}", hash.finalize())
        };
        Ok(Self {
            _owner: owner,
            volumes,
            previous: None,
            audio_chapters: None,
            key,
            label: labels.join("\n"),
            stats,
        })
    }

    pub(super) fn for_audio(mut self, ids: Option<&[i64]>) -> Result<Self> {
        if let Some(ids) = ids {
            ensure!(!ids.is_empty(), "No selected chapters");
            self.audio_chapters = Some(ids.to_vec());
        }
        Ok(self)
    }

    pub(super) fn show(&self, ui: &super::Studio) {
        let stats = self.stats;
        ui.on_forecast(move |source, target, mode, analysis_only| {
            use super::studio::LANGUAGES;
            use reader_pipeline::StartMode;
            let (Some(source), Some(target)) = (
                LANGUAGES.get(source as usize),
                LANGUAGES.get(target as usize),
            ) else {
                return Default::default();
            };
            let mode = match mode {
                0 => StartMode::Continue,
                1 if source != target && !analysis_only => StartMode::Translate,
                2 => StartMode::Analyze,
                3 => StartMode::All,
                _ => return Default::default(),
            };
            let cost = stats.estimate(source, target, mode, analysis_only);
            let round = |n: u64| n.div_ceil(10) * 10;
            let (input, output) = (round(cost.input), round(cost.output));
            super::TokenEstimate {
                input: grouped(input),
                output: grouped(output),
                total: grouped(input + output),
            }
        });
        ui.set_ai_series(self.volumes.len() > 1);
        ui.set_ai_source_key(format!("{}\0{}", self.key, self.label).into());
        ui.set_ai_file(self.label.clone().into());
        ui.set_ai_consent(false);
    }

    fn stage(
        &self,
        ctx: &ContextJob,
        stage: &Path,
        language: &str,
        target: &str,
    ) -> Result<PathBuf> {
        let (first, rest) = self.volumes.split_first().context("Missing first volume")?;
        let project = reader_importer::import_book(&first.source, stage, language, target)?;
        for volume in rest {
            ctx.control.checkpoint()?;
            reader_importer::append_volume(&project, &volume.source, Some(language))?;
        }
        let db = Connection::open_with_flags(
            project.join("project.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let stored = db
            .prepare("SELECT source_sha256 FROM volumes ORDER BY id")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ensure!(
            stored.iter().eq(self.volumes.iter().map(|v| &v.hash)),
            "Source changed, choose again"
        );
        if let Some(previous) = &self.previous {
            previous.verify_staged_chapters(&db)?;
        }
        Ok(project)
    }
}
#[derive(Clone, PartialEq, Eq)]
pub struct Options {
    pub endpoint: String,
    pub model: String,
    pub target: &'static str,
    pub source_language: &'static str,
    pub credential: bool,
    pub streaming: bool,
    pub analysis_only: bool,
    pub parallel: bool,
    pub send_address: bool,
    pub schema: bool,
}

// A run name alone (e.g. import-1) is shared by different books. Use the
// same composite key as the journal, including the edition, across restarts.
fn production_id(book: &str, language: &str, run: &str) -> String {
    format!("{:x}", Sha256::digest(format!("{book}\0{language}\0{run}")))
}

// Old journals must stay read-only even when a newer writer would migrate them.
fn diagnostic_column(db: &Connection, name: &'static str) -> Result<&'static str> {
    Ok(
        if db
            .prepare("SELECT 1 FROM pragma_table_info('ai_attempts') WHERE name=?")?
            .exists([name])?
        {
            name
        } else {
            "NULL"
        },
    )
}
type UsageLine = (String, i64, String);
fn history(
    root: &Path,
    en: bool,
    read: fn(&Path, bool) -> Result<Vec<UsageLine>>,
) -> Result<Vec<String>> {
    let mut rows = read(&root.join("ai-trial/checkpoint.sqlite3"), en)?;
    for file in reader_pipeline::python_checkpoints::continuation_journals(root)? {
        let id = file
            .parent()
            .and_then(Path::file_name)
            .and_then(|p| p.to_str())
            .context("Missing continuation key")?;
        for (time, seq, line) in read(&file, en)? {
            let title = if en {
                "Translation history"
            } else {
                "Lịch sử dịch"
            };
            rows.push((time, seq, format!("{title} · {}\n{line}", &id[..12])));
        }
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    Ok(rows
        .into_iter()
        .take(100)
        .map(|(_, _, line)| line)
        .collect())
}
pub fn productions(root: &Path, en: bool) -> Result<Vec<String>> {
    history(root, en, production_rows)
}
fn production_rows(path: &Path, en: bool) -> Result<Vec<UsageLine>> {
    if !path.try_exists()? {
        return Ok(vec![]);
    }
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; BEGIN;")?;
    if !db.table_exists(None, "ai_attempts")? {
        return Ok(vec![]);
    }
    // Limit the number of productions, never the attempts in one production.
    // Legacy journals have attempts without a native_runs catalog.
    let mut groups=db.prepare("SELECT book,language,run,max(id),max(created_utc) FROM ai_attempts GROUP BY book,language,run ORDER BY max(id) DESC LIMIT 100")?;
    let column = diagnostic_column(&db, "sent")?;
    let mut attempts = db.prepare(&format!(
        "SELECT state,usage,{column} FROM ai_attempts WHERE book=? AND language=? AND run=?"
    ))?;
    let mut rows = groups.query([])?;
    let mut result = vec![];
    while let Some(row) = rows.next()? {
        let book: String = row.get(0)?;
        let language: String = row.get(1)?;
        let run: String = row.get(2)?;
        let id = production_id(&book, &language, &run);
        let mut totals = [0u128; 4];
        let mut known = [0usize; 4];
        let (mut sent, mut unknown, mut missing, mut failed) = (0usize, 0usize, 0usize, 0usize);
        let mut confirmed = 0;
        let mut not_sent = 0;
        let mut entries = attempts.query(params![book, language, run])?;
        while let Some(entry) = entries.next()? {
            sent += 1;
            match entry.get::<_, Option<bool>>(2)? {
                Some(true) => confirmed += 1,
                Some(false) => not_sent += 1,
                None => (),
            }
            match entry.get::<_, String>(0)?.as_str() {
                "uncertain" => unknown += 1,
                "done" => (),
                _ => failed += 1,
            }
            let meter: reader_ai::Usage = serde_json::from_str(&entry.get::<_, String>(1)?)?;
            if meter.input.is_none() || meter.output.is_none() {
                missing += 1;
            }
            for (pos, value) in [meter.input, meter.output, meter.cached, meter.reasoning]
                .into_iter()
                .enumerate()
            {
                if let Some(n) = value {
                    totals[pos] += u128::from(n);
                    known[pos] += 1;
                }
            }
        }
        let show = |i: usize| match known[i] {
            0 => "—".to_owned(),
            n if n == sent => totals[i].to_string(),
            _ => format!("{}+", totals[i]),
        };
        let status = if en {
            format!(
                "{confirmed} sent · {not_sent} unsent · {} unknown\n{sent} attempts · {unknown} uncertain · {failed} errors · {missing} missing",
                sent - confirmed - not_sent
            )
        } else {
            format!(
                "{confirmed} đã gửi · {not_sent} chưa gửi · {} chưa rõ\n{sent} lần thử · {unknown} chưa rõ kết quả · {failed} lỗi · {missing} thiếu số liệu",
                sent - confirmed - not_sent
            )
        };
        result.push((row.get(4)?,row.get(3)?,format!(
            "#{} · {} UTC · {language} · {run}\n{status}\nIn {}  Out {}  Cache {}  Reasoning {}",
            &id[..12],
            row.get::<_, String>(4)?,
            show(0),
            show(1),
            show(2),
            show(3)
        )));
    }
    Ok(result)
}

#[cfg(test)]
pub fn usage(root: &Path) -> Result<Vec<String>> {
    usage_localized(root, true)
}

pub fn usage_localized(root: &Path, en: bool) -> Result<Vec<String>> {
    history(root, en, attempt_rows)
}
fn attempt_rows(path: &Path, en: bool) -> Result<Vec<UsageLine>> {
    if !path.try_exists()? {
        return Ok(vec![]);
    }
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("PRAGMA query_only=ON;PRAGMA trusted_schema=OFF;")?;
    if !db.table_exists(None, "ai_attempts")? {
        return Ok(vec![]);
    }
    let columns = [
        "sent",
        "http_status",
        "failure_code",
        "timings",
        "repair_of",
    ]
    .into_iter()
    .map(|c| diagnostic_column(&db, c))
    .collect::<Result<Vec<_>>>()?
    .join(",");
    let mut stmt=db.prepare(&format!("SELECT id,created_utc,book,language,chapter,name,state,usage,run,{columns} FROM ai_attempts ORDER BY id DESC LIMIT 100"))?;
    let mut rows = stmt.query([])?;
    let mut result = vec![];
    while let Some(row) = rows.next()? {
        let meter: reader_ai::Usage = serde_json::from_str(&row.get::<_, String>(7)?)?;
        let show = |n: Option<u64>| n.map(|v| v.to_string()).unwrap_or_else(|| "—".into());
        let send = match (row.get::<_, Option<bool>>(9)?, en) {
            (Some(true), true) => "Sent",
            (Some(false), true) => "Unsent",
            (None, true) => "Send unknown",
            (Some(true), false) => "Đã gửi",
            (Some(false), false) => "Chưa gửi",
            (None, false) => "Chưa rõ đã gửi",
        };
        let http = show(row.get::<_, Option<u16>>(10)?.map(u64::from));
        let failure = row
            .get::<_, Option<String>>(11)?
            .and_then(|s| {
                serde_json::from_value::<reader_ai::FailureCode>(serde_json::Value::String(s)).ok()
            })
            .map_or_else(String::new, |code| format!(" · {code:?}"));
        let repair = row
            .get::<_, Option<i64>>(13)?
            .map_or_else(String::new, |id| {
                if en {
                    format!(" · Script repair for #{id}")
                } else {
                    format!(" · Sửa kịch bản cho #{id}")
                }
            });
        let times = row
            .get::<_, Option<String>>(12)?
            .and_then(|s| serde_json::from_str::<reader_ai::Timings>(&s).ok())
            .unwrap_or_default();
        let ms = |v: Option<f64>| v.map_or_else(|| "—".into(), |v| format!("{v:.0} ms"));
        let connections = times
            .connection_attempts
            .filter(|&n| n > 1)
            .map(|n| {
                if en {
                    format!(" · {n} connection attempts")
                } else {
                    format!(" · {n} lần kết nối")
                }
            })
            .unwrap_or_default();
        let labels = if en {
            ["Headers", "First token", "Receive", "Decode", "Total"]
        } else {
            ["Phản hồi", "Token đầu", "Nhận", "Giải mã", "Tổng"]
        };
        let timing = labels
            .into_iter()
            .zip([
                times.headers,
                times.first_token,
                times.receive,
                times.decode,
                times.total,
            ])
            .map(|(s, v)| format!("{s} {}", ms(v)))
            .collect::<Vec<_>>()
            .join(" · ");
        result.push((row.get(1)?,row.get(0)?,format!(
            "#{} · {} UTC · {} · {} · {} · {} · {} · {}\nIn {}  Out {}  Cache {}  Reasoning {}\n{send} · HTTP {http}{failure}{repair}{connections}\n{timing}",
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            &production_id(
                &row.get::<_, String>(2)?,
                &row.get::<_, String>(3)?,
                &row.get::<_, String>(8)?
            )[..12],
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, String>(8)?,
            show(meter.input),
            show(meter.output),
            show(meter.cached),
            show(meter.reasoning)
        )));
    }
    Ok(result)
}

impl Options {
    pub(super) fn from_ui(ui: &super::Studio) -> Self {
        let language = |index: i32| super::studio::LANGUAGES[index as usize];
        Self {
            endpoint: ui.get_ai_url().trim().into(),
            model: ui.get_ai_model().trim().into(),
            target: language(ui.get_target_index()),
            source_language: language(ui.get_source_index()),
            credential: ui.get_ai_credential(),
            streaming: ui.get_ai_stream(),
            analysis_only: ui.get_analysis_only(),
            parallel: ui.get_parallel_translation(),
            send_address: ui.get_copy_directions() && ui.get_send_address(),
            schema: ui.get_ai_schema(),
        }
    }

    fn config(&self) -> Result<ChatConfig> {
        let endpoint = Endpoint::parse(&self.endpoint)?;
        let mut config = ChatConfig::new(endpoint.clone(), self.model.trim());
        config.streaming = self.streaming;
        if self.schema {
            config.mode = ResponseMode::JsonSchema;
        }
        Ok(config)
    }
    fn secret(&self) -> Result<String> {
        let key = if self.credential {
            #[cfg(windows)]
            {
                use reader_history::credentials::{WindowsCredentialManager, get_secret};
                let account = provider::account(&self.endpoint)?;
                let secret = get_secret(&WindowsCredentialManager, &account)?;
                ensure!(!secret.is_empty(), "No saved key for this URL");
                secret
            }
            #[cfg(not(windows))]
            anyhow::bail!("Windows Credential Manager required")
        } else {
            String::new()
        };
        Ok(key)
    }
    pub(super) fn client(&self, ctx: &ContextJob) -> Result<(ChatClient, Endpoint)> {
        let mut config = self.config()?;
        let control = ctx.control.clone();
        config.reconnect = Some(Box::new(move || control.wait_for_ai_retry()));
        let control = ctx.control.clone();
        if control.can_resend_ai() {
            let tx = ctx.tx.clone();
            config.resend_interrupted = Some(Box::new(move || {
                if !control.reserve_ai_resend() {
                    return false;
                }
                if let Some(tx) = &tx {
                    tx.send(crate::Event::AiResending);
                }
                control.wait_for_ai_retry()
            }));
        }
        let endpoint = config.endpoint.clone();
        let key = self.secret()?;
        let client = ChatClient::new(config, Some(&key))?;
        drop(key);
        Ok((client, endpoint))
    }

    #[cfg(test)]
    pub fn run(
        &self,
        ctx: &ContextJob,
        retry: Option<reader_pipeline::Retry>,
        prepared: Option<&Prepared>,
        mode: reader_pipeline::StartMode,
        copy_from: Option<&reader_storage::Book>,
    ) -> Result<Outcome> {
        self.produce(ctx, retry, prepared, mode, copy_from, None)
    }

    pub fn produce(
        &self,
        ctx: &ContextJob,
        retry: Option<reader_pipeline::Retry>,
        prepared: Option<&Prepared>,
        mode: reader_pipeline::StartMode,
        copy_from: Option<&reader_storage::Book>,
        directions_from: Option<&reader_storage::Book>,
    ) -> Result<Outcome> {
        ctx.control.checkpoint()?;
        fs::create_dir_all(&ctx.workspace)?;
        let stage = tempfile::tempdir_in(&ctx.workspace)?;
        let (project, book, run, language) = if let Some(file) = prepared {
            let project = file.stage(ctx, stage.path(), self.source_language, self.target)?;
            (project, file.key.as_str(), "import-1", self.source_language)
        } else {
            let source = stage.path().join(format!("{TITLE}.txt"));
            fs::write(&source, SOURCE)?;
            (
                reader_importer::import_book(&source, stage.path(), "en", self.target)?,
                BOOK,
                "trial-1",
                "en",
            )
        };
        let mut db = Connection::open(project.join("project.db"))?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
        let mut chapters=db.prepare("SELECT id,CASE WHEN (SELECT count(*) FROM volumes)>1 THEN printf('[%d] %s', volume_id, title) ELSE title END,text FROM active_chapters WHERE included=1 AND trim(text)<>'' ORDER BY volume_id,id")?.query_map([],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        ensure!(!chapters.is_empty(), "Empty book");
        // Keep the imported book intact. Only the selected original IDs enter AI
        // requests, with a distinct checkpoint identity for each subset.
        let subset_key;
        let book = if let Some(ids) = prepared.and_then(|p| p.audio_chapters.as_ref()) {
            let original_count = chapters.len();
            let selected = ids
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>();
            chapters.retain(|(id, _, _)| selected.contains(id));
            ensure!(
                chapters.iter().map(|c| c.0).eq(ids.iter().copied()),
                "Chapter selection changed"
            );
            if chapters.len() != original_count {
                subset_key = reader_ai::fingerprint(&[
                    serde_json::json!("audio-chapters-v1"),
                    serde_json::json!(book),
                    serde_json::json!(ids),
                ])?;
                subset_key.as_str()
            } else {
                book
            }
        } else {
            book
        };
        let count = chapters.len();

        ensure!(
            (copy_from.is_none() && directions_from.is_none()) || !self.analysis_only,
            "Cannot copy edits during analysis only"
        );
        let edits = copy_from
            .map(|previous| previous.translation_edits(&ctx.workspace, &db))
            .transpose()
            .context(ctx.local(
                "Không thể chép bản dịch sửa tay",
                "Cannot copy manual translations",
            ))?;
        let directions = directions_from
            .map(|b| b.direction_edits(&ctx.workspace, &db))
            .transpose()?;
        if self.send_address {
            directions
                .as_ref()
                .context("Select a book with approved address terms")?
                .validate_for_translation()?;
        }
        let casts = directions_from
            .map(|b| super::local::SavedCasts::read(&ctx.workspace, b))
            .transpose()?;
        let root = ctx.workspace.join("ai-trial");
        fs::create_dir_all(&root)?;
        let guard = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("production.lock"))?;
        guard
            .try_lock()
            .context("Another Native production is running")?;
        let mut pipeline = Pipeline::open(root.join("checkpoint.sqlite3"))?;
        let (client, endpoint) = self.client(ctx)?;
        let consent = Consent::confirmed(endpoint, book, self.target)?;
        ensure!(
            mode == reader_pipeline::StartMode::Continue || retry.is_none(),
            "A retry requires Continue"
        );
        ensure!(
            mode != reader_pipeline::StartMode::Translate || language != self.target,
            "Original edition has no translation phase"
        );
        ensure!(
            !self.analysis_only || mode == reader_pipeline::StartMode::Continue,
            "Use Continue for analysis only"
        );
        let run = pipeline.begin_production(book, self.target, run, mode)?;
        // A missing optional forecast must never change a successful production into a retry.
        let remember_forecast = || {
            if let Some(file) = prepared
                && !self.send_address
                && mode == reader_pipeline::StartMode::Continue
            {
                let scope = pricing::evidence::Scope {
                    book,
                    source: language,
                    target: self.target,
                    run: &run,
                    endpoint: &self.endpoint,
                    model: &self.model,
                    schema: self.schema,
                    stream: self.streaming,
                };
                let _ = scope.record(
                    &ctx.workspace,
                    self.analysis_only,
                    file.stats
                        .estimate(language, self.target, mode, self.analysis_only),
                );
            }
        };
        let mut incoming = 0;
        let mut outgoing = 0;
        let mut cached = 0;
        let mut reasoning = 0;
        let mut missing = 0;
        let mut reused = 0;
        let inputs: Vec<_> = chapters
            .into_iter()
            .map(|(id, title, source)| ChapterInput {
                key: ChapterKey {
                    book: book.into(),
                    run: run.clone(),
                    chapter: id,
                    target_language: self.target.into(),
                },
                title: if prepared.is_none() {
                    TITLE.into()
                } else {
                    title
                },
                source,
                source_language: language.into(),
                registry: vec![],
                edits: vec![],
                address_preferences: directions
                    .as_ref()
                    .filter(|_| self.send_address)
                    .map_or_else(Vec::new, |d| d.preferences(id)),
            })
            .collect();
        let progress = |index: usize, phase| {
            let (progress, vi, en) = match phase {
                Phase::Prescan => (0.1, "Quét nhân vật", "Scanning characters"),
                Phase::Analysis => (0.3, "Phân tích lời thoại", "Analyzing dialogue"),
                Phase::Reconciliation => (0.5, "Đối chiếu nhân vật", "Reconciling speakers"),
                Phase::Translation { .. } => (0.7, "Dịch chương", "Translating"),
                Phase::Publish => (0.95, "Lưu bản đọc", "Saving the edition"),
            };
            ctx.progress(
                (index as f32 + progress) / count as f32,
                format!("{} / {} · {}", index + 1, count, ctx.local(vi, en)),
            );
            ctx.control.checkpoint().is_err()
        };
        if self.analysis_only {
            let Some(receipts) =
                pipeline.analyze_volume(&inputs, &client, &consent, retry, progress)?
            else {
                return Ok(Outcome::Cancelled);
            };
            remember_forecast();
            let sent = receipts.iter().filter(|r| !r.reused).count();
            return Ok(Outcome::Inspection(ctx.local("Đã lưu kịch bản · {sent} phản hồi mới. Bỏ chọn Chỉ phân tích rồi tiếp tục để hoàn tất sách.", "Script saved · {sent} new replies. Clear Analysis only and continue to finish the book.").replace("{sent}",&sent.to_string())));
        }
        let output = if self.parallel {
            pipeline.run_parallel(&inputs, &client, &consent, retry, progress)?
        } else {
            pipeline.run_volume(&inputs, &client, &consent, retry, progress)?
        };
        let Some(output) = output else {
            return Ok(Outcome::Cancelled);
        };
        ctx.control.checkpoint()?;
        if let (Some(previous), Some(edits)) = (copy_from, &edits) {
            ensure!(
                previous.translation_edits(&ctx.workspace, &db)? == *edits,
                "Manual translations changed during production"
            );
        }
        if let (Some(previous), Some(saved)) = (directions_from, &directions) {
            ensure!(
                previous.direction_edits(&ctx.workspace, &db)? == *saved,
                "Directions changed during production"
            );
        }
        let tx = db.transaction()?;
        tx.execute("INSERT INTO settings(name,value) VALUES('native_workspace','analysis-v1'),('native_production',?)",[production_id(book,self.target,&run)])?;
        let mut published = BTreeMap::new();
        for (input, chapter) in inputs.iter().zip(output) {
            for r in &chapter.receipts {
                if r.reused {
                    reused += 1;
                    continue;
                }
                cached += r.usage.cached.unwrap_or_default();
                reasoning += r.usage.reasoning.unwrap_or_default();
                incoming += r.usage.input.unwrap_or(0);
                outgoing += r.usage.output.unwrap_or(0);
                if r.usage.input.is_none() || r.usage.output.is_none() {
                    missing += 1;
                }
            }
            store_chapter(
                &tx,
                &mut published,
                input.key.chapter,
                &input.source,
                language,
                self.target,
                chapter,
            )?;
        }
        drop(published);
        let copied = if let Some(edits) = edits {
            let count = edits.wording.len();
            let mut update = tx.prepare(
                "UPDATE translations SET edited=? WHERE language=? AND edited IS NULL
                 AND span=(SELECT id FROM spans WHERE chapter=? AND start=? AND end=?)",
            )?;
            for ((chapter, start, end), text) in edits.wording {
                ensure!(
                    update.execute(params![text, self.target, chapter, start, end])? == 1,
                    "{} {chapter} · {start}–{end}",
                    ctx.local(
                        "Ranh giới đoạn đã đổi ở chương",
                        "Passage boundaries changed in chapter"
                    )
                );
            }
            tx.execute(
                "INSERT INTO settings(name,value) VALUES('native_edits_from',?)",
                [edits.production],
            )?;
            count
        } else {
            0
        };
        let transferred = directions.as_ref().map(|d| d.apply(&tx)).transpose()?;
        ctx.control.checkpoint()?;
        tx.commit()?;
        db.close().map_err(|(_, e)| e)?;
        let library = ctx.workspace.join("Books");
        fs::create_dir_all(&library)?;
        let path = library.join(project.file_name().context("Missing project name")?);
        ensure!(!path.try_exists()?, "Destination already exists");
        if let (Some(previous), Some(saved)) = (directions_from, casts) {
            let _lease = super::voices::lease(&ctx.workspace, true)?;
            ensure!(
                super::local::SavedCasts::read(&ctx.workspace, previous)? == saved,
                "Cast changed during production"
            );
            saved.publish(&ctx.workspace, &project, &path)?;
        } else {
            fs::rename(project, &path)?;
        }
        pipeline.mark_published()?;
        remember_forecast();
        let mut summary = ctx.local(
            "Phản hồi hợp lệ · {incoming} vào / {outgoing} ra · cache {cached} · reasoning {reasoning} · thiếu {missing} · dùng lại {reused}",
            "Accepted replies · {incoming} in / {outgoing} out · cache {cached} · reasoning {reasoning} · {missing} missing · {reused} reused",
        ).replace("{incoming}",&incoming.to_string()).replace("{outgoing}",&outgoing.to_string())
            .replace("{cached}",&cached.to_string()).replace("{reasoning}",&reasoning.to_string())
            .replace("{missing}",&missing.to_string()).replace("{reused}",&reused.to_string());
        if copied > 0 {
            let label = ctx
                .local(
                    "Đã chép {copied} bản dịch sửa tay",
                    "Copied {copied} manual translations",
                )
                .replace("{copied}", &copied.to_string());
            summary = format!("{label} · {summary}");
        }
        if let Some(n) = transferred {
            let label = ctx
                .local(
                    "Đã chép phân vai và {n} chỉnh sửa",
                    "Copied cast and {n} direction edits",
                )
                .replace("{n}", &n.to_string());
            summary = format!("{label} · {summary}");
        }
        Ok(Outcome::Analyzed(path, summary))
    }
}

struct PublishedCharacter {
    profile: reader_script::identities::Character,
    row_id: i64,
    last_chapter: i64,
}

fn store_chapter(
    tx: &rusqlite::Transaction<'_>,
    published: &mut BTreeMap<String, PublishedCharacter>,
    id: i64,
    original: &str,
    source_language: &str,
    target: &str,
    chapter: ChapterOutput,
) -> Result<()> {
    // Only return the cache after the entire chapter has been stored successfully.
    let mut identities = std::mem::take(published);
    ensure!(!chapter.passages.is_empty(), "Empty analysis");
    let chars = reader_core::Source::new(original);
    for character in chapter.registry {
        if let Some(previous) = identities.get_mut(&character.id)
            && previous.profile == character
        {
            previous.last_chapter = id;
            continue;
        }
        tx.prepare_cached(
            "INSERT INTO characters(name,public_id,novel_id,gender,traits)
             SELECT ?,?,value,?,? FROM settings WHERE name='novel_id'
             ON CONFLICT(public_id) DO UPDATE SET
             name=excluded.name,gender=excluded.gender,traits=excluded.traits",
        )?
        .execute(params![
            character.canonical_name,
            character.id,
            character.gender,
            character.traits
        ])?;
        let character_id: i64 = tx
            .prepare_cached("SELECT id FROM characters WHERE public_id=?")?
            .query_row([&character.id], |r| r.get(0))?;
        for name in std::iter::once(&character.canonical_name).chain(&character.aliases) {
            let clean = name.trim();
            tx.prepare_cached(
                "INSERT OR IGNORE INTO aliases(name,folded,character) VALUES(?,?,?)",
            )?
            .execute(params![clean, reader_script::casefold(clean), character_id])?;
        }
        identities.insert(
            character.id.clone(),
            PublishedCharacter {
                profile: character,
                row_id: character_id,
                last_chapter: id,
            },
        );
    }
    // Chapter IDs are unique within this publication. Evict absent roles before
    // resolving speakers and listeners so only the current registry can match.
    identities.retain(|_, entry| entry.last_chapter == id);
    let pov = &chapter.passages[0].pov;
    tx.prepare_cached(
        "INSERT INTO chapter_povs(chapter,pov_type,pov_character_id) VALUES (?,?,?)",
    )?
    .execute(params![
        id,
        serde_json::to_value(pov.pov_type)?.as_str(),
        pov.pov_character_id
    ])?;
    let mut insert_span = tx.prepare_cached(
        "INSERT INTO spans(chapter,start,end,role,character,addressee_kind,addressee,
                           segment_type,speaker_id,emotion,pov_type,pov_character_id)
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
    )?;
    let mut next = 0;
    for row in &chapter.passages {
        ensure!(
            row.start == next && chars.range(row.start, row.end) == Some(&row.source),
            "Analysis changed the source"
        );
        next = row.end;
        let character = identities.get(&row.speaker_id).map(|entry| entry.row_id);
        let role = if character.is_some() {
            "character"
        } else {
            match row.speaker_id.as_str() {
                "SYS_EXTRA_FEMALE" => "extra_female",
                "SYS_EXTRA_MALE" => "extra_male",
                "SYS_CROWD" => "crowd",
                "SYS_NARRATOR" => "narrator",
                _ => anyhow::bail!("Unresolved character"),
            }
        };
        let listener = row
            .addressee_id
            .as_ref()
            .and_then(|id| identities.get(id))
            .map(|entry| entry.row_id);
        let listener_kind = serde_json::to_value(row.addressee_kind)?;
        let pov = serde_json::to_value(row.pov.pov_type)?;
        let segment = serde_json::to_value(row.segment_type)?;
        insert_span.execute(params![
            id,
            i64::try_from(row.start)?,
            i64::try_from(row.end)?,
            role,
            character,
            listener_kind.as_str(),
            listener,
            segment.as_str(),
            row.speaker_id,
            row.emotion,
            pov.as_str(),
            row.pov.pov_character_id
        ])?;
        if target != source_language {
            let span_id = tx.last_insert_rowid();
            tx.prepare_cached(
                "INSERT INTO translation_origins(span,language,origin) VALUES (?,?,'generated')",
            )?
            .execute(params![span_id, target])?;
            tx.prepare_cached(
                "INSERT INTO translations(span,language,generated,stale) VALUES (?,?,?,?)",
            )?
            .execute(params![span_id, target, row.translation, row.needs_review])?;
        }
    }
    ensure!(next == original.chars().count(), "Incomplete analysis");
    *published = identities;
    Ok(())
}

#[cfg(test)]
mod publication_tests;
