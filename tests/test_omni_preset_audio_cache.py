"""Targeted tests for mutable OmniVoice preset WAV cache invalidation and O(1) worker prompt lookup."""
from __future__ import annotations

from dataclasses import dataclass
import hashlib
import json
import math
import os
from pathlib import Path
import struct
import sys
from types import SimpleNamespace
from typing import Any
import wave

import pytest

from _omni_library import add_test_speaker
from story_audiobook.pipeline import workflow
from story_audiobook.pipeline.backend import Runner
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.store import AnalysisSpan, Project
from story_audiobook.speech import audio, local_tts, omni_presets, tts_worker


def _write_pcm_wav(
    path: Path,
    *,
    sample_rate: int = 8000,
    seconds: float = 0.25,
    value: int = 1000,
) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    nframes = max(1, int(sample_rate * seconds))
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


def _write_legacy_folder(
    voice_dir: Path,
    folder_id: str,
    metadata: dict[str, object],
    *,
    wav_value: int,
    mtime_ns: int = 1_000_000_000,
) -> Path:
    folder = voice_dir / folder_id
    folder.mkdir(parents=True, exist_ok=True)
    _write_pcm_wav(folder / "reference.wav", value=wav_value)
    meta = folder / "voice.json"
    meta.write_text(json.dumps(metadata, ensure_ascii=False), encoding="utf-8")
    os.utime(meta, ns=(mtime_ns, mtime_ns))
    return folder


@dataclass(frozen=True)
class _FakePrompt:
    ref_audio: Path
    first_sample: int
    ref_text: str
    ref_digest: str = ""


class _RecordingOmniModel:
    """Fake OmniVoice model recording prompt builds and per-clip generations."""

    def __init__(self, *, supported: tuple[str, ...] = ("vi", "en")) -> None:
        self.device = SimpleNamespace(type="cpu")
        self.sampling_rate = 8000
        self._supported = set(supported)
        self.clone_calls: list[tuple[Path, str]] = []
        self.generate_calls: list[tuple[str, _FakePrompt]] = []

    def supported_language_ids(self) -> set[str]:
        return set(self._supported)

    def create_voice_clone_prompt(
        self,
        *,
        ref_audio: str,
        ref_text: str | None = None,
        preprocess_prompt: bool = True,
    ) -> _FakePrompt:
        assert isinstance(ref_text, str)
        assert preprocess_prompt is False
        audio_path = Path(ref_audio)
        assert audio_path.is_file()
        self.clone_calls.append((audio_path, ref_text))
        ref_digest = hashlib.sha256(audio_path.read_bytes()).hexdigest()[:16]
        with wave.open(str(audio_path), "rb") as wf:
            first_sample = int(struct.unpack("<h", wf.readframes(1))[0])
        return _FakePrompt(
            ref_audio=audio_path,
            first_sample=first_sample,
            ref_text=ref_text,
            ref_digest=ref_digest,
        )

    def generate(
        self,
        *,
        text: str | list[str],
        language: str | list[str] | None = None,
        voice_clone_prompt: _FakePrompt | list[_FakePrompt] | None = None,
        **_kwargs: object,
    ) -> list[list[float]]:
        del language
        assert voice_clone_prompt is not None
        prompts = voice_clone_prompt if isinstance(voice_clone_prompt, list) else [voice_clone_prompt]
        texts = text if isinstance(text, list) else [text]
        assert len(prompts) == len(texts)
        out: list[list[float]] = []
        for idx, (txt, prompt) in enumerate(zip(texts, prompts, strict=True)):
            self.generate_calls.append((txt, prompt))
            # Synthesize an audible deterministic tone encoding prompt identity, reference bytes, and text/order.
            sig = hashlib.sha256(
                f"{prompt.ref_audio}|{prompt.first_sample}|{prompt.ref_digest}|{prompt.ref_text}|{idx}|{txt}".encode(
                    "utf-8"
                )
            ).digest()
            freq_hz = 220.0 + (int.from_bytes(sig[:2], "little") % 660)
            amp = 0.25 + (sig[2] / 255.0) * 0.45
            phase = (sig[3] / 255.0) * math.tau
            out.append(
                [
                    amp * math.sin(phase + math.tau * freq_hz * frame / self.sampling_rate)
                    for frame in range(160)
                ]
            )
        return out


