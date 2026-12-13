"""Five-phase audiobook workflow: analyze, translate, assign_voices, synthesize_audio, merge_export."""
from __future__ import annotations

from collections.abc import Callable, Mapping
import hashlib
import inspect
from pathlib import Path
from typing import Any

from ..chat.chat_client import ChatClient
from ..errors import PausedError
from ..projects.registry import SYSTEM_ROLES, SYSTEM_TO_ROLE
from ..projects.store import (
    Chapter,
    Project,
    active_chapters_source,
    is_legacy_schema,
    language_code,
    table_columns,
    table_exists,
)
from ..projects.volume_prescan import volume_characters
from ..speech.audio import merge_chapters
from ..speech.local_tts import (
    TtsConfig,
    TtsSession,
    Voice,
    fast_voice_catalog,
    model_identity,
    save_cached_voices,
)
from .backend import Runner, UncertainError
from .rerun_progress import RerunProgress
from .script_pipeline import (
    DialogueNarratorSpeakerError,
    audit_saved_scripts,
    is_dialogue_narrator_span,
    is_original_chapter,
    repair_chapter_speakers,
    resolve_voice_role_readonly,
    validate_chapter,
)
from .voice_selection import has_uncertain_voice, propose_voices

__all__ = [
    'EXPORT_NAME',
    'PHASE_IDS',
    'PHASE_LABELS',
    'PausedError',
    'TARGET',
    'analyze_book',
    'assign_book_voices',
    'chapter_has_complete_translation',
    'included_chapters',
    'merge_export',
    'needs_scene',
    'quick_export_name',
    'requeue_stale_translations',
    'review_count',
    'selected_chapters',
    'synthesize_chapters',
    'translate_book',
    'uncertain_work',
    'voice_roles',
]

TARGET = 'vi'
EXPORT_NAME = 'ban-dich.vi.txt'
_EXPORT_KEY = 'quick_export_sha256'

PHASE_IDS: tuple[str, ...] = (
    'analyze',
    'translate',
    'assign_voices',
    'synthesize_audio',
    'merge_export',
)

PHASE_LABELS: dict[str, str] = {
    'analyze': '1. Phân tích',
    'translate': '2. Dịch',
    'assign_voices': '3. Gán giọng',
    'synthesize_audio': '4. Tạo audio',
    'merge_export': '5. Ghép audio',
}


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


def _open_tts_session(tts: TtsConfig, pause: Callable[[], bool]) -> Any:
    tts_cls: Any = TtsSession
    if _accepts_kwarg(tts_cls, 'pause'):
        return tts_cls(tts, pause=pause)
    return tts_cls(tts)


def requeue_stale_translations(project: Project, version: str = TARGET) -> None:
    lang = language_code(version)
    with project.db:
        project.db.execute(
            """UPDATE chapter_runs SET state='pending'
               WHERE chapter IN (SELECT id FROM active_chapters)
               AND kind='translate' AND version=? AND state='done' AND EXISTS (
                   SELECT 1 FROM spans s
                   JOIN translations t ON t.span = s.id AND t.language = chapter_runs.version
                   WHERE s.chapter = chapter_runs.chapter AND t.stale = 1 AND t.edited IS NULL
               )""",
            (lang,),
        )


def included_chapters(chapters: list[Chapter], volume_id: int | None) -> list[Chapter]:
    return [c for c in chapters if (volume_id is None or c.volume_id == volume_id) and c.included and c.text.strip()]


def selected_chapters(
    project: Project,
    volume_id: int | None = None,
    chapter_id: int | None = None,
) -> list[Chapter]:
    chapters = included_chapters(project.chapters(), volume_id)
    if chapter_id is None:
        return chapters
    chosen = [c for c in chapters if c.id == chapter_id]
    if not chosen:
        raise ValueError('Chương đã chọn không hợp lệ, chưa bật hoặc không thuộc tập đang chọn.')
    return chosen


def chapter_has_complete_translation(project: Project, chapter: Chapter, version: str = TARGET) -> bool:
    """Pure read-only check that spans cover the chapter and every translatable span has a fresh non-empty translation."""
    is_canonical_original = (version == 'original') or is_original_chapter(project, chapter, version)
    lang = '' if is_canonical_original else language_code(version)
    spans = project.spans(chapter.id, lang)
    if not spans:
        return False
    cursor = 0
    translatable = 0
    for span in spans:
        if span.start != cursor or span.end <= span.start or span.end > len(chapter.text):
            return False
        cursor = span.end
        if span.text.strip():
            translatable += 1
            if not is_canonical_original and (
                not isinstance(span.translation, str)
                or not span.translation.strip()
                or span.stale
                or span.source_copy
            ):
                return False
    return cursor == len(chapter.text) and translatable > 0


def voice_roles(
    project: Project,
    volume_id: int | None = None,
    *,
    chapter_id: int | None = None,
) -> dict[str, str]:
    """Use the same code-owned POV binding for voice assignment and synthesis (pure read-only)."""
    labels = {role: SYSTEM_ROLES[sid] for sid, role in SYSTEM_TO_ROLE.items()}
    labels.update({f'character:{i}': name for i, name, _ in project.characters()})
    chapters = included_chapters(project.chapters(), volume_id)
    if chapter_id is not None:
        chapters = [c for c in chapters if c.id == chapter_id]
    used: set[str] = set()
    for chapter in chapters:
        for span in project.spans(chapter.id):
            if not span.text.strip() or is_dialogue_narrator_span(project, span):
                continue
            try:
                used.add(resolve_voice_role_readonly(project, span))
            except DialogueNarratorSpeakerError:
                continue
    if chapter_id is None:
        identities = {
            identity
            for volume in {chapter.volume_id for chapter in chapters}
            for identity in volume_characters(project, volume)
        }
        if identities and not (
            is_legacy_schema(project.db, 9) and 'public_id' not in table_columns(project.db, 'characters')
        ):
            used.update(
                f'character:{character}'
                for character, identity in project.db.execute('SELECT id,public_id FROM characters')
                if identity in identities
            )
    return {key: label for key, label in labels.items() if key in used}


