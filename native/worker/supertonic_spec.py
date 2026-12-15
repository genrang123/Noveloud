"""Official Supertonic 3 (ONNX) English-only specification, pinned assets, and stock voice helpers.

Upstream provenance & licensing summary (verified against official snapshot
``Supertone/supertonic-3`` commit ``3cadd1ee6394adea1bd021217a0e650ede09a323`` and
PyPI SDK ``supertonic==1.3.1``):

- Model weights, configs, and 10 fixed stock voice style JSONs (``F1``–``F5``, ``M1``–``M5``):
  licensed under the BigScience Open RAIL-M License (dated August 18, 2022;
  ``Copyright (c) 2026 Supertone Inc.``).
- Python inference SDK (``supertonic==1.3.1``): MIT License (``Copyright (c) 2025 Supertone Inc.``).
- Open RAIL-M Sections 2–3 grant worldwide, royalty-free copyright and patent rights
  for any field of use without a non-commercial restriction.
- Open RAIL-M Section 6 ("The Output You Generate") explicitly states that Licensor
  claims no rights in generated Output, while You remain accountable for Output and
  must comply with the License and Attachment A Use Restrictions.
- Open RAIL-M Attachment A Use Restrictions include:
  - (e) expressly and intelligibly disclaiming that generated content is machine-generated
    when placed in any context;
  - (g) no impersonation / deepfakes without consent (custom/cloned/mixed voice styles
    are not exposed);
  - (a)–(m) lawful use and anti-harm restrictions.
- Open RAIL-M Section 9 provides the model "AS IS" with no warranty of title or
  non-infringement (no third-party legal guarantee).

Application scope:
- Only English (``en``) is exposed and permitted in this application (Mandarin ``zh``
  is not supported by Supertonic 3, and broader languages are intentionally out of scope).
- Only the 10 official stock voice styles (``F1``–``F5``, ``M1``–``M5``) pinned by exact
  size + SHA-256 are exposed for English synthesis. Cloned, mixed, Voice Builder, or
  custom style files are excluded.
"""

from __future__ import annotations

from collections.abc import Iterable
from dataclasses import dataclass
import json
from pathlib import Path
from typing import Any, Protocol, cast

__all__ = [
    "SUPERTONIC_ALL_PINNED_FILES",
    "SUPERTONIC_ALLOWED_LANGUAGES",
    "SUPERTONIC_CORE_FILES",
    "SUPERTONIC_DISCLOSURE_NOTICE",
    "SUPERTONIC_ENGINE_ID",
    "SUPERTONIC_ENGINE_LABEL",
    "SUPERTONIC_LICENSE_SHA256",
    "SUPERTONIC_MODEL_SUBDIR",
    "SUPERTONIC_REPO_ID",
    "SUPERTONIC_REQUIRED_CORE_PATHS",
    "SUPERTONIC_REQUIRED_JSON_PATHS",
    "SUPERTONIC_REVISION",
    "SUPERTONIC_SDK_PACKAGE",
    "SUPERTONIC_STOCK_BY_ID",
    "SUPERTONIC_STOCK_PRESETS",
    "SUPERTONIC_STOCK_PRESET_IDS",
    "SupertonicStockPreset",
    "discover_supertonic_voices",
    "resolve_supertonic_style_path",
    "sanitize_supertonic_english_text",
]

SUPERTONIC_ENGINE_ID = "supertonic"
SUPERTONIC_ENGINE_LABEL = "Supertonic 3 (ONNX)"
SUPERTONIC_MODEL_SUBDIR = "Supertonic3"
SUPERTONIC_REPO_ID = "Supertone/supertonic-3"
SUPERTONIC_REVISION = "3cadd1ee6394adea1bd021217a0e650ede09a323"
SUPERTONIC_SDK_PACKAGE = "supertonic==1.3.1"
SUPERTONIC_ALLOWED_LANGUAGES: tuple[str, ...] = ("en",)

SUPERTONIC_LICENSE_SHA256 = "0d944a9110fed9a9602d60e0423a272903e7bd21ab060490774efc77c2275e9f"

SUPERTONIC_DISCLOSURE_NOTICE = (
    "Supertonic 3 (Open RAIL-M, Copyright 2026 Supertone Inc.): Licensor claims no rights "
    "in generated output (Section 6) subject to Attachment A use restrictions, including "
    "expressly disclosing that audio is machine-generated (Attachment A(e)) and prohibiting "
    "impersonation/unauthorized voice cloning (Attachment A(g)). Provided AS IS with no "
    "third-party legal guarantee; only official stock presets (F1–F5, M1–M5) "
    "for English (en) are exposed."
)


