"""Read-only Studio reader, audio timeline/waveform, voice casting, and run selector API."""

from __future__ import annotations

from collections import OrderedDict
from collections.abc import Callable, Generator
from contextlib import closing, contextmanager, nullcontext
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import sqlite3
import stat
import tempfile
import threading
from time import monotonic
from typing import Any, BinaryIO, Literal, TypeGuard
from urllib.parse import quote

from ..json_types import is_dict, is_list
from ..pipeline.script_pipeline import (
    DialogueNarratorSpeakerError,
    resolve_voice_role_readonly,
)
from ..pipeline.voice_policy import save_voice_policy, voice_policy
from ..pipeline.voice_selection import has_uncertain_voice
from ..pipeline.workflow import (
    TARGET,
    chapter_has_complete_translation,
    included_chapters,
    voice_roles,
)
from ..projects import project_library, project_runs
from ..projects import registry as char_registry
from ..projects.editions import primary_language_code, register_audio_edition
from ..projects.store import (
    Chapter,
    Project,
    has_span_pov_manual,
    is_legacy_schema,
    table_columns,
)
from ..speech.audio import decode_waveform_peaks
from ..speech.local_tts import (
    TtsConfig,
    TtsSession,
    Voice,
    discover_config_voices,
    load_cached_voices,
    model_identity,
    save_cached_voices,
)
from .config import TTS_ENGINES
from .omni_upload import (
    effective_omni_supported_languages,
    read_omni_voice_catalog,
    resolve_fast_voice_catalog,
)
from .i18n import (
    language_label,
    localize_known_core_error,
    system_role_label,
    t,
)
from .service import (
    WebService,
    WebServiceError,
    resolve_selected_volume,
)
from .settings import EffectiveProjectSettings, resolve_engine_tts_profile
from .studio_editing import (
    archive_chapter_exports_best_effort,
    chapter_source_language,
    chapter_spans_cover_text,
    clear_single_voice_setting,
    collect_all_book_voice_roles,
    compute_edition_voice_revision,
    compute_sentence_edit_revision,
    is_chapter_original_edition,
    read_chapter_translation_rows,
    read_single_voice_setting,
    resolve_edition_context,
    resolve_edition_tts_config,
    write_single_voice_setting,
)

__all__ = [
    "RunSummary",
    "VOICE_PREVIEW_SAMPLE_TEXT",
    "VoicePreviewStream",
    "WebStudioController",
    "read_project_runs",
]

_CatalogLoader = Callable[[TtsConfig, str], list[Voice]]
_WaveformDecoder = Callable[[Path], tuple[int, int, bytes]]
_FolderOpener = Callable[[Path], None]
_PreviewSynthesizer = Callable[[TtsConfig, str, str, str], tuple[bytes, str]]

_MAX_READER_LIMIT = 100
_DEFAULT_READER_LIMIT = 50
_WAVEFORM_CACHE_MAX = 64

VOICE_PREVIEW_SAMPLE_TEXT = "Xin chào, đây là giọng đọc thử của nhân vật trong truyện."
_VOICE_PREVIEW_MAX_BYTES = 16 * 1024 * 1024
_VOICE_PREVIEW_SYNTH_CACHE_MAX = 16
_VOICE_PREVIEW_SYNTH_CACHE_MAX_BYTES = 16 * 1024 * 1024
_VOICE_PREVIEW_TOKEN_CACHE_MAX = 64
_VOICE_PREVIEW_TOKEN_TTL_SECONDS = 600.0
_VOICE_PREVIEW_TIMEOUT_SECONDS = 60.0
_ALLOWED_ROLE_SYSTEM: frozenset[str] = frozenset({"narrator", "unknown", "crowd", "extra_male", "extra_female"})
_ALLOWED_PREVIEW_EXTS: frozenset[str] = frozenset({".wav", ".mp3", ".ogg", ".flac", ".m4a"})
_REPARSE_POINT_ATTR = int(getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0x400))

# ----------------------------------------------------------------------
# Input & revision helpers
# ----------------------------------------------------------------------


def _is_strict_int(value: object) -> TypeGuard[int]:
    return isinstance(value, int) and not isinstance(value, bool)


def _require_pos_int(value: object, *, field: str, message: str) -> int:
    if not _is_strict_int(value) or value <= 0:
        raise WebServiceError(message, status=400, code=f"invalid_{field}")
    return value


def _base_voices(voices: list[Voice]) -> list[Voice]:
    return [v for v in voices if not v.base_voice_id and not v.emotion]


def _find_omni_voice_in_library(voice_dir: Path | None, voice_id: str) -> Voice | None:
    if voice_dir is None:
        return None
    for candidate in _base_voices(read_omni_voice_catalog(voice_dir, language=None)):
        if candidate.id == voice_id:
            return candidate
    return None


def _resolve_eligible_voice_entry(
    catalog: list[Voice],
    voice_id: str,
    reading_lang: str,
    *,
    tts_cfg: TtsConfig,
    not_found_message: str,
    mismatch_message: str,
    not_found_status: int = 400,
    mismatch_status: int = 400,
) -> Voice:
    voice_entry = next((v for v in _base_voices(catalog) if v.id == voice_id), None)
    if voice_entry is not None:
        if not voice_entry.supports_language(reading_lang):
            raise WebServiceError(
                mismatch_message,
                status=mismatch_status,
                code="voice_language_mismatch",
            )
        return voice_entry
    if tts_cfg.engine == "omnivoice":
        other_omni = _find_omni_voice_in_library(tts_cfg.voice_dir, voice_id)
        if other_omni is not None and not other_omni.supports_language(reading_lang):
            raise WebServiceError(
                mismatch_message,
                status=mismatch_status,
                code="voice_language_mismatch",
            )
    raise WebServiceError(
        not_found_message,
        status=not_found_status,
        code="voice_not_in_catalog",
    )


def _safe_voice_dict(
    voice: Voice,
    *,
    include_supported_languages: bool = False,
) -> dict[str, Any]:
    payload: dict[str, Any] = {
        "id": voice.id,
        "label": voice.label,
        "language": voice.language,
        "description": voice.description,
        "sample_text": voice.sample_text,
    }
    if include_supported_languages:
        payload["supported_languages"] = effective_omni_supported_languages(
            voice.supported_languages,
            fallback_language=voice.language,
        )
    return payload


_PREVIEW_SAMPLE_TEXT_BY_LANG: dict[str, str] = {
    "vi": VOICE_PREVIEW_SAMPLE_TEXT,
    "en": "Hello, this is a sample preview of this reading voice.",
    "zh": "你好，这是朗读声音的试听示例。",
    "ja": "こんにちは、これは朗読音声の試聴サンプルです。",
    "ko": "안녕하세요, 이 낭독 목소리의 미리 듣기 샘플입니다.",
    "fr": "Bonjour, ceci est un extrait d'écoute pour cette voix de lecture.",
    "de": "Hallo, dies ist eine Hörprobe für diese Vorlesestimme.",
    "es": "Hola, esta es una muestra de prueba de esta voz de lectura.",
    "it": "Ciao, questo è un breve esempio di ascolto per questa voce.",
    "pt": "Olá, esta é uma amostra de teste para esta voz de leitura.",
    "ru": "Здравствуйте, это образец звучания данного голоса для чтения.",
    "hi": "नमस्ते, यह इस पढ़ने की आवाज़ का एक नमूना है।",
    "th": "สวัสดี นี่คือตัวอย่างเสียงอ่านสำหรับทดลองฟัง",
    "id": "Halo, ini adalah contoh cuplikan suara bacaan ini.",
}


def _preview_sample_text_for_language(language: str) -> str:
    primary = primary_language_code(language)
    base = primary or language.strip().replace("_", "-").lower().split("-", 1)[0]
    return _PREVIEW_SAMPLE_TEXT_BY_LANG.get(base, _PREVIEW_SAMPLE_TEXT_BY_LANG["en"])


def _resolve_studio_voice_catalog(
    tts_cfg: TtsConfig,
    language: str | None = None,
    *,
    cache_path: Path | None = None,
) -> list[Voice] | None:
    """Resolve fast voice catalog, allowing cached Kokoro custom/runtime voices when static metadata is empty."""
    cached = resolve_fast_voice_catalog(tts_cfg, language, cache_path=cache_path)
    if (
        tts_cfg.engine == "kokoro"
        and cached is not None
        and not _base_voices(cached)
        and cache_path is not None
    ):
        runtime_cached = load_cached_voices(cache_path, tts_cfg, language)
        if runtime_cached:
            return runtime_cached
    return cached


def _default_catalog_loader(
    tts_cfg: TtsConfig,
    language: str,
    *,
    cache_path: Path | None = None,
) -> list[Voice]:
    discovered = discover_config_voices(tts_cfg, language)
    if discovered is not None:
        return discovered
    cached = load_cached_voices(cache_path, tts_cfg, language)
    if cached is not None:
        return cached
    raise ValueError(
        t(
            "Không tìm thấy tệp danh mục giọng cục bộ hợp lệ cho bộ đọc {engine}.",
            engine=tts_cfg.engine,
        )
    )


def _is_valid_role_key(role: str) -> bool:
    if role in _ALLOWED_ROLE_SYSTEM:
        return True
    if role.startswith("character:"):
        suffix = role[10:]
        return suffix.isdigit() and int(suffix) > 0
    return False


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


def _detect_audio_content_type(header: bytes, suffix: str) -> str | None:
    ext = suffix.lower()
    if ext == ".wav":
        if len(header) >= 12 and header[:4] == b"RIFF" and header[8:12] == b"WAVE":
            return "audio/wav"
        return None
    if ext == ".mp3":
        if (len(header) >= 3 and header[:3] == b"ID3") or (
            len(header) >= 2 and header[0] == 0xFF and (header[1] & 0xE0) == 0xE0
        ):
            return "audio/mpeg"
        return None
    if ext == ".ogg":
        return "audio/ogg" if len(header) >= 4 and header[:4] == b"OggS" else None
    if ext == ".flac":
        return "audio/flac" if len(header) >= 4 and header[:4] == b"fLaC" else None
    if ext == ".m4a":
        return "audio/mp4" if len(header) >= 8 and header[4:8] == b"ftyp" else None
    return None


def _trusted_preview_roots(tts_cfg: TtsConfig) -> tuple[Path, ...]:
    if tts_cfg.engine == "omnivoice":
        return (tts_cfg.voice_dir.resolve(),) if tts_cfg.voice_dir is not None else ()
    roots: list[Path] = [tts_cfg.model.resolve()]
    if tts_cfg.hf_cache is not None:
        roots.append(tts_cfg.hf_cache.resolve())
    return tuple(roots)


def _validate_trusted_preview_file(tts_cfg: TtsConfig, preview_path: Path) -> tuple[Path, str]:
    """Ensure a catalog preview file stays inside trusted TTS roots with no symlinks and valid audio header."""
    return _validate_trusted_preview_file_for_roots(_trusted_preview_roots(tts_cfg), preview_path)


def _validate_trusted_preview_file_for_roots(
    roots: tuple[Path, ...],
    preview_path: Path,
) -> tuple[Path, str]:
    """Ensure a catalog preview file stays inside trusted roots with no symlinks/reparse points and valid audio header."""
    if not preview_path.is_absolute():
        raise WebServiceError(
            t("Đường dẫn mẫu giọng đọc không hợp lệ."),
            status=403,
            code="forbidden_preview_path",
        )
    if not roots:
        raise WebServiceError(
            t("Không xác định được thư mục mẫu giọng tin cậy cho bộ đọc hiện tại."),
            status=403,
            code="forbidden_preview_path",
        )
    if preview_path.suffix.lower() not in _ALLOWED_PREVIEW_EXTS:
        raise WebServiceError(
            t("Định dạng tệp mẫu giọng đọc không được hỗ trợ."),
            status=403,
            code="forbidden_preview_path",
        )

    abs_candidate = Path(os.path.abspath(str(preview_path)))
    cand_norm = os.path.normcase(str(abs_candidate))
    matched_root: Path | None = None
    for root in roots:
        root_norm = os.path.normcase(str(root))
        root_prefix = root_norm.rstrip(os.sep) + os.sep
        if not cand_norm.startswith(root_prefix):
            continue
        cur = abs_candidate
        reached_root = False
        while True:
            if _is_reparse_or_symlink(cur):
                raise WebServiceError(
                    t("Từ chối đọc mẫu giọng qua liên kết hoặc đường dẫn không tin cậy."),
                    status=403,
                    code="forbidden_preview_path",
                )
            if os.path.normcase(str(cur)) == root_norm:
                reached_root = True
                break
            parent = cur.parent
            if parent == cur:
                break
            cur = parent
        if reached_root:
            matched_root = root
            break

    if matched_root is None:
        raise WebServiceError(
            t("Tệp mẫu giọng đọc nằm ngoài thư mục bộ đọc cục bộ được phép."),
            status=403,
            code="forbidden_preview_path",
        )

    if not abs_candidate.exists():
        raise WebServiceError(
            t("Tệp mẫu giọng đọc không còn tồn tại trên đĩa. Hãy nạp lại danh mục giọng và thử lại."),
            status=404,
            code="preview_not_found",
        )

    try:
        resolved = abs_candidate.resolve(strict=True)
    except OSError as exc:
        raise WebServiceError(
            t("Không thể mở tệp mẫu giọng đọc cục bộ."),
            status=404,
            code="preview_not_found",
        ) from exc

    if not resolved.is_relative_to(matched_root) or _is_reparse_or_symlink(resolved) or not resolved.is_file():
        raise WebServiceError(
            t("Tệp mẫu giọng đọc không hợp lệ hoặc nằm ngoài phạm vi tin cậy."),
            status=403,
            code="forbidden_preview_path",
        )

    try:
        with resolved.open("rb") as fh:
            size = os.fstat(fh.fileno()).st_size
            head = fh.read(16)
    except OSError as exc:
        raise WebServiceError(
            t("Không thể đọc tệp mẫu giọng đọc cục bộ."),
            status=404,
            code="preview_not_found",
        ) from exc

    if size <= 0 or size > _VOICE_PREVIEW_MAX_BYTES:
        raise WebServiceError(
            t("Tệp mẫu giọng đọc rỗng hoặc vượt quá giới hạn dung lượng cho phép."),
            status=403,
            code="forbidden_preview_path",
        )

    content_type = _detect_audio_content_type(head, resolved.suffix)
    if content_type is None:
        raise WebServiceError(
            t("Nội dung tệp mẫu giọng đọc không phải tệp âm thanh hợp lệ."),
            status=403,
            code="forbidden_preview_path",
        )
    return resolved, content_type


def _default_synthesize_preview(
    tts_cfg: TtsConfig,
    voice_id: str,
    language: str,
    sample_text: str,
    *,
    allow_variants: bool = False,
) -> tuple[bytes, str]:
    with tempfile.TemporaryDirectory(prefix="story-voice-preview-") as tmp_dir:
        out_wav = Path(tmp_dir) / "preview.wav"
        with TtsSession(tts_cfg, timeout=_VOICE_PREVIEW_TIMEOUT_SECONDS) as session:
            catalog_for_lang = session.voices(language)
            valid = (
                {v.id for v in catalog_for_lang}
                if allow_variants
                else {v.id for v in _base_voices(catalog_for_lang)}
            )
            if voice_id not in valid:
                raise LookupError(
                    t("Giọng '{voice_id}' không có trong danh mục của mô hình hiện hành.", voice_id=voice_id)
                )
            session.synthesize(sample_text, voice_id, language, out_wav)
        data = out_wav.read_bytes()
    if not data or len(data) > _VOICE_PREVIEW_MAX_BYTES:
        raise RuntimeError(t("Bộ đọc cục bộ không tạo được tệp âm thanh mẫu hợp lệ."))
    content_type = _detect_audio_content_type(data[:16], ".wav")
    if content_type is None:
        raise RuntimeError(t("Dữ liệu âm thanh mẫu tạo ra không phải định dạng WAV hợp lệ."))
    return data, content_type


@dataclass(frozen=True)
class VoicePreviewStream:
    """Validated preview audio source ready for HTTP Range streaming."""

    content_type: str
    data: bytes | None = None
    file_path: Path | None = None


@dataclass(frozen=True)
class _VoicePreviewTokenEntry:
    scope: Literal["project", "global"]
    project_id: str | None
    content_type: str
    expires_at: float
    data: bytes | None = None
    file_path: Path | None = None
    trusted_roots: tuple[Path, ...] = ()
    engine: str = ""
    voice_id: str = ""
    base_voice_id: str = ""


def _select_volume(
    project: Project,
    volume_id: int | None,
    *,
    use_saved_volume: bool,
) -> int | None:
    return resolve_selected_volume(project, volume_id, use_saved_volume=use_saved_volume)


def _read_character_rows(project: Project) -> list[tuple[int, str, str, str, str]]:
    if is_legacy_schema(project.db, 9) and "public_id" not in table_columns(project.db, "characters"):
        return [
            (int(cid), "", str(name), "unknown", "")
            for cid, name in project.db.execute("SELECT id, name FROM characters ORDER BY id").fetchall()
        ]
    return [
        (int(cid), str(pub or ""), str(name), str(gender or "unknown"), str(traits or ""))
        for cid, pub, name, gender, traits in project.db.execute(
            "SELECT id, public_id, name, gender, traits FROM characters ORDER BY id"
        ).fetchall()
    ]


# ----------------------------------------------------------------------
# Read-only run catalog inspection
# ----------------------------------------------------------------------


@dataclass(frozen=True)
class RunSummary:
    number: int
    created: str
    active: bool
    main: bool

    def to_dict(self) -> dict[str, Any]:
        return {
            "number": self.number,
            "created": self.created,
            "active": self.active,
            "main": self.main,
        }


def read_project_runs(root: Path) -> tuple[int, list[RunSummary]]:
    """Read project runs catalog without acquiring .project.lock or modifying files."""
    resolved_root = root.resolve()
    catalog = project_runs.safe_database_path(
        resolved_root,
        resolved_root / ".project-runs" / "catalog.sqlite3",
    )
    if not catalog.is_file():
        return 1, [RunSummary(number=1, created="", active=True, main=True)]
    with closing(sqlite3.connect(catalog.as_uri() + "?mode=ro", uri=True, timeout=0.2)) as db:
        rows = db.execute("SELECT number, created, active, main FROM runs ORDER BY number").fetchall()
    if not rows:
        raise WebServiceError(
            t("Danh mục phiên bản dự án bị rỗng hoặc hỏng."),
            status=400,
            code="invalid_run_catalog",
        )
    runs = [
        RunSummary(number=int(n), created=str(created or ""), active=bool(active), main=bool(main))
        for n, created, active, main in rows
    ]
    active_run = next((item.number for item in runs if item.active), None)
    if active_run is None:
        raise WebServiceError(
            t("Chưa có phiên bản đang dùng trong dự án."),
            status=400,
            code="invalid_run_catalog",
        )
    return active_run, runs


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
                "Hãy tải lại trang để đồng bộ trước khi lưu thay đổi.",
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


def _assert_active_chapter(project: Project, chapter_id: int) -> Chapter:
    chapter = next((c for c in project.chapters() if c.id == chapter_id), None)
    if chapter is None:
        raise WebServiceError(
            t("Chương không còn tồn tại trong phiên bản hiện hành."),
            status=404,
            code="chapter_not_found",
        )
    return chapter


