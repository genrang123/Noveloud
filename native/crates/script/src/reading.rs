//! Python-compatible reading pauses and lossless speech chunks.
//!
//! Every public offset counts Unicode codepoints, not UTF-8 bytes. Reading
//! boundaries intentionally follow `speech.reading`, rather than the richer
//! sentence-analysis rules in `segmentation`.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::unicode::{is_alpha, is_digit, is_space, offsets, regex_fold};

const TERMINAL: &str = ".!?…。！？";
const CJK_TERMINAL: &str = "。！？";
const SPEECH_CHUNK: usize = 280;
const CHUNK_BOUNDARIES: &[&str] = &[
    "\n", "。", "！", "？", "। ", "।", "؟ ", "؟", "、", ". ", " ",
];

// Generated from Python's Unicode 15.0.0 database, also used by the crate's
// alpha/digit tables. Explicit classes avoid Rust regex's newer Unicode data
// changing Python's isalnum() or combining-mark chunk boundaries.
static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(MARK_PATTERN).unwrap());
static EXTRA_NUMERIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(EXTRA_NUMERIC_PATTERN).unwrap());
const MARK_PATTERN: &str = concat!(
    r"^[\u{300}-\u{36f}\u{483}-\u{489}\u{591}-\u{5bd}\u{5bf}\u{5c1}-\u{5c2}\u{5c4}-\u{5c5}",
    r"\u{5c7}\u{610}-\u{61a}\u{64b}-\u{65f}\u{670}\u{6d6}-\u{6dc}\u{6df}-\u{6e4}",
    r"\u{6e7}-\u{6e8}\u{6ea}-\u{6ed}\u{711}\u{730}-\u{74a}\u{7a6}-\u{7b0}\u{7eb}-\u{7f3}",
    r"\u{7fd}\u{816}-\u{819}\u{81b}-\u{823}\u{825}-\u{827}\u{829}-\u{82d}\u{859}-\u{85b}",
    r"\u{898}-\u{89f}\u{8ca}-\u{8e1}\u{8e3}-\u{903}\u{93a}-\u{93c}\u{93e}-\u{94f}\u{951}-\u{957}",
    r"\u{962}-\u{963}\u{981}-\u{983}\u{9bc}\u{9be}-\u{9c4}\u{9c7}-\u{9c8}\u{9cb}-\u{9cd}",
    r"\u{9d7}\u{9e2}-\u{9e3}\u{9fe}\u{a01}-\u{a03}\u{a3c}\u{a3e}-\u{a42}",
    r"\u{a47}-\u{a48}\u{a4b}-\u{a4d}\u{a51}\u{a70}-\u{a71}\u{a75}\u{a81}-\u{a83}",
    r"\u{abc}\u{abe}-\u{ac5}\u{ac7}-\u{ac9}\u{acb}-\u{acd}\u{ae2}-\u{ae3}\u{afa}-\u{aff}",
    r"\u{b01}-\u{b03}\u{b3c}\u{b3e}-\u{b44}\u{b47}-\u{b48}\u{b4b}-\u{b4d}\u{b55}-\u{b57}",
    r"\u{b62}-\u{b63}\u{b82}\u{bbe}-\u{bc2}\u{bc6}-\u{bc8}\u{bca}-\u{bcd}\u{bd7}",
    r"\u{c00}-\u{c04}\u{c3c}\u{c3e}-\u{c44}\u{c46}-\u{c48}\u{c4a}-\u{c4d}\u{c55}-\u{c56}",
    r"\u{c62}-\u{c63}\u{c81}-\u{c83}\u{cbc}\u{cbe}-\u{cc4}\u{cc6}-\u{cc8}\u{cca}-\u{ccd}",
    r"\u{cd5}-\u{cd6}\u{ce2}-\u{ce3}\u{cf3}\u{d00}-\u{d03}\u{d3b}-\u{d3c}\u{d3e}-\u{d44}",
    r"\u{d46}-\u{d48}\u{d4a}-\u{d4d}\u{d57}\u{d62}-\u{d63}\u{d81}-\u{d83}\u{dca}",
    r"\u{dcf}-\u{dd4}\u{dd6}\u{dd8}-\u{ddf}\u{df2}-\u{df3}\u{e31}\u{e34}-\u{e3a}",
    r"\u{e47}-\u{e4e}\u{eb1}\u{eb4}-\u{ebc}\u{ec8}-\u{ece}\u{f18}-\u{f19}\u{f35}",
    r"\u{f37}\u{f39}\u{f3e}-\u{f3f}\u{f71}-\u{f84}\u{f86}-\u{f87}\u{f8d}-\u{f97}",
    r"\u{f99}-\u{fbc}\u{fc6}\u{102b}-\u{103e}\u{1056}-\u{1059}\u{105e}-\u{1060}\u{1062}-\u{1064}",
    r"\u{1067}-\u{106d}\u{1071}-\u{1074}\u{1082}-\u{108d}\u{108f}\u{109a}-\u{109d}\u{135d}-\u{135f}",
    r"\u{1712}-\u{1715}\u{1732}-\u{1734}\u{1752}-\u{1753}\u{1772}-\u{1773}\u{17b4}-\u{17d3}\u{17dd}",
    r"\u{180b}-\u{180d}\u{180f}\u{1885}-\u{1886}\u{18a9}\u{1920}-\u{192b}\u{1930}-\u{193b}",
    r"\u{1a17}-\u{1a1b}\u{1a55}-\u{1a5e}\u{1a60}-\u{1a7c}\u{1a7f}\u{1ab0}-\u{1ace}\u{1b00}-\u{1b04}",
    r"\u{1b34}-\u{1b44}\u{1b6b}-\u{1b73}\u{1b80}-\u{1b82}\u{1ba1}-\u{1bad}\u{1be6}-\u{1bf3}\u{1c24}-\u{1c37}",
    r"\u{1cd0}-\u{1cd2}\u{1cd4}-\u{1ce8}\u{1ced}\u{1cf4}\u{1cf7}-\u{1cf9}\u{1dc0}-\u{1dff}",
    r"\u{20d0}-\u{20f0}\u{2cef}-\u{2cf1}\u{2d7f}\u{2de0}-\u{2dff}\u{302a}-\u{302f}\u{3099}-\u{309a}",
    r"\u{a66f}-\u{a672}\u{a674}-\u{a67d}\u{a69e}-\u{a69f}\u{a6f0}-\u{a6f1}\u{a802}\u{a806}",
    r"\u{a80b}\u{a823}-\u{a827}\u{a82c}\u{a880}-\u{a881}\u{a8b4}-\u{a8c5}\u{a8e0}-\u{a8f1}",
    r"\u{a8ff}\u{a926}-\u{a92d}\u{a947}-\u{a953}\u{a980}-\u{a983}\u{a9b3}-\u{a9c0}\u{a9e5}",
    r"\u{aa29}-\u{aa36}\u{aa43}\u{aa4c}-\u{aa4d}\u{aa7b}-\u{aa7d}\u{aab0}\u{aab2}-\u{aab4}",
    r"\u{aab7}-\u{aab8}\u{aabe}-\u{aabf}\u{aac1}\u{aaeb}-\u{aaef}\u{aaf5}-\u{aaf6}\u{abe3}-\u{abea}",
    r"\u{abec}-\u{abed}\u{fb1e}\u{fe00}-\u{fe0f}\u{fe20}-\u{fe2f}\u{101fd}\u{102e0}",
    r"\u{10376}-\u{1037a}\u{10a01}-\u{10a03}\u{10a05}-\u{10a06}\u{10a0c}-\u{10a0f}\u{10a38}-\u{10a3a}\u{10a3f}",
    r"\u{10ae5}-\u{10ae6}\u{10d24}-\u{10d27}\u{10eab}-\u{10eac}\u{10efd}-\u{10eff}\u{10f46}-\u{10f50}\u{10f82}-\u{10f85}",
    r"\u{11000}-\u{11002}\u{11038}-\u{11046}\u{11070}\u{11073}-\u{11074}\u{1107f}-\u{11082}\u{110b0}-\u{110ba}",
    r"\u{110c2}\u{11100}-\u{11102}\u{11127}-\u{11134}\u{11145}-\u{11146}\u{11173}\u{11180}-\u{11182}",
    r"\u{111b3}-\u{111c0}\u{111c9}-\u{111cc}\u{111ce}-\u{111cf}\u{1122c}-\u{11237}\u{1123e}\u{11241}",
    r"\u{112df}-\u{112ea}\u{11300}-\u{11303}\u{1133b}-\u{1133c}\u{1133e}-\u{11344}\u{11347}-\u{11348}\u{1134b}-\u{1134d}",
    r"\u{11357}\u{11362}-\u{11363}\u{11366}-\u{1136c}\u{11370}-\u{11374}\u{11435}-\u{11446}\u{1145e}",
    r"\u{114b0}-\u{114c3}\u{115af}-\u{115b5}\u{115b8}-\u{115c0}\u{115dc}-\u{115dd}\u{11630}-\u{11640}\u{116ab}-\u{116b7}",
    r"\u{1171d}-\u{1172b}\u{1182c}-\u{1183a}\u{11930}-\u{11935}\u{11937}-\u{11938}\u{1193b}-\u{1193e}\u{11940}",
    r"\u{11942}-\u{11943}\u{119d1}-\u{119d7}\u{119da}-\u{119e0}\u{119e4}\u{11a01}-\u{11a0a}\u{11a33}-\u{11a39}",
    r"\u{11a3b}-\u{11a3e}\u{11a47}\u{11a51}-\u{11a5b}\u{11a8a}-\u{11a99}\u{11c2f}-\u{11c36}\u{11c38}-\u{11c3f}",
    r"\u{11c92}-\u{11ca7}\u{11ca9}-\u{11cb6}\u{11d31}-\u{11d36}\u{11d3a}\u{11d3c}-\u{11d3d}\u{11d3f}-\u{11d45}",
    r"\u{11d47}\u{11d8a}-\u{11d8e}\u{11d90}-\u{11d91}\u{11d93}-\u{11d97}\u{11ef3}-\u{11ef6}\u{11f00}-\u{11f01}",
    r"\u{11f03}\u{11f34}-\u{11f3a}\u{11f3e}-\u{11f42}\u{13440}\u{13447}-\u{13455}\u{16af0}-\u{16af4}",
    r"\u{16b30}-\u{16b36}\u{16f4f}\u{16f51}-\u{16f87}\u{16f8f}-\u{16f92}\u{16fe4}\u{16ff0}-\u{16ff1}",
    r"\u{1bc9d}-\u{1bc9e}\u{1cf00}-\u{1cf2d}\u{1cf30}-\u{1cf46}\u{1d165}-\u{1d169}\u{1d16d}-\u{1d172}\u{1d17b}-\u{1d182}",
    r"\u{1d185}-\u{1d18b}\u{1d1aa}-\u{1d1ad}\u{1d242}-\u{1d244}\u{1da00}-\u{1da36}\u{1da3b}-\u{1da6c}\u{1da75}",
    r"\u{1da84}\u{1da9b}-\u{1da9f}\u{1daa1}-\u{1daaf}\u{1e000}-\u{1e006}\u{1e008}-\u{1e018}\u{1e01b}-\u{1e021}",
    r"\u{1e023}-\u{1e024}\u{1e026}-\u{1e02a}\u{1e08f}\u{1e130}-\u{1e136}\u{1e2ae}\u{1e2ec}-\u{1e2ef}",
    r"\u{1e4ec}-\u{1e4ef}\u{1e8d0}-\u{1e8d6}\u{1e944}-\u{1e94a}\u{e0100}-\u{e01ef}]$",
);
const EXTRA_NUMERIC_PATTERN: &str = concat!(
    r"^[\u{bc}-\u{be}\u{9f4}-\u{9f9}\u{b72}-\u{b77}\u{bf0}-\u{bf2}\u{c78}-\u{c7e}\u{d58}-\u{d5e}",
    r"\u{d70}-\u{d78}\u{f2a}-\u{f33}\u{1372}-\u{137c}\u{16ee}-\u{16f0}\u{17f0}-\u{17f9}\u{2150}-\u{2182}",
    r"\u{2185}-\u{2189}\u{2469}-\u{2473}\u{247d}-\u{2487}\u{2491}-\u{249b}\u{24eb}-\u{24f4}\u{24fe}",
    r"\u{277f}\u{2789}\u{2793}\u{2cfd}\u{3007}\u{3021}-\u{3029}",
    r"\u{3038}-\u{303a}\u{3192}-\u{3195}\u{3220}-\u{3229}\u{3248}-\u{324f}\u{3251}-\u{325f}\u{3280}-\u{3289}",
    r"\u{32b1}-\u{32bf}\u{a6e6}-\u{a6ef}\u{a830}-\u{a835}\u{10107}-\u{10133}\u{10140}-\u{10178}\u{1018a}-\u{1018b}",
    r"\u{102e1}-\u{102fb}\u{10320}-\u{10323}\u{10341}\u{1034a}\u{103d1}-\u{103d5}\u{10858}-\u{1085f}",
    r"\u{10879}-\u{1087f}\u{108a7}-\u{108af}\u{108fb}-\u{108ff}\u{10916}-\u{1091b}\u{109bc}-\u{109bd}\u{109c0}-\u{109cf}",
    r"\u{109d2}-\u{109ff}\u{10a44}-\u{10a48}\u{10a7d}-\u{10a7e}\u{10a9d}-\u{10a9f}\u{10aeb}-\u{10aef}\u{10b58}-\u{10b5f}",
    r"\u{10b78}-\u{10b7f}\u{10ba9}-\u{10baf}\u{10cfa}-\u{10cff}\u{10e69}-\u{10e7e}\u{10f1d}-\u{10f26}\u{10f51}-\u{10f54}",
    r"\u{10fc5}-\u{10fcb}\u{1105b}-\u{11065}\u{111e1}-\u{111f4}\u{1173a}-\u{1173b}\u{118ea}-\u{118f2}\u{11c5a}-\u{11c6c}",
    r"\u{11fc0}-\u{11fd4}\u{12400}-\u{1246e}\u{16b5b}-\u{16b61}\u{16e80}-\u{16e96}\u{1d2c0}-\u{1d2d3}\u{1d2e0}-\u{1d2f3}",
    r"\u{1d360}-\u{1d378}\u{1e8c7}-\u{1e8cf}\u{1ec71}-\u{1ecab}\u{1ecad}-\u{1ecaf}\u{1ecb1}-\u{1ecb4}\u{1ed01}-\u{1ed2d}",
    r"\u{1ed2f}-\u{1ed3d}\u{1f10b}-\u{1f10c}]$",
);

