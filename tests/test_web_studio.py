from __future__ import annotations

from collections.abc import Callable
from contextlib import closing
import hashlib
from http.client import HTTPConnection
import json
import math
from pathlib import Path
import shutil
import sqlite3
import struct
import sys
import threading
import time
from typing import Any
import wave
import zipfile

import pytest

from story_audiobook.chat.chat_client import ChatConfig
from story_audiobook.pipeline import backend, workflow
from story_audiobook.pipeline.workflow import (
    PHASE_IDS,
    TARGET,
    merge_export,
    synthesize_chapters,
)
from story_audiobook.projects import project_runs
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.registry import register_character, voice_role
from story_audiobook.projects.store import AnalysisSpan, Chapter, Project
from story_audiobook.projects.volume_runs import new_run
from story_audiobook.speech.audio import (
    MAX_WAVEFORM_PEAKS,
    TARGET_CHANNELS,
    TARGET_SAMPLE_RATE,
    TARGET_SAMPLE_WIDTH,
)
from story_audiobook.speech.local_tts import TtsConfig, Voice, model_identity
from story_audiobook.web import WebServer, WebService, create_server
from story_audiobook.web.service import WebServiceError, _open_standalone_readonly
from story_audiobook.web.studio import WebStudioController, _assert_active_chapter


def test_active_chapter_lookup_skips_other_text_and_respects_run(tmp_path: Path) -> None:
    def decode(value: bytes) -> str:
        assert value != b"Unrelated chapter body"
        return value.decode()

    with Project(tmp_path / "book", create=True) as project:
        project.edit_chapters([DraftChapter("One", "Unrelated chapter body")])
        source = tmp_path / "notes.txt"
        source.write_text("Main text\nAppendix", encoding="utf-8")
        project.append_volume(source, [DraftChapter("Two", "Main text"), DraftChapter("Notes", "Appendix", False)])
        old_id = project.chapters()[-1].id
        new_run(project, 2)
        notes = project.chapters()[-1]
        assert notes.volume_id == 2 and notes.included is False
        with project.open_read_only() as reader:
            reader.db.text_factory = decode
            assert _assert_active_chapter(reader, notes.id) == notes
            for missing in (old_id, notes.id + 1, 2**63):
                with pytest.raises(WebServiceError) as exc:
                    _assert_active_chapter(reader, missing)
                assert (exc.value.status, exc.value.code) == (404, "chapter_not_found")


def test_active_chapter_lookup_keeps_v5_read_only(tmp_path: Path) -> None:
    database = tmp_path / "project.db"
    with closing(sqlite3.connect(database)) as db:
        db.executescript("""
            PRAGMA user_version=5;
            CREATE TABLE chapters(id INTEGER PRIMARY KEY,title TEXT,text TEXT,included INTEGER);
            INSERT INTO chapters VALUES(7,'Notes','Appendix',0);
        """)
    before = database.read_bytes()
    with _open_standalone_readonly(tmp_path) as reader:
        assert _assert_active_chapter(reader, 7) == Chapter(7, "Notes", "Appendix", False, 1)
    assert database.read_bytes() == before


class _FakeMachine:
    def __init__(self, values: dict[str, object] | None = None) -> None:
        self._values: dict[str, object] = dict(values or {})

    def value(self, key: str, defaultValue: Any = None) -> Any:
        return self._values.get(key, defaultValue)

    def contains(self, key: str) -> bool:
        return key in self._values

    def setValue(self, key: str, value: object) -> None:
        self._values[key] = value


def _ready_machine(tmp_path: Path, *, endpoint: str = "http://127.0.0.1:18080/v1", model: str = "studio-model") -> _FakeMachine:
    model_dir = tmp_path / "kokoro-model"
    model_dir.mkdir(exist_ok=True)
    (model_dir / "tokens.txt").write_text("a 1\n", encoding="utf-8")
    return _FakeMachine(
        {
            "quick/base_url": endpoint,
            "quick/model": model,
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


def _start_server(server: WebServer) -> threading.Thread:
    t = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02}, daemon=True)
    t.start()
    return t


def _http(
    server: WebServer,
    method: str,
    path: str,
    *,
    body: bytes | dict[str, Any] | None = None,
    headers: dict[str, str] | None = None,
    auth: bool = False,
) -> tuple[int, dict[str, str], bytes]:
    req_headers: dict[str, str] = {}
    if auth:
        req_headers["X-CSRF-Token"] = server.csrf_token
        req_headers["Origin"] = server.url
    if isinstance(body, dict):
        payload = json.dumps(body).encode("utf-8")
        req_headers["Content-Type"] = "application/json"
    else:
        payload = body
    if headers:
        req_headers.update(headers)
    host, port = server.server_address[0], int(server.server_address[1])
    conn = HTTPConnection(str(host), port, timeout=10)
    try:
        conn.request(method, path, body=payload, headers=req_headers)
        resp = conn.getresponse()
        raw = resp.read()
        return resp.status, {k.lower(): v for k, v in resp.getheaders()}, raw
    finally:
        conn.close()


def _wait_for(predicate: Callable[[], bool], timeout: float = 8.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.02)
    raise AssertionError("Timed out waiting for background job state")


def _write_tone_wav(path: Path, freq_hz: float, *, duration_s: float = 0.25, amplitude: float = 0.45) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    total = int(TARGET_SAMPLE_RATE * duration_s)
    samples = bytearray()
    for i in range(total):
        val = int(32767 * amplitude * math.sin(2.0 * math.pi * freq_hz * i / TARGET_SAMPLE_RATE))
        samples.extend(struct.pack("<h", val))
    with wave.open(str(path), "wb") as wav:
        wav.setnchannels(TARGET_CHANNELS)
        wav.setsampwidth(TARGET_SAMPLE_WIDTH)
        wav.setframerate(TARGET_SAMPLE_RATE)
        wav.writeframes(bytes(samples))


