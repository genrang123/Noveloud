"""Canonical filesystem layer for grouped and legacy OmniVoice voice presets.

Stdlib-only module with no package-sibling dependencies so standalone workers
(such as ``tts_worker.py``) and the host application can share one canonical
reader/writer/migration implementation.

Physical layout
---------------
Grouped preset (created by :func:`create_omni_preset` or migrated):
    ``<voice_root>/<Name>/{neutral.wav,happy.wav,sad.wav,angry.wav,voice.json}``
    (Migrated legacy speakers whose legacy base audio differs from ``neutral``
    or lacks a ``neutral`` variant also retain ``base.wav`` alongside
    ``voice.json`` so no original audio bytes are ever lost.)

Manual grouped preset (user-placed folder with no ``voice.json``):
    ``<voice_root>/<Name>/{neutral.wav[,happy.wav,sad.wav,angry.wav]}``
    Assigned a deterministic 32-char hex base ID and deterministic variant IDs
    without writing anything to disk.

Legacy preset (read-only compatibility + explicit migration source):
    ``<voice_root>/<32-hex-uuid>/{reference.wav,voice.json}``

Naming choices
--------------
``create_omni_preset`` requires a Windows-safe human-readable folder name
(1..80 NFC-normalized characters, no path separators, no control characters,
no Windows-forbidden characters ``<>:"/\\|?*``, not starting or ending with
``.``, and not a Windows reserved device name such as ``CON``, ``PRN``,
``AUX``, ``NUL``, ``COM1``-``COM9``, or ``LPT1``-``LPT9``). Conflicts are
checked case-insensitively (NFC + casefold) against both existing entries in
``root`` and existing preset labels to prevent ambiguity on Windows and POSIX.
"""
from __future__ import annotations

from collections.abc import Generator, Iterable, Mapping, Sequence
from contextlib import contextmanager
from dataclasses import dataclass
import hashlib
import importlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import stat
import sys
import threading
import time
from typing import Any, TypeGuard, cast
import unicodedata
from uuid import uuid4
import wave

OMNI_EMOTIONS: tuple[str, ...] = ("neutral", "happy", "sad", "angry")
_OMNI_EMOTION_SET: frozenset[str] = frozenset(OMNI_EMOTIONS)
_OPTIONAL_EMOTIONS: tuple[str, ...] = ("happy", "sad", "angry")
_OPTIONAL_EMOTION_SET: frozenset[str] = frozenset(_OPTIONAL_EMOTIONS)
OMNI_PRESET_FORMAT = "grouped"
OMNI_PRESET_VERSION = 1
DEFAULT_BACKUP_DIR_NAME = ".legacy-backup"
_DELETED_ARCHIVE_DIR_NAME = ".deleted-presets"
_JOURNAL_FILE_NAME = ".omni-journal.json"
_DIGEST_SAMPLE_BYTES = 4096
_DEFAULT_MANUAL_LANGUAGE = "vi"


def _derive_canonical_supported_languages() -> tuple[tuple[str, ...], dict[str, str]]:
    if __package__:
        spec_mod: Any = importlib.import_module(".espeak_spec", __package__)
    else:
        sibling = Path(__file__).resolve().with_name("espeak_spec.py")
        spec_mod = sys.modules.get("espeak_spec")
        if spec_mod is None:
            spec = importlib.util.spec_from_file_location("espeak_spec", sibling)
            if spec is None or spec.loader is None:
                raise ModuleNotFoundError(f"espeak_spec.py helper not found next to {__file__}")
            spec_mod = importlib.util.module_from_spec(spec)
            sys.modules["espeak_spec"] = spec_mod
            spec.loader.exec_module(spec_mod)
    ordered: list[str] = [_DEFAULT_MANUAL_LANGUAGE]
    aliases: dict[str, str] = {_DEFAULT_MANUAL_LANGUAGE: _DEFAULT_MANUAL_LANGUAGE}
    for tag in getattr(spec_mod, "ESPEAK_SUPPORTED_LANGUAGES", ()):
        if not isinstance(tag, str):
            continue
        cleaned = tag.strip().replace("_", "-").lower()
        primary = cleaned.split("-", 1)[0]
        if not primary:
            continue
        if primary not in ordered:
            ordered.append(primary)
        aliases[primary] = primary
        aliases[cleaned] = primary
    return tuple(ordered), aliases


OMNI_SUPPORTED_LANGUAGES, _CANONICAL_LANG_ALIASES = _derive_canonical_supported_languages()
_OMNI_SUPPORTED_LANGUAGE_SET: frozenset[str] = frozenset(OMNI_SUPPORTED_LANGUAGES)

_OMNI_UUID_RE = re.compile(r"[0-9a-f]{32}")
_OMNI_LANG_RE = re.compile(r"[a-z]{2,8}(?:-[a-z0-9]{1,8})*")
_OPAQUE_ID_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9._:-]{0,127}")
_AUDIO_REVISION_RE = re.compile(r"[A-Za-z0-9._:-]{1,64}")
_EXTRA_NEUTRAL_RE = re.compile(r"^neutral-([2-9]|[1-9][0-9]+)\.wav$", re.IGNORECASE)
_WINDOWS_FORBIDDEN_CHARS = frozenset('<>:"/\\|?*')
_WINDOWS_RESERVED_NAMES = frozenset(
    {
        "CON",
        "PRN",
        "AUX",
        "NUL",
        "CONIN$",
        "CONOUT$",
        *(f"COM{i}" for i in range(1, 10)),
        *(f"LPT{i}" for i in range(1, 10)),
        "COM\u00b9",
        "COM\u00b2",
        "COM\u00b3",
        "LPT\u00b9",
        "LPT\u00b2",
        "LPT\u00b3",
    }
)
_LINK_REPARSE_TAGS = frozenset(
    tag
    for tag in (
        getattr(stat, "IO_REPARSE_TAG_SYMLINK", None),
        getattr(stat, "IO_REPARSE_TAG_MOUNT_POINT", None),
    )
    if isinstance(tag, int)
)
_WRITE_LOCK_FILE = ".omni-write.lock"
_WRITE_LOCK_TIMEOUT_S = 10.0
_WRITE_LOCK_STALE_S = 60.0
_PROCESS_LOCKS_GUARD = threading.Lock()
_PROCESS_LOCKS: dict[str, threading.Lock] = {}


class OmniPresetConflictError(RuntimeError):
    """Raised when an OmniVoice preset mutation fails an expected_revision check."""


@dataclass(frozen=True)
class OmniSample:
    """Canonical OmniVoice voice sample (one public base or one emotion variant)."""

    id: str
    label: str
    language: str
    description: str
    sample_text: str
    preview: Path
    base_voice_id: str = ""
    emotion: str = ""
    audio_revision: str = ""
    supported_languages: tuple[str, ...] = ()


@dataclass(frozen=True)
class MigratedPreset:
    """Outcome record for a single legacy OmniVoice speaker migrated to grouped layout."""

    base_id: str
    label: str
    folder: Path
    variant_ids: dict[str, str]
    archived_folders: tuple[Path, ...]
    already_published: bool = False


@dataclass(frozen=True)
class OmniMigrationReport:
    """Aggregate report returned by :func:`migrate_legacy_omni_presets`."""

    root: Path
    backup_dir: Path | None
    migrated: tuple[MigratedPreset, ...] = ()
    skipped: tuple[str, ...] = ()
    already_migrated_count: int = 0


def _is_str_dict(value: object) -> TypeGuard[dict[str, Any]]:
    if not isinstance(value, dict):
        return False
    raw = cast(dict[object, object], value)
    return all(isinstance(k, str) for k in raw)


def _ensure_path(value: object, message: str) -> Path:
    if not isinstance(value, Path):
        raise ValueError(message)
    return value


def _ensure_mapping(value: object, message: str) -> Mapping[object, object]:
    if not isinstance(value, Mapping):
        raise ValueError(message)
    return cast(Mapping[object, object], value)


def _ensure_str(value: object, message: str) -> str:
    if not isinstance(value, str):
        raise ValueError(message)
    return value


def _language_matches(voice_lang: str, requested_lang: str) -> bool:
    v_parts = voice_lang.strip().replace("_", "-").lower().split("-")
    r_parts = requested_lang.strip().replace("_", "-").lower().split("-")
    if not v_parts[0] or not r_parts[0] or v_parts[0] != r_parts[0]:
        return False
    if len(v_parts) == 1 or len(r_parts) == 1:
        return True
    return v_parts[1:] == r_parts[1:]


def _normalize_language(language: object) -> str:
    if not isinstance(language, str):
        raise ValueError("Mã ngôn ngữ phải là chuỗi văn bản hợp lệ.")
    norm = language.strip().replace("_", "-").lower()
    if not _OMNI_LANG_RE.fullmatch(norm):
        raise ValueError(f"Mã ngôn ngữ không hợp lệ: {language!r}")
    return norm


def normalize_supported_languages(raw: object) -> tuple[str, ...]:
    """Validate and normalize explicit OmniVoice ``supported_languages`` tags.

    Accepts a JSON array string or a Python ``list``/``tuple`` of known edition
    language tags, normalizes each to its canonical 14-edition code, and
    deduplicates in stable input order. Raises ``ValueError`` on invalid,
    non-array/non-sequence, empty, or unknown inputs.
    """
    items: list[object]
    if isinstance(raw, str):
        try:
            parsed: object = json.loads(raw)
        except ValueError as exc:
            raise ValueError("Danh sách ngôn ngữ hỗ trợ phải là JSON array hợp lệ.") from exc
        if not isinstance(parsed, list):
            raise ValueError("Danh sách ngôn ngữ hỗ trợ phải là mảng JSON các mã ngôn ngữ.")
        items = cast(list[object], parsed)
    elif isinstance(raw, (list, tuple)):
        items = list(cast(Sequence[object], raw))
    else:
        raise ValueError("Danh sách ngôn ngữ hỗ trợ phải là mảng JSON, list hoặc tuple.")

    if not items:
        raise ValueError("Phải chọn ít nhất một ngôn ngữ hỗ trợ cho giọng OmniVoice.")

    result: list[str] = []
    seen: set[str] = set()
    for item in items:
        if not isinstance(item, str):
            raise ValueError("Mỗi mã ngôn ngữ hỗ trợ phải là chuỗi hợp lệ.")
        if _has_control_chars(item):
            raise ValueError(f"Mã ngôn ngữ hỗ trợ không hợp lệ: {item!r}")
        cleaned = item.strip().replace("_", "-").lower()
        if not cleaned or not _OMNI_LANG_RE.fullmatch(cleaned):
            raise ValueError(f"Mã ngôn ngữ hỗ trợ không hợp lệ: {item!r}")
        canonical = _CANONICAL_LANG_ALIASES.get(cleaned)
        if canonical is None or canonical not in _OMNI_SUPPORTED_LANGUAGE_SET:
            raise ValueError(f"Ngôn ngữ hỗ trợ không nằm trong 14 bản hợp lệ: {item!r}")
        if canonical not in seen:
            seen.add(canonical)
            result.append(canonical)
    return tuple(result)


def _parse_supported_languages_from_manifest(
    data: Mapping[str, Any],
    fallback_language: str,
) -> tuple[tuple[str, ...], tuple[str, ...] | None] | None:
    """Resolve effective and explicit supported_languages from persisted voice.json."""
    if "supported_languages" not in data:
        return (fallback_language,), None
    raw_supported: object = data["supported_languages"]
    if not isinstance(raw_supported, list):
        return None
    try:
        normalized = normalize_supported_languages(cast(list[object], raw_supported))
    except ValueError:
        return None
    return normalized, normalized


def _is_reparse_or_symlink(path: Path) -> bool:
    """Return True if *path* is a symlink, Windows junction, or link reparse point."""
    try:
        if path.is_symlink():
            return True
        isjunction = getattr(os.path, "isjunction", None)
        if callable(isjunction) and bool(isjunction(path)):
            return True
        st = os.lstat(path)
        reparse_tag = getattr(st, "st_reparse_tag", 0)
        if isinstance(reparse_tag, int) and reparse_tag != 0:
            if not _LINK_REPARSE_TAGS or reparse_tag in _LINK_REPARSE_TAGS:
                return True
    except (FileNotFoundError, NotADirectoryError):
        return False
    except OSError:
        return True
    return False


def _path_exists_or_link(path: Path) -> bool:
    """Return True if *path* exists on disk (including a broken symlink/reparse point)."""
    try:
        os.lstat(path)
        return True
    except (FileNotFoundError, NotADirectoryError):
        return False
    except OSError:
        return True


def _is_within(path: Path, resolved_parent: Path) -> bool:
    """Return True only when *path* resolves strictly within *resolved_parent*."""
    try:
        resolved = path.resolve()
        return resolved != resolved_parent and resolved.is_relative_to(resolved_parent)
    except OSError:
        return False


def _is_safe_single_filename(name: object) -> TypeGuard[str]:
    if not isinstance(name, str) or not name or name != name.strip():
        return False
    if name in (".", "..") or name.startswith(".") or name.endswith("."):
        return False
    if "/" in name or "\\" in name or "\x00" in name:
        return False
    if any(ch in _WINDOWS_FORBIDDEN_CHARS or ord(ch) < 32 or ord(ch) == 127 for ch in name):
        return False
    candidate = Path(name)
    if candidate.is_absolute() or candidate.name != name:
        return False
    return True


def _has_control_chars(text: str) -> bool:
    for ch in text:
        code = ord(ch)
        if code < 32 or code == 127:
            return True
        if unicodedata.category(ch) in ("Cc", "Cf"):
            return True
    return False


def _is_windows_reserved_name(name: str) -> bool:
    stem = name.split(".", 1)[0].rstrip(" ").upper()
    return stem in _WINDOWS_RESERVED_NAMES


def _name_key(name: str) -> str:
    return unicodedata.normalize("NFC", name).strip().casefold()


