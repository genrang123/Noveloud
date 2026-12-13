"""Focused HTTP integration tests for the 11 new canonical editions (ja..id).

Exercises real WebService, WebStudioController, HTTP server, SQLite project storage,
offline eSpeak NG bundle discovery, OmniVoice language isolation, consent/stale
guards, downloadable audio isolation, and direct non-English translation pairs
(ja->fr, fr->ko, th->id) via regular WebService entrypoints.
"""

from __future__ import annotations

from collections.abc import Generator
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import shutil
import sys
import threading
from typing import Any

import pytest

from _web_e2e_support import build_silent_mp3_bytes, running_web_server
from story_audiobook.chat.chat_client import ChatConfig
from story_audiobook.json_types import is_dict
from story_audiobook.pipeline import backend, workflow
from story_audiobook.projects import editions
from story_audiobook.speech import audio as speech_audio, local_tts
from story_audiobook.speech.audio import TARGET_SAMPLE_RATE
from story_audiobook.speech.local_tts import base_voices, list_espeak_voices, list_omnivoice_voices
from story_audiobook.web import WebServer, WebService, create_server, studio as studio_mod
from test_espeak_tts import _make_espeak_bundle  # pyright: ignore[reportPrivateUsage]
from test_multilingual_acceptance import (
    _SyntheticKokoroTtsSession,  # pyright: ignore[reportPrivateUsage]
    _grant_consent_and_run_continue,  # pyright: ignore[reportPrivateUsage]
    _http,  # pyright: ignore[reportPrivateUsage]
    _http_json,  # pyright: ignore[reportPrivateUsage]
    _upload_epub,  # pyright: ignore[reportPrivateUsage]
)
from test_multilingual_execution_core import _FakeChat  # pyright: ignore[reportPrivateUsage]
from test_studio_editions import (
    _FakeMachine,  # pyright: ignore[reportPrivateUsage]
    _build_epub_bytes,  # pyright: ignore[reportPrivateUsage]
    _seed_omni_preset,  # pyright: ignore[reportPrivateUsage]
)

EXPECTED_CANONICAL_EDITIONS = (
    "vi", "en", "zh",
    "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id",
)
NEW_11_EDITIONS = EXPECTED_CANONICAL_EDITIONS[3:]
AI_BASE_URL = "http://127.0.0.1:18080/v1"
AI_MODEL = "local-fixed-chat"

_EN_CHAPTER = (
    "The lantern flickered in the stone courtyard at dusk.\n"
    'Alice asked softly, "Did you bring the silver compass?"\n'
    'Bob replied calmly, "It is safe inside my coat pocket."'
)
_JA_CHAPTER = (
    "夕暮れの石畳に提灯の明かりが静かに揺れた。\n"
    "アリスが言った。「銀の羅針盤はありますか？」"
)
_FR_CHAPTER = (
    "La pluie tombait doucement sur les toits de pierre.\n"
    "Claire murmura : « Le train part avant minuit. »"
)
_TH_CHAPTER = (
    "แสงแดดยามเช้าส่องผ่านหน้าต่างไม้\n"
    "นิดาถามเบาๆ ว่า «เรือจะออกเมื่อไร»"
)

_PHRASE_TRANSLATIONS: dict[str, tuple[tuple[str, str], ...]] = {
    "en->ja": (
        ("The lantern flickered in the stone courtyard at dusk.", "黄昏どき、石畳の中庭で提灯が静かにゆらめいた。"),
        ("Alice asked softly,", "アリスはそっと尋ねた。"),
        ('"Did you bring the silver compass?"', "「銀の羅針盤を持ってきましたか？」"),
        ("Bob replied calmly,", "ボブは落ち着いて答えた。"),
        ('"It is safe inside my coat pocket."', "「コートのポケットの中にしまってあります。」"),
    ),
    "en->fr": (
        ("The lantern flickered in the stone courtyard at dusk.", "La lanterne vacillait dans la cour pavée au crépuscule."),
        ("Alice asked softly,", "Alice demanda doucement :"),
        ('"Did you bring the silver compass?"', "« Avez-vous apporté la boussole d’argent ? »"),
        ("Bob replied calmly,", "Bob répondit calmement :"),
        ('"It is safe inside my coat pocket."', "« Elle est en sécurité dans la poche de mon manteau. »"),
    ),
    "ja->fr": (
        ("夕暮れの石畳に提灯の明かりが静かに揺れた。", "La lueur de la lanterne vacillait sur les pavés au crépuscule."),
        ("アリスが言った。", "Alice dit :"),
        ("「銀の羅針盤はありますか？」", "« Avez-vous la boussole d’argent ? »"),
    ),
    "fr->ko": (
        ("La pluie tombait doucement sur les toits de pierre.", "돌지붕 위로 비가 조용히 내리고 있었다."),
        ("Claire murmura :", "클레르가 속삭였다."),
        ("« Le train part avant minuit. »", "「기차는 자정 전에 출발합니다.」"),
    ),
    "th->id": (
        ("แสงแดดยามเช้าส่องผ่านหน้าต่างไม้", "Sinar matahari pagi menembus jendela kayu."),
        ("นิดาถามเบาๆ ว่า «เรือจะออกเมื่อไร»", "Nida bertanya pelan, «Kapan perahu berangkat?»"),
    ),
}


