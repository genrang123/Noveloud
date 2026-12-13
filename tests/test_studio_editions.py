"""Focused tests for Web Studio multilingual editions, source language tracking, and run orchestration."""

from __future__ import annotations

from collections.abc import Callable
import http.client
import io
import json
from pathlib import Path
import sqlite3
import sys
import threading
import time
from typing import Any
from urllib.parse import quote
import zipfile

import pytest

from story_audiobook.chat.chat_client import ChatClient
from story_audiobook.pipeline.backend import UncertainError
from story_audiobook.pipeline.script_pipeline import validate_chapter
from story_audiobook.pipeline.workflow import TARGET, included_chapters, voice_roles
from story_audiobook.projects import importers, project_runs
from story_audiobook.projects.editions import (
    CANONICAL_EDITION_LANGUAGES,
    edition_tts_engine_override,
    engine_supports_language,
    is_original_language,
    normalize_source_language,
    preferred_engines_for_language,
    record_volume_source_language,
    source_language_for_volume,
    volume_source_info,
)
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.registry import register_character
from story_audiobook.projects.store import AnalysisSpan, Project
from story_audiobook.speech import local_tts
from story_audiobook.speech.local_tts import TtsConfig, Voice, model_identity, save_cached_voices
from story_audiobook.web import WebServer, WebService, create_server
from story_audiobook.web import service as web_service_mod
from story_audiobook.web.i18n import t, tts_engine_guidance


class _FakeMachine:
    """In-memory QSettings stand-in for deterministic tests."""

    def __init__(self, values: dict[str, object] | None = None) -> None:
        self._values: dict[str, object] = dict(values or {})

    def value(self, key: str, defaultValue: Any = None) -> Any:
        return self._values.get(key, defaultValue)

    def contains(self, key: str) -> bool:
        return key in self._values

    def setValue(self, key: str, value: object) -> None:
        self._values[key] = value


def _build_epub_bytes(
    title: str,
    chapters: list[tuple[str, str]],
    *,
    lang: str | None = "en",
) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as zf:
        zf.writestr(
            "META-INF/container.xml",
            '<?xml version="1.0"?>'
            '<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
            '<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>'
            "</rootfiles></container>",
        )
        manifest_items: list[str] = []
        spine_items: list[str] = []
        for idx, (ch_title, ch_body) in enumerate(chapters, 1):
            href = f"ch{idx}.xhtml"
            manifest_items.append(
                f'<item id="ch{idx}" href="{href}" media-type="application/xhtml+xml"/>'
            )
            spine_items.append(f'<itemref idref="ch{idx}"/>')
            zf.writestr(
                f"OEBPS/{href}",
                f'<?xml version="1.0" encoding="utf-8"?>'
                f'<html xmlns="http://www.w3.org/1999/xhtml"><head><title>{ch_title}</title></head>'
                f"<body><h1>{ch_title}</h1><p>{ch_body}</p></body></html>",
            )
        lang_tag = f"<dc:language>{lang}</dc:language>" if lang is not None else ""
        opf = (
            '<?xml version="1.0" encoding="utf-8"?>'
            '<package xmlns="http://www.idpf.org/2007/opf" version="3.0">'
            '<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">'
            f"<dc:title>{title}</dc:title>{lang_tag}</metadata>"
            f"<manifest>{''.join(manifest_items)}</manifest>"
            f"<spine>{''.join(spine_items)}</spine></package>"
        )
        zf.writestr("OEBPS/content.opf", opf)
    return buf.getvalue()


def _build_minimal_pdf_bytes(text: str) -> bytes:
    safe = text.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")
    stream = f"BT /F1 12 Tf 72 720 Td ({safe}) Tj ET".encode("latin-1")
    objects = [
        b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
        b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
        b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] "
        b"/Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n",
        b"4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
        b"5 0 obj\n<< /Length "
        + str(len(stream)).encode("ascii")
        + b" >>\nstream\n"
        + stream
        + b"\nendstream\nendobj\n",
    ]
    out = bytearray(b"%PDF-1.4\n")
    offsets: list[int] = [0]
    for obj in objects:
        offsets.append(len(out))
        out.extend(obj)
    xref_pos = len(out)
    out.extend(f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n".encode("ascii"))
    for off in offsets[1:]:
        out.extend(f"{off:010d} 00000 n \n".encode("ascii"))
    out.extend(
        f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n".encode(
            "ascii"
        )
    )
    return bytes(out)


def _start_server(server: WebServer) -> threading.Thread:
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return thread


def _http_json(
    server: WebServer,
    method: str,
    path: str,
    *,
    body: dict[str, Any] | None = None,
    raw_body: bytes | None = None,
    headers: dict[str, str] | None = None,
    auth: bool = False,
) -> tuple[int, dict[str, Any]]:
    req_headers: dict[str, str] = dict(headers or {})
    if auth:
        req_headers.setdefault("X-CSRF-Token", server.csrf_token)
        req_headers.setdefault("Origin", server.url)
    payload: bytes | None = raw_body
    if body is not None:
        payload = json.dumps(body).encode("utf-8")
        req_headers.setdefault("Content-Type", "application/json")
    conn = http.client.HTTPConnection("127.0.0.1", server.server_port, timeout=10)
    try:
        conn.request(method, path, body=payload, headers=req_headers)
        resp = conn.getresponse()
        raw = resp.read()
        data: dict[str, Any] = json.loads(raw.decode("utf-8")) if raw else {}
        return resp.status, data
    finally:
        conn.close()


def _wait_for(predicate: Callable[[], bool], timeout: float = 8.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.02)
    raise AssertionError("Timed out waiting for background job state")


def _make_vieneu_plus_kokoro_machine(
    tmp_path: Path,
    *,
    kokoro_installed_only: bool = True,
) -> tuple[_FakeMachine, Callable[[str], dict[str, str]]]:
    """Global engine is VieNeu (Vietnamese-only); Kokoro is locally installed (not globally selected)."""
    vieneu_model = tmp_path / "vieneu-model"
    vieneu_model.mkdir(exist_ok=True)
    (vieneu_model / "config.json").write_text("{}", encoding="utf-8")
    vieneu_cache = tmp_path / "vieneu-cache"
    vieneu_cache.mkdir(exist_ok=True)

    kokoro_model = tmp_path / "kokoro-model"
    kokoro_model.mkdir(exist_ok=True)
    (kokoro_model / "tokens.txt").write_text("a 1\n", encoding="utf-8")

    values: dict[str, object] = {
        "quick/base_url": "http://127.0.0.1:18080/v1",
        "quick/model": "fixture-model",
        "quick/mode": "prompt",
        "tts/engine": "vieneu",
        "tts/python": sys.executable,
        "tts/model": str(vieneu_model),
        "tts/device": "cpu",
        "tts/hf_cache": str(vieneu_cache),
        "tts/profiles/vieneu/python": sys.executable,
        "tts/profiles/vieneu/model": str(vieneu_model),
        "tts/profiles/vieneu/device": "cpu",
        "tts/profiles/vieneu/hf_cache": str(vieneu_cache),
    }
    if not kokoro_installed_only:
        values["tts/profiles/kokoro/python"] = sys.executable
        values["tts/profiles/kokoro/model"] = str(kokoro_model)
        values["tts/profiles/kokoro/device"] = "cpu"

    def _installed(engine: str) -> dict[str, str]:
        if engine == "kokoro":
            return {
                "python": sys.executable,
                "model": str(kokoro_model),
                "device": "cpu",
                "hf_cache": "",
            }
        if engine == "vieneu":
            return {
                "python": sys.executable,
                "model": str(vieneu_model),
                "device": "cpu",
                "hf_cache": str(vieneu_cache),
            }
        return {"python": "", "model": "", "device": "cpu", "hf_cache": ""}

    return _FakeMachine(values), _installed


