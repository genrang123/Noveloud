//! Bounded EPUB parser: spine order, NCX/EPUB3 navigation, metadata, and cover discovery.

use crate::txt::{collapse_whitespace, decode_text_bytes};
use crate::zip::{BudgetedZipReader, normalize_posix_path};
use crate::{CoverFormat, CoverImage, DraftChapter, EpubMetadata, ParsedBook};
use anyhow::{Context, Result, bail, ensure};
use encoding_rs::Encoding;
use percent_encoding::percent_decode_str;
use regex::Regex;
use roxmltree::{Document, Node, ParsingOptions};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::LazyLock;

pub const MAX_META_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_DOC_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_TOTAL_EPUB_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_COVER_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_METADATA_EPUB_BYTES: usize = 32 * 1024 * 1024;

const MAX_COVER_WRAPPER_ATTEMPTS: usize = 4;
const MAX_COVER_IMAGE_ATTEMPTS: usize = 8;
const MAX_DISPLAY_SEQ_DIGITS: usize = 9;
const DEFAULT_DISPLAY_SEQ: u64 = 1_000_000_000;

const IDPF_OBFUSCATION: &str = "http://www.idpf.org/2008/embedding";
const ADOBE_OBFUSCATION: &str = "http://ns.adobe.com/pdf/enc#RC";
const DC_NAMESPACE: &str = "http://purl.org/dc/elements/1.1/";

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG_SIGNATURE: &[u8] = b"\xff\xd8\xff";

static LANG_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z]{2,3}(?:-[a-z0-9]{1,8})*$").expect("valid lang regex"));
static HIDDEN_STYLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|;)\s*(?:display\s*:\s*none|visibility\s*:\s*hidden)\b")
        .expect("valid hidden style regex")
});
static DISPLAY_NONE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|;)\s*display\s*:\s*none\b").expect("valid display none regex")
});
static ENTITY_DECL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<!ENTITY\b").expect("valid entity regex"));
static XML_ENCODING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)<\?xml[^>]*encoding\s*=\s*["']([^"']+)["']"#).expect("valid xml enc regex")
});

