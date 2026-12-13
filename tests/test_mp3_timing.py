"""Chapter markers in a stream-copied book include each MP3's encoder padding."""

from fractions import Fraction
from itertools import accumulate
from pathlib import Path
import random
import shutil
import subprocess

import pytest

from story_audiobook.speech.audio import merge_chapters
from story_audiobook.speech.mp3_timing import mp3_packet_duration


@pytest.mark.parametrize('rate', [24000, 44100])
def test_packet_boundaries_match_decoded_audio_in_merged_book(tmp_path: Path, rate: int) -> None:
    ffmpeg = shutil.which('ffmpeg')
    if not ffmpeg or not shutil.which('ffprobe'):
        pytest.skip('FFmpeg and FFprobe required for MP3 timing')
    rng = random.Random(177)
    chapters: list[Path] = []
    durations: list[Fraction] = []

    def decoded(path: Path) -> bytes:
        return subprocess.check_output([ffmpeg, '-v', 'error', '-i', str(path), '-f', 's16le', 'pipe:1'])

    for index in range(3):
        path = tmp_path / f'{index}.mp3'
        pcm = rng.randbytes(2 * (rate // 2 + 13 * index))
        subprocess.run([ffmpeg, '-v', 'error', '-f', 's16le', '-ar', str(rate), '-ac', '1', '-i',
                        'pipe:0', '-c:a', 'libmp3lame', '-b:a', '128k', str(path)], input=pcm, check=True)
        with path.open('rb') as handle:
            handle.read(3)
            durations.append(mp3_packet_duration(handle, ffmpeg=ffmpeg))
            assert handle.tell() == 3
            assert handle.read(24) == path.read_bytes()[3:27]
        chapters.append(path)
    merged = tmp_path / 'book.mp3'
    merge_chapters(chapters, merged, ffmpeg=ffmpeg)
    audio = decoded(merged)
    # Skip decoder warm-up before comparing the actual signal, sample for sample.
    excerpt = rate // 5 * 2
    for chapter, start in zip(chapters, accumulate(durations, initial=Fraction(0))):
        offset = int(start * rate) * 2 + excerpt
        assert audio[offset:offset + 512] == decoded(chapter)[excerpt:excerpt + 512]
