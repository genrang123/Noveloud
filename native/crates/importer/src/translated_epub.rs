//! Structure-preserving translated EPUB reader, validator, and exporter (Noveloud 40 Q45/Q50).
//!
//! # Overview
//!
//! This module opens a source `.epub` archive under strict ZIP and XML safety budgets,
//! extracts deterministic, stable text units per spine chapter (retaining suspected-junk
//! lines for AI-assisted cleaning per Q50), tracks images, links, footnotes, metadata,
//! OPF, NAV, and NCX, validates per-chapter translation decisions (`Translate`, `Merge`,
//! `Omit`) with strict unit-ID and barrier checks, and exports a verified translated EPUB.
//!
//! When the source EPUB is well-formed and safe to patch in-place, [`Document::export`]
//! updates only translated XHTML text, metadata, OPF, NAV, and NCX while keeping CSS,
//! fonts, images, cover, footnotes, links, and layout intact. When in-place preservation
//! is unsafe (e.g., malformed HTML tag-soup, fixed-layout frames, active scripts, or SVG
//! text frames), [`Document::preservation_issues`] reports the exact issues and callers
//! can choose [`ExportMode::RebuildStandard`] to generate a clean, verified EPUB 3 (+ NCX)
//! preserving cover, valid internal images at their original positions, links, footnotes,
//! metadata, and table of contents.

use crate::epub::{
    MAX_COVER_BYTES, MAX_DOC_BYTES, MAX_META_BYTES, MAX_TOTAL_EPUB_BYTES, decode_xml_utf8,
};
use crate::project::validate_language_code;
use crate::txt::{collapse_whitespace, decode_text_bytes};
use crate::zip::{ZipArchive, ZipMember, normalize_posix_path};
use anyhow::{Context, Result, bail, ensure};
use flate2::Compression;
use flate2::write::DeflateEncoder;
use percent_encoding::percent_decode_str;
use regex::Regex;
use roxmltree::{Document as XmlDoc, Node, ParsingOptions};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use tempfile::Builder as TempFileBuilder;

/// Maximum number of archive entries accepted in a source or exported EPUB.
pub const MAX_EPUB_ENTRIES: usize = 20_000;
/// Maximum XML element nesting depth allowed during parsing and verification.
pub const MAX_XML_DEPTH: usize = 128;
/// Maximum uncompressed size of any single binary asset (image, font, etc.).
pub const MAX_ASSET_BYTES: usize = 64 * 1024 * 1024;

const EPUB_MIMETYPE: &[u8] = b"application/epub+zip";
const DC_NAMESPACE: &str = "http://purl.org/dc/elements/1.1/";
const EPUB_OPS_NS: &str = "http://www.idpf.org/2007/ops";
const IDPF_OBFUSCATION: &str = "http://www.idpf.org/2008/embedding";
const ADOBE_OBFUSCATION: &str = "http://ns.adobe.com/pdf/enc#RC";
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG_SIGNATURE: &[u8] = b"\xff\xd8\xff";
const DEFAULT_DISPLAY_SEQ: u64 = 1_000_000_000;
const MAX_DISPLAY_SEQ_DIGITS: usize = 9;
const MAX_COVER_WRAPPER_ATTEMPTS: usize = 4;
const MAX_COVER_IMAGE_ATTEMPTS: usize = 8;

static LANG_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z]{2,3}(?:-[a-z0-9]{1,8})*$").expect("valid lang regex"));
static HIDDEN_STYLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|;)\s*(?:display\s*:\s*none|visibility\s*:\s*hidden)\b")
        .expect("valid hidden style regex")
});
static DISPLAY_NONE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|;)\s*display\s*:\s*none\b").expect("valid display none regex")
});
static SAFE_HTML5_DOCTYPE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\A<!DOCTYPE\s+html\s*>").expect("valid html5 doctype regex"));
static SAFE_XHTML_PUBLIC_DOCTYPE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)\A<!DOCTYPE\s+html\s+PUBLIC\s+
        ["']-//W3C//DTD\s+XHTML\s+1\.[01](?:\s+(?:Strict|Transitional|Frameset))?//EN["']\s+
        ["']https?://www\.w3\.org/TR/xhtml1[01]?/DTD/xhtml[^"'<>]*\.dtd["']\s*>"#,
    )
    .expect("valid xhtml doctype regex")
});
static SAFE_NCX_PUBLIC_DOCTYPE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)\A<!DOCTYPE\s+ncx\s+PUBLIC\s+
        ["']-//NISO//DTD\s+ncx\s+2005-1//EN["']\s+
        ["']https?://www\.daisy\.org/z3986/2005/ncx-2005-1\.dtd["']\s*>"#,
    )
    .expect("valid ncx doctype regex")
});

// ---------------------------------------------------------------------------
// Public data types
// ---------------------------------------------------------------------------

/// Metadata parsed from the source EPUB package document (OPF).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookMetadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub language: Option<String>,
    pub identifier: Option<String>,
    pub publisher: Option<String>,
    pub description: Option<String>,
    pub rights: Option<String>,
    pub date: Option<String>,
    pub subjects: Vec<String>,
    pub cover_href: Option<String>,
    pub cover_media_type: Option<String>,
}

/// High-level semantic role of a spine document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChapterKind {
    Content,
    Cover,
    Toc,
    Copyright,
    FrontMatter,
    BackMatter,
    Notes,
}

/// Semantic kind of an extracted translatable text unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    Heading(u8),
    Paragraph,
    ListItem,
    Blockquote,
    Caption,
    Footnote,
    Link,
    TableCell,
    Preformatted,
    Other,
}

/// Reason two adjacent units may NOT be merged together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeBarrier {
    Image,
    Footnote,
    Link,
    Structural,
}

/// A deterministic, stably-addressed source text unit inside a chapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextUnit {
    pub id: String,
    pub chapter_index: usize,
    pub spine_index: usize,
    pub unit_index: usize,
    pub href: String,
    pub node_path: String,
    pub text: String,
    pub kind: UnitKind,
    pub element_id: Option<String>,
    pub link_href: Option<String>,
    pub footnote_id: Option<String>,
    pub barrier_before: Option<MergeBarrier>,
    pub has_image_before: bool,
    pub has_image_after: bool,
}

/// Reference to an image discovered inside a chapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    pub archive_path: String,
    pub raw_src: String,
    pub alt: Option<String>,
    pub media_type: Option<String>,
    pub valid_in_archive: bool,
    /// Number of text units preceding this image in document order.
    pub before_unit_index: usize,
}

/// Reference to a hyperlink or footnote marker discovered inside a chapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRef {
    pub raw_href: String,
    pub resolved_path: Option<String>,
    pub fragment: Option<String>,
    pub is_external: bool,
    pub is_noteref: bool,
    pub unit_id: Option<String>,
}

/// Footnote or endnote container discovered inside a chapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FootnoteRef {
    pub id: Option<String>,
    pub unit_ids: Vec<String>,
}

/// Category of issue preventing safe in-place EPUB layout preservation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreservationIssueKind {
    MalformedXhtml,
    FixedLayout,
    ActiveScript,
    SvgTextContent,
    MissingBody,
    MalformedNav,
    MalformedNcx,
}

/// Diagnostic explaining why in-place preservation is unsafe for an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreservationIssue {
    pub kind: PreservationIssueKind,
    pub href: String,
    pub detail: String,
}

/// Operation applied to one or more source units during translation/cleaning (Q50).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranslationAction {
    Translate,
    Merge,
    Omit,
}

/// Single validated unit-level translation edit referencing source unit ID(s).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitTranslation {
    pub source_ids: Vec<String>,
    pub action: TranslationAction,
    pub text: String,
    pub reason: Option<String>,
}

impl UnitTranslation {
    /// Replace a single source unit with translated plain text.
    pub fn translate(source_id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            source_ids: vec![source_id.into()],
            action: TranslationAction::Translate,
            text: text.into(),
            reason: None,
        }
    }

    /// Merge two or more consecutive compatible source units into one translated unit.
    pub fn merge<I, S>(source_ids: I, text: impl Into<String>, reason: Option<String>) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            source_ids: source_ids.into_iter().map(Into::into).collect(),
            action: TranslationAction::Merge,
            text: text.into(),
            reason,
        }
    }

    /// Omit one or more source units with a required non-empty reason.
    pub fn omit<I, S>(source_ids: I, reason: impl Into<String>) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            source_ids: source_ids.into_iter().map(Into::into).collect(),
            action: TranslationAction::Omit,
            text: String::new(),
            reason: Some(reason.into()),
        }
    }
}

/// Complete translation decision set for a single chapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterTranslation {
    pub chapter_index: usize,
    /// Optional explicit translated title (updates NAV, NCX, and `<head><title>`).
    /// When `None`, derived automatically from the primary heading unit if present.
    pub title: Option<String>,
    pub units: Vec<UnitTranslation>,
    /// Defaults to `false`: rejects omitting all units of a story chapter.
    pub allow_omit_entire_chapter: bool,
}

impl ChapterTranslation {
    pub fn new(chapter_index: usize, units: Vec<UnitTranslation>) -> Self {
        Self {
            chapter_index,
            title: None,
            units,
            allow_omit_entire_chapter: false,
        }
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }
}

/// Strategy requested when exporting a translated EPUB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportMode {
    /// Patch source EPUB in-place; fail if any blocking [`PreservationIssue`] exists.
    PreserveOnly,
    /// Patch in-place when safe; fall back to standard EPUB rebuild when unsafe.
    PreserveOrRebuild,
    /// Always build a clean standard EPUB 3 (+ NCX) preserving cover, valid images,
    /// links, footnotes, metadata, and table of contents.
    RebuildStandard,
}

/// Parameters for [`Document::export`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRequest {
    pub target_language: Option<String>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub chapters: Vec<ChapterTranslation>,
    pub mode: ExportMode,
    pub overwrite: bool,
}

impl ExportRequest {
    pub fn new(chapters: Vec<ChapterTranslation>) -> Self {
        Self {
            target_language: None,
            title: None,
            author: None,
            chapters,
            mode: ExportMode::PreserveOnly,
            overwrite: false,
        }
    }
}

/// Strategy actually executed by [`Document::export`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportStrategy {
    PreservedInPlace,
    RebuiltStandard,
}

/// Validated preview of a single translated chapter (usable for UI review or TTS).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterPreview {
    pub chapter_index: usize,
    pub title: String,
    pub text: String,
    pub translated_count: usize,
    pub merged_count: usize,
    pub omitted_count: usize,
    pub preserved_images: usize,
}

/// Summary returned after an exported EPUB has been written and verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportReport {
    pub strategy: ExportStrategy,
    pub output_sha256: String,
    pub translated_chapters: usize,
    pub total_chapters: usize,
    pub translated_units: usize,
    pub merged_units: usize,
    pub omitted_units: usize,
    pub preserved_images: usize,
    pub issues: Vec<PreservationIssue>,
}

/// A spine XHTML chapter extracted from the source EPUB.
#[derive(Debug, Clone)]
pub struct Chapter {
    pub index: usize,
    pub spine_index: usize,
    pub idref: String,
    pub href: String,
    pub title: String,
    pub linear: bool,
    pub included: bool,
    pub is_non_reading: bool,
    pub kind: ChapterKind,
    pub units: Vec<TextUnit>,
    pub images: Vec<ImageRef>,
    pub links: Vec<LinkRef>,
    pub footnotes: Vec<FootnoteRef>,
    pub preservable: bool,
    // Internal patching metadata for in-place preservation and rebuild fidelity.
    raw_xhtml: Option<String>,
    slots: Vec<UnitPatchSlot>,
    inline_noterefs: Vec<InlineNoteref>,
    head_title_range: Option<Range<usize>>,
    head_title_self_closing: bool,
    html_lang_patch: Option<HtmlLangInfo>,
    primary_heading_unit: Option<usize>,
    source_nav_matched_unit0: bool,
}

impl Chapter {
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Joins all extracted source unit texts cleanly for preview, character counting, or TTS.
    pub fn text(&self) -> String {
        self.units
            .iter()
            .map(|u| u.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub fn units(&self) -> &[TextUnit] {
        &self.units
    }

    pub fn unit(&self, id: &str) -> Option<&TextUnit> {
        self.units.iter().find(|u| u.id == id)
    }

    pub fn unit_ids(&self) -> Vec<&str> {
        self.units.iter().map(|u| u.id.as_str()).collect()
    }
}

/// Opened, validated source EPUB ready for unit extraction, validation, and translated export.
#[derive(Debug, Clone)]
pub struct Document {
    source_path: PathBuf,
    source_sha256: String,
    epub_version: String,
    metadata: BookMetadata,
    opf_path: String,
    opf_raw: String,
    nav_paths: Vec<String>,
    nav_raws: HashMap<String, String>,
    ncx_path: Option<String>,
    ncx_raw: Option<String>,
    manifest_by_href: HashMap<String, ManifestEntry>,
    obfuscated_paths: HashSet<String>,
    chapters: Vec<Chapter>,
    issues: Vec<PreservationIssue>,
}

// ---------------------------------------------------------------------------
// Internal supporting structs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ManifestEntry {
    href: String,
    media_type: String,
    properties: Vec<String>,
}

impl ManifestEntry {
    fn has_property(&self, prop: &str) -> bool {
        self.properties.iter().any(|p| p == prop)
    }

    fn has_non_reading_property(&self) -> bool {
        self.properties.iter().any(|p| is_non_reading_type(p))
    }

    fn is_html(&self) -> bool {
        if matches!(
            self.media_type.as_str(),
            "application/xhtml+xml" | "text/html"
        ) {
            return true;
        }
        if self.media_type.is_empty() {
            return is_html_extension(&self.href);
        }
        false
    }
}

#[derive(Debug, Clone)]
struct UnitPatchSlot {
    replace_span: Range<usize>,
    omit_span: Range<usize>,
    leading_ws: bool,
    trailing_ws: bool,
    preceding_br_span: Option<Range<usize>>,
    parent_group_id: usize,
    preserved_anchors: String,
    keep_id_anchor: Option<String>,
}

#[derive(Debug, Clone)]
struct InlineNoteref {
    after_unit_index: usize,
    raw_href: String,
    resolved_path: Option<String>,
    fragment: Option<String>,
    label: String,
    id: Option<String>,
}

#[derive(Debug, Clone)]
struct HtmlLangInfo {
    xml_lang_value_range: Option<Range<usize>>,
    lang_value_range: Option<Range<usize>>,
    open_tag_insert_pos: usize,
}

#[derive(Debug, Clone)]
struct BytePatch {
    start: usize,
    end: usize,
    replacement: String,
}

#[derive(Debug, Clone)]
enum ResolvedUnitOp {
    Keep(String),
    Omit,
    MergedAway,
}

struct BuiltPackage {
    entries: Vec<ZipOutEntry>,
    expected_images: Vec<(String, String)>,
    expected_links: Vec<String>,
    expected_chapters: usize,
}

#[derive(Debug, Clone)]
struct ResolvedChapter {
    resolved_title: String,
    ops: Vec<ResolvedUnitOp>,
    fragment_titles: HashMap<String, String>,
    preview: ChapterPreview,
}

// ---------------------------------------------------------------------------
// Document public methods
// ---------------------------------------------------------------------------

impl Document {
    /// Open and inspect a source `.epub` file under strict ZIP, XML, and DRM limits.
    pub fn open(path: &Path) -> Result<Self> {
        ensure!(path.is_file(), "EPUB file not found: {}", path.display());
        ensure!(
            path.extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("epub")),
            "Expected an .epub file: {}",
            path.display()
        );

        let mut archive = BudgetedArchive::open(path)?;
        let source_sha256 = archive.archive.sha256()?;

        for drm_marker in [
            "META-INF/rights.xml",
            "META-INF/sinf.xml",
            "META-INF/license.lcpl",
        ] {
            if archive.contains(drm_marker) {
                bail!("DRM-protected EPUB is not supported ({drm_marker})");
            }
        }

        let mut obfuscated_paths = HashSet::new();
        if archive.contains("META-INF/encryption.xml") {
            let enc_bytes = archive.read("META-INF/encryption.xml", MAX_META_BYTES)?;
            obfuscated_paths = parse_encryption_xml(&enc_bytes)?;
        }

        ensure!(
            archive.contains("META-INF/container.xml"),
            "Invalid EPUB: missing META-INF/container.xml"
        );
        let container_bytes = archive.read("META-INF/container.xml", MAX_META_BYTES)?;
        let opf_path = parse_container_xml(&container_bytes)?;
        if obfuscated_paths.contains(&opf_path) || !archive.contains(&opf_path) {
            bail!("EPUB package document unavailable or encrypted: {opf_path}");
        }

        let opf_bytes = archive.read(&opf_path, MAX_META_BYTES)?;
        let opf_dir = posix_dirname(&opf_path).to_owned();
        let (opf_raw, opf_parsed) = parse_opf_full(&opf_bytes, &opf_dir)?;
        ensure!(
            !opf_parsed.spine_items.is_empty(),
            "Invalid EPUB: empty spine"
        );

        let mut issues: Vec<PreservationIssue> = Vec::new();
        if opf_parsed.is_fixed_layout {
            issues.push(PreservationIssue {
                kind: PreservationIssueKind::FixedLayout,
                href: opf_path.clone(),
                detail: "EPUB declares fixed-layout (pre-paginated) frames; translated text may overflow fixed boxes".to_owned(),
            });
        }

        // Parse NAV documents (EPUB 3).
        let mut nav_titles: HashMap<String, String> = HashMap::new();
        let mut nav_non_reading: HashSet<String> = HashSet::new();
        let mut nav_cover_paths: Vec<String> = Vec::new();
        let mut nav_paths: Vec<String> = Vec::new();
        let mut nav_raws: HashMap<String, String> = HashMap::new();
        let mut referenced_fragments: HashMap<String, HashSet<String>> = HashMap::new();
        let mut seen_nav = HashSet::new();

        for item in &opf_parsed.manifest_items {
            if !item.has_property("nav") || !seen_nav.insert(item.href.clone()) {
                continue;
            }
            if obfuscated_paths.contains(&item.href) || !archive.contains(&item.href) {
                bail!(
                    "EPUB navigation document unavailable or encrypted: {}",
                    item.href
                );
            }
            let nav_bytes = archive.read(&item.href, MAX_META_BYTES)?;
            let nav_base = posix_dirname(&item.href);
            match prepare_xml_document(&nav_bytes, &item.href, true) {
                Ok(prepared) => match parse_xml_strict(&prepared.parse_view, &item.href) {
                    Ok(nav_doc) => {
                        let parsed_nav =
                            extract_nav_from_xml(&nav_doc, nav_base, &mut referenced_fragments)?;
                        for (href, title) in parsed_nav.titles {
                            nav_titles.entry(href).or_insert(title);
                        }
                        nav_non_reading.extend(parsed_nav.non_reading_paths);
                        nav_cover_paths.extend(parsed_nav.cover_paths);
                        nav_raws.insert(item.href.clone(), prepared.normalized);
                        nav_paths.push(item.href.clone());
                    }
                    Err(err) => {
                        issues.push(PreservationIssue {
                            kind: PreservationIssueKind::MalformedNav,
                            href: item.href.clone(),
                            detail: format!("Malformed XML in NAV document: {err}"),
                        });
                        let fallback =
                            parse_nav_tolerant(&nav_bytes, nav_base, &mut referenced_fragments)?;
                        for (href, title) in fallback.titles {
                            nav_titles.entry(href).or_insert(title);
                        }
                        nav_non_reading.extend(fallback.non_reading_paths);
                        nav_cover_paths.extend(fallback.cover_paths);
                        nav_paths.push(item.href.clone());
                    }
                },
                Err(err) => {
                    // Reject XML security errors (entities/DTD), otherwise record malformed NAV.
                    let msg = err.to_string();
                    if msg.contains("Unsafe XML") || msg.contains("depth") {
                        return Err(err);
                    }
                    issues.push(PreservationIssue {
                        kind: PreservationIssueKind::MalformedNav,
                        href: item.href.clone(),
                        detail: format!("NAV document cannot be safely patched in-place: {msg}"),
                    });
                    let fallback =
                        parse_nav_tolerant(&nav_bytes, nav_base, &mut referenced_fragments)?;
                    for (href, title) in fallback.titles {
                        nav_titles.entry(href).or_insert(title);
                    }
                    nav_non_reading.extend(fallback.non_reading_paths);
                    nav_cover_paths.extend(fallback.cover_paths);
                    nav_paths.push(item.href.clone());
                }
            }
        }

        // Parse NCX document (EPUB 2 / compatibility).
        let mut ncx_titles: HashMap<String, String> = HashMap::new();
        let mut ncx_path: Option<String> = None;
        let mut ncx_raw: Option<String> = None;
        let ncx_item = opf_parsed
            .ncx_id
            .as_deref()
            .and_then(|id| opf_parsed.manifest.get(id))
            .or_else(|| {
                opf_parsed
                    .manifest_items
                    .iter()
                    .find(|item| item.media_type == "application/x-dtbncx+xml")
            });
        if let Some(ncx) = ncx_item
            && archive.contains(&ncx.href)
        {
            if obfuscated_paths.contains(&ncx.href) {
                bail!("EPUB NCX document is encrypted: {}", ncx.href);
            }
            let ncx_bytes = archive.read(&ncx.href, MAX_META_BYTES)?;
            let ncx_base = posix_dirname(&ncx.href);
            match prepare_xml_document(&ncx_bytes, &ncx.href, true) {
                Ok(prepared) => match parse_xml_strict(&prepared.parse_view, &ncx.href) {
                    Ok(doc) => {
                        ncx_titles =
                            extract_ncx_from_xml(&doc, ncx_base, &mut referenced_fragments)?;
                        ncx_path = Some(ncx.href.clone());
                        ncx_raw = Some(prepared.normalized);
                    }
                    Err(err) => {
                        issues.push(PreservationIssue {
                            kind: PreservationIssueKind::MalformedNcx,
                            href: ncx.href.clone(),
                            detail: format!("Malformed XML in NCX document: {err}"),
                        });
                        ncx_path = Some(ncx.href.clone());
                    }
                },
                Err(err) => {
                    let msg = err.to_string();
                    if msg.contains("Unsafe XML") || msg.contains("depth") {
                        return Err(err);
                    }
                    issues.push(PreservationIssue {
                        kind: PreservationIssueKind::MalformedNcx,
                        href: ncx.href.clone(),
                        detail: format!("NCX document cannot be safely patched in-place: {msg}"),
                    });
                    ncx_path = Some(ncx.href.clone());
                }
            }
        }

        let mut non_reading_paths = opf_parsed.guide_non_reading.clone();
        non_reading_paths.extend(nav_non_reading);

        // First pass: load all HTML/XHTML spine documents and collect cross-document fragment targets.
        struct LoadedSpineDoc {
            spine_index: usize,
            idref: String,
            item: ManifestEntry,
            linear: bool,
            bytes: Vec<u8>,
            prepared: Option<PreparedXml>,
            malformed_err: Option<String>,
        }

        let mut loaded_docs: Vec<LoadedSpineDoc> = Vec::new();
        for (spine_index, (idref, nonlinear)) in opf_parsed.spine_items.iter().enumerate() {
            let item = opf_parsed
                .manifest
                .get(idref)
                .with_context(|| format!("EPUB spine references missing manifest item: {idref}"))?;
            if obfuscated_paths.contains(&item.href) {
                bail!("EPUB content file is encrypted/obfuscated: {}", item.href);
            }
            if !item.is_html() {
                continue;
            }
            if !archive.contains(&item.href) {
                bail!("EPUB spine item missing from archive: {}", item.href);
            }
            let bytes = archive.read(&item.href, MAX_DOC_BYTES)?;
            let mut prepared = None;
            let mut malformed_err = None;
            match prepare_xml_document(&bytes, &item.href, true) {
                Ok(p) => match parse_xml_strict(&p.parse_view, &item.href) {
                    Ok(xml_doc) => {
                        collect_xml_fragment_targets(
                            &xml_doc,
                            &item.href,
                            &mut referenced_fragments,
                        );
                        prepared = Some(p);
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        if msg.contains("depth") {
                            return Err(err);
                        }
                        malformed_err = Some(msg);
                    }
                },
                Err(err) => {
                    let msg = err.to_string();
                    if msg.contains("Unsafe XML") || msg.contains("depth") {
                        return Err(err);
                    }
                    malformed_err = Some(msg);
                }
            }
            loaded_docs.push(LoadedSpineDoc {
                spine_index,
                idref: idref.clone(),
                item: item.clone(),
                linear: !*nonlinear,
                bytes,
                prepared,
                malformed_err,
            });
        }

