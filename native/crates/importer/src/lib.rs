//! Book importing (EPUB, text PDF, TXT) and v12 StoryAudiobook project creation.
//!
//! # Overview
//!
//! `reader-importer` parses EPUB (spine order, NCX/EPUB3 navigation titles, DC title/language,
//! and JPEG/PNG cover discovery), text-layer PDF, and BOM-aware TXT files under strict size
//! and complexity budgets, and creates v12-compatible SQLite projects via atomic staging.
//!
//! # Primary Entrypoints
//!
//! - [`import_book`]: Parse a book and atomically create a new v12 project under `library`
//!   (preserving `source/original.<ext>`, SQLite `project.db`, `.project-runs/catalog.sqlite3`,
//!   and `.project.lock`), refusing to overwrite any existing destination and leaving existing
//!   books untouched.
//! - [`import_book_with_options`]: Same atomic creation with optional title, auto-detected EPUB
//!   source language, or explicit project directory name.
//! - [`append_volume`]: Lock an existing v12 project and atomically append a new volume.
//! - [`parse_book`], [`parse_epub`], [`parse_pdf`], [`parse_txt`], [`read_epub_metadata`]:
//!   Pure parsing helpers without creating a project.

mod collection;
pub use collection::reading_order;
mod documents;
mod epub;
mod mobi;
#[cfg(windows)]
mod ocr;
mod pdf;
mod project;
mod rtf;
pub mod translated_epub;
mod txt;
mod zip;

// Reuse the bounded ZIP reader for the verified Windows bootstrap wheel.
pub use zip::BudgetedZipReader;

use anyhow::{Result, bail, ensure};
use std::path::Path;

pub use epub::{
    MAX_COVER_BYTES, MAX_DOC_BYTES, MAX_META_BYTES, MAX_METADATA_EPUB_BYTES, MAX_TOTAL_EPUB_BYTES,
    parse_epub, parse_epub_with_spine, read_epub_metadata,
};
pub use pdf::{MAX_PDF_BYTES, MAX_PDF_PAGES, MAX_PDF_TEXT_CHARS, parse_pdf};
pub use project::{
    ImportOptions, append_volume, import_book, import_book_controlled, import_book_with_options,
    normalize_edition_language, normalize_source_language, validate_language_code,
};
pub use txt::split_txt;

/// A single extracted chapter candidate prior to project persistence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftChapter {
    pub title: String,
    pub text: String,
    pub included: bool,
}

/// Supported image formats for extracted EPUB cover art.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverFormat {
    Png,
    Jpeg,
}

/// Validated cover image bytes extracted from an EPUB archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverImage {
    pub format: CoverFormat,
    pub bytes: Vec<u8>,
}

/// Bounded EPUB package metadata (title, source language, optional cover art).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpubMetadata {
    pub title: Option<String>,
    pub source_language: Option<String>,
    pub cover: Option<CoverImage>,
}

/// Result of parsing a supported book or text document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBook {
    pub author: Option<String>,
    pub chapters: Vec<DraftChapter>,
    pub title: Option<String>,
    pub source_language: Option<String>,
    pub cover: Option<CoverImage>,
}

/// Parse a `.txt` story file using strict UTF-8/UTF-16/UTF-32 BOM detection or an explicit encoding.
pub fn parse_txt(path: &Path, encoding: Option<&str>) -> Result<Vec<DraftChapter>> {
    ensure!(path.is_file(), "Story file not found: {}", path.display());
    let raw = std::fs::read(path)?;
    let decoded = txt::decode_text_bytes(&raw, encoding)?;
    txt::split_txt(&decoded)
}

pub const BOOK_EXTENSIONS: &[&str] = &[
    "epub", "pdf", "txt", "mobi", "azw", "rtf", "docx", "odt", "fb2", "html", "htm", "xhtml",
];

pub const ARCHIVE_EXTENSIONS: &[&str] = &["zip", "cbz"];
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "bmp", "tif", "tiff"];

/// Called before each page, and once more before publishing a new project.
/// Returning an error stops import and drops unpublished files.
pub struct ImportControl<'a> {
    pub ocr_pdf: bool,
    pub checkpoint: &'a dyn Fn(usize, usize) -> Result<()>,
}
impl Default for ImportControl<'_> {
    fn default() -> Self {
        Self {
            ocr_pdf: false,
            checkpoint: &|_, _| Ok(()),
        }
    }
}

fn parse_source(
    path: &Path,
    language: Option<&str>,
    control: &ImportControl<'_>,
) -> Result<ParsedBook> {
    if path
        .extension()
        .is_some_and(|e| ARCHIVE_EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
    {
        return collection::read(path, language, control);
    }
    if control.ocr_pdf
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
    {
        #[cfg(windows)]
        return ocr::pdf(path, language.unwrap_or_default(), control);
        #[cfg(not(windows))]
        bail!("PDF OCR requires Windows");
    }
    if let Some(ext) = path.extension().and_then(|s| s.to_str())
        && IMAGE_EXTENSIONS.iter().any(|x| ext.eq_ignore_ascii_case(x))
    {
        #[cfg(windows)]
        return ocr::read(path, language.unwrap_or_default(), control);
        #[cfg(not(windows))]
        bail!("Windows OCR required for {language:?}");
    }
    parse_book(path)
}

/// Parse a local book into ordered chapters and optional metadata.
pub fn parse_book(path: &Path) -> Result<ParsedBook> {
    ensure!(path.is_file(), "Story file not found: {}", path.display());
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    match ext.as_str() {
        "zip" | "cbz" => collection::read(path, None, &ImportControl::default()),
        "epub" => parse_epub(path),
        "mobi" | "azw" | "rtf" | "docx" | "odt" | "fb2" | "html" | "htm" | "xhtml" => {
            documents::parse(path, &ext)
        }
        "pdf" => Ok(ParsedBook {
            author: None,
            chapters: parse_pdf(path)?,
            title: None,
            source_language: None,
            cover: None,
        }),
        "txt" => Ok(ParsedBook {
            author: None,
            chapters: parse_txt(path, None)?,
            title: None,
            source_language: None,
            cover: None,
        }),
        "" => bail!("Unsupported story format: <none>"),
        other => bail!("Unsupported story format: .{other}"),
    }
}
