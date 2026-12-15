use reader_speech::{
    Device, Engine, TtsWorker, WorkerConfig, WorkerPool, available_engines, discover_engine_config,
    discover_workspace_root, shutdown_shared_worker, synthesize, validate_wav,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn find_test_python() -> PathBuf {
    if let Ok(root) = discover_workspace_root() {
        let candidates = [
            root.join(".venv/Scripts/python.exe"),
            root.join(".venv/bin/python"),
            root.join("runtime/venv/Scripts/python.exe"),
            root.join("runtime/venv/bin/python"),
        ];
        for c in candidates {
            if c.is_file() {
                return c;
            }
        }
    }
    PathBuf::from(if cfg!(windows) {
        "python.exe"
    } else {
        "python3"
    })
}

fn pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let Ok(out) = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        else {
            return false;
        };
        let text = String::from_utf8_lossy(&out.stdout);
        text.contains(&pid.to_string())
    }
    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .is_ok_and(|s| s.success())
    }
}

fn wait_for_marker(path: &Path, timeout: Duration) -> (u32, u32) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(text) = fs::read_to_string(path) {
            let trimmed = text.trim();
            if let Some((a, b)) = trimmed.split_once(',')
                && let (Ok(p1), Ok(p2)) = (a.parse::<u32>(), b.parse::<u32>())
            {
                return (p1, p2);
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("Timed out waiting for marker file {}", path.display());
}

fn wait_until_dead(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !pid_alive(pid) {
            return true;
        }
        thread::sleep(Duration::from_millis(30));
    }
    !pid_alive(pid)
}

