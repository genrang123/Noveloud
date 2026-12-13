"""Isolated real-browser fixture tests for the multilingual Studio frontend contract."""

from __future__ import annotations

from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hashlib
import json
import os
from pathlib import Path
import sys
import threading
from typing import Any
from urllib.parse import parse_qs, urlparse

from story_audiobook.projects import edition_exports, editions
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.store import AnalysisSpan, Project
from story_audiobook.speech.espeak_spec import ESPEAK_LANGUAGE_SPECS
from story_audiobook.speech.local_tts import TtsConfig, list_espeak_voices, model_identity
from story_audiobook.web import WebService, create_server
from story_audiobook.web.config import WEB_SETTINGS_FILENAME, JsonMachineSettings
from story_audiobook.web.middleware import CSP
from story_audiobook.web.routers.static import STATIC_ASSETS
from story_audiobook.web.studio import WebStudioController

from _web_e2e_support import (
    E2E_SCRIPTS_DIR,
    WEB_ASSETS_DIR,
    build_silent_mp3_bytes,
    require_browser_prereqs,
    run_node_cdp_script,
    running_web_server,
)

_STATIC_ASSETS: dict[str, str] = dict(STATIC_ASSETS)
_CSP: str = CSP

_CANONICAL_EDITION_LANGUAGES: tuple[str, ...] = (
    "vi",
    "en",
    "zh",
    "ja",
    "ko",
    "fr",
    "de",
    "es",
    "it",
    "pt",
    "ru",
    "hi",
    "th",
    "id",
)

_EDITION_LABELS_VI: dict[str, str] = {
    "vi": "Tiếng Việt",
    "en": "Tiếng Anh (Mỹ)",
    "zh": "Quan thoại (Giản thể)",
    "ja": "Tiếng Nhật",
    "ko": "Tiếng Hàn",
    "fr": "Tiếng Pháp",
    "de": "Tiếng Đức",
    "es": "Tiếng Tây Ban Nha",
    "it": "Tiếng Ý",
    "pt": "Tiếng Bồ Đào Nha",
    "ru": "Tiếng Nga",
    "hi": "Tiếng Hindi",
    "th": "Tiếng Thái",
    "id": "Tiếng Indonesia",
}

_EDITION_LABELS_EN: dict[str, str] = {
    "vi": "Vietnamese",
    "en": "English (US)",
    "zh": "Mandarin (Simplified)",
    "ja": "Japanese",
    "ko": "Korean",
    "fr": "French",
    "de": "German",
    "es": "Spanish",
    "it": "Italian",
    "pt": "Portuguese",
    "ru": "Russian",
    "hi": "Hindi",
    "th": "Thai",
    "id": "Indonesian",
}

_TRANSLATED_CARDS_FIXTURE: dict[str, tuple[str, str]] = {
    "ja": ("朝の空の色が静かな谷の上でやわらいだ。", "「もう出かけましょうか？」"),
    "fr": ("La couleur du ciel matinal s’adoucit au-dessus de la vallée paisible.", "« Devons-nous partir ? »"),
}


