use super::*;
use std::sync::atomic::Ordering;

fn sandbox() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/reader-export-tests");
    fs::create_dir_all(&root).unwrap();
    tempfile::tempdir_in(root).unwrap()
}

#[test]
fn pcm_thresholds_peaks_extremes_and_quiet_edges() {
    let temp = sandbox();
    let path = temp.path().join("audio.pcm");
    let cancel = AtomicBool::new(false);
    let samples: Vec<i16> = [vec![0; 480], vec![i16::MIN; 480], vec![0; 240]].concat();
    fs::write(
        &path,
        samples
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let stats = pcm::scan(&path, 5, &cancel).unwrap();
    assert_eq!(stats.frames, 1200);
    assert_eq!(stats.peaks, [0, 0, 255, 255, 0]);
    assert!(stats.audible);
    assert_eq!(pcm::quiet_edge(&path, 720, false, &cancel).unwrap(), 480);
    assert_eq!(pcm::quiet_edge(&path, 720, true, &cancel).unwrap(), 240);
    for (samples, expected) in [
        (vec![31i16; 480], false),
        (vec![32; 480], true),
        (
            {
                let mut x = vec![0; 480];
                x[0] = 32;
                x
            },
            false,
        ),
        (
            {
                let mut x = vec![0; 480];
                x[0] = 64;
                x
            },
            true,
        ),
    ] {
        fs::write(
            &path,
            samples
                .iter()
                .flat_map(|x| x.to_le_bytes())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(pcm::scan(&path, 1, &cancel).unwrap().audible, expected);
    }
    fs::write(&path, [0, 1, 2]).unwrap();
    assert!(pcm::scan(&path, 1, &cancel).is_err());
    fs::write(&path, []).unwrap();
    assert!(pcm::scan(&path, 1, &cancel).is_err());
}

#[test]
fn metadata_escapes_reserved_characters_and_large_chapter_ranges() {
    assert_eq!(escape_metadata("a;#=\\\r\nb"), "a\\;\\#\\=\\\\\\\nb");
    let chapters = vec![ChapterCue {
        title: "日本語".into(),
        start_frame: 0,
        end_frame: 24_000 * 3600 * 30,
    }];
    let metadata = ffmetadata("Book", Some("Lê An"), &chapters);
    assert!(metadata.contains("artist=Lê An\n"));
    assert!(metadata.contains("TIMEBASE=1/24000"));
    assert!(metadata.contains("END=2592000000"));
}

// Invoke the current Rust test binary to exercise process handling without platform-specific shells.
fn helper_command(mode: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--ignored",
            "--exact",
            "tests::process_child_helper",
            "--nocapture",
        ])
        .env("READER_EXPORT_TEST_CHILD", mode);
    command
}

#[test]
#[ignore = "helper process invoked explicitly by process runner tests"]
fn process_child_helper() {
    match std::env::var("READER_EXPORT_TEST_CHILD").as_deref() {
        Ok("noisy") => {
            let chunk = vec![b'x'; 8192];
            for _ in 0..32 {
                std::io::stdout().write_all(&chunk).unwrap();
                std::io::stderr().write_all(&chunk).unwrap();
            }
        }
        Ok("fail") => {
            eprintln!("intentional diagnostic");
            std::process::exit(7);
        }
        Ok("slow") => std::thread::sleep(Duration::from_secs(30)),
        _ => panic!("helper only"),
    }
}

#[test]
fn processes_drain_both_pipes_and_report_stderr() {
    let cancel = AtomicBool::new(false);
    let data = run(
        &mut helper_command("noisy"),
        Duration::from_secs(10),
        &cancel,
    )
    .unwrap();
    assert!(data.len() >= 262_144);
    let error = run(
        &mut helper_command("fail"),
        Duration::from_secs(10),
        &cancel,
    )
    .unwrap_err();
    assert!(error.to_string().contains("intentional diagnostic"));
}

#[test]
fn process_timeout_and_in_flight_cancellation_are_bounded() {
    let cancel = AtomicBool::new(false);
    let started = std::time::Instant::now();
    let error = run(
        &mut helper_command("slow"),
        Duration::from_millis(150),
        &cancel,
    )
    .unwrap_err();
    assert!(error.to_string().contains("timed out"));
    assert!(started.elapsed() < Duration::from_secs(5));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(150));
            cancel.store(true, Ordering::Release);
        });
        let started = std::time::Instant::now();
        let error = run(
            &mut helper_command("slow"),
            Duration::from_secs(10),
            &cancel,
        )
        .unwrap_err();
        assert!(error.to_string().contains("cancelled"));
        assert!(started.elapsed() < Duration::from_secs(5));
    });
}

