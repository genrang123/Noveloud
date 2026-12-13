"""Focused end-to-end tests for selective 5-phase rerun (real workers, safety, and UI)."""

from __future__ import annotations

from collections.abc import Callable
from http.client import HTTPConnection
import json
import math
from pathlib import Path
import struct
import sys
import threading
import time
from typing import Any
import wave

import pytest

from story_audiobook.chat.chat_client import ChatConfig, ChatError
from story_audiobook.json_types import is_dict
from story_audiobook.pipeline import backend, workflow
from story_audiobook.pipeline.workflow import PHASE_IDS, TARGET
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.store import Project
from story_audiobook.speech.audio import (
    AudioCue,
    EncodedAudio,
    TARGET_CHANNELS,
    TARGET_SAMPLE_RATE,
    TARGET_SAMPLE_WIDTH,
)
from story_audiobook.speech.local_tts import Voice
from story_audiobook.web import WebServer, WebService, create_server

from _studio_browser_harness import run_studio_browser_unit


class _FakeMachine:
    def __init__(self, values: dict[str, object] | None = None) -> None:
        self._values: dict[str, object] = dict(values or {})

    def value(self, key: str, defaultValue: Any = None) -> Any:
        return self._values.get(key, defaultValue)

    def contains(self, key: str) -> bool:
        return key in self._values

    def setValue(self, key: str, value: object) -> None:
        self._values[key] = value


def _ready_machine(
    tmp_path: Path,
    *,
    endpoint: str = "http://127.0.0.1:18080/v1",
    model: str = "rerun-model",
) -> _FakeMachine:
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
    thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02}, daemon=True)
    thread.start()
    return thread


def _http(
    server: WebServer,
    method: str,
    path: str,
    *,
    body: dict[str, Any] | None = None,
    auth: bool = False,
) -> tuple[int, dict[str, Any]]:
    headers: dict[str, str] = {}
    if auth:
        headers["X-CSRF-Token"] = server.csrf_token
        headers["Origin"] = server.url
    payload: bytes | None = None
    if body is not None:
        payload = json.dumps(body).encode("utf-8")
        headers["Content-Type"] = "application/json"
    host, port = server.server_address[0], int(server.server_address[1])
    conn = HTTPConnection(str(host), port, timeout=10)
    try:
        conn.request(method, path, body=payload, headers=headers)
        resp = conn.getresponse()
        raw = resp.read()
        parsed: dict[str, Any] = json.loads(raw.decode("utf-8")) if raw else {}
        return resp.status, parsed
    finally:
        conn.close()


def _wait_for(predicate: Callable[[], bool], timeout: float = 10.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.02)
    raise AssertionError("Timed out waiting for background job state")


def _write_tone_wav(path: Path, freq_hz: float, *, duration_s: float = 0.08) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    total = int(TARGET_SAMPLE_RATE * duration_s)
    samples = bytearray()
    for i in range(total):
        val = int(12000 * math.sin(2.0 * math.pi * freq_hz * i / TARGET_SAMPLE_RATE))
        samples.extend(struct.pack("<h", val))
    with wave.open(str(path), "wb") as wav:
        wav.setnchannels(TARGET_CHANNELS)
        wav.setsampwidth(TARGET_SAMPLE_WIDTH)
        wav.setframerate(TARGET_SAMPLE_RATE)
        wav.writeframes(bytes(samples))


class _DynamicChat:
    """Configurable ChatClient double supporting versioned outputs and injected failures."""

    def __init__(self, config: ChatConfig, state: dict[str, Any]) -> None:
        self.config = config
        self.state = state

    def complete(
        self,
        instruction: str,
        payload: dict[str, Any],
        schema: dict[str, Any],
        *,
        kind: str,
    ) -> dict[str, Any]:
        del instruction, schema
        self.state["calls"].append((kind, payload))
        fail_kind = self.state.get("fail_kind")
        if fail_kind == kind:
            if self.state.get("fail_uncertain"):
                raise ChatError("Simulated uncertain timeout", uncertain=True)
            raise ChatError("Simulated server 500", uncertain=False)

        if kind == "prescan":
            chars = [
                {
                    "id": "char_alice",
                    "canonical_name": "Alice",
                    "aliases": [],
                    "gender": "female",
                    "traits": "calm",
                    "evidence": [
                        {
                            "chapter": payload["chapters"][0]["id"],
                            "quote": "Alice",
                        }
                    ],
                }
            ]
            # Only include Alice if she literally appears in chapter 0
            if "Alice" not in payload["chapters"][0]["text"]:
                chars = []
            return {
                "new_or_updated_characters": chars,
                "chapter_povs": [
                    {"chapter": c["id"], "pov_type": "third_person", "pov_character_id": None}
                    for c in payload["chapters"]
                ],
            }

        if kind == "reconcile":
            return {"mappings": []}

        if kind == "voice":
            voice_ids = list(payload["voices"].keys())
            pick_offset = int(self.state.get("voice_offset", 0))
            return {
                "assignments": [
                    {
                        "role": role,
                        "voice": voice_ids[(idx + pick_offset) % len(voice_ids)],
                    }
                    for idx, role in enumerate(payload["roles"])
                ]
            }

        if kind == "script_translation":
            tag = str(self.state.get("translation_tag", "V1"))
            return {
                "translations": [
                    {
                        "id": row["id"],
                        "text_vi": f"{tag}: "
                        + "".join(
                            s["text"] for s in payload["sentences"] if row["first"] <= s["id"] <= row["last"]
                        ).strip(),
                    }
                    for row in payload["segments"]
                ]
            }

        assert kind == "script"
        # Look up wire code for Alice if present
        alice_code: str | None = None
        reg: object = payload.get("registry")
        if is_dict(reg):
            for raw_code, raw_info in reg.items():
                if is_dict(raw_info) and (
                    raw_info.get("canonical_name") == "Alice" or raw_info.get("name") == "Alice"
                ):
                    alice_code = raw_code
                    break
        dialogue_speaker: str = (
            "f"
            if self.state.get("analyze_switch_speaker")
            else (alice_code or "m")
        )
        dialogue_emotion = str(self.state.get("analyze_emotion", "neutral"))
        segments: list[dict[str, Any]] = []
        for sent in payload["sentences"]:
            is_dialogue = '"' in sent["text"]
            seg: dict[str, Any] = {
                "first": sent["id"],
                "last": sent["id"],
                "type": "dialogue" if is_dialogue else "narration",
                "speaker_id": dialogue_speaker if is_dialogue else "n",
                "emotion": dialogue_emotion if is_dialogue else "neutral",
            }
            if "pov_type" not in payload:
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
        if "pov_type" not in payload:
            out["pov_type"] = "third_person"
            out["pov_character_id"] = None
        return out


