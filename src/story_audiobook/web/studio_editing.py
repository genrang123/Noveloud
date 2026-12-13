"""Per-edition sentence editing, edition context, and single-voice helpers for Web Studio."""

from __future__ import annotations

from collections.abc import Callable, Sequence
from dataclasses import dataclass
import hashlib
import json
from typing import Any

from ..json_types import is_dict
from ..pipeline.voice_policy import voice_policy
from ..pipeline.workflow import TARGET, voice_roles
from ..projects import edition_exports, editions as project_editions
from ..projects.store import (
    Chapter,
    Project,
    Span,
    is_legacy_schema,
    language_code,
    table_exists,
)
from ..speech.local_tts import TtsConfig
from .i18n import t
from .service import WebService, WebServiceError

__all__ = [
    "ALLOWED_ROLE_SYSTEM",
    "EditionContext",
    "archive_chapter_exports_best_effort",
    "chapter_source_language",
    "chapter_spans_cover_text",
    "clear_single_voice_setting",
    "collect_all_book_voice_roles",
    "compute_edition_voice_revision",
    "compute_sentence_edit_revision",
    "is_chapter_original_edition",
    "language_matches_voice",
    "normalize_edition_language",
    "read_chapter_translation_rows",
    "read_single_voice_setting",
    "resolve_edition_context",
    "resolve_edition_tts_config",
    "write_single_voice_setting",
]

ALLOWED_ROLE_SYSTEM: frozenset[str] = frozenset(
    {"narrator", "unknown", "crowd", "extra_male", "extra_female"}
)


def _canonical_if_supported(code: str) -> str:
    primary = project_editions.primary_language_code(code)
    if primary in project_editions.CANONICAL_EDITION_LANGUAGES:
        return primary
    return code


@dataclass(frozen=True)
class EditionContext:
    """Validated per-edition language context."""

    version: str
    reading_language: str
    is_original: bool
    registered_editions: tuple[str, ...]


def language_matches_voice(voice_lang: str, requested_lang: str) -> bool:
    """Return True when a voice's language tag is compatible with the requested reading language."""
    v_norm = _canonical_if_supported(voice_lang.strip().replace("_", "-").lower())
    r_norm = _canonical_if_supported(requested_lang.strip().replace("_", "-").lower())
    v_parts = v_norm.split("-")
    r_parts = r_norm.split("-")
    if not v_parts[0] or not r_parts[0] or v_parts[0] != r_parts[0]:
        return False
    if len(v_parts) == 1 or len(r_parts) == 1:
        return True
    return v_parts[1:] == r_parts[1:]


def _raw_clean_language(raw: object) -> str:
    if not isinstance(raw, str):
        raise WebServiceError(t("Mã ngôn ngữ không hợp lệ."), status=400, code="invalid_language")
    cleaned = raw.strip().lower().replace("_", "-")
    if not cleaned or any(ord(ch) < 32 or ord(ch) == 127 for ch in cleaned):
        raise WebServiceError(t("Mã ngôn ngữ không hợp lệ."), status=400, code="invalid_language")
    return cleaned


def normalize_edition_language(
    raw: object,
    *,
    allow_original: bool = True,
    allow_none: bool = False,
) -> str | None:
    """Validate and canonicalize an edition/language identifier."""
    if raw is None:
        if allow_none:
            return None
        raise WebServiceError(t("Thiếu mã ngôn ngữ của bản sách (language)."), status=400, code="invalid_language")
    cleaned = _raw_clean_language(raw)
    if cleaned == "original":
        if not allow_original:
            raise WebServiceError(
                t("Không thể chỉnh sửa trực tiếp văn bản nguyên tác; chỉ có thể sửa câu trong bản dịch."),
                status=400,
                code="original_not_editable",
            )
        return "original"
    try:
        validated = language_code(cleaned)
    except ValueError as exc:
        raise WebServiceError(
            t("Mã ngôn ngữ không hợp lệ: {language}", language=cleaned),
            status=400,
            code="invalid_language",
        ) from exc
    return _canonical_if_supported(validated)