fn write_tone_wav(path: &Path, frames: u32) {
    let length = frames * 2;
    let mut file = std::io::BufWriter::new(File::create(path).unwrap());
    file.write_all(b"RIFF").unwrap();
    file.write_all(&(36 + length).to_le_bytes()).unwrap();
    file.write_all(b"WAVEfmt ").unwrap();
    file.write_all(&16u32.to_le_bytes()).unwrap();
    file.write_all(&1u16.to_le_bytes()).unwrap();
    file.write_all(&1u16.to_le_bytes()).unwrap();
    file.write_all(&SAMPLE_RATE.to_le_bytes()).unwrap();
    file.write_all(&(SAMPLE_RATE * 2).to_le_bytes()).unwrap();
    file.write_all(&2u16.to_le_bytes()).unwrap();
    file.write_all(&16u16.to_le_bytes()).unwrap();
    file.write_all(b"data").unwrap();
    file.write_all(&length.to_le_bytes()).unwrap();
    for i in 0..frames {
        let value = (12000.0
            * (f64::from(i) * 440.0 * std::f64::consts::TAU / f64::from(SAMPLE_RATE)).sin())
            as i16;
        file.write_all(&value.to_le_bytes()).unwrap();
    }
    file.flush().unwrap();
}

#[test]
fn worker_wav_matches_ffmpeg_and_only_bypasses_unfiltered_segment_decode() {
    let tmp = sandbox();
    let wav = tmp.path().join("segment.wav");
    let pcm = tmp.path().join("segment.pcm");
    let cancel = AtomicBool::new(false);
    let missing = AudioTools {
        ffmpeg: tmp.path().join("missing-ffmpeg"),
        ..Default::default()
    };
    write_tone_wav(&wav, 48_001); // More than one copy buffer, with a partial last block.
    decode(&missing, &wav, Some("wav"), &pcm, None, &cancel).unwrap();
    let samples = fs::read(&pcm).unwrap();
    assert_eq!(samples, &fs::read(&wav).unwrap()[44..]);

    // An unspecified format is the full verification path, even for a canonical WAV.
    assert!(decode(&missing, &wav, None, &pcm, None, &cancel).is_err());
    let tools = AudioTools::default();
    decode(&tools, &wav, None, &pcm, None, &cancel).unwrap();
    assert_eq!(fs::read(&pcm).unwrap(), samples);
    let tempo = atempo_filter(2.0).unwrap();
    decode(&tools, &wav, Some("wav"), &pcm, tempo.as_deref(), &cancel).unwrap();
    assert!(pcm::frame_count(&pcm).unwrap().abs_diff(24_000) < 1200);

    // A valid extra chunk must go through FFmpeg, which skips it without losing frames.
    let mut extra = fs::read(&wav).unwrap();
    extra.splice(36..36, *b"JUNK\x02\0\0\0ab");
    let size = (extra.len() as u32 - 8).to_le_bytes();
    extra[4..8].copy_from_slice(&size);
    fs::write(&wav, extra).unwrap();
    assert!(decode(&missing, &wav, Some("wav"), &pcm, None, &cancel).is_err());
    decode(&tools, &wav, Some("wav"), &pcm, None, &cancel).unwrap();
    assert_eq!(fs::read(&pcm).unwrap(), samples);
}

#[test]
fn worker_wav_requires_exact_header_and_complete_nonempty_frames() {
    let tmp = sandbox();
    let wav = tmp.path().join("segment.wav");
    let output = tmp.path().join("segment.pcm");
    let cancel = AtomicBool::new(false);
    write_tone_wav(&wav, 2);
    let valid = fs::read(&wav).unwrap();
    let check_fallback = |bytes: &[u8]| {
        fs::write(&wav, bytes).unwrap();
        assert!(!pcm::try_copy_worker_wav(&wav, &output, &cancel).unwrap());
        assert!(!output.exists());
    };
    for offset in 0..44 {
        let mut changed = valid.clone();
        changed[offset] ^= 1;
        check_fallback(&changed);
    }
    check_fallback(&valid[..20]);
    check_fallback(&valid[..46]);
    check_fallback(&[&valid[..], &[0, 0]].concat());
    for bytes in [0u32, 3, u32::MAX - 1] {
        let mut changed = valid.clone();
        changed[4..8].copy_from_slice(&bytes.wrapping_add(36).to_le_bytes());
        changed[40..44].copy_from_slice(&bytes.to_le_bytes());
        changed.truncate(44 + bytes.min(4) as usize);
        check_fallback(&changed);
    }
}