@dataclass(frozen=True)
class SupertonicStockPreset:
    """One pinned official Supertonic 3 stock voice style exposed for English synthesis."""

    voice_id: str
    style_name: str
    rel_path: str
    gender: str
    label: str
    language: str
    size_bytes: int
    sha256: str


# Pinned official core files from Supertone/supertonic-3 @ 3cadd1ee6394adea1bd021217a0e650ede09a323
# Tuple format: (rel_path, size_bytes, sha256)
SUPERTONIC_CORE_FILES: tuple[tuple[str, int, str], ...] = (
    (
        "LICENSE",
        15_007,
        SUPERTONIC_LICENSE_SHA256,
    ),
    (
        "config.json",
        174,
        "4099082b107a9d4029849ac76b89eca65e03732660969c2babe5bf308c7357f2",
    ),
    (
        "onnx/tts.json",
        8_253,
        "42078d3aef1cd43ab43021f3c54f47d2d75ceb4e75f627f118890128b06a0d09",
    ),
    (
        "onnx/unicode_indexer.json",
        277_676,
        "9bf7346e43883a81f8645c81224f786d43c5b57f3641f6e7671a7d6c493cb24f",
    ),
    (
        "onnx/duration_predictor.onnx",
        3_700_147,
        "c3eb91414d5ff8a7a239b7fe9e34e7e2bf8a8140d8375ffb14718b1c639325db",
    ),
    (
        "onnx/text_encoder.onnx",
        36_416_150,
        "c7befd5ea8c3119769e8a6c1486c4edc6a3bc8365c67621c881bbb774b9902ff",
    ),
    (
        "onnx/vector_estimator.onnx",
        256_534_781,
        "883ac868ea0275ef0e991524dc64f16b3c0376efd7c320af6b53f5b780d7c61c",
    ),
    (
        "onnx/vocoder.onnx",
        101_424_195,
        "085de76dd8e8d5836d6ca66826601f615939218f90e519f70ee8a36ed2a4c4ba",
    ),
)

SUPERTONIC_REQUIRED_CORE_PATHS: tuple[str, ...] = tuple(item[0] for item in SUPERTONIC_CORE_FILES)
SUPERTONIC_REQUIRED_JSON_PATHS: tuple[str, ...] = ("config.json", "onnx/tts.json")