class _MultilingualFixtureState:
    def __init__(self) -> None:
        self.csrf_token = "fixture-csrf-token"
        self.mp3_bytes = build_silent_mp3_bytes(40)
        self.mp3_by_lang: dict[str, bytes] = {
            "en": self.mp3_bytes,
            "zh": build_silent_mp3_bytes(42),
            "ja": build_silent_mp3_bytes(44),
            "fr": build_silent_mp3_bytes(46),
        }
        self.active_language = "en"
        self.audio_languages = ["en"]
        self.source_language = ""
        self.source_confirmed = False
        self.tts_overrides: dict[str, str] = {lang: "" for lang in _CANONICAL_EDITION_LANGUAGES}
        self.reader_revisions: dict[str, str] = {lang: f"rev-{lang}-1" for lang in _CANONICAL_EDITION_LANGUAGES}
        self.zh_edited_101 = False
        self.zh_text_101 = "你好，朋友。"
        self.zh_review_102 = True
        self.zh_text_102 = "我手动修改的句子。"
        self.zh_must_rebuild = False
        self.zh_single_voice_applied = False
        self.consent_granted: dict[str, bool] = {
            lang: (lang != "zh") for lang in _CANONICAL_EDITION_LANGUAGES
        }
        self.calls: list[tuple[str, str, dict[str, Any]]] = []

    def _default_engine_for(self, lang: str) -> str:
        if lang == "vi":
            return "vieneu"
        if lang in {"en", "zh"}:
            return "kokoro"
        return "espeak"

    def _engine_choices_for(self, lang: str) -> list[str]:
        if lang == "vi":
            return ["vieneu", "omnivoice"]
        if lang == "en":
            return ["kokoro", "espeak", "supertonic", "omnivoice"]
        if lang == "zh":
            return ["kokoro", "espeak", "omnivoice"]
        return ["espeak", "omnivoice"]

    def _edition_label(self, lang: str, locale: str = "vi") -> str:
        table = _EDITION_LABELS_EN if locale.lower().startswith("en") else _EDITION_LABELS_VI
        return table.get(lang, lang)

    def _edition_payload(self, lang: str, *, locale: str = "vi") -> dict[str, Any]:
        src = self.source_language
        src_base = src.lower().split("-")[0] if src else ""
        mode = "original" if (self.source_confirmed and src_base == lang) else "translate"
        override = self.tts_overrides.get(lang, "")
        eff_engine = override or self._default_engine_for(lang)
        choices_for_lang = self._engine_choices_for(lang)
        tts_engine_choices = [
            {
                "id": eng,
                "engine": eng,
                "configured": True,
                "compatible": True,
                "has_catalog_voices": True,
                "selected": eng == eff_engine,
                "is_override": eng == override,
            }
            for eng in choices_for_lang
        ]
        edition: dict[str, Any] = {
            "language": lang,
            "language_label": self._edition_label(lang, locale),
            "source_language": src,
            "source_confirmed": self.source_confirmed,
            "mode": mode,
            "available_languages": list(_CANONICAL_EDITION_LANGUAGES),
            "audio_languages": list(self.audio_languages),
            "tts_engine": eff_engine,
            "tts_engine_override": override,
            "tts_engine_choices": tts_engine_choices,
            "tts_compatible": True,
            "must_rebuild": self.zh_must_rebuild if lang == "zh" else False,
        }
        if lang == "zh" and self.zh_must_rebuild:
            edition["previous_export"] = {
                "url": "/api/projects/ml-demo/audio/merged?language=zh&previous=1",
                "download_url": "/api/projects/ml-demo/audio/merged?language=zh&previous=1&download=1",
                "filename": "ml-demo-zh-previous.mp3",
                "scope": "1",
                "scope_label": "Tập 1",
                "language": "zh",
                "audio_revision": "zh-prev-1",
            }
        return edition

    def detail_payload(self, lang: str | None = None, *, locale: str = "vi") -> dict[str, Any]:
        use_lang = lang or self.active_language
        ed = self._edition_payload(use_lang, locale=locale)
        zh_stale = use_lang == "zh" and self.zh_must_rebuild
        return {
            "id": "ml-demo",
            "title": "Multilingual Story",
            "active_run_number": 1,
            "selected_volume_id": 1,
            "scope_revision": f"scope-{use_lang}-{'stale' if zh_stale else 'fresh'}",
            "supports_pipeline": True,
            "edition": ed,
            "volumes": [{"id": 1, "title": "Book One"}],
            "chapters": [
                {
                    "id": 1,
                    "volume_id": 1,
                    "index": 1,
                    "title": "Chapter 1",
                    "included": True,
                    "has_text": True,
                    "word_count": 120,
                    "duration_ms": 3000,
                    "translation_state": "complete",
                    "translated_count": 2,
                    "total_span_count": 2,
                    "audio_ready": not zh_stale,
                    "audio_stale": zh_stale,
                    "must_rebuild": zh_stale,
                    "needs_review": use_lang == "zh" and self.zh_review_102,
                    "review_count": 1 if (use_lang == "zh" and self.zh_review_102) else 0,
                    "audio_url": f"/api/projects/ml-demo/chapters/1/audio?language={use_lang}",
                    "download_url": f"/api/projects/ml-demo/chapters/1/audio?language={use_lang}&download=1",
                    "timeline_url": f"/api/projects/ml-demo/chapters/1/timeline?language={use_lang}",
                    "audio_revision": f"ch1-{use_lang}-1",
                }
            ],
            "merged_audio": {
                "available": not zh_stale,
                "stale": zh_stale,
                "scope_label": "Tập 1",
                "filename": f"ml-demo-{use_lang}.mp3",
                "audio_revision": f"merged-{use_lang}-1",
                "stream_url": f"/api/projects/ml-demo/audio/merged?language={use_lang}",
                "download_url": f"/api/projects/ml-demo/audio/merged?language={use_lang}&download=1",
                "timeline_url": None,
            },
            "phases": [
                {"id": "analyze", "index": 1, "label": "Phân tích", "state": "done", "done_units": 1, "total_units": 1, "can_run": False, "blockers": []},
                {"id": "translate", "index": 2, "label": "Dịch", "state": "done", "done_units": 1, "total_units": 1, "can_run": False, "blockers": []},
                {"id": "assign_voices", "index": 3, "label": "Gán giọng", "state": "done", "done_units": 2, "total_units": 2, "can_run": False, "blockers": []},
                {
                    "id": "synthesize_audio",
                    "index": 4,
                    "label": "Tạo audio",
                    "state": "pending" if zh_stale else "done",
                    "done_units": 0 if zh_stale else 1,
                    "total_units": 1,
                    "can_run": True if zh_stale else False,
                    "blockers": [],
                },
                {
                    "id": "merge_export",
                    "index": 5,
                    "label": "Ghép audio",
                    "state": "pending" if zh_stale else "done",
                    "done_units": 0 if zh_stale else 1,
                    "total_units": 1,
                    "can_run": True if zh_stale else False,
                    "blockers": [],
                },
            ],
            "next_phase": "synthesize_audio" if zh_stale else None,
            "consent": {
                "required": True,
                "granted": self.consent_granted.get(use_lang, False),
                "endpoint": "http://127.0.0.1:18080/v1",
                "model": "test-llm",
            },
            "job": {"active": False, "status": "idle"},
        }

    def reader_payload(self, lang: str, *, locale: str = "vi") -> dict[str, Any]:
        ed = self._edition_payload(lang, locale=locale)
        if lang == "en":
            cards = [
                {
                    "span_id": 101,
                    "ordinal": 0,
                    "role": "narrator",
                    "speaker_id": "SYS_NARRATOR",
                    "speaker_label": "Người kể chuyện",
                    "is_narrator": True,
                    "text": "The colour of the sky softened.",
                    "language": "en-GB",
                    "editable": True,
                },
                {
                    "span_id": 102,
                    "ordinal": 1,
                    "role": "character:alice",
                    "speaker_id": "char_alice",
                    "speaker_label": "Alice",
                    "is_narrator": False,
                    "text": "“Shall we go?”",
                    "language": "en-GB",
                    "editable": True,
                },
            ]
        elif lang in _TRANSLATED_CARDS_FIXTURE:
            t101, t102 = _TRANSLATED_CARDS_FIXTURE[lang]
            cards = [
                {
                    "span_id": 101,
                    "ordinal": 0,
                    "role": "narrator",
                    "speaker_id": "SYS_NARRATOR",
                    "speaker_label": "Người kể chuyện",
                    "is_narrator": True,
                    "text": t101,
                    "language": lang,
                    "edited": False,
                    "stale": False,
                    "edit_revision": f"edit-rev-{lang}-101-1",
                    "audio_stale": False,
                    "editable": True,
                },
                {
                    "span_id": 102,
                    "ordinal": 1,
                    "role": "character:alice",
                    "speaker_id": "char_alice",
                    "speaker_label": "Alice",
                    "is_narrator": False,
                    "text": t102,
                    "language": lang,
                    "edited": False,
                    "stale": False,
                    "edit_revision": f"edit-rev-{lang}-102-1",
                    "audio_stale": False,
                    "editable": True,
                },
            ]
        else:
            cards = [
                {
                    "span_id": 101,
                    "ordinal": 0,
                    "role": "narrator",
                    "speaker_id": "SYS_NARRATOR",
                    "speaker_label": "Người kể chuyện",
                    "is_narrator": True,
                    "text": self.zh_text_101,
                    "language": "zh",
                    "edited": self.zh_edited_101,
                    "stale": False,
                    "edit_revision": "edit-rev-101-1",
                    "audio_stale": self.zh_must_rebuild,
                    "editable": True,
                },
                {
                    "span_id": 102,
                    "ordinal": 1,
                    "role": "character:alice",
                    "speaker_id": "char_alice",
                    "speaker_label": "Alice",
                    "is_narrator": False,
                    "text": self.zh_text_102,
                    "language": "zh",
                    "edited": True,
                    "stale": self.zh_review_102,
                    "edit_revision": "edit-rev-102-1",
                    "generated_text": "新译文：我们走吧？",
                    "editable": True,
                },
            ]
        return {
            "project_id": "ml-demo",
            "chapter_id": 1,
            "language": lang,
            "mode": ed["mode"],
            "reader_revision": self.reader_revisions.get(lang, f"rev-{lang}-1"),
            "translation_state": "complete",
            "translated_count": len(cards),
            "total_count": len(cards),
            "cards": cards,
        }

    def compare_payload(self, lang: str, *, locale: str = "vi") -> dict[str, Any]:
        ed = self._edition_payload(lang, locale=locale)
        if lang in _TRANSLATED_CARDS_FIXTURE:
            t101, t102 = _TRANSLATED_CARDS_FIXTURE[lang]
        elif lang == "zh":
            t101, t102 = self.zh_text_101, self.zh_text_102
        else:
            t101, t102 = "The colour of the sky softened.", "“Shall we go?”"
        rows = [
            {
                "ordinal": 0,
                "span_id": 101,
                "row_key": "span:101",
                "role": "narrator",
                "speaker_id": "SYS_NARRATOR",
                "speaker_label": "Người kể chuyện",
                "is_narrator": True,
                "source_text": "The colour of the sky softened.",
                "translated_text": t101,
                "translation_status": "translated",
                "edited": self.zh_edited_101 if lang == "zh" else False,
                "stale": False,
                "edit_revision": f"edit-rev-{lang}-101-1" if lang != "zh" else "edit-rev-101-1",
                "audio_stale": self.zh_must_rebuild if lang == "zh" else False,
            },
            {
                "ordinal": 1,
                "span_id": 102,
                "row_key": "span:102",
                "role": "character:alice",
                "speaker_id": "char_alice",
                "speaker_label": "Alice",
                "is_narrator": False,
                "source_text": "“Shall we go?”",
                "translated_text": t102,
                "translation_status": "stale" if (lang == "zh" and self.zh_review_102) else "translated",
                "edited": True if lang == "zh" else False,
                "stale": self.zh_review_102 if lang == "zh" else False,
                "edit_revision": f"edit-rev-{lang}-102-1" if lang != "zh" else "edit-rev-102-1",
                "generated_text": "新译文：我们走吧？" if lang == "zh" else "",
            },
        ]
        return {
            "project_id": "ml-demo",
            "active_run_number": 1,
            "chapter_id": 1,
            "volume_id": 1,
            "included": True,
            "mode": ed["mode"],
            "editable": True,
            "source_language": self.source_language or "en",
            "target_language": lang,
            "reader_revision": self.reader_revisions.get(lang, f"rev-{lang}-1"),
            "source_mode": "spans",
            "analyzed": True,
            "analysis_complete": True,
            "translation_state": "complete",
            "translated_count": 2,
            "stale_count": 1 if (lang == "zh" and self.zh_review_102) else 0,
            "pending_count": 0,
            "total_count": 2,
            "offset": 0,
            "limit": 40,
            "has_more": False,
            "rows": rows,
        }

    def voices_payload(self, lang: str) -> dict[str, Any]:
        eff_engine = self.tts_overrides.get(lang, "") or self._default_engine_for(lang)
        if eff_engine == "espeak":
            catalog_voices = [
                {
                    "id": f"espeak_{lang}_m1",
                    "label": f"eSpeak {lang.upper()} Male 1 (Formant)",
                    "language": lang,
                },
                {
                    "id": f"espeak_{lang}_f1",
                    "label": f"eSpeak {lang.upper()} Female 1 (Formant)",
                    "language": lang,
                },
            ]
            narrator_voice = catalog_voices[0]
            alice_voice = catalog_voices[1]
        elif eff_engine == "omnivoice":
            catalog_voices = [
                {
                    "id": f"omni-{lang}-1",
                    "label": f"OmniVoice {lang.upper()} 1",
                    "language": lang,
                },
            ]
            narrator_voice = catalog_voices[0]
            alice_voice = catalog_voices[0]
        else:
            catalog_voices = [
                {
                    "id": f"kokoro-{lang}-1",
                    "label": f"Kokoro {lang.upper()} 1",
                    "language": lang,
                },
                {
                    "id": f"kokoro-{lang}-2",
                    "label": f"Kokoro {lang.upper()} 2",
                    "language": lang,
                },
            ]
            if lang == "zh" and self.zh_single_voice_applied:
                narrator_voice = catalog_voices[1]
                alice_voice = catalog_voices[1]
            else:
                narrator_voice = catalog_voices[0]
                alice_voice = catalog_voices[0]
        return {
            "project_id": "ml-demo",
            "active_run_number": 1,
            "selected_volume_id": 1,
            "language": lang,
            "engine": eff_engine,
            "tts_ready": True,
            "can_edit": True,
            "catalog_loaded": True,
            "voice_revision": f"vrev-{lang}-{eff_engine}-{'single' if (lang == 'zh' and self.zh_single_voice_applied) else 'init'}",
            "single_voice_supported": True,
            "catalog_voices": catalog_voices,
            "roles": [
                {
                    "role": "narrator",
                    "label": "Người kể chuyện",
                    "gender": "narrator",
                    "assigned": True,
                    "voice_id": narrator_voice["id"],
                    "voice_label": narrator_voice["label"],
                    "model_matches": True,
                    "valid_in_catalog": True,
                    "in_scope": True,
                },
                {
                    "role": "character:alice",
                    "label": "Alice",
                    "gender": "female",
                    "traits": "Calm",
                    "assigned": True,
                    "voice_id": alice_voice["id"],
                    "voice_label": alice_voice["label"],
                    "model_matches": True,
                    "valid_in_catalog": True,
                    "in_scope": True,
                },
            ],
        }