def review_count(project: Project, volume_id: int | None = None) -> int:
    src = active_chapters_source(project.db)
    has_volume_col = not (
        src == 'chapters'
        and is_legacy_schema(project.db, 6)
        and 'volume_id' not in table_columns(project.db, 'chapters')
    )
    if volume_id is not None and not has_volume_col:
        if volume_id != 1:
            return 0
        scope = ''
        params: tuple[object, ...] = ()
    else:
        scope = 'AND c.volume_id=? ' if volume_id is not None else ''
        params = (volume_id,) if volume_id is not None else ()
    has_warnings = not (is_legacy_schema(project.db, 9) and not table_exists(project.db, 'script_warnings'))
    warning_clause = (
        """ OR EXISTS (
                  SELECT 1 FROM script_warnings w
                  WHERE w.chapter=s.chapter AND w.start<s.end AND w.end>s.start
              )"""
        if has_warnings
        else ''
    )
    count, = project.db.execute(
        f'''SELECT COUNT(*)
            FROM spans s JOIN {src} c ON c.id=s.chapter
            WHERE c.included AND trim(c.text, char(9,10,13,32))<>'' {scope}
              AND trim(substr(c.text, s.start+1, s.end-s.start), char(9,10,13,32))<>''
              AND (s.role IN ('review','unknown'){warning_clause})''',
        params,
    ).fetchone()
    return int(count)


def character_context_lines(project: Project, character_id: int, limit: int = 8) -> tuple[int, list[str]]:
    where = (
        "FROM spans s JOIN active_chapters c ON c.id=s.chapter "
        "WHERE c.included AND trim(c.text, char(9,10,13,32))<>'' "
        "AND s.character=? AND trim(substr(c.text, s.start+1, s.end-s.start), char(9,10,13,32))<>''"
    )
    total, = project.db.execute(f"SELECT COUNT(*) {where}", (character_id,)).fetchone()
    lines: list[str] = []
    if limit > 0 and total > 0:
        for title, text, start, end in project.db.execute(
            f"SELECT c.title, c.text, s.start, s.end {where} ORDER BY c.volume_id, c.id, s.start LIMIT ?",
            (character_id, limit),
        ):
            lo = text.rfind("\n", 0, start) + 1
            hi = text.find("\n", end)
            if hi < 0:
                hi = len(text)
            excerpt = " ".join(text[lo:hi].split())
            if len(excerpt) > 220:
                clip_lo = max(lo, start - 80)
                clip_hi = min(hi, end + 80)
                excerpt = ("…" if clip_lo > lo else "") + " ".join(text[clip_lo:clip_hi].split()) + (
                    "…" if clip_hi < hi else ""
                )
            lines.append(f"[{title}] {excerpt}")
    return int(total), lines


