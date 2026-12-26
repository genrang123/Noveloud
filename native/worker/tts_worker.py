"""Standalone offline TTS worker process communicating via JSON lines on stdin/stdout."""
from __future__ import annotations

import array
import contextlib
import ctypes
import hashlib
import importlib
import importlib.util
import json
import math
import os
from pathlib import Path
import re
import stat
import struct
import subprocess
import sys
import tempfile
import wave
from typing import Any, TypeGuard
from uuid import uuid4

_KOKORO_PREFIXES: dict[str, tuple[str, str]] = {
    "a": ("en-US", "American English"),
    "b": ("en-GB", "British English"),
    "e": ("es", "Spanish"),
    "f": ("fr", "French"),
    "h": ("hi", "Hindi"),
    "i": ("it", "Italian"),
    "j": ("ja", "Japanese"),
    "p": ("pt-BR", "Brazilian Portuguese"),
    "z": ("zh", "Mandarin Chinese"),
}

_ESPEAK_CLI_TIMEOUT_SECONDS = 120.0
_ESPEAK_AUDIO_OUTPUT_SYNCHRONOUS = 2
_ESPEAK_CHARS_UTF8 = 1


def _is_dict(value: object) -> TypeGuard[dict[Any, Any]]:
    return isinstance(value, dict)


def _is_list(value: object) -> TypeGuard[list[Any]]:
    return isinstance(value, list)


def _is_voice_entry(value: object) -> TypeGuard[list[Any] | tuple[Any, ...]]:
    return isinstance(value, (tuple, list))


def _load_omni_presets() -> Any:
    """Load sibling omni_presets module whether imported as a package or run as a script."""
    if __package__:
        return importlib.import_module(".omni_presets", __package__)
    sibling = Path(__file__).resolve().with_name("omni_presets.py")
    existing = sys.modules.get("omni_presets")
    if existing is not None:
        existing_file = getattr(existing, "__file__", None)
        if existing_file is None or Path(existing_file).resolve() == sibling:
            return existing
    if sibling.is_file():
        spec = importlib.util.spec_from_file_location("omni_presets", sibling)
        if spec is not None and spec.loader is not None:
            module = importlib.util.module_from_spec(spec)
            sys.modules["omni_presets"] = module
            try:
                spec.loader.exec_module(module)
            except BaseException:
                sys.modules.pop("omni_presets", None)
                raise
            return module
    return importlib.import_module("omni_presets")


def _load_espeak_spec() -> Any:
    """Load sibling espeak_spec.py whether imported as a package or run as a standalone script."""
    if __package__:
        return importlib.import_module(".espeak_spec", __package__)
    sibling = Path(__file__).resolve().with_name("espeak_spec.py")
    mod_name = "espeak_spec"
    existing = sys.modules.get(mod_name)
    if existing is not None:
        existing_file = getattr(existing, "__file__", None)
        if existing_file is None or Path(existing_file).resolve() == sibling:
            return existing
    if sibling.is_file():
        spec = importlib.util.spec_from_file_location(mod_name, sibling)
        if spec is not None and spec.loader is not None:
            module = importlib.util.module_from_spec(spec)
            sys.modules[mod_name] = module
            try:
                spec.loader.exec_module(module)
            except BaseException:
                sys.modules.pop(mod_name, None)
                raise
            return module
    raise ModuleNotFoundError(f"espeak_spec.py helper not found next to {__file__}")


def _load_supertonic_helpers() -> Any:
    """Load sibling supertonic_spec.py whether imported as a package or run as a standalone script."""
    if __package__:
        return importlib.import_module(".supertonic_spec", __package__)
    sibling = Path(__file__).resolve().with_name("supertonic_spec.py")
    mod_name = "supertonic_spec"
    existing = sys.modules.get(mod_name)
    if existing is not None:
        existing_file = getattr(existing, "__file__", None)
        if existing_file is None or Path(existing_file).resolve() == sibling:
            return existing
    if sibling.is_file():
        spec = importlib.util.spec_from_file_location(mod_name, sibling)
        if spec is not None and spec.loader is not None:
            module = importlib.util.module_from_spec(spec)
            sys.modules[mod_name] = module
            try:
                spec.loader.exec_module(module)
            except BaseException:
                sys.modules.pop(mod_name, None)
                raise
            return module
    raise ModuleNotFoundError(f"supertonic_spec.py helper not found next to {__file__}")


def _read_varint(stream: Any) -> int | None:
    shift = 0
    value = 0
    while True:
        byte = stream.read(1)
        if not byte:
            if shift == 0:
                return None
            raise ValueError("Truncated protobuf varint in ONNX model")
        b = byte[0]
        value |= (b & 0x7F) << shift
        if not (b & 0x80):
            return value
        shift += 7
        if shift > 63:
            raise ValueError("Malformed protobuf varint in ONNX model")


def _parse_string_entry(payload: bytes) -> tuple[str, str]:
    key = ""
    val = ""
    pos = 0
    end = len(payload)
    while pos < end:
        tag = 0
        shift = 0
        while True:
            b = payload[pos]
            pos += 1
            tag |= (b & 0x7F) << shift
            if not (b & 0x80):
                break
            shift += 7
        field = tag >> 3
        wire = tag & 0x07
        if wire != 2:
            raise ValueError("Unexpected wire type in ONNX metadata entry")
        length = 0
        shift = 0
        while True:
            b = payload[pos]
            pos += 1
            length |= (b & 0x7F) << shift
            if not (b & 0x80):
                break
            shift += 7
        chunk = payload[pos : pos + length]
        pos += length
        text = chunk.decode("utf-8", errors="replace")
        if field == 1:
            key = text
        elif field == 2:
            val = text
    return key, val


def read_onnx_metadata(model_path: Path) -> dict[str, str]:
    """Read ModelProto.metadata_props (field 14) without loading the full graph."""
    props: dict[str, str] = {}
    with model_path.open("rb") as fh:
        while True:
            tag = _read_varint(fh)
            if tag is None:
                break
            field = tag >> 3
            wire = tag & 0x07
            if wire == 0:
                _read_varint(fh)
            elif wire == 1:
                fh.seek(8, os.SEEK_CUR)
            elif wire == 2:
                length = _read_varint(fh)
                if length is None:
                    raise ValueError("Truncated ONNX length-delimited field")
                if field == 14:
                    key, val = _parse_string_entry(fh.read(length))
                    if key:
                        props[key] = val
                else:
                    fh.seek(length, os.SEEK_CUR)
            elif wire == 5:
                fh.seek(4, os.SEEK_CUR)
            else:
                raise ValueError(f"Unsupported protobuf wire type {wire} in {model_path}")
    return props


def _kokoro_voice_entry(voice_id: str) -> dict[str, str]:
    clean = voice_id.strip()
    if len(clean) < 3 or "_" not in clean:
        raise ValueError(f"Invalid Kokoro voice identifier: {voice_id!r}")
    lang_char = clean[0].lower()
    gender_char = clean[1].lower()
    if lang_char not in _KOKORO_PREFIXES:
        raise ValueError(f"Unsupported Kokoro language prefix in voice {voice_id!r}")
    if gender_char not in ("f", "m"):
        raise ValueError(f"Unsupported Kokoro gender prefix in voice {voice_id!r}")
    language, lang_label = _KOKORO_PREFIXES[lang_char]
    gender = "Female" if gender_char == "f" else "Male"
    raw_name = clean.split("_", 1)[1].replace("_", " ").strip()
    display_name = raw_name.title() if raw_name.isalpha() else raw_name
    return {
        "id": clean,
        "label": f"{display_name} ({lang_label}, {gender})",
        "language": language,
    }


def _parse_kokoro_voices_json(voices_json: Path) -> list[str]:
    manifest: Any = json.loads(voices_json.read_text(encoding="utf-8"))
    if _is_list(manifest) and all(isinstance(x, str) for x in manifest):
        return [x.strip() for x in manifest if x.strip()]
    if _is_dict(manifest) and all(
        isinstance(k, str) and isinstance(v, int) and not isinstance(v, bool)
        for k, v in manifest.items()
    ):
        ordered = sorted(manifest.items(), key=lambda kv: kv[1])
        if [sid for _, sid in ordered] != list(range(len(ordered))):
            raise ValueError("voices.json speaker IDs must form a contiguous 0..N-1 range")
        return [name.strip() for name, _ in ordered]
    raise ValueError("Unsupported voices.json schema in Kokoro bundle")


def _discover_kokoro_lexicons(model_dir: Path) -> list[str]:
    lexicons: list[str] = []
    if (model_dir / "lexicon-us-en.txt").is_file() and (model_dir / "lexicon-zh.txt").is_file():
        return [str(model_dir / "lexicon-us-en.txt"), str(model_dir / "lexicon-zh.txt")]
    for name in ("lexicon-us-en.txt", "lexicon-gb-en.txt", "lexicon-zh.txt", "lexicon.txt"):
        candidate = model_dir / name
        if candidate.is_file():
            lexicons.append(str(candidate))
    if not lexicons:
        lexicons = [str(p) for p in sorted(model_dir.glob("lexicon*.txt")) if p.is_file()]
    return lexicons


def _discover_kokoro_onnx_voices(model_dir: Path, model_file: Path) -> tuple[list[dict[str, str]], dict[str, int]]:
    props = read_onnx_metadata(model_file)
    raw_names = props.get("speaker_names", "").strip()
    names: list[str] = []
    if raw_names:
        names = [part.strip() for part in raw_names.split(",") if part.strip()]
    elif (model_dir / "voices.json").is_file():
        names = _parse_kokoro_voices_json(model_dir / "voices.json")
    if not names:
        raise ValueError(
            "Kokoro ONNX bundle is missing authoritative speaker metadata "
            "(expected 'speaker_names' in ONNX metadata_props or voices.json)"
        )
    declared = props.get("n_speakers", "").strip()
    if declared.isdigit() and int(declared) != len(names):
        raise ValueError(
            f"Kokoro metadata declares {declared} speakers but names {len(names)}; bundle is inconsistent"
        )
    voices: list[dict[str, str]] = []
    sids: dict[str, int] = {}
    for sid, name in enumerate(names):
        entry = _kokoro_voice_entry(name)
        if entry["id"] in sids:
            raise ValueError(f"Duplicate Kokoro speaker ID: {entry['id']!r}")
        sids[entry["id"]] = sid
        voices.append(entry)
    return voices, sids