# Pinned official fixed stock voice styles from Supertone/supertonic-3 @ 3cadd1ee6394adea1bd021217a0e650ede09a323
SUPERTONIC_STOCK_PRESETS: tuple[SupertonicStockPreset, ...] = (
    SupertonicStockPreset(
        voice_id="supertonic_en_f1",
        style_name="F1",
        rel_path="voice_styles/F1.json",
        gender="Female",
        label="Supertonic F1 (English, Female)",
        language="en",
        size_bytes=292_046,
        sha256="bbdec6ee00231c2c742ad05483df5334cab3b52fda3ba38e6a07059c4563dbc2",
    ),
    SupertonicStockPreset(
        voice_id="supertonic_en_f2",
        style_name="F2",
        rel_path="voice_styles/F2.json",
        gender="Female",
        label="Supertonic F2 (English, Female)",
        language="en",
        size_bytes=292_423,
        sha256="7c722c6a72707b1a77f035d67f0d1351ba187738e06f7683e8c72b1df3477fc6",
    ),
    SupertonicStockPreset(
        voice_id="supertonic_en_f3",
        style_name="F3",
        rel_path="voice_styles/F3.json",
        gender="Female",
        label="Supertonic F3 (English, Female)",
        language="en",
        size_bytes=290_794,
        sha256="12f6ef2573baa2defa1128069cb59f203e3ab67c92af77b42df8a0e3a2f7c6ab",
    ),
    SupertonicStockPreset(
        voice_id="supertonic_en_f4",
        style_name="F4",
        rel_path="voice_styles/F4.json",
        gender="Female",
        label="Supertonic F4 (English, Female)",
        language="en",
        size_bytes=291_808,
        sha256="c2fa764c1225a76dfc3e2c73e8aa4f70d9ee48793860eb34c295fff01c2e032b",
    ),
    SupertonicStockPreset(
        voice_id="supertonic_en_f5",
        style_name="F5",
        rel_path="voice_styles/F5.json",
        gender="Female",
        label="Supertonic F5 (English, Female)",
        language="en",
        size_bytes=291_479,
        sha256="45966e73316415626cf41a7d1c6f3b4c70dbc1ba2bee5c1978ef0ce33244fc8d",
    ),
    SupertonicStockPreset(
        voice_id="supertonic_en_m1",
        style_name="M1",
        rel_path="voice_styles/M1.json",
        gender="Male",
        label="Supertonic M1 (English, Male)",
        language="en",
        size_bytes=291_748,
        sha256="e35604687f5d23694b8e91593a93eec0e4eca6c0b02bb8ed69139ab2ea6b0a5b",
    ),
    SupertonicStockPreset(
        voice_id="supertonic_en_m2",
        style_name="M2",
        rel_path="voice_styles/M2.json",
        gender="Male",
        label="Supertonic M2 (English, Male)",
        language="en",
        size_bytes=292_055,
        sha256="b76cbf62bac707c710cf0ae5aba5e31eea1a6339a9734bfae33ab98499534a50",
    ),
    SupertonicStockPreset(
        voice_id="supertonic_en_m3",
        style_name="M3",
        rel_path="voice_styles/M3.json",
        gender="Male",
        label="Supertonic M3 (English, Male)",
        language="en",
        size_bytes=290_198,
        sha256="ea1ac35ccb91b0d7ecad533a2fbd0eec10c91513d8951e3b25fbba99954e159b",
    ),
    SupertonicStockPreset(
        voice_id="supertonic_en_m4",
        style_name="M4",
        rel_path="voice_styles/M4.json",
        gender="Male",
        label="Supertonic M4 (English, Male)",
        language="en",
        size_bytes=291_522,
        sha256="ca8eefad4fcd989c9379032ff3e50738adc547eeb5e221b82593a6d7b3bac303",
    ),
    SupertonicStockPreset(
        voice_id="supertonic_en_m5",
        style_name="M5",
        rel_path="voice_styles/M5.json",
        gender="Male",
        label="Supertonic M5 (English, Male)",
        language="en",
        size_bytes=291_469,
        sha256="dd22b92740314321f8ae11c5e87f8dd60d060f15dd3a632b5adf77f471f77af2",
    ),
)

SUPERTONIC_STOCK_PRESET_IDS: frozenset[str] = frozenset(p.voice_id for p in SUPERTONIC_STOCK_PRESETS)
SUPERTONIC_STOCK_BY_ID: dict[str, SupertonicStockPreset] = {p.voice_id: p for p in SUPERTONIC_STOCK_PRESETS}

SUPERTONIC_ALL_PINNED_FILES: tuple[tuple[str, int, str], ...] = (
    *SUPERTONIC_CORE_FILES,
    *((p.rel_path, p.size_bytes, p.sha256) for p in SUPERTONIC_STOCK_PRESETS),
)

_VOICE_DESCRIPTION_TEMPLATE = (
    "Official Supertonic 3 stock preset ({style_name}, English). "
    "Open RAIL-M License: Section 6 disclaims rights to generated output subject to Attachment A "
    "use restrictions (including machine-generated disclosure and no impersonation); "
    "provided AS IS with no third-party legal guarantee."
)

_EXTRA_ASCII_REPLACEMENTS: dict[str, str] = {
    "\u2026": "...",  # HORIZONTAL ELLIPSIS (…)
    "\u00a0": " ",  # NO-BREAK SPACE
    "\u202f": " ",  # NARROW NO-BREAK SPACE
    "\u2009": " ",  # THIN SPACE
    "\u200b": "",  # ZERO WIDTH SPACE
    "\ufeff": "",  # BOM
    "\u2022": ", ",  # BULLET
    "\u2032": "'",  # PRIME
    "\u2033": '"',  # DOUBLE PRIME
    "\u00ab": '"',  # LEFT-POINTING DOUBLE ANGLE QUOTATION MARK
    "\u00bb": '"',  # RIGHT-POINTING DOUBLE ANGLE QUOTATION MARK
    "\u201a": ",",  # SINGLE LOW-9 QUOTATION MARK
    "\u201e": '"',  # DOUBLE LOW-9 QUOTATION MARK
    "\u2212": "-",  # MINUS SIGN
}


def _file_nonempty(path: Path) -> bool:
    try:
        return path.is_file() and path.stat().st_size > 0
    except OSError:
        return False