def _install_fake_omni_worker(
    monkeypatch: pytest.MonkeyPatch,
    fake_model: _RecordingOmniModel,
) -> None:
    def _from_pretrained(*_args: object, **_kwargs: object) -> _RecordingOmniModel:
        return fake_model

    monkeypatch.setitem(sys.modules, "torch", SimpleNamespace(float16="float16", float32="float32"))
    monkeypatch.setitem(
        sys.modules,
        "omnivoice",
        SimpleNamespace(OmniVoice=SimpleNamespace(from_pretrained=_from_pretrained)),
    )


def _make_worker_session_factory(
    monkeypatch: pytest.MonkeyPatch,
    model_dir: Path,
    voice_dir: Path,
    fake_model: _RecordingOmniModel,
) -> list[dict[str, Any]]:
    """Patch workflow.TtsSession with an in-process Worker-backed session recording all synth calls."""
    _install_fake_omni_worker(monkeypatch, fake_model)
    synth_log: list[dict[str, Any]] = []

    class _WorkerSession:
        def __init__(self, config: local_tts.TtsConfig, *, pause: object = None) -> None:
            del pause
            self.config = config
            self._worker = tts_worker.Worker()
            loaded = self._worker.load(
                {
                    "engine": "omnivoice",
                    "model_path": str(model_dir),
                    "device": "cpu",
                    "voice_dir": str(voice_dir),
                }
            )
            self._voices = [local_tts.parse_voice_metadata(v) for v in loaded["voices"]]

        def __enter__(self) -> _WorkerSession:
            return self

        def __exit__(self, *_args: object) -> None:
            return None

        def voices(self, language: str | None = None) -> list[local_tts.Voice]:
            if language is None:
                return list(self._voices)
            req = language.strip().replace("_", "-").lower().split("-")[0]
            return [
                v
                for v in self._voices
                if v.language.strip().replace("_", "-").lower().split("-")[0] == req
            ]

        def synthesize(self, text: str, voice_id: str, language: str, output: Path, **_kw: object) -> None:
            synth_log.append({"text": text.strip(), "voice_id": voice_id, "output": output})
            self._worker.synthesize(
                {"text": text, "voice_id": voice_id, "language": language, "output_path": str(output)}
            )

        def synthesize_batch(self, clips: list[tuple[str, str, str, Path]], **_kw: object) -> None:
            for text, voice_id, _lang, output in clips:
                synth_log.append({"text": text.strip(), "voice_id": voice_id, "output": output})
            self._worker.synthesize_batch(
                {
                    "clips": [
                        {"text": text, "voice_id": voice_id, "language": lang, "output_path": str(out)}
                        for text, voice_id, lang, out in clips
                    ]
                }
            )

    monkeypatch.setattr(workflow, "TtsSession", _WorkerSession)
    return synth_log


def _install_fake_encode(monkeypatch: pytest.MonkeyPatch) -> list[tuple[Path, list[Path]]]:
    encoded: list[tuple[Path, list[Path]]] = []

    def _fake_encode(clips: list[Path], output: Path, **_kw: object) -> None:
        encoded.append((output, list(clips)))
        output.parent.mkdir(parents=True, exist_ok=True)
        payload = b"".join(clip.read_bytes() for clip in clips)
        output.write_bytes(b"ID3-" + payload[:64])

    monkeypatch.setattr("story_audiobook.pipeline.backend.encode_chapter", _fake_encode)
    return encoded


def _setup_two_chapter_project(
    project: Project,
    identity: str,
    narrator_voice: str,
    hero_voice: str,
) -> None:
    ch1_text = "Đêm xuống.\nVui quá!\nBuồn rồi.\nTức lắm!"
    ch2_text = "Chỉ có người kể ở chương hai."
    project.edit_chapters(
        [
            DraftChapter("Chương 1", ch1_text),
            DraftChapter("Chương 2", ch2_text),
        ]
    )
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
                AnalysisSpan(*offsets[1], "character", "Hero"),
                AnalysisSpan(*offsets[2], "character", "Hero"),
                AnalysisSpan(*offsets[3], "character", "Hero"),
            ],
            [],
            {},
        )
        ch1_spans = project.spans(1)
        for span_row, (seg_type, emo) in zip(
            ch1_spans,
            [
                ("narration", "neutral"),
                ("dialogue", "happy"),
                ("dialogue", "sad"),
                ("dialogue", "angry"),
            ],
            strict=True,
        ):
            project.db.execute(
                "UPDATE spans SET segment_type=?, emotion=? WHERE id=?",
                (seg_type, emo, span_row.id),
            )
        project.save_generated(
            1,
            "vi",
            {
                ch1_spans[0].id: "Đêm xuống.",
                ch1_spans[1].id: "Vui quá!",
                ch1_spans[2].id: "Buồn rồi.",
                ch1_spans[3].id: "Tức lắm!",
            },
        )

        project.apply_analysis(
            2,
            0,
            len(ch2_text),
            [AnalysisSpan(0, len(ch2_text), "narrator", "")],
            [],
            {},
        )
        ch2_span = project.spans(2)[0]
        project.db.execute(
            "UPDATE spans SET segment_type=?, emotion=? WHERE id=?",
            ("narration", "neutral", ch2_span.id),
        )
        project.save_generated(2, "vi", {ch2_span.id: ch2_text})

        project.set_voice("vi", "narrator", identity, narrator_voice, True)
        project.set_voice("vi", "character:1", identity, hero_voice, True)


