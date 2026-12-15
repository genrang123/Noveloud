use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use reader_ai::{AiError, ChatClient, ChatConfig, Consent, Journal, RequestPolicy, Unit};
use reader_script::{prompt::request_digest, translation};
use rusqlite::params;
use serde_json::json;

use super::context::language_code;
use super::readonly::{check_no_symlink, check_regular_file};
use super::{
    ContinueOutcome, ContinueRequest, PendingTranslationBatch, PythonCheckpointError,
    PythonProject, PythonProviderConfig, Result, ReusableChapter, inspect,
};
use crate::Passage;

const JOURNAL_DB: &str = "attempts.sqlite3";
const JOURNAL_BINDING: &str = "input.sha256";

/// Constructs the native sender and its Python checkpoint identity from the same config.
/// Construct on a worker thread and obtain the key for this exact destination.
pub struct PythonTranslationClient {
    client: ChatClient,
    provider: PythonProviderConfig,
}

impl PythonTranslationClient {
    pub fn new(config: ChatConfig, key: Option<&str>) -> Result<Self> {
        let provider = PythonProviderConfig::from_chat_config(&config)?;
        let client = ChatClient::new(config, key)?;
        Ok(Self { client, provider })
    }

    pub fn provider(&self) -> &PythonProviderConfig {
        &self.provider
    }
}

/// A preview of the previously verified Python prefix and the next missing batch.
/// The caller must supply a disposable, closed Python project copy and keep it closed.
/// The plan binds the active database bytes, copy path, chapter, edition and provider.
pub struct PythonTranslationPlan {
    root: PathBuf,
    novel_id: String,
    request: ContinueRequest,
    input_fingerprint: String,
    first_missing: PendingTranslationBatch,
    missing_batches: usize,
    recovered_draft: bool,
}

/// Approval target displayed after a native request was interrupted or returned an HTTP error.
/// Only pass it back to `resume_one` after the user explicitly approves this attempt.
#[derive(Debug)]
pub struct PythonTranslationRetry {
    batch: PendingTranslationBatch,
    attempt: i64,
    input_fingerprint: String,
    journal: PathBuf,
}

impl PythonTranslationRetry {
    pub fn batch(&self) -> &PendingTranslationBatch {
        &self.batch
    }

    pub fn attempt(&self) -> i64 {
        self.attempt
    }
}

#[derive(Debug)]
pub enum PythonTranslationProgress {
    Pending(PendingTranslationBatch),
    RetryRequired(PythonTranslationRetry),
    Complete(Box<PythonTranslationResult>),
}

/// Complete translated chapter assembled from Python checkpoints and durable native replies.
#[derive(Debug)]
pub struct PythonTranslationResult {
    chapter: ReusableChapter,
}

impl PythonTranslationResult {
    pub fn passages(&self) -> &[Passage] {
        &self.chapter.passages
    }

