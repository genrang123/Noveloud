"""Integrated multilingual acceptance regression (original EN -> Mandarin ZH edit/preview/rerun -> restore/restart EN).

Exercises the real WebServer/WebService/WebStudioController entry points, real production
5-phase pipeline (analyze_book, translate_book, assign_book_voices, synthesize_chapters,
merge_export), real production ChatClient against a local loopback OpenAI-compatible HTTP
server, real local FFmpeg MP3 encoding/merging, existing Kokoro runtime if available
(otherwise deterministic local Kokoro-compatible 24 kHz PCM WAV synthesis), and headless
Chromium/Edge CDP browser verification — all strictly isolated under tmp_path with zero
paid API calls and zero mutation of any user library.
"""

from __future__ import annotations

from collections import Counter
from collections.abc import Callable
from dataclasses import dataclass, field
import hashlib
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import threading
import time
from typing import Any
from urllib.parse import parse_qs, urlsplit
import wave

import pytest

from story_audiobook.json_types import is_dict, is_list
from story_audiobook.pipeline import backend, workflow
from story_audiobook.speech import local_tts
from story_audiobook.speech.audio import TARGET_CHANNELS, TARGET_SAMPLE_RATE, TARGET_SAMPLE_WIDTH
from story_audiobook.speech.local_tts import TtsConfig, Voice, discover_config_voices
from story_audiobook.web import WebServer, WebService, create_server
from story_audiobook.web import studio as studio_mod
from story_audiobook.web.config import JsonMachineSettings, WEB_SETTINGS_FILENAME

from _web_e2e_support import (
    E2E_SCRIPTS_DIR,
    build_epub_bytes,
    require_browser_prereqs,
    resolve_artifact_dir,
    run_node_cdp_script,
    running_web_server,
)


# ---------------------------------------------------------------------------
# Synthetic original English story with two speaking characters (Alice & Bob)
# ---------------------------------------------------------------------------

_STORY_TITLE = "Harbor Compass Acceptance"
_STORY_CHAPTERS: list[tuple[str, str]] = [
    (
        "Chapter 1: Courtyard",
        (
            "The lantern flickered in the stone courtyard at dusk.\n"
            'Alice asked softly, "Did you bring the silver compass?"\n'
            'Bob replied calmly, "It is safe inside my coat pocket."\n'
            "Both travelers stepped onto the quiet harbor road."
        ),
    ),
    (
        "Chapter 2: Ferry Gate",
        (
            "Cold mist rolled across the wooden pier.\n"
            'Bob warned quietly, "The ferry leaves before midnight."\n'
            'Alice answered briskly, "Then we must hurry to the gate."'
        ),
    ),
]

_ZH_TRANSLATIONS: dict[str, str] = {
    "Chapter 1: Courtyard": "第一章：庭院",
    "The lantern flickered in the stone courtyard at dusk.": "黄昏时分，灯笼在石砌庭院里微微摇曳。",
    "Alice asked softly,": "爱丽丝轻声问道：",
    '"Did you bring the silver compass?"': "“你带了银色罗盘吗？”",
    "Bob replied calmly,": "鲍勃平静地回答：",
    '"It is safe inside my coat pocket."': "“它安全地放在我的外套口袋里。”",
    "Both travelers stepped onto the quiet harbor road.": "两位旅人踏上了宁静的港口小路。",
    "Chapter 2: Ferry Gate": "第二章：渡口登船门",
    "Cold mist rolled across the wooden pier.": "冰冷的薄雾漫过了木制码头。",
    "Bob warned quietly,": "鲍勃低声提醒：",
    '"The ferry leaves before midnight."': "“渡轮在午夜前就会开船。”",
    "Alice answered briskly,": "爱丽丝干脆地回答：",
    '"Then we must hurry to the gate."': "“那我们必须赶紧去登船口。”",
}

_ALICE_DIALOGUE_MARKER = "银色罗盘"
_EDITED_ZH_TEXT = "“你真的把银色罗盘随身带来了吗？”"


# ---------------------------------------------------------------------------
# Local fixed OpenAI-compatible HTTP chat provider with granular AI counters
# ---------------------------------------------------------------------------


@dataclass
class _AiCallCounts:
    """Separately tracks source-analysis, translation, voice, and other chat calls."""

    source_analysis: int = 0
    source_analysis_by_kind: Counter[str] = field(default_factory=lambda: Counter[str]())
    translation: int = 0
    translation_by_language: Counter[str] = field(default_factory=lambda: Counter[str]())
    voice: int = 0
    voice_by_language: Counter[str] = field(default_factory=lambda: Counter[str]())
    other: int = 0
    history: list[tuple[str, str]] = field(default_factory=lambda: list[tuple[str, str]]())

    @property
    def total(self) -> int:
        return self.source_analysis + self.translation + self.voice + self.other

    def snapshot(self) -> dict[str, Any]:
        return {
            "source_analysis": self.source_analysis,
            "source_analysis_by_kind": dict(self.source_analysis_by_kind),
            "translation": self.translation,
            "translation_by_language": dict(self.translation_by_language),
            "voice": self.voice,
            "voice_by_language": dict(self.voice_by_language),
            "other": self.other,
            "total": self.total,
        }


def _find_character_wire_code(registry: object, name: str) -> str | None:
    if is_list(registry):
        for row in registry:
            if is_dict(row) and str(row.get("canonical_name", "")).strip().lower() == name.lower():
                cid = str(row.get("id", "")).strip()
                if cid:
                    return cid
    return None


def _translate_line(source_text: str, target_language: str) -> str:
    cleaned = source_text.strip()
    if target_language == "zh":
        return _ZH_TRANSLATIONS.get(cleaned, f"中文译文：{cleaned}")
    if target_language == "vi":
        return f"Bản dịch tiếng Việt: {cleaned}"
    return cleaned