def _make_handler(fixture: _MultilingualFixtureState) -> type[BaseHTTPRequestHandler]:
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            del format, args

        def _send_json(self, status: int, data: dict[str, Any]) -> None:
            body = json.dumps(data, ensure_ascii=False).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Content-Security-Policy", _CSP)
            self.end_headers()
            self.wfile.write(body)

        def _send_bytes(
            self,
            status: int,
            content_type: str,
            data: bytes,
            *,
            extra_headers: dict[str, str] | None = None,
        ) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Content-Security-Policy", _CSP)
            if extra_headers:
                for hdr_k, hdr_v in extra_headers.items():
                    self.send_header(hdr_k, hdr_v)
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(data)

        def _req_locale(self) -> str:
            raw = (self.headers.get("X-Studio-Locale") or "").strip().lower()
            return "en" if raw.startswith("en") else "vi"

        def _read_json(self) -> dict[str, Any]:
            length = int(self.headers.get("Content-Length", "0") or "0")
            if length <= 0:
                return {}
            raw = self.rfile.read(length)
            return dict(json.loads(raw.decode("utf-8")))

        def do_HEAD(self) -> None:
            self.do_GET()

        def do_GET(self) -> None:
            parsed = urlparse(self.path)
            path = parsed.path
            qs = parse_qs(parsed.query)
            req_lang = (qs.get("language") or [""])[0].strip().lower() or fixture.active_language
            req_locale = self._req_locale()

            if path == "/":
                html = (WEB_ASSETS_DIR / "index.html").read_text(encoding="utf-8")
                html = html.replace("{{CSRF_TOKEN}}", fixture.csrf_token)
                self._send_bytes(HTTPStatus.OK, "text/html; charset=utf-8", html.encode("utf-8"))
                return

            if path.startswith("/assets/"):
                rel = path[len("/assets/") :]
                ctype = _STATIC_ASSETS.get(rel)
                asset_path = WEB_ASSETS_DIR / rel
                if ctype and asset_path.is_file():
                    self._send_bytes(HTTPStatus.OK, ctype, asset_path.read_bytes())
                    return
                self._send_json(HTTPStatus.NOT_FOUND, {"error": "not_found"})
                return

            if path == "/api/status":
                self._send_json(HTTPStatus.OK, {"ready": True, "max_upload_mb": 100})
                return

            if path == "/api/projects":
                self._send_json(
                    HTTPStatus.OK,
                    {"projects": [{"id": "ml-demo", "title": "Multilingual Story", "active_run_number": 1}]},
                )
                return

            if path == "/api/projects/ml-demo":
                self._send_json(HTTPStatus.OK, fixture.detail_payload(req_lang, locale=req_locale))
                return

            if path == "/api/projects/ml-demo/runs":
                self._send_json(HTTPStatus.OK, {"active_run_number": 1, "runs": [{"number": 1, "main": True, "active": True}]})
                return

            if path == "/api/projects/ml-demo/voices":
                self._send_json(HTTPStatus.OK, fixture.voices_payload(req_lang))
                return

            if path == "/api/projects/ml-demo/chapters/1/reader":
                self._send_json(HTTPStatus.OK, fixture.reader_payload(req_lang, locale=req_locale))
                return

            if path == "/api/projects/ml-demo/chapters/1/translation-compare":
                self._send_json(HTTPStatus.OK, fixture.compare_payload(req_lang, locale=req_locale))
                return

            if path == "/api/projects/ml-demo/chapters/1/timeline":
                self._send_json(HTTPStatus.OK, {"timing_available": False, "peaks": [30, 60, 40], "cues": [], "duration_ms": 3000})
                return

            if path.startswith("/api/projects/ml-demo/audio/") or path.endswith("/audio") or "/preview-audio/" in path:
                audio_bytes = fixture.mp3_by_lang.get(req_lang, fixture.mp3_bytes)
                extra: dict[str, str] = {}
                if (qs.get("download") or [""])[0] == "1":
                    extra["Content-Disposition"] = f'attachment; filename="ml-demo-{req_lang}.mp3"'
                self._send_bytes(HTTPStatus.OK, "audio/mpeg", audio_bytes, extra_headers=extra)
                return

            if path == "/api/tts/voices":
                self._send_json(HTTPStatus.OK, {"engine": "kokoro", "voices": [], "loaded": True})
                return

            self._send_json(HTTPStatus.NOT_FOUND, {"error": "not_found", "path": path})

        def do_PATCH(self) -> None:
            parsed = urlparse(self.path)
            path = parsed.path
            body = self._read_json()
            req_locale = self._req_locale()
            fixture.calls.append(("PATCH", path, body))

            if path == "/api/projects/ml-demo/edition":
                expected_lang = str(body.get("expected_language") or "").strip().lower()
                if expected_lang and expected_lang != fixture.active_language:
                    self._send_json(
                        HTTPStatus.CONFLICT,
                        {"error": "stale_language", "message": "Edition language changed."},
                    )
                    return
                if body.get("language"):
                    next_lang = str(body["language"]).strip().lower()
                    if next_lang not in _CANONICAL_EDITION_LANGUAGES:
                        self._send_json(
                            HTTPStatus.BAD_REQUEST,
                            {"error": "invalid_language", "message": f"Unsupported language: {next_lang}"},
                        )
                        return
                    fixture.active_language = next_lang
                    if next_lang not in fixture.audio_languages:
                        fixture.audio_languages.append(next_lang)
                if body.get("source_language"):
                    fixture.source_language = str(body["source_language"]).strip()
                    fixture.source_confirmed = True
                if "tts_engine" in body:
                    expected_eng = str(body.get("expected_tts_engine") or "").strip().lower()
                    cur_eng = fixture.tts_overrides.get(fixture.active_language, "") or "auto"
                    if expected_eng and expected_eng != cur_eng:
                        self._send_json(
                            HTTPStatus.CONFLICT,
                            {"error": "stale_edition", "message": "Edition TTS engine changed."},
                        )
                        return
                    raw_eng = str(body.get("tts_engine") or "").strip().lower()
                    fixture.tts_overrides[fixture.active_language] = "" if raw_eng in {"", "auto"} else raw_eng
                self._send_json(HTTPStatus.OK, fixture.detail_payload(fixture.active_language, locale=req_locale))
                return

            if path == "/api/projects/ml-demo/chapters/1/sentences/101":
                action = str(body.get("action", "save"))
                if action == "save":
                    fixture.zh_text_101 = str(body.get("text", "")).strip()
                    fixture.zh_edited_101 = True
                    fixture.zh_must_rebuild = True
                    fixture.reader_revisions["zh"] = "rev-zh-2"
                self._send_json(
                    HTTPStatus.OK,
                    {
                        "span_id": 101,
                        "language": "zh",
                        "action": action,
                        "changed": True,
                        "text": fixture.zh_text_101,
                        "edited": True,
                        "stale": False,
                        "edit_revision": "edit-rev-101-2",
                        "reader_revision": fixture.reader_revisions["zh"],
                        "compare_revision": fixture.reader_revisions["zh"],
                        "audio_stale": True,
                    },
                )
                return

            if path == "/api/projects/ml-demo/chapters/1/sentences/102":
                action = str(body.get("action", ""))
                if action == "keep":
                    fixture.zh_review_102 = False
                elif action == "generated":
                    fixture.zh_review_102 = False
                    fixture.zh_text_102 = "新译文：我们走吧？"
                fixture.reader_revisions["zh"] = "rev-zh-3"
                self._send_json(
                    HTTPStatus.OK,
                    {
                        "span_id": 102,
                        "language": "zh",
                        "action": action,
                        "changed": True,
                        "text": fixture.zh_text_102,
                        "edited": action == "keep",
                        "stale": False,
                        "generated_text": "新译文：我们走吧？" if action == "keep" else None,
                        "edit_revision": "edit-rev-102-2",
                        "reader_revision": fixture.reader_revisions["zh"],
                        "compare_revision": fixture.reader_revisions["zh"],
                        "audio_stale": action == "generated",
                    },
                )
                return

            self._send_json(HTTPStatus.NOT_FOUND, {"error": "not_found"})

        def do_POST(self) -> None:
            parsed = urlparse(self.path)
            path = parsed.path
            body = self._read_json()
            fixture.calls.append(("POST", path, body))

            if path == "/api/tts/voices/preview":
                self._send_json(
                    HTTPStatus.OK,
                    {
                        "audio_url": "/api/projects/ml-demo/preview-audio/voice.mp3",
                    },
                )
                return

            if path == "/api/projects/ml-demo/chapters/1/sentences/101/preview":
                self._send_json(
                    HTTPStatus.OK,
                    {
                        "audio_url": "/api/projects/ml-demo/preview-audio/101.mp3",
                        "text": body.get("text", ""),
                    },
                )
                return

            if path == "/api/projects/ml-demo/voices/single":
                assert body.get("confirm") is True
                fixture.zh_single_voice_applied = True
                self._send_json(
                    HTTPStatus.OK,
                    {
                        "voices": fixture.voices_payload("zh"),
                        "detail": fixture.detail_payload("zh"),
                    },
                )
                return

            if path == "/api/projects/ml-demo/consent":
                lang = str(body.get("language") or fixture.active_language)
                fixture.consent_granted[lang] = True
                self._send_json(HTTPStatus.OK, fixture.detail_payload(lang))
                return

            if path == "/api/projects/ml-demo/run":
                lang = str(body.get("language") or fixture.active_language)
                self._send_json(HTTPStatus.ACCEPTED, fixture.detail_payload(lang))
                return

            self._send_json(HTTPStatus.NOT_FOUND, {"error": "not_found"})

    return Handler