    /// Plain text for preview or UTF-8 export, in source order, one passage per line.
    pub fn text(&self) -> String {
        self.passages()
            .iter()
            .map(|passage| passage.translation.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl PythonTranslationPlan {
    /// Verify a missing translation suffix after a paid Python prefix. `expected_run` is required.
    /// `PythonProject::inspect_chapter_continue` remains the entry point for already complete chapters.
    pub fn prepare(copy_root: impl AsRef<Path>, mut request: ContinueRequest) -> Result<Self> {
        let root = canonical_plain_path(copy_root.as_ref())?;
        let (project, _lock) = open_closed_copy(&root)?;
        if request.expected_run.is_none() {
            return Err(PythonCheckpointError::InvalidInput(
                "expected active Python run required".into(),
            ));
        }
        request.target_language = language_code(&request.target_language)?;
        let mut recovered_draft = false;
        let partial = match inspect::inspect_chapter_continue(
            &project.db,
            project.active_run(),
            project.novel_id(),
            &request,
            None,
            Some(&mut |_, _, _, draft| {
                recovered_draft = draft.is_some();
                Ok(None)
            }),
        )? {
            ContinueOutcome::Partial(partial) => partial,
            ContinueOutcome::Blocked(block) => {
                return Err(PythonCheckpointError::ContinuationBlocked(Box::new(block)));
            }
            ContinueOutcome::Complete(_) => {
                return Err(PythonCheckpointError::NoVerifiedTranslationTail);
            }
        };
        let first_missing = partial
            .next_translation
            .ok_or(PythonCheckpointError::NoVerifiedTranslationTail)?;
        let phase1 = partial
            .phase1
            .ok_or(PythonCheckpointError::NoVerifiedTranslationTail)?;
        let db = &project.db;
        let competing_work: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM work WHERE chapter=?1
               AND ((kind='translate' AND version IN ('', ?2))
                 OR (kind='script_translation' AND version='')))
                OR EXISTS(SELECT 1 FROM chapter_runs WHERE chapter=?1 AND kind='translate'
                   AND version IN ('', ?2) AND state IS NOT 'pending')
                OR EXISTS(SELECT 1 FROM spans s JOIN translations t ON t.span=s.id
                   WHERE s.chapter=?1 AND t.language=?2 AND s.start>=?3
                     AND length(t.generated)>0)",
            params![
                request.chapter_id,
                request.target_language,
                first_missing.unit
            ],
            |row| row.get(0),
        )?;
        if competing_work {
            return Err(PythonCheckpointError::NoVerifiedTranslationTail);
        }
        let has_work = |kind: &str, version: &str, unit: i64, fingerprint: &str| -> Result<bool> {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM work WHERE chapter=?1 AND kind=?2 AND version=?3
                   AND unit=?4 AND fingerprint=?5 AND state='done')",
                params![request.chapter_id, kind, version, unit, fingerprint],
                |row| row.get(0),
            )?)
        };
        let Some(metadata) = phase1.metadata_fingerprint.as_deref() else {
            return Err(PythonCheckpointError::NoVerifiedTranslationTail);
        };
        let Some(reconcile) = phase1.reconcile_fingerprint.as_deref() else {
            return Err(PythonCheckpointError::NoVerifiedTranslationTail);
        };
        if !has_work("script", &phase1.edition_version, 0, metadata)?
            || !has_work("reconcile", &phase1.edition_version, 0, reconcile)?
        {
            return Err(PythonCheckpointError::NoVerifiedTranslationTail);
        }
        for batch in &partial.translation_batches {
            if !has_work(
                "script_translation",
                &request.target_language,
                batch.unit,
                &batch.fingerprint,
            )? {
                return Err(PythonCheckpointError::NoVerifiedTranslationTail);
            }
        }
        let input_fingerprint = snapshot_fingerprint(&project, &request)?;
        Ok(Self {
            root,
            novel_id: project.novel_id().to_owned(),
            request,
            input_fingerprint,
            first_missing,
            missing_batches: partial.pending_stages.len(),
            recovered_draft,
        })
    }

    pub fn novel_id(&self) -> &str {
        &self.novel_id
    }

    pub fn request(&self) -> &ContinueRequest {
        &self.request
    }

    pub fn input_fingerprint(&self) -> &str {
        &self.input_fingerprint
    }

    /// First group without an accepted Python receipt. It may have a local
    /// draft. Use initial_progress or preview to determine the actual next send.
    pub fn first_missing(&self) -> &PendingTranslationBatch {
        &self.first_missing
    }

    pub fn recovered_draft(&self) -> bool {
        self.recovered_draft
    }

    /// No journal or credentials are needed to validate the local draft, even
    /// when it finishes the chapter. Never send during this preview.
    pub fn initial_progress(&self) -> Result<PythonTranslationProgress> {
        if !self.recovered_draft {
            return Ok(PythonTranslationProgress::Pending(
                self.first_missing.clone(),
            ));
        }
        let (project, _lock) = self.reopen()?;
        let outcome = inspect::inspect_chapter_continue(
            &project.db,
            project.active_run,
            project.novel_id(),
            &self.request,
            None,
            Some(&mut |_, _, _, draft| Ok(draft)),
        )?;
        Self::progress(outcome)
    }

    /// Number of groups without accepted Python receipts, including a rechecked draft.
    pub fn missing_batches(&self) -> usize {
        self.missing_batches
    }

    /// Create the journal for a new continuation. Use a new child path of an existing
    /// app-managed native directory. Retain that path for this copy through restarts.
    pub fn create_journal(&self, journal_dir: impl AsRef<Path>) -> Result<()> {
        let (_project, _lock) = self.reopen()?;
        let path = checked_journal_path(journal_dir.as_ref(), &self.root)?;
        fs::create_dir(&path)?;
        let _journal = Journal::open(path.join(JOURNAL_DB))?;
        let mut binding = File::options()
            .write(true)
            .create_new(true)
            .open(path.join(JOURNAL_BINDING))?;
        binding.write_all(self.input_fingerprint.as_bytes())?;
        binding.sync_all()?;
        Ok(())
    }

    /// Read progress and reconstruct completed text using saved replies only. This can run
    /// with a client constructed without credentials. Keep the journal with the same closed copy.
    pub fn preview(
        &self,
        journal_dir: impl AsRef<Path>,
        client: &PythonTranslationClient,
        consent: &Consent,
    ) -> Result<PythonTranslationProgress> {
        self.advance(journal_dir.as_ref(), client, consent, false, None)
    }

    /// Send at most one missing group, then return the next dependency or the completed text.
    /// Use the existing dedicated directory created by [`Self::create_journal`].
    /// Keep this directory outside all Python projects and retain it after an uncertain send.
    pub fn resume_one(
        &self,
        journal_dir: impl AsRef<Path>,
        client: &PythonTranslationClient,
        consent: &Consent,
        retry: Option<PythonTranslationRetry>,
    ) -> Result<PythonTranslationProgress> {
        self.advance(journal_dir.as_ref(), client, consent, true, retry)
    }

    fn reopen(&self) -> Result<(PythonProject, File)> {
        let (project, lock) = open_closed_copy(&self.root)?;
        if snapshot_fingerprint(&project, &self.request)? != self.input_fingerprint {
            return Err(PythonCheckpointError::ContinuationChanged);
        }
        Ok((project, lock))
    }

    fn advance(
        &self,
        journal_dir: &Path,
        client: &PythonTranslationClient,
        consent: &Consent,
        send: bool,
        retry: Option<PythonTranslationRetry>,
    ) -> Result<PythonTranslationProgress> {
        if client.provider != self.request.provider {
            return Err(PythonCheckpointError::ContinuationChanged);
        }
        let (project, _lock) = self.reopen()?;
        let path = checked_journal_path(journal_dir, &self.root)?;
        if retry.as_ref().is_some_and(|approval| {
            approval.input_fingerprint != self.input_fingerprint || approval.journal != path
        }) {
            return Err(PythonCheckpointError::StaleRetry);
        }
        let journal = open_journal(&path, &self.input_fingerprint)?;
        let mut confirmation = None;
        let mut sent = false;
        let run = format!("python-translation/{}", project.active_run());
        let outcome = inspect::inspect_chapter_continue(
            &project.db,
            project.active_run,
            project.novel_id(),
            &self.request,
            None,
            Some(&mut |batch, prompt, source, draft| {
                let name = format!("batch/{}", batch.unit);
                let unit = Unit {
                    book: &self.novel_id,
                    language: &self.request.target_language,
                    run: &run,
                    chapter: self.request.chapter_id,
                    name: &name,
                };
                let prior = journal.history(unit)?.pop();
                if let Some(texts) = draft {
                    if prior.is_some() || batch != &self.first_missing || !self.recovered_draft {
                        return Err(PythonCheckpointError::ContinuationChanged);
                    }
                    return Ok(Some(texts));
                }
                let retryable = prior
                    .as_ref()
                    .filter(|attempt| matches!(attempt.state.as_str(), "uncertain" | "http_error"));
                let policy = match prior.as_ref().map(|attempt| attempt.state.as_str()) {
                    None if send && !sent && retry.is_none() => RequestPolicy::Send { retry: None },
                    None => return Ok(None),
                    Some("done") => RequestPolicy::ReplayOnly,
                    Some("uncertain" | "http_error") => match &retry {
                        Some(approval) if !sent && approval.batch == *batch => {
                            if retryable.map(|a| a.id) != Some(approval.attempt) {
                                return Err(PythonCheckpointError::StaleRetry);
                            }
                            RequestPolicy::Send {
                                retry: Some(approval.attempt),
                            }
                        }
                        _ => RequestPolicy::ReplayOnly,
                    },
                    _ => return Err(AiError::Invalid("unverified native translation reply").into()),
                };
                let mut texts = Vec::new();
                let reply = client.client.complete_with_policy(
                    &journal,
                    unit,
                    consent,
                    &prompt,
                    policy,
                    |value| {
                        texts = translation::validate_batch(value, source).map_err(|_| {
                            AiError::Invalid("translation coverage, content or alignment")
                        })?;
                        Ok(())
                    },
                );
                match reply {
                    Ok(reply) => {
                        sent |= !reply.reused;
                        Ok(Some(texts))
                    }
                    Err(AiError::NeedsConfirmation(id))
                        if retryable.is_some_and(|a| a.id == id) =>
                    {
                        confirmation = Some(PythonTranslationRetry {
                            batch: batch.clone(),
                            attempt: id,
                            input_fingerprint: self.input_fingerprint.clone(),
                            journal: path.clone(),
                        });
                        Ok(None)
                    }
                    Err(error) => Err(error.into()),
                }
            }),
        )?;
        if retry.is_some() && !sent {
            return Err(PythonCheckpointError::StaleRetry);
        }
        if let Some(approval) = confirmation {
            return Ok(PythonTranslationProgress::RetryRequired(approval));
        }
        Self::progress(outcome)
    }

    fn progress(outcome: ContinueOutcome) -> Result<PythonTranslationProgress> {
        match outcome {
            ContinueOutcome::Complete(chapter) => Ok(PythonTranslationProgress::Complete(
                Box::new(PythonTranslationResult { chapter }),
            )),
            ContinueOutcome::Partial(partial) => partial
                .next_translation
                .map(PythonTranslationProgress::Pending)
                .ok_or(PythonCheckpointError::NoVerifiedTranslationTail),
            ContinueOutcome::Blocked(block) => {
                Err(PythonCheckpointError::ContinuationBlocked(Box::new(block)))
            }
        }
    }
}

