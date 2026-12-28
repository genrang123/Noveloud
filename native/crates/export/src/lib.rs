//! FFmpeg-backed, cancellable audiobook exports. See the crate README for integration and limits.
//! All cue positions are half-open PCM frame ranges at [`SAMPLE_RATE`], never milliseconds.
#![doc = include_str!("../README.md")]

mod pcm;
mod process;

#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use process::{checkpoint, run};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{LazyLock, atomic::AtomicBool},
    time::Duration,
};

/// Shared normalized PCM timeline: mono signed 16-bit little endian at 24 kHz.
pub const SAMPLE_RATE: u32 = 24_000;

const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(86_400);
const FFMPEG_PIN_JSON: &str = include_str!("../../../packaging/ffmpeg-pin.json");

#[derive(Deserialize)]
struct PinnedToolSpec {
    #[serde(rename = "payloadPath")]
    payload_path: String,
    size: u64,
    sha256: String,
}

#[derive(Deserialize)]
struct PinnedBinaries {
    ffmpeg: PinnedToolSpec,
    ffprobe: PinnedToolSpec,
}

#[derive(Deserialize)]
struct PinnedAudioTools {
    binaries: PinnedBinaries,
}

static PINNED_TOOLS: LazyLock<PinnedAudioTools> = LazyLock::new(|| {
    let pin: PinnedAudioTools =
        serde_json::from_str(FFMPEG_PIN_JSON).expect("valid packaging/ffmpeg-pin.json");
    assert_eq!(pin.binaries.ffmpeg.payload_path, "ffmpeg/ffmpeg.exe");
    assert_eq!(pin.binaries.ffprobe.payload_path, "ffmpeg/ffprobe.exe");
    assert_eq!(pin.binaries.ffmpeg.sha256.len(), 64);
    assert_eq!(pin.binaries.ffprobe.sha256.len(), 64);
    pin
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolKind {
    Ffmpeg,
    Ffprobe,
}

impl ToolKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::Ffprobe => "ffprobe",
        }
    }

    const fn exe_name(self) -> &'static str {
        #[cfg(windows)]
        {
            match self {
                Self::Ffmpeg => "ffmpeg.exe",
                Self::Ffprobe => "ffprobe.exe",
            }
        }
        #[cfg(not(windows))]
        {
            self.label()
        }
    }

    fn pinned_spec(self) -> &'static PinnedToolSpec {
        match self {
            Self::Ffmpeg => &PINNED_TOOLS.binaries.ffmpeg,
            Self::Ffprobe => &PINNED_TOOLS.binaries.ffprobe,
        }
    }
}

const fn is_release_bundled_only() -> bool {
    cfg!(all(windows, not(debug_assertions), not(test)))
        && option_env!("NOVELOUD_DEV_DATA").is_none()
}

