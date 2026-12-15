# reader-export

Blocking Rust audio processing for native M3. This crate runs FFmpeg/FFprobe directly, without Python, a database, HTTP or paid APIs. Run it on a background task and keep the cancellation flag alive until the call returns.

```rust,no_run
use reader_export::export_audio;
use std::{path::{Path, PathBuf}, sync::atomic::AtomicBool};

let chapters = vec![
    ("Chương 1".to_owned(), vec![PathBuf::from("one.wav"), PathBuf::from("two.mp3")]),
    ("Chương 2".to_owned(), vec![PathBuf::from("three.wav")]),
];
let cancel = AtomicBool::new(false);
export_audio(&chapters, "Tên sách", Some(Path::new("cover.png")), Path::new("book.m4b"), &cancel)?;
# Ok::<(), anyhow::Error>(())
```

The required entry point is:

```text
pub fn export_audio(
    chapters: &[(String, Vec<std::path::PathBuf>)],
    title: &str,
    cover: Option<&std::path::Path>,
    destination: &std::path::Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> anyhow::Result<()>;
```

Chapter order and segment order are preserved. Every chapter must contain at least one existing WAV or MP3, and titles must be nonblank without NUL. The destination extension, case insensitive, selects MP3, M4B, M4A, MP4, MOV, raw AAC (ADTS), FLAC, PCM WAV, Ogg Vorbis or WebM Vorbis. The last two require libvorbis. MP4, M4A and MOV use the same AAC chapter track as M4B. Use `supports_cover` to check the lowercase extension before supplying artwork. MP3, M4B, M4A, MP4 and FLAC support covers. Input segments and cover cannot be the destination itself. Existing output is replaced only after encoding, probing and full decoding succeed.

MP3 uses libmp3lame at 128 kb/s. M4B uses AAC at 96 kb/s and embeds all chapter ranges/titles. Both contain title, album and Audiobook genre, with an optional attached JPEG cover. JPEG and PNG covers are decoded, stripped of ancillary metadata and resized within 1600×1600. Cover inputs are bounded to 64 MiB and 24 million pixels; invalid covers fail the export. M4B uses a complete QuickTime chapter track, disabling the optional Nero chapter atom when its 255 chapter/title-byte limits would truncate data. The minimal API does not accept author, narrator or language tags.

## Processing and integration

`export_audio_with_options` accepts the same arguments plus `&ExportOptions`, and returns an `AudioIndex` after publication. `ExportOptions.tools` provides absolute bundled paths for `ffmpeg` and `ffprobe` and a per-process timeout (default 24 hours). The default binaries resolve through PATH. Runtime installation/discovery is the caller's responsibility.

```rust,no_run
use reader_export::{export_audio_with_options, ExportOptions};
# use std::{path::{Path, PathBuf}, sync::atomic::AtomicBool};
# let chapters = vec![("Chapter".to_owned(), vec![PathBuf::from("a.wav"), PathBuf::from("b.wav")])];
# let cancel = AtomicBool::new(false);
let options = ExportOptions {
    pauses_ms: vec![vec![300]],
    max_waveform_peaks: 1024,
    ..Default::default()
};
let index = export_audio_with_options(
    &chapters, "Title", None, Path::new("book.mp3"), &cancel, &options,
)?;
assert_eq!(index.sample_rate, 24_000);
# Ok::<(), anyhow::Error>(())
```

All audio is decoded to mono signed 16-bit PCM at 24 kHz before concatenation. There is no loudness normalization, trimming, crossfade or implicit pause. Set `stereo` to duplicate the narration in both output channels. Optional `silence_ms` contains N explicit post-segment silences per chapter, including the final tail, each up to 30 seconds. Each lies outside the spoken cue and counts toward the next minimum gap. An empty `pauses_ms` adds no minimum gap. Otherwise, supply exactly one list per chapter, containing exactly N−1 values between 0 and 1000 ms for N segments. Natural quiet tails and heads count toward that target using Python's 10 ms RMS blocks at −46 dBFS. Only the missing silence is inserted. No pause is added between chapters.