def _install_fake_tts_and_ffmpeg(
    monkeypatch: pytest.MonkeyPatch,
    state: dict[str, Any],
) -> None:
    voices = [
        Voice("v_one", "Voice One", "vi", "Warm narrator"),
        Voice("v_two", "Voice Two", "vi", "Bright female"),
        Voice("v_three", "Voice Three", "vi", "Deep secondary"),
    ]

    class _FakeTtsSession:
        def __init__(self, config: Any) -> None:
            self.config = config

        def __enter__(self) -> _FakeTtsSession:
            return self

        def __exit__(self, *args: object) -> None:
            return None

        def voices(self, language: str) -> list[Voice]:
            del language
            return list(voices)

        def synthesize(self, text: str, voice: str, language: str, output: Path) -> None:
            state["tts_calls"].append((text, voice, language))
            if state.get("fail_tts"):
                raise RuntimeError("Simulated TTS synthesis failure")
            gen = int(state.get("tts_gen", 1))
            _write_tone_wav(output, 220.0 + gen * 40.0)

        def synthesize_batch(self, items: list[tuple[str, str, str, Path]]) -> None:
            for text, voice, language, out in items:
                self.synthesize(text, voice, language, out)

    def _fake_encode_chapter(
        clips: list[Path],
        output: Path,
        *,
        pauses_ms: list[int] | None = None,
        clip_span_ids: list[int] | None = None,
        before_replace: Callable[[], None] | None = None,
        **kwargs: Any,
    ) -> EncodedAudio:
        del pauses_ms, kwargs
        state["encode_calls"].append(output.name)
        if state.get("fail_encode"):
            raise RuntimeError("Simulated FFmpeg encode failure")
        gen = int(state.get("tts_gen", 1))
        payload = f"MP3-GEN{gen}:{output.name}:clips={len(clips)}".encode("utf-8")
        if before_replace is not None:
            before_replace()
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_bytes(payload)
        cues = tuple(
            AudioCue(ordinal=idx, span_id=sid, start_frame=idx * 1000, end_frame=(idx + 1) * 1000)
            for idx, sid in enumerate(clip_span_ids or [1])
        )
        return EncodedAudio(
            sample_rate=TARGET_SAMPLE_RATE,
            frame_count=max(1000, len(cues) * 1000),
            peaks=bytes([42 + gen] * 8),
            cues=cues,
        )

    def _fake_merge_chapters(paths: list[Path], output: Path, **kwargs: Any) -> None:
        del kwargs
        state["merge_calls"].append(([p.name for p in paths], output.name))
        if state.get("fail_merge"):
            raise RuntimeError("Simulated FFmpeg merge failure")
        gen = int(state.get("merge_gen", 1))
        joined = b"|".join(p.read_bytes() for p in paths)
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_bytes(f"MERGED-G{gen}:".encode("utf-8") + joined)

    monkeypatch.setattr(workflow, "TtsSession", _FakeTtsSession)
    monkeypatch.setattr(backend, "TtsSession", _FakeTtsSession)
    monkeypatch.setattr(backend, "encode_chapter", _fake_encode_chapter)
    monkeypatch.setattr(workflow, "merge_chapters", _fake_merge_chapters)
    monkeypatch.setattr(backend, "merge_chapters", _fake_merge_chapters)


def _create_two_volume_project(lib_dir: Path, name: str = "rerun-book") -> Path:
    root = lib_dir / name
    with Project(root, create=True) as proj:
        proj.set_setting("project_title", "Rerun Book")
        proj.set_setting("base_url", "http://127.0.0.1:18080/v1")
        proj.set_setting("model", "rerun-model")
        proj.set_setting("mode", "prompt")
        proj.set_setting("target_language", TARGET)
        proj.set_setting("source_language", "en")
        proj.set_setting("chapter_concurrency", "1")
        proj.allow_endpoint("http://127.0.0.1:18080/v1")
        src1 = root / "v1.epub"
        src1.write_bytes(b"v1")
        proj.append_volume(
            src1,
            [
                DraftChapter(
                    "Vol 1 Ch 1",
                    'Alice stepped into the hall. "Hello there," Alice said.',
                ),
            ],
        )
        src2 = root / "v2.epub"
        src2.write_bytes(b"v2")
        proj.append_volume(
            src2,
            [
                DraftChapter(
                    "Vol 2 Ch 1",
                    "The rain kept falling outside the library.",
                ),
            ],
        )
    return root


