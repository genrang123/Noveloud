//! All exports are new files. Database writes for local rendering stay in the
//! native cache, including when a read-only library supplies the source.
use super::{Book, Dispatcher, Event, Row};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

// Local audio processing runs before the clip is validated and published.
mod omni_edges;

pub(super) mod api;
mod chapter_cache;
mod repeat_mp3;
mod text_export;

pub(super) fn cache_usage(root: &Path) -> Result<(u64, u64)> {
    chapter_cache::usage(root)
}

pub fn clean_cache(root: &Path, days: u32, gb: u32, manual: bool) -> Result<u64> {
    chapter_cache::clean_cache(root, days, gb, manual)
}

#[derive(Default)]
pub struct Control {
    pub cancel: AtomicBool,
    pub pause: AtomicBool,
    pub waiting: AtomicBool,
    pub parallel_id: i64,
    // Shared by all language-model clients for this job, including parallel chapters.
    pub ai_resends_left: std::sync::atomic::AtomicUsize,
    pub tts_job: std::sync::OnceLock<String>,
    pub preserved_voices: std::sync::OnceLock<BTreeMap<usize, String>>,
    pub chapter_number: std::sync::atomic::AtomicUsize,
}
impl Control {
    pub(super) fn for_job(resend_interrupted: bool) -> Self {
        Self {
            ai_resends_left: (if resend_interrupted { 3 } else { 0 }).into(),
            ..Self::default()
        }
    }

    pub(super) fn can_resend_ai(&self) -> bool {
        self.ai_resends_left.load(Ordering::Relaxed) > 0
    }

    pub(super) fn reserve_ai_resend(&self) -> bool {
        self.checkpoint().is_ok()
            && self
                .ai_resends_left
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                .is_ok()
    }

    pub(super) fn wait_for_ai_retry(&self) -> bool {
        for _ in 0..20 {
            if self.checkpoint().is_err() {
                return false;
            }
            thread::sleep(Duration::from_millis(50));
        }
        self.checkpoint().is_ok()
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
    pub(super) fn checkpoint(&self) -> Result<()> {
        while self.pause.load(Ordering::Acquire) && !self.cancelled() {
            self.waiting.store(true, Ordering::Release);
            thread::sleep(Duration::from_millis(40));
        }
        self.waiting.store(false, Ordering::Release);
        ensure!(!self.cancelled(), "Cancelled");
        Ok(())
    }
}

// Keep the original preference values 0..3 stable across upgrades.
pub const FORMATS: [&str; 12] = [
    "mp3", "m4b", "txt", "txt", "wav", "flac", "m4a", "ogg", "aac", "mp4", "mov", "webm",
];
pub fn extension(format: i32) -> Result<&'static str> {
    FORMATS
        .get(format as usize)
        .copied()
        .context("Invalid format")
}

pub enum Outcome {
    TtsReady(i64, i32),
    PublicVoices(
        i64,
        Box<reader_tts_api::transport::discovery::PublicVoicePage>,
    ),
    CacheUsage(u64, u64, Option<u64>),
    AutoCast(Box<crate::casting::Cast>),
    TranslationInput(
        std::sync::Arc<super::analysis::Prepared>,
        String,
        Option<usize>,
        Option<Box<super::analysis::direct::Edition>>,
        Vec<(usize, String, bool)>, // Document index, title, default selection.
    ),
    Translated(Box<super::analysis::direct::Edition>, bool),
    NarrateEdition(PathBuf, String),
    Enqueued(Vec<String>),
    Produced(Box<super::production::Plan>, PathBuf),
    ProjectUpdated(PathBuf, bool),
    Direction(Arc<reader_storage::editing::Direction>),
    Directed,
    Merged,
    Directory(Arc<reader_storage::editing::Directory>, usize, bool),
    SelectedFiles(super::incoming::Selection),
    QuickVoices(Vec<(String, String)>),
    ReviewSource(super::analysis::Prepared),
    Batch(super::incoming::Report),
    Imported(PathBuf),
    Analyzed(PathBuf, String),
    AudioIncomplete(PathBuf, String),
    Exported(PathBuf),
    Unindexed(PathBuf),
    Preview,
    Cancelled,
    Backup(PathBuf),
    Restored(PathBuf),
    Voices(Vec<String>, super::casting::gender::DraftCatalog),
    CreatedVoice(String),
    CastSuggestion(
        Box<super::analysis::CastRequest>,
        std::result::Result<String, i64>,
    ),
    ArchiveReview(String, String, String),
    Archived(PathBuf),
    History(Vec<String>),
    Versions(Vec<reader_versions::Run>),
    Changed,
    Hardware(String),
    ModelsUpdated,
    Inspection(String),
    Prepared(super::analysis::Prepared),
}

// Never search an arbitrary working directory (for example, a book folder) for executable code.
pub fn runtime() -> Result<PathBuf> {
    reader_speech::discover_workspace_root().context("Local speech runtime missing")
}
pub const OMNI_LOCAL: &str = "omnivoice";
// Older preferences, queue entries and cast files can still use this key.
pub const LEGACY_OMNI: &str = "OmniVoice · Native";

pub fn canonical_engine(engine: &str) -> &str {
    if engine == LEGACY_OMNI {
        OMNI_LOCAL
    } else {
        engine
    }
}

// Keep the cache namespace of the personal voice library. The old runtime-only
// catalog could contain different recordings under the same voice IDs.
fn cache_engine(engine: &str) -> &str {
    if canonical_engine(engine) == OMNI_LOCAL {
        LEGACY_OMNI
    } else {
        engine
    }
}

const OMNI_CLIP_VERSION: &str = "v3-omni-zero-edges";

fn clip_version(engine: &str) -> &'static str {
    if canonical_engine(engine) == OMNI_LOCAL {
        OMNI_CLIP_VERSION
    } else {
        "v1"
    }
}

pub(super) fn worker(
    engine: &str,
    cuda: bool,
    cancel: &AtomicBool,
    workspace: &Path,
) -> Result<reader_speech::TtsWorker> {
    let engine = canonical_engine(engine);
    let mut config = super::model_install::config(engine, cuda)?;
    if engine == OMNI_LOCAL {
        let folder = workspace.join("voices");
        fs::create_dir_all(&folder)?;
        config.voice_dir = Some(reader_speech::PresetStore::new(&folder)?.root().to_owned());
    }
    if cuda {
        ensure!(
            matches!(engine, "vieneu" | "omnivoice"),
            "Unsupported CUDA engine"
        );
        config.device = reader_speech::Device::Cuda;
    }
    reader_speech::TtsWorker::spawn(config, cancel)
}

// Grouped presets store variants beside the base. Legacy variants instead use
// separate folders and worker-specific ordering. Let the worker handle those
// catalogs, duplicate IDs and languages outside Studio's supported set.
fn local_picker_voices(
    store: &reader_speech::PresetStore,
    language: &str,
) -> Result<Option<Vec<reader_speech::Voice>>> {
    if !super::studio::LANGUAGES.contains(&language) {
        return Ok(None);
    }
    let mut voices = store.list_user_voices(None)?;
    let mut seen = BTreeMap::new();
    for voice in &voices {
        let Some(folder) = voice.preview.as_deref().and_then(Path::parent) else {
            return Ok(None);
        };
        if !voice.is_base_voice() && seen.get(voice.base_voice_id.as_str()) != Some(&folder) {
            return Ok(None);
        }
        if seen.insert(voice.id.as_str(), folder).is_some() {
            return Ok(None);
        }
    }
    voices.retain(|v| v.supports_language(language));
    Ok(Some(voices))
}

