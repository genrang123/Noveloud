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
    let segment = pcm::Segment::File(&path);
    assert_eq!(segment.quiet_edge(720, false, &cancel).unwrap(), 480);
    assert_eq!(segment.quiet_edge(720, true, &cancel).unwrap(), 240);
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
    let segment = decode(&missing, &wav, Some("wav"), &pcm, None, &cancel).unwrap();
    assert!(!pcm.exists());
    let mut samples = Vec::new();
    segment.copy_to(&mut samples, &cancel).unwrap();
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

fn api_wav(mut worker: Vec<u8>) -> Vec<u8> {
    // LIST/INFO from the bundled FFmpeg used by jobs/api.rs::decode.
    worker.splice(36..36, *b"LIST\x1a\0\0\0INFOISFT\x0e\0\0\0Lavf63.16.100\0");
    let size = worker.len() as u32 - 8;
    worker[4..8].copy_from_slice(&size.to_le_bytes());
    worker
}

#[test]
fn api_wav_copies_all_samples_only_for_unfiltered_segments() {
    let tmp = sandbox();
    let wav = tmp.path().join("api.wav");
    let pcm = tmp.path().join("segment.pcm");
    let missing = AudioTools {
        ffmpeg: tmp.path().join("missing-ffmpeg"),
        ..Default::default()
    };
    write_tone_wav(&wav, 48_001);
    let mut bytes = api_wav(fs::read(&wav).unwrap());
    fs::write(&wav, &bytes).unwrap();
    let cancel = AtomicBool::new(true);
    let err = decode(&missing, &wav, Some("wav"), &pcm, None, &cancel).unwrap_err();
    assert!(err.to_string().contains("cancelled"));
    assert!(!pcm.exists());
    cancel.store(false, Ordering::Release);
    let segment = decode(&missing, &wav, Some("wav"), &pcm, None, &cancel).unwrap();
    assert!(!pcm.exists());
    let mut samples = Vec::new();
    segment.copy_to(&mut samples, &cancel).unwrap();
    assert_eq!(samples, &bytes[78..]);
    assert!(decode(&missing, &wav, None, &pcm, None, &cancel).is_err());
    assert!(decode(&missing, &wav, Some("wav"), &pcm, Some("anull"), &cancel).is_err());
    let tools = AudioTools::default();
    decode(&tools, &wav, None, &pcm, None, &cancel).unwrap();
    assert_eq!(fs::read(&pcm).unwrap(), samples);

    // A different but valid software tag must still be decoded by FFmpeg.
    bytes[56..60].copy_from_slice(b"Test");
    fs::write(&wav, bytes).unwrap();
    assert!(decode(&missing, &wav, Some("wav"), &pcm, None, &cancel).is_err());
    decode(&tools, &wav, Some("wav"), &pcm, None, &cancel).unwrap();
    assert_eq!(fs::read(&pcm).unwrap(), samples);
}

#[test]
fn direct_wav_requires_exact_header_and_complete_nonempty_frames() {
    let tmp = sandbox();
    let wav = tmp.path().join("segment.wav");
    let output = tmp.path().join("segment.pcm");
    let cancel = AtomicBool::new(false);
    write_tone_wav(&wav, 2);
    let worker = fs::read(&wav).unwrap();
    let api = api_wav(worker.clone());
    let check_fallback = |bytes: &[u8]| {
        fs::write(&wav, bytes).unwrap();
        assert!(
            pcm::try_read_pcm_wav(&wav, &output, &cancel)
                .unwrap()
                .is_none()
        );
        assert!(!output.exists());
    };
    for (valid, header) in [(worker, 44), (api, 78)] {
        for offset in 0..header {
            let mut changed = valid.clone();
            changed[offset] ^= 1;
            check_fallback(&changed);
        }
        let mut truncated = valid[..header - 2].to_vec();
        let riff = truncated.len() as u32 - 8;
        truncated[4..8].copy_from_slice(&riff.to_le_bytes());
        check_fallback(&truncated);
        check_fallback(&valid[..20]);
        check_fallback(&valid[..header + 2]);
        check_fallback(&[&valid[..], &[0, 0]].concat());
        for bytes in [0u32, 3, u32::MAX - 1] {
            let mut changed = valid.clone();
            let riff = bytes.wrapping_add(header as u32 - 8);
            changed[4..8].copy_from_slice(&riff.to_le_bytes());
            changed[header - 4..header].copy_from_slice(&bytes.to_le_bytes());
            changed.truncate(header + bytes.min(4) as usize);
            check_fallback(&changed);
        }
    }
}