def _build_service_and_server(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    *,
    project_name: str = "rerun-book",
) -> tuple[WebService, WebServer, threading.Thread, dict[str, Any], Path]:
    lib_dir = tmp_path / "library"
    lib_dir.mkdir(exist_ok=True)
    root = _create_two_volume_project(lib_dir, project_name)
    state: dict[str, Any] = {
        "calls": [],
        "tts_calls": [],
        "encode_calls": [],
        "merge_calls": [],
        "translation_tag": "V1",
        "tts_gen": 1,
        "merge_gen": 1,
        "voice_offset": 0,
    }
    _install_fake_tts_and_ffmpeg(monkeypatch, state)
    machine = _ready_machine(tmp_path)
    svc = WebService(
        lib_dir,
        machine=machine,
        which_fn=lambda _: "ffmpeg",
        chat_factory=lambda cfg, _secret, _on_usage: _DynamicChat(cfg, state),  # type: ignore[arg-type,return-value]
        get_secret_fn=lambda _base: "test-key",
        set_secret_fn=lambda _base, _val: None,
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    thread = _start_server(server)
    return svc, server, thread, state, root


def _run_and_wait(
    svc: WebService,
    server: WebServer,
    project_id: str,
    body: dict[str, Any],
) -> tuple[int, dict[str, Any], dict[str, Any]]:
    status, payload = _http(server, "POST", f"/api/projects/{project_id}/run", body=body, auth=True)
    if status == 202:
        _wait_for(lambda: not svc.get_project_job(project_id)["job"]["active"])
    job_resp = svc.get_project_job(project_id)["job"]
    return status, payload, job_resp


def test_http_run_rerun_validation_strict_bool_and_single_mode_only(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    _svc, server, thread, _state, _root = _build_service_and_server(tmp_path, monkeypatch)
    try:
        for bad_rerun in ("true", "false", 1, 0, None, ["true"]):
            st, body = _http(
                server,
                "POST",
                "/api/projects/rerun-book/run",
                body={"mode": "single", "phase": "analyze", "rerun": bad_rerun},
                auth=True,
            )
            assert st == 400
            assert body["code"] == "invalid_rerun"

        # rerun=True is strictly forbidden in continue mode
        st, body = _http(
            server,
            "POST",
            "/api/projects/rerun-book/run",
            body={"mode": "continue", "rerun": True},
            auth=True,
        )
        assert st == 400
        assert body["code"] == "invalid_rerun"

        # rerun=True in single mode still enforces prerequisites
        st, body = _http(
            server,
            "POST",
            "/api/projects/rerun-book/run",
            body={"mode": "single", "phase": "translate", "rerun": True},
            auth=True,
        )
        assert st == 409
        assert body["code"] == "prerequisite_incomplete"

        # Stale revision & stale AI config still rejected for rerun=True
        st, body = _http(
            server,
            "POST",
            "/api/projects/rerun-book/run",
            body={
                "mode": "single",
                "phase": "analyze",
                "rerun": True,
                "scope_revision": "bogus-rev",
            },
            auth=True,
        )
        assert st == 409
        assert body["code"] == "stale_revision"

        st, body = _http(
            server,
            "POST",
            "/api/projects/rerun-book/run",
            body={
                "mode": "single",
                "phase": "analyze",
                "rerun": True,
                "expected_model": "other-model",
            },
            auth=True,
        )
        assert st == 409
        assert body["code"] == "stale_ai_config"
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=3)


def test_all_five_phases_real_worker_selective_rerun_and_default_idempotency(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    svc, server, thread, state, root = _build_service_and_server(tmp_path, monkeypatch)
    try:
        # Complete all 5 phases across both volumes first (one volume at a time so both have exports)
        for vol in (1, 2):
            st, _, job = _run_and_wait(
                svc, server, "rerun-book", {"mode": "continue", "volume_id": vol}
            )
            assert st == 202
            assert job["status"] == "completed"
            assert job["rerun"] is False

        # Verify default rerun=False on every completed phase returns 200 already_complete with 0 work
        state["calls"].clear()
        state["tts_calls"].clear()
        state["encode_calls"].clear()
        state["merge_calls"].clear()
        for pid in PHASE_IDS:
            st, payload, _ = _run_and_wait(
                svc, server, "rerun-book", {"mode": "single", "phase": pid, "volume_id": 1}
            )
            assert st == 200
            assert payload["status"] == "already_complete"
        assert state["calls"] == []
        assert state["tts_calls"] == []
        assert state["encode_calls"] == []
        assert state["merge_calls"] == []

        with Project(root, create=False) as proj:
            vol2_ch = [c for c in proj.chapters() if c.volume_id == 2][0]
            vol2_mp3_before = proj.audio_path(vol2_ch.id, TARGET).read_bytes()
            vol2_merged_before = proj.audio_path(vol2_ch.id, TARGET).with_name("tap-0002.mp3").read_bytes()
            vol1_ch = [c for c in proj.chapters() if c.volume_id == 1][0]
            vol1_ch_id = vol1_ch.id
            vol2_ch_id = vol2_ch.id

        # ------------------------------------------------------------------
        # 5) Phase 5 (merge_export) selective rerun on volume 1
        # ------------------------------------------------------------------
        state["merge_calls"].clear()
        state["merge_gen"] = 2
        st, _, job = _run_and_wait(
            svc,
            server,
            "rerun-book",
            {"mode": "single", "phase": "merge_export", "volume_id": 1, "rerun": True},
        )
        assert st == 202
        assert job["status"] == "completed"
        assert job["rerun"] is True
        assert state["merge_calls"] == [([f"{vol1_ch_id:04d}.mp3"], "tap-0001.mp3")]
        assert state["calls"] == []
        assert state["tts_calls"] == []
        with Project(root, create=False) as proj:
            vol1_merged = proj.audio_path(vol1_ch_id, TARGET).with_name("tap-0001.mp3")
            assert vol1_merged.read_bytes().startswith(b"MERGED-G2:")
            assert proj.audio_path(vol1_ch_id, TARGET).is_file()
            assert proj.audio_path(vol2_ch_id, TARGET).with_name("tap-0002.mp3").read_bytes() == vol2_merged_before

        # ------------------------------------------------------------------
        # 4) Phase 4 (synthesize_audio) selective rerun on volume 1
        #    Must re-synthesize clips (ignoring cache), update MP3, mark vol 1 merge stale,
        #    NOT auto-run merge_export, and leave vol 2 untouched!
        # ------------------------------------------------------------------
        state["tts_calls"].clear()
        state["encode_calls"].clear()
        state["merge_calls"].clear()
        state["tts_gen"] = 2
        st, _, job = _run_and_wait(
            svc,
            server,
            "rerun-book",
            {"mode": "single", "phase": "synthesize_audio", "volume_id": 1, "rerun": True},
        )
        assert st == 202
        assert job["status"] == "completed"
        assert job["rerun"] is True
        assert len(state["tts_calls"]) > 0
        assert state["encode_calls"] == [f"{vol1_ch_id:04d}.mp3"]
        assert state["merge_calls"] == []  # Never auto-runs successor!
        detail_v1 = svc.get_project_detail("rerun-book", volume_id=1, use_saved_volume=False)
        phases_v1 = {p["id"]: p for p in detail_v1["phases"]}
        assert phases_v1["synthesize_audio"]["state"] == "done"
        assert phases_v1["merge_export"]["state"] == "pending"
        detail_v2 = svc.get_project_detail("rerun-book", volume_id=2, use_saved_volume=False)
        phases_v2 = {p["id"]: p for p in detail_v2["phases"]}
        assert phases_v2["merge_export"]["state"] == "done"
        with Project(root, create=False) as proj:
            assert proj.audio_path(vol1_ch_id, TARGET).read_bytes().startswith(b"MP3-GEN2:")
            assert proj.audio_path(vol2_ch_id, TARGET).read_bytes() == vol2_mp3_before

        # ------------------------------------------------------------------
        # 3) Phase 3 (assign_voices) selective rerun on volume 1 (multi-volume series)
        #    Series continuity keeps EVERY valid existing voice (including unlocked roles)
        #    with 0 AI calls, keeps vol 1 & vol 2 audio current, and never demands unlocking!
        # ------------------------------------------------------------------
        with Project(root, create=False) as proj:
            before_voices = proj.voice_assignments(TARGET, "kokoro")
            nar_model, nar_voice, _ = before_voices["narrator"]
            unlocked_role = next(r for r in before_voices if r != "narrator")
            old_unlocked_voice = before_voices[unlocked_role][1]
            assert before_voices["narrator"][2] is False
            assert before_voices[unlocked_role][2] is False

        state["calls"].clear()
        state["voice_offset"] = 1
        st, _, job = _run_and_wait(
            svc,
            server,
            "rerun-book",
            {"mode": "single", "phase": "assign_voices", "volume_id": 1, "rerun": True},
        )
        assert st == 202
        assert job["status"] == "completed"
        assert job["rerun"] is True
        voice_calls = [p for k, p in state["calls"] if k == "voice"]
        assert voice_calls == []
        with Project(root, create=False) as proj:
            after_voices = proj.voice_assignments(TARGET, "kokoro")
            assert after_voices["narrator"] == (nar_model, nar_voice, False)
            assert after_voices[unlocked_role][1] == old_unlocked_voice
            assert after_voices[unlocked_role][2] is False
            assert proj.audio_current(vol1_ch_id, TARGET)
            assert proj.audio_current(vol2_ch_id, TARGET)

        # Even if ALL roles in scope are locked in a multi-volume series, assign_voices rerun
        # succeeds cleanly as a synced no-op (no 409 all_voices_locked unlock error).
        with Project(root, create=False) as proj:
            cur_v = proj.voice_assignments(TARGET, "kokoro")
            for role, (m_id, v_id, _locked) in cur_v.items():
                proj.set_voice(TARGET, role, m_id, v_id, True)
        st, _, locked_job = _run_and_wait(
            svc,
            server,
            "rerun-book",
            {"mode": "single", "phase": "assign_voices", "volume_id": 1, "rerun": True},
        )
        assert st == 202
        assert locked_job["status"] == "completed"
        assert [p for k, p in state["calls"] if k == "voice"] == []
        # Unlock roles again for later steps
        with Project(root, create=False) as proj:
            cur_v = proj.voice_assignments(TARGET, "kokoro")
            for role, (m_id, v_id, _locked) in cur_v.items():
                proj.set_voice(TARGET, role, m_id, v_id, False)

        # ------------------------------------------------------------------
        # 2) Phase 2 (translate) selective rerun on volume 1
        #    Manually edit span 1 -> rerun updates unedited span 2 with V2,
        #    preserves manual edit on span 1, leaves vol 2 untouched!
        # ------------------------------------------------------------------
        with Project(root, create=False) as proj:
            v1_spans = proj.spans(vol1_ch_id, TARGET)
            assert len(v1_spans) >= 2
            edited_span_id = v1_spans[0].id
            unedited_span_id = v1_spans[1].id
            proj.set_translation(edited_span_id, TARGET, "Bản dịch chỉnh tay cố định.")

        state["calls"].clear()
        state["translation_tag"] = "V2"
        st, _, job = _run_and_wait(
            svc,
            server,
            "rerun-book",
            {"mode": "single", "phase": "translate", "volume_id": 1, "rerun": True},
        )
        assert st == 202
        assert job["status"] == "completed"
        assert job["rerun"] is True
        assert [k for k, _ in state["calls"]] == ["script_translation"]
        with Project(root, create=False) as proj:
            refreshed = {s.id: s for s in proj.spans(vol1_ch_id, TARGET)}
            assert refreshed[edited_span_id].translation == "Bản dịch chỉnh tay cố định."
            unedited_trans = refreshed[unedited_span_id].translation
            assert isinstance(unedited_trans, str)
            assert unedited_trans.startswith("V2:")
            # Volume 2 stays V1 and current audio
            v2_spans = proj.spans(vol2_ch_id, TARGET)
            assert all(s.translation and s.translation.startswith("V1:") for s in v2_spans if s.text.strip())
            assert proj.audio_current(vol2_ch_id, TARGET)

        # ------------------------------------------------------------------
        # 1) Phase 1 (analyze) selective rerun on volume 1
        #    Span 1 has manual edit (protected!). Switch speaker on unprotected dialogue span 2:
        #    - Re-runs BOTH prescan and script metadata (not skipped!)
        #    - Preserves protected manual span 1 & its manual edit
        #    - Updates unprotected span 2 speaker -> marks unedited span 2 translation stale
        #    - Never auto-runs translate, leaves vol 2 untouched!
        # ------------------------------------------------------------------
        state["calls"].clear()
        state["analyze_switch_speaker"] = True
        st, _, job = _run_and_wait(
            svc,
            server,
            "rerun-book",
            {"mode": "single", "phase": "analyze", "volume_id": 1, "rerun": True},
        )
        assert st == 202
        assert job["status"] == "completed"
        assert job["rerun"] is True
        called_kinds = [k for k, _ in state["calls"]]
        assert "prescan" in called_kinds
        assert "script" in called_kinds
        assert "script_translation" not in called_kinds  # Never auto-runs translate!
        with Project(root, create=False) as proj:
            after_v1 = {s.id: s for s in proj.spans(vol1_ch_id, TARGET)}
            # Manual edited span preserved untouched
            assert after_v1[edited_span_id].translation == "Bản dịch chỉnh tay cố định."
            assert not after_v1[edited_span_id].stale
            # Unprotected dialogue span speaker changed -> marked stale for re-translation
            assert after_v1[unedited_span_id].speaker_id == "SYS_EXTRA_FEMALE"
            assert after_v1[unedited_span_id].stale is True
            # Volume 2 completely untouched
            assert proj.audio_current(vol2_ch_id, TARGET)
        detail_after_analyze = svc.get_project_detail("rerun-book", volume_id=1, use_saved_volume=False)
        phases_after_analyze = {p["id"]: p for p in detail_after_analyze["phases"]}
        assert phases_after_analyze["analyze"]["state"] == "done"
        assert phases_after_analyze["translate"]["state"] in {"partial", "pending"}
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=3)


def test_all_five_phases_early_failure_and_uncertain_preserve_last_usable_outputs(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    svc, server, thread, state, root = _build_service_and_server(tmp_path, monkeypatch, project_name="safe-book")
    try:
        st, _, job = _run_and_wait(svc, server, "safe-book", {"mode": "continue", "volume_id": 1})
        assert st == 202
        assert job["status"] == "completed"

        with Project(root, create=False) as proj:
            vol1_ch = [c for c in proj.chapters() if c.volume_id == 1][0]
            ch_id = vol1_ch.id
            spans_before = [(s.id, s.start, s.end, s.speaker_id, s.translation, s.stale) for s in proj.spans(ch_id, TARGET)]
            voices_before = proj.voice_assignments(TARGET, "kokoro")
            mp3_before = proj.audio_path(ch_id, TARGET).read_bytes()
            merged_path = proj.audio_path(ch_id, TARGET).with_name("tap-0001.mp3")
            merged_before = merged_path.read_bytes()
            index_before = proj.get_chapter_audio_index(ch_id, TARGET)
            assert index_before is not None

        def _assert_all_usable_outputs_intact() -> None:
            det = svc.get_project_detail("safe-book", volume_id=1, use_saved_volume=False)
            pmap = {p["id"]: p["state"] for p in det["phases"]}
            assert pmap == {pid: "done" for pid in PHASE_IDS}
            with Project(root, create=False) as proj:
                spans_now = [(s.id, s.start, s.end, s.speaker_id, s.translation, s.stale) for s in proj.spans(ch_id, TARGET)]
                assert spans_now == spans_before
                assert proj.voice_assignments(TARGET, "kokoro") == voices_before
                assert proj.audio_path(ch_id, TARGET).read_bytes() == mp3_before
                assert merged_path.read_bytes() == merged_before
                assert proj.audio_current(ch_id, TARGET)
                assert proj.get_chapter_audio_index(ch_id, TARGET) == index_before

        # 1) Analyze rerun clean failure (prescan 500) -> all outputs untouched
        state["fail_kind"] = "prescan"
        st, _, job = _run_and_wait(
            svc, server, "safe-book", {"mode": "single", "phase": "analyze", "volume_id": 1, "rerun": True}
        )
        assert st == 202 and job["status"] == "error" and job["rerun"] is True
        state["fail_kind"] = None
        _assert_all_usable_outputs_intact()

        # 1b) Analyze rerun clean failure (script 500) -> all outputs untouched
        state["fail_kind"] = "script"
        st, _, job = _run_and_wait(
            svc, server, "safe-book", {"mode": "single", "phase": "analyze", "volume_id": 1, "rerun": True}
        )
        assert st == 202 and job["status"] == "error"
        state["fail_kind"] = None
        _assert_all_usable_outputs_intact()

        # 2) Translate rerun clean failure -> all outputs untouched
        state["fail_kind"] = "script_translation"
        st, _, job = _run_and_wait(
            svc, server, "safe-book", {"mode": "single", "phase": "translate", "volume_id": 1, "rerun": True}
        )
        assert st == 202 and job["status"] == "error"
        state["fail_kind"] = None
        _assert_all_usable_outputs_intact()

        # 3) Voice assignment rerun on multi-volume series with no unassigned roles -> 0 AI calls, outputs intact
        state["calls"].clear()
        state["fail_kind"] = "voice"
        st, _, job = _run_and_wait(
            svc, server, "safe-book", {"mode": "single", "phase": "assign_voices", "volume_id": 1, "rerun": True}
        )
        assert st == 202 and job["status"] == "completed"
        assert [k for k, _ in state["calls"]] == []
        state["fail_kind"] = None
        _assert_all_usable_outputs_intact()

        # 4) TTS rerun failure -> existing MP3, index, and merged export untouched
        state["fail_tts"] = True
        st, _, job = _run_and_wait(
            svc, server, "safe-book", {"mode": "single", "phase": "synthesize_audio", "volume_id": 1, "rerun": True}
        )
        assert st == 202 and job["status"] == "error"
        state["fail_tts"] = False
        _assert_all_usable_outputs_intact()

        # 5) Merge rerun failure -> existing merged MP3 and receipt untouched
        state["fail_merge"] = True
        st, _, job = _run_and_wait(
            svc, server, "safe-book", {"mode": "single", "phase": "merge_export", "volume_id": 1, "rerun": True}
        )
        assert st == 202 and job["status"] == "error"
        state["fail_merge"] = False
        _assert_all_usable_outputs_intact()

        # 6) Uncertain failure during translate rerun -> billing safety preserved, outputs intact, retry_token required
        state["fail_kind"] = "script_translation"
        state["fail_uncertain"] = True
        st, _, job = _run_and_wait(
            svc, server, "safe-book", {"mode": "single", "phase": "translate", "volume_id": 1, "rerun": True}
        )
        assert st == 202 and job["status"] == "uncertain" and job["uncertain"] is True
        state["fail_kind"] = None
        state["fail_uncertain"] = False
        with Project(root, create=False) as proj:
            # Existing translations & MP3 bytes are STILL untouched!
            spans_now = [(s.id, s.start, s.end, s.speaker_id, s.translation, s.stale) for s in proj.spans(ch_id, TARGET)]
            assert spans_now == spans_before
            assert proj.audio_path(ch_id, TARGET).read_bytes() == mp3_before
        # Re-requesting without retry_token MUST block with 409 uncertain_confirmation_required
        st, err = _http(
            server,
            "POST",
            "/api/projects/safe-book/run",
            body={"mode": "single", "phase": "translate", "volume_id": 1, "rerun": True},
            auth=True,
        )
        assert st == 409
        assert err["code"] == "uncertain_confirmation_required"
        retry_tok = err["details"]["retry_token"]
        assert retry_tok
        # Providing retry_token completes the rerun cleanly!
        state["translation_tag"] = "AFTER-UNCERTAIN"
        st, _, job = _run_and_wait(
            svc,
            server,
            "safe-book",
            {"mode": "single", "phase": "translate", "volume_id": 1, "rerun": True, "retry_token": retry_tok},
        )
        assert st == 202 and job["status"] == "completed"
        with Project(root, create=False) as proj:
            assert all(
                s.translation and s.translation.startswith("AFTER-UNCERTAIN:")
                for s in proj.spans(ch_id, TARGET)
                if s.text.strip()
            )

        # 7) Legacy merged-only project (missing per-chapter MP3): merge_export rerun rejects cleanly without deleting merged MP3
        with Project(root, create=False) as proj:
            proj.audio_path(ch_id, TARGET).unlink()
            # Re-synthesize is skipped in legacy merged-only; restore audio current=1 so audio_export stays current
            with proj.script_transaction():
                proj.db.execute("UPDATE audio SET current=1 WHERE chapter=? AND version=?", (ch_id, TARGET))
        st, err = _http(
            server,
            "POST",
            "/api/projects/safe-book/run",
            body={"mode": "single", "phase": "merge_export", "volume_id": 1, "rerun": True},
            auth=True,
        )
        assert st == 409
        assert err["code"] == "prerequisite_incomplete"
        assert merged_path.read_bytes() == merged_before
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=3)


def test_phase_panel_rerun_icon_button_ui_states_and_guards(tmp_path: Path) -> None:
    """Verify real React studio modules + views render ONLY the accessible ↻ rerun button per phase panel with proper guards."""
    repo_root = Path(__file__).resolve().parents[1]
    static_dir = repo_root / "src" / "story_audiobook" / "web" / "static"
    phases_src = repo_root / "frontend" / "src" / "features" / "studio" / "phases.js"
    phase_view_src = repo_root / "frontend" / "src" / "features" / "studio" / "components" / "WorkspacePhase.jsx"
    studio_react_js = static_dir / "studio-react.js"
    source_text = phases_src.read_text(encoding="utf-8") + "\n" + phase_view_src.read_text(encoding="utf-8")
    assert "rerun: true" in source_text
    bundle_text = studio_react_js.read_text(encoding="utf-8") if studio_react_js.is_file() else ""
    assert (
        'data-action-kind="rerun"' in source_text
        or '"data-action-kind": "rerun"' in source_text
        or '"data-action-kind": "rerun"' in bundle_text
        or 'data-action-kind="rerun"' in bundle_text
        or 'actionKind:"rerun"' in bundle_text
        or '"data-action-kind":"rerun"' in bundle_text
    ), "Expected rerun button action-kind semantic marker in React phase source or studio-react.js"

    post_setup_js = r"""
const { byId } = window.__studioTest;
const voiceStrategy = document.getElementById("phase-voice-strategy");
if (voiceStrategy) voiceStrategy.value = "ai";

window.__rerun = {
  postLog: [],
  currentDetail: null,
  pendingSwitch: null,
  postDeferred: null,
  makeDetail(phases, opts = {}) {
    return {
      id: opts.id || "proj-1",
      title: "Test Book",
      active_run_number: opts.runNumber || 1,
      supports_pipeline: opts.supportsPipeline !== undefined ? opts.supportsPipeline : true,
      selected_volume_id: 1,
      volumes: [{ id: 1, label: "Tập 1", chapters_count: 1 }],
      phases,
      next_phase: opts.nextPhase || null,
      scope_revision: opts.scopeRev || "rev-1",
      dialogue_narrator_issues: [],
      consent: { required: false, granted: true, endpoint: "http://127.0.0.1:18080/v1", model: "m1" },
      readiness: { all_configured: true, all_verified: true, summary: "OK", setup_note: "", components: [] },
      chapters: [{ id: 1, index: 1, volume_id: 1, title: "Ch 1", included: true, analyzed: true, translated: true, audio_ready: true }],
      merged_audio: { available: true, filename: "tap-0001.mp3" },
      job: { status: opts.jobActive ? "running" : "idle", active: Boolean(opts.jobActive), phase: opts.jobPhase || null, recent_logs: [] },
      stats: {
        total_chapters: 1,
        included_chapters: opts.includedChapters !== undefined ? opts.includedChapters : 1,
        omitted_chapters: 0,
        analyzed_chapters: 1,
        translated_chapters: 1,
        current_audio_chapters: 1,
        chapter_audio_chapters: opts.mergedOnly ? 0 : 1,
        merged_only_chapters: opts.mergedOnly ? 1 : 0,
      },
    };
  },
};

window.__rerun.currentDetail = window.__rerun.makeDetail([
  { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "translate", index: 2, label: "2. Dịch", state: "partial", done_units: 1, total_units: 2, can_run: true, blockers: [] },
  { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "pending", done_units: 0, total_units: 2, can_run: true, blockers: [] },
  { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "blocked", done_units: 0, total_units: 2, can_run: false, blockers: [{ code: "prerequisite_incomplete", message: "Cần bước 2" }] },
  { id: "merge_export", index: 5, label: "5. Ghép audio", state: "uncertain", done_units: 0, total_units: 1, can_run: false, blockers: [{ code: "uncertain_confirmation_required", message: "Chưa rõ" }] },
]);

window.setTimeout = () => 1;
window.clearTimeout = () => {};

window.fetch = async (url, init = {}) => {
  const st = window.__rerun;
  const method = (init.method || "GET").toUpperCase();
  const body = init.body ? JSON.parse(init.body) : null;
  if (method === "POST") {
    st.postLog.push({ url, body });
    if (st.postDeferred) return await st.postDeferred.promise;
    return { ok: true, status: 202, async json() { return Object.assign({}, st.currentDetail, { status: "started", job_id: "j-1" }); } };
  }
  if (url === "/api/status") {
    return { ok: true, status: 200, async json() { return { readiness: { all_configured: true, all_verified: true, components: [] }, usage: { total: 0, rows: [] } }; } };
  }
  if (url === "/api/projects") {
    return {
      ok: true,
      status: 200,
      async json() {
        return {
          projects: [
            { id: "proj-1", title: "Test Book", volumes_count: 1, included_chapters: 1, current_audio_chapters: 1, job_active: false },
            { id: "proj-2", title: "Other Book", volumes_count: 1, included_chapters: 1, current_audio_chapters: 1, job_active: false },
          ],
        };
      },
    };
  }
  if ((url.startsWith("/api/projects/proj-1") || url.startsWith("/api/projects/proj-2")) && !url.includes("/job") && !url.includes("/voices") && !url.includes("/runs") && !url.includes("/chapters")) {
    if (st.pendingSwitch) return await st.pendingSwitch;
    return { ok: true, status: 200, async json() { return st.currentDetail; } };
  }
  return { ok: true, status: 200, async json() { return {}; } };
};
"""

    test_js = r"""
const { assert, flush, byId, dispatch } = window.__studioTest;
const st = window.__rerun;

await window.__studioFixture.mountStudioFixture({
  registerControls: false,
  exposeGlobals: false,
  features: ["i18n", "feedback", "reader", "player"],
});
await flush();

const strip = byId("phase-strip");
const findButtons = (node) => (node ? Array.from(node.querySelectorAll("button")) : []);

const selectTab = async (idx, pid) => {
  strip.selected = idx;
  strip.value = pid;
  dispatch(strip, "change", { detail: { index: idx, value: pid } });
  await flush();
};

const reloadProject = async () => {
  const firstItem = byId("project-list").children[0];
  assert.ok(firstItem && firstItem.children[0], "Project rail item must exist");
  firstItem.children[0].click();
  await flush();
};

// 1) Done phase (analyze) -> ONLY 1 button (rerun), enabled, accessible name, SVG icon
await selectTab(0, "analyze");
let btns = findButtons(byId("phase-panel-analyze"));
assert.strictEqual(btns.length, 1, "Phase panel must only render the single rerun icon button");
assert.strictEqual(btns[0].type, "button");
assert.strictEqual(btns[0].dataset.actionKind, "rerun");
assert.strictEqual(btns[0].dataset.phase, "analyze");
assert.strictEqual(btns[0].getAttribute("aria-label"), "Chỉ chạy lại bước này (1. Phân tích)");
assert.strictEqual(btns[0].title, "Chỉ chạy lại bước này");
assert.strictEqual(btns[0].disabled, false);
assert.strictEqual(btns[0].children.length, 1);
assert.strictEqual(btns[0].children[0].tagName.toLowerCase(), "svg");

// Click rerun -> POST /run with mode=single, phase=analyze, rerun=true; duplicate rapid click while in-flight emits 0 extra POSTs!
st.postLog.length = 0;
let resolvePost;
st.postDeferred = { promise: new Promise((res) => { resolvePost = res; }) };
btns[0].click();
assert.strictEqual(btns[0].disabled, true, "Rerun button must disable immediately while POST is in-flight");
dispatch(btns[0], "click");
await flush();
assert.strictEqual(st.postLog.length, 1, "Rapid duplicate click while in-flight must emit only 1 POST");
assert.strictEqual(st.postLog[0].body.mode, "single");
assert.strictEqual(st.postLog[0].body.phase, "analyze");
assert.strictEqual(st.postLog[0].body.rerun, true);
resolvePost({ ok: true, status: 202, async json() { return Object.assign({}, st.currentDetail, { status: "started", job_id: "j-1" }); } });
st.postDeferred = null;
await flush();

// 2) Partial phase with done_units > 0 (translate) -> enabled
await selectTab(1, "translate");
btns = findButtons(byId("phase-panel-translate"));
assert.strictEqual(btns.length, 2);
assert.strictEqual(btns[1].dataset.actionKind, "rerun-from-phase");
assert.strictEqual(btns[1].disabled, false);
assert.strictEqual(btns[0].getAttribute("aria-label"), "Chỉ chạy lại bước này (2. Dịch)");
assert.strictEqual(btns[0].disabled, false);

// 3) Pending phase (assign_voices) -> disabled
await selectTab(2, "assign_voices");
btns = findButtons(byId("phase-panel-assign_voices"));
assert.strictEqual(btns.length, 2);
assert.strictEqual(btns[1].dataset.actionKind, "rerun-from-phase");
assert.strictEqual(btns[1].disabled, true);
assert.strictEqual(btns[0].getAttribute("aria-label"), "Chỉ chạy lại bước này (3. Gán giọng)");
assert.strictEqual(btns[0].disabled, true);

// 4) Blocked phase (synthesize_audio) -> disabled
await selectTab(3, "synthesize_audio");
btns = findButtons(byId("phase-panel-synthesize_audio"));
assert.strictEqual(btns.length, 2);
assert.strictEqual(btns[1].dataset.actionKind, "rerun-from-phase");
assert.strictEqual(btns[1].disabled, true);
assert.strictEqual(btns[0].disabled, true);

// 5) Uncertain phase (merge_export) -> disabled
await selectTab(4, "merge_export");
btns = findButtons(byId("phase-panel-merge_export"));
assert.strictEqual(btns.length, 1);
assert.strictEqual(btns[0].disabled, true);

// 6) Active running job -> rerun disabled on done phase too
st.currentDetail = st.makeDetail([
  { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "translate", index: 2, label: "2. Dịch", state: "running", done_units: 0, total_units: 1, can_run: false, blockers: [] },
  { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [] },
  { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [] },
  { id: "merge_export", index: 5, label: "5. Ghép audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [] },
], { jobActive: true, jobPhase: "translate", scopeRev: "rev-running" });
await reloadProject();
await selectTab(0, "analyze");
btns = findButtons(byId("phase-panel-analyze"));
assert.strictEqual(btns[0].disabled, true, "Rerun must be disabled while any job is active");

// 7) Legacy merged-only project -> merge_export rerun disabled
st.currentDetail = st.makeDetail([
  { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "translate", index: 2, label: "2. Dịch", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "merge_export", index: 5, label: "5. Ghép audio", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
], { mergedOnly: true, scopeRev: "rev-merged-only" });
await reloadProject();
await selectTab(4, "merge_export");
btns = findButtons(byId("phase-panel-merge_export"));
assert.strictEqual(btns[0].disabled, true, "Merged-only scope must disable merge_export rerun");

// 8) Unsupported pipeline -> disabled
st.currentDetail = st.makeDetail([
  { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "translate", index: 2, label: "2. Dịch", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "merge_export", index: 5, label: "5. Ghép audio", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
], { supportsPipeline: false, scopeRev: "rev-unsupported" });
await reloadProject();
await selectTab(0, "analyze");
btns = findButtons(byId("phase-panel-analyze"));
assert.strictEqual(btns[0].disabled, true, "Unsupported language pipeline must disable rerun");

// 9) In-flight scope switch disables rerun button and stale click emits 0 POSTs
st.currentDetail = st.makeDetail([
  { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "translate", index: 2, label: "2. Dịch", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "merge_export", index: 5, label: "5. Ghép audio", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
], { scopeRev: "rev-ready-again" });
await reloadProject();
await selectTab(0, "analyze");
const staleBtn = findButtons(byId("phase-panel-analyze"))[0];
assert.strictEqual(staleBtn.disabled, false);
let resolveSwitch;
st.pendingSwitch = new Promise((res) => { resolveSwitch = res; });
st.postLog.length = 0;
byId("project-list").children[1].children[0].click();
await flush();
assert.strictEqual(findButtons(byId("phase-panel-analyze"))[0].disabled, true, "Rerun must disable during in-flight scope switch");
dispatch(staleBtn, "click");
await flush();
assert.strictEqual(st.postLog.length, 0, "Clicking stale rerun button during scope switch must emit 0 POSTs");
resolveSwitch({ ok: true, status: 200, async json() { return st.makeDetail(st.currentDetail.phases, { id: "proj-2", scopeRev: "rev-proj-2" }); } });
st.pendingSwitch = null;
await flush();

// 10) Multi-volume Phase 3 rerun tooltip clarifies keeping assigned voices across volumes
st.currentDetail = st.makeDetail([
  { id: "analyze", index: 1, label: "1. Phân tích", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "translate", index: 2, label: "2. Dịch", state: "done", done_units: 1, total_units: 1, can_run: false, blockers: [] },
  { id: "assign_voices", index: 3, label: "3. Gán giọng", state: "done", done_units: 2, total_units: 2, can_run: false, blockers: [] },
  { id: "synthesize_audio", index: 4, label: "4. Tạo audio", state: "pending", done_units: 0, total_units: 1, can_run: true, blockers: [] },
  { id: "merge_export", index: 5, label: "5. Ghép audio", state: "blocked", done_units: 0, total_units: 1, can_run: false, blockers: [] },
], { scopeRev: "rev-multi-voices" });
st.currentDetail.volumes = [
  { id: 1, label: "Tập 1", chapters_count: 1 },
  { id: 2, label: "Tập 2", chapters_count: 1 },
];
await reloadProject();
await selectTab(2, "assign_voices");
btns = findButtons(byId("phase-panel-assign_voices"));
assert.strictEqual(btns.length, 2);
assert.strictEqual(btns[1].dataset.actionKind, "rerun-from-phase");
assert.strictEqual(btns[0].getAttribute("aria-label"), "Chỉ chạy lại bước này (3. Gán giọng)");
assert.ok(btns[0].title.includes("giữ nguyên giọng đã gán"), `Expected multi-volume voice rerun tooltip to explain keeping voices, got: ${btns[0].title}`);
"""

    run_studio_browser_unit(
        session_label="phase-panel-rerun-ui",
        tmp_path=tmp_path,
        cases=[
            {
                "name": "phase-panel-rerun-button-states",
                "bodyMode": "index",
                "postReactSetupJs": post_setup_js,
                "testJs": test_js,
            }
        ],
    )


def test_staged_analyze_rerun_replay_with_consumed_token_omitting_scope_revision_is_rejected(
    tmp_path: Path,
) -> None:
    import http.server

    posts = 0

    class _ProviderHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: object) -> None:
            return

        def do_POST(self) -> None:
            nonlocal posts
            posts += 1
            length = int(self.headers.get("Content-Length", "0"))
            body = json.loads(self.rfile.read(length).decode("utf-8"))
            if posts == 2:
                # Truncated non-streamed response during staged Analyze rerun.
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", "2000")
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(b'{"choices":[')
                self.close_connection = True
                return
            payload = json.loads(body["messages"][1]["content"])
            sentences = payload["sentences"]
            reply = {
                "pov_type": "third_person",
                "pov_character_id": None,
                "segments": [
                    {
                        "first": 1,
                        "last": len(sentences),
                        "type": "narration",
                        "speaker_id": "n",
                        "emotion": "neutral",
                        "pov_type": "third_person",
                        "pov_character_id": None,
                        "addressee_kind": "unknown",
                        "addressee_id": None,
                    }
                ],
                "temp_entities": [],
                "facts": [],
                "aliases": [],
                "pauses": [],
            }
            encoded = json.dumps({"choices": [{"message": {"content": json.dumps(reply)}}]}).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(encoded)))
            self.end_headers()
            self.wfile.write(encoded)

    provider = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _ProviderHandler)
    provider_thread = threading.Thread(target=provider.serve_forever, daemon=True)
    provider_thread.start()
    try:
        endpoint_url = f"http://127.0.0.1:{provider.server_port}/v1"
        model_name = "rerun-model"
        lib_dir = tmp_path / "lib"
        lib_dir.mkdir()
        proj_dir = lib_dir / "replay-book"
        src = tmp_path / "book.txt"
        src.write_text("One sentence.", encoding="utf-8")
        with Project(proj_dir, create=True) as proj:
            proj.import_book(src, [DraftChapter("Ch 1", "One sentence.")])
            for key, value in [
                ("base_url", endpoint_url),
                ("model", model_name),
                ("streaming", "0"),
                ("mode", "prompt"),
            ]:
                proj.set_setting(key, value)
            proj.allow_endpoint(endpoint_url)

        svc = WebService(
            lib_dir,
            machine=_ready_machine(tmp_path, endpoint=endpoint_url, model=model_name),
            which_fn=lambda _: "ffmpeg",
            get_secret_fn=lambda _: "",
        )
        server = create_server(library_dir=lib_dir, port=0, service=svc)
        _start_server(server)
        try:
            pins: dict[str, Any] = {
                "expected_run_number": 1,
                "expected_endpoint": endpoint_url,
                "expected_model": model_name,
            }

            # POST 1: Initial Analyze completes cleanly.
            st1, _, job1 = _run_and_wait(
                svc,
                server,
                "replay-book",
                {"mode": "single", "phase": "analyze", **pins},
            )
            assert st1 == 202 and job1["status"] == "completed"
            assert posts == 1

            # POST 2: Staged Analyze rerun hits truncated HTTP response -> uncertain.
            st2, _, job2 = _run_and_wait(
                svc,
                server,
                "replay-book",
                {"mode": "single", "phase": "analyze", "rerun": True, **pins},
            )
            assert st2 == 202 and job2["status"] == "uncertain" and job2["uncertain"] is True
            assert posts == 2

            # Request without retry_token is blocked and issues a one-use retry_token.
            st_blk, blk_body = _http(
                server,
                "POST",
                "/api/projects/replay-book/run",
                body={"mode": "single", "phase": "analyze", "rerun": True, **pins},
                auth=True,
            )
            assert st_blk == 409 and blk_body["code"] == "uncertain_confirmation_required"
            retry_tok = str(blk_body["details"]["retry_token"])
            assert retry_tok and posts == 2

            # POST 3: Explicit one-use rerun with retry_token and optional scope_revision omitted succeeds.
            explicit_replay_body: dict[str, Any] = {
                "mode": "single",
                "phase": "analyze",
                "rerun": True,
                "retry_token": retry_tok,
                **pins,
            }
            assert "scope_revision" not in explicit_replay_body
            st3, _, job3 = _run_and_wait(svc, server, "replay-book", explicit_replay_body)
            assert st3 == 202 and job3["status"] == "completed"
            assert posts == 3

            # Exact identical replay of POST 3 JSON (consumed token, rerun=True, scope_revision omitted) -> 409!
            st_rep, rep_body = _http(
                server,
                "POST",
                "/api/projects/replay-book/run",
                body=dict(explicit_replay_body),
                auth=True,
            )
            assert st_rep == 409
            assert rep_body["code"] == "invalid_retry_token"
            assert posts == 3

            # Unknown token on forced single rerun with no uncertain receipts remaining -> 409!
            st_unk, unk_body = _http(
                server,
                "POST",
                "/api/projects/replay-book/run",
                body={
                    "mode": "single",
                    "phase": "analyze",
                    "rerun": True,
                    "retry_token": "unknown-token-xyz",
                    **pins,
                },
                auth=True,
            )
            assert st_unk == 409
            assert unk_body["code"] == "invalid_retry_token"
            assert posts == 3

            # Token issued for an uncertain item that is later cleared (scope changed, 0 uncertain left) -> 409!
            with Project(proj_dir, create=False) as proj:
                with proj.script_transaction():
                    proj.db.execute("UPDATE work SET state='uncertain' WHERE chapter=1 AND kind='script'")
            st_blk2, blk2_body = _http(
                server,
                "POST",
                "/api/projects/replay-book/run",
                body={"mode": "single", "phase": "analyze", "rerun": True, **pins},
                auth=True,
            )
            assert st_blk2 == 409 and blk2_body["code"] == "uncertain_confirmation_required"
            stale_tok = str(blk2_body["details"]["retry_token"])
            with Project(proj_dir, create=False) as proj:
                with proj.script_transaction():
                    proj.db.execute("UPDATE work SET state='done' WHERE chapter=1 AND kind='script'")
            st_stale, stale_body = _http(
                server,
                "POST",
                "/api/projects/replay-book/run",
                body={
                    "mode": "single",
                    "phase": "analyze",
                    "rerun": True,
                    "retry_token": stale_tok,
                    **pins,
                },
                auth=True,
            )
            assert st_stale == 409
            assert stale_body["code"] == "invalid_retry_token"
            assert posts == 3

            # Non-rerun already_complete compatibility still returns 200 with 0 paid work.
            st_done, done_body = _http(
                server,
                "POST",
                "/api/projects/replay-book/run",
                body={"mode": "single", "phase": "analyze", "retry_token": retry_tok, **pins},
                auth=True,
            )
            assert st_done == 200 and done_body["status"] == "already_complete"
            assert posts == 3
        finally:
            server.shutdown()
            server.server_close()
    finally:
        provider.shutdown()
        provider.server_close()
        provider_thread.join(timeout=2.0)
