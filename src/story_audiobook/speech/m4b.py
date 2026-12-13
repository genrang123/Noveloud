"""Build a chaptered AAC audiobook from an already verified, merged MP3."""

from __future__ import annotations

from collections.abc import Sequence
from decimal import Decimal, InvalidOperation
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from .audio import ffprobe_for_ffmpeg


class InvalidCoverError(ValueError):
    """The optional cover could not be decoded as a bounded JPEG or PNG image."""


# MP4's audio-track language field uses three-letter ISO 639-2/T codes.
_TRACK_LANGUAGES: dict[str, str] = dict(zip(
    'vi en zh ja ko fr de es it pt ru hi th id'.split(),
    'vie eng zho jpn kor fra deu spa ita por rus hin tha ind'.split(), strict=True,
))


def _run(args: list[str], timeout: float) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, timeout=timeout,
                          creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0))


def _escape_chapter_title(title: str) -> str:
    return ''.join('\\' + char if char in '\\;#=\n' else char
                   for char in title.replace('\r\n', '\n').replace('\r', '\n'))


def _prepare_cover(ffmpeg: str, cover: Path, folder: Path) -> Path:
    with cover.open('rb') as image:
        signature = image.read(8)
    if signature.startswith(b'\xff\xd8\xff'):
        demuxer = 'jpeg_pipe'
    elif signature == b'\x89PNG\r\n\x1a\n':
        demuxer = 'png_pipe'
    else:
        raise InvalidCoverError('Expected a JPEG or PNG cover.')
    # Decode only the first image, cap the decoder allocation and discard ancillary metadata.
    normalized = folder / 'art.jpg'
    result = _run([ffmpeg, '-nostdin', '-v', 'error', '-xerror', '-f', demuxer,
                   '-max_pixels', '24000000', '-i', str(cover.resolve()), '-map', '0:v:0',
                   '-frames:v', '1', '-vf', "scale='min(1600,iw)':'min(1600,ih)':force_original_aspect_ratio=decrease",
                   '-map_metadata', '-1', '-c:v', 'mjpeg', '-q:v', '2', '-update', '1', str(normalized)], 60)
    if result.returncode or not normalized.is_file() or not normalized.stat().st_size:
        raise InvalidCoverError('The cover could not be decoded as a JPEG or PNG image.')
    return normalized


def write_m4b(source: Path, destination: Path, *, chapters: Sequence[tuple[str, int]],
              title: str, language: str, author: str = '', narrator: str = '',
              cover: Path | None = None, allow_invalid_cover: bool = False, ffmpeg: str = 'ffmpeg') -> None:
    """Publish only a completed M4B. Chapter starts use milliseconds in the merged audio."""
    source = source.resolve(strict=True)
    destination = destination.resolve()
    if source == destination or not title.strip() or not chapters:
        raise ValueError('A separate output file, book title and chapter list are required.')
    track_language = _TRACK_LANGUAGES.get(language)
    if track_language is None:
        raise ValueError('Unknown audiobook edition language.')
    probe = _run([ffprobe_for_ffmpeg(ffmpeg), '-v', 'error', '-f', 'mp3', '-i', str(source),
                  '-select_streams', 'a:0', '-show_entries', 'stream=duration', '-of', 'csv=p=0'], 120)
    if probe.returncode:
        raise ValueError('Cannot read the duration of the merged MP3.')
    try:
        duration_ms = round(Decimal(probe.stdout.decode('ascii').strip()) * 1000)
    except (InvalidOperation, OverflowError, ValueError) as exc:
        raise ValueError('The merged MP3 has no usable duration.') from exc
    starts = [start for _, start in chapters]
    if starts[0] != 0 or any(type(start) is not int for start in starts):
        raise ValueError('The first chapter must start at zero milliseconds.')
    metadata = [';FFMETADATA1']
    for (name, start), end in zip(chapters, [*starts[1:], duration_ms], strict=True):
        if not name.strip() or end <= start or '\0' in name:
            raise ValueError('Invalid chapter title or time range.')
        metadata.extend(('[CHAPTER]', 'TIMEBASE=1/1000', f'START={start}', f'END={end}',
                         f'title={_escape_chapter_title(name)}'))
    with TemporaryDirectory(dir=destination.parent, prefix='.m4b-') as tmp:
        folder = Path(tmp)
        chapter_file = folder / 'chapters.ffmeta'
        chapter_file.write_text('\n'.join(metadata) + '\n', encoding='utf-8', newline='\n')
        output = folder / 'book.m4b'
        args = [ffmpeg, '-nostdin', '-v', 'error', '-xerror', '-f', 'mp3', '-i', str(source),
                '-f', 'ffmetadata', '-i', str(chapter_file)]
        artwork = None
        if cover is not None:
            try:
                artwork = _prepare_cover(ffmpeg, cover, folder)
            except InvalidCoverError:
                if not allow_invalid_cover:
                    raise
        if artwork is not None:
            args.extend(['-i', str(artwork)])
        args.extend(['-map', '0:a:0', '-map_metadata', '1', '-map_chapters', '1',
                     '-c:a', 'aac', '-b:a', '96k', '-metadata:s:a:0', f'language={track_language}',
                     '-metadata', 'media_type=2', '-metadata', 'genre=Audiobook', '-metadata', f'title={title}',
                     '-metadata', f'album={title}'])
        if author:
            args.extend(['-metadata', f'artist={author}', '-metadata', f'album_artist={author}'])
        if narrator:
            # The standard MP4 writer atom is widely exposed as "composer" in tag readers.
            args.extend(['-metadata', f'composer={narrator}'])
        if artwork is not None:
            args.extend(['-map', '2:v:0', '-c:v', 'copy', '-disposition:v:0', 'attached_pic'])
        # Nero's optional chpl atom has one-byte count and title-length fields.
        # For large tables a single, complete QuickTime chapter track is preferable.
        fits_chpl = len(chapters) <= 255 and all(len(name.encode('utf-8')) <= 255 for name, _ in chapters)
        movflags = '+faststart' if fits_chpl else '+faststart+disable_chpl'
        args.extend(['-movflags', movflags, '-f', 'ipod', str(output)])
        result = _run(args, max(300, duration_ms / 1000))
        if result.returncode or not output.is_file() or not output.stat().st_size:
            raise RuntimeError('FFmpeg could not encode the M4B audiobook.')
        os.replace(output, destination)
