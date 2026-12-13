"""Measure the time an MP3 chapter occupies in a stream-copied merge."""

from __future__ import annotations

import json
import os
import subprocess
from contextlib import nullcontext
from fractions import Fraction
from pathlib import Path
from typing import BinaryIO

from .audio import ffprobe_for_ffmpeg


def mp3_packet_duration(path: Path | BinaryIO, *, ffmpeg: str = 'ffmpeg') -> Fraction:
    """Return encoded duration in seconds, including MP3 delay and padding.

    Studio merges MP3 packets without re-encoding. Using decoded chapter durations
    would place each successive marker earlier in the merged recording.
    """
    command = [ffprobe_for_ffmpeg(ffmpeg), '-v', 'error', '-f', 'mp3',
               '-select_streams', 'a:0', '-count_packets', '-show_entries',
               'stream=codec_name,sample_rate,nb_read_packets', '-of', 'json', 'pipe:0']
    with path.open('rb') if isinstance(path, Path) else nullcontext(path) as source:
        position = source.tell()
        try:
            # The child consumes the OS file descriptor, outside Python's read buffer.
            source.seek(0, os.SEEK_END)
            source.seek(0)
            result = subprocess.run(command, stdin=source, capture_output=True, timeout=180,
                                    creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0))
        finally:
            source.seek(0, os.SEEK_END)
            source.seek(position)
    if result.returncode != 0 or result.stderr.strip():
        raise ValueError('FFprobe could not read the chapter MP3 packets.')
    try:
        stream = json.loads(result.stdout)['streams'][0]
        rate = int(stream['sample_rate'])
        packets = int(stream['nb_read_packets'])
        if stream['codec_name'] != 'mp3' or packets <= 0 or rate not in (
            8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000,
        ):
            raise ValueError
    except (IndexError, KeyError, TypeError, ValueError) as exc:
        raise ValueError('Missing or invalid timing information for the chapter MP3.') from exc
    samples_per_packet = 1152 if rate >= 32000 else 576
    return Fraction(packets * samples_per_packet, rate)
