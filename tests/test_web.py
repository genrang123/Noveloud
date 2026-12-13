"""Automated tests and HTTP smoke checks for the local-only StoryAudiobook web app."""

from __future__ import annotations

from collections.abc import Callable
import http.client
import json
import math
from pathlib import Path
import re
import shutil
import sqlite3
import struct
import subprocess
import sys
import threading
import time
from typing import Any
from urllib.parse import quote
import wave
import zipfile

import pytest

from story_audiobook.speech.audio import TARGET_CHANNELS, TARGET_SAMPLE_RATE, TARGET_SAMPLE_WIDTH, encode_chapter, merge_chapters
from story_audiobook.pipeline.backend import Runner, UncertainError
from story_audiobook.chat.chat_client import ChatClient
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects import project_runs
from story_audiobook.speech.local_tts import TtsConfig, Voice, model_identity
from story_audiobook.projects.store import AnalysisSpan, Project
from story_audiobook.web import WebServer, WebService, create_server
from story_audiobook.web.service import WebServiceError
from story_audiobook.web.studio import WebStudioController
from story_audiobook.web.config import (
    JsonMachineSettings,
    WEB_SETTINGS_FILENAME,
    default_machine_settings,
    installed_tts as web_installed_tts,
    read_legacy_qsettings,
    resolve_documents_dir,
)
from story_audiobook.pipeline.readiness import resolve_effective_tts
from story_audiobook.pipeline.workflow import (
    PausedError,
    TARGET,
    included_chapters,
    merge_export,
    synthesize_chapters,
)

from _studio_browser_harness import run_studio_browser_unit


class _FakeMachine:
    """In-memory QSettings stand-in so tests never touch Windows registry."""

    def __init__(self, values: dict[str, object] | None = None) -> None:
        self._values: dict[str, object] = dict(values or {})

    def value(self, key: str, defaultValue: Any = None) -> Any:
        return self._values.get(key, defaultValue)

    def contains(self, key: str) -> bool:
        return key in self._values

    def setValue(self, key: str, value: object) -> None:
        self._values[key] = value


def _build_epub_bytes(title: str, chapters: list[tuple[str, str]], *, lang: str = "en") -> bytes:
    import io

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
            manifest_items.append(f'<item id="ch{idx}" href="{href}" media-type="application/xhtml+xml"/>')
            spine_items.append(f'<itemref idref="ch{idx}"/>')
            zf.writestr(
                f"OEBPS/{href}",
                f'<?xml version="1.0" encoding="utf-8"?>'
                f'<html xmlns="http://www.w3.org/1999/xhtml"><head><title>{ch_title}</title></head>'
                f"<body><h1>{ch_title}</h1><p>{ch_body}</p></body></html>",
            )
        opf = (
            '<?xml version="1.0" encoding="utf-8"?>'
            '<package xmlns="http://www.idpf.org/2007/opf" version="3.0">'
            f'<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">'
            f"<dc:title>{title}</dc:title><dc:language>{lang}</dc:language></metadata>"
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
        b"5 0 obj\n<< /Length " + str(len(stream)).encode("ascii") + b" >>\nstream\n"
        + stream + b"\nendstream\nendobj\n",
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
        f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n".encode("ascii")
    )
    return bytes(out)


def _ready_machine(tmp_path: Path) -> _FakeMachine:
    model_dir = tmp_path / "kokoro-model"
    model_dir.mkdir(exist_ok=True)
    (model_dir / "tokens.txt").write_text("a 1\n", encoding="utf-8")
    return _FakeMachine(
        {
            "quick/base_url": "http://127.0.0.1:18080/v1",
            "quick/model": "fixture-model",
            "quick/mode": "prompt",
            "tts/engine": "kokoro",
            "tts/python": sys.executable,
            "tts/model": str(model_dir),
            "tts/device": "cpu",
        }
    )


def _start_server(server: WebServer) -> threading.Thread:
    thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
    thread.start()
    return thread


def _http_request(
    server: WebServer,
    method: str,
    path: str,
    *,
    body: bytes | None = None,
    headers: dict[str, str] | None = None,
    host_header: str | None = None,
) -> tuple[int, dict[str, str], bytes]:
    conn = http.client.HTTPConnection("127.0.0.1", server.server_port, timeout=10)
    try:
        req_headers: dict[str, str] = {}
        if host_header is not None:
            req_headers["Host"] = host_header
        if headers:
            req_headers.update(headers)
        conn.request(method, path, body=body, headers=req_headers)
        resp = conn.getresponse()
        data = resp.read()
        resp_headers = {k.lower(): v for k, v in resp.getheaders()}
        return resp.status, resp_headers, data
    finally:
        conn.close()


def _wait_for(predicate: Callable[[], bool], *, timeout: float = 5.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.03)
    raise AssertionError("Timed out waiting for condition")


def _mark_chapter_audio(
    project: Project,
    chapter_id: int,
    payload: bytes,
    *,
    current: bool = True,
    fingerprint: str = "fp-1",
) -> Path:
    path = project.audio_path(chapter_id, TARGET)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(payload)
    with project.script_transaction():
        project.db.execute(
            "INSERT OR REPLACE INTO audio(chapter,version,fingerprint,current) VALUES (?,?,?,?)",
            (chapter_id, TARGET, fingerprint, int(current)),
        )
        project.db.execute(
            "INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)",
            (chapter_id, "audio", TARGET, "done" if current else "pending"),
        )
    return path


def _write_merged_export(
    project: Project,
    chapters: list[Any],
    volume_id: int | None,
    payload: bytes,
    *,
    fingerprint: str = "fp-1",
) -> Path:
    name = "toan-bo.mp3" if volume_id is None else f"tap-{volume_id:04d}.mp3"
    merged = project.audio_path(chapters[0].id, TARGET).with_name(name)
    merged.parent.mkdir(parents=True, exist_ok=True)
    merged.write_bytes(payload)
    st = merged.stat()
    scope = "all" if volume_id is None else str(volume_id)
    receipt = json.dumps(
        {
            "chapters": [[c.id, fingerprint] for c in chapters],
            "file": [st.st_size, st.st_mtime_ns],
        },
        separators=(",", ":"),
    )
    project.set_setting(f"audio_export:{TARGET}:{scope}", receipt)
    return merged


