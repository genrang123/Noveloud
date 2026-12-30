use anyhow::{Result, bail};
use reader_speech::{
    CreateUserPresetRequest, CreateVoiceRequest, Engine, NoExternalLocks, PresetKind,
    PresetLockCheck, PresetLockStatus, PresetMutationOp, PresetOrigin, PresetStore, TtsWorker,
    UpdateUserPresetRequest, Voice, VoiceEmotion, VoiceInUseRegistry, WorkerConfig,
    discover_kana_python, prepare_espeak_japanese_text, prepare_espeak_japanese_text_with_python,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

mod support;
use support::find_test_python;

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
        String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
    }
    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .is_ok_and(|s| s.success())
    }
}

fn wait_until_dead(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !pid_alive(pid) {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    !pid_alive(pid)
}

fn build_pcm16_wav(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let riff_size = 4 + (8 + 16) + (8 + data_len);
    let mut out = Vec::with_capacity((riff_size + 8) as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

fn write_test_wav(path: &Path, amplitude: i16) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, build_pcm16_wav(&vec![amplitude; 240], 24_000)).unwrap();
}

fn write_fake_omni_worker(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let model_dir = dir.join("fake-omni-model");
    let voice_dir = dir.join("fake-omni-voices");
    fs::create_dir_all(&model_dir).unwrap();
    fs::create_dir_all(&voice_dir).unwrap();
    let script = dir.join("fake_omni_worker.py");
    fs::write(
        &script,
        r#"
import json, os, struct, subprocess, sys, time, wave
from pathlib import Path

CATALOG = json.loads(os.environ.get("TEST_CATALOG", "{}"))
VOICES = CATALOG.get("initial", [])
VOICE_DIR = None
COUNTER = 0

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

for line in sys.stdin:
    req = json.loads(line)
    cmd = req.get("command")
    if cmd == "load":
        if req.get("voice_dir"):
            VOICE_DIR = Path(req["voice_dir"])
            VOICE_DIR.mkdir(parents=True, exist_ok=True)
        reply({
            "ok": True,
            "result": {
                "sample_rate": 24000,
                "device": req["device"],
                "voices": VOICES,
                "supports_voices_refresh": req["engine"] == "omnivoice",
            },
        })
    elif cmd == "voices":
        if "refresh" in CATALOG:
            # Scripted tests reject any unexpected extra refresh.
            reply(CATALOG["refresh"].pop(0))
        else:
            reply({"ok": True, "result": VOICES})
    elif cmd == "create_voice":
        create_log = os.environ.get("TEST_CREATE_LOG", "")
        if create_log:
            with open(create_log, "a", encoding="utf-8") as fh:
                fh.write(json.dumps(req) + "\n")
        mode = os.environ.get("TEST_CREATE_MODE", "ok")
        if mode == "missing_preview":
            missing_wav = VOICE_DIR / "missing" / "reference.wav"
            reply({
                "ok": True,
                "result": {
                    "voice": {
                        "id": "v_missing",
                        "label": req["label"],
                        "language": req["language"],
                    },
                    "preview": str(missing_wav),
                },
            })
            continue
        if mode == "silent_preview":
            silent_wav = VOICE_DIR / "silent" / "reference.wav"
            write_pcm_wav(silent_wav, 0)
            reply({
                "ok": True,
                "result": {
                    "voice": {
                        "id": "v_silent",
                        "label": req["label"],
                        "language": req["language"],
                    },
                    "preview": str(silent_wav),
                },
            })
            continue
        if mode == "hold":
            child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
            marker = os.environ.get("TEST_CREATE_MARKER", "")
            if marker:
                Path(marker).write_text(f"{os.getpid()},{child.pid}", encoding="utf-8")
            time.sleep(30)
            continue
        COUNTER += 1
        vid = f"voice_{COUNTER}"
        preview_path = VOICE_DIR / vid / "reference.wav"
        write_pcm_wav(preview_path, 1500)
        voice_entry = {
            "id": vid,
            "label": (
                f"{req['label']} [{req['emotion']}]"
                if req.get("emotion")
                else req["label"]
            ),
            "language": req["language"],
            "description": req.get("instruct", ""),
            "sample_text": req["text"],
            "preview": str(preview_path),
            "base_voice_id": req.get("base_voice_id", ""),
            "emotion": req.get("emotion", ""),
        }
        if "supported_languages" in req:
            voice_entry["supported_languages"] = req["supported_languages"]
        VOICES.append(voice_entry)
        reply({"ok": True, "result": {"voice": voice_entry, "preview": str(preview_path)}})
    elif cmd == "synthesize":
        write_pcm_wav(req["output_path"], 1200)
        reply({"ok": True, "result": {"output_path": req["output_path"], "sample_rate": 24000}})
    elif cmd == "close":
        reply({"ok": True, "result": None})
        break
"#,
    )
    .unwrap();
    (script, model_dir, voice_dir)
}

#[test]
fn explicit_voice_lookup_tracks_refreshes_and_preserves_the_last_valid_catalog() -> Result<()> {
    let tmp = TempDir::new()?;
    let (script, model, voices) = write_fake_omni_worker(tmp.path());
    let cancel = AtomicBool::new(false);
    let mut cfg = WorkerConfig::new(Engine::OmniVoice, find_test_python(), script, model);
    cfg.voice_dir = Some(voices);
    let catalog = serde_json::json!({
        "initial": [
            {"id": "old", "label": "Old", "language": "en"},
            {"id": "same", "label": "First", "language": "vi", "supported_languages": ["vi", "fr"]},
            {"id": "same", "label": "Second", "language": "en"}
        ],
        "refresh": [
            {"ok": false, "error": "refresh failed"},
            {"ok": true, "result": [{"id": "new", "label": "New", "language": "en"}, {}]},
            {"ok": true, "result": [
                {"id": "same", "label": "Changed", "language": "en"},
                {"id": "new", "label": "New", "language": "en"}
            ]},
            {"ok": true, "result": []}
        ]
    });
    cfg.env.push(("TEST_CATALOG".into(), catalog.to_string()));
    let mut worker = TtsWorker::spawn(cfg, &cancel)?;
    let initial = worker.voices().to_vec();
    assert_eq!(worker.resolve_voice(" same ", " fr ", &cancel)?, initial[1]);
    let err = worker.resolve_voice("same", "en", &cancel).unwrap_err();
    assert!(err.to_string().contains("does not support language"));
    assert_eq!(worker.resolve_voice("", "en", &cancel)?, initial[0]);

    // A miss retries once. Neither a worker error nor an invalid row publishes a partial catalog.
    for message in ["refresh failed", "missing id"] {
        let err = worker.resolve_voice("new", "en", &cancel).unwrap_err();
        assert!(err.to_string().contains(message), "{err}");
        assert_eq!(worker.voices(), initial);
        assert_eq!(worker.resolve_voice("same", "vi", &cancel)?, initial[1]);
    }
    assert_eq!(worker.resolve_voice("new", "en", &cancel)?.label, "New");
    assert_eq!(
        worker.resolve_voice("same", "en", &cancel)?.label,
        "Changed"
    );
    let err = worker.resolve_voice("old", "en", &cancel).unwrap_err();
    assert!(err.to_string().contains("Unknown voice"));
    assert!(worker.voices().is_empty());
    worker.close()
}

#[test]
fn explicit_voice_lookup_sees_replaced_and_appended_voices_without_refresh() -> Result<()> {
    let tmp = TempDir::new()?;
    let (script, model, voices) = write_fake_omni_worker(tmp.path());
    let cancel = AtomicBool::new(false);
    let mut cfg = WorkerConfig::new(Engine::OmniVoice, find_test_python(), script, model);
    cfg.voice_dir = Some(voices);
    let catalog = serde_json::json!({
        "initial": [{"id": "voice_1", "label": "Old", "language": "vi"}],
        "refresh": []
    });
    cfg.env.push(("TEST_CATALOG".into(), catalog.to_string()));
    let mut worker = TtsWorker::spawn(cfg, &cancel)?;
    assert_eq!(worker.resolve_voice("voice_1", "vi", &cancel)?.label, "Old");
    for label in ["Replacement", "Addition"] {
        let request = CreateVoiceRequest::from_instruct(label, "en", "Hello", "Warm");
        let created = worker.create_voice(request, &cancel)?.voice;
        assert_eq!(worker.resolve_voice(&created.id, "en", &cancel)?, created);
    }
    assert_eq!(worker.voices().len(), 2);
    worker.close()
}

#[test]
fn create_voice_validates_inputs_updates_catalog_and_protects_unsupported_engines() {
    let tmp = TempDir::new().unwrap();
    let (script, model_dir, voice_dir) = write_fake_omni_worker(tmp.path());
    let python = find_test_python();
    let cancel = AtomicBool::new(false);

    // Unsupported engine (eSpeak) rejects create_voice without spawning/sending command.
    let espeak_script = tmp.path().join("fake_espeak.py");
    fs::write(
        &espeak_script,
        r#"
import json, sys
for line in sys.stdin:
    req = json.loads(line)
    if req["command"] == "load":
        sys.stdout.write(json.dumps({"ok": True, "result": {"sample_rate": 22050, "voices": [{"id": "espeak_en_us_m1", "label": "eSpeak", "language": "en-US"}]}}) + "\n")
        sys.stdout.flush()
    elif req["command"] == "create_voice":
        raise SystemExit(99)
    elif req["command"] == "close":
        sys.stdout.write(json.dumps({"ok": True, "result": None}) + "\n")
        sys.stdout.flush()
        break
"#,
    )
    .unwrap();
    let mut espeak_worker = TtsWorker::spawn(
        WorkerConfig::new(Engine::Espeak, &python, &espeak_script, &model_dir),
        &cancel,
    )
    .unwrap();
    assert!(!espeak_worker.supports_create_voice());
    let err = espeak_worker
        .create_voice(
            CreateVoiceRequest::from_instruct("Test", "en", "Hello world", "Warm voice"),
            &cancel,
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("does not support create_voice"), "got: {err}");
    assert!(espeak_worker.is_alive());
    espeak_worker.close().unwrap();

    // OmniVoice create_voice flow
    let create_log = tmp.path().join("create_log.jsonl");
    let mut cfg = WorkerConfig::new(Engine::OmniVoice, &python, &script, &model_dir);
    cfg.voice_dir = Some(voice_dir.clone());
    cfg.env.push((
        "TEST_CREATE_LOG".into(),
        create_log.to_string_lossy().into_owned(),
    ));

    let mut worker = TtsWorker::spawn(cfg, &cancel).unwrap();
    assert!(worker.supports_create_voice());

    // Invalid local preconditions fail before contacting worker.
    assert!(
        worker
            .create_voice(
                CreateVoiceRequest::from_instruct("", "vi", "Xin chào", "Warm"),
                &cancel
            )
            .is_err()
    );
    assert!(
        worker
            .create_voice(
                CreateVoiceRequest::from_instruct("Alice", "vi", "Xin chào", "   "),
                &cancel
            )
            .is_err()
    );
    let non_wav = tmp.path().join("not_wav.txt");
    fs::write(&non_wav, b"hello").unwrap();
    assert!(
        worker
            .create_voice(
                CreateVoiceRequest::from_reference("Alice", "vi", "Xin chào", &non_wav),
                &cancel
            )
            .is_err()
    );
    assert!(!create_log.exists());

    // Valid instruct base voice creation with multi-language support.
    let mut base_req = CreateVoiceRequest::from_instruct(
        "Alice",
        "vi",
        "Xin chào các bạn.",
        "Warm calm Vietnamese narrator",
    );
    let langs = ["vi", "en"];
    base_req.supported_languages = Some(&langs);
    let created_base = worker.create_voice(base_req, &cancel).unwrap();
    assert_eq!(created_base.voice.id, "voice_1");
    assert!(created_base.preview.is_file());
    assert_eq!(worker.voices().len(), 1);
    assert_eq!(worker.voices_for_language("en").len(), 1);

    // Emotion variant requires reference WAV (rejects instruct).
    let mut bad_variant =
        CreateVoiceRequest::from_instruct("Alice", "vi", "Tôi rất vui.", "Happy tone");
    bad_variant.base_voice_id = Some("voice_1");
    bad_variant.emotion = Some(VoiceEmotion::Happy);
    assert!(worker.create_voice(bad_variant, &cancel).is_err());

    // Valid emotion variant from reference WAV.
    let ref_wav = tmp.path().join("happy_ref.wav");
    write_test_wav(&ref_wav, 1400);
    let mut var_req =
        CreateVoiceRequest::from_reference("Alice", "en", "What a lovely morning!", &ref_wav);
    var_req.base_voice_id = Some("voice_1");
    var_req.emotion = Some(VoiceEmotion::Happy);
    let created_var = worker.create_voice(var_req, &cancel).unwrap();
    assert_eq!(created_var.voice.id, "voice_2");
    assert_eq!(created_var.voice.base_voice_id, "voice_1");
    assert_eq!(created_var.voice.emotion, "happy");
    assert_eq!(worker.voices().len(), 2);

    // Duplicate emotion variant on same base voice is rejected.
    let mut dup_var = CreateVoiceRequest::from_reference("Alice", "vi", "Tôi vui lắm.", &ref_wav);
    dup_var.base_voice_id = Some("voice_1");
    dup_var.emotion = Some(VoiceEmotion::Happy);
    assert!(worker.create_voice(dup_var, &cancel).is_err());

    // Synthesizing immediately with the newly created base voice succeeds.
    let out_wav = tmp.path().join("synth_created.wav");
    worker
        .synthesize(
            "en",
            &created_base.voice.id,
            "Hello world!",
            &out_wav,
            &cancel,
        )
        .unwrap();
    assert!(out_wav.is_file());

    worker.close().unwrap();
}

#[test]
fn create_voice_rejects_bad_preview_wav_and_kills_on_cancel() {
    let tmp = TempDir::new().unwrap();
    let (script, model_dir, voice_dir) = write_fake_omni_worker(tmp.path());
    let python = find_test_python();
    let cancel = AtomicBool::new(false);

    // Silent preview WAV returned by worker is rejected without polluting voices().
    let mut cfg = WorkerConfig::new(Engine::OmniVoice, &python, &script, &model_dir);
    cfg.voice_dir = Some(voice_dir.clone());
    cfg.env
        .push(("TEST_CREATE_MODE".into(), "silent_preview".into()));
    let mut worker = TtsWorker::spawn(cfg, &cancel).unwrap();
    let err = worker
        .create_voice(
            CreateVoiceRequest::from_instruct("Silent", "vi", "Xin chào", "Soft voice"),
            &cancel,
        )
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("invalid preview WAV") || err.contains("silent"),
        "got: {err}"
    );
    assert!(worker.voices().is_empty());
    worker.close().unwrap();

    // Missing preview WAV is rejected.
    let mut cfg = WorkerConfig::new(Engine::OmniVoice, &python, &script, &model_dir);
    cfg.voice_dir = Some(voice_dir.clone());
    cfg.env
        .push(("TEST_CREATE_MODE".into(), "missing_preview".into()));
    let mut worker = TtsWorker::spawn(cfg, &cancel).unwrap();
    assert!(
        worker
            .create_voice(
                CreateVoiceRequest::from_instruct("Missing", "vi", "Xin chào", "Soft voice"),
                &cancel
            )
            .is_err()
    );
    assert!(worker.voices().is_empty());
    worker.close().unwrap();

    // Cancel during create_voice terminates worker + child subprocess tree.
    let marker = tmp.path().join("create_marker.txt");
    let mut cfg = WorkerConfig::new(Engine::OmniVoice, &python, &script, &model_dir);
    cfg.voice_dir = Some(voice_dir);
    cfg.env.push(("TEST_CREATE_MODE".into(), "hold".into()));
    cfg.env.push((
        "TEST_CREATE_MARKER".into(),
        marker.to_string_lossy().into_owned(),
    ));
    let cancel_arc = Arc::new(AtomicBool::new(false));
    let mut worker = TtsWorker::spawn(cfg, &cancel_arc).unwrap();
    let trigger = Arc::clone(&cancel_arc);
    let marker_clone = marker.clone();
    let handle = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(raw) = fs::read_to_string(&marker_clone)
                && let Some((a, b)) = raw.trim().split_once(',')
                && let (Ok(p1), Ok(p2)) = (a.parse::<u32>(), b.parse::<u32>())
            {
                trigger.store(true, Ordering::Release);
                return (p1, p2);
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("Timed out waiting for create_voice marker");
    });

    let res = worker.create_voice(
        CreateVoiceRequest::from_instruct("Hold", "vi", "Xin chào", "Slow"),
        &cancel_arc,
    );
    assert!(res.is_err());
    let (p1, p2) = handle.join().unwrap();
    assert!(wait_until_dead(p1, Duration::from_secs(5)));
    assert!(wait_until_dead(p2, Duration::from_secs(5)));
}