def _is_valid_json_dict(path: Path, *, max_bytes: int = 2 * 1024 * 1024) -> bool:
    try:
        if not path.is_file():
            return False
        size = path.stat().st_size
        if size <= 0 or size > max_bytes:
            return False
        parsed: Any = json.loads(path.read_text(encoding="utf-8"))
        return isinstance(parsed, dict)
    except (OSError, UnicodeError, ValueError):
        return False


def resolve_supertonic_style_path(model_dir: Path, voice_id: str) -> Path:
    """Resolve an official stock Supertonic 3 voice_id to its pinned style JSON path (rejects custom IDs)."""
    preset = SUPERTONIC_STOCK_BY_ID.get(voice_id.strip())
    if preset is None:
        raise ValueError(
            f"Unsupported or custom Supertonic voice_id {voice_id!r}; "
            "only official stock English presets (supertonic_en_f1..f5, supertonic_en_m1..m5) are allowed."
        )
    return Path(model_dir).expanduser().resolve() / Path(*preset.rel_path.split("/"))


def discover_supertonic_voices(model_dir: Path) -> list[dict[str, str]]:
    """Discover official stock English presets from a Supertonic 3 ONNX directory without loading weights.

    Strictly validates required ONNX/config files and exposes ONLY official stock presets
    (``F1``–``F5``, ``M1``–``M5``) scoped to English (``en``); custom/cloned/mixed style JSONs
    are intentionally excluded.
    """
    resolved = Path(model_dir).expanduser().resolve()
    if not resolved.is_dir():
        raise ValueError(f"Supertonic 3 model directory does not exist: {resolved}")

    missing_core: list[str] = []
    for rel in (
        "onnx/tts.json",
        "onnx/unicode_indexer.json",
        "onnx/duration_predictor.onnx",
        "onnx/text_encoder.onnx",
        "onnx/vector_estimator.onnx",
        "onnx/vocoder.onnx",
    ):
        if not _file_nonempty(resolved / Path(*rel.split("/"))):
            missing_core.append(rel)
    if missing_core:
        raise ValueError(
            f"Invalid Supertonic 3 model directory: missing required ONNX/config files ({', '.join(missing_core[:4])})"
        )
    if not _is_valid_json_dict(resolved / "onnx" / "tts.json"):
        raise ValueError("Invalid Supertonic 3 model directory: onnx/tts.json is unreadable or malformed")

    styles_dir = resolved / "voice_styles"
    if not styles_dir.is_dir():
        raise ValueError("Invalid Supertonic 3 model directory: missing voice_styles directory")

    voices: list[dict[str, str]] = []
    for preset in SUPERTONIC_STOCK_PRESETS:
        style_path = resolved / Path(*preset.rel_path.split("/"))
        if not _file_nonempty(style_path):
            continue
        voices.append(
            {
                "id": preset.voice_id,
                "label": preset.label,
                "language": preset.language,
                "description": _VOICE_DESCRIPTION_TEMPLATE.format(style_name=preset.style_name),
            }
        )
    if not voices:
        raise ValueError(
            "Invalid Supertonic 3 model directory: missing official stock voice styles (voice_styles/F1..F5, M1..M5)"
        )
    return voices


class _TextProcessorLike(Protocol):
    def validate_text(self, text: str) -> tuple[bool, Iterable[str]]: ...


def sanitize_supertonic_english_text(text: str, text_processor: _TextProcessorLike | None = None) -> str:
    """Normalize common audiobook punctuation and strip characters rejected by Supertonic's unicode_indexer."""
    cleaned = text
    for old, new in _EXTRA_ASCII_REPLACEMENTS.items():
        if old in cleaned:
            cleaned = cleaned.replace(old, new)
    if text_processor is not None:
        validate_fn: Any = getattr(text_processor, "validate_text", None)
        if callable(validate_fn):
            raw_res = cast(tuple[object, object], validate_fn(cleaned))
            is_valid = bool(raw_res[0])
            unsupported_raw = raw_res[1]
            if not is_valid and isinstance(unsupported_raw, (list, set, tuple)):
                items = cast(Iterable[object], unsupported_raw)
                bad = {ch for ch in items if isinstance(ch, str)}
                if bad:
                    cleaned = "".join(ch if ch not in bad else " " for ch in cleaned)
    cleaned = " ".join(cleaned.split()).strip()
    if not cleaned:
        raise ValueError("Text contains no speakable characters supported by Supertonic 3.")
    return cleaned