def validate_omni_preset_name(name: object) -> str:
    """Validate and normalize a human-readable Windows-safe preset folder name."""
    if not isinstance(name, str):
        raise ValueError("Tên giọng phải là chuỗi văn bản.")
    clean = unicodedata.normalize("NFC", name).strip()
    if not 1 <= len(clean) <= 80:
        raise ValueError("Tên giọng phải có từ 1 đến 80 ký tự.")
    if _has_control_chars(clean):
        raise ValueError("Tên giọng không được chứa ký tự điều khiển.")
    if clean.startswith(".") or clean.endswith("."):
        raise ValueError("Tên giọng không được bắt đầu hoặc kết thúc bằng dấu chấm.")
    if any(ch in _WINDOWS_FORBIDDEN_CHARS for ch in clean):
        raise ValueError('Tên giọng không được chứa ký tự đường dẫn hoặc ký tự cấm (<>:"/\\|?*).')
    if _is_windows_reserved_name(clean):
        raise ValueError(f"Tên giọng '{clean}' trùng với tên thiết bị dành riêng của Windows.")
    if Path(clean).name != clean or Path(clean).is_absolute():
        raise ValueError("Tên giọng không phải tên thư mục hợp lệ.")
    return clean


def _manual_base_id(folder_name: str) -> str:
    key = _name_key(folder_name)
    return hashlib.sha256(f"omni-manual-v1:{key}".encode("utf-8")).hexdigest()[:32]


def _derived_variant_id(base_id: str, emotion: str) -> str:
    digest = hashlib.sha256(f"omni-variant-v1:{base_id}:{emotion}".encode("utf-8")).hexdigest()[:32]
    if digest == base_id:
        digest = hashlib.sha256(f"omni-variant-v1-alt:{base_id}:{emotion}".encode("utf-8")).hexdigest()[:32]
    return digest


def _is_valid_opaque_id(value: object) -> TypeGuard[str]:
    return (
        isinstance(value, str)
        and value == value.strip()
        and _OPAQUE_ID_RE.fullmatch(value) is not None
    )


def _is_valid_audio_revision(value: object) -> TypeGuard[str]:
    return isinstance(value, str) and (
        value == "" or _AUDIO_REVISION_RE.fullmatch(value) is not None
    )


def _conditioning_revision(audio_sha256: str, sample_text: str) -> str:
    payload = f"omni-cond-v1\0{audio_sha256}\0{sample_text.strip()}".encode("utf-8")
    return hashlib.sha256(payload).hexdigest()[:16]


def _safe_child_file(folder: Path, resolved_folder: Path, filename: object) -> Path | None:
    if not _is_safe_single_filename(filename):
        return None
    candidate = folder / filename
    if _is_reparse_or_symlink(candidate):
        return None
    try:
        if not candidate.is_file():
            return None
    except OSError:
        return None
    if not _is_within(candidate, resolved_folder):
        return None
    return candidate


def _find_canonical_emotion_files(folder: Path, resolved_folder: Path) -> dict[str, Path]:
    """Find regular non-symlink canonical ``<emotion>.wav`` files directly inside *folder*."""
    exact: dict[str, Path] = {}
    ci_matches: dict[str, list[Path]] = {emotion: [] for emotion in OMNI_EMOTIONS}
    expected_names = {f"{emotion}.wav": emotion for emotion in OMNI_EMOTIONS}
    try:
        children = sorted(folder.iterdir(), key=lambda p: p.name)
    except OSError:
        return {}
    for child in children:
        lower = child.name.lower()
        emotion = expected_names.get(lower)
        if emotion is None:
            continue
        if _is_reparse_or_symlink(child):
            continue
        try:
            if not child.is_file():
                continue
        except OSError:
            continue
        if not _is_within(child, resolved_folder):
            continue
        if child.name == f"{emotion}.wav":
            exact[emotion] = child
        else:
            ci_matches[emotion].append(child)

    resolved: dict[str, Path] = {}
    for emotion in OMNI_EMOTIONS:
        if emotion in exact:
            resolved[emotion] = exact[emotion]
        elif len(ci_matches[emotion]) == 1:
            resolved[emotion] = ci_matches[emotion][0]
    return resolved


def _find_extra_neutral_files(folder: Path, resolved_folder: Path) -> list[Path]:
    """Find regular non-symlink canonical ``neutral-<N>.wav`` (N >= 2) files sorted numerically."""
    exact: dict[int, Path] = {}
    ci_matches: dict[int, list[Path]] = {}
    try:
        children = sorted(folder.iterdir(), key=lambda p: p.name)
    except OSError:
        return []
    for child in children:
        match = _EXTRA_NEUTRAL_RE.fullmatch(child.name)
        if match is None:
            continue
        if _is_reparse_or_symlink(child):
            continue
        try:
            if not child.is_file():
                continue
        except OSError:
            continue
        if not _is_within(child, resolved_folder):
            continue
        index = int(match.group(1))
        if child.name == f"neutral-{index}.wav":
            exact[index] = child
        else:
            ci_matches.setdefault(index, []).append(child)

    result: list[Path] = []
    for index in sorted(set(exact) | set(ci_matches)):
        if index in exact:
            result.append(exact[index])
        elif len(ci_matches[index]) == 1:
            result.append(ci_matches[index][0])
    return result


@dataclass(frozen=True)
class _NeutralClip:
    path: Path
    sample_text: str = ""


@dataclass(frozen=True)
class _ParsedGroupedFolder:
    sort_key: tuple[int, str]
    folder: Path
    base: OmniSample
    variants: tuple[OmniSample, ...]
    has_manifest: bool = True
    base_audio_name: str = "neutral.wav"
    neutral_clips: tuple[_NeutralClip, ...] = ()
    explicit_supported_languages: tuple[str, ...] | None = None


@dataclass(frozen=True)
class _ParsedLegacyBase:
    mtime_ns: int
    folder: Path
    sample: OmniSample
    explicit_supported_languages: tuple[str, ...] | None = None


@dataclass(frozen=True)
class _ParsedLegacyVariant:
    mtime_ns: int
    folder: Path
    id: str
    raw_label: str
    language: str
    description: str
    sample_text: str
    preview: Path
    base_voice_id: str
    emotion: str

    @property
    def display_label(self) -> str:
        return f"{self.raw_label} [{self.emotion}]"


def _parse_extra_neutrals_from_entry(
    folder: Path,
    resolved_folder: Path,
    entry: dict[str, Any],
    primary_wav: Path,
) -> list[_NeutralClip]:
    seen: set[Path] = {primary_wav.resolve()}
    extras: list[_NeutralClip] = []

    raw_extra_texts_obj = entry.get("extra_sample_texts")
    extra_texts: dict[str, str] = {}
    if _is_str_dict(raw_extra_texts_obj):
        for fname, txt in raw_extra_texts_obj.items():
            if isinstance(txt, str) and len(txt.strip()) <= 300:
                extra_texts[fname] = txt.strip()

    if "extra_files" in entry or "extras" in entry:
        raw_list = entry.get("extra_files") if "extra_files" in entry else entry.get("extras")
        if not isinstance(raw_list, list):
            return []
        for item in cast(list[object], raw_list):
            if isinstance(item, str):
                extra_wav = _safe_child_file(folder, resolved_folder, item)
                if extra_wav is None:
                    continue
                resolved_extra = extra_wav.resolve()
                if resolved_extra in seen:
                    continue
                seen.add(resolved_extra)
                extras.append(_NeutralClip(path=extra_wav, sample_text=extra_texts.get(item, "")))
            elif _is_str_dict(item):
                raw_fname: object = item.get("file")
                extra_wav = _safe_child_file(folder, resolved_folder, raw_fname)
                if extra_wav is None:
                    continue
                resolved_extra = extra_wav.resolve()
                if resolved_extra in seen:
                    continue
                raw_txt = item.get("sample_text", item.get("text", ""))
                clip_txt = raw_txt.strip() if isinstance(raw_txt, str) and len(raw_txt.strip()) <= 300 else ""
                seen.add(resolved_extra)
                extras.append(_NeutralClip(path=extra_wav, sample_text=clip_txt))
        return extras

    for extra_wav in _find_extra_neutral_files(folder, resolved_folder):
        resolved_extra = extra_wav.resolve()
        if resolved_extra in seen:
            continue
        seen.add(resolved_extra)
        extras.append(_NeutralClip(path=extra_wav, sample_text=extra_texts.get(extra_wav.name, "")))
    return extras


def _parse_grouped_manifest(
    folder: Path,
    resolved_folder: Path,
    data: dict[str, Any],
    mtime_ns: int,
) -> _ParsedGroupedFolder | None:
    if data.get("format") != OMNI_PRESET_FORMAT:
        return None
    version = data.get("version")
    if isinstance(version, bool) or version != OMNI_PRESET_VERSION:
        return None

    base_id = data.get("id")
    label = data.get("label")
    language = data.get("language")
    description = data.get("description", "")
    sample_text = data.get("sample_text", data.get("text", ""))
    base_audio = data.get("base_audio", "neutral.wav")
    base_audio_rev = data.get("audio_revision", "")

    if (
        not _is_valid_opaque_id(base_id)
        or not isinstance(label, str)
        or not 1 <= len(label.strip()) <= 80
        or not isinstance(language, str)
        or not _OMNI_LANG_RE.fullmatch(language)
        or not isinstance(description, str)
        or not isinstance(sample_text, str)
        or len(sample_text.strip()) > 300
        or not _is_valid_audio_revision(base_audio_rev)
    ):
        return None

    base_wav = _safe_child_file(folder, resolved_folder, base_audio)
    if base_wav is None:
        return None

    raw_samples = data.get("samples")
    if raw_samples is not None and not _is_str_dict(raw_samples):
        return None

    parsed_supported = _parse_supported_languages_from_manifest(data, language)
    if parsed_supported is None:
        return None
    effective_supported, explicit_supported = parsed_supported

    clean_label = label.strip()
    clean_desc = description.strip()
    clean_text = sample_text.strip()
    base_sample = OmniSample(
        id=base_id,
        label=clean_label,
        language=language,
        description=clean_desc,
        sample_text=clean_text,
        preview=base_wav,
        audio_revision=base_audio_rev,
        supported_languages=effective_supported,
    )

    discovered_files = _find_canonical_emotion_files(folder, resolved_folder)
    variants: list[OmniSample] = []
    neutral_clips: list[_NeutralClip] = []
    seen_local_ids: set[str] = {base_id}

    for emotion in OMNI_EMOTIONS:
        if raw_samples is not None and emotion in raw_samples:
            entry = raw_samples[emotion]
            if entry is None:
                continue
            if not _is_str_dict(entry):
                continue
            file_name = entry.get("file", f"{emotion}.wav")
            wav_path = _safe_child_file(folder, resolved_folder, file_name)
            if wav_path is None:
                continue
            raw_vid = entry.get("id", "")
            if raw_vid == "":
                vid = _derived_variant_id(base_id, emotion)
            elif _is_valid_opaque_id(raw_vid):
                vid = raw_vid
            else:
                continue
            if vid in seen_local_ids:
                continue

            raw_vlabel = entry.get("label", "")
            if not isinstance(raw_vlabel, str):
                continue
            vlabel = raw_vlabel.strip() or f"{clean_label} [{emotion}]"
            if len(vlabel) > 100:
                continue

            raw_vlang = entry.get("language", "")
            if not isinstance(raw_vlang, str):
                continue
            vlang = raw_vlang.strip() or language
            if not _OMNI_LANG_RE.fullmatch(vlang) or not _language_matches(language, vlang):
                continue

            raw_vdesc = entry.get("description", "")
            raw_vtext = entry.get("sample_text", entry.get("text", ""))
            raw_vaudio_rev = entry.get("audio_revision", "")
            if (
                not isinstance(raw_vdesc, str)
                or not isinstance(raw_vtext, str)
                or len(raw_vtext.strip()) > 300
                or not _is_valid_audio_revision(raw_vaudio_rev)
            ):
                continue

            seen_local_ids.add(vid)
            clean_vtext = raw_vtext.strip()
            variants.append(
                OmniSample(
                    id=vid,
                    label=vlabel,
                    language=vlang,
                    description=raw_vdesc.strip(),
                    sample_text=clean_vtext,
                    preview=wav_path,
                    base_voice_id=base_id,
                    emotion=emotion,
                    audio_revision=raw_vaudio_rev,
                    supported_languages=effective_supported,
                )
            )
            if emotion == "neutral":
                neutral_clips = [
                    _NeutralClip(path=wav_path, sample_text=clean_vtext),
                    *_parse_extra_neutrals_from_entry(folder, resolved_folder, entry, wav_path),
                ]
        else:
            wav_path = discovered_files.get(emotion)
            if wav_path is None:
                continue
            vid = _derived_variant_id(base_id, emotion)
            if vid in seen_local_ids:
                continue
            seen_local_ids.add(vid)
            variants.append(
                OmniSample(
                    id=vid,
                    label=f"{clean_label} [{emotion}]",
                    language=language,
                    description="",
                    sample_text="",
                    preview=wav_path,
                    base_voice_id=base_id,
                    emotion=emotion,
                    supported_languages=effective_supported,
                )
            )
            if emotion == "neutral":
                seen_neutral: set[Path] = {wav_path.resolve()}
                extra_clips: list[_NeutralClip] = []
                for extra_wav in _find_extra_neutral_files(folder, resolved_folder):
                    resolved_extra = extra_wav.resolve()
                    if resolved_extra not in seen_neutral:
                        seen_neutral.add(resolved_extra)
                        extra_clips.append(_NeutralClip(path=extra_wav, sample_text=""))
                neutral_clips = [_NeutralClip(path=wav_path, sample_text=""), *extra_clips]

    return _ParsedGroupedFolder(
        sort_key=(mtime_ns, folder.name),
        folder=folder,
        base=base_sample,
        variants=tuple(variants),
        has_manifest=True,
        base_audio_name=base_wav.name,
        neutral_clips=tuple(neutral_clips),
        explicit_supported_languages=explicit_supported,
    )


