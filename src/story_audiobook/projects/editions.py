"""Canonical multilingual edition state, per-volume source language, and TTS engine compatibility helpers."""

from __future__ import annotations

from collections.abc import Sequence
from dataclasses import dataclass
from typing import TYPE_CHECKING, Literal

from ..speech import espeak_spec, tts_manifests
from .store import language_code, table_exists

if TYPE_CHECKING:
    from .store import Project, Volume

__all__ = [
    "CANONICAL_EDITION_LANGUAGES",
    "DEFAULT_EDITION_LANGUAGE",
    "EditionMode",
    "ScopeSourceSummary",
    "SourceOrigin",
    "VolumeSourceInfo",
    "configured_audio_languages",
    "discover_known_editions",
    "edition_tts_engine_override",
    "engine_supports_language",
    "is_original_language",
    "is_supported_edition",
    "known_tts_engines",
    "normalize_edition_language",
    "normalize_source_language",
    "preferred_engines_for_language",
    "primary_language_code",
    "record_volume_source_language",
    "register_audio_edition",
    "reliable_epub_source_language",
    "scope_source_summary",
    "selected_edition_language",
    "set_edition_tts_engine_override",
    "set_selected_edition_language",
    "source_language_for_volume",
    "volume_source_info",
]

EditionMode = Literal["original", "translation"]
SourceOrigin = Literal["epub_metadata", "manual", "legacy", "unknown"]

DEFAULT_EDITION_LANGUAGE = "vi"

_AUDIO_EDITION_CATALOG = "audio_edition_catalog_initialized"
_AUDIO_EDITION_PREFIX = "audio_edition:"
_EDITION_TTS_ENGINE_PREFIX = "edition_tts_engine:"
_VOLUME_SOURCE_LANG_PREFIX = "volume_source_language:"
_VOLUME_SOURCE_ORIGIN_PREFIX = "volume_source_language_origin:"


def known_tts_engines() -> tuple[str, ...]:
    """Return known local TTS engine IDs, dynamically including any shipped `tts_manifests.ENGINE_SPECS`."""
    ordered: list[str] = ["vieneu", "omnivoice", "kokoro", "espeak", "supertonic"]
    for eng in tts_manifests.ENGINE_SPECS:
        cleaned = eng.strip().lower()
        if cleaned and cleaned not in ordered:
            ordered.append(cleaned)
    return tuple(ordered)


_CANONICAL_EDITION_VARIANTS: dict[str, tuple[str, ...]] = {
    "vi": ("vi-vn", "vie"),
    "en": ("en-us", "en-gb", "en-au", "en-ca", "eng"),
    "zh": (
        "zh-cn",
        "zh-hans",
        "zh-hant",
        "zh-hans-cn",
        "zh-hant-tw",
        "zh-hant-hk",
        "zh-sg",
        "zh-tw",
        "zh-hk",
        "cmn",
        "zho",
        "chi",
    ),
    "ja": ("ja-jp", "ja-jpan", "ja-jpan-jp", "jpn"),
    "ko": ("ko-kr", "ko-kore", "ko-kore-kr", "kor"),
    "fr": ("fr-fr", "fr-ca", "fr-be", "fr-ch", "fra", "fre"),
    "de": ("de-de", "de-at", "de-ch", "deu", "ger"),
    "es": ("es-es", "es-419", "es-mx", "es-ar", "es-co", "es-us", "spa"),
    "it": ("it-it", "it-ch", "ita"),
    "pt": ("pt-pt", "pt-br", "por"),
    "ru": ("ru-ru", "ru-cyrl", "ru-cyrl-ru", "rus"),
    "hi": ("hi-in", "hi-deva", "hi-deva-in", "hin"),
    "th": ("th-th", "th-thai", "th-thai-th", "tha"),
    "id": ("id-id", "ind"),
}

_CANONICAL_LANG_ALIASES: dict[str, str] = {
    alias: canonical
    for canonical, variants in _CANONICAL_EDITION_VARIANTS.items()
    for alias in (canonical, *variants)
}