class _LocalFixedChatServer:
    """Deterministic loopback OpenAI `/v1/chat/completions` server for production ChatClient."""

    def __init__(self) -> None:
        self.counts = _AiCallCounts()
        self._lock = threading.Lock()
        owner = self

        class _Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format: str, *args: object) -> None:  # noqa: A002
                return

            def do_POST(self) -> None:  # noqa: N802
                if self.path.rstrip("/") != "/v1/chat/completions":
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                length = int(self.headers.get("Content-Length", "0"))
                raw_body = self.rfile.read(length)
                req_raw: object = json.loads(raw_body.decode("utf-8"))
                req: dict[str, Any] = req_raw if is_dict(req_raw) else {}
                raw_messages: object = req.get("messages")
                messages: list[Any] = raw_messages if is_list(raw_messages) else []
                system_text = ""
                user_text = ""
                for msg in messages:
                    if not is_dict(msg):
                        continue
                    role = str(msg.get("role", ""))
                    content = str(msg.get("content", ""))
                    if role == "system":
                        system_text = content
                    elif role == "user":
                        user_text = content
                parsed_user: object = json.loads(user_text) if user_text.strip().startswith("{") else {}
                payload: dict[str, Any] = parsed_user if is_dict(parsed_user) else {}
                result_obj = owner._handle_request(system_text, payload)
                response_body = json.dumps(
                    {
                        "id": f"chatcmpl-local-{owner.counts.total}",
                        "object": "chat.completion",
                        "choices": [
                            {
                                "index": 0,
                                "message": {
                                    "role": "assistant",
                                    "content": json.dumps(result_obj, ensure_ascii=False),
                                },
                                "finish_reason": "stop",
                            }
                        ],
                        "usage": {"prompt_tokens": 120, "completion_tokens": 60},
                    },
                    ensure_ascii=False,
                ).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json; charset=utf-8")
                self.send_header("Content-Length", str(len(response_body)))
                self.end_headers()
                self.wfile.write(response_body)

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), _Handler)
        self._server.daemon_threads = True
        self._thread = threading.Thread(
            target=self._server.serve_forever,
            kwargs={"poll_interval": 0.02},
            daemon=True,
        )

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}/v1"

    def __enter__(self) -> _LocalFixedChatServer:
        self._thread.start()
        return self

    def __exit__(self, *_: object) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(timeout=3.0)

    def _handle_request(self, system_text: str, payload: dict[str, Any]) -> dict[str, Any]:
        with self._lock:
            # 1) Health/readiness probe
            if "ok" in system_text and not payload:
                self.counts.other += 1
                self.counts.history.append(("probe", ""))
                return {"ok": True}

            # 2) Volume prescan (source analysis)
            if "chapters" in payload and "volume_id" in payload:
                self.counts.source_analysis += 1
                self.counts.source_analysis_by_kind["prescan"] += 1
                self.counts.history.append(("prescan", ""))
                chapters = payload["chapters"]
                first_ch_id = int(chapters[0]["id"]) if chapters else 1
                alice_quote = 'Alice asked softly, "Did you bring the silver compass?"'
                bob_quote = 'Bob replied calmly, "It is safe inside my coat pocket."'
                for ch in chapters:
                    text = str(ch.get("text", ""))
                    if alice_quote in text:
                        first_ch_id = int(ch["id"])
                        break
                return {
                    "new_or_updated_characters": [
                        {
                            "id": "char_alice",
                            "canonical_name": "Alice",
                            "aliases": [],
                            "gender": "female",
                            "traits": "Calm, observant",
                            "evidence": [{"chapter": first_ch_id, "quote": alice_quote}],
                        },
                        {
                            "id": "char_bob",
                            "canonical_name": "Bob",
                            "aliases": [],
                            "gender": "male",
                            "traits": "Steady, cautious",
                            "evidence": [{"chapter": first_ch_id, "quote": bob_quote}],
                        },
                    ],
                    "chapter_povs": [
                        {
                            "chapter": int(ch["id"]),
                            "pov_type": "third_person",
                            "pov_character_id": None,
                        }
                        for ch in chapters
                    ],
                }

            # 3) Script translation (per-edition translation)
            if "segments" in payload and "target_language" in payload:
                assert "sentences" not in payload
                target_lang = str(payload.get("target_language", "")).strip().lower()
                self.counts.translation += 1
                self.counts.translation_by_language[target_lang] += 1
                self.counts.history.append(("script_translation", target_lang))
                translations: list[dict[str, Any]] = []
                for seg in payload["segments"]:
                    joined = str(seg["text"])
                    translations.append(
                        {
                            "id": int(seg["id"]),
                            "text_vi": _translate_line(joined, target_lang),
                        }
                    )
                return {"translations": translations}

            # 4) Chapter script analysis (source analysis, no translation)
            if "sentences" in payload and "registry" in payload:
                self.counts.source_analysis += 1
                self.counts.source_analysis_by_kind["script"] += 1
                self.counts.history.append(("script", ""))
                alice_code = _find_character_wire_code(payload.get("registry"), "Alice") or "f"
                bob_code = _find_character_wire_code(payload.get("registry"), "Bob") or "m"
                has_authoritative_pov = "pov_type" in payload
                segments: list[dict[str, Any]] = []
                for number, sentence in payload["sentences"]:
                    sid = int(number)
                    text = str(sentence).strip()
                    if text in {'"Did you bring the silver compass?"', '"Then we must hurry to the gate."'}:
                        seg: dict[str, Any] = {
                            "first": sid,
                            "last": sid,
                            "type": "dialogue",
                            "speaker_id": alice_code,
                            "addressee_kind": "character",
                            "addressee_id": bob_code,
                        }
                    elif text in {'"It is safe inside my coat pocket."', '"The ferry leaves before midnight."'}:
                        seg = {
                            "first": sid,
                            "last": sid,
                            "type": "dialogue",
                            "speaker_id": bob_code,
                            "addressee_kind": "character",
                            "addressee_id": alice_code,
                        }
                    else:
                        seg = {
                            "first": sid,
                            "last": sid,
                            "type": "narration",
                            "speaker_id": "n",
                        }
                    if not has_authoritative_pov:
                        seg["pov_type"] = "third_person"
                        seg["pov_character_id"] = None
                    segments.append(seg)
                out: dict[str, Any] = {
                    "segments": segments,
                    "temp_entities": [],
                    "facts": [],
                    "aliases": [],
                    "pauses": [],
                }
                if not has_authoritative_pov:
                    out["pov_type"] = "third_person"
                    out["pov_character_id"] = None
                return out

            # 5) Reconcile temporary identities (source analysis)
            if "temp_entities" in payload and "registry" in payload:
                self.counts.source_analysis += 1
                self.counts.source_analysis_by_kind["reconcile"] += 1
                self.counts.history.append(("reconcile", ""))
                return {"mappings": []}

            # 6) Speaker repair (source analysis)
            if "targets" in payload and "registry" in payload:
                self.counts.source_analysis += 1
                self.counts.source_analysis_by_kind["speaker_repair"] += 1
                self.counts.history.append(("speaker_repair", ""))
                alice_code = _find_character_wire_code(payload.get("registry"), "Alice") or "m"
                return {
                    "repairs": [
                        {"span_id": int(t_item["span_id"]), "speaker_id": alice_code}
                        for t_item in payload["targets"]
                    ]
                }

            # 7) Voice assignment
            if "roles" in payload and "voices" in payload:
                lang = str(payload.get("language", "")).strip().lower()
                self.counts.voice += 1
                self.counts.voice_by_language[lang] += 1
                self.counts.history.append(("voice", lang))
                roles_raw: object = payload["roles"]
                voices_raw: object = payload["voices"]
                role_keys: list[str] = (
                    [str(k) for k in roles_raw.keys()]
                    if is_dict(roles_raw)
                    else ([str(k) for k in roles_raw] if is_list(roles_raw) else [])
                )
                voice_ids: list[str] = (
                    sorted(str(k) for k in voices_raw.keys())
                    if is_dict(voices_raw)
                    else ([str(k) for k in voices_raw] if is_list(voices_raw) else [])
                )
                return {
                    "assignments": [
                        {"role": role_key, "voice": voice_ids[idx % len(voice_ids)]}
                        for idx, role_key in enumerate(role_keys)
                    ]
                }

            self.counts.other += 1
            self.counts.history.append(("unknown", ""))
            raise RuntimeError(f"Unexpected local chat payload keys: {sorted(payload.keys())}")