def _parse_manual_folder(folder: Path, resolved_folder: Path) -> _ParsedGroupedFolder | None:
    clean_label = unicodedata.normalize("NFC", folder.name).strip()
    if not 1 <= len(clean_label) <= 80 or _has_control_chars(clean_label):
        return None
    emotion_files = _find_canonical_emotion_files(folder, resolved_folder)
    neutral_wav = emotion_files.get("neutral")
    if neutral_wav is None:
        return None

    base_id = _manual_base_id(folder.name)
    manual_supported = (_DEFAULT_MANUAL_LANGUAGE,)
    base_sample = OmniSample(
        id=base_id,
        label=clean_label,
        language=_DEFAULT_MANUAL_LANGUAGE,
        description="",
        sample_text="",
        preview=neutral_wav,
        supported_languages=manual_supported,
    )
    variants: list[OmniSample] = []
    for emotion in OMNI_EMOTIONS:
        wav_path = emotion_files.get(emotion)
        if wav_path is None:
            continue
        variants.append(
            OmniSample(
                id=_derived_variant_id(base_id, emotion),
                label=f"{clean_label} [{emotion}]",
                language=_DEFAULT_MANUAL_LANGUAGE,
                description="",
                sample_text="",
                preview=wav_path,
                base_voice_id=base_id,
                emotion=emotion,
                supported_languages=manual_supported,
            )
        )
    seen_neutral: set[Path] = {neutral_wav.resolve()}
    extra_clips: list[_NeutralClip] = []
    for extra_wav in _find_extra_neutral_files(folder, resolved_folder):
        resolved_extra = extra_wav.resolve()
        if resolved_extra not in seen_neutral:
            seen_neutral.add(resolved_extra)
            extra_clips.append(_NeutralClip(path=extra_wav, sample_text=""))
    neutral_clips = (_NeutralClip(path=neutral_wav, sample_text=""), *extra_clips)
    try:
        mtime_ns = neutral_wav.stat().st_mtime_ns
    except OSError:
        return None
    return _ParsedGroupedFolder(
        sort_key=(mtime_ns, folder.name),
        folder=folder,
        base=base_sample,
        variants=tuple(variants),
        has_manifest=False,
        base_audio_name=neutral_wav.name,
        neutral_clips=neutral_clips,
    )


def _parse_legacy_folder(
    folder: Path,
    resolved_folder: Path,
    data: dict[str, Any],
    mtime_ns: int,
) -> _ParsedLegacyBase | _ParsedLegacyVariant | None:
    wav = _safe_child_file(folder, resolved_folder, "reference.wav")
    if wav is None:
        return None

    label = data.get("label")
    lang = data.get("language")
    text = data.get("text")
    description = data.get("description", "")
    base_voice_id = data.get("base_voice_id", "")
    emotion = data.get("emotion", "")

    if (
        not isinstance(label, str)
        or not 1 <= len(label.strip()) <= 80
        or not isinstance(lang, str)
        or not _OMNI_LANG_RE.fullmatch(lang)
        or not isinstance(text, str)
        or not 1 <= len(text.strip()) <= 300
        or not isinstance(description, str)
        or not isinstance(base_voice_id, str)
        or not isinstance(emotion, str)
        or base_voice_id != base_voice_id.strip()
    ):
        return None

    parsed_supported = _parse_supported_languages_from_manifest(data, lang)
    if parsed_supported is None:
        return None
    effective_supported, explicit_supported = parsed_supported

    if not base_voice_id and not emotion:
        return _ParsedLegacyBase(
            mtime_ns=mtime_ns,
            folder=folder,
            sample=OmniSample(
                id=folder.name,
                label=label.strip(),
                language=lang,
                description=description.strip(),
                sample_text=text.strip(),
                preview=wav,
                supported_languages=effective_supported,
            ),
            explicit_supported_languages=explicit_supported,
        )
    if not base_voice_id or emotion not in _OMNI_EMOTION_SET or base_voice_id == folder.name:
        return None
    return _ParsedLegacyVariant(
        mtime_ns=mtime_ns,
        folder=folder,
        id=folder.name,
        raw_label=label.strip(),
        language=lang,
        description=description.strip(),
        sample_text=text.strip(),
        preview=wav,
        base_voice_id=base_voice_id,
        emotion=emotion,
    )


@dataclass(frozen=True)
class _CatalogScan:
    grouped: tuple[_ParsedGroupedFolder, ...]
    legacy_bases: tuple[_ParsedLegacyBase, ...]
    legacy_variants: tuple[_ParsedLegacyVariant, ...]
    skipped_legacy_folders: tuple[str, ...]


def _scan_voice_dir(voice_dir: Path | None) -> _CatalogScan:
    empty = _CatalogScan((), (), (), ())
    if voice_dir is None:
        return empty
    try:
        if not voice_dir.exists() or not voice_dir.is_dir():
            return empty
        resolved_root = voice_dir.resolve()
        entries = sorted(voice_dir.iterdir(), key=lambda p: p.name)
    except OSError:
        return empty

    grouped: list[_ParsedGroupedFolder] = []
    legacy_bases: list[_ParsedLegacyBase] = []
    legacy_variants: list[_ParsedLegacyVariant] = []
    skipped_legacy: list[str] = []

    for entry in entries:
        if entry.name.startswith("."):
            continue
        if _is_reparse_or_symlink(entry):
            if _OMNI_UUID_RE.fullmatch(entry.name):
                skipped_legacy.append(entry.name)
            continue
        try:
            if not entry.is_dir():
                continue
        except OSError:
            continue
        if not _is_within(entry, resolved_root):
            if _OMNI_UUID_RE.fullmatch(entry.name):
                skipped_legacy.append(entry.name)
            continue

        resolved_folder = entry.resolve()
        meta_path = entry / "voice.json"
        meta_exists = False
        try:
            os.lstat(meta_path)
            meta_exists = True
        except OSError:
            meta_exists = False

        if meta_exists:
            if _is_reparse_or_symlink(meta_path):
                if _OMNI_UUID_RE.fullmatch(entry.name):
                    skipped_legacy.append(entry.name)
                continue
            try:
                if not meta_path.is_file() or not _is_within(meta_path, resolved_folder):
                    if _OMNI_UUID_RE.fullmatch(entry.name):
                        skipped_legacy.append(entry.name)
                    continue
                mtime_ns = meta_path.stat().st_mtime_ns
                raw_meta: object = json.loads(meta_path.read_text(encoding="utf-8"))
            except (OSError, ValueError):
                if _OMNI_UUID_RE.fullmatch(entry.name):
                    skipped_legacy.append(entry.name)
                continue
            if not _is_str_dict(raw_meta):
                if _OMNI_UUID_RE.fullmatch(entry.name):
                    skipped_legacy.append(entry.name)
                continue

            if raw_meta.get("format") == OMNI_PRESET_FORMAT:
                parsed_grouped = _parse_grouped_manifest(entry, resolved_folder, raw_meta, mtime_ns)
                if parsed_grouped is not None:
                    grouped.append(parsed_grouped)
                continue

            if _OMNI_UUID_RE.fullmatch(entry.name):
                parsed_legacy = _parse_legacy_folder(entry, resolved_folder, raw_meta, mtime_ns)
                if isinstance(parsed_legacy, _ParsedLegacyBase):
                    legacy_bases.append(parsed_legacy)
                elif isinstance(parsed_legacy, _ParsedLegacyVariant):
                    legacy_variants.append(parsed_legacy)
                else:
                    skipped_legacy.append(entry.name)
                continue
            # Non-UUID folder with non-grouped voice.json -> ignore safely.
            continue

        # No voice.json: check for manually placed grouped folder with canonical WAVs.
        parsed_manual = _parse_manual_folder(entry, resolved_folder)
        if parsed_manual is not None:
            grouped.append(parsed_manual)
        elif _OMNI_UUID_RE.fullmatch(entry.name):
            skipped_legacy.append(entry.name)

    return _CatalogScan(
        grouped=tuple(grouped),
        legacy_bases=tuple(legacy_bases),
        legacy_variants=tuple(legacy_variants),
        skipped_legacy_folders=tuple(skipped_legacy),
    )


def read_omni_samples(voice_dir: Path | None) -> list[OmniSample]:
    """Read grouped, manual, and legacy OmniVoice samples from *voice_dir*.

    Strictly read-only: never writes files, never migrates or relocates folders,
    never invents transcripts, and safely ignores hidden directories, symlinks /
    reparse points, path-traversal attempts, corrupt manifests, and orphan files.
    Exposes at most one public base sample (``base_voice_id == ""`` and
    ``emotion == ""``) per preset folder.
    """
    scan = _scan_voice_dir(voice_dir)
    if not scan.grouped and not scan.legacy_bases:
        return []

    bases: list[OmniSample] = []
    variants: list[OmniSample] = []
    base_langs: dict[str, str] = {}
    base_supported_langs: dict[str, tuple[str, ...]] = {}
    seen_ids: set[str] = set()
    seen_variants: set[tuple[str, str]] = set()

    # Phase 1: Grouped presets (manifest-backed and manual canonical folders).
    # Sort by folder name for deterministic catalog ordering, while resolving any
    # accidental duplicate base_id by keeping the oldest manifest first.
    grouped_winners: list[_ParsedGroupedFolder] = []
    for item in sorted(scan.grouped, key=lambda g: g.sort_key):
        if item.base.id in seen_ids:
            continue
        seen_ids.add(item.base.id)
        base_langs[item.base.id] = item.base.language
        base_supported_langs[item.base.id] = item.base.supported_languages
        grouped_winners.append(item)

    grouped_winners.sort(key=lambda g: g.folder.name)
    for item in grouped_winners:
        bases.append(item.base)
        for variant in item.variants:
            pair = (variant.base_voice_id, variant.emotion)
            if variant.id in seen_ids or pair in seen_variants:
                continue
            seen_ids.add(variant.id)
            seen_variants.add(pair)
            variants.append(variant)

    # Phase 2: Legacy UUID base folders (skipping any base_id already published as grouped).
    for legacy_base in sorted(scan.legacy_bases, key=lambda b: b.folder.name):
        if legacy_base.sample.id in seen_ids:
            continue
        seen_ids.add(legacy_base.sample.id)
        base_langs[legacy_base.sample.id] = legacy_base.sample.language
        base_supported_langs[legacy_base.sample.id] = legacy_base.sample.supported_languages
        bases.append(legacy_base.sample)

    # Phase 3: Legacy UUID variant folders (oldest wins per (base_voice_id, emotion)).
    for legacy_var in sorted(scan.legacy_variants, key=lambda v: (v.mtime_ns, v.folder.name)):
        if legacy_var.id in seen_ids:
            continue
        base_lang = base_langs.get(legacy_var.base_voice_id)
        if base_lang is None or not _language_matches(base_lang, legacy_var.language):
            continue
        pair = (legacy_var.base_voice_id, legacy_var.emotion)
        if pair in seen_variants:
            continue
        seen_ids.add(legacy_var.id)
        seen_variants.add(pair)
        variants.append(
            OmniSample(
                id=legacy_var.id,
                label=legacy_var.display_label,
                language=legacy_var.language,
                description=legacy_var.description,
                sample_text=legacy_var.sample_text,
                preview=legacy_var.preview,
                base_voice_id=legacy_var.base_voice_id,
                emotion=legacy_var.emotion,
                supported_languages=base_supported_langs[legacy_var.base_voice_id],
            )
        )

    return bases + variants