def chapter_source_language(project: Project, chapter: Chapter) -> str:
    """Resolve the normalized per-volume source language for *chapter* (read-only)."""
    info = project_editions.volume_source_info(project, chapter.volume_id)
    if info.language:
        return info.language
    if info.needs_confirmation or info.origin == "unknown":
        return ""
    raw_legacy = project.setting("source_language", "").strip()
    if not raw_legacy:
        return ""
    try:
        return project_editions.normalize_source_language(raw_legacy, allow_other=True)
    except ValueError:
        return ""


def is_chapter_original_edition(
    project: Project,
    chapter: Chapter,
    target_version: str,
) -> bool:
    """Return True iff *target_version* represents the immutable original source of *chapter*'s volume."""
    cleaned = target_version.strip().lower().replace("_", "-")
    if not cleaned:
        return False
    if cleaned == "original":
        return True
    src_lang = chapter_source_language(project, chapter)
    if not src_lang:
        return False
    return project_editions.is_original_language(src_lang, cleaned)


def resolve_edition_context(
    project: Project,
    requested_language: str | None,
    *,
    require_existing: bool = False,
    allow_original: bool = True,
    chapter: Chapter | None = None,
    volume_id: int | None = None,
) -> EditionContext:
    """Resolve and validate the target edition version and spoken reading language."""
    known = project_editions.discover_known_editions(project)

    if requested_language is None:
        raw_default = (project.setting("target_language", TARGET) or TARGET).strip().lower().replace("_", "-")
        if raw_default == "original":
            if not allow_original:
                raise WebServiceError(
                    t("Không thể chỉnh sửa trực tiếp văn bản nguyên tác; chỉ có thể sửa câu trong bản dịch."),
                    status=400,
                    code="original_not_editable",
                )
            version = "original"
        else:
            version = raw_default if raw_default in known else (normalize_edition_language(raw_default) or TARGET)
    else:
        raw_clean = _raw_clean_language(requested_language)
        canonical = normalize_edition_language(raw_clean, allow_original=allow_original)
        assert canonical is not None
        if raw_clean != "original" and raw_clean in known and canonical not in known:
            version = raw_clean
        else:
            version = canonical

    if version == "original":
        is_original = True
    elif chapter is not None:
        is_original = is_chapter_original_edition(project, chapter, version)
    elif volume_id is not None:
        vol_src = project_editions.volume_source_info(project, volume_id).language
        is_original = project_editions.is_original_language(vol_src, version)
    else:
        proj_src = project_editions.source_language_for_volume(project, None)
        is_original = project_editions.is_original_language(proj_src, version)

    if is_original and not allow_original:
        raise WebServiceError(
            t("Không thể chỉnh sửa trực tiếp văn bản nguyên tác; chỉ có thể sửa câu trong bản dịch."),
            status=400,
            code="original_not_editable",
            details={
                "language": version,
                "chapter_id": chapter.id if chapter is not None else None,
                "volume_id": chapter.volume_id if chapter is not None else volume_id,
            },
        )

    if require_existing and version not in known:
        raise WebServiceError(
            t("Phiên bản ngôn ngữ '{language}' chưa tồn tại trong dự án này.", language=version),
            status=404,
            code="edition_not_found",
            details={
                "language": version,
                "available_editions": sorted(known),
            },
        )

    if version == "original":
        if chapter is not None:
            raw_src = chapter_source_language(project, chapter)
        elif volume_id is not None:
            raw_src = project_editions.volume_source_info(project, volume_id).language
        else:
            raw_src = project_editions.source_language_for_volume(project, None) or (
                project.setting("source_language", "").strip().lower().replace("_", "-")
            )
        if not raw_src or raw_src == "other":
            raise WebServiceError(
                t("Chưa xác định ngôn ngữ gốc của sách để đọc bản nguyên tác."),
                status=422,
                code="missing_source_language",
            )
        try:
            validated_src = language_code(raw_src)
        except ValueError as exc:
            raise WebServiceError(
                t("Ngôn ngữ gốc đã lưu không hợp lệ: {language}", language=raw_src),
                status=422,
                code="invalid_source_language",
            ) from exc
        reading_language = _canonical_if_supported(validated_src)
    else:
        reading_language = _canonical_if_supported(version)

    return EditionContext(
        version=version,
        reading_language=reading_language,
        is_original=is_original,
        registered_editions=tuple(sorted(known)),
    )