def uncertain_work(
    project: Project,
    chapters: list[Chapter],
    kinds: tuple[tuple[str, str], ...] | None = None,
    *,
    version: str = TARGET,
) -> set[tuple[int, str, str, int]]:
    if kinds is None:
        lang = language_code(version)
        kinds = (
            ('prescan', ''),
            ('script', lang),
            ('script_translation', lang),
            ('reconcile', lang),
            ('speaker_repair', ''),
            ('analyze', ''),
            ('scene', ''),
            ('translate', lang),
            ('address', lang),
        )
    keys: set[tuple[int, str, str, int]] = set()
    kinds_set = set(kinds)
    check_script = any(k == 'script' for k, _ in kinds)
    check_reconcile = any(k == 'reconcile' for k, _ in kinds)
    for chapter in chapters:
        if check_script:
            rows = project.db.execute(
                "SELECT version, unit FROM work WHERE chapter=? AND kind='script' AND state='uncertain'",
                (chapter.id,),
            ).fetchall()
            keys.update((chapter.id, 'script', str(row_ver), int(unit)) for row_ver, unit in rows)
        if check_reconcile:
            rows = project.db.execute(
                "SELECT version, unit FROM work WHERE chapter=? AND kind='reconcile' AND state='uncertain'",
                (chapter.id,),
            ).fetchall()
            keys.update((chapter.id, 'reconcile', str(row_ver), int(unit)) for row_ver, unit in rows)
        for kind, ver in kinds:
            if kind in {'script', 'reconcile'}:
                continue
            if kind in {'translate', 'address'}:
                rows = project.db.execute(
                    '''SELECT version, unit FROM work WHERE chapter=? AND kind=?
                       AND (version=? OR version='') AND state='uncertain' ''',
                    (chapter.id, kind, ver),
                ).fetchall()
                keys.update((chapter.id, kind, str(row_ver), int(unit)) for row_ver, unit in rows)
            else:
                rows = project.db.execute(
                    '''SELECT unit FROM work WHERE chapter=? AND kind=?
                       AND version=? AND state='uncertain' ''',
                    (chapter.id, kind, ver),
                ).fetchall()
                keys.update((chapter.id, kind, ver, int(unit)) for (unit,) in rows)
    if table_exists(project.db, 'script_chunks'):
        for chapter in chapters:
            for row_ver, row_unit in project.db.execute(
                '''SELECT version,unit FROM script_chunks WHERE chapter=? AND state='uncertain' ''',
                (chapter.id,),
            ).fetchall():
                ver = str(row_ver)
                u_int = int(row_unit)
                if u_int == -1:
                    if check_reconcile:
                        keys.add((chapter.id, 'reconcile', ver, 0))
                elif u_int <= -2:
                    if check_script:
                        keys.add((chapter.id, 'script', ver, -2 - u_int))
                elif ('script_translation', ver) in kinds_set:
                    if not project.db.execute(
                        "SELECT 1 FROM work WHERE chapter=? AND kind='script' AND version=? AND unit=? AND state='uncertain' LIMIT 1",
                        (chapter.id, ver, u_int),
                    ).fetchone():
                        keys.add((chapter.id, 'script_translation', ver, u_int))
    if ('prescan', '') in kinds_set:
        src = active_chapters_source(project.db)
        has_volume_col = not (
            src == 'chapters'
            and is_legacy_schema(project.db, 6)
            and 'volume_id' not in table_columns(project.db, 'chapters')
        )
        if has_volume_col:
            covered_volumes: set[int] = set()
            for volume in {chapter.volume_id for chapter in chapters}:
                prescan_work = project.db.execute(
                    f'''SELECT w.chapter,w.kind,w.version,w.unit
                        FROM work w JOIN {src} c ON c.id=w.chapter
                        WHERE c.volume_id=? AND w.kind='prescan' AND w.state='uncertain' ''',
                    (volume,),
                ).fetchall()
                if prescan_work:
                    covered_volumes.add(volume)
                    keys.update(
                        (int(row[0]), str(row[1]), str(row[2]), int(row[3]))
                        for row in prescan_work
                    )
            if table_exists(project.db, 'volume_prescans') and table_exists(project.db, 'volume_runs'):
                for volume in sorted({chapter.volume_id for chapter in chapters} - covered_volumes):
                    has_uncertain_vp = project.db.execute(
                        '''SELECT 1 FROM volume_prescans p
                           JOIN volume_runs r ON r.volume_id=p.volume_id AND r.number=p.run_number AND r.active=1
                           WHERE p.volume_id=? AND p.state='uncertain' LIMIT 1''',
                        (volume,),
                    ).fetchone()
                    if not has_uncertain_vp:
                        continue
                    anchor_row = project.db.execute(
                        f"""SELECT id FROM {src}
                            WHERE volume_id=? AND included=1 AND trim(text, char(9,10,13,32))<>''
                            ORDER BY id LIMIT 1""",
                        (volume,),
                    ).fetchone()
                    if anchor_row is None:
                        anchor_row = project.db.execute(
                            f'SELECT id FROM {src} WHERE volume_id=? ORDER BY id LIMIT 1',
                            (volume,),
                        ).fetchone()
                    anchor_id = (
                        int(anchor_row[0])
                        if anchor_row is not None
                        else min(c.id for c in chapters if c.volume_id == volume)
                    )
                    keys.add((anchor_id, 'prescan', '', 0))
    return keys


def needs_scene(project: Project, chapter: int) -> bool:
    if project.status(chapter, 'scene', '') == 'uncertain':
        return True
    if is_legacy_schema(project.db, 9) and 'speaker_id' not in table_columns(project.db, 'spans'):
        return bool(project.scene_targets(chapter))
    return bool(project.db.execute(
        "SELECT 1 FROM spans WHERE chapter=? AND trim(speaker_id)='' LIMIT 1", (chapter,)
    ).fetchone())


def _prefixed(
    index: int,
    total: int,
    title: str,
    progress: Callable[[str], None],
) -> Callable[[str], None]:
    def emit(message: str) -> None:
        progress(f'{index}/{total} · {title} · {message}')
    return emit


def _digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def quick_export_name(project: Project, version: str = TARGET) -> str:
    lang = language_code(version)
    is_series = any(v.id > 1 for v in project.volumes())
    if lang == TARGET:
        return 'ban-dich-bo.vi.txt' if is_series else EXPORT_NAME
    return f'ban-dich-bo.{lang}.txt' if is_series else f'ban-dich.{lang}.txt'


def _export_digest_key(name: str, version: str) -> str:
    lang = language_code(version)
    if lang == TARGET:
        return _EXPORT_KEY if name == EXPORT_NAME else 'series_export_sha256'
    return f'series_export_sha256:{lang}' if name.startswith('ban-dich-bo.') else f'quick_export_sha256:{lang}'


def _export_txt(project: Project, progress: Callable[[str], None], *, version: str = TARGET) -> None:
    lang = language_code(version)
    name = quick_export_name(project, lang)
    path = project.output_root / name
    key = _export_digest_key(name, lang)
    recorded = project.setting(key)
    if path.is_file() and _digest(path) != recorded:
        progress(f'Giữ nguyên {name} vì tệp đã được sửa tay.')
        return
    Runner(project).export_translation(lang, path)
    project.set_setting(key, _digest(path))


# ----------------------------------------------------------------------
# Phase 1: Analyze (0 translation calls, 0 voice calls, 0 TTS)
# ----------------------------------------------------------------------