def _make_multilingual_fake_pipeline(
    calls: list[dict[str, Any]],
    *,
    raise_uncertain_on_analyze: bool = False,
) -> dict[str, Any]:
    uncertain_state = {"raised": False}

    def fake_analyze(
        project: Project,
        chat: Any,
        progress: Callable[[str], None],
        pause: Callable[[], bool],
        retry_uncertain: Any = False,
        *,
        version: str = TARGET,
        volume_id: int | None = None,
        chapter_id: int | None = None,
        restart: bool = False,
        repair_speakers: bool = False,
    ) -> None:
        del chat, pause, restart, repair_speakers
        calls.append(
            {
                "phase": "analyze",
                "version": version,
                "volume_id": volume_id,
                "chapter_id": chapter_id,
                "retry": bool(retry_uncertain),
            }
        )
        progress(f"Analyzing ({version})…")
        chapters = [
            c
            for c in included_chapters(project.chapters(), volume_id)
            if chapter_id is None or c.id == chapter_id
        ]
        if raise_uncertain_on_analyze and not uncertain_state["raised"] and not retry_uncertain:
            uncertain_state["raised"] = True
            with project.script_transaction():
                project.db.execute(
                    "INSERT OR REPLACE INTO work VALUES (?,?,?,?,?,?)",
                    (chapters[0].id, "analyze", "", 0, "", "uncertain"),
                )
            raise UncertainError("Uncertain AI request during analyze")
        with project.script_transaction():
            alice_pub = register_character(project, "Alice")
            bob_pub = register_character(project, "Bob")
            for ch in chapters:
                project.db.execute("DELETE FROM work WHERE chapter=? AND state='uncertain'", (ch.id,))
                mid = max(1, len(ch.text) // 2)
                project.apply_analysis(
                    ch.id,
                    0,
                    len(ch.text),
                    [
                        AnalysisSpan(0, mid, "Alice", ""),
                        AnalysisSpan(mid, len(ch.text), "Bob", ""),
                    ],
                    [],
                    {},
                )
                ch_spans = project.spans(ch.id)
                if len(ch_spans) >= 2:
                    project.db.execute(
                        "UPDATE spans SET segment_type='dialogue', speaker_id=?, emotion='neutral' WHERE id=?",
                        (alice_pub, ch_spans[0].id),
                    )
                    project.db.execute(
                        "UPDATE spans SET segment_type='dialogue', speaker_id=?, emotion='neutral' WHERE id=?",
                        (bob_pub, ch_spans[1].id),
                    )
                else:
                    for sp in ch_spans:
                        project.db.execute(
                            "UPDATE spans SET segment_type='dialogue', speaker_id=?, emotion='neutral' WHERE id=?",
                            (alice_pub, sp.id),
                        )
                project.db.execute(
                    "INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)",
                    (ch.id, "analyze", "", "done"),
                )

    def fake_translate(
        project: Project,
        chat: Any,
        progress: Callable[[str], None],
        pause: Callable[[], bool],
        retry_uncertain: Any = False,
        *,
        version: str = TARGET,
        volume_id: int | None = None,
        chapter_id: int | None = None,
        restart: bool = False,
    ) -> None:
        del chat, pause, retry_uncertain
        calls.append(
            {
                "phase": "translate",
                "version": version,
                "volume_id": volume_id,
                "chapter_id": chapter_id,
                "restart": restart,
            }
        )
        progress(f"Translating to {version}…")
        chapters = [
            c
            for c in included_chapters(project.chapters(), volume_id)
            if chapter_id is None or c.id == chapter_id
        ]
        with project.script_transaction():
            for ch in chapters:
                spans = project.spans(ch.id)
                project.save_generated(
                    ch.id,
                    version,
                    {s.id: f"[{version}] {s.text}" for s in spans},
                )
                project.db.execute(
                    "INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)",
                    (ch.id, "translate", version, "done"),
                )

    def fake_assign_voices(
        project: Project,
        tts: TtsConfig | None,
        progress: Callable[[str], None],
        pause: Callable[[], bool],
        *,
        chat: Any = None,
        voice_strategy: str = "ai",
        retry_uncertain: bool = False,
        version: str = TARGET,
        volume_id: int | None = None,
        chapter_id: int | None = None,
        voice_cache_path: Path | None = None,
    ) -> list[Voice]:
        del chat, pause, voice_strategy, retry_uncertain, chapter_id, voice_cache_path
        assert tts is not None
        calls.append(
            {
                "phase": "assign_voices",
                "version": version,
                "volume_id": volume_id,
                "engine": tts.engine,
            }
        )
        progress(f"Assigning voices ({version}/{tts.engine})…")
        identity = model_identity(tts)
        voice_id = f"{tts.engine}_{version}_voice"
        roles = list(voice_roles(project, volume_id).keys()) or ["narrator"]
        with project.script_transaction():
            for role in roles:
                project.set_voice(version, role, identity, voice_id, False)
        return [Voice(id=voice_id, label=f"{tts.engine} {version}", language=version)]

    def fake_synthesize(
        project: Project,
        tts: TtsConfig | None,
        progress: Callable[[str], None],
        pause: Callable[[], bool],
        *,
        version: str = TARGET,
        volume_id: int | None = None,
        chapter_id: int | None = None,
        restart: bool = False,
        on_chapter_done: Callable[[int], None] | None = None,
    ) -> list[int]:
        del pause, restart
        assert tts is not None
        calls.append(
            {
                "phase": "synthesize_audio",
                "version": version,
                "volume_id": volume_id,
                "chapter_id": chapter_id,
                "engine": tts.engine,
            }
        )
        progress(f"Synthesizing ({version}/{tts.engine})…")
        chapters = [
            c
            for c in included_chapters(project.chapters(), volume_id)
            if chapter_id is None or c.id == chapter_id
        ]
        done_ids: list[int] = []
        for ch in chapters:
            mp3_path = project.audio_path(ch.id, version)
            mp3_path.parent.mkdir(parents=True, exist_ok=True)
            mp3_path.write_bytes(f"ID3-{version}-{tts.engine}-CH{ch.id}".encode("ascii"))
            with project.script_transaction():
                project.db.execute(
                    "INSERT OR REPLACE INTO audio(chapter,version,fingerprint,current) VALUES (?,?,?,1)",
                    (ch.id, version, f"fp-{version}-{ch.id}"),
                )
                project.db.execute(
                    "INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)",
                    (ch.id, "audio", version, "done"),
                )
            done_ids.append(ch.id)
            if on_chapter_done is not None:
                on_chapter_done(ch.id)
        return done_ids

    def fake_merge(
        project: Project,
        progress: Callable[[str], None],
        pause: Callable[[], bool],
        *,
        version: str = TARGET,
        volume_id: int | None = None,
        restart: bool = False,
        export_txt: bool = True,
    ) -> Path:
        del pause, restart, export_txt
        calls.append(
            {
                "phase": "merge_export",
                "version": version,
                "volume_id": volume_id,
            }
        )
        progress(f"Merging ({version})…")
        chapters = included_chapters(project.chapters(), volume_id)
        name = "toan-bo.mp3" if volume_id is None else f"tap-{volume_id:04d}.mp3"
        merged = project.audio_path(chapters[0].id, version).with_name(name)
        merged.parent.mkdir(parents=True, exist_ok=True)
        merged.write_bytes(f"ID3-MERGED-{version}".encode("ascii"))
        st = merged.stat()
        scope = "all" if volume_id is None else str(volume_id)
        receipt = json.dumps(
            {
                "chapters": [[c.id, f"fp-{version}-{c.id}"] for c in chapters],
                "file": [st.st_size, st.st_mtime_ns],
            },
            separators=(",", ":"),
        )
        project.set_setting(f"audio_export:{version}:{scope}", receipt)
        return merged

    return {
        "analyze_fn": fake_analyze,
        "translate_fn": fake_translate,
        "assign_voices_fn": fake_assign_voices,
        "synthesize_fn": fake_synthesize,
        "merge_fn": fake_merge,
    }


# ---------------------------------------------------------------------------
# 1. Public projects.editions helpers & read-only legacy compatibility
# ---------------------------------------------------------------------------


def test_editions_public_helpers_and_legacy_fallback(tmp_path: Path) -> None:
    assert CANONICAL_EDITION_LANGUAGES == (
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
    assert is_original_language("en-US", "en") is True
    assert is_original_language("zh-Hans", "zh") is True
    assert is_original_language("en", "vi") is False
    assert is_original_language("other", "en") is False
    assert is_original_language("", "vi") is False

    proj_dir = tmp_path / "legacy-book"
    src = tmp_path / "legacy.txt"
    src.write_text("Legacy chapter text.", encoding="utf-8")
    with Project(proj_dir, create=True) as proj:
        proj.set_setting("source_language", "en-GB")
        v1 = proj.append_volume(src, [DraftChapter("Ch 1", "Legacy chapter text.")])

        # Legacy fallback reads project-level source_language without mutating DB
        assert source_language_for_volume(proj, v1) == "en"
        info = volume_source_info(proj, v1)
        assert info.language == "en"
        assert info.confirmed is True
        assert info.needs_confirmation is False

        # Legacy obsolete purpose / usage_mode settings do not interfere with edition helpers
        proj.set_setting("edition_purpose:vi", "commercial")
        proj.set_setting("edition_purpose:en", "corrupt_legacy_mode")
        proj.set_setting("usage_mode", "commercial")
        assert source_language_for_volume(proj, v1) == "en"
        assert volume_source_info(proj, v1).confirmed is True

        # Per-volume override does not affect other volumes
        src2 = tmp_path / "legacy-v2.txt"
        src2.write_text("Volume two distinct source text.", encoding="utf-8")
        v2 = proj.append_volume(src2, [DraftChapter("Ch 2", "Volume two.")])
        record_volume_source_language(proj, v2, "zh-CN", origin="manual")
        assert source_language_for_volume(proj, v1) == "en"
        assert source_language_for_volume(proj, v2) == "zh"


def test_import_preview_reads_only_bounded_package_metadata(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    library = tmp_path / "library"
    svc = WebService(library, machine=_FakeMachine(), max_upload_bytes=16 * 1024)
    server = create_server(library_dir=library, port=0, service=svc)
    _start_server(server)
    try:
        path = "/api/projects/import-preview"
        epub = _build_epub_bytes("Sakura", [("Chapter 1", "A new day.")], lang="ja-JP")
        headers = {"Content-Type": "application/octet-stream", "X-File-Name": "Sakura.epub"}
        assert _http_json(server, "POST", path, raw_body=epub, headers=headers)[0] == 403

        opened: list[str] = []
        original_open = zipfile.ZipFile.open

        def track_member(archive: zipfile.ZipFile, member: str | zipfile.ZipInfo, *args: Any, **kwargs: Any):
            opened.append(member.filename if isinstance(member, zipfile.ZipInfo) else member)
            return original_open(archive, member, *args, **kwargs)

        with monkeypatch.context() as scope:
            scope.setattr(zipfile.ZipFile, "open", track_member)
            status, preview = _http_json(server, "POST", path, raw_body=epub, headers=headers, auth=True)
        assert status == 200
        assert preview == {"source_language": "ja"}
        assert opened == ["META-INF/container.xml", "OEBPS/content.opf"]

        for language in (None, "ar-SA", "mul"):
            book = _build_epub_bytes("Other book", [("Chapter 1", "Another day.")], lang=language)
            assert _http_json(server, "POST", path, raw_body=book, headers=headers, auth=True) == (
                200, {"source_language": None}
            )
        pdf = _build_minimal_pdf_bytes("First page of the book.")
        assert _http_json(
            server, "POST", path, raw_body=pdf, headers={**headers, "X-File-Name": "book.pdf"}, auth=True
        ) == (200, {"source_language": None})
        with monkeypatch.context() as scope:
            scope.setattr(importers, "_MAX_META_BYTES", 64)
            assert _http_json(server, "POST", path, raw_body=epub, headers=headers, auth=True) == (
                200, {"source_language": None}
            )
        assert _http_json(server, "POST", path, raw_body=b"a" * (16 * 1024 + 1), headers=headers, auth=True)[0] == 413
        assert list(library.iterdir()) == []
        assert list(svc.upload_dir.iterdir()) == []
    finally:
        server.shutdown()
        server.server_close()


def test_project_create_language_defaults_overrides_and_invalid_headers(tmp_path: Path) -> None:
    library = tmp_path / "library"
    svc = WebService(library, machine=_FakeMachine())
    server = create_server(library_dir=library, port=0, service=svc)
    _start_server(server)
    try:
        epub = _build_epub_bytes("Sakura", [("Chapter 1", "A new day.")], lang="ja-JP")
        headers = {"Content-Type": "application/octet-stream", "X-File-Name": "Sakura.epub"}
        for update, error_code in (
            ({"X-Source-Language": "other"}, "invalid_source_language"),
            ({"X-Source-Language": ""}, "invalid_source_language"),
            ({"X-Audio-Language": "ar"}, "invalid_audio_language"),
            ({"X-Audio-Language": ""}, "invalid_audio_language"),
        ):
            status, error = _http_json(
                server, "POST", "/api/projects", raw_body=epub, headers={**headers, **update}, auth=True
            )
            assert status == 400
            assert error["code"] == error_code
        assert list(library.iterdir()) == []

        for update, source, audio, origin in (
            ({}, "ja", "ja", "epub_metadata"),
            ({"X-Source-Language": "en-GB"}, "en", "en", "manual"),
            ({"X-Audio-Language": "fr-FR"}, "ja", "fr", "epub_metadata"),
            ({"X-Source-Language": "en-GB", "X-Audio-Language": "vi"}, "en", "vi", "manual"),
        ):
            status, detail = _http_json(
                server, "POST", "/api/projects", raw_body=epub, headers={**headers, **update}, auth=True
            )
            assert status == 201
            assert detail["target_language"] == audio
            assert detail["edition"]["audio_languages"] == [audio]
            assert detail["edition"]["source_language"] == source
            assert detail["edition"]["source_confirmed"] is True
            assert detail["edition"]["mode"] == ("original" if source == audio else "translation")
            assert detail["volumes"][0]["source_origin"] == origin
            assert detail["job"]["active"] is False

        pdf = _build_minimal_pdf_bytes("First page of the book.")
        status, legacy = _http_json(
            server, "POST", "/api/projects/import", raw_body=pdf,
            headers={**headers, "X-File-Name": "book.pdf"}, auth=True,
        )
        assert status == 201
        assert legacy["edition"]["audio_languages"] == ["vi"]
        assert legacy["edition"]["source_language"] == ""
        assert legacy["edition"]["source_confirmation_required"] is True
        assert list(svc.upload_dir.iterdir()) == []
    finally:
        server.shutdown()
        server.server_close()


def test_audio_edition_catalog_recovers_legacy_versions_and_stays_run_local(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    library = tmp_path / "library"
    root = library / "legacy-book"
    source = tmp_path / "legacy.epub"
    source.write_bytes(_build_epub_bytes("Legacy", [("Chapter 1", "First chapter.")], lang="ja"))
    with Project(root, create=True) as project:
        volume_id = project.append_volume(source, [DraftChapter("Chapter 1", "First chapter.")])
        record_volume_source_language(project, volume_id, "ja", origin="epub_metadata")
        project.set_setting("target_language", "vi")
        chapter = project.chapters()[0]
        with project.script_transaction():
            project.apply_analysis(chapter.id, 0, len(chapter.text), [AnalysisSpan(0, len(chapter.text), "narrator", "")], [], {})
            span = project.spans(chapter.id)[0]
            project.set_translation(span.id, "fr", "Retouche française.")
            project.db.execute("INSERT INTO chapter_runs VALUES (?, 'analyze', 'ja', 'done')", (chapter.id,))
            project.db.execute("INSERT INTO audio VALUES (?, 'en', 'existing', 1)", (chapter.id,))
        audio_path = project.audio_path(chapter.id, "en")
        audio_path.parent.mkdir(parents=True, exist_ok=True)
        audio_path.write_bytes(b"ID3existing")

    queries: list[str] = []
    connect = sqlite3.connect

    def traced_connect(*args: Any, **kwargs: Any) -> sqlite3.Connection:
        db = connect(*args, **kwargs)
        db.set_trace_callback(queries.append)
        return db

    with monkeypatch.context() as scope:
        scope.setattr(sqlite3, "connect", traced_connect)
        svc = WebService(library, machine=_FakeMachine())
        server = create_server(library_dir=library, port=0, service=svc)
        _start_server(server)
        try:
            path = "/api/projects/legacy-book"
            status, legacy = _http_json(server, "GET", path)
            assert status == 200
            assert legacy["edition"]["language"] == "vi"
            assert legacy["edition"]["audio_languages"] == ["vi", "en", "fr"]
            assert any("SELECT DISTINCT language FROM translations" in query for query in queries)
            assert not any("INSERT INTO settings" in query for query in queries)

            status, selected = _http_json(
                server, "PATCH", f"{path}/edition",
                body={"language": "de", "expected_language": "vi", "expected_run_number": 1}, auth=True,
            )
            assert status == 200
            assert set(selected["edition"]["audio_languages"]) == {"vi", "en", "fr", "de"}
            assert not selected["job"]["active"]

            queries.clear()
            status, current = _http_json(server, "GET", path)
            assert status == 200
            assert current["edition"]["language"] == "de"
            assert current["edition"]["audio_languages"] == selected["edition"]["audio_languages"]
            assert not any(query.startswith(("SELECT DISTINCT language", "SELECT DISTINCT version")) for query in queries)

            status, reopened = _http_json(
                server, "PATCH", f"{path}/edition",
                body={"language": "fr", "expected_language": "de", "expected_run_number": 1}, auth=True,
            )
            assert status == 200
            assert reopened["edition"]["audio_languages"] == selected["edition"]["audio_languages"]
            status, reader = _http_json(server, "GET", f"{path}/chapters/{chapter.id}/reader")
            assert status == 200
            assert reader["cards"][0]["text"] == "Retouche française."
            assert reader["cards"][0]["edited"]

            with Project(root, create=False) as project:
                assert project.spans(chapter.id, "fr")[0].translation == "Retouche française."
                assert project.db.execute("SELECT current FROM audio WHERE chapter=? AND version='en'", (chapter.id,)).fetchone() == (1,)
                assert audio_path.read_bytes() == b"ID3existing"
                project_runs.new_run(project)

            pin = {"expected_language": "fr", "expected_run_number": 2}
            status, new_run = _http_json(
                server, "PATCH", f"{path}/edition", body={"language": "ko", **pin}, auth=True,
            )
            assert status == 200
            assert set(new_run["edition"]["audio_languages"]) == {"vi", "en", "fr", "de", "ko"}

            with Project(root, create=False) as project:
                project_runs.select_run(project, 1)
            status, original_run = _http_json(server, "GET", path)
            assert status == 200
            assert original_run["edition"]["language"] == "fr"
            assert original_run["edition"]["audio_languages"] == selected["edition"]["audio_languages"]

            added = _build_epub_bytes("Second Volume", [("Chapter 2", "Second chapter.")], lang="ko")
            status, appended = _http_json(
                server, "POST", f"{path}/volumes?expected_run_number=1&expected_language=fr",
                headers={"Content-Type": "application/octet-stream", "X-File-Name": "second.epub"},
                raw_body=added, auth=True,
            )
            assert status == 201
            assert appended["edition"]["language"] == "fr"
            assert appended["edition"]["audio_languages"] == selected["edition"]["audio_languages"]
            assert appended["volumes"][-1]["source_language"] == "ko"
        finally:
            server.shutdown()
            server.server_close()


# ---------------------------------------------------------------------------
# 2. Full integration smoke: English EPUB + VieNeu global + installed Kokoro
#    PATCH vi -> en (original, 0 translate) -> en -> zh (reuses analysis) -> rerun -> vi
# ---------------------------------------------------------------------------


def test_smoke_english_epub_kokoro_original_to_zh_translation_and_rerun(tmp_path: Path) -> None:
    calls: list[dict[str, Any]] = []
    fakes = _make_multilingual_fake_pipeline(calls)
    lib_dir = tmp_path / "lib"
    machine, installed_fn = _make_vieneu_plus_kokoro_machine(tmp_path, kokoro_installed_only=True)

    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=installed_fn,
        get_secret_fn=lambda _url: "",
        set_secret_fn=lambda _url, _val: None,
        which_fn=lambda _: "ffmpeg",
        chat_factory=lambda cfg, secret, on_usage: ChatClient(cfg, secret, on_usage=on_usage),
        **fakes,
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        epub = _build_epub_bytes(
            "Two Heroes",
            [("Chapter 1", '"Hello Bob," said Alice. "Ready to go?" Bob smiled.')],
            lang="en-US",
        )
        st_imp, detail_vi = _http_json(
            server,
            "POST",
            "/api/projects/import",
            raw_body=epub,
            headers={
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("Two Heroes.epub"),
                "X-Audio-Language": "vi",
            },
            auth=True,
        )
        assert st_imp == 201
        proj_id = detail_vi["id"]
        # Browse & import perform 0 paid AI calls
        assert calls == []
        assert detail_vi["target_language"] == "vi"
        assert detail_vi["edition"]["language"] == "vi"
        for removed_key in (
            "purpose",
            "purposes",
            "available_purposes",
            "rights",
            "rights_state",
            "rights_message",
            "commercial_ready",
            "commercial_eligible",
        ):
            assert removed_key not in detail_vi["edition"]
        assert "purpose" not in detail_vi["job"]
        assert detail_vi["edition"]["source_language"] == "en"
        assert detail_vi["edition"]["source_confirmed"] is True
        assert detail_vi["edition"]["mode"] == "translation"
        assert detail_vi["edition"]["available_languages"] == [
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
        ]
        assert detail_vi["edition"]["tts_engine"] == "vieneu"
        assert detail_vi["readiness"]["tts_engine"] == "vieneu"
        rev_vi = detail_vi["scope_revision"]

        # Grant consent for endpoint
        st_c, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/consent",
            body={
                "endpoint": "http://127.0.0.1:18080/v1",
                "expected_run_number": 1,
                "expected_language": "vi",
            },
            auth=True,
        )
        assert st_c == 200

        # PATCH vi -> en: selects local installed Kokoro without mutating global tts/engine
        st_en, detail_en = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "en",
                "expected_run_number": 1,
                "expected_language": "vi",
            },
            auth=True,
        )
        assert st_en == 200
        assert calls == []
        assert machine.value("tts/engine") == "vieneu"  # global setting untouched!
        assert detail_en["target_language"] == "en"
        assert detail_en["edition"]["language"] == "en"
        assert detail_en["edition"]["mode"] == "original"
        assert detail_en["edition"]["tts_engine"] == "kokoro"
        assert detail_en["readiness"]["tts_engine"] == "kokoro"
        assert any(
            c["key"] == "tts" and c["state"] == "configured"
            for c in detail_en["readiness"]["components"]
        )
        assert detail_en["scope_revision"] != rev_vi
        # Phase 2 (translate) is skipped with 0 charge in original mode
        phase_translate_en = detail_en["phases"][1]
        assert phase_translate_en["id"] == "translate"
        assert phase_translate_en["state"] == "done"
        assert phase_translate_en["skipped"] is True
        assert phase_translate_en["done_units"] == 0
        assert phase_translate_en["total_units"] == 0
        assert phase_translate_en["can_run"] is False
        assert phase_translate_en["may_incur_ai_cost"] is False

        # Re-browsing detail makes 0 AI calls
        st_get, browsed_en = _http_json(server, "GET", f"/api/projects/{proj_id}")
        assert st_get == 200
        assert browsed_en["edition"]["language"] == "en"
        assert calls == []

        # Run original English edition -> skips translate, passes version="en" and Kokoro TTS
        st_run_en, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={
                "mode": "continue",
                "expected_run_number": 1,
                "expected_language": "en",
                "expected_scope_revision": detail_en["scope_revision"],
            },
            auth=True,
        )
        assert st_run_en == 202
        _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")

        en_phases_run = [c["phase"] for c in calls]
        assert en_phases_run == ["analyze", "assign_voices", "synthesize_audio", "merge_export"]
        assert all(c["version"] == "en" for c in calls)
        assert [c["engine"] for c in calls if "engine" in c] == ["kokoro", "kokoro"]
        built_en = svc.get_project_detail(proj_id)
        assert built_en["chapters"][0]["audio_ready"]
        assert built_en["merged_audio"]["available"]

        # Verify frozen intent persisted in studio_job includes edition/source/engine and no purpose
        with Project(lib_dir / proj_id, create=False) as check_proj:
            raw_job = check_proj.get_studio_job()
            assert raw_job is not None
            intent = raw_job.get("intent", {})
            assert isinstance(intent, dict)
            assert intent["target_language"] == "en"
            assert intent["version"] == "en"
            assert "purpose" not in intent
            assert intent["source_language"] == "en"
            assert intent["edition_mode"] == "original"
            assert intent["tts_engine"] == "kokoro"

        # Single-phase rerun of translate on original en edition is rejected with 0 paid calls
        calls_before_orig_rerun = len(calls)
        st_orig_rerun, err_orig_rerun = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={
                "mode": "single",
                "phase": "translate",
                "rerun": True,
                "expected_run_number": 1,
                "expected_language": "en",
            },
            auth=True,
        )
        assert st_orig_rerun == 409
        assert err_orig_rerun["code"] == "original_language_no_translation"
        assert len(calls) == calls_before_orig_rerun

        # PATCH en -> zh: paid analysis is REUSED, switches to translation mode on Kokoro
        st_zh, detail_zh = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "zh",
                "expected_run_number": 1,
                "expected_language": "en",
            },
            auth=True,
        )
        assert st_zh == 200
        assert detail_zh["edition"]["language"] == "zh"
        assert detail_zh["edition"]["mode"] == "translation"
        assert detail_zh["edition"]["tts_engine"] == "kokoro"
        assert detail_zh["phases"][0]["state"] == "done"  # Paid analysis reused!
        assert detail_zh["phases"][1]["state"] == "pending"
        assert detail_zh["phases"][1]["skipped"] is False

        calls.clear()
        st_run_zh, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={
                "mode": "continue",
                "expected_run_number": 1,
                "expected_language": "zh",
            },
            auth=True,
        )
        assert st_run_zh == 202
        _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")

        # Analyze was NOT re-run; translate/assign_voices/synthesize_audio/merge_export ran for zh!
        assert [c["phase"] for c in calls] == [
            "translate",
            "assign_voices",
            "synthesize_audio",
            "merge_export",
        ]
        assert all(c["version"] == "zh" for c in calls)
        assert [c["engine"] for c in calls if "engine" in c] == ["kokoro", "kokoro"]

        # Correction/rerun of translate on zh passes version="zh" and restart=True
        calls.clear()
        st_rerun_zh, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={
                "mode": "single",
                "phase": "translate",
                "rerun": True,
                "expected_run_number": 1,
                "expected_language": "zh",
            },
            auth=True,
        )
        assert st_rerun_zh == 202
        _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")
        assert calls == [
            {
                "phase": "translate",
                "version": "zh",
                "volume_id": None,
                "chapter_id": None,
                "restart": True,
            }
        ]

        # Switch back to vi -> VieNeu runtime preserved, en & zh artifacts intact on disk/DB
        st_back_vi, detail_back_vi = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "vi",
                "expected_run_number": 1,
                "expected_language": "zh",
            },
            auth=True,
        )
        assert st_back_vi == 200
        assert detail_back_vi["edition"]["tts_engine"] == "vieneu"
        assert detail_back_vi["phases"][0]["state"] == "done"
        assert detail_back_vi["phases"][1]["state"] == "pending"
        with Project(lib_dir / proj_id, create=False) as check_proj:
            ch1 = check_proj.chapters()[0]
            assert check_proj.audio_path(ch1.id, "en").is_file()
            assert check_proj.audio_path(ch1.id, "zh").is_file()
            zh_tr = check_proj.spans(ch1.id, "zh")[0].translation or ""
            assert zh_tr.startswith("[zh]")

        calls.clear()
        status, reopened_en = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={"language": "en", "expected_language": "vi", "expected_run_number": 1},
            auth=True,
        )
        assert status == 200
        assert reopened_en["edition"]["audio_languages"] == ["vi", "en", "zh"]
        assert reopened_en["chapters"][0]["audio_ready"]
        assert reopened_en["merged_audio"]["stream_url"] == built_en["merged_audio"]["stream_url"]
        assert calls == []
    finally:
        server.shutdown()
        server.server_close()


