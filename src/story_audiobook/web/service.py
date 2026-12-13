"""Project library orchestration, read-only inspection, and 5-phase Studio background runner."""

from __future__ import annotations

from collections import deque
from collections.abc import Callable, Generator, Mapping, Sequence
from contextlib import closing, contextmanager
from contextvars import ContextVar
from dataclasses import dataclass, field
from datetime import UTC, datetime
import errno
import hashlib
import inspect
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile
import threading
from time import monotonic
from typing import Any, BinaryIO, Literal, Protocol
from urllib.parse import quote
from uuid import uuid4
import weakref

from ..projects import legacy_runs, project_library, project_runs, volume_prescan
from ..projects.editions import (
    CANONICAL_EDITION_LANGUAGES,
    DEFAULT_EDITION_LANGUAGE,
    SourceOrigin,
    configured_audio_languages,
    edition_tts_engine_override,
    engine_supports_language,
    is_original_language,
    is_supported_edition,
    known_tts_engines,
    normalize_edition_language,
    normalize_source_language,
    preferred_engines_for_language,
    record_volume_source_language,
    reliable_epub_source_language,
    scope_source_summary,
    selected_edition_language,
    set_edition_tts_engine_override,
    set_selected_edition_language,
    source_language_for_volume,
    volume_source_info,
)
from ..projects.audio_integrity import audio_content_digest, is_valid_sha256, matches_audio_digest
from ..pipeline.backend import (
    Runner,
    UncertainError,
    _language_for_role,  # pyright: ignore[reportPrivateUsage]
    expected_chapter_audio_fingerprint,
)
from ..chat.chat_client import (
    ChatClient,
    ChatConfig,
    ChatError,
    VALID_MODES,
    VALID_REASONING_EFFORTS,
    get_secret,
    is_clean_cancel,
    normalize_base_url,
    set_secret,
)
from ..chat.diagnostics import record_failure
from ..json_types import is_dict, is_list
from ..projects.importers import load_epub, load_story, read_epub_source_language
from ..speech.local_tts import (
    TtsConfig,
    Voice,
    base_voices,
    discover_config_voices,
    discover_voice_catalog,
    fast_voice_catalog,
    load_cached_voices,
    model_identity,
)
from ..speech.tts_installer import (
    TtsInstallCancelledError,
    TtsInstallError,
    describe_tts_install,
    install_tts_engine,
)
from ..pipeline.readiness import (
    ComponentStatus,
    ReadinessReport,
    build_tts_config_from_profile,
    chat_signature,
    ffmpeg_signature,
    probe_ffmpeg_mp3,
    tts_signature,
)
from ..pipeline.script_pipeline import DialogueNarratorSpeakerError
from ..projects.store import (
    Chapter,
    Project,
    Volume,
    active_chapters_source,
    is_recipe_fingerprint,
    language_code,
    table_columns,
    table_exists,
)
from ..chat.token_usage import UsageContext, record_usage, usage_rows, usage_totals
from ..chat.usage_history import UsageRun, list_runs as list_usage_runs, request_issues, run_detail as usage_run_detail
from ..pipeline.workflow import (
    PHASE_IDS,
    PHASE_LABELS,
    PausedError,
    TARGET,
    analyze_book,
    assign_book_voices,
    included_chapters,
    merge_export,
    needs_scene,
    synthesize_chapters,
    translate_book,
    voice_roles,
)
from .omni_upload import (
    OmniPatchPayload,
    OmniUploadError,
    create_omni_voice_preset,
    delete_omni_voice_preset,
    effective_omni_supported_languages,
    get_omni_voice_preset_detail,
    list_public_omni_voices,
    update_omni_voice_preset,
)
from .production import Production, ProductionScope
from .pipeline_state import (
    collect_uncertain_items,
    evaluate_pipeline_plan,
    missing_setup_info,
)
from .i18n import (
    Locale,
    LocalizedText,
    PhaseRef,
    RawJobLog,
    RawTtsInstallMessage,
    consent_notices,
    current_locale,
    language_label,
    localize_ffmpeg_probe_message,
    localize_known_core_error,
    localize_pipeline_log,
    localize_project_summary,
    localize_tts_install_reason,
    normalize_locale,
    t,
    tts_engine_guidance,
    tts_install_stage_entry,
)
from .config import (
    JsonMachineSettings,
    MachineDefaults,
    MachineSettings,
    TTS_DEVICES,
    TTS_ENGINES,
    TTS_RUNTIME_DIRNAME,
    default_machine_settings,
    evaluate_web_readiness,
    installed_tts,
    resolve_web_effective_tts,
    serialize_readiness,
    update_machine_settings,
)
from .settings import (
    AI_PROBE_TIMEOUT_SECONDS,
    EffectiveProjectSettings,
    FFMPEG_PROBE_TIMEOUT_SECONDS,
    SettingsValidationError,
    TTS_PROBE_TIMEOUT_SECONDS,
    detect_voice_bundle_payload,
    probe_tts_local,
    read_tts_profiles,
    resolve_engine_tts_profile,
    serialize_ai_settings,
    serialize_ffmpeg_status,
    validate_ai_payload,
    validate_installed_tts_profile,
    validate_tts_payload,
    validate_tts_probe_payload,
)
from .m4b_export import (
    DEFAULT_MAX_M4B_CONCURRENCY,
    DEFAULT_MAX_M4B_DOWNLOADS,
    DEFAULT_M4B_DOWNLOAD_TTL_SECONDS,
    M4bDownloadStore,
    M4bExportError,
    M4bExportPayload,
    m4b_epub_defaults,
    m4b_epub_sources,
    m4b_epub_title,
    resolve_m4b_chapter_boundaries,
)

ALLOWED_UPLOAD_SUFFIXES: frozenset[str] = frozenset({".epub", ".pdf"})
DEFAULT_MAX_UPLOAD_BYTES = 100 * 1024 * 1024
_MAX_LOG_ENTRIES = 40
_TRASH_DIR_NAME = ".story_audiobook_trash"
_SAFE_SEGMENT_RE = re.compile(r"^[^/\\\x00]+$")
_INVALID_FILENAME_CHARS_RE = re.compile(r'[<>:"/\\|?*\x00-\x1f]')
_REPARSE_POINT_ATTR = int(getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0x400))
_MODEL_STAT_IGNORED_DIRS = frozenset({"__pycache__", ".git"})
_CatalogAvailability = Literal["available", "empty", "unknown"]
_OMNI_DETAIL_CATALOG_HANDOFF: ContextVar[
    dict[
        tuple[int, str, str, tuple[tuple[str, int, int, int], ...]],
        list[Voice] | None,
    ]
    | None
] = ContextVar("_OMNI_DETAIL_CATALOG_HANDOFF", default=None)


@contextmanager
def _omni_detail_handoff() -> Generator[None, None, None]:
    """One-direction handoff of fresh OmniVoice catalog scans within a single get_project_detail call."""
    token = _OMNI_DETAIL_CATALOG_HANDOFF.set({})
    try:
        yield
    finally:
        _OMNI_DETAIL_CATALOG_HANDOFF.reset(token)


def _omni_voice_dir_stat_signature(
    voice_dir: Path | None,
) -> tuple[tuple[str, int, int, int], ...] | None:
    """Shallow (depth <= 2) stat-only signature of OmniVoice preset directory (never reads or hashes audio)."""
    if voice_dir is None:
        return None
    try:
        root = voice_dir.expanduser()
        root_st = root.stat()
    except OSError:
        return None
    if not stat.S_ISDIR(root_st.st_mode):
        return None
    entries: list[tuple[str, int, int, int]] = [
        (".", 0, int(root_st.st_mtime_ns), int(root_st.st_ino))
    ]
    try:
        with os.scandir(root) as it:
            for entry in it:
                name = entry.name
                if name.startswith(".") or name.endswith(".tmp"):
                    continue
                try:
                    if entry.is_symlink():
                        continue
                    st = entry.stat(follow_symlinks=False)
                except OSError:
                    continue
                if stat.S_ISREG(st.st_mode):
                    entries.append((name, int(st.st_size), int(st.st_mtime_ns), int(st.st_ino)))
                elif stat.S_ISDIR(st.st_mode):
                    entries.append((f"{name}/", 0, int(st.st_mtime_ns), int(st.st_ino)))
                    try:
                        with os.scandir(entry.path) as sub_it:
                            for child in sub_it:
                                cname = child.name
                                if cname.startswith(".") or cname.endswith(".tmp"):
                                    continue
                                try:
                                    if child.is_symlink():
                                        continue
                                    cst = child.stat(follow_symlinks=False)
                                except OSError:
                                    continue
                                if stat.S_ISREG(cst.st_mode):
                                    entries.append(
                                        (
                                            f"{name}/{cname}",
                                            int(cst.st_size),
                                            int(cst.st_mtime_ns),
                                            int(cst.st_ino),
                                        )
                                    )
                    except OSError:
                        continue
    except OSError:
        return None
    entries.sort(key=lambda item: item[0])
    return tuple(entries)


def _espeak_has_real_bundle_markers(model_dir: Path) -> bool:
    """Return True when *model_dir* looks like a real eSpeak NG layout (executable/library or espeak-ng-data)."""
    try:
        resolved = model_dir.expanduser()
        if not resolved.is_dir():
            return False
    except OSError:
        return False
    for data_candidate in (
        resolved / "espeak-ng-data",
        resolved / "share" / "espeak-ng-data",
        resolved / "eSpeak NG" / "espeak-ng-data",
    ):
        try:
            if data_candidate.is_dir():
                return True
        except OSError:
            continue
    binary_names = (
        ("espeak-ng.exe", "espeak-ng", "libespeak-ng.dll", "espeak-ng.dll")
        if os.name == "nt"
        else ("espeak-ng", "libespeak-ng.so", "libespeak-ng.so.1", "libespeak-ng.dylib")
    )
    for base in (resolved, resolved / "bin", resolved / "lib", resolved / "eSpeak NG"):
        for name in binary_names:
            try:
                if (base / name).is_file():
                    return True
            except OSError:
                continue
    return False


@dataclass(frozen=True)
class _TtsCatalogSnapshot:
    identity: str
    engine: str
    catalog_loaded: bool
    base_voice_ids: frozenset[str]
    emotion_voices: dict[tuple[str, str], str]
    voice_revisions: dict[str, str]


def _model_dir_stat_signature(config: TtsConfig) -> tuple[tuple[str, int, int, int], ...]:
    """Lightweight stat-only directory snapshot of model files (never opens or hashes weights)."""
    entries: list[tuple[str, int, int, int]] = []
    for root, dirnames, filenames in os.walk(config.model):
        dirnames[:] = sorted(
            d
            for d in dirnames
            if d not in _MODEL_STAT_IGNORED_DIRS
            and not (config.engine == "omnivoice" and d == ".cache")
        )
        root_path = Path(root)
        for name in sorted(filenames):
            if name.endswith(".tmp"):
                continue
            full = root_path / name
            try:
                st = full.stat()
            except OSError:
                continue
            if not stat.S_ISREG(st.st_mode):
                continue
            rel = full.relative_to(config.model).as_posix()
            entries.append((rel, int(st.st_size), int(st.st_mtime_ns), int(st.st_ino)))
    entries.sort(key=lambda item: item[0])
    return tuple(entries)


def _file_stat_signature(path: Path) -> tuple[int, int, int] | None:
    try:
        st = path.stat()
    except OSError:
        return None
    if not stat.S_ISREG(st.st_mode):
        return None
    return (int(st.st_size), int(st.st_mtime_ns), int(st.st_ino))


def _canonical_project_key(path: Path) -> str:
    return os.path.normcase(str(path.resolve()))


def _is_reparse_or_symlink(path: Path) -> bool:
    if path.is_symlink():
        return True
    is_junction = getattr(os.path, "isjunction", None)
    if callable(is_junction):
        try:
            if is_junction(path):
                return True
        except OSError:
            pass
    try:
        st = os.lstat(path)
    except OSError:
        return False
    if stat.S_ISLNK(st.st_mode):
        return True
    attrs = getattr(st, "st_file_attributes", 0)
    return bool(attrs & _REPARSE_POINT_ATTR)

_UsageCallback = Callable[[str, int | None, int | None, UsageContext], None]
_ChatFactory = Callable[[ChatConfig, str | None, _UsageCallback], ChatClient]
_AnalyzeFn = Callable[..., None]
_TranslateFn = Callable[..., None]
_AssignVoicesFn = Callable[..., list[Voice]]
_SynthesizeFn = Callable[..., list[int]]
_MergeFn = Callable[..., Path]


class _TtsInstallFn(Protocol):
    def __call__(
        self,
        engine: str,
        /,
        *,
        root: Path,
        existing: dict[str, str],
        device: str,
        voice_dir: Path,
        progress: Callable[[str, int, int | None], None],
        cancelled: Callable[[], bool],
    ) -> dict[str, str]: ...


class _TtsDescribeInstallFn(Protocol):
    def __call__(
        self,
        engine: str,
        /,
        *,
        profile: dict[str, str],
    ) -> Mapping[str, Any]: ...


def _normalize_optional_bytes(raw: object) -> int | None:
    if raw is None or isinstance(raw, bool):
        return None
    if isinstance(raw, int):
        return raw if raw >= 0 else None
    return None


def _normalize_nonneg_int(raw: object, *, default: int = 0) -> int:
    if isinstance(raw, int) and not isinstance(raw, bool) and raw >= 0:
        return raw
    return default


def _acquire_tts_install_lock(lock_path: Path) -> BinaryIO:
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    handle: BinaryIO = lock_path.open("a+b")
    try:
        handle.seek(0)
        if lock_path.stat().st_size == 0:
            handle.write(b"0")
            handle.flush()
            handle.seek(0)
        if sys.platform == "win32":
            import msvcrt

            handle.seek(0)
            msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError as exc:
        handle.close()
        raise WebServiceError(
            t("Một tiến trình khác đang cài đặt bộ đọc cục bộ này. Hãy đợi tiến trình đó hoàn tất."),
            status=409,
            code="tts_install_locked",
        ) from exc
    return handle


def _release_tts_install_lock(handle: BinaryIO | None) -> None:
    if handle is None:
        return
    try:
        if sys.platform == "win32":
            import msvcrt

            try:
                handle.seek(0)
                msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)
            except OSError:
                pass
        else:
            import fcntl

            try:
                fcntl.flock(handle, fcntl.LOCK_UN)
            except OSError:
                pass
    finally:
        try:
            handle.close()
        except OSError:
            pass


class WebServiceError(Exception):
    """Structured domain error mapped cleanly to HTTP responses."""

    def __init__(
        self,
        message: str,
        *,
        status: int = 400,
        code: str = "bad_request",
        details: dict[str, Any] | None = None,
    ) -> None:
        super().__init__(message)
        self.message = message
        self.status = status
        self.code = code
        self.details = details or {}


def _parse_execution(mode: str, phase: str | None, rerun: bool, chapter: int | None,
                     repair: bool, resume_id: str | None) -> tuple[str, str | None]:
    mode = mode.strip().lower()
    phase = phase.strip() if isinstance(phase, str) and phase.strip() else None
    if mode not in {"continue", "single", "from_phase", "rerun_all"}:
        raise WebServiceError(t("Chế độ chạy không hợp lệ."), status=400, code="invalid_mode")
    if (mode == "continue" and rerun
            or mode in {"from_phase", "rerun_all"} and (not rerun or chapter is not None or repair)
            or mode == "rerun_all" and phase is not None
            or resume_id is not None and (mode != "continue" or phase is not None or repair)):
        raise WebServiceError(t("Phạm vi chạy lại không hợp lệ."), status=400, code="invalid_rerun")
    if (mode in {"single", "from_phase"} or phase is not None) and phase not in PHASE_IDS:
        raise WebServiceError(t("Tên pha không hợp lệ: {phases}", phases=", ".join(PHASE_IDS)),
                              status=400, code="invalid_phase")
    return mode, phase


def _language_label(code: str) -> str:
    return language_label(code, default_if_empty="vi")


def _utc_now_iso() -> str:
    return datetime.now(UTC).isoformat(timespec="seconds").replace("+00:00", "Z")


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


def sanitize_upload_filename(raw_name: str) -> tuple[str, str]:
    """Validate upload suffix and produce a safe single-segment filename and stem."""
    cleaned = raw_name.replace("\\", "/").rsplit("/", 1)[-1].strip()
    cleaned = _INVALID_FILENAME_CHARS_RE.sub("_", cleaned).strip(" .")
    if not cleaned:
        raise WebServiceError(
            t("Tên tệp tải lên không hợp lệ."),
            status=400,
            code="invalid_filename",
        )
    suffix = Path(cleaned).suffix.lower()
    if suffix not in ALLOWED_UPLOAD_SUFFIXES:
        raise WebServiceError(
            t("Chỉ hỗ trợ tệp sách định dạng .epub hoặc .pdf."),
            status=400,
            code="unsupported_format",
        )
    stem = Path(cleaned).stem.strip(" .") or "truyen"
    stem = stem[:120]
    return f"{stem}{suffix}", stem


def _read_active_run_number(root: Path) -> int:
    """Read the active run number from catalog.sqlite3 without touching project.db-wal."""
    resolved_root = root.resolve()
    catalog = project_runs.safe_database_path(
        resolved_root,
        resolved_root / ".project-runs" / "catalog.sqlite3",
    )
    if not catalog.is_file():
        return 1
    with closing(sqlite3.connect(catalog.as_uri() + "?mode=ro", uri=True, timeout=0.2)) as db:
        row = db.execute("SELECT number FROM runs WHERE active=1").fetchone()
    if row is None:
        raise ValueError("Chưa có phiên bản đang dùng trong dự án.")
    return int(row[0])


def _active_run_paths(root: Path) -> tuple[int, Path, Path]:
    resolved_root = root.resolve()
    number = _read_active_run_number(resolved_root)
    database, output_root = project_runs.run_paths(resolved_root, number)
    return number, database, output_root


class _ReadOnlyProject(Project):
    """Read-only Project view bound to active run without acquiring .project.lock."""

    def __init__(self, root: Path) -> None:
        resolved_root = root.resolve()
        _, database, output_root = _active_run_paths(resolved_root)
        if not database.is_file():
            raise ValueError("Không tìm thấy project.db trong dự án.")
        self.root = resolved_root
        self.database_path = database
        self._output_root = output_root
        self._lock = None
        self._owner = self
        self.script_lock = threading.RLock()
        self._binding_lock = threading.RLock()
        self._binding_handles = weakref.WeakSet()
        self.db = sqlite3.connect(
            database.as_uri() + "?mode=ro&cache=private",
            uri=True,
            timeout=0.2,
        )
        try:
            self.db.execute("PRAGMA query_only = ON")
            self.db.execute("PRAGMA foreign_keys = ON")
        except BaseException:
            self.db.close()
            raise


def _json_contains_any_id(value: object, target_ids: set[str]) -> bool:
    if isinstance(value, str):
        return value.strip() in target_ids
    if is_list(value):
        return any(_json_contains_any_id(item, target_ids) for item in value)
    if is_dict(value):
        return any(_json_contains_any_id(v, target_ids) for v in value.values())
    return False


def _db_references_omni_voice(db: sqlite3.Connection, target_ids: set[str]) -> list[str]:
    """Inspect one project.db read-only (current or legacy schema) for OmniVoice references."""
    if not target_ids:
        return []
    reasons: list[str] = []

    def _add(reason: str) -> None:
        if reason not in reasons:
            reasons.append(reason)

    has_voices = (
        db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='voices'").fetchone() is not None
    )
    if has_voices:
        voice_cols = table_columns(db, "voices")
        if "engine" in voice_cols:
            rows = db.execute(
                "SELECT voice, locked FROM voices "
                "WHERE lower(engine) = 'omnivoice' OR lower(model) LIKE 'omnivoice:%'"
            ).fetchall()
        elif "model" in voice_cols and "voice" in voice_cols:
            locked_expr = "locked" if "locked" in voice_cols else "0"
            rows = db.execute(
                f"SELECT voice, {locked_expr} FROM voices "
                "WHERE (CASE WHEN instr(model, ':') > 0 "
                "THEN lower(substr(model, 1, instr(model, ':') - 1)) "
                "ELSE lower(model) END) = 'omnivoice'"
            ).fetchall()
        else:
            rows = []
        for raw_voice, raw_locked in rows:
            if isinstance(raw_voice, str) and raw_voice.strip() in target_ids:
                _add("locked_assignment" if bool(raw_locked) else "assignment")

    has_settings = (
        db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='settings'").fetchone() is not None
    )
    if has_settings:
        setting_rows = db.execute(
            "SELECT name, value FROM settings "
            "WHERE lower(name) LIKE 'voice_whitelist:omnivoice:%' "
            "OR lower(name) LIKE 'omni_voice_design:%' "
            "OR lower(name) LIKE 'series_voice%'"
        ).fetchall()
        for raw_name, raw_value in setting_rows:
            if not isinstance(raw_name, str) or not isinstance(raw_value, str):
                continue
            key_lower = raw_name.lower()
            val = raw_value.strip()
            if not val:
                continue
            if key_lower.startswith("voice_whitelist:omnivoice:"):
                try:
                    parsed: object = json.loads(val)
                except ValueError:
                    # Corrupt OmniVoice whitelist: fail safely rather than deleting a potentially referenced voice.
                    _add("whitelist")
                    continue
                if not is_list(parsed):
                    _add("whitelist")
                    continue
                if any(isinstance(item, str) and item.strip() in target_ids for item in parsed):
                    _add("whitelist")
                continue
            if val in target_ids:
                _add("setting")
                continue
            if val.startswith(("{", "[")):
                try:
                    parsed_obj: object = json.loads(val)
                except ValueError:
                    continue
                if _json_contains_any_id(parsed_obj, target_ids):
                    _add("setting")

    return reasons


def _read_project_run_numbers_readonly(root: Path) -> tuple[int, list[int]]:
    """Return (active_run_number, all_run_numbers) for one project strictly read-only."""
    resolved_root = root.resolve()
    catalog = project_runs.safe_database_path(
        resolved_root,
        resolved_root / ".project-runs" / "catalog.sqlite3",
    )
    if not catalog.is_file():
        return 1, [1]
    with closing(sqlite3.connect(catalog.as_uri() + "?mode=ro&cache=private", uri=True, timeout=0.2)) as db:
        db.execute("PRAGMA query_only = ON")
        rows = db.execute("SELECT number, active FROM runs ORDER BY number").fetchall()
    if not rows:
        raise ValueError("Danh mục phiên bản dự án bị rỗng hoặc hỏng.")
    numbers: list[int] = []
    active_run: int | None = None
    for raw_num, raw_active in rows:
        num = int(raw_num)
        numbers.append(num)
        if bool(raw_active):
            active_run = num
    if active_run is None:
        raise ValueError("Chưa có phiên bản đang dùng trong dự án.")
    runs_dir = resolved_root / ".project-runs"
    if runs_dir.is_dir() and not _is_reparse_or_symlink(runs_dir):
        for child in sorted(runs_dir.iterdir(), key=lambda p: p.name):
            if not child.name.startswith("run-") or _is_reparse_or_symlink(child):
                continue
            suffix = child.name[4:]
            if suffix.isascii() and suffix.isdigit():
                extra_num = int(suffix)
                if extra_num >= 2 and extra_num not in numbers and (child / "project.db").is_file():
                    numbers.append(extra_num)
    return active_run, sorted(set(numbers))


def _open_standalone_readonly(root: Path) -> Project:
    """Open a read-only Project view without acquiring .project.lock or migrating."""
    return _ReadOnlyProject(root)


def _ensure_within(root: Path, candidate: Path) -> Path:
    resolved_root = root.resolve()
    resolved = candidate.resolve()
    if not resolved.is_relative_to(resolved_root):
        raise WebServiceError(
            t("Đường dẫn tài nguyên nằm ngoài thư mục dự án."),
            status=403,
            code="forbidden_path",
        )
    return resolved


def _check_safe_project_dir(root: Path, candidate: Path) -> Path:
    """Validate that candidate and every path component below root is a real directory inside root."""
    resolved_root = root.resolve()
    if not candidate.is_relative_to(resolved_root):
        raise WebServiceError(
            t("Đường dẫn thư mục âm thanh nằm ngoài dự án."),
            status=403,
            code="forbidden_path",
        )
    cur = candidate
    while cur != resolved_root:
        if _is_reparse_or_symlink(cur):
            raise WebServiceError(
                t("Không cho phép mở thư mục âm thanh là liên kết ngoài (symlink/junction)."),
                status=403,
                code="forbidden_path",
            )
        parent = cur.parent
        if parent == cur:
            break
        cur = parent
    return _ensure_within(resolved_root, candidate)


def _count_regular_mp3_files(folder: Path) -> int:
    count = 0
    try:
        entries = list(folder.iterdir())
    except OSError:
        return 0
    for entry in entries:
        if entry.suffix.lower() != ".mp3" or _is_reparse_or_symlink(entry):
            continue
        try:
            st = entry.lstat()
        except OSError:
            continue
        if stat.S_ISREG(st.st_mode) and st.st_size > 0:
            count += 1
    return count


def open_local_folder(folder: Path, *, platform: str | None = None) -> None:
    """Open an existing local directory in the OS file manager without invoking a shell."""
    resolved = Path(folder).resolve()
    if not resolved.is_dir():
        raise OSError(f"Thư mục không tồn tại: {resolved}")
    target_platform = (platform or sys.platform).lower()
    if target_platform == "win32":
        startfile = getattr(os, "startfile", None)
        if callable(startfile):
            startfile(str(resolved))
            return
        subprocess.Popen(
            ["explorer", str(resolved)],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            shell=False,
        )
        return
    if target_platform == "darwin":
        subprocess.Popen(
            ["open", str(resolved)],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            shell=False,
        )
        return
    subprocess.Popen(
        ["xdg-open", str(resolved)],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        shell=False,
        start_new_session=True,
    )


def _writable_active_run_number(project: Project) -> int:
    runs = project_runs.list_runs(project)
    active = next((r.number for r in runs if r.active), None)
    if active is None:
        raise WebServiceError(
            t("Chưa có phiên bản đang dùng trong dự án."),
            status=400,
            code="invalid_run_catalog",
        )
    return active


def _assert_expected_run(project: Project, expected_run_number: int) -> int:
    current = _writable_active_run_number(project)
    if current != expected_run_number:
        raise WebServiceError(
            t(
                "Tab này đang hiển thị phiên bản #{expected_run_number}, nhưng dự án hiện đang ở phiên bản #{active_run_number}. "
                "Hãy tải lại trang để đồng bộ trước khi thao tác.",
                expected_run_number=expected_run_number,
                active_run_number=current,
            ),
            status=409,
            code="stale_run",
            details={
                "active_run_number": current,
                "expected_run_number": expected_run_number,
            },
        )
    return current


def _validate_optional_expected_run(raw_run: object) -> int | None:
    if raw_run is None:
        return None
    if not isinstance(raw_run, int) or isinstance(raw_run, bool) or raw_run <= 0:
        raise WebServiceError(
            t("Mã phiên bản (expected_run_number) không hợp lệ."),
            status=400,
            code="invalid_expected_run",
        )
    return raw_run


def parse_optional_expected_run(body: dict[str, Any]) -> int | None:
    """Parse optional positive integer expected_run_number from a JSON request body."""
    if "expected_run_number" not in body:
        return None
    return _validate_optional_expected_run(body.get("expected_run_number"))


def _validate_optional_expected_language(raw_lang: object) -> str | None:
    if raw_lang is None:
        return None
    if not isinstance(raw_lang, str):
        raise WebServiceError(
            t("Mã ngôn ngữ kỳ vọng (expected_language) không hợp lệ."),
            status=400,
            code="invalid_expected_language",
        )
    cleaned = raw_lang.strip().lower().replace("_", "-")
    if not cleaned:
        return None
    if any(ord(ch) < 32 or ord(ch) == 127 or ch.isspace() for ch in cleaned):
        raise WebServiceError(
            t("Mã ngôn ngữ kỳ vọng (expected_language) không hợp lệ."),
            status=400,
            code="invalid_expected_language",
        )
    if is_supported_edition(cleaned):
        return normalize_edition_language(cleaned)
    try:
        return language_code(cleaned)
    except ValueError as exc:
        raise WebServiceError(
            t("Mã ngôn ngữ kỳ vọng (expected_language) không hợp lệ."),
            status=400,
            code="invalid_expected_language",
        ) from exc


def parse_optional_expected_language(body: dict[str, Any]) -> str | None:
    """Parse optional expected_language (or language fallback) from a JSON request body."""
    has_exp = "expected_language" in body and body.get("expected_language") is not None
    has_lang = "language" in body and body.get("language") is not None
    exp_val = _validate_optional_expected_language(body.get("expected_language")) if has_exp else None
    lang_val = _validate_optional_expected_language(body.get("language")) if has_lang else None
    if exp_val is not None and lang_val is not None and exp_val != lang_val:
        raise WebServiceError(
            t("Mã ngôn ngữ kỳ vọng (expected_language) không khớp language trong yêu cầu."),
            status=400,
            code="invalid_expected_language",
        )
    return exp_val if exp_val is not None else lang_val


_UNSET_EDITION_FIELD: object = object()


def _parse_optional_expected_source(payload: Mapping[str, Any]) -> str | None:
    if "expected_source_language" not in payload or payload.get("expected_source_language") is None:
        return None
    raw = payload.get("expected_source_language")
    if not isinstance(raw, str):
        raise WebServiceError(
            t("Mã ngôn ngữ gốc kỳ vọng (expected_source_language) không hợp lệ."),
            status=400,
            code="invalid_expected_source_language",
        )
    cleaned = raw.strip()
    if not cleaned:
        return ""
    try:
        return normalize_source_language(cleaned)
    except ValueError as exc:
        raise WebServiceError(
            t("Mã ngôn ngữ gốc kỳ vọng (expected_source_language) không hợp lệ."),
            status=400,
            code="invalid_expected_source_language",
        ) from exc


def _supported_tts_engines() -> tuple[str, ...]:
    ordered: list[str] = list(TTS_ENGINES)
    for eng in known_tts_engines():
        if eng not in ordered:
            ordered.append(eng)
    return tuple(ordered)


def _parse_optional_expected_tts_engine(payload: Mapping[str, Any]) -> str | None:
    if "expected_tts_engine" not in payload or payload.get("expected_tts_engine") is None:
        return None
    raw = payload.get("expected_tts_engine")
    if not isinstance(raw, str):
        raise WebServiceError(
            t("Tên bộ đọc kỳ vọng (expected_tts_engine) không hợp lệ."),
            status=400,
            code="invalid_expected_tts_engine",
        )
    cleaned = raw.strip().lower()
    if not cleaned or cleaned == "auto":
        return ""
    if cleaned not in _supported_tts_engines():
        raise WebServiceError(
            t("Tên bộ đọc kỳ vọng (expected_tts_engine) không hợp lệ."),
            status=400,
            code="invalid_expected_tts_engine",
        )
    return cleaned


def _engine_profile_paths_exist(engine: str, profile: Mapping[str, str]) -> bool:
    python_str = str(profile.get("python", "") or "").strip()
    model_str = str(profile.get("model", "") or "").strip()
    hf_cache_str = str(profile.get("hf_cache", "") or "").strip()
    if not python_str or not Path(python_str).expanduser().is_file():
        return False
    if not model_str or not Path(model_str).expanduser().is_dir():
        return False
    if engine == "vieneu" and (not hf_cache_str or not Path(hf_cache_str).expanduser().is_dir()):
        return False
    return True


def _assert_expected_language(
    project: Project,
    expected_language: str,
    *,
    active_run_number: int,
) -> str:
    current = selected_edition_language(project)
    if current != expected_language:
        raise WebServiceError(
            t(
                "Tab này đang hiển thị bản ngôn ngữ '{expected_language}', nhưng dự án hiện đang chọn bản '{current_language}'. "
                "Hãy tải lại trang để đồng bộ trước khi thao tác.",
                expected_language=expected_language,
                current_language=current,
            ),
            status=409,
            code="stale_edition",
            details={
                "active_run_number": active_run_number,
                "expected_language": expected_language,
                "current_language": current,
                "active_language": current,
            },
        )
    return current


def normalize_expected_endpoint(expected_endpoint: object) -> str | None:
    """Normalize an optional expected AI endpoint for comparison against ChatConfig.base_url."""
    if expected_endpoint is None:
        return None
    if not isinstance(expected_endpoint, str):
        raise WebServiceError(
            t("Địa chỉ máy chủ AI kỳ vọng (expected_endpoint) không hợp lệ."),
            status=400,
            code="invalid_expected_endpoint",
        )
    cleaned = expected_endpoint.strip()
    if not cleaned:
        return None
    try:
        return normalize_base_url(cleaned)
    except ValueError as exc:
        raise WebServiceError(
            t("Địa chỉ máy chủ AI kỳ vọng không hợp lệ: {detail}", detail=exc),
            status=400,
            code="invalid_expected_endpoint",
        ) from exc


def normalize_expected_model(expected_model: object) -> str | None:
    """Normalize an optional expected AI model name for comparison against ChatConfig.model."""
    if expected_model is None:
        return None
    if not isinstance(expected_model, str):
        raise WebServiceError(
            t("Tên mô hình AI kỳ vọng (expected_model) không hợp lệ."),
            status=400,
            code="invalid_expected_model",
        )
    cleaned = expected_model.strip()
    if not cleaned:
        return None
    if any(ord(ch) < 32 for ch in cleaned):
        raise WebServiceError(
            t("Tên mô hình AI kỳ vọng (expected_model) không hợp lệ."),
            status=400,
            code="invalid_expected_model",
        )
    return cleaned


def parse_optional_expected_ai(body: dict[str, Any]) -> tuple[str | None, str | None]:
    """Parse optional expected_endpoint and expected_model from a JSON request body."""
    raw_ep: object = body.get("expected_endpoint") if "expected_endpoint" in body else None
    raw_model: object = body.get("expected_model") if "expected_model" in body else None
    return normalize_expected_endpoint(raw_ep), normalize_expected_model(raw_model)


def assert_expected_ai_config(
    chat_cfg: ChatConfig,
    *,
    expected_endpoint: str | None,
    expected_model: str | None,
    active_run_number: int,
) -> None:
    """Reject stale endpoint/model expectations under the writable Project lock before AI dispatch."""
    endpoint_mismatch = expected_endpoint is not None and chat_cfg.base_url != expected_endpoint
    model_mismatch = expected_model is not None and chat_cfg.model != expected_model
    if not endpoint_mismatch and not model_mismatch:
        return
    if endpoint_mismatch and model_mismatch:
        reason = t(
            "địa chỉ máy chủ AI đã đổi từ {expected_endpoint} sang {actual_endpoint} "
            "và mô hình đã đổi từ {expected_model} sang {actual_model}",
            expected_endpoint=expected_endpoint,
            actual_endpoint=chat_cfg.base_url,
            expected_model=expected_model,
            actual_model=chat_cfg.model,
        )
    elif endpoint_mismatch:
        reason = t(
            "địa chỉ máy chủ AI đã đổi từ {expected_endpoint} sang {actual_endpoint}",
            expected_endpoint=expected_endpoint,
            actual_endpoint=chat_cfg.base_url,
        )
    else:
        reason = t(
            "mô hình AI đã đổi từ {expected_model} sang {actual_model}",
            expected_model=expected_model,
            actual_model=chat_cfg.model,
        )
    details: dict[str, Any] = {
        "active_run_number": active_run_number,
        "actual_endpoint": chat_cfg.base_url,
        "actual_model": chat_cfg.model,
    }
    if expected_endpoint is not None:
        details["expected_endpoint"] = expected_endpoint
    if expected_model is not None:
        details["expected_model"] = expected_model
    raise WebServiceError(
        t(
            "Cấu hình AI của dự án đã thay đổi ({reason}). "
            "Hệ thống đã dừng để không gửi nhầm yêu cầu; hãy kiểm tra lại cấu hình hiện tại rồi bấm chạy lại.",
            reason=reason,
        ),
        status=409,
        code="stale_ai_config",
        details=details,
    )


@dataclass(frozen=True)
class _UncertainRetryToken:
    token: str
    project_id: str
    active_run_number: int
    scope_revision: str
    endpoint: str
    model: str
    phase: str
    items_signature: str
    work_keys: frozenset[tuple[int, str, str, int]]
    allow_voice_retry: bool
    execution_key: str
    created_at: float
    target_language: str = DEFAULT_EDITION_LANGUAGE


def _cancel_chat_client(client: object | None) -> None:
    """Invoke optional cancel() on a job-scoped chat client outside locks."""
    if client is None:
        return
    cancel = getattr(client, "cancel", None)
    if callable(cancel):
        try:
            cancel()
        except Exception:  # noqa: BLE001
            pass


def _empty_int_list() -> list[int]:
    return []