fn clean_absolute(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str()
            && let Some(stripped) = s.strip_prefix(r"\\?\")
            && !stripped.starts_with(r"UNC\")
        {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}

fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn same_path(a: &Path, b: &Path) -> bool {
    let a = clean_absolute(a);
    let b = clean_absolute(b);
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .replace('/', "\\")
            .eq_ignore_ascii_case(&b.to_string_lossy().replace('/', "\\"))
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn current_app_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let parent = exe.parent()?;
    Some(clean_absolute(parent))
}

fn bundled_dir(app_dir: &Path) -> PathBuf {
    clean_absolute(app_dir).join("ffmpeg")
}

fn bundled_tool_path(app_dir: &Path, kind: ToolKind) -> PathBuf {
    bundled_dir(app_dir).join(kind.exe_name())
}

fn resolve_in_path(kind: ToolKind, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let raw = path_env?;
    for dir in std::env::split_paths(raw) {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(kind.exe_name());
        if fs::metadata(&candidate).is_ok_and(|m| m.is_file()) {
            let resolved = fs::canonicalize(&candidate)
                .map(|p| clean_absolute(&p))
                .unwrap_or_else(|_| clean_absolute(&candidate));
            return Some(resolved);
        }
    }
    None
}

fn resolve_tools(
    app_dir: Option<&Path>,
    release_strict: bool,
    path_env: Option<&OsStr>,
) -> AudioTools {
    let bundled_present = app_dir.is_some_and(|dir| {
        fs::symlink_metadata(bundled_dir(dir)).is_ok()
            || fs::symlink_metadata(bundled_tool_path(dir, ToolKind::Ffmpeg)).is_ok()
            || fs::symlink_metadata(bundled_tool_path(dir, ToolKind::Ffprobe)).is_ok()
    });
    if release_strict || bundled_present {
        let (ffmpeg, ffprobe) = match app_dir {
            Some(dir) => (
                bundled_tool_path(dir, ToolKind::Ffmpeg),
                bundled_tool_path(dir, ToolKind::Ffprobe),
            ),
            None => (PathBuf::new(), PathBuf::new()),
        };
        return AudioTools {
            ffmpeg,
            ffprobe,
            command_timeout: DEFAULT_COMMAND_TIMEOUT,
        };
    }

    let fallback = |kind: ToolKind| {
        resolve_in_path(kind, path_env).unwrap_or_else(|| match app_dir {
            Some(dir) => bundled_tool_path(dir, kind),
            None => {
                #[cfg(windows)]
                {
                    PathBuf::new()
                }
                #[cfg(not(windows))]
                {
                    PathBuf::from(kind.label())
                }
            }
        })
    };
    AudioTools {
        ffmpeg: fallback(ToolKind::Ffmpeg),
        ffprobe: fallback(ToolKind::Ffprobe),
        command_timeout: DEFAULT_COMMAND_TIMEOUT,
    }
}

fn verify_bundled_binary(
    app_dir: &Path,
    tool_path: &Path,
    kind: ToolKind,
    expected_size: u64,
    expected_sha256: &str,
) -> Result<File> {
    let dir = bundled_dir(app_dir);
    let expected_path = bundled_tool_path(app_dir, kind);
    ensure!(
        app_dir.is_absolute()
            && tool_path.is_absolute()
            && tool_path.file_name() == Some(OsStr::new(kind.exe_name()))
            && tool_path.parent().is_some_and(|p| same_path(p, &dir))
            && same_path(tool_path, &expected_path),
        "bundled {} path must match application ffmpeg directory without traversal: {}",
        kind.label(),
        tool_path.display()
    );
    let app_meta = fs::symlink_metadata(app_dir).with_context(|| {
        format!(
            "inspect application directory for bundled {}: {}",
            kind.label(),
            app_dir.display()
        )
    })?;
    ensure!(
        app_meta.is_dir() && !is_reparse_or_symlink(&app_meta),
        "application directory uses a symbolic link or reparse point: {}",
        app_dir.display()
    );
    let dir_meta = fs::symlink_metadata(&dir).with_context(|| {
        format!(
            "bundled {} directory missing: {}",
            kind.label(),
            dir.display()
        )
    })?;
    ensure!(
        dir_meta.is_dir() && !is_reparse_or_symlink(&dir_meta),
        "bundled {} directory uses a symbolic link or reparse point: {}",
        kind.label(),
        dir.display()
    );
    let file_meta = fs::symlink_metadata(tool_path).with_context(|| {
        format!(
            "bundled {} missing or inaccessible: {}",
            kind.label(),
            tool_path.display()
        )
    })?;
    ensure!(
        file_meta.is_file() && !is_reparse_or_symlink(&file_meta),
        "bundled {} is not a regular file or uses a reparse point: {}",
        kind.label(),
        tool_path.display()
    );

    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ only: allows execution while blocking concurrent writes/deletes.
        options.share_mode(1);
    }
    let mut file = options
        .open(tool_path)
        .with_context(|| format!("open bundled {}: {}", kind.label(), tool_path.display()))?;
    let actual_size = file.metadata()?.len();
    ensure!(
        actual_size == expected_size,
        "bundled {} size mismatch (untrusted binary): {}",
        kind.label(),
        tool_path.display()
    );
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual_sha256 = format!("{:x}", hasher.finalize());
    ensure!(
        actual_sha256.eq_ignore_ascii_case(expected_sha256),
        "bundled {} SHA-256 mismatch (untrusted binary): {}",
        kind.label(),
        tool_path.display()
    );
    Ok(file)
}

/// Absolute paths to FFmpeg and FFprobe binaries.
/// Release builds resolve and SHA-256-verify pinned bundled executables under `<exe_dir>/ffmpeg/`.
/// Development builds prefer verified bundled binaries when present and otherwise resolve
/// existing tools from absolute `PATH` entries (never searching the current/book directory).
/// Tests may supply explicit absolute overrides directly on the public fields.
#[derive(Clone, Debug)]
pub struct AudioTools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    /// Maximum elapsed time for each external process, including full decoding.
    pub command_timeout: Duration,
}
impl Default for AudioTools {
    fn default() -> Self {
        let app_dir = current_app_dir();
        let path_env = std::env::var_os("PATH");
        resolve_tools(
            app_dir.as_deref(),
            is_release_bundled_only(),
            path_env.as_deref(),
        )
    }
}

#[derive(Clone, Debug)]
pub struct ExportOptions {
    pub tools: AudioTools,
    /// Duplicate the mono narration to left and right, preserving frame timing.
    pub stereo: bool,
    /// Explicit silence after each segment in addition to its natural quiet edges.
    /// Empty, or one value per segment (including the final segment), up to 30s.
    pub silence_ms: Vec<Vec<u32>>,
    /// Empty means no additional pauses. Otherwise one vector per chapter with exactly N-1
    /// targets in milliseconds (0..=1000) for N segments. Existing quiet tails/heads count.
    pub pauses_ms: Vec<Vec<u32>>,
    /// Peak pooling over the complete PCM timeline; 1..=1_048_576 bins (default 1024).
    pub max_waveform_peaks: usize,
    /// Playback speed multiplier applied during PCM normalization (0.5..=3.0, default 1.0).
    pub speed: f32,
    /// Optional lossy bitrate target in kbit/s (32..=320). `None` keeps container defaults.
    pub bitrate_kbps: Option<u32>,
    pub author: Option<String>,
}
impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            tools: AudioTools::default(),
            stereo: false,
            silence_ms: vec![],
            pauses_ms: vec![],
            max_waveform_peaks: 1024,
            speed: 1.0,
            bitrate_kbps: None,
            author: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentCue {
    pub chapter_index: usize,
    pub segment_index: usize,
    pub start_frame: u64,
    pub end_frame: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterCue {
    pub title: String,
    pub start_frame: u64,
    pub end_frame: u64,
}

/// Returned only after a verified output has replaced the destination.
#[derive(Debug)]
pub struct AudioIndex {
    pub sample_rate: u32,
    pub frame_count: u64,
    pub peaks: Vec<u8>,
    pub cues: Vec<SegmentCue>,
    pub chapters: Vec<ChapterCue>,
    /// SHA-256 of the published encoded file, for callers checking cue/index freshness.
    pub sha256: String,
    pub file_size: u64,
}

#[derive(Debug, Clone)]
pub struct MediaChapter {
    pub title: String,
    pub start_seconds: f64,
    pub end_seconds: f64,
}

#[derive(Debug, Clone)]
pub struct MediaInfo {
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub duration_seconds: f64,
    pub title: String,
    pub album: String,
    pub has_cover: bool,
    pub chapters: Vec<MediaChapter>,
}

/// Export ordered WAV/MP3 segments as MP3 (128 kb/s) or M4B (AAC 96 kb/s).
/// Existing output survives validation, encoder, verification and cancellation failures.
/// This is blocking work: callers must run it off the UI thread.
pub fn export_audio(
    chapters: &[(String, Vec<PathBuf>)],
    title: &str,
    cover: Option<&Path>,
    destination: &Path,
    cancel: &AtomicBool,
) -> Result<()> {
    export_audio_with_options(
        chapters,
        title,
        cover,
        destination,
        cancel,
        &ExportOptions::default(),
    )?;
    Ok(())
}

/// Extended export with per-boundary pauses, configurable binaries and the resulting cue/waveform index.
/// No pauses are added between chapters, and existing samples are never trimmed.
pub fn export_audio_with_options(
    chapters: &[(String, Vec<PathBuf>)],
    title: &str,
    cover: Option<&Path>,
    destination: &Path,
    cancel: &AtomicBool,
    options: &ExportOptions,
) -> Result<AudioIndex> {
    checkpoint(cancel)?;
    ensure!(
        !title.trim().is_empty() && !title.contains('\0'),
        "book title is empty or contains NUL"
    );
    ensure!(!chapters.is_empty(), "no chapters to export");
    ensure!(
        (1..=1_048_576).contains(&options.max_waveform_peaks),
        "invalid waveform bin count"
    );
    ensure!(
        !options.tools.command_timeout.is_zero(),
        "process timeout must be positive"
    );
    let _tool_guards = options.tools.verify_both()?;
    let tempo = atempo_filter(options.speed)?;
    ensure!(
        options.bitrate_kbps.is_none_or(|b| (32..=320).contains(&b)),
        "invalid audio bitrate"
    );
    ensure!(
        options.pauses_ms.is_empty() || options.pauses_ms.len() == chapters.len(),
        "pause list must match chapters"
    );
    let extension = destination
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let format = Output::parse(&extension)?;
    ensure!(
        cover.is_none() || format.cover(),
        "Cover unsupported for {extension}"
    );
    ensure!(
        options.silence_ms.is_empty() || options.silence_ms.len() == chapters.len(),
        "Invalid silence list"
    );
    let mut sources = Vec::with_capacity(chapters.len());
    for (chapter_index, (name, segments)) in chapters.iter().enumerate() {
        ensure!(
            !name.trim().is_empty() && !name.contains('\0'),
            "invalid chapter title"
        );
        ensure!(
            !segments.is_empty(),
            "chapter {chapter_index} has no segments"
        );
        if let Some(pauses) = options.pauses_ms.get(chapter_index) {
            ensure!(
                pauses.len() == segments.len() - 1 && pauses.iter().all(|&p| p <= 1000),
                "invalid pauses for chapter {chapter_index}"
            );
        }
        if let Some(gaps) = options.silence_ms.get(chapter_index) {
            ensure!(
                gaps.len() == segments.len() && gaps.iter().all(|&ms| ms <= 30_000),
                "Invalid explicit silence"
            );
        }
        let mut paths = Vec::with_capacity(segments.len());
        for path in segments {
            let resolved = fs::canonicalize(path)
                .with_context(|| format!("resolve audio {}", path.display()))?;
            ensure!(
                resolved.is_file(),
                "audio is not a file: {}",
                path.display()
            );
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            ensure!(
                matches!(ext.as_str(), "wav" | "mp3" | "flac"),
                "segment must be WAV, MP3 or FLAC: {}",
                path.display()
            );
            if let Ok(existing) = fs::canonicalize(destination) {
                ensure!(
                    existing != resolved,
                    "destination would replace an input segment"
                );
            }
            paths.push((resolved, ext));
        }
        sources.push(paths);
    }
    if let Some(cover) = cover
        && let (Ok(existing), Ok(image)) = (fs::canonicalize(destination), fs::canonicalize(cover))
    {
        ensure!(existing != image, "destination would replace the cover");
    }
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let parent = fs::canonicalize(parent)?;
    let destination = parent.join(
        destination
            .file_name()
            .context("destination has no filename")?,
    );
    let temporary = tempfile::Builder::new()
        .prefix(".reader-export-")
        .tempdir_in(&parent)?;
    let folder = temporary.path();
    let combined = folder.join("combined.pcm");
    let scratch = folder.join("segment.pcm");
    let mut used_scratch = false;
    let mut output = BufWriter::new(File::create(&combined)?);
    let mut cursor = 0u64;
    let mut cues = Vec::new();
    let mut chapter_cues = Vec::new();
    for (ci, paths) in sources.iter().enumerate() {
        let chapter_start = cursor;
        let mut tail = 0;
        for (si, (path, format)) in paths.iter().enumerate() {
            checkpoint(cancel)?;
            let segment = decode(
                &options.tools,
                path,
                Some(format),
                &scratch,
                tempo.as_deref(),
                cancel,
            )
            .with_context(|| format!("decode chapter {ci}, segment {si}: {}", path.display()))?;
            used_scratch |= matches!(segment, pcm::Segment::File(_));
            let stats = segment.scan(cancel)?;
            ensure!(
                stats.audible,
                "chapter {ci}, segment {si} is silent or below the audible threshold"
            );
            let pauses = options.pauses_ms.get(ci);
            let needed = if si == 0 {
                0
            } else {
                u64::from(pauses.map_or(0, |p| p[si - 1])) * u64::from(SAMPLE_RATE) / 1000
            };
            let remaining = needed.saturating_sub(tail);
            let head = segment.quiet_edge(remaining, false, cancel)?;
            let inserted = remaining.saturating_sub(head);
            pcm::silence(inserted, &mut output, cancel)?;
            let start = cursor
                .checked_add(inserted)
                .context("PCM timeline overflow")?;
            cursor = start
                .checked_add(stats.frames)
                .context("PCM timeline overflow")?;
            segment.copy_to(&mut output, cancel)?;
            let next = u64::from(pauses.and_then(|p| p.get(si)).copied().unwrap_or(0))
                * u64::from(SAMPLE_RATE)
                / 1000;
            tail = segment.quiet_edge(next, true, cancel)?;
            cues.push(SegmentCue {
                chapter_index: ci,
                segment_index: si,
                start_frame: start,
                end_frame: cursor,
            });
            let extra = u64::from(options.silence_ms.get(ci).map_or(0, |g| g[si]))
                * u64::from(SAMPLE_RATE)
                / 1000;
            if extra > 0 {
                pcm::silence(extra, &mut output, cancel)?;
                cursor = cursor.checked_add(extra).context("PCM timeline overflow")?;
                tail += extra;
            }
        }
        chapter_cues.push(ChapterCue {
            title: chapters[ci].0.clone(),
            start_frame: chapter_start,
            end_frame: cursor,
        });
    }
    output.flush()?;
    drop(output);
    if used_scratch {
        fs::remove_file(&scratch)?;
    }
    let stats = pcm::scan(&combined, options.max_waveform_peaks, cancel)?;
    ensure!(
        stats.frames == cursor,
        "combined PCM length disagrees with cue timeline"
    );
    let metadata = folder.join("chapters.ffmeta");
    fs::write(
        &metadata,
        ffmetadata(title, options.author.as_deref(), &chapter_cues),
    )?;
    let artwork = cover
        .map(|path| prepare_cover(&options.tools, path, folder, cancel))
        .transpose()?;
    let staged = tempfile::Builder::new()
        .prefix(".reader-export-output-")
        .suffix(&format!(".{extension}"))
        .tempfile_in(&parent)?;
    encode(
        options,
        &combined,
        &metadata,
        artwork.as_deref(),
        staged.path(),
        format,
        &chapter_cues,
        cancel,
    )?;
    let info = options.tools.probe_verified(staged.path(), cancel)?;
    ensure!(info.codec == format.codec, "unexpected encoded codec");
    ensure!(
        info.sample_rate == SAMPLE_RATE && info.channels == if options.stereo { 2 } else { 1 },
        "unexpected output sample format"
    );
    ensure!(
        extension == "aac" || (info.title == title && info.album == title),
        "output book metadata disagrees"
    );
    ensure!(info.has_cover == cover.is_some(), "output cover disagrees");
    let expected_seconds = cursor as f64 / f64::from(SAMPLE_RATE);
    ensure!(
        // ADTS has no duration field. Its bitrate estimate is unreliable for speech.
        // The full decode and frame-count check below still apply.
        extension == "aac" || (info.duration_seconds - expected_seconds).abs() <= 0.15,
        "output duration disagrees with PCM timeline"
    );
    if format.chapters() {
        verify_chapters(&info, &chapter_cues)?;
    }
    let verified = folder.join("verified.pcm");
    decode(&options.tools, staged.path(), None, &verified, None, cancel)
        .context("full output decode verification")?;
    let decoded = pcm::scan(&verified, 0, cancel)?;
    ensure!(
        decoded.audible && decoded.frames.abs_diff(cursor) <= u64::from(SAMPLE_RATE) / 10,
        "decoded output is silent or its frame count disagrees"
    );
    let (sha256, file_size) = identity(staged.path(), cancel)?;
    staged.as_file().sync_all()?;
    checkpoint(cancel)?;
    // NamedTempFile::persist atomically replaces an existing target on Windows and Unix.
    staged
        .persist(&destination)
        .with_context(|| format!("publish {}", destination.display()))?;
    Ok(AudioIndex {
        sample_rate: SAMPLE_RATE,
        frame_count: cursor,
        peaks: stats.peaks,
        cues,
        chapters: chapter_cues,
        sha256,
        file_size,
    })
}

fn ffmpeg(tools: &AudioTools) -> Command {
    let mut command = Command::new(&tools.ffmpeg);
    command.args(["-nostdin", "-hide_banner", "-v", "error", "-xerror", "-y"]);
    command
}

fn atempo_filter(speed: f32) -> Result<Option<String>> {
    ensure!(
        speed.is_finite() && (0.5..=3.0).contains(&speed),
        "invalid playback speed"
    );
    if (speed - 1.0).abs() < 1e-4 {
        return Ok(None);
    }
    let mut remaining = f64::from(speed);
    let mut stages = Vec::new();
    while remaining > 2.0 {
        stages.push("atempo=2.0".to_owned());
        remaining /= 2.0;
    }
    stages.push(format!("atempo={remaining:.6}"));
    Ok(Some(stages.join(",")))
}

fn decode<'a>(
    tools: &AudioTools,
    source: &Path,
    format: Option<&str>,
    output: &'a Path,
    audio_filter: Option<&str>,
    cancel: &AtomicBool,
) -> Result<pcm::Segment<'a>> {
    // Only input segments specify a format. Verification always decodes through FFmpeg.
    if format == Some("wav")
        && audio_filter.is_none()
        && let Some(segment) = pcm::try_read_pcm_wav(source, output, cancel)?
    {
        return Ok(segment);
    }
    let mut command = ffmpeg(tools);
    command.args(["-err_detect", "explode"]);
    if let Some(format) = format {
        command.args(["-f", format]);
    }
    command.arg("-i").arg(source);
    if let Some(filter) = audio_filter {
        command.args(["-af", filter]);
    }
    command
        .args([
            "-map",
            "0:a:0",
            "-vn",
            "-sn",
            "-dn",
            "-ac",
            "1",
            "-ar",
            "24000",
            "-c:a",
            "pcm_s16le",
            "-f",
            "s16le",
        ])
        .arg(output);
    run(&mut command, tools.command_timeout, cancel)?;
    pcm::frame_count(output)?;
    Ok(pcm::Segment::File(output))
}

