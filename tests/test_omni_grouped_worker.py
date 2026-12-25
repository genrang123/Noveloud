"""Focused tests for grouped OmniVoice recognition, worker synthesis, probe counts, and cache invalidation."""
from __future__ import annotations

from dataclasses import asdict, dataclass
import importlib.util
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
from types import SimpleNamespace
from typing import Any
import wave

import pytest

from _omni_library import add_test_speaker
from story_audiobook.pipeline.backend import Runner
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.store import AnalysisSpan, Project
from story_audiobook.speech import local_tts, omni_presets, tts_installer, tts_worker
from story_audiobook.web.settings import probe_tts_local


def _write_pcm_wav(path: Path, *, sample_rate: int = 8000, seconds: float = 1.5, value: int = 1000) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    nframes = int(sample_rate * seconds)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(struct.pack("<h", value) * nframes)
    return path


def _make_omni_model_dir(root: Path) -> Path:
    model_dir = root / "omni-model"
    for rel in (
        "config.json",
        "model.safetensors",
        "tokenizer.json",
        "tokenizer_config.json",
        "audio_tokenizer/config.json",
        "audio_tokenizer/model.safetensors",
        "audio_tokenizer/preprocessor_config.json",
    ):
        target = model_dir / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(b"{}" if target.suffix == ".json" else b"fixture")
    return model_dir


def _make_four_wav_sources(root: Path, prefix: str = "src") -> dict[str, Path]:
    values = {"neutral": 100, "happy": 200, "sad": 300, "angry": 400}
    return {
        emotion: _write_pcm_wav(root / f"{prefix}-{emotion}.wav", value=val)
        for emotion, val in values.items()
    }


def _write_legacy_voice(
    voice_dir: Path,
    folder_id: str,
    *,
    label: str,
    language: str = "vi",
    text: str = "Xin chào, đây là giọng cũ.",
    description: str = "",
    base_voice_id: str = "",
    emotion: str = "",
    wav_value: int = 700,
) -> Path:
    folder = voice_dir / folder_id
    folder.mkdir(parents=True, exist_ok=True)
    wav = _write_pcm_wav(folder / "reference.wav", value=wav_value)
    payload: dict[str, str] = {
        "label": label,
        "language": language,
        "text": text,
        "description": description,
    }
    if base_voice_id or emotion:
        payload["base_voice_id"] = base_voice_id
        payload["emotion"] = emotion
    (folder / "voice.json").write_text(json.dumps(payload, ensure_ascii=False), encoding="utf-8")
    return wav


@dataclass(frozen=True)
class _FakePrompt:
    ref_audio: Path
    ref_audio_tokens: tuple[int, str]
    ref_text: str
    ref_rms: float


class _RecordingOmniModel:
    """Fake OmniVoice 0.2.1 model enforcing ref_text='' vs None (no ASR autoload) and real prompt tokens."""

    def __init__(self, *, supported: tuple[str, ...] = ("vi", "en")) -> None:
        self.device = SimpleNamespace(type="cpu")
        self.sampling_rate = 24000
        self._supported = set(supported)
        self.clone_calls: list[dict[str, Any]] = []
        self.generate_calls: list[tuple[list[str], list[_FakePrompt]]] = []
        self.generate_languages: list[str | list[str] | None] = []
        self.asr_loaded = False

    def supported_language_ids(self) -> set[str]:
        return set(self._supported)

    def load_asr_model(self) -> None:
        self.asr_loaded = True
        raise AssertionError("OmniVoice worker must never autoload/download Whisper ASR")

    def create_voice_clone_prompt(
        self,
        *,
        ref_audio: str,
        ref_text: str | None = None,
        preprocess_prompt: bool = True,
    ) -> _FakePrompt:
        if ref_text is None:
            self.load_asr_model()
        assert isinstance(ref_text, str)
        assert preprocess_prompt is False
        audio_path = Path(ref_audio)
        assert audio_path.is_file()
        self.clone_calls.append(
            {
                "ref_audio": audio_path,
                "ref_text": ref_text,
                "preprocess_prompt": preprocess_prompt,
            }
        )
        # Distinguish genuine reference audio tokens by reading actual WAV frame bytes.
        with wave.open(str(audio_path), "rb") as wf:
            first_sample = int(struct.unpack("<h", wf.readframes(1))[0])
        return _FakePrompt(
            ref_audio=audio_path,
            ref_audio_tokens=(first_sample, audio_path.name),
            ref_text=ref_text,
            ref_rms=0.1,
        )

    def generate(
        self,
        *,
        text: str | list[str],
        language: str | list[str] | None = None,
        voice_clone_prompt: _FakePrompt | list[_FakePrompt] | None = None,
        denoise: bool = True,
        guidance_scale: float = 2.0,
        postprocess_output: bool = True,
        fade_duration: float = 0.1,
        **kwargs: object,
    ) -> list[list[float]]:
        assert voice_clone_prompt is not None, "Must never synthesize generic voice without voice_clone_prompt"
        assert "instruct" not in kwargs or kwargs["instruct"] is None
        prompts: list[_FakePrompt] = (
            voice_clone_prompt if isinstance(voice_clone_prompt, list) else [voice_clone_prompt]
        )
        texts: list[str] = text if isinstance(text, list) else [text]
        assert len(prompts) == len(texts)
        for prompt in prompts:
            assert prompt.ref_audio_tokens is not None
            assert isinstance(prompt.ref_text, str)
        self.generate_calls.append((texts, prompts))
        self.generate_languages.append(language)
        return [[0.01, -0.01, 0.02, -0.02] for _ in texts]