@dataclass
class _ProjectJob:
    project_id: str
    job_id: str = field(default_factory=lambda: uuid4().hex[:16])
    status: str = "idle"  # idle | running | pausing | paused | completed | error | uncertain
    mode: str = ""
    production_id: str | None = None
    phase: str | None = None
    rerun: bool = False
    volume_id: int | None = None
    chapter_id: int | None = None
    run_number: int | None = None
    target_language: str = DEFAULT_EDITION_LANGUAGE
    voice_strategy: str = "ai"
    tts_engine: str = ""
    progress_done: int = 0
    progress_total: int = 0
    changed_chapter_ids: list[int] = field(default_factory=_empty_int_list)
    message: str = ""
    error: str = ""
    recovery_hint: str = ""
    uncertain: bool = False
    started_at: str | None = None
    updated_at: str | None = None
    recent_logs: deque[dict[str, str]] = field(
        default_factory=lambda: deque(maxlen=_MAX_LOG_ENTRIES)
    )
    _message_entry: LocalizedText | RawJobLog | None = None
    _recovery_hint_entry: LocalizedText | None = None
    _recent_log_entries: deque[tuple[str, LocalizedText | RawJobLog]] = field(
        default_factory=lambda: deque(maxlen=_MAX_LOG_ENTRIES)
    )
    pause_event: threading.Event = field(default_factory=threading.Event)
    chat_client: ChatClient | None = None
    chat_cancelled: bool = False
    owner_project: Project | None = None
    owner_lock: threading.RLock = field(default_factory=threading.RLock)
    owner_readers: int = 0
    closing_owner: bool = False
    owner_drained: threading.Condition = field(init=False)
    thread: threading.Thread | None = None

    def __post_init__(self) -> None:
        self.owner_drained = threading.Condition(self.owner_lock)

    @property
    def active(self) -> bool:
        return self.status in {"running", "pausing"}

    def add_log_entry(self, entry: LocalizedText | RawJobLog) -> None:
        now = _utc_now_iso()
        vi_text = entry.render("vi")
        self.updated_at = now
        self.message = vi_text
        self._message_entry = entry
        self.recent_logs.append({"at": now, "message": vi_text})
        self._recent_log_entries.append((now, entry))

    def add_log(self, text: str) -> None:
        self.add_log_entry(RawJobLog(text))

    def set_recovery_hint(self, entry: LocalizedText | None) -> None:
        self._recovery_hint_entry = entry
        self.recovery_hint = entry.render("vi") if entry is not None else ""

    def localized_message(self, *, locale: Locale | None = None) -> str:
        loc = current_locale() if locale is None else normalize_locale(locale)
        if loc == "vi":
            return self.message
        if self._message_entry is not None:
            return self._message_entry.render(loc)
        return localize_pipeline_log(self.message, locale=loc)

    def to_dict(self, *, locale: Locale | None = None) -> dict[str, Any]:
        loc = current_locale() if locale is None else normalize_locale(locale)
        if loc == "vi":
            msg = self.message
            err = self.error
            hint = self.recovery_hint
            logs = list(self.recent_logs)
        else:
            msg = self.localized_message(locale=loc)
            err = localize_known_core_error(self.error, locale=loc)
            hint = (
                self._recovery_hint_entry.render(loc)
                if self._recovery_hint_entry is not None
                else localize_known_core_error(self.recovery_hint, locale=loc)
            )
            if self._recent_log_entries:
                logs = [{"at": at, "message": entry.render(loc)} for at, entry in self._recent_log_entries]
            else:
                logs = [
                    {"at": row["at"], "message": localize_pipeline_log(row["message"], locale=loc)}
                    for row in self.recent_logs
                ]
        return {
            "job_id": self.job_id if self.status != "idle" else "",
            "production_id": self.production_id,
            "status": self.status,
            "active": self.active,
            "mode": self.mode,
            "phase": self.phase,
            "rerun": self.rerun,
            "volume_id": self.volume_id,
            "chapter_id": self.chapter_id,
            "run_number": self.run_number,
            "target_language": self.target_language,
            "voice_strategy": self.voice_strategy,
            "progress_done": self.progress_done,
            "progress_total": self.progress_total,
            "changed_chapter_ids": list(self.changed_chapter_ids),
            "message": msg,
            "error": err,
            "recovery_hint": hint,
            "uncertain": self.uncertain,
            "started_at": self.started_at,
            "updated_at": self.updated_at,
            "recent_logs": logs,
        }


@dataclass
class _TtsInstallJob:
    engine: str
    device: str = "cpu"
    job_id: str = field(default_factory=lambda: uuid4().hex[:16])
    state: str = "idle"  # idle | installing | ready | error
    needed: bool = True
    available: bool = True
    message: str = ""
    _message_entry: LocalizedText | RawTtsInstallMessage | None = None
    downloaded_bytes: int = 0
    total_bytes: int | None = None
    estimated_bytes: int | None = None
    cancel_event: threading.Event = field(default_factory=threading.Event)
    thread: threading.Thread | None = None

    @property
    def active(self) -> bool:
        return self.state == "installing"

    def set_message(self, entry: LocalizedText | RawTtsInstallMessage) -> None:
        self._message_entry = entry
        self.message = entry.render("vi")

    def localized_message(self, *, locale: Locale | None = None) -> str:
        loc = current_locale() if locale is None else normalize_locale(locale)
        if loc == "vi":
            return self.message
        if self._message_entry is not None:
            return self._message_entry.render(loc)
        return localize_tts_install_reason(self.message, locale=loc)

    def to_dict(self, *, locale: Locale | None = None) -> dict[str, Any]:
        return {
            "engine": self.engine,
            "state": self.state,
            "needed": bool(self.needed),
            "available": bool(self.available),
            "message": self.localized_message(locale=locale),
            "downloaded_bytes": int(self.downloaded_bytes),
            "total_bytes": self.total_bytes,
            "estimated_bytes": self.estimated_bytes,
            "job_id": self.job_id if self.state != "idle" else None,
        }


def resolve_selected_volume(
    project: Project,
    volume_id: int | None,
    *,
    use_saved_volume: bool,
    volumes: list[Volume] | None = None,
) -> int | None:
    """Resolve effective volume scope without mutating project state.

    - Explicit positive volume_id is validated against existing volumes.
    - Explicit None with use_saved_volume=False preserves whole-project ('all') scope.
    - Single-volume / empty / legacy projects preserve None when volume_id is None.
    - Multi-volume projects with use_saved_volume=True use a valid saved quick_run_volume,
      or fall back to the most recently added concrete volume when missing/invalid.
    """
    vols = project.volumes() if volumes is None else volumes
    valid_ids = {v.id for v in vols}
    if volume_id is not None:
        if volume_id not in valid_ids:
            raise WebServiceError(
                t("Tập đã chọn không tồn tại trong dự án."),
                status=400,
                code="invalid_volume",
            )
        return volume_id
    if not use_saved_volume or len(vols) <= 1:
        return None
    valid_by_str = {str(v.id): v.id for v in vols}
    saved_vol = project.setting("quick_run_volume").strip()
    if saved_vol in valid_by_str:
        return valid_by_str[saved_vol]
    return max(valid_ids)


def _resolve_scoped_active_job(
    job: _ProjectJob | None,
    *,
    active_run_number: int,
    selected_volume: int | None,
    volumes_count: int,
    all_chapters: list[Chapter],
) -> tuple[str | None, bool, str]:
    """Return (scoped_active_phase, skip_if_complete, busy_message) for an active job.

    Global job.active is evaluated separately so locking/busy/pause stay project-wide.
    Scopes intersect whenever the job runs on the same run and either covers all volumes
    (or the project has <=1 volume) or targets the same concrete volume.
    """
    if job is None or not job.active:
        return None, False, t("Dự án đang chạy nền.")
    if job.run_number is not None and job.run_number != active_run_number:
        return None, False, t("Dự án đang chạy nền ở phiên bản khác.")
    job_vol = (
        next((c.volume_id for c in all_chapters if c.id == job.chapter_id), job.volume_id)
        if job.chapter_id is not None
        else job.volume_id
    )
    if (
        volumes_count > 1
        and selected_volume is not None
        and job_vol is not None
        and selected_volume != job_vol
    ):
        return None, False, t("Dự án đang chạy nền ở Tập {volume_id}.", volume_id=job_vol)
    skip_done = (
        volumes_count > 1
        and not job.rerun
        and selected_volume is not None
        and job_vol is None
    )
    return job.phase, skip_done, t("Dự án đang chạy nền.")