def _derive_canonical_edition_languages() -> tuple[str, ...]:
    """Derive ordered canonical edition codes from DEFAULT_EDITION_LANGUAGE + eSpeak NG spec."""
    ordered: list[str] = [DEFAULT_EDITION_LANGUAGE]
    for tag in espeak_spec.ESPEAK_SUPPORTED_LANGUAGES:
        cleaned = tag.strip().lower().replace("_", "-")
        primary = _CANONICAL_LANG_ALIASES.get(cleaned) or _CANONICAL_LANG_ALIASES.get(
            cleaned.split("-", 1)[0], cleaned.split("-", 1)[0]
        )
        if primary and primary not in ordered:
            ordered.append(primary)
    return tuple(ordered)


CANONICAL_EDITION_LANGUAGES: tuple[str, ...] = _derive_canonical_edition_languages()
_CANONICAL_EDITION_SET: frozenset[str] = frozenset(CANONICAL_EDITION_LANGUAGES)

_IGNORED_SOURCE_LANGUAGES: frozenset[str] = frozenset(
    {
        "und",
        "zxx",
        "mul",
        "mis",
        "na",
        "nil",
        "xx",
        "xxx",
        "zz",
        "unknown",
        "none",
        "default",
        "original",
    }
)


@dataclass(frozen=True)
class VolumeSourceInfo:
    """Read-only resolved source language state for a single volume."""

    volume_id: int
    language: str
    confirmed: bool
    origin: SourceOrigin
    needs_confirmation: bool


@dataclass(frozen=True)
class ScopeSourceSummary:
    """Aggregated source language and mode summary for a selected volume or whole project."""

    source_language: str
    source_confirmed: bool
    source_confirmation_required: bool
    unconfirmed_volume_ids: tuple[int, ...]
    mixed_source_languages: bool
    mode: EditionMode
    per_volume: dict[int, VolumeSourceInfo]


def primary_language_code(value: str | None) -> str:
    """Return canonical primary subtag (mapping common aliases and region/script variants) or '' if blank/invalid."""
    if not isinstance(value, str):
        return ""
    cleaned = value.strip().lower().replace("_", "-")
    if not cleaned:
        return ""
    try:
        validated = language_code(cleaned)
    except ValueError:
        return ""
    if validated in _CANONICAL_LANG_ALIASES:
        return _CANONICAL_LANG_ALIASES[validated]
    primary = validated.split("-", 1)[0]
    return _CANONICAL_LANG_ALIASES.get(primary, primary)


def normalize_edition_language(raw: object) -> str:
    """Strictly normalize a canonical Web Studio edition language code."""
    supported = ", ".join(repr(code) for code in CANONICAL_EDITION_LANGUAGES)
    if not isinstance(raw, str):
        raise ValueError(f"Mã ngôn ngữ bản xuất bản phải là chuỗi ({supported}).")
    if any(ord(ch) < 32 or ord(ch) == 127 for ch in raw):
        raise ValueError(f"Ngôn ngữ bản xuất bản không hợp lệ: {raw!r}.")
    cleaned = raw.strip().lower().replace("_", "-")
    if not cleaned:
        raise ValueError(f"Thiếu mã ngôn ngữ bản xuất bản ({supported}).")
    try:
        validated = language_code(cleaned)
    except ValueError as exc:
        raise ValueError(
            f"Ngôn ngữ bản xuất bản không hợp lệ: {raw!r} (chỉ hỗ trợ {supported})."
        ) from exc
    canonical = _CANONICAL_LANG_ALIASES.get(validated)
    if canonical is None or canonical not in _CANONICAL_EDITION_SET:
        raise ValueError(
            f"Ngôn ngữ bản xuất bản không được hỗ trợ: {raw!r} (chỉ hỗ trợ {supported})."
        )
    return canonical


def is_supported_edition(language: str | None) -> bool:
    """Return True iff *language* resolves to one of the supported canonical editions."""
    if not isinstance(language, str):
        return False
    try:
        normalize_edition_language(language)
    except ValueError:
        return False
    return True


