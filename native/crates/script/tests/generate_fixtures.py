"""Generate the Rust compatibility fixtures from the live Python reference."""

import argparse
import hashlib
import json
import os
import re
import runpy
import sys
import tempfile
from pathlib import Path

from story_audiobook.chat.prompt_wire import compact_json, prepare_prompt
from story_audiobook.pipeline import script_pipeline as sp
from story_audiobook.pipeline import translation_batches as tb
from story_audiobook.projects.editions import _CANONICAL_LANG_ALIASES
from story_audiobook.pipeline.segment_boundaries import COVERAGE_INSTRUCTION
from story_audiobook.pipeline.sentences import dialogue_ranges, numbered_sentences
from story_audiobook.pipeline.script_wire import script_schema

CRATE = Path(__file__).resolve().parents[1]
ROOT = Path(os.environ.get('READER_REFERENCE_ROOT', CRATE.parents[2]))


def write_json(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


def generate_prompts(destination: Path):
    prompts = destination / 'src/prompts'
    instructions = {
        'script': sp._SCRIPT_INSTRUCTION,
        'combined': sp._SCRIPT_WIRE_INSTRUCTION,
        'analysis': sp._METADATA_INSTRUCTION,
        'clarifications': sp._POV_INSTRUCTION + sp._TEMP_INSTRUCTION + sp._DIALOGUE_SPEAKER_INSTRUCTION,
        'reconcile_semantic': sp._RECONCILE_INSTRUCTION,
        'reconcile': sp._RECONCILE_WIRE_INSTRUCTION + sp._RECONCILE_MERGE_INSTRUCTION,
        'translate_vi': sp._TRANSLATION_INSTRUCTION,
        'translate_other': sp._TRANSLATION_NON_VI_INSTRUCTION,
        'en': sp._EN_TRANSLATION_ADDENDUM,
        'zh': sp._ZH_TRANSLATION_ADDENDUM,
        'batch': tb.BATCH_INSTRUCTION,
        'coverage': COVERAGE_INSTRUCTION,
    }
    schemas = {
        'analysis': sp._METADATA_SCHEMA,
        'analysis_wire': script_schema(sp._METADATA_SCHEMA),
        'analysis_fixed': script_schema(sp._METADATA_SCHEMA, fixed_pov=True),
        'combined': sp._SCRIPT_SCHEMA,
        'combined_wire': script_schema(sp._SCRIPT_SCHEMA),
        'combined_fixed': script_schema(sp._SCRIPT_SCHEMA, fixed_pov=True),
        'reconcile': sp._RECONCILE_SCHEMA,
        'translation': sp._TRANSLATION_SCHEMA,
    }
    for name, value in instructions.items():
        (prompts / f'{name}.txt').write_bytes(value.encode())
    for name, value in schemas.items():
        write_json(prompts / f'{name}.json', value)
    write_json(prompts / 'language_profiles.json', sp._TARGET_LANGUAGE_PROFILES)
    write_json(prompts / 'language_aliases.json', _CANONICAL_LANG_ALIASES)


def generate_wire(destination: Path):
    reference = runpy.run_path(str(ROOT / 'tests/test_prompt_wire.py'))
    translation = reference['_translation']
    chapter = reference['_chapter']
    generic = {'segments': [], 'source_text': 'x', 'chapter': 'A', 'registry': [], 'system_roles': {}}
    cases = [
        ('script', 'Analyze.', {'chapter': 'I', 'sentences': [{'id': i, 'text': t} for i, t in enumerate(
            ['“A?”\n', ' B. ', '私の本。', 'Cây 🪻'], 1)], 'protected_boundaries': [2], 'system_roles': {'n': 'Narrator'}}),
        ('script', 'Analyze.', {'sentences': [{'id': 1, 'text': 'A'}], 'chapter': 'II'}),
        ('script_translation', 'Translate.', translation()),
        ('script_translation', 'Translate.', {**translation(), 'preceding_translations': ['Ừ.'] * 10,
                                             'following_context': ['Ai?'] * 10}),
        ('reconcile', 'Resolve.', chapter()),
        ('other', 'Read.', generic),
        ('script_translation', 'Translate.', {'sentences': [{'id': 1, 'text': ' A '}], 'segments': [
            {'id': 1, 'first': 1, 'last': 1, 'emotion': 'neutral'}], 'protected_boundaries': [1]}),
    ]
    invalid = translation()
    invalid['segments'][1]['first'] = 2
    cases.append(('script_translation', 'Translate.', invalid))
    folded = translation()
    folded['sentences'][0]['text'] = 'Straße Ꭰ İ 🪻'
    folded['registry'].extend([dict(id='c11', canonical_name='STRASSE', aliases=[], traits='', gender='unknown'),
                               dict(id='c12', canonical_name='ꭰ', aliases=[], traits='', gender='unknown'),
                               dict(id='c13', canonical_name='i̇', aliases=[], traits='', gender='unknown')])
    cases.append(('script_translation', 'Translate.', folded))
    for reason in ('dense', 'unknown', 'missing_quote', 'bad_range', 'unicode'):
        payload = chapter()
        if reason == 'dense':
            for row in payload['segments'][::3]:
                row['speaker_id'] = 'TEMP_red'
        elif reason == 'unknown':
            payload['temp_entities'][0]['temp_id'] = 'TEMP_unplaced'
        elif reason == 'missing_quote':
            payload['temp_entities'][0]['sample_context'] = 'Not verbatim'
        elif reason == 'bad_range':
            payload['segments'][0]['end'] -= 1
        else:
            payload['source_text'] = payload['source_text'].replace('It', '🪻t').replace('visitor', 'vısıtor', 1)
            payload['temp_entities'][0].update(description='The vısıtor', sample_context='The vısıtor in red left.')
        cases.append(('reconcile', 'Resolve.', payload))
    fixtures = []
    for kind, instruction, payload in cases:
        sent_instruction, sent_payload = prepare_prompt(kind, instruction, payload)
        fixtures.append(dict(kind=kind, instruction=instruction, payload=payload,
                             sent_instruction=sent_instruction, sent_json=compact_json(sent_payload),
                             digest=sp._digest(kind, instruction, payload)))
    write_json(destination / 'tests/fixtures/prompt_wire.json', fixtures)

    inputs = [
        [], [None, True, False, ['文 e\u0301🪻', '\x00\n\x1f\r\t\b\f\\"\u2028']],
        [{'𐀀': 'astral', '\ue000': 'BMP', 'é': 'é', 'a': {'z': 1, 'A': 2}}],
        [0, -0.0, 1.0, 1e-4, 1e-5, 1e15, 1e16, 1e20, 5e-324, 1.7976931348623157e308],
        [2**64, -(2**100), 1.2345678901234567, 1.0000000000000002, 1000000000000000.1],
        [1049466014315280.2, -214040569243940.62, 158155530822844.12, -0.0000125],
    ]
    digests = []
    for values in inputs:
        compact = compact_json(values)
        sorted_json = json.dumps(values, ensure_ascii=False, sort_keys=True, separators=(',', ':'))
        assert hashlib.sha256(sorted_json.encode()).hexdigest() == sp._digest(*values)
        digests.append(dict(values=values, compact=compact, sorted=sorted_json, digest=sp._digest(*values)))
    write_json(destination / 'tests/fixtures/digest.json', digests)

    variants = []
    for language in ['vi', 'en', 'en-GB', 'zh', 'zh-Hant', 'ja', 'ko', 'fr', 'de', 'es', 'it',
                     'pt', 'ru', 'hi', 'th', 'id', 'es-MX', 'unknown', 'eng', 'zho']:
        variants.append(dict(language=language, target_locale=sp._target_locale_for_prompt(language),
                             translation=sp._translation_instruction(language) + tb.BATCH_INSTRUCTION,
                             combined=sp._script_wire_instruction(language, source_language='ja') +
                             sp._POV_INSTRUCTION + sp._TEMP_INSTRUCTION + sp._DIALOGUE_SPEAKER_INSTRUCTION))
    write_json(destination / 'tests/fixtures/instructions.json', variants)


def generate_segmentation(destination: Path):
    texts = [
        '', ' \r\n\t ', '  A.  Đây là câu.  \n \t\n  Cây 🪻!  ',
        'Dr. Smith writes e.g. this. Mr. D. Jones listens.\n1. In 3.14 seconds.\n2. Exit.',
        '雨です。次です！「本当？」と言った。『はい。そうです』 それで？',
        'Then “Listen!”, she said, “Come here.” That was all.',
        '(Parenthetical. Still inside!) Then. “A whisper…” she murmured.',
        '„Wie geht es dir?“ « Bien ! » ‘What?’ It’s fine. “Nested «voice!» inside.”',
        'https://example.test/path?a=1&b=2. End! Next.\n\nไทย «คนไทย»',
        'یہ ٹھیک ہے؟ بالکل۔ यह ठीक है। हाँ! 汗…しかし。',
    ]
    fixtures = []
    for text in texts:
        sentences = numbered_sentences(text)
        protected = [(2, 3), (7, 9)] if len(text) > 10 else []
        fixtures.append(dict(text=text, sentences=sentences, dialogue=dialogue_ranges(text),
                             protected=protected, chunks=sp._plan(text, protected)))
    write_json(destination / 'tests/fixtures/segmentation.json', fixtures)


def generate_unicode_folds(destination: Path):
    # Python's regex IGNORECASE uses a simple lowercase mapping plus `_EXTRA_CASES`.
    import _sre
    from re._casefix import _EXTRA_CASES

    folds = []
    regex_folds = []
    for code in range(sys.maxunicode + 1):
        ch = chr(code)
        if ch.casefold() != ch:
            folds.append(f'{ch}\t{ch.casefold()}\n')
        lower = _sre.unicode_tolower(code)
        mapped = min(lower, *_EXTRA_CASES.get(lower, (lower,)))
        if mapped != code:
            regex_folds.append(f'{ch}\t{chr(mapped)}\n')
    (destination / 'src/casefold.tsv').write_text(''.join(folds), encoding='utf-8', newline='\n')
    (destination / 'src/regex_fold.tsv').write_text(''.join(regex_folds), encoding='utf-8', newline='\n')
    # Rust's Alphabetic includes marks excluded by Python's str.isalpha.
    for name, check in [('alpha', str.isalpha), ('digit', str.isdigit)]:
        points = [n for n in range(sys.maxunicode + 1) if check(chr(n))]
        ranges = [(p, p) for p in points[:1]]
        for point in points[1:]:
            start, end = ranges[-1]
            if point == end + 1:
                ranges[-1] = (start, point)
            else:
                ranges.append((point, point))
        (destination / f'src/{name}.tsv').write_text(''.join(f'{a:X}\t{b:X}\n' for a, b in ranges), encoding='utf-8', newline='\n')
    assert re.search('visitor', 'vısıtor', re.IGNORECASE)


def generate(destination: Path) -> None:
    (destination / 'tests/fixtures').mkdir(parents=True, exist_ok=True)
    (destination / 'src/prompts').mkdir(parents=True, exist_ok=True)
    generate_prompts(destination)
    generate_wire(destination)
    generate_segmentation(destination)
    generate_unicode_folds(destination)


def generated_files(root: Path) -> dict[Path, bytes]:
    files = {}
    for pattern in ('src/prompts/*.txt', 'src/prompts/*.json', 'src/*.tsv', 'tests/fixtures/*.json'):
        for path in root.glob(pattern):
            data = path.read_bytes()
            # Instructions are hashed verbatim. JSON and TSV use parsed values.
            files[path.relative_to(root)] = data if path.suffix == '.txt' else data.replace(b'\r\n', b'\n')
    return files


def check(reference: Path = CRATE) -> None:
    with tempfile.TemporaryDirectory(prefix='reader-script-') as tmp:
        generate(Path(tmp))
        expected = generated_files(Path(tmp))
    actual = generated_files(reference)
    changed = sorted(path for path in actual.keys() | expected.keys() if actual.get(path) != expected.get(path))
    if changed:
        raise SystemExit('Python reference mismatch in ' + ', '.join(path.as_posix() for path in changed))
    print(f'{len(expected)} script assets match Python {sys.version.split()[0]}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true', help='Compare without changing the stored fixtures')
    if parser.parse_args().check:
        check()
    else:
        generate(CRATE)
