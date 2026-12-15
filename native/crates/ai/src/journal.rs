use crate::{
    AiError, AttemptMetadata, ChatClient, Consent, FailureCode, Prompt, Result, Usage, elapsed_ms,
    fingerprint, repair::Repair, schema,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions, TryLockError},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Scope a logical unit to its edition, production, chapter and operation.
/// Continue must use the same run ID. An intentional rerun gets a new run ID.
#[derive(Clone, Copy)]
pub struct Unit<'a> {
    pub book: &'a str,
    pub language: &'a str,
    pub run: &'a str,
    pub chapter: i64,
    pub name: &'a str,
}
impl Unit<'_> {
    fn key(&self) -> Result<String> {
        if [self.book, self.language, self.run, self.name]
            .iter()
            .any(|v| v.trim().is_empty())
        {
            return Err(AiError::Input("empty unit identifier"));
        }
        fingerprint(&[
            self.book.into(),
            self.language.into(),
            self.run.into(),
            self.chapter.into(),
            self.name.into(),
        ])
    }
}
#[derive(Debug)]
pub struct Completion {
    pub value: Value,
    pub usage: Usage,
    pub attempt: i64,
    pub reused: bool,
}
#[derive(Debug)]
pub struct Attempt {
    pub id: i64,
    pub chapter: i64,
    pub name: String,
    pub state: String,
    pub usage: Usage,
}