def _update_digest_with_file(hasher: Any, rel_name: str, path: Path, st: os.stat_result) -> None:
    size = st.st_size
    hasher.update(f"{rel_name}\0{size}\0{st.st_mtime_ns}\0".encode("utf-8"))
    with path.open("rb") as fh:
        if size <= _DIGEST_SAMPLE_BYTES * 2:
            while chunk := fh.read(_DIGEST_SAMPLE_BYTES):
                hasher.update(chunk)
        else:
            hasher.update(fh.read(_DIGEST_SAMPLE_BYTES))
            mid = max(0, (size // 2) - (_DIGEST_SAMPLE_BYTES // 2))
            fh.seek(mid)
            hasher.update(fh.read(_DIGEST_SAMPLE_BYTES))
            fh.seek(max(0, size - _DIGEST_SAMPLE_BYTES))
            hasher.update(fh.read(_DIGEST_SAMPLE_BYTES))


def omni_voice_dir_digest(voice_dir: Path | None) -> str:
    """Compute a read-only digest of OmniVoice preset files for cache invalidation."""
    if voice_dir is None:
        return "missing"
    try:
        if not voice_dir.exists() or not voice_dir.is_dir():
            return "missing"
        resolved_root = voice_dir.resolve()
        entries = sorted(voice_dir.iterdir(), key=lambda p: p.name)
    except OSError:
        return "unreadable"

    hasher = hashlib.sha256()
    for folder in entries:
        if folder.name.startswith(".") or _is_reparse_or_symlink(folder):
            continue
        try:
            if not folder.is_dir() or not _is_within(folder, resolved_root):
                continue
            resolved_folder = folder.resolve()
            children = sorted(folder.iterdir(), key=lambda p: p.name)
        except OSError:
            continue
        has_files = False
        for child in children:
            if child.name.startswith(".") or _is_reparse_or_symlink(child):
                continue
            lower = child.name.lower()
            if lower != "voice.json" and not lower.endswith(".wav"):
                continue
            try:
                if not child.is_file() or not _is_within(child, resolved_folder):
                    continue
                st = child.stat()
                _update_digest_with_file(hasher, f"{folder.name}/{child.name}", child, st)
            except OSError:
                continue
            has_files = True
        if has_files:
            hasher.update(b"\n")
    return hasher.hexdigest()[:24]


def _get_process_lock(resolved_root: Path) -> threading.Lock:
    key = os.path.normcase(str(resolved_root))
    with _PROCESS_LOCKS_GUARD:
        lock = _PROCESS_LOCKS.get(key)
        if lock is None:
            lock = threading.Lock()
            _PROCESS_LOCKS[key] = lock
        return lock


@contextmanager
def _root_write_lock(root: Path) -> Generator[None, None, None]:
    """Serialize mutations to *root* across threads and processes without blocking readers."""
    resolved_root = root.resolve()
    thread_lock = _get_process_lock(resolved_root)
    lock_path = resolved_root / _WRITE_LOCK_FILE
    with thread_lock:
        deadline = time.monotonic() + _WRITE_LOCK_TIMEOUT_S
        acquired = False
        while True:
            try:
                fd = os.open(str(lock_path), os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
                try:
                    os.write(fd, f"{os.getpid()}\n".encode("ascii"))
                finally:
                    os.close(fd)
                acquired = True
                break
            except FileExistsError:
                try:
                    age = time.time() - lock_path.stat().st_mtime
                    if age > _WRITE_LOCK_STALE_S:
                        lock_path.unlink(missing_ok=True)
                        continue
                except OSError:
                    continue
                if time.monotonic() >= deadline:
                    raise TimeoutError(f"Không thể khóa thư mục giọng OmniVoice: {resolved_root}")
                time.sleep(0.01)
        try:
            yield
        finally:
            if acquired:
                try:
                    lock_path.unlink(missing_ok=True)
                except OSError:
                    pass


def _validate_wav_source(path: object, emotion: str) -> Path:
    if not isinstance(path, Path):
        raise ValueError(f"Đường dẫn mẫu '{emotion}' phải là đối tượng Path.")
    if _is_reparse_or_symlink(path):
        raise ValueError(f"Không chấp nhận liên kết (symlink/reparse) cho mẫu '{emotion}'.")
    try:
        if not path.is_file():
            raise ValueError(f"Không tìm thấy tệp WAV cho cảm xúc '{emotion}': {path}")
        size = path.stat().st_size
    except OSError as exc:
        raise ValueError(f"Không thể truy cập tệp WAV cho cảm xúc '{emotion}': {path}") from exc
    if size <= 0:
        raise ValueError(f"Tệp WAV cho cảm xúc '{emotion}' bị rỗng.")
    try:
        with wave.open(str(path), "rb") as wf:
            channels = wf.getnchannels()
            sampwidth = wf.getsampwidth()
            framerate = wf.getframerate()
            nframes = wf.getnframes()
            if channels < 1 or channels > 2 or sampwidth not in (1, 2, 3, 4) or framerate <= 0 or nframes <= 0:
                raise ValueError(f"Tệp WAV cho cảm xúc '{emotion}' có thông số âm thanh không hợp lệ.")
            if not wf.readframes(1):
                raise ValueError(f"Tệp WAV cho cảm xúc '{emotion}' không chứa dữ liệu âm thanh.")
    except (wave.Error, EOFError, OSError) as exc:
        raise ValueError(f"Tệp mẫu cho cảm xúc '{emotion}' không phải WAV PCM hợp lệ.") from exc
    return path


def _normalize_sample_inputs(
    samples: object,
    *,
    require_neutral: bool,
) -> dict[str, tuple[Path, ...]]:
    sample_map = _ensure_mapping(
        samples,
        "Bộ mẫu cảm xúc phải là ánh xạ từ tên cảm xúc sang đường dẫn WAV.",
    )
    raw_keys = frozenset(sample_map.keys())
    extra = sorted(str(k) for k in raw_keys if k not in _OMNI_EMOTION_SET)
    if extra:
        raise ValueError(
            f"Bộ mẫu chỉ chấp nhận các cảm xúc {list(OMNI_EMOTIONS)} (không hợp lệ: {extra})."
        )
    if require_neutral and "neutral" not in raw_keys:
        raise ValueError("Bộ mẫu phải có ít nhất một tệp WAV cho cảm xúc 'neutral'.")

    validated: dict[str, tuple[Path, ...]] = {}
    for emotion in OMNI_EMOTIONS:
        if emotion not in sample_map:
            continue
        raw_value = sample_map[emotion]
        if isinstance(raw_value, Path):
            validated[emotion] = (_validate_wav_source(raw_value, emotion),)
        elif isinstance(raw_value, Sequence) and not isinstance(raw_value, (str, bytes, bytearray)):
            seq = list(cast(Sequence[object], raw_value))
            if not seq:
                raise ValueError(f"Cảm xúc '{emotion}' phải có ít nhất một tệp WAV.")
            if emotion != "neutral" and len(seq) > 1:
                raise ValueError(
                    f"Chỉ cảm xúc 'neutral' mới hỗ trợ nhiều tệp WAV (nhận {len(seq)} tệp cho '{emotion}')."
                )
            validated[emotion] = tuple(_validate_wav_source(item, emotion) for item in seq)
        else:
            if emotion == "neutral":
                raise ValueError("Mẫu 'neutral' phải là Path hoặc danh sách Path WAV hợp lệ.")
            raise ValueError(f"Đường dẫn mẫu '{emotion}' phải là đối tượng Path.")
    return validated


def _normalize_remove_emotions(remove: object) -> frozenset[str]:
    if isinstance(remove, (str, bytes, bytearray)) or not isinstance(remove, Iterable):
        raise ValueError("Danh sách cảm xúc cần xóa phải là tập hợp tên cảm xúc hợp lệ.")
    result: set[str] = set()
    for item in cast(Iterable[object], remove):
        if not isinstance(item, str):
            raise ValueError(f"Tên cảm xúc cần xóa không hợp lệ: {item!r}.")
        if item == "neutral":
            raise ValueError("Không thể xóa cảm xúc 'neutral'; mỗi giọng cần ít nhất một mẫu neutral.")
        if item not in _OPTIONAL_EMOTION_SET:
            raise ValueError(f"Cảm xúc cần xóa không hợp lệ: {item!r}.")
        result.add(item)
    return frozenset(result)


def _validate_voice_id_arg(voice_id: object) -> str:
    if not isinstance(voice_id, str) or not voice_id.strip():
        raise ValueError("voice_id phải là chuỗi không rỗng.")
    return voice_id.strip()


def _validate_expected_revision_arg(expected_revision: object) -> str | None:
    if expected_revision is None:
        return None
    if not isinstance(expected_revision, str) or not expected_revision.strip():
        raise ValueError("expected_revision phải là chuỗi không rỗng hoặc None.")
    return expected_revision.strip()


def _validate_primary_neutral_arg(primary_neutral: object) -> int | None:
    if primary_neutral is None:
        return None
    if isinstance(primary_neutral, bool) or not isinstance(primary_neutral, int) or primary_neutral < 1:
        raise ValueError("primary_neutral phải là số nguyên >= 1.")
    return primary_neutral


def _validate_root_for_read(root: object) -> Path:
    root_path = _ensure_path(root, "Thư mục gốc giọng OmniVoice phải là Path.")
    if root_path.exists():
        if _is_reparse_or_symlink(root_path) or not root_path.is_dir():
            raise ValueError(f"Thư mục giọng OmniVoice không hợp lệ: {root_path}")
    return root_path


def _existing_name_keys(
    root: Path,
    *,
    exclude_folders: frozenset[Path] = frozenset(),
    exclude_base_id: str = "",
) -> set[str]:
    """Collect normalized case-insensitive keys of existing non-hidden entries and preset labels."""
    excluded_norm = {os.path.normcase(str(p.absolute())) for p in exclude_folders}
    keys: set[str] = set()
    try:
        for entry in root.iterdir():
            if entry.name.startswith("."):
                continue
            if os.path.normcase(str(entry.absolute())) in excluded_norm:
                continue
            keys.add(_name_key(entry.name))
    except OSError:
        pass
    for sample in read_omni_samples(root):
        if not sample.base_voice_id:
            if exclude_base_id and sample.id == exclude_base_id:
                continue
            keys.add(_name_key(sample.label))
    return keys


def _write_grouped_manifest(folder: Path, manifest: dict[str, Any]) -> None:
    payload = json.dumps(manifest, ensure_ascii=False, indent=2) + "\n"
    (folder / "voice.json").write_text(payload, encoding="utf-8")


def _safe_journal_child(root: Path, rel_path: object) -> Path | None:
    if not isinstance(rel_path, str) or not rel_path or "\x00" in rel_path:
        return None
    candidate = root / rel_path
    try:
        resolved_root = root.resolve()
        # Use absolute path check because target may not exist yet.
        abs_candidate = Path(os.path.normpath(str(resolved_root / rel_path)))
        if abs_candidate == resolved_root or not abs_candidate.is_relative_to(resolved_root):
            return None
        return candidate
    except OSError:
        return None


def _write_journal(root: Path, payload: dict[str, Any]) -> None:
    journal_path = root / _JOURNAL_FILE_NAME
    tmp_path = root / f".omni-journal-{uuid4().hex}.tmp"
    text = json.dumps(payload, ensure_ascii=False)
    try:
        tmp_path.write_text(text, encoding="utf-8")
        os.replace(tmp_path, journal_path)
    except BaseException:
        tmp_path.unlink(missing_ok=True)
        raise


def _clear_journal(root: Path) -> None:
    try:
        (root / _JOURNAL_FILE_NAME).unlink(missing_ok=True)
    except OSError:
        pass


def _cleanup_stale_staging_dirs(root: Path) -> None:
    now = time.time()
    try:
        for entry in root.iterdir():
            if _is_reparse_or_symlink(entry):
                continue
            if entry.name.startswith((".editing-", ".migrating-")) and entry.is_dir():
                shutil.rmtree(entry, ignore_errors=True)
            elif entry.name.startswith(".creating-") and entry.is_dir():
                try:
                    if now - entry.stat().st_mtime > _WRITE_LOCK_STALE_S:
                        shutil.rmtree(entry, ignore_errors=True)
                except OSError:
                    pass
            elif entry.name.startswith(".omni-journal-") and entry.name.endswith(".tmp"):
                try:
                    entry.unlink(missing_ok=True)
                except OSError:
                    pass
    except OSError:
        pass


def _recover_interrupted_journal(root: Path) -> None:
    """Recover from any prior interrupted update/delete under the root write lock."""
    journal_path = root / _JOURNAL_FILE_NAME
    if not _path_exists_or_link(journal_path):
        _cleanup_stale_staging_dirs(root)
        return
    if _is_reparse_or_symlink(journal_path):
        return
    try:
        raw: object = json.loads(journal_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        _clear_journal(root)
        _cleanup_stale_staging_dirs(root)
        return
    if not _is_str_dict(raw):
        _clear_journal(root)
        _cleanup_stale_staging_dirs(root)
        return

    op = raw.get("op")
    if op == "update":
        old_folder = _safe_journal_child(root, raw.get("old_folder"))
        final_target = _safe_journal_child(root, raw.get("final_target"))
        backup_swap = _safe_journal_child(root, raw.get("backup_swap"))
        staged = _safe_journal_child(root, raw.get("staged"))
        if backup_swap is not None and _path_exists_or_link(backup_swap):
            if final_target is not None and _path_exists_or_link(final_target):
                # Step B succeeded before crash: finish cleanup (roll forward).
                if not _is_reparse_or_symlink(backup_swap):
                    shutil.rmtree(backup_swap, ignore_errors=True)
            elif old_folder is not None and not _path_exists_or_link(old_folder):
                # Crashed between Step A and Step B: restore original folder (roll back).
                os.rename(backup_swap, old_folder)
        if staged is not None and _path_exists_or_link(staged) and not _is_reparse_or_symlink(staged):
            shutil.rmtree(staged, ignore_errors=True)
        _clear_journal(root)
    elif op == "update_legacy":
        final_target = _safe_journal_child(root, raw.get("final_target"))
        staged = _safe_journal_child(root, raw.get("staged"))
        raw_moves = raw.get("moves")
        moves: list[tuple[Path, Path]] = []
        if isinstance(raw_moves, list):
            for pair in cast(list[object], raw_moves):
                if isinstance(pair, list):
                    pair_items = cast(list[object], pair)
                    if len(pair_items) == 2:
                        src = _safe_journal_child(root, pair_items[0])
                        dst = _safe_journal_child(root, pair_items[1])
                        if src is not None and dst is not None:
                            moves.append((src, dst))
        if final_target is not None and _path_exists_or_link(final_target):
            # New grouped folder was published: finish archiving any remaining legacy originals.
            for src, dst in moves:
                if _path_exists_or_link(src):
                    dst.parent.mkdir(parents=True, exist_ok=True)
                    actual_dst = dst
                    while _path_exists_or_link(actual_dst):
                        actual_dst = dst.parent / f"{src.name}-{uuid4().hex[:8]}"
                    os.rename(src, actual_dst)
            if staged is not None and _path_exists_or_link(staged) and not _is_reparse_or_symlink(staged):
                shutil.rmtree(staged, ignore_errors=True)
        else:
            # New grouped folder was never published: restore any already-moved legacy originals.
            for src, dst in reversed(moves):
                if _path_exists_or_link(dst) and not _path_exists_or_link(src):
                    os.rename(dst, src)
            if staged is not None and _path_exists_or_link(staged) and not _is_reparse_or_symlink(staged):
                shutil.rmtree(staged, ignore_errors=True)
        _clear_journal(root)
    elif op == "delete":
        raw_moves = raw.get("moves")
        moves_del: list[tuple[Path, Path]] = []
        if isinstance(raw_moves, list):
            for pair in cast(list[object], raw_moves):
                if isinstance(pair, list):
                    pair_items = cast(list[object], pair)
                    if len(pair_items) == 2:
                        src = _safe_journal_child(root, pair_items[0])
                        dst = _safe_journal_child(root, pair_items[1])
                        if src is not None and dst is not None:
                            moves_del.append((src, dst))
        if any(_path_exists_or_link(dst) for _, dst in moves_del):
            # Delete already archived part of the preset: finish moving remaining folders.
            for src, dst in moves_del:
                if _path_exists_or_link(src):
                    dst.parent.mkdir(parents=True, exist_ok=True)
                    actual_dst = dst
                    while _path_exists_or_link(actual_dst):
                        actual_dst = dst.parent / f"{src.name}-{uuid4().hex[:8]}"
                    os.rename(src, actual_dst)
        _clear_journal(root)
    else:
        _clear_journal(root)

    _cleanup_stale_staging_dirs(root)


def create_omni_preset(
    root: Path,
    name: str,
    samples: Mapping[str, Path | Sequence[Path]],
    *,
    language: str = "vi",
    supported_languages: Sequence[str] | str | None = None,
) -> str:
    """Atomically create a grouped OmniVoice preset folder and return its stable base ID.

    Validates *name* (Windows-safe human folder name), *language*, optional
    explicit *supported_languages* tags (normalized canonical 14-edition codes),
    at least one ``neutral`` WAV clip (single :class:`Path` or non-empty
    ``Sequence[Path]``), and any optional emotion WAV sources (``happy``,
    ``sad``, ``angry``) before touching *root*. Only provided emotions are
    written and produce variants; no synthetic optional files are created.
    Stages into a hidden sibling directory and publishes atomically under a
    per-root write lock so concurrent callers cannot race or overwrite an
    existing preset.

    Raises:
        ValueError: On invalid *root*, *name*, *language*, *supported_languages*,
            missing ``neutral``, extra keys, or invalid/unreadable/symlinked
            source WAV files.
        FileExistsError: When a folder or preset with a conflicting name
            (including case-insensitive Windows collisions) already exists.
    """
    root = _ensure_path(root, "Thư mục gốc giọng OmniVoice phải là Path.")
    clean_name = validate_omni_preset_name(name)
    norm_lang = _normalize_language(language)
    norm_supported = (
        normalize_supported_languages(supported_languages)
        if supported_languages is not None
        else None
    )
    validated_sources = _normalize_sample_inputs(samples, require_neutral=True)

    if root.exists():
        if _is_reparse_or_symlink(root) or not root.is_dir():
            raise ValueError(f"Thư mục giọng OmniVoice không hợp lệ: {root}")
        name_key = _name_key(clean_name)
        target_precheck = root / clean_name
        if name_key in _existing_name_keys(root) or _path_exists_or_link(target_precheck):
            raise FileExistsError(f"Đã tồn tại bộ giọng trùng tên '{clean_name}'.")
    else:
        root.mkdir(parents=True, exist_ok=True)

    base_id = uuid4().hex
    neutral_sources = validated_sources["neutral"]
    neutral_extra_names = [f"neutral-{idx}.wav" for idx in range(2, len(neutral_sources) + 1)]

    samples_manifest: dict[str, Any] = {}
    neutral_entry: dict[str, Any] = {
        "file": "neutral.wav",
        "id": _derived_variant_id(base_id, "neutral"),
        "sample_text": "",
    }
    if neutral_extra_names:
        neutral_entry["extra_files"] = neutral_extra_names
    samples_manifest["neutral"] = neutral_entry

    for emotion in _OPTIONAL_EMOTIONS:
        if emotion in validated_sources:
            samples_manifest[emotion] = {
                "file": f"{emotion}.wav",
                "id": _derived_variant_id(base_id, emotion),
                "sample_text": "",
            }

    manifest: dict[str, Any] = {
        "format": OMNI_PRESET_FORMAT,
        "version": OMNI_PRESET_VERSION,
        "id": base_id,
        "label": clean_name,
        "language": norm_lang,
        "description": "",
        "sample_text": "",
        "base_audio": "neutral.wav",
        "samples": samples_manifest,
    }
    if norm_supported is not None:
        manifest["supported_languages"] = list(norm_supported)

    staged = root / f".creating-{uuid4().hex}"
    try:
        staged.mkdir(parents=False, exist_ok=False)
        shutil.copyfile(neutral_sources[0], staged / "neutral.wav")
        for idx, extra_src in enumerate(neutral_sources[1:], start=2):
            shutil.copyfile(extra_src, staged / f"neutral-{idx}.wav")
        for emotion in _OPTIONAL_EMOTIONS:
            if emotion in validated_sources:
                shutil.copyfile(validated_sources[emotion][0], staged / f"{emotion}.wav")
        _write_grouped_manifest(staged, manifest)

        with _root_write_lock(root):
            _recover_interrupted_journal(root)
            target = root / clean_name
            name_key = _name_key(clean_name)
            if name_key in _existing_name_keys(root) or _path_exists_or_link(target):
                raise FileExistsError(f"Đã tồn tại bộ giọng trùng tên '{clean_name}'.")
            try:
                os.rename(staged, target)
            except (FileExistsError, PermissionError) as exc:
                if target.exists() or name_key in _existing_name_keys(root):
                    raise FileExistsError(f"Đã tồn tại bộ giọng trùng tên '{clean_name}'.") from exc
                raise
    except BaseException:
        if staged.exists():
            shutil.rmtree(staged, ignore_errors=True)
        raise

    return base_id


@dataclass(frozen=True)
class _ResolvedPreset:
    kind: str  # "grouped" | "manual" | "legacy"
    base: OmniSample
    variants: dict[str, OmniSample]
    neutral_clips: tuple[_NeutralClip, ...]
    primary_folder: Path
    grouped_folder: _ParsedGroupedFolder | None = None
    legacy_variants: tuple[_ParsedLegacyVariant, ...] = ()
    all_legacy_folders: tuple[Path, ...] = ()
    explicit_supported_languages: tuple[str, ...] | None = None


def _resolve_preset(root: Path, voice_id: str) -> _ResolvedPreset | None:
    """Resolve one base preset by *voice_id* using canonical scanner precedence."""
    scan = _scan_voice_dir(root)
    if not scan.grouped and not scan.legacy_bases:
        return None

    seen_ids: set[str] = set()
    grouped_winners: list[_ParsedGroupedFolder] = []
    for item in sorted(scan.grouped, key=lambda g: g.sort_key):
        if item.base.id in seen_ids:
            continue
        seen_ids.add(item.base.id)
        grouped_winners.append(item)

    # Check if voice_id is a winning grouped or manual base preset.
    for item in grouped_winners:
        if item.base.id != voice_id:
            continue
        variants_map: dict[str, OmniSample] = {}
        local_ids: set[str] = {item.base.id}
        for var in item.variants:
            if var.id in local_ids or var.emotion in variants_map:
                continue
            local_ids.add(var.id)
            variants_map[var.emotion] = var
        # Collect any stray legacy folders pointing to the same base_id.
        stray_legacy: list[Path] = []
        for lb in scan.legacy_bases:
            if lb.sample.id == voice_id:
                stray_legacy.append(lb.folder)
        for lv in scan.legacy_variants:
            if lv.base_voice_id == voice_id:
                stray_legacy.append(lv.folder)
                if (
                    lv.emotion not in variants_map
                    and lv.id not in local_ids
                    and _language_matches(item.base.language, lv.language)
                ):
                    local_ids.add(lv.id)
                    variants_map[lv.emotion] = OmniSample(
                        id=lv.id,
                        label=lv.display_label,
                        language=lv.language,
                        description=lv.description,
                        sample_text=lv.sample_text,
                        preview=lv.preview,
                        base_voice_id=lv.base_voice_id,
                        emotion=lv.emotion,
                        supported_languages=item.base.supported_languages,
                    )
        neutral_clips = item.neutral_clips
        if not neutral_clips and "neutral" in variants_map:
            neutral_var = variants_map["neutral"]
            neutral_clips = (_NeutralClip(path=neutral_var.preview, sample_text=neutral_var.sample_text),)
        return _ResolvedPreset(
            kind="grouped" if item.has_manifest else "manual",
            base=item.base,
            variants=variants_map,
            neutral_clips=neutral_clips,
            primary_folder=item.folder,
            grouped_folder=item,
            all_legacy_folders=tuple(stray_legacy),
            explicit_supported_languages=item.explicit_supported_languages,
        )

    # Check if voice_id is a winning legacy UUID base preset.
    legacy_base = next((b for b in sorted(scan.legacy_bases, key=lambda b: b.folder.name) if b.sample.id == voice_id), None)
    if legacy_base is None:
        return None

    # Build global seen_ids from grouped winners + all legacy bases (matching read_omni_samples).
    global_seen_ids = set(seen_ids)
    for item in grouped_winners:
        for var in item.variants:
            global_seen_ids.add(var.id)
    for lb in scan.legacy_bases:
        global_seen_ids.add(lb.sample.id)

    variants_map = {}
    matching_legacy_vars: list[_ParsedLegacyVariant] = []
    for lv in sorted(scan.legacy_variants, key=lambda v: (v.mtime_ns, v.folder.name)):
        if lv.base_voice_id != voice_id:
            continue
        matching_legacy_vars.append(lv)
        if lv.id in global_seen_ids:
            continue
        if not _language_matches(legacy_base.sample.language, lv.language):
            continue
        if lv.emotion in variants_map:
            continue
        global_seen_ids.add(lv.id)
        variants_map[lv.emotion] = OmniSample(
            id=lv.id,
            label=lv.display_label,
            language=lv.language,
            description=lv.description,
            sample_text=lv.sample_text,
            preview=lv.preview,
            base_voice_id=lv.base_voice_id,
            emotion=lv.emotion,
            supported_languages=legacy_base.sample.supported_languages,
        )

    neutral_clips_legacy: tuple[_NeutralClip, ...] = ()
    if "neutral" in variants_map:
        nv = variants_map["neutral"]
        neutral_clips_legacy = (_NeutralClip(path=nv.preview, sample_text=nv.sample_text),)

    return _ResolvedPreset(
        kind="legacy",
        base=legacy_base.sample,
        variants=variants_map,
        neutral_clips=neutral_clips_legacy,
        primary_folder=legacy_base.folder,
        legacy_variants=tuple(matching_legacy_vars),
        all_legacy_folders=(legacy_base.folder, *(lv.folder for lv in matching_legacy_vars)),
        explicit_supported_languages=legacy_base.explicit_supported_languages,
    )


def _compute_preset_revision(preset: _ResolvedPreset) -> str:
    hasher = hashlib.sha256()
    hasher.update(b"omni-preset-rev-v1\0")
    explicit_flag = "1" if preset.explicit_supported_languages is not None else "0"
    supported_sig = ",".join(preset.base.supported_languages)
    hasher.update(
        (
            f"{preset.kind}\0{preset.primary_folder.name}\0"
            f"{preset.base.id}\0{preset.base.label}\0{preset.base.language}\0"
            f"supported:{explicit_flag}:{supported_sig}\0"
            f"{preset.base.description}\0{preset.base.sample_text}\0"
        ).encode("utf-8")
    )
    if preset.grouped_folder is not None:
        hasher.update(f"base_audio:{preset.grouped_folder.base_audio_name}\0".encode("utf-8"))
    hasher.update(f"base_wav:{_sha256_file(preset.base.preview)}\0".encode("utf-8"))
    for idx, clip in enumerate(preset.neutral_clips, start=1):
        hasher.update(
            f"neutral:{idx}:{clip.path.name}:{clip.sample_text}:{_sha256_file(clip.path)}\0".encode("utf-8")
        )
    for emotion in OMNI_EMOTIONS:
        var = preset.variants.get(emotion)
        if var is None:
            hasher.update(f"var:{emotion}:none\0".encode("utf-8"))
        else:
            hasher.update(
                (
                    f"var:{emotion}:{var.id}:{var.label}:{var.language}:"
                    f"{var.description}:{var.sample_text}:{var.preview.name}:"
                    f"{_sha256_file(var.preview)}\0"
                ).encode("utf-8")
            )
    return hasher.hexdigest()[:32]


def _preset_detail_dict(preset: _ResolvedPreset) -> dict[str, Any]:
    neutral_count = len(preset.neutral_clips) if preset.neutral_clips else 1
    return {
        "id": preset.base.id,
        "label": preset.base.label,
        "language": preset.base.language,
        "supported_languages": list(preset.base.supported_languages),
        "revision": _compute_preset_revision(preset),
        "samples": {
            "neutral": neutral_count,
            "happy": 1 if "happy" in preset.variants else 0,
            "sad": 1 if "sad" in preset.variants else 0,
            "angry": 1 if "angry" in preset.variants else 0,
        },
    }


def get_omni_preset(root: Path, voice_id: str) -> dict[str, Any]:
    """Read a single OmniVoice base preset's detail metadata and revision without modifying disk.

    Raises:
        ValueError: On invalid *root* or *voice_id*.
        FileNotFoundError: When *voice_id* is unknown or refers to a non-base emotion variant.
    """
    root_path = _validate_root_for_read(root)
    clean_id = _validate_voice_id_arg(voice_id)
    if not root_path.exists():
        raise FileNotFoundError(f"Không tìm thấy bộ giọng OmniVoice '{clean_id}'.")
    preset = _resolve_preset(root_path, clean_id)
    if preset is None:
        raise FileNotFoundError(f"Không tìm thấy bộ giọng gốc OmniVoice '{clean_id}'.")
    return _preset_detail_dict(preset)


def _unique_variant_id(base_id: str, emotion: str, used_ids: set[str]) -> str:
    candidate = _derived_variant_id(base_id, emotion)
    counter = 1
    while candidate in used_ids:
        candidate = hashlib.sha256(
            f"omni-variant-v1:{base_id}:{emotion}:{counter}".encode("utf-8")
        ).hexdigest()[:32]
        counter += 1
    used_ids.add(candidate)
    return candidate


def _copy_regular_tree(src_dir: Path, dst_dir: Path, resolved_src_root: Path) -> None:
    dst_dir.mkdir(parents=True, exist_ok=True)
    try:
        children = sorted(src_dir.iterdir(), key=lambda p: p.name)
    except OSError:
        return
    for child in children:
        if _is_reparse_or_symlink(child):
            continue
        if not _is_within(child, resolved_src_root):
            continue
        try:
            if child.is_file():
                shutil.copyfile(child, dst_dir / child.name)
            elif child.is_dir():
                _copy_regular_tree(child, dst_dir / child.name, resolved_src_root)
        except OSError:
            continue


def _copy_unrelated_entries(src_folder: Path, dst_folder: Path, skip_names_lower: set[str]) -> None:
    resolved_src = src_folder.resolve()
    try:
        children = sorted(src_folder.iterdir(), key=lambda p: p.name)
    except OSError:
        return
    for child in children:
        if child.name.lower() in skip_names_lower:
            continue
        if _is_reparse_or_symlink(child):
            continue
        if not _is_within(child, resolved_src):
            continue
        if child.is_file():
            shutil.copyfile(child, dst_folder / child.name)
        elif child.is_dir():
            _copy_regular_tree(child, dst_folder / child.name, resolved_src)


def _resolve_updated_variant_label(
    existing: OmniSample | None,
    *,
    old_base_label: str,
    emotion: str,
) -> str | None:
    if existing is None:
        return None
    default_old = f"{old_base_label} [{emotion}]"
    if existing.label == default_old:
        return None
    return existing.label


def update_omni_preset(
    root: Path,
    voice_id: str,
    *,
    name: str | None = None,
    samples: Mapping[str, Path | Sequence[Path]] | None = None,
    remove: Iterable[str] = (),
    primary_neutral: int | None = None,
    expected_revision: str | None = None,
    supported_languages: Sequence[str] | str | None = None,
) -> dict[str, Any]:
    """Atomically update an existing OmniVoice base preset and return its updated detail dict.

    Supports renaming (including case-only rename on Windows), selecting a retained
    neutral clip as primary (1-based *primary_neutral*), replacing the whole neutral
    set in input order, adding/replacing/removing optional emotions (``happy``,
    ``sad``, ``angry``), and updating speaker-level *supported_languages* tags
    (including tag-only edits). Preserves stable base and pre-existing internal
    variant IDs, metadata, distinct legacy ``base.wav``, transcripts for unchanged
    audio, and unrelated files inside the preset folder without touching unrelated
    presets or ``.legacy-backup``.

    Raises:
        ValueError: On invalid arguments, removing ``neutral``, combining
            ``samples['neutral']`` with *primary_neutral*, out-of-range
            *primary_neutral*, invalid *supported_languages*, or invalid WAV files.
        FileNotFoundError: When *voice_id* is unknown or refers to a non-base variant.
        OmniPresetConflictError: When *expected_revision* does not match current state.
        FileExistsError: When renaming collides with another preset or folder name.
    """
    root_path = _validate_root_for_read(root)
    clean_id = _validate_voice_id_arg(voice_id)
    clean_expected_rev = _validate_expected_revision_arg(expected_revision)
    clean_new_name = validate_omni_preset_name(name) if name is not None else None
    norm_supported = (
        normalize_supported_languages(supported_languages)
        if supported_languages is not None
        else None
    )
    normalized_samples = _normalize_sample_inputs(samples, require_neutral=False) if samples is not None else {}
    remove_set = _normalize_remove_emotions(remove)

    overlap = sorted(set(normalized_samples) & set(remove_set))
    if overlap:
        raise ValueError(f"Không thể đồng thời cập nhật và xóa cùng cảm xúc: {overlap}.")

    clean_primary_neutral = _validate_primary_neutral_arg(primary_neutral)
    if clean_primary_neutral is not None and "neutral" in normalized_samples:
        raise ValueError("Không thể đồng thời thay toàn bộ mẫu neutral và chọn primary_neutral.")

    if not root_path.exists():
        raise FileNotFoundError(f"Không tìm thấy bộ giọng OmniVoice '{clean_id}'.")

    with _root_write_lock(root_path):
        _recover_interrupted_journal(root_path)
        preset = _resolve_preset(root_path, clean_id)
        if preset is None:
            raise FileNotFoundError(f"Không tìm thấy bộ giọng gốc OmniVoice '{clean_id}'.")

        current_rev = _compute_preset_revision(preset)
        if clean_expected_rev is not None and current_rev != clean_expected_rev:
            raise OmniPresetConflictError(
                f"Bộ giọng '{clean_id}' đã bị thay đổi (revision hiện tại: {current_rev}, kỳ vọng: {clean_expected_rev})."
            )

        current_neutral_count = len(preset.neutral_clips) if preset.neutral_clips else 1
        if clean_primary_neutral is not None and clean_primary_neutral > current_neutral_count:
            raise ValueError(
                f"primary_neutral={clean_primary_neutral} vượt quá số mẫu neutral hiện có ({current_neutral_count})."
            )

        effective_remove = frozenset(e for e in remove_set if e in preset.variants)
        name_changed = clean_new_name is not None and (
            clean_new_name != preset.base.label
            or (preset.kind != "legacy" and clean_new_name != preset.primary_folder.name)
            or preset.kind == "legacy"
        )
        primary_changed = clean_primary_neutral is not None and clean_primary_neutral > 1
        tags_changed = (
            norm_supported is not None
            and preset.explicit_supported_languages != norm_supported
        )
        if (
            not name_changed
            and not normalized_samples
            and not effective_remove
            and not primary_changed
            and not tags_changed
        ):
            return _preset_detail_dict(preset)
        result_explicit_supported = (
            norm_supported if norm_supported is not None else preset.explicit_supported_languages
        )

        own_folders: frozenset[Path] = (
            frozenset(preset.all_legacy_folders)
            if preset.kind == "legacy"
            else frozenset((preset.primary_folder, *preset.all_legacy_folders))
        )
        other_name_keys = _existing_name_keys(
            root_path,
            exclude_folders=own_folders,
            exclude_base_id=preset.base.id,
        )

        old_base_label = preset.base.label
        new_label = clean_new_name if clean_new_name is not None else old_base_label

        if clean_new_name is not None:
            new_key = _name_key(clean_new_name)
            if new_key in other_name_keys:
                raise FileExistsError(f"Đã tồn tại bộ giọng trùng tên '{clean_new_name}'.")
            target_folder_name = clean_new_name
            target_folder = root_path / target_folder_name
            same_folder_ci = (
                preset.kind != "legacy"
                and _name_key(target_folder_name) == _name_key(preset.primary_folder.name)
            )
            if not same_folder_ci and _path_exists_or_link(target_folder):
                if os.path.normcase(str(target_folder.absolute())) not in {
                    os.path.normcase(str(p.absolute())) for p in own_folders
                }:
                    raise FileExistsError(f"Đã tồn tại bộ giọng trùng tên '{clean_new_name}'.")
        elif preset.kind in ("grouped", "manual"):
            target_folder_name = preset.primary_folder.name
            target_folder = preset.primary_folder
        else:
            target_folder_name = _sanitize_folder_name_for_migration(
                preset.base.label,
                preset.base.id,
                set(other_name_keys),
            )
            target_folder = root_path / target_folder_name

        # Read current audio hashes to preserve distinct base.wav and transcripts for unchanged audio.
        old_base_bytes = preset.base.preview.read_bytes()
        old_base_hash = hashlib.sha256(old_base_bytes).hexdigest()

        old_neutral_variant = preset.variants.get("neutral")
        if preset.kind == "legacy":
            has_distinct_base = (
                old_neutral_variant is None
                or old_base_bytes != old_neutral_variant.preview.read_bytes()
            )
        elif preset.grouped_folder is not None and preset.grouped_folder.has_manifest:
            if old_neutral_variant is None:
                has_distinct_base = True
            else:
                has_distinct_base = preset.base.preview.resolve() != old_neutral_variant.preview.resolve()
        else:
            has_distinct_base = False

        # Determine resulting neutral clips list: [(bytes, sha256, sample_text)]
        old_primary_hash = (
            _sha256_file(preset.neutral_clips[0].path)
            if preset.neutral_clips
            else old_base_hash
        )
        old_primary_text = (
            preset.neutral_clips[0].sample_text
            if preset.neutral_clips
            else ""
        )
        new_neutral_items: list[tuple[bytes, str, str]] = []
        if "neutral" in normalized_samples:
            for idx, src_path in enumerate(normalized_samples["neutral"]):
                raw_bytes = src_path.read_bytes()
                digest = hashlib.sha256(raw_bytes).hexdigest()
                clip_text = old_primary_text if idx == 0 and digest == old_primary_hash else ""
                new_neutral_items.append((raw_bytes, digest, clip_text))
        elif preset.neutral_clips:
            existing_items = [
                (
                    clip.path.read_bytes(),
                    _sha256_file(clip.path),
                    clip.sample_text,
                )
                for clip in preset.neutral_clips
            ]
            if clean_primary_neutral is not None and clean_primary_neutral > 1:
                chosen = clean_primary_neutral - 1
                new_neutral_items = [
                    existing_items[chosen],
                    *existing_items[:chosen],
                    *existing_items[chosen + 1 :],
                ]
            else:
                new_neutral_items = existing_items

        primary_neutral_changed = bool(new_neutral_items) and (
            primary_changed
            or (
                "neutral" in normalized_samples
                and (old_neutral_variant is None or new_neutral_items[0][1] != old_primary_hash)
            )
        )

        # Determine base_audio, base sample_text, and base audio_revision.
        files_to_write: dict[str, bytes] = {}
        new_base_text = preset.base.sample_text
        if not new_neutral_items:
            # Legacy base-only preset where neutral was not added/replaced: preserve base.wav only.
            base_audio_name = (
                preset.grouped_folder.base_audio_name
                if preset.grouped_folder is not None and preset.grouped_folder.has_manifest
                else "base.wav"
            )
            files_to_write[base_audio_name] = old_base_bytes
            new_base_hash = old_base_hash
        elif has_distinct_base and old_neutral_variant is not None and not primary_neutral_changed:
            # Distinct legacy base.wav alongside a separate neutral variant on unrelated edits or
            # secondary-neutral additions: preserve base.wav untouched as public base audio.
            base_audio_name = (
                preset.grouped_folder.base_audio_name
                if preset.grouped_folder is not None and preset.grouped_folder.has_manifest
                else "base.wav"
            )
            if base_audio_name.lower() == "neutral.wav":
                base_audio_name = "base.wav"
            files_to_write[base_audio_name] = old_base_bytes
            new_base_hash = old_base_hash
        else:
            # Base audio shares neutral.wav (including when a distinct legacy base.wav preset has
            # its primary neutral explicitly replaced or promoted so public preview/narration uses it).
            base_audio_name = "neutral.wav"
            primary_hash = new_neutral_items[0][1]
            primary_text = new_neutral_items[0][2]
            new_base_hash = primary_hash
            if primary_hash != old_base_hash or primary_changed:
                new_base_text = primary_text
            if primary_hash != old_base_hash and has_distinct_base:
                archival_name = (
                    preset.grouped_folder.base_audio_name
                    if preset.grouped_folder is not None
                    and preset.grouped_folder.has_manifest
                    and preset.grouped_folder.base_audio_name.lower() != "neutral.wav"
                    else "base.wav"
                )
                if (
                    archival_name.lower() not in {"neutral.wav", "happy.wav", "sad.wav", "angry.wav"}
                    and _EXTRA_NEUTRAL_RE.fullmatch(archival_name) is None
                ):
                    files_to_write[archival_name] = old_base_bytes

        if new_base_hash != old_base_hash or new_base_text.strip() != preset.base.sample_text.strip():
            new_base_audio_rev = _conditioning_revision(new_base_hash, new_base_text)
        else:
            new_base_audio_rev = preset.base.audio_revision

        used_ids: set[str] = {preset.base.id}
        for existing_var in preset.variants.values():
            used_ids.add(existing_var.id)

        samples_manifest: dict[str, Any] = {}
        if new_neutral_items:
            files_to_write["neutral.wav"] = new_neutral_items[0][0]
            extra_names: list[str] = []
            extra_texts: dict[str, str] = {}
            for idx, (clip_bytes, _clip_hash, clip_text) in enumerate(new_neutral_items[1:], start=2):
                fname = f"neutral-{idx}.wav"
                files_to_write[fname] = clip_bytes
                extra_names.append(fname)
                if clip_text:
                    extra_texts[fname] = clip_text

            neutral_vid = (
                old_neutral_variant.id
                if old_neutral_variant is not None
                else _unique_variant_id(preset.base.id, "neutral", used_ids)
            )
            new_neutral_hash = new_neutral_items[0][1]
            new_neutral_text = new_neutral_items[0][2]
            if old_neutral_variant is None:
                neutral_audio_rev = _conditioning_revision(new_neutral_hash, new_neutral_text)
            else:
                old_neutral_hash = _sha256_file(old_neutral_variant.preview)
                if (
                    new_neutral_hash != old_neutral_hash
                    or new_neutral_text.strip() != old_neutral_variant.sample_text.strip()
                ):
                    neutral_audio_rev = _conditioning_revision(new_neutral_hash, new_neutral_text)
                else:
                    neutral_audio_rev = old_neutral_variant.audio_revision

            neutral_entry: dict[str, Any] = {
                "file": "neutral.wav",
                "id": neutral_vid,
                "sample_text": new_neutral_text,
            }
            if neutral_audio_rev:
                neutral_entry["audio_revision"] = neutral_audio_rev
            custom_nlabel = _resolve_updated_variant_label(
                old_neutral_variant,
                old_base_label=old_base_label,
                emotion="neutral",
            )
            if custom_nlabel is not None:
                neutral_entry["label"] = custom_nlabel
            if old_neutral_variant is not None and old_neutral_variant.language != preset.base.language:
                neutral_entry["language"] = old_neutral_variant.language
            if old_neutral_variant is not None and old_neutral_variant.description:
                neutral_entry["description"] = old_neutral_variant.description
            if extra_names:
                neutral_entry["extra_files"] = extra_names
            if extra_texts:
                neutral_entry["extra_sample_texts"] = extra_texts
            samples_manifest["neutral"] = neutral_entry

        for emotion in _OPTIONAL_EMOTIONS:
            if emotion in remove_set:
                continue
            existing_variant: OmniSample | None = preset.variants.get(emotion)
            if emotion in normalized_samples:
                new_bytes = normalized_samples[emotion][0].read_bytes()
                new_hash = hashlib.sha256(new_bytes).hexdigest()
                target_fname = f"{emotion}.wav"
                files_to_write[target_fname] = new_bytes
                if existing_variant is not None:
                    old_hash = _sha256_file(existing_variant.preview)
                    v_text = existing_variant.sample_text if new_hash == old_hash else ""
                    vid = existing_variant.id
                    if new_hash != old_hash or v_text.strip() != existing_variant.sample_text.strip():
                        v_audio_rev = _conditioning_revision(new_hash, v_text)
                    else:
                        v_audio_rev = existing_variant.audio_revision
                else:
                    v_text = ""
                    vid = _unique_variant_id(preset.base.id, emotion, used_ids)
                    # Always stamp newly added/re-added optional variants so re-adding with the same
                    # deterministic ID never reuses cached clips from an earlier removed reference.
                    v_audio_rev = _conditioning_revision(new_hash, v_text)
                entry_dict: dict[str, Any] = {
                    "file": target_fname,
                    "id": vid,
                    "sample_text": v_text,
                }
                if v_audio_rev:
                    entry_dict["audio_revision"] = v_audio_rev
                custom_vlabel = _resolve_updated_variant_label(
                    existing_variant,
                    old_base_label=old_base_label,
                    emotion=emotion,
                )
                if custom_vlabel is not None:
                    entry_dict["label"] = custom_vlabel
                if existing_variant is not None and existing_variant.language != preset.base.language:
                    entry_dict["language"] = existing_variant.language
                if existing_variant is not None and existing_variant.description:
                    entry_dict["description"] = existing_variant.description
                samples_manifest[emotion] = entry_dict
            elif existing_variant is not None:
                target_fname = (
                    existing_variant.preview.name
                    if preset.kind == "grouped"
                    and existing_variant.preview.parent.resolve() == preset.primary_folder.resolve()
                    else f"{emotion}.wav"
                )
                files_to_write[target_fname] = existing_variant.preview.read_bytes()
                entry_dict = {
                    "file": target_fname,
                    "id": existing_variant.id,
                    "sample_text": existing_variant.sample_text,
                }
                if existing_variant.audio_revision:
                    entry_dict["audio_revision"] = existing_variant.audio_revision
                custom_vlabel = _resolve_updated_variant_label(
                    existing_variant,
                    old_base_label=old_base_label,
                    emotion=emotion,
                )
                if custom_vlabel is not None:
                    entry_dict["label"] = custom_vlabel
                if existing_variant.language != preset.base.language:
                    entry_dict["language"] = existing_variant.language
                if existing_variant.description:
                    entry_dict["description"] = existing_variant.description
                samples_manifest[emotion] = entry_dict

        new_manifest: dict[str, Any] = {
            "format": OMNI_PRESET_FORMAT,
            "version": OMNI_PRESET_VERSION,
            "id": preset.base.id,
            "label": new_label,
            "language": preset.base.language,
            "description": preset.base.description,
            "sample_text": new_base_text,
            "base_audio": base_audio_name,
            "samples": samples_manifest,
        }
        if result_explicit_supported is not None:
            new_manifest["supported_languages"] = list(result_explicit_supported)
        if new_base_audio_rev:
            new_manifest["audio_revision"] = new_base_audio_rev

        # Collect managed filenames to exclude when copying unrelated user files.
        managed_skip_lower: set[str] = {"voice.json", *(k.lower() for k in files_to_write)}
        if preset.kind == "legacy":
            managed_skip_lower.add("reference.wav")
        else:
            managed_skip_lower.add(preset.base.preview.name.lower())
            for clip in preset.neutral_clips:
                managed_skip_lower.add(clip.path.name.lower())
            for var in preset.variants.values():
                if var.preview.parent.resolve() == preset.primary_folder.resolve():
                    managed_skip_lower.add(var.preview.name.lower())
            if "neutral" in normalized_samples or primary_changed:
                for extra_wav in _find_extra_neutral_files(preset.primary_folder, preset.primary_folder.resolve()):
                    managed_skip_lower.add(extra_wav.name.lower())

        staged = root_path / f".editing-{uuid4().hex}"
        try:
            staged.mkdir(parents=False, exist_ok=False)
            _copy_unrelated_entries(preset.primary_folder, staged, managed_skip_lower)
            for fname, payload in files_to_write.items():
                (staged / fname).write_bytes(payload)
            _write_grouped_manifest(staged, new_manifest)

            # Verify staged manifest parses cleanly before committing.
            staged_meta_path = staged / "voice.json"
            parsed_check = _parse_grouped_manifest(
                staged,
                staged.resolve(),
                new_manifest,
                staged_meta_path.stat().st_mtime_ns,
            )
            if parsed_check is None or parsed_check.base.id != preset.base.id:
                raise RuntimeError(f"Xác minh thư mục tạm thất bại khi cập nhật giọng '{clean_id}'.")

            if preset.kind == "legacy":
                backup_root = root_path / DEFAULT_BACKUP_DIR_NAME
                backup_plan: list[tuple[Path, Path]] = []
                reserved_backup: set[str] = set()
                for leg_folder in preset.all_legacy_folders:
                    cand = backup_root / leg_folder.name
                    while _path_exists_or_link(cand) or cand.name in reserved_backup:
                        cand = backup_root / f"{leg_folder.name}-{uuid4().hex[:8]}"
                    reserved_backup.add(cand.name)
                    backup_plan.append((leg_folder, cand))

                target_overlaps_legacy = any(
                    _name_key(target_folder.name) == _name_key(leg_folder.name)
                    for leg_folder in preset.all_legacy_folders
                )
                _write_journal(
                    root_path,
                    {
                        "op": "update_legacy",
                        "final_target": target_folder.name,
                        "staged": staged.name,
                        "moves": [
                            [src.name, f"{DEFAULT_BACKUP_DIR_NAME}/{dst.name}"]
                            for src, dst in backup_plan
                        ],
                    },
                )
                moved_legacy: list[tuple[Path, Path]] = []
                published = False
                try:
                    if not target_overlaps_legacy:
                        os.rename(staged, target_folder)
                        published = True
                        backup_root.mkdir(parents=True, exist_ok=True)
                        for src, dst in backup_plan:
                            os.rename(src, dst)
                            moved_legacy.append((src, dst))
                    else:
                        backup_root.mkdir(parents=True, exist_ok=True)
                        for src, dst in backup_plan:
                            os.rename(src, dst)
                            moved_legacy.append((src, dst))
                        os.rename(staged, target_folder)
                        published = True
                except BaseException:
                    if published and _path_exists_or_link(target_folder):
                        try:
                            rollback_tmp = root_path / f".editing-rb-{uuid4().hex}"
                            os.rename(target_folder, rollback_tmp)
                            shutil.rmtree(rollback_tmp, ignore_errors=True)
                        except OSError:
                            shutil.rmtree(target_folder, ignore_errors=True)
                    for src, dst in reversed(moved_legacy):
                        if _path_exists_or_link(dst) and not _path_exists_or_link(src):
                            try:
                                os.rename(dst, src)
                            except OSError:
                                pass
                    _clear_journal(root_path)
                    raise
                _clear_journal(root_path)
            else:
                old_folder = preset.primary_folder
                backup_swap = root_path / f".swap-{uuid4().hex}"
                _write_journal(
                    root_path,
                    {
                        "op": "update",
                        "old_folder": old_folder.name,
                        "final_target": target_folder.name,
                        "backup_swap": backup_swap.name,
                        "staged": staged.name,
                    },
                )
                # Step A: move old folder aside (safe for in-place, case-only, and full rename on Windows).
                os.rename(old_folder, backup_swap)
                try:
                    # Step B: atomically publish staged folder at final target.
                    os.rename(staged, target_folder)
                except BaseException as exc:
                    # Rollback Step A.
                    try:
                        os.rename(backup_swap, old_folder)
                    except OSError:
                        pass
                    _clear_journal(root_path)
                    if (
                        isinstance(exc, (FileExistsError, PermissionError))
                        and _name_key(target_folder.name) != _name_key(old_folder.name)
                        and _path_exists_or_link(target_folder)
                    ):
                        raise FileExistsError(f"Đã tồn tại bộ giọng trùng tên '{new_label}'.") from exc
                    raise
                # Step C: archive any stray legacy folders for this base_id (e.g. from incomplete prior migration)
                # and remove swap backup.
                if preset.all_legacy_folders:
                    backup_root = root_path / DEFAULT_BACKUP_DIR_NAME
                    for stray in preset.all_legacy_folders:
                        if _path_exists_or_link(stray):
                            _archive_legacy_folder(stray, backup_root)
                shutil.rmtree(backup_swap, ignore_errors=True)
                _clear_journal(root_path)
        except BaseException:
            if staged.exists():
                shutil.rmtree(staged, ignore_errors=True)
            raise

        updated = _resolve_preset(root_path, clean_id)
        if updated is None:
            raise RuntimeError(f"Không thể đọc lại bộ giọng '{clean_id}' sau khi cập nhật.")
        return _preset_detail_dict(updated)


def delete_omni_preset(
    root: Path,
    voice_id: str,
    *,
    expected_revision: str | None = None,
) -> None:
    """Safely archive an OmniVoice base preset outside discovery without touching ``.legacy-backup``.

    Moves the preset folder (and any visible legacy base/variant folders belonging
    to *voice_id*) into a hidden ``.deleted-presets/`` archive directory under the
    per-root write lock so nothing remains visible to :func:`read_omni_samples`,
    unrelated presets and ``.legacy-backup`` are untouched, and partial failures
    roll back cleanly.

    Raises:
        ValueError: On invalid *root*, *voice_id*, or *expected_revision*.
        FileNotFoundError: When *voice_id* is unknown or refers to a non-base variant.
        OmniPresetConflictError: When *expected_revision* does not match current state.
    """
    root_path = _validate_root_for_read(root)
    clean_id = _validate_voice_id_arg(voice_id)
    clean_expected_rev = _validate_expected_revision_arg(expected_revision)

    if not root_path.exists():
        raise FileNotFoundError(f"Không tìm thấy bộ giọng OmniVoice '{clean_id}'.")

    with _root_write_lock(root_path):
        _recover_interrupted_journal(root_path)
        preset = _resolve_preset(root_path, clean_id)
        if preset is None:
            raise FileNotFoundError(f"Không tìm thấy bộ giọng gốc OmniVoice '{clean_id}'.")

        current_rev = _compute_preset_revision(preset)
        if clean_expected_rev is not None and current_rev != clean_expected_rev:
            raise OmniPresetConflictError(
                f"Bộ giọng '{clean_id}' đã bị thay đổi (revision hiện tại: {current_rev}, kỳ vọng: {clean_expected_rev})."
            )

        folders_to_archive: list[Path] = []
        seen_norm: set[str] = set()
        candidates: tuple[Path, ...] = (
            preset.all_legacy_folders
            if preset.kind == "legacy"
            else (preset.primary_folder, *preset.all_legacy_folders)
        )
        for folder in candidates:
            norm = os.path.normcase(str(folder.absolute()))
            if norm in seen_norm or not _path_exists_or_link(folder):
                continue
            seen_norm.add(norm)
            folders_to_archive.append(folder)

        batch_name = f"{time.strftime('%Y%m%d-%H%M%S')}-{clean_id[:8]}-{uuid4().hex[:8]}"
        archive_batch = root_path / _DELETED_ARCHIVE_DIR_NAME / batch_name
        move_plan: list[tuple[Path, Path]] = []
        reserved_names: set[str] = set()
        for src in folders_to_archive:
            dst_name = src.name
            while dst_name in reserved_names:
                dst_name = f"{src.name}-{uuid4().hex[:8]}"
            reserved_names.add(dst_name)
            move_plan.append((src, archive_batch / dst_name))

        _write_journal(
            root_path,
            {
                "op": "delete",
                "archive_batch": f"{_DELETED_ARCHIVE_DIR_NAME}/{batch_name}",
                "moves": [
                    [src.name, f"{_DELETED_ARCHIVE_DIR_NAME}/{batch_name}/{dst.name}"]
                    for src, dst in move_plan
                ],
            },
        )

        moved: list[tuple[Path, Path]] = []
        try:
            archive_batch.mkdir(parents=True, exist_ok=False)
            for src, dst in move_plan:
                os.rename(src, dst)
                moved.append((src, dst))
        except BaseException:
            for src, dst in reversed(moved):
                if _path_exists_or_link(dst) and not _path_exists_or_link(src):
                    try:
                        os.rename(dst, src)
                    except OSError:
                        pass
            if archive_batch.exists():
                try:
                    if not any(archive_batch.iterdir()):
                        archive_batch.rmdir()
                except OSError:
                    pass
            _clear_journal(root_path)
            raise
        _clear_journal(root_path)


def _sha256_file(path: Path) -> str:
    hasher = hashlib.sha256()
    with path.open("rb") as fh:
        while chunk := fh.read(65_536):
            hasher.update(chunk)
    return hasher.hexdigest()


def _sanitize_folder_name_for_migration(label: str, base_id: str, used_keys: set[str]) -> str:
    """Derive a unique, Windows-safe human-readable folder name for a legacy speaker."""
    nfc = unicodedata.normalize("NFC", label).strip()
    chars: list[str] = []
    for ch in nfc:
        if ch in _WINDOWS_FORBIDDEN_CHARS or ord(ch) < 32 or ord(ch) == 127 or unicodedata.category(ch) in ("Cc", "Cf"):
            chars.append(" ")
        else:
            chars.append(ch)
    collapsed = re.sub(r"\s+", " ", "".join(chars)).strip(" .")
    if len(collapsed) > 64:
        collapsed = collapsed[:64].rstrip(" .")
    if not collapsed:
        collapsed = f"voice-{base_id[:8]}"
    elif _is_windows_reserved_name(collapsed):
        collapsed = f"{collapsed}-{base_id[:8]}"

    candidate = collapsed
    if _name_key(candidate) not in used_keys:
        used_keys.add(_name_key(candidate))
        return candidate

    short_suffix = f" ({base_id[:8]})"
    prefix = collapsed[: max(1, 80 - len(short_suffix))].rstrip(" .")
    candidate = f"{prefix}{short_suffix}"
    if _name_key(candidate) not in used_keys:
        used_keys.add(_name_key(candidate))
        return candidate

    full_suffix = f" ({base_id})"
    prefix = collapsed[: max(1, 80 - len(full_suffix))].rstrip(" .")
    candidate = f"{prefix}{full_suffix}"
    counter = 2
    while _name_key(candidate) in used_keys:
        extra = f"-{counter}"
        candidate = f"{prefix[: max(1, 80 - len(full_suffix) - len(extra))].rstrip(' .')}{full_suffix}{extra}"
        counter += 1
    used_keys.add(_name_key(candidate))
    return candidate


def _verify_published_grouped_speaker(
    folder: Path,
    *,
    expected_base: OmniSample,
    expected_base_hash: str,
    expected_variants: Mapping[str, tuple[OmniSample, str]],
) -> bool:
    """Verify that *folder* completely and accurately publishes a legacy speaker."""
    if not folder.is_dir() or _is_reparse_or_symlink(folder):
        return False
    resolved_folder = folder.resolve()
    meta_path = folder / "voice.json"
    if _is_reparse_or_symlink(meta_path) or not meta_path.is_file():
        return False
    try:
        mtime_ns = meta_path.stat().st_mtime_ns
        raw_meta: object = json.loads(meta_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False
    if not _is_str_dict(raw_meta):
        return False
    parsed = _parse_grouped_manifest(folder, resolved_folder, raw_meta, mtime_ns)
    if parsed is None:
        return False

    actual_base = parsed.base
    if (
        actual_base.id != expected_base.id
        or actual_base.label != expected_base.label
        or actual_base.language != expected_base.language
        or actual_base.supported_languages != expected_base.supported_languages
        or actual_base.description != expected_base.description
        or actual_base.sample_text != expected_base.sample_text
    ):
        return False
    try:
        if _sha256_file(actual_base.preview) != expected_base_hash:
            return False
    except OSError:
        return False

    actual_variants = {v.emotion: v for v in parsed.variants}
    for emotion, (exp_var, exp_hash) in expected_variants.items():
        act_var = actual_variants.get(emotion)
        if act_var is None:
            return False
        if (
            act_var.id != exp_var.id
            or act_var.label != exp_var.label
            or act_var.language != exp_var.language
            or act_var.supported_languages != exp_var.supported_languages
            or act_var.description != exp_var.description
            or act_var.sample_text != exp_var.sample_text
            or act_var.base_voice_id != exp_var.base_voice_id
        ):
            return False
        try:
            if _sha256_file(act_var.preview) != exp_hash:
                return False
        except OSError:
            return False
    return True


def _verify_published_variant(
    folder: Path,
    *,
    expected_variant: _ParsedLegacyVariant,
    expected_hash: str,
) -> bool:
    """Verify that *folder* already publishes an exact migrated legacy variant."""
    if not folder.is_dir() or _is_reparse_or_symlink(folder):
        return False
    resolved_folder = folder.resolve()
    meta_path = folder / "voice.json"
    if _is_reparse_or_symlink(meta_path) or not meta_path.is_file():
        return False
    try:
        mtime_ns = meta_path.stat().st_mtime_ns
        raw_meta: object = json.loads(meta_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False
    if not _is_str_dict(raw_meta):
        return False
    parsed = _parse_grouped_manifest(folder, resolved_folder, raw_meta, mtime_ns)
    if parsed is None or parsed.base.id != expected_variant.base_voice_id:
        return False
    act_var = next((v for v in parsed.variants if v.emotion == expected_variant.emotion), None)
    if act_var is None:
        return False
    if (
        act_var.id != expected_variant.id
        or act_var.label != expected_variant.display_label
        or act_var.language != expected_variant.language
        or act_var.description != expected_variant.description
        or act_var.sample_text != expected_variant.sample_text
    ):
        return False
    try:
        return _sha256_file(act_var.preview) == expected_hash
    except OSError:
        return False


def _archive_legacy_folder(src: Path, backup_root: Path) -> Path:
    backup_root.mkdir(parents=True, exist_ok=True)
    dst = backup_root / src.name
    while _path_exists_or_link(dst):
        dst = backup_root / f"{src.name}-{uuid4().hex[:8]}"
    os.rename(src, dst)
    return dst


def _cleanup_stale_migration_dirs(root: Path) -> None:
    try:
        for entry in root.iterdir():
            if entry.name.startswith(".migrating-") and not _is_reparse_or_symlink(entry) and entry.is_dir():
                shutil.rmtree(entry, ignore_errors=True)
    except OSError:
        pass


def migrate_legacy_omni_presets(
    root: Path,
    *,
    backup_dir_name: str = DEFAULT_BACKUP_DIR_NAME,
) -> OmniMigrationReport:
    """Explicitly and idempotently migrate legacy UUID OmniVoice folders to grouped folders.

    Each valid legacy speaker (base UUID folder plus its winning emotion variant
    UUID folders) is staged into a hidden temporary directory, published
    atomically to a Windows-safe human-readable folder, verified byte-for-byte
    and metadata-for-metadata, and only then are the original legacy folders
    moved into ``root / backup_dir_name`` (hidden, outside discovery).

    Partial failures and retries cannot double-count voices or lose audio:
    - If a prior run crashed after publishing the grouped folder but before
      archiving some or all legacy originals, retrying verifies completeness of
      the published folder and completes archiving without duplicating folders.
    - Invalid, orphan, symlinked, or losing-duplicate legacy folders are never
      deleted and are reported in ``report.skipped``.
    """
    root = _ensure_path(root, "Thư mục gốc giọng OmniVoice phải là Path.")
    backup_dir_name = _ensure_str(backup_dir_name, f"Tên thư mục sao lưu ẩn không hợp lệ: {backup_dir_name!r}")
    if (
        not backup_dir_name.startswith(".")
        or backup_dir_name in (".", "..")
        or "/" in backup_dir_name
        or "\\" in backup_dir_name
        or "\x00" in backup_dir_name
        or any(ch in _WINDOWS_FORBIDDEN_CHARS or ord(ch) < 32 or ord(ch) == 127 for ch in backup_dir_name)
    ):
        raise ValueError(f"Tên thư mục sao lưu ẩn không hợp lệ: {backup_dir_name!r}")

    if not root.exists():
        return OmniMigrationReport(root=root, backup_dir=None)
    if _is_reparse_or_symlink(root) or not root.is_dir():
        raise ValueError(f"Thư mục giọng OmniVoice không hợp lệ: {root}")

    # Fast read-only check: avoid creating lock/backup files when nothing needs migration.
    pre_scan = _scan_voice_dir(root)
    if not pre_scan.legacy_bases and not pre_scan.legacy_variants:
        existing_backup = root / backup_dir_name
        return OmniMigrationReport(
            root=root,
            backup_dir=existing_backup if existing_backup.is_dir() else None,
            migrated=(),
            skipped=pre_scan.skipped_legacy_folders,
            already_migrated_count=len(pre_scan.grouped),
        )

    backup_root = root / backup_dir_name
    migrated: list[MigratedPreset] = []
    skipped: list[str] = []

    with _root_write_lock(root):
        _recover_interrupted_journal(root)
        _cleanup_stale_migration_dirs(root)
        scan = _scan_voice_dir(root)
        skipped.extend(scan.skipped_legacy_folders)

        published_by_base_id: dict[str, _ParsedGroupedFolder] = {}
        for item in sorted(scan.grouped, key=lambda g: g.sort_key):
            published_by_base_id.setdefault(item.base.id, item)

        used_keys: set[str] = set()
        try:
            for entry in root.iterdir():
                if entry.name.startswith("."):
                    continue
                used_keys.add(_name_key(entry.name))
        except OSError:
            pass
        for item in published_by_base_id.values():
            used_keys.add(_name_key(item.base.label))

        legacy_bases_by_id: dict[str, _ParsedLegacyBase] = {b.sample.id: b for b in scan.legacy_bases}
        winning_variants_by_base: dict[str, dict[str, _ParsedLegacyVariant]] = {}
        stray_published_variants: dict[str, list[_ParsedLegacyVariant]] = {}

        for variant in sorted(scan.legacy_variants, key=lambda v: (v.mtime_ns, v.folder.name)):
            if variant.base_voice_id in legacy_bases_by_id:
                base_entry = legacy_bases_by_id[variant.base_voice_id]
                if not _language_matches(base_entry.sample.language, variant.language):
                    skipped.append(variant.folder.name)
                    continue
                bucket = winning_variants_by_base.setdefault(variant.base_voice_id, {})
                if variant.emotion in bucket:
                    skipped.append(variant.folder.name)
                    continue
                bucket[variant.emotion] = variant
            elif variant.base_voice_id in published_by_base_id:
                stray_published_variants.setdefault(variant.base_voice_id, []).append(variant)
            else:
                skipped.append(variant.folder.name)

        # Migrate each legacy speaker (ordered oldest first, tie-broken by base_id).
        for legacy_base in sorted(scan.legacy_bases, key=lambda b: (b.mtime_ns, b.sample.id)):
            base_id = legacy_base.sample.id
            variants_map = winning_variants_by_base.get(base_id, {})
            try:
                base_bytes = legacy_base.sample.preview.read_bytes()
                base_hash = hashlib.sha256(base_bytes).hexdigest()
                variant_bytes: dict[str, bytes] = {}
                variant_hashes: dict[str, str] = {}
                for emotion, var in variants_map.items():
                    raw = var.preview.read_bytes()
                    variant_bytes[emotion] = raw
                    variant_hashes[emotion] = hashlib.sha256(raw).hexdigest()
            except OSError:
                skipped.append(legacy_base.folder.name)
                continue

            expected_variants_check: dict[str, tuple[OmniSample, str]] = {
                emotion: (
                    OmniSample(
                        id=var.id,
                        label=var.display_label,
                        language=var.language,
                        description=var.description,
                        sample_text=var.sample_text,
                        preview=var.preview,
                        base_voice_id=base_id,
                        emotion=emotion,
                        supported_languages=legacy_base.sample.supported_languages,
                    ),
                    variant_hashes[emotion],
                )
                for emotion, var in variants_map.items()
            }

            existing_grouped = published_by_base_id.get(base_id)
            if existing_grouped is not None:
                # Prior crash recovery: verify existing published folder completely before archiving.
                if not _verify_published_grouped_speaker(
                    existing_grouped.folder,
                    expected_base=legacy_base.sample,
                    expected_base_hash=base_hash,
                    expected_variants=expected_variants_check,
                ):
                    skipped.append(legacy_base.folder.name)
                    continue
                archived: list[Path] = []
                archived.append(_archive_legacy_folder(legacy_base.folder, backup_root))
                for emotion in OMNI_EMOTIONS:
                    if emotion in variants_map:
                        archived.append(_archive_legacy_folder(variants_map[emotion].folder, backup_root))
                migrated.append(
                    MigratedPreset(
                        base_id=base_id,
                        label=legacy_base.sample.label,
                        folder=existing_grouped.folder,
                        variant_ids={e: variants_map[e].id for e in OMNI_EMOTIONS if e in variants_map},
                        archived_folders=tuple(archived),
                        already_published=True,
                    )
                )
                continue

            # Determine base audio file: share neutral.wav only when neutral exists and matches bytes.
            files_to_write: dict[str, bytes] = {}
            if "neutral" in variant_bytes and base_bytes == variant_bytes["neutral"]:
                base_audio_name = "neutral.wav"
                files_to_write["neutral.wav"] = variant_bytes["neutral"]
            else:
                base_audio_name = "base.wav"
                files_to_write["base.wav"] = base_bytes
                if "neutral" in variant_bytes:
                    files_to_write["neutral.wav"] = variant_bytes["neutral"]
            for emotion in ("happy", "sad", "angry"):
                if emotion in variant_bytes:
                    files_to_write[f"{emotion}.wav"] = variant_bytes[emotion]

            manifest: dict[str, Any] = {
                "format": OMNI_PRESET_FORMAT,
                "version": OMNI_PRESET_VERSION,
                "id": base_id,
                "label": legacy_base.sample.label,
                "language": legacy_base.sample.language,
                "description": legacy_base.sample.description,
                "sample_text": legacy_base.sample.sample_text,
                "base_audio": base_audio_name,
                "samples": {
                    emotion: {
                        "file": f"{emotion}.wav",
                        "id": variants_map[emotion].id,
                        "label": variants_map[emotion].display_label,
                        "language": variants_map[emotion].language,
                        "description": variants_map[emotion].description,
                        "sample_text": variants_map[emotion].sample_text,
                    }
                    for emotion in OMNI_EMOTIONS
                    if emotion in variants_map
                },
            }
            if legacy_base.explicit_supported_languages is not None:
                manifest["supported_languages"] = list(legacy_base.explicit_supported_languages)

            target_name = _sanitize_folder_name_for_migration(legacy_base.sample.label, base_id, used_keys)
            target_folder = root / target_name
            staged = root / f".migrating-{uuid4().hex}"
            try:
                staged.mkdir(parents=False, exist_ok=False)
                for filename, payload in files_to_write.items():
                    (staged / filename).write_bytes(payload)
                _write_grouped_manifest(staged, manifest)
                if not _verify_published_grouped_speaker(
                    staged,
                    expected_base=legacy_base.sample,
                    expected_base_hash=base_hash,
                    expected_variants=expected_variants_check,
                ):
                    raise RuntimeError(f"Xác minh thư mục tạm thất bại cho giọng '{base_id}'.")
                os.rename(staged, target_folder)
            except BaseException:
                if staged.exists():
                    shutil.rmtree(staged, ignore_errors=True)
                raise

            # Verify published target before moving legacy originals out of discovery.
            if not _verify_published_grouped_speaker(
                target_folder,
                expected_base=legacy_base.sample,
                expected_base_hash=base_hash,
                expected_variants=expected_variants_check,
            ):
                skipped.append(legacy_base.folder.name)
                continue

            archived = [_archive_legacy_folder(legacy_base.folder, backup_root)]
            for emotion in OMNI_EMOTIONS:
                if emotion in variants_map:
                    archived.append(_archive_legacy_folder(variants_map[emotion].folder, backup_root))

            migrated.append(
                MigratedPreset(
                    base_id=base_id,
                    label=legacy_base.sample.label,
                    folder=target_folder,
                    variant_ids={e: variants_map[e].id for e in OMNI_EMOTIONS if e in variants_map},
                    archived_folders=tuple(archived),
                    already_published=False,
                )
            )

        # Finish archiving stray legacy variant folders left behind if a prior run crashed
        # after archiving the legacy base folder but before archiving all variant folders.
        for base_id, stray_vars in stray_published_variants.items():
            grouped_item = published_by_base_id[base_id]
            archived_strays: list[Path] = []
            archived_vids: dict[str, str] = {}
            for var in stray_vars:
                try:
                    var_hash = _sha256_file(var.preview)
                except OSError:
                    skipped.append(var.folder.name)
                    continue
                if _verify_published_variant(grouped_item.folder, expected_variant=var, expected_hash=var_hash):
                    archived_strays.append(_archive_legacy_folder(var.folder, backup_root))
                    archived_vids[var.emotion] = var.id
                else:
                    skipped.append(var.folder.name)
            if archived_strays:
                migrated.append(
                    MigratedPreset(
                        base_id=base_id,
                        label=grouped_item.base.label,
                        folder=grouped_item.folder,
                        variant_ids=archived_vids,
                        archived_folders=tuple(archived_strays),
                        already_published=True,
                    )
                )

    return OmniMigrationReport(
        root=root,
        backup_dir=backup_root if backup_root.is_dir() else None,
        migrated=tuple(migrated),
        skipped=tuple(skipped),
        already_migrated_count=len(published_by_base_id),
    )


__all__ = [
    "DEFAULT_BACKUP_DIR_NAME",
    "MigratedPreset",
    "OMNI_EMOTIONS",
    "OMNI_PRESET_FORMAT",
    "OMNI_PRESET_VERSION",
    "OMNI_SUPPORTED_LANGUAGES",
    "OmniMigrationReport",
    "OmniPresetConflictError",
    "OmniSample",
    "create_omni_preset",
    "delete_omni_preset",
    "get_omni_preset",
    "migrate_legacy_omni_presets",
    "normalize_supported_languages",
    "omni_voice_dir_digest",
    "read_omni_samples",
    "update_omni_preset",
    "validate_omni_preset_name",
]