        ensure!(
            !loaded_docs.is_empty(),
            "EPUB contains no HTML/XHTML spine documents"
        );

        // Second pass: extract structured units, images, links, and footnotes per spine chapter.
        let mut chapters: Vec<Chapter> = Vec::with_capacity(loaded_docs.len());
        let cover_wrapper_set: HashSet<String> = opf_parsed
            .guide_cover_hrefs
            .iter()
            .chain(nav_cover_paths.iter())
            .cloned()
            .collect();

        for (chapter_index, loaded) in loaded_docs.into_iter().enumerate() {
            let item = &loaded.item;
            let base_dir = posix_dirname(&item.href);
            let target_frags = referenced_fragments
                .get(&item.href)
                .cloned()
                .unwrap_or_default();

            let mut chapter_issues: Vec<PreservationIssue> = Vec::new();
            let extracted = if let Some(ref prep) = loaded.prepared {
                let xml_doc = parse_xml_strict(&prep.parse_view, &item.href)?;
                extract_chapter_xml(
                    &xml_doc,
                    &prep.normalized,
                    chapter_index,
                    loaded.spine_index,
                    &item.href,
                    base_dir,
                    &archive,
                    &obfuscated_paths,
                    &opf_parsed.manifest_by_href,
                    &target_frags,
                    &mut chapter_issues,
                )
            } else {
                let err_detail = loaded
                    .malformed_err
                    .unwrap_or_else(|| "Malformed XHTML".to_owned());
                chapter_issues.push(PreservationIssue {
                    kind: PreservationIssueKind::MalformedXhtml,
                    href: item.href.clone(),
                    detail: err_detail,
                });
                let decoded = decode_text_bytes(&loaded.bytes, None)
                    .unwrap_or_else(|_| String::from_utf8_lossy(&loaded.bytes).into_owned());
                extract_chapter_tolerant(
                    &decoded,
                    chapter_index,
                    loaded.spine_index,
                    &item.href,
                    base_dir,
                    &archive,
                    &obfuscated_paths,
                    &opf_parsed.manifest_by_href,
                )
            };

            let preservable = chapter_issues.is_empty() && loaded.prepared.is_some();
            issues.extend(chapter_issues);

            let is_nav_doc = item.has_property("nav");
            let is_non_reading = is_nav_doc
                || item.has_non_reading_property()
                || non_reading_paths.contains(&item.href)
                || extracted.is_non_reading;

            let kind = classify_chapter_kind(
                item,
                &cover_wrapper_set,
                &extracted.body_types,
                loaded.linear,
                is_non_reading,
            );

            let nav_or_ncx_title = nav_titles
                .get(&item.href)
                .cloned()
                .or_else(|| ncx_titles.get(&item.href).cloned());

            let source_nav_matched_unit0 = nav_or_ncx_title.as_deref().is_some_and(|t| {
                extracted.units.first().is_some_and(|u| {
                    collapse_whitespace(&u.text).trim() == collapse_whitespace(t).trim()
                })
            });

            let title = nav_or_ncx_title
                .or(extracted.first_heading)
                .or(extracted.head_title)
                .unwrap_or_else(|| format!("Section {}", chapter_index + 1));

            let included = !is_non_reading
                && loaded.linear
                && (!extracted.units.is_empty() || !extracted.images.is_empty());

            chapters.push(Chapter {
                index: chapter_index,
                spine_index: loaded.spine_index,
                idref: loaded.idref,
                href: item.href.clone(),
                title,
                linear: loaded.linear,
                included,
                is_non_reading,
                kind,
                units: extracted.units,
                images: extracted.images,
                links: extracted.links,
                footnotes: extracted.footnotes,
                preservable,
                raw_xhtml: if preservable {
                    loaded.prepared.map(|p| p.normalized)
                } else {
                    None
                },
                slots: extracted.slots,
                inline_noterefs: extracted.inline_noterefs,
                head_title_range: extracted.head_title_range,
                head_title_self_closing: extracted.head_title_self_closing,
                html_lang_patch: extracted.html_lang_patch,
                primary_heading_unit: extracted.primary_heading_unit,
                source_nav_matched_unit0,
            });
        }

        if !chapters.iter().any(|c| c.included) {
            for ch in &mut chapters {
                if !ch.is_non_reading && (!ch.units.is_empty() || !ch.images.is_empty()) {
                    ch.included = true;
                }
            }
        }

        let (cover_href, cover_media_type) = discover_cover_ref(
            &mut archive,
            &obfuscated_paths,
            &opf_dir,
            &opf_parsed,
            &nav_cover_paths,
        );

        let metadata = BookMetadata {
            title: opf_parsed.book_title,
            author: opf_parsed.author,
            language: opf_parsed.source_language,
            identifier: opf_parsed.identifier,
            publisher: opf_parsed.publisher,
            description: opf_parsed.description,
            rights: opf_parsed.rights,
            date: opf_parsed.date,
            subjects: opf_parsed.subjects,
            cover_href,
            cover_media_type,
        };

        Ok(Self {
            source_path: path.to_path_buf(),
            source_sha256,
            epub_version: opf_parsed.version,
            metadata,
            opf_path,
            opf_raw,
            nav_paths,
            nav_raws,
            ncx_path,
            ncx_raw,
            manifest_by_href: opf_parsed.manifest_by_href,
            obfuscated_paths,
            chapters,
            issues,
        })
    }

    pub fn source_path(&self) -> &Path {
        &self.source_path
    }

    pub fn source_sha256(&self) -> &str {
        &self.source_sha256
    }

    pub fn epub_version(&self) -> &str {
        &self.epub_version
    }

    pub fn metadata(&self) -> &BookMetadata {
        &self.metadata
    }

    pub fn opf_path(&self) -> &str {
        &self.opf_path
    }

    pub fn nav_path(&self) -> Option<&str> {
        self.nav_paths.first().map(String::as_str)
    }

    pub fn ncx_path(&self) -> Option<&str> {
        self.ncx_path.as_deref()
    }

    pub fn chapters(&self) -> &[Chapter] {
        &self.chapters
    }

    pub fn chapter(&self, index: usize) -> Option<&Chapter> {
        self.chapters.get(index)
    }

    pub fn reading_chapters(&self) -> impl Iterator<Item = &Chapter> {
        self.chapters.iter().filter(|c| c.included)
    }

    pub fn preservation_issues(&self) -> &[PreservationIssue] {
        &self.issues
    }

    pub fn needs_rebuild(&self) -> bool {
        !self.issues.is_empty()
    }

    /// Validate a chapter's unit-level translation decisions without writing any files.
    pub fn validate_chapter(&self, translation: &ChapterTranslation) -> Result<ChapterPreview> {
        let resolved = self.resolve_chapter_translation(translation)?;
        Ok(resolved.preview)
    }

    /// Validate all edits, write a translated EPUB to a sibling temp file, verify the
    /// written archive end-to-end, and atomically publish it to `output_path`.
    pub fn export(&self, output_path: &Path, request: &ExportRequest) -> Result<ExportReport> {
        ensure!(
            !paths_refer_to_same_file(&self.source_path, output_path),
            "Refusing to overwrite the source EPUB file: {}",
            output_path.display()
        );
        if !request.overwrite && output_path.exists() {
            bail!(
                "Destination EPUB already exists (set overwrite=true to replace): {}",
                output_path.display()
            );
        }
        let parent_dir = output_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        ensure!(
            parent_dir.is_dir(),
            "Destination directory does not exist: {}",
            parent_dir.display()
        );

        let target_language = match &request.target_language {
            Some(lang) => Some(validate_language_code(&lang.trim().replace('_', "-"))?),
            None => None,
        };
        let title_override = request
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let author_override = request
            .author
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        // Validate every supplied chapter translation and reject duplicate chapter indices.
        let mut resolved_map: BTreeMap<usize, ResolvedChapter> = BTreeMap::new();
        for ch_tr in &request.chapters {
            ensure!(
                !resolved_map.contains_key(&ch_tr.chapter_index),
                "Duplicate translation provided for chapter_index {}",
                ch_tr.chapter_index
            );
            let resolved = self.resolve_chapter_translation(ch_tr)?;
            resolved_map.insert(ch_tr.chapter_index, resolved);
        }

        // Determine export strategy per Q45.
        let strategy = match request.mode {
            ExportMode::PreserveOnly => {
                if self.needs_rebuild() {
                    let summary = self
                        .issues
                        .iter()
                        .map(|i| format!("{:?} ({}): {}", i.kind, i.href, i.detail))
                        .collect::<Vec<_>>()
                        .join("; ");
                    bail!(
                        "Cannot safely preserve EPUB layout in-place ({}); re-run with ExportMode::RebuildStandard or ExportMode::PreserveOrRebuild",
                        summary
                    );
                }
                ExportStrategy::PreservedInPlace
            }
            ExportMode::PreserveOrRebuild => {
                if self.needs_rebuild() {
                    ExportStrategy::RebuiltStandard
                } else {
                    ExportStrategy::PreservedInPlace
                }
            }
            ExportMode::RebuildStandard => ExportStrategy::RebuiltStandard,
        };

        let mut source_archive = BudgetedArchive::open(&self.source_path)?;
        ensure!(
            source_archive.archive.sha256()? == self.source_sha256,
            "Source EPUB changed since it was opened. Reopen it before exporting."
        );

        let built = match strategy {
            ExportStrategy::PreservedInPlace => self.build_preserved_entries(
                &mut source_archive,
                &resolved_map,
                target_language.as_deref(),
                title_override.as_deref(),
                author_override.as_deref(),
            )?,
            ExportStrategy::RebuiltStandard => self.build_rebuilt_entries(
                &mut source_archive,
                &resolved_map,
                target_language.as_deref(),
                title_override.as_deref(),
                author_override.as_deref(),
            )?,
        };

        let translated_chapters = resolved_map.len();
        let mut translated_units = 0usize;
        let mut merged_units = 0usize;
        let mut omitted_units = 0usize;
        for r in resolved_map.into_values() {
            translated_units += r.preview.translated_count;
            merged_units += r.preview.merged_count;
            omitted_units += r.preview.omitted_count;
        }

        // Write atomically via sibling temp file, then run full post-write verification.
        let mut temp_file = TempFileBuilder::new()
            .prefix(".noveloud-epub-")
            .suffix(".epub")
            .tempfile_in(parent_dir)
            .with_context(|| {
                format!("Failed to create staging EPUB in {}", parent_dir.display())
            })?;
        write_epub_zip(
            temp_file.as_file_mut(),
            &built.entries,
            &mut source_archive,
            strategy,
        )?;
        drop(built.entries);
        temp_file.as_file_mut().flush()?;
        temp_file.as_file_mut().sync_all()?;

        let output_sha256 = verify_exported_epub(
            temp_file.path(),
            &built.expected_images,
            &built.expected_links,
            built.expected_chapters,
            target_language.as_deref(),
        )?;

        if request.overwrite {
            temp_file
                .persist(output_path)
                .map_err(|e| anyhow::anyhow!("Failed to publish translated EPUB: {}", e.error))?;
        } else {
            temp_file.persist_noclobber(output_path).map_err(|e| {
                anyhow::anyhow!(
                    "Failed to publish translated EPUB without overwriting {}: {}",
                    output_path.display(),
                    e.error
                )
            })?;
        }

        Ok(ExportReport {
            strategy,
            output_sha256,
            translated_chapters,
            total_chapters: built.expected_chapters,
            translated_units,
            merged_units,
            omitted_units,
            preserved_images: built.expected_images.len(),
            issues: self.issues.clone(),
        })
    }

    fn resolve_chapter_translation(
        &self,
        translation: &ChapterTranslation,
    ) -> Result<ResolvedChapter> {
        let chapter = self
            .chapters
            .get(translation.chapter_index)
            .with_context(|| {
                format!(
                    "Chapter index {} out of bounds (document has {} chapters)",
                    translation.chapter_index,
                    self.chapters.len()
                )
            })?;

        let unit_count = chapter.units.len();
        let valid_image_count = chapter.images.iter().filter(|i| i.valid_in_archive).count();

        if unit_count == 0 {
            ensure!(
                translation.units.is_empty(),
                "Chapter {} ({}) has no text units, but {} translation entries were supplied",
                chapter.index,
                chapter.href,
                translation.units.len()
            );
            let resolved_title = translation
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&chapter.title)
                .to_owned();
            return Ok(ResolvedChapter {
                resolved_title: resolved_title.clone(),
                ops: Vec::new(),
                fragment_titles: HashMap::new(),
                preview: ChapterPreview {
                    chapter_index: chapter.index,
                    title: resolved_title,
                    text: String::new(),
                    translated_count: 0,
                    merged_count: 0,
                    omitted_count: 0,
                    preserved_images: valid_image_count,
                },
            });
        }

        let mut id_to_idx: HashMap<&str, usize> = HashMap::with_capacity(unit_count);
        for (idx, u) in chapter.units.iter().enumerate() {
            id_to_idx.insert(u.id.as_str(), idx);
        }

        let mut ops: Vec<Option<ResolvedUnitOp>> = vec![None; unit_count];
        let mut cursor = 0usize;
        let mut seen: HashSet<&str> = HashSet::with_capacity(unit_count);
        let mut translated_count = 0usize;
        let mut merged_count = 0usize;
        let mut omitted_count = 0usize;
        let mut preview_blocks: Vec<String> = Vec::new();
        let mut fragment_titles: HashMap<String, String> = HashMap::new();
        let mut heading_derived_title: Option<String> = None;

        for (entry_idx, edit) in translation.units.iter().enumerate() {
            ensure!(
                !edit.source_ids.is_empty(),
                "Chapter {} entry #{}: source_ids cannot be empty",
                chapter.index,
                entry_idx
            );

            // Validate action-specific payload rules.
            match edit.action {
                TranslationAction::Translate => {
                    ensure!(
                        edit.source_ids.len() == 1,
                        "Chapter {} entry #{}: Translate requires exactly 1 source_id, got {}",
                        chapter.index,
                        entry_idx,
                        edit.source_ids.len()
                    );
                    ensure!(
                        !edit.text.trim().is_empty(),
                        "Chapter {} unit {}: translated text cannot be empty",
                        chapter.index,
                        edit.source_ids[0]
                    );
                }
                TranslationAction::Merge => {
                    ensure!(
                        edit.source_ids.len() >= 2,
                        "Chapter {} entry #{}: Merge requires at least 2 source_ids, got {}",
                        chapter.index,
                        entry_idx,
                        edit.source_ids.len()
                    );
                    ensure!(
                        !edit.text.trim().is_empty(),
                        "Chapter {} merge {:?}: merged text cannot be empty",
                        chapter.index,
                        edit.source_ids
                    );
                }
                TranslationAction::Omit => {
                    ensure!(
                        edit.text.trim().is_empty(),
                        "Chapter {} omit {:?}: omitted entry must have empty text",
                        chapter.index,
                        edit.source_ids
                    );
                    let has_reason = edit.reason.as_deref().is_some_and(|r| !r.trim().is_empty());
                    ensure!(
                        has_reason,
                        "Chapter {} omit {:?}: Omit requires a non-empty reason",
                        chapter.index,
                        edit.source_ids
                    );
                }
            }

            // Validate IDs exist, are unique, and appear in exact strictly increasing order.
            let mut indices: Vec<usize> = Vec::with_capacity(edit.source_ids.len());
            for raw_id in &edit.source_ids {
                let Some(&u_idx) = id_to_idx.get(raw_id.as_str()) else {
                    bail!(
                        "Chapter {} ({}): unknown unit ID {:?}",
                        chapter.index,
                        chapter.href,
                        raw_id
                    );
                };
                if !seen.insert(raw_id.as_str()) {
                    bail!(
                        "Chapter {} ({}): duplicate unit ID {:?}",
                        chapter.index,
                        chapter.href,
                        raw_id
                    );
                }
                if u_idx != cursor {
                    let expected_id = chapter
                        .units
                        .get(cursor)
                        .map(|u| u.id.as_str())
                        .unwrap_or("<end>");
                    bail!(
                        "Chapter {} ({}): unit ID {:?} out of order (expected {:?})",
                        chapter.index,
                        chapter.href,
                        raw_id,
                        expected_id
                    );
                }
                indices.push(u_idx);
                cursor += 1;
            }

            // Validate merge barriers and structural compatibility.
            if edit.action == TranslationAction::Merge {
                let first = &chapter.units[indices[0]];
                for &next_idx in &indices[1..] {
                    let next = &chapter.units[next_idx];
                    if let Some(barrier) = next.barrier_before {
                        bail!(
                            "Chapter {} ({}): cannot merge across {:?} barrier between {} and {}",
                            chapter.index,
                            chapter.href,
                            barrier,
                            chapter.units[next_idx - 1].id,
                            next.id
                        );
                    }
                    if next.footnote_id != first.footnote_id {
                        bail!(
                            "Chapter {} ({}): cannot merge across incompatible footnote boundary between {} and {}",
                            chapter.index,
                            chapter.href,
                            first.id,
                            next.id
                        );
                    }
                    if next.link_href != first.link_href {
                        bail!(
                            "Chapter {} ({}): cannot merge across incompatible link boundary between {} and {}",
                            chapter.index,
                            chapter.href,
                            first.id,
                            next.id
                        );
                    }
                }
            }

            // Record resolved per-unit ops and title derivation.
            match edit.action {
                TranslationAction::Translate => {
                    let idx = indices[0];
                    let clean_text = sanitize_plain_text(
                        &edit.text,
                        chapter.units[idx].kind == UnitKind::Preformatted,
                    );
                    ops[idx] = Some(ResolvedUnitOp::Keep(clean_text.clone()));
                    preview_blocks.push(clean_text.clone());
                    translated_count += 1;
                    if let Some(ref el_id) = chapter.units[idx].element_id {
                        fragment_titles.insert(el_id.clone(), clean_text.clone());
                    }
                    if chapter.primary_heading_unit == Some(idx)
                        || (chapter.primary_heading_unit.is_none()
                            && idx == 0
                            && chapter.source_nav_matched_unit0)
                    {
                        heading_derived_title = Some(clean_text);
                    }
                }
                TranslationAction::Merge => {
                    let first_idx = indices[0];
                    let clean_text = sanitize_plain_text(
                        &edit.text,
                        chapter.units[first_idx].kind == UnitKind::Preformatted,
                    );
                    ops[first_idx] = Some(ResolvedUnitOp::Keep(clean_text.clone()));
                    for &rest_idx in &indices[1..] {
                        ops[rest_idx] = Some(ResolvedUnitOp::MergedAway);
                    }
                    preview_blocks.push(clean_text.clone());
                    merged_count += indices.len();
                    for &idx in &indices {
                        if let Some(ref el_id) = chapter.units[idx].element_id {
                            fragment_titles.insert(el_id.clone(), clean_text.clone());
                        }
                        if chapter.primary_heading_unit == Some(idx)
                            || (chapter.primary_heading_unit.is_none()
                                && idx == 0
                                && chapter.source_nav_matched_unit0)
                        {
                            heading_derived_title = Some(clean_text.clone());
                        }
                    }
                }
                TranslationAction::Omit => {
                    for &idx in &indices {
                        ops[idx] = Some(ResolvedUnitOp::Omit);
                    }
                    omitted_count += indices.len();
                }
            }
        }

        if cursor != unit_count {
            let missing: Vec<&str> = chapter.units[cursor..]
                .iter()
                .map(|u| u.id.as_str())
                .collect();
            bail!(
                "Chapter {} ({}): missing translation decisions for unit(s): {:?}",
                chapter.index,
                chapter.href,
                missing
            );
        }

        let resolved_ops: Vec<ResolvedUnitOp> = ops
            .into_iter()
            .map(|o| o.expect("all unit ops populated"))
            .collect();

        // Guard against deleting an entire story chapter (Q50).
        let kept_count = resolved_ops
            .iter()
            .filter(|op| matches!(op, ResolvedUnitOp::Keep(_)))
            .count();
        if kept_count == 0
            && !translation.allow_omit_entire_chapter
            && !chapter.is_non_reading
            && (unit_count >= 2 || valid_image_count == 0)
        {
            bail!(
                "Chapter {} ({}): refusing to omit all {} text units of a story chapter",
                chapter.index,
                chapter.href,
                unit_count
            );
        }

        let resolved_title = translation
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or(heading_derived_title)
            .unwrap_or_else(|| chapter.title.clone());