pub(super) fn is_non_reading_type(tok: &str) -> bool {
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

pub(super) fn is_ignored_language(lang: &str) -> bool {
    matches!(
        lang,
        "und" | "zxx" | "mul" | "mis" | "na" | "nil" | "xx" | "xxx" | "zz"
    )
}

#[derive(Debug, Clone)]
pub(super) struct ManifestItem {
    pub(super) href: String,
    pub(super) media_type: String,
    pub(super) properties: Vec<String>,
}

impl ManifestItem {
    pub(super) fn has_property(&self, prop: &str) -> bool {
        self.properties.iter().any(|p| p == prop)
    }

    pub(super) fn has_non_reading_property(&self) -> bool {
        self.properties.iter().any(|p| is_non_reading_type(p))
    }

    pub(super) fn is_html(&self) -> bool {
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

pub(super) fn is_html_extension(href: &str) -> bool {
    let lower = href.to_ascii_lowercase();
    lower.ends_with(".xhtml") || lower.ends_with(".html") || lower.ends_with(".htm")
}

struct ParsedOpf {
    manifest: HashMap<String, ManifestItem>,
    manifest_items: Vec<ManifestItem>,
    manifest_by_href: HashMap<String, ManifestItem>,
    spine_items: Vec<(String, bool)>,
    ncx_id: Option<String>,
    guide_non_reading: HashSet<String>,
    guide_cover_hrefs: Vec<String>,
    meta_cover_refs: Vec<String>,
    book_title: Option<String>,
    author: Option<String>,
    source_language: Option<String>,
}

pub fn parse_epub(path: &Path) -> Result<ParsedBook> {
    Ok(parse_epub_with_spine(path)?.0)
}

/// Each parsed chapter's original spine position, including gaps for skipped documents.
pub fn parse_epub_with_spine(path: &Path) -> Result<(ParsedBook, Vec<usize>)> {
    ensure!(path.is_file(), "Story file not found: {}", path.display());
    ensure!(
        path.extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("epub")),
        "Expected an .epub file: {}",
        path.display()
    );

    let mut reader =
        BudgetedZipReader::open(path, MAX_TOTAL_EPUB_BYTES as u64, MAX_TOTAL_EPUB_BYTES)?;
    let (obfuscated_paths, opf_path, opf_bytes) = read_epub_package_header(&mut reader)?;
    let opf_dir = posix_dirname(&opf_path);
    let parsed = parse_opf_document(&opf_bytes, opf_dir, true)?;
    ensure!(!parsed.spine_items.is_empty(), "Invalid EPUB: empty spine");

    let mut nav_titles: HashMap<String, String> = HashMap::new();
    let mut nav_non_reading: HashSet<String> = HashSet::new();
    let mut nav_covers = NavCoverCache::new();
    let mut cache_remaining = MAX_META_BYTES;

    for item in &parsed.manifest_items {
        if !item.has_property("nav") || nav_covers.contains_key(item.href.as_str()) {
            continue;
        }
        if obfuscated_paths.contains(&item.href) || !reader.contains(&item.href) {
            bail!(
                "EPUB navigation document unavailable or encrypted: {}",
                item.href
            );
        }
        let nav_bytes = reader.read(&item.href, MAX_META_BYTES)?;
        let nav_doc = parse_nav_document(&nav_bytes, posix_dirname(&item.href), false)?;
        nav_covers.insert(
            item.href.as_str(),
            CachedNavCover::retain_if_fits(nav_bytes, nav_doc.cover_paths, &mut cache_remaining),
        );
        for (href, title) in nav_doc.titles {
            nav_titles.entry(href).or_insert(title);
        }
        nav_non_reading.extend(nav_doc.non_reading_paths);
    }

    let mut ncx_titles: HashMap<String, String> = HashMap::new();
    let ncx_item = parsed
        .ncx_id
        .as_deref()
        .and_then(|id| parsed.manifest.get(id))
        .or_else(|| {
            parsed
                .manifest_items
                .iter()
                .find(|item| item.media_type == "application/x-dtbncx+xml")
        });
    if let Some(ncx) = ncx_item
        && reader.contains(&ncx.href)
    {
        if obfuscated_paths.contains(&ncx.href) {
            bail!("EPUB NCX document is encrypted: {}", ncx.href);
        }
        let ncx_bytes = reader.read(&ncx.href, MAX_META_BYTES)?;
        ncx_titles = parse_ncx_xml(&ncx_bytes, posix_dirname(&ncx.href))?;
    }

    let mut non_reading_paths = parsed.guide_non_reading.clone();
    non_reading_paths.extend(nav_non_reading);

    let mut chapters: Vec<DraftChapter> = Vec::new();
    let mut spine_positions = Vec::new();
    for (spine_index, (idref, nonlinear)) in parsed.spine_items.iter().enumerate() {
        let item = parsed
            .manifest
            .get(idref)
            .with_context(|| format!("EPUB spine references missing manifest item: {idref}"))?;
        if obfuscated_paths.contains(&item.href) {
            bail!("EPUB content file is encrypted/obfuscated: {}", item.href);
        }
        if item.has_non_reading_property() || non_reading_paths.contains(&item.href) {
            continue;
        }
        if !item.is_html() {
            continue;
        }
        if !reader.contains(&item.href) {
            bail!("EPUB spine item missing from archive: {}", item.href);
        }

        let doc_bytes = reader.read(&item.href, MAX_DOC_BYTES)?;
        let doc_text = decode_text_bytes(&doc_bytes, None)?;
        let extracted = extract_html_content(&doc_text, false);
        if extracted.is_non_reading || extracted.text.is_empty() {
            continue;
        }

        let title = nav_titles
            .get(&item.href)
            .cloned()
            .or_else(|| ncx_titles.get(&item.href).cloned())
            .or(extracted.first_heading)
            .or(extracted.head_title)
            .unwrap_or_else(|| format!("Section {}", chapters.len() + 1));

        spine_positions.push(spine_index);
        chapters.push(DraftChapter {
            title,
            text: extracted.text,
            included: !nonlinear,
        });
    }

    ensure!(!chapters.is_empty(), "EPUB contains no readable chapters");
    if !chapters.iter().any(|c| c.included) {
        for chapter in &mut chapters {
            chapter.included = true;
        }
    }

    let cover = discover_epub_cover(
        &mut reader,
        &obfuscated_paths,
        opf_dir,
        &parsed,
        &nav_covers,
    );

    Ok((
        ParsedBook {
            author: parsed.author,
            chapters,
            title: parsed.book_title,
            source_language: parsed.source_language,
            cover,
        },
        spine_positions,
    ))
}

pub fn read_epub_metadata(path: &Path, include_cover: bool) -> Result<EpubMetadata> {
    ensure!(path.is_file(), "Story file not found: {}", path.display());
    ensure!(
        path.extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("epub")),
        "Expected an .epub file: {}",
        path.display()
    );
    let total_budget = MAX_TOTAL_EPUB_BYTES.min(MAX_METADATA_EPUB_BYTES);
    let mut reader = BudgetedZipReader::open(path, MAX_TOTAL_EPUB_BYTES as u64, total_budget)?;
    let (obfuscated_paths, opf_path, opf_bytes) = read_epub_package_header(&mut reader)?;
    let opf_dir = posix_dirname(&opf_path);
    let parsed = parse_opf_document(&opf_bytes, opf_dir, false)?;
    let cover = if include_cover {
        discover_epub_cover(
            &mut reader,
            &obfuscated_paths,
            opf_dir,
            &parsed,
            &NavCoverCache::new(),
        )
    } else {
        None
    };
    Ok(EpubMetadata {
        title: parsed.book_title,
        source_language: parsed.source_language,
        cover,
    })
}

fn read_epub_package_header(
    reader: &mut BudgetedZipReader,
) -> Result<(HashSet<String>, String, Vec<u8>)> {
    for drm_marker in [
        "META-INF/rights.xml",
        "META-INF/sinf.xml",
        "META-INF/license.lcpl",
    ] {
        if reader.contains(drm_marker) {
            bail!("DRM-protected EPUB is not supported ({drm_marker})");
        }
    }

    let mut obfuscated_paths = HashSet::new();
    if reader.contains("META-INF/encryption.xml") {
        let enc_bytes = reader.read("META-INF/encryption.xml", MAX_META_BYTES)?;
        obfuscated_paths = parse_encryption_xml(&enc_bytes)?;
    }

    if !reader.contains("META-INF/container.xml") {
        bail!("Invalid EPUB: missing META-INF/container.xml");
    }
    let container_bytes = reader.read("META-INF/container.xml", MAX_META_BYTES)?;
    let opf_path = parse_container_xml(&container_bytes)?;

    if obfuscated_paths.contains(&opf_path) || !reader.contains(&opf_path) {
        bail!("EPUB package document unavailable or encrypted: {opf_path}");
    }
    let opf_bytes = reader.read(&opf_path, MAX_META_BYTES)?;
    Ok((obfuscated_paths, opf_path, opf_bytes))
}

fn has_entity_declaration(data: &[u8]) -> bool {
    if data.windows(8).any(|w| w.eq_ignore_ascii_case(b"<!ENTITY")) {
        return true;
    }
    if !data.contains(&0) {
        return false;
    }
    for little in [true, false] {
        let rest = if little {
            data.strip_prefix(&[0xFF, 0xFE]).unwrap_or(data)
        } else {
            data.strip_prefix(&[0xFE, 0xFF]).unwrap_or(data)
        };
        if let Ok(text) = crate::txt::decode_utf16(rest, little)
            && ENTITY_DECL_RE.is_match(&text)
        {
            return true;
        }
    }
    false
}

pub(crate) fn decode_xml_utf8(data: &[u8], label: &str) -> Result<String> {
    if has_entity_declaration(data) {
        bail!("Unsafe XML entity declaration in {label}");
    }
    let decoded = if data.starts_with(&[0xFF, 0xFE])
        || data.starts_with(&[0xFE, 0xFF])
        || data.starts_with(&[0xEF, 0xBB, 0xBF])
        || data.starts_with(&[0x00, 0x00, 0xFE, 0xFF])
        || data.starts_with(&[0xFF, 0xFE, 0x00, 0x00])
    {
        decode_text_bytes(data, None)
            .with_context(|| format!("Malformed XML encoding in {label}"))?
    } else if let Ok(s) = std::str::from_utf8(data) {
        s.to_owned()
    } else {
        let head_len = data.len().min(512);
        let head = String::from_utf8_lossy(&data[..head_len]);
        if let Some(caps) = XML_ENCODING_RE.captures(&head) {
            let enc_label = caps[1].trim();
            let enc = Encoding::for_label(enc_label.as_bytes())
                .with_context(|| format!("Unsupported XML encoding {enc_label:?} in {label}"))?;
            let (text, _, had_errors) = enc.decode(data);
            ensure!(!had_errors, "Malformed XML encoding in {label}");
            text.into_owned()
        } else {
            bail!("Malformed UTF-8 XML in {label}");
        }
    };
    Ok(strip_xml_encoding_attr(&decoded))
}

fn strip_xml_encoding_attr(xml: &str) -> String {
    // roxmltree parses UTF-8 strings; if a transcoded doc still says encoding="UTF-16", normalize it.
    if let Some(end) = xml.find("?>")
        && xml.trim_start().starts_with("<?xml")
    {
        let decl = &xml[..end + 2];
        if decl.contains("encoding") {
            let cleaned = XML_ENCODING_RE.replace(decl, |caps: &regex::Captures<'_>| {
                caps[0].replace(&caps[1], "UTF-8")
            });
            return format!("{cleaned}{}", &xml[end + 2..]);
        }
    }
    xml.to_owned()
}

fn parse_xml_doc<'a>(text: &'a str, label: &str) -> Result<Document<'a>> {
    let opts = ParsingOptions {
        allow_dtd: false,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(text, opts).with_context(|| format!("Malformed XML in {label}"))
}

fn parse_encryption_xml(data: &[u8]) -> Result<HashSet<String>> {
    let text = decode_xml_utf8(data, "META-INF/encryption.xml")?;
    let doc = parse_xml_doc(&text, "META-INF/encryption.xml")?;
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
        if let Some(resolved) = resolve_archive_path("", uri, false)? {
            obfuscated.insert(resolved);
        }
    }

    Ok(obfuscated)
}