# ---------------------------------------------------------------------------
# 3. Unknown PDF on volume 1 + manual override + mixed-volume foreign-only translate
# ---------------------------------------------------------------------------


def test_unknown_pdf_prompts_before_costly_work_and_mixed_volume_translate(tmp_path: Path) -> None:
    calls: list[dict[str, Any]] = []
    fakes = _make_multilingual_fake_pipeline(calls)
    lib_dir = tmp_path / "lib"
    machine, installed_fn = _make_vieneu_plus_kokoro_machine(tmp_path, kokoro_installed_only=False)

    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=installed_fn,
        get_secret_fn=lambda _url: "",
        set_secret_fn=lambda _url, _val: None,
        which_fn=lambda _: "ffmpeg",
        chat_factory=lambda cfg, secret, on_usage: ChatClient(cfg, secret, on_usage=on_usage),
        **fakes,
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        pdf_bytes = _build_minimal_pdf_bytes("Chapter 1: Unknown language PDF opening text.")
        st_imp, detail_pdf = _http_json(
            server,
            "POST",
            "/api/projects/import",
            raw_body=pdf_bytes,
            headers={
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("Mystery.pdf"),
            },
            auth=True,
        )
        assert st_imp == 201
        proj_id = detail_pdf["id"]
        assert detail_pdf["target_language"] == "vi"
        assert detail_pdf["edition"]["source_language"] == ""
        assert detail_pdf["edition"]["source_confirmed"] is False
        assert detail_pdf["edition"]["source_confirmation_required"] is True
        assert detail_pdf["edition"]["unconfirmed_volume_ids"] == [1]
        assert any(b["code"] == "source_language_required" for b in detail_pdf["phases"][0]["blockers"])

        # Attempting to run before confirming source language is rejected with 0 AI calls
        st_blk, err_blk = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={"mode": "continue", "expected_run_number": 1, "expected_language": "vi"},
            auth=True,
        )
        assert st_blk == 409
        assert err_blk["code"] == "source_language_required"
        assert calls == []

        # PATCH /edition without volume_id on single-volume PDF confirms volume 1 & switches to en
        st_fix, detail_en = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "en",
                "source_language": "en",
                "expected_run_number": 1,
                "expected_language": "vi",
            },
            auth=True,
        )
        assert st_fix == 200
        assert detail_en["edition"]["source_language"] == "en"
        assert detail_en["edition"]["source_confirmed"] is True
        assert detail_en["edition"]["mode"] == "original"
        assert detail_en["volumes"][0]["source_language"] == "en"
        assert detail_en["volumes"][0]["source_confirmed"] is True

        # Append volume 2 as Chinese EPUB -> mixed-volume project (vol 1 = en, vol 2 = zh)
        zh_epub = _build_epub_bytes("Second Vol", [("Ch 2", "Second volume Chinese text.")], lang="zh-CN")
        st_v2, detail_v2 = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/volumes?expected_run_number=1&expected_language=en",
            raw_body=zh_epub,
            headers={
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("Second.epub"),
            },
            auth=True,
        )
        assert st_v2 == 201
        # Whole-book scope (volume_id=all) exposes mixed source languages across vol 1 (en) & vol 2 (zh)
        st_all, detail_all = _http_json(server, "GET", f"/api/projects/{proj_id}?volume_id=all")
        assert st_all == 200
        assert detail_all["edition"]["mixed_source_languages"] is True
        assert detail_all["edition"]["mode"] == "translation"
        vol_modes = {v["id"]: (v["source_language"], v["mode"]) for v in detail_all["volumes"]}
        assert vol_modes == {1: ("en", "original"), 2: ("zh", "translation")}
        assert detail_v2["edition"]["source_language"] == "zh"

        # Multi-volume PATCH source_language without volume_id is rejected; with volume_id succeeds
        st_no_vid, err_no_vid = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "en",
                "source_language": "ja",
                "expected_run_number": 1,
                "expected_language": "en",
            },
            auth=True,
        )
        assert st_no_vid == 400
        assert err_no_vid["code"] == "invalid_volume"

        st_v2_override, detail_override = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "en",
                "source_language": "ja",
                "volume_id": 2,
                "expected_run_number": 1,
                "expected_language": "en",
            },
            auth=True,
        )
        assert st_v2_override == 200
        assert {v["id"]: v["source_language"] for v in detail_override["volumes"]} == {1: "en", 2: "ja"}

        # Consent and run full-book (all volumes) on en edition -> translates ONLY foreign volume 2!
        st_c, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/consent",
            body={
                "endpoint": "http://127.0.0.1:18080/v1",
                "expected_run_number": 1,
                "expected_language": "en",
            },
            auth=True,
        )
        assert st_c == 200
        st_run, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={
                "mode": "continue",
                "volume_id": "all",
                "expected_run_number": 1,
                "expected_language": "en",
            },
            auth=True,
        )
        assert st_run == 202
        _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")

        translate_calls = [c for c in calls if c["phase"] == "translate"]
        assert len(translate_calls) == 1
        assert translate_calls[0]["volume_id"] == 2
        assert translate_calls[0]["version"] == "en"
    finally:
        server.shutdown()
        server.server_close()


# ---------------------------------------------------------------------------
# 4. Stale scope guards (language, run, retry_token) & legacy purpose ignored
# ---------------------------------------------------------------------------


