from __future__ import annotations

import json
from pathlib import Path
import shutil
import subprocess

import pytest

from story_audiobook.speech.m4b import InvalidCoverError, write_m4b


@pytest.fixture
def recording(tmp_path: Path) -> Path:
    if not shutil.which('ffmpeg') or not shutil.which('ffprobe'):
        pytest.skip('Requires FFmpeg and FFprobe')
    source = tmp_path / 'source.mp3'
    subprocess.run(['ffmpeg', '-v', 'error', '-f', 'lavfi', '-i', 'sine=frequency=320:duration=2',
                    '-ar', '24000', '-c:a', 'libmp3lame', str(source)], check=True, timeout=15)
    return source


@pytest.mark.parametrize('add_cover', [False, True])
def test_player_reads_metadata_and_named_chapters(recording: Path, tmp_path: Path, add_cover: bool) -> None:
    cover = None
    if add_cover:
        cover = tmp_path / 'cover.png'
        subprocess.run(['ffmpeg', '-v', 'error', '-f', 'lavfi', '-i', 'color=pink:s=80x96:d=0.01',
                        '-frames:v', '1', str(cover)], check=True, timeout=15)
    out = tmp_path / 'book.m4b'
    chapters = [('Chương 1 = Thư; từ #1', 0), ('もう一度 \\ retour', 1001)]
    write_m4b(recording, out, chapters=chapters, title='Trạm đèn', author='Châu', narrator='Bình',
              language='fr', cover=cover)
    probe = json.loads(subprocess.check_output(['ffprobe', '-v', 'error', '-show_chapters', '-show_streams',
                                                '-show_format', '-of', 'json', str(out)], timeout=15))
    assert [(row['tags']['title'], round(float(row['start_time']) * 1000)) for row in probe['chapters']] == chapters
    assert float(probe['chapters'][-1]['end_time']) == pytest.approx(2, abs=.01)
    tags = probe['format']['tags']
    assert (tags['title'], tags['artist'], tags['composer'], tags['media_type']) == ('Trạm đèn', 'Châu', 'Bình', '2')
    track = next(s for s in probe['streams'] if s['codec_type'] == 'audio')
    assert (track['codec_name'], track['tags']['language']) == ('aac', 'fra')
    assert any(s['disposition']['attached_pic'] for s in probe['streams']) is add_cover


def test_invalid_cover_or_chapter_preserves_previous_file(recording: Path, tmp_path: Path) -> None:
    out = tmp_path / 'book.m4b'
    out.write_bytes(b'previous export')
    cover = tmp_path / 'cover.png'
    cover.write_bytes(b'\x89PNG\r\n\x1a\ntruncated')
    with pytest.raises(InvalidCoverError):
        write_m4b(recording, out, chapters=[('Only chapter', 0)], title='Book', language='en', cover=cover)
    with pytest.raises(ValueError, match='time range'):
        write_m4b(recording, out, chapters=[('First', 0), ('Last', 9000)], title='Book', language='en')
    assert out.read_bytes() == b'previous export'
    assert not list(tmp_path.glob('.m4b-*'))


def test_unreadable_automatic_cover_still_exports_audio(recording: Path, tmp_path: Path) -> None:
    cover = tmp_path / 'damaged.png'
    cover.write_bytes(b'\x89PNG\r\n\x1a\ntruncated')
    out = tmp_path / 'unillustrated.m4b'
    write_m4b(recording, out, chapters=[('Chapter', 0)], title='Book', language='en',
              cover=cover, allow_invalid_cover=True)
    probe = json.loads(subprocess.check_output(['ffprobe', '-v', 'error', '-show_streams', '-of', 'json', str(out)], timeout=15))
    assert any(s['codec_name'] == 'aac' for s in probe['streams'])
    assert not any(s['disposition']['attached_pic'] for s in probe['streams'])


def test_long_table_of_contents_round_trips(recording: Path, tmp_path: Path) -> None:
    # Tiny chapters exercise MP4's 255-entry chpl limit without a many-hour fixture.
    chapters = [(f'Chương {i + 1}', i * 7) for i in range(256)]
    chapters[-1] = ('結' * 92, chapters[-1][1])
    out = tmp_path / 'long.m4b'
    write_m4b(recording, out, chapters=chapters, title='Sách dài', language='vi')
    result = json.loads(subprocess.check_output(['ffprobe', '-v', 'error', '-show_chapters', '-of', 'json',
                                                 str(out)], timeout=15))
    assert [(c['tags']['title'], round(float(c['start_time']) * 1000)) for c in result['chapters']] == chapters