        Ok(ResolvedChapter {
            resolved_title: resolved_title.clone(),
            ops: resolved_ops,
            fragment_titles,
            preview: ChapterPreview {
                chapter_index: chapter.index,
                title: resolved_title,
                text: preview_blocks.join("\n\n"),
                translated_count,
                merged_count,
                omitted_count,
                preserved_images: valid_image_count,
            },
        })
    }

    fn build_preserved_entries(
        &self,
        source_archive: &mut BudgetedArchive,
        resolved_map: &BTreeMap<usize, ResolvedChapter>,
        target_language: Option<&str>,
        title_override: Option<&str>,
        author_override: Option<&str>,
    ) -> Result<BuiltPackage> {
        let mut overrides: HashMap<String, Vec<u8>> = HashMap::new();
        let mut chapter_titles_by_href: HashMap<String, String> = HashMap::new();
        let mut fragment_titles_by_href: HashMap<(String, String), String> = HashMap::new();
        let mut expected_images: Vec<(String, String)> = Vec::new();
        let mut expected_links: Vec<String> = Vec::new();

        // Collect all expected preserved valid internal images and internal link targets.
        for ch in &self.chapters {
            for img in &ch.images {
                if img.valid_in_archive {
                    expected_images.push((ch.href.clone(), img.archive_path.clone()));
                }
            }
            for link in &ch.links {
                if let Some(ref target) = link.resolved_path
                    && source_archive.contains(target)
                    && !expected_links.contains(target)
                {
                    expected_links.push(target.clone());
                }
            }
        }

        // Patch translated chapters in-place.
        for (ch_idx, resolved) in resolved_map {
            let chapter = &self.chapters[*ch_idx];
            chapter_titles_by_href.insert(chapter.href.clone(), resolved.resolved_title.clone());
            for (frag, frag_title) in &resolved.fragment_titles {
                fragment_titles_by_href
                    .insert((chapter.href.clone(), frag.clone()), frag_title.clone());
            }
            if let Some(p_idx) = chapter.primary_heading_unit
                && let Some(ref el_id) = chapter.units[p_idx].element_id
            {
                fragment_titles_by_href
                    .entry((chapter.href.clone(), el_id.clone()))
                    .or_insert_with(|| resolved.resolved_title.clone());
            }

            let raw = chapter.raw_xhtml.as_deref().with_context(|| {
                format!(
                    "Chapter {} ({}) lacks preservable XHTML source",
                    chapter.index, chapter.href
                )
            })?;
            let patched = patch_chapter_xhtml(chapter, raw, resolved, target_language)?;
            // Immediate XML sanity check on the patched chapter before packaging.
            let check_prep = prepare_xml_document(patched.as_bytes(), &chapter.href, true)?;
            parse_xml_strict(&check_prep.parse_view, &chapter.href).with_context(|| {
                format!(
                    "Patched XHTML failed XML well-formedness check: {}",
                    chapter.href
                )
            })?;
            overrides.insert(chapter.href.clone(), patched.into_bytes());
        }

        // Patch OPF metadata (language, title, author).
        let patched_opf = patch_opf_xml(
            &self.opf_raw,
            target_language,
            title_override,
            author_override,
        )?;
        let opf_prep = prepare_xml_document(patched_opf.as_bytes(), &self.opf_path, false)?;
        parse_xml_strict(&opf_prep.parse_view, &self.opf_path)
            .context("Patched OPF failed XML validation")?;
        overrides.insert(self.opf_path.clone(), patched_opf.into_bytes());

        // Patch NAV documents (only if not explicitly edited as a chapter above).
        for nav_href in &self.nav_paths {
            if overrides.contains_key(nav_href) {
                continue;
            }
            if let Some(nav_raw) = self.nav_raws.get(nav_href) {
                let patched_nav = patch_nav_xhtml(
                    nav_raw,
                    posix_dirname(nav_href),
                    &chapter_titles_by_href,
                    &fragment_titles_by_href,
                    target_language,
                    title_override,
                )?;
                let nav_prep = prepare_xml_document(patched_nav.as_bytes(), nav_href, true)?;
                parse_xml_strict(&nav_prep.parse_view, nav_href)
                    .with_context(|| format!("Patched NAV failed XML validation: {nav_href}"))?;
                overrides.insert(nav_href.clone(), patched_nav.into_bytes());
            }
        }

        // Patch NCX document if present.
        if let (Some(ncx_href), Some(ncx_raw)) = (&self.ncx_path, &self.ncx_raw) {
            let patched_ncx = patch_ncx_xml(
                ncx_raw,
                posix_dirname(ncx_href),
                &chapter_titles_by_href,
                &fragment_titles_by_href,
                title_override,
                author_override,
            )?;
            let ncx_prep = prepare_xml_document(patched_ncx.as_bytes(), ncx_href, true)?;
            parse_xml_strict(&ncx_prep.parse_view, ncx_href)
                .with_context(|| format!("Patched NCX failed XML validation: {ncx_href}"))?;
            overrides.insert(ncx_href.clone(), patched_ncx.into_bytes());
        }

        // Assemble ZIP entries preserving original archive order with `mimetype` guaranteed first.
        let mut out_entries: Vec<ZipOutEntry> = Vec::new();
        out_entries.push(ZipOutEntry {
            name: "mimetype".to_owned(),
            data: ZipOutData::Generated(EPUB_MIMETYPE.to_vec()),
            compress: false,
        });

        for name in source_archive.ordered_names() {
            if name == "mimetype" {
                continue;
            }
            let data = match overrides.remove(&name) {
                Some(replaced) => ZipOutData::Generated(replaced),
                None => ZipOutData::Source(name.clone()),
            };
            let compress = should_compress_entry(&name);
            out_entries.push(ZipOutEntry {
                name,
                data,
                compress,
            });
        }

        // Add any overrides not previously present (none expected in preserve mode, defensive).
        for (name, data) in overrides {
            let compress = should_compress_entry(&name);
            out_entries.push(ZipOutEntry {
                name,
                data: ZipOutData::Generated(data),
                compress,
            });
        }

        Ok(BuiltPackage {
            entries: out_entries,
            expected_images,
            expected_links,
            expected_chapters: self.chapters.len(),
        })
    }

    fn build_rebuilt_entries(
        &self,
        source_archive: &mut BudgetedArchive,
        resolved_map: &BTreeMap<usize, ResolvedChapter>,
        target_language: Option<&str>,
        title_override: Option<&str>,
        author_override: Option<&str>,
    ) -> Result<BuiltPackage> {
        let lang = target_language
            .or(self.metadata.language.as_deref())
            .unwrap_or("und");
        let book_title = title_override
            .or(self.metadata.title.as_deref())
            .unwrap_or("Untitled");
        let book_author = author_override.or(self.metadata.author.as_deref());
        let book_id = self
            .metadata
            .identifier
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                format!(
                    "urn:sha256:{}",
                    &self.source_sha256[..32.min(self.source_sha256.len())]
                )
            });

        // Select chapters to emit in rebuilt EPUB (skip redundant old TOC spine items;
        // fresh nav.xhtml + toc.ncx replace them cleanly).
        let kept_chapters: Vec<&Chapter> = self
            .chapters
            .iter()
            .filter(|ch| ch.kind != ChapterKind::Toc || resolved_map.contains_key(&ch.index))
            .collect();
        let kept_chapters = if kept_chapters.is_empty() {
            self.chapters.iter().collect::<Vec<_>>()
        } else {
            kept_chapters
        };

        // Map old chapter archive paths -> new rebuilt chapter archive paths.
        let mut old_to_new_chapter: HashMap<String, String> = HashMap::new();
        let mut new_chapter_paths: Vec<(usize, String)> = Vec::with_capacity(kept_chapters.len());
        for (seq, ch) in kept_chapters.iter().enumerate() {
            let new_href = format!("OEBPS/Text/chapter_{:04}.xhtml", seq + 1);
            old_to_new_chapter.insert(ch.href.clone(), new_href.clone());
            new_chapter_paths.push((ch.index, new_href));
        }

        // Collect all valid internal images (cover + chapter images), deduplicating cleanly.
        let mut image_map: HashMap<String, (String, String)> = HashMap::new(); // old_path -> (new_path, media_type)
        let mut image_order: Vec<String> = Vec::new();
        let mut next_img_idx = 1usize;
        let mut image_bytes = 0usize;

        let mut register_image = |old_path: &str,
                                  media_hint: Option<&str>,
                                  archive: &mut BudgetedArchive|
         -> Result<String> {
            if let Some((existing_new, _)) = image_map.get(old_path) {
                return Ok(existing_new.clone());
            }
            // Only signatures are needed for naming. The writer validates the entire member.
            let header = archive.image_header(old_path, &mut image_bytes)?;
            let mt = infer_image_media_type(old_path, media_hint, &self.manifest_by_href, &header);
            let ext = extension_for_media_type(&mt, old_path);
            let new_path = format!("OEBPS/Images/img_{:04}{ext}", next_img_idx);
            next_img_idx += 1;
            image_map.insert(old_path.to_owned(), (new_path.clone(), mt));
            image_order.push(old_path.to_owned());
            Ok(new_path)
        };

        let mut rebuilt_cover: Option<(String, String)> = None; // (manifest_id, new_archive_path)
        if let Some(ref cover_src) = self.metadata.cover_href
            && !self.obfuscated_paths.contains(cover_src)
            && source_archive.contains(cover_src)
        {
            let new_cover_path = register_image(
                cover_src,
                self.metadata.cover_media_type.as_deref(),
                source_archive,
            )?;
            rebuilt_cover = Some(("cover-image".to_owned(), new_cover_path));
        }

        let mut expected_images: Vec<(String, String)> = Vec::new();
        for (ch, (_, new_ch_href)) in kept_chapters.iter().zip(new_chapter_paths.iter()) {
            for img in &ch.images {
                if img.valid_in_archive
                    && !self.obfuscated_paths.contains(&img.archive_path)
                    && source_archive.contains(&img.archive_path)
                {
                    let new_img_path = register_image(
                        &img.archive_path,
                        img.media_type.as_deref(),
                        source_archive,
                    )?;
                    expected_images.push((new_ch_href.clone(), new_img_path));
                }
            }
        }

        // Render each rebuilt chapter XHTML.
        let mut chapter_files: Vec<(String, String, String, bool, Vec<u8>)> = Vec::new(); // (id, href, title, linear, bytes)
        for (seq, (ch, (_, new_ch_href))) in kept_chapters
            .iter()
            .zip(new_chapter_paths.iter())
            .enumerate()
        {
            let resolved = resolved_map.get(&ch.index);
            let ch_title = resolved
                .map(|r| r.resolved_title.clone())
                .unwrap_or_else(|| ch.title.clone());
            let xhtml = render_rebuilt_chapter_xhtml(
                ch,
                resolved,
                &ch_title,
                lang,
                &old_to_new_chapter,
                &image_map,
            );
            let item_id = format!("ch{:04}", seq + 1);
            chapter_files.push((
                item_id,
                new_ch_href.clone(),
                ch_title,
                ch.linear,
                xhtml.into_bytes(),
            ));
        }

        // Build CSS, NAV, NCX, OPF, and container.xml.
        let css = b"body { font-family: serif; line-height: 1.65; margin: 1.2em; }\n\
h1, h2, h3, h4, h5, h6 { line-height: 1.3; margin-top: 1.2em; }\n\
figure.noveloud-image { text-align: center; margin: 1em 0; }\n\
figure.noveloud-image img { max-width: 100%; height: auto; }\n\
aside[epub|type~=\"footnote\"] { font-size: 0.92em; border-top: 1px solid #ccc; margin-top: 1.2em; padding-top: 0.6em; }\n\
blockquote { margin: 1em 1.5em; font-style: italic; }\n"
            .to_vec();

        let nav_xhtml = render_rebuilt_nav_xhtml(book_title, lang, &chapter_files);
        let ncx_xml = render_rebuilt_ncx_xml(&book_id, book_title, book_author, &chapter_files);
        let opf_xml = render_rebuilt_opf_xml(
            &book_id,
            book_title,
            book_author,
            lang,
            &self.metadata,
            rebuilt_cover.as_ref(),
            &image_order,
            &image_map,
            &chapter_files,
        );
        let container_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/package.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>
"#
        .to_vec();

        let mut out_entries: Vec<ZipOutEntry> = vec![
            ZipOutEntry {
                name: "mimetype".to_owned(),
                data: ZipOutData::Generated(EPUB_MIMETYPE.to_vec()),
                compress: false,
            },
            ZipOutEntry {
                name: "META-INF/container.xml".to_owned(),
                data: ZipOutData::Generated(container_xml),
                compress: true,
            },
            ZipOutEntry {
                name: "OEBPS/package.opf".to_owned(),
                data: ZipOutData::Generated(opf_xml.into_bytes()),
                compress: true,
            },
            ZipOutEntry {
                name: "OEBPS/nav.xhtml".to_owned(),
                data: ZipOutData::Generated(nav_xhtml.into_bytes()),
                compress: true,
            },
            ZipOutEntry {
                name: "OEBPS/toc.ncx".to_owned(),
                data: ZipOutData::Generated(ncx_xml.into_bytes()),
                compress: true,
            },
            ZipOutEntry {
                name: "OEBPS/Styles/noveloud.css".to_owned(),
                data: ZipOutData::Generated(css),
                compress: true,
            },
        ];

        for old_img in image_order {
            if let Some((new_path, _)) = image_map.get(&old_img) {
                out_entries.push(ZipOutEntry {
                    name: new_path.clone(),
                    data: ZipOutData::Source(old_img),
                    compress: should_compress_entry(new_path),
                });
            }
        }
        let mut expected_links = Vec::with_capacity(chapter_files.len());
        for (_, href, _, _, bytes) in chapter_files {
            expected_links.push(href.clone());
            out_entries.push(ZipOutEntry {
                name: href,
                data: ZipOutData::Generated(bytes),
                compress: true,
            });
        }

        Ok(BuiltPackage {
            entries: out_entries,
            expected_images,
            expected_links,
            expected_chapters: kept_chapters.len(),
        })
    }
}

// ---------------------------------------------------------------------------
// Bounded ZIP reader wrapper & safe ZIP writer
// ---------------------------------------------------------------------------

struct BudgetedArchive {
    archive: ZipArchive,
    total_read: usize,
}

impl BudgetedArchive {
    fn open(path: &Path) -> Result<Self> {
        let meta = fs::metadata(path)
            .with_context(|| format!("Failed to inspect EPUB: {}", path.display()))?;
        ensure!(
            meta.len() <= MAX_TOTAL_EPUB_BYTES as u64,
            "EPUB archive exceeds safety size limit: {}",
            path.display()
        );
        let archive = ZipArchive::open(path, MAX_TOTAL_EPUB_BYTES as u64)?;
        ensure!(
            archive.members.len() <= MAX_EPUB_ENTRIES,
            "EPUB archive exceeds maximum entry count ({MAX_EPUB_ENTRIES})"
        );
        Ok(Self {
            archive,
            total_read: 0,
        })
    }

    fn contains(&self, path: &str) -> bool {
        self.archive.members.contains_key(path)
    }

    fn ordered_names(&self) -> Vec<String> {
        let mut items: Vec<&ZipMember> = self.archive.members.values().collect();
        items.sort_by_key(|m| m.local_header_offset);
        items.into_iter().map(|m| m.name.clone()).collect()
    }

    fn member_with_limit(
        &self,
        path: &str,
        max_bytes: usize,
        used: usize,
    ) -> Result<(ZipMember, usize)> {
        let member = self
            .archive
            .members
            .get(path)
            .with_context(|| format!("Archive member not found: {path}"))?
            .clone();
        let remaining = MAX_TOTAL_EPUB_BYTES.saturating_sub(used);
        if remaining == 0
            || (member.uncompressed_size <= max_bytes as u64
                && member.uncompressed_size > remaining as u64)
        {
            bail!("EPUB uncompressed content exceeds safety limit");
        }
        Ok((member, max_bytes.min(remaining)))
    }

    fn image_header(&mut self, path: &str, image_bytes: &mut usize) -> Result<Vec<u8>> {
        // Preflight unique images against the source budget. The writer counts and
        // validates the full payload once, including the bytes inspected here.
        let (member, limit) = self.member_with_limit(path, MAX_ASSET_BYTES, *image_bytes)?;
        let header = self.archive.read_member_prefix(&member, limit, 12)?;
        *image_bytes += member.uncompressed_size as usize;
        Ok(header)
    }

    fn read(&mut self, path: &str, max_bytes: usize) -> Result<Vec<u8>> {
        self.consume(path, max_bytes, ZipArchive::read_member)
    }

    fn copy_asset(&mut self, path: &str, writer: &mut impl Write) -> Result<()> {
        self.consume(path, MAX_ASSET_BYTES, |archive, member, limit| {
            archive.copy_member(member, limit, writer)
        })
    }

    fn consume<T>(
        &mut self,
        path: &str,
        max_bytes: usize,
        read: impl FnOnce(&mut ZipArchive, &ZipMember, usize) -> Result<T>,
    ) -> Result<T> {
        let (member, limit) = self.member_with_limit(path, max_bytes, self.total_read)?;
        match read(&mut self.archive, &member, limit) {
            Ok(data) => {
                // Both readers check the decoded size against the central directory.
                self.total_read = self
                    .total_read
                    .saturating_add(member.uncompressed_size as usize);
                ensure!(
                    self.total_read <= MAX_TOTAL_EPUB_BYTES,
                    "EPUB uncompressed content exceeds safety limit"
                );
                Ok(data)
            }
            Err(err) => {
                if limit < max_bytes && err.to_string().contains("exceeds") {
                    bail!("EPUB uncompressed content exceeds safety limit");
                }
                Err(err)
            }
        }
    }
}

enum ZipOutData {
    Generated(Vec<u8>),
    Source(String),
}

enum Payload<'a> {
    Buffered(Cow<'a, [u8]>),
    Copy(&'a str),
}

struct ZipOutEntry {
    name: String,
    data: ZipOutData,
    compress: bool,
}

fn should_compress_entry(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !(lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".png")
        || lower.ends_with(".gif")
        || lower.ends_with(".webp")
        || lower.ends_with(".woff")
        || lower.ends_with(".woff2")
        || lower.ends_with(".mp3")
        || lower.ends_with(".mp4")
        || lower.ends_with(".m4a"))
}

fn write_epub_zip<W: Write>(
    writer: &mut W,
    entries: &[ZipOutEntry],
    source: &mut BudgetedArchive,
    strategy: ExportStrategy,
) -> Result<()> {
    ensure!(
        !entries.is_empty() && entries[0].name == "mimetype" && !entries[0].compress,
        "EPUB archive must start with an uncompressed mimetype entry"
    );
    ensure!(
        entries.len() <= MAX_EPUB_ENTRIES && entries.len() < u16::MAX as usize,
        "EPUB archive entry count exceeds safe ZIP limits"
    );

    let mut seen: HashSet<&str> = HashSet::with_capacity(entries.len());
    let mut central: Vec<u8> = Vec::new();
    let mut offset: u64 = 0;
    let mut total_bytes = 0usize;

    // Fixed valid DOS date (1980-01-01 00:00:00) for reproducible valid headers.
    const DOS_TIME: u16 = 0x0000;
    const DOS_DATE: u16 = 0x0021;

    for (idx, entry) in entries.iter().enumerate() {
        ensure!(
            !entry.name.is_empty()
                && !entry.name.starts_with('/')
                && !entry.name.contains('\\')
                && !entry.name.contains('\0'),
            "Unsafe ZIP entry path: {:?}",
            entry.name
        );
        let normalized = normalize_posix_path(&entry.name)
            .with_context(|| format!("Invalid ZIP entry path: {:?}", entry.name))?;
        ensure!(
            normalized == entry.name,
            "Unnormalized ZIP entry path: {:?}",
            entry.name
        );
        ensure!(
            seen.insert(entry.name.as_str()),
            "Duplicate ZIP entry: {}",
            entry.name
        );

        let mut payload = match &entry.data {
            ZipOutData::Generated(bytes) => Payload::Buffered(Cow::Borrowed(bytes)),
            ZipOutData::Source(path) if !entry.compress => Payload::Copy(path),
            ZipOutData::Source(path) => {
                Payload::Buffered(Cow::Owned(source.read(path, MAX_ASSET_BYTES)?))
            }
        };
        let (size, crc) = match &payload {
            Payload::Buffered(bytes) => (bytes.len(), crc32fast::hash(bytes)),
            Payload::Copy(path) => {
                // The local record precedes the payload. Check these declarations
                // against the decoded bytes as we copy to the staging file.
                let (member, limit) =
                    source.member_with_limit(path, MAX_ASSET_BYTES, source.total_read)?;
                ensure!(
                    member.uncompressed_size <= limit as u64,
                    "Archive member exceeds size limit: {path}"
                );
                (member.uncompressed_size as usize, member.crc32)
            }
        };
        total_bytes = total_bytes.saturating_add(size);
        ensure!(
            total_bytes <= MAX_TOTAL_EPUB_BYTES,
            "{} EPUB exceeds safety size budget ({MAX_TOTAL_EPUB_BYTES} bytes)",
            match strategy {
                ExportStrategy::PreservedInPlace => "Exported",
                ExportStrategy::RebuiltStandard => "Rebuilt",
            }
        );

        let local_offset = u32::try_from(offset)
            .context("ZIP archive offset exceeds 32-bit standard ZIP limit")?;
        let uncomp_len =
            u32::try_from(size).context("ZIP entry uncompressed size exceeds 32-bit limit")?;
        let mut method = 0u16;
        if entry.compress
            && let Payload::Buffered(bytes) = &mut payload
        {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(bytes)?;
            let deflated = enc.finish()?;
            if deflated.len() < size {
                method = 8;
                *bytes = Cow::Owned(deflated);
            }
        }
        let comp_len = match &payload {
            Payload::Buffered(bytes) => u32::try_from(bytes.len())
                .context("ZIP entry compressed size exceeds 32-bit limit")?,
            Payload::Copy(_) => uncomp_len,
        };

        let name_bytes = entry.name.as_bytes();
        let name_len = u16::try_from(name_bytes.len())
            .context("ZIP entry filename length exceeds 16-bit limit")?;
        // EPUB OCF spec requires clean flags (0) and 0 extra bytes on `mimetype`.
        let flags: u16 = if idx == 0 { 0 } else { 1 << 11 };

        // Local file header (30 bytes + name + payload)
        let mut lfh = [0u8; 30];
        lfh[0..4].copy_from_slice(&0x0403_4b50u32.to_le_bytes());
        lfh[4..6].copy_from_slice(&20u16.to_le_bytes());
        lfh[6..8].copy_from_slice(&flags.to_le_bytes());
        lfh[8..10].copy_from_slice(&method.to_le_bytes());
        lfh[10..12].copy_from_slice(&DOS_TIME.to_le_bytes());
        lfh[12..14].copy_from_slice(&DOS_DATE.to_le_bytes());
        lfh[14..18].copy_from_slice(&crc.to_le_bytes());
        lfh[18..22].copy_from_slice(&comp_len.to_le_bytes());
        lfh[22..26].copy_from_slice(&uncomp_len.to_le_bytes());
        lfh[26..28].copy_from_slice(&name_len.to_le_bytes());
        lfh[28..30].copy_from_slice(&0u16.to_le_bytes());

        writer.write_all(&lfh)?;
        writer.write_all(name_bytes)?;
        match payload {
            Payload::Buffered(bytes) => writer.write_all(&bytes)?,
            Payload::Copy(path) => source.copy_asset(path, writer)?,
        }
        offset = offset
            .checked_add(30 + name_bytes.len() as u64 + u64::from(comp_len))
            .context("ZIP size overflow")?;

        // Central directory header (46 bytes + name)
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&flags.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&DOS_TIME.to_le_bytes());
        central.extend_from_slice(&DOS_DATE.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&comp_len.to_le_bytes());
        central.extend_from_slice(&uncomp_len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = u32::try_from(offset).context("ZIP central directory offset overflow")?;
    let cd_size = u32::try_from(central.len()).context("ZIP central directory size overflow")?;
    let count = u16::try_from(entries.len()).context("ZIP entry count overflow")?;

    writer.write_all(&central)?;

    // End of Central Directory (22 bytes)
    writer.write_all(&0x0605_4b50u32.to_le_bytes())?;
    writer.write_all(&0u16.to_le_bytes())?;
    writer.write_all(&0u16.to_le_bytes())?;
    writer.write_all(&count.to_le_bytes())?;
    writer.write_all(&count.to_le_bytes())?;
    writer.write_all(&cd_size.to_le_bytes())?;
    writer.write_all(&cd_offset.to_le_bytes())?;
    writer.write_all(&0u16.to_le_bytes())?;
    Ok(())
}

fn verify_exported_epub(
    temp_path: &Path,
    expected_images: &[(String, String)],
    expected_links: &[String],
    expected_chapters: usize,
    expected_language: Option<&str>,
) -> Result<String> {
    // 1. Verify raw `mimetype` local header at offset 0 (OCF 3.2 spec).
    {
        let mut f = File::open(temp_path)?;
        let mut lfh = [0u8; 30];
        f.read_exact(&mut lfh)?;
        ensure!(
            u32::from_le_bytes([lfh[0], lfh[1], lfh[2], lfh[3]]) == 0x0403_4b50,
            "Exported EPUB does not start with a ZIP local file header"
        );
        let method = u16::from_le_bytes([lfh[8], lfh[9]]);
        let name_len = u16::from_le_bytes([lfh[26], lfh[27]]);
        let extra_len = u16::from_le_bytes([lfh[28], lfh[29]]);
        ensure!(
            method == 0 && name_len == 8 && extra_len == 0,
            "Exported EPUB mimetype entry must be first, uncompressed, with no extra field"
        );
        let mut name_and_data = vec![0u8; 8 + EPUB_MIMETYPE.len()];
        f.seek(SeekFrom::Start(30))?;
        f.read_exact(&mut name_and_data)?;
        ensure!(
            &name_and_data[..8] == b"mimetype" && &name_and_data[8..] == EPUB_MIMETYPE,
            "Exported EPUB mimetype header/payload mismatch"
        );
    }

    // 2. Verify every ZIP entry decompresses with valid CRC-32 within total size budget.
    let mut archive = BudgetedArchive::open(temp_path)?;
    for name in archive.ordered_names() {
        archive.copy_asset(&name, &mut std::io::sink())?;
    }

    // 3. Re-open with `Document::open` to verify container, OPF, spine, NAV, NCX, and all XHTML.
    let reopened = Document::open(temp_path)
        .context("Post-write verification failed: exported EPUB could not be reopened")?;
    ensure!(
        reopened.chapters.len() == expected_chapters,
        "Post-write verification failed: expected {} chapters, reopened {}",
        expected_chapters,
        reopened.chapters.len()
    );
    ensure!(
        !reopened.needs_rebuild(),
        "Post-write verification failed: exported EPUB has preservation/XML issues: {:?}",
        reopened.issues
    );

    // 4. Verify all manifest hrefs exist in the archive.
    for href in reopened.manifest_by_href.keys() {
        ensure!(
            archive.contains(href),
            "Post-write verification failed: manifest asset missing from ZIP: {href}"
        );
    }

    // 5. Verify no valid internal images were silently dropped.
    let mut actual_images_by_chapter: HashMap<&str, HashSet<&str>> = HashMap::new();
    for ch in &reopened.chapters {
        let entry = actual_images_by_chapter
            .entry(ch.href.as_str())
            .or_default();
        for img in &ch.images {
            if img.valid_in_archive {
                entry.insert(img.archive_path.as_str());
            }
        }
    }
    for (ch_href, img_path) in expected_images {
        ensure!(
            archive.contains(img_path),
            "Post-write verification failed: expected image missing from ZIP: {img_path}"
        );
        let present = actual_images_by_chapter
            .get(ch_href.as_str())
            .is_some_and(|set| set.contains(img_path.as_str()));
        ensure!(
            present,
            "Post-write verification failed: image {img_path} lost from chapter {ch_href}"
        );
    }

    // 5b. Verify all expected internal link targets and NAV/NCX targets exist in the archive.
    for target in expected_links {
        ensure!(
            archive.contains(target),
            "Post-write verification failed: expected internal link target missing from ZIP: {target}"
        );
    }
    for nav_href in &reopened.nav_paths {
        if let Some(nav_raw) = reopened.nav_raws.get(nav_href) {
            let nav_prep = prepare_xml_document(nav_raw.as_bytes(), nav_href, true)?;
            let nav_doc = parse_xml_strict(&nav_prep.parse_view, nav_href)?;
            let nav_base = posix_dirname(nav_href);
            for a in nav_doc
                .descendants()
                .filter(|n| n.is_element() && n.tag_name().name() == "a")
            {
                if let Some(raw_href) = a.attribute("href")
                    && let Some((resolved, _)) = resolve_archive_href(nav_base, raw_href, true)?
                {
                    ensure!(
                        archive.contains(&resolved),
                        "Post-write verification failed: NAV link target missing from ZIP: {resolved}"
                    );
                }
            }
        }
    }
    if let (Some(ncx_href), Some(ncx_raw)) = (&reopened.ncx_path, &reopened.ncx_raw) {
        let ncx_prep = prepare_xml_document(ncx_raw.as_bytes(), ncx_href, true)?;
        let ncx_doc = parse_xml_strict(&ncx_prep.parse_view, ncx_href)?;
        let ncx_base = posix_dirname(ncx_href);
        for c in ncx_doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "content")
        {
            if let Some(raw_src) = c.attribute("src")
                && let Some((resolved, _)) = resolve_archive_href(ncx_base, raw_src, true)?
            {
                ensure!(
                    archive.contains(&resolved),
                    "Post-write verification failed: NCX target missing from ZIP: {resolved}"
                );
            }
        }
    }

    // 6. Verify target language propagated into OPF metadata when requested.
    if let Some(expected_lang) = expected_language {
        let expected_primary = expected_lang.split('-').next().unwrap_or(expected_lang);
        let actual = reopened.metadata.language.as_deref().unwrap_or("");
        let actual_primary = actual.split('-').next().unwrap_or(actual);
        ensure!(
            actual_primary.eq_ignore_ascii_case(expected_primary),
            "Post-write verification failed: expected OPF language {expected_lang:?}, got {actual:?}"
        );
    }

    Ok(reopened.source_sha256)
}

fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return ca == cb;
    }
    false
}

// ---------------------------------------------------------------------------
// Safe XML decoding, DOCTYPE masking, entity conversion, depth check & patching
// ---------------------------------------------------------------------------

struct PreparedXml {
    /// UTF-8 XML with standard HTML entities normalized to numeric refs and original DOCTYPE intact.
    normalized: String,
    /// Identical byte length to `normalized`, with safe DOCTYPE masked by ASCII spaces so
    /// `roxmltree` parses with `allow_dtd: false` while all byte ranges match `normalized`.
    parse_view: String,
}

fn prepare_xml_document(
    data: &[u8],
    label: &str,
    allow_html_entities: bool,
) -> Result<PreparedXml> {
    let decoded = decode_xml_utf8(data, label)?;
    let normalized = if allow_html_entities {
        normalize_html_named_entities(&decoded)
    } else {
        decoded
    };
    let parse_view = mask_safe_doctype(&normalized, label)?;
    debug_assert_eq!(normalized.len(), parse_view.len());
    Ok(PreparedXml {
        normalized,
        parse_view,
    })
}

fn mask_safe_doctype(xml: &str, label: &str) -> Result<String> {
    let mut out = xml.as_bytes().to_vec();
    let bytes = xml.as_bytes();
    let mut i = 0usize;

    // Scan XML prolog before the root element for any <!DOCTYPE ...>
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'<' {
            break;
        }
        if xml[i..].starts_with("<?") {
            let Some(rel) = xml[i + 2..].find("?>") else {
                break;
            };
            i += 2 + rel + 2;
            continue;
        }
        if xml[i..].starts_with("<!--") {
            let Some(rel) = xml[i + 4..].find("-->") else {
                break;
            };
            i += 4 + rel + 3;
            continue;
        }
        if xml[i..].len() >= 9 && xml[i..i + 9].eq_ignore_ascii_case("<!DOCTYPE") {
            let rest = &xml[i..];
            let matched = SAFE_HTML5_DOCTYPE_RE
                .find(rest)
                .or_else(|| SAFE_XHTML_PUBLIC_DOCTYPE_RE.find(rest))
                .or_else(|| SAFE_NCX_PUBLIC_DOCTYPE_RE.find(rest));
            let Some(m) = matched else {
                bail!("Unsafe XML DOCTYPE declaration in {label}");
            };
            for b in &mut out[i..i + m.end()] {
                *b = b' ';
            }
            i += m.end();
            continue;
        }
        break;
    }

    String::from_utf8(out).context("Internal UTF-8 error masking DOCTYPE")
}

fn parse_xml_strict<'a>(xml: &'a str, label: &str) -> Result<XmlDoc<'a>> {
    let opts = ParsingOptions {
        allow_dtd: false,
        ..ParsingOptions::default()
    };
    let doc = XmlDoc::parse_with_options(xml, opts)
        .with_context(|| format!("Malformed XML in {label}"))?;
    verify_xml_depth(&doc, label)?;
    Ok(doc)
}

fn verify_xml_depth(doc: &XmlDoc<'_>, label: &str) -> Result<()> {
    let mut stack: Vec<(Node<'_, '_>, usize)> = vec![(doc.root(), 0)];
    while let Some((node, depth)) = stack.pop() {
        ensure!(
            depth <= MAX_XML_DEPTH,
            "XML nesting depth exceeds safety limit ({MAX_XML_DEPTH}) in {label}"
        );
        for child in node.children() {
            if child.is_element() {
                stack.push((child, depth + 1));
            }
        }
    }
    Ok(())
}

fn normalize_html_named_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let bytes = input.as_bytes();
    let len = bytes.len();

    while i < len {
        if input[i..].starts_with("<!--") {
            if let Some(rel) = input[i + 4..].find("-->") {
                let end = i + 4 + rel + 3;
                out.push_str(&input[i..end]);
                i = end;
                continue;
            }
            out.push_str(&input[i..]);
            break;
        }
        if input[i..].starts_with("<![CDATA[") {
            if let Some(rel) = input[i + 9..].find("]]>") {
                let end = i + 9 + rel + 3;
                out.push_str(&input[i..end]);
                i = end;
                continue;
            }
            out.push_str(&input[i..]);
            break;
        }
        if bytes[i] == b'&' {
            let after = &input[i + 1..];
            if let Some(semi) = after.find(';')
                && semi > 0
                && semi <= 24
            {
                let name = &after[..semi];
                if let Some(codepoint) = html_named_entity_codepoint(name) {
                    out.push_str(&format!("&#{codepoint};"));
                    i += 1 + semi + 1;
                    continue;
                }
            }
            out.push('&');
            i += 1;
            continue;
        }
        let next_special = input[i..]
            .find(['&', '<'])
            .map(|rel| i + rel)
            .unwrap_or(len);
        if next_special == i {
            out.push(input[i..].chars().next().unwrap());
            i += input[i..].chars().next().unwrap().len_utf8();
        } else {
            out.push_str(&input[i..next_special]);
            i = next_special;
        }
    }
    out
}

fn html_named_entity_codepoint(name: &str) -> Option<u32> {
    // Leave XML built-in entities (&amp;, &lt;, &gt;, &quot;, &apos;) and numeric refs untouched.
    match name {
        "nbsp" => Some(0x00A0),
        "iexcl" => Some(0x00A1),
        "cent" => Some(0x00A2),
        "pound" => Some(0x00A3),
        "curren" => Some(0x00A4),
        "yen" => Some(0x00A5),
        "brvbar" => Some(0x00A6),
        "sect" => Some(0x00A7),
        "copy" => Some(0x00A9),
        "laquo" => Some(0x00AB),
        "shy" => Some(0x00AD),
        "reg" => Some(0x00AE),
        "deg" => Some(0x00B0),
        "plusmn" => Some(0x00B1),
        "para" => Some(0x00B6),
        "middot" => Some(0x00B7),
        "raquo" => Some(0x00BB),
        "frac14" => Some(0x00BC),
        "frac12" => Some(0x00BD),
        "frac34" => Some(0x00BE),
        "times" => Some(0x00D7),
        "divide" => Some(0x00F7),
        "ensp" => Some(0x2002),
        "emsp" => Some(0x2003),
        "thinsp" => Some(0x2009),
        "zwnj" => Some(0x200C),
        "zwj" => Some(0x200D),
        "ndash" => Some(0x2013),
        "mdash" => Some(0x2014),
        "lsquo" => Some(0x2018),
        "rsquo" => Some(0x2019),
        "sbquo" => Some(0x201A),
        "ldquo" => Some(0x201C),
        "rdquo" => Some(0x201D),
        "bdquo" => Some(0x201E),
        "dagger" => Some(0x2020),
        "Dagger" => Some(0x2021),
        "bull" => Some(0x2022),
        "hellip" => Some(0x2026),
        "lsaquo" => Some(0x2039),
        "rsaquo" => Some(0x203A),
        "euro" => Some(0x20AC),
        "trade" => Some(0x2122),
        "larr" => Some(0x2190),
        "uarr" => Some(0x2191),
        "rarr" => Some(0x2192),
        "darr" => Some(0x2193),
        "harr" => Some(0x2194),
        _ => None,
    }
}

fn sanitize_plain_text(raw: &str, preformatted: bool) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let cleaned: String = normalized
        .chars()
        .filter(|&ch| is_valid_xml_char(ch))
        .collect();
    if preformatted {
        cleaned
    } else {
        cleaned.trim().to_owned()
    }
}

fn is_valid_xml_char(ch: char) -> bool {
    let code = ch as u32;
    matches!(code, 0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF)
}

fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if !is_valid_xml_char(ch) {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_xml_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if !is_valid_xml_char(ch) {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn apply_patches(source: &str, mut patches: Vec<BytePatch>) -> Result<String> {
    if patches.is_empty() {
        return Ok(source.to_owned());
    }
    patches.sort_by_key(|p| (p.start, p.end));
    let mut prev_end = 0usize;
    for p in &patches {
        ensure!(
            p.start <= p.end && p.end <= source.len(),
            "Internal patch range out of bounds: {}..{} (len {})",
            p.start,
            p.end,
            source.len()
        );
        ensure!(
            source.is_char_boundary(p.start) && source.is_char_boundary(p.end),
            "Internal patch range not on UTF-8 char boundary: {}..{}",
            p.start,
            p.end
        );
        ensure!(
            prev_end <= p.start,
            "Internal overlapping patch ranges: prev_end={} > start={}",
            prev_end,
            p.start
        );
        prev_end = p.end;
    }

    let mut out = String::with_capacity(source.len());
    let mut cursor = 0usize;
    for p in patches {
        out.push_str(&source[cursor..p.start]);
        out.push_str(&p.replacement);
        cursor = p.end;
    }
    out.push_str(&source[cursor..]);
    Ok(out)
}

fn find_start_tag_end(xml: &str, start: usize) -> Option<usize> {
    let bytes = xml.as_bytes();
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn replace_element_inner_patch(
    xml: &str,
    node: Node<'_, '_>,
    escaped_text: &str,
) -> Result<BytePatch> {
    if let (Some(first), Some(last)) = (node.first_child(), node.last_child()) {
        return Ok(BytePatch {
            start: first.range().start,
            end: last.range().end,
            replacement: escaped_text.to_owned(),
        });
    }
    let range = node.range();
    let slice = &xml[range.clone()];
    if let Some(open_without_slash) = slice.strip_suffix("/>") {
        let qname = extract_raw_qname(open_without_slash);
        return Ok(BytePatch {
            start: range.start,
            end: range.end,
            replacement: format!("{open_without_slash}>{escaped_text}</{qname}>"),
        });
    }
    let gt = find_start_tag_end(xml, range.start)
        .context("Malformed XML element missing opening tag end")?;
    Ok(BytePatch {
        start: gt + 1,
        end: gt + 1,
        replacement: escaped_text.to_owned(),
    })
}

fn extract_raw_qname(open_tag: &str) -> &str {
    let trimmed = open_tag.strip_prefix('<').unwrap_or(open_tag).trim_start();
    trimmed
        .split(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
        .next()
        .unwrap_or("")
}

// ---------------------------------------------------------------------------
// Package parsing: encryption, container, OPF, NAV, NCX, cover
// ---------------------------------------------------------------------------

fn parse_encryption_xml(data: &[u8]) -> Result<HashSet<String>> {
    let prep = prepare_xml_document(data, "META-INF/encryption.xml", false)?;
    let doc = parse_xml_strict(&prep.parse_view, "META-INF/encryption.xml")?;
    let mut obfuscated = HashSet::new();

    for node in doc.descendants() {
        if node.tag_name().name() != "EncryptedData" {
            continue;
        }
        let mut algorithm = "";
        let mut uri = "";
        for child in node.descendants() {
            match child.tag_name().name() {
                "EncryptionMethod" => {
                    algorithm = child.attribute("Algorithm").unwrap_or("").trim();
                }
                "CipherReference" => {
                    uri = child.attribute("URI").unwrap_or("").trim();
                }
                _ => {}
            }
        }
        if algorithm != IDPF_OBFUSCATION && algorithm != ADOBE_OBFUSCATION {
            let alg_label = if algorithm.is_empty() {
                "unknown"
            } else {
                algorithm
            };
            bail!("Encrypted EPUB content is not supported ({alg_label})");
        }
        if let Some((resolved, _)) = resolve_archive_href("", uri, false)? {
            obfuscated.insert(resolved);
        }
    }
    Ok(obfuscated)
}

fn parse_container_xml(data: &[u8]) -> Result<String> {
    let prep = prepare_xml_document(data, "META-INF/container.xml", false)?;
    let doc = parse_xml_strict(&prep.parse_view, "META-INF/container.xml")?;
    let mut fallback: Option<String> = None;

    for node in doc.descendants() {
        if node.tag_name().name() != "rootfile" {
            continue;
        }
        let full_path = node.attribute("full-path").unwrap_or("").trim();
        if full_path.is_empty() {
            continue;
        }
        let media_type = node
            .attribute("media-type")
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if let Some((resolved, _)) = resolve_archive_href("", full_path, false)? {
            if media_type == "application/oebps-package+xml" {
                return Ok(resolved);
            }
            if fallback.is_none() {
                fallback = Some(resolved);
            }
        }
    }
    fallback.context("Invalid EPUB container.xml: missing OPF rootfile")
}

struct ParsedOpfFull {
    version: String,
    manifest: HashMap<String, ManifestEntry>,
    manifest_items: Vec<ManifestEntry>,
    manifest_by_href: HashMap<String, ManifestEntry>,
    spine_items: Vec<(String, bool)>,
    ncx_id: Option<String>,
    guide_non_reading: HashSet<String>,
    guide_cover_hrefs: Vec<String>,
    meta_cover_refs: Vec<String>,
    book_title: Option<String>,
    author: Option<String>,
    source_language: Option<String>,
    identifier: Option<String>,
    publisher: Option<String>,
    description: Option<String>,
    rights: Option<String>,
    date: Option<String>,
    subjects: Vec<String>,
    is_fixed_layout: bool,
}

fn parse_opf_full(data: &[u8], opf_dir: &str) -> Result<(String, ParsedOpfFull)> {
    let prep = prepare_xml_document(data, "OPF package", false)?;
    let doc = parse_xml_strict(&prep.parse_view, "OPF package")?;
    let root = doc.root_element();
    let version = root
        .attribute("version")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("3.0")
        .to_owned();

    let mut manifest: HashMap<String, ManifestEntry> = HashMap::new();
    let mut manifest_items: Vec<ManifestEntry> = Vec::new();
    let mut manifest_by_href: HashMap<String, ManifestEntry> = HashMap::new();
    let mut spine_items: Vec<(String, bool)> = Vec::new();
    let mut ncx_id: Option<String> = None;
    let mut guide_non_reading: HashSet<String> = HashSet::new();
    let mut guide_cover_hrefs: Vec<String> = Vec::new();
    let mut meta_cover_refs: Vec<String> = Vec::new();
    let mut languages: Vec<String> = Vec::new();
    let mut author = None;
    let mut identifier = None;
    let mut publisher = None;
    let mut description = None;
    let mut rights = None;
    let mut date = None;
    let mut subjects: Vec<String> = Vec::new();
    let mut raw_titles: Vec<(String, String, usize)> = Vec::new();
    let mut title_types: HashMap<String, String> = HashMap::new();
    let mut display_seqs: HashMap<String, u64> = HashMap::new();
    let mut is_fixed_layout = false;

    for elem in root.children().filter(|n| n.is_element()) {
        match elem.tag_name().name() {
            "manifest" => {
                for child in elem.children().filter(|n| n.is_element()) {
                    if child.tag_name().name() != "item" {
                        continue;
                    }
                    let item_id = child.attribute("id").unwrap_or("").trim();
                    let raw_href = child.attribute("href").unwrap_or("").trim();
                    if item_id.is_empty() || raw_href.is_empty() {
                        continue;
                    }
                    let Some((resolved, _)) = resolve_archive_href(opf_dir, raw_href, false)?
                    else {
                        continue;
                    };
                    let media_type = child
                        .attribute("media-type")
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    let properties: Vec<String> = child
                        .attribute("properties")
                        .unwrap_or("")
                        .split_whitespace()
                        .map(str::to_ascii_lowercase)
                        .collect();
                    let entry = ManifestEntry {
                        href: resolved.clone(),
                        media_type: media_type.clone(),
                        properties,
                    };
                    manifest_items.push(entry.clone());
                    manifest.insert(item_id.to_owned(), entry.clone());
                    match manifest_by_href.get(&resolved) {
                        Some(existing)
                            if !existing.media_type.is_empty() || media_type.is_empty() => {}
                        _ => {
                            manifest_by_href.insert(resolved, entry);
                        }
                    }
                }
            }
            "spine" => {
                let raw_toc = elem.attribute("toc").unwrap_or("").trim();
                ncx_id = (!raw_toc.is_empty()).then(|| raw_toc.to_owned());
                for child in elem.children().filter(|n| n.is_element()) {
                    if child.tag_name().name() != "itemref" {
                        continue;
                    }
                    let idref = child.attribute("idref").unwrap_or("").trim();
                    if !idref.is_empty() {
                        let nonlinear = child
                            .attribute("linear")
                            .unwrap_or("")
                            .trim()
                            .eq_ignore_ascii_case("no");
                        let props = child.attribute("properties").unwrap_or("");
                        if props
                            .split_whitespace()
                            .any(|p| p.eq_ignore_ascii_case("rendition:layout-pre-paginated"))
                        {
                            is_fixed_layout = true;
                        }
                        spine_items.push((idref.to_owned(), nonlinear));
                    }
                }
            }
            "guide" => {
                for child in elem.children().filter(|n| n.is_element()) {
                    if child.tag_name().name() != "reference" {
                        continue;
                    }
                    let ref_type = child
                        .attribute("type")
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    let raw_href = child.attribute("href").unwrap_or("").trim();
                    if is_non_reading_type(&ref_type)
                        && !raw_href.is_empty()
                        && let Some((resolved, _)) = resolve_archive_href(opf_dir, raw_href, true)?
                    {
                        guide_non_reading.insert(resolved.clone());
                        if matches!(ref_type.as_str(), "cover" | "doc-cover")
                            && !guide_cover_hrefs.contains(&resolved)
                        {
                            guide_cover_hrefs.push(resolved);
                        }
                    }
                }
            }
            "metadata" => {
                let mut meta_nodes: Vec<Node<'_, '_>> = Vec::new();
                for child in elem.children().filter(|n| n.is_element()) {
                    if matches!(child.tag_name().name(), "dc-metadata" | "x-metadata") {
                        meta_nodes.extend(child.children().filter(|n| n.is_element()));
                    } else {
                        meta_nodes.push(child);
                    }
                }
                for child in meta_nodes {
                    let name = child.tag_name().name();
                    let ns = child.tag_name().namespace();
                    let is_dc = ns.is_none_or(|n| n == DC_NAMESPACE);
                    match name {
                        "language" if is_dc => {
                            let cleaned = node_iter_text(child)
                                .replace('_', "-")
                                .trim()
                                .to_ascii_lowercase();
                            if cleaned.is_empty() || !LANG_TAG_RE.is_match(&cleaned) {
                                continue;
                            }
                            let primary = cleaned.split('-').next().unwrap_or("");
                            if is_ignored_language(&cleaned) || is_ignored_language(primary) {
                                continue;
                            }
                            if !languages.contains(&cleaned) {
                                languages.push(cleaned);
                            }
                        }
                        "creator" if author.is_none() && is_dc => {
                            let val = clean_metadata_text(&node_iter_text(child));
                            if !val.is_empty() {
                                author = Some(val.chars().take(256).collect());
                            }
                        }
                        "identifier" if identifier.is_none() && is_dc => {
                            let val = clean_metadata_text(&node_iter_text(child));
                            if !val.is_empty() {
                                identifier = Some(val);
                            }
                        }
                        "publisher" if publisher.is_none() && is_dc => {
                            let val = clean_metadata_text(&node_iter_text(child));
                            if !val.is_empty() {
                                publisher = Some(val);
                            }
                        }
                        "description" if description.is_none() && is_dc => {
                            let val = clean_metadata_text(&node_iter_text(child));
                            if !val.is_empty() {
                                description = Some(val);
                            }
                        }
                        "rights" if rights.is_none() && is_dc => {
                            let val = clean_metadata_text(&node_iter_text(child));
                            if !val.is_empty() {
                                rights = Some(val);
                            }
                        }
                        "date" if date.is_none() && is_dc => {
                            let val = clean_metadata_text(&node_iter_text(child));
                            if !val.is_empty() {
                                date = Some(val);
                            }
                        }
                        "subject" if is_dc => {
                            let val = clean_metadata_text(&node_iter_text(child));
                            if !val.is_empty() && !subjects.contains(&val) {
                                subjects.push(val);
                            }
                        }
                        "title" if is_dc => {
                            let cleaned = clean_metadata_text(&node_iter_text(child));
                            if !cleaned.is_empty() {
                                let title_id = xml_element_id(child).unwrap_or_default();
                                let idx = raw_titles.len();
                                raw_titles.push((title_id, cleaned, idx));
                            }
                        }
                        "meta" => {
                            let meta_name = child
                                .attribute("name")
                                .unwrap_or("")
                                .trim()
                                .to_ascii_lowercase();
                            if meta_name == "cover" {
                                let content = child.attribute("content").unwrap_or("").trim();
                                if !content.is_empty()
                                    && !meta_cover_refs.iter().any(|c| c == content)
                                {
                                    meta_cover_refs.push(content.to_owned());
                                }
                            } else if meta_name == "fixed-layout"
                                && child
                                    .attribute("content")
                                    .unwrap_or("")
                                    .trim()
                                    .eq_ignore_ascii_case("true")
                            {
                                is_fixed_layout = true;
                            }
                            let prop = child
                                .attribute("property")
                                .unwrap_or("")
                                .trim()
                                .to_ascii_lowercase();
                            let val =
                                clean_metadata_text(&node_iter_text(child)).to_ascii_lowercase();
                            if prop == "rendition:layout" && val == "pre-paginated" {
                                is_fixed_layout = true;
                            }
                            let refines = child.attribute("refines").unwrap_or("").trim();
                            if let Some(rest) = refines.strip_prefix('#') {
                                let ref_id = rest.trim();
                                if !ref_id.is_empty() && !prop.is_empty() {
                                    if prop == "title-type" && !val.is_empty() {
                                        title_types.entry(ref_id.to_owned()).or_insert(val);
                                    } else if prop == "display-seq"
                                        && let Some(seq) = parse_optional_display_seq(&val)
                                    {
                                        display_seqs.entry(ref_id.to_owned()).or_insert(seq);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    let source_language = if !languages.is_empty() {
        let primaries: HashSet<&str> = languages
            .iter()
            .map(|l| l.split('-').next().unwrap_or(""))
            .collect();
        if primaries.len() == 1 {
            Some(languages[0].clone())
        } else {
            None
        }
    } else {
        None
    };

    Ok((
        prep.normalized,
        ParsedOpfFull {
            version,
            manifest,
            manifest_items,
            manifest_by_href,
            spine_items,
            ncx_id,
            guide_non_reading,
            guide_cover_hrefs,
            meta_cover_refs,
            book_title: select_book_title(&raw_titles, &title_types, &display_seqs),
            author,
            source_language,
            identifier,
            publisher,
            description,
            rights,
            date,
            subjects,
            is_fixed_layout,
        },
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavKind {
    Toc,
    Landmarks,
    Other,
    FallbackToc,
}

struct ParsedNav {
    titles: HashMap<String, String>,
    non_reading_paths: HashSet<String>,
    cover_paths: Vec<String>,
}

fn extract_nav_from_xml(
    doc: &XmlDoc<'_>,
    base_dir: &str,
    referenced_fragments: &mut HashMap<String, HashSet<String>>,
) -> Result<ParsedNav> {
    let mut toc_links: Vec<(String, String, NavKind, bool)> = Vec::new();
    let mut non_reading_paths: HashSet<String> = HashSet::new();
    let mut cover_paths: Vec<String> = Vec::new();

    for node in doc.descendants().filter(|n| n.is_element()) {
        if node.tag_name().name() != "nav" {
            continue;
        }
        let types = collect_semantic_types(node);
        let kind = if types.iter().any(|t| t == "toc" || t == "doc-toc") {
            NavKind::Toc
        } else if types.iter().any(|t| t == "landmarks") {
            NavKind::Landmarks
        } else if types.iter().any(|t| is_non_reading_type(t)) {
            NavKind::Other
        } else {
            NavKind::FallbackToc
        };

        for link in node
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "a")
        {
            let raw_href = link.attribute("href").unwrap_or("").trim();
            if raw_href.is_empty() {
                continue;
            }
            let Some((resolved, fragment)) = resolve_archive_href(base_dir, raw_href, true)? else {
                continue;
            };
            if let Some(frag) = fragment.as_deref() {
                referenced_fragments
                    .entry(resolved.clone())
                    .or_default()
                    .insert(frag.to_owned());
            }
            match kind {
                NavKind::Landmarks => {
                    let link_types = collect_semantic_types(link);
                    if link_types.iter().any(|t| is_non_reading_type(t)) {
                        non_reading_paths.insert(resolved.clone());
                    }
                    if link_types
                        .iter()
                        .any(|t| matches!(t.as_str(), "cover" | "doc-cover"))
                        && !cover_paths.contains(&resolved)
                    {
                        cover_paths.push(resolved);
                    }
                }
                NavKind::Toc | NavKind::FallbackToc => {
                    let label = collapse_whitespace(&node_iter_text(link)).trim().to_owned();
                    if !label.is_empty() {
                        toc_links.push((resolved, label, kind, fragment.is_some()));
                    }
                }
                NavKind::Other => {}
            }
        }
    }

    Ok(finalize_nav_titles(
        toc_links,
        non_reading_paths,
        cover_paths,
    ))
}

fn parse_nav_tolerant(
    data: &[u8],
    base_dir: &str,
    referenced_fragments: &mut HashMap<String, HashSet<String>>,
) -> Result<ParsedNav> {
    let text = decode_text_bytes(data, None)
        .unwrap_or_else(|_| String::from_utf8_lossy(data).into_owned());
    let mut toc_links = Vec::new();
    let mut non_reading_paths = HashSet::new();
    let mut cover_paths = Vec::new();

    // Minimal tolerant <nav>/<a> scan for malformed NAV docs.
    static A_TAG_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?is)<a\b([^>]*)>(.*?)</a>"#).expect("valid a regex"));
    static HREF_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\bhref\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("valid href regex")
    });
    static TYPE_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\b(?:epub:type|role)\s*=\s*(?:"([^"]*)"|'([^']*)')"#)
            .expect("valid type regex")
    });

    for caps in A_TAG_RE.captures_iter(&text) {
        let attrs = &caps[1];
        let inner = strip_html_tags(&caps[2]);
        let Some(hcap) = HREF_RE.captures(attrs) else {
            continue;
        };
        let raw_href = hcap
            .get(1)
            .or_else(|| hcap.get(2))
            .map(|m| m.as_str())
            .unwrap_or("")
            .trim();
        let Some((resolved, fragment)) = resolve_archive_href(base_dir, raw_href, true)? else {
            continue;
        };
        if let Some(frag) = fragment.as_deref() {
            referenced_fragments
                .entry(resolved.clone())
                .or_default()
                .insert(frag.to_owned());
        }
        if let Some(tcap) = TYPE_RE.captures(attrs) {
            let tv = tcap
                .get(1)
                .or_else(|| tcap.get(2))
                .map(|m| m.as_str())
                .unwrap_or("");
            for tok in tv.split_whitespace().map(str::to_ascii_lowercase) {
                if is_non_reading_type(&tok) {
                    non_reading_paths.insert(resolved.clone());
                }
                if matches!(tok.as_str(), "cover" | "doc-cover") && !cover_paths.contains(&resolved)
                {
                    cover_paths.push(resolved.clone());
                }
            }
        }
        let label = collapse_whitespace(&inner).trim().to_owned();
        if !label.is_empty() {
            toc_links.push((resolved, label, NavKind::FallbackToc, fragment.is_some()));
        }
    }

    Ok(finalize_nav_titles(
        toc_links,
        non_reading_paths,
        cover_paths,
    ))
}

fn finalize_nav_titles(
    toc_links: Vec<(String, String, NavKind, bool)>,
    non_reading_paths: HashSet<String>,
    cover_paths: Vec<String>,
) -> ParsedNav {
    let has_explicit_toc = toc_links.iter().any(|item| item.2 == NavKind::Toc);
    let mut exact_titles: HashMap<String, String> = HashMap::new();
    let mut first_titles: HashMap<String, String> = HashMap::new();
    for (resolved, label, kind, has_fragment) in toc_links {
        if has_explicit_toc && kind != NavKind::Toc {
            continue;
        }
        first_titles
            .entry(resolved.clone())
            .or_insert_with(|| label.clone());
        if !has_fragment {
            exact_titles.entry(resolved).or_insert(label);
        }
    }
    let mut merged = first_titles;
    merged.extend(exact_titles);
    ParsedNav {
        titles: merged,
        non_reading_paths,
        cover_paths,
    }
}

fn extract_ncx_from_xml(
    doc: &XmlDoc<'_>,
    base_dir: &str,
    referenced_fragments: &mut HashMap<String, HashSet<String>>,
) -> Result<HashMap<String, String>> {
    let mut exact_titles: HashMap<String, String> = HashMap::new();
    let mut first_titles: HashMap<String, String> = HashMap::new();

    for node in doc.descendants().filter(|n| n.is_element()) {
        if node.tag_name().name() != "navPoint" {
            continue;
        }
        let mut label = String::new();
        let mut src = String::new();
        for child in node.children().filter(|n| n.is_element()) {
            match child.tag_name().name() {
                "navLabel" => {
                    for text_el in child.children().filter(|n| n.is_element()) {
                        if text_el.tag_name().name() == "text" {
                            label = collapse_whitespace(&node_iter_text(text_el))
                                .trim()
                                .to_owned();
                            break;
                        }
                    }
                }
                "content" => {
                    src = child.attribute("src").unwrap_or("").trim().to_owned();
                }
                _ => {}
            }
        }
        if label.is_empty() || src.is_empty() {
            continue;
        }
        let Some((resolved, fragment)) = resolve_archive_href(base_dir, &src, true)? else {
            continue;
        };
        if let Some(frag) = fragment.as_deref() {
            referenced_fragments
                .entry(resolved.clone())
                .or_default()
                .insert(frag.to_owned());
        }
        first_titles
            .entry(resolved.clone())
            .or_insert_with(|| label.clone());
        if fragment.is_none() {
            exact_titles.entry(resolved).or_insert(label);
        }
    }

    let mut merged = first_titles;
    merged.extend(exact_titles);
    Ok(merged)
}

fn collect_xml_fragment_targets(
    doc: &XmlDoc<'_>,
    doc_href: &str,
    referenced_fragments: &mut HashMap<String, HashSet<String>>,
) {
    let base_dir = posix_dirname(doc_href);
    for node in doc.descendants().filter(|n| n.is_element()) {
        if node.tag_name().name() == "a"
            && let Some(raw_href) = node.attribute("href")
        {
            let trimmed = raw_href.trim();
            if let Some(frag) = trimmed.strip_prefix('#') {
                if !frag.is_empty() {
                    referenced_fragments
                        .entry(doc_href.to_owned())
                        .or_default()
                        .insert(frag.to_owned());
                }
            } else if let Ok(Some((resolved, Some(frag)))) =
                resolve_archive_href(base_dir, trimmed, true)
            {
                referenced_fragments
                    .entry(resolved)
                    .or_default()
                    .insert(frag);
            }
        }
    }
}

fn discover_cover_ref(
    archive: &mut BudgetedArchive,
    obfuscated_paths: &HashSet<String>,
    opf_dir: &str,
    opf: &ParsedOpfFull,
    nav_cover_paths: &[String],
) -> (Option<String>, Option<String>) {
    let mut seen_wrappers = HashSet::new();
    let mut seen_images = HashSet::new();
    let mut wrapper_attempts = 0usize;
    let mut image_attempts = 0usize;

    let try_image = |href: &str,
                     mt_hint: &str,
                     archive: &mut BudgetedArchive,
                     seen_images: &mut HashSet<String>,
                     image_attempts: &mut usize|
     -> Option<(String, String)> {
        if seen_images.contains(href) || obfuscated_paths.contains(href) || !archive.contains(href)
        {
            return None;
        }
        seen_images.insert(href.to_owned());
        if *image_attempts >= MAX_COVER_IMAGE_ATTEMPTS {
            return None;
        }
        *image_attempts += 1;
        let mt = if mt_hint.is_empty() {
            opf.manifest_by_href
                .get(href)
                .map(|m| m.media_type.as_str())
                .unwrap_or("")
        } else {
            mt_hint
        };
        let data = archive.read(href, MAX_COVER_BYTES).ok()?;
        let is_png = data.starts_with(PNG_SIGNATURE) && data.len() > PNG_SIGNATURE.len();
        let is_jpg = data.starts_with(JPEG_SIGNATURE) && data.len() >= 4;
        if is_png {
            Some((href.to_owned(), "image/png".to_owned()))
        } else if is_jpg {
            Some((href.to_owned(), "image/jpeg".to_owned()))
        } else if mt.starts_with("image/") && !data.is_empty() {
            Some((href.to_owned(), mt.to_owned()))
        } else {
            None
        }
    };

    let try_wrapper = |wrapper_href: &str,
                       archive: &mut BudgetedArchive,
                       seen_wrappers: &mut HashSet<String>,
                       seen_images: &mut HashSet<String>,
                       wrapper_attempts: &mut usize,
                       image_attempts: &mut usize|
     -> Option<(String, String)> {
        if seen_wrappers.contains(wrapper_href)
            || obfuscated_paths.contains(wrapper_href)
            || !archive.contains(wrapper_href)
            || *wrapper_attempts >= MAX_COVER_WRAPPER_ATTEMPTS
        {
            return None;
        }
        seen_wrappers.insert(wrapper_href.to_owned());
        *wrapper_attempts += 1;
        let bytes = archive.read(wrapper_href, MAX_META_BYTES).ok()?;
        let base_dir = posix_dirname(wrapper_href);
        let prep = prepare_xml_document(&bytes, wrapper_href, true).ok()?;
        let doc = parse_xml_strict(&prep.parse_view, wrapper_href).ok()?;
        for node in doc.descendants().filter(|n| n.is_element()) {
            let tag = node.tag_name().name();
            let raw_ref = if tag == "img" {
                node.attribute("src").unwrap_or("").trim()
            } else if tag == "image" {
                image_href_attr(node)
            } else {
                ""
            };
            if raw_ref.is_empty() {
                continue;
            }
            if let Ok(Some((resolved, _))) = resolve_archive_href(base_dir, raw_ref, true)
                && let Some(found) = try_image(&resolved, "", archive, seen_images, image_attempts)
            {
                return Some(found);
            }
        }
        None
    };

    // 1. EPUB 3 cover-image manifest property
    for item in &opf.manifest_items {
        if item.has_property("cover-image")
            && let Some((href, mt)) = try_image(
                &item.href,
                &item.media_type,
                archive,
                &mut seen_images,
                &mut image_attempts,
            )
        {
            return (Some(href), Some(mt));
        }
    }

    // 2. EPUB 2 <meta name="cover" content="..."/>
    for cover_ref in &opf.meta_cover_refs {
        if let Some(item) = opf.manifest.get(cover_ref) {
            let found = if item.is_html() {
                try_wrapper(
                    &item.href,
                    archive,
                    &mut seen_wrappers,
                    &mut seen_images,
                    &mut wrapper_attempts,
                    &mut image_attempts,
                )
            } else {
                try_image(
                    &item.href,
                    &item.media_type,
                    archive,
                    &mut seen_images,
                    &mut image_attempts,
                )
            };
            if let Some((href, mt)) = found {
                return (Some(href), Some(mt));
            }
            continue;
        }
        if let Ok(Some((resolved, _))) = resolve_archive_href(opf_dir, cover_ref, true) {
            let found = if is_html_extension(&resolved) {
                try_wrapper(
                    &resolved,
                    archive,
                    &mut seen_wrappers,
                    &mut seen_images,
                    &mut wrapper_attempts,
                    &mut image_attempts,
                )
            } else {
                try_image(
                    &resolved,
                    "",
                    archive,
                    &mut seen_images,
                    &mut image_attempts,
                )
            };
            if let Some((href, mt)) = found {
                return (Some(href), Some(mt));
            }
        }
    }

    // 3. OPF <guide> & NAV landmark cover references
    for href in opf.guide_cover_hrefs.iter().chain(nav_cover_paths.iter()) {
        let is_html = opf
            .manifest_by_href
            .get(href)
            .map(ManifestEntry::is_html)
            .unwrap_or_else(|| is_html_extension(href));
        let found = if is_html {
            try_wrapper(
                href,
                archive,
                &mut seen_wrappers,
                &mut seen_images,
                &mut wrapper_attempts,
                &mut image_attempts,
            )
        } else {
            try_image(href, "", archive, &mut seen_images, &mut image_attempts)
        };
        if let Some((h, mt)) = found {
            return (Some(h), Some(mt));
        }
    }

    (None, None)
}

// ---------------------------------------------------------------------------
// XHTML chapter extraction (strict XML tree walk + tolerant fallback)
// ---------------------------------------------------------------------------

struct ExtractedChapterData {
    units: Vec<TextUnit>,
    slots: Vec<UnitPatchSlot>,
    images: Vec<ImageRef>,
    links: Vec<LinkRef>,
    footnotes: Vec<FootnoteRef>,
    inline_noterefs: Vec<InlineNoteref>,
    first_heading: Option<String>,
    primary_heading_unit: Option<usize>,
    head_title: Option<String>,
    head_title_range: Option<Range<usize>>,
    head_title_self_closing: bool,
    html_lang_patch: Option<HtmlLangInfo>,
    is_non_reading: bool,
    body_types: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn extract_chapter_xml(
    doc: &XmlDoc<'_>,
    xml: &str,
    chapter_index: usize,
    spine_index: usize,
    href: &str,
    base_dir: &str,
    archive: &BudgetedArchive,
    obfuscated_paths: &HashSet<String>,
    manifest_by_href: &HashMap<String, ManifestEntry>,
    referenced_fragments: &HashSet<String>,
    issues: &mut Vec<PreservationIssue>,
) -> ExtractedChapterData {
    let root = doc.root_element();
    let mut is_non_reading = false;
    let mut body_types: Vec<String> = Vec::new();

    for t in collect_semantic_types(root) {
        if is_non_reading_type(&t) {
            is_non_reading = true;
        }
        body_types.push(t);
    }

    // Locate <html xml:lang / lang> for updating language on export.
    let html_lang_patch = find_start_tag_end(xml, root.range().start).map(|gt| {
        let mut xml_lang_value_range = None;
        let mut lang_value_range = None;
        for attr in root.attributes() {
            if attr.name() == "lang" && attr.namespace() == Some(roxmltree::NS_XML_URI) {
                xml_lang_value_range = Some(attr.range_value());
            } else if attr.name() == "lang" && attr.namespace().is_none() {
                lang_value_range = Some(attr.range_value());
            }
        }
        HtmlLangInfo {
            xml_lang_value_range,
            lang_value_range,
            open_tag_insert_pos: gt,
        }
    });

    // Locate <head><title>.
    let mut head_title: Option<String> = None;
    let mut head_title_range: Option<Range<usize>> = None;
    let mut head_title_self_closing = false;
    if let Some(head) = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "head")
    {
        for child in head.children().filter(|n| n.is_element()) {
            if child.tag_name().name() == "title" && head_title_range.is_none() {
                let text = collapse_whitespace(&node_iter_text(child))
                    .trim()
                    .to_owned();
                if !text.is_empty() {
                    head_title = Some(text);
                }
                head_title_self_closing = xml[child.range()].ends_with("/>");
                head_title_range = Some(child.range());
            } else if child.tag_name().name() == "script" {
                issues.push(PreservationIssue {
                    kind: PreservationIssueKind::ActiveScript,
                    href: href.to_owned(),
                    detail: "Chapter <head> contains a <script> element".to_owned(),
                });
            }
        }
    }

    let Some(body) = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "body")
    else {
        issues.push(PreservationIssue {
            kind: PreservationIssueKind::MissingBody,
            href: href.to_owned(),
            detail: "Chapter XHTML does not contain a <body> element".to_owned(),
        });
        return ExtractedChapterData {
            units: Vec::new(),
            slots: Vec::new(),
            images: Vec::new(),
            links: Vec::new(),
            footnotes: Vec::new(),
            inline_noterefs: Vec::new(),
            first_heading: None,
            primary_heading_unit: None,
            head_title,
            head_title_range,
            head_title_self_closing,
            html_lang_patch,
            is_non_reading,
            body_types,
        };
    };

    for t in collect_semantic_types(body) {
        if is_non_reading_type(&t) {
            is_non_reading = true;
        }
        body_types.push(t);
    }

    let mut ctx = XmlWalkContext {
        xml,
        chapter_index,
        spine_index,
        href,
        base_dir,
        archive,
        obfuscated_paths,
        manifest_by_href,
        referenced_fragments,
        issues,
        units: Vec::new(),
        slots: Vec::new(),
        images: Vec::new(),
        links: Vec::new(),
        footnotes: Vec::new(),
        inline_noterefs: Vec::new(),
        pending_barrier: None,
        pending_image_before: false,
        current_footnote: None,
        footnote_seq: 0,
        parent_group_seq: 0,
        first_heading: None,
        primary_heading_unit: None,
        seen_script_issue: false,
        seen_svg_text_issue: false,
    };

    ctx.walk_container(body, "body", UnitKind::Paragraph, false);

    ExtractedChapterData {
        units: ctx.units,
        slots: ctx.slots,
        images: ctx.images,
        links: ctx.links,
        footnotes: ctx.footnotes,
        inline_noterefs: ctx.inline_noterefs,
        first_heading: ctx.first_heading,
        primary_heading_unit: ctx.primary_heading_unit,
        head_title,
        head_title_range,
        head_title_self_closing,
        html_lang_patch,
        is_non_reading,
        body_types,
    }
}

struct XmlWalkContext<'a> {
    xml: &'a str,
    chapter_index: usize,
    spine_index: usize,
    href: &'a str,
    base_dir: &'a str,
    archive: &'a BudgetedArchive,
    obfuscated_paths: &'a HashSet<String>,
    manifest_by_href: &'a HashMap<String, ManifestEntry>,
    referenced_fragments: &'a HashSet<String>,
    issues: &'a mut Vec<PreservationIssue>,
    units: Vec<TextUnit>,
    slots: Vec<UnitPatchSlot>,
    images: Vec<ImageRef>,
    links: Vec<LinkRef>,
    footnotes: Vec<FootnoteRef>,
    inline_noterefs: Vec<InlineNoteref>,
    pending_barrier: Option<MergeBarrier>,
    pending_image_before: bool,
    current_footnote: Option<(String, usize)>, // (footnote_id, index in self.footnotes)
    footnote_seq: usize,
    parent_group_seq: usize,
    first_heading: Option<String>,
    primary_heading_unit: Option<usize>,
    seen_script_issue: bool,
    seen_svg_text_issue: bool,
}

impl<'a> XmlWalkContext<'a> {
    fn set_barrier(&mut self, barrier: MergeBarrier) {
        // Stronger barriers take precedence (Image > Footnote > Link > Structural).
        let rank = |b: MergeBarrier| match b {
            MergeBarrier::Image => 4,
            MergeBarrier::Footnote => 3,
            MergeBarrier::Link => 2,
            MergeBarrier::Structural => 1,
        };
        if self
            .pending_barrier
            .is_none_or(|cur| rank(barrier) > rank(cur))
        {
            self.pending_barrier = Some(barrier);
        }
    }

    fn record_image(&mut self, raw_src: &str, alt: Option<String>) {
        let trimmed = raw_src.trim();
        if trimmed.is_empty() {
            return;
        }
        let resolved = resolve_archive_href(self.base_dir, trimmed, true)
            .ok()
            .flatten()
            .map(|(p, _)| p);
        let (archive_path, valid_in_archive, media_type) = match resolved {
            Some(path) => {
                let valid = self.archive.contains(&path) && !self.obfuscated_paths.contains(&path);
                let mt = self
                    .manifest_by_href
                    .get(&path)
                    .map(|m| m.media_type.clone())
                    .filter(|s| !s.is_empty());
                (path, valid, mt)
            }
            None => (trimmed.to_owned(), false, None),
        };
        let before_unit_index = self.units.len();
        if valid_in_archive {
            if let Some(prev) = self.units.last_mut() {
                prev.has_image_after = true;
            }
            self.pending_image_before = true;
        }
        self.set_barrier(MergeBarrier::Image);
        self.images.push(ImageRef {
            archive_path,
            raw_src: trimmed.to_owned(),
            alt: alt.filter(|s| !s.trim().is_empty()),
            media_type,
            valid_in_archive,
            before_unit_index,
        });
    }

    fn emit_unit(
        &mut self,
        node_path: String,
        text: String,
        kind: UnitKind,
        element_id: Option<String>,
        link_href: Option<String>,
        slot: UnitPatchSlot,
    ) -> usize {
        let unit_index = self.units.len();
        let id = format!("c{:04}-u{:04}", self.chapter_index + 1, unit_index + 1);
        let barrier_before = if unit_index == 0 {
            None
        } else {
            self.pending_barrier.take()
        };
        let has_image_before = self.pending_image_before;
        self.pending_image_before = false;
        self.pending_barrier = None;

        let footnote_id = self.current_footnote.as_ref().map(|(fid, _)| fid.clone());
        let final_kind =
            if footnote_id.is_some() && matches!(kind, UnitKind::Paragraph | UnitKind::Other) {
                UnitKind::Footnote
            } else {
                kind
            };

        if matches!(final_kind, UnitKind::Heading(_)) && self.first_heading.is_none() {
            self.first_heading = Some(text.clone());
            self.primary_heading_unit = Some(unit_index);
        }

        if let Some((_, fn_idx)) = self.current_footnote {
            self.footnotes[fn_idx].unit_ids.push(id.clone());
        }

        self.units.push(TextUnit {
            id,
            chapter_index: self.chapter_index,
            spine_index: self.spine_index,
            unit_index,
            href: self.href.to_owned(),
            node_path,
            text,
            kind: final_kind,
            element_id,
            link_href,
            footnote_id,
            barrier_before,
            has_image_before,
            has_image_after: false,
        });
        self.slots.push(slot);
        unit_index
    }

    fn walk_container(
        &mut self,
        el: Node<'_, '_>,
        path: &str,
        inherited_kind: UnitKind,
        in_pre: bool,
    ) {
        if is_element_hidden(el) {
            return;
        }
        let tag = el.tag_name().name();
        if tag == "script" {
            if !self.seen_script_issue {
                self.seen_script_issue = true;
                self.issues.push(PreservationIssue {
                    kind: PreservationIssueKind::ActiveScript,
                    href: self.href.to_owned(),
                    detail: "Chapter contains an active <script> element".to_owned(),
                });
            }
            return;
        }
        if is_skip_tag(tag) {
            return;
        }

        // Handle footnote containers (aside / epub:type="footnote|endnote|rearnote|note").
        let is_footnote_container = is_footnote_element(el) && self.current_footnote.is_none();
        if is_footnote_container {
            self.set_barrier(MergeBarrier::Footnote);
            self.footnote_seq += 1;
            let raw_id = xml_element_id(el);
            let group_id = raw_id
                .clone()
                .unwrap_or_else(|| format!("fn-{}", self.footnote_seq));
            let fn_idx = self.footnotes.len();
            self.footnotes.push(FootnoteRef {
                id: raw_id,
                unit_ids: Vec::new(),
            });
            self.current_footnote = Some((group_id, fn_idx));
        }

        let is_structural_boundary = matches!(tag, "figure" | "table" | "pre" | "hr");
        if is_structural_boundary {
            self.set_barrier(MergeBarrier::Structural);
        }

        let next_pre = in_pre || tag == "pre";
        let local_kind = element_unit_kind(tag, inherited_kind);

        // Try Case 1: pure text-bearing leaf block (or single pure inline wrapper chain inside it).
        if tag != "body"
            && is_leaf_candidate_block(tag)
            && let Some((target_el, inner_text, preserved_anchors)) =
                try_extract_pure_leaf(el, self.xml, next_pre)
        {
            if !inner_text.is_empty()
                && let (Some(first), Some(last)) = (target_el.first_child(), target_el.last_child())
            {
                let el_id = xml_element_id(el).or_else(|| xml_element_id(target_el));
                let (omit_span, keep_id_anchor) = compute_block_omit_span(
                    el,
                    el_id.as_deref(),
                    !preserved_anchors.is_empty(),
                    self.referenced_fragments,
                );
                self.parent_group_seq += 1;
                let group_id = self.parent_group_seq;
                self.emit_unit(
                    path.to_owned(),
                    inner_text,
                    local_kind,
                    el_id,
                    None,
                    UnitPatchSlot {
                        replace_span: first.range().start..last.range().end,
                        omit_span,
                        leading_ws: false,
                        trailing_ws: false,
                        preceding_br_span: None,
                        parent_group_id: group_id,
                        preserved_anchors,
                        keep_id_anchor,
                    },
                );
            }
            if is_footnote_container {
                self.current_footnote = None;
                self.set_barrier(MergeBarrier::Footnote);
            }
            if is_structural_boundary {
                self.set_barrier(MergeBarrier::Structural);
            }
            return;
        }

        // Case 2: Mixed children or container element. Walk children in exact document order.
        self.parent_group_seq += 1;
        let group_id = self.parent_group_seq;
        let mut child_tag_counts: HashMap<&str, usize> = HashMap::new();
        let mut run_nodes: Vec<Node<'_, '_>> = Vec::new();
        let mut pending_br_span: Option<Range<usize>> = None;
        let mut run_seq = 0usize;

        let el_id = xml_element_id(el);
        let mut used_el_id = false;

        let children: Vec<Node<'_, '_>> = el.children().collect();
        for child in children {
            if child.is_comment() || child.is_pi() {
                continue;
            }
            if child.is_text() {
                run_nodes.push(child);
                continue;
            }
            if !child.is_element() {
                continue;
            }

            let ctag = child.tag_name().name();
            let cidx = {
                let entry = child_tag_counts.entry(ctag).or_insert(0);
                let cur = *entry;
                *entry += 1;
                cur
            };
            let child_path = format!("{path}/{ctag}[{cidx}]");

            if is_element_hidden(child) {
                continue;
            }
            if ctag == "script" {
                self.flush_inline_run(
                    &mut run_nodes,
                    path,
                    &mut run_seq,
                    local_kind,
                    group_id,
                    &mut pending_br_span,
                    next_pre,
                    &el_id,
                    &mut used_el_id,
                );
                if !self.seen_script_issue {
                    self.seen_script_issue = true;
                    self.issues.push(PreservationIssue {
                        kind: PreservationIssueKind::ActiveScript,
                        href: self.href.to_owned(),
                        detail: "Chapter contains an active <script> element".to_owned(),
                    });
                }
                continue;
            }
            if is_skip_tag(ctag) {
                continue;
            }

            // Pure inline formatting element with NO structural/barrier/link/br descendants stays in the inline run!
            if is_pure_inline_subtree(child) {
                run_nodes.push(child);
                continue;
            }

            // Flush accumulated inline run before handling a barrier, <br/>, <a>, or child block.
            self.flush_inline_run(
                &mut run_nodes,
                path,
                &mut run_seq,
                local_kind,
                group_id,
                &mut pending_br_span,
                next_pre,
                &el_id,
                &mut used_el_id,
            );

            match ctag {
                "br" => {
                    pending_br_span = Some(child.range());
                }
                "hr" => {
                    pending_br_span = None;
                    self.set_barrier(MergeBarrier::Structural);
                }
                "img" => {
                    pending_br_span = None;
                    let src = img_src_attr(child);
                    let alt = child.attribute("alt").map(str::to_owned);
                    self.record_image(src, alt);
                }
                "image" => {
                    pending_br_span = None;
                    let href_val = image_href_attr(child);
                    self.record_image(href_val, None);
                }
                "svg" => {
                    pending_br_span = None;
                    self.handle_svg_element(child);
                }
                "picture" => {
                    pending_br_span = None;
                    if let Some(img) = child
                        .descendants()
                        .find(|n| n.is_element() && n.tag_name().name() == "img")
                    {
                        let src = img_src_attr(img);
                        let alt = img.attribute("alt").map(str::to_owned);
                        self.record_image(src, alt);
                    } else {
                        self.set_barrier(MergeBarrier::Image);
                    }
                }
                "audio" | "video" | "canvas" | "object" | "embed" | "iframe" | "math" => {
                    pending_br_span = None;
                    self.set_barrier(MergeBarrier::Image);
                }
                "a" => {
                    pending_br_span = None;
                    self.handle_anchor_element(
                        child,
                        el,
                        &child_path,
                        local_kind,
                        next_pre,
                        &el_id,
                        &mut used_el_id,
                    );
                }
                _ => {
                    pending_br_span = None;
                    self.walk_container(child, &child_path, local_kind, next_pre);
                }
            }
        }

        self.flush_inline_run(
            &mut run_nodes,
            path,
            &mut run_seq,
            local_kind,
            group_id,
            &mut pending_br_span,
            next_pre,
            &el_id,
            &mut used_el_id,
        );

        if is_footnote_container {
            self.current_footnote = None;
            self.set_barrier(MergeBarrier::Footnote);
        }
        if is_structural_boundary {
            self.set_barrier(MergeBarrier::Structural);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn flush_inline_run(
        &mut self,
        run_nodes: &mut Vec<Node<'_, '_>>,
        parent_path: &str,
        run_seq: &mut usize,
        kind: UnitKind,
        parent_group_id: usize,
        pending_br_span: &mut Option<Range<usize>>,
        in_pre: bool,
        parent_el_id: &Option<String>,
        used_parent_id: &mut bool,
    ) {
        if run_nodes.is_empty() {
            return;
        }
        let nodes = std::mem::take(run_nodes);
        let mut raw_text = String::new();
        let mut preserved_anchors = String::new();

        for &n in &nodes {
            collect_inline_text_and_anchors(n, self.xml, &mut raw_text, &mut preserved_anchors);
        }

        let leading_ws = !in_pre && raw_text.chars().next().is_some_and(char::is_whitespace);
        let trailing_ws = !in_pre && raw_text.chars().last().is_some_and(char::is_whitespace);

        let visible = if in_pre {
            normalize_pre_text(&raw_text)
        } else {
            collapse_whitespace(&raw_text).trim().to_owned()
        };
        if visible.is_empty() {
            return;
        }

        // If the run is a single pure inline wrapper element with no sibling text (e.g. `<em>text</em>`),
        // patch inside that element to preserve italics/formatting!
        let (replace_span, omit_span) = if nodes.len() == 1 && nodes[0].is_element() {
            let target = unwrap_single_inline_wrapper(nodes[0]);
            if let (Some(first), Some(last)) = (target.first_child(), target.last_child()) {
                (first.range().start..last.range().end, nodes[0].range())
            } else {
                let r = nodes[0].range();
                (r.clone(), r)
            }
        } else {
            let start = nodes.first().unwrap().range().start;
            let end = nodes.last().unwrap().range().end;
            (start..end, start..end)
        };

        let unit_el_id = if !*used_parent_id && parent_el_id.is_some() {
            *used_parent_id = true;
            parent_el_id.clone()
        } else {
            None
        };

        let unit_path = if *run_seq == 0 {
            parent_path.to_owned()
        } else {
            format!("{parent_path}#run[{}]", *run_seq)
        };
        *run_seq += 1;

        let br_span = pending_br_span.take();
        self.emit_unit(
            unit_path,
            visible,
            kind,
            unit_el_id,
            None,
            UnitPatchSlot {
                replace_span,
                omit_span,
                leading_ws,
                trailing_ws,
                preceding_br_span: br_span,
                parent_group_id,
                preserved_anchors,
                keep_id_anchor: None,
            },
        );
    }

    fn handle_svg_element(&mut self, svg: Node<'_, '_>) {
        let has_svg_text = svg.descendants().any(|n| {
            n.is_element() && matches!(n.tag_name().name(), "text" | "tspan" | "textPath")
        });
        if has_svg_text && !self.seen_svg_text_issue {
            self.seen_svg_text_issue = true;
            self.issues.push(PreservationIssue {
                kind: PreservationIssueKind::SvgTextContent,
                href: self.href.to_owned(),
                detail: "Chapter contains fixed-coordinate <svg><text> frames".to_owned(),
            });
        }
        let mut found_image = false;
        for desc in svg.descendants().filter(|n| n.is_element()) {
            if desc.tag_name().name() == "image" {
                let href_val = image_href_attr(desc);
                if !href_val.is_empty() {
                    self.record_image(href_val, None);
                    found_image = true;
                }
            }
        }
        if !found_image {
            self.set_barrier(MergeBarrier::Image);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_anchor_element(
        &mut self,
        a: Node<'_, '_>,
        parent_el: Node<'_, '_>,
        path: &str,
        inherited_kind: UnitKind,
        in_pre: bool,
        parent_el_id: &Option<String>,
        used_parent_id: &mut bool,
    ) {
        let raw_href = a.attribute("href").unwrap_or("").trim();
        let types = collect_semantic_types(a);
        let explicit_noteref = types.iter().any(|t| {
            matches!(
                t.as_str(),
                "noteref" | "doc-noteref" | "backlink" | "doc-backlink"
            )
        });

        // Empty anchor (e.g. `<a id="p42"/>`) — preserve untouched in place!
        let text = collapse_whitespace(&visible_node_text(a)).trim().to_owned();
        let has_images = a
            .descendants()
            .any(|n| n.is_element() && matches!(n.tag_name().name(), "img" | "svg" | "image"));
        if text.is_empty() && !has_images {
            return;
        }

        // Anchor without href (e.g. `<a id="s1">Section</a>`) -> recurse transparently.
        if raw_href.is_empty() {
            self.walk_container(a, path, inherited_kind, in_pre);
            return;
        }

        let is_external = has_uri_scheme_or_netloc(raw_href);
        let (resolved_path, fragment) = if is_external {
            (None, None)
        } else if let Some(frag) = raw_href.strip_prefix('#') {
            (
                Some(self.href.to_owned()),
                (!frag.is_empty()).then(|| frag.to_owned()),
            )
        } else {
            resolve_archive_href(self.base_dir, raw_href, true)
                .ok()
                .flatten()
                .map(|(p, f)| (Some(p), f))
                .unwrap_or((None, None))
        };

        // Pure marker noteref / backlink (e.g. `[1]`, `1`, `*`, `↩`): keep verbatim as inline anchor!
        let is_marker_noteref = !has_images
            && !is_external
            && (explicit_noteref || (raw_href.starts_with('#') && is_noteref_marker_text(&text)))
            && is_noteref_marker_text(&text);

        if is_marker_noteref {
            self.set_barrier(MergeBarrier::Footnote);
            self.links.push(LinkRef {
                raw_href: raw_href.to_owned(),
                resolved_path: resolved_path.clone(),
                fragment: fragment.clone(),
                is_external: false,
                is_noteref: true,
                unit_id: None,
            });
            self.inline_noterefs.push(InlineNoteref {
                after_unit_index: self.units.len(),
                raw_href: raw_href.to_owned(),
                resolved_path,
                fragment,
                label: text,
                id: xml_element_id(a),
            });
            return;
        }

        // If the link wraps an image + optional text, walk its children so the image is tracked.
        if has_images {
            self.set_barrier(MergeBarrier::Link);
            self.links.push(LinkRef {
                raw_href: raw_href.to_owned(),
                resolved_path,
                fragment,
                is_external,
                is_noteref: explicit_noteref,
                unit_id: None,
            });
            self.walk_container(a, path, inherited_kind, in_pre);
            self.set_barrier(MergeBarrier::Link);
            return;
        }

        // Standard hyperlink with translatable prose text: keep `<a href="...">` intact!
        self.set_barrier(MergeBarrier::Link);
        let target = unwrap_single_inline_wrapper(a);
        if let (Some(first), Some(last)) = (target.first_child(), target.last_child()) {
            let a_id = xml_element_id(a);
            let sole_child_of_block = is_sole_significant_child(a, parent_el)
                && is_leaf_candidate_block(parent_el.tag_name().name());
            let unit_el_id = a_id.clone().or_else(|| {
                if sole_child_of_block && !*used_parent_id {
                    *used_parent_id = true;
                    parent_el_id.clone()
                } else {
                    None
                }
            });
            let (omit_span, keep_id_anchor) = if sole_child_of_block {
                compute_block_omit_span(
                    parent_el,
                    unit_el_id.as_deref(),
                    false,
                    self.referenced_fragments,
                )
            } else {
                let referenced = a_id
                    .as_deref()
                    .is_some_and(|id| self.referenced_fragments.contains(id));
                if referenced {
                    (a.range(), a_id.clone())
                } else {
                    (a.range(), None)
                }
            };
            self.parent_group_seq += 1;
            let group_id = self.parent_group_seq;
            let u_idx = self.emit_unit(
                path.to_owned(),
                text,
                UnitKind::Link,
                unit_el_id,
                Some(raw_href.to_owned()),
                UnitPatchSlot {
                    replace_span: first.range().start..last.range().end,
                    omit_span,
                    leading_ws: false,
                    trailing_ws: false,
                    preceding_br_span: None,
                    parent_group_id: group_id,
                    preserved_anchors: String::new(),
                    keep_id_anchor,
                },
            );
            let unit_id = self.units[u_idx].id.clone();
            self.links.push(LinkRef {
                raw_href: raw_href.to_owned(),
                resolved_path,
                fragment,
                is_external,
                is_noteref: explicit_noteref,
                unit_id: Some(unit_id),
            });
        }
        self.set_barrier(MergeBarrier::Link);
    }
}

/// Fallback extractor for malformed HTML tag-soup chapters (enables standard EPUB rebuild).
#[allow(clippy::too_many_arguments)]
fn extract_chapter_tolerant(
    html: &str,
    chapter_index: usize,
    spine_index: usize,
    href: &str,
    base_dir: &str,
    archive: &BudgetedArchive,
    obfuscated_paths: &HashSet<String>,
    manifest_by_href: &HashMap<String, ManifestEntry>,
) -> ExtractedChapterData {
    static SRC_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\bsrc\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#).expect("src regex")
    });
    static ALT_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\balt\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("alt regex")
    });

    let mut units: Vec<TextUnit> = Vec::new();
    let mut images: Vec<ImageRef> = Vec::new();
    let mut first_heading: Option<String> = None;
    let mut primary_heading_unit: Option<usize> = None;
    let mut head_title: Option<String> = None;
    let mut pending_barrier: Option<MergeBarrier> = None;
    let mut pending_image_before = false;

    let mut in_head = false;
    let mut in_title = false;
    let mut title_buf = String::new();
    let mut skip_end_tag: Option<&'static str> = None;
    let mut current_kind = UnitKind::Paragraph;
    let mut current_tag = String::from("p");
    let mut buf = String::new();

    let flush_buf = |buf: &mut String,
                     current_kind: UnitKind,
                     current_tag: &str,
                     units: &mut Vec<TextUnit>,
                     first_heading: &mut Option<String>,
                     primary_heading_unit: &mut Option<usize>,
                     pending_barrier: &mut Option<MergeBarrier>,
                     pending_image_before: &mut bool| {
        let raw = std::mem::take(buf);
        let text = if current_kind == UnitKind::Preformatted {
            normalize_pre_text(&decode_basic_entities(&raw))
        } else {
            collapse_whitespace(&decode_basic_entities(&raw))
                .trim()
                .to_owned()
        };
        if text.is_empty() {
            return;
        }
        let unit_index = units.len();
        if matches!(current_kind, UnitKind::Heading(_)) && first_heading.is_none() {
            *first_heading = Some(text.clone());
            *primary_heading_unit = Some(unit_index);
        }
        let id = format!("c{:04}-u{:04}", chapter_index + 1, unit_index + 1);
        units.push(TextUnit {
            id,
            chapter_index,
            spine_index,
            unit_index,
            href: href.to_owned(),
            node_path: format!("tolerant/{current_tag}[{unit_index}]"),
            text,
            kind: current_kind,
            element_id: None,
            link_href: None,
            footnote_id: None,
            barrier_before: if unit_index == 0 {
                None
            } else {
                pending_barrier.take()
            },
            has_image_before: *pending_image_before,
            has_image_after: false,
        });
        *pending_image_before = false;
        *pending_barrier = None;
    };

    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        if let Some(end_tag) = skip_end_tag {
            let pat = format!("</{end_tag}");
            if let Some(rel) = html[i..].to_ascii_lowercase().find(&pat) {
                let after = i + rel + pat.len();
                if let Some(gt) = html[after..].find('>') {
                    i = after + gt + 1;
                    skip_end_tag = None;
                    continue;
                }
            }
            break;
        }

        if bytes[i] != b'<' {
            let start = i;
            while i < len && bytes[i] != b'<' {
                i += 1;
            }
            let text_piece = &html[start..i];
            if in_title {
                title_buf.push_str(text_piece);
            } else if !in_head {
                buf.push_str(text_piece);
            }
            continue;
        }

        if html[i..].starts_with("<!--") {
            if let Some(rel) = html[i + 4..].find("-->") {
                i += 4 + rel + 3;
            } else {
                break;
            }
            continue;
        }
        if html[i..].starts_with("<!") || html[i..].starts_with("<?") {
            if let Some(rel) = html[i..].find('>') {
                i += rel + 1;
            } else {
                break;
            }
            continue;
        }

        let Some(gt) = find_start_tag_end(html, i + 1) else {
            break;
        };
        let tag_raw = html[i + 1..gt].trim();
        i = gt + 1;
        if tag_raw.is_empty() {
            continue;
        }

        let is_closing = tag_raw.starts_with('/');
        let name_slice = tag_raw.strip_prefix('/').unwrap_or(tag_raw).trim_start();
        let tag_name = name_slice
            .split(|c: char| c.is_ascii_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let self_closing = tag_raw.ends_with('/');

        match tag_name.as_str() {
            "head" => {
                in_head = !is_closing && !self_closing;
            }
            "title" if in_head => {
                if is_closing {
                    in_title = false;
                    let t = collapse_whitespace(&decode_basic_entities(&title_buf))
                        .trim()
                        .to_owned();
                    if !t.is_empty() && head_title.is_none() {
                        head_title = Some(t);
                    }
                    title_buf.clear();
                } else if !self_closing {
                    in_title = true;
                    title_buf.clear();
                }
            }
            "script" | "style" | "noscript" | "template" if !is_closing && !self_closing => {
                skip_end_tag = Some(match tag_name.as_str() {
                    "script" => "script",
                    "style" => "style",
                    "noscript" => "noscript",
                    _ => "template",
                });
            }
            "img" if !is_closing && !in_head => {
                flush_buf(
                    &mut buf,
                    current_kind,
                    &current_tag,
                    &mut units,
                    &mut first_heading,
                    &mut primary_heading_unit,
                    &mut pending_barrier,
                    &mut pending_image_before,
                );
                if let Some(sc) = SRC_RE.captures(tag_raw) {
                    let raw_src = sc
                        .get(1)
                        .or_else(|| sc.get(2))
                        .or_else(|| sc.get(3))
                        .map(|x| x.as_str())
                        .unwrap_or("")
                        .trim();
                    let alt = ALT_RE
                        .captures(tag_raw)
                        .and_then(|ac| ac.get(1).or_else(|| ac.get(2)))
                        .map(|x| decode_basic_entities(x.as_str()));
                    if let Some((path, _)) =
                        resolve_archive_href(base_dir, raw_src, true).ok().flatten()
                    {
                        let valid = archive.contains(&path) && !obfuscated_paths.contains(&path);
                        let mt = manifest_by_href.get(&path).map(|m| m.media_type.clone());
                        if valid {
                            if let Some(prev) = units.last_mut() {
                                prev.has_image_after = true;
                            }
                            pending_image_before = true;
                        }
                        pending_barrier = Some(MergeBarrier::Image);
                        images.push(ImageRef {
                            archive_path: path,
                            raw_src: raw_src.to_owned(),
                            alt,
                            media_type: mt,
                            valid_in_archive: valid,
                            before_unit_index: units.len(),
                        });
                    }
                }
            }
            "br" if !in_head => {
                flush_buf(
                    &mut buf,
                    current_kind,
                    &current_tag,
                    &mut units,
                    &mut first_heading,
                    &mut primary_heading_unit,
                    &mut pending_barrier,
                    &mut pending_image_before,
                );
            }
            "hr" if !in_head => {
                flush_buf(
                    &mut buf,
                    current_kind,
                    &current_tag,
                    &mut units,
                    &mut first_heading,
                    &mut primary_heading_unit,
                    &mut pending_barrier,
                    &mut pending_image_before,
                );
                pending_barrier = Some(MergeBarrier::Structural);
            }
            t if !in_head && is_leaf_candidate_block(t) => {
                flush_buf(
                    &mut buf,
                    current_kind,
                    &current_tag,
                    &mut units,
                    &mut first_heading,
                    &mut primary_heading_unit,
                    &mut pending_barrier,
                    &mut pending_image_before,
                );
                if is_closing {
                    current_kind = UnitKind::Paragraph;
                    current_tag = "p".to_owned();
                } else {
                    current_kind = element_unit_kind(t, UnitKind::Paragraph);
                    current_tag = t.to_owned();
                }
            }
            _ => {}
        }
    }

    flush_buf(
        &mut buf,
        current_kind,
        &current_tag,
        &mut units,
        &mut first_heading,
        &mut primary_heading_unit,
        &mut pending_barrier,
        &mut pending_image_before,
    );

    ExtractedChapterData {
        units,
        slots: Vec::new(),
        images,
        links: Vec::new(),
        footnotes: Vec::new(),
        inline_noterefs: Vec::new(),
        first_heading,
        primary_heading_unit,
        head_title,
        head_title_range: None,
        head_title_self_closing: false,
        html_lang_patch: None,
        is_non_reading: false,
        body_types: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// In-place XHTML, OPF, NAV, and NCX patchers
// ---------------------------------------------------------------------------

fn patch_chapter_xhtml(
    chapter: &Chapter,
    raw_xhtml: &str,
    resolved: &ResolvedChapter,
    target_language: Option<&str>,
) -> Result<String> {
    let mut patches: Vec<BytePatch> = Vec::new();

    // 1. Update xml:lang / lang on <html> if target language was specified.
    if let (Some(lang), Some(info)) = (target_language, &chapter.html_lang_patch) {
        let esc = escape_xml_attr(lang);
        if let Some(ref r) = info.xml_lang_value_range {
            patches.push(BytePatch {
                start: r.start,
                end: r.end,
                replacement: esc.clone(),
            });
        }
        if let Some(ref r) = info.lang_value_range {
            patches.push(BytePatch {
                start: r.start,
                end: r.end,
                replacement: esc.clone(),
            });
        }
        if info.xml_lang_value_range.is_none() && info.lang_value_range.is_none() {
            patches.push(BytePatch {
                start: info.open_tag_insert_pos,
                end: info.open_tag_insert_pos,
                replacement: format!(r#" xml:lang="{esc}" lang="{esc}""#),
            });
        }
    }

    // 2. Update <head><title> if chapter title changed.
    if let Some(ref range) = chapter.head_title_range
        && resolved.resolved_title != chapter.title
    {
        let esc = escape_xml_text(&resolved.resolved_title);
        if chapter.head_title_self_closing {
            patches.push(BytePatch {
                start: range.start,
                end: range.end,
                replacement: format!("<title>{esc}</title>"),
            });
        } else if let Some(gt) = find_start_tag_end(raw_xhtml, range.start)
            && let Some(close_rel) = raw_xhtml[gt + 1..range.end].rfind("</")
        {
            patches.push(BytePatch {
                start: gt + 1,
                end: gt + 1 + close_rel,
                replacement: esc,
            });
        }
    }

    // 3. Patch body text units, respecting <br/> boundaries without overlap.
    // Track per parent_group_id whether any unit has been kept or dropped so we only remove
    // a <br/> that became leading due to an earlier omission in the same block.
    let mut group_has_kept: HashSet<usize> = HashSet::new();
    let mut group_had_dropped: HashSet<usize> = HashSet::new();

    for (idx, op) in resolved.ops.iter().enumerate() {
        let slot = &chapter.slots[idx];
        match op {
            ResolvedUnitOp::Keep(new_text) => {
                // If earlier units in the same <p> were omitted and this is the first kept unit
                // in the group, drop its now-leading <br/>.
                if !group_has_kept.contains(&slot.parent_group_id)
                    && group_had_dropped.contains(&slot.parent_group_id)
                    && let Some(ref br_span) = slot.preceding_br_span
                {
                    patches.push(BytePatch {
                        start: br_span.start,
                        end: br_span.end,
                        replacement: String::new(),
                    });
                }
                group_has_kept.insert(slot.parent_group_id);

                let mut rep = String::new();
                if slot.leading_ws {
                    rep.push(' ');
                }
                rep.push_str(&slot.preserved_anchors);
                rep.push_str(&escape_xml_text(new_text));
                if slot.trailing_ws {
                    rep.push(' ');
                }
                patches.push(BytePatch {
                    start: slot.replace_span.start,
                    end: slot.replace_span.end,
                    replacement: rep,
                });
            }
            ResolvedUnitOp::Omit | ResolvedUnitOp::MergedAway => {
                group_had_dropped.insert(slot.parent_group_id);
                let replacement = if let Some(ref keep_id) = slot.keep_id_anchor {
                    format!(
                        r#"{}<span id="{}"></span>"#,
                        slot.preserved_anchors,
                        escape_xml_attr(keep_id)
                    )
                } else {
                    slot.preserved_anchors.clone()
                };
                let start = slot
                    .preceding_br_span
                    .as_ref()
                    .map(|r| r.start)
                    .unwrap_or(slot.omit_span.start);
                patches.push(BytePatch {
                    start,
                    end: slot.omit_span.end,
                    replacement,
                });
            }
        }
    }

    apply_patches(raw_xhtml, patches)
}

fn patch_opf_xml(
    opf_raw: &str,
    target_language: Option<&str>,
    title_override: Option<&str>,
    author_override: Option<&str>,
) -> Result<String> {
    if target_language.is_none() && title_override.is_none() && author_override.is_none() {
        return Ok(opf_raw.to_owned());
    }
    let prep = prepare_xml_document(opf_raw.as_bytes(), "OPF", false)?;
    let doc = parse_xml_strict(&prep.parse_view, "OPF")?;
    let root = doc.root_element();
    let Some(metadata) = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "metadata")
    else {
        return Ok(opf_raw.to_owned());
    };

    let mut meta_nodes: Vec<Node<'_, '_>> = Vec::new();
    for child in metadata.children().filter(|n| n.is_element()) {
        if matches!(child.tag_name().name(), "dc-metadata" | "x-metadata") {
            meta_nodes.extend(child.children().filter(|n| n.is_element()));
        } else {
            meta_nodes.push(child);
        }
    }

    let mut patches: Vec<BytePatch> = Vec::new();
    let mut lang_nodes: Vec<Node<'_, '_>> = Vec::new();
    let mut title_nodes: Vec<(Node<'_, '_>, String, usize)> = Vec::new();
    let mut creator_node: Option<Node<'_, '_>> = None;
    let mut title_types: HashMap<String, String> = HashMap::new();
    let mut display_seqs: HashMap<String, u64> = HashMap::new();

    for child in meta_nodes {
        let name = child.tag_name().name();
        let is_dc = child
            .tag_name()
            .namespace()
            .is_none_or(|n| n == DC_NAMESPACE);
        match name {
            "language" if is_dc => lang_nodes.push(child),
            "title" if is_dc => {
                let tid = xml_element_id(child).unwrap_or_default();
                let idx = title_nodes.len();
                title_nodes.push((child, tid, idx));
            }
            "creator" if is_dc && creator_node.is_none() => creator_node = Some(child),
            "meta" => {
                let refines = child.attribute("refines").unwrap_or("").trim();
                let prop = child
                    .attribute("property")
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                if let Some(rest) = refines.strip_prefix('#') {
                    let ref_id = rest.trim();
                    let val = clean_metadata_text(&node_iter_text(child)).to_ascii_lowercase();
                    if prop == "title-type" && !val.is_empty() {
                        title_types.entry(ref_id.to_owned()).or_insert(val);
                    } else if prop == "display-seq"
                        && let Some(seq) = parse_optional_display_seq(&val)
                    {
                        display_seqs.entry(ref_id.to_owned()).or_insert(seq);
                    }
                }
            }
            _ => {}
        }
    }

    let dc_prefix = find_dc_prefix(root, metadata);
    let mut metadata_append = String::new();

    if let Some(lang) = target_language {
        let esc = escape_xml_text(lang);
        if let Some(first) = lang_nodes.first() {
            patches.push(replace_element_inner_patch(&prep.normalized, *first, &esc)?);
            for dup in &lang_nodes[1..] {
                patches.push(BytePatch {
                    start: dup.range().start,
                    end: dup.range().end,
                    replacement: String::new(),
                });
            }
        } else {
            metadata_append.push_str(&format_dc_element(dc_prefix.as_deref(), "language", &esc));
        }
    }

    if let Some(new_title) = title_override {
        let esc = escape_xml_text(new_title);
        if let Some((primary_node, _, _)) = title_nodes.iter().min_by_key(|(_, tid, doc_idx)| {
            let ttype = if tid.is_empty() {
                ""
            } else {
                title_types.get(tid).map(String::as_str).unwrap_or("")
            };
            let seq = if tid.is_empty() {
                DEFAULT_DISPLAY_SEQ
            } else {
                display_seqs
                    .get(tid)
                    .copied()
                    .unwrap_or(DEFAULT_DISPLAY_SEQ)
            };
            (title_type_priority(ttype), seq, *doc_idx)
        }) {
            patches.push(replace_element_inner_patch(
                &prep.normalized,
                *primary_node,
                &esc,
            )?);
        } else {
            metadata_append.push_str(&format_dc_element(dc_prefix.as_deref(), "title", &esc));
        }
    }

    if let Some(new_author) = author_override {
        let esc = escape_xml_text(new_author);
        if let Some(node) = creator_node {
            patches.push(replace_element_inner_patch(&prep.normalized, node, &esc)?);
        } else {
            metadata_append.push_str(&format_dc_element(dc_prefix.as_deref(), "creator", &esc));
        }
    }

    if !metadata_append.is_empty()
        && let Some(close_rel) = prep.normalized[metadata.range()].rfind("</")
    {
        let insert_at = metadata.range().start + close_rel;
        patches.push(BytePatch {
            start: insert_at,
            end: insert_at,
            replacement: metadata_append,
        });
    }

    apply_patches(&prep.normalized, patches)
}

fn patch_nav_xhtml(
    nav_raw: &str,
    nav_base: &str,
    chapter_titles: &HashMap<String, String>,
    fragment_titles: &HashMap<(String, String), String>,
    target_language: Option<&str>,
    title_override: Option<&str>,
) -> Result<String> {
    let prep = prepare_xml_document(nav_raw.as_bytes(), "NAV", true)?;
    let doc = parse_xml_strict(&prep.parse_view, "NAV")?;
    let root = doc.root_element();
    let mut patches: Vec<BytePatch> = Vec::new();

    if let Some(lang) = target_language {
        let esc = escape_xml_attr(lang);
        let mut patched_any = false;
        for attr in root.attributes() {
            if attr.name() == "lang"
                && (attr.namespace() == Some(roxmltree::NS_XML_URI) || attr.namespace().is_none())
            {
                let r = attr.range_value();
                patches.push(BytePatch {
                    start: r.start,
                    end: r.end,
                    replacement: esc.clone(),
                });
                patched_any = true;
            }
        }
        if !patched_any && let Some(gt) = find_start_tag_end(&prep.normalized, root.range().start) {
            patches.push(BytePatch {
                start: gt,
                end: gt,
                replacement: format!(r#" xml:lang="{esc}" lang="{esc}""#),
            });
        }
    }

    if let Some(new_title) = title_override
        && let Some(head) = root
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "head")
        && let Some(title_el) = head
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "title")
    {
        patches.push(replace_element_inner_patch(
            &prep.normalized,
            title_el,
            &escape_xml_text(new_title),
        )?);
    }

    for node in doc.descendants().filter(|n| n.is_element()) {
        if node.tag_name().name() != "nav" {
            continue;
        }
        let types = collect_semantic_types(node);
        let is_landmarks = types.iter().any(|t| t == "landmarks");
        if is_landmarks {
            continue;
        }
        for link in node
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "a")
        {
            let raw_href = link.attribute("href").unwrap_or("").trim();
            if raw_href.is_empty() {
                continue;
            }
            let Ok(Some((resolved, fragment))) = resolve_archive_href(nav_base, raw_href, true)
            else {
                continue;
            };
            let new_label = match fragment {
                Some(ref frag) => fragment_titles
                    .get(&(resolved.clone(), frag.clone()))
                    .or_else(|| chapter_titles.get(&resolved)),
                None => chapter_titles.get(&resolved),
            };
            if let Some(label) = new_label {
                let target = unwrap_single_inline_wrapper(link);
                patches.push(replace_element_inner_patch(
                    &prep.normalized,
                    target,
                    &escape_xml_text(label),
                )?);
            }
        }
    }

    apply_patches(&prep.normalized, patches)
}

fn patch_ncx_xml(
    ncx_raw: &str,
    ncx_base: &str,
    chapter_titles: &HashMap<String, String>,
    fragment_titles: &HashMap<(String, String), String>,
    title_override: Option<&str>,
    author_override: Option<&str>,
) -> Result<String> {
    let prep = prepare_xml_document(ncx_raw.as_bytes(), "NCX", true)?;
    let doc = parse_xml_strict(&prep.parse_view, "NCX")?;
    let mut patches: Vec<BytePatch> = Vec::new();

    for node in doc.descendants().filter(|n| n.is_element()) {
        match node.tag_name().name() {
            "docTitle" if title_override.is_some() => {
                if let Some(text_el) = node
                    .children()
                    .find(|n| n.is_element() && n.tag_name().name() == "text")
                {
                    patches.push(replace_element_inner_patch(
                        &prep.normalized,
                        text_el,
                        &escape_xml_text(title_override.unwrap()),
                    )?);
                }
            }
            "docAuthor" if author_override.is_some() => {
                if let Some(text_el) = node
                    .children()
                    .find(|n| n.is_element() && n.tag_name().name() == "text")
                {
                    patches.push(replace_element_inner_patch(
                        &prep.normalized,
                        text_el,
                        &escape_xml_text(author_override.unwrap()),
                    )?);
                }
            }
            "navPoint" => {
                let mut text_node = None;
                let mut src = None;
                for child in node.children().filter(|n| n.is_element()) {
                    match child.tag_name().name() {
                        "navLabel" => {
                            text_node = child
                                .children()
                                .find(|n| n.is_element() && n.tag_name().name() == "text");
                        }
                        "content" => {
                            src = child
                                .attribute("src")
                                .map(str::trim)
                                .filter(|s| !s.is_empty());
                        }
                        _ => {}
                    }
                }
                if let (Some(t_el), Some(raw_src)) = (text_node, src)
                    && let Ok(Some((resolved, fragment))) =
                        resolve_archive_href(ncx_base, raw_src, true)
                {
                    let new_label = match fragment {
                        Some(ref frag) => fragment_titles
                            .get(&(resolved.clone(), frag.clone()))
                            .or_else(|| chapter_titles.get(&resolved)),
                        None => chapter_titles.get(&resolved),
                    };
                    if let Some(label) = new_label {
                        patches.push(replace_element_inner_patch(
                            &prep.normalized,
                            t_el,
                            &escape_xml_text(label),
                        )?);
                    }
                }
            }
            _ => {}
        }
    }

    apply_patches(&prep.normalized, patches)
}

// ---------------------------------------------------------------------------
// Standard EPUB 3 (+ NCX) Rebuilder (Q45 fallback)
// ---------------------------------------------------------------------------

fn render_rebuilt_chapter_xhtml(
    chapter: &Chapter,
    resolved: Option<&ResolvedChapter>,
    title: &str,
    lang: &str,
    old_to_new_chapter: &HashMap<String, String>,
    image_map: &HashMap<String, (String, String)>,
) -> String {
    let mut body = String::new();
    let esc_lang = escape_xml_attr(lang);
    let esc_title = escape_xml_text(title);

    // Group images by the unit slot they precede (0..=units.len()).
    let mut images_at: BTreeMap<usize, Vec<&ImageRef>> = BTreeMap::new();
    for img in &chapter.images {
        if img.valid_in_archive {
            images_at
                .entry(img.before_unit_index)
                .or_default()
                .push(img);
        }
    }

    // Group inline noterefs by the unit index they follow (1..=units.len()).
    let mut noterefs_after: BTreeMap<usize, Vec<&InlineNoteref>> = BTreeMap::new();
    for nr in &chapter.inline_noterefs {
        noterefs_after
            .entry(nr.after_unit_index)
            .or_default()
            .push(nr);
    }

    let emit_images = |slot: usize, body: &mut String| {
        if let Some(imgs) = images_at.get(&slot) {
            for img in imgs {
                if let Some((new_img_path, _)) = image_map.get(&img.archive_path) {
                    let rel = relative_href_from_text_dir(new_img_path);
                    let alt = img.alt.as_deref().unwrap_or("");
                    body.push_str(&format!(
                        "  <figure class=\"noveloud-image\"><img src=\"{}\" alt=\"{}\"/></figure>\n",
                        escape_xml_attr(&rel),
                        escape_xml_attr(alt)
                    ));
                }
            }
        }
    };

    let render_noterefs = |after_slot: usize| -> String {
        let mut s = String::new();
        if let Some(refs) = noterefs_after.get(&after_slot) {
            for nr in refs {
                let target_href = remap_rebuilt_href(
                    &nr.raw_href,
                    nr.resolved_path.as_deref(),
                    nr.fragment.as_deref(),
                    &chapter.href,
                    old_to_new_chapter,
                );
                let id_attr = nr
                    .id
                    .as_deref()
                    .map(|id| format!(r#" id="{}""#, escape_xml_attr(id)))
                    .unwrap_or_default();
                s.push_str(&format!(
                    r#"<a epub:type="noteref"{id_attr} href="{}"><sup>{}</sup></a>"#,
                    escape_xml_attr(&target_href),
                    escape_xml_text(&nr.label)
                ));
            }
        }
        s
    };

    let mut open_list = false;
    let mut open_footnote: Option<String> = None;

    let close_containers =
        |open_list: &mut bool, open_footnote: &mut Option<String>, body: &mut String| {
            if *open_list {
                body.push_str("  </ul>\n");
                *open_list = false;
            }
            if open_footnote.is_some() {
                body.push_str("  </aside>\n");
                *open_footnote = None;
            }
        };

    for (idx, unit) in chapter.units.iter().enumerate() {
        // Emit images placed right before this unit.
        if images_at.contains_key(&idx) {
            close_containers(&mut open_list, &mut open_footnote, &mut body);
            emit_images(idx, &mut body);
        }

        let maybe_text: Option<&str> = match resolved {
            Some(r) => match &r.ops[idx] {
                ResolvedUnitOp::Keep(t) => Some(t.as_str()),
                ResolvedUnitOp::Omit | ResolvedUnitOp::MergedAway => None,
            },
            None => Some(unit.text.as_str()),
        };

        let Some(text) = maybe_text else {
            // Preserve element_id anchor if omitted unit had one, so internal links don't break.
            if let Some(ref el_id) = unit.element_id {
                body.push_str(&format!(
                    "  <span id=\"{}\"></span>\n",
                    escape_xml_attr(el_id)
                ));
            }
            continue;
        };

        // Manage footnote <aside> grouping.
        if open_footnote != unit.footnote_id {
            if open_list {
                body.push_str("  </ul>\n");
                open_list = false;
            }
            if open_footnote.is_some() {
                body.push_str("  </aside>\n");
                open_footnote = None;
            }
            if let Some(ref fid) = unit.footnote_id {
                body.push_str(&format!(
                    "  <aside epub:type=\"footnote\" id=\"{}\">\n",
                    escape_xml_attr(fid)
                ));
                open_footnote = Some(fid.clone());
            }
        }

        // Manage <ul> list grouping.
        if unit.kind != UnitKind::ListItem && open_list {
            body.push_str("  </ul>\n");
            open_list = false;
        }

        let id_attr = unit
            .element_id
            .as_deref()
            .filter(|id| open_footnote.as_deref() != Some(*id))
            .map(|id| format!(r#" id="{}""#, escape_xml_attr(id)))
            .unwrap_or_default();
        let esc = escape_xml_text(text);
        let nr_html = render_noterefs(idx + 1);

        match unit.kind {
            UnitKind::Heading(lvl) => {
                let n = lvl.clamp(1, 6);
                body.push_str(&format!("  <h{n}{id_attr}>{esc}{nr_html}</h{n}>\n"));
            }
            UnitKind::ListItem => {
                if !open_list {
                    body.push_str("  <ul>\n");
                    open_list = true;
                }
                body.push_str(&format!("    <li{id_attr}>{esc}{nr_html}</li>\n"));
            }
            UnitKind::Blockquote => {
                body.push_str(&format!(
                    "  <blockquote{id_attr}><p>{esc}{nr_html}</p></blockquote>\n"
                ));
            }
            UnitKind::Caption => {
                body.push_str(&format!(
                    "  <p class=\"caption\"{id_attr}>{esc}{nr_html}</p>\n"
                ));
            }
            UnitKind::Preformatted => {
                body.push_str(&format!("  <pre{id_attr}>{esc}</pre>\n"));
            }
            UnitKind::Link => {
                let raw_href = unit.link_href.as_deref().unwrap_or("#");
                let (resolved_p, frag) = if has_uri_scheme_or_netloc(raw_href) {
                    (None, None)
                } else if let Some(f) = raw_href.strip_prefix('#') {
                    (Some(chapter.href.clone()), Some(f.to_owned()))
                } else {
                    resolve_archive_href(posix_dirname(&chapter.href), raw_href, true)
                        .ok()
                        .flatten()
                        .map(|(p, f)| (Some(p), f))
                        .unwrap_or((None, None))
                };
                let target_href = remap_rebuilt_href(
                    raw_href,
                    resolved_p.as_deref(),
                    frag.as_deref(),
                    &chapter.href,
                    old_to_new_chapter,
                );
                body.push_str(&format!(
                    "  <p{id_attr}><a href=\"{}\">{esc}</a>{nr_html}</p>\n",
                    escape_xml_attr(&target_href)
                ));
            }
            UnitKind::Paragraph | UnitKind::Footnote | UnitKind::TableCell | UnitKind::Other => {
                body.push_str(&format!("  <p{id_attr}>{esc}{nr_html}</p>\n"));
            }
        }
    }

    close_containers(&mut open_list, &mut open_footnote, &mut body);
    // Emit images placed after the last unit (or in an image-only chapter).
    emit_images(chapter.units.len(), &mut body);

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE html>\n\
<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"{esc_lang}\" lang=\"{esc_lang}\">\n\
<head>\n\
  <meta charset=\"utf-8\"/>\n\
  <title>{esc_title}</title>\n\
  <link rel=\"stylesheet\" type=\"text/css\" href=\"../Styles/noveloud.css\"/>\n\
</head>\n\
<body>\n\
{body}\
</body>\n\
</html>\n"
    )
}

fn render_rebuilt_nav_xhtml(
    book_title: &str,
    lang: &str,
    chapters: &[(String, String, String, bool, Vec<u8>)],
) -> String {
    let mut items = String::new();
    for (_, href, title, _, _) in chapters {
        let rel = href.strip_prefix("OEBPS/").unwrap_or(href);
        items.push_str(&format!(
            "      <li><a href=\"{}\">{}</a></li>\n",
            escape_xml_attr(rel),
            escape_xml_text(title)
        ));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE html>\n\
<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"{}\" lang=\"{}\">\n\
<head>\n\
  <meta charset=\"utf-8\"/>\n\
  <title>{}</title>\n\
</head>\n\
<body>\n\
  <nav epub:type=\"toc\" id=\"toc\">\n\
    <h1>{}</h1>\n\
    <ol>\n\
{items}\
    </ol>\n\
  </nav>\n\
</body>\n\
</html>\n",
        escape_xml_attr(lang),
        escape_xml_attr(lang),
        escape_xml_text(book_title),
        escape_xml_text(book_title)
    )
}

fn render_rebuilt_ncx_xml(
    book_id: &str,
    book_title: &str,
    author: Option<&str>,
    chapters: &[(String, String, String, bool, Vec<u8>)],
) -> String {
    let mut points = String::new();
    for (idx, (_, href, title, _, _)) in chapters.iter().enumerate() {
        let rel = href.strip_prefix("OEBPS/").unwrap_or(href);
        let order = idx + 1;
        points.push_str(&format!(
            "    <navPoint id=\"navPoint-{order}\" playOrder=\"{order}\">\n\
      <navLabel><text>{}</text></navLabel>\n\
      <content src=\"{}\"/>\n\
    </navPoint>\n",
            escape_xml_text(title),
            escape_xml_attr(rel)
        ));
    }
    let author_xml = author
        .map(|a| {
            format!(
                "  <docAuthor><text>{}</text></docAuthor>\n",
                escape_xml_text(a)
            )
        })
        .unwrap_or_default();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\">\n\
  <head>\n\
    <meta name=\"dtb:uid\" content=\"{}\"/>\n\
    <meta name=\"dtb:depth\" content=\"1\"/>\n\
    <meta name=\"dtb:totalPageCount\" content=\"0\"/>\n\
    <meta name=\"dtb:maxPageNumber\" content=\"0\"/>\n\
  </head>\n\
  <docTitle><text>{}</text></docTitle>\n\
{author_xml}\
  <navMap>\n\
{points}\
  </navMap>\n\
</ncx>\n",
        escape_xml_attr(book_id),
        escape_xml_text(book_title)
    )
}

#[allow(clippy::too_many_arguments)]
fn render_rebuilt_opf_xml(
    book_id: &str,
    book_title: &str,
    author: Option<&str>,
    lang: &str,
    metadata: &BookMetadata,
    cover: Option<&(String, String)>,
    image_order: &[String],
    image_map: &HashMap<String, (String, String)>,
    chapters: &[(String, String, String, bool, Vec<u8>)],
) -> String {
    let mut meta = String::new();
    meta.push_str(&format!(
        "    <dc:identifier id=\"bookid\">{}</dc:identifier>\n",
        escape_xml_text(book_id)
    ));
    meta.push_str(&format!(
        "    <dc:title>{}</dc:title>\n",
        escape_xml_text(book_title)
    ));
    meta.push_str(&format!(
        "    <dc:language>{}</dc:language>\n",
        escape_xml_text(lang)
    ));
    if let Some(a) = author {
        meta.push_str(&format!(
            "    <dc:creator>{}</dc:creator>\n",
            escape_xml_text(a)
        ));
    }
    if let Some(ref p) = metadata.publisher {
        meta.push_str(&format!(
            "    <dc:publisher>{}</dc:publisher>\n",
            escape_xml_text(p)
        ));
    }
    if let Some(ref d) = metadata.description {
        meta.push_str(&format!(
            "    <dc:description>{}</dc:description>\n",
            escape_xml_text(d)
        ));
    }
    if let Some(ref r) = metadata.rights {
        meta.push_str(&format!(
            "    <dc:rights>{}</dc:rights>\n",
            escape_xml_text(r)
        ));
    }
    if let Some(ref dt) = metadata.date {
        meta.push_str(&format!("    <dc:date>{}</dc:date>\n", escape_xml_text(dt)));
    }
    for s in &metadata.subjects {
        meta.push_str(&format!(
            "    <dc:subject>{}</dc:subject>\n",
            escape_xml_text(s)
        ));
    }
    meta.push_str("    <meta property=\"dcterms:modified\">2026-01-01T00:00:00Z</meta>\n");
    if let Some((cover_id, _)) = cover {
        meta.push_str(&format!(
            "    <meta name=\"cover\" content=\"{}\"/>\n",
            escape_xml_attr(cover_id)
        ));
    }

    let mut manifest = String::new();
    manifest.push_str(
        "    <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\n",
    );
    manifest.push_str(
        "    <item id=\"ncx\" href=\"toc.ncx\" media-type=\"application/x-dtbncx+xml\"/>\n",
    );
    manifest
        .push_str("    <item id=\"css\" href=\"Styles/noveloud.css\" media-type=\"text/css\"/>\n");

    let cover_path = cover.map(|(_, p)| p.as_str());
    for (idx, old_path) in image_order.iter().enumerate() {
        if let Some((new_path, mt)) = image_map.get(old_path) {
            let rel = new_path.strip_prefix("OEBPS/").unwrap_or(new_path);
            let is_cover = cover_path == Some(new_path.as_str());
            let item_id = if is_cover {
                "cover-image".to_owned()
            } else {
                format!("img{:04}", idx + 1)
            };
            let prop = if is_cover {
                " properties=\"cover-image\""
            } else {
                ""
            };
            manifest.push_str(&format!(
                "    <item id=\"{item_id}\" href=\"{}\" media-type=\"{}\"{prop}/>\n",
                escape_xml_attr(rel),
                escape_xml_attr(mt)
            ));
        }
    }

    let mut spine = String::new();
    for (item_id, href, _, linear, _) in chapters {
        let rel = href.strip_prefix("OEBPS/").unwrap_or(href);
        manifest.push_str(&format!(
            "    <item id=\"{item_id}\" href=\"{}\" media-type=\"application/xhtml+xml\"/>\n",
            escape_xml_attr(rel)
        ));
        if *linear {
            spine.push_str(&format!("    <itemref idref=\"{item_id}\"/>\n"));
        } else {
            spine.push_str(&format!(
                "    <itemref idref=\"{item_id}\" linear=\"no\"/>\n"
            ));
        }
    }

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"bookid\">\n\
  <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n\
{meta}\
  </metadata>\n\
  <manifest>\n\
{manifest}\
  </manifest>\n\
  <spine toc=\"ncx\">\n\
{spine}\
  </spine>\n\
</package>\n"
    )
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn relative_href_from_text_dir(archive_path: &str) -> String {
    if let Some(rest) = archive_path.strip_prefix("OEBPS/") {
        format!("../{rest}")
    } else {
        format!("../../{archive_path}")
    }
}

fn remap_rebuilt_href(
    raw_href: &str,
    resolved_path: Option<&str>,
    fragment: Option<&str>,
    current_old_href: &str,
    old_to_new_chapter: &HashMap<String, String>,
) -> String {
    if has_uri_scheme_or_netloc(raw_href) {
        return raw_href.to_owned();
    }
    if let Some(resolved) = resolved_path {
        if resolved == current_old_href
            && let Some(frag) = fragment
        {
            return format!("#{frag}");
        }
        if let Some(new_target) = old_to_new_chapter.get(resolved) {
            let file_name = new_target.rsplit('/').next().unwrap_or(new_target);
            return match fragment {
                Some(frag) => format!("{file_name}#{frag}"),
                None => file_name.to_owned(),
            };
        }
    }
    raw_href.to_owned()
}

fn infer_image_media_type(
    archive_path: &str,
    hint: Option<&str>,
    manifest: &HashMap<String, ManifestEntry>,
    data: &[u8],
) -> String {
    if data.starts_with(PNG_SIGNATURE) {
        return "image/png".to_owned();
    }
    if data.starts_with(JPEG_SIGNATURE) {
        return "image/jpeg".to_owned();
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return "image/gif".to_owned();
    }
    if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return "image/webp".to_owned();
    }
    if let Some(h) = hint.filter(|s| s.starts_with("image/")) {
        return h.to_owned();
    }
    if let Some(entry) = manifest.get(archive_path)
        && entry.media_type.starts_with("image/")
    {
        return entry.media_type.clone();
    }
    let lower = archive_path.to_ascii_lowercase();
    if lower.ends_with(".svg") {
        "image/svg+xml".to_owned()
    } else if lower.ends_with(".png") {
        "image/png".to_owned()
    } else if lower.ends_with(".gif") {
        "image/gif".to_owned()
    } else if lower.ends_with(".webp") {
        "image/webp".to_owned()
    } else {
        "image/jpeg".to_owned()
    }
}

fn extension_for_media_type(mt: &str, fallback_path: &str) -> &'static str {
    match mt {
        "image/png" => ".png",
        "image/jpeg" | "image/jpg" => ".jpg",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        "image/svg+xml" => ".svg",
        _ => {
            let lower = fallback_path.to_ascii_lowercase();
            if lower.ends_with(".png") {
                ".png"
            } else if lower.ends_with(".gif") {
                ".gif"
            } else if lower.ends_with(".webp") {
                ".webp"
            } else if lower.ends_with(".svg") {
                ".svg"
            } else {
                ".jpg"
            }
        }
    }
}

fn find_dc_prefix(root: Node<'_, '_>, metadata: Node<'_, '_>) -> Option<String> {
    for node in [metadata, root] {
        for ns in node.namespaces() {
            if ns.uri() == DC_NAMESPACE {
                return ns.name().map(str::to_owned);
            }
        }
    }
    None
}

fn format_dc_element(dc_prefix: Option<&str>, local: &str, escaped_val: &str) -> String {
    match dc_prefix {
        Some(prefix) if !prefix.is_empty() => {
            format!("    <{prefix}:{local}>{escaped_val}</{prefix}:{local}>\n")
        }
        _ => format!("    <dc:{local} xmlns:dc=\"{DC_NAMESPACE}\">{escaped_val}</dc:{local}>\n"),
    }
}

fn xml_element_id(node: Node<'_, '_>) -> Option<String> {
    node.attribute("id")
        .or_else(|| node.attribute((roxmltree::NS_XML_URI, "id")))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn collect_semantic_types(node: Node<'_, '_>) -> Vec<String> {
    let mut out = Vec::new();
    for val in [
        node.attribute((EPUB_OPS_NS, "type")),
        node.attribute("epub:type"),
        node.attribute("type"),
        node.attribute("role"),
    ]
    .into_iter()
    .flatten()
    {
        for tok in val.split_whitespace() {
            let low = tok.to_ascii_lowercase();
            if !out.contains(&low) {
                out.push(low);
            }
        }
    }
    out
}

fn is_footnote_element(node: Node<'_, '_>) -> bool {
    let tag = node.tag_name().name();
    if tag == "aside" {
        return true;
    }
    collect_semantic_types(node).iter().any(|t| {
        matches!(
            t.as_str(),
            "footnote"
                | "endnote"
                | "rearnote"
                | "note"
                | "doc-footnote"
                | "doc-endnote"
                | "doc-rearnote"
                | "doc-note"
        )
    })
}

fn is_noteref_marker_text(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > 8 {
        return false;
    }
    // Accept markers like `1`, `[1]`, `(12)`, `*`, `†`, `‡`, `↩`, `↑`, `^`, `①`, `注1`.
    let stripped = t.trim_matches(|c: char| {
        matches!(
            c,
            '[' | ']' | '(' | ')' | '{' | '}' | '【' | '】' | '（' | '）'
        )
    });
    if stripped.is_empty() {
        return true;
    }
    let stripped = stripped
        .strip_prefix('注')
        .or_else(|| stripped.strip_prefix('註'))
        .unwrap_or(stripped);
    !stripped.is_empty()
        && stripped.chars().all(|c| {
            c.is_ascii_digit()
                || matches!(
                    c,
                    '*' | '†' | '‡' | '§' | '↩' | '↵' | '↑' | '▲' | '^' | '#' | '①'..='⑳'
                )
        })
}

fn is_element_hidden(node: Node<'_, '_>) -> bool {
    if node.has_attribute("hidden") {
        return true;
    }
    if let Some(style) = node.attribute("style")
        && (DISPLAY_NONE_RE.is_match(style) || HIDDEN_STYLE_RE.is_match(style))
    {
        return true;
    }
    false
}

fn is_skip_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script" | "style" | "noscript" | "template" | "head" | "rt" | "rp"
    )
}

fn is_pure_inline_tag(tag: &str) -> bool {
    matches!(
        tag,
        "em" | "i"
            | "strong"
            | "b"
            | "u"
            | "s"
            | "del"
            | "ins"
            | "span"
            | "small"
            | "big"
            | "sub"
            | "sup"
            | "mark"
            | "q"
            | "cite"
            | "abbr"
            | "code"
            | "kbd"
            | "samp"
            | "var"
            | "time"
            | "bdi"
            | "bdo"
            | "ruby"
            | "rb"
            | "rt"
            | "rp"
            | "font"
            | "dfn"
            | "wbr"
    )
}

fn is_leaf_candidate_block(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "li"
            | "dt"
            | "dd"
            | "figcaption"
            | "blockquote"
            | "pre"
            | "address"
            | "caption"
            | "td"
            | "th"
            | "div"
    )
}

fn element_unit_kind(tag: &str, fallback: UnitKind) -> UnitKind {
    match tag {
        "h1" => UnitKind::Heading(1),
        "h2" => UnitKind::Heading(2),
        "h3" => UnitKind::Heading(3),
        "h4" => UnitKind::Heading(4),
        "h5" => UnitKind::Heading(5),
        "h6" => UnitKind::Heading(6),
        "p" => UnitKind::Paragraph,
        "li" => UnitKind::ListItem,
        "blockquote" => UnitKind::Blockquote,
        "figcaption" | "caption" => UnitKind::Caption,
        "td" | "th" => UnitKind::TableCell,
        "pre" => UnitKind::Preformatted,
        _ => fallback,
    }
}

fn is_pure_inline_subtree(node: Node<'_, '_>) -> bool {
    if !node.is_element() {
        return true;
    }
    let tag = node.tag_name().name();
    if is_element_hidden(node) || is_skip_tag(tag) {
        return tag == "rt" || tag == "rp";
    }
    if !is_pure_inline_tag(tag) {
        return false;
    }
    for child in node.children() {
        if child.is_element() && !is_pure_inline_subtree(child) {
            return false;
        }
    }
    true
}

fn unwrap_single_inline_wrapper<'a, 'input>(mut node: Node<'a, 'input>) -> Node<'a, 'input> {
    loop {
        let mut sig_elem: Option<Node<'a, 'input>> = None;
        let mut can_unwrap = true;
        for child in node.children() {
            if child.is_comment() || child.is_pi() {
                continue;
            }
            if child.is_text() {
                if child.text().is_some_and(|t| !t.trim().is_empty()) {
                    can_unwrap = false;
                    break;
                }
            } else if child.is_element() {
                let tag = child.tag_name().name();
                if sig_elem.is_some()
                    || !is_pure_inline_tag(tag)
                    || matches!(tag, "ruby" | "rt" | "rp" | "wbr")
                    || is_element_hidden(child)
                {
                    can_unwrap = false;
                    break;
                }
                sig_elem = Some(child);
            }
        }
        if can_unwrap && let Some(inner) = sig_elem {
            node = inner;
        } else {
            break;
        }
    }
    node
}

fn try_extract_pure_leaf<'a, 'input>(
    el: Node<'a, 'input>,
    xml: &str,
    in_pre: bool,
) -> Option<(Node<'a, 'input>, String, String)> {
    let target = unwrap_single_inline_wrapper(el);
    // Verify all children of `target` are text or pure inline formatting subtrees.
    let mut raw_text = String::new();
    let mut preserved_anchors = String::new();
    for child in target.children() {
        if child.is_comment() || child.is_pi() {
            continue;
        }
        if child.is_text() {
            if let Some(t) = child.text() {
                raw_text.push_str(t);
            }
        } else if child.is_element() {
            let tag = child.tag_name().name();
            if is_element_hidden(child) {
                return None;
            }
            if tag == "a"
                && child.attribute("href").is_none()
                && visible_node_text(child).trim().is_empty()
            {
                preserved_anchors.push_str(&xml[child.range()]);
                continue;
            }
            if !is_pure_inline_subtree(child) {
                return None;
            }
            collect_inline_text_and_anchors(child, xml, &mut raw_text, &mut preserved_anchors);
        }
    }
    let visible = if in_pre {
        normalize_pre_text(&raw_text)
    } else {
        collapse_whitespace(&raw_text).trim().to_owned()
    };
    Some((target, visible, preserved_anchors))
}

fn collect_inline_text_and_anchors(
    node: Node<'_, '_>,
    xml: &str,
    out_text: &mut String,
    out_anchors: &mut String,
) {
    if node.is_text() {
        if let Some(t) = node.text() {
            out_text.push_str(t);
        }
        return;
    }
    if !node.is_element() {
        return;
    }
    let tag = node.tag_name().name();
    if is_skip_tag(tag) || is_element_hidden(node) {
        return;
    }
    if let Some(id) = xml_element_id(node) {
        if visible_node_text(node).trim().is_empty() {
            out_anchors.push_str(&xml[node.range()]);
            return;
        }
        out_anchors.push_str(&format!(r#"<span id="{}"></span>"#, escape_xml_attr(&id)));
    }
    for child in node.children() {
        collect_inline_text_and_anchors(child, xml, out_text, out_anchors);
    }
}

fn compute_block_omit_span(
    outer_el: Node<'_, '_>,
    el_id: Option<&str>,
    has_preserved_anchors: bool,
    referenced_fragments: &HashSet<String>,
) -> (Range<usize>, Option<String>) {
    let keep_outer =
        has_preserved_anchors || el_id.is_some_and(|id| referenced_fragments.contains(id));
    if keep_outer && let (Some(first), Some(last)) = (outer_el.first_child(), outer_el.last_child())
    {
        // Keep the enclosing block tag (with its `id` and valid block nesting), emptying inner text.
        (first.range().start..last.range().end, None)
    } else {
        (outer_el.range(), None)
    }
}

fn is_sole_significant_child(child: Node<'_, '_>, parent: Node<'_, '_>) -> bool {
    for sib in parent.children() {
        if sib == child || sib.is_comment() || sib.is_pi() {
            continue;
        }
        if sib.is_text() {
            if sib.text().is_some_and(|t| !t.trim().is_empty()) {
                return false;
            }
        } else {
            return false;
        }
    }
    true
}

fn visible_node_text(node: Node<'_, '_>) -> String {
    let mut out = String::new();
    for child in node.children() {
        if child.is_text() {
            if let Some(t) = child.text() {
                out.push_str(t);
            }
        } else if child.is_element() {
            let tag = child.tag_name().name();
            if !is_skip_tag(tag) && !is_element_hidden(child) {
                out.push_str(&visible_node_text(child));
            }
        }
    }
    out
}

fn normalize_pre_text(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<&str> = normalized.split('\n').map(str::trim_end).collect();
    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn img_src_attr<'a>(node: Node<'a, '_>) -> &'a str {
    let src = node.attribute("src").unwrap_or("").trim();
    if !src.is_empty() {
        return src;
    }
    let srcset = node.attribute("srcset").unwrap_or("").trim();
    if !srcset.is_empty() {
        let first = srcset.split(',').next().unwrap_or("").trim();
        return first.split_whitespace().next().unwrap_or("");
    }
    ""
}

fn image_href_attr<'a>(node: Node<'a, '_>) -> &'a str {
    if let Some(v) = node.attribute(("http://www.w3.org/1999/xlink", "href"))
        && !v.trim().is_empty()
    {
        return v.trim();
    }
    if let Some(v) = node.attribute("xlink:href")
        && !v.trim().is_empty()
    {
        return v.trim();
    }
    if let Some(v) = node.attribute("href")
        && !v.trim().is_empty()
    {
        return v.trim();
    }
    ""
}

fn classify_chapter_kind(
    item: &ManifestEntry,
    cover_wrappers: &HashSet<String>,
    body_types: &[String],
    linear: bool,
    is_non_reading: bool,
) -> ChapterKind {
    if item.has_property("nav")
        || item.properties.iter().any(|p| p == "toc" || p == "doc-toc")
        || body_types
            .iter()
            .any(|t| t == "toc" || t == "doc-toc" || t == "nav")
    {
        return ChapterKind::Toc;
    }
    if cover_wrappers.contains(&item.href)
        || item
            .properties
            .iter()
            .any(|p| p == "cover" || p == "doc-cover")
        || body_types.iter().any(|t| t == "cover" || t == "doc-cover")
    {
        return ChapterKind::Cover;
    }
    if item.properties.iter().chain(body_types.iter()).any(|t| {
        matches!(
            t.as_str(),
            "copyright" | "copyright-page" | "doc-copyright" | "colophon" | "doc-colophon"
        )
    }) {
        return ChapterKind::Copyright;
    }
    if item.properties.iter().chain(body_types.iter()).any(|t| {
        matches!(
            t.as_str(),
            "footnotes" | "endnotes" | "rearnotes" | "notes" | "doc-endnotes"
        )
    }) || !linear
    {
        return ChapterKind::Notes;
    }
    if item.properties.iter().chain(body_types.iter()).any(|t| {
        matches!(
            t.as_str(),
            "frontmatter" | "titlepage" | "dedication" | "foreword" | "preface"
        )
    }) {
        return ChapterKind::FrontMatter;
    }
    if item.properties.iter().chain(body_types.iter()).any(|t| {
        matches!(
            t.as_str(),
            "backmatter" | "afterword" | "appendix" | "glossary"
        )
    }) {
        return ChapterKind::BackMatter;
    }
    if is_non_reading {
        ChapterKind::FrontMatter
    } else {
        ChapterKind::Content
    }
}

fn is_non_reading_type(tok: &str) -> bool {
    matches!(
        tok,
        "cover"
            | "doc-cover"
            | "toc"
            | "doc-toc"
            | "nav"
            | "landmarks"
            | "page-list"
            | "loi"
            | "lot"
            | "copyright"
            | "copyright-page"
            | "doc-copyright"
            | "colophon"
            | "doc-colophon"
    )
}

fn is_ignored_language(lang: &str) -> bool {
    matches!(
        lang,
        "und" | "zxx" | "mul" | "mis" | "na" | "nil" | "xx" | "xxx" | "zz"
    )
}

fn is_html_extension(href: &str) -> bool {
    let lower = href.to_ascii_lowercase();
    lower.ends_with(".xhtml") || lower.ends_with(".html") || lower.ends_with(".htm")
}

fn resolve_archive_href(
    base_dir: &str,
    raw_href: &str,
    allow_external: bool,
) -> Result<Option<(String, Option<String>)>> {
    let stripped = raw_href.trim();
    if stripped.is_empty() {
        return Ok(None);
    }
    if has_uri_scheme_or_netloc(stripped) {
        if allow_external {
            return Ok(None);
        }
        bail!("Remote or external EPUB URI is not allowed: {raw_href:?}");
    }

    let mut parts = stripped.splitn(2, '#');
    let before_fragment = parts.next().unwrap_or("");
    let fragment = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let before_query = before_fragment.split('?').next().unwrap_or("");
    let decoded = percent_decode_str(before_query)
        .decode_utf8()
        .with_context(|| format!("Invalid UTF-8 in EPUB path reference: {raw_href:?}"))?;

    if decoded.is_empty() {
        return Ok(None);
    }
    if decoded.contains('\\') || decoded.contains('\0') || decoded.starts_with('/') {
        bail!("Unsafe EPUB path reference: {raw_href:?}");
    }

    let joined = if base_dir.is_empty() {
        decoded.into_owned()
    } else {
        format!("{base_dir}/{decoded}")
    };
    let normalized = normalize_posix_path(&joined)
        .with_context(|| format!("Path escapes EPUB archive root: {raw_href:?}"))?;
    Ok(Some((normalized, fragment)))
}

fn has_uri_scheme_or_netloc(s: &str) -> bool {
    if s.starts_with("//") {
        return true;
    }
    if let Some(colon) = s.find(':') {
        let prefix = &s[..colon];
        if !prefix.is_empty()
            && !prefix.contains('/')
            && !prefix.contains('?')
            && !prefix.contains('#')
            && prefix
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic())
            && prefix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return true;
        }
    }
    false
}

fn posix_dirname(path: &str) -> &str {
    match path.rfind('/') {
        Some(idx) => &path[..idx],
        None => "",
    }
}

fn clean_metadata_text(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            let code = ch as u32;
            if code >= 32 && code != 127 { ch } else { ' ' }
        })
        .collect();
    collapse_whitespace(&cleaned).trim().to_owned()
}

fn parse_optional_display_seq(raw: &str) -> Option<u64> {
    if raw.is_empty() || !raw.is_ascii() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let normalized = raw.trim_start_matches('0');
    let normalized = if normalized.is_empty() {
        "0"
    } else {
        normalized
    };
    if normalized.len() > MAX_DISPLAY_SEQ_DIGITS {
        return None;
    }
    normalized.parse::<u64>().ok()
}

fn title_type_priority(title_type: &str) -> u8 {
    match title_type {
        "main" => 0,
        "" => 1,
        "extended" => 2,
        "short" => 3,
        "edition" => 5,
        "collection" => 6,
        "subtitle" => 7,
        _ => 4,
    }
}

fn select_book_title(
    raw_titles: &[(String, String, usize)],
    title_types: &HashMap<String, String>,
    display_seqs: &HashMap<String, u64>,
) -> Option<String> {
    raw_titles
        .iter()
        .min_by_key(|(title_id, _, doc_idx)| {
            let ttype = if title_id.is_empty() {
                ""
            } else {
                title_types.get(title_id).map(String::as_str).unwrap_or("")
            };
            let seq = if title_id.is_empty() {
                DEFAULT_DISPLAY_SEQ
            } else {
                display_seqs
                    .get(title_id)
                    .copied()
                    .unwrap_or(DEFAULT_DISPLAY_SEQ)
            };
            (title_type_priority(ttype), seq, *doc_idx)
        })
        .map(|(_, text, _)| text.clone())
}

fn node_iter_text(node: Node<'_, '_>) -> String {
    let mut out = String::new();
    for desc in node.descendants() {
        if desc.is_text()
            && let Some(t) = desc.text()
        {
            out.push_str(t);
        }
    }
    out
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' {
            in_tag = false;
        } else if !in_tag {
            out.push(ch);
        }
    }
    out
}

fn decode_basic_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';')
            && semi <= 24
        {
            let ent = &after[..semi];
            let decoded = match ent {
                "amp" => Some("&".to_owned()),
                "lt" => Some("<".to_owned()),
                "gt" => Some(">".to_owned()),
                "quot" => Some("\"".to_owned()),
                "apos" => Some("'".to_owned()),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string())
                }
                _ if ent.starts_with('#') => ent[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string()),
                _ => html_named_entity_codepoint(ent)
                    .and_then(char::from_u32)
                    .map(|c| c.to_string()),
            };
            if let Some(ch) = decoded {
                out.push_str(&ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}