fn escape_metadata(value: &str) -> String {
    let mut escaped = String::new();
    for c in value.replace("\r\n", "\n").replace('\r', "\n").chars() {
        if "\\;#=\n".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

fn ffmetadata(title: &str, author: Option<&str>, chapters: &[ChapterCue]) -> String {
    let mut text = format!(
        ";FFMETADATA1\ntitle={}\nalbum={}\ngenre=Audiobook\n",
        escape_metadata(title),
        escape_metadata(title)
    );
    if let Some(author) = author.map(str::trim).filter(|s| !s.is_empty()) {
        let escaped = escape_metadata(author);
        text.push_str(&format!("artist={escaped}\nalbum_artist={escaped}\n"));
    }
    for chapter in chapters {
        text.push_str(&format!(
            "[CHAPTER]\nTIMEBASE=1/{SAMPLE_RATE}\nSTART={}\nEND={}\ntitle={}\n",
            chapter.start_frame,
            chapter.end_frame,
            escape_metadata(&chapter.title)
        ));
    }
    text
}

fn prepare_cover(
    tools: &AudioTools,
    source: &Path,
    folder: &Path,
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    let source = fs::canonicalize(source).context("resolve cover")?;
    ensure!(
        source.metadata()?.len() <= 64 * 1024 * 1024,
        "cover exceeds 64 MiB"
    );
    let mut signature = [0; 8];
    File::open(&source)?
        .read_exact(&mut signature)
        .context("read cover signature")?;
    let format = if signature.starts_with(&[0xff, 0xd8, 0xff]) {
        "jpeg_pipe"
    } else {
        ensure!(
            &signature == b"\x89PNG\r\n\x1a\n",
            "cover must be JPEG or PNG"
        );
        "png_pipe"
    };
    let target = folder.join("cover.jpg");
    let mut command = ffmpeg(tools);
    command
        .args(["-f", format, "-max_pixels", "24000000", "-i"])
        .arg(source)
        .args([
            "-map",
            "0:v:0",
            "-frames:v",
            "1",
            "-vf",
            "scale='min(1600,iw)':'min(1600,ih)':force_original_aspect_ratio=decrease",
            "-map_metadata",
            "-1",
            "-c:v",
            "mjpeg",
            "-q:v",
            "2",
            "-update",
            "1",
        ])
        .arg(&target);
    run(
        &mut command,
        tools.command_timeout.min(Duration::from_secs(60)),
        cancel,
    )
    .context("normalize cover")?;
    ensure!(target.metadata()?.len() > 0, "empty normalized cover");
    Ok(target)
}

#[derive(Clone, Copy)]
struct Output<'a> {
    ext: &'a str,
    mux: &'static str,
    codec: &'static str,
    encoder: &'static str,
}
impl<'a> Output<'a> {
    fn parse(ext: &'a str) -> Result<Self> {
        let (mux, codec, encoder) = match ext {
            "mp3" => ("mp3", "mp3", "libmp3lame"),
            "m4b" | "m4a" => ("ipod", "aac", "aac"),
            "mp4" => ("mp4", "aac", "aac"),
            "mov" => ("mov", "aac", "aac"),
            "aac" => ("adts", "aac", "aac"),
            "wav" => ("wav", "pcm_s16le", "pcm_s16le"),
            "flac" => ("flac", "flac", "flac"),
            "ogg" => ("ogg", "vorbis", "libvorbis"),
            "webm" => ("webm", "vorbis", "libvorbis"),
            _ => anyhow::bail!("Unsupported audio output extension"),
        };
        Ok(Self {
            ext,
            mux,
            codec,
            encoder,
        })
    }
    fn chapters(self) -> bool {
        matches!(self.ext, "m4b" | "m4a" | "mp4" | "mov")
    }
    fn cover(self) -> bool {
        matches!(self.ext, "mp3" | "m4b" | "m4a" | "mp4" | "flac")
    }
}
pub fn supports_cover(extension: &str) -> bool {
    Output::parse(extension).is_ok_and(Output::cover)
}

#[allow(clippy::too_many_arguments)]
fn encode(
    options: &ExportOptions,
    source: &Path,
    metadata: &Path,
    cover: Option<&Path>,
    target: &Path,
    format: Output<'_>,
    chapters: &[ChapterCue],
    cancel: &AtomicBool,
) -> Result<()> {
    let tools = &options.tools;
    let mut command = ffmpeg(tools);
    command
        .args(["-f", "s16le", "-ar", "24000", "-ac", "1", "-i"])
        .arg(source)
        .args(["-f", "ffmetadata", "-i"])
        .arg(metadata);
    if let Some(cover) = cover {
        command.arg("-i").arg(cover);
    }
    command.args(["-map", "0:a:0", "-map_metadata", "1"]);
    command.args([
        "-map_chapters",
        if format.chapters() { "1" } else { "-1" },
        "-c:a",
        format.encoder,
    ]);
    if options.stereo {
        command.args(["-af", "pan=stereo|c0=c0|c1=c0"]);
    }
    match format.codec {
        "aac" => {
            let kbps = format!("{}k", options.bitrate_kbps.unwrap_or(96));
            command.args(["-b:a", &kbps]);
        }
        "mp3" => {
            let kbps = format!("{}k", options.bitrate_kbps.unwrap_or(128));
            command.args(["-b:a", &kbps, "-id3v2_version", "3"]);
        }
        "vorbis" => {
            let quality = match options.bitrate_kbps {
                None => "4",
                Some(b) if b <= 64 => "2",
                Some(b) if b <= 96 => "3",
                Some(b) if b <= 128 => "4",
                Some(b) if b <= 192 => "5",
                Some(_) => "6",
            };
            command.args(["-q:a", quality]);
        }
        _ => {}
    }
    if format.ext == "m4b" {
        command.args(["-metadata", "media_type=2"]);
    }
    if format.chapters() {
        let fits = chapters.len() <= 255 && chapters.iter().all(|c| c.title.len() <= 255);
        command.args([
            "-movflags",
            if fits {
                "+faststart"
            } else {
                "+faststart+disable_chpl"
            },
        ]);
    }
    if cover.is_some() {
        command.args([
            "-map",
            "2:v:0",
            "-c:v",
            "copy",
            "-disposition:v:0",
            "attached_pic",
        ]);
    }
    command.args(["-f", format.mux]).arg(target);
    run(&mut command, tools.command_timeout, cancel)?;
    ensure!(
        target.metadata()?.len() > 0,
        "encoder produced an empty file"
    );
    Ok(())
}

fn verify_chapters(info: &MediaInfo, expected: &[ChapterCue]) -> Result<()> {
    ensure!(
        info.chapters.len() == expected.len(),
        "output chapter count disagrees"
    );
    for (got, want) in info.chapters.iter().zip(expected) {
        ensure!(got.title == want.title, "output chapter title disagrees");
        ensure!(
            (got.start_seconds - want.start_frame as f64 / f64::from(SAMPLE_RATE)).abs() <= 0.002
                && (got.end_seconds - want.end_frame as f64 / f64::from(SAMPLE_RATE)).abs()
                    <= 0.002,
            "output chapter timeline disagrees"
        );
    }
    Ok(())
}

fn identity(path: &Path, cancel: &AtomicBool) -> Result<(String, u64)> {
    let mut source = File::open(path)?;
    let mut hash = Sha256::new();
    let mut size = 0;
    let mut buffer = [0; 65_536];
    loop {
        checkpoint(cancel)?;
        let n = source.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        hash.update(&buffer[..n]);
    }
    Ok((format!("{:x}", hash.finalize()), size))
}

#[derive(Deserialize, Default)]
struct Tags {
    #[serde(default, alias = "TITLE")]
    title: String,
    #[serde(default, alias = "ALBUM")]
    album: String,
}
#[derive(Deserialize)]
struct ProbeStream {
    #[serde(default)]
    tags: Tags,
    codec_type: String,
    #[serde(default)]
    codec_name: String,
    sample_rate: Option<String>,
    channels: Option<u32>,
    #[serde(default)]
    disposition: std::collections::HashMap<String, u32>,
}
#[derive(Deserialize)]
struct ProbeChapter {
    start_time: String,
    end_time: String,
    #[serde(default)]
    tags: Tags,
}
#[derive(Deserialize)]
struct ProbeFormat {
    duration: String,
    #[serde(default)]
    tags: Tags,
}
#[derive(Deserialize)]
struct Probe {
    streams: Vec<ProbeStream>,
    format: ProbeFormat,
    #[serde(default)]
    chapters: Vec<ProbeChapter>,
}

impl AudioTools {
    /// Verify and return pinned bundled FFmpeg/FFprobe paths inside an application directory.
    pub fn verify_bundled_in(app_dir: &Path) -> Result<Self> {
        let ffmpeg = bundled_tool_path(app_dir, ToolKind::Ffmpeg);
        let ffprobe = bundled_tool_path(app_dir, ToolKind::Ffprobe);
        let ff_spec = ToolKind::Ffmpeg.pinned_spec();
        let fp_spec = ToolKind::Ffprobe.pinned_spec();
        let _ff_guard = verify_bundled_binary(
            app_dir,
            &ffmpeg,
            ToolKind::Ffmpeg,
            ff_spec.size,
            &ff_spec.sha256,
        )?;
        let _fp_guard = verify_bundled_binary(
            app_dir,
            &ffprobe,
            ToolKind::Ffprobe,
            fp_spec.size,
            &fp_spec.sha256,
        )?;
        Ok(Self {
            ffmpeg,
            ffprobe,
            command_timeout: DEFAULT_COMMAND_TIMEOUT,
        })
    }

    fn verify_tool(&self, kind: ToolKind) -> Result<Option<File>> {
        let path = match kind {
            ToolKind::Ffmpeg => &self.ffmpeg,
            ToolKind::Ffprobe => &self.ffprobe,
        };
        let raw = path.to_string_lossy();
        ensure!(
            !path.as_os_str().is_empty() && !raw.contains('\0'),
            "{} path is empty or invalid",
            kind.label()
        );
        #[cfg(windows)]
        ensure!(
            path.is_absolute(),
            "{} path must be absolute: {}",
            kind.label(),
            path.display()
        );
        if let Some(app_dir) = current_app_dir()
            && same_path(path, &bundled_tool_path(&app_dir, kind))
        {
            let spec = kind.pinned_spec();
            let guard = verify_bundled_binary(&app_dir, path, kind, spec.size, &spec.sha256)?;
            return Ok(Some(guard));
        }
        Ok(None)
    }

    /// Keep the returned handles alive across all decoder processes in one render.
    pub fn verify_both(&self) -> Result<(Option<File>, Option<File>)> {
        let ff = self.verify_tool(ToolKind::Ffmpeg)?;
        let fp = self.verify_tool(ToolKind::Ffprobe)?;
        Ok((ff, fp))
    }

    /// Inspect metadata with FFprobe. This alone does not prove the complete audio decodes.
    pub fn probe(&self, path: &Path, cancel: &AtomicBool) -> Result<MediaInfo> {
        let _guard = self.verify_tool(ToolKind::Ffprobe)?;
        self.probe_verified(path, cancel)
    }

    fn probe_verified(&self, path: &Path, cancel: &AtomicBool) -> Result<MediaInfo> {
        let path = fs::canonicalize(path)?;
        let mut command = Command::new(&self.ffprobe);
        command
            .args([
                "-v",
                "error",
                "-show_streams",
                "-show_format",
                "-show_chapters",
                "-of",
                "json",
                "-i",
            ])
            .arg(path);
        let data = run(
            &mut command,
            self.command_timeout.min(Duration::from_secs(120)),
            cancel,
        )?;
        let probe: Probe = serde_json::from_slice(&data).context("invalid FFprobe JSON")?;
        let audio = probe
            .streams
            .iter()
            .find(|s| s.codec_type == "audio")
            .context("no audio stream")?;
        ensure!(
            probe
                .streams
                .iter()
                .filter(|s| s.codec_type == "audio")
                .count()
                == 1,
            "expected one audio stream"
        );
        let duration_seconds: f64 = probe.format.duration.parse()?;
        ensure!(
            duration_seconds.is_finite() && duration_seconds > 0.0,
            "invalid audio duration"
        );
        let chapters = probe
            .chapters
            .into_iter()
            .map(|c| -> Result<MediaChapter> {
                let start: f64 = c.start_time.parse()?;
                let end: f64 = c.end_time.parse()?;
                ensure!(
                    start.is_finite() && end.is_finite() && start >= 0.0 && end > start,
                    "invalid chapter duration"
                );
                Ok(MediaChapter {
                    title: c.tags.title,
                    start_seconds: start,
                    end_seconds: end,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let sample_rate = audio
            .sample_rate
            .as_ref()
            .context("missing sample rate")?
            .parse()?;
        let channels = audio.channels.context("missing channel count")?;
        ensure!(
            sample_rate > 0 && channels > 0,
            "invalid audio sample format"
        );
        Ok(MediaInfo {
            codec: audio.codec_name.clone(),
            sample_rate,
            channels,
            duration_seconds,
            title: if probe.format.tags.title.is_empty() {
                audio.tags.title.clone()
            } else {
                probe.format.tags.title
            },
            album: if probe.format.tags.album.is_empty() {
                audio.tags.album.clone()
            } else {
                probe.format.tags.album
            },
            has_cover: probe
                .streams
                .iter()
                .any(|s| s.codec_type == "video" && s.disposition.get("attached_pic") == Some(&1)),
            chapters,
        })
    }

    /// Probe and decode all audio packets, rejecting empty, silent or undecodable audio.
    /// Scratch storage is placed under `scratch_parent`; no source files are changed.
    pub fn verify(
        &self,
        path: &Path,
        scratch_parent: &Path,
        cancel: &AtomicBool,
    ) -> Result<MediaInfo> {
        checkpoint(cancel)?;
        let _guards = self.verify_both()?;
        let info = self.probe_verified(path, cancel)?;
        let folder = tempfile::Builder::new()
            .prefix(".reader-verify-")
            .tempdir_in(scratch_parent)?;
        let decoded = folder.path().join("decoded.pcm");
        decode(self, &fs::canonicalize(path)?, None, &decoded, None, cancel)?;
        let stats = pcm::scan(&decoded, 0, cancel)?;
        ensure!(stats.audible, "decoded audio is silent");
        let seconds = stats.frames as f64 / f64::from(SAMPLE_RATE);
        ensure!(
            (info.codec == "aac"
                && path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("aac")))
                || (seconds - info.duration_seconds).abs() <= 0.15,
            "decoded duration disagrees with container"
        );
        Ok(info)
    }

    /// Fully decode an existing WAV/MP3/M4B and return normalized frame count and peak bins.
    pub fn waveform(
        &self,
        path: &Path,
        scratch_parent: &Path,
        max_bins: usize,
        cancel: &AtomicBool,
    ) -> Result<(u64, Vec<u8>)> {
        ensure!(
            (1..=1_048_576).contains(&max_bins),
            "invalid waveform bin count"
        );
        checkpoint(cancel)?;
        let _guard = self.verify_tool(ToolKind::Ffmpeg)?;
        let folder = tempfile::Builder::new()
            .prefix(".reader-waveform-")
            .tempdir_in(scratch_parent)?;
        let decoded = folder.path().join("decoded.pcm");
        decode(self, &fs::canonicalize(path)?, None, &decoded, None, cancel)?;
        let stats = pcm::scan(&decoded, max_bins, cancel)?;
        Ok((stats.frames, stats.peaks))
    }
}
