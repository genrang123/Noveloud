//! Strict text decoding (BOM-aware UTF-8/16/32 and explicit encodings) and chapter splitting.

use crate::DraftChapter;
use anyhow::{Context, Result, bail};
use encoding_rs::Encoding;
use regex::Regex;
use std::borrow::Cow;
use std::sync::LazyLock;

const MAX_HEADING_LENGTH: usize = 100;

static WHITESPACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[ \t\r\n]+").expect("valid whitespace regex"));

static EN_DIGIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:chapter|part|book)\s+(?:[0-9]{1,5}|[IVXLCDM]{1,10})(?:(?P<sep>\s*[:\-–—.·]\s*)|\s+|$)(?P<rest>.*)$",
    )
    .expect("valid EN digit regex")
});

static EN_WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    let num_word = concat!(
        r"(?:one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve|thirteen|",
        r"fourteen|fifteen|sixteen|seventeen|eighteen|nineteen|twenty|thirty|forty|",
        r"fifty|sixty|seventy|eighty|ninety)(?:[\s-]+(?:one|two|three|four|five|six|seven|eight|nine))?"
    );
    Regex::new(&format!(
        r"(?i)^(?:chapter|part|book)\s+{num_word}(?:\s*[:\-–—.·]\s*.*)?$"
    ))
    .expect("valid EN word regex")
});

static EN_NAMED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:prologue|epilogue|preface|foreword|afterword|interlude|introduction)(?:\s*[:\-–—]\s*.*)?$",
    )
    .expect("valid EN named regex")
});

static VI_DIGIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:chương|hồi|quyển|phần|tập|tiết)\s+(?:thứ\s+)?(?:[0-9]{1,5}|[IVXLCDM]{1,10})(?:(?P<sep>\s*[:\-–—.·]\s*)|\s+|$)(?P<rest>.*)$",
    )
    .expect("valid VI digit regex")
});

static VI_WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    let vi_num = concat!(
        r"(?:một|mốt|hai|ba|bốn|tư|năm|lăm|sáu|bảy|tám|chín|mười|mươi|linh|lẻ|trăm|",
        r"nghìn|ngàn|nhất|nhì)"
    );
    Regex::new(&format!(
        r"(?i)^(?:chương|hồi|quyển|phần|tập|tiết)\s+(?:thứ\s+)?{vi_num}(?:\s+{vi_num}){{0,4}}(?:\s*[:\-–—.·]\s*.*)?$"
    ))
    .expect("valid VI word regex")
});

static VI_NAMED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:lời tựa|lời nói đầu|mở đầu|dẫn nhập|vĩ thanh|lời kết|ngoại truyện|phiên ngoại|phụ lục)(?:\s*[:\-–—]\s*.*)?$",
    )
    .expect("valid VI named regex")
});

static ZH_NUM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^第[0-9零〇一二两三四五六七八九十百千万壹贰叁肆伍陆柒捌玖拾佰仟]{1,12}[章回节節卷部篇集幕话話](?:(?:\s+|[:：、\-–—.·]\s*|[(（\[【]).*)?$",
    )
    .expect("valid ZH num regex")
});

static ZH_NAMED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(?:序章|序言|前言|楔子|引子|尾声|尾聲|后记|後記|番外|终章|終章|外传|外傳)(?:(?:\s+|[:：、\-–—.·]\s*|[(（\[【]).*)?|序(?:\s*[:：]\s*.*)?)$",
    )
    .expect("valid ZH named regex")
});

const QUOTE_STARTERS: &[char] = &[
    '"', '\'', '“', '”', '‘', '’', '「', '『', '《', '—', '–', '-', '*', '•',
];
const SENTENCE_ENDINGS: &[char] = &['.', '。', ',', '，', ';', '；'];