def test_stale_edition_guards_retry_token_and_legacy_purpose_ignored(tmp_path: Path) -> None:
    calls: list[dict[str, Any]] = []
    fakes = _make_multilingual_fake_pipeline(calls, raise_uncertain_on_analyze=True)
    lib_dir = tmp_path / "lib"
    machine, installed_fn = _make_vieneu_plus_kokoro_machine(tmp_path, kokoro_installed_only=False)

    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=installed_fn,
        get_secret_fn=lambda _url: "",
        set_secret_fn=lambda _url, _val: None,
        which_fn=lambda _: "ffmpeg",
        chat_factory=lambda cfg, secret, on_usage: ChatClient(cfg, secret, on_usage=on_usage),
        **fakes,
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        epub = _build_epub_bytes("Policy Book", [("Ch 1", "Hello from Alice and Bob.")], lang="en")
        st_imp, detail = _http_json(
            server,
            "POST",
            "/api/projects/import",
            raw_body=epub,
            headers={
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("Policy.epub"),
                "X-Audio-Language": "vi",
            },
            auth=True,
        )
        assert st_imp == 201
        proj_id = detail["id"]

        # Stale expected_language rejected on PATCH /edition, POST /consent, POST /run, POST /volumes
        st_bad_patch, err_bad_patch = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={"language": "zh", "expected_run_number": 1, "expected_language": "en"},
            auth=True,
        )
        assert st_bad_patch == 409
        assert err_bad_patch["code"] == "stale_edition"

        st_bad_consent, err_bad_consent = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/consent",
            body={
                "endpoint": "http://127.0.0.1:18080/v1",
                "expected_run_number": 1,
                "expected_language": "en",
            },
            auth=True,
        )
        assert st_bad_consent == 409
        assert err_bad_consent["code"] == "stale_edition"

        st_bad_run, err_bad_run = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={"mode": "continue", "expected_run_number": 1, "expected_language": "en"},
            auth=True,
        )
        assert st_bad_run == 409
        assert err_bad_run["code"] == "stale_edition"

        st_bad_vol, err_bad_vol = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/volumes?expected_run_number=1&expected_language=en",
            raw_body=epub,
            headers={
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("Extra.epub"),
            },
            auth=True,
        )
        assert st_bad_vol == 409
        assert err_bad_vol["code"] == "stale_edition"

        # Running before consent returns 409 consent_required with no purpose key in details
        st_need_c, err_need_c = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={
                "mode": "single",
                "phase": "analyze",
                "expected_run_number": 1,
                "expected_language": "vi",
                "expected_purpose": "commercial",
            },
            auth=True,
        )
        assert st_need_c == 409
        assert err_need_c["code"] == "consent_required"
        assert "purpose" not in err_need_c.get("details", {})

        # Grant consent on vi (older clients sending obsolete purpose/expected_purpose are ignored),
        # then trigger uncertain analyze and get retry_token bound to vi
        st_c, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/consent",
            body={
                "endpoint": "http://127.0.0.1:18080/v1",
                "expected_run_number": 1,
                "expected_language": "vi",
                "expected_purpose": "commercial",
                "purpose": "bogus_legacy",
            },
            auth=True,
        )
        assert st_c == 200
        st_r1, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={"mode": "single", "phase": "analyze", "expected_run_number": 1, "expected_language": "vi"},
            auth=True,
        )
        assert st_r1 == 202
        _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "uncertain")

        st_u, err_u = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={"mode": "single", "phase": "analyze", "expected_run_number": 1, "expected_language": "vi"},
            auth=True,
        )
        assert st_u == 409
        assert err_u["code"] == "uncertain_confirmation_required"
        vi_retry_token = err_u["details"]["retry_token"]
        assert vi_retry_token

        # Switch to zh while older client sends obsolete purpose/expected_purpose -> ignored (no-op),
        # never persisted, never enables sale mode, and still invalidates vi retry token!
        st_zh_legacy, detail_zh_legacy = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "zh",
                "purpose": "commercial",
                "expected_purpose": "bogus_legacy_value",
                "expected_run_number": 1,
                "expected_language": "vi",
            },
            auth=True,
        )
        assert st_zh_legacy == 200
        assert detail_zh_legacy["edition"]["language"] == "zh"
        for removed_key in (
            "purpose",
            "purposes",
            "available_purposes",
            "rights",
            "rights_state",
            "rights_message",
            "commercial_ready",
            "commercial_eligible",
        ):
            assert removed_key not in detail_zh_legacy["edition"]
        with Project(lib_dir / proj_id, create=False) as check_proj:
            assert check_proj.setting("edition_purpose:zh") == ""
            assert check_proj.setting("edition_purpose:vi") == ""
            # Also seed legacy commercial flags in SQLite to verify existing projects stay normal!
            check_proj.set_setting("edition_purpose:zh", "commercial")
            check_proj.set_setting("usage_mode", "commercial")

        st_zh_after_seed, detail_zh_seeded = _http_json(server, "GET", f"/api/projects/{proj_id}")
        assert st_zh_after_seed == 200
        assert detail_zh_seeded["edition"]["tts_engine"] == "kokoro"
        phase_by_id = {p["id"]: p for p in detail_zh_seeded["phases"]}
        for phase_id in ("analyze", "translate", "assign_voices", "synthesize_audio", "merge_export"):
            assert not any("purpose" in b for b in phase_by_id[phase_id]["blockers"])

        # Old vi retry_token is rejected on zh edition
        st_old_tok, err_old_tok = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={
                "mode": "single",
                "phase": "analyze",
                "retry_token": vi_retry_token,
                "expected_run_number": 1,
                "expected_language": "zh",
            },
            auth=True,
        )
        assert st_old_tok == 409
        assert err_old_tok["code"] == "invalid_retry_token"

        # Request a fresh retry_token for zh and confirm (older clients sending obsolete expected_purpose are ignored)
        st_u_zh, err_u_zh = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={
                "mode": "single",
                "phase": "analyze",
                "expected_run_number": 1,
                "expected_language": "zh",
                "expected_purpose": "commercial",
            },
            auth=True,
        )
        assert st_u_zh == 409
        assert err_u_zh["code"] == "uncertain_confirmation_required"
        zh_retry_token = err_u_zh["details"]["retry_token"]
        assert zh_retry_token
        st_r_an, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={
                "mode": "single",
                "phase": "analyze",
                "retry_token": zh_retry_token,
                "expected_run_number": 1,
                "expected_language": "zh",
                "expected_purpose": "personal",
            },
            auth=True,
        )
        assert st_r_an == 202
        _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")

        st_r_tr, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={
                "mode": "single",
                "phase": "translate",
                "expected_run_number": 1,
                "expected_language": "zh",
                "purpose": "corrupt_mode",
            },
            auth=True,
        )
        assert st_r_tr == 202
        _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")

        # Even with legacy edition_purpose:zh="commercial" & usage_mode="commercial" in SQLite,
        # assign_voices on Kokoro runs normally without any commercial rights blocker!
        st_r_vo, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={
                "mode": "single",
                "phase": "assign_voices",
                "voice_strategy": "local",
                "expected_run_number": 1,
                "expected_language": "zh",
                "expected_purpose": "personal",
            },
            auth=True,
        )
        assert st_r_vo == 202
        _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")
    finally:
        server.shutdown()
        server.server_close()


# ---------------------------------------------------------------------------
# 5. Compatibility with legacy injected phase callables (without `version` kwarg)
# ---------------------------------------------------------------------------


def test_injected_phase_callables_without_version_kwarg_still_work(tmp_path: Path) -> None:
    invoked: list[str] = []

    def legacy_analyze(
        project: Project,
        chat: Any,
        progress: Callable[[str], None],
        pause: Callable[[], bool],
        retry_uncertain: Any = False,
        *,
        volume_id: int | None = None,
        chapter_id: int | None = None,
        restart: bool = False,
        repair_speakers: bool = False,
    ) -> None:
        del chat, progress, pause, retry_uncertain, volume_id, chapter_id, restart, repair_speakers
        invoked.append("legacy_analyze")
        with project.script_transaction():
            for ch in project.chapters():
                project.apply_analysis(
                    ch.id,
                    0,
                    len(ch.text),
                    [AnalysisSpan(0, len(ch.text), "narrator", "")],
                    [],
                    {},
                )
                project.db.execute(
                    "UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR' WHERE chapter=?",
                    (ch.id,),
                )
                project.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,'analyze','','done')", (ch.id,))

    lib_dir = tmp_path / "lib"
    machine, installed_fn = _make_vieneu_plus_kokoro_machine(tmp_path, kokoro_installed_only=False)
    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=installed_fn,
        get_secret_fn=lambda _url: "",
        set_secret_fn=lambda _url, _val: None,
        which_fn=lambda _: "ffmpeg",
        chat_factory=lambda cfg, secret, on_usage: ChatClient(cfg, secret, on_usage=on_usage),
        analyze_fn=legacy_analyze,
    )
    epub_path = tmp_path / "book.epub"
    epub_path.write_bytes(_build_epub_bytes("Legacy Callable", [("Ch 1", "Hello world.")], lang="en"))
    detail = svc.create_project_from_upload("book.epub", epub_path, audio_language="vi")
    proj_id = detail["id"]
    svc.grant_consent(proj_id, "http://127.0.0.1:18080/v1", expected_run_number=1, expected_language="vi")
    status_code, _ = svc.start_run(
        proj_id,
        mode="single",
        phase="analyze",
        expected_run_number=1,
        expected_language="vi",
    )
    assert status_code == 202
    _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")
    assert invoked == ["legacy_analyze"]


# ---------------------------------------------------------------------------
# 6. Original-language materialization (single synth, switch, mixed-volume)
# ---------------------------------------------------------------------------


def test_original_materialization_for_single_synth_edition_switch_and_mixed_scope(
    tmp_path: Path,
) -> None:
    """Original EN chapters materialize translations before single synth, on switch, and in mixed scopes (0 AI)."""
    calls: list[dict[str, Any]] = []
    fakes = _make_multilingual_fake_pipeline(calls)
    base_synth = fakes["synthesize_fn"]

    def validating_synth(
        project: Project,
        tts: TtsConfig | None,
        progress: Callable[[str], None],
        pause: Callable[[], bool],
        *,
        version: str = TARGET,
        volume_id: int | None = None,
        chapter_id: int | None = None,
        restart: bool = False,
        on_chapter_done: Callable[[int], None] | None = None,
    ) -> list[int]:
        scoped = included_chapters(project.chapters(), volume_id)
        targets = [c for c in scoped if c.id == chapter_id] if chapter_id is not None else scoped
        for ch in targets:
            # Exercises the exact core production guard that previously failed when original rows were missing
            validate_chapter(project, ch.id, version)
        return base_synth(
            project,
            tts,
            progress,
            pause,
            version=version,
            volume_id=volume_id,
            chapter_id=chapter_id,
            restart=restart,
            on_chapter_done=on_chapter_done,
        )

    fakes["synthesize_fn"] = validating_synth
    lib_dir = tmp_path / "lib"
    machine, installed_fn = _make_vieneu_plus_kokoro_machine(tmp_path, kokoro_installed_only=False)
    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=installed_fn,
        get_secret_fn=lambda _url: "",
        set_secret_fn=lambda _url, _val: None,
        which_fn=lambda _: "ffmpeg",
        chat_factory=lambda cfg, secret, on_usage: ChatClient(cfg, secret, on_usage=on_usage),
        **fakes,
    )

    # A) Analyze under vi, then switch to original en via PATCH /edition -> materializes en rows immediately (0 AI)
    en_epub = tmp_path / "en_v1.epub"
    en_epub.write_bytes(
        _build_epub_bytes("Orig Book", [("Chapter 1", "Alice greeted Bob in English.")], lang="en")
    )
    detail_vi = svc.create_project_from_upload("en_v1.epub", en_epub, audio_language="vi")
    proj_id = detail_vi["id"]
    svc.grant_consent(proj_id, "http://127.0.0.1:18080/v1", expected_run_number=1, expected_language="vi")
    st_an, _ = svc.start_run(
        proj_id,
        mode="single",
        phase="analyze",
        expected_run_number=1,
        expected_language="vi",
    )
    assert st_an == 202
    _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")

    # No en rows yet while on vi
    with Project(lib_dir / proj_id, create=False) as proj:
        ch1_id = proj.chapters()[0].id
        assert all(s.translation is None for s in proj.spans(ch1_id, "en"))

    calls.clear()
    svc.update_project_edition(
        proj_id,
        language="en",
        expected_run_number=1,
        expected_language="vi",
    )
    assert calls == []
    with Project(lib_dir / proj_id, create=False) as proj:
        validate_chapter(proj, ch1_id, "en")
        assert all(s.translation == s.text for s in proj.spans(ch1_id, "en"))

    # B) Even if en translation rows are cleared manually, single-phase synthesize_audio re-materializes before core synth
    with Project(lib_dir / proj_id, create=False) as proj:
        with proj.script_transaction():
            proj.db.execute("DELETE FROM translations WHERE language='en'")
    st_vo, _ = svc.start_run(
        proj_id,
        mode="single",
        phase="assign_voices",
        voice_strategy="local",
        expected_run_number=1,
        expected_language="en",
    )
    assert st_vo == 202
    _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")

    calls.clear()
    st_syn, _ = svc.start_run(
        proj_id,
        mode="single",
        phase="synthesize_audio",
        expected_run_number=1,
        expected_language="en",
    )
    assert st_syn == 202
    _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")
    assert [c["phase"] for c in calls] == ["synthesize_audio"]
    with Project(lib_dir / proj_id, create=False) as proj:
        validate_chapter(proj, ch1_id, "en")

    # C) Mixed-volume scope (vol 1 = en original, vol 2 = zh foreign) on target=en:
    #    translates ONLY vol 2 (0 translate calls for vol 1), materializes vol 1, and passes validate_chapter for both!
    zh_epub = tmp_path / "zh_v2.epub"
    zh_epub.write_bytes(
        _build_epub_bytes("Vol 2", [("Chapter 2", "第二卷中文内容。")], lang="zh-CN")
    )
    svc.append_volume_from_upload(
        proj_id,
        "zh_v2.epub",
        zh_epub,
        expected_run_number=1,
        expected_language="en",
    )
    with Project(lib_dir / proj_id, create=False) as proj:
        with proj.script_transaction():
            proj.db.execute("DELETE FROM translations WHERE language='en'")
            proj.db.execute("DELETE FROM audio WHERE version='en'")
    calls.clear()
    st_mix, _ = svc.start_run(
        proj_id,
        mode="continue",
        volume_id=None,
        expected_run_number=1,
        expected_language="en",
    )
    assert st_mix == 202
    _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")
    translate_calls = [c for c in calls if c["phase"] == "translate"]
    assert len(translate_calls) == 1
    assert translate_calls[0]["volume_id"] == 2
    with Project(lib_dir / proj_id, create=False) as proj:
        for ch in proj.chapters():
            validate_chapter(proj, ch.id, "en")


# ---------------------------------------------------------------------------
# 7. eSpeak NG engine integration in editions & edition TTS resolution
# ---------------------------------------------------------------------------