def discover_kokoro_voices(model_dir: Path) -> list[dict[str, str]]:
    """Discover Kokoro voice metadata from ONNX metadata/voices.json or native voices/*.pt without loading models."""
    resolved = Path(model_dir).expanduser().resolve()
    if not resolved.is_dir():
        raise ValueError(f"Kokoro model directory does not exist: {resolved}")

    onnx_file = resolved / "model.onnx"
    if not onnx_file.is_file():
        onnx_file = resolved / "model.int8.onnx"
    if onnx_file.is_file():
        voices, _ = _discover_kokoro_onnx_voices(resolved, onnx_file)
        supported = _lexicon_languages(_discover_kokoro_lexicons(resolved))
        if supported:
            kept = [v for v in voices if any(_language_matches(v["language"], lang) for lang in supported)]
            if not kept:
                raise ValueError(
                    f"Kokoro bundle voices share no language with its lexicons ({sorted(supported)})"
                )
            voices = kept
        return voices

    voices_dir = resolved / "voices"
    if voices_dir.is_dir():
        pt_files = sorted(p for p in voices_dir.glob("*.pt") if p.is_file())
        if pt_files:
            pt_voices: list[dict[str, str]] = []
            seen: set[str] = set()
            for pt_file in pt_files:
                entry = _kokoro_voice_entry(pt_file.stem)
                if entry["id"] in seen:
                    raise ValueError(f"Duplicate Kokoro speaker ID: {entry['id']!r}")
                seen.add(entry["id"])
                pt_voices.append(entry)
            return pt_voices

    voices_json = resolved / "voices.json"
    if voices_json.is_file():
        names = _parse_kokoro_voices_json(voices_json)
        if not names:
            raise ValueError("Kokoro voices.json contains no speakers")
        json_voices: list[dict[str, str]] = []
        seen_json: set[str] = set()
        for name in names:
            entry = _kokoro_voice_entry(name)
            if entry["id"] in seen_json:
                raise ValueError(f"Duplicate Kokoro speaker ID: {entry['id']!r}")
            seen_json.add(entry["id"])
            json_voices.append(entry)
        supported = _lexicon_languages(_discover_kokoro_lexicons(resolved))
        if supported:
            kept = [v for v in json_voices if any(_language_matches(v["language"], lang) for lang in supported)]
            if not kept:
                raise ValueError(
                    f"Kokoro bundle voices share no language with its lexicons ({sorted(supported)})"
                )
            json_voices = kept
        return json_voices

    raise ValueError(
        "Invalid Kokoro local model directory: expected ONNX speaker metadata/voices.json or voices/*.pt"
    )


def _espeak_data_complete(candidate: Path) -> bool:
    if not candidate.is_dir():
        return False
    espeak_spec = _load_espeak_spec()
    for name in espeak_spec.ESPEAK_REQUIRED_DATA_FILES:
        file_path = candidate / name
        try:
            if not file_path.is_file() or file_path.stat().st_size <= 0:
                return False
        except OSError:
            return False
    return True


def find_espeak_data_dir(model_dir: Path) -> Path | None:
    """Locate a complete espeak-ng-data directory inside *model_dir*."""
    resolved = Path(model_dir).expanduser().resolve()
    if not resolved.is_dir():
        return None
    candidates = [
        resolved / "espeak-ng-data",
        resolved / "eSpeak NG" / "espeak-ng-data",
    ]
    if resolved.name == "espeak-ng-data":
        candidates.append(resolved)
    for candidate in candidates:
        if _espeak_data_complete(candidate):
            return candidate
    return None


def find_espeak_cli(model_dir: Path) -> Path | None:
    """Locate a standalone espeak-ng CLI executable inside *model_dir*."""
    resolved = Path(model_dir).expanduser().resolve()
    if not resolved.is_dir():
        return None
    names = ("espeak-ng.exe", "espeak-ng") if os.name == "nt" else ("espeak-ng", "espeak-ng.exe")
    for base in (resolved, resolved / "bin", resolved / "eSpeak NG", resolved / "eSpeak NG" / "bin"):
        for name in names:
            candidate = base / name
            if candidate.is_file():
                return candidate
    return None


def find_espeak_library(model_dir: Path) -> Path | None:
    """Locate a local eSpeak NG shared library inside *model_dir* (fallback when CLI is absent)."""
    resolved = Path(model_dir).expanduser().resolve()
    if not resolved.is_dir():
        return None
    if os.name == "nt":
        names = ("libespeak-ng.dll", "espeak-ng.dll")
    elif sys.platform == "darwin":
        names = ("libespeak-ng.dylib", "libespeak-ng.1.dylib")
    else:
        names = ("libespeak-ng.so", "libespeak-ng.so.1")
    for base in (resolved, resolved / "bin", resolved / "lib", resolved / "eSpeak NG"):
        for name in names:
            candidate = base / name
            if candidate.is_file():
                return candidate
    return None


def _discover_espeak_catalog(model_dir: Path) -> tuple[list[dict[str, str]], dict[str, str]]:
    """Discover built-in non-actor formant voices backed by actual locale/dict files in an eSpeak NG bundle."""
    resolved = Path(model_dir).expanduser().resolve()
    if not resolved.is_dir():
        raise ValueError(f"eSpeak NG model directory does not exist: {resolved}")
    if find_espeak_cli(resolved) is None and find_espeak_library(resolved) is None:
        raise ValueError(
            "Invalid eSpeak NG directory: expected espeak-ng executable (or libespeak-ng shared library)"
        )
    data_dir = find_espeak_data_dir(resolved)
    if data_dir is None:
        raise ValueError(
            "Invalid eSpeak NG directory: missing complete espeak-ng-data (phondata, phontab, phonindex, intonations)"
        )

    espeak_spec = _load_espeak_spec()
    voices: list[dict[str, str]] = []
    voice_specs: dict[str, str] = {}
    variant_dir = data_dir / "voices" / "!v"

    for lang_spec in espeak_spec.ESPEAK_LANGUAGE_SPECS:
        dict_path = data_dir / lang_spec.dict_name
        lang_path = data_dir.joinpath(*lang_spec.lang_rel)
        try:
            has_dict = dict_path.is_file() and dict_path.stat().st_size > 0
            has_lang = lang_path.is_file() and lang_path.stat().st_size > 0
        except OSError:
            has_dict = False
            has_lang = False
        if not (has_dict and has_lang):
            continue

        added_variant = False
        for variant_code, variant_label in espeak_spec.ESPEAK_VARIANTS:
            if not (variant_dir / variant_code).is_file():
                continue
            voice_id = f"{lang_spec.id_prefix}_{variant_code}"
            voices.append(
                {
                    "id": voice_id,
                    "label": f"{lang_spec.label_prefix} {variant_label} (Formant)",
                    "language": lang_spec.language,
                    "description": lang_spec.description,
                }
            )
            voice_specs[voice_id] = f"{lang_spec.espeak_lang}+{variant_code}"
            added_variant = True

        if not added_variant:
            voices.append(
                {
                    "id": lang_spec.id_prefix,
                    "label": f"{lang_spec.label_prefix} Default (Formant)",
                    "language": lang_spec.language,
                    "description": lang_spec.description,
                }
            )
            voice_specs[lang_spec.id_prefix] = lang_spec.espeak_lang

    if not voices:
        raise ValueError(
            "eSpeak NG bundle is missing supported built-in language data "
            "(expected locale and *_dict files such as en_dict/en-US, cmn_dict/cmn, ja_dict/ja)"
        )
    return voices, voice_specs


def discover_espeak_voices(model_dir: Path) -> list[dict[str, str]]:
    """Discover built-in eSpeak NG formant voices backed by actual locale/dict files without spawning processes."""
    voices, _ = _discover_espeak_catalog(model_dir)
    return voices


def _existing_dir(value: Any, name: str) -> Path:
    if not isinstance(value, str) or not value.strip():
        raise ValueError(f"{name} must be a non-empty directory path")
    path = Path(value).expanduser().resolve()
    if not path.is_dir():
        raise ValueError(f"{name} must be an existing local directory: {path}")
    return path


def _normalize_lang_parts(tag: str) -> list[str]:
    parts = tag.strip().replace("_", "-").lower().split("-")
    if parts and parts[0] == "cmn":
        return ["zh"]
    if len(parts) >= 2 and parts[0] == "zh" and parts[1] == "cmn":
        return ["zh"]
    return parts


def _language_matches(voice_lang: str, requested_lang: str) -> bool:
    v_parts = _normalize_lang_parts(voice_lang)
    r_parts = _normalize_lang_parts(requested_lang)
    if not v_parts[0] or not r_parts[0] or v_parts[0] != r_parts[0]:
        return False
    if len(v_parts) == 1 or len(r_parts) == 1:
        return True
    return v_parts[1:] == r_parts[1:]


def _lexicon_languages(lexicons: list[str]) -> set[str]:
    """Derive supported language tags from sherpa-style lexicon filenames (lexicon-us-en.txt)."""
    languages: set[str] = set()
    for raw in lexicons:
        stem = Path(raw).stem
        if not stem.startswith("lexicon"):
            continue
        tokens = [t for t in stem.split("-")[1:] if t]
        codes = [t.lower() for t in tokens if len(t) in (2, 3) and t.isalpha()]
        if len(codes) >= 2:
            languages.add(codes[-1])
        elif codes:
            languages.add(codes[0])
        elif stem == "lexicon":
            languages.add("en")
    return languages


_MIN_AUDIBLE_PEAK_PCM = 32
_MIN_LOW_PEAK_PCM = 64
_MIN_LOW_PEAK_RMS_PCM = 8.0
_OMNI_SILENT_MAX_RETRIES = 2
_OMNI_LANG_RE = re.compile(r"[a-z]{2,8}(?:-[a-z0-9]{1,8})*")


def _sample_supported_languages(sample: Any) -> tuple[str, ...]:
    """Return effective supported language tags from an OmniSample (or legacy language fallback)."""
    raw = getattr(sample, "supported_languages", ())
    if raw:
        return tuple(raw)
    lang = getattr(sample, "language", "")
    return (lang,) if isinstance(lang, str) and lang else ()