class _MultilingualChat(_FakeChat):
    """Thread-safe FakeChat recording calls and emitting realistic non-Latin/Latin translations."""

    def __init__(
        self,
        config: ChatConfig,
        *,
        calls: list[tuple[str, str, dict[str, Any]]],
        lock: threading.Lock,
    ) -> None:
        super().__init__()
        self.config = config
        self.calls = calls
        self._lock = lock

    def probe(self) -> None:
        return None

    def complete(
        self,
        instruction: str,
        payload: dict[str, Any],
        schema: dict[str, Any] | None = None,
        *,
        kind: str,
    ) -> dict[str, Any]:
        with self._lock:
            if kind == "voice":
                self.calls.append((kind, instruction, payload))
                roles = [str(r) for r in payload["roles"]]
                voices = sorted(str(k) for k in payload["voices"])
                return {
                    "assignments": [
                        {"role": role, "voice": voices[idx % len(voices)]}
                        for idx, role in enumerate(roles)
                    ]
                }
            if kind == "script_translation":
                self.calls.append((kind, instruction, payload))
                src = str(payload.get("source_language", "")).strip().lower().split("-")[0]
                tgt = str(payload.get("target_language", "")).strip().lower()
                replacements = _PHRASE_TRANSLATIONS.get(f"{src}->{tgt}", ())
                sents = {int(s["id"]): str(s["text"]) for s in payload["sentences"]}
                out: list[dict[str, Any]] = []
                for seg in payload["segments"]:
                    joined = "".join(
                        sents[sid] for sid in range(int(seg["first"]), int(seg["last"]) + 1) if sid in sents
                    ).strip()
                    translated = joined
                    for src_part, dst_part in replacements:
                        translated = translated.replace(src_part, dst_part)
                    out.append({"id": int(seg["id"]), "text_vi": translated if translated != joined else f"[{tgt}] {joined}"})
                return {"translations": out}
            return super().complete(instruction, payload, schema, kind=kind)


def _install_mp3_fallback_if_no_ffmpeg(monkeypatch: pytest.MonkeyPatch) -> str:
    real_ffmpeg = shutil.which("ffmpeg")
    if real_ffmpeg is not None:
        return real_ffmpeg

    def _fake_encode(clips: list[Any], output: Path, **_kw: Any) -> speech_audio.EncodedAudio:
        mp3 = build_silent_mp3_bytes(36 + len(clips) * 4)
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_bytes(mp3)
        st = output.stat()
        return speech_audio.EncodedAudio(
            sample_rate=TARGET_SAMPLE_RATE,
            frame_count=TARGET_SAMPLE_RATE * 2,
            peaks=bytes([25, 60, 45]),
            cues=(),
            file_size=int(st.st_size),
            file_mtime_ns=int(st.st_mtime_ns),
            file_sha256=hashlib.sha256(mp3).hexdigest(),
        )

    def _fake_merge(inputs: list[Path], output: Path, **_kw: Any) -> speech_audio.MergedAudio:
        merged = b"".join(p.read_bytes() for p in inputs)
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_bytes(merged)
        st = output.stat()
        return speech_audio.MergedAudio(
            file_size=int(st.st_size),
            file_mtime_ns=int(st.st_mtime_ns),
            sha256=hashlib.sha256(merged).hexdigest(),
        )

    for mod in (speech_audio, backend):
        monkeypatch.setattr(mod, "encode_chapter", _fake_encode)
        monkeypatch.setattr(mod, "merge_chapters", _fake_merge)
    return "ffmpeg.exe"