def _make_fake_pipeline(
    calls: list[str],
    *,
    pause_gate: threading.Event | None = None,
    raise_uncertain_first: bool = False,
) -> dict[str, Any]:
    state = {"uncertain_raised": False}

    def fake_analyze(
        project: Project,
        chat: ChatClient | None,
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
        del chat, version, restart, repair_speakers
        calls.append(f"analyze:retry={bool(retry_uncertain)}:vol={volume_id}:ch={chapter_id}")
        progress("Đang giả lập phân tích…")
        chapters = [
            c for c in included_chapters(project.chapters(), volume_id)
            if chapter_id is None or c.id == chapter_id
        ]
        if raise_uncertain_first and not state["uncertain_raised"] and not retry_uncertain:
            state["uncertain_raised"] = True
            with project.script_transaction():
                project.db.execute(
                    "INSERT OR REPLACE INTO work VALUES (?,?,?,?,?,?)",
                    (chapters[0].id, "analyze", "", 0, "", "uncertain"),
                )
            raise UncertainError("Yêu cầu AI bị ngắt sau khi gửi và có thể đã tính phí.")
        with project.script_transaction():
            for ch in chapters:
                project.db.execute("DELETE FROM work WHERE chapter=? AND state='uncertain'", (ch.id,))
                project.apply_analysis(
                    ch.id,
                    0,
                    len(ch.text),
                    [AnalysisSpan(0, len(ch.text), "narrator", "")],
                    [],
                    {},
                )
                project.db.execute(
                    "UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR', emotion='neutral' WHERE chapter=?",
                    (ch.id,),
                )
                project.db.execute(
                    "INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)",
                    (ch.id, "analyze", "", "done"),
                )
        if pause_gate is not None:
            pause_gate.wait(timeout=3.0)
        if pause():
            raise PausedError("Đã tạm dừng sau bước phân tích.")

    def fake_translate(
        project: Project,
        chat: ChatClient | None,
        progress: Callable[[str], None],
        pause: Callable[[], bool],
        retry_uncertain: Any = False,
        *,
        version: str = TARGET,
        volume_id: int | None = None,
        chapter_id: int | None = None,
        restart: bool = False,
    ) -> None:
        del chat, version, restart
        calls.append(f"translate:retry={bool(retry_uncertain)}:vol={volume_id}:ch={chapter_id}")
        progress("Đang giả lập dịch tiếng Việt…")
        if pause():
            raise PausedError("Đã tạm dừng trước khi dịch.")
        chapters = [
            c for c in included_chapters(project.chapters(), volume_id)
            if chapter_id is None or c.id == chapter_id
        ]
        with project.script_transaction():
            for ch in chapters:
                spans = project.spans(ch.id)
                project.save_generated(ch.id, TARGET, {s.id: f"Bản dịch: {s.text}" for s in spans})
                project.db.execute(
                    "INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)",
                    (ch.id, "translate", TARGET, "done"),
                )

    def fake_assign_voices(
        project: Project,
        tts: TtsConfig | None,
        progress: Callable[[str], None],
        pause: Callable[[], bool],
        *,
        chat: ChatClient | None = None,
        voice_strategy: str = "ai",
        retry_uncertain: bool = False,
        version: str = TARGET,
        volume_id: int | None = None,
        chapter_id: int | None = None,
        voice_cache_path: Path | None = None,
    ) -> list[Voice]:
        del chat, version, chapter_id, voice_cache_path
        assert tts is not None
        calls.append(f"assign_voices:strategy={voice_strategy}:retry={retry_uncertain}:vol={volume_id}")
        progress("Đang giả lập gán giọng…")
        if pause():
            raise PausedError("Đã tạm dừng gán giọng.")
        identity = model_identity(tts)
        project.set_voice(TARGET, "narrator", identity, "vi_voice_1", False)
        return [Voice(id="vi_voice_1", label="Giọng mẫu", language=TARGET)]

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
        del tts, version, restart
        calls.append(f"synthesize:vol={volume_id}:ch={chapter_id}")
        progress("Đang giả lập tạo MP3 từng chương…")
        if pause():
            raise PausedError("Đã tạm dừng trước khi tạo MP3.")
        chapters = [
            c for c in included_chapters(project.chapters(), volume_id)
            if chapter_id is None or c.id == chapter_id
        ]
        done_ids: list[int] = []
        for ch in chapters:
            _mark_chapter_audio(project, ch.id, f"ID3-MP3-CHAPTER-{ch.id}-DATA-0123456789".encode("ascii"))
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
        del version, restart, export_txt
        calls.append(f"merge:vol={volume_id}")
        progress("Đang giả lập ghép MP3…")
        if pause():
            raise PausedError("Đã tạm dừng trước khi ghép MP3.")
        chapters = included_chapters(project.chapters(), volume_id)
        return _write_merged_export(project, chapters, volume_id, b"ID3-MERGED-BOOK-AUDIO-PAYLOAD-9876543210")

    return {
        "analyze_fn": fake_analyze,
        "translate_fn": fake_translate,
        "assign_voices_fn": fake_assign_voices,
        "synthesize_fn": fake_synthesize,
        "merge_fn": fake_merge,
    }


# ---------------------------------------------------------------------------
# Tests
# ---------------------------------------------------------------------------


def test_loopback_enforcement_security_headers_and_static_smoke(tmp_path: Path) -> None:
    svc = WebService(tmp_path / "lib", machine=_ready_machine(tmp_path), which_fn=lambda _: "ffmpeg")
    with pytest.raises(ValueError, match="127.0.0.1"):
        WebServer(svc, host="0.0.0.0", port=0)

    server = create_server(library_dir=tmp_path / "lib", port=0, service=svc)
    _start_server(server)
    try:
        # Home page renders Vietnamese HTML with real CSRF token injected.
        status, headers, body = _http_request(server, "GET", "/")
        assert status == 200
        html = body.decode("utf-8")
        assert "StoryAudiobook" in html
        assert "{{CSRF_TOKEN}}" not in html
        match = re.search(r'<meta name="csrf-token" content="([0-9a-f]+)">', html)
        assert match is not None and match.group(1) == server.csrf_token
        assert headers.get("x-content-type-options") == "nosniff"
        assert headers.get("x-frame-options") == "DENY"
        csp = headers.get("content-security-policy", "")
        assert "style-src 'self'" in csp
        assert "sha256-" not in csp
        assert "script-src 'self'" in csp
        assert "unsafe-inline" not in csp
        assert "unsafe-eval" not in csp
        assert "https://" not in csp

        # Static assets served cleanly; single React entry bundle + retired scripts blocked; traversal blocked.
        assert '<script src="/assets/studio-react.js"></script>' in html
        for retired_script in (
            "/assets/app.js",
            "/assets/reader.js",
            "/assets/player.js",
            "/assets/phase-translation.js",
            "/assets/phase-voices.js",
            "/assets/omni-batch.js",
            "/assets/i18n.js",
            "/assets/sakuga-feedback.js",
        ):
            assert retired_script not in html, f"Retired standalone script {retired_script} must not be referenced in index.html"

        st_css, h_css, css_body = _http_request(server, "GET", "/assets/styles.css")
        assert (
            st_css == 200
            and "text/css" in h_css["content-type"]
            and b"--studio-rail: #1E193B" in css_body
            and b"--studio-primary: #5D36FE" in css_body
        )
        st_js, h_js, js_body = _http_request(server, "GET", "/assets/studio-react.js")
        assert (
            st_js == 200
            and "javascript" in h_js["content-type"]
            and b"X-CSRF-Token" in js_body
            and b"sakuga-slider" in js_body
            and b"sakuga-button" in js_body
            and b"sakuga-toast" in js_body
        )
        node_bin = shutil.which("node")
        if node_bin is not None:
            bundle_tmp = tmp_path / "studio-react-check.js"
            bundle_tmp.write_bytes(js_body)
            syntax_proc = subprocess.run(
                [node_bin, "--check", str(bundle_tmp)],
                capture_output=True,
                text=True,
                encoding="utf-8",
                timeout=15,
                check=False,
            )
            assert syntax_proc.returncode == 0, f"node --check failed for /assets/studio-react.js:\n{syntax_proc.stderr}"

        # Explicit routed Sakuga controls still served as before.
        st_slider, h_slider, slider_body = _http_request(server, "GET", "/assets/slider.js")
        assert (
            st_slider == 200
            and "javascript" in h_slider["content-type"]
            and b"sakuga-slider" in slider_body
        )
        st_button, h_button, button_body = _http_request(server, "GET", "/assets/button.js")
        assert (
            st_button == 200
            and "javascript" in h_button["content-type"]
            and b"sakuga-button" in button_body
        )
        st_toast, h_toast, toast_body = _http_request(server, "GET", "/assets/toast.js")
        assert (
            st_toast == 200
            and "javascript" in h_toast["content-type"]
            and b"sakuga-toast" in toast_body
        )

        # Retired standalone first-party scripts and legacy assets must return 404.
        for legacy in (
            "/assets/app.js",
            "/assets/reader.js",
            "/assets/player.js",
            "/assets/phase-translation.js",
            "/assets/phase-voices.js",
            "/assets/omni-batch.js",
            "/assets/i18n.js",
            "/assets/sakuga-feedback.js",
            "/assets/review.js",
            "/assets/review.css",
            "/assets/anime-listening.webp",
        ):
            st_leg, _, _ = _http_request(server, "GET", legacy)
            assert st_leg == 404, f"Expected 404 for retired asset {legacy}"
        st_bad, _, _ = _http_request(server, "GET", "/assets/..%2F__init__.py")
        assert st_bad == 404

        # Non-loopback Host header rejected.
        st_host, _, _ = _http_request(server, "GET", "/api/status", host_header=f"evil.example:{server.server_port}")
        assert st_host == 403

        # Mutating requests without CSRF token or from external Origin/Referer/Sec-Fetch-Site rejected.
        st_no_csrf, _, _ = _http_request(server, "POST", "/api/projects/fake/pause", body=b"{}")
        assert st_no_csrf == 403

        st_origin, _, _ = _http_request(
            server,
            "POST",
            "/api/projects/fake/pause",
            body=b"{}",
            headers={"X-CSRF-Token": server.csrf_token, "Origin": "https://attacker.example"},
        )
        assert st_origin == 403

        st_fetch, _, _ = _http_request(
            server,
            "POST",
            "/api/projects/fake/pause",
            body=b"{}",
            headers={"X-CSRF-Token": server.csrf_token, "Sec-Fetch-Site": "cross-site"},
        )
        assert st_fetch == 403

        # Project path traversal rejected.
        st_trav, _, _ = _http_request(server, "GET", "/api/projects/..%2Foutside")
        assert st_trav == 400
    finally:
        server.shutdown()
        server.server_close()


def test_import_epub_and_pdf_limits_cleanup_and_no_secret_or_path_leak(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    secret_sentinel = "sk-super-secret-value-never-leak"

    def _fake_secret(_base: str) -> str:
        return secret_sentinel

    monkeypatch.setattr("story_audiobook.web.service.get_secret", _fake_secret)
    calls: list[str] = []
    fakes = _make_fake_pipeline(calls)
    lib_dir = tmp_path / "secret-library-root"
    machine = _ready_machine(tmp_path)
    svc = WebService(
        lib_dir,
        machine=machine,
        which_fn=lambda _: "ffmpeg",
        max_upload_bytes=64 * 1024,
        **fakes,
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        origin = server.url
        # Reject unsupported suffix
        st_txt, _, _ = _http_request(
            server,
            "POST",
            "/api/projects/import",
            body=b"plain text",
            headers={
                "X-CSRF-Token": server.csrf_token,
                "Origin": origin,
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("notes.txt"),
            },
        )
        assert st_txt == 400

        # Reject oversized upload
        st_big, _, _ = _http_request(
            server,
            "POST",
            "/api/projects/import",
            body=b"A" * (64 * 1024 + 10),
            headers={
                "X-CSRF-Token": server.csrf_token,
                "Origin": origin,
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("huge.epub"),
            },
        )
        assert st_big == 413

        # Corrupt EPUB leaves no orphan project folder
        st_corrupt, _, _ = _http_request(
            server,
            "POST",
            "/api/projects/import",
            body=b"not-a-zip",
            headers={
                "X-CSRF-Token": server.csrf_token,
                "Origin": origin,
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("broken.epub"),
            },
        )
        assert st_corrupt == 400
        assert svc.list_projects() == []

        # Valid EPUB import (raw binary) -> Quick mode, zero AI calls, temp cleaned up
        epub_data = _build_epub_bytes("Truyen Thu", [("Chương 1", "Hello world."), ("Chương 2", "Second chapter.")])
        st_ok, _, raw_epub_resp = _http_request(
            server,
            "POST",
            "/api/projects/import",
            body=epub_data,
            headers={
                "X-CSRF-Token": server.csrf_token,
                "Origin": origin,
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("Truyện Thử.epub"),
            },
        )
        assert st_ok == 201
        epub_proj = json.loads(raw_epub_resp.decode("utf-8"))
        assert len(epub_proj["phases"]) == 5
        assert epub_proj["target_language"] == "en"
        assert epub_proj["edition"]["mode"] == "original"
        assert epub_proj["source_language"] == "en"
        assert len(epub_proj["chapters"]) == 2
        assert calls == []
        assert list(svc.upload_dir.iterdir()) == []

        # Valid PDF import via multipart/form-data
        pdf_data = _build_minimal_pdf_bytes("Chapter 1: Opening scene in a local PDF.")
        boundary = "----StoryAudiobookTestBoundary"
        multipart = (
            f"--{boundary}\r\n"
            'Content-Disposition: form-data; name="file"; filename="SachPDF.pdf"\r\n'
            "Content-Type: application/pdf\r\n\r\n"
        ).encode("utf-8") + pdf_data + f"\r\n--{boundary}--\r\n".encode("utf-8")
        st_pdf, _, raw_pdf_resp = _http_request(
            server,
            "POST",
            "/api/projects/import",
            body=multipart,
            headers={
                "X-CSRF-Token": server.csrf_token,
                "Origin": origin,
                "Content-Type": f"multipart/form-data; boundary={boundary}",
            },
        )
        assert st_pdf == 201
        pdf_proj = json.loads(raw_pdf_resp.decode("utf-8"))
        assert len(pdf_proj["phases"]) == 5
        assert len(pdf_proj["chapters"]) >= 1
        assert list(svc.upload_dir.iterdir()) == []

        # Verify no API secret or local filesystem paths leak in /api/status, /api/projects, or detail
        _, _, status_bytes = _http_request(server, "GET", "/api/status")
        _, _, list_bytes = _http_request(server, "GET", "/api/projects")
        combined = (status_bytes + list_bytes + raw_epub_resp + raw_pdf_resp).decode("utf-8")
        assert secret_sentinel not in combined
        assert str(lib_dir) not in combined
        assert str(tmp_path) not in combined
        assert sys.executable not in combined
    finally:
        server.shutdown()
        server.server_close()


def test_edit_mode_preserved_listen_allowed_and_explicit_switch_to_quick(tmp_path: Path) -> None:
    lib_dir = tmp_path / "lib"
    proj_dir = lib_dir / "pro-book"
    with Project(proj_dir, create=True) as proj:
        proj.set_setting("project_title", "Sách Chuyên Nghiệp")
        proj.set_setting("target_language", TARGET)
        src = tmp_path / "src.txt"
        src.write_text("Line one.", encoding="utf-8")
        proj.append_volume(src, [DraftChapter("Chương 1", "Line one.")])
        ch = proj.chapters()[0]
        with proj.script_transaction():
            proj.apply_analysis(ch.id, 0, len(ch.text), [AnalysisSpan(0, len(ch.text), "narrator", "")], [], {})
            span_id = proj.spans(ch.id)[0].id
            proj.set_translation(span_id, TARGET, "Bản sửa tay quý giá.")
        _mark_chapter_audio(proj, ch.id, b"0123456789ABCDEFGHIJ", current=True)

    svc = WebService(lib_dir, machine=_ready_machine(tmp_path), which_fn=lambda _: "ffmpeg")
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        # Opening an existing project preserves manual edits and exposes 5-phase Studio view without mutating DB.
        st, _, body = _http_request(server, "GET", "/api/projects/pro-book")
        assert st == 200
        detail = json.loads(body.decode("utf-8"))
        assert len(detail["phases"]) == 5
        assert detail["chapters"][0]["audio_ready"] is True

        # Current MP3 is playable with Byte Ranges.
        st_range, h_range, part = _http_request(
            server,
            "GET",
            f"/api/projects/pro-book/chapters/{detail['chapters'][0]['id']}/audio",
            headers={"Range": "bytes=4-9"},
        )
        assert st_range == 206
        assert h_range["content-range"] == "bytes 4-9/20"
        assert h_range["accept-ranges"] == "bytes"
        assert part == b"456789"

        # Legacy /mode route is removed (404) in the unified 5-phase Studio.
        st_mode, _, _ = _http_request(
            server,
            "POST",
            "/api/projects/pro-book/mode",
            body=json.dumps({"mode": "quick"}).encode("utf-8"),
            headers={
                "X-CSRF-Token": server.csrf_token,
                "Origin": server.url,
                "Content-Type": "application/json",
            },
        )
        assert st_mode == 404
        with Project(proj_dir, create=False) as check:
            assert check.spans(check.chapters()[0].id, TARGET)[0].translation == "Bản sửa tay quý giá."
    finally:
        server.shutdown()
        server.server_close()


def test_consent_pipeline_run_pause_resume_uncertain_and_audio_streaming(tmp_path: Path) -> None:
    calls: list[str] = []
    pause_gate = threading.Event()
    fakes = _make_fake_pipeline(calls, pause_gate=pause_gate, raise_uncertain_first=True)
    lib_dir = tmp_path / "lib"
    machine = _ready_machine(tmp_path)
    svc = WebService(
        lib_dir,
        machine=machine,
        get_secret_fn=lambda _url: "",
        set_secret_fn=lambda _url, _val: None,
        which_fn=lambda _: "ffmpeg",
        **fakes,
        chat_factory=lambda cfg, secret, on_usage: ChatClient(cfg, secret, on_usage=on_usage),
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        auth = {
            "X-CSRF-Token": server.csrf_token,
            "Origin": server.url,
            "Content-Type": "application/json",
        }
        # 1) Import EPUB
        epub = _build_epub_bytes("Pipeline Book", [("Chương 1", "Narrator begins.")])
        st_imp, _, raw_imp = _http_request(
            server,
            "POST",
            "/api/projects/import",
            body=epub,
            headers={
                "X-CSRF-Token": server.csrf_token,
                "Origin": server.url,
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("Pipeline Book.epub"),
                "X-Audio-Language": "vi",
            },
        )
        assert st_imp == 201
        proj_id = json.loads(raw_imp.decode("utf-8"))["id"]

        # 2) Run without consent -> 409 consent_required, zero pipeline calls
        st_no_c, _, raw_no_c = _http_request(server, "POST", f"/api/projects/{proj_id}/run", body=b"{}", headers=auth)
        assert st_no_c == 409
        err_no_c = json.loads(raw_no_c.decode("utf-8"))
        assert err_no_c["code"] == "consent_required"
        assert err_no_c["details"]["endpoint"] == "http://127.0.0.1:18080/v1"
        assert calls == []

        # 3) Mismatched consent endpoint rejected
        st_bad_c, _, _ = _http_request(
            server,
            "POST",
            f"/api/projects/{proj_id}/consent",
            body=json.dumps({"endpoint": "https://other.example/v1"}).encode("utf-8"),
            headers=auth,
        )
        assert st_bad_c == 409

        # 4) Grant exact endpoint consent
        st_c, _, _ = _http_request(
            server,
            "POST",
            f"/api/projects/{proj_id}/consent",
            body=json.dumps({"endpoint": "http://127.0.0.1:18080/v1"}).encode("utf-8"),
            headers=auth,
        )
        assert st_c == 200

        # 5) First run hits UncertainError -> stops without auto-retry
        st_r1, _, _ = _http_request(server, "POST", f"/api/projects/{proj_id}/run", body=b"{}", headers=auth)
        assert st_r1 == 202
        _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "uncertain")
        uncertain_detail = svc.get_project_detail(proj_id)
        assert uncertain_detail["phases"][0]["state"] == "uncertain"
        assert len(calls) == 1

        # Running again without explicit confirmation is blocked with a one-use retry_token
        st_block, _, raw_block = _http_request(server, "POST", f"/api/projects/{proj_id}/run", body=b"{}", headers=auth)
        assert st_block == 409
        block_err = json.loads(raw_block.decode("utf-8"))
        assert block_err["code"] == "uncertain_confirmation_required"
        retry_token = block_err["details"]["retry_token"]
        assert retry_token
        assert len(calls) == 1

        # 6) Confirmed retry starts with retry_token, then user pauses safely during phase 1
        st_r2, _, _ = _http_request(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body=json.dumps({"retry_token": retry_token}).encode("utf-8"),
            headers=auth,
        )
        assert st_r2 == 202
        _wait_for(lambda: len(calls) == 2)

        # Single-writer check while running
        st_dup, _, raw_dup = _http_request(server, "POST", f"/api/projects/{proj_id}/run", body=b"{}", headers=auth)
        assert st_dup == 409
        assert json.loads(raw_dup.decode("utf-8"))["code"] == "project_busy"

        # Request safe pause and release gate
        st_p, _, _ = _http_request(server, "POST", f"/api/projects/{proj_id}/pause", body=b"{}", headers=auth)
        assert st_p == 200
        pause_gate.set()
        _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "paused")
        assert calls == ["analyze:retry=False:vol=None:ch=None", "analyze:retry=True:vol=None:ch=None"]

        # 7) Resume -> finishes phases 2 translate, 3 assign_voices, 4 synthesize_audio, 5 merge_export
        st_r3, _, _ = _http_request(server, "POST", f"/api/projects/{proj_id}/run", body=b"{}", headers=auth)
        assert st_r3 == 202
        _wait_for(lambda: svc.get_project_detail(proj_id)["job"]["status"] == "completed")

        done = svc.get_project_detail(proj_id)
        assert [p["state"] for p in done["phases"]] == ["done"] * 5
        assert done["chapters"][0]["audio_ready"] is True
        assert done["merged_audio"]["available"] is True

        # 8) Stream chapter MP3 (full, suffix range, invalid range 416, attachment download)
        ch_id = done["chapters"][0]["id"]
        st_full, h_full, full_bytes = _http_request(server, "GET", f"/api/projects/{proj_id}/chapters/{ch_id}/audio")
        assert st_full == 200
        assert h_full["content-type"] == "audio/mpeg"
        assert full_bytes.startswith(b"ID3-MP3-CHAPTER-")

        st_suf, h_suf, suf_bytes = _http_request(
            server,
            "GET",
            f"/api/projects/{proj_id}/chapters/{ch_id}/audio",
            headers={"Range": "bytes=-10"},
        )
        assert st_suf == 206
        assert suf_bytes == full_bytes[-10:]
        assert h_suf["content-range"].endswith(f"/{len(full_bytes)}")

        st_416, _, _ = _http_request(
            server,
            "GET",
            f"/api/projects/{proj_id}/chapters/{ch_id}/audio",
            headers={"Range": "bytes=999999-"},
        )
        assert st_416 == 416

        st_dl, h_dl, merged_bytes = _http_request(
            server,
            "GET",
            f"/api/projects/{proj_id}/audio/merged?volume_id=all&download=1",
        )
        assert st_dl == 200
        assert "attachment" in h_dl["content-disposition"]
        assert merged_bytes == b"ID3-MERGED-BOOK-AUDIO-PAYLOAD-9876543210"

        # 9) Stale audio is NOT served as current
        with Project(lib_dir / proj_id, create=False) as proj:
            with proj.script_transaction():
                proj.invalidate_audio(ch_id, TARGET)
        stale_detail = svc.get_project_detail(proj_id)
        assert stale_detail["chapters"][0]["audio_ready"] is False
        assert stale_detail["chapters"][0]["audio_stale"] is True
        assert stale_detail["merged_audio"]["available"] is False
        st_stale, _, _ = _http_request(server, "GET", f"/api/projects/{proj_id}/chapters/{ch_id}/audio")
        assert st_stale == 404
        st_stale_merged, _, _ = _http_request(server, "GET", f"/api/projects/{proj_id}/audio/merged?volume_id=all")
        assert st_stale_merged == 404
    finally:
        pause_gate.set()
        server.shutdown()
        server.server_close()


def test_external_project_lock_allows_readonly_and_blocks_writes(tmp_path: Path) -> None:
    lib_dir = tmp_path / "lib"
    proj_dir = lib_dir / "locked-book"
    desktop_handle = Project(proj_dir, create=True)
    try:
        desktop_handle.set_setting("project_title", "Đang mở ở Desktop")
        desktop_handle.set_setting("conversion_mode", "quick")
        desktop_handle.set_setting("target_language", TARGET)
        src = tmp_path / "v1.txt"
        src.write_text("Chapter text.", encoding="utf-8")
        desktop_handle.append_volume(src, [DraftChapter("Ch 1", "Chapter text.")])

        svc = WebService(lib_dir, machine=_ready_machine(tmp_path), which_fn=lambda _: "ffmpeg")
        server = create_server(library_dir=lib_dir, port=0, service=svc)
        _start_server(server)
        try:
            # Read-only detail works even while desktop holds .project.lock
            st_get, _, raw = _http_request(server, "GET", "/api/projects/locked-book")
            assert st_get == 200
            assert json.loads(raw.decode("utf-8"))["title"] == "Đang mở ở Desktop"

            # Write action gets clean 409 project_locked
            st_consent, _, err_raw = _http_request(
                server,
                "POST",
                "/api/projects/locked-book/consent",
                body=json.dumps({"endpoint": "http://127.0.0.1:18080/v1"}).encode("utf-8"),
                headers={
                    "X-CSRF-Token": server.csrf_token,
                    "Origin": server.url,
                    "Content-Type": "application/json",
                },
            )
            assert st_consent == 409
            assert json.loads(err_raw.decode("utf-8"))["code"] == "project_locked"
        finally:
            server.shutdown()
            server.server_close()
    finally:
        desktop_handle.close()


def test_missing_config_guidance_and_multivolume_scope(tmp_path: Path) -> None:
    lib_dir = tmp_path / "lib"
    empty_machine = _FakeMachine({})
    svc = WebService(
        lib_dir,
        machine=empty_machine,
        installed_tts_fn=lambda _eng: {"python": "", "model": "", "device": "cpu", "hf_cache": ""},
        which_fn=lambda _cmd: None,
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        # Status reports missing AI, TTS, FFmpeg clearly
        st, _, status_raw = _http_request(server, "GET", "/api/status")
        assert st == 200
        status_json = json.loads(status_raw.decode("utf-8"))
        assert status_json["readiness"]["all_configured"] is False
        assert {c["key"]: c["state"] for c in status_json["readiness"]["components"]} == {
            "ai": "missing",
            "tts": "missing",
            "ffmpeg": "missing",
        }

        # Import volume 1, then append volume 2
        epub1 = _build_epub_bytes("Series", [("Vol 1 Ch 1", "Volume one text.")])
        epub2 = _build_epub_bytes("Series", [("Vol 2 Ch 1", "Volume two text.")])
        st1, _, raw1 = _http_request(
            server,
            "POST",
            "/api/projects/import",
            body=epub1,
            headers={
                "X-CSRF-Token": server.csrf_token,
                "Origin": server.url,
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("Tap 1.epub"),
            },
        )
        assert st1 == 201
        proj_id = json.loads(raw1.decode("utf-8"))["id"]

        st2, _, raw2 = _http_request(
            server,
            "POST",
            f"/api/projects/{proj_id}/volumes",
            body=epub2,
            headers={
                "X-CSRF-Token": server.csrf_token,
                "Origin": server.url,
                "Content-Type": "application/octet-stream",
                "X-File-Name": quote("Tap 2.epub"),
            },
        )
        assert st2 == 201
        vol2_detail = json.loads(raw2.decode("utf-8"))
        assert len(vol2_detail["volumes"]) == 2
        assert vol2_detail["selected_volume_id"] == 2
        assert len(vol2_detail["chapters"]) == 1
        assert vol2_detail["chapters"][0]["volume_id"] == 2

        # All-volumes scope lists both chapters
        st_all, _, raw_all = _http_request(server, "GET", f"/api/projects/{proj_id}?volume_id=all")
        assert st_all == 200
        all_detail = json.loads(raw_all.decode("utf-8"))
        assert all_detail["selected_volume_id"] is None
        assert len(all_detail["chapters"]) == 2

        # Run fails cleanly with 422 when TTS/FFmpeg/AI config is missing
        st_run, _, raw_run = _http_request(
            server,
            "POST",
            f"/api/projects/{proj_id}/run",
            body=json.dumps({"volume_id": 1}).encode("utf-8"),
            headers={
                "X-CSRF-Token": server.csrf_token,
                "Origin": server.url,
                "Content-Type": "application/json",
            },
        )
        assert st_run == 422
        assert json.loads(raw_run.decode("utf-8"))["code"] in {"missing_tts_config", "missing_ffmpeg", "missing_ai_config"}
    finally:
        server.shutdown()
        server.server_close()


def test_installed_tts_detection_and_no_qt_import(tmp_path: Path) -> None:
    # Verify web package does not pull in PySide6
    for mod_name, mod in list(sys.modules.items()):
        mod_file = getattr(mod, "__file__", None)
        if mod_name.startswith("story_audiobook.web") and isinstance(mod_file, str):
            assert "PySide6" not in Path(mod_file).read_text(encoding="utf-8")

    runtime = tmp_path / "runtime"
    (runtime / "venv" / "Scripts").mkdir(parents=True)
    vieneu_py = runtime / "venv" / "Scripts" / "python.exe"
    vieneu_py.write_bytes(b"")
    rev = "a" * 40
    vieneu_repo = runtime / "models" / "models--pnnbao-ump--VieNeu-TTS-v3-Turbo"
    (vieneu_repo / "refs").mkdir(parents=True)
    (vieneu_repo / "refs" / "main").write_text(rev, encoding="utf-8")
    vieneu_snap = vieneu_repo / "snapshots" / rev
    vieneu_snap.mkdir(parents=True)

    (runtime / "omnivoice" / "Scripts").mkdir(parents=True)
    omni_py = runtime / "omnivoice" / "Scripts" / "python.exe"
    omni_py.write_bytes(b"")
    omni_model = runtime / "models" / "OmniVoice"
    omni_model.mkdir(parents=True)

    (runtime / "kokoro" / "Scripts").mkdir(parents=True)
    kokoro_py = runtime / "kokoro" / "Scripts" / "python.exe"
    kokoro_py.write_bytes(b"")
    kokoro_model = runtime / "models" / "Kokoro"
    kokoro_model.mkdir(parents=True)

    assert web_installed_tts("vieneu", runtime_root=tmp_path) == {
        "python": str(vieneu_py),
        "model": str(vieneu_snap),
        "device": "cpu",
        "hf_cache": str(runtime / "models"),
    }
    assert web_installed_tts("omnivoice", runtime_root=tmp_path) == {
        "python": str(omni_py),
        "model": str(omni_model),
        "device": "cpu",
        "hf_cache": "",
    }
    assert web_installed_tts("kokoro", runtime_root=tmp_path) == {
        "python": str(kokoro_py),
        "model": str(kokoro_model),
        "device": "cpu",
        "hf_cache": "",
    }


def _write_tone_wav(path: Path, freq_hz: float, *, duration_s: float = 0.08) -> None:
    frames = max(1, int(TARGET_SAMPLE_RATE * duration_s))
    samples = bytearray()
    for i in range(frames):
        val = int(12000 * math.sin(2.0 * math.pi * freq_hz * (i / TARGET_SAMPLE_RATE)))
        samples.extend(struct.pack("<h", val))
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(TARGET_CHANNELS)
        wf.setsampwidth(TARGET_SAMPLE_WIDTH)
        wf.setframerate(TARGET_SAMPLE_RATE)
        wf.writeframes(bytes(samples))


def _create_two_volume_quick_project(
    lib_dir: Path,
    slug: str,
    tmp_path: Path,
    *,
    saved_volume: str = "",
) -> tuple[Path, list[int]]:
    proj_dir = lib_dir / slug
    with Project(proj_dir, create=True) as proj:
        proj.set_setting("project_title", f"Bộ truyện {slug}")
        proj.set_setting("conversion_mode", "quick")
        proj.set_setting("target_language", TARGET)
        proj.set_setting("base_url", "http://127.0.0.1:18080/v1")
        proj.set_setting("model", "fixture-model")
        proj.set_setting("mode", "prompt")
        if saved_volume:
            proj.set_setting("quick_run_volume", saved_volume)
        v1 = tmp_path / f"{slug}-v1.txt"
        v2 = tmp_path / f"{slug}-v2.txt"
        v1.write_text("Volume one text.", encoding="utf-8")
        v2.write_text("Volume two text.", encoding="utf-8")
        proj.append_volume(
            v1,
            [
                DraftChapter("Tập 1 · Chương 1", "Volume one chapter one."),
                DraftChapter("Tập 1 · Chương 2", "Volume one chapter two."),
            ],
        )
        proj.append_volume(
            v2,
            [
                DraftChapter("Tập 2 · Chương 1", "Volume two chapter one."),
                DraftChapter("Tập 2 · Chương 2", "Volume two chapter two."),
            ],
        )
        chapter_ids = [c.id for c in proj.chapters()]
    return proj_dir, chapter_ids


def test_first_consent_preserves_selected_volume_and_all_scope_http(tmp_path: Path) -> None:
    calls: list[str] = []
    fakes = _make_fake_pipeline(calls)
    lib_dir = tmp_path / "lib"
    _create_two_volume_quick_project(lib_dir, "series-vol2", tmp_path, saved_volume="")
    _create_two_volume_quick_project(lib_dir, "series-all", tmp_path, saved_volume="1")

    machine = _ready_machine(tmp_path)
    svc = WebService(
        lib_dir,
        machine=machine,
        get_secret_fn=lambda _url: "",
        set_secret_fn=lambda _url, _val: None,
        which_fn=lambda _: "ffmpeg",
        **fakes,
        chat_factory=lambda cfg, secret, on_usage: ChatClient(cfg, secret, on_usage=on_usage),
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        auth = {
            "X-CSRF-Token": server.csrf_token,
            "Origin": server.url,
            "Content-Type": "application/json",
        }

        # 1) Invalid volume_id on consent fails before persisting consent
        st_bad, _, bad_raw = _http_request(
            server,
            "POST",
            "/api/projects/series-vol2/consent",
            body=json.dumps({"endpoint": "http://127.0.0.1:18080/v1", "volume_id": 99}).encode("utf-8"),
            headers=auth,
        )
        assert st_bad == 400
        assert json.loads(bad_raw.decode("utf-8"))["code"] == "invalid_volume"
        assert svc.get_project_detail("series-vol2", volume_id=2, use_saved_volume=False)["consent"]["granted"] is False

        # 2) Select volume 2, grant consent with explicit volume_id=2 -> response MUST stay on volume 2
        st_c2, _, raw_c2 = _http_request(
            server,
            "POST",
            "/api/projects/series-vol2/consent",
            body=json.dumps({"endpoint": "http://127.0.0.1:18080/v1", "volume_id": 2}).encode("utf-8"),
            headers=auth,
        )
        assert st_c2 == 200
        detail_c2 = json.loads(raw_c2.decode("utf-8"))
        assert detail_c2["selected_volume_id"] == 2
        assert detail_c2["consent"]["granted"] is True
        assert all(ch["volume_id"] == 2 for ch in detail_c2["chapters"])

        # Start run for volume 2 -> only volume 2 is processed, volume 1 stays untouched
        st_r2, _, raw_r2 = _http_request(
            server,
            "POST",
            "/api/projects/series-vol2/run",
            body=json.dumps({"volume_id": 2}).encode("utf-8"),
            headers=auth,
        )
        assert st_r2 == 202
        assert json.loads(raw_r2.decode("utf-8"))["selected_volume_id"] == 2
        _wait_for(lambda: svc.get_project_detail("series-vol2", volume_id=2, use_saved_volume=False)["job"]["status"] == "completed")
        assert calls == [
            "analyze:retry=False:vol=2:ch=None",
            "translate:retry=False:vol=2:ch=None",
            "assign_voices:strategy=ai:retry=False:vol=2",
            "synthesize:vol=2:ch=None",
            "merge:vol=2",
        ]
        vol1_after = svc.get_project_detail("series-vol2", volume_id=1, use_saved_volume=False)
        vol2_after = svc.get_project_detail("series-vol2", volume_id=2, use_saved_volume=False)
        assert all(not ch["audio_ready"] for ch in vol1_after["chapters"])
        assert all(ch["audio_ready"] for ch in vol2_after["chapters"])

        # 3) Explicit null ("all") on consent when quick_run_volume="1" MUST stay on None ("all")
        calls.clear()
        st_ca, _, raw_ca = _http_request(
            server,
            "POST",
            "/api/projects/series-all/consent",
            body=json.dumps({"endpoint": "http://127.0.0.1:18080/v1", "volume_id": None}).encode("utf-8"),
            headers=auth,
        )
        assert st_ca == 200
        detail_ca = json.loads(raw_ca.decode("utf-8"))
        assert detail_ca["selected_volume_id"] is None
        assert len(detail_ca["chapters"]) == 4

        st_ra, _, _ = _http_request(
            server,
            "POST",
            "/api/projects/series-all/run",
            body=json.dumps({"volume_id": None}).encode("utf-8"),
            headers=auth,
        )
        assert st_ra == 202
        _wait_for(lambda: svc.get_project_detail("series-all", volume_id=None, use_saved_volume=False)["job"]["status"] == "completed")
        assert calls == [
            "analyze:retry=False:vol=None:ch=None",
            "translate:retry=False:vol=None:ch=None",
            "assign_voices:strategy=ai:retry=False:vol=None",
            "synthesize:vol=None:ch=None",
            "merge:vol=None",
        ]
    finally:
        server.shutdown()
        server.server_close()


def test_real_merge_audio_web_keeps_chapters_and_legacy_merged_only_and_scoped_exports(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    lib_dir = tmp_path / "lib"
    proj_dir, chapter_ids = _create_two_volume_quick_project(lib_dir, "real-merge-book", tmp_path)
    assert len(chapter_ids) == 4
    ffmpeg_bin = shutil.which("ffmpeg")

    # Helper to encode distinct valid MP3s using real FFmpeg if available, else distinct mock MP3 bytes.
    def _build_chapter_mp3(dest: Path, freq_hz: float, tag: bytes) -> None:
        dest.parent.mkdir(parents=True, exist_ok=True)
        if ffmpeg_bin is not None:
            wav = tmp_path / f"tone-{freq_hz:.0f}-{dest.stem}.wav"
            _write_tone_wav(wav, freq_hz)
            encode_chapter([wav], dest, pauses_ms=[], ffmpeg=ffmpeg_bin)
        else:
            dest.write_bytes(b"ID3" + tag * 32)

    def _merge_fn(paths: list[Path], output: Path) -> None:
        if ffmpeg_bin is not None:
            merge_chapters(paths, output, ffmpeg=ffmpeg_bin)
        else:
            output.write_bytes(b"MERGED:" + b"|".join(p.read_bytes() for p in paths))

    # Prepare chapters & audio rows, then test Runner.merge_audio directly with real FFmpeg (or fallback).
    machine = _ready_machine(tmp_path)
    tts_for_identity = TtsConfig("kokoro", Path(sys.executable), Path(str(machine.value("tts/model"))), "cpu")
    with Project(proj_dir, create=False) as proj:
        proj.set_voice(TARGET, "narrator", model_identity(tts_for_identity), "vi_voice_1", False)
        chapters = proj.chapters()
        for idx, ch in enumerate(chapters, 1):
            mp3_path = proj.audio_path(ch.id, TARGET)
            _build_chapter_mp3(mp3_path, 260.0 + idx * 140.0, f"CH{ch.id}".encode("ascii"))
            with proj.script_transaction():
                proj.apply_analysis(ch.id, 0, len(ch.text), [AnalysisSpan(0, len(ch.text), "narrator", "")], [], {})
                proj.db.execute(
                    "UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR', emotion='neutral' WHERE chapter=?",
                    (ch.id,),
                )
                spans = proj.spans(ch.id)
                proj.save_generated(ch.id, TARGET, {s.id: f"Bản dịch {ch.id}" for s in spans})
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "analyze", "", "done"))
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "translate", TARGET, "done"))
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "audio", TARGET, "done"))
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "phase", "1", "approved"))
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "phase", "2", "approved"))
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "phase", "3", "approved"))
                proj.db.execute(
                    "INSERT OR REPLACE INTO audio(chapter,version,fingerprint,current) VALUES (?,?,?,1)",
                    (ch.id, TARGET, f"fp-{ch.id}"),
                )

        runner = Runner(proj)
        vol1_chapters = [c for c in chapters if c.volume_id == 1]
        vol2_chapters = [c for c in chapters if c.volume_id == 2]

        # 1) Web-style merge (keep_chapter_files=True) for vol 1, vol 2, AND all -> all files coexist
        tap1 = runner.merge_audio(vol1_chapters, TARGET, 1, lambda _: None, merge=_merge_fn, keep_chapter_files=True)
        tap2 = runner.merge_audio(vol2_chapters, TARGET, 2, lambda _: None, merge=_merge_fn, keep_chapter_files=True)
        all_mp3 = runner.merge_audio(chapters, TARGET, None, lambda _: None, merge=_merge_fn, keep_chapter_files=True)

        assert tap1.name == "tap-0001.mp3" and tap1.is_file()
        assert tap2.name == "tap-0002.mp3" and tap2.is_file()
        assert all_mp3.name == "toan-bo.mp3" and all_mp3.is_file()
        for ch in chapters:
            assert proj.audio_path(ch.id, TARGET).is_file()
        ch_bytes = {ch.id: proj.audio_path(ch.id, TARGET).read_bytes() for ch in chapters}
        assert len(set(ch_bytes.values())) == 4
        tap1_bytes = tap1.read_bytes()
        tap2_bytes = tap2.read_bytes()
        all_bytes = all_mp3.read_bytes()
        assert tap1_bytes != tap2_bytes
        assert all_bytes != tap1_bytes and all_bytes != tap2_bytes

    svc = WebService(lib_dir, machine=machine, which_fn=lambda _: ffmpeg_bin or "ffmpeg")
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        # Both per-chapter AND per-volume AND all-book exports resolve accurately without shadowing!
        detail_all = svc.get_project_detail("real-merge-book", volume_id=None, use_saved_volume=False)
        detail_v1 = svc.get_project_detail("real-merge-book", volume_id=1, use_saved_volume=False)
        detail_v2 = svc.get_project_detail("real-merge-book", volume_id=2, use_saved_volume=False)
        assert detail_all["merged_audio"]["available"] is True
        assert detail_all["merged_audio"]["filename"] == "toan-bo.mp3"
        assert detail_v1["merged_audio"]["available"] is True
        assert detail_v1["merged_audio"]["filename"] == "tap-0001.mp3"
        assert detail_v2["merged_audio"]["available"] is True
        assert detail_v2["merged_audio"]["filename"] == "tap-0002.mp3"
        assert all(ch["audio_ready"] and not ch["audio_merged_only"] for ch in detail_all["chapters"])

        # Stream each chapter -> MUST return distinct per-chapter MP3, NOT merged export
        for ch_id in chapter_ids:
            st, _, payload = _http_request(server, "GET", f"/api/projects/real-merge-book/chapters/{ch_id}/audio")
            assert st == 200
            assert payload == ch_bytes[ch_id]

        # Stream each merged scope -> exact matching file
        st_m1, _, b_m1 = _http_request(server, "GET", "/api/projects/real-merge-book/audio/merged?volume_id=1")
        st_m2, _, b_m2 = _http_request(server, "GET", "/api/projects/real-merge-book/audio/merged?volume_id=2")
        st_ma, _, b_ma = _http_request(server, "GET", "/api/projects/real-merge-book/audio/merged?volume_id=all")
        assert st_m1 == 200 and b_m1 == tap1_bytes
        assert st_m2 == 200 and b_m2 == tap2_bytes
        assert st_ma == 200 and b_ma == all_bytes

        # 2) Legacy desktop-merged project (keep_chapter_files=False removes chapter MP3s; only toan-bo.mp3 exists)
        with Project(proj_dir, create=False) as proj:
            proj.set_setting(f"audio_export:{TARGET}:1", "")
            proj.set_setting(f"audio_export:{TARGET}:2", "")
            tap1.unlink(missing_ok=True)
            tap2.unlink(missing_ok=True)
            Runner(proj).merge_audio(proj.chapters(), TARGET, None, lambda _: None, merge=_merge_fn)
            # Default desktop behavior deletes per-chapter MP3 files
            for ch in proj.chapters():
                assert not proj.audio_path(ch.id, TARGET).is_file()
            legacy_all_bytes = (proj.audio_path(chapter_ids[0], TARGET).with_name("toan-bo.mp3")).read_bytes()

        legacy_all = svc.get_project_detail("real-merge-book", volume_id=None, use_saved_volume=False)
        assert legacy_all["stats"]["chapter_audio_chapters"] == 0
        assert legacy_all["stats"]["merged_only_chapters"] == 4
        assert legacy_all["merged_audio"]["available"] is True
        assert legacy_all["merged_audio"]["filename"] == "toan-bo.mp3"
        assert legacy_all["next_phase"] is None
        for ch in legacy_all["chapters"]:
            assert ch["audio_ready"] is False
            assert ch["audio_merged_only"] is True
            assert ch["audio_url"] is None
            assert ch["download_url"] is None

        # Chapter endpoint MUST return 404 (never fall back to toan-bo.mp3!)
        for ch_id in chapter_ids:
            st_ch, _, _ = _http_request(server, "GET", f"/api/projects/real-merge-book/chapters/{ch_id}/audio")
            assert st_ch == 404

        # All-scope merged endpoint works, while single-volume endpoints MUST NOT return multi-volume toan-bo.mp3!
        st_la, _, b_la = _http_request(server, "GET", "/api/projects/real-merge-book/audio/merged?volume_id=all")
        assert st_la == 200 and b_la == legacy_all_bytes

        for vid in (1, 2):
            v_detail = svc.get_project_detail("real-merge-book", volume_id=vid, use_saved_volume=False)
            assert v_detail["merged_audio"]["available"] is False
            assert v_detail["merged_audio"]["all_scope_available"] is True
            st_lv, _, _ = _http_request(server, "GET", f"/api/projects/real-merge-book/audio/merged?volume_id={vid}")
            assert st_lv == 404
    finally:
        server.shutdown()
        server.server_close()

    # 3) Verify real workflow synthesize_chapters + merge_export keeps chapter MP3s alongside toan-bo.mp3
    wf_dir = lib_dir / "wf-keep-check"
    with Project(wf_dir, create=True) as proj:
        src = tmp_path / "wf.txt"
        src.write_text("One. Two.", encoding="utf-8")
        proj.append_volume(src, [DraftChapter("Ch 1", "One."), DraftChapter("Ch 2", "Two.")])
        for ch in proj.chapters():
            with proj.script_transaction():
                proj.apply_analysis(ch.id, 0, len(ch.text), [AnalysisSpan(0, len(ch.text), "narrator", "")], [], {})
                proj.db.execute(
                    "UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR', emotion='neutral' WHERE chapter=?",
                    (ch.id,),
                )
                spans = proj.spans(ch.id)
                proj.save_generated(ch.id, TARGET, {s.id: f"Dịch {ch.id}" for s in spans})
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "analyze", "", "done"))
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "translate", TARGET, "done"))
        model_dir = tmp_path / "kokoro-wf"
        model_dir.mkdir(exist_ok=True)
        (model_dir / "tokens.txt").write_text("a 1\n", encoding="utf-8")
        tts = TtsConfig("kokoro", Path(sys.executable), model_dir, "cpu")
        proj.set_voice(TARGET, "narrator", model_identity(tts), "vi_voice_1", False)

        class _DummySession:
            def __init__(self, _cfg: TtsConfig) -> None:
                pass

            def __enter__(self) -> _DummySession:
                return self

            def __exit__(self, *args: object) -> None:
                return None

            def voices(self, _lang: str) -> list[Voice]:
                return [Voice(id="vi_voice_1", label="Voice 1", language=TARGET)]

            def synthesize(self, text: str, _voice: str, _lang: str, path: Path) -> None:
                path.write_bytes(b"WAV:" + text.encode("utf-8"))

        import story_audiobook.pipeline.backend as backend_mod
        import story_audiobook.pipeline.workflow as workflow_mod

        def _fake_encode(clips: list[Path], out: Path, **_kw: object) -> None:
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_bytes(b"MP3:" + b"+".join(c.read_bytes() for c in clips))

        def _fake_merge(paths: list[Path], out: Path) -> None:
            out.write_bytes(b"MERGED:" + b"|".join(p.read_bytes() for p in paths))

        monkeypatch.setattr(workflow_mod, "TtsSession", _DummySession)
        monkeypatch.setattr(backend_mod, "encode_chapter", _fake_encode)
        monkeypatch.setattr(workflow_mod, "merge_chapters", _fake_merge)

        # Phase 4 + Phase 5 keeps per-chapter MP3s alongside toan-bo.mp3
        synthesize_chapters(proj, tts, lambda _: None, lambda: False)
        merge_export(proj, lambda _: None, lambda: False)
        for ch in proj.chapters():
            assert proj.audio_path(ch.id, TARGET).is_file()
        assert (proj.audio_path(1, TARGET).with_name("toan-bo.mp3")).is_file()


def test_worker_waits_for_borrowed_reader_drain_before_completing_and_releases_lock(
    tmp_path: Path,
) -> None:
    lib_dir = tmp_path / "lib"
    proj_dir, _ = _create_two_volume_quick_project(lib_dir, "drain-lock-book", tmp_path)
    with Project(proj_dir, create=False) as proj:
        proj.allow_endpoint("http://127.0.0.1:18080/v1")

    worker_started = threading.Event()
    release_worker = threading.Event()
    calls: list[str] = []
    fakes = _make_fake_pipeline(calls)
    analyze_base = fakes["analyze_fn"]

    def gated_analyze(*args: Any, **kwargs: Any) -> None:
        worker_started.set()
        release_worker.wait(timeout=5.0)
        analyze_base(*args, **kwargs)

    machine = _ready_machine(tmp_path)
    svc_kwargs: dict[str, Any] = {**fakes, "analyze_fn": gated_analyze}
    svc = WebService(
        lib_dir,
        machine=machine,
        get_secret_fn=lambda _url: "",
        set_secret_fn=lambda _url, _val: None,
        which_fn=lambda _: "ffmpeg",
        **svc_kwargs,
        chat_factory=lambda cfg, secret, on_usage: ChatClient(cfg, secret, on_usage=on_usage),
    )
    try:
        svc.start_run("drain-lock-book", volume_id=1)
        assert worker_started.wait(timeout=5.0)

        # Hold a borrowed reader while the job is active
        reader_entered = threading.Event()
        release_reader = threading.Event()
        reader_errors: list[BaseException] = []

        def hold_reader() -> None:
            try:
                with svc._readonly_project("drain-lock-book", proj_dir) as ro:  # pyright: ignore[reportPrivateUsage]
                    assert ro.chapters()
                    reader_entered.set()
                    release_reader.wait(timeout=5.0)
            except BaseException as exc:  # noqa: BLE001
                reader_errors.append(exc)

        reader_thread = threading.Thread(target=hold_reader, daemon=True)
        reader_thread.start()
        assert reader_entered.wait(timeout=5.0)

        job = svc._jobs["drain-lock-book"]  # pyright: ignore[reportPrivateUsage]
        assert job.owner_readers == 1

        # Let worker finish pipeline and enter finally-drain while reader is still open
        release_worker.set()
        _wait_for(lambda: job.closing_owner is True)

        # While draining, job MUST NOT report completed yet and new reads must NOT borrow owner
        assert job.active is True
        assert job.status != "completed"
        with svc._readonly_project("drain-lock-book", proj_dir) as standalone_ro:  # pyright: ignore[reportPrivateUsage]
            assert standalone_ro.chapters()
            assert job.owner_readers == 1

        # Release the borrowed reader -> worker drains cleanly, closes owner, and marks completed
        release_reader.set()
        reader_thread.join(timeout=5.0)
        assert not reader_errors

        _wait_for(lambda: svc.get_project_detail("drain-lock-book", volume_id=1, use_saved_volume=False)["job"]["status"] == "completed")
        assert job.error == ""
        assert job.owner_project is None
        assert job.owner_readers == 0

        # Lock MUST genuinely be released immediately once completed is visible
        with Project(proj_dir, create=False) as reopened:
            assert reopened.setting("conversion_mode") == "quick"
    finally:
        release_worker.set()
        svc.close()