`AudioIndex.cues` identifies each segment by zero-based chapter/segment index. Callers map those indices to their own span IDs. Cue and chapter ranges use **half-open audio frames at 24,000 Hz**, including all existing audio samples; inserted silence before a segment is outside that segment's cue. Chapter ranges include pauses inside the chapter. Convert frames to seconds with `frame / 24000.0`. Consecutive segments sharing a span ID can be coalesced by the caller. No SQLite records or sidecar files are written.

`frame_count` is the pre-encode PCM timeline, not MP3 container duration including codec delay/padding. `peaks` uses up to `max_waveform_peaks` equal-width bins over this timeline; each bin is its absolute peak rounded onto 0–255, matching the Python waveform formula. `sha256` and `file_size` identify the encoded file used for this index; callers should verify freshness before reusing cues. AAC may decode with a short padded tail; exports allow at most 100 ms of decoded frame-count deviation, while FFprobe duration must match within 150 ms for containers with reliable timing. ADTS has no title, album or reliable duration, so export checks full decoded timing against the PCM timeline. Chapter timestamps must match within 2 ms for all four chapter-capable containers.

`AudioTools::probe(path, cancel)` reads codec, channels, sample rate, duration, title/album, attached-cover presence and chapters using FFprobe. Metadata alone does not prove the audio is valid. `AudioTools::verify(path, scratch_parent, cancel)` also decodes every audio packet and checks the signal and duration. `AudioTools::waveform(path, scratch_parent, bins, cancel)` fully decodes existing audio and returns the normalized frame count and waveform; it can represent silent audio without accepting it as an exportable TTS segment.

An input segment is rejected when empty, truncated/undecodable, or below Python's audible-signal thresholds: peak below 32 PCM units, or peak below 64 combined with RMS below 8. Full output verification uses FFmpeg `-xerror -err_detect explode`, then scans the decoded samples rather than relying only on a successful subprocess exit.

## Cancellation, publication and resource use

Set the shared flag with `cancel.store(true, Ordering::Release)`. The runner polls about every 20 ms while a child is active, kills and reaps it on cancellation or timeout, and checks the flag during PCM scans, copies, hashing and immediately before publication. FFmpeg windows are hidden on Windows. Both child pipes are drained concurrently with bounded retention. Cancellation is reported as an `anyhow` error containing `audio export cancelled`; process failures include a bounded stderr diagnostic.

Temporary decoded audio, artwork and metadata are created in an isolated directory beside the destination. A separate staged encoded file is also on that filesystem. After verification and `sync_all`, `NamedTempFile::persist` atomically replaces the destination. Failure before publication removes staging and preserves existing output. Cancellation arriving after the final check can race with the atomic replacement; a completed replacement is the commit point. Disk I/O and process startup are not forcibly interruptible, so cancellation latency is not a strict wall-clock bound. A power loss can leave temporary files; automatic recovery/scavenging and parent-directory durability across power loss are outside this crate.

Memory use is bounded by PCM buffers, bounded child logs, configured waveform bins and the chapter/cue list. Disk use is proportional to decoded audio: allow space for combined PCM, the largest decoded segment, the encoded staging file and one full verification decode. At 24 kHz mono 16-bit, one hour of PCM is approximately 173 MB. Raw PCM staging avoids the WAV 4 GiB RIFF size limit. Scratch data for tests lives under `native/target/reader-export-tests` and is removed after each test.

## Validation

From `native/` in Git Bash, with FFmpeg/FFprobe on PATH:

```bash
source .tools/env.sh
cargo test --release -p reader-export
cargo clippy --release -p reader-export --all-targets -- -D warnings
cargo fmt -p reader-export -- --check
```

Tests require the actual external binaries and fail if unavailable. They generate synthetic audio and artwork locally, exercise ten formats in mono and stereo, mixed WAV/MP3 and stereo resampling, pauses/cues/waveform, Unicode and escaped chapter metadata, covers, old-output replacement/preservation, malformed/silent inputs, corrupt output, missing tools and cancellation. No existing media, production project or model is used. These tests do not claim perceptual speech quality, disk-full injection, forced power-loss recovery, every third-party audiobook player's chapter support, or M3's separate Python TTS worker integration.
