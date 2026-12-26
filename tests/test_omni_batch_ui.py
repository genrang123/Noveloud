"""Real Chromium/Edge CDP E2E and contract tests for OmniVoice batch voice creation."""

from __future__ import annotations

from collections.abc import Callable
import io
import json
import math
from pathlib import Path
import struct
import subprocess
import sys
from typing import Any, cast
from uuid import uuid4
import wave

from story_audiobook.pipeline.workflow import TARGET
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.registry import register_character, voice_role
from story_audiobook.projects.store import AnalysisSpan, Project
from story_audiobook.speech.local_tts import TtsConfig, model_identity
from story_audiobook.speech.omni_presets import OMNI_EMOTIONS
from story_audiobook.web import WebService, create_server
from story_audiobook.web.config import JsonMachineSettings, WEB_SETTINGS_FILENAME
from story_audiobook.web.routers.static import STATIC_ASSETS
from story_audiobook.web.studio import WebStudioController

from _frontend_esm_support import (
    FRONTEND_SRC_DIR,
    check_frontend_files_syntax,
    run_frontend_esm,
)
from _web_e2e_support import (
    E2E_SCRIPTS_DIR,
    WEB_ASSETS_DIR,
    find_node_binary,
    require_browser_prereqs,
    resolve_artifact_dir,
    run_node_cdp_script,
    running_web_server,
)

_OMNI_MODEL_REQUIRED_FILES: tuple[str, ...] = (
    "config.json",
    "model.safetensors",
    "tokenizer.json",
    "tokenizer_config.json",
    "audio_tokenizer/config.json",
    "audio_tokenizer/model.safetensors",
    "audio_tokenizer/preprocessor_config.json",
)