fn matches_char(pattern: &Regex, ch: char) -> bool {
    pattern.is_match(ch.encode_utf8(&mut [0; 4]))
}

fn is_alnum(ch: char) -> bool {
    is_alpha(ch) || is_digit(ch) || matches_char(&EXTRA_NUMERIC, ch)
}

fn is_word(ch: char) -> bool {
    ch == '_' || is_alnum(ch)
}

fn horizontal(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\r')
}

/// Endpoints whose following whitespace contains `\n[ \t\r]*\n`.
fn paragraph_followers(chars: &[char]) -> Vec<bool> {
    let mut result = vec![false; chars.len() + 1];
    let mut next_non_horizontal = chars.len();
    for i in (0..chars.len()).rev() {
        result[i] = (chars[i] == '\n' && chars.get(next_non_horizontal) == Some(&'\n'))
            || (is_space(chars[i]) && result[i + 1]);
        if !horizontal(chars[i]) {
            next_non_horizontal = i;
        }
    }
    result
}

#[derive(Clone, Copy, Default)]
struct RunEnds {
    terminal: usize,
    cjk: usize,
    western: usize,
    closers: usize,
}

struct PunctuationRuns {
    ends: Vec<RunEnds>,
}

impl PunctuationRuns {
    fn new(chars: &[char]) -> Self {
        let mut runs = Self {
            ends: vec![RunEnds::default(); chars.len() + 1],
        };
        for (i, &ch) in chars.iter().enumerate().rev() {
            let next = runs.at(i + 1);
            let current = &mut runs.ends[i];
            match ch {
                '.' | '!' | '?' | '…' => current.western = next.western,
                '。' | '！' | '？' => current.cjk = next.cjk,
                '”' | '’' | '»' | '」' | '』' | '）' | ')' | ']' | '"' | '\'' => {
                    current.closers = next.closers;
                    continue;
                }
                _ => continue,
            }
            // A paragraph can end with a mix of Western and CJK punctuation.
            current.terminal = next.terminal;
        }
        runs
    }

