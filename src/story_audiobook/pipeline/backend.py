from __future__ import annotations

import hashlib
import inspect
import json
import os
import re
import sqlite3
import stat
import tempfile
import unicodedata
import wave
from collections.abc import Callable, Iterator
from concurrent.futures import FIRST_COMPLETED, Future, ThreadPoolExecutor, wait
from dataclasses import dataclass
from itertools import groupby
from pathlib import Path
from threading import Event
from time import monotonic
from typing import Any, cast
from uuid import uuid4

from ..errors import PausedError
from ..speech import omni_presets
from ..speech.audio import (
    EncodedAudio,
    MergedAudio,
    clip_key,
    encode_chapter,
    merge_chapters,
    pcm16_has_definite_peak,
    wav_has_audible_signal,
)
from ..chat.chat_client import ChatClient, is_clean_cancel
from ..chat.diagnostics import record_failure
from ..projects.audio_integrity import (
    hash_staged_file,
    matches_audio_digest,
    open_regular_audio,
    parse_chapter_receipt,
)
from ..projects.exports import write_text
from ..json_types import is_dict
from ..speech.local_tts import (
    TtsConfig, TtsSession, Voice, fast_voice_catalog, model_identity, save_cached_voices,
)
from ..speech.reading import has_paragraph_break, pause_target, reading_breaks
from .rerun_progress import RerunProgress, rerun_prescan
from .script_pipeline import (
    DialogueNarratorSpeakerError,
    analyze_chapter,
    is_dialogue_narrator_span,
    is_original_chapter,
    is_original_language,
    previous_translation_sample,
    source_language_for_volume,
    translate_chapter,
    validate_chapter,
    voice_role_for_span,
)
from ..projects.store import Chapter, Project, is_recipe_fingerprint, language_code, table_exists

__all__ = [
    'ChapterAudioRecipe',
    'Runner',
    'UncertainError',
    'build_chapter_audio_recipe',
    'expected_chapter_audio_fingerprint',
    'is_recipe_fingerprint',
    '_array',
    '_object',
    '_digest',
    '_STR',
    '_INT',
    '_VOICE_SCHEMA',
]


class UncertainError(ValueError):
    pass

_SPEECH_CHUNK = 280




def _object(**properties: dict[str, Any]) -> dict[str, Any]:
    return {'type': 'object', 'properties': properties, 'required': list(properties),
            'additionalProperties': False}


def _array(items: dict[str, Any]) -> dict[str, Any]:
    return {'type': 'array', 'items': items}


_STR = {'type': 'string'}
_INT = {'type': 'integer'}
_VOICE_SCHEMA = _object(assignments=_array(_object(role=_STR, voice=_STR)))


def _chunks(text: str, limit: int) -> Iterator[tuple[int, str]]:
    start = 0
    while start < len(text):
        end = min(start + limit, len(text))
        if end < len(text):
            middle = start + limit // 2
            for boundary in ('\n', '。', '！', '？', '। ', '।', '؟ ', '؟', '、', '. ', ' '):
                cut = text.rfind(boundary, middle, end)
                if cut != -1:
                    end = cut + len(boundary)
                    break
            else:
                while end > middle and unicodedata.category(text[end]).startswith('M'):
                    end -= 1
        yield start, text[start:end]
        start = end


def _speech_parts(text: str, breaks: set[int]) -> Iterator[tuple[int, int, str]]:
    start = 0
    last_word_end = len(text.rstrip())
    for end in sorted({end for end in breaks if end < last_word_end} | {len(text)}):
        while end < len(text) and text[end].isspace():
            end += 1
        for offset, part in _chunks(text[start:end], _SPEECH_CHUNK):
            if any(char.isalnum() for char in part):
                lo = start + offset
                yield lo, lo + len(part.rstrip()), part
        start = end


def _digest(*values: object) -> str:
    return hashlib.sha256(json.dumps(values, ensure_ascii=False, sort_keys=True,
                                    separators=(',', ':')).encode('utf-8')).hexdigest()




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


def _language_for_role(version: str, original_language: str) -> str:
    return language_code(original_language) if version == 'original' else language_code(version)


def _usable_cached_clip(path: Path) -> bool:
    if not path.is_file():
        return False
    try:
        if path.stat().st_size <= 0:
            return False
        with path.open('rb') as fh:
            head = fh.read(12)
    except OSError:
        return False
    if head[:4] == b'RIFF' and head[8:12] == b'WAVE':
        try:
            with wave.open(os.fspath(path), 'rb') as wf:
                if wf.getcomptype() != 'NONE':
                    return False
                frames = wf.getnframes()
                channels = wf.getnchannels()
                sampwidth = wf.getsampwidth()
                framerate = wf.getframerate()
                frame_bytes = channels * sampwidth
                if frames <= 0 or channels <= 0 or sampwidth not in {1, 2, 3, 4} or framerate <= 0:
                    return False
                expected_bytes = frames * frame_bytes
                read_bytes = 0
                has_signal = False
                # Read to EOF even after a loud peak. getnframes() rounds down partial frames.
                while chunk := wf.readframes(65_536):
                    if len(chunk) % frame_bytes:
                        return False
                    read_bytes += len(chunk)
                    if not has_signal:
                        if sampwidth == 2:
                            has_signal = pcm16_has_definite_peak(chunk)
                        elif sampwidth == 1:
                            has_signal = any(byte != 128 for byte in chunk)
                        else:
                            has_signal = any(chunk)
                if read_bytes != expected_bytes:
                    return False
                if sampwidth == 2 and not has_signal:
                    return wav_has_audible_signal(path)
                return has_signal
        except (wave.Error, EOFError, OSError, RuntimeError):
            # wave raises RuntimeError when a chunk seeks beyond the RIFF boundary.
            return False
    return True


@dataclass(frozen=True)
class ChapterAudioRecipe:
    """Authoritative synthesis recipe and SHA-256 fingerprint for one chapter."""

    fingerprint: str
    recipes: list[tuple[str, str, str, int]]
    pauses: list[int]
    used_voice_ids: tuple[str, ...] = ()
    role_voices: tuple[tuple[str, tuple[str, ...]], ...] = ()


