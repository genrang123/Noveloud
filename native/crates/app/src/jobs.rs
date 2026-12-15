//! All exports are new files. Database writes for local rendering stay in the
//! native cache, including when a read-only library supplies the source.
use super::{Book, Dispatcher, Event, Row};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

#[derive(Default)]
pub struct Control {
    pub cancel: AtomicBool,
    pub pause: AtomicBool,
}
impl Control {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
    pub(super) fn checkpoint(&self) -> Result<()> {
        while self.pause.load(Ordering::Acquire) && !self.cancelled() {
            thread::sleep(Duration::from_millis(40));
        }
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
    Direction(Arc<reader_storage::editing::Direction>),
    Directed,
    Filled(usize),
    Merged,
    Directory(Arc<reader_storage::editing::Directory>, usize, bool),
    SelectedFiles(Vec<PathBuf>),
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
    Adoption(Box<reader_recovery::Adoption>),
    Migrated(PathBuf, usize),
    Voices(Vec<String>),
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
    Continuation(Box<super::analysis::Continuation>),
    Prepared(super::analysis::Prepared),
}

// Never search an arbitrary working directory (for example, a book folder) for executable code.
pub fn runtime() -> Result<PathBuf> {
    reader_speech::discover_workspace_root().context("Local speech runtime missing")
}
pub const OMNI_LOCAL: &str = "OmniVoice · Native";
pub(super) fn worker(
    engine: &str,
    cuda: bool,
    cancel: &AtomicBool,
    workspace: &Path,
) -> Result<reader_speech::TtsWorker> {
    let isolated = engine == OMNI_LOCAL;
    let engine = if isolated { "omnivoice" } else { engine };
    let mut config = super::model_install::config(engine, cuda)?;
    if isolated {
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
pub fn list_voices(engine: &str, language: &str, cuda: bool, ctx: &ContextJob) -> Result<Outcome> {
    let _lease = (engine == OMNI_LOCAL)
        .then(|| super::voices::lease(&ctx.workspace, false))
        .transpose()?;
    let worker = worker(engine, cuda, &ctx.control.cancel, &ctx.workspace)?;
    let voices = worker
        .voices_for_language(language)
        .into_iter()
        .map(|v| v.id.clone())
        .collect();
    Ok(Outcome::Voices(voices))
}
pub struct ContextJob {
    pub control: Arc<Control>,
    pub tx: Option<Dispatcher>,
    pub en: bool,
    pub workspace: PathBuf,
}
impl ContextJob {
    pub(super) fn progress(&self, fraction: f32, text: String) {
        if let Some(tx) = &self.tx {
            tx.send(Event::Progress(fraction, text));
        }
    }
    fn local<'a>(&self, vi: &'a str, en: &'a str) -> &'a str {
        if self.en { en } else { vi }
    }
}

/// Optional last step of a confirmed AI import. It always opens the newly published project.
pub struct Narration {
    pub engine: String,
    pub cuda: bool,
    pub destination: PathBuf,
}
impl Narration {
    pub fn finish(&self, ctx: &ContextJob, project: &Path, language: &str) -> Result<()> {
        let book = reader_storage::library(project.parent().context("Missing library")?)?
            .books
            .into_iter()
            .find(|b| b.belongs_to(project))
            .context("Cannot reopen new book")?;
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
        db.execute_batch("PRAGMA synchronous=FULL; CREATE TABLE IF NOT EXISTS clips(key TEXT PRIMARY KEY, digest TEXT NOT NULL, created TEXT DEFAULT CURRENT_TIMESTAMP);")?;
        Ok(Self { dir, db })
    }
    fn render(&self, spec: &[&str], make: impl FnOnce(&Path) -> Result<()>) -> Result<PathBuf> {
        let key = format!("{:x}", Sha256::digest(serde_json::to_vec(spec)?));
        let receipt: Option<String> = self
            .db
            .query_row("SELECT digest FROM clips WHERE key=?", [&key], |r| r.get(0))
            .optional()?;
        if let Some(hash) = receipt
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            let path = self.dir.join(format!("{hash}.wav"));
            if digest(&path).is_ok_and(|d| d == hash) && reader_speech::validate_wav(&path).is_ok()
            {
                return Ok(path);
            }
        }
        let stage = tempfile::tempdir_in(&self.dir)?;
        let tmp = stage.path().join("clip.wav");
        make(&tmp)?;
        reader_speech::validate_wav(&tmp)?;
        let hash = digest(&tmp)?;
        let path = self.dir.join(format!("{hash}.wav"));
        if !digest(&path).is_ok_and(|d| d == hash) {
            fs::rename(&tmp, &path)?;
        }
        self.db.execute(
            "INSERT OR REPLACE INTO clips(key,digest) VALUES (?,?)",
            params![key, hash],
        )?;
        Ok(path)
    }
}

fn listen(path: &Path, control: &Control) -> Result<()> {
    let mut stream = rodio::OutputStreamBuilder::open_default_stream()?;
    stream.log_on_drop(false);
    let sink = rodio::Sink::connect_new(stream.mixer());
    #[cfg(test)]
    sink.set_volume(0.);
    sink.append(rodio::Decoder::try_from(File::open(path)?)?);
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
        self.render(ctx, None)
    }
    pub(super) fn run_unindexed(
        &self,
        ctx: &ContextJob,
        position: (usize, usize),
    ) -> Result<Outcome> {
        self.render(ctx, Some(position))
    }
    fn render(&self, ctx: &ContextJob, batch: Option<(usize, usize)>) -> Result<Outcome> {
        let report = |fraction: f32, message: String| {
            if let Some((i, total)) = batch {
                ctx.progress(
                    (i as f32 + 0.2 + 0.8 * fraction) / total as f32,
                    format!("{} / {total} · {} · {message}", i + 1, self.book.title),
                );
            } else {
                ctx.progress(fraction, message);
            }
        };
        ctx.control.checkpoint()?;
        ensure!(
            if self.preview {
                self.scope == 0 && self.format == 0 && !self.reuse
            } else {
                self.preview_row.is_none()
            },
            "Invalid passage preview scope"
        );
        let chapters = self.chapters()?;
        let edition = self
            .book
            .languages
            .get(self.edition)
            .context("Unknown edition")?;
        let ext = extension(self.format)?;
        let audio = ext != "txt";
        if audio
            && !self.reuse
            && self.book.migrated()
            && let Some(saved) =
                super::local::optional_cast(&ctx.workspace, &self.book, self.edition, &self.engine)?
            && saved.locked
        {
            ensure!(
                saved.voice == self.voice && roles(&saved.speakers)? == self.roles,
                "{}",
                ctx.local(
                    "Hãy nạp phân vai đã khóa trước khi tạo audio.",
                    "Load the locked cast before synthesizing audio."
                )
            );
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
            Some(File::create(&path)?)
        } else {
            None
        };
        let cache = if audio && !self.reuse {
            Some(Clips::open(&ctx.workspace)?)
        } else {
            None
        };
        let _lease = (cache.is_some() && self.engine == OMNI_LOCAL)
            .then(|| super::voices::lease(&ctx.workspace, false))
            .transpose()?;
        let mut synth = if cache.is_some() {
            Some(worker(
                &self.engine,
                self.cuda,
                &ctx.control.cancel,
                &ctx.workspace,
            )?)
        } else {
            None
        };
        let mut audio_chapters = vec![];
        let mut pauses = Vec::new();
        let mut silence = Vec::new();
        let mut recording = None;
        let mut segments = vec![];
        for (index, chapter) in chapters.iter().enumerate() {
            ctx.control.checkpoint()?;
            let progress = |part: f32| (index as f32 + part) / chapters.len() as f32 * 0.9;
            report(
                progress(0.),
                format!("{} / {}  ·  {}", index + 1, chapters.len(), chapter.title),
            );
            let code = chapter
                .source_language
                .split(['-', '_'])
                .next()
                .unwrap_or("");
            let original = edition == "original" || code == edition;
            let language = if original { code } else { edition };
            let (rows, pending) = self.book.read_parts(chapter.id, edition)?;
            if let Some(file) = &mut text {
                ensure!(
                    self.format != 3 || !original,
                    "{}",
                    ctx.local(
                        "Chọn một bản dịch trước khi xuất song ngữ.",
                        "Choose a translated edition for bilingual export."
                    )
                );
                writeln!(file, "{}\n", chapter.title)?;
                for row in rows {
                    ctx.control.checkpoint()?;
                    let value = text_for(&row, original, ctx)?;
                    if self.format == 3 && !row.source.trim().is_empty() {
                        writeln!(file, "{}\n{}\n", row.source.trim(), value.trim())?;
                    } else {
                        write!(file, "{value}")?;
                    }
                }
                writeln!(file, "\n")?;
                continue;
            }
            let mut clips = Vec::new();
            let mut gaps = Vec::new();
            if let (Some(cache), Some(worker)) = (&cache, &mut synth) {
                drop(pending);
                if batch.is_none() && self.format == 0 && chapters.len() == 1 {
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
                let mut explicit = Vec::new();
                let parts =
                    super::narration::parts(&script, &ends, &rows, self.markup, self.pause_ms)?;
                for phrase in parts {
                    let i = phrase.row;
                    if self.preview && self.preview_row.is_some_and(|selected| selected != i) {
                        continue;
                    }
                    let row = &rows[i];
                    let voice = phrase.voice.unwrap_or_else(|| {
                        self.roles
                            .get(row.voice_role().trim())
                            .unwrap_or(&self.voice)
                    });
                    let part = phrase.text;
                    ctx.control.checkpoint()?;
                    report(
                        progress(i as f32 / rows.len() as f32),
                        format!(
                            "{} / {}   ·   {} {}/{}",
                            index + 1,
                            chapters.len(),
                            ctx.local("Đoạn", "Passage"),
                            i + 1,
                            rows.len()
                        ),
                    );
                    let mut selected =
                        worker.resolve_voice(voice, language, &ctx.control.cancel)?;
                    if worker.engine() == reader_speech::Engine::OmniVoice
                        && (phrase.emotion.is_some() || row.segment_type == "dialogue")
                    {
                        let mood = phrase.emotion.unwrap_or(&row.emotion);
                        let base = if selected.base_voice_id.is_empty() {
                            &selected.id
                        } else {
                            &selected.base_voice_id
                        };
                        let variant = |emotion: &str| {
                            worker.voices().iter().find(|v| {
                                v.base_voice_id == *base
                                    && v.emotion == emotion
                                    && v.supports_language(language)
                            })
                        };
                        if let Some(voice) = variant(mood) {
                            selected = voice.clone();
                        } else if phrase.emotion.is_some() && mood != "neutral" {
                            anyhow::bail!("Missing OmniVoice {mood} sample for {base}");
                        } else if let Some(neutral) = variant("neutral") {
                            selected = neutral.clone();
                        }
                    }
                    let clip = cache.render(
                        &[
                            "v1",
                            worker.device().as_str(),
                            &self.engine,
                            language,
                            &selected.id,
                            &selected.audio_revision,
                            part,
                        ],
                        |path| {
                            worker.synthesize(
                                language,
                                &selected.id,
                                part,
                                path,
                                &ctx.control.cancel,
                            )?;
                            Ok(())
                        },
                    )?;
                    if self.preview {
                        listen(&clip, &ctx.control)?;
                        return Ok(Outcome::Preview);
                    }
                    segments.push(super::renders::row_id(i, row));
                    clips.push(clip);
                    gaps.push(phrase.gap);
                    explicit.push(phrase.silence);
                }
                gaps.pop();
                pauses.push(gaps);
                silence.push(explicit);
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
            ensure!(!self.preview, "No readable sample in this passage");
            ensure!(
                !clips.is_empty(),
                "{}",
                ctx.local("Chương trống.", "Empty chapter.")
            );
            audio_chapters.push((chapter.title.clone(), clips));
        }
        ctx.control.checkpoint()?;
        let index = if let Some(file) = text {
            file.sync_all()?;
            None
        } else {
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
                pauses_ms: pauses,
                stereo: self.stereo,
                silence_ms: silence,
                ..Default::default()
            };
            Some(reader_export::export_audio_with_options(
                &audio_chapters,
                &self.book.title,
                cover.as_deref(),
                &path,
                &ctx.control.cancel,
                &options,
            )?)
        };
        ctx.control.checkpoint()?;
        // Both files are on the same filesystem. Never replace an output that
        // appeared while a long job was running.
        fs::hard_link(&path, &self.destination)?;
        if let (Some(key), Some(index)) = (recording, index)
            && super::renders::save(&ctx.workspace, &key, &path, &segments, &index).is_err()
        {
            return Ok(Outcome::Unindexed(self.destination.clone()));
        }
        Ok(Outcome::Exported(self.destination.clone()))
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
