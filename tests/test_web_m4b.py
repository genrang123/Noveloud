"""Focused HTTP, boundary, pinning, isolation, and concurrency tests for M4B export."""

from __future__ import annotations

from collections.abc import Callable, Generator
from contextlib import contextmanager
from fractions import Fraction
from http.client import HTTPConnection
import json
import math
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import threading
import time
from typing import Any
import wave

import pytest

from _web_e2e_support import build_epub_bytes

from story_audiobook.pipeline.workflow import TARGET
from story_audiobook.projects import project_runs
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.store import AnalysisSpan, Project
from story_audiobook.speech import audio, m4b, mp3_timing
from story_audiobook.web.http_server import WebServer, create_server
from story_audiobook.web.i18n import LOCALE_HEADER
from story_audiobook.web.m4b_export import MAX_M4B_COVER_BYTES
from story_audiobook.web.service import WebService


class _FakeMachine:
    def __init__(self, values: dict[str, object] | None = None) -> None:
        self._values: dict[str, object] = dict(values or {})

    def value(self, key: str, defaultValue: Any = None) -> Any:
        return self._values.get(key, defaultValue)

    def contains(self, key: str) -> bool:
        return key in self._values

    def setValue(self, key: str, value: object) -> None:
        self._values[key] = value


@contextmanager
def _running_server(server: WebServer) -> Generator[WebServer, None, None]:
    thread = threading.Thread(
        target=server.serve_forever,
        kwargs={"poll_interval": 0.02},
        daemon=True,
    )
    thread.start()
    try:
        yield server
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5.0)


def _http(
    server: WebServer,
    method: str,
    path: str,
    *,
    body: bytes | None = None,
    headers: dict[str, str] | None = None,
    auth: bool = False,
    locale: str | None = None,
) -> tuple[int, dict[str, str], bytes]:
    conn = HTTPConnection("127.0.0.1", server.server_port, timeout=30)
    req_headers: dict[str, str] = {"Host": f"127.0.0.1:{server.server_port}"}
    if auth:
        req_headers["Origin"] = server.url
        req_headers["X-CSRF-Token"] = server.csrf_token
    if locale is not None:
        req_headers[LOCALE_HEADER] = locale
    if headers:
        req_headers.update(headers)
    if body is not None and "Content-Length" not in req_headers and "Transfer-Encoding" not in req_headers:
        req_headers["Content-Length"] = str(len(body))
    try:
        conn.request(method, path, body=body, headers=req_headers)
        resp = conn.getresponse()
        raw = resp.read()
        return resp.status, {k.lower(): v for k, v in resp.getheaders()}, raw
    finally:
        conn.close()


def _encode_multipart(
    parts: list[tuple[str, bytes, str | None, str | None]],
    *,
    boundary: str = "----StoryAudiobookM4bBoundary",
) -> tuple[str, bytes]:
    chunks: list[bytes] = []
    b_bytes = boundary.encode("ascii")
    for field_name, payload, filename, content_type in parts:
        chunks.append(b"--" + b_bytes + b"\r\n")
        disp = f'Content-Disposition: form-data; name="{field_name}"'
        if filename is not None:
            disp += f'; filename="{filename}"'
        chunks.append((disp + "\r\n").encode("utf-8"))
        if content_type is not None:
            chunks.append(f"Content-Type: {content_type}\r\n".encode("utf-8"))
        chunks.append(b"\r\n")
        chunks.append(payload)
        chunks.append(b"\r\n")
    chunks.append(b"--" + b_bytes + b"--\r\n")
    return f"multipart/form-data; boundary={boundary}", b"".join(chunks)


def _write_wav(path: Path, *, sample_rate: int = 24_000, frame_count: int = 24_000, freq_hz: float = 440.0) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    frames = bytearray()
    for i in range(frame_count):
        sample = int(12_000 * math.sin(2.0 * math.pi * freq_hz * i / sample_rate))
        frames.extend(struct.pack("<h", sample))
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(bytes(frames))
    return path


def _make_real_mp3(
    tmp_path: Path,
    out_mp3: Path,
    ffmpeg_bin: str,
    *,
    frame_count: int,
    sample_rate: int = 24_000,
    freq_hz: float = 440.0,
) -> audio.EncodedAudio:
    wav_path = tmp_path / f"src_{out_mp3.stem}_{time.monotonic_ns()}.wav"
    _write_wav(wav_path, sample_rate=sample_rate, frame_count=frame_count, freq_hz=freq_hz)
    return audio.encode_chapter([wav_path], out_mp3, ffmpeg=ffmpeg_bin)