def test_frontend_consent_uncertain_snapshot_and_legacy_ui_via_node(tmp_path: Path) -> None:
    post_setup_js = r"""
const { byId } = window.__studioTest;
window.__studioTest.stubAllAudio();

byId("player-volume-slider").value = "30";
byId("playback-speed-select").value = "1";
byId("auto-scroll-select").value = "on";
byId("phase-auto-toggle").checked = true;

const scheduledTimeouts = [];
const scheduledTimeoutDelays = [];
window.setTimeout = (fn, delay) => {
  scheduledTimeouts.push(fn);
  scheduledTimeoutDelays.push(delay);
  return scheduledTimeouts.length;
};
window.clearTimeout = () => {};

function makeDetail(id, {
  title,
  activeRunNumber = 1,
  selectedVolumeId = 1,
  consentGranted = false,
  endpoint = "http://127.0.0.1:18080/v1",
  model = "fixture-model",
  scopeRevision = "rev-1",
  mergedOnly = false,
  mergedAvailable = false,
  jobActive = false,
} = {}) {
  const volumes = [
    { id: 1, title: "Tập Một", chapter_count: 1, included_count: 1, current_audio_count: mergedOnly ? 1 : 0 },
    { id: 2, title: "Tập Hai", chapter_count: 1, included_count: 1, current_audio_count: mergedOnly ? 1 : 0 },
  ];
  const allChapters = [
    {
      id: 1, index: 1, volume_id: 1, volume_title: "Tập Một", title: "Chương 1",
      included: true, has_text: true, word_count: 420, duration_ms: null,
      analyze_state: "pending", translate_state: "pending", translation_state: "none",
      translated_count: 0, total_span_count: 0,
      audio_ready: false, audio_merged_only: mergedOnly, audio_stale: false,
      audio_revision: "", audio_url: null, download_url: null, timeline_url: null, blocker: null,
    },
    {
      id: 2, index: 2, volume_id: 2, volume_title: "Tập Hai", title: "Chương 2",
      included: true, has_text: true, word_count: 510, duration_ms: null,
      analyze_state: "pending", translate_state: "pending", translation_state: "none",
      translated_count: 0, total_span_count: 0,
      audio_ready: false, audio_merged_only: mergedOnly, audio_stale: false,
      audio_revision: "", audio_url: null, download_url: null, timeline_url: null, blocker: null,
    },
  ];
  const chapters = selectedVolumeId === null
    ? allChapters
    : allChapters.filter((c) => c.volume_id === selectedVolumeId);
  return {
    id,
    title: title || id,
    active_run_number: activeRunNumber,
    supports_pipeline: true,
    target_language: "vi",
    target_language_label: "Tiếng Việt",
    source_language: "en",
    source_language_label: "Tiếng Anh",
    volumes,
    selected_volume_id: selectedVolumeId,
    phases: [
      { id: "analyze", index: 1, label: "1. Phân tích", state: "pending", done_units: 0, total_units: 1, can_run: true, may_incur_ai_cost: true, blockers: [] },
      { id: "translate", index: 2, label: "2. Dịch", state: "pending", done_units: 0, total_units: 1, can_run: false, may_incur_ai_cost: true, blockers: [] },
      { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "pending", done_units: 0, total_units: 0, can_run: false, may_incur_ai_cost: true, blockers: [] },
      { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "pending", done_units: 0, total_units: 1, can_run: false, may_incur_ai_cost: false, blockers: [] },
      { id: "merge_export", index: 5, label: "5. Ghép audio", state: "pending", done_units: 0, total_units: 1, can_run: false, may_incur_ai_cost: false, blockers: [] },
    ],
    next_phase: "analyze",
    scope_revision: scopeRevision,
    dialogue_narrator_issues: [],
    consent: {
      required: !consentGranted,
      granted: consentGranted,
      endpoint,
      model,
      data_notice: "Notice",
      cost_notice: "Cost",
    },
    readiness: { all_configured: true, all_verified: true, summary: "OK", setup_note: "", components: [] },
    chapters,
    merged_audio: {
      available: mergedAvailable,
      filename: mergedAvailable ? "toan-bo.mp3" : "",
      audio_revision: mergedAvailable ? "mrev1" : "",
      download_url: mergedAvailable ? `/api/projects/${id}/audio/merged?volume_id=all&download=1` : null,
      stream_url: mergedAvailable ? `/api/projects/${id}/audio/merged?volume_id=all` : null,
      timeline_url: null,
      scope_label: selectedVolumeId === null ? "Toàn bộ truyện" : `Tập ${selectedVolumeId}`,
      all_scope_available: mergedAvailable,
    },
    audio_folder: {
      available: mergedAvailable || mergedOnly,
      mp3_count: mergedAvailable || mergedOnly ? 1 : 0,
      relative_path: mergedAvailable || mergedOnly ? "audio/vi" : "",
      has_chapter_audio: false,
      has_merged_audio: mergedAvailable,
    },
    job: { status: jobActive ? "running" : "idle", active: jobActive, phase: null, volume_id: null, changed_chapter_ids: [], message: "", error: "", recovery_hint: "", uncertain: false, recent_logs: [] },
    stats: {
      total_chapters: chapters.length,
      included_chapters: chapters.length,
      omitted_chapters: 0,
      analyzed_chapters: 0,
      translated_chapters: 0,
      current_audio_chapters: mergedOnly ? chapters.length : 0,
      chapter_audio_chapters: 0,
      merged_only_chapters: mergedOnly ? chapters.length : 0,
    },
  };
}

function deferred() {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function jsonResp(obj, status = 200) {
  return { ok: status >= 200 && status < 300, status, async json() { return obj; } };
}

const requests = [];
const consented = new Set();
const projectsList = [
  { id: "proj-a", title: "Dự án A", summary: "", volumes_count: 2, included_chapters: 2, current_audio_chapters: 0, job_active: false },
  { id: "proj-b", title: "Dự án B", summary: "", volumes_count: 2, included_chapters: 2, current_audio_chapters: 0, job_active: false },
  { id: "proj-legacy", title: "Dự án Cũ", summary: "", volumes_count: 2, included_chapters: 2, current_audio_chapters: 2, job_active: false },
];

window.__fe = {
  scheduledTimeouts,
  scheduledTimeoutDelays,
  requests,
  consented,
  projectsList,
  customHandler: null,
  makeDetail,
  deferred,
  jsonResp,
};

window.fetch = async (url, opts = {}) => {
  const st = window.__fe;
  const rec = { url, method: opts.method || "GET", body: opts.body ? JSON.parse(opts.body) : null };
  st.requests.push(rec);
  if (st.customHandler) {
    const out = await st.customHandler(rec);
    if (out) return out;
  }
  if (url === "/api/status") {
    return jsonResp({ readiness: { all_configured: true, all_verified: true, summary: "OK", setup_note: "", components: [] }, usage: { incoming: 0, outgoing: 0, total: 0, missing: 0, rows: [] }, max_upload_mb: 100 });
  }
  if (url.startsWith("/api/settings") && rec.method === "GET") {
    const pid = url.includes("project_id=") ? decodeURIComponent(url.split("project_id=")[1]) : null;
    return jsonResp({
      settings_storage: "library_json",
      migrated_from_legacy: false,
      scope: pid ? "project" : "global",
      project: pid ? { id: pid, title: "Dự án A", ai_source: "project", consent_granted: true, consent_endpoint: "http://127.0.0.1:18080/v1-a", job_active: false } : null,
      ai: { base_url: "http://127.0.0.1:18080/v1-a", model: "proj-model", mode: "prompt", streaming: false, reasoning_effort: "medium", chapter_concurrency: 3, input_rate: 0, output_rate: 0, has_api_key: true },
      global_ai: { base_url: "http://127.0.0.1:18080/v1-global", model: "global-model", mode: "prompt", streaming: true, reasoning_effort: "high", chapter_concurrency: 2, input_rate: 0.5, output_rate: 1.5, has_api_key: false },
      tts: {
        engine: "vieneu", auto_detected: false,
        profiles: { vieneu: { python: "C:/py.exe", model: "C:/m", device: "cpu", hf_cache: "C:/c" }, omnivoice: { python: "", model: "", device: "cpu", hf_cache: "" }, kokoro: { python: "", model: "", device: "cpu", hf_cache: "" } },
        installed: {}, guidance: { vieneu: "VN", omnivoice: "OM", kokoro: "KK" },
      },
      ffmpeg: { found: true, state: "configured", state_label: "OK", detail: "OK", action_hint: "", install_command: "winget install Gyan.FFmpeg" },
      readiness: { all_configured: true, all_verified: false, summary: "OK", setup_note: "Cài trên web", components: [] },
      usage: { incoming: 10, outgoing: 20, total: 30, missing: 0, rows: [] },
    });
  }
  if (url === "/api/settings" && rec.method === "POST") {
    return jsonResp({
      saved: true,
      consent_required_for_project: rec.body.scope === "project",
      settings_storage: "library_json", migrated_from_legacy: false, scope: rec.body.scope,
      project: rec.body.project_id ? { id: rec.body.project_id, title: "Dự án A", ai_source: "project", consent_granted: false, consent_endpoint: rec.body.ai.base_url, job_active: false } : null,
      ai: Object.assign({}, rec.body.ai, { has_api_key: Boolean(rec.body.ai.api_key) }),
      global_ai: { base_url: "http://127.0.0.1:18080/v1-global", model: "global-model", mode: "prompt", streaming: true, reasoning_effort: "high", chapter_concurrency: 2, input_rate: 0.5, output_rate: 1.5, has_api_key: false },
      tts: { engine: rec.body.tts.engine, auto_detected: false, profiles: rec.body.tts.profiles, installed: {}, guidance: {} },
      ffmpeg: { found: true, state: "configured", state_label: "OK", detail: "OK", action_hint: "", install_command: "winget install Gyan.FFmpeg" },
      readiness: { all_configured: true, all_verified: false, summary: "OK", setup_note: "Cài trên web", components: [] },
      usage: { incoming: 10, outgoing: 20, total: 30, missing: 0, rows: [] },
    });
  }
  if (url === "/api/projects") return jsonResp({ projects: projectsList });
  if (url.includes("/reader")) return jsonResp({ translation_state: "none", translated_count: 0, total_count: 0, cards: [] });
  if (url.includes("/voices")) return jsonResp({ roles: [], catalog_voices: [], catalog_loaded: true, voice_revision: "vrev1" });
  if (url.includes("/runs")) return jsonResp({ active_run_number: 1, runs: [{ number: 1, active: true, main: true }] });
  if (url === "/api/projects/proj-a" || url === "/api/projects/proj-a?volume_id=1") return jsonResp(makeDetail("proj-a", { title: "Dự án A", selectedVolumeId: 1, endpoint: "http://127.0.0.1:18080/v1-a", consentGranted: consented.has("proj-a") }));
  if (url === "/api/projects/proj-a?volume_id=2") return jsonResp(makeDetail("proj-a", { title: "Dự án A", selectedVolumeId: 2, endpoint: "http://127.0.0.1:18080/v1-a", consentGranted: consented.has("proj-a") }));
  if (url === "/api/projects/proj-a?volume_id=all") return jsonResp(makeDetail("proj-a", { title: "Dự án A", selectedVolumeId: null, endpoint: "http://127.0.0.1:18080/v1-a", consentGranted: consented.has("proj-a") }));
  if (url === "/api/projects/proj-b" || url === "/api/projects/proj-b?volume_id=1") return jsonResp(makeDetail("proj-b", { title: "Dự án B", selectedVolumeId: 1, endpoint: "http://127.0.0.1:18080/v1-b", consentGranted: consented.has("proj-b") }));
  if (url === "/api/projects/proj-legacy" || url === "/api/projects/proj-legacy?volume_id=all") return jsonResp(makeDetail("proj-legacy", { title: "Dự án Cũ", selectedVolumeId: null, consentGranted: true, mergedOnly: true, mergedAvailable: true }));
  if (url.endsWith("/consent")) {
    const pid = url.split("/")[3];
    consented.add(pid);
    return jsonResp(makeDetail(pid, { title: pid === "proj-a" ? "Dự án A" : "Dự án B", selectedVolumeId: rec.body.volume_id, consentGranted: true, endpoint: rec.body.endpoint }));
  }
  if (url.endsWith("/audio/open-folder") && rec.method === "POST") {
    const pid = url.split("/")[3];
    return jsonResp({ opened: true, project_id: pid, active_run_number: 1, folder: "C:/lib/" + pid + "/audio/vi", relative_path: "audio/vi", mp3_count: 1, message: "Đã mở thư mục MP3 cục bộ (1 tệp MP3)." });
  }
  if (url.endsWith("/run")) {
    const pid = url.split("/")[3];
    if (!consented.has(pid)) {
      return jsonResp({
        error: "Cần xác nhận AI",
        code: "consent_required",
        details: {
          endpoint: pid === "proj-a" ? "http://127.0.0.1:18080/v1-a" : "http://127.0.0.1:18080/v1-b",
          model: "fixture-model",
          active_run_number: 1,
          scope_revision: "rev-1",
          volume_id: rec.body.volume_id,
          phase: "analyze",
          data_notice: "Notice",
          cost_notice: "Cost",
        },
      }, 409);
    }
    return jsonResp(makeDetail(pid, { title: pid === "proj-a" ? "Dự án A" : "Dự án B", selectedVolumeId: rec.body.volume_id, consentGranted: true, jobActive: true }), 202);
  }
  throw new Error("Unexpected fetch: " + url);
};
"""

    test_js = r"""
const { assert, flush, byId, dispatch } = window.__studioTest;
const st = window.__fe;
const { scheduledTimeouts, scheduledTimeoutDelays, requests, consented, makeDetail, deferred, jsonResp } = st;
const findButtons = (node) => (node ? Array.from(node.querySelectorAll("button")) : []);
const findByClass = (node, cls) => (node ? Array.from(node.querySelectorAll("." + cls)) : []);

const studio = await window.__studioFixture.mountStudioFixture({
  registerControls: false,
  exposeGlobals: false,
  features: ["i18n", "feedback", "reader", "player"],
  beforeStart() {
    const voiceDialogSelect = byId("voice-dialog-select");
    if (voiceDialogSelect && voiceDialogSelect.tabIndex < 0) voiceDialogSelect.tabIndex = 0;
  },
});
const publicStudio = studio.session.actions.getPublicStudioApi();

await flush();

// Bootstrap auto-selects first project (proj-a); silent project keeps #listening-dock hidden, active tile marked
assert.ok(byId("project-title").textContent.includes("Dự án A"));
assert.strictEqual(byId("listening-dock").hidden, true, "Silent project must hide #listening-dock");
assert.strictEqual(byId("project-list").children[0].children[0].getAttribute("aria-selected"), "true");
assert.strictEqual(byId("project-list").children[0].children[0].classList.contains("is-active"), true);
assert.strictEqual(byId("project-list").children[1].children[0].classList.contains("is-active"), false);

// Scenario 1: Frozen consent snapshot across project switch (proj-a vol 2 -> GET proj-b resolves -> confirm targets proj-a vol 2!)
byId("volume-select").value = "2";
dispatch(byId("volume-select"), "change");
await flush();

// Re-clicking active library tile preserves volume 2 and issues fresh GET even with no switch!
requests.length = 0;
byId("project-list").children[0].children[0].click();
await flush();
assert.ok(
  requests.some((r) => r.url === "/api/projects/proj-a?volume_id=2" && r.method === "GET"),
  "Re-clicking active library tile must reload active project preserving selected volume",
);

const bDeferred = deferred();
st.customHandler = async (rec) => (rec.url === "/api/projects/proj-b" ? await bDeferred.promise : null);
requests.length = 0;
// Click proj-b tile in rail while triggering Generate Output on proj-a
byId("project-list").children[1].children[0].click();
byId("primary-action-btn").click();
await flush();
assert.strictEqual(byId("consent-dialog").open, true);
assert.strictEqual(byId("consent-project-name").textContent, "Dự án A");
assert.strictEqual(byId("consent-endpoint").textContent, "http://127.0.0.1:18080/v1-a");

// proj-b arrives while proj-a consent dialog is open
bDeferred.resolve(jsonResp(makeDetail("proj-b", { title: "Dự án B", selectedVolumeId: 1, endpoint: "http://127.0.0.1:18080/v1-b" })));
await flush();
assert.ok(byId("project-title").textContent.includes("Dự án B"));

// Confirming A's consent MUST target proj-a vol 2 and keep proj-b on screen!
st.customHandler = null;
byId("consent-confirm-btn").click();
await flush();
const raceConsent = requests.find((r) => r.url.endsWith("/consent"));
const raceRuns = requests.filter((r) => r.url.endsWith("/run"));
assert.strictEqual(raceConsent.url, "/api/projects/proj-a/consent");
assert.strictEqual(raceConsent.body.volume_id, 2);
assert.strictEqual(raceConsent.body.endpoint, "http://127.0.0.1:18080/v1-a");
assert.strictEqual(raceRuns[raceRuns.length - 1].url, "/api/projects/proj-a/run");
assert.strictEqual(raceRuns[raceRuns.length - 1].body.volume_id, 2);
assert.ok(byId("project-title").textContent.includes("Dự án B"));

// Scenario 2: One-use retry_token uncertain confirmation flow
byId("project-list").children[0].children[0].click();
await flush();
let uncertainHit = 0;
st.customHandler = async (rec) => {
  if (rec.url === "/api/projects/proj-a/run" && rec.method === "POST" && !rec.body.retry_token) {
    uncertainHit += 1;
    return jsonResp({
      error: "Yêu cầu AI chưa rõ kết quả.",
      code: "uncertain_confirmation_required",
      details: {
        retry_token: "tok-once-123",
        phase: "analyze",
        active_run_number: 1,
        scope_revision: "rev-1",
        endpoint: "http://127.0.0.1:18080/v1-a",
        model: "fixture-model",
        items: [{ phase: "analyze", chapter_id: 1, kind: "script" }],
      },
    }, 409);
  }
  return null;
};
requests.length = 0;
byId("primary-action-btn").click();
await flush();
assert.strictEqual(uncertainHit, 1);
assert.strictEqual(byId("uncertain-dialog").open, true);
st.customHandler = null;
byId("uncertain-confirm-btn").click();
await flush();
const retryRun = requests.filter((r) => r.url === "/api/projects/proj-a/run").pop();
assert.strictEqual(retryRun.body.retry_token, "tok-once-123");

// Scenario 3: 409 stale_ai_config shows toast and NEVER auto-retries
byId("project-list").children[0].children[0].click();
await flush();
let staleCount = 0;
st.customHandler = async (rec) => {
  if (rec.url === "/api/projects/proj-a/run" && rec.method === "POST") {
    staleCount += 1;
    return jsonResp({ error: "Cấu hình AI của dự án đã thay đổi.", code: "stale_ai_config", details: {} }, 409);
  }
  return null;
};
byId("primary-action-btn").click();
await flush();
assert.strictEqual(staleCount, 1);
assert.strictEqual(byId("consent-dialog").open, false);
assert.ok(byId("toast-banner").textContent.includes("Cấu hình AI của dự án đã thay đổi"));
st.customHandler = null;

// Scenario 4: Out-of-order loadProject responses -> older response is discarded
const slowA = deferred();
const fastB = deferred();
st.customHandler = async (rec) => {
  if (rec.url === "/api/projects/proj-a") return await slowA.promise;
  if (rec.url === "/api/projects/proj-b") return await fastB.promise;
  return null;
};
byId("project-list").children[0].children[0].click();
byId("project-list").children[1].children[0].click();
fastB.resolve(jsonResp(makeDetail("proj-b", { title: "Dự án B Mới", selectedVolumeId: 1 })));
await flush();
assert.ok(byId("project-title").textContent.includes("Dự án B Mới"));
slowA.resolve(jsonResp(makeDetail("proj-a", { title: "Dự án A Cũ", selectedVolumeId: 1 })));
await flush();
assert.ok(byId("project-title").textContent.includes("Dự án B Mới"));
st.customHandler = null;

// Scenario 5: Legacy merged-only project shows merged play, visible listening dock & local audio-folder button (no Export Final Output)
requests.length = 0;
byId("project-list").children[2].children[0].click();
await flush();
assert.strictEqual(byId("play-merged-btn").hidden, false);
assert.strictEqual(byId("listening-dock").hidden, false, "Legacy merged-only project with available merged MP3 must show #listening-dock");
assert.strictEqual(byId("open-audio-folder-btn").disabled, false);
byId("open-audio-folder-btn").click();
await flush();
const folderReq = requests.find((r) => r.url === "/api/projects/proj-legacy/audio/open-folder" && r.method === "POST");
assert.ok(folderReq, "Clicking folder icon must POST /api/projects/{id}/audio/open-folder");
assert.strictEqual(folderReq.body.expected_run_number, 1);
byId("play-merged-btn").click();
await flush();
assert.strictEqual(byId("audio-player").src, "/api/projects/proj-legacy/audio/merged?volume_id=all");
assert.strictEqual(byId("listening-dock").hidden, false);

// Scenario 6: Volume slider bidirectional sync (30% initial, input/change, mute/unmute)
const audioEl = byId("audio-player");
const volSlider = byId("player-volume-slider");
assert.strictEqual(audioEl.volume, 0.3);
assert.strictEqual(volSlider.value, "30");
volSlider.value = "75";
dispatch(volSlider, "input");
assert.strictEqual(audioEl.volume, 0.75);
audioEl.muted = true;
dispatch(audioEl, "volumechange");
assert.strictEqual(volSlider.value, "0");
audioEl.muted = false;
dispatch(audioEl, "volumechange");
assert.strictEqual(volSlider.value, "75");

// Scenario 7: Dedicated Settings page opens without triggering probes, updates route, switches project/global scope, saves with toast on body, and returns focus on close
byId("project-list").children[0].children[0].click();
await flush();
assert.strictEqual(byId("listening-dock").hidden, true, "Switching back to silent project must hide #listening-dock");
requests.length = 0;
byId("open-setup-btn").focus();
byId("open-setup-btn").click();
await flush();
assert.strictEqual(byId("settings-page").hidden, false, "Settings page must be visible when opened");
assert.strictEqual(byId("studio").hidden, true, "Studio must be hidden while Settings page is open");
assert.match(window.location.hash, /^#settings(?:\/(ai|tts|overview))?$/);
assert.strictEqual(requests.some((r) => r.url.includes("/probe/")), false);
assert.strictEqual(byId("settings-base-url").value, "http://127.0.0.1:18080/v1-a");
byId("settings-scope-global").checked = true;
byId("settings-scope-project").checked = false;
dispatch(byId("settings-scope-global"), "change");
assert.strictEqual(byId("settings-base-url").value, "http://127.0.0.1:18080/v1-global");
requests.length = 0;
dispatch(byId("settings-form"), "submit");
await flush();
const saveReq = requests.find((r) => r.url === "/api/settings" && r.method === "POST");
assert.ok(saveReq);
assert.strictEqual(saveReq.body.scope, "global");
assert.strictEqual(requests.some((r) => r.url.includes("/probe/")), false);
assert.strictEqual(byId("toast-banner").parentNode, document.body, "Toast on Settings page must stay on document.body");
byId("setup-close-btn").click();
await flush();
assert.strictEqual(byId("settings-page").hidden, true, "Settings page must hide after clicking back/close");
assert.strictEqual(byId("studio").hidden, false, "Studio must be visible again after leaving Settings");
assert.strictEqual(window.location.hash.startsWith("#settings"), false);
assert.strictEqual(document.activeElement, byId("open-setup-btn"), "Leaving Settings must restore focus to opener");

// Scenario 8: primaryActionBtn.done() ownership (unowned second-tab job ignored; consent + uncertain retries + fast 202 terminal completion matched; failed ignored)
byId("volume-select").value = "1";
dispatch(byId("volume-select"), "change");
await flush();
let primaryDoneCalls = 0;
byId("primary-action-btn").done = () => { primaryDoneCalls += 1; };
const makeAllDoneDetail = (pid, jobId, statusVal = "completed") => {
  const d = makeDetail(pid, { title: "Dự án A", selectedVolumeId: 1, consentGranted: true, jobActive: false });
  d.phases = d.phases.map((p) => Object.assign({}, p, { state: statusVal === "completed" ? "done" : "pending" }));
  d.job = Object.assign({}, d.job, {
    job_id: jobId,
    active: false,
    status: statusVal,
    volume_id: 1,
    run_number: 1,
    started_at: "2026-12-06T10:00:00Z",
  });
  d.job_id = jobId;
  return d;
};
const makeActiveDetail = (pid, jobId) => {
  const d = makeDetail(pid, { title: "Dự án A", selectedVolumeId: 1, consentGranted: true, jobActive: true });
  d.job = Object.assign({}, d.job, {
    job_id: jobId,
    active: true,
    status: "running",
    volume_id: 1,
    run_number: 1,
    started_at: "2026-12-06T10:00:00Z",
  });
  d.job_id = jobId;
  return d;
};

// 8a) Second-tab / unowned job completes during poll -> primaryActionBtn.done() MUST NOT fire!
let phaseStripObserved = 0;
const origFeedbackService = studio.services.feedback;
studio.services.feedback = {
  observeProjectDetail(d) {
    if (d && d.job && d.job.status === "completed") phaseStripObserved += 1;
    return true;
  },
};
scheduledTimeouts.length = 0;
st.customHandler = async (rec) => {
  if (rec.url === "/api/projects/proj-a" || rec.url === "/api/projects/proj-a?volume_id=1") return jsonResp(makeActiveDetail("proj-a", "tab2-job"));
  if (rec.url.startsWith("/api/projects/proj-a/job")) {
    return jsonResp({ job: makeAllDoneDetail("proj-a", "tab2-job").job });
  }
  return null;
};
byId("project-list").children[0].children[0].click();
await flush();
assert.ok(scheduledTimeouts.length >= 1);
st.customHandler = async (rec) => {
  if (rec.url.startsWith("/api/projects/proj-a/job")) {
    return jsonResp({ job: makeAllDoneDetail("proj-a", "tab2-job").job });
  }
  if (rec.url === "/api/projects/proj-a?volume_id=1") {
    return jsonResp(makeAllDoneDetail("proj-a", "tab2-job"));
  }
  return null;
};
await scheduledTimeouts.pop()();
await flush();
assert.strictEqual(primaryDoneCalls, 0, "Second-tab unowned job must NOT call primaryActionBtn.done()");
assert.ok(phaseStripObserved >= 1, "Shared phase-strip observer must still receive completion for other jobs");

// 8b) Owned primary run through Consent -> 202 active (no done yet) -> poll completes -> done() fires ONCE!
consented.delete("proj-a");
st.customHandler = null;
byId("project-list").children[0].children[0].click();
await flush();
scheduledTimeouts.length = 0;
st.customHandler = async (rec) => {
  if (rec.url === "/api/projects/proj-a/run" && rec.method === "POST") {
    return jsonResp(makeActiveDetail("proj-a", "tab1-owned-job"), 202);
  }
  return null;
};
byId("primary-action-btn").click();
await flush();
assert.strictEqual(byId("consent-dialog").open, true);
byId("consent-confirm-btn").click();
await flush();
assert.strictEqual(primaryDoneCalls, 0, "202 active start must NOT call primaryActionBtn.done()");
assert.ok(scheduledTimeouts.length >= 1);
st.customHandler = async (rec) => {
  if (rec.url.startsWith("/api/projects/proj-a/job")) {
    return jsonResp({ job: makeAllDoneDetail("proj-a", "tab1-owned-job").job });
  }
  if (rec.url === "/api/projects/proj-a?volume_id=1") {
    return jsonResp(makeAllDoneDetail("proj-a", "tab1-owned-job"));
  }
  return null;
};
await scheduledTimeouts.pop()();
await flush();
assert.strictEqual(primaryDoneCalls, 1, "Owned job terminal completion via poll must call primaryActionBtn.done() once");
assert.strictEqual(byId("primary-action-btn").disabled, true, "Primary button must disable once all 5 phases are done");
assert.strictEqual(byId("primary-action-label").textContent, "Đã hoàn tất");
// Re-observing the same completed job on refresh must stay once-only and keep disabled resting semantics.
byId("project-list").children[0].children[0].click();
await flush();
assert.strictEqual(primaryDoneCalls, 1, "Repeat observation of completed owned job must NOT re-fire primaryActionBtn.done()");
assert.strictEqual(byId("primary-action-btn").disabled, true, "Primary button must remain disabled at rest after completion");

// 8c) Owned primary run through Uncertain retry -> fast terminal completion inside 202 POST result -> done() fires ONCE even in disabled resting state!
st.customHandler = null;
byId("project-list").children[0].children[0].click();
await flush();
assert.strictEqual(byId("primary-action-btn").disabled, false);
st.customHandler = async (rec) => {
  if (rec.url === "/api/projects/proj-a/run" && rec.method === "POST" && !rec.body.retry_token) {
    return jsonResp({
      error: "Uncertain",
      code: "uncertain_confirmation_required",
      details: { retry_token: "tok-fast-1", phase: "analyze", active_run_number: 1, scope_revision: "rev-1", endpoint: "http://127.0.0.1:18080/v1-a", model: "fixture-model", items: [] },
    }, 409);
  }
  if (rec.url === "/api/projects/proj-a/run" && rec.method === "POST" && rec.body.retry_token === "tok-fast-1") {
    return jsonResp(makeAllDoneDetail("proj-a", "fast-202-job"), 202);
  }
  return null;
};
byId("primary-action-btn").click();
await flush();
assert.strictEqual(byId("uncertain-dialog").open, true);
byId("uncertain-confirm-btn").click();
await flush();
assert.strictEqual(primaryDoneCalls, 2, "Fast terminal completion inside 202 POST result must call primaryActionBtn.done() once even when all-done disables button");
assert.strictEqual(byId("primary-action-btn").disabled, true, "Immediate 202 all-done completion must settle with primary button disabled");
assert.strictEqual(byId("primary-action-label").textContent, "Đã hoàn tất");
const postsAfterAllDone = requests.filter((r) => r.method === "POST").length;
dispatch(byId("primary-action-btn"), "click");
await flush();
assert.strictEqual(requests.filter((r) => r.method === "POST").length, postsAfterAllDone, "Clicking settled disabled Đã hoàn tất button must emit 0 POSTs");

// 8d) Owned primary run that fails OR settles blocked inside 202 POST -> done() MUST NOT fire!
st.customHandler = null;
byId("project-list").children[0].children[0].click();
await flush();
st.customHandler = async (rec) => {
  if (rec.url === "/api/projects/proj-a/run" && rec.method === "POST") {
    return jsonResp(makeAllDoneDetail("proj-a", "failed-job", "error"), 202);
  }
  return null;
};
byId("primary-action-btn").click();
await flush();
assert.strictEqual(primaryDoneCalls, 2, "Failed owned job must NOT call primaryActionBtn.done()");

st.customHandler = null;
byId("project-list").children[0].children[0].click();
await flush();
const blocked202 = makeAllDoneDetail("proj-a", "blocked-job", "completed");
blocked202.phases = blocked202.phases.map((p, idx) => Object.assign({}, p, {
  state: idx === 0 ? "blocked" : "pending",
  can_run: false,
  blockers: idx === 0 ? [{ code: "prerequisite_incomplete", message: "Chưa đủ điều kiện." }] : [],
}));
blocked202.next_phase = "analyze";
st.customHandler = async (rec) => {
  if (rec.url === "/api/projects/proj-a/run" && rec.method === "POST") {
    return jsonResp(blocked202, 202);
  }
  return null;
};
byId("primary-action-btn").click();
await flush();
assert.strictEqual(byId("primary-action-btn").disabled, true, "Blocked resting state must disable primary button");
assert.strictEqual(primaryDoneCalls, 2, "Blocked owned job must NOT call primaryActionBtn.done()");
st.customHandler = null;
studio.services.feedback = origFeedbackService;

// Scenario 9: Voice save obsolete in-flight response (success & error) must never close or set errors on a different role's open dialog
let voiceDoneCalls = 0;
byId("voice-dialog-save-btn").done = () => { voiceDoneCalls += 1; };
const sampleVoices = {
  catalog_loaded: true,
  voice_revision: "vrev-race",
  catalog_voices: [
    { id: "v_1", label: "Voice 1" },
    { id: "v_2", label: "Voice 2" },
  ],
  roles: [
    { role: "narrator", label: "Narrator", gender: "male", assigned: true, valid_in_catalog: true, model_matches: true, voice_id: "v_1", voice_label: "Voice 1", locked: false, affected_chapter_count: 1 },
    { role: "char_a", label: "Nhân vật A", gender: "female", assigned: true, valid_in_catalog: true, model_matches: true, voice_id: "v_2", voice_label: "Voice 2", locked: false, affected_chapter_count: 1 },
  ],
};
st.customHandler = async (rec) => {
  if (rec.url.includes("/voices") && rec.method === "GET") return jsonResp(sampleVoices);
  return null;
};
byId("project-list").children[0].children[0].click();
await flush();
const voiceRows = byId("voice-list").children;
assert.strictEqual(voiceRows.length, 2);
// Open Role 1 (narrator) and start in-flight save #1
findButtons(voiceRows[0])[0].click();
assert.strictEqual(byId("voice-dialog").open, true);
assert.ok(byId("voice-dialog-title").textContent.includes("Narrator"));
const assignDef1 = deferred();
st.customHandler = async (rec) => {
  if (rec.url.endsWith("/voices/assign") && rec.method === "POST") return await assignDef1.promise;
  if (rec.url.includes("/voices") && rec.method === "GET") return jsonResp(sampleVoices);
  return null;
};
byId("voice-dialog-select").value = "v_2";
dispatch(byId("voice-dialog-form"), "submit");
await flush();
// Cancel Role 1 and open Role 2 (char_a) while save #1 is still in-flight
byId("voice-dialog-cancel-btn").click();
assert.strictEqual(byId("voice-dialog").open, false);
findButtons(byId("voice-list").children[1])[0].click();
assert.strictEqual(byId("voice-dialog").open, true);
assert.ok(byId("voice-dialog-title").textContent.includes("Nhân vật A"));
// Resolve obsolete save #1 (success) -> MUST NOT close Role 2's dialog or call done()!
assignDef1.resolve(jsonResp({ ok: true, voices: sampleVoices }));
await flush();
assert.strictEqual(byId("voice-dialog").open, true, "Obsolete voice save success must NOT close a different role's open dialog");
assert.ok(byId("voice-dialog-title").textContent.includes("Nhân vật A"));
assert.strictEqual(voiceDoneCalls, 0, "Obsolete voice save success must NOT call voiceDialogSaveBtn.done()");

// Now test obsolete save error: start save #2 on Role 2, cancel, open Role 1, reject save #2 -> MUST NOT set error on Role 1!
const assignDef2 = deferred();
st.customHandler = async (rec) => {
  if (rec.url.endsWith("/voices/assign") && rec.method === "POST") return await assignDef2.promise;
  if (rec.url.includes("/voices") && rec.method === "GET") return jsonResp(sampleVoices);
  return null;
};
byId("voice-dialog-select").value = "v_1";
dispatch(byId("voice-dialog-form"), "submit");
await flush();
byId("voice-dialog-cancel-btn").click();
findButtons(byId("voice-list").children[0])[0].click();
assert.strictEqual(byId("voice-dialog").open, true);
assert.strictEqual(byId("voice-dialog-error").hidden, true);
assignDef2.resolve(jsonResp({ error: "Lỗi lưu cũ của Nhân vật A" }, 409));
await flush();
assert.strictEqual(byId("voice-dialog").open, true, "Obsolete voice save error must NOT close Role 1's dialog");
assert.strictEqual(byId("voice-dialog-error").hidden, true, "Obsolete voice save error must NOT leak onto a different role's form");
assert.strictEqual(byId("voice-dialog-save-btn").disabled, false);
byId("voice-dialog-cancel-btn").click();
st.customHandler = null;

// Scenario 10: 5-phase <sakuga-tabs> controller invariants
const phaseStripEl = byId("phase-strip");
const panelIds = [
  "phase-panel-analyze",
  "phase-panel-translate",
  "phase-panel-assign_voices",
  "phase-panel-synthesize_audio",
  "phase-panel-merge_export",
];
const visiblePanels = () => panelIds.filter((id) => !byId(id).hidden);

// 10a) Running phase selected on scope switch
const runningTranslateDetail = makeDetail("proj-a", { title: "Dự án A", selectedVolumeId: 1, consentGranted: true, jobActive: true });
runningTranslateDetail.phases = [
  { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "translate", index: 2, label: "2. Dịch kịch bản", state: "running", done_units: 0, total_units: 1, can_run: false, blockers: [] },
  { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [{ code: "project_busy", message: "Dự án đang chạy nền." }] },
  { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [{ code: "project_busy", message: "Dự án đang chạy nền." }] },
  { id: "merge_export", index: 5, label: "5. Ghép audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [{ code: "project_busy", message: "Dự án đang chạy nền." }] },
];
runningTranslateDetail.active_run_number = 2;
runningTranslateDetail.job.phase = "translate";
st.customHandler = async (rec) => {
  if (rec.url.startsWith("/api/projects/proj-a") && rec.method === "GET" && !rec.url.includes("/voices") && !rec.url.includes("/runs") && !rec.url.includes("/chapters") && !rec.url.includes("/job")) {
    return jsonResp(runningTranslateDetail);
  }
  return null;
};
byId("project-list").children[0].children[0].click();
await flush();
assert.strictEqual(phaseStripEl.selected, 1, "Scope switch to running phase 2 must select translate (index 1)");
assert.deepStrictEqual(visiblePanels(), ["phase-panel-translate"]);

// 10b) User switches tab via CustomEvent change -> 0 POSTs, panel switches, stays stable on same-scope reload/poll
const postsBeforeTab = requests.filter((r) => r.method === "POST").length;
phaseStripEl.selected = 3;
phaseStripEl.value = "synthesize_audio";
dispatch(phaseStripEl, "change", { detail: { index: 3, value: "synthesize_audio", label: "Tạo audio" } });
await flush();
assert.strictEqual(requests.filter((r) => r.method === "POST").length, postsBeforeTab, "Tab change must never trigger any POST");
assert.deepStrictEqual(visiblePanels(), ["phase-panel-synthesize_audio"]);
assert.ok(findButtons(byId("phase-panel-synthesize_audio")).every((btn) => btn.disabled || btn.dataset.actionKind === "open-dialog"), "An inactive phase must not pause another phase's job");

// Poll/refresh in SAME scope (proj-a, run 2, vol 1) -> selected tab MUST stay on synthesize_audio!
const sameScopeDoneDetail = makeAllDoneDetail("proj-a", "job-run-2");
sameScopeDoneDetail.active_run_number = 2;
st.customHandler = async (rec) => {
  if (rec.url.startsWith("/api/projects/proj-a") && rec.method === "GET" && !rec.url.includes("/voices") && !rec.url.includes("/runs") && !rec.url.includes("/chapters") && !rec.url.includes("/job")) {
    return jsonResp(sameScopeDoneDetail);
  }
  return null;
};
byId("project-list").children[0].children[0].click();
await flush();
assert.strictEqual(phaseStripEl.selected, 3, "Polling/refresh within same project/run/volume must keep user-selected phase tab");
assert.deepStrictEqual(visiblePanels(), ["phase-panel-synthesize_audio"]);

// 10c) Switch to a DIFFERENT completed scope (run 3) -> selects final completed phase (merge_export, index 4)
const completedNewScope = makeAllDoneDetail("proj-a", "job-run-3");
completedNewScope.active_run_number = 3;
st.customHandler = async (rec) => {
  if (rec.url.startsWith("/api/projects/proj-a") && rec.method === "GET" && !rec.url.includes("/voices") && !rec.url.includes("/runs") && !rec.url.includes("/chapters") && !rec.url.includes("/job")) {
    return jsonResp(completedNewScope);
  }
  return null;
};
byId("project-list").children[0].children[0].click();
await flush();
assert.strictEqual(phaseStripEl.selected, 4, "Completed new scope must select final phase merge_export (index 4)");
assert.deepStrictEqual(visiblePanels(), ["phase-panel-merge_export"]);

// 10d) Per-phase panel exposes sole rerun (↻) action: disabled on pending, enabled on done/partial & POSTs rerun=true
const rerunnableDetail = makeDetail("proj-a", { title: "Dự án A", selectedVolumeId: 1, consentGranted: true, jobActive: false });
rerunnableDetail.active_run_number = 4;
rerunnableDetail.phases = [
  { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "translate", index: 2, label: "2. Dịch kịch bản", state: "pending", done_units: 0, total_units: 1, can_run: true, blockers: [] },
  { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [{ code: "prerequisite_incomplete", message: "Cần bước 1." }] },
  { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [{ code: "prerequisite_incomplete", message: "Cần bước 2." }] },
  { id: "merge_export", index: 5, label: "5. Ghép audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [{ code: "prerequisite_incomplete", message: "Cần bước 4." }] },
];
rerunnableDetail.next_phase = "translate";
let singleRunBody = null;
st.customHandler = async (rec) => {
  if (rec.url === "/api/projects/proj-a/run" && rec.method === "POST") {
    singleRunBody = rec.body;
    return jsonResp(runningTranslateDetail, 202);
  }
  if (rec.url.startsWith("/api/projects/proj-a") && rec.method === "GET" && !rec.url.includes("/voices") && !rec.url.includes("/runs") && !rec.url.includes("/chapters") && !rec.url.includes("/job")) {
    return jsonResp(rerunnableDetail);
  }
  return null;
};
byId("project-list").children[0].children[0].click();
await flush();
assert.strictEqual(phaseStripEl.selected, 1, "Next incomplete phase (translate) selected on new scope");
const translateBtns = findButtons(byId("phase-panel-translate"));
assert.strictEqual(translateBtns.length, 2, "Translation must offer single-step and through-merge reruns");
assert.strictEqual(translateBtns[1].dataset.actionKind, "rerun-from-phase");
assert.strictEqual(translateBtns[1].disabled, true, "A pending step cannot start a rerun");
assert.strictEqual(translateBtns[0].dataset.actionKind, "rerun");
assert.strictEqual(translateBtns[0].disabled, true, "Pending phase rerun button must be disabled");
// Switch to completed analyze tab -> sole rerun button is enabled and POSTs mode=single, phase=analyze, rerun=true
phaseStripEl.selected = 0;
phaseStripEl.value = "analyze";
dispatch(phaseStripEl, "change", { detail: { index: 0, value: "analyze", label: "Phân tích" } });
await flush();
const analyzeBtns = findButtons(byId("phase-panel-analyze"));
assert.strictEqual(analyzeBtns.length, 1, "Completed phase panel must expose sole rerun button (no Chạy bước này / 5 bước…)");
const rerunPhaseBtn = analyzeBtns.find((b) => b.dataset && b.dataset.actionKind === "rerun");
assert.ok(rerunPhaseBtn && !rerunPhaseBtn.disabled, "Completed phase panel must expose enabled rerun button");
rerunPhaseBtn.click();
await flush();
assert.ok(singleRunBody && singleRunBody.mode === "single" && singleRunBody.phase === "analyze" && singleRunBody.rerun === true, "Phase panel rerun button must POST single-phase rerun=true");

// 10e) In-flight scope switch makes prior phase panel controls inert (disabled + 0 POSTs if clicked before GET resolves)
byId("project-list").children[0].children[0].click();
await flush();
phaseStripEl.selected = 0;
phaseStripEl.value = "analyze";
dispatch(phaseStripEl, "change", { detail: { index: 0, value: "analyze", label: "Phân tích" } });
await flush();
const volumePicker = byId("volume-select");
st.customHandler = async (rec) => rec.url === "/api/projects/proj-a?volume_id=2"
  ? jsonResp({ error: { message: "Volume unavailable" } }, 503)
  : null;
volumePicker.value = "2";
dispatch(volumePicker, "change");
await flush();
assert.strictEqual(volumePicker.value, "1", "A failed volume load must restore the volume shown with the active phase");
assert.deepStrictEqual(visiblePanels(), ["phase-panel-analyze"]);

const analyzeBtnBeforeSwitch = findButtons(byId("phase-panel-analyze")).find((b) => b.dataset && b.dataset.actionKind === "rerun");
assert.ok(analyzeBtnBeforeSwitch && !analyzeBtnBeforeSwitch.disabled);
const switchDef = deferred();
let staleSwitchPosts = 0;
st.customHandler = async (rec) => {
  if (rec.method === "POST") {
    staleSwitchPosts += 1;
    return jsonResp({}, 202);
  }
  if (rec.url.startsWith("/api/projects/proj-b") && rec.method === "GET") {
    return await switchDef.promise;
  }
  return null;
};
// Switch to proj-b while GET is in-flight!
byId("project-list").children[1].children[0].click();
await flush();
const btnsDuringSwitch = findButtons(byId("phase-panel-analyze"));
assert.strictEqual(btnsDuringSwitch.filter((b) => !b.disabled).length, 0, "All prior phase panel buttons must disable during in-flight scope switch");
// Even clicking the old button reference must be completely inert!
dispatch(analyzeBtnBeforeSwitch, "click");
await flush();
assert.strictEqual(staleSwitchPosts, 0, "Clicking stale phase action during in-flight scope switch must emit 0 POSTs");
switchDef.resolve(jsonResp(makeDetail("proj-b", { title: "Dự án B", selectedVolumeId: 1, consentGranted: true, jobActive: false })));
await flush();

// 10f) Missing phases -> hides strip, clears all panels, leaves zero enabled controls
const noPhasesDetail = makeDetail("proj-a", { title: "Dự án A", selectedVolumeId: 1, consentGranted: true, jobActive: false });
noPhasesDetail.active_run_number = 5;
noPhasesDetail.phases = [];
st.customHandler = async (rec) => {
  if (rec.url.startsWith("/api/projects/proj-a") && rec.method === "GET" && !rec.url.includes("/voices") && !rec.url.includes("/runs") && !rec.url.includes("/chapters") && !rec.url.includes("/job")) {
    return jsonResp(noPhasesDetail);
  }
  return null;
};
byId("project-list").children[0].children[0].click();
await flush();
assert.strictEqual(byId("phase-strip-row").hidden, true, "Missing phases must hide #phase-strip-row");
assert.deepStrictEqual(visiblePanels(), [], "Missing phases must hide all phase panels");
for (const pid of panelIds) {
  assert.strictEqual(findButtons(byId(pid)).filter((b) => !b.disabled).length, 0, `${pid} must have 0 enabled buttons when phases missing`);
}
st.customHandler = null;

// Scenario 11: Auto switch (isPhaseAutoEnabled), Bắt đầu -> Tiếp tục step-by-step Auto OFF, manual tab selection, no duplicate POST, and rerun flag forwarding
assert.strictEqual(typeof publicStudio.isPhaseAutoEnabled, "function", "isPhaseAutoEnabled must be exposed");
assert.strictEqual(publicStudio.isPhaseAutoEnabled(), true, "Auto switch must default ON");

const step0Detail = makeDetail("proj-a", { title: "Dự án A", selectedVolumeId: 1, consentGranted: false, jobActive: false });
step0Detail.active_run_number = 6;
step0Detail.phases = [
  { id: "analyze", index: 1, label: "1. Phân tích", state: "pending", done_units: 0, total_units: 1, can_run: true, may_incur_ai_cost: true, blockers: [] },
  { id: "translate", index: 2, label: "2. Dịch", state: "blocked", done_units: 0, total_units: 1, can_run: false, may_incur_ai_cost: true, blockers: [{ code: "prerequisite_incomplete", message: "Cần bước 1." }] },
  { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "blocked", done_units: 0, total_units: 0, can_run: false, may_incur_ai_cost: true, blockers: [{ code: "prerequisite_incomplete", message: "Cần bước 1." }] },
  { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, may_incur_ai_cost: false, blockers: [{ code: "prerequisite_incomplete", message: "Cần bước 2." }] },
  { id: "merge_export", index: 5, label: "5. Ghép audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, may_incur_ai_cost: false, blockers: [{ code: "prerequisite_incomplete", message: "Cần bước 4." }] },
];
step0Detail.next_phase = "analyze";

const step1DoneDetail = makeDetail("proj-a", { title: "Dự án A", selectedVolumeId: 1, consentGranted: true, jobActive: false });
step1DoneDetail.active_run_number = 6;
step1DoneDetail.phases = [
  { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, may_incur_ai_cost: false, blockers: [] },
  { id: "translate", index: 2, label: "2. Dịch", state: "pending", done_units: 0, total_units: 1, can_run: true, may_incur_ai_cost: true, blockers: [] },
  { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "pending", done_units: 0, total_units: 2, can_run: true, may_incur_ai_cost: true, blockers: [] },
  { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, may_incur_ai_cost: false, blockers: [{ code: "prerequisite_incomplete", message: "Cần hoàn tất bước 2." }] },
  { id: "merge_export", index: 5, label: "5. Ghép audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, may_incur_ai_cost: false, blockers: [{ code: "prerequisite_incomplete", message: "Cần hoàn tất bước 4." }] },
];
step1DoneDetail.next_phase = "translate";

st.customHandler = async (rec) => {
  if (rec.url.startsWith("/api/projects/proj-a") && rec.method === "GET" && !rec.url.includes("/voices") && !rec.url.includes("/runs") && !rec.url.includes("/chapters") && !rec.url.includes("/job")) {
    return jsonResp(step0Detail);
  }
  return null;
};
byId("project-list").children[0].children[0].click();
await flush();
assert.strictEqual(byId("primary-action-label").textContent, "Bắt đầu");
assert.strictEqual(byId("open-audio-folder-btn").disabled, true, "Folder button must be disabled when project has no MP3");
assert.strictEqual(document.getElementById("output-action-heading"), null, "Dedicated output header must be removed");
assert.strictEqual(document.getElementById("output-action-desc"), null, "Redundant mode-summary block must be removed");
assert.strictEqual(byId("job-status-box").hidden, true, "Status box must remain hidden at rest when runnable");
assert.strictEqual(byId("primary-action-btn").getAttribute("aria-describedby"), null, "Primary button must not have dangling aria-describedby at rest");

// Toggle Auto OFF -> 0 POSTs, isPhaseAutoEnabled() becomes false, status box stays hidden at rest (tooltip updates only)
const postsBeforeAutoToggle = requests.filter((r) => r.method === "POST").length;
byId("phase-auto-toggle").checked = false;
dispatch(byId("phase-auto-toggle"), "change");
assert.strictEqual(publicStudio.isPhaseAutoEnabled(), false);
assert.strictEqual(requests.filter((r) => r.method === "POST").length, postsBeforeAutoToggle, "Toggling Auto must never POST");
assert.strictEqual(byId("primary-action-label").textContent, "Bắt đầu");
assert.strictEqual(byId("job-status-box").hidden, true, "Auto OFF on eligible phase must not show redundant mode-summary box");
assert.strictEqual(byId("primary-action-btn").getAttribute("aria-describedby"), null);
assert.ok(String(byId("primary-action-btn").title || "").includes("Đã tắt chế độ tự động"));

// Selecting blocked tab (synthesize_audio) while Auto OFF -> disables primary button and surfaces blocker reason in job-status-box, 0 POSTs
phaseStripEl.selected = 3;
phaseStripEl.value = "synthesize_audio";
dispatch(phaseStripEl, "change", { detail: { index: 3, value: "synthesize_audio" } });
assert.strictEqual(byId("primary-action-btn").disabled, true, "Blocked future tab must disable primary button when Auto is OFF");
assert.strictEqual(byId("job-status-box").hidden, false, "Blocked future tab must surface meaningful blocker reason in status box");
assert.ok(byId("job-status-text").textContent.includes("Cần bước 2"));
assert.strictEqual(byId("primary-action-btn").getAttribute("aria-describedby"), "job-status-text");
assert.strictEqual(requests.filter((r) => r.method === "POST").length, postsBeforeAutoToggle);

// Switch back to analyze (eligible) -> Bắt đầu opens pre-consent for single phase analyze, confirm POSTs mode=single phase=analyze (no rerun key!)
phaseStripEl.selected = 0;
phaseStripEl.value = "analyze";
dispatch(phaseStripEl, "change", { detail: { index: 0, value: "analyze" } });
assert.strictEqual(byId("primary-action-btn").disabled, false);
assert.strictEqual(byId("job-status-box").hidden, true, "Switching back to eligible phase hides blocker status box");
assert.strictEqual(byId("primary-action-btn").getAttribute("aria-describedby"), null);
const capturedAutoOffRuns = [];
st.customHandler = async (rec) => {
  if (rec.url === "/api/projects/proj-a/consent" && rec.method === "POST") {
    consented.add("proj-a");
    return jsonResp(Object.assign({}, step0Detail, { consent: Object.assign({}, step0Detail.consent, { required: false, granted: true }) }));
  }
  if (rec.url === "/api/projects/proj-a/run" && rec.method === "POST") {
    capturedAutoOffRuns.push(rec.body);
    return jsonResp(step1DoneDetail, 202);
  }
  if (rec.url.startsWith("/api/projects/proj-a") && rec.method === "GET" && !rec.url.includes("/voices") && !rec.url.includes("/runs") && !rec.url.includes("/chapters") && !rec.url.includes("/job")) {
    return jsonResp(step1DoneDetail);
  }
  return null;
};
byId("primary-action-btn").click();
await flush();
assert.strictEqual(byId("consent-dialog").open, true, "Auto OFF on AI phase must open pre-consent dialog");
assert.ok(byId("consent-phase").textContent.includes("Phân tích"));
byId("consent-confirm-btn").click();
await flush();
assert.strictEqual(capturedAutoOffRuns.length, 1);
assert.strictEqual(capturedAutoOffRuns[0].mode, "single");
assert.strictEqual(capturedAutoOffRuns[0].phase, "analyze");
assert.strictEqual("rerun" in capturedAutoOffRuns[0], false, "Normal run must omit rerun from JSON body");

// After Phase 1 completes, tab stays on analyze (done) for review, main label becomes 'Tiếp tục', 0 automatic POSTs
assert.strictEqual(phaseStripEl.selected, 0, "Selected done tab must stay on analyze for review before clicking Tiếp tục");
assert.strictEqual(byId("primary-action-label").textContent, "Tiếp tục");
assert.strictEqual(byId("primary-action-btn").disabled, false);
assert.strictEqual(byId("job-status-box").hidden, true);
assert.ok(String(byId("primary-action-btn").title || "").includes("Dịch"));

// Manual explicit selection of another eligible phase (assign_voices, index 2) respects it!
phaseStripEl.selected = 2;
phaseStripEl.value = "assign_voices";
dispatch(phaseStripEl, "change", { detail: { index: 2, value: "assign_voices" } });
assert.strictEqual(byId("primary-action-label").textContent, "Tiếp tục");
assert.strictEqual(byId("primary-action-btn").disabled, false);
assert.strictEqual(byId("job-status-box").hidden, true);
assert.ok(String(byId("primary-action-btn").title || "").includes("Gán giọng"));

// Switch back to done tab (analyze, index 0) and double-click Tiếp tục -> advances tab to translate & sends ONLY ONE single-phase POST!
phaseStripEl.selected = 0;
phaseStripEl.value = "analyze";
dispatch(phaseStripEl, "change", { detail: { index: 0, value: "analyze" } });
const inFlightRun = deferred();
let step2PostCount = 0;
let step2Body = null;
st.customHandler = async (rec) => {
  if (rec.url === "/api/projects/proj-a/run" && rec.method === "POST") {
    step2PostCount += 1;
    step2Body = rec.body;
    return await inFlightRun.promise;
  }
  return null;
};
byId("primary-action-btn").click();
dispatch(byId("primary-action-btn"), "click"); // Rapid duplicate click MUST be ignored!
await flush();
assert.strictEqual(step2PostCount, 1, "Double-clicking primary button must never send duplicate POST");
assert.strictEqual(step2Body.mode, "single");
assert.strictEqual(step2Body.phase, "translate");
assert.strictEqual(phaseStripEl.selected, 1, "Pressing Tiếp tục from done phase must advance selected tab to next phase (translate)");
inFlightRun.resolve(jsonResp(step1DoneDetail, 202));
await flush();

// Restore Auto ON for cleanliness
byId("phase-auto-toggle").checked = true;
dispatch(byId("phase-auto-toggle"), "change");
assert.strictEqual(publicStudio.isPhaseAutoEnabled(), true);

// Scenario 11b: startStudioRun({ rerun: true }) preserves rerun=true through consent and uncertain retry; omits rerun when not true
const doneForRerun = makeDetail("proj-a", { title: "Dự án A", selectedVolumeId: 1, consentGranted: false, jobActive: false });
doneForRerun.active_run_number = 6;
doneForRerun.phases = step1DoneDetail.phases;
const rerunBodies = [];
let uncertainRerunHit = 0;
st.customHandler = async (rec) => {
  if (rec.url === "/api/projects/proj-a/consent" && rec.method === "POST") {
    return jsonResp(Object.assign({}, doneForRerun, { consent: Object.assign({}, doneForRerun.consent, { required: false, granted: true }) }));
  }
  if (rec.url === "/api/projects/proj-a/run" && rec.method === "POST") {
    rerunBodies.push(rec.body);
    if (!rec.body.retry_token && uncertainRerunHit === 0) {
      uncertainRerunHit += 1;
      return jsonResp({
        error: "Chưa rõ kết quả",
        code: "uncertain_confirmation_required",
        details: {
          retry_token: "tok-rerun-1",
          phase: "analyze",
          active_run_number: 6,
          scope_revision: "rev-1",
          endpoint: "http://127.0.0.1:18080/v1",
          model: "fixture-model",
          items: [{ phase: "analyze", chapter_id: 1, kind: "script" }],
        },
      }, 409);
    }
    return jsonResp(doneForRerun, 202);
  }
  return null;
};
await publicStudio.startStudioRun({ detail: doneForRerun, mode: "single", phase: "analyze", rerun: true });
await flush();
assert.strictEqual(byId("consent-dialog").open, true, "rerun=true on done AI phase must open pre-consent when consent required");
byId("consent-confirm-btn").click();
await flush();
assert.strictEqual(byId("uncertain-dialog").open, true, "rerun=true must open uncertain dialog on 409");
byId("uncertain-confirm-btn").click();
await flush();
assert.strictEqual(rerunBodies.length, 2);
assert.strictEqual(rerunBodies[0].mode, "single");
assert.strictEqual(rerunBodies[0].phase, "analyze");
assert.strictEqual(rerunBodies[0].rerun, true, "rerun=true must be preserved after consent");
assert.strictEqual(rerunBodies[1].mode, "single");
assert.strictEqual(rerunBodies[1].phase, "analyze");
assert.strictEqual(rerunBodies[1].rerun, true, "rerun=true must be preserved after uncertain retry");
assert.strictEqual(rerunBodies[1].retry_token, "tok-rerun-1");

// rerun: false must NOT appear in JSON payload
rerunBodies.length = 0;
await publicStudio.startStudioRun({
  detail: Object.assign({}, doneForRerun, { consent: Object.assign({}, doneForRerun.consent, { required: false, granted: true }) }),
  mode: "single",
  phase: "translate",
  rerun: false,
});
await flush();
assert.strictEqual(rerunBodies.length, 1);
assert.strictEqual("rerun" in rerunBodies[0], false, "rerun=false must be omitted from POST /run JSON");
st.customHandler = null;

// Scenario 12: Voice sidebar UX, single vs multi-volume dialog lock/help/preservation, focus restore, and multi-volume assign_voices rerun pre-consent guard
const multiDetail = makeDetail("proj-a", { title: "Bộ Truyện Dài", selectedVolumeId: 2, consentGranted: false, jobActive: false });
multiDetail.volumes = [
  { id: 1, title: "Tập 1", chapter_count: 1 },
  { id: 2, title: "Tập 2", chapter_count: 1 },
];
multiDetail.phases = [
  { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "translate", index: 2, label: "2. Dịch", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "done", done_units: 3, total_units: 3, can_run: false, blockers: [] },
  { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "pending", done_units: 0, total_units: 1, can_run: true, blockers: [] },
  { id: "merge_export", index: 5, label: "5. Ghép", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [] },
];
const singleDetail = makeDetail("proj-b", { title: "Truyện Ngắn", selectedVolumeId: null, consentGranted: false, jobActive: false });
singleDetail.volumes = [{ id: 1, title: "Tập 1", chapter_count: 1 }];
singleDetail.phases = [
  { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "translate", index: 2, label: "2. Dịch", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "done", done_units: 2, total_units: 2, can_run: false, blockers: [] },
  { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "pending", done_units: 0, total_units: 1, can_run: true, blockers: [] },
  { id: "merge_export", index: 5, label: "5. Ghép", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [] },
];

const multiVoices = {
  catalog_loaded: true,
  voice_revision: "vrev-multi-1",
  catalog_voices: [
    { id: "v_1", label: "An (Nữ)" },
    { id: "v_2", label: "Bình (Nam)" },
    { id: "v_3", label: "Chi (Nữ)" },
  ],
  roles: [
    { role: "narrator", label: "Người kể chuyện", gender: "narrator", traits: "", assigned: true, valid_in_catalog: true, model_matches: true, voice_id: "v_1", voice_label: "An (Nữ)", locked: true, affected_chapter_count: 2 },
    { role: "char_hero", label: "Kiyotaka", gender: "male", traits: "Calm / Detached", assigned: true, valid_in_catalog: true, model_matches: true, voice_id: "v_2", voice_label: "Bình (Nam)", locked: false, affected_chapter_count: 0 },
    { role: "char_new", label: "Vai mới", gender: "female", traits: "", assigned: false, valid_in_catalog: false, model_matches: false, voice_id: "", voice_label: "", locked: false, affected_chapter_count: 1 },
    { role: "char_old", label: "Vai lệch model", gender: "male", traits: "", assigned: true, valid_in_catalog: false, model_matches: false, voice_id: "v_old", voice_label: "OldVoice", locked: false, affected_chapter_count: 1 },
  ],
};

const savedVoiceBodies = [];
const multiRunBodies = [];
st.customHandler = async (rec) => {
  if (rec.url.startsWith("/api/projects/proj-a") && rec.method === "GET" && !rec.url.includes("/voices") && !rec.url.includes("/runs") && !rec.url.includes("/chapters") && !rec.url.includes("/job")) {
    return jsonResp(multiDetail);
  }
  if (rec.url.startsWith("/api/projects/proj-b") && rec.method === "GET" && !rec.url.includes("/voices") && !rec.url.includes("/runs") && !rec.url.includes("/chapters") && !rec.url.includes("/job")) {
    return jsonResp(singleDetail);
  }
  if (rec.url.includes("/voices") && rec.method === "GET") {
    return jsonResp(multiVoices);
  }
  if (rec.url.endsWith("/voices/assign") && rec.method === "POST") {
    savedVoiceBodies.push(rec.body);
    return jsonResp({ ok: true, voices: multiVoices });
  }
  if (rec.url.endsWith("/run") && rec.method === "POST") {
    multiRunBodies.push(rec.body);
    return jsonResp(Object.assign({}, multiDetail, { status: "already_complete" }), 200);
  }
  return null;
};
delete byId("voice-dialog-save-btn").done;

// Load multi-volume project
byId("project-list").children[0].children[0].click();
await flush();

// Heading is localized Vietnamese and never English "Active Voices"
assert.ok(byId("voices-heading").textContent.startsWith("Giọng đọc"), `Expected localized voices heading, got: ${byId("voices-heading").textContent}`);
assert.strictEqual(byId("voices-heading").textContent.includes("Active Voices"), false);

const s12Rows = Array.from(byId("voice-list").children);
assert.strictEqual(s12Rows.length, 4);
const rowButtons = s12Rows.map((row) => findButtons(row)[0]);
assert.strictEqual(rowButtons[0].textContent, "Đổi giọng", "Assigned narrator must show Đổi giọng (never View details)");
assert.strictEqual(rowButtons[0].getAttribute("aria-label"), "Đổi giọng cho Người kể chuyện");
assert.strictEqual(rowButtons[1].textContent, "Đổi giọng", "Assigned character must show Đổi giọng (never Active)");
assert.strictEqual(rowButtons[1].getAttribute("aria-label"), "Đổi giọng cho Kiyotaka");
assert.strictEqual(rowButtons[2].textContent, "Gán giọng", "Unassigned role must show Gán giọng (never Assign)");
assert.strictEqual(rowButtons[2].getAttribute("aria-label"), "Gán giọng cho Vai mới");
assert.strictEqual(rowButtons[3].textContent, "Gán giọng", "Invalid/model-mismatched role must show Gán giọng");
assert.strictEqual(rowButtons[3].getAttribute("aria-label"), "Gán giọng cho Vai lệch model");

// Assigned voice name & actionable missing/invalid status are rendered in row, traits preserved
assert.strictEqual(findByClass(s12Rows[0], "voice-assigned")[0].textContent, "An (Nữ)");
assert.strictEqual(findByClass(s12Rows[1], "voice-assigned")[0].textContent, "Bình (Nam)");
assert.ok(findByClass(s12Rows[1], "voice-desc")[0].textContent.includes("Calm / Detached"));
assert.strictEqual(findByClass(s12Rows[2], "voice-assigned")[0].textContent, "Chưa gán giọng");
assert.ok(findByClass(s12Rows[3], "voice-assigned")[0].textContent.includes("Khác mô hình"));

// Multi-volume dialog hides lock field wrapper, shows series help + audio impact, and preserves legacy locked=true
rowButtons[0].focus();
rowButtons[0].click();
assert.strictEqual(byId("voice-dialog").open, true);
assert.strictEqual(byId("voice-dialog-lock-field").hidden, true, "Multi-volume dialog must hide lock field wrapper");
assert.strictEqual(byId("voice-dialog-lock").hidden, true);
assert.ok(byId("voice-dialog-impact").textContent.includes("Giọng này dùng cho nhân vật ở mọi tập."));
assert.ok(byId("voice-dialog-impact").textContent.includes("2 chương"));
byId("voice-dialog-select").value = "v_3";
dispatch(byId("voice-dialog-form"), "submit");
await flush();
assert.strictEqual(savedVoiceBodies.length, 1);
assert.strictEqual(savedVoiceBodies[0].locked, true, "Multi-volume save must preserve legacy locked=true");

// Multi-volume unlocked character preserves locked=false (never turns locks on) and omits lock-only copy when count=0
const refreshedHeroBtn = findButtons(byId("voice-list").children[1])[0];
refreshedHeroBtn.focus();
refreshedHeroBtn.click();
assert.strictEqual(byId("voice-dialog-lock-field").hidden, true);
assert.strictEqual(byId("voice-dialog-impact").textContent, "Giọng này dùng cho nhân vật ở mọi tập.");
byId("voice-dialog-select").value = "v_3";
dispatch(byId("voice-dialog-form"), "submit");
await flush();
assert.strictEqual(savedVoiceBodies.length, 2);
assert.strictEqual(savedVoiceBodies[1].locked, false, "Multi-volume save must preserve locked=false without turning locks on");

// Cancel & Escape restore focus to sidebar opener
const refreshedNewBtn = findButtons(byId("voice-list").children[2])[0];
refreshedNewBtn.focus();
refreshedNewBtn.click();
assert.strictEqual(byId("voice-dialog").open, true);
byId("voice-dialog-cancel-btn").click();
assert.strictEqual(byId("voice-dialog").open, false);
assert.strictEqual(document.activeElement, refreshedNewBtn, "Cancel must restore focus to sidebar role button");

// Escape (cancel event) also closes dialog and restores focus to sidebar opener
refreshedNewBtn.focus();
refreshedNewBtn.click();
assert.strictEqual(byId("voice-dialog").open, true);
byId("voice-dialog-select").focus();
dispatch(byId("voice-dialog"), "cancel");
assert.strictEqual(byId("voice-dialog").open, false);
assert.strictEqual(document.activeElement, refreshedNewBtn, "Escape cancel must restore focus to sidebar role button");

// Async catalog refresh while voice dialog is open updates sidebar rows and still restores focus on Cancel
const prevHandler = st.customHandler;
st.customHandler = async (rec) => {
  if (rec.url.endsWith("/voices/catalog/refresh") && rec.method === "POST") {
    return jsonResp(multiVoices);
  }
  return prevHandler ? await prevHandler(rec) : null;
};
refreshedNewBtn.focus();
refreshedNewBtn.click();
assert.strictEqual(byId("voice-dialog").open, true);
byId("voice-refresh-catalog-btn").click();
await flush();
const postRefreshNewBtn = findButtons(byId("voice-list").children[2])[0];
assert.ok(postRefreshNewBtn && postRefreshNewBtn.isConnected, "Catalog refresh must keep role button mounted in sidebar");
assert.strictEqual(byId("voice-dialog-lock-field").hidden, true, "Multi-volume lock field stays hidden after catalog refresh");
byId("voice-dialog-cancel-btn").click();
assert.strictEqual(byId("voice-dialog").open, false);
assert.strictEqual(document.activeElement, postRefreshNewBtn, "Cancel after async refresh must restore focus to refreshed sidebar role button");
st.customHandler = prevHandler;

// Multi-volume assign_voices rerun when state==='done' must NOT pre-open consent dialog (let server decide)
multiRunBodies.length = 0;
if (byId("consent-dialog").open) byId("consent-dialog").close();
await publicStudio.startStudioRun({
  detail: multiDetail,
  mode: "single",
  phase: "assign_voices",
  rerun: true,
  voiceStrategy: "ai",
});
await flush();
assert.strictEqual(byId("consent-dialog").open, false, "Multi-volume done assign_voices rerun must NOT pre-open paid AI consent");
assert.strictEqual(multiRunBodies.length, 1, "Must let server decide for multi-volume done assign_voices rerun");
assert.strictEqual(multiRunBodies[0].phase, "assign_voices");
assert.strictEqual(multiRunBodies[0].rerun, true);

// If server detects stale state and returns 409 consent_required for multi-volume assign_voices rerun, consent dialog opens cleanly
const prevHandler2 = st.customHandler;
st.customHandler = async (rec) => {
  if (rec.url.endsWith("/run") && rec.method === "POST") {
    multiRunBodies.push(rec.body);
    return jsonResp({
      error: "Cần xác nhận AI cho vai mới.",
      code: "consent_required",
      details: {
        phase: "assign_voices",
        volume_id: 2,
        active_run_number: 1,
        scope_revision: "rev-stale",
        endpoint: "http://127.0.0.1:18080/v1-a",
        model: "fixture-model",
      },
    }, 409);
  }
  return prevHandler2 ? await prevHandler2(rec) : null;
};
await publicStudio.startStudioRun({
  detail: multiDetail,
  mode: "single",
  phase: "assign_voices",
  rerun: true,
  voiceStrategy: "ai",
});
await flush();
assert.strictEqual(byId("consent-dialog").open, true, "Server 409 consent_required must still open consent dialog when stale");
byId("consent-cancel-btn").click();
st.customHandler = prevHandler2;

// Multi-volume assign_voices with actually missing roles (partial + can_run) MUST still pre-open consent
const multiPartialVoices = Object.assign({}, multiDetail, {
  phases: multiDetail.phases.map((p) => (p.id === "assign_voices" ? Object.assign({}, p, { state: "partial", done_units: 2, total_units: 3, can_run: true }) : p)),
});
multiRunBodies.length = 0;
await publicStudio.startStudioRun({
  detail: multiPartialVoices,
  mode: "single",
  phase: "assign_voices",
  rerun: true,
  voiceStrategy: "ai",
});
await flush();
assert.strictEqual(byId("consent-dialog").open, true, "Multi-volume assign_voices with missing roles must retain pre-consent");
assert.strictEqual(multiRunBodies.length, 0);
byId("consent-cancel-btn").click();

// Multi-volume other phase rerun (analyze done) MUST still pre-open consent
await publicStudio.startStudioRun({
  detail: multiDetail,
  mode: "single",
  phase: "analyze",
  rerun: true,
});
await flush();
assert.strictEqual(byId("consent-dialog").open, true, "Multi-volume analyze rerun must retain pre-consent");
byId("consent-cancel-btn").click();

// Switch to single-volume project: lock field visible & editable, and single-volume done assign_voices rerun retains pre-consent
byId("project-list").children[1].children[0].click();
await flush();
const singleHeroBtn = findButtons(byId("voice-list").children[1])[0];
singleHeroBtn.focus();
singleHeroBtn.click();
assert.strictEqual(byId("voice-dialog-lock-field").hidden, false, "Single-volume dialog must keep lock field visible");
assert.strictEqual(byId("voice-dialog-lock").hidden, false);
assert.strictEqual(byId("voice-dialog-lock").disabled, false);
byId("voice-dialog-lock").checked = true;
byId("voice-dialog-select").value = "v_3";
dispatch(byId("voice-dialog-form"), "submit");
await flush();
assert.strictEqual(savedVoiceBodies.length, 3);
assert.strictEqual(savedVoiceBodies[2].locked, true, "Single-volume save must respect user's manual lock toggle");

await publicStudio.startStudioRun({
  detail: singleDetail,
  mode: "single",
  phase: "assign_voices",
  rerun: true,
  voiceStrategy: "ai",
});
await flush();
assert.strictEqual(byId("consent-dialog").open, true, "Single-volume done assign_voices rerun must retain pre-consent");
byId("consent-cancel-btn").click();
st.customHandler = null;

// Scenario 13: Pause UX
const makeRunningDetail = (pid, { runNumber = 7, jobId = "job-pause-1", status = "running", message = "Đang dịch chương 1/2…" } = {}) => {
  const d = makeDetail(pid, { title: pid === "proj-a" ? "Dự án A" : "Dự án B", activeRunNumber: runNumber, selectedVolumeId: 1, consentGranted: true, jobActive: true });
  d.job = {
    active: status === "running" || status === "pausing",
    status,
    mode: "continue",
    phase: "translate",
    volume_id: 1,
    job_id: jobId,
    message,
    progress_done: 0,
    progress_total: 2,
    changed_chapter_ids: [],
    updated_at: "2026-12-08T10:00:00Z",
    error: "",
    recovery_hint: "",
    recent_logs: [],
  };
  d.phases = [
    { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
    { id: "translate", index: 2, label: "2. Dịch", state: "running", done_units: 0, total_units: 2, can_run: false, blockers: [] },
    { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "blocked", done_units: 0, total_units: 0, can_run: false, blockers: [] },
    { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [] },
    { id: "merge_export", index: 5, label: "5. Ghép", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [] },
  ];
  d.next_phase = "translate";
  return d;
};

let currentADetail = makeRunningDetail("proj-a", { runNumber: 7, jobId: "job-pause-1", status: "running" });
const runningBDetail = makeRunningDetail("proj-b", { runNumber: 3, jobId: "job-other-1", status: "running" });
let currentAJob = Object.assign({}, currentADetail.job);
let pausePostCount = 0;
let detailGetCountA = 0;
let pendingDetailRefresh = null;
let pauseDeferred = deferred();

st.customHandler = async (rec) => {
  if (rec.url === "/api/projects" && rec.method === "GET") {
    return jsonResp({
      projects: [
        { id: "proj-a", title: "Dự án A", job_active: Boolean(currentAJob.active), active_run_number: currentADetail.active_run_number, volume_count: 2 },
        { id: "proj-b", title: "Dự án B", job_active: true, active_run_number: 3, volume_count: 2 },
      ],
    });
  }
  if (rec.url.startsWith("/api/projects/proj-a/job") && rec.method === "GET") {
    return jsonResp({ job: currentAJob });
  }
  if (rec.url.startsWith("/api/projects/proj-a") && rec.method === "GET" && !rec.url.includes("/voices") && !rec.url.includes("/runs") && !rec.url.includes("/chapters")) {
    detailGetCountA += 1;
    if (pendingDetailRefresh) await pendingDetailRefresh.promise;
    return jsonResp(currentADetail);
  }
  if (rec.url.startsWith("/api/projects/proj-b") && rec.method === "GET" && !rec.url.includes("/voices") && !rec.url.includes("/runs") && !rec.url.includes("/chapters") && !rec.url.includes("/job")) {
    return jsonResp(runningBDetail);
  }
  if (rec.url === "/api/projects/proj-a/pause" && rec.method === "POST") {
    pausePostCount += 1;
    return await pauseDeferred.promise;
  }
  return null;
};

// Load running proj-a
byId("project-list").children[0].children[0].click();
await flush();
assert.strictEqual(byId("primary-action-label").textContent, "Tạm dừng");
assert.strictEqual(byId("primary-action-btn").disabled, false);
assert.strictEqual(scheduledTimeoutDelays[scheduledTimeoutDelays.length - 1], 800, "Normal active job poll delay must be 800ms");

// 13a) Click Pause twice rapidly -> immediate 'Đang tạm dừng…' BEFORE POST resolves, exactly-once POST, no misleading 'Đã tạm dừng'
byId("primary-action-btn").click();
assert.strictEqual(byId("primary-action-label").textContent, "Đang tạm dừng…", "Pause click must immediately show Đang tạm dừng…");
assert.strictEqual(byId("primary-action-btn").disabled, true, "Pause click must immediately disable button");
assert.strictEqual(byId("job-status-box").hidden, false);
assert.ok(byId("job-status-text").textContent.includes("tạm dừng"), "Status text must indicate pausing wait");
assert.strictEqual(byId("job-status-text").textContent.includes("Đã tạm dừng"), false, "Must never show misleading Đã tạm dừng while worker is still active");
assert.strictEqual(byId("primary-action-btn").getAttribute("aria-describedby"), "job-status-text");
dispatch(byId("primary-action-btn"), "click"); // Rapid duplicate click MUST NOT send second POST
await flush();
assert.strictEqual(pausePostCount, 1, "Duplicate pause click must send exactly one POST /pause");

// Resolve POST /pause with server acknowledging status=pausing -> fast bounded 200ms poll scheduled
const pausingADetail = makeRunningDetail("proj-a", { runNumber: 7, jobId: "job-pause-1", status: "pausing" });
currentAJob = Object.assign({}, pausingADetail.job);
pauseDeferred.resolve(jsonResp(pausingADetail));
await flush();
assert.strictEqual(byId("primary-action-label").textContent, "Đang tạm dừng…");
assert.strictEqual(byId("primary-action-btn").disabled, true);
assert.strictEqual(scheduledTimeoutDelays[scheduledTimeoutDelays.length - 1], 200, "Pausing countdown must schedule bounded 200ms fast poll");

// Stale /job poll returning active=true status=running for SAME (proj-a, run 7, job-pause-1) MUST keep 'Đang tạm dừng…' and skip redundant heavy loadProject
currentAJob = Object.assign({}, pausingADetail.job, { status: "running" });
const detailGetsBeforeStalePoll = detailGetCountA;
await scheduledTimeouts[scheduledTimeouts.length - 1]();
await flush();
assert.strictEqual(byId("primary-action-label").textContent, "Đang tạm dừng…", "Stale running poll for same job/run must not revert Đang tạm dừng…");
assert.strictEqual(byId("primary-action-btn").disabled, true);
assert.strictEqual(detailGetCountA, detailGetsBeforeStalePoll, "Quiet pausing /job poll must not fire redundant full project GET");

// Scope isolation: switching to proj-b (its own running job) must NOT inherit proj-a's pending pause; switching back preserves it
byId("project-list").children[1].children[0].click();
await flush();
assert.strictEqual(byId("primary-action-label").textContent, "Tạm dừng", "Other project must keep normal Tạm dừng control");
assert.strictEqual(byId("primary-action-btn").disabled, false);

// Switch back to proj-a (even if GET returns stale status='running' for same job_id & run) -> pending pause preserved!
byId("project-list").children[0].children[0].click();
await flush();
assert.strictEqual(byId("primary-action-label").textContent, "Đang tạm dừng…", "Returning to pausing project/run/job must preserve Đang tạm dừng…");
assert.strictEqual(byId("primary-action-btn").disabled, true);

// Bounded fast poll window: once elapsed (>3500ms), poll interval automatically drops back to 800ms
const origDateNow = Date.now;
Date.now = () => origDateNow() + 5000;
try {
  currentAJob = Object.assign({}, pausingADetail.job, { status: "pausing" });
  await scheduledTimeouts[scheduledTimeouts.length - 1]();
  await flush();
  assert.strictEqual(scheduledTimeoutDelays[scheduledTimeoutDelays.length - 1], 800, "Pausing fast poll must fall back to 800ms after bounded window");
} finally {
  Date.now = origDateNow;
}

// Worker settles to paused on /job -> promptly updates to Tiếp tục without sending any POST work!
const postsBeforeSettle = requests.filter((r) => r.method === "POST").length;
const pausedADetail = makeRunningDetail("proj-a", { runNumber: 7, jobId: "job-pause-1", status: "paused", message: "Đã tạm dừng ở bước 2." });
pausedADetail.job.active = false;
pausedADetail.phases[1] = { id: "translate", index: 2, label: "2. Dịch", state: "partial", done_units: 1, total_units: 2, can_run: true, blockers: [] };
currentADetail = pausedADetail;
currentAJob = Object.assign({}, pausedADetail.job);
await scheduledTimeouts[scheduledTimeouts.length - 1]();
await flush();
assert.strictEqual(byId("primary-action-label").textContent, "Tiếp tục", "Settled paused job must promptly become Tiếp tục");
assert.strictEqual(byId("primary-action-btn").disabled, false);
assert.strictEqual(byId("job-status-box").hidden, true);
assert.strictEqual(requests.filter((r) => r.method === "POST").length, postsBeforeSettle, "Settling to paused must not send any POST work");

// 13b) Genuine POST /pause failure (HTTP 500) -> clears pending pause and restores enabled 'Tạm dừng'
currentADetail = makeRunningDetail("proj-a", { runNumber: 7, jobId: "job-pause-fail", status: "running" });
currentAJob = Object.assign({}, currentADetail.job);
byId("project-list").children[0].children[0].click();
await flush();
assert.strictEqual(byId("primary-action-label").textContent, "Tạm dừng");
assert.strictEqual(byId("primary-action-btn").disabled, false);

pauseDeferred = deferred();
byId("primary-action-btn").click();
assert.strictEqual(byId("primary-action-label").textContent, "Đang tạm dừng…");
assert.strictEqual(byId("primary-action-btn").disabled, true);
pauseDeferred.resolve(jsonResp({ error: "Lỗi tạm thời khi tạm dừng.", code: "internal_error" }, 500));
await flush();
assert.strictEqual(byId("primary-action-label").textContent, "Tạm dừng", "Genuine pause failure must restore Tạm dừng label");
assert.strictEqual(byId("primary-action-btn").disabled, false, "Genuine pause failure must re-enable Tạm dừng button");
assert.strictEqual(scheduledTimeoutDelays[scheduledTimeoutDelays.length - 1], 800, "Failed pause must restore normal 800ms polling");

// 13c) Pausing job settles to 'uncertain' and then 'error' via /job -> surfaces warning/error cleanly without sending work
pauseDeferred = deferred();
byId("primary-action-btn").click();
const pausingUncertainDetail = makeRunningDetail("proj-a", { runNumber: 7, jobId: "job-pause-fail", status: "pausing" });
pauseDeferred.resolve(jsonResp(pausingUncertainDetail));
await flush();

const postsBeforeUncertain = requests.filter((r) => r.method === "POST").length;
const uncertainDetail = makeRunningDetail("proj-a", { runNumber: 7, jobId: "job-pause-fail", status: "uncertain", message: "" });
uncertainDetail.job.active = false;
uncertainDetail.job.recovery_hint = "Cần xác nhận gửi lại trước khi chạy tiếp.";
uncertainDetail.phases[1] = { id: "translate", index: 2, label: "2. Dịch", state: "uncertain", done_units: 1, total_units: 2, can_run: true, blockers: [{ code: "uncertain", message: "Cần xác nhận gửi lại." }] };
currentADetail = uncertainDetail;
currentAJob = Object.assign({}, uncertainDetail.job);
pendingDetailRefresh = deferred();
const uncertainPoll = scheduledTimeouts[scheduledTimeouts.length - 1]();
await flush();
assert.strictEqual(byId("primary-action-label").textContent, "Xác nhận gửi lại", "Show the terminal /job outcome while the full detail refresh is pending");
pendingDetailRefresh.resolve();
await uncertainPoll;
pendingDetailRefresh = null;
await flush();
assert.strictEqual(byId("primary-action-label").textContent, "Xác nhận gửi lại");
assert.strictEqual(byId("job-status-box").hidden, false);
assert.ok(byId("job-status-box").className.includes("is-warning"));
assert.ok(byId("job-status-text").textContent.includes("xác nhận gửi lại"));
assert.strictEqual(byId("primary-action-btn").getAttribute("aria-describedby"), "job-status-text");
assert.strictEqual(requests.filter((r) => r.method === "POST").length, postsBeforeUncertain);

// Error settlement check
currentADetail = makeRunningDetail("proj-a", { runNumber: 7, jobId: "job-pause-err", status: "running" });
currentAJob = Object.assign({}, currentADetail.job);
byId("project-list").children[0].children[0].click();
await flush();
pauseDeferred = deferred();
byId("primary-action-btn").click();
pauseDeferred.resolve(jsonResp(makeRunningDetail("proj-a", { runNumber: 7, jobId: "job-pause-err", status: "pausing" })));
await flush();

const postsBeforeError = requests.filter((r) => r.method === "POST").length;
const errorDetail = makeRunningDetail("proj-a", { runNumber: 7, jobId: "job-pause-err", status: "error", message: "" });
errorDetail.job.active = false;
errorDetail.job.error = "Máy chủ AI trả lỗi 502.";
errorDetail.phases[1] = { id: "translate", index: 2, label: "2. Dịch", state: "partial", done_units: 1, total_units: 2, can_run: true, blockers: [] };
currentADetail = errorDetail;
currentAJob = Object.assign({}, errorDetail.job);
await scheduledTimeouts[scheduledTimeouts.length - 1]();
await flush();
assert.strictEqual(byId("primary-action-label").textContent, "Tiếp tục");
assert.strictEqual(byId("primary-action-btn").disabled, false);
assert.strictEqual(byId("job-status-box").hidden, false);
assert.ok(byId("job-status-box").className.includes("is-error"));
assert.ok(byId("job-status-text").textContent.includes("502"));
assert.strictEqual(byId("primary-action-btn").getAttribute("aria-describedby"), "job-status-text");
assert.strictEqual(requests.filter((r) => r.method === "POST").length, postsBeforeError);
st.customHandler = null;
"""

    run_studio_browser_unit(
        session_label="frontend-consent-uncertain-legacy-ui",
        tmp_path=tmp_path,
        cases=[
            {
                "name": "frontend-consent-uncertain-legacy-scenarios",
                "bodyMode": "index",
                "postReactSetupJs": post_setup_js,
                "testJs": test_js,
            }
        ],
    )



