use crate::Failure;

/// Split `text` into lossless UTF-8 chunks of at most `limit` bytes without
/// splitting words, combining character sequences, CRLF pairs, or emoji clusters.
///
/// Concatenating the returned chunks always reproduces `text` byte-for-byte.
/// Returns `Err(Failure::TooLong)` when `limit == 0` or any indivisible unit
/// exceeds `limit` UTF-8 bytes.
pub fn split(text: &str, limit: usize) -> Result<Vec<String>, Failure> {
    if limit == 0 {
        return Err(Failure::TooLong);
    }
    if text.is_empty() {
        return Ok(Vec::new());
    }
    if text.len() <= limit {
        return Ok(vec![text.to_owned()]);
    }

    let mut chunks = Vec::new();
    let mut rest = text;
    while rest.len() > limit {
        let cut = find_cut(rest, limit).ok_or(Failure::TooLong)?;
        debug_assert!(cut > 0 && cut <= limit && rest.is_char_boundary(cut));
        chunks.push(rest[..cut].to_owned());
        rest = &rest[cut..];
    }
    if !rest.is_empty() {
        chunks.push(rest.to_owned());
    }
    Ok(chunks)
}

fn floor_char_boundary(text: &str, mut byte: usize) -> usize {
    byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

fn find_cut(rest: &str, limit: usize) -> Option<usize> {
    let hi = floor_char_boundary(rest, limit);
    if hi == 0 {
        return None;
    }

    let mut best_paragraph = None;
    let mut best_line = None;
    let mut best_after_ws = None;
    let mut best_fallback = None;

    for (idx, ch) in rest[..hi].char_indices() {
        let pos = idx + ch.len_utf8();
        if !can_split_at(rest, pos) {
            continue;
        }
        let next = rest[pos..].chars().next()?;

        if is_paragraph_end(&rest[..pos]) {
            best_paragraph = Some(pos);
        }
        if ch == '\n' || ch == '\r' {
            best_line = Some(pos);
        }
        if is_breaking_space(ch) && !is_breaking_space(next) {
            best_after_ws = Some(pos);
        }
        if is_breaking_space(ch)
            || is_breaking_space(next)
            || (is_cjk_clause_punct(ch) && !is_closer(next))
        {
            best_fallback = Some(pos);
        }
    }

    if best_paragraph.is_some() {
        return best_paragraph;
    }
    if best_line.is_some() {
        return best_line;
    }
    if let Some(pos) = find_sentence_cut(rest, hi) {
        return Some(pos);
    }
    best_after_ws.or(best_fallback)
}

fn find_sentence_cut(rest: &str, hi: usize) -> Option<usize> {
    let mut best = None;
    let mut i = 0;

    while i < hi {
        let ch = rest[i..].chars().next()?;
        let next_i = i + ch.len_utf8();
        let is_cjk = is_cjk_sentence_term(ch);
        if !is_cjk && !is_other_sentence_term(ch) {
            i = next_i;
            continue;
        }

        let mut end = next_i;
        let mut saw_cjk = is_cjk;
        while let Some(c) = rest[end..].chars().next() {
            if is_cjk_sentence_term(c) {
                saw_cjk = true;
                end += c.len_utf8();
            } else if is_other_sentence_term(c) {
                end += c.len_utf8();
            } else {
                break;
            }
        }
        while let Some(c) = rest[end..].chars().next() {
            if is_closer(c) {
                end += c.len_utf8();
            } else {
                break;
            }
        }

        if end > hi {
            break;
        }

        let followed_by_space = rest[end..].chars().next().is_some_and(is_breaking_space);
        if followed_by_space {
            let mut cur = end;
            let mut best_ws = None;
            while let Some(c) = rest[cur..].chars().next() {
                if !is_breaking_space(c) {
                    break;
                }
                let after = cur + c.len_utf8();
                if after > hi {
                    break;
                }
                cur = after;
                if can_split_at(rest, cur) {
                    best_ws = Some(cur);
                }
            }
            if let Some(pos) = best_ws {
                best = Some(pos);
            } else if can_split_at(rest, end) {
                best = Some(end);
            }
            i = cur;
        } else if saw_cjk && can_split_at(rest, end) {
            best = Some(end);
            i = end;
        } else {
            i = end;
        }
    }

    best
}

fn is_paragraph_end(prefix: &str) -> bool {
    prefix.ends_with("\n\n") || prefix.ends_with("\r\n\r\n") || prefix.ends_with("\r\r")
}

fn can_split_at(rest: &str, pos: usize) -> bool {
    if pos == 0 || pos >= rest.len() || !rest.is_char_boundary(pos) {
        return false;
    }
    let Some(prev) = rest[..pos].chars().next_back() else {
        return false;
    };
    let Some(next) = rest[pos..].chars().next() else {
        return false;
    };
    if prev == '\r' && next == '\n' {
        return false;
    }
    if is_combining_or_extend(next) || is_sticky_prev(prev) {
        return false;
    }
    if is_regional_indicator(prev) && is_regional_indicator(next) {
        return false;
    }
    true
}

fn is_breaking_space(ch: char) -> bool {
    ch.is_whitespace() && !matches!(ch, '\u{00A0}' | '\u{2007}' | '\u{202F}' | '\u{FEFF}')
}

fn is_cjk_sentence_term(ch: char) -> bool {
    matches!(ch, '。' | '！' | '？')
}

fn is_other_sentence_term(ch: char) -> bool {
    matches!(ch, '.' | '!' | '?' | '…')
}

fn is_cjk_clause_punct(ch: char) -> bool {
    matches!(ch, '、' | '，' | '；' | '：')
}

fn is_closer(ch: char) -> bool {
    matches!(
        ch,
        '"' | '\'' | '”' | '’' | ')' | ']' | '}' | '»' | '」' | '』' | '】' | '）' | '》' | '〕'
    )
}

fn is_sticky_prev(ch: char) -> bool {
    matches!(ch, '\u{200D}' | '\u{2060}')
}

fn is_regional_indicator(ch: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&ch)
}

fn is_combining_or_extend(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED
            | 0x0E31
            | 0x0E34..=0x0E3A
            | 0x0E47..=0x0E4E
            | 0x0EB1
            | 0x0EB4..=0x0EBC
            | 0x0EC8..=0x0ECD
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200C..=0x200D
            | 0x2060
            | 0x20D0..=0x20FF
            | 0x302A..=0x302F
            | 0x3099..=0x309A
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xFEFF
            | 0x1F3FB..=0x1F3FF
            | 0xE0100..=0xE01EF
    )
}