def resolve_edition_tts_config(
    service: WebService,
    project: Project,
    ctx: EditionContext,
    *,
    installed_tts_fn: Callable[[str], dict[str, str]],
    allow_custom_catalog_fallback: bool = False,
) -> TtsConfig:
    """Resolve the effective TtsConfig for one edition without mutating global machine settings."""
    del installed_tts_fn
    return service.resolve_edition_tts_config(
        ctx.reading_language,
        project=project,
        voice_version=ctx.version,
        allow_custom_catalog_fallback=allow_custom_catalog_fallback,
    )


# ----------------------------------------------------------------------
# Sentence translation inspection & optimistic edit revision
# ----------------------------------------------------------------------


def chapter_spans_cover_text(chapter: Chapter, spans: Sequence[Span]) -> bool:
    """Return True when spans cover chapter.text contiguously with at least one non-empty span."""
    if not spans:
        return False
    cursor = 0
    non_empty = 0
    for span in spans:
        if span.start != cursor or span.end <= span.start or span.end > len(chapter.text):
            return False
        cursor = span.end
        if span.text.strip():
            non_empty += 1
    return cursor == len(chapter.text) and non_empty > 0


def read_chapter_translation_rows(
    project: Project,
    chapter_id: int,
    language: str,
) -> dict[int, tuple[str | None, str | None, bool]]:
    """Return {span_id: (generated, edited, stale)} for one chapter and target language (read-only)."""
    if language == "original" or not table_exists(project.db, "translations"):
        return {}
    rows = project.db.execute(
        """SELECT t.span, t.generated, t.edited, t.stale
           FROM translations t
           JOIN spans s ON s.id = t.span
           WHERE s.chapter = ? AND t.language = ?""",
        (chapter_id, language),
    ).fetchall()
    return {
        int(span_id): (
            str(generated) if generated is not None else None,
            str(edited) if edited is not None else None,
            bool(stale),
        )
        for span_id, generated, edited, stale in rows
    }


def compute_sentence_edit_revision(
    active_run_number: int,
    chapter_id: int,
    span: Span,
    language: str,
    *,
    generated: str | None,
    edited: str | None,
    stale: bool,
) -> str:
    """Compute a deterministic optimistic concurrency token for one sentence in one edition & run."""
    source_digest = hashlib.sha256(span.text.encode("utf-8")).hexdigest()[:16]
    canonical = json.dumps(
        {
            "run": active_run_number,
            "chapter": chapter_id,
            "span": span.id,
            "lang": language,
            "start": span.start,
            "end": span.end,
            "src": source_digest,
            "role": span.role,
            "character": span.character_id,
            "speaker_id": span.speaker_id,
            "segment_type": span.segment_type,
            "pov_type": span.pov_type,
            "pov_character_id": span.pov_character_id,
            "generated": generated,
            "edited": edited,
            "stale": bool(stale),
        },
        ensure_ascii=False,
        separators=(",", ":"),
    )
    return hashlib.sha256(canonical.encode("utf-8")).hexdigest()[:24]


# ----------------------------------------------------------------------
# Single-voice persistence & per-edition voice revision
# ----------------------------------------------------------------------


def _single_voice_setting_key(version: str, engine: str) -> str:
    return f"single_voice:{version}:{engine}"


def read_single_voice_setting(project: Project, version: str, engine: str) -> dict[str, Any]:
    """Read single-voice mode metadata for one (edition, engine), defaulting to disabled."""
    raw = project.setting(_single_voice_setting_key(version, engine), "").strip()
    if raw.startswith("{"):
        try:
            parsed: Any = json.loads(raw)
        except ValueError:
            parsed = None
        if is_dict(parsed) and parsed.get("enabled") is True:
            voice_id = str(parsed.get("voice_id") or "").strip()
            model = str(parsed.get("model") or "").strip()
            if voice_id:
                return {
                    "enabled": True,
                    "voice_id": voice_id,
                    "model": model,
                }
    return {
        "enabled": False,
        "voice_id": "",
        "model": "",
    }


