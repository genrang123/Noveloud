//! Lossless sentence numbering and manually protected chapter boundaries.

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::ScriptError;
use crate::unicode::{is_alpha, is_digit, is_space, offsets};

const TERMINAL: &str = ".!?…。！？．｡‥؟۔।॥";
const DIALOGUE_INNER: &str = ".!?,;:…‥—–。！？，；：．｡،؛؟।॥";
const CLOSE_ATTACH: &str = ")]}）］｝】〉》’'\"”»」』";
const QUOTE_CLOSE: &str = "’'\"”»」』";
const QUOTE_TRAIL: &str = ".,!?;:。，！？；：…‥،؛؟।॥";
const QUOTE_BRIDGE: &str = "—–-([（【";
const ALWAYS_ABBREVIATE: &[&str] = &[
    "mr", "mrs", "ms", "mx", "dr", "prof", "rev", "fr", "sgt", "capt", "lt", "col", "gen", "maj",
    "cpl", "pvt", "hon", "pres", "gov", "sen", "rep", "messrs", "mmes", "st", "tp", "pgs", "ts",
    "gs", "bs", "ths", "ks", "cn", "nxb",
];
const LOWER_ABBREVIATE: &[&str] = &[
    "jr", "sr", "etc", "vs", "cf", "al", "approx", "ca", "viz", "fig", "no", "nos", "vol", "vols",
    "ch", "chap", "p", "pp", "ed", "eds", "trans", "inc", "ltd", "co", "corp", "dept", "est",
];
const NEVER_SPLIT_ABBREVIATION: &[&str] = &["vs", "cf", "al", "ca", "approx"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceSentence {
    pub id: usize,
    pub text: String,
    /// Inclusive Python character offset within the chapter.
    pub start: usize,
    /// Exclusive Python character offset within the chapter.
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    pub start: usize,
    pub end: usize,
    pub sentences: Vec<SourceSentence>,
    pub protected_ranges: Vec<(usize, usize)>,
    /// Each ID starts at a protected cut and cannot be joined with the preceding ID.
    pub protected_boundaries: Vec<usize>,
}

/// Python's current plan uses a single analysis chunk per nonempty chapter.
pub fn plan(text: &str, protected: &[(usize, usize)]) -> Result<Vec<Chunk>, ScriptError> {
    let chars: Vec<_> = text.chars().collect();
    let length = chars.len();
    let protected_cuts: BTreeSet<_> = protected
        .iter()
        .flat_map(|&(start, end)| [start, end])
        .collect();
    if protected
        .iter()
        .any(|&(start, end)| start > end || end > length)
    {
        return Err(ScriptError::new(
            "protected_boundary",
            "Invalid protected range",
        ));
    }
    if length == 0 {
        return Ok(Vec::new());
    }
    let mut cuts = sentence_cuts(&chars);
    cuts.extend(protected_cuts.iter().copied());
    cuts.extend([0, length]);
    cuts.sort_unstable();
    cuts.dedup();
    let sentences = sentences_from_cuts(text, &cuts);
    let boundaries = sentences
        .iter()
        .filter_map(|sentence| {
            (sentence.id > 1 && protected_cuts.contains(&sentence.start)).then_some(sentence.id)
        })
        .collect();
    Ok(vec![Chunk {
        start: 0,
        end: length,
        sentences,
        protected_ranges: protected.to_vec(),
        protected_boundaries: boundaries,
    }])
}

/// Number original sentences starting at one and retain every character of the input.
pub fn numbered_sentences(text: &str) -> Vec<SourceSentence> {
    let chars: Vec<_> = text.chars().collect();
    let mut cuts = vec![0];
    cuts.extend(sentence_cuts(&chars));
    cuts.push(chars.len());
    sentences_from_cuts(text, &cuts)
}

fn sentences_from_cuts(text: &str, cuts: &[usize]) -> Vec<SourceSentence> {
    let bytes = offsets(text);
    cuts.windows(2)
        .filter(|pair| pair[0] < pair[1])
        .enumerate()
        .map(|(i, pair)| {
            let (start, end) = (pair[0], pair[1]);
            SourceSentence {
                id: i + 1,
                text: text[bytes[start]..bytes[end]].into(),
                start,
                end,
            }
        })
        .collect()
}

/// Half-open Python character offsets of matched outer quotes and attached punctuation.
pub fn dialogue_ranges(text: &str) -> Vec<(usize, usize)> {
    let chars: Vec<_> = text.chars().collect();
    paragraphs(&chars)
        .into_iter()
        .flat_map(|(lo, hi, _)| {
            dialogue(&chars, lo, hi)
                .into_iter()
                .map(|(start, _, _, end)| (start, end))
        })
        .collect()
}

fn skip_while(text: &[char], start: usize, hi: usize, predicate: impl Fn(char) -> bool) -> usize {
    start
        + text[start..hi]
            .iter()
            .take_while(|&&ch| predicate(ch))
            .count()
}

fn previous_while(text: &[char], lo: usize, end: usize, predicate: impl Fn(char) -> bool) -> usize {
    end - text[lo..end]
        .iter()
        .rev()
        .take_while(|&&ch| predicate(ch))
        .count()
}

fn paragraphs(text: &[char]) -> Vec<(usize, usize, usize)> {
    let length = text.len();
    let mut pos = skip_while(text, 0, length, is_space);
    let mut result = Vec::new();
    while pos < length {
        let mut last_non_ws = pos;
        let mut next_pos = length;
        for (index, &ch) in text.iter().enumerate().skip(pos) {
            if ch == '\n' {
                let next = skip_while(text, index + 1, length, |ch| " \t\r".contains(ch));
                if text.get(next) == Some(&'\n') {
                    next_pos = skip_while(text, next + 1, length, is_space);
                    break;
                }
            } else if !is_space(ch) {
                last_non_ws = index;
            }
        }
        result.push((pos, last_non_ws + 1, next_pos));
        pos = next_pos;
    }
    result
}

fn is_alnum(ch: char) -> bool {
    is_alpha(ch) || ch.is_numeric()
}

fn is_dialogue(text: &[char], lo: usize, hi: usize, open: usize, close: usize) -> bool {
    let inner = &text[open + 1..close];
    if inner.iter().all(|&ch| is_space(ch)) {
        return false;
    }
    if "「『".contains(text[open])
        || inner.iter().any(|&ch| DIALOGUE_INNER.contains(ch))
        || inner.windows(2).any(|pair| pair == ['-', '-'])
    {
        return true;
    }
    let prior = previous_while(text, lo, open, is_space);
    let left = (prior > lo).then(|| text[prior - 1]);
    if left.is_some_and(|ch| ",:;—–，：；".contains(ch)) {
        return true;
    }
    if left.is_none()
        && inner
            .iter()
            .any(|ch| ('\u{0e00}'..='\u{0e7f}').contains(ch))
    {
        return true;
    }
    close + 1 < hi
        && ",!?;，；！？".contains(text[close + 1])
        && left.is_none_or(|ch| TERMINAL.contains(ch) || "”»」』\"".contains(ch))
}

#[derive(Default)]
struct Delimiters {
    stack: Vec<(usize, char)>,
    counts: HashMap<char, usize>,
}

impl Delimiters {
    fn contains(&self, close: char) -> bool {
        self.counts.get(&close).is_some_and(|&count| count > 0)
    }

    fn push(&mut self, index: usize, close: char) {
        self.stack.push((index, close));
        *self.counts.entry(close).or_default() += 1;
    }

    fn pop_to(&mut self, close: char) -> Option<usize> {
        if !self.contains(close) {
            return None;
        }
        while let Some((index, expected)) = self.stack.pop() {
            *self
                .counts
                .get_mut(&expected)
                .expect("balanced delimiter counts") -= 1;
            if expected == close {
                return Some(index);
            }
        }
        None
    }
}

fn dialogue(text: &[char], lo: usize, hi: usize) -> Vec<(usize, usize, usize, usize)> {
    let mut delimiters = Delimiters::default();
    let mut candidates = Vec::new();
    for (i, &ch) in text.iter().enumerate().take(hi).skip(lo) {
        let closing = match ch {
            '"' | '“' => delimiters.contains(ch),
            '’' => i + 1 >= hi || !is_alnum(text[i + 1]),
            '”' | '»' | '」' | '』' => true,
            _ => false,
        };
        if closing {
            if let Some(start) = delimiters.pop_to(ch)
                && delimiters.stack.is_empty()
            {
                candidates.push((start, i));
            }
            continue;
        }
        let close = match ch {
            '"' if i + 1 < hi && !is_space(text[i + 1]) && (i == lo || !is_digit(text[i - 1])) => {
                '"'
            }
            '“' => '”',
            '„' => '“',
            '«' => '»',
            '「' => '」',
            '『' => '』',
            '‘' if i == lo || !is_alnum(text[i - 1]) => '’',
            _ => continue,
        };
        delimiters.push(i, close);
    }
    let mut result = Vec::new();
    let mut min_lo = lo;
    for (open, close) in candidates {
        if close <= open + 1 || !is_dialogue(text, lo, hi, open, close) {
            continue;
        }
        let start = previous_while(text, min_lo, open, |ch| "([（【".contains(ch));
        let mut end = skip_while(text, close + 1, hi, |ch| ")]）】〉》".contains(ch));
        if end < hi && QUOTE_TRAIL.contains(text[end]) {
            end = skip_while(text, end, hi, |ch| QUOTE_TRAIL.contains(ch));
            end = skip_while(text, end, hi, |ch| ")]）】〉》".contains(ch));
        }
        result.push((start, open, close, end));
        min_lo = end;
    }
    result
}

fn matched_parens(text: &[char], lo: usize, hi: usize) -> Vec<(usize, usize)> {
    let mut delimiters = Delimiters::default();
    let mut raw = Vec::new();
    for (i, &ch) in text.iter().enumerate().take(hi).skip(lo) {
        let close = match ch {
            '(' => ')',
            '（' => '）',
            '[' => ']',
            '【' => '】',
            ')' | '）' | ']' | '】' => {
                if let Some(start) = delimiters.pop_to(ch)
                    && i - start <= 120
                {
                    raw.push((start, i));
                }
                continue;
            }
            _ => continue,
        };
        delimiters.push(i, close);
    }
    raw.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in raw {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    merged
}

fn consume_closers(text: &[char], mut end: usize, hi: usize) -> (usize, bool) {
    let mut saw_quote = false;
    while end < hi {
        while end < hi && CLOSE_ATTACH.contains(text[end]) {
            saw_quote |= QUOTE_CLOSE.contains(text[end]);
            end += 1;
        }
        if end == hi || !TERMINAL.contains(text[end]) {
            break;
        }
        end = skip_while(text, end, hi, |ch| TERMINAL.contains(ch));
    }
    (end, saw_quote)
}

fn is_list_number(text: &[char], lo: usize, dot: usize) -> bool {
    let start = previous_while(text, lo, dot, is_digit);
    if !(1..=3).contains(&(dot - start)) {
        return false;
    }
    let previous = previous_while(text, lo, start, |ch| " \t".contains(ch));
    previous == lo || text[previous - 1] == '\n'
}

fn preceding_cap_or_initial(text: &[char], lo: usize, start: usize) -> bool {
    let previous = previous_while(text, lo, start, |ch| " \t".contains(ch));
    if previous == start || previous == lo {
        return false;
    }
    let end = previous - 1;
    if text[end] == '.' {
        return end > lo
            && text[end - 1].is_uppercase()
            && (end - 1 == lo || !is_alpha(text[end - 2]));
    }
    let prior = previous_while(text, lo, previous, is_alpha);
    let word = &text[prior..previous];
    word.len() >= 2
        && word[0].is_uppercase()
        && word[1..]
            .iter()
            .all(|ch| ch.is_lowercase() || !ch.is_uppercase())
        && word[1..].iter().any(|ch| ch.is_lowercase())
}

fn skip_period(
    text: &[char],
    lo: usize,
    hi: usize,
    dot: usize,
    end: usize,
    next: usize,
    quote: bool,
) -> bool {
    if next == end || next >= hi {
        return true;
    }
    let following = text[next];
    if quote && following.is_lowercase() {
        return true;
    }
    let newline = text[end..next].contains(&'\n');
    let start = previous_while(text, lo, dot, is_alpha);
    let lower_follows =
        following.is_lowercase() || is_digit(following) || ",;:".contains(following);
    if start > lo && text[start - 1] == '.' && !newline && lower_follows {
        return true;
    }
    if newline || quote {
        return false;
    }
    if is_list_number(text, lo, dot) {
        return true;
    }
    let word: String = text[start..dot]
        .iter()
        .flat_map(|ch| ch.to_lowercase())
        .collect();
    if ALWAYS_ABBREVIATE.contains(&word.as_str()) {
        return true;
    }
    if LOWER_ABBREVIATE.contains(&word.as_str())
        && (NEVER_SPLIT_ABBREVIATION.contains(&word.as_str()) || lower_follows)
    {
        return true;
    }
    dot == start + 1
        && text[start].is_uppercase()
        && following.is_uppercase()
        && ((next + 1 < hi && text[next + 1] == '.') || preceding_cap_or_initial(text, lo, start))
}

fn split_run(text: &[char], lo: usize, hi: usize, cuts: &mut Vec<usize>) {
    if hi <= lo + 1 {
        return;
    }
    let parens = matched_parens(text, lo, hi);
    let mut paren = 0;
    let mut i = lo;
    while i < hi {
        let ch = text[i];
        if !TERMINAL.contains(ch) {
            i += 1;
            continue;
        }
        while paren < parens.len() && parens[paren].1 < i {
            paren += 1;
        }
        let active = parens.get(paren).filter(|&&(start, _)| start < i);
        let ellipsis = "…‥".contains(ch) || (ch == '.' && i + 1 < hi && text[i + 1] == '.');
        let mut end = i + 1;
        if ellipsis {
            end = skip_while(text, end, hi, |ch| ".…‥".contains(ch));
            end = skip_while(text, end, hi, |ch| "!?！？".contains(ch));
        } else if ch != '.' {
            end = skip_while(text, end, hi, |ch| TERMINAL.contains(ch));
        }
        let (end, quote) = consume_closers(text, end, hi);
        let next = skip_while(text, end, hi, is_space);
        if next == hi {
            break;
        }
        let following = text[next];
        let blocked_paren =
            active.is_some_and(|&(_, close)| end <= close || following.is_lowercase());
        let skip = if ellipsis {
            !text[end..next].contains(&'\n')
                && (next == end || following.is_lowercase() || ",;:—–，；：".contains(following))
        } else if ch == '.' {
            skip_period(text, lo, hi, i, end, next, quote)
        } else {
            ("!?".contains(ch)
                && next == end
                && following.is_ascii()
                && (following.is_ascii_alphanumeric() || "=/&_+-#@%".contains(following)))
                || (quote && following.is_lowercase())
        };
        if blocked_paren || skip {
            i = end;
        } else {
            cuts.push(next);
            i = next;
        }
    }
}

fn sentence_cuts(text: &[char]) -> Vec<usize> {
    let mut cuts = Vec::new();
    for (start, end, paragraph_end) in paragraphs(text) {
        let mut cursor = start;
        for (lo, open, close, hi) in dialogue(text, start, end) {
            if cursor < lo {
                split_run(text, cursor, lo, &mut cuts);
                if text[cursor..lo]
                    .iter()
                    .any(|&ch| ch == '\n' || (!is_space(ch) && !QUOTE_BRIDGE.contains(ch)))
                {
                    cuts.push(lo);
                }
            }
            split_run(text, open + 1, close, &mut cuts);
            cursor = skip_while(text, hi, end, is_space);
            if cursor < end {
                cuts.push(cursor);
            }
        }
        if cursor < end {
            split_run(text, cursor, end, &mut cuts);
        }
        if paragraph_end < text.len() {
            cuts.push(paragraph_end);
        }
    }
    cuts
}