    fn at(&self, i: usize) -> RunEnds {
        // Zero denotes an empty run ending at i, including the final sentinel.
        let ends = self.ends[i];
        RunEnds {
            terminal: ends.terminal.max(i),
            cjk: ends.cjk.max(i),
            western: ends.western.max(i),
            closers: ends.closers.max(i),
        }
    }
}

/// Character offsets after reading punctuation or immediately before a paragraph.
pub fn reading_breaks(text: &str) -> BTreeSet<usize> {
    let chars: Vec<_> = text.chars().collect();
    let paragraphs = paragraph_followers(&chars);
    let runs = PunctuationRuns::new(&chars);
    let mut result = BTreeSet::new();
    let mut i = 0;
    while i < chars.len() {
        // Preserve the regex's ordered alternatives and nonoverlapping matches.
        let run = runs.at(i);
        let paragraph_end = runs.at(run.terminal).closers;
        let end = if run.terminal > i && paragraphs[paragraph_end] {
            Some(paragraph_end)
        } else if !is_space(chars[i]) && paragraphs[i + 1] {
            Some(i + 1)
        } else if run.cjk > i {
            Some(runs.at(run.cjk).closers)
        } else if run.western > i {
            let end = runs.at(run.western).closers;
            (end == chars.len() || is_space(chars[end])).then_some(end)
        } else {
            None
        };
        if let Some(end) = end {
            result.insert(end);
            i = end;
        } else {
            i += 1;
        }
    }
    result
}