def test_espeak_engine_edition_support_and_resolution(tmp_path: Path) -> None:
    assert engine_supports_language("espeak", "en") is True
    assert engine_supports_language("espeak", "en-US") is True
    assert engine_supports_language("espeak", "zh") is True
    assert engine_supports_language("espeak", "vi") is False
    assert "espeak" in preferred_engines_for_language("en")
    assert "espeak" in preferred_engines_for_language("zh")
    assert "espeak" not in preferred_engines_for_language("vi")

    vieneu_model = tmp_path / "vieneu-model"
    vieneu_model.mkdir()
    vieneu_cache = tmp_path / "vieneu-cache"
    vieneu_cache.mkdir()
    espeak_model = tmp_path / "eSpeakNG"
    espeak_model.mkdir()
    (espeak_model / "phondata").write_bytes(b"espeak-data")

    # Global VieNeu + locally installed eSpeak (no Kokoro) -> EN/ZH resolves espeak without changing global VieNeu
    machine = _FakeMachine(
        {
            "quick/base_url": "http://127.0.0.1:18080/v1",
            "quick/model": "fixture-model",
            "tts/engine": "vieneu",
            "tts/python": sys.executable,
            "tts/model": str(vieneu_model),
            "tts/device": "cpu",
            "tts/hf_cache": str(vieneu_cache),
            "tts/profiles/vieneu/python": sys.executable,
            "tts/profiles/vieneu/model": str(vieneu_model),
            "tts/profiles/vieneu/device": "cpu",
            "tts/profiles/vieneu/hf_cache": str(vieneu_cache),
        }
    )

    def _installed_espeak_and_vieneu(eng: str) -> dict[str, str]:
        if eng == "espeak":
            return {"python": sys.executable, "model": str(espeak_model), "device": "cpu", "hf_cache": ""}
        if eng == "vieneu":
            return {
                "python": sys.executable,
                "model": str(vieneu_model),
                "device": "cpu",
                "hf_cache": str(vieneu_cache),
            }
        return {"python": "", "model": "", "device": "cpu", "hf_cache": ""}

    lib_dir = tmp_path / "lib"
    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=_installed_espeak_and_vieneu,
        which_fn=lambda _: "ffmpeg",
    )
    eng_vi, _, _ = svc.resolve_edition_tts("vi")
    eng_en, _, _ = svc.resolve_edition_tts("en")
    eng_zh, _, _ = svc.resolve_edition_tts("zh")
    assert eng_vi == "vieneu"
    assert eng_en == "espeak"
    assert eng_zh == "espeak"
    assert machine.value("tts/engine") == "vieneu"

    # Per-edition override accepts 'espeak' for en/zh and rejects it for vi
    proj_dir = lib_dir / "espeak-override"
    with Project(proj_dir, create=True) as proj:
        proj.set_setting("edition_tts_engine:en", "espeak")
        proj.set_setting("edition_tts_engine:vi", "espeak")
        assert edition_tts_engine_override(proj, "en") == "espeak"
        assert edition_tts_engine_override(proj, "vi") == ""

    # Global eSpeak + installed VieNeu -> VI resolves vieneu, EN/ZH stays espeak
    machine.setValue("tts/engine", "espeak")
    machine.setValue("tts/python", sys.executable)
    machine.setValue("tts/model", str(espeak_model))
    machine.setValue("tts/profiles/espeak/python", sys.executable)
    machine.setValue("tts/profiles/espeak/model", str(espeak_model))
    machine.setValue("tts/profiles/espeak/device", "cpu")
    assert svc.resolve_edition_tts("en")[0] == "espeak"
    assert svc.resolve_edition_tts("zh")[0] == "espeak"
    assert svc.resolve_edition_tts("vi")[0] == "vieneu"

    # Settings guidance and validation messages cover both added offline engines.
    settings_guide = svc.get_settings()["tts"]["guidance"]
    assert "eSpeak NG" in settings_guide["espeak"]
    assert "Supertonic 3" in settings_guide["supertonic"]
    vi_guide = tts_engine_guidance(locale="vi")
    en_guide = tts_engine_guidance(locale="en")
    assert "eSpeak NG" in vi_guide["espeak"]
    assert "eSpeak NG" in en_guide["espeak"]
    assert "Supertonic 3" in vi_guide["supertonic"]
    assert "Supertonic 3" in en_guide["supertonic"]
    assert t(
        "Bộ đọc TTS chỉ chấp nhận 'vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic'.",
        locale="en",
    ) == "TTS engine must be 'vieneu', 'omnivoice', 'kokoro', 'espeak', or 'supertonic'."
    assert t(
        "Bộ đọc TTS không hợp lệ (chỉ chấp nhận 'vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic').",
        locale="en",
    ) == "Invalid TTS engine (must be 'vieneu', 'omnivoice', 'kokoro', 'espeak', or 'supertonic')."


def test_normalize_source_language_full_validation_and_other_rejection(tmp_path: Path) -> None:
    """Full BCP-47 input must validate before matching prefix; manual Other must supply concrete code."""
    assert normalize_source_language("en-US") == "en"
    assert normalize_source_language("zh_Hans") == "zh"
    assert normalize_source_language("fr-FR") == "fr"
    assert normalize_source_language("ko") == "ko"

    for bad in ("en-###", "zh_bad!", "vi-??", "en--us", "other", "other-fr", "und", "unknown", "original"):
        with pytest.raises(ValueError):
            normalize_source_language(bad)

    assert is_original_language("en-###", "en") is False

    # Legacy DB storing literal 'other' stays read-only functional without crashing
    proj_dir = tmp_path / "legacy-other"
    src = tmp_path / "legacy.txt"
    src.write_text("Legacy text.", encoding="utf-8")
    with Project(proj_dir, create=True) as proj:
        v1 = proj.append_volume(src, [DraftChapter("Ch 1", "Legacy text.")])
        proj.set_setting("source_language", "other")
        info = volume_source_info(proj, v1)
        assert info.language == "other"
        assert info.needs_confirmation is False
        assert is_original_language(info.language, "en") is False

    # HTTP PATCH /edition rejects malformed prefix and bare 'other' with 400 invalid_source_language
    lib_dir = tmp_path / "lib"
    machine, installed_fn = _make_vieneu_plus_kokoro_machine(tmp_path, kokoro_installed_only=False)
    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=installed_fn,
        which_fn=lambda _: "ffmpeg",
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        pdf_bytes = _build_minimal_pdf_bytes("Chapter 1: PDF text.")
        st_imp, detail_pdf = _http_json(
            server,
            "POST",
            "/api/projects/import",
            raw_body=pdf_bytes,
            headers={
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("OtherCheck.pdf"),
            },
            auth=True,
        )
        assert st_imp == 201
        proj_id = detail_pdf["id"]

        for bad_src in ("en-###", "other"):
            st_bad, err_bad = _http_json(
                server,
                "PATCH",
                f"/api/projects/{proj_id}/edition",
                body={
                    "language": "vi",
                    "source_language": bad_src,
                    "expected_run_number": 1,
                    "expected_language": "vi",
                },
                auth=True,
            )
            assert st_bad == 400
            assert err_bad["code"] == "invalid_source_language"

        # Supplying concrete valid code (e.g. 'fr' from manual Other input) succeeds
        st_ok, detail_ok = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "vi",
                "source_language": "fr",
                "expected_run_number": 1,
                "expected_language": "vi",
            },
            auth=True,
        )
        assert st_ok == 200
        assert detail_ok["edition"]["source_language"] == "fr"
        assert detail_ok["edition"]["source_confirmed"] is True
    finally:
        server.shutdown()
        server.server_close()


# ---------------------------------------------------------------------------
# 8. HTTP PATCH /edition per-edition tts_engine override, choices, & stale guards
# ---------------------------------------------------------------------------


def test_patch_edition_tts_engine_override_choices_isolation_and_same_edition_stale_guards(
    tmp_path: Path,
) -> None:
    """Assign independent TTS engines per edition via HTTP PATCH while keeping global engine and other pins intact."""
    vieneu_model = tmp_path / "vieneu-model"
    vieneu_model.mkdir()
    (vieneu_model / "config.json").write_text("{}", encoding="utf-8")
    vieneu_cache = tmp_path / "vieneu-cache"
    vieneu_cache.mkdir()
    kokoro_model = tmp_path / "kokoro-model"
    kokoro_model.mkdir()
    (kokoro_model / "tokens.txt").write_text("a 1\n", encoding="utf-8")
    espeak_model = tmp_path / "eSpeakNG"
    espeak_model.mkdir()
    (espeak_model / "phondata").write_bytes(b"espeak-data")

    machine = _FakeMachine(
        {
            "quick/base_url": "http://127.0.0.1:18080/v1",
            "quick/model": "fixture-model",
            "quick/mode": "prompt",
            "tts/engine": "vieneu",
            "tts/python": sys.executable,
            "tts/model": str(vieneu_model),
            "tts/device": "cpu",
            "tts/hf_cache": str(vieneu_cache),
            "tts/profiles/vieneu/python": sys.executable,
            "tts/profiles/vieneu/model": str(vieneu_model),
            "tts/profiles/vieneu/device": "cpu",
            "tts/profiles/vieneu/hf_cache": str(vieneu_cache),
            "tts/profiles/kokoro/python": sys.executable,
            "tts/profiles/kokoro/model": str(kokoro_model),
            "tts/profiles/kokoro/device": "cpu",
            "tts/profiles/espeak/python": sys.executable,
            "tts/profiles/espeak/model": str(espeak_model),
            "tts/profiles/espeak/device": "cpu",
        }
    )

    def _installed(engine: str) -> dict[str, str]:
        if engine == "vieneu":
            return {
                "python": sys.executable,
                "model": str(vieneu_model),
                "device": "cpu",
                "hf_cache": str(vieneu_cache),
            }
        if engine == "kokoro":
            return {"python": sys.executable, "model": str(kokoro_model), "device": "cpu", "hf_cache": ""}
        if engine == "espeak":
            return {"python": sys.executable, "model": str(espeak_model), "device": "cpu", "hf_cache": ""}
        return {"python": "", "model": "", "device": "cpu", "hf_cache": ""}

    calls: list[dict[str, Any]] = []
    fakes = _make_multilingual_fake_pipeline(calls)
    lib_dir = tmp_path / "lib"
    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=_installed,
        get_secret_fn=lambda _url: "",
        set_secret_fn=lambda _url, _val: None,
        which_fn=lambda _: "ffmpeg",
        chat_factory=lambda cfg, secret, on_usage: ChatClient(cfg, secret, on_usage=on_usage),
        **fakes,
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        epub = _build_epub_bytes(
            "Dual Engine Book",
            [("Chapter 1", '"Hello Bob," said Alice. "Hi Alice," replied Bob.')],
            lang="en",
        )
        st_imp, detail_vi = _http_json(
            server,
            "POST",
            "/api/projects/import",
            raw_body=epub,
            headers={
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("DualEngine.epub"),
                "X-Audio-Language": "vi",
            },
            auth=True,
        )
        assert st_imp == 201
        proj_id = detail_vi["id"]
        assert detail_vi["edition"]["tts_engine"] == "vieneu"
        assert detail_vi["edition"]["tts_engine_override"] == ""
        vi_choice_ids = [c["id"] for c in detail_vi["edition"]["tts_engine_choices"]]
        assert "vieneu" in vi_choice_ids
        assert "espeak" not in vi_choice_ids
        assert "kokoro" not in vi_choice_ids

        # Reject invalid engine ID and incompatible engine pairings
        st_inv, err_inv = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "en",
                "tts_engine": "nonexistent_tts",
                "expected_run_number": 1,
                "expected_language": "vi",
            },
            auth=True,
        )
        assert st_inv == 400
        assert err_inv["code"] == "invalid_engine"

        st_inc1, err_inc1 = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "en",
                "tts_engine": "vieneu",
                "expected_run_number": 1,
                "expected_language": "vi",
            },
            auth=True,
        )
        assert st_inc1 == 400
        assert err_inc1["code"] == "incompatible_tts_engine"

        st_inc2, err_inc2 = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "vi",
                "tts_engine": "espeak",
                "expected_run_number": 1,
                "expected_language": "vi",
            },
            auth=True,
        )
        assert st_inc2 == 400
        assert err_inc2["code"] == "incompatible_tts_engine"

        # Assign eSpeak specifically to EN edition
        st_en, detail_en = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "en",
                "tts_engine": "espeak",
                "expected_run_number": 1,
                "expected_language": "vi",
            },
            auth=True,
        )
        assert st_en == 200
        assert detail_en["edition"]["tts_engine"] == "espeak"
        assert detail_en["edition"]["tts_engine_override"] == "espeak"
        en_choices = {c["id"]: c for c in detail_en["edition"]["tts_engine_choices"]}
        assert {"kokoro", "espeak", "omnivoice"}.issubset(en_choices.keys())
        assert en_choices["espeak"]["selected"] is True
        assert en_choices["espeak"]["is_override"] is True
        assert en_choices["kokoro"]["configured"] is True
        assert "commercial_supported" not in en_choices["espeak"]
        assert "commercial_eligible" not in en_choices["espeak"]
        assert machine.value("tts/engine") == "vieneu"

        # Omitting tts_engine on same-edition PATCH (even with obsolete purpose fields) keeps 'espeak' override intact
        st_keep, detail_keep = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "en",
                "purpose": "commercial",
                "expected_run_number": 1,
                "expected_language": "en",
                "expected_purpose": "personal",
                "expected_source_language": "en",
                "expected_tts_engine": "espeak",
            },
            auth=True,
        )
        assert st_keep == 200
        assert "purpose" not in detail_keep["edition"]
        assert detail_keep["edition"]["tts_engine_override"] == "espeak"

        # Same-edition stale guards still reject stale expected_source_language and expected_tts_engine
        st_ss, err_ss = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "en",
                "tts_engine": "kokoro",
                "expected_run_number": 1,
                "expected_language": "en",
                "expected_source_language": "ja",
            },
            auth=True,
        )
        assert st_ss == 409
        assert err_ss["code"] == "stale_edition"

        st_st, err_st = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "en",
                "expected_run_number": 1,
                "expected_language": "en",
                "expected_tts_engine": "kokoro",
            },
            auth=True,
        )
        assert st_st == 409
        assert err_st["code"] == "stale_edition"

        # Grant consent and run EN -> uses espeak!
        st_c, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/consent",
            body={
                "endpoint": "http://127.0.0.1:18080/v1",
                "expected_run_number": 1,
                "expected_language": "en",
            },
            auth=True,
        )
        assert st_c == 200
        st_r_en, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={"mode": "continue", "expected_run_number": 1, "expected_language": "en"},
            auth=True,
        )
        assert st_r_en == 202
        _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")
        assert [c["engine"] for c in calls if "engine" in c] == ["espeak", "espeak"]
        en_after_run = svc.get_project_detail(proj_id)
        en_merged_url = en_after_run["merged_audio"]["stream_url"]
        assert en_merged_url

        # Assign Kokoro independently to ZH edition and run ZH -> uses kokoro, EN override & pin untouched!
        calls.clear()
        st_zh, detail_zh = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "zh",
                "tts_engine": "kokoro",
                "expected_run_number": 1,
                "expected_language": "en",
            },
            auth=True,
        )
        assert st_zh == 200
        assert detail_zh["edition"]["tts_engine"] == "kokoro"
        assert detail_zh["edition"]["tts_engine_override"] == "kokoro"
        st_r_zh, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body={"mode": "continue", "expected_run_number": 1, "expected_language": "zh"},
            auth=True,
        )
        assert st_r_zh == 202
        _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")
        assert [c["engine"] for c in calls if "engine" in c] == ["kokoro", "kokoro"]

        # Switch back to EN -> EN still pinned to espeak and its merged audio URL is intact
        st_back_en, detail_back_en = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "en",
                "expected_run_number": 1,
                "expected_language": "zh",
            },
            auth=True,
        )
        assert st_back_en == 200
        assert detail_back_en["edition"]["tts_engine"] == "espeak"
        assert detail_back_en["edition"]["tts_engine_override"] == "espeak"
        assert detail_back_en["merged_audio"]["stream_url"] == en_merged_url

        # Clearing EN override via tts_engine="auto" clears override while preserving already-cast espeak voices/audio;
        # explicitly switching EN to kokoro overrides it cleanly while global stays vieneu
        st_auto, detail_auto = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "en",
                "tts_engine": "auto",
                "expected_run_number": 1,
                "expected_language": "en",
            },
            auth=True,
        )
        assert st_auto == 200
        assert detail_auto["edition"]["tts_engine_override"] == ""
        assert detail_auto["edition"]["tts_engine"] == "espeak"
        assert detail_auto["merged_audio"]["stream_url"] == en_merged_url
        assert machine.value("tts/engine") == "vieneu"

        st_en_kk, detail_en_kk = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "en",
                "tts_engine": "kokoro",
                "expected_run_number": 1,
                "expected_language": "en",
            },
            auth=True,
        )
        assert st_en_kk == 200
        assert detail_en_kk["edition"]["tts_engine_override"] == "kokoro"
        assert detail_en_kk["edition"]["tts_engine"] == "kokoro"
        assert machine.value("tts/engine") == "vieneu"

        # Custom Kokoro bundle with actual 'vi' catalog evidence becomes selectable for VI edition,
        # and tts_engine="auto" returns VI back to global default 'vieneu'
        kokoro_cfg = TtsConfig("kokoro", Path(sys.executable), kokoro_model, "cpu")
        save_cached_voices(
            svc.voice_cache_path,
            kokoro_cfg,
            "vi",
            [Voice("vi_custom_kokoro", "Custom VI Kokoro", "vi")],
        )
        st_custom_vi, detail_custom_vi = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "vi",
                "tts_engine": "kokoro",
                "expected_run_number": 1,
                "expected_language": "en",
            },
            auth=True,
        )
        assert st_custom_vi == 200
        assert detail_custom_vi["edition"]["tts_engine"] == "kokoro"
        assert detail_custom_vi["edition"]["tts_engine_override"] == "kokoro"
        assert detail_custom_vi["edition"]["tts_compatible"] is True
        vi_custom_choices = {c["id"]: c for c in detail_custom_vi["edition"]["tts_engine_choices"]}
        assert "kokoro" in vi_custom_choices
        assert vi_custom_choices["kokoro"]["has_catalog_voices"] is True

        st_vi_auto, detail_vi_auto = _http_json(
            server,
            "PATCH",
            f"/api/projects/{proj_id}/edition",
            body={
                "language": "vi",
                "tts_engine": "auto",
                "expected_run_number": 1,
                "expected_language": "vi",
            },
            auth=True,
        )
        assert st_vi_auto == 200
        assert detail_vi_auto["edition"]["tts_engine_override"] == ""
        assert detail_vi_auto["edition"]["tts_engine"] == "vieneu"
    finally:
        server.shutdown()
        server.server_close()