struct MockExternalLock {
    blocked_id: Option<String>,
    fail_unverifiable: bool,
}

impl PresetLockCheck for MockExternalLock {
    fn check_preset_mutation(
        &self,
        voice_id: &str,
        related_ids: &[String],
        _op: PresetMutationOp,
    ) -> Result<PresetLockStatus> {
        if self.fail_unverifiable {
            bail!("library database is locked/unreadable");
        }
        if let Some(ref target) = self.blocked_id
            && (voice_id == target || related_ids.iter().any(|id| id == target))
        {
            return Ok(PresetLockStatus::InUse {
                reason: "assigned to chapter narrator".to_string(),
            });
        }
        Ok(PresetLockStatus::Available)
    }
}

#[test]
fn preset_store_crud_respects_in_use_locks_and_preserves_builtin_and_custom_data() {
    let tmp = TempDir::new().unwrap();
    let src_dir = tmp.path().join("sources");
    let n1 = src_dir.join("n1.wav");
    let n2 = src_dir.join("n2.wav");
    let happy = src_dir.join("happy.wav");
    let sad = src_dir.join("sad.wav");
    write_test_wav(&n1, 1000);
    write_test_wav(&n2, 1600);
    write_test_wav(&happy, 1800);
    write_test_wav(&sad, 900);

    // Reject opening a directory that looks like a built-in engine model folder.
    let fake_model_dir = tmp.path().join("fake-kokoro-model");
    fs::create_dir_all(&fake_model_dir).unwrap();
    fs::write(fake_model_dir.join("voices.bin"), b"builtin").unwrap();
    assert!(PresetStore::new(&fake_model_dir).is_err());

    let store_dir = tmp.path().join("user-presets");
    fs::create_dir_all(&store_dir).unwrap();

    // Seed custom unrelated files, .legacy-backup, and a manual folder.
    fs::write(store_dir.join("README-custom.txt"), b"keep root note").unwrap();
    let legacy_backup = store_dir.join(".legacy-backup");
    fs::create_dir_all(&legacy_backup).unwrap();
    fs::write(legacy_backup.join("kept.txt"), b"legacy-backup-intact").unwrap();
    let manual_dir = store_dir.join("ManualSpeaker");
    write_test_wav(&manual_dir.join("neutral.wav"), 1100);

    let built_in_voices = vec![Voice {
        id: "vieneu_binh".into(),
        label: "Binh (Built-in)".into(),
        language: "vi".into(),
        description: String::new(),
        sample_text: String::new(),
        preview: None,
        base_voice_id: String::new(),
        emotion: String::new(),
        audio_revision: String::new(),
        supported_languages: vec!["vi".into()],
    }];

    let registry = Arc::new(VoiceInUseRegistry::new());
    let store = PresetStore::new(&store_dir)
        .unwrap()
        .with_built_in_ids(["vieneu_binh"])
        .with_usage_registry(Arc::clone(&registry));

    // Create grouped user preset with multi-neutral + happy + multi-language support.
    let neutral_paths = [n1.as_path(), n2.as_path()];
    let mut create_req = CreateUserPresetRequest::new("Alice", "vi", &neutral_paths);
    create_req.happy_wav = Some(&happy);
    let lang_tags = ["vi", "ja"];
    create_req.supported_languages = Some(&lang_tags);
    let created = store.create_user_preset(create_req).unwrap();
    assert_eq!(created.origin, PresetOrigin::User);
    assert_eq!(created.kind, PresetKind::Grouped);
    assert_eq!(created.samples.neutral, 2);
    assert!(created.samples.happy);
    assert!(!created.samples.sad);
    assert_eq!(created.supported_languages, vec!["vi", "ja"]);

    // Case-insensitive duplicate name rejected.
    let dup = store.create_user_preset(CreateUserPresetRequest::new("alice", "vi", &[&n1]));
    assert!(dup.is_err());

    // Unified catalog distinguishes BuiltIn vs User presets cleanly.
    let catalog = store.list_all_presets(&built_in_voices, None).unwrap();
    assert_eq!(
        catalog
            .iter()
            .filter(|e| e.origin == PresetOrigin::BuiltIn)
            .count(),
        1
    );
    assert_eq!(
        catalog
            .iter()
            .filter(|e| e.origin == PresetOrigin::User)
            .count(),
        2 // Alice + ManualSpeaker
    );

    // Built-in presets are protected against update and deletion.
    assert!(
        store
            .delete_user_preset("vieneu_binh", None, &NoExternalLocks)
            .is_err()
    );
    assert!(
        store
            .update_user_preset(
                "vieneu_binh",
                UpdateUserPresetRequest {
                    name: Some("Hacked"),
                    ..Default::default()
                },
                &NoExternalLocks
            )
            .is_err()
    );

    // Add custom user files & custom JSON field inside Alice's folder.
    let alice_dir = store_dir.join("Alice");
    fs::write(alice_dir.join("notes.txt"), b"custom narrator notes").unwrap();
    fs::create_dir_all(alice_dir.join("custom_sub")).unwrap();
    fs::write(
        alice_dir.join("custom_sub/tags.json"),
        b"{\"role\":\"lead\"}",
    )
    .unwrap();
    let mut raw_meta: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(alice_dir.join("voice.json")).unwrap()).unwrap();
    raw_meta["custom_meta"] = serde_json::json!("keep-me");
    fs::write(
        alice_dir.join("voice.json"),
        serde_json::to_string_pretty(&raw_meta).unwrap(),
    )
    .unwrap();
    let rev_before_edit = store.get_user_preset(&created.id).unwrap().revision;

    // In-use registry lease on variant ID blocks update AND delete.
    let happy_id = created
        .variants
        .iter()
        .find(|v| v.emotion == "happy")
        .unwrap()
        .id
        .clone();
    {
        let _lease = registry.acquire(&[&happy_id]);
        assert!(registry.is_in_use(&happy_id));
        assert!(
            store
                .delete_user_preset(&created.id, Some(&rev_before_edit), &NoExternalLocks)
                .is_err()
        );
        assert!(
            store
                .update_user_preset(
                    &created.id,
                    UpdateUserPresetRequest {
                        name: Some("BlockedRename"),
                        ..Default::default()
                    },
                    &NoExternalLocks
                )
                .is_err()
        );
    }

    // External PresetLockCheck blocks in-use and fails closed on unverifiable error.
    let ext_in_use = MockExternalLock {
        blocked_id: Some(created.id.clone()),
        fail_unverifiable: false,
    };
    assert!(
        store
            .delete_user_preset(&created.id, Some(&rev_before_edit), &ext_in_use)
            .is_err()
    );
    let ext_err = MockExternalLock {
        blocked_id: None,
        fail_unverifiable: true,
    };
    assert!(
        store
            .delete_user_preset(&created.id, Some(&rev_before_edit), &ext_err)
            .is_err()
    );

    // Stale revision is rejected.
    assert!(
        store
            .update_user_preset(
                &created.id,
                UpdateUserPresetRequest {
                    name: Some("StaleEdit"),
                    expected_revision: Some("00000000000000000000000000000000"),
                    ..Default::default()
                },
                &NoExternalLocks
            )
            .is_err()
    );

    // Perform case-only rename + promote primary_neutral=2 + add sad + remove happy.
    let updated = store
        .update_user_preset(
            &created.id,
            UpdateUserPresetRequest {
                name: Some("alice"),
                expected_revision: Some(&rev_before_edit),
                primary_neutral: Some(2),
                sad_wav: Some(&sad),
                remove_emotions: &[VoiceEmotion::Happy],
                ..Default::default()
            },
            &NoExternalLocks,
        )
        .unwrap();
    assert_eq!(updated.id, created.id);
    assert_eq!(updated.label, "alice");
    assert_eq!(updated.folder_name, "alice");
    assert!(!updated.samples.happy);
    assert!(updated.samples.sad);
    assert_eq!(updated.samples.neutral, 2);

    // Verify custom files, custom JSON keys, and promoted primary neutral audio were preserved!
    let updated_dir = store_dir.join("alice");
    assert_eq!(
        fs::read(updated_dir.join("notes.txt")).unwrap(),
        b"custom narrator notes"
    );
    assert_eq!(
        fs::read(updated_dir.join("custom_sub/tags.json")).unwrap(),
        b"{\"role\":\"lead\"}"
    );
    let updated_meta: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(updated_dir.join("voice.json")).unwrap()).unwrap();
    assert_eq!(updated_meta["custom_meta"], "keep-me");
    assert_eq!(
        fs::read(updated_dir.join("neutral.wav")).unwrap(),
        fs::read(&n2).unwrap()
    );

    // Deleting emotion variant ID directly is rejected (must target base ID).
    let sad_id = updated
        .variants
        .iter()
        .find(|v| v.emotion == "sad")
        .unwrap()
        .id
        .clone();
    assert!(
        store
            .delete_user_preset(&sad_id, None, &NoExternalLocks)
            .is_err()
    );

    // Delete Alice safely; ManualSpeaker, .legacy-backup, and root custom file remain intact.
    let deleted = store
        .delete_user_preset(&updated.id, Some(&updated.revision), &NoExternalLocks)
        .unwrap();
    assert_eq!(deleted.id, updated.id);
    assert_eq!(deleted.remaining_user_presets, 1);
    assert!(deleted.archived_to.is_dir());
    assert!(store.get_user_preset(&updated.id).is_err());
    assert_eq!(store.list_user_presets().unwrap().len(), 1);
    assert_eq!(
        fs::read(store_dir.join("README-custom.txt")).unwrap(),
        b"keep root note"
    );
    assert_eq!(
        fs::read(legacy_backup.join("kept.txt")).unwrap(),
        b"legacy-backup-intact"
    );

    // Interrupted update journal recovery rolls back swap folder safely.
    let swap_dir = store_dir.join(".swap-1234567890abcdef1234567890abcdef");
    fs::rename(&manual_dir, &swap_dir).unwrap();
    fs::write(
        store_dir.join(".omni-journal.json"),
        serde_json::json!({
            "op": "update",
            "old_folder": "ManualSpeaker",
            "final_target": "ManualSpeakerRenamed",
            "backup_swap": ".swap-1234567890abcdef1234567890abcdef",
            "staged": ".editing-missing"
        })
        .to_string(),
    )
    .unwrap();
    let recovered = store.create_user_preset(CreateUserPresetRequest::new(
        "RecoveredNeighbor",
        "vi",
        &[&n1],
    ));
    assert!(recovered.is_ok());
    assert!(manual_dir.is_dir());
    assert_eq!(store.list_user_presets().unwrap().len(), 2);
}