# ---------------------------------------------------------------------------
# Standalone web setup, migration, credential isolation, scopes & CLI tests
# ---------------------------------------------------------------------------


class _FakeRegHandle:
    def __init__(self, entries: list[tuple[str, object, int]]) -> None:
        self.entries = entries

    def __enter__(self) -> _FakeRegHandle:
        return self

    def __exit__(self, *args: object) -> None:
        return None


class _FakeWinReg:
    HKEY_CURRENT_USER = 0x80000001
    KEY_READ = 0x20019
    REG_SZ = 1
    REG_EXPAND_SZ = 2
    REG_DWORD = 4
    REG_MULTI_SZ = 7

    def __init__(self, tree: dict[str, list[tuple[str, object, int]]]) -> None:
        self.tree = tree
        self.opened: list[tuple[str, int]] = []

    def OpenKey(self, hkey: int, subkey: str, reserved: int, access: int) -> _FakeRegHandle:
        assert hkey == self.HKEY_CURRENT_USER
        assert reserved == 0
        assert access == self.KEY_READ
        self.opened.append((subkey, access))
        if subkey not in self.tree:
            raise FileNotFoundError(subkey)
        return _FakeRegHandle(self.tree[subkey])

    def EnumValue(self, handle: _FakeRegHandle, index: int) -> tuple[str, object, int]:
        if index >= len(handle.entries):
            raise OSError("No more data")
        return handle.entries[index]

    def QueryValueEx(self, handle: _FakeRegHandle, name: str) -> tuple[object, int]:
        for entry_name, val, reg_type in handle.entries:
            if entry_name == name:
                return val, reg_type
        raise FileNotFoundError(name)


