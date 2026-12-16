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
    pub waiting: AtomicBool,
}
impl Control {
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
    pub language: &'static str,
    pub workspace: PathBuf,
}
impl ContextJob {
    pub(super) fn progress(&self, fraction: f32, text: String) {
        if let Some(tx) = &self.tx {
            tx.send(Event::Progress(fraction, text));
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

pub(super) fn write_silence_wav(path: &Path, ms: u32) -> Result<()> {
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

fn listen_sequence(items: &[(PathBuf, u32)], control: &Control, stage: &Path) -> Result<()> {
    let mut stream = rodio::OutputStreamBuilder::open_default_stream()?;
    stream.log_on_drop(false);
    let sink = rodio::Sink::connect_new(stream.mixer());
    #[cfg(test)]
    sink.set_volume(0.);
    for (i, (path, pause_ms)) in items.iter().enumerate() {
        control.checkpoint()?;
        sink.append(rodio::Decoder::try_from(File::open(path)?)?);
        if *pause_ms > 0 {
            let gap = stage.join(format!("gap-{i}.wav"));
            write_silence_wav(&gap, *pause_ms)?;
            sink.append(rodio::Decoder::try_from(File::open(&gap)?)?);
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
        } else if tag_emotion.is_some() && mood != "neutral" {
            anyhow::bail!("Missing OmniVoice {mood} sample for {base}");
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
        let parts =
            super::narration::parts_for_rows(&script, &ends, &view, self.markup, self.pause_ms)?;
        let segments: Vec<PreviewSegment> = parts
            .into_iter()
            .filter(|phrase| phrase.row == target_idx)
            .map(|phrase| {
                let voice = phrase
                    .voice
                    .unwrap_or_else(|| {
                        self.roles
                            .get(target_voice_role.trim())
                            .map_or(self.voice.as_str(), String::as_str)
                    })
                    .to_owned();
                PreviewSegment {
                    text: phrase.text.to_owned(),
                    voice,
                    dialogue,
                    row_emotion: row_emotion.to_owned(),
                    tag_emotion: phrase.emotion,
                    gap_ms: phrase.gap,
                    silence_ms: phrase.silence,
                }
            })
            .collect();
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
        let stage = tempfile::tempdir_in(&ctx.workspace)?;
        let cache = Clips::open(&ctx.workspace)?;
        let _lease = (self.engine == OMNI_LOCAL)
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
                    "v1",
                    synth.device().as_str(),
                    &self.engine,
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
        listen_sequence(&playlist, &ctx.control, stage.path())?;
        Ok(Outcome::Preview)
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
        if audio && !self.reuse {
            check_locked_cast(
                ctx,
                &self.book,
                self.edition,
                &self.engine,
                &self.voice,
                &self.roles,
                true,
            )?;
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
                format!(
                    "{} {}/{}  ·  {}",
                    ctx.local("Chương", "Chapter"),
                    index + 1,
                    chapters.len(),
                    chapter.title
                ),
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
                            "{} {}/{}   ·   {} {}/{}",
                            ctx.local("Chương", "Chapter"),
                            index + 1,
                            chapters.len(),
                            ctx.local("Đoạn", "Passage"),
                            i + 1,
                            rows.len()
                        ),
                    );
                    let selected = resolve_voice_for_part(
                        worker,
                        voice,
                        language,
                        row.segment_type == "dialogue",
                        &row.emotion,
                        phrase.emotion,
                        &ctx.control.cancel,
                    )?;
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