def _seed_fake_mp3_project(
    lib_dir: Path,
    slug: str,
    *,
    title: str = "Truyện Thử Nghiệm",
    volumes_spec: list[list[tuple[str, str, bool]]] | None = None,
    language: str = TARGET,
    merged_scopes: tuple[str, ...] = ("all",),
    keep_chapter_files: bool = True,
    epub_titles: dict[int, str] | None = None,
) -> tuple[Path, list[int]]:
    root = lib_dir / slug
    specs = volumes_spec or [[("Chương 1", "Nội dung chương một.", True), ("Chương 2", "Nội dung chương hai.", True)]]
    with Project(root, create=True) as proj:
        proj.set_setting("project_title", title)
        proj.set_setting("target_language", language)
        for v_idx, ch_list in enumerate(specs, 1):
            src = lib_dir / f"{slug}_v{v_idx}.txt"
            if epub_titles and v_idx in epub_titles:
                src = src.with_suffix(".epub")
                src.write_bytes(build_epub_bytes(epub_titles[v_idx], [(name, text) for name, text, _ in ch_list]))
            else:
                src.write_text("\n".join(text for _, text, _ in ch_list), encoding="utf-8")
            drafts = [DraftChapter(ch_title, ch_text) for ch_title, ch_text, _ in ch_list]
            proj.append_volume(src, drafts)
            all_ch = proj.chapters()
            vol_ch = [c for c in all_ch if c.volume_id == v_idx]
            for ch, (_ch_title, ch_text, is_inc) in zip(vol_ch, ch_list):
                if not is_inc:
                    proj.set_chapter_included(ch.id, False)
                    continue
                if not ch_text.strip():
                    continue
                with proj.script_transaction():
                    proj.apply_analysis(
                        ch.id,
                        0,
                        len(ch.text),
                        [AnalysisSpan(0, len(ch.text), "narrator", "")],
                        [],
                        {},
                    )
                    proj.db.execute(
                        "UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR', emotion='neutral' WHERE chapter=?",
                        (ch.id,),
                    )
                    spans = proj.spans(ch.id)
                    proj.save_generated(ch.id, language, {s.id: f"Dịch {ch.id}" for s in spans})
                    proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "analyze", "", "done"))
                    proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "translate", language, "done"))
                    fp = f"fp-{language}-{ch.id}"
                    proj.db.execute("INSERT OR REPLACE INTO audio VALUES (?,?,?,1)", (ch.id, language, fp))
                ch_path = proj.audio_path(ch.id, language)
                ch_path.parent.mkdir(parents=True, exist_ok=True)
                ch_path.write_bytes(b"ID3" + (f"ch-{ch.id}-".encode("ascii") * 64))
                st = ch_path.stat()
                proj.save_chapter_audio_index(
                    ch.id,
                    language,
                    audio_fingerprint=fp,
                    file_size=st.st_size,
                    file_mtime_ns=st.st_mtime_ns,
                    sample_rate=24_000,
                    frame_count=24_000 * ch.id,
                    peaks=b"\x20" * 16,
                    cues=[],
                )

        included = [c for c in proj.chapters() if c.included and c.text.strip()]
        all_ids = [c.id for c in proj.chapters()]
        for scope in merged_scopes:
            if scope == "all":
                scope_chs = included
                filename = "toan-bo.mp3"
            else:
                vid = int(scope)
                scope_chs = [c for c in included if c.volume_id == vid]
                filename = f"tap-{vid:04d}.mp3"
            merged_path = proj.audio_path(scope_chs[0].id, language).with_name(filename)
            merged_path.parent.mkdir(parents=True, exist_ok=True)
            merged_path.write_bytes(b"ID3" + (f"merged-{language}-{scope}-".encode("ascii") * 256))
            mst = merged_path.stat()
            receipt = {
                "chapters": [[c.id, f"fp-{language}-{c.id}"] for c in scope_chs],
                "file": [mst.st_size, mst.st_mtime_ns],
            }
            proj.set_setting(f"audio_export:{language}:{scope}", json.dumps(receipt))

        if not keep_chapter_files:
            for ch in included:
                proj.audio_path(ch.id, language).unlink(missing_ok=True)

        return root, all_ids


def _install_fake_m4b_writer(monkeypatch: pytest.MonkeyPatch, writer_fn: Callable[..., Any]) -> None:
    monkeypatch.setattr(m4b, "write_m4b", writer_fn)


def _mock_packet_duration(monkeypatch: pytest.MonkeyPatch, duration: Fraction = Fraction(1)) -> None:
    def measure(_source: Any, *, ffmpeg: str = "ffmpeg") -> Fraction:
        return duration

    monkeypatch.setattr(mp3_timing, "mp3_packet_duration", measure)


def _stub_writer(data: bytes) -> Callable[..., None]:
    def write(_source: Path, dest: Path, **_kwargs: Any) -> None:
        dest.write_bytes(data)

    return write


def _get_detail(server: WebServer, project_id: str, query: str = "") -> dict[str, Any]:
    st, _, raw = _http(server, "GET", f"/api/projects/{project_id}{query}")
    assert st == 200, raw.decode("utf-8", errors="replace")
    return json.loads(raw.decode("utf-8"))