#[test]
fn wav_payload_limit_keeps_long_clips_on_disk_and_preserves_quiet_edges() {
    let tmp = sandbox();
    let wav = tmp.path().join("input.wav");
    let scratch = tmp.path().join("segment.pcm");
    let cancel = AtomicBool::new(false);
    // The cap is on PCM bytes, excluding both supported headers.
    for frames in [524_288, 524_289] {
        write_tone_wav(&wav, frames);
        let mut worker = fs::read(&wav).unwrap();
        worker[44..44 + 480].fill(0);
        let end = worker.len();
        worker[end - 960..].fill(0);
        let api = api_wav(worker.clone());
        for input in [&worker, &api] {
            fs::write(&wav, input).unwrap();
            let segment = pcm::try_read_pcm_wav(&wav, &scratch, &cancel)
                .unwrap()
                .unwrap();
            assert_eq!(scratch.exists(), frames > 524_288);
            let stats = segment.scan(&cancel).unwrap();
            assert!(stats.audible);
            assert_eq!(stats.frames, u64::from(frames));
            assert_eq!(segment.quiet_edge(720, false, &cancel).unwrap(), 240);
            assert_eq!(segment.quiet_edge(720, true, &cancel).unwrap(), 480);
            let mut copied = Vec::new();
            segment.copy_to(&mut copied, &cancel).unwrap();
            assert_eq!(copied, &worker[44..]);
            if scratch.exists() {
                fs::remove_file(&scratch).unwrap();
            }
        }
    }
}

