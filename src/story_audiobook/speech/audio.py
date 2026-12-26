from __future__ import annotations

from array import array
from collections.abc import Callable, Sequence
from dataclasses import dataclass
import hashlib
import inspect
import json
import math
import os
from pathlib import Path
import re
import signal
import subprocess
from sys import byteorder
import tempfile
import threading
from time import monotonic
from typing import Any
import wave

from ..errors import PausedError
from ..projects.audio_integrity import hash_staged_file

__all__ = [
    "AudioCue",
    "EncodedAudio",
    "MAX_WAVEFORM_PEAKS",
    "MergedAudio",
    "TARGET_CHANNELS",
    "TARGET_SAMPLE_RATE",
    "TARGET_SAMPLE_WIDTH",
    "clip_key",
    "decode_waveform_peaks",
    "encode_chapter",
    "ffprobe_for_ffmpeg",
    "merge_chapters",
    "pcm16_has_definite_peak",
    "wav_has_audible_signal",
]

TARGET_CHANNELS = 1
TARGET_SAMPLE_RATE = 24_000
TARGET_SAMPLE_WIDTH = 2
MAX_WAVEFORM_PEAKS = 1024
_DECODE_PEAKS_SAMPLE_RATE = 8_000
_SAMPLED_WAVEFORM_MIN_BYTES = 256 * 1024 * 1024  # 256 MiB (~4.7h at 128 kbps)
_SAMPLED_WAVEFORM_SLICES = 256
_SAMPLED_WAVEFORM_FRAMES_PER_SLICE = 8
_SAMPLED_WAVEFORM_READ_WINDOW = 16_384
_SAMPLED_WAVEFORM_MIN_MATCHED_SLICES = 4
_DURATION_PROBE_MAX_TIMEOUT = 10.0
_FALLBACK_DECODE_MAX_TIMEOUT = 5.0
_FFMPEG_DURATION_RE = re.compile(r"Duration:\s*(\d+):(\d+):(\d+(?:\.\d+)?)")
_MP3_BITRATES_V1 = (0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0)
_MP3_BITRATES_V2 = (0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0)
_MP3_SAMPLE_RATES: dict[int, tuple[int, int, int]] = {
    3: (44_100, 48_000, 32_000),
    2: (22_050, 24_000, 16_000),
    0: (11_025, 12_000, 8_000),
}
_CHUNK_FRAMES = 65_536
_DEFAULT_FFMPEG_TIMEOUT = 300.0
_MAX_WAVEFORM_STDERR_BYTES = 65_536
_QUIET_STEP = TARGET_SAMPLE_RATE // 100
_QUIET_POWER = (32768 * 10 ** (-46 / 20)) ** 2
_MIN_AUDIBLE_PEAK_PCM = 32
_MIN_LOW_PEAK_PCM = 64
_MIN_LOW_PEAK_RMS_PCM = 8.0


@dataclass(frozen=True)
class AudioCue:
    ordinal: int
    span_id: int
    start_frame: int
    end_frame: int


@dataclass(frozen=True)
class EncodedAudio:
    sample_rate: int
    frame_count: int
    peaks: bytes
    cues: tuple[AudioCue, ...]
    file_size: int | None = None
    file_mtime_ns: int | None = None
    file_sha256: str | None = None
    file_ino: int = 0
    file_dev: int = 0


@dataclass(frozen=True)
class MergedAudio:
    file_size: int
    file_mtime_ns: int
    sha256: str
    file_ino: int = 0
    file_dev: int = 0


def _staged_file_identity(path: Path) -> MergedAudio:
    digest, after = hash_staged_file(path)
    return MergedAudio(
        file_size=int(after.st_size),
        file_mtime_ns=int(after.st_mtime_ns),
        sha256=digest,
        file_ino=int(after.st_ino),
        file_dev=int(after.st_dev),
    )


def clip_key(
    text: str,
    model_identity: str,
    voice_id: str,
    language: str,
    *,
    voice_revision: str = "",
) -> str:
    # Earlier OmniVoice conditioning must not reuse audio from the previous synthesis settings.
    cache_identity = model_identity + ':natural-clone-v2' if model_identity.startswith('omnivoice:') else model_identity
    parts = [text, cache_identity, voice_id, language]
    if voice_revision:
        parts.append(voice_revision)
    payload = json.dumps(
        parts,
        ensure_ascii=True,
        separators=(",", ":"),
    ).encode("utf-8")
    return hashlib.sha256(payload).hexdigest()


def _creation_flags() -> int:
    if os.name == "nt":
        return int(getattr(subprocess, "CREATE_NO_WINDOW", 0))
    return 0


def _accepts_kwarg(fn: Callable[..., Any], name: str) -> bool:
    try:
        params = inspect.signature(fn).parameters
    except (TypeError, ValueError):
        return False
    if name in params:
        return params[name].kind in {
            inspect.Parameter.POSITIONAL_OR_KEYWORD,
            inspect.Parameter.KEYWORD_ONLY,
        }
    return any(p.kind is inspect.Parameter.VAR_KEYWORD for p in params.values())


def _terminate_subprocess(proc: subprocess.Popen[Any]) -> None:
    if proc.poll() is not None:
        return
    if os.name == "nt":
        try:
            res = subprocess.run(
                ["taskkill", "/T", "/F", "/PID", str(proc.pid)],
                capture_output=True,
                creationflags=_creation_flags(),
                timeout=5,
            )
            if res.returncode != 0 and proc.poll() is None:
                proc.kill()
        except (OSError, subprocess.TimeoutExpired):
            proc.kill()
    else:
        killpg = getattr(os, "killpg", None)
        sigkill = getattr(signal, "SIGKILL", None)
        if killpg is not None and sigkill is not None:
            try:
                killpg(proc.pid, sigkill)
            except (ProcessLookupError, OSError):
                proc.kill()
        else:
            proc.kill()
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
        try:
            proc.wait(timeout=2)
        except subprocess.TimeoutExpired:
            pass


