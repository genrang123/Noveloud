//! One published run per generation. Continue always selects the latest generation.
//! A rerun can inherit exact prior receipts, never prior token charges.
use super::{ChapterKey, Phase, Pipeline, PipelineError, Result};
use rusqlite::{OptionalExtension, params};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartMode {
    Continue,
    Translate,
    Analyze,
    All,
}

pub(super) struct Production {
    book: String,
    language: String,
    run: String,
    prescan: String,
    analysis: String,
}
impl Production {
    pub(super) fn inherited(&self, key: &ChapterKey, phase: Phase) -> Result<Option<&str>> {
        if self.book != key.book || self.language != key.target_language || self.run != key.run {
            return Err(PipelineError::Changed);
        }
        let source = match phase {
            Phase::Prescan => &self.prescan,
            Phase::Analysis | Phase::Reconciliation => &self.analysis,
            _ => &self.run,
        };
        Ok((source != &self.run).then_some(source.as_str()))
    }
}
impl Pipeline {
    /// Call with the workspace production lock held until publication. A rerun can
    /// start only after the predecessor was durably published by this client.
    pub fn begin_production(
        &mut self,
        book: &str,
        language: &str,
        initial: &str,
        mode: StartMode,
    ) -> Result<String> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS native_runs(
           book TEXT NOT NULL, language TEXT NOT NULL, generation INTEGER NOT NULL,
           run TEXT NOT NULL, prescan TEXT NOT NULL, analysis TEXT NOT NULL, mode TEXT NOT NULL,
           published INTEGER NOT NULL DEFAULT 0, created_utc TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
           PRIMARY KEY(book,language,generation), UNIQUE(book,language,run));")?;
        let prior=tx.query_row("SELECT generation,run,prescan,analysis,published FROM native_runs WHERE book=? AND language=? ORDER BY generation DESC LIMIT 1",params![book,language],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,bool>(4)?))).optional()?;
        let (number, run, prescan, analysis) = match prior {
            Some((n, run, scan, analysis, _)) if mode == StartMode::Continue => {
                (n, run, scan, analysis)
            }
            None if mode == StartMode::Continue => (
                1,
                initial.to_owned(),
                initial.to_owned(),
                initial.to_owned(),
            ),
            Some((n, _, scan, analysis, true)) => {
                let number = n
                    .checked_add(1)
                    .ok_or(PipelineError::Input("too many runs"))?;
                let run = format!("{initial}-rerun-{number}");
                let scan = if mode == StartMode::All {
                    run.clone()
                } else {
                    scan
                };
                let analysis = if mode == StartMode::Translate {
                    analysis
                } else {
                    run.clone()
                };
                (number, run, scan, analysis)
            }
            _ => {
                return Err(PipelineError::Input(
                    "finish the previous production with Continue first",
                ));
            }
        };
        tx.execute("INSERT INTO native_runs(book,language,generation,run,prescan,analysis,mode) VALUES(?,?,?,?,?,?,?) ON CONFLICT(book,language,generation) DO NOTHING",params![book,language,number,run,prescan,analysis,format!("{mode:?}")])?;
        tx.commit()?;
        self.production = Some(Production {
            book: book.into(),
            language: language.into(),
            run: run.clone(),
            prescan,
            analysis,
        });
        Ok(run)
    }
    pub fn mark_published(&self) -> Result<()> {
        let p = self
            .production
            .as_ref()
            .ok_or(PipelineError::Input("missing production"))?;
        if self.db.execute(
            "UPDATE native_runs SET published=1 WHERE book=? AND language=? AND run=?",
            params![p.book, p.language, p.run],
        )? != 1
        {
            return Err(PipelineError::Changed);
        }
        Ok(())
    }
}
