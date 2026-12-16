//! One explicit command per missing group on a closed Python copy. The source is
//! read-only. Keep a stable journal location even if the copy is moved or changed.
use super::*;
use reader_pipeline::python_checkpoints::{
    ContinueRequest, PendingTranslationBatch, PythonTranslationClient, PythonTranslationPlan,
    PythonTranslationProgress as Progress,
};
use std::io::Write;

#[derive(PartialEq, Eq)]
struct Expected {
    hash: String,
    batch: Option<PendingTranslationBatch>,
    retry: Option<i64>,
    new: bool,
}

pub(crate) struct Continuation {
    pub summary: String,
    options: Options,
    expected: Expected,
    project: PathBuf,
    request: ContinueRequest,
}

impl Continuation {
    pub fn complete(&self) -> bool {
        self.expected.batch.is_none()
    }
    pub fn fresh(&self) -> bool {
        self.expected.new && !self.complete()
    }
    pub fn matches(&self, book: &reader_storage::Book, chapter: i64, options: &Options) -> bool {
        book.project_root().is_ok_and(|p| p == self.project)
            && Some(book.run) == self.request.expected_run
            && chapter == self.request.chapter_id
            && &self.options == options
    }
    fn folder(plan: &PythonTranslationPlan, ws: &Path) -> Result<PathBuf> {
        let request = plan.request();
        let key = reader_ai::fingerprint(&[
            serde_json::json!(plan.novel_id()),
            serde_json::json!(request.expected_run),
            serde_json::json!(request.chapter_id),
            serde_json::json!(request.target_language),
        ])?;
        Ok(ws.join("python-continuations").join(key))
    }
    fn describe(
        plan: &PythonTranslationPlan,
        current: &Progress,
        new: bool,
        ctx: &ContextJob,
    ) -> (Expected, String) {
        let (batch, retry) = match current {
            Progress::Pending(b) => (Some(b.clone()), None),
            Progress::RetryRequired(r) => (Some(r.batch().clone()), Some(r.attempt())),
            Progress::Complete(_) => (None, None),
        };
        let summary = if let Some(b) = &batch {
            let first = b.span_range.start + 1;
            let last = b.span_range.end;
            let n = b.batch;
            let total = plan.first_missing().batch + plan.missing_batches() - 1;
            let action = match retry {
                Some(id) => ctx
                    .local("Gửi lại #{id}", "Resend #{id}")
                    .replace("{id}", &id.to_string()),
                None => ctx.local("Tiếp theo", "Next").to_owned(),
            };
            let range = ctx
                .local(
                    "Nhóm {n}/{total} · Đoạn {first}–{last}",
                    "Batch {n}/{total} · Passages {first}–{last}",
                )
                .replace("{n}", &n.to_string())
                .replace("{total}", &total.to_string())
                .replace("{first}", &first.to_string())
                .replace("{last}", &last.to_string());
            format!("{action} · {range}")
        } else {
            ctx.local(
                "Đã xác minh bản dịch. Lưu thành tệp văn bản mới.",
                "Translation verified. Save a new text file.",
            )
            .to_owned()
        };
        let summary = if plan.recovered_draft() {
            let draft = ctx
                .local("Đã kiểm tra nháp {n} tại máy", "Draft {n} verified offline")
                .replace("{n}", &plan.first_missing().batch.to_string());
            format!("{draft} · {summary}")
        } else {
            summary
        };
        (
            Expected {
                hash: plan.input_fingerprint().to_owned(),
                batch,
                retry,
                new,
            },
            summary,
        )
    }
    fn preview(
        plan: &PythonTranslationPlan,
        options: &Options,
        folder: &Path,
    ) -> Result<(Progress, bool)> {
        if !folder.try_exists()? {
            return Ok((plan.initial_progress()?, true));
        }
        let config = options.config()?;
        let consent = Consent::confirmed(config.endpoint.clone(), plan.novel_id(), options.target)?;
        let client = PythonTranslationClient::new(config, None)?;
        Ok((plan.preview(folder, &client, &consent)?, false))
    }
    pub fn inspect(
        ctx: &ContextJob,
        project: PathBuf,
        request: ContinueRequest,
        options: Options,
    ) -> Result<Self> {
        let plan = PythonTranslationPlan::prepare(&project, request.clone())?;
        let folder = Self::folder(&plan, &ctx.workspace)?;
        let (current, new) = Self::preview(&plan, &options, &folder)?;
        let (expected, summary) = Self::describe(&plan, &current, new, ctx);
        Ok(Self {
            expected,
            summary,
            project,
            request,
            options,
        })
    }
    pub fn advance(self, ctx: &ContextJob, destination: Option<PathBuf>) -> Result<()> {
        self.execute(ctx, destination, None).map(|_| ())
    }
    pub fn apply(self, ctx: &ContextJob, book: &reader_storage::Book) -> Result<usize> {
        ensure!(
            self.complete()
                && book.migrated()
                && book.native_id(&ctx.workspace).is_some()
                && self.matches(book, self.request.chapter_id, &self.options),
            "Verify a complete chapter in a Native copy first"
        );
        let revision = book.revision_digest()?;
        self.execute(ctx, None, Some((book, revision)))?
            .context("Missing fill count")
    }
    fn execute(
        self,
        ctx: &ContextJob,
        destination: Option<PathBuf>,
        apply: Option<(&reader_storage::Book, String)>,
    ) -> Result<Option<usize>> {
        let plan = PythonTranslationPlan::prepare(&self.project, self.request.clone())?;
        let folder = Self::folder(&plan, &ctx.workspace)?;
        let parent = folder.parent().context("Missing journal parent")?;
        let source = self.project.canonicalize()?;
        fs::create_dir_all(&ctx.workspace)?;
        let workspace = ctx.workspace.canonicalize()?;
        ensure!(
            !workspace.starts_with(&source) && !parent.starts_with(&self.project),
            "Journal must stay outside the book"
        );
        fs::create_dir_all(parent)?;
        ensure!(
            parent.canonicalize()? == workspace.join("python-continuations"),
            "Unexpected journal destination"
        );
        let lock = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(parent.join("continue.lock"))?;
        lock.try_lock().context("Continuation busy")?;
        let (current, new) = Self::preview(&plan, &self.options, &folder)?;
        ensure!(
            Self::describe(&plan, &current, new, ctx).0 == self.expected,
            "Progress changed. Check the copy again."
        );
        if let Progress::Complete(result) = current {
            if let Some((book, revision)) = apply {
                let lines = result
                    .passages()
                    .iter()
                    .map(|p| reader_storage::editing::VerifiedLine {
                        start: p.start,
                        end: p.end,
                        source: &p.source,
                        translation: &p.translation,
                    })
                    .collect::<Vec<_>>();
                let count = book.fill_translation(
                    &ctx.workspace,
                    self.request.chapter_id,
                    &self.request.target_language,
                    &revision,
                    plan.input_fingerprint(),
                    &lines,
                )?;
                return Ok(Some(count));
            }
            let output = destination.context("Select a new text file")?;
            let parent = output
                .parent()
                .context("Missing destination folder")?
                .canonicalize()?;
            ensure!(
                !parent.starts_with(self.project.canonicalize()?)
                    && !parent.starts_with(workspace.join("python-continuations")),
                "Choose a destination outside the copy and journal"
            );
            let mut file = tempfile::NamedTempFile::new_in(parent)?;
            file.write_all(result.text().as_bytes())?;
            file.as_file().sync_all()?;
            file.persist_noclobber(&output)?;
            return Ok(None);
        }
        ensure!(
            destination.is_none() && apply.is_none(),
            "No verified translation yet"
        );
        let config = self.options.config()?;
        let consent = Consent::confirmed(
            config.endpoint.clone(),
            plan.novel_id(),
            self.options.target,
        )?;
        let key = self.options.secret()?;
        let client = PythonTranslationClient::new(config, Some(&key))?;
        drop(key);
        if new {
            plan.create_journal(&folder)?;
        }
        let retry = if let Progress::RetryRequired(r) = current {
            Some(r)
        } else {
            None
        };
        ctx.control.checkpoint()?;
        plan.resume_one(&folder, &client, &consent, retry)?;
        Ok(None)
    }
}