def _run_ffmpeg(
    args: list[str],
    *,
    timeout: float,
    pause: Callable[[], bool] | None = None,
) -> None:
    if pause is None:
        try:
            result = subprocess.run(
                args,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                shell=False,
                timeout=timeout,
                creationflags=_creation_flags(),
            )
        except FileNotFoundError as exc:
            raise FileNotFoundError(f"Không tìm thấy công cụ FFmpeg: {args[0]}") from exc
        except subprocess.TimeoutExpired as exc:
            raise TimeoutError(f"FFmpeg vượt quá thời gian chờ ({timeout:g} giây).") from exc
        if result.returncode != 0:
            detail = result.stderr.decode("utf-8", errors="replace").strip()
            msg = f"FFmpeg lỗi (mã {result.returncode})"
            if detail:
                msg = f"{msg}: {detail}"
            raise RuntimeError(msg)
        return

    if pause():
        raise PausedError("Đã tạm dừng xử lý FFmpeg.")

    with tempfile.TemporaryFile() as stderr_file:
        try:
            proc = subprocess.Popen(
                args,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=stderr_file,
                shell=False,
                start_new_session=(os.name == "posix"),
                creationflags=_creation_flags(),
            )
        except FileNotFoundError as exc:
            raise FileNotFoundError(f"Không tìm thấy công cụ FFmpeg: {args[0]}") from exc

        deadline = monotonic() + timeout
        try:
            while True:
                if pause():
                    _terminate_subprocess(proc)
                    raise PausedError("Đã tạm dừng xử lý FFmpeg.")
                remaining = deadline - monotonic()
                if remaining <= 0:
                    _terminate_subprocess(proc)
                    raise TimeoutError(f"FFmpeg vượt quá thời gian chờ ({timeout:g} giây).")
                try:
                    returncode = proc.wait(timeout=min(0.05, remaining))
                    break
                except subprocess.TimeoutExpired:
                    continue
        except BaseException:
            _terminate_subprocess(proc)
            raise

        if returncode != 0:
            stderr_file.seek(0)
            detail = stderr_file.read(65_536).decode("utf-8", errors="replace").strip()
            msg = f"FFmpeg lỗi (mã {returncode})"
            if detail:
                msg = f"{msg}: {detail}"
            raise RuntimeError(msg)


def _call_run_ffmpeg(
    args: list[str],
    *,
    timeout: float,
    pause: Callable[[], bool] | None = None,
) -> None:
    if pause is None:
        _run_ffmpeg(args, timeout=timeout)
        return
    if pause():
        raise PausedError("Đã tạm dừng xử lý FFmpeg.")
    if _accepts_kwarg(_run_ffmpeg, "pause"):
        _run_ffmpeg(args, timeout=timeout, pause=pause)
    else:
        _run_ffmpeg(args, timeout=timeout)
        if pause():
            raise PausedError("Đã tạm dừng xử lý FFmpeg.")


def _quiet_edge(wf: wave.Wave_read, limit: int, *, tail: bool = False) -> int:
    frames = wf.getnframes()
    quiet = 0
    while quiet < min(limit, frames):
        count = min(_QUIET_STEP, frames - quiet)
        wf.setpos(frames - quiet - count if tail else quiet)
        samples = array('h', wf.readframes(count))
        if byteorder == 'big':
            samples.byteswap()
        if len(samples) != count:
            raise ValueError("Dữ liệu PCM trong tệp WAV bị cắt cụt.")
        if sum(sample * sample for sample in samples) >= count * _QUIET_POWER:
            break
        quiet += count
    return quiet


def _pcm_samples_from_bytes(raw_bytes: bytes) -> array[int]:
    samples = array("h")
    samples.frombytes(raw_bytes)
    if byteorder == "big":
        samples.byteswap()
    return samples


def _pcm_peak_abs(samples: array[int]) -> int:
    if not samples:
        return 0
    lo = min(samples)
    hi = max(samples)
    return hi if hi >= -lo else -lo


def _is_audible_pcm(peak_abs: int, sum_sq: int, frame_count: int) -> bool:
    if frame_count <= 0 or peak_abs < _MIN_AUDIBLE_PEAK_PCM:
        return False
    if peak_abs >= _MIN_LOW_PEAK_PCM:
        return True
    return math.sqrt(sum_sq / frame_count) >= _MIN_LOW_PEAK_RMS_PCM