class WebService:
    """Thread-safe local web service wrapping StoryAudiobook's 5-phase Python/SQLite core."""

    def __init__(
        self,
        library_dir: Path,
        *,
        machine: MachineSettings | None = None,
        installed_tts_fn: Callable[[str], dict[str, str]] = installed_tts,
        which_fn: Callable[[str], str | None] = shutil.which,
        max_upload_bytes: int = DEFAULT_MAX_UPLOAD_BYTES,
        chat_factory: _ChatFactory | None = None,
        analyze_fn: _AnalyzeFn = analyze_book,
        translate_fn: _TranslateFn = translate_book,
        assign_voices_fn: _AssignVoicesFn = assign_book_voices,
        synthesize_fn: _SynthesizeFn = synthesize_chapters,
        merge_fn: _MergeFn = merge_export,
        get_secret_fn: Callable[[str], str] | None = None,
        set_secret_fn: Callable[[str, object], None] | None = None,
        tts_probe_fn: Callable[..., dict[str, Any]] | None = None,
        ffmpeg_probe_fn: Callable[..., tuple[bool, str, str]] | None = None,
        folder_opener: Callable[[Path], None] | None = None,
        delete_drain_timeout: float = 1.5,
        tts_install_fn: _TtsInstallFn | None = None,
        tts_describe_install_fn: _TtsDescribeInstallFn | None = None,
        tts_runtime_dir: Path | None = None,
        m4b_download_ttl_seconds: float = DEFAULT_M4B_DOWNLOAD_TTL_SECONDS,
        max_m4b_downloads: int = DEFAULT_MAX_M4B_DOWNLOADS,
        max_m4b_concurrency: int = DEFAULT_MAX_M4B_CONCURRENCY,
    ) -> None:
        self.library_dir = Path(library_dir).resolve()
        self.library_dir.mkdir(parents=True, exist_ok=True)
        self.machine: MachineSettings = (
            machine if machine is not None else default_machine_settings(self.library_dir)
        )
        self._tts_runtime_dir = (
            Path(tts_runtime_dir).expanduser().resolve()
            if tts_runtime_dir is not None
            else self.library_dir / TTS_RUNTIME_DIRNAME
        )
        self._installed_tts_fn = installed_tts_fn
        self._which_fn = which_fn
        self.max_upload_bytes = max(1024, int(max_upload_bytes))
        self._chat_factory = chat_factory
        self._analyze_fn = analyze_fn
        self._translate_fn = translate_fn
        self._assign_voices_fn = assign_voices_fn
        self._synthesize_fn = synthesize_fn
        self._merge_fn = merge_fn
        self._get_secret_fn = get_secret_fn
        self._set_secret_fn = set_secret_fn
        self._tts_probe_fn = tts_probe_fn
        self._ffmpeg_probe_fn = ffmpeg_probe_fn
        self._folder_opener = folder_opener
        self._tts_install_fn = tts_install_fn
        self._tts_describe_install_fn = tts_describe_install_fn

        self._upload_tmpdir = tempfile.TemporaryDirectory(prefix="story-audiobook-web-uploads-")
        self.upload_dir = Path(self._upload_tmpdir.name)
        self._m4b_store = M4bDownloadStore(
            ttl_seconds=m4b_download_ttl_seconds,
            max_downloads=max_m4b_downloads,
        )
        self._m4b_semaphore = threading.BoundedSemaphore(max(1, int(max_m4b_concurrency)))
        self._lock = threading.RLock()
        self._tts_config_lock = threading.RLock()
        self._omni_voices_lock = threading.RLock()
        self._omni_voice_change_listeners: list[Callable[[str | None], None]] = []
        self._closed = False
        self._jobs: dict[str, _ProjectJob] = {}
        self._tts_installs: dict[str, _TtsInstallJob] = {}
        self._uncertain_tokens: dict[str, _UncertainRetryToken] = {}
        self._write_busy: set[str] = set()
        self._write_busy_keys: set[str] = set()
        self._deleting_keys: set[str] = set()
        self._active_readers: dict[str, int] = {}
        self._readers_drained = threading.Condition(self._lock)
        self._active_trash_paths: set[str] = set()
        self._model_identity_cache: dict[tuple[str, str, tuple[tuple[str, int, int, int], ...]], str] = {}
        self._voice_catalog_hint_cache: dict[
            tuple[str, str, tuple[tuple[str, int, int, int], ...], tuple[int, int, int] | None],
            tuple[bool, frozenset[str]],
        ] = {}
        self._catalog_availability_cache: dict[
            tuple[str, str, str, tuple[tuple[str, int, int, int], ...], tuple[int, int, int] | None],
            _CatalogAvailability,
        ] = {}
        self._omni_catalog_availability_cache: dict[
            tuple[str, str, tuple[tuple[str, int, int, int], ...]],
            bool,
        ] = {}
        self._delete_drain_timeout_seconds = max(0.05, float(delete_drain_timeout))
        self.cleanup_pending_deletions()

    @property
    def tts_runtime_dir(self) -> Path:
        return self._tts_runtime_dir

    @property
    def omni_voice_dir(self) -> Path:
        return self.library_dir / "omnivoice-voices"

    @property
    def voice_cache_path(self) -> Path:
        return self.library_dir / "voice-catalog-cache.json"

    @property
    def usage_path(self) -> Path:
        return self.library_dir / "token-usage.db"

    def close(self, *, wait_seconds: float = 5.0) -> None:
        """Pause active jobs, cancel active AI clients and TTS installs, wait for graceful stop, and clean temp dir."""
        threads: list[threading.Thread] = []
        chats_to_cancel: list[object] = []
        with self._lock:
            self._closed = True
            for job in self._jobs.values():
                if job.active:
                    job.pause_event.set()
                    if job.chat_client is not None and not job.chat_cancelled:
                        job.chat_cancelled = True
                        chats_to_cancel.append(job.chat_client)
                    if job.thread is not None and job.thread.ident is not None:
                        threads.append(job.thread)
            for install_job in self._tts_installs.values():
                if install_job.active:
                    install_job.cancel_event.set()
                    if install_job.thread is not None and install_job.thread.ident is not None:
                        threads.append(install_job.thread)
        for client in chats_to_cancel:
            _cancel_chat_client(client)
        deadline = monotonic() + max(0.1, wait_seconds)
        for thread in threads:
            remaining = deadline - monotonic()
            if remaining > 0:
                thread.join(timeout=remaining)
        self.cleanup_pending_deletions()
        self._m4b_store.close()
        self._upload_tmpdir.cleanup()

    def _is_tts_install_active_locked(self, engine: str | None = None) -> bool:
        if engine is not None:
            job = self._tts_installs.get(engine)
            return bool(job is not None and job.active)
        return any(job.active for job in self._tts_installs.values())

    def _has_active_tts_pipeline_locked(self) -> bool:
        for job in self._jobs.values():
            if not job.active:
                continue
            if job.tts_engine or job.mode == "continue" or job.phase in {"assign_voices", "synthesize_audio"}:
                return True
        return False

    def is_tts_install_active(self, engine: str | None = None) -> bool:
        with self._lock:
            return self._is_tts_install_active_locked(engine)

    def _launch_project_job(
        self,
        project_id: str,
        job: _ProjectJob,
        thread: threading.Thread,
    ) -> None:
        """Publish a project job and start its worker thread atomically with rollback on launch failure."""
        project_key = (
            _canonical_project_key(job.owner_project.root)
            if job.owner_project is not None
            else os.path.normcase(str((self.library_dir / project_id).resolve()))
        )
        with self._lock:
            if (
                job.tts_engine
                or job.mode == "continue"
                or job.phase in {"assign_voices", "synthesize_audio"}
            ) and self._is_tts_install_active_locked(job.tts_engine or None):
                with job.owner_lock:
                    job.owner_project = None
                raise WebServiceError(
                    t(
                        "Đang cài đặt bộ đọc cục bộ. Hãy đợi quá trình cài đặt hoàn tất trước khi chạy bước giọng đọc hoặc tạo audio."
                    ),
                    status=409,
                    code="tts_install_in_progress",
                )
            previous_job = self._jobs.get(project_id)
            job.thread = thread
            self._jobs[project_id] = job
            self._write_busy.discard(project_id)
            self._write_busy_keys.discard(project_key)
            try:
                thread.start()
            except BaseException as exc:
                with job.owner_lock:
                    job.closing_owner = True
                    while job.owner_readers > 0:
                        job.owner_drained.wait()
                    job.owner_project = None
                job.status = "error"
                job.thread = None
                if previous_job is not None:
                    self._jobs[project_id] = previous_job
                elif self._jobs.get(project_id) is job:
                    self._jobs.pop(project_id, None)
                raise WebServiceError(
                    t("Không thể khởi chạy luồng xử lý nền: {detail}", detail=exc),
                    status=500,
                    code="job_launch_failed",
                ) from exc

    def create_temp_upload_path(self, safe_filename: str) -> Path:
        """Allocate an isolated temporary directory path for one incoming upload."""
        slot = self.upload_dir / uuid4().hex
        slot.mkdir(parents=True, exist_ok=True)
        return slot / safe_filename

    @staticmethod
    def cleanup_temp_upload(path: Path) -> None:
        shutil.rmtree(path.parent, ignore_errors=True)

    # ------------------------------------------------------------------
    # Project resolution & access control
    # ------------------------------------------------------------------

    def _resolve_project_root(self, project_id: str) -> Path:
        if (
            not project_id
            or project_id.startswith(".")
            or project_id in {".", ".."}
            or not _SAFE_SEGMENT_RE.fullmatch(project_id)
        ):
            raise WebServiceError(
                t("Mã dự án không hợp lệ."),
                status=400,
                code="invalid_project_id",
            )
        raw_candidate = self.library_dir / project_id
        try:
            raw_stat = os.lstat(raw_candidate)
        except FileNotFoundError as exc:
            raise WebServiceError(
                t("Không tìm thấy dự án trong thư viện cục bộ."),
                status=404,
                code="project_not_found",
            ) from exc
        except OSError as exc:
            raise WebServiceError(
                t("Không thể kiểm tra thư mục dự án: {detail}", detail=exc),
                status=400,
                code="invalid_project_id",
            ) from exc

        if _is_reparse_or_symlink(raw_candidate):
            raise WebServiceError(
                t("Không cho phép truy cập liên kết (symlink/junction) hoặc thư mục bí danh."),
                status=403,
                code="forbidden_project",
            )
        if not stat.S_ISDIR(raw_stat.st_mode):
            raise WebServiceError(
                t("Không tìm thấy dự án trong thư viện cục bộ."),
                status=404,
                code="project_not_found",
            )

        candidate = raw_candidate.resolve()
        if candidate.parent != self.library_dir or os.path.normcase(str(candidate)) != os.path.normcase(
            str(raw_candidate)
        ):
            raise WebServiceError(
                t("Mã dự án không phải thư mục con trực tiếp hợp lệ trong thư viện."),
                status=403,
                code="forbidden_project",
            )

        db_path = candidate / "project.db"
        if _is_reparse_or_symlink(db_path):
            raise WebServiceError(
                t("Tệp cơ sở dữ liệu dự án không được phép là liên kết ngoài."),
                status=403,
                code="forbidden_project",
            )
        if not db_path.is_file() or db_path.resolve() != db_path:
            raise WebServiceError(
                t("Không tìm thấy dự án trong thư viện cục bộ."),
                status=404,
                code="project_not_found",
            )
        return candidate

    def _is_project_busy_locked(self, project_id: str, key: str) -> bool:
        if key in self._deleting_keys or key in self._write_busy_keys or project_id in self._write_busy:
            return True
        job = self._jobs.get(project_id)
        if job is not None:
            if job.active:
                return True
            if job.thread is not None and job.thread.is_alive():
                return True
            with job.owner_lock:
                if job.owner_project is not None:
                    return True
        for other_id, other_job in self._jobs.items():
            if other_id == project_id:
                continue
            other_key = os.path.normcase(str((self.library_dir / other_id).resolve()))
            if other_key != key:
                continue
            if other_job.active or (other_job.thread is not None and other_job.thread.is_alive()):
                return True
            with other_job.owner_lock:
                if other_job.owner_project is not None:
                    return True
        return False

    @contextmanager
    def _project_read_lease(self, root: Path) -> Generator[None, None, None]:
        key = _canonical_project_key(root)
        with self._lock:
            if key in self._deleting_keys:
                raise WebServiceError(
                    t("Dự án đang được xóa. Không thể truy cập trong lúc thao tác đang diễn ra."),
                    status=409,
                    code="project_busy",
                )
            self._active_readers[key] = self._active_readers.get(key, 0) + 1
        try:
            yield
        finally:
            with self._lock:
                remaining = self._active_readers.get(key, 0) - 1
                if remaining <= 0:
                    self._active_readers.pop(key, None)
                    self._readers_drained.notify_all()
                else:
                    self._active_readers[key] = remaining

    @contextmanager
    def _readonly_project(self, project_id: str, root: Path) -> Generator[Project, None, None]:
        with self._project_read_lease(root):
            borrowed_job: _ProjectJob | None = None
            handle: Project | None = None
            with self._lock:
                job = self._jobs.get(project_id)
            if job is not None:
                with job.owner_lock:
                    if job.owner_project is not None and not job.closing_owner:
                        try:
                            handle = job.owner_project.open_read_only()
                        except ValueError:
                            handle = None
                        else:
                            job.owner_readers += 1
                            borrowed_job = job
            if handle is None:
                handle = _open_standalone_readonly(root)
            try:
                yield handle
            finally:
                try:
                    handle.close()
                finally:
                    if borrowed_job is not None:
                        with borrowed_job.owner_lock:
                            borrowed_job.owner_readers = max(0, borrowed_job.owner_readers - 1)
                            if borrowed_job.owner_readers == 0:
                                borrowed_job.owner_drained.notify_all()

    @contextmanager
    def _exclusive_write(self, project_id: str) -> Generator[None, None, None]:
        key = os.path.normcase(str((self.library_dir / project_id).resolve()))
        with self._lock:
            if self._is_project_busy_locked(project_id, key):
                raise WebServiceError(
                    t(
                        "Dự án đang có một tác vụ ghi, xử lý nền hoặc đang được xóa. Hãy đợi hoàn tất hoặc bấm Tạm dừng trước."
                    ),
                    status=409,
                    code="project_busy",
                )
            self._write_busy.add(project_id)
            self._write_busy_keys.add(key)
        try:
            yield
        finally:
            with self._lock:
                self._write_busy.discard(project_id)
                self._write_busy_keys.discard(key)

    def _open_writable_project(self, root: Path) -> Project:
        try:
            return Project(root, create=False)
        except ValueError as exc:
            message = str(exc)
            if "cửa sổ khác" in message:
                raise WebServiceError(
                    t(
                        "Dự án đang được một tiến trình StoryAudiobook khác giữ khóa ghi. "
                        "Hãy đóng tiến trình kia hoặc đợi tác vụ hoàn tất trước khi chạy hoặc thay đổi."
                    ),
                    status=409,
                    code="project_locked",
                    details={"locked": True},
                ) from exc
            raise WebServiceError(
                localize_known_core_error(message),
                status=400,
                code="project_open_error",
            ) from exc
        except (OSError, sqlite3.Error) as exc:
            raise WebServiceError(
                t("Không mở được cơ sở dữ liệu dự án: {detail}", detail=exc),
                status=500,
                code="database_error",
            ) from exc

    # ------------------------------------------------------------------
    # Global status, usage, and library listing
    # ------------------------------------------------------------------

    def get_status(self) -> dict[str, Any]:
        defaults = MachineDefaults(self.machine)
        report = evaluate_web_readiness(
            defaults,
            self.machine,
            self._installed_tts_fn,
            omni_voice_dir=self.omni_voice_dir,
            which_fn=self._which_fn,
        )
        return {
            "readiness": serialize_readiness(report),
            "usage": self.get_usage_summary(),
            "max_upload_mb": round(self.max_upload_bytes / (1024 * 1024), 1),
            "allowed_formats": sorted(ALLOWED_UPLOAD_SUFFIXES),
            "projects_count": len(self._discover_project_roots()),
        }

    def get_usage_summary(self) -> dict[str, Any]:
        if not self.usage_path.is_file():
            return {
                "incoming": 0,
                "outgoing": 0,
                "total": 0,
                "missing": 0,
                "rows": [],
            }
        try:
            incoming, outgoing, missing = usage_totals(self.usage_path)
            rows = usage_rows(self.usage_path)
        except (OSError, sqlite3.Error):
            return {
                "incoming": 0,
                "outgoing": 0,
                "total": 0,
                "missing": 0,
                "rows": [],
                "error": t("Không đọc được bộ đếm token cục bộ."),
            }
        return {
            "incoming": incoming,
            "outgoing": outgoing,
            "total": incoming + outgoing,
            "missing": missing,
            "rows": [
                {
                    "kind": row.kind,
                    "requests": row.requests,
                    "incoming": row.incoming,
                    "outgoing": row.outgoing,
                    "total": row.incoming + row.outgoing,
                    "missing": row.missing,
                }
                for row in rows
            ],
        }

    def get_usage_runs(self, *, offset: int, limit: int, productions: bool = False) -> dict[str, Any]:
        try:
            return list_usage_runs(self.usage_path, offset=offset, limit=limit, productions=productions)
        except (OSError, sqlite3.Error) as exc:
            raise WebServiceError(t("Không đọc được bộ đếm token cục bộ."), status=500, code="usage_error") from exc

    def get_usage_run(self, job_id: str, *, production: bool = False) -> dict[str, Any]:
        try:
            detail = usage_run_detail(self.usage_path, job_id, production=production)
        except (OSError, sqlite3.Error, ValueError) as exc:
            raise WebServiceError(t("Không đọc được bộ đếm token cục bộ."), status=500, code="usage_error") from exc
        if detail is None:
            raise WebServiceError(t("Không tìm thấy lần chạy này."), status=404, code="usage_run_not_found")
        return detail

    def get_settings(self, *, project_id: str | None = None) -> dict[str, Any]:
        """Return editable global/project settings without ever exposing API secrets."""
        defaults = MachineDefaults(self.machine)
        global_ai = serialize_ai_settings(defaults, get_secret_fn=self._get_secret)
        engine, profiles, installed, auto_detected = read_tts_profiles(
            self.machine,
            self._installed_tts_fn,
            omni_voice_dir=self.omni_voice_dir,
        )

        scope = "global"
        project_info: dict[str, Any] | None = None
        active_ai = dict(global_ai)
        readiness_source: Any = defaults

        if project_id:
            root = self._resolve_project_root(project_id)
            try:
                with self._readonly_project(project_id, root) as project:
                    eff = self._effective_project_settings(project)
                    active_ai = serialize_ai_settings(eff, get_secret_fn=self._get_secret)
                    cfg = self._chat_config_for(project)
                    with self._lock:
                        job = self._jobs.get(project_id)
                        job_active = bool(job is not None and job.active)
                    project_info = {
                        "id": project_id,
                        "title": project_library.project_display_title(project),
                        "active_run_number": self._project_bound_run_number(project),
                        "ai_source": eff.ai_source,
                        "consent_granted": bool(cfg is not None and project.has_consent(cfg.base_url)),
                        "consent_endpoint": cfg.base_url if cfg is not None else "",
                        "job_active": job_active,
                    }
                    readiness_report = evaluate_web_readiness(
                        eff,
                        self.machine,
                        self._installed_tts_fn,
                        omni_voice_dir=self.omni_voice_dir,
                        which_fn=self._which_fn,
                    )
                    scope = "project"
            except WebServiceError:
                raise
            except (OSError, sqlite3.Error, ValueError) as exc:
                raise WebServiceError(
                    t("Không đọc được cài đặt của dự án: {detail}", detail=exc),
                    status=400,
                    code="project_read_error",
                ) from exc
        else:
            readiness_report = evaluate_web_readiness(
                readiness_source,
                self.machine,
                self._installed_tts_fn,
                omni_voice_dir=self.omni_voice_dir,
                which_fn=self._which_fn,
            )

        install_by_engine = {
            eng: self.get_tts_install_status(engine=eng)
            for eng in TTS_ENGINES
        }
        return {
            "settings_storage": "library_json" if isinstance(self.machine, JsonMachineSettings) else "custom",
            "migrated_from_legacy": bool(getattr(self.machine, "migrated_from_legacy", False)),
            "scope": scope,
            "project": project_info,
            "ai": active_ai,
            "global_ai": global_ai,
            "tts": {
                "engine": engine,
                "auto_detected": auto_detected,
                "profiles": profiles,
                "installed": installed,
                "guidance": tts_engine_guidance(),
                "install": install_by_engine[engine],
                "installs": install_by_engine,
            },
            "ffmpeg": serialize_ffmpeg_status(readiness_report, which_fn=self._which_fn),
            "readiness": serialize_readiness(readiness_report),
            "usage": self.get_usage_summary(),
            "constraints": {
                "valid_modes": list(VALID_MODES),
                "valid_reasoning_efforts": list(VALID_REASONING_EFFORTS),
                "valid_engines": list(TTS_ENGINES),
                "valid_devices": list(TTS_DEVICES),
                "chapter_concurrency_min": 1,
                "chapter_concurrency_max": 8,
            },
        }

    def save_settings(self, payload: dict[str, Any]) -> dict[str, Any]:
        """Validate and persist web settings across global/project scopes and Credential Manager."""
        raw_scope = payload.get("scope", "global")
        scope = str(raw_scope).strip().lower() if isinstance(raw_scope, str) else ""
        if scope not in {"global", "project"}:
            raise WebServiceError(
                t("Phạm vi cài đặt không hợp lệ (chỉ chấp nhận 'global' hoặc 'project')."),
                status=400,
                code="invalid_scope",
            )
        raw_pid = payload.get("project_id")
        project_id = raw_pid.strip() if isinstance(raw_pid, str) and raw_pid.strip() else None
        if scope == "project" and project_id is None:
            raise WebServiceError(
                t("Thiếu mã dự án khi lưu cấu hình riêng cho dự án."),
                status=400,
                code="missing_project_id",
            )
        expected_run = parse_optional_expected_run(payload)
        also_save_global = payload.get("also_save_global") is True

        raw_ai = payload.get("ai")
        raw_tts = payload.get("tts")
        if raw_ai is None and raw_tts is None:
            raise WebServiceError(
                t("Không có mục cấu hình nào được gửi để lưu."),
                status=400,
                code="empty_settings",
            )
        if raw_ai is not None and not is_dict(raw_ai):
            raise WebServiceError(t("Dữ liệu cấu hình AI không hợp lệ."), status=400, code="invalid_settings")
        if raw_tts is not None and not is_dict(raw_tts):
            raise WebServiceError(t("Dữ liệu cấu hình bộ giọng đọc không hợp lệ."), status=400, code="invalid_settings")

        try:
            validated_ai = validate_ai_payload(raw_ai) if raw_ai is not None else None
            if raw_tts is not None:
                with self._tts_config_lock:
                    with self._lock:
                        if self._is_tts_install_active_locked():
                            raise WebServiceError(
                                t(
                                    "Đang cài đặt bộ đọc cục bộ. Hãy đợi quá trình cài đặt hoàn tất trước khi thay đổi cài đặt bộ đọc."
                                ),
                                status=409,
                                code="tts_install_in_progress",
                            )
                    validate_tts_payload(
                        raw_tts,
                        machine=self.machine,
                        installed_tts_fn=self._installed_tts_fn,
                        omni_voice_dir=self.omni_voice_dir,
                    )
        except SettingsValidationError as exc:
            raise WebServiceError(
                exc.message,
                status=400,
                code=exc.code,
                details={"field": exc.field} if exc.field else None,
            ) from exc

        consent_required_for_project = False
        machine_updates: dict[str, str] = {}

        if scope == "project" and (validated_ai is not None or expected_run is not None):
            assert project_id is not None
            root = self._resolve_project_root(project_id)
            with self._exclusive_write(project_id):
                project = self._open_writable_project(root)
                try:
                    if expected_run is not None:
                        _assert_expected_run(project, expected_run)
                    if validated_ai is not None:
                        ai_settings = validated_ai.to_settings_dict()
                        with project.script_transaction():
                            for key, value in ai_settings.items():
                                project.set_setting(key, value)
                            if validated_ai.base_url:
                                try:
                                    if validated_ai.clear_api_key:
                                        self._set_secret(validated_ai.base_url, "")
                                    elif validated_ai.api_key:
                                        self._set_secret(validated_ai.base_url, validated_ai.api_key)
                                except (ValueError, ChatError) as exc:
                                    raise WebServiceError(
                                        t(
                                            "Không lưu được khóa API vào Windows Credential Manager: {detail}",
                                            detail=exc,
                                        ),
                                        status=500,
                                        code="credential_error",
                                    ) from exc
                        consent_required_for_project = bool(
                            validated_ai.base_url and not project.has_consent(validated_ai.base_url)
                        )
                finally:
                    project.close()
            if validated_ai is not None and also_save_global:
                for key, value in validated_ai.to_settings_dict().items():
                    machine_updates[f"quick/{key}"] = value
        elif validated_ai is not None:
            if validated_ai.base_url:
                try:
                    if validated_ai.clear_api_key:
                        self._set_secret(validated_ai.base_url, "")
                    elif validated_ai.api_key:
                        self._set_secret(validated_ai.base_url, validated_ai.api_key)
                except (ValueError, ChatError) as exc:
                    raise WebServiceError(
                        t("Không lưu được khóa API vào Windows Credential Manager: {detail}", detail=exc),
                        status=500,
                        code="credential_error",
                    ) from exc
            for key, value in validated_ai.to_settings_dict().items():
                machine_updates[f"quick/{key}"] = value

        with self._tts_config_lock:
            if raw_tts is not None:
                with self._lock:
                    if self._is_tts_install_active_locked():
                        raise WebServiceError(
                            t(
                                "Đang cài đặt bộ đọc cục bộ. Hãy đợi quá trình cài đặt hoàn tất trước khi thay đổi cài đặt bộ đọc."
                            ),
                            status=409,
                            code="tts_install_in_progress",
                        )
                try:
                    validated_tts = validate_tts_payload(
                        raw_tts,
                        machine=self.machine,
                        installed_tts_fn=self._installed_tts_fn,
                        omni_voice_dir=self.omni_voice_dir,
                    )
                except SettingsValidationError as exc:
                    raise WebServiceError(
                        exc.message,
                        status=400,
                        code=exc.code,
                        details={"field": exc.field} if exc.field else None,
                    ) from exc
                machine_updates.update(validated_tts.to_machine_updates())

            if machine_updates:
                try:
                    update_machine_settings(self.machine, machine_updates)
                except (OSError, ValueError, TypeError) as exc:
                    raise WebServiceError(
                        t("Không lưu được tệp cấu hình máy web: {detail}", detail=exc),
                        status=500,
                        code="settings_write_error",
                    ) from exc

        result = self.get_settings(project_id=project_id)
        result["saved"] = True
        result["consent_required_for_project"] = consent_required_for_project
        return result

    def detect_voice_bundle(self, payload: dict[str, Any]) -> dict[str, Any]:
        folder = payload.get("folder")
        preferred_engine = payload.get("preferred_engine")
        try:
            return detect_voice_bundle_payload(
                folder if isinstance(folder, str) else "",
                preferred_engine=preferred_engine if isinstance(preferred_engine, str) else "",
            )
        except SettingsValidationError as exc:
            raise WebServiceError(
                exc.message,
                status=400,
                code=exc.code,
                details={"field": exc.field} if exc.field else None,
            ) from exc

    def probe_ai_settings(self, payload: dict[str, Any]) -> dict[str, Any]:
        """Explicit user-triggered AI connectivity probe (sends no book content)."""
        try:
            validated = validate_ai_payload(payload, require_configured=True)
        except SettingsValidationError as exc:
            raise WebServiceError(
                exc.message,
                status=400,
                code=exc.code,
                details={"field": exc.field} if exc.field else None,
            ) from exc
        cfg = validated.chat_config()
        assert cfg is not None
        usage_run = UsageRun(self.usage_path, uuid4().hex[:16], 'probe', 'probe')
        usage_run.start(model=cfg.model, reasoning_effort=cfg.reasoning_effort,
                        response_mode=cfg.mode, streaming=cfg.streaming)
        usage_run.begin_phase('probe')
        outcome = 'error'
        try:
            secret = "" if validated.clear_api_key else (validated.api_key or self._get_secret(cfg.base_url))
            client = self._build_chat_client(cfg, api_key=secret, timeout=AI_PROBE_TIMEOUT_SECONDS, usage_run=usage_run)
            client.probe()
            outcome = 'completed'
        except (ValueError, ChatError) as exc:
            raise WebServiceError(
                t("Kiểm tra kết nối AI thất bại: {detail}", detail=exc),
                status=502,
                code="ai_probe_failed",
            ) from exc
        finally:
            usage_run.finish(outcome)

        sig = chat_signature(cfg.base_url, cfg.model, cfg.mode, cfg.streaming, cfg.reasoning_effort)
        try:
            update_machine_settings(self.machine, {"readiness/chat_verified": sig})
        except (OSError, ValueError, TypeError):
            pass

        raw_pid = payload.get("project_id")
        project_id = raw_pid.strip() if isinstance(raw_pid, str) and raw_pid.strip() else None
        status_snapshot = self.get_settings(project_id=project_id) if project_id else self.get_settings()
        return {
            "ok": True,
            "message": t(
                "Kết nối AI thành công tới {base_url} ({model}); "
                "máy chủ trả dữ liệu có cấu trúc (không gửi nội dung sách).",
                base_url=cfg.base_url,
                model=cfg.model,
            ),
            "readiness": status_snapshot["readiness"],
            "usage": status_snapshot["usage"],
        }

    def probe_tts_settings(self, payload: dict[str, Any]) -> dict[str, Any]:
        """Explicit user-triggered local TTS probe with bounded timeout and process cleanup."""
        try:
            tts_cfg = validate_tts_probe_payload(payload, omni_voice_dir=self.omni_voice_dir)
        except SettingsValidationError as exc:
            raise WebServiceError(
                exc.message,
                status=400,
                code=exc.code,
                details={"field": exc.field} if exc.field else None,
            ) from exc

        with self._lock:
            if self._is_tts_install_active_locked(tts_cfg.engine):
                raise WebServiceError(
                    t("Đang cài đặt bộ đọc cục bộ này. Hãy đợi cài đặt hoàn tất trước khi kiểm tra bộ đọc."),
                    status=409,
                    code="tts_install_in_progress",
                )

        probe_fn = self._tts_probe_fn or probe_tts_local
        try:
            probe_result = probe_fn(
                tts_cfg,
                voice_cache_path=self.voice_cache_path,
                timeout=TTS_PROBE_TIMEOUT_SECONDS,
            )
        except (ValueError, RuntimeError, OSError, TimeoutError) as exc:
            raise WebServiceError(
                t("Kiểm tra bộ đọc thất bại: {detail}", detail=localize_known_core_error(str(exc))),
                status=422,
                code="tts_probe_failed",
            ) from exc

        if probe_result.get("verified") is True:
            sig = tts_signature(
                tts_cfg.engine,
                str(tts_cfg.python),
                str(tts_cfg.model),
                tts_cfg.device,
                str(tts_cfg.hf_cache) if tts_cfg.hf_cache is not None else "",
            )
            try:
                update_machine_settings(self.machine, {"readiness/tts_verified": sig})
            except (OSError, ValueError, TypeError):
                pass

        raw_pid = payload.get("project_id")
        project_id = raw_pid.strip() if isinstance(raw_pid, str) and raw_pid.strip() else None
        status_snapshot = self.get_settings(project_id=project_id) if project_id else self.get_settings()
        raw_probe_msg = probe_result.get("message")
        probe_msg = (
            localize_known_core_error(str(raw_probe_msg))
            if raw_probe_msg is not None
            else t("Kiểm tra bộ đọc thành công.")
        )
        return {
            "ok": bool(probe_result.get("ok", True)),
            "verified": bool(probe_result.get("verified", False)),
            "voice_count": int(probe_result.get("voice_count", 0)),
            "sample_voice_label": str(probe_result.get("sample_voice_label", "")),
            "message": probe_msg,
            "readiness": status_snapshot["readiness"],
        }

    def probe_ffmpeg_settings(self, *, project_id: str | None = None) -> dict[str, Any]:
        """Explicit user-triggered FFmpeg PATH + libmp3lame probe with bounded timeout."""
        probe_fn = self._ffmpeg_probe_fn or probe_ffmpeg_mp3
        ok, resolved, message = probe_fn(timeout=FFMPEG_PROBE_TIMEOUT_SECONDS)
        sig = ffmpeg_signature(resolved) if resolved else ""
        updates: dict[str, str] = {}
        if ok and sig:
            updates["readiness/ffmpeg_verified"] = sig
            updates["readiness/ffmpeg_failed"] = ""
        elif sig:
            updates["readiness/ffmpeg_failed"] = sig
            if str(self.machine.value("readiness/ffmpeg_verified", "") or "") == sig:
                updates["readiness/ffmpeg_verified"] = ""
        if updates:
            try:
                update_machine_settings(self.machine, updates)
            except (OSError, ValueError, TypeError):
                pass

        status_snapshot = self.get_settings(project_id=project_id) if project_id else self.get_settings()
        return {
            "ok": bool(ok),
            "found": bool(resolved),
            "message": localize_ffmpeg_probe_message(message),
            "ffmpeg": status_snapshot["ffmpeg"],
            "readiness": status_snapshot["readiness"],
        }

    # ------------------------------------------------------------------
    # Public local TTS voice catalog discovery & OmniVoice presets
    # ------------------------------------------------------------------

    def resolve_engine_tts_config(self, engine: str) -> TtsConfig:
        """Build a validated TtsConfig for a specific engine's effective profile without saving settings."""
        target_engine = self._validate_tts_engine_name(engine, allow_none=False)
        with self._tts_config_lock:
            profile = resolve_engine_tts_profile(
                self.machine, self._installed_tts_fn, target_engine
            )
        return build_tts_config_from_profile(
            target_engine,
            profile,
            omni_voice_dir=self.omni_voice_dir,
        )

    def discover_engine_voices(
        self,
        *,
        engine: str | None = None,
        language: str | None = None,
    ) -> tuple[str, list[Voice]]:
        """Discover local voice metadata for an engine without spawning a worker, loading models, or writing settings."""
        target_engine = self._validate_tts_engine_name(engine, allow_none=True)
        clean_lang: str | None = None
        if language is not None:
            stripped = language.strip()
            if any(ord(ch) < 32 or ord(ch) == 127 for ch in stripped):
                raise WebServiceError(
                    t("Mã ngôn ngữ không hợp lệ."),
                    status=400,
                    code="invalid_language",
                )
            clean_lang = stripped or None

        if target_engine == "omnivoice":
            discovered = discover_voice_catalog(
                "omnivoice",
                voice_dir=self.omni_voice_dir,
                language=clean_lang,
            )
            return target_engine, [
                v for v in (discovered or []) if clean_lang is None or v.supports_language(clean_lang)
            ]

        with self._tts_config_lock:
            profile = resolve_engine_tts_profile(
                self.machine, self._installed_tts_fn, target_engine
            )
        python_str = profile.get("python", "").strip()
        model_str = profile.get("model", "").strip()
        py_path = Path(python_str).expanduser() if python_str else None
        model_path = Path(model_str).expanduser() if model_str else None
        discovered = discover_voice_catalog(
            target_engine,
            python=py_path,
            model=model_path,
            language=clean_lang,
        )
        if discovered is not None:
            return target_engine, discovered

        # Compatible existing disk catalog fallback when no authoritative local manifest exists.
        try:
            tts_cfg = self.resolve_engine_tts_config(target_engine)
        except (ValueError, OSError):
            return target_engine, []
        cached = load_cached_voices(self.voice_cache_path, tts_cfg, clean_lang)
        return target_engine, list(cached) if cached is not None else []

    def list_tts_voices(
        self,
        *,
        engine: str | None = None,
        language: str | None = None,
    ) -> dict[str, Any]:
        """Return public unique selectable voices for an engine ({engine, voices, count}) with zero local paths."""
        target_engine, catalog = self.discover_engine_voices(engine=engine, language=language)
        public: list[dict[str, Any]] = []
        seen_ids: set[str] = set()
        for voice in base_voices(catalog):
            if voice.id in seen_ids:
                continue
            seen_ids.add(voice.id)
            item: dict[str, Any] = {
                "id": voice.id,
                "label": voice.label,
                "language": voice.language,
            }
            if target_engine == "omnivoice":
                item["supported_languages"] = effective_omni_supported_languages(
                    voice.supported_languages,
                    fallback_language=voice.language,
                )
            public.append(item)
        return {
            "engine": target_engine,
            "voices": public,
            "count": len(public),
        }

    @contextmanager
    def omni_voices_guard(self) -> Generator[None, None, None]:
        """Serialize OmniVoice preset CRUD against concurrent OmniVoice assignment/whitelist/job launches."""
        with self._omni_voices_lock:
            yield

    def register_omni_voice_change_listener(self, callback: Callable[[str | None], None]) -> None:
        """Register a callback invoked after an OmniVoice preset is edited or deleted."""
        with self._lock:
            if callback not in self._omni_voice_change_listeners:
                self._omni_voice_change_listeners.append(callback)

    def _notify_omni_voice_changed(self, voice_id: str | None) -> None:
        with self._lock:
            self._omni_catalog_availability_cache.clear()
            listeners = list(self._omni_voice_change_listeners)
        for cb in listeners:
            try:
                cb(voice_id)
            except Exception:  # noqa: BLE001
                pass

    def _active_omni_job_projects(self) -> list[str]:
        """Return project IDs with an active background job using (or able to use) OmniVoice."""
        with self._lock:
            jobs_snapshot = list(self._jobs.items())
        active_projects: list[str] = []
        effective_engine: str | None = None
        for pid, job in jobs_snapshot:
            is_live = job.active or (job.thread is not None and job.thread.is_alive())
            if not is_live:
                with job.owner_lock:
                    is_live = job.owner_project is not None
            if not is_live:
                continue
            if job.tts_engine == "omnivoice":
                active_projects.append(pid)
                continue
            if job.tts_engine:
                continue
            if job.mode in {"continue", "from_phase", "rerun_all"} or job.phase in {"assign_voices", "synthesize_audio"}:
                if effective_engine is None:
                    try:
                        effective_engine = self._effective_engine()
                    except Exception:  # noqa: BLE001
                        effective_engine = "omnivoice"
                if effective_engine == "omnivoice":
                    active_projects.append(pid)
        return active_projects

    def _assert_no_active_omni_job(self) -> None:
        active_projects = self._active_omni_job_projects()
        if active_projects:
            raise WebServiceError(
                t(
                    "Không thể chỉnh sửa hoặc xóa giọng OmniVoice khi đang có tác vụ nền sử dụng OmniVoice. "
                    "Hãy tạm dừng hoặc đợi tác vụ hoàn tất trước."
                ),
                status=409,
                code="voice_in_use",
                details={"active_projects": active_projects},
            )

    def _find_omni_voice_references(self, target_ids: set[str]) -> tuple[list[dict[str, Any]], bool]:
        """Scan all real library projects and saved runs strictly read-only for OmniVoice references."""
        # Discovery hides projects being deleted, including ones that may roll back.
        with self._lock:
            if self._deleting_keys:
                return [], True
        referenced: list[dict[str, Any]] = []
        has_unverifiable = False
        for root in self._discover_project_roots():
            project_id = root.name
            try:
                with self._project_read_lease(root):
                    if not (root / "project.db").is_file():
                        continue
                    try:
                        title = project_library.display_title(root)
                    except (OSError, sqlite3.Error, ValueError):
                        title = project_id

                    reasons: list[str] = []
                    matched_runs: list[int] = []
                    project_unverifiable = False
                    try:
                        active_run, run_numbers = _read_project_run_numbers_readonly(root)
                    except (OSError, sqlite3.Error, ValueError):
                        project_unverifiable = True
                        run_numbers = []
                        active_run = 1

                    for run_num in run_numbers:
                        try:
                            if run_num == active_run:
                                with self._readonly_project(project_id, root) as project:
                                    run_reasons = _db_references_omni_voice(project.db, target_ids)
                            else:
                                db_path, _ = project_runs.run_paths(root, run_num)
                                if not db_path.is_file():
                                    continue
                                with closing(
                                    sqlite3.connect(
                                        db_path.as_uri() + "?mode=ro&cache=private",
                                        uri=True,
                                        timeout=0.2,
                                    )
                                ) as run_db:
                                    run_db.execute("PRAGMA query_only = ON")
                                    run_reasons = _db_references_omni_voice(run_db, target_ids)
                        except WebServiceError as exc:
                            if exc.code in {"project_busy", "project_not_found"}:
                                raise
                            project_unverifiable = True
                            continue
                        except (OSError, sqlite3.Error, ValueError):
                            project_unverifiable = True
                            continue

                        if run_reasons:
                            matched_runs.append(run_num)
                            for r in run_reasons:
                                if r not in reasons:
                                    reasons.append(r)

                    if project_unverifiable:
                        has_unverifiable = True
                        if "unverifiable" not in reasons:
                            reasons.append("unverifiable")
                    if reasons:
                        referenced.append(
                            {
                                "project_id": project_id,
                                "title": title,
                                "runs": matched_runs,
                                "reasons": reasons,
                            }
                        )
            except WebServiceError as exc:
                if exc.code in {"project_busy", "project_not_found"}:
                    continue
                raise
        return referenced, has_unverifiable

    def list_omnivoice_voices(self, *, language: str | None = None) -> dict[str, Any]:
        """Return public unique neutral/base OmniVoice voices in the library without paths or model loading."""
        voices = list_public_omni_voices(self.omni_voice_dir, language=language)
        return {
            "voices": voices,
            "count": len(voices),
        }

    def get_omnivoice_voice(self, voice_id: str) -> dict[str, Any]:
        """Return read-only detail for one OmniVoice preset without model work or disk mutation."""
        try:
            detail = get_omni_voice_preset_detail(self.omni_voice_dir, voice_id)
        except OmniUploadError as exc:
            raise WebServiceError(
                exc.message,
                status=exc.status,
                code=exc.code,
                details=exc.details,
            ) from exc
        return {
            "voice": detail,
        }

    def upload_omnivoice_voice(
        self,
        *,
        name: str,
        raw_samples: Mapping[str, bytes | Sequence[bytes]],
        language: str | None = None,
        supported_languages: Sequence[str] | str | None = None,
    ) -> dict[str, Any]:
        """Validate uploaded emotion audio samples in isolated staging and publish a grouped OmniVoice preset."""
        try:
            voice, count = create_omni_voice_preset(
                self.omni_voice_dir,
                self.upload_dir,
                name,
                raw_samples,
                which_fn=self._which_fn,
                lock=self._omni_voices_lock,
                language=language,
                supported_languages=supported_languages,
            )
        except OmniUploadError as exc:
            raise WebServiceError(
                exc.message,
                status=exc.status,
                code=exc.code,
                details=exc.details,
            ) from exc
        with self._lock:
            self._omni_catalog_availability_cache.clear()
        return {
            "voice": voice,
            "count": count,
        }

    def update_omnivoice_voice(
        self,
        voice_id: str,
        *,
        patch: OmniPatchPayload,
    ) -> dict[str, Any]:
        """Update one OmniVoice preset atomically while protecting active OmniVoice jobs and invalidating previews."""

        def _before_commit(_clean_id: str) -> None:
            self._assert_no_active_omni_job()

        try:
            detail, count = update_omni_voice_preset(
                self.omni_voice_dir,
                self.upload_dir,
                voice_id,
                patch,
                which_fn=self._which_fn,
                lock=self._omni_voices_lock,
                before_commit=_before_commit,
            )
        except OmniUploadError as exc:
            raise WebServiceError(
                exc.message,
                status=exc.status,
                code=exc.code,
                details=exc.details,
            ) from exc
        self._notify_omni_voice_changed(detail["id"])
        return {
            "voice": detail,
            "count": count,
        }

    def delete_omnivoice_voice(
        self,
        voice_id: str,
        *,
        expected_revision: str,
    ) -> dict[str, Any]:
        """Safely delete one OmniVoice preset after verifying revision, active jobs, and all library references."""

        def _before_delete(_clean_id: str, related_ids: set[str]) -> None:
            self._assert_no_active_omni_job()
            referenced, has_unverifiable = self._find_omni_voice_references(related_ids)
            if not referenced and not has_unverifiable:
                return
            concrete = [item for item in referenced if "unverifiable" not in item["reasons"]]
            if concrete:
                labels = ", ".join(str(item["title"]) for item in concrete[:5])
                if len(concrete) > 5:
                    labels = f"{labels} (+{len(concrete) - 5})"
                raise WebServiceError(
                    t(
                        "Không thể xóa giọng OmniVoice vì đang được sử dụng trong dự án: {projects}. "
                        "Hãy đổi giọng hoặc gỡ khỏi danh sách cho phép trước.",
                        projects=labels,
                    ),
                    status=409,
                    code="voice_in_use",
                    details={"projects": referenced},
                )
            raise WebServiceError(
                t(
                    "Không thể xóa giọng OmniVoice vì không thể xác minh toàn bộ dự án đang dùng giọng này. "
                    "Hãy kiểm tra lại thư viện rồi thử lại."
                ),
                status=409,
                code="voice_in_use",
                details={"projects": referenced},
            )

        try:
            deleted_id, count = delete_omni_voice_preset(
                self.omni_voice_dir,
                voice_id,
                expected_revision=expected_revision,
                lock=self._omni_voices_lock,
                before_delete=_before_delete,
            )
        except OmniUploadError as exc:
            raise WebServiceError(
                exc.message,
                status=exc.status,
                code=exc.code,
                details=exc.details,
            ) from exc
        self._notify_omni_voice_changed(deleted_id)
        return {
            "id": deleted_id,
            "count": count,
        }

    # ------------------------------------------------------------------
    # One-click local TTS model installation
    # ------------------------------------------------------------------

    def _describe_tts_install(
        self,
        engine: str,
        *,
        profile: dict[str, str],
        device: str | None = None,
        target_language: str | None = None,
    ) -> dict[str, Any]:
        describe_fn: Callable[..., Mapping[str, Any]] = (
            self._tts_describe_install_fn
            if self._tts_describe_install_fn is not None
            else describe_tts_install
        )
        effective_profile = dict(profile)
        if device is not None and device in TTS_DEVICES:
            effective_profile["device"] = device
        kwargs: dict[str, Any] = {"profile": effective_profile}
        if device is not None and _accepts_kwarg(describe_fn, "device"):
            kwargs["device"] = device
        if _accepts_kwarg(describe_fn, "voice_dir"):
            kwargs["voice_dir"] = self.omni_voice_dir
        if target_language is not None and _accepts_kwarg(describe_fn, "target_language"):
            kwargs["target_language"] = target_language
        raw = describe_fn(engine, **kwargs)
        if not is_dict(raw):
            raise RuntimeError(t("Hàm kiểm tra cài đặt bộ đọc trả dữ liệu không hợp lệ."))
        return {
            "available": bool(raw.get("available", False)),
            "needed": bool(raw.get("needed", True)),
            "reason": str(raw.get("reason", "") or "").strip(),
            "estimated_bytes": _normalize_optional_bytes(raw.get("estimated_bytes")),
        }

    def _install_tts_engine(
        self,
        engine: str,
        *,
        root: Path,
        existing: dict[str, str],
        device: str,
        voice_dir: Path,
        progress: Callable[[str, int, int | None], None],
        cancelled: Callable[[], bool],
    ) -> dict[str, str]:
        install_fn: _TtsInstallFn = (
            self._tts_install_fn if self._tts_install_fn is not None else install_tts_engine
        )
        return install_fn(
            engine,
            root=root,
            existing=existing,
            device=device,
            voice_dir=voice_dir,
            progress=progress,
            cancelled=cancelled,
        )

    def _validate_tts_engine_name(self, raw_engine: object, *, allow_none: bool) -> str:
        if raw_engine is None:
            if allow_none:
                with self._tts_config_lock:
                    return self._effective_engine()
            raise WebServiceError(
                t("Thiếu tên bộ đọc TTS cần cài đặt ('vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic')."),
                status=400,
                code="invalid_engine",
            )
        if not isinstance(raw_engine, str):
            raise WebServiceError(
                t("Tên bộ đọc TTS phải là chuỗi ký tự ('vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic')."),
                status=400,
                code="invalid_engine",
            )
        cleaned = raw_engine.strip().lower()
        if not cleaned:
            if allow_none:
                with self._tts_config_lock:
                    return self._effective_engine()
            raise WebServiceError(
                t("Thiếu tên bộ đọc TTS cần cài đặt ('vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic')."),
                status=400,
                code="invalid_engine",
            )
        if cleaned not in TTS_ENGINES:
            raise WebServiceError(
                t("Bộ đọc TTS không hợp lệ (chỉ chấp nhận 'vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic')."),
                status=400,
                code="invalid_engine",
            )
        return cleaned

    def _is_selected_tts_engine_locked(self, engine: str) -> bool:
        if self.machine.contains("tts/engine"):
            saved = str(self.machine.value("tts/engine", "") or "").strip()
            return saved == engine
        effective_engine, _, _ = resolve_tts_config_engine(
            self.machine, self._installed_tts_fn, self.omni_voice_dir
        )
        return effective_engine == engine

    def get_tts_install_status(
        self,
        *,
        engine: str | None = None,
        target_language: str | None = None,
    ) -> dict[str, Any]:
        """Cheap, read-only, network-free status for a single TTS engine (never starts an install)."""
        target_engine = self._validate_tts_engine_name(engine, allow_none=True)
        with self._lock:
            active_job = self._tts_installs.get(target_engine)
            if active_job is not None and active_job.active:
                return active_job.to_dict()

        with self._tts_config_lock:
            profile = resolve_engine_tts_profile(
                self.machine, self._installed_tts_fn, target_engine
            )
            verified_sig = str(self.machine.value("readiness/tts_verified", "") or "").strip()
        profile_sig = tts_signature(
            target_engine,
            profile.get("python", ""),
            profile.get("model", ""),
            profile.get("device", "cpu"),
            profile.get("hf_cache", ""),
        )
        probed_verified = bool(verified_sig and verified_sig == profile_sig)
        try:
            desc = self._describe_tts_install(
                target_engine,
                profile=profile,
                target_language=target_language,
            )
        except (OSError, ValueError, RuntimeError) as exc:
            err_msg = localize_known_core_error(str(exc).strip())
            return {
                "engine": target_engine,
                "state": "error",
                "needed": True,
                "available": False,
                "message": err_msg or t("Không kiểm tra được trạng thái cài đặt của {engine}.", engine=target_engine),
                "downloaded_bytes": 0,
                "total_bytes": None,
                "estimated_bytes": None,
                "job_id": None,
            }

        with self._lock:
            job = self._tts_installs.get(target_engine)
            if job is not None and job.active:
                return job.to_dict()
            if not desc["needed"]:
                ready_from_job = job is not None and job.state == "ready"
                is_probed = ready_from_job or probed_verified
                raw_reason = desc["reason"]
                if is_probed and "chưa kiểm tra nạp" in raw_reason.lower():
                    ready_msg = (
                        (job.localized_message() if ready_from_job and job is not None and job.message else "")
                        or t("Bộ đọc {engine} đã kiểm tra hoạt động và sẵn sàng trên máy.", engine=target_engine)
                    )
                else:
                    ready_msg = (
                        localize_tts_install_reason(raw_reason)
                        or (job.localized_message() if ready_from_job and job is not None and job.message else "")
                        or (
                            t("Bộ đọc {engine} đã kiểm tra hoạt động và sẵn sàng trên máy.", engine=target_engine)
                            if is_probed
                            else t("Đã tìm thấy bộ đọc {engine} trên máy; chưa kiểm tra nạp trực tiếp.", engine=target_engine)
                        )
                    )
                return {
                    "engine": target_engine,
                    "state": "ready",
                    "needed": False,
                    "available": desc["available"],
                    "message": ready_msg,
                    "downloaded_bytes": job.downloaded_bytes if ready_from_job and job is not None else 0,
                    "total_bytes": job.total_bytes if ready_from_job and job is not None else None,
                    "estimated_bytes": desc["estimated_bytes"],
                    "job_id": job.job_id if ready_from_job and job is not None else None,
                }
            if job is not None and job.state == "error":
                return {
                    "engine": target_engine,
                    "state": "error",
                    "needed": True,
                    "available": desc["available"],
                    "message": job.localized_message() or t("Cài đặt bộ đọc {engine} thất bại.", engine=target_engine),
                    "downloaded_bytes": job.downloaded_bytes,
                    "total_bytes": job.total_bytes,
                    "estimated_bytes": (
                        desc["estimated_bytes"]
                        if desc["estimated_bytes"] is not None
                        else job.estimated_bytes
                    ),
                    "job_id": job.job_id,
                }
            idle_msg = localize_tts_install_reason(desc["reason"]) or (
                t("Bộ đọc {engine} chưa được cài đặt trên máy.", engine=target_engine)
                if desc["available"]
                else t("Bộ đọc {engine} hiện chưa hỗ trợ cài đặt tự động.", engine=target_engine)
            )
            return {
                "engine": target_engine,
                "state": "idle",
                "needed": True,
                "available": desc["available"],
                "message": idle_msg,
                "downloaded_bytes": 0,
                "total_bytes": None,
                "estimated_bytes": desc["estimated_bytes"],
                "job_id": None,
            }

    def start_tts_install(
        self,
        *,
        engine: object,
        device: object = None,
    ) -> tuple[int, dict[str, Any]]:
        """Explicit user-triggered one-click local TTS model install (single-flight per engine)."""
        target_engine = self._validate_tts_engine_name(engine, allow_none=False)
        explicit_device: str | None = None
        if device is not None:
            if not isinstance(device, str):
                raise WebServiceError(
                    t("Thiết bị xử lý chỉ chấp nhận 'cpu' hoặc 'cuda'."),
                    status=400,
                    code="invalid_device",
                )
            cleaned_device = device.strip().lower()
            if cleaned_device:
                if cleaned_device not in TTS_DEVICES:
                    raise WebServiceError(
                        t("Thiết bị xử lý chỉ chấp nhận 'cpu' hoặc 'cuda'."),
                        status=400,
                        code="invalid_device",
                    )
                explicit_device = cleaned_device

        with self._tts_config_lock:
            with self._lock:
                if self._closed:
                    raise WebServiceError(
                        t("Máy chủ web đang dừng, không thể bắt đầu cài đặt bộ đọc."),
                        status=503,
                        code="service_closing",
                    )
                existing_job = self._tts_installs.get(target_engine)
                if existing_job is not None and existing_job.active:
                    if explicit_device is not None and explicit_device != existing_job.device:
                        raise WebServiceError(
                            t(
                                "Bộ đọc {engine} đang được cài đặt cho thiết bị '{device}'. "
                                "Hãy đợi cài đặt hoàn tất trước khi đổi thiết bị.",
                                engine=target_engine,
                                device=existing_job.device,
                            ),
                            status=409,
                            code="tts_install_device_conflict",
                        )
                    return 202, existing_job.to_dict()
                if self._has_active_tts_pipeline_locked():
                    raise WebServiceError(
                        t(
                            "Đang có dự án chạy nền sử dụng bộ giọng đọc cục bộ. "
                            "Hãy tạm dừng hoặc đợi tác vụ hoàn tất trước khi cài đặt bộ đọc."
                        ),
                        status=409,
                        code="tts_busy_pipeline",
                    )

            existing_profile = resolve_engine_tts_profile(
                self.machine, self._installed_tts_fn, target_engine
            )
            resolved_device = explicit_device or existing_profile.get("device") or "cpu"
            if resolved_device not in TTS_DEVICES:
                resolved_device = "cpu"
            was_selected = self._is_selected_tts_engine_locked(target_engine)

            try:
                desc = self._describe_tts_install(
                    target_engine,
                    profile=existing_profile,
                    device=resolved_device,
                )
            except (OSError, ValueError, RuntimeError) as exc:
                raise WebServiceError(
                    t(
                        "Không kiểm tra được trạng thái cài đặt bộ đọc: {detail}",
                        detail=localize_known_core_error(str(exc)),
                    ),
                    status=400,
                    code="tts_install_describe_failed",
                ) from exc

            if not desc["needed"]:
                with self._lock:
                    prev = self._tts_installs.get(target_engine)
                    if prev is not None and prev.state == "error":
                        self._tts_installs.pop(target_engine, None)
                        prev = None
                    ready_from_job = prev is not None and prev.state == "ready"
                    ready_payload: dict[str, Any] = {
                        "engine": target_engine,
                        "state": "ready",
                        "needed": False,
                        "available": desc["available"],
                        "message": (
                            localize_tts_install_reason(desc["reason"])
                            or t("Bộ đọc {engine} đã sẵn sàng trên máy.", engine=target_engine)
                        ),
                        "downloaded_bytes": prev.downloaded_bytes if ready_from_job and prev is not None else 0,
                        "total_bytes": prev.total_bytes if ready_from_job and prev is not None else None,
                        "estimated_bytes": desc["estimated_bytes"],
                        "job_id": prev.job_id if ready_from_job and prev is not None else None,
                    }
                return 200, ready_payload

            if not desc["available"]:
                raise WebServiceError(
                    localize_tts_install_reason(desc["reason"])
                    or t("Bộ đọc {engine} hiện chưa hỗ trợ cài đặt tự động.", engine=target_engine),
                    status=400,
                    code="tts_install_unavailable",
                )

            try:
                self.tts_runtime_dir.mkdir(parents=True, exist_ok=True)
            except OSError as exc:
                raise WebServiceError(
                    t("Không thể tạo thư mục cài đặt bộ đọc cục bộ: {detail}", detail=exc),
                    status=500,
                    code="tts_runtime_unwritable",
                ) from exc

            lock_path = self.tts_runtime_dir / f".web-install-{target_engine}.lock"
            file_lock: BinaryIO | None = _acquire_tts_install_lock(lock_path)
            try:
                with self._lock:
                    if self._closed:
                        raise WebServiceError(
                            t("Máy chủ web đang dừng, không thể bắt đầu cài đặt bộ đọc."),
                            status=503,
                            code="service_closing",
                        )
                    existing_job = self._tts_installs.get(target_engine)
                    if existing_job is not None and existing_job.active:
                        _release_tts_install_lock(file_lock)
                        file_lock = None
                        if explicit_device is not None and explicit_device != existing_job.device:
                            raise WebServiceError(
                                t(
                                    "Bộ đọc {engine} đang được cài đặt cho thiết bị '{device}'. "
                                    "Hãy đợi cài đặt hoàn tất trước khi đổi thiết bị.",
                                    engine=target_engine,
                                    device=existing_job.device,
                                ),
                                status=409,
                                code="tts_install_device_conflict",
                            )
                        return 202, existing_job.to_dict()
                    if self._has_active_tts_pipeline_locked():
                        raise WebServiceError(
                            t(
                                "Đang có dự án chạy nền sử dụng bộ giọng đọc cục bộ. "
                                "Hãy tạm dừng hoặc đợi tác vụ hoàn tất trước khi cài đặt bộ đọc."
                            ),
                            status=409,
                            code="tts_busy_pipeline",
                        )

                    start_entry = LocalizedText.make(
                        "Đang bắt đầu cài đặt bộ đọc {engine}…",
                        engine=target_engine,
                    )
                    job = _TtsInstallJob(
                        engine=target_engine,
                        device=resolved_device,
                        state="installing",
                        needed=True,
                        available=True,
                        message=start_entry.render("vi"),
                        _message_entry=start_entry,
                        downloaded_bytes=0,
                        total_bytes=None,
                        estimated_bytes=desc["estimated_bytes"],
                    )
                    previous_job = self._tts_installs.get(target_engine)
                    thread = threading.Thread(
                        target=self._run_tts_install_worker,
                        args=(job, dict(existing_profile), resolved_device, was_selected, file_lock),
                        name=f"story-audiobook-tts-install-{target_engine}",
                        daemon=True,
                    )
                    job.thread = thread
                    self._tts_installs[target_engine] = job
                    try:
                        thread.start()
                    except BaseException as exc:
                        job.state = "error"
                        job.thread = None
                        if previous_job is not None:
                            self._tts_installs[target_engine] = previous_job
                        elif self._tts_installs.get(target_engine) is job:
                            self._tts_installs.pop(target_engine, None)
                        raise WebServiceError(
                            t("Không thể khởi chạy luồng cài đặt bộ đọc: {detail}", detail=exc),
                            status=500,
                            code="tts_install_launch_failed",
                        ) from exc
                    file_lock = None
                    return 202, job.to_dict()
            finally:
                if file_lock is not None:
                    _release_tts_install_lock(file_lock)

    def _run_tts_install_worker(
        self,
        job: _TtsInstallJob,
        existing_profile: dict[str, str],
        resolved_device: str,
        was_selected: bool,
        file_lock: BinaryIO,
    ) -> None:
        engine = job.engine

        def is_cancelled() -> bool:
            return job.cancel_event.is_set() or self._closed

        def on_progress(message: str, downloaded_bytes: int, total_bytes: int | None) -> None:
            entry = tts_install_stage_entry(str(message or ""), engine)
            dl = _normalize_nonneg_int(downloaded_bytes, default=0)
            tot = _normalize_optional_bytes(total_bytes)
            with self._lock:
                if job.active:
                    job.set_message(entry)
                    job.downloaded_bytes = dl
                    job.total_bytes = tot

        try:
            raw_installed = self._install_tts_engine(
                engine,
                root=self.tts_runtime_dir,
                existing=dict(existing_profile),
                device=resolved_device,
                voice_dir=self.omni_voice_dir,
                progress=on_progress,
                cancelled=is_cancelled,
            )
            if is_cancelled():
                raise TtsInstallCancelledError("Đã hủy cài đặt bộ đọc cục bộ.")
            if not is_dict(raw_installed):
                raise RuntimeError("Trình cài đặt bộ đọc trả về kết quả không hợp lệ.")

            validated_profile = validate_installed_tts_profile(
                engine,
                raw_installed,
                fallback_device=resolved_device,
                omni_voice_dir=self.omni_voice_dir,
            )
            post_desc = self._describe_tts_install(
                engine,
                profile=validated_profile,
                device=validated_profile["device"],
            )
            if post_desc["needed"]:
                raise RuntimeError(
                    post_desc["reason"]
                    or f"Cài đặt bộ đọc {engine} chưa hoàn tất hoặc còn thiếu tệp mô hình."
                )

            with self._tts_config_lock:
                if is_cancelled():
                    raise TtsInstallCancelledError("Đã hủy cài đặt bộ đọc cục bộ.")
                still_selected = self._is_selected_tts_engine_locked(engine)
                should_activate = was_selected and still_selected
                updates: dict[str, str] = {
                    f"tts/profiles/{engine}/python": validated_profile["python"],
                    f"tts/profiles/{engine}/model": validated_profile["model"],
                    f"tts/profiles/{engine}/device": validated_profile["device"],
                    f"tts/profiles/{engine}/hf_cache": validated_profile["hf_cache"],
                }
                if should_activate:
                    updates["tts/engine"] = engine
                    updates["tts/python"] = validated_profile["python"]
                    updates["tts/model"] = validated_profile["model"]
                    updates["tts/device"] = validated_profile["device"]
                    updates["tts/hf_cache"] = validated_profile["hf_cache"]
                elif not self.machine.contains("tts/engine"):
                    # Anchor current active engine so resolve_effective_tts never silently switches to this profile.
                    current_effective, _, _ = resolve_tts_config_engine(
                        self.machine, self._installed_tts_fn, self.omni_voice_dir
                    )
                    if current_effective != engine:
                        updates["tts/engine"] = current_effective

                update_machine_settings(self.machine, updates)

                with self._lock:
                    job.state = "ready"
                    job.needed = False
                    job.available = post_desc["available"]
                    job.estimated_bytes = post_desc["estimated_bytes"]
                    if post_desc["reason"]:
                        job.set_message(RawTtsInstallMessage(post_desc["reason"]))
                    else:
                        job.set_message(LocalizedText.make("Đã cài đặt xong bộ đọc {engine}.", engine=engine))
        except (TtsInstallCancelledError, PausedError):
            with self._lock:
                job.state = "error"
                job.needed = True
                job.set_message(LocalizedText("Đã hủy cài đặt bộ đọc cục bộ."))
        except (TtsInstallError, SettingsValidationError, ValueError, RuntimeError, OSError) as exc:
            raw_msg = str(exc).strip()
            with self._lock:
                job.state = "error"
                job.needed = True
                if is_cancelled():
                    job.set_message(LocalizedText("Đã hủy cài đặt bộ đọc cục bộ."))
                elif raw_msg:
                    job.set_message(RawTtsInstallMessage(raw_msg))
                else:
                    job.set_message(LocalizedText.make("Cài đặt bộ đọc {engine} thất bại.", engine=engine))
        except Exception as exc:  # noqa: BLE001
            raw_msg = str(exc).strip()
            with self._lock:
                job.state = "error"
                job.needed = True
                if is_cancelled():
                    job.set_message(LocalizedText("Đã hủy cài đặt bộ đọc cục bộ."))
                elif raw_msg:
                    job.set_message(RawTtsInstallMessage(raw_msg))
                else:
                    job.set_message(
                        LocalizedText.make("Cài đặt bộ đọc {engine} gặp lỗi không mong muốn.", engine=engine)
                    )
        finally:
            _release_tts_install_lock(file_lock)

    @staticmethod
    def _library_audio_count(project: Project, language: str, included_ids: set[int], volumes: Sequence[Volume]) -> int:
        current_ids = {
            cid for (cid,) in project.db.execute(
                "SELECT chapter FROM audio WHERE version=? AND current=1 AND fingerprint<>''", (language,)
            ) if cid in included_ids
        }
        missing = {
            cid for cid in current_ids if project.audio_current_path(cid, language, allow_export=False) is None
        }
        if missing:
            scopes = [str(volume.id) for volume in volumes] + ["all"]
            missing.difference_update(project.valid_export_chapters(language, scopes))
        return len(current_ids) - len(missing)

    def _discover_project_roots(self) -> list[Path]:
        if not self.library_dir.is_dir():
            return []
        roots: list[Path] = []
        for db in sorted(self.library_dir.glob("*/project.db")):
            parent = db.parent
            if parent.name.startswith("."):
                continue
            if _is_reparse_or_symlink(parent) or _is_reparse_or_symlink(db):
                continue
            resolved = parent.resolve()
            if resolved.parent != self.library_dir or os.path.normcase(str(resolved)) != os.path.normcase(
                str(parent)
            ):
                continue
            if not db.is_file() or db.resolve() != db:
                continue
            with self._lock:
                if _canonical_project_key(resolved) in self._deleting_keys:
                    continue
            roots.append(resolved)
        adopted = legacy_runs.adopted_paths(roots)
        filtered = [root for root in roots if root not in adopted]
        def _safe_mtime(path: Path) -> float:
            try:
                return path.stat().st_mtime
            except OSError:
                return 0.0
        filtered.sort(key=_safe_mtime, reverse=True)
        return filtered

    def list_projects(self) -> list[dict[str, Any]]:
        self.cleanup_pending_deletions()
        items: list[dict[str, Any]] = []
        for root in self._discover_project_roots():
            project_id = root.name
            try:
                with self._project_read_lease(root):
                    if not (root / "project.db").is_file():
                        continue
                    volumes_count = included_count = current_audio_count = 0
                    target_lang = TARGET
                    schema_warning = ""
                    persisted_job: dict[str, Any] | None = None
                    try:
                        with self._readonly_project(project_id, root) as project:
                            active_run_number = self._project_bound_run_number(project)
                            title = project_library.project_display_title(project)
                            summary = localize_project_summary(
                                project_library.database_progress_summary(project.db, active_run_number)
                            )
                            target_lang = selected_edition_language(project)
                            volumes = project.volumes()
                            volumes_count = len(volumes)
                            source = active_chapters_source(project.db)
                            included_ids = {
                                cid for cid, text in project.db.execute(f"SELECT id, text FROM {source} WHERE included")
                                if text.strip()
                            }
                            included_count = len(included_ids)
                            current_audio_count = self._library_audio_count(project, target_lang, included_ids, volumes)
                            with self._lock:
                                has_live_job = project_id in self._jobs
                            if not has_live_job:
                                persisted_job = self._resolve_persisted_job_dict(
                                    project_id, root, project, active_run_number=active_run_number,
                                )
                    except (OSError, sqlite3.Error, ValueError):
                        title = project_library.display_title(root)
                        summary = localize_project_summary(project_library.progress_summary(root))
                        schema_warning = t("Dự án có cấu trúc cũ hoặc chưa hoàn chỉnh.")
            except WebServiceError as exc:
                if exc.code in {"project_busy", "project_not_found"}:
                    continue
                raise

            with self._lock:
                job = self._jobs.get(project_id)
                if job is not None:
                    job_status = job.status
                    job_active = job.active
                    job_message = job.localized_message()
                elif persisted_job is not None:
                    job_status = str(persisted_job["status"])
                    job_active = bool(persisted_job["active"])
                    job_message = str(persisted_job.get("message", ""))
                else:
                    job_status = "idle"
                    job_active = False
                    job_message = ""

            items.append(
                {
                    "id": project_id,
                    "title": title,
                    "summary": summary,
                    "target_language": target_lang,
                    "volumes_count": volumes_count,
                    "included_chapters": included_count,
                    "current_audio_chapters": current_audio_count,
                    "job_status": job_status,
                    "job_active": job_active,
                    "job_message": job_message,
                    "schema_warning": schema_warning,
                }
            )
        return items

    # ------------------------------------------------------------------
    # Project detail & state inspection
    # ------------------------------------------------------------------

    def _effective_engine(self) -> str:
        engine, _, _ = (
            resolve_tts_config_engine(self.machine, self._installed_tts_fn, self.omni_voice_dir)
        )
        return engine

    def _edition_assigned_engines(
        self,
        project: Project,
        target_lang: str,
        *,
        voice_version: str | None = None,
    ) -> list[str]:
        engines: list[str] = []
        supported = _supported_tts_engines()
        lookup_version = voice_version if voice_version is not None else target_lang
        if table_exists(project.db, "voices") and "engine" in table_columns(project.db, "voices"):
            try:
                rows = project.db.execute(
                    "SELECT DISTINCT engine FROM voices WHERE version=? ORDER BY engine",
                    (lookup_version,),
                ).fetchall()
            except sqlite3.Error:
                rows = []
            for (raw_eng,) in rows:
                eng = str(raw_eng or "").strip().lower()
                if (
                    eng in supported
                    and engine_supports_language(eng, target_lang)
                    and eng not in engines
                ):
                    engines.append(eng)
        return engines

    def _engine_catalog_availability_locked(
        self,
        engine: str,
        profile: Mapping[str, str],
        target_lang: str,
        *,
        cache_only: bool = False,
    ) -> _CatalogAvailability:
        """Return 'available', 'empty', or 'unknown' without loading models or rehashing weights per poll."""
        if not _engine_profile_paths_exist(engine, profile):
            return "empty"
        try:
            cfg = build_tts_config_from_profile(
                engine, profile, omni_voice_dir=self.omni_voice_dir
            )
        except (ValueError, OSError):
            return "empty"

        if cfg.engine == "omnivoice":
            omni_sig = _omni_voice_dir_stat_signature(cfg.voice_dir)
            if omni_sig is None:
                return "empty"
            omni_key = (str(cfg.voice_dir), target_lang, omni_sig)
            with self._lock:
                cached_omni = self._omni_catalog_availability_cache.get(omni_key)
            if cached_omni is not None:
                return "available" if cached_omni else "empty"
            if cache_only:
                return "unknown"
            try:
                entries = discover_voice_catalog(
                    "omnivoice",
                    voice_dir=cfg.voice_dir,
                    language=target_lang,
                )
            except (ValueError, OSError):
                return "empty"
            handoff = _OMNI_DETAIL_CATALOG_HANDOFF.get()
            if handoff is not None:
                handoff[(id(self), *omni_key)] = entries
            has_voices = bool(
                entries
                and any(
                    not v.base_voice_id and not v.emotion and v.supports_language(target_lang)
                    for v in entries
                )
            )
            with self._lock:
                if len(self._omni_catalog_availability_cache) >= 64:
                    self._omni_catalog_availability_cache.pop(
                        next(iter(self._omni_catalog_availability_cache)), None
                    )
                self._omni_catalog_availability_cache[omni_key] = has_voices
            return "available" if has_voices else "empty"

        if cfg.engine == "espeak":
            try:
                discovered = discover_config_voices(cfg, target_lang)
            except (ValueError, OSError):
                discovered = None
            if discovered is not None:
                has_base = any(not v.base_voice_id and not v.emotion for v in discovered)
                return "available" if has_base else "empty"
            if _espeak_has_real_bundle_markers(cfg.model):
                return "empty"
            return "unknown"

        try:
            model_stat_sig = _model_dir_stat_signature(cfg)
        except OSError:
            return "empty"
        cache_sig = _file_stat_signature(self.voice_cache_path)
        avail_key = (cfg.engine, str(cfg.model), target_lang, model_stat_sig, cache_sig)
        with self._lock:
            cached_avail = self._catalog_availability_cache.get(avail_key)
        if cached_avail is not None:
            return cached_avail

        id_key = (cfg.engine, str(cfg.model), model_stat_sig)
        with self._lock:
            cached_id = self._model_identity_cache.get(id_key)
        if cached_id is not None:
            hint_key = (cached_id, target_lang, model_stat_sig, cache_sig)
            with self._lock:
                cached_hint = self._voice_catalog_hint_cache.get(hint_key)
            if cached_hint is not None:
                loaded, base_ids = cached_hint
                if loaded and base_ids:
                    with self._lock:
                        if len(self._catalog_availability_cache) >= 64:
                            self._catalog_availability_cache.pop(
                                next(iter(self._catalog_availability_cache)), None
                            )
                        self._catalog_availability_cache[avail_key] = "available"
                    return "available"
                if cache_only:
                    return "empty" if loaded else "unknown"
        if cache_only:
            return "unknown"

        # Prefer lightweight disk metadata discovery before ever hashing weights for voice-catalog-cache.json.
        static_empty = False
        try:
            discovered = discover_config_voices(cfg, target_lang)
        except (ValueError, OSError):
            discovered = None
        if discovered is not None:
            has_base = any(not v.base_voice_id and not v.emotion for v in discovered)
            if has_base:
                with self._lock:
                    if len(self._catalog_availability_cache) >= 64:
                        self._catalog_availability_cache.pop(
                            next(iter(self._catalog_availability_cache)), None
                        )
                    self._catalog_availability_cache[avail_key] = "available"
                return "available"
            # For Kokoro, allow a caller/runtime-populated voice-catalog-cache.json entry with genuine
            # language-matched voices to supplement empty static manifest discovery.
            if cfg.engine != "kokoro" or cache_sig is None:
                with self._lock:
                    if len(self._catalog_availability_cache) >= 64:
                        self._catalog_availability_cache.pop(
                            next(iter(self._catalog_availability_cache)), None
                        )
                    self._catalog_availability_cache[avail_key] = "empty"
                return "empty"
            static_empty = True

        if cache_sig is None:
            with self._lock:
                if len(self._catalog_availability_cache) >= 64:
                    self._catalog_availability_cache.pop(
                        next(iter(self._catalog_availability_cache)), None
                    )
                self._catalog_availability_cache[avail_key] = "unknown"
            return "unknown"

        try:
            identity = (
                cached_id
                if cached_id is not None
                else self._cached_model_identity(cfg, model_stat_sig=model_stat_sig)
            )
        except (ValueError, OSError):
            return "empty"

        hint_key = (identity, target_lang, model_stat_sig, cache_sig)
        with self._lock:
            cached_hint = self._voice_catalog_hint_cache.get(hint_key)
        if cached_hint is not None:
            loaded, base_ids = cached_hint
            avail: _CatalogAvailability = (
                "available"
                if (loaded and base_ids)
                else ("empty" if (loaded or static_empty) else "unknown")
            )
            with self._lock:
                if len(self._catalog_availability_cache) >= 64:
                    self._catalog_availability_cache.pop(
                        next(iter(self._catalog_availability_cache)), None
                    )
                self._catalog_availability_cache[avail_key] = avail
            return avail

        try:
            voices = load_cached_voices(self.voice_cache_path, cfg, target_lang)
        except (ValueError, OSError):
            voices = None
        if voices is None:
            result: tuple[bool, frozenset[str]] = (static_empty, frozenset())
            avail = "empty" if static_empty else "unknown"
        else:
            base_ids_set = frozenset(v.id for v in voices if not v.base_voice_id and not v.emotion)
            result = (True, base_ids_set)
            avail = "available" if base_ids_set else "empty"
        with self._lock:
            if len(self._voice_catalog_hint_cache) >= 32:
                self._voice_catalog_hint_cache.pop(
                    next(iter(self._voice_catalog_hint_cache)), None
                )
            self._voice_catalog_hint_cache[hint_key] = result
            if len(self._catalog_availability_cache) >= 64:
                self._catalog_availability_cache.pop(
                    next(iter(self._catalog_availability_cache)), None
                )
            self._catalog_availability_cache[avail_key] = avail
        return avail

    def _engine_has_catalog_voices_locked(
        self,
        engine: str,
        profile: Mapping[str, str],
        target_lang: str,
        *,
        cache_only: bool = False,
    ) -> bool:
        return (
            self._engine_catalog_availability_locked(
                engine, profile, target_lang, cache_only=cache_only
            )
            == "available"
        )

    def _engine_profile_locked(self, engine: str) -> dict[str, str]:
        if engine in TTS_ENGINES:
            return resolve_engine_tts_profile(self.machine, self._installed_tts_fn, engine)
        # Dynamic shipped engine registered in tts_manifests.ENGINE_SPECS before TTS_ENGINES tuple includes it
        detected = self._installed_tts_fn(engine) or {}
        profile: dict[str, str] = {
            "python": str(detected.get("python", "") or "").strip(),
            "model": str(detected.get("model", "") or "").strip(),
            "device": str(detected.get("device", "cpu") or "cpu").strip() or "cpu",
            "hf_cache": "",
        }
        for field_name in ("python", "model", "device"):
            prof_key = f"tts/profiles/{engine}/{field_name}"
            if self.machine.contains(prof_key):
                raw_val = str(self.machine.value(prof_key, "") or "").strip()
                if raw_val:
                    profile[field_name] = raw_val
        if profile["device"] not in TTS_DEVICES:
            profile["device"] = "cpu"
        return profile

    def _engine_edition_status_locked(
        self,
        engine: str,
        target_lang: str,
        *,
        probe_catalog_if_supported: bool = False,
    ) -> dict[str, Any]:
        profile = self._engine_profile_locked(engine)
        configured = False
        if _engine_profile_paths_exist(engine, profile):
            try:
                build_tts_config_from_profile(
                    engine, profile, omni_voice_dir=self.omni_voice_dir
                )
                configured = True
            except ValueError:
                configured = False
        verified = False
        if configured:
            sig = tts_signature(
                engine,
                profile.get("python", "").strip(),
                profile.get("model", "").strip(),
                profile.get("device", "cpu"),
                profile.get("hf_cache", "").strip(),
            )
            verified_sig = str(self.machine.value("readiness/tts_verified", "") or "")
            verified = bool(verified_sig and verified_sig == sig)

        lang_supported = engine_supports_language(engine, target_lang)
        if not configured:
            has_catalog = False
        elif not lang_supported and engine == "kokoro":
            has_catalog = self._engine_has_catalog_voices_locked(
                engine, profile, target_lang, cache_only=False
            )
        elif lang_supported and engine in {"espeak", "omnivoice"}:
            has_catalog = self._engine_has_catalog_voices_locked(
                engine, profile, target_lang, cache_only=False
            )
        elif probe_catalog_if_supported:
            has_catalog = self._engine_has_catalog_voices_locked(
                engine, profile, target_lang, cache_only=True
            )
        else:
            has_catalog = False
        compatible = lang_supported or (engine == "kokoro" and has_catalog)
        return {
            "id": engine,
            "engine": engine,
            "profile": profile,
            "configured": configured,
            "verified": verified,
            "has_catalog_voices": has_catalog,
            "compatible": compatible,
        }

    def _effective_edition_engine_override_locked(
        self,
        project: Project | None,
        target_lang: str,
    ) -> tuple[str, dict[str, str]] | None:
        if project is None:
            return None
        raw_override = edition_tts_engine_override(
            project, target_lang, require_language_support=False
        )
        if not raw_override:
            return None
        profile = self._engine_profile_locked(raw_override)
        if engine_supports_language(raw_override, target_lang) or (
            raw_override == "kokoro"
            and self._engine_has_catalog_voices_locked(raw_override, profile, target_lang)
        ):
            return raw_override, profile
        return None

    def _edition_tts_choices(
        self,
        target_lang: str,
        *,
        effective_engine: str,
        current_override: str,
    ) -> tuple[list[dict[str, Any]], bool]:
        """Return compatible UI engine choices for *target_lang* and whether *effective_engine* is compatible."""
        supported = _supported_tts_engines()
        ordered_engines: list[str] = []
        for eng in preferred_engines_for_language(target_lang):
            if eng in supported and eng not in ordered_engines:
                ordered_engines.append(eng)
        for eng in supported:
            if eng not in ordered_engines:
                ordered_engines.append(eng)

        choices: list[dict[str, Any]] = []
        effective_compatible = engine_supports_language(effective_engine, target_lang)
        with self._tts_config_lock:
            for eng in ordered_engines:
                st = self._engine_edition_status_locked(
                    eng,
                    target_lang,
                    probe_catalog_if_supported=(eng == effective_engine),
                )
                if eng == effective_engine:
                    effective_compatible = bool(st["compatible"])
                if not st["compatible"]:
                    continue
                choices.append(
                    {
                        "id": eng,
                        "engine": eng,
                        "configured": bool(st["configured"]),
                        "verified": bool(st["verified"]),
                        "compatible": True,
                        "has_catalog_voices": bool(st["has_catalog_voices"]),
                        "selected": eng == effective_engine,
                        "is_override": eng == current_override,
                    }
                )
        return choices, effective_compatible

    def resolve_edition_tts(
        self,
        target_lang: str,
        *,
        project: Project | None = None,
        voice_version: str | None = None,
        allow_custom_catalog_fallback: bool = False,
    ) -> tuple[str, dict[str, str], bool]:
        """Resolve effective (engine, profile, auto_detected) for one edition without mutating global settings."""
        supported = _supported_tts_engines()
        with self._tts_config_lock:
            override_hit = self._effective_edition_engine_override_locked(project, target_lang)
            if override_hit is not None:
                return override_hit[0], override_hit[1], False

            global_engine, global_profile, global_auto = resolve_web_effective_tts(
                self.machine,
                self._installed_tts_fn,
                omni_voice_dir=self.omni_voice_dir,
            )
            global_valid = False
            if _engine_profile_paths_exist(global_engine, global_profile):
                try:
                    build_tts_config_from_profile(
                        global_engine, global_profile, omni_voice_dir=self.omni_voice_dir
                    )
                    global_valid = True
                except ValueError:
                    global_valid = False

            global_declared = engine_supports_language(global_engine, target_lang)
            global_avail: _CatalogAvailability
            if not global_valid:
                global_avail = "empty"
            elif global_engine == "vieneu":
                global_avail = "unknown" if global_declared else "empty"
            elif global_engine in {"omnivoice", "espeak", "kokoro"}:
                global_avail = self._engine_catalog_availability_locked(
                    global_engine, global_profile, target_lang, cache_only=False
                )
            elif not global_declared:
                global_avail = "empty"
            else:
                global_avail = "unknown"

            # Global engine is immediately usable if it has confirmed target-language voices,
            # or if it declares support for the language and is not confirmed empty.
            if global_valid and (
                global_avail == "available"
                or (global_declared and global_avail == "unknown")
            ):
                return global_engine, global_profile, global_auto

            assigned_engines: list[str] = (
                self._edition_assigned_engines(project, target_lang, voice_version=voice_version)
                if project is not None
                else []
            )
            assigned_set = set(assigned_engines)
            candidates: list[str] = [*assigned_engines]
            for eng in preferred_engines_for_language(target_lang):
                if eng in supported and eng not in candidates:
                    candidates.append(eng)

            first_candidate: tuple[str, dict[str, str]] | None = None
            unknown_fallback: tuple[str, dict[str, str], bool] | None = None
            for cand in candidates:
                prof = self._engine_profile_locked(cand)
                if first_candidate is None:
                    first_candidate = (cand, prof)
                if not _engine_profile_paths_exist(cand, prof):
                    continue
                try:
                    build_tts_config_from_profile(
                        cand, prof, omni_voice_dir=self.omni_voice_dir
                    )
                except ValueError:
                    continue
                if cand == "vieneu":
                    cand_avail: _CatalogAvailability = (
                        "unknown" if engine_supports_language(cand, target_lang) else "empty"
                    )
                elif cand in {"espeak", "omnivoice", "kokoro"}:
                    cand_avail = self._engine_catalog_availability_locked(
                        cand, prof, target_lang, cache_only=False
                    )
                else:
                    cand_avail = (
                        "unknown" if engine_supports_language(cand, target_lang) else "empty"
                    )
                if cand_avail == "empty":
                    continue
                has_saved = (
                    self.machine.contains(f"tts/profiles/{cand}/python")
                    or self.machine.contains(f"tts/profiles/{cand}/model")
                )
                if cand_avail == "available" or cand in assigned_set:
                    return cand, prof, not has_saved
                if unknown_fallback is None:
                    unknown_fallback = (cand, prof, not has_saved)

            if unknown_fallback is not None:
                return unknown_fallback

            # No language-usable candidate is installed/configured.
            # Keep a configured global engine that declares language support (e.g. OmniVoice missing presets),
            # a legacy unmanifested Kokoro fixture, or a caller-provided custom catalog loader's configured
            # non-VieNeu global profile when no compatible alternate engine is installed.
            if global_valid and (
                global_declared
                or (global_engine == "kokoro" and global_avail == "unknown")
                or (allow_custom_catalog_fallback and global_engine != "vieneu")
            ):
                return global_engine, global_profile, global_auto
            if first_candidate is not None:
                return first_candidate[0], first_candidate[1], False
            return global_engine, global_profile, global_auto

    def resolve_edition_tts_config(
        self,
        target_lang: str,
        *,
        project: Project | None = None,
        voice_version: str | None = None,
        allow_custom_catalog_fallback: bool = False,
    ) -> TtsConfig:
        """Build a validated TtsConfig for one edition, selecting a language-capable engine if global cannot speak it."""
        engine, profile, _ = self.resolve_edition_tts(
            target_lang,
            project=project,
            voice_version=voice_version,
            allow_custom_catalog_fallback=allow_custom_catalog_fallback,
        )
        return build_tts_config_from_profile(
            engine,
            profile,
            omni_voice_dir=self.omni_voice_dir,
        )

    def evaluate_edition_readiness(
        self,
        source: Any,
        target_lang: str,
        *,
        project: Project | None = None,
    ) -> ReadinessReport:
        """Compute readiness for an edition, substituting the edition-compatible TTS engine when global cannot speak it."""
        base = evaluate_web_readiness(
            source,
            self.machine,
            self._installed_tts_fn,
            omni_voice_dir=self.omni_voice_dir,
            which_fn=self._which_fn,
        )
        ed_engine, ed_profile, ed_auto = self.resolve_edition_tts(
            target_lang, project=project
        )

        python_str = ed_profile.get("python", "").strip()
        model_str = ed_profile.get("model", "").strip()
        hf_cache_str = ed_profile.get("hf_cache", "").strip()
        tts_missing: list[str] = []
        if not python_str or not Path(python_str).expanduser().is_file():
            tts_missing.append("Python của bộ đọc")
        if not model_str or not Path(model_str).expanduser().is_dir():
            tts_missing.append("thư mục mô hình")
        if ed_engine == "vieneu" and (not hf_cache_str or not Path(hf_cache_str).expanduser().is_dir()):
            tts_missing.append("bộ nhớ đệm VieNeu")

        valid_cfg = False
        if not tts_missing:
            try:
                build_tts_config_from_profile(
                    ed_engine, ed_profile, omni_voice_dir=self.omni_voice_dir
                )
                valid_cfg = True
            except ValueError:
                valid_cfg = False

        ed_avail: _CatalogAvailability = "unknown"
        if valid_cfg and ed_engine in {"espeak", "omnivoice", "kokoro"}:
            with self._tts_config_lock:
                ed_avail = self._engine_catalog_availability_locked(
                    ed_engine, ed_profile, target_lang, cache_only=False
                )

        ed_lang_mismatch = (
            not engine_supports_language(ed_engine, target_lang)
            and not (ed_engine == "kokoro" and ed_avail != "empty")
        )
        ed_missing_catalog = valid_cfg and not ed_lang_mismatch and ed_avail == "empty"

        if ed_engine == base.tts_engine and not ed_lang_mismatch and not ed_missing_catalog:
            return base

        if ed_lang_mismatch:
            tts_status = ComponentStatus(
                key="tts",
                name="Bộ giọng đọc offline",
                state="missing",
                detail=(
                    f"Bộ giọng {ed_engine} không hỗ trợ ngôn ngữ '{target_lang}'. "
                    "Hãy cài đặt hoặc cấu hình bộ giọng phù hợp cho ngôn ngữ này."
                ),
                action_hint="Mở Cài đặt → Giọng đọc offline để thiết lập bộ giọng cho ngôn ngữ này.",
                settings_section="Giọng đọc offline",
            )
        elif tts_missing or not valid_cfg:
            detail = (
                f"Cần cài đặt hoặc cấu hình bộ giọng {ed_engine} cho ngôn ngữ '{target_lang}' "
                f"(chưa tìm thấy {', '.join(tts_missing)})."
                if tts_missing
                else f"Cấu hình bộ giọng {ed_engine} chưa hợp lệ."
            )
            tts_status = ComponentStatus(
                key="tts",
                name="Bộ giọng đọc offline",
                state="missing",
                detail=detail,
                action_hint="Mở Cài đặt → Giọng đọc offline để cài đặt hoặc chọn thư mục bộ giọng.",
                settings_section="Giọng đọc offline",
            )
        elif ed_missing_catalog:
            if ed_engine == "omnivoice":
                detail = f"Mô hình OmniVoice đã có trên máy, nhưng chưa có giọng mẫu cho ngôn ngữ '{target_lang}'."
                action_hint = (
                    "Mở Cài đặt → Giọng đọc offline để thêm giọng mẫu cho ngôn ngữ này hoặc chọn bộ đọc phù hợp."
                )
            elif ed_engine == "espeak":
                detail = f"Bộ giọng eSpeak NG hiện thiếu dữ liệu giọng cho ngôn ngữ '{target_lang}'."
                action_hint = (
                    "Mở Cài đặt → Giọng đọc offline để cài đặt lại eSpeak NG hoặc chọn bộ đọc phù hợp."
                )
            else:
                detail = f"Bộ giọng {ed_engine} hiện chưa có giọng đọc cho ngôn ngữ '{target_lang}'."
                action_hint = "Mở Cài đặt → Giọng đọc offline để thiết lập bộ giọng cho ngôn ngữ này."
            tts_status = ComponentStatus(
                key="tts",
                name="Bộ giọng đọc offline",
                state="missing",
                detail=detail,
                action_hint=action_hint,
                settings_section="Giọng đọc offline",
            )
        else:
            sig = tts_signature(
                ed_engine,
                python_str,
                model_str,
                ed_profile.get("device", "cpu"),
                hf_cache_str,
            )
            verified_sig = str(self.machine.value("readiness/tts_verified", "") or "")
            origin = "tự nhận diện trên máy" if ed_auto else "đã lưu"
            if verified_sig and verified_sig == sig:
                tts_status = ComponentStatus(
                    key="tts",
                    name="Bộ giọng đọc offline",
                    state="verified",
                    detail=f"Bộ giọng {ed_engine} đã kiểm tra hoạt động.",
                    action_hint="",
                    settings_section="Giọng đọc offline",
                )
            else:
                tts_status = ComponentStatus(
                    key="tts",
                    name="Bộ giọng đọc offline",
                    state="configured",
                    detail=f"Đã tìm thấy cấu hình bộ giọng {ed_engine} ({origin}); chưa thử đọc.",
                    action_hint="Bấm Kiểm tra bộ đọc trong Cài đặt để thử đọc mẫu.",
                    settings_section="Giọng đọc offline",
                )

        return ReadinessReport(
            ai=base.ai,
            tts=tts_status,
            ffmpeg=base.ffmpeg,
            effective_tts=ed_profile,
            tts_engine=ed_engine,
            auto_detected_tts=ed_auto,
        )

    def _get_secret(self, base_url: str) -> str:
        if self._get_secret_fn is not None:
            return self._get_secret_fn(base_url)
        return get_secret(base_url)

    def _set_secret(self, base_url: str, value: str) -> None:
        if self._set_secret_fn is not None:
            self._set_secret_fn(base_url, value)
            return
        set_secret(base_url, value)

    def _effective_project_settings(self, project: Project) -> EffectiveProjectSettings:
        return EffectiveProjectSettings(project, MachineDefaults(self.machine))

    def _chat_config_for(self, project: Project) -> ChatConfig | None:
        source = self._effective_project_settings(project)
        base_url = source.setting("base_url").strip()
        model = source.setting("model").strip()
        mode = source.setting("mode", "prompt").strip() or "prompt"
        streaming = {"1": True, "0": False}.get(source.setting("streaming"))
        reasoning = source.setting("reasoning_effort", "medium").strip() or "medium"
        try:
            return ChatConfig(
                base_url,
                model,
                mode,
                streaming=streaming,
                reasoning_effort=reasoning,
            )
        except ValueError:
            return None

    def _resolve_current_merged_audio(
        self,
        project: Project,
        chapters: list[Chapter],
        volume_id: int | None,
        target_lang: str,
        *,
        expected_fingerprints: Mapping[int, str | None] | None = None,
        _fingerprints_supplied: bool = False,
    ) -> Path | None:
        scoped = included_chapters(chapters, volume_id)
        if not scoped:
            return None
        volumes = project.volumes()
        scoped_ids = [ch.id for ch in scoped]
        eff_fps = (
            expected_fingerprints
            if _fingerprints_supplied or expected_fingerprints is not None
            else self._compute_expected_audio_fingerprints(
                project,
                scoped,
                target_lang,
                self._read_tts_catalog_snapshot(target_lang, project=project),
            )
        )

        def _resolve_for_scope(scope: str) -> Path | None:
            resolved = project.scope_audio_export_path(
                target_lang,
                scope,
                current=True,
                chapters=scoped_ids,
                expected_fingerprints=eff_fps,
            )
            if resolved is None or not resolved.is_file():
                return None
            try:
                if resolved.stat().st_size <= 0:
                    return None
            except OSError:
                return None
            return _ensure_within(project.root, resolved)

        if volume_id is None:
            direct = _resolve_for_scope("all")
            if direct is not None:
                return direct
            if len(volumes) == 1:
                return _resolve_for_scope(str(scoped[0].volume_id))
            return None

        direct = _resolve_for_scope(str(volume_id))
        if direct is not None:
            return direct
        if len(volumes) == 1:
            return _resolve_for_scope("all")
        return None

    def _cached_model_identity(
        self,
        tts_cfg: TtsConfig,
        *,
        model_stat_sig: tuple[tuple[str, int, int, int], ...] | None = None,
    ) -> str:
        sig = model_stat_sig if model_stat_sig is not None else _model_dir_stat_signature(tts_cfg)
        cache_key = (tts_cfg.engine, str(tts_cfg.model), sig)
        with self._lock:
            cached = self._model_identity_cache.get(cache_key)
        if cached is not None:
            return cached
        identity = model_identity(tts_cfg)
        with self._lock:
            if len(self._model_identity_cache) >= 16:
                self._model_identity_cache.pop(next(iter(self._model_identity_cache)), None)
            self._model_identity_cache[cache_key] = identity
        return identity

    def _read_tts_catalog_snapshot(
        self,
        target_lang: str,
        *,
        project: Project | None = None,
    ) -> _TtsCatalogSnapshot:
        """Read-only TTS model identity and voice metadata without hashing weights or spawning TTS on every poll."""
        try:
            tts_cfg = self.resolve_edition_tts_config(target_lang, project=project)
            model_stat_sig = _model_dir_stat_signature(tts_cfg)
            identity = self._cached_model_identity(tts_cfg, model_stat_sig=model_stat_sig)
        except (ValueError, OSError):
            return _TtsCatalogSnapshot("", "", False, frozenset(), {}, {})

        if tts_cfg.engine == "omnivoice":
            entries: list[Voice] | None = None
            handed_off = False
            handoff = _OMNI_DETAIL_CATALOG_HANDOFF.get()
            if handoff is not None:
                omni_sig = _omni_voice_dir_stat_signature(tts_cfg.voice_dir)
                if omni_sig is not None:
                    handoff_key = (id(self), str(tts_cfg.voice_dir), target_lang, omni_sig)
                    if handoff_key in handoff:
                        entries = handoff[handoff_key]
                        handed_off = True
            if not handed_off:
                try:
                    entries = discover_voice_catalog(
                        "omnivoice",
                        voice_dir=tts_cfg.voice_dir,
                        language=target_lang,
                    )
                except (ValueError, OSError):
                    entries = None
            if entries is None:
                return _TtsCatalogSnapshot(identity, tts_cfg.engine, False, frozenset(), {}, {})
            eligible = [v for v in entries if v.supports_language(target_lang)]
            return _TtsCatalogSnapshot(
                identity=identity,
                engine=tts_cfg.engine,
                catalog_loaded=True,
                base_voice_ids=frozenset(v.id for v in eligible if not v.base_voice_id and not v.emotion),
                emotion_voices=Runner.emotion_voices(eligible),
                voice_revisions=Runner.voice_revisions(eligible),
            )

        cache_sig = _file_stat_signature(self.voice_cache_path)
        hint_key = (identity, target_lang, model_stat_sig, cache_sig)
        with self._lock:
            cached_hint = self._voice_catalog_hint_cache.get(hint_key)
        if cached_hint is not None:
            loaded, base_ids = cached_hint
            return _TtsCatalogSnapshot(identity, tts_cfg.engine, loaded, base_ids, {}, {})

        try:
            cached = fast_voice_catalog(tts_cfg, target_lang, cache_path=self.voice_cache_path)
            if (
                tts_cfg.engine == "kokoro"
                and cached is not None
                and not any(not v.base_voice_id and not v.emotion for v in cached)
            ):
                runtime_cached = load_cached_voices(self.voice_cache_path, tts_cfg, target_lang)
                if runtime_cached:
                    cached = runtime_cached
        except (ValueError, OSError):
            cached = None
        if cached is None:
            result = (False, frozenset[str]())
        else:
            result = (True, frozenset(v.id for v in cached if not v.base_voice_id and not v.emotion))
        with self._lock:
            if len(self._voice_catalog_hint_cache) >= 16:
                self._voice_catalog_hint_cache.pop(next(iter(self._voice_catalog_hint_cache)), None)
            self._voice_catalog_hint_cache[hint_key] = result
        return _TtsCatalogSnapshot(identity, tts_cfg.engine, result[0], result[1], {}, {})

    def _compute_expected_audio_fingerprints(
        self,
        project: Project,
        chapters: Sequence[Chapter],
        target_lang: str,
        snapshot: _TtsCatalogSnapshot,
    ) -> dict[int, str | None] | None:
        """Compute authoritative expected audio fingerprints for current=1 recipe-backed chapters.

        Returns None when TTS configuration is unavailable (preserving legacy playable archives).
        """
        if not snapshot.identity:
            return None
        if not chapters:
            return {}
        chapter_ids = [c.id for c in chapters]
        audio_rows: dict[int, str] = {}
        for offset in range(0, len(chapter_ids), 900):
            chunk = chapter_ids[offset:offset + 900]
            placeholders = ",".join("?" * len(chunk))
            for cid, fp in project.db.execute(
                f"SELECT chapter, fingerprint FROM audio WHERE version=? AND current=1 AND chapter IN ({placeholders})",
                (target_lang, *chunk),
            ).fetchall():
                audio_rows[int(cid)] = str(fp or "")
        if not audio_rows:
            return {}
        assignments = project.voice_assignments(target_lang, snapshot.engine)
        voices_arg: set[str] | None = set(snapshot.base_voice_ids) if snapshot.catalog_loaded else None
        emotions_arg = snapshot.emotion_voices if snapshot.engine == "omnivoice" else None
        revisions_arg = snapshot.voice_revisions if snapshot.engine == "omnivoice" else None
        expected: dict[int, str | None] = {}
        fallback_source = project.setting("source_language", "").strip()
        for ch in chapters:
            stored_fp = audio_rows.get(ch.id)
            if not stored_fp or not is_recipe_fingerprint(stored_fp):
                continue
            ch_source = source_language_for_volume(project, ch.volume_id) or fallback_source
            reading_lang = _language_for_role(target_lang, ch_source)
            expected[ch.id] = expected_chapter_audio_fingerprint(
                project,
                ch,
                target_lang,
                snapshot.identity,
                reading_lang,
                voices_arg,
                emotion_voices=emotions_arg,
                voice_revisions=revisions_arg,
                assignments=assignments,
            )
        return expected

    @staticmethod
    def _make_audio_revision(
        active_run_number: int,
        file_size: int,
        file_mtime_ns: int,
        fingerprint: str = "",
    ) -> str:
        raw = f"{active_run_number}:{file_size}:{file_mtime_ns}:{fingerprint}".encode("utf-8")
        return hashlib.sha256(raw).hexdigest()[:24]

    @staticmethod
    def _is_project_externally_locked(root: Path) -> bool:
        """Non-mutating check for whether another open handle currently holds .project.lock."""
        lock_path = root / ".project.lock"
        if _is_reparse_or_symlink(lock_path) or not lock_path.is_file():
            return False
        try:
            resolved_lock = lock_path.resolve()
            resolved_root = root.resolve()
            if resolved_lock.parent != resolved_root or resolved_lock.name != ".project.lock":
                return False
            handle = lock_path.open("rb")
        except OSError:
            return False
        with handle:
            try:
                if sys.platform == "win32":
                    import msvcrt

                    handle.seek(0)
                    msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
                    try:
                        return False
                    finally:
                        try:
                            handle.seek(0)
                            msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)
                        except OSError:
                            pass
                else:
                    import fcntl

                    fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    try:
                        return False
                    finally:
                        try:
                            fcntl.flock(handle, fcntl.LOCK_UN)
                        except OSError:
                            pass
            except OSError as exc:
                if sys.platform == "win32":
                    return exc.errno in {errno.EACCES, errno.EDEADLK, errno.EAGAIN} or isinstance(
                        exc, (PermissionError, BlockingIOError)
                    )
                return exc.errno in {errno.EAGAIN, errno.EWOULDBLOCK, errno.EACCES} or isinstance(
                    exc, BlockingIOError
                )

    def _resolve_persisted_job_dict(
        self,
        project_id: str,
        root: Path,
        project: Project,
        *,
        active_run_number: int,
    ) -> dict[str, Any]:
        """Resolve read-only studio_job state consistently without mutating disk or racing active locks."""
        with self._lock:
            live_job = self._jobs.get(project_id)
            if live_job is not None:
                return live_job.to_dict()
        persisted: dict[str, Any] | None = None
        try:
            persisted = project.get_studio_job()
        except (OSError, sqlite3.Error, ValueError):
            persisted = None
        if persisted is None:
            return _ProjectJob(project_id).to_dict()

        raw_state = str(persisted.get("state") or "idle").strip().lower() or "idle"
        effective_state = raw_state
        if raw_state in {"running", "pausing"}:
            with self._lock:
                live_job = self._jobs.get(project_id)
                if live_job is not None:
                    return live_job.to_dict()
            if not self._is_project_externally_locked(root):
                effective_state = "paused"

        raw_intent: Any = persisted.get("intent")
        intent: dict[str, Any] = dict(raw_intent) if is_dict(raw_intent) else {}
        empty_chapters: list[int] = []
        empty_logs: list[dict[str, str]] = []
        return {
            "job_id": persisted["job_id"],
            "production_id": intent.get("production_id"),
            "status": effective_state,
            "active": False,
            "mode": str(intent.get("mode", "")),
            "phase": persisted["current_phase"] or None,
            "rerun": bool(intent.get("rerun", False)),
            "volume_id": intent.get("volume_id"),
            "chapter_id": intent.get("chapter_id"),
            "run_number": active_run_number,
            "target_language": str(intent.get("target_language") or intent.get("version") or DEFAULT_EDITION_LANGUAGE),
            "voice_strategy": str(intent.get("voice_strategy", "ai")),
            "progress_done": 0,
            "progress_total": 0,
            "changed_chapter_ids": empty_chapters,
            "message": "",
            "error": "",
            "recovery_hint": "",
            "uncertain": effective_state == "uncertain",
            "started_at": None,
            "updated_at": persisted["updated_at"],
            "recent_logs": empty_logs,
        }

    def _with_request_issues(self, root: Path, project_id: str, run_number: int, job: dict[str, Any]) -> dict[str, Any]:
        if job.get('status') in ('uncertain', 'error') and job.get('job_id') and job.get('phase'):
            log = root / 'chat-errors.jsonl'
            job['request_issues'] = request_issues(
                self.usage_path, project_id, run_number, job['job_id'], job['phase'],
                diagnostics_path=log if log.is_file() and not _is_reparse_or_symlink(log) else None)
        return job

    def get_project_job(
        self,
        project_id: str,
        *,
        expected_run_number: int | None = None,
    ) -> dict[str, Any]:
        """Lightweight job poll: never loads reader text or voice catalog."""
        validated_run = _validate_optional_expected_run(expected_run_number)
        root = self._resolve_project_root(project_id)
        try:
            with self._project_read_lease(root):
                with self._lock:
                    job = self._jobs.get(project_id)
                    job_dict = job.to_dict() if job is not None else None
                if job_dict is not None:
                    active_run_number = _read_active_run_number(root)
                    if validated_run is not None and active_run_number != validated_run:
                        raise WebServiceError(
                            t(
                                "Tab này đang hiển thị phiên bản #{expected_run_number}, nhưng dự án hiện đang ở phiên bản #{active_run_number}.",
                                expected_run_number=validated_run,
                                active_run_number=active_run_number,
                            ),
                            status=409,
                            code="stale_run",
                            details={
                                "active_run_number": active_run_number,
                                "expected_run_number": validated_run,
                            },
                        )
                else:
                    with self._readonly_project(project_id, root) as ro:
                        active_run_number = self._project_bound_run_number(ro)
                        if validated_run is not None and active_run_number != validated_run:
                            raise WebServiceError(
                                t(
                                    "Tab này đang hiển thị phiên bản #{expected_run_number}, nhưng dự án hiện đang ở phiên bản #{active_run_number}.",
                                    expected_run_number=validated_run,
                                    active_run_number=active_run_number,
                                ),
                                status=409,
                                code="stale_run",
                                details={
                                    "active_run_number": active_run_number,
                                    "expected_run_number": validated_run,
                                },
                            )
                        job_dict = self._resolve_persisted_job_dict(
                            project_id,
                            root,
                            ro,
                            active_run_number=active_run_number,
                        )
                return {
                    "project_id": project_id,
                    "active_run_number": active_run_number,
                    "job": self._with_request_issues(root, project_id, active_run_number, job_dict),
                }
        except WebServiceError:
            raise
        except (OSError, sqlite3.Error, ValueError) as exc:
            raise WebServiceError(
                t("Không đọc được trạng thái tác vụ dự án: {detail}", detail=exc),
                status=400,
                code="job_read_error",
            ) from exc

    def get_project_detail(
        self,
        project_id: str,
        *,
        volume_id: int | None = None,
        use_saved_volume: bool = True,
    ) -> dict[str, Any]:
        root = self._resolve_project_root(project_id)
        try:
            with self._project_read_lease(root), _omni_detail_handoff():
                with self._readonly_project(project_id, root) as project, project.read_snapshot():
                    active_run_number = self._project_bound_run_number(project)
                    title = project_library.project_display_title(project)
                    target_lang = selected_edition_language(project)
                    volumes = project.volumes()
                    all_chapters = project.chapters()

                    selected_volume = resolve_selected_volume(
                        project,
                        volume_id,
                        use_saved_volume=use_saved_volume,
                        volumes=volumes,
                    )
                    scope_source = scope_source_summary(
                        project, volumes, selected_volume, target_lang
                    )
                    source_lang = scope_source.source_language

                    effective_settings = self._effective_project_settings(project)
                    readiness_report = self.evaluate_edition_readiness(
                        effective_settings,
                        target_lang,
                        project=project,
                    )

                    with self._lock:
                        job = self._jobs.get(project_id)
                        live_job_dict = job.to_dict() if job is not None else None
                        job_active = job.active if job is not None else False
                        (
                            active_phase,
                            active_phase_skip_if_complete,
                            busy_message,
                        ) = _resolve_scoped_active_job(
                            job,
                            active_run_number=active_run_number,
                            selected_volume=selected_volume,
                            volumes_count=len(volumes),
                            all_chapters=all_chapters,
                        )
                    if live_job_dict is not None:
                        job_dict = live_job_dict
                    else:
                        job_dict = self._resolve_persisted_job_dict(
                            project_id,
                            root,
                            project,
                            active_run_number=active_run_number,
                        )

                    tts_snapshot = self._read_tts_catalog_snapshot(target_lang, project=project)
                    tts_identity = tts_snapshot.identity
                    catalog_loaded = tts_snapshot.catalog_loaded
                    base_voice_ids = set(tts_snapshot.base_voice_ids)
                    all_included = included_chapters(all_chapters, None)
                    expected_audio_fingerprints = self._compute_expected_audio_fingerprints(
                        project, all_included, target_lang, tts_snapshot
                    )
                    all_export_scopes = [str(v.id) for v in volumes] + ["all"]
                    valid_export_cids = project.valid_export_chapters(
                        target_lang,
                        all_export_scopes,
                        expected_fingerprints=expected_audio_fingerprints,
                    )

                    volume_titles = {v.id: v.title for v in volumes}
                    epub_sources = m4b_epub_sources(project)
                    volume_summaries: list[dict[str, Any]] = []
                    for vol in volumes:
                        vol_chapters = [c for c in all_chapters if c.volume_id == vol.id]
                        vol_inc = included_chapters(all_chapters, vol.id)
                        vol_audio = sum(
                            1
                            for c in vol_inc
                            if project.audio_current_path(
                                c.id,
                                target_lang,
                                allow_export=False,
                                expected_fingerprints=expected_audio_fingerprints,
                            )
                            is not None
                            or c.id in valid_export_cids
                        )
                        vol_src_info = scope_source.per_volume.get(
                            vol.id, volume_source_info(project, vol.id)
                        )
                        vol_src = vol_src_info.language
                        volume_summaries.append(
                            {
                                "id": vol.id,
                                "title": vol.title,
                                "m4b_title": m4b_epub_title(epub_sources[vol.id]) if vol.id in epub_sources else "",
                                "chapter_count": len(vol_chapters),
                                "included_count": len(vol_inc),
                                "current_audio_count": vol_audio,
                                "source_language": vol_src,
                                "source_language_label": _language_label(vol_src) if vol_src else "",
                                "source_confirmed": vol_src_info.confirmed,
                                "source_confirmation_required": vol_src_info.needs_confirmation,
                                "source_origin": vol_src_info.origin,
                                "mode": (
                                    "original"
                                    if is_original_language(vol_src, target_lang)
                                    else "translation"
                                ),
                            }
                        )

                    merged_run_number = self._project_bound_run_number(project)
                    merged_path = self._resolve_current_merged_audio(
                        project,
                        all_chapters,
                        selected_volume,
                        target_lang,
                        expected_fingerprints=expected_audio_fingerprints,
                        _fingerprints_supplied=True,
                    )
                    merged_rev = ""
                    if merged_path is not None:
                        merged_scope = self._merged_scope_for_path(merged_path, selected_volume)
                        merged_digest = project.merged_export_digest(target_lang, merged_scope)
                        resolved_merged = self._resolve_verified_audio_revision(
                            merged_path,
                            run_number=merged_run_number,
                            base_fingerprint=f"{target_lang}:{merged_path.name}",
                            persisted_digest=merged_digest,
                        )
                        if resolved_merged is None:
                            merged_path = None
                        else:
                            _, merged_rev = resolved_merged
                    merged_query = (
                        f"?volume_id={selected_volume}" if selected_volume is not None else "?volume_id=all"
                    )
                    merged_pin = f"&language={target_lang}&run={merged_run_number}&rev={merged_rev}"
                    merged_scope_label = (
                        volume_titles.get(selected_volume, t("Tập {volume_id}", volume_id=selected_volume))
                        if selected_volume is not None
                        else t("Toàn bộ truyện")
                    )
                    whole_book_path = (
                        merged_path
                        if selected_volume is None
                        else self._resolve_current_merged_audio(
                            project,
                            all_chapters,
                            None,
                            target_lang,
                            expected_fingerprints=expected_audio_fingerprints,
                            _fingerprints_supplied=True,
                        )
                    )
                    whole_book_rev = ""
                    if whole_book_path is not None:
                        if selected_volume is None and whole_book_path == merged_path and merged_rev:
                            whole_book_rev = merged_rev
                        else:
                            wb_scope = self._merged_scope_for_path(whole_book_path, None)
                            wb_digest = project.merged_export_digest(target_lang, wb_scope)
                            resolved_wb = self._resolve_verified_audio_revision(
                                whole_book_path,
                                run_number=merged_run_number,
                                base_fingerprint=f"{target_lang}:{whole_book_path.name}",
                                persisted_digest=wb_digest,
                            )
                            if resolved_wb is None:
                                whole_book_path = None
                            else:
                                _, whole_book_rev = resolved_wb
                    whole_book: dict[str, Any] | None = None
                    if whole_book_path is not None and whole_book_rev:
                        whole_book_pin = f"&language={target_lang}&run={merged_run_number}&rev={whole_book_rev}"
                        whole_book = {
                            "filename": whole_book_path.name,
                            "language": target_lang,
                            "audio_revision": whole_book_rev,
                            "stream_url": f"/api/projects/{project_id}/audio/merged?volume_id=all{whole_book_pin}",
                            "download_url": (
                                f"/api/projects/{project_id}/audio/merged?volume_id=all&download=1{whole_book_pin}"
                            ),
                            "timeline_url": (
                                f"/api/projects/{project_id}/audio/merged/timeline?volume_id=all{whole_book_pin}"
                            ),
                            "scope_label": t("Toàn bộ truyện"),
                        }
                    previous_export: dict[str, Any] | None = None
                    if merged_path is None:
                        from ..projects import edition_exports

                        resolved_prev = edition_exports.resolve_previous_export(
                            project,
                            target_lang,
                            selected_volume,
                            volumes_count=len(volumes),
                        )
                        if resolved_prev is not None:
                            try:
                                self._ensure_media_path_within(project, resolved_prev.path)
                            except WebServiceError:
                                resolved_prev = None
                        if resolved_prev is not None:
                            prev_rev = self._make_previous_export_revision(
                                merged_run_number,
                                language=target_lang,
                                scope=resolved_prev.receipt.scope,
                                filename=resolved_prev.receipt.filename,
                                file_size=resolved_prev.file_size,
                                sha256=resolved_prev.sha256,
                            )
                            prev_pin = f"&language={target_lang}&run={merged_run_number}&rev={prev_rev}"
                            prev_stream_url = (
                                f"/api/projects/{project_id}/audio/merged/previous{merged_query}{prev_pin}"
                            )
                            prev_download_url = (
                                f"/api/projects/{project_id}/audio/merged/previous{merged_query}&download=1{prev_pin}"
                            )
                            prev_timeline_url = (
                                f"/api/projects/{project_id}/audio/merged/previous/timeline{merged_query}{prev_pin}"
                            )
                            previous_export = {
                                "available": True,
                                "language": target_lang,
                                "language_label": _language_label(target_lang),
                                "scope": resolved_prev.receipt.scope,
                                "volume_id": selected_volume,
                                "scope_label": merged_scope_label,
                                "filename": resolved_prev.receipt.filename,
                                "audio_revision": prev_rev,
                                "url": prev_stream_url,
                                "stream_url": prev_stream_url,
                                "download_url": prev_download_url,
                                "timeline_url": prev_timeline_url,
                                "sha256": resolved_prev.sha256,
                                "archived_at": resolved_prev.receipt.archived_at,
                                "reason": resolved_prev.receipt.reason,
                                "stale": True,
                                "must_rebuild": True,
                            }
                    merged_audio: dict[str, Any] = {
                        "available": merged_path is not None,
                        "language": target_lang,
                        "filename": merged_path.name if merged_path is not None else "",
                        "audio_revision": merged_rev,
                        "download_url": (
                            f"/api/projects/{project_id}/audio/merged{merged_query}&download=1{merged_pin}"
                            if merged_path is not None
                            else None
                        ),
                        "stream_url": (
                            f"/api/projects/{project_id}/audio/merged{merged_query}{merged_pin}"
                            if merged_path is not None
                            else None
                        ),
                        "timeline_url": (
                            f"/api/projects/{project_id}/audio/merged/timeline{merged_query}{merged_pin}"
                            if merged_path is not None
                            else None
                        ),
                        "scope_label": merged_scope_label,
                        "all_scope_available": whole_book is not None,
                        "whole_book": whole_book,
                        "previous_export": previous_export,
                    }

                    chat_cfg = self._chat_config_for(project)
                    plan = evaluate_pipeline_plan(
                        project,
                        all_chapters,
                        selected_volume=selected_volume,
                        target_lang=target_lang,
                        readiness_report=readiness_report,
                        which_fn=self._which_fn,
                        job_active=job_active,
                        active_phase=active_phase,
                        active_run_number=active_run_number,
                        tts_identity=tts_identity,
                        catalog_loaded=catalog_loaded,
                        catalog_base_voice_ids=base_voice_ids,
                        merged_audio_available=merged_path is not None,
                        active_phase_skip_if_complete=active_phase_skip_if_complete,
                        busy_message=busy_message,
                        expected_audio_fingerprints=expected_audio_fingerprints,
                    )

                    uncertain_by_chapter: dict[int, dict[str, Any]] = {}
                    for item in plan.uncertain_items:
                        cid_u = item.get("chapter_id")
                        if isinstance(cid_u, int) and cid_u not in uncertain_by_chapter:
                            uncertain_by_chapter[cid_u] = item

                    chapter_items: list[dict[str, Any]] = []
                    current_audio_count = 0
                    chapter_audio_count = 0
                    merged_only_count = 0
                    translated_chapter_count = 0
                    analyzed_chapter_count = 0

                    for idx, ch in enumerate(plan.scoped_all, 1):
                        has_text = bool(ch.text.strip())
                        included = ch.included and has_text
                        word_count = len(ch.text.split()) if has_text else 0
                        analyze_st = project.status(ch.id, "analyze", "") if included else "omitted"
                        translate_st = project.status(ch.id, "translate", target_lang) if included else "omitted"

                        spans = project.spans(ch.id, target_lang) if included else []
                        translatable = [s for s in spans if s.text.strip()]
                        total_span_count = len(translatable)
                        translated_span_count = sum(
                            1
                            for s in translatable
                            if isinstance(s.translation, str) and bool(s.translation.strip()) and not s.stale
                        )
                        is_orig_ch = included and plan.chapter_is_original.get(ch.id, False)
                        if is_orig_ch:
                            translation_state = "original"
                        elif included and plan.chapter_translated.get(ch.id, False):
                            translation_state = "complete"
                        elif included and translated_span_count > 0:
                            translation_state = "partial"
                        else:
                            translation_state = "none"

                        chapter_audio_path = (
                            project.audio_current_path(
                                ch.id,
                                target_lang,
                                allow_export=False,
                                expected_fingerprints=expected_audio_fingerprints,
                            )
                            if included
                            else None
                        )
                        has_any_current = bool(
                            included and (chapter_audio_path is not None or ch.id in valid_export_cids)
                        )
                        merged_only = included and chapter_audio_path is None and has_any_current
                        own_path = project.audio_path(ch.id, target_lang)
                        stale_audio = (
                            included
                            and not has_any_current
                            and own_path.is_file()
                            and own_path.stat().st_size > 0
                        )
                        audio_rev = ""
                        duration_ms: int | None = None
                        if chapter_audio_path is not None:
                            audio_row = project.db.execute(
                                "SELECT fingerprint FROM audio WHERE chapter=? AND version=?",
                                (ch.id, target_lang),
                            ).fetchone()
                            audio_fp = str(audio_row[0]) if audio_row else ""
                            ch_digest = project.chapter_audio_digest(ch.id, target_lang)
                            resolved_ch = self._resolve_verified_audio_revision(
                                chapter_audio_path,
                                run_number=merged_run_number,
                                base_fingerprint=f"{target_lang}:{audio_fp}",
                                persisted_digest=ch_digest,
                            )
                            if resolved_ch is None:
                                chapter_audio_path = None
                            else:
                                cst, audio_rev = resolved_ch
                                idx_row = project.get_chapter_audio_index(ch.id, target_lang)
                                if (
                                    idx_row is not None
                                    and idx_row["audio_fingerprint"] == audio_fp
                                    and idx_row["file_size"] == cst.st_size
                                    and idx_row["file_mtime_ns"] == cst.st_mtime_ns
                                    and idx_row["sample_rate"] > 0
                                ):
                                    duration_ms = int(round(idx_row["frame_count"] * 1000 / idx_row["sample_rate"]))

                        if included:
                            if plan.chapter_analyzed.get(ch.id, False):
                                analyzed_chapter_count += 1
                            if plan.chapter_translated.get(ch.id, False):
                                translated_chapter_count += 1
                            if has_any_current:
                                current_audio_count += 1
                            if chapter_audio_path is not None:
                                chapter_audio_count += 1
                            elif merged_only:
                                merged_only_count += 1

                        ch_blocker: dict[str, Any] | None = None
                        if ch.id in plan.dialogue_issues_by_chapter:
                            d_issue = plan.dialogue_issues_by_chapter[ch.id]
                            ch_blocker = {
                                "code": "dialogue_narrator_speaker",
                                "message": t(
                                    "Có {count} đoạn thoại đang gắn SYS_NARRATOR.",
                                    count=d_issue["count"],
                                ),
                                "span_id": d_issue["first_span_id"],
                                "flagged_spans": list(d_issue["flagged_spans"]),
                            }
                        elif ch.id in uncertain_by_chapter:
                            u_item = uncertain_by_chapter[ch.id]
                            ch_blocker = {
                                "code": "uncertain_confirmation_required",
                                "message": t("Có yêu cầu AI chưa rõ kết quả cần xác nhận trước khi gửi lại."),
                                "phase": u_item["phase"],
                                "kind": u_item["kind"],
                            }

                        pin = (
                            f"language={target_lang}&run={merged_run_number}&rev={audio_rev}"
                            if audio_rev
                            else f"language={target_lang}&run={merged_run_number}"
                        )
                        audio_url = (
                            f"/api/projects/{project_id}/chapters/{ch.id}/audio?{pin}"
                            if chapter_audio_path is not None
                            else None
                        )
                        download_url = (
                            f"/api/projects/{project_id}/chapters/{ch.id}/audio?download=1&{pin}"
                            if chapter_audio_path is not None
                            else None
                        )
                        timeline_url = (
                            f"/api/projects/{project_id}/chapters/{ch.id}/audio/timeline?{pin}"
                            if chapter_audio_path is not None
                            else None
                        )

                        chapter_items.append(
                            {
                                "id": ch.id,
                                "index": idx,
                                "volume_id": ch.volume_id,
                                "volume_title": volume_titles.get(
                                    ch.volume_id, t("Tập {volume_id}", volume_id=ch.volume_id)
                                ),
                                "title": ch.title,
                                "included": ch.included,
                                "has_text": has_text,
                                "word_count": word_count,
                                "duration_ms": duration_ms,
                                "analyze_state": "done" if (included and plan.chapter_analyzed.get(ch.id)) else analyze_st,
                                "translate_state": (
                                    "skipped"
                                    if is_orig_ch
                                    else ("done" if (included and plan.chapter_translated.get(ch.id)) else translate_st)
                                ),
                                "translation_state": translation_state,
                                "translated_count": translated_span_count,
                                "total_span_count": total_span_count,
                                "audio_ready": chapter_audio_path is not None,
                                "audio_merged_only": merged_only,
                                "audio_stale": stale_audio,
                                "audio_revision": audio_rev,
                                "audio_url": audio_url,
                                "download_url": download_url,
                                "timeline_url": timeline_url,
                                "blocker": ch_blocker,
                            }
                        )

                    consent_data_notice, _, consent_cost_notice = consent_notices()
                    consent_granted = bool(chat_cfg is not None and project.has_consent(chat_cfg.base_url))
                    consent_info: dict[str, Any] = {
                        "required": bool(plan.needs_chat_any and chat_cfg is not None and not consent_granted),
                        "granted": consent_granted,
                        "endpoint": chat_cfg.base_url if chat_cfg is not None else "",
                        "model": chat_cfg.model if chat_cfg is not None else "",
                        "data_notice": consent_data_notice,
                        "cost_notice": consent_cost_notice,
                    }

                    audio_folder_path: Path | None = None
                    audio_folder_mp3_count = 0
                    try:
                        audio_folder_path, audio_folder_mp3_count = self._resolve_project_audio_folder(
                            project, target_lang
                        )
                    except WebServiceError:
                        audio_folder_path = None
                        audio_folder_mp3_count = 0
                    audio_folder_rel = ""
                    if audio_folder_path is not None:
                        try:
                            audio_folder_rel = audio_folder_path.relative_to(project.root.resolve()).as_posix()
                        except ValueError:
                            audio_folder_rel = ""
                    audio_folder_info: dict[str, Any] = {
                        "available": audio_folder_path is not None,
                        "mp3_count": audio_folder_mp3_count,
                        "relative_path": audio_folder_rel,
                        "has_chapter_audio": chapter_audio_count > 0,
                        "has_merged_audio": merged_path is not None,
                    }

                    with self._tts_config_lock:
                        override_pair = self._effective_edition_engine_override_locked(
                            project, target_lang
                        )
                    current_engine_override = override_pair[0] if override_pair is not None else ""
                    tts_engine_choices, tts_compatible = self._edition_tts_choices(
                        target_lang,
                        effective_engine=readiness_report.tts_engine,
                        current_override=current_engine_override,
                    )
                    edition_info: dict[str, Any] = {
                        "language": target_lang,
                        "language_label": _language_label(target_lang),
                        "source_language": source_lang,
                        "source_language_label": _language_label(source_lang) if source_lang else "",
                        "source_confirmed": scope_source.source_confirmed,
                        "source_confirmation_required": scope_source.source_confirmation_required,
                        "unconfirmed_volume_ids": list(scope_source.unconfirmed_volume_ids),
                        "mixed_source_languages": scope_source.mixed_source_languages,
                        "mode": scope_source.mode,
                        "audio_languages": configured_audio_languages(project),
                        "available_languages": list(CANONICAL_EDITION_LANGUAGES),
                        "tts_engine": readiness_report.tts_engine,
                        "tts_engine_override": current_engine_override,
                        "tts_engine_choices": tts_engine_choices,
                        "tts_compatible": tts_compatible,
                        "previous_export": previous_export,
                    }

                    return {
                        "id": project_id,
                        "title": title,
                        "active_run_number": active_run_number,
                        "supports_pipeline": plan.supports_pipeline,
                        "target_language": target_lang,
                        "target_language_label": _language_label(target_lang),
                        "source_language": source_lang,
                        "source_language_label": _language_label(source_lang) if source_lang else "",
                        "edition": edition_info,
                        "volumes": volume_summaries,
                        "selected_volume_id": selected_volume,
                        "phases": plan.phases,
                        "next_phase": plan.next_phase,
                        "pending_rerun": None if job_active else ProductionScope.for_target(
                            project, active_run_number, target_lang, selected_volume, None, plan.scoped_included,
                        ).pending(project),
                        "scope_revision": plan.scope_revision,
                        "dialogue_narrator_issues": plan.dialogue_issues,
                        "consent": consent_info,
                        "readiness": serialize_readiness(readiness_report),
                        "chapters": chapter_items,
                        "merged_audio": merged_audio,
                        "previous_export": previous_export,
                        "audio_folder": audio_folder_info,
                        "job": self._with_request_issues(root, project_id, active_run_number, job_dict),
                        "stats": {
                            "total_chapters": len(plan.scoped_all),
                            "included_chapters": len(plan.scoped_included),
                            "omitted_chapters": len(plan.scoped_all) - len(plan.scoped_included),
                            "analyzed_chapters": analyzed_chapter_count,
                            "translated_chapters": translated_chapter_count,
                            "current_audio_chapters": current_audio_count,
                            "chapter_audio_chapters": chapter_audio_count,
                            "merged_only_chapters": merged_only_count,
                        },
                    }
        except WebServiceError:
            raise
        except (OSError, sqlite3.Error, ValueError) as exc:
            raise WebServiceError(
                t("Không đọc được dữ liệu dự án: {detail}", detail=exc),
                status=400,
                code="project_read_error",
            ) from exc

    # ------------------------------------------------------------------
    # Multilingual edition & per-volume source language updates
    # ------------------------------------------------------------------

    @staticmethod
    def _materialize_original_chapters(
        project: Project,
        chapters: Sequence[Chapter],
        target_lang: str,
        *,
        skip_if_current_audio: bool = False,
    ) -> int:
        """Idempotently materialize exact original span text for analyzed original-language chapters (0 AI)."""
        if not is_supported_edition(target_lang):
            return 0
        materialized = 0
        for ch in chapters:
            if not ch.included or not ch.text.strip():
                continue
            if not is_original_language(
                source_language_for_volume(project, ch.volume_id),
                target_lang,
            ):
                continue
            if needs_scene(project, ch.id):
                continue
            if skip_if_current_audio:
                cur_audio = project.db.execute(
                    "SELECT 1 FROM audio WHERE chapter=? AND version=? AND current=1 LIMIT 1",
                    (ch.id, target_lang),
                ).fetchone()
                if cur_audio is not None:
                    continue
            updated = project.materialize_original_translations(ch.id, target_lang)
            materialized += updated
            if project.status(ch.id, "translate", target_lang) != "done":
                with project.script_transaction():
                    project.db.execute(
                        "INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)",
                        (ch.id, "translate", target_lang, "done"),
                    )
        return materialized

    @classmethod
    def _materialize_original_scope(
        cls,
        project: Project,
        target_lang: str,
        *,
        volume_id: int | None,
        chapter_id: int | None,
    ) -> int:
        scoped = included_chapters(project.chapters(), volume_id)
        targets = [c for c in scoped if c.id == chapter_id] if chapter_id is not None else scoped
        return cls._materialize_original_chapters(project, targets, target_lang)

    def update_project_edition(
        self,
        project_id: str,
        *,
        language: object,
        source_language: object = None,
        source_confirmed: object = None,
        tts_engine: object = _UNSET_EDITION_FIELD,
        volume_id: int | None = None,
        use_saved_volume: bool = True,
        expected_run_number: int | None = None,
        expected_language: str | None = None,
        expected_source_language: str | None = None,
        expected_tts_engine: str | None = None,
    ) -> dict[str, Any]:
        """Update selected edition language, per-edition TTS engine, and/or per-volume source language safely."""
        try:
            norm_lang = normalize_edition_language(language)
        except ValueError as exc:
            raise WebServiceError(
                t(
                    "Ngôn ngữ bản xuất bản không hợp lệ hoặc chưa được hỗ trợ (các mã hỗ trợ: {supported}).",
                    supported=", ".join(CANONICAL_EDITION_LANGUAGES),
                ),
                status=400,
                code="invalid_language",
            ) from exc

        norm_source: str | None = None
        if source_language is not None:
            try:
                norm_source = normalize_source_language(source_language)
            except ValueError as exc:
                raise WebServiceError(
                    t("Ngôn ngữ gốc của tập không hợp lệ."),
                    status=400,
                    code="invalid_source_language",
                ) from exc

        if source_confirmed is not None and not isinstance(source_confirmed, bool):
            raise WebServiceError(
                t("Trạng thái xác nhận ngôn ngữ gốc (source_confirmed) phải là giá trị boolean."),
                status=400,
                code="invalid_source_confirmed",
            )
        if source_confirmed is False and norm_source is not None:
            raise WebServiceError(
                t("Không thể gửi source_confirmed=false cùng với mã ngôn ngữ gốc cụ thể."),
                status=400,
                code="invalid_source_confirmed",
            )

        update_tts_engine = tts_engine is not _UNSET_EDITION_FIELD
        norm_tts_engine: str = ""
        if update_tts_engine:
            if tts_engine is None:
                norm_tts_engine = ""
            elif not isinstance(tts_engine, str):
                raise WebServiceError(
                    t("Bộ đọc TTS chỉ chấp nhận 'vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic'."),
                    status=400,
                    code="invalid_engine",
                )
            else:
                cleaned_eng = tts_engine.strip().lower()
                if not cleaned_eng or cleaned_eng == "auto":
                    norm_tts_engine = ""
                elif cleaned_eng not in _supported_tts_engines():
                    raise WebServiceError(
                        t("Bộ đọc TTS chỉ chấp nhận 'vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic'."),
                        status=400,
                        code="invalid_engine",
                    )
                else:
                    with self._tts_config_lock:
                        eng_status = self._engine_edition_status_locked(cleaned_eng, norm_lang)
                    if not eng_status["compatible"]:
                        raise WebServiceError(
                            t(
                                "Bộ đọc '{engine}' không hỗ trợ ngôn ngữ bản '{language}'.",
                                engine=cleaned_eng,
                                language=norm_lang,
                            ),
                            status=400,
                            code="incompatible_tts_engine",
                            details={"engine": cleaned_eng, "language": norm_lang},
                        )
                    norm_tts_engine = cleaned_eng

        validated_run = _validate_optional_expected_run(expected_run_number)
        validated_expected_lang = _validate_optional_expected_language(expected_language)
        validated_expected_source = _parse_optional_expected_source(
            {"expected_source_language": expected_source_language}
            if expected_source_language is not None
            else {}
        )
        validated_expected_tts = _parse_optional_expected_tts_engine(
            {"expected_tts_engine": expected_tts_engine}
            if expected_tts_engine is not None
            else {}
        )

        root = self._resolve_project_root(project_id)
        with self._exclusive_write(project_id):
            project = self._open_writable_project(root)
            try:
                active_run_number = (
                    _assert_expected_run(project, validated_run)
                    if validated_run is not None
                    else _writable_active_run_number(project)
                )
                current_lang = (
                    _assert_expected_language(
                        project,
                        validated_expected_lang,
                        active_run_number=active_run_number,
                    )
                    if validated_expected_lang is not None
                    else selected_edition_language(project)
                )
                volumes = project.volumes()
                valid_ids = {v.id for v in volumes}
                if volume_id is not None and volume_id not in valid_ids:
                    raise WebServiceError(
                        t("Tập đã chọn không tồn tại trong dự án."),
                        status=400,
                        code="invalid_volume",
                    )

                if validated_expected_source is not None:
                    check_vol = (
                        volume_id
                        if volume_id is not None
                        else (volumes[0].id if len(volumes) == 1 else None)
                    )
                    actual_source = source_language_for_volume(project, check_vol)
                    if actual_source != validated_expected_source:
                        raise WebServiceError(
                            t("Ngôn ngữ gốc của tập đã thay đổi ở tab khác. Hãy tải lại dự án trước khi thao tác."),
                            status=409,
                            code="stale_edition",
                            details={
                                "active_run_number": active_run_number,
                                "actual_source_language": actual_source,
                                "expected_source_language": validated_expected_source,
                            },
                        )

                if validated_expected_tts is not None:
                    with self._tts_config_lock:
                        cur_override_pair = self._effective_edition_engine_override_locked(
                            project, current_lang
                        )
                    cur_override = cur_override_pair[0] if cur_override_pair is not None else ""
                    actual_eff_engine = self.resolve_edition_tts(current_lang, project=project)[0]
                    matches_expected = (
                        (validated_expected_tts == "" and cur_override == "")
                        or (validated_expected_tts != "" and (
                            cur_override == validated_expected_tts
                            or actual_eff_engine == validated_expected_tts
                        ))
                    )
                    if not matches_expected:
                        raise WebServiceError(
                            t("Bộ đọc TTS của bản này đã thay đổi ở tab khác. Hãy tải lại dự án trước khi thao tác."),
                            status=409,
                            code="stale_edition",
                            details={
                                "active_run_number": active_run_number,
                                "actual_tts_engine": actual_eff_engine,
                                "actual_tts_engine_override": cur_override,
                                "expected_tts_engine": validated_expected_tts,
                            },
                        )

                target_source_vol: int | None = None
                if norm_source is not None:
                    if volume_id is not None:
                        target_source_vol = volume_id
                    elif len(volumes) == 1:
                        target_source_vol = volumes[0].id
                    else:
                        raise WebServiceError(
                            t(
                                "Dự án có nhiều tập; cần chỉ định mã tập (volume_id) khi cập nhật ngôn ngữ gốc."
                            ),
                            status=400,
                            code="invalid_volume",
                        )

                with project.script_transaction():
                    set_selected_edition_language(project, norm_lang)
                    if update_tts_engine:
                        set_edition_tts_engine_override(
                            project,
                            norm_lang,
                            norm_tts_engine,
                            allow_catalog_override=True,
                        )
                    if target_source_vol is not None and norm_source is not None:
                        record_volume_source_language(
                            project,
                            target_source_vol,
                            norm_source,
                            origin="manual",
                        )
                    if not project.setting("quick_import_state"):
                        project.set_setting("quick_import_state", "ready")

                    self._materialize_original_chapters(
                        project,
                        project.chapters(),
                        norm_lang,
                        skip_if_current_audio=True,
                    )

                with self._lock:
                    self._invalidate_project_uncertain_tokens_locked(project_id)
            finally:
                project.close()

        return self.get_project_detail(
            project_id,
            volume_id=volume_id,
            use_saved_volume=use_saved_volume,
        )

    # ------------------------------------------------------------------
    # Project creation & volume import
    # ------------------------------------------------------------------

    @staticmethod
    def preview_import_source_language(temp_path: Path) -> str | None:
        """Return a supported source language suggested by the uploaded book's metadata."""
        if temp_path.suffix.lower() != ".epub":
            return None
        detected = reliable_epub_source_language(read_epub_source_language(temp_path))
        return detected if is_supported_edition(detected) else None

    def create_project_from_upload(
        self,
        original_filename: str,
        temp_path: Path,
        *,
        title: str | None = None,
        source_language: str | None = None,
        audio_language: str | None = None,
    ) -> dict[str, Any]:
        """Create a Quick-mode project with the source and initial audio edition selected."""
        _, safe_stem = sanitize_upload_filename(original_filename)
        try:
            confirmed_source = normalize_source_language(source_language) if source_language is not None else None
        except ValueError as exc:
            raise WebServiceError(
                t("Ngôn ngữ gốc của tập không hợp lệ."), status=400, code="invalid_source_language"
            ) from exc
        try:
            selected_audio = normalize_edition_language(audio_language) if audio_language is not None else None
        except ValueError as exc:
            raise WebServiceError(
                t(
                    "Ngôn ngữ bản xuất bản không hợp lệ hoặc chưa được hỗ trợ (các mã hỗ trợ: {supported}).",
                    supported=", ".join(CANONICAL_EDITION_LANGUAGES),
                ),
                status=400,
                code="invalid_audio_language",
            ) from exc

        try:
            display_name = project_library.checked_title((title or safe_stem)[:160])
        except ValueError as exc:
            raise WebServiceError(localize_known_core_error(str(exc)), status=400, code="invalid_title") from exc

        try:
            if temp_path.suffix.lower() == ".epub":
                drafts, raw_source = load_epub(temp_path)
            else:
                drafts, raw_source = load_story(temp_path), None
        except ValueError as exc:
            raise WebServiceError(
                t("Không đọc được tệp sách: {detail}", detail=exc),
                status=400,
                code="invalid_story_file",
            ) from exc

        book_language = confirmed_source or reliable_epub_source_language(raw_source)
        if selected_audio is None:
            selected_audio = book_language if book_language and is_supported_edition(book_language) else TARGET
        source_origin: SourceOrigin = "unknown"
        if confirmed_source is not None:
            source_origin = "manual"
        elif book_language is not None:
            source_origin = "epub_metadata"

        project = project_library.create_named(self.library_dir, display_name)
        project_root = project.root
        project_id = project_root.name
        try:
            defaults = MachineDefaults(self.machine)
            for key, value in defaults.quick_initial_settings().items():
                if value and not project.setting(key):
                    project.set_setting(key, value)
            volume_id = project.append_volume(temp_path, drafts)
            with project.script_transaction():
                record_volume_source_language(project, volume_id, book_language, origin=source_origin)
                set_selected_edition_language(project, selected_audio, new_project=True)
                project.set_setting("quick_import_state", "ready")
        except BaseException as exc:
            project.close()
            shutil.rmtree(project_root, ignore_errors=True)
            if isinstance(exc, WebServiceError):
                raise
            raise WebServiceError(
                t("Không thể tạo dự án từ tệp tải lên: {detail}", detail=localize_known_core_error(str(exc))),
                status=400,
                code="import_failed",
            ) from exc
        else:
            project.close()

        return self.get_project_detail(project_id)

    def append_volume_from_upload(
        self,
        project_id: str,
        original_filename: str,
        temp_path: Path,
        *,
        expected_run_number: int | None = None,
        expected_language: str | None = None,
    ) -> dict[str, Any]:
        """Append a new EPUB/PDF volume to an existing local project."""
        sanitize_upload_filename(original_filename)
        validated_run = _validate_optional_expected_run(expected_run_number)
        validated_lang = _validate_optional_expected_language(expected_language)
        root = self._resolve_project_root(project_id)
        try:
            if temp_path.suffix.lower() == ".epub":
                drafts, raw_source = load_epub(temp_path)
            else:
                drafts, raw_source = load_story(temp_path), None
        except ValueError as exc:
            raise WebServiceError(
                t("Không đọc được tệp sách: {detail}", detail=exc),
                status=400,
                code="invalid_story_file",
            ) from exc

        reliable_source = (
            reliable_epub_source_language(raw_source)
            if temp_path.suffix.lower() == ".epub"
            else None
        )

        with self._exclusive_write(project_id):
            project = self._open_writable_project(root)
            try:
                active_run_number = (
                    _assert_expected_run(project, validated_run)
                    if validated_run is not None
                    else _writable_active_run_number(project)
                )
                if validated_lang is not None:
                    _assert_expected_language(
                        project,
                        validated_lang,
                        active_run_number=active_run_number,
                    )
                first = not project.volumes()
                volume_id = project.append_volume(
                    temp_path,
                    drafts,
                    select_quick_volume=not first,
                )
                with project.script_transaction():
                    if first:
                        defaults = MachineDefaults(self.machine)
                        for key, value in defaults.quick_initial_settings().items():
                            if value and not project.setting(key):
                                project.set_setting(key, value)
                        if not project.setting("target_language"):
                            project.set_setting("target_language", TARGET)
                        if is_supported_edition(selected_edition_language(project)):
                            project.set_setting("quick_import_state", "ready")
                    if reliable_source is not None:
                        record_volume_source_language(
                            project,
                            volume_id,
                            reliable_source,
                            origin="epub_metadata",
                        )
                    else:
                        record_volume_source_language(
                            project,
                            volume_id,
                            None,
                            origin="unknown",
                        )
            except WebServiceError:
                raise
            except (ValueError, sqlite3.Error, OSError) as exc:
                raise WebServiceError(
                    localize_known_core_error(str(exc)),
                    status=400,
                    code="append_failed",
                ) from exc
            finally:
                project.close()

        return self.get_project_detail(project_id, volume_id=volume_id, use_saved_volume=False)

    # ------------------------------------------------------------------
    # AI consent (frozen snapshot verification)
    # ------------------------------------------------------------------

    def grant_consent(
        self,
        project_id: str,
        endpoint: str,
        *,
        volume_id: int | None = None,
        use_saved_volume: bool = True,
        expected_run_number: int | None = None,
        expected_model: str | None = None,
        expected_language: str | None = None,
        scope_revision: str | None = None,
    ) -> dict[str, Any]:
        root = self._resolve_project_root(project_id)
        try:
            normalized = normalize_base_url(endpoint)
        except ValueError as exc:
            raise WebServiceError(
                t("Địa chỉ máy chủ AI không hợp lệ: {detail}", detail=exc),
                status=400,
                code="invalid_endpoint",
            ) from exc
        normalized_model = normalize_expected_model(expected_model)
        validated_lang = _validate_optional_expected_language(expected_language)

        with self._exclusive_write(project_id):
            project = self._open_writable_project(root)
            try:
                active_run_number = (
                    _assert_expected_run(project, expected_run_number)
                    if expected_run_number is not None
                    else _writable_active_run_number(project)
                )
                target_lang = (
                    _assert_expected_language(
                        project,
                        validated_lang,
                        active_run_number=active_run_number,
                    )
                    if validated_lang is not None
                    else selected_edition_language(project)
                )
                selected_volume = resolve_selected_volume(
                    project,
                    volume_id,
                    use_saved_volume=use_saved_volume,
                )

                if scope_revision is not None:
                    all_chapters = project.chapters()
                    eff_settings = self._effective_project_settings(project)
                    readiness_report = self.evaluate_edition_readiness(
                        eff_settings,
                        target_lang,
                        project=project,
                    )
                    tts_snapshot = self._read_tts_catalog_snapshot(target_lang, project=project)
                    tts_identity = tts_snapshot.identity
                    catalog_loaded = tts_snapshot.catalog_loaded
                    base_voice_ids = set(tts_snapshot.base_voice_ids)
                    scoped_included = included_chapters(all_chapters, selected_volume)
                    expected_audio_fingerprints = self._compute_expected_audio_fingerprints(
                        project, scoped_included, target_lang, tts_snapshot
                    )
                    merged_path = self._resolve_current_merged_audio(
                        project,
                        all_chapters,
                        selected_volume,
                        target_lang,
                        expected_fingerprints=expected_audio_fingerprints,
                        _fingerprints_supplied=True,
                    )
                    plan = evaluate_pipeline_plan(
                        project,
                        all_chapters,
                        selected_volume=selected_volume,
                        target_lang=target_lang,
                        readiness_report=readiness_report,
                        which_fn=self._which_fn,
                        job_active=False,
                        active_phase=None,
                        active_run_number=active_run_number,
                        tts_identity=tts_identity,
                        catalog_loaded=catalog_loaded,
                        catalog_base_voice_ids=base_voice_ids,
                        merged_audio_available=merged_path is not None,
                        expected_audio_fingerprints=expected_audio_fingerprints,
                    )
                    if plan.scope_revision != scope_revision:
                        raise WebServiceError(
                            t(
                                "Trạng thái dự án đã thay đổi so với lúc hiển thị hộp thoại xác nhận. Hãy tải lại rồi xác nhận lại."
                            ),
                            status=409,
                            code="stale_revision",
                            details={
                                "resource": "scope",
                                "current_revision": plan.scope_revision,
                                "expected_revision": scope_revision,
                            },
                        )

                eff = self._effective_project_settings(project)
                cfg = self._chat_config_for(project)
                if cfg is None:
                    raise WebServiceError(
                        t(
                            "Dự án chưa có cấu hình máy chủ AI hợp lệ. Hãy mở Cài đặt để nhập địa chỉ máy chủ và tên mô hình trước."
                        ),
                        status=422,
                        code="missing_ai_config",
                    )
                if cfg.base_url != normalized:
                    raise WebServiceError(
                        t("Địa chỉ xác nhận không khớp cấu hình máy chủ AI hiện tại của dự án."),
                        status=409,
                        code="endpoint_mismatch",
                        details={"expected_endpoint": cfg.base_url},
                    )
                if normalized_model is not None and cfg.model != normalized_model:
                    assert_expected_ai_config(
                        cfg,
                        expected_endpoint=normalized,
                        expected_model=normalized_model,
                        active_run_number=active_run_number,
                    )
                if not eff.has_project_ai:
                    defaults = MachineDefaults(self.machine)
                    for key, value in defaults.quick_initial_settings().items():
                        if value and not project.setting(key):
                            project.set_setting(key, value)
                    if not project.setting("base_url"):
                        project.set_setting("base_url", cfg.base_url)
                    if not project.setting("model"):
                        project.set_setting("model", cfg.model)
                project.allow_endpoint(cfg.base_url)
            finally:
                project.close()
        return self.get_project_detail(
            project_id,
            volume_id=volume_id,
            use_saved_volume=use_saved_volume,
        )

    # ------------------------------------------------------------------
    # Unified 5-Phase Studio pipeline execution, uncertain tokens & pause
    # ------------------------------------------------------------------

    def _build_chat_client(
        self,
        config: ChatConfig,
        *,
        api_key: str | None = None,
        timeout: float | None = None,
        usage_run: UsageRun | None = None,
    ) -> ChatClient:
        def on_usage(
            kind: str,
            incoming: int | None,
            outgoing: int | None,
            context: UsageContext,
        ) -> None:
            if usage_run is not None:
                usage_run.record(kind, incoming, outgoing, context)
                return
            try:
                record_usage(self.usage_path, kind, incoming, outgoing, **context)
            except (OSError, sqlite3.Error):
                pass

        resolved_key = self._get_secret(config.base_url) if api_key is None else api_key
        if self._chat_factory is not None:
            return self._chat_factory(config, resolved_key, on_usage)
        if timeout is not None:
            return ChatClient(config, resolved_key, timeout=timeout, on_usage=on_usage)
        return ChatClient(config, resolved_key, on_usage=on_usage,
                          on_rejection=usage_run.reject if usage_run is not None else None)

    @staticmethod
    def _uncertain_items_signature(items: list[dict[str, Any]]) -> str:
        canonical = [
            (
                str(item.get("phase", "")),
                item.get("chapter_id"),
                item.get("volume_id"),
                str(item.get("kind", "")),
                str(item.get("version", "")),
                int(item.get("unit", 0)),
                str(item.get("fingerprint", "")),
            )
            for item in items
        ]
        return hashlib.sha256(
            repr(canonical).encode("utf-8")
        ).hexdigest()

    def _invalidate_project_uncertain_tokens_locked(self, project_id: str) -> None:
        stale = [tok for tok, entry in self._uncertain_tokens.items() if entry.project_id == project_id]
        for tok in stale:
            self._uncertain_tokens.pop(tok, None)

    def _issue_uncertain_token(
        self,
        *,
        project_id: str,
        active_run_number: int,
        scope_revision: str,
        endpoint: str,
        model: str,
        phase: str,
        items: list[dict[str, Any]],
        target_language: str = DEFAULT_EDITION_LANGUAGE,
        execution_key: str = "",
    ) -> str:
        work_keys = frozenset(
            (int(item["chapter_id"]), str(item["kind"]), str(item["version"]), int(item["unit"]))
            for item in items
            if isinstance(item.get("chapter_id"), int)
        )
        allow_voice = any(item.get("phase") == "assign_voices" or item.get("kind") == "voice" for item in items)
        sig = self._uncertain_items_signature(items)
        token_value = secrets.token_urlsafe(24)
        entry = _UncertainRetryToken(
            token=token_value,
            project_id=project_id,
            active_run_number=active_run_number,
            scope_revision=scope_revision,
            endpoint=endpoint,
            model=model,
            phase=phase,
            items_signature=sig,
            execution_key=execution_key,
            work_keys=work_keys,
            allow_voice_retry=allow_voice,
            created_at=monotonic(),
            target_language=target_language,
        )
        with self._lock:
            self._invalidate_project_uncertain_tokens_locked(project_id)
            self._uncertain_tokens[token_value] = entry
        return token_value

    def _consume_uncertain_token(
        self,
        token_value: str,
        *,
        project_id: str,
        active_run_number: int,
        scope_revision: str,
        endpoint: str,
        model: str,
        items: list[dict[str, Any]],
        target_language: str = DEFAULT_EDITION_LANGUAGE,
        execution_key: str = "",
    ) -> tuple[set[tuple[int, str, str, int]], bool]:
        """Consume a one-use retry token immediately; verify frozen snapshot and exact uncertain units."""
        with self._lock:
            entry = self._uncertain_tokens.pop(token_value, None)
            # Any retry attempt also invalidates older tokens for this project.
            self._invalidate_project_uncertain_tokens_locked(project_id)
        if entry is None or entry.project_id != project_id:
            raise WebServiceError(
                t("Mã xác nhận gửi lại (retry_token) không hợp lệ, đã được sử dụng hoặc đã hết hạn."),
                status=409,
                code="invalid_retry_token",
            )
        actual_sig = self._uncertain_items_signature(items)
        if (
            entry.active_run_number != active_run_number
            or entry.target_language != target_language
            or entry.scope_revision != scope_revision
            or entry.endpoint != endpoint
            or entry.model != model
            or entry.items_signature != actual_sig
            or entry.execution_key != execution_key
        ):
            raise WebServiceError(
                t(
                    "Ngữ cảnh dự án hoặc danh sách yêu cầu chưa rõ đã thay đổi kể từ khi tạo mã xác nhận. "
                    "Hãy kiểm tra lại và xác nhận lại trước khi gửi lại."
                ),
                status=409,
                code="invalid_retry_token",
                details={
                    "active_run_number": active_run_number,
                    "target_language": target_language,
                    "scope_revision": scope_revision,
                    "endpoint": endpoint,
                    "model": model,
                },
            )
        return set(entry.work_keys), entry.allow_voice_retry

    def start_run(
        self,
        project_id: str,
        *,
        mode: str = "continue",
        phase: str | None = None,
        volume_id: int | None = None,
        chapter_id: int | None = None,
        expected_run_number: int | None = None,
        expected_language: str | None = None,
        scope_revision: str | None = None,
        expected_endpoint: str | None = None,
        expected_model: str | None = None,
        voice_strategy: str = "ai",
        repair_speakers: bool = False,
        rerun: bool = False,
        retry_token: str | None = None,
        resume_production_id: str | None = None,
    ) -> tuple[int, dict[str, Any]]:
        """Start normal work, a bounded rerun, or the remainder of a pinned rerun."""
        if type(rerun) is not bool:
            raise WebServiceError(
                t("Tham số chạy lại (rerun) phải là giá trị boolean (true hoặc false)."),
                status=400,
                code="invalid_rerun",
            )
        clean_mode, clean_phase = _parse_execution(
            mode, phase, rerun, chapter_id, repair_speakers, resume_production_id,
        )
        clean_strategy = voice_strategy.strip().lower()
        if clean_strategy not in {"ai", "local"}:
            raise WebServiceError(
                t("Chiến lược gán giọng (voice_strategy) phải là 'ai' hoặc 'local'."),
                status=400,
                code="invalid_voice_strategy",
            )
        if chapter_id is not None:
            if chapter_id <= 0:
                raise WebServiceError(t("Mã chương (chapter_id) không hợp lệ."), status=400, code="invalid_chapter")
            if clean_phase == "merge_export":
                raise WebServiceError(
                    t("Bước 5. Ghép audio áp dụng cho toàn tập hoặc toàn truyện, không nhận chapter_id đơn lẻ."),
                    status=400,
                    code="invalid_chapter_scope",
                )
        validated_expected_run = _validate_optional_expected_run(expected_run_number)
        validated_expected_lang = _validate_optional_expected_language(expected_language)
        normalized_expected_endpoint = normalize_expected_endpoint(expected_endpoint)
        normalized_expected_model = normalize_expected_model(expected_model)
        clean_scope_rev = scope_revision.strip() if isinstance(scope_revision, str) and scope_revision.strip() else None
        clean_retry_token = retry_token.strip() if isinstance(retry_token, str) and retry_token.strip() else None

        root = self._resolve_project_root(project_id)
        project_key = _canonical_project_key(root)

        with self._lock:
            if self._is_project_busy_locked(project_id, project_key):
                raise WebServiceError(
                    t("Dự án đang chạy nền hoặc đang có tác vụ khác. Bạn có thể theo dõi tiến độ hoặc bấm Tạm dừng."),
                    status=409,
                    code="project_busy",
                )
            self._write_busy.add(project_id)
            self._write_busy_keys.add(project_key)

        owner: Project | None = None
        try:
            owner = self._open_writable_project(root)
            active_run_number = (
                _assert_expected_run(owner, validated_expected_run)
                if validated_expected_run is not None
                else _writable_active_run_number(owner)
            )
            target_lang = (
                _assert_expected_language(
                    owner,
                    validated_expected_lang,
                    active_run_number=active_run_number,
                )
                if validated_expected_lang is not None
                else selected_edition_language(owner)
            )
            if not is_supported_edition(target_lang):
                unsupported_msg = t(
                    "Ngôn ngữ đích '{target_lang}' chưa được Studio web hỗ trợ (các mã hỗ trợ: {supported}).",
                    target_lang=target_lang,
                    supported=", ".join(CANONICAL_EDITION_LANGUAGES),
                )
                raise WebServiceError(
                    unsupported_msg,
                    status=400,
                    code="unsupported_language",
                )

            volumes = owner.volumes()
            valid_volume_ids = {v.id for v in volumes}
            if volume_id is not None and volume_id not in valid_volume_ids:
                raise WebServiceError(
                    t("Tập đã chọn không tồn tại trong dự án."),
                    status=400,
                    code="invalid_volume",
                )
            all_chapters = owner.chapters()
            scoped = included_chapters(all_chapters, volume_id)
            if not scoped:
                raise WebServiceError(
                    t("Chưa có chương nào được bật trong phạm vi này."),
                    status=400,
                    code="no_chapters",
                )
            target_chapter: Chapter | None = None
            if chapter_id is not None:
                target_chapter = next((c for c in scoped if c.id == chapter_id), None)
                if target_chapter is None:
                    raise WebServiceError(
                        t("Chương đã chọn không tồn tại, chưa bật hoặc không thuộc phạm vi tập đang chọn."),
                        status=400,
                        code="invalid_chapter",
                    )

            target_chapters = [target_chapter] if target_chapter is not None else scoped
            production_scope = ProductionScope.for_target(
                owner, active_run_number, target_lang, volume_id, chapter_id, target_chapters,
            )
            prior = production_scope.load(owner)
            execution_mode = clean_mode
            if resume_production_id is not None:
                if prior is None or prior.id != resume_production_id or prior.mode == "continue":
                    raise WebServiceError(
                        t("Lần sản xuất đã thay đổi. Hãy tải lại dự án trước khi tiếp tục."),
                        status=409, code="stale_revision",
                    )
                clean_mode, clean_phase, clean_strategy = prior.mode, prior.phase, prior.strategy
                rerun = True

            effective_settings = self._effective_project_settings(owner)
            readiness_report = self.evaluate_edition_readiness(
                effective_settings,
                target_lang,
                project=owner,
            )
            cur_cfg = self._chat_config_for(owner)
            tts_snapshot = self._read_tts_catalog_snapshot(target_lang, project=owner)
            tts_identity = tts_snapshot.identity
            catalog_loaded = tts_snapshot.catalog_loaded
            base_voice_ids = set(tts_snapshot.base_voice_ids)
            expected_audio_fingerprints = self._compute_expected_audio_fingerprints(
                owner, scoped, target_lang, tts_snapshot
            )
            merged_path = self._resolve_current_merged_audio(
                owner,
                all_chapters,
                volume_id,
                target_lang,
                expected_fingerprints=expected_audio_fingerprints,
                _fingerprints_supplied=True,
            )

            plan = evaluate_pipeline_plan(
                owner,
                all_chapters,
                selected_volume=volume_id,
                target_lang=target_lang,
                readiness_report=readiness_report,
                which_fn=self._which_fn,
                job_active=False,
                active_phase=None,
                active_run_number=active_run_number,
                tts_identity=tts_identity,
                catalog_loaded=catalog_loaded,
                catalog_base_voice_ids=base_voice_ids,
                merged_audio_available=merged_path is not None,
                voice_strategy=clean_strategy,
                expected_audio_fingerprints=expected_audio_fingerprints,
            )

            if clean_scope_rev is not None and plan.scope_revision != clean_scope_rev:
                raise WebServiceError(
                    t("Trạng thái phạm vi của dự án đã thay đổi. Hãy tải lại dự án trước khi chạy."),
                    status=409,
                    code="stale_revision",
                    details={
                        "resource": "scope",
                        "current_revision": plan.scope_revision,
                        "expected_revision": clean_scope_rev,
                    },
                )

            # Determine exact target chapters and phases to execute
            target_all_original = all(plan.chapter_is_original.get(c.id, False) for c in target_chapters)
            target_unconfirmed_vols = sorted(
                {
                    c.volume_id
                    for c in target_chapters
                    if volume_source_info(owner, c.volume_id).needs_confirmation
                }
            )
            ch_has_dialogue_issue = (
                target_chapter.id in plan.dialogue_issues_by_chapter
                if target_chapter is not None
                else bool(plan.dialogue_issues)
            )
            target_dialogue_issues = (
                [plan.dialogue_issues_by_chapter[target_chapter.id]]
                if target_chapter is not None and target_chapter.id in plan.dialogue_issues_by_chapter
                else ([] if target_chapter is not None else plan.dialogue_issues)
            )

            def _is_phase_done_for_target(pid: str) -> bool:
                if target_chapter is None:
                    return plan.phase_control(pid)["state"] == "done"
                cid = target_chapter.id
                if pid == "analyze":
                    return plan.chapter_analyzed.get(cid, False) and not ch_has_dialogue_issue
                if pid == "translate":
                    if plan.chapter_is_original.get(cid, False):
                        return True
                    return (
                        plan.chapter_analyzed.get(cid, False)
                        and plan.chapter_translated.get(cid, False)
                        and not ch_has_dialogue_issue
                    )
                if pid == "assign_voices":
                    if not plan.chapter_analyzed.get(cid, False) or ch_has_dialogue_issue:
                        return False
                    assert owner is not None
                    ch_roles = voice_roles(owner, volume_id, chapter_id=cid)
                    if not ch_roles:
                        return False
                    saved_v = owner.voice_assignments(target_lang, readiness_report.tts_engine)
                    return all(
                        role in saved_v
                        and bool(saved_v[role][1])
                        and (not tts_identity or saved_v[role][0] == tts_identity)
                        and (not catalog_loaded or saved_v[role][1] in base_voice_ids)
                        for role in ch_roles
                    )
                if pid == "synthesize_audio":
                    return (
                        plan.chapter_analyzed.get(cid, False)
                        and plan.chapter_translated.get(cid, False)
                        and plan.chapter_audio_ready.get(cid, False)
                    )
                return plan.phase_control("merge_export")["state"] == "done"

            if clean_mode == "single":
                assert clean_phase is not None
                if clean_phase == "translate" and target_all_original and rerun:
                    raise WebServiceError(
                        t("Bản ngôn ngữ này đang ở chế độ đọc nguyên tác nên không cần dịch."),
                        status=409,
                        code="original_language_no_translation",
                        details={"phase": "translate", "language": target_lang, "mode": "original"},
                    )
                if not rerun and _is_phase_done_for_target(clean_phase) and not (
                    clean_phase == "analyze" and repair_speakers and ch_has_dialogue_issue
                ):
                    if len(volumes) > 1 and target_chapter is None:
                        owner.set_setting("quick_run_volume", "" if volume_id is None else str(volume_id))
                    owner.close()
                    owner = None
                    with self._lock:
                        self._write_busy.discard(project_id)
                        self._write_busy_keys.discard(project_key)
                    detail = self.get_project_detail(project_id, volume_id=volume_id, use_saved_volume=False)
                    return 200, {**detail, "status": "already_complete", "phase": clean_phase}
                phases_to_run = [clean_phase]
            elif rerun:
                first = clean_phase or "analyze"
                if first == "translate" and target_all_original and resume_production_id is None:
                    raise WebServiceError(
                        t("Bản ngôn ngữ này đang ở chế độ đọc nguyên tác nên không cần dịch."),
                        status=409, code="original_language_no_translation",
                    )
                phases_to_run = list(PHASE_IDS[PHASE_IDS.index(first):])
            else:
                candidate_phases = (
                    ["analyze", "translate", "assign_voices", "synthesize_audio"]
                    if target_chapter is not None
                    else list(PHASE_IDS)
                )
                phases_to_run = [pid for pid in candidate_phases if not _is_phase_done_for_target(pid)]
                if repair_speakers and ch_has_dialogue_issue and "analyze" not in phases_to_run:
                    phases_to_run.insert(0, "analyze")
                if not phases_to_run:
                    if len(volumes) > 1 and target_chapter is None:
                        owner.set_setting("quick_run_volume", "" if volume_id is None else str(volume_id))
                    owner.close()
                    owner = None
                    with self._lock:
                        self._write_busy.discard(project_id)
                        self._write_busy_keys.discard(project_key)
                    detail = self.get_project_detail(project_id, volume_id=volume_id, use_saved_volume=False)
                    return 200, {**detail, "status": "already_complete", "phase": None}

            # Unknown new volume must confirm source language before any costly work.
            if target_unconfirmed_vols:
                raise WebServiceError(
                    t(
                        "Chưa xác nhận ngôn ngữ gốc cho tập mới tải lên. "
                        "Hãy chọn và xác nhận ngôn ngữ gốc trước khi chạy."
                    ),
                    status=409,
                    code="source_language_required",
                    details={
                        "volume_ids": target_unconfirmed_vols,
                        "unconfirmed_volume_ids": target_unconfirmed_vols,
                        "target_language": target_lang,
                        "active_run_number": active_run_number,
                    },
                )

            # Check dialogue SYS_NARRATOR blocker (unless explicitly repairing speakers or rerunning analyze)
            if ch_has_dialogue_issue and not ((repair_speakers or rerun) and "analyze" in phases_to_run):
                first_issue = target_dialogue_issues[0]
                raise WebServiceError(
                    t(
                        "Có đoạn thoại đang gắn vai người kể hệ thống (SYS_NARRATOR) tại {chapter_title}. "
                        "Hãy chạy sửa người nói (repair_speakers) ở bước 1. Phân tích trước khi tiếp tục.",
                        chapter_title=first_issue["chapter_title"],
                    ),
                    status=409,
                    code="dialogue_narrator_speaker",
                    details={
                        "chapter_id": first_issue["chapter_id"],
                        "chapter_index": first_issue["chapter_index"],
                        "chapter_title": first_issue["chapter_title"],
                        "span_id": first_issue["first_span_id"],
                        "flagged_spans": list(first_issue["flagged_spans"]),
                    },
                )

            is_series = len(volumes) > 1
            # Only the first requested step needs existing inputs. Later ones get fresh results.
            if clean_mode == "single" or rerun:
                clean_phase = phases_to_run[0]
                if clean_phase in {"translate", "assign_voices"} and not _is_phase_done_for_target("analyze"):
                    raise WebServiceError(
                        t("Cần hoàn tất bước 1. Phân tích trước khi chạy bước này."),
                        status=409,
                        code="prerequisite_incomplete",
                        details={"phase": clean_phase, "required_phase": "analyze"},
                    )
                if clean_phase == "assign_voices" and clean_mode != "single" and not _is_phase_done_for_target("translate"):
                    raise WebServiceError(
                        t("Cần hoàn tất bước 2. Dịch trước khi tạo audio."), status=409,
                        code="prerequisite_incomplete", details={"phase": clean_phase, "required_phase": "translate"},
                    )
                if clean_phase == "assign_voices" and clean_mode == "single" and rerun and not is_series:
                    scope_roles = voice_roles(owner, volume_id, chapter_id=chapter_id)
                    saved_v = owner.voice_assignments(target_lang, readiness_report.tts_engine)
                    if scope_roles and all(role in saved_v and saved_v[role][2] for role in scope_roles):
                        raise WebServiceError(
                            t(
                                "Tất cả các vai trong phạm vi này đều đang khóa giọng thủ công. "
                                "Hãy mở khóa ít nhất một vai trước khi chạy lại bước 3. Gán giọng."
                            ),
                            status=409,
                            code="all_voices_locked",
                            details={"phase": clean_phase},
                        )
                if clean_phase == "synthesize_audio":
                    if not _is_phase_done_for_target("analyze"):
                        raise WebServiceError(
                            t("Cần hoàn tất bước 1. Phân tích trước khi tạo audio."),
                            status=409,
                            code="prerequisite_incomplete",
                            details={"phase": clean_phase, "required_phase": "analyze"},
                        )
                    if not _is_phase_done_for_target("translate"):
                        raise WebServiceError(
                            t("Cần hoàn tất bước 2. Dịch trước khi tạo audio."),
                            status=409,
                            code="prerequisite_incomplete",
                            details={"phase": clean_phase, "required_phase": "translate"},
                        )
                    if not _is_phase_done_for_target("assign_voices"):
                        raise WebServiceError(
                            t("Cần hoàn tất bước 3. Gán giọng hợp lệ trước khi tạo audio."),
                            status=409,
                            code="prerequisite_incomplete",
                            details={"phase": clean_phase, "required_phase": "assign_voices"},
                        )
                if clean_phase == "merge_export":
                    if not _is_phase_done_for_target("synthesize_audio"):
                        raise WebServiceError(
                            t("Cần tạo đủ MP3 cho mọi chương trong phạm vi trước khi ghép audio."),
                            status=409,
                            code="prerequisite_incomplete",
                            details={"phase": clean_phase, "required_phase": "synthesize_audio"},
                        )
                    if rerun and any(not plan.chapter_audio_ready.get(c.id, False) for c in scoped):
                        raise WebServiceError(
                            t("Còn chương chưa có tệp MP3 riêng để ghép lại. Hãy chạy lại bước 4. Tạo audio trước."),
                            status=409,
                            code="prerequisite_incomplete",
                            details={"phase": clean_phase, "required_phase": "synthesize_audio"},
                        )

            assign_voices_needs_ai = False
            if "assign_voices" in phases_to_run and clean_strategy == "ai":
                if "analyze" in phases_to_run or not is_series:
                    assign_voices_needs_ai = True
                else:
                    scope_roles = voice_roles(owner, volume_id, chapter_id=chapter_id)
                    saved_v = owner.voice_assignments(target_lang, readiness_report.tts_engine)
                    has_unassigned = any(role not in saved_v for role in scope_roles)
                    has_series_invalid = any(
                        role in saved_v
                        and (
                            not saved_v[role][1]
                            or (bool(tts_identity) and saved_v[role][0] != tts_identity)
                            or (catalog_loaded and saved_v[role][1] not in base_voice_ids)
                        )
                        for role in scope_roles
                    )
                    assign_voices_needs_ai = bool(has_unassigned and not has_series_invalid)

            # Determine minimal dependencies needed by phases_to_run
            need_ai = (
                "analyze" in phases_to_run
                or ("translate" in phases_to_run and not target_all_original)
                or assign_voices_needs_ai
            )
            need_tts = "assign_voices" in phases_to_run or "synthesize_audio" in phases_to_run
            need_ffmpeg = "synthesize_audio" in phases_to_run or "merge_export" in phases_to_run

            if need_ai and cur_cfg is not None:
                assert_expected_ai_config(
                    cur_cfg,
                    expected_endpoint=normalized_expected_endpoint,
                    expected_model=normalized_expected_model,
                    active_run_number=active_run_number,
                )

            # Check uncertain items for phases that will run (never auto-resend!)
            relevant_uncertain = [
                item
                for pid in phases_to_run
                for item in collect_uncertain_items(
                    owner,
                    target_chapters,
                    volume_id=volume_id,
                    target_lang=target_lang,
                    phase=pid,
                )
            ]
            # Filter out assign_voices uncertain when assign_voices will not call AI
            # (local strategy, or multi-volume series with no unassigned roles).
            if not assign_voices_needs_ai:
                relevant_uncertain = [
                    item for item in relevant_uncertain if item.get("phase") != "assign_voices"
                ]
            if target_all_original:
                relevant_uncertain = [
                    item for item in relevant_uncertain if item.get("phase") != "translate"
                ]
            retry_work_keys: set[tuple[int, str, str, int]] = set()
            allow_voice_retry = False
            ep_str = cur_cfg.base_url if cur_cfg is not None else ""
            model_str = cur_cfg.model if cur_cfg is not None else ""
            # A confirmation for continuing an interrupted production cannot authorize a fresh rerun.
            execution_key = (f"{clean_mode}:{phases_to_run[0]}:{resume_production_id or ''}:{clean_strategy}"
                             if rerun else "")
            if relevant_uncertain:
                if clean_retry_token is None:
                    token_str = self._issue_uncertain_token(
                        project_id=project_id,
                        active_run_number=active_run_number,
                        scope_revision=plan.scope_revision,
                        endpoint=ep_str,
                        model=model_str,
                        phase=clean_phase or phases_to_run[0],
                        items=relevant_uncertain,
                        execution_key=execution_key,
                        target_language=target_lang,
                    )
                    raise WebServiceError(
                        t(
                            "Yêu cầu AI trước đó chưa rõ kết quả và có thể đã tính phí. "
                            "Hệ thống không tự gửi lại; hãy xác nhận gửi lại với mã retry_token nếu bạn muốn thử tiếp."
                        ),
                        status=409,
                        code="uncertain_confirmation_required",
                        details={
                            "uncertain": True,
                            "phase": relevant_uncertain[0]["phase"],
                            "items": relevant_uncertain,
                            "retry_token": token_str,
                            "active_run_number": active_run_number,
                            "target_language": target_lang,
                            "language": target_lang,
                            "scope_revision": plan.scope_revision,
                            "endpoint": ep_str,
                            "model": model_str,
                        },
                    )
                retry_work_keys, allow_voice_retry = self._consume_uncertain_token(
                    clean_retry_token,
                    project_id=project_id,
                    active_run_number=active_run_number,
                    scope_revision=plan.scope_revision,
                    endpoint=ep_str,
                    model=model_str,
                    items=relevant_uncertain,
                    execution_key=execution_key,
                    target_language=target_lang,
                )
            elif clean_retry_token is not None:
                self._consume_uncertain_token(
                    clean_retry_token,
                    project_id=project_id,
                    active_run_number=active_run_number,
                    scope_revision=plan.scope_revision,
                    endpoint=ep_str,
                    model=model_str,
                    items=[],
                    target_language=target_lang,
                )
                raise WebServiceError(
                    t("Mã xác nhận gửi lại (retry_token) không hợp lệ, đã được sử dụng hoặc đã hết hạn."),
                    status=409,
                    code="invalid_retry_token",
                )

            setup_blocker = missing_setup_info(
                readiness_report,
                self._which_fn,
                need_ai=need_ai,
                need_tts=need_tts,
                need_ffmpeg=need_ffmpeg,
            )
            if setup_blocker is not None:
                raise WebServiceError(
                    str(setup_blocker["message"]),
                    status=422,
                    code=str(setup_blocker["code"]),
                    details={
                        "readiness": serialize_readiness(readiness_report),
                        "settings_tab": setup_blocker["settings_tab"],
                        "missing_setup": list(setup_blocker["missing_setup"]),
                    },
                )

            tts_cfg: TtsConfig | None = None
            if need_tts:
                try:
                    tts_cfg = self.resolve_edition_tts_config(
                        target_lang,
                        project=owner,
                    )
                except ValueError as exc:
                    raise WebServiceError(
                        t(
                            "Cấu hình bộ giọng đọc chưa hợp lệ: {detail}",
                            detail=localize_known_core_error(str(exc)),
                        ),
                        status=422,
                        code="invalid_tts_config",
                        details={"readiness": serialize_readiness(readiness_report), "settings_tab": "tts"},
                    ) from exc

            chat_cfg: ChatConfig | None = None
            api_key_snapshot = ""
            if need_ai:
                chat_cfg = cur_cfg
                if chat_cfg is None:
                    raise WebServiceError(
                        t(
                            "Chưa có cấu hình kết nối AI (địa chỉ máy chủ và tên mô hình). Hãy mở Cài đặt để thiết lập rồi thử lại."
                        ),
                        status=422,
                        code="missing_ai_config",
                        details={"readiness": serialize_readiness(readiness_report), "settings_tab": "ai"},
                    )
                assert_expected_ai_config(
                    chat_cfg,
                    expected_endpoint=normalized_expected_endpoint,
                    expected_model=normalized_expected_model,
                    active_run_number=active_run_number,
                )
                if not owner.has_consent(chat_cfg.base_url):
                    will_prescan_full_volume = False
                    if "analyze" in phases_to_run and target_chapter is not None:
                        will_prescan_full_volume = bool(
                            volume_prescan.eligible(owner, target_chapter.volume_id)
                            and volume_prescan.prescan_pending(owner, target_chapter.volume_id)
                        )
                    c_data_notice, c_prescan_notice, c_cost_notice = consent_notices()
                    notice = (
                        f"{c_data_notice} {c_prescan_notice}"
                        if will_prescan_full_volume
                        else c_data_notice
                    )
                    raise WebServiceError(
                        t(
                            "Cần xác nhận gửi nội dung dự án tới máy chủ AI {endpoint} trước khi chạy.",
                            endpoint=chat_cfg.base_url,
                        ),
                        status=409,
                        code="consent_required",
                        details={
                            "consent_required": True,
                            "phase": phases_to_run[0],
                            "endpoint": chat_cfg.base_url,
                            "model": chat_cfg.model,
                            "active_run_number": active_run_number,
                            "target_language": target_lang,
                            "language": target_lang,
                            "scope_revision": plan.scope_revision,
                            "volume_id": volume_id,
                            "chapter_id": chapter_id,
                            "will_prescan_full_volume": will_prescan_full_volume,
                            "data_notice": notice,
                            "cost_notice": c_cost_notice,
                        },
                    )
                try:
                    api_key_snapshot = self._get_secret(chat_cfg.base_url)
                except (ValueError, ChatError) as exc:
                    raise WebServiceError(
                        t("Không đọc được khóa API từ Windows Credential Manager: {detail}", detail=exc),
                        status=500,
                        code="credential_error",
                    ) from exc

            if len(volumes) > 1 and target_chapter is None:
                owner.set_setting("quick_run_volume", "" if volume_id is None else str(volume_id))

            scope_source = scope_source_summary(owner, volumes, volume_id, target_lang)
            now_iso = _utc_now_iso()
            job = _ProjectJob(
                project_id=project_id,
                status="running",
                mode=execution_mode,
                phase=phases_to_run[0],
                rerun=rerun,
                volume_id=volume_id,
                chapter_id=chapter_id,
                run_number=active_run_number,
                target_language=target_lang,
                voice_strategy=clean_strategy,
                tts_engine=tts_cfg.engine if tts_cfg is not None else "",
                progress_done=0,
                progress_total=len(target_chapters),
                started_at=now_iso,
                updated_at=now_iso,
            )
            # Each explicit rerun starts a new production. Ordinary single steps share
            # a production until merge, even when the application is reopened.
            production_id = resume_production_id or uuid4().hex[:16]
            if not rerun and prior is not None and prior.mode == "continue":
                production_id = prior.id
            production = Production(
                production_scope, production_id,
                clean_mode if rerun else "continue", phases_to_run[0], clean_strategy,
            )
            job.production_id = production.id
            job.owner_project = owner
            job.add_log_entry(
                LocalizedText.make("Đang chạy lại {phase}…", phase=PhaseRef(phases_to_run[0]))
                if rerun
                else LocalizedText.make("Đang khởi chạy {phase}…", phase=PhaseRef(phases_to_run[0]))
            )
            intent_snapshot: dict[str, Any] = {
                "mode": execution_mode,
                "production_id": production.id,
                "phases": phases_to_run,
                "rerun": rerun,
                "volume_id": volume_id,
                "chapter_id": chapter_id,
                "target_language": target_lang,
                "version": target_lang,
                "source_language": scope_source.source_language,
                "edition_mode": scope_source.mode,
                "voice_strategy": clean_strategy,
                "repair_speakers": repair_speakers,
                "endpoint": chat_cfg.base_url if chat_cfg is not None else "",
                "model": chat_cfg.model if chat_cfg is not None else "",
                "tts_engine": tts_cfg.engine if tts_cfg is not None else readiness_report.tts_engine,
            }
            owner.save_studio_job(
                job_id=job.job_id,
                intent=intent_snapshot,
                current_phase=phases_to_run[0],
                state="running",
                updated_at=now_iso,
            )

            thread = threading.Thread(
                target=self._run_studio_worker,
                args=(
                    job,
                    owner,
                    root,
                    phases_to_run,
                    intent_snapshot,
                    production,
                    target_lang,
                    tts_cfg,
                    chat_cfg,
                    api_key_snapshot,
                    volume_id,
                    chapter_id,
                    clean_strategy,
                    repair_speakers,
                    rerun,
                    retry_work_keys,
                    allow_voice_retry,
                ),
                name=f"story-audiobook-studio-{project_id[:16]}",
                daemon=True,
            )
            if tts_cfg is not None and tts_cfg.engine == "omnivoice":
                with self._omni_voices_lock:
                    self._launch_project_job(project_id, job, thread)
            else:
                self._launch_project_job(project_id, job, thread)
        except BaseException:
            if owner is not None:
                owner.close()
            with self._lock:
                self._write_busy.discard(project_id)
                self._write_busy_keys.discard(project_key)
            raise

        detail = self.get_project_detail(project_id, volume_id=volume_id, use_saved_volume=False)
        return 202, {**detail, "status": "started", "job_id": job.job_id, "production_id": production.id}

    @staticmethod
    def _start_usage_run(run: UsageRun, worker: Project, config: ChatConfig | None) -> None:
        run.project_title = project_library.project_display_title(worker)
        run.chapters = {cid: (vid, title) for cid, vid, title in worker.db.execute(
            'SELECT id,volume_id,title FROM active_chapters'
        )}
        if config is None:
            run.start()
        else:
            run.start(model=config.model, reasoning_effort=config.reasoning_effort,
                      response_mode=config.mode, streaming=config.streaming)

    def _run_studio_worker(
        self,
        job: _ProjectJob,
        owner: Project,
        root: Path,
        phases_to_run: list[str],
        intent_snapshot: dict[str, Any],
        production: Production,
        target_lang: str,
        tts_cfg: TtsConfig | None,
        chat_cfg: ChatConfig | None,
        api_key_snapshot: str,
        volume_id: int | None,
        chapter_id: int | None,
        voice_strategy: str,
        repair_speakers: bool,
        rerun: bool,
        retry_work_keys: set[tuple[int, str, str, int]],
        allow_voice_retry: bool,
    ) -> None:
        current_phase = phases_to_run[0]
        started = monotonic()
        chat: ChatClient | None = None
        worker: Project | None = None
        final_status = "error"
        final_phase: str | None = current_phase
        final_error = ""
        final_recovery_hint_entry: LocalizedText | None = None
        final_uncertain = False
        final_log_entry: LocalizedText | RawJobLog | None = None
        paused_before_or_after: tuple[str, str] | None = None

        def emit(message: str) -> None:
            with self._lock:
                job.add_log(message)

        def emit_localized(entry: LocalizedText) -> None:
            with self._lock:
                job.add_log_entry(entry)

        def is_paused() -> bool:
            return job.pause_event.is_set()

        def persist_state(phase_name: str, state_name: str) -> None:
            if worker is not None:
                try:
                    worker.save_studio_job(
                        job_id=job.job_id,
                        intent=intent_snapshot,
                        current_phase=phase_name,
                        state=state_name,
                        updated_at=_utc_now_iso(),
                    )
                except (OSError, sqlite3.Error):
                    pass

        def run_translation(worker: Project, chat: ChatClient | None) -> bool:
            """Dispatch the translation step and report whether it was skipped for originals."""
            nonlocal paused_before_or_after
            pid = "translate"
            self._materialize_original_scope(
                worker,
                target_lang,
                volume_id=volume_id,
                chapter_id=chapter_id,
            )
            worker_scoped = included_chapters(worker.chapters(), volume_id)
            if chapter_id is not None:
                worker_targets = [c for c in worker_scoped if c.id == chapter_id]
            else:
                worker_targets = worker_scoped
            foreign_vols = sorted(
                {
                    c.volume_id
                    for c in worker_targets
                    if not is_original_language(
                        source_language_for_volume(worker, c.volume_id),
                        target_lang,
                    )
                }
            )
            all_target_vols = sorted({c.volume_id for c in worker_targets})
            if not foreign_vols:
                emit_localized(
                    LocalizedText(
                        "2. Dịch · Bỏ qua bước dịch vì đang đọc nguyên tác."
                    )
                )
                return True
            else:
                emit_localized(
                    LocalizedText(
                        "2. Dịch · Đang chạy lại dịch kịch bản (giữ nguyên các đoạn đã sửa tay)…"
                        if rerun
                        else "2. Dịch · Đang dịch kịch bản trên các phân đoạn đã lưu…"
                    )
                )
                is_mixed_volumes = (
                    chapter_id is None
                    and volume_id is None
                    and len(foreign_vols) < len(all_target_vols)
                )
                vol_dispatch: list[int | None] = (
                    [int(vid) for vid in foreign_vols] if is_mixed_volumes else [volume_id]
                )
                for dispatch_vol in vol_dispatch:
                    if is_paused():
                        paused_before_or_after = ("before", pid)
                        raise PausedError(f"Đã tạm dừng trước bước {PHASE_LABELS[pid]}.")
                    trans_kwargs: dict[str, Any] = {
                        "retry_uncertain": remaining_work_retry,
                        "volume_id": dispatch_vol,
                        "chapter_id": chapter_id,
                    }
                    if _accepts_kwarg(self._translate_fn, "version"):
                        trans_kwargs["version"] = target_lang
                    if rerun:
                        if _accepts_kwarg(self._translate_fn, "rerun"):
                            trans_kwargs["rerun"] = True
                            if _accepts_kwarg(self._translate_fn, "production_id"):
                                trans_kwargs["production_id"] = production.id
                        elif _accepts_kwarg(self._translate_fn, "restart"):
                            trans_kwargs["restart"] = True
                    self._translate_fn(
                        worker,
                        chat,
                        emit,
                        is_paused,
                        **trans_kwargs,
                    )
                if chapter_id is not None:
                    with self._lock:
                        if chapter_id not in job.changed_chapter_ids:
                            job.changed_chapter_ids.append(chapter_id)
            return False

        usage_run = UsageRun(
            self.usage_path, job.job_id, current_phase, job.mode, project_id=job.project_id,
            run_number=job.run_number, volume_id=volume_id, chapter_id=chapter_id,
            target_language=target_lang, rerun=rerun and job.mode != "continue", production_id=production.id,
        )
        try:
            worker = owner.open_worker()
            production.begin(worker)
            self._start_usage_run(usage_run, worker, chat_cfg)
            if is_paused():
                paused_before_or_after = ("before", current_phase)
                raise PausedError(f"Đã tạm dừng trước bước {PHASE_LABELS[current_phase]}.")
            chat = (
                self._build_chat_client(chat_cfg, api_key=api_key_snapshot, usage_run=usage_run)
                if chat_cfg is not None
                else None
            )
            if chat is not None:
                cancel_now: ChatClient | None = None
                with self._lock:
                    job.chat_client = chat
                    if job.pause_event.is_set() and not job.chat_cancelled:
                        job.chat_cancelled = True
                        cancel_now = chat
                _cancel_chat_client(cancel_now)
            remaining_work_retry: bool | set[tuple[int, str, str, int]] = (
                set(retry_work_keys) if retry_work_keys else False
            )
            voice_retry = allow_voice_retry

            for pid in phases_to_run:
                if is_paused():
                    paused_before_or_after = ("before", pid)
                    raise PausedError(f"Đã tạm dừng trước bước {PHASE_LABELS[pid]}.")
                current_phase = pid
                with self._lock:
                    job.phase = pid
                persist_state(pid, "running")
                usage_run.begin_phase(pid)
                phase_skipped = False

                if pid == "analyze":
                    emit_localized(
                        LocalizedText(
                            "1. Phân tích · Đang chạy lại phân tích nhân vật, phân đoạn và người nói…"
                            if rerun
                            else "1. Phân tích · Đang phân tích nhân vật, phân đoạn và người nói…"
                        )
                    )
                    kwargs: dict[str, Any] = {
                        "retry_uncertain": remaining_work_retry,
                        "volume_id": volume_id,
                        "chapter_id": chapter_id,
                    }
                    if _accepts_kwarg(self._analyze_fn, "version"):
                        kwargs["version"] = target_lang
                    if repair_speakers and _accepts_kwarg(self._analyze_fn, "repair_speakers"):
                        kwargs["repair_speakers"] = True
                    if rerun:
                        if _accepts_kwarg(self._analyze_fn, "rerun"):
                            kwargs["rerun"] = True
                            if _accepts_kwarg(self._analyze_fn, "production_id"):
                                kwargs["production_id"] = production.id
                        elif _accepts_kwarg(self._analyze_fn, "restart"):
                            kwargs["restart"] = True
                    self._analyze_fn(worker, chat, emit, is_paused, **kwargs)
                    self._materialize_original_scope(
                        worker,
                        target_lang,
                        volume_id=volume_id,
                        chapter_id=chapter_id,
                    )
                    if chapter_id is not None:
                        with self._lock:
                            if chapter_id not in job.changed_chapter_ids:
                                job.changed_chapter_ids.append(chapter_id)

                elif pid == "translate":
                    phase_skipped = run_translation(worker, chat)

                elif pid == "assign_voices":
                    worker_is_series = len(worker.volumes()) > 1
                    if rerun:
                        emit_localized(
                            LocalizedText(
                                "3. Gán giọng · Đang đồng bộ giọng giữa các tập và gán giọng cho các vai mới…"
                                if worker_is_series
                                else "3. Gán giọng · Đang chạy lại gán giọng đọc cho các vai chưa khóa…"
                            )
                        )
                    else:
                        emit_localized(LocalizedText("3. Gán giọng · Đang xác thực và gán giọng đọc cho các vai…"))
                    assign_chat = chat if voice_strategy == "ai" else None
                    assign_kwargs: dict[str, Any] = {
                        "chat": assign_chat,
                        "voice_strategy": voice_strategy,
                        "retry_uncertain": voice_retry,
                        "volume_id": volume_id,
                        "chapter_id": chapter_id,
                        "voice_cache_path": self.voice_cache_path,
                    }
                    if _accepts_kwarg(self._assign_voices_fn, "version"):
                        assign_kwargs["version"] = target_lang
                    if rerun and _accepts_kwarg(self._assign_voices_fn, "rerun"):
                        assign_kwargs["rerun"] = True
                        if _accepts_kwarg(self._assign_voices_fn, "production_id"):
                            assign_kwargs["production_id"] = production.id
                    self._assign_voices_fn(
                        worker,
                        tts_cfg,
                        emit,
                        is_paused,
                        **assign_kwargs,
                    )
                    voice_retry = False

                elif pid == "synthesize_audio":
                    if self._which_fn("ffmpeg") is None:
                        raise ValueError("Không tìm thấy FFmpeg trong PATH. Cài FFmpeg có libmp3lame.")
                    self._materialize_original_scope(
                        worker,
                        target_lang,
                        volume_id=volume_id,
                        chapter_id=chapter_id,
                    )
                    emit_localized(
                        LocalizedText(
                            "4. Tạo audio · Đang tạo lại MP3 từng chương trên máy…"
                            if rerun
                            else "4. Tạo audio · Đang tổng hợp MP3 từng chương trên máy…"
                        )
                    )

                    def on_chapter_done(done_cid: int) -> None:
                        with self._lock:
                            if done_cid not in job.changed_chapter_ids:
                                job.changed_chapter_ids.append(done_cid)
                            job.progress_done += 1

                    synth_kwargs: dict[str, Any] = {
                        "volume_id": volume_id,
                        "chapter_id": chapter_id,
                    }
                    if _accepts_kwarg(self._synthesize_fn, "version"):
                        synth_kwargs["version"] = target_lang
                    if _accepts_kwarg(self._synthesize_fn, "on_chapter_done"):
                        synth_kwargs["on_chapter_done"] = on_chapter_done
                    if rerun:
                        if _accepts_kwarg(self._synthesize_fn, "rerun"):
                            synth_kwargs["rerun"] = True
                            if _accepts_kwarg(self._synthesize_fn, "production_id"):
                                synth_kwargs["production_id"] = production.id
                        elif _accepts_kwarg(self._synthesize_fn, "restart"):
                            synth_kwargs["restart"] = True
                    done_ids: Any = self._synthesize_fn(
                        worker,
                        tts_cfg,
                        emit,
                        is_paused,
                        **synth_kwargs,
                    )
                    if is_list(done_ids):
                        with self._lock:
                            for raw_cid in done_ids:
                                if isinstance(raw_cid, int) and raw_cid not in job.changed_chapter_ids:
                                    job.changed_chapter_ids.append(raw_cid)

                elif pid == "merge_export":
                    if self._which_fn("ffmpeg") is None:
                        raise ValueError("Không tìm thấy FFmpeg trong PATH. Cài FFmpeg có libmp3lame.")
                    emit_localized(
                        LocalizedText(
                            "5. Ghép audio · Đang ghép lại các tệp MP3 chương thành bản hoàn chỉnh…"
                            if rerun
                            else "5. Ghép audio · Đang ghép các tệp MP3 chương thành bản hoàn chỉnh…"
                        )
                    )
                    merge_kwargs: dict[str, Any] = {
                        "volume_id": volume_id,
                    }
                    if _accepts_kwarg(self._merge_fn, "version"):
                        merge_kwargs["version"] = target_lang
                    if rerun:
                        if _accepts_kwarg(self._merge_fn, "rerun"):
                            merge_kwargs["rerun"] = True
                        elif _accepts_kwarg(self._merge_fn, "restart"):
                            merge_kwargs["restart"] = True
                    self._merge_fn(
                        worker,
                        emit,
                        is_paused,
                        **merge_kwargs,
                    )

                if is_paused():
                    paused_before_or_after = ("after", pid)
                    raise PausedError(f"Đã tạm dừng sau bước {PHASE_LABELS[pid]}.")
                production.completed_step(worker, pid)
                usage_run.end_phase('skipped' if phase_skipped else 'completed')

            final_status = "completed"
            final_phase = None
            final_error = ""
            final_recovery_hint_entry = None
            final_uncertain = False
            if rerun and production.mode == "single":
                final_log_entry = LocalizedText.make(
                    "Hoàn tất chạy lại bước {phase}.",
                    phase=PhaseRef(phases_to_run[-1]),
                )
            elif len(phases_to_run) > 1 or phases_to_run[-1] == "merge_export":
                final_log_entry = LocalizedText("Hoàn tất toàn bộ quy trình tạo sách nói.")
            else:
                final_log_entry = LocalizedText.make(
                    "Hoàn tất bước {phase}.",
                    phase=PhaseRef(phases_to_run[-1]),
                )
            persist_state(phases_to_run[-1], "completed")
        except PausedError as exc:
            final_status = "paused"
            final_phase = current_phase
            final_error = ""
            final_recovery_hint_entry = LocalizedText("Bấm Tiếp tục để chạy tiếp từ checkpoint đã lưu.")
            final_uncertain = False
            if paused_before_or_after is not None:
                pos_kind, pos_pid = paused_before_or_after
                tpl = (
                    "Đã tạm dừng trước bước {phase}."
                    if pos_kind == "before"
                    else "Đã tạm dừng sau bước {phase}."
                )
                final_log_entry = LocalizedText.make(tpl, phase=PhaseRef(pos_pid))
            elif str(exc):
                final_log_entry = RawJobLog(str(exc))
            else:
                final_log_entry = LocalizedText("Đã tạm dừng tại điểm an toàn. Kết quả đã lưu được giữ nguyên.")
            persist_state(current_phase, "paused")
        except UncertainError as exc:
            final_status = "uncertain"
            final_phase = current_phase
            final_uncertain = True
            final_error = str(exc)
            if is_paused():
                final_recovery_hint_entry = LocalizedText(
                    "Đã tạm dừng khi đang chờ AI trả lời. Máy chủ có thể đã xử lý và tính phí cho yêu cầu này. "
                    "Chọn “Xác nhận gửi lại” nếu bạn muốn gửi lại yêu cầu."
                )
                final_log_entry = LocalizedText.make(
                    "Đã tạm dừng nhưng yêu cầu AI đang gửi ở {phase} chưa rõ kết quả.",
                    phase=PhaseRef(current_phase),
                )
            else:
                final_recovery_hint_entry = LocalizedText(
                    "Chưa rõ kết quả. Máy chủ AI có thể đã xử lý và tính phí cho yêu cầu này. "
                    "Chọn “Xác nhận gửi lại” nếu bạn muốn gửi lại yêu cầu."
                )
                final_log_entry = LocalizedText.make(
                    "Dừng vì trạng thái chưa rõ ở {phase}: {detail}",
                    phase=PhaseRef(current_phase),
                    detail=str(exc),
                )
            persist_state(current_phase, "uncertain")
        except DialogueNarratorSpeakerError as exc:
            record_failure(root, exc, stage=current_phase, started=started)
            final_status = "error"
            final_phase = current_phase
            final_error = str(exc)
            final_recovery_hint_entry = LocalizedText(
                "Kịch bản còn đoạn thoại gắn SYS_NARRATOR. Chạy sửa người nói trong bước 1. Phân tích."
            )
            final_log_entry = LocalizedText.make("Cần sửa người nói: {detail}", detail=str(exc))
            persist_state(current_phase, "error")
        except Exception as exc:  # noqa: BLE001
            if is_clean_cancel(exc) and is_paused():
                final_status = "paused"
                final_phase = current_phase
                final_error = ""
                final_recovery_hint_entry = LocalizedText("Bấm Tiếp tục để chạy tiếp từ checkpoint đã lưu.")
                final_uncertain = False
                final_log_entry = LocalizedText.make(
                    "Đã tạm dừng tại bước {phase}.",
                    phase=PhaseRef(current_phase),
                )
                persist_state(current_phase, "paused")
            else:
                log_path = record_failure(root, exc, stage=current_phase, started=started)
                message = str(exc) or exc.__class__.__name__
                log_hint_entry = (
                    LocalizedText.make("Đã ghi nhật ký lỗi ({filename}) trong thư mục dự án.", filename=log_path.name)
                    if log_path is not None
                    else LocalizedText("Không ghi được tệp nhật ký lỗi.")
                )
                final_status = "error"
                final_phase = current_phase
                final_error = message
                final_recovery_hint_entry = LocalizedText.make(
                    "{log_hint} Mở Cài đặt để kiểm tra kết nối AI, bộ giọng đọc hoặc FFmpeg rồi thử lại.",
                    log_hint=log_hint_entry,
                )
                final_log_entry = LocalizedText.make(
                    "Lỗi ở bước {phase}: {detail}",
                    phase=PhaseRef(current_phase),
                    detail=message,
                )
                persist_state(current_phase, "error")
        finally:
            with self._lock:
                job.chat_client = None
            close_error: Exception | None = None
            try:
                if worker is not None:
                    worker.close()
            except Exception as exc:  # noqa: BLE001
                close_error = exc
            finally:
                with job.owner_lock:
                    job.closing_owner = True
                    while job.owner_readers > 0:
                        job.owner_drained.wait()
                    job.owner_project = None
                try:
                    owner.close()
                except Exception as exc:  # noqa: BLE001
                    if close_error is None:
                        close_error = exc
            if close_error is not None:
                record_failure(root, close_error, stage="cleanup", started=started)
                close_msg = str(close_error) or close_error.__class__.__name__
                final_status = "error"
                final_error = close_msg
                final_recovery_hint_entry = LocalizedText(
                    "Không thể giải phóng khóa dự án sau khi kết thúc tác vụ. Hãy tải lại hoặc kiểm tra tiến trình đang dùng dự án."
                )
                final_log_entry = LocalizedText.make("Lỗi khi đóng dự án: {detail}", detail=close_msg)
            usage_run.finish(final_status)
            with self._lock:
                job.status = final_status
                job.phase = final_phase
                job.error = final_error
                job.set_recovery_hint(final_recovery_hint_entry)
                job.uncertain = final_uncertain
                if final_log_entry is not None:
                    job.add_log_entry(final_log_entry)

    def pause_run(
        self,
        project_id: str,
        *,
        expected_run_number: int | None = None,
        job_id: str | None = None,
        volume_id: int | None = None,
        use_saved_volume: bool = True,
    ) -> dict[str, Any]:
        validated_run = _validate_optional_expected_run(expected_run_number)
        clean_job_id = job_id.strip() if isinstance(job_id, str) and job_id.strip() else None
        root = self._resolve_project_root(project_id)
        if validated_run is not None:
            with self._project_read_lease(root):
                current_run = _read_active_run_number(root)
            if current_run != validated_run:
                raise WebServiceError(
                    t(
                        "Tab này đang hiển thị phiên bản #{expected_run_number}, nhưng dự án hiện đang ở phiên bản #{active_run_number}.",
                        expected_run_number=validated_run,
                        active_run_number=current_run,
                    ),
                    status=409,
                    code="stale_run",
                    details={
                        "active_run_number": current_run,
                        "expected_run_number": validated_run,
                    },
                )
        chat_to_cancel: object | None = None
        with self._lock:
            job = self._jobs.get(project_id)
            if job is None or not job.active:
                raise WebServiceError(
                    t("Dự án hiện không có tác vụ nào đang chạy."),
                    status=409,
                    code="not_running",
                )
            if clean_job_id is not None and job.job_id != clean_job_id:
                raise WebServiceError(
                    t("Mã tác vụ (job_id) không khớp tác vụ đang chạy hiện tại."),
                    status=409,
                    code="stale_job",
                    details={"current_job_id": job.job_id, "expected_job_id": clean_job_id},
                )
            job.pause_event.set()
            job.status = "pausing"
            if job.chat_client is not None and not job.chat_cancelled:
                job.chat_cancelled = True
                chat_to_cancel = job.chat_client
            job.add_log_entry(
                LocalizedText("Đã nhận yêu cầu tạm dừng. Đang dừng yêu cầu hiện tại tại điểm an toàn…")
            )
        _cancel_chat_client(chat_to_cancel)
        return self.get_project_detail(
            project_id,
            volume_id=volume_id,
            use_saved_volume=use_saved_volume,
        )

    # ------------------------------------------------------------------
    # Safe Windows Project Deletion (atomic detach + deferred cleanup)
    # ------------------------------------------------------------------

    @property
    def trash_dir(self) -> Path:
        return self.library_dir / _TRASH_DIR_NAME

    @staticmethod
    def _probe_interprocess_lock(root: Path) -> None:
        """Check .project.lock using store.py's exact file lock without instantiating Project()."""
        lock_path = root / ".project.lock"
        if _is_reparse_or_symlink(lock_path):
            raise WebServiceError(
                t("Tệp khóa dự án không hợp lệ (liên kết ngoài)."),
                status=403,
                code="forbidden_project",
            )
        if not lock_path.exists():
            return
        if lock_path.resolve() != lock_path:
            raise WebServiceError(
                t("Tệp khóa dự án trỏ ra ngoài thư mục dự án."),
                status=403,
                code="forbidden_project",
            )
        try:
            with lock_path.open("r+b") as handle:
                if sys.platform == "win32":
                    import msvcrt

                    handle.seek(0)
                    msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
                    try:
                        pass
                    finally:
                        handle.seek(0)
                        msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)
                else:
                    import fcntl

                    fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    try:
                        pass
                    finally:
                        fcntl.flock(handle, fcntl.LOCK_UN)
        except OSError as exc:
            raise WebServiceError(
                t(
                    "Dự án đang được tiến trình StoryAudiobook hoặc chương trình khác mở/giữ khóa. "
                    "Hãy đóng các cửa sổ đang dùng dự án rồi thử xóa lại."
                ),
                status=409,
                code="project_locked",
                details={"locked": True},
            ) from exc

    def _detach_project_dir(self, root: Path, staged_path: Path) -> None:
        """Atomically rename project directory into same-volume hidden trash staging."""
        os.rename(root, staged_path)

    def _rmtree_staged(self, staged_path: Path) -> None:
        """Remove a detached staged directory tree without following symlinks or junctions."""
        trash_root = self.trash_dir.resolve()
        if _is_reparse_or_symlink(staged_path):
            raise WebServiceError(
                t("Thư mục tạm xóa không hợp lệ."),
                status=403,
                code="forbidden_project",
            )
        resolved = staged_path.resolve()
        if resolved.parent != trash_root:
            raise WebServiceError(
                t("Thư mục tạm xóa nằm ngoài vùng quản lý thư viện."),
                status=403,
                code="forbidden_project",
            )

        def _on_exc(func: Callable[[str], Any], path_str: str, exc: BaseException) -> None:
            if isinstance(exc, PermissionError):
                candidate = Path(path_str)
                if not _is_reparse_or_symlink(candidate):
                    try:
                        st = os.lstat(candidate)
                        if not (st.st_mode & stat.S_IWRITE):
                            os.chmod(candidate, stat.S_IWRITE | stat.S_IREAD)
                            func(path_str)
                            return
                    except OSError:
                        pass
            raise exc

        if sys.version_info >= (3, 12):
            shutil.rmtree(staged_path, onexc=_on_exc)
        else:

            def _on_error(
                func: Callable[[str], Any],
                path_str: str,
                exc_info: tuple[Any, BaseException, Any],
            ) -> None:
                _on_exc(func, path_str, exc_info[1])

            shutil.rmtree(staged_path, onerror=_on_error)

    def cleanup_pending_deletions(self) -> int:
        """Best-effort cleanup of previously detached project trees left in hidden staging."""
        trash_root = self.trash_dir
        if not trash_root.exists() or _is_reparse_or_symlink(trash_root):
            return 0
        try:
            if trash_root.resolve().parent != self.library_dir:
                return 0
            entries = list(trash_root.iterdir())
        except OSError:
            return 0

        cleaned = 0
        for entry in entries:
            entry_key = os.path.normcase(str(entry))
            with self._lock:
                if entry_key in self._active_trash_paths:
                    continue
                self._active_trash_paths.add(entry_key)
            try:
                if _is_reparse_or_symlink(entry):
                    continue
                if entry.is_dir():
                    self._rmtree_staged(entry)
                    cleaned += 1
            except (OSError, WebServiceError):
                continue
            finally:
                with self._lock:
                    self._active_trash_paths.discard(entry_key)

        try:
            if trash_root.is_dir() and not any(trash_root.iterdir()):
                trash_root.rmdir()
        except OSError:
            pass
        return cleaned

    def delete_project(self, project_id: str) -> tuple[int, dict[str, Any]]:
        """Safely delete one library project with reader draining, lock checks, and atomic detach."""
        root = self._resolve_project_root(project_id)
        key = _canonical_project_key(root)

        # Read title while project is still readable (best-effort under read lease).
        title = root.name
        try:
            with self._project_read_lease(root):
                title = project_library.display_title(root) or root.name
        except WebServiceError as exc:
            if exc.code == "project_busy":
                raise
            title = root.name
        except OSError:
            title = root.name

        # A voice reference scan must see the project or its pending deletion.
        with self._omni_voices_lock, self._lock:
            if self._is_project_busy_locked(project_id, key):
                raise WebServiceError(
                    t(
                        "Dự án đang có tác vụ ghi, xử lý nền hoặc đang được xóa. Hãy đợi hoàn tất hoặc bấm Tạm dừng trước."
                    ),
                    status=409,
                    code="project_busy",
                )
            self._deleting_keys.add(key)

        with self._lock:
            deadline = monotonic() + self._delete_drain_timeout_seconds
            while self._active_readers.get(key, 0) > 0:
                remaining = deadline - monotonic()
                if remaining <= 0:
                    self._deleting_keys.discard(key)
                    raise WebServiceError(
                        t(
                            "Dự án đang được đọc hoặc đang phát/tải tệp âm thanh MP3. Hãy dừng phát/tải rồi thử xóa lại."
                        ),
                        status=409,
                        code="project_busy",
                    )
                self._readers_drained.wait(timeout=remaining)

        staged_key: str | None = None
        try:
            # Re-verify direct directory identity right before checking locks and detaching.
            verified_root = self._resolve_project_root(project_id)
            if _canonical_project_key(verified_root) != key:
                raise WebServiceError(
                    t("Đường dẫn dự án đã thay đổi ngoài dự kiến."),
                    status=409,
                    code="project_busy",
                )
            pre_stat = os.lstat(verified_root)

            # Check inter-process .project.lock without instantiating Project().
            self._probe_interprocess_lock(verified_root)

            trash_root = self.trash_dir
            trash_root.mkdir(exist_ok=True)
            if _is_reparse_or_symlink(trash_root) or trash_root.resolve().parent != self.library_dir:
                raise WebServiceError(
                    t("Thư mục tạm xóa không an toàn."),
                    status=500,
                    code="trash_dir_unsafe",
                )

            staged_path = trash_root / f"{verified_root.name}-{uuid4().hex}"
            staged_key = os.path.normcase(str(staged_path))
            with self._lock:
                self._active_trash_paths.add(staged_key)

            try:
                self._detach_project_dir(verified_root, staged_path)
            except FileNotFoundError as exc:
                raise WebServiceError(
                    t("Không tìm thấy dự án trong thư viện cục bộ."),
                    status=404,
                    code="project_not_found",
                ) from exc
            except OSError as exc:
                raise WebServiceError(
                    t(
                        "Không thể xóa vì thư mục hoặc tệp của dự án đang bị chương trình khác mở hoặc giữ khóa. "
                        "Hãy đóng các cửa sổ/chương trình đang mở tệp của dự án rồi thử lại."
                    ),
                    status=409,
                    code="project_locked",
                    details={"locked": True},
                ) from exc

            # Detach succeeded: project is now out of library_dir. Verify detached identity & lock state.
            post_stat = os.lstat(staged_path)
            if _is_reparse_or_symlink(staged_path) or staged_path.resolve().parent != trash_root.resolve():
                raise WebServiceError(
                    t("Thư mục dự án sau khi tách không hợp lệ."),
                    status=500,
                    code="detach_verification_failed",
                )
            if pre_stat.st_ino and post_stat.st_ino and (post_stat.st_dev, post_stat.st_ino) != (
                pre_stat.st_dev,
                pre_stat.st_ino,
            ):
                raise WebServiceError(
                    t("Danh tính thư mục dự án thay đổi ngay tại điểm tách."),
                    status=409,
                    code="project_locked",
                )

            # Verify lock state at detach point before deleting any files (critical on POSIX).
            try:
                self._probe_interprocess_lock(staged_path)
            except WebServiceError as exc:
                if exc.code == "project_locked":
                    try:
                        os.rename(staged_path, verified_root)
                    except OSError:
                        pass
                raise

            # Clear in-memory state for this project now that it is detached from the library.
            with self._lock:
                self._jobs.pop(project_id, None)
                self._invalidate_project_uncertain_tokens_locked(project_id)
                self._write_busy.discard(project_id)
                self._write_busy_keys.discard(key)
            self._m4b_store.purge_project(key)

            try:
                self._rmtree_staged(staged_path)
            except OSError:
                # Never restore a partially-deleted tree; leave it in hidden staging for deferred cleanup.
                return (
                    202,
                    {
                        "deleted": True,
                        "cleanup_pending": True,
                        "status": "cleanup_pending",
                        "code": "cleanup_pending",
                        "project_id": project_id,
                        "title": title,
                        "message": t(
                            'Đã gỡ dự án "{title}" khỏi thư viện, nhưng một số tệp trên đĩa đang tạm bị khóa '
                            "và sẽ tự động được dọn sạch sau.",
                            title=title,
                        ),
                    },
                )

            try:
                if trash_root.is_dir() and not any(trash_root.iterdir()):
                    trash_root.rmdir()
            except OSError:
                pass

            return (
                200,
                {
                    "deleted": True,
                    "cleanup_pending": False,
                    "status": "deleted",
                    "project_id": project_id,
                    "title": title,
                    "message": t('Đã xóa hoàn toàn dự án "{title}" khỏi thư viện.', title=title),
                },
            )
        finally:
            with self._lock:
                self._deleting_keys.discard(key)
                if staged_key is not None:
                    self._active_trash_paths.discard(staged_key)

    # ------------------------------------------------------------------
    # Audio resolution (strictly current MP3 inside project root)
    # ------------------------------------------------------------------

    @staticmethod
    def _project_bound_run_number(project: Project) -> int:
        root = project.root.resolve()
        out = project.output_root.resolve()
        if out == root:
            return 1
        runs_dir = root / ".project-runs"
        if out.parent == runs_dir and out.name.startswith("run-"):
            suffix = out.name[4:]
            if suffix.isascii() and suffix.isdigit() and int(suffix) >= 2:
                return int(suffix)
        raise ValueError("Không xác định được phiên bản dự án từ thư mục đầu ra.")

    @staticmethod
    def _validate_optional_audio_revision(raw_rev: object) -> str | None:
        if raw_rev is None:
            return None
        if not isinstance(raw_rev, str):
            raise WebServiceError(
                t("Mã phiên bản dữ liệu ({key}) không hợp lệ.", key="rev"),
                status=400,
                code="invalid_revision",
            )
        cleaned = raw_rev.strip()
        if not cleaned or any(ch.isspace() or ord(ch) < 32 for ch in cleaned):
            raise WebServiceError(
                t("Mã phiên bản dữ liệu ({key}) không hợp lệ.", key="rev"),
                status=400,
                code="invalid_revision",
            )
        return cleaned

    @staticmethod
    def _stale_audio_run_error(
        *,
        expected_run_number: int,
        active_run_number: int,
        resource: str,
        extra_details: dict[str, Any] | None = None,
    ) -> WebServiceError:
        details: dict[str, Any] = {
            "resource": resource,
            "active_run_number": active_run_number,
            "expected_run_number": expected_run_number,
        }
        if extra_details:
            details.update(extra_details)
        return WebServiceError(
            t(
                "Dữ liệu đang xem thuộc phiên bản #{expected_run_number}, nhưng dự án hiện ở phiên bản #{active_run_number}.",
                expected_run_number=expected_run_number,
                active_run_number=active_run_number,
            ),
            status=409,
            code="stale_run",
            details=details,
        )

    @staticmethod
    def _stale_audio_revision_error(
        *,
        expected_revision: str,
        current_revision: str,
        active_run_number: int,
        resource: str,
        extra_details: dict[str, Any] | None = None,
    ) -> WebServiceError:
        details: dict[str, Any] = {
            "resource": resource,
            "active_run_number": active_run_number,
            "current_revision": current_revision,
            "expected_revision": expected_revision,
        }
        if extra_details:
            details.update(extra_details)
        return WebServiceError(
            t("Tệp âm thanh đã thay đổi so với phiên bản đang hiển thị. Hãy tải lại dự án để đồng bộ."),
            status=409,
            code="stale_revision",
            details=details,
        )

    @staticmethod
    def _validate_media_pins(
        expected_run_number: int | None,
        expected_audio_revision: object,
    ) -> tuple[int | None, str | None]:
        return (
            _validate_optional_expected_run(expected_run_number),
            WebService._validate_optional_audio_revision(expected_audio_revision),
        )

    @staticmethod
    def _ensure_media_path_within(project: Project, candidate: Path) -> Path:
        if _is_reparse_or_symlink(candidate):
            raise WebServiceError(
                t("Đường dẫn tài nguyên nằm ngoài thư mục dự án."),
                status=403,
                code="forbidden_path",
            )
        safe_path = _ensure_within(project.output_root, candidate)
        return _ensure_within(project.root, safe_path)

    @classmethod
    def _assert_media_active_run(
        cls,
        root: Path,
        *,
        expected_run_number: int | None,
        resource: str,
        extra_details: dict[str, Any] | None = None,
    ) -> int:
        active_run_number = _read_active_run_number(root)
        if expected_run_number is not None and active_run_number != expected_run_number:
            raise cls._stale_audio_run_error(
                expected_run_number=expected_run_number,
                active_run_number=active_run_number,
                resource=resource,
                extra_details=extra_details,
            )
        return active_run_number

    @classmethod
    def _assert_project_bound_run(
        cls,
        root: Path,
        project: Project,
        *,
        active_run_number: int,
        expected_run_number: int | None,
        resource: str,
        extra_details: dict[str, Any] | None = None,
    ) -> int:
        project_run_number = cls._project_bound_run_number(project)
        if expected_run_number is not None and project_run_number != expected_run_number:
            raise cls._stale_audio_run_error(
                expected_run_number=expected_run_number,
                active_run_number=project_run_number,
                resource=resource,
                extra_details=extra_details,
            )
        if project_run_number != active_run_number:
            current_run = _read_active_run_number(root)
            raise cls._stale_audio_run_error(
                expected_run_number=active_run_number,
                active_run_number=current_run,
                resource=resource,
                extra_details=extra_details,
            )
        return project_run_number

    @staticmethod
    def _merged_scope_for_path(path: Path, volume_id: int | None) -> str:
        name = path.name
        if name == "toan-bo.mp3":
            return "all"
        if name.startswith("tap-") and name.endswith(".mp3"):
            digits = name[4:-4]
            if digits.isascii() and digits.isdigit() and int(digits) > 0:
                return str(int(digits))
        return "all" if volume_id is None else str(volume_id)

    @staticmethod
    def _audio_identity_fingerprint(base_fingerprint: str, content_digest: str) -> str:
        return f"{base_fingerprint}:{content_digest}"

    @classmethod
    def _make_previous_export_revision(
        cls,
        active_run_number: int,
        *,
        language: str,
        scope: str,
        filename: str,
        file_size: int,
        sha256: str,
    ) -> str:
        fp = f"{language}:previous:{scope}:{filename}:{sha256}"
        return cls._make_audio_revision(active_run_number, file_size, 0, fp)

    @staticmethod
    def _validate_optional_media_language(language: object) -> str | None:
        if language is None:
            return None
        if not isinstance(language, str):
            raise WebServiceError(
                t("Mã ngôn ngữ âm thanh không hợp lệ."),
                status=400,
                code="invalid_language",
            )
        from ..projects import edition_exports

        try:
            return edition_exports.normalize_media_language(language)
        except ValueError as exc:
            raise WebServiceError(
                t("Mã ngôn ngữ âm thanh không hợp lệ."),
                status=400,
                code="invalid_language",
            ) from exc

    def _resolve_verified_audio_revision(
        self,
        path: Path,
        *,
        run_number: int,
        base_fingerprint: str,
        persisted_digest: str | None,
    ) -> tuple[os.stat_result, str] | None:
        """Compute run+stat+content-digest revision for a current audio file without writing to disk."""
        if _is_reparse_or_symlink(path):
            return None
        if persisted_digest is not None:
            if not is_valid_sha256(persisted_digest):
                return None
            try:
                st = path.stat()
            except OSError:
                return None
            if not stat.S_ISREG(st.st_mode) or st.st_size <= 0:
                return None
            eff_fp = self._audio_identity_fingerprint(base_fingerprint, persisted_digest)
            return st, self._make_audio_revision(run_number, st.st_size, st.st_mtime_ns, eff_fp)

        try:
            with path.open("rb") as handle:
                st = os.fstat(handle.fileno())
                if not stat.S_ISREG(st.st_mode) or st.st_size <= 0:
                    return None
                observed_digest = audio_content_digest(handle)
        except (OSError, ValueError):
            return None
        if not is_valid_sha256(observed_digest):
            return None
        eff_fp = self._audio_identity_fingerprint(base_fingerprint, observed_digest)
        return st, self._make_audio_revision(run_number, st.st_size, st.st_mtime_ns, eff_fp)

    def _verify_opened_audio_unchanged(
        self,
        *,
        root: Path,
        safe_path: Path,
        f_stat: os.stat_result,
        project_run_number: int,
        fingerprint: str,
        audio_revision: str,
        expected_run_number: int | None,
        expected_audio_revision: str | None,
        resource: str,
        extra_details: dict[str, Any] | None = None,
        handle: BinaryIO | None = None,
        expected_sha256: str | None = None,
    ) -> None:
        current_run = _read_active_run_number(root)
        if current_run != project_run_number:
            raise self._stale_audio_run_error(
                expected_run_number=expected_run_number or project_run_number,
                active_run_number=current_run,
                resource=resource,
                extra_details=extra_details,
            )
        if expected_run_number is not None and project_run_number != expected_run_number:
            raise self._stale_audio_run_error(
                expected_run_number=expected_run_number,
                active_run_number=project_run_number,
                resource=resource,
                extra_details=extra_details,
            )
        try:
            p_stat = safe_path.stat()
        except OSError as exc:
            raise WebServiceError(
                t("Tệp âm thanh đã thay đổi so với phiên bản đang hiển thị. Hãy tải lại dự án để đồng bộ."),
                status=409,
                code="stale_revision",
                details={
                    "resource": resource,
                    "active_run_number": project_run_number,
                    **(extra_details or {}),
                },
            ) from exc
        if not (
            os.path.samestat(f_stat, p_stat)
            and f_stat.st_size == p_stat.st_size
            and f_stat.st_mtime_ns == p_stat.st_mtime_ns
            and (sys.platform == "win32" or f_stat.st_ctime_ns == p_stat.st_ctime_ns)
        ):
            current_rev = self._make_audio_revision(
                project_run_number,
                p_stat.st_size,
                p_stat.st_mtime_ns,
                fingerprint,
            )
            raise self._stale_audio_revision_error(
                expected_revision=expected_audio_revision or audio_revision,
                current_revision=current_rev,
                active_run_number=project_run_number,
                resource=resource,
                extra_details=extra_details,
            )
        if handle is not None:
            try:
                cur_f_stat = os.fstat(handle.fileno())
            except OSError as exc:
                raise self._stale_audio_revision_error(
                    expected_revision=expected_audio_revision or audio_revision,
                    current_revision="",
                    active_run_number=project_run_number,
                    resource=resource,
                    extra_details=extra_details,
                ) from exc
            if (
                cur_f_stat.st_size != f_stat.st_size
                or cur_f_stat.st_mtime_ns != f_stat.st_mtime_ns
                or cur_f_stat.st_ctime_ns != f_stat.st_ctime_ns
            ):
                current_rev = self._make_audio_revision(
                    project_run_number,
                    cur_f_stat.st_size,
                    cur_f_stat.st_mtime_ns,
                    fingerprint,
                )
                raise self._stale_audio_revision_error(
                    expected_revision=expected_audio_revision or audio_revision,
                    current_revision=current_rev,
                    active_run_number=project_run_number,
                    resource=resource,
                    extra_details=extra_details,
                )
        if expected_sha256 is not None:
            if handle is None or not matches_audio_digest(handle, expected_sha256):
                raise self._stale_audio_revision_error(
                    expected_revision=expected_audio_revision or audio_revision,
                    current_revision="",
                    active_run_number=project_run_number,
                    resource=resource,
                    extra_details=extra_details,
                )

    def _open_verified_audio_handle(
        self,
        *,
        root: Path,
        safe_path: Path,
        project_run_number: int,
        fingerprint: str,
        expected_run_number: int | None,
        expected_audio_revision: str | None,
        resource: str,
        extra_details: dict[str, Any] | None = None,
        expected_sha256: str | None = None,
    ) -> tuple[BinaryIO, os.stat_result, str, str]:
        try:
            handle: BinaryIO = safe_path.open("rb")
        except OSError as exc:
            raise WebServiceError(
                t("Tệp âm thanh không còn tồn tại trên đĩa."),
                status=404,
                code="audio_missing",
            ) from exc

        try:
            f_stat = os.fstat(handle.fileno())
            if not stat.S_ISREG(f_stat.st_mode) or f_stat.st_size <= 0:
                raise WebServiceError(
                    t("Tệp âm thanh không còn tồn tại trên đĩa."),
                    status=404,
                    code="audio_missing",
                )
            if expected_sha256 is not None:
                effective_digest = expected_sha256
            else:
                try:
                    observed_digest = audio_content_digest(handle)
                except (OSError, ValueError) as exc:
                    raise self._stale_audio_revision_error(
                        expected_revision=expected_audio_revision or "",
                        current_revision="",
                        active_run_number=project_run_number,
                        resource=resource,
                        extra_details=extra_details,
                    ) from exc
                if not is_valid_sha256(observed_digest):
                    raise self._stale_audio_revision_error(
                        expected_revision=expected_audio_revision or "",
                        current_revision="",
                        active_run_number=project_run_number,
                        resource=resource,
                        extra_details=extra_details,
                    )
                effective_digest = observed_digest

            effective_fp = self._audio_identity_fingerprint(fingerprint, effective_digest)
            actual_rev = self._make_audio_revision(
                project_run_number,
                f_stat.st_size,
                f_stat.st_mtime_ns,
                effective_fp,
            )
            self._verify_opened_audio_unchanged(
                root=root,
                safe_path=safe_path,
                f_stat=f_stat,
                project_run_number=project_run_number,
                fingerprint=effective_fp,
                audio_revision=actual_rev,
                expected_run_number=expected_run_number,
                expected_audio_revision=expected_audio_revision,
                resource=resource,
                extra_details=extra_details,
                handle=handle,
                expected_sha256=effective_digest,
            )
            if expected_audio_revision is not None and actual_rev != expected_audio_revision:
                raise self._stale_audio_revision_error(
                    expected_revision=expected_audio_revision,
                    current_revision=actual_rev,
                    active_run_number=project_run_number,
                    resource=resource,
                    extra_details=extra_details,
                )
            return handle, f_stat, actual_rev, effective_digest
        except BaseException:
            handle.close()
            raise

    def _open_verified_previous_audio_handle(
        self,
        *,
        root: Path,
        safe_path: Path,
        project_run_number: int,
        language: str,
        scope: str,
        logical_filename: str,
        expected_file_size: int,
        expected_file_mtime_ns: int,
        expected_sha256: str,
        expected_run_number: int | None,
        expected_audio_revision: str | None,
        resource: str,
        extra_details: dict[str, Any] | None = None,
    ) -> tuple[BinaryIO, os.stat_result, str, str]:
        try:
            handle: BinaryIO = safe_path.open("rb")
        except OSError as exc:
            raise WebServiceError(
                t("Tệp bản xuất trước không còn tồn tại trên đĩa."),
                status=404,
                code="previous_export_not_available",
            ) from exc

        try:
            f_stat = os.fstat(handle.fileno())
            if (
                not stat.S_ISREG(f_stat.st_mode)
                or f_stat.st_size <= 0
                or f_stat.st_size != expected_file_size
                or f_stat.st_mtime_ns != expected_file_mtime_ns
            ):
                raise WebServiceError(
                    t("Tệp bản xuất trước đã thay đổi hoặc không còn hợp lệ."),
                    status=404,
                    code="previous_export_not_available",
                )
            actual_rev = self._make_previous_export_revision(
                project_run_number,
                language=language,
                scope=scope,
                filename=logical_filename,
                file_size=f_stat.st_size,
                sha256=expected_sha256,
            )
            effective_fp = f"{language}:previous:{scope}:{logical_filename}:{expected_sha256}"
            self._verify_opened_audio_unchanged(
                root=root,
                safe_path=safe_path,
                f_stat=f_stat,
                project_run_number=project_run_number,
                fingerprint=effective_fp,
                audio_revision=actual_rev,
                expected_run_number=expected_run_number,
                expected_audio_revision=expected_audio_revision,
                resource=resource,
                extra_details=extra_details,
                handle=handle,
                expected_sha256=expected_sha256,
            )
            if expected_audio_revision is not None and actual_rev != expected_audio_revision:
                raise self._stale_audio_revision_error(
                    expected_revision=expected_audio_revision,
                    current_revision=actual_rev,
                    active_run_number=project_run_number,
                    resource=resource,
                    extra_details=extra_details,
                )
            return handle, f_stat, actual_rev, expected_sha256
        except BaseException:
            handle.close()
            raise

    @contextmanager
    def open_chapter_audio_stream(
        self,
        project_id: str,
        chapter_id: int,
        *,
        language: str | None = None,
        download: bool = False,
        expected_run_number: int | None = None,
        expected_audio_revision: str | None = None,
    ) -> Generator[OpenedAudioStream, None, None]:
        """Resolve and atomically open chapter MP3 under a read lease, enforcing language/run/rev pins."""
        if chapter_id <= 0:
            raise WebServiceError(t("Mã chương không hợp lệ."), status=400, code="invalid_chapter")
        validated_lang = self._validate_optional_media_language(language)
        validated_run, validated_rev = self._validate_media_pins(expected_run_number, expected_audio_revision)
        root = self._resolve_project_root(project_id)
        extra_details: dict[str, Any] = {"chapter_id": chapter_id}
        if validated_lang is not None:
            extra_details["language"] = validated_lang
        with self._project_read_lease(root):
            active_run_number = self._assert_media_active_run(
                root,
                expected_run_number=validated_run,
                resource="chapter_audio",
                extra_details=extra_details,
            )
            handle: BinaryIO | None = None
            try:
                with self._readonly_project(project_id, root) as project:
                    project_run_number = self._assert_project_bound_run(
                        root,
                        project,
                        active_run_number=active_run_number,
                        expected_run_number=validated_run,
                        resource="chapter_audio",
                        extra_details=extra_details,
                    )
                    effective_lang = (
                        validated_lang
                        if validated_lang is not None
                        else (project.setting("target_language", TARGET) or TARGET)
                    )
                    extra_details["language"] = effective_lang
                    chapter = next((c for c in project.chapters() if c.id == chapter_id), None)
                    if chapter is None:
                        raise WebServiceError(t("Không tìm thấy chương."), status=404, code="chapter_not_found")
                    path = project.audio_current_path(chapter.id, effective_lang, allow_export=False)
                    if path is None:
                        has_merged = (
                            project.audio_current_path(chapter.id, effective_lang, allow_export=True)
                            is not None
                        )
                        raise WebServiceError(
                            (
                                t(
                                    "Chương này không còn tệp MP3 riêng (dự án hiện chỉ lưu tệp MP3 gộp). "
                                    "Hãy nghe hoặc tải tệp MP3 gộp theo phạm vi."
                                )
                                if has_merged
                                else t("Chương này chưa có tệp MP3 hiện hành.")
                            ),
                            status=404,
                            code="audio_not_available",
                        )
                    safe_path = self._ensure_media_path_within(project, path)
                    audio_row = project.db.execute(
                        "SELECT fingerprint FROM audio WHERE chapter=? AND version=?",
                        (chapter.id, effective_lang),
                    ).fetchone()
                    audio_fp = str(audio_row[0]) if audio_row else ""
                    expected_sha256 = project.chapter_audio_digest(chapter.id, effective_lang)
                    safe_title = _INVALID_FILENAME_CHARS_RE.sub("_", chapter.title).strip(" .")[:80]
                    lang_part = "" if effective_lang == TARGET else f"-{effective_lang}"
                    download_name = (
                        f"{chapter.id:04d}{lang_part}-{safe_title}.mp3" if safe_title else safe_path.name
                    )
                    del download
                    handle, f_stat, actual_rev, _ = self._open_verified_audio_handle(
                        root=root,
                        safe_path=safe_path,
                        project_run_number=project_run_number,
                        fingerprint=f"{effective_lang}:{audio_fp}",
                        expected_run_number=validated_run,
                        expected_audio_revision=validated_rev,
                        resource="chapter_audio",
                        extra_details=extra_details,
                        expected_sha256=expected_sha256,
                    )
                assert handle is not None
                yield OpenedAudioStream(
                    path=safe_path,
                    download_name=download_name,
                    handle=handle,
                    file_size=f_stat.st_size,
                    file_mtime_ns=f_stat.st_mtime_ns,
                    active_run_number=project_run_number,
                    audio_revision=actual_rev,
                )
            finally:
                if handle is not None:
                    handle.close()

    def resolve_chapter_audio(
        self,
        project_id: str,
        chapter_id: int,
        *,
        language: str | None = None,
        download: bool = False,
        expected_run_number: int | None = None,
        expected_audio_revision: str | None = None,
    ) -> tuple[Path, str]:
        with self.open_chapter_audio_stream(
            project_id,
            chapter_id,
            language=language,
            download=download,
            expected_run_number=expected_run_number,
            expected_audio_revision=expected_audio_revision,
        ) as stream:
            return stream.path, stream.download_name

    @contextmanager
    def open_merged_audio_stream(
        self,
        project_id: str,
        *,
        volume_id: int | None = None,
        language: str | None = None,
        download: bool = False,
        expected_run_number: int | None = None,
        expected_audio_revision: str | None = None,
    ) -> Generator[OpenedAudioStream, None, None]:
        """Resolve and atomically open merged MP3 under a read lease, enforcing language/run/rev pins."""
        validated_lang = self._validate_optional_media_language(language)
        validated_run, validated_rev = self._validate_media_pins(expected_run_number, expected_audio_revision)
        root = self._resolve_project_root(project_id)
        extra_details: dict[str, Any] = {"volume_id": volume_id}
        if validated_lang is not None:
            extra_details["language"] = validated_lang
        with self._project_read_lease(root):
            active_run_number = self._assert_media_active_run(
                root,
                expected_run_number=validated_run,
                resource="merged_audio",
                extra_details=extra_details,
            )
            handle: BinaryIO | None = None
            try:
                with self._readonly_project(project_id, root) as project:
                    project_run_number = self._assert_project_bound_run(
                        root,
                        project,
                        active_run_number=active_run_number,
                        expected_run_number=validated_run,
                        resource="merged_audio",
                        extra_details=extra_details,
                    )
                    effective_lang = (
                        validated_lang
                        if validated_lang is not None
                        else (project.setting("target_language", TARGET) or TARGET)
                    )
                    extra_details["language"] = effective_lang
                    volumes = project.volumes()
                    if volume_id is not None and volume_id not in {v.id for v in volumes}:
                        raise WebServiceError(t("Tập không tồn tại."), status=404, code="volume_not_found")
                    path = self._resolve_current_merged_audio(
                        project, project.chapters(), volume_id, effective_lang
                    )
                    if path is None:
                        raise WebServiceError(
                            t("Chưa có tệp MP3 gộp hiện hành cho phạm vi này."),
                            status=404,
                            code="merged_audio_not_available",
                        )
                    safe_path = self._ensure_media_path_within(project, path)
                    merged_scope = self._merged_scope_for_path(safe_path, volume_id)
                    expected_sha256 = project.merged_export_digest(effective_lang, merged_scope)
                    title = project_library.project_display_title(project)
                    safe_title = _INVALID_FILENAME_CHARS_RE.sub("_", title).strip(" .")[:80] or "sach-noi"
                    lang_part = "" if effective_lang == TARGET else f"-{effective_lang}"
                    suffix = f"-tap-{volume_id:04d}" if volume_id is not None else "-toan-bo"
                    download_name = f"{safe_title}{lang_part}{suffix}.mp3"
                    del download
                    handle, f_stat, actual_rev, _ = self._open_verified_audio_handle(
                        root=root,
                        safe_path=safe_path,
                        project_run_number=project_run_number,
                        fingerprint=f"{effective_lang}:{safe_path.name}",
                        expected_run_number=validated_run,
                        expected_audio_revision=validated_rev,
                        resource="merged_audio",
                        extra_details=extra_details,
                        expected_sha256=expected_sha256,
                    )
                assert handle is not None
                yield OpenedAudioStream(
                    path=safe_path,
                    download_name=download_name,
                    handle=handle,
                    file_size=f_stat.st_size,
                    file_mtime_ns=f_stat.st_mtime_ns,
                    active_run_number=project_run_number,
                    audio_revision=actual_rev,
                )
            finally:
                if handle is not None:
                    handle.close()

    def resolve_merged_audio(
        self,
        project_id: str,
        *,
        volume_id: int | None = None,
        language: str | None = None,
        download: bool = False,
        expected_run_number: int | None = None,
        expected_audio_revision: str | None = None,
    ) -> tuple[Path, str]:
        with self.open_merged_audio_stream(
            project_id,
            volume_id=volume_id,
            language=language,
            download=download,
            expected_run_number=expected_run_number,
            expected_audio_revision=expected_audio_revision,
        ) as stream:
            return stream.path, stream.download_name

    def export_m4b(
        self,
        project_id: str,
        payload: M4bExportPayload,
        *,
        volume_id: int | None = None,
        language: str | None = None,
        expected_run_number: int | None = None,
        expected_audio_revision: str | None = None,
    ) -> dict[str, str]:
        """Stage pinned current merged MP3 + metadata, compute exact TOC boundaries, and build an M4B download."""
        validated_lang = self._validate_optional_media_language(language)
        validated_run, validated_rev = self._validate_media_pins(
            expected_run_number, expected_audio_revision
        )
        root = self._resolve_project_root(project_id)
        project_key = _canonical_project_key(root)
        with self._lock:
            if self._closed:
                raise WebServiceError(
                    t("Máy chủ cục bộ đang tắt, không thể tạo tệp M4B."),
                    status=503,
                    code="server_shutting_down",
                )
        extra_details: dict[str, Any] = {"volume_id": volume_id}
        if validated_lang is not None:
            extra_details["language"] = validated_lang

        from ..speech import m4b as speech_m4b

        # Keep deletion/recreation of the same project ID from racing download publication.
        with self._m4b_semaphore, self._project_read_lease(root):
            with self._lock:
                if self._closed:
                    raise WebServiceError(
                        t("Máy chủ cục bộ đang tắt, không thể tạo tệp M4B."),
                        status=503,
                        code="server_shutting_down",
                    )

            staging_dir = tempfile.TemporaryDirectory(prefix="story-audiobook-m4b-stage-")
            try:
                staging_root = Path(staging_dir.name)
                staged_source = staging_root / "source.mp3"
                staged_cover: Path | None = None

                with self._project_read_lease(root):
                    active_run_number = self._assert_media_active_run(
                        root,
                        expected_run_number=validated_run,
                        resource="m4b_export",
                        extra_details=extra_details,
                    )
                    merged_handle: BinaryIO | None = None
                    try:
                        with self._readonly_project(project_id, root) as project:
                            project_run_number = self._assert_project_bound_run(
                                root,
                                project,
                                active_run_number=active_run_number,
                                expected_run_number=validated_run,
                                resource="m4b_export",
                                extra_details=extra_details,
                            )
                            effective_lang = (
                                validated_lang
                                if validated_lang is not None
                                else (project.setting("target_language", TARGET) or TARGET)
                            )
                            extra_details["language"] = effective_lang
                            volumes = project.volumes()
                            if volume_id is not None and volume_id not in {v.id for v in volumes}:
                                raise WebServiceError(t("Tập không tồn tại."), status=404, code="volume_not_found")
                            all_chapters = project.chapters()
                            scoped_chapters = included_chapters(all_chapters, volume_id)
                            scoped_ids = [ch.id for ch in scoped_chapters]
                            merged_path = self._resolve_current_merged_audio(
                                project, all_chapters, volume_id, effective_lang
                            )
                            if merged_path is None or not scoped_ids:
                                raise WebServiceError(
                                    t("Chưa có tệp MP3 gộp hiện hành cho phạm vi này."),
                                    status=404,
                                    code="merged_audio_not_available",
                                )
                            safe_path = self._ensure_media_path_within(project, merged_path)
                            merged_scope = self._merged_scope_for_path(safe_path, volume_id)
                            expected_sha256 = project.merged_export_digest(effective_lang, merged_scope)
                            receipt_raw = project.setting(f"audio_export:{effective_lang}:{merged_scope}")
                            saved_chapters: list[tuple[int, str]] = []
                            if receipt_raw:
                                try:
                                    parsed_receipt: object = json.loads(receipt_raw)
                                    if is_dict(parsed_receipt):
                                        raw_chapters = parsed_receipt.get("chapters")
                                        if is_list(raw_chapters):
                                            for row in raw_chapters:
                                                if (
                                                    is_list(row)
                                                    and len(row) == 2
                                                    and type(row[0]) is int
                                                    and isinstance(row[1], str)
                                                ):
                                                    saved_chapters.append((int(row[0]), row[1]))
                                except ValueError:
                                    pass
                            if not saved_chapters or [cid for cid, _ in saved_chapters] != scoped_ids:
                                raise WebServiceError(
                                    t("Chưa có tệp MP3 gộp hiện hành cho phạm vi này."),
                                    status=404,
                                    code="merged_audio_not_available",
                                )

                            base_fp = f"{effective_lang}:{safe_path.name}"
                            merged_handle, f_stat, actual_rev, actual_digest = self._open_verified_audio_handle(
                                root=root,
                                safe_path=safe_path,
                                project_run_number=project_run_number,
                                fingerprint=base_fp,
                                expected_run_number=validated_run,
                                expected_audio_revision=validated_rev,
                                resource="m4b_export",
                                extra_details=extra_details,
                                expected_sha256=expected_sha256,
                            )

                            ffmpeg_bin = self._which_fn("ffmpeg")
                            if not ffmpeg_bin or not str(ffmpeg_bin).strip():
                                raise WebServiceError(
                                    t("Không tìm thấy FFmpeg trong PATH. Hãy cài đặt FFmpeg rồi thử lại."),
                                    status=422,
                                    code="ffmpeg_unavailable",
                                )
                            ffmpeg_bin_str = str(ffmpeg_bin).strip()

                            merged_handle.seek(0)
                            with staged_source.open("wb") as out_f:
                                shutil.copyfileobj(merged_handle, out_f, length=64 * 1024)
                            self._verify_opened_audio_unchanged(
                                root=root,
                                safe_path=safe_path,
                                f_stat=f_stat,
                                project_run_number=project_run_number,
                                fingerprint=self._audio_identity_fingerprint(base_fp, actual_digest),
                                audio_revision=actual_rev,
                                expected_run_number=validated_run,
                                expected_audio_revision=validated_rev,
                                resource="m4b_export",
                                extra_details=extra_details,
                                handle=merged_handle,
                                expected_sha256=actual_digest,
                            )
                            merged_handle.close()
                            merged_handle = None

                            cover_bytes = payload.cover_bytes
                            epub_title = ""
                            if volumes and (cover_bytes is None or not payload.title):
                                source_volume = volume_id if volume_id is not None else volumes[0].id
                                epub = m4b_epub_sources(project).get(source_volume)
                                if epub is not None:
                                    epub_title, embedded = m4b_epub_defaults(epub, include_cover=cover_bytes is None)
                                    if cover_bytes is None:
                                        cover_bytes = embedded
                            if cover_bytes is not None:
                                staged_cover = staging_root / "cover"
                                staged_cover.write_bytes(cover_bytes)

                            effective_title = payload.title or epub_title or project_library.project_display_title(project)
                            safe_title = (
                                _INVALID_FILENAME_CHARS_RE.sub("_", effective_title).strip(" .")[:80]
                                or "sach-noi"
                            )
                            lang_part = "" if effective_lang == TARGET else f"-{effective_lang}"
                            suffix = f"-tap-{volume_id:04d}" if volume_id is not None else "-toan-bo"
                            download_name = f"{safe_title}{lang_part}{suffix}.m4b"

                            chapter_by_id = {ch.id: ch for ch in scoped_chapters}
                            try:
                                chapters_toc = resolve_m4b_chapter_boundaries(
                                    root=root,
                                    project=project,
                                    project_run_number=project_run_number,
                                    effective_lang=effective_lang,
                                    saved_chapters=saved_chapters,
                                    chapter_by_id=chapter_by_id,
                                    ffmpeg_bin=ffmpeg_bin_str,
                                    open_verified_audio_handle_fn=self._open_verified_audio_handle,
                                    verify_opened_audio_unchanged_fn=self._verify_opened_audio_unchanged,
                                    ensure_media_path_within_fn=self._ensure_media_path_within,
                                )
                            except M4bExportError as exc:
                                raise WebServiceError(
                                    exc.message,
                                    status=exc.status,
                                    code=exc.code,
                                    details=exc.details,
                                ) from exc
                    finally:
                        if merged_handle is not None:
                            merged_handle.close()

                try:
                    download_id, slot_dir = self._m4b_store.allocate_slot()
                except M4bExportError as exc:
                    raise WebServiceError(
                        exc.message,
                        status=exc.status,
                        code=exc.code,
                        details=exc.details,
                    ) from exc
                dest_path = slot_dir / "book.m4b"

                try:
                    try:
                        speech_m4b.write_m4b(
                            staged_source,
                            dest_path,
                            chapters=chapters_toc,
                            title=effective_title,
                            author=payload.author,
                            narrator=payload.narrator,
                            language=effective_lang,
                            cover=staged_cover,
                            allow_invalid_cover=payload.cover_bytes is None,
                            ffmpeg=ffmpeg_bin_str,
                        )
                    except WebServiceError:
                        raise
                    except FileNotFoundError as exc:
                        detail = f"{exc} {getattr(exc, 'filename', '') or ''}".lower()
                        if "ffprobe" in detail:
                            raise WebServiceError(
                                t("Không tìm thấy công cụ FFprobe đi kèm FFmpeg để đọc mốc thời gian chương."),
                                status=422,
                                code="ffprobe_unavailable",
                            ) from exc
                        raise WebServiceError(
                            t("Không tìm thấy FFmpeg trong PATH. Hãy cài đặt FFmpeg rồi thử lại."),
                            status=422,
                            code="ffmpeg_unavailable",
                        ) from exc
                    except (TimeoutError, subprocess.TimeoutExpired) as exc:
                        raise WebServiceError(
                            t("Quá trình xuất tệp M4B vượt quá thời gian chờ. Hãy thử lại hoặc xuất từng tập riêng lẻ."),
                            status=504,
                            code="m4b_export_timeout",
                        ) from exc
                    except speech_m4b.InvalidCoverError as exc:
                        raise WebServiceError(
                            t("Ảnh bìa tải lên không hợp lệ hoặc bị hỏng."),
                            status=400,
                            code="invalid_cover",
                        ) from exc
                    except ValueError as exc:
                        raise WebServiceError(
                            t("Dữ liệu xuất M4B không hợp lệ: {detail}", detail=exc),
                            status=400,
                            code="invalid_m4b_export",
                        ) from exc
                    except (RuntimeError, OSError) as exc:
                        raise WebServiceError(
                            t("Không thể xuất tệp M4B: {detail}", detail=exc),
                            status=500,
                            code="m4b_export_failed",
                        ) from exc

                    if _is_reparse_or_symlink(dest_path) or not dest_path.is_file():
                        raise WebServiceError(
                            t("Tệp M4B đầu ra không hợp lệ sau khi xuất."),
                            status=500,
                            code="m4b_export_failed",
                        )
                    dest_stat = os.lstat(dest_path)
                    if not stat.S_ISREG(dest_stat.st_mode) or dest_stat.st_size <= 0:
                        raise WebServiceError(
                            t("Tệp M4B đầu ra bị rỗng sau khi xuất."),
                            status=500,
                            code="m4b_export_failed",
                        )

                    verified_root = self._resolve_project_root(project_id)
                    if _canonical_project_key(verified_root) != project_key:
                        raise WebServiceError(
                            t("Không tìm thấy dự án trong thư viện cục bộ."),
                            status=404,
                            code="project_not_found",
                        )
                    self._assert_media_active_run(
                        verified_root,
                        expected_run_number=project_run_number,
                        resource="m4b_export",
                        extra_details=extra_details,
                    )

                    try:
                        self._m4b_store.register(
                            download_id=download_id,
                            project_key=project_key,
                            slot_dir=slot_dir,
                            file_path=dest_path,
                            download_name=download_name,
                            file_size=int(dest_stat.st_size),
                        )
                    except M4bExportError as exc:
                        raise WebServiceError(
                            exc.message,
                            status=exc.status,
                            code=exc.code,
                            details=exc.details,
                        ) from exc
                except BaseException:
                    self._m4b_store.discard_slot(slot_dir)
                    raise

                return {
                    "download_url": f"/api/projects/{quote(project_id, safe='')}/audio/m4b/downloads/{download_id}",
                }
            finally:
                staging_dir.cleanup()

    @contextmanager
    def open_m4b_download_stream(
        self,
        project_id: str,
        download_id: str,
    ) -> Generator[OpenedAudioStream, None, None]:
        """Atomically open a generated M4B download isolated to project_id."""
        root = self._resolve_project_root(project_id)
        project_key = _canonical_project_key(root)
        try:
            handle, file_size, file_mtime_ns, download_name, release_fn = (
                self._m4b_store.open_download(
                    project_key=project_key,
                    download_id=download_id,
                )
            )
        except M4bExportError as exc:
            raise WebServiceError(
                exc.message,
                status=exc.status,
                code=exc.code,
                details=exc.details,
            ) from exc
        try:
            yield OpenedAudioStream(
                path=Path(download_name),
                download_name=download_name,
                handle=handle,
                file_size=file_size,
                file_mtime_ns=file_mtime_ns,
                active_run_number=0,
                audio_revision="",
            )
        finally:
            try:
                handle.close()
            finally:
                release_fn()

    @contextmanager
    def open_previous_merged_audio_stream(
        self,
        project_id: str,
        *,
        volume_id: int | None = None,
        language: str | None = None,
        download: bool = False,
        expected_run_number: int | None = None,
        expected_audio_revision: str | None = None,
    ) -> Generator[OpenedAudioStream, None, None]:
        """Atomically open the retained previous merged MP3 (previous-only) with language/run/rev pins."""
        validated_lang = self._validate_optional_media_language(language)
        validated_run, validated_rev = self._validate_media_pins(expected_run_number, expected_audio_revision)
        root = self._resolve_project_root(project_id)
        extra_details: dict[str, Any] = {"volume_id": volume_id}
        if validated_lang is not None:
            extra_details["language"] = validated_lang
        with self._project_read_lease(root):
            active_run_number = self._assert_media_active_run(
                root,
                expected_run_number=validated_run,
                resource="previous_merged_audio",
                extra_details=extra_details,
            )
            handle: BinaryIO | None = None
            try:
                with self._readonly_project(project_id, root) as project:
                    project_run_number = self._assert_project_bound_run(
                        root,
                        project,
                        active_run_number=active_run_number,
                        expected_run_number=validated_run,
                        resource="previous_merged_audio",
                        extra_details=extra_details,
                    )
                    effective_lang = (
                        validated_lang
                        if validated_lang is not None
                        else (project.setting("target_language", TARGET) or TARGET)
                    )
                    extra_details["language"] = effective_lang
                    volumes = project.volumes()
                    if volume_id is not None and volume_id not in {v.id for v in volumes}:
                        raise WebServiceError(t("Tập không tồn tại."), status=404, code="volume_not_found")
                    current_merged = self._resolve_current_merged_audio(
                        project, project.chapters(), volume_id, effective_lang
                    )
                    if current_merged is not None:
                        raise WebServiceError(
                            t("Phạm vi này đã có bản xuất mới hiện hành; bản xuất trước không còn khả dụng."),
                            status=404,
                            code="previous_export_not_available",
                            details=extra_details,
                        )
                    from ..projects import edition_exports

                    resolved_prev = edition_exports.resolve_previous_export(
                        project,
                        effective_lang,
                        volume_id,
                        volumes_count=len(volumes),
                    )
                    if resolved_prev is None:
                        raise WebServiceError(
                            t("Chưa có bản xuất trước hợp lệ cho phạm vi này."),
                            status=404,
                            code="previous_export_not_available",
                            details=extra_details,
                        )
                    safe_path = self._ensure_media_path_within(project, resolved_prev.path)
                    title = project_library.project_display_title(project)
                    safe_title = _INVALID_FILENAME_CHARS_RE.sub("_", title).strip(" .")[:80] or "sach-noi"
                    lang_part = "" if effective_lang == TARGET else f"-{effective_lang}"
                    suffix = f"-tap-{volume_id:04d}" if volume_id is not None else "-toan-bo"
                    download_name = f"{safe_title}{lang_part}{suffix}-previous.mp3"
                    del download
                    handle, f_stat, actual_rev, _ = self._open_verified_previous_audio_handle(
                        root=root,
                        safe_path=safe_path,
                        project_run_number=project_run_number,
                        language=effective_lang,
                        scope=resolved_prev.receipt.scope,
                        logical_filename=resolved_prev.receipt.filename,
                        expected_file_size=resolved_prev.file_size,
                        expected_file_mtime_ns=resolved_prev.file_mtime_ns,
                        expected_sha256=resolved_prev.sha256,
                        expected_run_number=validated_run,
                        expected_audio_revision=validated_rev,
                        resource="previous_merged_audio",
                        extra_details=extra_details,
                    )
                assert handle is not None
                yield OpenedAudioStream(
                    path=safe_path,
                    download_name=download_name,
                    handle=handle,
                    file_size=f_stat.st_size,
                    file_mtime_ns=f_stat.st_mtime_ns,
                    active_run_number=project_run_number,
                    audio_revision=actual_rev,
                )
            finally:
                if handle is not None:
                    handle.close()

    def _resolve_project_audio_folder(
        self,
        project: Project,
        target_lang: str,
    ) -> tuple[Path | None, int]:
        """Resolve the current run's localized MP3 folder (including legacy layouts) strictly inside output_root."""
        output_root = _check_safe_project_dir(project.root, project.output_root)
        try:
            safe_lang = target_lang if target_lang == "original" else language_code(target_lang)
        except ValueError:
            safe_lang = TARGET

        audio_root = output_root / "audio"
        if not audio_root.exists() and not _is_reparse_or_symlink(audio_root):
            return None, 0
        safe_audio_root = _check_safe_project_dir(output_root, audio_root)
        if not safe_audio_root.is_dir():
            return None, 0

        lang_dir = safe_audio_root / safe_lang
        if lang_dir.exists() or _is_reparse_or_symlink(lang_dir):
            safe_lang_dir = _check_safe_project_dir(safe_audio_root, lang_dir)
            if safe_lang_dir.is_dir():
                count = _count_regular_mp3_files(safe_lang_dir)
                if count > 0:
                    return safe_lang_dir, count

        direct_count = _count_regular_mp3_files(safe_audio_root)
        if direct_count > 0:
            return safe_audio_root, direct_count

        sub_matches: list[tuple[Path, int]] = []
        try:
            subdirs = sorted(safe_audio_root.iterdir(), key=lambda p: p.name.casefold())
        except OSError:
            subdirs = []
        for entry in subdirs:
            if entry.name.startswith(".") or _is_reparse_or_symlink(entry):
                continue
            if not entry.is_dir():
                continue
            try:
                safe_sub = _check_safe_project_dir(safe_audio_root, entry)
            except WebServiceError:
                continue
            cnt = _count_regular_mp3_files(safe_sub)
            if cnt > 0:
                sub_matches.append((safe_sub, cnt))
        if len(sub_matches) == 1:
            return sub_matches[0]
        if len(sub_matches) > 1:
            return safe_audio_root, sum(cnt for _, cnt in sub_matches)
        return None, 0

    def open_project_audio_folder(
        self,
        project_id: str,
        *,
        expected_run_number: int | None = None,
        opener: Callable[[Path], None] | None = None,
    ) -> dict[str, Any]:
        """Validate current run & localized MP3 folder and open it in the local file manager."""
        validated_run = _validate_optional_expected_run(expected_run_number)
        root = self._resolve_project_root(project_id)
        with self._project_read_lease(root):
            active_run_number = _read_active_run_number(root)
            if validated_run is not None and active_run_number != validated_run:
                raise WebServiceError(
                    t(
                        "Tab này đang hiển thị phiên bản #{expected_run_number}, nhưng dự án hiện đang ở phiên bản #{active_run_number}. "
                        "Hãy tải lại trang để đồng bộ trước khi mở thư mục MP3.",
                        expected_run_number=validated_run,
                        active_run_number=active_run_number,
                    ),
                    status=409,
                    code="stale_run",
                    details={
                        "active_run_number": active_run_number,
                        "expected_run_number": validated_run,
                    },
                )
            with self._readonly_project(project_id, root) as project:
                target_lang = project.setting("target_language", TARGET) or TARGET
                folder_path, mp3_count = self._resolve_project_audio_folder(project, target_lang)
                if folder_path is None or mp3_count <= 0:
                    raise WebServiceError(
                        t(
                            "Dự án hiện tại chưa có tệp MP3 nào trong phiên bản đang mở. "
                            "Hãy hoàn tất bước 4 (Tạo audio) trước khi mở thư mục MP3."
                        ),
                        status=404,
                        code="audio_folder_not_available",
                        details={
                            "project_id": project_id,
                            "active_run_number": active_run_number,
                        },
                    )
                rel_path = folder_path.relative_to(project.root.resolve()).as_posix()

            open_fn = opener or self._folder_opener or open_local_folder
            try:
                open_fn(folder_path)
            except WebServiceError:
                raise
            except OSError as exc:
                raise WebServiceError(
                    t("Không thể mở thư mục MP3 trên hệ điều hành: {detail}", detail=exc),
                    status=500,
                    code="open_folder_failed",
                ) from exc

        return {
            "opened": True,
            "project_id": project_id,
            "active_run_number": active_run_number,
            "folder": str(folder_path),
            "relative_path": rel_path,
            "mp3_count": mp3_count,
            "message": t("Đã mở thư mục MP3 cục bộ ({count} tệp MP3).", count=mp3_count),
        }