def normalize_source_language(raw: object, *, allow_other: bool = False) -> str:
    """Validate and normalize a concrete volume source language code, rejecting unknown/ignored tags."""
    if not isinstance(raw, str):
        raise ValueError("Ngôn ngữ gốc của tập phải là chuỗi mã ngôn ngữ hợp lệ.")
    cleaned = raw.strip().lower().replace("_", "-")
    if not cleaned:
        raise ValueError("Ngôn ngữ gốc của tập không được để trống.")
    if cleaned == "other":
        if allow_other:
            return "other"
        raise ValueError("Ngôn ngữ gốc 'other' cần nhập mã ngôn ngữ cụ thể hợp lệ.")
    validated = language_code(cleaned)
    primary = validated.split("-", 1)[0]
    if (
        validated in _IGNORED_SOURCE_LANGUAGES
        or primary in _IGNORED_SOURCE_LANGUAGES
        or primary == "other"
    ):
        raise ValueError(f"Ngôn ngữ gốc không xác định hoặc không hợp lệ: {raw!r}")
    if validated in _CANONICAL_LANG_ALIASES:
        return _CANONICAL_LANG_ALIASES[validated]
    return _CANONICAL_LANG_ALIASES.get(primary, primary)


def reliable_epub_source_language(raw: str | None) -> str | None:
    """Return normalized source language when EPUB metadata is reliable, else None."""
    if not raw:
        return None
    try:
        return normalize_source_language(raw, allow_other=False)
    except ValueError:
        return None


def is_original_language(source: str | None, target: str | None) -> bool:
    """Return True iff *source* and *target* represent the same known primary language."""
    src_primary = primary_language_code(source)
    tgt_primary = primary_language_code(target)
    if not src_primary or not tgt_primary:
        return False
    if src_primary in _IGNORED_SOURCE_LANGUAGES or src_primary == "other":
        return False
    if tgt_primary in _IGNORED_SOURCE_LANGUAGES or tgt_primary == "other":
        return False
    return src_primary == tgt_primary


def selected_edition_language(project: Project) -> str:
    """Return the persisted selected edition language from `target_language` (default 'vi')."""
    raw = project.setting("target_language", "").strip()
    if not raw:
        return DEFAULT_EDITION_LANGUAGE
    cleaned = raw.lower().replace("_", "-")
    return _CANONICAL_LANG_ALIASES.get(cleaned, cleaned)


def register_audio_edition(project: Project, language: str) -> None:
    """Remember the version of a saved audio edition in the active run."""
    if language != "original":
        code = language_code(language)
        project.set_setting(f"{_AUDIO_EDITION_PREFIX}{code}", "1")


def set_selected_edition_language(project: Project, language: str, *, new_project: bool = False) -> str:
    """Register and select an audio edition, recovering legacy editions once on the first write."""
    canonical = normalize_edition_language(language)
    with project.script_transaction():
        if project.setting(_AUDIO_EDITION_CATALOG) != "1":
            if not new_project:
                for saved in discover_known_editions(project):
                    register_audio_edition(project, saved)
            project.set_setting(_AUDIO_EDITION_CATALOG, "1")
        register_audio_edition(project, canonical)
        project.set_setting("target_language", canonical)
    return canonical