def test_grouped_native_load_and_standalone_worker_script(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    model_dir = _make_omni_model_dir(tmp_path)
    voice_dir = tmp_path / "omnivoice-voices"
    voice_dir.mkdir()

    # 1) Canonical grouped preset (name + 4 clips, no transcript)
    sources = _make_four_wav_sources(tmp_path / "uploads", "minh")
    grouped_id = omni_presets.create_omni_preset(voice_dir, "Minh Nam", sources, language="vi")

    # 2) Manual user-placed grouped folder (no voice.json)
    manual_dir = voice_dir / "Lan Nu"
    _write_pcm_wav(manual_dir / "neutral.wav", value=510)
    _write_pcm_wav(manual_dir / "angry.wav", value=520)

    # 3) Legacy 32-hex preset with real transcript
    legacy_id = "a" * 32
    _write_legacy_voice(voice_dir, legacy_id, label="Legacy Speaker", text="Câu mẫu thật của giọng cũ.")

    # Host filesystem listing via local_tts (single source = omni_presets)
    disk_voices = local_tts.list_omnivoice_voices(voice_dir, "vi")
    disk_bases = local_tts.base_voices(disk_voices)
    assert len(disk_bases) == 3
    assert {v.id for v in disk_bases} >= {grouped_id, legacy_id}
    assert len(disk_voices) == 3 + 4 + 2  # 3 bases + 4 Minh variants + 2 Lan variants

    by_id = {v.id: v for v in disk_voices}
    assert by_id[grouped_id].sample_text == ""
    assert by_id[grouped_id].preview == (voice_dir / "Minh Nam" / "neutral.wav").resolve()
    assert by_id[legacy_id].sample_text == "Câu mẫu thật của giọng cũ."

    # Worker package-import load
    fake_model = _RecordingOmniModel()
    def _from_pretrained(*_args: object, **_kwargs: object) -> _RecordingOmniModel:
        return fake_model

    monkeypatch.setitem(sys.modules, "torch", SimpleNamespace(float16="float16", float32="float32"))
    monkeypatch.setitem(
        sys.modules,
        "omnivoice",
        SimpleNamespace(OmniVoice=SimpleNamespace(from_pretrained=_from_pretrained)),
    )
    worker = tts_worker.Worker()
    loaded = worker.load(
        {"engine": "omnivoice", "model_path": str(model_dir), "device": "cpu", "voice_dir": str(voice_dir)}
    )
    worker_voices = [local_tts.parse_voice_metadata(v) for v in loaded["voices"]]
    assert worker_voices == disk_voices

    # Standalone script execution with story_audiobook NOT on sys.path (simulates isolated OmniVoice venv)
    stub_pkg_dir = tmp_path / "isolated-site"
    stub_pkg_dir.mkdir()
    (stub_pkg_dir / "torch.py").write_text(
        "float16 = 'float16'\nfloat32 = 'float32'\nclass cuda:\n    @staticmethod\n    def is_available():\n        return False\n",
        encoding="utf-8",
    )
    (stub_pkg_dir / "omnivoice.py").write_text(
        (
            "from pathlib import Path\n"
            "from types import SimpleNamespace\n"
            "class OmniVoice:\n"
            "    device = SimpleNamespace(type='cpu')\n"
            "    sampling_rate = 8000\n"
            "    @classmethod\n"
            "    def from_pretrained(cls, *args, **kwargs):\n"
            "        assert kwargs.get('load_asr') is False\n"
            "        return cls()\n"
            "    def supported_language_ids(self):\n"
            "        return {'vi', 'en'}\n"
            "    def create_voice_clone_prompt(self, *, ref_audio, ref_text=None, preprocess_prompt=True):\n"
            "        assert ref_text is not None, 'ref_text must never be None (would autoload ASR)'\n"
            "        assert preprocess_prompt is False\n"
            "        assert Path(ref_audio).is_file()\n"
            "        return (Path(ref_audio).name, ref_text)\n"
            "    def generate(self, *, text, language=None, voice_clone_prompt=None, **kwargs):\n"
            "        assert voice_clone_prompt is not None\n"
            "        items = text if isinstance(text, list) else [text]\n"
            "        return [[0.05, -0.05] * 40 for _ in items]\n"
        ),
        encoding="utf-8",
    )

    worker_script = local_tts.worker_path()
    clean_env = {k: v for k, v in os.environ.items() if k != "PYTHONPATH"}
    clean_env["PYTHONPATH"] = str(stub_pkg_dir)
    proc = subprocess.Popen(
        [sys.executable, "-u", str(worker_script)],
        cwd=str(tmp_path),
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        env=clean_env,
    )
    try:
        assert proc.stdin is not None and proc.stdout is not None
        out_wav = tmp_path / "standalone-out.wav"
        angry_id = next(v.id for v in disk_voices if v.base_voice_id == grouped_id and v.emotion == "angry")
        requests = [
            {
                "command": "load",
                "engine": "omnivoice",
                "model_path": str(model_dir),
                "device": "cpu",
                "voice_dir": str(voice_dir),
            },
            {
                "command": "synthesize",
                "text": "Xin chào từ tiến trình độc lập.",
                "voice_id": angry_id,
                "language": "vi",
                "output_path": str(out_wav),
            },
            {"command": "close"},
        ]
        for req in requests:
            proc.stdin.write(json.dumps(req, ensure_ascii=False) + "\n")
        proc.stdin.flush()
        replies = [json.loads(proc.stdout.readline()) for _ in requests]
        proc.wait(timeout=10)
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()

    assert replies[0]["ok"] is True, replies[0]
    standalone_voices = [local_tts.parse_voice_metadata(v) for v in replies[0]["result"]["voices"]]
    assert [v.id for v in standalone_voices] == [v.id for v in disk_voices]
    assert replies[1]["ok"] is True, replies[1]
    assert out_wav.is_file() and out_wav.stat().st_size > 44

    # Also verify spec_from_file_location import path (without package context)
    spec = importlib.util.spec_from_file_location("_standalone_tts_worker_check", worker_script)
    assert spec is not None and spec.loader is not None
    loaded_mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded_mod)
    presets_mod = loaded_mod._load_omni_presets()
    assert [asdict(s) for s in presets_mod.read_omni_samples(voice_dir)] == [
        asdict(s) for s in omni_presets.read_omni_samples(voice_dir)
    ]