/// Whether text contains a blank line with only ASCII space, tab or CR between LFs.
pub fn has_paragraph_break(text: &str) -> bool {
    let mut newline = false;
    for ch in text.chars() {
        if ch == '\n' && newline {
            return true;
        }
        if !horizontal(ch) {
            newline = ch == '\n';
        }
    }
    false
}

fn attribution_tail(chars: &[char], end: usize) -> bool {
    let end = if chars
        .get(end)
        .is_some_and(|&ch| ".!?…。！？,，:".contains(ch))
    {
        end + 1
    } else {
        end
    };
    end == chars.len() || is_space(chars[end])
}

fn is_attribution(text: &str) -> bool {
    const TAGS: &[&str] = &[
        "said",
        "asked",
        "replied",
        "whispered",
        "nói",
        "hỏi",
        "đáp",
        "thì thầm",
    ];
    let chars: Vec<_> = text.trim_start_matches(is_space).chars().collect();
    let folded: Vec<_> = chars.iter().copied().map(regex_fold).collect();
    let english_limit = chars
        .iter()
        .position(|&ch| TERMINAL.contains(ch) || ch == '\n')
        .unwrap_or(chars.len());
    let chinese_limit = chars
        .iter()
        .position(|&ch| CJK_TERMINAL.contains(ch) || ch == '\n')
        .unwrap_or(chars.len());
    // Both regex alternatives require at least one prefix character before a tag.
    for i in 1..chars.len() {
        if i <= english_limit && !is_word(chars[i - 1]) {
            for tag in TAGS {
                let end = i + tag.chars().count();
                if end <= chars.len()
                    && folded[i..end].iter().copied().eq(tag.chars())
                    && chars.get(end).is_none_or(|&ch| !is_word(ch))
                    && attribution_tail(&chars, end)
                {
                    return true;
                }
            }
        }
        if i <= chinese_limit && "说問问答道".contains(chars[i]) && attribution_tail(&chars, i + 1)
        {
            return true;
        }
    }
    false
}