def analyze_book(
    project: Project,
    chat: ChatClient | None,
    progress: Callable[[str], None],
    pause: Callable[[], bool],
    retry_uncertain: bool | set[tuple[int, str, str, int]] = False,
    *,
    version: str = TARGET,
    volume_id: int | None = None,
    chapter_id: int | None = None,
    restart: bool = False,
    rerun: bool = False,
    production_id: str | None = None,
    repair_speakers: bool = False,
) -> None:
    """Phase 1: Prescan eligible volumes and analyze chapters without translating or casting voices."""
    version = language_code(version)
    all_scope = included_chapters(project.chapters(), volume_id)
    if not all_scope:
        raise ValueError('Chưa có chương nào được chọn để phân tích.')
    chosen = selected_chapters(project, volume_id, chapter_id)

    analyze_kinds: tuple[tuple[str, str], ...] = (
        ('prescan', ''),
        ('script', version),
        ('reconcile', version),
        ('speaker_repair', ''),
        ('analyze', ''),
        ('scene', ''),
    )
    uncertain_keys = uncertain_work(project, chosen, analyze_kinds)
    if restart and chapter_id is None:
        # Full-volume restart resets every chapter and work kind in the active run of each target volume;
        # require explicit confirmation before discarding any uncertain paid receipt in that active run.
        target_volumes = sorted({c.volume_id for c in chosen})
        volume_chapters = [c for c in project.chapters() if c.volume_id in target_volumes]
        uncertain_keys.update(
            uncertain_work(
                project,
                volume_chapters,
                (
                    *analyze_kinds,
                    ('script_translation', version),
                    ('translate', version),
                    ('address', version),
                ),
            )
        )
        placeholders = ','.join('?' * len(target_volumes))
        for row in project.db.execute(
            f'''SELECT w.chapter, w.kind, w.version, w.unit
                FROM work w JOIN active_chapters c ON c.id=w.chapter
                WHERE c.volume_id IN ({placeholders}) AND w.state='uncertain' ''',
            target_volumes,
        ):
            uncertain_keys.add((int(row[0]), str(row[1]), str(row[2]), int(row[3])))
        if table_exists(project.db, 'script_chunks'):
            for ch_id, row_ver, row_unit in project.db.execute(
                f'''SELECT sc.chapter, sc.version, sc.unit
                    FROM script_chunks sc JOIN active_chapters c ON c.id=sc.chapter
                    WHERE c.volume_id IN ({placeholders}) AND sc.state='uncertain' ''',
                target_volumes,
            ):
                u_int = int(row_unit)
                if u_int == -1:
                    uncertain_keys.add((int(ch_id), 'reconcile', str(row_ver), 0))
                elif u_int <= -2:
                    uncertain_keys.add((int(ch_id), 'script', str(row_ver), -2 - u_int))
                else:
                    uncertain_keys.add((int(ch_id), 'script_translation', str(row_ver), u_int))
    if uncertain_keys and retry_uncertain is not True:
        if not isinstance(retry_uncertain, set) or any(k not in retry_uncertain for k in uncertain_keys):
            raise UncertainError('Yêu cầu phân tích trước có thể đã tính phí. Xác nhận trước khi gửi lại.')
    if pause():
        raise PausedError('Đã tạm dừng quá trình phân tích.')

    if restart:
        # Preflight AI configuration and endpoint consent before any destructive volume/chapter reset.
        if chat is None:
            raise ValueError('Sách còn phần chưa phân tích; cần máy chủ AI đã cấu hình.')
        if not project.has_consent(chat.config.base_url):
            raise ValueError('Cần cấp quyền gửi nội dung đến đúng địa chỉ máy chủ trước.')

    if repair_speakers and not restart and not rerun:
        for ch in chosen:
            if pause():
                raise PausedError('Đã tạm dừng khi sửa người nói.')
            repair_chapter_speakers(
                project,
                ch,
                chat,
                retry_uncertain=retry_uncertain,
                pause=pause,
                progress=progress,
            )
            if pause():
                raise PausedError('Đã tạm dừng khi sửa người nói.')

    if restart and chapter_id is None:
        from ..projects.volume_state import reset_volume

        for volume in sorted({c.volume_id for c in chosen}, reverse=True):
            reset_volume(project, volume)
    if restart:
        with project.db:
            if chapter_id is None:
                for volume in sorted({c.volume_id for c in chosen}):
                    project.db.execute(
                        "UPDATE volume_prescans SET state='pending',result='' WHERE volume_id=? AND run_number IN "
                        "(SELECT number FROM volume_runs WHERE volume_id=? AND active) AND (state!='uncertain' OR ?)",
                        (volume, volume, bool(retry_uncertain)),
                    )
                    project.db.execute(
                        "UPDATE work SET state='pending' WHERE kind='prescan' AND state!='uncertain' "
                        "AND chapter IN (SELECT id FROM active_chapters WHERE volume_id=?)",
                        (volume,),
                    )
            for c in chosen:
                project.db.execute(
                    "UPDATE chapter_runs SET state='pending' WHERE chapter=? AND kind IN ('analyze','scene')",
                    (c.id,),
                )
                project.db.execute(
                    "UPDATE work SET state='pending', fingerprint='' "
                    "WHERE chapter=? AND kind IN ('analyze','scene','script','reconcile') AND state!='uncertain'",
                    (c.id,),
                )
                project.db.execute(
                    "DELETE FROM script_chunks WHERE chapter=? AND unit<0 AND state!='uncertain'",
                    (c.id,),
                )

    if not restart and not rerun:
        audit_issues = audit_saved_scripts(project, [c.id for c in chosen])
        flagged_titles = [item['chapter_title'] for item in audit_issues if item['flagged_spans']]
        if flagged_titles:
            raise DialogueNarratorSpeakerError(
                'Có đoạn thoại đang gắn vai người kể hệ thống (SYS_NARRATOR) ở: '
                + ', '.join(flagged_titles[:8])
                + '. Hãy sửa người nói trong bước Phân tích trước khi tiếp tục.'
            )

    staged_rerun = rerun and not restart
    pending = chosen if (restart or rerun) else [
        c for c in chosen
        if project.status(c.id, 'analyze', '') != 'done' or needs_scene(project, c.id)
    ]
    if pending:
        if chat is None:
            raise ValueError('Sách còn phần chưa phân tích; cần máy chủ AI đã cấu hình.')
        if not project.has_consent(chat.config.base_url):
            raise ValueError('Cần cấp quyền gửi nội dung đến đúng địa chỉ máy chủ trước.')
        retry_arg: bool | set[tuple[int, str, str, int]] = (
            uncertain_keys if retry_uncertain is True else retry_uncertain
        )
        Runner(project).analyze_chapters(
            pending,
            chat,
            retry_arg,
            pause,
            progress,
            version=version,
            force=restart or rerun,
            staged=staged_rerun,
            force_prescan=staged_rerun and chapter_id is None,
            production_id=production_id if staged_rerun else None,
        )
        if pause():
            raise PausedError('Đã tạm dừng quá trình phân tích.')

    for chapter in chosen:
        if pause():
            raise PausedError('Đã tạm dừng quá trình phân tích.')
        validate_chapter(project, chapter.id, 'original')