def test_phase4_cache_reuse_rename_secondary_neutral_and_selective_invalidation(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    model_dir = _make_omni_model_dir(tmp_path)
    voice_dir = tmp_path / "voices"
    uploads = tmp_path / "uploads"

    nar_n1 = _write_pcm_wav(uploads / "nar_n1.wav", value=101)
    hero_n1 = _write_pcm_wav(uploads / "hero_n1.wav", value=201)
    hero_n2 = _write_pcm_wav(uploads / "hero_n2.wav", value=202)
    hero_h1 = _write_pcm_wav(uploads / "hero_h1.wav", value=301)
    hero_h2 = _write_pcm_wav(uploads / "hero_h2.wav", value=302)
    hero_h3 = _write_pcm_wav(uploads / "hero_h3.wav", value=303)

    nar_id = omni_presets.create_omni_preset(voice_dir, "Narrator", {"neutral": nar_n1}, language="vi")
    # Sparse Hero preset: neutral + happy ONLY (sad and angry fall back to neutral).
    hero_id = omni_presets.create_omni_preset(
        voice_dir,
        "Hero",
        {"neutral": hero_n1, "happy": hero_h1},
        language="vi",
    )

    tts_cfg = local_tts.TtsConfig(
        engine="omnivoice",
        python=Path(sys.executable),
        model=model_dir,
        voice_dir=voice_dir,
    )
    identity_before = local_tts.model_identity(tts_cfg)

    fake_model = _RecordingOmniModel()
    synth_log = _make_worker_session_factory(monkeypatch, model_dir, voice_dir, fake_model)
    encoded = _install_fake_encode(monkeypatch)

    with Project(tmp_path / "book", create=True) as project:
        _setup_two_chapter_project(project, identity_before, nar_id, hero_id)
        assignments_before = project.voice_assignments("vi", "omnivoice")
        db_path = project.root / "project.db"
        assert db_path.is_file()

        # 1) Initial Phase 4 renders both chapters.
        workflow.synthesize_chapters(project, tts_cfg, lambda _: None, lambda: False)
        assert len(encoded) == 2
        assert len(synth_log) == 5

        # Capture exact initial clip keys (must match legacy formula with empty voice_revision).
        initial_catalog = local_tts.list_omnivoice_voices(voice_dir, "vi")
        emotions0 = Runner.emotion_voices(initial_catalog)
        hero_neutral_vid = emotions0[(hero_id, "neutral")]
        hero_happy_vid = emotions0[(hero_id, "happy")]
        assert all(v.audio_revision == "" for v in initial_catalog)

        # 2) Metadata-only rename MUST preserve cache keys -> normal Phase 4 skips both chapters (0 synth)!
        db_mtime_before = db_path.stat().st_mtime_ns
        omni_presets.update_omni_preset(voice_dir, hero_id, name="Hero Renamed")
        assert db_path.stat().st_mtime_ns == db_mtime_before  # Old project files untouched at edit time.
        assert local_tts.model_identity(tts_cfg) == identity_before
        assert project.voice_assignments("vi", "omnivoice") == assignments_before

        synth_log.clear()
        encoded.clear()
        workflow.synthesize_chapters(project, tts_cfg, lambda _: None, lambda: False)
        assert synth_log == []
        assert encoded == []

        # 3) Adding a secondary neutral WITHOUT changing primary must NOT invalidate main audio!
        omni_presets.update_omni_preset(voice_dir, hero_id, samples={"neutral": [hero_n1, hero_n2]})
        synth_log.clear()
        encoded.clear()
        workflow.synthesize_chapters(project, tts_cfg, lambda _: None, lambda: False)
        assert synth_log == []
        assert encoded == []

        # 4) Pre-populate per-clip WAV cache (simulating resumed/shared clips), then replace ONLY Hero's happy.
        clips_dir = project.output_root / "clips"
        clips_dir.mkdir(parents=True, exist_ok=True)
        nar_clip_key = audio.clip_key("Đêm xuống.", identity_before, nar_id, "vi")
        sad_clip_key = audio.clip_key("Buồn rồi.", identity_before, hero_neutral_vid, "vi")
        angry_clip_key = audio.clip_key("Tức lắm!", identity_before, hero_neutral_vid, "vi")
        old_happy_key = audio.clip_key("Vui quá!", identity_before, hero_happy_vid, "vi")
        for key in (nar_clip_key, sad_clip_key, angry_clip_key, old_happy_key):
            _write_pcm_wav(clips_dir / f"{key}.wav", value=999)

        omni_presets.update_omni_preset(voice_dir, hero_id, samples={"happy": hero_h2})
        synth_log.clear()
        encoded.clear()
        fake_model.generate_calls.clear()
        workflow.synthesize_chapters(project, tts_cfg, lambda _: None, lambda: False)

        # Chapter 2 (unrelated narrator only) skipped; Chapter 1 re-encoded; ONLY Hero's happy clip re-synthesized!
        assert len(encoded) == 1
        assert encoded[0][0] == project.audio_path(1, "vi")
        assert [item["text"] for item in synth_log] == ["Vui quá!"]
        assert synth_log[0]["voice_id"] == hero_happy_vid
        assert fake_model.generate_calls[-1][1].first_sample == 302
        # Stable public assignment IDs and model_identity untouched.
        assert local_tts.model_identity(tts_cfg) == identity_before
        assert project.voice_assignments("vi", "omnivoice") == assignments_before

        # 5) Promote secondary neutral (#2 -> hero_n2): sparse fallbacks (sad, angry) re-synthesize with hero_n2,
        # while cached narrator & updated happy clips are reused without re-synthesis!
        happy_rev_h2 = next(
            v.audio_revision for v in local_tts.list_omnivoice_voices(voice_dir, "vi") if v.id == hero_happy_vid
        )
        assert happy_rev_h2 != ""
        happy_h2_key = audio.clip_key("Vui quá!", identity_before, hero_happy_vid, "vi", voice_revision=happy_rev_h2)
        for key in (nar_clip_key, happy_h2_key, sad_clip_key, angry_clip_key):
            _write_pcm_wav(clips_dir / f"{key}.wav", value=888)

        omni_presets.update_omni_preset(voice_dir, hero_id, primary_neutral=2)
        synth_log.clear()
        encoded.clear()
        fake_model.generate_calls.clear()
        workflow.synthesize_chapters(project, tts_cfg, lambda _: None, lambda: False)

        # Chapter 2 still skipped; Chapter 1 re-synthesized ONLY sad & angry (sparse neutral fallbacks) with hero_n2!
        assert len(encoded) == 1
        assert {item["text"] for item in synth_log} == {"Buồn rồi.", "Tức lắm!"}
        assert all(item["voice_id"] == hero_neutral_vid for item in synth_log)
        assert all(prompt.first_sample == 202 for _, prompt in fake_model.generate_calls)

        # 6) Optional remove + re-add with SAME deterministic ID and NEW audio (hero_h3) CANNOT reuse prior cached speech!
        omni_presets.update_omni_preset(voice_dir, hero_id, remove=("happy",))
        omni_presets.update_omni_preset(voice_dir, hero_id, samples={"happy": hero_h3})
        readded_happy = next(
            v for v in local_tts.list_omnivoice_voices(voice_dir, "vi")
            if v.base_voice_id == hero_id and v.emotion == "happy"
        )
        assert readded_happy.id == hero_happy_vid  # Same deterministic ID!
        assert readded_happy.audio_revision not in ("", happy_rev_h2)

        # Seed BOTH old happy cache keys (original "" and prior h2) on disk — neither may be reused!
        new_neutral_rev = next(
            v.audio_revision for v in local_tts.list_omnivoice_voices(voice_dir, "vi") if v.id == hero_neutral_vid
        )
        new_sad_key = audio.clip_key("Buồn rồi.", identity_before, hero_neutral_vid, "vi", voice_revision=new_neutral_rev)
        new_angry_key = audio.clip_key("Tức lắm!", identity_before, hero_neutral_vid, "vi", voice_revision=new_neutral_rev)
        for key in (nar_clip_key, new_sad_key, new_angry_key, old_happy_key, happy_h2_key):
            _write_pcm_wav(clips_dir / f"{key}.wav", value=777)

        synth_log.clear()
        encoded.clear()
        fake_model.generate_calls.clear()
        workflow.synthesize_chapters(project, tts_cfg, lambda _: None, lambda: False)

        assert len(encoded) == 1
        assert [item["text"] for item in synth_log] == ["Vui quá!"]
        assert fake_model.generate_calls[-1][1].first_sample == 303

        # Subsequent rename after conditioning edits preserves the updated audio_revision -> 0 re-synthesis!
        omni_presets.update_omni_preset(voice_dir, hero_id, name="Hero Final")
        synth_log.clear()
        encoded.clear()
        workflow.synthesize_chapters(project, tts_cfg, lambda _: None, lambda: False)
        assert synth_log == []
        assert encoded == []


def test_lossless_conversion_and_distinct_legacy_base_wav_behavior(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    model_dir = _make_omni_model_dir(tmp_path)
    voice_dir = tmp_path / "voices"
    voice_dir.mkdir()
    uploads = tmp_path / "uploads"

    extra_n2 = _write_pcm_wav(uploads / "extra_n2.wav", value=612)
    new_n_replace = _write_pcm_wav(uploads / "new_n_replace.wav", value=713)
    new_happy = _write_pcm_wav(uploads / "new_happy.wav", value=814)

    # Legacy speaker with DISTINCT base.wav (501) vs neutral.wav (502) and happy.wav (503).
    base_id = "1" * 32
    neu_id = "2" * 32
    hap_id = "3" * 32
    _write_legacy_folder(
        voice_dir,
        base_id,
        {"label": "Old Speaker", "language": "vi", "text": "Lời gốc cũ."},
        wav_value=501,
        mtime_ns=1_000_000_000,
    )
    _write_legacy_folder(
        voice_dir,
        neu_id,
        {"label": "Old Speaker (neutral)", "language": "vi", "text": "Lời neutral cũ.", "base_voice_id": base_id, "emotion": "neutral"},
        wav_value=502,
        mtime_ns=1_000_000_001,
    )
    _write_legacy_folder(
        voice_dir,
        hap_id,
        {"label": "Old Speaker (happy)", "language": "vi", "text": "Lời happy cũ.", "base_voice_id": base_id, "emotion": "happy"},
        wav_value=503,
        mtime_ns=1_000_000_002,
    )
    original_base_bytes = (voice_dir / base_id / "reference.wav").read_bytes()
    original_neu_bytes = (voice_dir / neu_id / "reference.wav").read_bytes()

    tts_cfg = local_tts.TtsConfig(
        engine="omnivoice",
        python=Path(sys.executable),
        model=model_dir,
        voice_dir=voice_dir,
    )
    identity = local_tts.model_identity(tts_cfg)
    fake_model = _RecordingOmniModel()
    synth_log = _make_worker_session_factory(monkeypatch, model_dir, voice_dir, fake_model)
    encoded = _install_fake_encode(monkeypatch)

    with Project(tmp_path / "legacy-book", create=True) as project:
        ch_text = "Đoạn kể chuyện.\nCâu thoại thường."
        project.edit_chapters([DraftChapter("Ch 1", ch_text)])
        split = ch_text.index("\n") + 1
        with project.db:
            project.apply_analysis(
                1,
                0,
                len(ch_text),
                [
                    AnalysisSpan(0, split, "narrator", ""),
                    AnalysisSpan(split, len(ch_text), "character", "Old"),
                ],
                [],
                {},
            )
            spans = project.spans(1)
            project.db.execute("UPDATE spans SET segment_type=?, emotion=? WHERE id=?", ("narration", "neutral", spans[0].id))
            project.db.execute("UPDATE spans SET segment_type=?, emotion=? WHERE id=?", ("dialogue", "neutral", spans[1].id))
            project.save_generated(1, "vi", {spans[0].id: "Đoạn kể chuyện.", spans[1].id: "Câu thoại thường."})
            project.set_voice("vi", "narrator", identity, base_id, True)
            project.set_voice("vi", "character:1", identity, base_id, True)

        # 1) Render directly from legacy UUID folders.
        workflow.synthesize_chapters(project, tts_cfg, lambda _: None, lambda: False)
        assert len(encoded) == 1
        by_text = {txt.strip(): prompt.first_sample for txt, prompt in fake_model.generate_calls}
        assert by_text["Đoạn kể chuyện."] == 501  # Distinct legacy base
        assert by_text["Câu thoại thường."] == 502  # Legacy neutral variant

        # 2) Lossless migration -> grouped folder: NO conditioning change -> 0 re-synthesis!
        omni_presets.migrate_legacy_omni_presets(voice_dir)
        synth_log.clear()
        encoded.clear()
        workflow.synthesize_chapters(project, tts_cfg, lambda _: None, lambda: False)
        assert synth_log == []
        assert encoded == []

        # 3) Unrelated change (rename + replace happy): distinct base.wav preserved untouched -> 0 narration/neutral re-synthesis!
        omni_presets.update_omni_preset(voice_dir, base_id, name="Old Renamed", samples={"happy": new_happy})
        renamed_dir = voice_dir / "Old Renamed"
        assert (renamed_dir / "base.wav").read_bytes() == original_base_bytes
        public_after_unrelated = next(v for v in local_tts.list_omnivoice_voices(voice_dir, "vi") if v.id == base_id)
        assert public_after_unrelated.preview == renamed_dir / "base.wav"
        assert public_after_unrelated.audio_revision == ""

        synth_log.clear()
        encoded.clear()
        workflow.synthesize_chapters(project, tts_cfg, lambda _: None, lambda: False)
        assert synth_log == []
        assert encoded == []

        # 4) Adding secondary neutral keeping primary unchanged -> still preserves base.wav & 0 re-synthesis!
        same_neu = uploads / "same_neu.wav"
        same_neu.write_bytes(original_neu_bytes)
        omni_presets.update_omni_preset(voice_dir, base_id, samples={"neutral": [same_neu, extra_n2]})
        assert (renamed_dir / "base.wav").read_bytes() == original_base_bytes
        public_after_extra = next(v for v in local_tts.list_omnivoice_voices(voice_dir, "vi") if v.id == base_id)
        assert public_after_extra.preview == renamed_dir / "base.wav"

        synth_log.clear()
        encoded.clear()
        workflow.synthesize_chapters(project, tts_cfg, lambda _: None, lambda: False)
        assert synth_log == []
        assert encoded == []

        # 5) Explicit primary_neutral=2 promotion -> public voice preview & narration switch to new primary (612),
        # historic base.wav bytes retained archivally on disk!
        omni_presets.update_omni_preset(voice_dir, base_id, primary_neutral=2)
        assert (renamed_dir / "base.wav").read_bytes() == original_base_bytes
        assert (renamed_dir / "neutral.wav").read_bytes() == extra_n2.read_bytes()
        public_after_promote = next(v for v in local_tts.list_omnivoice_voices(voice_dir, "vi") if v.id == base_id)
        assert public_after_promote.preview == renamed_dir / "neutral.wav"
        assert public_after_promote.audio_revision != ""

        synth_log.clear()
        encoded.clear()
        fake_model.generate_calls.clear()
        workflow.synthesize_chapters(project, tts_cfg, lambda _: None, lambda: False)
        assert len(encoded) == 1
        by_text = {txt.strip(): prompt.first_sample for txt, prompt in fake_model.generate_calls}
        assert by_text["Đoạn kể chuyện."] == 612
        assert by_text["Câu thoại thường."] == 612

        # 6) Explicit primary-neutral replacement -> public preview & narration switch to 713, archival base.wav still intact!
        omni_presets.update_omni_preset(voice_dir, base_id, samples={"neutral": new_n_replace})
        assert (renamed_dir / "base.wav").read_bytes() == original_base_bytes
        public_after_replace = next(v for v in local_tts.list_omnivoice_voices(voice_dir, "vi") if v.id == base_id)
        assert public_after_replace.preview == renamed_dir / "neutral.wav"

        synth_log.clear()
        encoded.clear()
        fake_model.generate_calls.clear()
        workflow.synthesize_chapters(project, tts_cfg, lambda _: None, lambda: False)
        assert len(encoded) == 1
        by_text = {txt.strip(): prompt.first_sample for txt, prompt in fake_model.generate_calls}
        assert by_text["Đoạn kể chuyện."] == 713
        assert by_text["Câu thoại thường."] == 713


def test_worker_prompt_avoids_whole_library_scans_notices_mutations_and_bounds_cache(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    model_dir = _make_omni_model_dir(tmp_path)
    voice_dir = tmp_path / "voices"
    uploads = tmp_path / "uploads"

    n1 = _write_pcm_wav(uploads / "n1.wav", value=111)
    n2 = _write_pcm_wav(uploads / "n2.wav", value=222)
    h1 = _write_pcm_wav(uploads / "h1.wav", value=333)

    # Create a library larger than _OMNI_PROMPT_CACHE_LIMIT to test BOTH O(1) lookup and cache bound.
    total_speakers = tts_worker._OMNI_PROMPT_CACHE_LIMIT + 8  # pyright: ignore[reportPrivateUsage]
    ids: list[str] = []
    for idx in range(total_speakers):
        bundle: dict[str, Path | list[Path]] = {"neutral": [n1, n2], "happy": h1} if idx == 0 else {"neutral": n1}
        ids.append(add_test_speaker(voice_dir, f"Speaker {idx:03d}", bundle))

    fake_model = _RecordingOmniModel()
    _install_fake_omni_worker(monkeypatch, fake_model)

    digest_calls = 0
    read_calls = 0
    real_digest = omni_presets.omni_voice_dir_digest
    real_read = omni_presets.read_omni_samples

    def _counted_digest(path: Path | None) -> str:
        nonlocal digest_calls
        digest_calls += 1
        return real_digest(path)

    def _counted_read(path: Path | None) -> list[omni_presets.OmniSample]:
        nonlocal read_calls
        read_calls += 1
        return real_read(path)

    monkeypatch.setattr(omni_presets, "omni_voice_dir_digest", _counted_digest)
    monkeypatch.setattr(omni_presets, "read_omni_samples", _counted_read)

    worker = tts_worker.Worker()
    worker.load(
        {"engine": "omnivoice", "model_path": str(model_dir), "device": "cpu", "voice_dir": str(voice_dir)}
    )
    assert digest_calls == 0
    assert read_calls == 1

    # 1) Repeated unchanged single + batched synthesis: ZERO omni_voice_dir_digest and ZERO read_omni_samples calls!
    target_id = ids[0]
    for idx in range(5):
        worker.synthesize(
            {
                "text": f"Câu {idx}.",
                "voice_id": target_id,
                "language": "vi",
                "output_path": str(tmp_path / f"single-{idx}.wav"),
            }
        )
    worker.synthesize_batch(
        {
            "clips": [
                {
                    "text": f"Batch {idx}.",
                    "voice_id": target_id,
                    "language": "vi",
                    "output_path": str(tmp_path / f"batch-{idx}.wav"),
                }
                for idx in range(8)
            ]
        }
    )
    assert digest_calls == 0
    assert read_calls == 1  # No extra catalog scans across 13 unchanged clips!
    assert len(fake_model.clone_calls) == 1  # Prompt built once and cached!

    # 2) Direct in-place WAV overwrite (same byte size) -> detected without scanning whole catalog!
    target_wav = voice_dir / "Speaker 000" / "neutral.wav"
    _write_pcm_wav(target_wav, value=444)
    worker.synthesize(
        {
            "text": "Sau khi ghi đè trực tiếp.",
            "voice_id": target_id,
            "language": "vi",
            "output_path": str(tmp_path / "direct-wav.wav"),
        }
    )
    assert digest_calls == 0
    assert fake_model.generate_calls[-1][1].first_sample == 444

    # 3) Direct in-place voice.json transcript edit -> detected and reflected in ref_text!
    meta_path = voice_dir / "Speaker 000" / "voice.json"
    meta = json.loads(meta_path.read_text(encoding="utf-8"))
    meta["sample_text"] = "Lời mẫu mới."
    meta_path.write_text(json.dumps(meta, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    worker.synthesize(
        {
            "text": "Sau khi sửa voice.json.",
            "voice_id": target_id,
            "language": "vi",
            "output_path": str(tmp_path / "direct-meta.wav"),
        }
    )
    assert digest_calls == 0
    assert fake_model.generate_calls[-1][1].ref_text == "Lời mẫu mới."

    # 4) CRUD primary_neutral=2 + rename -> detected on demand and uses new folder/audio!
    omni_presets.update_omni_preset(voice_dir, target_id, name="Speaker Zero", primary_neutral=2)
    worker.synthesize(
        {
            "text": "Sau CRUD.",
            "voice_id": target_id,
            "language": "vi",
            "output_path": str(tmp_path / "after-crud.wav"),
        }
    )
    assert digest_calls == 0
    assert fake_model.generate_calls[-1][1].first_sample == 222
    assert fake_model.generate_calls[-1][1].ref_audio == (voice_dir / "Speaker Zero" / "neutral.wav").resolve()

    # 5) Bounded prompt cache: synthesize across all speakers (> limit) -> cache never exceeds limit!
    for idx, vid in enumerate(ids):
        worker.synthesize(
            {
                "text": f"Line {idx}.",
                "voice_id": vid,
                "language": "vi",
                "output_path": str(tmp_path / f"bound-{idx}.wav"),
            }
        )
    limit = tts_worker._OMNI_PROMPT_CACHE_LIMIT  # pyright: ignore[reportPrivateUsage]
    assert len(worker._omni_prompts) <= limit  # pyright: ignore[reportPrivateUsage]
    assert len(worker._omni_prompt_keys) <= limit  # pyright: ignore[reportPrivateUsage]
    assert digest_calls == 0


def test_manual_folder_lossless_conversion_and_direct_runner_audio_chapter_cache(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    model_dir = _make_omni_model_dir(tmp_path)
    voice_dir = tmp_path / "voices"
    uploads = tmp_path / "uploads"

    manual_dir = voice_dir / "Manual Voice"
    _write_pcm_wav(manual_dir / "neutral.wav", value=123)
    new_neutral = _write_pcm_wav(uploads / "new_neutral.wav", value=456)

    manual_id = next(v.id for v in local_tts.list_omnivoice_voices(voice_dir, "vi") if not v.base_voice_id)
    tts_cfg = local_tts.TtsConfig(
        engine="omnivoice",
        python=Path(sys.executable),
        model=model_dir,
        voice_dir=voice_dir,
    )
    identity = local_tts.model_identity(tts_cfg)
    fake_model = _RecordingOmniModel()
    _install_fake_omni_worker(monkeypatch, fake_model)
    encoded = _install_fake_encode(monkeypatch)

    worker = tts_worker.Worker()
    worker.load(
        {"engine": "omnivoice", "model_path": str(model_dir), "device": "cpu", "voice_dir": str(voice_dir)}
    )

    class _MinimalWorkerSession:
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

    with Project(tmp_path / "manual-book", create=True) as project:
        ch_text = "Lời dẫn chuyện."
        project.edit_chapters([DraftChapter("Ch 1", ch_text)])
        with project.db:
            project.apply_analysis(1, 0, len(ch_text), [AnalysisSpan(0, len(ch_text), "narrator", "")], [], {})
            span = project.spans(1)[0]
            project.db.execute("UPDATE spans SET segment_type=?, emotion=? WHERE id=?", ("narration", "neutral", span.id))
            project.save_generated(1, "vi", {span.id: ch_text})
            project.set_voice("vi", "narrator", identity, manual_id, True)

        runner = Runner(project)
        chapter = project.chapters()[0]
        session: Any = _MinimalWorkerSession()

        # 1) Initial direct Runner.audio_chapter call (without passing voice_revisions explicitly).
        assert runner.audio_chapter(chapter, "vi", session, identity, "vi", {manual_id}, lambda: False, emotion_voices={})
        assert len(encoded) == 1
        assert fake_model.generate_calls[-1][1].first_sample == 123

        # 2) Lossless conversion of manual folder via rename -> audio_revision stays empty -> cache hit!
        omni_presets.update_omni_preset(voice_dir, manual_id, name="Manual Converted")
        encoded.clear()
        fake_model.generate_calls.clear()
        assert runner.audio_chapter(chapter, "vi", session, identity, "vi", {manual_id}, lambda: False, emotion_voices={})
        assert encoded == []
        assert fake_model.generate_calls == []

        # 3) Replacing neutral audio -> direct Runner.audio_chapter auto-reads updated audio_revision and re-synthesizes!
        omni_presets.update_omni_preset(voice_dir, manual_id, samples={"neutral": new_neutral})
        encoded.clear()
        fake_model.generate_calls.clear()
        assert runner.audio_chapter(chapter, "vi", session, identity, "vi", {manual_id}, lambda: False, emotion_voices={})
        assert len(encoded) == 1
        assert fake_model.generate_calls[-1][1].first_sample == 456


def test_clip_key_preserves_non_omni_engines_and_untouched_omni_keys() -> None:
    assert audio.clip_key("Hello", "kokoro:abc", "af_maple", "en") == audio.clip_key(
        "Hello", "kokoro:abc", "af_maple", "en", voice_revision=""
    )
    assert audio.clip_key("Xin chào", "vieneu:abc", "vn_1", "vi") == audio.clip_key(
        "Xin chào", "vieneu:abc", "vn_1", "vi", voice_revision=""
    )
    base_omni = audio.clip_key("Xin chào", "omnivoice:abc", "v1", "vi")
    assert base_omni == audio.clip_key("Xin chào", "omnivoice:abc", "v1", "vi", voice_revision="")
    rev1 = audio.clip_key("Xin chào", "omnivoice:abc", "v1", "vi", voice_revision="rev1")
    rev2 = audio.clip_key("Xin chào", "omnivoice:abc", "v1", "vi", voice_revision="rev2")
    assert len({base_omni, rev1, rev2}) == 3
