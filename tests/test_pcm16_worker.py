"""Exercise the standalone eSpeak PCM16 writer in both distributions."""

from collections.abc import Callable
from pathlib import Path
import runpy
import struct
from unittest.mock import patch
import wave

import pytest

Writer = Callable[[Path, bytes, int], None]


@pytest.fixture(scope="module", params=["native/worker", "src/story_audiobook/speech"])
def write_pcm16(request: pytest.FixtureRequest) -> Writer:
    path = Path(__file__).resolve().parents[1] / request.param / "tts_worker.py"
    return runpy.run_path(str(path))["_write_mono_pcm16_wav"]


@pytest.mark.parametrize("pcm", [
    struct.pack("<h", -32768),
    struct.pack("<h", -64) + bytes(2046),  # Peak alone suffices even with RMS below 8.
    bytes(2046) + struct.pack("<h", 64),  # Only the last, unprobed sample is audible.
    struct.pack("<h", 32) + bytes(30),  # RMS exactly 8.
])
def test_pcm16_preserves_audible_samples(write_pcm16: Writer, tmp_path: Path, pcm: bytes) -> None:
    output = tmp_path / "clip.wav"
    write_pcm16(output, pcm, 22050)
    with wave.open(str(output), "rb") as wav:
        assert wav.getframerate() == 22050
        assert wav.readframes(wav.getnframes()) == pcm


def test_pcm16_clear_peak_skips_rms_and_publishes_atomically(write_pcm16: Writer, tmp_path: Path) -> None:
    output = tmp_path / "clip.wav"
    output.write_bytes(b"previous")
    pcm = bytes(4096) + struct.pack("<h", -64) + bytes(4094)
    with patch("math.sqrt", side_effect=AssertionError("unexpected RMS calculation")):
        with patch("os.replace", side_effect=PermissionError), pytest.raises(PermissionError):
            write_pcm16(output, pcm, 22050)
    assert output.read_bytes() == b"previous"
    assert list(tmp_path.iterdir()) == [output]


@pytest.mark.parametrize(("pcm", "peak", "rms"), [
    (struct.pack("<h", 31), 31, 31.0),  # Swapping the bytes would falsely accept this.
    (struct.pack("<h", -63) + bytes(126), 63, 7.875),
    (bytes(2046) + struct.pack("<h", 63), 63, 1.9688),
])
def test_pcm16_retains_full_silence_diagnostics(
    write_pcm16: Writer, tmp_path: Path, pcm: bytes, peak: int, rms: float,
) -> None:
    output = tmp_path / "clip.wav"
    output.write_bytes(b"previous")
    with pytest.raises(ValueError, match="silent") as exc:
        write_pcm16(output, pcm, 22050)
    count = len(pcm) // 2
    assert getattr(exc.value, "_tts_diagnostics") == {
        "problem": "silent", "shape": [count], "samples": count, "sample_rate": 22050,
        "peak_pcm": peak, "rms_pcm": rms, "nan_samples": 0, "inf_samples": 0,
    }
    assert output.read_bytes() == b"previous"


@pytest.mark.parametrize(("pcm", "problem"), [(b"", "empty"), (b"\xff\x7f\x00", "shape")])
def test_pcm16_rejects_invalid_size_before_probing(
    write_pcm16: Writer, tmp_path: Path, pcm: bytes, problem: str,
) -> None:
    output = tmp_path / "clip.wav"
    with pytest.raises(ValueError, match="invalid mono") as exc:
        write_pcm16(output, pcm, 22050)
    assert getattr(exc.value, "_tts_diagnostics")["problem"] == problem
    assert not output.exists()