/// Target silence duration in milliseconds between two speech parts.
#[allow(clippy::too_many_arguments)]
pub fn pause_target(
    before: &str,
    after: &str,
    paragraph: bool,
    role: &str,
    next_role: &str,
    level: Option<&str>,
    sentence: bool,
) -> u32 {
    let base: i32 = if paragraph {
        750
    } else if role != next_role {
        let attribution = role != "narrator"
            && next_role == "narrator"
            && ([",", "，", ",”", "，”", ",\"", ",»", "，」"]
                .iter()
                .any(|suffix| before.trim_end_matches(is_space).ends_with(suffix))
                || is_attribution(after));
        if attribution { 260 } else { 540 }
    } else if sentence || level.is_some() {
        490
    } else {
        return 0;
    };
    let adjustment = match level {
        Some("shorter") => -180,
        Some("longer") => 250,
        _ => 0,
    };
    (base + adjustment).max(180) as u32
}

/// Speech chunks as `(start, trimmed_end, original_part)`.
///
/// The borrowed part includes trailing whitespace; its end offset excludes it.
/// Punctuation/symbol-only parts are omitted. Each part is at most 280 codepoints.
pub fn speech_parts(text: &str) -> Vec<(usize, usize, &str)> {
    let chars: Vec<_> = text.chars().collect();
    let bytes = offsets(text);
    let last_word_end = chars
        .iter()
        .rposition(|&ch| !is_space(ch))
        .map_or(0, |i| i + 1);
    let mut ends: BTreeSet<_> = reading_breaks(text)
        .into_iter()
        .filter(|&end| end < last_word_end)
        .collect();
    ends.insert(chars.len());
    let mut result = Vec::new();
    let mut start = 0;
    for mut end in ends {
        while end < chars.len() && is_space(chars[end]) {
            end += 1;
        }
        let mut lo = start;
        while lo < end {
            let mut hi = (lo + SPEECH_CHUNK).min(end);
            if hi < end {
                let middle = lo + SPEECH_CHUNK / 2;
                let mut boundary = None;
                for marker in CHUNK_BOUNDARIES {
                    if let Some(byte) = text[bytes[middle]..bytes[hi]].rfind(marker) {
                        let prefix = &text[bytes[middle]..bytes[middle] + byte];
                        boundary = Some(middle + prefix.chars().count() + marker.chars().count());
                        break;
                    }
                }
                if let Some(boundary) = boundary {
                    hi = boundary;
                } else {
                    while hi > middle && matches_char(&MARK, chars[hi]) {
                        hi -= 1;
                    }
                }
            }
            if chars[lo..hi].iter().copied().any(is_alnum) {
                let trimmed_end = chars[lo..hi]
                    .iter()
                    .rposition(|&ch| !is_space(ch))
                    .map_or(lo, |i| lo + i + 1);
                result.push((lo, trimmed_end, &text[bytes[lo]..bytes[hi]]));
            }
            lo = hi;
        }
        start = end;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    // Oracle outputs captured from the live speech/reading.py and the AST of
    // pipeline/backend.py's _chunks/_speech_parts (Python 3.12, Unicode 15.0).
    // Only synthetic samples are used; tests need neither Python nor services.
    fn outcome(text: &str) -> Value {
        let parts = speech_parts(text);
        let bytes = offsets(text);
        for &(lo, end, part) in &parts {
            assert_eq!(
                &text[bytes[lo]..bytes[end]],
                part.trim_end_matches(is_space)
            );
            assert!(part.chars().count() <= SPEECH_CHUNK);
            assert!(part.chars().any(is_alnum));
        }
        json!([reading_breaks(text), has_paragraph_break(text), parts])
    }

    fn digest(values: &impl serde::Serialize) -> String {
        format!("{:x}", Sha256::digest(serde_json::to_vec(values).unwrap()))
    }

    #[test]
    fn punctuation_runs_match_each_alphabet_at_every_offset() {
        const WESTERN_TERMINAL: &str = ".!?…";
        const CLOSERS: &str = "”’»」』）)]\"'";
        let mixed = format!("Đa\u{0301}。!?！…{CLOSERS}\n \t\r\n中{TERMINAL}{CLOSERS}");
        for text in ["", TERMINAL, CLOSERS, &mixed] {
            let chars: Vec<_> = text.chars().collect();
            let runs = PunctuationRuns::new(&chars);
            for i in 0..=chars.len() {
                let expected = |alphabet: &str| {
                    i + chars[i..]
                        .iter()
                        .take_while(|&&ch| alphabet.contains(ch))
                        .count()
                };
                let run = runs.at(i);
                assert_eq!(run.terminal, expected(TERMINAL));
                assert_eq!(run.cjk, expected(CJK_TERMINAL));
                assert_eq!(run.western, expected(WESTERN_TERMINAL));
                assert_eq!(run.closers, expected(CLOSERS));
            }
        }
    }

    #[test]
    fn multilingual_reading_matches_python_fixtures() {
        let fixtures: Vec<Value> = serde_json::from_str(r###"[
  ["",[],false,[]],
  ["★”",[],false,[]],
  ["…?!\n\n***",[3],true,[]],
  ["Xin chào. ★”",[9],false,[[0,9,"Xin chào. "]]],
  ["★\n\nXin chào.\n\n***\n\nTạm biệt!",[1,12,17,28],true,[[3,12,"Xin chào.\n\n"],[19,28,"Tạm biệt!"]]],
  ["“Xin chào ★”",[],false,[[0,12,"“Xin chào ★”"]]],
  ["123. 中文。こんにちは。",[4,8,14],false,[[0,4,"123. "],[5,8,"中文。"],[8,14,"こんにちは。"]]],
  ["A. B? C! D… E",[2,5,8,11],false,[[0,2,"A. "],[3,5,"B? "],[6,8,"C! "],[9,11,"D… "],[12,13,"E"]]],
  ["你好。Hi!Bye. Okay.",[3,10,16],false,[[0,3,"你好。"],[3,10,"Hi!Bye. "],[11,16,"Okay."]]],
  ["“Yes!” Next",[6],false,[[0,6,"“Yes!” "],[7,11,"Next"]]],
  ["A。!?\n\nB",[4],true,[[0,4,"A。!?\n\n"],[6,7,"B"]]],
  ["A。!?B",[2],false,[[0,2,"A。"],[2,5,"!?B"]]],
  ["line\n \t\r\nnext",[4],true,[[0,4,"line\n \t\r\n"],[9,13,"next"]]],
  ["line\n \nnext",[],false,[[0,11,"line\n \nnext"]]],
  ["line\r\rnext",[],false,[[0,10,"line\r\rnext"]]],
  ["A\u001cB.\u001f C",[4],false,[[0,4,"A\u001cB.\u001f "],[6,7,"C"]]],
  ["á. 🪻 Nhật。",[3,11],false,[[0,3,"á. "],[4,11,"🪻 Nhật。"]]],
  ["١٢٣ Ⅳ ½ ²",[],false,[[0,9,"١٢٣ Ⅳ ½ ²"]]],
  ["ͅ",[],false,[]],
  ["العربية؟ نعم۔ हिंदी। বাংলা।",[],false,[[0,27,"العربية؟ نعم۔ हिंदी। বাংলা।"]]],
  ["X?!»）]'\" Next",[8],false,[[0,8,"X?!»）]'\" "],[9,13,"Next"]]],
  ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa★”",[],false,[[0,280,"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]]],
  ["  Hi.  ",[5],false,[[0,5,"  Hi.  "]]],
  ["Hi. \n\n ★",[3],true,[[0,3,"Hi. \n\n "]]]
]"###).unwrap();
        for fixture in fixtures {
            let text = fixture[0].as_str().unwrap();
            assert_eq!(
                outcome(text),
                json!([fixture[1], fixture[2], fixture[3]]),
                "{text:?}"
            );
        }
    }

    #[test]
    fn reading_regex_alternatives_match_python_exhaustively() {
        let alphabet: Vec<_> = "a.?。！…”\n \t\r".chars().collect();
        let mut outcomes = Vec::new();
        for length in 0..=4 {
            for mut code in 0..alphabet.len().pow(length) {
                let text: String = (0..length)
                    .map(|_| {
                        let ch = alphabet[code % alphabet.len()];
                        code /= alphabet.len();
                        ch
                    })
                    .collect();
                outcomes.push(outcome(&text));
            }
        }
        assert_eq!(outcomes.len(), 16_105);
        assert_eq!(
            digest(&outcomes),
            "5fafacd89d6c0c53923a3ae9e79eece3f4ad695e90e0c6f8d2badac97cba9ce3"
        );
    }

    #[test]
    fn long_chunks_and_seeded_multilingual_samples_match_python() {
        let mut samples: Vec<String> = CHUNK_BOUNDARIES
            .iter()
            .map(|marker| format!("{}{marker}{}", "a".repeat(139), "b".repeat(400)))
            .collect();
        samples.extend([
            format!("{}e\u{0301}\u{0302}{}", "a".repeat(279), "b".repeat(300)),
            format!(
                "{}{}{}",
                "a".repeat(140),
                "\u{0301}".repeat(200),
                "b".repeat(100)
            ),
            format!("{}\u{1e4ec}{}", "a".repeat(279), "b".repeat(300)),
            format!("{}\u{10efd}{}", "a".repeat(279), "b".repeat(300)),
            format!("{}½{}", "🪻".repeat(279), "🪻".repeat(300)),
            format!("{}。\n\n{}", "a".repeat(279), " b".repeat(300)),
            "Hi. ★\n\n中文。\u{001c}".repeat(100),
            format!(
                "{}。{}\n{}",
                "a".repeat(139),
                "b".repeat(100),
                "c".repeat(400)
            ),
            format!("{}. {}", "x".repeat(279), "z".repeat(400)),
        ]);
        let alphabet: Vec<_> = "ab .!?…。！？”’»」』）)]\"'\n\r\t\u{001c}\u{00a0}\u{2003}\u{2028}\u{0301}\u{093e}中文日本TiếngViệt١Ⅳ½²🪻।؟、".chars().collect();
        let mut state = 0x12345678_u64;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            state
        };
        for _ in 0..512 {
            let length = next() % 900;
            samples.push(
                (0..length)
                    .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
                    .collect(),
            );
        }
        let outcomes: Vec<_> = samples.iter().map(|text| outcome(text)).collect();
        assert_eq!(outcomes.len(), 532);
        assert_eq!(
            digest(&outcomes),
            "79cae7bdfe9d8f187b22ada0a07f258462c3b1ec030bb2492268573b9ea169fc"
        );
    }

    #[test]
    fn pause_matrix_matches_python() {
        let roles = [
            ("narrator", "narrator"),
            ("a", "a"),
            ("a", "b"),
            ("narrator", "a"),
            ("a", "narrator"),
            ("Narrator", "narrator"),
        ];
        let befores = [
            "Hi",
            "Hi,",
            "Hi，",
            "Hi,” ",
            "Hi，”",
            "Hi,\"",
            "Hi,»",
            "Hi，」",
            "Hi，\"",
            "Hi,\u{001c}",
        ];
        let afters = [
            "He said.",
            "said.",
            " asked?",
            "She ASKED!",
            "Anh nói.",
            "Cô thì thầm,",
            "THÌ THẦM.",
            "Anh THÌ THẦM.",
            "他道。",
            "道。",
            "她说道：",
            "她说道,",
            "她说道 ",
            "a.他道。",
            "a! he said.",
            "he\nsaid.",
            "a\n他道。",
            "He ſaıd.",
            "He SAİD.",
            "He saidx.",
            "He _said.",
            "1said.",
            "½said.",
            "\u{0345}said.",
            "x said\u{0345} ",
            "x replied: ",
            "x said!! ",
            "x asked, next",
            "x whispered\n",
            "x said\u{001c}",
            "they said",
            "他說。",
            "彼が言った。",
            "!!!",
            "She whispered?\u{00a0}Next",
            "X nói.",
        ];
        let levels = [
            None,
            Some(""),
            Some("shorter"),
            Some("longer"),
            Some("SHORTER"),
            Some("unknown"),
        ];
        let mut pauses = Vec::new();
        for (role, next_role) in roles {
            for before in befores {
                for after in afters {
                    for paragraph in [false, true] {
                        for level in levels {
                            for sentence in [false, true] {
                                pauses.push(pause_target(
                                    before, after, paragraph, role, next_role, level, sentence,
                                ));
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(pauses.len(), 51_840);
        assert_eq!(
            digest(&pauses),
            "5638bc32f890204b5f01a1384431e43fd71a526c94e5bd61411a018cd11fc87e"
        );
    }

    #[test]
    fn character_classifications_match_python_for_every_unicode_scalar() {
        let mut hash = Sha256::new();
        for ch in (0..=0x10ffff).filter_map(char::from_u32) {
            hash.update([u8::from(is_alnum(ch)), u8::from(matches_char(&MARK, ch))]);
        }
        assert_eq!(
            format!("{:x}", hash.finalize()),
            "3a191c11d87f3984bb5b34c94acf403ff6b67f778e704b9b3c027d80a5b8c062"
        );
    }
}
