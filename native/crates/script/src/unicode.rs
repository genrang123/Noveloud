use std::collections::HashMap;
use std::sync::LazyLock;

fn mappings(source: &'static str) -> HashMap<char, &'static str> {
    source
        .lines()
        .map(|line| {
            let (key, value) = line.split_once('\t').expect("generated Unicode mapping");
            (key.chars().next().expect("Unicode mapping key"), value)
        })
        .collect()
}

static CASE_FOLD: LazyLock<HashMap<char, &'static str>> =
    LazyLock::new(|| mappings(include_str!("casefold.tsv")));
static REGEX_FOLD: LazyLock<HashMap<char, &'static str>> =
    LazyLock::new(|| mappings(include_str!("regex_fold.tsv")));

pub fn casefold(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for ch in text.chars() {
        if let Some(folded) = CASE_FOLD.get(&ch) {
            result.push_str(folded);
        } else {
            result.push(ch);
        }
    }
    result
}

pub(crate) fn regex_fold(ch: char) -> char {
    REGEX_FOLD
        .get(&ch)
        .and_then(|s| s.chars().next())
        .unwrap_or(ch)
}

fn ranges(source: &str) -> Vec<(u32, u32)> {
    source
        .lines()
        .map(|line| {
            let (lo, hi) = line.split_once('\t').expect("generated Unicode range");
            (
                u32::from_str_radix(lo, 16).expect("range start"),
                u32::from_str_radix(hi, 16).expect("range end"),
            )
        })
        .collect()
}

static ALPHA: LazyLock<Vec<(u32, u32)>> = LazyLock::new(|| ranges(include_str!("alpha.tsv")));
static DIGIT: LazyLock<Vec<(u32, u32)>> = LazyLock::new(|| ranges(include_str!("digit.tsv")));

fn in_ranges(ch: char, ranges: &[(u32, u32)]) -> bool {
    let code = u32::from(ch);
    let i = ranges.partition_point(|(_, hi)| *hi < code);
    ranges.get(i).is_some_and(|(lo, _)| *lo <= code)
}

pub(crate) fn is_alpha(ch: char) -> bool {
    if ch.is_ascii() {
        ch.is_ascii_alphabetic()
    } else {
        in_ranges(ch, &ALPHA)
    }
}

pub(crate) fn is_digit(ch: char) -> bool {
    if ch.is_ascii() {
        ch.is_ascii_digit()
    } else {
        in_ranges(ch, &DIGIT)
    }
}

pub(crate) fn is_space(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\u{001c}'..='\u{001f}')
}

pub(crate) fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// Maps scalar offsets to UTF-8 byte offsets, with the sentinel at text length.
pub(crate) fn offsets(text: &str) -> Vec<usize> {
    text.char_indices()
        .map(|(byte, _)| byte)
        .chain([text.len()])
        .collect()
}