#[test]
fn preset_update_aborts_if_samples_change_after_validation() -> Result<()> {
    struct ChangeSample<'a>(&'a Path, &'a [u8]);
    impl PresetLockCheck for ChangeSample<'_> {
        fn check_preset_mutation(
            &self,
            _: &str,
            _: &[String],
            _: PresetMutationOp,
        ) -> Result<PresetLockStatus> {
            // This runs after input validation and the optimistic revision check.
            fs::write(self.0, self.1)?;
            Ok(PresetLockStatus::Available)
        }
    }

    let tmp = TempDir::new()?;
    let input = tmp.path().join("input.wav");
    write_test_wav(&input, 1000);
    let store = PresetStore::new(tmp.path().join("voices"))?;
    let original = store.create_user_preset(CreateUserPresetRequest::new(
        "Voice",
        "vi",
        &[&input, &input],
    ))?;
    let extra = store.root().join("Voice/neutral-2.wav");
    let changed = build_pcm16_wav(&[2000; 240], 24_000);
    let request = UpdateUserPresetRequest {
        name: Some("Renamed"),
        expected_revision: Some(&original.revision),
        sad_wav: Some(&input),
        ..Default::default()
    };
    for change in [
        ChangeSample(&extra, &changed),
        ChangeSample(&input, b"invalid replacement"),
        // A different, well-formed WAV can pass the same structural validation.
        ChangeSample(&input, &changed),
    ] {
        assert!(
            store
                .update_user_preset(&original.id, request.clone(), &change)
                .is_err()
        );
        // Only the external edit survives. No staging directory, journal or swap remains.
        assert_eq!(fs::read(change.0)?, change.1);
        assert_eq!(fs::read_dir(store.root())?.count(), 1);
        write_test_wav(change.0, 1000);
        assert_eq!(store.get_user_preset(&original.id)?, original);
    }
    Ok(())
}

