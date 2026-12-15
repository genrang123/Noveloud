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
    let metadata = ffmetadata("Book", &chapters);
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