# ---------------------------------------------------------------------------
# 9. Dynamic shipped spec & normal engine ranking for registered `supertonic`
# ---------------------------------------------------------------------------


def test_registered_supertonic_en_support_ignores_legacy_commercial_ranking(
    tmp_path: Path,
) -> None:
    """Shipped `supertonic` stays EN-only and legacy commercial flags never alter engine ranking."""
    vieneu_model = tmp_path / "vieneu-model"
    vieneu_model.mkdir()
    vieneu_cache = tmp_path / "vieneu-cache"
    vieneu_cache.mkdir()
    kokoro_model = tmp_path / "kokoro-model"
    kokoro_model.mkdir()
    (kokoro_model / "tokens.txt").write_text("a 1\n", encoding="utf-8")
    supertonic_model = tmp_path / "supertonic-model"
    supertonic_model.mkdir()
    (supertonic_model / "model.onnx").write_bytes(b"supertonic-stock")

    assert engine_supports_language("supertonic", "en") is True
    assert engine_supports_language("supertonic", "zh") is False
    assert engine_supports_language("supertonic", "vi") is False

    # Normal EN ranking keeps kokoro first while offering supertonic; ZH excludes supertonic.
    en_engines = preferred_engines_for_language("en")
    zh_engines = preferred_engines_for_language("zh")
    assert en_engines[0] == "kokoro"
    assert "supertonic" in en_engines
    assert "supertonic" not in zh_engines

    machine = _FakeMachine(
        {
            "quick/base_url": "http://127.0.0.1:18080/v1",
            "quick/model": "fixture-model",
            "tts/engine": "vieneu",
            "tts/python": sys.executable,
            "tts/model": str(vieneu_model),
            "tts/device": "cpu",
            "tts/hf_cache": str(vieneu_cache),
            "tts/profiles/vieneu/python": sys.executable,
            "tts/profiles/vieneu/model": str(vieneu_model),
            "tts/profiles/vieneu/device": "cpu",
            "tts/profiles/vieneu/hf_cache": str(vieneu_cache),
            "tts/profiles/kokoro/python": sys.executable,
            "tts/profiles/kokoro/model": str(kokoro_model),
            "tts/profiles/kokoro/device": "cpu",
        }
    )

    def _installed(eng: str) -> dict[str, str]:
        if eng == "vieneu":
            return {
                "python": sys.executable,
                "model": str(vieneu_model),
                "device": "cpu",
                "hf_cache": str(vieneu_cache),
            }
        if eng == "kokoro":
            return {"python": sys.executable, "model": str(kokoro_model), "device": "cpu", "hf_cache": ""}
        if eng == "supertonic":
            return {"python": sys.executable, "model": str(supertonic_model), "device": "cpu", "hf_cache": ""}
        return {"python": "", "model": "", "device": "cpu", "hf_cache": ""}

    lib_dir = tmp_path / "lib"
    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=_installed,
        which_fn=lambda _: "ffmpeg",
    )

    # Legacy edition_purpose='commercial' and usage_mode='commercial' do NOT re-rank supertonic ahead of kokoro
    proj_dir = lib_dir / "legacy-ranking"
    with Project(proj_dir, create=True) as proj:
        proj.set_setting("edition_purpose:en", "commercial")
        proj.set_setting("edition_purpose:zh", "commercial")
        proj.set_setting("usage_mode", "commercial")
        assert svc.resolve_edition_tts("en", project=proj)[0] == "kokoro"
        assert svc.resolve_edition_tts("zh", project=proj)[0] == "kokoro"
    assert machine.value("tts/engine") == "vieneu"

    # HTTP PATCH rejects supertonic on ZH (400 incompatible_tts_engine), ignores legacy purpose on EN,
    # and still allows explicit per-edition tts_engine="supertonic" override on EN!
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        epub = _build_epub_bytes("Supertonic Check", [("Ch 1", "English text.")], lang="en")
        st_imp, detail_vi = _http_json(
            server,
            "POST",
            "/api/projects/import",
            raw_body=epub,
            headers={
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("Supertonic.epub"),
                "X-Audio-Language": "vi",
            },
            auth=True,
        )
        assert st_imp == 201
        pid = detail_vi["id"]

        st_zh_bad, err_zh_bad = _http_json(
            server,
            "PATCH",
            f"/api/projects/{pid}/edition",
            body={
                "language": "zh",
                "tts_engine": "supertonic",
                "expected_run_number": 1,
                "expected_language": "vi",
            },
            auth=True,
        )
        assert st_zh_bad == 400
        assert err_zh_bad["code"] == "incompatible_tts_engine"

        st_en_legacy, detail_en_legacy = _http_json(
            server,
            "PATCH",
            f"/api/projects/{pid}/edition",
            body={
                "language": "en",
                "purpose": "commercial",
                "expected_run_number": 1,
                "expected_language": "vi",
            },
            auth=True,
        )
        assert st_en_legacy == 200
        assert detail_en_legacy["edition"]["tts_engine"] == "kokoro"
        assert "commercial_eligible" not in detail_en_legacy["edition"]
        choice_ids = [c["id"] for c in detail_en_legacy["edition"]["tts_engine_choices"]]
        assert choice_ids[0] == "kokoro"
        assert "supertonic" in choice_ids and "espeak" in choice_ids
        with Project(lib_dir / pid, create=False) as check_proj:
            assert check_proj.setting("edition_purpose:en") == ""

        st_en_override, detail_en_override = _http_json(
            server,
            "PATCH",
            f"/api/projects/{pid}/edition",
            body={
                "language": "en",
                "tts_engine": "supertonic",
                "expected_run_number": 1,
                "expected_language": "en",
            },
            auth=True,
        )
        assert st_en_override == 200
        assert detail_en_override["edition"]["tts_engine"] == "supertonic"
        assert detail_en_override["edition"]["tts_engine_override"] == "supertonic"
    finally:
        server.shutdown()
        server.server_close()


# ---------------------------------------------------------------------------
# 10. Engine-chooser repeated-poll caching & custom Kokoro VI preservation
# ---------------------------------------------------------------------------