# ----------------------------------------------------------------------
# Phase 2: Translate (persisted spans stay stable; 0 analyze/voice/TTS)
# ----------------------------------------------------------------------


def translate_book(
    project: Project,
    chat: ChatClient | None,
    progress: Callable[[str], None],
    pause: Callable[[], bool],
    retry_uncertain: bool | set[tuple[int, str, str, int]] = False,
    *,
    version: str = TARGET,
    volume_id: int | None = None,
    chapter_id: int | None = None,
    restart: bool = False,
    rerun: bool = False,
    production_id: str | None = None,
) -> None:
    """Phase 2: Translate persisted Phase-1 spans while preserving span IDs, bounds, and valid translations."""
    version = language_code(version)
    all_scope = included_chapters(project.chapters(), volume_id)
    if not all_scope:
        raise ValueError('Chưa có chương nào được chọn để dịch.')
    chosen = selected_chapters(project, volume_id, chapter_id)

    for chapter in chosen:
        validate_chapter(project, chapter.id, 'original')

    translate_kinds: tuple[tuple[str, str], ...] = (
        ('script_translation', version),
        ('translate', version),
        ('address', version),
    )
    foreign_chosen = [c for c in chosen if not is_original_chapter(project, c, version)]
    uncertain_keys = uncertain_work(project, foreign_chosen, translate_kinds)
    if uncertain_keys and retry_uncertain is not True:
        if not isinstance(retry_uncertain, set) or any(k not in retry_uncertain for k in uncertain_keys):
            raise UncertainError('Yêu cầu dịch trước có thể đã tính phí. Xác nhận trước khi gửi lại.')
    if pause():
        raise PausedError('Đã tạm dừng quá trình dịch.')

    if restart:
        if foreign_chosen:
            if chat is None:
                raise ValueError('Sách còn phần chưa dịch; cần máy chủ AI đã cấu hình.')
            if not project.has_consent(chat.config.base_url):
                raise ValueError('Cần cấp quyền gửi nội dung đến đúng địa chỉ máy chủ trước.')
        with project.db:
            for c in chosen:
                project.db.execute(
                    'UPDATE chapter_runs SET state=? WHERE chapter=? AND kind=? AND version=?',
                    ('pending', c.id, 'translate', version),
                )
                project.db.execute(
                    'UPDATE audio SET current=0 WHERE chapter=? AND version=?',
                    (c.id, version),
                )
                if not is_original_chapter(project, c, version):
                    project.db.execute(
                        '''UPDATE translations SET stale=1
                           WHERE language=? AND edited IS NULL
                           AND span IN (SELECT id FROM spans WHERE chapter=?)''',
                        (version, c.id),
                    )
                    project.db.execute(
                        "UPDATE work SET state='pending', fingerprint='' "
                        "WHERE chapter=? AND kind IN ('translate','script_translation') AND version=? AND state!='uncertain'",
                        (c.id, version),
                    )
                    project.db.execute(
                        'DELETE FROM script_chunks WHERE chapter=? AND version=? AND unit>=0',
                        (c.id, version),
                    )

    staged_rerun = rerun and not restart
    pending_chapters = chosen if (restart or rerun) else [
        c for c in chosen
        if not chapter_has_complete_translation(project, c, version)
        or project.status(c.id, 'translate', version) != 'done'
    ]
    if pending_chapters:
        # Check if any "pending" chapter actually already has complete fresh translations (e.g. legacy DB)
        to_process: list[Chapter] = []
        for c in pending_chapters:
            if (
                not restart
                and not rerun
                and not is_original_chapter(project, c, version)
                and chapter_has_complete_translation(project, c, version)
            ):
                with project.script_transaction():
                    project.db.execute(
                        'INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)',
                        (c.id, 'translate', version, 'done'),
                    )
            else:
                to_process.append(c)
        if to_process:
            truly_needing_ai = [c for c in to_process if not is_original_chapter(project, c, version)]
            if truly_needing_ai:
                if chat is None:
                    raise ValueError('Sách còn phần chưa dịch; cần máy chủ AI đã cấu hình.')
                if not project.has_consent(chat.config.base_url):
                    raise ValueError('Cần cấp quyền gửi nội dung đến đúng địa chỉ máy chủ trước.')
            retry_arg: bool | set[tuple[int, str, str, int]] = (
                uncertain_keys if retry_uncertain is True else retry_uncertain
            )
            Runner(project).translate_chapters(
                to_process,
                chat,
                retry_arg,
                pause,
                progress,
                version=version,
                force=restart or rerun,
                staged=staged_rerun,
                production_id=production_id if staged_rerun else None,
            )

    for chapter in chosen:
        if pause():
            raise PausedError('Đã tạm dừng quá trình dịch.')
        validate_chapter(project, chapter.id, version)