def test_multilingual_workflow_browser_contract() -> None:
    node_bin, chrome_bin = require_browser_prereqs()
    fixture = _MultilingualFixtureState()
    server = ThreadingHTTPServer(("127.0.0.1", 0), _make_handler(fixture))
    thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02}, daemon=True)
    thread.start()
    try:
        host, port = server.server_address[0], int(server.server_address[1])
        base_url = f"http://{host}:{port}"
        proc = run_node_cdp_script(
            node_bin,
            E2E_SCRIPTS_DIR / "multilingual_workflow_check.mjs",
            [
                json.dumps(
                    {
                        "url": base_url,
                        "chromeBin": chrome_bin,
                        "expectedCanonicalLanguages": list(_CANONICAL_EDITION_LANGUAGES),
                        "expectedJaBytes": len(fixture.mp3_by_lang["ja"]),
                        "expectedFrBytes": len(fixture.mp3_by_lang["fr"]),
                    }
                )
            ],
            timeout=90,
        )
        assert proc.returncode == 0, f"Browser E2E failed:\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        assert "MULTILINGUAL_WORKFLOW_E2E_OK" in proc.stdout

        # Verify backend contract payloads captured from real browser interactions
        edition_patches = [b for m, p, b in fixture.calls if m == "PATCH" and p == "/api/projects/ml-demo/edition"]
        assert all("purpose" not in b and "expected_purpose" not in b for b in edition_patches)
        assert any(b.get("source_language") == "en-GB" and b.get("source_confirmed") is True for b in edition_patches)
        assert all(b.get("source_language") != "other" for b in edition_patches)
        assert any(b.get("language") == "zh" and b.get("expected_language") == "en" for b in edition_patches)
        assert any(
            b.get("language") == "zh"
            and b.get("tts_engine") == "espeak"
            and b.get("expected_tts_engine") == "auto"
            for b in edition_patches
        )
        assert any(
            b.get("language") == "zh"
            and b.get("tts_engine") == "auto"
            and b.get("expected_tts_engine") == "espeak"
            for b in edition_patches
        )
        # Non-Latin (ja) and Latin (fr) target transitions + per-edition engine overrides
        assert any(b.get("language") == "ja" and b.get("expected_language") == "zh" for b in edition_patches)
        assert any(
            b.get("language") == "ja"
            and b.get("tts_engine") == "espeak"
            and b.get("expected_tts_engine") == "auto"
            for b in edition_patches
        )
        assert any(
            b.get("language") == "ja"
            and b.get("tts_engine") == "auto"
            and b.get("expected_tts_engine") == "espeak"
            for b in edition_patches
        )
        assert any(b.get("language") == "fr" and b.get("expected_language") == "ja" for b in edition_patches)
        assert any(
            b.get("language") == "fr"
            and b.get("tts_engine") == "espeak"
            and b.get("expected_tts_engine") == "auto"
            for b in edition_patches
        )
        assert any(
            b.get("language") == "fr"
            and b.get("tts_engine") == "auto"
            and b.get("expected_tts_engine") == "espeak"
            for b in edition_patches
        )
        assert any(
            b.get("language") == "en"
            and b.get("tts_engine") == "supertonic"
            and b.get("expected_tts_engine") == "auto"
            for b in edition_patches
        )

        # Sentence preview received the ACTUAL edited text before save
        preview_posts = [b for m, p, b in fixture.calls if m == "POST" and p.endswith("/sentences/101/preview")]
        assert len(preview_posts) == 1
        assert preview_posts[0]["language"] == "zh"
        assert preview_posts[0]["text"] == "你好，修订版。"

        # Sentence save & keep payloads carry per-sentence expected_revision and expected_run_number
        save_patches = [b for m, p, b in fixture.calls if m == "PATCH" and p.endswith("/sentences/101")]
        assert save_patches and save_patches[0]["action"] == "save"
        assert save_patches[0]["expected_revision"] == "edit-rev-101-1"
        assert save_patches[0]["expected_run_number"] == 1

        keep_patches = [b for m, p, b in fixture.calls if m == "PATCH" and p.endswith("/sentences/102")]
        assert keep_patches and keep_patches[0]["action"] == "keep"
        assert keep_patches[0]["expected_revision"] == "edit-rev-102-1"

        # Single-voice audition preview ran before explicit overwrite confirmation
        voice_preview_posts = [b for m, p, b in fixture.calls if m == "POST" and p == "/api/tts/voices/preview"]
        assert any(b.get("voice_id") == "kokoro-zh-2" for b in voice_preview_posts)

        # Single voice POST happened only after explicit confirmation with confirm=True
        single_posts = [b for m, p, b in fixture.calls if m == "POST" and p.endswith("/voices/single")]
        assert len(single_posts) == 1
        assert single_posts[0]["language"] == "zh"
        assert single_posts[0]["voice_id"] == "kokoro-zh-2"
        assert single_posts[0]["confirm"] is True

        # Consent and run passed active edition language=zh with no retired purpose fields;
        # switching/browsing en, ja, fr triggered zero run calls.
        consent_posts = [b for m, p, b in fixture.calls if m == "POST" and p.endswith("/consent")]
        run_posts = [b for m, p, b in fixture.calls if m == "POST" and p.endswith("/run")]
        assert len(consent_posts) == 1 and consent_posts[0]["language"] == "zh"
        assert all("purpose" not in b and "expected_purpose" not in b for b in consent_posts)
        assert len(run_posts) == 1 and run_posts[0]["language"] == "zh"
        assert all("purpose" not in b and "expected_purpose" not in b for b in run_posts)
        assert all(b.get("language") not in {"en", "ja", "fr"} for b in run_posts)
    finally:
        server.shutdown()
        server.server_close()