#[test]
fn preset_promotion_rejects_conflicting_shared_filename_after_recovery() -> Result<()> {
    let tmp = TempDir::new()?;
    let store = PresetStore::new(tmp.path())?;
    let folder = store.root().join("Voice");
    let first = folder.join("neutral.wav");
    let second = folder.join("neutral-2.wav");
    write_test_wav(&first, 1000);
    write_test_wav(&second, 2000);
    let manifest = serde_json::json!({
        "format": "grouped", "version": 1, "id": "voice", "label": "Voice", "language": "vi",
        "samples": {
            "neutral": {"extra_files": ["neutral-2.wav"]},
            "happy": {"file": "neutral.wav", "id": "shared"}
        }
    });
    fs::write(folder.join("voice.json"), manifest.to_string())?;
    let original = store.get_user_preset("voice")?;
    // Simulate an interrupted swap followed by a promotion that would overwrite happy.
    fs::rename(&folder, store.root().join(".swap-old"))?;
    write_test_wav(&store.root().join(".editing-old/neutral.wav"), 3000);
    let journal = serde_json::json!({
        "op": "update", "old_folder": "Voice", "final_target": "Moved",
        "backup_swap": ".swap-old", "staged": ".editing-old"
    });
    fs::write(store.root().join(".omni-journal.json"), journal.to_string())?;
    let promote = UpdateUserPresetRequest {
        primary_neutral: Some(2),
        expected_revision: Some(&original.revision),
        ..Default::default()
    };
    let err = store
        .update_user_preset("voice", promote.clone(), &NoExternalLocks)
        .unwrap_err();
    assert!(err.to_string().contains("Conflicting preset samples"));
    assert_eq!(fs::read_dir(store.root())?.count(), 1);
    assert_eq!(store.get_user_preset("voice")?, original);
    assert_eq!(
        fs::read_to_string(folder.join("voice.json"))?,
        manifest.to_string()
    );

    // Reuse both original files as inputs while their neutral positions are exchanged.
    let updated = store.update_user_preset(
        "voice",
        UpdateUserPresetRequest {
            happy_wav: Some(&first),
            sad_wav: Some(&second),
            ..promote
        },
        &NoExternalLocks,
    )?;
    assert_eq!(fs::read(&first)?, build_pcm16_wav(&[2000; 240], 24_000));
    assert_eq!(fs::read(&second)?, build_pcm16_wav(&[1000; 240], 24_000));
    assert_eq!(fs::read(folder.join("happy.wav"))?, fs::read(&second)?);
    assert_eq!(fs::read(folder.join("sad.wav"))?, fs::read(&first)?);
    assert!(updated.variants.iter().any(|v| v.id == "shared"));
    assert_eq!(store.get_user_preset("voice")?, updated);
    Ok(())
}