pub fn decode_text_bytes(raw: &[u8], encoding: Option<&str>) -> Result<String> {
    if let Some(enc_name) = encoding {
        let cleaned = enc_name.trim();
        if cleaned.is_empty() {
            bail!("Encoding cannot be empty");
        }
        return decode_explicit_encoding(raw, cleaned);
    }

    if raw.starts_with(&[0xFF, 0xFE, 0x00, 0x00]) {
        return decode_utf32(&raw[4..], true);
    }
    if raw.starts_with(&[0x00, 0x00, 0xFE, 0xFF]) {
        return decode_utf32(&raw[4..], false);
    }
    if let Some(rest) = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        let text =
            std::str::from_utf8(rest).context("Failed to decode TXT strictly as utf-8-sig")?;
        return Ok(text.to_owned());
    }
    if let Some(rest) = raw.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(rest, true);
    }
    if let Some(rest) = raw.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest, false);
    }

    let text = std::str::from_utf8(raw).context("Failed to decode TXT strictly as utf-8")?;
    Ok(text.to_owned())
}

fn decode_explicit_encoding(raw: &[u8], encoding_name: &str) -> Result<String> {
    let lower = encoding_name.to_ascii_lowercase().replace('_', "-");
    match lower.as_str() {
        "utf-8" | "utf8" => {
            let s = std::str::from_utf8(raw)
                .with_context(|| format!("Failed to decode TXT with encoding {encoding_name:?}"))?;
            Ok(s.to_owned())
        }
        "utf-8-sig" => {
            let rest = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
            let s = std::str::from_utf8(rest)
                .with_context(|| format!("Failed to decode TXT with encoding {encoding_name:?}"))?;
            Ok(s.to_owned())
        }
        "utf-16-le" | "utf16le" => decode_utf16(raw, true),
        "utf-16-be" | "utf16be" => decode_utf16(raw, false),
        "utf-16" | "utf16" => {
            if let Some(rest) = raw.strip_prefix(&[0xFF, 0xFE]) {
                decode_utf16(rest, true)
            } else if let Some(rest) = raw.strip_prefix(&[0xFE, 0xFF]) {
                decode_utf16(rest, false)
            } else {
                decode_utf16(raw, cfg!(target_endian = "little"))
            }
        }
        "utf-32-le" | "utf32le" => decode_utf32(raw, true),
        "utf-32-be" | "utf32be" => decode_utf32(raw, false),
        "utf-32" | "utf32" => {
            if let Some(rest) = raw.strip_prefix(&[0xFF, 0xFE, 0x00, 0x00]) {
                decode_utf32(rest, true)
            } else if let Some(rest) = raw.strip_prefix(&[0x00, 0x00, 0xFE, 0xFF]) {
                decode_utf32(rest, false)
            } else {
                decode_utf32(raw, cfg!(target_endian = "little"))
            }
        }
        _ => {
            let enc = Encoding::for_label(lower.as_bytes())
                .with_context(|| format!("Failed to decode TXT with encoding {encoding_name:?}"))?;
            let (decoded, _, had_errors) = enc.decode(raw);
            if had_errors {
                bail!("Failed to decode TXT with encoding {encoding_name:?}");
            }
            Ok(decoded.into_owned())
        }
    }
}

pub fn decode_utf16(bytes: &[u8], little_endian: bool) -> Result<String> {
    if !bytes.len().is_multiple_of(2) {
        bail!("Invalid UTF-16 byte length");
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&chunk| {
            if little_endian {
                u16::from_le_bytes(chunk)
            } else {
                u16::from_be_bytes(chunk)
            }
        })
        .collect();
    String::from_utf16(&units).context("Invalid UTF-16 sequence")
}

pub fn decode_utf32(bytes: &[u8], little_endian: bool) -> Result<String> {
    if !bytes.len().is_multiple_of(4) {
        bail!("Invalid UTF-32 byte length");
    }
    let mut out = String::with_capacity(bytes.len() / 4);
    for &chunk in bytes.as_chunks::<4>().0 {
        let code = if little_endian {
            u32::from_le_bytes(chunk)
        } else {
            u32::from_be_bytes(chunk)
        };
        let ch = char::from_u32(code).context("Invalid UTF-32 scalar value")?;
        out.push(ch);
    }
    Ok(out)
}

pub fn collapse_whitespace(input: &str) -> Cow<'_, str> {
    if matches!(input, "\n" | "\r" | "\t") {
        return Cow::Borrowed(" ");
    }

    // A single ASCII space is already normalized. Keep the checks in sync with WHITESPACE_RE.
    let bytes = input.as_bytes();
    if input.contains("  ")
        || bytes.contains(&b'\n')
        || bytes.contains(&b'\r')
        || bytes.contains(&b'\t')
    {
        WHITESPACE_RE.replace_all(input, " ")
    } else {
        Cow::Borrowed(input)
    }
}