# ---------------------------------------------------------------------------
# Real local FFmpeg + existing Kokoro discovery (or deterministic PCM WAV TTS)
# ---------------------------------------------------------------------------


def _require_real_ffmpeg() -> str:
    ffmpeg_bin = shutil.which("ffmpeg")
    if not ffmpeg_bin:
        pytest.fail("Real local FFmpeg is required on PATH for multilingual acceptance tests.")
    return ffmpeg_bin


def _assert_valid_mp3_with_ffmpeg(mp3_bytes: bytes, *, ffmpeg_bin: str) -> None:
    """Verify bytes are non-empty, real MPEG audio decoded cleanly by local FFmpeg."""
    assert len(mp3_bytes) > 512, f"MP3 payload unexpectedly tiny ({len(mp3_bytes)} bytes)"
    head = mp3_bytes[:3]
    has_mp3_sig = head == b"ID3" or (mp3_bytes[0] == 0xFF and (mp3_bytes[1] & 0xE0) == 0xE0)
    assert has_mp3_sig, f"Payload does not start with valid MP3/ID3 header: {mp3_bytes[:12]!r}"
    proc = subprocess.run(
        [ffmpeg_bin, "-v", "error", "-i", "pipe:0", "-f", "null", "-"],
        input=mp3_bytes,
        capture_output=True,
        timeout=20,
        check=False,
    )
    assert proc.returncode == 0, f"FFmpeg failed to decode MP3: {proc.stderr.decode('utf-8', errors='replace')}"


def _discover_existing_kokoro() -> tuple[Path, Path] | None:
    """Read-only probe for an existing local Kokoro installation supporting en-US and zh."""
    env_py = os.environ.get("STORY_KOKORO_PYTHON", "").strip()
    env_model = os.environ.get("STORY_KOKORO_MODEL", "").strip()
    candidates: list[tuple[Path, Path]] = []
    if env_py and env_model:
        candidates.append((Path(env_py), Path(env_model)))

    repo_root = Path(__file__).resolve().parents[1]
    for model_name in ("Kokoro", "kokoro", "kokoro-onnx", "Kokoro-82M"):
        for py_rel in (
            Path("runtime/kokoro/Scripts/python.exe"),
            Path("runtime/kokoro/bin/python"),
            Path("runtime/venv/Scripts/python.exe"),
        ):
            candidates.append((repo_root / py_rel, repo_root / "runtime" / "models" / model_name))

    for py_path, model_dir in candidates:
        if not py_path.is_file() or not model_dir.is_dir():
            continue
        try:
            cfg = TtsConfig(engine="kokoro", python=py_path, model=model_dir, device="cpu")
            en_voices = discover_config_voices(cfg, "en")
            zh_voices = discover_config_voices(cfg, "zh")
        except (ValueError, OSError):
            continue
        if en_voices and len(en_voices) >= 3 and zh_voices and len(zh_voices) >= 3:
            return py_path, model_dir
    return None


def _write_deterministic_tone_wav(output: Path, *, seed_key: str, duration_s: float = 0.22) -> None:
    """Write a real audible 24 kHz 16-bit mono PCM WAV derived deterministically from seed_key."""
    digest = hashlib.sha256(seed_key.encode("utf-8")).digest()
    base_freq = 220.0 + (int.from_bytes(digest[:2], "big") % 440)
    harmonic_freq = base_freq * 1.5
    total_frames = max(int(TARGET_SAMPLE_RATE * duration_s), 2400)
    pcm = bytearray(total_frames * 2)
    for idx in range(total_frames):
        t_sec = idx / TARGET_SAMPLE_RATE
        env = min(1.0, idx / 300.0, (total_frames - 1 - idx) / 300.0)
        val = int(
            13500.0
            * env
            * (0.7 * math.sin(2.0 * math.pi * base_freq * t_sec) + 0.3 * math.sin(2.0 * math.pi * harmonic_freq * t_sec))
        )
        struct.pack_into("<h", pcm, idx * 2, max(-32767, min(32767, val)))
    output.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(output), "wb") as wf:
        wf.setnchannels(TARGET_CHANNELS)
        wf.setsampwidth(TARGET_SAMPLE_WIDTH)
        wf.setframerate(TARGET_SAMPLE_RATE)
        wf.writeframes(bytes(pcm))


class _SyntheticKokoroTtsSession:
    """Deterministic offline Kokoro TtsSession writing real PCM WAVs for real FFmpeg encoding."""

    def __init__(
        self,
        config: TtsConfig,
        *,
        timeout: float = 300.0,
        pause: Callable[[], bool] | None = None,
    ) -> None:
        del timeout, pause
        self.config = config

    def __enter__(self) -> _SyntheticKokoroTtsSession:
        return self

    def __exit__(self, *_: object) -> None:
        return None

    def close(self) -> None:
        return None

    def voices(self, language: str | None = None) -> list[Voice]:
        discovered = discover_config_voices(self.config, language)
        if discovered is None:
            raise RuntimeError(f"Failed to discover Kokoro voices in {self.config.model}")
        return discovered

    def synthesize(self, text: str, voice: str, language: str, output: Path) -> None:
        seed = f"{language}|{voice}|{text.strip()}"
        duration_s = 0.18 + min(0.25, len(text.strip()) * 0.002)
        _write_deterministic_tone_wav(output, seed_key=seed, duration_s=duration_s)