def build_chapter_audio_recipe(
    project: Project,
    chapter: Chapter,
    version: str,
    identity: str,
    language: str,
    voices: set[str] | None = None,
    *,
    emotion_voices: dict[tuple[str, str], str] | None = None,
    voice_revisions: dict[str, str] | None = None,
    assignments: dict[str, tuple[str, str, bool]] | None = None,
    pause: Callable[[], bool] | None = None,
    progress: Callable[[str], None] | None = None,
    read_only: bool = False,
) -> ChapterAudioRecipe | None:
    """Compute the authoritative clip recipe and fingerprint for one chapter.

    Returns None only when *pause* signals cancellation.
    """
    validate_chapter(project, chapter.id, version, read_only=read_only)
    use_original_text = (version == 'original') or is_original_chapter(project, chapter, version)
    spans = project.spans(chapter.id, '' if use_original_text else version)
    role_assignments = (
        assignments
        if assignments is not None
        else project.voice_assignments(version, identity.partition(':')[0])
    )
    hints = (
        project.reading_pauses(chapter.id, 'original' if use_original_text else version)
        if table_exists(project.db, 'reading_pauses')
        else {}
    )
    original_hints = (
        {unit + offset: level for (unit, offset), level in hints.items()}
        if use_original_text
        else {}
    )
    recipes: list[tuple[str, str, str, int]] = []
    pauses: list[int] = []
    previous: tuple[int, int, str, int, str, str, bool, str | None] | None = None
    missing_emotions: set[tuple[str, str]] = set()
    is_omnivoice = identity.startswith('omnivoice:')
    emotion_task = is_omnivoice and emotion_voices is not None
    revisions: dict[str, str] = voice_revisions if voice_revisions is not None else {}
    matched_emotions = neutral_fallbacks = base_fallbacks = 0
    actor_base_voice: dict[str, tuple[str, str]] = {}
    used_voice_ids_set: set[str] = set()
    role_voice_map: dict[str, set[str]] = {}
    if emotion_task and progress is not None:
        progress(f'{chapter.title} · Cảm xúc: đang tự chọn mẫu cho hội thoại…')
    for span in spans:
        if pause is not None and pause():
            return None
        if not span.text.strip():
            continue
        if use_original_text:
            text = span.text
        elif span.translation is None or not span.translation.strip() or span.stale or span.source_copy:
            raise ValueError(f'{chapter.title}: bản dịch còn thiếu hoặc cần xem lại.')
        else:
            text = span.translation
        role = voice_role_for_span(project, span, read_only=read_only)
        pause_role = 'narrator' if span.role == 'narrator' else role
        assignment = role_assignments.get(role)
        if (
            assignment is None
            or assignment[0] != identity
            or not assignment[1]
            or (voices is not None and assignment[1] not in voices)
        ):
            raise ValueError(f'{chapter.title}: còn vai chưa có giọng hợp lệ cho model và ngôn ngữ này.')
        base_voice = assignment[1]
        actor_key = (
            span.pov_character_id
            if span.segment_type in {'narration', 'inner_thought'}
            and span.pov_type == 'first_person' and span.pov_character_id
            else span.speaker_id or role
        )
        previous_actor = actor_base_voice.get(actor_key)
        if previous_actor is not None and previous_actor != (role, base_voice):
            raise ValueError(
                f'{chapter.title}: cùng một nhân vật bị gán hai giọng nền khác nhau ({previous_actor[0]} / {role}).'
            )
        actor_base_voice[actor_key] = (role, base_voice)
        voice = base_voice
        if span.segment_type == 'dialogue' and emotion_task and emotion_voices is not None:
            emotion = (span.emotion or 'neutral').strip().lower()
            selected = emotion_voices.get((base_voice, emotion))
            neutral = emotion_voices.get((base_voice, 'neutral'))
            if selected is not None:
                matched_emotions += 1
            elif neutral is not None:
                neutral_fallbacks += 1
            else:
                base_fallbacks += 1
            if selected is None and emotion != 'neutral' and (base_voice, emotion) not in missing_emotions:
                missing_emotions.add((base_voice, emotion))
                if progress is not None:
                    fallback = 'mẫu neutral' if neutral is not None else 'giọng gốc'
                    progress(f'{chapter.title} · Chưa có mẫu {emotion} cho giọng {base_voice}; dùng {fallback}.')
            voice = selected or neutral or base_voice
        breaks = reading_breaks(text)
        source_end = span.start + len(span.text.rstrip())
        for lo, end, part in _speech_parts(text, breaks):
            if previous is not None:
                prev_span, prev_source_end, prev_text, prev_end, prev_part, prev_role, sentence, level = previous
                head = lo + len(part) - len(part.lstrip())
                if prev_span == span.id:
                    paragraph = has_paragraph_break(text[prev_end:head])
                else:
                    source_start = span.start + len(span.text) - len(span.text.lstrip())
                    paragraph = (has_paragraph_break(chapter.text[prev_source_end:source_start])
                                 or has_paragraph_break(prev_text[prev_end:] + text[:head]))
                pauses.append(pause_target(prev_part, part, paragraph, prev_role, pause_role, level, sentence=sentence))
            level = (original_hints.get(span.start + end) if use_original_text else hints.get((span.id, end)))
            previous = (span.id, source_end, text, end, part, pause_role, end in breaks, level)
            voice_rev = revisions.get(voice, '') if is_omnivoice else ''
            recipes.append((clip_key(part, identity, voice, language, voice_revision=voice_rev), part, voice, span.id))
            used_voice_ids_set.add(voice)
            role_voice_map.setdefault(role, set()).add(voice)
    if emotion_task and progress is not None:
        progress(f'{chapter.title} · Cảm xúc: {matched_emotions} đoạn khớp mẫu, '
                 f'{neutral_fallbacks} đoạn dùng neutral, {base_fallbacks} đoạn dùng giọng gốc. '
                 'Giữ nguyên giọng kể và độc thoại nội tâm.')
    fingerprint = _digest('mp3-mono-24k-128k-pause-v1', [key for key, _, _, _ in recipes], pauses)
    return ChapterAudioRecipe(
        fingerprint=fingerprint,
        recipes=recipes,
        pauses=pauses,
        used_voice_ids=tuple(sorted(used_voice_ids_set)),
        role_voices=tuple((r, tuple(sorted(vids))) for r, vids in sorted(role_voice_map.items())),
    )