def _build_pcm_wav_bytes(
    *,
    duration_s: float = 1.5,
    sample_rate: int = 16_000,
    freq_hz: float = 220.0,
) -> bytes:
    """Create a real, decodable 16-bit mono PCM WAV payload with a distinct duration/tone."""
    num_frames = max(1, int(round(duration_s * sample_rate)))
    amplitude = 8_000
    frames = bytearray(num_frames * 2)
    two_pi_f = 2.0 * math.pi * freq_hz / float(sample_rate)
    for i in range(num_frames):
        sample = int(amplitude * math.sin(two_pi_f * i))
        struct.pack_into("<h", frames, i * 2, sample)
    buf = io.BytesIO()
    with wave.open(buf, "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(bytes(frames))
    return buf.getvalue()


def _create_fake_omnivoice_model(model_dir: Path) -> Path:
    for rel in _OMNI_MODEL_REQUIRED_FILES:
        target = model_dir / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(b"{}" if target.suffix == ".json" else b"fake-omni-weight")
    return model_dir


def _seed_legacy_omni_speaker(
    omni_voice_dir: Path,
    *,
    label: str = "Minh Cu",
    language: str = "vi",
) -> str:
    omni_voice_dir.mkdir(parents=True, exist_ok=True)
    base_id = uuid4().hex
    base_dir = omni_voice_dir / base_id
    base_dir.mkdir(parents=True, exist_ok=True)
    (base_dir / "reference.wav").write_bytes(_build_pcm_wav_bytes(duration_s=1.4, freq_hz=200.0))
    (base_dir / "voice.json").write_text(
        json.dumps(
            {
                "label": label,
                "language": language,
                "text": "Xin chào từ giọng mẫu cũ.",
                "description": "Legacy speaker fixture",
            },
            ensure_ascii=False,
        ),
        encoding="utf-8",
    )
    return base_id


def _seed_omni_project(
    lib_dir: Path,
    tmp_path: Path,
    *,
    tts_cfg: TtsConfig,
    assigned_voice_id: str,
) -> Path:
    src_file = tmp_path / "omni-batch-book.txt"
    src_file.write_text(
        "Morning light spread across the valley. Hello there, said Minh Anh.",
        encoding="utf-8",
    )
    project_dir = lib_dir / "bo-omni-batch-e2e"
    identity = model_identity(tts_cfg)
    with Project(project_dir, create=True) as project:
        project.set_setting("project_title", "Truyện Kiểm Thử Tạo Nhiều Giọng")
        project.import_book(
            src_file,
            [
                DraftChapter(
                    "Chương 1 — Mở đầu",
                    "Morning light spread across the valley. Hello there, said Minh Anh.",
                    True,
                ),
            ],
        )
        with project.script_transaction():
            hero_public_id = register_character(
                project,
                "Minh Anh",
                gender="female",
                traits="Ấm áp",
            )
            ch = project.chapters()[0]
            mid = max(1, len(ch.text) // 2)
            spans_spec = [
                AnalysisSpan(0, mid, "narrator", ""),
                AnalysisSpan(mid, len(ch.text), "dialogue", "Minh Anh"),
            ]
            project.apply_analysis(ch.id, 0, len(ch.text), spans_spec, [], {})
            spans = project.spans(ch.id)
            project.db.execute(
                "UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR', emotion='neutral' WHERE id=?",
                (spans[0].id,),
            )
            project.db.execute(
                "UPDATE spans SET segment_type='dialogue', speaker_id=?, emotion='happy' WHERE id=?",
                (hero_public_id, spans[1].id),
            )
            project.db.execute(
                "INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)",
                (ch.id, "analyze", "", "done"),
            )
            project.save_generated(
                ch.id,
                TARGET,
                {
                    spans[0].id: "Ánh sáng buổi sớm lan khắp thung lũng.",
                    spans[1].id: "Chào bạn nhé, Minh Anh mỉm cười nói.",
                },
            )
            project.db.execute(
                "INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)",
                (ch.id, "translate", TARGET, "done"),
            )
            project.set_voice(TARGET, "narrator", identity, assigned_voice_id, False)
            project.set_voice(
                TARGET,
                voice_role(project, hero_public_id),
                identity,
                assigned_voice_id,
                True,
            )
    return project_dir


def _wav_duration_seconds(path: Path) -> float:
    with wave.open(str(path), "rb") as wf:
        assert wf.getcomptype() == "NONE"
        assert 1 <= wf.getnchannels() <= 2
        assert wf.getframerate() > 0
        return wf.getnframes() / float(wf.getframerate())


def _assert_grouped_folder(
    folder: Path,
    *,
    expected_label: str,
    expected_wavs: dict[str, float],
    expected_supported_languages: tuple[str, ...] = ("vi",),
    absent_emotions: tuple[str, ...] = (),
) -> dict[str, Any]:
    assert folder.is_dir(), f"Expected folder to exist: {folder}"
    meta_path = folder / "voice.json"
    assert meta_path.is_file(), f"Missing voice.json in {folder}"
    raw_meta: Any = json.loads(meta_path.read_text(encoding="utf-8"))
    assert isinstance(raw_meta, dict)
    meta = cast(dict[str, Any], raw_meta)
    assert meta.get("label") == expected_label
    assert meta.get("supported_languages") == list(expected_supported_languages)
    assert meta.get("text", "") in ("", None)

    for fname, expected_dur in expected_wavs.items():
        wav_path = folder / fname
        assert wav_path.is_file(), f"Missing {fname} in {folder}"
        dur = _wav_duration_seconds(wav_path)
        assert abs(dur - expected_dur) < 0.05, (
            f"{wav_path} duration {dur:.3f}s did not match expected {expected_dur:.3f}s"
        )
    for emotion in absent_emotions:
        assert not (folder / f"{emotion}.wav").exists(), f"Expected {emotion}.wav absent in {folder}"
    return meta


def test_omni_batch_assets_syntax_i18n_and_parser_contract() -> None:
    """Verify React bundle/CSS registration, ES module syntax, i18n zero-conflict parity, and parser rules."""
    static_assets: dict[str, str] = dict(STATIC_ASSETS)
    assert static_assets.get("studio-react.js") == "text/javascript; charset=utf-8"
    assert static_assets.get("omni-batch.css") == "text/css; charset=utf-8"
    assert "omni-batch.js" not in static_assets, "Legacy omni-batch.js must be retired from static allowlist"
    assert not (WEB_ASSETS_DIR / "omni-batch.js").exists(), "Legacy omni-batch.js must be deleted"
    assert (WEB_ASSETS_DIR / "studio-react.js").is_file()
    assert (WEB_ASSETS_DIR / "omni-batch.css").is_file()

    check_frontend_files_syntax(
        [
            FRONTEND_SRC_DIR / "features" / "voices" / "batch.jsx",
            FRONTEND_SRC_DIR / "features" / "voices" / "batchStore.js",
            FRONTEND_SRC_DIR / "features" / "voices" / "batchValidation.js",
            FRONTEND_SRC_DIR / "features" / "voices" / "batchI18n.js",
            FRONTEND_SRC_DIR / "i18n" / "catalogs" / "batch.json",
        ]
    )

    node_bin, _ = find_node_binary()
    assert node_bin is not None, "node is required for omni-batch syntax & contract tests"

    for script_path in (WEB_ASSETS_DIR / "studio-react.js", E2E_SCRIPTS_DIR / "omni_batch_check.mjs"):
        chk = subprocess.run(
            [node_bin, "--check", str(script_path)],
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )
        assert chk.returncode == 0, f"node --check failed for {script_path.name}:\n{chk.stderr}"

    harness = r"""
import assert from "node:assert/strict";
import { BATCH_CATALOG, createI18n } from "./frontend/src/i18n/index.jsx";
import { BATCH_I18N_CATALOG, registerBatchI18n } from "./frontend/src/features/voices/batchI18n.js";
import {
  classifyEmotionFilename,
  computeSummaryCounts,
  parseDirectoryFiles,
  parseFlatFiles,
  revalidateRows,
  sortNeutralEntries,
  supportsDirectoryPicker,
  validateVoiceName,
} from "./frontend/src/features/voices/batchValidation.js";

const i18n = createI18n({
  window: null,
  document: null,
  storage: null,
  prepaint: false,
  exposeGlobal: false,
  console: { warn: () => {}, log: console.log, error: console.error },
});
assert.deepEqual(
  i18n.getConflicts(),
  [],
  `Built-in i18n catalogs have conflicting keys: ${JSON.stringify(i18n.getConflicts())}`,
);

const beforeConflicts = i18n.getConflicts().length;
registerBatchI18n(i18n);
const afterConflicts = i18n.getConflicts();
assert.equal(
  afterConflicts.length,
  beforeConflicts,
  `batchI18n.js introduced conflicting i18n keys: ${JSON.stringify(afterConflicts.slice(beforeConflicts))}`,
);

// Verify placeholder parity for all batch catalog entries (both batch.json and batchI18n.js)
const phRe = /\{([a-zA-Z0-9_]+)\}/g;
const phOf = (s) => [...new Set([...String(s).matchAll(phRe)].map((m) => m[1]))].sort().join(",");
for (const [sourceName, entries] of [
  ["frontend/src/i18n/catalogs/batch.json", BATCH_CATALOG],
  ["frontend/src/features/voices/batchI18n.js", BATCH_I18N_CATALOG],
]) {
  assert.ok(Object.keys(entries).length >= 50, `Expected populated ${sourceName}`);
  for (const [key, val] of Object.entries(entries)) {
    const expected = phOf(key);
    if (typeof val === "string") {
      assert.equal(phOf(val), expected, `Placeholder mismatch in ${sourceName} for "${key}" -> "${val}"`);
    } else {
      assert.equal(typeof val.one, "string", `Plural missing .one in ${sourceName} for "${key}"`);
      assert.equal(typeof val.other, "string", `Plural missing .other in ${sourceName} for "${key}"`);
      assert.equal(phOf(val.one), expected, `Placeholder mismatch in .one (${sourceName}) for "${key}"`);
      assert.equal(phOf(val.other), expected, `Placeholder mismatch in .other (${sourceName}) for "${key}"`);
    }
  }
}

// Emotion filename matching (EN + VI with/without diacritics + numbered neutral)
assert.equal(classifyEmotionFilename("neutral.wav").emotion, "neutral");
assert.equal(classifyEmotionFilename("neutral.wav").isUnnumbered, true);
assert.equal(classifyEmotionFilename("neutral-10.mp3").numIndex, 10);
assert.equal(classifyEmotionFilename("Trung tính.wav").emotion, "neutral");
assert.equal(classifyEmotionFilename("trung-tinh-2.flac").numIndex, 2);
assert.equal(classifyEmotionFilename("Bình thường 3.ogg").numIndex, 3);
assert.equal(classifyEmotionFilename("happy.m4a").emotion, "happy");
assert.equal(classifyEmotionFilename("Vui vẻ.wav").emotion, "happy");
assert.equal(classifyEmotionFilename("Buồn.mp3").emotion, "sad");
assert.equal(classifyEmotionFilename("Giận.ogg").emotion, "angry");
assert.equal(classifyEmotionFilename("Tức giận.flac").emotion, "angry");
assert.equal(classifyEmotionFilename("mystery.wav"), null);
assert.equal(classifyEmotionFilename("neutral.aac"), null);

// Deterministic neutral sorting: unnumbered first, then numeric ascending (2 before 10)
const unsorted = ["neutral-10.wav", "neutral-2.wav", "neutral-1.wav", "neutral.wav"].map((name) => {
  const m = classifyEmotionFilename(name);
  return { baseName: name, ...m };
});
assert.deepEqual(
  Array.from(sortNeutralEntries(unsorted).map((x) => x.baseName)),
  ["neutral.wav", "neutral-1.wav", "neutral-2.wav", "neutral-10.wav"],
);

// Voice name rules
assert.equal(validateVoiceName("Minh Anh").ok, true);
assert.equal(validateVoiceName("").kind, "empty_name");
assert.equal(validateVoiceName("CON").kind, "name_windows_reserved");
assert.equal(validateVoiceName("a/b").kind, "name_forbidden_chars");
assert.equal(validateVoiceName(".dot").kind, "name_dots");
assert.equal(validateVoiceName("x".repeat(81)).kind, "name_too_long");

// Directory fallback detection
assert.equal(supportsDirectoryPicker({ webkitdirectory: false }), true);
assert.equal(supportsDirectoryPicker({}), false);

// Grouped directory parsing with system ignores, nested audio, and ambiguous optional emotion
const mkFile = (relPath, size = 1024) => ({
  name: relPath.split("/").pop(),
  webkitRelativePath: relPath,
  size,
});
const parsed = parseDirectoryFiles([
  mkFile("Pack/A/.DS_Store", 12),
  mkFile("Pack/A/neutral-2.wav"),
  mkFile("Pack/A/neutral.wav"),
  mkFile("Pack/A/sub/deep.wav"),
  mkFile("Pack/B/happy.wav"),
  mkFile("Pack/B/vui.mp3"),
]);
assert.equal(parsed.length, 2);
assert.equal(parsed[0].name, "A");
assert.deepEqual(Array.from(parsed[0].neutral.map((x) => x.baseName)), ["neutral.wav", "neutral-2.wav"]);
assert.deepEqual(Array.from(parsed[0].nestedAudio), ["sub/deep.wav"]);
assert.equal(parsed[1].name, "B");
assert.equal(parsed[1].neutral.length, 0);
assert.equal(parsed[1].optional.happy.length, 2);

// Case-sensitive filesystems can contain two speakers whose display names collide.
const distinctFolders = parseDirectoryFiles([
  mkFile("Pack/Mai/neutral.wav"),
  mkFile("Pack/mai/neutral.wav"),
]);
assert.equal(distinctFolders.length, 2);
assert.ok(distinctFolders.every((row) => row.neutral.length === 1));

// Flat imports sort by basename, break collation ties deterministically and keep exact ties stable.
const picks = ["Mai 10.wav", "z/Mai 2.wav", "mai 2.wav", "a\\Mai 2.wav", "Mai 02.wav"]
  .map((name) => ({ name, size: 1024 }));
const ordered = parseFlatFiles([null, ...picks]);
assert.deepEqual(
  ordered.map((row) => row.sourceLabel),
  ["Mai 02.wav", "Mai 2.wav", "Mai 2.wav", "mai 2.wav", "Mai 10.wav"],
);
assert.equal(ordered[1].neutral[0].file, picks[1]);
assert.equal(ordered[2].neutral[0].file, picks[3]);
const unicodeRows = parseFlatFiles([mkFile("Mãi.wav"), mkFile("Ma\u0303i.wav")]);
assert.deepEqual(unicodeRows.map((row) => row.sourceLabel), ["Ma\u0303i.wav", "Mãi.wav"]);
assert.deepEqual(unicodeRows.map((row) => row.name), ["Mãi", "Mãi"]);

// Revalidation catches case-insensitive collisions & unsupported flat formats cleanly
const revalidatedFolders = revalidateRows(
  distinctFolders.map((row) => ({ ...row, supportedLanguages: ["vi"] })),
  new Set(),
);
assert.equal(revalidatedFolders.every((r) => r.issues.some((i) => i.kind === "duplicate_in_batch")), true);
// New rows require declared tags, independently of otherwise valid audio/name.
const untagged = parseFlatFiles([{ name: "Untagged.wav", size: 1024 }]);
assert.deepEqual(untagged[0].supportedLanguages, []);
assert.equal(revalidateRows(untagged, new Set())[0].eligible, false);
assert.ok(revalidateRows(untagged, new Set())[0].issues.some((issue) => issue.kind === "missing_languages"));
const flatRows = revalidateRows(
  parseFlatFiles([
    { name: "Valid.wav", size: 1024 },
    { name: "Bad.txt", size: 32 },
  ]).map((row) => ({ ...row, supportedLanguages: ["vi"] })),

  new Set(),
);
const counts = computeSummaryCounts(flatRows);
assert.equal(counts.ready, 1);
assert.equal(counts.invalid, 1);

i18n.dispose();
console.log("OMNI_BATCH_CONTRACT_OK");
"""
    proc = run_frontend_esm(harness, loader="js", timeout=20)
    assert "OMNI_BATCH_CONTRACT_OK" in proc.stdout


def test_omni_batch_ui_real_browser_e2e(tmp_path: Path) -> None:
    """Real Chromium/Edge CDP E2E for batch OmniVoice creation across flat, grouped, retry, locale & mobile."""
    node_bin, chrome_bin = require_browser_prereqs()

    # Build disposable small WAVs + unsupported txt fixture
    flat_dir = tmp_path / "flat_wavs"
    flat_dir.mkdir(parents=True, exist_ok=True)
    dup_dir = tmp_path / "flat_dup"
    dup_dir.mkdir(parents=True, exist_ok=True)

    def _write_wav(path: Path, dur_s: float, freq_hz: float) -> str:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(_build_pcm_wav_bytes(duration_s=dur_s, freq_hz=freq_hz))
        return str(path)

    bad_txt = flat_dir / "BadFormat.txt"
    bad_txt.write_text("not audio", encoding="utf-8")

    flat_files = {
        "an1": _write_wav(flat_dir / "An.wav", 1.2, 220.0),
        "anDup": _write_wav(dup_dir / "An.wav", 1.3, 240.0),
        "cuong": _write_wav(flat_dir / "Cuong.wav", 1.4, 260.0),
        "badTxt": str(bad_txt),
        "mai": _write_wav(flat_dir / "Mai.wav", 1.2, 210.0),
        "loiNgan": _write_wav(flat_dir / "LoiNgan.wav", 0.3, 300.0),
        "quang": _write_wav(flat_dir / "Quang.wav", 1.6, 280.0),
        "chi": _write_wav(flat_dir / "Chi.wav", 1.4, 310.0),
        "duong": _write_wav(flat_dir / "Duong.wav", 1.5, 330.0),
        "ha": _write_wav(flat_dir / "Ha.wav", 1.3, 250.0),
        "khang": _write_wav(flat_dir / "Khang.wav", 1.7, 290.0),
    }

    # Build grouped directory fixtures (intentionally provided out of order to verify deterministic neutral sorting!)
    pack_dir = tmp_path / "voice_pack"
    dir_specs = [
        {
            "relPath": "VoicePack/Minh Anh/neutral-10.wav",
            "absPath": _write_wav(pack_dir / "Minh Anh" / "neutral-10.wav", 1.9, 250.0),
        },
        {
            "relPath": "VoicePack/Minh Anh/neutral-2.wav",
            "absPath": _write_wav(pack_dir / "Minh Anh" / "neutral-2.wav", 1.6, 235.0),
        },
        {
            "relPath": "VoicePack/Minh Anh/neutral.wav",
            "absPath": _write_wav(pack_dir / "Minh Anh" / "neutral.wav", 1.2, 220.0),
        },
        {
            "relPath": "VoicePack/Minh Anh/happy.wav",
            "absPath": _write_wav(pack_dir / "Minh Anh" / "happy.wav", 1.4, 330.0),
        },
        {
            "relPath": "VoicePack/Minh Anh/sad.wav",
            "absPath": _write_wav(pack_dir / "Minh Anh" / "sad.wav", 1.7, 180.0),
        },
        {
            "relPath": "VoicePack/Minh Anh/angry.wav",
            "absPath": _write_wav(pack_dir / "Minh Anh" / "angry.wav", 2.0, 440.0),
        },
        {
            "relPath": "VoicePack/Minh Anh/extra_note.wav",
            "absPath": _write_wav(pack_dir / "Minh Anh" / "extra_note.wav", 1.3, 390.0),
        },
        {
            "relPath": "VoicePack/Quốc Bảo/Trung tính 2.wav",
            "absPath": _write_wav(pack_dir / "Quốc Bảo" / "Trung tính 2.wav", 1.8, 240.0),
        },
        {
            "relPath": "VoicePack/Quốc Bảo/Trung tính.wav",
            "absPath": _write_wav(pack_dir / "Quốc Bảo" / "Trung tính.wav", 1.3, 210.0),
        },
        {
            "relPath": "VoicePack/Quốc Bảo/Vui.wav",
            "absPath": _write_wav(pack_dir / "Quốc Bảo" / "Vui.wav", 1.5, 320.0),
        },
        {
            "relPath": "VoicePack/Quốc Bảo/Giận.wav",
            "absPath": _write_wav(pack_dir / "Quốc Bảo" / "Giận.wav", 2.1, 460.0),
        },
        {
            "relPath": "VoicePack/Thiếu Chuẩn/happy.wav",
            "absPath": _write_wav(pack_dir / "Thiếu Chuẩn" / "happy.wav", 1.4, 310.0),
        },
        {
            "relPath": "VoicePack/Thiếu Chuẩn/random.wav",
            "absPath": _write_wav(pack_dir / "Thiếu Chuẩn" / "random.wav", 1.3, 270.0),
        },
        {
            "relPath": "VoicePack/Mơ Hồ/neutral.wav",
            "absPath": _write_wav(pack_dir / "Mơ Hồ" / "neutral.wav", 1.3, 225.0),
        },
        {
            "relPath": "VoicePack/Mơ Hồ/happy.wav",
            "absPath": _write_wav(pack_dir / "Mơ Hồ" / "happy.wav", 1.4, 340.0),
        },
        {
            "relPath": "VoicePack/Mơ Hồ/Vui.wav",
            "absPath": _write_wav(pack_dir / "Mơ Hồ" / "Vui.wav", 1.5, 360.0),
        },
    ]

    # Server 1: Empty library, saved engine = vieneu (must stay untouched!)
    settings_lib = tmp_path / "settings_lib"
    settings_lib.mkdir(parents=True, exist_ok=True)
    settings_machine = JsonMachineSettings(settings_lib / WEB_SETTINGS_FILENAME)
    settings_machine.setValue("quick/base_url", "http://127.0.0.1:18080/v1")
    settings_machine.setValue("quick/model", "initial-ai-model")
    settings_machine.setValue("tts/engine", "vieneu")

    # Server 2: Active OmniVoice Studio project with seeded legacy voice & locked character assignment
    studio_lib = tmp_path / "studio_lib"
    studio_lib.mkdir(parents=True, exist_ok=True)
    omni_model_dir = _create_fake_omnivoice_model(tmp_path / "omnivoice-model")
    studio_machine = JsonMachineSettings(studio_lib / WEB_SETTINGS_FILENAME)
    studio_machine.setValue("quick/base_url", "http://127.0.0.1:18080/v1")
    studio_machine.setValue("quick/model", "studio-ai-model")
    studio_machine.setValue("tts/engine", "omnivoice")
    studio_machine.setValue("tts/python", sys.executable)
    studio_machine.setValue("tts/model", str(omni_model_dir))
    studio_machine.setValue("tts/device", "cpu")
    studio_machine.setValue("tts/profiles/omnivoice/python", sys.executable)
    studio_machine.setValue("tts/profiles/omnivoice/model", str(omni_model_dir))
    studio_machine.setValue("tts/profiles/omnivoice/device", "cpu")

    legacy_voice_id = _seed_legacy_omni_speaker(studio_lib / "omnivoice-voices")
    studio_tts_cfg = TtsConfig(
        engine="omnivoice",
        python=Path(sys.executable),
        model=omni_model_dir,
        device="cpu",
        voice_dir=studio_lib / "omnivoice-voices",
    )
    studio_project_dir = _seed_omni_project(
        studio_lib,
        tmp_path,
        tts_cfg=studio_tts_cfg,
        assigned_voice_id=legacy_voice_id,
    )

    forbidden_calls: list[str] = []
    secret_writes: list[tuple[str, object]] = []

    def _forbid(name: str) -> Callable[..., Any]:
        def _fn(*_args: Any, **_kwargs: Any) -> Any:
            forbidden_calls.append(name)
            raise AssertionError(f"OmniVoice batch E2E must never invoke {name}")

        return _fn

    def fake_ffmpeg_probe(timeout: float = 10.0) -> tuple[bool, str, str]:
        del timeout
        return (True, "ffmpeg.exe", "FFmpeg ready (libmp3lame).")

    def fake_describe_install(engine: str, **_kwargs: Any) -> dict[str, Any]:
        norm = str(engine or "").strip().lower()
        if norm == "omnivoice":
            return {"available": True, "needed": False, "reason": "", "estimated_bytes": None}
        return {"available": True, "needed": True, "reason": "", "estimated_bytes": 1_200_000_000}

    def fake_set_secret(base_url: str, value: object) -> None:
        secret_writes.append((base_url, value))

    settings_svc = WebService(
        settings_lib,
        machine=settings_machine,
        installed_tts_fn=lambda _engine: {},
        which_fn=lambda cmd: "ffmpeg.exe" if cmd == "ffmpeg" else None,
        analyze_fn=_forbid("settings_analyze"),
        translate_fn=_forbid("settings_translate"),
        assign_voices_fn=_forbid("settings_assign_voices"),
        synthesize_fn=_forbid("settings_synthesize"),
        merge_fn=_forbid("settings_merge"),
        chat_factory=_forbid("settings_chat_factory"),
        tts_probe_fn=_forbid("settings_tts_probe"),
        tts_describe_install_fn=fake_describe_install,
        tts_install_fn=_forbid("settings_tts_install"),
        get_secret_fn=lambda _url: "",
        set_secret_fn=fake_set_secret,
        ffmpeg_probe_fn=fake_ffmpeg_probe,
    )
    studio_svc = WebService(
        studio_lib,
        machine=studio_machine,
        installed_tts_fn=lambda _engine: {},
        which_fn=lambda cmd: "ffmpeg.exe" if cmd == "ffmpeg" else None,
        analyze_fn=_forbid("studio_analyze"),
        translate_fn=_forbid("studio_translate"),
        assign_voices_fn=_forbid("studio_assign_voices"),
        synthesize_fn=_forbid("studio_synthesize"),
        merge_fn=_forbid("studio_merge"),
        chat_factory=_forbid("studio_chat_factory"),
        tts_probe_fn=_forbid("studio_tts_probe"),
        tts_describe_install_fn=fake_describe_install,
        tts_install_fn=_forbid("studio_tts_install"),
        get_secret_fn=lambda _url: "",
        set_secret_fn=fake_set_secret,
        ffmpeg_probe_fn=fake_ffmpeg_probe,
    )

    settings_server = create_server(
        library_dir=settings_lib,
        port=0,
        service=settings_svc,
        studio_controller=WebStudioController(settings_svc, load_catalog_fn=_forbid("settings_worker_catalog")),
    )
    studio_server = create_server(
        library_dir=studio_lib,
        port=0,
        service=studio_svc,
        studio_controller=WebStudioController(studio_svc, load_catalog_fn=_forbid("studio_worker_catalog")),
    )

    browser_cfg = {
        "chromeBin": chrome_bin,
        "settingsBaseUrl": settings_server.url,
        "studioBaseUrl": studio_server.url,
        "artifactDir": resolve_artifact_dir(tmp_path),
        "flatFiles": flat_files,
        "dirSpecs": dir_specs,
    }

    with running_web_server(settings_server), running_web_server(studio_server):
        proc = run_node_cdp_script(
            node_bin,
            E2E_SCRIPTS_DIR / "omni_batch_check.mjs",
            [json.dumps(browser_cfg, ensure_ascii=False)],
            timeout=120,
        )
        assert proc.returncode == 0 and "OMNI_BATCH_UI_E2E_OK" in proc.stdout, (
            f"OmniVoice batch UI real-browser E2E failed:\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )

    # 1. Zero forbidden backend/pipeline/install/probe/credential writes
    assert forbidden_calls == [], f"Unexpected forbidden backend calls: {forbidden_calls}"
    assert secret_writes == [], f"Unexpected secret writes: {secret_writes}"
    assert settings_machine.value("tts/engine") == "vieneu", "Batch create must never mutate saved TTS engine"

    # 2. Verify exact persisted folders & deterministic primary/extra neutral ordering on Settings server
    settings_omni_root = settings_lib / "omnivoice-voices"
    actual_folders = sorted(p.name for p in settings_omni_root.iterdir() if not p.name.startswith("."))
    assert actual_folders == ["Chi", "Duong", "Mai", "Minh Anh", "Quang", "Quốc Bảo"]

    _assert_grouped_folder(
        settings_omni_root / "Minh Anh",
        expected_label="Minh Anh",
        expected_supported_languages=("vi", "en", "ja"),
        expected_wavs={
            "neutral.wav": 1.2,
            "neutral-2.wav": 1.6,
            "neutral-3.wav": 1.9,
            "happy.wav": 1.4,
            "sad.wav": 1.7,
            "angry.wav": 2.0,
        },
    )
    _assert_grouped_folder(
        settings_omni_root / "Quốc Bảo",
        expected_label="Quốc Bảo",
        expected_supported_languages=("fr",),
        expected_wavs={
            "neutral.wav": 1.3,
            "neutral-2.wav": 1.8,
            "happy.wav": 1.5,
            "angry.wav": 2.1,
        },
        absent_emotions=("sad",),
    )
    for flat_name, dur_s in (("Mai", 1.2), ("Quang", 1.6), ("Chi", 1.4), ("Duong", 1.5)):
        _assert_grouped_folder(
            settings_omni_root / flat_name,
            expected_label=flat_name,
            expected_wavs={"neutral.wav": dur_s},
            absent_emotions=tuple(e for e in OMNI_EMOTIONS if e != "neutral"),
        )

    # 3. Verify Studio server created Ha & Khang while leaving project role assignments 100% unchanged!
    studio_omni_root = studio_lib / "omnivoice-voices"
    _assert_grouped_folder(
        studio_omni_root / "Ha",
        expected_label="Ha",
        expected_wavs={"neutral.wav": 1.3},
        expected_supported_languages=("vi", "en"),
    )
    _assert_grouped_folder(
        studio_omni_root / "Khang",
        expected_label="Khang",
        expected_wavs={"neutral.wav": 1.7},
    )
    with Project(studio_project_dir, create=False) as project:
        assignments = project.voice_assignments(TARGET, "omnivoice")
        assert assignments["narrator"][1] == legacy_voice_id
        hero_entry = next(entry for role, entry in assignments.items() if role.startswith("character:"))
        assert hero_entry[1] == legacy_voice_id, "Batch voice creation must not alter existing role assignments"
        assert hero_entry[2] is True, "Existing role lock must remain intact"