# ----------------------------------------------------------------------
# Phase 3: Assign Voices (local = 0 AI / 0 Credential Manager; AI = only missing roles)
# ----------------------------------------------------------------------


def assign_book_voices(
    project: Project,
    tts: TtsConfig | None,
    progress: Callable[[str], None],
    pause: Callable[[], bool],
    *,
    chat: ChatClient | None = None,
    voice_strategy: str = 'ai',
    retry_uncertain: bool = False,
    version: str = TARGET,
    volume_id: int | None = None,
    chapter_id: int | None = None,
    voice_cache_path: Path | None = None,
    rerun: bool = False,
    production_id: str | None = None,
) -> list[Voice]:
    """Phase 3: Validate or assign real catalog voices for required roles in scope."""
    version = 'original' if version == 'original' else language_code(version)
    if voice_strategy not in {'ai', 'local'}:
        raise ValueError("Chiến lược gán giọng phải là 'ai' hoặc 'local'.")
    if tts is None:
        raise ValueError('Chọn model và runtime TTS trước.')
    chosen = selected_chapters(project, volume_id, chapter_id)
    for chapter in chosen:
        validate_chapter(project, chapter.id, 'original')
    if pause():
        raise PausedError('Đã tạm dừng phân vai giọng đọc.')

    identity = model_identity(tts)
    cached = fast_voice_catalog(tts, version, cache_path=voice_cache_path)
    if cached is not None:
        catalog = cached
    else:
        progress('Đang nạp danh mục giọng đọc cục bộ…')
        with _open_tts_session(tts, pause) as session:
            catalog = session.voices(version)
        if pause():
            raise PausedError('Đã tạm dừng phân vai giọng đọc.')
        save_cached_voices(voice_cache_path, tts, version, catalog)
    base_voice_ids = {v.id for v in catalog if not v.base_voice_id}
    if not base_voice_ids:
        raise ValueError('Chưa có giọng đọc cho ngôn ngữ này trong danh mục cục bộ.')

    roles = voice_roles(project, volume_id, chapter_id=chapter_id)
    assignments = project.voice_assignments(version, tts.engine)
    is_series = len(project.volumes()) > 1
    locked_invalid = [
        label
        for role, label in roles.items()
        if role in assignments
        and assignments[role][2]
        and (assignments[role][0] != identity or assignments[role][1] not in base_voice_ids)
    ]
    if locked_invalid:
        raise ValueError(
            'Có vai đang khóa giọng không thuộc model hiện tại: ' + ', '.join(locked_invalid[:8])
        )
    if is_series:
        series_unavailable = [
            label
            for role, label in roles.items()
            if role in assignments
            and (assignments[role][0] != identity or assignments[role][1] not in base_voice_ids)
        ]
        if series_unavailable:
            raise ValueError(
                'Giọng đã lưu của bộ truyện không có trong model hiện tại. '
                'Chọn lại model cũ hoặc đổi giọng thủ công: ' + ', '.join(series_unavailable[:8])
            )
    if rerun and not is_series:
        missing = {
            role: label
            for role, label in roles.items()
            if role not in assignments or not assignments[role][2]
        }
    else:
        missing = {
            role: label
            for role, label in roles.items()
            if role not in assignments
            or (
                not assignments[role][2]
                and (assignments[role][0] != identity or assignments[role][1] not in base_voice_ids)
            )
        }
    if not missing:
        if roles and has_uncertain_voice(project, version, volume_id):
            propose_voices(
                project,
                version,
                identity,
                catalog,
                roles,
                language=version,
                chat=None,
                retry_uncertain=retry_uncertain,
                pause=pause,
                progress=progress,
                volume_id=volume_id,
                rerun=rerun,
            )
        if rerun and roles:
            progress(
                'Tất cả các vai trong phạm vi đều đã có giọng đồng bộ giữa các tập; giữ nguyên.'
                if is_series
                else 'Tất cả các vai trong phạm vi đều đang khóa giọng thủ công; giữ nguyên.'
            )
        return catalog

    effective_chat = chat if voice_strategy == 'ai' else None
    if voice_strategy == 'ai' and effective_chat is not None and not project.has_consent(effective_chat.config.base_url):
        raise ValueError('Cần cấp quyền gửi tên vai và danh mục giọng đến máy chủ AI trước.')
    if voice_strategy == 'ai' and effective_chat is not None and not retry_uncertain and has_uncertain_voice(
        project, version, volume_id
    ):
        raise UncertainError('Yêu cầu đề xuất giọng trước có thể đã tính phí. Xác nhận trước khi gửi lại.')

    if rerun:
        progress(
            'Đang gán giọng đọc cho các vai mới chưa có giọng (giữ nguyên giọng đồng bộ giữa các tập)…'
            if is_series
            else 'Đang gán lại giọng đọc cho các vai chưa khóa…'
        )
    else:
        progress('Đang gán giọng đọc cho các vai còn thiếu…')
    propose_voices(
        project,
        version,
        identity,
        catalog,
        roles,
        language=version,
        chat=effective_chat,
        retry_uncertain=retry_uncertain,
        pause=pause,
        progress=progress,
        volume_id=volume_id,
        rerun=rerun,
        checkpoint=(RerunProgress(project, production_id, chosen[0].id, version)
                    if rerun and production_id and chosen else None),
    )
    if pause():
        raise PausedError('Đã tạm dừng phân vai giọng đọc.')

    # Final validation that every required role is now mapped to a real base voice for this model.
    after = project.voice_assignments(version, tts.engine)
    still_invalid = [
        label
        for role, label in roles.items()
        if role not in after or after[role][0] != identity or after[role][1] not in base_voice_ids
    ]
    if still_invalid:
        raise ValueError('Còn vai chưa có giọng hợp lệ: ' + ', '.join(still_invalid[:8]))
    return catalog