fn write_fake_worker(dir: &Path) -> (PathBuf, PathBuf) {
    let model_dir = dir.join("fake-model");
    fs::create_dir_all(&model_dir).unwrap();
    let script = dir.join("fake_tts_worker.py");
    fs::write(
        &script,
        r#"
import json, os, struct, subprocess, sys, time, wave
from pathlib import Path

VOICES = [
    {"id": "v_emo", "label": "Happy Variant", "language": "en-US", "base_voice_id": "v_base", "emotion": "happy"},
    {"id": "v_base", "label": "Base Voice", "language": "en-US"},
    {"id": "v_vi", "label": "Vietnamese Voice", "language": "vi-VN"},
]

def reply(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def write_pcm_wav(path_str, amp):
    p = Path(path_str)
    p.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(p), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(24000)
        wf.writeframes(struct.pack("<240h", *([amp] * 240)))

def hold_with_child(marker_env):
    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
    marker = os.environ.get(marker_env, "")
    if marker:
        Path(marker).write_text(f"{os.getpid()},{child.pid}", encoding="utf-8")
    time.sleep(30)

for line in sys.stdin:
    req = json.loads(line)
    cmd = req.get("command")
    if cmd == "load":
        log = os.environ.get("TEST_LOAD_LOG", "")
        if log:
            with open(log, "a", encoding="utf-8") as fh:
                fh.write(f"{os.getpid()}\n")
        if os.environ.get("TEST_HOLD_LOAD") == "1":
            hold_with_child("TEST_LOAD_MARKER")
        reply({"ok": True, "result": {"sample_rate": 24000, "device": req["device"], "voices": VOICES}})
    elif cmd == "voices":
        reply({"ok": True, "result": VOICES})
    elif cmd == "synthesize":
        mode = os.environ.get("TEST_SYNTH_MODE", "ok")
        if mode == "error":
            reply({"ok": False, "error_type": "ValueError", "error": "simulated worker error"})
            continue
        if mode == "bad_json":
            sys.stdout.write("{not-valid-json\n")
            sys.stdout.flush()
            continue
        if mode == "crash":
            sys.stderr.write("fatal worker crash diagnostics\n")
            sys.stderr.flush()
            sys.exit(2)
        if mode == "silent":
            write_pcm_wav(req["output_path"], 0)
            reply({"ok": True, "result": {"output_path": req["output_path"], "sample_rate": 24000}})
            continue
        if mode == "garbage":
            Path(req["output_path"]).write_bytes(b"NOT_A_WAV_FILE_12345")
            reply({"ok": True, "result": {"output_path": req["output_path"], "sample_rate": 24000}})
            continue
        if mode == "hold":
            hold_with_child("TEST_SYNTH_MARKER")
        if mode == "sleep":
            Path(os.environ["TEST_TIMEOUT_MARKER"]).write_text("synthesizing", encoding="utf-8")
            time.sleep(30)
        voice_log = os.environ.get("TEST_VOICE_LOG", "")
        if voice_log:
            with open(voice_log, "a", encoding="utf-8") as fh:
                fh.write(f"{req['voice_id']}\n")
        write_pcm_wav(req["output_path"], 1200)
        reply({"ok": True, "result": {"output_path": req["output_path"], "sample_rate": 24000}})
    elif cmd == "close":
        reply({"ok": True, "result": None})
        break
"#,
    )
    .unwrap();
    (script, model_dir)
}

#[test]
fn fake_worker_failure_modes_and_wav_protection() {
    let tmp = TempDir::new().unwrap();
    let (script, model_dir) = write_fake_worker(tmp.path());
    let python = find_test_python();
    let cancel = AtomicBool::new(false);

    // 1. Worker error reply
    let mut cfg = WorkerConfig::new(Engine::Espeak, &python, &script, &model_dir);
    cfg.env.push(("TEST_SYNTH_MODE".into(), "error".into()));
    let mut worker = TtsWorker::spawn(cfg, &cancel).unwrap();
    let dst = tmp.path().join("out_err.wav");
    let err = worker
        .synthesize("en", "", "Hello", &dst, &cancel)
        .unwrap_err()
        .to_string();
    assert!(err.contains("simulated worker error"), "got: {err}");
    assert!(!dst.exists());
    assert!(worker.is_alive());
    worker.close().unwrap();

    // 2. Silent WAV is rejected and preserves any pre-existing destination file
    let mut cfg = WorkerConfig::new(Engine::Espeak, &python, &script, &model_dir);
    cfg.env.push(("TEST_SYNTH_MODE".into(), "silent".into()));
    let mut worker = TtsWorker::spawn(cfg, &cancel).unwrap();
    let existing = tmp.path().join("existing.wav");
    fs::write(&existing, b"keep-existing-bytes").unwrap();
    let err = worker
        .synthesize("en", "", "Hello", &existing, &cancel)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("invalid WAV") || err.contains("silent"),
        "got: {err}"
    );
    assert_eq!(fs::read(&existing).unwrap(), b"keep-existing-bytes");
    worker.close().unwrap();

    // 3. Garbage non-WAV output is rejected
    let mut cfg = WorkerConfig::new(Engine::Espeak, &python, &script, &model_dir);
    cfg.env.push(("TEST_SYNTH_MODE".into(), "garbage".into()));
    let mut worker = TtsWorker::spawn(cfg, &cancel).unwrap();
    let dst_garbage = tmp.path().join("out_garbage.wav");
    assert!(
        worker
            .synthesize("en", "", "Hello", &dst_garbage, &cancel)
            .is_err()
    );
    assert!(!dst_garbage.exists());
    worker.close().unwrap();

    // 4. Invalid JSON terminates worker cleanly
    let mut cfg = WorkerConfig::new(Engine::Espeak, &python, &script, &model_dir);
    cfg.env.push(("TEST_SYNTH_MODE".into(), "bad_json".into()));
    let mut worker = TtsWorker::spawn(cfg, &cancel).unwrap();
    let err = worker
        .synthesize("en", "", "Hello", &tmp.path().join("bad.wav"), &cancel)
        .unwrap_err()
        .to_string();
    assert!(err.contains("invalid JSON"), "got: {err}");
    assert!(!worker.is_alive());

    // 5. Unexpected worker crash reports stderr diagnostics
    let mut cfg = WorkerConfig::new(Engine::Espeak, &python, &script, &model_dir);
    cfg.env.push(("TEST_SYNTH_MODE".into(), "crash".into()));
    let mut worker = TtsWorker::spawn(cfg, &cancel).unwrap();
    let err = worker
        .synthesize("en", "", "Hello", &tmp.path().join("crash.wav"), &cancel)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("fatal worker crash diagnostics"),
        "expected stderr diagnostics in error, got: {err}"
    );
    assert!(!worker.is_alive());
}