fn canonical_plain_path(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    for ancestor in absolute.ancestors() {
        check_no_symlink(ancestor)?;
    }
    Ok(absolute.canonicalize()?)
}

fn open_closed_copy(root: &Path) -> Result<(PythonProject, File)> {
    if canonical_plain_path(root)? != root {
        return Err(PythonCheckpointError::ContinuationChanged);
    }
    // Python Project takes an exclusive lock on byte 0 on Windows and flock on Unix.
    // Opening the existing lock for reading avoids creating or touching Python files.
    let lock = check_regular_file(&root.join(".project.lock"))?;
    lock.try_lock_shared().map_err(|error| match error {
        fs::TryLockError::WouldBlock => AiError::Busy,
        fs::TryLockError::Error(error) => AiError::Io(error),
    })?;
    Ok((PythonProject::open_readonly(root)?, lock))
}

fn snapshot_fingerprint(project: &PythonProject, request: &ContinueRequest) -> Result<String> {
    let root = project.root.to_str().ok_or_else(|| {
        PythonCheckpointError::UnsafePath("Python copy path must be Unicode".into())
    })?;
    let mut digest = request_digest(&[
        json!("python-translation-continuation/1"),
        json!(root),
        json!(project.novel_id()),
        json!(project.active_run()),
        json!(project.main_run()),
        json!(project.schema_version()),
        json!(request.chapter_id),
        json!(request.target_language),
        json!(request.provider.base_url),
        json!(request.provider.model),
        json!(request.provider.mode_str()),
    ])?;
    // Hash the database in fixed blocks so the binding also covers edits and receipts
    // outside the first missing group's prompt. Keep memory independent of book size.
    let mut file = check_regular_file(project.database_path())?;
    let mut block = Vec::with_capacity(64 * 1024);
    while (&mut file).take(64 * 1024).read_to_end(&mut block)? != 0 {
        let hex = b"0123456789abcdef";
        let encoded: String = block
            .iter()
            .flat_map(|byte| {
                [
                    hex[usize::from(byte >> 4)] as char,
                    hex[usize::from(byte & 15)] as char,
                ]
            })
            .collect();
        digest = request_digest(&[json!(digest), json!(encoded)])?;
        block.clear();
    }
    Ok(digest)
}

