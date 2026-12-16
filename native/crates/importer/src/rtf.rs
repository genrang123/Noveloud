//! Bounded extraction of the visible body of an RTF 1 document. No field evaluation or OLE.
use crate::{ParsedBook, split_txt};
use anyhow::{Context, Result, bail, ensure};
use encoding_rs::{Encoding, WINDOWS_1252};

#[derive(Clone, Copy)]
struct Group {
    skip: bool,
    hidden: bool,
    fallback: usize,
    encoding: &'static Encoding,
}

#[derive(Default)]
struct Body {
    // Keep UTF-16 units together across consecutive signed RTF unicode escapes.
    units: Vec<u16>,
    bytes: Vec<u8>,
    ignore: usize,
}
impl Body {
    fn flush(&mut self, group: Group) -> Result<()> {
        if !self.bytes.is_empty() {
            let decoded = group
                .encoding
                .decode_without_bom_handling_and_without_replacement(&self.bytes)
                .context("Invalid RTF code page sequence")?;
            self.units.extend(decoded.encode_utf16());
            self.bytes.clear();
        }
        Ok(())
    }
    fn byte(&mut self, c: u8, group: Group) {
        if self.ignore > 0 {
            self.ignore -= 1;
        } else if !group.skip && !group.hidden {
            self.bytes.push(c);
        }
    }
}