#[test]
fn atempo_filter_decomposes_and_validates_speed() {
    assert_eq!(atempo_filter(1.0).unwrap(), None);
    assert_eq!(
        atempo_filter(1.25).unwrap().as_deref(),
        Some("atempo=1.250000")
    );
    assert_eq!(
        atempo_filter(2.5).unwrap().as_deref(),
        Some("atempo=2.0,atempo=1.250000")
    );
    assert_eq!(
        atempo_filter(3.0).unwrap().as_deref(),
        Some("atempo=2.0,atempo=1.500000")
    );
    for bad in [0.0, 0.49, 3.01, -1.0, f32::NAN, f32::INFINITY] {
        assert!(atempo_filter(bad).is_err(), "{bad}");
    }
}

#[test]
fn flac_segments_support_lossless_repack_speed_and_bitrate() {
    let tmp = sandbox();
    let cancel = AtomicBool::new(false);
    let wav_a = tmp.path().join("a.wav");
    let wav_b = tmp.path().join("b.wav");
    write_tone_wav(&wav_a, SAMPLE_RATE);
    write_tone_wav(&wav_b, SAMPLE_RATE / 2);
    let flac_a = tmp.path().join("ch0.flac");
    let flac_b = tmp.path().join("ch1.flac");
    let idx_a = export_audio_with_options(
        &[("One".into(), vec![wav_a])],
        "chapter",
        None,
        &flac_a,
        &cancel,
        &ExportOptions::default(),
    )
    .unwrap();
    let idx_b = export_audio_with_options(
        &[("Two".into(), vec![wav_b])],
        "chapter",
        None,
        &flac_b,
        &cancel,
        &ExportOptions::default(),
    )
    .unwrap();
    assert_eq!(idx_a.frame_count, u64::from(SAMPLE_RATE));
    assert_eq!(idx_b.frame_count, u64::from(SAMPLE_RATE / 2));

    let normal = tmp.path().join("book.m4b");
    let chapters = vec![
        ("Chapter 1".into(), vec![flac_a.clone()]),
        ("Chapter 2".into(), vec![flac_b.clone()]),
    ];
    let normal_idx = export_audio_with_options(
        &chapters,
        "Book",
        None,
        &normal,
        &cancel,
        &ExportOptions {
            bitrate_kbps: Some(64),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(normal_idx.frame_count, u64::from(SAMPLE_RATE) * 3 / 2);
    assert_eq!(normal_idx.chapters.len(), 2);

    let fast = tmp.path().join("fast.mp3");
    let fast_idx = export_audio_with_options(
        &chapters,
        "Book",
        None,
        &fast,
        &cancel,
        &ExportOptions {
            speed: 1.5,
            bitrate_kbps: Some(64),
            ..Default::default()
        },
    )
    .unwrap();
    let expected = f64::from(SAMPLE_RATE);
    assert!(
        (fast_idx.frame_count as f64 - expected).abs() < f64::from(SAMPLE_RATE) * 0.1,
        "got {} frames",
        fast_idx.frame_count
    );
    let faster = tmp.path().join("faster.mp3");
    let faster_idx = export_audio_with_options(
        &chapters,
        "Book",
        None,
        &faster,
        &cancel,
        &ExportOptions {
            speed: 2.5,
            bitrate_kbps: Some(128),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(faster_idx.frame_count < fast_idx.frame_count);

    for bad_opts in [
        ExportOptions {
            speed: 0.4,
            ..Default::default()
        },
        ExportOptions {
            bitrate_kbps: Some(16),
            ..Default::default()
        },
        ExportOptions {
            bitrate_kbps: Some(512),
            ..Default::default()
        },
    ] {
        assert!(
            export_audio_with_options(
                &chapters,
                "Book",
                None,
                &tmp.path().join("bad.mp3"),
                &cancel,
                &bad_opts,
            )
            .is_err()
        );
    }
}