#[test]
fn collapse_whitespace_borrows_normalized_text_and_single_separators() {
    for input in ["", " ", " Một hai 三 ", "a\u{a0} \u{3000}b\x0b\x0c"] {
        assert!(matches!(collapse_whitespace(input), Cow::Borrowed(s) if s == input));
    }
    for input in ["\n", "\r", "\t"] {
        assert!(matches!(collapse_whitespace(input), Cow::Borrowed(" ")));
    }
}

#[test]
fn collapse_whitespace_only_replaces_ascii_space_tab_cr_and_lf_runs() {
    for (input, expected) in [
        ("  ", " "),
        ("a\tb", "a b"),
        ("a\rb", "a b"),
        ("a\nb", "a b"),
        ("\t Một  hai \r\n三 \t", " Một hai 三 "),
        ("\u{a0}  \u{3000}\t\x0b\x0c", "\u{a0} \u{3000} \x0b\x0c"),
    ] {
        assert_eq!(collapse_whitespace(input), expected, "{input:?}");
    }
}

pub fn split_txt(text: &str) -> Result<Vec<DraftChapter>> {
    let stripped = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let normalized = stripped.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.trim().is_empty() {
        bail!("Story text is empty");
    }

    let lines: Vec<&str> = normalized.split('\n').collect();
    let heading_indices: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| is_chapter_heading(line).then_some(idx))
        .collect();

    if heading_indices.is_empty() {
        return Ok(vec![DraftChapter {
            title: "Full Text".to_owned(),
            text: normalized.trim_matches('\n').to_owned(),
            included: true,
        }]);
    }

    let mut chapters = Vec::new();
    let first_heading = heading_indices[0];
    if first_heading > 0 {
        let front_text = lines[..first_heading].join("\n");
        let front_trimmed = front_text.trim_matches('\n');
        if !front_trimmed.trim().is_empty() {
            chapters.push(DraftChapter {
                title: "Front Matter".to_owned(),
                text: front_trimmed.to_owned(),
                included: true,
            });
        }
    }

    for (pos, &start_idx) in heading_indices.iter().enumerate() {
        let end_idx = heading_indices.get(pos + 1).copied().unwrap_or(lines.len());
        let title = collapse_whitespace(lines[start_idx]).trim().to_owned();
        let chunk = lines[start_idx..end_idx].join("\n");
        let chunk_trimmed = chunk.trim_matches('\n').to_owned();
        chapters.push(DraftChapter {
            title,
            text: chunk_trimmed,
            included: true,
        });
    }

    Ok(chapters)
}

fn is_chapter_heading(raw_line: &str) -> bool {
    let line = raw_line.trim();
    if line.is_empty() || line.chars().count() > MAX_HEADING_LENGTH {
        return false;
    }
    if let Some(first) = line.chars().next()
        && QUOTE_STARTERS.contains(&first)
    {
        return false;
    }

    for re in [&*EN_DIGIT_RE, &*VI_DIGIT_RE] {
        if let Some(caps) = re.captures(line) {
            let sep = caps.name("sep").map(|m| m.as_str()).unwrap_or("");
            let rest = caps.name("rest").map(|m| m.as_str().trim()).unwrap_or("");
            if rest.is_empty() {
                return !line.ends_with([',', '，', ';', '；', '。']);
            }
            if rest.ends_with([',', '，', ';', '；', '。']) {
                return false;
            }
            if sep.is_empty()
                && (rest.chars().next().is_some_and(char::is_lowercase) || rest.ends_with('.'))
            {
                return false;
            }
            return true;
        }
    }

    for re in [
        &*EN_WORD_RE,
        &*EN_NAMED_RE,
        &*VI_WORD_RE,
        &*VI_NAMED_RE,
        &*ZH_NUM_RE,
        &*ZH_NAMED_RE,
    ] {
        if re.is_match(line) {
            return !line.ends_with(SENTENCE_ENDINGS);
        }
    }

    false
}