def _setup_kokoro_tts(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> tuple[Path, Path, str]:
    """Configure real Kokoro if present on machine, else a synthetic Kokoro bundle + WAV session."""
    existing = _discover_existing_kokoro()
    if existing is not None:
        return existing[0], existing[1], "real_kokoro"

    model_dir = tmp_path / "kokoro-model"
    voices_dir = model_dir / "voices"
    voices_dir.mkdir(parents=True, exist_ok=True)
    # Valid Kokoro voice IDs natively parsed by tts_worker.discover_kokoro_voices:
    # a* -> en-US (American English), z* -> zh (Mandarin Chinese).
    for voice_id in ("af_bella", "af_sarah", "am_adam", "zf_xiaobei", "zf_xiaoni", "zm_yunjian"):
        (voices_dir / f"{voice_id}.pt").write_bytes(f"synthetic-kokoro-voice:{voice_id}\n".encode("ascii"))

    monkeypatch.setattr(local_tts, "TtsSession", _SyntheticKokoroTtsSession)
    monkeypatch.setattr(workflow, "TtsSession", _SyntheticKokoroTtsSession)
    monkeypatch.setattr(backend, "TtsSession", _SyntheticKokoroTtsSession)
    monkeypatch.setattr(studio_mod, "TtsSession", _SyntheticKokoroTtsSession)
    return Path(sys.executable), model_dir, "synthetic_kokoro_wav_with_real_ffmpeg"


# ---------------------------------------------------------------------------
# HTTP client & multipart EPUB upload helpers
# ---------------------------------------------------------------------------


def _http(
    server: WebServer,
    method: str,
    path: str,
    *,
    body: bytes | dict[str, Any] | None = None,
    headers: dict[str, str] | None = None,
    auth: bool = False,
    timeout: float = 30.0,
) -> tuple[int, dict[str, str], bytes]:
    req_headers: dict[str, str] = {"Host": f"127.0.0.1:{server.server_port}"}
    if auth:
        req_headers["X-CSRF-Token"] = server.csrf_token
        req_headers["Origin"] = server.url
    if isinstance(body, dict):
        payload: bytes | None = json.dumps(body, ensure_ascii=False).encode("utf-8")
        req_headers["Content-Type"] = "application/json; charset=utf-8"
    else:
        payload = body
    if headers:
        req_headers.update(headers)
    conn = HTTPConnection("127.0.0.1", server.server_port, timeout=timeout)
    try:
        conn.request(method, path, body=payload, headers=req_headers)
        resp = conn.getresponse()
        raw = resp.read()
        return resp.status, {k.lower(): v for k, v in resp.getheaders()}, raw
    finally:
        conn.close()


def _http_json(
    server: WebServer,
    method: str,
    path: str,
    *,
    body: dict[str, Any] | None = None,
    auth: bool = False,
    expected_status: int | tuple[int, ...] = 200,
) -> tuple[int, dict[str, Any]]:
    status, _headers, raw = _http(server, method, path, body=body, auth=auth)
    allowed = (expected_status,) if isinstance(expected_status, int) else expected_status
    decoded_raw: object = json.loads(raw.decode("utf-8")) if raw else {}
    assert status in allowed, f"{method} {path} returned HTTP {status} (expected {allowed}): {decoded_raw}"
    assert is_dict(decoded_raw)
    return status, decoded_raw


def _upload_epub(server: WebServer, *, filename: str, epub_bytes: bytes, title: str) -> dict[str, Any]:
    boundary = "----StoryAcceptanceBoundary7d9f2a"
    parts = [
        f"--{boundary}\r\n".encode("ascii"),
        b'Content-Disposition: form-data; name="title"\r\n\r\n',
        title.encode("utf-8"),
        b"\r\n",
        f"--{boundary}\r\n".encode("ascii"),
        f'Content-Disposition: form-data; name="file"; filename="{filename}"\r\n'.encode("utf-8"),
        b"Content-Type: application/epub+zip\r\n\r\n",
        epub_bytes,
        b"\r\n",
        f"--{boundary}--\r\n".encode("ascii"),
    ]
    payload = b"".join(parts)
    status, _headers, raw = _http(
        server,
        "POST",
        "/api/projects/import",
        body=payload,
        headers={"Content-Type": f"multipart/form-data; boundary={boundary}"},
        auth=True,
    )
    decoded_raw: object = json.loads(raw.decode("utf-8"))
    assert status == 201, f"POST /api/projects/import failed ({status}): {decoded_raw}"
    assert is_dict(decoded_raw)
    return decoded_raw


def _wait_for_job_completion(server: WebServer, project_id: str, *, timeout: float = 45.0) -> dict[str, Any]:
    deadline = time.monotonic() + timeout
    last_job: dict[str, Any] = {}
    while time.monotonic() < deadline:
        _, payload = _http_json(server, "GET", f"/api/projects/{project_id}/job")
        raw_job: object = payload.get("job")
        job: dict[str, Any] = raw_job if is_dict(raw_job) else payload
        last_job = job
        active = bool(job.get("active", False))
        status_val = str(job.get("status") or job.get("state") or "")
        if not active and status_val in {"completed", "done", "idle", "error", "failed", "paused", "cancelled", ""}:
            assert status_val in {"completed", "done", "idle", ""}, (
                f"Pipeline job ended with status={status_val!r} at phase={job.get('phase')!r}: "
                f"{job.get('error') or job.get('message') or job}"
            )
            return job
        time.sleep(0.05)
    raise AssertionError(f"Timed out waiting for job on {project_id}; last state: {last_job}")


def _write_machine_settings(
    library_dir: Path,
    *,
    chat_base_url: str,
    kokoro_python: Path,
    kokoro_model: Path,
) -> JsonMachineSettings:
    library_dir.mkdir(parents=True, exist_ok=True)
    settings_path = library_dir / WEB_SETTINGS_FILENAME
    machine = JsonMachineSettings(settings_path, legacy_reader=lambda: {})
    machine.setValue("quick/base_url", chat_base_url)
    machine.setValue("quick/model", "local-fixed-chat")
    machine.setValue("quick/mode", "prompt")
    machine.setValue("quick/streaming", "0")
    machine.setValue("quick/chapter_concurrency", "2")
    machine.setValue("tts/engine", "kokoro")
    machine.setValue("tts/device", "cpu")
    machine.setValue("tts/python", str(kokoro_python))
    machine.setValue("tts/model", str(kokoro_model))
    machine.setValue("tts/profiles/kokoro/python", str(kokoro_python))
    machine.setValue("tts/profiles/kokoro/model", str(kokoro_model))
    machine.setValue("tts/profiles/kokoro/device", "cpu")
    return machine


def _build_acceptance_server(
    library_dir: Path,
    *,
    machine: JsonMachineSettings,
    kokoro_python: Path,
    kokoro_model: Path,
) -> WebServer:
    def _installed_tts(engine: str) -> dict[str, str]:
        if engine == "kokoro":
            return {
                "python": str(kokoro_python),
                "model": str(kokoro_model),
                "device": "cpu",
                "hf_cache": "",
            }
        return {}

    service = WebService(
        library_dir,
        machine=machine,
        installed_tts_fn=_installed_tts,
        which_fn=shutil.which,
        get_secret_fn=lambda _base: "synthetic-local-token",
        set_secret_fn=lambda _base, _val: None,
    )
    return create_server(library_dir=library_dir, port=0, service=service)


def _grant_consent_and_run_continue(
    server: WebServer,
    project_id: str,
    detail: dict[str, Any],
    *,
    chat_base_url: str,
) -> dict[str, Any]:
    run_no = int(detail["active_run_number"])
    lang = str(detail["target_language"])
    scope_rev = str(detail["scope_revision"])
    vol_id = detail.get("selected_volume_id")
    vol_query = f"?volume_id={vol_id}" if isinstance(vol_id, int) else "?volume_id=all"
    consent_raw: object = detail.get("consent")
    if is_dict(consent_raw) and bool(consent_raw.get("required")):
        _http_json(
            server,
            "POST",
            f"/api/projects/{project_id}/consent",
            body={
                "endpoint": chat_base_url,
                "model": "local-fixed-chat",
                "volume_id": vol_id if isinstance(vol_id, int) else "all",
                "expected_run_number": run_no,
                "expected_language": lang,
                "scope_revision": scope_rev,
            },
            auth=True,
            expected_status=200,
        )
        _, detail = _http_json(server, "GET", f"/api/projects/{project_id}{vol_query}")
        scope_rev = str(detail["scope_revision"])

    status, run_resp = _http_json(
        server,
        "POST",
        f"/api/projects/{project_id}/run",
        body={
            "mode": "continue",
            "volume_id": vol_id if isinstance(vol_id, int) else "all",
            "expected_run_number": run_no,
            "expected_language": lang,
            "scope_revision": scope_rev,
            "expected_endpoint": chat_base_url,
            "expected_model": "local-fixed-chat",
        },
        auth=True,
        expected_status=(200, 202),
    )
    run_job_raw: object = run_resp.get("job")
    if status == 202 or (is_dict(run_job_raw) and bool(run_job_raw.get("active"))):
        _wait_for_job_completion(server, project_id)
    _, refreshed = _http_json(server, "GET", f"/api/projects/{project_id}{vol_query}")
    return refreshed


# ---------------------------------------------------------------------------
# 1. Core End-to-End Acceptance Regression
# ---------------------------------------------------------------------------


def test_multilingual_en_original_to_zh_edit_preview_rerun_restore_and_restart(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Full acceptance journey across EN original -> ZH translation -> manual edit/preview/rerun -> EN restore & restart."""
    ffmpeg_bin = _require_real_ffmpeg()
    kokoro_python, kokoro_model, tts_mode = _setup_kokoro_tts(tmp_path, monkeypatch)
    library_dir = tmp_path / "library"

    with _LocalFixedChatServer() as chat_srv:
        machine_1 = _write_machine_settings(
            library_dir,
            chat_base_url=chat_srv.base_url,
            kokoro_python=kokoro_python,
            kokoro_model=kokoro_model,
        )
        server_1 = _build_acceptance_server(
            library_dir,
            machine=machine_1,
            kokoro_python=kokoro_python,
            kokoro_model=kokoro_model,
        )

        with running_web_server(server_1):
            # Step 1: Import synthetic original EN EPUB (2 speaking characters: Alice & Bob + narrator)
            epub_bytes = build_epub_bytes(_STORY_TITLE, _STORY_CHAPTERS, lang="en")
            imported = _upload_epub(
                server_1,
                filename="harbor_compass.epub",
                epub_bytes=epub_bytes,
                title=_STORY_TITLE,
            )
            project_id = str(imported["id"])
            run_no = int(imported["active_run_number"])

            # Step 2: English metadata selects the original audio edition at import.
            assert imported["target_language"] == "en"
            assert imported["edition"]["audio_languages"] == ["en"]
            assert imported["edition"]["available_languages"] == [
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
            assert imported["source_language"] == "en"
            assert imported["edition"]["mode"] == "original"
            assert imported["edition"]["source_confirmed"] is True
            assert chat_srv.counts.total == 0

            # Step 3: Render the default English edition directly after import.
            en_done = _grant_consent_and_run_continue(
                server_1,
                project_id,
                imported,
                chat_base_url=chat_srv.base_url,
            )
            assert en_done["target_language"] == "en"
            assert en_done["merged_audio"]["available"] is True
            assert len(en_done["chapters"]) == 2
            assert all(bool(ch["audio_url"]) for ch in en_done["chapters"])

            # Verify AI call breakdown after original English: source analysis ran, ZERO translation calls!
            assert chat_srv.counts.source_analysis >= 3, (
                f"Expected prescan + 2 chapter script calls, got {chat_srv.counts.snapshot()}"
            )
            assert chat_srv.counts.source_analysis_by_kind["prescan"] == 1
            assert chat_srv.counts.source_analysis_by_kind["script"] == 2
            assert chat_srv.counts.translation == 0, (
                f"Original EN must never invoke translation LLM: {chat_srv.counts.snapshot()}"
            )
            assert chat_srv.counts.voice >= 1
            assert chat_srv.counts.other == 0

            # Verify narrator + both speaking characters (Alice & Bob) are cast with distinct EN voices
            _, en_voices_panel = _http_json(server_1, "GET", f"/api/projects/{project_id}/voices?language=en")
            assert "purpose" not in en_voices_panel
            en_roles = en_voices_panel["roles"]
            speaker_labels = {str(r["label"]) for r in en_roles}
            assert "Alice" in speaker_labels and "Bob" in speaker_labels, f"Missing speakers: {en_roles}"
            en_assigned_voices = [str(r["voice_id"]) for r in en_roles]
            assert all(en_assigned_voices) and len(set(en_assigned_voices)) == len(en_assigned_voices)

            # Save exact English URLs and exact MP3 bytes
            ch1_id = int(en_done["chapters"][0]["id"])
            saved_ch1_en_url = str(en_done["chapters"][0]["audio_url"])
            saved_merged_en_url = str(en_done["merged_audio"]["stream_url"])
            assert "language=en" in saved_ch1_en_url
            assert "language=en" in saved_merged_en_url

            st_ch1, hdr_ch1, saved_ch1_en_bytes = _http(server_1, "GET", saved_ch1_en_url)
            assert st_ch1 == 200 and "audio/mpeg" in hdr_ch1.get("content-type", "")
            _assert_valid_mp3_with_ffmpeg(saved_ch1_en_bytes, ffmpeg_bin=ffmpeg_bin)

            st_merged, hdr_merged, saved_merged_en_bytes = _http(server_1, "GET", saved_merged_en_url)
            assert st_merged == 200 and "audio/mpeg" in hdr_merged.get("content-type", "")
            _assert_valid_mp3_with_ffmpeg(saved_merged_en_bytes, ffmpeg_bin=ffmpeg_bin)

            saved_ch1_en_sha = hashlib.sha256(saved_ch1_en_bytes).hexdigest()
            saved_merged_en_sha = hashlib.sha256(saved_merged_en_bytes).hexdigest()

            counts_after_en = chat_srv.counts.snapshot()

            # Step 4: Switch to Mandarin (zh) edition & materialize via local fixed chat provider
            _, zh_detail = _http_json(
                server_1,
                "PATCH",
                f"/api/projects/{project_id}/edition",
                body={
                    "language": "zh",
                    "expected_run_number": run_no,
                    "expected_language": "en",
                },
                auth=True,
            )
            assert zh_detail["target_language"] == "zh"
            assert zh_detail["edition"]["mode"] == "translation"
            assert chat_srv.counts.snapshot() == counts_after_en

            zh_done = _grant_consent_and_run_continue(
                server_1,
                project_id,
                zh_detail,
                chat_base_url=chat_srv.base_url,
            )
            assert zh_done["target_language"] == "zh"
            assert zh_done["merged_audio"]["available"] is True
            assert "language=zh" in str(zh_done["merged_audio"]["stream_url"])

            # Source analysis must be reused (0 new source_analysis calls); ZH translation must run!
            assert chat_srv.counts.source_analysis == counts_after_en["source_analysis"], (
                f"Mandarin must reuse EN source analysis without extra analysis calls: "
                f"before={counts_after_en}, after={chat_srv.counts.snapshot()}"
            )
            assert chat_srv.counts.translation == 2
            assert chat_srv.counts.translation_by_language == {"zh": 2}
            assert chat_srv.counts.voice_by_language.get("zh", 0) >= 1
            assert chat_srv.counts.other == 0

            # Verify Mandarin MP3 is real FFmpeg audio distinct from English MP3
            zh_merged_url_v1 = str(zh_done["merged_audio"]["stream_url"])
            st_zh1, _hdr_zh1, pre_edit_zh_merged_bytes = _http(server_1, "GET", zh_merged_url_v1)
            assert st_zh1 == 200
            _assert_valid_mp3_with_ffmpeg(pre_edit_zh_merged_bytes, ffmpeg_bin=ffmpeg_bin)
            assert pre_edit_zh_merged_bytes != saved_merged_en_bytes

            # While on Mandarin, the saved old English links must still serve exact English bytes!
            st_en_while_zh, _, en_bytes_while_zh = _http(server_1, "GET", saved_merged_en_url)
            assert st_en_while_zh == 200
            assert en_bytes_while_zh == saved_merged_en_bytes

            # Step 5: Manually edit a Mandarin dialogue sentence & verify retained previous export
            _, zh_reader = _http_json(server_1, "GET", f"/api/projects/{project_id}/chapters/{ch1_id}/reader?language=zh")
            assert "purpose" not in zh_reader
            assert zh_reader["editable"] is True
            alice_card = next(
                card for card in zh_reader["cards"] if card.get("speaker_label") == "Alice"
            )
            span_id = int(alice_card["span_id"])
            edit_rev = str(alice_card["edit_revision"])
            assert _ALICE_DIALOGUE_MARKER in str(alice_card["text"])

            # Stale expected_revision must be rejected cleanly with HTTP 409
            _http_json(
                server_1,
                "PATCH",
                f"/api/projects/{project_id}/chapters/{ch1_id}/sentences/{span_id}",
                body={
                    "language": "zh",
                    "text": _EDITED_ZH_TEXT,
                    "action": "save",
                    "expected_revision": "stale-rev-mismatch",
                    "expected_run_number": run_no,
                },
                auth=True,
                expected_status=409,
            )

            # Save the manual Mandarin edit
            _, edit_resp = _http_json(
                server_1,
                "PATCH",
                f"/api/projects/{project_id}/chapters/{ch1_id}/sentences/{span_id}",
                body={
                    "language": "zh",
                    "text": _EDITED_ZH_TEXT,
                    "action": "save",
                    "expected_revision": edit_rev,
                    "expected_run_number": run_no,
                },
                auth=True,
            )
            assert edit_resp["edited"] is True
            assert edit_resp["text"] == _EDITED_ZH_TEXT
            assert edit_resp["sentence"]["text"] == _EDITED_ZH_TEXT
            new_edit_rev = str(edit_resp["edit_revision"])
            assert new_edit_rev != edit_rev

            # Previous Mandarin merged export must be retained and serve exact pre-edit bytes
            _, zh_after_edit_detail = _http_json(server_1, "GET", f"/api/projects/{project_id}")
            prev_export_raw: object = zh_after_edit_detail["merged_audio"].get("previous_export")
            assert is_dict(prev_export_raw) and prev_export_raw.get("available") is True
            prev_url = str(prev_export_raw["stream_url"])
            st_prev, _, prev_bytes = _http(server_1, "GET", prev_url)
            assert st_prev == 200
            assert prev_bytes == pre_edit_zh_merged_bytes

            # Step 6: Preview edited Mandarin sentence via POST .../sentences/{span}/preview
            _, preview_resp = _http_json(
                server_1,
                "POST",
                f"/api/projects/{project_id}/chapters/{ch1_id}/sentences/{span_id}/preview",
                body={
                    "language": "zh",
                    "text": _EDITED_ZH_TEXT,
                    "expected_revision": new_edit_rev,
                    "expected_run_number": run_no,
                },
                auth=True,
            )
            assert preview_resp["language"] == "zh"
            assert preview_resp["text"] == _EDITED_ZH_TEXT
            preview_url = str(preview_resp["audio_url"])
            st_pv, hdr_pv, preview_bytes = _http(server_1, "GET", preview_url)
            assert st_pv == 200
            assert len(preview_bytes) > 100
            assert preview_bytes[:4] == b"RIFF" or "audio/" in hdr_pv.get("content-type", "")

            # Step 7: Rerun Mandarin -> must preserve manual edit, rebuild MP3, zero extra AI calls!
            counts_before_zh_rerun = chat_srv.counts.snapshot()
            zh_rebuilt = _grant_consent_and_run_continue(
                server_1,
                project_id,
                zh_after_edit_detail,
                chat_base_url=chat_srv.base_url,
            )
            assert zh_rebuilt["merged_audio"]["available"] is True
            assert chat_srv.counts.snapshot() == counts_before_zh_rerun, (
                f"Rerunning ZH after manual sentence edit should not re-run source analysis or translation: "
                f"before={counts_before_zh_rerun}, after={chat_srv.counts.snapshot()}"
            )

            _, zh_reader_after_rerun = _http_json(
                server_1,
                "GET",
                f"/api/projects/{project_id}/chapters/{ch1_id}/reader?language=zh",
            )
            edited_card_after = next(c for c in zh_reader_after_rerun["cards"] if int(c["span_id"]) == span_id)
            assert edited_card_after["text"] == _EDITED_ZH_TEXT
            assert edited_card_after["edited"] is True

            zh_merged_url_v2 = str(zh_rebuilt["merged_audio"]["stream_url"])
            assert zh_merged_url_v2 != zh_merged_url_v1
            st_zh2, _, post_edit_zh_merged_bytes = _http(server_1, "GET", zh_merged_url_v2)
            assert st_zh2 == 200
            _assert_valid_mp3_with_ffmpeg(post_edit_zh_merged_bytes, ffmpeg_bin=ffmpeg_bin)
            assert post_edit_zh_merged_bytes != pre_edit_zh_merged_bytes
            assert post_edit_zh_merged_bytes != saved_merged_en_bytes

            # Step 8: Switch back to English via PATCH /api/projects/{id}/edition
            counts_before_en_restore = chat_srv.counts.snapshot()
            _, en_restored = _http_json(
                server_1,
                "PATCH",
                f"/api/projects/{project_id}/edition",
                body={
                    "language": "en",
                    "expected_run_number": run_no,
                    "expected_language": "zh",
                },
                auth=True,
            )
            assert en_restored["target_language"] == "en"
            assert en_restored["merged_audio"]["available"] is True
            assert en_restored["merged_audio"]["stream_url"] == saved_merged_en_url
            assert en_restored["chapters"][0]["audio_url"] == saved_ch1_en_url

            st_en_after_switch, _, en_ch1_after_switch = _http(server_1, "GET", saved_ch1_en_url)
            assert st_en_after_switch == 200 and en_ch1_after_switch == saved_ch1_en_bytes
            st_en_m_after_switch, _, en_merged_after_switch = _http(server_1, "GET", saved_merged_en_url)
            assert st_en_m_after_switch == 200 and en_merged_after_switch == saved_merged_en_bytes

        # Step 9: Full server restart on the same temp library directory
        machine_2 = JsonMachineSettings(library_dir / WEB_SETTINGS_FILENAME, legacy_reader=lambda: {})
        server_2 = _build_acceptance_server(
            library_dir,
            machine=machine_2,
            kokoro_python=kokoro_python,
            kokoro_model=kokoro_model,
        )
        with running_web_server(server_2):
            _, after_restart_detail = _http_json(server_2, "GET", f"/api/projects/{project_id}")
            assert after_restart_detail["target_language"] == "en"
            assert sorted(after_restart_detail["edition"]["audio_languages"]) == ["en", "zh"]
            assert after_restart_detail["merged_audio"]["stream_url"] == saved_merged_en_url
            assert after_restart_detail["chapters"][0]["audio_url"] == saved_ch1_en_url

            # Reopen old saved English URLs after restart (full GET + HTTP Range 206)
            st_r1, _, restarted_ch1_en_bytes = _http(server_2, "GET", saved_ch1_en_url)
            assert st_r1 == 200
            assert restarted_ch1_en_bytes == saved_ch1_en_bytes
            assert hashlib.sha256(restarted_ch1_en_bytes).hexdigest() == saved_ch1_en_sha

            st_r2, _, restarted_merged_en_bytes = _http(server_2, "GET", saved_merged_en_url)
            assert st_r2 == 200
            assert restarted_merged_en_bytes == saved_merged_en_bytes
            assert hashlib.sha256(restarted_merged_en_bytes).hexdigest() == saved_merged_en_sha

            st_range, hdr_range, range_chunk = _http(
                server_2,
                "GET",
                saved_merged_en_url,
                headers={"Range": "bytes=0-1023"},
            )
            assert st_range == 206
            assert range_chunk == saved_merged_en_bytes[:1024]
            assert hdr_range.get("content-range", "").startswith("bytes 0-1023/")

            # Mandarin manual edit also survives restart intact
            _, zh_reader_restarted = _http_json(
                server_2,
                "GET",
                f"/api/projects/{project_id}/chapters/{ch1_id}/reader?language=zh",
            )
            restarted_card = next(c for c in zh_reader_restarted["cards"] if int(c["span_id"]) == span_id)
            assert restarted_card["text"] == _EDITED_ZH_TEXT
            assert restarted_card["edited"] is True

            # Running continue on restored English must be a no-op with ZERO extra AI calls
            _grant_consent_and_run_continue(
                server_2,
                project_id,
                after_restart_detail,
                chat_base_url=chat_srv.base_url,
            )
            assert chat_srv.counts.snapshot() == counts_before_en_restore, (
                f"Expected zero extra AI calls for English after switch/restore/restart ({tts_mode}): "
                f"before={counts_before_en_restore}, after={chat_srv.counts.snapshot()}"
            )


# ---------------------------------------------------------------------------
# 2. Focused Concurrency, Edition-Guard & Original-Immutability Regression
# ---------------------------------------------------------------------------


def test_multilingual_edition_guards_and_original_immutability(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Verify PATCH /edition concurrency guards, invalid target rejection, and original-text immutability."""
    _require_real_ffmpeg()
    kokoro_python, kokoro_model, _ = _setup_kokoro_tts(tmp_path, monkeypatch)
    library_dir = tmp_path / "library-guards"

    with _LocalFixedChatServer() as chat_srv:
        machine = _write_machine_settings(
            library_dir,
            chat_base_url=chat_srv.base_url,
            kokoro_python=kokoro_python,
            kokoro_model=kokoro_model,
        )
        server = _build_acceptance_server(
            library_dir,
            machine=machine,
            kokoro_python=kokoro_python,
            kokoro_model=kokoro_model,
        )

        with running_web_server(server):
            epub_bytes = build_epub_bytes(_STORY_TITLE, _STORY_CHAPTERS[:1], lang="en")
            imported = _upload_epub(
                server,
                filename="guards.epub",
                epub_bytes=epub_bytes,
                title="Edition Guards Check",
            )
            project_id = str(imported["id"])
            run_no = int(imported["active_run_number"])
            initial_lang = str(imported["target_language"])

            # Unsupported candidate target language rejected (400)
            _http_json(
                server,
                "PATCH",
                f"/api/projects/{project_id}/edition",
                body={
                    "language": "sv",
                    "expected_run_number": run_no,
                    "expected_language": initial_lang,
                },
                auth=True,
                expected_status=400,
            )

            # Stale expected_language rejected (409)
            wrong_lang = "zh" if initial_lang != "zh" else "vi"
            _http_json(
                server,
                "PATCH",
                f"/api/projects/{project_id}/edition",
                body={
                    "language": "en",
                    "expected_run_number": run_no,
                    "expected_language": wrong_lang,
                },
                auth=True,
                expected_status=409,
            )

            # Stale expected_run_number rejected (409)
            _http_json(
                server,
                "PATCH",
                f"/api/projects/{project_id}/edition",
                body={
                    "language": "en",
                    "expected_run_number": run_no + 99,
                    "expected_language": initial_lang,
                },
                auth=True,
                expected_status=409,
            )

            # Switch to original English and materialize chapter 1
            _, en_detail = _http_json(
                server,
                "PATCH",
                f"/api/projects/{project_id}/edition",
                body={
                    "language": "en",
                    "source_language": "en",
                    "volume_id": 1,
                    "expected_run_number": run_no,
                    "expected_language": initial_lang,
                },
                auth=True,
            )
            en_done = _grant_consent_and_run_continue(
                server,
                project_id,
                en_detail,
                chat_base_url=chat_srv.base_url,
            )
            ch1_id = int(en_done["chapters"][0]["id"])
            en_merged_url = str(en_done["merged_audio"]["stream_url"])
            st_ok, _, en_bytes_before = _http(server, "GET", en_merged_url)
            assert st_ok == 200

            _, en_reader = _http_json(server, "GET", f"/api/projects/{project_id}/chapters/{ch1_id}/reader?language=en")
            assert "purpose" not in en_reader
            assert en_reader["editable"] is False
            card0 = en_reader["cards"][0]
            span_id = int(card0["span_id"])
            edit_rev = str(card0["edit_revision"])
            orig_text = str(card0["text"])

            # Attempting to edit original English text must be rejected without mutating text or audio
            _http_json(
                server,
                "PATCH",
                f"/api/projects/{project_id}/chapters/{ch1_id}/sentences/{span_id}",
                body={
                    "language": "en",
                    "text": "Tampered original English sentence.",
                    "action": "save",
                    "expected_revision": edit_rev,
                    "expected_run_number": run_no,
                },
                auth=True,
                expected_status=(400, 409),
            )
            _http_json(
                server,
                "PATCH",
                f"/api/projects/{project_id}/chapters/{ch1_id}/sentences/{span_id}",
                body={
                    "language": "original",
                    "text": "Tampered original sentinel.",
                    "action": "save",
                    "expected_revision": edit_rev,
                    "expected_run_number": run_no,
                },
                auth=True,
                expected_status=(400, 409),
            )

            _, en_reader_after = _http_json(
                server,
                "GET",
                f"/api/projects/{project_id}/chapters/{ch1_id}/reader?language=en",
            )
            assert en_reader_after["cards"][0]["text"] == orig_text

            # Tampered rev pin on English merged audio must fail closed (409), while real pin still serves exact bytes
            parsed_url = urlsplit(en_merged_url)
            params = parse_qs(parsed_url.query)
            assert params.get("language") == ["en"]
            bad_pin_url = f"{parsed_url.path}?volume_id=all&language=en&run={run_no}&rev=deadbeef0000"
            st_bad, _, _ = _http(server, "GET", bad_pin_url)
            assert st_bad in {404, 409}

            st_good, _, en_bytes_after = _http(server, "GET", en_merged_url)
            assert st_good == 200 and en_bytes_after == en_bytes_before


# ---------------------------------------------------------------------------
# 3. Real Browser E2E Verification (Headless Chrome/Edge via CDP)
# ---------------------------------------------------------------------------


def test_multilingual_acceptance_browser_e2e(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Real Chromium/Edge browser acceptance over materialized EN + ZH editions with real FFmpeg MP3s."""
    node_bin, chrome_bin = require_browser_prereqs()
    ffmpeg_bin = _require_real_ffmpeg()
    kokoro_python, kokoro_model, _ = _setup_kokoro_tts(tmp_path, monkeypatch)
    library_dir = tmp_path / "library-browser"
    artifact_dir = resolve_artifact_dir(tmp_path)

    with _LocalFixedChatServer() as chat_srv:
        machine = _write_machine_settings(
            library_dir,
            chat_base_url=chat_srv.base_url,
            kokoro_python=kokoro_python,
            kokoro_model=kokoro_model,
        )
        server = _build_acceptance_server(
            library_dir,
            machine=machine,
            kokoro_python=kokoro_python,
            kokoro_model=kokoro_model,
        )

        with running_web_server(server):
            epub_bytes = build_epub_bytes(_STORY_TITLE, _STORY_CHAPTERS[:1], lang="en")
            imported = _upload_epub(
                server,
                filename="browser_harbor.epub",
                epub_bytes=epub_bytes,
                title=_STORY_TITLE,
            )
            project_id = str(imported["id"])
            run_no = int(imported["active_run_number"])
            initial_lang = str(imported["target_language"])

            # Materialize EN original edition
            _, en_detail = _http_json(
                server,
                "PATCH",
                f"/api/projects/{project_id}/edition",
                body={
                    "language": "en",
                    "source_language": "en",
                    "volume_id": 1,
                    "expected_run_number": run_no,
                    "expected_language": initial_lang,
                },
                auth=True,
            )
            en_done = _grant_consent_and_run_continue(
                server,
                project_id,
                en_detail,
                chat_base_url=chat_srv.base_url,
            )
            en_merged_url = str(en_done["merged_audio"]["stream_url"])
            st_en, _, en_mp3_bytes = _http(server, "GET", en_merged_url)
            assert st_en == 200
            _assert_valid_mp3_with_ffmpeg(en_mp3_bytes, ffmpeg_bin=ffmpeg_bin)
            expected_en_sha = hashlib.sha256(en_mp3_bytes).hexdigest()

            # Materialize Mandarin ZH edition
            _, zh_detail = _http_json(
                server,
                "PATCH",
                f"/api/projects/{project_id}/edition",
                body={
                    "language": "zh",
                    "expected_run_number": run_no,
                    "expected_language": "en",
                },
                auth=True,
            )
            zh_done = _grant_consent_and_run_continue(
                server,
                project_id,
                zh_detail,
                chat_base_url=chat_srv.base_url,
            )
            assert zh_done["merged_audio"]["available"] is True

            # Switch back to EN so browser opens directly on the materialized EN edition
            _http_json(
                server,
                "PATCH",
                f"/api/projects/{project_id}/edition",
                body={
                    "language": "en",
                    "expected_run_number": run_no,
                    "expected_language": "zh",
                },
                auth=True,
            )
            counts_before_browser = chat_srv.counts.snapshot()

            ch1_id = int(en_done["chapters"][0]["id"])
            _, zh_reader = _http_json(server, "GET", f"/api/projects/{project_id}/chapters/{ch1_id}/reader?language=zh")
            alice_card = next(c for c in zh_reader["cards"] if c.get("speaker_label") == "Alice")

            cfg = {
                "url": server.url,
                "chromeBin": chrome_bin,
                "artifactDir": artifact_dir,
                "projectId": project_id,
                "chapterId": ch1_id,
                "editSpanId": int(alice_card["span_id"]),
                "editedZhText": _EDITED_ZH_TEXT,
                "expectedEnMergedUrl": en_merged_url,
                "expectedEnSha256": expected_en_sha,
            }
            proc = run_node_cdp_script(
                node_bin,
                E2E_SCRIPTS_DIR / "multilingual_acceptance.mjs",
                [json.dumps(cfg, ensure_ascii=False)],
                timeout=90,
            )
            assert proc.returncode == 0, (
                f"Browser acceptance script failed (code {proc.returncode}).\n"
                f"STDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
            )
            # Browser switching EN -> ZH -> edit -> preview -> save -> play previous -> switch back EN -> reload
            # must incur ZERO extra AI calls!
            assert chat_srv.counts.snapshot() == counts_before_browser