pub fn list_voices(
    engine: &str,
    language: &str,
    cuda: bool,
    book: &Book,
    ctx: &ContextJob,
) -> Result<Outcome> {
    let omni = canonical_engine(engine) == OMNI_LOCAL;
    let _lease = omni
        .then(|| super::voices::lease(&ctx.workspace, false))
        .transpose()?;
    let local = if omni {
        ctx.control.checkpoint()?;
        let store = reader_speech::PresetStore::new(ctx.workspace.join("voices"))?;
        let voices = local_picker_voices(&store, language)?;
        ctx.control.checkpoint()?;
        voices
    } else {
        None
    };
    let tts;
    let voices = if let Some(voices) = &local {
        voices.iter().collect()
    } else {
        tts = worker(engine, cuda, &ctx.control.cancel, &ctx.workspace)?;
        tts.voices_for_language(language)
    };
    let catalog =
        super::casting::gender::DraftCatalog::load(&ctx.workspace, book, engine, &voices)?;
    ctx.control.checkpoint()?;
    Ok(Outcome::Voices(
        voices.into_iter().map(|v| v.id.clone()).collect(),
        catalog,
    ))
}
#[test]
fn omni_picker_filters_presets_and_honors_cancellation_without_a_worker() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ctx = ContextJob {
        control: Default::default(),
        tx: None,
        language: "en",
        workspace: dir.path().to_owned(),
    };
    let id = "1234567890abcdef1234567890abcdef";
    let folder = dir.path().join("voices").join(id);
    fs::create_dir_all(&folder)?;
    write_silence_wav(&folder.join("reference.wav"), 100)?;
    fs::write(
        folder.join("voice.json"),
        r#"{"label":"Synthetic","language":"vi","text":"test"}"#,
    )?;
    let source = dir.path().join("story.txt");
    fs::write(&source, "A line of dialogue.")?;
    let library = dir.path().join("Books");
    fs::create_dir(&library)?;
    let project = reader_importer::import_book(&source, &library, "vi", "vi")?;
    let book = reader_storage::open_project(&project)?;
    fs::write(
        dir.path().join("voice-traits.json"),
        serde_json::to_vec(&serde_json::json!({ id: {"gender":"female","tone":""} }))?,
    )?;
    let Outcome::Voices(ids, catalog) = list_voices(OMNI_LOCAL, "vi", true, &book, &ctx)? else {
        panic!("Expected voice picker results");
    };
    assert_eq!(ids, [id]);
    assert!(catalog.allows(id, true));
    let male = reader_script::identities::EXTRA_MALE;
    assert_eq!(catalog.genders.rank(male, id), None);
    let Outcome::Voices(ids, catalog) = list_voices(OMNI_LOCAL, "de", false, &book, &ctx)? else {
        panic!("Expected voice picker results");
    };
    assert!(ids.is_empty() && !catalog.allows(id, false));
    let store = reader_speech::PresetStore::new(dir.path().join("voices"))?;
    assert!(local_picker_voices(&store, "unknown")?.is_none());
    let extra = dir
        .path()
        .join("voices")
        .join("abcdef1234567890abcdef1234567890");
    fs::create_dir(&extra)?;
    fs::copy(folder.join("reference.wav"), extra.join("reference.wav"))?;
    fs::write(
        extra.join("voice.json"),
        serde_json::to_vec(&serde_json::json!({
            "label":"Synthetic", "language":"vi", "text":"test", "base_voice_id":id, "emotion":"happy"
        }))?,
    )?;
    assert_eq!(store.list_user_voices(None)?.len(), 2);
    assert!(local_picker_voices(&store, "vi")?.is_none());
    ctx.control.cancel.store(true, Ordering::Release);
    assert!(list_voices(OMNI_LOCAL, "vi", false, &book, &ctx).is_err());
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum AudioPhase {
    Preparing,
    Analyzing,
    Casting,
    Rendering { api: bool, cuda: bool },
    Chapter(usize, usize),
    Passage(usize, usize, usize, usize),
    Saved(usize, usize, bool),
    Encoding,
    Pause(bool),
    Stopping,
    Cancelled,
    Missing,
    Attention,
    Done,
}

pub struct ContextJob {
    pub control: Arc<Control>,
    pub tx: Option<Dispatcher>,
    pub language: &'static str,
    pub workspace: PathBuf,
}
impl ContextJob {
    pub(crate) fn activity(&self, phase: AudioPhase) {
        if let Some(tx) = &self.tx {
            tx.send(Event::AudioActivity(self.control.parallel_id, phase));
        }
    }
    pub(super) fn progress(&self, fraction: f32, text: String) {
        if let Some(tx) = &self.tx {
            tx.send(if self.control.parallel_id > 0 {
                Event::OtherProgress(self.control.parallel_id, fraction, text)
            } else {
                Event::Progress(fraction, text)
            });
        }
    }
    pub(super) fn local<'a>(&self, vi: &'a str, en: &'a str) -> &'a str {
        crate::i18n::text(self.language, en, vi)
    }
}

/// Optional last step of a confirmed AI import. It always opens the newly published project.
pub struct Narration {
    pub engine: String,
    pub cuda: bool,
    pub destination: PathBuf,
}
impl Narration {
    fn reopen(project: &Path, language: &str) -> Result<(Book, usize)> {
        project.parent().context("Missing library")?;
        let book = reader_storage::open_project(project).context("Cannot reopen new book")?;
        let edition = book
            .languages
            .iter()
            .position(|l| l == language)
            .or_else(|| {
                book.chapters
                    .iter()
                    .all(|c| c.source_language.split('-').next() == Some(language))
                    .then(|| book.languages.iter().position(|l| l == "original"))
                    .flatten()
            })
            .context("The requested edition is unavailable")?;
        Ok((book, edition))
    }

    pub fn finish(&self, ctx: &ContextJob, project: &Path, language: &str) -> Result<()> {
        let (book, edition) = Self::reopen(project, language)?;
        let output = Render {
            book: Arc::new(book),
            chapter: 0,
            edition,
            scope: 2,
            format: 1,
            stereo: false,
            markup: false,
            reuse: false,
            preview: false,
            preview_row: None,
            engine: self.engine.clone(),
            cuda: self.cuda,
            voice: String::new(),
            roles: BTreeMap::new(),
            pause_ms: 250,
            cover: true,
            destination: self.destination.clone(),
        };
        output.run(ctx)?;
        Ok(())
    }
}

#[derive(PartialEq, Eq)]
pub struct Render {
    pub book: Arc<Book>,
    pub chapter: usize,
    pub edition: usize,
    pub scope: i32,
    pub format: i32,
    pub stereo: bool,
    pub markup: bool,
    pub reuse: bool,
    pub preview: bool,
    pub preview_row: Option<usize>,
    pub engine: String,
    pub cuda: bool,
    pub voice: String,
    pub roles: BTreeMap<String, String>,
    pub pause_ms: u32,
    pub cover: bool,
    pub destination: PathBuf,
}

pub fn roles(input: &str) -> Result<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    for line in input.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (role, voice) = line
            .split_once('=')
            .context("Phân vai không hợp lệ · Invalid cast")?;
        let (role, voice) = (role.trim(), voice.trim());
        ensure!(
            !role.is_empty()
                && !voice.is_empty()
                && result.insert(role.to_owned(), voice.to_owned()).is_none(),
            "Phân vai không hợp lệ · Invalid cast"
        );
    }
    Ok(result)
}

fn text_for<'a>(row: &'a Row, original: bool, ctx: &ContextJob) -> Result<&'a str> {
    if original || row.source.trim().is_empty() {
        return Ok(&row.source);
    }
    ensure!(
        !row.stale,
        "{}",
        ctx.local("Có câu cần duyệt lại.", "A translation needs review.")
    );
    row.translation
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .context(ctx.local("Thiếu bản dịch.", "Missing translation."))
}

fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