_SYNTHETIC_ESPEAK_BASE_SPECS: tuple[tuple[str, tuple[str, ...], str, tuple[str, ...]], ...] = (
    ("en_dict", ("lang", "gmw", "en-US"), "English (America)", ("en-us 2",)),
    ("cmn_dict", ("lang", "sit", "cmn"), "Chinese (Mandarin)", ("cmn", "zh")),
    ("ja_dict", ("lang", "jpx", "ja"), "Japanese", ("ja",)),
    ("ko_dict", ("lang", "ko"), "Korean", ("ko",)),
    ("fr_dict", ("lang", "roa", "fr"), "French (France)", ("fr", "fr-fr")),
    ("de_dict", ("lang", "gmw", "de"), "German", ("de",)),
    ("es_dict", ("lang", "roa", "es"), "Spanish (Spain)", ("es",)),
    ("it_dict", ("lang", "roa", "it"), "Italian", ("it",)),
    ("pt_dict", ("lang", "roa", "pt"), "Portuguese (Portugal)", ("pt",)),
    ("pt_dict", ("lang", "roa", "pt-BR"), "Portuguese (Brazil)", ("pt-br", "pt")),
    ("ru_dict", ("lang", "zle", "ru"), "Russian", ("ru",)),
    ("hi_dict", ("lang", "inc", "hi"), "Hindi", ("hi",)),
    ("th_dict", ("lang", "tai", "th"), "Thai", ("th",)),
    ("id_dict", ("lang", "poz", "id"), "Indonesian", ("id",)),
)