#[test]
fn fake_worker_cancel_during_load_and_synthesize_kills_process_tree() {
    let tmp = TempDir::new().unwrap();
    let (script, model_dir) = write_fake_worker(tmp.path());
    let python = find_test_python();

    // Cancel during load
    let load_marker = tmp.path().join("load_marker.txt");
    let mut cfg_load = WorkerConfig::new(Engine::Espeak, &python, &script, &model_dir);
    cfg_load.env.push(("TEST_HOLD_LOAD".into(), "1".into()));
    cfg_load.env.push((
        "TEST_LOAD_MARKER".into(),
        load_marker.to_string_lossy().into_owned(),
    ));

    let cancel_load = Arc::new(AtomicBool::new(false));
    let cancel_trigger = Arc::clone(&cancel_load);
    let marker_clone = load_marker.clone();
    let watcher = thread::spawn(move || {
        let pids = wait_for_marker(&marker_clone, Duration::from_secs(10));
        cancel_trigger.store(true, Ordering::Release);
        pids
    });

    let started = Instant::now();
    let res = TtsWorker::spawn(cfg_load, &cancel_load);
    assert!(res.is_err());
    assert!(started.elapsed() < Duration::from_secs(5));
    let (worker_pid, child_pid) = watcher.join().unwrap();
    assert!(wait_until_dead(worker_pid, Duration::from_secs(5)));
    assert!(wait_until_dead(child_pid, Duration::from_secs(5)));

    // Cancel during synthesize
    let synth_marker = tmp.path().join("synth_marker.txt");
    let mut cfg_synth = WorkerConfig::new(Engine::Espeak, &python, &script, &model_dir);
    cfg_synth
        .env
        .push(("TEST_SYNTH_MODE".into(), "hold".into()));
    cfg_synth.env.push((
        "TEST_SYNTH_MARKER".into(),
        synth_marker.to_string_lossy().into_owned(),
    ));

    let cancel_synth = Arc::new(AtomicBool::new(false));
    let mut worker = TtsWorker::spawn(cfg_synth, &cancel_synth).unwrap();

    let cancel_trigger = Arc::clone(&cancel_synth);
    let marker_clone = synth_marker.clone();
    let watcher = thread::spawn(move || {
        let pids = wait_for_marker(&marker_clone, Duration::from_secs(10));
        cancel_trigger.store(true, Ordering::Release);
        pids
    });

    let started = Instant::now();
    let res = worker.synthesize("en", "", "Hello", &tmp.path().join("c.wav"), &cancel_synth);
    assert!(res.is_err());
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(!worker.is_alive());
    let (worker_pid, child_pid) = watcher.join().unwrap();
    assert!(wait_until_dead(worker_pid, Duration::from_secs(5)));
    assert!(wait_until_dead(child_pid, Duration::from_secs(5)));
}

#[test]
fn fake_worker_timeout_terminates_worker() {
    let tmp = TempDir::new().unwrap();
    let (script, model_dir) = write_fake_worker(tmp.path());
    let python = find_test_python();
    let cancel = AtomicBool::new(false);

    let mut cfg = WorkerConfig::new(Engine::Espeak, &python, &script, &model_dir);
    // The worker uses the same deadline for cold Python startup and synthesis.
    // Leave enough room for a cold interpreter under concurrent CPU tests.
    cfg.timeout = Duration::from_secs(6);
    let marker = tmp.path().join("synthesis-started.txt");
    cfg.env.push((
        "TEST_TIMEOUT_MARKER".into(),
        marker.to_string_lossy().into_owned(),
    ));
    cfg.env.push(("TEST_SYNTH_MODE".into(), "sleep".into()));

    let mut worker = TtsWorker::spawn(cfg, &cancel).unwrap();
    let pid = worker.pid().unwrap();
    let err = worker
        .synthesize("en", "", "Hello", &tmp.path().join("timeout.wav"), &cancel)
        .unwrap_err()
        .to_string();
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "synthesizing");
    assert!(err.contains("timed out"), "got: {err}");
    assert!(!worker.is_alive());
    assert!(wait_until_dead(pid, Duration::from_secs(5)));
}

#[test]
fn fake_worker_pool_reuses_worker_and_selects_default_base_voice() {
    let tmp = TempDir::new().unwrap();
    let (script, model_dir) = write_fake_worker(tmp.path());
    let python = find_test_python();
    let cancel = AtomicBool::new(false);

    let load_log = tmp.path().join("loads.log");
    let voice_log = tmp.path().join("voices.log");
    let mut cfg = WorkerConfig::new(Engine::Espeak, &python, &script, &model_dir);
    cfg.env.push((
        "TEST_LOAD_LOG".into(),
        load_log.to_string_lossy().into_owned(),
    ));
    cfg.env.push((
        "TEST_VOICE_LOG".into(),
        voice_log.to_string_lossy().into_owned(),
    ));

    let pool = WorkerPool::new();
    let out1 = tmp.path().join("one.wav");
    let out2 = tmp.path().join("two.wav");

    pool.synthesize_with_config(cfg.clone(), "en", "", "First", &out1, &cancel)
        .unwrap();
    let pid1 = pool.active_worker_pid().unwrap();

    pool.synthesize_with_config(cfg.clone(), "en", "", "Second", &out2, &cancel)
        .unwrap();
    let pid2 = pool.active_worker_pid().unwrap();

    assert_eq!(pid1, pid2, "WorkerPool should reuse the loaded worker");
    assert!(validate_wav(&out1).is_ok());
    assert!(validate_wav(&out2).is_ok());

    let loads = fs::read_to_string(&load_log).unwrap();
    assert_eq!(loads.lines().count(), 1);

    // Default voice selection must prefer base voice ("v_base") over emotion variant ("v_emo").
    let used_voices = fs::read_to_string(&voice_log).unwrap();
    assert_eq!(
        used_voices.lines().collect::<Vec<_>>(),
        vec!["v_base", "v_base"]
    );

    // Language mismatch error leaves worker healthy in pool.
    let err = pool
        .synthesize_with_config(
            cfg.clone(),
            "vi",
            "v_base",
            "Mismatch",
            &tmp.path().join("m.wav"),
            &cancel,
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("does not support language"), "got: {err}");
    assert_eq!(pool.active_worker_pid(), Some(pid1));

    // Config change cleanly closes old worker and starts new one.
    let mut cfg2 = cfg;
    cfg2.env.push(("TEST_EXTRA".into(), "2".into()));
    let out3 = tmp.path().join("three.wav");
    pool.synthesize_with_config(cfg2, "vi", "", "Xin chao", &out3, &cancel)
        .unwrap();
    let pid3 = pool.active_worker_pid().unwrap();
    assert_ne!(pid3, pid1);
    assert!(wait_until_dead(pid1, Duration::from_secs(5)));

    pool.shutdown();
    assert!(pool.active_worker_pid().is_none());
    assert!(wait_until_dead(pid3, Duration::from_secs(5)));
}