@contextmanager
def _espeak_test_server(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> Generator[tuple[WebServer, list[tuple[str, str, dict[str, Any]]]], None, None]:
    espeak_dir = _make_espeak_bundle(tmp_path / "eSpeakNG")
    for mod in (local_tts, workflow, backend, studio_mod):
        monkeypatch.setattr(mod, "TtsSession", _SyntheticKokoroTtsSession)

    ffmpeg_exe = _install_mp3_fallback_if_no_ffmpeg(monkeypatch)
    lib_dir = tmp_path / "library"
    lib_dir.mkdir(parents=True, exist_ok=True)
    calls: list[tuple[str, str, dict[str, Any]]] = []
    lock = threading.Lock()

    machine = _FakeMachine(
        {
            "quick/base_url": AI_BASE_URL,
            "quick/model": AI_MODEL,
            "quick/mode": "prompt",
            "quick/streaming": "0",
            "quick/chapter_concurrency": "2",
            "tts/engine": "espeak",
            "tts/device": "cpu",
            "tts/python": sys.executable,
            "tts/model": str(espeak_dir),
            "tts/profiles/espeak/python": sys.executable,
            "tts/profiles/espeak/model": str(espeak_dir),
            "tts/profiles/espeak/device": "cpu",
        }
    )
    def _ffmpeg_probe(_timeout: float = 10.0) -> tuple[bool, str, str]:
        return (True, ffmpeg_exe, "FFmpeg ready.")

    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=lambda _eng: {"python": "", "model": "", "device": "cpu", "hf_cache": ""},
        which_fn=lambda cmd: ffmpeg_exe if cmd == "ffmpeg" else None,
        get_secret_fn=lambda _url: "local-imitation-key",
        set_secret_fn=lambda _url, _val: None,
        chat_factory=lambda cfg, _secret, _on_usage: _MultilingualChat(cfg, calls=calls, lock=lock),
        ffmpeg_probe_fn=_ffmpeg_probe,
    )
    server = create_server(
        library_dir=lib_dir,
        port=0,
        service=svc,
        studio_controller=studio_mod.WebStudioController(svc),
    )
    with running_web_server(server):
        yield server, calls


def _get_json_locale(server: WebServer, path: str, locale: str) -> dict[str, Any]:
    st, _, raw = _http(server, "GET", path, headers={"X-Studio-Locale": locale})
    assert st == 200, f"GET {path} ({locale}) returned {st}"
    decoded: object = json.loads(raw.decode("utf-8"))
    assert is_dict(decoded)
    return decoded


def _assert_downloadable_mp3(server: WebServer, download_url: str, *, expected_lang: str) -> str:
    assert f"language={expected_lang}" in download_url
    st, hdrs, data = _http(server, "GET", download_url)
    assert st == 200
    assert "audio/mpeg" in hdrs.get("content-type", "")
    assert "attachment" in hdrs.get("content-disposition", "").lower()
    assert len(data) > 512
    return hashlib.sha256(data).hexdigest()


