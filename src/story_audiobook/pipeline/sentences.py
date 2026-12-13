from __future__ import annotations

from typing import Any, TypedDict

__all__ = ['SourceSentence', 'dialogue_ranges', 'numbered_sentences']


class SourceSentence(TypedDict):
    id: int
    text: str
    start: int
    end: int


_OPEN_TO_CLOSE = {'“': '”', '„': '“', '«': '»', '「': '」', '『': '』', '‘': '’'}
_CLOSERS = frozenset(_OPEN_TO_CLOSE.values())
_PAREN_OPEN_TO_CLOSE = {'(': ')', '（': '）', '[': ']', '【': '】'}
_PAREN_CLOSERS = frozenset(_PAREN_OPEN_TO_CLOSE.values())
_DIALOGUE_INNER_PUNCT = frozenset('.!?,;:…‥—–。！？，；：．｡،؛؟।॥')
_TERMINAL_PUNCT = frozenset('.!?…。！？．｡‥؟۔।॥')
_CLOSE_ATTACH = frozenset(')]}）］｝】〉》’\'"”»」』')
_QUOTE_CLOSERS_FOR_LOWER_GUARD = frozenset('’\'"”»」』')
_QUOTE_TRAIL_PUNCT = frozenset('.,!?;:。，！？；：…‥،؛؟।॥')
_QUOTE_BRIDGE_ONLY = frozenset('—–-([（【')
_ALWAYS_PRE_ABBREVS = frozenset({
    'mr', 'mrs', 'ms', 'mx', 'dr', 'prof', 'rev', 'fr', 'sgt', 'capt', 'lt',
    'col', 'gen', 'maj', 'cpl', 'pvt', 'hon', 'pres', 'gov', 'sen', 'rep',
    'messrs', 'mmes', 'st',
    'tp', 'pgs', 'ts', 'gs', 'bs', 'ths', 'ks', 'cn', 'nxb',
})
_LOWER_FOLLOW_ABBREVS = frozenset({
    'jr', 'sr', 'etc', 'vs', 'cf', 'al', 'approx', 'ca', 'viz', 'fig',
    'no', 'nos', 'vol', 'vols', 'ch', 'chap', 'p', 'pp', 'ed', 'eds',
    'trans', 'inc', 'ltd', 'co', 'corp', 'dept', 'est',
})
_NO_SPLIT_ABBREVS = frozenset({'vs', 'cf', 'al', 'ca', 'approx'})


def _paragraph_spans(text: str) -> list[tuple[int, int, int]]:
    n = len(text)
    pos = 0
    while pos < n and text[pos].isspace():
        pos += 1
    if pos == n:
        return []

    spans: list[tuple[int, int, int]] = []
    while pos < n:
        j = pos
        last_non_ws = pos
        next_pos = n
        while j < n:
            ch = text[j]
            if ch == '\n':
                k = j + 1
                while k < n and text[k] in ' \t\r':
                    k += 1
                if k < n and text[k] == '\n':
                    next_pos = k + 1
                    while next_pos < n and text[next_pos].isspace():
                        next_pos += 1
                    break
            elif not ch.isspace():
                last_non_ws = j
            j += 1
        spans.append((pos, last_non_ws + 1, next_pos))
        pos = next_pos
    return spans


def _is_dialogue_quote(text: str, p_start: int, p_end: int, open_idx: int, close_idx: int) -> bool:
    inner = text[open_idx + 1 : close_idx]
    if not inner or inner.isspace():
        return False
    if text[open_idx] in ('「', '『'):
        return True
    if any(ch in _DIALOGUE_INNER_PUNCT for ch in inner) or '--' in inner:
        return True

    k = open_idx - 1
    while k >= p_start and text[k].isspace():
        k -= 1
    if k >= p_start and text[k] in ',:;—–，：；':
        return True
    if k < p_start and any('\u0e00' <= ch <= '\u0e7f' for ch in inner):
        return True

    q_hi = close_idx + 1
    if q_hi < p_end and text[q_hi] in ',!?;，；！？':
        if k < p_start or text[k] in _TERMINAL_PUNCT or text[k] in '”»」』"':
            return True
    return False


