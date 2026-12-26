from __future__ import annotations

import errno
import hashlib
import json
import os
import re
import shutil
import sqlite3
import stat
import sys
import threading
import uuid
import weakref
from collections.abc import Generator, Mapping, Sequence
from contextlib import contextmanager
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any, BinaryIO

from . import project_runs, registry as character_registry, volume_delete, volume_prescan, volume_runs
from .audio_integrity import (
    INVALID_AUDIO_DIGEST,
    is_valid_sha256,
    matches_audio_digest,
    open_regular_audio,
    parse_chapter_receipt,
    parse_receipt_digest,
    parse_receipt_digest_from_mapping,
)
from ..json_types import is_dict, is_list

if TYPE_CHECKING:
    from .importers import DraftChapter

__all__ = ['Volume', 'Chapter', 'Span', 'AnalysisSpan', 'StoryFact', 'Project',
           'language_code', '_name_key', '_check_chapters',
           'schema_version', 'is_legacy_schema', 'table_exists', 'table_columns',
           'active_chapters_source', 'has_span_pov_manual', 'has_translation_origins', 'migrate_v12',
           'recover_pending_appends', 'is_recipe_fingerprint']

_UNSET_FINGERPRINT: Any = object()
_RECIPE_FINGERPRINT_RE = re.compile(r'^[0-9a-f]{64}$')


@dataclass
class _ReadSnapshot:
    """Request-lifetime read cache bounded strictly to `Project.read_snapshot()`."""

    settings: dict[str, str | None] = field(default_factory=dict[str, str | None])
    character_maps: tuple[bool, dict[int, str], dict[str, int]] | None = None


def is_recipe_fingerprint(value: object) -> bool:
    """Return True for a 64-character lowercase hex SHA-256 audio recipe fingerprint."""
    return isinstance(value, str) and _RECIPE_FINGERPRINT_RE.fullmatch(value) is not None


_READING_PAUSES = '''CREATE TABLE reading_pauses (
    chapter INTEGER NOT NULL REFERENCES chapters(id) ON DELETE CASCADE,
    version TEXT NOT NULL, unit INTEGER NOT NULL, offset INTEGER NOT NULL,
    level TEXT NOT NULL CHECK(level IN ('shorter','longer')),
    PRIMARY KEY(chapter,version,unit,offset))'''

_SCENE_RESULTS = '''
CREATE TABLE scene_results (
    span INTEGER PRIMARY KEY REFERENCES spans(id) ON DELETE CASCADE,
    evidence_start INTEGER, evidence_end INTEGER,
    CHECK((evidence_start IS NULL AND evidence_end IS NULL) OR
          (evidence_start IS NOT NULL AND evidence_end IS NOT NULL AND
           evidence_start >= 0 AND evidence_start < evidence_end)));
CREATE INDEX scene_review_spans ON spans(chapter,start) WHERE role='review' AND manual=0;
'''

_SUGGESTION_REJECTIONS = '''CREATE TABLE IF NOT EXISTS suggestion_rejections (
    first INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    second INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    PRIMARY KEY(first,second), CHECK(first < second))'''

_ADDRESS_RULES = '''CREATE TABLE IF NOT EXISTS address_rules (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    version TEXT NOT NULL,
    speaker INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    target_kind TEXT NOT NULL CHECK(target_kind IN ('character','group','self','unknown')),
    target INTEGER REFERENCES characters(id) ON DELETE CASCADE,
    scope TEXT NOT NULL CHECK(scope IN ('default','scene','from_marker')),
    chapter INTEGER REFERENCES chapters(id) ON DELETE CASCADE,
    start_offset INTEGER,
    end_offset INTEGER,
    self_term TEXT NOT NULL DEFAULT '',
    address_term TEXT NOT NULL DEFAULT '',
    note TEXT NOT NULL DEFAULT '',
    manual INTEGER NOT NULL DEFAULT 1,
    approved INTEGER NOT NULL DEFAULT 1,
    CHECK((target_kind = 'character') = (target IS NOT NULL)),
    CHECK(
        (scope = 'default' AND chapter IS NULL AND start_offset IS NULL AND end_offset IS NULL) OR
        (scope = 'scene' AND chapter IS NOT NULL AND start_offset IS NOT NULL AND end_offset IS NOT NULL AND start_offset >= 0 AND start_offset < end_offset) OR
        (scope = 'from_marker' AND chapter IS NOT NULL AND start_offset IS NOT NULL AND end_offset IS NULL AND start_offset >= 0)
    ));
CREATE UNIQUE INDEX IF NOT EXISTS address_rules_slot ON address_rules(
    version,speaker,target_kind,coalesce(target,-1),scope,
    coalesce(chapter,-1),coalesce(start_offset,-1),coalesce(end_offset,-1));
CREATE INDEX IF NOT EXISTS address_rules_lookup ON address_rules(version,speaker,target_kind,target);
'''

_SCENE_ELIGIBLE = '''s.chapter=? AND s.role='review' AND s.manual=0
    AND NOT EXISTS (SELECT 1 FROM translations t WHERE t.span=s.id AND t.edited IS NOT NULL)
    AND NOT EXISTS (SELECT 1 FROM scene_results r WHERE r.span=s.id)'''
_SCENE_GOAL_ELIGIBLE = '''s.chapter=? AND s.role='review'
    AND NOT EXISTS (SELECT 1 FROM scene_results r WHERE r.span=s.id AND r.evidence_start IS NOT NULL)'''


_VOLUMES = '''CREATE TABLE IF NOT EXISTS volumes (
    id INTEGER PRIMARY KEY, title TEXT NOT NULL, source_name TEXT,
    source_path TEXT UNIQUE, source_sha256 TEXT UNIQUE)'''

_VOICES = '''CREATE TABLE voices (engine TEXT NOT NULL, version TEXT NOT NULL,
    role TEXT NOT NULL, model TEXT NOT NULL, voice TEXT NOT NULL, locked INTEGER NOT NULL,
    PRIMARY KEY(engine,version,role))'''

_SCHEMA = _VOLUMES + ';\n' + volume_runs.SCHEMA + _VOICES + ';\n' + '''
CREATE TABLE settings (name TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE characters (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
CREATE TABLE aliases (name TEXT NOT NULL, folded TEXT NOT NULL, character INTEGER NOT NULL
    REFERENCES characters(id) ON DELETE CASCADE, PRIMARY KEY (folded,character));
CREATE TABLE spans (id INTEGER PRIMARY KEY AUTOINCREMENT, chapter INTEGER NOT NULL REFERENCES chapters(id),
    start INTEGER NOT NULL, end INTEGER NOT NULL, role TEXT NOT NULL,
    character INTEGER REFERENCES characters(id), manual INTEGER NOT NULL DEFAULT 0,
    addressee_kind TEXT NOT NULL DEFAULT 'unknown' CHECK(addressee_kind IN ('character','group','self','unknown')),
    addressee INTEGER REFERENCES characters(id), addressee_manual INTEGER NOT NULL DEFAULT 0,
    UNIQUE(chapter,start,end), CHECK(start >= 0 AND start < end),
    CHECK((addressee_kind = 'character') = (addressee IS NOT NULL)));
CREATE TABLE translations (span INTEGER NOT NULL REFERENCES spans(id) ON DELETE CASCADE,
    language TEXT NOT NULL, generated TEXT, edited TEXT, stale INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(span,language), CHECK(generated IS NOT NULL OR edited IS NOT NULL));
CREATE TABLE glossary (language TEXT NOT NULL, original TEXT NOT NULL, translated TEXT NOT NULL,
    PRIMARY KEY(language,original));
CREATE TABLE facts (chapter INTEGER NOT NULL REFERENCES chapters(id), unit INTEGER NOT NULL,
    start INTEGER NOT NULL, end INTEGER NOT NULL, kind TEXT NOT NULL, claim TEXT NOT NULL,
    provenance TEXT NOT NULL, UNIQUE(chapter,unit,start,end,kind,claim));
CREATE TABLE suggestions (source INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    target INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE, PRIMARY KEY(source,target));
CREATE TABLE consent (base TEXT PRIMARY KEY);
CREATE TABLE chapter_runs (chapter INTEGER NOT NULL REFERENCES chapters(id), kind TEXT NOT NULL,
    version TEXT NOT NULL, state TEXT NOT NULL, PRIMARY KEY(chapter,kind,version));
CREATE TABLE work (chapter INTEGER NOT NULL REFERENCES chapters(id), kind TEXT NOT NULL,
    version TEXT NOT NULL, unit INTEGER NOT NULL, fingerprint TEXT NOT NULL, state TEXT NOT NULL,
    PRIMARY KEY(chapter,kind,version,unit));
CREATE TABLE audio (chapter INTEGER NOT NULL REFERENCES chapters(id), version TEXT NOT NULL,
    fingerprint TEXT NOT NULL, current INTEGER NOT NULL, PRIMARY KEY(chapter,version));
''' + _READING_PAUSES + ';\n' + _SCENE_RESULTS + _SUGGESTION_REJECTIONS + ';\n' + _ADDRESS_RULES + '''
PRAGMA user_version = 8;
'''

_EXTRA_INDEXES = (
    'CREATE INDEX IF NOT EXISTS spans_by_character ON spans(character)',
    'CREATE INDEX IF NOT EXISTS spans_by_addressee ON spans(addressee)',
    'CREATE INDEX IF NOT EXISTS spans_by_speaker_id ON spans(speaker_id)',
    'CREATE INDEX IF NOT EXISTS spans_by_pov_character_id ON spans(pov_character_id)',
    'CREATE INDEX IF NOT EXISTS aliases_by_character ON aliases(character)',
    'CREATE INDEX IF NOT EXISTS chapter_povs_by_pov ON chapter_povs(pov_character_id)',
    'CREATE INDEX IF NOT EXISTS address_rules_by_target ON address_rules(target)',
    'CREATE INDEX IF NOT EXISTS address_rules_by_chapter ON address_rules(chapter)',
    'CREATE INDEX IF NOT EXISTS translations_edited_by_lang ON translations(language, span) WHERE edited IS NOT NULL',
)

_STUDIO_JOB_TABLE = '''CREATE TABLE IF NOT EXISTS studio_job (
    slot INTEGER PRIMARY KEY CHECK(slot = 1),
    job_id TEXT NOT NULL,
    intent_json TEXT NOT NULL,
    current_phase TEXT NOT NULL,
    state TEXT NOT NULL,
    updated_at TEXT NOT NULL
)'''

_CHAPTER_AUDIO_INDEX_TABLE = '''CREATE TABLE IF NOT EXISTS chapter_audio_index (
    chapter INTEGER NOT NULL REFERENCES chapters(id) ON DELETE CASCADE,
    version TEXT NOT NULL,
    audio_fingerprint TEXT NOT NULL,
    file_size INTEGER NOT NULL CHECK(file_size >= 0),
    file_mtime_ns INTEGER NOT NULL CHECK(file_mtime_ns >= 0),
    sample_rate INTEGER NOT NULL CHECK(sample_rate > 0),
    frame_count INTEGER NOT NULL CHECK(frame_count > 0),
    peaks BLOB NOT NULL,
    index_version INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (chapter, version)
)'''

_CHAPTER_AUDIO_CUES_TABLE = '''CREATE TABLE IF NOT EXISTS chapter_audio_cues (
    chapter INTEGER NOT NULL,
    version TEXT NOT NULL,
    ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
    span_id INTEGER NOT NULL REFERENCES spans(id) ON DELETE CASCADE,
    start_frame INTEGER NOT NULL,
    end_frame INTEGER NOT NULL,
    CHECK(0 <= start_frame AND start_frame < end_frame),
    PRIMARY KEY (chapter, version, ordinal),
    FOREIGN KEY (chapter, version) REFERENCES chapter_audio_index(chapter, version) ON DELETE CASCADE
)'''

_CHAPTER_AUDIO_CUES_INDEX = (
    'CREATE INDEX IF NOT EXISTS chapter_audio_cues_by_start '
    'ON chapter_audio_cues(chapter, version, start_frame)'
)


def migrate_v12(db: sqlite3.Connection) -> None:
    """Additive v11 -> v12 migration: studio_job, chapter_audio_index, chapter_audio_cues."""
    def _apply() -> None:
        db.execute(_STUDIO_JOB_TABLE)
        db.execute(_CHAPTER_AUDIO_INDEX_TABLE)
        db.execute(_CHAPTER_AUDIO_CUES_TABLE)
        db.execute(_CHAPTER_AUDIO_CUES_INDEX)
        db.execute('PRAGMA user_version = 12')

    if db.in_transaction:
        _apply()
    else:
        with db:
            db.execute('BEGIN')
            _apply()


def schema_version(db: sqlite3.Connection) -> int:
    row = db.execute('PRAGMA user_version').fetchone()
    return int(row[0]) if row else 0


def is_legacy_schema(db: sqlite3.Connection, before_version: int) -> bool:
    version = schema_version(db)
    return 1 <= version < before_version


def table_exists(db: sqlite3.Connection, name: str) -> bool:
    return bool(
        db.execute(
            "SELECT 1 FROM sqlite_master WHERE type IN ('table', 'view') AND name=?",
            (name,),
        ).fetchone()
    )


def table_columns(db: sqlite3.Connection, table: str) -> set[str]:
    return {row[1] for row in db.execute(f'PRAGMA table_info("{table}")')}


def active_chapters_source(db: sqlite3.Connection) -> str:
    if is_legacy_schema(db, 7) and not table_exists(db, 'active_chapters'):
        return 'chapters'
    return 'active_chapters'


def has_span_pov_manual(db: sqlite3.Connection) -> bool:
    return any(row[1] == 'pov_manual' for row in db.execute('PRAGMA table_info(spans)'))


def ensure_span_columns(db: sqlite3.Connection) -> None:
    if has_span_pov_manual(db):
        return
    if db.in_transaction:
        db.execute('ALTER TABLE spans ADD COLUMN pov_manual INTEGER NOT NULL DEFAULT 0')
    else:
        with db:
            db.execute('ALTER TABLE spans ADD COLUMN pov_manual INTEGER NOT NULL DEFAULT 0')


_TRANSLATION_ORIGINS_TABLE = '''CREATE TABLE IF NOT EXISTS translation_origins (
    span INTEGER NOT NULL REFERENCES spans(id) ON DELETE CASCADE,
    language TEXT NOT NULL,
    origin TEXT NOT NULL CHECK(origin IN ('source_copy', 'generated')),
    PRIMARY KEY(span, language)
)'''


def has_translation_origins(db: sqlite3.Connection) -> bool:
    return table_exists(db, 'translation_origins')


def ensure_translation_origins(db: sqlite3.Connection) -> None:
    if has_translation_origins(db):
        return
    if db.in_transaction:
        db.execute(_TRANSLATION_ORIGINS_TABLE)
    else:
        with db:
            db.execute(_TRANSLATION_ORIGINS_TABLE)


def ensure_indexes(db: sqlite3.Connection) -> None:
    if db.execute("SELECT 1 FROM sqlite_master WHERE type='index' AND name='translations_edited_by_lang'").fetchone():
        return
    if db.in_transaction:
        for stmt in _EXTRA_INDEXES:
            db.execute(stmt)
    else:
        with db:
            for stmt in _EXTRA_INDEXES:
                db.execute(stmt)


def _migrate_volumes(db: sqlite3.Connection, root: Path) -> None:
    # Foreign keys are still off here: SQLite permits adding a non-null FK with
    # a default this way without rebuilding chapters or renumbering its children.
    with db:
        db.execute('BEGIN')
        db.execute(_VOLUMES)
        columns = {row[1] for row in db.execute('PRAGMA table_info(chapters)')}
        if 'volume_id' not in columns:
            db.execute('''ALTER TABLE chapters ADD COLUMN volume_id INTEGER
                NOT NULL DEFAULT 1 REFERENCES volumes(id)''')
        if (db.execute('SELECT 1 FROM chapters LIMIT 1').fetchone()
                and not db.execute('SELECT 1 FROM volumes LIMIT 1').fetchone()):
            folder = _portable_path(root, 'source')
            copies = [p for p in folder.glob('original*')
                      if p.stem == 'original' and p.is_file()]
            if len(copies) > 1:
                raise ValueError('Không xác định được tệp gốc của tập 1 trong thư mục source.')
            row = db.execute("SELECT value FROM settings WHERE name='source_sha256'").fetchone()
            digest = row[0] if row else None
            relative = None
            if copies:
                copy = _portable_path(folder, copies[0].name)
                with copy.open('rb') as stream:
                    copied_digest = hashlib.file_digest(stream, 'sha256').hexdigest()
                if digest and digest != copied_digest:
                    raise ValueError('Tệp gốc của tập 1 không khớp với dữ liệu dự án.')
                digest = copied_digest
                relative = copy.relative_to(root).as_posix()
            db.execute('''INSERT INTO volumes(id,title,source_path,source_sha256)
                VALUES (1,'Tập 1',?,?)''', (relative, digest))
        db.execute('CREATE INDEX IF NOT EXISTS chapters_by_volume ON chapters(volume_id)')
        db.execute('PRAGMA user_version = 6')