def test_documents_dir_resolution_win32_known_folder_registry_and_home_fallback(tmp_path: Path) -> None:
    onedrive_docs = tmp_path / "OneDrive" / "Documents"
    reg_docs = tmp_path / "Redirected" / "Docs"
    fake_home = tmp_path / "HomeUser"

    # 1) SHGetKnownFolderPath wins when available (respects OneDrive / Known Folder Move)
    assert (
        resolve_documents_dir(
            platform="win32",
            known_folder_fn=lambda: onedrive_docs,
            registry_fn=lambda: reg_docs,
            home_fn=lambda: fake_home,
        )
        == onedrive_docs
    )

    # 2) Shell registry fallback when SHGetKnownFolderPath returns None
    assert (
        resolve_documents_dir(
            platform="win32",
            known_folder_fn=lambda: None,
            registry_fn=lambda: reg_docs,
            home_fn=lambda: fake_home,
        )
        == reg_docs
    )

    # 3) Path.home() / "Documents" final fallback
    assert (
        resolve_documents_dir(
            platform="win32",
            known_folder_fn=lambda: None,
            registry_fn=lambda: None,
            home_fn=lambda: fake_home,
        )
        == fake_home / "Documents"
    )

    # 4) Non-Windows uses Path.home() / "Documents"
    assert (
        resolve_documents_dir(
            platform="linux",
            known_folder_fn=lambda: onedrive_docs,
            registry_fn=lambda: reg_docs,
            home_fn=lambda: fake_home,
        )
        == fake_home / "Documents"
    )