# ----------------------------------------------------------------------
# Phase 4: Synthesize Audio (local TTS + FFmpeg only; 0 AI / 0 Credential Manager)
# ----------------------------------------------------------------------


def synthesize_chapters(
    project: Project,
    tts: TtsConfig | None,
    progress: Callable[[str], None],
    pause: Callable[[], bool],
    *,
    version: str = TARGET,
    volume_id: int | None = None,
    chapter_id: int | None = None,
    restart: bool = False,
    rerun: bool = False,
    production_id: str | None = None,
    on_chapter_done: Callable[[int], None] | None = None,
) -> list[int]:
    """Phase 4: Synthesize per-chapter MP3s + timing cues + waveform peaks locally (0 AI, 0 secrets)."""
    version = 'original' if version == 'original' else language_code(version)
    if tts is None:
        raise ValueError('Chọn model và runtime TTS trước.')
    chapters = selected_chapters(project, volume_id, chapter_id)
    if not chapters:
        raise ValueError('Chưa có chương nào được chọn để tạo audio.')
    if any(needs_scene(project, c.id) for c in chapters):
        raise ValueError('Kịch bản chưa hoàn tất đối soát. Chạy bước Phân tích trước.')
    for chapter in chapters:
        validate_chapter(project, chapter.id, version)
    if pause():
        raise PausedError('Đã tạm dừng quá trình tạo audio.')

    identity = model_identity(tts)
    roles = voice_roles(project, volume_id, chapter_id=chapter_id)
    assignments = project.voice_assignments(version, tts.engine)
    runner = Runner(project)
    completed: list[int] = []

    with _open_tts_session(tts, pause) as session:
        entries = session.voices(version)
        catalog = {voice.id for voice in entries if not voice.base_voice_id}
        emotions = runner.emotion_voices(entries) if tts.engine == 'omnivoice' else {}
        revisions = runner.voice_revisions(entries) if tts.engine == 'omnivoice' else {}
        if not catalog:
            if tts.engine == 'omnivoice':
                if version == TARGET:
                    raise ValueError('Chưa có giọng OmniVoice tiếng Việt. Tạo hoặc chọn giọng trước.')
                raise ValueError(f'Chưa có giọng OmniVoice cho ngôn ngữ {version}. Tạo hoặc chọn giọng trước.')
            raise ValueError('Model này không có giọng cho ngôn ngữ đích.')
        invalid = [
            label
            for role, label in roles.items()
            if role not in assignments
            or assignments[role][0] != identity
            or assignments[role][1] not in catalog
        ]
        if invalid:
            raise ValueError('Còn vai chưa có giọng hợp lệ: ' + ', '.join(invalid[:8]))

        if pause():
            raise PausedError('Đã tạm dừng quá trình tạo audio.')

        if restart:
            with project.db:
                for chapter in chapters:
                    project.db.execute(
                        'UPDATE audio SET current=0, fingerprint=? WHERE chapter=? AND version=?',
                        ('', chapter.id, version),
                    )
                    project.db.execute(
                        'UPDATE chapter_runs SET state=? WHERE chapter=? AND kind=? AND version=?',
                        ('pending', chapter.id, 'audio', version),
                    )
                    if table_exists(project.db, 'chapter_audio_index'):
                        project.db.execute(
                            'DELETE FROM chapter_audio_index WHERE chapter=? AND version=?',
                            (chapter.id, version),
                        )

        force_audio = restart or rerun
        for index, chapter in enumerate(chapters, 1):
            if pause():
                raise PausedError('Đã tạm dừng quá trình tạo audio.')
            prefix = _prefixed(index, len(chapters), chapter.title, progress)

            def inner(message: str, own: Callable[[str], None] = prefix, title: str = chapter.title) -> None:
                own(message[len(title) + 3:] if message.startswith(f'{title} · ') else message)

            progress(f'{index}/{len(chapters)} · {chapter.title} · Tạo MP3')
            done = runner.audio_chapter(
                chapter,
                version,
                session,
                identity,
                version,
                catalog,
                pause,
                progress=inner,
                force=force_audio,
                production_id=production_id if rerun and not restart else None,
                emotion_voices=emotions,
                voice_revisions=revisions,
            )
            if not done:
                raise PausedError('Đã tạm dừng quá trình tạo audio.')
            if project.audio_current_path(chapter.id, version, allow_export=False) is None:
                raise ValueError(f'{chapter.title}: chưa tạo được tệp MP3 chương hợp lệ.')
            runner.chapter_state(chapter.id, 'audio', version, 'done')
            completed.append(chapter.id)
            if on_chapter_done is not None:
                on_chapter_done(chapter.id)
            if pause():
                raise PausedError('Đã tạm dừng quá trình tạo audio.')

    return completed


