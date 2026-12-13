"""Compact the outbound prompt only. Receipts, repair paths and validators use the full data."""
from __future__ import annotations

from bisect import bisect_right
import json
import re
from typing import Any


Payload = dict[str, Any]


def compact_json(value: object) -> str:
    return json.dumps(value, ensure_ascii=False, allow_nan=False, separators=(',', ':'))


def _segment(row: Payload, chapter: Payload) -> Payload:
    item = row.copy()
    if item.get('emotion') == 'neutral':
        del item['emotion']
    if item.get('addressee_kind') == 'unknown' and item.get('addressee_id') is None:
        item.pop('addressee_kind')
        item.pop('addressee_id', None)
    if ('pov_type' in chapter and 'pov_character_id' in chapter
            and row.get('pov_type') == chapter['pov_type']
            and row.get('pov_character_id') == chapter['pov_character_id']):
        item.pop('pov_type', None)
        item.pop('pov_character_id', None)
    return item


def _translation(payload: Payload) -> Payload:
    # Short chapters can still have many numbered sentences per segment. Only collapse
    # ranges when every sentence is covered exactly once, preserving the source verbatim.
    sentences = payload['sentences']
    cursor = 0
    passages: list[Payload] = []
    for row in payload['segments']:
        end = row['last']
        if row['first'] != cursor + 1 or not cursor < end <= len(sentences):
            return payload
        item = _segment(row, payload)
        del item['first'], item['last']
        item['text'] = ''.join(s['text'] for s in sentences[cursor:end])
        passages.append(item)
        cursor = end
    if cursor != len(sentences) or any(s['id'] != i for i, s in enumerate(sentences, 1)):
        return payload
    result = dict(payload, segments=passages)
    del result['sentences']
    # Protected sentence boundaries already determined these immutable passages.
    result.pop('protected_boundaries', None)
    if 'preceding_translations' not in payload:
        return result

    previous = payload['preceding_translations']
    if previous:
        # Short dialogue turns may need all ten neighbors to anchor pronouns and register.
        if sum(map(len, previous[-5:])) >= 400:
            result.pop('previous_translation_sample', None)
            result['preceding_translations'] = previous[-5:]
        result['previous_context'] = payload['previous_context'][-480:]
    following = payload['following_context'][:5]
    if sum(map(len, following)) >= 400:
        result['following_context'] = following
    context = payload['chapter_context']
    source = ''.join(row['text'] for row in passages)
    result['chapter_context'] = dict(context, source_excerpts=[
        text for text in context['source_excerpts'] if text not in source
    ])
    # Match against the original, wider context, not just the shortened neighbors.
    # Keep all occurrences of ambiguous aliases and all referenced local codes.
    evidence = compact_json({k: v for k, v in payload.items() if k != 'registry'}).casefold()
    referenced = set(re.findall(r'"(c[0-9]+)"', evidence))
    result['registry'] = [row for row in payload['registry'] if row['id'] in referenced or any(
        name and compact_json(name)[1:-1].casefold() in evidence
        for name in [row['canonical_name'], *row['aliases']]
    )]
    return result


def _reconcile(payload: Payload) -> Payload:
    """Keep every TEMP occurrence, its verbatim evidence and two neighbors on each side."""
    rows = payload['segments']
    source: str = payload['source_text']
    entities = payload['temp_entities']
    if len(rows) < 12 or not entities or len(source) < 2000:
        return payload
    starts = [row['start'] for row in rows]
    if starts[0] != 0 or any(row['end'] != end or row['start'] >= end
                              for row, end in zip(rows, [*starts[1:], len(source)], strict=True)):
        return payload
    hits: set[int] = set()
    for entity in entities:
        temp = entity['temp_id']
        tagged = {i for i, row in enumerate(rows) if temp in (
            row.get('speaker_id'), row.get('addressee_id'), row.get('pov_character_id'))}
        if not tagged or not entity.get('description') or not entity.get('sample_context'):
            return payload
        hits.update(tagged)
        for field in ('description', 'sample_context', 'canonical_name'):
            quote = entity.get(field)
            if not quote:
                continue
            if not isinstance(quote, str) or quote not in source:
                return payload
            for match in re.finditer(re.escape(quote), source, re.IGNORECASE):
                hits.update(range(bisect_right(starts, match.start()) - 1, bisect_right(starts, match.end() - 1)))
                if len(hits) * 2 >= len(rows):
                    return payload
    selected = sorted({j for i in hits for j in range(max(0, i - 2), min(len(rows), i + 3))})
    # Dense references need the whole scene. Continuous excerpts allow exact quotes
    # even across segment boundaries; never concatenate unrelated pieces of evidence.
    windows: list[tuple[int, int]] = []
    for i in selected:
        start, end = starts[i], rows[i]['end']
        if windows and windows[-1][1] == start:
            start = windows.pop()[0]
        windows.append((start, end))
    if sum(end - start for start, end in windows) * 2 >= len(source):
        return payload
    result = payload.copy()
    del result['source_text']
    result['source_excerpts'] = [{'start': start, 'text': source[start:end]} for start, end in windows]
    result['segments'] = [{k: v for k, v in _segment(rows[i], payload).items()
                           if k not in ('first', 'last', 'text_vi')} for i in selected]
    return result


def prepare_prompt(kind: str, instruction: str, payload: Payload) -> tuple[str, Payload]:
    """Encode initial generation requests without changing any response schema."""
    if kind == 'script' and 'sentences' in payload and 'system_roles' in payload:
        instruction += '\nInput sentences are [id,text] pairs. Return segment objects as specified.'
        payload = dict(payload, sentences=[[s['id'], s['text']] for s in payload['sentences']])
    elif kind == 'script_translation' and 'segments' in payload and 'sentences' in payload:
        packed = _translation(payload)
        if packed is not payload:
            instruction += ('\nTranslate only segments[].text, one complete passage per id. Missing emotion means neutral,'
                            ' omitted listener means unknown, omitted POV inherits chapter POV.')
            payload = packed
    elif kind == 'reconcile' and 'source_text' in payload and 'segments' in payload:
        packed = _reconcile(payload)
        if packed is not payload:
            instruction += ('\nsource_excerpts are separate verbatim windows at chapter offsets. Quote within a single'
                            ' window. Gaps imply no continuity. Never infer identity across gaps without explicit proof.'
                            ' Missing emotion is neutral and an omitted listener is unknown.')
            payload = packed
    return instruction, payload