struct Clips {
    dir: PathBuf,
    db: Connection,
}
impl Clips {
    fn open(root: &Path) -> Result<Self> {
        let dir = root.join("clips");
        fs::create_dir_all(&dir)?;
        let db = Connection::open(dir.join("receipts.sqlite3"))?;
        chapter_cache::init_clips_schema(&db)?;
        Ok(Self { dir, db })
    }
    fn begin_run(&self, run_id: &str, job_key: &str) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO clip_runs(run_id,job_key,started_at,completed_at) VALUES (?,?,?,NULL)",
            params![run_id, job_key, chapter_cache::now_unix()],
        )?;
        Ok(())
    }
    fn render(&self, spec: &[&str], make: impl FnOnce(&Path) -> Result<()>) -> Result<PathBuf> {
        self.render_inner(None, spec, false, make)
    }
    fn render_for_run(
        &self,
        run_id: &str,
        spec: &[&str],
        force: bool,
        make: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<PathBuf> {
        self.render_inner(Some(run_id), spec, force, make)
    }
    fn render_inner(
        &self,
        run_id: Option<&str>,
        spec: &[&str],
        force: bool,
        make: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<PathBuf> {
        let key = format!("{:x}", Sha256::digest(serde_json::to_vec(spec)?));
        if !force {
            // Cleanup takes the same writer lock. Look up and validate the current
            // receipt under that lock, then protect the WAV before releasing it.
            let tx = self.clip_transaction()?;
            if let Some((hash, ephemeral)) = Self::receipt(&tx, &key)?
                && chapter_cache::is_sha256_hex(&hash)
            {
                let path = self.dir.join(format!("{hash}.wav"));
                if chapter_cache::check_regular_file(&path).is_ok()
                    && digest(&path).is_ok_and(|d| d == hash)
                    && reader_speech::validate_wav(&path).is_ok()
                {
                    if let Some(run_id) = run_id {
                        Self::protect_clip(&tx, run_id, &key, &hash)?;
                    } else if ephemeral != 0 {
                        tx.execute("UPDATE clips SET ephemeral=0 WHERE key=?", [&key])?;
                    }
                    tx.commit()?;
                    return Ok(path);
                }
            }
        }

        // Never hold the writer lock across synthesis. Keep the staged WAV
        // until publication so cleanup cannot force another synthesis call.
        let stage = tempfile::tempdir_in(&self.dir)?;
        let tmp = stage.path().join("clip.wav");
        make(&tmp)?;
        chapter_cache::check_regular_file(&tmp)?;
        // Both the preview and export paths use the clip version as the
        // first key field. Never trim a cache hit or another engine's WAV.
        if spec.first().copied() == Some(OMNI_CLIP_VERSION) {
            omni_edges::trim_staged(&tmp)?;
        }
        reader_speech::validate_wav(&tmp)?;
        let hash = digest(&tmp)?;
        let path = self.dir.join(format!("{hash}.wav"));
        let tx = self.clip_transaction()?;
        // A preview may have promoted the receipt while synthesis was running.
        let receipt = Self::receipt(&tx, &key)?;
        let ephemeral = run_id.is_some() && !matches!(receipt, Some((_, 0)));
        tx.execute(
            "INSERT OR REPLACE INTO clips(key,digest,ephemeral) VALUES (?,?,?)",
            params![&key, &hash, ephemeral],
        )?;
        if let Some(run_id) = run_id {
            Self::protect_clip(&tx, run_id, &key, &hash)?;
        }
        if fs::hard_link(&tmp, &path).is_err() {
            // Reuse identical content, or replace corrupt bytes directly from
            // staging. Never unlink a live target before a fallible rename.
            let replace = match fs::symlink_metadata(&path) {
                Ok(_) => {
                    chapter_cache::check_regular_file(&path)?;
                    digest(&path)? != hash
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => true,
                Err(err) => return Err(err.into()),
            };
            if replace {
                fs::rename(&tmp, &path)?;
            }
        }
        tx.commit()?;

        // Only retire the previous WAV after the replacement is durable. A
        // rollback must never restore a receipt whose file we already removed.
        if let Some((old_hash, 1)) = receipt
            && old_hash != hash
            && chapter_cache::is_sha256_hex(&old_hash)
        {
            self.remove_unused_clip(&old_hash);
        }
        Ok(path)
    }

    fn clip_transaction(&self) -> rusqlite::Result<rusqlite::Transaction<'_>> {
        rusqlite::Transaction::new_unchecked(&self.db, rusqlite::TransactionBehavior::Immediate)
    }

    fn receipt(
        db: &rusqlite::Transaction<'_>,
        key: &str,
    ) -> rusqlite::Result<Option<(String, i64)>> {
        db.query_row(
            "SELECT digest, ephemeral FROM clips WHERE key=?",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
    }

    fn protect_clip(
        db: &rusqlite::Transaction<'_>,
        run_id: &str,
        key: &str,
        hash: &str,
    ) -> Result<()> {
        let inserted = db.execute(
            "INSERT OR REPLACE INTO clip_refs(run_id,clip_key,digest)
             SELECT run_id,?2,?3 FROM clip_runs WHERE run_id=?1 AND completed_at IS NULL",
            params![run_id, key, hash],
        )?;
        ensure!(inserted == 1, "Clip run is no longer active");
        Ok(())
    }

    fn remove_unused_clip(&self, hash: &str) {
        // Best effort after publication. If another writer wins, never unlink
        // without rechecking references while holding the writer lock.
        let Ok(tx) = self.clip_transaction() else {
            return;
        };
        let referenced = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM clips WHERE digest=?1)
                 OR EXISTS(
                     SELECT 1 FROM clip_refs rc
                     JOIN clip_runs r ON r.run_id = rc.run_id
                     WHERE r.completed_at IS NULL AND rc.digest = ?1
                 )",
            [hash],
            |r| r.get::<_, bool>(0),
        );
        if matches!(referenced, Ok(false)) {
            let _ = chapter_cache::remove_tracked_file(&self.dir.join(format!("{hash}.wav")));
        }
    }

    fn finish_run_and_cleanup(&self, run_id: &str, job_key: &str) -> Result<u64> {
        let now = chapter_cache::now_unix();
        let mut to_complete = vec![run_id.to_owned()];
        {
            let mut stmt = self.db.prepare(
                "SELECT run_id FROM clip_runs WHERE job_key=? AND completed_at IS NULL AND run_id<>?",
            )?;
            let mut rows = stmt.query(params![job_key, run_id])?;
            while let Some(row) = rows.next()? {
                let other: String = row.get(0)?;
                if !chapter_cache::is_live_run(&other) {
                    to_complete.push(other);
                }
            }
        }
        let tx = self.clip_transaction()?;
        {
            let mut complete = tx.prepare("UPDATE clip_runs SET completed_at=? WHERE run_id=?")?;
            for id in &to_complete {
                complete.execute(params![now, id])?;
            }
        }
        chapter_cache::delete_completed_clip_runs(&tx)?;
        // Commit before unlinking WAVs. Each sweep batch takes its own writer lock.
        tx.commit()?;
        let (freed, _) = chapter_cache::sweep_ephemeral_clips(&self.dir, &self.db)?;
        Ok(freed)
    }
}

#[cfg(test)]
pub(super) fn write_silence_wav(path: &Path, ms: u32) -> Result<()> {
    use std::io::Write;

    const RATE: u32 = 24_000;
    let frames = (u64::from(ms) * u64::from(RATE) / 1000).max(1);
    let data_size = u32::try_from(frames.saturating_mul(2)).context("Silence overflow")?;
    let riff_size = 36u32.checked_add(data_size).context("Silence overflow")?;
    let mut file = io::BufWriter::new(File::create(path)?);
    file.write_all(b"RIFF")?;
    file.write_all(&riff_size.to_le_bytes())?;
    file.write_all(b"WAVE")?;
    file.write_all(b"fmt ")?;
    file.write_all(&16u32.to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?;
    file.write_all(&RATE.to_le_bytes())?;
    file.write_all(&(RATE * 2).to_le_bytes())?;
    file.write_all(&2u16.to_le_bytes())?;
    file.write_all(&16u16.to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&data_size.to_le_bytes())?;
    let zeros = [0u8; 4096];
    let mut remaining = data_size as usize;
    while remaining > 0 {
        let chunk = remaining.min(zeros.len());
        file.write_all(&zeros[..chunk])?;
        remaining -= chunk;
    }
    file.flush()?;
    Ok(())
}

pub(super) fn wav_quiet_edge_ms(path: &Path, limit_ms: u32, tail: bool) -> Result<u32> {
    use io::{Read, Seek, SeekFrom};
    if limit_ms == 0 {
        return Ok(0);
    }
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    ensure!(file_len >= 44, "WAV too small");
    let mut riff = [0u8; 12];
    file.read_exact(&mut riff)?;
    ensure!(
        &riff[0..4] == b"RIFF" && &riff[8..12] == b"WAVE",
        "Invalid WAV"
    );
    let mut pos = 12u64;
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    let mut data: Option<(u64, u32)> = None;
    while pos + 8 <= file_len {
        let mut hdr = [0u8; 8];
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut hdr)?;
        let size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let start = pos + 8;
        let end = start.checked_add(u64::from(size)).context("WAV overflow")?;
        if end > file_len {
            break;
        }
        if &hdr[0..4] == b"fmt " && size >= 16 {
            let mut body = [0u8; 16];
            file.read_exact(&mut body)?;
            fmt = Some((
                u16::from_le_bytes([body[0], body[1]]),
                u16::from_le_bytes([body[2], body[3]]),
                u32::from_le_bytes([body[4], body[5], body[6], body[7]]),
                u16::from_le_bytes([body[14], body[15]]),
            ));
        } else if &hdr[0..4] == b"data" && data.is_none() {
            data = Some((start, size));
        }
        pos = end + u64::from(size & 1);
    }
    let (format, channels, rate, bits) = fmt.context("Missing fmt")?;
    let (data_start, data_size) = data.context("Missing data")?;
    ensure!(
        format == 1 && (1..=8).contains(&channels) && (8000..=192000).contains(&rate) && bits == 16,
        "Unsupported WAV"
    );
    let frame_bytes = u64::from(channels) * 2;
    let frames = u64::from(data_size) / frame_bytes;
    let step = (u64::from(rate) / 100).max(1);
    let limit_frames = (u64::from(limit_ms) * u64::from(rate) / 1000).min(frames);
    let quiet_power = (32768.0 * 10.0_f64.powf(-46.0 / 20.0)).powi(2);
    let mut buf = vec![0u8; (step * frame_bytes) as usize];
    let mut quiet = 0u64;
    while quiet < limit_frames {
        let take = step.min(limit_frames - quiet);
        let start_frame = if tail { frames - quiet - take } else { quiet };
        let byte_len = (take * frame_bytes) as usize;
        file.seek(SeekFrom::Start(data_start + start_frame * frame_bytes))?;
        file.read_exact(&mut buf[..byte_len])?;
        let mut power = 0u64;
        let mut samples = 0u64;
        for pair in buf[..byte_len].as_chunks::<2>().0 {
            let s = i64::from(i16::from_le_bytes([pair[0], pair[1]]));
            power = power.saturating_add((s * s) as u64);
            samples += 1;
        }
        if samples > 0 && power as f64 >= samples as f64 * quiet_power {
            break;
        }
        quiet += take;
    }
    Ok(((quiet * 1000) / u64::from(rate)) as u32)
}

fn preview_silence(ms: u32) -> rodio::source::Zero {
    rodio::source::Zero::new_samples(1, 24_000, 24 * ms as usize)
}

#[test]
fn preview_gaps_have_exact_duration_and_no_signal() {
    use rodio::Source;
    for ms in [1, 125, 160, 280, 400, 525, 1_500, 10_000] {
        let gap = preview_silence(ms);
        assert_eq!((gap.channels(), gap.sample_rate()), (1, 24_000));
        assert_eq!(
            gap.inspect(|&s| assert_eq!(s, 0.)).count(),
            24 * ms as usize
        );
    }
}