def test_canonical_14_editions_espeak_discovery_and_no_cross_language_voice_substitution(tmp_path: Path) -> None:
    """Verify canonical 14 editions, real eSpeak bundle discovery, and strict no-substitution guards."""
    assert editions.CANONICAL_EDITION_LANGUAGES == EXPECTED_CANONICAL_EDITIONS
    assert editions.DEFAULT_EDITION_LANGUAGE == "vi"

    for lang in NEW_11_EDITIONS:
        assert editions.is_supported_edition(lang) is True
        assert editions.normalize_edition_language(lang) == lang
        assert editions.engine_supports_language("espeak", lang) is True
        assert editions.engine_supports_language("omnivoice", lang) is True
        assert editions.engine_supports_language("vieneu", lang) is False
        assert editions.engine_supports_language("supertonic", lang) is False

    # Full eSpeak bundle discovers strictly language-matched voices for all 13 eSpeak editions.
    full_bundle = _make_espeak_bundle(tmp_path / "eSpeakNG-full")
    for lang in ("en", "zh", *NEW_11_EDITIONS):
        voices = list_espeak_voices(full_bundle, lang) or []
        assert voices, f"Expected eSpeak NG voices for {lang!r}"
        for voice in voices:
            base = voice.language.strip().lower().replace("_", "-").split("-", 1)[0]
            assert ("zh" if base == "cmn" else base) == lang

    # Partial eSpeak bundle (English only) never substitutes English voices for missing languages.
    partial_bundle = _make_espeak_bundle(tmp_path / "eSpeakNG-en-only", languages=("en-US",))
    assert list_espeak_voices(partial_bundle, "en")
    for missing_lang in ("ja", "fr", "ko", "hi", "th"):
        assert list_espeak_voices(partial_bundle, missing_lang) == []

    # OmniVoice presets filter strictly by language and never substitute another language.
    omni_dir = tmp_path / "omnivoice-voices"
    ja_id, vi_id = "a" * 32, "b" * 32
    _seed_omni_preset(omni_dir, ja_id, language="ja", label="Sora (JA)")
    _seed_omni_preset(omni_dir, vi_id, language="vi", label="Minh (VI)")
    assert [v.id for v in base_voices(list_omnivoice_voices(omni_dir, "ja"))] == [ja_id]
    assert [v.id for v in base_voices(list_omnivoice_voices(omni_dir, "vi"))] == [vi_id]
    assert base_voices(list_omnivoice_voices(omni_dir, "fr")) == []


