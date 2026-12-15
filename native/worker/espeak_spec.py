"""Shared offline eSpeak NG 1.52.0 language, locale-file, and formant variant declarations.

Stdlib-only module with zero third-party or package-sibling dependencies so both
``story_audiobook.speech`` (manifests, installer, local discovery) and a standalone
``python -u .../tts_worker.py`` subprocess without an installed ``story_audiobook``
package share one authoritative specification without divergence.
"""

from __future__ import annotations

from dataclasses import dataclass

__all__ = [
    "ESPEAK_LANGUAGE_SPECS",
    "ESPEAK_REQUIRED_DATA_FILES",
    "ESPEAK_SUPPORTED_LANGUAGES",
    "ESPEAK_VARIANTS",
    "EspeakLanguageSpec",
]

ESPEAK_REQUIRED_DATA_FILES: tuple[str, ...] = (
    "phondata",
    "phontab",
    "phonindex",
    "intonations",
)

# Strictly built-in deterministic formant variants in espeak-ng-data/voices/!v/
# (excludes MBROLA mb/* and any third-party/actor voices).
ESPEAK_VARIANTS: tuple[tuple[str, str], ...] = (
    ("m1", "Male 1"),
    ("m2", "Male 2"),
    ("m3", "Male 3"),
    ("f1", "Female 1"),
    ("f2", "Female 2"),
    ("f3", "Female 3"),
    ("klatt", "Klatt 1"),
    ("klatt2", "Klatt 2"),
)


@dataclass(frozen=True)
class EspeakLanguageSpec:
    """One supported eSpeak NG 1.52.0 locale backed by shipped dictionary and lang files."""

    dict_name: str
    lang_rel: tuple[str, ...]
    espeak_lang: str
    id_prefix: str
    label_prefix: str
    language: str
    description: str


def _formant_description(language_name: str, code: str) -> str:
    return (
        f"Deterministic eSpeak NG {language_name} ({code}) formant voice "
        "(robotic/synthetic sound; GPL-3.0-or-later, no voice actor)."
    )


# Ordered canonical languages backed by verified eSpeak NG 1.52.0 espeak-ng-data files.
# Preserves exact original en-US (espeak_en_us) and Mandarin cmn/zh (espeak_cmn) identifiers.
ESPEAK_LANGUAGE_SPECS: tuple[EspeakLanguageSpec, ...] = (
    EspeakLanguageSpec(
        dict_name="en_dict",
        lang_rel=("lang", "gmw", "en-US"),
        espeak_lang="en-us",
        id_prefix="espeak_en_us",
        label_prefix="eSpeak US",
        language="en-US",
        description=(
            "Deterministic eSpeak NG formant voice "
            "(robotic/synthetic sound; GPL-3.0-or-later, no voice actor)."
        ),
    ),
    EspeakLanguageSpec(
        dict_name="cmn_dict",
        lang_rel=("lang", "sit", "cmn"),
        espeak_lang="cmn",
        id_prefix="espeak_cmn",
        label_prefix="eSpeak Mandarin",
        language="zh",
        description=(
            "Deterministic eSpeak NG Mandarin (cmn) formant voice "
            "(robotic/synthetic sound; GPL-3.0-or-later, Unihan/CC-CEDICT dict provenance, no voice actor)."
        ),
    ),
    EspeakLanguageSpec(
        dict_name="ja_dict",
        lang_rel=("lang", "jpx", "ja"),
        espeak_lang="ja",
        id_prefix="espeak_ja",
        label_prefix="eSpeak Japanese",
        language="ja",
        description=_formant_description("Japanese", "ja"),
    ),
    EspeakLanguageSpec(
        dict_name="ko_dict",
        lang_rel=("lang", "ko"),
        espeak_lang="ko",
        id_prefix="espeak_ko",
        label_prefix="eSpeak Korean",
        language="ko",
        description=_formant_description("Korean", "ko"),
    ),
    EspeakLanguageSpec(
        dict_name="fr_dict",
        lang_rel=("lang", "roa", "fr"),
        espeak_lang="fr",
        id_prefix="espeak_fr",
        label_prefix="eSpeak French",
        language="fr",
        description=_formant_description("French", "fr"),
    ),
    EspeakLanguageSpec(
        dict_name="de_dict",
        lang_rel=("lang", "gmw", "de"),
        espeak_lang="de",
        id_prefix="espeak_de",
        label_prefix="eSpeak German",
        language="de",
        description=_formant_description("German", "de"),
    ),
    EspeakLanguageSpec(
        dict_name="es_dict",
        lang_rel=("lang", "roa", "es"),
        espeak_lang="es",
        id_prefix="espeak_es",
        label_prefix="eSpeak Spanish",
        language="es",
        description=_formant_description("Spanish", "es"),
    ),
    EspeakLanguageSpec(
        dict_name="it_dict",
        lang_rel=("lang", "roa", "it"),
        espeak_lang="it",
        id_prefix="espeak_it",
        label_prefix="eSpeak Italian",
        language="it",
        description=_formant_description("Italian", "it"),
    ),
    EspeakLanguageSpec(
        dict_name="pt_dict",
        lang_rel=("lang", "roa", "pt"),
        espeak_lang="pt",
        id_prefix="espeak_pt",
        label_prefix="eSpeak Portuguese",
        language="pt",
        description=_formant_description("Portuguese", "pt"),
    ),
    EspeakLanguageSpec(
        dict_name="ru_dict",
        lang_rel=("lang", "zle", "ru"),
        espeak_lang="ru",
        id_prefix="espeak_ru",
        label_prefix="eSpeak Russian",
        language="ru",
        description=_formant_description("Russian", "ru"),
    ),
    EspeakLanguageSpec(
        dict_name="hi_dict",
        lang_rel=("lang", "inc", "hi"),
        espeak_lang="hi",
        id_prefix="espeak_hi",
        label_prefix="eSpeak Hindi",
        language="hi",
        description=_formant_description("Hindi", "hi"),
    ),
    EspeakLanguageSpec(
        dict_name="th_dict",
        lang_rel=("lang", "tai", "th"),
        espeak_lang="th",
        id_prefix="espeak_th",
        label_prefix="eSpeak Thai",
        language="th",
        description=_formant_description("Thai", "th"),
    ),
    EspeakLanguageSpec(
        dict_name="id_dict",
        lang_rel=("lang", "poz", "id"),
        espeak_lang="id",
        id_prefix="espeak_id",
        label_prefix="eSpeak Indonesian",
        language="id",
        description=_formant_description("Indonesian", "id"),
    ),
)

ESPEAK_SUPPORTED_LANGUAGES: tuple[str, ...] = tuple(spec.language for spec in ESPEAK_LANGUAGE_SPECS)