fn listen_sequence(items: &[(PathBuf, u32)], control: &Control) -> Result<()> {
    let mut stream = rodio::OutputStreamBuilder::open_default_stream()?;
    stream.log_on_drop(false);
    let sink = rodio::Sink::connect_new(stream.mixer());
    #[cfg(test)]
    sink.set_volume(0.);
    for (path, pause_ms) in items {
        control.checkpoint()?;
        sink.append(rodio::Decoder::try_from(File::open(path)?)?);
        if *pause_ms > 0 {
            sink.append(preview_silence(*pause_ms));
        }
    }
    while !sink.empty() {
        if control.pause.load(Ordering::Relaxed) {
            sink.pause();
            control.checkpoint()?;
            sink.play();
        }
        control.checkpoint()?;
        thread::sleep(Duration::from_millis(40));
    }
    Ok(())
}

pub(super) fn listen(path: &Path, ctx: &ContextJob) -> Result<()> {
    use rodio::Source;
    let control = &ctx.control;
    let mut stream = rodio::OutputStreamBuilder::open_default_stream()?;
    stream.log_on_drop(false);
    let sink = rodio::Sink::connect_new(stream.mixer());
    #[cfg(test)]
    sink.set_volume(0.);
    let clip = rodio::Decoder::try_from(File::open(path)?)?;
    let duration = clip.total_duration().filter(|d| !d.is_zero());
    sink.append(clip);
    let mut previous = None;
    while !sink.empty() {
        if let Some(total) = duration {
            let elapsed = sink.get_pos().min(total);
            let step = elapsed.as_millis() / 200;
            if previous != Some(step) {
                previous = Some(step);
                ctx.progress(
                    elapsed.as_secs_f32() / total.as_secs_f32(),
                    format!("{} / {}", super::clock(elapsed), super::clock(total)),
                );
            }
        }
        if control.pause.load(Ordering::Relaxed) {
            sink.pause();
            control.checkpoint()?;
            sink.play();
        }
        control.checkpoint()?;
        thread::sleep(Duration::from_millis(40));
    }
    Ok(())
}

fn check_locked_cast(
    ctx: &ContextJob,
    book: &Book,
    edition: usize,
    engine: &str,
    voice: &str,
    assigned: &BTreeMap<String, String>,
    migrated_only: bool,
) -> Result<()> {
    if (!migrated_only || book.migrated())
        && let Some(saved) = super::local::optional_cast(&ctx.workspace, book, edition, engine)?
        && saved.locked
    {
        ensure!(
            saved.voice == voice && roles(&saved.speakers)? == *assigned,
            "{}",
            ctx.local(
                "Hãy nạp phân vai đã khóa trước khi tạo audio.",
                "Load the locked cast before synthesizing audio."
            )
        );
    }
    Ok(())
}

fn resolve_voice_for_part(
    worker: &mut reader_speech::TtsWorker,
    voice: &str,
    language: &str,
    dialogue: bool,
    row_emotion: &str,
    tag_emotion: Option<&str>,
    cancel: &AtomicBool,
) -> Result<reader_speech::Voice> {
    let mut selected = worker.resolve_voice(voice, language, cancel)?;
    if worker.engine() == reader_speech::Engine::OmniVoice && (tag_emotion.is_some() || dialogue) {
        let mood = tag_emotion.unwrap_or(row_emotion);
        let base = if selected.base_voice_id.is_empty() {
            selected.id.clone()
        } else {
            selected.base_voice_id.clone()
        };
        let variant = |emotion: &str| {
            worker.voices().iter().find(|v| {
                v.base_voice_id == base && v.emotion == emotion && v.supports_language(language)
            })
        };
        if let Some(voice) = variant(mood) {
            selected = voice.clone();
        } else if let Some(neutral) = variant("neutral") {
            selected = neutral.clone();
        }
    }
    Ok(selected)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectionOverride {
    pub span_id: i64,
    pub text: String,
    pub dialogue: bool,
    pub role: String,
    pub voice_role: String,
    pub emotion: String,
    pub pauses: Vec<(usize, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewTarget {
    Direction(DirectionOverride),
    Role(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewSegment {
    pub text: String,
    pub voice: String,
    pub dialogue: bool,
    pub row_emotion: String,
    pub tag_emotion: Option<&'static str>,
    pub gap_ms: u32,
    pub silence_ms: u32,
}

#[derive(Clone, PartialEq, Eq)]
pub struct DraftPreview {
    pub book: Arc<Book>,
    pub chapter: usize,
    pub edition: usize,
    pub target: PreviewTarget,
    pub engine: String,
    pub cuda: bool,
    pub voice: String,
    pub roles: BTreeMap<String, String>,
    pub markup: bool,
    pub pause_ms: u32,
}

// An empty map is intentional single-voice mode. An old multi-voice job
// must not silently inherit the narrator for a newly recognized extra.
fn passage_voice<'a>(
    ctx: &ContextJob,
    roles: &'a BTreeMap<String, String>,
    key: &str,
    explicit: Option<&'a str>,
    default: &'a str,
) -> Result<&'a str> {
    if let Some(voice) = explicit.or_else(|| roles.get(key).map(String::as_str)) {
        return Ok(voice);
    }
    ensure!(
        roles.is_empty() || crate::casting::gender::extra(key).is_none(),
        "{} ({key})",
        ctx.local(
            "Thiếu giọng vai phụ. Hãy ghép giọng lại và tạo tác vụ mới.",
            "Missing supporting voice. Match voices again and create a new task."
        )
    );
    Ok(default)
}

impl DraftPreview {
    pub fn check_cast(&self, ctx: &ContextJob) -> Result<()> {
        check_locked_cast(
            ctx,
            &self.book,
            self.edition,
            &self.engine,
            &self.voice,
            &self.roles,
            false,
        )
    }

    pub fn plan_rows(
        &self,
        rows: &[Row],
        original: bool,
        ctx: &ContextJob,
    ) -> Result<Vec<PreviewSegment>> {
        let (
            target_idx,
            target_text,
            dialogue,
            row_emotion,
            effective_role,
            target_voice_role,
            target_pauses,
        ) = match &self.target {
            PreviewTarget::Direction(ov) => {
                let target_idx = rows
                    .iter()
                    .position(|r| r.id == Some(ov.span_id))
                    .context("Passage changed")?;
                let row = &rows[target_idx];
                let effective_role = if !ov.dialogue
                    && row.segment_type == "inner_thought"
                    && !ov.voice_role.is_empty()
                {
                    "character"
                } else {
                    ov.role.as_str()
                };
                (
                    target_idx,
                    ov.text.as_str(),
                    ov.dialogue,
                    ov.emotion.as_str(),
                    effective_role,
                    ov.voice_role.as_str(),
                    ov.pauses.as_slice(),
                )
            }
            PreviewTarget::Role(role_key) => {
                let mut chosen = None;
                let mut last_err = None;
                for (i, row) in rows.iter().enumerate() {
                    if row.voice_role().trim() != role_key {
                        continue;
                    }
                    match text_for(row, original, ctx) {
                        Ok(text) if !reader_script::reading::speech_parts(text).is_empty() => {
                            chosen = Some(i);
                            break;
                        }
                        Ok(_) => {}
                        Err(err) => {
                            if last_err.is_none() {
                                last_err = Some(err);
                            }
                        }
                    }
                }
                let target_idx = match chosen {
                    Some(i) => i,
                    None => match last_err {
                        Some(err) => return Err(err),
                        None => anyhow::bail!("No readable sample in this passage"),
                    },
                };
                let row = &rows[target_idx];
                let target_text = text_for(row, original, ctx)?;
                (
                    target_idx,
                    target_text,
                    row.segment_type == "dialogue",
                    row.emotion.as_str(),
                    row.role.as_str(),
                    row.voice_role(),
                    row.pauses.as_slice(),
                )
            }
        };
        let next_spoken = if self.markup {
            None
        } else {
            rows.iter()
                .enumerate()
                .skip(target_idx + 1)
                .find_map(|(i, row)| {
                    let piece = if original || row.source.trim().is_empty() {
                        row.source.as_str()
                    } else {
                        row.translation.as_deref().unwrap_or("")
                    };
                    (!reader_script::reading::speech_parts(piece).is_empty()).then_some(i)
                })
        };
        let mut script = String::new();
        let mut ends = Vec::with_capacity(rows.len());
        let mut view = Vec::with_capacity(rows.len());
        for (i, row) in rows.iter().enumerate() {
            if i == target_idx {
                script.push_str(target_text);
                view.push(super::narration::DraftRow {
                    source: &row.source,
                    role: effective_role,
                    voice_role: target_voice_role,
                    pauses: target_pauses,
                });
            } else {
                if self.markup || next_spoken == Some(i) {
                    let piece = if original || row.source.trim().is_empty() {
                        row.source.as_str()
                    } else {
                        row.translation.as_deref().unwrap_or("")
                    };
                    script.push_str(piece);
                }
                view.push(super::narration::DraftRow {
                    source: &row.source,
                    role: &row.role,
                    voice_role: row.voice_role(),
                    pauses: &row.pauses,
                });
            }
            ends.push(script.len());
        }
        let parts = super::narration::parts_for_rows(
            &script,
            &ends,
            &view,
            self.markup,
            super::narration::Pauses::Minimum(self.pause_ms),
        )?;
        let segments: Vec<PreviewSegment> = parts
            .into_iter()
            .filter(|phrase| phrase.row == target_idx)
            .map(|phrase| {
                let voice = passage_voice(
                    ctx,
                    &self.roles,
                    target_voice_role.trim(),
                    phrase.voice,
                    &self.voice,
                )?
                .to_owned();
                Ok(PreviewSegment {
                    text: phrase.text.to_owned(),
                    voice,
                    dialogue,
                    row_emotion: row_emotion.to_owned(),
                    tag_emotion: phrase.emotion,
                    gap_ms: phrase.gap,
                    silence_ms: phrase.silence,
                })
            })
            .collect::<Result<_>>()?;
        ensure!(!segments.is_empty(), "No readable sample in this passage");
        Ok(segments)
    }

    pub fn run(&self, ctx: &ContextJob) -> Result<Outcome> {
        ctx.control.checkpoint()?;
        let chapter = self.book.chapters.get(self.chapter).context("No chapter")?;
        let edition = self
            .book
            .languages
            .get(self.edition)
            .context("Unknown edition")?;
        ensure!(!self.engine.is_empty(), "Select an engine");
        self.check_cast(ctx)?;
        let code = chapter
            .source_language
            .split(['-', '_'])
            .next()
            .unwrap_or("");
        let original = edition == "original" || code == edition;
        let language = if original { code } else { edition };
        let (rows, _pending) = self.book.read_parts(chapter.id, edition)?;
        let segments = self.plan_rows(&rows, original, ctx)?;
        fs::create_dir_all(&ctx.workspace)?;
        let cache = Clips::open(&ctx.workspace)?;
        let _lease = (canonical_engine(&self.engine) == OMNI_LOCAL)
            .then(|| super::voices::lease(&ctx.workspace, false))
            .transpose()?;
        let mut synth = worker(&self.engine, self.cuda, &ctx.control.cancel, &ctx.workspace)?;
        let total = segments.len();
        let mut rendered = Vec::with_capacity(total);
        for (i, seg) in segments.iter().enumerate() {
            ctx.control.checkpoint()?;
            ctx.progress(
                i as f32 / total as f32 * 0.85,
                format!("{} {}/{}", ctx.local("Đoạn", "Passage"), i + 1, total),
            );
            let selected = resolve_voice_for_part(
                &mut synth,
                &seg.voice,
                language,
                seg.dialogue,
                &seg.row_emotion,
                seg.tag_emotion,
                &ctx.control.cancel,
            )?;
            let clip = cache.render(
                &[
                    clip_version(&self.engine),
                    synth.device().as_str(),
                    cache_engine(&self.engine),
                    language,
                    &selected.id,
                    &selected.audio_revision,
                    &seg.text,
                ],
                |path| {
                    synth.synthesize(
                        language,
                        &selected.id,
                        &seg.text,
                        path,
                        &ctx.control.cancel,
                    )?;
                    Ok(())
                },
            )?;
            rendered.push(clip);
        }
        let mut playlist = Vec::with_capacity(rendered.len());
        for (i, clip) in rendered.iter().enumerate() {
            let seg = &segments[i];
            let pause_ms = if seg.gap_ms == 0 {
                seg.silence_ms
            } else {
                let tail = wav_quiet_edge_ms(clip, seg.gap_ms, true).unwrap_or(0);
                let rem = seg.gap_ms.saturating_sub(tail);
                let head = rendered
                    .get(i + 1)
                    .and_then(|next| wav_quiet_edge_ms(next, rem, false).ok())
                    .unwrap_or(0);
                rem.saturating_sub(head).saturating_add(seg.silence_ms)
            };
            playlist.push((clip.clone(), pause_ms));
        }
        ctx.progress(0.9, ctx.local("Đang phát mẫu…", "Playing sample…").into());
        listen_sequence(&playlist, &ctx.control)?;
        Ok(Outcome::Preview)
    }
}

#[derive(Clone, Copy)]
struct RenderConfig {
    paragraph_pause_ms: Option<u32>,
    speed: f32,
    bitrate: u32,
    force_chapter: Option<usize>,
}
impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            paragraph_pause_ms: None,
            speed: 1.0,
            bitrate: 0,
            force_chapter: None,
        }
    }
}