def _compute_reader_revision(
    project: Project,
    active_run_number: int,
    chapter: Chapter,
    target_lang: str,
) -> str:
    if is_legacy_schema(project.db, 9):
        cols = table_columns(project.db, "spans")
        spk_expr = "s.speaker_id" if "speaker_id" in cols else "''"
        seg_expr = "s.segment_type" if "segment_type" in cols else "''"
        pov_type_expr = "s.pov_type" if "pov_type" in cols else "'third_person'"
        pov_char_expr = "s.pov_character_id" if "pov_character_id" in cols else "NULL"
        pov_manual_expr = "s.pov_manual" if "pov_manual" in cols else "0"
    else:
        spk_expr = "s.speaker_id"
        seg_expr = "s.segment_type"
        pov_type_expr = "s.pov_type"
        pov_char_expr = "s.pov_character_id"
        pov_manual_expr = "s.pov_manual" if has_span_pov_manual(project.db) else "0"
    if is_chapter_original_edition(project, chapter, target_lang):
        span_rows = project.db.execute(
            f"""SELECT s.id, s.start, s.end, s.role, s.character, {spk_expr},
                       {seg_expr}, {pov_type_expr}, {pov_char_expr}, {pov_manual_expr}
                FROM spans s
                WHERE s.chapter = ?
                ORDER BY s.start, s.end, s.id""",
            (chapter.id,),
        ).fetchall()
    else:
        span_rows = project.db.execute(
            f"""SELECT s.id, s.start, s.end, s.role, s.character, {spk_expr},
                       {seg_expr}, {pov_type_expr}, {pov_char_expr}, {pov_manual_expr},
                       t.generated, t.edited, t.stale
                FROM spans s
                LEFT JOIN translations t ON t.span = s.id AND t.language = ?
                WHERE s.chapter = ?
                ORDER BY s.start, s.end, s.id""",
            (target_lang, chapter.id),
        ).fetchall()
    canonical = json.dumps(
        {
            "run": active_run_number,
            "chapter": chapter.id,
            "lang": target_lang,
            "spans": [list(row) for row in span_rows],
        },
        ensure_ascii=False,
        separators=(",", ":"),
    )
    return hashlib.sha256(canonical.encode("utf-8")).hexdigest()[:24]


_RAW_SEGMENT_MAX_CHARS = 1200
_BLANK_LINE_SPLIT_RE = re.compile(r"\r?\n[ \t]*\r?\n+")
_SINGLE_LINE_SPLIT_RE = re.compile(r"\r?\n")


def _format_compare_language_label(code: str, *, default_code: str = "") -> str:
    return language_label(code, default_if_empty=default_code or None)


def _compute_compare_revision(
    project: Project,
    active_run_number: int,
    chapter: Chapter,
    target_lang: str,
) -> str:
    base_rev = _compute_reader_revision(project, active_run_number, chapter, target_lang)
    text_digest = hashlib.sha256(chapter.text.encode("utf-8")).hexdigest()[:16]
    payload = f"{base_rev}:{int(chapter.included)}:{text_digest}".encode("utf-8")
    return hashlib.sha256(payload).hexdigest()[:24]


def _trim_slice(text: str, start: int, end: int) -> tuple[int, int, str] | None:
    lo = start
    hi = end
    while lo < hi and text[lo].isspace():
        lo += 1
    while hi > lo and text[hi - 1].isspace():
        hi -= 1
    if lo >= hi:
        return None
    return lo, hi, text[lo:hi]