def _dialogue_spans(text: str, p_start: int, p_end: int) -> list[tuple[int, int, int, int]]:
    stack: list[tuple[int, str]] = []
    counts: dict[str, int] = {}
    candidates: list[tuple[int, int]] = []

    def push(idx: int, close_ch: str) -> None:
        stack.append((idx, close_ch))
        counts[close_ch] = counts.get(close_ch, 0) + 1

    def pop_to(close_ch: str) -> int | None:
        if counts.get(close_ch, 0) <= 0:
            return None
        while stack:
            idx, expected = stack.pop()
            counts[expected] -= 1
            if expected == close_ch:
                return idx
        return None

    for i in range(p_start, p_end):
        ch = text[i]
        if ch == '"':
            if counts.get('"', 0) > 0:
                open_idx = pop_to('"')
                if open_idx is not None and not stack:
                    candidates.append((open_idx, i))
            elif (
                i + 1 < p_end
                and not text[i + 1].isspace()
                and not (i > p_start and text[i - 1].isdigit())
            ):
                push(i, '"')
        elif ch == '“' and counts.get('“', 0) > 0:
            open_idx = pop_to('“')
            if open_idx is not None and not stack:
                candidates.append((open_idx, i))
        elif ch in _OPEN_TO_CLOSE:
            if ch == '‘' and i > p_start and text[i - 1].isalnum():
                continue
            push(i, _OPEN_TO_CLOSE[ch])
        elif ch in _CLOSERS:
            if ch == '’' and i + 1 < p_end and text[i + 1].isalnum():
                continue
            open_idx = pop_to(ch)
            if open_idx is not None and not stack:
                candidates.append((open_idx, i))

    result: list[tuple[int, int, int, int]] = []
    min_lo = p_start
    for open_idx, close_idx in candidates:
        if close_idx <= open_idx + 1:
            continue
        if not _is_dialogue_quote(text, p_start, p_end, open_idx, close_idx):
            continue
        q_lo = open_idx
        while q_lo > min_lo and text[q_lo - 1] in '([（【':
            q_lo -= 1
        q_hi = close_idx + 1
        while q_hi < p_end and text[q_hi] in ')]）】〉》':
            q_hi += 1
        if q_hi < p_end and text[q_hi] in _QUOTE_TRAIL_PUNCT:
            while q_hi < p_end and text[q_hi] in _QUOTE_TRAIL_PUNCT:
                q_hi += 1
            while q_hi < p_end and text[q_hi] in ')]）】〉》':
                q_hi += 1
        result.append((q_lo, open_idx, close_idx, q_hi))
        min_lo = q_hi
    return result


def _matched_parens(text: str, lo: int, hi: int) -> list[tuple[int, int]]:
    stack: list[tuple[int, str]] = []
    counts: dict[str, int] = {}
    raw: list[tuple[int, int]] = []
    for i in range(lo, hi):
        ch = text[i]
        if ch in _PAREN_OPEN_TO_CLOSE:
            close_ch = _PAREN_OPEN_TO_CLOSE[ch]
            stack.append((i, close_ch))
            counts[close_ch] = counts.get(close_ch, 0) + 1
        elif ch in _PAREN_CLOSERS and counts.get(ch, 0) > 0:
            while stack:
                open_i, expected = stack.pop()
                counts[expected] -= 1
                if expected == ch:
                    if i - open_i <= 120:
                        raw.append((open_i, i))
                    break
    if not raw:
        return []
    raw.sort()
    merged: list[tuple[int, int]] = [raw[0]]
    for open_i, close_i in raw[1:]:
        if open_i <= merged[-1][1]:
            if close_i > merged[-1][1]:
                merged[-1] = (merged[-1][0], close_i)
        else:
            merged.append((open_i, close_i))
    return merged