def test_multilingual_new_targets_ja_and_fr_end_to_end_translate_to_merge_and_download(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """End-to-end HTTP production for ja and fr: consent/stale guards, locale labels, JA retention, isolated MP3s."""
    with _espeak_test_server(tmp_path, monkeypatch) as (server, calls):
        created = _upload_epub(
            server,
            filename="harbor-lantern.epub",
            epub_bytes=_build_epub_bytes("Harbor Lantern", [("Chapter 1", _EN_CHAPTER)], lang="en"),
            title="Harbor Lantern",
        )
        pid = str(created["id"])
        run_no = int(created["active_run_number"])
        assert created["edition"]["language"] == "en"
        assert created["edition"]["mode"] == "original"
        assert created["edition"]["source_language"] == "en"
        assert created["edition"]["source_confirmed"] is True
        assert created["edition"]["available_languages"] == list(EXPECTED_CANONICAL_EDITIONS)
        for retired in ("purpose", "rights", "rights_state", "commercial_ready", "commercial_eligible"):
            assert retired not in created["edition"]

        # Stale expected_language guard -> 409.
        _http_json(
            server,
            "PATCH",
            f"/api/projects/{pid}/edition",
            body={"language": "ja", "expected_language": "zh", "expected_run_number": run_no},
            auth=True,
            expected_status=409,
        )

        # Switch en -> ja, pin espeak, and verify unconsented run is blocked with 0 AI calls.
        _, ja_ed = _http_json(
            server,
            "PATCH",
            f"/api/projects/{pid}/edition",
            body={
                "language": "ja",
                "expected_language": "en",
                "expected_run_number": run_no,
                "tts_engine": "espeak",
                "expected_tts_engine": "auto",
            },
            auth=True,
        )
        vol_id = ja_ed.get("selected_volume_id")
        _http_json(
            server,
            "POST",
            f"/api/projects/{pid}/run",
            body={
                "mode": "continue",
                "volume_id": vol_id if isinstance(vol_id, int) else "all",
                "expected_run_number": run_no,
                "expected_language": "ja",
                "scope_revision": ja_ed["scope_revision"],
                "expected_endpoint": AI_BASE_URL,
                "expected_model": AI_MODEL,
            },
            auth=True,
            expected_status=(400, 409, 412, 422),
        )
        assert calls == [], "Blocked unconsented run must make zero AI calls"

        # Grant consent and execute full 5-phase production for Japanese (ja).
        _grant_consent_and_run_continue(server, pid, ja_ed, chat_base_url=AI_BASE_URL)

        ja_en = _get_json_locale(server, f"/api/projects/{pid}?language=ja", "en")
        ja_vi = _get_json_locale(server, f"/api/projects/{pid}?language=ja", "vi")
        assert ja_en["edition"]["language_label"] == "Japanese"
        assert ja_vi["edition"]["language_label"] == "Tiếng Nhật"
        assert ja_en["merged_audio"]["available"] is True

        ch_id = int(ja_en["chapters"][0]["id"])
        _, ja_rdr = _http_json(server, "GET", f"/api/projects/{pid}/chapters/{ch_id}/reader?language=ja")
        ja_text = "\n".join(str(c["text"]) for c in ja_rdr["cards"])
        assert "提灯" in ja_text and "銀の羅針盤" in ja_text and "silver compass" not in ja_text

        _, ja_voices = _http_json(server, "GET", f"/api/projects/{pid}/voices?language=ja")
        assert ja_voices["roles"] and all(r["assigned"] and "ja" in str(r["voice_id"]).lower() for r in ja_voices["roles"])
        ja_dl_url = str(ja_en["merged_audio"]["download_url"])
        ja_sha = _assert_downloadable_mp3(server, ja_dl_url, expected_lang="ja")

        analysis_after_ja = sum(1 for k, _, _ in calls if k in {"prescan", "script", "reconcile"})
        assert analysis_after_ja >= 2

        # Switch ja -> fr on same project, pin espeak, and produce fr reusing Phase 1 analysis.
        _http_json(
            server,
            "PATCH",
            f"/api/projects/{pid}/edition",
            body={"language": "fr", "expected_language": "ja", "expected_run_number": run_no},
            auth=True,
        )
        _, fr_ed = _http_json(
            server,
            "PATCH",
            f"/api/projects/{pid}/edition",
            body={
                "language": "fr",
                "expected_language": "fr",
                "expected_run_number": run_no,
                "tts_engine": "espeak",
                "expected_tts_engine": "auto",
            },
            auth=True,
        )
        _grant_consent_and_run_continue(server, pid, fr_ed, chat_base_url=AI_BASE_URL)
        assert sum(1 for k, _, _ in calls if k in {"prescan", "script", "reconcile"}) == analysis_after_ja

        fr_en = _get_json_locale(server, f"/api/projects/{pid}?language=fr", "en")
        fr_vi = _get_json_locale(server, f"/api/projects/{pid}?language=fr", "vi")
        assert fr_en["edition"]["language_label"] == "French"
        assert fr_vi["edition"]["language_label"] == "Tiếng Pháp"

        _, fr_rdr = _http_json(server, "GET", f"/api/projects/{pid}/chapters/{ch_id}/reader?language=fr")
        fr_text = "\n".join(str(c["text"]) for c in fr_rdr["cards"])
        assert "lanterne" in fr_text and "boussole d’argent" in fr_text

        _, fr_voices = _http_json(server, "GET", f"/api/projects/{pid}/voices?language=fr")
        assert fr_voices["roles"] and all(r["assigned"] and "fr" in str(r["voice_id"]).lower() for r in fr_voices["roles"])
        fr_sha = _assert_downloadable_mp3(server, str(fr_en["merged_audio"]["download_url"]), expected_lang="fr")
        assert fr_sha != ja_sha

        # Edition isolation & JA text/audio retention after producing fr.
        assert _assert_downloadable_mp3(server, ja_dl_url, expected_lang="ja") == ja_sha
        _, ja_rdr_after = _http_json(server, "GET", f"/api/projects/{pid}/chapters/{ch_id}/reader?language=ja")
        assert "\n".join(str(c["text"]) for c in ja_rdr_after["cards"]) == ja_text

        # Original English stays Read Original with 0 English translation calls.
        _, en_ed = _http_json(
            server,
            "PATCH",
            f"/api/projects/{pid}/edition",
            body={"language": "en", "expected_language": "fr", "expected_run_number": run_no},
            auth=True,
        )
        assert en_ed["edition"]["mode"] == "original"
        assert not any(
            k == "script_translation" and p.get("target_language") == "en" for k, _, p in calls
        )


def test_non_english_multi_source_direct_translation_pairs_without_english_pivot(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Direct non-English pairs (ja->fr, fr->ko, th manual->id) with explicit per-volume source and zero English pivot."""
    with _espeak_test_server(tmp_path, monkeypatch) as (server, calls):
        pairs: tuple[tuple[str, str | None, str, str, str, tuple[str, ...]], ...] = (
            ("ja-orig.epub", "ja", _JA_CHAPTER, "ja", "fr", ("lanterne", "boussole d’argent")),
            ("fr-orig.epub", "fr", _FR_CHAPTER, "fr", "ko", ("돌지붕", "기차는 자정 전에")),
            ("th-unknown.epub", None, _TH_CHAPTER, "th", "id", ("Sinar matahari pagi", "Kapan perahu berangkat")),
        )
        last_pid = ""
        last_run = 1

        for filename, epub_lang, body_text, src_lang, tgt_lang, expected_phrases in pairs:
            created = _upload_epub(
                server,
                filename=filename,
                epub_bytes=_build_epub_bytes(filename, [("Ch 1", body_text)], lang=epub_lang),
                title=filename,
            )
            pid = str(created["id"])
            run_no = int(created["active_run_number"])
            last_pid, last_run = pid, run_no

            if epub_lang is None:
                assert created["edition"]["source_confirmed"] is False
                patch_body: dict[str, Any] = {
                    "language": tgt_lang,
                    "expected_language": "vi",
                    "expected_run_number": run_no,
                    "source_language": src_lang,
                    "source_confirmed": True,
                    "tts_engine": "espeak",
                    "expected_tts_engine": "auto",
                }
            else:
                assert created["edition"]["source_language"] == src_lang
                assert created["edition"]["source_confirmed"] is True
                assert created["edition"]["language"] == src_lang
                assert created["edition"]["mode"] == "original"
                patch_body = {
                    "language": tgt_lang,
                    "expected_language": src_lang,
                    "expected_run_number": run_no,
                    "tts_engine": "espeak",
                    "expected_tts_engine": "auto",
                }

            _, switched = _http_json(server, "PATCH", f"/api/projects/{pid}/edition", body=patch_body, auth=True)
            assert switched["edition"]["source_language"] == src_lang
            assert switched["edition"]["language"] == tgt_lang
            assert switched["edition"]["mode"] != "original"

            _grant_consent_and_run_continue(server, pid, switched, chat_base_url=AI_BASE_URL)
            _, done = _http_json(server, "GET", f"/api/projects/{pid}?language={tgt_lang}")
            ch_id = int(done["chapters"][0]["id"])
            _, rdr = _http_json(server, "GET", f"/api/projects/{pid}/chapters/{ch_id}/reader?language={tgt_lang}")
            all_text = "\n".join(str(c["text"]) for c in rdr["cards"])
            for phrase in expected_phrases:
                assert phrase in all_text
            _, voices = _http_json(server, "GET", f"/api/projects/{pid}/voices?language={tgt_lang}")
            assert voices["roles"] and all(tgt_lang in str(r["voice_id"]).lower() for r in voices["roles"])
            _assert_downloadable_mp3(server, str(done["merged_audio"]["download_url"]), expected_lang=tgt_lang)

        # Verify direct (source_language -> target_language) calls carry original source text with zero English pivot.
        trans_calls = [p for k, _, p in calls if k == "script_translation"]
        assert not any(p.get("target_language") == "en" for p in trans_calls)
        observed_inputs = {
            (str(p.get("source_language", "")).split("-")[0], str(p.get("target_language", ""))): "".join(
                str(s["text"]) for s in p.get("sentences", [])
            )
            for p in trans_calls
        }
        assert "提灯の明かり" in observed_inputs.get(("ja", "fr"), "")
        assert "toits de pierre" in observed_inputs.get(("fr", "ko"), "")
        assert "หน้าต่างไม้" in observed_inputs.get(("th", "id"), "")

        # Arbitrary BCP-47 source ('ar') accepted as input while rejected (400) as output target.
        _, ar_src = _http_json(
            server,
            "PATCH",
            f"/api/projects/{last_pid}/edition",
            body={
                "language": "id",
                "expected_language": "id",
                "expected_run_number": last_run,
                "source_language": "ar",
                "source_confirmed": True,
            },
            auth=True,
        )
        assert ar_src["edition"]["source_language"] == "ar"
        assert ar_src["edition"]["available_languages"] == list(EXPECTED_CANONICAL_EDITIONS)
        _http_json(
            server,
            "PATCH",
            f"/api/projects/{last_pid}/edition",
            body={"language": "ar", "expected_language": "id", "expected_run_number": last_run},
            auth=True,
            expected_status=400,
        )