fn checked_journal_path(dir: &Path, copy_root: &Path) -> Result<PathBuf> {
    let invalid = || {
        PythonCheckpointError::UnsafePath(
            "expected a dedicated native journal directory outside Python projects".into(),
        )
    };
    let absolute = std::path::absolute(dir)?;
    check_no_symlink(&absolute)?;
    let name = absolute.file_name().ok_or_else(invalid)?;
    let parent = canonical_plain_path(absolute.parent().ok_or_else(invalid)?)?;
    let dir = parent.join(name);
    let dir = if dir.try_exists()? {
        dir.canonicalize()?
    } else {
        dir
    };
    if dir.starts_with(copy_root) || copy_root.starts_with(&dir) {
        return Err(invalid());
    }
    for ancestor in dir.ancestors() {
        for marker in ["project.db", ".project-runs", ".project.lock"] {
            match fs::symlink_metadata(ancestor.join(marker)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
                Ok(_) => return Err(invalid()),
            }
        }
    }
    Ok(dir)
}

fn open_journal(dir: &Path, fingerprint: &str) -> Result<Journal> {
    check_native_journal_files(dir)?;
    if fs::read(dir.join(JOURNAL_BINDING))? != fingerprint.as_bytes() {
        return Err(PythonCheckpointError::ContinuationChanged);
    }
    Ok(Journal::open(verified_journal(dir)?)?)
}