def discover_known_editions(project: Project) -> set[str]:
    """Find configured editions and versions with persisted edition-specific data in this run."""
    known: set[str] = set()

    def add(raw: object) -> None:
        if not isinstance(raw, str):
            return
        cleaned = raw.strip().lower().replace("_", "-")
        if cleaned == "original":
            known.add(cleaned)
            return
        try:
            validated = language_code(cleaned)
        except ValueError:
            return
        known.add(validated)
        primary = primary_language_code(validated)
        if primary in _CANONICAL_EDITION_SET:
            known.add(primary)

    add(selected_edition_language(project))
    add(project.setting("target_language", DEFAULT_EDITION_LANGUAGE))

    # Analysis work can carry a source-language version. Only edition-specific work counts.
    version_queries = {
        "translations": "SELECT DISTINCT language FROM translations",
        "voices": "SELECT DISTINCT version FROM voices",
        "audio": "SELECT DISTINCT version FROM audio",
        "chapter_runs": "SELECT DISTINCT version FROM chapter_runs WHERE kind IN ('translate', 'audio')",
        "work": "SELECT DISTINCT version FROM work WHERE kind IN ('translate', 'script_translation', 'address')",
        "reading_pauses": "SELECT DISTINCT version FROM reading_pauses",
    }
    if project.setting(_AUDIO_EDITION_CATALOG) != "1":
        for table, query in version_queries.items():
            if table_exists(project.db, table):
                for (version,) in project.db.execute(query):
                    add(version)

    for (name,) in project.db.execute(
        "SELECT name FROM settings "
        "WHERE (name GLOB 'audio_edition:*' AND value = '1') "
        "OR name GLOB 'edition_tts_engine:*' "
        "OR name GLOB 'single_voice:*' "
        "OR name GLOB 'audio_export:*' "
        "OR name GLOB 'voice_whitelist:*' "
        "OR name GLOB 'voice_share:*'"
    ):
        parts = name.split(":")
        if parts[0] in {"voice_whitelist", "voice_share"} or (
            parts[0] == "audio_export" and parts[1] == "__previous__"
        ):
            if len(parts) >= 3:
                add(parts[2])
        else:
            add(parts[1])
    return known


def configured_audio_languages(project: Project) -> list[str]:
    """Return selectable Studio audio editions and any legacy selection."""
    known = discover_known_editions(project)
    languages = [code for code in CANONICAL_EDITION_LANGUAGES if code in known]
    selected = selected_edition_language(project)
    if selected not in languages:
        try:
            normalize_source_language(selected)
        except ValueError:
            pass
        else:
            languages.insert(0, selected)
    return languages


def edition_tts_engine_override(
    project: Project,
    language: str,
    *,
    require_language_support: bool = True,
) -> str:
    """Return an optional per-edition TTS engine override if valid (and compatible when required)."""
    norm_lang = primary_language_code(language) or DEFAULT_EDITION_LANGUAGE
    raw = project.setting(f"{_EDITION_TTS_ENGINE_PREFIX}{norm_lang}", "").strip().lower()
    if raw not in known_tts_engines():
        return ""
    if require_language_support and not engine_supports_language(raw, norm_lang):
        return ""
    return raw


def set_edition_tts_engine_override(
    project: Project,
    language: str,
    engine: str | None,
    *,
    allow_catalog_override: bool = False,
) -> str:
    """Persist or clear (`None`/`''`/`'auto'`) a per-edition TTS engine override."""
    canonical_lang = normalize_edition_language(language)
    if engine is None:
        project.set_setting(f"{_EDITION_TTS_ENGINE_PREFIX}{canonical_lang}", "")
        return ""
    cleaned = engine.strip().lower()
    if not cleaned or cleaned == "auto":
        project.set_setting(f"{_EDITION_TTS_ENGINE_PREFIX}{canonical_lang}", "")
        return ""
    known = known_tts_engines()
    if cleaned not in known:
        raise ValueError(
            f"Bộ đọc TTS không hợp lệ: {engine!r} (chỉ chấp nhận {', '.join(repr(e) for e in known)})."
        )
    if not engine_supports_language(cleaned, canonical_lang):
        if not (allow_catalog_override and cleaned != "vieneu"):
            raise ValueError(
                f"Bộ đọc '{cleaned}' không hỗ trợ ngôn ngữ '{canonical_lang}'."
            )
    project.set_setting(f"{_EDITION_TTS_ENGINE_PREFIX}{canonical_lang}", cleaned)
    return cleaned