def _consume_closers(text: str, end: int, hi: int) -> tuple[int, bool]:
    saw_quote = False
    while end < hi:
        while end < hi and text[end] in _CLOSE_ATTACH:
            if text[end] in _QUOTE_CLOSERS_FOR_LOWER_GUARD:
                saw_quote = True
            end += 1
        if end < hi and text[end] in _TERMINAL_PUNCT:
            while end < hi and text[end] in _TERMINAL_PUNCT:
                end += 1
            continue
        break
    return end, saw_quote


def _is_list_number(text: str, lo: int, dot_idx: int) -> bool:
    k = dot_idx - 1
    digits = 0
    while k >= lo and text[k].isdigit():
        digits += 1
        if digits > 3:
            return False
        k -= 1
    if digits == 0:
        return False
    while k >= lo and text[k] in ' \t':
        k -= 1
    return k < lo or text[k] == '\n'


def _has_preceding_cap_or_initial(text: str, lo: int, word_start: int) -> bool:
    k = word_start - 1
    if k < lo or text[k] not in ' \t':
        return False
    while k >= lo and text[k] in ' \t':
        k -= 1
    if k < lo:
        return False
    if text[k] == '.':
        return k - 1 >= lo and text[k - 1].isupper() and (k - 2 < lo or not text[k - 2].isalpha())
    end_prev = k + 1
    while k >= lo and text[k].isalpha():
        k -= 1
    prev_word = text[k + 1 : end_prev]
    return len(prev_word) >= 2 and prev_word[0].isupper() and prev_word[1:].islower()


def _should_skip_period(
    text: str, lo: int, hi: int, dot_idx: int, end: int, nxt: int, saw_quote: bool,
) -> bool:
    if nxt == end or nxt >= hi:
        return True
    next_ch = text[nxt]
    if saw_quote and next_ch.islower():
        return True
    has_newline = '\n' in text[end:nxt]

    j = dot_idx - 1
    while j >= lo and text[j].isalpha():
        j -= 1
    word_start = j + 1
    word = text[word_start:dot_idx]
    is_dotted = j >= lo and text[j] == '.'

    if is_dotted and not has_newline:
        if next_ch.islower() or next_ch.isdigit() or next_ch in ',;:':
            return True
    if has_newline or saw_quote:
        return False

    if _is_list_number(text, lo, dot_idx):
        return True

    word_lower = word.lower()
    if word_lower in _ALWAYS_PRE_ABBREVS:
        return True
    if word_lower in _LOWER_FOLLOW_ABBREVS:
        if word_lower in _NO_SPLIT_ABBREVS or next_ch.islower() or next_ch.isdigit() or next_ch in ',;:':
            return True

    if len(word) == 1 and word.isupper():
        if nxt + 1 < hi and text[nxt].isupper() and text[nxt + 1] == '.':
            return True
        if next_ch.isupper() and _has_preceding_cap_or_initial(text, lo, word_start):
            return True
    return False