def _build_epub_file(dest: Path, title: str, chapters: list[tuple[str, str]]) -> Path:
    dest.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(dest, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("mimetype", "application/epub+zip")
        zf.writestr(
            "META-INF/container.xml",
            '<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
            '<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>'
            "</container>",
        )
        manifest_items: list[str] = []
        spine_items: list[str] = []
        for idx, (ch_title, ch_text) in enumerate(chapters, 1):
            fname = f"ch{idx}.xhtml"
            manifest_items.append(f'<item id="c{idx}" href="{fname}" media-type="application/xhtml+xml"/>')
            spine_items.append(f'<itemref idref="c{idx}"/>')
            paras = "".join(f"<p>{line}</p>" for line in ch_text.splitlines() if line.strip())
            zf.writestr(
                f"OEBPS/{fname}",
                f'<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml">'
                f"<head><title>{ch_title}</title></head><body><h1>{ch_title}</h1>{paras}</body></html>",
            )
        zf.writestr(
            "OEBPS/content.opf",
            '<?xml version="1.0" encoding="utf-8"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0">'
            f'<metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{title}</dc:title><dc:language>en</dc:language></metadata>'
            f'<manifest>{"".join(manifest_items)}</manifest><spine>{"".join(spine_items)}</spine></package>',
        )
    return dest


def _sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


class _RecordingChat:
    """Recording ChatClient double that logs every LLM call kind and returns valid structured responses."""

    def __init__(self, config: ChatConfig, log: list[tuple[str, dict[str, Any]]]) -> None:
        self.config = config
        self._log = log

    def complete(self, instruction: str, payload: dict[str, Any], schema: dict[str, Any], *, kind: str) -> dict[str, Any]:
        del instruction, schema
        self._log.append((kind, payload))
        if kind == "prescan":
            return {
                "new_or_updated_characters": [],
                "chapter_povs": [
                    {"chapter": c["id"], "pov_type": "third_person", "pov_character_id": None}
                    for c in payload["chapters"]
                ],
            }
        if kind == "reconcile":
            return {"mappings": []}
        if kind == "voice":
            voices = payload["voices"]
            return {
                "assignments": [
                    {"role": role, "voice": voices[i % len(voices)]}
                    for i, role in enumerate(payload["roles"])
                ]
            }
        if kind == "script_translation":
            return {
                "translations": [
                    {
                        "id": row["id"],
                        "text_vi": "Dịch: "
                        + "".join(
                            s["text"] for s in payload["sentences"] if row["first"] <= s["id"] <= row["last"]
                        ).strip(),
                    }
                    for row in payload["segments"]
                ]
            }
        if kind == "speaker_repair":
            target_char = payload["registry"][0]["id"] if payload["registry"] else "SYS_EXTRA_MALE"
            return {
                "repairs": [
                    {"span_id": item["span_id"], "speaker_id": target_char}
                    for item in payload["targets"]
                ]
            }
        assert kind == "script"
        return {
            "pov_type": "third_person",
            "pov_character_id": None,
            "segments": [
                {
                    "first": s["id"],
                    "last": s["id"],
                    "type": "narration",
                    "speaker_id": "SYS_NARRATOR",
                    "emotion": "neutral",
                    "pov_type": "third_person",
                    "pov_character_id": None,
                    "addressee_kind": "unknown",
                    "addressee_id": None,
                }
                for s in payload["sentences"]
            ],
            "temp_entities": [],
            "facts": [],
            "aliases": [],
            "pauses": [],
        }


# ---------------------------------------------------------------------------
# 1. Strict 5-phase dependency isolation (AI / TTS / FFmpeg / Credential Manager)
# ---------------------------------------------------------------------------


def test_single_phase_dependency_isolation_and_already_complete_200(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    lib_dir = tmp_path / "lib"
    proj_dir = lib_dir / "isolated-book"
    src = tmp_path / "book.txt"
    src.write_text("First line.\nSecond line.", encoding="utf-8")
    with Project(proj_dir, create=True) as proj:
        proj.set_setting("project_title", "Sách Kiểm Chứng 5 Pha")
        proj.append_volume(src, [DraftChapter("Chương 1", "First line.\nSecond line.")])
        proj.allow_endpoint("http://127.0.0.1:18080/v1")

    ai_calls: list[tuple[str, dict[str, Any]]] = []
    secret_calls: list[str] = []
    tts_calls: list[str] = []
    ffmpeg_calls: list[str] = []

    class _RecTtsSession:
        def __init__(self, _cfg: TtsConfig) -> None:
            pass

        def __enter__(self) -> _RecTtsSession:
            return self

        def __exit__(self, *args: object) -> None:
            return None

        def voices(self, lang: str) -> list[Voice]:
            tts_calls.append(f"voices:{lang}")
            return [Voice("vi_an", "An", lang), Voice("vi_binh", "Bình", lang)]

        def synthesize(self, text: str, voice: str, lang: str, out: Path) -> None:
            tts_calls.append(f"synth:{voice}:{text.strip()}")
            out.write_bytes(b"WAV:" + text.encode("utf-8"))

    def _rec_encode(clips: list[Path], out: Path, **_kw: object) -> None:
        ffmpeg_calls.append(f"encode:{out.name}")
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_bytes(b"MP3:" + b"+".join(c.read_bytes() for c in clips))

    def _rec_merge(paths: list[Path], out: Path) -> None:
        ffmpeg_calls.append(f"merge:{out.name}")
        out.write_bytes(b"MERGED:" + b"|".join(p.read_bytes() for p in paths))

    monkeypatch.setattr(workflow, "TtsSession", _RecTtsSession)
    monkeypatch.setattr(backend, "TtsSession", _RecTtsSession)
    monkeypatch.setattr(backend, "encode_chapter", _rec_encode)
    monkeypatch.setattr(workflow, "merge_chapters", _rec_merge)

    def _rec_secret(base_url: str) -> str:
        secret_calls.append(base_url)
        return "tok"

    machine = _ready_machine(tmp_path)
    svc = WebService(
        lib_dir,
        machine=machine,
        which_fn=lambda _: "ffmpeg",
        chat_factory=lambda cfg, _sec, _usage: _RecordingChat(cfg, ai_calls),  # type: ignore[arg-type,return-value]
        get_secret_fn=_rec_secret,
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        # Phase 1: analyze -> ONLY script AI call; 0 translation/voice/TTS/FFmpeg
        st, _, _raw = _http(
            server, "POST", "/api/projects/isolated-book/run",
            body={"mode": "single", "phase": "analyze"}, auth=True,
        )
        assert st == 202
        _wait_for(lambda: svc.get_project_job("isolated-book")["job"]["status"] == "completed")
        assert [k for k, _ in ai_calls] == ["script"]
        assert tts_calls == []
        assert ffmpeg_calls == []
        assert len(secret_calls) == 1

        # Verify spans exist with no translation yet
        with Project(proj_dir, create=False) as check:
            spans_p1 = [(s.id, s.start, s.end) for s in check.spans(1, TARGET)]
            assert len(spans_p1) == 2

        # Phase 2: translate -> ONLY script_translation AI call; preserves span_id/bounds; 0 TTS/FFmpeg
        ai_calls.clear()
        secret_calls.clear()
        st, _, _ = _http(
            server, "POST", "/api/projects/isolated-book/run",
            body={"mode": "single", "phase": "translate"}, auth=True,
        )
        assert st == 202
        _wait_for(lambda: svc.get_project_job("isolated-book")["job"]["status"] == "completed")
        assert [k for k, _ in ai_calls] == ["script_translation"]
        assert tts_calls == []
        assert ffmpeg_calls == []
        with Project(proj_dir, create=False) as check:
            assert [(s.id, s.start, s.end) for s in check.spans(1, TARGET)] == spans_p1

        # Phase 3 (local): assign_voices -> ONLY TTS catalog; 0 AI, 0 get_secret, 0 FFmpeg!
        ai_calls.clear()
        secret_calls.clear()
        tts_calls.clear()
        st, _, _ = _http(
            server, "POST", "/api/projects/isolated-book/run",
            body={"mode": "single", "phase": "assign_voices", "voice_strategy": "local"}, auth=True,
        )
        assert st == 202
        _wait_for(lambda: svc.get_project_job("isolated-book")["job"]["status"] == "completed")
        assert ai_calls == []
        assert secret_calls == []
        assert ffmpeg_calls == []
        assert any(c.startswith("voices:") for c in tts_calls)

        # Phase 4: synthesize_audio -> ONLY TTS + FFmpeg encode; 0 AI, 0 get_secret!
        ai_calls.clear()
        secret_calls.clear()
        tts_calls.clear()
        ffmpeg_calls.clear()
        st, _, _ = _http(
            server, "POST", "/api/projects/isolated-book/run",
            body={"mode": "single", "phase": "synthesize_audio"}, auth=True,
        )
        assert st == 202
        _wait_for(lambda: svc.get_project_job("isolated-book")["job"]["status"] == "completed")
        assert ai_calls == []
        assert secret_calls == []
        assert any(c.startswith("synth:") for c in tts_calls)
        assert ffmpeg_calls == ["encode:0001.mp3"]

        # Phase 5: merge_export -> ONLY FFmpeg merge; 0 AI, 0 get_secret, 0 TTS! Keeps chapter MP3!
        ai_calls.clear()
        secret_calls.clear()
        tts_calls.clear()
        ffmpeg_calls.clear()
        st, _, _ = _http(
            server, "POST", "/api/projects/isolated-book/run",
            body={"mode": "single", "phase": "merge_export"}, auth=True,
        )
        assert st == 202
        _wait_for(lambda: svc.get_project_job("isolated-book")["job"]["status"] == "completed")
        assert ai_calls == []
        assert secret_calls == []
        assert tts_calls == []
        assert ffmpeg_calls == ["merge:toan-bo.mp3"]
        with Project(proj_dir, create=False) as check:
            assert check.audio_path(1, TARGET).is_file()

        # Re-running mode="continue" when all 5 phases are done returns HTTP 200 already_complete!
        st_done, _, raw_done = _http(
            server, "POST", "/api/projects/isolated-book/run",
            body={"mode": "continue"}, auth=True,
        )
        assert st_done == 200
        payload_done = json.loads(raw_done.decode("utf-8"))
        assert payload_done["status"] == "already_complete"
        assert [p["id"] for p in payload_done["phases"]] == list(PHASE_IDS)
        assert [p["state"] for p in payload_done["phases"]] == ["done"] * 5

        # Lightweight GET /job works and omits heavy chapter list
        st_job, _, raw_job = _http(server, "GET", "/api/projects/isolated-book/job")
        assert st_job == 200
        job_body = json.loads(raw_job.decode("utf-8"))
        assert "status" in job_body["job"] and "chapters" not in job_body
    finally:
        server.shutdown()
        server.server_close()


# ---------------------------------------------------------------------------
# 2. Consent snapshot + single-chapter full-volume prescan disclosure + stale guards
# ---------------------------------------------------------------------------


def test_consent_single_chapter_prescan_disclosure_and_stale_scope_guards(tmp_path: Path) -> None:
    lib_dir = tmp_path / "lib"
    proj_dir = lib_dir / "epub-consent"
    epub = _build_epub_file(
        tmp_path / "vol1.epub",
        "Consent Book",
        [("Chương 1", "Alice arrived."), ("Chương 2", "Bob replied.")],
    )
    from story_audiobook.projects.importers import load_epub

    drafts, _ = load_epub(epub)
    with Project(proj_dir, create=True) as proj:
        proj.set_setting("project_title", "Sách Consent")
        proj.append_volume(epub, drafts)

    svc = WebService(lib_dir, machine=_ready_machine(tmp_path), which_fn=lambda _: "ffmpeg")
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        # Single-chapter analyze on EPUB with pending prescan -> 409 consent_required with will_prescan_full_volume=True
        st, _, raw = _http(
            server,
            "POST",
            "/api/projects/epub-consent/run",
            body={"mode": "single", "phase": "analyze", "chapter_id": 2},
            auth=True,
        )
        assert st == 409
        err = json.loads(raw.decode("utf-8"))
        assert err["code"] == "consent_required"
        assert err["details"]["will_prescan_full_volume"] is True
        assert "cả tập" in err["details"]["data_notice"].lower()
        scope_rev = err["details"]["scope_revision"]

        # Stale expected_scope_revision rejected on POST /consent
        st_stale_c, _, raw_stale_c = _http(
            server,
            "POST",
            "/api/projects/epub-consent/consent",
            body={
                "endpoint": "http://127.0.0.1:18080/v1",
                "expected_run_number": 1,
                "expected_scope_revision": "stale-rev-xyz",
            },
            auth=True,
        )
        assert st_stale_c == 409
        assert json.loads(raw_stale_c.decode("utf-8"))["code"] == "stale_revision"

        # Valid consent succeeds
        st_ok_c, _, _ = _http(
            server,
            "POST",
            "/api/projects/epub-consent/consent",
            body={
                "endpoint": "http://127.0.0.1:18080/v1",
                "expected_run_number": 1,
                "expected_scope_revision": scope_rev,
            },
            auth=True,
        )
        assert st_ok_c == 200

        # Stale expected_scope_revision rejected on POST /run
        st_stale_r, _, raw_stale_r = _http(
            server,
            "POST",
            "/api/projects/epub-consent/run",
            body={
                "mode": "single",
                "phase": "analyze",
                "expected_run_number": 1,
                "expected_scope_revision": "stale-rev-xyz",
            },
            auth=True,
        )
        assert st_stale_r == 409
        assert json.loads(raw_stale_r.decode("utf-8"))["code"] == "stale_revision"
    finally:
        server.shutdown()
        server.server_close()


# ---------------------------------------------------------------------------
# 3. One-use uncertain retry_token (prescan, chapter work, legacy book-wide voice)
# ---------------------------------------------------------------------------


def test_uncertain_one_use_retry_token_and_prescan_and_voice_receipts(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    lib_dir = tmp_path / "lib"
    proj_dir = lib_dir / "uncertain-book"
    epub = _build_epub_file(
        tmp_path / "u.epub",
        "Uncertain Book",
        [("Ch 1", "One."), ("Ch 2", "Two.")],
    )
    from story_audiobook.projects.importers import load_epub

    drafts, _ = load_epub(epub)
    with Project(proj_dir, create=True) as proj:
        proj.set_setting("project_title", "Sách Uncertain")
        proj.append_volume(epub, drafts)
        proj.allow_endpoint("http://127.0.0.1:18080/v1")
        with proj.script_transaction():
            # Seed uncertain volume prescan anchored to chapter 1 -> blocks single-chapter analyze on chapter 2!
            proj.db.execute("INSERT OR REPLACE INTO work VALUES (1,'prescan','',0,'fp','uncertain')")

    ai_calls: list[tuple[str, dict[str, Any]]] = []
    svc = WebService(
        lib_dir,
        machine=_ready_machine(tmp_path),
        which_fn=lambda _: "ffmpeg",
        chat_factory=lambda cfg, _sec, _usage: _RecordingChat(cfg, ai_calls),  # type: ignore[arg-type,return-value]
        get_secret_fn=lambda _u: "",
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        # 1) Normal POST /run on chapter 2 -> 409 uncertain_confirmation_required (prescan anchored to ch 1)
        st1, _, raw1 = _http(
            server,
            "POST",
            "/api/projects/uncertain-book/run",
            body={"mode": "single", "phase": "analyze", "chapter_id": 2},
            auth=True,
        )
        assert st1 == 409
        body1 = json.loads(raw1.decode("utf-8"))
        assert body1["code"] == "uncertain_confirmation_required"
        assert any(item["kind"] == "prescan" for item in body1["details"]["items"])
        token1 = body1["details"]["retry_token"]
        assert ai_calls == []

        # 2) Consume token1 -> starts job and completes chapter 2 analyze!
        st2, _, _ = _http(
            server,
            "POST",
            "/api/projects/uncertain-book/run",
            body={"mode": "single", "phase": "analyze", "chapter_id": 2, "retry_token": token1},
            auth=True,
        )
        assert st2 == 202
        _wait_for(lambda: svc.get_project_job("uncertain-book")["job"]["status"] == "completed")
        assert [k for k, _ in ai_calls] == ["prescan", "script"]

        # 3) Re-seed uncertain on ch 1 and try to REUSE consumed token1 -> 409 invalid_retry_token (0 AI calls!)
        ai_calls.clear()
        with Project(proj_dir, create=False) as proj:
            with proj.script_transaction():
                proj.db.execute("INSERT OR REPLACE INTO work VALUES (1,'script','vi',0,'fp','uncertain')")
        st3, _, raw3 = _http(
            server,
            "POST",
            "/api/projects/uncertain-book/run",
            body={"mode": "single", "phase": "analyze", "chapter_id": 1, "retry_token": token1},
            auth=True,
        )
        assert st3 == 409
        assert json.loads(raw3.decode("utf-8"))["code"] == "invalid_retry_token"
        assert ai_calls == []

        # 4) Legacy book-wide voice receipt (voice_request:vi) blocks assign_voices(strategy="ai")
        #    but is bypassed cleanly by assign_voices(strategy="local") with 0 AI calls!
        with Project(proj_dir, create=False) as proj:
            with proj.script_transaction():
                proj.db.execute("DELETE FROM work WHERE state='uncertain'")
                ch1 = proj.chapters()[0]
                proj.apply_analysis(ch1.id, 0, len(ch1.text), [AnalysisSpan(0, len(ch1.text), "narrator", "")], [], {})
                proj.db.execute("UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR' WHERE chapter=?", (ch1.id,))
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,'analyze','','done')", (ch1.id,))
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,'scene','','done')", (ch1.id,))
                proj.set_setting(f"voice_work:{TARGET}", json.dumps({"state": "uncertain"}))

        class _Tts:
            def __init__(self, _c: TtsConfig) -> None:
                pass
            def __enter__(self) -> _Tts:
                return self
            def __exit__(self, *a: object) -> None:
                return None
            def voices(self, lang: str) -> list[Voice]:
                return [Voice("vi_an", "An", lang)]

        monkeypatch.setattr(workflow, "TtsSession", _Tts)
        st_v_ai, _, raw_v_ai = _http(
            server,
            "POST",
            "/api/projects/uncertain-book/run",
            body={"mode": "single", "phase": "assign_voices", "voice_strategy": "ai"},
            auth=True,
        )
        assert st_v_ai == 409
        err_v_ai = json.loads(raw_v_ai.decode("utf-8"))
        assert err_v_ai["code"] == "uncertain_confirmation_required"
        assert any(item["kind"] == "voice" for item in err_v_ai["details"]["items"])

        # Local voice strategy succeeds immediately with 0 AI calls!
        st_v_loc, _, _ = _http(
            server,
            "POST",
            "/api/projects/uncertain-book/run",
            body={"mode": "single", "phase": "assign_voices", "voice_strategy": "local"},
            auth=True,
        )
        assert st_v_loc == 202
        _wait_for(lambda: svc.get_project_job("uncertain-book")["job"]["status"] == "completed")
        assert ai_calls == []
    finally:
        server.shutdown()
        server.server_close()


# ---------------------------------------------------------------------------
# 4. Speaker repair preserving COTE-style paid translations + clean chapters independent
# ---------------------------------------------------------------------------


def test_speaker_repair_preserves_paid_translations_while_clean_chapter_runs_independently(
    tmp_path: Path,
) -> None:
    lib_dir = tmp_path / "lib"
    proj_dir = lib_dir / "cote-repair"
    ch1_text = "Alice bước vào.\n“Đừng di chuyển!”"
    ch2_text = "Trời đã sáng."
    src = tmp_path / "cote.txt"
    src.write_text(ch1_text + "\n" + ch2_text, encoding="utf-8")

    with Project(proj_dir, create=True) as proj:
        proj.set_setting("project_title", "COTE Repair")
        proj.append_volume(src, [DraftChapter("Ch 1", ch1_text), DraftChapter("Ch 2", ch2_text)])
        proj.allow_endpoint("http://127.0.0.1:18080/v1")
        with proj.script_transaction():
            alice = register_character(proj, "Alice", gender="female")
            proj.apply_analysis(
                1, 0, len(ch1_text),
                [
                    AnalysisSpan(0, len("Alice bước vào.\n"), "narrator", "SYS_NARRATOR"),
                    AnalysisSpan(len("Alice bước vào.\n"), len(ch1_text), "narrator", "SYS_NARRATOR"),
                ],
                [], {},
            )
            s1, s2 = proj.spans(1, TARGET)
            proj.db.execute("UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR' WHERE id=?", (s1.id,))
            proj.db.execute("UPDATE spans SET segment_type='dialogue', speaker_id='SYS_NARRATOR' WHERE id=?", (s2.id,))
            proj.save_generated(1, TARGET, {s1.id: "Alice bước vào.", s2.id: "“Đừng di chuyển!” (đã trả phí)"})
            proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (1,'analyze','','done')")
            proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (1,'translate','vi','done')")
            proj.db.execute("INSERT OR REPLACE INTO audio VALUES (1,'vi','fp1',1)")
            ch1_mp3 = proj.audio_path(1, TARGET)
            ch1_mp3.parent.mkdir(parents=True, exist_ok=True)
            ch1_mp3.write_bytes(b"OLD-CH1")
            span_ids_before = [(s1.id, s1.start, s1.end), (s2.id, s2.start, s2.end)]

    ai_calls: list[tuple[str, dict[str, Any]]] = []
    svc = WebService(
        lib_dir,
        machine=_ready_machine(tmp_path),
        which_fn=lambda _: "ffmpeg",
        chat_factory=lambda cfg, _sec, _usage: _RecordingChat(cfg, ai_calls),  # type: ignore[arg-type,return-value]
        get_secret_fn=lambda _u: "",
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        # 1) Normal run on Ch 1 blocked by dialogue_narrator_speaker
        st_blk, _, raw_blk = _http(
            server, "POST", "/api/projects/cote-repair/run",
            body={"mode": "single", "phase": "analyze", "chapter_id": 1}, auth=True,
        )
        assert st_blk == 409
        blk = json.loads(raw_blk.decode("utf-8"))
        assert blk["code"] == "dialogue_narrator_speaker"
        assert blk["details"]["chapter_id"] == 1
        assert blk["details"]["span_id"] == span_ids_before[1][0]

        # 2) Clean Ch 2 runs analyze + translate independently even while Ch 1 has a blocker!
        st_ch2, _, _ = _http(
            server, "POST", "/api/projects/cote-repair/run",
            body={"mode": "single", "phase": "analyze", "chapter_id": 2}, auth=True,
        )
        assert st_ch2 == 202
        _wait_for(lambda: svc.get_project_job("cote-repair")["job"]["status"] == "completed")
        assert [k for k, _ in ai_calls] == ["script"]

        # 3) Explicit repair_speakers=True on Ch 1 repairs speaker, keeps span_id & paid translation fresh!
        ai_calls.clear()
        st_rep, _, _ = _http(
            server, "POST", "/api/projects/cote-repair/run",
            body={"mode": "single", "phase": "analyze", "chapter_id": 1, "repair_speakers": True}, auth=True,
        )
        assert st_rep == 202
        _wait_for(lambda: svc.get_project_job("cote-repair")["job"]["status"] == "completed")
        assert [k for k, _ in ai_calls] == ["speaker_repair"]

        with Project(proj_dir, create=False) as check:
            spans_after = check.spans(1, TARGET)
            assert [(s.id, s.start, s.end) for s in spans_after] == span_ids_before
            assert spans_after[1].speaker_id == alice
            assert spans_after[1].translation == "“Đừng di chuyển!” (đã trả phí)"
            assert spans_after[1].stale is False
            assert not check.audio_current(1, TARGET)
    finally:
        server.shutdown()
        server.server_close()


# ---------------------------------------------------------------------------
# 5. Read-only legacy v7 & v11 DB inspection (0 mutations, 0 WAL/SHM, reader gating)
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("legacy_version", [7, 11])
def test_readonly_legacy_v7_and_v11_db_never_mutates_and_gates_reader(
    tmp_path: Path, legacy_version: int
) -> None:
    lib_dir = tmp_path / "lib"
    proj_dir = lib_dir / f"legacy-v{legacy_version}"
    # Build 387 spans in Chapter 1 (COTE-scale complete translation), 1 partial chapter, 1 empty chapter
    ch1_lines = [f"Sentence {i}.\n" for i in range(1, 388)]
    ch1_text = "".join(ch1_lines)
    ch2_text = "Part one.\nPart two."
    ch3_text = "Untranslated chapter."
    src = tmp_path / f"legacy-{legacy_version}.txt"
    src.write_text(ch1_text + ch2_text + ch3_text, encoding="utf-8")

    with Project(proj_dir, create=True) as proj:
        proj.set_setting("project_title", f"Legacy v{legacy_version}")
        proj.append_volume(
            src,
            [
                DraftChapter("Chương 1", ch1_text),
                DraftChapter("Chương 2", ch2_text),
                DraftChapter("Chương 3", ch3_text),
            ],
        )
        with proj.script_transaction():
            # Chapter 1: 387 translated spans + per-chapter MP3 (no merge_export!)
            spans_c1: list[AnalysisSpan] = []
            pos = 0
            for line in ch1_lines:
                spans_c1.append(AnalysisSpan(pos, pos + len(line), "narrator", "SYS_NARRATOR"))
                pos += len(line)
            proj.apply_analysis(1, 0, len(ch1_text), spans_c1, [], {})
            c1_rows = proj.spans(1)
            proj.db.executemany(
                "UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR' WHERE id=?",
                [(s.id,) for s in c1_rows],
            )
            proj.save_generated(1, TARGET, {s.id: f"Câu dịch {idx}." for idx, s in enumerate(c1_rows, 1)})
            proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (1,'analyze','','done')")
            proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (1,'translate','vi','done')")
            proj.db.execute("INSERT OR REPLACE INTO audio VALUES (1,'vi','fp1',1)")
            mp3_1 = proj.audio_path(1, TARGET)
            mp3_1.parent.mkdir(parents=True, exist_ok=True)
            mp3_1.write_bytes(b"ID3" + b"\x00" * 128)

            # Chapter 2: partial translation (only 1 of 2 spans translated)
            proj.apply_analysis(
                2, 0, len(ch2_text),
                [AnalysisSpan(0, len("Part one.\n"), "narrator", ""), AnalysisSpan(len("Part one.\n"), len(ch2_text), "narrator", "")],
                [], {},
            )
            c2_rows = proj.spans(2)
            proj.save_generated(2, TARGET, {c2_rows[0].id: "Phần một."})
            proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (2,'analyze','','done')")

    # Downgrade schema strictly to v7 or v11 (removing v12 tables) & checkpoint so no WAL/SHM exists!
    db_path = proj_dir / "project.db"
    with closing(sqlite3.connect(db_path)) as db:
        db.execute("PRAGMA journal_mode=DELETE")
        db.executescript(
            """
            DROP TABLE IF EXISTS chapter_audio_cues;
            DROP TABLE IF EXISTS chapter_audio_index;
            DROP TABLE IF EXISTS studio_job;
            """
        )
        if legacy_version == 7:
            db.executescript(
                """
                DROP TABLE IF EXISTS script_chunks;
                DROP TABLE IF EXISTS script_warnings;
                DROP TABLE IF EXISTS volume_prescans;
                DROP TABLE IF EXISTS chapter_povs;
                """
            )
        db.execute(f"PRAGMA user_version = {legacy_version}")
        db.commit()
    for suffix in ("-wal", "-shm"):
        sidecar = Path(str(db_path) + suffix)
        if sidecar.exists():
            sidecar.unlink()

    before_hash = _sha256_file(db_path)
    before_mtime = db_path.stat().st_mtime_ns

    svc = WebService(lib_dir, machine=_ready_machine(tmp_path), which_fn=lambda _: "ffmpeg")
    controller = WebStudioController(svc, load_catalog_fn=lambda _cfg, lang: [Voice("vi_an", "An", lang)])
    server = create_server(library_dir=lib_dir, port=0, service=svc, studio_controller=controller)
    _start_server(server)
    try:
        st_list, _, _ = _http(server, "GET", "/api/projects")
        assert st_list == 200
        st_det, _, raw_det = _http(server, "GET", f"/api/projects/legacy-v{legacy_version}")
        assert st_det == 200
        det = json.loads(raw_det.decode("utf-8"))
        assert det["chapters"][0]["translated_count"] == 387
        assert det["chapters"][0]["translation_state"] == "complete"
        assert det["chapters"][0]["audio_ready"] is True
        assert det["chapters"][1]["translation_state"] == "partial"
        assert det["chapters"][2]["translation_state"] == "none"
        phases_by_id = {p["id"]: p for p in det["phases"]}
        assert phases_by_id["merge_export"]["state"] in {"pending", "blocked"}
        assert phases_by_id["synthesize_audio"]["done_units"] == 1
        assert phases_by_id["synthesize_audio"]["total_units"] == 3

        # Reader on complete chapter 1: paginates with limit cap <= 100 and enforces reader_revision on offset > 0
        st_r1, _, raw_r1 = _http(
            server, "GET", f"/api/projects/legacy-v{legacy_version}/chapters/1/reader?offset=0&limit=500"
        )
        assert st_r1 == 200
        r1 = json.loads(raw_r1.decode("utf-8"))
        assert r1["translation_state"] == "complete"
        assert len(r1["cards"]) == 100
        assert r1["total_count"] == 387
        assert r1["has_more"] is True
        rev = r1["reader_revision"]

        st_r2, _, raw_r2 = _http(
            server, "GET", f"/api/projects/legacy-v{legacy_version}/chapters/1/reader?offset=100&limit=50&reader_revision={rev}"
        )
        assert st_r2 == 200
        assert len(json.loads(raw_r2.decode("utf-8"))["cards"]) == 50

        st_stale, _, raw_stale = _http(
            server, "GET", f"/api/projects/legacy-v{legacy_version}/chapters/1/reader?offset=100&limit=50&reader_revision=wrong-rev"
        )
        assert st_stale == 409
        assert json.loads(raw_stale.decode("utf-8"))["code"] == "stale_revision"

        # Reader on partial chapter 2 and untranslated chapter 3 MUST return cards: []
        for ch_id, expected_state in ((2, "partial"), (3, "none")):
            st_u, _, raw_u = _http(server, "GET", f"/api/projects/legacy-v{legacy_version}/chapters/{ch_id}/reader")
            assert st_u == 200
            body_u = json.loads(raw_u.decode("utf-8"))
            assert body_u["translation_state"] == expected_state
            assert body_u["cards"] == []

        # Also hit GET /runs, GET /voices, GET /job
        assert _http(server, "GET", f"/api/projects/legacy-v{legacy_version}/runs")[0] == 200
        assert _http(server, "GET", f"/api/projects/legacy-v{legacy_version}/voices")[0] == 200
        assert _http(server, "GET", f"/api/projects/legacy-v{legacy_version}/job")[0] == 200
    finally:
        server.shutdown()
        server.server_close()

    # Byte-for-byte zero mutation proof!
    assert _sha256_file(db_path) == before_hash
    assert db_path.stat().st_mtime_ns == before_mtime
    assert not Path(str(db_path) + "-wal").exists()
    assert not Path(str(db_path) + "-shm").exists()


# ---------------------------------------------------------------------------
# 6. Real FFmpeg cues, waveform peaks (<=1024), merged audio, Range 206/416, lazy decode
# ---------------------------------------------------------------------------


def test_real_ffmpeg_audio_timeline_cues_waveform_merged_and_lazy_legacy_decode(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    ffmpeg_bin = shutil.which("ffmpeg")
    if ffmpeg_bin is None:
        pytest.skip("ffmpeg not installed on PATH")

    lib_dir = tmp_path / "lib"
    proj_dir = lib_dir / "ffmpeg-studio"
    ch1_text = "First line.\nSecond line.\nThird line."
    ch2_text = "Chapter two line."
    src = tmp_path / "ffmpeg.txt"
    src.write_text(ch1_text + "\n" + ch2_text, encoding="utf-8")

    machine = _ready_machine(tmp_path)
    tts_cfg = TtsConfig("kokoro", Path(sys.executable), Path(str(machine.value("tts/model"))), "cpu")
    identity = model_identity(tts_cfg)

    with Project(proj_dir, create=True) as proj:
        proj.set_setting("project_title", "FFmpeg Timing Studio")
        proj.append_volume(src, [DraftChapter("Ch 1", ch1_text), DraftChapter("Ch 2", ch2_text)])
        with proj.script_transaction():
            proj.apply_analysis(
                1, 0, len(ch1_text),
                [
                    AnalysisSpan(0, len("First line.\n"), "narrator", "SYS_NARRATOR"),
                    AnalysisSpan(len("First line.\n"), len("First line.\nSecond line.\n"), "narrator", "SYS_NARRATOR"),
                    AnalysisSpan(len("First line.\nSecond line.\n"), len(ch1_text), "narrator", "SYS_NARRATOR"),
                ],
                [], {},
            )
            c1_spans = proj.spans(1)
            for s in c1_spans:
                proj.db.execute("UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR' WHERE id=?", (s.id,))
            proj.save_generated(1, TARGET, {
                c1_spans[0].id: "Câu một.",
                c1_spans[1].id: "Câu hai.",
                c1_spans[2].id: "Câu ba.",
            })
            proj.apply_analysis(2, 0, len(ch2_text), [AnalysisSpan(0, len(ch2_text), "narrator", "SYS_NARRATOR")], [], {})
            c2_spans = proj.spans(2)
            proj.db.execute("UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR' WHERE id=?", (c2_spans[0].id,))
            proj.save_generated(2, TARGET, {c2_spans[0].id: "Chương hai."})
            for cid in (1, 2):
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,'analyze','','done')", (cid,))
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,'translate','vi','done')", (cid,))
        proj.set_voice(TARGET, "narrator", identity, "vi_an", True)

        freq_map = {"Câu một.": 260.0, "Câu hai.": 440.0, "Câu ba.": 660.0, "Chương hai.": 520.0}

        class _ToneSession:
            def __init__(self, _c: TtsConfig) -> None:
                pass
            def __enter__(self) -> _ToneSession:
                return self
            def __exit__(self, *a: object) -> None:
                return None
            def voices(self, lang: str) -> list[Voice]:
                return [Voice("vi_an", "An", lang)]
            def synthesize(self, text: str, _voice: str, _lang: str, output: Path) -> None:
                _write_tone_wav(output, freq_map.get(text.strip(), 330.0), duration_s=0.22)

        monkeypatch.setattr(workflow, "TtsSession", _ToneSession)
        monkeypatch.setattr(backend, "TtsSession", _ToneSession)

        # Real FFmpeg encode via Phase 4 + real FFmpeg concat via Phase 5
        completed = synthesize_chapters(proj, tts_cfg, lambda _: None, lambda: False)
        assert completed == [1, 2]
        merged_path = merge_export(proj, lambda _: None, lambda: False)
        assert merged_path.is_file()
        assert proj.audio_path(1, TARGET).is_file() and proj.audio_path(2, TARGET).is_file()

        idx_row = proj.get_chapter_audio_index(1, TARGET)
        assert idx_row is not None
        assert idx_row["sample_rate"] == TARGET_SAMPLE_RATE
        assert idx_row["frame_count"] > 0
        assert 1 <= len(idx_row["peaks"]) <= MAX_WAVEFORM_PEAKS
        db_cues = proj.get_chapter_audio_cues(1, TARGET)
        assert [c[1] for c in db_cues] == [s.id for s in c1_spans]
        for i, (_ord, _sid, start_f, end_f) in enumerate(db_cues):
            assert end_f > start_f
            if i > 0:
                assert start_f >= db_cues[i - 1][3]

    svc = WebService(lib_dir, machine=machine, which_fn=lambda _: ffmpeg_bin)
    controller = WebStudioController(svc, load_catalog_fn=lambda _c, lang: [Voice("vi_an", "An", lang)])
    server = create_server(library_dir=lib_dir, port=0, service=svc, studio_controller=controller)
    _start_server(server)
    try:
        # 1) Indexed chapter timeline endpoint
        st_t1, _, raw_t1 = _http(server, "GET", "/api/projects/ffmpeg-studio/chapters/1/audio/timeline")
        assert st_t1 == 200
        t1 = json.loads(raw_t1.decode("utf-8"))
        assert t1["timing_available"] is True
        assert t1["duration_ms"] > 0
        assert 1 <= len(t1["peaks"]) <= MAX_WAVEFORM_PEAKS
        assert all(isinstance(v, int) and 0 <= v <= 255 for v in t1["peaks"])
        assert len(t1["cues"]) == 3
        for i, cue in enumerate(t1["cues"]):
            assert cue["end_ms"] > cue["start_ms"]
            if i > 0:
                assert cue["start_ms"] >= t1["cues"][i - 1]["end_ms"]

        # 2) Merged timeline endpoint + Range 206/416 + download=1
        st_mt, _, raw_mt = _http(server, "GET", "/api/projects/ffmpeg-studio/audio/merged/timeline?volume_id=all")
        assert st_mt == 200
        mt = json.loads(raw_mt.decode("utf-8"))
        assert mt["timing_available"] is False
        assert mt["duration_ms"] > t1["duration_ms"]
        assert 1 <= len(mt["peaks"]) <= MAX_WAVEFORM_PEAKS

        st_rng, hdr_rng, chunk = _http(
            server, "GET", "/api/projects/ffmpeg-studio/audio/merged?volume_id=all",
            headers={"Range": "bytes=0-127"},
        )
        assert st_rng == 206 and len(chunk) == 128 and hdr_rng["accept-ranges"] == "bytes"
        assert _http(
            server, "GET", "/api/projects/ffmpeg-studio/audio/merged?volume_id=all",
            headers={"Range": "bytes=99999999-"},
        )[0] == 416
        st_dl, hdr_dl, full_merged = _http(
            server, "GET", "/api/projects/ffmpeg-studio/audio/merged?volume_id=all&download=1"
        )
        assert st_dl == 200 and "attachment" in hdr_dl["content-disposition"] and len(full_merged) > 128

        # 3) Remove v12 index row -> legacy untimed MP3 lazily decodes real waveform peaks without mutating DB!
        with Project(proj_dir, create=False) as proj:
            with proj.script_transaction():
                proj.db.execute("DELETE FROM chapter_audio_index WHERE chapter=1")
                proj.db.execute("DELETE FROM chapter_audio_cues WHERE chapter=1")
        st_leg, _, raw_leg = _http(server, "GET", "/api/projects/ffmpeg-studio/chapters/1/audio/timeline")
        assert st_leg == 200
        leg = json.loads(raw_leg.decode("utf-8"))
        assert leg["timing_available"] is False
        assert leg["cues"] == []
        assert leg["duration_ms"] > 0
        assert 1 <= len(leg["peaks"]) <= MAX_WAVEFORM_PEAKS
    finally:
        server.shutdown()
        server.server_close()


# ---------------------------------------------------------------------------
# 7. Voices endpoints (assign, lock-only preserves audio, stale_voice_revision, policy, refresh) + Runs
# ---------------------------------------------------------------------------


def test_voices_assign_lock_invalidation_policy_refresh_and_runs_switch(tmp_path: Path) -> None:
    lib_dir = tmp_path / "lib"
    proj_dir = lib_dir / "voices-book"
    src = tmp_path / "voices.txt"
    src.write_text("Alice spoke.\nBob replied.", encoding="utf-8")

    machine = _ready_machine(tmp_path)
    tts_cfg = TtsConfig("kokoro", Path(sys.executable), Path(str(machine.value("tts/model"))), "cpu")
    identity = model_identity(tts_cfg)

    with Project(proj_dir, create=True) as proj:
        proj.set_setting("project_title", "Voices Studio")
        proj.append_volume(src, [DraftChapter("Ch 1", "Alice spoke."), DraftChapter("Ch 2", "Bob replied.")])
        with proj.script_transaction():
            alice = register_character(proj, "Alice", gender="female")
            bob = register_character(proj, "Bob", gender="male")
            proj.apply_analysis(1, 0, len("Alice spoke."), [AnalysisSpan(0, len("Alice spoke."), "character", alice)], [], {})
            proj.apply_analysis(2, 0, len("Bob replied."), [AnalysisSpan(0, len("Bob replied."), "character", bob)], [], {})
            for cid, spk in ((1, alice), (2, bob)):
                proj.db.execute("UPDATE spans SET segment_type='dialogue', speaker_id=? WHERE chapter=?", (spk, cid))
                proj.db.execute("INSERT OR REPLACE INTO audio VALUES (?,'vi','fp',1)", (cid,))
                p = proj.audio_path(cid, TARGET)
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_bytes(b"MP3")
        alice_role = voice_role(proj, alice)
        bob_role = voice_role(proj, bob)
        proj.set_voice(TARGET, alice_role, identity, "vi_an", False)
        proj.set_voice(TARGET, bob_role, identity, "vi_binh", False)
        with proj.script_transaction():
            for cid in (1, 2):
                proj.db.execute("INSERT OR REPLACE INTO audio VALUES (?,'vi','fp',1)", (cid,))
                p = proj.audio_path(cid, TARGET)
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_bytes(b"MP3")
        project_runs.new_run(proj)
        project_runs.select_run(proj, 1)

    catalog = [Voice("vi_an", "An", "vi"), Voice("vi_binh", "Bình", "vi"), Voice("vi_chi", "Chi", "vi")]
    svc = WebService(lib_dir, machine=machine, which_fn=lambda _: "ffmpeg")
    controller = WebStudioController(svc, load_catalog_fn=lambda _c, _l: list(catalog))
    server = create_server(library_dir=lib_dir, port=0, service=svc, studio_controller=controller)
    _start_server(server)
    try:
        # Refresh catalog first so local catalog cache is populated
        st_ref, _, raw_ref = _http(
            server, "POST", "/api/projects/voices-book/voices/catalog/refresh",
            body={"expected_run_number": 1},
            auth=True,
        )
        assert st_ref == 200
        ref_body = json.loads(raw_ref.decode("utf-8"))
        assert len(ref_body["catalog_voices"]) == 3

        st_v, _, raw_v = _http(server, "GET", "/api/projects/voices-book/voices")
        assert st_v == 200
        vdata = json.loads(raw_v.decode("utf-8"))
        vrev = vdata["voice_revision"]
        assert len(vdata["catalog_voices"]) == 3

        # Stale voice_revision -> 409 stale_revision
        st_sr, _, raw_sr = _http(
            server, "POST", "/api/projects/voices-book/voices/assign",
            body={
                "expected_run_number": 1,
                "expected_voice_revision": "bad-rev",
                "role": alice_role,
                "voice_id": "vi_chi",
                "locked": True,
            },
            auth=True,
        )
        assert st_sr == 409
        assert json.loads(raw_sr.decode("utf-8"))["code"] == "stale_revision"

        # Lock-only toggle on Alice (same voice vi_an) -> preserves Chapter 1 audio!
        st_lock, _, raw_lock = _http(
            server, "POST", "/api/projects/voices-book/voices/assign",
            body={
                "expected_run_number": 1,
                "expected_voice_revision": vrev,
                "role": alice_role,
                "voice_id": "vi_an",
                "locked": True,
            },
            auth=True,
        )
        assert st_lock == 200
        lock_body = json.loads(raw_lock.decode("utf-8"))
        assert lock_body["affected_chapter_ids"] == []
        vrev2 = lock_body["voices"]["voice_revision"]
        with Project(proj_dir, create=False) as check:
            assert check.audio_current(1, TARGET) and check.audio_current(2, TARGET)

        # Changing Alice's voice to vi_chi -> invalidates ONLY Chapter 1, leaves Chapter 2 current!
        st_chg, _, raw_chg = _http(
            server, "POST", "/api/projects/voices-book/voices/assign",
            body={
                "expected_run_number": 1,
                "expected_voice_revision": vrev2,
                "role": alice_role,
                "voice_id": "vi_chi",
                "locked": True,
            },
            auth=True,
        )
        assert st_chg == 200
        chg_body = json.loads(raw_chg.decode("utf-8"))
        assert chg_body["affected_chapter_ids"] == [1]
        with Project(proj_dir, create=False) as check:
            assert not check.audio_current(1, TARGET)
            assert check.audio_current(2, TARGET)

        # Policy update
        st_pol, _, raw_pol = _http(
            server, "POST", "/api/projects/voices-book/voices/policy",
            body={
                "expected_run_number": 1,
                "allow_all": False,
                "voice_ids": ["vi_an", "vi_chi"],
                "share": True,
            },
            auth=True,
        )
        assert st_pol == 200
        pol_body = json.loads(raw_pol.decode("utf-8"))
        assert pol_body["share_voices"] is True
        assert pol_body["whitelist"] == ["vi_an", "vi_chi"]

        # Runs list & select
        st_runs, _, raw_runs = _http(server, "GET", "/api/projects/voices-book/runs")
        assert st_runs == 200
        assert [r["number"] for r in json.loads(raw_runs.decode("utf-8"))["runs"]] == [1, 2]
        st_sel, _, raw_sel = _http(
            server, "POST", "/api/projects/voices-book/runs/select",
            body={"run_number": 2},
            auth=True,
        )
        assert st_sel == 200
        assert json.loads(raw_sel.decode("utf-8"))["active_run_number"] == 2
    finally:
        server.shutdown()
        server.server_close()


# ---------------------------------------------------------------------------
# 8. All removed Pro/Edit routes MUST return 404
# ---------------------------------------------------------------------------


def test_removed_pro_edit_routes_return_404(tmp_path: Path) -> None:
    lib_dir = tmp_path / "lib"
    proj_dir = lib_dir / "routes-404"
    src = tmp_path / "r.txt"
    src.write_text("Hello.", encoding="utf-8")
    with Project(proj_dir, create=True) as proj:
        proj.append_volume(src, [DraftChapter("Ch 1", "Hello.")])

    svc = WebService(lib_dir, machine=_ready_machine(tmp_path), which_fn=lambda _: "ffmpeg")
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        removed_get = [
            "/api/projects/routes-404/review",
            "/api/projects/routes-404/characters",
            "/api/projects/routes-404/address-rules",
            "/api/projects/routes-404/glossary",
        ]
        for path in removed_get:
            st, _, _ = _http(server, "GET", path)
            assert st == 404, f"Expected 404 for GET {path}, got {st}"

        removed_post = [
            "/api/projects/routes-404/mode",
            "/api/projects/routes-404/phases/approve",
            "/api/projects/routes-404/spans/1",
            "/api/projects/routes-404/pov",
            "/api/projects/routes-404/characters",
            "/api/projects/routes-404/characters/1",
            "/api/projects/routes-404/address-rules",
            "/api/projects/routes-404/glossary",
        ]
        for path in removed_post:
            st, _, _ = _http(server, "POST", path, body={}, auth=True)
            assert st == 404, f"Expected 404 for POST {path}, got {st}"
    finally:
        server.shutdown()
        server.server_close()


# ---------------------------------------------------------------------------
# 9. Local MP3 audio-folder opener & protected POST endpoint
# ---------------------------------------------------------------------------


def test_open_local_folder_cross_platform_no_shell(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from story_audiobook.web import service as web_service_mod

    target_dir = tmp_path / "audio" / "vi"
    target_dir.mkdir(parents=True)

    # Nonexistent directory raises OSError
    with pytest.raises(OSError):
        web_service_mod.open_local_folder(tmp_path / "missing-dir", platform="win32")

    # Windows prefers os.startfile when present
    startfile_calls: list[str] = []

    def fake_startfile(path_str: str) -> None:
        startfile_calls.append(path_str)

    monkeypatch.setattr(web_service_mod.os, "startfile", fake_startfile, raising=False)
    web_service_mod.open_local_folder(target_dir, platform="win32")
    assert startfile_calls == [str(target_dir.resolve())]

    # macOS uses open without shell
    popen_calls: list[tuple[list[str], dict[str, Any]]] = []

    def fake_popen(cmd: list[str], **kwargs: Any) -> object:
        popen_calls.append((cmd, kwargs))
        return object()

    monkeypatch.setattr(web_service_mod.subprocess, "Popen", fake_popen)
    web_service_mod.open_local_folder(target_dir, platform="darwin")
    assert len(popen_calls) == 1
    assert popen_calls[0][0] == ["open", str(target_dir.resolve())]
    assert popen_calls[0][1].get("shell") is False

    # Linux uses xdg-open without shell
    popen_calls.clear()
    web_service_mod.open_local_folder(target_dir, platform="linux")
    assert len(popen_calls) == 1
    assert popen_calls[0][0] == ["xdg-open", str(target_dir.resolve())]
    assert popen_calls[0][1].get("shell") is False
    assert popen_calls[0][1].get("start_new_session") is True


def test_audio_open_folder_endpoint_validation_runs_and_legacy_layouts(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from story_audiobook.web import service as web_service_mod

    lib_dir = tmp_path / "lib"
    proj_dir = lib_dir / "folder-book"
    src = tmp_path / "book.txt"
    src.write_text("Chapter text.", encoding="utf-8")
    with Project(proj_dir, create=True) as proj:
        proj.append_volume(src, [DraftChapter("Ch 1", "Chapter text.")])
        proj.set_setting("target_language", TARGET)

    opened: list[Path] = []
    svc = WebService(
        lib_dir,
        machine=_ready_machine(tmp_path),
        which_fn=lambda _: "ffmpeg",
        folder_opener=lambda p: opened.append(p),
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    _start_server(server)
    try:
        # 1) CSRF / Origin / method guards enforced
        st_no_csrf, _, _ = _http(server, "POST", "/api/projects/folder-book/audio/open-folder", body={})
        assert st_no_csrf == 403
        st_bad_origin, _, _ = _http(
            server,
            "POST",
            "/api/projects/folder-book/audio/open-folder",
            body={},
            headers={"X-CSRF-Token": server.csrf_token, "Origin": "http://evil.example"},
        )
        assert st_bad_origin == 403
        st_get, _, _ = _http(server, "GET", "/api/projects/folder-book/audio/open-folder")
        assert st_get == 404
        assert opened == []

        # 2) Arbitrary user-supplied path is rejected
        st_path, _, raw_path = _http(
            server,
            "POST",
            "/api/projects/folder-book/audio/open-folder",
            body={"path": str(tmp_path)},
            auth=True,
        )
        assert st_path == 400
        assert json.loads(raw_path.decode("utf-8"))["code"] == "arbitrary_path_forbidden"
        assert opened == []

        # 3) No MP3 yet -> detail reports available=False, POST returns 404 honestly
        st_det0, _, raw_det0 = _http(server, "GET", "/api/projects/folder-book")
        assert st_det0 == 200
        det0 = json.loads(raw_det0.decode("utf-8"))
        assert det0["audio_folder"]["available"] is False
        assert det0["audio_folder"]["mp3_count"] == 0

        st_none, _, raw_none = _http(
            server,
            "POST",
            "/api/projects/folder-book/audio/open-folder",
            body={"expected_run_number": 1},
            auth=True,
        )
        assert st_none == 404
        assert json.loads(raw_none.decode("utf-8"))["code"] == "audio_folder_not_available"
        assert opened == []

        # 4) Chapter MP3 ONLY (no merged export!) -> available=True and opens <project>/audio/vi
        run1_audio_dir = proj_dir / "audio" / "vi"
        run1_audio_dir.mkdir(parents=True, exist_ok=True)
        (run1_audio_dir / "0001.mp3").write_bytes(b"ID3chapter1mp3data")

        st_det1, _, raw_det1 = _http(server, "GET", "/api/projects/folder-book")
        assert st_det1 == 200
        det1 = json.loads(raw_det1.decode("utf-8"))
        assert det1["audio_folder"]["available"] is True
        assert det1["audio_folder"]["mp3_count"] == 1
        assert det1["audio_folder"]["relative_path"] == "audio/vi"
        assert det1["merged_audio"]["available"] is False

        st_ok1, _, raw_ok1 = _http(
            server,
            "POST",
            "/api/projects/folder-book/audio/open-folder",
            body={"expected_run_number": 1},
            auth=True,
        )
        assert st_ok1 == 200
        ok1 = json.loads(raw_ok1.decode("utf-8"))
        assert ok1["opened"] is True
        assert ok1["active_run_number"] == 1
        assert ok1["mp3_count"] == 1
        assert ok1["relative_path"] == "audio/vi"
        assert opened == [run1_audio_dir.resolve()]
        opened.clear()

        # 5) Switch to Run #2 -> stale expected_run_number=1 gets 409; empty Run #2 gets 404; Run #2 MP3 opens Run #2 folder!
        with Project(proj_dir, create=False) as proj:
            project_runs.new_run(proj)

        st_stale, _, raw_stale = _http(
            server,
            "POST",
            "/api/projects/folder-book/audio/open-folder",
            body={"expected_run_number": 1},
            auth=True,
        )
        assert st_stale == 409
        assert json.loads(raw_stale.decode("utf-8"))["code"] == "stale_run"
        assert opened == []

        st_empty_r2, _, raw_empty_r2 = _http(
            server,
            "POST",
            "/api/projects/folder-book/audio/open-folder",
            body={"expected_run_number": 2},
            auth=True,
        )
        assert st_empty_r2 == 404
        assert json.loads(raw_empty_r2.decode("utf-8"))["code"] == "audio_folder_not_available"
        assert opened == []

        run2_audio_dir = proj_dir / ".project-runs" / "run-000002" / "audio" / "vi"
        run2_audio_dir.mkdir(parents=True, exist_ok=True)
        (run2_audio_dir / "0001.mp3").write_bytes(b"ID3run2chapter1")

        st_ok2, _, raw_ok2 = _http(
            server,
            "POST",
            "/api/projects/folder-book/audio/open-folder",
            body={"expected_run_number": 2},
            auth=True,
        )
        assert st_ok2 == 200
        ok2 = json.loads(raw_ok2.decode("utf-8"))
        assert ok2["active_run_number"] == 2
        assert ok2["relative_path"] == ".project-runs/run-000002/audio/vi"
        assert opened == [run2_audio_dir.resolve()]
        opened.clear()

        # 6) Legacy direct audio/*.mp3 and audio/original/*.mp3 fallback directories
        legacy_direct = lib_dir / "legacy-direct"
        with Project(legacy_direct, create=True) as proj:
            proj.append_volume(src, [DraftChapter("Ch 1", "Chapter text.")])
        (legacy_direct / "audio").mkdir(parents=True, exist_ok=True)
        (legacy_direct / "audio" / "0001.mp3").write_bytes(b"ID3legacy-direct")
        st_ld, _, raw_ld = _http(
            server,
            "POST",
            "/api/projects/legacy-direct/audio/open-folder",
            body={},
            auth=True,
        )
        assert st_ld == 200
        assert json.loads(raw_ld.decode("utf-8"))["relative_path"] == "audio"
        assert opened == [(legacy_direct / "audio").resolve()]
        opened.clear()

        legacy_orig = lib_dir / "legacy-orig"
        with Project(legacy_orig, create=True) as proj:
            proj.append_volume(src, [DraftChapter("Ch 1", "Chapter text.")])
        (legacy_orig / "audio" / "original").mkdir(parents=True, exist_ok=True)
        (legacy_orig / "audio" / "original" / "0001.mp3").write_bytes(b"ID3legacy-orig")
        st_lo, _, raw_lo = _http(
            server,
            "POST",
            "/api/projects/legacy-orig/audio/open-folder",
            body={},
            auth=True,
        )
        assert st_lo == 200
        assert json.loads(raw_lo.decode("utf-8"))["relative_path"] == "audio/original"
        assert opened == [(legacy_orig / "audio" / "original").resolve()]
        opened.clear()

        # 7) Symlink/reparse point rejection (403 forbidden_path)
        orig_reparse = web_service_mod._is_reparse_or_symlink  # pyright: ignore[reportPrivateUsage]

        def fake_reparse(path: Path) -> bool:
            return True if path == run2_audio_dir else orig_reparse(path)

        monkeypatch.setattr(web_service_mod, "_is_reparse_or_symlink", fake_reparse)
        st_sym, _, raw_sym = _http(
            server,
            "POST",
            "/api/projects/folder-book/audio/open-folder",
            body={"expected_run_number": 2},
            auth=True,
        )
        assert st_sym == 403
        assert json.loads(raw_sym.decode("utf-8"))["code"] == "forbidden_path"
        assert opened == []
        monkeypatch.setattr(web_service_mod, "_is_reparse_or_symlink", orig_reparse)

        # 8) Opener OS failure surfaces honestly as 500 open_folder_failed
        def failing_opener(_p: Path) -> None:
            raise OSError("xdg-open missing")

        monkeypatch.setattr(svc, "_folder_opener", failing_opener)
        st_fail, _, raw_fail = _http(
            server,
            "POST",
            "/api/projects/folder-book/audio/open-folder",
            body={"expected_run_number": 2},
            auth=True,
        )
        assert st_fail == 500
        assert json.loads(raw_fail.decode("utf-8"))["code"] == "open_folder_failed"
    finally:
        server.shutdown()
        server.server_close()


def test_studio_lazy_waveform_caches_permanent_failures_and_invalidates_on_replace(
    tmp_path: Path,
) -> None:
    import hashlib

    lib_dir = tmp_path / "lib"
    proj_dir = lib_dir / "fail-cache-book"
    src = tmp_path / "book.txt"
    src.write_text("Chương 1 nội dung.", encoding="utf-8")

    with Project(proj_dir, create=True) as proj:
        proj.set_setting("project_title", "Fail Cache Book")
        proj.append_volume(src, [DraftChapter("Ch 1", "Chương 1 nội dung.")])
        ch_id = proj.chapters()[0].id
        ch_mp3 = proj.audio_path(ch_id, TARGET)
        ch_mp3.parent.mkdir(parents=True, exist_ok=True)
        ch_mp3.write_bytes(b"CH1-BYTES")
        with proj.script_transaction():
            proj.db.execute("INSERT OR REPLACE INTO audio VALUES (?,?,?,1)", (ch_id, TARGET, "fp-ch1"))
            proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch_id, "audio", TARGET, "done"))

    def _write_merged(payload: bytes) -> Path:
        with Project(proj_dir, create=False) as proj:
            ch_id = proj.chapters()[0].id
            merged = proj.audio_path(ch_id, TARGET).with_name("toan-bo.mp3")
            merged.write_bytes(payload)
            st = merged.stat()
            receipt = json.dumps(
                {
                    "chapters": [[ch_id, "fp-ch1"]],
                    "file": [st.st_size, st.st_mtime_ns],
                    "sha256": hashlib.sha256(payload).hexdigest(),
                }
            )
            proj.set_setting(f"audio_export:{TARGET}:all", receipt)
            return merged

    merged_path = _write_merged(b"CORRUPT-MERGED-V1")

    decode_calls = 0
    mode = "fail"
    mutate_on_fail = False

    def controlled_decode(path: Path) -> tuple[int, int, bytes]:
        nonlocal decode_calls, mutate_on_fail
        decode_calls += 1
        if mutate_on_fail:
            mutate_on_fail = False
            path.write_bytes(b"MUTATED-MID-FAILURE" * 10)
            raise RuntimeError("corrupt during concurrent mutation")
        if mode == "fail":
            raise TimeoutError("FFmpeg giải mã waveform vượt quá thời gian chờ (30 giây).")
        return (8_000, 48_000, bytes([24, 96, 160, 210]))

    svc = WebService(lib_dir, installed_tts_fn=lambda _e: {}, which_fn=lambda _c: None)
    controller = WebStudioController(
        svc,
        load_catalog_fn=lambda _c, lang: [Voice("v1", "V1", lang)],
        decode_waveform_fn=controlled_decode,
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc, studio_controller=controller)
    _start_server(server)
    try:
        # 1) First visit fails and caches the permanent failure
        st1, _, raw1 = _http(server, "GET", "/api/projects/fail-cache-book/audio/merged/timeline?volume_id=all")
        assert st1 == 200
        d1 = json.loads(raw1.decode("utf-8"))
        assert d1["duration_ms"] == 0
        assert d1["peaks"] == []
        assert "vượt quá thời gian chờ" in d1.get("decode_error", "")
        assert decode_calls == 1

        # 2) Repeated visits for the exact unchanged failing file must NOT re-decode
        for _ in range(3):
            st_rep, _, raw_rep = _http(
                server, "GET", "/api/projects/fail-cache-book/audio/merged/timeline?volume_id=all"
            )
            assert st_rep == 200
            d_rep = json.loads(raw_rep.decode("utf-8"))
            assert d_rep["duration_ms"] == 0
            assert d_rep["peaks"] == []
            assert d_rep["decode_error"] == d1["decode_error"]
        assert decode_calls == 1

        # 3) Concurrent mutation during a failing decode returns 409 and does NOT poison cache
        _write_merged(b"CORRUPT-MERGED-V2-LONGER")
        mutate_on_fail = True
        st_race, _, raw_race = _http(
            server, "GET", "/api/projects/fail-cache-book/audio/merged/timeline?volume_id=all"
        )
        assert st_race == 409
        assert json.loads(raw_race.decode("utf-8"))["code"] == "stale_revision"
        # Old v1 entry may remain, but the mutated v2 entry must NOT be cached
        assert decode_calls == 2

        # 4) Replacing with a healthy merged file invalidates cache key and decodes cleanly
        mode = "ok"
        merged_path = _write_merged(b"HEALTHY-MERGED-V3" * 20)
        assert merged_path.is_file()
        st_ok, _, raw_ok = _http(
            server, "GET", "/api/projects/fail-cache-book/audio/merged/timeline?volume_id=all"
        )
        assert st_ok == 200
        d_ok = json.loads(raw_ok.decode("utf-8"))
        assert d_ok["duration_ms"] == 6000
        assert d_ok["peaks"] == [24, 96, 160, 210]
        assert "decode_error" not in d_ok
        assert decode_calls == 3

        # Subsequent visit hits positive cache
        st_ok2, _, _ = _http(
            server, "GET", "/api/projects/fail-cache-book/audio/merged/timeline?volume_id=all"
        )
        assert st_ok2 == 200
        assert decode_calls == 3
    finally:
        server.shutdown()
        server.server_close()