/// Independent native SQLite journal in a disposable library copy. Keep it through restarts.
/// Use one handle per worker thread. The OS lock is released on process exit.
pub struct Journal {
    db: Connection,
    locks: PathBuf,
}
impl Journal {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut db = Connection::open(path.as_ref())?;
        db.busy_timeout(Duration::from_secs(5))?;
        let path = path.as_ref().canonicalize()?;
        let mut filename = path
            .file_name()
            .ok_or(AiError::Input("journal must have a filename"))?
            .to_os_string();
        filename.push(".locks");
        let locks = path.with_file_name(filename);
        // A misconfigured journal path must never extend an existing project or token database.
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let app_id: i64 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
        const JOURNAL_ID: i64 = 0x52414934;
        if app_id != JOURNAL_ID {
            let existing: bool =
                tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                    r.get(0)
                })?;
            if app_id != 0 || existing {
                return Err(AiError::Input("expected a dedicated native AI journal"));
            }
            tx.pragma_update(None, "application_id", JOURNAL_ID)?;
            tx.execute_batch("CREATE TABLE ai_attempts(
                id INTEGER PRIMARY KEY AUTOINCREMENT, unit TEXT NOT NULL, fingerprint TEXT NOT NULL,
                book TEXT NOT NULL, language TEXT NOT NULL, run TEXT NOT NULL, chapter INTEGER NOT NULL, name TEXT NOT NULL,
                state TEXT NOT NULL CHECK(state IN ('uncertain','done','http_error','invalid')),
                result TEXT, usage TEXT NOT NULL DEFAULT '{}', created_utc TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
            CREATE INDEX ai_attempts_by_unit ON ai_attempts(unit,id);
            CREATE INDEX ai_attempts_by_run ON ai_attempts(book,language,run,id);")?;
        } else {
            tx.prepare("SELECT id,unit,fingerprint,state,result,usage,book,language,run,chapter,name FROM ai_attempts LIMIT 0")?;
        }
        // Existing native journals predate metering metadata. Add nullable
        // columns transactionally and leave legacy values unknown; zero/false
        // would incorrectly claim that no request or elapsed time occurred.
        let columns = tx
            .prepare("PRAGMA table_info(ai_attempts)")?
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (name, declaration) in [
            ("sent", "INTEGER CHECK(sent IN (0,1))"),
            ("http_status", "INTEGER"),
            ("failure_code", "TEXT"),
            ("timings", "TEXT"),
            ("repair_draft", "TEXT"),
            ("repair_digest", "TEXT"),
            ("repair_of", "INTEGER"),
        ] {
            if !columns.iter().any(|c| c == name) {
                tx.execute_batch(&format!(
                    "ALTER TABLE ai_attempts ADD COLUMN {name} {declaration}"
                ))?;
            }
        }
        tx.commit()?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")?;
        std::fs::create_dir_all(&locks)?;
        Ok(Self { db, locks })
    }
    fn lock(&self, key: &str) -> Result<File> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.locks.join(key))?;
        file.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => AiError::Busy,
            TryLockError::Error(io) => AiError::Io(io),
        })?;
        Ok(file)
    }
    /// Ordered local attempt history, including incomplete or missing provider meters.
    pub fn history(&self, unit: Unit<'_>) -> Result<Vec<Attempt>> {
        self.attempts(
            "SELECT id,chapter,name,state,usage FROM ai_attempts WHERE unit=? ORDER BY id",
            [unit.key()?],
        )
    }
    /// All attempts in this production and edition, including failures and explicitly approved retries.
    pub fn run_history(&self, book: &str, language: &str, run: &str) -> Result<Vec<Attempt>> {
        self.attempts("SELECT id,chapter,name,state,usage FROM ai_attempts WHERE book=? AND language=? AND run=? ORDER BY id",[book,language,run])
    }
    /// Read safe metering diagnostics without changing the legacy history API.
    /// Legacy rows and unfinished stages have nullable values, never fabricated
    /// zero timings or an assumed send. A missing attempt returns None.
    pub fn metadata(&self, attempt: i64) -> Result<Option<AttemptMetadata>> {
        let raw = self
            .db
            .query_row(
                "SELECT sent,http_status,failure_code,timings FROM ai_attempts WHERE id=?",
                [attempt],
                |r| {
                    Ok((
                        r.get::<_, Option<bool>>(0)?,
                        r.get::<_, Option<u16>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .optional()?;
        raw.map(|(sent, http_status, failure, timings)| {
            Ok(AttemptMetadata {
                sent,
                http_status,
                failure_code: failure
                    .map(|code| serde_json::from_value(Value::String(code)))
                    .transpose()
                    .map_err(|_| AiError::Invalid("corrupt saved failure code"))?,
                timings: timings
                    .map(|raw| serde_json::from_str(&raw))
                    .transpose()
                    .map_err(|_| AiError::Invalid("corrupt saved request timings"))?
                    .unwrap_or_default(),
            })
        })
        .transpose()
    }
    // An interrupted repair stays a repair on the next explicit approval. A
    // rejected patch ends that repair and requires a fresh resend decision.
    fn pending_repair(
        &self,
        key: &str,
        fp: &str,
        id: i64,
        prompt: &Prompt,
    ) -> Result<Option<(i64, Repair)>> {
        let source: Option<i64> = self.db.query_row(
            "SELECT CASE WHEN state='invalid' AND (repair_draft IS NOT NULL OR repair_digest IS NOT NULL) THEN id
                         WHEN state IN ('uncertain','http_error') THEN repair_of END
             FROM ai_attempts WHERE id=? AND unit=? AND fingerprint=?",
            params![id,key,fp], |r| r.get(0))?;
        let Some(source) = source else {
            return Ok(None);
        };
        let (raw, hash): (String, String) = self.db.query_row(
            "SELECT repair_draft,repair_digest FROM ai_attempts
             WHERE id=? AND unit=? AND fingerprint=? AND state='invalid' AND repair_of IS NULL",
            params![source, key, fp],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let draft = serde_json::from_str(&raw).map_err(|_| AiError::Changed)?;
        let plan = Repair::plan(prompt, draft).ok_or(AiError::Changed)?;
        if plan.saved(key, fp, source)?.1 != hash {
            return Err(AiError::Changed);
        }
        Ok(Some((source, plan)))
    }
    fn attempts(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<Attempt>> {
        let mut stmt = self.db.prepare(sql)?;
        let rows = stmt.query_map(params, |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        rows.map(|r| {
            let (id, chapter, name, state, raw) = r?;
            Ok(Attempt {
                id,
                chapter,
                name,
                state,
                usage: serde_json::from_str(&raw)
                    .map_err(|_| AiError::Invalid("corrupt saved token usage"))?,
            })
        })
        .collect()
    }
}

/// Inherited results must never fall through to a new, possibly billable request.
pub enum RequestPolicy {
    ReplayOnly,
    Send { retry: Option<i64> },
    Repair { attempt: i64 },
}

impl ChatClient {
    /// Probe the configured endpoint with a fixed, book-free payload. Use a fresh unit
    /// for a newly requested connectivity test and retain its ID for recovery.
    pub fn probe(
        &self,
        journal: &Journal,
        unit: Unit<'_>,
        consent: &Consent,
        retry_attempt: Option<i64>,
    ) -> Result<Completion> {
        let prompt = Prompt {
            kind: "probe".into(),
            instruction: "Respond with a JSON object setting ok to true.".into(),
            payload: json!({"probe":"connectivity"}),
            schema: json!({"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false}),
        };
        self.complete_validated(journal, unit, consent, &prompt, retry_attempt, |v| {
            if v["ok"] == true {
                Ok(())
            } else {
                Err(AiError::Invalid("probe did not confirm structured output"))
            }
        })
    }
    /// Validate a structured completion and save it before returning. `retry_attempt`
    /// must name the exact failed attempt the user explicitly approved for one resend.
    pub fn complete(
        &self,
        journal: &Journal,
        unit: Unit<'_>,
        consent: &Consent,
        prompt: &Prompt,
        retry_attempt: Option<i64>,
    ) -> Result<Completion> {
        self.complete_validated(journal, unit, consent, prompt, retry_attempt, |_| Ok(()))
    }
    /// Domain validation runs on both saved and fresh replies. Reject invalid metadata here
    /// before reporting success or allowing the next batch to run.
    pub fn complete_validated(
        &self,
        journal: &Journal,
        unit: Unit<'_>,
        consent: &Consent,
        prompt: &Prompt,
        retry_attempt: Option<i64>,
        validate: impl FnOnce(&Value) -> Result<()>,
    ) -> Result<Completion> {
        self.complete_with_policy(
            journal,
            unit,
            consent,
            prompt,
            RequestPolicy::Send {
                retry: retry_attempt,
            },
            validate,
        )
    }
    pub fn complete_with_policy(
        &self,
        journal: &Journal,
        unit: Unit<'_>,
        consent: &Consent,
        prompt: &Prompt,
        policy: RequestPolicy,
        validate: impl FnOnce(&Value) -> Result<()>,
    ) -> Result<Completion> {
        if consent.endpoint != self.config.endpoint
            || consent.book != unit.book
            || consent.language != unit.language
            || prompt
                .payload
                .get("target_language")
                .is_some_and(|target| target.as_str() != Some(unit.language))
        {
            return Err(AiError::Consent);
        }
        let mut body = self.body(prompt)?;
        let fp = fingerprint(&[
            json!(prompt.kind),
            json!(prompt.instruction),
            prompt.payload.clone(),
            prompt.schema.clone(),
            self.config.endpoint.as_str().into(),
            self.config.model.trim().into(),
            json!(self.config.mode),
            self.config.streaming.into(),
            json!(self.config.reasoning_effort),
        ])?;
        let key = unit.key()?;
        let _lock = journal.lock(&key)?;
        let prior = journal.db.query_row(
            "SELECT id,fingerprint,state,result,usage FROM ai_attempts WHERE unit=? ORDER BY id DESC LIMIT 1",
            [&key],
            |row| Ok((row.get::<_,i64>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,row.get::<_,Option<String>>(3)?,row.get::<_,String>(4)?)),
        ).optional()?;
        let mut repair = None;
        if let Some((id, prior_fp, state, raw, meter)) = prior {
            if prior_fp != fp {
                return Err(AiError::Changed);
            }
            if state == "done" {
                let value =
                    serde_json::from_str(&raw.ok_or(AiError::Invalid("missing saved completion"))?)
                        .map_err(|_| AiError::Invalid("corrupt saved completion"))?;
                crate::schema::validate(&value, &prompt.schema)?;
                validate(&value)?;
                let usage = serde_json::from_str(&meter)
                    .map_err(|_| AiError::Invalid("corrupt saved token usage"))?;
                return Ok(Completion {
                    value,
                    usage,
                    attempt: id,
                    reused: true,
                });
            }
            repair = journal.pending_repair(&key, &fp, id, prompt)?;
            let approved = match policy {
                RequestPolicy::Repair { attempt } => repair.is_some() && attempt == id,
                RequestPolicy::Send { retry } => repair.is_none() && retry == Some(id),
                RequestPolicy::ReplayOnly => false,
            };
            if !approved {
                return Err(
                    if repair.is_some() && !matches!(policy, RequestPolicy::ReplayOnly) {
                        AiError::NeedsRepair(id)
                    } else {
                        AiError::NeedsConfirmation(id)
                    },
                );
            }
            if let Some((_, plan)) = &repair {
                body = self.body(&plan.prompt)?;
            }
        } else if matches!(policy, RequestPolicy::ReplayOnly) {
            return Err(AiError::Invalid("inherited receipt missing"));
        } else if !matches!(policy, RequestPolicy::Send { retry: None }) {
            return Err(AiError::Input("unknown retry attempt"));
        }
        // In autocommit mode each statement is a durable transaction. Until the result
        // commits, a crash anywhere from here onward is indistinguishable from a lost reply.
        journal.db.execute(
            "INSERT INTO ai_attempts(unit,fingerprint,book,language,run,chapter,name,state,repair_of) VALUES(?,?,?,?,?,?,?,'uncertain',?)",
            params![key, fp,unit.book,unit.language,unit.run,unit.chapter,unit.name,repair.as_ref().map(|(id,_)| *id)],
        )?;
        let id = journal.db.last_insert_rowid();
        let started = Instant::now();
        let mut usage = Usage::default();
        let mut metadata = AttemptMetadata::default();
        let mut draft = None;
        let wire = repair.as_ref().map_or(prompt, |(_, plan)| &plan.prompt);
        let result = self
            .send(body, wire, &mut usage, &mut metadata, started)
            .and_then(|reply| {
                let is_repair = repair.is_some();
                let value = match repair {
                    Some((_, plan)) => plan.apply(&reply)?,
                    None => reply,
                };
                let checked = schema::validate(&value, &prompt.schema).and_then(|()| {
                    validate(&value)
                        .inspect_err(|_| metadata.failure_code = Some(FailureCode::Validation))
                });
                if let Err(error) = checked {
                    if !is_repair
                        && matches!(error, AiError::Invalid(_))
                        && let Some(plan) = Repair::plan(prompt, value)
                    {
                        draft = Some(plan.saved(&key, &fp, id)?);
                    }
                    return Err(error);
                }
                Ok(value)
            });
        metadata.timings.total = Some(elapsed_ms(started));
        if let Err(error) = &result
            && metadata.failure_code.is_none()
        {
            metadata.failure_code = Some(match error {
                AiError::Invalid(_) => FailureCode::Schema,
                AiError::Uncertain(_) => FailureCode::Disconnected,
                _ => FailureCode::Validation,
            });
        }
        let state = match &result {
            Ok(_) => "done",
            Err(AiError::Http(_)) => "http_error",
            Err(AiError::Invalid(_)) => "invalid",
            Err(_) => "uncertain",
        };
        journal.db.execute(
            "UPDATE ai_attempts SET state=?,result=?,usage=?,sent=?,http_status=?,failure_code=?,timings=?,repair_draft=?,repair_digest=? WHERE id=?",
            params![
                state,
                result.as_ref().ok().map(Value::to_string),
                json!(usage).to_string(),
                metadata.sent,
                metadata.http_status,
                metadata.failure_code.and_then(|code| json!(code).as_str().map(str::to_owned)),
                json!(metadata.timings).to_string(),
                draft.as_ref().map(|(raw,_)|raw),
                draft.as_ref().map(|(_,digest)|digest),
                id
            ],
        )?;
        if draft.is_some() {
            return Err(AiError::NeedsRepair(id));
        }
        result.map(|value| Completion {
            value,
            usage,
            attempt: id,
            reused: false,
        })
    }
}