def migrate_database(db: sqlite3.Connection, root: Path) -> None:
    version = db.execute('PRAGMA user_version').fetchone()[0]
    if version in (1, 2, 3, 4):
        steps: list[str] = []
        if version == 1:
            steps.append(_READING_PAUSES + ';\nUPDATE audio SET current=0;')
        if version in (1, 2):
            steps.append(_SCENE_RESULTS)
        if version in (1, 2, 3):
            steps.append(_SUGGESTION_REJECTIONS + ';')
        span_cols = {row[1] for row in db.execute('PRAGMA table_info(spans)')}
        if 'addressee_kind' not in span_cols:
            steps.append(
                "ALTER TABLE spans ADD COLUMN addressee_kind TEXT NOT NULL DEFAULT 'unknown';"
            )
        if 'addressee' not in span_cols:
            steps.append('ALTER TABLE spans ADD COLUMN addressee INTEGER REFERENCES characters(id);')
        if 'addressee_manual' not in span_cols:
            steps.append('ALTER TABLE spans ADD COLUMN addressee_manual INTEGER NOT NULL DEFAULT 0;')
        steps.append(_ADDRESS_RULES)
        steps.append('PRAGMA user_version = 5;')
        db.executescript('BEGIN;\n' + '\n'.join(steps) + '\nCOMMIT;')
        version = 5
    if version == 5:
        _migrate_volumes(db, root)
        version = 6
    if version == 6:
        db.executescript('BEGIN;\n' + volume_runs.MIGRATE_V6)
        if db.execute('PRAGMA foreign_key_check').fetchone():
            raise ValueError('Dữ liệu liên kết của dự án không hợp lệ.')
        db.commit()
        version = 7
    if version == 7:
        with db:
            db.execute('BEGIN')
            db.execute('ALTER TABLE voices RENAME TO voices_v7')
            db.execute(_VOICES)
            db.execute('''INSERT INTO voices(engine,version,role,model,voice,locked)
                SELECT CASE WHEN instr(model,':') > 0 THEN substr(model,1,instr(model,':')-1)
                            ELSE model END, version,role,model,voice,locked FROM voices_v7''')
            db.execute('DROP TABLE voices_v7')
            db.execute('PRAGMA user_version = 8')
        version = 8
    if version == 8:
        character_registry.migrate(db)
        version = 9
    if version in (9, 10):
        volume_prescan.migrate(db)
        version = 11
    if version == 11:
        migrate_v12(db)
        version = 12
    if version != 12:
        raise ValueError('Phiên bản dữ liệu dự án không được hỗ trợ.')
    ensure_span_columns(db)
    ensure_translation_origins(db)
    ensure_indexes(db)


@dataclass(frozen=True)
class Volume:
    id: int
    title: str


@dataclass(frozen=True)
class Chapter:
    id: int
    title: str
    text: str
    included: bool
    volume_id: int = 1


@dataclass(frozen=True)
class Span:
    id: int
    start: int
    end: int
    text: str
    role: str
    character_id: int | None
    manual: bool
    translation: str | None
    stale: bool
    addressee_kind: str = 'unknown'
    addressee_id: int | None = None
    addressee_manual: bool = False
    segment_type: str = ''
    speaker_id: str = ''
    emotion: str = ''
    pov_type: str = 'third_person'
    pov_character_id: str | None = None
    pov_manual: bool = False
    source_copy: bool = False


@dataclass(frozen=True)
class AnalysisSpan:
    start: int
    end: int
    role: str
    speaker: str
    addressee_kind: str = 'unknown'
    addressee: str = ''


@dataclass(frozen=True)
class StoryFact:
    start: int
    end: int
    kind: str
    claim: str
    provenance: str


def _name_key(name: str) -> str:
    return character_registry.name_key(name)


def _name_ends(key: str) -> set[str]:
    words = key.split()
    return {words[0], words[-1]} if len(words) > 1 and all(word.isalpha() for word in words) else set()


def language_code(value: str) -> str:
    value = value.lower().strip()
    if not re.fullmatch(r'[a-z]{2,8}(?:-[a-z0-9]{1,8})*', value) or value == 'original':
        raise ValueError('Nhập mã ngôn ngữ, ví dụ vi, en hoặc zh.')
    return value


_APPEND_STAGE = '.volume-append'
_APPEND_PART_RE = re.compile(r'^[0-9a-f]{32}\.part$')
_APPEND_MANIFEST_RE = re.compile(r'^[0-9a-f]{32}\.json$')
_APPEND_TMP_RE = re.compile(r'^[0-9a-f]{32}\.json\.tmp$')
_SHA256_RE = re.compile(r'^[0-9a-f]{64}$')


def _portable_path(root: Path, folder: str) -> Path:
    path = root / folder
    if path.is_symlink() or path.resolve().parent != root.resolve():
        raise ValueError('Đường dẫn trong dự án trỏ ra ngoài thư mục dự án.')
    return path


def _file_sha256(path: Path) -> str:
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def _stable_file_identity(st: os.stat_result) -> tuple[int, int] | None:
    if not stat.S_ISREG(st.st_mode):
        return None
    if st.st_dev == 0 or st.st_ino == 0:
        return None
    return (int(st.st_dev), int(st.st_ino))


def _is_owned_published_file(
    target: Path,
    *,
    expected_digest: str,
    expected_identity: tuple[int, int] | None,
    retained_part: Path | None,
    publish_method: str,
) -> bool:
    """Return True only when target is positively proven to be the exact app-published file."""
    if expected_identity is None or target.is_symlink():
        return False
    try:
        target_stat = target.lstat()
    except OSError:
        return False
    target_identity = _stable_file_identity(target_stat)
    if target_identity is None or target_identity != expected_identity:
        return False

    part_stat: os.stat_result | None = None
    if retained_part is not None and not retained_part.is_symlink():
        try:
            part_stat = retained_part.lstat()
        except OSError:
            part_stat = None

    if publish_method == 'link':
        if part_stat is None:
            return False
        if _stable_file_identity(part_stat) != expected_identity:
            return False
        if not os.path.samestat(part_stat, target_stat):
            return False
    elif publish_method == 'pending':
        if part_stat is not None:
            if _stable_file_identity(part_stat) != expected_identity:
                return False
            if not os.path.samestat(part_stat, target_stat):
                return False
        elif sys.platform != 'win32':
            # Only Windows fallback rename moves .part away before manifest update.
            return False
    elif publish_method == 'rename':
        if part_stat is not None:
            # Rename should have moved .part away; if .part still exists, only accept if hardlinked.
            if _stable_file_identity(part_stat) != expected_identity or not os.path.samestat(part_stat, target_stat):
                return False
    elif publish_method == 'copy_exclusive':
        pass
    else:
        return False

    try:
        return _file_sha256(target) == expected_digest
    except OSError:
        return False


def _copy_exclusive(staged: Path, dest: Path) -> tuple[int, int] | None:
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
    flags |= getattr(os, 'O_NOFOLLOW', 0)
    flags |= getattr(os, 'O_BINARY', 0)
    fd = os.open(dest, flags, 0o666)
    created = True
    try:
        with os.fdopen(fd, 'wb') as dst_stream, staged.open('rb') as src_stream:
            shutil.copyfileobj(src_stream, dst_stream)
            dst_stream.flush()
            os.fsync(dst_stream.fileno())
            identity = _stable_file_identity(os.fstat(dst_stream.fileno()))
        created = False
        return identity
    finally:
        if created:
            dest.unlink(missing_ok=True)


def _publish_file_no_overwrite(staged: Path, dest: Path) -> tuple[str, tuple[int, int] | None]:
    if dest.exists() or dest.is_symlink():
        raise FileExistsError(errno.EEXIST, os.strerror(errno.EEXIST), str(dest))
    try:
        staged_identity = _stable_file_identity(staged.lstat())
    except OSError:
        staged_identity = None
    try:
        os.link(staged, dest)
    except FileExistsError:
        raise
    except OSError:
        if dest.exists() or dest.is_symlink():
            raise FileExistsError(errno.EEXIST, os.strerror(errno.EEXIST), str(dest))
        if sys.platform == 'win32':
            staged.rename(dest)
            try:
                dest_identity = _stable_file_identity(dest.lstat())
            except OSError:
                dest_identity = staged_identity
            return 'rename', dest_identity
        dest_identity = _copy_exclusive(staged, dest)
        return 'copy_exclusive', dest_identity
    return 'link', staged_identity


def _write_append_manifest(
    stage_dir: Path,
    token: str,
    rel_source: str,
    digest: str,
    *,
    publish_method: str,
    file_identity: tuple[int, int] | None,
) -> Path:
    manifest = _portable_path(stage_dir, f'{token}.json')
    tmp = _portable_path(stage_dir, f'{token}.json.tmp')
    body: dict[str, Any] = {
        'source_path': rel_source,
        'source_sha256': digest,
        'publish_method': publish_method,
        'file_dev': file_identity[0] if file_identity is not None else None,
        'file_ino': file_identity[1] if file_identity is not None else None,
    }
    payload = json.dumps(body, separators=(',', ':'))
    with tmp.open('w', encoding='utf-8') as stream:
        stream.write(payload)
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(tmp, manifest)
    return manifest


def recover_pending_appends(root: Path, output_root: Path, db: sqlite3.Connection) -> None:
    """Reconcile interrupted append_volume staging files without touching unverified user files."""
    stage_dir = output_root / _APPEND_STAGE
    if not stage_dir.exists() and not stage_dir.is_symlink():
        return
    stage_dir = _portable_path(output_root, _APPEND_STAGE)
    if not stage_dir.is_dir():
        raise ValueError(f'Đường dẫn tạm thêm tập không hợp lệ: {stage_dir}')
    has_volumes = table_exists(db, 'volumes')
    resolved_root = root.resolve()
    source_folder = output_root / 'source'
    retained_parts: set[str] = set()
    for entry in sorted(stage_dir.iterdir(), key=lambda p: p.name):
        if entry.is_symlink():
            raise ValueError('Đường dẫn trong dự án trỏ ra ngoài thư mục dự án.')
        name = entry.name
        if not _APPEND_MANIFEST_RE.fullmatch(name):
            continue
        token = name[:-5]
        part = stage_dir / f'{token}.part'
        try:
            raw: Any = json.loads(entry.read_text(encoding='utf-8'))
        except (OSError, ValueError):
            raw = None
        if is_dict(raw):
            rel_source = raw.get('source_path')
            digest = raw.get('source_sha256')
            raw_method = raw.get('publish_method')
            publish_method = raw_method if isinstance(raw_method, str) else ''
            raw_dev = raw.get('file_dev')
            raw_ino = raw.get('file_ino')
            recorded_identity = (
                (raw_dev, raw_ino)
                if type(raw_dev) is int and type(raw_ino) is int and raw_dev > 0 and raw_ino > 0
                else None
            )
            if (
                isinstance(rel_source, str)
                and isinstance(digest, str)
                and _SHA256_RE.fullmatch(digest)
            ):
                target = resolved_root / rel_source
                safe_source = source_folder
                try:
                    safe_source = (
                        _portable_path(output_root, 'source')
                        if (source_folder.exists() or source_folder.is_symlink())
                        else source_folder
                    )
                    target_safe = (
                        target.parent == safe_source
                        and '/' not in target.name
                        and '\\' not in target.name
                        and not target.is_symlink()
                        and target.resolve().parent == safe_source.resolve()
                        and target.relative_to(resolved_root).as_posix() == rel_source
                    )
                except ValueError:
                    target_safe = False
                if target_safe:
                    committed = bool(
                        has_volumes
                        and db.execute(
                            'SELECT 1 FROM volumes WHERE source_path=? AND source_sha256=?',
                            (rel_source, digest),
                        ).fetchone()
                    )
                    if committed:
                        if (
                            not target.exists()
                            and not target.is_symlink()
                            and part.is_file()
                            and not part.is_symlink()
                            and _file_sha256(part) == digest
                        ):
                            safe_source.mkdir(exist_ok=True)
                            try:
                                _publish_file_no_overwrite(part, target)
                            except FileExistsError:
                                pass
                        if db.in_transaction:
                            # Matched row may belong to an uncommitted outer transaction on this
                            # connection; keep the manifest (and hardlink .part anchor) until the
                            # outer transaction settles.
                            if publish_method in {'link', 'pending'} and part.exists() and not part.is_symlink():
                                retained_parts.add(part.name)
                            elif part.exists() and not part.is_symlink() and part.is_file():
                                part.unlink(missing_ok=True)
                            continue
                    else:
                        if _is_owned_published_file(
                            target,
                            expected_digest=digest,
                            expected_identity=recorded_identity,
                            retained_part=part,
                            publish_method=publish_method,
                        ):
                            target.unlink(missing_ok=True)
        entry.unlink(missing_ok=True)
        if part.exists() and not part.is_symlink() and part.is_file():
            part.unlink(missing_ok=True)
    for entry in sorted(stage_dir.iterdir(), key=lambda p: p.name):
        if entry.is_symlink():
            raise ValueError('Đường dẫn trong dự án trỏ ra ngoài thư mục dự án.')
        if entry.name in retained_parts:
            continue
        if (_APPEND_PART_RE.fullmatch(entry.name) or _APPEND_TMP_RE.fullmatch(entry.name)) and entry.is_file():
            entry.unlink(missing_ok=True)
    try:
        stage_dir.rmdir()
    except OSError:
        pass


def _check_chapters(chapters: list[DraftChapter]) -> None:
    if not any(c.included and c.text.strip() for c in chapters):
        raise ValueError('Cần ít nhất một phần có nội dung được chọn.')