def parse_optional_media_pins(
    query: Mapping[str, Sequence[str]],
) -> tuple[int | None, str | None]:
    """Parse optional `run` and `rev` media pinning query parameters strictly."""
    expected_run: int | None = None
    raw_runs = query.get("run")
    if raw_runs is not None:
        if len(raw_runs) != 1:
            raise WebServiceError(
                t("Số phiên bản phải là số nguyên dương."),
                status=400,
                code="invalid_expected_run",
            )
        cleaned_run = raw_runs[0].strip()
        if not cleaned_run or not cleaned_run.isascii() or not cleaned_run.isdigit() or int(cleaned_run) <= 0:
            raise WebServiceError(
                t("Số phiên bản phải là số nguyên dương."),
                status=400,
                code="invalid_expected_run",
            )
        expected_run = int(cleaned_run)

    expected_rev: str | None = None
    raw_revs = query.get("rev")
    if raw_revs is not None:
        if len(raw_revs) != 1:
            raise WebServiceError(
                t("Mã phiên bản dữ liệu ({key}) không hợp lệ.", key="rev"),
                status=400,
                code="invalid_revision",
            )
        expected_rev = WebService._validate_optional_audio_revision(raw_revs[0])  # pyright: ignore[reportPrivateUsage]

    return expected_run, expected_rev


def parse_optional_media_language(
    query: Mapping[str, Sequence[str]],
) -> str | None:
    """Parse optional `language` media pinning query parameter strictly; omit for legacy compatibility."""
    raw_langs = query.get("language")
    if raw_langs is None:
        return None
    if len(raw_langs) != 1:
        raise WebServiceError(
            t("Mã ngôn ngữ âm thanh không hợp lệ."),
            status=400,
            code="invalid_language",
        )
    return WebService._validate_optional_media_language(raw_langs[0])  # pyright: ignore[reportPrivateUsage]


@dataclass(frozen=True)
class OpenedAudioStream:
    """Atomically opened and pin-validated audio file handle with stream metadata."""

    path: Path
    download_name: str
    handle: BinaryIO
    file_size: int
    file_mtime_ns: int
    active_run_number: int
    audio_revision: str


def resolve_tts_config_engine(
    machine: MachineSettings,
    installed_tts_fn: Callable[[str], dict[str, str]],
    omni_voice_dir: Path,
) -> tuple[str, dict[str, str], bool]:
    return resolve_web_effective_tts(machine, installed_tts_fn, omni_voice_dir=omni_voice_dir)