trait PartSynth {
    fn device_name(&self) -> &str;
    #[allow(clippy::too_many_arguments)]
    fn synthesize_part(
        &mut self,
        language: &str,
        voice: &str,
        dialogue: bool,
        row_emotion: &str,
        tag_emotion: Option<&str>,
        text: &str,
        clips: &Clips,
        run_id: Option<&str>,
        force: bool,
        cancel: &AtomicBool,
    ) -> Result<PathBuf>;
}

#[derive(Default)]
struct PartVoiceCache {
    automatic: Option<(String, String, String)>,
}

impl PartVoiceCache {
    fn resolve(
        &mut self,
        language: &str,
        voice: &str,
        dialogue: bool,
        tag_emotion: Option<&str>,
        lookup: impl FnOnce() -> Result<(String, String)>,
    ) -> Result<(String, String)> {
        let plain = voice.is_empty() && !dialogue && tag_emotion.is_none();
        if plain
            && let Some((tag, id, revision)) = &self.automatic
            && tag == language
        {
            return Ok((id.clone(), revision.clone()));
        }

        // Even a failed lookup can refresh the worker's catalog.
        self.automatic = None;
        let (id, revision) = lookup()?;
        if plain {
            self.automatic = Some((language.to_owned(), id.clone(), revision.clone()));
        }
        Ok((id, revision))
    }
}

struct LazyWorkerSynth<'a> {
    engine: &'a str,
    cuda: bool,
    workspace: &'a Path,
    _lease: Option<File>,
    worker: Option<(reader_speech::TtsWorker, PartVoiceCache)>,
}
impl<'a> LazyWorkerSynth<'a> {
    fn new(engine: &'a str, cuda: bool, workspace: &'a Path) -> Self {
        Self {
            engine,
            cuda,
            workspace,
            _lease: None,
            worker: None,
        }
    }
    fn ensure_worker(
        &mut self,
        cancel: &AtomicBool,
    ) -> Result<&mut (reader_speech::TtsWorker, PartVoiceCache)> {
        if self.worker.is_none() {
            if canonical_engine(self.engine) == OMNI_LOCAL && self._lease.is_none() {
                self._lease = Some(super::voices::lease(self.workspace, false)?);
            }
            let worker = worker(self.engine, self.cuda, cancel, self.workspace)?;
            self.worker = Some((worker, PartVoiceCache::default()));
        }
        Ok(self.worker.as_mut().unwrap())
    }
}
impl PartSynth for LazyWorkerSynth<'_> {
    fn device_name(&self) -> &str {
        if self.cuda { "cuda" } else { "cpu" }
    }
    fn synthesize_part(
        &mut self,
        language: &str,
        voice: &str,
        dialogue: bool,
        row_emotion: &str,
        tag_emotion: Option<&str>,
        text: &str,
        clips: &Clips,
        run_id: Option<&str>,
        force: bool,
        cancel: &AtomicBool,
    ) -> Result<PathBuf> {
        let engine = cache_engine(self.engine);
        let (worker, voices) = self.ensure_worker(cancel)?;
        let (id, revision) = voices.resolve(language, voice, dialogue, tag_emotion, || {
            let selected = resolve_voice_for_part(
                worker,
                voice,
                language,
                dialogue,
                row_emotion,
                tag_emotion,
                cancel,
            )?;
            Ok((selected.id, selected.audio_revision))
        })?;
        let spec = [
            clip_version(engine),
            worker.device().as_str(),
            engine,
            language,
            &id,
            &revision,
            text,
        ];
        let make = |path: &Path| {
            // Catalog IDs are trimmed and nonempty. This exact ID is still present,
            // so synthesize's explicit lookup cannot take the refresh-on-miss path.
            worker.synthesize(language, &id, text, path, cancel)?;
            Ok(())
        };
        match run_id {
            Some(id) => clips.render_for_run(id, &spec, force, make),
            None => clips.render(&spec, make),
        }
    }
}