def write_single_voice_setting(
    project: Project,
    version: str,
    engine: str,
    *,
    enabled: bool,
    voice_id: str = "",
    model: str = "",
    reading_language: str = "",
) -> None:
    """Persist per-edition single-voice metadata inside the active or new script transaction."""
    payload: dict[str, Any] = {
        "enabled": bool(enabled),
        "voice_id": voice_id if enabled else "",
        "model": model if enabled else "",
        "language": version,
        "reading_language": reading_language,
        "engine": engine,
    }
    encoded = json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
    with project.script_transaction():
        project.db.executemany(
            "INSERT INTO settings(name,value) VALUES (?,?) "
            "ON CONFLICT(name) DO UPDATE SET value=excluded.value",
            [
                (_single_voice_setting_key(version, engine), encoded),
                (f"single_voice:{version}", encoded),
            ],
        )


def clear_single_voice_setting(project: Project, version: str, engine: str) -> None:
    """Disable single-voice mode flag for one (edition, engine) if currently enabled."""
    current = read_single_voice_setting(project, version, engine)
    if not current["enabled"]:
        return
    write_single_voice_setting(project, version, engine, enabled=False)


def compute_edition_voice_revision(
    project: Project,
    active_run_number: int,
    version: str,
    engine: str,
    *,
    reading_language: str,
) -> str:
    """Compute a per-edition voice revision token covering assignments, locks, policy & single-voice."""
    assignments = project.voice_assignments(version, engine)
    try:
        allowed, share = voice_policy(project, engine, reading_language)
    except ValueError:
        allowed, share = None, False
    single = read_single_voice_setting(project, version, engine)
    canonical = json.dumps(
        {
            "run": active_run_number,
            "lang": version,
            "reading_lang": reading_language,
            "engine": engine,
            "single_voice": single if single["enabled"] else None,
            "assignments": sorted(
                (role, model, voice, locked)
                for role, (model, voice, locked) in assignments.items()
            ),
            "whitelist": sorted(allowed) if allowed is not None else None,
            "share": bool(share),
        },
        ensure_ascii=False,
        separators=(",", ":"),
    )
    return hashlib.sha256(canonical.encode("utf-8")).hexdigest()[:24]


def collect_all_book_voice_roles(project: Project, version: str, engine: str) -> list[str]:
    """Collect every valid system, character, prescan, and assigned role across the entire book."""
    roles: set[str] = set(ALLOWED_ROLE_SYSTEM)

    valid_char_ids: set[int] = set()
    if table_exists(project.db, "characters"):
        for (cid,) in project.db.execute("SELECT id FROM characters ORDER BY id"):
            valid_char_ids.add(int(cid))
            roles.add(f"character:{int(cid)}")

    for role_key in voice_roles(project, None):
        if role_key in ALLOWED_ROLE_SYSTEM:
            roles.add(role_key)
        elif role_key.startswith("character:") and role_key[10:].isdigit():
            if int(role_key[10:]) in valid_char_ids:
                roles.add(role_key)

    for role_key in project.voice_assignments(version, engine):
        if role_key in ALLOWED_ROLE_SYSTEM:
            roles.add(role_key)
        elif role_key.startswith("character:") and role_key[10:].isdigit():
            if int(role_key[10:]) in valid_char_ids:
                roles.add(role_key)

    if not is_legacy_schema(project.db, 9) and table_exists(project.db, "spans"):
        for (cid,) in project.db.execute(
            "SELECT DISTINCT character FROM spans WHERE character IS NOT NULL"
        ):
            if int(cid) in valid_char_ids:
                roles.add(f"character:{int(cid)}")

    return sorted(roles)


def archive_chapter_exports_best_effort(
    project: Project,
    chapter_id: int,
    version: str,
    *,
    reason: str = "sentence_edited",
) -> None:
    """Preserve any non-stale merged export referencing chapter_id as 'previous' before invalidation."""
    if version == "original":
        return
    edition_exports.archive_exports_for_chapter(
        project,
        chapter_id,
        version,
        reason=reason,
    )