#[test]
fn real_local_models_cpu_offline_vi_and_en() {
    let root = discover_workspace_root().unwrap();
    let engines = available_engines();

    if root.join("runtime/models/eSpeakNG").is_dir() {
        assert!(
            engines.iter().any(|e| e == "espeak"),
            "Expected eSpeak NG to be auto-discovered in {engines:?}"
        );
    }
    if root.join("runtime/models/VieNeu-v3-Turbo-Cuong").is_dir() {
        assert!(
            engines.iter().any(|e| e == "vieneu"),
            "Expected VieNeu to be auto-discovered in {engines:?}"
        );
    }

    let tmp = TempDir::new().unwrap();
    let cancel = AtomicBool::new(false);

    if engines.iter().any(|e| e == "espeak") {
        // Test reusable TtsWorker directly with eSpeak NG on English CPU offline.
        let cfg = discover_engine_config(Engine::Espeak).unwrap();
        assert_eq!(cfg.device, Device::Cpu);
        let mut worker = TtsWorker::spawn(cfg, &cancel).unwrap();
        let pid = worker.pid().unwrap();
        assert!(!worker.voices_for_language("en").is_empty());

        let direct_wav = tmp.path().join("espeak_direct.wav");
        let res = worker
            .synthesize(
                "en",
                "",
                "Short synthetic English speech verification.",
                &direct_wav,
                &cancel,
            )
            .unwrap();
        assert_eq!(res.wav_info.channels, 1);
        assert!(res.wav_info.frame_count > 0);
        assert_eq!(worker.pid(), Some(pid));
        worker.close().unwrap();
        assert!(wait_until_dead(pid, Duration::from_secs(5)));

        // Test simple API `synthesize` + shared worker reuse for English.
        let en1 = tmp.path().join("simple_en_1.wav");
        let en2 = tmp.path().join("simple_en_2.wav");
        synthesize(
            "espeak",
            "en",
            "",
            "Hello from native speech synthesis.",
            &en1,
            &cancel,
        )
        .unwrap();
        synthesize(
            "espeak",
            "en",
            "",
            "Reusing loaded English worker.",
            &en2,
            &cancel,
        )
        .unwrap();
        assert!(validate_wav(&en1).unwrap().frame_count > 0);
        assert!(validate_wav(&en2).unwrap().frame_count > 0);
    }

    if engines.iter().any(|e| e == "vieneu") {
        // Test simple API `synthesize` + shared worker reuse for Vietnamese on CPU offline.
        let vi1 = tmp.path().join("simple_vi_1.wav");
        let vi2 = tmp.path().join("simple_vi_2.wav");
        synthesize(
            "vieneu",
            "vi",
            "",
            "Xin chào từ hệ thống đọc truyện ngoại tuyến.",
            &vi1,
            &cancel,
        )
        .unwrap();
        synthesize(
            "vieneu",
            "vi",
            "",
            "Kiểm tra dùng lại tiến trình giọng đọc tiếng Việt.",
            &vi2,
            &cancel,
        )
        .unwrap();
        let info1 = validate_wav(&vi1).unwrap();
        let info2 = validate_wav(&vi2).unwrap();
        assert_eq!(info1.channels, 1);
        assert!(info1.sample_rate >= 16_000);
        assert!(info1.frame_count > 0);
        assert!(info2.frame_count > 0);
    }

    // Pre-cancelled synthesize must abort immediately without creating output.
    let cancelled_out = tmp.path().join("cancelled.wav");
    cancel.store(true, Ordering::Release);
    let cancel_err = synthesize(
        "espeak",
        "en",
        "",
        "Should not run",
        &cancelled_out,
        &cancel,
    );
    assert!(cancel_err.is_err());
    assert!(!cancelled_out.exists());

    shutdown_shared_worker();
}