def _split_sentence_cuts(text: str, lo: int, hi: int) -> list[int]:
    if hi - lo <= 1:
        return []
    parens = _matched_parens(text, lo, hi)
    p_idx = 0
    cuts: list[int] = []
    i = lo

    while i < hi:
        ch = text[i]
        if ch not in _TERMINAL_PUNCT:
            i += 1
            continue

        while p_idx < len(parens) and parens[p_idx][1] < i:
            p_idx += 1
        active_paren = parens[p_idx] if p_idx < len(parens) and parens[p_idx][0] < i else None

        is_ellipsis = ch in '…‥' or (ch == '.' and i + 1 < hi and text[i + 1] == '.')
        if is_ellipsis:
            end = i + 1
            while end < hi and text[end] in '.…‥':
                end += 1
            while end < hi and text[end] in '!?！？':
                end += 1
            end, saw_quote = _consume_closers(text, end, hi)
            nxt = end
            while nxt < hi and text[nxt].isspace():
                nxt += 1
            if nxt >= hi:
                break
            has_newline = '\n' in text[end:nxt]
            next_ch = text[nxt]
            if active_paren is not None and (end <= active_paren[1] or next_ch.islower()):
                i = end
                continue
            if not has_newline:
                if nxt == end or next_ch.islower() or next_ch in ',;:—–，；：':
                    i = end
                    continue
                if saw_quote and next_ch.islower():
                    i = end
                    continue
            cuts.append(nxt)
            i = nxt
            continue

        if ch == '.':
            end, saw_quote = _consume_closers(text, i + 1, hi)
            nxt = end
            while nxt < hi and text[nxt].isspace():
                nxt += 1
            if nxt >= hi:
                break
            next_ch = text[nxt]
            if active_paren is not None and (end <= active_paren[1] or next_ch.islower()):
                i = end
                continue
            if _should_skip_period(text, lo, hi, i, end, nxt, saw_quote):
                i = end
                continue
            cuts.append(nxt)
            i = nxt
            continue

        end = i + 1
        while end < hi and text[end] in _TERMINAL_PUNCT:
            end += 1
        end, saw_quote = _consume_closers(text, end, hi)
        nxt = end
        while nxt < hi and text[nxt].isspace():
            nxt += 1
        if nxt >= hi:
            break
        next_ch = text[nxt]
        if active_paren is not None and (end <= active_paren[1] or next_ch.islower()):
            i = end
            continue
        if ch in '!?' and nxt == end:
            if ord(next_ch) < 128 and (next_ch.isalnum() or next_ch in '=/&_+-#@%'):
                i = end
                continue
        if saw_quote and next_ch.islower():
            i = end
            continue
        cuts.append(nxt)
        i = nxt

    return cuts


def _has_pre_quote_split(text: str, cursor: int, q_lo: int) -> bool:
    for ch in text[cursor:q_lo]:
        if not ch.isspace() and ch not in _QUOTE_BRIDGE_ONLY:
            return True
        if ch == '\n':
            return True
    return False


def dialogue_ranges(text: str) -> list[tuple[int, int]]:
    """Return matched outer dialogue quotes, including attached punctuation."""
    return [(start, end) for lo, hi, _ in _paragraph_spans(text)
            for start, _, _, end in _dialogue_spans(text, lo, hi)]


def numbered_sentences(text: str) -> list[dict[str, Any]]:
    if not text:
        return []
    paragraphs = _paragraph_spans(text)
    if not paragraphs:
        return [{'id': 1, 'text': text}]

    cuts: list[int] = []
    n = len(text)

    for p_start, p_end, span_end in paragraphs:
        quotes = _dialogue_spans(text, p_start, p_end)
        cursor = p_start

        for q_lo, open_idx, close_idx, q_hi in quotes:
            if cursor < q_lo:
                cuts.extend(_split_sentence_cuts(text, cursor, q_lo))
                if _has_pre_quote_split(text, cursor, q_lo):
                    cuts.append(q_lo)
            cuts.extend(_split_sentence_cuts(text, open_idx + 1, close_idx))
            cursor = q_hi
            while cursor < p_end and text[cursor].isspace():
                cursor += 1
            if cursor < p_end:
                cuts.append(cursor)

        if cursor < p_end:
            cuts.extend(_split_sentence_cuts(text, cursor, p_end))

        if span_end < n:
            cuts.append(span_end)

    result: list[dict[str, Any]] = []
    start = 0
    for cut in cuts:
        if cut > start:
            result.append({'id': len(result) + 1, 'text': text[start:cut]})
            start = cut
    if start < n:
        result.append({'id': len(result) + 1, 'text': text[start:n]})
    return result