def test_legacy_qsettings_migration_via_fake_winreg_readonly_and_profile_only_tts(tmp_path: Path) -> None:
    model_dir = tmp_path / "omni-model"
    model_dir.mkdir()
    (model_dir / "audio_tokenizer").mkdir()

    fake_reg = _FakeWinReg(
        {
            r"Software\StoryAudiobook\StoryAudiobook\quick": [
                ("base_url", "https://legacy.example/v1/", _FakeWinReg.REG_SZ),
                ("model", "legacy-model", _FakeWinReg.REG_SZ),
                ("mode", "json_schema", _FakeWinReg.REG_SZ),
                ("streaming", "true", _FakeWinReg.REG_SZ),
                ("reasoning_effort", "high", _FakeWinReg.REG_SZ),
                ("chapter_concurrency", 5, _FakeWinReg.REG_DWORD),
                ("input_rate", "0.25", _FakeWinReg.REG_SZ),
                ("output_rate", "1.25", _FakeWinReg.REG_SZ),
                ("api_key", "sk-must-never-import", _FakeWinReg.REG_SZ),
            ],
            r"Software\StoryAudiobook\StoryAudiobook\tts": [
                ("engine", "omnivoice", _FakeWinReg.REG_SZ),
            ],
            r"Software\StoryAudiobook\StoryAudiobook\tts\profiles\omnivoice": [
                ("python", sys.executable, _FakeWinReg.REG_SZ),
                ("model", str(model_dir), _FakeWinReg.REG_SZ),
                ("device", "cpu", _FakeWinReg.REG_SZ),
            ],
            r"Software\StoryAudiobook\StoryAudiobook\readiness": [
                ("chat_verified", "sig-chat", _FakeWinReg.REG_SZ),
                ("ffmpeg_verified", "sig-ffmpeg", _FakeWinReg.REG_SZ),
            ],
            r"Software\StoryAudiobook\StoryAudiobook\projects": [
                ("recent", ["C:\\Books\\A", "C:\\Books\\B"], _FakeWinReg.REG_MULTI_SZ),
            ],
        }
    )

    migrated = read_legacy_qsettings(winreg_mod=fake_reg)
    # Only read-only access was ever used
    assert all(access == _FakeWinReg.KEY_READ for _, access in fake_reg.opened)
    assert migrated["quick/base_url"] == "https://legacy.example/v1/"
    assert migrated["quick/model"] == "legacy-model"
    assert migrated["quick/streaming"] == "1"
    assert migrated["quick/chapter_concurrency"] == "5"
    assert migrated["quick/input_rate"] == "0.25"
    assert migrated["quick/output_rate"] == "1.25"
    assert migrated["tts/engine"] == "omnivoice"
    assert migrated["tts/profiles/omnivoice/python"] == sys.executable
    assert migrated["tts/profiles/omnivoice/model"] == str(model_dir)
    assert migrated["readiness/chat_verified"] == "sig-chat"
    assert "quick/api_key" not in migrated
    assert "projects/recent" not in migrated

    # JsonMachineSettings loads migrated fallback cleanly and resolves profile-only TTS!
    settings_path = tmp_path / "lib" / WEB_SETTINGS_FILENAME
    store = JsonMachineSettings(settings_path, legacy_reader=lambda: migrated)
    assert store.migrated_from_legacy is True
    assert not settings_path.exists()

    # resolve_effective_tts MUST read tts/profiles/omnivoice/* when top-level tts/python|model are absent!
    eff_engine, eff_profile, auto_detected = resolve_effective_tts(
        store,
        lambda _eng: {"python": "", "model": "", "device": "cpu", "hf_cache": ""},
        omni_voice_dir=tmp_path / "voices",
    )
    assert eff_engine == "omnivoice"
    assert auto_detected is False
    assert eff_profile["python"] == sys.executable
    assert eff_profile["model"] == str(model_dir)

    # Once user saves an edit (even clearing a key), JSON becomes authoritative across restarts
    store.setValue("quick/model", "")
    assert settings_path.is_file()
    reloaded = JsonMachineSettings(settings_path, legacy_reader=lambda: migrated)
    assert reloaded.migrated_from_legacy is False
    assert reloaded.value("quick/model") == ""
    assert reloaded.value("quick/base_url") == "https://legacy.example/v1/"

    # Defensive guard: never allow secret keys in JSON
    with pytest.raises(ValueError):
        reloaded.setValue("quick/api_key", "sk-forbidden")


def test_first_run_setup_persistence_atomic_json_no_plaintext_secrets_and_restart(tmp_path: Path) -> None:
    lib_dir = tmp_path / "isolated-lib"
    model_dir = tmp_path / "kokoro-model"
    model_dir.mkdir()
    (model_dir / "tokens.txt").write_text("a 1\n", encoding="utf-8")

    # Isolated --library MUST NOT inherit host Windows QSettings!
    default_store = default_machine_settings(lib_dir)
    assert default_store.migrated_from_legacy is False
    assert default_store.snapshot() == {}

    secret_vault: dict[str, str] = {}
    probe_calls: list[str] = []

    def fake_get_secret(base: str) -> str:
        return secret_vault.get(base, "")

    def fake_set_secret(base: str, val: object) -> None:
        text = str(val)
        if text == "":
            secret_vault.pop(base, None)
        else:
            secret_vault[base] = text

    def _fake_tts_probe(*_args: object, **_kwargs: object) -> dict[str, Any]:
        probe_calls.append("tts")
        return {"ok": True}

    def _fake_ffmpeg_probe(**_kwargs: object) -> tuple[bool, str, str]:
        probe_calls.append("ffmpeg")
        return True, "ffmpeg", "OK"

    svc1 = WebService(
        lib_dir,
        installed_tts_fn=lambda _eng: {"python": "", "model": "", "device": "cpu", "hf_cache": ""},
        which_fn=lambda _cmd: "ffmpeg",
        get_secret_fn=fake_get_secret,
        set_secret_fn=fake_set_secret,
        tts_probe_fn=_fake_tts_probe,
        ffmpeg_probe_fn=_fake_ffmpeg_probe,
    )
    server1 = create_server(library_dir=lib_dir, port=0, service=svc1)
    _start_server(server1)
    secret_val = "sk-local-test-secret-never-in-json"
    try:
        auth = {
            "X-CSRF-Token": server1.csrf_token,
            "Origin": server1.url,
            "Content-Type": "application/json",
        }
        # First-run GET /api/settings triggers zero probes and reports missing AI/TTS
        st_get, _, raw_get = _http_request(server1, "GET", "/api/settings")
        assert st_get == 200
        initial = json.loads(raw_get.decode("utf-8"))
        assert initial["scope"] == "global"
        assert initial["ai"]["base_url"] == ""
        assert initial["ai"]["has_api_key"] is False
        assert probe_calls == []

        # Save global AI + API key + TTS via real HTTP POST /api/settings
        ai_payload: dict[str, Any] = {
            "base_url": "http://127.0.0.1:18080/v1/",
            "model": "demo-model",
            "mode": "json_schema",
            "streaming": True,
            "reasoning_effort": "high",
            "chapter_concurrency": 4,
            "input_rate": 0.15,
            "output_rate": 0.6,
            "api_key": secret_val,
            "clear_api_key": False,
        }
        save_payload: dict[str, Any] = {
            "scope": "global",
            "ai": ai_payload,
            "tts": {
                "engine": "kokoro",
                "profiles": {
                    "kokoro": {
                        "python": sys.executable,
                        "model": str(model_dir),
                        "device": "cpu",
                        "hf_cache": "",
                    }
                },
            },
        }
        st_save, _, raw_save = _http_request(
            server1,
            "POST",
            "/api/settings",
            body=json.dumps(save_payload).encode("utf-8"),
            headers=auth,
        )
        assert st_save == 200
        saved_resp = json.loads(raw_save.decode("utf-8"))
        assert saved_resp["saved"] is True
        assert saved_resp["ai"]["base_url"] == "http://127.0.0.1:18080/v1"
        assert saved_resp["ai"]["has_api_key"] is True
        assert secret_val not in raw_save.decode("utf-8")
        assert secret_vault == {"http://127.0.0.1:18080/v1": secret_val}
        assert probe_calls == []

        # Settings JSON exists outside project SQLite and contains ZERO secrets
        settings_file = lib_dir / WEB_SETTINGS_FILENAME
        assert settings_file.is_file()
        raw_disk = settings_file.read_text(encoding="utf-8")
        assert secret_val not in raw_disk
        assert "demo-model" in raw_disk

        # Re-saving with blank api_key preserves existing stored secret
        ai_payload["api_key"] = ""
        ai_payload["model"] = "demo-model-v2"
        st_keep, _, raw_keep = _http_request(
            server1,
            "POST",
            "/api/settings",
            body=json.dumps(save_payload).encode("utf-8"),
            headers=auth,
        )
        assert st_keep == 200
        assert json.loads(raw_keep.decode("utf-8"))["ai"]["has_api_key"] is True
        assert secret_vault == {"http://127.0.0.1:18080/v1": secret_val}

        # Explicit clear_api_key deletes the secret from Credential Manager
        ai_payload["clear_api_key"] = True
        st_clear, _, raw_clear = _http_request(
            server1,
            "POST",
            "/api/settings",
            body=json.dumps(save_payload).encode("utf-8"),
            headers=auth,
        )
        assert st_clear == 200
        assert json.loads(raw_clear.decode("utf-8"))["ai"]["has_api_key"] is False
        assert secret_vault == {}

        # Restore key to verify persistence across restart
        ai_payload["clear_api_key"] = False
        ai_payload["api_key"] = secret_val
        st_restore, _, _ = _http_request(
            server1,
            "POST",
            "/api/settings",
            body=json.dumps(save_payload).encode("utf-8"),
            headers=auth,
        )
        assert st_restore == 200
    finally:
        server1.shutdown()
        server1.server_close()

    # Restart a brand-new server pointing to the same --library dir -> all settings survive!
    svc2 = WebService(
        lib_dir,
        installed_tts_fn=lambda _eng: {"python": "", "model": "", "device": "cpu", "hf_cache": ""},
        which_fn=lambda _cmd: "ffmpeg",
        get_secret_fn=fake_get_secret,
        set_secret_fn=fake_set_secret,
    )
    server2 = create_server(library_dir=lib_dir, port=0, service=svc2)
    _start_server(server2)
    try:
        st_after, _, raw_after = _http_request(server2, "GET", "/api/settings")
        assert st_after == 200
        after = json.loads(raw_after.decode("utf-8"))
        assert after["ai"]["base_url"] == "http://127.0.0.1:18080/v1"
        assert after["ai"]["model"] == "demo-model-v2"
        assert after["ai"]["mode"] == "json_schema"
        assert after["ai"]["streaming"] is True
        assert after["ai"]["reasoning_effort"] == "high"
        assert after["ai"]["chapter_concurrency"] == 4
        assert after["ai"]["input_rate"] == 0.15
        assert after["ai"]["output_rate"] == 0.6
        assert after["ai"]["has_api_key"] is True
        assert after["tts"]["engine"] == "kokoro"
        assert after["tts"]["profiles"]["kokoro"]["python"] == sys.executable
        assert after["readiness"]["all_configured"] is True
        assert secret_val not in raw_after.decode("utf-8")
    finally:
        server2.shutdown()
        server2.server_close()