def expected_chapter_audio_fingerprint(
    project: Project,
    chapter: Chapter,
    version: str,
    identity: str,
    language: str,
    voices: set[str] | None = None,
    *,
    emotion_voices: dict[tuple[str, str], str] | None = None,
    voice_revisions: dict[str, str] | None = None,
    assignments: dict[str, tuple[str, str, bool]] | None = None,
) -> str | None:
    """Read-only calculation of the authoritative chapter audio fingerprint, or None if invalid/incomplete."""
    if not identity:
        return None
    try:
        recipe = build_chapter_audio_recipe(
            project,
            chapter,
            version,
            identity,
            language,
            voices,
            emotion_voices=emotion_voices,
            voice_revisions=voice_revisions,
            assignments=assignments,
            read_only=True,
        )
    except (ValueError, DialogueNarratorSpeakerError, sqlite3.Error):
        return None
    return recipe.fingerprint if recipe is not None else None




class Runner:
    def __init__(self, project: Project):
        self.project = project

    def chapter_state(self, chapter: int, kind: str, version: str, state: str) -> None:
        with self.project.script_transaction():
            self.project.db.execute('INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)',
                                    (chapter, kind, version, state))



    @staticmethod
    def emotion_voices(catalog: list[Voice]) -> dict[tuple[str, str], str]:
        return {(voice.base_voice_id, voice.emotion): voice.id for voice in catalog if voice.base_voice_id}

    @staticmethod
    def voice_revisions(catalog: list[Voice]) -> dict[str, str]:
        return {voice.id: voice.audio_revision for voice in catalog if voice.audio_revision}

    @staticmethod
    def _session_voice_revisions(session: Any, language: str) -> dict[str, str]:
        voices_fn = getattr(session, 'voices', None)
        if callable(voices_fn):
            try:
                entries: object = voices_fn(language)
            except TypeError:
                entries = voices_fn()
            except RuntimeError:
                entries = None
            if isinstance(entries, list):
                items = cast(list[object], entries)
                return {
                    voice.id: voice.audio_revision
                    for voice in items
                    if isinstance(voice, Voice) and voice.audio_revision
                }
        voice_dir = getattr(getattr(session, 'config', None), 'voice_dir', None)
        if isinstance(voice_dir, Path) and voice_dir.is_dir():
            return {
                sample.id: sample.audio_revision
                for sample in omni_presets.read_omni_samples(voice_dir)
                if sample.audio_revision
            }
        return {}

    def audio_chapter(self, chapter: Chapter, version: str, session: TtsSession, identity: str,
                       language: str, voices: set[str], pause: Callable[[], bool], *,
                       progress: Callable[[str], None] | None = None,
                       force: bool = False,
                       production_id: str | None = None,
                       emotion_voices: dict[tuple[str, str], str] | None = None,
                       voice_revisions: dict[str, str] | None = None) -> bool:
        is_omnivoice = identity.startswith('omnivoice:')
        revisions: dict[str, str] = (
            voice_revisions
            if voice_revisions is not None
            else (self._session_voice_revisions(session, language) if is_omnivoice else {})
        )
        recipe = build_chapter_audio_recipe(
            self.project,
            chapter,
            version,
            identity,
            language,
            voices,
            emotion_voices=emotion_voices,
            voice_revisions=revisions,
            pause=pause,
            progress=progress,
            read_only=False,
        )
        if recipe is None:
            return False
        fingerprint = recipe.fingerprint
        checkpoint = (RerunProgress(self.project, production_id, chapter.id, version)
                      if force and production_id is not None else None)
        if (checkpoint is not None and checkpoint.load('audio', 0, fingerprint) is not None
                and self.project.chapter_audio_file_matches(
                    chapter.id, version, expected_fingerprint=fingerprint,
                    require_current=True, strict_fingerprint=True,
                )):
            return not pause()
        recipes = recipe.recipes
        pauses = recipe.pauses
        output = self.project.audio_path(chapter.id, version)
        encoded_audio: EncodedAudio | None = None
        re_encoded = False
        needs_reencode = force or not self.project.chapter_audio_file_matches(
            chapter.id,
            version,
            expected_fingerprint=fingerprint,
            require_current=False,
            strict_fingerprint=True,
        )
        if needs_reencode:
            cache = self.project.output_root / 'clips'
            if cache.resolve().parent != self.project.output_root:
                raise ValueError('Thư mục WAV trỏ ra ngoài dự án.')
            cache.mkdir(exist_ok=True)
            clips = [cache / f'{key}.wav' for key, _, _, _ in recipes]
            clip_span_ids = [span_id for _, _, _, span_id in recipes]
            batch_size = 8 if identity.partition(':')[0] == 'omnivoice' else 1
            jobs: list[tuple[int, str, str, str, Path]] = []
            seen: set[str] = set()
            for index, ((key, text, voice, _), clip) in enumerate(zip(recipes, clips), 1):
                if pause():
                    return False
                usable = (not force) and _usable_cached_clip(clip)
                if not usable and clip.exists():
                    try:
                        clip.unlink(missing_ok=True)
                    except OSError:
                        pass
                if not usable and key not in seen:
                    jobs.append((index, key, text, voice, clip))
                    seen.add(key)
            if batch_size > 1:
                jobs.sort(key=lambda item: len(item[2]))

            def flush() -> None:
                with tempfile.TemporaryDirectory(dir=cache, prefix='.tts_batch_') as batch_dir:
                    batch_root = Path(batch_dir)
                    temporary = [batch_root / f'{uuid4().hex}.wav' for _ in pending]
                    try:
                        if batch_size > 1:
                            batch_kwargs: dict[str, Any] = {}
                            if _accepts_kwarg(session.synthesize_batch, 'pause'):
                                batch_kwargs['pause'] = pause
                            session.synthesize_batch(
                                [(text, voice, language, path)
                                 for (_, _, text, voice, _), path in zip(pending, temporary)],
                                **batch_kwargs,
                            )
                        else:
                            _, _, text, voice, _ = pending[0]
                            synth_kwargs: dict[str, Any] = {}
                            if _accepts_kwarg(session.synthesize, 'pause'):
                                synth_kwargs['pause'] = pause
                            session.synthesize(text, voice, language, temporary[0], **synth_kwargs)
                        for (_, key, _, _, clip), path in zip(pending, temporary):
                            os.replace(path, clip)
                    except PausedError:
                        raise
                    except Exception as exc:
                        details = getattr(exc, '_tts_diagnostics', {})
                        failed = details.get('batch_index') if is_dict(details) else None
                        position = failed if type(failed) is int and 0 <= failed < len(pending) else 0
                        index, key, text, voice, _ = pending[position]
                        setattr(exc, '_tts_context', {
                            'clip_key': key, 'clip_index': index, 'batch_size': len(pending),
                            'engine': identity.partition(':')[0], 'voice_id': voice,
                            'device': getattr(getattr(session, 'config', None), 'device', None),
                        })
                        record_failure(self.project.root, exc, stage='audio', chapter=chapter.id,
                                       unit=index, text_chars=len(text), reason='TTS clip generation failed')
                        raise
            try:
                for start in range(0, len(jobs), batch_size):
                    if pause():
                        return False
                    pending = jobs[start:start + batch_size]
                    if progress is not None:
                        progress(f'{chapter.title} · clip {start}/{len(jobs)} cần tạo · batch {len(pending)}')
                    flush()
                    if progress is not None:
                        progress(f'{chapter.title} · clip {start + len(pending)}/{len(jobs)} cần tạo')
            except PausedError:
                return False
            if pause():
                return False
            if progress is not None:
                progress(f'{chapter.title} · ghép {len(recipes)} clip thành MP3')

            def _fence() -> None:
                self.project.fence_chapter_audio_index(chapter.id, version)

            encode_kwargs: dict[str, Any] = {'pauses_ms': pauses}
            if _accepts_kwarg(encode_chapter, 'clip_span_ids'):
                encode_kwargs['clip_span_ids'] = clip_span_ids
            if _accepts_kwarg(encode_chapter, 'before_replace'):
                encode_kwargs['before_replace'] = _fence
            else:
                _fence()
            if _accepts_kwarg(encode_chapter, 'pause'):
                encode_kwargs['pause'] = pause
            try:
                raw_encoded: Any = encode_chapter(clips, output, **encode_kwargs)
            except PausedError:
                return False
            if isinstance(raw_encoded, EncodedAudio):
                encoded_audio = raw_encoded
            re_encoded = True

        if not re_encoded and pause():
            return False

        if encoded_audio is not None:
            if encoded_audio.file_size is not None and encoded_audio.file_mtime_ns is not None:
                file_size = encoded_audio.file_size
                file_mtime_ns = encoded_audio.file_mtime_ns
            else:
                st = output.stat()
                file_size = st.st_size
                file_mtime_ns = st.st_mtime_ns
            chapter_published_changed = False
            if encoded_audio.file_sha256 is not None:
                try:
                    with open_regular_audio(output) as published_handle:
                        post_st = os.fstat(published_handle.fileno())
                        chapter_published_changed = (
                            post_st.st_size != file_size
                            or post_st.st_mtime_ns != file_mtime_ns
                            or (encoded_audio.file_ino != 0 and post_st.st_ino != 0 and post_st.st_ino != encoded_audio.file_ino)
                            or (encoded_audio.file_dev != 0 and post_st.st_dev != 0 and post_st.st_dev != encoded_audio.file_dev)
                            or not matches_audio_digest(published_handle, encoded_audio.file_sha256)
                        )
                except OSError:
                    chapter_published_changed = True
            with self.project.script_transaction():
                self.project.save_chapter_audio_index(
                    chapter.id,
                    version,
                    audio_fingerprint=fingerprint,
                    file_size=file_size,
                    file_mtime_ns=file_mtime_ns,
                    sample_rate=encoded_audio.sample_rate,
                    frame_count=encoded_audio.frame_count,
                    peaks=encoded_audio.peaks,
                    cues=[
                        (cue.ordinal, cue.span_id, cue.start_frame, cue.end_frame)
                        for cue in encoded_audio.cues
                    ],
                    file_sha256=encoded_audio.file_sha256,
                    receipt_stale=chapter_published_changed,
                )
                self.project.invalidate_audio_exports(chapter.id, version)
                if checkpoint is not None and not chapter_published_changed:
                    checkpoint.finish('audio', fingerprint)
            if chapter_published_changed:
                raise RuntimeError(
                    f'Tệp MP3 chương {output.name} đã bị thay đổi bên ngoài sau khi xuất; '
                    'không ghi nhận bản trên đĩa là hiện hành.'
                )
        elif re_encoded or not self.project.chapter_audio_file_matches(
            chapter.id,
            version,
            expected_fingerprint=fingerprint,
            require_current=True,
            strict_fingerprint=True,
        ):
            with self.project.script_transaction():
                self.project.db.execute('INSERT OR REPLACE INTO audio VALUES (?,?,?,1)',
                                        (chapter.id, version, fingerprint))
                if re_encoded:
                    self.project.invalidate_audio_exports(chapter.id, version)
                if checkpoint is not None:
                    checkpoint.finish('audio', fingerprint)
        cache = self.project.output_root / 'clips'
        if cache.resolve().parent != self.project.output_root:
            raise ValueError('Thư mục WAV trỏ ra ngoài dự án.')
        for key, _, _, _ in recipes:
            (cache / f'{key}.wav').unlink(missing_ok=True)
        return True

    def merge_audio(self, chapters: list[Chapter], version: str, volume_id: int | None,
                    progress: Callable[[str], None], *, merge: Callable[[list[Path], Path], Any] | None = None,
                    keep_chapter_files: bool = False) -> Path:
        output = self.project.audio_path(chapters[0].id, version).with_name(
            'toan-bo.mp3' if volume_id is None else f'tap-{volume_id:04d}.mp3')
        paths = [self.project.audio_path(c.id, version) for c in chapters]
        progress(f'Đang ghép {len(chapters)} chương thành {output.name}…')
        merge_fn: Callable[[list[Path], Path], Any] = merge_chapters if merge is None else merge
        raw_merged: Any = merge_fn(paths, output)
        if isinstance(raw_merged, MergedAudio):
            merged = raw_merged
            try:
                with open_regular_audio(output) as published_handle:
                    post_st = os.fstat(published_handle.fileno())
                    published_changed = (
                        not stat.S_ISREG(post_st.st_mode)
                        or post_st.st_size != merged.file_size
                        or post_st.st_mtime_ns != merged.file_mtime_ns
                        or (merged.file_ino != 0 and post_st.st_ino != 0 and post_st.st_ino != merged.file_ino)
                        or (merged.file_dev != 0 and post_st.st_dev != 0 and post_st.st_dev != merged.file_dev)
                        or not matches_audio_digest(published_handle, merged.sha256)
                    )
            except OSError:
                published_changed = True
        else:
            digest, st = hash_staged_file(output)
            merged = MergedAudio(
                file_size=int(st.st_size),
                file_mtime_ns=int(st.st_mtime_ns),
                sha256=digest,
                file_ino=int(st.st_ino),
                file_dev=int(st.st_dev),
            )
            published_changed = False
        chapter_ids = [c.id for c in chapters]
        fp_by_chapter: dict[int, str] = {}
        for offset in range(0, len(chapter_ids), 900):
            chunk = chapter_ids[offset:offset + 900]
            placeholders = ','.join('?' * len(chunk))
            for cid, fp in self.project.db.execute(
                f'SELECT chapter, fingerprint FROM audio WHERE version=? AND chapter IN ({placeholders})',
                (version, *chunk),
            ):
                fp_by_chapter[int(cid)] = str(fp)
        receipt: dict[str, Any] = {
            'chapters': [[c.id, fp_by_chapter[c.id]] for c in chapters],
            'file': [merged.file_size, merged.file_mtime_ns],
            'sha256': merged.sha256,
        }
        if published_changed:
            receipt['stale'] = True
        receipt_key = f'audio_export:{version}:{volume_id if volume_id is not None else "all"}'
        self.project.set_setting(receipt_key, json.dumps(receipt))
        if published_changed:
            raise RuntimeError(
                f'Tệp MP3 ghép {output.name} đã bị thay đổi bên ngoài sau khi xuất; '
                'đã giữ nguyên tệp gốc của từng chương và tệp trên đĩa.'
            )
        if not keep_chapter_files:
            try:
                with open_regular_audio(output) as verified_out:
                    for chapter, path in zip(chapters, paths):
                        cur_st = os.fstat(verified_out.fileno())
                        path_st = os.lstat(output)
                        if (
                            not stat.S_ISREG(path_st.st_mode)
                            or not os.path.samestat(cur_st, path_st)
                            or cur_st.st_size != merged.file_size
                            or cur_st.st_mtime_ns != merged.file_mtime_ns
                            or not matches_audio_digest(verified_out, merged.sha256)
                        ):
                            receipt['stale'] = True
                            self.project.set_setting(receipt_key, json.dumps(receipt))
                            raise RuntimeError(
                                f'Tệp MP3 ghép {output.name} đã bị thay đổi bên ngoài trước khi dọn tệp chương; '
                                'đã giữ lại các chương còn lại và tệp trên đĩa.'
                            )
                        raw_ch_receipt = self.project.setting(f'chapter_audio_receipt:{version}:{chapter.id}')
                        if raw_ch_receipt:
                            parsed_ch = parse_chapter_receipt(raw_ch_receipt)
                            if parsed_ch is None:
                                continue
                            try:
                                with open_regular_audio(path) as ch_handle:
                                    if not matches_audio_digest(ch_handle, parsed_ch.sha256):
                                        continue
                            except OSError:
                                continue
                        try:
                            path.unlink(missing_ok=True)
                        except OSError:
                            # Chapter MP3 may currently be open in the in-app audio player on Windows.
                            pass
            except OSError as exc:
                receipt['stale'] = True
                self.project.set_setting(receipt_key, json.dumps(receipt))
                raise RuntimeError(
                    f'Tệp MP3 ghép {output.name} không còn hợp lệ trước khi dọn tệp chương; '
                    'đã giữ nguyên tệp gốc của từng chương.'
                ) from exc
        progress(f'Đã xuất MP3: {output}')
        return output

    def _build_volume_context(self, volume_id: int, target: str) -> dict[str, Any]:
        from ..projects import registry, volume_prescan
        from ..projects.series_context import earlier_background

        with self.project.script_transaction():
            earlier = {cid for cid, in self.project.db.execute(
                'SELECT id FROM active_chapters WHERE volume_id<? AND included=1', (volume_id,))}
            povs = {cid: volume_prescan.chapter_pov(self.project, cid)
                    for cid, in self.project.db.execute(
                        'SELECT id FROM active_chapters WHERE volume_id=? AND included=1', (volume_id,))}
            return {
                'registry': [{key: row[key] for key in ('id', 'canonical_name', 'aliases', 'gender', 'traits')}
                             for row in registry.registry(self.project, target)],
                'background': earlier_background(self.project, volume_id),
                'facts': [{'chapter': cid, 'title': title, 'kind': kind, 'claim': claim,
                           'quote': quote, 'provenance': provenance}
                          for cid, title, _, kind, claim, quote, provenance in self.project.fact_rows()
                          if cid in earlier],
                'chapter_povs': povs,
                'glossary': self.project.glossary(target),
                'style_guide': self.project.setting('translation_style').strip(),
                'previous_translation_sample': previous_translation_sample(
                    self.project, target, volume_id=volume_id),
                'prior_pov_character_ids': sorted({row[0] for row in self.project.db.execute('''
                    SELECT DISTINCT s.pov_character_id FROM spans s JOIN active_chapters c ON c.id=s.chapter
                    WHERE c.volume_id<? AND c.included=1 AND s.pov_type='first_person' AND s.pov_character_id IS NOT NULL''',
                    (volume_id,))} | {pov['pov_character_id'] for pov in povs.values()
                                     if pov and pov['pov_character_id'] is not None}),
            }

    def _chapter_concurrency(self) -> int:
        try:
            return max(1, min(8, int(self.project.setting('chapter_concurrency', '3'))))
        except ValueError as exc:
            raise ValueError('Số chương chạy đồng thời phải là số nguyên từ 1 đến 8.') from exc

    def analyze_chapters(
        self,
        chapters: list[Chapter],
        chat: ChatClient,
        retry_uncertain: bool | set[tuple[int, str, str, int]] = False,
        pause: Callable[[], bool] = lambda: False,
        progress: Callable[[str], None] = lambda _: None,
        *,
        version: str | None = None,
        force: bool = False,
        staged: bool = False,
        force_prescan: bool = False,
        production_id: str | None = None,
    ) -> None:
        """Phase 1 runner: prescan eligible volumes and analyze selected chapters (0 translation/voice calls)."""
        from ..projects import volume_prescan

        selected = sorted((c for c in chapters if c.included and c.text.strip()), key=lambda c: (c.volume_id, c.id))
        active = {cid for cid, in self.project.db.execute('SELECT id FROM active_chapters')}
        if any(c.id not in active for c in selected):
            raise ValueError('Chương không thuộc lượt chạy đang chọn.')
        if not self.project.has_consent(chat.config.base_url):
            raise ValueError('Cần cấp quyền gửi nội dung đến đúng địa chỉ máy chủ trước.')
        target = language_code(version if version is not None else self.project.setting('target_language', 'vi'))
        for volume_id, grouped in groupby(selected, key=lambda c: c.volume_id):
            if pause():
                return
            jobs = list(grouped)
            if not volume_prescan.eligible(self.project, volume_id):
                self._run_chapters(
                    jobs, 'analyze', '', pause, progress,
                    lambda c: analyze_chapter(
                        self.project, c, chat, version=target,
                        retry_uncertain=retry_uncertain, pause=pause, progress=progress,
                        force=force, staged=staged, production_id=production_id,
                    ),
                    preserve_done_on_abort=staged,
                )
                if pause() or any(self.project.status(c.id, 'analyze', '') != 'done' for c in jobs):
                    return
                continue
            if force_prescan and production_id is not None:
                scanned = rerun_prescan(self.project, volume_id, chat, production_id, retry_uncertain, pause, progress)
            else:
                scanned = volume_prescan.prescan_volume(
                    self.project, volume_id, chat,
                    retry_uncertain=retry_uncertain, pause=pause, progress=progress,
                    force=force_prescan,
                )
            if not scanned or pause():
                return
            concurrency = self._chapter_concurrency()
            context = self._build_volume_context(volume_id, target)
            if not self._run_parallel_chapters(
                jobs, chat, target, concurrency, context,
                retry_uncertain, pause, progress,
                phase='analyze', run_kind='analyze', run_version='',
                force=force, staged=staged, production_id=production_id,
            ):
                return

    def translate_chapters(
        self,
        chapters: list[Chapter],
        chat: ChatClient | None,
        retry_uncertain: bool | set[tuple[int, str, str, int]] = False,
        pause: Callable[[], bool] = lambda: False,
        progress: Callable[[str], None] = lambda _: None,
        *,
        version: str | None = None,
        force: bool = False,
        staged: bool = False,
        production_id: str | None = None,
    ) -> None:
        """Phase 2 runner: translate persisted Phase-1 spans (0 analyze/prescan/reconcile/voice calls)."""
        selected = sorted((c for c in chapters if c.included and c.text.strip()), key=lambda c: (c.volume_id, c.id))
        active = {cid for cid, in self.project.db.execute('SELECT id FROM active_chapters')}
        if any(c.id not in active for c in selected):
            raise ValueError('Chương không thuộc lượt chạy đang chọn.')
        target = language_code(version if version is not None else self.project.setting('target_language', 'vi'))
        needs_ai = any(not is_original_chapter(self.project, c, target) for c in selected)
        if needs_ai:
            if chat is None:
                raise ValueError('Sách còn phần chưa dịch; cần máy chủ AI đã cấu hình.')
            if not self.project.has_consent(chat.config.base_url):
                raise ValueError('Cần cấp quyền gửi nội dung đến đúng địa chỉ máy chủ trước.')
        concurrency = self._chapter_concurrency()
        for volume_id, grouped in groupby(selected, key=lambda c: c.volume_id):
            if pause():
                return
            jobs = list(grouped)
            if is_original_language(source_language_for_volume(self.project, volume_id), target):
                self._run_chapters(
                    jobs, 'translate', target, pause, progress,
                    lambda c: translate_chapter(
                        self.project, c, None, version=target,
                        retry_uncertain=retry_uncertain, pause=pause, progress=progress,
                        force=force, staged=staged, production_id=production_id,
                    ),
                    preserve_done_on_abort=staged,
                )
                if pause() or any(self.project.status(c.id, 'translate', target) != 'done' for c in jobs):
                    return
                continue
            assert chat is not None
            if concurrency <= 1 or len(jobs) == 1:
                self._run_chapters(
                    jobs, 'translate', target, pause, progress,
                    lambda c: translate_chapter(
                        self.project, c, chat, version=target,
                        retry_uncertain=retry_uncertain, pause=pause, progress=progress,
                        force=force, staged=staged, production_id=production_id,
                    ),
                    preserve_done_on_abort=staged,
                )
                if pause() or any(self.project.status(c.id, 'translate', target) != 'done' for c in jobs):
                    return
                continue
            context = self._build_volume_context(volume_id, target)
            if not self._run_parallel_chapters(
                jobs, chat, target, concurrency, context,
                retry_uncertain, pause, progress,
                phase='translate', run_kind='translate', run_version=target,
                force=force, staged=staged, production_id=production_id,
            ):
                return

    def _run_parallel_chapters(
        self,
        chapters: list[Chapter],
        chat: ChatClient,
        version: str,
        concurrency: int,
        context: dict[str, Any],
        retry_uncertain: bool | set[tuple[int, str, str, int]],
        pause: Callable[[], bool],
        progress: Callable[[str], None],
        *,
        phase: str = 'analyze',
        run_kind: str = 'analyze',
        run_version: str = '',
        force: bool = False,
        staged: bool = False,
        production_id: str | None = None,
    ) -> bool:
        stopped = Event()

        def stop_check() -> bool:
            return stopped.is_set() or pause()

        def process(chapter: Chapter) -> bool:
            try:
                with self.project.open_worker() as worker:
                    runner = Runner(worker)
                    if stop_check():
                        stopped.set()
                        return False
                    prior_row = (
                        worker.db.execute(
                            'SELECT state FROM chapter_runs WHERE chapter=? AND kind=? AND version=?',
                            (chapter.id, run_kind, run_version),
                        ).fetchone()
                        if staged
                        else None
                    )
                    preserve_done = staged and prior_row is not None and prior_row[0] == 'done'
                    if not preserve_done:
                        runner.chapter_state(chapter.id, run_kind, run_version, 'running')
                    started = monotonic()
                    try:
                        if phase == 'translate':
                            done = translate_chapter(
                                worker, chapter, chat, version=version, context=context,
                                retry_uncertain=retry_uncertain, pause=pause, progress=progress,
                                force=force, staged=staged, production_id=production_id,
                            )
                        else:
                            done = analyze_chapter(
                                worker, chapter, chat, version=version, context=context,
                                retry_uncertain=retry_uncertain, pause=pause, progress=progress,
                                force=force, staged=staged, production_id=production_id,
                            )
                    except UncertainError:
                        stopped.set()
                        if not preserve_done:
                            runner.chapter_state(chapter.id, run_kind, run_version, 'pending')
                        raise
                    except Exception as exc:
                        stopped.set()
                        if is_clean_cancel(exc):
                            if not preserve_done:
                                runner.chapter_state(chapter.id, run_kind, run_version, 'pending')
                            return False
                        record_failure(worker.root, exc, stage=run_kind, chapter=chapter.id, started=started)
                        if not preserve_done:
                            runner.chapter_state(chapter.id, run_kind, run_version, 'failed')
                        raise
                    if done:
                        runner.chapter_state(chapter.id, run_kind, run_version, 'done')
                    elif not preserve_done:
                        runner.chapter_state(chapter.id, run_kind, run_version, 'pending')
                    if not done:
                        stopped.set()
                    return done
            except BaseException:
                stopped.set()
                raise

        pending = iter(enumerate(chapters, 1))
        first_error: BaseException | None = None
        with ThreadPoolExecutor(max_workers=concurrency, thread_name_prefix='chapter') as executor:
            active: set[Future[bool]] = set()

            def enqueue() -> bool:
                if stopped.is_set() or pause():
                    stopped.set()
                    return False
                job = next(pending, None)
                if job is None:
                    return False
                index, chapter = job
                progress(f'{index}/{len(chapters)} · {chapter.title}')
                active.add(executor.submit(process, chapter))
                return True

            for _ in range(concurrency):
                if not enqueue():
                    break
            while active:
                finished, active = wait(active, return_when=FIRST_COMPLETED)
                for future in finished:
                    try:
                        if not future.result():
                            stopped.set()
                    except BaseException as exc:
                        stopped.set()
                        if first_error is None or (
                            isinstance(exc, UncertainError) and not isinstance(first_error, UncertainError)
                        ):
                            first_error = exc
                while len(active) < concurrency and enqueue():
                    pass
        if first_error is not None:
            raise first_error
        return not stopped.is_set() and not pause()

    def run(self, kind: str, version: str, chapter: int | None, *, chat: ChatClient | None = None,
            tts: TtsConfig | None = None, language: str = '',
            retry_uncertain: bool | set[tuple[int, str, str, int]] = False,
            pause: Callable[[], bool] = lambda: False, progress: Callable[[str], None] = lambda _: None) -> None:
        if kind not in {'analyze', 'translate', 'audio'}:
            raise ValueError('Tác vụ không hợp lệ.')
        requested_analyze_version = ''
        if kind == 'analyze':
            requested_analyze_version = (
                language_code(version) if version else self.project.setting('target_language', 'vi')
            )
            version = ''
        elif kind != 'audio' or version != 'original':
            version = language_code(version)
        chapters = [c for c in self.project.chapters() if c.included and c.text.strip()
                    and (chapter is None or c.id == chapter)]
        if not chapters:
            raise ValueError('Không có chương được chọn để chạy.')
        if kind == 'audio':
            if tts is None:
                raise ValueError('Chọn model và runtime TTS trước.')
            for c in chapters:
                validate_chapter(self.project, c.id, version)
            output = self.project.audio_path(chapters[0].id, version).with_name('toan-bo.mp3')
            vol_source = source_language_for_volume(self.project, chapters[0].volume_id)
            if vol_source == 'other':
                vol_source = ''
            reading_language = _language_for_role(
                version,
                language or vol_source or self.project.setting('source_language', 'en'),
            )
            identity = model_identity(tts)
            with TtsSession(tts) as session:
                entries = session.voices(reading_language)
                catalog = {v.id for v in entries}
                emotions = self.emotion_voices(entries) if tts.engine == 'omnivoice' else {}
                revisions = self.voice_revisions(entries) if tts.engine == 'omnivoice' else {}
                if not catalog:
                    raise ValueError('Model này không có giọng đã khai báo cho ngôn ngữ đọc.')
                assignments = self.project.voice_assignments(version, tts.engine)
                chapter_ids = [c.id for c in chapters]
                expected_fps: dict[int, str | None] = {
                    c.id: expected_chapter_audio_fingerprint(
                        self.project,
                        c,
                        version,
                        identity,
                        reading_language,
                        catalog,
                        emotion_voices=emotions if tts.engine == 'omnivoice' else None,
                        voice_revisions=revisions if tts.engine == 'omnivoice' else None,
                        assignments=assignments,
                    )
                    for c in chapters
                }
                if (chapter is None
                        and all(expected_fps[c.id] is not None for c in chapters)
                        and self.project.scope_audio_export_path(
                            version,
                            'all',
                            current=True,
                            chapters=chapter_ids,
                            expected_fingerprints=expected_fps,
                        ) == output):
                    progress(f'MP3 đã có: {output}')
                    return

                def process_audio(c: Chapter) -> bool:
                    return self.audio_chapter(c, version, session, identity, reading_language, catalog, pause,
                                               progress=progress, emotion_voices=emotions,
                                               voice_revisions=revisions)

                self._run_chapters(chapters, kind, version, pause, progress, process_audio)
                if (chapter is None and not pause()
                        and self.project.scope_audio_export_path(
                            version,
                            'all',
                            current=True,
                            chapters=chapter_ids,
                            expected_fingerprints=expected_fps,
                        ) != output):
                    self.merge_audio(chapters, version, None, progress, keep_chapter_files=True)
            return
        if kind == 'analyze':
            if chat is None or not self.project.has_consent(chat.config.base_url):
                raise ValueError('Cần cấp quyền gửi nội dung đến đúng địa chỉ máy chủ trước.')
            self.analyze_chapters(
                chapters, chat, retry_uncertain, pause, progress,
                version=requested_analyze_version or 'vi',
            )
        else:
            self.translate_chapters(chapters, chat, retry_uncertain, pause, progress, version=version)

    def _run_chapters(self, chapters: list[Chapter], kind: str, version: str,
                      pause: Callable[[], bool], progress: Callable[[str], None],
                      process: Callable[[Chapter], bool], *,
                      preserve_done_on_abort: bool = False) -> None:
        failures: list[tuple[str, Exception]] = []
        for index, chapter in enumerate(chapters, 1):
            if pause():
                return
            progress(f'{index}/{len(chapters)} · {chapter.title}')
            prior_row = (
                self.project.db.execute(
                    'SELECT state FROM chapter_runs WHERE chapter=? AND kind=? AND version=?',
                    (chapter.id, kind, version),
                ).fetchone()
                if preserve_done_on_abort
                else None
            )
            preserve_done = preserve_done_on_abort and prior_row is not None and prior_row[0] == 'done'
            if not preserve_done:
                self.chapter_state(chapter.id, kind, version, 'running')
            started = monotonic()
            try:
                done = process(chapter)
                if done:
                    self.chapter_state(chapter.id, kind, version, 'done')
                elif not preserve_done:
                    self.chapter_state(chapter.id, kind, version, 'pending')
                if not done:
                    return
            except UncertainError:
                if not preserve_done:
                    self.chapter_state(chapter.id, kind, version, 'pending')
                raise
            except Exception as exc:
                if is_clean_cancel(exc):
                    if not preserve_done:
                        self.chapter_state(chapter.id, kind, version, 'pending')
                    return
                record_failure(self.project.root, exc, stage=kind, chapter=chapter.id, started=started)
                if not isinstance(exc, (OSError, RuntimeError, ValueError)):
                    raise
                if not preserve_done:
                    self.chapter_state(chapter.id, kind, version, 'failed')
                if kind != 'audio' or len(chapters) == 1:
                    raise
                failures.append((f'{chapter.title}: {exc}', exc))
        if failures:
            details = '\n'.join(detail for detail, _ in failures[:8])
            raise ValueError(f'{len(failures)} chương chưa hoàn tất.\n{details}') from failures[0][1]

    def _used_roles(self) -> dict[str, str]:
        from .workflow import voice_roles

        return voice_roles(self.project)

    def propose_voices(self, version: str, tts: TtsConfig, language: str, *,
                       chat: ChatClient | None = None,
                       retry_uncertain: bool = False,
                       pause: Callable[[], bool] = lambda: False,
                       progress: Callable[[str], None] = lambda _: None,
                       voice_cache_path: Path | None = None,
                       volume_id: int | None = None,
                       rerun: bool = False) -> list[Voice]:
        from .voice_selection import propose_voices as _propose_voices
        from .workflow import voice_roles

        reading_language = _language_for_role(version, language)
        identity = model_identity(tts)
        catalog = fast_voice_catalog(tts, reading_language, cache_path=voice_cache_path)
        if catalog is None:
            with TtsSession(tts) as session:
                catalog = session.voices(reading_language)
            save_cached_voices(voice_cache_path, tts, reading_language, catalog)
        roles = self._used_roles() if volume_id is None else voice_roles(self.project, volume_id)
        _propose_voices(
            self.project,
            version,
            identity,
            catalog,
            roles,
            language=reading_language,
            chat=chat,
            retry_uncertain=retry_uncertain,
            pause=pause,
            progress=progress,
            volume_id=volume_id,
            rerun=rerun,
        )
        return catalog

    def audio_collisions(self, version: str, engine: str) -> list[str]:
        groups: dict[tuple[str, str], list[str]] = {}
        role_names = self._used_roles()
        used: set[str] = set()
        for chapter in self.project.chapters():
            if not chapter.included:
                continue
            for span in self.project.spans(chapter.id):
                if not span.text.strip() or is_dialogue_narrator_span(self.project, span):
                    continue
                try:
                    used.add(voice_role_for_span(self.project, span))
                except DialogueNarratorSpeakerError:
                    continue
        for role, (model, voice, _) in self.project.voice_assignments(version, engine).items():
            if role in used and role in role_names:
                groups.setdefault((model, voice), []).append(role_names[role])
        return [', '.join(names) for names in groups.values() if len(names) > 1]

    def export_translation(self, version: str, path: Path, allow_partial: bool = False) -> None:
        version = language_code(version)
        chunks: list[str] = []
        missing: list[str] = []
        for chapter in self.project.chapters():
            if not chapter.included:
                continue
            cursor = 0
            incomplete = False
            text: list[str] = []
            ch_original = is_original_chapter(self.project, chapter, version)
            for span in self.project.spans(chapter.id, '' if ch_original else version):
                if span.start != cursor:
                    text.append('[Thiếu đoạn]\n')
                    incomplete = True
                cursor = span.end
                if not span.text.strip() or ch_original:
                    text.append(span.text)
                elif span.translation is None or not span.translation.strip() or span.stale or span.source_copy:
                    text.append('[Còn thiếu hoặc cần xem lại]\n')
                    incomplete = True
                else:
                    prefix = re.match(r'^\s*', span.text)
                    suffix = re.search(r'\s*$', span.text)
                    assert prefix is not None and suffix is not None
                    text.append(prefix[0] + span.translation.strip() + suffix[0])
            if cursor != len(chapter.text):
                text.append('[Thiếu đoạn]\n')
                incomplete = True
            if incomplete:
                missing.append(chapter.title)
            chunks.append(chapter.title + '\n\n' + ''.join(text))
        if not chunks:
            raise ValueError('Chưa nhập chương nào để xuất.')
        if missing and not allow_partial:
            raise ValueError('Bản dịch còn thiếu hoặc cần xem lại: ' + ', '.join(missing))
        header = 'BẢN DỊCH CHƯA HOÀN TẤT\n\n' if missing else ''
        write_text(path, header + '\n\n'.join(chunks) + '\n')