pub(super) fn parse(data: &[u8]) -> Result<ParsedBook> {
    ensure!(data.starts_with(br"{\rtf1"), "Expected RTF 1 document");
    let mut group = Group {
        skip: false,
        hidden: false,
        fallback: 1,
        encoding: WINDOWS_1252,
    };
    let mut stack = Vec::new();
    let mut body = Body::default();
    let mut pos = 0;
    while pos < data.len() {
        let c = data[pos];
        pos += 1;
        match c {
            b'{' | b'}' => {
                body.flush(group)?;
                body.ignore = 0;
                if c == b'{' {
                    ensure!(stack.len() < 128, "Excessive RTF group depth");
                    stack.push(group);
                } else {
                    group = stack.pop().context("Unmatched RTF brace")?;
                    if stack.is_empty() {
                        ensure!(
                            data[pos..]
                                .iter()
                                .all(|c| c.is_ascii_whitespace() || *c == 0),
                            "Trailing RTF content"
                        );
                        break;
                    }
                }
            }
            b'\r' | b'\n' => (),
            b'\\' => {
                let next = *data.get(pos).context("Truncated RTF escape")?;
                pos += 1;
                match next {
                    b'\\' | b'{' | b'}' => body.byte(next, group),
                    b'\'' => {
                        let pair = data.get(pos..pos + 2).context("Truncated RTF hex byte")?;
                        ensure!(
                            pair.iter().all(u8::is_ascii_hexdigit),
                            "Invalid RTF hex byte"
                        );
                        body.byte(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?, group);
                        pos += 2;
                    }
                    b'*' => {
                        body.flush(group)?;
                        group.skip = true;
                    }
                    b'~' => body.byte(b' ', group),
                    b'_' => body.byte(b'-', group),
                    b'\r' | b'\n' => body.byte(b'\n', group),
                    b if b.is_ascii_alphabetic() => {
                        let start = pos - 1;
                        while data.get(pos).is_some_and(u8::is_ascii_alphabetic) {
                            pos += 1;
                        }
                        ensure!(pos - start <= 32, "Invalid RTF keyword");
                        let key = std::str::from_utf8(&data[start..pos])?;
                        let start = pos;
                        if data.get(pos) == Some(&b'-') {
                            pos += 1;
                        }
                        while data.get(pos).is_some_and(u8::is_ascii_digit) {
                            pos += 1;
                        }
                        let num = if pos == start {
                            None
                        } else {
                            Some(std::str::from_utf8(&data[start..pos])?.parse::<i32>()?)
                        };
                        if data.get(pos) == Some(&b' ') {
                            pos += 1;
                        }
                        if key == "bin" {
                            let len = usize::try_from(num.context("Missing binary length")?)?;
                            ensure!(len <= data.len() - pos, "Truncated RTF binary");
                            pos += len;
                            body.ignore = body.ignore.saturating_sub(1);
                            continue;
                        }
                        if group.skip {
                            continue;
                        }
                        body.flush(group)?;
                        if body.ignore > 0 && key != "u" {
                            body.ignore -= 1;
                            continue;
                        }
                        match key {
                            "fonttbl" | "colortbl" | "stylesheet" | "info" | "filetbl"
                            | "listtable" | "listoverridetable" | "rsidtbl" | "revtbl"
                            | "generator" | "xmlnstbl" | "header" | "headerl" | "headerr"
                            | "headerf" | "footer" | "footerl" | "footerr" | "footerf" | "pict"
                            | "object" | "shp" | "fldinst" | "footnote" | "annotation"
                            | "datastore" | "themedata" | "nonshppict" | "shppict" | "pntext"
                            | "listtext" => group.skip = true,
                            "v" | "deleted" => group.hidden = num != Some(0),
                            "plain" => group.hidden = false,
                            "ansicpg" => {
                                let cp = num.context("Missing RTF code page")?;
                                group.encoding = match cp {
                                    65001 => encoding_rs::UTF_8,
                                    1250..=1258 => {
                                        Encoding::for_label(format!("windows-{cp}").as_bytes())
                                            .context("Unknown Windows code page")?
                                    }
                                    _ => bail!("Unsupported RTF code page {cp}"),
                                };
                            }
                            "mac" | "pc" | "pca" => bail!("Unsupported RTF encoding"),
                            "uc" => {
                                group.fallback =
                                    usize::try_from(num.context("Missing RTF fallback length")?)?;
                                ensure!(group.fallback <= 32, "Invalid RTF fallback length");
                            }
                            "u" => {
                                let n = num.context("Missing unicode value")?;
                                ensure!((-32768..=65535).contains(&n), "Invalid unicode unit");
                                if !group.hidden {
                                    body.units.push(n as u16);
                                }
                                body.ignore = group.fallback;
                            }
                            _ if group.hidden => (),
                            _ => {
                                let value = match key {
                                    "par" | "page" | "line" | "sect" | "row" => '\n',
                                    "tab" | "cell" => '\t',
                                    "emdash" => '—',
                                    "endash" => '–',
                                    "bullet" => '•',
                                    "lquote" => '‘',
                                    "rquote" => '’',
                                    "ldblquote" => '“',
                                    "rdblquote" => '”',
                                    _ => continue,
                                };
                                body.units.push(value as u16);
                            }
                        }
                    }
                    _ => body.ignore = body.ignore.saturating_sub(1),
                }
            }
            _ => body.byte(c, group),
        }
    }
    ensure!(stack.is_empty(), "Unclosed RTF group");
    let text = String::from_utf16(&body.units)?;
    ensure!(!text.contains('\0'), "Unexpected binary RTF data");
    Ok(ParsedBook {
        author: None,
        title: None,
        chapters: split_txt(&text)?,
        cover: None,
        source_language: None,
    })
}

#[test]
fn visible_rtf_text_preserves_unicode_and_skips_destinations() -> Result<()> {
    let doc=parse(br"{\rtf1\ansi\ansicpg1252{\fonttbl{\f0 Arial;}}{\info Hidden}\uc1 Chapter 1\par \u272?\u232?n {\b bi\u7875?n} \'e9 \u-10180?\u-8438?{\*\private Hidden}{\pict\bin3 {}}} \{1\}\par Chapter 2\par {\field{\*\fldinst HYPERLINK hidden}{\fldrslt Visible}}}")?;
    assert_eq!(doc.chapters.len(), 2);
    assert_eq!(doc.chapters[0].text, "Chapter 1\nĐèn biển é 🌊 {1}");
    assert_eq!(doc.chapters[1].text, "Chapter 2\nVisible");
    for bad in [
        r"{\rtf1 broken",
        r"{\rtf1\bin300 a}",
        r"{\rtf1\u-1?\u-10180?}",
        r"{\rtf1\ansicpg932 Hello}",
        r"{\rtf1 \'fg}",
        r"not rtf",
    ] {
        assert!(parse(bad.as_bytes()).is_err());
    }
    Ok(())
}