impl Render {
    fn chapters(&self) -> Result<Vec<&reader_storage::Chapter>> {
        let current = self.book.chapters.get(self.chapter).context("No chapter")?;
        ensure!((0..=2).contains(&self.scope), "Invalid scope");
        Ok(self
            .book
            .chapters
            .iter()
            .filter(|c| {
                self.scope == 2
                    || (self.scope == 1 && c.volume == current.volume)
                    || c.id == current.id
            })
            .collect())
    }
    pub fn run(&self, ctx: &ContextJob) -> Result<Outcome> {
        self.render(ctx, None, RenderConfig::default())
    }
    pub(super) fn run_unindexed(
        &self,
        ctx: &ContextJob,
        position: (usize, usize),
    ) -> Result<Outcome> {
        self.render(ctx, Some(position), RenderConfig::default())
    }
    pub(super) fn run_configured(
        &self,
        ctx: &ContextJob,
        speed: f32,
        bitrate: u32,
        force_chapter: Option<usize>,
    ) -> Result<Outcome> {
        self.render(
            ctx,
            None,
            RenderConfig {
                // Preserve remote chapter receipts. A timing change must not
                // silently turn a cache hit into a paid TTS request.
                paragraph_pause_ms: (!self.engine.starts_with("tts:")).then_some(self.pause_ms),
                speed,
                bitrate,
                force_chapter,
            },
        )
    }
    fn render(
        &self,
        ctx: &ContextJob,
        batch: Option<(usize, usize)>,
        config: RenderConfig,
    ) -> Result<Outcome> {
        if self.engine.starts_with("tts:") {
            let mut synth = api::Remote::new(self, ctx)?;
            return self.render_with_synth(ctx, batch, config, &mut synth);
        }
        let mut synth = LazyWorkerSynth::new(&self.engine, self.cuda, &ctx.workspace);
        self.render_with_synth(ctx, batch, config, &mut synth)
    }
    fn render_with_synth(
        &self,
        ctx: &ContextJob,
        batch: Option<(usize, usize)>,
        config: RenderConfig,
        synth: &mut impl PartSynth,
    ) -> Result<Outcome> {
        let queued = ctx.control.tts_job.get().is_some() && !self.preview;
        let report = |fraction: f32, message: String| {
            if let Some((i, total)) = batch {
                ctx.progress(
                    (i as f32 + 0.2 + 0.8 * fraction) / total as f32,
                    format!("{} / {total} · {} · {message}", i + 1, self.book.title),
                );
            } else if queued && self.scope == 0 {
                // A numbered MP3 export invokes this renderer once per chapter.
                ctx.progress(
                    (self.chapter as f32 + fraction) / self.book.chapters.len().max(1) as f32,
                    message,
                );
            } else {
                ctx.progress(fraction, message);
            }
        };
        ctx.control.checkpoint()?;
        ensure!(
            if self.preview {
                self.scope == 0 && self.format == 0 && !self.reuse && config.force_chapter.is_none()
            } else {
                self.preview_row.is_none()
            },
            "Invalid passage preview scope"
        );
        ensure!(
            config.speed.is_finite() && (0.5..=3.0).contains(&config.speed),
            "Invalid playback speed"
        );
        ensure!(
            config.bitrate == 0 || (32..=320).contains(&config.bitrate),
            "Invalid audio bitrate"
        );
        let chapters = self.chapters()?;
        ensure!(
            config.force_chapter.is_none_or(|idx| idx < chapters.len()),
            "Invalid chapter"
        );
        let edition = self
            .book
            .languages
            .get(self.edition)
            .context("Unknown edition")?;
        let ext = extension(self.format)?;
        let audio = ext != "txt";
        if audio && !self.reuse {
            ensure!(!self.engine.is_empty(), "Select an engine");
            check_locked_cast(
                ctx,
                &self.book,
                self.edition,
                &self.engine,
                &self.voice,
                &self.roles,
                true,
            )?;
            // With markup the explicit voice of each spoken phrase takes priority.
            if !self.preview
                && !self.markup
                && !self.roles.is_empty()
                && !crate::casting::gender::has_both_extras(&self.roles)
            {
                for role in self.book.native_extras(&chapters)? {
                    passage_voice(ctx, &self.roles, &role, None, &self.voice)?;
                }
            }
        }
        ensure!(
            self.preview
                || self
                    .destination
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case(ext)),
            "Invalid output extension"
        );
        let parent = if self.preview {
            &ctx.workspace
        } else {
            ensure!(
                !self.destination.try_exists()?,
                "{}",
                ctx.local(
                    "Chọn tên tệp mới để giữ bản cũ.",
                    "Choose a new filename to keep the existing file."
                )
            );
            self.destination.parent().context("Invalid destination")?
        };
        let stage = tempfile::tempdir_in(parent)?;
        let path = stage.path().join(format!("output.{ext}"));
        let mut text = if !audio {
            Some((
                File::create(&path)?,
                text_export::Chapters::new(self, &chapters, edition),
            ))
        } else {
            None
        };
        let use_chapter_cache = audio && !self.reuse && !self.preview;
        let cache = if audio && !self.reuse {
            Some(Clips::open(&ctx.workspace)?)
        } else {
            None
        };
        let chapter_cache = if use_chapter_cache {
            Some(chapter_cache::ChapterCache::open(&ctx.workspace)?)
        } else {
            None
        };
        let run_guard = use_chapter_cache.then(chapter_cache::RunGuard::begin);
        let job_key = if use_chapter_cache {
            let chapter_ids: Vec<i64> = chapters.iter().map(|c| c.id).collect();
            let key = chapter_cache::job_key(
                &self.book.cache_id(chapters[0].id),
                edition,
                &chapter_ids,
                &self.engine,
                self.cuda,
            );
            if let (Some(run), Some(clips), Some(ch_cache)) = (&run_guard, &cache, &chapter_cache) {
                clips.begin_run(run.id(), &key)?;
                ch_cache.begin_run(run.id(), &key)?;
            }
            Some(key)
        } else {
            None
        };
        let mut mp3 =
            repeat_mp3::Inputs::new(self, ctx, config, batch.is_some(), job_key.as_deref());
        let voice_catalog = use_chapter_cache
            .then(|| chapter_cache::VoiceCatalog::load(&ctx.workspace, &self.engine));
        let model_stamp = if use_chapter_cache {
            chapter_cache::model_stamp(&self.engine, self.cuda)
        } else {
            String::new()
        };
        let default_speed = (config.speed - 1.0).abs() < 1e-4;
        let mut audio_chapters = vec![];
        let mut recording = None;
        type ChapterCues = (u64, Vec<(i64, u64, u64)>);
        let mut single_chapter_cues: Option<ChapterCues> = None;
        for (index, chapter) in chapters.iter().enumerate() {
            if let Some((_, text)) = &mut text {
                text.checkpoint(ctx)?;
            } else {
                ctx.control.checkpoint()?;
            }
            let chapter_no = if self.scope == 0 { self.chapter } else { index };
            ctx.control
                .chapter_number
                .store(chapter_no, Ordering::Release);
            let preserved = ctx
                .control
                .preserved_voices
                .get()
                .and_then(|v| v.get(&chapter_no));
            let (number, total) = if queued {
                (chapter_no + 1, self.book.chapters.len())
            } else {
                (index + 1, chapters.len())
            };
            if queued {
                ctx.activity(AudioPhase::Chapter(number, total));
            }
            let progress = |part: f32| (index as f32 + part) / chapters.len() as f32 * 0.9;
            report(
                progress(0.),
                format!(
                    "{} {}/{}  ·  {}",
                    ctx.local("Chương", "Chapter"),
                    number,
                    total,
                    chapter.title
                ),
            );
            if let Some((file, text)) = &mut text {
                text.write_next(index, file, ctx)?;
                continue;
            }
            let code = chapter
                .source_language
                .split(['-', '_'])
                .next()
                .unwrap_or("");
            let original = edition == "original" || code == edition;
            let language = if original { code } else { edition };
            let (rows, pending) = self.book.read_parts(chapter.id, edition)?;
            let mut clips = Vec::new();
            if let Some(cache) = &cache {
                drop(pending);
                if batch.is_none()
                    && self.format == 0
                    && chapters.len() == 1
                    && !self.preview
                    && default_speed
                {
                    recording = Some(super::renders::key(
                        &self.book.cache_id(chapter.id),
                        edition,
                        &rows,
                    ));
                }
                let mut script = String::new();
                let mut ends = Vec::with_capacity(rows.len());
                for (i, row) in rows.iter().enumerate() {
                    if !self.preview || self.markup || self.preview_row.is_none_or(|n| n == i) {
                        script.push_str(text_for(row, original, ctx)?);
                    }
                    ends.push(script.len());
                }
                let pauses = match config.paragraph_pause_ms {
                    Some(ms) => super::narration::Pauses::Paragraph(ms),
                    None => super::narration::Pauses::Minimum(self.pause_ms),
                };
                let parts = super::narration::parts(&script, &ends, &rows, self.markup, pauses)?;
                if self.preview {
                    for phrase in parts {
                        let i = phrase.row;
                        if self.preview_row.is_some_and(|selected| selected != i) {
                            continue;
                        }
                        let row = &rows[i];
                        let voice = passage_voice(
                            ctx,
                            &self.roles,
                            row.voice_role().trim(),
                            phrase.voice,
                            &self.voice,
                        )?;
                        ctx.control.checkpoint()?;
                        let clip = synth.synthesize_part(
                            language,
                            voice,
                            row.segment_type == "dialogue",
                            &row.emotion,
                            phrase.emotion,
                            phrase.text,
                            cache,
                            None,
                            false,
                            &ctx.control.cancel,
                        )?;
                        listen(&clip, ctx)?;
                        return Ok(Outcome::Preview);
                    }
                    anyhow::bail!("No readable sample in this passage");
                }
                ensure!(
                    !parts.is_empty(),
                    "{}",
                    ctx.local("Chương trống.", "Empty chapter.")
                );
                let ch_cache = chapter_cache.as_ref().unwrap();
                let run_id = run_guard.as_ref().unwrap().id();
                let catalog = voice_catalog.as_ref().unwrap();
                let last_part = parts.len() - 1;
                let part_plans: Vec<(_, &Row, &str, bool, String, u32)> = parts
                    .iter()
                    .enumerate()
                    .map(|(pi, phrase)| {
                        let row = &rows[phrase.row];
                        let voice = passage_voice(
                            ctx,
                            &self.roles,
                            row.voice_role().trim(),
                            phrase.voice,
                            preserved.unwrap_or(&self.voice),
                        )?;
                        let dialogue = row.segment_type == "dialogue";
                        let fp = catalog.fingerprint(
                            voice,
                            language,
                            dialogue,
                            &row.emotion,
                            phrase.emotion,
                        );
                        let gap_ms = if pi == last_part { 0 } else { phrase.gap };
                        Ok((phrase, row, voice, dialogue, fp, gap_ms))
                    })
                    .collect::<Result<_>>()?;
                let key_parts: Vec<chapter_cache::KeyPart<'_>> = part_plans
                    .iter()
                    .map(
                        |(phrase, row, voice, dialogue, fp, gap_ms)| chapter_cache::KeyPart {
                            row_id: super::renders::row_id(phrase.row, row),
                            text: phrase.text,
                            voice_spec: voice,
                            voice_fingerprint: fp,
                            dialogue: *dialogue,
                            row_emotion: &row.emotion,
                            tag_emotion: phrase.emotion,
                            gap_ms: *gap_ms,
                            silence_ms: phrase.silence,
                        },
                    )
                    .collect();
                let ch_key = chapter_cache::chapter_key(&chapter_cache::ChapterKeySpec {
                    engine: &self.engine,
                    device: synth.device_name(),
                    model_stamp: &model_stamp,
                    language,
                    markup: self.markup,
                    pause_ms: self.pause_ms,
                    parts: &key_parts,
                });
                let forced = config.force_chapter == Some(index);
                let cached = if !forced {
                    ch_cache.get(&ch_key, run_id, &ctx.control.cancel)?
                } else {
                    None
                };
                let reused = cached.is_some();
                let cached = match cached {
                    Some(hit) => hit,
                    None => {
                        ensure!(
                            preserved.is_none(),
                            "{} {} · {}",
                            ctx.local("Chương", "Chapter"),
                            chapter_no + 1,
                            ctx.local(
                                "Thiếu âm thanh đã lưu. Hãy chọn tạo lại toàn bộ.",
                                "Saved audio is missing. Choose to rebuild the whole book."
                            )
                        );
                        let mut row_ids = Vec::with_capacity(part_plans.len());
                        let mut part_clips = Vec::with_capacity(part_plans.len());
                        let mut gaps = Vec::with_capacity(part_plans.len());
                        let mut explicit = Vec::with_capacity(part_plans.len());
                        let mut last_log = None::<std::time::Instant>;
                        for (part, (phrase, row, voice, dialogue, _, _)) in
                            part_plans.iter().enumerate()
                        {
                            let i = phrase.row;
                            ctx.control.checkpoint()?;
                            if queued
                                && (part == last_part
                                    || last_log
                                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(3)))
                            {
                                ctx.activity(AudioPhase::Passage(
                                    number,
                                    total,
                                    part + 1,
                                    part_plans.len(),
                                ));
                                last_log = Some(std::time::Instant::now());
                            }
                            report(
                                progress(part as f32 / part_plans.len() as f32),
                                format!(
                                    "{} {}/{}   ·   {} {}/{}",
                                    ctx.local("Chương", "Chapter"),
                                    number,
                                    total,
                                    ctx.local("Đoạn", "Passage"),
                                    part + 1,
                                    part_plans.len()
                                ),
                            );
                            let clip = synth.synthesize_part(
                                language,
                                voice,
                                *dialogue,
                                &row.emotion,
                                phrase.emotion,
                                phrase.text,
                                cache,
                                Some(run_id),
                                forced,
                                &ctx.control.cancel,
                            )?;
                            row_ids.push(super::renders::row_id(i, row));
                            part_clips.push(clip);
                            gaps.push(phrase.gap);
                            explicit.push(phrase.silence);
                        }
                        gaps.pop();
                        let ch_stage = ch_cache.stage_dir()?;
                        let ch_flac = ch_stage.path().join("chapter.flac");
                        let ch_options = reader_export::ExportOptions {
                            pauses_ms: vec![gaps],
                            silence_ms: vec![explicit],
                            ..Default::default()
                        };
                        let ch_index = reader_export::export_audio_with_options(
                            &[("chapter".into(), part_clips)],
                            "chapter",
                            None,
                            &ch_flac,
                            &ctx.control.cancel,
                            &ch_options,
                        )?;
                        ch_cache.put(
                            &ch_key,
                            run_id,
                            &ch_flac,
                            &row_ids,
                            &ch_index,
                            &ctx.control.cancel,
                        )?
                    }
                };
                if let Some(inputs) = &mut mp3 {
                    inputs.chapter(&ch_key, &chapter.title, &cached, reused);
                }
                if recording.is_some() {
                    single_chapter_cues = Some((cached.frame_count, cached.cues));
                }
                if queued {
                    ctx.activity(AudioPhase::Saved(number, total, reused));
                }
                clips.push(cached.path);
            } else {
                let id = super::renders::key(&self.book.cache_id(chapter.id), edition, &rows);
                let local = super::renders::load(&ctx.workspace, &id, &ctx.control.cancel)?;
                let mut track = if local.is_some() {
                    local
                } else {
                    pending.verify(|| ctx.control.cancelled())?
                }
                .context(ctx.local("Thiếu MP3 đã xác minh.", "No verified MP3."))?;
                let clip = stage.path().join(format!("{index}.mp3"));
                io::copy(&mut track.file, &mut File::create(&clip)?)?;
                clips.push(clip);
            }
            ensure!(
                !clips.is_empty(),
                "{}",
                ctx.local("Chương trống.", "Empty chapter.")
            );
            audio_chapters.push((chapter.title.clone(), clips));
        }
        ctx.control.checkpoint()?;
        let mut receipt = None;
        let index = if let Some((file, _)) = text {
            file.sync_all()?;
            None
        } else {
            if queued {
                ctx.activity(AudioPhase::Encoding);
            }
            report(
                0.92,
                ctx.local(
                    "Đang ghép và kiểm tra audio…",
                    "Encoding and verifying audio…",
                )
                .into(),
            );
            let cover = if self.cover
                && reader_export::supports_cover(ext)
                && let Some(bytes) = self.book.cover_bytes()?
            {
                let p = stage.path().join(if bytes.starts_with(b"\x89PNG") {
                    "cover.png"
                } else {
                    "cover.jpg"
                });
                fs::write(&p, bytes)?;
                Some(p)
            } else {
                None
            };
            let options = reader_export::ExportOptions {
                stereo: self.stereo,
                speed: config.speed,
                author: self.book.author.clone(),
                bitrate_kbps: (config.bitrate > 0).then_some(config.bitrate),
                ..Default::default()
            };
            let guarded =
                mp3.and_then(|inputs| inputs.guard(&options, cover.as_deref(), &ctx.control));
            if let Some(hit) = guarded.as_ref().and_then(|g| g.reuse(&path, &ctx.control)) {
                receipt = Some(hit);
                None // Whole-book exports never publish a reader recording index.
            } else {
                ctx.control.checkpoint()?;
                let index = reader_export::export_audio_with_options(
                    &audio_chapters,
                    &self.book.title,
                    cover.as_deref(),
                    &path,
                    &ctx.control.cancel,
                    &options,
                )?;
                receipt = guarded.map(|g| g.receipt(&index));
                Some(index)
            }
        };
        ctx.control.checkpoint()?;
        // Both files are on the same filesystem. Never replace an output that
        // appeared while a long job was running.
        fs::hard_link(&path, &self.destination)?;
        if self.format == 0 {
            repeat_mp3::published(&self.destination, receipt);
        }
        if let (Some(cache), Some(ch_cache), Some(run), Some(job)) =
            (&cache, &chapter_cache, &run_guard, &job_key)
        {
            let _ = ch_cache.finish_run(run.id(), job);
            let _ = cache.finish_run_and_cleanup(run.id(), job);
            if let Ok(settings) = crate::preferences::load(&ctx.workspace) {
                let (days, gb) = settings
                    .map(|s| (s.storage.cache_retention_days, s.storage.cache_limit_gb))
                    .unwrap_or((
                        chapter_cache::DEFAULT_RETENTION_DAYS,
                        chapter_cache::DEFAULT_LIMIT_GB,
                    ));
                let _ = chapter_cache::clean_cache(&ctx.workspace, days, gb, false);
            }
        }
        if let (Some(key), Some(mut index), Some((cached_frames, cached_cues))) =
            (recording, index, single_chapter_cues)
            && index.frame_count == cached_frames
            && !cached_cues.is_empty()
        {
            let segments: Vec<i64> = cached_cues.iter().map(|&(span, _, _)| span).collect();
            index.cues = cached_cues
                .iter()
                .enumerate()
                .map(|(si, &(_, start, end))| reader_export::SegmentCue {
                    chapter_index: 0,
                    segment_index: si,
                    start_frame: start,
                    end_frame: end,
                })
                .collect();
            if super::renders::save(&ctx.workspace, &key, &path, &segments, &index).is_err() {
                return Ok(Outcome::Unindexed(self.destination.clone()));
            }
        }
        Ok(Outcome::Exported(self.destination.clone()))
    }
}