def _create_synthetic_espeak_bundle(root: Path) -> Path:
    """Create an isolated offline eSpeak NG 1.52.0 folder discoverable by real list_espeak_voices."""
    root.mkdir(parents=True, exist_ok=True)
    data_dir = root / "espeak-ng-data"
    data_dir.mkdir(parents=True, exist_ok=True)
    for core_file in ("phondata", "phontab", "phonindex", "intonations"):
        (data_dir / core_file).write_bytes(b"espeak-core-" + core_file.encode("ascii"))

    for dict_name, lang_rel, display_name, lang_lines in _SYNTHETIC_ESPEAK_BASE_SPECS:
        (data_dir / dict_name).write_bytes(f"{dict_name}-data".encode("ascii"))
        lang_file = data_dir.joinpath(*lang_rel)
        lang_file.parent.mkdir(parents=True, exist_ok=True)
        body = f"name {display_name}\n" + "".join(f"language {line}\n" for line in lang_lines)
        lang_file.write_text(body, encoding="utf-8")

    # Mirror every exact dict/lang path declared in shipped ESPEAK_LANGUAGE_SPECS so the
    # synthetic bundle stays synchronized with eSpeak NG 1.52.0 discovery rules.
    for spec in ESPEAK_LANGUAGE_SPECS:
        dict_path = data_dir / spec.dict_name
        if not dict_path.exists():
            dict_path.write_bytes(f"{spec.dict_name}-data".encode("ascii"))
        lang_file = data_dir.joinpath(*spec.lang_rel)
        if not lang_file.exists():
            lang_file.parent.mkdir(parents=True, exist_ok=True)
            lang_file.write_text(
                f"name {spec.label_prefix}\nlanguage {spec.espeak_lang}\n",
                encoding="utf-8",
            )

    vdir = data_dir / "voices" / "!v"
    vdir.mkdir(parents=True, exist_ok=True)
    for variant in ("m1", "f1"):
        (vdir / variant).write_text(f"name {variant}\n", encoding="utf-8")
    cli_name = "espeak-ng.exe" if os.name == "nt" else "espeak-ng"
    (root / cli_name).write_bytes(b"stub-espeak-cli")
    return root


def _seed_edition_audio(
    proj: Project,
    *,
    chapter_id: int,
    language: str,
    fingerprint: str,
    chapter_mp3_bytes: bytes,
    merged_mp3_bytes: bytes,
) -> None:
    """Seed fresh chapter + merged MP3 files and receipts AFTER voices have been assigned."""
    with proj.script_transaction():
        proj.db.execute("INSERT OR REPLACE INTO audio VALUES (?,?,?,1)", (chapter_id, language, fingerprint))

    ch_path = proj.audio_path(chapter_id, language)
    ch_path.parent.mkdir(parents=True, exist_ok=True)
    ch_path.write_bytes(chapter_mp3_bytes)
    ch_stat = ch_path.stat()
    ch_sha = hashlib.sha256(chapter_mp3_bytes).hexdigest()
    proj.set_setting(
        f"chapter_audio_receipt:{language}:{chapter_id}",
        json.dumps(
            {
                "fingerprint": fingerprint,
                "file": [ch_stat.st_size, ch_stat.st_mtime_ns],
                "sha256": ch_sha,
                "stale": False,
            }
        ),
    )

    merged_name = edition_exports.merged_filename_for_scope("all")
    merged_path = ch_path.with_name(merged_name)
    merged_path.write_bytes(merged_mp3_bytes)
    m_stat = merged_path.stat()
    m_sha = hashlib.sha256(merged_mp3_bytes).hexdigest()
    proj.set_setting(
        f"audio_export:{language}:all",
        json.dumps(
            {
                "chapters": [[chapter_id, fingerprint]],
                "file": [m_stat.st_size, m_stat.st_mtime_ns],
                "sha256": m_sha,
            }
        ),
    )