#[test]
fn interrupted_update_keeps_the_swap_until_the_original_can_be_restored() -> Result<()> {
    let tmp = TempDir::new()?;
    let store = PresetStore::new(tmp.path())?;
    let old = store.root().join("Voice..One");
    let swap = store.root().join(".swap-old");
    let staged = store.root().join(".editing-new");
    let journal = store.root().join(".omni-journal.json");
    write_test_wav(&old.join("neutral.wav"), 1000);
    fs::write(old.join("notes.txt"), b"original")?;
    let preset = store.list_user_presets()?.pop().unwrap();
    fs::rename(&old, &swap)?;
    write_test_wav(&staged.join("neutral.wav"), 2000);
    let record = serde_json::json!({
        "op": "update", "old_folder": "Voice..One", "final_target": "Moved",
        "backup_swap": ".swap-old", "staged": ".editing-new"
    });
    fs::write(&journal, record.to_string())?;
    let recover = || store.update_user_preset(&preset.id, Default::default(), &NoExternalLocks);

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Deny reads but allow deletion to catch premature journal cleanup.
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(4)
            .open(&journal)?;
        assert!(recover().is_err());
        drop(lock);
        assert!(journal.is_file() && swap.is_dir() && staged.is_dir());
    }
    fs::write(&old, b"unrelated")?;
    assert!(recover().is_err());
    assert_eq!(fs::read(&old)?, b"unrelated");
    assert_eq!(fs::read(&journal)?, record.to_string().as_bytes());
    assert!(swap.is_dir() && staged.is_dir());
    fs::remove_file(&old)?;
    assert_eq!(recover()?, preset);
    assert_eq!(fs::read(old.join("notes.txt"))?, b"original");
    assert!(!journal.exists() && !swap.exists() && !staged.exists());
    Ok(())
}

#[test]
fn interrupted_update_distinguishes_a_blocked_destination_from_publication() -> Result<()> {
    let tmp = TempDir::new()?;
    let store = PresetStore::new(tmp.path().join("voices"))?;
    let wav = tmp.path().join("input.wav");
    write_test_wav(&wav, 1000);
    let preset = store.create_user_preset(CreateUserPresetRequest::new("Voice", "vi", &[&wav]))?;
    let old = store.root().join("Voice");
    let swap = store.root().join(".swap-old");
    let staged = store.root().join(".editing-new");
    let target = store.root().join("Moved");
    let journal = store.root().join(".omni-journal.json");
    let record = serde_json::json!({
        "op": "update", "old_folder": "Voice", "final_target": "Moved",
        "backup_swap": ".swap-old", "staged": ".editing-new"
    });
    // A different preset already has a manifest at the intended destination.
    let unrelated =
        store.create_user_preset(CreateUserPresetRequest::new("Moved", "vi", &[&wav]))?;
    for published in [false, true] {
        fs::rename(&old, &swap)?;
        write_test_wav(&staged.join("neutral.wav"), 2000);
        fs::copy(swap.join("voice.json"), staged.join("voice.json"))?;
        fs::write(&journal, record.to_string())?;
        if published {
            fs::rename(&staged, &target)?;
        }
        let recovered =
            store.update_user_preset(&preset.id, Default::default(), &NoExternalLocks)?;
        if published {
            assert_eq!(recovered.preview, target.join("neutral.wav"));
            assert_eq!(
                fs::read(recovered.preview)?,
                build_pcm16_wav(&[2000; 240], 24_000)
            );
            assert!(!old.exists());
        } else {
            assert_eq!(recovered, preset);
            assert_eq!(store.get_user_preset(&unrelated.id)?, unrelated);
            fs::rename(&target, tmp.path().join("unrelated"))?;
        }
        assert!(!journal.exists() && !swap.exists() && !staged.exists());
    }
    Ok(())
}