class Project:
    _snapshot_cache: _ReadSnapshot | None = None

    def __init__(self, root: Path, create: bool = False):
        self.root = root.resolve()
        self.script_lock = threading.RLock()
        self._binding_handles: weakref.WeakSet[Project] = weakref.WeakSet()
        self._binding_lock = threading.RLock()
        self._owner = self
        if create:
            self.root.mkdir(parents=True, exist_ok=True)
        filename = _portable_path(self.root, 'project.db')
        if (not create and not filename.is_file()) or (create and any(self.root.iterdir())):
            raise ValueError('Chọn thư mục trống để tạo dự án.' if create else 'Không tìm thấy project.db trong dự án.')
        self._lock: BinaryIO | None = _portable_path(self.root, '.project.lock').open('a+b')
        try:
            if sys.platform == 'win32':
                import msvcrt

                self._lock.seek(0)
                msvcrt.locking(self._lock.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl

                fcntl.flock(self._lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as exc:
            self._lock.close()
            raise ValueError('Dự án đang mở trong một cửa sổ khác.') from exc
        try:
            self._run_catalog = project_runs._open_catalog(self.root)
            self.database_path, self._output_root = project_runs._active_paths(self)
            filename = self.database_path
            uri = filename.as_uri() + ('?mode=rwc' if create else '?mode=rw')
            volume_delete.check_interrupted(self.root)
            self.db = sqlite3.connect(uri, uri=True, timeout=30, check_same_thread=False)
            if create:
                self.db.executescript('BEGIN;\n' + _SCHEMA + '\nCOMMIT;')
            migrate_database(self.db, self.root)
            recover_pending_appends(self.root, self._output_root, self.db)
            self.db.execute('PRAGMA foreign_keys = ON')
            self.db.execute('PRAGMA journal_mode = WAL')
            with self.db:
                self.db.execute("UPDATE chapter_runs SET state='pending' WHERE state='running'")
                if table_exists(self.db, 'studio_job'):
                    self.db.execute(
                        "UPDATE studio_job SET state='paused' WHERE state IN ('running','pausing')"
                    )
        except BaseException:
            self.close()
            raise

    @property
    def output_root(self) -> Path:
        return self._output_root

    @property
    def run_catalog(self) -> sqlite3.Connection:
        return self._owner._run_catalog

    def bind_run(self, number: int, db: sqlite3.Connection) -> None:
        self.database_path, self._output_root = project_runs._paths(self.root, number)
        self.db = db
        self._snapshot_cache = None

    @contextmanager
    def read_snapshot(self) -> Generator[None, None, None]:
        """Pin a SQLite read snapshot and reuse high-cost read lookups for this request."""
        if self._snapshot_cache is not None:
            yield
            return
        owns_tx = not self.db.in_transaction
        if owns_tx:
            self.db.execute('BEGIN')
        self._snapshot_cache = _ReadSnapshot()
        try:
            yield
        finally:
            self._snapshot_cache = None
            if owns_tx and self.db.in_transaction:
                self.db.rollback()

    @contextmanager
    def exclusive_run_change(self) -> Generator[None]:
        with self.script_lock, self._binding_lock:
            if self._owner is not self or self._lock is None:
                raise ValueError('Cần mở dự án chính để thay đổi lượt chạy.')
            if self._binding_handles or self.db.in_transaction:
                raise ValueError('Hãy dừng tác vụ và đóng bộ đọc trước khi thay đổi lượt chạy.')
            old = self.db
            recover_pending_appends(self.root, self._output_root, old)
            timeout, = old.execute('PRAGMA busy_timeout').fetchone()
            old.execute('PRAGMA busy_timeout=0')
            try:
                old.execute('BEGIN IMMEDIATE')
            except sqlite3.OperationalError as exc:
                raise ValueError('Dự án đang có tác vụ ghi dữ liệu.') from exc
            finally:
                old.execute(f'PRAGMA busy_timeout={timeout}')
            try:
                yield
            finally:
                old.rollback()
                if self.db is not old:
                    old.close()

    def _open_bound(self, read_only: bool) -> Project:
        with self._owner._binding_lock:
            owner = self._owner
            if owner._lock is None:
                raise ValueError('Dự án đã đóng.')
            bound = Project.__new__(Project)
            bound.root = self.root
            bound.database_path = self.database_path
            bound._output_root = self.output_root
            bound._lock = None
            bound._owner = owner
            bound.script_lock = self.script_lock
            bound._binding_lock = owner._binding_lock
            bound._binding_handles = weakref.WeakSet()
            mode = 'ro' if read_only else 'rw'
            bound.db = sqlite3.connect(bound.database_path.as_uri() + f'?mode={mode}&cache=private',
                                       uri=True, timeout=0.1 if read_only else 30)
            try:
                bound.db.execute('PRAGMA foreign_keys = ON')
            except BaseException:
                bound.db.close()
                raise
            owner._binding_handles.add(bound)
            return bound

    def open_read_only(self) -> Project:
        """Read the current version without taking another project lock."""
        return self._open_bound(True)

    def open_worker(self) -> Project:
        """Bind a worker to the current version until the worker closes."""
        return self._open_bound(False)

    @contextmanager
    def script_transaction(self):
        with self.script_lock:
            if self.db.in_transaction:
                yield
            else:
                with self.db:
                    self.db.execute('BEGIN')
                    yield

    def __enter__(self) -> Project:
        return self

    def __exit__(self, *args: object) -> None:
        self.close()

    def close(self) -> None:
        with self.script_lock, self._owner._binding_lock:
            if self._owner is self and self._binding_handles:
                raise ValueError('Hãy đóng tác vụ và bộ đọc trước khi đóng dự án.')
            try:
                try:
                    if hasattr(self, 'db'):
                        if (
                            self._owner is self
                            and hasattr(self, '_output_root')
                            and not self.db.in_transaction
                        ):
                            try:
                                recover_pending_appends(self.root, self._output_root, self.db)
                            except (sqlite3.Error, OSError, ValueError):
                                pass
                        self.db.close()
                finally:
                    if self._owner is self and hasattr(self, '_run_catalog'):
                        self._run_catalog.close()
            finally:
                if self._owner is not self:
                    self._owner._binding_handles.discard(self)
                if self._lock is not None:
                    self._lock.close()
                    self._lock = None

    def setting(self, name: str, default: str = '') -> str:
        snap = self._snapshot_cache
        if snap is not None and name in snap.settings:
            cached = snap.settings[name]
            return default if cached is None else cached
        row = self.db.execute('SELECT value FROM settings WHERE name=?', (name,)).fetchone()
        value = row[0] if row else None
        if snap is not None:
            snap.settings[name] = value
        return default if value is None else value

    def set_setting(self, name: str, value: str) -> None:
        if name == 'novel_id' and self.setting(name) != value:
            raise ValueError('ID truyện không thể thay đổi sau khi tạo dự án.')
        with self.script_transaction():
            self.db.execute('''INSERT INTO settings(name,value) VALUES (?,?)
                ON CONFLICT(name) DO UPDATE SET value=excluded.value''', (name, value))

    def _active_chapters(self, chapter_id: int | None) -> Generator[Chapter, None, None]:
        src = active_chapters_source(self.db)
        legacy = src == 'chapters' and is_legacy_schema(self.db, 6) and 'volume_id' not in table_columns(self.db, 'chapters')
        volume = '1' if legacy else 'volume_id'
        sql = f'SELECT id,title,text,included,{volume} FROM {src}'
        if chapter_id is None:
            rows = self.db.execute(sql + (' ORDER BY id' if legacy else ' ORDER BY volume_id,id'))
        else:
            rows = self.db.execute(sql + ' WHERE id=?', (chapter_id,))
        for i, title, text, included, volume_id in rows:
            yield Chapter(i, title, text, bool(included), volume_id)

    def chapters(self) -> list[Chapter]:
        return list(self._active_chapters(None))

    def active_chapter(self, chapter_id: int) -> Chapter | None:
        # SQLite rowids are signed 64-bit integers. Larger request IDs cannot match.
        if not -(2**63) <= chapter_id < 2**63:
            return None
        return next(self._active_chapters(chapter_id), None)

    def volumes(self) -> list[Volume]:
        if is_legacy_schema(self.db, 6) and not table_exists(self.db, 'volumes'):
            has_chapters = self.db.execute('SELECT 1 FROM chapters LIMIT 1').fetchone()
            return [Volume(1, 'Tập 1')] if has_chapters else []
        return [Volume(*row) for row in self.db.execute('SELECT id,title FROM volumes ORDER BY id')]

    def chapter_volume(self, chapter_id: int) -> int:
        row = self.db.execute('SELECT volume_id FROM chapters WHERE id=?', (chapter_id,)).fetchone()
        if row is None:
            raise ValueError('Chương không tồn tại.')
        return row[0]

    def set_chapter_included(
        self,
        chapter_id: int,
        included: bool,
        *,
        volume_id: int | None = None,
    ) -> bool:
        """Toggle chapters.included on one active chapter without deleting edits or media."""
        if type(chapter_id) is not int or chapter_id <= 0:
            raise ValueError('Mã chương không hợp lệ.')
        if type(included) is not bool:
            raise ValueError('Trạng thái chọn chương phải là boolean.')
        if volume_id is not None and (type(volume_id) is not int or volume_id <= 0):
            raise ValueError('Mã tập không hợp lệ.')
        with self.script_transaction():
            row = self.db.execute(
                'SELECT volume_id, included FROM active_chapters WHERE id=?',
                (chapter_id,),
            ).fetchone()
            if row is None:
                raise LookupError('Chương không tồn tại trong lượt chạy hiện hành.')
            actual_volume, current_included = int(row[0]), bool(row[1])
            if volume_id is not None and actual_volume != volume_id:
                raise ValueError('Chương không thuộc tập đã chọn.')
            if current_included == included:
                return False
            cursor = self.db.execute(
                '''UPDATE chapters SET included=?
                   WHERE id=? AND volume_id=? AND id IN (SELECT id FROM active_chapters)''',
                (int(included), chapter_id, actual_volume),
            )
            if cursor.rowcount != 1:
                raise LookupError('Chương không tồn tại trong lượt chạy hiện hành.')
            return True

    def import_book(self, path: Path, chapters: list[DraftChapter]) -> None:
        if self.db.execute('SELECT 1 FROM volumes LIMIT 1').fetchone():
            raise ValueError('Dự án đã có truyện. Dùng chức năng thêm tập mới.')
        self.append_volume(path, chapters)

    def append_volume(
        self,
        source: Path,
        chapters: list[DraftChapter],
        *,
        select_quick_volume: bool = False,
    ) -> int:
        _check_chapters(chapters)
        with self.script_lock:
            recover_pending_appends(self.root, self.output_root, self.db)
            folder = _portable_path(self.output_root, 'source')
            stage_dir = _portable_path(self.output_root, _APPEND_STAGE)
            token = uuid.uuid4().hex
            savepoint = f'append_volume_{token}'
            staged_file: Path | None = None
            manifest_file: Path | None = None
            copy: Path | None = None
            digest = ''
            publish_method = 'pending'
            published_identity: tuple[int, int] | None = None
            published_copy = False
            created_stage_dir = False
            owns_transaction = not self.db.in_transaction
            savepoint_started = False
            try:
                if owns_transaction:
                    self.db.execute('BEGIN IMMEDIATE')
                else:
                    self.db.execute(f'SAVEPOINT {savepoint}')
                    savepoint_started = True
                volume = self.db.execute('SELECT coalesce(max(id),0)+1 FROM volumes').fetchone()[0]
                stem = 'original' if volume == 1 else f'volume-{volume:04d}'
                copy = _portable_path(folder, stem + source.suffix.lower())
                if copy.exists() or copy.is_symlink():
                    raise FileExistsError(errno.EEXIST, os.strerror(errno.EEXIST), str(copy))
                if not stage_dir.exists():
                    stage_dir.mkdir(exist_ok=True)
                    created_stage_dir = True
                staged_file = _portable_path(stage_dir, f'{token}.part')
                with source.open('rb') as original:
                    with staged_file.open('w+b') as output:
                        shutil.copyfileobj(original, output)
                        output.flush()
                        os.fsync(output.fileno())
                        output.seek(0)
                        digest = hashlib.file_digest(output, 'sha256').hexdigest()
                staged_identity = _stable_file_identity(staged_file.lstat())
                if self.db.execute('SELECT 1 FROM volumes WHERE source_sha256=?', (digest,)).fetchone():
                    raise ValueError('Tệp trùng nội dung với một tập đã có trong dự án.')
                rel_source = copy.relative_to(self.root).as_posix()
                self.db.execute(
                    'INSERT INTO volumes(id,title,source_name,source_path,source_sha256) '
                    'VALUES (?,?,?,?,?)',
                    (volume, source.stem, source.name, rel_source, digest),
                )
                self.insert_chapters(volume, chapters)
                if select_quick_volume:
                    self.set_setting('quick_run_volume', str(volume))
                manifest_file = _write_append_manifest(
                    stage_dir,
                    token,
                    rel_source,
                    digest,
                    publish_method='pending',
                    file_identity=staged_identity,
                )
                folder.mkdir(exist_ok=True)
                publish_method, published_identity = _publish_file_no_overwrite(staged_file, copy)
                published_copy = True
                manifest_file = _write_append_manifest(
                    stage_dir,
                    token,
                    rel_source,
                    digest,
                    publish_method=publish_method,
                    file_identity=published_identity,
                )
                if owns_transaction:
                    self.db.commit()
                else:
                    self.db.execute(f'RELEASE SAVEPOINT {savepoint}')
                    savepoint_started = False
            except BaseException:
                if owns_transaction:
                    if self.db.in_transaction:
                        self.db.rollback()
                elif savepoint_started:
                    self.db.execute(f'ROLLBACK TO SAVEPOINT {savepoint}')
                    self.db.execute(f'RELEASE SAVEPOINT {savepoint}')
                if published_copy and copy is not None:
                    if _is_owned_published_file(
                        copy,
                        expected_digest=digest,
                        expected_identity=published_identity,
                        retained_part=staged_file,
                        publish_method=publish_method,
                    ):
                        copy.unlink(missing_ok=True)
                if manifest_file is not None:
                    manifest_file.unlink(missing_ok=True)
                if staged_file is not None:
                    staged_file.unlink(missing_ok=True)
                if created_stage_dir or stage_dir.exists():
                    try:
                        stage_dir.rmdir()
                    except OSError:
                        pass
                raise
            if owns_transaction:
                manifest_file.unlink(missing_ok=True)
                staged_file.unlink(missing_ok=True)
                try:
                    stage_dir.rmdir()
                except OSError:
                    pass
            elif publish_method != 'link':
                staged_file.unlink(missing_ok=True)
            return volume

    def delete_volume(self, volume_id: int) -> None:
        """Remove one volume and its owned files. The caller must stop project workers first."""
        volume_delete.delete(self, volume_id)

    def insert_chapters(self, volume: int, chapters: list[DraftChapter], run: int = 1) -> None:
        self.db.executemany('INSERT INTO chapters(volume_id,run_number,title,text,included) VALUES (?,?,?,?,?)',
                            ((volume, run, c.title, c.text, c.included) for c in chapters))

    def edit_chapters(self, chapters: list[DraftChapter]) -> None:
        _check_chapters(chapters)
        volumes = self.volumes()
        if len(volumes) > 1:
            raise ValueError('Không thể chia lại toàn bộ chương khi dự án có nhiều tập.')
        if any(self.db.execute(f'SELECT 1 FROM {table} JOIN active_chapters ON active_chapters.id=chapter LIMIT 1')
               .fetchone() for table in ('work', 'spans')):
            raise ValueError('Không thể chia lại chương sau khi đã bắt đầu phân tích.')
        with self.script_transaction():
            self.db.execute('DELETE FROM chapters WHERE id IN (SELECT id FROM active_chapters)')
            if not volumes:
                self.db.execute("INSERT INTO volumes(id,title) VALUES (1,'Tập 1')")
            volume = volumes[0].id if volumes else 1
            run, = self.db.execute('SELECT number FROM volume_runs WHERE volume_id=? AND active', (volume,)).fetchone()
            self.insert_chapters(volume, chapters, run)

    def spans(self, chapter: int, target: str = '') -> list[Span]:
        text = self.db.execute('SELECT text FROM chapters WHERE id=?', (chapter,)).fetchone()[0]
        if is_legacy_schema(self.db, 9):
            cols = table_columns(self.db, 'spans')
            legacy_v5 = is_legacy_schema(self.db, 5)
            akind_expr = 's.addressee_kind' if (not legacy_v5 or 'addressee_kind' in cols) else "'unknown'"
            aid_expr = 's.addressee' if (not legacy_v5 or 'addressee' in cols) else 'NULL'
            amanual_expr = 's.addressee_manual' if (not legacy_v5 or 'addressee_manual' in cols) else '0'
            seg_expr = 's.segment_type' if 'segment_type' in cols else "''"
            spk_expr = 's.speaker_id' if 'speaker_id' in cols else "''"
            emo_expr = 's.emotion' if 'emotion' in cols else "''"
            pov_type_expr = 's.pov_type' if 'pov_type' in cols else "'third_person'"
            pov_char_expr = 's.pov_character_id' if 'pov_character_id' in cols else 'NULL'
            pov_manual_expr = 's.pov_manual' if 'pov_manual' in cols else '0'
        else:
            akind_expr = 's.addressee_kind'
            aid_expr = 's.addressee'
            amanual_expr = 's.addressee_manual'
            seg_expr = 's.segment_type'
            spk_expr = 's.speaker_id'
            emo_expr = 's.emotion'
            pov_type_expr = 's.pov_type'
            pov_char_expr = 's.pov_character_id'
            pov_manual_expr = 's.pov_manual' if has_span_pov_manual(self.db) else '0'
        has_origins = has_translation_origins(self.db)
        if has_origins:
            source_copy_expr = "CASE WHEN t.edited IS NULL AND o.origin='source_copy' THEN 1 ELSE 0 END"
            origin_join = 'LEFT JOIN translation_origins o ON o.span=s.id AND o.language=?'
            params: tuple[object, ...] = (target, target, chapter)
        else:
            source_copy_expr = '0'
            origin_join = ''
            params = (target, chapter)
        return [Span(i, start, end, text[start:end], role, char, bool(manual), translated, bool(stale),
                     akind, aid, bool(amanual), segment_type, speaker_id, emotion, pov_type, pov_character_id,
                     bool(pov_manual), bool(source_copy))
                for i, start, end, role, char, manual, translated, stale, akind, aid, amanual,
                    segment_type, speaker_id, emotion, pov_type, pov_character_id, pov_manual, source_copy in self.db.execute(f'''
                    SELECT s.id,s.start,s.end,s.role,s.character,s.manual,
                           coalesce(t.edited,t.generated),t.stale,
                           {akind_expr},{aid_expr},{amanual_expr},
                           {seg_expr},{spk_expr},{emo_expr},{pov_type_expr},{pov_char_expr},{pov_manual_expr},
                           {source_copy_expr}
                    FROM spans s LEFT JOIN translations t ON t.span=s.id AND t.language=?
                    {origin_join}
                    WHERE s.chapter=? ORDER BY s.start''', params)]

    def _scene_filter(self) -> str:
        return _SCENE_GOAL_ELIGIBLE if self.setting('goal_mode') == '1' else _SCENE_ELIGIBLE

    def scene_targets(self, chapter: int) -> list[Span]:
        if is_legacy_schema(self.db, 3) and not table_exists(self.db, 'scene_results'):
            return []
        if is_legacy_schema(self.db, 5) and 'addressee_kind' not in table_columns(self.db, 'spans'):
            akind_expr, aid_expr, amanual_expr = "'unknown'", 'NULL', '0'
        else:
            akind_expr, aid_expr, amanual_expr = 's.addressee_kind', 's.addressee', 's.addressee_manual'
        rows = self.db.execute(f'''SELECT s.id,s.start,s.end,s.character,{akind_expr},{aid_expr},{amanual_expr}
            FROM spans s WHERE {self._scene_filter()} ORDER BY s.start''', (chapter,)).fetchall()
        if not rows:
            return []
        text = self.db.execute('SELECT text FROM chapters WHERE id=?', (chapter,)).fetchone()[0]
        return [Span(i, start, end, text[start:end], 'review', char, False, None, False,
                     akind, aid, bool(amanual))
                for i, start, end, char, akind, aid, amanual in rows]

    def save_scene_result(self, chapter: int, span_id: int, character_id: int | None,
                          evidence_start: int | None, evidence_end: int | None) -> None:
        """Record one attempt in the caller's transaction using chapter-relative [start, end) offsets."""
        goal = self.setting('goal_mode') == '1'
        eligible = _SCENE_GOAL_ELIGIBLE if goal else _SCENE_ELIGIBLE
        if not self.db.execute(f'''SELECT 1 FROM spans s WHERE {eligible} AND s.id=?''',
                               (chapter, span_id)).fetchone():
            return
        if character_id is None:
            if goal:
                raise ValueError('Chế độ GOAL yêu cầu xác định người nói, không được bỏ trống.')
            if evidence_start is not None or evidence_end is not None:
                raise ValueError('Không thể lưu căn cứ khi chưa xác định người nói.')
        else:
            text = self.db.execute('SELECT text FROM chapters WHERE id=?', (chapter,)).fetchone()[0]
            if (evidence_start is None or evidence_end is None
                    or not 0 <= evidence_start < evidence_end <= len(text)):
                raise ValueError('Căn cứ gán vai không nằm trong nguyên văn chương.')
            self._change_speaker(span_id, chapter, 'character', character_id, False)
            if goal:
                self.db.execute('UPDATE translations SET stale=0 WHERE span=? AND edited IS NOT NULL', (span_id,))
            self.db.execute('''UPDATE chapter_runs SET state='pending'
                WHERE chapter=? AND kind='audio' ''', (chapter,))
            self.db.execute('''UPDATE chapter_runs SET state='pending'
                WHERE chapter=? AND kind='translate' AND (
                    ? = 0 OR EXISTS (
                        SELECT 1 FROM translations t WHERE t.span=? AND t.language=chapter_runs.version AND t.edited IS NULL
                    ) OR NOT EXISTS (
                        SELECT 1 FROM translations t WHERE t.span=? AND t.language=chapter_runs.version
                    )
                )''', (chapter, int(goal), span_id, span_id))
        self.db.execute('INSERT OR REPLACE INTO scene_results VALUES (?,?,?)',
                        (span_id, evidence_start, evidence_end))

    def scene_evidence(self, span_id: int) -> str:
        if is_legacy_schema(self.db, 3) and not table_exists(self.db, 'scene_results'):
            return ''
        row = self.db.execute('''SELECT c.text,r.evidence_start,r.evidence_end FROM scene_results r
            JOIN spans s ON s.id=r.span JOIN chapters c ON c.id=s.chapter
            WHERE r.span=? AND r.evidence_start IS NOT NULL''', (span_id,)).fetchone()
        return row[0][row[1]:row[2]] if row else ''

    def characters(self) -> list[tuple[int, str, str]]:
        names: dict[int, list[str]] = {}
        for i, name in self.db.execute('SELECT character,name FROM aliases ORDER BY folded'):
            names.setdefault(i, []).append(name)
        return [(i, name, ', '.join(a for a in names.get(i, []) if a != name)) for i, name in
                self.db.execute('SELECT id,name FROM characters ORDER BY id')]

    def fact_rows(self) -> sqlite3.Cursor:
        return self.db.execute('''SELECT c.id,c.title,f.start,f.kind,f.claim,
            substr(c.text,f.start+1,f.end-f.start),f.provenance FROM facts f
            JOIN active_chapters c ON f.chapter=c.id ORDER BY c.volume_id,c.id,f.start,f.rowid''')

    def facts(self) -> list[tuple[str, str, str, str, str]]:
        return [(title, kind, claim, quote, provenance)
                for _, title, _, kind, claim, quote, provenance in self.fact_rows()]

    def fact_locations(self) -> list[tuple[int, int]]:
        return [(chapter, start) for chapter, _, start, *_ in self.fact_rows()]

    def merge_suggestions(self) -> list[tuple[int, int]]:
        names = {i: _name_key(name) for i, name in self.db.execute('SELECT id,name FROM characters')}
        owners: dict[str, set[int]] = {}
        full_names: dict[str, set[int]] = {}
        for i, name in self.db.execute('SELECT id,name FROM characters UNION ALL SELECT character,name FROM aliases'):
            key = _name_key(name)
            owners.setdefault(key, set()).add(i)
            for short in _name_ends(key):
                full_names.setdefault(short, set()).add(i)

        candidates: dict[int, set[int]] = {}
        for source, short in names.items():
            matches = full_names.get(short)
            if matches and len(matches) == 1 and owners[short] == {source}:
                target = next(iter(matches))
                if (source != target and short in _name_ends(names[target])
                        and owners[names[target]] == {target}):
                    candidates[source] = {target}

        for source, target in self.db.execute('SELECT source,target FROM suggestions'):
            left, right = names[source], names[target]
            # Re-evaluate saved suggestions against the current family, including legacy projects.
            if (full_names.get(left, set()) - {source} or full_names.get(right, set()) - {target}
                    or (_name_ends(left) & _name_ends(right) and left != right)):
                continue
            if len(owners[left]) == len(owners[right]) == 1:
                candidates.setdefault(source, set()).add(target)

        if is_legacy_schema(self.db, 4) and not table_exists(self.db, 'suggestion_rejections'):
            rejected: set[tuple[int, int]] = set()
        else:
            rejected = {
                (first, second)
                for first, second in self.db.execute('SELECT first,second FROM suggestion_rejections')
            }
        return sorted(
            (source, target)
            for source, targets in candidates.items()
            if len(targets) == 1
            for target in targets
            if (min(source, target), max(source, target)) not in rejected
        )

    def _alias_owners(self, name: str) -> set[int]:
        exact = {i for (i,) in self.db.execute('SELECT character FROM aliases WHERE folded=?', (name.casefold(),))}
        if exact:
            return exact
        key = _name_key(name)
        return {i for label, i in self.db.execute('SELECT name,character FROM aliases') if _name_key(label) == key}

    def _character(self, name: str) -> int | None:
        name = name.strip()
        if name.startswith('id:') and name[3:].isdigit():
            candidate = int(name[3:])
            return candidate if character_registry.public_id(self, candidate) else None
        if name.startswith('char_'):
            return character_registry.internal_id(self, name)
        if (not name or character_registry.is_group(name)
                or name.upper() in character_registry.SYSTEM_ROLES
                or _name_key(name) in character_registry.SYSTEM_TO_ROLE.values()
                or _name_key(name) in {_name_key(label) for label in character_registry.SYSTEM_ROLES.values()}):
            return None
        matches = self._alias_owners(name)
        if len(matches) == 1:
            return next(iter(matches))
        if matches:
            return None
        i = self.db.execute('INSERT INTO characters(name) VALUES (?)', (name,)).lastrowid
        assert i is not None
        self.db.execute('INSERT INTO aliases VALUES (?,?,?)', (name, name.casefold(), i))
        return i

    def analysis_replacement_error(self, chapter: int, start: int, end: int) -> str | None:
        row = self.db.execute('SELECT length(text) FROM chapters WHERE id=?', (chapter,)).fetchone()
        if row is None:
            return 'Không tìm thấy chương để cập nhật phân tích.'
        text_len = row[0]
        if start < 0 or end > text_len or start >= end:
            return 'Khoảng phân tích không khớp độ dài nguyên văn; hãy mở lại hoặc nhập lại chương trước khi chạy lại.'
        if self.db.execute(
            'SELECT 1 FROM spans WHERE chapter=? AND (start<0 OR end<=start OR end>?)',
            (chapter, text_len),
        ).fetchone():
            return 'Các đoạn đã lưu vượt khỏi nguyên văn; hãy đặt lại phân tích chương trước khi chạy lại.'
        pov_manual_clause = ' OR pov_manual=1' if has_span_pov_manual(self.db) else ''
        protected = self.db.execute(f'''SELECT start,end FROM spans s
            WHERE chapter=? AND start<? AND end>? AND (manual=1 OR addressee_manual=1{pov_manual_clause} OR EXISTS(
                SELECT 1 FROM translations WHERE span=s.id AND edited IS NOT NULL))
            ORDER BY start,end''', (chapter, end, start)).fetchall()
        prev_end = start
        for lo, hi in protected:
            if lo < prev_end or hi > end:
                return 'Các đoạn sửa tay chồng chéo hoặc vượt khỏi khoảng cập nhật; hãy giữ bản dịch tay rồi đặt lại phân tích chương.'
            prev_end = hi
        return None

    def _resolve_addressee(
        self,
        role: str,
        speaker_id: int | None,
        addressee_kind: str,
        addressee: str,
    ) -> tuple[str, int | None]:
        if addressee_kind not in {'character', 'group', 'self', 'unknown'}:
            raise ValueError('Loại người nghe không hợp lệ.')
        if role == 'narrator':
            return ('unknown', None)
        if addressee_kind != 'character':
            return (addressee_kind, None)
        clean = addressee.strip()
        if character_registry.is_group(clean) or clean == 'SYS_CROWD':
            return ('group', None)
        if clean in character_registry.SYSTEM_ROLES:
            return ('unknown', None)
        target_id: int | None = None
        if clean.startswith('id:') and clean[3:].isdigit():
            candidate = int(clean[3:])
            if self.db.execute('SELECT 1 FROM characters WHERE id=?', (candidate,)).fetchone():
                target_id = candidate
        elif clean:
            target_id = self._character(clean)
        if target_id is None:
            return ('unknown', None)
        if speaker_id is not None and target_id == speaker_id:
            return ('self', None)
        return ('character', target_id)

    def apply_analysis(self, chapter: int, start: int, end: int, proposed: list[AnalysisSpan],
                       facts: list[StoryFact], aliases: dict[str, str]) -> None:
        if not proposed or proposed[0].start != start or proposed[-1].end != end or any(
            s.start >= s.end or (i > 0 and proposed[i-1].end != s.start)
            for i, s in enumerate(proposed)
        ):
            raise ValueError('Kết quả phân tích không phủ nguyên văn đúng thứ tự.')
        if issue := self.analysis_replacement_error(chapter, start, end):
            raise ValueError(issue)
        for alias, canonical in aliases.items():
            if character_registry.is_group(alias) or character_registry.is_group(canonical):
                continue
            left, right = _name_key(alias), _name_key(canonical)
            left_ends, right_ends = _name_ends(left), _name_ends(right)
            if left in right_ends or right in left_ends:
                # A shared name component is a merge candidate, not an alias until confirmed.
                self._character(canonical if left in right_ends else alias)
                continue
            if left != right and left_ends & right_ends:
                continue
            owners = self._alias_owners(alias)
            if len(owners) > 1:
                continue
            if owners:
                owner_name = self.db.execute('SELECT name FROM characters WHERE id=?', (next(iter(owners)),))
                if _name_key(owner_name.fetchone()[0]) != left:
                    continue
            target = self._character(canonical)
            if target is None:
                continue
            if len(owners) == 1 and target not in owners:
                self.db.execute('INSERT OR IGNORE INTO suggestions VALUES (?,?)', (next(iter(owners)), target))
            elif not owners or owners == {target}:
                self.db.execute('INSERT OR IGNORE INTO aliases VALUES (?,?,?)', (alias, alias.casefold(), target))
        old = self.db.execute('''SELECT id,start,end,role,character,addressee_kind,addressee,addressee_manual,
            manual OR addressee_manual OR pov_manual OR EXISTS(
                SELECT 1 FROM translations WHERE span=s.id AND edited IS NOT NULL) FROM spans s
            WHERE chapter=? AND start<? AND end>? ORDER BY start''', (chapter, end, start)).fetchall()
        protected = [(lo, hi) for _, lo, hi, *_, is_protected in old if is_protected]
        existing = {
            (lo, hi): (i, role, char, akind, aid, bool(amanual))
            for i, lo, hi, role, char, akind, aid, amanual, _ in old
        }
        keep = {(lo, hi) for lo, hi in protected}
        for item in proposed:
            system_role = character_registry.SYSTEM_TO_ROLE.get(item.speaker)
            role = system_role or item.role
            if role == 'character' and character_registry.is_group(item.speaker):
                role = 'crowd'
            char = self._character(item.speaker) if item.speaker and role in {'character', 'narrator'} else None
            if role == 'narrator' and item.speaker and system_role is None and char is None:
                raise ValueError('Danh tính người kể trùng với nhiều nhân vật; cần tên phân biệt rõ ràng.')
            role = 'review' if role == 'character' and char is None else role
            akind, aid = self._resolve_addressee(role, char, item.addressee_kind, item.addressee)
            cursor = item.start
            pieces: list[tuple[int, int]] = []
            for lo, hi in protected:
                if hi <= cursor or lo >= item.end:
                    continue
                if cursor < lo:
                    pieces.append((cursor, lo))
                cursor = hi
            if cursor < item.end:
                pieces.append((cursor, item.end))
            for lo, hi in pieces:
                keep.add((lo, hi))
                previous = existing.get((lo, hi))
                if previous is None:
                    self.db.execute(
                        'INSERT INTO spans(chapter,start,end,role,character,addressee_kind,addressee) '
                        'VALUES (?,?,?,?,?,?,?)',
                        (chapter, lo, hi, role, char, akind, aid),
                    )
                    self.invalidate_audio(chapter)
                else:
                    prev_id, prev_role, prev_char, prev_akind, prev_aid, prev_amanual = previous
                    if (prev_role, prev_char) != (role, char):
                        self._change_speaker(prev_id, chapter, role, char, False)
                        self.db.execute('DELETE FROM scene_results WHERE span=?', (prev_id,))
                    if not prev_amanual and (prev_akind, prev_aid) != (akind, aid):
                        self.db.execute(
                            'UPDATE spans SET addressee_kind=?,addressee=? WHERE id=?',
                            (akind, aid, prev_id),
                        )
                        self.db.execute('UPDATE translations SET stale=1 WHERE span=? AND edited IS NULL', (prev_id,))
                        self.db.execute(
                            'DELETE FROM reading_pauses WHERE chapter=? AND version<>? AND unit=?',
                            (chapter, 'original', prev_id),
                        )
                        self.db.execute(
                            "UPDATE audio SET current=0 WHERE chapter=? AND version<>'original'",
                            (chapter,),
                        )
        for (lo, hi), (i, *_) in existing.items():
            if (lo, hi) not in keep:
                self.db.execute('DELETE FROM spans WHERE id=?', (i,))
                self.db.execute('DELETE FROM reading_pauses WHERE chapter=? AND version<>? AND unit=?',
                                (chapter, 'original', i))
                self.invalidate_audio(chapter)
        self.db.execute('DELETE FROM facts WHERE chapter=? AND unit=?', (chapter, start))
        self.db.executemany('INSERT OR IGNORE INTO facts VALUES (?,?,?,?,?,?,?)',
                           ((chapter, start, f.start, f.end, f.kind, f.claim, f.provenance) for f in facts))

    def reading_pauses(self, chapter: int, version: str) -> dict[tuple[int, int], str]:
        return {(unit, offset): level for unit, offset, level in self.db.execute(
            'SELECT unit,offset,level FROM reading_pauses WHERE chapter=? AND version=?', (chapter, version))}

    def replace_reading_pauses(self, chapter: int, version: str, unit: int, pauses: dict[int, str]) -> None:
        key = (chapter, version, unit)
        current = dict(self.db.execute('SELECT offset,level FROM reading_pauses '
                                       'WHERE chapter=? AND version=? AND unit=?', key))
        if current == pauses:
            return
        self.db.execute('DELETE FROM reading_pauses WHERE chapter=? AND version=? AND unit=?', key)
        self.db.executemany('INSERT INTO reading_pauses VALUES (?,?,?,?,?)',
                            ((*key, offset, level) for offset, level in pauses.items()))
        self.invalidate_audio(chapter, version)

    def invalidate_audio(self, chapter: int, version: str | None = None) -> None:
        if version is None:
            self.db.execute('UPDATE audio SET current=0 WHERE chapter=?', (chapter,))
        else:
            self.db.execute('UPDATE audio SET current=0 WHERE chapter=? AND version=?', (chapter, version))

    def invalidate_audio_exports(
        self,
        chapter: int,
        version: str,
        *,
        reason: str = 'chapter_invalidated',
    ) -> None:
        """Archive verified live exports referencing chapter as 'previous', then mark receipts stale."""
        from . import edition_exports

        edition_exports.archive_exports_for_chapter(
            self,
            chapter,
            version,
            reason=reason,
        )
        prefix = f'audio_export:{version}:'
        rows = self.db.execute(
            'SELECT name, value FROM settings WHERE name LIKE ?',
            (prefix + '%',),
        ).fetchall()
        updates: list[tuple[str, str]] = []
        for name, raw in rows:
            parts = str(name).split(':')
            if len(parts) != 3 or parts[0] != 'audio_export':
                continue
            if not raw:
                continue
            try:
                saved = json.loads(raw)
            except ValueError:
                continue
            if not is_dict(saved) or saved.get('stale') is True:
                continue
            raw_chapters = saved.get('chapters')
            if not is_list(raw_chapters):
                continue
            if any(is_list(item) and len(item) == 2 and item[0] == chapter for item in raw_chapters):
                updated = dict(saved)
                updated['stale'] = True
                updates.append((name, json.dumps(updated)))
        if updates:
            with self.script_transaction():
                self.db.executemany(
                    'INSERT OR REPLACE INTO settings VALUES (?,?)',
                    updates,
                )

    def _change_speaker(
        self,
        span: int,
        chapter: int,
        role: str,
        character: int | None,
        manual: bool,
        *,
        preserve_translation: bool = False,
    ) -> None:
        previous = self.db.execute('SELECT segment_type FROM spans WHERE id=?', (span,)).fetchone()
        thought = bool(previous and previous[0] == 'inner_thought' and role in {'narrator', 'character'})
        segment_type = 'inner_thought' if thought else ('narration' if role == 'narrator' else 'dialogue')
        identity = character_registry.public_id(self, character) if character is not None else None
        systems = {value: key for key, value in character_registry.SYSTEM_TO_ROLE.items()}
        speaker = identity if role == 'character' else systems.get(role, 'SYS_EXTRA_MALE')
        pov = identity if role == 'narrator' or thought else None
        self.db.execute('''UPDATE spans SET role=?,character=?,manual=?,segment_type=?,speaker_id=?,
            pov_type=?,pov_character_id=?,pov_manual=CASE WHEN ? THEN 0 ELSE pov_manual END WHERE id=?''',
                        (role, character, manual, segment_type, speaker,
                         'first_person' if pov else 'third_person', pov, manual, span))
        if role == 'narrator':
            self.db.execute("UPDATE spans SET addressee_kind='unknown',addressee=NULL WHERE id=?", (span,))
        elif character is not None:
            self.db.execute(
                "UPDATE spans SET addressee_kind='self',addressee=NULL "
                "WHERE id=? AND addressee_kind='character' AND addressee=?",
                (span, character),
            )
        if not preserve_translation:
            self.db.execute('UPDATE translations SET stale=1 WHERE span=?', (span,))
            self.db.execute('DELETE FROM reading_pauses WHERE chapter=? AND version<>? AND unit=?',
                            (chapter, 'original', span))
        if role != 'review':
            bounds = self.db.execute('SELECT start, end FROM spans WHERE id=?', (span,)).fetchone()
            if bounds is not None:
                self.db.execute(
                    "DELETE FROM script_warnings WHERE chapter=? AND start=? AND end=? "
                    "AND code IN ('dialogue_narrator_speaker','invalid_speaker_id')",
                    (chapter, bounds[0], bounds[1]),
                )
        self.invalidate_audio(chapter)

    def set_speaker(
        self,
        span: int,
        role: str,
        character: int | None,
        *,
        preserve_translation: bool = False,
        manual: bool = True,
    ) -> None:
        roles = {'narrator', 'character', 'unknown', 'review', 'crowd', 'extra_male', 'extra_female'}
        if (role not in roles or (role == 'character' and character is None)
                or (role not in {'character', 'narrator'} and character is not None)):
            raise ValueError('Vai đọc không hợp lệ.')
        if character is not None and not self.db.execute('SELECT 1 FROM characters WHERE id=?', (character,)).fetchone():
            raise ValueError('Nhân vật không còn tồn tại.')
        row = self.db.execute('''SELECT chapter,role,character,segment_type,speaker_id,pov_type,pov_character_id
            FROM spans WHERE id=?''', (span,)).fetchone()
        if row is None:
            raise ValueError('Đoạn gốc không còn tồn tại.')
        chapter, previous, old_character, segment_type, speaker_id, pov_type, pov_character_id = row
        identity = character_registry.public_id(self, character) if character is not None else None
        thought = segment_type == 'inner_thought' and role in {'narrator', 'character'}
        expected_type = 'inner_thought' if thought else ('narration' if role == 'narrator' else 'dialogue')
        expected_speaker = identity if role == 'character' else next(
            (key for key, value in character_registry.SYSTEM_TO_ROLE.items() if value == role), 'SYS_EXTRA_MALE')
        expected_pov = identity if role == 'narrator' or thought else None
        unchanged = ((role, character, expected_type, expected_speaker,
                      'first_person' if expected_pov else 'third_person', expected_pov)
                     == (previous, old_character, segment_type, speaker_id, pov_type, pov_character_id))
        with self.script_transaction():
            if unchanged:
                if manual:
                    self.db.execute('UPDATE spans SET manual=1,pov_manual=0 WHERE id=?', (span,))
                if role != 'review':
                    bounds = self.db.execute('SELECT start, end FROM spans WHERE id=?', (span,)).fetchone()
                    if bounds is not None:
                        self.db.execute(
                            "DELETE FROM script_warnings WHERE chapter=? AND start=? AND end=? "
                            "AND code IN ('dialogue_narrator_speaker','invalid_speaker_id')",
                            (chapter, bounds[0], bounds[1]),
                        )
            else:
                self._change_speaker(
                    span,
                    chapter,
                    role,
                    character,
                    manual,
                    preserve_translation=preserve_translation,
                )
                self.db.execute('DELETE FROM scene_results WHERE span=?', (span,))

    def confirm_pov_narrator(
        self,
        chapter: int,
        character: int | None,
        *,
        scope: str = 'chapter',
        start_offset: int | None = None,
        end_offset: int | None = None,
        span_ids: Sequence[int] | None = None,
        only_unresolved: bool = False,
    ) -> int:
        """Confirm the narrator POV for a chapter or exact selected spans without altering dialogue, manual speaker edits, or locked voices."""
        if scope not in {'chapter', 'scene', 'spans'}:
            raise ValueError('Phạm vi xác nhận người kể phải là chương hoặc các đoạn đang chọn.')
        chapter_row = self.db.execute(
            'SELECT volume_id, run_number, text FROM chapters WHERE id=?',
            (chapter,),
        ).fetchone()
        if chapter_row is None:
            raise ValueError('Chương không tồn tại.')
        volume_id, run_number, text = chapter_row
        selected_span_ids: set[int] | None = None
        if scope != 'chapter':
            if span_ids is not None:
                if start_offset is not None or end_offset is not None:
                    raise ValueError('Chỉ chọn phạm vi theo danh sách đoạn hoặc theo khoảng ký tự.')
                if any(type(item) is not int for item in span_ids):
                    raise ValueError('Danh sách đoạn được chọn không hợp lệ.')
                selected_span_ids = set(span_ids)
                if not selected_span_ids:
                    raise ValueError('Chưa chọn đoạn nào để xác nhận người kể.')
            elif (type(start_offset) is not int or type(end_offset) is not int
                    or not 0 <= start_offset < end_offset <= len(text)):
                raise ValueError('Phạm vi cảnh không hợp lệ trong nguyên văn chương.')
        identity: str | None = None
        if character is not None:
            identity = character_registry.public_id(self, character)
            if identity is None:
                raise ValueError('Nhân vật không còn tồn tại.')
        pov_type = 'first_person' if identity is not None else 'third_person'
        updated = 0
        audio_changed = False
        with self.script_transaction():
            rows = self.db.execute(
                '''SELECT id, start, end, role, character, manual, segment_type, speaker_id,
                          pov_type, pov_character_id, pov_manual
                   FROM spans WHERE chapter=? ORDER BY start''',
                (chapter,),
            ).fetchall()
            if selected_span_ids is not None and not selected_span_ids.issubset({row[0] for row in rows}):
                raise ValueError('Đoạn được chọn không thuộc chương này.')
            for (span_id, s_start, s_end, role, char_id, manual, seg_type, speaker_id,
                 cur_pov_type, cur_pov_id, cur_pov_manual) in rows:
                if scope != 'chapter':
                    if selected_span_ids is not None:
                        if span_id not in selected_span_ids:
                            continue
                    else:
                        assert start_offset is not None and end_offset is not None
                        if s_end <= start_offset or s_start >= end_offset:
                            continue
                effective_type = seg_type or ('narration' if role == 'narrator' else 'dialogue')
                if effective_type not in {'narration', 'inner_thought'}:
                    continue
                if manual:
                    continue
                if only_unresolved and not (cur_pov_type == 'first_person' and cur_pov_id is None):
                    continue
                if identity is not None:
                    new_role = 'narrator' if effective_type == 'narration' else 'character'
                    new_char: int | None = character
                    new_speaker = identity
                    new_pov_type, new_pov_id = 'first_person', identity
                else:
                    new_pov_type, new_pov_id = 'third_person', None
                    if effective_type == 'narration':
                        new_role, new_char, new_speaker = 'narrator', None, 'SYS_NARRATOR'
                    else:
                        was_first_person_pov = (
                            cur_pov_type == 'first_person'
                            and cur_pov_id is not None
                            and speaker_id == cur_pov_id
                        )
                        if not was_first_person_pov and role == 'character' and char_id is not None:
                            new_role = 'character'
                            new_char = char_id
                            new_speaker = speaker_id or character_registry.public_id(self, char_id) or 'SYS_NARRATOR'
                        else:
                            new_role, new_char, new_speaker = 'narrator', None, 'SYS_NARRATOR'
                new_pov_manual = 0 if scope == 'chapter' else 1
                values_changed = (new_role, new_char, effective_type, new_speaker, new_pov_type, new_pov_id) != (
                    role, char_id, seg_type, speaker_id, cur_pov_type, cur_pov_id
                )
                manual_changed = bool(cur_pov_manual) != bool(new_pov_manual)
                if values_changed or manual_changed:
                    self.db.execute(
                        '''UPDATE spans SET role=?,character=?,segment_type=?,speaker_id=?,
                           pov_type=?,pov_character_id=?,pov_manual=? WHERE id=?''',
                        (new_role, new_char, effective_type, new_speaker, new_pov_type, new_pov_id,
                         new_pov_manual, span_id),
                    )
                    if values_changed:
                        audio_changed = True
                        updated += 1
                    elif scope != 'chapter' and not cur_pov_manual:
                        updated += 1
                self.db.execute(
                    "DELETE FROM script_warnings WHERE chapter=? AND start=? AND end=? "
                    "AND code IN ('unresolved_pov','invalid_pov_id')",
                    (chapter, s_start, s_end),
                )
            if scope == 'chapter':
                self.db.execute(
                    '''INSERT INTO chapter_povs(chapter,pov_type,pov_character_id) VALUES (?,?,?)
                       ON CONFLICT(chapter) DO UPDATE SET
                       pov_type=excluded.pov_type, pov_character_id=excluded.pov_character_id''',
                    (chapter, pov_type, identity),
                )
                prescan_row = self.db.execute(
                    "SELECT result FROM volume_prescans WHERE volume_id=? AND run_number=? AND state='done'",
                    (volume_id, run_number),
                ).fetchone()
                if prescan_row and prescan_row[0]:
                    try:
                        saved = json.loads(prescan_row[0])
                    except (TypeError, ValueError):
                        saved = None
                    if is_dict(saved) and is_list(saved.get('chapter_povs')):
                        changed_prescan = False
                        for item in saved['chapter_povs']:
                            if is_dict(item) and item.get('chapter') == chapter:
                                item['pov_type'] = pov_type
                                item['pov_character_id'] = identity
                                changed_prescan = True
                        if changed_prescan:
                            self.db.execute(
                                'UPDATE volume_prescans SET result=? WHERE volume_id=? AND run_number=?',
                                (json.dumps(saved, ensure_ascii=False), volume_id, run_number),
                            )
            if audio_changed:
                self.invalidate_audio(chapter)
        return updated

    def merge_characters(self, source: int, target: int, *, rule_conflict: str = 'raise') -> None:
        from .address_rules import merge_character_rules

        source_public = character_registry.public_id(self, source)
        target_public = character_registry.public_id(self, target)
        names = dict(self.db.execute('SELECT id,name FROM characters WHERE id IN (?,?)', (source, target)))
        if len(names) != 2 or source_public is None or target_public is None:
            raise ValueError('Chọn hai nhân vật khác nhau để gộp.')
        source_role, target_role = f'character:{source}', f'character:{target}'
        with self.script_transaction():
            voices = self.db.execute('''SELECT s.engine,s.version,s.model,s.voice,s.locked,t.model,t.voice,t.locked
                FROM voices s LEFT JOIN voices t ON t.role=? AND t.version=s.version AND t.engine=s.engine
                WHERE s.role=? ORDER BY s.engine,s.version''', (target_role, source_role)).fetchall()
            for engine, version, model, voice, locked, other_model, other_voice, other_locked in voices:
                if locked and other_locked and (model, voice) != (other_model, other_voice):
                    raise ValueError(f'Hai nhân vật đã khóa giọng khác nhau cho bản {version} ({engine}). '
                                     'Chọn cùng giọng hoặc bỏ khóa một giọng trước khi gộp.')
            merge_character_rules(self, source, target, rule_conflict=rule_conflict)

            self.db.execute('''UPDATE translations SET stale=1 WHERE span IN
                (SELECT id FROM spans WHERE character IN (?,?) OR speaker_id IN (?,?) OR pov_character_id IN (?,?))''',
                            (source, target, source_public, target_public, source_public, target_public))
            self.db.execute('''UPDATE audio SET current=0 WHERE chapter IN
                (SELECT chapter FROM spans WHERE character IN (?,?) OR speaker_id IN (?,?) OR pov_character_id IN (?,?))''',
                            (source, target, source_public, target_public, source_public, target_public))
            self.db.execute('''UPDATE spans SET character=CASE WHEN character=? THEN ? ELSE character END,
                speaker_id=CASE WHEN speaker_id=? THEN ? ELSE speaker_id END,
                pov_character_id=CASE WHEN pov_character_id=? THEN ? ELSE pov_character_id END
                WHERE character=? OR speaker_id=? OR pov_character_id=?''',
                            (source, target, source_public, target_public, source_public, target_public,
                             source, source_public, source_public))
            for chapter, version, unit, result in self.db.execute(
                    'SELECT chapter,version,unit,result FROM script_chunks').fetchall():
                remapped = character_registry.remap_script_ids(result, {source_public: target_public})
                if remapped != result:
                    self.db.execute('UPDATE script_chunks SET result=? WHERE chapter=? AND version=? AND unit=?',
                                    (remapped, chapter, version, unit))
            self.db.execute('UPDATE chapter_povs SET pov_character_id=? WHERE pov_character_id=?',
                            (target_public, source_public))
            for volume, run, result in self.db.execute(
                    'SELECT volume_id,run_number,result FROM volume_prescans').fetchall():
                remapped = volume_prescan.remap_result(result, {source_public: target_public})
                if remapped != result:
                    self.db.execute('UPDATE volume_prescans SET result=? WHERE volume_id=? AND run_number=?',
                                    (remapped, volume, run))
            self.db.execute('''INSERT OR IGNORE INTO aliases(name,folded,character)
                SELECT name,folded,? FROM aliases WHERE character=?''', (target, source))
            if _name_key(names[target]) in _name_ends(_name_key(names[source])):
                self.db.execute('UPDATE characters SET name=? WHERE id=?', (names[source], target))
            self.db.execute('''UPDATE characters SET
                gender=CASE WHEN gender='unknown' THEN (SELECT gender FROM characters WHERE id=?) ELSE gender END,
                traits=CASE WHEN traits='' THEN (SELECT traits FROM characters WHERE id=?) ELSE traits END WHERE id=?''',
                            (source, source, target))
            self.db.execute('''INSERT OR IGNORE INTO aliases(name,folded,character) VALUES (?,?,?)''',
                            (names[source], names[source].casefold(), target))
            for old_source, old_target in self.db.execute('SELECT source,target FROM suggestions WHERE source=? OR target=?',
                                                         (source, source)).fetchall():
                moved_source = target if old_source == source else old_source
                moved_target = target if old_target == source else old_target
                if moved_source != moved_target:
                    self.db.execute('INSERT OR IGNORE INTO suggestions(source,target) VALUES (?,?)',
                                    (moved_source, moved_target))
            for first, second in self.db.execute('SELECT first,second FROM suggestion_rejections WHERE first=? OR second=?',
                                                 (source, source)).fetchall():
                pair = sorted(target if item == source else item for item in (first, second))
                if pair[0] != pair[1]:
                    self.db.execute('INSERT OR IGNORE INTO suggestion_rejections(first,second) VALUES (?,?)', pair)
            self.db.executemany('INSERT OR REPLACE INTO voices(engine,version,role,model,voice,locked) '
                                'VALUES (?,?,?,?,?,?)',
                                ((engine, version, target_role, model, voice, locked)
                                 for engine, version, model, voice, locked, other_model, _, _ in voices
                                 if other_model is None or locked))
            self.db.execute('DELETE FROM voices WHERE role=?', (source_role,))
            self.db.execute('DELETE FROM aliases WHERE character=?', (source,))
            self.db.execute('DELETE FROM suggestions WHERE source=? OR target=?', (source, source))
            self.db.execute('DELETE FROM suggestion_rejections WHERE first=? OR second=?', (source, source))
            self.db.execute('DELETE FROM characters WHERE id=?', (source,))

    def set_translation(self, span: int, language: str, text: str) -> None:
        language = language_code(language)
        if not text.strip():
            raise ValueError('Bản dịch của đoạn không được để trống.')
        with self.script_transaction():
            previous = self.db.execute('SELECT coalesce(edited,generated) FROM translations '
                                       'WHERE span=? AND language=?', (span, language)).fetchone()
            self.db.execute('''INSERT INTO translations(span,language,edited) VALUES (?,?,?)
                ON CONFLICT(span,language) DO UPDATE SET edited=excluded.edited,stale=0''',
                            (span, language, text))
            chapter = self.db.execute('SELECT chapter FROM spans WHERE id=?', (span,)).fetchone()[0]
            if previous != (text,):
                self.replace_reading_pauses(chapter, language, span, {})
            self.invalidate_audio(chapter, language)

    def confirm_translation(self, span: int, language: str) -> None:
        with self.script_transaction():
            self.db.execute('''UPDATE translations SET edited=coalesce(edited,generated),stale=0
                WHERE span=? AND language=?''', (span, language_code(language)))

    def keep_edited_translation(self, span: int, language: str) -> bool:
        """Keep a manually edited translation for one target edition and clear its stale flag."""
        if type(span) is not int or span <= 0:
            raise ValueError('Mã đoạn không hợp lệ.')
        language = language_code(language)
        with self.script_transaction():
            row = self.db.execute(
                '''SELECT t.edited, t.stale, s.chapter
                   FROM translations t JOIN spans s ON s.id=t.span
                   WHERE t.span=? AND t.language=?''',
                (span, language),
            ).fetchone()
            if row is None or not isinstance(row[0], str) or not row[0].strip():
                raise ValueError('Đoạn này chưa có bản sửa tay để giữ lại.')
            stale, chapter = bool(row[1]), int(row[2])
            if not stale:
                return False
            self.db.execute(
                'UPDATE translations SET stale=0 WHERE span=? AND language=?',
                (span, language),
            )
            self.invalidate_audio(chapter, language)
            self.invalidate_audio_exports(chapter, language)
            return True

    def accept_generated_translation(self, span: int, language: str) -> bool:
        """Discard a manual edit and accept the generated translation for one target edition."""
        if type(span) is not int or span <= 0:
            raise ValueError('Mã đoạn không hợp lệ.')
        language = language_code(language)
        with self.script_transaction():
            row = self.db.execute(
                '''SELECT t.generated, t.edited, t.stale, s.chapter
                   FROM translations t JOIN spans s ON s.id=t.span
                   WHERE t.span=? AND t.language=?''',
                (span, language),
            ).fetchone()
            if row is None or not isinstance(row[0], str) or not row[0].strip():
                raise ValueError('Đoạn này chưa có bản dịch máy để nhận lại.')
            generated = str(row[0])
            edited = row[1]
            stale = bool(row[2])
            chapter = int(row[3])
            if edited is None and not stale:
                return False
            previous = str(edited) if edited is not None else generated
            self.db.execute(
                'UPDATE translations SET edited=NULL, stale=0 WHERE span=? AND language=?',
                (span, language),
            )
            if previous != generated:
                self.replace_reading_pauses(chapter, language, span, {})
            self.invalidate_audio(chapter, language)
            self.invalidate_audio_exports(chapter, language)
            return True

    def save_generated(self, chapter: int, language: str, translations: dict[int, str]) -> None:
        self.db.executemany('''INSERT INTO translations(span,language,generated) VALUES (?,?,?)
            ON CONFLICT(span,language) DO UPDATE SET generated=excluded.generated,
            stale=CASE WHEN edited IS NULL THEN 0 ELSE stale END''',
                           ((i, language, value) for i, value in translations.items()))
        if has_translation_origins(self.db):
            self.db.executemany(
                '''INSERT INTO translation_origins(span,language,origin) VALUES (?,?,'generated')
                   ON CONFLICT(span,language) DO UPDATE SET origin='generated' ''',
                ((i, language) for i in translations),
            )
        self.invalidate_audio(chapter, language)

    def materialize_original_translations(self, chapter: int, language: str) -> int:
        """Idempotently materialize exact original span text under *language* tagged as source_copy.

        Never overwrites preexisting manual edits or paid (non-source-copy) translations, and does
        not invalidate audio when no spans actually change.
        """
        lang = language_code(language)
        row = self.db.execute('SELECT text FROM chapters WHERE id=?', (chapter,)).fetchone()
        if row is None:
            raise ValueError('Chương không tồn tại.')
        chapter_text = str(row[0])
        has_origins = has_translation_origins(self.db)
        if has_origins:
            span_rows = self.db.execute(
                '''SELECT s.id, s.start, s.end, t.generated, t.edited, t.stale, o.origin
                   FROM spans s
                   LEFT JOIN translations t ON t.span = s.id AND t.language = ?
                   LEFT JOIN translation_origins o ON o.span = s.id AND o.language = ?
                   WHERE s.chapter = ?
                   ORDER BY s.start''',
                (lang, lang, chapter),
            ).fetchall()
        else:
            span_rows = self.db.execute(
                '''SELECT s.id, s.start, s.end, t.generated, t.edited, t.stale, NULL
                   FROM spans s
                   LEFT JOIN translations t ON t.span = s.id AND t.language = ?
                   WHERE s.chapter = ?
                   ORDER BY s.start''',
                (lang, chapter),
            ).fetchall()
        updates: dict[int, str] = {}
        for span_id, start, end, generated, edited, stale, origin in span_rows:
            span_text = chapter_text[int(start):int(end)]
            if not span_text.strip():
                continue
            if edited is not None:
                continue
            is_sc = origin == 'source_copy'
            if generated is not None and not is_sc:
                continue
            if is_sc and generated == span_text and not bool(stale):
                continue
            updates[int(span_id)] = span_text
        if updates:
            with self.script_transaction():
                self.db.executemany(
                    '''INSERT INTO translations(span,language,generated) VALUES (?,?,?)
                       ON CONFLICT(span,language) DO UPDATE SET generated=excluded.generated,
                       stale=CASE WHEN edited IS NULL THEN 0 ELSE stale END''',
                    ((i, lang, value) for i, value in updates.items()),
                )
                if has_origins:
                    self.db.executemany(
                        '''INSERT INTO translation_origins(span,language,origin) VALUES (?,?,'source_copy')
                           ON CONFLICT(span,language) DO UPDATE SET origin='source_copy' ''',
                        ((i, lang) for i in updates),
                    )
                self.invalidate_audio(chapter, lang)
        return len(updates)

    def apply_volume_source_language_transition(
        self,
        volume_id: int,
        old_source: str,
        new_source: str,
    ) -> dict[str, list[str]]:
        """Handle real per-volume source-language transitions atomically with 0 provider calls.

        Only touches *volume_id* and editions whose original/translation mode actually changed:
        - Edition leaving original mode: archives live merged exports as 'previous', invalidates
          chapter audio, removes unedited local source-copy rows so they cannot masquerade as
          paid translations, retains any paid/manual rows marked stale=1 for review, and resets
          translate/audio chapter_runs to pending.
        - Edition entering original mode: archives live merged exports as 'previous', invalidates
          chapter audio, retains all preexisting paid/manual rows (marking them stale=1 for review
          without overwriting or deleting them), and resets audio chapter_runs to pending.
        - Unaffected editions, other volumes, and preexisting work/script_chunks receipts remain
          intact and ready.
        """
        from .editions import CANONICAL_EDITION_LANGUAGES, is_original_language

        old_norm = (old_source or '').strip().lower()
        new_norm = (new_source or '').strip().lower()
        if old_norm == new_norm:
            return {'left_original': [], 'entered_original': []}

        src = active_chapters_source(self.db)
        has_volume_col = not (
            src == 'chapters'
            and is_legacy_schema(self.db, 6)
            and 'volume_id' not in table_columns(self.db, 'chapters')
        )
        if has_volume_col:
            chapters = [
                (int(cid), str(text))
                for cid, text in self.db.execute(
                    f'SELECT id, text FROM {src} WHERE volume_id=? ORDER BY id',
                    (volume_id,),
                ).fetchall()
            ]
        elif volume_id == 1:
            chapters = [
                (int(cid), str(text))
                for cid, text in self.db.execute(f'SELECT id, text FROM {src} ORDER BY id').fetchall()
            ]
        else:
            chapters = []
        if not chapters:
            return {'left_original': [], 'entered_original': []}

        chapter_ids = [cid for cid, _ in chapters]
        placeholders = ','.join('?' * len(chapter_ids))
        candidates: set[str] = set(CANONICAL_EDITION_LANGUAGES)
        for (lang_val,) in self.db.execute(
            f'''SELECT DISTINCT t.language FROM translations t
                JOIN spans s ON s.id = t.span
                WHERE s.chapter IN ({placeholders})''',
            chapter_ids,
        ).fetchall():
            cleaned = str(lang_val or '').strip().lower()
            if cleaned and cleaned != 'original':
                candidates.add(cleaned)
        for table_name in ('audio', 'chapter_runs'):
            for (ver_val,) in self.db.execute(
                f'SELECT DISTINCT version FROM {table_name} WHERE chapter IN ({placeholders})',
                chapter_ids,
            ).fetchall():
                cleaned = str(ver_val or '').strip().lower()
                if cleaned and cleaned != 'original':
                    candidates.add(cleaned)

        has_origins = has_translation_origins(self.db)
        has_chunks = table_exists(self.db, 'script_chunks')
        left_original: list[str] = []
        entered_original: list[str] = []

        with self.script_transaction():
            for lang in sorted(candidates):
                was_original = is_original_language(old_norm, lang)
                is_now_original = is_original_language(new_norm, lang)
                if was_original == is_now_original:
                    continue
                if was_original and not is_now_original:
                    left_original.append(lang)
                    for ch_id, ch_text in chapters:
                        self.invalidate_audio_exports(ch_id, lang, reason='source_language_changed')
                        self.invalidate_audio(ch_id, lang)
                        self.db.execute(
                            "UPDATE chapter_runs SET state='pending' "
                            "WHERE chapter=? AND kind='audio' AND version=? AND state='done'",
                            (ch_id, lang),
                        )
                        has_paid_receipt = bool(
                            self.db.execute(
                                """SELECT 1 FROM work
                                   WHERE chapter=? AND kind IN ('script_translation','translate')
                                     AND version=? AND state='done' LIMIT 1""",
                                (ch_id, lang),
                            ).fetchone()
                            or (
                                has_chunks
                                and self.db.execute(
                                    """SELECT 1 FROM script_chunks
                                       WHERE chapter=? AND version=? AND unit>=0 AND state='done' LIMIT 1""",
                                    (ch_id, lang),
                                ).fetchone()
                            )
                        )
                        if has_origins:
                            rows = self.db.execute(
                                '''SELECT s.id, s.start, s.end, t.generated, t.edited, o.origin
                                   FROM spans s
                                   JOIN translations t ON t.span = s.id AND t.language = ?
                                   LEFT JOIN translation_origins o ON o.span = s.id AND o.language = ?
                                   WHERE s.chapter = ?
                                   ORDER BY s.start''',
                                (lang, lang, ch_id),
                            ).fetchall()
                        else:
                            rows = self.db.execute(
                                '''SELECT s.id, s.start, s.end, t.generated, t.edited, NULL
                                   FROM spans s
                                   JOIN translations t ON t.span = s.id AND t.language = ?
                                   WHERE s.chapter = ?
                                   ORDER BY s.start''',
                                (lang, ch_id),
                            ).fetchall()
                        for span_id, start, end, generated, edited, origin in rows:
                            span_text = ch_text[int(start):int(end)]
                            generated_is_source_copy = (origin == 'source_copy') or (
                                origin != 'generated'
                                and generated == span_text
                                and not has_paid_receipt
                            )
                            if generated_is_source_copy and edited is None:
                                self.db.execute(
                                    'DELETE FROM translations WHERE span=? AND language=?',
                                    (span_id, lang),
                                )
                                if has_origins:
                                    self.db.execute(
                                        'DELETE FROM translation_origins WHERE span=? AND language=?',
                                        (span_id, lang),
                                    )
                            elif generated_is_source_copy and edited is not None:
                                self.db.execute(
                                    'UPDATE translations SET generated=NULL, stale=1 '
                                    'WHERE span=? AND language=?',
                                    (span_id, lang),
                                )
                                if has_origins:
                                    self.db.execute(
                                        'DELETE FROM translation_origins WHERE span=? AND language=?',
                                        (span_id, lang),
                                    )
                            else:
                                self.db.execute(
                                    'UPDATE translations SET stale=1 WHERE span=? AND language=?',
                                    (span_id, lang),
                                )
                        self.db.execute(
                            "UPDATE chapter_runs SET state='pending' "
                            "WHERE chapter=? AND kind='translate' AND version=? AND state='done'",
                            (ch_id, lang),
                        )
                elif not was_original and is_now_original:
                    entered_original.append(lang)
                    for ch_id, _ch_text in chapters:
                        self.invalidate_audio_exports(ch_id, lang, reason='source_language_changed')
                        self.invalidate_audio(ch_id, lang)
                        self.db.execute(
                            "UPDATE chapter_runs SET state='pending' "
                            "WHERE chapter=? AND kind='audio' AND version=? AND state='done'",
                            (ch_id, lang),
                        )
                        if has_origins:
                            self.db.execute(
                                '''UPDATE translations SET stale=1
                                   WHERE language=? AND span IN (SELECT id FROM spans WHERE chapter=?)
                                     AND (
                                         edited IS NOT NULL
                                         OR NOT EXISTS (
                                             SELECT 1 FROM translation_origins o
                                             WHERE o.span=translations.span
                                               AND o.language=translations.language
                                               AND o.origin='source_copy'
                                         )
                                     )''',
                                (lang, ch_id),
                            )
                        else:
                            self.db.execute(
                                '''UPDATE translations SET stale=1
                                   WHERE language=? AND span IN (SELECT id FROM spans WHERE chapter=?)''',
                                (lang, ch_id),
                            )
        return {'left_original': left_original, 'entered_original': entered_original}

    def source_analysis_uncertain(self, chapter: int) -> list[tuple[int, str, str, int]]:
        """Return all uncertain Phase-1 source-analysis receipts for *chapter* across every edition."""
        keys: list[tuple[int, str, str, int]] = [
            (int(ch), str(k), str(v), int(u))
            for ch, k, v, u in self.db.execute(
                '''SELECT chapter,kind,version,unit FROM work WHERE chapter=?
                   AND state='uncertain'
                   AND kind IN ('script','reconcile','analyze','scene','speaker_repair')''',
                (chapter,),
            ).fetchall()
        ]
        seen = set(keys)
        if table_exists(self.db, 'script_chunks'):
            for row_ver, row_unit in self.db.execute(
                '''SELECT version,unit FROM script_chunks WHERE chapter=?
                   AND state='uncertain' AND unit<0''',
                (chapter,),
            ).fetchall():
                u_int = int(row_unit)
                key = (
                    (chapter, 'reconcile', str(row_ver), 0)
                    if u_int == -1
                    else (chapter, 'script', str(row_ver), -2 - u_int)
                )
                if key not in seen:
                    seen.add(key)
                    keys.append(key)
        return keys

    def saved_chunk_metadata(self, chapter: int, version: str, unit: int) -> str | None:
        """Return saved completed Phase-1 metadata JSON for *unit*, preferring *version* then any edition."""
        if not table_exists(self.db, 'script_chunks'):
            return None
        row = self.db.execute(
            '''SELECT result FROM script_chunks
               WHERE chapter=? AND unit=? AND state='done'
               ORDER BY CASE WHEN version=? THEN 0 ELSE 1 END, version
               LIMIT 1''',
            (chapter, unit, version),
        ).fetchone()
        return str(row[0]) if row and row[0] else None

    def clear_superseded_source_analysis(self, chapter: int, active_version: str) -> None:
        """Settle superseded Phase-1 receipts after a valid analysis commit without touching any edition's translations."""
        self.db.execute(
            '''UPDATE work SET state='done'
               WHERE chapter=? AND state<>'done'
                 AND kind IN ('analyze','scene','script','reconcile')''',
            (chapter,),
        )
        if table_exists(self.db, 'script_chunks'):
            self.db.execute(
                '''DELETE FROM script_chunks
                   WHERE chapter=? AND version<>? AND unit<0 AND state<>'done' ''',
                (chapter, active_version),
            )

    def glossary(self, language: str) -> dict[str, str]:
        return dict(self.db.execute('SELECT original,translated FROM glossary WHERE language=? ORDER BY original',
                                    (language,)))

    def replace_glossary(self, language: str, entries: dict[str, str]) -> None:
        language = language_code(language)
        if any(not source.strip() or not target.strip() for source, target in entries.items()):
            raise ValueError('Thuật ngữ và bản dịch đều cần nội dung.')
        with self.script_transaction():
            old = self.glossary(language)
            changed = {term.casefold() for term in old.keys() | entries.keys() if old.get(term) != entries.get(term)}
            if not changed:
                return
            self.db.execute('DELETE FROM glossary WHERE language=?', (language,))
            self.db.executemany(
                'INSERT INTO glossary VALUES (?,?,?)',
                ((language, source, target) for source, target in entries.items()),
            )
            # Glossary is shared across every volume run in this database: invalidate affected
            # generated (non-edited) translations and their audio across active and inactive runs
            # without altering manually edited texts.
            dirty_chapters: set[int] = set()
            for chapter_id, chapter_text in self.db.execute(
                'SELECT id, text FROM chapters ORDER BY id'
            ).fetchall():
                rows = self.db.execute(
                    '''SELECT s.id, s.start, s.end, t.edited
                       FROM spans s
                       JOIN translations t ON t.span = s.id AND t.language = ?
                       WHERE s.chapter = ?
                       ORDER BY s.start''',
                    (language, chapter_id),
                ).fetchall()
                for span_id, start, end, edited in rows:
                    if edited is not None:
                        continue
                    span_text = chapter_text[start:end].casefold()
                    if any(term in span_text for term in changed):
                        updated = self.db.execute(
                            'UPDATE translations SET stale=1 WHERE language=? AND span=? AND edited IS NULL',
                            (language, span_id),
                        ).rowcount
                        if updated:
                            dirty_chapters.add(int(chapter_id))
            for chapter_id in sorted(dirty_chapters):
                self.invalidate_audio(chapter_id, language)
                self.invalidate_audio_exports(chapter_id, language)
                self.db.execute(
                    "UPDATE chapter_runs SET state='pending' "
                    "WHERE chapter=? AND kind='translate' AND version=? AND state='done'",
                    (chapter_id, language),
                )

    def voice_assignments(self, version: str, engine: str) -> dict[str, tuple[str, str, bool]]:
        if is_legacy_schema(self.db, 8) and 'engine' not in table_columns(self.db, 'voices'):
            return {
                role: (model, voice, bool(locked))
                for role, model, voice, locked in self.db.execute(
                    "SELECT role,model,voice,locked FROM voices WHERE version=? "
                    "AND (CASE WHEN instr(model,':') > 0 THEN substr(model,1,instr(model,':')-1) ELSE model END)=?",
                    (version, engine),
                )
            }
        return {role: (model, voice, bool(locked)) for role, model, voice, locked in self.db.execute(
            'SELECT role,model,voice,locked FROM voices WHERE version=? AND engine=?', (version, engine))}

    def set_voice(self, version: str, role: str, model: str, voice: str, locked: bool) -> None:
        if version != 'original':
            version = language_code(version)
        character = None
        span_role = role
        identity = None
        if role.startswith('character:'):
            suffix = role.split(':', 1)[1]
            if not suffix.isdigit():
                raise ValueError('Vai đọc không hợp lệ.')
            character = int(suffix)
            identity = character_registry.public_id(self, character)
            span_role = 'character'
            if identity is None:
                raise ValueError('Nhân vật không còn tồn tại.')
        elif role not in {'narrator', 'unknown', 'crowd', 'extra_male', 'extra_female'}:
            raise ValueError('Vai đọc không hợp lệ.')
        engine = model.partition(':')[0]
        old = self.voice_assignments(version, engine).get(role)
        with self.script_transaction():
            self.db.execute('INSERT OR REPLACE INTO voices(engine,version,role,model,voice,locked) '
                            'VALUES (?,?,?,?,?,?)', (engine, version, role, model, voice, locked))
            if old is None or old[:2] != (model, voice):
                if identity is not None:
                    self.db.execute('''UPDATE audio SET current=0 WHERE version=? AND chapter IN
                        (SELECT chapter FROM spans WHERE character=? OR speaker_id=? OR pov_character_id=?)''',
                                    (version, character, identity, identity))
                else:
                    system = next((key for key, value in character_registry.SYSTEM_TO_ROLE.items() if value == role), '')
                    self.db.execute('''UPDATE audio SET current=0 WHERE version=? AND chapter IN
                        (SELECT chapter FROM spans WHERE ((role=? AND character IS NULL) OR speaker_id=?)
                         AND NOT (segment_type IN ('narration','inner_thought') AND pov_type='first_person'
                                  AND EXISTS (SELECT 1 FROM characters c WHERE c.public_id=spans.pov_character_id)))''',
                                    (version, span_role, system))
                    if role in {'unknown', 'extra_male'}:
                        self.db.execute('''UPDATE audio SET current=0 WHERE version=? AND chapter IN
                            (SELECT chapter FROM spans WHERE role IN ('unknown','review') AND character IS NULL)''', (version,))

    def status(self, chapter: int, kind: str, version: str) -> str:
        if kind in {'script', 'script_translation', 'reconcile', 'prescan'}:
            states = {row[0] for row in self.db.execute(
                'SELECT state FROM work WHERE chapter=? AND kind=? AND version=?', (chapter, kind, version))}
            for state in ('uncertain', 'failed', 'pending', 'running'):
                if state in states:
                    return state
            return 'done' if states == {'done'} else 'pending'
        if kind in {'analyze', 'scene'}:
            states = {row[0] for row in self.db.execute('''SELECT state FROM work WHERE chapter=?
                AND kind IN ('script','reconcile')''', (chapter,))}
            if 'uncertain' in states:
                return 'uncertain'
            if table_exists(self.db, 'script_chunks') and self.db.execute(
                "SELECT 1 FROM script_chunks WHERE chapter=? AND unit<0 AND state='uncertain' LIMIT 1",
                (chapter,),
            ).fetchone():
                return 'uncertain'
            if states - {'done'}:
                return 'failed' if 'failed' in states else 'pending'
        is_original_translate = False
        if kind == 'translate':
            if version and version != 'original':
                from .editions import is_original_language, source_language_for_volume

                has_vol = not (
                    is_legacy_schema(self.db, 6) and 'volume_id' not in table_columns(self.db, 'chapters')
                )
                if has_vol:
                    vol_row = self.db.execute('SELECT volume_id FROM chapters WHERE id=?', (chapter,)).fetchone()
                    vol_id = int(vol_row[0]) if vol_row is not None else 1
                else:
                    vol_id = 1
                is_original_translate = is_original_language(
                    source_language_for_volume(self, vol_id), version
                )
            if not is_original_translate:
                states = {row[0] for row in self.db.execute('''SELECT state FROM work WHERE chapter=?
                    AND kind IN ('script_translation','translate') AND (version=? OR version='')''', (chapter, version))}
                if 'uncertain' in states:
                    return 'uncertain'
                if table_exists(self.db, 'script_chunks') and self.db.execute(
                    '''SELECT 1 FROM script_chunks sc
                       WHERE sc.chapter=? AND sc.version=? AND sc.unit>=0 AND sc.state='uncertain'
                         AND NOT EXISTS (
                             SELECT 1 FROM work w
                             WHERE w.chapter=sc.chapter AND w.kind='script'
                               AND w.version=sc.version AND w.unit=sc.unit AND w.state='uncertain'
                         ) LIMIT 1''',
                    (chapter, version),
                ).fetchone():
                    return 'uncertain'
                if states - {'done'}:
                    return 'failed' if 'failed' in states else 'pending'
        if not is_original_translate and self.db.execute('''SELECT 1 FROM work WHERE chapter=? AND kind=? AND version=?
            AND state='uncertain' ''', (chapter, kind, version)).fetchone():
            return 'uncertain'
        row = self.db.execute('SELECT state FROM chapter_runs WHERE chapter=? AND kind=? AND version=?',
                              (chapter, kind, version)).fetchone()
        state = row[0] if row else 'pending'
        if state == 'done' and kind == 'audio' and not self.audio_current(chapter, version):
            return 'pending'
        if state == 'done' and kind == 'translate' and not is_original_translate and any(
            s.text.strip() and (s.translation is None or not s.translation.strip() or s.stale or s.source_copy)
            for s in self.spans(chapter, version)
        ):
            return 'pending'
        if state == 'done' and kind == 'scene' and self.scene_targets(chapter):
            return 'pending'
        return state

    def approved(self, kind: str, version: str) -> bool:
        return self.setting(f'approved:{kind}:{version}') == '1'

    def allow_endpoint(self, base: str) -> None:
        with self.script_transaction():
            self.db.execute('INSERT OR IGNORE INTO consent VALUES (?)', (base,))

    def has_consent(self, base: str) -> bool:
        return self.db.execute('SELECT 1 FROM consent WHERE base=?', (base,)).fetchone() is not None

    def audio_path(self, chapter: int, version: str) -> Path:
        safe = version if version == 'original' else language_code(version)
        return _portable_path(self.output_root, 'audio') / safe / f'{chapter:04d}.mp3'

    def _audio_dir(self, version: str) -> Path:
        safe = version if version == 'original' else language_code(version)
        return _portable_path(self.output_root, 'audio') / safe

    @staticmethod
    def _fingerprint_matches(
        stored_fp: str,
        expected_fingerprint: Any,
        *,
        strict: bool = False,
    ) -> bool:
        if expected_fingerprint is _UNSET_FINGERPRINT:
            return True
        if strict or is_recipe_fingerprint(stored_fp):
            return expected_fingerprint is not None and stored_fp == expected_fingerprint
        return True

    def _own_audio_state(
        self,
        chapter: int,
        version: str,
        *,
        require_current: bool = True,
        expected_fingerprint: Any = _UNSET_FINGERPRINT,
        strict_fingerprint: bool = False,
        allow_empty_unindexed: bool = False,
    ) -> tuple[str, Path | None]:
        row = self.db.execute(
            'SELECT fingerprint, current FROM audio WHERE chapter=? AND version=?',
            (chapter, version),
        ).fetchone()
        if row is None:
            return ('invalid', None)
        stored_fp = str(row[0] or '')
        is_current = bool(row[1])
        if require_current and not is_current:
            return ('invalid', None)
        if not stored_fp:
            return ('invalid', None)
        if not self._fingerprint_matches(stored_fp, expected_fingerprint, strict=strict_fingerprint):
            return ('invalid', None)

        own = self.audio_path(chapter, version)
        try:
            exists = own.exists()
        except OSError:
            return ('damaged', None)
        idx_row = self.get_chapter_audio_index(chapter, version)
        receipt_raw = self.setting(f'chapter_audio_receipt:{version}:{chapter}')
        parsed_receipt = parse_chapter_receipt(receipt_raw) if receipt_raw else None
        if not exists:
            if idx_row is not None and idx_row['audio_fingerprint'] != stored_fp:
                return ('damaged', None)
            if receipt_raw and (
                parsed_receipt is None
                or parsed_receipt.stale
                or parsed_receipt.fingerprint != stored_fp
            ):
                return ('damaged', None)
            return ('missing', None)
        if receipt_raw and (
            parsed_receipt is None
            or parsed_receipt.stale
            or parsed_receipt.fingerprint != stored_fp
        ):
            return ('damaged', None)
        try:
            with open_regular_audio(own) as handle:
                st = os.fstat(handle.fileno())
                if idx_row is not None:
                    if (
                        st.st_size <= 0
                        or idx_row['audio_fingerprint'] != stored_fp
                        or idx_row['file_size'] != st.st_size
                        or idx_row['file_mtime_ns'] != st.st_mtime_ns
                    ):
                        return ('damaged', None)
                elif st.st_size <= 0 and not allow_empty_unindexed:
                    return ('damaged', None)
                if parsed_receipt is not None:
                    if (
                        (parsed_receipt.file_size, parsed_receipt.file_mtime_ns) != (st.st_size, st.st_mtime_ns)
                        or not matches_audio_digest(handle, parsed_receipt.sha256)
                    ):
                        return ('damaged', None)
        except OSError:
            return ('damaged', None)
        return ('valid', own)

    def chapter_audio_file_matches(
        self,
        chapter: int,
        version: str,
        *,
        expected_fingerprint: Any = _UNSET_FINGERPRINT,
        require_current: bool = True,
        strict_fingerprint: bool = False,
    ) -> bool:
        """Return True only when the chapter's own MP3 file is non-empty and matches DB/index/recipe."""
        state, _ = self._own_audio_state(
            chapter,
            version,
            require_current=require_current,
            expected_fingerprint=expected_fingerprint,
            strict_fingerprint=strict_fingerprint,
        )
        return state == 'valid'

    def _resolve_scope_export(
        self,
        version: str,
        export_scope: str,
        *,
        current: bool = True,
        chapters: Sequence[int] | None = None,
        expected_fingerprints: Mapping[int, str | None] | None = None,
    ) -> tuple[Path, list[tuple[int, str]]] | None:
        if export_scope == 'all':
            norm_scope = 'all'
            filename = 'toan-bo.mp3'
        elif export_scope.isdigit() and int(export_scope) > 0:
            norm_scope = str(int(export_scope))
            filename = f'tap-{int(norm_scope):04d}.mp3'
        else:
            return None

        receipt = self.setting(f'audio_export:{version}:{norm_scope}')
        if not receipt:
            return None
        try:
            saved = json.loads(receipt)
        except ValueError:
            return None
        if not is_dict(saved):
            return None
        raw_chapters = saved.get('chapters')
        if not is_list(raw_chapters) or not raw_chapters:
            return None
        saved_chapters: list[tuple[int, str]] = []
        for row in raw_chapters:
            if not is_list(row) or len(row) != 2 or type(row[0]) is not int or not isinstance(row[1], str):
                return None
            saved_chapters.append((row[0], row[1]))

        audio_dir = self._audio_dir(version)
        path = audio_dir / filename
        if not path.is_file():
            return None

        if not current:
            return path, saved_chapters

        if saved.get('stale') is True:
            return None
        expected_digest = parse_receipt_digest_from_mapping(saved)
        try:
            with open_regular_audio(path) as handle:
                st = os.fstat(handle.fileno())
                if st.st_size <= 0 or [st.st_size, st.st_mtime_ns] != saved.get('file'):
                    return None
                if expected_digest is not None and not matches_audio_digest(handle, expected_digest):
                    return None
        except OSError:
            return None

        src = active_chapters_source(self.db)
        has_volume_col = not (
            src == 'chapters'
            and is_legacy_schema(self.db, 6)
            and 'volume_id' not in table_columns(self.db, 'chapters')
        )
        if norm_scope == 'all' or not has_volume_col:
            if not has_volume_col and norm_scope != 'all' and int(norm_scope) != 1:
                return None
            order_by = 'volume_id, id' if has_volume_col else 'id'
            selected = [int(row[0]) for row in self.db.execute(
                f"SELECT id FROM {src} WHERE included AND trim(text, char(9,10,13,32))<>'' ORDER BY {order_by}"
            )]
        else:
            selected = [int(row[0]) for row in self.db.execute(
                f"SELECT id FROM {src} WHERE volume_id=? AND included "
                "AND trim(text, char(9,10,13,32))<>'' ORDER BY id",
                (int(norm_scope),),
            )]
        if not selected or selected != [identity for identity, _ in saved_chapters]:
            return None
        if chapters is not None and list(chapters) != selected:
            return None

        audio_rows: dict[int, tuple[str, int]] = {}
        for offset in range(0, len(selected), 900):
            chunk = selected[offset:offset + 900]
            placeholders = ','.join('?' * len(chunk))
            for cid, fp, cur in self.db.execute(
                f'SELECT chapter, fingerprint, current FROM audio WHERE version=? AND chapter IN ({placeholders})',
                (version, *chunk),
            ):
                audio_rows[int(cid)] = (str(fp), int(cur))

        for identity, fingerprint in saved_chapters:
            if not fingerprint or audio_rows.get(identity) != (fingerprint, 1):
                return None
            if (
                expected_fingerprints is not None
                and identity in expected_fingerprints
                and not self._fingerprint_matches(fingerprint, expected_fingerprints[identity])
            ):
                return None

        index_rows: dict[int, tuple[str, int, int]] = {}
        if table_exists(self.db, 'chapter_audio_index'):
            for offset in range(0, len(selected), 900):
                chunk = selected[offset:offset + 900]
                placeholders = ','.join('?' * len(chunk))
                for cid, idx_fp, idx_size, idx_mtime in self.db.execute(
                    f'SELECT chapter, audio_fingerprint, file_size, file_mtime_ns '
                    f'FROM chapter_audio_index WHERE version=? AND chapter IN ({placeholders})',
                    (version, *chunk),
                ):
                    index_rows[int(cid)] = (str(idx_fp), int(idx_size), int(idx_mtime))

        chapter_receipts: dict[int, str] = {}
        receipt_prefix = f'chapter_audio_receipt:{version}:'
        for setting_name, setting_val in self.db.execute(
            'SELECT name, value FROM settings WHERE name LIKE ?',
            (receipt_prefix + '%',),
        ):
            suffix = str(setting_name)[len(receipt_prefix):]
            if suffix.isdigit():
                chapter_receipts[int(suffix)] = str(setting_val)

        for identity, fingerprint in saved_chapters:
            own = audio_dir / f'{identity:04d}.mp3'
            try:
                own_exists = own.exists()
            except OSError:
                return None
            idx_meta = index_rows.get(identity)
            raw_ch_receipt = chapter_receipts.get(identity, '')
            parsed_ch = parse_chapter_receipt(raw_ch_receipt) if raw_ch_receipt else None
            if not own_exists:
                if idx_meta is not None and idx_meta[0] != fingerprint:
                    return None
                if raw_ch_receipt and (
                    parsed_ch is None
                    or parsed_ch.stale
                    or parsed_ch.fingerprint != fingerprint
                ):
                    return None
                continue
            if raw_ch_receipt and (
                parsed_ch is None
                or parsed_ch.stale
                or parsed_ch.fingerprint != fingerprint
            ):
                return None
            try:
                with open_regular_audio(own) as own_handle:
                    own_st = os.fstat(own_handle.fileno())
                    if own_st.st_size <= 0:
                        return None
                    if idx_meta is not None and idx_meta != (fingerprint, own_st.st_size, own_st.st_mtime_ns):
                        return None
                    if parsed_ch is not None:
                        if (
                            (parsed_ch.file_size, parsed_ch.file_mtime_ns) != (own_st.st_size, own_st.st_mtime_ns)
                            or not matches_audio_digest(own_handle, parsed_ch.sha256)
                        ):
                            return None
            except OSError:
                return None

        return path, saved_chapters

    def chapter_audio_digest(self, chapter: int, version: str) -> str | None:
        """Return persisted lowercase hex SHA-256 for chapter MP3, or None for legacy/pre-digest rows.

        Fails closed (returns INVALID_AUDIO_DIGEST) for invalid chapter/version, malformed or stale
        receipts, or recipe fingerprint mismatches with the audio row. Read-only safe on v7/v11/v12.
        """
        if type(chapter) is not int or chapter <= 0:
            return INVALID_AUDIO_DIGEST
        if version != 'original':
            try:
                version = language_code(version)
            except ValueError:
                return INVALID_AUDIO_DIGEST
        raw = self.setting(f'chapter_audio_receipt:{version}:{chapter}')
        if not raw:
            return None
        parsed = parse_chapter_receipt(raw)
        if parsed is None or parsed.stale:
            return INVALID_AUDIO_DIGEST
        row = self.db.execute(
            'SELECT fingerprint FROM audio WHERE chapter=? AND version=?',
            (chapter, version),
        ).fetchone()
        if row is not None and str(row[0] or '') != parsed.fingerprint:
            return INVALID_AUDIO_DIGEST
        return parsed.sha256

    def merged_export_digest(self, version: str, scope: str) -> str | None:
        """Return expected lowercase hex SHA-256 for an audio_export receipt, or None if legacy receipt omits sha256.

        Fails closed (returns INVALID_AUDIO_DIGEST) for invalid scope/version, missing/malformed receipt,
        or an invalid supplied sha256 value so callers never treat malformed digests as legacy absence.
        """
        if scope == 'all':
            norm_scope = 'all'
        elif scope.isdigit() and int(scope) > 0:
            norm_scope = str(int(scope))
        else:
            return INVALID_AUDIO_DIGEST
        if version != 'original':
            try:
                version = language_code(version)
            except ValueError:
                return INVALID_AUDIO_DIGEST
        raw = self.setting(f'audio_export:{version}:{norm_scope}')
        if not raw:
            return INVALID_AUDIO_DIGEST
        return parse_receipt_digest(raw)

    def scope_audio_export_path(
        self,
        version: str,
        scope: str,
        *,
        current: bool = True,
        chapters: Sequence[int] | None = None,
        expected_fingerprints: Mapping[int, str | None] | None = None,
    ) -> Path | None:
        """Validate a merged export receipt once for an entire scope ('all' or volume_id string)."""
        resolved = self._resolve_scope_export(
            version,
            scope,
            current=current,
            chapters=chapters,
            expected_fingerprints=expected_fingerprints,
        )
        return resolved[0] if resolved is not None else None

    def valid_export_chapters(
        self,
        version: str,
        scopes: Sequence[str],
        *,
        expected_fingerprints: Mapping[int, str | None] | None = None,
    ) -> set[int]:
        """Return chapter IDs covered by any currently valid merged export in the given scopes."""
        covered: set[int] = set()
        seen_scopes: set[str] = set()
        for scope in scopes:
            if scope in seen_scopes:
                continue
            seen_scopes.add(scope)
            resolved = self._resolve_scope_export(
                version,
                scope,
                current=True,
                expected_fingerprints=expected_fingerprints,
            )
            if resolved is not None:
                covered.update(cid for cid, _ in resolved[1])
        return covered

    def audio_current(
        self,
        chapter: int,
        version: str,
        *,
        expected_fingerprint: Any = _UNSET_FINGERPRINT,
        expected_fingerprints: Mapping[int, str | None] | None = None,
    ) -> bool:
        eff_fp = expected_fingerprint
        if eff_fp is _UNSET_FINGERPRINT and expected_fingerprints is not None and chapter in expected_fingerprints:
            eff_fp = expected_fingerprints[chapter]
        state, _ = self._own_audio_state(
            chapter,
            version,
            require_current=True,
            expected_fingerprint=eff_fp,
            allow_empty_unindexed=True,
        )
        if state == 'valid':
            return True
        if state in {'invalid', 'damaged'}:
            return False
        return (
            self.audio_export_path(
                chapter,
                version,
                current=True,
                expected_fingerprints=expected_fingerprints,
            )
            is not None
        )

    def audio_export_path(
        self,
        chapter: int,
        version: str,
        *,
        current: bool = False,
        scope: str | None = None,
        expected_fingerprints: Mapping[int, str | None] | None = None,
    ) -> Path | None:
        src = active_chapters_source(self.db)
        has_volume_col = not (
            src == 'chapters'
            and is_legacy_schema(self.db, 6)
            and 'volume_id' not in table_columns(self.db, 'chapters')
        )
        vol_expr = 'volume_id' if has_volume_col else '1'
        volume = self.db.execute(f'SELECT {vol_expr} FROM {src} WHERE id=?', (chapter,)).fetchone()
        if volume is None:
            return None
        if scope is None:
            scopes: tuple[str, ...] = (str(volume[0]), 'all')
        elif scope == 'all':
            scopes = ('all',)
        else:
            if not scope.isdigit() or int(scope) != volume[0]:
                return None
            scopes = (str(int(scope)),)
        for export_scope in scopes:
            resolved = self._resolve_scope_export(
                version,
                export_scope,
                current=current,
                expected_fingerprints=expected_fingerprints,
            )
            if resolved is None:
                continue
            path, saved_chapters = resolved
            if chapter in {identity for identity, _ in saved_chapters}:
                return path
        return None

    def chapters_for_voice_role(self, role: str) -> set[int]:
        """Return active chapter IDs where the given voice role speaks."""
        src = active_chapters_source(self.db)
        legacy_spans = is_legacy_schema(self.db, 9) and 'speaker_id' not in table_columns(self.db, 'spans')
        if role.startswith('character:'):
            suffix = role.split(':', 1)[1]
            if not suffix.isdigit():
                return set()
            character = int(suffix)
            if legacy_spans:
                return {
                    cid for (cid,) in self.db.execute(
                        f'SELECT DISTINCT s.chapter FROM spans s JOIN {src} c ON c.id=s.chapter WHERE s.character=?',
                        (character,),
                    )
                }
            identity = character_registry.public_id(self, character)
            if identity is None:
                return set()
            return {
                cid for (cid,) in self.db.execute(
                    f'''SELECT DISTINCT s.chapter FROM spans s JOIN {src} c ON c.id=s.chapter
                       WHERE s.character=? OR s.speaker_id=? OR s.pov_character_id=?''',
                    (character, identity, identity),
                )
            }
        if role not in {'narrator', 'unknown', 'crowd', 'extra_male', 'extra_female'}:
            return set()
        if legacy_spans:
            chapters = {
                cid for (cid,) in self.db.execute(
                    f'''SELECT DISTINCT s.chapter FROM spans s JOIN {src} c ON c.id=s.chapter
                       WHERE s.role=? AND s.character IS NULL''',
                    (role,),
                )
            }
        else:
            system = next((key for key, value in character_registry.SYSTEM_TO_ROLE.items() if value == role), '')
            chapters = {
                cid for (cid,) in self.db.execute(
                    f'''SELECT DISTINCT s.chapter FROM spans s JOIN {src} c ON c.id=s.chapter
                       WHERE ((s.role=? AND s.character IS NULL) OR s.speaker_id=?)
                         AND NOT (s.segment_type IN ('narration','inner_thought') AND s.pov_type='first_person'
                                  AND EXISTS (SELECT 1 FROM characters ch WHERE ch.public_id=s.pov_character_id))''',
                    (role, system),
                )
            }
        if role in {'unknown', 'extra_male'}:
            chapters.update(
                cid for (cid,) in self.db.execute(
                    f'''SELECT DISTINCT s.chapter FROM spans s JOIN {src} c ON c.id=s.chapter
                       WHERE s.role IN ('unknown','review') AND s.character IS NULL'''
                )
            )
        return chapters

    def audio_current_path(
        self,
        chapter: int,
        version: str,
        *,
        allow_export: bool = True,
        expected_fingerprint: Any = _UNSET_FINGERPRINT,
        expected_fingerprints: Mapping[int, str | None] | None = None,
    ) -> Path | None:
        """Return the playable MP3 path only if it is recorded current, matches index/recipe, and exists non-empty."""
        eff_fp = expected_fingerprint
        if eff_fp is _UNSET_FINGERPRINT and expected_fingerprints is not None and chapter in expected_fingerprints:
            eff_fp = expected_fingerprints[chapter]
        state, own = self._own_audio_state(
            chapter,
            version,
            require_current=True,
            expected_fingerprint=eff_fp,
        )
        if state == 'valid':
            return own
        if state in {'invalid', 'damaged'} or not allow_export:
            return None
        merged = self.audio_export_path(
            chapter,
            version,
            current=True,
            expected_fingerprints=expected_fingerprints,
        )
        if merged is not None and merged.is_file():
            try:
                if merged.stat().st_size > 0:
                    return merged
            except OSError:
                return None
        return None

    def audio_playback_path(self, chapter: int, version: str) -> Path:
        own = self.audio_path(chapter, version)
        return own if own.is_file() else self.audio_export_path(chapter, version) or own

    # ------------------------------------------------------------------
    # SQLite v12 audio timing/waveform index & studio_job helpers
    # ------------------------------------------------------------------

    def get_chapter_audio_index(self, chapter: int, version: str) -> dict[str, Any] | None:
        if not table_exists(self.db, 'chapter_audio_index'):
            return None
        row = self.db.execute(
            '''SELECT audio_fingerprint, file_size, file_mtime_ns, sample_rate,
                      frame_count, peaks, index_version
               FROM chapter_audio_index WHERE chapter=? AND version=?''',
            (chapter, version),
        ).fetchone()
        if row is None:
            return None
        return {
            'audio_fingerprint': str(row[0]),
            'file_size': int(row[1]),
            'file_mtime_ns': int(row[2]),
            'sample_rate': int(row[3]),
            'frame_count': int(row[4]),
            'peaks': bytes(row[5]),
            'index_version': int(row[6]),
        }

    def get_chapter_audio_cues(self, chapter: int, version: str) -> list[tuple[int, int, int, int]]:
        if not table_exists(self.db, 'chapter_audio_cues'):
            return []
        rows = self.db.execute(
            '''SELECT ordinal, span_id, start_frame, end_frame
               FROM chapter_audio_cues
               WHERE chapter=? AND version=?
               ORDER BY ordinal''',
            (chapter, version),
        ).fetchall()
        return [(int(o), int(sid), int(sf), int(ef)) for o, sid, sf, ef in rows]

    def fence_chapter_audio_index(self, chapter: int, version: str) -> None:
        """Invalidate audio freshness and remove stale timing index/receipt before replacing MP3 bytes."""
        with self.script_transaction():
            self.db.execute('UPDATE audio SET current=0 WHERE chapter=? AND version=?', (chapter, version))
            self.db.execute(
                'DELETE FROM settings WHERE name=?',
                (f'chapter_audio_receipt:{version}:{chapter}',),
            )
            if table_exists(self.db, 'chapter_audio_index'):
                self.db.execute(
                    'DELETE FROM chapter_audio_index WHERE chapter=? AND version=?',
                    (chapter, version),
                )

    def save_chapter_audio_index(
        self,
        chapter: int,
        version: str,
        *,
        audio_fingerprint: str,
        file_size: int,
        file_mtime_ns: int,
        sample_rate: int,
        frame_count: int,
        peaks: bytes,
        cues: Sequence[tuple[int, int, int, int]],
        index_version: int = 1,
        file_sha256: str | None = None,
        receipt_stale: bool = False,
    ) -> None:
        """Atomically commit audio fingerprint, waveform peaks, span cues, and staged digest."""
        with self.script_transaction():
            self.db.execute(
                'INSERT OR REPLACE INTO audio VALUES (?,?,?,?)',
                (chapter, version, audio_fingerprint, 0 if receipt_stale else 1),
            )
            receipt_key = f'chapter_audio_receipt:{version}:{chapter}'
            if file_sha256 is not None:
                if not is_valid_sha256(file_sha256):
                    raise ValueError('Mã băm SHA-256 của tệp âm thanh chương không hợp lệ.')
                receipt_payload: dict[str, Any] = {
                    'fingerprint': audio_fingerprint,
                    'file': [int(file_size), int(file_mtime_ns)],
                    'sha256': file_sha256,
                }
                if receipt_stale:
                    receipt_payload['stale'] = True
                self.db.execute(
                    'INSERT OR REPLACE INTO settings VALUES (?,?)',
                    (receipt_key, json.dumps(receipt_payload)),
                )
            else:
                self.db.execute('DELETE FROM settings WHERE name=?', (receipt_key,))
            if table_exists(self.db, 'chapter_audio_index'):
                self.db.execute(
                    'DELETE FROM chapter_audio_index WHERE chapter=? AND version=?',
                    (chapter, version),
                )
                self.db.execute(
                    '''INSERT INTO chapter_audio_index(
                           chapter, version, audio_fingerprint, file_size, file_mtime_ns,
                           sample_rate, frame_count, peaks, index_version
                       ) VALUES (?,?,?,?,?,?,?,?,?)''',
                    (
                        chapter,
                        version,
                        audio_fingerprint,
                        int(file_size),
                        int(file_mtime_ns),
                        int(sample_rate),
                        int(frame_count),
                        sqlite3.Binary(peaks),
                        int(index_version),
                    ),
                )
                if table_exists(self.db, 'chapter_audio_cues') and cues:
                    self.db.executemany(
                        '''INSERT INTO chapter_audio_cues(
                               chapter, version, ordinal, span_id, start_frame, end_frame
                           ) VALUES (?,?,?,?,?,?)''',
                        (
                            (chapter, version, int(ordinal), int(span_id), int(start_frame), int(end_frame))
                            for ordinal, span_id, start_frame, end_frame in cues
                        ),
                    )

    def get_studio_job(self) -> dict[str, Any] | None:
        if not table_exists(self.db, 'studio_job'):
            return None
        row = self.db.execute(
            'SELECT job_id, intent_json, current_phase, state, updated_at FROM studio_job WHERE slot=1'
        ).fetchone()
        if row is None:
            return None
        try:
            intent: Any = json.loads(row[1]) if row[1] else {}
        except ValueError:
            intent = {}
        return {
            'job_id': str(row[0]),
            'intent': intent if is_dict(intent) else {},
            'current_phase': str(row[2]),
            'state': str(row[3]),
            'updated_at': str(row[4]),
        }

    def save_studio_job(
        self,
        *,
        job_id: str,
        intent: dict[str, Any],
        current_phase: str,
        state: str,
        updated_at: str,
    ) -> None:
        if not table_exists(self.db, 'studio_job'):
            return
        with self.script_transaction():
            self.db.execute(
                '''INSERT OR REPLACE INTO studio_job(
                       slot, job_id, intent_json, current_phase, state, updated_at
                   ) VALUES (1,?,?,?,?,?)''',
                (
                    job_id,
                    json.dumps(intent, ensure_ascii=False, separators=(',', ':')),
                    current_phase,
                    state,
                    updated_at,
                ),
            )