def test_engine_chooser_repeated_polls_avoid_unrelated_hashing_and_preserve_custom_kokoro_vi(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Repeated get_project_detail polls must not rehash weights or probe unrelated engines (even with legacy commercial flags)."""
    vieneu_model = tmp_path / "vieneu-model"
    vieneu_model.mkdir()
    (vieneu_model / "weights.bin").write_bytes(b"VIENEU-V1")
    vieneu_cache = tmp_path / "vieneu-cache"
    vieneu_cache.mkdir()
    kokoro_model = tmp_path / "kokoro-model"
    kokoro_model.mkdir()
    kokoro_weights = kokoro_model / "model.onnx"
    kokoro_weights.write_bytes(b"KOKORO-V1")
    espeak_model = tmp_path / "eSpeakNG"
    espeak_model.mkdir()
    (espeak_model / "phondata").write_bytes(b"ESPEAK-V1")
    supertonic_model = tmp_path / "supertonic-model"
    supertonic_model.mkdir()
    (supertonic_model / "model.onnx").write_bytes(b"SUPERTONIC-V1")

    machine = _FakeMachine(
        {
            "quick/base_url": "http://127.0.0.1:18080/v1",
            "quick/model": "fixture-model",
            "tts/engine": "kokoro",
            "tts/python": sys.executable,
            "tts/model": str(kokoro_model),
            "tts/device": "cpu",
            "tts/profiles/vieneu/python": sys.executable,
            "tts/profiles/vieneu/model": str(vieneu_model),
            "tts/profiles/vieneu/device": "cpu",
            "tts/profiles/vieneu/hf_cache": str(vieneu_cache),
            "tts/profiles/kokoro/python": sys.executable,
            "tts/profiles/kokoro/model": str(kokoro_model),
            "tts/profiles/kokoro/device": "cpu",
            "tts/profiles/espeak/python": sys.executable,
            "tts/profiles/espeak/model": str(espeak_model),
            "tts/profiles/espeak/device": "cpu",
            "tts/profiles/supertonic/python": sys.executable,
            "tts/profiles/supertonic/model": str(supertonic_model),
            "tts/profiles/supertonic/device": "cpu",
        }
    )

    lib_dir = tmp_path / "lib"
    proj_dir = lib_dir / "chooser-poll-book"
    src = tmp_path / "book.txt"
    src.write_text("Hello world.", encoding="utf-8")
    with Project(proj_dir, create=True) as proj:
        proj.set_setting("target_language", "vi")
        proj.set_setting("edition_purpose:vi", "commercial")
        proj.set_setting("usage_mode", "commercial")
        proj.append_volume(src, [DraftChapter("Ch 1", "Hello world.")])

    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=lambda _: {},
        which_fn=lambda _: "ffmpeg",
    )
    kokoro_cfg = TtsConfig("kokoro", Path(sys.executable), kokoro_model, "cpu")
    save_cached_voices(svc.voice_cache_path, kokoro_cfg, "vi", [Voice("vi_custom", "Custom VI", "vi")])

    hashed_engines: list[str] = []
    real_identity: Callable[[Any], str] = web_service_mod.model_identity

    def _counted_identity(cfg: Any) -> str:
        hashed_engines.append(str(cfg.engine))
        return real_identity(cfg)

    monkeypatch.setattr(web_service_mod, "model_identity", _counted_identity)
    monkeypatch.setattr(local_tts, "model_identity", _counted_identity)

    try:
        # 1) 10 polls on custom Kokoro VI (even with legacy commercial settings in DB):
        #    - <= 2 identity calls total (0 on polls 2..10!)
        #    - NEVER hashes unrelated engines (vieneu/espeak/supertonic)!
        #    - custom Kokoro VI remains accurately detected in choices!
        last_detail: dict[str, Any] = {}
        for _ in range(10):
            last_detail = svc.get_project_detail("chooser-poll-book")
        assert len(hashed_engines) <= 2
        assert set(hashed_engines) <= {"kokoro"}
        choices_by_id = {c["id"]: c for c in last_detail["edition"]["tts_engine_choices"]}
        assert "kokoro" in choices_by_id
        assert choices_by_id["kokoro"]["has_catalog_voices"] is True
        assert last_detail["edition"]["tts_compatible"] is True

        # 2) Replacing Kokoro weights invalidates cache immediately on next poll
        before_replace = len(hashed_engines)
        kokoro_weights.write_bytes(b"KOKORO-V2-UPDATED")
        svc.get_project_detail("chooser-poll-book")
        assert len(hashed_engines) > before_replace
    finally:
        svc.close()


# ---------------------------------------------------------------------------
# 11. Extended 11 canonical editions: Auto eSpeak, overrides, partial catalog & poll caching
# ---------------------------------------------------------------------------


def _make_fake_espeak_bundle(
    root: Path,
    *,
    languages: tuple[str, ...] = ("en", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id"),
) -> Path:
    """Create a realistic eSpeak NG directory layout with markers for the specified language set."""
    root.mkdir(parents=True, exist_ok=True)
    (root / "espeak-ng.exe").write_bytes(b"MZ-fake-espeak")
    data = root / "espeak-ng-data"
    data.mkdir(exist_ok=True)
    for core in ("phondata", "phontab", "phonindex", "intonations"):
        (data / core).write_bytes(b"espeak-core")
    (data / "voices" / "!v").mkdir(parents=True, exist_ok=True)
    (data / "voices" / "!v" / "m1").write_text("name m1\n", encoding="utf-8")
    (data / "voices" / "!v" / "f1").write_text("name f1\n", encoding="utf-8")
    # Write standard markers for English/Mandarin so _discover_espeak_catalog works even before/with extended specs
    lang_map: dict[str, tuple[str, tuple[str, ...]]] = {
        "en": ("en_dict", ("lang", "gmw", "en-US")),
        "zh": ("cmn_dict", ("lang", "sit", "cmn")),
        "ja": ("ja_dict", ("lang", "jpx", "ja")),
        "ko": ("ko_dict", ("lang", "ko")),
        "fr": ("fr_dict", ("lang", "roa", "fr")),
        "de": ("de_dict", ("lang", "gmw", "de")),
        "es": ("es_dict", ("lang", "roa", "es")),
        "it": ("it_dict", ("lang", "roa", "it")),
        "pt": ("pt_dict", ("lang", "roa", "pt")),
        "ru": ("ru_dict", ("lang", "zle", "ru")),
        "hi": ("hi_dict", ("lang", "inc", "hi")),
        "th": ("th_dict", ("lang", "tai", "th")),
        "id": ("id_dict", ("lang", "poz", "id")),
    }
    for code in languages:
        entry = lang_map.get(code)
        if entry is None:
            continue
        dict_name, rel_parts = entry
        (data / dict_name).write_bytes(b"dict-bytes")
        lp = data.joinpath(*rel_parts)
        lp.parent.mkdir(parents=True, exist_ok=True)
        lp.write_text(f"name {code}\n", encoding="utf-8")
    return root


def _seed_omni_preset(voice_dir: Path, folder_name: str, *, language: str, label: str) -> Path:
    folder = voice_dir / folder_name
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "reference.wav").write_bytes(b"RIFF" + b"\x24\x00\x00\x00" + b"WAVEfmt " + b"\x00" * 32)
    (folder / "voice.json").write_text(
        json.dumps({"label": label, "language": language, "text": f"Sample {language}"}, ensure_ascii=False),
        encoding="utf-8",
    )
    return folder


def test_extended_11_editions_auto_espeak_override_partial_catalog_and_poll_caching(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Auto chooses usable eSpeak for all 11 new targets, respects overrides/preferences, blocks partial catalogs, and caches polls."""
    new_11 = ("ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id")

    vieneu_model = tmp_path / "vieneu-model"
    vieneu_model.mkdir()
    (vieneu_model / "weights.bin").write_bytes(b"VIENEU")
    vieneu_cache = tmp_path / "vieneu-cache"
    vieneu_cache.mkdir()

    kokoro_model = tmp_path / "kokoro-model"
    kokoro_model.mkdir()
    (kokoro_model / "model.onnx").write_bytes(b"KOKORO-EN-ZH")
    (kokoro_model / "tokens.txt").write_text("a 1\n", encoding="utf-8")

    supertonic_model = tmp_path / "supertonic-model"
    supertonic_model.mkdir()
    (supertonic_model / "model.onnx").write_bytes(b"SUPERTONIC-EN")

    omni_model = tmp_path / "omni-model"
    (omni_model / "audio_tokenizer").mkdir(parents=True)
    (omni_model / "weights.safetensors").write_bytes(b"OMNI-WEIGHTS")

    espeak_full = _make_fake_espeak_bundle(tmp_path / "eSpeakNG-full")
    espeak_partial = _make_fake_espeak_bundle(tmp_path / "eSpeakNG-partial", languages=("en", "zh"))

    active_espeak_languages: set[str] = {"en", "zh", *new_11}

    def _fake_discover_config_voices(cfg: TtsConfig, language: str | None = None) -> list[Voice] | None:
        norm = (language or "").strip().lower().split("-", 1)[0]
        if cfg.engine == "espeak":
            if cfg.model.resolve() == espeak_partial.resolve():
                avail = {"en", "zh"}
            else:
                avail = set(active_espeak_languages)
            all_v = [Voice(f"espeak_{code}_m1", f"eSpeak {code.upper()} M1", code) for code in sorted(avail)]
            if not norm:
                return all_v
            return [v for v in all_v if v.language == norm]
        if cfg.engine == "kokoro":
            all_v = [
                Voice("af_heart", "Heart (EN)", "en"),
                Voice("zf_xiaobei", "Xiaobei (ZH)", "zh"),
            ]
            if not norm:
                return all_v
            return [v for v in all_v if v.language == norm]
        if cfg.engine == "omnivoice":
            return local_tts.list_omnivoice_voices(cfg.voice_dir, language)
        return None

    monkeypatch.setattr(web_service_mod, "discover_config_voices", _fake_discover_config_voices)
    monkeypatch.setattr(local_tts, "discover_config_voices", _fake_discover_config_voices)

    lib_dir = tmp_path / "lib"
    omni_voice_dir = lib_dir / "omnivoice-voices"
    _seed_omni_preset(omni_voice_dir, "a" * 32, language="vi", label="Minh VI")

    machine = _FakeMachine(
        {
            "quick/base_url": "http://127.0.0.1:18080/v1",
            "quick/model": "fixture-model",
            "tts/engine": "vieneu",
            "tts/python": sys.executable,
            "tts/model": str(vieneu_model),
            "tts/device": "cpu",
            "tts/hf_cache": str(vieneu_cache),
            "tts/profiles/vieneu/python": sys.executable,
            "tts/profiles/vieneu/model": str(vieneu_model),
            "tts/profiles/vieneu/device": "cpu",
            "tts/profiles/vieneu/hf_cache": str(vieneu_cache),
            "tts/profiles/kokoro/python": sys.executable,
            "tts/profiles/kokoro/model": str(kokoro_model),
            "tts/profiles/kokoro/device": "cpu",
            "tts/profiles/supertonic/python": sys.executable,
            "tts/profiles/supertonic/model": str(supertonic_model),
            "tts/profiles/supertonic/device": "cpu",
            "tts/profiles/omnivoice/python": sys.executable,
            "tts/profiles/omnivoice/model": str(omni_model),
            "tts/profiles/omnivoice/device": "cpu",
            "tts/profiles/espeak/python": sys.executable,
            "tts/profiles/espeak/model": str(espeak_full),
            "tts/profiles/espeak/device": "cpu",
        }
    )

    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=lambda _: {},
        which_fn=lambda _: "ffmpeg",
    )
    try:
        # 1) Global VieNeu, Kokoro (EN/ZH only), Supertonic (EN only), or OmniVoice (VI-only presets)
        #    -> Auto selects usable eSpeak for EVERY ONE of the 11 new canonical editions!
        for global_eng, global_model, global_cache in (
            ("vieneu", vieneu_model, str(vieneu_cache)),
            ("kokoro", kokoro_model, ""),
            ("supertonic", supertonic_model, ""),
            ("omnivoice", omni_model, ""),
        ):
            machine.setValue("tts/engine", global_eng)
            machine.setValue("tts/model", str(global_model))
            machine.setValue("tts/hf_cache", global_cache)
            for code in new_11:
                resolved_eng, _, _ = svc.resolve_edition_tts(code)
                assert resolved_eng == "espeak", f"Expected espeak for {code} with global {global_eng}, got {resolved_eng}"
            assert machine.value("tts/engine") == global_eng

        # 2) OmniVoice with a compatible JA preset: global OmniVoice is respected for JA (while KO still uses eSpeak)
        _seed_omni_preset(omni_voice_dir, "b" * 32, language="ja", label="Yuki JA")
        machine.setValue("tts/engine", "omnivoice")
        machine.setValue("tts/model", str(omni_model))
        machine.setValue("tts/hf_cache", "")
        assert svc.resolve_edition_tts("ja")[0] == "omnivoice"
        assert svc.resolve_edition_tts("ko")[0] == "espeak"

        # 3) Explicit per-edition override respected (even when global differs), and partial eSpeak behavior
        proj_dir = lib_dir / "auto-override-book"
        src_file = tmp_path / "story.txt"
        src_file.write_text("Hello world.", encoding="utf-8")
        with Project(proj_dir, create=True) as proj:
            proj.set_setting("target_language", "ja")
            proj.append_volume(src_file, [DraftChapter("Ch 1", "Hello world.")])
            proj.set_setting("edition_tts_engine:ja", "espeak")
            assert svc.resolve_edition_tts("ja", project=proj)[0] == "espeak"

            # Clear override -> global OmniVoice with JA preset wins for JA
            proj.set_setting("edition_tts_engine:ja", "")
            assert svc.resolve_edition_tts("ja", project=proj)[0] == "omnivoice"

            # Partial eSpeak (en/zh only, missing ja & ko):
            # - Global VieNeu + partial eSpeak + OmniVoice(JA preset) -> JA skips partial eSpeak and picks OmniVoice!
            machine.setValue("tts/engine", "vieneu")
            machine.setValue("tts/model", str(vieneu_model))
            machine.setValue("tts/hf_cache", str(vieneu_cache))
            machine.setValue("tts/profiles/espeak/model", str(espeak_partial))
            assert svc.resolve_edition_tts("ja", project=proj)[0] == "omnivoice"

            # - For KO (partial eSpeak missing KO, OmniVoice has NO KO preset):
            #   readiness MUST be 'missing' (never silently route to English/Vietnamese!)
            proj.set_setting("target_language", "ko")
            readiness_ko = svc.evaluate_edition_readiness(
                svc._effective_project_settings(proj),  # pyright: ignore[reportPrivateUsage]
                "ko",
                project=proj,
            )
            assert readiness_ko.tts.state == "missing"
            assert "ko" in readiness_ko.tts.detail

            # - Explicit OmniVoice override on KO (missing KO presets) -> respects override AND readiness is 'missing'
            proj.set_setting("edition_tts_engine:ko", "omnivoice")
            assert svc.resolve_edition_tts("ko", project=proj)[0] == "omnivoice"
            readiness_ko_omni = svc.evaluate_edition_readiness(
                svc._effective_project_settings(proj),  # pyright: ignore[reportPrivateUsage]
                "ko",
                project=proj,
            )
            assert readiness_ko_omni.tts_engine == "omnivoice"
            assert readiness_ko_omni.tts.state == "missing"
            assert "ko" in readiness_ko_omni.tts.detail

            # 4) Repeated polls on full eSpeak JA: zero per-poll model weight hashing & zero OmniVoice rescans!
            proj.set_setting("edition_tts_engine:ko", "")
            proj.set_setting("target_language", "ja")
            machine.setValue("tts/profiles/espeak/model", str(espeak_full))

        hashed_engines: list[str] = []
        real_identity: Callable[[Any], str] = web_service_mod.model_identity

        def _counted_identity(cfg: Any) -> str:
            hashed_engines.append(str(cfg.engine))
            return real_identity(cfg)

        omni_scans: list[str] = []
        real_discover_catalog = web_service_mod.discover_voice_catalog

        def _counted_discover_catalog(engine: str, **kwargs: Any) -> Any:
            if engine == "omnivoice":
                omni_scans.append(str(kwargs.get("language") or ""))
            return real_discover_catalog(engine, **kwargs)

        monkeypatch.setattr(web_service_mod, "model_identity", _counted_identity)
        monkeypatch.setattr(local_tts, "model_identity", _counted_identity)
        monkeypatch.setattr(web_service_mod, "discover_voice_catalog", _counted_discover_catalog)

        # Prime once, then poll 8 more times: 0 hashes and 0 OmniVoice scans on polls 2..9!
        first_detail = svc.get_project_detail("auto-override-book")
        assert first_detail["edition"]["tts_engine"] == "espeak"
        tts_comp = next(c for c in first_detail["readiness"]["components"] if c["key"] == "tts")
        assert tts_comp["state"] in {"configured", "verified"}
        hashes_after_first = len(hashed_engines)
        omni_scans_after_first = len(omni_scans)
        assert set(hashed_engines) <= {"espeak"}

        for _ in range(8):
            polled = svc.get_project_detail("auto-override-book")
            assert polled["edition"]["tts_engine"] == "espeak"
        assert len(hashed_engines) == hashes_after_first
        assert len(omni_scans) == omni_scans_after_first
    finally:
        svc.close()


# ---------------------------------------------------------------------------
# 12. Non-English sources (JA, AR, UK, PL) + new targets (FR, JA original, TH)
#     End-to-end HTTP PATCH /edition, consent/run, reader, voices, preview, media
# ---------------------------------------------------------------------------