def _subsplit_long_segment(
    text: str,
    start: int,
    end: int,
    *,
    max_chars: int = _RAW_SEGMENT_MAX_CHARS,
) -> list[tuple[int, int, str]]:
    trimmed = _trim_slice(text, start, end)
    if trimmed is None:
        return []
    lo, hi, chunk = trimmed
    if hi - lo <= max_chars:
        return [(lo, hi, chunk)]

    # First try splitting on single newlines if any exist inside this oversized paragraph.
    line_parts: list[tuple[int, int]] = []
    pos = lo
    for match in _SINGLE_LINE_SPLIT_RE.finditer(text, lo, hi):
        line_parts.append((pos, match.start()))
        pos = match.end()
    line_parts.append((pos, hi))
    if len(line_parts) > 1:
        out: list[tuple[int, int, str]] = []
        for p_start, p_end in line_parts:
            out.extend(_subsplit_long_segment(text, p_start, p_end, max_chars=max_chars))
        return out

    # Otherwise split greedily on sentence/whitespace boundaries within max_chars.
    out_chunks: list[tuple[int, int, str]] = []
    cursor = lo
    while cursor < hi:
        while cursor < hi and text[cursor].isspace():
            cursor += 1
        if cursor >= hi:
            break
        limit_end = min(hi, cursor + max_chars)
        if limit_end >= hi:
            seg = _trim_slice(text, cursor, hi)
            if seg is not None:
                out_chunks.append(seg)
            break
        min_cut = cursor + max(1, max_chars // 2)
        cut = -1
        for idx in range(limit_end - 1, min_cut - 1, -1):
            if text[idx] in ".!?…。！？":
                cut = idx + 1
                break
        if cut < 0:
            for idx in range(limit_end - 1, min_cut - 1, -1):
                if text[idx].isspace():
                    cut = idx
                    break
        if cut <= cursor:
            cut = limit_end
        seg = _trim_slice(text, cursor, cut)
        if seg is not None:
            out_chunks.append(seg)
        cursor = cut
    return out_chunks


def _split_raw_chapter_segments(
    text: str,
    *,
    max_chars: int = _RAW_SEGMENT_MAX_CHARS,
) -> list[tuple[int, int, str]]:
    """Split canonical pre-analysis chapter text into bounded, ordered non-empty source segments."""
    if not text or not text.strip():
        return []
    blocks: list[tuple[int, int]] = []
    pos = 0
    for match in _BLANK_LINE_SPLIT_RE.finditer(text):
        blocks.append((pos, match.start()))
        pos = match.end()
    blocks.append((pos, len(text)))

    non_empty_blocks = [
        (lo, hi)
        for lo, hi in blocks
        if _trim_slice(text, lo, hi) is not None
    ]
    if len(non_empty_blocks) == 1:
        b_lo, b_hi = non_empty_blocks[0]
        if "\n" in text[b_lo:b_hi]:
            line_blocks: list[tuple[int, int]] = []
            lpos = b_lo
            for match in _SINGLE_LINE_SPLIT_RE.finditer(text, b_lo, b_hi):
                line_blocks.append((lpos, match.start()))
                lpos = match.end()
            line_blocks.append((lpos, b_hi))
            non_empty_blocks = [
                (lo, hi)
                for lo, hi in line_blocks
                if _trim_slice(text, lo, hi) is not None
            ]

    segments: list[tuple[int, int, str]] = []
    for lo, hi in non_empty_blocks:
        segments.extend(_subsplit_long_segment(text, lo, hi, max_chars=max_chars))
    return segments


def _compute_voice_revision(
    project: Project,
    active_run_number: int,
    target_lang: str,
    engine: str,
    *,
    reading_language: str | None = None,
) -> str:
    eff_reading = reading_language or (
        project.setting("source_language", "en") if target_lang == "original" else target_lang
    )
    return compute_edition_voice_revision(
        project,
        active_run_number,
        target_lang,
        engine,
        reading_language=eff_reading or TARGET,
    )


# ----------------------------------------------------------------------
# Service bridge
# ----------------------------------------------------------------------


class _ServiceBridge:
    def __init__(self, svc: WebService) -> None:
        self._svc = svc

    @property
    def lock(self) -> threading.RLock:
        return self._svc._lock  # pyright: ignore[reportPrivateUsage]

    @property
    def jobs(self) -> dict[str, Any]:
        return self._svc._jobs  # pyright: ignore[reportPrivateUsage]

    @property
    def installed_tts_fn(self) -> Callable[[str], dict[str, str]]:
        return self._svc._installed_tts_fn  # pyright: ignore[reportPrivateUsage]

    @property
    def which_fn(self) -> Callable[[str], str | None]:
        return self._svc._which_fn  # pyright: ignore[reportPrivateUsage]

    def resolve_project_root(self, project_id: str) -> Path:
        return self._svc._resolve_project_root(project_id)  # pyright: ignore[reportPrivateUsage]

    @contextmanager
    def project_read_lease(self, root: Path) -> Generator[None, None, None]:
        with self._svc._project_read_lease(root):  # pyright: ignore[reportPrivateUsage]
            yield

    @contextmanager
    def readonly_project(self, project_id: str, root: Path) -> Generator[Project, None, None]:
        with self._svc._readonly_project(project_id, root) as project:  # pyright: ignore[reportPrivateUsage]
            yield project

    @contextmanager
    def exclusive_write(self, project_id: str) -> Generator[None, None, None]:
        with self._svc._exclusive_write(project_id):  # pyright: ignore[reportPrivateUsage]
            yield

    @contextmanager
    def omni_voices_guard(self) -> Generator[None, None, None]:
        with self._svc.omni_voices_guard():
            yield

    def open_writable_project(self, root: Path) -> Project:
        return self._svc._open_writable_project(root)  # pyright: ignore[reportPrivateUsage]

    def effective_project_settings(self, project: Project) -> EffectiveProjectSettings:
        return self._svc._effective_project_settings(project)  # pyright: ignore[reportPrivateUsage]

    def resolve_current_merged_audio(
        self,
        project: Project,
        chapters: list[Chapter],
        volume_id: int | None,
        target_lang: str,
    ) -> Path | None:
        return self._svc._resolve_current_merged_audio(  # pyright: ignore[reportPrivateUsage]
            project, chapters, volume_id, target_lang
        )

    def validate_media_pins(
        self,
        expected_run_number: int | None,
        expected_audio_revision: object,
    ) -> tuple[int | None, str | None]:
        return self._svc._validate_media_pins(expected_run_number, expected_audio_revision)  # pyright: ignore[reportPrivateUsage]

    def validate_optional_media_language(self, language: object) -> str | None:
        return self._svc._validate_optional_media_language(language)  # pyright: ignore[reportPrivateUsage]

    def assert_media_active_run(
        self,
        root: Path,
        *,
        expected_run_number: int | None,
        resource: str,
        extra_details: dict[str, Any] | None = None,
    ) -> int:
        return self._svc._assert_media_active_run(  # pyright: ignore[reportPrivateUsage]
            root,
            expected_run_number=expected_run_number,
            resource=resource,
            extra_details=extra_details,
        )

    def assert_project_bound_run(
        self,
        root: Path,
        project: Project,
        *,
        active_run_number: int,
        expected_run_number: int | None,
        resource: str,
        extra_details: dict[str, Any] | None = None,
    ) -> int:
        return self._svc._assert_project_bound_run(  # pyright: ignore[reportPrivateUsage]
            root,
            project,
            active_run_number=active_run_number,
            expected_run_number=expected_run_number,
            resource=resource,
            extra_details=extra_details,
        )

    def ensure_media_path_within(self, project: Project, candidate: Path) -> Path:
        return self._svc._ensure_media_path_within(project, candidate)  # pyright: ignore[reportPrivateUsage]

    def merged_scope_for_path(self, path: Path, volume_id: int | None) -> str:
        return self._svc._merged_scope_for_path(path, volume_id)  # pyright: ignore[reportPrivateUsage]

    def audio_identity_fingerprint(self, base_fingerprint: str, content_digest: str) -> str:
        return self._svc._audio_identity_fingerprint(base_fingerprint, content_digest)  # pyright: ignore[reportPrivateUsage]

    def open_verified_audio_handle(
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
        return self._svc._open_verified_audio_handle(  # pyright: ignore[reportPrivateUsage]
            root=root,
            safe_path=safe_path,
            project_run_number=project_run_number,
            fingerprint=fingerprint,
            expected_run_number=expected_run_number,
            expected_audio_revision=expected_audio_revision,
            resource=resource,
            extra_details=extra_details,
            expected_sha256=expected_sha256,
        )

    def open_verified_previous_audio_handle(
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
        return self._svc._open_verified_previous_audio_handle(  # pyright: ignore[reportPrivateUsage]
            root=root,
            safe_path=safe_path,
            project_run_number=project_run_number,
            language=language,
            scope=scope,
            logical_filename=logical_filename,
            expected_file_size=expected_file_size,
            expected_file_mtime_ns=expected_file_mtime_ns,
            expected_sha256=expected_sha256,
            expected_run_number=expected_run_number,
            expected_audio_revision=expected_audio_revision,
            resource=resource,
            extra_details=extra_details,
        )

    def verify_opened_audio_unchanged(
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
        self._svc._verify_opened_audio_unchanged(  # pyright: ignore[reportPrivateUsage]
            root=root,
            safe_path=safe_path,
            f_stat=f_stat,
            project_run_number=project_run_number,
            fingerprint=fingerprint,
            audio_revision=audio_revision,
            expected_run_number=expected_run_number,
            expected_audio_revision=expected_audio_revision,
            resource=resource,
            extra_details=extra_details,
            handle=handle,
            expected_sha256=expected_sha256,
        )


# ----------------------------------------------------------------------
# Main Studio Controller
# ----------------------------------------------------------------------


class WebStudioController:
    """Read-only Studio reader, waveform/timeline, active voices, and run switching."""

    def __init__(
        self,
        service: WebService,
        *,
        load_catalog_fn: _CatalogLoader | None = None,
        decode_waveform_fn: _WaveformDecoder | None = None,
        open_folder_fn: _FolderOpener | None = None,
        synthesize_preview_fn: _PreviewSynthesizer | None = None,
    ) -> None:
        self.service = service
        self._bridge = _ServiceBridge(service)
        self._load_catalog_fn: _CatalogLoader = (
            load_catalog_fn if load_catalog_fn is not None else _default_catalog_loader
        )
        self._decode_waveform_fn: _WaveformDecoder = (
            decode_waveform_fn
            if decode_waveform_fn is not None
            else (lambda path: decode_waveform_peaks(path))
        )
        self._open_folder_fn: _FolderOpener | None = open_folder_fn
        self._synthesize_preview_fn: _PreviewSynthesizer = (
            synthesize_preview_fn
            if synthesize_preview_fn is not None
            else _default_synthesize_preview
        )
        self._waveform_lock = threading.Lock()
        self._waveform_cache: OrderedDict[tuple[str, int, int, str], tuple[int, list[int], str]] = OrderedDict()
        self._preview_lock = threading.Lock()
        self._preview_synth_sem = threading.Semaphore(1)
        self._preview_synth_cache: OrderedDict[tuple[str, str, str, str, str, str], tuple[bytes, str]] = OrderedDict()
        self._preview_synth_cache_bytes = 0
        self._preview_tokens: OrderedDict[str, _VoicePreviewTokenEntry] = OrderedDict()
        self.service.register_omni_voice_change_listener(self.invalidate_omni_voice_previews)

    def _lazy_decode_peaks(
        self,
        path: Path,
        file_size: int,
        file_mtime_ns: int,
        *,
        identity: str = "",
    ) -> tuple[int, list[int], str]:
        cache_key = (os.path.normcase(str(path.resolve())), file_size, file_mtime_ns, identity)
        with self._waveform_lock:
            cached = self._waveform_cache.get(cache_key)
            if cached is not None:
                self._waveform_cache.move_to_end(cache_key)
                return cached[0], list(cached[1]), cached[2]
        decode_error = ""
        cache_result = True
        try:
            sample_rate, frame_count, raw_peaks = self._decode_waveform_fn(path)
            duration_ms = int(round(frame_count * 1000 / sample_rate)) if sample_rate > 0 else 0
            peaks = list(raw_peaks)
        except FileNotFoundError as exc:
            duration_ms, peaks, decode_error = 0, [], str(exc)
            cache_result = False
        except (OSError, RuntimeError, TimeoutError, ValueError) as exc:
            duration_ms, peaks, decode_error = 0, [], str(exc)
        if cache_result:
            with self._waveform_lock:
                self._waveform_cache[cache_key] = (duration_ms, peaks, decode_error)
                self._waveform_cache.move_to_end(cache_key)
                while len(self._waveform_cache) > _WAVEFORM_CACHE_MAX:
                    self._waveform_cache.popitem(last=False)
        return duration_ms, list(peaks), decode_error

    # ------------------------------------------------------------------
    # Runs / Versions
    # ------------------------------------------------------------------

    def list_project_runs(self, project_id: str) -> dict[str, Any]:
        root = self._bridge.resolve_project_root(project_id)
        try:
            with self._bridge.project_read_lease(root):
                active_number, runs = read_project_runs(root)
        except WebServiceError:
            raise
        except (OSError, sqlite3.Error, ValueError) as exc:
            raise WebServiceError(
                t("Không đọc được danh sách phiên bản: {detail}", detail=localize_known_core_error(str(exc))),
                status=400,
                code="run_catalog_error",
            ) from exc
        return {
            "project_id": project_id,
            "active_run_number": active_number,
            "runs": [item.to_dict() for item in runs],
        }

    def select_project_run(
        self,
        project_id: str,
        run_number: int,
        *,
        volume_id: int | None = None,
        use_saved_volume: bool = True,
    ) -> dict[str, Any]:
        validated_run = _require_pos_int(
            run_number,
            field="run_number",
            message=t("Số phiên bản phải là số nguyên dương."),
        )
        root = self._bridge.resolve_project_root(project_id)
        with self._bridge.exclusive_write(project_id):
            project = self._bridge.open_writable_project(root)
            try:
                try:
                    project_runs.select_run(project, validated_run)
                except ValueError as exc:
                    raise WebServiceError(
                        localize_known_core_error(str(exc)),
                        status=400,
                        code="invalid_run",
                    ) from exc
                except (OSError, sqlite3.Error) as exc:
                    raise WebServiceError(
                        t("Không thể chuyển phiên bản dự án: {detail}", detail=exc),
                        status=500,
                        code="run_switch_failed",
                    ) from exc
            finally:
                project.close()
            with self._bridge.lock:
                old_job = self._bridge.jobs.get(project_id)
                if old_job is not None and not old_job.active:
                    self._bridge.jobs.pop(project_id, None)

        detail_vol = volume_id
        detail_use_saved = use_saved_volume
        if detail_vol is not None:
            with self._bridge.readonly_project(project_id, root) as ro:
                if detail_vol not in {v.id for v in ro.volumes()}:
                    detail_vol = None
                    detail_use_saved = True

        detail = self.service.get_project_detail(
            project_id,
            volume_id=detail_vol,
            use_saved_volume=detail_use_saved,
        )
        runs_payload = self.list_project_runs(project_id)
        return {
            "active_run_number": runs_payload["active_run_number"],
            "runs": runs_payload["runs"],
            "detail": detail,
        }

    # ------------------------------------------------------------------
    # Read-only paginated translated script reader
    # ------------------------------------------------------------------

    def get_chapter_reader(
        self,
        project_id: str,
        chapter_id: int,
        *,
        offset: int = 0,
        limit: int = _DEFAULT_READER_LIMIT,
        expected_reader_revision: str | None = None,
        language: str | None = None,
    ) -> dict[str, Any]:
        validated_chapter = _require_pos_int(
            chapter_id, field="chapter_id", message=t("Mã chương không hợp lệ.")
        )
        if offset < 0:
            raise WebServiceError(
                t("Tham số offset phải là số nguyên không âm."), status=400, code="invalid_offset"
            )
        capped_limit = max(1, min(_MAX_READER_LIMIT, limit))

        root = self._bridge.resolve_project_root(project_id)
        try:
            with self._bridge.project_read_lease(root):
                active_run_number, _ = read_project_runs(root)
                with self._bridge.readonly_project(project_id, root) as project:
                    chapter = _assert_active_chapter(project, validated_chapter)
                    ctx = resolve_edition_context(
                        project,
                        language,
                        require_existing=False,
                        allow_original=True,
                        chapter=chapter,
                    )
                    target_lang = ctx.version
                    source_lang = chapter_source_language(project, chapter)
                    reader_revision = _compute_reader_revision(project, active_run_number, chapter, target_lang)

                    if offset > 0 and expected_reader_revision and expected_reader_revision != reader_revision:
                        raise WebServiceError(
                            t("Nội dung chương đã thay đổi so với trang trước. Hãy tải lại chương từ đầu."),
                            status=409,
                            code="stale_revision",
                            details={
                                "resource": "reader",
                                "chapter_id": chapter.id,
                                "language": target_lang,
                                "current_revision": reader_revision,
                                "expected_revision": expected_reader_revision,
                            },
                        )

                    spans = project.spans(chapter.id, "" if ctx.is_original else target_lang)
                    translatable = [s for s in spans if s.text.strip()]
                    total_count = len(translatable)
                    translations_map = (
                        {}
                        if ctx.is_original
                        else read_chapter_translation_rows(project, chapter.id, target_lang)
                    )

                    edited_count = 0
                    stale_count = 0
                    stale_edited_count = 0
                    if ctx.is_original:
                        complete = chapter_spans_cover_text(chapter, spans)
                        translated_count = total_count if complete else 0
                        translation_state = "complete" if complete else "none"
                    else:
                        for s in translatable:
                            _gen_r, ed_r, st_r = translations_map.get(s.id, (None, None, False))
                            if ed_r is not None:
                                edited_count += 1
                            if st_r:
                                stale_count += 1
                                if ed_r is not None:
                                    stale_edited_count += 1
                        translated_count = sum(
                            1
                            for s in translatable
                            if isinstance(s.translation, str) and bool(s.translation.strip()) and not s.stale
                        )
                        if chapter_has_complete_translation(project, chapter, target_lang):
                            translation_state = "complete"
                        elif translated_count > 0 or stale_edited_count > 0:
                            translation_state = "partial"
                        else:
                            translation_state = "none"

                    audio_version = ctx.reading_language if target_lang == "original" else target_lang
                    audio_current = project.audio_current_path(chapter.id, audio_version, allow_export=False)
                    own_audio = project.audio_path(chapter.id, audio_version)
                    audio_stale = (
                        audio_current is None
                        and own_audio.is_file()
                        and own_audio.stat().st_size > 0
                    )

                    # Keep reader hidden when incomplete unless stale manually edited lines must be resolved.
                    if translation_state != "complete" and stale_edited_count == 0:
                        return {
                            "project_id": project_id,
                            "active_run_number": active_run_number,
                            "chapter_id": chapter.id,
                            "chapter_title": chapter.title,
                            "volume_id": chapter.volume_id,
                            "source_language": source_lang,
                            "language": target_lang,
                            "target_language": target_lang,
                            "reading_language": ctx.reading_language,
                            "mode": "original" if ctx.is_original else "translation",
                            "is_original": ctx.is_original,
                            "editable": not ctx.is_original,
                            "reader_revision": reader_revision,
                            "translation_state": translation_state,
                            "translated_count": translated_count,
                            "edited_count": edited_count,
                            "stale_count": stale_count,
                            "stale_edited_count": stale_edited_count,
                            "total_count": total_count,
                            "audio_stale": audio_stale,
                            "offset": offset,
                            "limit": capped_limit,
                            "has_more": False,
                            "cards": [],
                        }

                    char_rows = _read_character_rows(project)
                    char_by_id: dict[int, tuple[str, str, str, str]] = {}
                    char_by_public: dict[str, tuple[int, str, str, str]] = {}
                    for cid, pub, name, gender, traits in char_rows:
                        char_by_id[cid] = (pub, name, gender, traits)
                        if pub:
                            char_by_public[pub] = (cid, name, gender, traits)

                    system_labels = {
                        role: char_registry.SYSTEM_ROLES[sid]
                        for sid, role in char_registry.SYSTEM_TO_ROLE.items()
                    }

                    page = translatable[offset : offset + capped_limit]
                    cards: list[dict[str, Any]] = []
                    for rel_idx, span in enumerate(page):
                        ordinal = offset + rel_idx
                        seg_type = span.segment_type or ("narration" if span.role == "narrator" else "dialogue")
                        try:
                            eff_role = resolve_voice_role_readonly(project, span)
                        except DialogueNarratorSpeakerError:
                            eff_role = "review"
                        is_narrator = seg_type == "narration" or eff_role == "narrator"

                        speaker_id = span.speaker_id or ""
                        speaker_label = ""
                        speaker_gender = "unknown"
                        voice_trait = ""
                        if eff_role.startswith("character:") and eff_role[10:].isdigit():
                            cid = int(eff_role[10:])
                            info = char_by_id.get(cid)
                            if info is not None:
                                speaker_id = speaker_id or info[0]
                                speaker_label = info[1]
                                speaker_gender = info[2] or "unknown"
                                voice_trait = info[3]
                        elif speaker_id and speaker_id in char_by_public:
                            _, speaker_label, speaker_gender, voice_trait = char_by_public[speaker_id]
                        elif eff_role in system_labels:
                            speaker_label = system_role_label(eff_role)
                            if eff_role == "extra_male":
                                speaker_gender = "male"
                            elif eff_role == "extra_female":
                                speaker_gender = "female"
                            if not speaker_id:
                                speaker_id = next(
                                    (sid for sid, role in char_registry.SYSTEM_TO_ROLE.items() if role == eff_role),
                                    "SYS_NARRATOR" if is_narrator else "SYS_EXTRA_MALE",
                                )
                        else:
                            speaker_label = (
                                system_role_label("narrator")
                                if is_narrator
                                else (speaker_id or t("Chưa rõ"))
                            )

                        if not voice_trait and not is_narrator and seg_type == "inner_thought":
                            voice_trait = t("Độc thoại nội tâm")

                        if ctx.is_original:
                            gen_raw: str | None = None
                            ed_raw: str | None = None
                            row_stale = False
                            is_edited = False
                            gen_text: str | None = None
                            card_text = span.text.strip()
                        else:
                            gen_raw, ed_raw, row_stale = translations_map.get(span.id, (None, None, False))
                            is_edited = ed_raw is not None
                            gen_text = (
                                gen_raw.strip()
                                if isinstance(gen_raw, str) and gen_raw.strip()
                                else None
                            )
                            ed_text = (
                                ed_raw.strip()
                                if isinstance(ed_raw, str) and ed_raw.strip()
                                else None
                            )
                            if row_stale and is_edited:
                                card_text = ed_text or ""
                            elif not row_stale:
                                card_text = (ed_text if is_edited else gen_text) or ""
                            else:
                                card_text = ""

                        edit_rev = compute_sentence_edit_revision(
                            active_run_number,
                            chapter.id,
                            span,
                            target_lang,
                            generated=gen_raw,
                            edited=ed_raw,
                            stale=row_stale,
                        )
                        cards.append(
                            {
                                "ordinal": ordinal,
                                "span_id": span.id,
                                "speaker_id": speaker_id,
                                "speaker_label": speaker_label,
                                "gender": "narrator" if is_narrator else speaker_gender,
                                "voice_trait": voice_trait,
                                "role": eff_role,
                                "segment_type": seg_type,
                                "is_narrator": is_narrator,
                                "text": card_text,
                                "edit_revision": edit_rev,
                                "edited": is_edited,
                                "stale": bool(row_stale),
                                "needs_review": bool(row_stale and is_edited),
                                "generated_text": gen_text,
                                "editable": not ctx.is_original,
                            }
                        )

                    return {
                        "project_id": project_id,
                        "active_run_number": active_run_number,
                        "chapter_id": chapter.id,
                        "chapter_title": chapter.title,
                        "volume_id": chapter.volume_id,
                        "source_language": source_lang,
                        "language": target_lang,
                        "target_language": target_lang,
                        "reading_language": ctx.reading_language,
                        "mode": "original" if ctx.is_original else "translation",
                        "is_original": ctx.is_original,
                        "editable": not ctx.is_original,
                        "reader_revision": reader_revision,
                        "translation_state": translation_state,
                        "translated_count": translated_count,
                        "edited_count": edited_count,
                        "stale_count": stale_count,
                        "stale_edited_count": stale_edited_count,
                        "total_count": total_count,
                        "audio_stale": audio_stale,
                        "offset": offset,
                        "limit": capped_limit,
                        "has_more": offset + len(cards) < total_count,
                        "cards": cards,
                    }
        except WebServiceError:
            raise
        except (OSError, sqlite3.Error, ValueError) as exc:
            raise WebServiceError(
                t("Không đọc được kịch bản chương: {detail}", detail=exc),
                status=400,
                code="reader_error",
            ) from exc

    # ------------------------------------------------------------------
    # Read-only paginated bilingual comparison (Phase 2: Bản gốc vs Bản dịch)
    # ------------------------------------------------------------------

    def get_chapter_translation_compare(
        self,
        project_id: str,
        chapter_id: int,
        *,
        offset: int = 0,
        limit: int = _DEFAULT_READER_LIMIT,
        expected_reader_revision: str | None = None,
        expected_run_number: int | None = None,
        volume_id: int | None = None,
        language: str | None = None,
    ) -> dict[str, Any]:
        validated_chapter = _require_pos_int(
            chapter_id, field="chapter_id", message=t("Mã chương không hợp lệ.")
        )
        if offset < 0:
            raise WebServiceError(
                t("Tham số offset phải là số nguyên không âm."), status=400, code="invalid_offset"
            )
        capped_limit = max(1, min(_MAX_READER_LIMIT, limit))

        root = self._bridge.resolve_project_root(project_id)
        try:
            with self._bridge.project_read_lease(root):
                active_run_number, _ = read_project_runs(root)
                if expected_run_number is not None and expected_run_number != active_run_number:
                    raise WebServiceError(
                        t(
                            "Dữ liệu đang xem thuộc phiên bản #{expected_run_number}, nhưng dự án hiện ở phiên bản #{active_run_number}.",
                            expected_run_number=expected_run_number,
                            active_run_number=active_run_number,
                        ),
                        status=409,
                        code="stale_run",
                        details={
                            "resource": "translation_compare",
                            "active_run_number": active_run_number,
                            "expected_run_number": expected_run_number,
                        },
                    )
                with self._bridge.readonly_project(project_id, root) as project:
                    chapter = _assert_active_chapter(project, validated_chapter)
                    if volume_id is not None and chapter.volume_id != volume_id:
                        raise WebServiceError(
                            t("Chương đã chọn không thuộc tập đang xem."),
                            status=409,
                            code="stale_scope",
                            details={
                                "resource": "translation_compare",
                                "chapter_id": chapter.id,
                                "chapter_volume_id": chapter.volume_id,
                                "expected_volume_id": volume_id,
                            },
                        )

                    ctx = resolve_edition_context(
                        project,
                        language,
                        require_existing=False,
                        allow_original=True,
                        chapter=chapter,
                    )
                    target_lang = ctx.version
                    source_lang = chapter_source_language(project, chapter)
                    compare_revision = _compute_compare_revision(
                        project, active_run_number, chapter, target_lang
                    )

                    if offset > 0 and expected_reader_revision and expected_reader_revision != compare_revision:
                        raise WebServiceError(
                            t("Nội dung chương đã thay đổi so với trang trước. Hãy tải lại chương từ đầu."),
                            status=409,
                            code="stale_revision",
                            details={
                                "resource": "translation_compare",
                                "chapter_id": chapter.id,
                                "language": target_lang,
                                "current_revision": compare_revision,
                                "expected_revision": expected_reader_revision,
                            },
                        )

                    base_meta: dict[str, Any] = {
                        "project_id": project_id,
                        "active_run_number": active_run_number,
                        "chapter_id": chapter.id,
                        "chapter_title": chapter.title,
                        "volume_id": chapter.volume_id,
                        "included": bool(chapter.included),
                        "source_language": source_lang,
                        "source_language_label": _format_compare_language_label(source_lang, default_code=""),
                        "language": target_lang,
                        "target_language": target_lang,
                        "target_language_label": _format_compare_language_label(
                            ctx.reading_language if ctx.is_original else target_lang,
                            default_code="vi",
                        ),
                        "reading_language": ctx.reading_language,
                        "mode": "original" if ctx.is_original else "translation",
                        "is_original": ctx.is_original,
                        "editable": not ctx.is_original,
                        "reader_revision": compare_revision,
                    }

                    if not chapter.text.strip():
                        return {
                            **base_meta,
                            "source_mode": "empty",
                            "analyzed": False,
                            "analysis_complete": False,
                            "translation_state": "none",
                            "translated_count": 0,
                            "edited_count": 0,
                            "stale_count": 0,
                            "stale_edited_count": 0,
                            "pending_count": 0,
                            "total_count": 0,
                            "offset": offset,
                            "limit": capped_limit,
                            "has_more": False,
                            "rows": [],
                        }

                    spans = project.spans(chapter.id, "" if ctx.is_original else target_lang)
                    translatable = [s for s in spans if s.text.strip()]

                    if not translatable:
                        raw_segments = _split_raw_chapter_segments(chapter.text)
                        total_raw = len(raw_segments)
                        page_raw = raw_segments[offset : offset + capped_limit]
                        raw_rows: list[dict[str, Any]] = []
                        for rel_idx, (seg_start, seg_end, seg_text) in enumerate(page_raw):
                            ordinal = offset + rel_idx
                            raw_rows.append(
                                {
                                    "ordinal": ordinal,
                                    "span_id": None,
                                    "row_key": f"source:{ordinal}",
                                    "source_start": seg_start,
                                    "source_end": seg_end,
                                    "speaker_id": "",
                                    "speaker_label": "",
                                    "gender": "unknown",
                                    "role": "",
                                    "segment_type": "",
                                    "is_narrator": False,
                                    "source_text": seg_text,
                                    "translated_text": None,
                                    "translation_status": "pending",
                                    "stale": False,
                                    "edited": False,
                                    "generated_text": None,
                                    "edit_revision": None,
                                    "editable": False,
                                }
                            )
                        return {
                            **base_meta,
                            "source_mode": "raw_source",
                            "analyzed": False,
                            "analysis_complete": False,
                            "translation_state": "none",
                            "translated_count": 0,
                            "edited_count": 0,
                            "stale_count": 0,
                            "stale_edited_count": 0,
                            "pending_count": total_raw,
                            "total_count": total_raw,
                            "offset": offset,
                            "limit": capped_limit,
                            "has_more": offset + len(raw_rows) < total_raw,
                            "rows": raw_rows,
                        }

                    analysis_complete = chapter_spans_cover_text(chapter, spans)
                    translations_map = (
                        {}
                        if ctx.is_original
                        else read_chapter_translation_rows(project, chapter.id, target_lang)
                    )

                    total_count = len(translatable)
                    edited_count = 0
                    stale_count = 0
                    stale_edited_count = 0
                    if ctx.is_original:
                        translated_count = total_count if analysis_complete else 0
                        pending_count = total_count - translated_count
                        translation_state = "complete" if analysis_complete else "none"
                    else:
                        for s in translatable:
                            _gen_r, ed_r, st_r = translations_map.get(s.id, (None, None, False))
                            if ed_r is not None:
                                edited_count += 1
                            if st_r:
                                stale_count += 1
                                if ed_r is not None:
                                    stale_edited_count += 1
                        translated_count = sum(
                            1
                            for s in translatable
                            if isinstance(s.translation, str) and bool(s.translation.strip()) and not s.stale
                        )
                        pending_count = total_count - translated_count
                        if chapter_has_complete_translation(project, chapter, target_lang):
                            translation_state = "complete"
                        elif translated_count > 0 or stale_edited_count > 0:
                            translation_state = "partial"
                        else:
                            translation_state = "none"

                    char_rows = _read_character_rows(project)
                    char_by_id: dict[int, tuple[str, str, str, str]] = {}
                    char_by_public: dict[str, tuple[int, str, str, str]] = {}
                    for cid, pub, name, gender, traits in char_rows:
                        char_by_id[cid] = (pub, name, gender, traits)
                        if pub:
                            char_by_public[pub] = (cid, name, gender, traits)

                    system_labels = {
                        role: char_registry.SYSTEM_ROLES[sid]
                        for sid, role in char_registry.SYSTEM_TO_ROLE.items()
                    }

                    page = translatable[offset : offset + capped_limit]
                    rows: list[dict[str, Any]] = []
                    for rel_idx, span in enumerate(page):
                        ordinal = offset + rel_idx
                        seg_type = span.segment_type or ("narration" if span.role == "narrator" else "dialogue")
                        try:
                            eff_role = resolve_voice_role_readonly(project, span)
                        except DialogueNarratorSpeakerError:
                            eff_role = "review"
                        is_narrator = seg_type == "narration" or eff_role == "narrator"

                        speaker_id = span.speaker_id or ""
                        speaker_label = ""
                        speaker_gender = "unknown"
                        if eff_role.startswith("character:") and eff_role[10:].isdigit():
                            cid = int(eff_role[10:])
                            info = char_by_id.get(cid)
                            if info is not None:
                                speaker_id = speaker_id or info[0]
                                speaker_label = info[1]
                                speaker_gender = info[2] or "unknown"
                        elif speaker_id and speaker_id in char_by_public:
                            _, speaker_label, speaker_gender, _ = char_by_public[speaker_id]
                        elif eff_role in system_labels:
                            speaker_label = system_role_label(eff_role)
                            if eff_role == "extra_male":
                                speaker_gender = "male"
                            elif eff_role == "extra_female":
                                speaker_gender = "female"
                            if not speaker_id:
                                speaker_id = next(
                                    (sid for sid, role in char_registry.SYSTEM_TO_ROLE.items() if role == eff_role),
                                    "SYS_NARRATOR" if is_narrator else "SYS_EXTRA_MALE",
                                )
                        else:
                            speaker_label = (
                                system_role_label("narrator")
                                if is_narrator
                                else (speaker_id or t("Chưa rõ"))
                            )

                        if ctx.is_original:
                            gen_raw: str | None = None
                            ed_raw: str | None = None
                            row_stale = False
                            is_edited = False
                            gen_text: str | None = None
                            row_status = "translated"
                            translated_text: str | None = span.text.strip()
                        else:
                            gen_raw, ed_raw, row_stale = translations_map.get(span.id, (None, None, False))
                            is_edited = ed_raw is not None
                            gen_text = (
                                gen_raw.strip()
                                if isinstance(gen_raw, str) and gen_raw.strip()
                                else None
                            )
                            ed_text = (
                                ed_raw.strip()
                                if isinstance(ed_raw, str) and ed_raw.strip()
                                else None
                            )
                            has_text_translation = isinstance(span.translation, str) and bool(span.translation.strip())
                            if row_stale:
                                row_status = "stale"
                                # Keep stale manually edited text accessible; mask unedited stale text as None.
                                translated_text = ed_text if is_edited else None
                            elif has_text_translation:
                                row_status = "translated"
                                translated_text = (span.translation or "").strip()
                            else:
                                row_status = "pending"
                                translated_text = None

                        edit_rev = compute_sentence_edit_revision(
                            active_run_number,
                            chapter.id,
                            span,
                            target_lang,
                            generated=gen_raw,
                            edited=ed_raw,
                            stale=row_stale,
                        )
                        rows.append(
                            {
                                "ordinal": ordinal,
                                "span_id": span.id,
                                "row_key": f"span:{span.id}",
                                "source_start": span.start,
                                "source_end": span.end,
                                "speaker_id": speaker_id,
                                "speaker_label": speaker_label,
                                "gender": "narrator" if is_narrator else speaker_gender,
                                "role": eff_role,
                                "segment_type": seg_type,
                                "is_narrator": is_narrator,
                                "source_text": span.text.strip(),
                                "translated_text": translated_text,
                                "translation_status": row_status,
                                "stale": bool(row_stale),
                                "edited": is_edited,
                                "needs_review": bool(row_stale and is_edited),
                                "generated_text": gen_text,
                                "edit_revision": edit_rev,
                                "editable": not ctx.is_original,
                            }
                        )

                    return {
                        **base_meta,
                        "source_mode": "spans",
                        "analyzed": True,
                        "analysis_complete": analysis_complete,
                        "translation_state": translation_state,
                        "translated_count": translated_count,
                        "edited_count": edited_count,
                        "stale_count": stale_count,
                        "stale_edited_count": stale_edited_count,
                        "pending_count": pending_count,
                        "total_count": total_count,
                        "offset": offset,
                        "limit": capped_limit,
                        "has_more": offset + len(rows) < total_count,
                        "rows": rows,
                    }
        except WebServiceError:
            raise
        except (OSError, sqlite3.Error, ValueError) as exc:
            raise WebServiceError(
                t("Không đọc được dữ liệu so sánh bản dịch của chương: {detail}", detail=exc),
                status=400,
                code="translation_compare_error",
            ) from exc

    # ------------------------------------------------------------------
    # Per-edition sentence editing & actual spoken sentence preview
    # ------------------------------------------------------------------

    def edit_chapter_sentence(
        self,
        project_id: str,
        chapter_id: int,
        span_id: int,
        *,
        language: str,
        action: str,
        text: str | None,
        expected_revision: str,
        expected_run_number: int,
    ) -> dict[str, Any]:
        """Save a manual edit, keep a stale edited line, or accept generated translation under write lock."""
        validated_chapter = _require_pos_int(
            chapter_id, field="chapter_id", message=t("Mã chương không hợp lệ.")
        )
        validated_span = _require_pos_int(
            span_id, field="span_id", message=t("Mã câu (span) không hợp lệ.")
        )
        validated_run = _require_pos_int(
            expected_run_number,
            field="expected_run",
            message=t("Thiếu mã phiên bản hiện hành (expected_run_number). Hãy tải lại dự án trước khi thao tác."),
        )
        if action not in {"save", "keep", "generated"}:
            raise WebServiceError(
                t("Thao tác chỉnh sửa câu chỉ chấp nhận 'save', 'keep' hoặc 'generated'."),
                status=400,
                code="invalid_action",
            )
        clean_text = ""
        if action == "save":
            if not isinstance(text, str) or not text.strip():
                raise WebServiceError(
                    t("Bản dịch của câu không được để trống."),
                    status=400,
                    code="empty_text",
                )
            if "\x00" in text:
                raise WebServiceError(
                    t("Nội dung văn bản chứa ký tự điều khiển không hợp lệ."),
                    status=400,
                    code="invalid_text",
                )
            clean_text = text.strip()

        root = self._bridge.resolve_project_root(project_id)
        with self._bridge.exclusive_write(project_id):
            project = self._bridge.open_writable_project(root)
            try:
                active_run = _assert_expected_run(project, validated_run)
                chapter = _assert_active_chapter(project, validated_chapter)
                ctx = resolve_edition_context(
                    project,
                    language,
                    require_existing=True,
                    allow_original=False,
                    chapter=chapter,
                )
                target_lang = ctx.version

                spans = project.spans(chapter.id, target_lang)
                target_span = next((s for s in spans if s.id == validated_span), None)
                if target_span is None:
                    raise WebServiceError(
                        t("Câu cần chỉnh sửa không tồn tại trong chương này."),
                        status=404,
                        code="span_not_found",
                    )
                if not target_span.text.strip():
                    raise WebServiceError(
                        t("Đoạn rỗng không thể chỉnh sửa bản dịch."),
                        status=400,
                        code="span_not_editable",
                    )

                translations_map = read_chapter_translation_rows(project, chapter.id, target_lang)
                gen_raw, ed_raw, row_stale = translations_map.get(target_span.id, (None, None, False))
                current_edit_rev = compute_sentence_edit_revision(
                    active_run,
                    chapter.id,
                    target_span,
                    target_lang,
                    generated=gen_raw,
                    edited=ed_raw,
                    stale=row_stale,
                )
                current_reader_rev = _compute_reader_revision(project, active_run, chapter, target_lang)
                current_compare_rev = _compute_compare_revision(project, active_run, chapter, target_lang)
                if expected_revision not in {current_edit_rev, current_reader_rev, current_compare_rev}:
                    raise WebServiceError(
                        t("Nội dung câu đã thay đổi ở thao tác khác. Hãy tải lại chương trước khi lưu."),
                        status=409,
                        code="stale_revision",
                        details={
                            "resource": "sentence",
                            "chapter_id": chapter.id,
                            "span_id": target_span.id,
                            "language": target_lang,
                            "current_revision": current_edit_rev,
                            "expected_revision": expected_revision,
                            "reader_revision": current_reader_rev,
                            "compare_revision": current_compare_rev,
                        },
                    )

                changed = False
                if action == "save":
                    prev_effective = ed_raw if ed_raw is not None else gen_raw
                    if prev_effective != clean_text or ed_raw is None or row_stale:
                        archive_chapter_exports_best_effort(
                            project, chapter.id, target_lang, reason="sentence_edited"
                        )
                        try:
                            project.set_translation(target_span.id, target_lang, clean_text)
                        except ValueError as exc:
                            raise WebServiceError(
                                localize_known_core_error(str(exc)),
                                status=400,
                                code="invalid_text",
                            ) from exc
                        project.invalidate_audio_exports(chapter.id, target_lang)
                        changed = True
                elif action == "keep":
                    if ed_raw is None or not ed_raw.strip():
                        raise WebServiceError(
                            t("Đoạn này chưa có bản sửa tay để giữ lại."),
                            status=409,
                            code="no_manual_edit",
                        )
                    if row_stale:
                        archive_chapter_exports_best_effort(
                            project, chapter.id, target_lang, reason="sentence_kept"
                        )
                    try:
                        changed = project.keep_edited_translation(target_span.id, target_lang)
                    except ValueError as exc:
                        raise WebServiceError(
                            localize_known_core_error(str(exc)),
                            status=409,
                            code="no_manual_edit",
                        ) from exc
                else:
                    if gen_raw is None or not gen_raw.strip():
                        raise WebServiceError(
                            t("Đoạn này chưa có bản dịch máy để nhận lại."),
                            status=409,
                            code="no_generated_translation",
                        )
                    if ed_raw is not None or row_stale:
                        archive_chapter_exports_best_effort(
                            project, chapter.id, target_lang, reason="sentence_accepted_generated"
                        )
                    try:
                        changed = project.accept_generated_translation(target_span.id, target_lang)
                    except ValueError as exc:
                        raise WebServiceError(
                            localize_known_core_error(str(exc)),
                            status=409,
                            code="no_generated_translation",
                        ) from exc

                # Reconcile translate chapter_run to 'done' if resolving stale lines completed the chapter
                # and no uncertain/failed/running translate work exists.
                chapter_complete = chapter_has_complete_translation(project, chapter, target_lang)
                if chapter_complete:
                    bad_work = project.db.execute(
                        """SELECT 1 FROM work
                           WHERE chapter=? AND version=? AND kind IN ('translate','script_translation')
                             AND state IN ('uncertain','failed','running') LIMIT 1""",
                        (chapter.id, target_lang),
                    ).fetchone()
                    if bad_work is None:
                        with project.script_transaction():
                            project.db.execute(
                                "INSERT OR REPLACE INTO chapter_runs VALUES (?,?,?,?)",
                                (chapter.id, "translate", target_lang, "done"),
                            )

                updated_map = read_chapter_translation_rows(project, chapter.id, target_lang)
                new_gen, new_ed, new_stale = updated_map.get(target_span.id, (None, None, False))
                new_edit_rev = compute_sentence_edit_revision(
                    active_run,
                    chapter.id,
                    target_span,
                    target_lang,
                    generated=new_gen,
                    edited=new_ed,
                    stale=new_stale,
                )
                new_reader_rev = _compute_reader_revision(project, active_run, chapter, target_lang)
                new_compare_rev = _compute_compare_revision(project, active_run, chapter, target_lang)

                refreshed_spans = [s for s in project.spans(chapter.id, target_lang) if s.text.strip()]
                total_count = len(refreshed_spans)
                translated_count = sum(
                    1
                    for s in refreshed_spans
                    if isinstance(s.translation, str) and bool(s.translation.strip()) and not s.stale
                )
                edited_count = sum(
                    1 for s in refreshed_spans if updated_map.get(s.id, (None, None, False))[1] is not None
                )
                stale_count = sum(
                    1 for s in refreshed_spans if updated_map.get(s.id, (None, None, False))[2]
                )
                stale_edited_count = sum(
                    1
                    for s in refreshed_spans
                    if updated_map.get(s.id, (None, None, False))[1] is not None
                    and updated_map.get(s.id, (None, None, False))[2]
                )
                if chapter_complete:
                    translation_state = "complete"
                elif translated_count > 0 or stale_edited_count > 0:
                    translation_state = "partial"
                else:
                    translation_state = "none"

                audio_current = project.audio_current_path(chapter.id, target_lang, allow_export=False)
                own_audio = project.audio_path(chapter.id, target_lang)
                audio_stale = (
                    audio_current is None
                    and own_audio.is_file()
                    and own_audio.stat().st_size > 0
                )

                effective_text = (
                    new_ed.strip()
                    if isinstance(new_ed, str) and new_ed.strip()
                    else (new_gen.strip() if isinstance(new_gen, str) else "")
                )
                gen_text = (
                    new_gen.strip()
                    if isinstance(new_gen, str) and new_gen.strip()
                    else None
                )
                needs_review = bool(new_stale and new_ed is not None)
                sentence_payload: dict[str, Any] = {
                    "span_id": target_span.id,
                    "language": target_lang,
                    "text": effective_text,
                    "translated_text": effective_text,
                    "edited": new_ed is not None,
                    "stale": bool(new_stale),
                    "needs_review": needs_review,
                    "generated_text": gen_text,
                    "edit_revision": new_edit_rev,
                    "audio_stale": audio_stale,
                }
                return {
                    "project_id": project_id,
                    "active_run_number": active_run,
                    "chapter_id": chapter.id,
                    "span_id": target_span.id,
                    "language": target_lang,
                    "target_language": target_lang,
                    "action": action,
                    "changed": changed,
                    "text": effective_text,
                    "edited": new_ed is not None,
                    "stale": bool(new_stale),
                    "needs_review": needs_review,
                    "generated_text": gen_text,
                    "edit_revision": new_edit_rev,
                    "reader_revision": new_reader_rev,
                    "compare_revision": new_compare_rev,
                    "sentence": sentence_payload,
                    "translation_state": translation_state,
                    "translated_count": translated_count,
                    "edited_count": edited_count,
                    "stale_count": stale_count,
                    "stale_edited_count": stale_edited_count,
                    "total_count": total_count,
                    "audio_ready": audio_current is not None,
                    "audio_stale": audio_stale,
                }
            finally:
                project.close()

    def preview_chapter_sentence(
        self,
        project_id: str,
        chapter_id: int,
        span_id: int,
        *,
        language: str | None = None,
        text: str | None = None,
        expected_run_number: int,
        expected_revision: str | None = None,
        voice_revision: str | None = None,
    ) -> dict[str, Any]:
        """Synthesize actual spoken audio for one sentence using its effective speaker, target voice & engine."""
        validated_chapter = _require_pos_int(
            chapter_id, field="chapter_id", message=t("Mã chương không hợp lệ.")
        )
        validated_span = _require_pos_int(
            span_id, field="span_id", message=t("Mã câu (span) không hợp lệ.")
        )
        validated_run = _require_pos_int(
            expected_run_number,
            field="expected_run",
            message=t("Thiếu mã phiên bản hiện hành (expected_run_number). Hãy tải lại dự án trước khi thao tác."),
        )
        if text is not None:
            if "\x00" in text:
                raise WebServiceError(
                    t("Nội dung văn bản chứa ký tự điều khiển không hợp lệ."),
                    status=400,
                    code="invalid_text",
                )
            if not text.strip():
                raise WebServiceError(
                    t("Nội dung câu nghe thử không được để trống."),
                    status=400,
                    code="empty_text",
                )
            if len(text.strip()) > 8000:
                raise WebServiceError(
                    t("Câu nghe thử vượt quá độ dài tối đa cho phép (8000 ký tự)."),
                    status=400,
                    code="text_too_long",
                )

        root = self._bridge.resolve_project_root(project_id)

        # Guard pending/active jobs on this project or active TTS synthesis across projects.
        with self._bridge.lock:
            proj_job = self._bridge.jobs.get(project_id)
            if proj_job is not None and (
                bool(getattr(proj_job, "active", False))
                or (
                    getattr(proj_job, "thread", None) is not None
                    and proj_job.thread.is_alive()
                )
            ):
                raise WebServiceError(
                    t("Dự án đang có tác vụ chạy nền. Hãy đợi hoàn tất hoặc tạm dừng trước khi nghe thử câu."),
                    status=409,
                    code="preview_busy",
                )

        try:
            with self._bridge.project_read_lease(root):
                active_run_number, _ = read_project_runs(root)
                if active_run_number != validated_run:
                    raise WebServiceError(
                        t(
                            "Tab này đang hiển thị phiên bản #{expected_run_number}, nhưng dự án hiện đang ở phiên bản #{active_run_number}. "
                            "Hãy tải lại trang để đồng bộ trước khi nghe thử.",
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
                with self._bridge.readonly_project(project_id, root) as project:
                    chapter = _assert_active_chapter(project, validated_chapter)
                    ctx = resolve_edition_context(
                        project,
                        language,
                        require_existing=False,
                        allow_original=True,
                        chapter=chapter,
                    )
                    target_lang = ctx.version
                    reading_lang = ctx.reading_language

                    spans = project.spans(chapter.id, "" if ctx.is_original else target_lang)
                    target_span = next((s for s in spans if s.id == validated_span), None)
                    if target_span is None:
                        raise WebServiceError(
                            t("Câu cần nghe thử không tồn tại trong chương này."),
                            status=404,
                            code="span_not_found",
                        )
                    if not target_span.text.strip():
                        raise WebServiceError(
                            t("Đoạn rỗng không có nội dung để nghe thử."),
                            status=400,
                            code="span_not_editable",
                        )

                    if ctx.is_original:
                        gen_raw: str | None = None
                        ed_raw: str | None = None
                        row_stale = False
                    else:
                        translations_map = read_chapter_translation_rows(project, chapter.id, target_lang)
                        gen_raw, ed_raw, row_stale = translations_map.get(target_span.id, (None, None, False))
                    current_edit_rev = compute_sentence_edit_revision(
                        active_run_number,
                        chapter.id,
                        target_span,
                        target_lang,
                        generated=gen_raw,
                        edited=ed_raw,
                        stale=row_stale,
                    )
                    if expected_revision is not None:
                        current_reader_rev = _compute_reader_revision(
                            project, active_run_number, chapter, target_lang
                        )
                        current_compare_rev = _compute_compare_revision(
                            project, active_run_number, chapter, target_lang
                        )
                        if expected_revision not in {
                            current_edit_rev,
                            current_reader_rev,
                            current_compare_rev,
                        }:
                            raise WebServiceError(
                                t("Nội dung câu đã thay đổi so với giao diện đang hiển thị. Hãy tải lại trước khi nghe thử."),
                                status=409,
                                code="stale_revision",
                                details={
                                    "resource": "sentence",
                                    "chapter_id": chapter.id,
                                    "span_id": target_span.id,
                                    "language": target_lang,
                                    "current_revision": current_edit_rev,
                                    "expected_revision": expected_revision,
                                    "reader_revision": current_reader_rev,
                                    "compare_revision": current_compare_rev,
                                },
                            )

                    if ctx.is_original:
                        source_line = target_span.text.strip()
                        if text is not None and text.strip() != source_line:
                            raise WebServiceError(
                                t("Không thể chỉnh sửa hoặc nghe thử văn bản sửa tay cho nguyên tác."),
                                status=400,
                                code="original_not_editable",
                                details={
                                    "language": target_lang,
                                    "chapter_id": chapter.id,
                                    "span_id": target_span.id,
                                },
                            )
                        spoken_text = source_line
                        is_draft_preview = False
                    elif text is not None:
                        spoken_text = text.strip()
                        is_draft_preview = True
                    elif isinstance(ed_raw, str) and ed_raw.strip():
                        spoken_text = ed_raw.strip()
                        is_draft_preview = False
                    elif row_stale:
                        raise WebServiceError(
                            t("Bản dịch đoạn này đang cũ và cần dịch lại hoặc nhập nội dung mới trước khi nghe thử."),
                            status=409,
                            code="sentence_stale",
                        )
                    elif isinstance(gen_raw, str) and gen_raw.strip():
                        spoken_text = gen_raw.strip()
                        is_draft_preview = False
                    else:
                        raise WebServiceError(
                            t("Câu này chưa có bản dịch để nghe thử."),
                            status=409,
                            code="sentence_not_translated",
                        )

                    try:
                        eff_role = resolve_voice_role_readonly(project, target_span)
                    except DialogueNarratorSpeakerError as exc:
                        raise WebServiceError(
                            localize_known_core_error(str(exc)),
                            status=409,
                            code="dialogue_narrator_speaker",
                        ) from exc

                    speaker_label = eff_role
                    speaker_id = target_span.speaker_id or ""
                    char_rows = _read_character_rows(project)
                    char_by_id = {cid: (pub, name) for cid, pub, name, _g, _tr in char_rows}
                    system_labels = {
                        role: char_registry.SYSTEM_ROLES[sid]
                        for sid, role in char_registry.SYSTEM_TO_ROLE.items()
                    }
                    if eff_role.startswith("character:") and eff_role[10:].isdigit():
                        info = char_by_id.get(int(eff_role[10:]))
                        if info is not None:
                            speaker_id = speaker_id or info[0]
                            speaker_label = info[1]
                    elif eff_role in system_labels:
                        speaker_label = system_role_label(eff_role)

                    try:
                        tts_cfg = resolve_edition_tts_config(
                            self.service,
                            project,
                            ctx,
                            installed_tts_fn=self._bridge.installed_tts_fn,
                        )
                        tts_identity = model_identity(tts_cfg)
                    except (WebServiceError, ValueError, OSError) as exc:
                        if isinstance(exc, WebServiceError):
                            raise
                        raise WebServiceError(
                            t(
                                "Bộ giọng đọc cục bộ chưa sẵn sàng để nghe thử: {detail}",
                                detail=localize_known_core_error(str(exc)),
                            ),
                            status=422,
                            code="tts_unavailable",
                        ) from exc

                    if self.service.is_tts_install_active(tts_cfg.engine):
                        raise WebServiceError(
                            t("Đang cài đặt bộ đọc cục bộ. Hãy đợi cài đặt hoàn tất trước khi nghe thử câu."),
                            status=409,
                            code="tts_install_in_progress",
                        )

                    assignments = project.voice_assignments(target_lang, tts_cfg.engine)
                    voice_lookup_lang = target_lang
                    if (
                        target_lang == "original"
                        and eff_role not in assignments
                        and reading_lang
                        and reading_lang != "original"
                    ):
                        fallback_assignments = project.voice_assignments(reading_lang, tts_cfg.engine)
                        if eff_role in fallback_assignments:
                            assignments = fallback_assignments
                            voice_lookup_lang = reading_lang

                    actual_voice_rev = _compute_voice_revision(
                        project,
                        active_run_number,
                        voice_lookup_lang,
                        tts_cfg.engine,
                        reading_language=reading_lang,
                    )
                    if voice_revision is not None and voice_revision != actual_voice_rev:
                        raise WebServiceError(
                            t("Danh sách gán giọng đã thay đổi. Hãy đồng bộ lại trước khi nghe thử câu."),
                            status=409,
                            code="stale_revision",
                            details={
                                "resource": "voices",
                                "language": voice_lookup_lang,
                                "current_revision": actual_voice_rev,
                                "expected_revision": voice_revision,
                            },
                        )

                    assigned = assignments.get(eff_role)
                    if assigned is None or not assigned[1].strip():
                        raise WebServiceError(
                            t("Vai đọc của câu này chưa được gán giọng. Hãy gán giọng cho vai trước khi nghe thử."),
                            status=409,
                            code="voice_unassigned",
                            details={"role": eff_role, "language": voice_lookup_lang},
                        )
                    assigned_model, base_voice_id, _locked = assigned
                    base_voice_id = base_voice_id.strip()
                    if not tts_identity or assigned_model != tts_identity:
                        raise WebServiceError(
                            t(
                                "Giọng đã gán thuộc mô hình bộ đọc khác với mô hình cục bộ hiện tại. "
                                "Hãy chọn lại giọng trước khi nghe thử."
                            ),
                            status=409,
                            code="voice_model_mismatch",
                        )

                    guard = (
                        self._bridge.omni_voices_guard()
                        if tts_cfg.engine == "omnivoice"
                        else nullcontext()
                    )
                    with guard:
                        cached_catalog = _resolve_studio_voice_catalog(
                            tts_cfg,
                            reading_lang,
                            cache_path=self.service.voice_cache_path,
                        )
                        base_entry: Voice | None = None
                        effective_voice_id = base_voice_id
                        voice_audio_rev = ""
                        if cached_catalog is not None:
                            base_entry = _resolve_eligible_voice_entry(
                                cached_catalog,
                                base_voice_id,
                                reading_lang,
                                tts_cfg=tts_cfg,
                                not_found_message=t(
                                    "Giọng đã gán không tồn tại trong danh mục giọng đọc hiện hành."
                                ),
                                mismatch_message=t(
                                    "Giọng đã gán không còn hỗ trợ ngôn ngữ của bản sách này."
                                ),
                                not_found_status=404,
                                mismatch_status=409,
                            )
                            voice_audio_rev = base_entry.audio_revision
                            if tts_cfg.engine == "omnivoice" and target_span.segment_type == "dialogue":
                                emotion_map = {
                                    (v.base_voice_id, v.emotion): v
                                    for v in cached_catalog
                                    if v.base_voice_id and v.supports_language(reading_lang)
                                }
                                emotion = (target_span.emotion or "neutral").strip().lower()
                                chosen_variant = (
                                    emotion_map.get((base_voice_id, emotion))
                                    or emotion_map.get((base_voice_id, "neutral"))
                                )
                                if chosen_variant is not None:
                                    effective_voice_id = chosen_variant.id
                                    voice_audio_rev = chosen_variant.audio_revision or voice_audio_rev
                        elif tts_cfg.engine == "omnivoice":
                            raise WebServiceError(
                                t("Không tìm thấy mẫu giọng OmniVoice đã gán trong thư mục giọng cục bộ."),
                                status=404,
                                code="voice_not_in_catalog",
                            )
        except WebServiceError:
            raise
        except (OSError, sqlite3.Error, ValueError) as exc:
            raise WebServiceError(
                t("Không thể chuẩn bị nghe thử câu: {detail}", detail=exc),
                status=400,
                code="preview_prepare_error",
            ) from exc

        voice_label = base_entry.label if base_entry is not None else base_voice_id
        encoded_pid = quote(project_id, safe="")
        synth_guard = (
            self._bridge.omni_voices_guard() if tts_cfg.engine == "omnivoice" else nullcontext()
        )
        with synth_guard:
            audio_bytes, content_type, was_cached = self._synthesize_preview_cached(
                tts_cfg,
                tts_identity,
                effective_voice_id,
                reading_lang,
                spoken_text,
                voice_revision=voice_audio_rev,
                allow_variants=(effective_voice_id != base_voice_id),
            )

        token = self._register_preview_token(
            scope="project",
            project_id=project_id,
            content_type=content_type,
            data=audio_bytes,
            engine=tts_cfg.engine,
            voice_id=effective_voice_id,
            base_voice_id=base_voice_id,
        )
        return {
            "project_id": project_id,
            "active_run_number": active_run_number,
            "chapter_id": chapter.id,
            "span_id": target_span.id,
            "language": target_lang,
            "reading_language": reading_lang,
            "mode": "original" if ctx.is_original else "translation",
            "is_original": ctx.is_original,
            "editable": not ctx.is_original,
            "role": eff_role,
            "speaker_id": speaker_id,
            "speaker_label": speaker_label,
            "voice_id": effective_voice_id,
            "base_voice_id": base_voice_id,
            "voice_label": voice_label,
            "engine": tts_cfg.engine,
            "model_identity": tts_identity,
            "edit_revision": current_edit_rev,
            "voice_revision": actual_voice_rev,
            "text": spoken_text,
            "is_draft_preview": is_draft_preview,
            "source": "synthesized",
            "cached": was_cached,
            "content_type": content_type,
            "audio_url": f"/api/projects/{encoded_pid}/voices/preview/{token}",
        }

    # ------------------------------------------------------------------
    # Audio timeline & waveform peaks (chapter + merged)
    # ------------------------------------------------------------------

    def _evict_waveform_cache_entry(
        self,
        path: Path,
        file_size: int,
        file_mtime_ns: int,
        *,
        identity: str = "",
    ) -> None:
        cache_key = (os.path.normcase(str(path.resolve())), file_size, file_mtime_ns, identity)
        with self._waveform_lock:
            self._waveform_cache.pop(cache_key, None)

    def _decode_peaks_verified(
        self,
        *,
        root: Path,
        safe_path: Path,
        f_stat: os.stat_result,
        bound_run_number: int,
        fingerprint: str,
        rev: str,
        expected_run_number: int | None,
        expected_audio_revision: str | None,
        resource: str,
        extra_details: dict[str, Any] | None = None,
        handle: BinaryIO | None = None,
        expected_sha256: str | None = None,
    ) -> tuple[int, list[int], str]:
        duration_ms, peaks, decode_error = self._lazy_decode_peaks(
            safe_path, f_stat.st_size, f_stat.st_mtime_ns, identity=rev
        )
        try:
            self._bridge.verify_opened_audio_unchanged(
                root=root,
                safe_path=safe_path,
                f_stat=f_stat,
                project_run_number=bound_run_number,
                fingerprint=fingerprint,
                audio_revision=rev,
                expected_run_number=expected_run_number,
                expected_audio_revision=expected_audio_revision,
                resource=resource,
                extra_details=extra_details,
                handle=handle,
                expected_sha256=expected_sha256,
            )
        except WebServiceError:
            self._evict_waveform_cache_entry(safe_path, f_stat.st_size, f_stat.st_mtime_ns, identity=rev)
            raise
        return duration_ms, peaks, decode_error

    def get_chapter_audio_timeline(
        self,
        project_id: str,
        chapter_id: int,
        *,
        language: str | None = None,
        expected_run_number: int | None = None,
        expected_audio_revision: str | None = None,
    ) -> dict[str, Any]:
        validated_chapter = _require_pos_int(
            chapter_id, field="chapter_id", message=t("Mã chương không hợp lệ.")
        )
        validated_lang = self._bridge.validate_optional_media_language(language)
        validated_run, validated_rev = self._bridge.validate_media_pins(
            expected_run_number, expected_audio_revision
        )
        root = self._bridge.resolve_project_root(project_id)
        extra_details: dict[str, Any] = {"chapter_id": validated_chapter}
        if validated_lang is not None:
            extra_details["language"] = validated_lang
        try:
            with self._bridge.project_read_lease(root):
                active_run_number = self._bridge.assert_media_active_run(
                    root,
                    expected_run_number=validated_run,
                    resource="chapter_timeline",
                    extra_details=extra_details,
                )
                handle: BinaryIO | None = None
                try:
                    with self._bridge.readonly_project(project_id, root) as project:
                        bound_run = self._bridge.assert_project_bound_run(
                            root,
                            project,
                            active_run_number=active_run_number,
                            expected_run_number=validated_run,
                            resource="chapter_timeline",
                            extra_details=extra_details,
                        )
                        chapter = _assert_active_chapter(project, validated_chapter)
                        effective_lang = (
                            validated_lang
                            if validated_lang is not None
                            else (project.setting("target_language", TARGET) or TARGET)
                        )
                        extra_details["language"] = effective_lang
                        audio_path = project.audio_current_path(chapter.id, effective_lang, allow_export=False)
                        if audio_path is None:
                            raise WebServiceError(
                                t("Chương này chưa có tệp MP3 hiện hành."),
                                status=404,
                                code="audio_not_available",
                            )
                        safe_path = self._bridge.ensure_media_path_within(project, audio_path)
                        audio_row = project.db.execute(
                            "SELECT fingerprint FROM audio WHERE chapter=? AND version=?",
                            (chapter.id, effective_lang),
                        ).fetchone()
                        audio_fp = str(audio_row[0]) if audio_row else ""
                        expected_sha256 = project.chapter_audio_digest(chapter.id, effective_lang)
                        base_fp = f"{effective_lang}:{audio_fp}"
                        handle, f_stat, rev, effective_digest = self._bridge.open_verified_audio_handle(
                            root=root,
                            safe_path=safe_path,
                            project_run_number=bound_run,
                            fingerprint=base_fp,
                            expected_run_number=validated_run,
                            expected_audio_revision=validated_rev,
                            resource="chapter_timeline",
                            extra_details=extra_details,
                            expected_sha256=expected_sha256,
                        )
                        effective_fp = self._bridge.audio_identity_fingerprint(base_fp, effective_digest)

                        idx = project.get_chapter_audio_index(chapter.id, effective_lang)
                        if (
                            idx is not None
                            and idx["audio_fingerprint"] == audio_fp
                            and idx["file_size"] == f_stat.st_size
                            and idx["file_mtime_ns"] == f_stat.st_mtime_ns
                            and idx["sample_rate"] > 0
                            and idx["frame_count"] > 0
                        ):
                            sr = idx["sample_rate"]
                            duration_ms = int(round(idx["frame_count"] * 1000 / sr))
                            raw_cues = project.get_chapter_audio_cues(chapter.id, effective_lang)
                            cues: list[dict[str, int]] = []
                            for ordinal, sid, sf, ef in raw_cues:
                                start_ms = int(round(sf * 1000 / sr))
                                end_ms = max(start_ms + 1, int(round(ef * 1000 / sr)))
                                cues.append(
                                    {
                                        "span_id": sid,
                                        "ordinal": ordinal,
                                        "start_ms": start_ms,
                                        "end_ms": end_ms,
                                    }
                                )
                            return {
                                "project_id": project_id,
                                "active_run_number": bound_run,
                                "chapter_id": chapter.id,
                                "language": effective_lang,
                                "audio_revision": rev,
                                "duration_ms": duration_ms,
                                "peaks": list(idx["peaks"]),
                                "timing_available": bool(cues),
                                "cues": cues,
                            }

                    # Legacy or untimed MP3: lazy bounded decode outside SQLite connection while handle stays open
                    duration_ms, peaks, decode_error = self._decode_peaks_verified(
                        root=root,
                        safe_path=safe_path,
                        f_stat=f_stat,
                        bound_run_number=bound_run,
                        fingerprint=effective_fp,
                        rev=rev,
                        expected_run_number=validated_run,
                        expected_audio_revision=validated_rev,
                        resource="chapter_timeline",
                        extra_details=extra_details,
                        handle=handle,
                        expected_sha256=effective_digest,
                    )
                    payload: dict[str, Any] = {
                        "project_id": project_id,
                        "active_run_number": bound_run,
                        "chapter_id": chapter.id,
                        "language": effective_lang,
                        "audio_revision": rev,
                        "duration_ms": duration_ms,
                        "peaks": peaks,
                        "timing_available": False,
                        "cues": [],
                    }
                    if decode_error:
                        payload["decode_error"] = decode_error
                    return payload
                finally:
                    if handle is not None:
                        handle.close()
        except WebServiceError:
            raise
        except (OSError, sqlite3.Error, ValueError) as exc:
            raise WebServiceError(
                t("Không đọc được timeline âm thanh của chương: {detail}", detail=exc),
                status=400,
                code="timeline_error",
            ) from exc

    def get_merged_audio_timeline(
        self,
        project_id: str,
        *,
        volume_id: int | None = None,
        language: str | None = None,
        expected_run_number: int | None = None,
        expected_audio_revision: str | None = None,
    ) -> dict[str, Any]:
        validated_lang = self._bridge.validate_optional_media_language(language)
        validated_run, validated_rev = self._bridge.validate_media_pins(
            expected_run_number, expected_audio_revision
        )
        root = self._bridge.resolve_project_root(project_id)
        extra_details: dict[str, Any] = {"volume_id": volume_id}
        if validated_lang is not None:
            extra_details["language"] = validated_lang
        try:
            with self._bridge.project_read_lease(root):
                active_run_number = self._bridge.assert_media_active_run(
                    root,
                    expected_run_number=validated_run,
                    resource="merged_timeline",
                    extra_details=extra_details,
                )
                handle: BinaryIO | None = None
                try:
                    with self._bridge.readonly_project(project_id, root) as project:
                        bound_run = self._bridge.assert_project_bound_run(
                            root,
                            project,
                            active_run_number=active_run_number,
                            expected_run_number=validated_run,
                            resource="merged_timeline",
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
                        merged_path = self._bridge.resolve_current_merged_audio(
                            project, project.chapters(), volume_id, effective_lang
                        )
                        if merged_path is None:
                            raise WebServiceError(
                                t("Chưa có tệp MP3 gộp hiện hành cho phạm vi này."),
                                status=404,
                                code="merged_audio_not_available",
                            )
                        safe_path = self._bridge.ensure_media_path_within(project, merged_path)
                        merged_scope = self._bridge.merged_scope_for_path(safe_path, volume_id)
                        expected_sha256 = project.merged_export_digest(effective_lang, merged_scope)
                        receipt_raw = project.setting(f"audio_export:{effective_lang}:{merged_scope}")
                        ordered_chapter_ids: list[int] = []
                        if receipt_raw:
                            try:
                                parsed = json.loads(receipt_raw)
                                if is_dict(parsed) and is_list(parsed.get("chapters")):
                                    ordered_chapter_ids = [
                                        int(row[0])
                                        for row in parsed["chapters"]
                                        if is_list(row) and len(row) == 2 and type(row[0]) is int
                                    ]
                            except ValueError:
                                pass
                        base_fp = f"{effective_lang}:{safe_path.name}"
                        handle, f_stat, rev, effective_digest = self._bridge.open_verified_audio_handle(
                            root=root,
                            safe_path=safe_path,
                            project_run_number=bound_run,
                            fingerprint=base_fp,
                            expected_run_number=validated_run,
                            expected_audio_revision=validated_rev,
                            resource="merged_timeline",
                            extra_details=extra_details,
                            expected_sha256=expected_sha256,
                        )
                        effective_fp = self._bridge.audio_identity_fingerprint(base_fp, effective_digest)

                    duration_ms, peaks, decode_error = self._decode_peaks_verified(
                        root=root,
                        safe_path=safe_path,
                        f_stat=f_stat,
                        bound_run_number=bound_run,
                        fingerprint=effective_fp,
                        rev=rev,
                        expected_run_number=validated_run,
                        expected_audio_revision=validated_rev,
                        resource="merged_timeline",
                        extra_details=extra_details,
                        handle=handle,
                        expected_sha256=effective_digest,
                    )
                    payload: dict[str, Any] = {
                        "project_id": project_id,
                        "active_run_number": bound_run,
                        "volume_id": volume_id,
                        "language": effective_lang,
                        "filename": safe_path.name,
                        "audio_revision": rev,
                        "duration_ms": duration_ms,
                        "peaks": peaks,
                        "timing_available": False,
                        "cues": [],
                        "chapter_ids": ordered_chapter_ids,
                    }
                    if decode_error:
                        payload["decode_error"] = decode_error
                    return payload
                finally:
                    if handle is not None:
                        handle.close()
        except WebServiceError:
            raise
        except (OSError, sqlite3.Error, ValueError) as exc:
            raise WebServiceError(
                t("Không đọc được timeline âm thanh ghép: {detail}", detail=exc),
                status=400,
                code="timeline_error",
            ) from exc

    def get_previous_merged_audio_timeline(
        self,
        project_id: str,
        *,
        volume_id: int | None = None,
        language: str | None = None,
        expected_run_number: int | None = None,
        expected_audio_revision: str | None = None,
    ) -> dict[str, Any]:
        """Return waveform/timeline for the retained previous merged export (previous-only)."""
        validated_lang = self._bridge.validate_optional_media_language(language)
        validated_run, validated_rev = self._bridge.validate_media_pins(
            expected_run_number, expected_audio_revision
        )
        root = self._bridge.resolve_project_root(project_id)
        extra_details: dict[str, Any] = {"volume_id": volume_id}
        if validated_lang is not None:
            extra_details["language"] = validated_lang
        try:
            with self._bridge.project_read_lease(root):
                active_run_number = self._bridge.assert_media_active_run(
                    root,
                    expected_run_number=validated_run,
                    resource="previous_merged_timeline",
                    extra_details=extra_details,
                )
                handle: BinaryIO | None = None
                try:
                    with self._bridge.readonly_project(project_id, root) as project:
                        bound_run = self._bridge.assert_project_bound_run(
                            root,
                            project,
                            active_run_number=active_run_number,
                            expected_run_number=validated_run,
                            resource="previous_merged_timeline",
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
                        current_merged = self._bridge.resolve_current_merged_audio(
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
                        safe_path = self._bridge.ensure_media_path_within(project, resolved_prev.path)
                        ordered_chapter_ids = [cid for cid, _ in resolved_prev.receipt.chapters]
                        logical_filename = resolved_prev.receipt.filename
                        handle, f_stat, rev, effective_digest = (
                            self._bridge.open_verified_previous_audio_handle(
                                root=root,
                                safe_path=safe_path,
                                project_run_number=bound_run,
                                language=effective_lang,
                                scope=resolved_prev.receipt.scope,
                                logical_filename=logical_filename,
                                expected_file_size=resolved_prev.file_size,
                                expected_file_mtime_ns=resolved_prev.file_mtime_ns,
                                expected_sha256=resolved_prev.sha256,
                                expected_run_number=validated_run,
                                expected_audio_revision=validated_rev,
                                resource="previous_merged_timeline",
                                extra_details=extra_details,
                            )
                        )
                        effective_fp = (
                            f"{effective_lang}:previous:{resolved_prev.receipt.scope}:"
                            f"{logical_filename}:{effective_digest}"
                        )

                    duration_ms, peaks, decode_error = self._decode_peaks_verified(
                        root=root,
                        safe_path=safe_path,
                        f_stat=f_stat,
                        bound_run_number=bound_run,
                        fingerprint=effective_fp,
                        rev=rev,
                        expected_run_number=validated_run,
                        expected_audio_revision=validated_rev,
                        resource="previous_merged_timeline",
                        extra_details=extra_details,
                        handle=handle,
                        expected_sha256=effective_digest,
                    )
                    payload: dict[str, Any] = {
                        "project_id": project_id,
                        "active_run_number": bound_run,
                        "volume_id": volume_id,
                        "language": effective_lang,
                        "previous_export": True,
                        "filename": logical_filename,
                        "audio_revision": rev,
                        "duration_ms": duration_ms,
                        "peaks": peaks,
                        "timing_available": False,
                        "cues": [],
                        "chapter_ids": ordered_chapter_ids,
                    }
                    if decode_error:
                        payload["decode_error"] = decode_error
                    return payload
                finally:
                    if handle is not None:
                        handle.close()
        except WebServiceError:
            raise
        except (OSError, sqlite3.Error, ValueError) as exc:
            raise WebServiceError(
                t("Không đọc được timeline bản xuất trước: {detail}", detail=exc),
                status=400,
                code="timeline_error",
            ) from exc

    # ------------------------------------------------------------------
    # Active Voices panel & mutations
    # ------------------------------------------------------------------

    def _build_voices_snapshot(
        self,
        project: Project,
        *,
        active_run_number: int,
        volume_id: int | None,
        target_lang: str,
        engine: str,
        reading_language: str | None = None,
    ) -> dict[str, Any]:
        eff_reading_lang = reading_language or (
            project.setting("source_language", "en") if target_lang == "original" else target_lang
        ) or TARGET
        tts_cfg: TtsConfig | None = None
        tts_identity = ""
        tts_error = ""
        try:
            ctx_for_tts = resolve_edition_context(
                project,
                target_lang,
                require_existing=False,
                allow_original=True,
                volume_id=volume_id,
            )
            tts_cfg = resolve_edition_tts_config(
                self.service,
                project,
                ctx_for_tts,
                installed_tts_fn=self._bridge.installed_tts_fn,
            )
            tts_identity = model_identity(tts_cfg)
        except (WebServiceError, ValueError, OSError) as exc:
            tts_error = localize_known_core_error(str(exc))

        eff_engine = tts_cfg.engine if tts_cfg is not None else engine

        catalog_loaded = False
        base_voices: list[Voice] = []
        if tts_cfg is not None:
            try:
                cached = _resolve_studio_voice_catalog(
                    tts_cfg,
                    eff_reading_lang,
                    cache_path=self.service.voice_cache_path,
                )
            except (ValueError, OSError):
                cached = None
            if cached is not None:
                catalog_loaded = True
                base_voices = [
                    v for v in _base_voices(cached) if v.supports_language(eff_reading_lang)
                ]
        else:
            try:
                _, discovered = self.service.discover_engine_voices(
                    engine=eff_engine,
                    language=eff_reading_lang,
                )
            except (WebServiceError, ValueError, OSError):
                discovered = []
            if discovered:
                catalog_loaded = True
                base_voices = [
                    v for v in _base_voices(discovered) if v.supports_language(eff_reading_lang)
                ]

        valid_ids = {v.id for v in base_voices}
        voice_labels = {v.id: v.label for v in base_voices}
        voices_by_id = {v.id: v for v in base_voices}
        omni_all_by_id: dict[str, Voice] | None = None
        if eff_engine == "omnivoice":
            omni_dir = tts_cfg.voice_dir if tts_cfg is not None else self.service.omni_voice_dir
            omni_all_by_id = {
                v.id: v for v in _base_voices(read_omni_voice_catalog(omni_dir, language=None))
            }

        allowed: set[str] | None = None
        share_voices = False
        policy_error = ""
        try:
            allowed, share_voices = voice_policy(project, eff_engine, eff_reading_lang)
        except ValueError as exc:
            policy_error = localize_known_core_error(str(exc))

        roles_map = voice_roles(project, volume_id)
        assignments = project.voice_assignments(target_lang, eff_engine)

        char_rows = _read_character_rows(project)
        char_info = {cid: (name, traits, gender) for cid, _pub, name, gender, traits in char_rows}
        system_labels = {
            role: char_registry.SYSTEM_ROLES[sid]
            for sid, role in char_registry.SYSTEM_TO_ROLE.items()
        }
        ordered_role_keys: list[str] = list(roles_map.keys())
        for assigned_role in assignments:
            if assigned_role not in roles_map:
                ordered_role_keys.append(assigned_role)

        included_ids = {c.id for c in included_chapters(project.chapters(), None)}
        role_items: list[dict[str, Any]] = []
        for role_key in ordered_role_keys:
            traits = ""
            gender = "unknown"
            if role_key.startswith("character:") and role_key[10:].isdigit():
                cid = int(role_key[10:])
                info = char_info.get(cid)
                label = roles_map.get(role_key) or (info[0] if info is not None else role_key)
                if info is not None:
                    traits = info[1]
                    gender = info[2]
            elif role_key in system_labels:
                label = system_role_label(role_key)
            elif role_key in roles_map:
                label = roles_map[role_key]
            else:
                label = role_key

            assigned = assignments.get(role_key)
            model_id = assigned[0] if assigned is not None else ""
            voice_id = assigned[1] if assigned is not None else ""
            locked = assigned[2] if assigned is not None else False
            model_matches = bool(tts_identity and model_id == tts_identity)
            valid_in_catalog = bool(voice_id and catalog_loaded and voice_id in valid_ids and model_matches)
            matched_voice = voices_by_id.get(voice_id) if voice_id else None
            mismatched_omni = (
                omni_all_by_id.get(voice_id)
                if (omni_all_by_id is not None and voice_id and not valid_in_catalog)
                else None
            )
            in_whitelist = True if (allowed is None or not voice_id) else (voice_id in allowed)
            affected_chapters = sorted(project.chapters_for_voice_role(role_key) & included_ids)
            if tts_cfg is None:
                preview_mode = "unavailable"
                preview_reason = tts_error or t("Bộ giọng đọc cục bộ chưa sẵn sàng.")
            elif not voice_id:
                preview_mode = "unavailable"
                preview_reason = t("Vai này chưa được gán giọng đọc.")
            elif not model_matches:
                preview_mode = "unavailable"
                preview_reason = t("Giọng đã gán thuộc mô hình bộ đọc khác với mô hình hiện hành.")
            elif (
                mismatched_omni is not None
                and not mismatched_omni.supports_language(eff_reading_lang)
            ):
                preview_mode = "unavailable"
                preview_reason = t("Giọng đã gán không còn hỗ trợ ngôn ngữ của bản sách này.")
            elif catalog_loaded and not valid_in_catalog:
                preview_mode = "unavailable"
                preview_reason = t("Giọng đã gán không có trong danh mục giọng hiện hành.")
            elif matched_voice is not None and matched_voice.preview is not None:
                preview_mode = "sample"
                preview_reason = ""
            elif eff_engine == "omnivoice" and not catalog_loaded:
                preview_mode = "unavailable"
                preview_reason = t("Chưa tìm thấy mẫu giọng OmniVoice trong thư mục giọng cục bộ.")
            else:
                preview_mode = "synthesize"
                preview_reason = ""
            resolved_voice_label = voice_labels.get(voice_id) or (
                mismatched_omni.label if mismatched_omni is not None else voice_id
            )
            role_items.append(
                {
                    "role": role_key,
                    "label": label,
                    "traits": traits,
                    "gender": gender,
                    "in_scope": role_key in roles_map,
                    "voice_id": voice_id,
                    "voice_label": resolved_voice_label,
                    "model_matches": model_matches,
                    "locked": locked,
                    "assigned": bool(voice_id),
                    "valid_in_catalog": valid_in_catalog,
                    "in_whitelist": in_whitelist,
                    "affected_chapter_count": len(affected_chapters),
                    "affected_chapter_ids": affected_chapters,
                    "preview_mode": preview_mode,
                    "preview_reason": preview_reason,
                }
            )

        voice_revision = _compute_voice_revision(
            project,
            active_run_number,
            target_lang,
            eff_engine,
            reading_language=eff_reading_lang,
        )
        tts_install = self.service.get_tts_install_status(
            engine=eff_engine,
            target_language=eff_reading_lang,
        )
        catalog_voice_dicts = [
            _safe_voice_dict(
                voice,
                include_supported_languages=(eff_engine == "omnivoice"),
            )
            for voice in base_voices
        ]

        single_voice = read_single_voice_setting(project, target_lang, eff_engine)
        return {
            "engine": eff_engine,
            "language": target_lang,
            "target_language": target_lang,
            "reading_language": eff_reading_lang,
            "single_voice": single_voice,
            "single_voice_supported": True,
            "voice_revision": voice_revision,
            "tts_ready": tts_cfg is not None,
            "tts_error": tts_error,
            "tts_install": tts_install,
            "model_identity": tts_identity,
            "catalog_loaded": catalog_loaded,
            "catalog_count": len(base_voices),
            "catalog_voices": catalog_voice_dicts,
            "roles": role_items,
            "whitelist": sorted(allowed) if allowed is not None else None,
            "allow_all_voices": allowed is None,
            "share_voices": share_voices,
            "policy_error": policy_error,
            "uncertain_voice": has_uncertain_voice(project, target_lang, volume_id),
        }

    def get_voices_panel(
        self,
        project_id: str,
        *,
        volume_id: int | None = None,
        use_saved_volume: bool = True,
        language: str | None = None,
    ) -> dict[str, Any]:
        root = self._bridge.resolve_project_root(project_id)
        try:
            with self._bridge.project_read_lease(root):
                active_run_number, _ = read_project_runs(root)
                with self._bridge.readonly_project(project_id, root) as project:
                    selected_volume = _select_volume(project, volume_id, use_saved_volume=use_saved_volume)
                    ctx = resolve_edition_context(
                        project,
                        language,
                        require_existing=False,
                        allow_original=True,
                        volume_id=selected_volume,
                    )
                    fallback_engine, _, _ = self.service.resolve_edition_tts(
                        ctx.reading_language,
                        project=project,
                        voice_version=ctx.version,
                    )
                    voices = self._build_voices_snapshot(
                        project,
                        active_run_number=active_run_number,
                        volume_id=selected_volume,
                        target_lang=ctx.version,
                        engine=fallback_engine,
                        reading_language=ctx.reading_language,
                    )
                    return {
                        "project_id": project_id,
                        "active_run_number": active_run_number,
                        "selected_volume_id": selected_volume,
                        **voices,
                    }
        except WebServiceError:
            raise
        except (OSError, sqlite3.Error, ValueError) as exc:
            raise WebServiceError(
                t("Không đọc được cấu hình giọng đọc: {detail}", detail=exc),
                status=400,
                code="voices_read_error",
            ) from exc

    def refresh_voice_catalog(
        self,
        project_id: str,
        *,
        expected_run_number: int,
        volume_id: int | None = None,
        language: str | None = None,
    ) -> dict[str, Any]:
        root = self._bridge.resolve_project_root(project_id)
        resolved_lang: str | None = language
        with self._bridge.exclusive_write(project_id):
            project = self._bridge.open_writable_project(root)
            try:
                _assert_expected_run(project, expected_run_number)
                ctx = resolve_edition_context(
                    project,
                    language,
                    require_existing=False,
                    allow_original=True,
                    volume_id=volume_id,
                )
                resolved_lang = ctx.version
                reading_lang = ctx.reading_language
                try:
                    tts_cfg = resolve_edition_tts_config(
                        self.service,
                        project,
                        ctx,
                        installed_tts_fn=self._bridge.installed_tts_fn,
                        allow_custom_catalog_fallback=(
                            self._load_catalog_fn is not _default_catalog_loader
                        ),
                    )
                except (WebServiceError, ValueError, OSError) as exc:
                    if isinstance(exc, WebServiceError):
                        raise
                    raise WebServiceError(
                        t(
                            "Cấu hình bộ giọng đọc chưa hợp lệ: {detail}",
                            detail=localize_known_core_error(str(exc)),
                        ),
                        status=422,
                        code="invalid_tts_config",
                    ) from exc
                if self.service.is_tts_install_active(tts_cfg.engine):
                    raise WebServiceError(
                        t("Đang cài đặt bộ đọc cục bộ. Hãy đợi cài đặt hoàn tất trước khi nạp danh mục giọng."),
                        status=409,
                        code="tts_install_in_progress",
                    )
                try:
                    if self._load_catalog_fn is _default_catalog_loader:
                        voices = _default_catalog_loader(
                            tts_cfg,
                            reading_lang,
                            cache_path=self.service.voice_cache_path,
                        )
                    else:
                        voices = self._load_catalog_fn(tts_cfg, reading_lang)
                    save_cached_voices(self.service.voice_cache_path, tts_cfg, reading_lang, voices)
                except Exception as exc:  # noqa: BLE001
                    raise WebServiceError(
                        t("Không nạp được danh mục giọng đọc cục bộ: {detail}", detail=exc),
                        status=500,
                        code="catalog_load_failed",
                    ) from exc
            finally:
                project.close()
        return self.get_voices_panel(
            project_id,
            volume_id=volume_id,
            use_saved_volume=False,
            language=resolved_lang,
        )

    def set_role_voice(
        self,
        project_id: str,
        *,
        role: str,
        voice_id: str,
        locked: bool,
        expected_run_number: int,
        voice_revision: str | None = None,
        volume_id: int | None = None,
        language: str | None = None,
    ) -> dict[str, Any]:
        clean_role = role.strip()
        clean_voice = voice_id.strip()
        if not clean_role:
            raise WebServiceError(t("Thiếu vai đọc cần gán giọng."), status=400, code="invalid_role")
        if not clean_voice:
            raise WebServiceError(
                t("Chọn một giọng thật từ danh mục trước khi lưu."), status=400, code="invalid_voice"
            )

        root = self._bridge.resolve_project_root(project_id)
        resolved_lang: str | None = language
        with self._bridge.exclusive_write(project_id):
            project = self._bridge.open_writable_project(root)
            try:
                active_run = _assert_expected_run(project, expected_run_number)
                ctx = resolve_edition_context(
                    project,
                    language,
                    require_existing=False,
                    allow_original=True,
                    volume_id=volume_id,
                )
                target_lang = ctx.version
                resolved_lang = target_lang
                reading_lang = ctx.reading_language
                try:
                    tts_cfg = resolve_edition_tts_config(
                        self.service,
                        project,
                        ctx,
                        installed_tts_fn=self._bridge.installed_tts_fn,
                    )
                    identity = model_identity(tts_cfg)
                except (WebServiceError, ValueError, OSError) as exc:
                    if isinstance(exc, WebServiceError):
                        raise
                    raise WebServiceError(
                        t(
                            "Cấu hình bộ giọng đọc chưa hợp lệ: {detail}",
                            detail=localize_known_core_error(str(exc)),
                        ),
                        status=422,
                        code="invalid_tts_config",
                    ) from exc

                actual_rev = _compute_voice_revision(
                    project,
                    active_run,
                    target_lang,
                    tts_cfg.engine,
                    reading_language=reading_lang,
                )
                if voice_revision is not None and voice_revision != actual_rev:
                    raise WebServiceError(
                        t("Danh sách gán giọng đã thay đổi ở thao tác khác. Hãy tải lại trước khi lưu."),
                        status=409,
                        code="stale_revision",
                        details={
                            "resource": "voices",
                            "language": target_lang,
                            "current_revision": actual_rev,
                            "expected_revision": voice_revision,
                        },
                    )

                guard = self._bridge.omni_voices_guard() if tts_cfg.engine == "omnivoice" else nullcontext()
                with guard:
                    cached = _resolve_studio_voice_catalog(
                        tts_cfg,
                        reading_lang,
                        cache_path=self.service.voice_cache_path,
                    )
                    if cached is None:
                        raise WebServiceError(
                            t(
                                "Chưa nạp danh mục giọng đọc cho model hiện tại. Hãy bấm 'Nạp danh mục giọng' trước khi đổi giọng."
                            ),
                            status=409,
                            code="catalog_not_loaded",
                        )
                    _resolve_eligible_voice_entry(
                        cached,
                        clean_voice,
                        reading_lang,
                        tts_cfg=tts_cfg,
                        not_found_message=t(
                            "Không thể lưu mã giọng không có trong danh mục giọng đang nạp."
                        ),
                        mismatch_message=t(
                            "Giọng đọc này không hỗ trợ ngôn ngữ của bản sách đang chọn."
                        ),
                        not_found_status=400,
                        mismatch_status=400,
                    )

                    try:
                        allowed, share = voice_policy(project, tts_cfg.engine, reading_lang)
                    except ValueError as exc:
                        raise WebServiceError(
                            localize_known_core_error(str(exc)),
                            status=400,
                            code="invalid_voice_policy",
                        ) from exc

                    saved = project.voice_assignments(target_lang, tts_cfg.engine)
                    previous = saved.get(clean_role)
                    previous_voice = previous[1] if previous is not None else ""
                    previous_model = previous[0] if previous is not None else ""

                    voice_changed = (previous_model, previous_voice) != (identity, clean_voice)

                    if clean_voice != previous_voice:
                        if allowed is not None and clean_voice not in allowed:
                            raise WebServiceError(
                                t("Giọng này không nằm trong danh sách cho phép (whitelist) đã lưu."),
                                status=400,
                                code="voice_not_whitelisted",
                            )
                        duplicate = any(
                            other_role != clean_role and assigned[1] == clean_voice
                            for other_role, assigned in saved.items()
                        )
                        if duplicate and not share:
                            raise WebServiceError(
                                t(
                                    "Giọng này đã được gán cho vai khác. Bật 'Cho phép dùng chung giọng' nếu muốn dùng chung."
                                ),
                                status=409,
                                code="voice_already_assigned",
                            )

                    included_ids = {c.id for c in included_chapters(project.chapters(), None)}
                    affected_chapter_ids = (
                        sorted(project.chapters_for_voice_role(clean_role) & included_ids) if voice_changed else []
                    )
                    if voice_changed:
                        for cid in affected_chapter_ids:
                            archive_chapter_exports_best_effort(
                                project, cid, target_lang, reason="voice_changed"
                            )

                    try:
                        with project.script_transaction():
                            project.set_voice(target_lang, clean_role, identity, clean_voice, bool(locked))
                            register_audio_edition(project, target_lang)
                    except ValueError as exc:
                        raise WebServiceError(
                            localize_known_core_error(str(exc)), status=400, code="invalid_role"
                        ) from exc

                    if voice_changed:
                        for cid in affected_chapter_ids:
                            project.invalidate_audio_exports(cid, target_lang)
                        single_cfg = read_single_voice_setting(project, target_lang, tts_cfg.engine)
                        if single_cfg["enabled"] and single_cfg["voice_id"] != clean_voice:
                            clear_single_voice_setting(project, target_lang, tts_cfg.engine)
            finally:
                project.close()

        return {
            "language": resolved_lang,
            "voice_changed": voice_changed,
            "affected_chapter_ids": affected_chapter_ids,
            "voices": self.get_voices_panel(
                project_id,
                volume_id=volume_id,
                use_saved_volume=False,
                language=resolved_lang,
            ),
        }

    def update_voice_policy(
        self,
        project_id: str,
        *,
        allow_all: bool,
        voice_ids: list[str] | None,
        share: bool,
        expected_run_number: int,
        voice_revision: str | None = None,
        volume_id: int | None = None,
        language: str | None = None,
    ) -> dict[str, Any]:
        root = self._bridge.resolve_project_root(project_id)
        resolved_lang: str | None = language
        with self._bridge.exclusive_write(project_id):
            project = self._bridge.open_writable_project(root)
            try:
                active_run = _assert_expected_run(project, expected_run_number)
                ctx = resolve_edition_context(
                    project,
                    language,
                    require_existing=False,
                    allow_original=True,
                    volume_id=volume_id,
                )
                target_lang = ctx.version
                resolved_lang = target_lang
                reading_lang = ctx.reading_language
                try:
                    tts_cfg = resolve_edition_tts_config(
                        self.service,
                        project,
                        ctx,
                        installed_tts_fn=self._bridge.installed_tts_fn,
                        allow_custom_catalog_fallback=(
                            self._load_catalog_fn is not _default_catalog_loader
                        ),
                    )
                except (WebServiceError, ValueError, OSError) as exc:
                    if isinstance(exc, WebServiceError):
                        raise
                    raise WebServiceError(
                        t(
                            "Cấu hình bộ giọng đọc chưa hợp lệ: {detail}",
                            detail=localize_known_core_error(str(exc)),
                        ),
                        status=422,
                        code="invalid_tts_config",
                    ) from exc

                actual_rev = _compute_voice_revision(
                    project,
                    active_run,
                    target_lang,
                    tts_cfg.engine,
                    reading_language=reading_lang,
                )
                if voice_revision is not None and voice_revision != actual_rev:
                    raise WebServiceError(
                        t("Chính sách giọng đọc đã thay đổi ở thao tác khác. Hãy tải lại trước khi lưu."),
                        status=409,
                        code="stale_revision",
                        details={
                            "resource": "voices",
                            "language": target_lang,
                            "current_revision": actual_rev,
                            "expected_revision": voice_revision,
                        },
                    )

                scope = f"{tts_cfg.engine}:{reading_lang}"
                if allow_all:
                    with project.script_transaction():
                        project.db.executemany(
                            "INSERT INTO settings(name,value) VALUES (?,?) "
                            "ON CONFLICT(name) DO UPDATE SET value=excluded.value",
                            [
                                (f"voice_whitelist:{scope}", ""),
                                (f"voice_share:{scope}", "1" if share else "0"),
                            ],
                        )
                        clear_single_voice_setting(project, target_lang, tts_cfg.engine)
                else:
                    if not isinstance(voice_ids, list):
                        raise WebServiceError(
                            t("Danh sách whitelist giọng đọc không hợp lệ."),
                            status=400,
                            code="invalid_voice_policy",
                        )
                    cleaned = [v.strip() for v in voice_ids if v.strip()]
                    if len(cleaned) != len(voice_ids) or len(set(cleaned)) != len(cleaned):
                        raise WebServiceError(
                            t("Danh sách giọng phải chứa các mã hợp lệ, không rỗng và không trùng lặp."),
                            status=400,
                            code="invalid_voice_policy",
                        )
                    guard = self._bridge.omni_voices_guard() if tts_cfg.engine == "omnivoice" else nullcontext()
                    with guard:
                        cached = _resolve_studio_voice_catalog(
                            tts_cfg,
                            reading_lang,
                            cache_path=self.service.voice_cache_path,
                        )
                        if cached is None:
                            raise WebServiceError(
                                t("Cần nạp danh mục giọng trước khi lưu danh sách giọng cho phép (whitelist)."),
                                status=409,
                                code="catalog_not_loaded",
                            )
                        base_list = [
                            v for v in _base_voices(cached) if v.supports_language(reading_lang)
                        ]
                        voices_by_id = {v.id: v for v in base_list}
                        unknown = [vid for vid in cleaned if vid not in voices_by_id]
                        if unknown:
                            for vid in unknown:
                                _resolve_eligible_voice_entry(
                                    cached,
                                    vid,
                                    reading_lang,
                                    tts_cfg=tts_cfg,
                                    not_found_message=t(
                                        "Có mã giọng không thuộc danh mục hiện hành trong whitelist."
                                    ),
                                    mismatch_message=t(
                                        "Giọng đọc này không hỗ trợ ngôn ngữ của bản sách đang chọn."
                                    ),
                                    not_found_status=400,
                                    mismatch_status=400,
                                )
                        try:
                            save_voice_policy(project, tts_cfg.engine, reading_lang, cleaned, bool(share))
                        except ValueError as exc:
                            raise WebServiceError(
                                localize_known_core_error(str(exc)),
                                status=400,
                                code="invalid_voice_policy",
                            ) from exc
                        single_cfg = read_single_voice_setting(project, target_lang, tts_cfg.engine)
                        if single_cfg["enabled"] and (
                            not share or len(cleaned) != 1 or cleaned[0] != single_cfg["voice_id"]
                        ):
                            clear_single_voice_setting(project, target_lang, tts_cfg.engine)
            finally:
                project.close()

        return self.get_voices_panel(
            project_id,
            volume_id=volume_id,
            use_saved_volume=False,
            language=resolved_lang,
        )

    def apply_single_voice(
        self,
        project_id: str,
        *,
        language: str,
        voice_id: str,
        confirm: bool,
        expected_run_number: int,
        expected_revision: str | None = None,
        volume_id: int | None = None,
    ) -> dict[str, Any]:
        """Apply one eligible voice consistently to all book roles and future chapters for one edition."""
        clean_voice = voice_id.strip()
        if not clean_voice:
            raise WebServiceError(
                t("Chọn một giọng đọc hợp lệ để áp dụng cho cả cuốn."),
                status=400,
                code="invalid_voice",
            )
        validated_run = _require_pos_int(
            expected_run_number,
            field="expected_run",
            message=t("Thiếu mã phiên bản hiện hành (expected_run_number). Hãy tải lại dự án trước khi thao tác."),
        )

        root = self._bridge.resolve_project_root(project_id)
        with self._bridge.exclusive_write(project_id):
            project = self._bridge.open_writable_project(root)
            try:
                active_run = _assert_expected_run(project, validated_run)
                ctx = resolve_edition_context(
                    project,
                    language,
                    require_existing=False,
                    allow_original=True,
                    volume_id=volume_id,
                )
                target_lang = ctx.version
                reading_lang = ctx.reading_language

                try:
                    tts_cfg = resolve_edition_tts_config(
                        self.service,
                        project,
                        ctx,
                        installed_tts_fn=self._bridge.installed_tts_fn,
                    )
                    identity = model_identity(tts_cfg)
                except (WebServiceError, ValueError, OSError) as exc:
                    if isinstance(exc, WebServiceError):
                        raise
                    raise WebServiceError(
                        t(
                            "Cấu hình bộ giọng đọc chưa hợp lệ: {detail}",
                            detail=localize_known_core_error(str(exc)),
                        ),
                        status=422,
                        code="invalid_tts_config",
                    ) from exc

                if self.service.is_tts_install_active(tts_cfg.engine):
                    raise WebServiceError(
                        t("Đang cài đặt bộ đọc cục bộ. Hãy đợi cài đặt hoàn tất trước khi đổi giọng."),
                        status=409,
                        code="tts_install_in_progress",
                    )

                actual_rev = _compute_voice_revision(
                    project,
                    active_run,
                    target_lang,
                    tts_cfg.engine,
                    reading_language=reading_lang,
                )
                if expected_revision is not None and expected_revision != actual_rev:
                    raise WebServiceError(
                        t("Danh sách gán giọng đã thay đổi ở thao tác khác. Hãy tải lại trước khi áp dụng một giọng."),
                        status=409,
                        code="stale_revision",
                        details={
                            "resource": "voices",
                            "language": target_lang,
                            "current_revision": actual_rev,
                            "expected_revision": expected_revision,
                        },
                    )

                guard = self._bridge.omni_voices_guard() if tts_cfg.engine == "omnivoice" else nullcontext()
                with guard:
                    cached = _resolve_studio_voice_catalog(
                        tts_cfg,
                        reading_lang,
                        cache_path=self.service.voice_cache_path,
                    )
                    if cached is None:
                        raise WebServiceError(
                            t(
                                "Chưa nạp danh mục giọng đọc cho model hiện tại. Hãy bấm 'Nạp danh mục giọng' trước."
                            ),
                            status=409,
                            code="catalog_not_loaded",
                        )
                    voice_entry = _resolve_eligible_voice_entry(
                        cached,
                        clean_voice,
                        reading_lang,
                        tts_cfg=tts_cfg,
                        not_found_message=t(
                            "Giọng đọc không tồn tại trong danh mục giọng hiện hành cho ngôn ngữ này."
                        ),
                        mismatch_message=t(
                            "Giọng đọc này không tương thích với ngôn ngữ của bản sách đang chọn."
                        ),
                        not_found_status=400,
                        mismatch_status=400,
                    )

                    saved = project.voice_assignments(target_lang, tts_cfg.engine)
                    try:
                        existing_allowed, _existing_share = voice_policy(project, tts_cfg.engine, reading_lang)
                    except ValueError:
                        existing_allowed = None

                    all_roles = collect_all_book_voice_roles(project, target_lang, tts_cfg.engine)
                    overwritten_roles = sorted(
                        role_key
                        for role_key, (m_id, v_id, _lk) in saved.items()
                        if (m_id, v_id) != (identity, clean_voice)
                    )
                    overwrites_policy = existing_allowed is not None and existing_allowed != {clean_voice}

                    included_ids = {c.id for c in included_chapters(project.chapters(), None)}
                    changed_roles = [
                        r
                        for r in all_roles
                        if r not in saved or (saved[r][0], saved[r][1]) != (identity, clean_voice)
                    ]
                    affected_set: set[int] = set()
                    for r in changed_roles:
                        affected_set.update(project.chapters_for_voice_role(r) & included_ids)
                    affected_chapter_ids = sorted(affected_set)

                    if (overwritten_roles or overwrites_policy) and not confirm:
                        raise WebServiceError(
                            t(
                                "Bản sách này đã có giọng được phân công trước đó. "
                                "Cần xác nhận rõ (confirm=true) trước khi ghi đè sang chế độ dùng một giọng cho cả cuốn."
                            ),
                            status=409,
                            code="confirmation_required",
                            details={
                                "confirmation_required": True,
                                "language": target_lang,
                                "voice_id": clean_voice,
                                "overwritten_roles": overwritten_roles,
                                "overwritten_count": len(overwritten_roles),
                                "overwrites_policy": overwrites_policy,
                                "affected_chapter_ids": affected_chapter_ids,
                                "voice_revision": actual_rev,
                            },
                        )

                    for cid in affected_chapter_ids:
                        archive_chapter_exports_best_effort(
                            project, cid, target_lang, reason="single_voice_applied"
                        )

                    with project.script_transaction():
                        for role_key in all_roles:
                            project.set_voice(target_lang, role_key, identity, clean_voice, True)
                        save_voice_policy(project, tts_cfg.engine, reading_lang, [clean_voice], True)
                        write_single_voice_setting(
                            project,
                            target_lang,
                            tts_cfg.engine,
                            enabled=True,
                            voice_id=clean_voice,
                            model=identity,
                            reading_language=reading_lang,
                        )
                        for cid in affected_chapter_ids:
                            project.invalidate_audio_exports(cid, target_lang)

                    voice_label = voice_entry.label
            finally:
                project.close()

        return {
            "project_id": project_id,
            "active_run_number": active_run,
            "language": target_lang,
            "reading_language": reading_lang,
            "engine": tts_cfg.engine,
            "model_identity": identity,
            "voice_id": clean_voice,
            "voice_label": voice_label,
            "single_voice": True,
            "applied_roles": all_roles,
            "overwritten_roles": overwritten_roles,
            "affected_chapter_ids": affected_chapter_ids,
            "voices": self.get_voices_panel(
                project_id,
                volume_id=volume_id,
                use_saved_volume=False,
                language=target_lang,
            ),
        }

    # ------------------------------------------------------------------
    # Read-only Local Voice Preview (sample .preview or local synthesis)
    # ------------------------------------------------------------------

    def _evict_expired_preview_tokens_locked(self, now: float) -> None:
        expired = [tok for tok, entry in self._preview_tokens.items() if entry.expires_at <= now]
        for tok in expired:
            self._preview_tokens.pop(tok, None)

    def invalidate_omni_voice_previews(self, voice_id: str | None = None) -> None:
        """Evict cached OmniVoice preview tokens and synthesized audio for one (or all) OmniVoice preset(s)."""
        with self._preview_lock:
            stale_tokens = [
                tok
                for tok, entry in self._preview_tokens.items()
                if entry.engine == "omnivoice"
                and (
                    voice_id is None
                    or entry.voice_id == voice_id
                    or entry.base_voice_id == voice_id
                )
            ]
            for tok in stale_tokens:
                self._preview_tokens.pop(tok, None)

            stale_synth_keys = [
                key
                for key in self._preview_synth_cache
                if key[1] == "omnivoice"
                and (
                    voice_id is None
                    or key[2] == voice_id
                    or key[2].startswith(f"{voice_id}:")
                )
            ]
            for key in stale_synth_keys:
                evicted = self._preview_synth_cache.pop(key, None)
                if evicted is not None:
                    self._preview_synth_cache_bytes = max(0, self._preview_synth_cache_bytes - len(evicted[0]))

    def _register_preview_token(
        self,
        *,
        scope: Literal["project", "global"] = "project",
        project_id: str | None = None,
        content_type: str,
        data: bytes | None = None,
        file_path: Path | None = None,
        tts_cfg: TtsConfig | None = None,
        trusted_roots: tuple[Path, ...] = (),
        engine: str = "",
        voice_id: str = "",
        base_voice_id: str = "",
    ) -> str:
        if scope == "project" and not project_id:
            raise ValueError("Project preview token requires a non-empty project_id")
        if scope == "global" and project_id is not None:
            raise ValueError("Global preview token must not bind a project_id")
        effective_roots = trusted_roots or (_trusted_preview_roots(tts_cfg) if tts_cfg is not None else ())
        effective_engine = engine or (tts_cfg.engine if tts_cfg is not None else "")
        now = monotonic()
        token = secrets.token_urlsafe(24)
        entry = _VoicePreviewTokenEntry(
            scope=scope,
            project_id=project_id,
            content_type=content_type,
            expires_at=now + _VOICE_PREVIEW_TOKEN_TTL_SECONDS,
            data=data,
            file_path=file_path,
            trusted_roots=effective_roots,
            engine=effective_engine,
            voice_id=voice_id,
            base_voice_id=base_voice_id,
        )
        with self._preview_lock:
            self._evict_expired_preview_tokens_locked(now)
            self._preview_tokens[token] = entry
            self._preview_tokens.move_to_end(token)
            while len(self._preview_tokens) > _VOICE_PREVIEW_TOKEN_CACHE_MAX:
                self._preview_tokens.popitem(last=False)
        return token

    def _synthesize_preview_cached(
        self,
        tts_cfg: TtsConfig,
        tts_identity: str,
        voice_id: str,
        language: str,
        sample_text: str,
        *,
        voice_revision: str = "",
        allow_variants: bool = False,
    ) -> tuple[bytes, str, bool]:
        """Run bounded single-flight local synthesis with LRU audio caching and busy guards."""
        cache_key = (tts_identity, tts_cfg.engine, voice_id, language, sample_text, voice_revision)
        cached_audio = self._get_cached_synth_preview(cache_key)
        if cached_audio is not None:
            return cached_audio[0], cached_audio[1], True

        with self._bridge.lock:
            synth_job_active = any(
                bool(getattr(job, "active", False)) and getattr(job, "phase", None) == "synthesize_audio"
                for job in self._bridge.jobs.values()
            )
        if synth_job_active:
            raise WebServiceError(
                t(
                    "Đang có tác vụ tạo audio cục bộ chạy nền. Vui lòng đợi hoàn tất hoặc tạm dừng rồi thử nghe mẫu lại."
                ),
                status=409,
                code="preview_busy",
            )
        if not self._preview_synth_sem.acquire(blocking=False):
            raise WebServiceError(
                t("Đang tạo mẫu giọng đọc khác trên máy. Vui lòng đợi giây lát rồi thử lại."),
                status=429,
                code="preview_busy",
            )
        try:
            cached_audio = self._get_cached_synth_preview(cache_key)
            if cached_audio is not None:
                return cached_audio[0], cached_audio[1], True
            try:
                if allow_variants and self._synthesize_preview_fn is _default_synthesize_preview:
                    audio_bytes, content_type = _default_synthesize_preview(
                        tts_cfg,
                        voice_id,
                        language,
                        sample_text,
                        allow_variants=True,
                    )
                else:
                    audio_bytes, content_type = self._synthesize_preview_fn(
                        tts_cfg,
                        voice_id,
                        language,
                        sample_text,
                    )
            except WebServiceError:
                raise
            except LookupError as exc:
                raise WebServiceError(
                    localize_known_core_error(str(exc)),
                    status=404,
                    code="voice_not_in_catalog",
                ) from exc
            except TimeoutError as exc:
                raise WebServiceError(
                    t("Bộ đọc cục bộ phản hồi quá chậm khi tạo mẫu nghe thử. Bạn có thể bấm Thử lại."),
                    status=504,
                    code="preview_timeout",
                ) from exc
            except ValueError as exc:
                raise WebServiceError(
                    t("Giọng hoặc ngôn ngữ hiện tại không hỗ trợ nghe thử trực tiếp: {detail}", detail=exc),
                    status=422,
                    code="preview_unsupported",
                ) from exc
            except Exception as exc:  # noqa: BLE001
                raise WebServiceError(
                    t("Không thể tạo mẫu nghe thử cục bộ: {detail}", detail=exc),
                    status=500,
                    code="preview_synthesis_failed",
                ) from exc

            if not audio_bytes or len(audio_bytes) > _VOICE_PREVIEW_MAX_BYTES:
                raise WebServiceError(
                    t("Dữ liệu âm thanh nghe thử không hợp lệ hoặc vượt quá giới hạn dung lượng."),
                    status=500,
                    code="preview_synthesis_failed",
                )
            ext_for_ct = {
                "audio/wav": ".wav",
                "audio/mpeg": ".mp3",
                "audio/ogg": ".ogg",
                "audio/flac": ".flac",
                "audio/mp4": ".m4a",
            }.get(content_type, "")
            if not ext_for_ct or _detect_audio_content_type(audio_bytes[:16], ext_for_ct) != content_type:
                raise WebServiceError(
                    t("Bộ đọc cục bộ trả về định dạng âm thanh mẫu không hợp lệ."),
                    status=500,
                    code="preview_synthesis_failed",
                )
            self._store_cached_synth_preview(cache_key, audio_bytes, content_type)
            return audio_bytes, content_type, False
        finally:
            self._preview_synth_sem.release()

    def _get_cached_synth_preview(
        self,
        cache_key: tuple[str, str, str, str, str, str],
    ) -> tuple[bytes, str] | None:
        with self._preview_lock:
            cached = self._preview_synth_cache.get(cache_key)
            if cached is not None:
                self._preview_synth_cache.move_to_end(cache_key)
                return cached
        return None

    def _store_cached_synth_preview(
        self,
        cache_key: tuple[str, str, str, str, str, str],
        audio_bytes: bytes,
        content_type: str,
    ) -> None:
        if len(audio_bytes) > _VOICE_PREVIEW_SYNTH_CACHE_MAX_BYTES:
            return
        with self._preview_lock:
            prev = self._preview_synth_cache.pop(cache_key, None)
            if prev is not None:
                self._preview_synth_cache_bytes = max(0, self._preview_synth_cache_bytes - len(prev[0]))
            self._preview_synth_cache[cache_key] = (audio_bytes, content_type)
            self._preview_synth_cache.move_to_end(cache_key)
            self._preview_synth_cache_bytes += len(audio_bytes)
            while (
                len(self._preview_synth_cache) > _VOICE_PREVIEW_SYNTH_CACHE_MAX
                or self._preview_synth_cache_bytes > _VOICE_PREVIEW_SYNTH_CACHE_MAX_BYTES
            ):
                _, evicted = self._preview_synth_cache.popitem(last=False)
                self._preview_synth_cache_bytes = max(0, self._preview_synth_cache_bytes - len(evicted[0]))

    def prepare_voice_preview(
        self,
        project_id: str,
        *,
        role: str,
        expected_run_number: int,
        volume_id: int | None = None,
        use_saved_volume: bool = False,
        voice_revision: str | None = None,
        expected_voice_id: str | None = None,
        language: str | None = None,
    ) -> dict[str, Any]:
        """Resolve a trusted sample or synthesize a short edition-language preview without mutating the project."""
        clean_role = role.strip()
        if not clean_role or not _is_valid_role_key(clean_role):
            raise WebServiceError(t("Vai đọc cần nghe thử không hợp lệ."), status=400, code="invalid_role")

        root = self._bridge.resolve_project_root(project_id)
        try:
            with self._bridge.project_read_lease(root):
                active_run_number, _ = read_project_runs(root)
                if active_run_number != expected_run_number:
                    raise WebServiceError(
                        t(
                            "Tab này đang hiển thị phiên bản #{expected_run_number}, nhưng dự án hiện đang ở phiên bản #{active_run_number}. "
                            "Hãy tải lại trang để đồng bộ trước khi nghe thử.",
                            expected_run_number=expected_run_number,
                            active_run_number=active_run_number,
                        ),
                        status=409,
                        code="stale_run",
                        details={
                            "active_run_number": active_run_number,
                            "expected_run_number": expected_run_number,
                        },
                    )
                with self._bridge.readonly_project(project_id, root) as project:
                    selected_volume = _select_volume(project, volume_id, use_saved_volume=use_saved_volume)
                    ctx = resolve_edition_context(
                        project,
                        language,
                        require_existing=False,
                        allow_original=True,
                        volume_id=selected_volume,
                    )
                    target_lang = ctx.version
                    reading_lang = ctx.reading_language
                    try:
                        tts_cfg = resolve_edition_tts_config(
                            self.service,
                            project,
                            ctx,
                            installed_tts_fn=self._bridge.installed_tts_fn,
                        )
                        tts_identity = model_identity(tts_cfg)
                    except (WebServiceError, ValueError, OSError) as exc:
                        if isinstance(exc, WebServiceError):
                            raise
                        raise WebServiceError(
                            t(
                                "Bộ giọng đọc cục bộ chưa sẵn sàng để nghe thử: {detail}",
                                detail=localize_known_core_error(str(exc)),
                            ),
                            status=422,
                            code="tts_unavailable",
                        ) from exc
                    if self.service.is_tts_install_active(tts_cfg.engine):
                        raise WebServiceError(
                            t("Đang cài đặt bộ đọc cục bộ. Hãy đợi cài đặt hoàn tất trước khi nghe thử giọng."),
                            status=409,
                            code="tts_install_in_progress",
                        )

                    actual_rev = _compute_voice_revision(
                        project,
                        active_run_number,
                        target_lang,
                        tts_cfg.engine,
                        reading_language=reading_lang,
                    )
                    if voice_revision is not None and voice_revision != actual_rev:
                        raise WebServiceError(
                            t("Danh sách gán giọng đã thay đổi. Đang đồng bộ lại trước khi nghe thử."),
                            status=409,
                            code="stale_revision",
                            details={
                                "resource": "voices",
                                "language": target_lang,
                                "current_revision": actual_rev,
                                "expected_revision": voice_revision,
                            },
                        )

                    roles_map = voice_roles(project, selected_volume)
                    if clean_role not in roles_map:
                        raise WebServiceError(
                            t("Vai đọc này không thuộc phạm vi tập hiện tại."),
                            status=404,
                            code="role_not_in_scope",
                        )

                    assignments = project.voice_assignments(target_lang, tts_cfg.engine)
                    assigned = assignments.get(clean_role)
                    if assigned is None or not assigned[1].strip():
                        raise WebServiceError(
                            t("Vai này chưa được gán giọng đọc. Hãy chọn giọng trước khi nghe thử."),
                            status=409,
                            code="voice_unassigned",
                        )
                    assigned_model, assigned_voice_id, _locked = assigned
                    assigned_voice_id = assigned_voice_id.strip()
                    if not tts_identity or assigned_model != tts_identity:
                        raise WebServiceError(
                            t(
                                "Giọng đã gán thuộc mô hình bộ đọc khác với mô hình cục bộ hiện tại. "
                                "Hãy chọn lại giọng trước khi nghe thử."
                            ),
                            status=409,
                            code="voice_model_mismatch",
                        )
                    if expected_voice_id is not None and expected_voice_id != assigned_voice_id:
                        raise WebServiceError(
                            t(
                                "Giọng của vai này đã thay đổi so với giao diện đang hiển thị. "
                                "Hãy thử lại sau khi danh sách cập nhật."
                            ),
                            status=409,
                            code="stale_revision",
                            details={
                                "resource": "voices",
                                "language": target_lang,
                                "current_voice_id": assigned_voice_id,
                                "expected_voice_id": expected_voice_id,
                            },
                        )

                    guard = (
                        self._bridge.omni_voices_guard()
                        if tts_cfg.engine == "omnivoice"
                        else nullcontext()
                    )
                    with guard:
                        cached_catalog = _resolve_studio_voice_catalog(
                            tts_cfg,
                            reading_lang,
                            cache_path=self.service.voice_cache_path,
                        )
                        voice_entry: Voice | None = None
                        if cached_catalog is not None:
                            voice_entry = _resolve_eligible_voice_entry(
                                cached_catalog,
                                assigned_voice_id,
                                reading_lang,
                                tts_cfg=tts_cfg,
                                not_found_message=t(
                                    "Giọng đã gán không tồn tại trong danh mục giọng đọc hiện hành. Hãy chọn lại giọng khác."
                                ),
                                mismatch_message=t(
                                    "Giọng đã gán không còn hỗ trợ ngôn ngữ của bản sách này."
                                ),
                                not_found_status=404,
                                mismatch_status=409,
                            )
                        elif tts_cfg.engine == "omnivoice":
                            raise WebServiceError(
                                t("Không tìm thấy mẫu giọng OmniVoice đã gán trong thư mục giọng cục bộ."),
                                status=404,
                                code="voice_not_in_catalog",
                            )
                    system_role_keys = set(char_registry.SYSTEM_TO_ROLE.values())
                    role_label = (
                        system_role_label(clean_role)
                        if clean_role in system_role_keys
                        else roles_map[clean_role]
                    )
        except WebServiceError:
            raise
        except (OSError, sqlite3.Error, ValueError) as exc:
            raise WebServiceError(
                t("Không thể chuẩn bị nghe thử giọng đọc: {detail}", detail=exc),
                status=400,
                code="preview_prepare_error",
            ) from exc

        voice_label = voice_entry.label if voice_entry is not None else assigned_voice_id
        encoded_pid = quote(project_id, safe="")

        # Path 1: Trusted existing catalog .preview file (e.g., OmniVoice preset or legacy sample)
        if voice_entry is not None and voice_entry.preview is not None:
            resolved_path, content_type = _validate_trusted_preview_file(tts_cfg, voice_entry.preview)
            token = self._register_preview_token(
                project_id=project_id,
                content_type=content_type,
                file_path=resolved_path,
                tts_cfg=tts_cfg,
                engine=tts_cfg.engine,
                voice_id=assigned_voice_id,
            )
            return {
                "project_id": project_id,
                "active_run_number": active_run_number,
                "selected_volume_id": selected_volume,
                "language": target_lang,
                "reading_language": reading_lang,
                "role": clean_role,
                "role_label": role_label,
                "voice_id": assigned_voice_id,
                "voice_label": voice_label,
                "engine": tts_cfg.engine,
                "model_identity": tts_identity,
                "voice_revision": actual_rev,
                "source": "catalog_preview",
                "cached": False,
                "content_type": content_type,
                "sample_text": voice_entry.sample_text,
                "audio_url": f"/api/projects/{encoded_pid}/voices/preview/{token}",
            }

        # Path 2: Local synthesis of a language-matched fallback sample using the exact assigned voice
        fallback_sample = _preview_sample_text_for_language(reading_lang)
        audio_bytes, content_type, was_cached = self._synthesize_preview_cached(
            tts_cfg,
            tts_identity,
            assigned_voice_id,
            reading_lang,
            fallback_sample,
            voice_revision=voice_entry.audio_revision if voice_entry is not None else "",
        )

        token = self._register_preview_token(
            scope="project",
            project_id=project_id,
            content_type=content_type,
            data=audio_bytes,
            engine=tts_cfg.engine,
            voice_id=assigned_voice_id,
        )
        return {
            "project_id": project_id,
            "active_run_number": active_run_number,
            "selected_volume_id": selected_volume,
            "language": target_lang,
            "reading_language": reading_lang,
            "role": clean_role,
            "role_label": role_label,
            "voice_id": assigned_voice_id,
            "voice_label": voice_label,
            "engine": tts_cfg.engine,
            "model_identity": tts_identity,
            "voice_revision": actual_rev,
            "source": "synthesized",
            "cached": was_cached,
            "content_type": content_type,
            "sample_text": fallback_sample,
            "audio_url": f"/api/projects/{encoded_pid}/voices/preview/{token}",
        }

    def _trusted_roots_for_engine(self, engine: str) -> tuple[Path, ...]:
        if engine == "omnivoice":
            try:
                if self.service.omni_voice_dir.is_dir():
                    return (self.service.omni_voice_dir.resolve(),)
            except OSError:
                return ()
            return ()
        profile = resolve_engine_tts_profile(
            self.service.machine,
            self._bridge.installed_tts_fn,
            engine,
        )
        roots: list[Path] = []
        for field in ("model", "hf_cache"):
            raw = profile.get(field, "").strip()
            if not raw:
                continue
            try:
                candidate = Path(raw).expanduser().resolve()
                if candidate.is_dir() and candidate not in roots:
                    roots.append(candidate)
            except OSError:
                continue
        return tuple(roots)

    def prepare_global_voice_preview(
        self,
        *,
        engine: object,
        voice_id: object,
    ) -> dict[str, Any]:
        """Prepare a global Settings/Voices preview token without mutating settings or binding a project."""
        if not isinstance(engine, str) or not engine.strip():
            raise WebServiceError(
                t("Thiếu tên bộ đọc TTS ('vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic')."),
                status=400,
                code="invalid_engine",
            )
        clean_engine = engine.strip().lower()
        if clean_engine not in TTS_ENGINES:
            raise WebServiceError(
                t("Bộ đọc TTS không hợp lệ (chỉ chấp nhận 'vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic')."),
                status=400,
                code="invalid_engine",
            )
        if not isinstance(voice_id, str) or not voice_id.strip():
            raise WebServiceError(
                t("Thiếu mã giọng đọc cần nghe thử."),
                status=400,
                code="invalid_voice",
            )
        clean_voice_id = voice_id.strip()
        if any(ord(ch) < 32 or ord(ch) == 127 for ch in clean_voice_id):
            raise WebServiceError(
                t("Mã giọng đọc không hợp lệ."),
                status=400,
                code="invalid_voice",
            )

        if self.service.is_tts_install_active(clean_engine):
            raise WebServiceError(
                t("Đang cài đặt bộ đọc cục bộ. Hãy đợi cài đặt hoàn tất trước khi nghe thử giọng."),
                status=409,
                code="tts_install_in_progress",
            )

        _, catalog = self.service.discover_engine_voices(engine=clean_engine, language=None)
        voice_entry = next(
            (v for v in _base_voices(catalog) if v.id == clean_voice_id),
            None,
        )
        if voice_entry is None:
            raise WebServiceError(
                t("Giọng đọc không tồn tại trong danh mục cục bộ của bộ đọc này."),
                status=404,
                code="voice_not_in_catalog",
            )

        # Path 1: Trusted preset reference audio sample (no model load, no synthesis, works without model weights)
        if voice_entry.preview is not None:
            trusted_roots = self._trusted_roots_for_engine(clean_engine)
            resolved_path, content_type = _validate_trusted_preview_file_for_roots(
                trusted_roots,
                voice_entry.preview,
            )
            token = self._register_preview_token(
                scope="global",
                project_id=None,
                content_type=content_type,
                file_path=resolved_path,
                trusted_roots=trusted_roots,
                engine=clean_engine,
                voice_id=voice_entry.id,
            )
            payload: dict[str, Any] = {
                "engine": clean_engine,
                "voice_id": voice_entry.id,
                "voice_label": voice_entry.label,
                "language": voice_entry.language,
                "source": "catalog_preview",
                "cached": False,
                "content_type": content_type,
                "sample_text": voice_entry.sample_text,
                "audio_url": f"/api/tts/voices/preview/{token}",
            }
            if clean_engine == "omnivoice":
                payload["supported_languages"] = effective_omni_supported_languages(
                    voice_entry.supported_languages,
                    fallback_language=voice_entry.language,
                )
            return payload

        # Path 2: Bounded local synthesis using the requested engine's effective profile without saving active engine
        try:
            tts_cfg = self.service.resolve_engine_tts_config(clean_engine)
            tts_identity = model_identity(tts_cfg)
        except (ValueError, OSError) as exc:
            raise WebServiceError(
                t(
                    "Bộ giọng đọc cục bộ chưa sẵn sàng để nghe thử: {detail}",
                    detail=localize_known_core_error(str(exc)),
                ),
                status=422,
                code="tts_unavailable",
            ) from exc

        sample_text = voice_entry.sample_text or _preview_sample_text_for_language(voice_entry.language)
        audio_bytes, content_type, was_cached = self._synthesize_preview_cached(
            tts_cfg,
            tts_identity,
            voice_entry.id,
            voice_entry.language,
            sample_text,
            voice_revision=voice_entry.audio_revision,
        )
        token = self._register_preview_token(
            scope="global",
            project_id=None,
            content_type=content_type,
            data=audio_bytes,
            engine=clean_engine,
            voice_id=voice_entry.id,
        )
        synth_payload: dict[str, Any] = {
            "engine": clean_engine,
            "voice_id": voice_entry.id,
            "voice_label": voice_entry.label,
            "language": voice_entry.language,
            "model_identity": tts_identity,
            "source": "synthesized",
            "cached": was_cached,
            "content_type": content_type,
            "sample_text": sample_text,
            "audio_url": f"/api/tts/voices/preview/{token}",
        }
        if clean_engine == "omnivoice":
            synth_payload["supported_languages"] = effective_omni_supported_languages(
                voice_entry.supported_languages,
                fallback_language=voice_entry.language,
            )
        return synth_payload

    def _stream_preview_entry(self, entry: _VoicePreviewTokenEntry) -> VoicePreviewStream:
        if entry.data is not None:
            return VoicePreviewStream(content_type=entry.content_type, data=entry.data)
        if entry.file_path is not None and entry.trusted_roots:
            resolved_path, content_type = _validate_trusted_preview_file_for_roots(
                entry.trusted_roots,
                entry.file_path,
            )
            return VoicePreviewStream(content_type=content_type, file_path=resolved_path)
        raise WebServiceError(
            t("Mẫu nghe thử không khả dụng."),
            status=404,
            code="preview_not_found",
        )

    def resolve_voice_preview_stream(self, project_id: str, token: str) -> VoicePreviewStream:
        """Resolve an active project-scoped preview token for safe binary streaming."""
        if not project_id:
            raise WebServiceError(
                t("Mẫu nghe thử không tồn tại hoặc đã hết hạn. Hãy bấm Nghe thử lại."),
                status=404,
                code="preview_not_found",
            )
        now = monotonic()
        with self._preview_lock:
            self._evict_expired_preview_tokens_locked(now)
            entry = self._preview_tokens.get(token)
            if entry is None or entry.scope != "project" or entry.project_id != project_id:
                raise WebServiceError(
                    t("Mẫu nghe thử không tồn tại hoặc đã hết hạn. Hãy bấm Nghe thử lại."),
                    status=404,
                    code="preview_not_found",
                )
            self._preview_tokens.move_to_end(token)
        return self._stream_preview_entry(entry)

    def resolve_global_voice_preview_stream(self, token: str) -> VoicePreviewStream:
        """Resolve an active global-scoped preview token (isolated from project tokens) for safe binary streaming."""
        now = monotonic()
        with self._preview_lock:
            self._evict_expired_preview_tokens_locked(now)
            entry = self._preview_tokens.get(token)
            if entry is None or entry.scope != "global" or entry.project_id is not None:
                raise WebServiceError(
                    t("Mẫu nghe thử không tồn tại hoặc đã hết hạn. Hãy bấm Nghe thử lại."),
                    status=404,
                    code="preview_not_found",
                )
            self._preview_tokens.move_to_end(token)
        return self._stream_preview_entry(entry)

    # ------------------------------------------------------------------
    # Local MP3 audio folder action (no user-supplied paths, no shell)
    # ------------------------------------------------------------------

    def open_audio_folder(
        self,
        project_id: str,
        *,
        expected_run_number: int | None = None,
    ) -> dict[str, Any]:
        return self.service.open_project_audio_folder(
            project_id,
            expected_run_number=expected_run_number,
            opener=self._open_folder_fn,
        )

    # ------------------------------------------------------------------
    # Project global rename & chapter inclusion toggle
    # ------------------------------------------------------------------

    def rename_project(
        self,
        project_id: str,
        *,
        title: str,
        expected_title: str | None = None,
    ) -> dict[str, Any]:
        """Atomically rename a project globally across all historical and future runs."""
        try:
            clean_title = project_library.checked_title(title)
        except ValueError as exc:
            raise WebServiceError(localize_known_core_error(str(exc)), status=400, code="invalid_title") from exc

        root = self._bridge.resolve_project_root(project_id)
        with self._bridge.exclusive_write(project_id):
            project = self._bridge.open_writable_project(root)
            try:
                current_title = project_library.project_display_title(project)
                if expected_title is not None and current_title != expected_title:
                    raise WebServiceError(
                        t("Tên dự án đã thay đổi ở thao tác khác. Hãy tải lại danh sách dự án trước khi đổi tên."),
                        status=409,
                        code="stale_title",
                        details={
                            "current_title": current_title,
                            "expected_title": expected_title,
                        },
                    )
                canonical = project_runs.read_project_metadata(project.root, "project_title")
                if canonical != clean_title:
                    try:
                        project_library.set_display_title(project, clean_title)
                    except ValueError as exc:
                        raise WebServiceError(
                            localize_known_core_error(str(exc)), status=400, code="invalid_title"
                        ) from exc
                    except (OSError, sqlite3.Error) as exc:
                        raise WebServiceError(
                            t("Không thể lưu tên dự án: {detail}", detail=exc),
                            status=500,
                            code="rename_failed",
                        ) from exc
            finally:
                project.close()

        return {
            "id": project_id,
            "title": clean_title,
        }

    def set_chapter_inclusion(
        self,
        project_id: str,
        chapter_id: int,
        *,
        included: bool,
        expected_run_number: int,
        volume_id: int,
    ) -> dict[str, Any]:
        """Toggle chapters.included on the exact active run, chapter, and volume without deleting media/edits."""
        validated_chapter = _require_pos_int(
            chapter_id, field="chapter_id", message=t("Mã chương không hợp lệ.")
        )
        validated_run = _require_pos_int(
            expected_run_number,
            field="expected_run",
            message=t("Thiếu mã phiên bản hiện hành (expected_run_number). Hãy tải lại dự án trước khi thao tác."),
        )
        validated_volume = _require_pos_int(
            volume_id, field="volume", message=t("Mã tập (volume_id) phải là số nguyên dương.")
        )
        if type(included) is not bool:
            raise WebServiceError(
                t("Trạng thái chọn chương (included) phải là boolean (true hoặc false)."),
                status=400,
                code="invalid_included",
            )

        root = self._bridge.resolve_project_root(project_id)
        with self._bridge.exclusive_write(project_id):
            project = self._bridge.open_writable_project(root)
            try:
                active_run = _assert_expected_run(project, validated_run)
                chapter = _assert_active_chapter(project, validated_chapter)
                if chapter.volume_id != validated_volume:
                    raise WebServiceError(
                        t("Chương đã chọn không thuộc tập đang xem."),
                        status=409,
                        code="stale_scope",
                        details={
                            "chapter_id": chapter.id,
                            "chapter_volume_id": chapter.volume_id,
                            "expected_volume_id": validated_volume,
                            "active_run_number": active_run,
                        },
                    )
                if chapter.included != included:
                    try:
                        project.set_chapter_included(
                            chapter.id,
                            included,
                            volume_id=validated_volume,
                        )
                    except LookupError as exc:
                        raise WebServiceError(
                            t("Chương không còn tồn tại trong phiên bản hiện hành."),
                            status=404,
                            code="chapter_not_found",
                        ) from exc
                    except ValueError as exc:
                        raise WebServiceError(
                            localize_known_core_error(str(exc)), status=409, code="stale_scope"
                        ) from exc
                    except (OSError, sqlite3.Error) as exc:
                        raise WebServiceError(
                            t("Không thể cập nhật trạng thái chương: {detail}", detail=exc),
                            status=500,
                            code="chapter_inclusion_failed",
                        ) from exc
            finally:
                project.close()

        return {
            "id": project_id,
            "chapter_id": validated_chapter,
            "included": included,
            "active_run_number": active_run,
            "volume_id": validated_volume,
        }