def test_grouped_emotion_switching_and_audio_only_vs_legacy_prompts(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    model_dir = _make_omni_model_dir(tmp_path)
    voice_dir = tmp_path / "omnivoice-voices"
    voice_dir.mkdir()

    # Audio-only grouped voice (4 distinct WAVs, NO transcript)
    grouped_sources = _make_four_wav_sources(tmp_path / "uploads", "hero")
    grouped_base_id = omni_presets.create_omni_preset(voice_dir, "Minh", grouped_sources, language="vi")

    # Legacy voice with real transcript (must preserve real ref_text)
    legacy_base_id = "b" * 32
    legacy_transcript = "Tôi là người kể chuyện truyền thống."
    _write_legacy_voice(voice_dir, legacy_base_id, label="Kể chuyện cũ", text=legacy_transcript, wav_value=999)

    fake_model = _RecordingOmniModel()
    def _from_pretrained(*_args: object, **_kwargs: object) -> _RecordingOmniModel:
        return fake_model

    monkeypatch.setitem(sys.modules, "torch", SimpleNamespace(float16="float16", float32="float32"))
    monkeypatch.setitem(
        sys.modules,
        "omnivoice",
        SimpleNamespace(OmniVoice=SimpleNamespace(from_pretrained=_from_pretrained)),
    )

    worker = tts_worker.Worker()
    worker.load(
        {"engine": "omnivoice", "model_path": str(model_dir), "device": "cpu", "voice_dir": str(voice_dir)}
    )
    catalog = [local_tts.parse_voice_metadata(v) for v in worker.voices()]
    emotions = Runner.emotion_voices(catalog)
    assert set(emotions) == {
        (grouped_base_id, "neutral"),
        (grouped_base_id, "happy"),
        (grouped_base_id, "sad"),
        (grouped_base_id, "angry"),
    }

    # Build a 2-volume project exercising narration, inner_thought, all 4 dialogue emotions,
    # missing emotion fallback -> neutral, and legacy voice preservation.
    ch1_text = "Đêm tối buông xuống.\nAnh thầm nghĩ.\nBình tĩnh nào.\nTuyệt quá!\nBuồn lắm.\nCút đi!\nHả?"
    ch2_text = "Tập hai tiếp tục."
    tts_cfg = local_tts.TtsConfig(
        engine="omnivoice", python=Path(sys.executable), model=model_dir, voice_dir=voice_dir
    )
    identity = local_tts.model_identity(tts_cfg)

    class _WorkerBackedSession:
        config = tts_cfg

        def synthesize_batch(self, clips: list[tuple[str, str, str, Path]], **_kw: object) -> None:
            worker.synthesize_batch(
                {
                    "clips": [
                        {"text": text, "voice_id": vid, "language": lang, "output_path": str(out)}
                        for text, vid, lang, out in clips
                    ]
                }
            )

    def fake_encode(clips: list[Path], output: Path, **_kw: object) -> None:
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_bytes(b"ID3-MP3")

    monkeypatch.setattr("story_audiobook.pipeline.backend.encode_chapter", fake_encode)

    with Project(tmp_path / "book", create=True) as project:
        project.edit_chapters([DraftChapter("Ch 1", ch1_text)])
        # Add volume 2 to verify cross-volume assignment stays on base voice ID
        vol2_src = tmp_path / "vol2.txt"
        vol2_src.write_text(ch2_text, encoding="utf-8")
        project.append_volume(vol2_src, [DraftChapter("Ch 2", ch2_text)])
        lines = ch1_text.splitlines(keepends=True)
        offsets: list[tuple[int, int]] = []
        cursor = 0
        for line in lines:
            offsets.append((cursor, cursor + len(line)))
            cursor += len(line)
        with project.db:
            project.apply_analysis(
                1,
                0,
                len(ch1_text),
                [
                    AnalysisSpan(*offsets[0], "narrator", ""),
                    AnalysisSpan(*offsets[1], "character", "Minh"),
                    AnalysisSpan(*offsets[2], "character", "Minh"),
                    AnalysisSpan(*offsets[3], "character", "Minh"),
                    AnalysisSpan(*offsets[4], "character", "Minh"),
                    AnalysisSpan(*offsets[5], "character", "Minh"),
                    AnalysisSpan(*offsets[6], "character", "Minh"),
                ],
                [],
                {},
            )
            ch1_spans = project.spans(1)
            span_modes = [
                ("narration", "neutral"),
                ("inner_thought", "angry"),
                ("dialogue", "neutral"),
                ("dialogue", "happy"),
                ("dialogue", "sad"),
                ("dialogue", "angry"),
                ("dialogue", "surprised"),
            ]
            for span_row, (seg_type, emo) in zip(ch1_spans, span_modes, strict=True):
                project.db.execute(
                    "UPDATE spans SET segment_type=?, emotion=? WHERE id=?",
                    (seg_type, emo, span_row.id),
                )
            project.apply_analysis(
                2,
                0,
                len(ch2_text),
                [AnalysisSpan(0, len(ch2_text), "character", "Minh")],
                [],
                {},
            )
            ch2_span = project.spans(2)[0]
            project.db.execute(
                "UPDATE spans SET segment_type=?, emotion=? WHERE id=?",
                ("dialogue", "happy", ch2_span.id),
            )
            project.set_voice("original", "narrator", identity, legacy_base_id, True)
            project.set_voice("original", "character:1", identity, grouped_base_id, True)

        runner = Runner(project)
        base_ids = {v.id for v in local_tts.base_voices(catalog)}
        assert grouped_base_id in base_ids and legacy_base_id in base_ids
        assert emotions[(grouped_base_id, "angry")] not in base_ids

        chapters = project.chapters()
        assert runner.audio_chapter(
            chapters[0],
            "original",
            _WorkerBackedSession(),  # type: ignore[arg-type]
            identity,
            "vi",
            base_ids,
            lambda: False,
            emotion_voices=emotions,
        )
        assert runner.audio_chapter(
            chapters[1],
            "original",
            _WorkerBackedSession(),  # type: ignore[arg-type]
            identity,
            "vi",
            base_ids,
            lambda: False,
            emotion_voices=emotions,
        )

    assert not fake_model.asr_loaded
    # Map synthesized text -> prompt audio token (first_sample, filename) and ref_text
    synthesized_by_text: dict[str, tuple[tuple[int, str], str]] = {}
    for texts, prompts in fake_model.generate_calls:
        for txt, prompt in zip(texts, prompts, strict=True):
            synthesized_by_text[txt.strip()] = (prompt.ref_audio_tokens, prompt.ref_text)

    # Narration uses legacy voice with real transcript preserved
    assert synthesized_by_text["Đêm tối buông xuống."] == ((999, "reference.wav"), legacy_transcript)
    # Inner thought stays on grouped base voice (neutral.wav), NOT angry.wav, with ref_text == ""
    assert synthesized_by_text["Anh thầm nghĩ."] == ((100, "neutral.wav"), "")
    # Each dialogue emotion switches to its exact WAV with ref_text == "" (never fabricated, never None)
    assert synthesized_by_text["Bình tĩnh nào."] == ((100, "neutral.wav"), "")
    assert synthesized_by_text["Tuyệt quá!"] == ((200, "happy.wav"), "")
    assert synthesized_by_text["Buồn lắm."] == ((300, "sad.wav"), "")
    assert synthesized_by_text["Cút đi!"] == ((400, "angry.wav"), "")
    # Unknown emotion ('surprised') falls back to neutral variant WAV
    assert synthesized_by_text["Hả?"] == ((100, "neutral.wav"), "")
    # Volume 2 reuses cross-volume base assignment and routes happy dialogue to happy.wav
    assert synthesized_by_text["Tập hai tiếp tục."] == ((200, "happy.wav"), "")

    # Verify every audio-only clone call used ref_text="" (never None) and preprocess_prompt=False
    audio_only_calls = [c for c in fake_model.clone_calls if Path(str(c["ref_audio"])).parent.name == "Minh"]
    assert len(audio_only_calls) >= 4
    assert all(c["ref_text"] == "" and c["preprocess_prompt"] is False for c in audio_only_calls)

    # Missing reference WAV must fail explicitly rather than falling back to generic synthesis
    angry_vid = emotions[(grouped_base_id, "angry")]
    worker._omni_prompts.pop(angry_vid, None)  # pyright: ignore[reportPrivateUsage]
    (voice_dir / "Minh" / "angry.wav").unlink()
    with pytest.raises(ValueError, match="Không tìm thấy tệp WAV mẫu"):
        worker.synthesize(
            {
                "text": "Thử lỗi.",
                "voice_id": angry_vid,
                "language": "vi",
                "output_path": str(tmp_path / "missing-ref.wav"),
            }
        )


def test_probe_counts_33_unique_base_voices_not_165_and_leaves_vieneu_kokoro_unchanged(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    model_dir = _make_omni_model_dir(tmp_path)
    voice_dir = tmp_path / "omnivoice-voices"
    voice_dir.mkdir()
    sources = _make_four_wav_sources(tmp_path / "uploads", "seed")

    for idx in range(33):
        add_test_speaker(voice_dir, f"Giong {idx:02d}", sources)

    all_disk = local_tts.list_omnivoice_voices(voice_dir, "vi")
    assert len(all_disk) == 165  # 33 base + 33 * 4 internal emotion variants
    assert len(local_tts.base_voices(all_disk)) == 33

    # Installer status also recognizes grouped presets cleanly
    fake_site = tmp_path / "omni-py" / "Lib" / "site-packages"
    for pkg in ("omnivoice", "torch", "transformers", "safetensors", "soundfile"):
        (fake_site / pkg).mkdir(parents=True, exist_ok=True)
    fake_py = tmp_path / "omni-py" / "Scripts" / "python.exe"
    fake_py.parent.mkdir(parents=True, exist_ok=True)
    fake_py.write_bytes(b"")
    status = tts_installer.describe_tts_install(
        "omnivoice",
        profile={"python": str(fake_py), "model": str(model_dir), "device": "cpu"},
        voice_dir=voice_dir,
        target_language="vi",
    )
    assert status["status"] == "ready"

    # Probe with 33 grouped voices (165 session entries) must report voice_count == 33 and pick a base voice
    synthesized: list[tuple[str, str, str]] = []

    class _FakeSession:
        def __init__(self, config: local_tts.TtsConfig, *, timeout: float = 60.0) -> None:
            self.config = config
            self.timeout = timeout
            if config.engine == "omnivoice":
                # Deliberately put emotion variants FIRST to prove probe selects a neutral/base voice!
                variants = [v for v in all_disk if v.base_voice_id]
                bases = [v for v in all_disk if not v.base_voice_id]
                self._catalog = variants + bases
            elif config.engine == "vieneu":
                self._catalog = [
                    local_tts.Voice(id="vn_1", label="Ngọc", language="vi"),
                    local_tts.Voice(id="vn_2", label="Minh", language="vi"),
                ]
            else:
                self._catalog = [
                    local_tts.Voice(id="af_maple", label="Maple", language="en-US"),
                    local_tts.Voice(id="bf_vale", label="Vale", language="en-GB"),
                ]

        def __enter__(self) -> _FakeSession:
            return self

        def __exit__(self, *_args: object) -> None:
            return None

        def voices(self, language: str | None = None) -> list[local_tts.Voice]:
            if language is None:
                return list(self._catalog)
            req = language.strip().replace("_", "-").lower().split("-")[0]
            return [v for v in self._catalog if v.language.strip().replace("_", "-").lower().split("-")[0] == req]

        def synthesize(self, text: str, voice_id: str, language: str, output: Path) -> None:
            synthesized.append((self.config.engine, voice_id, language))
            _write_pcm_wav(output, seconds=0.2)

    monkeypatch.setattr("story_audiobook.web.settings.TtsSession", _FakeSession)

    omni_cfg = local_tts.TtsConfig(
        engine="omnivoice", python=Path(sys.executable), model=model_dir, voice_dir=voice_dir
    )
    cache_path = tmp_path / "voice-catalog-cache.json"
    omni_result = probe_tts_local(omni_cfg, voice_cache_path=cache_path)
    assert omni_result["ok"] is True
    assert omni_result["verified"] is True
    assert omni_result["voice_count"] == 33
    assert "(33 giọng)" in omni_result["message"]
    assert "[" not in omni_result["sample_voice_label"]
    # Verify synthesized voice was a base voice (not an emotion variant)
    probed_voice_id = synthesized[0][1]
    assert probed_voice_id in {v.id for v in local_tts.base_voices(all_disk)}
    # Verify full catalog (including all 132 emotion variants) was persisted in cache
    cached = local_tts.load_cached_voices(cache_path, omni_cfg, "vi")
    assert cached is not None and len(cached) == 165

    # VieNeu and Kokoro counts remain unchanged
    hf_cache = tmp_path / "hf-cache"
    hf_cache.mkdir()
    vieneu_model = tmp_path / "vieneu-model"
    vieneu_model.mkdir()
    (vieneu_model / "config.json").write_text("{}", encoding="utf-8")
    vieneu_cfg = local_tts.TtsConfig(
        engine="vieneu", python=Path(sys.executable), model=vieneu_model, hf_cache=hf_cache
    )
    vieneu_res = probe_tts_local(vieneu_cfg, voice_cache_path=cache_path)
    assert vieneu_res["verified"] is True and vieneu_res["voice_count"] == 2

    kokoro_model = tmp_path / "kokoro-model"
    kokoro_model.mkdir()
    (kokoro_model / "tokens.txt").write_text("a 1\n", encoding="utf-8")
    kokoro_cfg = local_tts.TtsConfig(engine="kokoro", python=Path(sys.executable), model=kokoro_model)
    kokoro_res = probe_tts_local(kokoro_cfg, voice_cache_path=cache_path)
    assert kokoro_res["verified"] is True and kokoro_res["voice_count"] == 2

    # Edge case: OmniVoice session returning ONLY variants (no usable base voice) -> unverified, count 0
    class _VariantsOnlySession(_FakeSession):
        def __init__(self, config: local_tts.TtsConfig, *, timeout: float = 60.0) -> None:
            super().__init__(config, timeout=timeout)
            self._catalog = [v for v in all_disk if v.base_voice_id]

    monkeypatch.setattr("story_audiobook.web.settings.TtsSession", _VariantsOnlySession)
    only_var_res = probe_tts_local(omni_cfg)
    assert only_var_res["ok"] is True
    assert only_var_res["verified"] is False
    assert only_var_res["voice_count"] == 0


def test_cache_mutation_keys_invalidation_for_four_wavs_metadata_stale_and_legacy(tmp_path: Path) -> None:
    model_dir = _make_omni_model_dir(tmp_path)
    voice_dir = tmp_path / "omnivoice-voices"
    voice_dir.mkdir()
    sources = _make_four_wav_sources(tmp_path / "uploads", "cache")
    base_id = omni_presets.create_omni_preset(voice_dir, "Minh", sources, language="vi")

    omni_cfg = local_tts.TtsConfig(
        engine="omnivoice", python=Path(sys.executable), model=model_dir, voice_dir=voice_dir
    )
    cache_path = tmp_path / "voice-cache.json"
    identity_before = local_tts.model_identity(omni_cfg)

    initial_voices = local_tts.list_omnivoice_voices(voice_dir, "vi")
    assert len(initial_voices) == 5
    local_tts.save_cached_voices(cache_path, omni_cfg, "vi", initial_voices)
    assert local_tts.load_cached_voices(cache_path, omni_cfg, "vi") == initial_voices

    # Mutate each of the 4 WAV clips (same frame count / byte size!) -> every mutation must change key & invalidate
    folder = voice_dir / "Minh"
    seen_keys = {local_tts.catalog_cache_key(omni_cfg)}
    for idx, emotion in enumerate(("neutral", "happy", "sad", "angry"), start=1):
        wav_path = folder / f"{emotion}.wav"
        _write_pcm_wav(wav_path, value=1000 + idx * 77)
        key_after = local_tts.catalog_cache_key(omni_cfg)
        assert key_after not in seen_keys, f"Mutating {emotion}.wav did not change catalog_cache_key"
        seen_keys.add(key_after)
        assert local_tts.load_cached_voices(cache_path, omni_cfg, "vi") is None
        # Re-save and verify fresh cache hit
        fresh = local_tts.list_omnivoice_voices(voice_dir, "vi")
        local_tts.save_cached_voices(cache_path, omni_cfg, "vi", fresh)
        assert local_tts.load_cached_voices(cache_path, omni_cfg, "vi") == fresh

    # Mutate voice.json metadata (same length label change) -> key changes & cache invalidates
    meta_path = folder / "voice.json"
    meta = json.loads(meta_path.read_text(encoding="utf-8"))
    meta["label"] = "Linh"
    meta_path.write_text(json.dumps(meta, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    key_meta = local_tts.catalog_cache_key(omni_cfg)
    assert key_meta not in seen_keys
    seen_keys.add(key_meta)
    assert local_tts.load_cached_voices(cache_path, omni_cfg, "vi") is None

    # Adding a legacy 32-hex voice preserves legacy ID and invalidates cache without changing model_identity
    legacy_id = "c" * 32
    _write_legacy_voice(voice_dir, legacy_id, label="Giọng cũ", text="Mẫu cũ.")
    key_legacy = local_tts.catalog_cache_key(omni_cfg)
    assert key_legacy not in seen_keys
    seen_keys.add(key_legacy)
    assert local_tts.load_cached_voices(cache_path, omni_cfg, "vi") is None
    assert local_tts.model_identity(omni_cfg) == identity_before

    combined = local_tts.list_omnivoice_voices(voice_dir, "vi")
    assert {v.id for v in local_tts.base_voices(combined)} == {base_id, legacy_id}
    local_tts.save_cached_voices(cache_path, omni_cfg, "vi", combined)
    assert local_tts.load_cached_voices(cache_path, omni_cfg, "vi") == combined

    # Stale pre-grouped cache entry (wrong digest key) never returns stale data
    stale_payload = {
        "version": 1,
        "entries": {
            f"{identity_before}:voices=000000000000000000000000": {
                "vi": [
                    {
                        "id": "stale-id",
                        "label": "Stale",
                        "language": "vi",
                        "preview": str(folder / "neutral.wav"),
                    }
                ]
            }
        },
    }
    cache_path.write_text(json.dumps(stale_payload, ensure_ascii=False), encoding="utf-8")
    assert local_tts.load_cached_voices(cache_path, omni_cfg, "vi") is None

    # Cache entry pointing to a deleted preview WAV is rejected even if key matched
    local_tts.save_cached_voices(cache_path, omni_cfg, "vi", combined)
    (voice_dir / legacy_id / "reference.wav").unlink()
    assert local_tts.load_cached_voices(cache_path, omni_cfg, "vi") is None


def test_sparse_and_multi_neutral_fallback_and_worker_cache_invalidation(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    model_dir = _make_omni_model_dir(tmp_path)
    voice_dir = tmp_path / "omnivoice-voices"
    voice_dir.mkdir()
    uploads = tmp_path / "uploads"

    n1 = _write_pcm_wav(uploads / "n1.wav", value=111)
    n2 = _write_pcm_wav(uploads / "n2.wav", value=222)
    h1 = _write_pcm_wav(uploads / "h1.wav", value=333)
    s1 = _write_pcm_wav(uploads / "s1.wav", value=444)

    # Sparse preset: 2 neutral clips + happy ONLY (no sad, no angry, no synthetic files).
    base_id = omni_presets.create_omni_preset(
        voice_dir,
        "Thu",
        {"neutral": [n1, n2], "happy": h1},
        language="vi",
    )
    assert {p.name for p in (voice_dir / "Thu").iterdir()} == {
        "neutral.wav",
        "neutral-2.wav",
        "happy.wav",
        "voice.json",
    }

    fake_model = _RecordingOmniModel()

    def _from_pretrained(*_args: object, **_kwargs: object) -> _RecordingOmniModel:
        return fake_model

    monkeypatch.setitem(sys.modules, "torch", SimpleNamespace(float16="float16", float32="float32"))
    monkeypatch.setitem(
        sys.modules,
        "omnivoice",
        SimpleNamespace(OmniVoice=SimpleNamespace(from_pretrained=_from_pretrained)),
    )

    worker = tts_worker.Worker()
    worker.load(
        {"engine": "omnivoice", "model_path": str(model_dir), "device": "cpu", "voice_dir": str(voice_dir)}
    )
    catalog = [local_tts.parse_voice_metadata(v) for v in worker.voices()]
    emotions = Runner.emotion_voices(catalog)
    # Only actual emotions produce variants.
    assert set(emotions) == {(base_id, "neutral"), (base_id, "happy")}

    omni_cfg = local_tts.TtsConfig(
        engine="omnivoice", python=Path(sys.executable), model=model_dir, voice_dir=voice_dir
    )
    cache_path = tmp_path / "voice-cache.json"
    local_tts.save_cached_voices(cache_path, omni_cfg, "vi", catalog)
    assert local_tts.load_cached_voices(cache_path, omni_cfg, "vi") == catalog
    key0 = local_tts.catalog_cache_key(omni_cfg)

    # Render dialogue with neutral, happy, sad (missing), angry (missing) -> sad & angry use real neutral fallback.
    ch_text = "Bình thường.\nVui quá!\nBuồn rồi.\nTức thật!"
    identity = local_tts.model_identity(omni_cfg)

    class _WorkerBackedSession:
        config = omni_cfg

        def synthesize_batch(self, clips: list[tuple[str, str, str, Path]], **_kw: object) -> None:
            worker.synthesize_batch(
                {
                    "clips": [
                        {"text": text, "voice_id": vid, "language": lang, "output_path": str(out)}
                        for text, vid, lang, out in clips
                    ]
                }
            )

    def fake_encode(clips: list[Path], output: Path, **_kw: object) -> None:
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_bytes(b"ID3-MP3")

    monkeypatch.setattr("story_audiobook.pipeline.backend.encode_chapter", fake_encode)

    with Project(tmp_path / "sparse-book", create=True) as project:
        project.edit_chapters([DraftChapter("Ch 1", ch_text)])
        lines = ch_text.splitlines(keepends=True)
        offsets: list[tuple[int, int]] = []
        cursor = 0
        for line in lines:
            offsets.append((cursor, cursor + len(line)))
            cursor += len(line)
        with project.db:
            project.apply_analysis(
                1,
                0,
                len(ch_text),
                [AnalysisSpan(*off, "character", "Thu") for off in offsets],
                [],
                {},
            )
            for span_row, emo in zip(project.spans(1), ("neutral", "happy", "sad", "angry"), strict=True):
                project.db.execute(
                    "UPDATE spans SET segment_type=?, emotion=? WHERE id=?",
                    ("dialogue", emo, span_row.id),
                )
            project.set_voice("original", "character:1", identity, base_id, True)

        runner = Runner(project)
        assert runner.audio_chapter(
            project.chapters()[0],
            "original",
            _WorkerBackedSession(),  # type: ignore[arg-type]
            identity,
            "vi",
            {base_id},
            lambda: False,
            emotion_voices=emotions,
        )

    synthesized: dict[str, tuple[int, str]] = {}
    for texts, prompts in fake_model.generate_calls:
        for txt, prompt in zip(texts, prompts, strict=True):
            synthesized[txt.strip()] = prompt.ref_audio_tokens

    assert synthesized["Bình thường."] == (111, "neutral.wav")
    assert synthesized["Vui quá!"] == (333, "happy.wav")
    assert synthesized["Buồn rồi."] == (111, "neutral.wav")
    assert synthesized["Tức thật!"] == (111, "neutral.wav")

    # Promote retained neutral #2 to primary -> invalidates digest, disk cache, AND worker cached prompt!
    happy_vid = emotions[(base_id, "happy")]
    d1 = omni_presets.update_omni_preset(voice_dir, base_id, primary_neutral=2)
    assert d1["samples"] == {"neutral": 2, "happy": 1, "sad": 0, "angry": 0}
    key1 = local_tts.catalog_cache_key(omni_cfg)
    assert key1 != key0
    assert local_tts.load_cached_voices(cache_path, omni_cfg, "vi") is None

    fake_model.generate_calls.clear()
    worker.synthesize(
        {
            "text": "Giọng neutral mới.",
            "voice_id": base_id,
            "language": "vi",
            "output_path": str(tmp_path / "after-primary-swap.wav"),
        }
    )
    assert fake_model.generate_calls[-1][1][0].ref_audio_tokens == (222, "neutral.wav")

    # Rename Thu -> Thu Mới, add sad, remove happy -> worker refreshes catalog, resolves new path & sad, rejects removed happy.
    d2 = omni_presets.update_omni_preset(
        voice_dir,
        base_id,
        name="Thu Mới",
        samples={"sad": s1},
        remove=("happy",),
        expected_revision=d1["revision"],
    )
    assert d2["label"] == "Thu Mới"
    assert d2["samples"] == {"neutral": 2, "happy": 0, "sad": 1, "angry": 0}
    assert local_tts.catalog_cache_key(omni_cfg) != key1

    refreshed = [local_tts.parse_voice_metadata(v) for v in worker.voices()]
    refreshed_emotions = Runner.emotion_voices(refreshed)
    assert set(refreshed_emotions) == {(base_id, "neutral"), (base_id, "sad")}
    sad_vid = refreshed_emotions[(base_id, "sad")]

    # Removed happy fails cleanly even if caller kept old variant ID.
    with pytest.raises(ValueError, match="Unknown voice_id|Không tìm thấy tệp WAV mẫu"):
        worker.synthesize(
            {
                "text": "Thử happy đã xóa.",
                "voice_id": happy_vid,
                "language": "vi",
                "output_path": str(tmp_path / "removed-happy.wav"),
            }
        )

    # New sad variant and renamed base synthesize from Thu Mới/.
    fake_model.generate_calls.clear()
    worker.synthesize(
        {
            "text": "Giọng buồn mới.",
            "voice_id": sad_vid,
            "language": "vi",
            "output_path": str(tmp_path / "new-sad.wav"),
        }
    )
    assert fake_model.generate_calls[-1][1][0].ref_audio_tokens == (444, "sad.wav")
    assert fake_model.generate_calls[-1][1][0].ref_audio == (voice_dir / "Thu Mới" / "sad.wav").resolve()

    # Delete preset -> invalidates cache and evicts worker references/prompts.
    key2 = local_tts.catalog_cache_key(omni_cfg)
    local_tts.save_cached_voices(cache_path, omni_cfg, "vi", refreshed)
    assert local_tts.load_cached_voices(cache_path, omni_cfg, "vi") == refreshed

    omni_presets.delete_omni_preset(voice_dir, base_id, expected_revision=d2["revision"])
    assert local_tts.catalog_cache_key(omni_cfg) != key2
    assert local_tts.load_cached_voices(cache_path, omni_cfg, "vi") is None
    with pytest.raises(ValueError, match="Không tìm thấy tệp WAV mẫu|Unknown voice_id"):
        worker.synthesize(
            {
                "text": "Sau khi xóa.",
                "voice_id": base_id,
                "language": "vi",
                "output_path": str(tmp_path / "after-delete.wav"),
            }
        )
    assert worker.voices() == []


def test_voice_supports_language_semantics_and_metadata_validation() -> None:
    multi = local_tts.Voice(
        id="v1",
        label="Bilingual",
        language="vi",
        supported_languages=("vi", "fr"),
    )
    assert multi.supports_language("vi")
    assert multi.supports_language("fr")
    assert multi.supports_language("fr-FR")
    assert not multi.supports_language("de")
    assert not multi.supports_language("")

    # Removing primary from explicit tags makes it ineligible for primary while keeping reference language separate.
    retagged_fr_only = local_tts.Voice(
        id="v1",
        label="Bilingual",
        language="vi",
        supported_languages=("fr",),
    )
    assert retagged_fr_only.language == "vi"
    assert not retagged_fr_only.supports_language("vi")
    assert retagged_fr_only.supports_language("fr")
    assert not retagged_fr_only.supports_language("de")

    # Legacy/non-Omni voices with no explicit array keep previous primary + region semantics.
    legacy_us = local_tts.Voice(id="af_maple", label="Maple", language="en-US")
    assert legacy_us.supported_languages == ()
    assert legacy_us.supports_language("en")
    assert legacy_us.supports_language("en-US")
    assert not legacy_us.supports_language("en-GB")

    parsed = local_tts.parse_voice_metadata(
        {
            "id": "v1",
            "label": "Bilingual",
            "language": "vi",
            "supported_languages": ["vi", "FR", "fr"],
        }
    )
    assert parsed.supported_languages == ("vi", "fr")
    assert local_tts.parse_voice_metadata({"id": "k1", "label": "K1", "language": "en-US"}).supported_languages == ()

    for bad_tags in ([], "fr", None, ["", "vi"], ["vi\n"]):
        with pytest.raises(RuntimeError, match="language metadata"):
            local_tts.parse_voice_metadata(
                {"id": "v1", "label": "B", "language": "vi", "supported_languages": bad_tags}
            )


def test_omni_multilang_vi_fr_variant_retag_warm_worker_cache_and_workflow(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from story_audiobook.pipeline import workflow
    from story_audiobook.pipeline.voice_selection import propose_voices

    model_dir = _make_omni_model_dir(tmp_path)
    voice_dir = tmp_path / "omnivoice-voices"
    cache_path = tmp_path / "voice-catalog-cache.json"
    sources = _make_four_wav_sources(tmp_path / "uploads", "claire")

    base_id = omni_presets.create_omni_preset(
        voice_dir,
        "Claire",
        {"neutral": sources["neutral"], "happy": sources["happy"]},
        language="vi",
        supported_languages=["vi", "fr"],
    )

    omni_cfg = local_tts.TtsConfig(
        engine="omnivoice",
        python=Path(sys.executable),
        model=model_dir,
        voice_dir=voice_dir,
    )
    identity = local_tts.model_identity(omni_cfg)

    # 1) Fast live catalog & global vs target reads: vi+fr usable for vi & fr, never de.
    global_voices = local_tts.list_omnivoice_voices(voice_dir, None)
    fr_voices = local_tts.fast_voice_catalog(omni_cfg, "fr", cache_path=cache_path)
    vi_voices = local_tts.fast_voice_catalog(omni_cfg, "vi", cache_path=cache_path)
    de_voices = local_tts.fast_voice_catalog(omni_cfg, "de", cache_path=cache_path)
    assert fr_voices is not None and vi_voices is not None and de_voices is not None
    assert len(global_voices) == 3  # base + neutral + happy
    assert all(v.supported_languages == ("vi", "fr") for v in global_voices)
    assert {v.id for v in fr_voices} == {v.id for v in global_voices}
    assert {v.id for v in vi_voices} == {v.id for v in global_voices}
    assert de_voices == []

    # Cache round-trip preserves supported_languages and filters per language.
    local_tts.save_cached_voices(cache_path, omni_cfg, "fr", global_voices)
    local_tts.save_cached_voices(cache_path, omni_cfg, "vi", global_voices)
    cached_fr = local_tts.load_cached_voices(cache_path, omni_cfg, "fr")
    assert cached_fr is not None and {v.id for v in cached_fr} == {v.id for v in global_voices}
    assert local_tts.load_cached_voices(cache_path, omni_cfg, "de") is None

    # 2) Warm Worker + TtsSession single & batch synthesis for fr (never de) with emotion variants.
    fake_model = _RecordingOmniModel(supported=("vi", "fr", "de"))

    def _from_pretrained_multi(*_args: object, **_kwargs: object) -> _RecordingOmniModel:
        return fake_model

    monkeypatch.setitem(sys.modules, "torch", SimpleNamespace(float16="float16", float32="float32"))
    monkeypatch.setitem(
        sys.modules,
        "omnivoice",
        SimpleNamespace(OmniVoice=SimpleNamespace(from_pretrained=_from_pretrained_multi)),
    )

    worker = tts_worker.Worker()
    load_res = worker.load(
        {"engine": "omnivoice", "model_path": str(model_dir), "device": "cpu", "voice_dir": str(voice_dir)}
    )
    emotions = Runner.emotion_voices([local_tts.parse_voice_metadata(v) for v in load_res["voices"]])
    happy_vid = emotions[(base_id, "happy")]

    session = local_tts.TtsSession.__new__(local_tts.TtsSession)
    session.config = omni_cfg
    session.timeout = 30.0
    session._pause = None  # pyright: ignore[reportPrivateUsage]
    session._process = SimpleNamespace(poll=lambda: None)  # type: ignore[assignment]  # pyright: ignore[reportPrivateUsage]
    parsed_voices = [local_tts.parse_voice_metadata(v) for v in load_res["voices"]]
    session._voices = parsed_voices  # pyright: ignore[reportPrivateUsage]
    session._voice_map = {v.id: v for v in parsed_voices}  # pyright: ignore[reportPrivateUsage]
    session._supports_voices_refresh = bool(load_res.get("supports_voices_refresh"))  # pyright: ignore[reportPrivateUsage]

    worker_cmds: list[str] = []

    def _dispatch_request(cmd: str, **kw: Any) -> Any:
        worker_cmds.append(cmd)
        return worker.dispatch({"command": cmd, **kw})

    def _dispatch_send(cmd: str, args: dict[str, Any], **_kw: Any) -> Any:
        worker_cmds.append(cmd)
        return worker.dispatch({"command": cmd, **args})

    digest_calls = 0
    real_digest = local_tts.omni_presets.omni_voice_dir_digest

    def _count_digest(path: Path | None) -> str:
        nonlocal digest_calls
        digest_calls += 1
        return real_digest(path)

    monkeypatch.setattr(local_tts.omni_presets, "omni_voice_dir_digest", _count_digest)
    monkeypatch.setattr(session, "_request", _dispatch_request)
    monkeypatch.setattr(session, "_send_request", _dispatch_send)

    assert {v.id for v in session.voices("fr")} == {base_id, emotions[(base_id, "neutral")], happy_vid}
    assert session.voices("de") == []
    assert worker_cmds == ["voices", "voices"]
    assert digest_calls == 0
    worker_cmds.clear()

    # Single & batch synth for 'fr' must pass language='fr' (NOT reference language 'vi') to model.generate!
    single_fr_out = tmp_path / "single-fr.wav"
    session.synthesize("Bonjour Claire.", happy_vid, "fr", single_fr_out)
    assert single_fr_out.is_file()
    assert fake_model.generate_languages[-1] == "fr"
    assert fake_model.generate_calls[-1][1][0].ref_audio_tokens == (200, "happy.wav")
    assert worker_cmds == ["synthesize"]
    assert digest_calls == 0
    worker_cmds.clear()

    batch_out_0 = tmp_path / "batch-fr-0.wav"
    batch_out_1 = tmp_path / "batch-fr-1.wav"
    session.synthesize_batch(
        [
            ("Ligne neutre.", base_id, "fr", batch_out_0),
            ("Ligne joyeuse!", happy_vid, "fr", batch_out_1),
        ]
    )
    assert batch_out_0.is_file() and batch_out_1.is_file()
    assert fake_model.generate_languages[-1] == ["fr", "fr"]
    assert [p.ref_audio_tokens for p in fake_model.generate_calls[-1][1]] == [
        (100, "neutral.wav"),
        (200, "happy.wav"),
    ]
    assert worker_cmds == ["synthesize_batch"]
    assert digest_calls == 0
    worker_cmds.clear()

    # Unsupported 'de' must fail BEFORE calling model.generate (both session and direct worker).
    gen_count_before = len(fake_model.generate_calls)
    with pytest.raises(ValueError, match="incompatible|requires language"):
        session.synthesize("Hallo.", base_id, "de", tmp_path / "bad-de.wav")
    with pytest.raises(ValueError, match="incompatible|requires language"):
        session.synthesize_batch([("Hallo.", base_id, "de", tmp_path / "bad-de-batch.wav")])
    with pytest.raises(ValueError, match="requires language"):
        worker.synthesize(
            {"text": "Hallo.", "voice_id": happy_vid, "language": "de", "output_path": str(tmp_path / "w-de.wav")}
        )
    assert len(fake_model.generate_calls) == gen_count_before

    # 3) Retag vi+fr -> fr ONLY (removing primary 'vi') while worker + session are warm!
    detail = omni_presets.get_omni_preset(voice_dir, base_id)
    d_fr_only = omni_presets.update_omni_preset(
        voice_dir,
        base_id,
        supported_languages=["fr"],
        expected_revision=detail["revision"],
    )
    # Disk cache key changed -> stale 'vi' cache is no longer valid and fast live catalog returns [] for 'vi'.
    assert local_tts.load_cached_voices(cache_path, omni_cfg, "vi") is None
    assert local_tts.fast_voice_catalog(omni_cfg, "vi", cache_path=cache_path) == []
    # Warm session & warm worker immediately reject 'vi' (primary removed!) on both single & batch, while 'fr' works.
    assert session.voices("vi") == []
    assert {v.id for v in session.voices("fr")} == {base_id, emotions[(base_id, "neutral")], happy_vid}
    gen_count_before = len(fake_model.generate_calls)
    with pytest.raises(ValueError, match="incompatible|requires language"):
        session.synthesize("Xin chào.", base_id, "vi", tmp_path / "revoked-vi.wav")
    with pytest.raises(ValueError, match="requires language"):
        worker.synthesize(
            {"text": "Xin chào.", "voice_id": happy_vid, "language": "vi", "output_path": str(tmp_path / "w-vi.wav")}
        )
    with pytest.raises(ValueError, match="requires language"):
        worker.synthesize_batch(
            {
                "clips": [
                    {"text": "Xin chào.", "voice_id": base_id, "language": "vi", "output_path": str(tmp_path / "wb-vi.wav")}
                ]
            }
        )
    assert len(fake_model.generate_calls) == gen_count_before

    still_fr_out = tmp_path / "still-fr.wav"
    worker.synthesize(
        {"text": "Toujours français.", "voice_id": base_id, "language": "fr", "output_path": str(still_fr_out)}
    )
    assert still_fr_out.is_file()
    assert fake_model.generate_languages[-1] == "fr"

    # 4) Workflow: assign + synthesize French chapter (single & batch, with variants), then revoke 'fr'.
    def _open_session(*_args: object, **_kwargs: object) -> _NullExitSession:
        return _NullExitSession(session)

    def _fake_encode(_clips: list[Path], out: Path, **_kwargs: object) -> None:
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_bytes(b"MP3")

    monkeypatch.setattr(workflow, "TtsSession", _open_session)
    monkeypatch.setattr("story_audiobook.pipeline.backend.encode_chapter", _fake_encode)

    with Project(tmp_path / "fr-book", create=True) as project:
        src_text = "Đêm xuống.\nVui quá!"
        project.edit_chapters([DraftChapter("Ch 1", src_text)])
        lines = src_text.splitlines(keepends=True)
        with project.db:
            project.apply_analysis(
                1,
                0,
                len(src_text),
                [
                    AnalysisSpan(0, len(lines[0]), "narrator", ""),
                    AnalysisSpan(len(lines[0]), len(src_text), "character", "Claire"),
                ],
                [],
                {},
            )
            sp0, sp1 = project.spans(1)
            project.db.execute("UPDATE spans SET segment_type=?, emotion=? WHERE id=?", ("narration", "neutral", sp0.id))
            project.db.execute("UPDATE spans SET segment_type=?, emotion=? WHERE id=?", ("dialogue", "happy", sp1.id))
            project.save_generated(1, "fr", {sp0.id: "La nuit tombe.", sp1.id: "Quelle joie !"})

        # Direct propose_voices with unfiltered global catalog filters out non-matching languages.
        with pytest.raises(ValueError, match="Không có giọng phù hợp"):
            propose_voices(project, "de", identity, global_voices, {"narrator": "Narrator"})

        from story_audiobook.pipeline.voice_policy import save_voice_policy

        save_voice_policy(project, "omnivoice", "fr", [base_id], True)
        assigned = workflow.assign_book_voices(
            project, omni_cfg, lambda _: None, lambda: False, voice_strategy="local", version="fr", voice_cache_path=cache_path
        )
        assert {v.id for v in assigned} == {base_id, emotions[(base_id, "neutral")], happy_vid}
        assert project.voice_assignments("fr", "omnivoice") == {
            "narrator": (identity, base_id, False),
            "character:1": (identity, base_id, False),
        }

        fake_model.generate_calls.clear()
        fake_model.generate_languages.clear()
        done_ids = workflow.synthesize_chapters(
            project, omni_cfg, lambda _: None, lambda: False, version="fr"
        )
        assert done_ids == [1]
        assert fake_model.generate_languages == [["fr", "fr"]]
        assert sorted(p.ref_audio_tokens for p in fake_model.generate_calls[0][1]) == [
            (100, "neutral.wav"),
            (200, "happy.wav"),
        ]

        # Lock assignments to base_id, then retag Claire -> ['vi'] ONLY (removing 'fr')!
        project.set_voice("fr", "narrator", identity, base_id, True)
        project.set_voice("fr", "character:1", identity, base_id, True)
        omni_presets.update_omni_preset(
            voice_dir,
            base_id,
            supported_languages=["vi"],
            expected_revision=d_fr_only["revision"],
        )

        # Warm worker refuses stale 'fr' even if someone bypasses workflow validation!
        gen_before = len(fake_model.generate_calls)
        with pytest.raises(ValueError, match="requires language"):
            worker.synthesize(
                {"text": "Refusé.", "voice_id": base_id, "language": "fr", "output_path": str(tmp_path / "stale-fr.wav")}
            )
        assert len(fake_model.generate_calls) == gen_before

        # Workflow refuses before generating (no eligible voice, no fallback to 'vi').
        with pytest.raises(ValueError, match="Chưa có giọng OmniVoice cho ngôn ngữ fr"):
            workflow.synthesize_chapters(
                project, omni_cfg, lambda _: None, lambda: False, version="fr", rerun=True
            )
        with pytest.raises(ValueError, match="Chưa có giọng đọc cho ngôn ngữ này"):
            workflow.assign_book_voices(
                project, omni_cfg, lambda _: None, lambda: False, voice_strategy="local", version="fr", voice_cache_path=cache_path
            )
        assert len(fake_model.generate_calls) == gen_before

        # With a second 'fr'-eligible speaker present, locked assignment to revoked 'Claire' is still refused!
        other_fr_id = omni_presets.create_omni_preset(
            voice_dir,
            "Luc",
            {"neutral": sources["sad"]},
            language="fr",
            supported_languages=["fr"],
        )
        assert other_fr_id != base_id
        with pytest.raises(ValueError, match="khóa giọng"):
            workflow.assign_book_voices(
                project, omni_cfg, lambda _: None, lambda: False, voice_strategy="local", version="fr", voice_cache_path=cache_path
            )
        with pytest.raises(ValueError, match="chưa có giọng hợp lệ"):
            workflow.synthesize_chapters(
                project, omni_cfg, lambda _: None, lambda: False, version="fr", rerun=True
            )
        assert len(fake_model.generate_calls) == gen_before

        # Re-adding 'fr' to Claire while session/worker stay warm immediately re-enables synthesis.
        d_vi_only = omni_presets.get_omni_preset(voice_dir, base_id)
        omni_presets.update_omni_preset(
            voice_dir,
            base_id,
            supported_languages=["vi", "fr"],
            expected_revision=d_vi_only["revision"],
        )
        re_added_out = tmp_path / "readded-fr.wav"
        session.synthesize("Rebonjour Claire.", base_id, "fr", re_added_out)
        assert re_added_out.is_file()
        assert fake_model.generate_languages[-1] == "fr"

        # Stale formerly-valid speaker (without calling session.voices() first) is rejected directly by worker!
        d_readded = omni_presets.get_omni_preset(voice_dir, base_id)
        omni_presets.update_omni_preset(
            voice_dir,
            base_id,
            supported_languages=["vi"],
            expected_revision=d_readded["revision"],
        )
        worker_cmds.clear()
        gen_before = len(fake_model.generate_calls)
        with pytest.raises(ValueError, match="requires language"):
            session.synthesize("Rejeté sans listing.", base_id, "fr", tmp_path / "stale-direct.wav")
        assert worker_cmds == ["synthesize"]
        assert len(fake_model.generate_calls) == gen_before

        # Legacy worker without supports_voices_refresh uses load snapshot and never receives 'voices' command.
        expected_snapshot_ids = {v.id for v in session._voices if v.supports_language("fr")}  # pyright: ignore[reportPrivateUsage]
        assert other_fr_id in expected_snapshot_ids
        session._supports_voices_refresh = False  # pyright: ignore[reportPrivateUsage]
        worker_cmds.clear()
        assert {v.id for v in session.voices("fr")} == expected_snapshot_ids
        assert worker_cmds == []


class _NullExitSession:
    """Context-manager adapter keeping a warm TtsSession open across workflow calls in tests."""

    def __init__(self, inner: local_tts.TtsSession) -> None:
        self._inner = inner

    def __enter__(self) -> local_tts.TtsSession:
        return self._inner

    def __exit__(self, *_args: object) -> None:
        return None
