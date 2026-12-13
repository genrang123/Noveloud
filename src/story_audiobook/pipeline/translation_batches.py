"""Plan translation work on immutable speaker spans, independently of chapter analysis."""
from __future__ import annotations

from collections.abc import Sequence
import math
import re
from statistics import median
from typing import Any

from ..projects.store import Chapter, Project, Span
from .script_wire import ScriptValidationError


BATCH_INSTRUCTION = '''
Translate only sentences in the current batch. Each numbered item contains ONE complete pre-segmented passage, possibly several sentences. Its ID is also its segment ID. Never split, merge, shift, or continue a passage under another ID.
volume_context, chapter_context, preceding_translations and following_context are read-only references. Use them for continuity, pronouns and register. Do not include their text in the output. Check every ID against its own source before returning translations.'''

# Approximate source tokens. The registry and reference material are separate from this budget.
_SOURCE_BUDGET = 2400
_MAX_SPANS = 50
_SCENE_BREAK = re.compile(r'\n\s*\n|(?:^|\n)\s*(?:[*#◆◇※—-]\s*){3,}$')


def plan_batches(spans: Sequence[Span]) -> list[tuple[int, int]]:
    """Half-open span indices. Never split a single long passage or its speaker metadata."""
    costs = [max(1, (len(s.text.encode('utf-8')) + 2) // 3) for s in spans]
    batches: list[tuple[int, int]] = []
    start = 0
    while start < len(spans):
        end = start
        cost = 0
        while end < min(start + _MAX_SPANS, len(spans)):
            if end > start and cost + costs[end] > _SOURCE_BUDGET:
                break
            cost += costs[end]
            end += 1
        if end < len(spans) and end - start >= 30:
            remaining = len(spans) - start
            target = min(40, end - start, remaining // 2) if remaining < 70 else min(40, end - start)

            def cut_score(i: int) -> int:
                left, right = spans[i - 1], spans[i]
                scene = bool(_SCENE_BREAK.search(left.text[-32:] + right.text[:4]))
                dialogue = left.segment_type == right.segment_type == 'dialogue'
                return abs(i - start - target) + 8 * dialogue - 12 * scene + 12 * (len(spans) - i < 20)

            end = min(range(start + min(30, target), end + 1), key=cut_score)
        batches.append((start, end))
        start = end
    return batches


def reference_context(project: Project, chapter: Chapter, spans: Sequence[Span]) -> dict[str, Any]:
    """Bounded, deterministic overview from the active volume. No extra AI call."""
    titles = [title for title, in project.db.execute(
        'SELECT substr(title,1,96) FROM active_chapters WHERE included AND volume_id=? ORDER BY id',
        (chapter.volume_id,),
    )]
    volume_facts: list[dict[str, str]] = []
    chapter_facts: list[dict[str, str]] = []
    for cid, title, kind, claim, provenance in project.db.execute(
        '''SELECT c.id,substr(c.title,1,80),f.kind,substr(f.claim,1,180),f.provenance
           FROM active_chapters c JOIN facts f ON c.id=f.chapter
           WHERE c.included AND c.volume_id=? ORDER BY c.id,f.start,f.rowid''', (chapter.volume_id,),
    ):
        fact = dict(chapter=title, kind=kind, claim=claim, provenance=provenance)
        (chapter_facts if cid == chapter.id else volume_facts).append(fact)

    def sample(items: list[Any], limit: int) -> list[Any]:
        if len(items) <= limit:
            return items
        return [items[i * (len(items) - 1) // (limit - 1)] for i in range(limit)]

    return {
        'volume_context': {'chapters': sample(titles, 24), 'facts': sample(volume_facts, 10)},
        'chapter_context': {'facts': sample(chapter_facts, 10),
                            'source_excerpts': [s.text[:220] for s in sample(list(spans), 5)]},
    }


def _nearby(texts: Sequence[str], *, preceding: bool) -> list[str]:
    # Keep whole neighbors where possible, and the nearest end of an oversized neighbor.
    remaining = 2400
    result: list[str] = []
    for value in reversed(texts) if preceding else texts:
        if not remaining:
            break
        text = value[-remaining:] if preceding else value[:remaining]
        result.append(text)
        remaining -= len(text)
    return list(reversed(result)) if preceding else result


def batch_payload(base: dict[str, Any], spans: Sequence[Span], start: int, end: int,
                  previous: list[str]) -> dict[str, Any]:
    # Collapse each fixed source range into one wire item to eliminate two competing ID spaces.
    rows = base['segments'][start:end]
    boundaries = set(base['protected_boundaries'])
    return {
        **base,
        'sentences': [{'id': i, 'text': span.text} for i, span in enumerate(spans[start:end], 1)],
        'segments': [dict(row, id=i, first=i, last=i) for i, row in enumerate(rows, 1)],
        'protected_boundaries': [i for i, row in enumerate(rows, 1) if row['first'] in boundaries],
        'previous_context': ''.join(_nearby([s.text for s in spans[max(0, start - 10):start]], preceding=True)),
        'preceding_translations': _nearby(previous[-10:], preceding=True),
        'following_context': _nearby([s.text for s in spans[end:end + 10]], preceding=False),
    }


def check_alignment(spans: Sequence[Span], texts: Sequence[str]) -> None:
    """Reject sustained, strong evidence of an offset. Never guess or move translated text."""
    if len(texts) != len(spans):
        raise ScriptValidationError('Số đoạn dịch không khớp nguyên tác.', 'translation')
    # A global length ratio tolerates language expansion. Require a whole run of matches
    # under an alternative offset, not an isolated short answer or a long paraphrase.
    source = [math.log(len(s.text.strip()) + 2) for s in spans]
    target = [math.log(len(t.strip()) + 2) for t in texts]
    width = 10
    for shift in (-2, -1, 1, 2):
        for start in range(max(0, -shift), len(texts) - width + 1 - max(0, shift)):
            window = range(start, start + width)
            scale = median(target[i] - source[i + shift] for i in window)
            shifted = [abs(target[i] - source[i + shift] - scale) for i in window]
            direct = [abs(target[i] - source[i] - scale) for i in window]
            if (median(shifted) < 0.20 and median(direct) > 0.68
                    and sum(a + 0.24 < b for a, b in zip(shifted, direct)) >= 8):
                raise ScriptValidationError(
                    f'Có dấu hiệu lệch lời giữa các đoạn {start + 1}–{start + width} trong nhóm.', 'translation')