def test_m4b_real_ffmpeg_packet_boundaries_omitted_chapters_and_native_download(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    ffmpeg_bin = shutil.which("ffmpeg")
    ffprobe_bin = shutil.which("ffprobe")
    if not ffmpeg_bin or not ffprobe_bin:
        pytest.skip("FFmpeg/ffprobe required for real MP3 packet boundary test")

    lib_dir = tmp_path / "lib"
    lib_dir.mkdir()
    root = lib_dir / "real-book"
    src = tmp_path / "book.txt"
    src.write_text("C1\nC2\nC3\nC4", encoding="utf-8")

    # Non-packet-aligned 24 kHz WAV frame counts (same family as 13.092417s vs 13.152s):
    # Ch1: 314,218 frames = 13.092417s WAV, 548 MP3 packets = 13.152s (13152 ms)
    # Ch3: 175,930 frames = 7.330417s WAV, 308 MP3 packets = 7.392s (7392 ms)
    # Ch2 is omitted (included=0), Ch4 has empty text -> both omitted from merged MP3 & M4B TOC.
    with Project(root, create=True) as proj:
        proj.set_setting("project_title", "Ngọn Hải Đăng")
        proj.set_setting("target_language", TARGET)
        proj.append_volume(
            src,
            [
                DraftChapter("Chương 1: Khởi đầu", "Nội dung chương 1."),
                DraftChapter("Chương 2: Bị bỏ qua", "Nội dung bị ẩn."),
                DraftChapter("Chương 3: Biển đêm", "Nội dung chương 3."),
                DraftChapter("Chương 4: Rỗng", "   \n  "),
            ],
        )
        proj.set_chapter_included(2, False)
        chs = {c.id: c for c in proj.chapters()}
        for cid, nframes, freq in ((1, 314_218, 330.0), (3, 175_930, 440.0),):
            ch = chs[cid]
            with proj.script_transaction():
                proj.apply_analysis(ch.id, 0, len(ch.text), [AnalysisSpan(0, len(ch.text), "narrator", "")], [], {})
                proj.db.execute(
                    "UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR', emotion='neutral' WHERE chapter=?",
                    (ch.id,),
                )
                spans = proj.spans(ch.id)
                proj.save_generated(ch.id, TARGET, {s.id: f"Bản dịch {cid}" for s in spans})
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "analyze", "", "done"))
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "translate", TARGET, "done"))

            enc = _make_real_mp3(
                tmp_path,
                proj.audio_path(cid, TARGET),
                ffmpeg_bin,
                frame_count=nframes,
                sample_rate=24_000,
                freq_hz=freq,
            )
            proj.save_chapter_audio_index(
                cid,
                TARGET,
                audio_fingerprint=f"fp-{cid}",
                file_size=int(enc.file_size or 0),
                file_mtime_ns=int(enc.file_mtime_ns or 0),
                sample_rate=enc.sample_rate,
                frame_count=enc.frame_count,
                peaks=enc.peaks,
                cues=[],
                file_sha256=enc.file_sha256,
            )

        # Also add Ch5 (valid included) so we verify Ch1 + Ch3 cumulative packet timing!
        src2 = tmp_path / "vol2.txt"
        src2.write_text("C5", encoding="utf-8")
        proj.append_volume(src2, [DraftChapter("Chương 5: Bình minh", "Nội dung chương 5.")])
        ch5 = [c for c in proj.chapters() if c.id == 5][0]
        with proj.script_transaction():
            proj.apply_analysis(ch5.id, 0, len(ch5.text), [AnalysisSpan(0, len(ch5.text), "narrator", "")], [], {})
            proj.db.execute(
                "UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR', emotion='neutral' WHERE chapter=?",
                (ch5.id,),
            )
            spans5 = proj.spans(ch5.id)
            proj.save_generated(ch5.id, TARGET, {s.id: "Bản dịch 5" for s in spans5})
            proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch5.id, "analyze", "", "done"))
            proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch5.id, "translate", TARGET, "done"))
        enc5 = _make_real_mp3(
            tmp_path,
            proj.audio_path(5, TARGET),
            ffmpeg_bin,
            frame_count=48_000,
            sample_rate=24_000,
            freq_hz=550.0,
        )
        proj.save_chapter_audio_index(
            5,
            TARGET,
            audio_fingerprint="fp-5",
            file_size=int(enc5.file_size or 0),
            file_mtime_ns=int(enc5.file_mtime_ns or 0),
            sample_rate=enc5.sample_rate,
            frame_count=enc5.frame_count,
            peaks=enc5.peaks,
            cues=[],
            file_sha256=enc5.file_sha256,
        )

        merged_path = proj.audio_path(1, TARGET).with_name("toan-bo.mp3")
        merged_info = audio.merge_chapters(
            [proj.audio_path(1, TARGET), proj.audio_path(3, TARGET), proj.audio_path(5, TARGET)],
            merged_path,
            ffmpeg=ffmpeg_bin,
        )
        receipt = {
            "chapters": [[1, "fp-1"], [3, "fp-3"], [5, "fp-5"]],
            "file": [merged_info.file_size, merged_info.file_mtime_ns],
            "sha256": merged_info.sha256,
        }
        proj.set_setting(f"audio_export:{TARGET}:all", json.dumps(receipt))
        expected_c1_ms = int(round(mp3_timing.mp3_packet_duration(proj.audio_path(1, TARGET), ffmpeg=ffmpeg_bin) * 1000))
        expected_c3_ms = int(
            round(
                (
                    mp3_timing.mp3_packet_duration(proj.audio_path(1, TARGET), ffmpeg=ffmpeg_bin)
                    + mp3_timing.mp3_packet_duration(proj.audio_path(3, TARGET), ffmpeg=ffmpeg_bin)
                )
                * 1000
            )
        )
        assert expected_c1_ms == 13_152
        assert expected_c3_ms == 20_544

    captured: list[dict[str, Any]] = []

    def _fake_write_m4b(
        source: Path,
        destination: Path,
        *,
        chapters: list[tuple[str, int]],
        title: str,
        author: str,
        narrator: str,
        language: str,
        cover: Path | None,
        allow_invalid_cover: bool,
        ffmpeg: str,
    ) -> None:
        assert source.is_file()
        # Source is a staged copy, never the live merged file in the project directory.
        assert source.resolve() != (root / "audio" / "vi" / "toan-bo.mp3").resolve()
        assert source.read_bytes() == (root / "audio" / "vi" / "toan-bo.mp3").read_bytes()
        # Destination on disk uses fixed safe filename 'book.m4b' even when title is a Windows device name.
        assert destination.name == "book.m4b"
        assert not allow_invalid_cover
        assert cover is not None and cover.is_file()
        captured.append(
            {
                "chapters": list(chapters),
                "title": title,
                "author": author,
                "narrator": narrator,
                "language": language,
                "cover_bytes": cover.read_bytes(),
                "ffmpeg": ffmpeg,
                "staging_dir": source.parent,
            }
        )
        destination.write_bytes(b"\x00\x00\x00\x1cftypM4B " + b"m4b-payload-" * 128)

    _install_fake_m4b_writer(monkeypatch, _fake_write_m4b)

    svc = WebService(lib_dir, machine=_FakeMachine(), which_fn=lambda name: ffmpeg_bin if name == "ffmpeg" else None)
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    with _running_server(server):
        det = _get_detail(server, "real-book", "?volume_id=all")
        rev = det["merged_audio"]["audio_revision"]
        png_cover = b"\x89PNG\r\n\x1a\n" + b"\x00\x00\x00\rIHDR" + b"fake-png-body"
        ct, body = _encode_multipart(
            [
                ("title", b"CON", None, None),
                ("author", "Tác giả A".encode("utf-8"), None, None),
                ("narrator", "Giọng đọc B".encode("utf-8"), None, None),
                ("cover", png_cover, "cover.png", "image/png"),
            ]
        )
        st, hdrs, raw = _http(
            server,
            "POST",
            f"/api/projects/real-book/audio/m4b?volume_id=all&language=vi&run=1&rev={rev}",
            body=body,
            headers={"Content-Type": ct},
            auth=True,
        )
        assert st == 200, raw.decode("utf-8", errors="replace")
        assert hdrs["cache-control"] == "no-store"
        resp_json = json.loads(raw.decode("utf-8"))
        download_url = resp_json["download_url"]
        assert download_url.startswith("/api/projects/real-book/audio/m4b/downloads/")
        assert len(captured) == 1
        assert captured[0]["chapters"] == [
            ("Chương 1: Khởi đầu", 13152 * 0),
            ("Chương 3: Biển đêm", 13152),
            ("Chương 5: Bình minh", 20544),
        ]
        assert captured[0]["title"] == "CON"
        assert captured[0]["author"] == "Tác giả A"
        assert captured[0]["narrator"] == "Giọng đọc B"
        assert captured[0]["language"] == TARGET
        assert captured[0]["cover_bytes"] == png_cover
        assert captured[0]["ffmpeg"] == ffmpeg_bin
        # Staging temp directory must be cleaned up immediately after POST finishes.
        assert not captured[0]["staging_dir"].exists()

        # Native streaming GET/HEAD + Range 206/416 without CSRF header
        st_head, h_head, b_head = _http(server, "HEAD", download_url)
        assert st_head == 200
        assert b_head == b""
        assert h_head["content-type"] == "audio/mp4"
        assert h_head["accept-ranges"] == "bytes"
        assert "attachment;" in h_head["content-disposition"]
        assert "CON-toan-bo.m4b" in h_head["content-disposition"]
        total_len = int(h_head["content-length"])
        assert total_len > 100

        st_rng, h_rng, b_rng = _http(server, "GET", download_url, headers={"Range": "bytes=0-31"})
        assert st_rng == 206
        assert h_rng["content-range"] == f"bytes 0-31/{total_len}"
        assert len(b_rng) == 32

        st_bad_rng, h_bad_rng, _ = _http(server, "GET", download_url, headers={"Range": f"bytes={total_len + 10}-"})
        assert st_bad_rng == 416
        assert h_bad_rng["content-range"] == f"bytes */{total_len}"

        st_get, _, b_get = _http(server, "GET", download_url)
        assert st_get == 200
        assert len(b_get) == total_len
        assert b_get[:32] == b_rng