def test_espeak_settings_and_edition_workflow_browser_e2e(tmp_path: Path) -> None:
    """Real combined backend + real Chrome E2E for eSpeak NG Settings, catalog listing, per-edition overrides across en/zh/ja/fr, playback/download, and legacy persisted purpose reopening."""
    node_bin, chrome_bin = require_browser_prereqs()
    lib_dir = tmp_path / "espeak-lib"
    lib_dir.mkdir(parents=True, exist_ok=True)
    espeak_dir = _create_synthetic_espeak_bundle(tmp_path / "eSpeakNG")

    machine = JsonMachineSettings(lib_dir / WEB_SETTINGS_FILENAME)
    machine.setValue("tts/engine", "vieneu")

    # Seed one isolated project with legacy persisted edition_purpose/usage_mode settings,
    # analyzed English source, Mandarin/Japanese/French translations, and real playable
    # chapter + merged MP3s for English (original), Japanese (non-Latin), and French (Latin).
    src_file = tmp_path / "story.txt"
    src_text = "The colour of the morning sky softened over the quiet valley."
    zh_text = "清晨的天空在宁静的山谷上空渐渐柔和。"
    ja_text = "朝の空の色が静かな谷の上でやわらいだ。"
    fr_text = "La couleur du ciel matinal s’adoucit au-dessus de la vallée paisible."
    src_file.write_text(src_text, encoding="utf-8")

    en_chapter_mp3 = build_silent_mp3_bytes(40)
    en_merged_mp3 = build_silent_mp3_bytes(50)
    ja_chapter_mp3 = build_silent_mp3_bytes(44)
    ja_merged_mp3 = build_silent_mp3_bytes(54)
    fr_chapter_mp3 = build_silent_mp3_bytes(46)
    fr_merged_mp3 = build_silent_mp3_bytes(56)

    project_dir = lib_dir / "espeak-book"
    with Project(project_dir, create=True) as proj:
        proj.set_setting("project_title", "eSpeak Story")
        proj.set_setting("source_language", "en")
        # Legacy persisted purpose / usage_mode settings (including unknown/corrupt value)
        # must open in the normal no-mode workflow without destructive migration.
        proj.set_setting("edition_purpose:en", "commercial")
        proj.set_setting("edition_purpose:zh", "corrupt-unknown-mode")
        proj.set_setting("edition_purpose:vi", "personal")
        proj.set_setting("usage_mode", "commercial")
        proj.import_book(src_file, [DraftChapter("Chapter 1", src_text, True)])
        vol = proj.volumes()[0]
        ch = proj.chapters()[0]
        editions.record_volume_source_language(proj, vol.id, "en", origin="manual")
        with proj.script_transaction():
            proj.apply_analysis(
                ch.id,
                0,
                len(src_text),
                [AnalysisSpan(0, len(src_text), "narrator", "")],
                [],
                {},
            )
            sp = proj.spans(ch.id)[0]
            proj.db.execute(
                "UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR' WHERE id=?",
                (sp.id,),
            )
            proj.save_generated(ch.id, "zh", {sp.id: zh_text})
            proj.save_generated(ch.id, "ja", {sp.id: ja_text})
            proj.save_generated(ch.id, "fr", {sp.id: fr_text})
            proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "analyze", "", "done"))
            for done_lang in ("en", "zh", "ja", "fr"):
                proj.db.execute(
                    "INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)",
                    (ch.id, "translate", done_lang, "done"),
                )

        # Preserve fixture order: assign real language-matched voices BEFORE seeding audio so
        # voice assignment never invalidates freshly seeded chapter/merged MP3 receipts.
        espeak_model_id = model_identity(
            TtsConfig(engine="espeak", python=Path(sys.executable), model=espeak_dir, device="cpu")
        )
        for seed_lang in ("en", "ja", "fr"):
            discovered = list_espeak_voices(espeak_dir, seed_lang) or []
            assert discovered, f"Synthetic eSpeak bundle must discover at least one {seed_lang!r} voice"
            assert all(
                v.language.lower().split("-")[0] == seed_lang for v in discovered
            ), f"Unexpected cross-language voice returned for {seed_lang!r}: {discovered}"
            proj.set_voice(seed_lang, "narrator", espeak_model_id, discovered[0].id, False)

        _seed_edition_audio(
            proj,
            chapter_id=ch.id,
            language="en",
            fingerprint="fp-en-espeak-ch1",
            chapter_mp3_bytes=en_chapter_mp3,
            merged_mp3_bytes=en_merged_mp3,
        )
        _seed_edition_audio(
            proj,
            chapter_id=ch.id,
            language="ja",
            fingerprint="fp-ja-espeak-ch1",
            chapter_mp3_bytes=ja_chapter_mp3,
            merged_mp3_bytes=ja_merged_mp3,
        )
        _seed_edition_audio(
            proj,
            chapter_id=ch.id,
            language="fr",
            fingerprint="fp-fr-espeak-ch1",
            chapter_mp3_bytes=fr_chapter_mp3,
            merged_mp3_bytes=fr_merged_mp3,
        )

    # Seed a SECOND real project with non-English (Japanese) source text and initially unknown
    # source language (PDF/manual confirmation path), plus direct French translation (no English
    # intermediate), with voices assigned BEFORE seeding audio for both original 'ja' and target 'fr'.
    ja_src_file = tmp_path / "ja-story.txt"
    ja_orig_text = "夕暮れの石畳に提灯の明かりが揺れた。"
    ja_to_fr_text = "La lueur de la lanterne vacillait sur les pavés au crépuscule."
    ja_src_file.write_text(ja_orig_text, encoding="utf-8")

    ja_src_ja_chapter_mp3 = build_silent_mp3_bytes(48)
    ja_src_ja_merged_mp3 = build_silent_mp3_bytes(58)
    ja_src_fr_chapter_mp3 = build_silent_mp3_bytes(52)
    ja_src_fr_merged_mp3 = build_silent_mp3_bytes(62)

    ja_project_dir = lib_dir / "ja-source-book"
    with Project(ja_project_dir, create=True) as ja_proj:
        ja_proj.set_setting("project_title", "Japanese Original Story")
        ja_proj.import_book(ja_src_file, [DraftChapter("第一章", ja_orig_text, True)])
        ja_vol = ja_proj.volumes()[0]
        ja_ch = ja_proj.chapters()[0]
        # Start with unknown source (like a PDF without language metadata) so the browser tests
        # manual confirmation of non-English source 'ja' -> Read Original 'ja' -> direct target 'fr'.
        editions.record_volume_source_language(ja_proj, ja_vol.id, None, origin="unknown")
        with ja_proj.script_transaction():
            ja_proj.apply_analysis(
                ja_ch.id,
                0,
                len(ja_orig_text),
                [AnalysisSpan(0, len(ja_orig_text), "narrator", "")],
                [],
                {},
            )
            ja_sp = ja_proj.spans(ja_ch.id)[0]
            ja_proj.db.execute(
                "UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR' WHERE id=?",
                (ja_sp.id,),
            )
            ja_proj.save_generated(ja_ch.id, "fr", {ja_sp.id: ja_to_fr_text})
            ja_proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ja_ch.id, "analyze", "", "done"))
            ja_proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ja_ch.id, "translate", "ja", "done"))
            ja_proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ja_ch.id, "translate", "fr", "done"))

        # Preserve fixture order: assign voices BEFORE seeding audio.
        for seed_lang in ("ja", "fr"):
            discovered = list_espeak_voices(espeak_dir, seed_lang) or []
            assert discovered, f"Synthetic eSpeak bundle must discover {seed_lang!r} voices"
            ja_proj.set_voice(seed_lang, "narrator", espeak_model_id, discovered[0].id, False)

        _seed_edition_audio(
            ja_proj,
            chapter_id=ja_ch.id,
            language="ja",
            fingerprint="fp-ja-src-ja-ch1",
            chapter_mp3_bytes=ja_src_ja_chapter_mp3,
            merged_mp3_bytes=ja_src_ja_merged_mp3,
        )
        _seed_edition_audio(
            ja_proj,
            chapter_id=ja_ch.id,
            language="fr",
            fingerprint="fp-ja-src-fr-ch1",
            chapter_mp3_bytes=ja_src_fr_chapter_mp3,
            merged_mp3_bytes=ja_src_fr_merged_mp3,
        )

    def _fake_ffmpeg_probe(timeout: float = 10.0) -> tuple[bool, str, str]:
        del timeout
        return (True, "ffmpeg.exe", "FFmpeg ready.")

    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=lambda _engine: {"python": "", "model": "", "device": "cpu", "hf_cache": ""},
        which_fn=lambda cmd: "ffmpeg.exe" if cmd == "ffmpeg" else None,
        get_secret_fn=lambda _url: "",
        set_secret_fn=lambda _url, _val: None,
        ffmpeg_probe_fn=_fake_ffmpeg_probe,
    )
    ctrl = WebStudioController(svc)
    server = create_server(library_dir=lib_dir, port=0, service=svc, studio_controller=ctrl)

    browser_cfg = {
        "url": server.url,
        "chromeBin": chrome_bin,
        "espeakModelDir": str(espeak_dir),
        "pythonExe": sys.executable,
        "expectedCanonicalLanguages": list(_CANONICAL_EDITION_LANGUAGES),
        "expectedMergedBytes": len(en_merged_mp3),
        "expectedChapterBytes": len(en_chapter_mp3),
        "expectedJaMergedBytes": len(ja_merged_mp3),
        "expectedJaChapterBytes": len(ja_chapter_mp3),
        "expectedFrMergedBytes": len(fr_merged_mp3),
        "expectedFrChapterBytes": len(fr_chapter_mp3),
        "jaSourceProjectId": "ja-source-book",
        "expectedJaSrcJaMergedBytes": len(ja_src_ja_merged_mp3),
        "expectedJaSrcFrMergedBytes": len(ja_src_fr_merged_mp3),
        "expectedJaSrcFrChapterBytes": len(ja_src_fr_chapter_mp3),
    }
    with running_web_server(server):
        proc = run_node_cdp_script(
            node_bin,
            E2E_SCRIPTS_DIR / "espeak_settings_check.mjs",
            [json.dumps(browser_cfg, ensure_ascii=False)],
            timeout=130,
        )
        assert proc.returncode == 0, f"eSpeak settings E2E failed:\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        assert "ESPEAK_SETTINGS_E2E_OK" in proc.stdout

    # Confirm backend persisted espeak engine & CPU device cleanly in isolated machine settings
    assert machine.value("tts/engine", "") == "espeak"
    assert machine.value("tts/profiles/espeak/model", "") == str(espeak_dir)
    assert machine.value("tts/profiles/espeak/device", "") == "cpu"

    # Confirm reopening the legacy project preserves raw legacy settings without destructive migration
    # and serves normal no-mode detail payloads across en, zh, ja, and fr.
    with Project(project_dir, create=False) as reopened:
        assert reopened.setting("edition_purpose:en", "") == "commercial"
        assert reopened.setting("edition_purpose:zh", "") == "corrupt-unknown-mode"
        assert reopened.setting("edition_purpose:vi", "") == "personal"
        assert reopened.setting("usage_mode", "") == "commercial"

    reopened_svc = WebService(
        lib_dir,
        machine=JsonMachineSettings(lib_dir / WEB_SETTINGS_FILENAME),
        installed_tts_fn=lambda _engine: {"python": "", "model": "", "device": "cpu", "hf_cache": ""},
        which_fn=lambda cmd: "ffmpeg.exe" if cmd == "ffmpeg" else None,
        get_secret_fn=lambda _url: "",
        set_secret_fn=lambda _url, _val: None,
        ffmpeg_probe_fn=_fake_ffmpeg_probe,
    )
    en_detail = reopened_svc.get_project_detail("espeak-book")
    run_no = int(en_detail["active_run_number"])
    zh_detail = reopened_svc.update_project_edition(
        "espeak-book",
        language="zh",
        expected_language="en",
        expected_run_number=run_no,
    )
    ja_detail = reopened_svc.update_project_edition(
        "espeak-book",
        language="ja",
        expected_language="zh",
        expected_run_number=run_no,
    )
    fr_detail = reopened_svc.update_project_edition(
        "espeak-book",
        language="fr",
        expected_language="ja",
        expected_run_number=run_no,
    )
    assert en_detail["edition"]["language"] == "en"
    assert zh_detail["edition"]["language"] == "zh"
    assert ja_detail["edition"]["language"] == "ja"
    assert fr_detail["edition"]["language"] == "fr"
    assert en_detail["merged_audio"]["available"] is True
    assert ja_detail["merged_audio"]["available"] is True
    assert fr_detail["merged_audio"]["available"] is True
    for detail in (en_detail, zh_detail, ja_detail, fr_detail):
        ed = detail["edition"]
        assert ed["available_languages"] == list(_CANONICAL_EDITION_LANGUAGES)
        assert "purpose" not in ed
        assert "rights" not in ed
        assert "rights_state" not in ed
        assert "commercial_ready" not in ed
        assert "commercial_eligible" not in ed

    # Confirm non-English source project persisted confirmed Japanese source and French target cleanly
    ja_src_detail = reopened_svc.get_project_detail("ja-source-book")
    assert ja_src_detail["edition"]["source_language"] == "ja"
    assert ja_src_detail["edition"]["source_confirmed"] is True
    assert ja_src_detail["edition"]["language"] == "fr"
    assert ja_src_detail["edition"]["mode"] != "original"
    assert ja_src_detail["merged_audio"]["available"] is True