#[test]
fn preset_update_preserves_custom_audio_and_revisions() -> Result<()> {
    use sha2::{Digest, Sha256};

    let tmp = TempDir::new()?;
    let store = PresetStore::new(tmp.path().join("voices"))?;
    let folder = store.root().join("Voice");
    fs::create_dir_all(&folder)?;
    let wav = |amp| build_pcm16_wav(&vec![amp; 70_001], 24_000);
    for (name, amp) in [
        ("original.wav", 1),
        ("neutral.wav", 2),
        ("neutral-2.wav", 3),
        ("joy.wav", 4),
    ] {
        fs::write(folder.join(name), wav(amp))?;
    }
    let manifest = serde_json::json!({
        "format": "grouped", "version": 1, "id": "voice", "label": "Voice", "language": "vi",
        "base_audio": "original.wav", "sample_text": "original", "audio_revision": "base-rev",
        "samples": {
            "neutral": {
                "id": "plain", "sample_text": "first",
                "extra_files": ["neutral-2.wav"], "extra_sample_texts": ["second"]
            },
            "happy": {
                "id": "joy", "file": "joy.wav", "sample_text": "happy", "audio_revision": "happy-rev"
            },
            "sad": {"id": "shared", "file": "original.wav"}
        }
    });
    fs::write(folder.join("voice.json"), manifest.to_string())?;
    let rename = store.update_user_preset(
        "voice",
        UpdateUserPresetRequest {
            name: Some("Moved"),
            ..Default::default()
        },
        &NoExternalLocks,
    )?;
    let moved = store.root().join("Moved");
    assert_eq!(rename.preview, moved.join("original.wav"));
    assert_eq!(rename.audio_revision, "base-rev");
    assert_eq!(fs::read(moved.join("joy.wav"))?, wav(4));
    let promoted = store.update_user_preset(
        "voice",
        UpdateUserPresetRequest {
            primary_neutral: Some(2),
            expected_revision: Some(&rename.revision),
            ..Default::default()
        },
        &NoExternalLocks,
    )?;
    assert_eq!(fs::read(&promoted.preview)?, wav(3));
    assert_eq!(fs::read(moved.join("neutral-2.wav"))?, wav(2));
    assert_eq!(fs::read(moved.join("original.wav"))?, wav(1));
    let shared = promoted.variants.iter().find(|v| v.id == "shared").unwrap();
    assert_eq!(shared.preview, Some(moved.join("original.wav")));
    let manifest: serde_json::Value = serde_json::from_slice(&fs::read(moved.join("voice.json"))?)?;
    assert_eq!(
        manifest["samples"]["neutral"]["extra_sample_texts"][0],
        "first"
    );
    assert_eq!(promoted.sample_text, "second");
    let revision = |amp, text: &str| {
        let hash = Sha256::digest(wav(amp));
        let rev = Sha256::digest(format!("omni-cond-v1\0{hash:x}\0{text}"));
        format!("{rev:x}")[..16].to_string()
    };
    assert_eq!(promoted.audio_revision, revision(3, "second"));
    let happy = promoted.variants.iter().find(|v| v.id == "joy").unwrap();
    assert_eq!(happy.sample_text, "happy");
    assert_eq!(happy.audio_revision, "happy-rev");

    // The replacement is inside the folder being swapped out.
    let replacement = moved.join("neutral-2.wav");
    let replaced = store.update_user_preset(
        "voice",
        UpdateUserPresetRequest {
            neutral_wavs: Some(&[&promoted.preview]),
            happy_wav: Some(&replacement),
            expected_revision: Some(&promoted.revision),
            ..Default::default()
        },
        &NoExternalLocks,
    )?;
    assert_eq!(replaced, store.get_user_preset("voice")?);
    assert_eq!(replaced.samples.neutral, 1);
    assert!(!replacement.exists());
    assert_eq!(replaced.audio_revision, promoted.audio_revision);
    let neutral = replaced.variants.iter().find(|v| v.id == "plain").unwrap();
    assert_eq!(neutral.sample_text, "second");
    assert_eq!(neutral.audio_revision, promoted.audio_revision);
    let happy = replaced.variants.iter().find(|v| v.id == "joy").unwrap();
    assert_eq!(fs::read(happy.preview.as_ref().unwrap())?, wav(2));
    assert_eq!(happy.sample_text, "");
    assert_eq!(happy.audio_revision, revision(2, ""));
    Ok(())
}

#[test]
fn malformed_recovery_journals_preserve_every_move_until_corrected() -> Result<()> {
    let tmp = TempDir::new()?;
    let root = tmp.path();
    let store = PresetStore::new(root)?;
    let journal = root.join(".omni-journal.json");
    let staged = root.join(".editing-pending");
    fs::create_dir(&staged)?;
    let saved = root.join(".deleted-presets/batch/Voice..One");
    write_test_wav(&saved.join("neutral.wav"), 1000);
    let original = root.join("Voice..One");
    write_test_wav(&root.join("Other/neutral.wav"), 2000);
    let other = store.list_user_presets()?.pop().unwrap();
    let retry = || store.update_user_preset(&other.id, Default::default(), &NoExternalLocks);
    let first = ["Voice..One", ".deleted-presets/batch/Voice..One"];
    let second = ["Other", ".deleted-presets/batch/Other"];
    let mut invalid = vec![
        "{".to_string(),
        "[]".to_string(),
        r#"{"op":"unknown"}"#.to_string(),
        r#"{"op":"update","old_folder":"Other"}"#.to_string(),
        r#"{"op":"delete","moves":[]}"#.to_string(),
        r#"{"op":"update_legacy","moves":[["Other",".legacy-backup/Other"]]}"#.to_string(),
    ];
    for bad in [
        serde_json::json!(["incomplete"]),
        serde_json::json!(["Other", 1]),
        serde_json::json!(["Other", "../escape"]),
        serde_json::json!(["Third", ".deleted-presets/another/Third"]),
        serde_json::json!(["Third", ".legacy-backup/Third"]),
        serde_json::json!(["Third", ".deleted-presets/batch/Voice..One"]),
        serde_json::json!(["Other", ".deleted-presets/batch/Third"]),
    ] {
        // The first two entries alone would trigger a rollback. A bad third
        // entry must prevent that rollback before the first rename happens.
        let entry = serde_json::json!({"op": "delete", "moves": [first, second, bad]});
        invalid.push(entry.to_string());
    }
    for record in invalid {
        fs::write(&journal, &record)?;
        assert!(retry().is_err(), "{record}");
        assert_eq!(fs::read_to_string(&journal)?, record);
        assert!(staged.is_dir() && saved.is_dir() && !original.exists());
    }
    // Older records can omit archive_batch and use Windows separators.
    let corrected = serde_json::json!({
        "op": "delete", "moves": [first, ["Other", r".deleted-presets\batch\Other"]]
    });
    fs::write(&journal, corrected.to_string())?;
    assert_eq!(retry()?, other);
    assert!(original.is_dir() && !saved.exists() && !journal.exists() && !staged.exists());
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn recovery_rejects_linked_archive_ancestors_and_dangling_entries() -> Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::symlink as link_dir;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_dir as link_dir;

    let tmp = TempDir::new()?;
    let outside = tmp.path().join("outside");
    write_test_wav(&outside.join("Voice/neutral.wav"), 1000);
    write_test_wav(&outside.join("batch/Voice/neutral.wav"), 1000);
    for (case, component) in [
        ("linked-root", ".deleted-presets"),
        ("linked-batch", ".deleted-presets/batch"),
        ("dangling", ".deleted-presets/batch/Voice"),
    ] {
        let root = tmp.path().join(case);
        let store = PresetStore::new(&root)?;
        write_test_wav(&root.join("Other/neutral.wav"), 2000);
        let other = store.list_user_presets()?.pop().unwrap();
        let link = root.join(component);
        fs::create_dir_all(link.parent().unwrap())?;
        let target = if case == "dangling" {
            outside.join("missing")
        } else {
            outside.clone()
        };
        if let Err(err) = link_dir(&target, &link) {
            #[cfg(windows)]
            if err.raw_os_error() == Some(1314) {
                eprintln!("Skipping symlink cases without Windows symlink privileges");
                return Ok(());
            }
            return Err(err.into());
        }
        let journal = root.join(".omni-journal.json");
        if case == "linked-root" {
            let result =
                store.delete_user_preset(&other.id, Some(&other.revision), &NoExternalLocks);
            assert!(result.is_err());
            assert!(!journal.exists());
            assert_eq!(store.get_user_preset(&other.id)?, other);
        }
        let record = serde_json::json!({
            "op": "delete", "archive_batch": ".deleted-presets/batch",
            "moves": [
                ["Voice", ".deleted-presets/batch/Voice"],
                ["Other", ".deleted-presets/batch/Other"]
            ]
        });
        fs::write(&journal, record.to_string())?;
        assert!(
            store
                .update_user_preset(&other.id, Default::default(), &NoExternalLocks)
                .is_err()
        );
        assert_eq!(fs::read_to_string(&journal)?, record.to_string());
        assert!(fs::symlink_metadata(&link)?.is_symlink());
        assert!(!root.join("Voice").exists());
        assert!(outside.join("Voice/neutral.wav").is_file());
        assert!(outside.join("batch/Voice/neutral.wav").is_file());
    }
    Ok(())
}