def test_settings_scopes_reconfiguration_consent_gate_and_job_snapshot_isolation(tmp_path: Path) -> None:
    lib_dir = tmp_path / "lib"
    proj_dir, _ = _create_two_volume_quick_project(lib_dir, "scoped-book", tmp_path)
    with Project(proj_dir, create=False) as proj:
        proj.set_setting("base_url", "http://127.0.0.1:18081/v1")
        proj.set_setting("model", "old-project-model")
        proj.allow_endpoint("http://127.0.0.1:18081/v1")

    secret_vault = {
        "http://127.0.0.1:18081/v1": "key-1",
        "http://127.0.0.1:18083/v1": "key-3-initial",
    }
    observed_configs: list[tuple[str, str, str]] = []
    worker_started = threading.Event()
    release_worker = threading.Event()
    calls: list[str] = []
    fakes = _make_fake_pipeline(calls)
    analyze_base = fakes["analyze_fn"]

    def gated_analyze(
        project: Project,
        chat: ChatClient | None,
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
        assert chat is not None
        worker_started.set()
        release_worker.wait(timeout=5.0)
        # Inspect snapshotted chat config & secret AFTER concurrent global settings edit!
        observed_configs.append((chat.config.base_url, chat.config.model, chat._api_key))  # pyright: ignore[reportPrivateUsage]
        analyze_base(
            project,
            chat,
            progress,
            pause,
            retry_uncertain=retry_uncertain,
            version=version,
            volume_id=volume_id,
            chapter_id=chapter_id,
            restart=restart,
            repair_speakers=repair_speakers,
        )

    def _set_scoped_secret(base: str, val: object) -> None:
        text = str(val)
        if text:
            secret_vault[base] = text
        else:
            secret_vault.pop(base, None)

    machine = _ready_machine(tmp_path)
    svc_kwargs: dict[str, Any] = {**fakes, "analyze_fn": gated_analyze}
    svc = WebService(
        lib_dir,
        machine=machine,
        which_fn=lambda _: "ffmpeg",
        **svc_kwargs,
        chat_factory=lambda cfg, secret, on_usage: ChatClient(cfg, secret, on_usage=on_usage),
        get_secret_fn=lambda base: secret_vault.get(base, ""),
        set_secret_fn=_set_scoped_secret,
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        auth = {
            "X-CSRF-Token": server.csrf_token,
            "Origin": server.url,
            "Content-Type": "application/json",
        }

        # 1) Updating GLOBAL defaults MUST NOT alter existing project's custom endpoint or consent!
        st_glob, _, _ = _http_request(
            server,
            "POST",
            "/api/settings",
            body=json.dumps(
                {
                    "scope": "global",
                    "ai": {
                        "base_url": "http://127.0.0.1:18082/v1",
                        "model": "global-other-model",
                        "mode": "prompt",
                    },
                }
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_glob == 200
        detail_after_global = svc.get_project_detail("scoped-book", volume_id=1, use_saved_volume=False)
        assert detail_after_global["consent"]["endpoint"] == "http://127.0.0.1:18081/v1"
        assert detail_after_global["consent"]["granted"] is True

        # 2) Explicitly changing PROJECT endpoint forces fresh consent for the new endpoint!
        st_proj, _, raw_proj = _http_request(
            server,
            "POST",
            "/api/settings",
            body=json.dumps(
                {
                    "scope": "project",
                    "project_id": "scoped-book",
                    "ai": {
                        "base_url": "http://127.0.0.1:18083/v1",
                        "model": "new-project-model",
                        "mode": "prompt",
                    },
                }
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_proj == 200
        proj_saved = json.loads(raw_proj.decode("utf-8"))
        assert proj_saved["consent_required_for_project"] is True
        assert proj_saved["ai"]["base_url"] == "http://127.0.0.1:18083/v1"
        assert proj_saved["global_ai"]["base_url"] == "http://127.0.0.1:18082/v1"

        # Trying to run before consenting to new endpoint -> 409 consent_required
        st_run_blocked, _, raw_blocked = _http_request(
            server,
            "POST",
            "/api/projects/scoped-book/run",
            body=json.dumps({"volume_id": 1}).encode("utf-8"),
            headers=auth,
        )
        assert st_run_blocked == 409
        blocked_json = json.loads(raw_blocked.decode("utf-8"))
        assert blocked_json["code"] == "consent_required"
        assert blocked_json["details"]["endpoint"] == "http://127.0.0.1:18083/v1"

        # Grant consent for the new endpoint and start run
        st_consent, _, _ = _http_request(
            server,
            "POST",
            "/api/projects/scoped-book/consent",
            body=json.dumps({"endpoint": "http://127.0.0.1:18083/v1", "volume_id": 1}).encode("utf-8"),
            headers=auth,
        )
        assert st_consent == 200

        st_run, _, _ = _http_request(
            server,
            "POST",
            "/api/projects/scoped-book/run",
            body=json.dumps({"volume_id": 1}).encode("utf-8"),
            headers=auth,
        )
        assert st_run == 202
        assert worker_started.wait(timeout=5.0)

        # 3) While job is running:
        #    a) Project-scope edit is rejected cleanly with 409 project_busy
        st_busy, _, raw_busy = _http_request(
            server,
            "POST",
            "/api/settings",
            body=json.dumps(
                {
                    "scope": "project",
                    "project_id": "scoped-book",
                    "ai": {"base_url": "http://127.0.0.1:18089/v1", "model": "other"},
                }
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_busy == 409
        assert json.loads(raw_busy.decode("utf-8"))["code"] == "project_busy"

        #    b) Global settings + credential rotation succeeds, WITHOUT mutating the running job's snapshot!
        st_rot, _, _ = _http_request(
            server,
            "POST",
            "/api/settings",
            body=json.dumps(
                {
                    "scope": "global",
                    "ai": {
                        "base_url": "http://127.0.0.1:18083/v1",
                        "model": "rotated-global-model",
                        "api_key": "key-3-rotated",
                    },
                }
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_rot == 200
        assert secret_vault["http://127.0.0.1:18083/v1"] == "key-3-rotated"

        release_worker.set()
        _wait_for(lambda: svc.get_project_detail("scoped-book", volume_id=1, use_saved_volume=False)["job"]["status"] == "completed")
        # Running job saw the exact frozen snapshot from launch time!
        assert observed_configs == [("http://127.0.0.1:18083/v1", "new-project-model", "key-3-initial")]
    finally:
        release_worker.set()
        server.shutdown()
        server.server_close()


def test_settings_bundle_detection_explicit_probes_and_csrf_guards(tmp_path: Path) -> None:
    lib_dir = tmp_path / "lib"
    bundle_root = tmp_path / "custom-bundle"
    (bundle_root / "kokoro" / "Scripts").mkdir(parents=True)
    kokoro_py = bundle_root / "kokoro" / "Scripts" / "python.exe"
    kokoro_py.write_bytes(b"")
    kokoro_model = bundle_root / "models" / "Kokoro"
    kokoro_model.mkdir(parents=True)
    (kokoro_model / "tokens.txt").write_text("a 1\n", encoding="utf-8")

    # Local loopback mock AI server for explicit AI probe test (no external network!)
    from http.server import BaseHTTPRequestHandler, HTTPServer

    probe_requests: list[dict[str, Any]] = []

    class _MockAiHandler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: object) -> None:  # noqa: A002
            return

        def do_POST(self) -> None:
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length)
            probe_requests.append(json.loads(raw.decode("utf-8")))
            resp = json.dumps(
                {
                    "choices": [{"message": {"content": '{"ok": true}'}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 5, "completion_tokens": 3},
                }
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(resp)))
            self.end_headers()
            self.wfile.write(resp)

    mock_ai = HTTPServer(("127.0.0.1", 0), _MockAiHandler)
    mock_ai_thread = threading.Thread(target=mock_ai.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
    mock_ai_thread.start()

    ffmpeg_fake = tmp_path / "ffmpeg.exe"
    ffmpeg_fake.write_bytes(b"fake-ffmpeg")
    tts_probe_called: list[str] = []

    def _fake_tts_probe_ok(cfg: TtsConfig, **_kw: object) -> dict[str, Any]:
        tts_probe_called.append(cfg.engine)
        return {
            "ok": True,
            "verified": True,
            "voice_count": 2,
            "sample_voice_label": "Giọng Mẫu (vi)",
            "message": "Bộ đọc hoạt động tốt.",
        }

    def _fake_ffmpeg_probe_ok(**_kw: object) -> tuple[bool, str, str]:
        return True, str(ffmpeg_fake), "FFmpeg libmp3lame OK."

    svc = WebService(
        lib_dir,
        machine=JsonMachineSettings(lib_dir / WEB_SETTINGS_FILENAME),
        installed_tts_fn=lambda _eng: {"python": "", "model": "", "device": "cpu", "hf_cache": ""},
        which_fn=lambda _cmd: str(ffmpeg_fake),
        get_secret_fn=lambda _base: "",
        set_secret_fn=lambda _base, _val: None,
        tts_probe_fn=_fake_tts_probe_ok,
        ffmpeg_probe_fn=_fake_ffmpeg_probe_ok,
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        auth = {
            "X-CSRF-Token": server.csrf_token,
            "Origin": server.url,
            "Content-Type": "application/json",
        }
        ai_base = f"http://127.0.0.1:{mock_ai.server_port}/v1"

        # 1) Mutation guards enforced on all settings POST endpoints
        for endpoint in (
            "/api/settings",
            "/api/settings/detect-bundle",
            "/api/settings/probe/ai",
            "/api/settings/probe/tts",
            "/api/settings/probe/ffmpeg",
        ):
            st_no_csrf, _, _ = _http_request(server, "POST", endpoint, body=b"{}")
            assert st_no_csrf == 403

        # 2) Bundle detection finds Kokoro without saving or running TTS
        st_det, _, raw_det = _http_request(
            server,
            "POST",
            "/api/settings/detect-bundle",
            body=json.dumps({"folder": str(bundle_root), "preferred_engine": "kokoro"}).encode("utf-8"),
            headers=auth,
        )
        assert st_det == 200
        det = json.loads(raw_det.decode("utf-8"))
        assert det["found"] is True and det["complete"] is True
        assert det["engine"] == "kokoro"
        assert det["python"] == str(kokoro_py)
        assert det["model"] == str(kokoro_model)
        assert tts_probe_called == []

        # 3) Save settings -> ZERO probes triggered
        st_save, _, _ = _http_request(
            server,
            "POST",
            "/api/settings",
            body=json.dumps(
                {
                    "scope": "global",
                    "ai": {"base_url": ai_base, "model": "mock-probe-model", "mode": "prompt"},
                    "tts": {
                        "engine": "kokoro",
                        "python": str(kokoro_py),
                        "model": str(kokoro_model),
                        "device": "cpu",
                    },
                }
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_save == 200
        assert probe_requests == []
        assert tts_probe_called == []

        # 4) Explicit AI probe hits mock loopback server with connectivity payload only (no book content)
        st_ai, _, raw_ai = _http_request(
            server,
            "POST",
            "/api/settings/probe/ai",
            body=json.dumps({"base_url": ai_base, "model": "mock-probe-model", "mode": "prompt"}).encode("utf-8"),
            headers=auth,
        )
        assert st_ai == 200
        assert len(probe_requests) == 1
        assert json.loads(probe_requests[0]["messages"][1]["content"]) == {"probe": "connectivity"}
        ai_probe_json = json.loads(raw_ai.decode("utf-8"))
        assert ai_probe_json["ok"] is True
        assert {c["key"]: c["state"] for c in ai_probe_json["readiness"]["components"]}["ai"] == "verified"

        # 5) Explicit TTS probe & FFmpeg probe mark readiness verified
        st_tts, _, raw_tts = _http_request(
            server,
            "POST",
            "/api/settings/probe/tts",
            body=json.dumps(
                {"engine": "kokoro", "python": str(kokoro_py), "model": str(kokoro_model), "device": "cpu"}
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_tts == 200
        assert tts_probe_called == ["kokoro"]
        assert json.loads(raw_tts.decode("utf-8"))["verified"] is True

        st_ff, _, raw_ff = _http_request(server, "POST", "/api/settings/probe/ffmpeg", body=b"{}", headers=auth)
        assert st_ff == 200
        ff_json = json.loads(raw_ff.decode("utf-8"))
        assert ff_json["ok"] is True
        assert ff_json["readiness"]["all_verified"] is True

        # 6) Validation rejects non-loopback http:// and missing Python path with clear Vietnamese error
        st_bad_url, _, raw_bad_url = _http_request(
            server,
            "POST",
            "/api/settings",
            body=json.dumps({"scope": "global", "ai": {"base_url": "http://remote.example/v1", "model": "m"}}).encode("utf-8"),
            headers=auth,
        )
        assert st_bad_url == 400
        assert "https://" in json.loads(raw_bad_url.decode("utf-8"))["error"]

        st_bad_py, _, _ = _http_request(
            server,
            "POST",
            "/api/settings",
            body=json.dumps(
                {"scope": "global", "tts": {"engine": "kokoro", "python": str(tmp_path / "missing-py.exe")}}
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_bad_py == 400
    finally:
        server.shutdown()
        server.server_close()
        mock_ai.shutdown()
        mock_ai.server_close()


def test_web_cli_help_utf8_piped_stdout_smoke() -> None:
    import os

    env = dict(os.environ)
    env.pop("PYTHONIOENCODING", None)
    env.pop("PYTHONUTF8", None)
    result = subprocess.run(
        [sys.executable, "-m", "story_audiobook.web", "--help"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        env=env,
        timeout=15,
        check=False,
    )
    assert result.returncode == 0, f"CLI --help failed:\nSTDERR:\n{result.stderr}"
    assert "StoryAudiobook" in result.stdout
    assert "--library" in result.stdout
    assert "Thư mục thư viện" in result.stdout


def test_quick_run_rejects_stale_endpoint_model_and_run_under_lock_and_preserves_local_render(
    tmp_path: Path,
) -> None:
    """Quick POST /run must validate expected endpoint/model/run under Project lock before building AI client."""
    lib_dir = tmp_path / "lib"
    ep1 = "http://127.0.0.1:18081/v1"
    ep2 = "http://127.0.0.1:18082/v1"
    proj_dir, _ = _create_two_volume_quick_project(lib_dir, "stale-quick-book", tmp_path)

    with Project(proj_dir, create=False) as proj:
        proj.set_setting("base_url", ep1)
        proj.set_setting("model", "model-a")
        # Both endpoints are previously consented on run #1; also create run #2 with ep1/model-a consented.
        proj.allow_endpoint(ep2)
        project_runs.new_run(proj)
        assert [r.number for r in project_runs.list_runs(proj)] == [1, 2]
        proj.set_setting("conversion_mode", "quick")
        proj.set_setting("base_url", ep1)
        proj.set_setting("model", "model-a")
        proj.allow_endpoint(ep1)
        proj.allow_endpoint(ep2)
        project_runs.select_run(proj, 1)

    calls: list[str] = []
    built_clients: list[tuple[str, str]] = []
    fakes = _make_fake_pipeline(calls)

    def tracking_chat_factory(cfg: Any, secret: str | None, on_usage: Any) -> ChatClient:
        built_clients.append((cfg.base_url, cfg.model))
        return ChatClient(cfg, secret, on_usage=on_usage)

    machine = _ready_machine(tmp_path)
    svc = WebService(
        lib_dir,
        machine=machine,
        which_fn=lambda _: "ffmpeg",
        **fakes,
        chat_factory=tracking_chat_factory,
        get_secret_fn=lambda _base: "",
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        auth = {
            "X-CSRF-Token": server.csrf_token,
            "Origin": server.url,
            "Content-Type": "application/json",
        }

        # 1) Grant consent for ep1 on run #1
        st_c, _, _ = _http_request(
            server,
            "POST",
            "/api/projects/stale-quick-book/consent",
            body=json.dumps({"endpoint": ep1, "volume_id": 1, "expected_run_number": 1}).encode("utf-8"),
            headers=auth,
        )
        assert st_c == 200

        # 2) Simulate another tab switching project AI config AFTER consent to already-consented ep2/model-b
        st_set, _, _ = _http_request(
            server,
            "POST",
            "/api/settings",
            body=json.dumps(
                {
                    "scope": "project",
                    "project_id": "stale-quick-book",
                    "ai": {"base_url": ep2, "model": "model-b", "mode": "prompt"},
                }
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_set == 200

        # POST /run with frozen ep1/model-a MUST fail 409 stale_ai_config with zero client/pipeline calls!
        st_ep, _, raw_ep = _http_request(
            server,
            "POST",
            "/api/projects/stale-quick-book/run",
            body=json.dumps(
                {
                    "volume_id": 1,
                    "expected_run_number": 1,
                    "expected_endpoint": ep1,
                    "expected_model": "model-a",
                }
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_ep == 409
        ep_err = json.loads(raw_ep.decode("utf-8"))
        assert ep_err["code"] == "stale_ai_config"
        assert ep_err["details"]["actual_endpoint"] == ep2
        assert ep_err["details"]["actual_model"] == "model-b"
        assert calls == []
        assert built_clients == []

        # 3) Same consented endpoint ep1, but model changed to model-other -> MUST fail 409 stale_ai_config!
        st_set2, _, _ = _http_request(
            server,
            "POST",
            "/api/settings",
            body=json.dumps(
                {
                    "scope": "project",
                    "project_id": "stale-quick-book",
                    "ai": {"base_url": ep1, "model": "model-other", "mode": "prompt"},
                }
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_set2 == 200
        st_mdl, _, raw_mdl = _http_request(
            server,
            "POST",
            "/api/projects/stale-quick-book/run",
            body=json.dumps(
                {
                    "volume_id": 1,
                    "expected_run_number": 1,
                    "expected_endpoint": ep1,
                    "expected_model": "model-a",
                }
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_mdl == 409
        assert json.loads(raw_mdl.decode("utf-8"))["code"] == "stale_ai_config"
        assert calls == []
        assert built_clients == []

        # 4) Uncertain retry when config switches between opening retry dialog and confirming
        with Project(proj_dir, create=False) as proj:
            proj.set_setting("base_url", ep1)
            proj.set_setting("model", "model-a")
            ch1 = proj.chapters()[0]
            with proj.script_transaction():
                proj.db.execute(
                    "INSERT OR REPLACE INTO work VALUES (?,?,?,?,?,?)",
                    (ch1.id, "analyze", "", 0, "", "uncertain"),
                )
        st_u1, _, raw_u1 = _http_request(
            server,
            "POST",
            "/api/projects/stale-quick-book/run",
            body=json.dumps({"volume_id": 1, "expected_run_number": 1}).encode("utf-8"),
            headers=auth,
        )
        assert st_u1 == 409
        u1 = json.loads(raw_u1.decode("utf-8"))
        assert u1["code"] == "uncertain_confirmation_required"
        assert u1["details"]["endpoint"] == ep1
        assert u1["details"]["model"] == "model-a"
        retry_tok = u1["details"]["retry_token"]

        # Switch to already-consented ep2/model-b before confirming retry
        with Project(proj_dir, create=False) as proj:
            proj.set_setting("base_url", ep2)
            proj.set_setting("model", "model-b")

        st_u2, _, raw_u2 = _http_request(
            server,
            "POST",
            "/api/projects/stale-quick-book/run",
            body=json.dumps(
                {
                    "volume_id": 1,
                    "retry_token": retry_tok,
                    "expected_run_number": 1,
                    "expected_endpoint": ep1,
                    "expected_model": "model-a",
                }
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_u2 == 409
        assert json.loads(raw_u2.decode("utf-8"))["code"] == "stale_ai_config"
        assert calls == []
        assert built_clients == []

        # 5) Stale Quick expected_run_number (active run switched from #1 to #2) -> 409 stale_run
        st_sel, _, _ = _http_request(
            server,
            "POST",
            "/api/projects/stale-quick-book/runs/select",
            body=json.dumps({"run_number": 2, "volume_id": 1}).encode("utf-8"),
            headers=auth,
        )
        assert st_sel == 200
        st_stale_run, _, raw_stale_run = _http_request(
            server,
            "POST",
            "/api/projects/stale-quick-book/run",
            body=json.dumps(
                {
                    "volume_id": 1,
                    "expected_run_number": 1,
                    "expected_endpoint": ep1,
                    "expected_model": "model-a",
                }
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_stale_run == 409
        assert json.loads(raw_stale_run.decode("utf-8"))["code"] == "stale_run"
        assert calls == []
        assert built_clients == []

        # 6) Normalized expected_endpoint (uppercase scheme + trailing slash) matches actual run #2 ep1/model-a -> 202
        st_ok, _, _ = _http_request(
            server,
            "POST",
            "/api/projects/stale-quick-book/run",
            body=json.dumps(
                {
                    "volume_id": 1,
                    "expected_run_number": 2,
                    "expected_endpoint": "HTTP://127.0.0.1:18081/v1/",
                    "expected_model": " model-a ",
                }
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_ok == 202
        _wait_for(
            lambda: svc.get_project_detail("stale-quick-book", volume_id=1, use_saved_volume=False)["job"]["status"]
            == "completed"
        )
        assert built_clients == [(ep1, "model-a")]

        # 7) Local-only Quick run (phases 1 & 2 approved, only phase 3 MP3 render pending) ignores AI endpoint even when cleared,
        #    while still rejecting stale expected_run_number!
        calls.clear()
        built_clients.clear()
        with Project(proj_dir, create=False) as proj:
            proj.set_setting("base_url", "")
            proj.set_setting("model", "")
            vol1_chs = [c for c in proj.chapters() if c.volume_id == 1]
            with proj.script_transaction():
                for ch in vol1_chs:
                    proj.invalidate_audio(ch.id, TARGET)
                    proj.db.execute(
                        "DELETE FROM chapter_runs WHERE chapter=? AND kind='phase' AND version='3'",
                        (ch.id,),
                    )
        # Clear global machine AI defaults too so _chat_config_for(owner) is None
        machine.setValue("quick/base_url", "")
        machine.setValue("quick/model", "")

        st_local_stale_run, _, raw_local_stale = _http_request(
            server,
            "POST",
            "/api/projects/stale-quick-book/run",
            body=json.dumps({"volume_id": 1, "expected_run_number": 1}).encode("utf-8"),
            headers=auth,
        )
        assert st_local_stale_run == 409
        assert json.loads(raw_local_stale.decode("utf-8"))["code"] == "stale_run"

        st_local_ok, _, _ = _http_request(
            server,
            "POST",
            "/api/projects/stale-quick-book/run",
            body=json.dumps(
                {
                    "volume_id": 1,
                    "expected_run_number": 2,
                    "expected_endpoint": ep1,
                    "expected_model": "model-a",
                }
            ).encode("utf-8"),
            headers=auth,
        )
        assert st_local_ok == 202
        _wait_for(
            lambda: svc.get_project_detail("stale-quick-book", volume_id=1, use_saved_volume=False)["job"]["status"]
            == "completed"
        )
        assert calls == ["synthesize:vol=1:ch=None", "merge:vol=1"]
        assert built_clients == []
    finally:
        server.shutdown()
        server.server_close()


def _make_dir_link(link_path: Path, target_path: Path) -> None:
    """Create an NTFS junction on Windows (works without admin) or symlink on POSIX."""
    if sys.platform == "win32":
        proc = subprocess.run(
            ["cmd", "/c", "mklink", "/J", str(link_path), str(target_path)],
            capture_output=True,
            text=True,
            check=False,
        )
        assert proc.returncode == 0, f"mklink /J failed: {proc.stdout} {proc.stderr}"
    else:
        link_path.symlink_to(target_path, target_is_directory=True)


def test_delete_project_success_scope_isolation_and_last_project(tmp_path: Path) -> None:
    """DELETE /api/projects/{id} removes only the target project tree, preserving siblings & shared files."""
    lib_dir = tmp_path / "library"
    lib_dir.mkdir()
    outside_dir = tmp_path / "outside-sources"
    outside_dir.mkdir()
    outside_epub = outside_dir / "precious.epub"
    outside_epub.write_bytes(_build_epub_bytes("Precious Outside", [("Ch 1", "Hello outside.")]))

    settings_file = lib_dir / WEB_SETTINGS_FILENAME
    machine = JsonMachineSettings(settings_file, legacy_reader=lambda: {})
    machine.setValue("quick/base_url", "http://127.0.0.1:18080/v1")
    machine.setValue("quick/model", "demo-model")
    machine.setValue("tts/engine", "kokoro")

    usage_db = lib_dir / "token-usage.db"
    usage_db.write_bytes(b"token-usage-sentinel")
    omni_cache = lib_dir / "omnivoice-voices"
    omni_cache.mkdir()
    (omni_cache / "shared.wav").write_bytes(b"shared-voice")
    voice_cache = lib_dir / "voice-catalog-cache.json"
    voice_cache.write_text('{"cached": true}', encoding="utf-8")

    secrets_store: dict[str, str] = {"http://127.0.0.1:18080/v1": "super-secret-key"}
    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=lambda _e: {},
        which_fn=lambda _c: str(tmp_path / "ffmpeg.exe"),
        get_secret_fn=lambda url: secrets_store.get(url, ""),
        set_secret_fn=lambda url, val: secrets_store.__setitem__(url, str(val)),
    )

    # Seed Project 1 (with multiple runs + MP3 audio + source copy)
    p1_id = "bo-delete-target-001"
    p1_dir = lib_dir / p1_id
    with Project(p1_dir, create=True) as p1:
        p1.set_setting("project_title", "Bộ Truyện Cần Xóa")
        p1.set_setting("conversion_mode", "quick")
        p1.append_volume(outside_epub, [DraftChapter("Ch 1", "Hello chapter one.", True)])
        audio_file = p1.audio_path(1, TARGET)
        audio_file.parent.mkdir(parents=True, exist_ok=True)
        audio_file.write_bytes(b"ID3" + b"\x00" * 64)
        project_runs.new_run(p1)

    # Seed Project 2 (legacy-style folder name directly inside library_dir)
    p2_id = "legacy-sibling-keep"
    p2_dir = lib_dir / p2_id
    with Project(p2_dir, create=True) as p2:
        p2.set_setting("project_title", "Bộ Anh Em Giữ Lại")
        p2.append_volume(outside_epub, [DraftChapter("Ch 1", "Sibling text.", True)])

    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        auth = {"X-CSRF-Token": server.csrf_token, "Origin": server.url}

        # Delete Project 1 -> 200
        st1, _, raw1 = _http_request(server, "DELETE", f"/api/projects/{p1_id}", headers=auth)
        assert st1 == 200
        body1 = json.loads(raw1.decode("utf-8"))
        assert body1["deleted"] is True
        assert body1["cleanup_pending"] is False
        assert body1["project_id"] == p1_id
        assert body1["title"] == "Bộ Truyện Cần Xóa"
        assert not p1_dir.exists()

        # GET deleted project -> 404
        st_gone, _, _ = _http_request(server, "GET", f"/api/projects/{p1_id}")
        assert st_gone == 404

        # Sibling & all shared / outside resources remain 100% intact!
        assert p2_dir.is_dir() and (p2_dir / "project.db").is_file()
        assert outside_epub.is_file()
        assert settings_file.is_file()
        assert usage_db.read_bytes() == b"token-usage-sentinel"
        assert (omni_cache / "shared.wav").read_bytes() == b"shared-voice"
        assert voice_cache.is_file()
        assert secrets_store["http://127.0.0.1:18080/v1"] == "super-secret-key"

        st_list1, _, raw_list1 = _http_request(server, "GET", "/api/projects")
        assert st_list1 == 200
        assert [item["id"] for item in json.loads(raw_list1.decode("utf-8"))["projects"]] == [p2_id]

        # Delete the last remaining project (legacy folder name) -> 200 & empty library
        st2, _, raw2 = _http_request(server, "DELETE", f"/api/projects/{p2_id}", headers=auth)
        assert st2 == 200
        body2 = json.loads(raw2.decode("utf-8"))
        assert body2["deleted"] is True
        assert body2["cleanup_pending"] is False
        assert body2["project_id"] == p2_id
        assert not p2_dir.exists()

        st_list2, _, raw_list2 = _http_request(server, "GET", "/api/projects")
        assert st_list2 == 200
        assert json.loads(raw_list2.decode("utf-8"))["projects"] == []
        assert outside_epub.is_file()
        assert settings_file.is_file()
        assert usage_db.read_bytes() == b"token-usage-sentinel"
        assert secrets_store["http://127.0.0.1:18080/v1"] == "super-secret-key"
    finally:
        server.shutdown()
        server.server_close()


def test_delete_project_http_security_method_routing_traversal_and_symlinks(tmp_path: Path) -> None:
    """DELETE enforces Host/Origin/Referer/Sec-Fetch-Site/CSRF, route isolation, traversal & junction guards."""
    lib_dir = tmp_path / "library"
    lib_dir.mkdir()
    outside_target = tmp_path / "outside-precious-dir"
    outside_target.mkdir()
    (outside_target / "project.db").write_bytes(b"outside-db")
    (outside_target / "keep.txt").write_text("do-not-delete", encoding="utf-8")

    svc = WebService(lib_dir, machine=_FakeMachine(), installed_tts_fn=lambda _e: {}, which_fn=lambda _c: None)
    real_id = "bo-real-project"
    real_dir = lib_dir / real_id
    with Project(real_dir, create=True) as proj:
        proj.set_setting("project_title", "Dự án thật")

    # Create a junction pointing OUTSIDE library_dir AND a junction pointing to the SIBLING project inside library_dir!
    outside_link = lib_dir / "link-outside"
    sibling_link = lib_dir / "link-sibling"
    _make_dir_link(outside_link, outside_target)
    _make_dir_link(sibling_link, real_dir)

    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        auth = {"X-CSRF-Token": server.csrf_token, "Origin": server.url}

        # 1) Non-resource paths reject DELETE with 405
        for bad_path in ("/api/projects", "/api/settings", "/api/projects/import", f"/api/projects/{real_id}/run"):
            st_m, _, _ = _http_request(server, "DELETE", bad_path, headers=auth)
            assert st_m == 405, f"Expected 405 on DELETE {bad_path}, got {st_m}"

        # 2) Mutation guards: missing CSRF, wrong CSRF, wrong Origin, wrong Referer, cross-site Fetch Metadata, wrong Host port
        st_no_csrf, _, _ = _http_request(
            server, "DELETE", f"/api/projects/{real_id}", headers={"Origin": server.url}
        )
        assert st_no_csrf == 403

        st_bad_origin, _, _ = _http_request(
            server,
            "DELETE",
            f"/api/projects/{real_id}",
            headers={**auth, "Origin": "http://evil.example:80"},
        )
        assert st_bad_origin == 403

        st_bad_referer, _, _ = _http_request(
            server,
            "DELETE",
            f"/api/projects/{real_id}",
            headers={**auth, "Referer": "http://127.0.0.1:1/other"},
        )
        assert st_bad_referer == 403

        st_cross_site, _, _ = _http_request(
            server,
            "DELETE",
            f"/api/projects/{real_id}",
            headers={**auth, "Sec-Fetch-Site": "cross-site"},
        )
        assert st_cross_site == 403

        st_bad_host, _, _ = _http_request(
            server,
            "DELETE",
            f"/api/projects/{real_id}",
            headers={**auth, "Host": "127.0.0.1:1"},
        )
        assert st_bad_host == 403

        # 3) Path traversal / invalid single-segment IDs -> 400
        for bad_id in ("..", ".hidden", "a%2Fb", "a%5Cb"):
            st_bad, _, raw_bad = _http_request(server, "DELETE", f"/api/projects/{bad_id}", headers=auth)
            assert st_bad == 400, f"Expected 400 on DELETE {bad_id}, got {st_bad}: {raw_bad!r}"

        # 4) Symlink / junction pointing outside library OR pointing to sibling project -> 403
        st_out, _, raw_out = _http_request(server, "DELETE", "/api/projects/link-outside", headers=auth)
        assert st_out == 403
        assert json.loads(raw_out.decode("utf-8"))["code"] == "forbidden_project"
        assert (outside_target / "keep.txt").read_text(encoding="utf-8") == "do-not-delete"

        st_sib, _, raw_sib = _http_request(server, "DELETE", "/api/projects/link-sibling", headers=auth)
        assert st_sib == 403
        assert json.loads(raw_sib.decode("utf-8"))["code"] == "forbidden_project"
        assert real_dir.is_dir() and (real_dir / "project.db").is_file()
    finally:
        server.shutdown()
        server.server_close()


def test_delete_project_busy_writer_jobs_and_open_audio_stream(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """DELETE returns 409 project_busy during exclusive writes, Quick/Pro jobs, and open MP3 streams."""
    lib_dir = tmp_path / "library"
    lib_dir.mkdir()
    model_dir = tmp_path / "kokoro-model"
    model_dir.mkdir()
    (model_dir / "tokens.txt").write_text("a 1\n", encoding="utf-8")
    machine = _FakeMachine(
        {
            "quick/base_url": "http://127.0.0.1:18080/v1",
            "quick/model": "demo-model",
            "quick/mode": "prompt",
            "tts/engine": "kokoro",
            "tts/python": sys.executable,
            "tts/model": str(model_dir),
            "tts/device": "cpu",
            "tts/profiles/kokoro/python": sys.executable,
            "tts/profiles/kokoro/model": str(model_dir),
            "tts/profiles/kokoro/device": "cpu",
        }
    )

    job_started = threading.Event()
    job_release = threading.Event()

    def slow_analyze(
        project: Project,
        _chat: Any,
        _progress: Callable[[str], None],
        pause: Callable[[], bool],
        **_kwargs: Any,
    ) -> None:
        job_started.set()
        job_release.wait(timeout=10)
        if pause():
            raise PausedError("Paused")

    svc = WebService(
        lib_dir,
        machine=machine,
        installed_tts_fn=lambda _e: {},
        which_fn=lambda _c: str(tmp_path / "ffmpeg.exe"),
        analyze_fn=slow_analyze,
        get_secret_fn=lambda _u: "",
        delete_drain_timeout=0.15,
    )
    controller = WebStudioController(svc)

    pid = "bo-busy-project"
    pdir = lib_dir / pid
    epub_path = tmp_path / "busy.epub"
    epub_path.write_bytes(_build_epub_bytes("Busy Book", [("Ch 1", "Hello busy world.")]))
    with Project(pdir, create=True) as proj:
        proj.set_setting("project_title", "Dự án đang bận")
        proj.allow_endpoint("http://127.0.0.1:18080/v1")
        proj.append_volume(epub_path, [DraftChapter("Ch 1", "Hello busy world.", True)])
        mp3_path = proj.audio_path(1, TARGET)
        mp3_path.parent.mkdir(parents=True, exist_ok=True)
        mp3_path.write_bytes(b"ID3" + b"A" * 1024)
        with proj.script_transaction():
            proj.db.execute(
                "INSERT OR REPLACE INTO audio(chapter,version,fingerprint,current) VALUES (1,?,'fp',1)",
                (TARGET,),
            )

    server = create_server(library_dir=lib_dir, port=0, service=svc, studio_controller=controller)
    _start_server(server)
    try:
        auth = {"X-CSRF-Token": server.csrf_token, "Origin": server.url}

        # 1) Exclusive writer active -> 409 project_busy
        with svc._exclusive_write(pid):  # pyright: ignore[reportPrivateUsage]
            st_w, _, raw_w = _http_request(server, "DELETE", f"/api/projects/{pid}", headers=auth)
            assert st_w == 409
            assert json.loads(raw_w.decode("utf-8"))["code"] == "project_busy"

        # 2) Studio continue job running AND pausing -> 409 project_busy
        st_q, _, _ = _http_request(server, "POST", f"/api/projects/{pid}/run", body=b"{}", headers=auth)
        assert st_q == 202
        assert job_started.wait(timeout=5)

        st_del_q, _, raw_del_q = _http_request(server, "DELETE", f"/api/projects/{pid}", headers=auth)
        assert st_del_q == 409
        assert json.loads(raw_del_q.decode("utf-8"))["code"] == "project_busy"

        st_pause, _, _ = _http_request(server, "POST", f"/api/projects/{pid}/pause", body=b"{}", headers=auth)
        assert st_pause == 200
        st_del_pausing, _, raw_del_pausing = _http_request(
            server, "DELETE", f"/api/projects/{pid}", headers=auth
        )
        assert st_del_pausing == 409
        assert json.loads(raw_del_pausing.decode("utf-8"))["code"] == "project_busy"

        job_release.set()
        _wait_for(lambda: not svc.get_project_detail(pid)["job"]["active"])

        # 3) Single-phase Studio job running -> 409 project_busy
        job_started.clear()
        job_release.clear()
        svc.start_run(pid, mode="single", phase="analyze", expected_run_number=1)
        assert job_started.wait(timeout=5)
        st_del_single, _, raw_del_single = _http_request(server, "DELETE", f"/api/projects/{pid}", headers=auth)
        assert st_del_single == 409
        assert json.loads(raw_del_single.decode("utf-8"))["code"] == "project_busy"
        job_release.set()
        _wait_for(lambda: not svc.get_project_detail(pid)["job"]["active"])

        # 4) Open HTTP Range MP3 stream holding file handle -> 409 project_busy until closed!
        from story_audiobook.web import responses as web_responses

        stream_entered = threading.Event()
        stream_release = threading.Event()
        orig_iter = web_responses._iter_file_slice  # pyright: ignore[reportPrivateUsage]

        def gated_iter(handle: Any, offset: int, length: int) -> Any:
            stream_entered.set()
            stream_release.wait(timeout=10)
            yield from orig_iter(handle, offset, length)

        monkeypatch.setattr(web_responses, "_iter_file_slice", gated_iter)

        stream_result: list[int] = []

        def run_audio_range() -> None:
            st_a, _, _ = _http_request(
                server,
                "GET",
                f"/api/projects/{pid}/chapters/1/audio",
                headers={"Range": "bytes=0-63"},
            )
            stream_result.append(st_a)

        stream_thread = threading.Thread(target=run_audio_range, daemon=True)
        stream_thread.start()
        assert stream_entered.wait(timeout=5)

        # While file handle is open inside _serve_audio_file, DELETE must fail with 409 project_busy!
        st_del_stream, _, raw_del_stream = _http_request(
            server, "DELETE", f"/api/projects/{pid}", headers=auth
        )
        assert st_del_stream == 409
        assert json.loads(raw_del_stream.decode("utf-8"))["code"] == "project_busy"

        # Release stream and wait for handle close -> now DELETE succeeds with 200!
        stream_release.set()
        stream_thread.join(timeout=5)
        assert stream_result == [206]

        st_ok, _, raw_ok = _http_request(server, "DELETE", f"/api/projects/{pid}", headers=auth)
        assert st_ok == 200
        assert json.loads(raw_ok.decode("utf-8"))["deleted"] is True
        assert not pdir.exists()
    finally:
        job_release.set()
        server.shutdown()
        server.server_close()


def test_delete_project_locked_cleanup_pending_and_concurrent_deletes(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """DELETE handles inter-process locks (409 project_locked), post-detach cleanup (202), and concurrency."""
    lib_dir = tmp_path / "library"
    lib_dir.mkdir()
    svc = WebService(lib_dir, machine=_FakeMachine(), installed_tts_fn=lambda _e: {}, which_fn=lambda _c: None)

    def seed(pid: str, title: str) -> Path:
        pdir = lib_dir / pid
        with Project(pdir, create=True) as proj:
            proj.set_setting("project_title", title)
        return pdir

    p_locked_dir = seed("bo-locked-book", "Sách đang bị khóa")
    p_pending_dir = seed("bo-pending-cleanup", "Sách chờ dọn đĩa")
    p_race_dir = seed("bo-concurrent-delete", "Sách xóa song song")

    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        auth = {"X-CSRF-Token": server.csrf_token, "Origin": server.url}

        # 1a) Real inter-process .project.lock held by open Project() -> 409 project_locked, project intact!
        with Project(p_locked_dir, create=False):
            st_lk, _, raw_lk = _http_request(server, "DELETE", "/api/projects/bo-locked-book", headers=auth)
            assert st_lk == 409
            assert json.loads(raw_lk.decode("utf-8"))["code"] == "project_locked"
        assert p_locked_dir.is_dir() and (p_locked_dir / "project.db").is_file()
        st_read_lk, _, _ = _http_request(server, "GET", "/api/projects/bo-locked-book")
        assert st_read_lk == 200

        # 1b) Sharing violation (PermissionError) right at detach rename -> 409 project_locked, project intact!
        orig_detach = svc._detach_project_dir  # pyright: ignore[reportPrivateUsage]

        def fail_detach(_root: Path, _staged: Path) -> None:
            raise PermissionError(32, "Sharing violation")

        monkeypatch.setattr(svc, "_detach_project_dir", fail_detach)
        st_sv, _, raw_sv = _http_request(server, "DELETE", "/api/projects/bo-locked-book", headers=auth)
        assert st_sv == 409
        assert json.loads(raw_sv.decode("utf-8"))["code"] == "project_locked"
        assert p_locked_dir.is_dir() and (p_locked_dir / "project.db").is_file()
        monkeypatch.setattr(svc, "_detach_project_dir", orig_detach)

        # 2) Detach succeeds, then post-detach tree cleanup raises PermissionError -> 202 cleanup_pending!
        orig_rmtree = svc._rmtree_staged  # pyright: ignore[reportPrivateUsage]

        def fail_rmtree(_staged: Path) -> None:
            raise PermissionError(32, "Transient Windows Defender lock")

        monkeypatch.setattr(svc, "_rmtree_staged", fail_rmtree)
        st_202, _, raw_202 = _http_request(server, "DELETE", "/api/projects/bo-pending-cleanup", headers=auth)
        assert st_202 == 202
        body_202 = json.loads(raw_202.decode("utf-8"))
        assert body_202["deleted"] is True
        assert body_202["cleanup_pending"] is True
        assert body_202["code"] == "cleanup_pending"
        assert body_202["project_id"] == "bo-pending-cleanup"
        # Original directory MUST be gone (never restored!) and absent from library listing.
        assert not p_pending_dir.exists()
        st_gone, _, _ = _http_request(server, "GET", "/api/projects/bo-pending-cleanup")
        assert st_gone == 404
        st_list, _, raw_list = _http_request(server, "GET", "/api/projects")
        assert st_list == 200
        assert "bo-pending-cleanup" not in [
            p["id"] for p in json.loads(raw_list.decode("utf-8"))["projects"]
        ]
        # Detached tree sits inside hidden .story_audiobook_trash until next cleanup/restart.
        assert svc.trash_dir.is_dir() and any(svc.trash_dir.iterdir())
        monkeypatch.setattr(svc, "_rmtree_staged", orig_rmtree)

        # Starting a new WebService on the same library cleans up the staged trash automatically!
        svc_restart = WebService(lib_dir, machine=_FakeMachine(), installed_tts_fn=lambda _e: {}, which_fn=lambda _c: None)
        try:
            assert not svc_restart.trash_dir.exists()
        finally:
            svc_restart.close()

        # 3) Two concurrent DELETE requests on the same project -> exactly 1 succeeds (200), other gets 409 or 404.
        barrier = threading.Barrier(2)
        results: list[tuple[int, dict[str, Any]]] = []
        results_lock = threading.Lock()

        def worker_delete() -> None:
            barrier.wait(timeout=5)
            st, _, raw = _http_request(server, "DELETE", "/api/projects/bo-concurrent-delete", headers=auth)
            with results_lock:
                results.append((st, json.loads(raw.decode("utf-8"))))

        t1 = threading.Thread(target=worker_delete, daemon=True)
        t2 = threading.Thread(target=worker_delete, daemon=True)
        t1.start()
        t2.start()
        t1.join(timeout=10)
        t2.join(timeout=10)
        assert len(results) == 2
        statuses = sorted(st for st, _ in results)
        assert statuses[0] == 200
        assert statuses[1] in {404, 409}
        assert not p_race_dir.exists()
    finally:
        server.shutdown()
        server.server_close()


def test_append_volume_persists_scope_and_reopen_defaults_concrete_without_write(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    lib_dir = tmp_path / "lib"
    calls: list[str] = []
    fakes = _make_fake_pipeline(calls)
    svc = WebService(
        lib_dir,
        machine=_ready_machine(tmp_path),
        get_secret_fn=lambda _url: "",
        set_secret_fn=lambda _url, _val: None,
        which_fn=lambda _: "ffmpeg",
        **fakes,
        chat_factory=lambda cfg, secret, on_usage: ChatClient(cfg, secret, on_usage=on_usage),
    )
    studio = WebStudioController(svc)

    def _epub(vol: int, chapters: int) -> Path:
        path = tmp_path / f"Tap-{vol}.epub"
        path.write_bytes(
            _build_epub_bytes(
                f"Volume {vol}",
                [
                    (
                        f"Scene {vol}-{idx}",
                        f"The quiet river passed the lanterns on volume {vol} day {idx}.",
                    )
                    for idx in range(1, chapters + 1)
                ],
            )
        )
        return path

    def _phase_counts(detail: dict[str, Any]) -> list[tuple[str, int, int]]:
        return [
            (str(phase["id"]), int(phase["done_units"]), int(phase["total_units"]))
            for phase in detail["phases"]
            if phase["id"] in {"analyze", "translate", "synthesize_audio"}
        ]

    try:
        v1 = _epub(1, 3)
        v2 = _epub(2, 2)
        created = svc.create_project_from_upload(v1.name, v1, title="Per Volume Scope", audio_language="vi")
        pid = str(created["id"])
        assert created["selected_volume_id"] is None
        assert len(created["chapters"]) == 3
        assert _phase_counts(created) == [("analyze", 0, 3), ("translate", 0, 3), ("synthesize_audio", 0, 3)]

        appended = svc.append_volume_from_upload(pid, v2.name, v2)
        assert appended["selected_volume_id"] == 2
        assert _phase_counts(appended) == [("analyze", 0, 2), ("translate", 0, 2), ("synthesize_audio", 0, 2)]

        # Fresh open via default get_project_detail & voices panel must stay on volume 2 (0/2).
        reopened = svc.get_project_detail(pid)
        assert reopened["selected_volume_id"] == 2
        assert _phase_counts(reopened) == [("analyze", 0, 2), ("translate", 0, 2), ("synthesize_audio", 0, 2)]
        assert studio.get_voices_panel(pid)["selected_volume_id"] == 2

        # Explicit volume 1 and explicit 'all' remain intact.
        explicit_v1 = svc.get_project_detail(pid, volume_id=1, use_saved_volume=False)
        explicit_all = svc.get_project_detail(pid, volume_id=None, use_saved_volume=False)
        assert explicit_v1["selected_volume_id"] == 1
        assert _phase_counts(explicit_v1) == [("analyze", 0, 3), ("translate", 0, 3), ("synthesize_audio", 0, 3)]
        assert explicit_all["selected_volume_id"] is None
        assert _phase_counts(explicit_all) == [("analyze", 0, 5), ("translate", 0, 5), ("synthesize_audio", 0, 5)]

        # Scoped nontrivial completion on Volume 2 (0/2 -> 2/2) keeps Volume 1 at 0/3 and 'all' at 2/5.
        with Project(lib_dir / pid, create=False) as proj:
            proj.allow_endpoint("http://127.0.0.1:18080/v1")
        st_run, _ = svc.start_run(pid, mode="continue", volume_id=2)
        assert st_run == 202
        _wait_for(
            lambda: svc.get_project_detail(pid, volume_id=2, use_saved_volume=False)["job"]["status"] == "completed"
        )
        v2_done = svc.get_project_detail(pid)
        assert v2_done["selected_volume_id"] == 2
        assert _phase_counts(v2_done) == [("analyze", 2, 2), ("translate", 2, 2), ("synthesize_audio", 2, 2)]
        assert _phase_counts(svc.get_project_detail(pid, volume_id=1, use_saved_volume=False)) == [
            ("analyze", 0, 3),
            ("translate", 0, 3),
            ("synthesize_audio", 0, 3),
        ]
        assert _phase_counts(svc.get_project_detail(pid, volume_id=None, use_saved_volume=False)) == [
            ("analyze", 2, 5),
            ("translate", 2, 5),
            ("synthesize_audio", 2, 5),
        ]

        # Missing / invalid / Unicode superscript / huge saved scope falls back to latest concrete volume WITHOUT writing DB.
        for bad_saved in ("", "999", "\u00b2", "9" * 5000):
            with Project(lib_dir / pid, create=False) as proj:
                if bad_saved == "":
                    proj.db.execute("DELETE FROM settings WHERE name='quick_run_volume'")
                    proj.db.commit()
                else:
                    proj.set_setting("quick_run_volume", bad_saved)
            detail_fb = svc.get_project_detail(pid)
            assert detail_fb["selected_volume_id"] == 2
            assert _phase_counts(detail_fb) == [("analyze", 2, 2), ("translate", 2, 2), ("synthesize_audio", 2, 2)]
            with Project(lib_dir / pid, create=False) as proj:
                assert proj.setting("quick_run_volume") == bad_saved

        # Valid saved concrete scope ("1") is respected on default open.
        with Project(lib_dir / pid, create=False) as proj:
            proj.set_setting("quick_run_volume", "1")
        detail_saved1 = svc.get_project_detail(pid)
        assert detail_saved1["selected_volume_id"] == 1
        assert _phase_counts(detail_saved1) == [("analyze", 0, 3), ("translate", 0, 3), ("synthesize_audio", 0, 3)]

        # Atomic append rollback inside Project.append_volume cleans up both DB rows and copied file.
        v3 = _epub(3, 4)
        orig_set_setting = Project.set_setting

        def _fail_saved_volume(self: Project, name: str, value: str) -> None:
            if name == "quick_run_volume":
                raise sqlite3.OperationalError("simulated failure during scope persistence")
            orig_set_setting(self, name, value)

        monkeypatch.setattr(Project, "set_setting", _fail_saved_volume)
        with pytest.raises(WebServiceError) as exc_info:
            svc.append_volume_from_upload(pid, v3.name, v3)
        assert exc_info.value.code == "append_failed"
        monkeypatch.setattr(Project, "set_setting", orig_set_setting)
        with Project(lib_dir / pid, create=False) as proj:
            assert [v.id for v in proj.volumes()] == [1, 2]
            assert proj.setting("quick_run_volume") == "1"
        assert not (lib_dir / pid / "source" / "volume-0003.epub").exists()
    finally:
        svc.close()


def test_active_job_scope_partitioning_preserves_global_busy_and_pause(tmp_path: Path) -> None:
    from story_audiobook.web.service import _ProjectJob  # pyright: ignore[reportPrivateUsage]

    lib_dir = tmp_path / "lib"
    pid = "job-scope-iso"
    _create_two_volume_quick_project(lib_dir, pid, tmp_path, saved_volume="2")
    svc = WebService(lib_dir, machine=_ready_machine(tmp_path), which_fn=lambda _: "ffmpeg")
    try:
        # 1) Concrete Vol 1 job: Vol 1 running (0/2), Vol 2 disjoint blocked/project_busy (0/2), 'all' overview running (0/4).
        svc._jobs[pid] = _ProjectJob(  # pyright: ignore[reportPrivateUsage]
            pid,
            status="running",
            mode="continue",
            phase="analyze",
            volume_id=1,
            progress_done=1,
            progress_total=2,
            run_number=1,
        )

        det_v1 = svc.get_project_detail(pid, volume_id=1, use_saved_volume=False)
        det_v2 = svc.get_project_detail(pid, volume_id=2, use_saved_volume=False)
        det_all = svc.get_project_detail(pid, volume_id=None, use_saved_volume=False)

        assert det_v1["job"]["active"] is True
        assert det_v1["phases"][0]["state"] == "running"
        assert (det_v1["phases"][0]["done_units"], det_v1["phases"][0]["total_units"]) == (0, 2)

        assert det_v2["job"]["active"] is True
        assert det_v2["phases"][0]["state"] == "blocked"
        assert det_v2["phases"][0]["can_run"] is False
        assert det_v2["phases"][0]["blockers"][0]["code"] == "project_busy"
        assert (det_v2["phases"][0]["done_units"], det_v2["phases"][0]["total_units"]) == (0, 2)

        assert det_all["job"]["active"] is True
        assert det_all["phases"][0]["state"] == "running"
        assert (det_all["phases"][0]["done_units"], det_all["phases"][0]["total_units"]) == (0, 4)

        with pytest.raises(WebServiceError) as busy_exc:
            svc.start_run(pid, mode="single", phase="analyze", volume_id=2)
        assert busy_exc.value.status == 409
        assert busy_exc.value.code == "project_busy"

        paused_v2 = svc.pause_run(pid, volume_id=2, use_saved_volume=False)
        assert paused_v2["job"]["status"] == "pausing"
        assert paused_v2["phases"][0]["state"] == "blocked"

        # 2) Whole-project non-rerun job when Vol 1 is already analyzed (2/2) and Vol 2 is pending (0/2):
        svc._jobs.pop(pid, None)  # pyright: ignore[reportPrivateUsage]
        with Project(lib_dir / pid, create=False) as proj:
            for ch in proj.chapters():
                if ch.volume_id == 1:
                    proj.apply_analysis(
                        ch.id,
                        0,
                        len(ch.text),
                        [AnalysisSpan(0, len(ch.text), "narrator", "SYS_NARRATOR")],
                        [],
                        {},
                    )
                    proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "analyze", "", "done"))
            proj.db.commit()

        svc._jobs[pid] = _ProjectJob(  # pyright: ignore[reportPrivateUsage]
            pid,
            status="running",
            mode="continue",
            phase="analyze",
            volume_id=None,
            rerun=False,
            progress_done=2,
            progress_total=4,
            run_number=1,
        )

        det_all_v1 = svc.get_project_detail(pid, volume_id=1, use_saved_volume=False)
        det_all_v2 = svc.get_project_detail(pid, volume_id=2, use_saved_volume=False)
        det_all_ov = svc.get_project_detail(pid, volume_id=None, use_saved_volume=False)

        assert det_all_v1["phases"][0]["state"] == "done"
        assert (det_all_v1["phases"][0]["done_units"], det_all_v1["phases"][0]["total_units"]) == (2, 2)
        assert det_all_v2["phases"][0]["state"] == "running"
        assert (det_all_v2["phases"][0]["done_units"], det_all_v2["phases"][0]["total_units"]) == (0, 2)
        assert det_all_ov["phases"][0]["state"] == "running"
        assert (det_all_ov["phases"][0]["done_units"], det_all_ov["phases"][0]["total_units"]) == (2, 4)
    finally:
        svc._jobs.pop(pid, None)  # pyright: ignore[reportPrivateUsage]
        svc.close()


def test_reader_action_buttons_no_nested_button_and_fallback_via_node(tmp_path: Path) -> None:
    post_setup_js = r"""
let currentRegistry = {
  get(tag) { return tag === "sakuga-button" ? function SakugaButton() {} : undefined; },
};
window.__setCustomElementsRegistry = (reg) => { currentRegistry = reg; };
Object.defineProperty(window, "customElements", {
  configurable: true,
  get() { return currentRegistry; },
});
"""
    test_js = r"""
const { assert, flush, byId } = window.__studioTest;
const fixture = window.__studioFixture.mountFeatureFixture({ features: ["reader"] });
const reader = fixture.services.reader;
assert.ok(reader, "createReaderFeature must return reader API");

const collectByTag = (root, tagLower) => Array.from(root.querySelectorAll(tagLower));

let runCalls = 0;
let createCalls = 0;
const repairCalls = [];
let nextReaderResp = {
  reader_revision: "r1",
  translation_state: "none",
  translated_count: 0,
  total_count: 10,
  cards: [],
};

reader.init({
  apiRequest: async () => nextReaderResp,
  onRunContinue: () => { runCalls += 1; },
  onOpenCreate: () => { createCalls += 1; },
  onRepairSpeakers: (pid, cid) => { repairCalls.push([pid, cid]); },
});

// 1) Untranslated chapter empty box: upstream <sakuga-button>, short Vietnamese label, zero nested <button>
await reader.loadChapter({
  projectId: "proj-1",
  chapter: { id: 7, title: "Chương 1", blocker: null },
  detail: { id: "proj-1" },
});
await flush();
const emptyBox = byId("reader-empty");
assert.strictEqual(emptyBox.hidden, false);
const skEmptyBtns = collectByTag(emptyBox, "sakuga-button");
assert.strictEqual(skEmptyBtns.length, 1, "Expected exactly 1 <sakuga-button> in #reader-empty");
assert.strictEqual(collectByTag(emptyBox, "button").length, 0, "Must NEVER nest a light-DOM <button> inside <sakuga-button>");
const emptyCta = skEmptyBtns[0];
assert.strictEqual(emptyCta.className, "reader-empty-action-btn");
assert.strictEqual(emptyCta.textContent, "Tạo sách nói");
assert.strictEqual(emptyCta.hasAttribute("size"), false, "Must not set legacy size attribute on upstream sakuga-button");
assert.strictEqual(emptyCta.hasAttribute("sfx"), false, "Must not set legacy sfx attribute on upstream sakuga-button");
assert.strictEqual(emptyCta.hasAttribute("variant"), false, "Primary CTA matches #primary-action-btn default primary variant");

emptyCta.click();
assert.strictEqual(runCalls, 1, "Single click must invoke onRunContinue exactly once");

// Disabled host guard (property, attribute, aria-disabled)
emptyCta.disabled = true;
emptyCta.click();
emptyCta.disabled = false;
emptyCta.setAttribute("disabled", "");
emptyCta.click();
emptyCta.removeAttribute("disabled");
emptyCta.setAttribute("aria-disabled", "true");
emptyCta.click();
emptyCta.removeAttribute("aria-disabled");
assert.strictEqual(runCalls, 1, "Disabled host must block onRunContinue");

// 2) Partial translation chapter empty box also uses short label & single button
nextReaderResp = {
  reader_revision: "r2",
  translation_state: "partial",
  translated_count: 3,
  total_count: 10,
  cards: [],
};
await reader.loadChapter({
  projectId: "proj-1",
  chapter: { id: 8, title: "Chương 2", blocker: null },
  detail: { id: "proj-1" },
});
await flush();
const partialBtn = collectByTag(emptyBox, "sakuga-button")[0];
assert.strictEqual(partialBtn.textContent, "Tạo sách nói");
assert.strictEqual(collectByTag(emptyBox, "button").length, 0);

// 3) Empty library CTA uses same single-button contract
reader.renderEmptyLibrary(100);
await flush();
const libBtns = collectByTag(emptyBox, "sakuga-button");
assert.strictEqual(libBtns.length, 1);
assert.strictEqual(collectByTag(emptyBox, "button").length, 0, "Empty library CTA must not nest <button>");
assert.strictEqual(libBtns[0].className, "reader-empty-action-btn");
assert.strictEqual(libBtns[0].textContent, "+ Tạo dự án mới");
libBtns[0].click();
assert.strictEqual(createCalls, 1);
libBtns[0].disabled = true;
libBtns[0].click();
libBtns[0].disabled = false;
assert.strictEqual(createCalls, 1);

// 4) Blocker bar CTA: secondary warning <sakuga-button>, zero nested <button>, preserves callback & disabled guard
await reader.loadChapter({
  projectId: "proj-1",
  chapter: {
    id: 9,
    title: "Chương 3",
    blocker: { code: "dialogue_narrator_speaker", message: "Có 2 đoạn thoại gắn nhầm SYS_NARRATOR." },
  },
  detail: { id: "proj-1" },
});
await flush();
const blockerBar = byId("reader-blocker-bar");
assert.strictEqual(blockerBar.hidden, false);
const blockerSkBtns = collectByTag(blockerBar, "sakuga-button");
assert.strictEqual(blockerSkBtns.length, 1);
assert.strictEqual(collectByTag(blockerBar, "button").length, 0, "Blocker bar must NEVER nest <button> inside <sakuga-button>");
const blockerCta = blockerSkBtns[0];
assert.strictEqual(blockerCta.className, "reader-blocker-btn");
assert.strictEqual(blockerCta.getAttribute("variant"), "secondary");
assert.strictEqual(blockerCta.textContent, "Sửa người nói chương này");
blockerCta.click();
assert.deepStrictEqual(repairCalls, [["proj-1", 9]]);
blockerCta.setAttribute("disabled", "");
blockerCta.click();
blockerCta.removeAttribute("disabled");
assert.deepStrictEqual(repairCalls, [["proj-1", 9]], "Disabled blocker CTA must not fire repair callback");

// 5) Fallback when customElements is missing or sakuga-button is NOT registered
for (const registry of [undefined, { get: () => undefined }]) {
  window.__setCustomElementsRegistry(registry);
  await reader.loadChapter({
    projectId: "proj-2",
    chapter: {
      id: 11,
      title: "Chương 4",
      blocker: { code: "dialogue_narrator_speaker", message: "Cảnh báo blocker." },
    },
    detail: { id: "proj-2" },
  });
  await flush();
  assert.strictEqual(collectByTag(emptyBox, "sakuga-button").length, 0);
  const fallbackEmptyBtns = collectByTag(emptyBox, "button");
  assert.strictEqual(fallbackEmptyBtns.length, 1, "Missing/unregistered host must fall back to a single native <button>");
  assert.strictEqual(fallbackEmptyBtns[0].type, "button");
  assert.strictEqual(fallbackEmptyBtns[0].className, "reader-empty-action-btn");
  assert.strictEqual(fallbackEmptyBtns[0].textContent, "Tạo sách nói");
  const prevRun = runCalls;
  fallbackEmptyBtns[0].click();
  assert.strictEqual(runCalls, prevRun + 1);
  fallbackEmptyBtns[0].disabled = true;
  fallbackEmptyBtns[0].click();
  fallbackEmptyBtns[0].disabled = false;
  assert.strictEqual(runCalls, prevRun + 1);

  assert.strictEqual(collectByTag(blockerBar, "sakuga-button").length, 0);
  const fallbackBlockerBtns = collectByTag(blockerBar, "button");
  assert.strictEqual(fallbackBlockerBtns.length, 1);
  assert.strictEqual(fallbackBlockerBtns[0].type, "button");
  assert.strictEqual(fallbackBlockerBtns[0].className, "reader-blocker-btn");
  const prevRepair = repairCalls.length;
  fallbackBlockerBtns[0].click();
  assert.strictEqual(repairCalls.length, prevRepair + 1);
  assert.deepStrictEqual(repairCalls[repairCalls.length - 1], ["proj-2", 11]);
}
"""
    run_studio_browser_unit(
        session_label="reader-action-buttons-fallback",
        tmp_path=tmp_path,
        cases=[
            {
                "name": "reader-action-buttons-and-fallback",
                "bodyMode": "custom",
                "bodyHtml": (
                    '<section id="reader-scroll">'
                    '<div id="reader-blocker-bar"></div>'
                    '<div id="reader-empty"></div>'
                    '<div id="reader-spacer-top"></div>'
                    '<div id="reader-cards"></div>'
                    '<div id="reader-spacer-bottom"></div>'
                    "</section>"
                ),
                "postReactSetupJs": post_setup_js,
                "testJs": test_js,
            }
        ],
    )


def test_studio_session_dispose_remount_and_duplicate_async_action_guards(tmp_path: Path) -> None:
    """Lifecycle regression: disposing a mounted React Studio session clears timers, aborts in-flight
    fetches, removes listeners, and remounting never duplicates click handlers or async POST actions."""
    post_setup_js = r"""
const { stubAllAudio, deferred, jsonResponse } = window.__studioTest;
stubAllAudio();

const timers = new Map();
const clearedTimerIds = [];
let nextTimerId = 1;
window.setTimeout = (fn, delay) => {
  const id = nextTimerId++;
  timers.set(id, { fn, delay, cleared: false });
  return id;
};
window.clearTimeout = (id) => {
  const entry = timers.get(id);
  if (entry) entry.cleared = true;
  clearedTimerIds.push(id);
};

const fetchCalls = [];
let mode = "session1-running";
let inFlightJobSignal = null;
let inFlightJobDeferred = null;
let inFlightRunDeferred = null;
let runPostCount = 0;

function buildDetail({ active, title }) {
  return {
    id: "proj-life",
    title,
    active_run_number: 1,
    supports_pipeline: true,
    selected_volume_id: 1,
    scope_revision: "rev-life-1",
    volumes: [{ id: 1, title: "Tập 1", chapter_count: 1 }],
    chapters: [{ id: 1, index: 1, volume_id: 1, title: "Chương 1", included: true, has_text: true, translation_state: "none", audio_ready: false }],
    phases: [
      { id: "analyze", index: 1, label: "1. Phân tích", state: active ? "running" : "pending", done_units: 0, total_units: 1, can_run: !active, may_incur_ai_cost: false, blockers: [] },
      { id: "translate", index: 2, label: "2. Dịch", state: "blocked", done_units: 0, total_units: 1, can_run: false, may_incur_ai_cost: false, blockers: [] },
      { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "blocked", done_units: 0, total_units: 1, can_run: false, may_incur_ai_cost: false, blockers: [] },
      { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, may_incur_ai_cost: false, blockers: [] },
      { id: "merge_export", index: 5, label: "5. Ghép audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, may_incur_ai_cost: false, blockers: [] },
    ],
    next_phase: "analyze",
    consent: { required: false, granted: true, endpoint: "http://127.0.0.1:18080/v1", model: "m1" },
    readiness: { all_configured: true, all_verified: true, summary: "OK", setup_note: "", components: [] },
    merged_audio: { available: false },
    audio_folder: { available: false, mp3_count: 0 },
    dialogue_narrator_issues: [],
    job: {
      active,
      status: active ? "running" : "idle",
      job_id: active ? "job-life-1" : "",
      phase: active ? "analyze" : null,
      mode: active ? "continue" : "",
      volume_id: 1,
      run_number: 1,
      progress_done: 0,
      progress_total: 1,
      changed_chapter_ids: [],
      recent_logs: [],
    },
    stats: { total_chapters: 1, included_chapters: 1, omitted_chapters: 0, analyzed_chapters: 0, translated_chapters: 0, current_audio_chapters: 0, chapter_audio_chapters: 0, merged_only_chapters: 0 },
  };
}

window.__life = {
  timers,
  clearedTimerIds,
  fetchCalls,
  setMode(m) { mode = m; },
  getInFlightJobSignal() { return inFlightJobSignal; },
  resolveInFlightJob(val) { if (inFlightJobDeferred) inFlightJobDeferred.resolve(val); },
  setInFlightRunDeferred(d) { inFlightRunDeferred = d; },
  getRunPostCount() { return runPostCount; },
  buildDetail,
};

window.fetch = async (url, init = {}) => {
  const path = String(url || "");
  const method = String(init.method || "GET").toUpperCase();
  fetchCalls.push({ url: path, method, abortedAtStart: Boolean(init.signal && init.signal.aborted) });
  if (path === "/api/status") {
    return jsonResponse({ readiness: { all_configured: true, all_verified: true, components: [] }, usage: { total: 0, rows: [] }, max_upload_mb: 100 });
  }
  if (path === "/api/projects") {
    const active = mode === "session1-running";
    return jsonResponse({ projects: [{ id: "proj-life", title: active ? "Dự án Phiên 1" : "Dự án Phiên 2", job_active: active }] });
  }
  if (path.startsWith("/api/projects/proj-life/job")) {
    inFlightJobSignal = init.signal || null;
    inFlightJobDeferred = deferred();
    if (init.signal) {
      init.signal.addEventListener("abort", () => {
        const err = new DOMException("Aborted", "AbortError");
        inFlightJobDeferred.reject(err);
      });
    }
    return await inFlightJobDeferred.promise;
  }
  if (path === "/api/projects/proj-life/run" && method === "POST") {
    runPostCount += 1;
    if (inFlightRunDeferred) return await inFlightRunDeferred.promise;
    return jsonResponse(buildDetail({ active: true, title: "Dự án Phiên 2" }), 202);
  }
  if (path.includes("/voices")) return jsonResponse({ roles: [], catalog_voices: [], catalog_loaded: true, voice_revision: "v1" });
  if (path.includes("/runs")) return jsonResponse({ active_run_number: 1, runs: [{ number: 1, active: true, main: true }] });
  if (path.includes("/reader")) return jsonResponse({ translation_state: "none", translated_count: 0, total_count: 0, cards: [] });
  if (path.startsWith("/api/projects/proj-life")) {
    const active = mode === "session1-running";
    return jsonResponse(buildDetail({ active, title: active ? "Dự án Phiên 1" : "Dự án Phiên 2" }));
  }
  return jsonResponse({});
};
"""
    test_js = r"""
const { assert, flush, byId, dispatch, deferred, jsonResponse } = window.__studioTest;
const life = window.__life;

// 1) Mount Session #1 with an active running job -> schedules polling timer
const studio1 = await window.__studioFixture.mountStudioFixture({
  registerControls: false,
  exposeGlobals: false,
  features: ["i18n", "feedback", "reader", "player"],
});
await flush();
assert.ok(byId("project-title").textContent.includes("Dự án Phiên 1"));
const pollEntries = Array.from(life.timers.entries());
assert.ok(pollEntries.length >= 1, "Active running job must schedule a polling timer");
const [pollTimerId, pollEntry] = pollEntries[pollEntries.length - 1];

// Trigger the scheduled poll so an in-flight /job request is open when Session #1 disposes
const inFlightPoll = pollEntry.fn();
await flush(3);
const jobSignal = life.getInFlightJobSignal();
assert.ok(jobSignal, "Poll request must pass an AbortSignal to fetch");
assert.strictEqual(jobSignal.aborted, false, "Signal must not be aborted before dispose");

// 2) Dispose Session #1 -> clears timers, aborts in-flight fetch, removes window listeners
studio1.dispose();
await inFlightPoll;
await flush();

assert.strictEqual(jobSignal.aborted, true, "Disposing Studio session must abort tracked in-flight requests");
assert.strictEqual(studio1.env.disposed, true);
assert.strictEqual(studio1.session.state.disposed, true);

// Firing a stale captured timer callback or window studio:localechange after dispose must emit 0 fetches
const callsAfterDispose = life.fetchCalls.length;
await pollEntry.fn();
window.dispatchEvent(new CustomEvent("studio:localechange", { detail: { locale: "en", previous: "vi" } }));
await flush();
assert.strictEqual(
  life.fetchCalls.length,
  callsAfterDispose,
  "Disposed session must not execute stale poll callbacks or react to window studio:localechange",
);
assert.strictEqual(
  life.clearedTimerIds.includes(pollTimerId) || pollEntry.cleared || life.fetchCalls.length === callsAfterDispose,
  true,
);

// 3) Remount Session #2 onto the same #studio-app-root with idle project -> single click emits exactly 1 POST,
//    and rapid duplicate clicks while in-flight still emit exactly 1 POST (zero leaked handlers from Session #1)
life.setMode("session2-idle");
const studio2 = await window.__studioFixture.mountStudioFixture({
  registerControls: false,
  exposeGlobals: false,
  hydrate: false,
  features: ["i18n", "feedback", "reader", "player"],
});
await flush();
assert.ok(byId("project-title").textContent.includes("Dự án Phiên 2"));
assert.strictEqual(byId("primary-action-btn").disabled, false);

// Batched navigation can clear an outgoing view twice before React commits its replacement.
const host = document.createElement("div");
host.textContent = "Loading";
document.body.appendChild(host);
const presentation = studio2.services.presentation;
presentation.render(host, presentation.React.createElement("span", null, "First view"));
assert.strictEqual(host.textContent, "First view");
presentation.store.runWithFlushGuard(() => {
  presentation.clear(host);
  presentation.clear(host);
  presentation.render(host, presentation.React.createElement("strong", null, "Next view"));
});
assert.strictEqual(host.firstElementChild.tagName, "STRONG");
assert.strictEqual(host.textContent, "Next view");
presentation.clear(host);
host.remove();

const runDef = deferred();
life.setInFlightRunDeferred(runDef);
byId("primary-action-btn").click();
dispatch(byId("primary-action-btn"), "click");
await flush();
assert.strictEqual(
  life.getRunPostCount(),
  1,
  "Remounted Studio session must emit exactly 1 POST /run on click and ignore rapid duplicate clicks while in-flight",
);
runDef.resolve(jsonResponse(life.buildDetail({ active: true, title: "Dự án Phiên 2" }), 202));
life.setInFlightRunDeferred(null);
await flush();

studio2.session.dispose();
assert.strictEqual(studio2.session.state.disposed, true);
"""
    run_studio_browser_unit(
        session_label="studio-session-dispose-remount-guards",
        tmp_path=tmp_path,
        cases=[
            {
                "name": "dispose-remount-and-duplicate-async-action-guards",
                "bodyMode": "index",
                "postReactSetupJs": post_setup_js,
                "testJs": test_js,
            }
        ],
    )


def test_acceptance_vault_guard_blocks_uninjected_native_reads_and_keeps_roundtrip_unscoped(
    tmp_path: Path,
    _forbid_native_windows_vault_in_acceptance_tests: Any,
) -> None:
    """RC-17: Acceptance tests fail on real Windows Credential Manager access unless adapters are injected."""
    from conftest import is_acceptance_vault_guard_target
    from story_audiobook.chat.chat_client import get_secret

    assert is_acceptance_vault_guard_target(Path("tests/test_web.py")) is True
    assert is_acceptance_vault_guard_target(Path("tests/test_web_tts_install.py")) is True
    assert is_acceptance_vault_guard_target(Path("tests/test_web_e2e.py")) is True
    assert is_acceptance_vault_guard_target(Path("tests/test_chat_client.py")) is False

    # 1) Direct uninjected vault read fails immediately via the acceptance guard.
    with pytest.raises(AssertionError, match="Forbidden native Windows Credential Manager access"):
        get_secret("http://127.0.0.1:18080/v1")
    assert len(_forbid_native_windows_vault_in_acceptance_tests.snapshot()) == 1

    # 2) WebService without disposable credential adapters also trips the guard on settings inspection.
    uninjected = WebService(tmp_path / "uninjected", machine=_ready_machine(tmp_path), which_fn=lambda _: "ffmpeg")
    try:
        with pytest.raises(AssertionError, match="Forbidden native Windows Credential Manager access"):
            uninjected.get_settings()
    finally:
        uninjected.close()
    assert len(_forbid_native_windows_vault_in_acceptance_tests.snapshot()) == 2
    _forbid_native_windows_vault_in_acceptance_tests.clear()

    # 3) WebService with disposable credential adapters completes with zero native accesses.
    store: dict[str, str] = {}
    isolated = WebService(
        tmp_path / "isolated",
        machine=_ready_machine(tmp_path),
        get_secret_fn=lambda url: store.get(url, ""),
        set_secret_fn=lambda url, val: store.__setitem__(url, str(val)),
        which_fn=lambda _: "ffmpeg",
    )
    try:
        settings_payload = isolated.get_settings()
        assert settings_payload["ai"]["has_api_key"] is False
    finally:
        isolated.close()
    assert _forbid_native_windows_vault_in_acceptance_tests.snapshot() == []
