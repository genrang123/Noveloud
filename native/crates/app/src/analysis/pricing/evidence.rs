//! Optional forecast metadata. Only the pipeline decides whether a receipt can be reused.
use super::*;
use sha2::{Digest, Sha256};

#[derive(Serialize, Deserialize)]
struct Completed {
    scope: String,
    digest: String,
    analysis_only: bool,
    input: u64,
    output: u64,
}

pub(in crate::analysis) struct Scope<'a> {
    pub book: &'a str,
    pub source: &'a str,
    pub target: &'a str,
    pub run: &'a str,
    pub endpoint: &'a str,
    pub model: &'a str,
    pub schema: bool,
    pub stream: bool,
}
impl Scope<'_> {
    fn path(&self, root: &Path) -> PathBuf {
        let id = super::super::production_id(self.book, self.target, self.run);
        root.join("ai-trial").join(format!("forecast-{id}.json"))
    }
    fn token(&self, analysis_only: bool, input: u64, output: u64) -> Result<String> {
        reader_ai::fingerprint(&[serde_json::json!([
            "forecast-v1",
            analysis_only,
            input,
            output,
            self.book,
            self.source,
            self.target,
            self.run,
            Endpoint::parse(self.endpoint)?.as_str(),
            self.model.trim(),
            self.schema,
            self.stream
        ])])
        .map_err(Into::into)
    }
    fn verified_rows(&self, root: &Path) -> Result<(String, Vec<TimingSample>)> {
        let db = Connection::open_with_flags(
            root.join("ai-trial/checkpoint.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        db.busy_timeout(std::time::Duration::from_millis(20))?;
        db.execute_batch("PRAGMA query_only=ON;PRAGMA trusted_schema=OFF;")?;
        let size:i64=db.query_row("SELECT coalesce(sum(length(result)),0) FROM ai_attempts WHERE book=? AND language=? AND run=?",params![self.book,self.target,self.run],|r|r.get(0))?;
        ensure!(
            size <= 4_000_000,
            "Receipt set too large for an interactive check"
        );
        let mut stmt=db.prepare("SELECT a.id,a.unit,a.fingerprint,a.state,a.usage,a.timings,a.result FROM ai_attempts a JOIN native_runs r USING(book,language,run) WHERE a.book=? AND a.language=? AND a.run=? AND r.generation=1 AND r.prescan=r.run AND r.analysis=r.run ORDER BY a.id")?;
        let mut rows = stmt.query(params![self.book, self.target, self.run])?;
        let mut hash = Sha256::new();
        let mut samples = vec![];
        let mut units = std::collections::HashSet::new();
        while let Some(row) = rows.next()? {
            ensure!(
                row.get::<_, String>(3)? == "done" && units.insert(row.get::<_, String>(1)?),
                "Uncertain or repeated attempt"
            );
            hash.update(row.get::<_, i64>(0)?.to_le_bytes());
            for i in 1..=6 {
                let raw = row.get_ref(i)?.as_str_or_null()?.unwrap_or("");
                if i == 6 {
                    ensure!(!raw.is_empty(), "Missing receipt");
                }
                hash.update((raw.len() as u64).to_le_bytes());
                hash.update(raw.as_bytes());
            }
            if let Some(tokens) =
                serde_json::from_str::<reader_ai::Usage>(row.get_ref(4)?.as_str()?)?.output
                && let Some(ms) = row
                    .get_ref(5)?
                    .as_str_or_null()?
                    .and_then(|s| serde_json::from_str::<reader_ai::Timings>(s).ok())
                    .and_then(|t| t.total)
            {
                samples.push(TimingSample {
                    output_tokens: tokens,
                    total_ms: ms,
                    same_provider_model: true,
                });
            }
        }
        ensure!(!units.is_empty(), "No completed steps");
        Ok((format!("{:x}", hash.finalize()), samples))
    }
    // Write only after successful validation, while the caller holds production.lock.
    pub(in crate::analysis) fn record(
        &self,
        root: &Path,
        analysis_only: bool,
        estimate: reader_pipeline::estimate::Estimate,
    ) -> Result<()> {
        let (digest, _) = self.verified_rows(root)?;
        let path = self.path(root);
        let done = Completed {
            scope: self.token(analysis_only, estimate.input, estimate.output)?,
            digest,
            analysis_only,
            input: estimate.input,
            output: estimate.output,
        };
        let mut file = tempfile::NamedTempFile::new_in(root.join("ai-trial"))?;
        serde_json::to_writer(&mut file, &done)?;
        file.persist(path)?;
        Ok(())
    }
    pub(super) fn check(&self, root: &Path) -> Result<(TokenCount, Vec<TimingSample>)> {
        let file = fs::File::open(self.path(root))?;
        ensure!(file.metadata()?.len() <= 1024, "Invalid forecast");
        let done: Completed = serde_json::from_reader(file)?;
        ensure!(
            done.scope == self.token(done.analysis_only, done.input, done.output)?,
            "Configuration changed"
        );
        let (digest, samples) = self.verified_rows(root)?;
        ensure!(done.digest == digest, "Journal changed");
        let round = |v: u64| v.div_ceil(10).saturating_mul(10);
        Ok((
            TokenCount {
                input: round(done.input),
                output: round(done.output),
            },
            samples,
        ))
    }
}
