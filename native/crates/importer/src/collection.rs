//! A ZIP of chapters or an image-only ZIP/CBZ represents one book. No member is extracted to disk.
use crate::{
    IMAGE_EXTENSIONS, ImportControl, ParsedBook, documents, split_txt, txt, zip::ZipArchive,
};
use anyhow::{Context, Result, ensure};
use std::{cmp::Ordering, path::Path};

/// Compare decimal runs by magnitude without converting them to bounded machine integers.
pub fn reading_order(left: &str, right: &str) -> Ordering {
    let (mut a, mut b) = (left.as_bytes(), right.as_bytes());
    while let (Some(x), Some(y)) = (a.first(), b.first()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let n = a.iter().take_while(|c| c.is_ascii_digit()).count();
            let m = b.iter().take_while(|c| c.is_ascii_digit()).count();
            let trim = |s: &[u8]| s.iter().take_while(|&&c| c == b'0').count();
            let l = &a[trim(&a[..n])..n];
            let r = &b[trim(&b[..m])..m];
            let order = l.len().cmp(&r.len()).then_with(|| l.cmp(r));
            if order != Ordering::Equal {
                return order;
            }
            a = &a[n..];
            b = &b[m..];
        } else {
            let order = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
            if order != Ordering::Equal {
                return order;
            }
            a = &a[1..];
            b = &b[1..];
        }
    }
    a.len().cmp(&b.len()).then_with(|| left.cmp(right))
}

pub(super) fn read(
    path: &Path,
    language: Option<&str>,
    control: &ImportControl<'_>,
) -> Result<ParsedBook> {
    const MAX: usize = 256 * 1024 * 1024;
    let mut archive = ZipArchive::open(path, MAX as u64)?;
    let comic = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cbz"));
    let mut entries = Vec::new();
    let mut image_count = 0;
    let mut remaining = MAX as u64;
    for entry in archive.members.values() {
        let name = &entry.name;
        ensure!(
            entry.flags & 1 == 0
                && name.len() <= 1024
                && !name.contains(':')
                && !name.chars().any(char::is_control),
            "Invalid or encrypted ZIP member"
        );
        if name
            .split('/')
            .any(|s| s.starts_with('.') || s == "__MACOSX")
        {
            continue;
        }
        let ext = Path::new(name)
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
            image_count += 1;
        } else if comic && matches!(ext.as_str(), "xml" | "json" | "txt") {
            continue;
        } else {
            ensure!(
                !comic
                    && matches!(
                        ext.as_str(),
                        "txt" | "rtf" | "html" | "htm" | "xhtml" | "fb2"
                    ),
                "Unsupported ZIP member: {name}"
            );
        }
        ensure!(
            entry.uncompressed_size <= crate::MAX_DOC_BYTES as u64,
            "ZIP chapter too large"
        );
        remaining = remaining
            .checked_sub(entry.uncompressed_size)
            .context("Expanded ZIP exceeds 256 MiB")?;
        entries.push((entry.clone(), ext));
    }
    let count = entries.len();
    ensure!(
        (1..=1000).contains(&count),
        "Expected 1–1000 chapters or images"
    );
    ensure!(
        image_count == 0 || image_count == count,
        "Separate text and images into different ZIP files / Tách chữ và ảnh thành hai tệp ZIP"
    );
    entries.sort_by(|a, b| reading_order(&a.0.name, &b.0.name));
    #[cfg(windows)]
    let reader = if image_count > 0 {
        Some(crate::ocr::Reader::new(
            language.context("Select an OCR language")?,
        )?)
    } else {
        None
    };
    #[cfg(not(windows))]
    ensure!(image_count == 0, "Windows OCR required");
    let mut text = String::new();
    let mut chapters = Vec::new();
    let mut total = 0usize;
    for (i, (entry, ext)) in entries.into_iter().enumerate() {
        (control.checkpoint)(i + 1, count)?;
        let bytes = archive.read_member(&entry, crate::MAX_DOC_BYTES)?;
        #[cfg(windows)]
        if let Some(ocr) = &reader {
            let value = ocr.image(
                bytes,
                &ImportControl {
                    ocr_pdf: false,
                    checkpoint: &|_, _| (control.checkpoint)(i + 1, count),
                },
            )?;
            text.push_str(&value);
            ensure!(text.len() <= 32 * 1024 * 1024, "OCR text exceeds 32 MiB");
            continue;
        }
        let mut parts = if ext == "txt" {
            split_txt(&txt::decode_text_bytes(&bytes, None)?)?
        } else {
            documents::parse_bytes(&bytes, &ext)?.chapters
        };
        if let [part] = parts.as_mut_slice()
            && part.title == "Full Text"
        {
            part.title = Path::new(&entry.name)
                .file_stem()
                .context("Missing chapter filename")?
                .to_string_lossy()
                .into_owned();
        }
        for part in parts {
            total += part.text.len();
            ensure!(
                chapters.len() < 10_000 && total <= 64 * 1024 * 1024,
                "Excessive ZIP text or chapter count"
            );
            chapters.push(part);
        }
    }
    if image_count > 0 {
        ensure!(
            !text.trim().is_empty(),
            "Windows OCR found no text / Không tìm thấy chữ trong ảnh"
        );
        chapters = split_txt(&text)?;
    }
    Ok(ParsedBook {
        author: None,
        title: None,
        source_language: language.map(str::to_owned),
        cover: None,
        chapters,
    })
}
