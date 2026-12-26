"""Cached WAVs must be complete even when the first sample proves audibility."""

from __future__ import annotations

import io
from pathlib import Path
import struct
import sys
import wave

import pytest

from story_audiobook.pipeline import backend


def _wav(data: bytes, *, channels: int = 1, width: int = 2, rate: int = 24_000) -> bytes:
    buf = io.BytesIO()
    with wave.open(buf, "wb") as writer:
        writer.setparams((channels, width, rate, 0, "NONE", "not compressed"))
        writer.writeframes(data)
    return buf.getvalue()


@pytest.mark.skipif(sys.byteorder != "little", reason="The peak shortcut requires little-endian PCM")
@pytest.mark.parametrize("peak", [-32768, -64, 64, 32767])
def test_decisive_peak_avoids_second_pass(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, peak: int) -> None:
    path = tmp_path / "clip.wav"
    path.write_bytes(_wav(struct.pack("<h", peak) + bytes(2 * 65_537), channels=2, rate=44_100))

    def unexpected_rescan(path: Path) -> bool:
        pytest.fail(f"Rescanned {path} after finding a decisive peak")

    monkeypatch.setattr(backend, "wav_has_audible_signal", unexpected_rescan)
    assert backend._usable_cached_clip(path)


@pytest.mark.parametrize(("peak", "index", "samples", "audible"), [
    (0, 0, 65_537, False),
    (-32768, 0, 1, True),
    (31, 0, 1, False),
    (32, 0, 16, True),  # RMS exactly 8
    (-32, 0, 17, False),
    (63, 0, 65_537, False),  # A quiet peak in a long silence needs the global RMS.
    (64, 1, 65_536, True),  # The sparse probe misses the only audible sample.
    (-32768, 65_536, 65_537, True),
])
def test_pcm16_peak_and_rms(tmp_path: Path, peak: int, index: int, samples: int, audible: bool) -> None:
    path = tmp_path / "clip.wav"
    data = bytearray(samples * 2)
    struct.pack_into("<h", data, index * 2, peak)
    path.write_bytes(_wav(bytes(data)))
    assert backend._usable_cached_clip(path) is audible


def test_invalid_wav_and_incomplete_loud_data(tmp_path: Path) -> None:
    path = tmp_path / "clip.wav"
    full_chunk = struct.pack("<h", 32767) + bytes(2 * 65_535)
    wav = _wav(full_chunk + bytes(4))
    huge = bytearray(wav[:48])
    struct.pack_into("<I", huge, 4, 0xFFFFFFFE)
    struct.pack_into("<I", huge, 40, 0xFFFFFFD8)
    for invalid in (
        b"RIFF\x04\x00\x00\x00WAVE",
        b"RIFF\xf0\x00\x00\x00WAVEJUNK\xff\xff\xff\xff",  # Chunk extends beyond RIFF.
        _wav(b""), wav[:-1], wav[:-2], wav[:-4], huge,
        _wav(full_chunk + b"\x01"),  # Incomplete frame beyond the rounded getnframes() count.
        _wav(full_chunk + bytes(2), channels=2),
        wav[:24] + bytes(4) + wav[28:],  # Zero sample rate.
    ):
        path.write_bytes(invalid)
        assert not backend._usable_cached_clip(path)


def test_read_error_after_peak_rejects_clip(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    path = tmp_path / "clip.wav"
    path.write_bytes(_wav(struct.pack("<h", 64) + bytes(2 * 65_536)))
    read = wave.Wave_read.readframes

    def fail_later(reader: wave.Wave_read, count: int) -> bytes:
        if reader.tell():
            raise OSError("read failure")
        return read(reader, count)

    monkeypatch.setattr(wave.Wave_read, "readframes", fail_later)
    assert not backend._usable_cached_clip(path)


@pytest.mark.parametrize("width", [1, 3, 4])
def test_other_pcm_widths(tmp_path: Path, width: int) -> None:
    path = tmp_path / "clip.wav"
    silence = (b"\x80" if width == 1 else bytes(width)) * 2
    path.write_bytes(_wav(silence, width=width, channels=2))
    assert not backend._usable_cached_clip(path)
    loud = _wav(silence[:-1] + b"\x7f", width=width, channels=2)
    path.write_bytes(loud)
    assert backend._usable_cached_clip(path)
    path.write_bytes(loud[:-1])
    assert not backend._usable_cached_clip(path)