def volume_source_info(project: Project, volume_id: int) -> VolumeSourceInfo:
    """Resolve one volume's source language and confirmation state strictly read-only."""
    raw_vol_lang = project.setting(f"{_VOLUME_SOURCE_LANG_PREFIX}{volume_id}", "").strip()
    raw_origin = project.setting(f"{_VOLUME_SOURCE_ORIGIN_PREFIX}{volume_id}", "").strip().lower()

    if raw_vol_lang:
        try:
            normalized = normalize_source_language(raw_vol_lang, allow_other=True)
        except ValueError:
            normalized = ""
        if normalized:
            origin: SourceOrigin = (
                raw_origin  # type: ignore[assignment]
                if raw_origin in {"epub_metadata", "manual", "legacy"}
                else "manual"
            )
            return VolumeSourceInfo(
                volume_id=volume_id,
                language=normalized,
                confirmed=True,
                origin=origin,
                needs_confirmation=False,
            )

    if raw_origin == "unknown":
        return VolumeSourceInfo(
            volume_id=volume_id,
            language="",
            confirmed=False,
            origin="unknown",
            needs_confirmation=True,
        )

    # Older libraries / legacy projects without per-volume source language keys:
    # read-only fallback to project-level `source_language` without blocking legacy work.
    raw_legacy = project.setting("source_language", "").strip()
    if raw_legacy:
        try:
            legacy_norm = normalize_source_language(raw_legacy, allow_other=True)
        except ValueError:
            legacy_norm = ""
        if legacy_norm:
            return VolumeSourceInfo(
                volume_id=volume_id,
                language=legacy_norm,
                confirmed=True,
                origin="legacy",
                needs_confirmation=False,
            )

    return VolumeSourceInfo(
        volume_id=volume_id,
        language="",
        confirmed=False,
        origin="legacy",
        needs_confirmation=False,
    )


def source_language_for_volume(project: Project, volume_id: int | None) -> str:
    """Return normalized source language code for *volume_id* (or common project source if None), '' if unknown/mixed."""
    if volume_id is not None:
        return volume_source_info(project, volume_id).language
    volumes = project.volumes()
    if not volumes:
        raw = project.setting("source_language", "").strip()
        if not raw:
            return ""
        try:
            return normalize_source_language(raw, allow_other=True)
        except ValueError:
            return ""
    infos = [volume_source_info(project, vol.id) for vol in volumes]
    if any(not info.language for info in infos):
        return ""
    distinct = {info.language for info in infos}
    if len(distinct) == 1:
        return next(iter(distinct))
    return ""


def record_volume_source_language(
    project: Project,
    volume_id: int,
    source_language: str | None,
    *,
    origin: SourceOrigin,
) -> VolumeSourceInfo:
    """Persist per-volume source language and origin, syncing legacy `source_language` when unambiguous."""
    old_language = volume_source_info(project, volume_id).language
    if origin == "unknown" or source_language is None or not str(source_language).strip():
        with project.script_transaction():
            project.set_setting(f"{_VOLUME_SOURCE_LANG_PREFIX}{volume_id}", "")
            project.set_setting(f"{_VOLUME_SOURCE_ORIGIN_PREFIX}{volume_id}", "unknown")
            if old_language:
                project.apply_volume_source_language_transition(volume_id, old_language, "")
        return VolumeSourceInfo(
            volume_id=volume_id,
            language="",
            confirmed=False,
            origin="unknown",
            needs_confirmation=True,
        )

    normalized = normalize_source_language(source_language)
    stored_origin: SourceOrigin = origin if origin in {"epub_metadata", "manual", "legacy"} else "manual"
    with project.script_transaction():
        project.set_setting(f"{_VOLUME_SOURCE_LANG_PREFIX}{volume_id}", normalized)
        project.set_setting(f"{_VOLUME_SOURCE_ORIGIN_PREFIX}{volume_id}", stored_origin)

        # Keep legacy project-level `source_language` consistent when single-volume or unanimous.
        volumes = project.volumes()
        if len(volumes) <= 1:
            project.set_setting("source_language", normalized)
        else:
            all_langs = [volume_source_info(project, v.id).language for v in volumes]
            if all(lang == normalized for lang in all_langs):
                project.set_setting("source_language", normalized)
            elif volume_id == 1 and not project.setting("source_language", "").strip():
                project.set_setting("source_language", normalized)

        if old_language != normalized:
            project.apply_volume_source_language_transition(volume_id, old_language, normalized)

    return VolumeSourceInfo(
        volume_id=volume_id,
        language=normalized,
        confirmed=True,
        origin=stored_origin,
        needs_confirmation=False,
    )