def _omni_model_supports(language: str, supported: Any) -> bool:
    norm = language.strip().lower().replace("_", "-")
    if not norm:
        return False
    primary = norm.split("-", 1)[0]
    if norm in supported or primary in supported:
        return True
    if primary == "cmn" and "zh" in supported:
        return True
    return False


def _is_silent_audio_error(exc: ValueError) -> bool:
    diag = getattr(exc, "_tts_diagnostics", None)
    return _is_dict(diag) and diag.get("problem") == "silent"


class _BlockBareTritonNamespace:
    """Meta-path hook blocking a bare PEP 420 'triton/' directory from shadowing Triton."""

    @staticmethod
    def find_spec(fullname: str, *_args: object, **_kwargs: object) -> Any:
        if fullname == "triton" or fullname.startswith("triton."):
            raise ModuleNotFoundError("Ignoring bare namespace directory named 'triton'")
        return None


def _guard_namespace_triton() -> None:
    """Block a bare 'triton/' folder on sys.path (e.g. a cache dir) from breaking torch._dynamo."""
    if "triton" in sys.modules:
        return
    try:
        spec = importlib.util.find_spec("triton")
    except (ImportError, ValueError):
        return
    if spec is not None and spec.origin is None:
        if not any(isinstance(finder, _BlockBareTritonNamespace) for finder in sys.meta_path):
            sys.meta_path.insert(0, _BlockBareTritonNamespace())  # type: ignore[arg-type]


def _sherpa_has_cuda_provider(sherpa_onnx: Any) -> bool:
    pkg_file = getattr(sherpa_onnx, "__file__", None)
    checked_bundled = False
    if isinstance(pkg_file, str) and pkg_file:
        lib_dir = Path(pkg_file).resolve().parent / "lib"
        if lib_dir.is_dir():
            try:
                entries = list(lib_dir.iterdir())
            except OSError:
                entries = []
            if any("providers_cuda" in entry.name.lower() and entry.is_file() for entry in entries):
                return True
            if any("onnxruntime" in entry.name.lower() and entry.is_file() for entry in entries):
                checked_bundled = True
    if not checked_bundled and importlib.util.find_spec("onnxruntime") is not None:
        ort = importlib.import_module("onnxruntime")
        return "CUDAExecutionProvider" in ort.get_available_providers()
    return False


def _write_mono_wav(output: Path, samples: Any, sample_rate: int) -> None:
    import numpy as np

    arr = np.asarray(samples, dtype=np.float32)
    if arr.ndim == 2 and 1 in arr.shape:
        arr = arr.reshape(-1)
    if arr.ndim != 1 or arr.size == 0 or not np.isfinite(arr).all():
        error = ValueError("TTS engine returned invalid mono audio samples")
        setattr(error, '_tts_diagnostics', {
            'problem': 'shape' if arr.ndim != 1 else 'empty' if arr.size == 0 else 'nonfinite',
            'shape': list(arr.shape), 'samples': int(arr.size), 'sample_rate': int(sample_rate),
            'nan_samples': int(np.count_nonzero(np.isnan(arr))),
            'inf_samples': int(np.count_nonzero(np.isinf(arr))),
        })
        raise error
    if sample_rate <= 0:
        raise ValueError("TTS engine returned invalid sample_rate")
    pcm = (np.clip(arr, -1.0, 1.0) * 32767.0).astype("<i2")
    pcm_i32 = pcm.astype(np.int32)
    peak_pcm = int(np.max(np.abs(pcm_i32)))
    rms_pcm = float(np.sqrt(np.mean(pcm_i32.astype(np.float64) ** 2)))
    if peak_pcm < _MIN_AUDIBLE_PEAK_PCM or (
        peak_pcm < _MIN_LOW_PEAK_PCM and rms_pcm < _MIN_LOW_PEAK_RMS_PCM
    ):
        error = ValueError("TTS engine returned silent or near-silent audio samples")
        setattr(error, '_tts_diagnostics', {
            'problem': 'silent',
            'shape': list(arr.shape), 'samples': int(arr.size), 'sample_rate': int(sample_rate),
            'peak_pcm': peak_pcm, 'rms_pcm': round(rms_pcm, 4),
            'nan_samples': 0, 'inf_samples': 0,
        })
        raise error
    output.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=".tts-", suffix=".wav.tmp", dir=str(output.parent))
    os.close(fd)
    tmp_path = Path(tmp_name)
    try:
        with wave.open(str(tmp_path), "wb") as wf:
            wf.setnchannels(1)
            wf.setsampwidth(2)
            wf.setframerate(int(sample_rate))
            wf.writeframes(pcm.tobytes())
        os.replace(tmp_path, output)
    except BaseException:
        tmp_path.unlink(missing_ok=True)
        raise


def _validate_mono_pcm16(pcm_bytes: bytes, sample_rate: int) -> None:
    if sample_rate <= 0:
        raise ValueError("TTS engine returned invalid sample_rate")
    if len(pcm_bytes) < 2 or (len(pcm_bytes) % 2) != 0:
        error = ValueError("TTS engine returned invalid mono audio samples")
        setattr(error, "_tts_diagnostics", {
            "problem": "empty" if not pcm_bytes else "shape",
            "shape": [len(pcm_bytes) // 2],
            "samples": len(pcm_bytes) // 2,
            "sample_rate": int(sample_rate),
            "nan_samples": 0,
            "inf_samples": 0,
        })
        raise error

    # One sample at or above both peak thresholds rules out silence regardless of RMS.
    # A missed peak proves nothing, so keep the full scan and diagnostics below.
    count = len(pcm_bytes) // 2
    probe_limit = 256
    stride = (count + probe_limit - 1) // probe_limit
    audible_peak = max(_MIN_AUDIBLE_PEAK_PCM, _MIN_LOW_PEAK_PCM)
    for offset in range(0, len(pcm_bytes), 2 * stride):
        if abs(struct.unpack_from("<h", pcm_bytes, offset)[0]) >= audible_peak:
            return

    samples = array.array("h")
    samples.frombytes(pcm_bytes)
    if sys.byteorder != "little":
        samples.byteswap()
    peak_pcm = max(abs(int(val)) for val in samples)
    rms_pcm = math.sqrt(sum(int(val) * int(val) for val in samples) / count)
    if peak_pcm < _MIN_AUDIBLE_PEAK_PCM or (
        peak_pcm < _MIN_LOW_PEAK_PCM and rms_pcm < _MIN_LOW_PEAK_RMS_PCM
    ):
        error = ValueError("TTS engine returned silent or near-silent audio samples")
        setattr(error, "_tts_diagnostics", {
            "problem": "silent",
            "shape": [count],
            "samples": count,
            "sample_rate": int(sample_rate),
            "peak_pcm": peak_pcm,
            "rms_pcm": round(rms_pcm, 4),
            "nan_samples": 0,
            "inf_samples": 0,
        })
        raise error


def _write_mono_pcm16_wav(output: Path, pcm_bytes: bytes, sample_rate: int) -> None:
    """Validate little-endian 16-bit mono PCM audio without requiring numpy and write WAV atomically."""
    _validate_mono_pcm16(pcm_bytes, sample_rate)

    output.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=".tts-", suffix=".wav.tmp", dir=str(output.parent))
    os.close(fd)
    tmp_path = Path(tmp_name)
    try:
        with wave.open(str(tmp_path), "wb") as wf:
            wf.setnchannels(1)
            wf.setsampwidth(2)
            wf.setframerate(int(sample_rate))
            wf.writeframes(pcm_bytes)
        os.replace(tmp_path, output)
    except BaseException:
        tmp_path.unlink(missing_ok=True)
        raise


def _parse_espeak_wav_stdout(raw: bytes) -> tuple[bytes, int]:
    """Parse canonical or streaming RIFF/WAVE PCM16 output emitted by espeak-ng --stdout."""
    if len(raw) < 44 or raw[:4] != b"RIFF" or raw[8:12] != b"WAVE":
        raise RuntimeError("eSpeak NG did not emit a valid RIFF/WAVE stream")
    pos = 12
    total = len(raw)
    channels = 0
    sample_rate = 0
    bits_per_sample = 0
    audio_format = 0
    pcm_bytes: bytes | None = None

    while pos + 8 <= total:
        chunk_id = raw[pos : pos + 4]
        chunk_size = struct.unpack_from("<I", raw, pos + 4)[0]
        data_start = pos + 8
        if chunk_id == b"fmt ":
            if chunk_size < 16 or data_start + 16 > total:
                raise RuntimeError("eSpeak NG emitted a truncated WAV fmt chunk")
            audio_format, channels, sample_rate, _, _, bits_per_sample = struct.unpack_from(
                "<HHIIHH", raw, data_start
            )
            pos = data_start + chunk_size + (chunk_size & 1)
        elif chunk_id == b"data":
            # espeak-ng --stdout writes a streaming placeholder size (e.g. 0x7ffff000).
            if chunk_size >= 0x7FFF0000 or data_start + chunk_size > total:
                pcm_bytes = raw[data_start:]
            else:
                pcm_bytes = raw[data_start : data_start + chunk_size]
            break
        else:
            if data_start + chunk_size > total:
                break
            pos = data_start + chunk_size + (chunk_size & 1)

    if audio_format != 1 or channels != 1 or bits_per_sample != 16 or sample_rate <= 0:
        raise RuntimeError(
            f"Unsupported eSpeak NG WAV format (fmt={audio_format}, ch={channels}, bits={bits_per_sample}, sr={sample_rate})"
        )
    if pcm_bytes is None:
        raise RuntimeError("eSpeak NG WAV stream is missing its PCM data chunk")
    if len(pcm_bytes) % 2 != 0:
        pcm_bytes = pcm_bytes[:-1]
    return pcm_bytes, int(sample_rate)


def _win32_short_path_bytes(path: Path) -> bytes:
    """Return an ANSI-safe path encoding for C libraries on Windows when Unicode paths exist."""
    text = str(path)
    if os.name == "nt" and not text.isascii():
        try:
            buf_len = 32768
            buf = ctypes.create_unicode_buffer(buf_len)
            written = ctypes.windll.kernel32.GetShortPathNameW(text, buf, buf_len)
            if 0 < written < buf_len and buf.value:
                return buf.value.encode("utf-8")
        except (AttributeError, OSError):
            pass
    return text.encode("utf-8")