# ----------------------------------------------------------------------
# Phase 5: Merge & Export (FFmpeg concat only; 0 AI / 0 Credential Manager / 0 TTS)
# ----------------------------------------------------------------------


def merge_export(
    project: Project,
    progress: Callable[[str], None],
    pause: Callable[[], bool],
    *,
    version: str = TARGET,
    volume_id: int | None = None,
    restart: bool = False,
    rerun: bool = False,
    export_txt: bool = True,
    merge: Callable[[list[Path], Path], Any] | None = None,
    expected_fingerprints: Mapping[int, str | None] | None = None,
) -> Path:
    """Phase 5: Merge per-chapter MP3s into final audiobook output (keep_chapter_files=True) and export TXT."""
    version = 'original' if version == 'original' else language_code(version)
    chapters = included_chapters(project.chapters(), volume_id)
    if not chapters:
        raise ValueError('Chưa có chương nào được chọn để ghép audio.')
    if pause():
        raise PausedError('Đã tạm dừng trước khi ghép audio.')

    expected_scope = 'all' if volume_id is None else str(volume_id)
    chapter_ids = [c.id for c in chapters]
    output = project.audio_path(chapters[0].id, version).with_name(
        'toan-bo.mp3' if volume_id is None else f'tap-{volume_id:04d}.mp3'
    )
    volumes_count = len(project.volumes())

    # Accept an already-valid current export (including legacy merged-only exports), verifying the receipt once.
    if not restart and not rerun:
        existing: Path | None = None
        if (
            project.scope_audio_export_path(
                version,
                expected_scope,
                current=True,
                chapters=chapter_ids,
                expected_fingerprints=expected_fingerprints,
            )
            == output
        ):
            existing = output
        elif volume_id is None and volumes_count == 1:
            alt_scope = str(chapters[0].volume_id)
            alt_out = project.audio_path(chapters[0].id, version).with_name(f'tap-{chapters[0].volume_id:04d}.mp3')
            if (
                project.scope_audio_export_path(
                    version,
                    alt_scope,
                    current=True,
                    chapters=chapter_ids,
                    expected_fingerprints=expected_fingerprints,
                )
                == alt_out
            ):
                existing = alt_out
        elif volume_id is not None and volumes_count == 1:
            alt_out = project.audio_path(chapters[0].id, version).with_name('toan-bo.mp3')
            if (
                project.scope_audio_export_path(
                    version,
                    'all',
                    current=True,
                    chapters=chapter_ids,
                    expected_fingerprints=expected_fingerprints,
                )
                == alt_out
            ):
                existing = alt_out
        if existing is not None and existing.is_file() and existing.stat().st_size > 0:
            if export_txt and version != 'original' and (volume_id is None or volumes_count == 1):
                try:
                    _export_txt(project, progress, version=version)
                except ValueError:
                    pass
            progress(f'MP3 ghép đã có: {existing}')
            return existing

    missing_audio = [
        c.title for c in chapters
        if project.audio_current_path(
            c.id,
            version,
            allow_export=False,
            expected_fingerprints=expected_fingerprints,
        ) is None
    ]
    if missing_audio:
        raise ValueError('Còn chương chưa có tệp MP3 riêng để ghép: ' + ', '.join(missing_audio[:8]))

    if pause():
        raise PausedError('Đã tạm dừng trước khi ghép MP3 các chương.')

    raw_merge: Any = merge or merge_chapters
    if _accepts_kwarg(raw_merge, 'pause'):
        def _merge_with_pause(paths: list[Path], out: Path) -> Any:
            return raw_merge(paths, out, pause=pause)
        effective_merge: Callable[[list[Path], Path], Any] = _merge_with_pause
    else:
        effective_merge = raw_merge

    from ..projects import edition_exports

    alt_single_scope = (
        (str(chapters[0].volume_id) if volume_id is None else 'all')
        if volumes_count == 1
        else None
    )
    edition_exports.archive_current_export_as_previous(
        project, version, expected_scope, reason='before_merge'
    )
    if alt_single_scope is not None:
        edition_exports.archive_current_export_as_previous(
            project, version, alt_single_scope, reason='before_merge'
        )

    merged = Runner(project).merge_audio(
        chapters,
        version,
        volume_id,
        progress,
        merge=effective_merge,
        keep_chapter_files=True,
    )
    if pause():
        raise PausedError('Đã tạm dừng sau khi ghép MP3 các chương.')
    edition_exports.commit_published_export(
        project,
        version,
        expected_scope,
        output_path=merged,
        retire_scopes=(alt_single_scope,) if alt_single_scope is not None else (),
    )
    if export_txt and version != 'original' and (volume_id is None or volumes_count == 1):
        _export_txt(project, progress, version=version)
    return merged