def test_non_english_sources_and_new_targets_http_flow_and_source_correction(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Verify non-English EPUB/PDF sources (ja/ar/uk/pl), independent targets (fr/ja/th), original source-copy, preview, and media."""
    vieneu_model = tmp_path / "vieneu-model"
    vieneu_model.mkdir()
    (vieneu_model / "config.json").write_text("{}", encoding="utf-8")
    vieneu_cache = tmp_path / "vieneu-cache"
    vieneu_cache.mkdir()
    espeak_model = _make_fake_espeak_bundle(tmp_path / "eSpeakNG")

    def _fake_discover_config_voices(cfg: TtsConfig, language: str | None = None) -> list[Voice] | None:
        if cfg.engine != "espeak":
            return None
        norm = (language or "").strip().lower().split("-", 1)[0]
        langs = ("en", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id")
        all_v = [Voice(f"espeak_{code}_m1", f"eSpeak {code.upper()} M1", code) for code in langs]
        if not norm:
            return all_v
        return [v for v in all_v if v.language == norm]

    monkeypatch.setattr(web_service_mod, "discover_config_voices", _fake_discover_config_voices)
    monkeypatch.setattr(local_tts, "discover_config_voices", _fake_discover_config_voices)

    machine = _FakeMachine(
        {
            "quick/base_url": "http://127.0.0.1:18080/v1",
            "quick/model": "fixture-model",
            "quick/mode": "prompt",
            "tts/engine": "vieneu",
            "tts/python": sys.executable,
            "tts/model": str(vieneu_model),
            "tts/device": "cpu",
            "tts/hf_cache": str(vieneu_cache),
            "tts/profiles/vieneu/python": sys.executable,
            "tts/profiles/vieneu/model": str(vieneu_model),
            "tts/profiles/vieneu/device": "cpu",
            "tts/profiles/vieneu/hf_cache": str(vieneu_cache),
            "tts/profiles/espeak/python": sys.executable,
            "tts/profiles/espeak/model": str(espeak_model),
            "tts/profiles/espeak/device": "cpu",
        }
    )

    calls: list[dict[str, Any]] = []
    fakes = _make_multilingual_fake_pipeline(calls)
    lib_dir = tmp_path / "lib"

    # Also record preview synthesis requests (language + native sample text) without spawning real TTS
    preview_synth_calls: list[tuple[str, str, str, str]] = []
    fake_wav = b"RIFF\x24\x00\x00\x00WAVEfmt " + b"\x00" * 32

    def _fake_preview_synth(
        cfg: TtsConfig,
        voice_id: str,
        language: str,
        sample_text: str,
    ) -> tuple[bytes, str]:
        preview_synth_calls.append((cfg.engine, voice_id, language, sample_text))
        return fake_wav, "audio/wav"

    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=lambda eng: (
            {"python": sys.executable, "model": str(espeak_model), "device": "cpu", "hf_cache": ""}
            if eng == "espeak"
            else {}
        ),
        get_secret_fn=lambda _url: "",
        set_secret_fn=lambda _url, _val: None,
        which_fn=lambda _: "ffmpeg",
        chat_factory=lambda cfg, secret, on_usage: ChatClient(cfg, secret, on_usage=on_usage),
        **fakes,
    )
    from story_audiobook.web.studio import WebStudioController

    studio_ctrl = WebStudioController(svc, synthesize_preview_fn=_fake_preview_synth)
    server = create_server(library_dir=lib_dir, port=0, service=svc, studio_controller=studio_ctrl)
    _start_server(server)
    try:
        # ---- Part A: Japanese EPUB -> French target (ja->fr) AND Japanese original (ja->ja, 0 AI translate) ----
        ja_text = "「おはよう、ボブ」とアリスが言った。静かな朝だった。"
        ja_epub = _build_epub_bytes("Sakura Tale", [("第1章", ja_text)], lang="ja-JP")
        st_imp, imported_ja = _http_json(
            server,
            "POST",
            "/api/projects/import",
            raw_body=ja_epub,
            headers={
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("Sakura.epub"),
            },
            auth=True,
        )
        assert st_imp == 201
        ja_pid = imported_ja["id"]
        assert imported_ja["target_language"] == "ja"
        assert imported_ja["edition"]["mode"] == "original"
        # Confirmed Japanese source from EPUB metadata (no English default/pivot!)
        assert imported_ja["edition"]["source_language"] == "ja"
        assert imported_ja["edition"]["source_confirmed"] is True
        assert imported_ja["volumes"][0]["source_language"] == "ja"
        assert imported_ja["volumes"][0]["source_language_label"] == "Tiếng Nhật"
        assert imported_ja["volumes"][0]["source_origin"] == "epub_metadata"
        assert imported_ja["volumes"][0]["source_confirmed"] is True

        # Switch target to French ('fr') via normal PATCH /edition -> Auto chooses eSpeak
        st_fr, detail_fr = _http_json(
            server,
            "PATCH",
            f"/api/projects/{ja_pid}/edition",
            body={
                "language": "fr",
                "expected_run_number": 1,
                "expected_language": "ja",
            },
            auth=True,
        )
        assert st_fr == 200
        assert detail_fr["target_language"] == "fr"
        assert detail_fr["target_language_label"] == "Tiếng Pháp"
        assert detail_fr["edition"]["source_language"] == "ja"
        assert detail_fr["edition"]["mode"] == "translation"
        assert detail_fr["edition"]["tts_engine"] == "espeak"
        assert "purpose" not in detail_fr["edition"]

        # Consent + run full pipeline on French target
        st_c, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{ja_pid}/consent",
            body={
                "endpoint": "http://127.0.0.1:18080/v1",
                "expected_run_number": 1,
                "expected_language": "fr",
            },
            auth=True,
        )
        assert st_c == 200
        st_r, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{ja_pid}/run",
            body={"mode": "continue", "expected_run_number": 1, "expected_language": "fr"},
            auth=True,
        )
        assert st_r == 202
        _wait_for(lambda: svc.get_project_detail(ja_pid)["job"]["status"] == "completed")
        assert [c["phase"] for c in calls] == [
            "analyze",
            "translate",
            "assign_voices",
            "synthesize_audio",
            "merge_export",
        ]
        assert calls[1]["version"] == "fr"
        assert calls[2]["engine"] == "espeak"
        assert calls[3]["engine"] == "espeak"

        # Verify GET reader, voices, preview (native French sample), and media endpoints use 'fr'
        fr_after = svc.get_project_detail(ja_pid)
        ch1_id = fr_after["chapters"][0]["id"]
        st_rd, rd_data = _http_json(server, "GET", f"/api/projects/{ja_pid}/chapters/{ch1_id}/reader")
        assert st_rd == 200
        assert rd_data["target_language"] == "fr"
        assert rd_data["source_language"] == "ja"

        st_v, v_data = _http_json(server, "GET", f"/api/projects/{ja_pid}/voices")
        assert st_v == 200
        assert v_data["engine"] == "espeak"
        assert v_data["reading_language"] == "fr"
        assert [v["id"] for v in v_data["catalog_voices"]] == ["espeak_fr_m1"]

        # Verify media streaming endpoints work with language=fr (before reassigning voices)
        fr_merged_url = fr_after["merged_audio"]["stream_url"]
        assert fr_merged_url
        conn = http.client.HTTPConnection("127.0.0.1", server.server_port, timeout=10)
        try:
            conn.request("GET", f"/api/projects/{ja_pid}/chapters/{ch1_id}/audio?language=fr")
            resp_ch = conn.getresponse()
            ch_bytes = resp_ch.read()
            assert resp_ch.status == 200
            assert ch_bytes.startswith(b"ID3")
            conn.request("GET", f"/api/projects/{ja_pid}/audio/merged?language=fr")
            resp_mg = conn.getresponse()
            mg_bytes = resp_mg.read()
            assert resp_mg.status == 200
            assert mg_bytes.startswith(b"ID3")
        finally:
            conn.close()

        # Assign an in-scope role to espeak_fr_m1 via POST /voices/assign and preview it!
        in_scope_role = next(r["role"] for r in v_data["roles"] if r["in_scope"])
        st_assign, _ = _http_json(
            server,
            "POST",
            f"/api/projects/{ja_pid}/voices/assign",
            body={
                "role": in_scope_role,
                "voice_id": "espeak_fr_m1",
                "locked": True,
                "expected_run_number": 1,
                "language": "fr",
            },
            auth=True,
        )
        assert st_assign == 200
        st_prev, prev_data = _http_json(
            server,
            "POST",
            f"/api/projects/{ja_pid}/voices/preview",
            body={"role": in_scope_role, "expected_run_number": 1, "language": "fr"},
            auth=True,
        )
        assert st_prev == 200
        assert prev_data["language"] == "fr"
        assert prev_data["engine"] == "espeak"
        assert "Bonjour" in prev_data["sample_text"]
        assert preview_synth_calls[-1][0] == "espeak"
        assert preview_synth_calls[-1][2] == "fr"

        # Switch target to 'ja' (same as source 'ja' -> already-translated / original source-copy mode, 0 AI translate!)
        calls.clear()
        st_ja, detail_ja = _http_json(
            server,
            "PATCH",
            f"/api/projects/{ja_pid}/edition",
            body={
                "language": "ja",
                "expected_run_number": 1,
                "expected_language": "fr",
            },
            auth=True,
        )
        assert st_ja == 200
        assert detail_ja["edition"]["mode"] == "original"
        assert detail_ja["edition"]["source_language"] == "ja"
        assert detail_ja["edition"]["tts_engine"] == "espeak"
        phase_tr = next(p for p in detail_ja["phases"] if p["id"] == "translate")
        assert phase_tr["skipped"] is True
        assert phase_tr["state"] == "done"
        assert calls == []
        with Project(lib_dir / ja_pid, create=False) as proj:
            spans_ja = proj.spans(ch1_id, "ja")
            assert spans_ja and all(s.translation == s.text for s in spans_ja)

        # ---- Part B: Arabic EPUB (generic source beyond 14 outputs) + Thai target + source correction + PDF volume ----
        ar_epub = _build_epub_bytes("Desert Moon", [("الفصل الأول", "مرحباً يا صديقي، كانت الليلة هادئة.")], lang="ar-SA")
        st_ar, detail_ar = _http_json(
            server,
            "POST",
            "/api/projects/import",
            raw_body=ar_epub,
            headers={
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("DesertMoon.epub"),
            },
            auth=True,
        )
        assert st_ar == 201
        ar_pid = detail_ar["id"]
        assert detail_ar["target_language"] == "vi"
        assert detail_ar["edition"]["source_language"] == "ar"
        assert detail_ar["edition"]["source_language_label"] == "Tiếng Ả Rập"
        assert detail_ar["edition"]["source_confirmed"] is True
        assert detail_ar["volumes"][0]["source_language"] == "ar"
        assert detail_ar["volumes"][0]["source_origin"] == "epub_metadata"

        # Switch target to Thai ('th') independently of Arabic source
        st_th, detail_th = _http_json(
            server,
            "PATCH",
            f"/api/projects/{ar_pid}/edition",
            body={
                "language": "th",
                "expected_run_number": 1,
                "expected_language": "vi",
            },
            auth=True,
        )
        assert st_th == 200
        assert detail_th["target_language"] == "th"
        assert detail_th["target_language_label"] == "Tiếng Thái"
        assert detail_th["edition"]["source_language"] == "ar"
        assert detail_th["edition"]["mode"] == "translation"
        assert detail_th["edition"]["tts_engine"] == "espeak"

        # Correct confirmed source from 'ar' -> 'uk' (Ukrainian, generic BCP-47 input) while keeping target 'th'
        st_fix, detail_uk = _http_json(
            server,
            "PATCH",
            f"/api/projects/{ar_pid}/edition",
            body={
                "language": "th",
                "source_language": "uk-UA",
                "expected_run_number": 1,
                "expected_language": "th",
                "expected_source_language": "ar",
            },
            auth=True,
        )
        assert st_fix == 200
        assert detail_uk["target_language"] == "th"
        assert detail_uk["edition"]["source_language"] == "uk"
        assert detail_uk["volumes"][0]["source_language"] == "uk"
        assert detail_uk["volumes"][0]["source_origin"] == "manual"

        # Stale expected_source_language ('ar') rejected with 409
        st_stale, err_stale = _http_json(
            server,
            "PATCH",
            f"/api/projects/{ar_pid}/edition",
            body={
                "language": "th",
                "source_language": "pl",
                "expected_run_number": 1,
                "expected_language": "th",
                "expected_source_language": "ar",
            },
            auth=True,
        )
        assert st_stale == 409
        assert err_stale["code"] == "stale_edition"

        # Append unknown-source EPUB as Volume 2 -> requires confirmation (NO English default!), then confirm as 'pl'
        vol2_epub = _build_epub_bytes("Vol 2 Unknown", [("Rozdział 1", "Cichy poranek w lesie.")], lang=None)
        st_v2, detail_v2 = _http_json(
            server,
            "POST",
            f"/api/projects/{ar_pid}/volumes?expected_run_number=1&expected_language=th",
            raw_body=vol2_epub,
            headers={
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("Vol2.epub"),
            },
            auth=True,
        )
        assert st_v2 == 201
        vol2_entry = next(v for v in detail_v2["volumes"] if v["id"] == 2)
        assert vol2_entry["source_language"] == ""
        assert vol2_entry["source_confirmed"] is False
        assert vol2_entry["source_confirmation_required"] is True

        # Confirm Volume 2 as Polish ('pl', generic input beyond 14 outputs) without touching Volume 1 ('uk') or target ('th')
        st_pl, detail_pl = _http_json(
            server,
            "PATCH",
            f"/api/projects/{ar_pid}/edition",
            body={
                "language": "th",
                "volume_id": 2,
                "source_language": "pl-PL",
                "expected_run_number": 1,
                "expected_language": "th",
                "expected_source_language": "",
            },
            auth=True,
        )
        assert st_pl == 200
        assert detail_pl["target_language"] == "th"
        assert {v["id"]: (v["source_language"], v["source_confirmed"]) for v in detail_pl["volumes"]} == {
            1: ("uk", True),
            2: ("pl", True),
        }
    finally:
        server.shutdown()
        server.server_close()