/// Return only existing Native journals for the local usage viewer. Never create a
/// journal or relax the copy binding here. An incomplete journal remains visible as an error.
pub fn continuation_journals(root: &Path) -> Result<Vec<PathBuf>> {
    let folder = root.join("python-continuations");
    if !folder.try_exists()? {
        return Ok(Vec::new());
    }
    check_no_symlink(&folder)?;
    let mut files = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let key = entry.file_name();
        if key
            .to_str()
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            check_no_symlink(&entry.path())?;
            check_native_journal_files(&entry.path())?;
            files.push(verified_journal(&entry.path())?);
        }
    }
    files.sort();
    Ok(files)
}

fn verified_journal(dir: &Path) -> Result<PathBuf> {
    let database = dir.join(JOURNAL_DB);
    // Verify an existing database before Journal::open may write or create sidecars.
    // The application id was committed in the main file before WAL was enabled.
    // A live native WAL is expected here, so inspect the file header directly.
    let mut header = [0; 100];
    File::open(&database)?.read_exact(&mut header)?;
    if &header[..16] != b"SQLite format 3\0" || &header[68..72] != b"RAI4" {
        return Err(PythonCheckpointError::ContinuationChanged);
    }
    Ok(database)
}

fn check_native_journal_files(dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        check_no_symlink(&entry.path())?;
        if entry.file_name() == "attempts.sqlite3.locks" && entry.file_type()?.is_dir() {
            for lock in fs::read_dir(entry.path())? {
                check_native_file(&lock?.path())?;
            }
        } else {
            check_native_file(&entry.path())?;
        }
    }
    Ok(())
}

fn check_native_file(path: &Path) -> Result<()> {
    check_no_symlink(path)?;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() {
        return Err(PythonCheckpointError::UnsafePath(
            "expected a native journal file".into(),
        ));
    }
    #[cfg(unix)]
    let links = {
        use std::os::unix::fs::MetadataExt;
        metadata.nlink()
    };
    #[cfg(windows)]
    let links = windows_file_links(&File::open(path)?)?;
    #[cfg(any(unix, windows))]
    if links != 1 {
        return Err(PythonCheckpointError::UnsafePath(
            "hard-linked native journal file".into(),
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn windows_file_links(file: &File) -> io::Result<u64> {
    use std::mem::MaybeUninit;
    use std::os::windows::io::{AsRawHandle, RawHandle};

    #[repr(C)]
    struct FileStandardInfo {
        allocation_size: i64,
        end_of_file: i64,
        number_of_links: u32,
        delete_pending: u8,
        directory: u8,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: RawHandle,
            class: i32,
            info: *mut FileStandardInfo,
            size: u32,
        ) -> i32;
    }

    const FILE_STANDARD_INFO_CLASS: i32 = 1;
    let mut info = MaybeUninit::<FileStandardInfo>::uninit();
    // SAFETY: The handle stays open and the output buffer has the Win32 FILE_STANDARD_INFO layout.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_STANDARD_INFO_CLASS,
            info.as_mut_ptr(),
            size_of::<FileStandardInfo>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Win32 populated the output on success.
    Ok(unsafe { info.assume_init() }.number_of_links.into())
}