def scope_source_summary(
    project: Project,
    volumes: Sequence[Volume],
    selected_volume: int | None,
    target_lang: str,
) -> ScopeSourceSummary:
    """Compute read-only source language, confirmation, mixed-volume flag, and mode for the active scope."""
    scoped_vols = (
        [vol for vol in volumes if vol.id == selected_volume]
        if selected_volume is not None
        else list(volumes)
    )
    per_volume: dict[int, VolumeSourceInfo] = {
        vol.id: volume_source_info(project, vol.id) for vol in volumes
    }
    scoped_infos = [per_volume[vol.id] for vol in scoped_vols]

    if not scoped_infos:
        legacy_lang = source_language_for_volume(project, None)
        mode: EditionMode = "original" if is_original_language(legacy_lang, target_lang) else "translation"
        return ScopeSourceSummary(
            source_language=legacy_lang,
            source_confirmed=bool(legacy_lang),
            source_confirmation_required=False,
            unconfirmed_volume_ids=(),
            mixed_source_languages=False,
            mode=mode,
            per_volume=per_volume,
        )

    unconfirmed = tuple(info.volume_id for info in scoped_infos if info.needs_confirmation)
    non_empty_langs = {info.language for info in scoped_infos if info.language}
    has_missing = any(not info.language for info in scoped_infos)
    mixed = len(non_empty_langs) > 1 or (bool(non_empty_langs) and has_missing)
    common_lang = next(iter(non_empty_langs)) if len(non_empty_langs) == 1 and not has_missing else ""
    all_confirmed = all(info.confirmed for info in scoped_infos)
    all_original = all(is_original_language(info.language, target_lang) for info in scoped_infos)
    mode = "original" if all_original else "translation"

    return ScopeSourceSummary(
        source_language=common_lang,
        source_confirmed=all_confirmed,
        source_confirmation_required=bool(unconfirmed),
        unconfirmed_volume_ids=unconfirmed,
        mixed_source_languages=mixed,
        mode=mode,
        per_volume=per_volume,
    )


def engine_supports_language(engine: str, language: str) -> bool:
    """Return True iff local TTS *engine* can synthesize speech for *language* (backed by shipped engine specs)."""
    eng = engine.strip().lower()
    primary = primary_language_code(language)
    if not primary:
        return False
    if eng == "omnivoice":
        return True
    spec = tts_manifests.ENGINE_SPECS.get(eng)
    if spec is not None:
        if spec.supports_any_language:
            return True
        return any(primary_language_code(lang) == primary for lang in spec.languages)
    if eng == "vieneu":
        return primary == "vi"
    if eng == "kokoro":
        return primary in {"en", "zh"}
    if eng == "espeak":
        return any(
            primary_language_code(lang) == primary
            for lang in espeak_spec.ESPEAK_SUPPORTED_LANGUAGES
        )
    return False


def preferred_engines_for_language(language: str) -> tuple[str, ...]:
    """Return deterministic TTS engine preference order for *language* using shipped specs."""
    primary = primary_language_code(language)
    if primary == "vi":
        ordered: list[str] = ["vieneu", "omnivoice"]
    elif primary in {"en", "zh"}:
        ordered = ["kokoro", "espeak", "omnivoice"]
    elif primary and engine_supports_language("espeak", primary):
        ordered = ["espeak", "omnivoice"]
    else:
        ordered = ["omnivoice"]

    for eng in tts_manifests.ENGINE_SPECS:
        cleaned = eng.strip().lower()
        if cleaned and cleaned not in ordered and engine_supports_language(cleaned, primary):
            ordered.append(cleaned)

    return tuple(ordered)