#[cfg(test)]
mod narration_tests {
    use super::*;

    fn publish(root: &Path) -> Result<PathBuf> {
        let source = root.join("Light.txt");
        fs::write(&source, "Light the beacon tonight.")?;
        let project = reader_importer::import_book(&source, &root.join("Books"), "en", "vi")?;
        Connection::open(project.join("project.db"))?.execute_batch(
            "INSERT INTO settings VALUES('native_workspace','analysis-v1');
             UPDATE settings SET value='en-GB' WHERE name='volume_source_language:1';",
        )?;
        Ok(project)
    }

    #[test]
    fn reopen_preserves_active_run_cache_identity_and_edition() -> Result<()> {
        let root = tempfile::tempdir()?;
        let project = publish(root.path())?;
        let books = project.parent().unwrap();
        // Same title and novel_id. Only the published project's active run has a translation.
        let sibling = books.join("copy");
        fs::create_dir(&sibling)?;
        fs::copy(project.join("project.db"), sibling.join("project.db"))?;
        let runs = project.join(".project-runs");
        let active = runs.join("run-000002");
        fs::create_dir(&active)?;
        fs::copy(project.join("project.db"), active.join("project.db"))?;
        Connection::open(active.join("project.db"))?.execute_batch(
            "INSERT INTO spans(chapter,start,end,role) VALUES(1,0,5,'narrator');
             INSERT INTO translations(span,language,generated) VALUES(1,'vi','Thắp');",
        )?;
        Connection::open(runs.join("catalog.sqlite3"))?.execute_batch(
            "UPDATE runs SET active=0; INSERT INTO runs(number,active,main) VALUES(2,1,0);",
        )?;
        let expected = reader_storage::library(books)?
            .books
            .into_iter()
            .find(|b| b.belongs_to(&project))
            .unwrap();
        let path = books.join(".").join(project.file_name().unwrap());
        for (language, selected) in [("vi", "vi"), ("en", "original")] {
            let (book, edition) = Narration::reopen(&path, language)?;
            assert_eq!(book, expected);
            assert_eq!(book.run, 2);
            assert_eq!(book.cache_id(1), expected.cache_id(1));
            assert_eq!(book.languages[edition], selected);
        }
        let err = Narration::reopen(&project, "fr").unwrap_err();
        assert_eq!(err.to_string(), "The requested edition is unavailable");
        Ok(())
    }

