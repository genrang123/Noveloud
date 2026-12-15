//! These are real FFmpeg/FFprobe integration tests; missing tools are a test failure, not a skip.
use reader_export::{
    AudioTools, ExportOptions, SAMPLE_RATE, export_audio, export_audio_with_options,
};
use std::{
    fs::{self, File},
    io::Write,
    path::Path,
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

#[test]
fn ten_containers_dual_mono_chapters_and_explicit_silence() {
    let tmp = sandbox();
    let cancel = AtomicBool::new(false);
    let source = tmp.path().join("voice.wav");
    wav(&source, 24000, 1, 0, 12000, 0);
    let chapters = vec![
        ("Một".into(), vec![source.clone(), source.clone()]),
        ("Two".into(), vec![source]),
    ];
    let image = tmp.path().join("art.jpg");
    cover(&image);
    let mut failed = vec![];
    for ext in [
        "mp3", "m4b", "wav", "flac", "m4a", "ogg", "aac", "mp4", "mov", "webm",
    ] {
        for stereo in [false, true] {
            let dest = tmp.path().join(format!("Audio {stereo}.{ext}"));
            let opts = ExportOptions {
                stereo,
                silence_ms: vec![vec![1250, 0], vec![500]],
                ..Default::default()
            };
            let art = (stereo && reader_export::supports_cover(ext)).then_some(image.as_path());
            match export_audio_with_options(&chapters, "Đèn biển", art, &dest, &cancel, &opts) {
                Ok(idx) => {
                    assert_eq!(idx.frame_count, 78000);
                    assert_eq!(idx.cues[1].start_frame, 42000);
                    let info = opts.tools.verify(&dest, tmp.path(), &cancel).unwrap();
                    assert_eq!(info.channels, if stereo { 2 } else { 1 });
                    assert_eq!(info.has_cover, art.is_some());
                }
                Err(e) => failed.push(format!("{ext}/{stereo}: {e:#}")),
            }
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}

fn sandbox() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/reader-export-tests");
    fs::create_dir_all(&root).unwrap();
    tempfile::Builder::new()
        .prefix("export-")
        .tempdir_in(root)
        .unwrap()
}

fn wav(path: &Path, rate: u32, channels: u16, head: u32, tone: u32, tail: u32) {
    let frames = head + tone + tail;
    let length = frames * u32::from(channels) * 2;
    let mut file = std::io::BufWriter::new(File::create(path).unwrap());
    file.write_all(b"RIFF").unwrap();
    file.write_all(&(36 + length).to_le_bytes()).unwrap();
    file.write_all(b"WAVEfmt ").unwrap();
    file.write_all(&16u32.to_le_bytes()).unwrap();
    file.write_all(&1u16.to_le_bytes()).unwrap();
    file.write_all(&channels.to_le_bytes()).unwrap();
    file.write_all(&rate.to_le_bytes()).unwrap();
    file.write_all(&(rate * u32::from(channels) * 2).to_le_bytes())
        .unwrap();
    file.write_all(&(channels * 2).to_le_bytes()).unwrap();
    file.write_all(&16u16.to_le_bytes()).unwrap();
    file.write_all(b"data").unwrap();
    file.write_all(&length.to_le_bytes()).unwrap();
    for i in 0..frames {
        let value = if i >= head && i < head + tone {
            (12000.0
                * (f64::from(i - head) * 440.0 * std::f64::consts::TAU / f64::from(rate)).sin())
                as i16
        } else {
            0
        };
        for _ in 0..channels {
            file.write_all(&value.to_le_bytes()).unwrap();
        }
    }
    file.flush().unwrap();
}

fn fixture_mp3(source: &Path, destination: &Path) {
    let result = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-i"])
        .arg(source)
        .args(["-c:a", "libmp3lame", "-b:a", "128k"])
        .arg(destination)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn cover(path: &Path) {
    let result = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=32x48",
            "-frames:v",
            "1",
            "-update",
            "1",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn no_staging(folder: &Path) {
    for entry in fs::read_dir(folder).unwrap() {
        let name = entry.unwrap().file_name();
        assert!(
            !name.to_string_lossy().starts_with(".reader-"),
            "leftover staging file: {name:?}"
        );
    }
}

#[test]
fn mp3_mixed_segments_normalization_pauses_cues_waveform_and_replacement() {
    let tmp = sandbox();
    let a = tmp.path().join("Việt ' đoạn #1.wav");
    let b = tmp.path().join("日本語 đoạn 2.mp3");
    let stereo = tmp.path().join("stereo.wav");
    wav(&a, SAMPLE_RATE, 1, 0, 7200, 2400); // .3 s tone + .1 s natural tail
    wav(&stereo, 48_000, 2, 4800, 14400, 0); // .1 s head + .3 s tone
    fixture_mp3(&stereo, &b);
    let destination = tmp.path().join("sách ' tổng.MP3");
    fs::write(&destination, b"old export").unwrap();
    let chapters = vec![("Chương một".into(), vec![a, b])];
    let options = ExportOptions {
        pauses_ms: vec![vec![300]],
        max_waveform_peaks: 100,
        ..Default::default()
    };
    let index = export_audio_with_options(
        &chapters,
        "Tựa sách",
        None,
        &destination,
        &AtomicBool::new(false),
        &options,
    )
    .unwrap();
    assert_eq!(index.sample_rate, SAMPLE_RATE);
    // .8 s samples + .1 s inserted, since the natural edges provide .2 s of the target pause.
    // MP3's decoded edge can differ by one quiet block due to ringing at the tone boundary.
    assert!(
        (21_360..=21_840).contains(&index.frame_count),
        "{}",
        index.frame_count
    );
    assert_eq!(index.cues.len(), 2);
    assert_eq!(index.cues[0].start_frame, 0);
    assert_eq!(index.cues[0].end_frame, 9600);
    assert_eq!(index.cues[1].end_frame, index.frame_count);
    assert!(index.cues[1].start_frame > index.cues[0].end_frame);
    assert_eq!(index.peaks.len(), 100);
    assert!(index.peaks.iter().any(|&p| p > 80));
    assert!(index.peaks.contains(&0));
    assert_eq!(index.sha256.len(), 64);
    assert_eq!(index.file_size, destination.metadata().unwrap().len());
    let info = options
        .tools
        .verify(&destination, tmp.path(), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(info.codec, "mp3");
    assert_eq!(info.title, "Tựa sách");
    let (frames, peaks) = options
        .tools
        .waveform(&destination, tmp.path(), 64, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(frames, index.frame_count);
    assert_eq!(peaks.len(), 64);
    no_staging(tmp.path());
}

#[test]
fn wav_pause_targets_use_existing_silence_and_exact_pcm_frames() {
    let tmp = sandbox();
    let a = tmp.path().join("a.wav");
    let b = tmp.path().join("b.wav");
    wav(&a, SAMPLE_RATE, 1, 0, 7200, 4800);
    wav(&b, SAMPLE_RATE, 1, 2400, 7200, 0);
    let chapters = vec![("A".into(), vec![a, b])];
    for (pause, inserted) in [(0, 0), (300, 0), (500, 4800)] {
        let options = ExportOptions {
            pauses_ms: vec![vec![pause]],
            ..Default::default()
        };
        let destination = tmp.path().join(format!("pause-{pause}.mp3"));
        let index = export_audio_with_options(
            &chapters,
            "Title",
            None,
            &destination,
            &AtomicBool::new(false),
            &options,
        )
        .unwrap();
        assert_eq!(index.frame_count, 21_600 + inserted);
        assert_eq!(index.cues[0].end_frame, 12_000);
        assert_eq!(index.cues[1].start_frame, 12_000 + inserted);
        assert_eq!(index.cues[1].end_frame, index.frame_count);
    }
    no_staging(tmp.path());
}

#[test]
fn m4b_unicode_chapters_metadata_and_jpeg_png_cover_decode() {
    let tmp = sandbox();
    let a = tmp.path().join("a.wav");
    let b = tmp.path().join("b.wav");
    wav(&a, SAMPLE_RATE, 1, 0, 7200, 0);
    wav(&b, SAMPLE_RATE, 1, 0, 9600, 0);
    let first = "Chương = một; # tiêu đề \\ thử\nxuống dòng";
    let second = "日本語 🌊";
    let chapters = vec![(first.into(), vec![a]), (second.into(), vec![b])];
    let title = "Sách = #; \\ Việt 🌊";
    for ext in ["png", "jpg"] {
        let image = tmp.path().join(format!("bìa.{ext}"));
        cover(&image);
        let destination = tmp.path().join(format!("sách-{ext}.m4b"));
        export_audio(
            &chapters,
            title,
            Some(&image),
            &destination,
            &AtomicBool::new(false),
        )
        .unwrap();
        let info = AudioTools::default()
            .verify(&destination, tmp.path(), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(info.codec, "aac");
        assert_eq!(info.title, title);
        assert_eq!(info.album, title);
        assert!(info.has_cover);
        assert_eq!(info.chapters.len(), 2);
        assert_eq!(info.chapters[0].title, first);
        assert_eq!(info.chapters[1].title, second);
        assert!((info.chapters[0].end_seconds - 0.3).abs() < 0.002);
        assert!((info.chapters[1].start_seconds - 0.3).abs() < 0.002);
        assert!((info.chapters[1].end_seconds - 0.7).abs() < 0.002);
    }
    no_staging(tmp.path());
}

#[test]
fn default_api_m4b_without_cover_and_mp3_with_cover() {
    let tmp = sandbox();
    let input = tmp.path().join("a.wav");
    wav(&input, SAMPLE_RATE, 1, 0, 12_000, 0);
    let image = tmp.path().join("cover.png");
    cover(&image);
    let chapters = vec![("A".into(), vec![input])];
    for (ext, art) in [("m4b", None), ("mp3", Some(image.as_path()))] {
        let output = tmp.path().join(format!("book.{ext}"));
        export_audio(&chapters, "Title", art, &output, &AtomicBool::new(false)).unwrap();
        let info = AudioTools::default()
            .probe(&output, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(info.has_cover, art.is_some());
    }
    no_staging(tmp.path());
}

#[test]
fn invalid_silent_corrupt_inputs_cover_and_tools_preserve_old_output() {
    let tmp = sandbox();
    let valid = tmp.path().join("valid.wav");
    let silent = tmp.path().join("silent.wav");
    let corrupt = tmp.path().join("broken.mp3");
    let destination = tmp.path().join("book.m4b");
    let bad_cover = tmp.path().join("bad.png");
    wav(&valid, SAMPLE_RATE, 1, 0, 6000, 0);
    wav(&silent, SAMPLE_RATE, 1, 6000, 0, 0);
    fs::write(&corrupt, b"garbage").unwrap();
    fs::write(&bad_cover, b"\x89PNG\r\n\x1a\ninvalid image data").unwrap();
    fs::write(&destination, b"previous export").unwrap();
    let valid_chapters = vec![("A".into(), vec![valid.clone()])];
    for input in [&silent, &corrupt] {
        assert!(
            export_audio(
                &[("A".into(), vec![input.clone()])],
                "Title",
                None,
                &destination,
                &AtomicBool::new(false)
            )
            .is_err()
        );
        assert_eq!(fs::read(&destination).unwrap(), b"previous export");
    }
    assert!(
        export_audio(
            &valid_chapters,
            "Title",
            Some(&bad_cover),
            &destination,
            &AtomicBool::new(false)
        )
        .is_err()
    );
    let mut options = ExportOptions::default();
    options.tools.ffmpeg = tmp.path().join("missing-ffmpeg");
    assert!(
        export_audio_with_options(
            &valid_chapters,
            "Title",
            None,
            &destination,
            &AtomicBool::new(false),
            &options
        )
        .is_err()
    );
    options.tools = AudioTools::default();
    options.tools.ffprobe = tmp.path().join("missing-ffprobe");
    assert!(
        export_audio_with_options(
            &valid_chapters,
            "Title",
            None,
            &destination,
            &AtomicBool::new(false),
            &options
        )
        .is_err()
    );
    assert_eq!(fs::read(&destination).unwrap(), b"previous export");
    assert!(
        export_audio(
            &valid_chapters,
            "Title",
            None,
            &valid,
            &AtomicBool::new(false)
        )
        .is_err()
    );
    assert!(export_audio(&[], "Title", None, &destination, &AtomicBool::new(false)).is_err());
    assert!(
        export_audio(
            &[("A".into(), vec![])],
            "Title",
            None,
            &destination,
            &AtomicBool::new(false)
        )
        .is_err()
    );
    options = ExportOptions {
        pauses_ms: vec![vec![1001]],
        ..Default::default()
    };
    assert!(
        export_audio_with_options(
            &valid_chapters,
            "Title",
            None,
            &destination,
            &AtomicBool::new(false),
            &options
        )
        .is_err()
    );
    let original = fs::read(&valid).unwrap();
    assert!(!original.is_empty());
    no_staging(tmp.path());
}

#[test]
fn cancellation_before_and_during_real_ffmpeg_preserves_destination() {
    let tmp = sandbox();
    let input = tmp.path().join("long.wav");
    wav(&input, SAMPLE_RATE, 1, 0, SAMPLE_RATE * 120, 0);
    let chapters = vec![("A".into(), vec![input])];
    let destination = tmp.path().join("old.mp3");
    fs::write(&destination, b"old export").unwrap();
    let cancel = AtomicBool::new(true);
    let err = export_audio(&chapters, "Title", None, &destination, &cancel).unwrap_err();
    assert!(err.to_string().contains("cancelled"));
    cancel.store(false, Ordering::Release);
    std::thread::scope(|scope| {
        let pending = scope.spawn(|| export_audio(&chapters, "Title", None, &destination, &cancel));
        // Wait for staging to prove the task started, then cancel while normalizing/encoding.
        let started = std::time::Instant::now();
        loop {
            if fs::read_dir(tmp.path()).unwrap().any(|e| {
                e.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".reader-export-")
            }) {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "export never started"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(30));
        cancel.store(true, Ordering::Release);
        let err = pending.join().unwrap().unwrap_err();
        assert!(format!("{err:#}").contains("cancelled"), "{err:#}");
    });
    assert_eq!(fs::read(&destination).unwrap(), b"old export");
    no_staging(tmp.path());
}

#[test]
fn corrupted_export_fails_full_decode_verification() {
    let tmp = sandbox();
    let input = tmp.path().join("a.wav");
    wav(&input, SAMPLE_RATE, 1, 0, SAMPLE_RATE, 0);
    let output = tmp.path().join("book.m4b");
    export_audio(
        &[("A".into(), vec![input])],
        "Title",
        None,
        &output,
        &AtomicBool::new(false),
    )
    .unwrap();
    let mut data = fs::read(&output).unwrap();
    // Faststart keeps the metadata up front; remove most media while retaining the header.
    data.truncate(data.len() / 2);
    fs::write(&output, data).unwrap();
    assert!(
        AudioTools::default()
            .verify(&output, tmp.path(), &AtomicBool::new(false))
            .is_err()
    );
    no_staging(tmp.path());
}

#[test]
fn long_unicode_chapter_title_is_not_truncated_by_nero_atom() {
    let tmp = sandbox();
    let input = tmp.path().join("a.wav");
    wav(&input, SAMPLE_RATE, 1, 0, 4800, 0);
    // UTF-8 byte length, rather than character count, controls the legacy Nero title limit.
    let title = "日本語".repeat(40);
    let output = tmp.path().join("long-title.m4b");
    export_audio(
        &[(title.clone(), vec![input])],
        "Title",
        None,
        &output,
        &AtomicBool::new(false),
    )
    .unwrap();
    let info = AudioTools::default()
        .probe(&output, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(info.chapters[0].title, title);
}