def pcm16_has_definite_peak(raw: bytes) -> bool:
    """A single high peak proves audibility. A miss still requires the full PCM check."""
    if byteorder != "little" or len(raw) % TARGET_SAMPLE_WIDTH:
        return False
    samples = memoryview(raw).cast("h")
    stride = max(1, len(samples) // 256)
    threshold = max(_MIN_AUDIBLE_PEAK_PCM, _MIN_LOW_PEAK_PCM)
    return any(abs(sample) >= threshold for sample in samples[::stride])


def _wav_pcm_signal_stats(wav_path: Path) -> tuple[int, int, float, bool]:
    """Stream a 16-bit uncompressed WAV and return ``(frames, peak_abs, rms_pcm, audible)``."""
    with wave.open(os.fspath(wav_path), "rb") as wf:
        if wf.getcomptype() != "NONE" or wf.getsampwidth() != TARGET_SAMPLE_WIDTH or wf.getnchannels() <= 0:
            raise ValueError(f"Định dạng WAV không hỗ trợ kiểm tra tín hiệu PCM 16-bit: {wav_path}")
        frame_bytes = wf.getnchannels() * TARGET_SAMPLE_WIDTH
        total_frames = 0
        total_samples = 0
        peak_abs = 0
        sum_sq = 0
        while True:
            raw = wf.readframes(_CHUNK_FRAMES)
            if not raw:
                break
            if len(raw) % frame_bytes != 0:
                raise ValueError(f"Dữ liệu PCM trong tệp WAV bị cắt cụt: {wav_path}")
            samples = _pcm_samples_from_bytes(raw)
            chunk_peak = _pcm_peak_abs(samples)
            if chunk_peak > peak_abs:
                peak_abs = chunk_peak
            if peak_abs < _MIN_LOW_PEAK_PCM:
                sum_sq += sum(sample * sample for sample in samples)
            total_samples += len(samples)
            total_frames += len(raw) // frame_bytes
    audible = _is_audible_pcm(peak_abs, sum_sq, total_samples)
    rms_pcm = math.sqrt(sum_sq / total_samples) if (total_samples > 0 and peak_abs < _MIN_LOW_PEAK_PCM) else 0.0
    return total_frames, peak_abs, rms_pcm, audible


def wav_has_audible_signal(wav_path: Path) -> bool:
    """Return True iff *wav_path* is a valid non-empty 16-bit PCM WAV with audible signal."""
    try:
        frames, _, _, audible = _wav_pcm_signal_stats(wav_path)
    except (OSError, ValueError, wave.Error, EOFError):
        return False
    return frames > 0 and audible


def _append_if_target_wav(
    source: Path,
    dest_wav: wave.Wave_write,
    needed: int,
    next_target: int,
) -> tuple[int, int, int, int, float, bool] | None:
    try:
        with wave.open(os.fspath(source), "rb") as wf:
            if (
                wf.getcomptype() != "NONE"
                or wf.getnchannels() != TARGET_CHANNELS
                or wf.getframerate() != TARGET_SAMPLE_RATE
                or wf.getsampwidth() != TARGET_SAMPLE_WIDTH
            ):
                return None
            head = _quiet_edge(wf, needed)
            tail = _quiet_edge(wf, next_target, tail=True)
            wf.rewind()
            inserted_silence = max(0, needed - head)
            if inserted_silence > 0:
                dest_wav.writeframesraw(bytes(inserted_silence * TARGET_SAMPLE_WIDTH))
            total_frames = 0
            peak_abs = 0
            sum_sq = 0
            while True:
                frames = wf.readframes(_CHUNK_FRAMES)
                if not frames:
                    break
                if len(frames) % TARGET_SAMPLE_WIDTH != 0:
                    raise ValueError(f"Dữ liệu PCM trong tệp WAV bị cắt cụt: {source}")
                samples = _pcm_samples_from_bytes(frames)
                chunk_peak = _pcm_peak_abs(samples)
                if chunk_peak > peak_abs:
                    peak_abs = chunk_peak
                if peak_abs < _MIN_LOW_PEAK_PCM:
                    sum_sq += sum(sample * sample for sample in samples)
                dest_wav.writeframesraw(frames)
                total_frames += len(frames) // TARGET_SAMPLE_WIDTH
            if total_frames == 0:
                raise ValueError(f"Đoạn audio WAV không có dữ liệu âm thanh: {source}")
            audible = _is_audible_pcm(peak_abs, sum_sq, total_frames)
            rms_pcm = math.sqrt(sum_sq / total_frames) if peak_abs < _MIN_LOW_PEAK_PCM else 0.0
            return inserted_silence, total_frames, tail, peak_abs, rms_pcm, audible
    except (wave.Error, EOFError):
        return None


def _peak_byte_from_samples(samples: array[int]) -> int:
    peak_abs = _pcm_peak_abs(samples)
    if peak_abs <= 0:
        return 0
    return min(255, (peak_abs * 255 + 16_384) // 32_768)


def _peak_byte_from_pcm_chunk(raw_bytes: bytes) -> int:
    if not raw_bytes:
        return 0
    return _peak_byte_from_samples(_pcm_samples_from_bytes(raw_bytes))


def _compute_wav_peaks(
    wav_path: Path,
    total_frames: int,
    *,
    max_bins: int = MAX_WAVEFORM_PEAKS,
    pause: Callable[[], bool] | None = None,
) -> bytes:
    if total_frames <= 0 or max_bins <= 0:
        return b""
    bin_count = min(max_bins, total_frames)
    peaks = bytearray(bin_count)
    with wave.open(os.fspath(wav_path), "rb") as wf:
        for bin_idx in range(bin_count):
            if pause is not None and (bin_idx & 31) == 0 and pause():
                raise PausedError("Đã tạm dừng khi tạo sóng âm chương.")
            lo = (bin_idx * total_frames) // bin_count
            hi = ((bin_idx + 1) * total_frames) // bin_count
            remaining = hi - lo
            bin_peak = 0
            while remaining > 0:
                take = min(_CHUNK_FRAMES, remaining)
                raw = wf.readframes(take)
                if not raw:
                    break
                chunk_peak = _peak_byte_from_pcm_chunk(raw)
                if chunk_peak > bin_peak:
                    bin_peak = chunk_peak
                remaining -= len(raw) // TARGET_SAMPLE_WIDTH
            peaks[bin_idx] = bin_peak
    return bytes(peaks)


def _downsample_peak_blocks(blocks: bytearray, max_bins: int) -> bytes:
    if not blocks or max_bins <= 0:
        return b""
    count = len(blocks)
    if count <= max_bins:
        return bytes(blocks)
    out = bytearray(max_bins)
    for idx in range(max_bins):
        lo = (idx * count) // max_bins
        hi = ((idx + 1) * count) // max_bins
        if hi <= lo:
            hi = min(count, lo + 1)
        out[idx] = max(blocks[lo:hi])
    return bytes(out)


def ffprobe_for_ffmpeg(ffmpeg: str) -> str:
    ff_path = Path(ffmpeg)
    if ff_path.parent != Path("."):
        sibling = ff_path.with_name(f"ffprobe{ff_path.suffix}")
        if sibling.is_file():
            return os.fspath(sibling)
    if ffmpeg.lower().endswith(".exe"):
        return "ffprobe.exe"
    return "ffprobe"


def _probe_audio_duration(target: Path, *, ffmpeg: str, timeout: float) -> float | None:
    probe_timeout = min(_DURATION_PROBE_MAX_TIMEOUT, max(0.2, timeout))
    ffprobe = ffprobe_for_ffmpeg(ffmpeg)
    try:
        res = subprocess.run(
            [
                ffprobe,
                "-v",
                "error",
                "-show_entries",
                "format=duration",
                "-of",
                "default=noprint_wrappers=1:nokey=1",
                os.fspath(target),
            ],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            shell=False,
            timeout=probe_timeout,
            creationflags=_creation_flags(),
        )
        if res.returncode == 0:
            raw = res.stdout.strip().splitlines()
            if raw:
                duration_s = float(raw[0].strip())
                if math.isfinite(duration_s) and duration_s > 0:
                    return duration_s
    except (FileNotFoundError, OSError, subprocess.TimeoutExpired, ValueError):
        pass

    try:
        res = subprocess.run(
            [ffmpeg, "-nostdin", "-hide_banner", "-i", os.fspath(target)],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            errors="replace",
            shell=False,
            timeout=probe_timeout,
            creationflags=_creation_flags(),
        )
    except (FileNotFoundError, OSError, subprocess.TimeoutExpired):
        return None
    match = _FFMPEG_DURATION_RE.search(res.stderr or "")
    if match is None:
        return None
    hours, minutes, seconds = int(match.group(1)), int(match.group(2)), float(match.group(3))
    duration_s = hours * 3600.0 + minutes * 60.0 + seconds
    return duration_s if math.isfinite(duration_s) and duration_s > 0 else None


def _parse_mp3_frame_header(buf: bytes, pos: int) -> tuple[int, int, int] | None:
    if pos + 4 > len(buf):
        return None
    b0, b1, b2 = buf[pos], buf[pos + 1], buf[pos + 2]
    if b0 != 0xFF or (b1 & 0xE0) != 0xE0:
        return None
    ver = (b1 >> 3) & 3
    layer = (b1 >> 1) & 3
    if ver == 1 or layer != 1:
        return None
    br_idx = (b2 >> 4) & 0xF
    sr_idx = (b2 >> 2) & 3
    pad = (b2 >> 1) & 1
    if br_idx in (0, 15) or sr_idx == 3:
        return None
    bitrate = (_MP3_BITRATES_V1[br_idx] if ver == 3 else _MP3_BITRATES_V2[br_idx]) * 1000
    sample_rate = _MP3_SAMPLE_RATES[ver][sr_idx]
    frame_len = ((144 if ver == 3 else 72) * bitrate) // sample_rate + pad
    if frame_len < 4:
        return None
    return frame_len, ver, sample_rate


def _extract_mp3_slice_frames(chunk: bytes, *, frame_count: int) -> bytes:
    n = len(chunk)
    for pos in range(n - 4):
        parsed = _parse_mp3_frame_header(chunk, pos)
        if parsed is None:
            continue
        flen, ver, sample_rate = parsed
        nxt = pos + flen
        if nxt + 4 > n:
            continue
        next_parsed = _parse_mp3_frame_header(chunk, nxt)
        if next_parsed is None or next_parsed[1] != ver or next_parsed[2] != sample_rate:
            continue
        cur = pos
        first_slice = chunk[cur : cur + min(flen, 64)]
        if b"Xing" in first_slice or b"Info" in first_slice or b"VBRI" in first_slice:
            cur = nxt
        start = cur
        end = cur
        collected = 0
        while collected < frame_count and cur + 4 <= n:
            frame_info = _parse_mp3_frame_header(chunk, cur)
            if frame_info is None or frame_info[1] != ver or frame_info[2] != sample_rate:
                break
            if cur + frame_info[0] > n:
                break
            cur += frame_info[0]
            end = cur
            collected += 1
        if collected == frame_count:
            return chunk[start:end]
    return b""


def _decode_sampled_waveform_peaks(
    target: Path,
    *,
    ffmpeg: str,
    max_bins: int,
    timeout: float,
) -> tuple[int, int, bytes] | None:
    """Fast bounded sampled waveform decode for very large MP3 files without full sequential decode."""
    deadline = monotonic() + timeout
    duration_s = _probe_audio_duration(target, ffmpeg=ffmpeg, timeout=timeout)
    if duration_s is None:
        return None
    full_frames = max(1, int(round(duration_s * _DECODE_PEAKS_SAMPLE_RATE)))
    size = target.stat().st_size
    target_slices = min(_SAMPLED_WAVEFORM_SLICES, max_bins) if max_bins > 0 else _SAMPLED_WAVEFORM_MIN_MATCHED_SLICES
    if target_slices <= 0:
        return None

    buf = bytearray()
    matched = 0
    try:
        with target.open("rb") as fh:
            hdr = fh.read(10)
            data_start = 0
            if len(hdr) == 10 and hdr[:3] == b"ID3":
                tag_size = (
                    ((hdr[6] & 0x7F) << 21)
                    | ((hdr[7] & 0x7F) << 14)
                    | ((hdr[8] & 0x7F) << 7)
                    | (hdr[9] & 0x7F)
                )
                data_start = min(size, 10 + tag_size)
            data_end = size
            if size - data_start > 128:
                fh.seek(size - 128)
                if fh.read(3) == b"TAG":
                    data_end = size - 128
            if data_end <= data_start:
                return None
            read_win = min(_SAMPLED_WAVEFORM_READ_WINDOW, data_end - data_start)
            span = max(0, data_end - data_start - read_win)
            for idx in range(target_slices):
                offset = data_start + (span * idx) // max(1, target_slices - 1)
                fh.seek(offset)
                chunk = fh.read(read_win)
                slice_bytes = _extract_mp3_slice_frames(chunk, frame_count=_SAMPLED_WAVEFORM_FRAMES_PER_SLICE)
                if slice_bytes:
                    buf.extend(slice_bytes)
                    matched += 1
    except OSError:
        return None

    min_needed = min(_SAMPLED_WAVEFORM_MIN_MATCHED_SLICES, target_slices)
    if matched < min_needed or not buf:
        return None

    remaining = deadline - monotonic()
    if remaining <= 0:
        return None

    args = [
        ffmpeg,
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "mp3",
        "-i",
        "pipe:0",
        "-vn",
        "-ac",
        str(TARGET_CHANNELS),
        "-ar",
        str(_DECODE_PEAKS_SAMPLE_RATE),
        "-f",
        "s16le",
        "pipe:1",
    ]
    try:
        proc = subprocess.Popen(
            args,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            shell=False,
            start_new_session=(os.name == "posix"),
            creationflags=_creation_flags(),
        )
    except FileNotFoundError:
        return None

    try:
        stdout_bytes, _stderr_bytes = proc.communicate(input=bytes(buf), timeout=remaining)
    except subprocess.TimeoutExpired:
        _terminate_subprocess(proc)
        return None
    except BaseException:
        _terminate_subprocess(proc)
        raise

    if proc.returncode != 0 or not stdout_bytes:
        return None
    usable_len = len(stdout_bytes) - (len(stdout_bytes) % TARGET_SAMPLE_WIDTH)
    if usable_len <= 0:
        return None
    samples = _pcm_samples_from_bytes(stdout_bytes[:usable_len])
    if len(samples) < matched * 8:
        return None
    if max_bins <= 0:
        return _DECODE_PEAKS_SAMPLE_RATE, full_frames, b""

    slice_peaks = bytearray(matched)
    total_samples = len(samples)
    for idx in range(matched):
        lo = (idx * total_samples) // matched
        hi = ((idx + 1) * total_samples) // matched
        # Skip leading bit-reservoir warm-up and trailing splice bleed on each slice.
        inner_lo = lo + ((hi - lo) * 3) // 8
        inner_hi = hi - (hi - lo) // 8
        if inner_hi <= inner_lo:
            inner_lo, inner_hi = lo, hi
        slice_peaks[idx] = _peak_byte_from_samples(samples[inner_lo:inner_hi])
    return _DECODE_PEAKS_SAMPLE_RATE, full_frames, _downsample_peak_blocks(slice_peaks, max_bins)


def decode_waveform_peaks(
    mp3_path: Path,
    *,
    ffmpeg: str = "ffmpeg",
    max_bins: int = MAX_WAVEFORM_PEAKS,
    timeout: float = 30.0,
) -> tuple[int, int, bytes]:
    """Decode an existing MP3 via streaming FFmpeg into (sample_rate, frame_count, peaks) with bounded memory."""
    if not ffmpeg or not ffmpeg.strip():
        raise ValueError("Đường dẫn FFmpeg không hợp lệ.")
    if timeout <= 0:
        raise ValueError("Thời gian chờ FFmpeg phải lớn hơn 0.")
    target = Path(mp3_path).resolve()
    if not target.is_file():
        raise FileNotFoundError(f"Không tìm thấy tệp MP3 hợp lệ: {mp3_path}")
    file_size = target.stat().st_size
    if file_size == 0:
        raise FileNotFoundError(f"Không tìm thấy tệp MP3 hợp lệ: {mp3_path}")

    start_time = monotonic()
    if file_size >= _SAMPLED_WAVEFORM_MIN_BYTES:
        sampled = _decode_sampled_waveform_peaks(
            target,
            ffmpeg=ffmpeg,
            max_bins=max_bins,
            timeout=timeout,
        )
        if sampled is not None:
            return sampled
        if monotonic() >= start_time + timeout:
            raise TimeoutError(f"FFmpeg giải mã waveform vượt quá thời gian chờ ({timeout:g} giây).")

    args = [
        ffmpeg,
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        os.fspath(target),
        "-vn",
        "-ac",
        str(TARGET_CHANNELS),
        "-ar",
        str(_DECODE_PEAKS_SAMPLE_RATE),
        "-f",
        "s16le",
        "pipe:1",
    ]
    try:
        proc = subprocess.Popen(
            args,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            shell=False,
            start_new_session=(os.name == "posix"),
            creationflags=_creation_flags(),
        )
    except FileNotFoundError as exc:
        raise FileNotFoundError(f"Không tìm thấy công cụ FFmpeg: {args[0]}") from exc

    assert proc.stdout is not None and proc.stderr is not None
    deadline = start_time + timeout
    remaining_for_watchdog = max(0.001, deadline - monotonic())
    timed_out = threading.Event()
    stderr_buf = bytearray()
    stderr_truncated = False

    def _drain_stderr() -> None:
        nonlocal stderr_truncated
        assert proc.stderr is not None
        try:
            while True:
                err_chunk = proc.stderr.read(4096)
                if not err_chunk:
                    break
                remaining_cap = _MAX_WAVEFORM_STDERR_BYTES - len(stderr_buf)
                if remaining_cap > 0:
                    stderr_buf.extend(err_chunk[:remaining_cap])
                if len(err_chunk) > remaining_cap:
                    stderr_truncated = True
        except (OSError, ValueError):
            pass

    def _on_timeout() -> None:
        timed_out.set()
        _terminate_subprocess(proc)

    stderr_thread = threading.Thread(target=_drain_stderr, daemon=True)
    stderr_thread.start()
    watchdog = threading.Timer(remaining_for_watchdog, _on_timeout)
    watchdog.daemon = True
    watchdog.start()

    blocks = bytearray()
    block_frames = 20  # 2.5 ms at 8 kHz; coalesced dynamically to cap RAM <= 16 KiB
    max_buffer_blocks = max(4096, max_bins * 8)
    total_frames = 0
    pending_byte = b""
    cur_block_frames = 0
    cur_block_peak = 0
    ret: int | None = None

    try:
        read_chunk = getattr(proc.stdout, "read1", proc.stdout.read)
        while True:
            if timed_out.is_set() or monotonic() > deadline:
                timed_out.set()
                _terminate_subprocess(proc)
                break
            chunk = read_chunk(32_768)
            if timed_out.is_set() or monotonic() > deadline:
                timed_out.set()
                _terminate_subprocess(proc)
                break
            if not chunk:
                break
            if pending_byte:
                chunk = pending_byte + chunk
                pending_byte = b""
            if len(chunk) % TARGET_SAMPLE_WIDTH != 0:
                pending_byte = chunk[-1:]
                chunk = chunk[:-1]
            if not chunk:
                continue
            samples = _pcm_samples_from_bytes(chunk)
            chunk_frames = len(samples)
            total_frames += chunk_frames
            pos = 0
            while pos < chunk_frames:
                need = block_frames - cur_block_frames
                step = min(chunk_frames - pos, need)
                peak = _peak_byte_from_samples(samples[pos : pos + step])
                if peak > cur_block_peak:
                    cur_block_peak = peak
                cur_block_frames += step
                pos += step
                if cur_block_frames >= block_frames:
                    blocks.append(cur_block_peak)
                    cur_block_frames = 0
                    cur_block_peak = 0
                    if len(blocks) >= max_buffer_blocks:
                        coalesced = bytearray()
                        for idx in range(0, len(blocks) - 1, 2):
                            a, b = blocks[idx], blocks[idx + 1]
                            coalesced.append(a if a >= b else b)
                        if len(blocks) % 2 == 1:
                            coalesced.append(blocks[-1])
                        blocks = coalesced
                        block_frames *= 2
        if cur_block_frames > 0:
            blocks.append(cur_block_peak)
        if not timed_out.is_set():
            remaining = deadline - monotonic()
            if remaining <= 0:
                timed_out.set()
                _terminate_subprocess(proc)
            else:
                try:
                    ret = proc.wait(timeout=remaining)
                except subprocess.TimeoutExpired:
                    timed_out.set()
                    _terminate_subprocess(proc)
    except BaseException:
        _terminate_subprocess(proc)
        raise
    finally:
        watchdog.cancel()
        if proc.poll() is None:
            _terminate_subprocess(proc)
        for pipe in (proc.stdout, proc.stderr):
            try:
                pipe.close()
            except OSError:
                pass
        stderr_thread.join(timeout=2.0)

    if timed_out.is_set():
        if total_frames > 0:
            fallback_timeout = min(_FALLBACK_DECODE_MAX_TIMEOUT, max(1.0, timeout))
            sampled = _decode_sampled_waveform_peaks(
                target,
                ffmpeg=ffmpeg,
                max_bins=max_bins,
                timeout=fallback_timeout,
            )
            if sampled is not None:
                return sampled
            if blocks:
                duration_s = _probe_audio_duration(target, ffmpeg=ffmpeg, timeout=fallback_timeout)
                probed_frames = (
                    max(total_frames, int(round(duration_s * _DECODE_PEAKS_SAMPLE_RATE)))
                    if duration_s is not None
                    else total_frames
                )
                return _DECODE_PEAKS_SAMPLE_RATE, probed_frames, _downsample_peak_blocks(blocks, max_bins)
        raise TimeoutError(f"FFmpeg giải mã waveform vượt quá thời gian chờ ({timeout:g} giây).")

    if ret is None or ret != 0:
        detail = bytes(stderr_buf).decode("utf-8", errors="replace").strip()
        if stderr_truncated and detail:
            detail = f"{detail}… (đã cắt bớt nhật ký lỗi dài)"
        msg = f"FFmpeg lỗi (mã {ret})"
        if detail:
            msg = f"{msg}: {detail}"
        raise RuntimeError(msg)
    if total_frames <= 0:
        raise RuntimeError("Tệp MP3 giải mã không có khung âm thanh nào.")

    return _DECODE_PEAKS_SAMPLE_RATE, total_frames, _downsample_peak_blocks(blocks, max_bins)


def _validate_decoded_mp3(
    ffmpeg: str,
    mp3_path: Path,
    verify_wav: Path,
    *,
    timeout: float,
    pause: Callable[[], bool] | None = None,
) -> None:
    if pause is not None and pause():
        raise PausedError("Đã tạm dừng trước khi kiểm tra tệp MP3.")
    if not mp3_path.is_file() or mp3_path.stat().st_size == 0:
        raise RuntimeError("Tệp MP3 đầu ra rỗng sau khi mã hóa.")
    verify_wav.unlink(missing_ok=True)
    _call_run_ffmpeg(
        [
            ffmpeg,
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-i",
            os.fspath(mp3_path),
            "-vn",
            "-ac",
            str(TARGET_CHANNELS),
            "-ar",
            str(TARGET_SAMPLE_RATE),
            "-c:a",
            "pcm_s16le",
            os.fspath(verify_wav),
        ],
        timeout=timeout,
        pause=pause,
    )
    try:
        if pause is not None and pause():
            raise PausedError("Đã tạm dừng khi kiểm tra tệp MP3.")
        decoded_frames, peak_abs, _, audible = _wav_pcm_signal_stats(verify_wav)
        if decoded_frames <= 0:
            raise RuntimeError("Tệp MP3 giải mã không có khung âm thanh nào.")
        if not audible:
            raise RuntimeError(
                f"Tệp MP3 đầu ra bị im lặng hoặc không có tín hiệu tiếng nói hợp lệ (peak={peak_abs}/32768)."
            )
    except (wave.Error, EOFError, ValueError) as exc:
        raise RuntimeError("Tệp MP3 đầu ra không giải mã được thành âm thanh hợp lệ.") from exc
    finally:
        verify_wav.unlink(missing_ok=True)


def encode_chapter(
    clips: Sequence[Path],
    output: Path,
    ffmpeg: str = "ffmpeg",
    *,
    pauses_ms: Sequence[int] | None = None,
    clip_span_ids: Sequence[int] | None = None,
    before_replace: Callable[[], None] | None = None,
    after_replace: Callable[[], None] | None = None,
    timeout: float = _DEFAULT_FFMPEG_TIMEOUT,
    pause: Callable[[], bool] | None = None,
) -> EncodedAudio:
    if not ffmpeg or not ffmpeg.strip():
        raise ValueError("Đường dẫn FFmpeg không hợp lệ.")
    if timeout <= 0:
        raise ValueError("Thời gian chờ FFmpeg phải lớn hơn 0.")
    clip_list = [Path(clip) for clip in clips]
    if not clip_list:
        raise ValueError("Danh sách đoạn audio trống, không thể xuất chương.")
    if pauses_ms is not None and (len(pauses_ms) != len(clip_list) - 1 or any(
        type(ms) is not int or not 0 <= ms <= 1000 for ms in pauses_ms
    )):
        raise ValueError("Khoảng nghỉ giữa các đoạn audio không hợp lệ.")
    if clip_span_ids is not None:
        if len(clip_span_ids) != len(clip_list) or any(type(sid) is not int or sid <= 0 for sid in clip_span_ids):
            raise ValueError("Danh sách span_id tương ứng clip không hợp lệ.")
    for clip in clip_list:
        if not clip.is_file():
            raise FileNotFoundError(f"Không tìm thấy tệp đoạn audio: {clip}")
    if pause is not None and pause():
        raise PausedError("Đã tạm dừng trước khi mã hóa MP3 chương.")

    target = Path(output).resolve()
    target.parent.mkdir(parents=True, exist_ok=True)

    # Giữ toàn bộ tệp tạm trong cùng thư mục đích để os.replace nguyên tử và không đụng file cũ khi lỗi.
    with tempfile.TemporaryDirectory(dir=target.parent, prefix=".encode_chapter_") as tmp_dir:
        tmp_path = Path(tmp_dir)
        combined_wav = tmp_path / "combined.wav"
        norm_wav = tmp_path / "norm.wav"
        temp_mp3 = tmp_path / "chapter.mp3"
        verify_wav = tmp_path / "verify.wav"

        cursor_frames = 0
        tail = 0
        next_target = 0
        span_bounds: list[list[int]] = []
        with wave.open(os.fspath(combined_wav), "wb") as combined:
            combined.setnchannels(TARGET_CHANNELS)
            combined.setsampwidth(TARGET_SAMPLE_WIDTH)
            combined.setframerate(TARGET_SAMPLE_RATE)
            for index, clip in enumerate(clip_list):
                if pause is not None and pause():
                    raise PausedError("Đã tạm dừng khi ghép các đoạn audio của chương.")
                needed = max(0, next_target - tail)
                next_target = (pauses_ms[index] * TARGET_SAMPLE_RATE // 1000
                               if pauses_ms and index < len(pauses_ms) else 0)
                appended = _append_if_target_wav(clip, combined, needed, next_target)
                if appended is None:
                    norm_wav.unlink(missing_ok=True)
                    _call_run_ffmpeg(
                        [
                            ffmpeg,
                            "-nostdin",
                            "-hide_banner",
                            "-loglevel",
                            "error",
                            "-y",
                            "-i",
                            os.fspath(clip.resolve()),
                            "-vn",
                            "-ac",
                            str(TARGET_CHANNELS),
                            "-ar",
                            str(TARGET_SAMPLE_RATE),
                            "-c:a",
                            "pcm_s16le",
                            os.fspath(norm_wav),
                        ],
                        timeout=timeout,
                        pause=pause,
                    )
                    appended = _append_if_target_wav(norm_wav, combined, needed, next_target)
                    norm_wav.unlink(missing_ok=True)
                    if appended is None:
                        raise RuntimeError(
                            f"Không thể chuẩn hóa đoạn audio sang PCM 24kHz mono: {clip}"
                        )
                inserted_silence, frames, tail, clip_peak, clip_rms, clip_audible = appended
                if not clip_audible:
                    span_note = f" (span {clip_span_ids[index]})" if clip_span_ids is not None else ""
                    error = ValueError(
                        f"Đoạn audio #{index + 1}{span_note} ({clip.name}) im lặng hoặc không có tín hiệu "
                        f"tiếng nói hợp lệ (peak={clip_peak}/32768)."
                    )
                    setattr(
                        error,
                        "_tts_diagnostics",
                        {
                            "problem": "silent",
                            "clip_index": index + 1,
                            "clip_path": str(clip),
                            "span_id": clip_span_ids[index] if clip_span_ids is not None else None,
                            "peak_pcm": clip_peak,
                            "rms_pcm": round(clip_rms, 4),
                            "samples": frames,
                        },
                    )
                    raise error
                clip_start = cursor_frames + inserted_silence
                clip_end = clip_start + frames
                cursor_frames = clip_end
                if clip_span_ids is not None:
                    sid = clip_span_ids[index]
                    if span_bounds and span_bounds[-1][0] == sid:
                        span_bounds[-1][2] = clip_end
                    else:
                        span_bounds.append([sid, clip_start, clip_end])

        if cursor_frames <= 0:
            raise ValueError("Tổng thời lượng audio của chương bằng 0.")
        if pause is not None and pause():
            raise PausedError("Đã tạm dừng trước khi mã hóa MP3 chương.")

        peaks = _compute_wav_peaks(combined_wav, cursor_frames, pause=pause)

        _call_run_ffmpeg(
            [
                ffmpeg,
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-i",
                os.fspath(combined_wav),
                "-vn",
                "-c:a",
                "libmp3lame",
                "-b:a",
                "128k",
                os.fspath(temp_mp3),
            ],
            timeout=timeout,
            pause=pause,
        )
        combined_wav.unlink(missing_ok=True)

        _validate_decoded_mp3(ffmpeg, temp_mp3, verify_wav, timeout=timeout, pause=pause)
        if pause is not None and pause():
            raise PausedError("Đã tạm dừng trước khi cập nhật tệp MP3 chương.")
        staged = _staged_file_identity(temp_mp3)
        if before_replace is not None:
            before_replace()
        os.replace(temp_mp3, target)
        if after_replace is not None:
            after_replace()

        cues = tuple(
            AudioCue(ordinal=ordinal, span_id=item[0], start_frame=item[1], end_frame=item[2])
            for ordinal, item in enumerate(span_bounds)
        )
        return EncodedAudio(
            sample_rate=TARGET_SAMPLE_RATE,
            frame_count=cursor_frames,
            peaks=peaks,
            cues=cues,
            file_size=staged.file_size,
            file_mtime_ns=staged.file_mtime_ns,
            file_sha256=staged.sha256,
            file_ino=staged.file_ino,
            file_dev=staged.file_dev,
        )


def merge_chapters(
    chapters: Sequence[Path],
    output: Path,
    *,
    ffmpeg: str = 'ffmpeg',
    timeout: float = _DEFAULT_FFMPEG_TIMEOUT,
    pause: Callable[[], bool] | None = None,
    after_replace: Callable[[], None] | None = None,
) -> MergedAudio:
    if not chapters:
        raise ValueError('Chưa có MP3 chương để ghép.')
    if not ffmpeg.strip() or timeout <= 0:
        raise ValueError('Công cụ FFmpeg hoặc thời gian chờ không hợp lệ.')
    for chapter in chapters:
        if not chapter.is_file():
            raise FileNotFoundError(f'Không tìm thấy MP3 chương: {chapter}')
    if pause is not None and pause():
        raise PausedError('Đã tạm dừng trước khi ghép MP3.')
    target = Path(output).resolve()
    target.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=target.parent, prefix='.merge_chapters_') as folder:
        manifest = Path(folder) / 'chapters.txt'
        lines: list[str] = []
        for chapter in chapters:
            path = chapter.resolve().as_posix()
            if '\n' in path or '\r' in path:
                raise ValueError('Đường dẫn MP3 chương chứa ký tự xuống dòng.')
            lines.append("file '" + path.replace("'", "'\\''") + "'\n")
        manifest.write_text(''.join(lines), encoding='utf-8')
        temporary = Path(folder) / 'merged.mp3'
        _call_run_ffmpeg([ffmpeg, '-nostdin', '-hide_banner', '-loglevel', 'error', '-xerror', '-y',
                          '-f', 'concat', '-safe', '0', '-i', str(manifest),
                          '-map', '0:a:0', '-c:a', 'copy', str(temporary)], timeout=timeout, pause=pause)
        if not temporary.is_file() or temporary.stat().st_size == 0:
            raise RuntimeError('MP3 ghép rỗng sau khi xuất.')
        _call_run_ffmpeg([ffmpeg, '-nostdin', '-hide_banner', '-loglevel', 'error', '-xerror',
                          '-i', str(temporary), '-map', '0:a:0', '-f', 'null', '-'], timeout=timeout, pause=pause)
        if pause is not None and pause():
            raise PausedError('Đã tạm dừng trước khi cập nhật tệp MP3 ghép.')
        merged = _staged_file_identity(temporary)
        os.replace(temporary, target)
        if after_replace is not None:
            after_replace()
        return merged