#[test]
fn interrupted_preset_moves_retry_after_a_blocked_restore() -> Result<()> {
    let base = "1234567890abcdef1234567890abcdef";
    let variant = "abcdef1234567890abcdef1234567890";
    for (op, archive) in [
        ("delete", ".deleted-presets/1700000000-12345678-abcdef12"),
        ("update_legacy", ".legacy-backup"),
    ] {
        let tmp = TempDir::new()?;
        let root = tmp.path();
        let store = PresetStore::new(root)?;
        for (id, amp) in [(base, 1000), (variant, 2000)] {
            let folder = root.join(id);
            write_test_wav(&folder.join("reference.wav"), amp);
            let mut meta = serde_json::json!({"label": "Old", "language": "vi", "text": id});
            if id == variant {
                meta["base_voice_id"] = base.into();
                meta["emotion"] = "happy".into();
            }
            fs::write(folder.join("voice.json"), meta.to_string())?;
        }
        let name = if op == "delete" {
            // A grouped base and its attached legacy variant are archived together.
            let name = "Voice..One";
            fs::rename(root.join(base), root.join(name))?;
            let meta = serde_json::json!({
                "format": "grouped", "version": 1, "id": base, "label": name,
                "language": "vi", "base_audio": "reference.wav"
            });
            fs::write(root.join(name).join("voice.json"), meta.to_string())?;
            name
        } else {
            base
        };
        let preset = store.get_user_preset(base)?;
        assert!(preset.samples.happy);
        let original = root.join(name);
        let saved = root.join(archive).join(name);
        let journal = root.join(".omni-journal.json");
        let record = serde_json::json!({
            "op": op, "final_target": "Moved..Voice",
            "moves": [[name, format!("{archive}/{name}")], [variant, format!("{archive}/{variant}")]]
        });
        fs::write(&journal, record.to_string())?;
        fs::create_dir_all(root.join(archive))?;
        fs::rename(&original, &saved)?;
        let retry = || store.update_user_preset(base, Default::default(), &NoExternalLocks);
        fs::write(&original, b"occupied")?;
        assert!(retry().is_err());
        assert_eq!(fs::read(&original)?, b"occupied");
        assert!(journal.is_file() && saved.is_dir());
        fs::remove_file(&original)?;
        assert_eq!(retry()?, preset);
        assert!(!journal.exists() && !saved.exists());
        assert_eq!(
            fs::read(original.join("reference.wav"))?,
            build_pcm16_wav(&[1000; 240], 24_000)
        );
    }
    Ok(())
}

#[test]
fn preset_update_stages_legacy_references_before_archiving() -> Result<()> {
    let tmp = TempDir::new()?;
    let store = PresetStore::new(tmp.path())?;
    let base = "1234567890abcdef1234567890abcdef";
    let variant = "abcdef1234567890abcdef1234567890";
    for (id, amp) in [(base, 1000), (variant, 2000)] {
        let folder = store.root().join(id);
        write_test_wav(&folder.join("reference.wav"), amp);
        let mut meta = serde_json::json!({"label": "Old", "language": "vi", "text": id});
        if id == variant {
            meta["base_voice_id"] = base.into();
            meta["emotion"] = "happy".into();
        }
        fs::write(folder.join("voice.json"), meta.to_string())?;
    }
    let migrated = store.update_user_preset(
        base,
        UpdateUserPresetRequest {
            name: Some("Moved"),
            ..Default::default()
        },
        &NoExternalLocks,
    )?;
    assert_eq!(migrated.kind, PresetKind::Grouped);
    assert_eq!(migrated.id, base);
    assert_eq!(migrated.variants[0].id, variant);
    assert_eq!(migrated.variants[0].sample_text, variant);
    for (id, name, amp) in [(base, "base.wav", 1000), (variant, "happy.wav", 2000)] {
        let backup = store.root().join(".legacy-backup").join(id);
        let bytes = fs::read(backup.join("reference.wav"))?;
        assert_eq!(bytes, build_pcm16_wav(&[amp; 240], 24_000));
        assert_eq!(fs::read(store.root().join("Moved").join(name))?, bytes);
    }
    Ok(())
}