    #[test]
    fn reopen_rejects_missing_malformed_and_ambiguous_projects() -> Result<()> {
        let root = tempfile::tempdir()?;
        let project = publish(root.path())?;
        let books = project.parent().unwrap();
        let bad = books.join("bad");
        fs::create_dir(&bad)?;
        fs::write(bad.join("project.db"), b"invalid")?;
        let other = publish(root.path())?;
        Connection::open(project.join(".project-runs/catalog.sqlite3"))?.execute_batch(
            "DROP INDEX active_project_run; INSERT INTO runs(number,active,main) VALUES(2,1,0);",
        )?;
        Narration::reopen(&other, "en")?;
        for path in [books.join("missing"), bad, project] {
            let err = Narration::reopen(&path, "en").unwrap_err();
            assert_eq!(err.to_string(), "Cannot reopen new book");
        }
        let err = Narration::reopen(Path::new(""), "en").unwrap_err();
        assert_eq!(err.to_string(), "Missing library");
        Ok(())
    }

    #[test]
    fn reopen_keeps_legacy_demo_read_only() -> Result<()> {
        let root = tempfile::tempdir()?;
        let project = publish(root.path())?;
        let legacy = project.with_file_name("lighthouse");
        fs::create_dir(&legacy)?;
        let path = legacy.join("project.db");
        fs::copy(project.join("project.db"), &path)?;
        Connection::open(&path)?.execute_batch(
            "DELETE FROM settings WHERE name='native_workspace';
             INSERT INTO settings VALUES('native_demo','lighthouse-v1');
             PRAGMA user_version=11;",
        )?;
        let before = fs::read(&path)?;
        let (book, edition) = Narration::reopen(&legacy, "en")?;
        assert_eq!(book.languages[edition], "original");
        assert!(book.native_id(root.path()).is_none());
        assert!(!book.can_direct(root.path()));
        assert_eq!(fs::read(&path)?, before);
        Ok(())
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn reopen_rejects_linked_projects() -> Result<()> {
        let root = tempfile::tempdir()?;
        let project = publish(root.path())?;
        let link = project.with_file_name("alias");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&project, &link)?;
        #[cfg(windows)]
        if let Err(err) = std::os::windows::fs::symlink_dir(&project, &link) {
            if err.raw_os_error() == Some(1314) {
                return Ok(()); // Symlink privilege unavailable.
            }
            return Err(err.into());
        }
        assert!(Narration::reopen(&link, "en").is_err());
        Ok(())
    }

    #[test]
    fn cancelled_narration_stops_before_rendering() -> Result<()> {
        let root = tempfile::tempdir()?;
        let project = publish(root.path())?;
        let ctx = ContextJob {
            control: Arc::default(),
            tx: None,
            language: "en",
            workspace: root.path().to_owned(),
        };
        ctx.control.cancel.store(true, Ordering::Release);
        let narration = Narration {
            engine: String::new(),
            cuda: false,
            destination: root.path().join("cancelled.m4b"),
        };
        let err = narration.finish(&ctx, &project, "en").unwrap_err();
        assert_eq!(err.to_string(), "Cancelled");
        assert!(!narration.destination.try_exists()?);
        Ok(())
    }
}

#[cfg(test)]
mod runtime_tests {
    use super::runtime;
    use std::path::Path;

    #[test]
    fn runtime_root_resolves_native_worker() {
        let root = runtime().expect("dev speech runtime root");
        assert!(root.is_absolute());
        let worker = reader_speech::discover_worker_script_in(&root).unwrap();
        assert!(worker.is_absolute());
        assert!(worker.is_file());
        if std::env::var_os("STORY_AUDIOBOOK_ROOT").is_none_or(|v| v.is_empty()) {
            assert!(
                worker.ends_with(Path::new("worker/tts_worker.py")),
                "Expected Native worker in dev runtime, got {}",
                worker.display()
            );
        }
    }
}

#[cfg(test)]
mod part_voice_tests {
    use super::*;

    #[test]
    fn automatic_voice_reuses_only_the_last_exact_language() -> Result<()> {
        let mut cache = PartVoiceCache::default();
        for (language, revision) in [("en", "1"), ("en-GB", "2"), ("en-gb", "3"), ("en", "4")] {
            let expected = (format!("voice-{language}"), revision.to_owned());
            let selected = cache.resolve(language, "", false, None, || Ok(expected.clone()))?;
            assert_eq!(selected, expected);
            let hit = cache.resolve(language, "", false, None, || panic!("repeated lookup"))?;
            assert_eq!(hit, expected);
        }
        Ok(())
    }

    #[test]
    fn other_selections_bypass_and_invalidate_the_automatic_voice() -> Result<()> {
        for (voice, dialogue, tag) in [
            ("explicit", false, None),
            (" ", false, None),
            ("", true, None),
            ("", false, Some("happy")),
        ] {
            let mut cache = PartVoiceCache::default();
            cache.resolve("vi", "", false, None, || Ok(("base".into(), "1".into())))?;
            let selected = cache.resolve("vi", voice, dialogue, tag, || {
                Ok(("other".into(), "2".into()))
            })?;
            assert_eq!(selected.0, "other");
            let next = cache.resolve("vi", "", false, None, || Ok(("base".into(), "3".into())))?;
            assert_eq!(next.1, "3");
        }
        Ok(())
    }

    #[test]
    fn failed_lookup_can_refresh_the_catalog_and_is_retried() -> Result<()> {
        for (language, voice) in [("vi", "missing"), ("fr", "")] {
            let mut cache = PartVoiceCache::default();
            cache.resolve("vi", "", false, None, || Ok(("base".into(), "1".into())))?;
            for message in ["missing", "still missing"] {
                let err = cache
                    .resolve(language, voice, false, None, || anyhow::bail!(message))
                    .unwrap_err();
                assert_eq!(err.to_string(), message);
            }
            let next = cache.resolve("vi", "", false, None, || Ok(("base".into(), "2".into())))?;
            assert_eq!(next.1, "2");
        }
        Ok(())
    }
}