fn parse_container_xml(data: &[u8]) -> Result<String> {
    let text = decode_xml_utf8(data, "META-INF/container.xml")?;
    let doc = parse_xml_doc(&text, "META-INF/container.xml")?;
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
        if let Some(resolved) = resolve_archive_path("", full_path, false)? {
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

pub(super) fn resolve_archive_path(
    base_dir: &str,
    raw_href: &str,
    allow_external: bool,
) -> Result<Option<String>> {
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

    let before_fragment = stripped.split('#').next().unwrap_or("");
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
    Ok(Some(normalized))
}

fn safe_resolve_optional_path(base_dir: &str, raw_href: &str) -> Option<String> {
    resolve_archive_path(base_dir, raw_href, true)
        .ok()
        .flatten()
}

pub(super) fn has_uri_scheme_or_netloc(s: &str) -> bool {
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

pub(super) fn posix_dirname(path: &str) -> &str {
    match path.rfind('/') {
        Some(idx) => &path[..idx],
        None => "",
    }
}

fn posix_ext_lower(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    match file.rfind('.') {
        Some(idx) if idx > 0 => file[idx..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

pub(super) fn clean_epub_metadata_text(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            let code = ch as u32;
            if code >= 32 && code != 127 { ch } else { ' ' }
        })
        .collect();
    collapse_whitespace(&cleaned).trim().to_owned()
}

pub(super) fn parse_optional_display_seq(raw: &str) -> Option<u64> {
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

pub(super) fn title_order(
    id: &str,
    index: usize,
    title_types: &HashMap<String, String>,
    display_seqs: &HashMap<String, u64>,
) -> (u8, u64, usize) {
    if id.is_empty() {
        return (title_type_priority(""), DEFAULT_DISPLAY_SEQ, index);
    }
    let kind = title_types.get(id).map(String::as_str).unwrap_or("");
    let seq = display_seqs.get(id).copied().unwrap_or(DEFAULT_DISPLAY_SEQ);
    (title_type_priority(kind), seq, index)
}

pub(super) fn select_book_title(
    raw_titles: &[(String, String, usize)],
    title_types: &HashMap<String, String>,
    display_seqs: &HashMap<String, u64>,
) -> Option<String> {
    raw_titles
        .iter()
        .min_by_key(|(id, _, index)| title_order(id, *index, title_types, display_seqs))
        .map(|(_, text, _)| text.clone())
}

pub(super) fn node_iter_text(node: Node<'_, '_>) -> String {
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

fn parse_opf_document(data: &[u8], opf_dir: &str, strict_paths: bool) -> Result<ParsedOpf> {
    let text = decode_xml_utf8(data, "OPF package")?;
    let doc = parse_xml_doc(&text, "OPF package")?;
    let root = doc.root_element();

    let mut manifest: HashMap<String, ManifestItem> = HashMap::new();
    let mut manifest_items: Vec<ManifestItem> = Vec::new();
    let mut manifest_by_href: HashMap<String, ManifestItem> = HashMap::new();
    let mut spine_items: Vec<(String, bool)> = Vec::new();
    let mut ncx_id: Option<String> = None;
    let mut guide_non_reading: HashSet<String> = HashSet::new();
    let mut guide_cover_hrefs: Vec<String> = Vec::new();
    let mut meta_cover_refs: Vec<String> = Vec::new();
    let mut languages: Vec<String> = Vec::new();
    let mut author = None;
    let mut raw_titles: Vec<(String, String, usize)> = Vec::new();
    let mut title_types: HashMap<String, String> = HashMap::new();
    let mut display_seqs: HashMap<String, u64> = HashMap::new();

    for elem in root.children().filter(|n| n.is_element()) {
        match elem.tag_name().name() {
            "manifest" => {
                for child in elem.children().filter(|n| n.is_element()) {
                    if child.tag_name().name() != "item" {
                        continue;
                    }
                    let item_id = child.attribute("id").unwrap_or("").trim();
                    let raw_href = child.attribute("href").unwrap_or("").trim();
                    if raw_href.is_empty() {
                        continue;
                    }
                    let resolved = if strict_paths {
                        if item_id.is_empty() {
                            continue;
                        }
                        resolve_archive_path(opf_dir, raw_href, false)?
                    } else {
                        safe_resolve_optional_path(opf_dir, raw_href)
                    };
                    let Some(resolved) = resolved else {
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
                    let item = ManifestItem {
                        href: resolved.clone(),
                        media_type: media_type.clone(),
                        properties,
                    };
                    manifest_items.push(item.clone());
                    if !item_id.is_empty() {
                        manifest.insert(item_id.to_owned(), item.clone());
                    }
                    match manifest_by_href.get(&resolved) {
                        Some(existing)
                            if !existing.media_type.is_empty() || media_type.is_empty() => {}
                        _ => {
                            manifest_by_href.insert(resolved, item);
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
                        let linear = child
                            .attribute("linear")
                            .unwrap_or("")
                            .trim()
                            .eq_ignore_ascii_case("no");
                        spine_items.push((idref.to_owned(), linear));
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
                    if is_non_reading_type(&ref_type) && !raw_href.is_empty() {
                        let resolved = if strict_paths {
                            resolve_archive_path(opf_dir, raw_href, true)?
                        } else {
                            safe_resolve_optional_path(opf_dir, raw_href)
                        };
                        if let Some(resolved) = resolved {
                            guide_non_reading.insert(resolved.clone());
                            if matches!(ref_type.as_str(), "cover" | "doc-cover")
                                && !guide_cover_hrefs.contains(&resolved)
                            {
                                guide_cover_hrefs.push(resolved);
                            }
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
                    match name {
                        "language" => {
                            if ns.is_some_and(|n| n != DC_NAMESPACE) {
                                continue;
                            }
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
                        "creator" if author.is_none() && ns.is_none_or(|n| n == DC_NAMESPACE) => {
                            let name = clean_epub_metadata_text(&node_iter_text(child));
                            if !name.is_empty() {
                                author = Some(name.chars().take(256).collect());
                            }
                        }
                        "title" => {
                            if ns.is_some_and(|n| n != DC_NAMESPACE) {
                                continue;
                            }
                            let cleaned = clean_epub_metadata_text(&node_iter_text(child));
                            if !cleaned.is_empty() {
                                let title_id = child
                                    .attribute("id")
                                    .or_else(|| child.attribute((roxmltree::NS_XML_URI, "id")))
                                    .unwrap_or("")
                                    .trim()
                                    .to_owned();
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
                            }
                            let refines = child.attribute("refines").unwrap_or("").trim();
                            let prop = child
                                .attribute("property")
                                .unwrap_or("")
                                .trim()
                                .to_ascii_lowercase();
                            if let Some(rest) = refines.strip_prefix('#') {
                                let ref_id = rest.trim();
                                if !ref_id.is_empty() && !prop.is_empty() {
                                    let val = clean_epub_metadata_text(&node_iter_text(child))
                                        .to_ascii_lowercase();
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

    Ok(ParsedOpf {
        manifest,
        manifest_items,
        manifest_by_href,
        spine_items,
        ncx_id,
        guide_non_reading,
        guide_cover_hrefs,
        meta_cover_refs,
        author,
        book_title: select_book_title(&raw_titles, &title_types, &display_seqs),
        source_language,
    })
}

#[test]
fn ncx_accepts_the_epub2_public_identifier_only() {
    let public = r#"<?xml version="1.0"?>
<!DOCTYPE ncx PUBLIC "-//NISO//DTD ncx 2005-1//EN"
 "http://www.daisy.org/z3986/2005/ncx-2005-1.dtd">
<ncx><navMap/></ncx>"#;
    assert!(parse_ncx_xml(public.as_bytes(), "").is_ok());
    for invalid in [
        public.replace("www.daisy.org", "example.invalid"),
        public.replace(r#".dtd">"#, r#".dtd" [<!ENTITY a 'test'>]>"#),
    ] {
        assert!(parse_ncx_xml(invalid.as_bytes(), "").is_err());
    }
}

fn parse_ncx_xml(data: &[u8], base_dir: &str) -> Result<HashMap<String, String>> {
    let text = decode_xml_utf8(data, "NCX")?;
    // Ignore the standard EPUB 2 prologue without loading the DTD or allowing subsets.
    static NCX_PUBLIC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?x)\A(\s*(?:<\?xml[^>]*\?>\s*)?)<!DOCTYPE\s+ncx\s+PUBLIC\s+
            ["']-//NISO//DTD\s+ncx\s+2005-1//EN["']\s+
            ["']https?://www\.daisy\.org/z3986/2005/ncx-2005-1\.dtd["']\s*>"#,
        )
        .expect("valid NCX declaration")
    });
    let text = NCX_PUBLIC.replace(&text, "$1");
    let doc = parse_xml_doc(&text, "NCX")?;
    let mut exact_titles: HashMap<String, String> = HashMap::new();
    let mut first_titles: HashMap<String, String> = HashMap::new();

    for node in doc.descendants() {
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
        let Some(resolved) = resolve_archive_path(base_dir, &src, true)? else {
            continue;
        };
        first_titles
            .entry(resolved.clone())
            .or_insert_with(|| label.clone());
        if !src.contains('#') {
            exact_titles.entry(resolved).or_insert(label);
        }
    }

    let mut merged = first_titles;
    merged.extend(exact_titles);
    Ok(merged)
}

#[derive(Debug)]
enum HtmlToken {
    Start {
        name: String,
        attrs: Vec<(String, String)>,
        self_closing: bool,
    },
    End {
        name: String,
    },
    Text(String),
}

fn tokenize_html(input: &str) -> Vec<HtmlToken> {
    let mut tokens = Vec::new();
    let _: ControlFlow<()> = visit_html_tokens(input, |token| {
        tokens.push(token);
        ControlFlow::Continue(())
    });
    tokens
}

fn visit_html_tokens<B>(
    input: &str,
    mut visit: impl FnMut(HtmlToken) -> ControlFlow<B>,
) -> ControlFlow<B> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if bytes[i] != b'<' {
            let start = i;
            while i < len && bytes[i] != b'<' {
                i += 1;
            }
            let raw = &input[start..i];
            if !raw.is_empty() {
                visit(HtmlToken::Text(decode_html_entities(raw)))?;
            }
            continue;
        }

        if input[i..].starts_with("<!--") {
            if let Some(rel_end) = input[i + 4..].find("-->") {
                i += 4 + rel_end + 3;
            } else {
                break;
            }
            continue;
        }

        if input[i..].starts_with("<![CDATA[") {
            if let Some(rel_end) = input[i + 9..].find("]]>") {
                let cdata = &input[i + 9..i + 9 + rel_end];
                if !cdata.is_empty() {
                    visit(HtmlToken::Text(cdata.to_owned()))?;
                }
                i += 9 + rel_end + 3;
            } else {
                let cdata = &input[i + 9..];
                if !cdata.is_empty() {
                    visit(HtmlToken::Text(cdata.to_owned()))?;
                }
                break;
            }
            continue;
        }

        if input[i..].starts_with("<!") || input[i..].starts_with("<?") {
            if let Some(rel_end) = input[i..].find('>') {
                i += rel_end + 1;
            } else {
                break;
            }
            continue;
        }

        // Parse tag <...>
        let tag_start = i + 1;
        let mut cursor = tag_start;
        let mut quote: Option<u8> = None;
        while cursor < len {
            let b = bytes[cursor];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'>' {
                break;
            }
            cursor += 1;
        }
        if cursor >= len {
            // Unclosed '<'
            visit(HtmlToken::Text(input[i..].to_owned()))?;
            break;
        }

        let inner = input[tag_start..cursor].trim();
        i = cursor + 1;

        if inner.is_empty() {
            continue;
        }
        if let Some(rest) = inner.strip_prefix('/') {
            let name = rest
                .split(|c: char| c.is_ascii_whitespace() || c == '/')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !name.is_empty() {
                visit(HtmlToken::End { name })?;
            }
            continue;
        }

        let (raw_body, self_closing) = if let Some(stripped) = inner.strip_suffix('/') {
            (stripped.trim_end(), true)
        } else {
            (inner, false)
        };
        let (name, attrs) = parse_tag_name_and_attrs(raw_body);
        if name.is_empty() {
            continue;
        }

        let is_raw_text = matches!(name.as_str(), "script" | "style");
        visit(HtmlToken::Start {
            name: name.clone(),
            attrs,
            self_closing,
        })?;

        if is_raw_text && !self_closing {
            let Some(end) = raw_text_end(&input[i..], &name) else {
                break;
            };
            i += end;
            visit(HtmlToken::End { name })?;
        }
    }

    ControlFlow::Continue(())
}

pub(super) fn raw_text_end(input: &str, name: &str) -> Option<usize> {
    // Compare only candidate prefixes instead of lowercasing the rest of the book per block.
    let len = 2 + name.len();
    let start = input.as_bytes().windows(len).position(|window| {
        window.starts_with(b"</") && window[2..].eq_ignore_ascii_case(name.as_bytes())
    })?;
    let end = start + len;
    input[end..].find('>').map(|gt| end + gt + 1)
}

#[test]
fn raw_text_closes_at_the_first_ascii_case_insensitive_prefix() {
    let tokens = tokenize_html(concat!(
        "<ScRiPt>隠す</scri🙂</ script>hidden</SCRIPTmore>Xin chào",
        "<STYLE>p { color: red }</sTyLe \t>世界",
    ));
    assert!(matches!(
        tokens.as_slice(),
        [HtmlToken::Start { .. }, HtmlToken::End { name: script }, HtmlToken::Text(first),
         HtmlToken::Start { .. }, HtmlToken::End { name: style }, HtmlToken::Text(last)]
            if script == "script" && first == "Xin chào" && style == "style" && last == "世界"
    ));
}

#[test]
fn unclosed_raw_text_consumes_the_rest_without_an_end_token() {
    for tail in ["</scr", "</script</SCRIPT", "</ script><p>hidden</p>"] {
        let tokens = tokenize_html(&format!("<script>hidden{tail}"));
        assert!(matches!(tokens.as_slice(), [HtmlToken::Start { .. }]));
    }
}

fn parse_tag_name_and_attrs(raw: &str) -> (String, Vec<(String, String)>) {
    let mut idx = 0;
    let bytes = raw.as_bytes();
    let len = bytes.len();
    while idx < len && !bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    let name = raw[..idx].to_ascii_lowercase();
    let mut attrs = Vec::new();

    while idx < len {
        while idx < len && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= len {
            break;
        }
        let key_start = idx;
        while idx < len && !bytes[idx].is_ascii_whitespace() && bytes[idx] != b'=' {
            idx += 1;
        }
        let key = raw[key_start..idx].to_ascii_lowercase();
        while idx < len && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        let mut value = String::new();
        if idx < len && bytes[idx] == b'=' {
            idx += 1;
            while idx < len && bytes[idx].is_ascii_whitespace() {
                idx += 1;
            }
            if idx < len && (bytes[idx] == b'"' || bytes[idx] == b'\'') {
                let q = bytes[idx];
                idx += 1;
                let val_start = idx;
                while idx < len && bytes[idx] != q {
                    idx += 1;
                }
                value = decode_html_entities(&raw[val_start..idx]);
                if idx < len {
                    idx += 1;
                }
            } else {
                let val_start = idx;
                while idx < len && !bytes[idx].is_ascii_whitespace() {
                    idx += 1;
                }
                value = decode_html_entities(&raw[val_start..idx]);
            }
        }
        if !key.is_empty() {
            attrs.push((key, value));
        }
    }

    (name, attrs)
}

fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        // Only a semicolon in the first 33 bytes can end a supported entity.
        // Searching bytes also permits the bound to fall inside a UTF-8 character.
        if let Some(semi) = after_amp.as_bytes()[..after_amp.len().min(33)]
            .iter()
            .position(|&b| b == b';')
        {
            let entity = &after_amp[..semi];
            if let Some(decoded) = resolve_entity(entity) {
                out.push_str(&decoded);
                rest = &after_amp[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}

#[test]
fn html_entities_respect_byte_limit_and_resume_after_literal_ampersands() {
    let valid = format!("&#{}65;", "0".repeat(29));
    let over = format!("&#{}65;", "0".repeat(30));
    let prefix = format!("&{}🍐{}", "x".repeat(32), "&".repeat(4096));
    assert_eq!(
        decode_html_entities(&format!("{prefix}{valid}{over}&amp;")),
        format!("{prefix}A{over}&")
    );
}

fn resolve_entity(entity: &str) -> Option<String> {
    if let Some(hex) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        let code = u32::from_str_radix(hex, 16).ok()?;
        let ch = char::from_u32(code)?;
        return Some(ch.to_string());
    }
    if let Some(dec) = entity.strip_prefix('#') {
        let code = dec.parse::<u32>().ok()?;
        let ch = char::from_u32(code)?;
        return Some(ch.to_string());
    }
    let s = match entity {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{00A0}",
        "ndash" => "\u{2013}",
        "mdash" => "\u{2014}",
        "lsquo" => "\u{2018}",
        "rsquo" => "\u{2019}",
        "ldquo" => "\u{201C}",
        "rdquo" => "\u{201D}",
        "hellip" => "\u{2026}",
        "laquo" => "\u{00AB}",
        "raquo" => "\u{00BB}",
        "copy" => "\u{00A9}",
        "reg" => "\u{00AE}",
        "trade" => "\u{2122}",
        "bull" => "\u{2022}",
        "middot" => "\u{00B7}",
        "ensp" => "\u{2002}",
        "emsp" => "\u{2003}",
        "thinsp" => "\u{2009}",
        "shy" => "\u{00AD}",
        _ => return None,
    };
    Some(s.to_owned())
}

fn attr_value<'a>(attrs: &'a [(String, String)], key: &str) -> &'a str {
    attrs
        .iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .unwrap_or("")
}

fn has_attr(attrs: &[(String, String)], key: &str) -> bool {
    attrs.iter().any(|(k, _)| k == key)
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum NavKind {
    Toc,
    Landmarks,
    Other,
    FallbackToc,
}

struct NavDocument {
    titles: HashMap<String, String>,
    non_reading_paths: HashSet<String>,
    cover_paths: Vec<String>,
}

// A missing value still marks this normalized href as strictly parsed. Limit retained
// buffers across all navigation documents independently of the ZIP read budget.
type NavCoverCache<'a> = HashMap<&'a str, Option<CachedNavCover>>;

struct CachedNavCover {
    bytes: Vec<u8>,
    paths: Vec<String>,
}

impl CachedNavCover {
    fn retain_if_fits(bytes: Vec<u8>, paths: Vec<String>, remaining: &mut usize) -> Option<Self> {
        let size = bytes.capacity()
            + paths.capacity() * size_of::<String>()
            + paths.iter().map(String::capacity).sum::<usize>();
        *remaining = remaining.checked_sub(size)?;
        Some(Self { bytes, paths })
    }
}

fn nav_cover_paths<'a>(
    href: &str,
    bytes: &[u8],
    cache: &'a NavCoverCache<'_>,
) -> Option<Cow<'a, [String]>> {
    // A successful strict pass resolves the same links as the optional pass. A different
    // path changes the base directory, and changed bytes require a fresh optional parse.
    let cached = cache
        .get(href)
        .and_then(Option::as_ref)
        .filter(|nav| nav.bytes == bytes);
    if cached.is_some_and(|nav| nav.paths.is_empty()) || has_entity_declaration(bytes) {
        return None;
    }
    if let Some(nav) = cached {
        return Some(Cow::Borrowed(&nav.paths));
    }
    let nav = parse_nav_document(bytes, posix_dirname(href), true).ok()?;
    Some(Cow::Owned(nav.cover_paths))
}

fn parse_nav_document(data: &[u8], base_dir: &str, skip_invalid_refs: bool) -> Result<NavDocument> {
    let text = decode_text_bytes(data, None)?;
    let tokens = tokenize_html(&text);

    let mut nav_stack: Vec<NavKind> = Vec::new();
    let mut in_link = false;
    let mut link_href = String::new();
    let mut link_types: Vec<String> = Vec::new();
    let mut link_text = String::new();
    let mut toc_links: Vec<(String, String, NavKind, bool)> = Vec::new();
    let mut non_reading_paths: HashSet<String> = HashSet::new();
    let mut cover_paths: Vec<String> = Vec::new();

    for token in tokens {
        match token {
            HtmlToken::Start {
                name,
                attrs,
                self_closing,
            } => {
                if name == "nav" && !self_closing {
                    let mut types: Vec<String> = Vec::new();
                    for attr_name in ["epub:type", "type", "role"] {
                        for tok in attr_value(&attrs, attr_name).split_whitespace() {
                            types.push(tok.to_ascii_lowercase());
                        }
                    }
                    let kind = if types.iter().any(|t| t == "toc" || t == "doc-toc") {
                        NavKind::Toc
                    } else if types.iter().any(|t| t == "landmarks") {
                        NavKind::Landmarks
                    } else if types.iter().any(|t| is_non_reading_type(t)) {
                        NavKind::Other
                    } else {
                        NavKind::FallbackToc
                    };
                    nav_stack.push(kind);
                } else if name == "a" && !nav_stack.is_empty() && !self_closing {
                    in_link = true;
                    link_href = attr_value(&attrs, "href").trim().to_owned();
                    link_types.clear();
                    for attr_name in ["epub:type", "role"] {
                        for tok in attr_value(&attrs, attr_name).split_whitespace() {
                            link_types.push(tok.to_ascii_lowercase());
                        }
                    }
                    link_text.clear();
                }
            }
            HtmlToken::Text(t) => {
                if in_link {
                    link_text.push_str(&t);
                }
            }
            HtmlToken::End { name } => {
                if name == "a" && in_link {
                    in_link = false;
                    let nav_kind = nav_stack.last().copied();
                    if !link_href.is_empty() {
                        let resolved = if skip_invalid_refs {
                            safe_resolve_optional_path(base_dir, &link_href)
                        } else {
                            resolve_archive_path(base_dir, &link_href, true)?
                        };
                        if let Some(resolved) = resolved {
                            match nav_kind {
                                Some(NavKind::Landmarks) => {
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
                                Some(NavKind::Toc | NavKind::FallbackToc) => {
                                    let label = collapse_whitespace(&link_text).trim().to_owned();
                                    if !label.is_empty() {
                                        let has_fragment = link_href.contains('#');
                                        toc_links.push((
                                            resolved,
                                            label,
                                            nav_kind.unwrap(),
                                            has_fragment,
                                        ));
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                } else if name == "nav" && !nav_stack.is_empty() {
                    nav_stack.pop();
                }
            }
        }
    }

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
    Ok(NavDocument {
        titles: merged,
        non_reading_paths,
        cover_paths,
    })
}

#[test]
fn stray_void_closers_leave_paragraphs_open() {
    let parse = |s| {
        standalone_html(s)
            .unwrap()
            .chapters
            .into_iter()
            .map(|ch| ch.text)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        parse("<p>One</br> two</img><p>Three</input>"),
        parse("<p>One two<p>Three")
    );
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_skip_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script" | "style" | "noscript" | "template" | "head" | "rt" | "rp"
    )
}

fn is_heading_tag(tag: &str) -> bool {
    matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

fn is_block_tag(tag: &str) -> bool {
    is_heading_tag(tag)
        || matches!(
            tag,
            "address"
                | "article"
                | "aside"
                | "blockquote"
                | "dd"
                | "div"
                | "dl"
                | "dt"
                | "figcaption"
                | "figure"
                | "footer"
                | "header"
                | "hr"
                | "li"
                | "main"
                | "nav"
                | "ol"
                | "p"
                | "pre"
                | "section"
                | "table"
                | "tr"
                | "ul"
        )
}

struct ExtractedHtml {
    text: String,
    first_heading: Option<String>,
    head_title: Option<String>,
    is_non_reading: bool,
}

pub(crate) fn standalone_html(text: &str) -> Result<ParsedBook> {
    standalone_text(text, false)
}

pub(crate) fn standalone_text(text: &str, mobi: bool) -> Result<ParsedBook> {
    let page = extract_html_content(text, mobi);
    let title = page
        .head_title
        .or(page.first_heading)
        .filter(|s| !s.trim().is_empty());
    Ok(ParsedBook {
        author: None,
        title,
        chapters: crate::split_txt(&page.text)?,
        source_language: None,
        cover: None,
    })
}

fn extract_html_content(html_text: &str, mobi: bool) -> ExtractedHtml {
    let tokens = tokenize_html(html_text);
    let mut stack: Vec<(String, bool, bool)> = Vec::new();
    let mut skip_depth = 0usize;
    let mut pre_depth = 0usize;
    let mut in_title = false;
    let mut title_parts = String::new();
    let mut heading_tag: Option<String> = None;
    let mut heading_parts = String::new();
    let mut current_lines: Vec<String> = Vec::new();
    let mut current_line_parts = String::new();
    let mut blocks: Vec<String> = Vec::new();
    let mut first_heading: Option<String> = None;
    let mut head_title: Option<String> = None;
    let mut is_non_reading = false;

    let flush_line = |current_line_parts: &mut String,
                      current_lines: &mut Vec<String>,
                      preserve_empty: bool,
                      preformatted: bool,
                      pre_depth: usize| {
        let raw_line = std::mem::take(current_line_parts);
        let line = if preformatted || pre_depth > 0 {
            raw_line.trim_end().to_owned()
        } else {
            collapse_whitespace(&raw_line).trim().to_owned()
        };
        if !line.is_empty() || (preserve_empty && !current_lines.is_empty()) {
            current_lines.push(line);
        }
    };

    let flush_block = |current_line_parts: &mut String,
                       current_lines: &mut Vec<String>,
                       blocks: &mut Vec<String>,
                       pre_depth: usize| {
        flush_line(current_line_parts, current_lines, false, false, pre_depth);
        while current_lines.last().is_some_and(String::is_empty) {
            current_lines.pop();
        }
        if !current_lines.is_empty() {
            blocks.push(current_lines.join("\n"));
            current_lines.clear();
        }
    };

    for token in tokens {
        match token {
            HtmlToken::Start {
                name,
                attrs,
                self_closing,
            } => {
                if name == "html" || name == "body" {
                    for attr_name in ["epub:type", "role"] {
                        for tok in attr_value(&attrs, attr_name).split_whitespace() {
                            if is_non_reading_type(&tok.to_ascii_lowercase()) {
                                is_non_reading = true;
                            }
                        }
                    }
                }

                if name == "br" {
                    if skip_depth == 0 {
                        flush_line(
                            &mut current_line_parts,
                            &mut current_lines,
                            true,
                            false,
                            pre_depth,
                        );
                    }
                    continue;
                }

                if is_void_tag(&name) {
                    if name == "hr" && skip_depth == 0 {
                        flush_block(
                            &mut current_line_parts,
                            &mut current_lines,
                            &mut blocks,
                            pre_depth,
                        );
                    }
                    continue;
                }

                if name == "title" && stack.last().is_some_and(|(t, _, _)| t == "head") {
                    in_title = true;
                    title_parts.clear();
                }

                let is_hidden = has_attr(&attrs, "hidden")
                    || DISPLAY_NONE_RE.is_match(attr_value(&attrs, "style"));
                let skipped = is_skip_tag(&name) || is_hidden;
                let is_pre = name == "pre";

                if self_closing {
                    if skip_depth == 0 && !skipped && is_block_tag(&name) {
                        flush_block(
                            &mut current_line_parts,
                            &mut current_lines,
                            &mut blocks,
                            pre_depth,
                        );
                    }
                    continue;
                }

                stack.push((name.clone(), skipped, is_pre));
                if skipped {
                    skip_depth += 1;
                }
                if is_pre {
                    pre_depth += 1;
                }

                if skip_depth > 0 {
                    continue;
                }

                if is_block_tag(&name) {
                    flush_block(
                        &mut current_line_parts,
                        &mut current_lines,
                        &mut blocks,
                        pre_depth,
                    );
                }
                // MOBI tables of contents link to byte offsets. Preserve the list as
                // visible text without treating its entries as new chapter boundaries.
                if mobi
                    && name == "a"
                    && has_attr(&attrs, "filepos")
                    && current_line_parts.trim().is_empty()
                {
                    current_line_parts.push_str("• ");
                }
                if mobi && name == "td" && !current_line_parts.is_empty() {
                    current_line_parts.push(' ');
                }
                if is_heading_tag(&name) && heading_tag.is_none() && first_heading.is_none() {
                    heading_tag = Some(name);
                    heading_parts.clear();
                }
            }
            HtmlToken::Text(data) => {
                if in_title {
                    title_parts.push_str(&data);
                }
                if skip_depth > 0 {
                    continue;
                }
                if heading_tag.is_some() {
                    heading_parts.push_str(&data);
                }

                if pre_depth > 0 {
                    let normalized = data.replace("\r\n", "\n").replace('\r', "\n");
                    let pieces: Vec<&str> = normalized.split('\n').collect();
                    for (idx, piece) in pieces.iter().enumerate() {
                        current_line_parts.push_str(piece);
                        if idx + 1 < pieces.len() {
                            flush_line(
                                &mut current_line_parts,
                                &mut current_lines,
                                true,
                                true,
                                pre_depth,
                            );
                        }
                    }
                } else {
                    current_line_parts.push_str(&collapse_whitespace(&data));
                }
            }
            HtmlToken::End { name } => {
                if name == "title" && in_title {
                    in_title = false;
                    let title = collapse_whitespace(&title_parts).trim().to_owned();
                    if !title.is_empty() && head_title.is_none() {
                        head_title = Some(title);
                    }
                }

                // Void elements are never pushed. A stray </br> cannot close a frame.
                if is_void_tag(&name) {
                    continue;
                }
                let Some(match_idx) = stack.iter().rposition(|(t, _, _)| t == &name) else {
                    continue;
                };

                if heading_tag.as_deref() == Some(name.as_str()) && first_heading.is_none() {
                    let heading = collapse_whitespace(&heading_parts).trim().to_owned();
                    if !heading.is_empty() {
                        first_heading = Some(heading);
                    }
                    heading_tag = None;
                    heading_parts.clear();
                }

                let was_active = skip_depth == 0;
                while stack.len() > match_idx {
                    let (popped_tag, popped_skipped, popped_pre) = stack.pop().unwrap();
                    if was_active && !popped_skipped && is_block_tag(&popped_tag) {
                        flush_block(
                            &mut current_line_parts,
                            &mut current_lines,
                            &mut blocks,
                            pre_depth,
                        );
                    }
                    if popped_skipped {
                        skip_depth -= 1;
                    }
                    if popped_pre {
                        pre_depth -= 1;
                    }
                }
            }
        }
    }

    flush_block(
        &mut current_line_parts,
        &mut current_lines,
        &mut blocks,
        pre_depth,
    );

    ExtractedHtml {
        text: blocks.join("\n\n").trim().to_owned(),
        first_heading,
        head_title,
        is_non_reading,
    }
}

#[test]
fn trims_breaks_at_block_edges_but_keeps_internal_blank_lines() {
    let html = format!(
        "<h2><br/><em>Chapter</em>  1<br/></h2>\
         <p>{}First  <b>line</b><br/><br/><br/>Last<br/><br/></p><p>Next</p>",
        "<br/>".repeat(4096),
    );
    let page = extract_html_content(&html, false);
    assert_eq!(page.first_heading.as_deref(), Some("Chapter 1"));
    assert_eq!(page.text, "Chapter 1\n\nFirst line\n\n\nLast\n\nNext");
}

#[test]
fn trims_preformatted_blank_edges_but_keeps_indentation_and_inner_spacing() {
    let page = extract_html_content(
        "<p>Before</p><pre>\r\n  \n  One  two \r\n\t\r    Three\n\n</pre><p>After</p>",
        false,
    );
    assert_eq!(page.text, "Before\n\n  One  two\n\n    Three\n\nAfter");
}

#[test]
fn blank_blocks_do_not_create_chapter_text() {
    let page = extract_html_content(
        "<h1><br/></h1><p> \t<br/><br/></p><pre>\n  \r\n\t</pre>",
        false,
    );
    assert!(page.text.is_empty());
    assert_eq!(page.first_heading, None);
}

fn find_wrapper_cover(
    html_text: &str,
    base_dir: &str,
    mut try_image: impl FnMut(&str) -> Option<CoverImage>,
) -> Option<CoverImage> {
    let mut stack: Vec<(String, bool)> = Vec::new();
    let mut skip_depth = 0usize;

    let mut try_path = |raw_ref: &str| {
        if let Some(resolved) = safe_resolve_optional_path(base_dir, raw_ref)
            && let Some(cover) = try_image(&resolved)
        {
            return ControlFlow::Break(cover);
        }
        ControlFlow::Continue(())
    };

    visit_html_tokens(html_text, |token| {
        match token {
            HtmlToken::Start {
                name,
                attrs,
                self_closing,
            } => {
                let is_hidden = has_attr(&attrs, "hidden")
                    || HIDDEN_STYLE_RE.is_match(attr_value(&attrs, "style"));
                if name == "img" {
                    if skip_depth == 0 && !is_hidden {
                        let mut raw_src = attr_value(&attrs, "src").trim();
                        if raw_src.is_empty() {
                            let srcset = attr_value(&attrs, "srcset").trim();
                            if !srcset.is_empty() {
                                let first = srcset.split(',').next().unwrap_or("").trim();
                                raw_src = first.split_whitespace().next().unwrap_or("");
                            }
                        }
                        return try_path(raw_src);
                    }
                    return ControlFlow::Continue(());
                }
                if name == "image" {
                    if skip_depth == 0 && !is_hidden {
                        let raw_href = {
                            let xlink = attr_value(&attrs, "xlink:href").trim();
                            if !xlink.is_empty() {
                                xlink
                            } else {
                                let href = attr_value(&attrs, "href").trim();
                                if !href.is_empty() {
                                    href
                                } else {
                                    attrs
                                        .iter()
                                        .find(|(k, v)| k.ends_with(":href") && !v.trim().is_empty())
                                        .map(|(_, v)| v.trim())
                                        .unwrap_or("")
                                }
                            }
                        };
                        return try_path(raw_href);
                    }
                    return ControlFlow::Continue(());
                }
                if is_void_tag(&name) || self_closing {
                    return ControlFlow::Continue(());
                }
                let skipped = is_skip_tag(&name) || is_hidden;
                stack.push((name, skipped));
                if skipped {
                    skip_depth += 1;
                }
            }
            HtmlToken::End { name } => {
                if let Some(idx) = stack.iter().rposition(|(t, _)| t == &name) {
                    while stack.len() > idx {
                        if stack.pop().unwrap().1 {
                            skip_depth -= 1;
                        }
                    }
                }
            }
            HtmlToken::Text(_) => {}
        }
        ControlFlow::Continue(())
    })
    .break_value()
}

#[test]
fn wrapper_cover_tries_visible_images_in_order_and_stops_on_success() {
    let html = concat!(
        "<script><img src='script.png'></script><!-- <img src='comment.png'> -->",
        "<div hidden><span><img src='hidden.png'></div>",
        "<img style='visibility:hidden' src='invisible.png'>",
        "<img src='../../escape.png'><img src='https://example.org/remote.png'>",
        "<img src='old.png' src='bad.png' srcset='ignored.png 1x'>",
        "<img src=' ' srcset='./small%20image.jpg#p 1x, large.jpg 2x'>",
        "<svg><image href='other.png' xlink:href='cover.png'/></svg>",
        "<img src='later.png'>",
    );
    let mut tried = Vec::new();
    let cover = find_wrapper_cover(html, "OPS", |path| {
        tried.push(path.to_owned());
        (path == "OPS/cover.png").then(|| CoverImage {
            format: CoverFormat::Png,
            bytes: b"\x89PNG\r\n\x1a\ncover".to_vec(),
        })
    });
    assert_eq!(
        tried,
        ["OPS/bad.png", "OPS/small image.jpg", "OPS/cover.png"]
    );
    assert_eq!(cover.unwrap().bytes, b"\x89PNG\r\n\x1a\ncover");
}

#[test]
fn wrapper_cover_keeps_scanning_after_rejection_and_respects_unclosed_markup() {
    for tail in ["<style>", "<!--", "<![CDATA[", "<div title='"] {
        let html = format!("<image ns:href='bad.jpg'/>{tail}<img src='later.png'>");
        let mut tried = Vec::new();
        let cover = find_wrapper_cover(&html, "OPS", |path| {
            tried.push(path.to_owned());
            None
        });
        assert!(cover.is_none());
        assert_eq!(tried, ["OPS/bad.jpg"]);
    }
}

fn expected_cover_format(href: &str, media_type: &str) -> Option<CoverFormat> {
    let mt = media_type.trim().to_ascii_lowercase();
    match mt.as_str() {
        "image/png" => Some(CoverFormat::Png),
        "image/jpeg" | "image/jpg" | "image/pjpeg" => Some(CoverFormat::Jpeg),
        "" | "application/octet-stream" => match posix_ext_lower(href).as_str() {
            ".png" => Some(CoverFormat::Png),
            ".jpg" | ".jpeg" => Some(CoverFormat::Jpeg),
            _ => None,
        },
        _ => None,
    }
}

fn matches_cover_signature(data: &[u8], expected: CoverFormat) -> bool {
    match expected {
        CoverFormat::Png => data.starts_with(PNG_SIGNATURE) && data.len() > PNG_SIGNATURE.len(),
        CoverFormat::Jpeg => data.starts_with(JPEG_SIGNATURE) && data.len() >= 4,
    }
}

fn is_html_path(href: &str, item: Option<&ManifestItem>) -> bool {
    if let Some(item) = item {
        return item.is_html();
    }
    is_html_extension(href)
}

fn discover_epub_cover(
    reader: &mut BudgetedZipReader,
    obfuscated_paths: &HashSet<String>,
    opf_dir: &str,
    parsed: &ParsedOpf,
    nav_covers: &NavCoverCache<'_>,
) -> Option<CoverImage> {
    struct State<'a> {
        reader: &'a mut BudgetedZipReader,
        obfuscated: &'a HashSet<String>,
        parsed: &'a ParsedOpf,
        seen_wrappers: HashSet<String>,
        seen_images: HashSet<String>,
        wrapper_attempts: usize,
        image_attempts: usize,
    }

    impl State<'_> {
        fn try_image(&mut self, href: &str, media_type: &str) -> Option<CoverImage> {
            if self.seen_images.contains(href)
                || self.obfuscated.contains(href)
                || !self.reader.contains(href)
            {
                return None;
            }
            self.seen_images.insert(href.to_owned());
            let mt = if media_type.is_empty() {
                self.parsed
                    .manifest_by_href
                    .get(href)
                    .map(|i| i.media_type.as_str())
                    .unwrap_or("")
            } else {
                media_type
            };
            let format = expected_cover_format(href, mt)?;
            if self.image_attempts >= MAX_COVER_IMAGE_ATTEMPTS {
                return None;
            }
            self.image_attempts += 1;
            let data = self.reader.read(href, MAX_COVER_BYTES).ok()?;
            if matches_cover_signature(&data, format) {
                Some(CoverImage {
                    format,
                    bytes: data,
                })
            } else {
                None
            }
        }

        fn try_wrapper(&mut self, wrapper_href: &str) -> Option<CoverImage> {
            if self.seen_wrappers.contains(wrapper_href)
                || self.obfuscated.contains(wrapper_href)
                || !self.reader.contains(wrapper_href)
                || self.wrapper_attempts >= MAX_COVER_WRAPPER_ATTEMPTS
            {
                return None;
            }
            self.seen_wrappers.insert(wrapper_href.to_owned());
            self.wrapper_attempts += 1;
            let wrapper_bytes = self.reader.read(wrapper_href, MAX_META_BYTES).ok()?;
            if has_entity_declaration(&wrapper_bytes) {
                return None;
            }
            let wrapper_text = decode_text_bytes(&wrapper_bytes, None).ok()?;
            // The whole member has passed the byte checks. try_image handles duplicates and limits.
            find_wrapper_cover(&wrapper_text, posix_dirname(wrapper_href), |href| {
                self.try_image(href, "")
            })
        }

        fn try_target(&mut self, href: &str, item: Option<&ManifestItem>) -> Option<CoverImage> {
            let resolved_item = item.or_else(|| self.parsed.manifest_by_href.get(href));
            if is_html_path(href, resolved_item) {
                self.try_wrapper(href)
            } else {
                let mt = resolved_item.map(|i| i.media_type.as_str()).unwrap_or("");
                self.try_image(href, mt)
            }
        }
    }

    let mut state = State {
        reader,
        obfuscated: obfuscated_paths,
        parsed,
        seen_wrappers: HashSet::new(),
        seen_images: HashSet::new(),
        wrapper_attempts: 0,
        image_attempts: 0,
    };

    // 1. EPUB 3 manifest cover-image
    for item in &parsed.manifest_items {
        if item.has_property("cover-image")
            && let Some(cover) = state.try_image(&item.href, &item.media_type)
        {
            return Some(cover);
        }
    }

    // 2. EPUB 2 <meta name="cover" content="..."/>
    for cover_ref in &parsed.meta_cover_refs {
        if let Some(item) = parsed.manifest.get(cover_ref) {
            if let Some(cover) = state.try_target(&item.href, Some(item)) {
                return Some(cover);
            }
            continue;
        }
        if let Some(resolved) = safe_resolve_optional_path(opf_dir, cover_ref)
            && let Some(cover) = state.try_target(&resolved, None)
        {
            return Some(cover);
        }
    }

    // 3. OPF <guide> cover reference
    for guide_href in &parsed.guide_cover_hrefs {
        if let Some(cover) = state.try_target(guide_href, None) {
            return Some(cover);
        }
    }

    // 4. EPUB 3 nav landmarks cover link
    let mut seen_nav = HashSet::new();
    for nav_item in &parsed.manifest_items {
        if !nav_item.has_property("nav") || !seen_nav.insert(nav_item.href.clone()) {
            continue;
        }
        if obfuscated_paths.contains(&nav_item.href) || !state.reader.contains(&nav_item.href) {
            continue;
        }
        // Recheck size and CRC and charge the original read even for an empty cached list.
        let Ok(nav_bytes) = state.reader.read(&nav_item.href, MAX_META_BYTES) else {
            continue;
        };
        let Some(paths) = nav_cover_paths(&nav_item.href, &nav_bytes, nav_covers) else {
            continue;
        };
        for landmark_href in paths.iter() {
            if let Some(cover) = state.try_target(landmark_href, None) {
                return Some(cover);
            }
        }
    }

    None
}

#[cfg(test)]
mod nav_cover_tests {
    use super::*;

    const HREF: &str = "OPS/nav.xhtml";
    const LANDMARKS: &str = r#"<nav epub:type="toc landmarks">
        <a role="doc-cover" href="wrong.jpg">Contents</a></nav>
        <nav epub:type="Landm&#97;rks">
        <a role="doc-cover" href="front.xhtml#top">Front</a>
        <a epub:type="cover" href="./front.xhtml">Duplicate</a>
        <a epub:type="cover" href="next.png">Alternative</a></nav>"#;

    fn strict_cache(bytes: &[u8], mut limit: usize) -> NavCoverCache<'static> {
        let nav = parse_nav_document(bytes, posix_dirname(HREF), false).unwrap();
        let cached = CachedNavCover::retain_if_fits(bytes.to_vec(), nav.cover_paths, &mut limit);
        HashMap::from([(HREF, cached)])
    }

    #[test]
    fn reuses_ordered_landmarks_only_for_identical_path_and_bytes() {
        let bytes = LANDMARKS.as_bytes();
        let cache = strict_cache(bytes, MAX_META_BYTES);
        let paths = nav_cover_paths(HREF, bytes, &cache).unwrap();
        assert!(matches!(paths, Cow::Borrowed(_)));
        assert_eq!(paths.as_ref(), ["OPS/front.xhtml", "OPS/next.png"]);

        let other = nav_cover_paths("alt/nav.xhtml", bytes, &cache).unwrap();
        assert_eq!(other.as_ref(), ["alt/front.xhtml", "alt/next.png"]);
        let changed = LANDMARKS.replace("next.png", "last.png");
        let paths = nav_cover_paths(HREF, changed.as_bytes(), &cache).unwrap();
        assert_eq!(paths.as_ref(), ["OPS/front.xhtml", "OPS/last.png"]);
    }

    #[test]
    fn empty_and_over_budget_entries_preserve_fallback() {
        let empty = b"<nav><a href='text.xhtml'>Chapter</a></nav>";
        let cache = strict_cache(empty, MAX_META_BYTES);
        assert!(nav_cover_paths(HREF, empty, &cache).is_none());
        let bytes = LANDMARKS.as_bytes();
        assert_eq!(nav_cover_paths(HREF, bytes, &cache).unwrap().len(), 2);

        let cache = strict_cache(bytes, bytes.len());
        assert!(cache[HREF].is_none());
        let paths = nav_cover_paths(HREF, bytes, &cache).unwrap();
        assert!(matches!(paths, Cow::Owned(_)));
        assert_eq!(paths.as_ref(), ["OPS/front.xhtml", "OPS/next.png"]);
    }

    #[test]
    fn entity_declarations_disqualify_even_cached_landmarks() {
        let text = format!("<!ENTITY unsafe 'test'>{LANDMARKS}");
        let utf16: Vec<u8> = format!("\u{feff}{text}")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        for bytes in [text.as_bytes(), utf16.as_slice()] {
            let cache = strict_cache(bytes, MAX_META_BYTES);
            assert_eq!(cache[HREF].as_ref().unwrap().paths.len(), 2);
            assert!(nav_cover_paths(HREF, bytes, &cache).is_none());
            assert!(nav_cover_paths(HREF, bytes, &NavCoverCache::new()).is_none());
        }
    }

    #[test]
    fn metadata_skips_invalid_references_that_fail_strict_import() {
        let bytes = br#"<nav type="landmarks"><a role="cover" href="../../bad.png">Bad</a>
            <a role="cover" href="ok.png">Good</a></nav>"#;
        assert!(parse_nav_document(bytes, "OPS", false).is_err());
        let cache = NavCoverCache::new();
        let paths = nav_cover_paths(HREF, bytes, &cache).unwrap();
        assert_eq!(paths.as_ref(), ["OPS/ok.png"]);
    }
}