#[test]
fn japanese_kana_fake_pykakasi_and_espeak_worker_integration() {
    let tmp = TempDir::new().unwrap();
    let python = find_test_python();
    let cancel = AtomicBool::new(false);

    // 1. Fake pykakasi package on PYTHONPATH
    let fake_pkg = tmp.path().join("fake_site/pykakasi");
    fs::create_dir_all(&fake_pkg).unwrap();
    fs::write(
        fake_pkg.join("__init__.py"),
        r#"
class _Converter:
    def convert(self, text):
        if text == "朝":
            return [{"orig": "朝", "hira": "あさ"}]
        if text == "小さな町":
            return [{"orig": "小さな", "hira": "ちいさな"}, {"orig": "町", "hira": "まち"}]
        if text == "不完全":
            return [{"orig": "不完全", "hira": "不かんぜん"}]
        if text == "遅延":
            import time
            time.sleep(10)
            return [{"orig": "遅延", "hira": "ちえん"}]
        return [{"orig": text, "hira": text}]

def kakasi():
    return _Converter()
"#,
    )
    .unwrap();

    let fake_espeak_script = tmp.path().join("fake_espeak.py");
    let synth_log = tmp.path().join("espeak_synth.jsonl");
    let model_dir = tmp.path().join("espeak-model");
    fs::create_dir_all(&model_dir).unwrap();
    fs::write(
        &fake_espeak_script,
        r#"
import json, os, struct, sys, wave
from pathlib import Path

VOICES = [
    {"id": "espeak_ja_m1", "label": "eSpeak Japanese [Male 1]", "language": "ja"},
    {"id": "espeak_en_us_m1", "label": "eSpeak US [Male 1]", "language": "en-US"},
]

for line in sys.stdin:
    req = json.loads(line)
    cmd = req["command"]
    if cmd == "load":
        sys.stdout.write(json.dumps({"ok": True, "result": {"sample_rate": 22050, "voices": VOICES}}) + "\n")
        sys.stdout.flush()
    elif cmd == "synthesize":
        log = os.environ.get("TEST_ESPEAK_LOG", "")
        if log:
            with open(log, "a", encoding="utf-8") as fh:
                fh.write(json.dumps(req, ensure_ascii=False) + "\n")
        p = Path(req["output_path"])
        with wave.open(str(p), "wb") as wf:
            wf.setnchannels(1)
            wf.setsampwidth(2)
            wf.setframerate(22050)
            wf.writeframes(struct.pack("<240h", *([1100] * 240)))
        sys.stdout.write(json.dumps({"ok": True, "result": {"output_path": str(p), "sample_rate": 22050}}) + "\n")
        sys.stdout.flush()
    elif cmd == "close":
        sys.stdout.write(json.dumps({"ok": True, "result": None}) + "\n")
        sys.stdout.flush()
        break
"#,
    )
    .unwrap();

    let mut cfg = WorkerConfig::new(Engine::Espeak, &python, &fake_espeak_script, &model_dir);
    cfg.env.push((
        "PYTHONPATH".into(),
        tmp.path().join("fake_site").to_string_lossy().into_owned(),
    ));
    cfg.env.push((
        "TEST_ESPEAK_LOG".into(),
        synth_log.to_string_lossy().into_owned(),
    ));
    let mut worker = TtsWorker::spawn(cfg, &cancel).unwrap();

    // Kana-only eSpeak Japanese synthesis does NOT spawn pykakasi helper!
    worker
        .synthesize(
            "ja",
            "espeak_ja_m1",
            "あゕいゖ こんにちは！",
            &tmp.path().join("ja_kana_only.wav"),
            &cancel,
        )
        .unwrap();
    assert!(worker.kana_pid().is_none());

    // Kanji text lazily starts pykakasi helper and reuses it across calls.
    worker
        .synthesize(
            "ja",
            "espeak_ja_m1",
            "朝、小さな町",
            &tmp.path().join("ja_kanji.wav"),
            &cancel,
        )
        .unwrap();
    let kana_pid = worker.kana_pid().expect("expected lazy kana converter pid");

    // Unconvertible kanji fails closed and never calls tts_worker.py with raw Kanji!
    let bad = worker.synthesize(
        "ja",
        "espeak_ja_m1",
        "不完全",
        &tmp.path().join("ja_bad.wav"),
        &cancel,
    );
    assert!(bad.is_err());
    assert_eq!(worker.kana_pid(), Some(kana_pid));

    // English voice passes text verbatim without invoking kana converter.
    worker
        .synthesize(
            "en",
            "espeak_en_us_m1",
            "Hello world",
            &tmp.path().join("en.wav"),
            &cancel,
        )
        .unwrap();

    let logged: Vec<serde_json::Value> = fs::read_to_string(&synth_log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(logged.len(), 3);
    assert_eq!(logged[0]["text"], "あかいけ こんにちは！");
    assert_eq!(logged[1]["text"], "あさ、ちいさなまち");
    assert_eq!(logged[2]["text"], "Hello world");

    let worker_pid = worker.pid().unwrap();
    worker.close().unwrap();
    assert!(wait_until_dead(worker_pid, Duration::from_secs(5)));
    assert!(wait_until_dead(kana_pid, Duration::from_secs(5)));

    // Missing pykakasi fails loudly when CJK characters are present.
    let blocker_pkg = tmp.path().join("blocker_site");
    fs::create_dir_all(&blocker_pkg).unwrap();
    fs::write(
        blocker_pkg.join("pykakasi.py"),
        "raise ModuleNotFoundError(\"No module named 'pykakasi'\")\n",
    )
    .unwrap();
    let blocker_env = vec![(
        "PYTHONPATH".to_string(),
        blocker_pkg.to_string_lossy().into_owned(),
    )];
    let err = prepare_espeak_japanese_text_with_python("朝", &python, &blocker_env, &cancel)
        .unwrap_err()
        .to_string();
    assert!(err.contains("pykakasi"), "got: {err}");

    // Cancellation during pykakasi conversion terminates converter cleanly.
    let cancel_slow = Arc::new(AtomicBool::new(false));
    let trigger = Arc::clone(&cancel_slow);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(120));
        trigger.store(true, Ordering::Release);
    });
    let env_slow = vec![(
        "PYTHONPATH".to_string(),
        tmp.path().join("fake_site").to_string_lossy().into_owned(),
    )];
    let res = prepare_espeak_japanese_text_with_python("遅延", &python, &env_slow, &cancel_slow);
    assert!(res.is_err());
}

#[test]
#[ignore = "Requires a local Python interpreter with pykakasi"]
fn japanese_kana_real_local_pykakasi_parity() {
    let py = discover_kana_python().expect("Missing local pykakasi interpreter");
    assert!(py.is_file());
    let cancel = AtomicBool::new(false);

    let cases = [
        ("朝、小さな町", "あさ、ちいさなまち"),
        ("こんにちは、世界！", "こんにちは、せかい！"),
        ("日々、人々、時々", "ひび、ひとびと、ときどき"),
        ("一ヶ月", "いっかげつ"),
        ("二〇二六年", "にまるにろくねん"),
        ("龍ヶ崎", "りゅうけさき"),
        ("〆切", "しめせつ"),
        ("𠮷野家", "よしのや"),
        ("𠮷", "きち"),
        (
            "髙橋さん、山﨑さんと𠮷野家へ行く。",
            "たかはしさん、やまざきさんとよしのやへいく。",
        ),
        (
            "𠮟る、剝がす、充塡、神社、福岡",
            "しかる、はがす、じゅうてん、じんじゃ、ふくおか",
        ),
        ("神\u{fe00}社、葛\u{e0100}城市", "じんじゃ、かつらぎし"),
        (
            "ABC-123と漢字の混在、テスト！",
            "ABC-123とかんじのこんざい、テスト！",
        ),
        ("あゕいゖ", "あかいけ"),
    ];

    for (input, expected) in cases {
        let actual = prepare_espeak_japanese_text(input, &cancel).unwrap();
        assert_eq!(actual, expected, "input={input}");
    }
}
