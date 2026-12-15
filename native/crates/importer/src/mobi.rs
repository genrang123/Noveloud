//! Unencrypted MOBI 6 text, including the legacy part of dual-format books.
use crate::{MAX_DOC_BYTES, ParsedBook, epub};
use anyhow::{Context, Result, bail, ensure};
use encoding_rs::{UTF_8, WINDOWS_1252};

fn word(b: &[u8], pos: usize) -> usize {
    u16::from_be_bytes([b[pos], b[pos + 1]]) as usize
}
fn long(b: &[u8], pos: usize) -> usize {
    (word(b, pos) << 16) | word(b, pos + 2)
}

// Trailer lengths are base-128 numbers read backwards, including the length itself.
fn payload(mut raw: &[u8], flags: usize) -> Result<&[u8]> {
    for _ in 0..(flags >> 1).count_ones() {
        let mut length = 0;
        let mut used = 0;
        for (i, &v) in raw.iter().rev().take(4).enumerate() {
            length |= ((v & 127) as usize) << (7 * i);
            if v & 128 != 0 {
                used = i + 1;
                break;
            }
        }
        ensure!(
            used > 0 && (used..=raw.len()).contains(&length),
            "Invalid MOBI trailer"
        );
        raw = &raw[..raw.len() - length];
    }
    if flags & 1 != 0 {
        let overlap = 1 + (raw.last().context("Missing MOBI overlap")? & 3) as usize;
        ensure!(raw.len() >= overlap, "Invalid MOBI overlap");
        raw = &raw[..raw.len() - overlap];
    }
    Ok(raw)
}

fn palmdoc(raw: &[u8], out: &mut Vec<u8>, limit: usize) -> Result<()> {
    let start = out.len();
    let mut bytes = raw.iter().copied();
    while let Some(v) = bytes.next() {
        match v {
            1..=8 => {
                ensure!(bytes.len() >= v as usize, "Truncated PalmDOC literal");
                out.extend(bytes.by_ref().take(v as usize));
            }
            0..=127 => out.push(v),
            128..=191 => {
                let pair = (((v & 63) as usize) << 8)
                    | bytes.next().context("Truncated PalmDOC pair")? as usize;
                let distance = pair >> 3;
                ensure!(
                    distance != 0 && distance <= out.len() - start,
                    "Invalid PalmDOC distance"
                );
                for _ in 0..3 + (pair & 7) {
                    out.push(out[out.len() - distance]);
                }
            }
            _ => out.extend([b' ', v ^ 128]),
        }
        ensure!(out.len() - start <= limit, "Oversized PalmDOC record");
    }
    Ok(())
}

pub(super) fn parse(data: &[u8]) -> Result<ParsedBook> {
    ensure!(
        data.len() >= 78 && &data[60..68] == b"BOOKMOBI" && long(data, 72) == 0,
        "Invalid MOBI database"
    );
    let n = word(data, 76);
    let table_end = 78 + n * 8;
    ensure!(n >= 2 && table_end <= data.len(), "Invalid MOBI directory");
    let mut offsets: Vec<_> = (0..n).map(|i| long(data, 78 + i * 8)).collect();
    offsets.push(data.len());
    ensure!(
        offsets[0] >= table_end && offsets.windows(2).all(|w| w[0] < w[1]),
        "Invalid MOBI record offsets"
    );
    let record = |i: usize| &data[offsets[i]..offsets[i + 1]];
    let h = record(0);
    ensure!(
        h.len() >= 112 && &h[16..20] == b"MOBI",
        "Truncated MOBI header"
    );
    let header_len = long(h, 20);
    ensure!(
        (96..=h.len() - 16).contains(&header_len) && long(h, 36) == 6 && long(h, 24) == 2,
        "Expected a MOBI 6 book"
    );
    ensure!(
        word(h, 12) == 0
            && (header_len < 160 || (matches!(long(h, 168), 0 | 0xffff_ffff) && long(h, 172) == 0)),
        "Encrypted MOBI"
    );
    let encoding = match long(h, 28) {
        65001 => UTF_8,
        1252 => WINDOWS_1252,
        _ => bail!("Unsupported MOBI encoding"),
    };
    let decode = |b| {
        encoding
            .decode_without_bom_handling_and_without_replacement(b)
            .context("Invalid MOBI text encoding")
    };
    let count = word(h, 8);
    let size = long(h, 4);
    let block = word(h, 10);
    ensure!(
        (1..n).contains(&count)
            && (1..=4096).contains(&block)
            && (1..=MAX_DOC_BYTES.min(block * count)).contains(&size),
        "Invalid MOBI text size"
    );
    let flags = if header_len >= 228 { word(h, 242) } else { 0 };
    let mut text = Vec::with_capacity(size);
    for i in 1..=count {
        let bytes = payload(record(i), flags)?;
        let limit = block.min(size - text.len());
        ensure!(!bytes.is_empty(), "Empty MOBI text record");
        match word(h, 0) {
            1 => {
                ensure!(bytes.len() <= limit, "Oversized MOBI record");
                text.extend_from_slice(bytes);
            }
            2 => palmdoc(bytes, &mut text, limit)?,
            _ => bail!("Unsupported MOBI compression"),
        }
    }
    ensure!(
        text.len() == size && !text.contains(&0),
        "Invalid MOBI text length or content"
    );
    let html = decode(&text)?;
    ensure!(
        html.matches('<').take(500_001).count() <= 500_000,
        "Too many MOBI tags"
    );
    let mut book = epub::standalone_text(&html, true)?;
    let (pos, len) = (long(h, 84), long(h, 88));
    if len != 0 {
        ensure!(pos >= 16 + header_len && len <= 4096, "Invalid MOBI title");
        let title = decode(h.get(pos..pos + len).context("Truncated MOBI title")?)?;
        if !title.trim().is_empty() && !title.contains('\0') {
            book.title = Some(title.trim().to_owned());
        }
    }
    Ok(book)
}