#[test]
fn flac_join_switches_between_buffered_and_file_segments_without_shifting_cues() {
    let tmp = sandbox();
    let short = tmp.path().join("short.wav");
    let long = tmp.path().join("long.wav");
    let dest = tmp.path().join("book.flac");
    let raw = tmp.path().join("decoded.pcm");
    let cancel = AtomicBool::new(false);
    write_tone_wav(&short, 4800);
    write_tone_wav(&long, 528_000); // 22 s, over the buffer limit.
    let mut a = api_wav(fs::read(&short).unwrap());
    let tail = a.len() - 960;
    a[tail..].fill(0); // 20 ms quiet tail
    let mut b = fs::read(&long).unwrap();
    b[44..44 + 480].fill(0); // 10 ms quiet head
    fs::write(&short, &a).unwrap();
    fs::write(&long, &b).unwrap();
    let chapters = [
        ("A".into(), vec![short.clone(), long]),
        ("B".into(), vec![short]),
    ];
    let options = ExportOptions {
        pauses_ms: vec![vec![100], vec![]],
        silence_ms: vec![vec![10, 30], vec![0]],
        ..Default::default()
    };
    let idx = export_audio_with_options(&chapters, "Book", None, &dest, &cancel, &options).unwrap();
    // 100 ms target minus both natural edges leaves 70 ms, including 10 ms explicit.
    assert_eq!(idx.cues[1].start_frame, 6480);
    assert_eq!(idx.cues[1].end_frame, 534_480);
    assert_eq!(idx.chapters[0].end_frame, 535_200);
    assert_eq!(idx.chapters[1].start_frame, 535_200);
    assert_eq!(idx.cues[2].start_frame, 535_200);
    assert_eq!(idx.frame_count, 540_000);
    decode(&options.tools, &dest, None, &raw, None, &cancel).unwrap();
    let mut expected = a[78..].to_vec();
    expected.resize(6480 * 2, 0);
    expected.extend_from_slice(&b[44..]);
    expected.resize(535_200 * 2, 0);
    expected.extend_from_slice(&a[78..]);
    assert!(fs::read(raw).unwrap() == expected);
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

#[test]
fn pinned_ffmpeg_manifest_matches_expected_layout() {
    let ff = ToolKind::Ffmpeg.pinned_spec();
    let fp = ToolKind::Ffprobe.pinned_spec();
    assert_eq!(ff.payload_path, "ffmpeg/ffmpeg.exe");
    assert_eq!(fp.payload_path, "ffmpeg/ffprobe.exe");
    assert!(ff.size > 0 && fp.size > 0);
    assert!(
        ff.sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    );
    assert!(
        fp.sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    );
}

#[test]
fn release_lookup_uses_bundled_absolute_paths_and_ignores_path() {
    let tmp = sandbox();
    let app_dir = tmp.path().join("app");
    let path_bin = tmp.path().join("path-bin");
    fs::create_dir_all(&app_dir).unwrap();
    fs::create_dir_all(&path_bin).unwrap();
    fs::write(path_bin.join(ToolKind::Ffmpeg.exe_name()), b"path-ffmpeg").unwrap();
    fs::write(path_bin.join(ToolKind::Ffprobe.exe_name()), b"path-ffprobe").unwrap();

    let tools = resolve_tools(Some(&app_dir), true, Some(path_bin.as_os_str()));
    assert_eq!(tools.ffmpeg, bundled_tool_path(&app_dir, ToolKind::Ffmpeg));
    assert_eq!(
        tools.ffprobe,
        bundled_tool_path(&app_dir, ToolKind::Ffprobe)
    );
    assert!(tools.ffmpeg.is_absolute());
    assert!(tools.ffprobe.is_absolute());

    let missing_app = resolve_tools(None, true, Some(path_bin.as_os_str()));
    assert!(missing_app.verify_both().is_err());
}

#[test]
fn dev_lookup_resolves_trusted_path_skips_relative_and_prefers_bundled_dir() {
    let tmp = sandbox();
    let app_dir = tmp.path().join("dev-app");
    let path_bin = tmp.path().join("trusted-bin");
    fs::create_dir_all(&app_dir).unwrap();
    fs::create_dir_all(&path_bin).unwrap();
    let expected_ff = path_bin.join(ToolKind::Ffmpeg.exe_name());
    let expected_fp = path_bin.join(ToolKind::Ffprobe.exe_name());
    fs::write(&expected_ff, b"dev-ffmpeg").unwrap();
    fs::write(&expected_fp, b"dev-ffprobe").unwrap();

    let joined_path = std::env::join_paths([
        PathBuf::from("."),
        PathBuf::from("relative-book-dir"),
        path_bin.clone(),
    ])
    .unwrap();
    let tools = resolve_tools(Some(&app_dir), false, Some(joined_path.as_os_str()));
    assert!(same_path(
        &tools.ffmpeg,
        &fs::canonicalize(&expected_ff).unwrap()
    ));
    assert!(same_path(
        &tools.ffprobe,
        &fs::canonicalize(&expected_fp).unwrap()
    ));

    // Empty PATH in dev must never fall back to bare relative names on Windows.
    let empty_path_tools = resolve_tools(Some(&app_dir), false, Some(OsStr::new("")));
    assert_eq!(
        empty_path_tools.ffmpeg,
        bundled_tool_path(&app_dir, ToolKind::Ffmpeg)
    );
    assert_eq!(
        empty_path_tools.ffprobe,
        bundled_tool_path(&app_dir, ToolKind::Ffprobe)
    );

    // If <app_dir>/ffmpeg exists in dev, do not silently fall back to PATH.
    fs::create_dir_all(bundled_dir(&app_dir)).unwrap();
    let bundled_pref = resolve_tools(Some(&app_dir), false, Some(joined_path.as_os_str()));
    assert_eq!(
        bundled_pref.ffmpeg,
        bundled_tool_path(&app_dir, ToolKind::Ffmpeg)
    );
    assert_eq!(
        bundled_pref.ffprobe,
        bundled_tool_path(&app_dir, ToolKind::Ffprobe)
    );
}

#[test]
fn bundled_verification_rejects_missing_tampered_outside_and_reparse_points() {
    let tmp = sandbox();
    let app_dir = tmp.path().join("app");
    let ff_dir = bundled_dir(&app_dir);
    let book_dir = tmp.path().join("book");
    fs::create_dir_all(&ff_dir).unwrap();
    fs::create_dir_all(&book_dir).unwrap();

    let fp_path = bundled_tool_path(&app_dir, ToolKind::Ffprobe);
    let payload = b"synthetic-ffprobe-binary-bytes";
    let expected_sha = format!("{:x}", Sha256::digest(payload));
    fs::write(&fp_path, payload).unwrap();

    let guard = verify_bundled_binary(
        &app_dir,
        &fp_path,
        ToolKind::Ffprobe,
        payload.len() as u64,
        &expected_sha,
    )
    .unwrap();
    #[cfg(windows)]
    {
        // FILE_SHARE_READ blocks concurrent write attempts while verified handle is held.
        assert!(File::options().write(true).open(&fp_path).is_err());
    }
    drop(guard);

    // 1-byte tamper preserving length -> SHA-256 mismatch.
    let mut tampered = payload.to_vec();
    tampered[0] ^= 0xFF;
    fs::write(&fp_path, &tampered).unwrap();
    let err = verify_bundled_binary(
        &app_dir,
        &fp_path,
        ToolKind::Ffprobe,
        payload.len() as u64,
        &expected_sha,
    )
    .unwrap_err();
    assert!(err.to_string().contains("SHA-256 mismatch"), "{err:#}");

    // Size mismatch.
    let mut extended = payload.to_vec();
    extended.push(b'!');
    fs::write(&fp_path, &extended).unwrap();
    let err = verify_bundled_binary(
        &app_dir,
        &fp_path,
        ToolKind::Ffprobe,
        payload.len() as u64,
        &expected_sha,
    )
    .unwrap_err();
    assert!(err.to_string().contains("size mismatch"), "{err:#}");

    // Missing ffprobe.exe.
    fs::remove_file(&fp_path).unwrap();
    assert!(
        verify_bundled_binary(
            &app_dir,
            &fp_path,
            ToolKind::Ffprobe,
            payload.len() as u64,
            &expected_sha,
        )
        .is_err()
    );

    // Fake binary in book directory is rejected as outside application ffmpeg dir.
    let fake_in_book = book_dir.join(ToolKind::Ffprobe.exe_name());
    fs::write(&fake_in_book, payload).unwrap();
    assert!(
        verify_bundled_binary(
            &app_dir,
            &fake_in_book,
            ToolKind::Ffprobe,
            payload.len() as u64,
            &expected_sha,
        )
        .is_err()
    );

    // Parent traversal path rejected.
    let traversal = ff_dir
        .join("..")
        .join("ffmpeg")
        .join(ToolKind::Ffprobe.exe_name());
    assert!(
        verify_bundled_binary(
            &app_dir,
            &traversal,
            ToolKind::Ffprobe,
            payload.len() as u64,
            &expected_sha,
        )
        .is_err()
    );

    // NTFS junction replacing <app_dir>/ffmpeg rejected.
    #[cfg(windows)]
    {
        fs::remove_dir_all(&ff_dir).unwrap();
        let target_dir = tmp.path().join("redirected-ffmpeg");
        fs::create_dir_all(&target_dir).unwrap();
        fs::write(target_dir.join(ToolKind::Ffprobe.exe_name()), payload).unwrap();
        let clean_app = clean_absolute(&fs::canonicalize(&app_dir).unwrap());
        let clean_ff_dir = bundled_dir(&clean_app);
        let clean_target = clean_absolute(&fs::canonicalize(&target_dir).unwrap());
        let status = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/j"])
            .arg(&clean_ff_dir)
            .arg(&clean_target)
            .status()
            .unwrap();
        assert!(status.success());
        let junc_result = verify_bundled_binary(
            &clean_app,
            &bundled_tool_path(&clean_app, ToolKind::Ffprobe),
            ToolKind::Ffprobe,
            payload.len() as u64,
            &expected_sha,
        );
        let _ = fs::remove_dir(&clean_ff_dir);
        let err = junc_result.unwrap_err();
        assert!(err.to_string().contains("reparse point"), "{err:#}");
    }
}

#[test]
fn explicit_overrides_allowed_and_unsafe_paths_rejected() {
    let tmp = sandbox();
    let custom = AudioTools {
        ffmpeg: tmp.path().join("custom-ffmpeg.exe"),
        ffprobe: tmp.path().join("custom-ffprobe.exe"),
        command_timeout: Duration::from_secs(30),
    };
    assert!(custom.verify_both().is_ok());

    let empty = AudioTools {
        ffmpeg: PathBuf::new(),
        ffprobe: tmp.path().join("custom-ffprobe.exe"),
        command_timeout: Duration::from_secs(30),
    };
    assert!(empty.verify_both().is_err());

    let nul = AudioTools {
        ffmpeg: PathBuf::from(r"C:\tools\ff\0mpeg.exe".replace(r"\0", "\0")),
        ffprobe: tmp.path().join("custom-ffprobe.exe"),
        command_timeout: Duration::from_secs(30),
    };
    assert!(nul.verify_both().is_err());

    #[cfg(windows)]
    {
        let bare = AudioTools {
            ffmpeg: PathBuf::from("ffmpeg"),
            ffprobe: PathBuf::from("ffprobe"),
            command_timeout: Duration::from_secs(30),
        };
        assert!(bare.verify_both().is_err());
    }
}

#[test]
#[ignore = "requires staged pinned FFmpeg and FFprobe"]
fn pinned_lgpl_binaries_verify_and_export_required_formats_when_present() {
    let staged = PathBuf::from(
        std::env::var_os("NOVELOUD_TEST_FFMPEG")
            .expect("Set NOVELOUD_TEST_FFMPEG to the staged binaries"),
    );
    let src_ff = staged.join("ffmpeg.exe");
    let src_fp = staged.join("ffprobe.exe");
    assert!(src_ff.is_file() && src_fp.is_file());

    let tmp = sandbox();
    let app_dir = tmp.path().join("packaged-app");
    let ff_dir = bundled_dir(&app_dir);
    let book_dir = tmp.path().join("book-folder");
    fs::create_dir_all(&ff_dir).unwrap();
    fs::create_dir_all(&book_dir).unwrap();

    let dst_ff = ff_dir.join("ffmpeg.exe");
    let dst_fp = ff_dir.join("ffprobe.exe");
    fs::hard_link(&src_ff, &dst_ff)
        .or_else(|_| fs::copy(&src_ff, &dst_ff).map(|_| ()))
        .unwrap();
    fs::hard_link(&src_fp, &dst_fp)
        .or_else(|_| fs::copy(&src_fp, &dst_fp).map(|_| ()))
        .unwrap();

    // Plant decoy executables in the book directory to ensure they are never consulted.
    fs::write(book_dir.join("ffmpeg.exe"), b"decoy-ffmpeg").unwrap();
    fs::write(book_dir.join("ffprobe.exe"), b"decoy-ffprobe").unwrap();

    let tools = AudioTools::verify_bundled_in(&app_dir).unwrap();
    assert!(same_path(&tools.ffmpeg, &dst_ff));
    assert!(same_path(&tools.ffprobe, &dst_fp));

    let cancel = AtomicBool::new(false);
    let wav = book_dir.join("input.wav");
    write_tone_wav(&wav, SAMPLE_RATE / 2);

    // Catch changes to the WAV header when upgrading the bundled FFmpeg.
    let api = book_dir.join("api.wav");
    let mut command = ffmpeg(&tools);
    command
        .arg("-i")
        .arg(&wav)
        .args(["-c:a", "pcm_s16le", "-f", "wav"])
        .arg(&api);
    run(&mut command, tools.command_timeout, &cancel).unwrap();
    assert!(matches!(
        pcm::try_read_pcm_wav(&api, &book_dir.join("api.pcm"), &cancel).unwrap(),
        Some(pcm::Segment::Buffered(_))
    ));

    let chapters = vec![("Chapter 1".into(), vec![wav])];
    for ext in ["mp3", "m4b", "flac", "ogg", "webm", "wav"] {
        let dest = book_dir.join(format!("pinned.{ext}"));
        let opts = ExportOptions {
            tools: tools.clone(),
            ..Default::default()
        };
        let index =
            export_audio_with_options(&chapters, "Pinned Book", None, &dest, &cancel, &opts)
                .unwrap();
        assert_eq!(index.frame_count, u64::from(SAMPLE_RATE / 2));
        let info = tools.verify(&dest, tmp.path(), &cancel).unwrap();
        assert_eq!(info.sample_rate, SAMPLE_RATE);
    }

    // Tampered bundled ffprobe.exe must be rejected by verify_bundled_in.
    fs::remove_file(&dst_fp).unwrap();
    fs::write(&dst_fp, b"tampered-ffprobe").unwrap();
    assert!(AudioTools::verify_bundled_in(&app_dir).is_err());
}