def test_m4b_defaults_title_edition_and_volume_scope(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    lib_dir = tmp_path / "lib"
    lib_dir.mkdir()
    _seed_fake_mp3_project(
        lib_dir,
        "multi-ed",
        title="Truyện Song Ngữ",
        epub_titles={2: "Tên tập hai từ EPUB"},
        volumes_spec=[
            [("Ch 1", "One.", True), ("Ch 2", "Two.", True)],
            [("Ch 3", "Three.", True)],
        ],
        language="en",
        merged_scopes=("1", "2", "all"),
    )
    _mock_packet_duration(monkeypatch, Fraction(5, 2))
    calls: list[dict[str, Any]] = []

    def _fake_write(source: Path, dest: Path, **kwargs: Any) -> None:
        calls.append(dict(kwargs))
        dest.write_bytes(b"\x00\x00\x00\x1cftypM4B test")

    _install_fake_m4b_writer(monkeypatch, _fake_write)

    svc = WebService(lib_dir, machine=_FakeMachine(), which_fn=lambda _: "custom-ffmpeg")
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    with _running_server(server):
        # Empty multipart form (only boundary, or blank title) defaults title to project_title and omits cover
        ct, body = _encode_multipart([("title", b"   ", None, None)])
        det = _get_detail(server, "multi-ed", "?volume_id=1")
        rev = det["merged_audio"]["audio_revision"]
        st, _, raw = _http(
            server,
            "POST",
            f"/api/projects/multi-ed/audio/m4b?volume_id=1&language=en&run=1&rev={rev}",
            body=body,
            headers={"Content-Type": ct},
            auth=True,
        )
        assert st == 200, raw.decode("utf-8", errors="replace")
        dl_url = json.loads(raw.decode("utf-8"))["download_url"]
        assert calls[0]["title"] == "Truyện Song Ngữ"
        assert calls[0]["author"] == ""
        assert calls[0]["narrator"] == ""
        assert calls[0]["language"] == "en"
        assert calls[0]["cover"] is None
        assert calls[0]["ffmpeg"] == "custom-ffmpeg"
        assert calls[0]["chapters"] == [("Ch 1", 0), ("Ch 2", 2500)]

        st_dl, h_dl, _ = _http(server, "HEAD", dl_url)
        assert st_dl == 200
        assert "-en-tap-0001.m4b" in h_dl["content-disposition"]

        for scope, expected in [("2", "Tên tập hai từ EPUB"), ("all", "Truyện Song Ngữ")]:
            detail = _get_detail(server, "multi-ed", f"?volume_id={scope}")
            revision = detail["merged_audio"]["audio_revision"]
            status, _, response = _http(server, "POST", f"/api/projects/multi-ed/audio/m4b?volume_id={scope}&language=en&run=1&rev={revision}",
                                        body=body, headers={"Content-Type": ct}, auth=True)
            assert status == 200, response
            assert calls[-1]["title"] == expected
            assert calls[-1]["cover"] is None


def test_m4b_rejects_merged_only_multichapter_but_allows_single_chapter(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    lib_dir = tmp_path / "lib"
    lib_dir.mkdir()
    _seed_fake_mp3_project(
        lib_dir,
        "legacy-multi",
        volumes_spec=[[("C1", "One", True), ("C2", "Two", True)]],
        keep_chapter_files=False,
    )
    _seed_fake_mp3_project(
        lib_dir,
        "legacy-single",
        volumes_spec=[[("C1", "Only one", True)]],
        keep_chapter_files=False,
    )
    _install_fake_m4b_writer(
        monkeypatch,
        _stub_writer(b"\x00\x00\x00\x1cftypM4B single"),
    )

    svc = WebService(lib_dir, machine=_FakeMachine(), which_fn=lambda _: "ffmpeg")
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    with _running_server(server):
        ct, body = _encode_multipart([("author", b"Author", None, None)])

        # Multi-chapter merged-only MUST fail cleanly with 409 even though chapter_audio_index exists!
        st_multi, _, raw_multi = _http(
            server,
            "POST",
            "/api/projects/legacy-multi/audio/m4b?volume_id=all",
            body=body,
            headers={"Content-Type": ct},
            auth=True,
            locale="en",
        )
        assert st_multi == 409
        err_multi = json.loads(raw_multi.decode("utf-8"))
        assert err_multi["code"] == "missing_chapter_boundaries"
        assert "chapter" in err_multi["error"].lower()

        # Single-chapter merged-only starts at 0 and succeeds cleanly.
        st_one, _, raw_one = _http(
            server,
            "POST",
            "/api/projects/legacy-single/audio/m4b?volume_id=all",
            body=body,
            headers={"Content-Type": ct},
            auth=True,
        )
        assert st_one == 200
        dl_url = json.loads(raw_one.decode("utf-8"))["download_url"]
        st_dl, _, b_dl = _http(server, "GET", dl_url)
        assert st_dl == 200 and b"ftypM4B" in b_dl


def test_m4b_pinning_stale_run_stale_revision_and_stale_merged(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    lib_dir = tmp_path / "lib"
    lib_dir.mkdir()
    root, _ = _seed_fake_mp3_project(lib_dir, "pinned-book")
    _mock_packet_duration(monkeypatch)
    _install_fake_m4b_writer(
        monkeypatch,
        _stub_writer(b"\x00\x00\x00\x1cftypM4B ok"),
    )

    svc = WebService(lib_dir, machine=_FakeMachine(), which_fn=lambda _: "ffmpeg")
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    with _running_server(server):
        det1 = _get_detail(server, "pinned-book")
        rev1 = det1["merged_audio"]["audio_revision"]
        ct, body = _encode_multipart([("title", b"Book", None, None)])

        # Wrong rev -> 409 stale_revision
        st_bad_rev, _, raw_bad_rev = _http(
            server,
            "POST",
            "/api/projects/pinned-book/audio/m4b?run=1&rev=wrong-rev",
            body=body,
            headers={"Content-Type": ct},
            auth=True,
        )
        assert st_bad_rev == 409
        assert json.loads(raw_bad_rev.decode("utf-8"))["code"] == "stale_revision"

        # New run -> old run=1 pin returns 409 stale_run
        with Project(root, create=False) as proj:
            project_runs.new_run(proj)
        st_stale_run, _, raw_stale_run = _http(
            server,
            "POST",
            f"/api/projects/pinned-book/audio/m4b?run=1&rev={rev1}",
            body=body,
            headers={"Content-Type": ct},
            auth=True,
        )
        assert st_stale_run == 409
        assert json.loads(raw_stale_run.decode("utf-8"))["code"] == "stale_run"

        # Switch back to run 1, invalidate chapter 1 -> merged MP3 no longer current -> 404
        st_sel, _, _ = _http(
            server,
            "POST",
            "/api/projects/pinned-book/runs/select",
            body=json.dumps({"run_number": 1}).encode("utf-8"),
            headers={"Content-Type": "application/json"},
            auth=True,
        )
        assert st_sel == 200
        with Project(root, create=False) as proj:
            proj.invalidate_audio_exports(1, TARGET)
        st_inv, _, raw_inv = _http(
            server,
            "POST",
            f"/api/projects/pinned-book/audio/m4b?run=1&rev={rev1}",
            body=body,
            headers={"Content-Type": ct},
            auth=True,
        )
        assert st_inv == 404
        assert json.loads(raw_inv.decode("utf-8"))["code"] == "merged_audio_not_available"


def test_m4b_csrf_and_input_validation_and_corrupt_cover_4xx(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    lib_dir = tmp_path / "lib"
    lib_dir.mkdir()
    _seed_fake_mp3_project(lib_dir, "val-book")
    _mock_packet_duration(monkeypatch)
    _install_fake_m4b_writer(
        monkeypatch,
        _stub_writer(b"\x00\x00\x00\x1cftypM4B ok"),
    )

    svc = WebService(lib_dir, machine=_FakeMachine(), which_fn=lambda _: "ffmpeg")
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    with _running_server(server):
        ct, body = _encode_multipart([("title", b"Valid", None, None)])

        # Missing CSRF -> 403
        st_nocsrf, _, _ = _http(
            server,
            "POST",
            "/api/projects/val-book/audio/m4b",
            body=body,
            headers={"Content-Type": ct},
            auth=False,
        )
        assert st_nocsrf == 403

        # Wrong Content-Type -> 400
        st_json, _, raw_json = _http(
            server,
            "POST",
            "/api/projects/val-book/audio/m4b",
            body=b"{}",
            headers={"Content-Type": "application/json"},
            auth=True,
        )
        assert st_json == 400
        assert json.loads(raw_json.decode("utf-8"))["code"] == "invalid_multipart"

        # Unexpected / duplicate / control-char / invalid cover
        bad_cases: list[tuple[list[tuple[str, bytes, str | None, str | None]], int, str]] = [
            ([("extra", b"1", None, None)], 400, "unexpected_field"),
            ([("title", b"A", None, None), ("title", b"B", None, None)], 400, "duplicate_field"),
            ([("author", b"Bad\nLine", None, None)], 400, "invalid_author"),
            ([("cover", b"", "empty.png", "image/png")], 400, "invalid_cover"),
            ([("cover", b"GIF89a...", "bad.gif", "image/gif")], 400, "invalid_cover"),
            ([("cover", b"\x89PNG\r\n\x1a\nxxxx", "bad.png", "image/jpeg")], 400, "invalid_cover"),
            (
                [("cover", b"\xff\xd8\xff\xe0" + b"a" * MAX_M4B_COVER_BYTES, "big.jpg", "image/jpeg")],
                413,
                "payload_too_large",
            ),
        ]
        for parts, exp_status, exp_code in bad_cases:
            bad_ct, bad_body = _encode_multipart(parts)
            st_b, _, raw_b = _http(
                server,
                "POST",
                "/api/projects/val-book/audio/m4b",
                body=bad_body,
                headers={"Content-Type": bad_ct},
                auth=True,
            )
            assert st_b == exp_status, (parts[0][0], st_b, raw_b)
            assert json.loads(raw_b.decode("utf-8"))["code"] == exp_code

        # InvalidCoverError from writer -> 400 invalid_cover; generic ValueError -> 400 invalid_m4b_export
        def _corrupt_cover_writer(src: Path, dest: Path, **kw: Any) -> None:
            raise m4b.InvalidCoverError("bad image")

        _install_fake_m4b_writer(monkeypatch, _corrupt_cover_writer)
        c_ct, c_body = _encode_multipart([("cover", b"\x89PNG\r\n\x1a\ntruncated", "bad.png", "image/png")])
        st_corrupt, _, raw_corrupt = _http(
            server,
            "POST",
            "/api/projects/val-book/audio/m4b",
            body=c_body,
            headers={"Content-Type": c_ct},
            auth=True,
        )
        assert st_corrupt == 400
        assert json.loads(raw_corrupt.decode("utf-8"))["code"] == "invalid_cover"

        def _bad_timing_writer(src: Path, dest: Path, **kw: Any) -> None:
            raise ValueError("invalid chapter timing")

        _install_fake_m4b_writer(monkeypatch, _bad_timing_writer)
        st_val_err, _, raw_val_err = _http(
            server,
            "POST",
            "/api/projects/val-book/audio/m4b",
            body=body,
            headers={"Content-Type": ct},
            auth=True,
        )
        assert st_val_err == 400
        assert json.loads(raw_val_err.decode("utf-8"))["code"] == "invalid_m4b_export"

        # ValueError from writer -> 400 (never 500); valid JPEG cover works with chunked encoding
        _install_fake_m4b_writer(
            monkeypatch,
            _stub_writer(b"\x00\x00\x00\x1cftypM4B jpeg"),
        )
        jpg_ct, jpg_body = _encode_multipart([("cover", b"\xff\xd8\xff\xe0fake-jpeg-bytes", "cover.jpg", "image/jpeg")])
        chunked_payload = f"{len(jpg_body):x}\r\n".encode("ascii") + jpg_body + b"\r\n0\r\n\r\n"
        st_chunked, _, raw_chunked = _http(
            server,
            "POST",
            "/api/projects/val-book/audio/m4b",
            body=chunked_payload,
            headers={"Content-Type": jpg_ct, "Transfer-Encoding": "chunked"},
            auth=True,
        )
        assert st_chunked == 200, raw_chunked.decode("utf-8", errors="replace")
        assert "download_url" in json.loads(raw_chunked.decode("utf-8"))

        # Invalid query parameters -> 400
        for bad_q in ("?volume_id=0", "?volume_id=1&volume_id=2", "?language=original", "?run=abc", "?rev=%20"):
            st_q, _, _ = _http(
                server,
                "POST",
                f"/api/projects/val-book/audio/m4b{bad_q}",
                body=body,
                headers={"Content-Type": ct},
                auth=True,
            )
            assert st_q == 400, bad_q


def test_m4b_missing_ffmpeg_ffprobe_and_timeout(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    lib_dir = tmp_path / "lib"
    lib_dir.mkdir()
    _seed_fake_mp3_project(lib_dir, "tools-book")
    _install_fake_m4b_writer(
        monkeypatch,
        _stub_writer(b"\x00\x00\x00\x1cftypM4B ok"),
    )

    # 1) Missing ffmpeg
    svc_no_ff = WebService(lib_dir, machine=_FakeMachine(), which_fn=lambda _: None)
    srv_no_ff = create_server(library_dir=lib_dir, port=0, service=svc_no_ff)
    ct, body = _encode_multipart([("title", b"Test", None, None)])
    with _running_server(srv_no_ff):
        st, _, raw = _http(
            srv_no_ff,
            "POST",
            "/api/projects/tools-book/audio/m4b",
            body=body,
            headers={"Content-Type": ct},
            auth=True,
        )
        assert st == 422
        assert json.loads(raw.decode("utf-8"))["code"] == "ffmpeg_unavailable"

    # 2) Missing ffprobe
    def _missing_ffprobe(_src: Any, *, ffmpeg: str = "ffmpeg") -> Fraction:
        raise FileNotFoundError(2, "No such file or directory", "ffprobe")

    monkeypatch.setattr(mp3_timing, "mp3_packet_duration", _missing_ffprobe)
    svc = WebService(lib_dir, machine=_FakeMachine(), which_fn=lambda _: "ffmpeg")
    srv = create_server(library_dir=lib_dir, port=0, service=svc)
    with _running_server(srv):
        st_fp, _, raw_fp = _http(
            srv,
            "POST",
            "/api/projects/tools-book/audio/m4b",
            body=body,
            headers={"Content-Type": ct},
            auth=True,
            locale="en",
        )
        assert st_fp == 422
        err_fp = json.loads(raw_fp.decode("utf-8"))
        assert err_fp["code"] == "ffprobe_unavailable"
        assert "ffprobe" in err_fp["error"].lower()

        # 3) Timeout during chapter probing -> 504
        def _timeout_probe(_src: Any, *, ffmpeg: str = "ffmpeg") -> Fraction:
            raise subprocess.TimeoutExpired(["ffprobe"], 180)

        monkeypatch.setattr(mp3_timing, "mp3_packet_duration", _timeout_probe)
        st_to, _, raw_to = _http(
            srv,
            "POST",
            "/api/projects/tools-book/audio/m4b",
            body=body,
            headers={"Content-Type": ct},
            auth=True,
        )
        assert st_to == 504
        assert json.loads(raw_to.decode("utf-8"))["code"] == "m4b_export_timeout"


def test_m4b_download_isolation_purge_ttl_capacity_and_inflight_cleanup(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    lib_dir = tmp_path / "lib"
    lib_dir.mkdir()
    _seed_fake_mp3_project(lib_dir, "proj-a")
    _seed_fake_mp3_project(lib_dir, "proj-b")
    _mock_packet_duration(monkeypatch)
    _install_fake_m4b_writer(
        monkeypatch,
        _stub_writer(b"\x00\x00\x00\x1cftypM4B " + b"x" * 64_000),
    )

    svc = WebService(
        lib_dir,
        machine=_FakeMachine(),
        which_fn=lambda _: "ffmpeg",
        m4b_download_ttl_seconds=0.35,
        max_m4b_downloads=2,
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    with _running_server(server):
        ct, body = _encode_multipart([("title", b"Book A", None, None)])

        # 1) Create download on proj-a -> rejected on proj-b and traversal tokens
        st1, _, raw1 = _http(
            server,
            "POST",
            "/api/projects/proj-a/audio/m4b",
            body=body,
            headers={"Content-Type": ct},
            auth=True,
        )
        assert st1 == 200
        m4b_base_dir = svc._m4b_store.base_dir  # pyright: ignore[reportPrivateUsage]
        dl_a1 = json.loads(raw1.decode("utf-8"))["download_url"]
        token_a1 = dl_a1.rsplit("/", 1)[-1]

        st_cross, _, _ = _http(server, "GET", f"/api/projects/proj-b/audio/m4b/downloads/{token_a1}")
        assert st_cross == 404
        st_trav, _, _ = _http(server, "GET", "/api/projects/proj-a/audio/m4b/downloads/..%2Fsecret")
        assert st_trav == 404

        # 2) While dl_a1 is actively being read (open HTTP socket), TTL expires AND 2 more downloads arrive (max=2).
        # Active stream must finish cleanly without FileNotFoundError, and its slot dir must clean up right after closing!
        sock = socket.create_connection(("127.0.0.1", server.server_port), timeout=10)
        try:
            req_bytes = (
                f"GET {dl_a1} HTTP/1.1\r\n"
                f"Host: 127.0.0.1:{server.server_port}\r\n"
                "Connection: close\r\n\r\n"
            ).encode("ascii")
            sock.sendall(req_bytes)
            first_chunk = sock.recv(512)
            assert b"200 OK" in first_chunk

            # Wait past TTL and trigger capacity eviction via 2 more exports on proj-b
            time.sleep(0.45)
            for _ in range(2):
                st_b, _, _ = _http(
                    server,
                    "POST",
                    "/api/projects/proj-b/audio/m4b",
                    body=body,
                    headers={"Content-Type": ct},
                    auth=True,
                )
                assert st_b == 200

            # Finish reading the active stream -> all bytes intact!
            rest = bytearray(first_chunk)
            while True:
                more = sock.recv(8192)
                if not more:
                    break
                rest.extend(more)
            assert b"ftypM4B" in rest
            assert rest.endswith(b"x" * 1024)
        finally:
            sock.close()

        # After TTL expires for remaining proj-b exports, disk directory becomes empty
        time.sleep(0.5)
        svc._m4b_store.cleanup_expired()  # pyright: ignore[reportPrivateUsage]
        assert list(m4b_base_dir.iterdir()) == []

        # 3) Deleting proj-a purges its newly generated download immediately
        st_a2, _, raw_a2 = _http(
            server,
            "POST",
            "/api/projects/proj-a/audio/m4b",
            body=body,
            headers={"Content-Type": ct},
            auth=True,
        )
        assert st_a2 == 200
        dl_a2 = json.loads(raw_a2.decode("utf-8"))["download_url"]
        assert len(list(m4b_base_dir.iterdir())) == 1
        st_del, _, _ = _http(server, "DELETE", "/api/projects/proj-a", auth=True)
        assert st_del == 200
        assert list(m4b_base_dir.iterdir()) == []
        st_after_del, _, _ = _http(server, "GET", dl_a2)
        assert st_after_del == 404

    # After server_close(), temp root is completely cleaned up
    assert not m4b_base_dir.exists()


def test_m4b_nonblocking_event_loop_and_bounded_concurrency(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    lib_dir = tmp_path / "lib"
    lib_dir.mkdir()
    _seed_fake_mp3_project(lib_dir, "conc-book")
    _mock_packet_duration(monkeypatch)

    entered_count = 0
    active_count = 0
    max_active_seen = 0
    lock = threading.Lock()
    two_active = threading.Event()
    release_writers = threading.Event()

    def _blocking_write(src: Path, dest: Path, **kw: Any) -> None:
        nonlocal entered_count, active_count, max_active_seen
        with lock:
            entered_count += 1
            active_count += 1
            max_active_seen = max(max_active_seen, active_count)
            if active_count >= 2:
                two_active.set()
        try:
            release_writers.wait(timeout=10.0)
            dest.write_bytes(b"\x00\x00\x00\x1cftypM4B concurrent")
        finally:
            with lock:
                active_count -= 1

    _install_fake_m4b_writer(monkeypatch, _blocking_write)
    svc = WebService(
        lib_dir,
        machine=_FakeMachine(),
        which_fn=lambda _: "ffmpeg",
        max_m4b_concurrency=2,
    )
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    with _running_server(server):
        ct, body = _encode_multipart([("title", b"Conc", None, None)])
        results: list[int] = []

        def _worker() -> None:
            st, _, _ = _http(
                server,
                "POST",
                "/api/projects/conc-book/audio/m4b",
                body=body,
                headers={"Content-Type": ct},
                auth=True,
            )
            results.append(st)

        threads = [threading.Thread(target=_worker, daemon=True) for _ in range(3)]
        for t in threads:
            t.start()

        try:
            assert two_active.wait(timeout=5.0)
            # Event loop remains responsive while 2 exports are blocked and 3rd waits on semaphore
            t0 = time.monotonic()
            st_list, _, _ = _http(server, "GET", "/api/projects")
            elapsed = time.monotonic() - t0
            assert st_list == 200
            assert elapsed < 1.0
            assert max_active_seen == 2
        finally:
            release_writers.set()
            for t in threads:
                t.join(timeout=5.0)

        assert results == [200, 200, 200]
        assert max_active_seen == 2


def test_m4b_real_end_to_end_encode_chapters_cover_and_corrupt_cover_400(tmp_path: Path) -> None:
    ffmpeg_bin = shutil.which("ffmpeg")
    ffprobe_bin = shutil.which("ffprobe")
    if not ffmpeg_bin or not ffprobe_bin:
        pytest.skip("FFmpeg/ffprobe required for real end-to-end M4B test")

    lib_dir = tmp_path / "lib"
    lib_dir.mkdir()
    root = lib_dir / "e2e-m4b"
    src = tmp_path / "e2e.epub"
    embedded_png = subprocess.check_output([
        ffmpeg_bin, "-nostdin", "-v", "error", "-f", "lavfi", "-i", "color=c=green:s=48x96",
        "-frames:v", "1", "-f", "image2pipe", "-vcodec", "png", "pipe:1",
    ])
    src.write_bytes(build_epub_bytes("Hải đăng trong sương", [("Một", "Chương đầu")], cover_png=embedded_png))

    with Project(root, create=True) as proj:
        proj.set_setting("project_title", "Đảo Hải Đăng")
        proj.set_setting("target_language", TARGET)
        proj.append_volume(
            src,
            [
                DraftChapter("Chương 1: Bến Cảng", "Nội dung một."),
                DraftChapter("Chương 2: Bị Ẩn", "Bị bỏ qua."),
                DraftChapter("Chương 3: Đêm Sương", "Nội dung ba."),
            ],
        )
        proj.set_chapter_included(2, False)
        src2 = tmp_path / "e2e_v2.txt"
        src2.write_text("C4", encoding="utf-8")
        proj.append_volume(src2, [DraftChapter("Chương 4: Bình Minh", "Nội dung bốn.")])

        chs = {c.id: c for c in proj.chapters()}
        for cid, nframes, freq in ((1, 314_218, 330.0), (3, 175_930, 440.0), (4, 48_000, 550.0)):
            ch = chs[cid]
            with proj.script_transaction():
                proj.apply_analysis(ch.id, 0, len(ch.text), [AnalysisSpan(0, len(ch.text), "narrator", "")], [], {})
                proj.db.execute(
                    "UPDATE spans SET segment_type='narration', speaker_id='SYS_NARRATOR', emotion='neutral' WHERE chapter=?",
                    (ch.id,),
                )
                spans = proj.spans(ch.id)
                proj.save_generated(ch.id, TARGET, {s.id: f"Bản dịch {cid}" for s in spans})
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "analyze", "", "done"))
                proj.db.execute("INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)", (ch.id, "translate", TARGET, "done"))
            enc = _make_real_mp3(
                tmp_path,
                proj.audio_path(cid, TARGET),
                ffmpeg_bin,
                frame_count=nframes,
                sample_rate=24_000,
                freq_hz=freq,
            )
            proj.save_chapter_audio_index(
                cid,
                TARGET,
                audio_fingerprint=f"fp-{cid}",
                file_size=int(enc.file_size or 0),
                file_mtime_ns=int(enc.file_mtime_ns or 0),
                sample_rate=enc.sample_rate,
                frame_count=enc.frame_count,
                peaks=enc.peaks,
                cues=[],
                file_sha256=enc.file_sha256,
            )

        merged_path = proj.audio_path(1, TARGET).with_name("toan-bo.mp3")
        merged_info = audio.merge_chapters(
            [proj.audio_path(1, TARGET), proj.audio_path(3, TARGET), proj.audio_path(4, TARGET)],
            merged_path,
            ffmpeg=ffmpeg_bin,
        )
        proj.set_setting(
            f"audio_export:{TARGET}:all",
            json.dumps(
                {
                    "chapters": [[1, "fp-1"], [3, "fp-3"], [4, "fp-4"]],
                    "file": [merged_info.file_size, merged_info.file_mtime_ns],
                    "sha256": merged_info.sha256,
                }
            ),
        )

    real_png = subprocess.check_output(
        [
            ffmpeg_bin,
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=navy:s=64x64",
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "pipe:1",
        ]
    )

    svc = WebService(lib_dir, machine=_FakeMachine(), which_fn=lambda name: ffmpeg_bin if name == "ffmpeg" else None)
    server = create_server(library_dir=lib_dir, port=0, service=svc)
    with _running_server(server):
        det = _get_detail(server, "e2e-m4b", "?volume_id=all")
        assert [v["m4b_title"] for v in det["volumes"]] == ["Hải đăng trong sương", ""]
        rev = det["merged_audio"]["audio_revision"]
        auto_ct, auto_body = _encode_multipart([("title", b"", None, None)])
        status, _, reply = _http(server, "POST", f"/api/projects/e2e-m4b/audio/m4b?volume_id=all&run=1&rev={rev}",
                                 body=auto_body, headers={"Content-Type": auto_ct}, auth=True)
        assert status == 200, reply
        status, _, data = _http(server, "GET", json.loads(reply)["download_url"])
        assert status == 200
        auto_m4b = tmp_path / "automatic.m4b"
        auto_m4b.write_bytes(data)
        metadata = json.loads(subprocess.check_output([
            ffprobe_bin, "-v", "error", "-show_format", "-show_streams", "-of", "json", str(auto_m4b),
        ]))
        assert metadata["format"]["tags"]["title"] == "Hải đăng trong sương"
        assert [(s["width"], s["height"]) for s in metadata["streams"] if s["disposition"]["attached_pic"]] == [(48, 96)]

        ct, body = _encode_multipart(
            [
                ("title", "Đảo Hải Đăng (M4B)".encode("utf-8"), None, None),
                ("author", "Nguyễn A".encode("utf-8"), None, None),
                ("narrator", "Trần B".encode("utf-8"), None, None),
                ("cover", real_png, "cover.png", "image/png"),
            ]
        )
        st, _, raw = _http(
            server,
            "POST",
            f"/api/projects/e2e-m4b/audio/m4b?volume_id=all&language=vi&run=1&rev={rev}",
            body=body,
            headers={"Content-Type": ct},
            auth=True,
        )
        assert st == 200, raw.decode("utf-8", errors="replace")
        dl_url = json.loads(raw.decode("utf-8"))["download_url"]

        st_dl, h_dl, m4b_bytes = _http(server, "GET", dl_url)
        assert st_dl == 200
        assert h_dl["content-type"] == "audio/mp4"
        out_m4b = tmp_path / "downloaded.m4b"
        out_m4b.write_bytes(m4b_bytes)

        probed = json.loads(
            subprocess.check_output(
                [
                    ffprobe_bin,
                    "-v",
                    "error",
                    "-show_chapters",
                    "-show_format",
                    "-show_streams",
                    "-of",
                    "json",
                    str(out_m4b),
                ]
            ).decode("utf-8")
        )
        chapters = probed["chapters"]
        assert [c["tags"]["title"] for c in chapters] == [
            "Chương 1: Bến Cảng",
            "Chương 3: Đêm Sương",
            "Chương 4: Bình Minh",
        ]
        assert [int(round(float(c["start_time"]) * 1000)) for c in chapters] == [0, 13_152, 20_544]
        fmt_tags = probed["format"]["tags"]
        assert fmt_tags["title"] == "Đảo Hải Đăng (M4B)"
        assert fmt_tags["artist"] == "Nguyễn A"
        assert fmt_tags["composer"] == "Trần B"
        audio_streams = [s for s in probed["streams"] if s["codec_type"] == "audio"]
        assert len(audio_streams) == 1
        assert audio_streams[0]["codec_name"] == "aac"
        assert audio_streams[0]["tags"]["language"] == "vie"
        pic_streams = [
            s
            for s in probed["streams"]
            if s["codec_type"] == "video" and s.get("disposition", {}).get("attached_pic") == 1
        ]
        assert [(s["width"], s["height"]) for s in pic_streams] == [(64, 64)]

        # Corrupt PNG bytes passing magic check -> real write_m4b raises InvalidCoverError -> HTTP 400 invalid_cover
        bad_ct, bad_body = _encode_multipart(
            [("cover", b"\x89PNG\r\n\x1a\ncorrupt-payload", "bad.png", "image/png")]
        )
        st_bad, _, raw_bad = _http(
            server,
            "POST",
            f"/api/projects/e2e-m4b/audio/m4b?volume_id=all&language=vi&run=1&rev={rev}",
            body=bad_body,
            headers={"Content-Type": bad_ct},
            auth=True,
        )
        assert st_bad == 400
        assert json.loads(raw_bad.decode("utf-8"))["code"] == "invalid_cover"