_WAV_FINGERPRINT_WINDOW = 4096
_META_FINGERPRINT_MAX_BYTES = 262_144
_OMNI_PROMPT_CACHE_LIMIT = 64


def _omni_wav_fingerprint(path: Path) -> str:
    st = path.stat()
    size = st.st_size
    hasher = hashlib.sha256()
    hasher.update(f"{size}\0{st.st_mtime_ns}\0{st.st_ino}\0".encode("utf-8"))
    with path.open("rb") as fh:
        if size <= _WAV_FINGERPRINT_WINDOW * 2:
            while chunk := fh.read(_WAV_FINGERPRINT_WINDOW):
                hasher.update(chunk)
        else:
            hasher.update(fh.read(_WAV_FINGERPRINT_WINDOW))
            mid = max(0, (size // 2) - (_WAV_FINGERPRINT_WINDOW // 2))
            fh.seek(mid)
            hasher.update(fh.read(_WAV_FINGERPRINT_WINDOW))
            fh.seek(max(0, size - _WAV_FINGERPRINT_WINDOW))
            hasher.update(fh.read(_WAV_FINGERPRINT_WINDOW))
    return hasher.hexdigest()[:24]


def _omni_meta_fingerprint(path: Path) -> str:
    try:
        st = path.stat()
    except OSError:
        return ""
    if not stat.S_ISREG(st.st_mode):
        return ""
    hasher = hashlib.sha256()
    hasher.update(f"{st.st_size}\0{st.st_mtime_ns}\0{st.st_ino}\0".encode("utf-8"))
    if st.st_size <= _META_FINGERPRINT_MAX_BYTES:
        try:
            with path.open("rb") as fh:
                hasher.update(fh.read(_META_FINGERPRINT_MAX_BYTES))
        except OSError:
            return ""
    return hasher.hexdigest()[:24]


def _omni_root_stat_sig(path: Path) -> tuple[int, int, int] | None:
    try:
        st = path.stat()
    except OSError:
        return None
    if not stat.S_ISDIR(st.st_mode):
        return None
    return (st.st_mtime_ns, st.st_ctime_ns, st.st_ino)


class Worker:
    def __init__(self) -> None:
        self.engine: str | None = None
        self.device: str | None = None
        self.model: Any = None
        self.sample_rate: int = 0
        self._voices: list[dict[str, Any]] = []
        self._voice_langs: dict[str, str] = {}
        self._voice_supported_langs: dict[str, tuple[str, ...]] = {}
        self._voice_explicit_langs: set[str] = set()
        self._kokoro_mode: str | None = None
        self._kokoro_sids: dict[str, int] = {}
        self._kokoro_pt_paths: dict[str, Path] = {}
        self._kokoro_repo_id: str = "hexgrad/Kokoro-82M"
        self._kokoro_pipelines: dict[str, Any] = {}
        self._omni_dir: Path | None = None
        self._omni_refs: dict[str, tuple[Path, str, Path, str]] = {}
        self._omni_prompts: dict[str, Any] = {}
        self._omni_prompt_keys: dict[str, tuple[str, str, str]] = {}
        self._omni_root_sig: tuple[int, int, int] | None = None
        self._espeak_mode: str | None = None
        self._espeak_cli: Path | None = None
        self._espeak_data_parent: Path | None = None
        self._espeak_lib: Any = None
        self._espeak_cb_ref: Any = None
        self._espeak_pcm_chunks: list[bytes] = []
        self._espeak_voice_specs: dict[str, str] = {}
        self._supertonic_model_dir: Path | None = None
        self._supertonic_styles: dict[str, Any] = {}

    def load(self, request: dict[str, Any]) -> dict[str, Any]:
        if self.model is not None:
            raise ValueError("A TTS model is already loaded in this worker")
        engine = request.get("engine")
        if engine not in ("vieneu", "kokoro", "omnivoice", "espeak", "supertonic"):
            raise ValueError(f"Unsupported TTS engine: {engine!r}")
        device = request.get("device", "cpu")
        if device not in ("cpu", "cuda"):
            raise ValueError(f"Unsupported device: {device!r}")
        model_dir = _existing_dir(request.get("model_path"), "model_path")
        hf_cache_raw = request.get("hf_cache")
        hf_cache = _existing_dir(hf_cache_raw, "hf_cache") if hf_cache_raw is not None else None

        os.environ["HF_HUB_OFFLINE"] = "1"
        os.environ["TRANSFORMERS_OFFLINE"] = "1"
        os.environ["HF_DATASETS_OFFLINE"] = "1"
        if hf_cache is not None:
            os.environ["HF_HUB_CACHE"] = str(hf_cache)

        if engine == "vieneu":
            if hf_cache is None:
                raise ValueError("hf_cache is required for VieNeu")
            self._load_vieneu(model_dir, device)
        elif engine == "kokoro":
            self._load_kokoro(model_dir, device)
        elif engine == "espeak":
            self._load_espeak(model_dir, device)
        elif engine == "supertonic":
            self._load_supertonic(model_dir, device)
        else:
            self._load_omnivoice(model_dir, device, request.get("voice_dir"))

        self.engine = engine
        self.device = device
        result: dict[str, Any] = {
            "sample_rate": self.sample_rate,
            "device": self.device,
            "voices": list(self._voices),
        }
        if engine == "omnivoice":
            result["supports_voices_refresh"] = True
        return result

    def _load_vieneu(self, model_dir: Path, device: str) -> None:
        if device == "cuda":
            _guard_namespace_triton()
        Vieneu = importlib.import_module('vieneu').Vieneu

        if device == "cuda":
            model = Vieneu(
                mode="v3turbo",
                backend="pytorch",
                device="cuda",
                dtype="auto",
                backbone_repo=str(model_dir),
            )
            eng = getattr(model, "engine", None)
            actual_dev = getattr(eng, "device", None)
            if getattr(model, "backend", None) != "pytorch" or getattr(actual_dev, "type", None) != "cuda":
                raise RuntimeError("VieNeu CUDA backend did not load on CUDA; CPU fallback is disabled")
        else:
            if (model_dir / "onnx_update").is_dir():
                onnx_dir = model_dir / "onnx_update"
                precision = "fp32"
            elif (model_dir / "onnx_int8").is_dir():
                onnx_dir = model_dir / "onnx_int8"
                precision = "int8"
            else:
                raise ValueError(
                    "VieNeu CPU ONNX assets missing: expected 'onnx_update' or 'onnx_int8' directory"
                )
            model = Vieneu(
                mode="v3turbo",
                backend="onnx",
                device="cpu",
                precision=precision,
                onnx_dir=str(onnx_dir),
                backbone_repo=str(model_dir),
            )

        voices: list[dict[str, str]] = []
        voice_langs: dict[str, str] = {}
        for item in model.list_preset_voices():
            if not _is_voice_entry(item) or len(item) != 2:
                raise ValueError("Invalid VieNeu preset voice entry")
            label, voice_id = item
            if not isinstance(label, str) or not label.strip() or not isinstance(voice_id, str) or not voice_id.strip():
                raise ValueError("Invalid VieNeu preset voice entry")
            clean_id = voice_id.strip()
            voices.append({"id": clean_id, "label": label.strip(), "language": "vi"})
            voice_langs[clean_id] = "vi"
        if not voices:
            raise ValueError("VieNeu preset voice catalog is empty")

        self.model = model
        self.sample_rate = int(model.sample_rate)
        self._voices = voices
        self._voice_langs = voice_langs

    def _load_kokoro(self, model_dir: Path, device: str) -> None:
        onnx_file = model_dir / "model.onnx"
        if not onnx_file.is_file():
            onnx_file = model_dir / "model.int8.onnx"
        voices_bin = model_dir / "voices.bin"
        tokens_txt = model_dir / "tokens.txt"

        if onnx_file.is_file() and voices_bin.is_file() and tokens_txt.is_file():
            self._load_kokoro_sherpa(model_dir, onnx_file, voices_bin, tokens_txt, device)
            return

        config_json = model_dir / "config.json"
        voices_dir = model_dir / "voices"
        pth_files = sorted(model_dir.glob("*.pth"))
        if config_json.is_file() and voices_dir.is_dir() and pth_files:
            self._load_kokoro_native(config_json, voices_dir, pth_files, device)
            return

        raise ValueError(
            "Invalid Kokoro local model directory: expected either a sherpa-onnx bundle "
            "(model.onnx/model.int8.onnx, voices.bin, tokens.txt, lexicon*.txt) or a native "
            "Kokoro snapshot (config.json, *.pth, voices/*.pt)"
        )

    def _load_kokoro_sherpa(
        self,
        model_dir: Path,
        model_file: Path,
        voices_bin: Path,
        tokens_txt: Path,
        device: str,
    ) -> None:
        sherpa_onnx = importlib.import_module('sherpa_onnx')
        if device == "cuda" and not _sherpa_has_cuda_provider(sherpa_onnx):
            raise RuntimeError("CUDAExecutionProvider unavailable for Kokoro ONNX; CPU fallback is disabled")

        voices, sids = _discover_kokoro_onnx_voices(model_dir, model_file)

        lexicons = _discover_kokoro_lexicons(model_dir)

        espeak_dir = model_dir / "espeak-ng-data"
        data_dir = str(espeak_dir) if espeak_dir.is_dir() else ""
        if not lexicons and not data_dir:
            raise ValueError("Kokoro ONNX bundle is missing lexicon files and espeak-ng-data")

        rule_fsts = [
            str(model_dir / name)
            for name in ("date-zh.fst", "phone-zh.fst", "number-zh.fst")
            if (model_dir / name).is_file()
        ]

        # Windows Kaldi opens FST filenames through a narrow API. A comma in
        # the parent path also splits sherpa's list of lexicons. Pass only
        # bundle-relative names during synchronous loading in this worker.
        relative = (os.name == "nt" and not str(model_dir).isascii()) or "," in str(model_dir)
        if relative:
            model_file = Path(model_file.name)
            voices_bin = Path(voices_bin.name)
            tokens_txt = Path(tokens_txt.name)
            lexicons = [Path(path).name for path in lexicons]
            rule_fsts = [Path(path).name for path in rule_fsts]
            data_dir = espeak_dir.name if data_dir else ""

        kokoro_cfg = sherpa_onnx.OfflineTtsKokoroModelConfig(
            model=str(model_file),
            voices=str(voices_bin),
            tokens=str(tokens_txt),
            lexicon=",".join(lexicons),
            data_dir="" if lexicons else data_dir,
        )
        model_cfg = sherpa_onnx.OfflineTtsModelConfig(
            kokoro=kokoro_cfg,
            num_threads=max(1, min(4, os.cpu_count() or 1)),
            debug=False,
            provider=device,
        )
        tts_cfg = sherpa_onnx.OfflineTtsConfig(
            model=model_cfg,
            rule_fsts=",".join(rule_fsts),
        )
        with contextlib.chdir(model_dir) if relative else contextlib.nullcontext():
            tts = sherpa_onnx.OfflineTts(tts_cfg)

        supported = _lexicon_languages(lexicons)
        if supported:
            kept = [v for v in voices if any(_language_matches(v["language"], lang) for lang in supported)]
            if not kept:
                raise ValueError(
                    f"Kokoro bundle voices share no language with its lexicons ({sorted(supported)})"
                )
            keep = {v["id"] for v in kept}
            voices = kept
            sids = {name: sid for name, sid in sids.items() if name in keep}

        self.model = tts
        self.sample_rate = int(tts.sample_rate)
        self._voices = voices
        self._voice_langs = {item["id"]: item["language"] for item in voices}
        self._kokoro_mode = "sherpa"
        self._kokoro_sids = sids

    def _load_kokoro_native(
        self,
        config_json: Path,
        voices_dir: Path,
        pth_files: list[Path],
        device: str,
    ) -> None:
        torch = importlib.import_module('torch')
        KModel = importlib.import_module('kokoro').KModel

        if device == "cuda" and not torch.cuda.is_available():
            raise RuntimeError("CUDA unavailable for native Kokoro PyTorch; CPU fallback is disabled")

        pt_files = sorted(p for p in voices_dir.glob("*.pt") if p.is_file())
        if not pt_files:
            raise ValueError("Native Kokoro snapshot has no voices/*.pt files")

        voices: list[dict[str, str]] = []
        pt_paths: dict[str, Path] = {}
        for pt_file in pt_files:
            entry = _kokoro_voice_entry(pt_file.stem)
            voices.append(entry)
            pt_paths[entry["id"]] = pt_file

        preferred_pth = next(
            (p for p in pth_files if p.name in ("kokoro-v1_1-zh.pth", "kokoro-v1_0.pth")),
            pth_files[0],
        )
        repo_id = "hexgrad/Kokoro-82M-v1.1-zh" if "1_1" in preferred_pth.name or "1.1" in preferred_pth.name else "hexgrad/Kokoro-82M"

        kmodel = KModel(repo_id=repo_id, config=str(config_json), model=str(preferred_pth)).to(device).eval()
        first_param = next(kmodel.parameters(), None)
        if first_param is not None and first_param.device.type != device:
            raise RuntimeError(f"Kokoro model loaded on {first_param.device.type}, expected {device}")

        self.model = kmodel
        self.sample_rate = 24000
        self._voices = voices
        self._voice_langs = {item["id"]: item["language"] for item in voices}
        self._kokoro_mode = "native"
        self._kokoro_pt_paths = pt_paths
        self._kokoro_repo_id = repo_id
        self._kokoro_pipelines = {}

    def _load_omnivoice(self, model_dir: Path, device: str, voice_dir: Any) -> None:
        for name in ("config.json", "model.safetensors", "tokenizer.json", "tokenizer_config.json",
                     "audio_tokenizer/config.json", "audio_tokenizer/model.safetensors",
                     "audio_tokenizer/preprocessor_config.json"):
            if not (model_dir / name).is_file():
                raise ValueError(f"Snapshot OmniVoice thiếu {name}: {model_dir}")
        if not isinstance(voice_dir, str) or not voice_dir:
            raise ValueError("OmniVoice cần thư mục lưu giọng.")
        self._omni_dir = Path(voice_dir).expanduser().resolve()
        _guard_namespace_triton()
        try:
            torch = importlib.import_module('torch')
            OmniVoice = importlib.import_module('omnivoice').OmniVoice
        except ImportError as exc:
            raise RuntimeError(f"Cài OmniVoice và PyTorch vào Python đã chọn: {exc}") from exc

        if device == "cuda" and not torch.cuda.is_available():
            raise RuntimeError("PyTorch không dùng được CUDA. Chọn CPU hoặc kiểm tra bản PyTorch CUDA.")
        model = OmniVoice.from_pretrained(
            str(model_dir), device_map=device, dtype=torch.float16 if device == "cuda" else torch.float32,
            local_files_only=True, load_asr=False,
        )
        if model.device.type != device:
            raise RuntimeError(f"OmniVoice nạp trên {model.device}, không phải {device}.")
        self.model = model
        self.sample_rate = int(model.sampling_rate)
        self._reload_omni_catalog()

    def _load_espeak(self, model_dir: Path, device: str) -> None:
        if device != "cpu":
            raise RuntimeError("eSpeak NG only supports CPU formant synthesis; CUDA is unsupported")
        voices, voice_specs = _discover_espeak_catalog(model_dir)
        data_dir = find_espeak_data_dir(model_dir)
        assert data_dir is not None

        cli = find_espeak_cli(model_dir)
        if cli is not None:
            # Running official espeak-ng CLI via subprocess keeps GPL-3.0 binary out-of-process.
            # Using cwd=data_dir.parent with --path . avoids Windows ANSI argv issues on Unicode paths.
            # Probe via --voices rather than --version (espeak-ng 1.52.0 Windows CLI crashes on --version).
            probe_lang = voice_specs[voices[0]["id"]].split("+", 1)[0]
            creationflags = int(getattr(subprocess, "CREATE_NO_WINDOW", 0)) if os.name == "nt" else 0
            try:
                probe = subprocess.run(
                    [str(cli), "--path", ".", f"--voices={probe_lang}"],
                    cwd=str(data_dir.parent),
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    shell=False,
                    timeout=15.0,
                    creationflags=creationflags,
                )
            except (OSError, subprocess.TimeoutExpired) as exc:
                raise RuntimeError(f"Failed to execute eSpeak NG CLI ({cli}): {exc}") from exc
            if probe.returncode != 0:
                detail = (probe.stderr or probe.stdout).decode("utf-8", errors="replace").strip()[-400:]
                raise RuntimeError(
                    f"eSpeak NG CLI probe failed with exit code {probe.returncode}"
                    + (f": {detail}" if detail else "")
                )

            self.model = cli
            self.sample_rate = 22050
            self._voices = voices
            self._voice_langs = {item["id"]: item["language"] for item in voices}
            self._espeak_mode = "cli"
            self._espeak_cli = cli
            self._espeak_data_parent = data_dir.parent
            self._espeak_voice_specs = voice_specs
            return

        lib_path = find_espeak_library(model_dir)
        if lib_path is None:
            raise ValueError(
                "Invalid eSpeak NG directory: expected espeak-ng executable or libespeak-ng shared library"
            )
        try:
            lib = ctypes.CDLL(str(lib_path))
            lib.espeak_Initialize.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_char_p, ctypes.c_int]
            lib.espeak_Initialize.restype = ctypes.c_int
            lib.espeak_SetVoiceByName.argtypes = [ctypes.c_char_p]
            lib.espeak_SetVoiceByName.restype = ctypes.c_int
            lib.espeak_Synth.argtypes = [
                ctypes.c_char_p,
                ctypes.c_size_t,
                ctypes.c_uint,
                ctypes.c_int,
                ctypes.c_uint,
                ctypes.c_uint,
                ctypes.POINTER(ctypes.c_uint),
                ctypes.c_void_p,
            ]
            lib.espeak_Synth.restype = ctypes.c_int
            cb_type = ctypes.CFUNCTYPE(
                ctypes.c_int,
                ctypes.POINTER(ctypes.c_short),
                ctypes.c_int,
                ctypes.c_void_p,
            )
            lib.espeak_SetSynthCallback.argtypes = [cb_type]
            lib.espeak_SetSynthCallback.restype = None
            lib.espeak_Terminate.argtypes = []
            lib.espeak_Terminate.restype = ctypes.c_int
        except (OSError, AttributeError) as exc:
            raise RuntimeError(f"Failed to load eSpeak NG shared library ({lib_path}): {exc}") from exc

        sr = int(lib.espeak_Initialize(_ESPEAK_AUDIO_OUTPUT_SYNCHRONOUS, 0, _win32_short_path_bytes(data_dir), 0))
        if sr <= 0:
            raise RuntimeError(f"eSpeak NG library failed to initialize with data directory: {data_dir}")

        chunks: list[bytes] = []

        def _synth_cb(wav_ptr: Any, num_samples: int, _events: Any) -> int:
            if wav_ptr and num_samples > 0:
                chunks.append(ctypes.string_at(wav_ptr, num_samples * 2))
            return 0

        cb_ref = cb_type(_synth_cb)
        lib.espeak_SetSynthCallback(cb_ref)

        self.model = lib
        self.sample_rate = sr
        self._voices = voices
        self._voice_langs = {item["id"]: item["language"] for item in voices}
        self._espeak_mode = "dll"
        self._espeak_lib = lib
        self._espeak_cb_ref = cb_ref
        self._espeak_pcm_chunks = chunks
        self._espeak_voice_specs = voice_specs

    def _load_supertonic(self, model_dir: Path, device: str) -> None:
        if device != "cpu":
            raise RuntimeError("Supertonic 3 (ONNX) only supports CPU inference; CUDA is unsupported")
        st_mod = _load_supertonic_helpers()
        voices = list(st_mod.discover_supertonic_voices(model_dir))
        try:
            TTS = importlib.import_module("supertonic").TTS
        except ImportError as exc:
            raise RuntimeError(
                f"Cài gói supertonic (và onnxruntime) vào môi trường Python đã chọn: {exc}"
            ) from exc

        tts = TTS(
            model="supertonic-3",
            model_dir=str(model_dir),
            auto_download=False,
            intra_op_num_threads=max(1, min(4, os.cpu_count() or 1)),
        )
        self.model = tts
        self.sample_rate = int(tts.sample_rate)
        self._voices = voices
        self._voice_langs = {item["id"]: item["language"] for item in voices}
        self._supertonic_model_dir = model_dir
        self._supertonic_styles = {}

    def _store_omni_prompt(self, voice_id: str, prompt: Any, cache_key: tuple[str, str, str]) -> None:
        self._omni_prompts.pop(voice_id, None)
        self._omni_prompts[voice_id] = prompt
        self._omni_prompt_keys[voice_id] = cache_key
        while len(self._omni_prompts) > _OMNI_PROMPT_CACHE_LIMIT:
            oldest_id = next(iter(self._omni_prompts))
            self._omni_prompts.pop(oldest_id, None)
            self._omni_prompt_keys.pop(oldest_id, None)

    def _voice_supports_language(self, voice_id: str, language: str) -> bool:
        explicit = self._voice_supported_langs.get(voice_id, ())
        if explicit:
            return any(_language_matches(tag, language) for tag in explicit)
        return _language_matches(self._voice_langs[voice_id], language)

    def _reload_omni_catalog(self) -> None:
        if self._omni_dir is None or self.model is None:
            return
        presets_mod = _load_omni_presets()
        self._omni_root_sig = _omni_root_stat_sig(self._omni_dir)
        samples = presets_mod.read_omni_samples(self._omni_dir)
        supported = self.model.supported_language_ids()
        self._voices = []
        self._voice_langs = {}
        self._voice_supported_langs = {}
        self._voice_explicit_langs = set()
        self._omni_refs = {}
        meta_fps: dict[Path, str] = {}
        pending_variants: list[tuple[Any, Path]] = []

        def _folder_meta_fp(wav_path: Path) -> tuple[Path, str]:
            meta_path = wav_path.parent / "voice.json"
            fp = meta_fps.get(meta_path)
            if fp is None:
                fp = _omni_meta_fingerprint(meta_path)
                meta_fps[meta_path] = fp
            return meta_path, fp

        for sample in samples:
            lang = sample.language
            sample_supported = _sample_supported_languages(sample)
            if sample_supported:
                effective_supported = tuple(t for t in sample_supported if _omni_model_supports(t, supported))
                if not effective_supported:
                    continue
            else:
                if not _omni_model_supports(lang, supported):
                    continue
                effective_supported = ()
            wav = Path(sample.preview)
            if not wav.is_file():
                continue
            if sample.base_voice_id or sample.emotion:
                pending_variants.append((sample, wav))
                continue
            meta_path, meta_fp = _folder_meta_fp(wav)
            self._register_omni_sample(
                sample.id,
                sample.label,
                lang,
                wav,
                sample.sample_text,
                sample.description,
                audio_revision=str(getattr(sample, "audio_revision", "")),
                meta_path=meta_path,
                meta_fp=meta_fp,
                supported_languages=effective_supported,
            )
        for sample, wav in pending_variants:
            base = next((voice for voice in self._voices if voice["id"] == sample.base_voice_id), None)
            if base is None or base.get("base_voice_id"):
                continue
            if sample.emotion not in ("neutral", "angry", "sad", "happy"):
                continue
            base_supported = self._voice_supported_langs.get(base["id"], ())
            var_supported = _sample_supported_languages(sample)
            if var_supported:
                effective_var = tuple(t for t in var_supported if _omni_model_supports(t, supported))
                if not effective_var:
                    continue
                if base_supported and not any(
                    any(_language_matches(b, v) for b in base_supported)
                    for v in effective_var
                ):
                    continue
            else:
                if not _language_matches(base["language"], sample.language):
                    continue
                effective_var = base_supported
            if any(
                voice.get("base_voice_id") == sample.base_voice_id and voice.get("emotion") == sample.emotion
                for voice in self._voices
            ):
                continue
            meta_path, meta_fp = _folder_meta_fp(wav)
            self._register_omni_sample(
                sample.id,
                sample.label,
                sample.language,
                wav,
                sample.sample_text,
                sample.description,
                sample.base_voice_id,
                sample.emotion,
                audio_revision=str(getattr(sample, "audio_revision", "")),
                meta_path=meta_path,
                meta_fp=meta_fp,
                supported_languages=effective_var,
            )

        for cached_id in list(self._omni_prompts):
            ref = self._omni_refs.get(cached_id)
            if ref is None:
                self._omni_prompts.pop(cached_id, None)
                self._omni_prompt_keys.pop(cached_id, None)
                continue
            wav, transcript, _, _ = ref
            cached_key = self._omni_prompt_keys.get(cached_id)
            if cached_key is None or cached_key[:2] != (str(wav), transcript.strip()):
                self._omni_prompts.pop(cached_id, None)
                self._omni_prompt_keys.pop(cached_id, None)

    def _omni_variant_metadata(
        self,
        data: dict[str, Any],
        language: str,
        explicit_supported: tuple[str, ...] | None = None,
    ) -> tuple[str, str, tuple[str, ...]]:
        base_voice_id, emotion = (data.get(key, "") for key in ("base_voice_id", "emotion"))
        if (not isinstance(base_voice_id, str) or not isinstance(emotion, str)
                or base_voice_id != base_voice_id.strip()):
            raise ValueError("base_voice_id và emotion phải là văn bản hợp lệ.")
        if not base_voice_id and not emotion:
            return "", "", explicit_supported if explicit_supported is not None else (language,)
        if not base_voice_id or emotion not in ("neutral", "angry", "sad", "happy"):
            raise ValueError("Chọn giọng gốc và cảm xúc neutral, angry, sad hoặc happy.")
        base = next((voice for voice in self._voices if voice["id"] == base_voice_id), None)
        if base is None:
            raise ValueError(f"Không tìm thấy giọng gốc '{base_voice_id}'.")
        if base.get("base_voice_id"):
            raise ValueError("Không thể dùng giọng cảm xúc làm giọng gốc.")
        base_supported = self._voice_supported_langs.get(base_voice_id)
        use_explicit = False
        if base_supported:
            first_lang = next(iter(base_supported))
            use_explicit = (
                base_voice_id in self._voice_explicit_langs
                or len(base_supported) > 1
                or not _language_matches(first_lang, base["language"])
            )
        if base_supported and use_explicit:
            if not any(_language_matches(tag, language) for tag in base_supported):
                raise ValueError("Ngôn ngữ giọng cảm xúc phải khớp với giọng gốc.")
        elif not _language_matches(base["language"], language):
            raise ValueError("Ngôn ngữ giọng cảm xúc phải khớp với giọng gốc.")
        existing = next((voice for voice in self._voices
                         if voice.get("base_voice_id") == base_voice_id and voice.get("emotion") == emotion), None)
        if existing is not None:
            raise ValueError(f"Giọng gốc đã có mẫu {emotion}: {existing['label']} ({existing['id']}). "
                             "Mẫu hiện có được giữ nguyên.")
        effective_supported = (
            explicit_supported if explicit_supported is not None else (base_supported or (language,))
        )
        return base_voice_id, emotion, effective_supported

    def _omni_supported_languages(self, data: dict[str, Any]) -> tuple[str, ...] | None:
        if "supported_languages" not in data or data["supported_languages"] is None:
            return None
        presets_mod = _load_omni_presets()
        langs = tuple(presets_mod.normalize_supported_languages(data["supported_languages"]))
        supported = self.model.supported_language_ids()
        for lang in langs:
            if not _omni_model_supports(lang, supported):
                raise ValueError(f"OmniVoice không hỗ trợ mã ngôn ngữ '{lang}'.")
        return langs

    def _omni_metadata(self, data: dict[str, Any]) -> tuple[str, str, str]:
        label, lang, text = (data.get(key) for key in ("label", "language", "text"))
        if not isinstance(label, str) or not 1 <= len(label.strip()) <= 80:
            raise ValueError("Tên giọng phải có từ 1 đến 80 ký tự.")
        if not isinstance(lang, str) or not _OMNI_LANG_RE.fullmatch(lang):
            raise ValueError("Mã ngôn ngữ không hợp lệ.")
        supported = self.model.supported_language_ids()
        if not _omni_model_supports(lang, supported):
            raise ValueError(f"OmniVoice không hỗ trợ mã ngôn ngữ '{lang}'.")
        if not isinstance(text, str) or not 1 <= len(text.strip()) <= 300:
            raise ValueError("Nội dung câu mẫu phải có từ 1 đến 300 ký tự.")
        return label.strip(), lang, text.strip()

    def _register_omni_sample(
        self,
        voice_id: str,
        label: str,
        language: str,
        wav: Path,
        text: str,
        description: object,
        base_voice_id: str = "",
        emotion: str = "",
        *,
        audio_revision: str = "",
        meta_path: Path | None = None,
        meta_fp: str | None = None,
        supported_languages: tuple[str, ...] = (),
    ) -> dict[str, Any]:
        if not isinstance(description, str):
            raise ValueError("Mô tả giọng phải là văn bản.")
        clean_text = text.strip()
        voice: dict[str, Any] = {
            "id": voice_id,
            "label": label.strip(),
            "language": language,
            "description": description.strip(),
            "sample_text": clean_text,
            "preview": str(wav),
            "base_voice_id": base_voice_id,
            "emotion": emotion,
        }
        if audio_revision:
            voice["audio_revision"] = audio_revision
        if supported_languages:
            voice["supported_languages"] = list(supported_languages)
            self._voice_supported_langs[voice_id] = supported_languages
        else:
            self._voice_supported_langs.pop(voice_id, None)
        resolved_meta = meta_path if meta_path is not None else (wav.parent / "voice.json")
        resolved_fp = meta_fp if meta_fp is not None else _omni_meta_fingerprint(resolved_meta)
        self._voices.append(voice)
        self._voice_langs[voice_id] = language
        self._omni_refs[voice_id] = (wav, clean_text, resolved_meta, resolved_fp)
        return voice

    def _register_omni_voice(self, voice_id: str, label: str, language: str, wav: Path, text: str,
                             description: object, base_voice_id: str = "", emotion: str = "",
                             *, supported_languages: tuple[str, ...] = ()) -> dict[str, Any]:
        display_label = f"{label.strip()} [{emotion}]" if emotion else label.strip()
        return self._register_omni_sample(
            voice_id, display_label, language, wav, text, description, base_voice_id, emotion,
            supported_languages=supported_languages,
        )

    def _omni_language_id(self, language: str) -> str:
        supported = self.model.supported_language_ids()
        if language in supported:
            return language
        primary = language.split("-", 1)[0]
        if primary == "cmn" and "zh" in supported:
            return "zh"
        return primary

    def _create_omni_voice(self, request: dict[str, Any]) -> dict[str, Any]:
        root = self._omni_dir
        if self.engine != "omnivoice" or root is None:
            raise ValueError("Chọn OmniVoice trước khi thêm giọng.")
        label, language, text = self._omni_metadata(request)
        explicit_supported = self._omni_supported_languages(request)
        base_voice_id, emotion, effective_supported = self._omni_variant_metadata(
            request, language, explicit_supported
        )
        instruction, reference = request.get("instruct"), request.get("reference")
        if not isinstance(instruction, str) or not isinstance(reference, str) or bool(instruction.strip()) == bool(reference):
            raise ValueError("Nhập mô tả giọng hoặc chọn một tệp WAV mẫu.")
        if base_voice_id and not reference:
            raise ValueError("Giọng cảm xúc cần tệp WAV và bản chép lời chính xác, không dùng mô tả giọng.")
        root.mkdir(parents=True, exist_ok=True)
        voice_id = uuid4().hex
        with tempfile.TemporaryDirectory(prefix=".voice-", dir=root) as tmp:
            folder = Path(tmp) / voice_id
            folder.mkdir()
            wav = folder / "reference.wav"
            if reference:
                import soundfile as sf

                path = Path(reference)
                if path.suffix.lower() != ".wav" or not path.is_file():
                    raise ValueError("Chọn một tệp WAV có sẵn trên máy.")
                with sf.SoundFile(str(path)) as source:
                    rate = source.samplerate
                    if (source.format not in {"WAV", "WAVEX"} or not 1 <= len(source) / rate <= 20
                            or source.channels > 2 or rate > 96000):
                        raise ValueError("Chọn WAV dài 1–20 giây, mono hoặc stereo, tối đa 96 kHz. "
                                         "Nên dùng mẫu 5–10 giây.")
                    samples = source.read(dtype="float32", always_2d=True).mean(axis=1)
                _write_mono_wav(wav, samples, rate)
            else:
                audio, = self.model.generate(text=text, language=self._omni_language_id(language),
                                             instruct=instruction.strip(), postprocess_output=False, fade_duration=0)
                _write_mono_wav(wav, audio, self.sample_rate)
            prompt = self.model.create_voice_clone_prompt(ref_audio=str(wav), ref_text=text, preprocess_prompt=False)
            meta_payload: dict[str, Any] = {
                "label": label,
                "language": language,
                "text": text,
                "description": instruction.strip(),
                "base_voice_id": base_voice_id,
                "emotion": emotion,
            }
            if explicit_supported is not None:
                meta_payload["supported_languages"] = list(explicit_supported)
            (folder / "voice.json").write_text(json.dumps(meta_payload, ensure_ascii=False), encoding="utf-8")
            folder.rename(root / voice_id)
        wav = root / voice_id / "reference.wav"
        self._store_omni_prompt(voice_id, prompt, (str(wav), text.strip(), _omni_wav_fingerprint(wav)))
        if explicit_supported is not None:
            self._voice_explicit_langs.add(voice_id)
        voice = self._register_omni_voice(
            voice_id, label, language, wav, text, instruction, base_voice_id, emotion,
            supported_languages=effective_supported,
        )
        self._omni_root_sig = _omni_root_stat_sig(root)
        return {"voice": voice, "preview": str(wav)}

    def voices(self) -> list[dict[str, Any]]:
        if self.model is None:
            raise ValueError("No TTS model is loaded")
        if self.engine == "omnivoice" and self._omni_dir is not None:
            self._reload_omni_catalog()
        return list(self._voices)

    def _speech_request(self, request: dict[str, Any]) -> tuple[str, str, str, Path]:
        if self.model is None:
            raise ValueError("No TTS model is loaded")
        text = request.get("text")
        if not isinstance(text, str) or not text.strip():
            raise ValueError("text must be a non-empty string")
        voice_id = request.get("voice_id")
        if not isinstance(voice_id, str) or not voice_id.strip():
            raise ValueError("voice_id must be a non-empty string")
        voice_id = voice_id.strip()
        if self.engine == "omnivoice" and self._omni_dir is not None:
            reloaded = False
            if _omni_root_stat_sig(self._omni_dir) != self._omni_root_sig:
                self._reload_omni_catalog()
                reloaded = True
            if voice_id not in self._voice_langs and not reloaded:
                self._reload_omni_catalog()
                reloaded = True
            ref = self._omni_refs.get(voice_id)
            if ref is not None and not reloaded and _omni_meta_fingerprint(ref[2]) != ref[3]:
                self._reload_omni_catalog()
        if voice_id not in self._voice_langs:
            raise ValueError(f"Unknown voice_id {voice_id!r} for loaded {self.engine} catalog")
        language = request.get("language")
        if not isinstance(language, str) or not language.strip():
            raise ValueError("language must be a non-empty string")
        if not self._voice_supports_language(voice_id, language):
            expected_lang = self._voice_supported_langs.get(voice_id) or self._voice_langs[voice_id]
            raise ValueError(
                f"Voice {voice_id!r} requires language compatible with {expected_lang!r}, got {language!r}"
            )
        if self.engine == "omnivoice" and hasattr(self.model, "supported_language_ids"):
            if not _omni_model_supports(language, self.model.supported_language_ids()):
                raise ValueError(f"OmniVoice does not support requested language {language!r}")
        output_raw = request.get("output_path")
        if not isinstance(output_raw, str) or not output_raw.strip():
            raise ValueError("output_path must be a non-empty path")
        output = Path(output_raw).expanduser().resolve()
        if output.exists() and output.is_dir():
            raise ValueError(f"output_path must not be a directory: {output}")
        return text, voice_id, language, output

    def _omni_prompt(self, voice_id: str) -> Any:
        if self._omni_dir is None:
            prompt = self._omni_prompts.get(voice_id)
            if prompt is not None:
                return prompt
            raise ValueError(f"Không tìm thấy tệp WAV mẫu cho giọng '{voice_id}': {voice_id}")

        previous_ref = self._omni_refs.get(voice_id)
        reloaded = False

        # Cheap O(1) root stat check: catches top-level add/remove/rename/CRUD swaps without scanning presets.
        if _omni_root_stat_sig(self._omni_dir) != self._omni_root_sig:
            self._reload_omni_catalog()
            reloaded = True

        ref = self._omni_refs.get(voice_id)
        if ref is None and not reloaded:
            self._reload_omni_catalog()
            reloaded = True
            ref = self._omni_refs.get(voice_id)
        if ref is None:
            self._omni_prompts.pop(voice_id, None)
            self._omni_prompt_keys.pop(voice_id, None)
            missing_path = previous_ref[0] if previous_ref is not None else voice_id
            raise ValueError(f"Không tìm thấy tệp WAV mẫu cho giọng '{voice_id}': {missing_path}")

        wav, transcript, meta_path, expected_meta_fp = ref
        # Cheap O(1) per-preset metadata check: catches in-place voice.json edits or swaps
        # even when filesystem mtime granularity leaves root stat unchanged.
        if not reloaded and _omni_meta_fingerprint(meta_path) != expected_meta_fp:
            self._reload_omni_catalog()
            reloaded = True
            ref = self._omni_refs.get(voice_id)
            if ref is None:
                self._omni_prompts.pop(voice_id, None)
                self._omni_prompt_keys.pop(voice_id, None)
                raise ValueError(f"Không tìm thấy tệp WAV mẫu cho giọng '{voice_id}': {wav}")
            wav, transcript, meta_path, expected_meta_fp = ref

        wav_fp = ""
        if wav.is_file():
            try:
                wav_fp = _omni_wav_fingerprint(wav)
            except OSError:
                wav_fp = ""
        if not wav_fp and not reloaded:
            self._reload_omni_catalog()
            reloaded = True
            ref = self._omni_refs.get(voice_id)
            if ref is None:
                self._omni_prompts.pop(voice_id, None)
                self._omni_prompt_keys.pop(voice_id, None)
                raise ValueError(f"Không tìm thấy tệp WAV mẫu cho giọng '{voice_id}': {wav}")
            wav, transcript, _, _ = ref
            if wav.is_file():
                try:
                    wav_fp = _omni_wav_fingerprint(wav)
                except OSError:
                    wav_fp = ""
        if not wav_fp:
            self._omni_prompts.pop(voice_id, None)
            self._omni_prompt_keys.pop(voice_id, None)
            raise ValueError(f"Không tìm thấy tệp WAV mẫu cho giọng '{voice_id}': {wav}")

        ref_text = transcript.strip()
        cache_key = (str(wav), ref_text, wav_fp)
        prompt = self._omni_prompts.get(voice_id)
        if prompt is not None and self._omni_prompt_keys.get(voice_id) == cache_key:
            self._omni_prompts.pop(voice_id, None)
            self._omni_prompts[voice_id] = prompt
            return prompt

        # Pass explicit "" (never None) for audio-only samples so OmniVoice 0.2.1 encodes
        # genuine reference audio tokens without auto-loading/downloading Whisper ASR.
        prompt = self.model.create_voice_clone_prompt(
            ref_audio=str(wav),
            ref_text=ref_text,
            preprocess_prompt=False,
        )
        self._store_omni_prompt(voice_id, prompt, cache_key)
        return prompt

    def synthesize_batch(self, request: dict[str, Any]) -> dict[str, Any]:
        clips = request.get('clips')
        if (self.engine != 'omnivoice' or not _is_list(clips) or not 1 <= len(clips) <= 8
                or not all(_is_dict(item) for item in clips)):
            raise ValueError('OmniVoice batch must contain 1 to 8 clips')
        items = [self._speech_request(item) for item in clips]
        if len({item[3] for item in items}) != len(items):
            raise ValueError('Batch output paths must be distinct')
        batch_prompts: dict[str, Any] = {}
        prompts = [
            batch_prompts[voice]
            if voice in batch_prompts
            else batch_prompts.setdefault(voice, self._omni_prompt(voice))
            for _, voice, _, _ in items
        ]
        audios = self.model.generate(
            text=[text for text, _, _, _ in items],
            language=[self._omni_language_id(lang.strip().lower().replace('_', '-')) for _, _, lang, _ in items],
            voice_clone_prompt=prompts,
            denoise=False, guidance_scale=2.3,
            # Silence detection and fades can erase quiet terminal speech.
            postprocess_output=False, fade_duration=0,
        )
        if len(audios) != len(items):
            raise RuntimeError('OmniVoice returned an incorrect batch size')
        written: list[Path] = []
        try:
            for index, (audio, (text, _voice, lang, output)) in enumerate(zip(audios, items, strict=True)):
                candidate = audio
                attempts = 1
                while True:
                    try:
                        _write_mono_wav(output, candidate, self.sample_rate)
                        written.append(output)
                        break
                    except ValueError as exc:
                        if _is_silent_audio_error(exc) and attempts <= _OMNI_SILENT_MAX_RETRIES:
                            attempts += 1
                            lang_id = self._omni_language_id(lang.strip().lower().replace('_', '-'))
                            candidate, = self.model.generate(
                                text=text,
                                language=lang_id,
                                voice_clone_prompt=prompts[index],
                                denoise=False,
                                guidance_scale=2.3,
                                postprocess_output=False,
                                fade_duration=0,
                            )
                            continue
                        extra: dict[str, Any] = {'batch_index': index}
                        if _is_silent_audio_error(exc):
                            extra['attempts'] = attempts
                        setattr(exc, '_tts_diagnostics', {**getattr(exc, '_tts_diagnostics', {}), **extra})
                        raise
        except BaseException:
            for path in written:
                path.unlink(missing_ok=True)
            raise
        return {'outputs': [str(output) for _, _, _, output in items], 'sample_rate': self.sample_rate}

    def synthesize(self, request: dict[str, Any]) -> dict[str, Any]:
        text, voice_id, language, output = self._speech_request(request)
        audio: Any

        if self.engine == "vieneu":
            audio = self.model.infer(text, voice=voice_id)
            sr = self.sample_rate
        elif self.engine == "omnivoice":
            prompt = self._omni_prompt(voice_id)
            locale = language.strip().lower().replace("_", "-")
            lang_id = self._omni_language_id(locale)
            sr = self.sample_rate
            attempts = 0
            while True:
                attempts += 1
                audio, = self.model.generate(
                    text=text,
                    language=lang_id,
                    voice_clone_prompt=prompt,
                    denoise=False,
                    guidance_scale=2.3,
                    postprocess_output=False,
                    fade_duration=0,
                )
                try:
                    _write_mono_wav(output, audio, sr)
                    return {"output_path": str(output), "sample_rate": sr}
                except ValueError as exc:
                    if _is_silent_audio_error(exc) and attempts <= _OMNI_SILENT_MAX_RETRIES:
                        continue
                    if _is_silent_audio_error(exc):
                        setattr(exc, '_tts_diagnostics', {**getattr(exc, '_tts_diagnostics', {}), 'attempts': attempts})
                    raise
        elif self.engine == "espeak":
            espeak_voice = self._espeak_voice_specs[voice_id]
            if self._espeak_mode == "cli":
                assert self._espeak_cli is not None and self._espeak_data_parent is not None
                creationflags = int(getattr(subprocess, "CREATE_NO_WINDOW", 0)) if os.name == "nt" else 0
                stdin_text = text if text.endswith("\n") else f"{text}\n"
                try:
                    proc = subprocess.run(
                        [
                            str(self._espeak_cli),
                            "--path",
                            ".",
                            "-b",
                            "1",
                            "-v",
                            espeak_voice,
                            "--stdout",
                            "--stdin",
                        ],
                        cwd=str(self._espeak_data_parent),
                        input=stdin_text.encode("utf-8"),
                        capture_output=True,
                        shell=False,
                        timeout=_ESPEAK_CLI_TIMEOUT_SECONDS,
                        creationflags=creationflags,
                    )
                except (OSError, subprocess.TimeoutExpired) as exc:
                    raise RuntimeError(f"eSpeak NG synthesis subprocess failed: {exc}") from exc
                if proc.returncode != 0:
                    detail = proc.stderr.decode("utf-8", errors="replace").strip()[-400:]
                    raise RuntimeError(
                        f"eSpeak NG exited with code {proc.returncode}" + (f": {detail}" if detail else "")
                    )
                pcm_bytes, sr = _parse_espeak_wav_stdout(proc.stdout)
                _write_mono_pcm16_wav(output, pcm_bytes, sr)
                return {"output_path": str(output), "sample_rate": sr}
            if self._espeak_mode == "dll" and self._espeak_lib is not None:
                self._espeak_pcm_chunks.clear()
                if int(self._espeak_lib.espeak_SetVoiceByName(espeak_voice.encode("utf-8"))) != 0:
                    raise RuntimeError(f"eSpeak NG library rejected voice {espeak_voice!r}")
                encoded = text.encode("utf-8")
                rc = int(
                    self._espeak_lib.espeak_Synth(
                        encoded,
                        len(encoded) + 1,
                        0,
                        0,
                        0,
                        _ESPEAK_CHARS_UTF8,
                        None,
                        None,
                    )
                )
                if rc != 0:
                    raise RuntimeError(f"eSpeak NG library synthesis failed with code {rc}")
                pcm_bytes = b"".join(self._espeak_pcm_chunks)
                self._espeak_pcm_chunks.clear()
                _write_mono_pcm16_wav(output, pcm_bytes, self.sample_rate)
                return {"output_path": str(output), "sample_rate": self.sample_rate}
            raise RuntimeError("eSpeak NG worker state is uninitialized")
        elif self.engine == "supertonic":
            if self._supertonic_model_dir is None:
                raise RuntimeError("Supertonic 3 worker state is uninitialized")
            st_mod = _load_supertonic_helpers()
            if voice_id not in st_mod.SUPERTONIC_STOCK_BY_ID:
                raise ValueError(f"Unsupported or custom Supertonic voice_id {voice_id!r}")
            if not _language_matches("en", language):
                raise ValueError(
                    f"Supertonic 3 in this application is restricted to English ('en'), got {language!r}"
                )
            style = self._supertonic_styles.get(voice_id)
            if style is None:
                style_path = st_mod.resolve_supertonic_style_path(self._supertonic_model_dir, voice_id)
                style = self.model.get_voice_style_from_path(style_path)
                self._supertonic_styles[voice_id] = style
            text_processor = getattr(getattr(self.model, "model", None), "text_processor", None)
            clean_text = st_mod.sanitize_supertonic_english_text(text, text_processor)
            wav, _dur = self.model.synthesize(clean_text, voice_style=style, lang="en")
            audio = wav
            sr = self.sample_rate
        elif self._kokoro_mode == "sherpa":
            sid = self._kokoro_sids[voice_id]
            generated = self.model.generate(text, sid=sid, speed=1.0)
            audio = generated.samples
            sr = int(generated.sample_rate)
        elif self._kokoro_mode == "native":
            import numpy as np

            KPipeline = importlib.import_module('kokoro').KPipeline
            lang_code = voice_id[0].lower()
            pipeline = self._kokoro_pipelines.get(lang_code)
            if pipeline is None:
                pipeline = KPipeline(lang_code=lang_code, repo_id=self._kokoro_repo_id, model=self.model)
                self._kokoro_pipelines[lang_code] = pipeline
            pt_path = self._kokoro_pt_paths[voice_id]
            parts: list[np.ndarray[Any, np.dtype[Any]]] = []
            for result in pipeline(text, voice=str(pt_path)):
                if result.audio is not None:
                    chunk = result.audio.detach().cpu().numpy() if hasattr(result.audio, "detach") else np.asarray(result.audio)
                    if chunk.size:
                        parts.append(chunk)
            if not parts:
                raise RuntimeError(f"Kokoro returned no audio for voice {voice_id!r}")
            audio = np.concatenate(parts)
            sr = self.sample_rate
        else:
            raise RuntimeError("Worker model state is uninitialized")

        _write_mono_wav(output, audio, sr)
        return {"output_path": str(output), "sample_rate": sr}

    def dispatch(self, request: dict[str, Any]) -> Any:
        if not _is_dict(request) or not isinstance(request.get("command"), str):
            raise ValueError("Worker request must contain a string 'command'")
        cmd = request["command"]
        if cmd == "load":
            return self.load(request)
        if cmd == "voices":
            return self.voices()
        if cmd == "synthesize":
            return self.synthesize(request)
        if cmd == 'synthesize_batch':
            return self.synthesize_batch(request)
        if cmd == "create_voice":
            return self._create_omni_voice(request)
        if cmd == "close":
            if self._espeak_lib is not None:
                try:
                    self._espeak_lib.espeak_Terminate()
                except Exception:
                    pass
                self._espeak_lib = None
                self._espeak_cb_ref = None
            return None
        raise ValueError(f"Unknown worker command: {cmd!r}")


def main() -> None:
    # Keep native/SDK stdout writes away from the JSON-lines protocol fd.
    protocol = os.fdopen(os.dup(sys.stdout.fileno()), "w", encoding="utf-8", buffering=1)
    os.dup2(sys.stderr.fileno(), sys.stdout.fileno())
    worker = Worker()
    for line in sys.stdin:
        request: Any = None
        try:
            request = json.loads(line)
            with contextlib.redirect_stdout(sys.stderr):
                result = worker.dispatch(request)
            reply: dict[str, Any] = {"ok": True, "result": result}
        except ValueError as exc:
            reply = {"ok": False, "error_type": "ValueError", "error": str(exc)}
            if hasattr(exc, '_tts_diagnostics'):
                reply['audio_diagnostics'] = getattr(exc, '_tts_diagnostics')
        except Exception as exc:
            reply = {"ok": False, "error_type": type(exc).__name__, "error": str(exc)}
        protocol.write(json.dumps(reply, ensure_ascii=False) + "\n")
        protocol.flush()
        if _is_dict(request) and request.get("command") == "close":
            break
    protocol.close()


if __name__ == "__main__":
    main()
